//! Connexion Google en préprod (#163) : OIDC Web serveur
//! (`authorization_code` + PKCE S256, retour `form_post`) et sessions
//! navigateur opaques révocables en base.
//!
//! Invariants :
//! - Google confirme l'identité, OHADA décide seul du tenant et des
//!   droits : identité préautorisée par `(issuer, sub)`, exactement
//!   un tenant, refus par défaut, aucune auto-inscription, aucune
//!   autorisation par courriel/domaine.
//! - Aucun jeton Google ni secret client ne quitte le serveur ; pas
//!   d'accès aux API Google, pas de jeton de rafraîchissement demandé.
//! - Session cookie `__Host-…` `Secure; HttpOnly; SameSite=Lax`,
//!   identifiant opaque aléatoire stocké haché (HMAC), expiration
//!   absolue courte, révocation en base à la déconnexion.
//! - Modes mutuellement exclusifs : un en-tête `Authorization`
//!   présent fait décider le Bearer seul (le cookie n'authentifie
//!   jamais en repli) ; sans Bearer, le cookie de session décide et
//!   les écritures exigent `Origin` exact + en-tête CSRF propre à la
//!   session (voir le middleware dans `lib.rs`).
//! - Une session navigateur ne peut jamais appeler `POST /tenants`
//!   ni `POST /auth/rotate` : scopes bornés en base (`read`,
//!   `hitl`, `settings` explicites) et garde d'authentification
//!   Bearer-admin sur ces deux routes.
//! - Désactivé par défaut (`OHADA_GOOGLE_AUTH_ENABLED`) : sans le
//!   flag, aucun démarrage OIDC et le cookie de session
//!   n'authentifie pas (rollback), le Bearer reste inchangé.
//!
//! Lien de démo à usage unique (#164), même socle de session :
//! - code d'invitation émis par l'opérateur hors produit (aucune
//!   route publique d'émission), stocké haché, TTL 15 min, tenant
//!   fictif d'une liste explicite, scopes `read` seuls ;
//! - échange `POST /auth/demo/exchange` même origine, code dans le
//!   corps uniquement, consommation atomique et création de la
//!   session (60 min max) dans la même transaction, refus
//!   générique, quotas d'échecs, aucun secret journalisé. Aucun
//!   cookie n'est déposé à l'échange : un claim court en mémoire
//!   navigateur, présenté après revalidation multi-onglets,
//!   fait tourner l'identifiant de session et dépose le cookie
//!   seulement si aucune session n'est devenue active ;
//! - cookie démo distinct du cookie Google (#166 tour 3) et
//!   liaison navigateur opaque partagée par les deux parcours
//!   (#166 tour 4, stockée hachée) : le callback Google et la
//!   déconnexion révoquent définitivement, dans leur transaction
//!   et erreurs propagées, les sessions démo de la même liaison —
//!   même cookie démo non présenté, sans requête commune
//!   préalable ; Google a priorité côté serveur quand les deux
//!   cookies sont présents, expiration et déconnexion ne font
//!   jamais réapparaître l'identité démo concurrente ;
//! - jamais de remplacement silencieux d'une session active ;
//! - désactivé par défaut (`OHADA_DEMO_LINK_ENABLED`) : flag fermé
//!   = échange arrêté et sessions démo refusées (rollback), sans
//!   effet sur Google ni le Bearer.
//!
//! Émission depuis Réglages (#167) : droit opérateur dédié en base
//! (`demo_link_operators` + cibles accordées, distinct de
//! `settings`), session Google seule, POST même origine protégé
//! CSRF, quota partagé, audit sans secret. Deux types : jetable
//! (15 min, usage unique) et durable réutilisable sans expiration
//! courte, listé et révocable manuellement ; chaque échange d'un
//! lien durable crée une invitation enfant jetable portant claim
//! et session du parcours #166, la révocation du parent ferme
//! enfants et sessions en cascade. Échanges durables réussis
//! bornés par lien (quota partagé en base). Supprimer le droit
//! opérateur supprime ses cibles en cascade ; retirer un tenant
//! de la liste globale bloque émission/échange sans empêcher de
//! lister/révoquer les durables des cibles accordées. La session
//! démo reste `read` 60 min max sur le tenant fictif choisi.

use crate::{
    audit_auth_event, audit_browser_event, audit_demo_event, decode_scopes, hash_token,
    unix_timestamp, ApiError, ApiScope, AppState, AuthKind, DossierAccess, TenantPrincipal,
};
use anyhow::{bail, Context, Result};
use axum::{
    extract::{ConnectInfo, Form, Path, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use openidconnect::core::{
    CoreAuthenticationFlow, CoreClient, CoreClientAuthMethod, CoreGrantType,
    CoreJwsSigningAlgorithm, CoreProviderMetadata, CoreResponseMode, CoreResponseType,
};
use openidconnect::{
    reqwest, AuthorizationCode, ClientId, ClientSecret, CsrfToken, EndpointMaybeSet,
    EndpointNotSet, EndpointSet, IssuerUrl, Nonce, OAuth2TokenResponse, PkceCodeChallenge,
    PkceCodeVerifier, RedirectUrl, Scope,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::Row;
use std::{
    future::Future,
    net::{IpAddr, SocketAddr},
    pin::Pin,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::Mutex;
use uuid::Uuid;

pub(crate) const SESSION_COOKIE: &str = "__Host-ohada_session";
/// #166 tour 3 : cookie de session démo distinct du cookie
/// Google, pour qu'aucune des deux connexions ne puisse écraser
/// l'autre dans le navigateur. La priorité Google est décidée
/// côté serveur (voir `authenticate_browser_session`).
pub(crate) const DEMO_SESSION_COOKIE: &str = "__Host-ohada_demo_session";
pub(crate) const TRANSACTION_COOKIE: &str = "__Secure-ohada_oidc_tx";
/// #166 tour 4 : liaison navigateur opaque, commune aux parcours
/// Google et démo du même navigateur (jamais une authentification).
/// `SameSite=None` pour survivre au retour Google `form_post`
/// intersite ; seule sa valeur hachée est stockée.
pub(crate) const BROWSER_BINDING_COOKIE: &str = "__Secure-ohada_browser_binding";
const BROWSER_BINDING_TTL_SECONDS: i64 = 24 * 60 * 60;
/// Rétention des lignes de verrou de liaison (#166 tour 6) :
/// 48 h après la dernière transition, soit au-delà du cookie de
/// liaison (24 h) et de la session navigateur maximale (24 h).
/// Une liaison encore active (session, transaction OIDC ou claim
/// non expirés) n'est jamais purgée, quelle que soit son ancienneté.
const BROWSER_BINDING_LOCK_RETENTION_SECONDS: i64 = 48 * 60 * 60;
/// Allocation de lignes de verrou (#166 tour 7) : la liaison est
/// signée côté serveur (une valeur forgée n'est pas reconnue et
/// n'alloue rien) et les allocations « pures » — liaison signée
/// sans session associée en base, présentée à la déconnexion sans
/// session active — sont bornées par source. Les allocations
/// adossées à une session (Google authentifiée, démo sur
/// invitation à usage unique) ou à une ligne existante ne passent
/// pas par ce quota : leur création est déjà bornée en amont.
const BROWSER_BINDING_ALLOCATION_LIMIT: i64 = 30;
const BROWSER_BINDING_ALLOCATION_WINDOW_SECONDS: i64 = 300;
const BROWSER_BINDING_QUOTA_KEY_PREFIX: &str = "binding-alloc:";
pub(crate) const CSRF_HEADER: &str = "x-ohada-csrf";
const TRANSACTION_TTL_SECONDS: i64 = 600;
const DEFAULT_SESSION_TTL_SECONDS: i64 = 4 * 60 * 60;
/// #164 : émetteur interne des identités démo (une par invitation).
pub(crate) const DEMO_ISSUER: &str = "ohada-demo";
/// TTL du code d'invitation démo : 15 minutes, non configurable.
pub(crate) const DEMO_CODE_TTL_SECONDS: i64 = 15 * 60;
/// TTL maximal de la session démo : 60 minutes, non configurable.
pub(crate) const DEMO_SESSION_TTL_SECONDS: i64 = 60 * 60;
/// Expiration sentinelle d'un lien durable (#167) : pas
/// d'expiration courte, révocation manuelle seule. La colonne
/// `expires_at` reste non nulle (schéma #164) ; la valeur
/// 9999-12-31 ne sert jamais de TTL produit et l'API rend
/// `expires_at: null` pour un lien durable.
pub(crate) const DEMO_DURABLE_EXPIRES_AT: i64 = 253_402_300_799;
/// Quota d'émission depuis Réglages (#167), par opérateur,
/// compteur en base partagé entre instances : jetables et
/// durables confondus. Sans effet sur le quota d'échange invité.
const DEMO_LINK_ISSUE_LIMIT: i64 = 20;
const DEMO_LINK_ISSUE_WINDOW_SECONDS: i64 = 3600;
const DEMO_LINK_ISSUE_QUOTA_KEY_PREFIX: &str = "demo-link-issue:";
/// Quota d'échanges réussis d'un lien durable (#167 audit) : par
/// lien parent, compteur en base partagé entre instances. Un lien
/// durable fuité ne peut pas flooder sessions/écritures sans
/// borne ; au-delà, refus 429 sans enfant, session ni audit.
const DEMO_DURABLE_EXCHANGE_LIMIT: i64 = 60;
const DEMO_DURABLE_EXCHANGE_WINDOW_SECONDS: i64 = 3600;
const DEMO_DURABLE_EXCHANGE_QUOTA_KEY_PREFIX: &str = "demo-durable-exchange:";
/// Rétention des enregistrements démo terminaux avant nettoyage.
const DEMO_RETENTION_SECONDS: i64 = 24 * 60 * 60;
/// Quota d'échecs d'échange démo par source (partagé entre
/// instances via `api_auth_state`, clé hachée par source) : un
/// invité ou des requêtes rejetées ne verrouillent pas les autres.
const DEMO_EXCHANGE_FAILURE_LIMIT: i64 = 30;
const DEMO_EXCHANGE_FAILURE_WINDOW_SECONDS: i64 = 300;
const DEMO_EXCHANGE_LOCK_SECONDS: i64 = 300;
/// Rétention maximale des compteurs de quota démo par source :
/// fenêtre et verrou font 5 min, les compteurs sont purgés hors
/// chemin public après 24 h sans échec (clé préfixée, hachée).
const DEMO_QUOTA_RETENTION_SECONDS: i64 = 24 * 60 * 60;
const DEMO_QUOTA_KEY_PREFIX: &str = "demo-exchange:";
/// Fenêtre du claim post-échange : le navigateur revalide son
/// état multi-onglets puis présente le claim ; passé ce délai, la
/// session créée n'est plus réclamable (cookie jamais déposé).
const DEMO_CLAIM_TTL_SECONDS: i64 = 120;
/// Bornes de lecture de `X-Forwarded-For` en chaîne de confiance :
/// occurrences, taille totale et entrées au-delà = en-tête ignoré.
const DEMO_XFF_MAX_VALUES: usize = 8;
const DEMO_XFF_MAX_BYTES: usize = 1024;
const DEMO_XFF_MAX_ENTRIES: usize = 32;

/// Configuration Google OIDC, fixée par l'environnement serveur.
/// Le secret n'est jamais journalisé ni exposé (pas de `Debug`).
#[derive(Clone)]
pub struct GoogleAuthConfig {
    pub(crate) issuer: String,
    pub(crate) client_id: String,
    pub(crate) client_secret: String,
    pub(crate) public_origin: String,
    pub(crate) session_ttl_seconds: i64,
}

impl GoogleAuthConfig {
    pub(crate) fn redirect_uri(&self) -> String {
        format!("{}/auth/google/callback", self.public_origin)
    }
    pub(crate) fn public_origin(&self) -> &str {
        &self.public_origin
    }
}

fn parse_bool_flag(name: &str, value: Option<&str>) -> Result<bool> {
    match value {
        None | Some("false") | Some("0") => Ok(false),
        Some("true") | Some("1") => Ok(true),
        Some(_) => bail!("{name} invalid value"),
    }
}

fn is_loopback_host(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "::1")
}

/// Origine publique exacte : `https://hôte[:port]`, `http` réservé
/// aux hôtes loopback (tests/dev même origine). Aucun chemin, aucune
/// query, aucun userinfo : c'est la valeur comparée à `Origin` et la
/// base de l'URI de retour Google enregistrée.
fn parse_public_origin(value: &str) -> Result<String> {
    let url = url::Url::parse(value).context("OHADA_PUBLIC_ORIGIN invalid URL")?;
    let host = url
        .host_str()
        .ok_or_else(|| anyhow::anyhow!("OHADA_PUBLIC_ORIGIN must have a host"))?;
    let scheme_ok = url.scheme() == "https" || (url.scheme() == "http" && is_loopback_host(host));
    if !scheme_ok
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !matches!(url.path(), "" | "/")
    {
        bail!("OHADA_PUBLIC_ORIGIN must be an exact https origin (http only on loopback)");
    }
    Ok(url.origin().ascii_serialization())
}

/// Autorité OIDC fixée par configuration : `https` (loopback `http`
/// pour le fournisseur simulé des tests), sans query/fragment/userinfo.
fn parse_issuer(value: &str) -> Result<String> {
    let url = url::Url::parse(value).context("GOOGLE_OIDC_ISSUER invalid URL")?;
    let host = url
        .host_str()
        .ok_or_else(|| anyhow::anyhow!("GOOGLE_OIDC_ISSUER must have a host"))?;
    let scheme_ok = url.scheme() == "https" || (url.scheme() == "http" && is_loopback_host(host));
    if !scheme_ok
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        bail!("GOOGLE_OIDC_ISSUER must be an https issuer URL (http only on loopback)");
    }
    Ok(value.trim_end_matches('/').to_owned())
}

fn required(get: &dyn Fn(&str) -> Option<String>, name: &str) -> Result<String> {
    let value = get(name).ok_or_else(|| anyhow::anyhow!("{name} must be set"))?;
    if value.trim().is_empty() || value.chars().any(|c| c.is_control() || c.is_whitespace()) {
        bail!("{name} must be a non-empty value without whitespace");
    }
    Ok(value)
}

/// Lit la configuration Google depuis l'environnement. Désactivée
/// par défaut : flag fermé = `Ok(None)`, les autres variables sont
/// ignorées (rollback sans toucher aux secrets). Flag ouvert =
/// configuration complète et valide exigée, sinon démarrage bloqué.
pub fn parse_google_auth_config(
    get: impl Fn(&str) -> Option<String>,
) -> Result<Option<GoogleAuthConfig>> {
    if !parse_bool_flag(
        "OHADA_GOOGLE_AUTH_ENABLED",
        get("OHADA_GOOGLE_AUTH_ENABLED").as_deref(),
    )? {
        return Ok(None);
    }
    let session_ttl_seconds = match get("OHADA_BROWSER_SESSION_TTL_SECONDS") {
        None => DEFAULT_SESSION_TTL_SECONDS,
        Some(raw) => {
            let ttl: i64 = raw
                .parse()
                .context("OHADA_BROWSER_SESSION_TTL_SECONDS must be an integer")?;
            if !(300..=86_400).contains(&ttl) {
                bail!("OHADA_BROWSER_SESSION_TTL_SECONDS must be between 300 and 86400");
            }
            ttl
        }
    };
    Ok(Some(GoogleAuthConfig {
        issuer: parse_issuer(&required(&get, "GOOGLE_OIDC_ISSUER")?)?,
        client_id: required(&get, "GOOGLE_OIDC_CLIENT_ID")?,
        client_secret: required(&get, "GOOGLE_OIDC_CLIENT_SECRET")?,
        public_origin: parse_public_origin(&required(&get, "OHADA_PUBLIC_ORIGIN")?)?,
        session_ttl_seconds,
    }))
}

/// Configuration du lien de démo (#164), fixée par l'environnement
/// serveur : origine publique exacte (même variable que Google) et
/// liste explicite de tenants fictifs autorisés. Le navigateur ne
/// choisit jamais tenant ni scopes.
#[derive(Clone)]
pub struct DemoAuthConfig {
    pub(crate) public_origin: String,
    pub(crate) tenant_ids: Vec<String>,
    /// Chaîne de confiance proxy explicitement établie par
    /// l'opérateur (`OHADA_DEMO_TRUST_X_FORWARDED_FOR`) : seulement
    /// alors la dernière entrée de `X-Forwarded-For` désigne la
    /// source du quota. Fermé par défaut : pair TCP seul, un
    /// en-tête forgé ne change pas de compteur.
    pub(crate) trust_x_forwarded_for: bool,
}

impl DemoAuthConfig {
    pub(crate) fn public_origin(&self) -> &str {
        &self.public_origin
    }
    pub(crate) fn tenant_allowed(&self, tenant_id: &str) -> bool {
        self.tenant_ids.iter().any(|id| id == tenant_id)
    }
}

/// Lit la configuration démo depuis l'environnement. Désactivée par
/// défaut : flag fermé = `Ok(None)`, autres variables ignorées
/// (rollback). Flag ouvert = origine exacte et liste de tenants
/// fictifs non vide exigées, sinon démarrage bloqué.
pub fn parse_demo_auth_config(
    get: impl Fn(&str) -> Option<String>,
) -> Result<Option<DemoAuthConfig>> {
    if !parse_bool_flag(
        "OHADA_DEMO_LINK_ENABLED",
        get("OHADA_DEMO_LINK_ENABLED").as_deref(),
    )? {
        return Ok(None);
    }
    let public_origin = parse_public_origin(&required(&get, "OHADA_PUBLIC_ORIGIN")?)?;
    let raw = get("OHADA_DEMO_TENANT_IDS")
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| anyhow::anyhow!("OHADA_DEMO_TENANT_IDS must be set"))?;
    let mut tenant_ids: Vec<String> = Vec::new();
    for part in raw.split(',') {
        let tenant_id = part.trim();
        if tenant_id.is_empty()
            || tenant_id.len() > 128
            || tenant_id
                .chars()
                .any(|c| c.is_control() || c.is_whitespace() || c == ',')
        {
            bail!("OHADA_DEMO_TENANT_IDS must be a comma-separated list of tenant ids");
        }
        if !tenant_ids.iter().any(|id| id == tenant_id) {
            tenant_ids.push(tenant_id.to_owned());
        }
    }
    if tenant_ids.is_empty() {
        bail!("OHADA_DEMO_TENANT_IDS must name at least one fictitious tenant");
    }
    let trust_x_forwarded_for = parse_bool_flag(
        "OHADA_DEMO_TRUST_X_FORWARDED_FOR",
        get("OHADA_DEMO_TRUST_X_FORWARDED_FOR").as_deref(),
    )?;
    Ok(Some(DemoAuthConfig {
        public_origin,
        tenant_ids,
        trust_x_forwarded_for,
    }))
}

/// Identité vérifiée par le fournisseur OIDC. Le courriel vérifié ne
/// sert qu'à l'enrôlement/affichage ; l'autorisation se fait sur
/// `(issuer, subject)`.
#[derive(Clone, Debug)]
pub(crate) struct VerifiedIdentity {
    pub issuer: String,
    pub subject: String,
    pub email: String,
}

pub(crate) type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Frontière fournisseur OIDC : production = découverte + échange
/// via la bibliothèque `openidconnect` ; tests = fournisseur simulé
/// qui rejoue les mêmes refus sans appel distant.
pub(crate) trait OidcProvider: Send + Sync {
    fn authorization_url<'a>(
        &'a self,
        state: &'a str,
        nonce: &'a str,
        pkce_verifier: &'a str,
    ) -> BoxFuture<'a, Result<String, OidcError>>;
    fn exchange_code<'a>(
        &'a self,
        code: &'a str,
        pkce_verifier: &'a str,
        nonce: &'a str,
    ) -> BoxFuture<'a, Result<VerifiedIdentity, OidcError>>;
}

#[derive(Debug)]
pub(crate) struct OidcError;

type OidcClient = CoreClient<
    EndpointSet,
    EndpointNotSet,
    EndpointNotSet,
    EndpointNotSet,
    EndpointMaybeSet,
    EndpointMaybeSet,
>;

/// Bornes du renouvellement des clés du fournisseur : le JWKS
/// découvert n'est jamais gardé indéfiniment (TTL), et un échec de
/// vérification (rotation de clé) déclenche au plus une
/// redécouverte forcée par intervalle — un jeton forgé ne peut pas
/// transformer chaque tentative en appel de découverte.
const PROVIDER_METADATA_TTL: Duration = Duration::from_secs(3600);
const PROVIDER_FORCED_REFRESH_MIN_INTERVAL: Duration = Duration::from_secs(60);

struct CachedOidcClient {
    client: Arc<OidcClient>,
    fetched_at: Instant,
}

struct GoogleOidcProvider {
    config: GoogleAuthConfig,
    http: reqwest::Client,
    cached: Mutex<Option<CachedOidcClient>>,
    last_forced_refresh: Mutex<Option<Instant>>,
}

impl GoogleOidcProvider {
    fn new(config: GoogleAuthConfig) -> Result<Self> {
        // Redirections interdites : découverte et échange ne doivent
        // jamais suivre un renvoi vers une autre autorité.
        let http = reqwest::ClientBuilder::new()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(10))
            .build()
            .context("OIDC HTTP client")?;
        Ok(Self {
            config,
            http,
            cached: Mutex::new(None),
            last_forced_refresh: Mutex::new(None),
        })
    }

    async fn discover(&self) -> Result<Arc<OidcClient>, OidcError> {
        let issuer = IssuerUrl::new(self.config.issuer.clone()).map_err(|_| OidcError)?;
        let metadata = CoreProviderMetadata::discover_async(issuer, &self.http)
            .await
            .map_err(|_| OidcError)?;
        validate_provider_metadata(&metadata, &self.config.issuer)?;
        let redirect = RedirectUrl::new(self.config.redirect_uri()).map_err(|_| OidcError)?;
        Ok(Arc::new(
            CoreClient::from_provider_metadata(
                metadata,
                ClientId::new(self.config.client_id.clone()),
                Some(ClientSecret::new(self.config.client_secret.clone())),
            )
            .set_redirect_uri(redirect),
        ))
    }

    /// Client courant : cache borné par TTL, redécouverte à
    /// l'échéance (échec fermé, jamais de JWKS périmé prolongé).
    /// Le verrou sérialise les redécouvertes concurrentes.
    async fn client(&self) -> Result<Arc<OidcClient>, OidcError> {
        let mut cached = self.cached.lock().await;
        if let Some(entry) = cached.as_ref() {
            if entry.fetched_at.elapsed() < PROVIDER_METADATA_TTL {
                return Ok(Arc::clone(&entry.client));
            }
        }
        let client = self.discover().await?;
        *cached = Some(CachedOidcClient {
            client: Arc::clone(&client),
            fetched_at: Instant::now(),
        });
        Ok(client)
    }

    /// Redécouverte forcée après échec de vérification (rotation
    /// de clé probable), bornée à une par intervalle. `None` si la
    /// borne est atteinte : l'échec initial reste le verdict.
    async fn refresh_client(&self) -> Option<Arc<OidcClient>> {
        {
            let mut last = self.last_forced_refresh.lock().await;
            if last.is_some_and(|at| at.elapsed() < PROVIDER_FORCED_REFRESH_MIN_INTERVAL) {
                return None;
            }
            *last = Some(Instant::now());
        }
        let client = self.discover().await.ok()?;
        let mut cached = self.cached.lock().await;
        *cached = Some(CachedOidcClient {
            client: Arc::clone(&client),
            fetched_at: Instant::now(),
        });
        Some(client)
    }
}

/// Refuse une découverte non conforme avant tout usage : émetteur
/// exact, `form_post` annoncé, code + PKCE, scopes `openid email`,
/// signature RS256, authentification client par secret. Les
/// endpoints doivent être `https` (loopback `http` en test).
fn validate_provider_metadata(
    metadata: &CoreProviderMetadata,
    expected_issuer: &str,
) -> Result<(), OidcError> {
    if metadata.issuer().as_str().trim_end_matches('/') != expected_issuer {
        return Err(OidcError);
    }
    let form_post = metadata
        .response_modes_supported()
        .is_some_and(|modes| modes.contains(&CoreResponseMode::FormPost));
    let code_grant = metadata.grant_types_supported().map_or(true, |grants| {
        grants.contains(&CoreGrantType::AuthorizationCode)
    });
    let code_response = metadata
        .response_types_supported()
        .iter()
        .any(|types| types.len() == 1 && types.contains(&CoreResponseType::Code));
    let scopes_ok = metadata.scopes_supported().map_or(true, |scopes| {
        scopes.iter().any(|s| s.as_str() == "openid")
            && scopes.iter().any(|s| s.as_str() == "email")
    });
    let rs256 = metadata
        .id_token_signing_alg_values_supported()
        .contains(&CoreJwsSigningAlgorithm::RsaSsaPkcs1V15Sha256);
    let client_auth_ok = metadata
        .token_endpoint_auth_methods_supported()
        .map_or(true, |methods| {
            methods.contains(&CoreClientAuthMethod::ClientSecretBasic)
        });
    if !form_post || !code_grant || !code_response || !scopes_ok || !rs256 || !client_auth_ok {
        return Err(OidcError);
    }
    for endpoint in [
        Some(metadata.authorization_endpoint().as_str()),
        metadata.token_endpoint().map(|url| url.as_str()),
        Some(metadata.jwks_uri().as_str()),
    ] {
        let Some(endpoint) = endpoint else {
            return Err(OidcError);
        };
        let url = url::Url::parse(endpoint).map_err(|_| OidcError)?;
        let host = url.host_str().ok_or(OidcError)?;
        let scheme_ok =
            url.scheme() == "https" || (url.scheme() == "http" && is_loopback_host(host));
        if !scheme_ok || !url.username().is_empty() || url.password().is_some() {
            return Err(OidcError);
        }
    }
    Ok(())
}

impl OidcProvider for GoogleOidcProvider {
    fn authorization_url<'a>(
        &'a self,
        state: &'a str,
        nonce: &'a str,
        pkce_verifier: &'a str,
    ) -> BoxFuture<'a, Result<String, OidcError>> {
        Box::pin(async move {
            let client = self.client().await?;
            let state = state.to_owned();
            let nonce = nonce.to_owned();
            let challenge = PkceCodeChallenge::from_code_verifier_sha256(&PkceCodeVerifier::new(
                pkce_verifier.to_owned(),
            ));
            let (url, _, _) = client
                .authorize_url(
                    CoreAuthenticationFlow::AuthorizationCode,
                    move || CsrfToken::new(state),
                    move || Nonce::new(nonce),
                )
                .add_scope(Scope::new("email".to_owned()))
                .add_extra_param("response_mode", "form_post")
                .set_pkce_challenge(challenge)
                .url();
            Ok(url.to_string())
        })
    }

    fn exchange_code<'a>(
        &'a self,
        code: &'a str,
        pkce_verifier: &'a str,
        nonce: &'a str,
    ) -> BoxFuture<'a, Result<VerifiedIdentity, OidcError>> {
        Box::pin(async move {
            let client = self.client().await?;
            let token_response = client
                .exchange_code(AuthorizationCode::new(code.to_owned()))
                .map_err(|_| OidcError)?
                .set_pkce_verifier(PkceCodeVerifier::new(pkce_verifier.to_owned()))
                .request_async(&self.http)
                .await
                .map_err(|_| OidcError)?;
            // Aucun jeton de rafraîchissement demandé ; s'il en
            // arrive un, la réponse est non conforme, on refuse
            // plutôt que le stocker. Le jeton d'accès est jeté.
            if token_response.refresh_token().is_some() {
                return Err(OidcError);
            }
            let id_token = token_response.extra_fields().id_token().ok_or(OidcError)?;
            match verified_identity_from_id_token(&client, id_token, nonce) {
                Ok(identity) => Ok(identity),
                Err(error) => {
                    // Rotation de clé possible : une redécouverte
                    // bornée, puis revérification complète du même
                    // jeton (signature/émetteur/audience/expiration/
                    // nonce) — jamais d'assouplissement.
                    match self.refresh_client().await {
                        Some(fresh) => verified_identity_from_id_token(&fresh, id_token, nonce),
                        None => Err(error),
                    }
                }
            }
        })
    }
}

/// Vérification complète de l'ID token par la bibliothèque
/// (signature/clés, émetteur, destinataire, expiration, nonce),
/// puis courriel vérifié exigé. Aucun jeton ne ressort d'ici.
fn verified_identity_from_id_token(
    client: &OidcClient,
    id_token: &openidconnect::core::CoreIdToken,
    nonce: &str,
) -> Result<VerifiedIdentity, OidcError> {
    let claims = id_token
        .claims(&client.id_token_verifier(), &Nonce::new(nonce.to_owned()))
        .map_err(|_| OidcError)?;
    let email = claims.email().ok_or(OidcError)?.as_str().to_owned();
    if claims.email_verified() != Some(true) || email.is_empty() {
        return Err(OidcError);
    }
    let subject = claims.subject().as_str().to_owned();
    if subject.is_empty() {
        return Err(OidcError);
    }
    Ok(VerifiedIdentity {
        issuer: claims.issuer().as_str().trim_end_matches('/').to_owned(),
        subject,
        email,
    })
}

/// État d'authentification navigateur porté par `AppState` :
/// `config: None` = Google désactivé (défaut, rollback).
#[derive(Clone)]
pub(crate) struct BrowserAuth {
    config: Option<GoogleAuthConfig>,
    provider: Option<Arc<dyn OidcProvider>>,
    demo: Option<DemoAuthConfig>,
}

impl BrowserAuth {
    pub(crate) fn disabled() -> Self {
        Self {
            config: None,
            provider: None,
            demo: None,
        }
    }

    pub(crate) fn google(config: GoogleAuthConfig) -> Result<Self> {
        let provider = GoogleOidcProvider::new(config.clone())?;
        Ok(Self {
            config: Some(config),
            provider: Some(Arc::new(provider)),
            demo: None,
        })
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn with_provider(config: GoogleAuthConfig, provider: Arc<dyn OidcProvider>) -> Self {
        Self {
            config: Some(config),
            provider: Some(provider),
            demo: None,
        }
    }

    /// Active le lien de démo (#164) sur le même socle. Google et
    /// démo partagent l'origine publique : origines divergentes =
    /// configuration refusée (démarrage bloqué).
    pub(crate) fn with_demo(mut self, demo: Option<DemoAuthConfig>) -> Result<Self> {
        if let (Some(google), Some(demo)) = (&self.config, &demo) {
            if google.public_origin() != demo.public_origin() {
                bail!("OHADA_PUBLIC_ORIGIN must be identical for Google and demo auth");
            }
        }
        self.demo = demo;
        Ok(self)
    }

    pub(crate) fn demo_enabled(&self) -> bool {
        self.demo.is_some()
    }

    pub(crate) fn demo_config(&self) -> Option<&DemoAuthConfig> {
        self.demo.as_ref()
    }

    pub(crate) fn enabled(&self) -> bool {
        self.config.is_some() && self.provider.is_some()
    }

    pub(crate) fn public_origin(&self) -> Option<&str> {
        self.config
            .as_ref()
            .map(|config| config.public_origin())
            .or_else(|| self.demo.as_ref().map(|demo| demo.public_origin()))
    }
}

pub(crate) fn random_secret() -> String {
    // 2 UUID v4 : 244 bits d'entropie, format cookie-safe.
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

pub(crate) fn hash_secret(key: &[u8], label: &str, value: &str) -> Result<String, ApiError> {
    hash_token(key, &format!("{label}:{value}")).map_err(|_| ApiError::internal())
}

fn csrf_token_for(key: &[u8], session_id: &str) -> Result<String, ApiError> {
    hash_secret(key, "browser-csrf", session_id)
}

fn constant_time_eq(left: &str, right: &str) -> bool {
    let (left, right) = (left.as_bytes(), right.as_bytes());
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in left.iter().zip(right) {
        diff |= a ^ b;
    }
    diff == 0
}

pub(crate) fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    let header = headers.get(header::COOKIE)?.to_str().ok()?;
    for part in header.split(';') {
        let part = part.trim();
        if let Some((key, value)) = part.split_once('=') {
            if key.trim() == name {
                let value = value.trim().trim_matches('"');
                if !value.is_empty() {
                    return Some(value.to_owned());
                }
            }
        }
    }
    None
}

pub(crate) fn session_cookie(session_id: &str, max_age: i64) -> String {
    named_session_cookie(SESSION_COOKIE, session_id, max_age)
}

fn demo_session_cookie(session_id: &str, max_age: i64) -> String {
    named_session_cookie(DEMO_SESSION_COOKIE, session_id, max_age)
}

fn named_session_cookie(name: &str, session_id: &str, max_age: i64) -> String {
    format!("{name}={session_id}; Path=/; Secure; HttpOnly; SameSite=Lax; Max-Age={max_age}")
}

fn clear_session_cookie() -> String {
    clear_named_session_cookie(SESSION_COOKIE)
}

fn clear_demo_session_cookie() -> String {
    clear_named_session_cookie(DEMO_SESSION_COOKIE)
}

fn clear_named_session_cookie(name: &str) -> String {
    format!("{name}=; Path=/; Secure; HttpOnly; SameSite=Lax; Max-Age=0")
}

fn browser_binding_cookie(state: &AppState, binding: &str) -> Result<String, ApiError> {
    // Valeur signée (#166 tour 7) : `liaison.signature`, signature
    // HMAC sous la clé serveur. Seule une liaison émise par le
    // serveur est reconnue à la présentation ; une valeur forgée
    // ou altérée est traitée comme absente et n'alloue aucune
    // ligne de verrou.
    let signature = hash_secret(&state.token_hash_key, "browser-binding-signature", binding)?;
    Ok(format!(
        "{BROWSER_BINDING_COOKIE}={binding}.{signature}; Path=/; Secure; HttpOnly; SameSite=None; Max-Age={BROWSER_BINDING_TTL_SECONDS}"
    ))
}

fn clear_browser_binding_cookie() -> String {
    format!("{BROWSER_BINDING_COOKIE}=; Path=/; Secure; HttpOnly; SameSite=None; Max-Age=0")
}

/// Liaison présentée et validée côté serveur : format émis
/// (64 hex) et signature HMAC exacte, sinon absente (non
/// reconnue, aucune allocation, #166 tour 7).
fn presented_browser_binding(state: &AppState, headers: &HeaderMap) -> Option<String> {
    let value = cookie_value(headers, BROWSER_BINDING_COOKIE)?;
    let (binding, signature) = value.split_once('.')?;
    if binding.len() != 64
        || !binding.bytes().all(|byte| byte.is_ascii_hexdigit())
        || signature.len() != 64
        || !signature.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return None;
    }
    let expected = hash_secret(&state.token_hash_key, "browser-binding-signature", binding).ok()?;
    constant_time_eq(&expected, signature).then(|| binding.to_owned())
}

/// Liaison du navigateur : présentée si valide, sinon neuve à
/// déposer par la réponse (`Some(cookie)`). Deux parcours démarrés
/// en parallèle depuis un navigateur vierge émettent chacun la
/// leur ; le navigateur n'en conserve qu'une, et le claim démo
/// exige celle de l'échange — la bascule Google gagne donc dans
/// les deux ordres (révocation par liaison au callback, ou claim
/// brûlé sur liaison divergente).
fn browser_binding(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<(String, Option<String>), ApiError> {
    match presented_browser_binding(state, headers) {
        Some(binding) => Ok((binding, None)),
        None => {
            let binding = random_secret();
            let cookie = browser_binding_cookie(state, &binding)?;
            Ok((binding, Some(cookie)))
        }
    }
}

fn browser_binding_hash(state: &AppState, binding: &str) -> Result<String, ApiError> {
    hash_secret(&state.token_hash_key, "browser-binding", binding)
}

/// #166 tour 5 : génération courante de la liaison (0 si aucune
/// transition n'a encore créé sa ligne de verrou). Lue hors
/// transaction au début d'un échange/claim démo, comparée sous
/// verrou : tout changement entre les deux lectures signifie
/// qu'une bascule Google ou une déconnexion s'est intercalée.
pub(crate) async fn binding_generation(
    state: &AppState,
    binding_hash: &str,
) -> Result<i64, ApiError> {
    let generation: Option<i64> =
        sqlx::query_scalar("SELECT generation FROM browser_binding_locks WHERE binding_hash = $1")
            .bind(binding_hash)
            .fetch_optional(&state.pool)
            .await?;
    Ok(generation.unwrap_or(0))
}

/// Verrouille la liaison pour la durée de la transaction et rend
/// sa génération. L'insertion puis la mise à jour de la ligne
/// prennent un verrou de ligne PostgreSQL (une insertion
/// concurrente de la même clé attend, puis `ON CONFLICT` passe) ;
/// sur SQLite, l'écriture prend le verrou d'écriture de la base.
/// Portable sqlx Any, aucun SQL spécifique moteur. À appeler en
/// premier dans la transaction, liaisons triées si plusieurs,
/// avant toute autre écriture : ordre unique, pas d'interblocage
/// entre transitions.
pub(crate) async fn lock_binding(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    binding_hash: &str,
    now: i64,
) -> Result<(i64, bool), ApiError> {
    // UPDATE d'abord : sur ligne existante, file d'attente FIFO du
    // verrou de ligne PostgreSQL (l'insertion spéculative
    // `ON CONFLICT` peut contourner la file, #166 tour 6).
    let generation: Option<i64> = sqlx::query_scalar(
        "UPDATE browser_binding_locks SET updated_at = $2 \
         WHERE binding_hash = $1 RETURNING generation",
    )
    .bind(binding_hash)
    .bind(now)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some(generation) = generation {
        return Ok((generation, false));
    }
    // `created` (#166 tour 8) : vrai seulement si CETTE transaction
    // alloue la ligne. Une insertion concurrente commitée pendant
    // l'attente spéculative donne 0 ligne affectée : pas une
    // allocation de cette transaction.
    let inserted = sqlx::query(
        "INSERT INTO browser_binding_locks (binding_hash, generation, updated_at) \
         VALUES ($1, 0, $2) ON CONFLICT (binding_hash) DO NOTHING",
    )
    .bind(binding_hash)
    .bind(now)
    .execute(&mut **tx)
    .await?
    .rows_affected();
    let generation: i64 = sqlx::query_scalar(
        "UPDATE browser_binding_locks SET updated_at = $2 \
         WHERE binding_hash = $1 RETURNING generation",
    )
    .bind(binding_hash)
    .bind(now)
    .fetch_one(&mut **tx)
    .await?;
    Ok((generation, inserted == 1))
}

/// Bascule définitive (callback Google, déconnexion) : incrémente
/// la génération sous verrou, pour qu'un échange/claim démo
/// commencé avant et débloqué après refuse au lieu de survivre.
pub(crate) async fn bump_binding_generation(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    binding_hash: &str,
) -> Result<(), ApiError> {
    sqlx::query(
        "UPDATE browser_binding_locks SET generation = generation + 1 \
         WHERE binding_hash = $1",
    )
    .bind(binding_hash)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Cookie de session qui décide, priorité Google (#166 tour 3) :
/// cookie Google présent et mode Google ouvert = Google décide
/// seul, même invalide/expiré (aucun repli démo implicite) ;
/// sinon le cookie démo décide. Rend `(identifiant, est_démo)`.
pub(crate) fn selected_session_cookie(
    headers: &HeaderMap,
    state: &AppState,
) -> Option<(String, bool)> {
    if state.browser_auth.enabled() {
        if let Some(session_id) = cookie_value(headers, SESSION_COOKIE) {
            return Some((session_id, false));
        }
    }
    if let Some(session_id) = cookie_value(headers, DEMO_SESSION_COOKIE) {
        return Some((session_id, true));
    }
    // Google fermé mais cookie Google résiduel sans cookie démo :
    // il décide encore (et échouera), pas de session fantôme.
    cookie_value(headers, SESSION_COOKIE).map(|session_id| (session_id, false))
}

fn transaction_cookie(transaction_id: &str, max_age: i64) -> String {
    // `SameSite=None` réservé à ce cookie temporaire : le retour
    // Google `form_post` est un POST intersite, un cookie Lax n'y
    // serait pas envoyé. Le cookie de session reste Lax.
    format!(
        "{TRANSACTION_COOKIE}={transaction_id}; Path=/auth/google/callback; Secure; HttpOnly; SameSite=None; Max-Age={max_age}"
    )
}

fn clear_transaction_cookie() -> String {
    format!(
        "{TRANSACTION_COOKIE}=; Path=/auth/google/callback; Secure; HttpOnly; SameSite=None; Max-Age=0"
    )
}

/// Réponse de redirection sans cache, sans tiers, sans referrer :
/// le callback ne doit laisser ni code ni état dans un cache ou un
/// en-tête `Referer`.
fn redirect_response(location: &str, cookies: &[String]) -> Response {
    let mut response = (StatusCode::SEE_OTHER, "").into_response();
    let headers = response.headers_mut();
    if let Ok(value) = HeaderValue::from_str(location) {
        headers.insert(header::LOCATION, value);
    }
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        "content-security-policy",
        HeaderValue::from_static("default-src 'none'; frame-ancestors 'none'"),
    );
    for cookie in cookies {
        if let Ok(value) = HeaderValue::from_str(cookie) {
            headers.append(header::SET_COOKIE, value);
        }
    }
    response
}

fn no_store_json(value: Value) -> Response {
    let mut response = Json(value).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    response
}

/// `GET /auth/session-config` : le frontend sait si le bouton
/// Google doit être proposé. Aucune donnée sensible.
pub(crate) async fn session_config(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let mut response = no_store_json(json!({
        "google_enabled": state.browser_auth.enabled(),
        "demo_enabled": state.browser_auth.demo_enabled(),
    }));
    // Liaison navigateur posée dès la page de connexion/démo,
    // avant tout parcours : Google et démo du même navigateur la
    // partagent. Aucun suivi si les deux modes sont fermés.
    if state.browser_auth.enabled() || state.browser_auth.demo_enabled() {
        if let Ok((_, Some(cookie))) = browser_binding(&state, &headers) {
            if let Ok(value) = HeaderValue::from_str(&cookie) {
                response.headers_mut().append(header::SET_COOKIE, value);
            }
        }
    }
    response
}

/// `GET /auth/google/start` : crée la transaction (state, nonce,
/// PKCE, cookie navigateur) et redirige vers Google. Aucun retour
/// vers une URL arbitraire : le succès ouvre toujours l'accueil.
pub(crate) async fn google_start(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let auth = &state.browser_auth;
    let Some(provider) = &auth.provider else {
        return Ok(redirect_response(
            "/connexion?etat=indisponible",
            &[clear_transaction_cookie()],
        ));
    };
    let csrf_state = CsrfToken::new_random().secret().clone();
    let nonce = Nonce::new_random().secret().clone();
    let (_, verifier) = PkceCodeChallenge::new_random_sha256();
    let pkce_verifier = verifier.secret().clone();
    let authorization_url = provider
        .authorization_url(&csrf_state, &nonce, &pkce_verifier)
        .await
        .map_err(|_| ApiError::new(StatusCode::BAD_GATEWAY, "identity provider unavailable"))?;
    let transaction_id = random_secret();
    let (binding, binding_cookie) = browser_binding(&state, &headers)?;
    let now = unix_timestamp()?;
    // Purge opportuniste des transactions expirées.
    sqlx::query("DELETE FROM oidc_transactions WHERE expires_at <= $1")
        .bind(now)
        .execute(&state.pool)
        .await?;
    sqlx::query(
        "INSERT INTO oidc_transactions \
         (id_hash, state_hash, nonce, pkce_verifier, created_at, expires_at, browser_binding_hash) \
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(hash_secret(
        &state.token_hash_key,
        "oidc-tx",
        &transaction_id,
    )?)
    .bind(hash_secret(
        &state.token_hash_key,
        "oidc-state",
        &csrf_state,
    )?)
    .bind(&nonce)
    .bind(&pkce_verifier)
    .bind(now)
    .bind(now + TRANSACTION_TTL_SECONDS)
    .bind(browser_binding_hash(&state, &binding)?)
    .execute(&state.pool)
    .await?;
    let mut cookies = vec![transaction_cookie(&transaction_id, TRANSACTION_TTL_SECONDS)];
    if let Some(cookie) = binding_cookie {
        cookies.push(cookie);
    }
    Ok(redirect_response(&authorization_url, &cookies))
}

#[derive(Deserialize)]
pub(crate) struct GoogleCallbackForm {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

/// `POST /auth/google/callback` (`form_post`) : lie le retour au
/// navigateur (cookie de transaction), consomme la transaction une
/// seule fois, échange le code côté serveur, exige une identité
/// préautorisée active, puis émet une session neuve.
pub(crate) async fn google_callback(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<GoogleCallbackForm>,
) -> Result<Response, ApiError> {
    let failure = |etat: &str| {
        redirect_response(
            &format!("/connexion?etat={etat}"),
            &[clear_transaction_cookie()],
        )
    };
    let auth = &state.browser_auth;
    let (Some(config), Some(provider)) = (&auth.config, &auth.provider) else {
        return Ok(failure("indisponible"));
    };
    // Lien au navigateur : sans le cookie de transaction, on ne
    // consomme rien (un state volé ne doit ni ouvrir ni brûler la
    // transaction d'un autre navigateur). #170 : transaction
    // absente/périmée/déjà utilisée = état neutre « relancer »,
    // commun à toutes ces causes, sans rien révéler de précis —
    // à distinguer du refus d'identité (« non-autorise ») et des
    // autres échecs de vérification (« erreur »).
    let Some(transaction_id) = cookie_value(&headers, TRANSACTION_COOKIE) else {
        return Ok(failure("relancer"));
    };
    let id_hash = hash_secret(&state.token_hash_key, "oidc-tx", &transaction_id)?;
    let row = sqlx::query(
        "SELECT state_hash, nonce, pkce_verifier, expires_at, browser_binding_hash \
         FROM oidc_transactions WHERE id_hash = $1",
    )
    .bind(&id_hash)
    .fetch_optional(&state.pool)
    .await?;
    let Some(row) = row else {
        return Ok(failure("relancer"));
    };
    let now = unix_timestamp()?;
    let expires_at: i64 = row.try_get("expires_at")?;
    let expected_state_hash: String = row.try_get("state_hash")?;
    let presented_state = form.state.clone().unwrap_or_default();
    let presented_state_hash = hash_secret(&state.token_hash_key, "oidc-state", &presented_state)?;
    // Consommation atomique à usage unique, quel que soit le
    // résultat : rejeu et double soumission trouvent la ligne gone.
    let consumed = sqlx::query("DELETE FROM oidc_transactions WHERE id_hash = $1")
        .bind(&id_hash)
        .execute(&state.pool)
        .await?;
    if consumed.rows_affected() != 1
        || expires_at <= now
        || !constant_time_eq(&expected_state_hash, &presented_state_hash)
    {
        return Ok(failure("relancer"));
    }
    if let Some(error) = form.error.as_deref() {
        return Ok(failure(if error == "access_denied" {
            "annulee"
        } else {
            "erreur"
        }));
    }
    let Some(code) = form.code.filter(|code| !code.is_empty()) else {
        return Ok(failure("erreur"));
    };
    let tx_binding_hash: Option<String> = row.try_get("browser_binding_hash")?;
    let nonce: String = row.try_get("nonce")?;
    let pkce_verifier: String = row.try_get("pkce_verifier")?;
    let identity = match provider.exchange_code(&code, &pkce_verifier, &nonce).await {
        Ok(identity) => identity,
        Err(_) => return Ok(failure("erreur")),
    };
    if identity.issuer != config.issuer {
        return Ok(failure("erreur"));
    }
    // Préautorisation : exactement une association active pour
    // (issuer, sub). Inconnue, désactivée ou ambiguë = refus.
    let rows = sqlx::query(
        "SELECT id, tenant_id, actor_id, scopes, disabled_at \
         FROM browser_identities WHERE issuer = $1 AND subject = $2",
    )
    .bind(&identity.issuer)
    .bind(&identity.subject)
    .fetch_all(&state.pool)
    .await?;
    if rows.len() != 1 {
        audit_browser_event(
            &state.pool,
            None,
            "anonymous",
            "BROWSER_LOGIN_DENIED",
            &hash_secret(&state.token_hash_key, "oidc-subject", &identity.subject)?,
            "identity_not_authorized",
        )
        .await?;
        return Ok(failure("non-autorise"));
    }
    let row = &rows[0];
    let disabled_at: Option<i64> = row.try_get("disabled_at")?;
    if disabled_at.is_some() {
        audit_browser_event(
            &state.pool,
            None,
            "anonymous",
            "BROWSER_LOGIN_DENIED",
            &hash_secret(&state.token_hash_key, "oidc-subject", &identity.subject)?,
            "identity_disabled",
        )
        .await?;
        return Ok(failure("non-autorise"));
    }
    let identity_id: String = row.try_get("id")?;
    let tenant_id: String = row.try_get("tenant_id")?;
    let actor_id: String = row.try_get("actor_id")?;
    let identity_scopes_value: String = row.try_get("scopes")?;
    // #204 : adhésion initiale si enrôlement sans ligne, puis
    // dossier actif = dossier par défaut si adhésion active,
    // sinon premier dossier actif ; aucun = refus explicite.
    ensure_initial_membership(
        &state.pool,
        &identity_id,
        &tenant_id,
        &identity_scopes_value,
        now,
    )
    .await?;
    let dossiers = load_dossiers(&state.pool, &identity_id).await?;
    let Some(active_tenant_id) = dossiers
        .iter()
        .find(|dossier| dossier.id == tenant_id)
        .or_else(|| dossiers.first())
        .map(|dossier| dossier.id.clone())
    else {
        audit_browser_event(
            &state.pool,
            None,
            "anonymous",
            "BROWSER_LOGIN_DENIED",
            &hash_secret(&state.token_hash_key, "oidc-subject", &identity.subject)?,
            "no_active_membership",
        )
        .await?;
        return Ok(failure("non-autorise"));
    };
    // Courriel vérifié : affichage/enrôlement seulement, mis à jour
    // sans jamais devenir une clé d'autorisation.
    sqlx::query("UPDATE browser_identities SET display_email = $1, updated_at = $2 WHERE id = $3")
        .bind(&identity.email)
        .bind(now)
        .bind(&identity_id)
        .execute(&state.pool)
        .await?;
    // Session neuve à chaque connexion ; les anciennes sessions de
    // la même identité sont révoquées (renouvellement d'identifiant).
    let session_id = random_secret();
    let session_hash = hash_secret(&state.token_hash_key, "browser-session", &session_id)?;
    // #166 tour 5 : liaisons concernées (parcours Google et, le
    // cas échéant, session démo présentée d'un parcours antérieur)
    // verrouillées triées en tête de transaction, génération
    // incrémentée : création démo concurrente sérialisée, jamais
    // active après la bascule.
    let mut lock_hashes: Vec<String> = Vec::new();
    if let Some(binding_hash) = &tx_binding_hash {
        lock_hashes.push(binding_hash.clone());
    }
    if let Some(demo_session_id) = cookie_value(&headers, DEMO_SESSION_COOKIE) {
        let demo_hash = hash_secret(&state.token_hash_key, "browser-session", &demo_session_id)?;
        let presented_binding: Option<Option<String>> = sqlx::query_scalar(
            "SELECT s.browser_binding_hash FROM browser_sessions s \
             JOIN browser_identities i ON i.id = s.identity_id \
             WHERE s.id_hash = $1 AND i.issuer = $2",
        )
        .bind(&demo_hash)
        .bind(DEMO_ISSUER)
        .fetch_optional(&state.pool)
        .await?;
        if let Some(Some(binding_hash)) = presented_binding {
            if !lock_hashes.contains(&binding_hash) {
                lock_hashes.push(binding_hash);
            }
        }
    }
    lock_hashes.sort();
    let mut tx = state.pool.begin().await?;
    for binding_hash in &lock_hashes {
        lock_binding(&mut tx, binding_hash, now).await?;
        bump_binding_generation(&mut tx, binding_hash).await?;
    }
    sqlx::query(
        "UPDATE browser_sessions SET revoked_at = $1 \
         WHERE identity_id = $2 AND revoked_at IS NULL",
    )
    .bind(now)
    .bind(&identity_id)
    .execute(&mut *tx)
    .await?;
    // #166 tour 4 : liaison du parcours Google, lue dans la
    // transaction OIDC (posée au départ), jamais déduite du seul
    // cookie présenté au retour.
    sqlx::query(
        "INSERT INTO browser_sessions \
         (id_hash, identity_id, created_at, expires_at, revoked_at, last_seen_at, \
          browser_binding_hash, active_tenant_id) \
         VALUES ($1, $2, $3, $4, NULL, $3, $5, $6)",
    )
    .bind(&session_hash)
    .bind(&identity_id)
    .bind(now)
    .bind(now + config.session_ttl_seconds)
    .bind(&tx_binding_hash)
    .bind(&active_tenant_id)
    .execute(&mut *tx)
    .await?;
    // Bascule définitive : toutes les sessions démo de la même
    // liaison navigateur sont révoquées dans cette transaction —
    // cookie démo présenté ou non, claim pas encore déposé
    // compris, sans requête commune préalable. Erreur de
    // persistance = transaction annulée, aucune session Google
    // émise (jamais un nettoyage au mieux). La session démo
    // présentée est aussi révoquée (parcours antérieur à la
    // liaison). Les démos d'autres navigateurs sont intactes.
    if let Some(binding_hash) = &tx_binding_hash {
        sqlx::query(
            "UPDATE browser_sessions SET revoked_at = $1 \
             WHERE browser_binding_hash = $2 AND revoked_at IS NULL \
               AND identity_id IN (SELECT id FROM browser_identities WHERE issuer = $3)",
        )
        .bind(now)
        .bind(binding_hash)
        .bind(DEMO_ISSUER)
        .execute(&mut *tx)
        .await?;
    }
    if let Some(demo_session_id) = cookie_value(&headers, DEMO_SESSION_COOKIE) {
        let demo_hash = hash_secret(&state.token_hash_key, "browser-session", &demo_session_id)?;
        sqlx::query(
            "UPDATE browser_sessions SET revoked_at = $1 \
             WHERE id_hash = $2 AND revoked_at IS NULL \
               AND identity_id IN (SELECT id FROM browser_identities WHERE issuer = $3)",
        )
        .bind(now)
        .bind(&demo_hash)
        .bind(DEMO_ISSUER)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    audit_browser_event(
        &state.pool,
        Some(&tenant_id),
        &actor_id,
        "BROWSER_LOGIN",
        &session_hash,
        "google_oidc",
    )
    .await?;
    Ok(redirect_response(
        "/",
        &[
            clear_transaction_cookie(),
            session_cookie(&session_id, config.session_ttl_seconds),
            clear_demo_session_cookie(),
        ],
    ))
}

/// Adhésions actives d'une identité (#204), jointes au dossier,
/// triées par nom. Droits lus ici, jamais sur l'identité.
pub(crate) async fn load_dossiers(
    pool: &sqlx::AnyPool,
    identity_id: &str,
) -> Result<Vec<DossierAccess>, ApiError> {
    let rows = sqlx::query(
        "SELECT m.tenant_id, t.name, t.country_code, m.scopes, m.is_owner \
         FROM tenant_memberships m \
         JOIN tenants t ON t.id = m.tenant_id \
         WHERE m.identity_id = $1 AND m.disabled_at IS NULL \
         ORDER BY t.name, m.tenant_id",
    )
    .bind(identity_id)
    .fetch_all(pool)
    .await?;
    let mut dossiers = Vec::with_capacity(rows.len());
    for row in &rows {
        let scopes =
            decode_scopes(&row.try_get::<String, _>("scopes")?).ok_or_else(ApiError::internal)?;
        if scopes.contains(&ApiScope::Admin) {
            return Err(ApiError::internal());
        }
        dossiers.push(DossierAccess {
            id: row.try_get("tenant_id")?,
            name: row.try_get("name")?,
            country_code: row.try_get("country_code")?,
            scopes,
            is_owner: row.try_get::<i32, _>("is_owner")? != 0,
        });
    }
    Ok(dossiers)
}

/// Enrôlement initial (#204) : une identité préautorisée sans
/// aucune ligne d'adhésion (insertion opérateur documentée)
/// reçoit l'adhésion propriétaire de son dossier par défaut.
/// Une adhésion retirée (ligne désactivée) ne ressuscite jamais.
pub(crate) async fn ensure_initial_membership(
    pool: &sqlx::AnyPool,
    identity_id: &str,
    tenant_id: &str,
    scopes: &str,
    now: i64,
) -> Result<(), ApiError> {
    let existing: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM tenant_memberships WHERE identity_id = $1")
            .bind(identity_id)
            .fetch_one(pool)
            .await?;
    if existing == 0 {
        sqlx::query(
            "INSERT INTO tenant_memberships \
             (identity_id, tenant_id, scopes, is_owner, created_at, disabled_at) \
             VALUES ($1, $2, $3, 1, $4, NULL) \
             ON CONFLICT (identity_id, tenant_id) DO NOTHING",
        )
        .bind(identity_id)
        .bind(tenant_id)
        .bind(scopes)
        .bind(now)
        .execute(pool)
        .await?;
    }
    Ok(())
}

pub(crate) async fn is_cabinet_operator(
    pool: &sqlx::AnyPool,
    identity_id: &str,
) -> Result<bool, ApiError> {
    let found: Option<String> = sqlx::query_scalar(
        "SELECT identity_id FROM cabinet_operators \
         WHERE identity_id = $1 AND disabled_at IS NULL",
    )
    .bind(identity_id)
    .fetch_optional(pool)
    .await?;
    Ok(found.is_some())
}

/// Authentification par cookie de session (sans Bearer). Renvoie
/// `None` si aucun cookie, une erreur si le cookie est présent mais
/// invalide/expiré/révoqué ou Google désactivé : jamais de repli
/// silencieux vers une autre identité.
pub(crate) async fn authenticate_browser_session(
    headers: &HeaderMap,
    state: &AppState,
    required_scope: ApiScope,
    allow_removed_active: bool,
) -> Result<Option<TenantPrincipal>, ApiError> {
    // #166 tour 4 : aucun nettoyage au mieux ici. La démo
    // concurrente est déjà révoquée côté serveur par le callback
    // Google / la déconnexion (liaison navigateur, transaction,
    // erreurs propagées) ; cette fonction ne fait que décider
    // l'identité, priorité Google, sans repli démo.
    authenticate_selected_session(headers, state, required_scope, allow_removed_active).await
}

async fn authenticate_selected_session(
    headers: &HeaderMap,
    state: &AppState,
    required_scope: ApiScope,
    allow_removed_active: bool,
) -> Result<Option<TenantPrincipal>, ApiError> {
    // #166 tour 3 : cookies Google et démo distincts, priorité
    // Google côté serveur — cookie Google présent (mode ouvert)
    // décide seul, même expiré/révoqué : aucun retour implicite
    // sous identité démo, quelle que soit l'ordre d'arrivée des
    // deux réponses de connexion dans le navigateur.
    let Some((session_id, expect_demo)) = selected_session_cookie(headers, state) else {
        return Ok(None);
    };
    if !state.browser_auth.enabled() && !state.browser_auth.demo_enabled() {
        return Err(ApiError::new(StatusCode::UNAUTHORIZED, "unauthorized"));
    }
    let session_hash = hash_secret(&state.token_hash_key, "browser-session", &session_id)?;
    let now = unix_timestamp()?;
    let row = sqlx::query(
        "SELECT s.expires_at, s.revoked_at, s.active_tenant_id, i.id AS identity_id, \
                i.issuer, i.tenant_id, i.actor_id, i.scopes, i.disabled_at \
         FROM browser_sessions s \
         JOIN browser_identities i ON i.id = s.identity_id \
         WHERE s.id_hash = $1",
    )
    .bind(&session_hash)
    .fetch_optional(&state.pool)
    .await?;
    let Some(row) = row else {
        return Err(ApiError::new(StatusCode::UNAUTHORIZED, "unauthorized"));
    };
    let expires_at: i64 = row.try_get("expires_at")?;
    let revoked_at: Option<i64> = row.try_get("revoked_at")?;
    let disabled_at: Option<i64> = row.try_get("disabled_at")?;
    if revoked_at.is_some() || disabled_at.is_some() || expires_at <= now {
        return Err(ApiError::new(StatusCode::UNAUTHORIZED, "unauthorized"));
    }
    let identity_tenant_id: String = row.try_get("tenant_id")?;
    let actor_id: String = row.try_get("actor_id")?;
    let issuer: String = row.try_get("issuer")?;
    let identity_id: String = row.try_get("identity_id")?;
    let scope_value: String = row.try_get("scopes")?;
    let identity_scopes = decode_scopes(&scope_value).ok_or_else(ApiError::internal)?;
    let active_tenant_id: Option<String> = row.try_get("active_tenant_id")?;
    // Défense en profondeur : même si la base contenait un scope
    // admin pour une identité navigateur, il ne serait jamais honoré.
    if identity_scopes.contains(&ApiScope::Admin) {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "insufficient scope"));
    }
    // #164 : une session démo n'authentifie que flag démo ouvert,
    // tenant toujours dans la liste fictive explicite et scopes
    // exactement `read` ; une session Google n'authentifie que flag
    // Google ouvert. Fermer un flag ne laisse jamais l'autre mode
    // authentifier ses sessions (rollback complet par mode).
    let is_demo = issuer == DEMO_ISSUER;
    // Isolation des cookies : une session démo présentée dans le
    // cookie Google (ou l'inverse) n'authentifie jamais.
    if is_demo != expect_demo {
        return Err(ApiError::new(StatusCode::UNAUTHORIZED, "unauthorized"));
    }
    if is_demo {
        let allowed = state
            .browser_auth
            .demo_config()
            .is_some_and(|demo| demo.tenant_allowed(&identity_tenant_id));
        if !allowed || identity_scopes != [ApiScope::Read] {
            return Err(ApiError::new(StatusCode::UNAUTHORIZED, "unauthorized"));
        }
    } else if !state.browser_auth.enabled() {
        return Err(ApiError::new(StatusCode::UNAUTHORIZED, "unauthorized"));
    }
    // #204 : dossier actif porté par la session, droits lus sur
    // l'adhésion. Démo inchangée (mono-dossier fictif, read).
    let (tenant_id, scopes, dossiers, cabinet_operator, active_dossier_removed) = if is_demo {
        let tenant_row = sqlx::query("SELECT name, country_code FROM tenants WHERE id = $1")
            .bind(&identity_tenant_id)
            .fetch_optional(&state.pool)
            .await?;
        let dossiers = match tenant_row {
            Some(tenant_row) => vec![DossierAccess {
                id: identity_tenant_id.clone(),
                name: tenant_row.try_get("name")?,
                country_code: tenant_row.try_get("country_code")?,
                scopes: identity_scopes.clone(),
                is_owner: false,
            }],
            None => Vec::new(),
        };
        (
            identity_tenant_id.clone(),
            identity_scopes.clone(),
            dossiers,
            false,
            false,
        )
    } else {
        ensure_initial_membership(
            &state.pool,
            &identity_id,
            &identity_tenant_id,
            &scope_value,
            now,
        )
        .await?;
        let dossiers = load_dossiers(&state.pool, &identity_id).await?;
        // Colonne nulle (session antérieure non backfillée) :
        // dossier par défaut de l'identité, jamais un autre en
        // silence si son adhésion a été retirée.
        let candidate = active_tenant_id
            .clone()
            .unwrap_or_else(|| identity_tenant_id.clone());
        let cabinet_operator = is_cabinet_operator(&state.pool, &identity_id).await?;
        match dossiers.iter().find(|dossier| dossier.id == candidate) {
            Some(dossier) => (
                candidate,
                dossier.scopes.clone(),
                dossiers,
                cabinet_operator,
                false,
            ),
            None => {
                if !allow_removed_active {
                    return Err(ApiError::new(
                        StatusCode::FORBIDDEN,
                        "adhésion au dossier actif retirée : choisissez un autre dossier",
                    ));
                }
                (candidate, Vec::new(), dossiers, cabinet_operator, true)
            }
        }
    };
    crate::enforce_rate_limit(state, &session_hash, &tenant_id, &actor_id).await?;
    sqlx::query("UPDATE browser_sessions SET last_seen_at = $1 WHERE id_hash = $2")
        .bind(now)
        .bind(&session_hash)
        .execute(&state.pool)
        .await?;
    if !active_dossier_removed && !scopes.contains(&required_scope) {
        audit_auth_event(
            &state.pool,
            Some(&tenant_id),
            &actor_id,
            "AUTH_SCOPE_DENIED",
            &session_hash,
            required_scope.as_str(),
        )
        .await?;
        return Err(ApiError::new(StatusCode::FORBIDDEN, "insufficient scope"));
    }
    Ok(Some(TenantPrincipal {
        tenant_id,
        actor_id,
        token_id: session_hash,
        scopes,
        auth_kind: if is_demo {
            AuthKind::DemoSession
        } else {
            AuthKind::BrowserSession
        },
        identity_id: Some(identity_id),
        csrf_token: Some(csrf_token_for(&state.token_hash_key, &session_id)?),
        session_expires_at: Some(expires_at),
        dossiers,
        cabinet_operator,
        active_dossier_removed,
    }))
}

/// Réserve une allocation pure dans le quota par source (compteur
/// en base partagé entre instances, clé hachée préfixée, même
/// source que le quota démo : pair TCP, XFF seulement en chaîne de
/// confiance établie par l'opérateur). Rend `false` au-delà de la
/// limite : aucune ligne de verrou n'est alors allouée.
async fn reserve_binding_allocation(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    state: &AppState,
    headers: &HeaderMap,
    peer: Option<SocketAddr>,
    now: i64,
) -> Result<bool, ApiError> {
    let trust_x_forwarded_for = state
        .browser_auth
        .demo_config()
        .is_some_and(|demo| demo.trust_x_forwarded_for);
    let quota_key = format!(
        "{BROWSER_BINDING_QUOTA_KEY_PREFIX}{}",
        hash_secret(
            &state.token_hash_key,
            "browser-binding-allocation-source",
            &demo_source(headers, peer, trust_x_forwarded_for),
        )?
    );
    let allocations: i64 = sqlx::query_scalar(
        "INSERT INTO api_auth_state \
         (token_hash, failures, failure_window_start, locked_until, rate_window_start, request_count, updated_at) \
         VALUES ($1, 0, $2, NULL, $2, 1, $2) \
         ON CONFLICT (token_hash) DO UPDATE SET \
           request_count = CASE WHEN $2 - api_auth_state.rate_window_start >= $3 \
                                THEN 1 ELSE api_auth_state.request_count + 1 END, \
           rate_window_start = CASE WHEN $2 - api_auth_state.rate_window_start >= $3 \
                                    THEN $2 ELSE api_auth_state.rate_window_start END, \
           updated_at = $2 \
         RETURNING request_count",
    )
    .bind(&quota_key)
    .bind(now)
    .bind(BROWSER_BINDING_ALLOCATION_WINDOW_SECONDS)
    .fetch_one(&mut **tx)
    .await?;
    Ok(allocations <= BROWSER_BINDING_ALLOCATION_LIMIT)
}

/// Une tentative de transaction de déconnexion. Rend `false`
/// uniquement sur refus de quota d'allocation pure (rollback,
/// compteur inchangé, aucune ligne) ; `true` après commit des
/// révocations. Au rejeu (`replay`, après un refus de quota avec
/// session active présentée, #166 tour 10), la liaison présentée
/// est revalidée sous verrou dans cette transaction finale :
/// devenue connue entre-temps (ligne créée ou session associée),
/// elle est révoquée sans quota ni comptage ; toujours pure, la
/// ligne transitoirement verrouillée est supprimée dans la même
/// transaction — aucune ligne créée hors quota, compteur
/// inchangé. Le rejeu ne réserve donc jamais de quota.
#[allow(clippy::too_many_arguments)]
async fn logout_transaction(
    state: &AppState,
    presented: &[(String, String, String, bool)],
    binding_hashes: &[String],
    presented_binding_hash: Option<&str>,
    headers: &HeaderMap,
    peer: Option<SocketAddr>,
    now: i64,
    replay: bool,
) -> Result<bool, ApiError> {
    let mut tx = state.pool.begin().await?;
    // #166 tour 5 : même sérialisation par liaison que le
    // callback (verrou trié + génération), avant révocation.
    let mut presented_created = false;
    for binding_hash in binding_hashes {
        let (_, created) = lock_binding(&mut tx, binding_hash, now).await?;
        if created && presented_binding_hash == Some(binding_hash.as_str()) {
            presented_created = true;
        }
    }
    let mut discard_presented = false;
    if presented_created {
        let binding_hash = presented_binding_hash.expect("presented");
        let sessions: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM browser_sessions \
             WHERE browser_binding_hash = $1",
        )
        .bind(binding_hash)
        .fetch_one(&mut *tx)
        .await?;
        if sessions == 0 {
            if replay {
                // Toujours pure au rejeu : écartée, ligne
                // supprimée dans cette transaction, aucun
                // comptage.
                sqlx::query("DELETE FROM browser_binding_locks WHERE binding_hash = $1")
                    .bind(binding_hash)
                    .execute(&mut *tx)
                    .await?;
                discard_presented = true;
            } else if !reserve_binding_allocation(&mut tx, state, headers, peer, now).await? {
                tx.rollback().await?;
                return Ok(false);
            }
        }
    }
    for binding_hash in binding_hashes {
        if discard_presented && presented_binding_hash == Some(binding_hash.as_str()) {
            continue;
        }
        bump_binding_generation(&mut tx, binding_hash).await?;
    }
    for (session_hash, _, _, _) in presented {
        sqlx::query(
            "UPDATE browser_sessions SET revoked_at = $1 \
             WHERE id_hash = $2 AND revoked_at IS NULL",
        )
        .bind(now)
        .bind(session_hash)
        .execute(&mut *tx)
        .await?;
    }
    for binding_hash in binding_hashes {
        if discard_presented && presented_binding_hash == Some(binding_hash.as_str()) {
            continue;
        }
        // Toutes les sessions de la liaison (Google et démo) :
        // la déconnexion est définitive même cookies de session
        // tombés, sans toucher aux autres navigateurs.
        sqlx::query(
            "UPDATE browser_sessions SET revoked_at = $1 \
             WHERE browser_binding_hash = $2 AND revoked_at IS NULL",
        )
        .bind(now)
        .bind(binding_hash)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(true)
}

/// `POST /auth/logout` : déconnexion définitive côté serveur
/// (#166 tour 4). Révoque, dans une seule transaction et erreurs
/// propagées, les sessions présentées (Google et démo, cookies
/// distincts) et toutes les sessions démo de la même liaison
/// navigateur — cookie démo présenté ou non, cookie Google déjà
/// tombé compris (liaison + Origin exact suffisent alors). Une
/// déconnexion Google ne laisse jamais réapparaître une identité
/// démo concurrente, et inversement. Protégé CSRF par le
/// middleware quand la session qui décide est valide ; sans
/// cookie ni liaison, idempotent. Efface les trois cookies.
pub(crate) async fn logout(
    State(state): State<AppState>,
    peer: Option<ConnectInfo<SocketAddr>>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let now = unix_timestamp()?;
    // Liaison présentée seulement si signée côté serveur (#166
    // tour 7) : une valeur forgée est non reconnue, elle
    // n'alloue aucune ligne et la déconnexion reste idempotente.
    let presented_binding_hash = match presented_browser_binding(&state, &headers) {
        Some(binding) => Some(browser_binding_hash(&state, &binding)?),
        None => None,
    };
    let mut binding_hashes: Vec<String> = Vec::new();
    if let Some(binding_hash) = &presented_binding_hash {
        binding_hashes.push(binding_hash.clone());
    }
    // Sessions présentées : liaison lue en base (même expirée ou
    // déjà révoquée), isolation par type de cookie conservée.
    let mut presented: Vec<(String, String, String, bool)> = Vec::new();
    for (cookie_name, expect_demo) in [(SESSION_COOKIE, false), (DEMO_SESSION_COOKIE, true)] {
        let Some(session_id) = cookie_value(&headers, cookie_name) else {
            continue;
        };
        let session_hash = hash_secret(&state.token_hash_key, "browser-session", &session_id)?;
        let row = sqlx::query(
            "SELECT i.tenant_id, i.actor_id, i.issuer, s.revoked_at, s.browser_binding_hash \
             FROM browser_sessions s \
             JOIN browser_identities i ON i.id = s.identity_id \
             WHERE s.id_hash = $1",
        )
        .bind(&session_hash)
        .fetch_optional(&state.pool)
        .await?;
        let Some(row) = row.filter(|row| {
            row.try_get::<String, _>("issuer")
                .map(|issuer| (issuer == DEMO_ISSUER) == expect_demo)
                .unwrap_or(false)
        }) else {
            continue;
        };
        if let Some(binding_hash) = row.try_get::<Option<String>, _>("browser_binding_hash")? {
            if !binding_hashes.contains(&binding_hash) {
                binding_hashes.push(binding_hash);
            }
        }
        if row.try_get::<Option<i64>, _>("revoked_at")?.is_none() {
            presented.push((
                session_hash,
                row.try_get("tenant_id")?,
                row.try_get("actor_id")?,
                expect_demo,
            ));
        }
    }
    // Révocation par la seule liaison (aucune session présentée
    // active) : Origin exact exigé, le cookie de liaison étant
    // SameSite=None. Avec session présentée, la garde CSRF du
    // middleware a déjà décidé.
    if presented.is_empty() && !binding_hashes.is_empty() {
        let origin = headers
            .get(header::ORIGIN)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default();
        if state.browser_auth.public_origin() != Some(origin) {
            return Err(ApiError::new(StatusCode::FORBIDDEN, "csrf check failed"));
        }
    }
    // #166 tours 7-10 : allocation pure bornée par source, quota
    // compté uniquement sur une allocation réellement validée.
    // La transaction verrouille d'abord les liaisons (triées) :
    // si elle crée effectivement la ligne de la liaison présentée
    // et qu'aucune session ne lui est associée, le compteur est
    // incrémenté dans CETTE transaction, avant commit — allocation
    // et comptage valident ou annulent ensemble. Liaison déjà
    // connue (ligne existante) ou adossée à une session : aucun
    // comptage, révocation indépendante du quota, cookie de
    // session absent compris. Quota dépassé : rollback (compteur
    // inchangé, aucune ligne) ; sans session active présentée
    // 429, avec session active rejeu : la transaction finale
    // revalide la liaison présentée sous verrou — devenue connue
    // entre-temps, elle est révoquée sans quota ; toujours pure,
    // elle est écartée sans ligne ni comptage. La déconnexion
    // n'est jamais bloquée. Ordre de verrous : liaisons triées
    // puis compteur ; la purge supprime compteurs et verrous en
    // requêtes séparées et le script opérateur ne touche pas les
    // compteurs d'allocation, aucun cycle — deux allocations
    // concurrentes de même source se sérialisent sur le compteur
    // après leurs liaisons distinctes.
    binding_hashes.sort();
    binding_hashes.dedup();
    let peer_addr = peer.map(|ConnectInfo(addr)| addr);
    if !logout_transaction(
        &state,
        &presented,
        &binding_hashes,
        presented_binding_hash.as_deref(),
        &headers,
        peer_addr,
        now,
        false,
    )
    .await?
    {
        if presented.is_empty() {
            return Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "rate limit exceeded",
            ));
        }
        // Rejeu après refus de quota : revalidation finale, voir
        // `logout_transaction`. Il ne peut pas refuser à nouveau
        // (aucun comptage au rejeu).
        let committed = logout_transaction(
            &state,
            &presented,
            &binding_hashes,
            presented_binding_hash.as_deref(),
            &headers,
            peer_addr,
            now,
            true,
        )
        .await?;
        debug_assert!(committed, "rejeu de déconnexion sans refus de quota");
    }
    for (session_hash, tenant_id, actor_id, _) in &presented {
        audit_browser_event(
            &state.pool,
            Some(tenant_id),
            actor_id,
            "BROWSER_LOGOUT",
            session_hash,
            "logout",
        )
        .await?;
    }
    let mut response = no_store_json(json!({ "status": "logged_out" }));
    for cookie in [
        clear_session_cookie(),
        clear_demo_session_cookie(),
        clear_browser_binding_cookie(),
    ] {
        if let Ok(value) = HeaderValue::from_str(&cookie) {
            response.headers_mut().append(header::SET_COOKIE, value);
        }
    }
    Ok(response)
}

/// Garde CSRF des écritures sous cookie : appelée par le middleware
/// pour toute méthode non sûre portant un cookie de session sans
/// Bearer. `Origin` exact (origine publique configurée) et en-tête
/// CSRF propre à la session exigés ; échec fermé.
pub(crate) fn verify_csrf(
    headers: &HeaderMap,
    state: &AppState,
    session_id: &str,
) -> Result<(), ApiError> {
    let Some(expected_origin) = state.browser_auth.public_origin() else {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "csrf check failed"));
    };
    let origin = headers
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if origin != expected_origin {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "csrf check failed"));
    }
    let presented = headers
        .get(CSRF_HEADER)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    let expected = csrf_token_for(&state.token_hash_key, session_id)?;
    if presented.is_empty() || !constant_time_eq(&expected, presented) {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "csrf check failed"));
    }
    Ok(())
}

/// Réponse d'échange démo : jamais en cache, jamais de referrer,
/// aucun secret dans le corps (succès comme refus générique).
fn demo_exchange_response(status: StatusCode, value: Value, cookie: Option<String>) -> Response {
    let mut response = (status, Json(value)).into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        "content-security-policy",
        HeaderValue::from_static("default-src 'none'; frame-ancestors 'none'"),
    );
    if let Some(cookie) = cookie {
        if let Ok(value) = HeaderValue::from_str(&cookie) {
            headers.append(header::SET_COOKIE, value);
        }
    }
    response
}

fn demo_refusal(status: StatusCode) -> Response {
    // Refus générique unique : absent, invalide, expiré, révoqué,
    // déjà consommé ou tenant non autorisé sont indiscernables.
    demo_exchange_response(
        status,
        json!({ "error": "demo link invalid or expired" }),
        None,
    )
}

/// Opérateur habilité à émettre des liens de démo (#167) : droit
/// dédié en base, distinct des scopes ordinaires, limité aux
/// cibles fictives accordées à cette identité et présentes dans
/// la liste globale `OHADA_DEMO_TENANT_IDS`.
struct DemoOperator {
    identity_id: String,
    actor_id: String,
    /// Cibles émissibles : accordées ∩ `OHADA_DEMO_TENANT_IDS`.
    targets: Vec<String>,
    /// Cibles accordées en base, env ou non : liste et révocation
    /// des durables restent possibles après retrait de l'env.
    granted_targets: Vec<String>,
}

/// Autorisation commune des routes Réglages « Liens de démo ».
/// Flag fermé = 404 (fonctionnalité indisponible, carte masquée) ;
/// Bearer présent (même valide), session démo, scopes ordinaires
/// seuls ou droit absent/retiré = 403 ; session absente/expirée =
/// 401. Le droit et les cibles sont relus en base à chaque
/// requête : un retrait prend effet immédiatement. Les écritures
/// sont en outre protégées Origin + CSRF par le middleware.
async fn authorize_demo_operator(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<(DemoAuthConfig, DemoOperator), ApiError> {
    let Some(demo) = state.browser_auth.demo_config().cloned() else {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "demo link disabled"));
    };
    if headers.get(header::AUTHORIZATION).is_some() {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "insufficient scope"));
    }
    let Some(principal) =
        authenticate_browser_session(headers, state, ApiScope::Read, false).await?
    else {
        return Err(ApiError::new(StatusCode::UNAUTHORIZED, "unauthorized"));
    };
    if principal.auth_kind != AuthKind::BrowserSession {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "insufficient scope"));
    }
    let Some(identity_id) = principal.identity_id.clone() else {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "insufficient scope"));
    };
    let rows = sqlx::query(
        "SELECT t.tenant_id AS target_tenant_id \
         FROM demo_link_operators o \
         JOIN browser_identities i ON i.id = o.identity_id \
         LEFT JOIN demo_link_operator_targets t ON t.identity_id = o.identity_id \
         WHERE o.identity_id = $1 AND o.disabled_at IS NULL \
           AND i.disabled_at IS NULL AND i.issuer != $2",
    )
    .bind(&identity_id)
    .bind(DEMO_ISSUER)
    .fetch_all(&state.pool)
    .await?;
    if rows.is_empty() {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "insufficient scope"));
    }
    let granted: Vec<String> = rows
        .iter()
        .filter_map(|row| {
            row.try_get::<Option<String>, _>("target_tenant_id")
                .ok()
                .flatten()
        })
        .collect();
    // Ordre de la liste globale, intersection stricte pour
    // émettre : une cible accordée mais retirée de
    // OHADA_DEMO_TENANT_IDS n'est plus émissible. Elle reste
    // accordée pour lister/révoquer ses liens durables, sinon
    // réactiver l'env ressusciterait un lien jamais révocable
    // depuis Réglages.
    let targets = demo
        .tenant_ids
        .iter()
        .filter(|tenant_id| granted.iter().any(|id| id == *tenant_id))
        .cloned()
        .collect();
    Ok((
        demo,
        DemoOperator {
            identity_id,
            actor_id: principal.actor_id,
            targets,
            granted_targets: granted,
        },
    ))
}

/// Reverrouille droit + cible dans la transaction d'écriture :
/// la mise à jour à valeur inchangée prend le verrou de ligne
/// PostgreSQL (verrou d'écriture SQLite), donc un retrait
/// concurrent se sérialise avant ou après l'émission/révocation,
/// jamais au milieu. `false` = droit ou cible retiré entre-temps.
async fn lock_demo_operator_target(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    identity_id: &str,
    tenant_id: &str,
) -> Result<bool, ApiError> {
    let operator: Option<String> = sqlx::query_scalar(
        "UPDATE demo_link_operators SET updated_at = updated_at \
         WHERE identity_id = $1 AND disabled_at IS NULL RETURNING identity_id",
    )
    .bind(identity_id)
    .fetch_optional(&mut **tx)
    .await?;
    if operator.is_none() {
        return Ok(false);
    }
    let target: Option<String> = sqlx::query_scalar(
        "UPDATE demo_link_operator_targets SET created_at = created_at \
         WHERE identity_id = $1 AND tenant_id = $2 RETURNING tenant_id",
    )
    .bind(identity_id)
    .bind(tenant_id)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(target.is_some())
}

/// Réserve une unité dans un compteur en base partagé entre
/// instances (clé hachée préfixée), dans la transaction de
/// l'appelant : au-delà de la limite, l'appelant annule tout
/// (compteur inchangé, aucune écriture persistée).
async fn reserve_demo_quota(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    quota_key: &str,
    now: i64,
    limit: i64,
    window_seconds: i64,
) -> Result<bool, ApiError> {
    let count: i64 = sqlx::query_scalar(
        "INSERT INTO api_auth_state \
         (token_hash, failures, failure_window_start, locked_until, rate_window_start, request_count, updated_at) \
         VALUES ($1, 0, $2, NULL, $2, 1, $2) \
         ON CONFLICT (token_hash) DO UPDATE SET \
           request_count = CASE WHEN $2 - api_auth_state.rate_window_start >= $3 \
                                THEN 1 ELSE api_auth_state.request_count + 1 END, \
           rate_window_start = CASE WHEN $2 - api_auth_state.rate_window_start >= $3 \
                                    THEN $2 ELSE api_auth_state.rate_window_start END, \
           updated_at = $2 \
         RETURNING request_count",
    )
    .bind(quota_key)
    .bind(now)
    .bind(window_seconds)
    .fetch_one(&mut **tx)
    .await?;
    Ok(count <= limit)
}

/// Quota d'émission par opérateur (#167).
async fn reserve_demo_link_issue(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    state: &AppState,
    identity_id: &str,
    now: i64,
) -> Result<bool, ApiError> {
    let quota_key = format!(
        "{DEMO_LINK_ISSUE_QUOTA_KEY_PREFIX}{}",
        hash_secret(&state.token_hash_key, "demo-link-operator", identity_id)?
    );
    reserve_demo_quota(
        tx,
        &quota_key,
        now,
        DEMO_LINK_ISSUE_LIMIT,
        DEMO_LINK_ISSUE_WINDOW_SECONDS,
    )
    .await
}

/// Quota d'échanges réussis par lien durable (#167 audit) :
/// borné par lien parent, donc un lien fuité ne floode ni
/// sessions ni écritures, quelle que soit la source.
async fn reserve_demo_durable_exchange(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    state: &AppState,
    parent_invitation_id: &str,
    now: i64,
) -> Result<bool, ApiError> {
    let quota_key = format!(
        "{DEMO_DURABLE_EXCHANGE_QUOTA_KEY_PREFIX}{}",
        hash_secret(
            &state.token_hash_key,
            "demo-durable-exchange",
            parent_invitation_id,
        )?
    );
    reserve_demo_quota(
        tx,
        &quota_key,
        now,
        DEMO_DURABLE_EXCHANGE_LIMIT,
        DEMO_DURABLE_EXCHANGE_WINDOW_SECONDS,
    )
    .await
}

/// `GET /settings/demo-links` (#167) : confirmation serveur de
/// l'habilitation, cibles accordées et liens durables actifs de
/// ces cibles (identifiant non secret, tenant, dates, émetteur —
/// jamais code ni lien). Ne consomme rien.
pub(crate) async fn list_demo_links(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let (_demo, operator) = authorize_demo_operator(&state, &headers).await?;
    let mut durable_links = Vec::new();
    // Cibles accordées, même retirées de l'env : leurs durables
    // doivent rester visibles et révocables.
    if !operator.granted_targets.is_empty() {
        let placeholders = (0..operator.granted_targets.len())
            .map(|index| format!("${}", index + 1))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "SELECT id, tenant_id, created_at, last_used_at, issued_by_actor \
             FROM demo_invitations \
             WHERE kind = 'durable' AND revoked_at IS NULL \
               AND parent_invitation_id IS NULL \
               AND tenant_id IN ({placeholders}) \
             ORDER BY created_at DESC, id DESC"
        );
        let mut query = sqlx::query(&sql);
        for tenant_id in &operator.granted_targets {
            query = query.bind(tenant_id);
        }
        for row in query.fetch_all(&state.pool).await? {
            durable_links.push(json!({
                "invitation_id": row.try_get::<String, _>("id")?,
                "tenant_id": row.try_get::<String, _>("tenant_id")?,
                "created_at": row.try_get::<i64, _>("created_at")?,
                "last_used_at": row.try_get::<Option<i64>, _>("last_used_at")?,
                "issued_by_actor": row.try_get::<Option<String>, _>("issued_by_actor")?,
            }));
        }
    }
    Ok(no_store_json(json!({
        "tenant_ids": operator.targets,
        "durable_links": durable_links,
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DemoLinkIssueRequest {
    tenant_id: String,
    kind: DemoLinkKind,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum DemoLinkKind {
    Disposable,
    Durable,
}

impl DemoLinkKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Disposable => "disposable",
            Self::Durable => "durable",
        }
    }
}

/// `POST /settings/demo-links` (#167) : émission par un opérateur
/// habilité, même origine + CSRF (middleware), code généré côté
/// serveur, lien construit depuis `OHADA_PUBLIC_ORIGIN` — jamais
/// depuis l'origine cliente ni l'URL API manuelle. Invitation et
/// audit dans la même transaction ; le lien complet n'existe que
/// dans cette réponse `no-store` (jamais en base, audit ou log).
/// Générer ne change ni le tenant actif ni la session opérateur.
pub(crate) async fn issue_demo_link(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Result<Response, ApiError> {
    let (demo, operator) = authorize_demo_operator(&state, &headers).await?;
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    let request = if content_type.starts_with("application/json") {
        serde_json::from_slice::<DemoLinkIssueRequest>(&body).ok()
    } else {
        None
    };
    let Some(request) = request else {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "invalid request"));
    };
    if !operator.targets.iter().any(|id| id == &request.tenant_id) {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "insufficient scope"));
    }
    let now = unix_timestamp()?;
    let invitation_id = Uuid::new_v4().to_string();
    let identity_id = Uuid::new_v4().to_string();
    let code = random_secret();
    let code_hash = hash_secret(&state.token_hash_key, "demo-code", &code)?;
    let expires_at = match request.kind {
        DemoLinkKind::Disposable => now + DEMO_CODE_TTL_SECONDS,
        DemoLinkKind::Durable => DEMO_DURABLE_EXPIRES_AT,
    };
    let mut tx = state.pool.begin().await?;
    if !lock_demo_operator_target(&mut tx, &operator.identity_id, &request.tenant_id).await? {
        tx.rollback().await?;
        return Err(ApiError::new(StatusCode::FORBIDDEN, "insufficient scope"));
    }
    if !reserve_demo_link_issue(&mut tx, &state, &operator.identity_id, now).await? {
        tx.rollback().await?;
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "rate limit exceeded",
        ));
    }
    sqlx::query(
        "INSERT INTO browser_identities \
         (id, issuer, subject, tenant_id, actor_id, display_email, scopes, \
          disabled_at, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, 'demo-guest', NULL, 'read', NULL, $5, $5)",
    )
    .bind(&identity_id)
    .bind(DEMO_ISSUER)
    .bind(&invitation_id)
    .bind(&request.tenant_id)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO demo_invitations \
         (id, code_hash, tenant_id, identity_id, created_at, expires_at, \
          consumed_at, revoked_at, session_id_hash, kind, \
          parent_invitation_id, issued_by_identity_id, issued_by_actor, last_used_at) \
         VALUES ($1, $2, $3, $4, $5, $6, NULL, NULL, NULL, $7, NULL, $8, $9, NULL)",
    )
    .bind(&invitation_id)
    .bind(&code_hash)
    .bind(&request.tenant_id)
    .bind(&identity_id)
    .bind(now)
    .bind(expires_at)
    .bind(request.kind.as_str())
    .bind(&operator.identity_id)
    .bind(&operator.actor_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO audit_log (id, tenant_id, actor, action, entity, entity_id, detail_json, at) \
         VALUES ($1, $2, $3, 'DEMO_ISSUED', 'DEMO_INVITATION', $4, $5, CAST(CURRENT_TIMESTAMP AS TEXT))",
    )
    .bind(Uuid::new_v4().to_string())
    .bind(&request.tenant_id)
    .bind(&operator.actor_id)
    .bind(&invitation_id)
    .bind(
        json!({
            "detail": "issued",
            "kind": request.kind.as_str(),
            "operator_identity_id": operator.identity_id,
        })
        .to_string(),
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    let mut response = (
        StatusCode::CREATED,
        Json(json!({
            "invitation_id": invitation_id,
            "tenant_id": request.tenant_id,
            "kind": request.kind.as_str(),
            "link": format!("{}/connexion/demo#code={code}", demo.public_origin()),
            "expires_at": match request.kind {
                DemoLinkKind::Disposable => Some(expires_at),
                DemoLinkKind::Durable => None,
            },
            "session_ttl_seconds": DEMO_SESSION_TTL_SECONDS,
        })),
    )
        .into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    response.headers_mut().insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    Ok(response)
}

/// `POST /settings/demo-links/{invitation_id}/revoke` (#167) :
/// révocation manuelle (durable listé dans Réglages ; jetable
/// aussi accepté par identifiant), opérateur habilité sur la
/// cible, même origine + CSRF. Cascade dans la même transaction :
/// invitation, enfants d'un lien durable, identités désactivées,
/// sessions fermées, audit sans secret. Répétée : idempotente,
/// audit seulement si quelque chose se ferme effectivement.
pub(crate) async fn revoke_demo_link(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(invitation_id): Path<String>,
    body: axum::body::Bytes,
) -> Result<Response, ApiError> {
    let (_demo, operator) = authorize_demo_operator(&state, &headers).await?;
    if !body.is_empty()
        && serde_json::from_slice::<serde_json::Map<String, Value>>(&body)
            .map(|map| !map.is_empty())
            .unwrap_or(true)
    {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "invalid request"));
    }
    let row = sqlx::query(
        "SELECT tenant_id, kind, parent_invitation_id \
         FROM demo_invitations WHERE id = $1",
    )
    .bind(&invitation_id)
    .fetch_optional(&state.pool)
    .await?;
    let Some(row) = row else {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "not found"));
    };
    if row
        .try_get::<Option<String>, _>("parent_invitation_id")?
        .is_some()
    {
        // Un enfant d'échange ne se révoque pas directement :
        // seul le lien parent (durable ou jetable) est adressable.
        return Err(ApiError::new(StatusCode::NOT_FOUND, "not found"));
    }
    let tenant_id: String = row.try_get("tenant_id")?;
    let kind: String = row.try_get("kind")?;
    // Cible accordée suffit pour révoquer, même si le tenant a
    // été retiré de OHADA_DEMO_TENANT_IDS entre-temps.
    if !operator.granted_targets.iter().any(|id| id == &tenant_id) {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "insufficient scope"));
    }
    let now = unix_timestamp()?;
    let mut tx = state.pool.begin().await?;
    if !lock_demo_operator_target(&mut tx, &operator.identity_id, &tenant_id).await? {
        tx.rollback().await?;
        return Err(ApiError::new(StatusCode::FORBIDDEN, "insufficient scope"));
    }
    let transitioned = sqlx::query(
        "UPDATE demo_invitations \
         SET revoked_at = $1, claim_hash = NULL, claim_expires_at = NULL \
         WHERE id = $2 AND revoked_at IS NULL",
    )
    .bind(now)
    .bind(&invitation_id)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    let children = sqlx::query(
        "UPDATE demo_invitations \
         SET revoked_at = $1, claim_hash = NULL, claim_expires_at = NULL \
         WHERE parent_invitation_id = $2 AND revoked_at IS NULL",
    )
    .bind(now)
    .bind(&invitation_id)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    let identities = sqlx::query(
        "UPDATE browser_identities SET disabled_at = $1, updated_at = $1 \
         WHERE disabled_at IS NULL AND id IN \
           (SELECT identity_id FROM demo_invitations \
            WHERE id = $2 OR parent_invitation_id = $2)",
    )
    .bind(now)
    .bind(&invitation_id)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    let sessions = sqlx::query(
        "UPDATE browser_sessions SET revoked_at = $1 \
         WHERE revoked_at IS NULL AND identity_id IN \
           (SELECT identity_id FROM demo_invitations \
            WHERE id = $2 OR parent_invitation_id = $2)",
    )
    .bind(now)
    .bind(&invitation_id)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if transitioned + children + identities + sessions > 0 {
        sqlx::query(
            "INSERT INTO audit_log (id, tenant_id, actor, action, entity, entity_id, detail_json, at) \
             VALUES ($1, $2, $3, 'DEMO_REVOKED', 'DEMO_INVITATION', $4, $5, CAST(CURRENT_TIMESTAMP AS TEXT))",
        )
        .bind(Uuid::new_v4().to_string())
        .bind(&tenant_id)
        .bind(&operator.actor_id)
        .bind(&invitation_id)
        .bind(
            json!({
                "detail": "revoked",
                "kind": kind,
                "operator_identity_id": operator.identity_id,
            })
            .to_string(),
        )
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(no_store_json(json!({
        "status": if transitioned > 0 { "revoked" } else { "already_revoked" },
        "invitation_id": invitation_id,
        "tenant_id": tenant_id,
        "kind": kind,
    })))
}

/// Nettoyage opportuniste (#164) : invitations terminales
/// (consommées, révoquées ou expirées) au-delà de la rétention,
/// leurs sessions et leur identité dédiée. L'audit reste. Ne touche
/// ni aux invitations récentes, ni aux sessions Google, ni aux
/// jetons tenant.
/// Nettoyage hors chemin public : tâche de fond du binaire
/// (démarrage puis périodique) et commande opérateur `purge`.
/// Jamais déclenché par une requête d'échange.
pub async fn purge_demo_records_once(state: &AppState) -> bool {
    match unix_timestamp() {
        Ok(now) => purge_demo_records(state, now).await.is_ok(),
        Err(_) => false,
    }
}

async fn purge_demo_records(state: &AppState, now: i64) -> Result<(), ApiError> {
    let cutoff = now - DEMO_RETENTION_SECONDS;
    // Terminal : révoqué, consommé ou expiré au-delà de la
    // rétention. Un parent durable actif (jamais consommé,
    // expiration sentinelle) n'est jamais terminal ; un parent
    // révoqué ne part qu'après ses enfants (clé étrangère), donc
    // enfants d'abord, parents sans enfant restant ensuite.
    let terminal = "COALESCE(revoked_at, consumed_at, expires_at) < $1";
    sqlx::query(&format!(
        "DELETE FROM browser_sessions WHERE identity_id IN \
         (SELECT identity_id FROM demo_invitations WHERE {terminal})"
    ))
    .bind(cutoff)
    .execute(&state.pool)
    .await?;
    sqlx::query(&format!(
        "DELETE FROM demo_invitations \
         WHERE parent_invitation_id IS NOT NULL AND {terminal}"
    ))
    .bind(cutoff)
    .execute(&state.pool)
    .await?;
    sqlx::query(&format!(
        "DELETE FROM demo_invitations WHERE {terminal} \
           AND NOT EXISTS (SELECT 1 FROM demo_invitations child \
             WHERE child.parent_invitation_id = demo_invitations.id)"
    ))
    .bind(cutoff)
    .execute(&state.pool)
    .await?;
    sqlx::query(
        "DELETE FROM browser_identities WHERE issuer = $1 \
         AND id NOT IN (SELECT identity_id FROM demo_invitations)",
    )
    .bind(DEMO_ISSUER)
    .execute(&state.pool)
    .await?;
    // Claims expirés non présentés : la session créée à l'échange
    // n'a jamais été déposée en cookie, elle est révoquée et le
    // claim effacé (l'invitation reste consommée, usage unique).
    sqlx::query(
        "UPDATE browser_sessions SET revoked_at = $1 \
         WHERE revoked_at IS NULL AND id_hash IN \
           (SELECT session_id_hash FROM demo_invitations \
            WHERE claim_hash IS NOT NULL AND claim_expires_at <= $1)",
    )
    .bind(now)
    .execute(&state.pool)
    .await?;
    sqlx::query(
        "UPDATE demo_invitations SET claim_hash = NULL, claim_expires_at = NULL \
         WHERE claim_hash IS NOT NULL AND claim_expires_at <= $1",
    )
    .bind(now)
    .execute(&state.pool)
    .await?;
    // Compteurs de quota par source : rétention bornée, seuls les
    // compteurs démo (clé préfixée) inactifs et déverrouillés sont
    // supprimés ; les compteurs Bearer <redacted> sont jamais touchés.
    sqlx::query(
        "DELETE FROM api_auth_state \
         WHERE token_hash LIKE $1 AND updated_at < $2 \
           AND (locked_until IS NULL OR locked_until <= $3)",
    )
    .bind(format!("{DEMO_QUOTA_KEY_PREFIX}%"))
    .bind(now - DEMO_QUOTA_RETENTION_SECONDS)
    .bind(now)
    .execute(&state.pool)
    .await?;
    // Compteurs d'allocation de liaison (#166 tour 7) : même
    // rétention bornée, préfixe propre, hors chemin public.
    sqlx::query(
        "DELETE FROM api_auth_state \
         WHERE token_hash LIKE $1 AND updated_at < $2 \
           AND (locked_until IS NULL OR locked_until <= $3)",
    )
    .bind(format!("{BROWSER_BINDING_QUOTA_KEY_PREFIX}%"))
    .bind(now - DEMO_QUOTA_RETENTION_SECONDS)
    .bind(now)
    .execute(&state.pool)
    .await?;
    // Compteurs d'émission opérateur et d'échange durable
    // (#167) : même rétention bornée, préfixes propres, hors
    // chemin public.
    sqlx::query(
        "DELETE FROM api_auth_state \
         WHERE (token_hash LIKE $1 OR token_hash LIKE $4) \
           AND updated_at < $2 \
           AND (locked_until IS NULL OR locked_until <= $3)",
    )
    .bind(format!("{DEMO_LINK_ISSUE_QUOTA_KEY_PREFIX}%"))
    .bind(now - DEMO_QUOTA_RETENTION_SECONDS)
    .bind(now)
    .bind(format!("{DEMO_DURABLE_EXCHANGE_QUOTA_KEY_PREFIX}%"))
    .execute(&state.pool)
    .await?;
    // Verrous de liaison (#166 tour 6) : le callback Google et la
    // déconnexion alimentent cette table même flag démo fermé, la
    // purge tourne donc aussi flag fermé (tâche de fond du
    // binaire). Suppression seulement au-delà de la rétention ET
    // sans liaison active : aucune session non révoquée/non
    // expirée, aucune transaction OIDC en cours, aucun claim démo
    // en cours sur cette liaison. Une transition en vol tient le
    // verrou de ligne (PostgreSQL) : le DELETE attend, puis
    // réévalue `updated_at` rafraîchi et ne supprime pas.
    sqlx::query(
        "DELETE FROM browser_binding_locks \
         WHERE updated_at < $1 \
           AND NOT EXISTS (SELECT 1 FROM browser_sessions \
             WHERE browser_binding_hash = browser_binding_locks.binding_hash \
               AND revoked_at IS NULL AND expires_at > $2) \
           AND NOT EXISTS (SELECT 1 FROM oidc_transactions \
             WHERE browser_binding_hash = browser_binding_locks.binding_hash \
               AND expires_at > $2) \
           AND NOT EXISTS (SELECT 1 FROM demo_invitations d \
             JOIN browser_sessions s ON s.id_hash = d.session_id_hash \
             WHERE s.browser_binding_hash = browser_binding_locks.binding_hash \
               AND d.claim_hash IS NOT NULL AND d.claim_expires_at > $2)",
    )
    .bind(now - BROWSER_BINDING_LOCK_RETENTION_SECONDS)
    .bind(now)
    .execute(&state.pool)
    .await?;
    Ok(())
}

/// Source de la requête pour le quota d'échange.
/// Hors chaîne de confiance explicitement établie par
/// l'opérateur, `X-Forwarded-For` est entièrement ignoré : un
/// client direct ne peut pas changer de compteur en forgeant
/// l'en-tête, seul le pair TCP compte. Chaîne de confiance
/// établie (ex. Cloud Run direct `run.app`, aucun load balancer
/// devant, front-end Google qui ajoute l'adresse du client en
/// DERNIÈRE entrée) : toutes les occurrences de l'en-tête sont
/// lues dans l'ordre, bornées en nombre/taille/entrées, et seule
/// la dernière entrée compte — les entrées à gauche, fournies
/// par le client, sont ignorées. En-tête inexploitable ou hors
/// bornes : repli pair TCP. IPv6 regroupée par préfixe /64.
/// Aucune adresse stockée en clair : seule sa clé hachée l'est.
fn demo_source(
    headers: &HeaderMap,
    peer: Option<SocketAddr>,
    trust_x_forwarded_for: bool,
) -> String {
    let forwarded = if trust_x_forwarded_for {
        let values: Vec<&str> = headers
            .get_all("x-forwarded-for")
            .iter()
            .filter_map(|value| value.to_str().ok())
            .collect();
        let total_bytes: usize = values.iter().map(|value| value.len()).sum();
        if values.is_empty()
            || values.len() > DEMO_XFF_MAX_VALUES
            || total_bytes > DEMO_XFF_MAX_BYTES
        {
            None
        } else {
            let entries: Vec<&str> = values
                .iter()
                .flat_map(|value| value.split(','))
                .map(str::trim)
                .filter(|entry| !entry.is_empty())
                .collect();
            if entries.is_empty() || entries.len() > DEMO_XFF_MAX_ENTRIES {
                None
            } else {
                entries
                    .last()
                    .and_then(|entry| entry.parse::<IpAddr>().ok())
            }
        }
    } else {
        None
    };
    let ip = forwarded.or_else(|| peer.map(|addr| addr.ip()));
    match ip {
        Some(IpAddr::V4(v4)) => format!("v4:{v4}"),
        Some(IpAddr::V6(v6)) => {
            let segments = v6.segments();
            format!(
                "v6:{:x}:{:x}:{:x}:{:x}::/64",
                segments[0], segments[1], segments[2], segments[3]
            )
        }
        None => "unknown".to_owned(),
    }
}

fn demo_quota_key(state: &AppState, source: &str) -> Result<String, ApiError> {
    // Préfixe de domaine : les compteurs démo sont identifiables
    // pour la purge de rétention sans exposer l'adresse (hachée).
    Ok(format!(
        "{DEMO_QUOTA_KEY_PREFIX}{}",
        hash_secret(&state.token_hash_key, "demo-exchange-source", source)?
    ))
}

async fn demo_exchange_locked(
    state: &AppState,
    quota_key: &str,
    now: i64,
) -> Result<bool, ApiError> {
    let locked_until: Option<i64> =
        sqlx::query_scalar("SELECT locked_until FROM api_auth_state WHERE token_hash = $1")
            .bind(quota_key)
            .fetch_optional(&state.pool)
            .await?
            .flatten();
    Ok(locked_until.is_some_and(|until| until > now))
}

/// Enregistre un échec d'échange dans le quota de la source,
/// partagé entre instances ; verrouille cette source seule.
async fn record_demo_exchange_failure(
    state: &AppState,
    quota_key: &str,
    now: i64,
) -> Result<(), ApiError> {
    sqlx::query(
        "INSERT INTO api_auth_state \
         (token_hash, failures, failure_window_start, locked_until, rate_window_start, request_count, updated_at) \
         VALUES ($1, 1, $2, NULL, $2, 0, $2) \
         ON CONFLICT (token_hash) DO UPDATE SET \
           failures = CASE WHEN $2 - api_auth_state.failure_window_start >= $3 \
                           THEN 1 ELSE api_auth_state.failures + 1 END, \
           failure_window_start = CASE WHEN $2 - api_auth_state.failure_window_start >= $3 \
                                       THEN $2 ELSE api_auth_state.failure_window_start END, \
           locked_until = CASE \
             WHEN CASE WHEN $2 - api_auth_state.failure_window_start >= $3 \
                       THEN 1 ELSE api_auth_state.failures + 1 END >= $4 \
             THEN $2 + $5 ELSE NULL END, \
           updated_at = $2",
    )
    .bind(quota_key)
    .bind(now)
    .bind(DEMO_EXCHANGE_FAILURE_WINDOW_SECONDS)
    .bind(DEMO_EXCHANGE_FAILURE_LIMIT)
    .bind(DEMO_EXCHANGE_LOCK_SECONDS)
    .execute(&state.pool)
    .await?;
    Ok(())
}

#[derive(Deserialize)]
struct DemoExchangeRequest {
    code: Option<String>,
}

/// `POST /auth/demo/exchange` (#164) : échange du code d'invitation
/// (corps JSON uniquement, même origine exacte) contre la session
/// navigateur du socle #163. Jetable : consommation atomique à
/// usage unique et création de session dans la même transaction,
/// deux POST concurrents (y compris sur deux instances), un seul
/// gagne. Durable (#167) : le parent n'est jamais consommé,
/// chaque échange crée un enfant jetable déjà consommé portant
/// claim et session, réutilisable jusqu'à révocation manuelle.
/// Aucune session active n'est remplacée silencieusement (409,
/// code non consommé). Tenant et scopes viennent de l'invitation
/// et de la liste explicite, jamais du navigateur. Aucun cookie
/// n'est déposé ici : la réponse rend un claim court, en mémoire
/// navigateur seulement, que `POST /auth/demo/claim` présente
/// après revalidation multi-onglets ; c'est le claim, et lui
/// seul, qui dépose le cookie (voir `demo_claim`).
pub(crate) async fn demo_exchange(
    State(state): State<AppState>,
    peer: Option<ConnectInfo<SocketAddr>>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Result<Response, ApiError> {
    let Some(demo) = state.browser_auth.demo_config().cloned() else {
        // Flag fermé : arrêt complet, rien n'est consommé.
        return Ok(demo_refusal(StatusCode::NOT_FOUND));
    };
    // Validation AVANT tout accès base : une origine étrangère
    // ne consomme rien, n'alimente aucun quota, ne déclenche
    // aucun nettoyage. Même origine exacte exigée (le POST du navigateur envoie
    // Origin) ; un Bearer présent ne se mélange jamais à l'échange.
    let origin = headers
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if origin != demo.public_origin()
        || !content_type.starts_with("application/json")
        || headers.get(header::AUTHORIZATION).is_some()
    {
        return Ok(demo_refusal(StatusCode::FORBIDDEN));
    }
    let now = unix_timestamp()?;
    let quota_key = demo_quota_key(
        &state,
        &demo_source(
            &headers,
            peer.map(|ConnectInfo(addr)| addr),
            demo.trust_x_forwarded_for,
        ),
    )?;
    if demo_exchange_locked(&state, &quota_key, now).await? {
        return Ok(demo_refusal(StatusCode::TOO_MANY_REQUESTS));
    }
    let (binding, binding_cookie) = browser_binding(&state, &headers)?;
    let binding_hash = browser_binding_hash(&state, &binding)?;
    // #166 tour 5 : génération lue dès la liaison connue, avant
    // tout contrôle ; comparée sous verrou dans la transaction.
    let generation_at_start = binding_generation(&state, &binding_hash).await?;
    // Session déjà active (Google ou démo, cookies distincts) :
    // jamais remplacée silencieusement, code non consommé. Même
    // verdict si le cookie Google est tombé mais qu'une session
    // Google de la même liaison navigateur est encore active.
    if any_session_active(&state, &headers).await?
        || active_google_session_for_binding(&state, &binding_hash).await?
    {
        return Ok(demo_exchange_response(
            StatusCode::CONFLICT,
            json!({ "error": "session already active" }),
            None,
        ));
    }
    let code = serde_json::from_slice::<DemoExchangeRequest>(&body)
        .ok()
        .and_then(|request| request.code)
        .filter(|code| {
            (16..=256).contains(&code.len())
                && code
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
        });
    let Some(code) = code else {
        record_demo_exchange_failure(&state, &quota_key, now).await?;
        audit_demo_event(
            &state.pool,
            None,
            "anonymous",
            "DEMO_EXCHANGE_DENIED",
            &hash_secret(&state.token_hash_key, "demo-code-absent", "v1")?,
            "invalid_or_expired",
        )
        .await?;
        return Ok(demo_refusal(StatusCode::UNAUTHORIZED));
    };
    let code_hash = hash_secret(&state.token_hash_key, "demo-code", &code)?;
    let session_id = random_secret();
    let session_hash = hash_secret(&state.token_hash_key, "browser-session", &session_id)?;
    // Claim post-échange : secret court rendu au navigateur (mémoire
    // vive uniquement), stocké haché, jamais l'identifiant de
    // session lui-même. Le claim fera tourner cet identifiant.
    let claim = random_secret();
    let claim_hash = hash_secret(&state.token_hash_key, "demo-claim", &claim)?;
    let claim_expires_at = now + DEMO_CLAIM_TTL_SECONDS;
    let session_expires_at = now + DEMO_SESSION_TTL_SECONDS;
    // Consommation atomique bornée à la liste explicite : un tenant
    // retiré de la liste refuse sans consommer l'invitation.
    let placeholders = (0..demo.tenant_ids.len())
        .map(|index| format!("${}", index + 7))
        .collect::<Vec<_>>()
        .join(", ");
    let consume_sql = format!(
        "UPDATE demo_invitations SET consumed_at = $2, session_id_hash = $3, \
           claim_hash = $5, claim_expires_at = $6 \
         WHERE code_hash = $1 AND kind = 'disposable' \
           AND parent_invitation_id IS NULL \
           AND consumed_at IS NULL AND revoked_at IS NULL \
           AND expires_at > $2 AND expires_at <= created_at + $4 \
           AND tenant_id IN ({placeholders}) \
         RETURNING id, tenant_id, identity_id"
    );
    let mut tx = state.pool.begin().await?;
    // Sérialisation par liaison : verrou tenu jusqu'au commit.
    // Génération changée = bascule Google/déconnexion intercalée
    // depuis le début de la requête : refus 409, code non
    // consommé. Session (Google ou démo) de la liaison devenue
    // active entre-temps : même refus, revérifié sous verrou.
    let (generation_locked, _) = lock_binding(&mut tx, &binding_hash, now).await?;
    let active_for_binding: Option<String> = sqlx::query_scalar(
        "SELECT s.id_hash FROM browser_sessions s \
         JOIN browser_identities i ON i.id = s.identity_id \
         WHERE s.browser_binding_hash = $1 AND s.revoked_at IS NULL \
           AND s.expires_at > $2 AND i.disabled_at IS NULL \
         LIMIT 1",
    )
    .bind(&binding_hash)
    .bind(now)
    .fetch_optional(&mut *tx)
    .await?;
    if generation_locked != generation_at_start || active_for_binding.is_some() {
        tx.rollback().await?;
        return Ok(demo_exchange_response(
            StatusCode::CONFLICT,
            json!({ "error": "session already active" }),
            None,
        ));
    }
    let mut query = sqlx::query(&consume_sql)
        .bind(&code_hash)
        .bind(now)
        .bind(&session_hash)
        .bind(DEMO_CODE_TTL_SECONDS)
        .bind(&claim_hash)
        .bind(claim_expires_at);
    for tenant_id in &demo.tenant_ids {
        query = query.bind(tenant_id);
    }
    let consumed = query.fetch_optional(&mut *tx).await?;
    // #167 : si le code n'est pas un jetable consommable, tenter
    // le parent durable dans la même transaction. La mise à jour
    // de `last_used_at` verrouille la ligne parente : une
    // révocation concurrente se sérialise avant (échange refusé)
    // ou après (cascade sur l'enfant et sa session). Chaque
    // échange durable crée une invitation enfant jetable déjà
    // consommée, portant claim et session du parcours #166 ; le
    // parent n'est jamais consommé et reste réutilisable jusqu'à
    // révocation manuelle. Code invalide/expiré/révoqué/consommé
    // ou tenant hors liste : les deux branches échouent, refus
    // générique indiscernable, quota d'échec alimenté.
    let (invitation_id, tenant_id, identity_id, identity, audit_detail) = match consumed {
        Some(consumed) => {
            let invitation_id: String = consumed.try_get("id")?;
            let tenant_id: String = consumed.try_get("tenant_id")?;
            let identity_id: String = consumed.try_get("identity_id")?;
            let identity = sqlx::query(
                "SELECT issuer, tenant_id, actor_id, scopes, disabled_at \
                 FROM browser_identities WHERE id = $1",
            )
            .bind(&identity_id)
            .fetch_optional(&mut *tx)
            .await?;
            (
                invitation_id,
                tenant_id,
                identity_id,
                identity,
                json!({ "detail": "exchanged", "kind": "disposable" }),
            )
        }
        None => {
            let durable_placeholders = (0..demo.tenant_ids.len())
                .map(|index| format!("${}", index + 3))
                .collect::<Vec<_>>()
                .join(", ");
            let durable_sql = format!(
                "UPDATE demo_invitations SET last_used_at = $2 \
                 WHERE code_hash = $1 AND kind = 'durable' \
                   AND parent_invitation_id IS NULL \
                   AND revoked_at IS NULL AND expires_at > $2 \
                   AND tenant_id IN ({durable_placeholders}) \
                 RETURNING id, tenant_id, identity_id, \
                           issued_by_identity_id, issued_by_actor"
            );
            let mut durable_query = sqlx::query(&durable_sql).bind(&code_hash).bind(now);
            for tenant_id in &demo.tenant_ids {
                durable_query = durable_query.bind(tenant_id);
            }
            let Some(parent) = durable_query.fetch_optional(&mut *tx).await? else {
                tx.rollback().await?;
                record_demo_exchange_failure(&state, &quota_key, now).await?;
                audit_demo_event(
                    &state.pool,
                    None,
                    "anonymous",
                    "DEMO_EXCHANGE_DENIED",
                    &code_hash,
                    "invalid_or_expired",
                )
                .await?;
                return Ok(demo_refusal(StatusCode::UNAUTHORIZED));
            };
            let parent_id: String = parent.try_get("id")?;
            let tenant_id: String = parent.try_get("tenant_id")?;
            let parent_identity_id: String = parent.try_get("identity_id")?;
            let issued_by_identity_id: Option<String> = parent.try_get("issued_by_identity_id")?;
            let issued_by_actor: Option<String> = parent.try_get("issued_by_actor")?;
            let identity = sqlx::query(
                "SELECT issuer, tenant_id, actor_id, scopes, disabled_at \
                 FROM browser_identities WHERE id = $1",
            )
            .bind(&parent_identity_id)
            .fetch_optional(&mut *tx)
            .await?;
            let parent_identity_ok = identity.as_ref().is_some_and(|row| {
                row.try_get::<String, _>("issuer").ok().as_deref() == Some(DEMO_ISSUER)
                    && row.try_get::<String, _>("tenant_id").ok().as_deref()
                        == Some(tenant_id.as_str())
                    && row.try_get::<String, _>("scopes").ok().as_deref() == Some("read")
                    && row
                        .try_get::<Option<i64>, _>("disabled_at")
                        .ok()
                        .flatten()
                        .is_none()
            });
            if !parent_identity_ok {
                tx.rollback().await?;
                record_demo_exchange_failure(&state, &quota_key, now).await?;
                audit_demo_event(
                    &state.pool,
                    None,
                    "anonymous",
                    "DEMO_EXCHANGE_DENIED",
                    &code_hash,
                    "invalid_or_expired",
                )
                .await?;
                return Ok(demo_refusal(StatusCode::UNAUTHORIZED));
            }
            // Quota d'échanges réussis par lien, réservé dans la
            // même transaction avant toute création : au-delà,
            // rollback complet (ni enfant, ni session, ni audit,
            // `last_used_at` inchangé), refus 429 générique.
            if !reserve_demo_durable_exchange(&mut tx, &state, &parent_id, now).await? {
                tx.rollback().await?;
                return Ok(demo_refusal(StatusCode::TOO_MANY_REQUESTS));
            }
            // Enfant jetable : identité dédiée `read`, code interne
            // aléatoire immédiatement oublié (seul son HMAC est
            // stocké), déjà consommé avec le claim de cet échange.
            let child_id = Uuid::new_v4().to_string();
            let child_identity_id = Uuid::new_v4().to_string();
            let child_code_hash =
                hash_secret(&state.token_hash_key, "demo-code", &random_secret())?;
            sqlx::query(
                "INSERT INTO browser_identities \
                 (id, issuer, subject, tenant_id, actor_id, display_email, scopes, \
                  disabled_at, created_at, updated_at) \
                 VALUES ($1, $2, $3, $4, 'demo-guest', NULL, 'read', NULL, $5, $5)",
            )
            .bind(&child_identity_id)
            .bind(DEMO_ISSUER)
            .bind(&child_id)
            .bind(&tenant_id)
            .bind(now)
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                "INSERT INTO demo_invitations \
                 (id, code_hash, tenant_id, identity_id, created_at, expires_at, \
                  consumed_at, revoked_at, session_id_hash, claim_hash, \
                  claim_expires_at, kind, parent_invitation_id, \
                  issued_by_identity_id, issued_by_actor, last_used_at) \
                 VALUES ($1, $2, $3, $4, $5, $6, $5, NULL, $7, $8, $9, \
                         'disposable', $10, $11, $12, $5)",
            )
            .bind(&child_id)
            .bind(&child_code_hash)
            .bind(&tenant_id)
            .bind(&child_identity_id)
            .bind(now)
            .bind(now + DEMO_CODE_TTL_SECONDS)
            .bind(&session_hash)
            .bind(&claim_hash)
            .bind(claim_expires_at)
            .bind(&parent_id)
            .bind(&issued_by_identity_id)
            .bind(&issued_by_actor)
            .execute(&mut *tx)
            .await?;
            (
                parent_id,
                tenant_id,
                child_identity_id,
                identity,
                json!({
                    "detail": "exchanged",
                    "kind": "durable",
                    "child_invitation_id": child_id,
                }),
            )
        }
    };
    // Identité dédiée vérifiée dans la même transaction : émetteur
    // démo, même tenant, `read` seul, active. Toute divergence
    // annule la consommation (rollback), refus générique. Pour un
    // lien durable, l'identité vérifiée est celle du parent et la
    // session naît sous l'identité enfant créée ci-dessus.
    let identity_ok = identity.as_ref().is_some_and(|row| {
        row.try_get::<String, _>("issuer").ok().as_deref() == Some(DEMO_ISSUER)
            && row.try_get::<String, _>("tenant_id").ok().as_deref() == Some(tenant_id.as_str())
            && row.try_get::<String, _>("scopes").ok().as_deref() == Some("read")
            && row
                .try_get::<Option<i64>, _>("disabled_at")
                .ok()
                .flatten()
                .is_none()
    });
    if !identity_ok {
        tx.rollback().await?;
        record_demo_exchange_failure(&state, &quota_key, now).await?;
        audit_demo_event(
            &state.pool,
            None,
            "anonymous",
            "DEMO_EXCHANGE_DENIED",
            &code_hash,
            "invalid_or_expired",
        )
        .await?;
        return Ok(demo_refusal(StatusCode::UNAUTHORIZED));
    }
    let actor_id: String = identity
        .as_ref()
        .and_then(|row| row.try_get("actor_id").ok())
        .unwrap_or_else(|| "demo-guest".to_owned());
    sqlx::query(
        "INSERT INTO browser_sessions \
         (id_hash, identity_id, created_at, expires_at, revoked_at, last_seen_at, browser_binding_hash) \
         VALUES ($1, $2, $3, $4, NULL, $3, $5)",
    )
    .bind(&session_hash)
    .bind(&identity_id)
    .bind(now)
    .bind(session_expires_at)
    .bind(&binding_hash)
    .execute(&mut *tx)
    .await?;
    // Audit par identifiant d'invitation non secret, même transaction.
    sqlx::query(
        "INSERT INTO audit_log (id, tenant_id, actor, action, entity, entity_id, detail_json, at) \
         VALUES ($1, $2, $3, 'DEMO_EXCHANGE', 'DEMO_INVITATION', $4, $5, CAST(CURRENT_TIMESTAMP AS TEXT))",
    )
    .bind(Uuid::new_v4().to_string())
    .bind(&tenant_id)
    .bind(&actor_id)
    .bind(&invitation_id)
    .bind(audit_detail.to_string())
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    // Aucun cookie de session à ce stade : les cookies du
    // navigateur (session Google d'un autre onglet comprise) sont
    // intacts tant que le claim n'a pas été présenté après
    // revalidation. Seule la liaison navigateur est déposée si
    // elle n'existait pas encore.
    Ok(demo_exchange_response(
        StatusCode::OK,
        json!({
            "status": "ok",
            "tenant_id": tenant_id,
            "scopes": ["read"],
            "session_expires_at": session_expires_at,
            "claim": claim,
            "claim_expires_at": claim_expires_at,
        }),
        binding_cookie,
    ))
}

#[derive(Deserialize)]
struct DemoClaimRequest {
    claim: Option<String>,
}

/// Pré-validation commune claim/abort, avant tout accès base pour
/// l'origine : flag, origine exacte, JSON, aucun Bearer. Rend la
/// configuration, la clé de quota de la source et le claim au
/// format valide, ou la réponse de refus déjà construite.
#[allow(clippy::result_large_err)]
fn demo_claim_precheck(
    state: &AppState,
    peer: Option<SocketAddr>,
    headers: &HeaderMap,
    body: &[u8],
) -> Result<(DemoAuthConfig, String, String), Response> {
    let Some(demo) = state.browser_auth.demo_config().cloned() else {
        return Err(demo_refusal(StatusCode::NOT_FOUND));
    };
    let origin = headers
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if origin != demo.public_origin()
        || !content_type.starts_with("application/json")
        || headers.get(header::AUTHORIZATION).is_some()
    {
        return Err(demo_refusal(StatusCode::FORBIDDEN));
    }
    let quota_key = demo_quota_key(
        state,
        &demo_source(headers, peer, demo.trust_x_forwarded_for),
    )
    .map_err(|_| demo_refusal(StatusCode::UNAUTHORIZED))?;
    let claim = serde_json::from_slice::<DemoClaimRequest>(body)
        .ok()
        .and_then(|request| request.claim)
        .filter(|claim| {
            (16..=256).contains(&claim.len())
                && claim
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
        });
    match claim {
        Some(claim) => Ok((demo, quota_key, claim)),
        None => Err(demo_refusal(StatusCode::UNAUTHORIZED)),
    }
}

/// Brûle un claim valide et révoque sa session jamais déposée :
/// la session déjà active (Google notamment) gagne, le claim ne
/// pourra pas être présenté plus tard après une déconnexion.
async fn burn_demo_claim(state: &AppState, claim_hash: &str, now: i64) -> Result<(), ApiError> {
    // #166 tour 5 : liaison de la session du claim verrouillée
    // comme toute transition (ordre unique : verrou d'abord).
    let binding_hash: Option<Option<String>> = sqlx::query_scalar(
        "SELECT s.browser_binding_hash FROM demo_invitations d \
         JOIN browser_sessions s ON s.id_hash = d.session_id_hash \
         WHERE d.claim_hash = $1",
    )
    .bind(claim_hash)
    .fetch_optional(&state.pool)
    .await?;
    let mut tx = state.pool.begin().await?;
    if let Some(Some(binding_hash)) = &binding_hash {
        lock_binding(&mut tx, binding_hash, now).await?;
    }
    let row = sqlx::query(
        "UPDATE demo_invitations SET claim_hash = NULL, claim_expires_at = NULL \
         WHERE claim_hash = $1 AND claim_expires_at > $2 \
         RETURNING session_id_hash",
    )
    .bind(claim_hash)
    .bind(now)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(row) = row {
        let session_hash: Option<String> = row.try_get("session_id_hash")?;
        if let Some(session_hash) = session_hash {
            sqlx::query(
                "UPDATE browser_sessions SET revoked_at = $1 \
                 WHERE id_hash = $2 AND revoked_at IS NULL",
            )
            .bind(now)
            .bind(&session_hash)
            .execute(&mut *tx)
            .await?;
        }
    }
    tx.commit().await?;
    Ok(())
}

/// `POST /auth/demo/claim` (#164 tour 2) : second temps de
/// l'échange. Le navigateur a revalidé son état multi-onglets
/// (génération/configuration inchangées, `/me` sans session) ;
/// le serveur revérifie ici, au moment du dépôt, qu'aucune
/// session Google/démo n'est active — une session Google ouverte
/// entre-temps dans un autre onglet n'est jamais écrasée (409,
/// claim brûlé, aucun Set-Cookie). Sinon le claim est consommé
/// atomiquement, l'identifiant de session tourne et le cookie
/// démo distinct est déposé, dans la même transaction.
pub(crate) async fn demo_claim(
    State(state): State<AppState>,
    peer: Option<ConnectInfo<SocketAddr>>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Result<Response, ApiError> {
    let (demo, quota_key, claim) =
        match demo_claim_precheck(&state, peer.map(|ConnectInfo(addr)| addr), &headers, &body) {
            Ok(parts) => parts,
            Err(response) => return Ok(response),
        };
    let now = unix_timestamp()?;
    if demo_exchange_locked(&state, &quota_key, now).await? {
        return Ok(demo_refusal(StatusCode::TOO_MANY_REQUESTS));
    }
    let claim_hash = hash_secret(&state.token_hash_key, "demo-claim", &claim)?;
    if any_session_active(&state, &headers).await? {
        burn_demo_claim(&state, &claim_hash, now).await?;
        return Ok(demo_exchange_response(
            StatusCode::CONFLICT,
            json!({ "error": "session already active" }),
            None,
        ));
    }
    // Liaison navigateur : le claim ne dépose le cookie que dans
    // le navigateur de l'échange. Liaison absente ou divergente
    // (bascule Google parallèle depuis un navigateur vierge, le
    // navigateur n'a conservé que la liaison Google) = claim
    // brûlé, session démo révoquée, aucun cookie déposé.
    let presented_binding_hash = match presented_browser_binding(&state, &headers) {
        Some(binding) => Some(browser_binding_hash(&state, &binding)?),
        None => None,
    };
    // #166 tour 5 : génération au début du claim, comparée sous
    // verrou (bascule Google/déconnexion intercalée = claim brûlé).
    let generation_at_start = match &presented_binding_hash {
        Some(binding_hash) => Some(binding_generation(&state, binding_hash).await?),
        None => None,
    };
    let stored_binding_hash: Option<Option<String>> = sqlx::query_scalar(
        "SELECT s.browser_binding_hash FROM demo_invitations d \
         JOIN browser_sessions s ON s.id_hash = d.session_id_hash \
         WHERE d.claim_hash = $1 AND d.claim_expires_at > $2",
    )
    .bind(&claim_hash)
    .bind(now)
    .fetch_optional(&state.pool)
    .await?;
    if let Some(stored) = stored_binding_hash {
        if stored.is_none() || stored != presented_binding_hash {
            burn_demo_claim(&state, &claim_hash, now).await?;
            return Ok(demo_exchange_response(
                StatusCode::CONFLICT,
                json!({ "error": "session already active" }),
                None,
            ));
        }
    }
    let placeholders = (0..demo.tenant_ids.len())
        .map(|index| format!("${}", index + 3))
        .collect::<Vec<_>>()
        .join(", ");
    let claim_sql = format!(
        "UPDATE demo_invitations SET claim_hash = NULL, claim_expires_at = NULL \
         WHERE claim_hash = $1 AND claim_expires_at > $2 AND revoked_at IS NULL \
           AND tenant_id IN ({placeholders}) \
           AND NOT EXISTS (SELECT 1 FROM demo_invitations parent \
             WHERE parent.id = demo_invitations.parent_invitation_id \
               AND parent.revoked_at IS NOT NULL) \
         RETURNING id, tenant_id, identity_id, session_id_hash, parent_invitation_id"
    );
    let mut tx = state.pool.begin().await?;
    if let (Some(binding_hash), Some(generation_at_start)) =
        (&presented_binding_hash, generation_at_start)
    {
        let (generation_locked, _) = lock_binding(&mut tx, binding_hash, now).await?;
        // Session Google de la liaison devenue active entre-temps
        // (cookie Google tombé inclus) : même verdict que la
        // génération changée, revérifié sous verrou.
        let google_active: Option<String> = sqlx::query_scalar(
            "SELECT s.id_hash FROM browser_sessions s \
             JOIN browser_identities i ON i.id = s.identity_id \
             WHERE s.browser_binding_hash = $1 AND s.revoked_at IS NULL \
               AND s.expires_at > $2 AND i.issuer != $3 AND i.disabled_at IS NULL \
             LIMIT 1",
        )
        .bind(binding_hash)
        .bind(now)
        .bind(DEMO_ISSUER)
        .fetch_optional(&mut *tx)
        .await?;
        if generation_locked != generation_at_start || google_active.is_some() {
            tx.rollback().await?;
            burn_demo_claim(&state, &claim_hash, now).await?;
            return Ok(demo_exchange_response(
                StatusCode::CONFLICT,
                json!({ "error": "session already active" }),
                None,
            ));
        }
    }
    let mut query = sqlx::query(&claim_sql).bind(&claim_hash).bind(now);
    for tenant_id in &demo.tenant_ids {
        query = query.bind(tenant_id);
    }
    let claimed = query.fetch_optional(&mut *tx).await?;
    let Some(claimed) = claimed else {
        tx.rollback().await?;
        record_demo_exchange_failure(&state, &quota_key, now).await?;
        return Ok(demo_refusal(StatusCode::UNAUTHORIZED));
    };
    let invitation_id: String = claimed.try_get("id")?;
    let tenant_id: String = claimed.try_get("tenant_id")?;
    let identity_id: String = claimed.try_get("identity_id")?;
    let old_session_hash: Option<String> = claimed.try_get("session_id_hash")?;
    let parent_invitation_id: Option<String> = claimed.try_get("parent_invitation_id")?;
    let Some(old_session_hash) = old_session_hash else {
        tx.rollback().await?;
        record_demo_exchange_failure(&state, &quota_key, now).await?;
        return Ok(demo_refusal(StatusCode::UNAUTHORIZED));
    };
    // Identité et session revérifiées dans la transaction, comme
    // à l'échange : émetteur démo, même tenant, `read` seul.
    let identity = sqlx::query(
        "SELECT issuer, tenant_id, actor_id, scopes, disabled_at \
         FROM browser_identities WHERE id = $1",
    )
    .bind(&identity_id)
    .fetch_optional(&mut *tx)
    .await?;
    let identity_ok = identity.as_ref().is_some_and(|row| {
        row.try_get::<String, _>("issuer").ok().as_deref() == Some(DEMO_ISSUER)
            && row.try_get::<String, _>("tenant_id").ok().as_deref() == Some(tenant_id.as_str())
            && row.try_get::<String, _>("scopes").ok().as_deref() == Some("read")
            && row
                .try_get::<Option<i64>, _>("disabled_at")
                .ok()
                .flatten()
                .is_none()
    });
    if !identity_ok {
        tx.rollback().await?;
        record_demo_exchange_failure(&state, &quota_key, now).await?;
        return Ok(demo_refusal(StatusCode::UNAUTHORIZED));
    }
    let actor_id: String = identity
        .as_ref()
        .and_then(|row| row.try_get("actor_id").ok())
        .unwrap_or_else(|| "demo-guest".to_owned());
    // Rotation de l'identifiant au dépôt du cookie : l'identifiant
    // créé à l'échange n'a jamais quitté le serveur.
    let session_id = random_secret();
    let session_hash = hash_secret(&state.token_hash_key, "browser-session", &session_id)?;
    let rotated = sqlx::query(
        "UPDATE browser_sessions SET id_hash = $1, last_seen_at = $2 \
         WHERE id_hash = $3 AND revoked_at IS NULL AND expires_at > $2 \
         RETURNING expires_at",
    )
    .bind(&session_hash)
    .bind(now)
    .bind(&old_session_hash)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(rotated) = rotated else {
        tx.rollback().await?;
        record_demo_exchange_failure(&state, &quota_key, now).await?;
        return Ok(demo_refusal(StatusCode::UNAUTHORIZED));
    };
    let session_expires_at: i64 = rotated.try_get("expires_at")?;
    sqlx::query("UPDATE demo_invitations SET session_id_hash = $1 WHERE id = $2")
        .bind(&session_hash)
        .bind(&invitation_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO audit_log (id, tenant_id, actor, action, entity, entity_id, detail_json, at) \
         VALUES ($1, $2, $3, 'DEMO_CLAIM', 'DEMO_INVITATION', $4, $5, CAST(CURRENT_TIMESTAMP AS TEXT))",
    )
    .bind(Uuid::new_v4().to_string())
    .bind(&tenant_id)
    .bind(&actor_id)
    .bind(&invitation_id)
    .bind(
        json!({
            "detail": "claimed",
            "kind": if parent_invitation_id.is_some() { "durable" } else { "disposable" },
            "parent_invitation_id": parent_invitation_id,
        })
        .to_string(),
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(demo_exchange_response(
        StatusCode::OK,
        json!({
            "status": "ok",
            "tenant_id": tenant_id,
            "scopes": ["read"],
            "session_expires_at": session_expires_at,
        }),
        Some(demo_session_cookie(
            &session_id,
            (session_expires_at - now).max(0),
        )),
    ))
}

/// `POST /auth/demo/abort` (#164 tour 2) : le navigateur a détecté
/// un changement multi-onglets après l'échange (session Google,
/// configuration manuelle) ; il brûle le claim et révoque la
/// session démo jamais déposée, sans toucher aux cookies Google/démo.
/// Idempotent pour un claim déjà brûlé/expiré : refus générique.
pub(crate) async fn demo_abort(
    State(state): State<AppState>,
    peer: Option<ConnectInfo<SocketAddr>>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Result<Response, ApiError> {
    let (_demo, quota_key, claim) =
        match demo_claim_precheck(&state, peer.map(|ConnectInfo(addr)| addr), &headers, &body) {
            Ok(parts) => parts,
            Err(response) => return Ok(response),
        };
    let now = unix_timestamp()?;
    if demo_exchange_locked(&state, &quota_key, now).await? {
        return Ok(demo_refusal(StatusCode::TOO_MANY_REQUESTS));
    }
    let claim_hash = hash_secret(&state.token_hash_key, "demo-claim", &claim)?;
    let existed: Option<String> = sqlx::query_scalar(
        "SELECT id FROM demo_invitations \
         WHERE claim_hash = $1 AND claim_expires_at > $2",
    )
    .bind(&claim_hash)
    .bind(now)
    .fetch_optional(&state.pool)
    .await?;
    if existed.is_none() {
        record_demo_exchange_failure(&state, &quota_key, now).await?;
        return Ok(demo_refusal(StatusCode::UNAUTHORIZED));
    }
    burn_demo_claim(&state, &claim_hash, now).await?;
    Ok(demo_exchange_response(
        StatusCode::OK,
        json!({ "status": "aborted" }),
        None,
    ))
}

/// Session Google active pour cette liaison navigateur, même si
/// son cookie n'est plus présenté (tombé/expiré côté navigateur
/// mais pas encore expiré côté serveur).
async fn active_google_session_for_binding(
    state: &AppState,
    binding_hash: &str,
) -> Result<bool, ApiError> {
    let now = unix_timestamp()?;
    let found: Option<String> = sqlx::query_scalar(
        "SELECT s.id_hash FROM browser_sessions s \
         JOIN browser_identities i ON i.id = s.identity_id \
         WHERE s.browser_binding_hash = $1 AND s.revoked_at IS NULL \
           AND s.expires_at > $2 AND i.issuer != $3 AND i.disabled_at IS NULL \
         LIMIT 1",
    )
    .bind(binding_hash)
    .bind(now)
    .bind(DEMO_ISSUER)
    .fetch_optional(&state.pool)
    .await?;
    Ok(found.is_some())
}

/// Une session Google ou démo valable est-elle présentée (cookies
/// distincts #166 tour 3) ? Garde d'échange/claim démo : aucune
/// des deux n'est jamais remplacée silencieusement.
async fn any_session_active(state: &AppState, headers: &HeaderMap) -> Result<bool, ApiError> {
    for cookie_name in [SESSION_COOKIE, DEMO_SESSION_COOKIE] {
        if let Some(session_id) = cookie_value(headers, cookie_name) {
            if session_is_valid(state, &session_id).await? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// Session présentée encore valable (Google activé, non révoquée,
/// non expirée, identité active) : décide si la garde CSRF s'applique
/// ou si la requête doit aller jusqu'à `authenticate` pour un 401.
pub(crate) async fn session_is_valid(state: &AppState, session_id: &str) -> Result<bool, ApiError> {
    if !state.browser_auth.enabled() && !state.browser_auth.demo_enabled() {
        return Ok(false);
    }
    let session_hash = hash_secret(&state.token_hash_key, "browser-session", session_id)?;
    let now = unix_timestamp()?;
    let row = sqlx::query(
        "SELECT i.issuer, i.tenant_id, i.scopes FROM browser_sessions s \
         JOIN browser_identities i ON i.id = s.identity_id \
         WHERE s.id_hash = $1 AND s.revoked_at IS NULL \
           AND s.expires_at > $2 AND i.disabled_at IS NULL",
    )
    .bind(&session_hash)
    .bind(now)
    .fetch_optional(&state.pool)
    .await?;
    let Some(row) = row else {
        return Ok(false);
    };
    let issuer: String = row.try_get("issuer")?;
    if issuer == DEMO_ISSUER {
        let tenant_id: String = row.try_get("tenant_id")?;
        let scopes: String = row.try_get("scopes")?;
        return Ok(scopes == "read"
            && state
                .browser_auth
                .demo_config()
                .is_some_and(|demo| demo.tenant_allowed(&tenant_id)));
    }
    Ok(state.browser_auth.enabled())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{connect_database, router, run_migrations, ApiScope, TenantCredential};
    use axum::body::{to_bytes, Body};
    use axum::http::Request;
    use std::collections::HashMap;
    use std::sync::Mutex;
    use tower::ServiceExt;

    const ISSUER: &str = "https://issuer.example.test";
    const ORIGIN: &str = "https://app.example.test";

    fn config() -> GoogleAuthConfig {
        GoogleAuthConfig {
            issuer: ISSUER.to_owned(),
            client_id: "client-test".to_owned(),
            client_secret: "secret-test".to_owned(),
            public_origin: ORIGIN.to_owned(),
            session_ttl_seconds: 14_400,
        }
    }

    #[test]
    fn config_disabled_by_default_and_strict_when_enabled() {
        let empty = |_: &str| None;
        assert!(parse_google_auth_config(empty).expect("disabled").is_none());
        let bad_flag = |name: &str| (name == "OHADA_GOOGLE_AUTH_ENABLED").then(|| "oui".to_owned());
        assert!(parse_google_auth_config(bad_flag).is_err());
        let incomplete =
            |name: &str| (name == "OHADA_GOOGLE_AUTH_ENABLED").then(|| "true".to_owned());
        assert!(parse_google_auth_config(incomplete).is_err());
        let full = |name: &str| match name {
            "OHADA_GOOGLE_AUTH_ENABLED" => Some("true".to_owned()),
            "GOOGLE_OIDC_ISSUER" => Some("https://accounts.google.com".to_owned()),
            "GOOGLE_OIDC_CLIENT_ID" => Some("client".to_owned()),
            "GOOGLE_OIDC_CLIENT_SECRET" => Some("secret".to_owned()),
            "OHADA_PUBLIC_ORIGIN" => Some("https://app.example.test/".to_owned()),
            _ => None,
        };
        let parsed = parse_google_auth_config(full)
            .expect("valid")
            .expect("enabled");
        assert_eq!(parsed.public_origin(), "https://app.example.test");
        assert_eq!(
            parsed.redirect_uri(),
            "https://app.example.test/auth/google/callback"
        );
        assert_eq!(parsed.session_ttl_seconds, 14_400);
        // Origine non exacte / http public refusés.
        for origin in [
            "http://app.example.test",
            "https://app.example.test/chemin",
            "https://user@app.example.test",
            "https://app.example.test?x=1",
        ] {
            let get = |name: &str| match name {
                "OHADA_GOOGLE_AUTH_ENABLED" => Some("true".to_owned()),
                "GOOGLE_OIDC_ISSUER" => Some(ISSUER.to_owned()),
                "GOOGLE_OIDC_CLIENT_ID" => Some("client".to_owned()),
                "GOOGLE_OIDC_CLIENT_SECRET" => Some("secret".to_owned()),
                "OHADA_PUBLIC_ORIGIN" => Some(origin.to_owned()),
                _ => None,
            };
            assert!(parse_google_auth_config(get).is_err(), "{origin}");
        }
    }

    // --- Vérification ID token par la bibliothèque (signature RS256) ---

    // Clé RSA fictive générée pour ce test, aucun usage réel.
    const TEST_RSA_PEM: &str = r#"-----BEGIN RSA PRIVATE KEY-----
MIIEowIBAAKCAQEAtdHlb/2w+HmprATXwWEq+sIu4hsDroNCv9/LPVW1E6JyIYWr
y4dCv4evCLWzwgJnv/DXayXc4/LD2vqkqQm3kaAD9LomdQTJIVs9nR+nUetHemq/
z/kuIQuPIeOxE6V468Z30N1T8/umh7H3VTdnMOYXC0amUvYWz2yukU/+O5b7myg0
4ZKhjIFcxEJOgJmBaAAKpf6raj7jZdyGwtw1HbP7KI7zRNo9lmGpGa7Jorh/5JGc
1XkMpJ3StDRG1Zqpnz7IyIIDH7T08rMLufQvZOGzbg4UEyrnJfZZysWpEheJhwhp
d5dZYkKNHXQ0RKTXgU5+edf0r3HV/vLMkmZEswIDAQABAoIBADHIPqHjPElMRoCq
8sgn6rSt5lhSPTfTCLuwct1gUiwGFmnHR7p6VnRKmkowNf+w2Odc8h6MR2bCWY3j
gqIl3vUocuzW6yCvJsLTUJNsz0tGuFN0VwCCoXa6y33j8eAHNoyX0saFUy9Cf943
hBj5CnABD94ugevFJYm1oDZ5SIrX3UI4BcA7/vybNjiNbIc5ijeFTeOCJh9gKofP
DhyRrLw9cBaOQ5zzyYRTewUcsc0BNVAuHJHesiYdWf7Dz0bwvK3+fCdl1PzRSNAq
Q2GQfGGQQ1Nqq+DKldVdPSlHiCUal59dDBfWsEDj6ryA4aviD/b8G1KaRnOT4BXM
MR1pl4ECgYEA8LAOFlkgsp3Cjhw/CF5t3YOlEiWVe0rPH8hVRCkfHtYVvih7Aoeq
n6qZdvt9k1T+2z3dGrEKZMYL0kb2XsI21HrBBeMx+HcozXX9PYwJ2Cfy01xgN1hT
i2ByJkXZteg/mXsxpEqF79HDbJDMA3whdjFvwrEslYomD5yzyC2HAJsCgYEAwWMY
Le/wSh28mTA8RJVbq2je1MQ0jKmtBrnPiTJzkR3QglYLHwfzmtZ7ZMjTLqHpi8Ab
neB6Av4xNybaaR7qzNQ18OvnbvGAxlbjaG6wDFZuv5pTIvx9U8hwpgP/rK1mTtzd
HMKoEQDboxyG48osA3rXDb/qW6NhLf4XM0edkckCgYBGwktx8IP3Xv/qjY1OZYyB
Ggm2ewwmMgkQe/HtVvWKOEAuJnJ7fO0BgcMaQrdZUByY0eglx7SZicvB5xDZLNm3
v9rtYyy2sjlxpeVsabYfMSdnUfoLa1EsYY9Nhy2JGB1SfvBKL4qOxalhSnRf9edU
exYzM6k60WF9J4GHMTNGTwKBgQC1Aim5paHF3buPrwRaNWqOMCSSBewh1Rds+jJ0
+lINfFiUBjF2pByxyxvII+j29voAopm21kudzYsHUkiQqC2h9udeT5BZ2ZZtDxrf
vurtQWF72dkDIE22RCCcY5XGbK8cFcKojtJ8x87NB4CCadN0lmAAMKgNigkF4ZSZ
nOixcQKBgAMx76Pn7kPYGr09XuFCyfkFalB/anVOr3MbuRpQXSyAbpKuqDojESrY
pCOnijnqleUPX+zwiIVh6w0e7R7IJOqFUzIJXjTlWcF0ufSaBsrXjRJPonYon0k2
gGwMSWdAmVagaFQ8/fSzCNnFvGfkSp61LuAI9kLQnxQHAwBOOWia
-----END RSA PRIVATE KEY-----
"#;

    fn signed_client_and_token(
        issuer: &str,
        audience: &str,
        expires_in_seconds: i64,
        nonce: &str,
        email_verified: bool,
    ) -> (OidcClient, openidconnect::core::CoreIdToken) {
        use openidconnect::core::{
            CoreIdToken, CoreIdTokenClaims, CoreJsonWebKeySet, CoreRsaPrivateSigningKey,
            CoreSubjectIdentifierType,
        };
        use openidconnect::{
            Audience, AuthUrl, EmptyAdditionalClaims, EndUserEmail, JsonWebKeyId, JsonWebKeySetUrl,
            PrivateSigningKey, ResponseTypes, StandardClaims, SubjectIdentifier,
        };
        let signing_key = CoreRsaPrivateSigningKey::from_pem(
            TEST_RSA_PEM,
            Some(JsonWebKeyId::new("test-key".to_owned())),
        )
        .expect("test key");
        let metadata = CoreProviderMetadata::new(
            IssuerUrl::new(ISSUER.to_owned()).expect("issuer"),
            AuthUrl::new(format!("{ISSUER}/authorize")).expect("auth url"),
            JsonWebKeySetUrl::new(format!("{ISSUER}/jwks")).expect("jwks url"),
            vec![ResponseTypes::new(vec![CoreResponseType::Code])],
            vec![CoreSubjectIdentifierType::Public],
            vec![CoreJwsSigningAlgorithm::RsaSsaPkcs1V15Sha256],
            openidconnect::EmptyAdditionalProviderMetadata {},
        );
        let metadata = metadata.set_jwks(CoreJsonWebKeySet::new(vec![
            signing_key.as_verification_key()
        ]));
        let client = CoreClient::from_provider_metadata(
            metadata,
            ClientId::new("client-test".to_owned()),
            Some(ClientSecret::new("secret-test".to_owned())),
        );
        let now = chrono::Utc::now();
        let claims = CoreIdTokenClaims::new(
            IssuerUrl::new(issuer.to_owned()).expect("claim issuer"),
            vec![Audience::new(audience.to_owned())],
            now + chrono::Duration::seconds(expires_in_seconds),
            now,
            StandardClaims::new(SubjectIdentifier::new("sub-1".to_owned()))
                .set_email(Some(EndUserEmail::new("alice@example.test".to_owned())))
                .set_email_verified(Some(email_verified)),
            EmptyAdditionalClaims {},
        )
        .set_nonce(Some(Nonce::new(nonce.to_owned())));
        let token = CoreIdToken::new(
            claims,
            &signing_key,
            CoreJwsSigningAlgorithm::RsaSsaPkcs1V15Sha256,
            None,
            None,
        )
        .expect("sign");
        (client, token)
    }

    #[test]
    fn id_token_verification_accepts_valid_and_refuses_nonconforming() {
        let (client, token) = signed_client_and_token(ISSUER, "client-test", 300, "n-1", true);
        let identity =
            verified_identity_from_id_token(&client, &token, "n-1").expect("valid token");
        assert_eq!(identity.subject, "sub-1");
        assert_eq!(identity.email, "alice@example.test");
        // Nonce invalide.
        assert!(verified_identity_from_id_token(&client, &token, "autre").is_err());
        // Signature altérée : premier caractère du segment signature
        // (le dernier caractère base64url peut ne porter que des bits
        // de remplissage et laisser la signature décodée inchangée).
        let mut raw = token.to_string();
        let signature_start = raw.rfind('.').expect("token segments") + 1;
        let first = raw.as_bytes()[signature_start] as char;
        raw.replace_range(
            signature_start..signature_start + 1,
            if first == 'A' { "B" } else { "A" },
        );
        let tampered: openidconnect::core::CoreIdToken =
            serde_json::from_value(serde_json::Value::String(raw)).expect("parse token");
        assert!(verified_identity_from_id_token(&client, &tampered, "n-1").is_err());
        // Émetteur, destinataire, expiration, courriel non vérifié.
        for (issuer, audience, expiry, verified) in [
            ("https://autre.example.test", "client-test", 300, true),
            (ISSUER, "autre-client", 300, true),
            (ISSUER, "client-test", -60, true),
            (ISSUER, "client-test", 300, false),
        ] {
            let (client, token) =
                signed_client_and_token(issuer, audience, expiry, "n-1", verified);
            assert!(
                verified_identity_from_id_token(&client, &token, "n-1").is_err(),
                "{issuer} {audience} {expiry} {verified}"
            );
        }
    }

    // --- Parcours complet avec fournisseur simulé ---

    struct FakeProvider {
        challenge: Mutex<Option<String>>,
    }

    impl OidcProvider for FakeProvider {
        fn authorization_url<'a>(
            &'a self,
            state: &'a str,
            nonce: &'a str,
            pkce_verifier: &'a str,
        ) -> BoxFuture<'a, Result<String, OidcError>> {
            Box::pin(async move {
                let challenge = PkceCodeChallenge::from_code_verifier_sha256(
                    &PkceCodeVerifier::new(pkce_verifier.to_owned()),
                );
                *self.challenge.lock().expect("lock") = Some(challenge.as_str().to_owned());
                Ok(format!(
                    "{ISSUER}/authorize?response_type=code&scope=openid%20email\
                     &response_mode=form_post&state={state}&nonce={nonce}\
                     &code_challenge={}&code_challenge_method=S256",
                    challenge.as_str()
                ))
            })
        }

        fn exchange_code<'a>(
            &'a self,
            code: &'a str,
            pkce_verifier: &'a str,
            _nonce: &'a str,
        ) -> BoxFuture<'a, Result<VerifiedIdentity, OidcError>> {
            Box::pin(async move {
                let challenge = PkceCodeChallenge::from_code_verifier_sha256(
                    &PkceCodeVerifier::new(pkce_verifier.to_owned()),
                );
                if self.challenge.lock().expect("lock").as_deref() != Some(challenge.as_str()) {
                    return Err(OidcError);
                }
                let (subject, email) = match code {
                    "good" => ("sub-1", "alice@example.test"),
                    "changed-email" => ("sub-1", "alice-nouvelle@example.test"),
                    "other-sub" => ("sub-2", "alice@example.test"),
                    "unknown" => ("sub-inconnu", "inconnu@example.test"),
                    "disabled" => ("sub-disabled", "desactive@example.test"),
                    _ => return Err(OidcError),
                };
                Ok(VerifiedIdentity {
                    issuer: ISSUER.to_owned(),
                    subject: subject.to_owned(),
                    email: email.to_owned(),
                })
            })
        }
    }

    struct TestApp {
        app: axum::Router,
        app2: axum::Router,
        pool: sqlx::AnyPool,
        db_path: std::path::PathBuf,
        state: AppState,
    }

    async fn test_app(scopes: &str) -> TestApp {
        let db_path =
            std::env::temp_dir().join(format!("ohada-auth163-{}.db", Uuid::new_v4().simple()));
        let url = format!("sqlite:{}", db_path.display());
        run_migrations(&url).await.expect("migrations");
        let pool = connect_database(&url).await.expect("pool");
        let state = AppState::new(pool.clone(), vec![7u8; 32])
            .expect("state")
            .with_browser_auth(BrowserAuth::with_provider(
                config(),
                Arc::new(FakeProvider {
                    challenge: Mutex::new(None),
                }),
            ));
        state
            .bootstrap_tokens(vec![
                TenantCredential {
                    tenant_id: "tenant-a".to_owned(),
                    actor_id: "admin-a".to_owned(),
                    token: "token-admin-a".to_owned(),
                    scopes: vec![ApiScope::Admin],
                    country_code: Some(core_accounting::CountryCode::Ci),
                },
                TenantCredential {
                    tenant_id: "tenant-b".to_owned(),
                    actor_id: "admin-b".to_owned(),
                    token: "token-admin-b".to_owned(),
                    scopes: vec![ApiScope::Admin],
                    country_code: Some(core_accounting::CountryCode::Tg),
                },
            ])
            .await
            .expect("bootstrap");
        let now = unix_timestamp().expect("now");
        for (id, subject, tenant, actor, identity_scopes, disabled) in [
            ("id-1", "sub-1", "tenant-a", "alice", scopes, None),
            (
                "id-disabled",
                "sub-disabled",
                "tenant-a",
                "desactive",
                "read",
                Some(now),
            ),
        ] {
            sqlx::query(
                "INSERT INTO browser_identities \
                 (id, issuer, subject, tenant_id, actor_id, display_email, scopes, \
                  disabled_at, created_at, updated_at) \
                 VALUES ($1, $2, $3, $4, $5, NULL, $6, $7, $8, $8)",
            )
            .bind(id)
            .bind(ISSUER)
            .bind(subject)
            .bind(tenant)
            .bind(actor)
            .bind(identity_scopes)
            .bind(disabled)
            .bind(now)
            .execute(&pool)
            .await
            .expect("identity");
        }
        TestApp {
            app: router(state.clone()),
            app2: router(state.clone()),
            pool,
            db_path,
            state,
        }
    }

    async fn request(
        app: axum::Router,
        method: &str,
        uri: &str,
        headers: &[(&str, &str)],
        body: &str,
    ) -> (StatusCode, HeaderMap, String) {
        let mut builder = Request::builder().method(method).uri(uri);
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        let response = app
            .oneshot(builder.body(Body::from(body.to_owned())).expect("request"))
            .await
            .expect("response");
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body");
        (
            status,
            headers,
            String::from_utf8_lossy(&bytes).into_owned(),
        )
    }

    fn set_cookies(headers: &HeaderMap) -> Vec<String> {
        headers
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok().map(str::to_owned))
            .collect()
    }

    fn cookie_pair(cookies: &[String], name: &str) -> Option<String> {
        cookies.iter().find_map(|cookie| {
            let pair = cookie.split(';').next()?.trim();
            pair.starts_with(&format!("{name}="))
                .then(|| pair.to_owned())
        })
    }

    async fn start(app: &axum::Router) -> (String, String) {
        let (status, headers, _) = request(app.clone(), "GET", "/auth/google/start", &[], "").await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        let location = headers
            .get(header::LOCATION)
            .and_then(|value| value.to_str().ok())
            .expect("location")
            .to_owned();
        assert!(location.contains("response_mode=form_post"), "{location}");
        assert!(
            location.contains("code_challenge_method=S256"),
            "{location}"
        );
        assert!(location.contains("scope=openid%20email"), "{location}");
        let state = location
            .split("state=")
            .nth(1)
            .and_then(|rest| rest.split('&').next())
            .expect("state")
            .to_owned();
        let cookies = set_cookies(&headers);
        let tx = cookie_pair(&cookies, TRANSACTION_COOKIE).expect("tx cookie");
        assert!(
            cookies.iter().any(|c| c.contains("SameSite=None")
                && c.contains("HttpOnly")
                && c.contains("Secure")),
            "{cookies:?}"
        );
        (state, tx)
    }

    async fn callback(
        app: &axum::Router,
        tx_cookie: Option<&str>,
        form: &str,
    ) -> (StatusCode, HeaderMap, String) {
        let headers: Vec<(&str, &str)> = match tx_cookie {
            Some(cookie) => vec![
                ("content-type", "application/x-www-form-urlencoded"),
                ("cookie", cookie),
            ],
            None => vec![("content-type", "application/x-www-form-urlencoded")],
        };
        request(app.clone(), "POST", "/auth/google/callback", &headers, form).await
    }

    async fn login(app: &axum::Router, code: &str) -> String {
        let (state, tx) = start(app).await;
        let (status, headers, _) =
            callback(app, Some(&tx), &format!("code={code}&state={state}")).await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        assert_eq!(
            headers.get(header::LOCATION).and_then(|v| v.to_str().ok()),
            Some("/")
        );
        assert_eq!(
            headers
                .get(header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some("private, no-store")
        );
        let cookies = set_cookies(&headers);
        let session = cookie_pair(&cookies, SESSION_COOKIE).expect("session cookie");
        assert!(
            cookies.iter().any(|c| c.starts_with(SESSION_COOKIE)
                && c.contains("__Host-")
                && c.contains("Path=/;")
                && c.contains("Secure")
                && c.contains("HttpOnly")
                && c.contains("SameSite=Lax")),
            "{cookies:?}"
        );
        session
    }

    async fn start_with_binding(
        app: &axum::Router,
        binding: Option<&str>,
    ) -> (String, String, String) {
        let headers: Vec<(&str, &str)> = match binding {
            Some(binding) => vec![("cookie", binding)],
            None => vec![],
        };
        let (status, headers, _) =
            request(app.clone(), "GET", "/auth/google/start", &headers, "").await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        let location = headers
            .get(header::LOCATION)
            .and_then(|value| value.to_str().ok())
            .expect("location")
            .to_owned();
        let state = location
            .split("state=")
            .nth(1)
            .and_then(|rest| rest.split('&').next())
            .expect("state")
            .to_owned();
        let cookies = set_cookies(&headers);
        let tx = cookie_pair(&cookies, TRANSACTION_COOKIE).expect("tx cookie");
        let binding = binding
            .map(str::to_owned)
            .or_else(|| cookie_pair(&cookies, BROWSER_BINDING_COOKIE))
            .expect("binding cookie");
        (state, tx, binding)
    }

    #[tokio::test]
    async fn google_login_session_scopes_csrf_and_logout() {
        let test = test_app("read").await;
        let session = login(&test.app, "good").await;
        // /me sur une seconde instance (session partagée en base).
        let (status, headers, body) =
            request(test.app2.clone(), "GET", "/me", &[("cookie", &session)], "").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            headers
                .get(header::CACHE_CONTROL)
                .and_then(|value| value.to_str().ok()),
            Some("private, no-store")
        );
        let me: Value = serde_json::from_str(&body).expect("me json");
        assert_eq!(me["tenant_id"], "tenant-a");
        assert_eq!(me["actor"], "alice");
        assert_eq!(me["auth_method"], "browser_session");
        assert_eq!(me["scopes"], json!(["read"]));
        let csrf = me["csrf_token"].as_str().expect("csrf").to_owned();
        // Hors tenant et routes d'administration interdites en session.
        for (method, uri, body) in [
            ("GET", "/tenants/tenant-b/settings", ""),
            (
                "POST",
                "/tenants",
                r#"{"id":"tenant-c","name":"C","country_code":"CI"}"#,
            ),
            ("POST", "/auth/rotate", ""),
            ("PATCH", "/tenants/tenant-a/settings", "{}"),
        ] {
            let (status, _, _) = request(
                test.app.clone(),
                method,
                uri,
                &[
                    ("cookie", &session),
                    ("origin", ORIGIN),
                    ("x-ohada-csrf", &csrf),
                    ("content-type", "application/json"),
                ],
                body,
            )
            .await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{method} {uri}");
        }
        // CSRF : écriture sans en-tête ou mauvaise origine refusée,
        // avec les deux acceptée jusqu'au handler (400 métier ici :
        // aucun champ de réglage, mais scope settings absent = 403,
        // donc on prouve sur logout plus bas et sur un POST hitl
        // inconnu qui répond 404/403 selon le scope).
        let (status, _, _) = request(
            test.app.clone(),
            "POST",
            "/auth/logout",
            &[("cookie", &session), ("origin", ORIGIN)],
            "",
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "logout sans CSRF");
        let (status, _, _) = request(
            test.app.clone(),
            "POST",
            "/auth/logout",
            &[
                ("cookie", &session),
                ("origin", "https://evil.example.test"),
                ("x-ohada-csrf", &csrf),
            ],
            "",
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "logout mauvaise origine");
        // Bearer présent : le cookie n'authentifie jamais en repli.
        let (status, _, _) = request(
            test.app.clone(),
            "GET",
            "/me",
            &[("cookie", &session), ("authorization", "Bearer invalide")],
            "",
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        // Bearer valide inchangé, même avec un cookie présent.
        let (status, _, body) = request(
            test.app.clone(),
            "GET",
            "/me",
            &[
                ("cookie", &session),
                ("authorization", "Bearer token-admin-b"),
            ],
            "",
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let me: Value = serde_json::from_str(&body).expect("me bearer");
        assert_eq!(me["tenant_id"], "tenant-b");
        assert_eq!(me["auth_method"], "bearer");
        assert!(me["csrf_token"].is_null());
        // Déconnexion CSRF valide : révocation en base, /me ensuite 401
        // sur les deux instances.
        let (status, headers, _) = request(
            test.app.clone(),
            "POST",
            "/auth/logout",
            &[
                ("cookie", &session),
                ("origin", ORIGIN),
                ("x-ohada-csrf", &csrf),
            ],
            "",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(set_cookies(&headers)
            .iter()
            .any(|c| c.starts_with(SESSION_COOKIE) && c.contains("Max-Age=0")));
        for app in [&test.app, &test.app2] {
            let (status, _, _) =
                request(app.clone(), "GET", "/me", &[("cookie", &session)], "").await;
            assert_eq!(status, StatusCode::UNAUTHORIZED);
        }
        let _ = std::fs::remove_file(&test.db_path);
    }

    #[tokio::test]
    async fn callback_refusals_replay_and_identity_rules() {
        let test = test_app("read,hitl,settings").await;
        // Annulation.
        let (state, tx) = start(&test.app).await;
        let (_, headers, _) = callback(
            &test.app,
            Some(&tx),
            &format!("error=access_denied&state={state}"),
        )
        .await;
        assert_eq!(
            headers.get(header::LOCATION).and_then(|v| v.to_str().ok()),
            Some("/connexion?etat=annulee")
        );
        // Rejeu de la même transaction : déjà utilisée, état
        // neutre « relancer » (#170), aucun cookie de session.
        let (_, headers, _) =
            callback(&test.app, Some(&tx), &format!("code=good&state={state}")).await;
        assert_eq!(
            headers.get(header::LOCATION).and_then(|v| v.to_str().ok()),
            Some("/connexion?etat=relancer")
        );
        assert!(cookie_pair(&set_cookies(&headers), SESSION_COOKIE)
            .map_or(true, |pair| pair.ends_with('=')));
        // Mauvais navigateur : sans cookie, rien n'est consommé ;
        // le bon navigateur peut encore terminer.
        let (state, tx) = start(&test.app).await;
        let (_, headers, _) = callback(&test.app, None, &format!("code=good&state={state}")).await;
        assert_eq!(
            headers.get(header::LOCATION).and_then(|v| v.to_str().ok()),
            Some("/connexion?etat=relancer")
        );
        assert!(cookie_pair(&set_cookies(&headers), SESSION_COOKIE)
            .map_or(true, |pair| pair.ends_with('=')));
        let (_, headers, _) =
            callback(&test.app, Some(&tx), &format!("code=good&state={state}")).await;
        assert_eq!(
            headers.get(header::LOCATION).and_then(|v| v.to_str().ok()),
            Some("/")
        );
        // State invalide : transaction inutilisable, même état
        // neutre, aucun cookie de session.
        let (_state, tx) = start(&test.app).await;
        let (_, headers, _) = callback(&test.app, Some(&tx), "code=good&state=forgé").await;
        assert_eq!(
            headers.get(header::LOCATION).and_then(|v| v.to_str().ok()),
            Some("/connexion?etat=relancer")
        );
        assert!(cookie_pair(&set_cookies(&headers), SESSION_COOKIE)
            .map_or(true, |pair| pair.ends_with('=')));
        // Transaction périmée : même état neutre.
        let (state, tx) = start(&test.app).await;
        sqlx::query("UPDATE oidc_transactions SET expires_at = 1")
            .execute(&test.pool)
            .await
            .expect("expire tx");
        let (_, headers, _) =
            callback(&test.app, Some(&tx), &format!("code=good&state={state}")).await;
        assert_eq!(
            headers.get(header::LOCATION).and_then(|v| v.to_str().ok()),
            Some("/connexion?etat=relancer")
        );
        assert!(cookie_pair(&set_cookies(&headers), SESSION_COOKIE)
            .map_or(true, |pair| pair.ends_with('=')));
        // Échec de vérification après transaction valide (code
        // refusé par le fournisseur) : erreur générique, pas
        // « relancer » ni « non-autorise ».
        let (state, tx) = start(&test.app).await;
        let (_, headers, _) = callback(
            &test.app,
            Some(&tx),
            &format!("code=bad-code&state={state}"),
        )
        .await;
        assert_eq!(
            headers.get(header::LOCATION).and_then(|v| v.to_str().ok()),
            Some("/connexion?etat=erreur")
        );
        assert!(cookie_pair(&set_cookies(&headers), SESSION_COOKIE)
            .map_or(true, |pair| pair.ends_with('=')));
        // Inconnu, désactivé, même courriel autre sub : non autorisé.
        for code in ["unknown", "disabled", "other-sub"] {
            let (state, tx) = start(&test.app).await;
            let (_, headers, _) =
                callback(&test.app, Some(&tx), &format!("code={code}&state={state}")).await;
            assert_eq!(
                headers.get(header::LOCATION).and_then(|v| v.to_str().ok()),
                Some("/connexion?etat=non-autorise"),
                "{code}"
            );
            assert!(cookie_pair(&set_cookies(&headers), SESSION_COOKIE)
                .map_or(true, |pair| pair.ends_with('=')));
        }
        // Courriel modifié, même sub : accepté, affichage mis à jour.
        let session = login(&test.app, "changed-email").await;
        let email: Option<String> =
            sqlx::query_scalar("SELECT display_email FROM browser_identities WHERE id = 'id-1'")
                .fetch_one(&test.pool)
                .await
                .expect("email");
        assert_eq!(email.as_deref(), Some("alice-nouvelle@example.test"));
        // Scopes explicites hitl+settings : réglages modifiables,
        // administration toujours interdite.
        let (_, _, body) =
            request(test.app.clone(), "GET", "/me", &[("cookie", &session)], "").await;
        let me: Value = serde_json::from_str(&body).expect("me");
        assert_eq!(me["scopes"], json!(["read", "hitl", "settings"]));
        let csrf = me["csrf_token"].as_str().expect("csrf").to_owned();
        let (status, _, body) = request(
            test.app.clone(),
            "PATCH",
            "/tenants/tenant-a/settings",
            &[
                ("cookie", &session),
                ("origin", ORIGIN),
                ("x-ohada-csrf", &csrf),
                ("content-type", "application/json"),
            ],
            r#"{"reconciliation_date_window_days":5}"#,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        // Multipart sous cookie sans CSRF : refusé avant le handler.
        let (status, _, _) = request(
            test.app.clone(),
            "POST",
            "/documents",
            &[
                ("cookie", &session),
                ("origin", ORIGIN),
                ("content-type", "multipart/form-data; boundary=x"),
            ],
            "--x--",
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let _ = std::fs::remove_file(&test.db_path);
    }

    #[tokio::test]
    async fn session_expiry_revocation_and_disabled_flag() {
        let test = test_app("read").await;
        let session = login(&test.app, "good").await;
        // Expiration absolue.
        sqlx::query("UPDATE browser_sessions SET expires_at = 1")
            .execute(&test.pool)
            .await
            .expect("expire");
        let (status, _, _) =
            request(test.app.clone(), "GET", "/me", &[("cookie", &session)], "").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        // Nouvelle connexion, puis désactivation de l'identité.
        let session = login(&test.app, "good").await;
        sqlx::query("UPDATE browser_identities SET disabled_at = 1 WHERE id = 'id-1'")
            .execute(&test.pool)
            .await
            .expect("disable");
        let (status, _, _) =
            request(test.app.clone(), "GET", "/me", &[("cookie", &session)], "").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        // Flag désactivé (rollback) : session refusée, Bearer intact,
        // démarrage Google indisponible.
        let disabled_state = AppState::new(test.pool.clone(), vec![7u8; 32])
            .expect("state")
            .with_browser_auth(BrowserAuth::disabled());
        let app = router(disabled_state);
        let (status, _, _) = request(app.clone(), "GET", "/me", &[("cookie", &session)], "").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, _, _) = request(
            app.clone(),
            "GET",
            "/me",
            &[("authorization", "Bearer token-admin-b")],
            "",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (_, headers, _) = request(app.clone(), "GET", "/auth/google/start", &[], "").await;
        assert_eq!(
            headers.get(header::LOCATION).and_then(|v| v.to_str().ok()),
            Some("/connexion?etat=indisponible")
        );
        let (status, _, body) = request(app, "GET", "/auth/session-config", &[], "").await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("\"google_enabled\":false"), "{body}");
        let _ = std::fs::remove_file(&test.db_path);
    }

    // --- Lien de démo à usage unique (#164) ---

    fn demo_config() -> DemoAuthConfig {
        DemoAuthConfig {
            public_origin: ORIGIN.to_owned(),
            tenant_ids: vec!["tenant-a".to_owned()],
            trust_x_forwarded_for: true,
        }
    }

    fn demo_app(test: &TestApp) -> axum::Router {
        router(
            test.state
                .clone()
                .with_demo_auth(Some(demo_config()))
                .expect("demo config"),
        )
    }

    /// Émission fictive comme la procédure opérateur : identité
    /// dédiée `read`, code stocké haché uniquement.
    async fn issue_demo(
        test: &TestApp,
        tenant_id: &str,
        code: &str,
        expires_in: i64,
        revoked: bool,
    ) -> String {
        let now = unix_timestamp().expect("now");
        let invitation_id = Uuid::new_v4().to_string();
        let identity_id = Uuid::new_v4().to_string();
        sqlx::query(
            "INSERT INTO browser_identities \
             (id, issuer, subject, tenant_id, actor_id, display_email, scopes, \
              disabled_at, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, 'demo-guest', NULL, 'read', NULL, $5, $5)",
        )
        .bind(&identity_id)
        .bind(DEMO_ISSUER)
        .bind(&invitation_id)
        .bind(tenant_id)
        .bind(now)
        .execute(&test.pool)
        .await
        .expect("demo identity");
        sqlx::query(
            "INSERT INTO demo_invitations \
             (id, code_hash, tenant_id, identity_id, created_at, expires_at, consumed_at, revoked_at, session_id_hash) \
             VALUES ($1, $2, $3, $4, $5, $6, NULL, $7, NULL)",
        )
        .bind(&invitation_id)
        .bind(hash_secret(&[7u8; 32], "demo-code", code).expect("hash"))
        .bind(tenant_id)
        .bind(&identity_id)
        .bind(now)
        .bind(now + expires_in)
        .bind(revoked.then_some(now))
        .execute(&test.pool)
        .await
        .expect("demo invitation");
        invitation_id
    }

    async fn exchange(
        app: &axum::Router,
        body: &str,
        extra: &[(&str, &str)],
    ) -> (StatusCode, HeaderMap, String) {
        let mut headers: Vec<(&str, &str)> =
            vec![("origin", ORIGIN), ("content-type", "application/json")];
        headers.extend_from_slice(extra);
        request(app.clone(), "POST", "/auth/demo/exchange", &headers, body).await
    }

    async fn claim(
        app: &axum::Router,
        claim: &str,
        extra: &[(&str, &str)],
    ) -> (StatusCode, HeaderMap, String) {
        let mut headers: Vec<(&str, &str)> =
            vec![("origin", ORIGIN), ("content-type", "application/json")];
        headers.extend_from_slice(extra);
        request(
            app.clone(),
            "POST",
            "/auth/demo/claim",
            &headers,
            &format!(r#"{{"claim":"{claim}"}}"#),
        )
        .await
    }

    /// Échange puis claim immédiat : rend la réponse du claim
    /// (cookie déposé), comme le navigateur après revalidation.
    async fn exchange_and_claim(
        app: &axum::Router,
        body: &str,
        extra: &[(&str, &str)],
    ) -> (StatusCode, HeaderMap, String) {
        let (status, headers, response, _) =
            exchange_and_claim_with_binding(app, body, extra).await;
        (status, headers, response)
    }

    async fn exchange_and_claim_with_binding(
        app: &axum::Router,
        body: &str,
        extra: &[(&str, &str)],
    ) -> (StatusCode, HeaderMap, String, String) {
        let (status, headers, response) = exchange(app, body, extra).await;
        if status != StatusCode::OK {
            return (status, headers, response, String::new());
        }
        let value: Value = serde_json::from_str(&response).expect("exchange json");
        let claim_value = value["claim"].as_str().expect("claim").to_owned();
        // Le navigateur conserve la liaison déposée à l'échange et
        // la présente au claim, comme les autres cookies.
        let binding = extra
            .iter()
            .find_map(|(name, value)| (*name == "cookie").then_some(*value))
            .filter(|value| value.starts_with(BROWSER_BINDING_COOKIE))
            .map(str::to_owned)
            .or_else(|| cookie_pair(&set_cookies(&headers), BROWSER_BINDING_COOKIE))
            .expect("binding cookie");
        let mut claim_extra: Vec<(&str, &str)> = extra.to_vec();
        if !extra
            .iter()
            .any(|(_, value)| value.starts_with(BROWSER_BINDING_COOKIE))
        {
            claim_extra.push(("cookie", &binding));
        }
        let (status, headers, response) = claim(app, &claim_value, &claim_extra).await;
        (status, headers, response, binding)
    }

    async fn consumed_at(test: &TestApp, invitation_id: &str) -> Option<i64> {
        sqlx::query_scalar("SELECT consumed_at FROM demo_invitations WHERE id = $1")
            .bind(invitation_id)
            .fetch_one(&test.pool)
            .await
            .expect("consumed_at")
    }

    #[test]
    fn demo_config_disabled_by_default_and_strict_when_enabled() {
        assert!(parse_demo_auth_config(|_| None)
            .expect("disabled")
            .is_none());
        for get in [
            |name: &str| (name == "OHADA_DEMO_LINK_ENABLED").then(|| "oui".to_owned()),
            |name: &str| (name == "OHADA_DEMO_LINK_ENABLED").then(|| "true".to_owned()),
        ] {
            assert!(parse_demo_auth_config(get).is_err());
        }
        let full = |name: &str| match name {
            "OHADA_DEMO_LINK_ENABLED" => Some("true".to_owned()),
            "OHADA_PUBLIC_ORIGIN" => Some("https://app.example.test".to_owned()),
            "OHADA_DEMO_TENANT_IDS" => Some("tenant-demo, tenant-demo-2".to_owned()),
            _ => None,
        };
        let parsed = parse_demo_auth_config(full)
            .expect("valid")
            .expect("enabled");
        assert!(
            !parsed.trust_x_forwarded_for,
            "confiance XFF fermée par défaut"
        );
        assert!(parsed.tenant_allowed("tenant-demo"));
        let trusted = |name: &str| match name {
            "OHADA_DEMO_TRUST_X_FORWARDED_FOR" => Some("true".to_owned()),
            _ => full(name),
        };
        assert!(
            parse_demo_auth_config(trusted)
                .expect("valid")
                .expect("enabled")
                .trust_x_forwarded_for
        );
        let invalid_trust = |name: &str| match name {
            "OHADA_DEMO_TRUST_X_FORWARDED_FOR" => Some("oui".to_owned()),
            _ => full(name),
        };
        assert!(parse_demo_auth_config(invalid_trust).is_err());
        assert!(!parsed.tenant_allowed("tenant-reel"));
        for tenants in ["", " ", "tenant demo", "tenant-demo,,autre"] {
            let get = |name: &str| match name {
                "OHADA_DEMO_LINK_ENABLED" => Some("true".to_owned()),
                "OHADA_PUBLIC_ORIGIN" => Some("https://app.example.test".to_owned()),
                "OHADA_DEMO_TENANT_IDS" => Some(tenants.to_owned()),
                _ => None,
            };
            assert!(parse_demo_auth_config(get).is_err(), "{tenants:?}");
        }
    }

    #[tokio::test]
    async fn demo_exchange_opens_read_only_session_once() {
        let test = test_app("read").await;
        let app = demo_app(&test);
        let app2 = demo_app(&test);
        let code = "code-demo-fictif-164-aaaaaaaaaaaaaaaa";
        let invitation = issue_demo(&test, "tenant-a", code, 900, false).await;
        // GET (prévisualisation) ne consomme rien.
        let (status, _, _) = request(app.clone(), "GET", "/auth/demo/exchange", &[], "").await;
        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
        assert!(consumed_at(&test, &invitation).await.is_none());
        // Mauvaise origine : refus, rien consommé.
        let (status, _, _) = request(
            app.clone(),
            "POST",
            "/auth/demo/exchange",
            &[
                ("origin", "https://evil.example.test"),
                ("content-type", "application/json"),
            ],
            &format!(r#"{{"code":"{code}"}}"#),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(consumed_at(&test, &invitation).await.is_none());
        // POST valide : tenant/scopes du navigateur ignorés.
        let (status, headers, body) = exchange(
            &app,
            &format!(r#"{{"code":"{code}","tenant_id":"tenant-b","scopes":["admin"]}}"#),
            &[],
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            headers
                .get(header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some("private, no-store")
        );
        assert_eq!(
            headers
                .get(header::REFERRER_POLICY)
                .and_then(|v| v.to_str().ok()),
            Some("no-referrer")
        );
        let value: Value = serde_json::from_str(&body).expect("exchange json");
        assert_eq!(value["tenant_id"], "tenant-a");
        assert_eq!(value["scopes"], json!(["read"]));
        let now = unix_timestamp().expect("now");
        let expires = value["session_expires_at"].as_i64().expect("expiry");
        assert!(expires > now && expires <= now + DEMO_SESSION_TTL_SECONDS);
        assert!(!body.contains(code));
        // Tour 2/4 : aucun cookie de session déposé à l'échange,
        // seule la liaison navigateur ; claim court rendu.
        let exchange_cookies = set_cookies(&headers);
        assert!(cookie_pair(&exchange_cookies, SESSION_COOKIE).is_none());
        assert!(cookie_pair(&exchange_cookies, DEMO_SESSION_COOKIE).is_none());
        let binding = cookie_pair(&exchange_cookies, BROWSER_BINDING_COOKIE).expect("binding");
        let claim_value = value["claim"].as_str().expect("claim").to_owned();
        assert!(!claim_value.is_empty());
        let (status, headers, _) = claim(&app, &claim_value, &[("cookie", &binding)]).await;
        assert_eq!(status, StatusCode::OK);
        // Rejeu du claim : refus générique, aucun second cookie.
        let (status, replay_headers, _) = claim(&app, &claim_value, &[]).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert!(set_cookies(&replay_headers).is_empty());
        let cookies = set_cookies(&headers);
        // #166 tour 3 : cookie démo distinct, jamais le cookie Google.
        let session = cookie_pair(&cookies, DEMO_SESSION_COOKIE).expect("demo cookie");
        assert!(
            cookie_pair(&cookies, SESSION_COOKIE).is_none(),
            "{cookies:?}"
        );
        assert!(cookies.iter().any(|c| c.starts_with(DEMO_SESSION_COOKIE)
            && c.contains("HttpOnly")
            && c.contains("Secure")
            && c.contains("SameSite=Lax")
            && c.contains("Max-Age=")));
        assert!(consumed_at(&test, &invitation).await.is_some());
        // /me sur la seconde instance : démo, read, bon tenant.
        let (status, _, body) =
            request(app2.clone(), "GET", "/me", &[("cookie", &session)], "").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let me: Value = serde_json::from_str(&body).expect("me");
        assert_eq!(me["tenant_id"], "tenant-a");
        assert_eq!(me["auth_method"], "demo_session");
        assert_eq!(me["scopes"], json!(["read"]));
        let csrf = me["csrf_token"].as_str().expect("csrf").to_owned();
        // Lecture du tenant démo OK ; hors tenant, écritures, admin,
        // HITL, réglages, upload et téléchargement refusés.
        let (status, _, _) = request(
            app.clone(),
            "GET",
            "/tenants/tenant-a/settings",
            &[("cookie", &session)],
            "",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        for (method, uri, req_body) in [
            ("GET", "/tenants/tenant-b/settings", ""),
            ("GET", "/tenants/tenant-a/documents/doc-1/file", ""),
            ("PATCH", "/tenants/tenant-a/settings", "{}"),
            (
                "POST",
                "/tenants",
                r#"{"id":"tenant-c","name":"C","country_code":"CI"}"#,
            ),
            ("POST", "/auth/rotate", ""),
            ("POST", "/hitl/task-1/approve", "{}"),
            ("POST", "/documents", "x"),
            (
                "POST",
                "/tenants/tenant-a/journal-entries",
                r#"{"journal_code":"OD","entry_date":"2026-12-26","description":"demo","lines":[]}"#,
            ),
        ] {
            let (status, _, _) = request(
                app.clone(),
                method,
                uri,
                &[
                    ("cookie", &session),
                    ("origin", ORIGIN),
                    ("x-ohada-csrf", &csrf),
                    ("content-type", "application/json"),
                ],
                req_body,
            )
            .await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{method} {uri}");
        }
        // Rejeu du même code : refus générique, aucune seconde session.
        let (status, _, replay_body) =
            exchange(&app, &format!(r#"{{"code":"{code}"}}"#), &[]).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let sessions: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM browser_sessions s JOIN browser_identities i \
             ON i.id = s.identity_id WHERE i.issuer = $1",
        )
        .bind(DEMO_ISSUER)
        .fetch_one(&test.pool)
        .await
        .expect("sessions");
        assert_eq!(sessions, 1);
        // Audit par identifiant non secret, code absent partout.
        let audit: Vec<(String, String)> = sqlx::query_as(
            "SELECT action, entity_id FROM audit_log WHERE entity = 'DEMO_INVITATION'",
        )
        .fetch_all(&test.pool)
        .await
        .expect("audit");
        assert!(audit.contains(&("DEMO_EXCHANGE".to_owned(), invitation.clone())));
        let audit_dump: String = sqlx::query_scalar(
            "SELECT COALESCE(GROUP_CONCAT(entity_id || detail_json), '') FROM audit_log",
        )
        .fetch_one(&test.pool)
        .await
        .expect("audit dump");
        assert!(!audit_dump.contains(code));
        assert!(replay_body.contains("demo link invalid or expired"));
        // Expiration de session : /me refusé ensuite.
        sqlx::query(
            "UPDATE browser_sessions SET expires_at = 1 WHERE identity_id IN \
                     (SELECT identity_id FROM demo_invitations WHERE id = $1)",
        )
        .bind(&invitation)
        .execute(&test.pool)
        .await
        .expect("expire session");
        let (status, _, _) = request(app.clone(), "GET", "/me", &[("cookie", &session)], "").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let _ = std::fs::remove_file(&test.db_path);
    }

    #[tokio::test]
    async fn demo_refusals_are_generic_and_revocation_is_targeted() {
        let test = test_app("read").await;
        let app = demo_app(&test);
        let expired = issue_demo(
            &test,
            "tenant-a",
            "code-expire-fictif-164-aaaaaaaaaaaa",
            -10,
            false,
        )
        .await;
        let revoked = issue_demo(
            &test,
            "tenant-a",
            "code-revoque-fictif-164-aaaaaaaaaaa",
            900,
            true,
        )
        .await;
        let off_list = issue_demo(
            &test,
            "tenant-b",
            "code-hors-liste-fictif-164-aaaaaaaa",
            900,
            false,
        )
        .await;
        let mut bodies = Vec::new();
        for body in [
            r#"{"code":"code-expire-fictif-164-aaaaaaaaaaaa"}"#.to_owned(),
            r#"{"code":"code-revoque-fictif-164-aaaaaaaaaaa"}"#.to_owned(),
            r#"{"code":"code-hors-liste-fictif-164-aaaaaaaa"}"#.to_owned(),
            r#"{"code":"code-inconnu-fictif-164-aaaaaaaaaaaa"}"#.to_owned(),
            r#"{}"#.to_owned(),
            "pas-du-json".to_owned(),
        ] {
            let (status, _, response) = exchange(&app, &body, &[]).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
            bodies.push(response);
        }
        assert!(bodies.iter().all(|body| body == &bodies[0]), "{bodies:?}");
        // Tenant hors liste : non consommé (l'opérateur peut corriger).
        assert!(consumed_at(&test, &off_list).await.is_none());
        assert!(consumed_at(&test, &expired).await.is_none());
        assert!(consumed_at(&test, &revoked).await.is_none());
        // Deux invitations valides + session Google + Bearer : révoquer
        // la première après échange ne touche ni l'autre ni Google.
        let code1 = "code-demo-un-fictif-164-aaaaaaaaaaaaa";
        let code2 = "code-demo-deux-fictif-164-aaaaaaaaaaa";
        let inv1 = issue_demo(&test, "tenant-a", code1, 900, false).await;
        let _inv2 = issue_demo(&test, "tenant-a", code2, 900, false).await;
        let google_session = login(&app, "good").await;
        let (_, headers, _) =
            exchange_and_claim(&app, &format!(r#"{{"code":"{code1}"}}"#), &[]).await;
        let demo_session = cookie_pair(&set_cookies(&headers), DEMO_SESSION_COOKIE).expect("demo");
        // Révocation opérateur ciblée (même SQL que scripts/demo_link.py).
        let now = unix_timestamp().expect("now");
        sqlx::query("UPDATE demo_invitations SET revoked_at = $1 WHERE id = $2")
            .bind(now)
            .bind(&inv1)
            .execute(&test.pool)
            .await
            .expect("revoke inv");
        sqlx::query(
            "UPDATE browser_identities SET disabled_at = $1 WHERE id IN \
                     (SELECT identity_id FROM demo_invitations WHERE id = $2)",
        )
        .bind(now)
        .bind(&inv1)
        .execute(&test.pool)
        .await
        .expect("disable");
        sqlx::query(
            "UPDATE browser_sessions SET revoked_at = $1 WHERE identity_id IN \
                     (SELECT identity_id FROM demo_invitations WHERE id = $2)",
        )
        .bind(now)
        .bind(&inv1)
        .execute(&test.pool)
        .await
        .expect("revoke session");
        let (status, _, _) =
            request(app.clone(), "GET", "/me", &[("cookie", &demo_session)], "").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, _, _) = request(
            app.clone(),
            "GET",
            "/me",
            &[("cookie", &google_session)],
            "",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, _, _) = request(
            app.clone(),
            "GET",
            "/me",
            &[("authorization", "Bearer token-admin-a")],
            "",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        // L'autre invitation reste échangeable.
        let (status, _, _) = exchange(&app, &format!(r#"{{"code":"{code2}"}}"#), &[]).await;
        assert_eq!(status, StatusCode::OK);
        let _ = std::fs::remove_file(&test.db_path);
    }

    #[tokio::test]
    async fn demo_concurrent_exchange_single_winner_and_existing_session() {
        let test = test_app("read").await;
        let app = demo_app(&test);
        let app2 = demo_app(&test);
        let code = "code-concurrent-fictif-164-aaaaaaaaaa";
        let _inv = issue_demo(&test, "tenant-a", code, 900, false).await;
        let body = format!(r#"{{"code":"{code}"}}"#);
        let (first, second) = tokio::join!(exchange(&app, &body, &[]), exchange(&app2, &body, &[]));
        let mut statuses = vec![first.0, second.0];
        statuses.sort();
        assert_eq!(statuses, vec![StatusCode::OK, StatusCode::UNAUTHORIZED]);
        let sessions: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM browser_sessions s JOIN browser_identities i \
             ON i.id = s.identity_id WHERE i.issuer = $1",
        )
        .bind(DEMO_ISSUER)
        .fetch_one(&test.pool)
        .await
        .expect("sessions");
        assert_eq!(sessions, 1);
        // Session Google active : 409, code non consommé ; après
        // déconnexion explicite, l'échange réussit.
        let code2 = "code-session-active-fictif-164-aaaaaa";
        let inv2 = issue_demo(&test, "tenant-a", code2, 900, false).await;
        let google_session = login(&app, "good").await;
        let (status, _, _) = exchange(
            &app,
            &format!(r#"{{"code":"{code2}"}}"#),
            &[("cookie", &google_session)],
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert!(consumed_at(&test, &inv2).await.is_none());
        let (_, _, me_body) = request(
            app.clone(),
            "GET",
            "/me",
            &[("cookie", &google_session)],
            "",
        )
        .await;
        let me: Value = serde_json::from_str(&me_body).expect("me");
        let csrf = me["csrf_token"].as_str().expect("csrf").to_owned();
        let (status, _, _) = request(
            app.clone(),
            "POST",
            "/auth/logout",
            &[
                ("cookie", &google_session),
                ("origin", ORIGIN),
                ("x-ohada-csrf", &csrf),
            ],
            "",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, _, _) = exchange(&app, &format!(r#"{{"code":"{code2}"}}"#), &[]).await;
        assert_eq!(status, StatusCode::OK);
        let _ = std::fs::remove_file(&test.db_path);
    }

    #[tokio::test]
    async fn demo_flag_off_quota_and_cleanup() {
        let test = test_app("read").await;
        let app = demo_app(&test);
        let code = "code-flag-fictif-164-aaaaaaaaaaaaaaaa";
        let invitation = issue_demo(&test, "tenant-a", code, 900, false).await;
        // Flag fermé (app Google seule) : échange arrêté, rien consommé.
        let (status, _, _) = exchange(&test.app, &format!(r#"{{"code":"{code}"}}"#), &[]).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(consumed_at(&test, &invitation).await.is_none());
        let (status, _, body) =
            request(test.app.clone(), "GET", "/auth/session-config", &[], "").await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains(r#""demo_enabled":false"#), "{body}");
        // Quota d'échecs : verrouillage, code valide non consommé.
        for _ in 0..DEMO_EXCHANGE_FAILURE_LIMIT {
            let (status, _, _) = exchange(
                &app,
                r#"{"code":"code-inconnu-fictif-164-aaaaaaaaaaaa"}"#,
                &[],
            )
            .await;
            assert_eq!(status, StatusCode::UNAUTHORIZED);
        }
        let (status, _, _) = exchange(&app, &format!(r#"{{"code":"{code}"}}"#), &[]).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        assert!(consumed_at(&test, &invitation).await.is_none());
        sqlx::query("DELETE FROM api_auth_state WHERE token_hash = $1")
            .bind(demo_quota_key(&test.state, "unknown").expect("quota key"))
            .execute(&test.pool)
            .await
            .expect("reset quota");
        // Enregistrement terminal ancien : l'échange public ne
        // purge rien ; le nettoyage est hors chemin public.
        let old_inv = issue_demo(
            &test,
            "tenant-a",
            "code-ancien-fictif-164-aaaaaaaaaaaa",
            900,
            true,
        )
        .await;
        let old = unix_timestamp().expect("now") - 3 * 24 * 3600;
        sqlx::query("UPDATE demo_invitations SET created_at = $1, expires_at = $2, revoked_at = $1 WHERE id = $3")
            .bind(old).bind(old + 900).bind(&old_inv)
            .execute(&test.pool).await.expect("age invitation");
        let (status, exchange_headers, exchange_body) =
            exchange(&app, &format!(r#"{{"code":"{code}"}}"#), &[]).await;
        assert_eq!(status, StatusCode::OK);
        let binding =
            cookie_pair(&set_cookies(&exchange_headers), BROWSER_BINDING_COOKIE).expect("binding");
        let claim_value = serde_json::from_str::<Value>(&exchange_body).expect("json")["claim"]
            .as_str()
            .expect("claim")
            .to_owned();
        let remaining: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM demo_invitations WHERE id = $1")
                .bind(&old_inv)
                .fetch_one(&test.pool)
                .await
                .expect("not purged by exchange");
        assert_eq!(
            remaining, 1,
            "la purge ne doit pas être dans le chemin public"
        );
        assert!(purge_demo_records_once(&test.state).await);
        let remaining: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM demo_invitations WHERE id = $1")
                .bind(&old_inv)
                .fetch_one(&test.pool)
                .await
                .expect("purged");
        assert_eq!(remaining, 0);
        // Claim après purge : cookie déposé seulement maintenant.
        let (status, headers, _) = claim(&app, &claim_value, &[("cookie", &binding)]).await;
        assert_eq!(status, StatusCode::OK);
        // Session démo refusée si le flag se referme (rollback), Google intact.
        let demo_session = cookie_pair(&set_cookies(&headers), DEMO_SESSION_COOKIE).expect("demo");
        let (status, _, _) = request(
            test.app.clone(),
            "GET",
            "/me",
            &[("cookie", &demo_session)],
            "",
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let google_session = login(&test.app, "good").await;
        let (status, _, _) = request(
            test.app.clone(),
            "GET",
            "/me",
            &[("cookie", &google_session)],
            "",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let _ = std::fs::remove_file(&test.db_path);
    }

    #[tokio::test]
    async fn binding_lock_retention_purges_inactive_preserves_active_flag_off() {
        // #166 tour 6 : purge des verrous même flag démo fermé
        // (test_app sans démo), liaison active jamais effacée.
        let test = test_app("read").await;
        let now = unix_timestamp().expect("now");
        let old = now - BROWSER_BINDING_LOCK_RETENTION_SECONDS - 60;
        for (hash, updated_at) in [
            ("vieux-inactif", old),
            ("vieux-session-expiree", old),
            ("vieux-actif", old),
            ("vieux-transaction", old),
            ("recent", now),
        ] {
            sqlx::query(
                "INSERT INTO browser_binding_locks (binding_hash, generation, updated_at) \
                 VALUES ($1, 7, $2)",
            )
            .bind(hash)
            .bind(updated_at)
            .execute(&test.pool)
            .await
            .expect("lock fixture");
        }
        for (id_hash, expires_at, binding) in [
            ("hash-expire", now - 60, "vieux-session-expiree"),
            ("hash-actif", now + 3600, "vieux-actif"),
        ] {
            sqlx::query(
                "INSERT INTO browser_sessions \
                 (id_hash, identity_id, created_at, expires_at, revoked_at, \
                  last_seen_at, browser_binding_hash) \
                 VALUES ($1, 'id-1', $2, $3, NULL, $2, $4)",
            )
            .bind(id_hash)
            .bind(now)
            .bind(expires_at)
            .bind(binding)
            .execute(&test.pool)
            .await
            .expect("session fixture");
        }
        sqlx::query(
            "INSERT INTO oidc_transactions \
             (id_hash, state_hash, nonce, pkce_verifier, created_at, expires_at, \
              browser_binding_hash) \
             VALUES ('tx-hash', 'state-hash', 'nonce', 'verifier', $1, $2, \
                     'vieux-transaction')",
        )
        .bind(now)
        .bind(now + 600)
        .execute(&test.pool)
        .await
        .expect("tx fixture");
        assert!(purge_demo_records_once(&test.state).await);
        let locks: Vec<(String, i64)> = sqlx::query_as(
            "SELECT binding_hash, generation FROM browser_binding_locks \
             ORDER BY binding_hash",
        )
        .fetch_all(&test.pool)
        .await
        .expect("locks after purge");
        assert_eq!(
            locks,
            vec![
                ("recent".to_owned(), 7),
                ("vieux-actif".to_owned(), 7),
                ("vieux-transaction".to_owned(), 7),
            ],
            "génération des liaisons actives préservée"
        );
        let _ = std::fs::remove_file(&test.db_path);
    }

    async fn binding_lock_count(test: &TestApp) -> i64 {
        sqlx::query_scalar("SELECT COUNT(*) FROM browser_binding_locks")
            .fetch_one(&test.pool)
            .await
            .expect("lock count")
    }

    async fn issued_binding(app: &axum::Router) -> String {
        let (status, headers, _) =
            request(app.clone(), "GET", "/auth/session-config", &[], "").await;
        assert_eq!(status, StatusCode::OK);
        cookie_pair(&set_cookies(&headers), BROWSER_BINDING_COOKIE).expect("binding issued")
    }

    #[tokio::test]
    async fn unrecognized_binding_allocates_no_lock_row_flag_off_and_on() {
        // #166 tour 7 : liaison forgée/altérée = non reconnue,
        // aucune ligne de verrou, flag démo fermé comme ouvert.
        let test = test_app("read").await;
        let forged_unsigned = format!("{BROWSER_BINDING_COOKIE}={}", "a".repeat(64));
        for app in [&test.app, &demo_app(&test)] {
            let legit = issued_binding(app).await;
            assert!(legit.contains('.'), "liaison signée : {legit}");
            let mut tampered = legit.clone();
            let last = tampered.pop().expect("signature");
            tampered.push(if last == '0' { '1' } else { '0' });
            for cookie in [
                &forged_unsigned,
                &tampered,
                &format!("{BROWSER_BINDING_COOKIE}=nimporte-quoi"),
            ] {
                let (status, _, _) = request(
                    app.clone(),
                    "POST",
                    "/auth/logout",
                    &[("origin", ORIGIN), ("cookie", cookie)],
                    "",
                )
                .await;
                assert_eq!(status, StatusCode::OK, "logout idempotent");
                assert_eq!(binding_lock_count(&test).await, 0, "aucune allocation");
            }
            // Session-config remplace une liaison non reconnue par
            // une liaison signée neuve.
            let (status, headers, _) = request(
                app.clone(),
                "GET",
                "/auth/session-config",
                &[("cookie", &forged_unsigned)],
                "",
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            let replaced =
                cookie_pair(&set_cookies(&headers), BROWSER_BINDING_COOKIE).expect("replaced");
            assert_ne!(replaced, forged_unsigned);
            assert!(replaced.contains('.'));
            assert_eq!(binding_lock_count(&test).await, 0);
        }
        // Départ Google avec liaison forgée : la transaction porte
        // la liaison signée neuve, jamais la valeur forgée.
        let (status, headers, _) = request(
            test.app.clone(),
            "GET",
            "/auth/google/start",
            &[("cookie", &forged_unsigned)],
            "",
        )
        .await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        let issued =
            cookie_pair(&set_cookies(&headers), BROWSER_BINDING_COOKIE).expect("binding issued");
        let issued_value = issued.split('=').nth(1).expect("value");
        let issued_part = issued_value.split('.').next().expect("binding");
        let tx_hash: Option<String> =
            sqlx::query_scalar("SELECT browser_binding_hash FROM oidc_transactions")
                .fetch_one(&test.pool)
                .await
                .expect("tx binding");
        assert_eq!(
            tx_hash.as_deref(),
            Some(
                browser_binding_hash(&test.state, issued_part)
                    .expect("hash")
                    .as_str()
            )
        );
        assert_ne!(
            tx_hash.as_deref(),
            Some(
                browser_binding_hash(&test.state, &"a".repeat(64))
                    .expect("hash")
                    .as_str()
            )
        );
        assert_eq!(binding_lock_count(&test).await, 0);
        // Contrôle positif : liaison signée présentée à la
        // déconnexion = une ligne, génération incrémentée ; rejeu
        // même liaison = même ligne.
        let legit = issued_binding(&test.app).await;
        for expected_generation in [1, 2] {
            let (status, _, _) = request(
                test.app.clone(),
                "POST",
                "/auth/logout",
                &[("origin", ORIGIN), ("cookie", &legit)],
                "",
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(binding_lock_count(&test).await, 1);
            let generation: i64 =
                sqlx::query_scalar("SELECT generation FROM browser_binding_locks")
                    .fetch_one(&test.pool)
                    .await
                    .expect("generation");
            assert_eq!(generation, expected_generation);
        }
        let _ = std::fs::remove_file(&test.db_path);
    }

    #[tokio::test]
    async fn pure_binding_allocations_bounded_per_source_known_binding_exempt() {
        // #166 tour 7 : émission signée répétée + déconnexion sans
        // session = allocations pures bornées par source ; liaison
        // adossée à une session = exemptée ; autre source intacte.
        let test = test_app("read").await;
        let app = demo_app(&test);
        let mut first_binding = String::new();
        for _ in 0..BROWSER_BINDING_ALLOCATION_LIMIT {
            let binding = issued_binding(&app).await;
            if first_binding.is_empty() {
                first_binding = binding.clone();
            }
            let (status, _, _) = request(
                app.clone(),
                "POST",
                "/auth/logout",
                &[("origin", ORIGIN), ("cookie", &binding)],
                "",
            )
            .await;
            assert_eq!(status, StatusCode::OK);
        }
        assert_eq!(
            binding_lock_count(&test).await,
            BROWSER_BINDING_ALLOCATION_LIMIT
        );
        // Au-delà : 429, aucune ligne supplémentaire.
        let binding = issued_binding(&app).await;
        let (status, _, _) = request(
            app.clone(),
            "POST",
            "/auth/logout",
            &[("origin", ORIGIN), ("cookie", &binding)],
            "",
        )
        .await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(
            binding_lock_count(&test).await,
            BROWSER_BINDING_ALLOCATION_LIMIT
        );
        // #166 tour 9 : le refus n'a pas compté (rollback) et une
        // liaison déjà connue se révoque quota plein, compteur
        // inchangé — aucune nouvelle allocation, aucun comptage.
        let counter: i64 = sqlx::query_scalar(
            "SELECT request_count FROM api_auth_state \
             WHERE token_hash LIKE 'binding-alloc:%'",
        )
        .fetch_one(&test.pool)
        .await
        .expect("allocation counter");
        assert_eq!(counter, BROWSER_BINDING_ALLOCATION_LIMIT);
        let (status, _, _) = request(
            app.clone(),
            "POST",
            "/auth/logout",
            &[("origin", ORIGIN), ("cookie", &first_binding)],
            "",
        )
        .await;
        assert_eq!(status, StatusCode::OK, "liaison connue, quota plein");
        let counter: i64 = sqlx::query_scalar(
            "SELECT request_count FROM api_auth_state \
             WHERE token_hash LIKE 'binding-alloc:%'",
        )
        .fetch_one(&test.pool)
        .await
        .expect("allocation counter");
        assert_eq!(counter, BROWSER_BINDING_ALLOCATION_LIMIT);
        // Autre source (chaîne de confiance XFF du fixture démo) :
        // allocation encore possible.
        let binding = issued_binding(&app).await;
        let (status, _, _) = request(
            app.clone(),
            "POST",
            "/auth/logout",
            &[
                ("origin", ORIGIN),
                ("cookie", &binding),
                ("x-forwarded-for", "203.0.113.99"),
            ],
            "",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            binding_lock_count(&test).await,
            BROWSER_BINDING_ALLOCATION_LIMIT + 1
        );
        // Liaison connue (session démo sur invitation) : ligne
        // effacée en fixture, déconnexion avec session recrée la
        // ligne malgré le quota de la source épuisé.
        let code = "code-liaison-connue-fictif-164-aaaaaaaa";
        let _inv = issue_demo(&test, "tenant-a", code, 900, false).await;
        let (status, headers, _, binding) =
            exchange_and_claim_with_binding(&app, &format!(r#"{{"code":"{code}"}}"#), &[]).await;
        assert_eq!(status, StatusCode::OK);
        let demo_session =
            cookie_pair(&set_cookies(&headers), DEMO_SESSION_COOKIE).expect("demo session");
        let binding_value = binding.split('=').nth(1).expect("value");
        let binding_part = binding_value.split('.').next().expect("binding");
        let binding_hash = browser_binding_hash(&test.state, binding_part).expect("hash");
        sqlx::query("DELETE FROM browser_binding_locks WHERE binding_hash = $1")
            .bind(&binding_hash)
            .execute(&test.pool)
            .await
            .expect("delete lock fixture");
        let (status, _, me_body) =
            request(app.clone(), "GET", "/me", &[("cookie", &demo_session)], "").await;
        assert_eq!(status, StatusCode::OK, "{me_body}");
        let csrf = serde_json::from_str::<Value>(&me_body).expect("me")["csrf_token"]
            .as_str()
            .expect("csrf")
            .to_owned();
        let cookies = format!("{demo_session}; {binding}");
        let (status, _, _) = request(
            app.clone(),
            "POST",
            "/auth/logout",
            &[
                ("origin", ORIGIN),
                ("x-ohada-csrf", &csrf),
                ("cookie", &cookies),
            ],
            "",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let generation: i64 = sqlx::query_scalar(
            "SELECT generation FROM browser_binding_locks WHERE binding_hash = $1",
        )
        .bind(&binding_hash)
        .fetch_one(&test.pool)
        .await
        .expect("known binding reallocated");
        assert_eq!(generation, 1);
        // Session active + liaison pure présentée, quota épuisé :
        // déconnexion jamais bloquée, liaison inconnue écartée
        // sans allocation.
        let google_session = login(&app, "good").await;
        let (status, _, me_body) = request(
            app.clone(),
            "GET",
            "/me",
            &[("cookie", &google_session)],
            "",
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{me_body}");
        let csrf = serde_json::from_str::<Value>(&me_body).expect("me")["csrf_token"]
            .as_str()
            .expect("csrf")
            .to_owned();
        let pure_binding = issued_binding(&app).await;
        let pure_value = pure_binding.split('=').nth(1).expect("value");
        let pure_part = pure_value.split('.').next().expect("binding");
        let pure_hash = browser_binding_hash(&test.state, pure_part).expect("hash");
        let cookies = format!("{google_session}; {pure_binding}");
        let (status, _, _) = request(
            app.clone(),
            "POST",
            "/auth/logout",
            &[
                ("origin", ORIGIN),
                ("x-ohada-csrf", &csrf),
                ("cookie", &cookies),
            ],
            "",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let pure_rows: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM browser_binding_locks WHERE binding_hash = $1",
        )
        .bind(&pure_hash)
        .fetch_one(&test.pool)
        .await
        .expect("pure rows");
        assert_eq!(pure_rows, 0);
        let _ = std::fs::remove_file(&test.db_path);
    }

    #[tokio::test]
    async fn logout_replay_revalidates_binding_became_known() {
        // #166 tour 10 : au rejeu après refus de quota, la
        // transaction finale revalide la liaison présentée. Devenue
        // connue entre-temps (session associée, ligne purgée), elle
        // est révoquée sans quota ni comptage ; toujours pure, elle
        // est écartée sans ligne. L'ancien rejeu écartait la liaison
        // sans revérifier : la session devenue connue survivait.
        let test = test_app("read").await;
        let app = demo_app(&test);
        let now = unix_timestamp().expect("now");
        // Quota de la source épuisé (pair absent = source unknown).
        let quota_key = format!(
            "{BROWSER_BINDING_QUOTA_KEY_PREFIX}{}",
            hash_secret(
                &test.state.token_hash_key,
                "browser-binding-allocation-source",
                "unknown",
            )
            .expect("quota key")
        );
        sqlx::query(
            "INSERT INTO api_auth_state \
             (token_hash, failures, failure_window_start, locked_until, rate_window_start, request_count, updated_at) \
             VALUES ($1, 0, $2, NULL, $2, $3, $2)",
        )
        .bind(&quota_key)
        .bind(now)
        .bind(BROWSER_BINDING_ALLOCATION_LIMIT)
        .execute(&test.pool)
        .await
        .expect("quota fixture");
        let counter = |pool: sqlx::AnyPool, key: String| async move {
            sqlx::query_scalar::<_, i64>(
                "SELECT request_count FROM api_auth_state WHERE token_hash = $1",
            )
            .bind(&key)
            .fetch_one(&pool)
            .await
            .expect("counter")
        };
        // Liaison devenue connue : session démo associée, ligne de
        // verrou purgée avant le rejeu.
        let code = "code-rejeu-connue-fictif-164-aaaaaaaaaa";
        let _inv = issue_demo(&test, "tenant-a", code, 900, false).await;
        let (status, headers, _, binding) =
            exchange_and_claim_with_binding(&app, &format!(r#"{{"code":"{code}"}}"#), &[]).await;
        assert_eq!(status, StatusCode::OK);
        let demo_session =
            cookie_pair(&set_cookies(&headers), DEMO_SESSION_COOKIE).expect("demo session");
        let binding_part = binding
            .split('=')
            .nth(1)
            .expect("value")
            .split('.')
            .next()
            .expect("binding");
        let binding_hash = browser_binding_hash(&test.state, binding_part).expect("hash");
        sqlx::query("DELETE FROM browser_binding_locks WHERE binding_hash = $1")
            .bind(&binding_hash)
            .execute(&test.pool)
            .await
            .expect("purge fixture");
        // Session active présentée (Google), rejeu direct de la
        // transaction finale.
        let google_session = login(&app, "good").await;
        let google_id = google_session.split('=').nth(1).expect("session id");
        let presented = vec![(
            hash_secret(&test.state.token_hash_key, "browser-session", google_id)
                .expect("session hash"),
            "tenant-a".to_owned(),
            "alice".to_owned(),
            false,
        )];
        let committed = logout_transaction(
            &test.state,
            &presented,
            std::slice::from_ref(&binding_hash),
            Some(&binding_hash),
            &HeaderMap::new(),
            None,
            now,
            true,
        )
        .await
        .expect("replay");
        assert!(committed, "rejeu sans refus de quota");
        let (status, _, _) =
            request(app.clone(), "GET", "/me", &[("cookie", &demo_session)], "").await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "liaison devenue connue révoquée au rejeu"
        );
        let (status, _, _) = request(
            app.clone(),
            "GET",
            "/me",
            &[("cookie", &google_session)],
            "",
        )
        .await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "session présentée révoquée"
        );
        assert_eq!(
            counter(test.pool.clone(), quota_key.clone()).await,
            BROWSER_BINDING_ALLOCATION_LIMIT,
            "rejeu liaison connue : aucun comptage"
        );
        let generation: i64 = sqlx::query_scalar(
            "SELECT generation FROM browser_binding_locks WHERE binding_hash = $1",
        )
        .bind(&binding_hash)
        .fetch_one(&test.pool)
        .await
        .expect("known binding row");
        assert_eq!(generation, 1, "génération basculée au rejeu");
        // Toujours pure au rejeu : écartée, aucune ligne, compteur
        // inchangé, session présentée révoquée.
        let google_session = login(&app, "good").await;
        let google_id = google_session.split('=').nth(1).expect("session id");
        let presented = vec![(
            hash_secret(&test.state.token_hash_key, "browser-session", google_id)
                .expect("session hash"),
            "tenant-a".to_owned(),
            "alice".to_owned(),
            false,
        )];
        let pure_binding = issued_binding(&app).await;
        let pure_part = pure_binding
            .split('=')
            .nth(1)
            .expect("value")
            .split('.')
            .next()
            .expect("binding");
        let pure_hash = browser_binding_hash(&test.state, pure_part).expect("hash");
        let committed = logout_transaction(
            &test.state,
            &presented,
            std::slice::from_ref(&pure_hash),
            Some(&pure_hash),
            &HeaderMap::new(),
            None,
            now,
            true,
        )
        .await
        .expect("pure replay");
        assert!(committed);
        let pure_rows: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM browser_binding_locks WHERE binding_hash = $1",
        )
        .bind(&pure_hash)
        .fetch_one(&test.pool)
        .await
        .expect("pure rows");
        assert_eq!(pure_rows, 0, "liaison pure au rejeu : aucune ligne");
        assert_eq!(
            counter(test.pool.clone(), quota_key).await,
            BROWSER_BINDING_ALLOCATION_LIMIT,
            "rejeu liaison pure : aucun comptage"
        );
        let (status, _, _) = request(
            app.clone(),
            "GET",
            "/me",
            &[("cookie", &google_session)],
            "",
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let _ = std::fs::remove_file(&test.db_path);
    }

    #[tokio::test]
    async fn demo_claim_never_replaces_google_session_appeared_meanwhile() {
        let test = test_app("read").await;
        let app = demo_app(&test);
        let code = "code-claim-google-fictif-164-aaaaaaaa";
        let _inv = issue_demo(&test, "tenant-a", code, 900, false).await;
        // Échange sans session : aucun cookie de session déposé.
        let (status, headers, body) = exchange(&app, &format!(r#"{{"code":"{code}"}}"#), &[]).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(cookie_pair(&set_cookies(&headers), DEMO_SESSION_COOKIE).is_none());
        let claim_value = serde_json::from_str::<Value>(&body).expect("json")["claim"]
            .as_str()
            .expect("claim")
            .to_owned();
        // Session Google ouverte entre-temps dans un autre onglet :
        // le claim refuse (409), ne dépose aucun cookie, brûle le
        // claim ; /me Google intact, même après « rechargement ».
        let google_session = login(&app, "good").await;
        let (status, headers, _) = claim(&app, &claim_value, &[("cookie", &google_session)]).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert!(set_cookies(&headers).is_empty(), "cookie Google écrasé");
        for _ in 0..2 {
            let (status, _, me_body) = request(
                app.clone(),
                "GET",
                "/me",
                &[("cookie", &google_session)],
                "",
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            let me: Value = serde_json::from_str(&me_body).expect("me");
            assert_eq!(me["auth_method"], "browser_session");
            assert_eq!(me["tenant_id"], "tenant-a");
        }
        // Claim brûlé : même sans cookie Google, plus réclamable.
        let (status, headers, _) = claim(&app, &claim_value, &[]).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert!(set_cookies(&headers).is_empty());
        // Abort navigateur : même protection, session démo révoquée.
        let code2 = "code-abort-fictif-164-aaaaaaaaaaaaaaa";
        let _inv2 = issue_demo(&test, "tenant-a", code2, 900, false).await;
        let (status, _, body) = exchange(&app, &format!(r#"{{"code":"{code2}"}}"#), &[]).await;
        assert_eq!(status, StatusCode::OK);
        let claim2 = serde_json::from_str::<Value>(&body).expect("json")["claim"]
            .as_str()
            .expect("claim")
            .to_owned();
        let (status, headers, _) = request(
            app.clone(),
            "POST",
            "/auth/demo/abort",
            &[
                ("origin", ORIGIN),
                ("content-type", "application/json"),
                ("cookie", &google_session),
            ],
            &format!(r#"{{"claim":"{claim2}"}}"#),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(set_cookies(&headers).is_empty());
        let (status, _, _) = claim(&app, &claim2, &[]).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let active_demo_sessions: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM browser_sessions s JOIN browser_identities i \
             ON i.id = s.identity_id WHERE i.issuer = $1 AND s.revoked_at IS NULL",
        )
        .bind(DEMO_ISSUER)
        .fetch_one(&test.pool)
        .await
        .expect("sessions");
        assert_eq!(active_demo_sessions, 0);
        let _ = std::fs::remove_file(&test.db_path);
    }

    #[tokio::test]
    async fn demo_cookie_isolated_google_priority_until_logout_and_expiry() {
        let test = test_app("read").await;
        let app = demo_app(&test);
        // Fin parallèle, ordre 1 : démo d'abord (cookie distinct),
        // puis callback Google présentant le cookie démo — il est
        // effacé, la session démo révoquée, /me Google des deux
        // côtés, démo seule refusée ensuite.
        let code = "code-parallele-un-fictif-164-aaaaaaaa";
        let _inv = issue_demo(&test, "tenant-a", code, 900, false).await;
        let (status, headers, _) =
            exchange_and_claim(&app, &format!(r#"{{"code":"{code}"}}"#), &[]).await;
        assert_eq!(status, StatusCode::OK);
        let demo_session =
            cookie_pair(&set_cookies(&headers), DEMO_SESSION_COOKIE).expect("demo cookie");
        assert!(cookie_pair(&set_cookies(&headers), SESSION_COOKIE).is_none());
        let (state, tx) = start(&app).await;
        let both_tx = format!("{tx}; {demo_session}");
        let (status, headers, _) =
            callback(&app, Some(&both_tx), &format!("code=good&state={state}")).await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        let cookies = set_cookies(&headers);
        let google_session = cookie_pair(&cookies, SESSION_COOKIE).expect("google cookie");
        assert!(
            cookies
                .iter()
                .any(|c| c.starts_with(DEMO_SESSION_COOKIE) && c.contains("Max-Age=0")),
            "cookie démo non effacé au callback: {cookies:?}"
        );
        let both = format!("{google_session}; {demo_session}");
        let (status, _, body) = request(app.clone(), "GET", "/me", &[("cookie", &both)], "").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let me: Value = serde_json::from_str(&body).expect("me");
        assert_eq!(me["auth_method"], "browser_session");
        let (status, _, _) =
            request(app.clone(), "GET", "/me", &[("cookie", &demo_session)], "").await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "démo révoquée au callback"
        );

        // Fin parallèle, ordre 2 : même liaison navigateur, le
        // callback n'a jamais vu le cookie démo — la révocation
        // par liaison est déjà définitive avant toute requête
        // commune. Expiration puis chute du cookie Google dans le
        // navigateur ne font pas réapparaître la démo.
        let code2 = "code-parallele-deux-fictif-164-aaaaaa";
        let _inv2 = issue_demo(&test, "tenant-a", code2, 900, false).await;
        let (status, headers, _, binding2) =
            exchange_and_claim_with_binding(&app, &format!(r#"{{"code":"{code2}"}}"#), &[]).await;
        assert_eq!(status, StatusCode::OK);
        let demo2 = cookie_pair(&set_cookies(&headers), DEMO_SESSION_COOKIE).expect("demo2");
        let (state, tx, _) = start_with_binding(&app, Some(&binding2)).await;
        let callback_cookies = format!("{tx}; {binding2}");
        let (status, headers, _) = callback(
            &app,
            Some(&callback_cookies),
            &format!("code=good&state={state}"),
        )
        .await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        let google2 = cookie_pair(&set_cookies(&headers), SESSION_COOKIE).expect("google2");
        let both2 = format!("{google2}; {demo2}");
        let (status, _, body) = request(app.clone(), "GET", "/me", &[("cookie", &both2)], "").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let me: Value = serde_json::from_str(&body).expect("me");
        assert_eq!(me["auth_method"], "browser_session", "priorité Google");
        let csrf = me["csrf_token"].as_str().expect("csrf").to_owned();
        // Expiration Google : les deux cookies = 401, aucun repli.
        sqlx::query(
            "UPDATE browser_sessions SET expires_at = 1 WHERE identity_id IN \
             (SELECT id FROM browser_identities WHERE issuer != $1)",
        )
        .bind(DEMO_ISSUER)
        .execute(&test.pool)
        .await
        .expect("expire google");
        let (status, _, _) = request(app.clone(), "GET", "/me", &[("cookie", &both2)], "").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "pas de repli démo");
        // Cookie Google tombé du navigateur : démo déjà révoquée.
        let (status, _, _) = request(app.clone(), "GET", "/me", &[("cookie", &demo2)], "").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "pas de résurrection démo");
        // Déconnexion possible malgré expiration Google + cookie
        // démo résiduel (garde CSRF sur la session qui décide) :
        // les deux cookies sont effacés.
        let (status, headers, _) = request(
            app.clone(),
            "POST",
            "/auth/logout",
            &[("cookie", &both2), ("origin", ORIGIN)],
            "",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let cookies = set_cookies(&headers);
        for name in [SESSION_COOKIE, DEMO_SESSION_COOKIE] {
            assert!(
                cookies
                    .iter()
                    .any(|c| c.starts_with(name) && c.contains("Max-Age=0")),
                "{name} non effacé: {cookies:?}"
            );
        }
        let _ = csrf;

        // Déconnexion Google valide avec cookie démo résiduel :
        // les deux sessions sont révoquées, démo seule refusée.
        let code3 = "code-parallele-trois-fictif-164-aaaaa";
        let _inv3 = issue_demo(&test, "tenant-a", code3, 900, false).await;
        let (status, headers, _) =
            exchange_and_claim(&app, &format!(r#"{{"code":"{code3}"}}"#), &[]).await;
        assert_eq!(status, StatusCode::OK);
        let demo3 = cookie_pair(&set_cookies(&headers), DEMO_SESSION_COOKIE).expect("demo3");
        let google3 = login(&app, "good").await;
        let both3 = format!("{google3}; {demo3}");
        let (status, _, body) = request(app.clone(), "GET", "/me", &[("cookie", &both3)], "").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let me: Value = serde_json::from_str(&body).expect("me");
        assert_eq!(me["auth_method"], "browser_session");
        let csrf = me["csrf_token"].as_str().expect("csrf").to_owned();
        let (status, headers, _) = request(
            app.clone(),
            "POST",
            "/auth/logout",
            &[
                ("cookie", &both3),
                ("origin", ORIGIN),
                ("x-ohada-csrf", &csrf),
            ],
            "",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let cookies = set_cookies(&headers);
        for name in [SESSION_COOKIE, DEMO_SESSION_COOKIE] {
            assert!(
                cookies
                    .iter()
                    .any(|c| c.starts_with(name) && c.contains("Max-Age=0")),
                "{name} non effacé: {cookies:?}"
            );
        }
        for cookie in [&google3, &demo3, &both3] {
            let (status, _, _) =
                request(app.clone(), "GET", "/me", &[("cookie", cookie)], "").await;
            assert_eq!(status, StatusCode::UNAUTHORIZED);
        }
        // Isolation stricte : identifiant démo dans le cookie
        // Google (et inverse) n'authentifie jamais.
        let code4 = "code-isolation-fictif-164-aaaaaaaaaa";
        let _inv4 = issue_demo(&test, "tenant-a", code4, 900, false).await;
        let (status, headers, _) =
            exchange_and_claim(&app, &format!(r#"{{"code":"{code4}"}}"#), &[]).await;
        assert_eq!(status, StatusCode::OK);
        let demo4 = cookie_pair(&set_cookies(&headers), DEMO_SESSION_COOKIE).expect("demo4");
        let demo4_id = demo4.split('=').nth(1).expect("id").to_owned();
        let swapped = format!("{SESSION_COOKIE}={demo4_id}");
        let (status, _, _) = request(app.clone(), "GET", "/me", &[("cookie", &swapped)], "").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, _, body) = request(app.clone(), "GET", "/me", &[("cookie", &demo4)], "").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let _ = std::fs::remove_file(&test.db_path);
    }

    #[tokio::test]
    async fn demo_revoked_by_google_callback_and_logout_without_common_request() {
        let test = test_app("read").await;
        let app = demo_app(&test);
        // Démo A (navigateur 1) et démo B (navigateur 2, autre liaison).
        let code_a = "code-tour4-a-fictif-164-aaaaaaaaaaaa";
        let _inv_a = issue_demo(&test, "tenant-a", code_a, 900, false).await;
        let (status, headers, _, binding_a) =
            exchange_and_claim_with_binding(&app, &format!(r#"{{"code":"{code_a}"}}"#), &[]).await;
        assert_eq!(status, StatusCode::OK);
        let demo_a = cookie_pair(&set_cookies(&headers), DEMO_SESSION_COOKIE).expect("demo A");
        let code_b = "code-tour4-b-fictif-164-aaaaaaaaaaaa";
        let _inv_b = issue_demo(&test, "tenant-a", code_b, 900, false).await;
        let (status, headers, _, binding_b) =
            exchange_and_claim_with_binding(&app, &format!(r#"{{"code":"{code_b}"}}"#), &[]).await;
        assert_eq!(status, StatusCode::OK);
        let demo_b = cookie_pair(&set_cookies(&headers), DEMO_SESSION_COOKIE).expect("demo B");
        assert_ne!(binding_a, binding_b);

        // Callback Google du navigateur 1 SANS cookie démo présenté
        // et sans aucune requête commune préalable : la démo A est
        // révoquée côté serveur dès le callback, la démo B intacte.
        let (state, tx, _) = start_with_binding(&app, Some(&binding_a)).await;
        let callback_cookies = format!("{tx}; {binding_a}");
        let (status, headers, _) = callback(
            &app,
            Some(&callback_cookies),
            &format!("code=good&state={state}"),
        )
        .await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        let google = cookie_pair(&set_cookies(&headers), SESSION_COOKIE).expect("google");
        // Aucun /me commun : démo A seule déjà refusée.
        let (status, _, _) = request(app.clone(), "GET", "/me", &[("cookie", &demo_a)], "").await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "démo A révoquée au callback"
        );
        let (status, _, body) =
            request(app.clone(), "GET", "/me", &[("cookie", &demo_b)], "").await;
        assert_eq!(
            status,
            StatusCode::OK,
            "démo autre navigateur intacte: {body}"
        );
        let (status, _, body) =
            request(app.clone(), "GET", "/me", &[("cookie", &google)], "").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        // Expiration Google puis chute de son cookie : pas de retour A.
        sqlx::query(
            "UPDATE browser_sessions SET expires_at = 1 WHERE identity_id IN \
             (SELECT id FROM browser_identities WHERE issuer != $1)",
        )
        .bind(DEMO_ISSUER)
        .execute(&test.pool)
        .await
        .expect("expire google");
        let (status, _, _) = request(app.clone(), "GET", "/me", &[("cookie", &demo_a)], "").await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "pas de résurrection démo A"
        );

        // Claim pas encore déposé, même liaison : callback Google
        // (sans cookie démo) révoque la session non réclamée, le
        // claim ensuite est brûlé même après déconnexion Google.
        let code_c = "code-tour4-c-fictif-164-aaaaaaaaaaaa";
        let _inv_c = issue_demo(&test, "tenant-a", code_c, 900, false).await;
        let (status, headers, body) = exchange(
            &app,
            &format!(r#"{{"code":"{code_c}"}}"#),
            &[("cookie", &binding_a)],
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(cookie_pair(&set_cookies(&headers), DEMO_SESSION_COOKIE).is_none());
        let claim_c = serde_json::from_str::<Value>(&body).expect("json")["claim"]
            .as_str()
            .expect("claim")
            .to_owned();
        let (state, tx, _) = start_with_binding(&app, Some(&binding_a)).await;
        let callback_cookies = format!("{tx}; {binding_a}");
        let (status, headers, _) = callback(
            &app,
            Some(&callback_cookies),
            &format!("code=good&state={state}"),
        )
        .await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        let google2 = cookie_pair(&set_cookies(&headers), SESSION_COOKIE).expect("google2");
        let (status, headers, _) = claim(&app, &claim_c, &[("cookie", &binding_a)]).await;
        // Tour 5 : revérifié sous verrou de liaison, session
        // Google active = 409 et claim brûlé (avant : rotation
        // refusée 401 sur session déjà révoquée).
        assert_eq!(
            status,
            StatusCode::CONFLICT,
            "session révoquée au callback, claim brûlé"
        );
        assert!(cookie_pair(&set_cookies(&headers), DEMO_SESSION_COOKIE).is_none());
        // Déconnexion par la seule liaison (cookies de session
        // tombés) + Origin exact : définitive, claim toujours mort.
        let (status, headers, _) = request(
            app.clone(),
            "POST",
            "/auth/logout",
            &[("cookie", &binding_a), ("origin", ORIGIN)],
            "",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let cookies = set_cookies(&headers);
        for name in [SESSION_COOKIE, DEMO_SESSION_COOKIE, BROWSER_BINDING_COOKIE] {
            assert!(
                cookies
                    .iter()
                    .any(|c| c.starts_with(name) && c.contains("Max-Age=0")),
                "{name} non effacé: {cookies:?}"
            );
        }
        let (status, _, _) = request(app.clone(), "GET", "/me", &[("cookie", &google2)], "").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, _, _) = claim(&app, &claim_c, &[("cookie", &binding_a)]).await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "claim définitivement brûlé"
        );
        // Démo B toujours intacte après bascule/déconnexion du navigateur 1.
        let (status, _, _) = request(app.clone(), "GET", "/me", &[("cookie", &demo_b)], "").await;
        assert_eq!(status, StatusCode::OK);

        // Échec de persistance au callback : erreur propagée,
        // aucune session Google émise, démo B toujours active.
        let demo_b_identity: String = sqlx::query_scalar(
            "SELECT identity_id FROM demo_invitations WHERE tenant_id = 'tenant-a' \
             AND session_id_hash IN (SELECT id_hash FROM browser_sessions \
               WHERE revoked_at IS NULL) LIMIT 1",
        )
        .fetch_one(&test.pool)
        .await
        .expect("demo B identity");
        sqlx::query(&format!(
            "CREATE TRIGGER fail_demo_revoke BEFORE UPDATE OF revoked_at \
             ON browser_sessions WHEN NEW.revoked_at IS NOT NULL \
             AND OLD.identity_id = '{demo_b_identity}' \
             BEGIN SELECT RAISE(ABORT, 'persistance fictive'); END"
        ))
        .execute(&test.pool)
        .await
        .expect("trigger");
        let (state, tx, _) = start_with_binding(&app, Some(&binding_b)).await;
        let callback_cookies = format!("{tx}; {binding_b}");
        let (status, headers, _) = callback(
            &app,
            Some(&callback_cookies),
            &format!("code=good&state={state}"),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::INTERNAL_SERVER_ERROR,
            "erreur non ignorée"
        );
        assert!(
            cookie_pair(&set_cookies(&headers), SESSION_COOKIE).is_none(),
            "aucune session Google émise si la révocation échoue"
        );
        let (status, _, _) = request(app.clone(), "GET", "/me", &[("cookie", &demo_b)], "").await;
        assert_eq!(status, StatusCode::OK, "rollback : démo B intacte");
        // Échec de persistance à la déconnexion par liaison : même
        // verdict, démo B intacte, puis succès une fois levé.
        let (status, _, _) = request(
            app.clone(),
            "POST",
            "/auth/logout",
            &[("cookie", &binding_b), ("origin", ORIGIN)],
            "",
        )
        .await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        let (status, _, _) = request(app.clone(), "GET", "/me", &[("cookie", &demo_b)], "").await;
        assert_eq!(status, StatusCode::OK);
        sqlx::query("DROP TRIGGER fail_demo_revoke")
            .execute(&test.pool)
            .await
            .expect("drop trigger");
        let (status, _, _) = request(
            app.clone(),
            "POST",
            "/auth/logout",
            &[("cookie", &binding_b), ("origin", ORIGIN)],
            "",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, _, _) = request(app.clone(), "GET", "/me", &[("cookie", &demo_b)], "").await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "logout par liaison définitif"
        );
        let _ = std::fs::remove_file(&test.db_path);
    }

    #[tokio::test]
    async fn demo_quota_per_source_and_foreign_origin_never_feeds_it() {
        // Chaîne de confiance établie : toutes les occurrences XFF
        // dans l'ordre, dernière entrée seule ; gauche falsifiée
        // ignorée ; IPv6 regroupée /64.
        let mut headers = HeaderMap::new();
        headers.append(
            "x-forwarded-for",
            HeaderValue::from_static("1.2.3.4, 198.51.100.9"),
        );
        headers.append("x-forwarded-for", HeaderValue::from_static("203.0.113.10"));
        assert_eq!(demo_source(&headers, None, true), "v4:203.0.113.10");
        // Hors chaîne de confiance : XFF entièrement ignoré, pair
        // TCP seul — un en-tête forgé ne change pas de compteur.
        let peer: SocketAddr = "192.0.2.7:1234".parse().expect("peer");
        assert_eq!(demo_source(&headers, Some(peer), false), "v4:192.0.2.7");
        assert_eq!(demo_source(&headers, None, false), "unknown");
        // Occurrences/entrées hors bornes en chaîne de confiance :
        // en-tête ignoré, repli pair TCP.
        let mut many = HeaderMap::new();
        for _ in 0..(DEMO_XFF_MAX_VALUES + 1) {
            many.append("x-forwarded-for", HeaderValue::from_static("203.0.113.10"));
        }
        assert_eq!(demo_source(&many, Some(peer), true), "v4:192.0.2.7");
        let mut huge = HeaderMap::new();
        huge.insert(
            "x-forwarded-for",
            HeaderValue::from_str(&"1.1.1.1, ".repeat(200)).expect("header"),
        );
        assert_eq!(demo_source(&huge, Some(peer), true), "v4:192.0.2.7");
        headers.insert(
            "x-forwarded-for",
            HeaderValue::from_static("2001:db8:1:2:3:4:5:6"),
        );
        assert_eq!(demo_source(&headers, None, true), "v6:2001:db8:1:2::/64");
        headers.insert(
            "x-forwarded-for",
            HeaderValue::from_static("2001:db8:1:2:ffff::99"),
        );
        assert_eq!(demo_source(&headers, None, true), "v6:2001:db8:1:2::/64");
        assert_eq!(
            demo_source(&HeaderMap::new(), Some(peer), true),
            "v4:192.0.2.7"
        );

        let test = test_app("read").await;
        let app = demo_app(&test);
        let code1 = "code-source-un-fictif-164-aaaaaaaaaaa";
        let code2 = "code-source-deux-fictif-164-aaaaaaaaa";
        let _inv1 = issue_demo(&test, "tenant-a", code1, 900, false).await;
        let inv2 = issue_demo(&test, "tenant-a", code2, 900, false).await;
        // Origine étrangère répétée : 403 avant base, aucun quota
        // alimenté, l'invité légitime échange ensuite.
        for _ in 0..(DEMO_EXCHANGE_FAILURE_LIMIT + 5) {
            let (status, _, _) = request(
                app.clone(),
                "POST",
                "/auth/demo/exchange",
                &[
                    ("origin", "https://evil.example.test"),
                    ("content-type", "application/json"),
                    ("x-forwarded-for", "203.0.113.10"),
                ],
                &format!(r#"{{"code":"{code1}"}}"#),
            )
            .await;
            assert_eq!(status, StatusCode::FORBIDDEN);
        }
        let (status, _, _) = exchange(
            &app,
            &format!(r#"{{"code":"{code1}"}}"#),
            &[("x-forwarded-for", "203.0.113.10")],
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        // Échecs de la source A, occurrences XFF multiples (gauche
        // falsifiée variée, même dernière entrée) : A verrouillée,
        // B inchangée.
        for i in 0..DEMO_EXCHANGE_FAILURE_LIMIT {
            let spoofed = format!("198.51.100.{i}");
            let (status, _, _) = exchange(
                &app,
                r#"{"code":"code-inconnu-fictif-164-aaaaaaaaaaaa"}"#,
                &[
                    ("x-forwarded-for", &spoofed),
                    ("x-forwarded-for", "203.0.113.10"),
                ],
            )
            .await;
            assert_eq!(status, StatusCode::UNAUTHORIZED);
        }
        let (status, _, _) = exchange(
            &app,
            &format!(r#"{{"code":"{code2}"}}"#),
            &[("x-forwarded-for", "203.0.113.10")],
        )
        .await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        assert!(consumed_at(&test, &inv2).await.is_none());
        let (status, _, _) = exchange(
            &app,
            &format!(r#"{{"code":"{code2}"}}"#),
            &[("x-forwarded-for", "203.0.113.11")],
        )
        .await;
        assert_eq!(status, StatusCode::OK, "autre invité non bloqué");
        assert!(consumed_at(&test, &inv2).await.is_some());
        // Rétention bornée des compteurs démo : vieux compteur démo
        // purgé hors chemin public, compteur Bearer <redacted> intact,
        // compteur démo récent/verrouillé conservé.
        let now = unix_timestamp().expect("now");
        let old = now - DEMO_QUOTA_RETENTION_SECONDS - 60;
        for (key, updated_at, locked_until) in [
            ("demo-exchange:vieux", old, None),
            ("jeton-bearer-vieux", old, None),
            ("demo-exchange:recent", now, None),
            ("demo-exchange:verrouille", old, Some(now + 300)),
            ("binding-alloc:vieux", old, None),
            ("binding-alloc:recent", now, None),
        ] {
            sqlx::query(
                "INSERT INTO api_auth_state \
                 (token_hash, failures, failure_window_start, locked_until, \
                  rate_window_start, request_count, updated_at) \
                 VALUES ($1, 1, $2, $3, $2, 0, $2)",
            )
            .bind(key)
            .bind(updated_at)
            .bind(locked_until)
            .execute(&test.pool)
            .await
            .expect("quota fixture");
        }
        assert!(purge_demo_records_once(&test.state).await);
        let keys: Vec<String> =
            sqlx::query_scalar("SELECT token_hash FROM api_auth_state ORDER BY token_hash")
                .fetch_all(&test.pool)
                .await
                .expect("quota keys");
        assert!(
            !keys.iter().any(|key| key == "demo-exchange:vieux"),
            "{keys:?}"
        );
        assert!(
            keys.iter().any(|key| key == "jeton-bearer-vieux"),
            "{keys:?}"
        );
        assert!(
            keys.iter().any(|key| key == "demo-exchange:recent"),
            "{keys:?}"
        );
        assert!(
            keys.iter().any(|key| key == "demo-exchange:verrouille"),
            "{keys:?}"
        );
        assert!(
            !keys.iter().any(|key| key == "binding-alloc:vieux"),
            "{keys:?}"
        );
        assert!(
            keys.iter().any(|key| key == "binding-alloc:recent"),
            "{keys:?}"
        );
        let _ = std::fs::remove_file(&test.db_path);
    }

    // --- Émission depuis Réglages (#167) ---

    fn demo_links_app(test: &TestApp) -> axum::Router {
        demo_links_app_with_tenants(test, &["tenant-a", "tenant-b"])
    }

    fn demo_links_app_with_tenants(test: &TestApp, tenant_ids: &[&str]) -> axum::Router {
        router(
            test.state
                .clone()
                .with_demo_auth(Some(DemoAuthConfig {
                    public_origin: ORIGIN.to_owned(),
                    tenant_ids: tenant_ids.iter().map(|id| (*id).to_owned()).collect(),
                    trust_x_forwarded_for: true,
                }))
                .expect("demo config"),
        )
    }

    async fn grant_demo_operator(test: &TestApp, identity_id: &str, targets: &[&str]) {
        let now = unix_timestamp().expect("now");
        sqlx::query(
            "INSERT INTO demo_link_operators (identity_id, disabled_at, created_at, updated_at) \
             VALUES ($1, NULL, $2, $2) \
             ON CONFLICT (identity_id) DO UPDATE SET disabled_at = NULL, updated_at = $2",
        )
        .bind(identity_id)
        .bind(now)
        .execute(&test.pool)
        .await
        .expect("operator grant");
        for target in targets {
            sqlx::query(
                "INSERT INTO demo_link_operator_targets (identity_id, tenant_id, created_at) \
                 VALUES ($1, $2, $3) ON CONFLICT (identity_id, tenant_id) DO NOTHING",
            )
            .bind(identity_id)
            .bind(target)
            .bind(now)
            .execute(&test.pool)
            .await
            .expect("target grant");
        }
    }

    async fn operator_session(app: &axum::Router) -> (String, String) {
        let session = login(app, "good").await;
        let (status, _, body) =
            request(app.clone(), "GET", "/me", &[("cookie", &session)], "").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let me: Value = serde_json::from_str(&body).expect("me");
        let csrf = me["csrf_token"].as_str().expect("csrf").to_owned();
        (session, csrf)
    }

    async fn demo_links_call(
        app: &axum::Router,
        method: &str,
        uri: &str,
        session: Option<&str>,
        csrf: Option<&str>,
        body: &str,
    ) -> (StatusCode, HeaderMap, String) {
        let mut headers: Vec<(&str, &str)> = vec![("content-type", "application/json")];
        if let Some(session) = session {
            headers.push(("cookie", session));
        }
        if method != "GET" {
            headers.push(("origin", ORIGIN));
            if let Some(csrf) = csrf {
                headers.push(("x-ohada-csrf", csrf));
            }
        }
        request(app.clone(), method, uri, &headers, body).await
    }

    fn code_from_link(link: &str) -> String {
        link.strip_prefix(&format!("{ORIGIN}/connexion/demo#code="))
            .expect("lien construit depuis OHADA_PUBLIC_ORIGIN")
            .to_owned()
    }

    async fn invitation_count(test: &TestApp) -> i64 {
        sqlx::query_scalar(
            "SELECT COUNT(*) FROM demo_invitations WHERE parent_invitation_id IS NULL",
        )
        .fetch_one(&test.pool)
        .await
        .expect("invitations")
    }

    #[tokio::test]
    async fn demo_links_authorization_and_disposable_lifecycle() {
        // Scopes ordinaires complets, aucun droit dédié au départ.
        let test = test_app("read,hitl,settings").await;
        let app = demo_links_app(&test);
        let app2 = demo_links_app(&test);
        let (session, csrf) = operator_session(&app).await;
        let issue_body = r#"{"tenant_id":"tenant-a","kind":"disposable"}"#;

        // Flag fermé : 404, aucune création.
        for (method, uri, body) in [
            ("GET", "/settings/demo-links", ""),
            ("POST", "/settings/demo-links", issue_body),
        ] {
            let (status, _, _) =
                demo_links_call(&test.app, method, uri, Some(&session), Some(&csrf), body).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{method} flag fermé");
        }
        // Session absente : 401. Scopes ordinaires seuls : 403.
        let (status, _, _) =
            demo_links_call(&app, "GET", "/settings/demo-links", None, None, "").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, _, _) =
            demo_links_call(&app, "POST", "/settings/demo-links", None, None, issue_body).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        for (method, uri, body) in [
            ("GET", "/settings/demo-links", ""),
            ("POST", "/settings/demo-links", issue_body),
        ] {
            let (status, _, _) =
                demo_links_call(&app, method, uri, Some(&session), Some(&csrf), body).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{method} sans droit dédié");
        }
        // Bearer présent : jamais de repli cookie, même habilité ensuite.
        grant_demo_operator(&test, "id-1", &["tenant-a"]).await;
        for headers in [
            vec![
                ("cookie", session.as_str()),
                ("authorization", "Bearer fictif"),
            ],
            vec![("authorization", "Bearer fictif")],
        ] {
            let (status, _, _) =
                request(app.clone(), "GET", "/settings/demo-links", &headers, "").await;
            assert_eq!(status, StatusCode::FORBIDDEN, "Bearer refusé");
        }
        // CSRF absent ou mauvaise origine : 403 avant création.
        let (status, _, _) = demo_links_call(
            &app,
            "POST",
            "/settings/demo-links",
            Some(&session),
            None,
            issue_body,
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "sans CSRF");
        let (status, _, _) = request(
            app.clone(),
            "POST",
            "/settings/demo-links",
            &[
                ("cookie", &session),
                ("origin", "https://evil.example.test"),
                ("x-ohada-csrf", &csrf),
                ("content-type", "application/json"),
            ],
            issue_body,
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "mauvaise origine");
        // Cible non accordée (pourtant dans la liste globale),
        // cible hors liste, champ libre et type inconnu refusés.
        for (body, expected) in [
            (
                r#"{"tenant_id":"tenant-b","kind":"disposable"}"#,
                StatusCode::FORBIDDEN,
            ),
            (
                r#"{"tenant_id":"tenant-x","kind":"disposable"}"#,
                StatusCode::FORBIDDEN,
            ),
            (
                r#"{"tenant_id":"tenant-a","kind":"disposable","scopes":["admin"]}"#,
                StatusCode::BAD_REQUEST,
            ),
            (
                r#"{"tenant_id":"tenant-a","kind":"permanent"}"#,
                StatusCode::BAD_REQUEST,
            ),
        ] {
            let (status, _, _) = demo_links_call(
                &app,
                "POST",
                "/settings/demo-links",
                Some(&session),
                Some(&csrf),
                body,
            )
            .await;
            assert_eq!(status, expected, "{body}");
        }
        assert_eq!(invitation_count(&test).await, 0, "aucune création refusée");

        // Liste confirmée par le serveur : seule la cible accordée.
        let (status, headers, body) = demo_links_call(
            &app,
            "GET",
            "/settings/demo-links",
            Some(&session),
            None,
            "",
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            headers
                .get(header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some("private, no-store")
        );
        let list: Value = serde_json::from_str(&body).expect("list");
        assert_eq!(list["tenant_ids"], json!(["tenant-a"]));
        assert_eq!(list["durable_links"], json!([]));

        // Émission jetable : lien depuis l'origine publique, 15 min.
        let before = unix_timestamp().expect("now");
        let (status, headers, body) = demo_links_call(
            &app,
            "POST",
            "/settings/demo-links",
            Some(&session),
            Some(&csrf),
            issue_body,
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        assert_eq!(
            headers
                .get(header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some("private, no-store")
        );
        let issued: Value = serde_json::from_str(&body).expect("issued");
        let invitation_id = issued["invitation_id"].as_str().expect("id").to_owned();
        let link = issued["link"].as_str().expect("link").to_owned();
        let code = code_from_link(&link);
        let expires_at = issued["expires_at"].as_i64().expect("expires");
        assert!(expires_at > before && expires_at <= before + DEMO_CODE_TTL_SECONDS);
        assert_eq!(issued["session_ttl_seconds"], DEMO_SESSION_TTL_SECONDS);
        // /me opérateur inchangé : ni tenant ni session déplacés.
        let (_, _, body) = request(app.clone(), "GET", "/me", &[("cookie", &session)], "").await;
        let me: Value = serde_json::from_str(&body).expect("me");
        assert_eq!(me["tenant_id"], "tenant-a");
        assert_eq!(me["actor"], "alice");
        assert_eq!(me["auth_method"], "browser_session");
        assert_eq!(me["scopes"], json!(["read", "hitl", "settings"]));
        // Base et audit sans code ni lien ; HMAC seul stocké.
        let (kind, code_hash, issued_by): (String, String, Option<String>) = sqlx::query_as(
            "SELECT kind, code_hash, issued_by_identity_id FROM demo_invitations WHERE id = $1",
        )
        .bind(&invitation_id)
        .fetch_one(&test.pool)
        .await
        .expect("invitation row");
        assert_eq!(kind, "disposable");
        assert_ne!(code_hash, code);
        assert_eq!(issued_by.as_deref(), Some("id-1"));
        let audit: Vec<(String, String, String)> =
            sqlx::query_as("SELECT action, actor, detail_json FROM audit_log WHERE entity_id = $1")
                .bind(&invitation_id)
                .fetch_all(&test.pool)
                .await
                .expect("audit");
        assert_eq!(audit.len(), 1);
        assert_eq!(audit[0].0, "DEMO_ISSUED");
        assert_eq!(audit[0].1, "alice");
        assert!(
            audit[0].2.contains("\"kind\":\"disposable\""),
            "{}",
            audit[0].2
        );
        assert!(!audit[0].2.contains(&code) && !audit[0].2.contains(&link));

        // GET ne consomme rien ; échange + claim ouvrent read seul.
        let (status, _, _) = request(app.clone(), "GET", "/auth/demo/exchange", &[], "").await;
        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
        assert!(consumed_at(&test, &invitation_id).await.is_none());
        let (status, headers, body) =
            exchange_and_claim(&app, &format!(r#"{{"code":"{code}"}}"#), &[]).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let guest = cookie_pair(&set_cookies(&headers), DEMO_SESSION_COOKIE).expect("guest cookie");
        let (_, _, body) = request(app.clone(), "GET", "/me", &[("cookie", &guest)], "").await;
        let me: Value = serde_json::from_str(&body).expect("guest me");
        assert_eq!(me["tenant_id"], "tenant-a");
        assert_eq!(me["auth_method"], "demo_session");
        assert_eq!(me["scopes"], json!(["read"]));
        let guest_csrf = me["csrf_token"].as_str().expect("guest csrf").to_owned();
        let session_expires = me["session_expires_at"].as_i64().expect("guest expiry");
        assert!(session_expires <= before + DEMO_SESSION_TTL_SECONDS + 5);
        let (status, _, _) = request(
            app.clone(),
            "PATCH",
            "/tenants/tenant-a/settings",
            &[
                ("cookie", &guest),
                ("origin", ORIGIN),
                ("x-ohada-csrf", &guest_csrf),
                ("content-type", "application/json"),
            ],
            "{}",
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "démo lecture seule");
        // Session démo : aucun droit d'émission.
        let (status, _, _) =
            demo_links_call(&app, "GET", "/settings/demo-links", Some(&guest), None, "").await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _, _) = demo_links_call(
            &app,
            "POST",
            "/settings/demo-links",
            Some(&guest),
            Some(&guest_csrf),
            issue_body,
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        // Réutilisation du jetable refusée.
        let (status, _, _) = exchange(&app, &format!(r#"{{"code":"{code}"}}"#), &[]).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        // Deux confirmations concurrentes du même jetable : une session.
        let (_, _, body) = demo_links_call(
            &app2,
            "POST",
            "/settings/demo-links",
            Some(&session),
            Some(&csrf),
            issue_body,
        )
        .await;
        let second: Value = serde_json::from_str(&body).expect("second issued");
        let second_code = code_from_link(second["link"].as_str().expect("link"));
        let second_body = format!(r#"{{"code":"{second_code}"}}"#);
        let (first, second_result) = tokio::join!(
            exchange(&app, &second_body, &[]),
            exchange(&app2, &second_body, &[])
        );
        let mut statuses = vec![first.0, second_result.0];
        statuses.sort_by_key(|status| status.as_u16());
        assert_eq!(statuses, vec![StatusCode::OK, StatusCode::UNAUTHORIZED]);
        let sessions: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM browser_sessions s \
             JOIN demo_invitations d ON d.identity_id = s.identity_id WHERE d.id = $1",
        )
        .bind(second["invitation_id"].as_str().expect("id"))
        .fetch_one(&test.pool)
        .await
        .expect("sessions");
        assert_eq!(sessions, 1, "une seule session concurrente");

        // Session opérateur expirée : 401, aucune création.
        sqlx::query("UPDATE browser_sessions SET expires_at = 1 WHERE identity_id = 'id-1'")
            .execute(&test.pool)
            .await
            .expect("expire operator");
        let (status, _, _) = demo_links_call(
            &app,
            "POST",
            "/settings/demo-links",
            Some(&session),
            Some(&csrf),
            issue_body,
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(invitation_count(&test).await, 2);
        let _ = std::fs::remove_file(&test.db_path);
    }

    #[tokio::test]
    async fn demo_links_durable_reuse_list_revoke_withdrawal_and_purge() {
        // `read` seul : le droit dédié ne dépend pas de `settings`.
        let test = test_app("read").await;
        let app = demo_links_app(&test);
        let (session, csrf) = operator_session(&app).await;
        grant_demo_operator(&test, "id-1", &["tenant-a"]).await;

        let (status, _, body) = demo_links_call(
            &app,
            "POST",
            "/settings/demo-links",
            Some(&session),
            Some(&csrf),
            r#"{"tenant_id":"tenant-a","kind":"durable"}"#,
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let issued: Value = serde_json::from_str(&body).expect("issued");
        let invitation_id = issued["invitation_id"].as_str().expect("id").to_owned();
        assert!(issued["expires_at"].is_null(), "pas d'expiration courte");
        let link = issued["link"].as_str().expect("link").to_owned();
        let code = code_from_link(&link);

        let (_, _, body) = demo_links_call(
            &app,
            "GET",
            "/settings/demo-links",
            Some(&session),
            None,
            "",
        )
        .await;
        let list: Value = serde_json::from_str(&body).expect("list");
        assert_eq!(list["durable_links"].as_array().expect("links").len(), 1);
        assert_eq!(list["durable_links"][0]["invitation_id"], invitation_id);
        assert_eq!(list["durable_links"][0]["issued_by_actor"], "alice");
        assert!(
            !body.contains(&code) && !body.contains(&link),
            "liste sans secret"
        );

        // Réutilisable : deux invités, deux sessions read distinctes.
        let mut guests = Vec::new();
        for _ in 0..2 {
            let (status, headers, body) =
                exchange_and_claim(&app, &format!(r#"{{"code":"{code}"}}"#), &[]).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            guests.push(
                cookie_pair(&set_cookies(&headers), DEMO_SESSION_COOKIE).expect("guest cookie"),
            );
        }
        assert_ne!(guests[0], guests[1]);
        for guest in &guests {
            let (status, _, body) =
                request(app.clone(), "GET", "/me", &[("cookie", guest)], "").await;
            assert_eq!(status, StatusCode::OK, "{body}");
            let me: Value = serde_json::from_str(&body).expect("guest me");
            assert_eq!(me["tenant_id"], "tenant-a");
            assert_eq!(me["scopes"], json!(["read"]));
        }
        assert!(
            consumed_at(&test, &invitation_id).await.is_none(),
            "parent jamais consommé"
        );
        let children: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM demo_invitations WHERE parent_invitation_id = $1",
        )
        .bind(&invitation_id)
        .fetch_one(&test.pool)
        .await
        .expect("children");
        assert_eq!(children, 2);
        let last_used: Option<i64> =
            sqlx::query_scalar("SELECT last_used_at FROM demo_invitations WHERE id = $1")
                .bind(&invitation_id)
                .fetch_one(&test.pool)
                .await
                .expect("last used");
        assert!(last_used.is_some());

        // Purge : un parent durable actif ancien survit.
        sqlx::query("UPDATE demo_invitations SET created_at = 1 WHERE id = $1")
            .bind(&invitation_id)
            .execute(&test.pool)
            .await
            .expect("age parent");
        assert!(purge_demo_records_once(&test.state).await);
        let still: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM demo_invitations WHERE id = $1")
            .bind(&invitation_id)
            .fetch_one(&test.pool)
            .await
            .expect("parent still there");
        assert_eq!(still, 1);

        // Retrait de cible : liste vide, émission et révocation refusées.
        sqlx::query("DELETE FROM demo_link_operator_targets WHERE identity_id = 'id-1'")
            .execute(&test.pool)
            .await
            .expect("withdraw target");
        let (_, _, body) = demo_links_call(
            &app,
            "GET",
            "/settings/demo-links",
            Some(&session),
            None,
            "",
        )
        .await;
        let list: Value = serde_json::from_str(&body).expect("list");
        assert_eq!(list["tenant_ids"], json!([]));
        assert_eq!(list["durable_links"], json!([]));
        let revoke_uri = format!("/settings/demo-links/{invitation_id}/revoke");
        let (status, _, _) =
            demo_links_call(&app, "POST", &revoke_uri, Some(&session), Some(&csrf), "{}").await;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "révocation sans cible accordée"
        );
        grant_demo_operator(&test, "id-1", &["tenant-a"]).await;

        // Tenant retiré de OHADA_DEMO_TENANT_IDS : plus émissible,
        // mais le lien durable accordé reste listé et révocable
        // depuis Réglages (sinon réactiver l'env le ressuscite).
        let app_env_removed = demo_links_app_with_tenants(&test, &["tenant-b"]);
        let (status, _, body) = demo_links_call(
            &app_env_removed,
            "GET",
            "/settings/demo-links",
            Some(&session),
            None,
            "",
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let list: Value = serde_json::from_str(&body).expect("list env removed");
        assert_eq!(list["tenant_ids"], json!([]), "plus émissible hors env");
        assert_eq!(
            list["durable_links"].as_array().expect("links").len(),
            1,
            "durable encore listé pour révocation"
        );
        let (status, _, _) = demo_links_call(
            &app_env_removed,
            "POST",
            "/settings/demo-links",
            Some(&session),
            Some(&csrf),
            r#"{"tenant_id":"tenant-a","kind":"durable"}"#,
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "émission hors env refusée");
        let (status, _, _) =
            exchange(&app_env_removed, &format!(r#"{{"code":"{code}"}}"#), &[]).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "échange hors env refusé");

        // Révocation manuelle (env retiré) : futures ouvertures et
        // sessions fermées, réactivation env sans résurrection.
        let (status, _, body) = demo_links_call(
            &app_env_removed,
            "POST",
            &revoke_uri,
            Some(&session),
            Some(&csrf),
            "{}",
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let revoked: Value = serde_json::from_str(&body).expect("revoked");
        assert_eq!(revoked["status"], "revoked");
        assert_eq!(revoked["kind"], "durable");
        let (_, _, body) = demo_links_call(
            &app,
            "GET",
            "/settings/demo-links",
            Some(&session),
            None,
            "",
        )
        .await;
        let list: Value = serde_json::from_str(&body).expect("list");
        assert_eq!(list["durable_links"], json!([]));
        for guest in &guests {
            let (status, _, _) = request(app.clone(), "GET", "/me", &[("cookie", guest)], "").await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "session du lien fermée");
        }
        let (status, _, _) = exchange(&app, &format!(r#"{{"code":"{code}"}}"#), &[]).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "lien révoqué refusé");
        // Répétée : idempotente, un seul audit de révocation.
        let (status, _, body) =
            demo_links_call(&app, "POST", &revoke_uri, Some(&session), Some(&csrf), "{}").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            serde_json::from_str::<Value>(&body).expect("again")["status"],
            "already_revoked"
        );
        let audit: Vec<(String, String)> = sqlx::query_as(
            "SELECT action, detail_json FROM audit_log WHERE entity_id = $1 ORDER BY at, action",
        )
        .bind(&invitation_id)
        .fetch_all(&test.pool)
        .await
        .expect("audit");
        let actions: Vec<&str> = audit.iter().map(|(action, _)| action.as_str()).collect();
        assert!(actions.contains(&"DEMO_ISSUED"), "{actions:?}");
        assert_eq!(
            actions
                .iter()
                .filter(|action| **action == "DEMO_REVOKED")
                .count(),
            1
        );
        for (_, detail) in &audit {
            assert!(
                !detail.contains(&code) && !detail.contains(&link),
                "{detail}"
            );
        }

        // Retrait du droit (désactivé puis supprimé) : effet immédiat.
        sqlx::query("UPDATE demo_link_operators SET disabled_at = 1 WHERE identity_id = 'id-1'")
            .execute(&test.pool)
            .await
            .expect("disable operator");
        let (status, _, _) = demo_links_call(
            &app,
            "GET",
            "/settings/demo-links",
            Some(&session),
            None,
            "",
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        sqlx::query("DELETE FROM demo_link_operators WHERE identity_id = 'id-1'")
            .execute(&test.pool)
            .await
            .expect("delete operator");
        let targets_left: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM demo_link_operator_targets WHERE identity_id = 'id-1'",
        )
        .fetch_one(&test.pool)
        .await
        .expect("targets after delete");
        assert_eq!(targets_left, 0, "cibles supprimées en cascade");
        let (status, _, _) = demo_links_call(
            &app,
            "GET",
            "/settings/demo-links",
            Some(&session),
            None,
            "",
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        // Réaccord du seul droit, sans cible : rien ne ressuscite.
        let now = unix_timestamp().expect("now");
        sqlx::query(
            "INSERT INTO demo_link_operators (identity_id, disabled_at, created_at, updated_at) \
             VALUES ('id-1', NULL, $1, $1)",
        )
        .bind(now)
        .execute(&test.pool)
        .await
        .expect("regrant operator only");
        let (status, _, body) = demo_links_call(
            &app,
            "GET",
            "/settings/demo-links",
            Some(&session),
            None,
            "",
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let list: Value = serde_json::from_str(&body).expect("list regrant");
        assert_eq!(list["tenant_ids"], json!([]), "aucune cible ressuscitée");
        assert_eq!(list["durable_links"], json!([]));

        // Invitation préexistante #164 (sans kind explicite) :
        // révocable par l'opérateur, échange ensuite refusé.
        grant_demo_operator(&test, "id-1", &["tenant-a"]).await;
        let legacy_code = "code-demo-legacy-167-aaaaaaaaaaaaaaaa";
        let legacy_id = issue_demo(&test, "tenant-a", legacy_code, 900, false).await;
        let (status, _, body) = demo_links_call(
            &app,
            "POST",
            &format!("/settings/demo-links/{legacy_id}/revoke"),
            Some(&session),
            Some(&csrf),
            "{}",
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            serde_json::from_str::<Value>(&body).expect("legacy revoked")["kind"],
            "disposable"
        );
        let (status, _, _) = exchange(&app, &format!(r#"{{"code":"{legacy_code}"}}"#), &[]).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        // Purge après rétention : parent révoqué et enfants partent,
        // l'audit reste.
        let old = unix_timestamp().expect("now") - DEMO_RETENTION_SECONDS - 60;
        sqlx::query(
            "UPDATE demo_invitations SET revoked_at = $1 \
             WHERE id = $2 OR parent_invitation_id = $2",
        )
        .bind(old)
        .bind(&invitation_id)
        .execute(&test.pool)
        .await
        .expect("age revoked");
        assert!(purge_demo_records_once(&test.state).await);
        let remaining: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM demo_invitations WHERE id = $1 OR parent_invitation_id = $1",
        )
        .bind(&invitation_id)
        .fetch_one(&test.pool)
        .await
        .expect("remaining");
        assert_eq!(remaining, 0);
        let audit_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM audit_log WHERE entity_id = $1")
                .bind(&invitation_id)
                .fetch_one(&test.pool)
                .await
                .expect("audit remains");
        assert!(audit_count >= 2);
        let _ = std::fs::remove_file(&test.db_path);
    }

    #[tokio::test]
    async fn demo_links_issue_quota_shared_across_instances() {
        let test = test_app("read").await;
        let app = demo_links_app(&test);
        let app2 = demo_links_app(&test);
        let (session, csrf) = operator_session(&app).await;
        grant_demo_operator(&test, "id-1", &["tenant-a"]).await;
        for index in 0..DEMO_LINK_ISSUE_LIMIT {
            let instance = if index % 2 == 0 { &app } else { &app2 };
            let (status, _, body) = demo_links_call(
                instance,
                "POST",
                "/settings/demo-links",
                Some(&session),
                Some(&csrf),
                r#"{"tenant_id":"tenant-a","kind":"disposable"}"#,
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "{index}: {body}");
        }
        let (status, _, _) = demo_links_call(
            &app2,
            "POST",
            "/settings/demo-links",
            Some(&session),
            Some(&csrf),
            r#"{"tenant_id":"tenant-a","kind":"durable"}"#,
        )
        .await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "quota partagé");
        assert_eq!(invitation_count(&test).await, DEMO_LINK_ISSUE_LIMIT);
        let _ = std::fs::remove_file(&test.db_path);
    }

    #[tokio::test]
    async fn demo_links_durable_exchange_quota_bounds_leaked_link() {
        let test = test_app("read").await;
        let app = demo_links_app(&test);
        let app2 = demo_links_app(&test);
        let (session, csrf) = operator_session(&app).await;
        grant_demo_operator(&test, "id-1", &["tenant-a"]).await;
        let (status, _, body) = demo_links_call(
            &app,
            "POST",
            "/settings/demo-links",
            Some(&session),
            Some(&csrf),
            r#"{"tenant_id":"tenant-a","kind":"durable"}"#,
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let issued: Value = serde_json::from_str(&body).expect("issued");
        let invitation_id = issued["invitation_id"].as_str().expect("id").to_owned();
        let code = code_from_link(issued["link"].as_str().expect("link"));
        let exchange_body = format!(r#"{{"code":"{code}"}}"#);
        // 60 échanges réussis par heure et par lien, instances
        // confondues ; le 61e est refusé sans enfant/session/audit.
        for index in 0..60 {
            let instance = if index % 2 == 0 { &app } else { &app2 };
            let (status, _, body) = exchange(instance, &exchange_body, &[]).await;
            assert_eq!(status, StatusCode::OK, "{index}: {body}");
        }
        let counts = |pool: sqlx::AnyPool, invitation_id: String| async move {
            let children: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM demo_invitations WHERE parent_invitation_id = $1",
            )
            .bind(&invitation_id)
            .fetch_one(&pool)
            .await
            .expect("children");
            let sessions: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM browser_sessions s \
                 JOIN demo_invitations d ON d.identity_id = s.identity_id \
                 WHERE d.parent_invitation_id = $1",
            )
            .bind(&invitation_id)
            .fetch_one(&pool)
            .await
            .expect("sessions");
            let audits: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM audit_log \
                 WHERE entity_id = $1 AND action = 'DEMO_EXCHANGE'",
            )
            .bind(&invitation_id)
            .fetch_one(&pool)
            .await
            .expect("audits");
            (children, sessions, audits)
        };
        assert_eq!(
            counts(test.pool.clone(), invitation_id.clone()).await,
            (60, 60, 60)
        );
        let (status, _, _) = exchange(&app2, &exchange_body, &[]).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "quota durable");
        assert_eq!(
            counts(test.pool.clone(), invitation_id.clone()).await,
            (60, 60, 60),
            "refus sans écriture persistée"
        );
        // Un autre lien durable n'est pas bloqué par ce compteur.
        let (status, _, body) = demo_links_call(
            &app,
            "POST",
            "/settings/demo-links",
            Some(&session),
            Some(&csrf),
            r#"{"tenant_id":"tenant-a","kind":"durable"}"#,
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let other: Value = serde_json::from_str(&body).expect("other issued");
        let other_code = code_from_link(other["link"].as_str().expect("link"));
        let (status, _, body) = exchange(&app, &format!(r#"{{"code":"{other_code}"}}"#), &[]).await;
        assert_eq!(status, StatusCode::OK, "autre lien libre: {body}");
        let _ = std::fs::remove_file(&test.db_path);
    }

    #[test]
    fn cookie_parsing_is_exact() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            HeaderValue::from_static("autre=1; __Host-ohada_session=abc; x=2"),
        );
        assert_eq!(
            cookie_value(&headers, SESSION_COOKIE).as_deref(),
            Some("abc")
        );
        assert_eq!(cookie_value(&headers, TRANSACTION_COOKIE), None);
        let _unused: HashMap<String, String> = HashMap::new();
    }
}
