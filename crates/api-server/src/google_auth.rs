//! Connexion Google (#163) : OIDC Web serveur `authorization_code`
//! avec PKCE S256, retour `form_post`, session navigateur opaque.
//!
//! Invariants :
//! - Google confirme l'identité, OHADA décide seul du tenant et des
//!   droits : association préautorisée `(issuer, sub)` -> exactement
//!   un tenant, refus par défaut (inconnu, désactivé, ambigu).
//! - Le courriel vérifié ne sert qu'à l'enrôlement contrôlé ou à
//!   l'affichage, jamais de clé d'autorisation.
//! - Aucun jeton Google ni secret client dans le JS, les logs ou les
//!   réponses applicatives ; aucun accès aux API Google, aucun jeton
//!   de rafraîchissement (scope `openid email` uniquement).
//! - Session opaque aléatoire, stockée hachée (SQLite/PostgreSQL,
//!   partagée entre instances), cookie `__Host-…` `Path=/` `Secure`
//!   `HttpOnly` `SameSite=Lax`, durée absolue courte configurable.
//! - Écritures sous cookie protégées CSRF (Origin exact + en-tête
//!   propre à la session) ; pas de CORS avec credentials.
//! - Modes navigateur et Bearer mutuellement exclusifs.
//! - Désactivé par défaut : sans configuration explicite, aucun
//!   cookie n'authentifie et le Bearer est inchangé.

use crate::{
    audit_auth_event, decode_scopes, hash_token, unix_timestamp, ApiError, ApiScope, AppState,
    AuthKind, TenantPrincipal,
};
use anyhow::{bail, Context, Result};
use axum::{
    extract::{Form, Request, State},
    http::{header, HeaderMap, HeaderValue, Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    Json,
};
use hmac::{Hmac, Mac};
use openidconnect::core::{
    CoreAuthenticationFlow, CoreClient, CoreProviderMetadata, CoreResponseMode,
};
use openidconnect::{
    AccessTokenHash, AsyncHttpClient, AuthorizationCode, ClientId, ClientSecret, CsrfToken,
    EndpointMaybeSet, EndpointNotSet, EndpointSet, HttpRequest, HttpResponse, IssuerUrl, Nonce,
    OAuth2TokenResponse, PkceCodeChallenge, PkceCodeVerifier, RedirectUrl, Scope, TokenResponse,
};
use serde::Deserialize;
use serde_json::json;
use sha2::Sha256;
use sqlx::{AnyPool, Row};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::RwLock;
use uuid::Uuid;

/// Autorité Google, fixée par le code : l'opérateur ne peut pas
/// pointer la connexion vers un autre émetteur par configuration.
pub const GOOGLE_ISSUER: &str = "https://accounts.google.com";

pub const SESSION_COOKIE: &str = "__Host-ohada_session";
pub const TX_COOKIE: &str = "__Host-ohada_oidc_tx";
pub const CSRF_HEADER: &str = "x-ohada-csrf";

const TX_TTL_SECONDS: i64 = 600;
const DISCOVERY_CACHE_SECONDS: i64 = 3600;
const DEFAULT_SESSION_TTL_SECONDS: i64 = 4 * 3600;

#[derive(Clone)]
pub struct GoogleAuthConfig {
    client_id: String,
    client_secret: String,
    issuer: String,
    redirect_uri: String,
    public_origin: String,
    session_ttl_seconds: i64,
}

impl std::fmt::Debug for GoogleAuthConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GoogleAuthConfig")
            .field("client_id", &self.client_id)
            .field("client_secret", &"[redacted]")
            .field("issuer", &self.issuer)
            .field("redirect_uri", &self.redirect_uri)
            .field("public_origin", &self.public_origin)
            .field("session_ttl_seconds", &self.session_ttl_seconds)
            .finish()
    }
}

fn is_loopback_authority(authority: &str) -> bool {
    let host = authority
        .rsplit_once(':')
        .map(|(host, _)| host)
        .unwrap_or(authority);
    matches!(host, "localhost" | "127.0.0.1" | "[::1]")
}

/// Origine exacte `scheme://authority`, https obligatoire sauf
/// boucle locale (développement et tests).
fn parse_origin(value: &str, name: &str) -> Result<String> {
    let (scheme, authority) = value
        .split_once("://")
        .with_context(|| format!("{name} must be an exact origin"))?;
    if authority.is_empty()
        || authority.contains(['/', '?', '#', '@'])
        || authority.chars().any(char::is_whitespace)
    {
        bail!("{name} must be an exact origin without path");
    }
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "https" && !(scheme == "http" && is_loopback_authority(authority)) {
        bail!("{name} must use https (http only on loopback)");
    }
    Ok(format!("{scheme}://{}", authority.to_ascii_lowercase()))
}

impl GoogleAuthConfig {
    /// Configuration opérateur. Le retour Google est dérivé de
    /// l'origine publique ; un `GOOGLE_OIDC_REDIRECT_URI` explicite
    /// doit lui être exactement égal, sinon démarrage bloqué.
    pub fn new(
        client_id: String,
        client_secret: String,
        public_origin: &str,
        redirect_uri: Option<&str>,
        session_ttl_seconds: Option<i64>,
    ) -> Result<Self> {
        Self::with_issuer(
            client_id,
            client_secret,
            GOOGLE_ISSUER,
            public_origin,
            redirect_uri,
            session_ttl_seconds,
        )
    }

    fn with_issuer(
        client_id: String,
        client_secret: String,
        issuer: &str,
        public_origin: &str,
        redirect_uri: Option<&str>,
        session_ttl_seconds: Option<i64>,
    ) -> Result<Self> {
        if client_id.trim().is_empty() {
            bail!("GOOGLE_OIDC_CLIENT_ID must not be empty");
        }
        if client_secret.is_empty() {
            bail!("GOOGLE_OIDC_CLIENT_SECRET must not be empty");
        }
        let public_origin = parse_origin(public_origin, "OHADA_PUBLIC_ORIGIN")?;
        let expected_redirect = format!("{public_origin}/auth/google/callback");
        if let Some(redirect) = redirect_uri {
            if redirect != expected_redirect {
                bail!("GOOGLE_OIDC_REDIRECT_URI must be exactly {expected_redirect}");
            }
        }
        let ttl = session_ttl_seconds.unwrap_or(DEFAULT_SESSION_TTL_SECONDS);
        if !(300..=86_400).contains(&ttl) {
            bail!("OHADA_SESSION_TTL_SECONDS must be between 300 and 86400");
        }
        Ok(Self {
            client_id,
            client_secret,
            issuer: issuer.to_owned(),
            redirect_uri: expected_redirect,
            public_origin,
            session_ttl_seconds: ttl,
        })
    }
}

/// Parse strict du flag, même convention que le flag SN (#112).
pub fn parse_google_enabled(value: Option<&str>) -> Result<bool> {
    match value {
        None | Some("false") | Some("0") => Ok(false),
        Some("true") | Some("1") => Ok(true),
        Some(other) => bail!("OHADA_GOOGLE_AUTH_ENABLED invalid value: {other}"),
    }
}

/// Lit la configuration depuis l'environnement. Flag fermé (défaut)
/// = `None`, Google désactivé. Flag ouvert mais configuration
/// incomplète ou incohérente = erreur de démarrage, jamais un
/// repli silencieux.
pub fn google_auth_from_env() -> Result<Option<GoogleAuth>> {
    let enabled = match std::env::var("OHADA_GOOGLE_AUTH_ENABLED") {
        Ok(value) => parse_google_enabled(Some(&value))?,
        Err(std::env::VarError::NotPresent) => parse_google_enabled(None)?,
        Err(error) => bail!("OHADA_GOOGLE_AUTH_ENABLED unreadable: {error}"),
    };
    if !enabled {
        return Ok(None);
    }
    let client_id = std::env::var("GOOGLE_OIDC_CLIENT_ID")
        .context("GOOGLE_OIDC_CLIENT_ID must be set when Google auth is enabled")?;
    let client_secret = std::env::var("GOOGLE_OIDC_CLIENT_SECRET").context(
        "GOOGLE_OIDC_CLIENT_SECRET must be set (Secret Manager) when Google auth is enabled",
    )?;
    let public_origin = std::env::var("OHADA_PUBLIC_ORIGIN")
        .context("OHADA_PUBLIC_ORIGIN must be set when Google auth is enabled")?;
    let redirect_uri = std::env::var("GOOGLE_OIDC_REDIRECT_URI").ok();
    let ttl = match std::env::var("OHADA_SESSION_TTL_SECONDS") {
        Ok(value) => Some(
            value
                .parse::<i64>()
                .context("OHADA_SESSION_TTL_SECONDS must be an integer")?,
        ),
        Err(std::env::VarError::NotPresent) => None,
        Err(error) => bail!("OHADA_SESSION_TTL_SECONDS unreadable: {error}"),
    };
    let config = GoogleAuthConfig::new(
        client_id,
        client_secret,
        &public_origin,
        redirect_uri.as_deref(),
        ttl,
    )?;
    Ok(Some(GoogleAuth::new(config)?))
}

/// Transport HTTP OIDC : reqwest du workspace, aucune redirection
/// suivie (protection SSRF), délai borné.
struct OidcHttp(reqwest::Client);

#[derive(Debug)]
struct OidcHttpError(String);

impl std::fmt::Display for OidcHttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "oidc http error: {}", self.0)
    }
}

impl std::error::Error for OidcHttpError {}

impl<'c> AsyncHttpClient<'c> for OidcHttp {
    type Error = OidcHttpError;
    type Future = std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<HttpResponse, Self::Error>> + Send + 'c>,
    >;

    fn call(&'c self, request: HttpRequest) -> Self::Future {
        Box::pin(async move {
            let (parts, body) = request.into_parts();
            let method = reqwest::Method::from_bytes(parts.method.as_str().as_bytes())
                .map_err(|error| OidcHttpError(error.to_string()))?;
            let mut builder = self.0.request(method, parts.uri.to_string());
            for (name, value) in parts.headers.iter() {
                builder = builder.header(name.as_str(), value.as_bytes());
            }
            let response = builder
                .body(body)
                .send()
                .await
                .map_err(|error| OidcHttpError(error.to_string()))?;
            let status = response.status();
            let headers = response.headers().clone();
            let bytes = response
                .bytes()
                .await
                .map_err(|error| OidcHttpError(error.to_string()))?;
            let mut builder = openidconnect::http::Response::builder().status(status.as_u16());
            for (name, value) in headers.iter() {
                builder = builder.header(name.as_str(), value.as_bytes());
            }
            builder
                .body(bytes.to_vec())
                .map_err(|error| OidcHttpError(error.to_string()))
        })
    }
}

pub struct GoogleAuth {
    config: GoogleAuthConfig,
    http: OidcHttp,
    metadata: RwLock<Option<(i64, CoreProviderMetadata)>>,
}

impl GoogleAuth {
    pub fn new(config: GoogleAuthConfig) -> Result<Self> {
        // Aucune redirection suivie : les réponses du fournisseur
        // sont lues telles quelles (protection SSRF).
        let http = reqwest::ClientBuilder::new()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(10))
            .build()
            .context("building OIDC http client")?;
        Ok(Self {
            config,
            http: OidcHttp(http),
            metadata: RwLock::new(None),
        })
    }

    fn allow_loopback(&self) -> bool {
        self.config.issuer.starts_with("http://")
    }

    /// Découverte OIDC mise en cache (clés Google incluses),
    /// validée : émetteur exact, endpoints https (boucle locale
    /// exceptée en test), `form_post` annoncé. Sans `form_post`,
    /// la connexion refuse de démarrer plutôt que d'exposer le
    /// code en query string.
    async fn provider_metadata(&self) -> Result<CoreProviderMetadata, ApiError> {
        let now = unix_timestamp()?;
        {
            let cache = self.metadata.read().await;
            if let Some((fetched_at, metadata)) = cache.as_ref() {
                if now - fetched_at < DISCOVERY_CACHE_SECONDS {
                    return Ok(metadata.clone());
                }
            }
        }
        let issuer =
            IssuerUrl::new(self.config.issuer.clone()).map_err(|_| ApiError::internal())?;
        let metadata = CoreProviderMetadata::discover_async(issuer, &self.http)
            .await
            .map_err(|_| {
                ApiError::new(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "google sign-in unavailable",
                )
            })?;
        self.validate_metadata(&metadata)?;
        let mut cache = self.metadata.write().await;
        *cache = Some((now, metadata.clone()));
        Ok(metadata)
    }

    fn validate_metadata(&self, metadata: &CoreProviderMetadata) -> Result<(), ApiError> {
        let unavailable = || {
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "google sign-in unavailable",
            )
        };
        if metadata.issuer().as_str() != self.config.issuer {
            return Err(unavailable());
        }
        let modes = metadata.response_modes_supported();
        let form_post = modes.is_some_and(|modes| {
            modes
                .iter()
                .any(|mode| matches!(mode, CoreResponseMode::FormPost))
        });
        if !form_post {
            return Err(unavailable());
        }
        let endpoints = [
            Some(metadata.authorization_endpoint().as_str()),
            metadata.token_endpoint().map(|url| url.as_str()),
            Some(metadata.jwks_uri().as_str()),
        ];
        for endpoint in endpoints.into_iter().flatten() {
            let ok = endpoint.starts_with("https://")
                || (self.allow_loopback()
                    && endpoint.strip_prefix("http://").is_some_and(|rest| {
                        is_loopback_authority(rest.split('/').next().unwrap_or_default())
                    }));
            if !ok {
                return Err(unavailable());
            }
        }
        if metadata.token_endpoint().is_none() {
            return Err(unavailable());
        }
        Ok(())
    }

    fn client(
        &self,
        metadata: CoreProviderMetadata,
    ) -> Result<
        CoreClient<
            EndpointSet,
            EndpointNotSet,
            EndpointNotSet,
            EndpointNotSet,
            EndpointMaybeSet,
            EndpointMaybeSet,
        >,
        ApiError,
    > {
        let redirect =
            RedirectUrl::new(self.config.redirect_uri.clone()).map_err(|_| ApiError::internal())?;
        Ok(CoreClient::from_provider_metadata(
            metadata,
            ClientId::new(self.config.client_id.clone()),
            Some(ClientSecret::new(self.config.client_secret.clone())),
        )
        .set_redirect_uri(redirect))
    }
}

fn random_secret() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

/// Valeur dérivée du secret de transaction/session par HMAC : la
/// base ne stocke que des hachés, le vérifieur PKCE, le nonce, le
/// state et le jeton CSRF sont recalculés depuis le cookie.
fn derive(key: &[u8], domain: &str, secret: &str) -> Result<String, ApiError> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).map_err(|_| ApiError::internal())?;
    mac.update(domain.as_bytes());
    mac.update(b":");
    mac.update(secret.as_bytes());
    Ok(format!("{:x}", mac.finalize().into_bytes()))
}

fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    let raw = headers.get(header::COOKIE)?.to_str().ok()?;
    for part in raw.split(';') {
        let part = part.trim();
        if let Some((cookie_name, value)) = part.split_once('=') {
            if cookie_name == name
                && !value.is_empty()
                && value.bytes().all(|b| b.is_ascii_alphanumeric())
            {
                return Some(value.to_owned());
            }
        }
    }
    None
}

pub(crate) fn session_cookie(headers: &HeaderMap) -> Option<String> {
    cookie_value(headers, SESSION_COOKIE)
}

/// Garde explicite #163 : les routes d'administration des jetons et
/// des tenants refusent toute session navigateur, quels que soient
/// les scopes d'une future association.
pub(crate) fn reject_browser_session(headers: &HeaderMap) -> Result<(), ApiError> {
    if headers.get(header::AUTHORIZATION).is_none() && session_cookie(headers).is_some() {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "browser session cannot administer tenants or api tokens",
        ));
    }
    Ok(())
}

fn set_cookie(name: &str, value: &str, max_age: i64, same_site: &str) -> HeaderValue {
    HeaderValue::from_str(&format!(
        "{name}={value}; Path=/; Secure; HttpOnly; SameSite={same_site}; Max-Age={max_age}"
    ))
    .unwrap_or_else(|_| HeaderValue::from_static(""))
}

fn clear_cookie(name: &str, same_site: &str) -> HeaderValue {
    set_cookie(name, "", 0, same_site)
}

fn no_store_headers(response: &mut Response) {
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response.headers_mut().insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
}

fn redirect(location: &str) -> Response {
    let mut response = (StatusCode::SEE_OTHER, "").into_response();
    if let Ok(value) = HeaderValue::from_str(location) {
        response.headers_mut().insert(header::LOCATION, value);
    }
    no_store_headers(&mut response);
    response
}

/// `GET /auth/config` : le frontend sait s'il peut proposer Google.
/// Aucune donnée sensible, jamais de secret ni d'identifiant client.
pub(crate) async fn get_auth_config(State(state): State<AppState>) -> Response {
    let mut response = Json(json!({
        "google_enabled": state.google_auth().is_some(),
    }))
    .into_response();
    no_store_headers(&mut response);
    response
}

/// `GET /auth/google/start` : crée la transaction (state, nonce,
/// PKCE dérivés du secret du cookie de transaction, à usage unique,
/// 10 minutes) et redirige vers Google en `form_post`.
pub(crate) async fn google_start(State(state): State<AppState>) -> Response {
    let Some(google) = state.google_auth() else {
        return redirect("/connexion?erreur=desactivee");
    };
    match google_start_inner(&state, google).await {
        Ok(response) => response,
        Err(_) => redirect("/connexion?erreur=connexion"),
    }
}

async fn google_start_inner(
    state: &AppState,
    google: &Arc<GoogleAuth>,
) -> Result<Response, ApiError> {
    let metadata = google.provider_metadata().await?;
    let client = google.client(metadata)?;
    let tx_secret = random_secret();
    let tx_hash =
        hash_token(&state.token_hash_key, &tx_secret).map_err(|_| ApiError::internal())?;
    let now = unix_timestamp()?;
    sqlx::query("DELETE FROM oidc_transactions WHERE expires_at <= $1")
        .bind(now)
        .execute(&state.pool)
        .await?;
    sqlx::query(
        "INSERT INTO oidc_transactions (id_hash, created_at, expires_at) VALUES ($1, $2, $3)",
    )
    .bind(&tx_hash)
    .bind(now)
    .bind(now + TX_TTL_SECONDS)
    .execute(&state.pool)
    .await?;

    let state_value = derive(&state.token_hash_key, "oidc-state", &tx_secret)?;
    let nonce_value = derive(&state.token_hash_key, "oidc-nonce", &tx_secret)?;
    let verifier = derive(&state.token_hash_key, "oidc-pkce", &tx_secret)?;
    let challenge = PkceCodeChallenge::from_code_verifier_sha256(&PkceCodeVerifier::new(verifier));
    let (auth_url, _, _) = client
        .authorize_url(
            CoreAuthenticationFlow::AuthorizationCode,
            || CsrfToken::new(state_value),
            || Nonce::new(nonce_value),
        )
        .add_scope(Scope::new("email".to_owned()))
        .add_extra_param("response_mode", "form_post")
        .set_pkce_challenge(challenge)
        .url();

    let mut response = redirect(auth_url.as_str());
    // Cookie de transaction temporaire, distinct du cookie de
    // session : SameSite=None pour être envoyé sur le POST intersite
    // de Google, Secure obligatoire. Le cookie de session reste Lax.
    response.headers_mut().append(
        header::SET_COOKIE,
        set_cookie(TX_COOKIE, &tx_secret, TX_TTL_SECONDS, "None"),
    );
    Ok(response)
}

#[derive(Deserialize)]
pub(crate) struct CallbackForm {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

/// `POST /auth/google/callback` (form_post) : liaison navigateur
/// vérifiée (cookie de transaction + state), transaction consommée
/// une seule fois, code échangé côté Rust, ID token vérifié
/// (signature, émetteur, audience, expiration, nonce), association
/// préautorisée exigée, session opaque émise, redirection propre.
pub(crate) async fn google_callback(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<CallbackForm>,
) -> Response {
    let Some(google) = state.google_auth() else {
        return redirect("/connexion?erreur=desactivee");
    };
    match google_callback_inner(&state, google, &headers, form).await {
        Ok(response) => response,
        Err(kind) => {
            let mut response = redirect(&format!("/connexion?erreur={kind}"));
            response
                .headers_mut()
                .append(header::SET_COOKIE, clear_cookie(TX_COOKIE, "None"));
            response
        }
    }
}

async fn audit_login_failure(state: &AppState, detail: &str) {
    let _ = audit_auth_event(
        &state.pool,
        None,
        "anonymous",
        "GOOGLE_LOGIN_FAILURE",
        "google",
        detail,
    )
    .await;
}

async fn google_callback_inner(
    state: &AppState,
    google: &Arc<GoogleAuth>,
    headers: &HeaderMap,
    form: CallbackForm,
) -> Result<Response, &'static str> {
    // Liaison au navigateur : sans le cookie de transaction, rien.
    let Some(tx_secret) = cookie_value(headers, TX_COOKIE) else {
        audit_login_failure(state, "missing_transaction_cookie").await;
        return Err("connexion");
    };
    let tx_hash = hash_token(&state.token_hash_key, &tx_secret).map_err(|_| "connexion")?;
    let now = unix_timestamp().map_err(|_| "connexion")?;
    // Consommation atomique à usage unique : rejeu = zéro ligne.
    let consumed =
        sqlx::query("DELETE FROM oidc_transactions WHERE id_hash = $1 AND expires_at > $2")
            .bind(&tx_hash)
            .bind(now)
            .execute(&state.pool)
            .await
            .map_err(|_| "connexion")?;
    if consumed.rows_affected() != 1 {
        audit_login_failure(state, "transaction_replay_or_expired").await;
        return Err("connexion");
    }
    let expected_state =
        derive(&state.token_hash_key, "oidc-state", &tx_secret).map_err(|_| "connexion")?;
    if form.state.as_deref() != Some(expected_state.as_str()) {
        audit_login_failure(state, "state_mismatch").await;
        return Err("connexion");
    }
    if let Some(error) = form.error.as_deref() {
        let detail = if error == "access_denied" {
            "cancelled"
        } else {
            "provider_error"
        };
        audit_login_failure(state, detail).await;
        return Err(if error == "access_denied" {
            "annule"
        } else {
            "connexion"
        });
    }
    let Some(code) = form.code.filter(|code| !code.is_empty()) else {
        audit_login_failure(state, "missing_code").await;
        return Err("connexion");
    };

    let metadata = google.provider_metadata().await.map_err(|_| "connexion")?;
    let client = google.client(metadata).map_err(|_| "connexion")?;
    let verifier =
        derive(&state.token_hash_key, "oidc-pkce", &tx_secret).map_err(|_| "connexion")?;
    let token_response = client
        .exchange_code(AuthorizationCode::new(code))
        .map_err(|_| "connexion")?
        .set_pkce_verifier(PkceCodeVerifier::new(verifier))
        .request_async(&google.http)
        .await
        .map_err(|_| "connexion")?;
    // Le jeton d'accès Google n'est ni stocké ni renvoyé : il ne
    // sert qu'à vérifier at_hash quand il est présent.
    let Some(id_token) = token_response.id_token() else {
        audit_login_failure(state, "missing_id_token").await;
        return Err("connexion");
    };
    let nonce_value =
        derive(&state.token_hash_key, "oidc-nonce", &tx_secret).map_err(|_| "connexion")?;
    let verifier = client.id_token_verifier();
    let claims = id_token
        .claims(&verifier, &Nonce::new(nonce_value))
        .map_err(|_| "connexion")?;
    if let Some(expected_hash) = claims.access_token_hash() {
        let actual = AccessTokenHash::from_token(
            token_response.access_token(),
            id_token.signing_alg().map_err(|_| "connexion")?,
            id_token.signing_key(&verifier).map_err(|_| "connexion")?,
        )
        .map_err(|_| "connexion")?;
        if actual != *expected_hash {
            audit_login_failure(state, "access_token_hash_mismatch").await;
            return Err("connexion");
        }
    }
    let subject = claims.subject().as_str().to_owned();
    let email = claims.email().map(|email| email.as_str().to_owned());
    if email.is_some() && claims.email_verified() != Some(true) {
        audit_login_failure(state, "email_unverified").await;
        return Err("non-autorise");
    }

    // OHADA décide : association préautorisée (issuer, sub) exacte.
    let row = sqlx::query(
        "SELECT tenant_id, actor, scopes, enabled FROM google_identity_associations \
         WHERE issuer = $1 AND subject = $2",
    )
    .bind(&google.config.issuer)
    .bind(&subject)
    .fetch_optional(&state.pool)
    .await
    .map_err(|_| "connexion")?;
    let Some(row) = row else {
        audit_login_failure(state, "unknown_identity").await;
        return Err("non-autorise");
    };
    let enabled: i64 = row.try_get("enabled").map_err(|_| "connexion")?;
    if enabled != 1 {
        audit_login_failure(state, "disabled_identity").await;
        return Err("non-autorise");
    }
    let tenant_id: String = row.try_get("tenant_id").map_err(|_| "connexion")?;
    let actor: String = row.try_get("actor").map_err(|_| "connexion")?;
    let scopes: String = row.try_get("scopes").map_err(|_| "connexion")?;
    if !valid_session_scopes(&scopes) {
        audit_login_failure(state, "invalid_association_scopes").await;
        return Err("non-autorise");
    }

    // Nouvelle session à chaque connexion, identifiant renouvelé.
    let session_secret = random_secret();
    let session_hash =
        hash_token(&state.token_hash_key, &session_secret).map_err(|_| "connexion")?;
    let csrf_token =
        derive(&state.token_hash_key, "csrf", &session_secret).map_err(|_| "connexion")?;
    let csrf_hash = hash_token(&state.token_hash_key, &csrf_token).map_err(|_| "connexion")?;
    sqlx::query("DELETE FROM browser_sessions WHERE expires_at <= $1")
        .bind(now)
        .execute(&state.pool)
        .await
        .map_err(|_| "connexion")?;
    sqlx::query(
        "INSERT INTO browser_sessions \
         (id_hash, issuer, subject, tenant_id, actor, email, csrf_hash, \
          created_at, expires_at, revoked_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, NULL)",
    )
    .bind(&session_hash)
    .bind(&google.config.issuer)
    .bind(&subject)
    .bind(&tenant_id)
    .bind(&actor)
    .bind(&email)
    .bind(&csrf_hash)
    .bind(now)
    .bind(now + google.config.session_ttl_seconds)
    .execute(&state.pool)
    .await
    .map_err(|_| "connexion")?;
    let subject_hash = hash_token(&state.token_hash_key, &subject).map_err(|_| "connexion")?;
    let _ = audit_auth_event(
        &state.pool,
        Some(&tenant_id),
        &actor,
        "GOOGLE_LOGIN_SUCCESS",
        &subject_hash,
        "authenticated",
    )
    .await;

    let mut response = redirect("/");
    response.headers_mut().append(
        header::SET_COOKIE,
        set_cookie(
            SESSION_COOKIE,
            &session_secret,
            google.config.session_ttl_seconds,
            "Lax",
        ),
    );
    response
        .headers_mut()
        .append(header::SET_COOKIE, clear_cookie(TX_COOKIE, "None"));
    Ok(response)
}

/// Scopes d'association valides en V1 : `read`, plus `hitl` si
/// explicitement attribué. `admin` en association = refus fermé.
fn valid_session_scopes(scopes: &str) -> bool {
    match decode_scopes(scopes) {
        Some(parsed) => {
            !parsed.is_empty()
                && parsed
                    .iter()
                    .all(|scope| matches!(scope, ApiScope::Read | ApiScope::Hitl))
                && parsed.contains(&ApiScope::Read)
        }
        None => false,
    }
}

/// Authentification par cookie de session. Droits relus en base à
/// chaque requête (association désactivée = session invalidée),
/// expiration absolue, CSRF vérifié quand l'en-tête est présent
/// (la garde middleware exige Origin + en-tête sur les écritures).
pub(crate) async fn authenticate_session(
    headers: &HeaderMap,
    state: &AppState,
    required_scope: ApiScope,
) -> Result<TenantPrincipal, ApiError> {
    let unauthorized = |message: &'static str| ApiError::new(StatusCode::UNAUTHORIZED, message);
    let Some(google) = state.google_auth() else {
        return Err(unauthorized("unauthorized"));
    };
    let Some(session_secret) = session_cookie(headers) else {
        return Err(unauthorized("unauthorized"));
    };
    let session_hash =
        hash_token(&state.token_hash_key, &session_secret).map_err(|_| ApiError::internal())?;
    let now = unix_timestamp()?;
    let row = sqlx::query(
        "SELECT s.tenant_id, s.actor, s.email, s.csrf_hash, s.expires_at, \
                s.revoked_at, a.scopes, a.enabled, a.tenant_id AS assoc_tenant, \
                a.actor AS assoc_actor \
         FROM browser_sessions s \
         LEFT JOIN google_identity_associations a \
           ON a.issuer = s.issuer AND a.subject = s.subject \
         WHERE s.id_hash = $1 AND s.issuer = $2",
    )
    .bind(&session_hash)
    .bind(&google.config.issuer)
    .fetch_optional(&state.pool)
    .await?;
    let Some(row) = row else {
        return Err(unauthorized("unauthorized"));
    };
    let revoked_at: Option<i64> = row.try_get("revoked_at")?;
    let expires_at: i64 = row.try_get("expires_at")?;
    if revoked_at.is_some() {
        return Err(unauthorized("unauthorized"));
    }
    if expires_at <= now {
        sqlx::query("UPDATE browser_sessions SET revoked_at = $1 WHERE id_hash = $2")
            .bind(now)
            .bind(&session_hash)
            .execute(&state.pool)
            .await?;
        return Err(unauthorized("session expired"));
    }
    let enabled: Option<i64> = row.try_get("enabled")?;
    let scopes_value: Option<String> = row.try_get("scopes")?;
    let assoc_tenant: Option<String> = row.try_get("assoc_tenant")?;
    let assoc_actor: Option<String> = row.try_get("assoc_actor")?;
    let (Some(scopes_value), Some(assoc_tenant), Some(assoc_actor)) =
        (scopes_value, assoc_tenant, assoc_actor)
    else {
        // Association supprimée : session invalidée.
        sqlx::query("UPDATE browser_sessions SET revoked_at = $1 WHERE id_hash = $2")
            .bind(now)
            .bind(&session_hash)
            .execute(&state.pool)
            .await?;
        return Err(unauthorized("unauthorized"));
    };
    if enabled != Some(1) || !valid_session_scopes(&scopes_value) {
        sqlx::query("UPDATE browser_sessions SET revoked_at = $1 WHERE id_hash = $2")
            .bind(now)
            .bind(&session_hash)
            .execute(&state.pool)
            .await?;
        return Err(unauthorized("unauthorized"));
    }
    // CSRF : si l'en-tête est présent il doit correspondre à la
    // session ; son absence sur une écriture est refusée par la
    // garde middleware avant le handler.
    let csrf_token = derive(&state.token_hash_key, "csrf", &session_secret)?;
    if let Some(presented) = headers.get(CSRF_HEADER) {
        let presented = presented.to_str().unwrap_or_default();
        let presented_hash =
            hash_token(&state.token_hash_key, presented).map_err(|_| ApiError::internal())?;
        let csrf_hash: String = row.try_get("csrf_hash")?;
        if presented_hash != csrf_hash {
            return Err(ApiError::new(StatusCode::FORBIDDEN, "csrf check failed"));
        }
    }
    let scopes = decode_scopes(&scopes_value).ok_or_else(ApiError::internal)?;
    // Une session navigateur n'a jamais le scope admin, quels que
    // soient les scopes associés (réglages, tenants, rotation).
    if required_scope == ApiScope::Admin || !scopes.contains(&required_scope) {
        let _ = audit_auth_event(
            &state.pool,
            Some(&assoc_tenant),
            &assoc_actor,
            "AUTH_SCOPE_DENIED",
            &session_hash,
            required_scope.as_str(),
        )
        .await;
        return Err(ApiError::new(StatusCode::FORBIDDEN, "insufficient scope"));
    }
    // Quotas applicables comme pour le Bearer, clé = haché de session.
    let request_count: i64 = sqlx::query_scalar(
        "INSERT INTO api_auth_state \
         (token_hash, failures, failure_window_start, locked_until, rate_window_start, request_count, updated_at) \
         VALUES ($1, 0, $2, NULL, $2, 1, $2) \
         ON CONFLICT (token_hash) DO UPDATE SET \
           failures = 0, failure_window_start = $2, locked_until = NULL, \
           request_count = CASE WHEN $2 - api_auth_state.rate_window_start >= $3 \
                                THEN 1 ELSE api_auth_state.request_count + 1 END, \
           rate_window_start = CASE WHEN $2 - api_auth_state.rate_window_start >= $3 \
                                    THEN $2 ELSE api_auth_state.rate_window_start END, \
           updated_at = $2 \
         RETURNING request_count",
    )
    .bind(&session_hash)
    .bind(now)
    .bind(crate::RATE_LIMIT_WINDOW_SECONDS)
    .fetch_one(&state.pool)
    .await?;
    if request_count > crate::RATE_LIMIT_REQUESTS {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "rate limit exceeded",
        ));
    }
    Ok(TenantPrincipal {
        tenant_id: assoc_tenant,
        actor_id: assoc_actor,
        token_id: session_hash,
        scopes,
        auth_kind: AuthKind::BrowserSession,
        email: row.try_get("email")?,
        csrf_token: Some(csrf_token),
    })
}

/// Garde CSRF middleware : toute écriture sous cookie (hors callback
/// Google) exige l'Origin exact configuré et l'en-tête CSRF propre
/// à la session. Le Bearer n'est pas concerné ; sans cookie, le
/// handler répondra 401 comme avant.
pub(crate) async fn csrf_guard(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    let method = request.method().clone();
    let path = request.uri().path().to_owned();
    let is_write = !matches!(method, Method::GET | Method::HEAD | Method::OPTIONS);
    if !is_write || path == "/auth/google/callback" {
        return next.run(request).await;
    }
    let headers = request.headers();
    if headers.get(header::AUTHORIZATION).is_some() || session_cookie(headers).is_none() {
        return next.run(request).await;
    }
    // Admin jetons/tenants interdit en session avant tout extracteur :
    // même un corps malformé reçoit 403, jamais un chemin d'exécution.
    if method == Method::POST && matches!(path.as_str(), "/tenants" | "/auth/rotate") {
        let mut response = ApiError::new(
            StatusCode::FORBIDDEN,
            "browser session cannot administer tenants or tokens",
        )
        .into_response();
        no_store_headers(&mut response);
        return response;
    }
    let origin_ok = state.google_auth().is_some_and(|google| {
        headers
            .get(header::ORIGIN)
            .and_then(|value| value.to_str().ok())
            == Some(google.config.public_origin.as_str())
    });
    let csrf_present = headers
        .get(CSRF_HEADER)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| !value.is_empty());
    if !origin_ok || !csrf_present {
        let mut response =
            ApiError::new(StatusCode::FORBIDDEN, "csrf check failed").into_response();
        no_store_headers(&mut response);
        return response;
    }
    next.run(request).await
}

/// `POST /auth/logout` : invalide la session en base (toutes les
/// instances la refusent ensuite) et efface le cookie.
pub(crate) async fn logout(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    if headers.get(header::AUTHORIZATION).is_some() {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "logout requires a browser session",
        ));
    }
    let principal = crate::authenticate(&headers, &state, ApiScope::Read).await?;
    if principal.auth_kind != AuthKind::BrowserSession {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "logout requires a browser session",
        ));
    }
    let now = unix_timestamp()?;
    sqlx::query(
        "UPDATE browser_sessions SET revoked_at = $1 \
         WHERE id_hash = $2 AND revoked_at IS NULL",
    )
    .bind(now)
    .bind(&principal.token_id)
    .execute(&state.pool)
    .await?;
    let _ = audit_auth_event(
        &state.pool,
        Some(&principal.tenant_id),
        &principal.actor_id,
        "GOOGLE_LOGOUT",
        &principal.token_id,
        "revoked",
    )
    .await;
    let mut response = StatusCode::NO_CONTENT.into_response();
    response
        .headers_mut()
        .append(header::SET_COOKIE, clear_cookie(SESSION_COOKIE, "Lax"));
    no_store_headers(&mut response);
    Ok(response)
}

/// Enrôlement administré (opérateur) : associe un `sub` Google
/// confirmé hors navigateur à exactement un tenant. Refuse toute
/// réassociation ambiguë ; le courriel n'est qu'un indice
/// d'affichage, jamais la clé.
pub async fn enroll_identity(
    pool: &AnyPool,
    subject: &str,
    tenant_id: &str,
    actor: &str,
    scopes: &str,
    email_hint: Option<&str>,
) -> Result<()> {
    if subject.trim().is_empty() || actor.trim().is_empty() {
        bail!("subject and actor must not be empty");
    }
    if !valid_session_scopes(scopes) {
        bail!("scopes must be read or read,hitl (admin is never granted to a browser session)");
    }
    let tenant_exists: Option<String> = sqlx::query_scalar("SELECT id FROM tenants WHERE id = $1")
        .bind(tenant_id)
        .fetch_optional(pool)
        .await?;
    if tenant_exists.is_none() {
        bail!("unknown tenant {tenant_id}");
    }
    let existing: Option<(String, String)> = sqlx::query(
        "SELECT tenant_id, actor FROM google_identity_associations \
         WHERE issuer = $1 AND subject = $2",
    )
    .bind(GOOGLE_ISSUER)
    .bind(subject)
    .fetch_optional(pool)
    .await?
    .map(|row| -> Result<(String, String), sqlx::Error> {
        Ok((row.try_get("tenant_id")?, row.try_get("actor")?))
    })
    .transpose()?;
    if let Some((existing_tenant, existing_actor)) = existing {
        bail!(
            "identity already associated to tenant {existing_tenant} actor {existing_actor}; \
             disable it first, reassociation is never implicit"
        );
    }
    let now = unix_timestamp().map_err(|_| anyhow::anyhow!("clock error"))?;
    sqlx::query(
        "INSERT INTO google_identity_associations \
         (issuer, subject, tenant_id, actor, scopes, email_hint, enabled, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, 1, $7, $7)",
    )
    .bind(GOOGLE_ISSUER)
    .bind(subject)
    .bind(tenant_id)
    .bind(actor)
    .bind(scopes)
    .bind(email_hint)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(())
}

/// Désactivation administrée : association désactivée et toutes ses
/// sessions révoquées immédiatement, sur toutes les instances.
pub async fn disable_identity(pool: &AnyPool, subject: &str) -> Result<u64> {
    let now = unix_timestamp().map_err(|_| anyhow::anyhow!("clock error"))?;
    let updated = sqlx::query(
        "UPDATE google_identity_associations SET enabled = 0, updated_at = $1 \
         WHERE issuer = $2 AND subject = $3",
    )
    .bind(now)
    .bind(GOOGLE_ISSUER)
    .bind(subject)
    .execute(pool)
    .await?;
    if updated.rows_affected() == 0 {
        bail!("unknown identity");
    }
    let revoked = sqlx::query(
        "UPDATE browser_sessions SET revoked_at = $1 \
         WHERE issuer = $2 AND subject = $3 AND revoked_at IS NULL",
    )
    .bind(now)
    .bind(GOOGLE_ISSUER)
    .bind(subject)
    .execute(pool)
    .await?;
    Ok(revoked.rows_affected())
}

#[cfg(test)]
pub(crate) fn test_config(issuer: &str, public_origin: &str) -> GoogleAuthConfig {
    GoogleAuthConfig::with_issuer(
        "test-client-id".to_owned(),
        "test-client-secret".to_owned(),
        issuer,
        public_origin,
        None,
        None,
    )
    .expect("test config")
}

#[cfg(test)]
#[path = "google_auth_tests.rs"]
mod tests;
