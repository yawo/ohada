use anyhow::{bail, Context, Result};
use axum::{
    body::Body,
    extract::Request,
    extract::{Path, Query, State},
    http::{header, HeaderMap, HeaderValue, Method, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use core_accounting::tax::{TaxError, TaxRuleBook};
use core_accounting::{
    generate_entry, seed_default_journals, AccountCode, AccountSystem, ConfidenceBp, CountryCode,
    EntryGenerationError, EntryIdGenerator, EntryKind, EntryPolicyContext, EntryStatus,
    ExemptionEvidence, FinancialAccountKind, JournalEntryDraft, JournalKind, JournalLine,
    JournalRoute, JsonAccountCatalog, LineRole, NormalBalance, Side, TenantHitlSettings, Xof,
};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::Sha256;
use sqlx::{any::AnyPoolOptions, Any, AnyPool, Row, Transaction};
use std::{
    borrow::Cow,
    collections::HashMap,
    net::SocketAddr,
    path::PathBuf,
    sync::Arc,
    time::{Duration, SystemTime},
};
use tokio::sync::broadcast;
use tower::ServiceExt;
use tower_http::{
    cors::{AllowOrigin, CorsLayer},
    services::{ServeDir, ServeFile},
};
use uuid::Uuid;

pub(crate) mod auth;
pub(crate) mod files_settings;
pub mod ingestion;
pub mod migrations;
pub(crate) mod reconciliation;
mod suggestions;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
pub mod wave_sync;
pub mod whatsapp_intake;
pub mod whatsapp_meta;
pub use suggestions::build_vertex_catalog_snapshot;

pub use auth::{
    parse_demo_auth_config, parse_google_auth_config, purge_demo_records_once, DemoAuthConfig,
    GoogleAuthConfig,
};
pub use migrations::run_migrations;
pub use whatsapp_intake::{parse_whatsapp_intake_config, WhatsAppIntakeConfig};
pub use whatsapp_meta::{
    ensure_whatsapp_meta_tenant, parse_whatsapp_meta_config, WhatsAppMetaConfig,
};

#[derive(Clone)]
pub struct AppState {
    pool: AnyPool,
    token_hash_key: Arc<Vec<u8>>,
    pending_hitl: broadcast::Sender<PendingHitlNotification>,
    /// Document ingestion stack (`POST /documents`); `None` disables the
    /// endpoint with 503 (e.g. provider keys missing at startup).
    ingestion: Option<Arc<ingestion::Ingestion>>,
    /// Document storage directory (`STORAGE_DIR`); `None` means the file
    /// endpoint falls back to the ingestion stack's directory, then 503.
    storage_dir: Option<PathBuf>,
    /// Origines du frontend autorisees en CORS (`CORS_ALLOWED_ORIGINS`,
    /// separees par des virgules) ; vide = aucune requete cross-origin
    /// n'est autorisee (defaut : le navigateur bloque tout appel depuis
    /// une autre origine).
    cors_origins: Vec<String>,
    /// Frontend build (`FRONTEND_DIST_DIR`) servi par le meme service :
    /// meme origine que l'API, aucun CORS. `None` = API seule.
    frontend_dist: Option<PathBuf>,
    /// Registre de packs pays injecté (tests) ; `None` = packs
    /// embarqués courants (`ci-2026-v2-1` reviewed /
    /// `tg-2026-v2-1` / `sn-2026-v1-2` published, mappings TVA
    /// réels) plus `ci-2026-v1`, `ci-2026-v2`, `tg-2026-v2`,
    /// `tg-2026-v1`, `sn-2026-v1` et `sn-2026-v1-1` en relecture
    /// seule.
    /// Le binaire de production ne l'injecte jamais.
    country_pack_resolver: Option<Arc<core_accounting::country_pack::CountryPackResolver>>,
    /// #112 : flag Sénégal, désactivé par défaut. SN accepté
    /// seulement flag ouvert ET pack affecté effectivement
    /// published (`sn-2026-v1-2`) ; aucun repli CI/TG.
    sn_enabled: bool,
    /// Synchronisation Wave (#174), fermée par défaut : flag, clé
    /// d'environnement et URL de base portés par l'état, jamais en
    /// base ni dans une réponse.
    wave: WaveConfig,
    /// #176 : canal WhatsApp (intake normalisée), fermé par
    /// défaut ; secret d'environnement uniquement, jamais exposé.
    whatsapp_intake: WhatsAppIntakeConfig,
    /// #179 : connecteur Meta Cloud API, fermé par défaut ;
    /// secrets d'environnement uniquement, jamais exposés. La
    /// source média est derrière un trait (fausse en tests,
    /// aucun appel Meta en CI).
    whatsapp_meta: WhatsAppMetaConfig,
    whatsapp_meta_source: Arc<dyn whatsapp_meta::WhatsAppMediaSource>,
    /// Connexion Google / sessions navigateur (#163), désactivée par
    /// défaut : le cookie de session n'authentifie alors pas.
    browser_auth: auth::BrowserAuth,
}

/// Parse strict du flag SN (#112) : absent/`false`/`0` = fermé,
/// `true`/`1` = ouvert, toute autre valeur présente bloque.
pub fn parse_sn_enabled(value: Option<&str>) -> Result<bool> {
    match value {
        None | Some("false") | Some("0") => Ok(false),
        Some("true") | Some("1") => Ok(true),
        Some(other) => bail!("OHADA_SN_ENABLED invalid value: {other}"),
    }
}

/// Configuration Wave (#174) portée par `AppState` : flag fermé par
/// défaut, clé API d'environnement (`OHADA_WAVE_API_KEY`, secret —
/// jamais en base, dans le dépôt, une réponse, un journal ou une
/// erreur ; `Debug` expurgé) et URL de base
/// (`OHADA_WAVE_BASE_URL`). Aucun hôte par défaut n'est inventé :
/// `docs/wave-sync.md` ne documente que le contrat
/// `GET /v1/transactions`, l'hôte réel attend le go/no-go ; sans URL
/// explicite, la route répond `WAVE_SYNC_NOT_CONFIGURED`.
#[derive(Clone)]
pub struct WaveConfig {
    enabled: bool,
    api_key: Option<Arc<str>>,
    base_url: Option<String>,
}

impl std::fmt::Debug for WaveConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("WaveConfig")
            .field("enabled", &self.enabled)
            .field("api_key", &self.api_key.as_ref().map(|_| "<redacted>"))
            .field("base_url", &self.base_url)
            .finish()
    }
}

impl WaveConfig {
    pub fn disabled() -> Self {
        Self {
            enabled: false,
            api_key: None,
            base_url: None,
        }
    }

    /// Configuration explicite (tests, démarrage) : clé et URL
    /// vides valent absentes.
    pub fn new(enabled: bool, api_key: Option<&str>, base_url: Option<&str>) -> Self {
        Self {
            enabled,
            api_key: api_key
                .map(str::trim)
                .filter(|key| !key.is_empty())
                .map(Arc::from),
            base_url: base_url
                .map(|url| url.trim().trim_end_matches('/').to_owned())
                .filter(|url| !url.is_empty()),
        }
    }

    pub(crate) fn api_key(&self) -> Option<&str> {
        self.api_key.as_deref()
    }

    pub(crate) fn base_url(&self) -> Option<&str> {
        self.base_url.as_deref()
    }

    /// Flag ouvert ET clé ET URL présents : la route peut appeler.
    pub fn is_configured(&self) -> bool {
        self.enabled && self.api_key.is_some() && self.base_url.is_some()
    }
}

/// Parse strict du flag Wave (#174), comme `OHADA_SN_ENABLED` :
/// absent/`false`/`0` = fermé, `true`/`1` = ouvert, toute autre
/// valeur présente bloque le démarrage avant toute opération DB.
/// Flag fermé, clé et URL sont ignorées (rollback par flag). Flag
/// ouvert, une URL présente mais invalide bloque aussi ; clé ou URL
/// absente ne bloque pas le démarrage : la route répond 503
/// `WAVE_SYNC_NOT_CONFIGURED` et l'écran l'explique.
pub fn parse_wave_config(get: impl Fn(&str) -> Option<String>) -> Result<WaveConfig> {
    let enabled = match get("OHADA_WAVE_ENABLED").as_deref() {
        None | Some("false") | Some("0") => false,
        Some("true") | Some("1") => true,
        Some(other) => bail!("OHADA_WAVE_ENABLED invalid value: {other}"),
    };
    if !enabled {
        return Ok(WaveConfig::disabled());
    }
    let base_url = get("OHADA_WAVE_BASE_URL");
    if let Some(url) = base_url
        .as_deref()
        .map(str::trim)
        .filter(|url| !url.is_empty())
    {
        validate_wave_base_url(url)?;
    }
    Ok(WaveConfig::new(
        true,
        get("OHADA_WAVE_API_KEY").as_deref(),
        base_url.as_deref(),
    ))
}

/// URL de base Wave : `http(s)://hôte[:port][/préfixe]`, sans
/// identifiants, requête ni fragment — la clé ne voyage que dans
/// l'en-tête Bearer, jamais dans une URL journalisable.
fn validate_wave_base_url(url: &str) -> Result<()> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .ok_or_else(|| {
            anyhow::anyhow!("OHADA_WAVE_BASE_URL must start with http:// or https://")
        })?;
    let host = rest.split('/').next().unwrap_or_default();
    if host.is_empty()
        || host.contains('@')
        || url.contains('?')
        || url.contains('#')
        || url.chars().any(char::is_whitespace)
    {
        bail!("OHADA_WAVE_BASE_URL invalid value");
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum AuthKind {
    Bearer,
    BrowserSession,
    /// Session démo à usage unique (#164) : lecture seule, tenant
    /// fictif, téléchargements refusés.
    DemoSession,
}

#[derive(Clone)]
struct TenantPrincipal {
    tenant_id: String,
    actor_id: String,
    token_id: String,
    scopes: Vec<ApiScope>,
    auth_kind: AuthKind,
    /// Identité navigateur (#167) : `Some` en session navigateur
    /// (Google ou démo), `None` en Bearer. Jamais exposée par
    /// `/me` ; sert au droit dédié d'émission de liens de démo.
    identity_id: Option<String>,
    /// Jeton CSRF propre à la session navigateur, exposé par `/me`
    /// uniquement ; `None` en mode Bearer.
    csrf_token: Option<String>,
    session_expires_at: Option<i64>,
}

pub struct TenantCredential {
    pub tenant_id: String,
    pub actor_id: String,
    pub token: String,
    pub scopes: Vec<ApiScope>,
    /// Pays du tenant si le bootstrap doit le creer (suffixe `@CI`/`@TG`
    /// dans `API_TENANT_TOKENS`). `None` = defaut `TG` a la creation ;
    /// sans effet si le tenant existe deja.
    pub country_code: Option<CountryCode>,
}

fn country_code_str(country: CountryCode) -> &'static str {
    match country {
        CountryCode::Ci => "CI",
        CountryCode::Tg => "TG",
        CountryCode::Sn => "SN",
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ApiScope {
    Read,
    Hitl,
    /// Modification des réglages du tenant, isolée de l'administration
    /// des jetons/tenants (#163) : attribuable explicitement à une
    /// identité navigateur, jamais implicite.
    Settings,
    Admin,
}

impl ApiScope {
    fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Hitl => "hitl",
            Self::Settings => "settings",
            Self::Admin => "admin",
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct PendingHitlNotification {
    pub tenant_id: String,
    pub task_id: String,
}

impl AppState {
    pub fn new(pool: AnyPool, token_hash_key: Vec<u8>) -> Result<Self> {
        if token_hash_key.len() < 32 {
            bail!("API_TOKEN_HASH_KEY must be at least 32 bytes");
        }
        let (pending_hitl, _) = broadcast::channel(256);
        Ok(Self {
            pool,
            token_hash_key: Arc::new(token_hash_key),
            pending_hitl,
            ingestion: None,
            storage_dir: None,
            cors_origins: Vec::new(),
            frontend_dist: None,
            country_pack_resolver: None,
            sn_enabled: false,
            wave: WaveConfig::disabled(),
            whatsapp_intake: WhatsAppIntakeConfig::disabled(),
            whatsapp_meta: WhatsAppMetaConfig::disabled(),
            whatsapp_meta_source: Arc::new(whatsapp_meta::MetaMediaSource::new()),
            browser_auth: auth::BrowserAuth::disabled(),
        })
    }

    /// Attach the document storage directory (`STORAGE_DIR`). It is set
    /// even when provider keys are missing, so the file endpoint keeps
    /// working while `POST /documents` answers 503.
    pub fn with_storage_dir(mut self, storage_dir: PathBuf) -> Self {
        self.storage_dir = Some(storage_dir);
        self
    }

    /// Origines du frontend autorisees en CORS, deja validees par
    /// [`parse_cors_origins`]. Vide = aucune requete cross-origin.
    pub fn with_cors_origins(mut self, cors_origins: Vec<String>) -> Self {
        self.cors_origins = cors_origins;
        self
    }

    /// Sert le build frontend (`dist/`) en fallback du routeur API.
    pub fn with_frontend_dist(mut self, frontend_dist: PathBuf) -> Self {
        self.frontend_dist = Some(frontend_dist);
        self
    }

    /// Injecte un registre de packs pays à la place des packs
    /// embarqués. Réservé aux tests : `main` ne l'appelle pas, le
    /// flux courant reste sur les packs embarqués courants.
    pub fn with_country_pack_resolver(
        mut self,
        resolver: core_accounting::country_pack::CountryPackResolver,
    ) -> Self {
        self.country_pack_resolver = Some(Arc::new(resolver));
        self
    }

    pub fn with_sn_enabled(mut self, enabled: bool) -> Self {
        self.sn_enabled = enabled;
        self
    }

    pub fn with_wave_config(mut self, wave: WaveConfig) -> Self {
        self.wave = wave;
        self
    }

    pub(crate) fn wave_config(&self) -> &WaveConfig {
        &self.wave
    }

    /// Configure le canal WhatsApp (#176) depuis
    /// `parse_whatsapp_intake_config` ; défaut fermé.
    pub fn with_whatsapp_intake(mut self, config: WhatsAppIntakeConfig) -> Self {
        self.whatsapp_intake = config;
        self
    }

    /// Configure le connecteur Meta (#179) depuis
    /// `parse_whatsapp_meta_config` ; défaut fermé.
    pub fn with_whatsapp_meta(mut self, config: WhatsAppMetaConfig) -> Self {
        self.whatsapp_meta = config;
        self
    }

    /// Injecte une source média factice (#179, tests) ; le binaire
    /// de production garde `MetaMediaSource` (Graph API).
    pub fn with_whatsapp_meta_source(
        mut self,
        source: Arc<dyn whatsapp_meta::WhatsAppMediaSource>,
    ) -> Self {
        self.whatsapp_meta_source = source;
        self
    }

    /// Active la connexion Google (#163) si une configuration est
    /// fournie (`parse_google_auth_config`) ; `None` = désactivée,
    /// sessions navigateur refusées, Bearer inchangé.
    pub fn with_google_auth(mut self, config: Option<GoogleAuthConfig>) -> Result<Self> {
        let demo = self.browser_auth.demo_config().cloned();
        self.browser_auth = match config {
            Some(config) => auth::BrowserAuth::google(config)?,
            None => auth::BrowserAuth::disabled(),
        }
        .with_demo(demo)?;
        Ok(self)
    }

    /// Active le lien de démo à usage unique (#164) si une
    /// configuration est fournie (`parse_demo_auth_config`) ;
    /// `None` = désactivé, échange arrêté et sessions démo
    /// refusées, Google et Bearer inchangés.
    pub fn with_demo_auth(mut self, config: Option<DemoAuthConfig>) -> Result<Self> {
        self.browser_auth = self.browser_auth.with_demo(config)?;
        Ok(self)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn with_browser_auth(mut self, browser_auth: auth::BrowserAuth) -> Self {
        self.browser_auth = browser_auth;
        self
    }

    /// Garde d'affectation pays/pack à la création d'un tenant
    /// (#112) : décision sur le résultat réel du résolveur (injecté
    /// en test, embarqué en production) et le statut du pack
    /// résolu, jamais sur une condition codée en dur. Fermé par
    /// défaut pour SN : flag fermé, pack absent du résolveur ou
    /// pack non publié refusent, sans repli sur un autre pays.
    /// CI/TG inchangés : leur pack explicite courant résolu est
    /// affectable (CI 2.1.0 reviewed reste créable, pas published).
    fn ensure_tenant_country_assignable(
        &self,
        country: CountryCode,
        requested_pack_id: Option<&str>,
    ) -> std::result::Result<String, String> {
        use core_accounting::country_pack::{CountryPackResolver, CountryPackStatus};
        let embedded;
        let resolver = match &self.country_pack_resolver {
            Some(injected) => injected.as_ref(),
            None => {
                embedded = CountryPackResolver::embedded()
                    .map_err(|error| format!("country pack registry unavailable: {error}"))?;
                embedded
            }
        };
        let assigned_pack_id = CountryPackResolver::explicit_pack_id(country);
        if let Some(requested) = requested_pack_id {
            if requested != assigned_pack_id {
                // Distinguer, via le résolveur réel, pack absent et
                // pack présent mais non affectable à ce pays.
                return Err(match resolver.resolve_named(country, requested) {
                    Err(_) => format!(
                        "country pack {requested} absent/not published for {}",
                        country_code_str(country)
                    ),
                    Ok(pack) => format!(
                        "country pack {requested} not assignable for {}: status {:?}, assigned pack is {assigned_pack_id}",
                        country_code_str(country),
                        pack.manifest().status
                    ),
                });
            }
        }
        // CI/TG inchangés : sans pack demandé, l'affectation
        // explicite courante s'applique telle quelle (un résolveur
        // fixture injecté pour un autre pays ne les bloque pas).
        if country != CountryCode::Sn && requested_pack_id.is_none() {
            return Ok(assigned_pack_id.to_owned());
        }
        if country == CountryCode::Sn && !self.sn_enabled {
            return Err(
                "SN tenant creation refused: SN disabled by feature flag OHADA_SN_ENABLED"
                    .to_owned(),
            );
        }
        let pack = resolver.explicit_pack(country).map_err(|_| {
            format!(
                "{} tenant creation refused: country pack {assigned_pack_id} absent/not published, no fallback to another country",
                country_code_str(country)
            )
        })?;
        if country == CountryCode::Sn && pack.manifest().status != CountryPackStatus::Published {
            return Err(format!(
                "SN tenant creation refused: {} is not published (status {:?})",
                pack.manifest().pack_id,
                pack.manifest().status
            ));
        }
        Ok(pack.manifest().pack_id.clone())
    }

    pub(crate) fn storage_dir(&self) -> Option<PathBuf> {
        self.storage_dir.clone()
    }

    /// Attach the document ingestion stack built by
    /// [`ingestion::Ingestion::from_env`].
    pub fn with_ingestion(mut self, ingestion: ingestion::Ingestion) -> Self {
        self.ingestion = Some(Arc::new(ingestion));
        self
    }

    pub(crate) fn ingestion(&self) -> Option<Arc<ingestion::Ingestion>> {
        self.ingestion.clone()
    }

    pub(crate) fn country_pack_resolver(
        &self,
    ) -> Option<&Arc<core_accounting::country_pack::CountryPackResolver>> {
        self.country_pack_resolver.as_ref()
    }

    /// Provisionne les premiers jetons (`API_TENANT_TOKENS`), uniquement
    /// pour les tenants sans historique de jetons. Si le tenant n'existe
    /// pas encore (premier demarrage : `POST /tenants` exige un admin,
    /// l'admin exige un jeton, le jeton exige un tenant via la FK
    /// `api_tokens.tenant_id`), sa ligne est creee dans la meme
    /// transaction : `name` = id, pays = suffixe `@CI`/`@TG` ou defaut
    /// `TG`, aucun journal seede. Ce tenant bootstrap est un porteur
    /// d'admin jetable, pas un tenant fiscal : creer le vrai tenant via
    /// `POST /tenants` (pays explicite, journaux seedes), retirer
    /// `API_TENANT_TOKENS`, puis supprimer jeton et tenant bootstrap.
    /// Un tenant existant n'est jamais modifie (`ON CONFLICT DO NOTHING`).
    pub async fn bootstrap_tokens(&self, credentials: Vec<TenantCredential>) -> Result<()> {
        if credentials.is_empty() {
            bail!("at least one tenant credential is required");
        }
        let mut hashes = HashMap::new();
        let mut seed_tenant = HashMap::new();
        let mut tenant_country: HashMap<String, Option<CountryCode>> = HashMap::new();
        let mut tx = self.pool.begin().await?;
        for credential in &credentials {
            if credential.tenant_id.trim().is_empty()
                || credential.actor_id.trim().is_empty()
                || credential.token.trim().is_empty()
                || credential.scopes.is_empty()
            {
                bail!("tenant credentials must not contain empty fields");
            }
            let token_hash = hash_token(&self.token_hash_key, &credential.token)?;
            if hashes.insert(token_hash.clone(), ()).is_some() {
                bail!("tenant credentials must use unique tokens");
            }
            match tenant_country.get(&credential.tenant_id) {
                Some(existing)
                    if existing.is_some()
                        && credential.country_code.is_some()
                        && *existing != credential.country_code =>
                {
                    bail!("conflicting country codes for bootstrap tenant");
                }
                Some(existing) if existing.is_none() && credential.country_code.is_some() => {
                    tenant_country.insert(credential.tenant_id.clone(), credential.country_code);
                }
                Some(_) => {}
                None => {
                    tenant_country.insert(credential.tenant_id.clone(), credential.country_code);
                }
            }
            if !seed_tenant.contains_key(&credential.tenant_id) {
                let existing: i64 =
                    sqlx::query_scalar("SELECT COUNT(*) FROM api_tokens WHERE tenant_id = $1")
                        .bind(&credential.tenant_id)
                        .fetch_one(&mut *tx)
                        .await?;
                seed_tenant.insert(credential.tenant_id.clone(), existing == 0);
            }
        }
        // Ligne tenant avant tout INSERT api_tokens (FK tenant_id), une
        // seule fois par tenant a seeder, meme transaction.
        for (tenant_id, seed) in &seed_tenant {
            if !seed {
                continue;
            }
            let country = tenant_country
                .get(tenant_id)
                .copied()
                .flatten()
                .unwrap_or(CountryCode::Tg);
            // Garde résolveur/statut (#112) : SN flag fermé, pack
            // absent ou non publié refuse le bootstrap, aucun
            // tenant créé, aucun repli autre pays.
            let assigned_pack_id = self
                .ensure_tenant_country_assignable(country, None)
                .map_err(anyhow::Error::msg)?;
            sqlx::query(
                "INSERT INTO tenants (id, name, country_code, created_at, \
                 country_pack_id, country_pack_effective_from, \
                 expert_confirmation_status) \
                 VALUES ($1, $1, $2, CAST(CURRENT_TIMESTAMP AS TEXT), $3, \
                 '2026-01-01', $4) \
                 ON CONFLICT (id) DO NOTHING",
            )
            .bind(tenant_id)
            .bind(country_code_str(country))
            .bind(&assigned_pack_id)
            .bind(if country == CountryCode::Tg {
                "CONFIRMED"
            } else {
                "PENDING"
            })
            .execute(&mut *tx)
            .await?;
        }
        for credential in credentials {
            if !seed_tenant
                .get(&credential.tenant_id)
                .copied()
                .unwrap_or(false)
            {
                continue;
            }
            let token_hash = hash_token(&self.token_hash_key, &credential.token)?;
            let scopes = encode_scopes(&credential.scopes);
            sqlx::query(
                "INSERT INTO api_tokens (id, tenant_id, actor, token_hash, scopes, created_at) \
                 VALUES ($1, $2, $3, $4, $5, CAST(CURRENT_TIMESTAMP AS TEXT)) \
                 ON CONFLICT (token_hash) DO NOTHING",
            )
            .bind(Uuid::new_v4().to_string())
            .bind(credential.tenant_id)
            .bind(credential.actor_id)
            .bind(token_hash)
            .bind(scopes)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub fn subscribe_pending_hitl(&self) -> broadcast::Receiver<PendingHitlNotification> {
        self.pending_hitl.subscribe()
    }

    pub fn notify_pending_hitl(&self, tenant_id: impl Into<String>, task_id: impl Into<String>) {
        let _ = self.pending_hitl.send(PendingHitlNotification {
            tenant_id: tenant_id.into(),
            task_id: task_id.into(),
        });
    }
}

pub fn parse_tenant_credentials(value: &str) -> Result<Vec<TenantCredential>> {
    let mut credentials = Vec::new();
    for record in value.split(';').filter(|record| !record.trim().is_empty()) {
        let fields = record.splitn(4, ':').collect::<Vec<_>>();
        // Suffixe pays optionnel : `tenant-id@CI` / `tenant-id@TG`, utilise
        // seulement si le bootstrap doit creer le tenant. Tout autre `@`
        // fait partie de l'identifiant (compatibilite).
        let raw_tenant_id = fields.first().copied().unwrap_or_default();
        let (tenant_id, country_code) = match raw_tenant_id.rsplit_once('@') {
            Some((id, "CI")) if !id.is_empty() => (id, Some(CountryCode::Ci)),
            Some((id, "TG")) if !id.is_empty() => (id, Some(CountryCode::Tg)),
            Some((id, "SN")) if !id.is_empty() => (id, Some(CountryCode::Sn)),
            _ => (raw_tenant_id, None),
        };
        let actor_id = fields.get(1).copied().unwrap_or_default();
        let (scopes, token) = if fields.len() == 4 {
            let scopes = parse_scopes(fields[2])
                .ok_or_else(|| anyhow::anyhow!("API_TENANT_TOKENS contains an unknown scope"))?;
            (scopes, fields[3].to_owned())
        } else {
            (
                vec![ApiScope::Read],
                fields.get(2).copied().unwrap_or_default().to_owned(),
            )
        };
        if tenant_id.is_empty() || actor_id.is_empty() || token.is_empty() {
            bail!("API_TENANT_TOKENS entries must use tenant_id:actor_id:[scopes:]token");
        }
        credentials.push(TenantCredential {
            tenant_id: tenant_id.to_owned(),
            actor_id: actor_id.to_owned(),
            token,
            scopes,
            country_code,
        });
    }
    if credentials.is_empty() {
        bail!("API_TENANT_TOKENS must contain at least one credential");
    }
    Ok(credentials)
}

fn parse_scopes(value: &str) -> Option<Vec<ApiScope>> {
    let scopes = value
        .split(',')
        .map(|scope| match scope {
            "read" => Some(ApiScope::Read),
            "hitl" => Some(ApiScope::Hitl),
            "settings" => Some(ApiScope::Settings),
            "admin" => Some(ApiScope::Admin),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()?;
    if scopes.is_empty() {
        return None;
    }
    Some(scopes)
}

fn encode_scopes(scopes: &[ApiScope]) -> String {
    scopes
        .iter()
        .map(|scope| scope.as_str())
        .collect::<Vec<_>>()
        .join(",")
}

fn decode_scopes(scopes: &str) -> Option<Vec<ApiScope>> {
    parse_scopes(scopes)
}

fn hash_token(key: &[u8], token: &str) -> Result<String> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key)
        .map_err(|_| anyhow::anyhow!("invalid API_TOKEN_HASH_KEY"))?;
    mac.update(token.as_bytes());
    Ok(format!("{:x}", mac.finalize().into_bytes()))
}

const AUTH_FAILURE_LIMIT: u32 = 5;
const AUTH_FAILURE_WINDOW_SECONDS: i64 = 300;
const AUTH_LOCK_DURATION_SECONDS: i64 = 300;
const RATE_LIMIT_REQUESTS: i64 = 60;
const RATE_LIMIT_WINDOW_SECONDS: i64 = 60;

/// Seuil HITL par defaut (XOF) applique a la creation d'un tenant, sauf
/// valeur fournie dans la requete. Meme defaut que la colonne
/// `tenants.hitl_amount_threshold_xof` (migration 0001) et que la regle
/// `AMOUNT_OVER_THRESHOLD` de `specs/hitl_policies.yaml` (defaut provisoire
/// a valider avec un cabinet pilote) ; `0` desactive le seuil.
const DEFAULT_HITL_AMOUNT_THRESHOLD_XOF: i64 = 1_000_000;

/// Operateurs Mobile Money acceptes (`financial_accounts.mm_operator`,
/// migration 0003).
const MM_OPERATORS: &[&str] = &[
    "WAVE",
    "ORANGE_MONEY",
    "MTN_MOMO",
    "MIXX_BY_YAS",
    "FLOOZ",
    "MOOV_MONEY",
    "OTHER",
];

fn unix_timestamp() -> Result<i64, ApiError> {
    let seconds = SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| ApiError::internal())?
        .as_secs();
    i64::try_from(seconds).map_err(|_| ApiError::internal())
}

/// Quota applicatif partagé Bearer/session navigateur (#163) :
/// même fenêtre, même limite, journalisation sans secret.
pub(crate) async fn enforce_rate_limit(
    state: &AppState,
    credential_hash: &str,
    tenant_id: &str,
    actor_id: &str,
) -> Result<(), ApiError> {
    let now = unix_timestamp()?;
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
    .bind(credential_hash)
    .bind(now)
    .bind(RATE_LIMIT_WINDOW_SECONDS)
    .fetch_one(&state.pool)
    .await?;
    audit_auth_event(
        &state.pool,
        Some(tenant_id),
        actor_id,
        "AUTH_SUCCESS",
        credential_hash,
        "authenticated",
    )
    .await?;
    if request_count > RATE_LIMIT_REQUESTS {
        audit_auth_event(
            &state.pool,
            Some(tenant_id),
            actor_id,
            "AUTH_RATE_LIMITED",
            credential_hash,
            "request_limit_exceeded",
        )
        .await?;
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "rate limit exceeded",
        ));
    }
    Ok(())
}

async fn authenticate(
    headers: &HeaderMap,
    state: &AppState,
    required_scope: ApiScope,
) -> Result<TenantPrincipal, ApiError> {
    // Modes mutuellement exclusifs (#163) : sans en-tête
    // Authorization, seule la session navigateur peut authentifier ;
    // avec un en-tête Authorization (même invalide), seul le Bearer
    // décide, le cookie n'est jamais un repli.
    if headers.get(header::AUTHORIZATION).is_none() {
        if let Some(principal) =
            auth::authenticate_browser_session(headers, state, required_scope).await?
        {
            return Ok(principal);
        }
        return Err(ApiError::new(StatusCode::UNAUTHORIZED, "unauthorized"));
    }
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .unwrap_or_default();
    let token_hash = hash_token(&state.token_hash_key, token).map_err(|_| ApiError::internal())?;
    let now = unix_timestamp()?;
    let locked_until: Option<i64> =
        sqlx::query_scalar("SELECT locked_until FROM api_auth_state WHERE token_hash = $1")
            .bind(&token_hash)
            .fetch_optional(&state.pool)
            .await?
            .flatten();
    if locked_until.is_some_and(|until| until > now) {
        audit_auth_event(
            &state.pool,
            None,
            "anonymous",
            "AUTH_FAILURE",
            &token_hash,
            "locked",
        )
        .await?;
        return Err(ApiError::new(
            StatusCode::LOCKED,
            "authentication temporarily locked",
        ));
    }

    let row = if token.is_empty() {
        None
    } else {
        sqlx::query(
            "SELECT id, tenant_id, actor, scopes FROM api_tokens \
             WHERE token_hash = $1 AND revoked_at IS NULL",
        )
        .bind(&token_hash)
        .fetch_optional(&state.pool)
        .await?
    };
    let Some(row) = row else {
        let locked_until: Option<i64> = sqlx::query_scalar(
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
               updated_at = $2 \
             RETURNING locked_until",
        )
        .bind(&token_hash)
        .bind(now)
        .bind(AUTH_FAILURE_WINDOW_SECONDS)
        .bind(i64::from(AUTH_FAILURE_LIMIT))
        .bind(AUTH_LOCK_DURATION_SECONDS)
        .fetch_one(&state.pool)
        .await?;
        audit_auth_event(
            &state.pool,
            None,
            "anonymous",
            "AUTH_FAILURE",
            &token_hash,
            "invalid_token",
        )
        .await?;
        if locked_until.is_some_and(|until| until > now) {
            audit_auth_event(
                &state.pool,
                None,
                "anonymous",
                "AUTH_LOCKOUT",
                &token_hash,
                "repeated_authentication_failures",
            )
            .await?;
            return Err(ApiError::new(
                StatusCode::LOCKED,
                "authentication temporarily locked",
            ));
        }
        return Err(ApiError::new(StatusCode::UNAUTHORIZED, "unauthorized"));
    };

    let tenant_id: String = row.try_get("tenant_id")?;
    let actor_id: String = row.try_get("actor")?;
    let token_id: String = row.try_get("id")?;
    let scope_value: String = row.try_get("scopes")?;
    let scopes = decode_scopes(&scope_value).ok_or_else(ApiError::internal)?;
    enforce_rate_limit(state, &token_hash, &tenant_id, &actor_id).await?;
    if !scopes.contains(&ApiScope::Admin) && !scopes.contains(&required_scope) {
        audit_auth_event(
            &state.pool,
            Some(&tenant_id),
            &actor_id,
            "AUTH_SCOPE_DENIED",
            &token_hash,
            required_scope.as_str(),
        )
        .await?;
        return Err(ApiError::new(StatusCode::FORBIDDEN, "insufficient scope"));
    }
    Ok(TenantPrincipal {
        tenant_id,
        actor_id,
        token_id,
        scopes,
        auth_kind: AuthKind::Bearer,
        identity_id: None,
        csrf_token: None,
        session_expires_at: None,
    })
}

/// Administration des jetons/tenants : Bearer admin uniquement, une
/// session navigateur ne peut jamais y accéder (#163), même si une
/// future association lui donne le droit de modifier les réglages.
async fn authenticate_bearer_admin(
    headers: &HeaderMap,
    state: &AppState,
) -> Result<TenantPrincipal, ApiError> {
    let principal = authenticate(headers, state, ApiScope::Admin).await?;
    if principal.auth_kind != AuthKind::Bearer {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "insufficient scope"));
    }
    Ok(principal)
}

async fn audit_auth_event(
    pool: &AnyPool,
    tenant_id: Option<&str>,
    actor: &str,
    action: &str,
    token_hash: &str,
    detail: &str,
) -> Result<(), ApiError> {
    audit_auth_event_entity(
        pool,
        tenant_id,
        actor,
        action,
        "API_TOKEN",
        token_hash,
        detail,
    )
    .await
}

pub(crate) async fn audit_browser_event(
    pool: &AnyPool,
    tenant_id: Option<&str>,
    actor: &str,
    action: &str,
    entity_id_hash: &str,
    detail: &str,
) -> Result<(), ApiError> {
    audit_auth_event_entity(
        pool,
        tenant_id,
        actor,
        action,
        "BROWSER_SESSION",
        entity_id_hash,
        detail,
    )
    .await
}

pub(crate) async fn audit_demo_event(
    pool: &AnyPool,
    tenant_id: Option<&str>,
    actor: &str,
    action: &str,
    entity_id: &str,
    detail: &str,
) -> Result<(), ApiError> {
    audit_auth_event_entity(
        pool,
        tenant_id,
        actor,
        action,
        "DEMO_INVITATION",
        entity_id,
        detail,
    )
    .await
}

async fn audit_auth_event_entity(
    pool: &AnyPool,
    tenant_id: Option<&str>,
    actor: &str,
    action: &str,
    entity: &str,
    token_hash: &str,
    detail: &str,
) -> Result<(), ApiError> {
    sqlx::query(
        "INSERT INTO audit_log (id, tenant_id, actor, action, entity, entity_id, detail_json, at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, CAST(CURRENT_TIMESTAMP AS TEXT))",
    )
    .bind(Uuid::new_v4().to_string())
    .bind(tenant_id)
    .bind(actor)
    .bind(action)
    .bind(entity)
    .bind(token_hash)
    .bind(json!({ "detail": detail }).to_string())
    .execute(pool)
    .await?;
    Ok(())
}

/// Adresse d'ecoute du serveur, dans l'ordre :
/// 1. `API_BIND_ADDR` (ex. `127.0.0.1:3000`) si definie ;
/// 2. `PORT` (Cloud Run injecte `PORT`, typiquement 8080) -> `0.0.0.0:PORT` ;
/// 3. defaut local `127.0.0.1:3000`.
pub fn resolve_bind_address(api_bind_addr: Option<&str>, port: Option<&str>) -> Result<SocketAddr> {
    if let Some(addr) = api_bind_addr.filter(|v| !v.is_empty()) {
        return addr
            .parse()
            .context("API_BIND_ADDR must be a socket address");
    }
    if let Some(port) = port.filter(|v| !v.is_empty()) {
        let port: u16 = port.parse().context("PORT must be a port number")?;
        return Ok(SocketAddr::from(([0, 0, 0, 0], port)));
    }
    Ok(SocketAddr::from(([127, 0, 0, 1], 3000)))
}

/// Origines CORS autorisees, lues depuis `CORS_ALLOWED_ORIGINS` : liste
/// separee par des virgules, ex. `https://app.example.com,
/// https://admin.example.com`. Chaque entree doit etre une origine exacte
/// (`scheme://host[:port]`, http/https, sans chemin) ; les entrees
/// invalides sont ignorees. `None` ou vide = aucune origine autorisee :
/// le navigateur bloque alors tout appel cross-origin, et les appels
/// same-origin (ou sans origine, curl) ne sont pas affectes.
pub fn parse_cors_origins(value: Option<&str>) -> Vec<String> {
    let mut origins = Vec::new();
    for raw in value.unwrap_or_default().split(',') {
        let raw = raw.trim();
        if raw.is_empty() {
            continue;
        }
        let Ok(uri) = raw.parse::<axum::http::Uri>() else {
            continue;
        };
        let Some(scheme) = uri.scheme_str() else {
            continue;
        };
        if scheme != "http" && scheme != "https" {
            continue;
        }
        let Some(authority) = uri.authority() else {
            continue;
        };
        if authority.host().is_empty()
            || authority.as_str().contains('@')
            || uri.path() != "/"
            || uri.query().is_some()
        {
            continue;
        }
        let canonical = format!(
            "{}://{}",
            scheme.to_ascii_lowercase(),
            authority.as_str().to_ascii_lowercase()
        );
        if !origins.contains(&canonical) {
            origins.push(canonical);
        }
    }
    origins
}

/// Couche CORS pour les origines autorisees : repond aux preflights
/// OPTIONS et ajoute `Access-Control-Allow-Origin` aux reponses.
/// Methodes et en-tetes couverts : ceux qu'utilise le frontend
/// (GET/POST/PATCH/DELETE, `Authorization: Bearer` + `Content-Type`,
/// y compris `multipart/form-data` pour l'upload). Pas de
/// `allow_credentials` : le frontend s'authentifie par jeton porteur,
/// jamais par cookie, et `fetch` n'envoie pas de credentials.
fn cors_layer(origins: &[String]) -> CorsLayer {
    CorsLayer::new()
        .allow_origin(AllowOrigin::list(
            origins
                .iter()
                .filter_map(|origin| header::HeaderValue::from_str(origin).ok()),
        ))
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PATCH,
            Method::DELETE,
            Method::OPTIONS,
        ])
        .allow_headers([header::AUTHORIZATION, header::CONTENT_TYPE])
        .max_age(Duration::from_secs(3600))
}

/// Sondes de vivacite (`GET /healthz`, publique, sans authentification) :
/// repond 200 des que le serveur ecoute. Ne touche pas a la base : un
/// demarrage reussi (migrations appliquees) suffit.
async fn healthz() -> Json<Value> {
    Json(json!({ "status": "ok" }))
}

pub async fn connect_database(database_url: &str) -> Result<AnyPool> {
    sqlx::any::install_default_drivers();
    Ok(AnyPoolOptions::new()
        .max_connections(10)
        .connect(database_url)
        .await?)
}

/// Catalogue SYSCOHADA embarqué, source unique du seed des comptes et
/// des suggestions d'imputation.
const ACCOUNTS_CATALOG: &str = include_str!("../../../specs/syscohada_accounts.json");

/// Seede la table `accounts` depuis le catalogue SYSCOHADA embarqué
/// (`specs/syscohada_accounts.json`, 283 comptes), en upsert idempotent
/// portable SQLite/PostgreSQL (`ON CONFLICT ... DO UPDATE`, syntaxe
/// commune aux deux moteurs via sqlx Any).
///
/// Appelé au démarrage après les migrations, avant le bind : sans
/// comptes, toute écriture est rejetée (`unknown account`) alors que les
/// suggestions d'imputation, elles, lisent le fichier JSON — divergence
/// constatée en production (table vide, jamais seedée). Échec = démarrage
/// avorté : un ledger sans plan comptable est inutilisable, mieux vaut
/// échouer bruyamment que servir des 400. Remplace le seed manuel
/// `scripts/seed_accounts.py` (conservé pour les bases hors serveur).
///
/// Les comptes absents du catalogue ne sont pas supprimés : des écritures
/// existantes peuvent les référencer.
pub async fn seed_accounts(pool: &AnyPool) -> Result<usize> {
    let catalog = JsonAccountCatalog::from_json(ACCOUNTS_CATALOG)
        .context("embedded SYSCOHADA accounts catalog is invalid")?;
    anyhow::ensure!(
        catalog.is_verified(),
        "embedded SYSCOHADA accounts catalog is not verified; refusing to seed"
    );
    let mut tx = pool.begin().await?;
    for account in catalog.accounts() {
        let normal_balance = match account.normal_balance {
            NormalBalance::Debit => "DEBIT",
            NormalBalance::Credit => "CREDIT",
        };
        let system = match account.system {
            AccountSystem::Normal => "NORMAL",
            AccountSystem::Smt => "SMT",
        };
        sqlx::query(
            "INSERT INTO accounts (code, label, class, normal_balance, system, is_postable)
             VALUES ($1, $2, $3, $4, $5, $6)
             ON CONFLICT (code) DO UPDATE SET
               label = excluded.label,
               class = excluded.class,
               normal_balance = excluded.normal_balance,
               system = excluded.system,
               is_postable = excluded.is_postable",
        )
        .bind(account.code.as_str())
        .bind(&account.label)
        .bind(i32::from(account.class))
        .bind(normal_balance)
        .bind(system)
        .bind(i32::from(account.is_postable))
        .execute(&mut *tx)
        .await
        .with_context(|| format!("seeding account {}", account.code.as_str()))?;
    }
    tx.commit().await?;
    Ok(catalog.accounts().len())
}

/// Spec OpenAPI commitee, servie telle quelle par `GET /openapi.json`.
/// Elle doit couvrir exactement `API_ROUTES` : le test
/// `openapi_spec_covers_all_routes` casse la CI sinon.
const OPENAPI_SPEC: &str = include_str!("../../../specs/openapi.json");

/// Routes exposees par l'API, en syntaxe axum. Source unique partagee par le
/// routeur et le test de couverture du contrat OpenAPI.
pub const API_ROUTES: &[&str] = &[
    "/auth/google/start",
    "/auth/google/callback",
    "/auth/logout",
    "/auth/session-config",
    "/auth/demo/exchange",
    "/auth/demo/claim",
    "/auth/demo/abort",
    "/settings/demo-links",
    "/settings/demo-links/:invitation_id/revoke",
    "/auth/rotate",
    "/documents",
    "/documents/:id",
    "/documents/:id/resume",
    "/intake/whatsapp/:tenant_id",
    "/webhooks/whatsapp",
    "/tenants/:tenant_id/documents",
    "/me",
    "/hitl",
    "/hitl/count",
    "/hitl/:task_id",
    "/hitl/:task_id/audit",
    "/hitl/:task_id/approve",
    "/hitl/:task_id/correct",
    "/hitl/:task_id/reject",
    "/hitl/:task_id/replay",
    "/hitl/:task_id/correct-source",
    "/entries/:id/reverse",
    "/health",
    "/healthz",
    "/openapi.json",
    "/tenants",
    "/tenants/:tenant_id/accounts",
    "/tenants/:tenant_id/tax-rules",
    "/tenants/:tenant_id/documents/:doc_id/file",
    "/tenants/:tenant_id/settings",
    "/tenants/:tenant_id/financial-accounts",
    "/tenants/:tenant_id/journal-entries",
    "/tenants/:tenant_id/journal-entries/:entry_id",
    "/tenants/:tenant_id/journals",
    "/tenants/:tenant_id/third-parties",
    "/tenants/:tenant_id/financial-accounts/:financial_account_id/statement-lines",
    "/tenants/:tenant_id/financial-accounts/:financial_account_id/wave-sync",
    "/tenants/:tenant_id/financial-accounts/:financial_account_id/wave-sync/batches",
    "/tenants/:tenant_id/match-suggestions",
    "/tenants/:tenant_id/statement-lines/:line_id/match",
    "/tenants/:tenant_id/statement-lines/:line_id/ignore",
    "/tenants/:tenant_id/statement-lines/:line_id/split",
    "/tenants/:tenant_id/statement-lines/:line_id/allocations",
];

async fn openapi_spec() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "application/json")], OPENAPI_SPEC)
}

/// Verifie que le tenant du chemin correspond au tenant du jeton (403 sinon).
fn require_tenant_path(principal: &TenantPrincipal, tenant_id: &str) -> Result<(), ApiError> {
    if principal.tenant_id != tenant_id {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "tenant path mismatch"));
    }
    Ok(())
}

#[derive(Deserialize)]
struct StatementLinesQuery {
    match_status: Option<String>,
    from: Option<String>,
    to: Option<String>,
}

fn statement_line_json(row: &sqlx::any::AnyRow) -> Result<Value, sqlx::Error> {
    Ok(json!({
        "id": row.try_get::<String, _>("id")?,
        "financial_account_id": row.try_get::<String, _>("financial_account_id")?,
        "document_id": row.try_get::<String, _>("document_id")?,
        "line_no": row.try_get::<i32, _>("line_no")?,
        "value_date": row.try_get::<String, _>("value_date")?,
        "label": row.try_get::<String, _>("label")?,
        "amount_xof": row.try_get::<i64, _>("amount_xof")?.to_string(),
        "balance_after_xof": row
            .try_get::<Option<i64>, _>("balance_after_xof")?
            .map(|value| value.to_string()),
        "counterparty": row.try_get::<Option<String>, _>("counterparty")?,
        "bank_ref": row.try_get::<Option<String>, _>("bank_ref")?,
        "is_fee": row.try_get::<i32, _>("is_fee")? != 0,
        "match_status": row.try_get::<String, _>("match_status")?,
        "matched_entry_id": row.try_get::<Option<String>, _>("matched_entry_id")?,
    }))
}

async fn list_statement_lines(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, financial_account_id)): Path<(String, String)>,
    Query(query): Query<StatementLinesQuery>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let account_exists: Option<String> =
        sqlx::query_scalar("SELECT id FROM financial_accounts WHERE tenant_id = $1 AND id = $2")
            .bind(&tenant_id)
            .bind(&financial_account_id)
            .fetch_optional(&state.pool)
            .await?;
    if account_exists.is_none() {
        return Err(not_found());
    }
    if let Some(status) = &query.match_status {
        if !matches!(
            status.as_str(),
            "UNMATCHED" | "SUGGESTED" | "MATCHED" | "IGNORED"
        ) {
            return Err(bad_request("invalid match_status"));
        }
    }
    let rows = sqlx::query(
        "SELECT id, financial_account_id, document_id, line_no, value_date, label,          amount_xof, balance_after_xof, counterparty, bank_ref, is_fee, match_status,          matched_entry_id FROM statement_lines          WHERE tenant_id = $1 AND financial_account_id = $2          AND ($3 IS NULL OR match_status = $3)          AND ($4 IS NULL OR value_date >= $4)          AND ($5 IS NULL OR value_date <= $5)          ORDER BY value_date, line_no, id",
    )
    .bind(&tenant_id)
    .bind(&financial_account_id)
    .bind(query.match_status.as_deref())
    .bind(query.from.as_deref())
    .bind(query.to.as_deref())
    .fetch_all(&state.pool)
    .await?;
    let lines = rows
        .iter()
        .map(statement_line_json)
        .collect::<Result<Vec<_>, sqlx::Error>>()?;
    Ok(Json(json!({ "lines": lines })))
}

#[derive(Deserialize)]
struct MatchSuggestionsQuery {
    statement_line_id: String,
}

async fn list_match_suggestions(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(tenant_id): Path<String>,
    Query(query): Query<MatchSuggestionsQuery>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let line_exists: Option<String> =
        sqlx::query_scalar("SELECT id FROM statement_lines WHERE tenant_id = $1 AND id = $2")
            .bind(&tenant_id)
            .bind(&query.statement_line_id)
            .fetch_optional(&state.pool)
            .await?;
    if line_exists.is_none() {
        return Err(not_found());
    }
    // Seules les ecritures POSTED non extournees sont candidates, meme si une
    // suggestion plus ancienne (append-only, #184) pointe vers une ecriture
    // depuis rejetee ou annulee : l'historique desactive ne ressort pas.
    let rows = sqlx::query(
        "SELECT s.id, s.statement_line_id, s.candidate_entry_id, s.score, s.rule_applied,          s.created_at FROM match_suggestions s          JOIN journal_entries e ON e.id = s.candidate_entry_id AND e.tenant_id = s.tenant_id          WHERE s.tenant_id = $1 AND s.statement_line_id = $2 AND e.status = 'POSTED'            AND NOT EXISTS (SELECT 1 FROM journal_entries r              WHERE r.tenant_id = e.tenant_id AND r.reverses_entry_id = e.id                AND r.status = 'POSTED')          ORDER BY s.score DESC, s.created_at, s.id",
    )
    .bind(&tenant_id)
    .bind(&query.statement_line_id)
    .fetch_all(&state.pool)
    .await?;
    let suggestions = rows
        .iter()
        .map(|row| {
            Ok(json!({
                "id": row.try_get::<String, _>("id")?,
                "statement_line_id": row.try_get::<String, _>("statement_line_id")?,
                "candidate_entry_id": row.try_get::<String, _>("candidate_entry_id")?,
                "score": row.try_get::<i32, _>("score")?,
                "rule_applied": row.try_get::<String, _>("rule_applied")?,
                "created_at": row.try_get::<String, _>("created_at")?,
            }))
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;
    Ok(Json(json!({ "suggestions": suggestions })))
}

#[derive(Deserialize)]
struct MatchRequest {
    suggestion_id: String,
}

async fn match_statement_line(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, line_id)): Path<(String, String)>,
    Json(request): Json<MatchRequest>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let mut tx = state.pool.begin().await?;
    let suggestion = sqlx::query(
        "SELECT candidate_entry_id FROM match_suggestions          WHERE tenant_id = $1 AND id = $2 AND statement_line_id = $3",
    )
    .bind(&tenant_id)
    .bind(&request.suggestion_id)
    .bind(&line_id)
    .fetch_optional(&mut *tx)
    .await?;
    let candidate_entry_id: String = match suggestion {
        Some(row) => row.try_get("candidate_entry_id")?,
        None => return Err(not_found()),
    };
    let entry_status: Option<String> =
        sqlx::query_scalar("SELECT status FROM journal_entries WHERE tenant_id = $1 AND id = $2")
            .bind(&tenant_id)
            .bind(&candidate_entry_id)
            .fetch_optional(&mut *tx)
            .await?;
    if entry_status.as_deref() != Some("POSTED") {
        return Err(conflict("candidate entry is not posted"));
    }
    // Revalidation a la confirmation (#114) : une suggestion devenue
    // invalide depuis sa creation est refusee, sans audit MATCH et
    // sans changer l'etat de la ligne. Cas : paiement extourne
    // depuis, deja rapproche ou ventile sur une autre ligne.
    // (Statut non POSTED et tenant sont deja controles ci-dessus :
    // suggestion et ecriture sont lues dans le tenant du chemin.)
    let stale: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM journal_entries r \
         WHERE r.tenant_id = $1 AND r.reverses_entry_id = $2 \
           AND r.status = 'POSTED'",
    )
    .bind(&tenant_id)
    .bind(&candidate_entry_id)
    .fetch_one(&mut *tx)
    .await?;
    if stale > 0 {
        return Err(conflict("candidate entry has been reversed"));
    }
    let claimed_elsewhere: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM statement_lines m \
         WHERE m.tenant_id = $1 AND m.matched_entry_id = $2 AND m.id <> $3 \
           AND m.match_status = 'MATCHED'",
    )
    .bind(&tenant_id)
    .bind(&candidate_entry_id)
    .bind(&line_id)
    .fetch_one(&mut *tx)
    .await?;
    if claimed_elsewhere > 0 {
        return Err(conflict("candidate entry is already matched"));
    }
    let allocated_elsewhere: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM statement_line_allocations a \
         WHERE a.tenant_id = $1 AND a.journal_entry_id = $2 \
           AND a.statement_line_id <> $3",
    )
    .bind(&tenant_id)
    .bind(&candidate_entry_id)
    .bind(&line_id)
    .fetch_one(&mut *tx)
    .await?;
    if allocated_elsewhere > 0 {
        return Err(conflict("candidate entry is already allocated"));
    }
    // Reservation active (0018) : si l'ecriture est reservee pour
    // une autre ligne (suggestion generee ailleurs, ou confirmation
    // concurrente gagnee), refus. Sans reservation (suggestion
    // historique), on la cree ici : ON CONFLICT DO NOTHING tranche
    // la course entre deux confirmations sans avorter la
    // transaction, le perdant recoit un 409 clair.
    let claim_line: Option<String> = sqlx::query_scalar(
        "SELECT statement_line_id FROM match_entry_claims \
         WHERE tenant_id = $1 AND candidate_entry_id = $2",
    )
    .bind(&tenant_id)
    .bind(&candidate_entry_id)
    .fetch_optional(&mut *tx)
    .await?;
    match claim_line.as_deref() {
        Some(owner) if owner != line_id => {
            return Err(conflict(
                "candidate entry is already proposed to another line",
            ));
        }
        Some(_) => {}
        None => {
            let claimed = sqlx::query(
                "INSERT INTO match_entry_claims \
                 (tenant_id, candidate_entry_id, statement_line_id, suggestion_id, created_at) \
                 VALUES ($1, $2, $3, $4, CAST(CURRENT_TIMESTAMP AS TEXT)) \
                 ON CONFLICT (tenant_id, candidate_entry_id) DO NOTHING",
            )
            .bind(&tenant_id)
            .bind(&candidate_entry_id)
            .bind(&line_id)
            .bind(&request.suggestion_id)
            .execute(&mut *tx)
            .await?;
            if claimed.rows_affected() == 0 {
                return Err(conflict(
                    "candidate entry is already proposed to another line",
                ));
            }
        }
    }
    // Principal net des frais : apres une separation de frais, l'ecriture
    // candidate doit egaler le montant de la ligne moins les frais deja
    // separes, pas le montant complet (sinon les frais seraient comptes
    // deux fois). Sans frais separes, le comportement est inchange (aucun
    // controle de montant sur le rapprochement 1:1).
    let line_amount: i64 = sqlx::query_scalar(
        "SELECT amount_xof FROM statement_lines WHERE tenant_id = $1 AND id = $2",
    )
    .bind(&tenant_id)
    .bind(&line_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(not_found)?;
    let separated = separated_fees(&mut *tx, &tenant_id, &line_id).await?;
    if separated != 0 {
        let net_principal = line_amount
            .checked_sub(separated)
            .ok_or_else(|| bad_request("allocations overflow"))?;
        let entry_total: i64 = sqlx::query_scalar(
            "SELECT CAST(COALESCE(SUM(debit), 0) AS BIGINT) FROM journal_lines WHERE tenant_id = $1 AND entry_id = $2",
        )
        .bind(&tenant_id)
        .bind(&candidate_entry_id)
        .fetch_one(&mut *tx)
        .await?;
        if entry_total != net_principal.abs() {
            return Err(conflict(
                "candidate entry does not match the principal net of separated fees",
            ));
        }
    }
    // Both SQL engines require UNMATCHED → SUGGESTED → MATCHED.
    // A persisted suggestion can exist while the imported line is UNMATCHED.
    sqlx::query(
        "UPDATE statement_lines SET match_status = 'SUGGESTED' \
         WHERE tenant_id = $1 AND id = $2 AND match_status = 'UNMATCHED'",
    )
    .bind(&tenant_id)
    .bind(&line_id)
    .execute(&mut *tx)
    .await?;
    let updated = sqlx::query(
        "UPDATE statement_lines SET match_status = 'MATCHED', matched_entry_id = $1          WHERE tenant_id = $2 AND id = $3 AND match_status = 'SUGGESTED'",
    )
    .bind(&candidate_entry_id)
    .bind(&tenant_id)
    .bind(&line_id)
    .execute(&mut *tx)
    .await
    .map_err(|error| {
        // Index unique partiel 0018 : une autre ligne est deja
        // MATCHED sur cette ecriture (course perdue).
        if is_unique_violation(&error) {
            conflict("candidate entry is already matched")
        } else {
            error.into()
        }
    })?;
    if updated.rows_affected() == 0 {
        return Err(conflict("statement line is not matchable"));
    }
    write_audit(
        &mut tx,
        &principal,
        "MATCH",
        "STATEMENT_LINE",
        &line_id,
        json!({
            "suggestion_id": request.suggestion_id,
            "matched_entry_id": candidate_entry_id,
        }),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(json!({
        "id": line_id,
        "match_status": "MATCHED",
        "matched_entry_id": candidate_entry_id,
    })))
}

async fn ignore_statement_line(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, line_id)): Path<(String, String)>,
    Json(request): Json<ResolutionRequest>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let mut tx = state.pool.begin().await?;
    let status: Option<String> = sqlx::query_scalar(
        "SELECT match_status FROM statement_lines WHERE tenant_id = $1 AND id = $2",
    )
    .bind(&tenant_id)
    .bind(&line_id)
    .fetch_optional(&mut *tx)
    .await?;
    let status = match status {
        Some(status) => status,
        None => return Err(not_found()),
    };
    if !matches!(status.as_str(), "UNMATCHED" | "SUGGESTED") {
        return Err(conflict("statement line is not ignorable"));
    }
    sqlx::query(
        "UPDATE statement_lines SET match_status = 'IGNORED', matched_entry_id = NULL          WHERE tenant_id = $1 AND id = $2",
    )
    .bind(&tenant_id)
    .bind(&line_id)
    .execute(&mut *tx)
    .await?;
    // Liberation des reservations actives (0018) : l'ecriture
    // proposee a cette ligne redevient proposable a une autre.
    sqlx::query(
        "DELETE FROM match_entry_claims \
         WHERE tenant_id = $1 AND statement_line_id = $2",
    )
    .bind(&tenant_id)
    .bind(&line_id)
    .execute(&mut *tx)
    .await?;
    write_audit(
        &mut tx,
        &principal,
        "IGNORE",
        "STATEMENT_LINE",
        &line_id,
        json!({ "note": request.note }),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(json!({ "id": line_id, "match_status": "IGNORED" })))
}

#[derive(Deserialize)]
struct SplitRequest {
    #[serde(deserialize_with = "de_xof")]
    fee_amount: i64,
}

async fn split_statement_line(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, line_id)): Path<(String, String)>,
    Json(request): Json<SplitRequest>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
    require_tenant_path(&principal, &tenant_id)?;
    if request.fee_amount <= 0 {
        return Err(bad_request("fee amount must be positive"));
    }
    let mut tx = state.pool.begin().await?;
    let row = sqlx::query(
        "SELECT l.financial_account_id, l.document_id, l.value_date, l.label, l.amount_xof,          l.counterparty, l.match_status, fa.kind FROM statement_lines l          JOIN financial_accounts fa ON fa.id = l.financial_account_id AND fa.tenant_id = l.tenant_id          WHERE l.tenant_id = $1 AND l.id = $2",
    )
    .bind(&tenant_id)
    .bind(&line_id)
    .fetch_optional(&mut *tx)
    .await?;
    let row = match row {
        Some(row) => row,
        None => return Err(not_found()),
    };
    let kind: String = row.try_get("kind")?;
    if kind != "MOBILE_MONEY" {
        return Err(bad_request("split only applies to mobile money lines"));
    }
    let match_status: String = row.try_get("match_status")?;
    if match_status == "MATCHED" {
        return Err(conflict("statement line already matched"));
    }
    let amount: i64 = row.try_get("amount_xof")?;
    if request.fee_amount >= amount.abs() {
        return Err(bad_request("fee amount must be below the line amount"));
    }
    // Montants signes: les frais gardent le sens de la ligne d'origine et ne
    // sont jamais fusionnes au principal (CLAUDE.md, comptes 55x et 6317).
    let sign: i64 = if amount < 0 { -1 } else { 1 };
    let fee_signed = sign * request.fee_amount;
    let principal_amount = amount - fee_signed;
    let document_id: String = row.try_get("document_id")?;
    let next_line_no: i32 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(line_no), 0) + 1 FROM statement_lines          WHERE tenant_id = $1 AND document_id = $2",
    )
    .bind(&tenant_id)
    .bind(&document_id)
    .fetch_one(&mut *tx)
    .await?;
    let fee_line_id = Uuid::new_v4().to_string();
    let fee_label = format!("{} (frais)", row.try_get::<String, _>("label")?);
    sqlx::query(
        "INSERT INTO statement_lines          (id, tenant_id, financial_account_id, document_id, line_no, value_date, label,           amount_xof, counterparty, is_fee, match_status, created_at)          VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 1, 'UNMATCHED',          CAST(CURRENT_TIMESTAMP AS TEXT))",
    )
    .bind(&fee_line_id)
    .bind(&tenant_id)
    .bind(row.try_get::<String, _>("financial_account_id")?)
    .bind(&document_id)
    .bind(next_line_no)
    .bind(row.try_get::<String, _>("value_date")?)
    .bind(&fee_label)
    .bind(fee_signed)
    .bind(row.try_get::<Option<String>, _>("counterparty")?)
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE statement_lines SET amount_xof = $1 WHERE tenant_id = $2 AND id = $3")
        .bind(principal_amount)
        .bind(&tenant_id)
        .bind(&line_id)
        .execute(&mut *tx)
        .await?;
    write_audit(
        &mut tx,
        &principal,
        "SPLIT",
        "STATEMENT_LINE",
        &line_id,
        json!({
            "fee_line_id": fee_line_id,
            "fee_amount": request.fee_amount.to_string(),
        }),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(json!({
        "line": { "id": line_id, "amount_xof": principal_amount.to_string() },
        "fee_line": {
            "id": fee_line_id,
            "amount_xof": fee_signed.to_string(),
            "is_fee": true,
        },
    })))
}

/// Violation d'unicite (SQLite 2067, PostgreSQL 23505) : la contrainte
/// `uq_statement_lines_fee_source` est le garde-fou anti-doublon des frais
/// (double soumission), pas un test applicatif.
pub(crate) fn is_unique_violation(error: &sqlx::Error) -> bool {
    match error {
        sqlx::Error::Database(database) => matches!(
            database.code().as_deref(),
            Some("2067") | Some("1555") | Some("23505")
        ),
        _ => false,
    }
}

/// Frais deja separes pour une ligne : somme signee des lignes de frais
/// liees (`fee_source_line_id`), 0 si aucun. Les lignes de frais de
/// l'ancien POST .../split (lien NULL) ne comptent pas : leur montant a
/// deja ete deduit de la ligne source. CAST AS BIGINT : PostgreSQL renvoie
/// NUMERIC pour SUM(BIGINT), illisible en i64 (SQLite renvoie un entier).
async fn separated_fees<'e>(
    executor: impl sqlx::Executor<'e, Database = Any>,
    tenant_id: &str,
    line_id: &str,
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT CAST(COALESCE(SUM(amount_xof), 0) AS BIGINT) FROM statement_lines \
         WHERE tenant_id = $1 AND fee_source_line_id = $2",
    )
    .bind(tenant_id)
    .bind(line_id)
    .fetch_one(executor)
    .await
}

/// Repartition du montant d'une ligne de releve sur plusieurs ecritures (#81).
/// La ligne importee n'est jamais modifiee : ni son montant, ni son libelle.
/// La repartition vit dans `statement_line_allocations` ; la ligne passe a
/// MATCHED avec `matched_entry_id` = premiere ventilation (pointeur historique
/// mono-ecriture, exige non nul par le CHECK de `statement_lines`).
/// Frais Wave optionnels (`fee_amount`, lignes Mobile Money uniquement) : les
/// frais gardent la representation de POST .../split, une ligne de releve a
/// part (`is_fee = 1`, a rapprocher ensuite vers 6317) ; le principal est
/// ventile par les allocations et la ligne d'origine reste intacte.
/// Frais seuls (`fee_amount` sans ventilation) : saisir les frais sans
/// rapprocher le principal — le principal reste entier a rapprocher, la ligne
/// garde son statut (UNMATCHED) et `matched_entry_id` reste NULL.
/// Anti-doublon : la ligne de frais est liee a sa source
/// (`fee_source_line_id`) et l'index unique partiel
/// `uq_statement_lines_fee_source` garantit au plus une ligne de frais par
/// ligne source — une seconde soumission des frais echoue en 409, meme en
/// concurrence. Principal net : apres des frais separes, les ventilations
/// (et le rapprochement 1:1) visent le montant de la ligne moins les frais
/// deja separes, pas le montant complet.
#[derive(Deserialize)]
struct AllocationRequest {
    entry_id: String,
    #[serde(deserialize_with = "de_xof")]
    amount_xof: i64,
}

#[derive(Deserialize)]
struct AllocateRequest {
    #[serde(default)]
    allocations: Vec<AllocationRequest>,
    #[serde(default, deserialize_with = "de_xof_opt")]
    fee_amount: Option<i64>,
}

fn allocation_json(entry_id: &str, amount_xof: i64, position: i64) -> Value {
    json!({
        "entry_id": entry_id,
        "amount_xof": amount_xof.to_string(),
        "position": position,
    })
}

async fn allocate_statement_line(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, line_id)): Path<(String, String)>,
    Json(request): Json<AllocateRequest>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let mut seen: Vec<&str> = Vec::with_capacity(request.allocations.len());
    for allocation in &request.allocations {
        if seen.contains(&allocation.entry_id.as_str()) {
            return Err(bad_request("duplicate entry in allocations"));
        }
        seen.push(allocation.entry_id.as_str());
    }
    let mut tx = state.pool.begin().await?;
    let row = sqlx::query(
        "SELECT l.financial_account_id, l.document_id, l.value_date, l.label, l.amount_xof,          l.counterparty, l.match_status, fa.kind FROM statement_lines l          JOIN financial_accounts fa ON fa.id = l.financial_account_id AND fa.tenant_id = l.tenant_id          WHERE l.tenant_id = $1 AND l.id = $2",
    )
    .bind(&tenant_id)
    .bind(&line_id)
    .fetch_optional(&mut *tx)
    .await?;
    let row = match row {
        Some(row) => row,
        None => return Err(not_found()),
    };
    let line_amount: i64 = row.try_get("amount_xof")?;
    let match_status: String = row.try_get("match_status")?;
    if !matches!(match_status.as_str(), "UNMATCHED" | "SUGGESTED") {
        return Err(conflict("statement line is not allocatable"));
    }
    // Frais deja separes pour cette ligne (frais seuls suivis d'une
    // repartition du principal, ou double soumission) : le principal a
    // rapprocher est le montant de la ligne moins ces frais, pas le
    // montant complet.
    let separated = separated_fees(&mut *tx, &tenant_id, &line_id).await?;
    if request.fee_amount.is_some() && separated != 0 {
        return Err(conflict("fees already separated for this line"));
    }
    // Frais Wave optionnels : meme contrat que POST .../split (frais positifs,
    // strictement inferieurs au montant, lignes Mobile Money uniquement). Les
    // frais gardent le sens de la ligne ; le principal est le montant de la
    // ligne moins les frais, en i64 verifie.
    let fee_signed = match request.fee_amount {
        None => None,
        Some(fee) => {
            let kind: String = row.try_get("kind")?;
            if kind != "MOBILE_MONEY" {
                return Err(bad_request("split only applies to mobile money lines"));
            }
            if fee <= 0 {
                return Err(bad_request("fee amount must be positive"));
            }
            if fee >= line_amount.abs() {
                return Err(bad_request("fee amount must be below the line amount"));
            }
            let sign: i64 = if line_amount < 0 { -1 } else { 1 };
            Some(sign * fee)
        }
    };
    // Principal net : montant de la ligne moins les frais deja separes,
    // moins les frais de cette requete (i64 verifie). Une repartition du
    // principal apres des frais seuls vise ce net, pas le montant complet.
    let principal_target = line_amount
        .checked_sub(separated)
        .and_then(|net| match fee_signed {
            Some(fee) => net.checked_sub(fee),
            None => Some(net),
        })
        .ok_or_else(|| bad_request("allocations overflow"))?;
    // Frais seuls : `fee_amount` sans ventilation — saisir les frais sans
    // rapprocher le principal. La ligne garde alors son statut (ni MATCHED,
    // ni suggestion) : le principal reste a rapprocher ensuite.
    let fee_only = request.allocations.is_empty() && fee_signed.is_some();
    // Au moins une ventilation, et au moins deux parties au total (les frais
    // comptent comme une partie : une ecriture + frais = une repartition).
    // Exception : les frais seuls (une partie) sont autorises. Des frais
    // deja separes comptent aussi comme une partie : une seule ventilation
    // du principal net suffit alors.
    if request.allocations.is_empty() && !fee_only {
        return Err(bad_request(
            "at least one allocation is required to split a line",
        ));
    }
    if !fee_only
        && request.allocations.len()
            + usize::from(fee_signed.is_some())
            + usize::from(separated != 0)
            < 2
    {
        return Err(bad_request(
            "at least two allocations are required to split a line",
        ));
    }
    // Somme exacte en i64 verifie, chaque ventilation garde le sens de la ligne.
    // Avec frais, les ventilations somment au principal (ligne moins frais).
    // Frais seuls : rien a sommer, le principal reste entier a rapprocher.
    if !fee_only {
        let mut total: i64 = 0;
        for allocation in &request.allocations {
            if allocation.amount_xof == 0 || allocation.amount_xof.signum() != line_amount.signum()
            {
                return Err(bad_request(
                    "each allocation must be non-zero and keep the line direction",
                ));
            }
            total = total
                .checked_add(allocation.amount_xof)
                .ok_or_else(|| bad_request("allocations overflow"))?;
        }
        if total != principal_target {
            return Err(if fee_signed.is_some() {
                bad_request("allocations must sum to the statement line amount minus fees")
            } else if separated != 0 {
                bad_request("allocations must sum to the principal net of separated fees")
            } else {
                bad_request("allocations must sum to the statement line amount")
            });
        }
    }
    for allocation in &request.allocations {
        let entry_status: Option<String> = sqlx::query_scalar(
            "SELECT status FROM journal_entries WHERE tenant_id = $1 AND id = $2",
        )
        .bind(&tenant_id)
        .bind(&allocation.entry_id)
        .fetch_optional(&mut *tx)
        .await?;
        match entry_status.as_deref() {
            None => return Err(not_found()),
            Some("POSTED") => {}
            Some(_) => return Err(conflict("candidate entry is not posted")),
        }
    }
    let mut response_allocations: Vec<Value> = Vec::with_capacity(request.allocations.len());
    // Frais Wave : une ligne de releve a part (is_fee = 1), comme POST .../split,
    // a rapprocher ensuite vers 6317. La ligne d'origine n'est jamais modifiee.
    let mut fee_line_id: Option<String> = None;
    let mut fee_line_json: Option<Value> = None;
    if let Some(fee) = fee_signed {
        let document_id: String = row.try_get("document_id")?;
        let next_line_no: i32 = sqlx::query_scalar(
            "SELECT COALESCE(MAX(line_no), 0) + 1 FROM statement_lines          WHERE tenant_id = $1 AND document_id = $2",
        )
        .bind(&tenant_id)
        .bind(&document_id)
        .fetch_one(&mut *tx)
        .await?;
        let fee_id = Uuid::new_v4().to_string();
        let fee_label = format!("{} (frais)", row.try_get::<String, _>("label")?);
        // Lien vers la ligne source + index unique partiel
        // (uq_statement_lines_fee_source) : une double soumission ne cree
        // qu'une seule ligne de frais, la seconde echoue en 409.
        sqlx::query(
            "INSERT INTO statement_lines          (id, tenant_id, financial_account_id, document_id, line_no, value_date, label,           amount_xof, counterparty, is_fee, fee_source_line_id, match_status, created_at)          VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 1, $10, 'UNMATCHED',          CAST(CURRENT_TIMESTAMP AS TEXT))",
        )
        .bind(&fee_id)
        .bind(&tenant_id)
        .bind(row.try_get::<String, _>("financial_account_id")?)
        .bind(&document_id)
        .bind(next_line_no)
        .bind(row.try_get::<String, _>("value_date")?)
        .bind(&fee_label)
        .bind(fee)
        .bind(row.try_get::<Option<String>, _>("counterparty")?)
        .bind(&line_id)
        .execute(&mut *tx)
        .await
        .map_err(|error| {
            if is_unique_violation(&error) {
                conflict("fees already separated for this line")
            } else {
                error.into()
            }
        })?;
        fee_line_json = Some(json!({
            "id": fee_id,
            "amount_xof": fee.to_string(),
            "is_fee": true,
        }));
        fee_line_id = Some(fee_id);
    }
    for (index, allocation) in request.allocations.iter().enumerate() {
        let position = i64::try_from(index + 1).map_err(|_| ApiError::internal())?;
        sqlx::query(
            "INSERT INTO statement_line_allocations          (id, tenant_id, statement_line_id, journal_entry_id, amount_xof, position,           created_at) VALUES ($1, $2, $3, $4, $5, $6, CAST(CURRENT_TIMESTAMP AS TEXT))",
        )
        .bind(Uuid::new_v4().to_string())
        .bind(&tenant_id)
        .bind(&line_id)
        .bind(&allocation.entry_id)
        .bind(allocation.amount_xof)
        .bind(position)
        .execute(&mut *tx)
        .await?;
        response_allocations.push(allocation_json(
            &allocation.entry_id,
            allocation.amount_xof,
            position,
        ));
    }
    // Meme transition que le rapprochement 1:1 : UNMATCHED -> SUGGESTED -> MATCHED.
    // Frais seuls : aucune ecriture n'est rapprochee, la ligne garde son
    // statut et `matched_entry_id` reste NULL (MATCHED l'exige non nul).
    let (match_status, matched_entry_id) = if fee_only {
        (match_status.clone(), None)
    } else {
        sqlx::query(
            "UPDATE statement_lines SET match_status = 'SUGGESTED'          WHERE tenant_id = $1 AND id = $2 AND match_status = 'UNMATCHED'",
        )
        .bind(&tenant_id)
        .bind(&line_id)
        .execute(&mut *tx)
        .await?;
        let first_entry_id = request.allocations[0].entry_id.clone();
        // Reservation active (0018) sur l'ecriture rapprochee :
        // si elle est proposee/rapprochee pour une autre ligne,
        // la ventilation est refusee (409), rien n'est persiste.
        let claim_line: Option<String> = sqlx::query_scalar(
            "SELECT statement_line_id FROM match_entry_claims \
             WHERE tenant_id = $1 AND candidate_entry_id = $2",
        )
        .bind(&tenant_id)
        .bind(&first_entry_id)
        .fetch_optional(&mut *tx)
        .await?;
        match claim_line.as_deref() {
            Some(owner) if owner != line_id => {
                return Err(conflict(
                    "candidate entry is already proposed to another line",
                ));
            }
            Some(_) => {}
            None => {
                let claimed = sqlx::query(
                    "INSERT INTO match_entry_claims \
                     (tenant_id, candidate_entry_id, statement_line_id, suggestion_id, created_at) \
                     VALUES ($1, $2, $3, NULL, CAST(CURRENT_TIMESTAMP AS TEXT)) \
                     ON CONFLICT (tenant_id, candidate_entry_id) DO NOTHING",
                )
                .bind(&tenant_id)
                .bind(&first_entry_id)
                .bind(&line_id)
                .execute(&mut *tx)
                .await?;
                if claimed.rows_affected() == 0 {
                    return Err(conflict(
                        "candidate entry is already proposed to another line",
                    ));
                }
            }
        }
        let updated = sqlx::query(
            "UPDATE statement_lines SET match_status = 'MATCHED', matched_entry_id = $1          WHERE tenant_id = $2 AND id = $3 AND match_status = 'SUGGESTED'",
        )
        .bind(&first_entry_id)
        .bind(&tenant_id)
        .bind(&line_id)
        .execute(&mut *tx)
        .await
        .map_err(|error| {
            if is_unique_violation(&error) {
                conflict("candidate entry is already matched")
            } else {
                error.into()
            }
        })?;
        if updated.rows_affected() == 0 {
            return Err(conflict("statement line is not allocatable"));
        }
        ("MATCHED".to_owned(), Some(first_entry_id))
    };
    let mut audit_detail = json!({ "allocations": response_allocations });
    if fee_only {
        audit_detail["fee_only"] = json!(true);
    }
    if let Some(fee_id) = &fee_line_id {
        audit_detail["fee_line_id"] = json!(fee_id);
    }
    if let Some(fee) = fee_signed {
        audit_detail["fee_amount"] = json!(fee.to_string());
    }
    write_audit(
        &mut tx,
        &principal,
        "SPLIT_ALLOCATIONS",
        "STATEMENT_LINE",
        &line_id,
        audit_detail,
    )
    .await?;
    tx.commit().await?;
    // Frais separes au total pour cette ligne (deja separes + cette requete),
    // en XOF signe : le principal restant a rapprocher est le montant de la
    // ligne moins ce total.
    let fees_total = separated
        .checked_add(fee_signed.unwrap_or(0))
        .ok_or_else(|| bad_request("allocations overflow"))?;
    let mut response = json!({
        "id": line_id,
        "match_status": match_status,
        "matched_entry_id": matched_entry_id,
        "allocations": response_allocations,
        "fees_xof": fees_total.to_string(),
    });
    if let Some(fee_line) = fee_line_json {
        response["fee_line"] = fee_line;
    }
    Ok(Json(response))
}

async fn list_statement_line_allocations(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, line_id)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let row = sqlx::query(
        "SELECT amount_xof, match_status FROM statement_lines WHERE tenant_id = $1 AND id = $2",
    )
    .bind(&tenant_id)
    .bind(&line_id)
    .fetch_optional(&state.pool)
    .await?;
    let row = match row {
        Some(row) => row,
        None => return Err(not_found()),
    };
    let rows = sqlx::query(
        "SELECT journal_entry_id, amount_xof, position FROM statement_line_allocations          WHERE tenant_id = $1 AND statement_line_id = $2 ORDER BY position",
    )
    .bind(&tenant_id)
    .bind(&line_id)
    .fetch_all(&state.pool)
    .await?;
    let allocations = rows
        .iter()
        .map(|row| -> Result<Value, sqlx::Error> {
            let entry_id = row.try_get::<String, _>("journal_entry_id")?;
            let amount = row.try_get::<i64, _>("amount_xof")?;
            let position = row.try_get::<i64, _>("position")?;
            Ok(allocation_json(&entry_id, amount, position))
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;
    // Frais deja separes pour cette ligne (lignes is_fee liees) : le
    // principal restant a rapprocher est le montant de la ligne moins ce
    // total, pas le montant complet.
    let fee_rows = sqlx::query(
        "SELECT id, amount_xof FROM statement_lines WHERE tenant_id = $1 AND fee_source_line_id = $2 ORDER BY created_at, id",
    )
    .bind(&tenant_id)
    .bind(&line_id)
    .fetch_all(&state.pool)
    .await?;
    let fees_total: i64 = sqlx::query_scalar(
        "SELECT CAST(COALESCE(SUM(amount_xof), 0) AS BIGINT) FROM statement_lines WHERE tenant_id = $1 AND fee_source_line_id = $2",
    )
    .bind(&tenant_id)
    .bind(&line_id)
    .fetch_one(&state.pool)
    .await?;
    let fee_lines = fee_rows
        .iter()
        .map(|row| -> Result<Value, sqlx::Error> {
            Ok(json!({
                "id": row.try_get::<String, _>("id")?,
                "amount_xof": row.try_get::<i64, _>("amount_xof")?.to_string(),
                "is_fee": true,
            }))
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;
    Ok(Json(json!({
        "line_id": line_id,
        "amount_xof": row.try_get::<i64, _>("amount_xof")?.to_string(),
        "match_status": row.try_get::<String, _>("match_status")?,
        "allocations": allocations,
        "fees_xof": fees_total.to_string(),
        "fee_lines": fee_lines,
    })))
}

/// Garde CSRF (#163) : toute écriture portant le cookie de la
/// session qui décide (Google prioritaire, démo isolée) valide
/// sans Bearer exige Origin exact + en-tête CSRF propre à la
/// session, formulaires multipart et déconnexion compris. Le
/// callback Google `form_post` est exempté (POST intersite lié par
/// le cookie de transaction à usage unique). Une session invalide
/// ou expirée passe jusqu'à `authenticate`, qui répond 401.
async fn csrf_guard(
    State(state): State<AppState>,
    request: Request,
    next: axum::middleware::Next,
) -> Result<Response, ApiError> {
    let unsafe_method = matches!(
        *request.method(),
        Method::POST | Method::PATCH | Method::PUT | Method::DELETE
    );
    // La déconnexion agit sur le cookie même si un Bearer est
    // présent : elle reste toujours protégée CSRF.
    let logout = request.uri().path() == "/auth/logout";
    if unsafe_method
        && request.uri().path() != "/auth/google/callback"
        // Échange démo (#164) exempté de la garde CSRF de session :
        // le handler exige Origin exact et refuse toute session
        // déjà active sans consommer le code.
        && request.uri().path() != "/auth/demo/exchange"
        && request.uri().path() != "/auth/demo/claim"
        && request.uri().path() != "/auth/demo/abort"
        && (logout || request.headers().get(header::AUTHORIZATION).is_none())
    {
        // #166 tour 3 : la garde suit la session qui décide
        // (priorité Google, cookies distincts) — un cookie démo
        // résiduel ne bloque ni n'autorise une écriture Google,
        // et la déconnexion reste possible après expiration
        // Google malgré un cookie démo encore présent.
        if let Some((session_id, _expect_demo)) =
            auth::selected_session_cookie(request.headers(), &state)
        {
            if auth::session_is_valid(&state, &session_id).await? {
                auth::verify_csrf(request.headers(), &state, &session_id)?;
            }
        }
    }
    Ok(next.run(request).await)
}

/// Réponses API privées (#163) : jamais persistées par le
/// navigateur ni un intermédiaire — `/me`, données tenant et
/// pièces incluses, erreurs comprises. Le fallback frontend
/// (assets hashés, index) garde sa politique propre.
async fn private_no_store(request: Request, next: axum::middleware::Next) -> Response {
    let mut response = next.run(request).await;
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    response
}

pub fn router(state: AppState) -> Router {
    let cors_origins = state.cors_origins.clone();
    let frontend_dist = state.frontend_dist.clone();
    let router = Router::new()
        .route("/auth/google/start", get(auth::google_start))
        .route("/auth/google/callback", post(auth::google_callback))
        .route("/auth/logout", post(auth::logout))
        .route("/auth/session-config", get(auth::session_config))
        .route("/auth/demo/exchange", post(auth::demo_exchange))
        .route("/auth/demo/claim", post(auth::demo_claim))
        .route("/auth/demo/abort", post(auth::demo_abort))
        .route(
            "/settings/demo-links",
            get(auth::list_demo_links).post(auth::issue_demo_link),
        )
        .route(
            "/settings/demo-links/:invitation_id/revoke",
            post(auth::revoke_demo_link),
        )
        .route("/auth/rotate", post(rotate_token))
        .route("/documents", post(ingestion::upload_document))
        .route("/documents/:id", get(ingestion::get_document))
        .route("/documents/:id/resume", post(ingestion::resume_document))
        .route(
            "/intake/whatsapp/:tenant_id",
            post(whatsapp_intake::whatsapp_intake),
        )
        .route(
            "/tenants/:tenant_id/documents",
            get(whatsapp_intake::list_received_documents),
        )
        .route("/me", get(files_settings::get_me))
        .route(
            "/tenants/:tenant_id/documents/:doc_id/file",
            get(files_settings::get_document_file),
        )
        .route(
            "/tenants/:tenant_id/settings",
            get(files_settings::get_tenant_settings).patch(files_settings::patch_tenant_settings),
        )
        .route("/hitl", get(list_tasks))
        .route("/hitl/count", get(count_tasks))
        .route("/hitl/:task_id", get(task_detail))
        .route("/hitl/:task_id/audit", get(task_audit))
        .route("/hitl/:task_id/approve", post(approve_task))
        .route("/hitl/:task_id/correct", post(correct_task))
        .route("/hitl/:task_id/reject", post(reject_task))
        .route("/hitl/:task_id/replay", post(replay_task))
        .route("/hitl/:task_id/correct-source", post(correct_source_task))
        .route("/entries/:id/reverse", post(reverse_entry))
        // Alias /health : /healthz est un chemin reserve du frontend Google
        // sur *.run.app (404 avant l'app), inutilisable en sonde Cloud Run.
        .route("/health", get(healthz))
        .route("/healthz", get(healthz))
        .route("/openapi.json", get(openapi_spec))
        .route("/tenants", post(create_tenant))
        .route(
            "/tenants/:tenant_id/journal-entries",
            get(list_journal_entries).post(submit_journal_entry),
        )
        .route(
            "/tenants/:tenant_id/journal-entries/:entry_id",
            get(get_journal_entry),
        )
        .route("/tenants/:tenant_id/accounts", get(list_accounts))
        .route("/tenants/:tenant_id/tax-rules", get(list_tax_rules))
        .route("/tenants/:tenant_id/journals", get(list_journals))
        .route("/tenants/:tenant_id/third-parties", get(list_third_parties))
        .route(
            "/tenants/:tenant_id/financial-accounts",
            get(list_financial_accounts),
        )
        .route(
            "/tenants/:tenant_id/financial-accounts/:financial_account_id/statement-lines",
            get(list_statement_lines),
        )
        .route(
            "/tenants/:tenant_id/financial-accounts/:financial_account_id/wave-sync",
            post(wave_sync::post_wave_sync),
        )
        .route(
            "/tenants/:tenant_id/financial-accounts/:financial_account_id/wave-sync/batches",
            get(wave_sync::list_wave_sync_batches),
        )
        .route(
            "/tenants/:tenant_id/match-suggestions",
            get(list_match_suggestions),
        )
        .route(
            "/tenants/:tenant_id/statement-lines/:line_id/match",
            post(match_statement_line),
        )
        .route(
            "/tenants/:tenant_id/statement-lines/:line_id/ignore",
            post(ignore_statement_line),
        )
        .route(
            "/tenants/:tenant_id/statement-lines/:line_id/split",
            post(split_statement_line),
        )
        .route(
            "/tenants/:tenant_id/statement-lines/:line_id/allocations",
            post(allocate_statement_line).get(list_statement_line_allocations),
        )
        .with_state(state.clone())
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            csrf_guard,
        ));
    // #179 : webhook Meta public, sans session — ni csrf_guard,
    // ni CORS, ni authenticate. Monté en permanence (flag fermé :
    // 503), corps POST limité à 4 Mio par route. Le CORS ne
    // s'applique qu'au routeur API ci-dessus.
    let webhook = Router::new()
        .route(
            "/webhooks/whatsapp",
            get(whatsapp_meta::verify_webhook)
                .post(whatsapp_meta::receive_webhook)
                .layer(axum::extract::DefaultBodyLimit::max(
                    whatsapp_meta::WEBHOOK_BODY_LIMIT,
                )),
        )
        .with_state(state.clone());
    let router = if cors_origins.is_empty() {
        router
    } else {
        router.layer(cors_layer(&cors_origins))
    };
    let router = router
        .merge(webhook)
        .layer(axum::middleware::from_fn(private_no_store));
    // Frontend meme origine : tout GET hors prefixes API sert dist/
    // (assets) ou index.html (routes SPA). Les routes API ci-dessus
    // restent prioritaires, le fallback ne les masque jamais.
    let router = match frontend_dist {
        Some(dist) => router.fallback(move |request: Request| {
            let dist = dist.clone();
            async move { serve_frontend(dist, request).await }
        }),
        None => router,
    };
    router
}

/// Prefixes reserves a l'API : jamais servis par le fallback SPA,
/// un chemin inconnu sous ces prefixes reste un 404 JSON.
const API_PREFIXES: &[&str] = &[
    "/auth",
    "/documents",
    "/intake",
    "/webhooks",
    "/me",
    "/hitl",
    "/entries",
    // #167 : seul le sous-chemin API est réservé, /settings reste la route SPA Réglages.
    "/settings/demo-links",
    "/health",
    "/healthz",
    "/openapi.json",
    "/tenants",
];

async fn serve_frontend(dist: PathBuf, request: Request) -> Response {
    let path = request.uri().path().to_owned();
    let is_api = API_PREFIXES
        .iter()
        .any(|prefix| path == *prefix || path.starts_with(&format!("{prefix}/")));
    if is_api || !matches!(*request.method(), Method::GET | Method::HEAD) {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "not found" }))).into_response();
    }
    let relative = path.trim_start_matches('/');
    let file_exists = !relative.is_empty() && dist.join(relative).is_file();
    // Asset absent (extension presente) : vrai 404, pas le HTML SPA,
    // sinon un JS manquant echouerait en silence dans le navigateur.
    let has_extension = relative
        .rsplit('/')
        .next()
        .is_some_and(|segment| segment.contains('.'));
    if !file_exists && has_extension {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "not found" }))).into_response();
    }
    let service = if file_exists {
        ServeDir::new(&dist).oneshot(request).await
    } else {
        // Route SPA (ou racine) : index.html, le routeur client decide.
        ServeFile::new(dist.join("index.html"))
            .oneshot(request)
            .await
    };
    let mut response = match service {
        Ok(response) => response.map(Body::new),
        Err(_) => return ApiError::internal().into_response(),
    };
    // Assets Vite hashes : immuables. index.html et le reste : revalider
    // a chaque chargement pour prendre les nouveaux deploiements.
    let cache = if path.starts_with("/assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    if path == "/connexion/demo" {
        // Atterrissage du lien de démo (#164) : aucun referrer ne
        // doit fuiter, le fragment est nettoyé côté page avant
        // toute requête.
        response.headers_mut().insert(
            header::REFERRER_POLICY,
            HeaderValue::from_static("no-referrer"),
        );
    }
    response
}

#[derive(Debug)]
struct ApiError {
    status: StatusCode,
    message: Cow<'static, str>,
}

impl ApiError {
    pub(crate) fn new(status: StatusCode, message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }

    fn internal() -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "internal server error")
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(_: sqlx::Error) -> Self {
        Self::internal()
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(json!({ "error": self.message.as_ref() }))).into_response()
    }
}

#[derive(Deserialize)]
struct ListQuery {
    limit: Option<i64>,
    offset: Option<i64>,
    status: Option<String>,
}

/// Libellé serveur d'un motif de file (#153) : codes HITL persistés
/// (`hitl_reasons`) et codes de refus persistés
/// (`proposal_blocked_cases.refusals_json`). Code inconnu : libellé =
/// code, jamais un libellé inventé.
fn queue_reason_label(code: &str) -> &str {
    match code {
        "HUMAN_VALIDATION_REQUIRED" => "Validation humaine requise",
        "LOW_CONFIDENCE" => "Confiance insuffisante",
        "MISSING_E_INVOICE" => "Facture électronique manquante",
        "SUPPLIER_UNKNOWN_NO_TAX_ID" => "Fournisseur sans identifiant fiscal",
        "TAX_ATTESTATION_EXPIRED" => "Attestation fiscale expirée",
        "AMOUNT_OVER_THRESHOLD" => "Montant au-dessus du seuil",
        "UNVERIFIED_TAX_RULE" => "Règle fiscale non vérifiée",
        "ACCOUNT_NOT_IN_CANDIDATES" => "Compte hors candidats",
        "PROPOSAL_UNBALANCED" => "Proposition déséquilibrée",
        "MOBILE_MONEY_SPLIT_UNCERTAIN" => "Ventilation Mobile Money incertaine",
        "EXTRACTION_INCONSISTENT" => "Extraction incohérente",
        "QUALITY_FLAGS_PRESENT" => "Qualité d'extraction insuffisante",
        "CURRENCY_NOT_XOF" => "Devise non XOF",
        "ISSUE_DATE_MISSING" => "Date de facture manquante",
        "ISSUE_DATE_INVALID" => "Date de facture invalide",
        "PACK_NOT_EFFECTIVE_ON_DATE" => "Pack pays non effectif à la date de la pièce",
        "PACK_PROVENANCE_MISMATCH" => "Provenance du pack pays divergente",
        "NO_LINES" => "Aucune ligne extraite",
        "DUPLICATE_LINE_REF" => "Référence de ligne dupliquée",
        "LINE_AMOUNT_MISSING" => "Montant de ligne manquant",
        "LINE_AMOUNT_NOT_POSITIVE" => "Montant de ligne non positif",
        "TOTALS_MISSING" => "Totaux illisibles",
        "TOTALS_INCONSISTENT" => "Totaux incohérents",
        "VAT_NOT_VALIDATED" => "TVA non validée",
        "AIRSI_NOT_VALIDATED" => "AIRSI non validé",
        "ACCOUNT_SUGGESTION_MISSING" => "Suggestion de compte manquante",
        "ACCOUNT_NOT_SELECTED" => "Compte non sélectionné",
        "ACCOUNT_UNKNOWN" => "Compte inconnu",
        "ACCOUNT_NOT_POSTABLE" => "Compte non imputable",
        "ACCOUNT_CLASS_NOT_ALLOWED" => "Classe de compte non autorisée",
        "OVERFLOW" => "Dépassement de capacité sur les montants",
        other => other,
    }
}

/// Libellé court d'un refus qualité (#153, retour revue) : le flag
/// persisté dans le message du moteur distingue les consignes
/// détectées dans la pièce d'un défaut OCR générique. Le libellé
/// mobile ne porte ni code technique ni texte de la pièce ; le
/// message complet reste réservé au desktop/détail. Format strict
/// du moteur uniquement — un flag cité ailleurs ne déclenche rien.
/// Consignes prioritaires si plusieurs flags coexistent.
fn queue_quality_reason_label(message: &str) -> &'static str {
    let Some(flags) = message
        .strip_prefix("Qualité d'extraction insuffisante (")
        .and_then(|rest| rest.strip_suffix(") : montants non validables."))
    else {
        return "Qualité d'extraction insuffisante";
    };
    let flags: Vec<&str> = flags.split(", ").collect();
    if flags.contains(&"TEXT_INSTRUCTIONS_IN_DOCUMENT") {
        return "Consignes détectées dans la pièce";
    }
    for flag in flags {
        let label = match flag {
            "BLURRY" => "Pièce floue",
            "CROPPED" => "Pièce tronquée",
            "MULTI_PAGE_INCOMPLETE" => "Pièce incomplète",
            "HANDWRITTEN" => "Écriture manuscrite",
            "LOW_RESOLUTION" => "Image basse résolution",
            "SUSPECTED_ALTERED" => "Pièce suspectée altérée",
            "NOT_AN_ACCOUNTING_DOCUMENT" => "Document non comptable",
            "UNREADABLE_VALUE" => "Valeur illisible",
            "MISSING_VALUE" => "Valeur manquante",
            "UNREADABLE_AMOUNT" => "Montant illisible",
            _ => continue,
        };
        return label;
    }
    "Qualité d'extraction insuffisante"
}

/// Libellé de file tenant compte du message persisté pour les
/// refus qualité ; les autres codes gardent leur libellé serveur.
fn queue_reason_label_for_message<'a>(code: &'a str, message: &str) -> &'a str {
    if code == "QUALITY_FLAGS_PRESENT" {
        queue_quality_reason_label(message)
    } else {
        queue_reason_label(code)
    }
}

/// Détail persisté d'un motif, lu comme message seulement s'il est
/// une chaîne non vide (notes expertes, notes de vérification).
/// Un détail objet (validation humaine : confiance, lignes) n'est
/// jamais exposé comme message de file.
fn queue_reason_detail_message(detail_json: Option<&str>) -> Option<String> {
    let detail: Value = serde_json::from_str(detail_json?).ok()?;
    detail
        .as_str()
        .map(str::trim)
        .filter(|message| !message.is_empty())
        .map(str::to_owned)
}

/// Motif principal d'un dossier OPEN (#153). La validation humaine
/// systématique est l'étape normale, pas un blocage : son message
/// le dit. Un autre motif bloquant persisté passe devant elle
/// (priorité portée par la requête). Les avertissements non
/// bloquants ne sont jamais le motif principal : ils vivent dans
/// `expert_note`.
fn queue_primary_reason(code: &str, detail_json: Option<&str>) -> Value {
    let message = if code == "HUMAN_VALIDATION_REQUIRED" {
        "Proposition en attente de validation humaine : étape normale, pas un blocage.".to_owned()
    } else {
        queue_reason_detail_message(detail_json)
            .unwrap_or_else(|| format!("{}.", queue_reason_label(code)))
    };
    json!({
        "code": code,
        "label": queue_reason_label_for_message(code, &message),
        "message": message,
    })
}

/// Note experte non bloquante (#153) : premier avertissement
/// persisté du dossier, code et message lus en base (règle et note
/// du moteur, ex. AIRSI) — rien n'est codé en dur ici, et les
/// doublons identiques ne produisent qu'une note (objet unique).
fn queue_expert_note(
    reason_code: &str,
    policy_id: Option<&str>,
    detail_json: Option<&str>,
) -> Value {
    json!({
        "code": policy_id.filter(|id| !id.trim().is_empty()).unwrap_or(reason_code),
        "label": "Note experte non bloquante",
        "message": queue_reason_detail_message(detail_json)
            .unwrap_or_else(|| "Note experte non bloquante.".to_owned()),
    })
}

/// Chaîne persistée non vide, sinon `null` : aucune valeur
/// fabriquée dans le résumé de file.
fn queue_summary_text(value: &Value) -> Option<String> {
    value
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// Date de facture persistée, seulement si `YYYY-MM-DD` réel :
/// distincte de `entry_date`, jamais recopiée depuis elle.
fn queue_summary_invoice_date(value: &Value) -> Option<String> {
    let date = queue_summary_text(value)?;
    let bytes = date.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    let part = |range: std::ops::Range<usize>| date.get(range)?.parse::<u32>().ok();
    let (year, month, day) = (part(0..4)?, part(5..7)?, part(8..10)?);
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return None,
    };
    (1..=days).contains(&day).then_some(date)
}

/// Identité de pièce du résumé (#153), lue dans l'extraction
/// persistée jointe par tenant : v1 = payload brut, v2 = normalisé
/// versionné uniquement (jamais le brut v2, jamais de repli).
/// Fournisseur, référence et date absents ou illisibles = `null`.
fn queue_summary_identity(
    schema_version: Option<&str>,
    payload_json: Option<&str>,
    normalized_json: Option<&str>,
) -> (Option<String>, Option<String>, Option<String>) {
    let parsed =
        |text: Option<&str>| text.and_then(|json| serde_json::from_str::<Value>(json).ok());
    match schema_version {
        Some("1") => {
            let Some(payload) = parsed(payload_json) else {
                return (None, None, None);
            };
            (
                queue_summary_text(&payload["supplier"]["name"]),
                queue_summary_text(&payload["document"]["number"]),
                queue_summary_invoice_date(&payload["document"]["issue_date"]),
            )
        }
        Some("2") => {
            let Some(normalized) = parsed(normalized_json) else {
                return (None, None, None);
            };
            let extraction = &normalized["extraction"];
            (
                queue_summary_text(&extraction["parties"]["supplier"]["legal_name"]),
                queue_summary_text(&extraction["document"]["number"])
                    .or_else(|| queue_summary_text(&extraction["document"]["invoice_reference"])),
                queue_summary_invoice_date(&extraction["document"]["issue_date"]),
            )
        }
        _ => (None, None, None),
    }
}

/// TTC du résumé (#153) : uniquement le total validé persisté avec
/// la proposition en validation humaine (`total_ttc_xof` du motif
/// `HUMAN_VALIDATION_REQUIRED`), en chaîne d'entier. Jamais déduit
/// des totaux d'extraction, des lignes ou d'un OCR non validé :
/// dossier BLOCKED, tâche manuelle ou total absent = `null`.
fn queue_summary_total_ttc(human_detail_json: Option<&str>) -> Option<String> {
    let detail: Value = serde_json::from_str(human_detail_json?).ok()?;
    let total = match &detail["total_ttc_xof"] {
        Value::String(text) => text.trim().parse::<i64>().ok()?,
        Value::Number(number) => number.as_i64()?,
        _ => return None,
    };
    (total > 0).then(|| total.to_string())
}

/// Compteurs de toute la file du tenant (#153), indépendants du
/// filtre `status` et de la pagination.
async fn hitl_queue_counts(pool: &AnyPool, tenant_id: &str) -> Result<(i64, i64), ApiError> {
    let (open, blocked): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT COUNT(*) FROM hitl_tasks t JOIN journal_entries e \
                  ON e.id = t.entry_id AND e.tenant_id = t.tenant_id \
                  WHERE t.tenant_id = $1 AND t.status = 'OPEN' \
                    AND e.status = 'PENDING_HITL'), \
                (SELECT COUNT(*) FROM proposal_blocked_cases \
                  WHERE tenant_id = $1 AND status = 'BLOCKED')",
    )
    .bind(tenant_id)
    .fetch_one(pool)
    .await?;
    Ok((open, blocked))
}

async fn list_tasks(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<ListQuery>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    let limit = query.limit.unwrap_or(50).clamp(1, 100);
    let offset = query.offset.unwrap_or(0).max(0);
    if let Some(status) = &query.status {
        if !matches!(status.as_str(), "OPEN" | "BLOCKED") {
            return Err(bad_request("invalid status"));
        }
    }
    // File HITL (#105, résumé #153) : une seule requête ensembliste
    // pour la page et les compteurs de toute la file. Jointures
    // tenant partout, motifs réduits à un par dossier par fenêtre
    // (motif principal, note experte, total validé) : une ligne par
    // dossier même avec plusieurs motifs ou des doublons, aucun
    // détail par ligne, aucun recalcul, aucun appel IA. Tri OPEN
    // avant BLOCKED puis created_at, id, avant pagination ; le
    // filtre status s'applique avant pagination, les compteurs
    // couvrent toute la file. Un dossier BLOCKED n'a pas
    // d'écriture : entry_id null, jamais d'écriture fictive.
    let rows = sqlx::query(
        "WITH queue AS ( \
           SELECT t.id AS id, t.entry_id AS entry_id, t.created_at AS created_at, \
                  e.entry_date AS entry_date, e.description AS description, \
                  e.confidence_bp AS confidence_bp, 'OPEN' AS status, \
                  0 AS status_rank, tn.country_code AS country, \
                  x.schema_version AS extraction_schema_version, \
                  x.payload_json AS extraction_payload_json, \
                  n.normalized_json AS normalized_json, \
                  pr.reason_code AS primary_reason_code, \
                  pr.detail_json AS primary_detail_json, \
                  er.reason_code AS expert_reason_code, \
                  er.policy_id AS expert_policy_id, \
                  er.detail_json AS expert_detail_json, \
                  hr.detail_json AS human_detail_json, \
                  NULL AS refusals_json \
           FROM hitl_tasks t \
           JOIN tenants tn ON tn.id = t.tenant_id \
           JOIN journal_entries e \
             ON e.id = t.entry_id AND e.tenant_id = t.tenant_id \
           LEFT JOIN extractions x \
             ON x.id = e.extraction_id AND x.tenant_id = e.tenant_id \
           LEFT JOIN extraction_normalized_v2 n \
             ON n.extraction_id = x.id AND n.tenant_id = x.tenant_id \
           LEFT JOIN ( \
             SELECT tenant_id, task_id, reason_code, detail_json, \
                    ROW_NUMBER() OVER (PARTITION BY tenant_id, task_id \
                      ORDER BY CASE WHEN reason_code = 'HUMAN_VALIDATION_REQUIRED' \
                                    THEN 1 ELSE 0 END, id) AS rn \
             FROM hitl_reasons \
             WHERE tenant_id = $1 AND severity = 'BLOCKING' \
           ) pr ON pr.tenant_id = t.tenant_id AND pr.task_id = t.id AND pr.rn = 1 \
           LEFT JOIN ( \
             SELECT tenant_id, task_id, reason_code, policy_id, detail_json, \
                    ROW_NUMBER() OVER (PARTITION BY tenant_id, task_id \
                      ORDER BY policy_id, detail_json, id) AS rn \
             FROM hitl_reasons \
             WHERE tenant_id = $1 AND severity = 'WARNING' \
           ) er ON er.tenant_id = t.tenant_id AND er.task_id = t.id AND er.rn = 1 \
           LEFT JOIN ( \
             SELECT tenant_id, task_id, detail_json, \
                    ROW_NUMBER() OVER (PARTITION BY tenant_id, task_id \
                      ORDER BY id) AS rn \
             FROM hitl_reasons \
             WHERE tenant_id = $1 \
               AND reason_code = 'HUMAN_VALIDATION_REQUIRED' \
           ) hr ON hr.tenant_id = t.tenant_id AND hr.task_id = t.id AND hr.rn = 1 \
           WHERE t.tenant_id = $1 AND t.status = 'OPEN' AND e.status = 'PENDING_HITL' \
           UNION ALL \
           SELECT b.id, b.linked_entry_id, b.created_at, b.entry_date, \
                  b.description, b.confidence_bp, 'BLOCKED', \
                  1, tn.country_code, \
                  x.schema_version, x.payload_json, n.normalized_json, \
                  NULL, NULL, NULL, NULL, NULL, NULL, b.refusals_json \
           FROM proposal_blocked_cases b \
           JOIN tenants tn ON tn.id = b.tenant_id \
           LEFT JOIN extractions x \
             ON x.id = b.extraction_id AND x.tenant_id = b.tenant_id \
           LEFT JOIN extraction_normalized_v2 n \
             ON n.extraction_id = x.id AND n.tenant_id = x.tenant_id \
           WHERE b.tenant_id = $1 AND b.status = 'BLOCKED' \
         ), counts AS ( \
           SELECT COALESCE(SUM(CASE WHEN status = 'OPEN' THEN 1 ELSE 0 END), 0) \
                    AS open_count, \
                  COALESCE(SUM(CASE WHEN status = 'BLOCKED' THEN 1 ELSE 0 END), 0) \
                    AS blocked_count \
           FROM queue \
         ), page AS ( \
           SELECT * FROM queue \
           WHERE ($2 IS NULL OR status = $2) \
           ORDER BY status_rank, created_at, id LIMIT $3 OFFSET $4 \
         ) \
         SELECT counts.open_count AS open_count, \
                counts.blocked_count AS blocked_count, page.* \
         FROM counts LEFT JOIN page ON 1 = 1 \
         ORDER BY page.status_rank, page.created_at, page.id",
    )
    .bind(&principal.tenant_id)
    .bind(query.status.as_deref())
    .bind(limit)
    .bind(offset)
    .fetch_all(&state.pool)
    .await?;
    // La jointure externe sur les compteurs renvoie toujours au
    // moins une ligne : page vide = compteurs seuls, tâches [].
    let (open_count, blocked_count) = match rows.first() {
        Some(row) => (
            row.try_get::<i64, _>("open_count")?,
            row.try_get::<i64, _>("blocked_count")?,
        ),
        None => (0, 0),
    };
    let mut tasks = Vec::new();
    for row in &rows {
        let Some(id) = row.try_get::<Option<String>, _>("id")? else {
            continue;
        };
        let status = row.try_get::<String, _>("status")?;
        let (supplier_name, invoice_reference, invoice_date) = queue_summary_identity(
            row.try_get::<Option<String>, _>("extraction_schema_version")?
                .as_deref(),
            row.try_get::<Option<String>, _>("extraction_payload_json")?
                .as_deref(),
            row.try_get::<Option<String>, _>("normalized_json")?
                .as_deref(),
        );
        // Motif principal : OPEN = motif bloquant persisté (la
        // validation humaine normale si aucun autre) ; BLOCKED =
        // premier refus persisté, message tel quel (code de flag
        // inclus, sans texte de la pièce). Aucun motif = null.
        let primary_reason = if status == "BLOCKED" {
            row.try_get::<Option<String>, _>("refusals_json")?
                .and_then(|text| serde_json::from_str::<Value>(&text).ok())
                .and_then(|refusals| {
                    refusals.as_array().and_then(|items| {
                        items.iter().find_map(|refusal| {
                            let code = refusal["code"].as_str()?;
                            let message = refusal["message"]
                                .as_str()
                                .map(str::trim)
                                .filter(|message| !message.is_empty())
                                .map(str::to_owned)
                                .unwrap_or_else(|| format!("{}.", queue_reason_label(code)));
                            Some(json!({
                                "code": code,
                                "label": queue_reason_label_for_message(code, &message),
                                "message": message,
                            }))
                        })
                    })
                })
        } else {
            row.try_get::<Option<String>, _>("primary_reason_code")?
                .map(|code| {
                    queue_primary_reason(
                        &code,
                        row.try_get::<Option<String>, _>("primary_detail_json")
                            .ok()
                            .flatten()
                            .as_deref(),
                    )
                })
        };
        let expert_note =
            row.try_get::<Option<String>, _>("expert_reason_code")?
                .map(|reason_code| {
                    queue_expert_note(
                        &reason_code,
                        row.try_get::<Option<String>, _>("expert_policy_id")
                            .ok()
                            .flatten()
                            .as_deref(),
                        row.try_get::<Option<String>, _>("expert_detail_json")
                            .ok()
                            .flatten()
                            .as_deref(),
                    )
                });
        tasks.push(json!({
            "id": id,
            "entry_id": row.try_get::<Option<String>, _>("entry_id")?,
            "created_at": row.try_get::<String, _>("created_at")?,
            "entry_date": row.try_get::<Option<String>, _>("entry_date")?,
            "description": row.try_get::<String, _>("description")?,
            "confidence_bp": row.try_get::<Option<i32>, _>("confidence_bp")?,
            "status": status,
            "summary": {
                "supplier_name": supplier_name,
                "invoice_reference": invoice_reference,
                "invoice_date": invoice_date,
                "total_ttc_xof": queue_summary_total_ttc(
                    row.try_get::<Option<String>, _>("human_detail_json")?
                        .as_deref(),
                ),
                "country": row.try_get::<String, _>("country")?,
                "primary_reason": primary_reason,
                "expert_note": expert_note,
            },
        }));
    }
    Ok(Json(json!({
        "tasks": tasks,
        "counts": {
            "open": open_count,
            "blocked": blocked_count,
            "total": open_count + blocked_count,
        },
    })))
}

async fn count_tasks(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    let (open, blocked) = hitl_queue_counts(&state.pool, &principal.tenant_id).await?;
    Ok(Json(json!({
        "count": open + blocked,
        "open": open,
        "blocked": blocked,
    })))
}

async fn task_detail(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    let Some(row) = task_row(&state.pool, &principal.tenant_id, &task_id).await? else {
        // Dossier BLOCKED (#105) : même file, même détail, sans écriture.
        return blocked_task_detail(&state, &principal.tenant_id, &task_id).await;
    };
    let entry_id: String = row.try_get("entry_id")?;
    let extraction_id: Option<String> = row.try_get("extraction_id")?;
    let extraction_json: Option<String> = row.try_get("payload_json")?;
    let extraction = extraction_json
        .as_deref()
        .and_then(|value| serde_json::from_str::<Value>(value).ok())
        .map(|payload| {
            let normalized = row
                .try_get::<Option<String>, _>("normalized_json")
                .ok()
                .flatten()
                .and_then(|json| serde_json::from_str::<Value>(&json).ok());
            ingestion::consumer_payload(
                row.try_get::<Option<String>, _>("extraction_schema_version")
                    .ok()
                    .flatten()
                    .as_deref()
                    .unwrap_or("1"),
                &payload,
                normalized.as_ref(),
            )
        });
    let extraction_state =
        extraction_state_from_row(&row, state.country_pack_resolver().map(|r| &**r));
    let tax_context = row
        .try_get::<Option<String>, _>("tax_context_json")?
        .and_then(|value| serde_json::from_str::<Value>(&value).ok());
    // Proposition #92 : le detail HITL expose la suggestion persistee et
    // la proposition recalculee depuis l'extraction immuable, pour que
    // l'ecran #93 affiche piece, candidats, ecriture et totaux sans
    // repasser par le suivi d'upload. Les taches historiques sans
    // suggestion Vertex gardent leurs imputation_runs et des champs null.
    let imputation_suggestion = match extraction_id.as_deref() {
        Some(id) => suggestions::load(&state.pool, &principal.tenant_id, id).await?,
        None => None,
    };
    let entry_proposal = match (
        tax_context.as_ref(),
        extraction.as_ref(),
        imputation_suggestion.as_ref(),
    ) {
        (Some(context), Some(payload), Some(suggestion))
            if context["source"] == "AI_PROPOSAL" && extraction_state.approvable =>
        {
            match context["country"].as_str() {
                Some("CI") => ingestion::entry_proposal_json_for_pack_resolver(
                    payload,
                    suggestion,
                    CountryCode::Ci,
                    ingestion::recorded_provenance(
                        context["pack_id"].as_str(),
                        context["pack_version"].as_str(),
                        context["content_hash"].as_str(),
                    )
                    .as_ref(),
                    state.country_pack_resolver().map(|r| &**r),
                ),
                Some("TG") => ingestion::entry_proposal_json_for_pack_resolver(
                    payload,
                    suggestion,
                    CountryCode::Tg,
                    ingestion::recorded_provenance(
                        context["pack_id"].as_str(),
                        context["pack_version"].as_str(),
                        context["content_hash"].as_str(),
                    )
                    .as_ref(),
                    state.country_pack_resolver().map(|r| &**r),
                ),
                _ => None,
            }
        }
        _ => None,
    };
    let entry_proposal = if extraction_state.approvable {
        entry_proposal
    } else {
        Some(ingestion::refused_proposal_json(
            extraction_state
                .error
                .as_deref()
                .unwrap_or("extraction invalide"),
        ))
    };
    let line_rows = sqlx::query(
        "SELECT l.line_no, l.account_code, l.debit, l.credit, l.line_role, \
         l.third_party_id, l.label, l.tax_rule_id \
         FROM journal_lines l WHERE l.tenant_id = $1 AND l.entry_id = $2 ORDER BY l.line_no",
    )
    .bind(&principal.tenant_id)
    .bind(&entry_id)
    .fetch_all(&state.pool)
    .await?;
    let lines = line_rows
        .iter()
        .map(|line| {
            Ok(json!({
                "line_no": line.try_get::<i32, _>("line_no")?,
                "account_code": line.try_get::<String, _>("account_code")?,
                "debit": line.try_get::<i64, _>("debit")?.to_string(),
                "credit": line.try_get::<i64, _>("credit")?.to_string(),
                "line_role": line.try_get::<String, _>("line_role")?,
                "third_party_id": line.try_get::<Option<String>, _>("third_party_id")?,
                "label": line.try_get::<Option<String>, _>("label")?,
                "tax_rule_id": line.try_get::<Option<String>, _>("tax_rule_id")?,
            }))
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;
    let reason_rows = sqlx::query(
        "SELECT r.reason_code, r.severity, r.policy_id, r.detail_json \
         FROM hitl_reasons r WHERE r.tenant_id = $1 AND r.task_id = $2 ORDER BY r.id",
    )
    .bind(&principal.tenant_id)
    .bind(&task_id)
    .fetch_all(&state.pool)
    .await?;
    let reasons = reason_rows
        .iter()
        .map(|reason| {
            let detail: Option<String> = reason.try_get("detail_json")?;
            Ok(json!({
                "reason_code": reason.try_get::<String, _>("reason_code")?,
                "severity": reason.try_get::<String, _>("severity")?,
                "policy_id": reason.try_get::<Option<String>, _>("policy_id")?,
                "detail": detail.and_then(|value| serde_json::from_str::<Value>(&value).ok()),
            }))
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;
    let imputation_rows = sqlx::query(
        "SELECT r.line_ref, r.candidates_json, r.selected_code, r.confidence_bp, \
         r.model, r.prompt_version, r.output_json, r.created_at \
         FROM imputation_runs r WHERE r.tenant_id = $1 AND r.entry_id = $2 ORDER BY r.created_at, r.id",
    )
    .bind(&principal.tenant_id)
    .bind(&entry_id)
    .fetch_all(&state.pool)
    .await?;
    let imputation = imputation_rows
        .iter()
        .map(|run| {
            let candidates: String = run.try_get("candidates_json")?;
            let output: String = run.try_get("output_json")?;
            Ok(json!({
                "line_ref": run.try_get::<String, _>("line_ref")?,
                "candidates": serde_json::from_str::<Value>(&candidates).unwrap_or(Value::Null),
                "selected_code": run.try_get::<Option<String>, _>("selected_code")?,
                "confidence_bp": run.try_get::<Option<i32>, _>("confidence_bp")?,
                "model": run.try_get::<String, _>("model")?,
                "prompt_version": run.try_get::<String, _>("prompt_version")?,
                "decision": serde_json::from_str::<Value>(&output).unwrap_or(Value::Null),
                "created_at": run.try_get::<String, _>("created_at")?,
            }))
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;
    Ok(Json(json!({
        "task": {
            "id": task_id,
            "entry_id": entry_id,
            "document_id": row.try_get::<Option<String>, _>("document_id")?,
            "status": row.try_get::<String, _>("status")?,
            "created_at": row.try_get::<String, _>("created_at")?,
            "resolved_by": row.try_get::<Option<String>, _>("resolved_by")?,
            "resolved_at": row.try_get::<Option<String>, _>("resolved_at")?,
            "resolution_note": row.try_get::<Option<String>, _>("resolution_note")?,
        },
        "entry": {
            "status": row.try_get::<String, _>("entry_status")?,
            "entry_date": row.try_get::<String, _>("entry_date")?,
            "description": row.try_get::<String, _>("description")?,
            "confidence_bp": row.try_get::<Option<i32>, _>("confidence_bp")?,
            "tax_context": tax_context,
        },
        "extraction": extraction,
        "extraction_state": extraction_state.to_json(),
        "imputation": imputation,
        "imputation_suggestion": imputation_suggestion,
        "entry_proposal": entry_proposal,
        "reasons": reasons,
        "lines": lines,
    })))
}

async fn blocked_case_row(
    pool: &AnyPool,
    tenant_id: &str,
    case_id: &str,
) -> Result<Option<sqlx::any::AnyRow>, ApiError> {
    Ok(sqlx::query(
        "SELECT id, document_id, extraction_id, status, description, entry_date, \
         refusals_json, confidence_bp, created_at, resolved_by, resolved_at, \
         resolution_note, linked_entry_id, linked_task_id \
         FROM proposal_blocked_cases WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(case_id)
    .fetch_optional(pool)
    .await?)
}

/// Détail d'un dossier BLOCKED (#105) dans la file HITL : statut,
/// pièce et raisons ; `entry` null et aucune ligne tant qu'aucune
/// proposition liée n'existe — pas d'écriture fictive.
async fn blocked_task_detail(
    state: &AppState,
    tenant_id: &str,
    case_id: &str,
) -> Result<Json<Value>, ApiError> {
    let row = blocked_case_row(&state.pool, tenant_id, case_id)
        .await?
        .ok_or_else(not_found)?;
    let extraction_id: String = row.try_get("extraction_id")?;
    // Pièces persistées de l'extraction (#138) : même enveloppe
    // consommateur et même extraction_state que le détail normal,
    // pour que l'écran BLOCKED lise le contrat courant. Le contexte
    // fiscal n'est contrôlé que si une écriture liée existe : un
    // dossier sans écriture n'a pas de contexte à valider.
    let parts_row = sqlx::query(
        "SELECT x.payload_json, x.schema_version AS extraction_schema_version, \
                x.pack_id, x.pack_version, x.content_hash, n.normalized_json, \
                n.record_schema_version, n.fragment_pack_id, \
                n.fragment_pack_version, n.fragment_content_hash, \
                tn.country_code AS tenant_country_code, \
                e.tax_context_json \
         FROM extractions x \
         JOIN tenants tn ON tn.id = x.tenant_id \
         LEFT JOIN extraction_normalized_v2 n \
           ON n.extraction_id = x.id AND n.tenant_id = x.tenant_id \
         LEFT JOIN journal_entries e \
           ON e.tenant_id = x.tenant_id AND e.id = $3 \
         WHERE x.tenant_id = $1 AND x.id = $2",
    )
    .bind(tenant_id)
    .bind(&extraction_id)
    .bind(row.try_get::<Option<String>, _>("linked_entry_id")?)
    .fetch_optional(&state.pool)
    .await?;
    let part = |name: &str| {
        parts_row
            .as_ref()
            .and_then(|r| r.try_get::<Option<String>, _>(name).ok().flatten())
    };
    let extraction = part("payload_json")
        .as_deref()
        .and_then(|value| serde_json::from_str::<Value>(value).ok())
        .map(|payload| {
            let normalized = part("normalized_json")
                .as_deref()
                .and_then(|json| serde_json::from_str::<Value>(json).ok());
            ingestion::consumer_payload(
                part("extraction_schema_version").as_deref().unwrap_or("1"),
                &payload,
                normalized.as_ref(),
            )
        });
    let linked_entry_id: Option<String> = row.try_get("linked_entry_id")?;
    let tax_context_json = part("tax_context_json");
    let extraction_state = ingestion::validate_persisted_extraction(
        &ingestion::PersistedExtractionParts {
            extraction_id: Some(&extraction_id),
            schema_version: part("extraction_schema_version").as_deref(),
            payload_json: part("payload_json").as_deref(),
            pack_id: part("pack_id").as_deref(),
            pack_version: part("pack_version").as_deref(),
            content_hash: part("content_hash").as_deref(),
            normalized_json: part("normalized_json").as_deref(),
            record_schema_version: part("record_schema_version").as_deref(),
            fragment_pack_id: part("fragment_pack_id").as_deref(),
            fragment_pack_version: part("fragment_pack_version").as_deref(),
            fragment_content_hash: part("fragment_content_hash").as_deref(),
            tenant_country_code: part("tenant_country_code").as_deref(),
            entry_tax_context_json: linked_entry_id
                .as_ref()
                .map(|_| tax_context_json.as_deref()),
        },
        state.country_pack_resolver().map(|r| &**r),
    );
    let imputation_suggestion = suggestions::load(&state.pool, tenant_id, &extraction_id).await?;
    let refusals: Value = row
        .try_get::<String, _>("refusals_json")
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_else(|| json!([]));
    let reasons = refusals
        .as_array()
        .map(|items| {
            items
                .iter()
                .map(|refusal| {
                    json!({
                        "reason_code": refusal["code"],
                        "severity": "BLOCKING",
                        "policy_id": "ADR_001_BLOCKED",
                        "detail": {
                            "message": refusal["message"],
                            "line_ref": refusal["line_ref"],
                        },
                    })
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let (entry, lines) = match &linked_entry_id {
        Some(entry_id) => {
            let entry_row = sqlx::query(
                "SELECT status, entry_date, description, confidence_bp, tax_context_json \
                 FROM journal_entries WHERE tenant_id = $1 AND id = $2",
            )
            .bind(tenant_id)
            .bind(entry_id)
            .fetch_optional(&state.pool)
            .await?;
            let entry = entry_row
                .map(|entry| {
                    Ok::<Value, sqlx::Error>(json!({
                        "status": entry.try_get::<String, _>("status")?,
                        "entry_date": entry.try_get::<String, _>("entry_date")?,
                        "description": entry.try_get::<String, _>("description")?,
                        "confidence_bp": entry.try_get::<Option<i32>, _>("confidence_bp")?,
                        "tax_context": entry
                            .try_get::<Option<String>, _>("tax_context_json")?
                            .and_then(|text| serde_json::from_str::<Value>(&text).ok()),
                    }))
                })
                .transpose()?;
            let line_rows = sqlx::query(
                "SELECT line_no, account_code, debit, credit, line_role, \
                 third_party_id, label, tax_rule_id FROM journal_lines \
                 WHERE tenant_id = $1 AND entry_id = $2 ORDER BY line_no",
            )
            .bind(tenant_id)
            .bind(entry_id)
            .fetch_all(&state.pool)
            .await?;
            let lines = line_rows
                .iter()
                .map(|line| {
                    Ok::<Value, sqlx::Error>(json!({
                        "line_no": line.try_get::<i32, _>("line_no")?,
                        "account_code": line.try_get::<String, _>("account_code")?,
                        "debit": line.try_get::<i64, _>("debit")?.to_string(),
                        "credit": line.try_get::<i64, _>("credit")?.to_string(),
                        "line_role": line.try_get::<String, _>("line_role")?,
                        "third_party_id": line.try_get::<Option<String>, _>("third_party_id")?,
                        "label": line.try_get::<Option<String>, _>("label")?,
                        "tax_rule_id": line.try_get::<Option<String>, _>("tax_rule_id")?,
                    }))
                })
                .collect::<Result<Vec<_>, sqlx::Error>>()?;
            (entry, lines)
        }
        None => (None, Vec::new()),
    };
    Ok(Json(json!({
        "task": {
            "id": case_id,
            "entry_id": linked_entry_id,
            "document_id": row.try_get::<String, _>("document_id")?,
            "status": row.try_get::<String, _>("status")?,
            "created_at": row.try_get::<String, _>("created_at")?,
            "resolved_by": row.try_get::<Option<String>, _>("resolved_by")?,
            "resolved_at": row.try_get::<Option<String>, _>("resolved_at")?,
            "resolution_note": row.try_get::<Option<String>, _>("resolution_note")?,
            "linked_task_id": row.try_get::<Option<String>, _>("linked_task_id")?,
        },
        "entry": entry,
        "extraction": extraction,
        "extraction_state": extraction_state.to_json(),
        "imputation": [],
        "imputation_suggestion": imputation_suggestion,
        "entry_proposal": {
            "status": "REFUSED",
            "lines": [],
            "refusals": refusals,
        },
        "reasons": reasons,
        "lines": lines,
    })))
}

/// Lecture des entrees `audit_log` liees a une tache HITL (issue #73).
///
/// Exige le scope read. La tache doit appartenir au tenant du jeton
/// (404 sinon, comme `task_detail`) : le filtrage tenant est fait cote
/// serveur, jamais cote client. Renvoie les entrees de resolution
/// (`HITL_TASK`, `entity_id` = tache) et, pour une correction d'ecriture
/// deja postee, l'entree `CORRECT_POSTED_VIA_REVERSAL` (`JOURNAL_ENTRY`,
/// `task_id` dans `detail_json`). Tri chronologique.
async fn task_audit(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    if task_row(&state.pool, &principal.tenant_id, &task_id)
        .await?
        .is_none()
        && blocked_case_row(&state.pool, &principal.tenant_id, &task_id)
            .await?
            .is_none()
    {
        return Err(not_found());
    }
    // `detail_json` est du TEXT dans les deux bases : la liaison avec une
    // entree JOURNAL_ENTRY passe par une recherche de sous-chaine sur le
    // `task_id` serialise. Les caracteres speciaux LIKE du `task_id`
    // sont echappes pour ne jamais elargir la recherche.
    let escaped_task_id = task_id
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    let detail_pattern = format!("%\"task_id\":\"{escaped_task_id}\"%");
    let rows = sqlx::query(
        "SELECT id, actor, action, entity, entity_id, detail_json, at FROM audit_log \
         WHERE tenant_id = $1 AND ((entity = 'HITL_TASK' AND entity_id = $2) \
         OR (entity = 'JOURNAL_ENTRY' AND detail_json LIKE $3 ESCAPE '\\')) \
         ORDER BY at ASC, CASE action WHEN 'SEND_TO_HITL' THEN 0 \
         WHEN 'SEND_TO_BLOCKED' THEN 0 WHEN 'REPLAY_BLOCKED' THEN 1 \
         WHEN 'SOURCE_CORRECTED' THEN 2 WHEN 'REPLAY_SUCCEEDED' THEN 3 \
         ELSE 4 END, id ASC",
    )
    .bind(&principal.tenant_id)
    .bind(&task_id)
    .bind(&detail_pattern)
    .fetch_all(&state.pool)
    .await?;
    let entries = rows
        .iter()
        .map(|row| {
            let detail: Option<String> = row.try_get("detail_json")?;
            Ok(json!({
                "id": row.try_get::<String, _>("id")?,
                "action": row.try_get::<String, _>("action")?,
                "actor": row.try_get::<String, _>("actor")?,
                "entity": row.try_get::<String, _>("entity")?,
                "entity_id": row.try_get::<String, _>("entity_id")?,
                "detail": detail.and_then(|value| serde_json::from_str::<Value>(&value).ok()),
                "at": row.try_get::<String, _>("at")?,
            }))
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;
    Ok(Json(json!({ "task_id": task_id, "entries": entries })))
}

async fn task_row(
    pool: &AnyPool,
    tenant_id: &str,
    task_id: &str,
) -> Result<Option<sqlx::any::AnyRow>, sqlx::Error> {
    sqlx::query(TASK_DETAIL_QUERY)
        .bind(tenant_id)
        .bind(task_id)
        .fetch_optional(pool)
        .await
}

async fn task_row_tx(
    tx: &mut Transaction<'_, Any>,
    tenant_id: &str,
    task_id: &str,
) -> Result<Option<sqlx::any::AnyRow>, sqlx::Error> {
    sqlx::query(TASK_DETAIL_QUERY)
        .bind(tenant_id)
        .bind(task_id)
        .fetch_optional(&mut **tx)
        .await
}

const TASK_DETAIL_QUERY: &str =
    "SELECT t.id, t.entry_id, t.document_id, t.status, t.created_at, t.resolved_by, \
     t.resolved_at, t.resolution_note, e.status AS entry_status, e.entry_date, \
     e.description, e.confidence_bp, e.extraction_id, e.tax_context_json, x.payload_json, x.schema_version AS extraction_schema_version, x.pack_id, x.pack_version, x.content_hash, n.normalized_json, n.record_schema_version, n.fragment_pack_id, n.fragment_pack_version, n.fragment_content_hash, tn.country_code AS tenant_country_code \
     FROM hitl_tasks t \
     JOIN tenants tn ON tn.id = t.tenant_id \
     JOIN journal_entries e ON e.id = t.entry_id AND e.tenant_id = t.tenant_id \
     LEFT JOIN extractions x ON x.id = e.extraction_id AND x.tenant_id = e.tenant_id \
     LEFT JOIN extraction_normalized_v2 n ON n.extraction_id = x.id AND n.tenant_id = x.tenant_id \
     WHERE t.tenant_id = $1 AND t.id = $2";

/// État d'extraction d'une ligne tâche (#138) : même validateur
/// pour détail, écran et approve/correct.
fn extraction_state_from_row(
    row: &sqlx::any::AnyRow,
    resolver: Option<&core_accounting::country_pack::CountryPackResolver>,
) -> ingestion::ExtractionState {
    let get = |name: &str| row.try_get::<Option<String>, _>(name).ok().flatten();
    let extraction_id = get("extraction_id");
    let schema_version = get("extraction_schema_version");
    let payload_json = get("payload_json");
    let pack_id = get("pack_id");
    let pack_version = get("pack_version");
    let content_hash = get("content_hash");
    let normalized_json = get("normalized_json");
    let record_schema_version = get("record_schema_version");
    let fragment_pack_id = get("fragment_pack_id");
    let fragment_pack_version = get("fragment_pack_version");
    let fragment_content_hash = get("fragment_content_hash");
    let tenant_country_code = get("tenant_country_code");
    let tax_context_json = get("tax_context_json");
    ingestion::validate_persisted_extraction(
        &ingestion::PersistedExtractionParts {
            extraction_id: extraction_id.as_deref(),
            schema_version: schema_version.as_deref(),
            payload_json: payload_json.as_deref(),
            pack_id: pack_id.as_deref(),
            pack_version: pack_version.as_deref(),
            content_hash: content_hash.as_deref(),
            normalized_json: normalized_json.as_deref(),
            record_schema_version: record_schema_version.as_deref(),
            fragment_pack_id: fragment_pack_id.as_deref(),
            fragment_pack_version: fragment_pack_version.as_deref(),
            fragment_content_hash: fragment_content_hash.as_deref(),
            tenant_country_code: tenant_country_code.as_deref(),
            // Écriture liée à une extraction : contexte fiscal
            // contrôlé. Sans extraction (manuel), aucun contrôle.
            entry_tax_context_json: extraction_id.as_ref().map(|_| tax_context_json.as_deref()),
        },
        resolver,
    )
}

/// #138 : approbation/correction bloquées si l'état backend dit
/// non approuvable (v2 incomplet/incohérent). Manuel sans OCR et
/// v1 approuvables. Rejet toujours possible.
fn ensure_extraction_approvable(
    row: &sqlx::any::AnyRow,
    resolver: Option<&core_accounting::country_pack::CountryPackResolver>,
) -> Result<(), ApiError> {
    let state = extraction_state_from_row(row, resolver);
    if state.approvable {
        Ok(())
    } else {
        Err(ApiError::new(
            StatusCode::CONFLICT,
            format!(
                "{}, approbation bloquée",
                state
                    .error
                    .unwrap_or_else(|| "extraction invalide".to_owned())
            ),
        ))
    }
}

async fn approve_task(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
    Json(request): Json<ResolutionRequest>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
    // BLOCKED (#105) : jamais approuvable, même par l'API.
    if blocked_case_row(&state.pool, &principal.tenant_id, &task_id)
        .await?
        .is_some()
    {
        return Err(conflict(
            "blocked proposal cannot be approved; fix the source and replay",
        ));
    }
    let mut tx = state.pool.begin().await?;
    if let Some(task) = task_row_tx(&mut tx, &principal.tenant_id, &task_id).await? {
        ensure_extraction_approvable(&task, state.country_pack_resolver().map(|r| &**r))?;
    }
    let entry_id = open_pending_entry(&mut tx, &principal.tenant_id, &task_id).await?;
    sqlx::query(
        "UPDATE hitl_tasks SET status = 'APPROVED', resolved_by = $1, \
         resolved_at = CAST(CURRENT_TIMESTAMP AS TEXT), resolution_note = $2 \
         WHERE tenant_id = $3 AND id = $4 AND status = 'OPEN'",
    )
    .bind(&principal.actor_id)
    .bind(&request.note)
    .bind(&principal.tenant_id)
    .bind(&task_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE journal_entries SET status = 'POSTED', posted_at = CAST(CURRENT_TIMESTAMP AS TEXT) \
         WHERE tenant_id = $1 AND id = $2 AND status = 'PENDING_HITL'",
    )
    .bind(&principal.tenant_id)
    .bind(&entry_id)
    .execute(&mut *tx)
    .await?;
    // #184 : recalcul borné des suggestions dans la même
    // transaction (relevé importé avant la comptabilisation).
    crate::reconciliation::recalculate_for_posted_entry_tx(
        &mut tx,
        &principal.tenant_id,
        &entry_id,
        &ingestion::now_iso(),
    )
    .await
    .map_err(|_| ApiError::internal())?;
    write_audit(
        &mut tx,
        &principal,
        "APPROVE",
        "HITL_TASK",
        &task_id,
        json!({ "entry_id": entry_id, "note": request.note }),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(
        json!({ "task_id": task_id, "entry_id": entry_id, "status": "POSTED" }),
    ))
}

async fn reject_task(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
    Json(request): Json<ResolutionRequest>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
    // Dossier BLOCKED (#105) : rejet avec motif obligatoire,
    // journalisé (motif, acteur, date), sans comptabilisation.
    // Terminal pour ce dossier ; seul un rejeu explicite crée la suite.
    if let Some(case) = blocked_case_row(&state.pool, &principal.tenant_id, &task_id).await? {
        let note = request
            .note
            .as_deref()
            .map(str::trim)
            .filter(|note| !note.is_empty())
            .ok_or_else(|| bad_request("rejection reason is required for a blocked proposal"))?;
        if case.try_get::<String, _>("status")? != "BLOCKED" {
            return Err(conflict("blocked case is already resolved"));
        }
        let mut tx = state.pool.begin().await?;
        let updated = sqlx::query(
            "UPDATE proposal_blocked_cases \
             SET status = 'REJECTED', resolved_by = $1, \
                 resolved_at = CAST(CURRENT_TIMESTAMP AS TEXT), resolution_note = $2 \
             WHERE tenant_id = $3 AND id = $4 AND status = 'BLOCKED'",
        )
        .bind(&principal.actor_id)
        .bind(note)
        .bind(&principal.tenant_id)
        .bind(&task_id)
        .execute(&mut *tx)
        .await?;
        if updated.rows_affected() == 0 {
            return Err(conflict("blocked case is already resolved"));
        }
        write_audit(
            &mut tx,
            &principal,
            "REJECT_BLOCKED",
            "HITL_TASK",
            &task_id,
            json!({ "note": note, "document_id": case.try_get::<String, _>("document_id")? }),
        )
        .await?;
        tx.commit().await?;
        return Ok(Json(json!({
            "task_id": task_id,
            "entry_id": Value::Null,
            "status": "REJECTED",
        })));
    }
    let mut tx = state.pool.begin().await?;
    let entry_id = open_pending_entry(&mut tx, &principal.tenant_id, &task_id).await?;
    sqlx::query(
        "UPDATE hitl_tasks SET status = 'REJECTED', resolved_by = $1, \
         resolved_at = CAST(CURRENT_TIMESTAMP AS TEXT), resolution_note = $2 \
         WHERE tenant_id = $3 AND id = $4 AND status = 'OPEN'",
    )
    .bind(&principal.actor_id)
    .bind(&request.note)
    .bind(&principal.tenant_id)
    .bind(&task_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE journal_entries SET status = 'REJECTED' \
         WHERE tenant_id = $1 AND id = $2 AND status = 'PENDING_HITL'",
    )
    .bind(&principal.tenant_id)
    .bind(&entry_id)
    .execute(&mut *tx)
    .await?;
    write_audit(
        &mut tx,
        &principal,
        "REJECT",
        "HITL_TASK",
        &task_id,
        json!({ "entry_id": entry_id, "note": request.note }),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(
        json!({ "task_id": task_id, "entry_id": entry_id, "status": "REJECTED" }),
    ))
}

async fn correct_task(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
    Json(request): Json<CorrectionRequest>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
    // BLOCKED (#105) : jamais corrigeable en l'état, même par l'API.
    if blocked_case_row(&state.pool, &principal.tenant_id, &task_id)
        .await?
        .is_some()
    {
        return Err(conflict(
            "blocked proposal cannot be corrected; fix the source and replay",
        ));
    }
    validate_lines(&request.lines)?;
    let mut tx = state.pool.begin().await?;
    let task = task_row_tx(&mut tx, &principal.tenant_id, &task_id)
        .await?
        .ok_or_else(not_found)?;
    let entry_id: String = task.try_get("entry_id")?;
    let task_status: String = task.try_get("status")?;
    let entry_status: String = task.try_get("entry_status")?;
    validate_accounts(&mut tx, &principal.tenant_id, &request.lines).await?;
    let before = load_lines(&mut tx, &principal.tenant_id, &entry_id).await?;

    if task_status == "OPEN" && entry_status == "PENDING_HITL" {
        ensure_extraction_approvable(&task, state.country_pack_resolver().map(|r| &**r))?;
        sqlx::query("DELETE FROM journal_lines WHERE tenant_id = $1 AND entry_id = $2")
            .bind(&principal.tenant_id)
            .bind(&entry_id)
            .execute(&mut *tx)
            .await?;
        insert_lines(&mut tx, &principal.tenant_id, &entry_id, &request.lines).await?;
        sqlx::query(
            "UPDATE hitl_tasks SET status = 'CORRECTED', resolved_by = $1, \
             resolved_at = CAST(CURRENT_TIMESTAMP AS TEXT), resolution_note = $2 \
             WHERE tenant_id = $3 AND id = $4 AND status = 'OPEN'",
        )
        .bind(&principal.actor_id)
        .bind(&request.note)
        .bind(&principal.tenant_id)
        .bind(&task_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "UPDATE journal_entries SET status = 'POSTED', posted_at = CAST(CURRENT_TIMESTAMP AS TEXT) \
             WHERE tenant_id = $1 AND id = $2 AND status = 'PENDING_HITL'",
        )
        .bind(&principal.tenant_id)
        .bind(&entry_id)
        .execute(&mut *tx)
        .await?;
        // #184 : recalcul borné, même transaction.
        crate::reconciliation::recalculate_for_posted_entry_tx(
            &mut tx,
            &principal.tenant_id,
            &entry_id,
            &ingestion::now_iso(),
        )
        .await
        .map_err(|_| ApiError::internal())?;
        write_audit(
            &mut tx,
            &principal,
            "CORRECT",
            "HITL_TASK",
            &task_id,
            json!({ "entry_id": entry_id, "note": request.note, "before": before, "after": request.lines }),
        )
        .await?;
        tx.commit().await?;
        return Ok(Json(json!({
            "task_id": task_id,
            "entry_id": entry_id,
            "status": "POSTED",
            "reversal_entry_id": Value::Null,
            "replacement_entry_id": Value::Null,
        })));
    }

    if entry_status != "POSTED" || !matches!(task_status.as_str(), "APPROVED" | "CORRECTED") {
        return Err(conflict("task is not in a correctable state"));
    }
    let reversal_id = Uuid::new_v4().to_string();
    let replacement_id = Uuid::new_v4().to_string();
    create_posted_correction(
        &mut tx,
        &principal.tenant_id,
        &entry_id,
        &reversal_id,
        &replacement_id,
        &request.lines,
    )
    .await?;
    write_audit(
        &mut tx,
        &principal,
        "CORRECT_POSTED_VIA_REVERSAL",
        "JOURNAL_ENTRY",
        &entry_id,
        json!({
            "task_id": task_id,
            "reversal_entry_id": reversal_id,
            "replacement_entry_id": replacement_id,
            "note": request.note,
            "before": before,
            "after": request.lines,
        }),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(json!({
        "task_id": task_id,
        "entry_id": entry_id,
        "status": "POSTED",
        "reversal_entry_id": reversal_id,
        "replacement_entry_id": replacement_id,
    })))
}

/// Rejeu explicite d'un dossier BLOCKED (#105) : relance la vraie
/// évaluation après correction à la source. Voir
/// `ingestion::replay_blocked_case` pour l'idempotence et la
/// concurrence. Une tâche HITL normale n'est pas rejouable.
async fn replay_task(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
    let outcome = ingestion::replay_blocked_case(
        &state.pool,
        &principal.tenant_id,
        &task_id,
        &principal.actor_id,
        state.country_pack_resolver().map(|r| &**r),
    )
    .await?;
    match outcome {
        Some(value) => {
            // Notification seulement quand ce rejeu a créé/liée la
            // proposition en attente : un rejeu répété (même après
            // approbation/rejet de la tâche liée) renvoie le statut
            // réel sans renotifier.
            if value["created"] == true {
                if let Some(linked) = value["linked_task_id"].as_str() {
                    state.notify_pending_hitl(&principal.tenant_id, linked);
                }
            }
            Ok(Json(value))
        }
        None => Err(conflict("task is not a blocked proposal")),
    }
}

#[derive(Deserialize)]
struct SourceCorrectionRequest {
    line_ref: String,
    account_code: String,
    note: Option<String>,
}

/// Correction à la source d'un dossier BLOCKED (#105) : corrige le
/// compte d'une ligne dans la suggestion persistée, sans toucher au
/// brut OCR ni créer d'écriture. Voir
/// `ingestion::correct_blocked_source`. Le rejeu reste explicite et
/// séparé. Une tâche HITL normale n'est pas concernée (404).
async fn correct_source_task(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
    Json(request): Json<SourceCorrectionRequest>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
    let outcome = ingestion::correct_blocked_source(
        &state.pool,
        &principal.tenant_id,
        &task_id,
        &principal.actor_id,
        &request.line_ref,
        &request.account_code,
        request.note.as_deref(),
        state.country_pack_resolver().map(|r| &**r),
    )
    .await?;
    match outcome {
        Some(value) => Ok(Json(value)),
        None => Err(not_found()),
    }
}

#[derive(Deserialize)]
struct ResolutionRequest {
    note: Option<String>,
}

/// Montants XOF (i64) serialises en string dans les DTO (`"54000"`), decision
/// FRONTEND.md 0.2 #4. La deserialisation accepte aussi les entiers JSON pour
/// rester compatible avec les clients existants.
fn ser_xof<S: serde::Serializer>(value: &i64, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&value.to_string())
}

fn de_xof<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<i64, D::Error> {
    match Value::deserialize(deserializer)? {
        Value::String(text) => text
            .parse::<i64>()
            .map_err(|_| serde::de::Error::custom("invalid XOF amount string")),
        Value::Number(number) => number
            .as_i64()
            .ok_or_else(|| serde::de::Error::custom("XOF amount must be an integer")),
        _ => Err(serde::de::Error::custom(
            "XOF amount must be a string or an integer",
        )),
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct CorrectionLine {
    pub account_code: String,
    #[serde(serialize_with = "ser_xof", deserialize_with = "de_xof")]
    pub debit: i64,
    #[serde(serialize_with = "ser_xof", deserialize_with = "de_xof")]
    pub credit: i64,
    #[serde(default = "default_line_role")]
    pub line_role: String,
    pub third_party_id: Option<String>,
    pub label: Option<String>,
    pub tax_rule_id: Option<String>,
}

fn default_line_role() -> String {
    "OTHER".to_owned()
}

#[derive(Deserialize)]
struct CorrectionRequest {
    note: Option<String>,
    lines: Vec<CorrectionLine>,
}

fn validate_lines(lines: &[CorrectionLine]) -> Result<(), ApiError> {
    if lines.len() < 2 {
        return Err(bad_request("at least two journal lines are required"));
    }
    let mut debits = 0i64;
    let mut credits = 0i64;
    for line in lines {
        if line.debit < 0
            || line.credit < 0
            || (line.debit == 0) == (line.credit == 0)
            || !matches!(
                line.line_role.as_str(),
                "PRINCIPAL"
                    | "VAT_INPUT"
                    | "VAT_OUTPUT"
                    | "WITHHOLDING"
                    | "MOBILE_MONEY_FEE"
                    | "THIRD_PARTY"
                    | "OTHER"
            )
        {
            return Err(bad_request("invalid journal line"));
        }
        debits = debits
            .checked_add(line.debit)
            .ok_or_else(|| bad_request("journal line totals overflow"))?;
        credits = credits
            .checked_add(line.credit)
            .ok_or_else(|| bad_request("journal line totals overflow"))?;
    }
    if debits != credits {
        return Err(bad_request("journal lines are not balanced"));
    }
    Ok(())
}

async fn validate_accounts(
    tx: &mut Transaction<'_, Any>,
    tenant_id: &str,
    lines: &[CorrectionLine],
) -> Result<(), ApiError> {
    for line in lines {
        let postable: Option<i32> =
            sqlx::query_scalar("SELECT is_postable FROM accounts WHERE code = $1")
                .bind(&line.account_code)
                .fetch_optional(&mut **tx)
                .await?;
        if postable != Some(1) {
            return Err(bad_request("unknown or non-postable account"));
        }
        if let Some(third_party_id) = &line.third_party_id {
            let exists: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM third_parties WHERE tenant_id = $1 AND id = $2",
            )
            .bind(tenant_id)
            .bind(third_party_id)
            .fetch_one(&mut **tx)
            .await?;
            if exists != 1 {
                return Err(bad_request("third party does not belong to this tenant"));
            }
        }
    }
    Ok(())
}

async fn open_pending_entry(
    tx: &mut Transaction<'_, Any>,
    tenant_id: &str,
    task_id: &str,
) -> Result<String, ApiError> {
    let row = sqlx::query(
        "SELECT t.entry_id FROM hitl_tasks t JOIN journal_entries e \
         ON e.id = t.entry_id AND e.tenant_id = t.tenant_id \
         WHERE t.tenant_id = $1 AND t.id = $2 AND t.status = 'OPEN' AND e.status = 'PENDING_HITL'",
    )
    .bind(tenant_id)
    .bind(task_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| {
        ApiError::new(
            StatusCode::CONFLICT,
            "task is missing, resolved, or not pending",
        )
    })?;
    Ok(row.try_get("entry_id")?)
}

async fn load_lines(
    tx: &mut Transaction<'_, Any>,
    tenant_id: &str,
    entry_id: &str,
) -> Result<Vec<CorrectionLine>, ApiError> {
    let rows = sqlx::query(
        "SELECT account_code, debit, credit, line_role, third_party_id, label, tax_rule_id \
         FROM journal_lines WHERE tenant_id = $1 AND entry_id = $2 ORDER BY line_no",
    )
    .bind(tenant_id)
    .bind(entry_id)
    .fetch_all(&mut **tx)
    .await?;
    rows.iter()
        .map(|row| {
            Ok(CorrectionLine {
                account_code: row.try_get("account_code")?,
                debit: row.try_get("debit")?,
                credit: row.try_get("credit")?,
                line_role: row.try_get("line_role")?,
                third_party_id: row.try_get("third_party_id")?,
                label: row.try_get("label")?,
                tax_rule_id: row.try_get("tax_rule_id")?,
            })
        })
        .collect()
}

async fn insert_lines(
    tx: &mut Transaction<'_, Any>,
    tenant_id: &str,
    entry_id: &str,
    lines: &[CorrectionLine],
) -> Result<(), ApiError> {
    for (index, line) in lines.iter().enumerate() {
        sqlx::query(
            "INSERT INTO journal_lines \
             (id, tenant_id, entry_id, line_no, account_code, debit, credit, line_role, \
              third_party_id, label, tax_rule_id) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
        )
        .bind(Uuid::new_v4().to_string())
        .bind(tenant_id)
        .bind(entry_id)
        .bind(i32::try_from(index + 1).map_err(|_| bad_request("too many journal lines"))?)
        .bind(&line.account_code)
        .bind(line.debit)
        .bind(line.credit)
        .bind(&line.line_role)
        .bind(&line.third_party_id)
        .bind(&line.label)
        .bind(&line.tax_rule_id)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

/// Ecriture lue en base, avec les colonnes utiles a une extourne.
struct OriginalEntry {
    journal_code: String,
    entry_date: String,
    description: String,
    document_id: Option<String>,
    extraction_id: Option<String>,
    confidence_bp: Option<i32>,
    tax_context_json: Option<String>,
    status: String,
    reverses_entry_id: Option<String>,
}

/// Catalogue des comptes lu dans la table `accounts`, pour valider une
/// extourne generee dans `core-accounting` (comptes connus et imputables).
struct DbAccountCatalog {
    accounts: HashMap<String, bool>,
}

impl core_accounting::AccountCatalog for DbAccountCatalog {
    fn contains(&self, code: &core_accounting::AccountCode) -> bool {
        self.accounts.contains_key(code.as_str())
    }

    fn is_postable(&self, code: &core_accounting::AccountCode) -> bool {
        self.accounts.get(code.as_str()).copied().unwrap_or(false)
    }
}

async fn load_account_catalog<'e, E>(executor: E) -> Result<DbAccountCatalog, ApiError>
where
    E: sqlx::Executor<'e, Database = Any>,
{
    let rows = sqlx::query("SELECT code, is_postable FROM accounts")
        .fetch_all(executor)
        .await?;
    let mut accounts = HashMap::new();
    for row in rows {
        let code: String = row.try_get("code")?;
        let postable: i32 = row.try_get("is_postable")?;
        accounts.insert(code, postable == 1);
    }
    Ok(DbAccountCatalog { accounts })
}

fn role_name(role: core_accounting::LineRole) -> &'static str {
    match role {
        core_accounting::LineRole::Principal => "PRINCIPAL",
        core_accounting::LineRole::VatInput => "VAT_INPUT",
        core_accounting::LineRole::VatOutput => "VAT_OUTPUT",
        core_accounting::LineRole::Withholding => "WITHHOLDING",
        core_accounting::LineRole::MobileMoneyFee => "MOBILE_MONEY_FEE",
        core_accounting::LineRole::ThirdParty => "THIRD_PARTY",
        core_accounting::LineRole::Other => "OTHER",
    }
}

fn parse_role(value: &str) -> Result<core_accounting::LineRole, ApiError> {
    Ok(match value {
        "PRINCIPAL" => core_accounting::LineRole::Principal,
        "VAT_INPUT" => core_accounting::LineRole::VatInput,
        "VAT_OUTPUT" => core_accounting::LineRole::VatOutput,
        "WITHHOLDING" => core_accounting::LineRole::Withholding,
        "MOBILE_MONEY_FEE" => core_accounting::LineRole::MobileMoneyFee,
        "THIRD_PARTY" => core_accounting::LineRole::ThirdParty,
        "OTHER" => core_accounting::LineRole::Other,
        _ => return Err(ApiError::internal()),
    })
}

/// Resultat d'une extourne creee par [`create_reversal`].
struct ReversalOutcome {
    reversal_id: String,
    entry_date: String,
    total_xof: i64,
}

/// Cree la seule extourne possible d'une ecriture POSTED (issue #37).
///
/// Regles : originale POSTED du meme tenant, jamais une extourne elle-meme,
/// jamais deja extournee (unicite en base). L'extourne est generee par
/// `core-accounting` (lignes inversees, equilibre verifie, `EXT-` prefixe),
/// inseree DRAFT puis passee POSTED dans la meme transaction — les gardes
/// SQL exigent qu'une ecriture naisse DRAFT ou PENDING_HITL et verifient
/// l'inversion exacte des totaux au passage a POSTED. L'originale n'est
/// jamais modifiee : "marquee comme extournee" signifie simplement qu'une
/// ligne d'extourne la reference via `reverses_entry_id`.
async fn create_reversal(
    tx: &mut Transaction<'_, Any>,
    tenant_id: &str,
    original_id: &str,
    reversal_id: &str,
    reversal_date: &str,
) -> Result<ReversalOutcome, ApiError> {
    let row = sqlx::query(
        "SELECT journal_code, entry_date, description, document_id, extraction_id, \
         confidence_bp, tax_context_json, status, reverses_entry_id FROM journal_entries \
         WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(original_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "entry not found"))?;
    let original = OriginalEntry {
        journal_code: row.try_get("journal_code")?,
        entry_date: row.try_get("entry_date")?,
        description: row.try_get("description")?,
        document_id: row.try_get("document_id")?,
        extraction_id: row.try_get("extraction_id")?,
        confidence_bp: row.try_get("confidence_bp")?,
        tax_context_json: row.try_get("tax_context_json")?,
        status: row.try_get("status")?,
        reverses_entry_id: row.try_get("reverses_entry_id")?,
    };
    if original.status != "POSTED" {
        return Err(conflict("only a POSTED entry can be reversed"));
    }
    if original.reverses_entry_id.is_some() {
        return Err(conflict("entry is itself a reversal"));
    }
    let existing_reversal: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM journal_entries WHERE tenant_id = $1 AND reverses_entry_id = $2",
    )
    .bind(tenant_id)
    .bind(original_id)
    .fetch_one(&mut **tx)
    .await?;
    if existing_reversal != 0 {
        return Err(conflict("posted entry already has a reversal"));
    }
    let previous_lines = load_lines(tx, tenant_id, original_id).await?;
    let mut journal_lines = Vec::with_capacity(previous_lines.len());
    for (index, line) in previous_lines.into_iter().enumerate() {
        let (side, amount) = match (line.debit > 0, line.credit > 0) {
            (true, false) => (core_accounting::Side::Debit, line.debit),
            (false, true) => (core_accounting::Side::Credit, line.credit),
            _ => return Err(ApiError::internal()),
        };
        journal_lines.push(core_accounting::JournalLine {
            line_no: u32::try_from(index + 1).map_err(|_| ApiError::internal())?,
            account: core_accounting::AccountCode::new(&line.account_code)
                .map_err(|_| ApiError::internal())?,
            side,
            amount: core_accounting::Xof(amount),
            role: parse_role(&line.line_role)?,
            third_party_id: line.third_party_id,
            label: line.label,
            tax_rule_id: line.tax_rule_id,
        });
    }
    let draft = core_accounting::JournalEntryDraft {
        id: original_id.to_owned(),
        tenant_id: tenant_id.to_owned(),
        journal_code: original.journal_code,
        entry_date: original.entry_date,
        description: original.description,
        document_id: original.document_id,
        reverses_entry_id: None,
        confidence: original
            .confidence_bp
            .and_then(|bp| u16::try_from(bp).ok())
            .and_then(|bp| core_accounting::ConfidenceBp::new(bp).ok()),
        lines: journal_lines,
    };
    let catalog = load_account_catalog(&mut **tx).await?;
    let reversed = core_accounting::reverse_entry(
        &draft,
        core_accounting::EntryStatus::Posted,
        reversal_id,
        reversal_date,
        &catalog,
    )
    .map_err(|error| match error {
        core_accounting::ReversalError::NotPosted | core_accounting::ReversalError::IsReversal => {
            conflict("entry cannot be reversed in its current state")
        }
        core_accounting::ReversalError::EmptyReversalId
        | core_accounting::ReversalError::InvalidDate(_) => bad_request("invalid reversal"),
        core_accounting::ReversalError::Accounting(_) => ApiError::internal(),
    })?;
    let reversed_draft = reversed.draft();
    sqlx::query(
        "INSERT INTO journal_entries \
         (id, tenant_id, journal_code, entry_date, description, status, document_id, \
          extraction_id, reverses_entry_id, confidence_bp, tax_context_json, created_at, posted_at) \
         VALUES ($1, $2, $3, $4, $5, 'DRAFT', $6, $7, $8, $9, $10, CAST(CURRENT_TIMESTAMP AS TEXT), NULL)",
    )
    .bind(reversal_id)
    .bind(tenant_id)
    .bind(&reversed_draft.journal_code)
    .bind(&reversed_draft.entry_date)
    .bind(&reversed_draft.description)
    .bind(&reversed_draft.document_id)
    .bind(&original.extraction_id)
    .bind(original_id)
    .bind(
        reversed_draft
            .confidence
            .map(|confidence| i32::from(confidence.get())),
    )
    .bind(&original.tax_context_json)
    .execute(&mut **tx)
    .await?;
    let reversed_lines = reversed_draft
        .lines
        .iter()
        .map(|line| {
            let (debit, credit) = match line.side {
                core_accounting::Side::Debit => (line.amount.0, 0i64),
                core_accounting::Side::Credit => (0i64, line.amount.0),
            };
            CorrectionLine {
                account_code: line.account.as_str().to_owned(),
                debit,
                credit,
                line_role: role_name(line.role).to_owned(),
                third_party_id: line.third_party_id.clone(),
                label: line.label.clone(),
                tax_rule_id: line.tax_rule_id.clone(),
            }
        })
        .collect::<Vec<_>>();
    insert_lines(tx, tenant_id, reversal_id, &reversed_lines).await?;
    sqlx::query(
        "UPDATE journal_entries SET status = 'POSTED', posted_at = CAST(CURRENT_TIMESTAMP AS TEXT) \
         WHERE tenant_id = $1 AND id = $2 AND status = 'DRAFT'",
    )
    .bind(tenant_id)
    .bind(reversal_id)
    .execute(&mut **tx)
    .await?;
    // #184 : l'annulation retire la suggestion née de l'originale
    // et recalcule borné, dans la même transaction (couvre
    // l'extourne seule et la correction d'écriture POSTED).
    crate::reconciliation::recalculate_for_reversed_entry_tx(
        tx,
        tenant_id,
        original_id,
        &ingestion::now_iso(),
    )
    .await
    .map_err(|_| ApiError::internal())?;
    Ok(ReversalOutcome {
        reversal_id: reversal_id.to_owned(),
        entry_date: reversed_draft.entry_date.clone(),
        total_xof: reversed.total().0,
    })
}

/// Endpoint `POST /entries/:id/reverse` (issue #37) : extourne seule d'une
/// ecriture POSTED. Scope `hitl` (`admin` inclus). L'extourne nait POSTED,
/// l'originale reste inchangee, chaque extourne est ecrite dans `audit_log`.
async fn reverse_entry(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(entry_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
    let mut tx = state.pool.begin().await?;
    let reversal = create_reversal(
        &mut tx,
        &principal.tenant_id,
        &entry_id,
        &Uuid::new_v4().to_string(),
        &ingestion::today_iso(),
    )
    .await?;
    write_audit(
        &mut tx,
        &principal,
        "REVERSE",
        "JOURNAL_ENTRY",
        &entry_id,
        json!({
            "reversal_entry_id": reversal.reversal_id,
            "entry_date": reversal.entry_date,
            "total_xof": reversal.total_xof.to_string(),
        }),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(json!({
        "entry_id": entry_id,
        "reversal_entry_id": reversal.reversal_id,
        "status": "POSTED",
        "entry_date": reversal.entry_date,
        "total_xof": reversal.total_xof.to_string(),
    })))
}

async fn create_posted_correction(
    tx: &mut Transaction<'_, Any>,
    tenant_id: &str,
    original_id: &str,
    reversal_id: &str,
    replacement_id: &str,
    corrected_lines: &[CorrectionLine],
) -> Result<(), ApiError> {
    let original = sqlx::query(
        "SELECT journal_code, entry_date, description, document_id, extraction_id, \
         confidence_bp, tax_context_json FROM journal_entries \
         WHERE tenant_id = $1 AND id = $2 AND status = 'POSTED'",
    )
    .bind(tenant_id)
    .bind(original_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| conflict("posted entry no longer exists"))?;
    let journal_code: String = original.try_get("journal_code")?;
    let entry_date: String = original.try_get("entry_date")?;
    let description: String = original.try_get("description")?;
    let document_id: Option<String> = original.try_get("document_id")?;
    let extraction_id: Option<String> = original.try_get("extraction_id")?;
    let confidence_bp: Option<i32> = original.try_get("confidence_bp")?;
    let tax_context_json: Option<String> = original.try_get("tax_context_json")?;
    // L'extourne seule est partagee avec POST /entries/:id/reverse (issue #37) :
    // memes regles, meme generation dans core-accounting. La correction reprend
    // la date de l'originale, comme avant ; le libelle devient "EXT- <description>".
    create_reversal(tx, tenant_id, original_id, reversal_id, &entry_date).await?;

    let replacement_description = format!("Correction de {original_id}: {description}");
    sqlx::query(
        "INSERT INTO journal_entries \
         (id, tenant_id, journal_code, entry_date, description, status, document_id, \
          extraction_id, reverses_entry_id, confidence_bp, tax_context_json, created_at, posted_at) \
         VALUES ($1, $2, $3, $4, $5, 'DRAFT', $6, $7, NULL, $8, $9, CAST(CURRENT_TIMESTAMP AS TEXT), NULL)",
    )
    .bind(replacement_id)
    .bind(tenant_id)
    .bind(journal_code)
    .bind(entry_date)
    .bind(replacement_description)
    .bind(document_id)
    .bind(extraction_id)
    .bind(confidence_bp)
    .bind(tax_context_json)
    .execute(&mut **tx)
    .await?;
    insert_lines(tx, tenant_id, replacement_id, corrected_lines).await?;
    sqlx::query(
        "UPDATE journal_entries SET status = 'POSTED', posted_at = CAST(CURRENT_TIMESTAMP AS TEXT) \
         WHERE tenant_id = $1 AND id = $2 AND status = 'DRAFT'",
    )
    .bind(tenant_id)
    .bind(replacement_id)
    .execute(&mut **tx)
    .await?;
    // #184 : le remplacement comptabilisé peut être proposé à la
    // ligne que l'extourne vient de libérer.
    crate::reconciliation::recalculate_for_posted_entry_tx(
        tx,
        tenant_id,
        replacement_id,
        &ingestion::now_iso(),
    )
    .await
    .map_err(|_| ApiError::internal())?;
    Ok(())
}

async fn write_audit(
    tx: &mut Transaction<'_, Any>,
    principal: &TenantPrincipal,
    action: &str,
    entity: &str,
    entity_id: &str,
    detail: Value,
) -> Result<(), ApiError> {
    write_audit_for_tenant(
        tx,
        &principal.tenant_id,
        &principal.actor_id,
        action,
        entity,
        entity_id,
        detail,
    )
    .await
}

pub(crate) async fn write_audit_for_tenant(
    tx: &mut Transaction<'_, Any>,
    tenant_id: &str,
    actor: &str,
    action: &str,
    entity: &str,
    entity_id: &str,
    detail: Value,
) -> Result<(), ApiError> {
    let detail = serde_json::to_string(&detail).map_err(|_| ApiError::internal())?;
    sqlx::query(
        "INSERT INTO audit_log (id, tenant_id, actor, action, entity, entity_id, detail_json, at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, CAST(CURRENT_TIMESTAMP AS TEXT))",
    )
    .bind(Uuid::new_v4().to_string())
    .bind(tenant_id)
    .bind(actor)
    .bind(action)
    .bind(entity)
    .bind(entity_id)
    .bind(detail)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn rotate_token(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate_bearer_admin(&headers, &state).await?;
    let token = format!("ohada_{}", Uuid::new_v4().simple());
    let token_hash = hash_token(&state.token_hash_key, &token).map_err(|_| ApiError::internal())?;
    let token_id = Uuid::new_v4().to_string();
    let scopes = encode_scopes(&principal.scopes);
    let mut tx = state.pool.begin().await?;
    sqlx::query("UPDATE tenants SET id = id WHERE id = $1")
        .bind(&principal.tenant_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "UPDATE api_tokens SET revoked_at = CAST(CURRENT_TIMESTAMP AS TEXT) \
         WHERE tenant_id = $1 AND revoked_at IS NULL",
    )
    .bind(&principal.tenant_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO api_tokens (id, tenant_id, actor, token_hash, scopes, created_at) \
         VALUES ($1, $2, $3, $4, $5, CAST(CURRENT_TIMESTAMP AS TEXT))",
    )
    .bind(&token_id)
    .bind(&principal.tenant_id)
    .bind(&principal.actor_id)
    .bind(&token_hash)
    .bind(scopes)
    .execute(&mut *tx)
    .await?;
    write_audit(
        &mut tx,
        &principal,
        "TOKEN_ROTATE",
        "API_TOKEN",
        &principal.token_id,
        json!({ "new_token_id": token_id, "scopes": principal.scopes.iter().map(|scope| scope.as_str()).collect::<Vec<_>>() }),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(json!({
        "token": token,
        "scopes": principal.scopes.iter().map(|scope| scope.as_str()).collect::<Vec<_>>(),
    })))
}

fn not_found() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "task not found")
}

/// Montant XOF optionnel dans un DTO : accepte string, entier ou absence
/// (voir `de_xof` pour la convention string).
fn de_xof_opt<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<i64>, D::Error> {
    let value = Option::<Value>::deserialize(deserializer)?;
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => text
            .parse::<i64>()
            .map(Some)
            .map_err(|_| serde::de::Error::custom("invalid XOF amount string")),
        Some(Value::Number(number)) => number
            .as_i64()
            .map(Some)
            .ok_or_else(|| serde::de::Error::custom("XOF amount must be an integer")),
        Some(_) => Err(serde::de::Error::custom(
            "XOF amount must be a string or an integer",
        )),
    }
}

#[derive(Deserialize)]
struct CreateFinancialAccountRequest {
    id: Option<String>,
    kind: String,
    label: String,
    mm_operator: Option<String>,
    external_ref: Option<String>,
    ledger_account_code: String,
    journal_code: String,
}

#[derive(Deserialize)]
struct CreateTenantRequest {
    id: String,
    name: String,
    country_code: String,
    #[serde(default)]
    country_pack_id: Option<String>,
    #[serde(default)]
    accounting_regime: Option<String>,
    #[serde(default, deserialize_with = "de_xof_opt")]
    hitl_amount_threshold_xof: Option<i64>,
    #[serde(default)]
    financial_accounts: Vec<CreateFinancialAccountRequest>,
}

fn validate_financial_account(account: &CreateFinancialAccountRequest) -> Result<(), ApiError> {
    if account.label.trim().is_empty()
        || account.ledger_account_code.trim().is_empty()
        || account.journal_code.trim().is_empty()
        || account.id.as_ref().is_some_and(|id| id.trim().is_empty())
    {
        return Err(bad_request("financial account fields must not be empty"));
    }
    let ledger_code = account.ledger_account_code.as_str();
    match account.kind.as_str() {
        "BANK" => {
            if !ledger_code.starts_with("52") {
                return Err(bad_request(
                    "bank financial account requires a 52x ledger account",
                ));
            }
            if account.mm_operator.is_some() {
                return Err(bad_request(
                    "bank financial account must not carry a mobile money operator",
                ));
            }
        }
        "MOBILE_MONEY" => {
            if !ledger_code.starts_with("55") {
                return Err(bad_request(
                    "mobile money financial account requires a 55x ledger account",
                ));
            }
            match account.mm_operator.as_deref() {
                Some(operator) if MM_OPERATORS.contains(&operator) => {}
                _ => {
                    return Err(bad_request(
                        "mobile money financial account requires a known operator",
                    ));
                }
            }
        }
        _ => {
            return Err(bad_request(
                "financial account kind must be BANK or MOBILE_MONEY",
            ))
        }
    }
    Ok(())
}

/// `POST /tenants` (scope admin) : cree un tenant avec son `country_code`,
/// insere les journaux par defaut via `seed_default_journals`, cree les
/// comptes financiers fournis a la creation, applique le seuil HITL du
/// tenant, emet le premier jeton API (mecanisme hache, issue #35) et trace
/// la creation dans `audit_log`. Tout est realise dans une seule
/// transaction ; un doublon d'identifiant est refuse en 409.
async fn create_tenant(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<CreateTenantRequest>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let principal = authenticate_bearer_admin(&headers, &state).await?;
    let tenant_id = request.id.trim().to_owned();
    let name = request.name.trim().to_owned();
    if tenant_id.is_empty() || name.is_empty() {
        return Err(bad_request("tenant id and name must not be empty"));
    }
    let country = match request.country_code.as_str() {
        "CI" => CountryCode::Ci,
        "TG" => CountryCode::Tg,
        "SN" => CountryCode::Sn,
        _ => return Err(bad_request("country_code must be CI, TG or SN")),
    };
    let accounting_regime = request.accounting_regime.as_deref().unwrap_or("NORMAL");
    if !matches!(accounting_regime, "SMT" | "NORMAL") {
        return Err(bad_request("accounting_regime must be SMT or NORMAL"));
    }
    // Garde résolveur/statut (#112) : pack demandé absent ou non
    // affectable, SN flag fermé/pack absent/pack non publié
    // refusent sur le résultat réel du résolveur, sans repli.
    let assigned_pack = state
        .ensure_tenant_country_assignable(country, request.country_pack_id.as_deref())
        .map_err(bad_request)?;
    let expert_confirmation_status = if country == CountryCode::Tg {
        "CONFIRMED"
    } else {
        "PENDING"
    };
    let threshold = request
        .hitl_amount_threshold_xof
        .unwrap_or(DEFAULT_HITL_AMOUNT_THRESHOLD_XOF);
    if threshold < 0 {
        return Err(bad_request("hitl_amount_threshold_xof must be >= 0"));
    }
    for account in &request.financial_accounts {
        validate_financial_account(account)?;
    }

    let mut tx = state.pool.begin().await?;
    let existing: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM tenants WHERE id = $1")
        .bind(&tenant_id)
        .fetch_one(&mut *tx)
        .await?;
    if existing != 0 {
        return Err(conflict("tenant already exists"));
    }
    sqlx::query(
        "INSERT INTO tenants (id, name, country_code, hitl_amount_threshold_xof, created_at, \
         country_pack_id, accounting_regime, country_pack_effective_from, \
         expert_confirmation_status) \
         VALUES ($1, $2, $3, $4, CAST(CURRENT_TIMESTAMP AS TEXT), $5, $6, \
         '2026-01-01', $7)",
    )
    .bind(&tenant_id)
    .bind(&name)
    .bind(&request.country_code)
    .bind(threshold)
    .bind(&assigned_pack)
    .bind(accounting_regime)
    .bind(expert_confirmation_status)
    .execute(&mut *tx)
    .await?;

    let journals = seed_default_journals(&tenant_id).map_err(|_| ApiError::internal())?;
    let mut journal_codes = Vec::with_capacity(journals.len());
    for journal in &journals {
        sqlx::query(
            "INSERT INTO journal_codes (tenant_id, code, label, kind, is_active) \
             VALUES ($1, $2, $3, $4, 1)",
        )
        .bind(&tenant_id)
        .bind(&journal.code)
        .bind(&journal.label)
        .bind(journal.kind.as_db_str())
        .execute(&mut *tx)
        .await?;
        journal_codes.push(journal.code.clone());
    }

    let mut created_accounts = Vec::with_capacity(request.financial_accounts.len());
    for account in &request.financial_accounts {
        if !journal_codes.contains(&account.journal_code) {
            return Err(bad_request(
                "financial account journal_code must be one of the seeded journals",
            ));
        }
        let postable: Option<i32> =
            sqlx::query_scalar("SELECT is_postable FROM accounts WHERE code = $1")
                .bind(&account.ledger_account_code)
                .fetch_optional(&mut *tx)
                .await?;
        if postable != Some(1) {
            return Err(bad_request("unknown or non-postable ledger account"));
        }
        let account_id = account
            .id
            .clone()
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        sqlx::query(
            "INSERT INTO financial_accounts \
             (id, tenant_id, kind, label, mm_operator, external_ref, \
              ledger_account_code, journal_code, created_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, CAST(CURRENT_TIMESTAMP AS TEXT))",
        )
        .bind(&account_id)
        .bind(&tenant_id)
        .bind(&account.kind)
        .bind(&account.label)
        .bind(&account.mm_operator)
        .bind(&account.external_ref)
        .bind(&account.ledger_account_code)
        .bind(&account.journal_code)
        .execute(&mut *tx)
        .await?;
        created_accounts.push(json!({
            "id": account_id,
            "kind": account.kind,
            "ledger_account_code": account.ledger_account_code,
            "journal_code": account.journal_code,
        }));
    }

    let token = format!("ohada_{}", Uuid::new_v4().simple());
    let token_hash = hash_token(&state.token_hash_key, &token).map_err(|_| ApiError::internal())?;
    let token_id = Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO api_tokens (id, tenant_id, actor, token_hash, scopes, created_at) \
         VALUES ($1, $2, 'admin', $3, 'admin', CAST(CURRENT_TIMESTAMP AS TEXT))",
    )
    .bind(&token_id)
    .bind(&tenant_id)
    .bind(&token_hash)
    .execute(&mut *tx)
    .await?;
    write_audit_for_tenant(
        &mut tx,
        &tenant_id,
        &principal.actor_id,
        "TENANT_CREATE",
        "TENANT",
        &tenant_id,
        json!({
            "country_code": request.country_code,
            "country_pack_id": assigned_pack.clone(),
            "accounting_regime": accounting_regime,
            "journals": journal_codes.len(),
            "financial_accounts": created_accounts.len(),
            "token_id": token_id,
        }),
    )
    .await?;
    tx.commit().await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "id": tenant_id,
            "name": name,
            "country_code": request.country_code,
            "country_pack_id": assigned_pack.clone(),
            "accounting_regime": accounting_regime,
            "country_pack_effective_from": "2026-01-01",
            "expert_confirmation_status": expert_confirmation_status,
            "hitl_amount_threshold_xof": threshold.to_string(),
            "journals": journal_codes,
            "financial_accounts": created_accounts,
            "token": token,
            "token_scopes": ["admin"],
        })),
    ))
}

// ---------------------------------------------------------------------------
// Ledger (#43) : journal-entries, accounts, journals, third-parties,
// financial-accounts. Toutes les routes sont tenant-scopees (403 sinon).
// ---------------------------------------------------------------------------

/// Nom `SCREAMING_SNAKE_CASE` d'un enum de domaine serialise par serde
/// (meme convention que `ingestion::serde_name`, prive a ce module).
fn serde_name(value: &impl Serialize) -> String {
    serde_json::to_string(value)
        .map(|encoded| encoded.trim_matches('"').to_owned())
        .unwrap_or_default()
}

struct TenantLedgerSettings {
    country: CountryCode,
    settings: TenantHitlSettings,
}

async fn load_tenant_ledger_settings(
    pool: &AnyPool,
    tenant_id: &str,
) -> Result<Option<TenantLedgerSettings>, ApiError> {
    let row = sqlx::query(
        "SELECT country_code, hitl_amount_threshold_xof, hitl_confidence_threshold_bp \
         FROM tenants WHERE id = $1",
    )
    .bind(tenant_id)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let country = match row.try_get::<String, _>("country_code")?.as_str() {
        "CI" => CountryCode::Ci,
        "TG" => CountryCode::Tg,
        "SN" => CountryCode::Sn,
        _ => return Ok(None),
    };
    Ok(Some(TenantLedgerSettings {
        country,
        settings: TenantHitlSettings {
            amount_threshold_xof: row.try_get("hitl_amount_threshold_xof")?,
            confidence_threshold_bp: u16::try_from(
                row.try_get::<i32, _>("hitl_confidence_threshold_bp")?,
            )
            .map_err(|_| ApiError::internal())?,
        },
    }))
}

fn journal_line_json(row: &sqlx::any::AnyRow) -> Result<Value, sqlx::Error> {
    Ok(json!({
        "line_no": row.try_get::<i32, _>("line_no")?,
        "account_code": row.try_get::<String, _>("account_code")?,
        "debit": row.try_get::<i64, _>("debit")?.to_string(),
        "credit": row.try_get::<i64, _>("credit")?.to_string(),
        "line_role": row.try_get::<String, _>("line_role")?,
        "third_party_id": row.try_get::<Option<String>, _>("third_party_id")?,
        "label": row.try_get::<Option<String>, _>("label")?,
        "tax_rule_id": row.try_get::<Option<String>, _>("tax_rule_id")?,
    }))
}

fn entry_json(
    row: &sqlx::any::AnyRow,
    lines: Vec<Value>,
    total_xof: i64,
) -> Result<Value, sqlx::Error> {
    Ok(json!({
        "id": row.try_get::<String, _>("id")?,
        "tenant_id": row.try_get::<String, _>("tenant_id")?,
        "journal_code": row.try_get::<String, _>("journal_code")?,
        "entry_date": row.try_get::<String, _>("entry_date")?,
        "description": row.try_get::<String, _>("description")?,
        "status": row.try_get::<String, _>("status")?,
        "document_id": row.try_get::<Option<String>, _>("document_id")?,
        "extraction_id": row.try_get::<Option<String>, _>("extraction_id")?,
        "reverses_entry_id": row.try_get::<Option<String>, _>("reverses_entry_id")?,
        "confidence_bp": row.try_get::<Option<i32>, _>("confidence_bp")?,
        "tax_context": row.try_get::<Option<String>, _>("tax_context_json")?
            .and_then(|value| serde_json::from_str::<Value>(&value).ok()),
        "total_xof": total_xof.to_string(),
        "created_at": row.try_get::<String, _>("created_at")?,
        "posted_at": row.try_get::<Option<String>, _>("posted_at")?,
        "lines": lines,
    }))
}

async fn load_entry_lines(
    pool: &AnyPool,
    tenant_id: &str,
    entry_id: &str,
) -> Result<(Vec<Value>, i64), ApiError> {
    let rows = sqlx::query(
        "SELECT line_no, account_code, debit, credit, line_role, third_party_id, label, tax_rule_id \
         FROM journal_lines WHERE tenant_id = $1 AND entry_id = $2 ORDER BY line_no",
    )
    .bind(tenant_id)
    .bind(entry_id)
    .fetch_all(pool)
    .await?;
    let mut total = 0i64;
    let mut lines = Vec::with_capacity(rows.len());
    for row in &rows {
        total = total
            .checked_add(row.try_get::<i64, _>("debit")?)
            .ok_or_else(ApiError::internal)?;
        lines.push(journal_line_json(row)?);
    }
    Ok((lines, total))
}

const ENTRY_COLUMNS: &str = "id, tenant_id, journal_code, entry_date, description, status, \
    document_id, extraction_id, reverses_entry_id, confidence_bp, tax_context_json, created_at, \
    posted_at";

#[derive(Deserialize)]
struct JournalEntriesQuery {
    status: Option<String>,
    journal_code: Option<String>,
    from: Option<String>,
    to: Option<String>,
    limit: Option<i64>,
    offset: Option<i64>,
    /// Tri opt-in (#155) : `entry_date_desc` = dernières écritures
    /// d'abord. Absent = ordre historique croissant, inchangé.
    sort: Option<String>,
}

async fn list_journal_entries(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(tenant_id): Path<String>,
    Query(query): Query<JournalEntriesQuery>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    require_tenant_path(&principal, &tenant_id)?;
    if let Some(status) = &query.status {
        if !matches!(
            status.as_str(),
            "DRAFT" | "PENDING_HITL" | "POSTED" | "REJECTED"
        ) {
            return Err(bad_request("invalid status"));
        }
    }
    // Tri descendant opt-in (#155) : appliqué avant LIMIT/OFFSET,
    // sinon la première page renversée ne donne pas les dernières
    // écritures du tenant. À date d'écriture égale, created_at puis
    // id décroissants : ordre total stable, déterministe entre pages.
    // Toute autre valeur est refusée, jamais ignorée en silence.
    let order = match query.sort.as_deref() {
        None => "entry_date, created_at, id",
        Some("entry_date_desc") => "entry_date DESC, created_at DESC, id DESC",
        Some(_) => return Err(bad_request("invalid sort")),
    };
    let limit = query.limit.unwrap_or(50).clamp(1, 100);
    let offset = query.offset.unwrap_or(0).max(0);
    let rows = sqlx::query(&format!(
        "SELECT {ENTRY_COLUMNS} FROM journal_entries WHERE tenant_id = $1 \
         AND ($2 IS NULL OR status = $2) \
         AND ($3 IS NULL OR journal_code = $3) \
         AND ($4 IS NULL OR entry_date >= $4) \
         AND ($5 IS NULL OR entry_date <= $5) \
         ORDER BY {order} LIMIT $6 OFFSET $7"
    ))
    .bind(&tenant_id)
    .bind(query.status.as_deref())
    .bind(query.journal_code.as_deref())
    .bind(query.from.as_deref())
    .bind(query.to.as_deref())
    .bind(limit)
    .bind(offset)
    .fetch_all(&state.pool)
    .await?;
    let mut entries = Vec::with_capacity(rows.len());
    for row in &rows {
        let entry_id: String = row.try_get("id")?;
        let (lines, total) = load_entry_lines(&state.pool, &tenant_id, &entry_id).await?;
        entries.push(entry_json(row, lines, total)?);
    }
    Ok(Json(json!({ "entries": entries })))
}

async fn get_journal_entry(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, entry_id)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let row = sqlx::query(&format!(
        "SELECT {ENTRY_COLUMNS} FROM journal_entries WHERE tenant_id = $1 AND id = $2"
    ))
    .bind(&tenant_id)
    .bind(&entry_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "journal entry not found"))?;
    let (lines, total) = load_entry_lines(&state.pool, &tenant_id, &entry_id).await?;
    Ok(Json(json!({ "entry": entry_json(&row, lines, total)? })))
}

async fn list_accounts(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(tenant_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let rows = sqlx::query(
        "SELECT code, label, class, normal_balance, is_postable FROM accounts ORDER BY code",
    )
    .fetch_all(&state.pool)
    .await?;
    let accounts = rows
        .iter()
        .map(|row| {
            Ok(json!({
                "code": row.try_get::<String, _>("code")?,
                "label": row.try_get::<String, _>("label")?,
                "class": row.try_get::<i32, _>("class")?,
                "normal_balance": row.try_get::<String, _>("normal_balance")?,
                "is_postable": row.try_get::<i32, _>("is_postable")? != 0,
            }))
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;
    Ok(Json(json!({ "accounts": accounts })))
}

/// `GET /tenants/{tenant_id}/tax-rules` (scope read) : catalogue fiscal du
/// pays du tenant, lu depuis `specs/tax_rules_*.yaml` (source unique).
/// Chaque règle expose son identifiant, son pays, sa période de validité
/// et son état de vérification tel quel ; une règle `verified: false`
/// n'est jamais appliquée silencieusement.
async fn list_tax_rules(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(tenant_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let Some(tenant) = load_tenant_ledger_settings(&state.pool, &tenant_id).await? else {
        return Err(bad_request("tenant not registered"));
    };
    let book = TaxRuleBook::for_country(tenant.country).map_err(|_| ApiError::internal())?;
    let country = match tenant.country {
        CountryCode::Ci => "CI",
        CountryCode::Tg => "TG",
        CountryCode::Sn => "SN",
    };
    let tax_rules: Vec<_> = book
        .rules
        .iter()
        .map(|rule| {
            json!({
                "id": rule.id,
                "country": rule.country,
                "kind": rule.kind,
                "rate_bp": rule.rate_bp,
                "amount_xof": rule.amount_xof.map(|amount| amount.to_string()),
                "effective_from": rule.effective_from,
                "effective_to": rule.effective_to,
                "source_url": rule.source_url,
                "verified": rule.verified,
                "verification_note": rule.verification_note,
                "scope": rule.scope,
            })
        })
        .collect();
    Ok(Json(json!({ "country": country, "tax_rules": tax_rules })))
}

async fn list_journals(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(tenant_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let rows = sqlx::query(
        "SELECT code, label, kind, is_active FROM journal_codes \
         WHERE tenant_id = $1 ORDER BY code",
    )
    .bind(&tenant_id)
    .fetch_all(&state.pool)
    .await?;
    let journals = rows
        .iter()
        .map(|row| {
            Ok(json!({
                "code": row.try_get::<String, _>("code")?,
                "label": row.try_get::<String, _>("label")?,
                "kind": row.try_get::<String, _>("kind")?,
                "is_active": row.try_get::<i32, _>("is_active")? != 0,
            }))
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;
    Ok(Json(json!({ "journals": journals })))
}

async fn list_third_parties(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(tenant_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let rows = sqlx::query(
        "SELECT id, kind, name, tax_id, is_resident FROM third_parties \
         WHERE tenant_id = $1 ORDER BY name, id",
    )
    .bind(&tenant_id)
    .fetch_all(&state.pool)
    .await?;
    let third_parties = rows
        .iter()
        .map(|row| {
            Ok(json!({
                "id": row.try_get::<String, _>("id")?,
                "kind": row.try_get::<String, _>("kind")?,
                "name": row.try_get::<String, _>("name")?,
                "tax_id": row.try_get::<Option<String>, _>("tax_id")?,
                "is_resident": row.try_get::<Option<i32>, _>("is_resident")?
                    .map(|value| value != 0),
            }))
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;
    Ok(Json(json!({ "third_parties": third_parties })))
}

async fn list_financial_accounts(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(tenant_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let rows = sqlx::query(
        "SELECT id, kind, label, mm_operator, external_ref, ledger_account_code, \
         journal_code, is_active, created_at FROM financial_accounts \
         WHERE tenant_id = $1 ORDER BY created_at, id",
    )
    .bind(&tenant_id)
    .fetch_all(&state.pool)
    .await?;
    let accounts = rows
        .iter()
        .map(|row| {
            Ok(json!({
                "id": row.try_get::<String, _>("id")?,
                "kind": row.try_get::<String, _>("kind")?,
                "label": row.try_get::<String, _>("label")?,
                "mm_operator": row.try_get::<Option<String>, _>("mm_operator")?,
                "external_ref": row.try_get::<Option<String>, _>("external_ref")?,
                "ledger_account_code": row.try_get::<String, _>("ledger_account_code")?,
                "journal_code": row.try_get::<String, _>("journal_code")?,
                "is_active": row.try_get::<i32, _>("is_active")? != 0,
                "created_at": row.try_get::<String, _>("created_at")?,
            }))
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;
    Ok(Json(json!({ "financial_accounts": accounts })))
}

#[derive(Deserialize)]
struct JournalEntryLineInput {
    account_code: String,
    side: String,
    #[serde(deserialize_with = "de_xof")]
    amount_xof: i64,
    #[serde(default = "default_line_role")]
    line_role: String,
    third_party_id: Option<String>,
    label: Option<String>,
    tax_rule_id: Option<String>,
}

#[derive(Deserialize)]
struct CiExemptionInput {
    exemption: String,
    basis: Option<String>,
}

#[derive(Deserialize)]
struct SubmitJournalEntryRequest {
    journal_code: String,
    entry_date: String,
    description: String,
    document_id: Option<String>,
    confidence_bp: Option<u16>,
    entry_kind: Option<String>,
    #[serde(default, deserialize_with = "de_xof_opt")]
    decision_amount_xof: Option<i64>,
    #[serde(default)]
    electronic_invoice_present: bool,
    tax_attestation_expires_on: Option<String>,
    ci_exemption: Option<CiExemptionInput>,
    lines: Vec<JournalEntryLineInput>,
}

fn parse_entry_kind(value: &str) -> Option<EntryKind> {
    match value {
        "PURCHASE_INVOICE" => Some(EntryKind::PurchaseInvoice),
        "SALES_INVOICE" => Some(EntryKind::SalesInvoice),
        "BANK_STATEMENT" => Some(EntryKind::BankStatement),
        "MOBILE_MONEY_STATEMENT" => Some(EntryKind::MobileMoneyStatement),
        _ => None,
    }
}

fn parse_line_role(value: &str) -> Option<LineRole> {
    match value {
        "PRINCIPAL" => Some(LineRole::Principal),
        "VAT_INPUT" => Some(LineRole::VatInput),
        "VAT_OUTPUT" => Some(LineRole::VatOutput),
        "WITHHOLDING" => Some(LineRole::Withholding),
        "MOBILE_MONEY_FEE" => Some(LineRole::MobileMoneyFee),
        "THIRD_PARTY" => Some(LineRole::ThirdParty),
        "OTHER" => Some(LineRole::Other),
        _ => None,
    }
}

struct UuidEntryIds;

impl EntryIdGenerator for UuidEntryIds {
    fn next_id(&mut self) -> String {
        Uuid::new_v4().to_string()
    }
}

/// Traduction d'une erreur de `generate_entry` en 400 avec raison (sauf
/// defaut de configuration, 500) : le frontend ne recoit jamais de
/// message d'erreur brut de la base.
fn entry_generation_error(error: EntryGenerationError) -> ApiError {
    use core_accounting::AccountingError;
    match error {
        EntryGenerationError::Accounting(AccountingError::UnknownAccount(code)) => {
            bad_request(format!("unknown account: {code}"))
        }
        EntryGenerationError::Accounting(AccountingError::NonPostableAccount(code)) => {
            bad_request(format!("non-postable account: {code}"))
        }
        EntryGenerationError::Accounting(AccountingError::Unbalanced { .. }) => {
            bad_request("journal lines are not balanced")
        }
        EntryGenerationError::Accounting(AccountingError::TooFewLines) => {
            bad_request("at least two journal lines are required")
        }
        EntryGenerationError::Accounting(AccountingError::NonPositiveAmount) => {
            bad_request("journal line amounts must be positive")
        }
        EntryGenerationError::Accounting(AccountingError::Overflow) => {
            bad_request("journal line totals overflow")
        }
        EntryGenerationError::Accounting(AccountingError::InvalidAccountCode(_)) => {
            bad_request("invalid account code")
        }
        EntryGenerationError::Accounting(_) => bad_request("invalid journal entry"),
        EntryGenerationError::InvalidJournalRoute => {
            bad_request("journal route does not match the entry")
        }
        EntryGenerationError::InvalidFinancialAccount => bad_request(
            "financial account ledger account must be a postable bank 52x or mobile money 55x account",
        ),
        EntryGenerationError::MissingMobileMoneyPrincipal => bad_request(
            "mobile money entries require a principal line on the configured 55x account",
        ),
        EntryGenerationError::MissingFinancialAccountPrincipal => bad_request(
            "statement entries require a principal line on the configured financial account",
        ),
        EntryGenerationError::InvalidMobileMoneyFee => {
            bad_request("mobile money fees must be separate lines posted to account 6317")
        }
        EntryGenerationError::InvalidDate(_) => bad_request("invalid date"),
        EntryGenerationError::EntryDateMismatch => {
            bad_request("entry date and decision date do not match")
        }
        EntryGenerationError::NegativeDecisionAmount => {
            bad_request("decision amount cannot be negative")
        }
        EntryGenerationError::InvalidSettings => bad_request("invalid tenant HITL settings"),
        EntryGenerationError::InvalidPolicy(_)
        | EntryGenerationError::InvalidPolicySpec(_)
        | EntryGenerationError::EmptyGeneratedId => ApiError::internal(),
    }
}

/// `POST /tenants/{tenant_id}/journal-entries` (scope hitl) : soumet un
/// brouillon d'ecriture. Le backend valide (equilibre, routage de journal,
/// regles HITL via `generate_entry`) et repond `POSTED` ou `PENDING_HITL`
/// avec les raisons ; le frontend ne decide jamais. La route du journal est
/// derivee du journal du tenant (HA -> achats, VE -> ventes, BQ -> releve
/// bancaire, MM -> releve Mobile Money) ; les journaux CA, OD et AN ne
/// recoivent pas de brouillon soumis (aucune route dans `posting.rs`).
/// La soumission est tracee dans `audit_log` (`JOURNAL_ENTRY_SUBMIT`).
/// L'extourne (#37, ouverte) n'est pas couverte ici.
async fn submit_journal_entry(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(tenant_id): Path<String>,
    Json(request): Json<SubmitJournalEntryRequest>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let journal_code = request.journal_code.trim().to_owned();
    if journal_code.is_empty() || request.description.trim().is_empty() {
        return Err(bad_request(
            "journal_code and description must not be empty",
        ));
    }
    if request.lines.len() < 2 {
        return Err(bad_request("at least two journal lines are required"));
    }
    let mut draft_lines = Vec::with_capacity(request.lines.len());
    let mut total_debit = 0i64;
    for (index, line) in request.lines.iter().enumerate() {
        let side = match line.side.as_str() {
            "DEBIT" => Side::Debit,
            "CREDIT" => Side::Credit,
            _ => return Err(bad_request("invalid journal line side")),
        };
        let role = parse_line_role(&line.line_role)
            .ok_or_else(|| bad_request("invalid journal line role"))?;
        if line.amount_xof <= 0 {
            return Err(bad_request("journal line amounts must be positive"));
        }
        if line
            .third_party_id
            .as_ref()
            .is_some_and(|id| id.trim().is_empty())
        {
            return Err(bad_request("third_party_id must not be empty"));
        }
        if matches!(side, Side::Debit) {
            total_debit = total_debit
                .checked_add(line.amount_xof)
                .ok_or_else(|| bad_request("journal line totals overflow"))?;
        }
        draft_lines.push(JournalLine {
            line_no: u32::try_from(index + 1).map_err(|_| bad_request("too many journal lines"))?,
            account: AccountCode::new(&line.account_code)
                .map_err(|_| bad_request("invalid account code"))?,
            side,
            amount: Xof(line.amount_xof),
            role,
            third_party_id: line.third_party_id.clone(),
            label: line.label.clone(),
            tax_rule_id: line.tax_rule_id.clone(),
        });
    }
    if let Some(document_id) = &request.document_id {
        let exists: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM source_documents WHERE tenant_id = $1 AND id = $2",
        )
        .bind(&tenant_id)
        .bind(document_id)
        .fetch_one(&state.pool)
        .await?;
        if exists != 1 {
            return Err(bad_request("document does not belong to this tenant"));
        }
    }
    let Some(tenant) = load_tenant_ledger_settings(&state.pool, &tenant_id).await? else {
        return Err(bad_request("tenant not registered"));
    };
    // Contrôle serveur des règles fiscales (#72) : les identifiants
    // référencés par les lignes sont validés contre le livre du pays du
    // tenant ; inconnu (ou d'un autre pays) et hors période de validité
    // sont rejetés en 400 ; une règle connue mais non vérifiée part en
    // HITL. Aucun indicateur client n'est lu ni cru.
    let mut referenced_tax_rule_ids: Vec<String> = Vec::new();
    for line in &request.lines {
        if let Some(id) = &line.tax_rule_id {
            if !referenced_tax_rule_ids.contains(id) {
                referenced_tax_rule_ids.push(id.clone());
            }
        }
    }
    // Résolution pack datée (#110) : pays du tenant, pack explicite,
    // date d'écriture. Hors période d'effet, rejet explicite plutôt
    // que réinterprétation avec un autre pack, mais seulement quand
    // l'écriture s'appuie sur le pack : référence fiscale explicite,
    // ou ligne TVA avec mapping applicable à sa date (#111), dont
    // les mappings non vérifiés bloquent alors le traitement
    // automatique. Une écriture manuelle sans référence fiscale ni
    // mapping applicable (packs courants v1, qui n'en déclarent
    // aucun, ou date hors période d'effet du pack) n'est jamais
    // rejetée pour la seule date du pack : rien n'est activé dans
    // le flux courant.
    let has_vat_line = draft_lines
        .iter()
        .any(|line| matches!(line.role, LineRole::VatInput | LineRole::VatOutput));
    let (tax_rule_book, vat_mapping_reasons) = if referenced_tax_rule_ids.is_empty()
        && !has_vat_line
    {
        (
            TaxRuleBook::for_country(tenant.country).map_err(|_| ApiError::internal())?,
            Vec::new(),
        )
    } else {
        let embedded;
        let resolver = match &state.country_pack_resolver {
            Some(injected) => injected.as_ref(),
            None => {
                embedded = core_accounting::country_pack::CountryPackResolver::embedded()
                    .map_err(|_| ApiError::internal())?;
                embedded
            }
        };
        // Lecture non datée du pack explicite : elle dit seulement
        // s'il déclare des mappings TVA. Sans référence fiscale et
        // sans mapping déclaré, aucun contrôle de date du pack ne
        // s'applique à l'écriture manuelle.
        let explicit = resolver
            .explicit_pack(tenant.country)
            .map_err(|_| ApiError::internal())?;
        if referenced_tax_rule_ids.is_empty()
            && (!has_vat_line || explicit.vat_mapping_book().is_none())
        {
            (explicit.tax_rule_book().clone(), Vec::new())
        } else {
            match resolver.resolve_explicit(tenant.country, &request.entry_date) {
                Ok(pack) => (
                    pack.tax_rule_book().clone(),
                    if has_vat_line {
                        pack.unverified_vat_mapping_reasons()
                    } else {
                        Vec::new()
                    },
                ),
                Err(core_accounting::country_pack::CountryPackError::InvalidDate(_)) => {
                    return Err(bad_request("invalid date"));
                }
                Err(core_accounting::country_pack::CountryPackError::PackNotEffectiveOnDate {
                    ..
                }) if referenced_tax_rule_ids.is_empty() => {
                    // Ligne TVA sans référence fiscale et pack hors
                    // période d'effet à la date d'écriture : aucun
                    // mapping n'est applicable, l'écriture manuelle
                    // n'est pas rejetée pour la date du pack.
                    (explicit.tax_rule_book().clone(), Vec::new())
                }
                Err(core_accounting::country_pack::CountryPackError::PackNotEffectiveOnDate {
                    ..
                }) => {
                    return Err(bad_request("tax rule not applicable on entry date"));
                }
                Err(_) => return Err(ApiError::internal()),
            }
        }
    };
    let unverified_tax_rule_ids = tax_rule_book
        .validate_references(&referenced_tax_rule_ids, &request.entry_date)
        .map_err(|error| match error {
            TaxError::UnknownTaxRule(_) => bad_request("unknown tax rule"),
            TaxError::TaxRuleNotApplicable(_) => {
                bad_request("tax rule not applicable on entry date")
            }
            TaxError::InvalidDate(_) => bad_request("invalid date"),
            _ => ApiError::internal(),
        })?;
    let journal_kind: Option<String> = sqlx::query_scalar(
        "SELECT kind FROM journal_codes WHERE tenant_id = $1 AND code = $2 AND is_active = 1",
    )
    .bind(&tenant_id)
    .bind(&journal_code)
    .fetch_optional(&state.pool)
    .await?;
    let Some(journal_kind) = journal_kind else {
        return Err(bad_request("unknown journal for this tenant"));
    };
    let (entry_kind, journal_route) = match journal_kind.as_str() {
        "PURCHASES" => (
            EntryKind::PurchaseInvoice,
            JournalRoute::Invoice {
                code: journal_code.clone(),
                kind: JournalKind::Purchases,
            },
        ),
        "SALES" => (
            EntryKind::SalesInvoice,
            JournalRoute::Invoice {
                code: journal_code.clone(),
                kind: JournalKind::Sales,
            },
        ),
        "BANK" | "MOBILE_MONEY" => {
            let is_bank = journal_kind.as_str() == "BANK";
            let (kind, journal_kind) = if is_bank {
                ("BANK", JournalKind::Bank)
            } else {
                ("MOBILE_MONEY", JournalKind::MobileMoney)
            };
            let ledger_account: Option<String> = sqlx::query_scalar(
                "SELECT ledger_account_code FROM financial_accounts \
                 WHERE tenant_id = $1 AND journal_code = $2 AND kind = $3 ORDER BY id LIMIT 1",
            )
            .bind(&tenant_id)
            .bind(&journal_code)
            .bind(kind)
            .fetch_optional(&state.pool)
            .await?;
            let Some(ledger_account) = ledger_account else {
                return Err(bad_request("journal has no linked financial account"));
            };
            let ledger_account =
                AccountCode::new(&ledger_account).map_err(|_| ApiError::internal())?;
            (
                if is_bank {
                    EntryKind::BankStatement
                } else {
                    EntryKind::MobileMoneyStatement
                },
                JournalRoute::FinancialAccount {
                    kind: if is_bank {
                        FinancialAccountKind::Bank
                    } else {
                        FinancialAccountKind::MobileMoney
                    },
                    journal_code: journal_code.clone(),
                    journal_kind,
                    ledger_account,
                },
            )
        }
        _ => {
            return Err(bad_request("journal kind cannot receive submitted entries"));
        }
    };
    if let Some(declared_kind) = &request.entry_kind {
        match parse_entry_kind(declared_kind) {
            Some(kind) if kind == entry_kind => {}
            _ => {
                return Err(bad_request("entry_kind does not match the journal"));
            }
        }
    }
    let mut supplier_known = false;
    let mut supplier_has_tax_id = false;
    let mut seen_third_parties: Vec<String> = Vec::new();
    for line in &request.lines {
        let Some(third_party_id) = &line.third_party_id else {
            continue;
        };
        if seen_third_parties.contains(third_party_id) {
            continue;
        }
        seen_third_parties.push(third_party_id.clone());
        let tax_id: Option<Option<String>> =
            sqlx::query_scalar("SELECT tax_id FROM third_parties WHERE tenant_id = $1 AND id = $2")
                .bind(&tenant_id)
                .bind(third_party_id)
                .fetch_optional(&state.pool)
                .await?;
        let Some(tax_id) = tax_id else {
            return Err(bad_request("third party does not belong to this tenant"));
        };
        supplier_known = true;
        if tax_id
            .as_deref()
            .is_some_and(|value| !value.trim().is_empty())
        {
            supplier_has_tax_id = true;
        }
    }
    let confidence = request
        .confidence_bp
        .map(ConfidenceBp::new)
        .transpose()
        .map_err(|_| bad_request("confidence out of range"))?;
    let decision_amount = request.decision_amount_xof.unwrap_or(total_debit);
    let draft = JournalEntryDraft {
        id: Uuid::new_v4().to_string(),
        tenant_id: tenant_id.clone(),
        journal_code: journal_code.clone(),
        entry_date: request.entry_date.clone(),
        description: request.description.clone(),
        document_id: request.document_id.clone(),
        reverses_entry_id: None,
        confidence,
        lines: draft_lines,
    };
    let context = EntryPolicyContext {
        country: tenant.country,
        entry_kind,
        entry_date: request.entry_date.clone(),
        created_at: ingestion::now_iso(),
        decision_amount_xof: Xof(decision_amount),
        purchase_invoice_with_vat: entry_kind == EntryKind::PurchaseInvoice
            && draft
                .lines
                .iter()
                .any(|line| line.role == LineRole::VatInput),
        electronic_invoice_present: request.electronic_invoice_present,
        supplier_known,
        supplier_has_tax_id,
        ci_exemption: request.ci_exemption.map(|exemption| ExemptionEvidence {
            exemption: exemption.exemption,
            basis: exemption.basis,
        }),
        tax_attestation_expires_on: request.tax_attestation_expires_on,
        unverified_tax_rule_ids,
        pack_provenance: tax_rule_book.pack_provenance.clone(),
        additional_hitl_reasons: vat_mapping_reasons,
    };
    let catalog = load_account_catalog(&state.pool).await?;
    let mut ids = UuidEntryIds;
    let generation = generate_entry(
        draft,
        journal_route,
        &context,
        tenant.settings,
        &catalog,
        &mut ids,
    )
    .map_err(entry_generation_error)?;
    let target_status = match generation.target_status {
        EntryStatus::Posted => "POSTED",
        EntryStatus::PendingHitl => "PENDING_HITL",
        _ => return Err(ApiError::internal()),
    };
    let entry = generation.entry.draft();
    let total_xof = generation.entry.total().0;
    let tax_context = json!({
        "country": match tenant.country {
            CountryCode::Ci => "CI",
            CountryCode::Tg => "TG",
        CountryCode::Sn => "SN",
        },
        "entry_kind": match entry_kind {
            EntryKind::PurchaseInvoice => "PURCHASE_INVOICE",
            EntryKind::SalesInvoice => "SALES_INVOICE",
            EntryKind::BankStatement => "BANK_STATEMENT",
            EntryKind::MobileMoneyStatement => "MOBILE_MONEY_STATEMENT",
        },
        "unverified_tax_rule_ids": context.unverified_tax_rule_ids,
        "decision_amount_xof": decision_amount.to_string(),
    })
    .to_string();
    let mut tx = state.pool.begin().await?;
    sqlx::query(
        "INSERT INTO journal_entries \
         (id, tenant_id, journal_code, entry_date, description, status, document_id, \
          extraction_id, reverses_entry_id, confidence_bp, tax_context_json, created_at, posted_at) \
         VALUES ($1, $2, $3, $4, $5, 'DRAFT', $6, NULL, NULL, $7, $8, CAST(CURRENT_TIMESTAMP AS TEXT), NULL)",
    )
    .bind(&entry.id)
    .bind(&tenant_id)
    .bind(&entry.journal_code)
    .bind(&entry.entry_date)
    .bind(&entry.description)
    .bind(&entry.document_id)
    .bind(entry.confidence.map(|confidence| i32::from(confidence.get())))
    .bind(&tax_context)
    .execute(&mut *tx)
    .await?;
    for line in &entry.lines {
        let (debit, credit) = match line.side {
            Side::Debit => (line.amount.0, 0i64),
            Side::Credit => (0i64, line.amount.0),
        };
        sqlx::query(
            "INSERT INTO journal_lines \
             (id, tenant_id, entry_id, line_no, account_code, debit, credit, line_role, \
              third_party_id, label, tax_rule_id) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
        )
        .bind(Uuid::new_v4().to_string())
        .bind(&tenant_id)
        .bind(&entry.id)
        .bind(i32::try_from(line.line_no).map_err(|_| ApiError::internal())?)
        .bind(line.account.as_str())
        .bind(debit)
        .bind(credit)
        .bind(serde_name(&line.role))
        .bind(&line.third_party_id)
        .bind(&line.label)
        .bind(&line.tax_rule_id)
        .execute(&mut *tx)
        .await?;
    }
    let mut hitl_task_id = None;
    if let Some(task) = &generation.hitl_task {
        hitl_task_id = Some(task.id.clone());
        sqlx::query(
            "INSERT INTO hitl_tasks \
             (id, tenant_id, entry_id, document_id, status, created_at, assigned_to, \
              resolved_by, resolved_at, resolution_note) \
             VALUES ($1, $2, $3, $4, 'OPEN', $5, NULL, NULL, NULL, NULL)",
        )
        .bind(&task.id)
        .bind(&tenant_id)
        .bind(&task.entry_id)
        .bind(&task.document_id)
        .bind(&task.created_at)
        .execute(&mut *tx)
        .await?;
        for reason in &task.reasons {
            sqlx::query(
                "INSERT INTO hitl_reasons \
                 (id, tenant_id, task_id, reason_code, severity, policy_id, detail_json) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7)",
            )
            .bind(&reason.id)
            .bind(&tenant_id)
            .bind(&task.id)
            .bind(serde_name(&reason.reason.code))
            .bind(match reason.reason.severity {
                core_accounting::Severity::Blocking => "BLOCKING",
                core_accounting::Severity::Warning => "WARNING",
            })
            .bind(&reason.reason.policy_id)
            .bind(
                reason
                    .reason
                    .detail
                    .as_ref()
                    .map(|detail| serde_json::to_string(detail).unwrap_or_default()),
            )
            .execute(&mut *tx)
            .await?;
        }
    }
    for trace in &generation.exemption_traces {
        sqlx::query(
            "INSERT INTO exemption_traces (id, entry_id, exemption, basis, created_at) \
             VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(&trace.id)
        .bind(&trace.entry_id)
        .bind(&trace.exemption)
        .bind(&trace.basis)
        .bind(&trace.created_at)
        .execute(&mut *tx)
        .await?;
    }
    if target_status == "POSTED" {
        sqlx::query(
            "UPDATE journal_entries SET status = 'POSTED', posted_at = CAST(CURRENT_TIMESTAMP AS TEXT) \
             WHERE tenant_id = $1 AND id = $2 AND status = 'DRAFT'",
        )
        .bind(&tenant_id)
        .bind(&entry.id)
        .execute(&mut *tx)
        .await?;
        // #184 : recalcul borné, même transaction.
        crate::reconciliation::recalculate_for_posted_entry_tx(
            &mut tx,
            &tenant_id,
            &entry.id,
            &ingestion::now_iso(),
        )
        .await
        .map_err(|_| ApiError::internal())?;
    } else {
        sqlx::query(
            "UPDATE journal_entries SET status = 'PENDING_HITL' \
             WHERE tenant_id = $1 AND id = $2 AND status = 'DRAFT'",
        )
        .bind(&tenant_id)
        .bind(&entry.id)
        .execute(&mut *tx)
        .await?;
    }
    let reasons: Vec<Value> = generation
        .hitl_task
        .as_ref()
        .map(|task| {
            task.reasons
                .iter()
                .map(|reason| serde_json::to_value(&reason.reason).unwrap_or(Value::Null))
                .collect()
        })
        .unwrap_or_default();
    write_audit(
        &mut tx,
        &principal,
        "JOURNAL_ENTRY_SUBMIT",
        "JOURNAL_ENTRY",
        &entry.id,
        json!({
            "status": target_status,
            "journal_code": entry.journal_code,
            "total_xof": total_xof.to_string(),
            "hitl_task_id": hitl_task_id,
            "reasons": reasons.iter().filter_map(|reason| reason.get("code").and_then(Value::as_str)).collect::<Vec<_>>(),
        }),
    )
    .await?;
    tx.commit().await?;
    if let Some(task_id) = &hitl_task_id {
        state.notify_pending_hitl(&tenant_id, task_id);
    }
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "id": entry.id,
            "status": target_status,
            "total_xof": total_xof.to_string(),
            "journal_code": entry.journal_code,
            "entry_date": entry.entry_date,
            "hitl_task_id": hitl_task_id,
            "reasons": reasons,
        })),
    ))
}

fn bad_request(message: impl Into<Cow<'static, str>>) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, message)
}

fn conflict(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::CONFLICT, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        body::{to_bytes, Body},
        http::Request,
    };
    use sqlx::any::AnyPoolOptions;
    use tower::ServiceExt;

    struct TestTokens {
        a: String,
        b: String,
        read_a: String,
        hash_key: Vec<u8>,
    }

    async fn test_app() -> Result<(Router, AnyPool, TestTokens)> {
        test_app_with_ingestion(None).await
    }

    async fn test_app_with_ingestion(
        ingestion: Option<ingestion::Ingestion>,
    ) -> Result<(Router, AnyPool, TestTokens)> {
        test_app_with_ingestion_and_cors(ingestion, Vec::new(), None).await
    }

    async fn test_app_with_cors(
        cors_origins: Vec<String>,
    ) -> Result<(Router, AnyPool, TestTokens)> {
        test_app_with_ingestion_and_cors(None, cors_origins, None).await
    }

    async fn test_app_with_pack_resolver(
        resolver: core_accounting::country_pack::CountryPackResolver,
    ) -> Result<(Router, AnyPool, TestTokens)> {
        test_app_with_ingestion_and_cors(None, Vec::new(), Some(resolver)).await
    }

    async fn test_app_with_ingestion_and_cors(
        ingestion: Option<ingestion::Ingestion>,
        cors_origins: Vec<String>,
        pack_resolver: Option<core_accounting::country_pack::CountryPackResolver>,
    ) -> Result<(Router, AnyPool, TestTokens)> {
        let (app, pool, tokens, _state) =
            test_app_with_ingestion_and_cors_state(ingestion, cors_origins, pack_resolver).await?;
        Ok((app, pool, tokens))
    }

    async fn test_app_with_ingestion_state(
        ingestion: Option<ingestion::Ingestion>,
    ) -> Result<(Router, AnyPool, TestTokens, AppState)> {
        test_app_with_ingestion_and_cors_state(ingestion, Vec::new(), None).await
    }

    async fn test_app_with_ingestion_and_cors_state(
        ingestion: Option<ingestion::Ingestion>,
        cors_origins: Vec<String>,
        pack_resolver: Option<core_accounting::country_pack::CountryPackResolver>,
    ) -> Result<(Router, AnyPool, TestTokens, AppState)> {
        sqlx::any::install_default_drivers();
        let pool = AnyPoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await?;
        sqlx::raw_sql(
            "CREATE TABLE tenants (
                 id TEXT PRIMARY KEY, name TEXT NOT NULL,
                 country_code TEXT NOT NULL CHECK (country_code IN ('CI', 'TG', 'SN')),
                 currency TEXT NOT NULL DEFAULT 'XOF' CHECK (currency = 'XOF'),
                 hitl_amount_threshold_xof BIGINT NOT NULL DEFAULT 1000000
                     CHECK (hitl_amount_threshold_xof >= 0),
                 hitl_confidence_threshold_bp INTEGER NOT NULL DEFAULT 8500
                     CHECK (hitl_confidence_threshold_bp BETWEEN 0 AND 10000),
                 reconciliation_date_window_days INTEGER NOT NULL DEFAULT 3
                     CHECK (reconciliation_date_window_days BETWEEN 0 AND 365),
                 created_at TEXT NOT NULL,
                 country_pack_id TEXT,
                 accounting_regime TEXT NOT NULL DEFAULT 'NORMAL'
                     CHECK (accounting_regime IN ('SMT', 'NORMAL')),
                 country_pack_effective_from TEXT,
                 expert_confirmation_status TEXT NOT NULL DEFAULT 'PENDING'
                     CHECK (expert_confirmation_status IN ('PENDING', 'CONFIRMED'))
             );
             INSERT INTO tenants (id, name, country_code, created_at, country_pack_id,
                 country_pack_effective_from, expert_confirmation_status)
             VALUES ('tenant-a', 'Cabinet A', 'CI', 'now', 'ci-2026-v1', '2026-01-01', 'PENDING'),
                    ('tenant-b', 'Cabinet B', 'TG', 'now', 'tg-2026-v2-1', '2026-01-01', 'CONFIRMED');
             CREATE TABLE api_tokens (
                 id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL, actor TEXT NOT NULL,
                 token_hash TEXT NOT NULL UNIQUE, scopes TEXT NOT NULL,
                 created_at TEXT NOT NULL, revoked_at TEXT
             );
             CREATE TABLE api_auth_state (
                 token_hash TEXT PRIMARY KEY, failures INTEGER NOT NULL,
                 failure_window_start INTEGER NOT NULL, locked_until INTEGER,
                 rate_window_start INTEGER NOT NULL, request_count INTEGER NOT NULL,
                 updated_at INTEGER NOT NULL
             );
             CREATE TABLE journal_entries (
                 id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL, journal_code TEXT NOT NULL,
                 entry_date TEXT NOT NULL, description TEXT NOT NULL, status TEXT NOT NULL,
                 document_id TEXT, extraction_id TEXT, reverses_entry_id TEXT, confidence_bp INTEGER,
                 tax_context_json TEXT, created_at TEXT NOT NULL, posted_at TEXT
             );
             CREATE UNIQUE INDEX uq_journal_entries_tenant_id
                 ON journal_entries (tenant_id, id);
             CREATE TABLE journal_lines (
                 id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL, entry_id TEXT NOT NULL,
                 line_no INTEGER NOT NULL, account_code TEXT NOT NULL, debit INTEGER NOT NULL,
                 credit INTEGER NOT NULL, line_role TEXT NOT NULL, third_party_id TEXT,
                 label TEXT, tax_rule_id TEXT
             );
             CREATE TABLE hitl_tasks (
                 id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL, entry_id TEXT NOT NULL,
                 document_id TEXT, status TEXT NOT NULL, created_at TEXT NOT NULL,
                 assigned_to TEXT, resolved_by TEXT, resolved_at TEXT, resolution_note TEXT
             );
             CREATE TABLE hitl_reasons (
                 id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL, task_id TEXT NOT NULL,
                 reason_code TEXT NOT NULL, severity TEXT NOT NULL, policy_id TEXT, detail_json TEXT
             );
             CREATE TABLE imputation_runs (
                 id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL, entry_id TEXT NOT NULL,
                 line_ref TEXT NOT NULL, candidates_json TEXT NOT NULL, selected_code TEXT,
                 confidence_bp INTEGER, model TEXT NOT NULL, prompt_version TEXT NOT NULL,
                 output_json TEXT NOT NULL, created_at TEXT NOT NULL
             );
             CREATE TABLE extractions (
                 id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL, document_id TEXT,
                 model TEXT, schema_version TEXT, payload_json TEXT NOT NULL,
                 confidence_bp INTEGER, created_at TEXT, UNIQUE (tenant_id, id)
             );
             CREATE TABLE source_documents (
                 id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL,
                 channel TEXT NOT NULL DEFAULT 'UPLOAD',
                 storage_uri TEXT NOT NULL DEFAULT '',
                 sha256 TEXT NOT NULL DEFAULT '', mime_type TEXT NOT NULL DEFAULT 'application/pdf',
                 received_at TEXT NOT NULL DEFAULT 'now', doc_type TEXT,
                 triage_status TEXT NOT NULL DEFAULT 'RECEIVED',
                 complexity TEXT, mm_operator TEXT, error_message TEXT
             );
             CREATE TABLE audit_log (
                 id TEXT PRIMARY KEY, tenant_id TEXT, actor TEXT NOT NULL, action TEXT NOT NULL,
                 entity TEXT NOT NULL, entity_id TEXT NOT NULL, detail_json TEXT, at TEXT NOT NULL
             );
             CREATE TABLE accounts (
                 code TEXT PRIMARY KEY, label TEXT NOT NULL, class INTEGER NOT NULL,
                 normal_balance TEXT NOT NULL, system TEXT NOT NULL DEFAULT 'NORMAL',
                 is_postable INTEGER NOT NULL
             );
             CREATE TABLE journal_codes (
                 tenant_id TEXT NOT NULL, code TEXT NOT NULL, label TEXT NOT NULL,
                 kind TEXT NOT NULL, is_active INTEGER NOT NULL DEFAULT 1
             );
             CREATE TABLE financial_accounts (
                 id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL, kind TEXT NOT NULL,
                 label TEXT NOT NULL, mm_operator TEXT, external_ref TEXT,
                 ledger_account_code TEXT NOT NULL, journal_code TEXT NOT NULL,
                 is_active INTEGER NOT NULL DEFAULT 1, created_at TEXT NOT NULL
             );
             CREATE TABLE statement_lines (
                 id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL,
                 financial_account_id TEXT NOT NULL, document_id TEXT NOT NULL,
                 line_no INTEGER NOT NULL, value_date TEXT NOT NULL, label TEXT NOT NULL,
                 amount_xof INTEGER NOT NULL, balance_after_xof INTEGER,
                 counterparty TEXT, bank_ref TEXT, is_fee INTEGER NOT NULL DEFAULT 0,
                 fee_source_line_id TEXT,
                 match_status TEXT NOT NULL DEFAULT 'UNMATCHED',
                 matched_entry_id TEXT, created_at TEXT NOT NULL
             );
             CREATE UNIQUE INDEX uq_statement_lines_fee_source
               ON statement_lines (tenant_id, fee_source_line_id)
               WHERE fee_source_line_id IS NOT NULL;
             CREATE TABLE match_suggestions (
                 id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL,
                 statement_line_id TEXT NOT NULL, candidate_entry_id TEXT NOT NULL,
                 score INTEGER NOT NULL, rule_applied TEXT NOT NULL, created_at TEXT NOT NULL
             );
             CREATE TABLE statement_line_allocations (
                 id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL,
                 statement_line_id TEXT NOT NULL, journal_entry_id TEXT NOT NULL,
                 amount_xof INTEGER NOT NULL, position INTEGER NOT NULL,
                 created_at TEXT NOT NULL
             );
             CREATE TABLE third_parties (
                 id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL, kind TEXT NOT NULL,
                 name TEXT NOT NULL, tax_id TEXT, is_resident INTEGER, created_at TEXT NOT NULL
             );
             CREATE TABLE exemption_traces (
                 id TEXT PRIMARY KEY, entry_id TEXT NOT NULL, exemption TEXT NOT NULL,
                 basis TEXT, created_at TEXT NOT NULL
             );
             CREATE TRIGGER prevent_posted_entry_update BEFORE UPDATE ON journal_entries
             WHEN OLD.status = 'POSTED' BEGIN SELECT RAISE(ABORT, 'posted entry immutable'); END;
             CREATE TRIGGER prevent_posted_line_delete BEFORE DELETE ON journal_lines
             WHEN (SELECT status FROM journal_entries WHERE id = OLD.entry_id) = 'POSTED'
             BEGIN SELECT RAISE(ABORT, 'posted lines immutable'); END;
             CREATE TRIGGER prevent_posted_task_update BEFORE UPDATE ON hitl_tasks
             WHEN (SELECT status FROM journal_entries WHERE id = OLD.entry_id) = 'POSTED'
             BEGIN SELECT RAISE(ABORT, 'posted task immutable'); END;
             CREATE TRIGGER require_balanced_posting BEFORE UPDATE OF status ON journal_entries
             WHEN NEW.status = 'POSTED' AND (
                 (SELECT COUNT(*) FROM journal_lines WHERE entry_id = NEW.id) < 2 OR
                 (SELECT COALESCE(SUM(debit), 0) FROM journal_lines WHERE entry_id = NEW.id) <>
                 (SELECT COALESCE(SUM(credit), 0) FROM journal_lines WHERE entry_id = NEW.id) OR
                 EXISTS (SELECT 1 FROM hitl_tasks WHERE entry_id = NEW.id AND status = 'OPEN')
             ) BEGIN SELECT RAISE(ABORT, 'entry not postable'); END;
             CREATE TRIGGER prevent_reversal_change BEFORE UPDATE ON journal_entries
             WHEN OLD.status = 'POSTED' BEGIN SELECT RAISE(ABORT, 'posted entry immutable'); END;",
        )
        .execute(&pool)
        .await?;
        sqlx::query(
            "INSERT INTO accounts (code, label, class, normal_balance, is_postable) VALUES
             ('4431', 'TVA facturée', 4, 'CREDIT', 1),
             ('4451', 'TVA récupérable sur immobilisations', 4, 'DEBIT', 1),
             ('4452', 'TVA récupérable sur achats', 4, 'DEBIT', 1),
             ('4453', 'TVA récupérable sur transport', 4, 'DEBIT', 1),
             ('4454', 'TVA récupérable sur services extérieurs et autres charges', 4, 'DEBIT', 1),
             ('611', 'Transports sur achats', 6, 'DEBIT', 1),
             ('622', 'Locations et charges locatives', 6, 'DEBIT', 1),
             ('447', 'État, impôts retenus à la source', 4, 'CREDIT', 1),
             ('4478', 'Retenues AIRSI', 4, 'CREDIT', 1),
             ('55', 'Instruments de monnaie électronique', 5, 'DEBIT', 1),
             ('631', 'Frais de services bancaires et assimilés', 6, 'DEBIT', 0),
             ('6317', 'Frais d''instruments de monnaie électronique', 6, 'DEBIT', 1),
             ('401', 'Fournisseurs', 4, 'CREDIT', 1),
             ('411', 'Clients', 4, 'DEBIT', 1),
             ('521', 'Banques', 5, 'DEBIT', 1),
             ('551', 'Instruments de monnaie électronique', 5, 'DEBIT', 1),
             ('601', 'Achats de marchandises', 6, 'DEBIT', 1),
             ('604', 'Achats fictifs', 6, 'DEBIT', 1),
             ('701', 'Ventes de marchandises', 7, 'CREDIT', 1)",
        )
        .execute(&pool)
        .await?;
        // Parent key of the composite FKs (0013/0014/0016), as created
        // by migration 0004 on the real schema.
        sqlx::raw_sql(
            "CREATE UNIQUE INDEX uq_source_documents_tenant_id \
             ON source_documents (tenant_id, id);",
        )
        .execute(&pool)
        .await?;
        sqlx::raw_sql(include_str!(
            "../../../migrations/0013_document_imputation_suggestions.sql"
        ))
        .execute(&pool)
        .await?;
        sqlx::raw_sql(include_str!(
            "../../../migrations/0014_proposal_hitl_uniqueness.sql"
        ))
        .execute(&pool)
        .await?;
        sqlx::raw_sql(include_str!(
            "../../../migrations/0016_durable_ingestion.sql"
        ))
        .execute(&pool)
        .await?;
        sqlx::raw_sql(include_str!(
            "../../../migrations/0017_country_pack_provenance.sql"
        ))
        .execute(&pool)
        .await?;
        // Parent key of the composite FKs of 0018, as created by
        // migration 0007 on the real schema.
        sqlx::raw_sql(
            "CREATE UNIQUE INDEX uq_statement_lines_tenant_id \
             ON statement_lines (tenant_id, id);",
        )
        .execute(&pool)
        .await?;
        sqlx::raw_sql(include_str!(
            "../../../migrations/0018_match_entry_claims.sql"
        ))
        .execute(&pool)
        .await?;
        sqlx::raw_sql(include_str!("../../../migrations/0019_extraction_v2.sql"))
            .execute(&pool)
            .await?;
        // Parent key of the composite FKs of 0020 (hitl_tasks), as
        // created by migration 0004 on the real schema.
        sqlx::raw_sql(
            "CREATE UNIQUE INDEX uq_hitl_tasks_tenant_id \
             ON hitl_tasks (tenant_id, id);",
        )
        .execute(&pool)
        .await?;
        sqlx::raw_sql(include_str!(
            "../../../migrations/0020_proposal_blocked_cases.sql"
        ))
        .execute(&pool)
        .await?;
        sqlx::raw_sql(include_str!(
            "../../../migrations/0022_browser_sessions.sql"
        ))
        .execute(&pool)
        .await?;
        for tenant_id in ["tenant-a", "tenant-b"] {
            sqlx::query(
                "INSERT INTO journal_entries
                 (id, tenant_id, journal_code, entry_date, description, status, created_at)
                 VALUES ($1, $2, 'OD', '2026-01-01', 'test entry', 'PENDING_HITL', 'now')",
            )
            .bind(format!("entry-{tenant_id}"))
            .bind(tenant_id)
            .execute(&pool)
            .await?;
            sqlx::query(
                "INSERT INTO journal_lines
                 (id, tenant_id, entry_id, line_no, account_code, debit, credit, line_role)
                 VALUES ($1, $2, $3, 1, '6317', 100, 0, 'OTHER'),
                        ($4, $5, $6, 2, '55', 0, 100, 'OTHER')",
            )
            .bind(format!("line-debit-{tenant_id}"))
            .bind(tenant_id)
            .bind(format!("entry-{tenant_id}"))
            .bind(format!("line-credit-{tenant_id}"))
            .bind(tenant_id)
            .bind(format!("entry-{tenant_id}"))
            .execute(&pool)
            .await?;
            sqlx::query(
                "INSERT INTO hitl_tasks (id, tenant_id, entry_id, status, created_at)
                 VALUES ($1, $2, $3, 'OPEN', 'now')",
            )
            .bind(format!("task-{tenant_id}"))
            .bind(tenant_id)
            .bind(format!("entry-{tenant_id}"))
            .execute(&pool)
            .await?;
            sqlx::query(
                "INSERT INTO hitl_reasons
                 (id, tenant_id, task_id, reason_code, severity, detail_json)
                 VALUES ($1, $2, $3, 'LOW_CONFIDENCE', 'BLOCKING', '{}')",
            )
            .bind(format!("reason-{tenant_id}"))
            .bind(tenant_id)
            .bind(format!("task-{tenant_id}"))
            .execute(&pool)
            .await?;
            sqlx::raw_sql(&format!(
                "INSERT INTO journal_codes (tenant_id, code, label, kind) \
                 VALUES ('{t}', 'BQ', 'Journal de banque', 'BANK'), \
                        ('{t}', 'MM', 'Journal Mobile Money', 'MOBILE_MONEY'), \
                        ('{t}', 'HA', 'Journal des achats', 'PURCHASES'), \
                        ('{t}', 'VE', 'Journal des ventes', 'SALES'), \
                        ('{t}', 'CA', 'Journal de caisse', 'CASH'), \
                        ('{t}', 'OD', 'Journal des opérations diverses', 'MISC'), \
                        ('{t}', 'AN', 'Journal des à-nouveaux', 'OPENING');
                 INSERT INTO third_parties (id, tenant_id, kind, name, tax_id, is_resident, created_at) \
                 VALUES ('tp-supplier-{t}', '{t}', 'SUPPLIER', 'Fournisseur test', 'CI1234567A', 1, 'now'), \
                        ('tp-no-tax-{t}', '{t}', 'SUPPLIER', 'Fournisseur sans NIF', NULL, 1, 'now');
                 INSERT INTO source_documents (id, tenant_id) VALUES ('doc-{t}', '{t}');
                 INSERT INTO financial_accounts
                 (id, tenant_id, kind, label, ledger_account_code, journal_code, created_at)
                 VALUES ('fa-bank-{t}', '{t}', 'BANK', 'banque test', '521', 'BQ', 'now'),
                        ('fa-mm-{t}', '{t}', 'MOBILE_MONEY', 'wave test', '55', 'MM', 'now');
                 UPDATE financial_accounts SET mm_operator = 'WAVE' WHERE id = 'fa-mm-{t}';
                 INSERT INTO journal_entries
                 (id, tenant_id, journal_code, entry_date, description, status, created_at)
                 VALUES ('posted-1-{t}', '{t}', 'OD', '2026-01-01', 'posted entry', 'POSTED', 'now'),
                        ('posted-2-{t}', '{t}', 'OD', '2026-01-02', 'posted entry 2', 'POSTED', 'now');
                 INSERT INTO statement_lines
                 (id, tenant_id, financial_account_id, document_id, line_no, value_date,
                  label, amount_xof, bank_ref, created_at)
                 VALUES ('sl-1-{t}', '{t}', 'fa-bank-{t}', 'doc-{t}', 1, '2026-01-02',
                         'virement client', 54000, 'REF-1', 'now'),
                        ('sl-2-{t}', '{t}', 'fa-mm-{t}', 'doc-{t}', 2, '2026-01-03',
                         'paiement wave', -10000, NULL, 'now');
                 INSERT INTO match_suggestions
                 (id, tenant_id, statement_line_id, candidate_entry_id, score, rule_applied, created_at)
                 VALUES ('sug-1-{t}', '{t}', 'sl-1-{t}', 'posted-1-{t}', 10000, 'SAME_REFERENCE', 'now'),
                        ('sug-2-{t}', '{t}', 'sl-1-{t}', 'posted-2-{t}', 9000, 'AMOUNT_DATE', 'now'),
                        ('sug-3-{t}', '{t}', 'sl-1-{t}', 'entry-{t}', 8000, 'MOBILE_MONEY_SPLIT', 'now');",
                t = tenant_id
            ))
            .execute(&pool)
            .await?;
        }
        let tokens = TestTokens {
            a: Uuid::new_v4().simple().to_string(),
            b: Uuid::new_v4().simple().to_string(),
            read_a: Uuid::new_v4().simple().to_string(),
            hash_key: Uuid::new_v4().to_string().into_bytes(),
        };
        let mut state = AppState::new(pool.clone(), tokens.hash_key.clone())?;
        if let Some(ingestion) = ingestion {
            state = state.with_ingestion(ingestion);
        }
        state = state.with_cors_origins(cors_origins);
        if let Some(resolver) = pack_resolver {
            state = state.with_country_pack_resolver(resolver);
        }
        state
            .bootstrap_tokens(vec![
                TenantCredential {
                    tenant_id: "tenant-a".to_owned(),
                    actor_id: "reviewer-a".to_owned(),
                    token: tokens.a.clone(),
                    scopes: vec![ApiScope::Admin],
                    country_code: None,
                },
                TenantCredential {
                    tenant_id: "tenant-b".to_owned(),
                    actor_id: "reviewer-b".to_owned(),
                    token: tokens.b.clone(),
                    scopes: vec![ApiScope::Admin],
                    country_code: None,
                },
                TenantCredential {
                    tenant_id: "tenant-a".to_owned(),
                    actor_id: "reader-a".to_owned(),
                    token: tokens.read_a.clone(),
                    scopes: vec![ApiScope::Read],
                    country_code: None,
                },
            ])
            .await?;
        Ok((router(state.clone()), pool, tokens, state))
    }

    /// Base de test construite par les vraies migrations (fichiers SQL, meme
    /// ordre que `scripts/migrate.py`), pas par le schema ecrit a la main de
    /// `test_app()` : les garde-fous des migrations (triggers de
    /// `0005_statement_line_guards`, CHECK, `statement_line_match_events`)
    /// sont actifs. Fichier SQLite temporaire, a supprimer en fin de test.
    /// Donnees minimales : une ligne Wave SANS suggestion (la condition du
    /// bug #81) et deux ecritures POSTED. Les colonnes NOT NULL / CHECK du
    /// vrai schema sont respectees (posted_at obligatoire pour POSTED,
    /// mm_operator et ledger 55x pour MOBILE_MONEY, channel/sha256 du
    /// document).
    async fn test_app_with_real_migrations(
    ) -> Result<(Router, AnyPool, TestTokens, std::path::PathBuf)> {
        let path =
            std::env::temp_dir().join(format!("ohada-migrated-{}.db", Uuid::new_v4().simple()));
        let database_url = format!("sqlite:{}", path.display());
        run_migrations(&database_url).await?;
        let pool = connect_database(&database_url).await?;
        sqlx::raw_sql(
            "INSERT INTO tenants (id, name, country_code, created_at)
             VALUES ('tenant-a', 'Cabinet A', 'CI', 'now');
             INSERT INTO accounts (code, label, class, normal_balance, is_postable)
             VALUES ('55', 'Instruments de monnaie électronique', 5, 'DEBIT', 1),
                    ('601', 'Achats de marchandises', 6, 'DEBIT', 1),
             ('604', 'Achats fictifs', 6, 'DEBIT', 1),
                    ('701', 'Ventes de marchandises', 7, 'CREDIT', 1);
             INSERT INTO journal_codes (tenant_id, code, label, kind)
             VALUES ('tenant-a', 'OD', 'Journal des opérations diverses', 'MISC'),
                    ('tenant-a', 'MM', 'Journal Mobile Money', 'MOBILE_MONEY');
             INSERT INTO source_documents
             (id, tenant_id, channel, storage_uri, sha256, mime_type, received_at)
             VALUES ('doc-tenant-a', 'tenant-a', 'UPLOAD', '', 'sha-migrated', 'application/pdf', 'now');
             INSERT INTO financial_accounts
             (id, tenant_id, kind, label, mm_operator, ledger_account_code, journal_code, created_at)
             VALUES ('fa-mm-tenant-a', 'tenant-a', 'MOBILE_MONEY', 'wave test', 'WAVE', '55', 'MM', 'now');
             -- Les ecritures naissent PENDING_HITL (garde-fou 0002 : une
             -- ecriture ne nait jamais POSTED), avec deux lignes equilibrees,
             -- puis passent a POSTED par UPDATE (posted_at obligatoire).
             INSERT INTO journal_entries
             (id, tenant_id, journal_code, entry_date, description, status, created_at)
             VALUES ('posted-1-tenant-a', 'tenant-a', 'OD', '2026-01-01', 'posted entry', 'PENDING_HITL', 'now'),
                    ('posted-2-tenant-a', 'tenant-a', 'OD', '2026-01-02', 'posted entry 2', 'PENDING_HITL', 'now');
             INSERT INTO journal_lines
             (id, entry_id, line_no, account_code, debit, credit, line_role, tenant_id)
             VALUES ('jl-1a-tenant-a', 'posted-1-tenant-a', 1, '601', 10000, 0, 'OTHER', 'tenant-a'),
                    ('jl-1b-tenant-a', 'posted-1-tenant-a', 2, '701', 0, 10000, 'OTHER', 'tenant-a'),
                    ('jl-2a-tenant-a', 'posted-2-tenant-a', 1, '601', 10000, 0, 'OTHER', 'tenant-a'),
                    ('jl-2b-tenant-a', 'posted-2-tenant-a', 2, '701', 0, 10000, 'OTHER', 'tenant-a');
             UPDATE journal_entries SET status = 'POSTED', posted_at = '2026-01-01'
             WHERE id = 'posted-1-tenant-a';
             UPDATE journal_entries SET status = 'POSTED', posted_at = '2026-01-02'
             WHERE id = 'posted-2-tenant-a';
             INSERT INTO statement_lines
             (id, tenant_id, financial_account_id, document_id, line_no, value_date, label, amount_xof, bank_ref, created_at)
             VALUES ('sl-2-tenant-a', 'tenant-a', 'fa-mm-tenant-a', 'doc-tenant-a', 2, '2026-01-03', 'paiement wave', -10000, NULL, 'now');",
        )
        .execute(&pool)
        .await?;
        let tokens = TestTokens {
            a: Uuid::new_v4().simple().to_string(),
            b: Uuid::new_v4().simple().to_string(),
            read_a: Uuid::new_v4().simple().to_string(),
            hash_key: Uuid::new_v4().to_string().into_bytes(),
        };
        let state = AppState::new(pool.clone(), tokens.hash_key.clone())?;
        state
            .bootstrap_tokens(vec![
                TenantCredential {
                    tenant_id: "tenant-a".to_owned(),
                    actor_id: "reviewer-a".to_owned(),
                    token: tokens.a.clone(),
                    scopes: vec![ApiScope::Admin],
                    country_code: None,
                },
                TenantCredential {
                    tenant_id: "tenant-a".to_owned(),
                    actor_id: "reader-a".to_owned(),
                    token: tokens.read_a.clone(),
                    scopes: vec![ApiScope::Read],
                    country_code: None,
                },
            ])
            .await?;
        Ok((router(state), pool, tokens, path))
    }

    async fn request(app: Router, token: &str, method: &str, uri: &str, body: &str) -> Response {
        app.oneshot(
            Request::builder()
                .method(method)
                .uri(uri)
                .header(header::AUTHORIZATION, ["Bearer ", token].concat())
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_owned()))
                .expect("test request is valid"),
        )
        .await
        .expect("router response")
    }

    #[tokio::test]
    async fn tenant_scope_and_approval_cycle_are_enforced() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        let list = request(app.clone(), &tokens.a, "GET", "/hitl", "").await;
        assert_eq!(list.status(), StatusCode::OK);
        let body = to_bytes(list.into_body(), usize::MAX).await?;
        let value: Value = serde_json::from_slice(&body)?;
        assert_eq!(value["tasks"].as_array().map(Vec::len), Some(1));
        assert_eq!(value["tasks"][0]["id"], "task-tenant-a");

        let cross_tenant = request(app.clone(), &tokens.a, "GET", "/hitl/task-tenant-b", "").await;
        assert_eq!(cross_tenant.status(), StatusCode::NOT_FOUND);
        let tenant_b_list = request(app.clone(), &tokens.b, "GET", "/hitl", "").await;
        let tenant_b_value: Value =
            serde_json::from_slice(&to_bytes(tenant_b_list.into_body(), usize::MAX).await?)?;
        assert_eq!(tenant_b_value["tasks"][0]["id"], "task-tenant-b");

        let approved = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/hitl/task-tenant-a/approve",
            r#"{"note":"verified"}"#,
        )
        .await;
        assert_eq!(approved.status(), StatusCode::OK);
        let status: String =
            sqlx::query_scalar("SELECT status FROM journal_entries WHERE id = 'entry-tenant-a'")
                .fetch_one(&pool)
                .await?;
        assert_eq!(status, "POSTED");
        let audit_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log WHERE tenant_id = 'tenant-a' AND action = 'APPROVE'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(audit_count, 1);
        Ok(())
    }

    /// #138 (2e revue) : tâche manuelle sans OCR = NONE
    /// approuvable, détail + approve + correct alignés.
    #[tokio::test]
    async fn manual_task_without_ocr_is_approvable() -> Result<()> {
        let (app, _pool, tokens) = test_app().await?;
        let (status, detail) = fetch_json(app.clone(), &tokens.a, "/hitl/task-tenant-a").await;
        assert_eq!(status, StatusCode::OK, "{detail}");
        assert_eq!(detail["extraction"], Value::Null);
        assert_eq!(detail["extraction_state"]["kind"], "NONE");
        assert_eq!(detail["extraction_state"]["approvable"], true);
        assert_eq!(detail["extraction_state"]["error"], Value::Null);
        let (status, approved) = fetch_json_req(
            app.clone(),
            &tokens.a,
            "POST",
            "/hitl/task-tenant-a/approve",
            r#"{"note":"manuel sans OCR"}"#,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{approved}");
        assert_eq!(approved["status"], "POSTED");
        let (status, corrected) = fetch_json_req(
            app,
            &tokens.b,
            "POST",
            "/hitl/task-tenant-b/correct",
            r#"{"note":"manuel sans OCR","lines":[{"account_code":"6317","debit":90,"credit":0,"line_role":"VAT_INPUT"},{"account_code":"55","debit":0,"credit":90,"line_role":"THIRD_PARTY"}]}"#,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{corrected}");
        assert_eq!(corrected["status"], "POSTED");
        Ok(())
    }

    #[tokio::test]
    async fn tenant_creation_seeds_journals_accounts_threshold_token_and_audits() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        let response = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants",
            r#"{
                "id": "tenant-c", "name": "Cabinet C", "country_code": "CI",
                "financial_accounts": [
                    {"id": "fa-bank-c", "kind": "BANK", "label": "SGBCI courant",
                     "ledger_account_code": "521", "journal_code": "BQ"},
                    {"id": "fa-mm-c", "kind": "MOBILE_MONEY", "label": "Wave entreprise",
                     "mm_operator": "WAVE", "ledger_account_code": "551", "journal_code": "MM"}
                ]
            }"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::CREATED);
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        assert_eq!(value["id"], "tenant-c");
        assert_eq!(value["country_code"], "CI");
        // Affectation par défaut à la création : pack CI courant.
        assert_eq!(value["country_pack_id"], "ci-2026-v2-1");
        assert_eq!(value["hitl_amount_threshold_xof"], "1000000");
        assert_eq!(
            value["journals"].as_array().map(Vec::len),
            Some(7),
            "all default journals are seeded"
        );
        for code in ["HA", "VE", "BQ", "CA", "OD", "AN", "MM"] {
            assert!(value["journals"]
                .as_array()
                .is_some_and(|journals| journals.iter().any(|journal| journal == code)));
        }
        assert_eq!(
            value["financial_accounts"].as_array().map(Vec::len),
            Some(2)
        );
        let token = value["token"].as_str().expect("first token returned once");
        assert!(token.starts_with("ohada_"));
        assert_eq!(value["token_scopes"], json!(["admin"]));

        let tenant: (String, i64) = sqlx::query_as(
            "SELECT country_code, hitl_amount_threshold_xof FROM tenants WHERE id = 'tenant-c'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(tenant, ("CI".to_owned(), 1_000_000));
        let journal_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM journal_codes WHERE tenant_id = 'tenant-c'")
                .fetch_one(&pool)
                .await?;
        assert_eq!(journal_count, 7);
        let journal_kinds: Vec<String> = sqlx::query_scalar(
            "SELECT kind FROM journal_codes WHERE tenant_id = 'tenant-c' ORDER BY code",
        )
        .fetch_all(&pool)
        .await?;
        assert_eq!(
            journal_kinds,
            [
                "OPENING",
                "BANK",
                "CASH",
                "PURCHASES",
                "MOBILE_MONEY",
                "MISC",
                "SALES"
            ]
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>()
        );
        let account_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM financial_accounts WHERE tenant_id = 'tenant-c'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(account_count, 2);
        let other_tenant_journals: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM journal_codes WHERE tenant_id = 'tenant-a'")
                .fetch_one(&pool)
                .await?;
        assert_eq!(other_tenant_journals, 7, "other tenants are untouched");
        let stored_hash: String =
            sqlx::query_scalar("SELECT token_hash FROM api_tokens WHERE tenant_id = 'tenant-c'")
                .fetch_one(&pool)
                .await?;
        assert_ne!(stored_hash, token, "only the token hash is stored");
        let audit: (String, String) = sqlx::query_as(
            "SELECT action, entity FROM audit_log \
             WHERE tenant_id = 'tenant-c' AND action = 'TENANT_CREATE'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(audit, ("TENANT_CREATE".to_owned(), "TENANT".to_owned()));

        // Le premier jeton authentifie le nouveau tenant.
        let list = request(app.clone(), token, "GET", "/hitl", "").await;
        assert_eq!(list.status(), StatusCode::OK);

        // Doublon refuse proprement, sans effet de bord.
        let duplicate = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants",
            r#"{"id": "tenant-c", "name": "Cabinet C", "country_code": "CI"}"#,
        )
        .await;
        assert_eq!(duplicate.status(), StatusCode::CONFLICT);
        let tenant_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM tenants WHERE id = 'tenant-c'")
                .fetch_one(&pool)
                .await?;
        assert_eq!(tenant_count, 1);

        // Pays invalide et seuil explicite a zero (desactive).
        let invalid_country = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants",
            r#"{"id": "tenant-d", "name": "Cabinet D", "country_code": "FR"}"#,
        )
        .await;
        assert_eq!(invalid_country.status(), StatusCode::BAD_REQUEST);
        let disabled = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants",
            r#"{"id": "tenant-d", "name": "Cabinet D", "country_code": "TG",
                "hitl_amount_threshold_xof": "0"}"#,
        )
        .await;
        assert_eq!(disabled.status(), StatusCode::CREATED);
        let disabled_value: Value =
            serde_json::from_slice(&to_bytes(disabled.into_body(), usize::MAX).await?)?;
        assert_eq!(disabled_value["hitl_amount_threshold_xof"], "0");
        Ok(())
    }

    /// Résolveur fixture isolé portant un vrai pack SN non publié
    /// (draft 1.0.0 ou reviewed 1.1.0, empreintes vérifiées).
    fn sn_pack_resolver(dir: &str) -> Result<core_accounting::country_pack::CountryPackResolver> {
        use core_accounting::country_pack::{
            CountryPackManifest, CountryPackResolver, ResolvedCountryPack, VatAccountMappingBook,
        };
        macro_rules! files {
            ($d:literal) => {
                (
                    include_str!(concat!("../../../country-packs/sn/", $d, "/manifest.yaml")),
                    include_str!(concat!("../../../country-packs/sn/", $d, "/tax_rules.yaml")),
                    include_str!(concat!(
                        "../../../country-packs/sn/",
                        $d,
                        "/hitl_policies.yaml"
                    )),
                    include_str!(concat!(
                        "../../../country-packs/sn/",
                        $d,
                        "/journal_codes.yaml"
                    )),
                    include_str!(concat!(
                        "../../../country-packs/sn/",
                        $d,
                        "/vat_account_mappings.yaml"
                    )),
                )
            };
        }
        let (manifest, tax, hitl, journal, mappings) = match dir {
            "sn-2026-v1" => files!("sn-2026-v1"),
            "sn-2026-v1-1" => files!("sn-2026-v1-1"),
            _ => unreachable!(),
        };
        let manifest = CountryPackManifest::from_yaml_with_file_contents(
            manifest,
            [
                (
                    format!("country-packs/sn/{dir}/tax_rules.yaml").as_str(),
                    tax.as_bytes(),
                ),
                (
                    format!("country-packs/sn/{dir}/hitl_policies.yaml").as_str(),
                    hitl.as_bytes(),
                ),
                (
                    format!("country-packs/sn/{dir}/journal_codes.yaml").as_str(),
                    journal.as_bytes(),
                ),
                (
                    format!("country-packs/sn/{dir}/vat_account_mappings.yaml").as_str(),
                    mappings.as_bytes(),
                ),
            ],
        )?;
        let pack = ResolvedCountryPack::with_vat_mapping_book(
            manifest,
            TaxRuleBook::from_yaml(tax)?,
            Some(VatAccountMappingBook::from_yaml(mappings)?),
        )?;
        Ok(CountryPackResolver::from_packs(vec![pack])?
            .with_explicit_assignment(CountryCode::Sn, dir)?)
    }

    fn sn_draft_resolver() -> Result<core_accounting::country_pack::CountryPackResolver> {
        sn_pack_resolver("sn-2026-v1")
    }

    /// #112 : SN refusé vrai parcours, cas séparés sur le résultat
    /// réel du résolveur : flag fermé pack publié embarqué, flag
    /// ouvert pack absent, draft ou reviewed (fixtures isolées).
    /// Aucune ligne pour l'ID SN demandé (pas de repli CI/TG),
    /// bootstrap refusé dans chaque cas. CI/TG créables.
    #[tokio::test]
    async fn sn_tenant_creation_refused_flag_off_absent_draft_and_reviewed() -> Result<()> {
        let (app, pool, tokens, state) = test_app_with_ingestion_state(None).await?;
        // 1) Flag fermé (défaut), pack 1.2.0 published embarqué.
        let refused = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants",
            r#"{"id": "tenant-sn", "name": "Cabinet SN fictif", "country_code": "SN",
                "accounting_regime": "SMT"}"#,
        )
        .await;
        assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
        let body = String::from_utf8(to_bytes(refused.into_body(), usize::MAX).await?.to_vec())?;
        assert!(body.contains("OHADA_SN_ENABLED"), "{body}");
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM tenants WHERE id = 'tenant-sn'")
            .fetch_one(&pool)
            .await?;
        assert_eq!(count, 0, "aucune ligne ID SN, aucun repli autre pays");
        drop(state);
        // 2) Flag ouvert, pack absent / draft / reviewed : fixtures
        // isolées, refus sur le résolveur réel et son statut.
        for (resolver, needle) in [
            (
                core_accounting::country_pack::CountryPackResolver::from_packs(Vec::new())?,
                "absent/not published",
            ),
            (
                sn_pack_resolver("sn-2026-v1")?,
                "not published (status Draft)",
            ),
            (
                sn_pack_resolver("sn-2026-v1-1")?,
                "not published (status Reviewed)",
            ),
        ] {
            let (_app, pool, tokens, state) =
                test_app_with_ingestion_and_cors_state(None, Vec::new(), Some(resolver)).await?;
            let state = state.with_sn_enabled(true);
            let refused = request(
                router(state.clone()),
                &tokens.a,
                "POST",
                "/tenants",
                r#"{"id": "tenant-sn", "name": "Cabinet SN fictif", "country_code": "SN",
                    "accounting_regime": "SMT"}"#,
            )
            .await;
            assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
            let body =
                String::from_utf8(to_bytes(refused.into_body(), usize::MAX).await?.to_vec())?;
            assert!(body.contains(needle), "{body}");
            let count: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM tenants WHERE id = 'tenant-sn'")
                    .fetch_one(&pool)
                    .await?;
            assert_eq!(count, 0, "zéro création, aucun repli CI/TG");
            // Bootstrap SN refusé par la même garde.
            let boot = state
                .bootstrap_tokens(vec![TenantCredential {
                    tenant_id: "tenant-sn-boot".to_owned(),
                    actor_id: "admin".to_owned(),
                    token: "token-sn-boot-fictif".to_owned(),
                    scopes: vec![ApiScope::Admin],
                    country_code: Some(CountryCode::Sn),
                }])
                .await;
            assert!(boot.is_err(), "bootstrap SN refusé : {needle}");
            let count: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM tenants WHERE id = 'tenant-sn-boot'")
                    .fetch_one(&pool)
                    .await?;
            assert_eq!(count, 0);
        }
        // Bootstrap flag fermé, pack publié embarqué : refusé aussi.
        let (_, boot_pool, _, boot_state) = test_app_with_ingestion_state(None).await?;
        let boot = boot_state
            .bootstrap_tokens(vec![TenantCredential {
                tenant_id: "tenant-sn-boot".to_owned(),
                actor_id: "admin".to_owned(),
                token: "token-sn-boot-fictif".to_owned(),
                scopes: vec![ApiScope::Admin],
                country_code: Some(CountryCode::Sn),
            }])
            .await;
        assert!(boot.is_err(), "bootstrap SN flag fermé refusé");
        let count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM tenants WHERE id = 'tenant-sn-boot'")
                .fetch_one(&boot_pool)
                .await?;
        assert_eq!(count, 0, "zéro création bootstrap flag fermé");
        // Pack demandé absent du résolveur refusé aussi pour TG.
        let absent = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants",
            r#"{"id": "tenant-x", "name": "X", "country_code": "TG",
                "country_pack_id": "tg-inexistant"}"#,
        )
        .await;
        assert_eq!(absent.status(), StatusCode::BAD_REQUEST);
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM tenants WHERE id = 'tenant-x'")
            .fetch_one(&pool)
            .await?;
        assert_eq!(count, 0);
        // TG créable, config affichée création + settings CI.
        let created = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants",
            r#"{"id": "tenant-tg2", "name": "Cabinet TG2", "country_code": "TG",
                "accounting_regime": "SMT"}"#,
        )
        .await;
        assert_eq!(created.status(), StatusCode::CREATED);
        let value: Value =
            serde_json::from_slice(&to_bytes(created.into_body(), usize::MAX).await?)?;
        assert_eq!(value["country_pack_id"], "tg-2026-v2-1");
        assert_eq!(value["accounting_regime"], "SMT");
        assert_eq!(value["expert_confirmation_status"], "CONFIRMED");
        // Tenant CI préexistant seedé ci-2026-v1 : aucun backfill,
        // settings garde le pack stocké malgré le courant 2.1.0.
        let settings = request(app, &tokens.a, "GET", "/tenants/tenant-a/settings", "").await;
        assert_eq!(settings.status(), StatusCode::OK);
        let settings: Value =
            serde_json::from_slice(&to_bytes(settings.into_body(), usize::MAX).await?)?;
        assert_eq!(settings["country_code"], "CI");
        assert_eq!(settings["country_pack_id"], "ci-2026-v1");
        assert_eq!(settings["accounting_regime"], "NORMAL");
        assert_eq!(settings["expert_confirmation_status"], "PENDING");
        Ok(())
    }

    /// #112 : vrai résolveur embarqué sans injection, flag ouvert :
    /// POST /tenants fictif crée SN affecté sn-2026-v1-2, ID en
    /// base et API, état expert inchangé par la publication, puis
    /// premier dossier = achat SN fictif uploadé via /documents
    /// (OCR/imputation simulés, extraction v2), triplet exact
    /// 1.2.0 dans l'extraction et le normalisé, une seule tâche
    /// HITL, zéro POSTED à confiance maximale, seuil par défaut
    /// non forcé.
    #[tokio::test]
    async fn sn_tenant_creation_flag_on_published_pack_first_dossier_triplet() -> Result<()> {
        let mut payload = v2_fixture("invoice");
        payload["country_code_detected"] = json!("SN");
        payload["document"]["number"] = json!("FACT-FICTIVE-SN-V2-001");
        payload["document"]["invoice_reference"] = json!("FACT-FICTIVE-SN-V2-001");
        payload["document"]["issue_date"] = json!("2026-06-15");
        payload["document"]["due_date"] = json!("2026-07-15");
        payload["document"]["confidence_bp"] = json!(10000);
        payload["lines"][0]["description"] = json!("Marchandises fictives SN");
        payload["lines"][0]["confidence_bp"] = json!(10000);
        payload["quality"]["overall_confidence_bp"] = json!(10000);
        for field in payload["quality"]["field_confidence"]
            .as_array_mut()
            .unwrap()
        {
            field["confidence_bp"] = json!(10000);
        }
        let storage_dir = test_storage_dir();
        let mut ingestion = invoice_ingestion(storage_dir.clone());
        ingestion.gemini = Arc::new(MockGemini {
            response: payload.to_string(),
        });
        ingestion.entry_stage = Arc::new(suggestion_stage_with_choice(
            "SN",
            r#"{"schema_version":1,"verified":true,"verification_note":"fixture only","accounts":[
                {"code":"604","label":"Achats fictifs","class":6,"normal_balance":"DEBIT","system":"NORMAL","is_postable":true,"source":{"page":"1"}}
                ]}"#,
            "604",
            Some("604"),
            10_000,
        )?);
        // Vrai résolveur embarqué : aucun pack injecté, ni dans
        // l'ingestion, ni dans l'imputation, ni dans l'app.
        let ingestion = ingestion.with_extraction_version(crate::ingestion::ExtractionVersion::V2);
        let (_app, pool, tokens, state) = test_app_with_ingestion_state(Some(ingestion)).await?;
        let app = router(state.with_sn_enabled(true));
        let created = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants",
            r#"{"id": "tenant-sn", "name": "Cabinet SN fictif", "country_code": "SN",
                "accounting_regime": "SMT"}"#,
        )
        .await;
        assert_eq!(created.status(), StatusCode::CREATED);
        let value: Value =
            serde_json::from_slice(&to_bytes(created.into_body(), usize::MAX).await?)?;
        assert_eq!(value["id"], "tenant-sn");
        assert_eq!(value["country_code"], "SN");
        assert_eq!(value["country_pack_id"], "sn-2026-v1-2");
        assert_eq!(value["accounting_regime"], "SMT");
        assert_eq!(value["expert_confirmation_status"], "PENDING");
        let sn_token = value["token"].as_str().expect("token SN").to_owned();
        let row: (String, String, String) = sqlx::query_as(
            "SELECT country_code, country_pack_id, expert_confirmation_status \
             FROM tenants WHERE id = 'tenant-sn'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(
            row,
            (
                "SN".to_owned(),
                "sn-2026-v1-2".to_owned(),
                "PENDING".to_owned()
            )
        );
        // Premier dossier SN : upload achat fictif, confiance max,
        // seuil HITL par défaut (1 000 000) non forcé, TTC 118 000
        // en dessous : l'achat IA reste en HITL (ADR 001).
        let (status, value) = upload(
            app.clone(),
            &sn_token,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 facture achat fictive SN v2".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "réponse : {value}");
        let document = &value["document"];
        assert_eq!(document["status"], "PENDING_HITL", "document : {document}");
        let proposal = &document["entry_proposal"];
        assert_eq!(proposal["status"], "PROPOSED", "proposition : {proposal}");
        assert_eq!(proposal["lines"][0]["account_code"], "604");
        assert_eq!(proposal["lines"][1]["account_code"], "4452");
        assert_eq!(proposal["lines"][2]["account_code"], "401");
        assert_eq!(proposal["total_debit_xof"], "118000");
        assert_eq!(proposal["total_credit_xof"], "118000");
        let document_id = document["id"].as_str().expect("doc").to_owned();
        // Triplet exact 1.2.0 : extraction persistée + normalisé.
        let row: (String, String, String, String, String) = sqlx::query_as(
            "SELECT e.schema_version, e.pack_id, e.pack_version, e.content_hash, \
                    n.normalized_json \
             FROM extractions e JOIN extraction_normalized_v2 n \
               ON n.tenant_id = e.tenant_id AND n.extraction_id = e.id \
             WHERE e.tenant_id = 'tenant-sn' AND e.document_id = $1",
        )
        .bind(&document_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(row.0, "2");
        assert_eq!(row.1, "sn-2026-v1-2");
        assert_eq!(row.2, "1.2.0");
        assert_eq!(
            row.3,
            "sha256:a695b62bcb765647f836f1b1120238b25435ad42cc4c7cfcfeb55cf836a35f07"
        );
        let normalized: Value = serde_json::from_str(&row.4)?;
        assert_eq!(normalized["pack_provenance"]["pack_id"], "sn-2026-v1-2");
        assert_eq!(normalized["pack_provenance"]["pack_version"], "1.2.0");
        assert_eq!(
            normalized["pack_provenance"]["content_hash"],
            "sha256:a695b62bcb765647f836f1b1120238b25435ad42cc4c7cfcfeb55cf836a35f07"
        );
        // Une seule tâche HITL, zéro POSTED avant décision humaine.
        let counts: (i64, i64) = sqlx::query_as(
            "SELECT (SELECT COUNT(*) FROM hitl_tasks \
                     WHERE tenant_id = 'tenant-sn' AND document_id = $1), \
                    (SELECT COUNT(*) FROM journal_entries \
                     WHERE tenant_id = 'tenant-sn' AND document_id = $1 \
                       AND status = 'POSTED')",
        )
        .bind(&document_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(counts, (1, 0), "une HITL, zéro auto-POSTED");
        std::fs::remove_dir_all(storage_dir)?;
        Ok(())
    }

    /// #112 : tenant SN fictif monté en fixture isolée uniquement
    /// (insertion directe, jamais POST /tenants), dossier fictif,
    /// vrai traitement comptable par la route de soumission :
    /// tâche HITL persistée motif UNVERIFIED_TAX_RULE, aucune
    /// écriture POSTED, aucune automatisation même à confiance max.
    #[tokio::test]
    async fn sn_isolated_fixture_tenant_unverified_rules_persist_hitl_no_posted() -> Result<()> {
        let (app, pool, tokens) = test_app_with_pack_resolver(sn_draft_resolver()?).await?;
        sqlx::raw_sql(
            "INSERT INTO tenants (id, name, country_code, created_at, country_pack_id,
                 accounting_regime, country_pack_effective_from, expert_confirmation_status)
             VALUES ('tenant-sn', 'Cabinet SN fictif', 'SN', 'now', 'sn-2026-v1',
                 'SMT', '2026-01-01', 'PENDING');
             INSERT INTO journal_codes (tenant_id, code, label, kind, is_active)
             VALUES ('tenant-sn', 'VE', 'Ventes', 'SALES', 1),
                    ('tenant-sn', 'HA', 'Achats', 'PURCHASES', 1);
             INSERT INTO source_documents (id, tenant_id, channel, storage_uri, sha256)
             VALUES ('doc-sn-fictif', 'tenant-sn', 'UPLOAD', 'fixture://sn', 'fixture');",
        )
        .execute(&pool)
        .await?;
        sqlx::query(
            "INSERT INTO api_tokens (id, tenant_id, actor, token_hash, scopes, created_at)
             VALUES ('token-sn', 'tenant-sn', 'admin', $1, 'admin', 'now')",
        )
        .bind(hash_token(&tokens.hash_key, "token-sn-fictif")?)
        .execute(&pool)
        .await?;
        let body = r#"{"journal_code":"VE","entry_date":"2026-06-15",
            "description":"Vente fictive SN","document_id":"doc-sn-fictif",
            "confidence_bp":10000,
            "lines":[{"account_code":"411","side":"DEBIT","amount_xof":"118000","line_role":"THIRD_PARTY"},
                     {"account_code":"4431","side":"CREDIT","amount_xof":"18000","line_role":"VAT_OUTPUT","tax_rule_id":"SN_VAT_STANDARD"},
                     {"account_code":"701","side":"CREDIT","amount_xof":"100000","line_role":"OTHER"}]}"#;
        let (status, value) = fetch_json_req(
            app.clone(),
            "token-sn-fictif",
            "POST",
            "/tenants/tenant-sn/journal-entries",
            body,
        )
        .await?;
        assert_eq!(status, StatusCode::CREATED, "{value}");
        assert_eq!(value["status"], "PENDING_HITL", "{value}");
        let task_id = value["hitl_task_id"]
            .as_str()
            .expect("hitl_task_id")
            .to_owned();
        // Tâche persistée ouverte + motif lu en base et au détail.
        let task: (String, String) = sqlx::query_as(
            "SELECT status, entry_id FROM hitl_tasks WHERE id = $1 AND tenant_id = 'tenant-sn'",
        )
        .bind(&task_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(task.0, "OPEN");
        let reason_codes: Vec<String> = sqlx::query_scalar(
            "SELECT reason_code FROM hitl_reasons WHERE task_id = $1 ORDER BY policy_id",
        )
        .bind(&task_id)
        .fetch_all(&pool)
        .await?;
        assert!(
            reason_codes
                .iter()
                .all(|code| code == "UNVERIFIED_TAX_RULE")
                && !reason_codes.is_empty(),
            "{reason_codes:?}"
        );
        let (status, detail) = fetch_json_req(
            app,
            "token-sn-fictif",
            "GET",
            &format!("/hitl/{task_id}"),
            "",
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(detail["entry"]["status"], "PENDING_HITL");
        assert!(detail["reasons"].as_array().is_some_and(|reasons| reasons
            .iter()
            .any(|reason| reason["reason_code"] == "UNVERIFIED_TAX_RULE")));
        // Aucune automatisation : zéro POSTED pour le tenant SN,
        // écriture en attente équilibrée persistée.
        let posted: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM journal_entries
             WHERE tenant_id = 'tenant-sn' AND status = 'POSTED'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(posted, 0);
        let totals: (i64, i64) = sqlx::query_as(
            "SELECT CAST(COALESCE(SUM(debit), 0) AS BIGINT),
                    CAST(COALESCE(SUM(credit), 0) AS BIGINT)
             FROM journal_lines WHERE tenant_id = 'tenant-sn' AND entry_id = $1",
        )
        .bind(&task.1)
        .fetch_one(&pool)
        .await?;
        assert_eq!(totals, (118_000, 118_000));
        Ok(())
    }

    /// #112 : vraie migration 0021 sur schéma pré-0021 (tenants
    /// CI/TG sans colonnes config) : lignes tenants, écritures,
    /// lignes comptables et provenance pack comparées avant/après,
    /// pas seulement un compteur dans un schéma déjà migré.
    #[tokio::test]
    #[allow(clippy::type_complexity)]
    async fn migration_0021_preserves_history_lines_and_provenance() -> Result<()> {
        sqlx::any::install_default_drivers();
        let pool = AnyPoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await?;
        sqlx::raw_sql(
            "CREATE TABLE tenants (
                 id TEXT PRIMARY KEY, name TEXT NOT NULL,
                 country_code TEXT NOT NULL CHECK (country_code IN ('CI', 'TG')),
                 currency TEXT NOT NULL DEFAULT 'XOF',
                 hitl_amount_threshold_xof BIGINT NOT NULL DEFAULT 1000000,
                 hitl_confidence_threshold_bp INTEGER NOT NULL DEFAULT 8500,
                 created_at TEXT NOT NULL,
                 reconciliation_date_window_days INTEGER NOT NULL DEFAULT 3);
             INSERT INTO tenants VALUES
                 ('tenant-a', 'Cabinet A', 'CI', 'XOF', 500000, 9000, '2026-01-02', 5),
                 ('tenant-b', 'Cabinet B', 'TG', 'XOF', 0, 8500, '2026-01-03', 3);
             CREATE TABLE journal_entries (
                 id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL, status TEXT NOT NULL,
                 entry_date TEXT NOT NULL, description TEXT NOT NULL);
             INSERT INTO journal_entries VALUES
                 ('entry-a', 'tenant-a', 'POSTED', '2026-02-01', 'Vente CI historique'),
                 ('entry-b', 'tenant-b', 'POSTED', '2026-02-02', 'Achat TG historique');
             CREATE TABLE journal_lines (
                 id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL, entry_id TEXT NOT NULL,
                 line_no INTEGER NOT NULL, account_code TEXT NOT NULL,
                 debit INTEGER NOT NULL, credit INTEGER NOT NULL);
             INSERT INTO journal_lines VALUES
                 ('l1', 'tenant-a', 'entry-a', 1, '411', 118000, 0),
                 ('l2', 'tenant-a', 'entry-a', 2, '4431', 0, 18000),
                 ('l3', 'tenant-a', 'entry-a', 3, '701', 0, 100000),
                 ('l4', 'tenant-b', 'entry-b', 1, '604', 100000, 0),
                 ('l5', 'tenant-b', 'entry-b', 2, '4452', 18000, 0),
                 ('l6', 'tenant-b', 'entry-b', 3, '401', 0, 118000);
             CREATE TABLE extractions (
                 id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL, payload_json TEXT NOT NULL,
                 pack_id TEXT, pack_version TEXT, content_hash TEXT);
             INSERT INTO extractions VALUES
                 ('ext-a', 'tenant-a', '{}', NULL, NULL, NULL),
                 ('ext-b', 'tenant-b', '{}', 'tg-2026-v2', '2.0.0', 'hash-tg-v2');
             CREATE TABLE proposal_hitl_entries (
                 id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL,
                 pack_id TEXT, pack_version TEXT, content_hash TEXT);
             INSERT INTO proposal_hitl_entries VALUES
                 ('prop-b', 'tenant-b', 'tg-2026-v2', '2.0.0', 'hash-tg-v2');",
        )
        .execute(&pool)
        .await?;
        let snapshot = |pool: AnyPool| async move {
            let tenants: Vec<(String, String, String, i64, i64, String, i64)> = sqlx::query_as(
                "SELECT id, name, country_code, hitl_amount_threshold_xof,
                        hitl_confidence_threshold_bp, created_at,
                        reconciliation_date_window_days
                 FROM tenants ORDER BY id",
            )
            .fetch_all(&pool)
            .await?;
            let entries: Vec<(String, String, String, String, String)> = sqlx::query_as(
                "SELECT id, tenant_id, status, entry_date, description
                 FROM journal_entries ORDER BY id",
            )
            .fetch_all(&pool)
            .await?;
            let lines: Vec<(String, String, String, i64, String, i64, i64)> = sqlx::query_as(
                "SELECT id, tenant_id, entry_id, line_no, account_code, debit, credit
                 FROM journal_lines ORDER BY id",
            )
            .fetch_all(&pool)
            .await?;
            let extractions: Vec<(
                String,
                String,
                Option<String>,
                Option<String>,
                Option<String>,
            )> = sqlx::query_as(
                "SELECT id, tenant_id, pack_id, pack_version, content_hash
                 FROM extractions ORDER BY id",
            )
            .fetch_all(&pool)
            .await?;
            let proposals: Vec<(
                String,
                String,
                Option<String>,
                Option<String>,
                Option<String>,
            )> = sqlx::query_as(
                "SELECT id, tenant_id, pack_id, pack_version, content_hash
                 FROM proposal_hitl_entries ORDER BY id",
            )
            .fetch_all(&pool)
            .await?;
            Ok::<_, anyhow::Error>((tenants, entries, lines, extractions, proposals))
        };
        let before = snapshot(pool.clone()).await?;
        sqlx::raw_sql(include_str!(
            "../../../migrations/sqlite/0021_senegal_draft_tenant_config.sql"
        ))
        .execute(&pool)
        .await?;
        let after = snapshot(pool.clone()).await?;
        assert_eq!(before, after, "historique lignes/provenance inchangé");
        // Config backfillée par la migration 0021 figée (affectation
        // d'alors, ci-2026-v1) : historique, pas le courant 2.1.0,
        // aucun backfill des tenants existants.
        let config: Vec<(String, Option<String>, String, Option<String>, String)> = sqlx::query_as(
            "SELECT id, country_pack_id, accounting_regime,
                        country_pack_effective_from, expert_confirmation_status
                 FROM tenants ORDER BY id",
        )
        .fetch_all(&pool)
        .await?;
        assert_eq!(
            config,
            vec![
                (
                    "tenant-a".to_owned(),
                    Some("ci-2026-v1".to_owned()),
                    "NORMAL".to_owned(),
                    Some("2026-01-01".to_owned()),
                    "PENDING".to_owned()
                ),
                (
                    "tenant-b".to_owned(),
                    Some("tg-2026-v2-1".to_owned()),
                    "NORMAL".to_owned(),
                    Some("2026-01-01".to_owned()),
                    "CONFIRMED".to_owned()
                ),
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn correction_posts_and_records_audit() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        let response = request(
            app,
            &tokens.a,
            "POST",
            "/hitl/task-tenant-a/correct",
            r#"{"note":"corrected tax coding","lines":[
                {"account_code":"6317","debit":90,"credit":0,"line_role":"VAT_INPUT"},
                {"account_code":"55","debit":0,"credit":90,"line_role":"THIRD_PARTY"}
            ]}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let rows: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM journal_lines WHERE entry_id = 'entry-tenant-a' AND debit = 90",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(rows, 1);
        let action: String = sqlx::query_scalar(
            "SELECT action FROM audit_log WHERE tenant_id = 'tenant-a' AND action = 'CORRECT'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(action, "CORRECT");
        Ok(())
    }

    #[tokio::test]
    async fn task_detail_returns_extraction_imputation_and_reasons() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        sqlx::query("INSERT INTO extractions (id, tenant_id, payload_json) VALUES ($1, $2, $3)")
            .bind("extraction-a")
            .bind("tenant-a")
            .bind(r#"{"supplier":"Example Ltd"}"#)
            .execute(&pool)
            .await?;
        sqlx::query(
            "UPDATE journal_entries SET extraction_id = $1 WHERE id = $2 AND tenant_id = $3",
        )
        .bind("extraction-a")
        .bind("entry-tenant-a")
        .bind("tenant-a")
        .execute(&pool)
        .await?;
        sqlx::query(
            "INSERT INTO imputation_runs
             (id, tenant_id, entry_id, line_ref, candidates_json, selected_code, confidence_bp,
              model, prompt_version, output_json, created_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
        )
        .bind("run-a")
        .bind("tenant-a")
        .bind("entry-tenant-a")
        .bind("line-1")
        .bind(r#"[{"code":"6317"}]"#)
        .bind("6317")
        .bind(9200i64)
        .bind("Jev")
        .bind("v1")
        .bind(r#"{"rationale":"bank fees"}"#)
        .bind("now")
        .execute(&pool)
        .await?;

        let response = request(app, &tokens.a, "GET", "/hitl/task-tenant-a", "").await;
        assert_eq!(response.status(), StatusCode::OK);
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        assert_eq!(value["extraction"]["supplier"], "Example Ltd");
        assert_eq!(value["imputation"][0]["decision"]["rationale"], "bank fees");
        assert_eq!(value["reasons"][0]["reason_code"], "LOW_CONFIDENCE");
        Ok(())
    }

    #[tokio::test]
    async fn rejection_changes_entry_and_audits_action() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        let response = request(
            app,
            &tokens.a,
            "POST",
            "/hitl/task-tenant-a/reject",
            r#"{"note":"supporting document missing"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let entry_status: String =
            sqlx::query_scalar("SELECT status FROM journal_entries WHERE id = 'entry-tenant-a'")
                .fetch_one(&pool)
                .await?;
        assert_eq!(entry_status, "REJECTED");
        let audit_action: String = sqlx::query_scalar(
            "SELECT action FROM audit_log WHERE tenant_id = 'tenant-a' AND action = 'REJECT'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(audit_action, "REJECT");
        Ok(())
    }

    #[tokio::test]
    async fn task_audit_returns_approval_entry_with_actor_and_time() -> Result<()> {
        let (app, _pool, tokens) = test_app().await?;
        let approved = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/hitl/task-tenant-a/approve",
            r#"{"note":"verified"}"#,
        )
        .await;
        assert_eq!(approved.status(), StatusCode::OK);

        // Lecture avec le scope read seul : l'entree enregistree est lisible.
        let response = request(app, &tokens.read_a, "GET", "/hitl/task-tenant-a/audit", "").await;
        assert_eq!(response.status(), StatusCode::OK);
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        assert_eq!(value["task_id"], "task-tenant-a");
        let entries = value["entries"].as_array().expect("entries is an array");
        assert_eq!(entries.len(), 1);
        let entry = &entries[0];
        assert_eq!(entry["action"], "APPROVE");
        assert_eq!(entry["actor"], "reviewer-a");
        assert_eq!(entry["entity"], "HITL_TASK");
        assert_eq!(entry["entity_id"], "task-tenant-a");
        assert!(!entry["id"].as_str().unwrap_or_default().is_empty());
        assert!(!entry["at"].as_str().unwrap_or_default().is_empty());
        assert_eq!(entry["detail"]["entry_id"], "entry-tenant-a");
        assert_eq!(entry["detail"]["note"], "verified");
        Ok(())
    }

    #[tokio::test]
    async fn task_audit_returns_correction_entry() -> Result<()> {
        let (app, _pool, tokens) = test_app().await?;
        let response = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/hitl/task-tenant-a/correct",
            r#"{"note":"corrected tax coding","lines":[
                {"account_code":"6317","debit":90,"credit":0,"line_role":"VAT_INPUT"},
                {"account_code":"55","debit":0,"credit":90,"line_role":"THIRD_PARTY"}
            ]}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);

        let response = request(app, &tokens.read_a, "GET", "/hitl/task-tenant-a/audit", "").await;
        assert_eq!(response.status(), StatusCode::OK);
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        let entries = value["entries"].as_array().expect("entries is an array");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["action"], "CORRECT");
        assert_eq!(entries[0]["actor"], "reviewer-a");
        assert_eq!(entries[0]["detail"]["note"], "corrected tax coding");
        Ok(())
    }

    #[tokio::test]
    async fn task_audit_returns_rejection_entry() -> Result<()> {
        let (app, _pool, tokens) = test_app().await?;
        let response = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/hitl/task-tenant-a/reject",
            r#"{"note":"supporting document missing"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);

        let response = request(app, &tokens.read_a, "GET", "/hitl/task-tenant-a/audit", "").await;
        assert_eq!(response.status(), StatusCode::OK);
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        let entries = value["entries"].as_array().expect("entries is an array");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["action"], "REJECT");
        assert_eq!(entries[0]["actor"], "reviewer-a");
        assert_eq!(entries[0]["detail"]["entry_id"], "entry-tenant-a");
        Ok(())
    }

    #[tokio::test]
    async fn task_audit_is_tenant_isolated_and_empty_before_resolution() -> Result<()> {
        let (app, _pool, tokens) = test_app().await?;
        // Aucune resolution : liste vide, pas d'erreur.
        let response = request(
            app.clone(),
            &tokens.read_a,
            "GET",
            "/hitl/task-tenant-a/audit",
            "",
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        assert_eq!(
            value["entries"].as_array().map(Vec::len),
            Some(0),
            "no audit entry before resolution"
        );

        // Isolation inter-tenants : 404 des deux cotes, comme task_detail.
        let cross = request(
            app.clone(),
            &tokens.a,
            "GET",
            "/hitl/task-tenant-b/audit",
            "",
        )
        .await;
        assert_eq!(cross.status(), StatusCode::NOT_FOUND);
        let cross = request(
            app.clone(),
            &tokens.b,
            "GET",
            "/hitl/task-tenant-a/audit",
            "",
        )
        .await;
        assert_eq!(cross.status(), StatusCode::NOT_FOUND);
        let unknown = request(
            app.clone(),
            &tokens.a,
            "GET",
            "/hitl/no-such-task/audit",
            "",
        )
        .await;
        assert_eq!(unknown.status(), StatusCode::NOT_FOUND);

        // Sans jeton : 401.
        let anonymous = request(app, "", "GET", "/hitl/task-tenant-a/audit", "").await;
        assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);
        Ok(())
    }

    #[tokio::test]
    async fn task_audit_includes_posted_correction_reversal_entry() -> Result<()> {
        let (app, _pool, tokens) = test_app().await?;
        let approved = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/hitl/task-tenant-a/approve",
            r#"{}"#,
        )
        .await;
        assert_eq!(approved.status(), StatusCode::OK);
        let corrected = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/hitl/task-tenant-a/correct",
            r#"{"lines":[
                {"account_code":"6317","debit":90,"credit":0},
                {"account_code":"55","debit":0,"credit":90}
            ]}"#,
        )
        .await;
        assert_eq!(corrected.status(), StatusCode::OK);

        let response = request(app, &tokens.read_a, "GET", "/hitl/task-tenant-a/audit", "").await;
        assert_eq!(response.status(), StatusCode::OK);
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        let entries = value["entries"].as_array().expect("entries is an array");
        assert_eq!(entries.len(), 2);
        let mut actions: Vec<&str> = entries
            .iter()
            .map(|entry| entry["action"].as_str().expect("action is a string"))
            .collect();
        actions.sort_unstable();
        assert_eq!(actions, ["APPROVE", "CORRECT_POSTED_VIA_REVERSAL"]);
        let reversal = entries
            .iter()
            .find(|entry| entry["action"] == "CORRECT_POSTED_VIA_REVERSAL")
            .expect("reversal audit entry");
        assert_eq!(reversal["entity"], "JOURNAL_ENTRY");
        assert_eq!(reversal["detail"]["task_id"], "task-tenant-a");
        assert!(reversal["detail"]["reversal_entry_id"]
            .as_str()
            .is_some_and(|value| !value.is_empty()));
        Ok(())
    }

    #[tokio::test]
    async fn posted_correction_creates_a_reversal_without_editing_original() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        let approved = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/hitl/task-tenant-a/approve",
            r#"{}"#,
        )
        .await;
        assert_eq!(approved.status(), StatusCode::OK);

        let response = request(
            app,
            &tokens.a,
            "POST",
            "/hitl/task-tenant-a/correct",
            r#"{"lines":[
                {"account_code":"6317","debit":90,"credit":0},
                {"account_code":"55","debit":0,"credit":90}
            ]}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let original: i64 = sqlx::query_scalar(
            "SELECT debit FROM journal_lines WHERE entry_id = 'entry-tenant-a' AND line_no = 1",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(original, 100);
        let reversal_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM journal_entries WHERE reverses_entry_id = 'entry-tenant-a' AND status = 'POSTED'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(reversal_count, 1);
        let audit_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log WHERE action = 'CORRECT_POSTED_VIA_REVERSAL'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(audit_count, 1);
        Ok(())
    }

    #[tokio::test]
    async fn reverse_posted_entry_creates_linked_posted_reversal_and_audits() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        let approved = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/hitl/task-tenant-a/approve",
            r#"{}"#,
        )
        .await;
        assert_eq!(approved.status(), StatusCode::OK);

        let response = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/entries/entry-tenant-a/reverse",
            "",
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        assert_eq!(value["entry_id"], "entry-tenant-a");
        assert_eq!(value["status"], "POSTED");
        assert_eq!(value["total_xof"], "100");
        assert_eq!(value["entry_date"], ingestion::today_iso());
        let reversal_id = value["reversal_entry_id"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("reversal response omitted reversal_entry_id"))?
            .to_owned();
        assert_ne!(reversal_id, "entry-tenant-a");

        // L'originale est inchangee.
        let original_debit: i64 = sqlx::query_scalar(
            "SELECT debit FROM journal_lines WHERE entry_id = 'entry-tenant-a' AND line_no = 1",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(original_debit, 100);

        // L'extourne est POSTED, liee, libellee EXT-, lignes exactement inversees.
        let (status, reverses, description): (String, Option<String>, String) = sqlx::query_as(
            "SELECT status, reverses_entry_id, description FROM journal_entries WHERE id = $1",
        )
        .bind(&reversal_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(status, "POSTED");
        assert_eq!(reverses.as_deref(), Some("entry-tenant-a"));
        assert!(description.starts_with("EXT- "), "{description}");
        let (debit, credit): (i64, i64) = sqlx::query_as(
            "SELECT debit, credit FROM journal_lines WHERE entry_id = $1 AND line_no = 1",
        )
        .bind(&reversal_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!((debit, credit), (0, 100));
        let (debit, credit): (i64, i64) = sqlx::query_as(
            "SELECT debit, credit FROM journal_lines WHERE entry_id = $1 AND line_no = 2",
        )
        .bind(&reversal_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!((debit, credit), (100, 0));

        let audit_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log WHERE action = 'REVERSE' AND entity_id = 'entry-tenant-a'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(audit_count, 1);

        // Une seule extourne par ecriture, et jamais d'extourne d'extourne.
        let again = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/entries/entry-tenant-a/reverse",
            "",
        )
        .await;
        assert_eq!(again.status(), StatusCode::CONFLICT);
        let reversal_of_reversal = request(
            app,
            &tokens.a,
            "POST",
            &format!("/entries/{reversal_id}/reverse"),
            "",
        )
        .await;
        assert_eq!(reversal_of_reversal.status(), StatusCode::CONFLICT);
        Ok(())
    }

    #[tokio::test]
    async fn reverse_entry_rejects_pending_cross_tenant_read_only_and_unknown() -> Result<()> {
        let (app, _pool, tokens) = test_app().await?;
        // Ecriture PENDING_HITL : pas d'extourne possible.
        let pending = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/entries/entry-tenant-a/reverse",
            "",
        )
        .await;
        assert_eq!(pending.status(), StatusCode::CONFLICT);
        // Autre tenant : existence non revelee.
        let cross_tenant = request(
            app.clone(),
            &tokens.b,
            "POST",
            "/entries/entry-tenant-a/reverse",
            "",
        )
        .await;
        assert_eq!(cross_tenant.status(), StatusCode::NOT_FOUND);
        let unknown = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/entries/no-such-entry/reverse",
            "",
        )
        .await;
        assert_eq!(unknown.status(), StatusCode::NOT_FOUND);
        // Scope read seul : refuse avant toute lecture.
        let read_only = request(
            app,
            &tokens.read_a,
            "POST",
            "/entries/entry-tenant-a/reverse",
            "",
        )
        .await;
        assert_eq!(read_only.status(), StatusCode::FORBIDDEN);
        Ok(())
    }

    #[tokio::test]
    async fn internal_notification_and_count_hook_are_available() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        let state = AppState::new(pool, tokens.hash_key.clone())?;
        let mut receiver = state.subscribe_pending_hitl();
        state.notify_pending_hitl("tenant-a", "task-tenant-a");
        assert_eq!(receiver.recv().await?.task_id, "task-tenant-a");

        let count = request(app, &tokens.a, "GET", "/hitl/count", "").await;
        let value: Value = serde_json::from_slice(&to_bytes(count.into_body(), usize::MAX).await?)?;
        assert_eq!(value["count"], 1);
        Ok(())
    }

    /// #153, vrai chemin upload : proposition CI AIRSI réduit
    /// reconnue, PENDING_HITL, résumé de file lu dans les données
    /// persistées (TTC validé 141600 en chaîne, validation humaine
    /// normale comme motif principal, note experte AIRSI unique
    /// malgré des motifs dupliqués en base, une seule ligne).
    /// Compteurs de toute la file, filtre status, scope read.
    #[tokio::test]
    async fn hitl_queue_summary_open_airsi_validated_ttc_and_unique_expert_note() -> Result<()> {
        let storage_dir = test_storage_dir();
        let mut ingestion = invoice_ingestion(storage_dir.clone());
        ingestion.gemini = Arc::new(MockGemini {
            response: r#"{"schema_version":"1","document_type":"PURCHASE_INVOICE","currency":"XOF",
              "supplier":{"name":"Fournisseur AIRSI fictif","tax_id":null,"tax_id_kind":"ABSENT","confidence_bp":10000},
              "document":{"number":"F-CI-153","issue_date":"2026-06-15","confidence_bp":10000},
              "lines":[{"line_ref":"L1","description":"Marchandises fictives","amount_ht":120000,"vat_rate_printed_pct":18,
                "vat_amount":21600,"airsi_rate_printed_pct":2,"amount_ttc":141600,"confidence_bp":10000}],
              "totals":{"total_ht":120000,"total_vat":21600,"total_ttc":141600,"arithmetic_consistent":true},
              "e_invoice":{"kind":"NONE","qr_code_present":false,"evidence":""},
              "tg_tax_attestation":{"status":"NOT_APPLICABLE"},
              "mobile_money":{"is_mobile_money":false},
              "quality":{"overall_confidence_bp":10000,"flags":[]}}"#
                .to_owned(),
        });
        ingestion.entry_stage = Arc::new(suggestion_stage_with_choice(
            "CI",
            r#"{"schema_version":1,"verified":true,"verification_note":"fixture only","accounts":[
                {"code":"604","label":"Achats fictifs","class":6,"normal_balance":"DEBIT","system":"NORMAL","is_postable":true,"source":{"page":"1"}}
                ]}"#,
            "604",
            Some("604"),
            10_000,
        )?);
        let (app, pool, tokens) = test_app_with_ingestion(Some(ingestion)).await?;
        let (status, value) = upload(
            app.clone(),
            &tokens.a,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 facture fictive CI AIRSI 153".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "réponse : {value}");
        let document = &value["document"];
        assert_eq!(document["status"], "PENDING_HITL", "document : {document}");
        let document_id = document["id"].as_str().expect("doc").to_owned();
        let task_id = document["hitl_task_id"].as_str().expect("task").to_owned();
        // Doublons de motifs en base : même validation humaine et
        // même note AIRSI persistées deux fois.
        sqlx::query(
            "INSERT INTO hitl_reasons \
             (id, tenant_id, task_id, reason_code, severity, policy_id, detail_json) \
             SELECT 'dup-153-' || reason_code, tenant_id, task_id, reason_code, \
                    severity, policy_id, detail_json \
             FROM hitl_reasons WHERE tenant_id = 'tenant-a' AND task_id = $1",
        )
        .bind(&task_id)
        .execute(&pool)
        .await?;
        let posted: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM journal_entries \
             WHERE tenant_id = 'tenant-a' AND document_id = $1 AND status = 'POSTED'",
        )
        .bind(&document_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(posted, 0, "zéro POSTED avant décision humaine");

        // Scope read, filtre OPEN avant pagination.
        let (status, list) = fetch_json(app.clone(), &tokens.read_a, "/hitl?status=OPEN").await;
        assert_eq!(status, StatusCode::OK, "{list}");
        assert_eq!(
            list["counts"],
            json!({ "open": 2, "blocked": 0, "total": 2 }),
            "compteurs de toute la file (tâche seedée + AIRSI) : {list}"
        );
        let queued: Vec<&Value> = list["tasks"]
            .as_array()
            .expect("tasks")
            .iter()
            .filter(|task| task["id"] == task_id)
            .collect();
        assert_eq!(queued.len(), 1, "une ligne malgré les doublons : {list}");
        let queued = queued[0];
        assert_eq!(queued["status"], "OPEN");
        assert_eq!(queued["confidence_bp"], 10000);
        assert_eq!(
            queued["summary"],
            json!({
                "supplier_name": "Fournisseur AIRSI fictif",
                "invoice_reference": "F-CI-153",
                "invoice_date": "2026-06-15",
                "total_ttc_xof": "141600",
                "country": "CI",
                "primary_reason": {
                    "code": "HUMAN_VALIDATION_REQUIRED",
                    "label": "Validation humaine requise",
                    "message": "Proposition en attente de validation humaine : étape normale, pas un blocage.",
                },
                "expert_note": {
                    "code": "CI_AIRSI_REDUCED_2",
                    "label": "Note experte non bloquante",
                    "message": "taux réduit AIRSI visible : pas de retenue côté acheteur (validation expert 24/12), la retenue AIRSI ventes est du côté du vendeur formel",
                },
            }),
            "résumé AIRSI : {queued}"
        );
        // Filtre BLOCKED : page vide, compteurs inchangés.
        let (_, blocked) = fetch_json(app.clone(), &tokens.a, "/hitl?status=BLOCKED").await;
        assert_eq!(blocked["tasks"].as_array().map(Vec::len), Some(0));
        assert_eq!(blocked["counts"], list["counts"]);
        let (_, count) = fetch_json(app, &tokens.a, "/hitl/count").await;
        assert_eq!(count, json!({ "count": 2, "open": 2, "blocked": 0 }));
        std::fs::remove_dir_all(storage_dir)?;
        Ok(())
    }

    /// #153, vrai chemin upload : qualité d'extraction refusée
    /// (TEXT_INSTRUCTIONS_IN_DOCUMENT) = dossier BLOCKED, motif de
    /// refus persisté en résumé avec le code du flag et sans texte
    /// de la pièce, TTC null malgré les totaux extraits (OCR non
    /// validé), aucune écriture ni tâche normale.
    #[tokio::test]
    async fn hitl_queue_summary_blocked_quality_null_ttc_no_entry() -> Result<()> {
        let storage_dir = test_storage_dir();
        let extraction = r#"{"schema_version":"1","document_type":"PURCHASE_INVOICE","currency":"XOF",
          "supplier":{"name":"Fournisseur qualité fictif","tax_id":null,"tax_id_kind":"ABSENT","confidence_bp":9000},
          "document":{"number":"F-CI-153-Q","issue_date":"2026-06-16","confidence_bp":9000},
          "lines":[{"line_ref":"L1","description":"TEXTE_PIECE_SECRET_153","amount_ht":100000,"vat_rate_printed_pct":18,
            "vat_amount":18000,"amount_ttc":118000,"confidence_bp":9000}],
          "totals":{"total_ht":100000,"total_vat":18000,"total_ttc":118000,"arithmetic_consistent":true},
          "e_invoice":{"kind":"NONE","qr_code_present":false,"evidence":""},
          "tg_tax_attestation":{"status":"NOT_APPLICABLE"},
          "mobile_money":{"is_mobile_money":false},
          "quality":{"overall_confidence_bp":9000,"flags":["TEXT_INSTRUCTIONS_IN_DOCUMENT"]}}"#;
        let (app, pool, tokens) = test_app_with_ingestion(Some(
            suggestion_ingestion_with_extraction(storage_dir.clone(), extraction)?,
        ))
        .await?;
        let (status, value) = upload(
            app.clone(),
            &tokens.a,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 facture fictive qualite 153".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "réponse : {value}");
        let document = &value["document"];
        assert_eq!(document["status"], "BLOCKED", "document : {document}");
        let document_id = document["id"].as_str().expect("doc").to_owned();
        let case_id = document["blocked_case_id"]
            .as_str()
            .expect("case")
            .to_owned();
        let (entries, tasks): (i64, i64) = sqlx::query_as(
            "SELECT (SELECT COUNT(*) FROM journal_entries WHERE document_id = $1), \
                    (SELECT COUNT(*) FROM hitl_tasks WHERE document_id = $1)",
        )
        .bind(&document_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!((entries, tasks), (0, 0), "aucune écriture, aucune tâche");

        let (status, list) = fetch_json(app.clone(), &tokens.a, "/hitl?status=BLOCKED").await;
        assert_eq!(status, StatusCode::OK, "{list}");
        assert_eq!(
            list["counts"],
            json!({ "open": 1, "blocked": 1, "total": 2 }),
            "compteurs de toute la file : {list}"
        );
        let queued = list["tasks"]
            .as_array()
            .expect("tasks")
            .iter()
            .find(|task| task["id"] == case_id)
            .expect("dossier BLOCKED en file");
        assert_eq!(queued["status"], "BLOCKED");
        assert!(queued["entry_id"].is_null());
        assert_eq!(
            queued["summary"],
            json!({
                "supplier_name": "Fournisseur qualité fictif",
                "invoice_reference": "F-CI-153-Q",
                "invoice_date": "2026-06-16",
                "total_ttc_xof": null,
                "country": "CI",
                "primary_reason": {
                    "code": "QUALITY_FLAGS_PRESENT",
                    "label": "Consignes détectées dans la pièce",
                    "message": "Qualité d'extraction insuffisante (TEXT_INSTRUCTIONS_IN_DOCUMENT) : montants non validables.",
                },
                "expert_note": null,
            }),
            "résumé BLOCKED qualité : {queued}"
        );
        assert!(
            !queued["summary"]
                .to_string()
                .contains("TEXTE_PIECE_SECRET_153"),
            "aucun texte de la pièce dans le résumé : {queued}"
        );
        let (_, count) = fetch_json(app, &tokens.a, "/hitl/count").await;
        assert_eq!(count, json!({ "count": 2, "open": 1, "blocked": 1 }));
        std::fs::remove_dir_all(storage_dir)?;
        Ok(())
    }

    /// #153, file seedée deux tenants : tri OPEN avant BLOCKED
    /// puis created_at/id avant pagination (compteurs de toute la
    /// file sur chaque page, page vide incluse), filtre status,
    /// isolation tenant (extraction d'un autre tenant jamais
    /// jointe), doublons de motifs réduits à une ligne, identité
    /// v2 normalisée, TTC null sans total validé persisté et
    /// champs absents à null sans score par défaut.
    #[tokio::test]
    async fn hitl_queue_order_pagination_counts_and_tenant_isolation() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        // Tâche seedée tenant-a : manuelle, sans extraction.
        sqlx::query(
            "UPDATE hitl_tasks SET created_at = '2026-01-03T00:00:00Z' \
             WHERE id = 'task-tenant-a'",
        )
        .execute(&pool)
        .await?;
        sqlx::query(
            "UPDATE journal_entries SET entry_date = '2026-01-12' \
             WHERE id = 'entry-tenant-a'",
        )
        .execute(&pool)
        .await?;
        // Extraction v2 tenant-a (normalisé) + extraction tenant-b
        // référencée par une écriture tenant-a (jamais jointe).
        sqlx::query(
            "INSERT INTO source_documents (id, tenant_id) \
             VALUES ('doc-153-v2', 'tenant-a'), ('doc-153-v1', 'tenant-a')",
        )
        .execute(&pool)
        .await?;
        sqlx::query(
            "INSERT INTO extractions \
             (id, tenant_id, document_id, model, schema_version, payload_json, created_at) \
             VALUES ('ext-153-v2', 'tenant-a', 'doc-153-v2', 'test', '2', '{}', 'now'), \
                    ('ext-153-v1', 'tenant-a', 'doc-153-v1', 'test', '1', $1, 'now'), \
                    ('ext-153-b', 'tenant-b', 'doc-tenant-b', 'test', '1', $2, 'now')",
        )
        .bind(
            r#"{"supplier":{"name":"Fournisseur V1 fictif"},"document":{"number":"F-V1-153","issue_date":"2025-10-01"},"totals":{"total_ttc":424242}}"#,
        )
        .bind(
            r#"{"supplier":{"name":"Fournisseur fuite"},"document":{"number":"F-FUITE","issue_date":"2025-09-01"},"totals":{"total_ttc":111}}"#,
        )
        .execute(&pool)
        .await?;
        sqlx::query(
            "INSERT INTO extraction_normalized_v2 \
             (extraction_id, tenant_id, record_schema_version, normalized_json, \
              fragment_pack_id, fragment_pack_version, fragment_content_hash, created_at) \
             VALUES ('ext-153-v2', 'tenant-a', '2', $1, 'frag', '1', 'sha256:x', 'now')",
        )
        .bind(
            r#"{"extraction":{"parties":{"supplier":{"legal_name":"Fournisseur V2 fictif"}},"document":{"number":null,"invoice_reference":"REF-V2-153","issue_date":"2025-11-20"},"totals":{"total_ttc":777000}}}"#,
        )
        .execute(&pool)
        .await?;
        for (entry_id, entry_date, extraction_id, confidence) in [
            ("entry-153-o1", "2026-01-10", "ext-153-v2", Some(9000)),
            ("entry-153-o2", "2026-01-11", "ext-153-b", None),
        ] {
            sqlx::query(
                "INSERT INTO journal_entries \
                 (id, tenant_id, journal_code, entry_date, description, status, \
                  document_id, extraction_id, confidence_bp, created_at) \
                 VALUES ($1, 'tenant-a', 'HA', $2, 'Facture fictive 153', \
                         'PENDING_HITL', 'doc-tenant-a', $3, $4, 'now')",
            )
            .bind(entry_id)
            .bind(entry_date)
            .bind(extraction_id)
            .bind(confidence)
            .execute(&pool)
            .await?;
        }
        for (task_id, entry_id, created_at) in [
            ("task-153-o1", "entry-153-o1", "2026-01-02T00:00:00Z"),
            ("task-153-o2", "entry-153-o2", "2026-01-01T00:00:00Z"),
        ] {
            sqlx::query(
                "INSERT INTO hitl_tasks \
                 (id, tenant_id, entry_id, document_id, status, created_at) \
                 VALUES ($1, 'tenant-a', $2, 'doc-tenant-a', 'OPEN', $3)",
            )
            .bind(task_id)
            .bind(entry_id)
            .bind(created_at)
            .execute(&pool)
            .await?;
        }
        // o1 : autre motif bloquant (prioritaire) + validation
        // humaine portant le TTC validé + note experte, chacun en
        // double. o2 : faible confiance seule, sans total validé.
        for (id, task_id, code, severity, policy, detail) in [
            (
                "r-153-o1-low-1",
                "task-153-o1",
                "LOW_CONFIDENCE",
                "BLOCKING",
                None,
                None,
            ),
            (
                "r-153-o1-low-2",
                "task-153-o1",
                "LOW_CONFIDENCE",
                "BLOCKING",
                None,
                None,
            ),
            (
                "r-153-o1-human-1",
                "task-153-o1",
                "HUMAN_VALIDATION_REQUIRED",
                "BLOCKING",
                Some("AI_PROPOSAL_HUMAN_VALIDATION"),
                Some(r#"{"confidence_bp":9000,"total_ttc_xof":"5000","lines":[]}"#),
            ),
            (
                "r-153-o1-human-2",
                "task-153-o1",
                "HUMAN_VALIDATION_REQUIRED",
                "BLOCKING",
                Some("AI_PROPOSAL_HUMAN_VALIDATION"),
                Some(r#"{"confidence_bp":9000,"total_ttc_xof":"5000","lines":[]}"#),
            ),
            (
                "r-153-o1-note-1",
                "task-153-o1",
                "UNVERIFIED_TAX_RULE",
                "WARNING",
                Some("RULE_153_X"),
                Some(r#""Note experte seedee 153""#),
            ),
            (
                "r-153-o1-note-2",
                "task-153-o1",
                "UNVERIFIED_TAX_RULE",
                "WARNING",
                Some("RULE_153_X"),
                Some(r#""Note experte seedee 153""#),
            ),
            (
                "r-153-o2-low",
                "task-153-o2",
                "LOW_CONFIDENCE",
                "BLOCKING",
                None,
                None,
            ),
        ] {
            sqlx::query(
                "INSERT INTO hitl_reasons \
                 (id, tenant_id, task_id, reason_code, severity, policy_id, detail_json) \
                 VALUES ($1, 'tenant-a', $2, $3, $4, $5, $6)",
            )
            .bind(id)
            .bind(task_id)
            .bind(code)
            .bind(severity)
            .bind(policy)
            .bind(detail)
            .execute(&pool)
            .await?;
        }
        // BLOCKED : b1 le plus ancien de la file (mais après les
        // OPEN), refus qualité en double ; b2 sans refus ; un
        // dossier tenant-b pour l'isolation.
        for (id, tenant_id, document_id, extraction_id, refusals, confidence, created_at) in [
            (
                "blocked-153-b1",
                "tenant-a",
                "doc-153-v2",
                "ext-153-v2",
                r#"[{"code":"QUALITY_FLAGS_PRESENT","message":"Qualité d'extraction insuffisante (TEXT_INSTRUCTIONS_IN_DOCUMENT) : montants non validables.","line_ref":null},{"code":"QUALITY_FLAGS_PRESENT","message":"Qualité d'extraction insuffisante (TEXT_INSTRUCTIONS_IN_DOCUMENT) : montants non validables.","line_ref":null}]"#,
                None,
                "2025-12-31T00:00:00Z",
            ),
            (
                "blocked-153-b2",
                "tenant-a",
                "doc-153-v1",
                "ext-153-v1",
                "[]",
                Some(8000),
                "2026-01-04T00:00:00Z",
            ),
            (
                "blocked-153-other",
                "tenant-b",
                "doc-tenant-b",
                "ext-153-b",
                r#"[{"code":"TOTALS_INCONSISTENT","message":"Totaux incohérents.","line_ref":null}]"#,
                None,
                "2026-01-01T00:00:00Z",
            ),
        ] {
            sqlx::query(
                "INSERT INTO proposal_blocked_cases \
                 (id, tenant_id, document_id, extraction_id, status, description, \
                  entry_date, refusals_json, confidence_bp, created_at) \
                 VALUES ($1, $2, $3, $4, 'BLOCKED', 'Dossier fictif 153', \
                         '2026-01-05', $5, $6, $7)",
            )
            .bind(id)
            .bind(tenant_id)
            .bind(document_id)
            .bind(extraction_id)
            .bind(refusals)
            .bind(confidence)
            .bind(created_at)
            .execute(&pool)
            .await?;
        }

        let counts = json!({ "open": 3, "blocked": 2, "total": 5 });
        let ids = |list: &Value| {
            list["tasks"]
                .as_array()
                .expect("tasks")
                .iter()
                .map(|task| task["id"].as_str().expect("id").to_owned())
                .collect::<Vec<_>>()
        };
        // Pagination > 1 page : tri avant pagination, compteurs
        // de toute la file sur chaque page, page vide incluse.
        for (offset, expected) in [
            (0, vec!["task-153-o2", "task-153-o1"]),
            (2, vec!["task-tenant-a", "blocked-153-b1"]),
            (4, vec!["blocked-153-b2"]),
            (99, vec![]),
        ] {
            let (status, list) = fetch_json(
                app.clone(),
                &tokens.a,
                &format!("/hitl?limit=2&offset={offset}"),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{list}");
            assert_eq!(ids(&list), expected, "page offset {offset} : {list}");
            assert_eq!(list["counts"], counts, "compteurs page {offset}");
        }
        // Filtres avant pagination, compteurs inchangés ; statut
        // invalide refusé.
        let (_, open) = fetch_json(app.clone(), &tokens.a, "/hitl?status=OPEN").await;
        assert_eq!(
            ids(&open),
            vec!["task-153-o2", "task-153-o1", "task-tenant-a"]
        );
        assert_eq!(open["counts"], counts);
        let (_, blocked) = fetch_json(
            app.clone(),
            &tokens.a,
            "/hitl?status=BLOCKED&limit=1&offset=1",
        )
        .await;
        assert_eq!(ids(&blocked), vec!["blocked-153-b2"]);
        assert_eq!(blocked["counts"], counts);
        let (status, _) = fetch_json(app.clone(), &tokens.a, "/hitl?status=FOO").await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (_, count) = fetch_json(app.clone(), &tokens.a, "/hitl/count").await;
        assert_eq!(count, json!({ "count": 5, "open": 3, "blocked": 2 }));

        let task = |id: &str| {
            open["tasks"]
                .as_array()
                .expect("tasks")
                .iter()
                .find(|task| task["id"] == id)
                .unwrap_or_else(|| panic!("tâche {id} absente : {open}"))
                .clone()
        };
        // o1 : identité v2 normalisée, date facture distincte de
        // entry_date, TTC validé persisté (pas le total normalisé
        // 777000), autre blocage prioritaire, note unique.
        let o1 = task("task-153-o1");
        assert_eq!(o1["entry_date"], "2026-01-10");
        assert_eq!(o1["confidence_bp"], 9000);
        assert_eq!(
            o1["summary"],
            json!({
                "supplier_name": "Fournisseur V2 fictif",
                "invoice_reference": "REF-V2-153",
                "invoice_date": "2025-11-20",
                "total_ttc_xof": "5000",
                "country": "CI",
                "primary_reason": {
                    "code": "LOW_CONFIDENCE",
                    "label": "Confiance insuffisante",
                    "message": "Confiance insuffisante.",
                },
                "expert_note": {
                    "code": "RULE_153_X",
                    "label": "Note experte non bloquante",
                    "message": "Note experte seedee 153",
                },
            }),
            "résumé o1 : {o1}"
        );
        // o2 : extraction d'un autre tenant jamais jointe, aucun
        // TTC déduit, confiance null sans score par défaut.
        let o2 = task("task-153-o2");
        assert!(o2["confidence_bp"].is_null(), "o2 : {o2}");
        assert_eq!(
            o2["summary"],
            json!({
                "supplier_name": null,
                "invoice_reference": null,
                "invoice_date": null,
                "total_ttc_xof": null,
                "country": "CI",
                "primary_reason": {
                    "code": "LOW_CONFIDENCE",
                    "label": "Confiance insuffisante",
                    "message": "Confiance insuffisante.",
                },
                "expert_note": null,
            }),
            "résumé o2 : {o2}"
        );
        // Seedée manuelle : tout absent à null, motif persisté.
        let seeded = task("task-tenant-a");
        assert!(seeded["confidence_bp"].is_null());
        assert_eq!(seeded["summary"]["supplier_name"], Value::Null);
        assert_eq!(seeded["summary"]["invoice_reference"], Value::Null);
        assert_eq!(seeded["summary"]["invoice_date"], Value::Null);
        assert_eq!(seeded["summary"]["total_ttc_xof"], Value::Null);
        assert_eq!(seeded["summary"]["country"], "CI");
        assert_eq!(
            seeded["summary"]["primary_reason"]["code"],
            "LOW_CONFIDENCE"
        );
        assert_eq!(seeded["summary"]["expert_note"], Value::Null);

        let (_, all_blocked) = fetch_json(app.clone(), &tokens.a, "/hitl?status=BLOCKED").await;
        let blocked_task = |id: &str| {
            all_blocked["tasks"]
                .as_array()
                .expect("tasks")
                .iter()
                .find(|task| task["id"] == id)
                .unwrap_or_else(|| panic!("dossier {id} absent : {all_blocked}"))
                .clone()
        };
        // b1 : refus dupliqué réduit, TTC null, identité v2.
        let b1 = blocked_task("blocked-153-b1");
        assert!(b1["confidence_bp"].is_null());
        assert_eq!(b1["summary"]["supplier_name"], "Fournisseur V2 fictif");
        assert_eq!(b1["summary"]["total_ttc_xof"], Value::Null);
        assert_eq!(
            b1["summary"]["primary_reason"]["code"],
            "QUALITY_FLAGS_PRESENT"
        );
        // b2 : identité v1, aucun refus = motif null, TTC null
        // malgré le total d'extraction persisté.
        let b2 = blocked_task("blocked-153-b2");
        assert_eq!(b2["summary"]["supplier_name"], "Fournisseur V1 fictif");
        assert_eq!(b2["summary"]["invoice_reference"], "F-V1-153");
        assert_eq!(b2["summary"]["invoice_date"], "2025-10-01");
        assert_eq!(b2["summary"]["total_ttc_xof"], Value::Null);
        assert_eq!(b2["summary"]["primary_reason"], Value::Null);
        assert_eq!(b2["summary"]["expert_note"], Value::Null);

        // Isolation : tenant-b ne voit que sa file, pays TG.
        let (_, list_b) = fetch_json(app, &tokens.b, "/hitl").await;
        assert_eq!(ids(&list_b), vec!["task-tenant-b", "blocked-153-other"]);
        assert_eq!(
            list_b["counts"],
            json!({ "open": 1, "blocked": 1, "total": 2 })
        );
        assert_eq!(list_b["tasks"][0]["summary"]["country"], "TG");
        assert_eq!(
            list_b["tasks"][1]["summary"]["primary_reason"]["code"],
            "TOTALS_INCONSISTENT"
        );
        Ok(())
    }

    #[tokio::test]
    async fn journal_entries_sort_entry_date_desc_before_pagination() -> Result<()> {
        // #155 : tri descendant opt-in appliqué avant LIMIT/OFFSET,
        // stable à date égale (created_at, id décroissants), ordre
        // par défaut inchangé, valeur inconnue refusée. Scope read.
        let (app, pool, tokens) = test_app().await?;
        for (id, entry_date, status, created_at) in [
            (
                "entry-155-old",
                "2026-01-01",
                "POSTED",
                "2026-01-01T09:00:00Z",
            ),
            (
                "entry-155-mid-a",
                "2026-02-01",
                "POSTED",
                "2026-02-01T10:00:00Z",
            ),
            (
                "entry-155-mid-b",
                "2026-02-01",
                "POSTED",
                "2026-02-01T11:00:00Z",
            ),
            (
                // Même date et même created_at que mid-b : id départage.
                "entry-155-mid-c",
                "2026-02-01",
                "POSTED",
                "2026-02-01T11:00:00Z",
            ),
            (
                "entry-155-draft",
                "2026-03-01",
                "DRAFT",
                "2026-03-01T09:00:00Z",
            ),
            (
                "entry-155-pending",
                "2026-03-02",
                "PENDING_HITL",
                "2026-03-02T09:00:00Z",
            ),
            (
                "entry-155-rejected",
                "2026-03-03",
                "REJECTED",
                "2026-03-03T09:00:00Z",
            ),
        ] {
            sqlx::query(
                "INSERT INTO journal_entries \
                 (id, tenant_id, journal_code, entry_date, description, status, created_at) \
                 VALUES ($1, 'tenant-a', 'DB155', $2, 'Ecriture fictive 155', $3, $4)",
            )
            .bind(id)
            .bind(entry_date)
            .bind(status)
            .bind(created_at)
            .execute(&pool)
            .await?;
        }
        let ids = |list: &Value| {
            list["entries"]
                .as_array()
                .expect("entries")
                .iter()
                .map(|entry| entry["id"].as_str().expect("id").to_owned())
                .collect::<Vec<_>>()
        };
        // Défaut : croissant historique, inchangé.
        let (status, list) = fetch_json(
            app.clone(),
            &tokens.read_a,
            "/tenants/tenant-a/journal-entries?status=POSTED&journal_code=DB155",
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{list}");
        assert_eq!(
            ids(&list),
            vec![
                "entry-155-old",
                "entry-155-mid-a",
                "entry-155-mid-b",
                "entry-155-mid-c",
            ]
        );
        // Descendant avant pagination : limit=2 donne les deux
        // dernières POSTED (pas la première page renversée), les
        // statuts plus récents non POSTED restent exclus.
        let (status, list) = fetch_json(
            app.clone(),
            &tokens.read_a,
            "/tenants/tenant-a/journal-entries?status=POSTED&journal_code=DB155\
             &sort=entry_date_desc&limit=2",
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{list}");
        assert_eq!(ids(&list), vec!["entry-155-mid-c", "entry-155-mid-b"]);
        // Page suivante descendante, sans doublon ni omission.
        let (_, list) = fetch_json(
            app.clone(),
            &tokens.read_a,
            "/tenants/tenant-a/journal-entries?status=POSTED&journal_code=DB155\
             &sort=entry_date_desc&limit=2&offset=2",
        )
        .await;
        assert_eq!(ids(&list), vec!["entry-155-mid-a", "entry-155-old"]);
        // Valeur de tri inconnue : refusée, jamais ignorée.
        let (status, _) = fetch_json(
            app,
            &tokens.read_a,
            "/tenants/tenant-a/journal-entries?sort=entry_date_asc",
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        Ok(())
    }

    #[tokio::test]
    async fn rotation_revokes_old_token_and_audits_without_storing_plaintext() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        let response = request(app.clone(), &tokens.a, "POST", "/auth/rotate", "").await;
        assert_eq!(response.status(), StatusCode::OK);
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        let replacement = value["token"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("rotation response omitted token"))?;

        let old_token = request(app.clone(), &tokens.a, "GET", "/hitl", "").await;
        assert_eq!(old_token.status(), StatusCode::UNAUTHORIZED);
        let new_token = request(app.clone(), replacement, "GET", "/hitl", "").await;
        assert_eq!(new_token.status(), StatusCode::OK);

        let stored_hash: String = sqlx::query_scalar(
            "SELECT token_hash FROM api_tokens WHERE tenant_id = 'tenant-a' AND revoked_at IS NULL",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(stored_hash, hash_token(&tokens.hash_key, replacement)?);
        assert_ne!(stored_hash, replacement);
        let revoked: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM api_tokens WHERE token_hash = $1 AND revoked_at IS NOT NULL",
        )
        .bind(hash_token(&tokens.hash_key, &tokens.a)?)
        .fetch_one(&pool)
        .await?;
        assert_eq!(revoked, 1);
        let restarted = router(AppState::new(pool.clone(), tokens.hash_key.clone())?);
        let bootstrap = AppState::new(pool.clone(), tokens.hash_key.clone())?;
        bootstrap
            .bootstrap_tokens(vec![TenantCredential {
                tenant_id: "tenant-a".to_owned(),
                actor_id: "reviewer-a".to_owned(),
                token: tokens.a.clone(),
                scopes: vec![ApiScope::Admin],
                country_code: None,
            }])
            .await?;
        let old_after_restart = request(restarted, &tokens.a, "GET", "/hitl", "").await;
        assert_eq!(old_after_restart.status(), StatusCode::UNAUTHORIZED);
        let rotations: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log WHERE tenant_id = 'tenant-a' AND action = 'TOKEN_ROTATE'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(rotations, 1);
        Ok(())
    }

    #[tokio::test]
    async fn unknown_tokens_are_rejected_and_audited() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        let unknown = Uuid::new_v4().simple().to_string();
        let response = request(app, &unknown, "GET", "/hitl", "").await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        let (tenant_id, action): (Option<String>, String) =
            sqlx::query_as("SELECT tenant_id, action FROM audit_log WHERE entity_id = $1")
                .bind(hash_token(&tokens.hash_key, &unknown)?)
                .fetch_one(&pool)
                .await?;
        assert_eq!(tenant_id, None);
        assert_eq!(action, "AUTH_FAILURE");
        Ok(())
    }

    #[tokio::test]
    async fn insufficient_scope_is_forbidden_and_audited() -> Result<()> {
        let (_, pool, tokens) = test_app().await?;
        let token = Uuid::new_v4().simple().to_string();
        sqlx::query(
            "INSERT INTO api_tokens (id, tenant_id, actor, token_hash, scopes, created_at) \
             VALUES ($1, 'tenant-a', 'reader', $2, 'read', 'now')",
        )
        .bind(Uuid::new_v4().to_string())
        .bind(hash_token(&tokens.hash_key, &token)?)
        .execute(&pool)
        .await?;
        let app = router(AppState::new(pool.clone(), tokens.hash_key.clone())?);

        let read = request(app.clone(), &token, "GET", "/hitl", "").await;
        assert_eq!(read.status(), StatusCode::OK);
        let write = request(app, &token, "POST", "/hitl/task-tenant-a/approve", "{}").await;
        assert_eq!(write.status(), StatusCode::FORBIDDEN);
        let denied: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log WHERE tenant_id = 'tenant-a' AND action = 'AUTH_SCOPE_DENIED'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(denied, 1);
        Ok(())
    }

    #[tokio::test]
    async fn repeated_authentication_failures_trigger_temporary_lockout() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        let second_app = router(AppState::new(pool.clone(), tokens.hash_key.clone())?);
        let unknown = Uuid::new_v4().simple().to_string();
        for attempt in 0..AUTH_FAILURE_LIMIT {
            let current_app = if attempt % 2 == 0 {
                app.clone()
            } else {
                second_app.clone()
            };
            let response = request(current_app, &unknown, "GET", "/hitl", "").await;
            let expected = if attempt + 1 == AUTH_FAILURE_LIMIT {
                StatusCode::LOCKED
            } else {
                StatusCode::UNAUTHORIZED
            };
            assert_eq!(response.status(), expected);
        }
        let locked = request(second_app, &unknown, "GET", "/hitl", "").await;
        assert_eq!(locked.status(), StatusCode::LOCKED);
        let lockouts: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log WHERE action = 'AUTH_LOCKOUT' AND entity_id = $1",
        )
        .bind(hash_token(&tokens.hash_key, &unknown)?)
        .fetch_one(&pool)
        .await?;
        assert_eq!(lockouts, 1);
        let failures: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log WHERE action = 'AUTH_FAILURE' AND entity_id = $1",
        )
        .bind(hash_token(&tokens.hash_key, &unknown)?)
        .fetch_one(&pool)
        .await?;
        assert_eq!(failures, i64::from(AUTH_FAILURE_LIMIT) + 1);
        Ok(())
    }

    #[tokio::test]
    async fn authenticated_requests_are_rate_limited_per_token() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        let second_app = router(AppState::new(pool, tokens.hash_key.clone())?);
        for request_number in 0..RATE_LIMIT_REQUESTS {
            let current_app = if request_number % 2 == 0 {
                app.clone()
            } else {
                second_app.clone()
            };
            let response = request(current_app, &tokens.a, "GET", "/hitl/count", "").await;
            assert_eq!(response.status(), StatusCode::OK);
        }
        let limited = request(second_app, &tokens.a, "GET", "/hitl/count", "").await;
        assert_eq!(limited.status(), StatusCode::TOO_MANY_REQUESTS);
        Ok(())
    }

    #[test]
    fn queue_quality_label_distinguishes_instructions_from_generic_ocr() {
        let label = |flags: &str| {
            queue_quality_reason_label(&format!(
                "Qualité d'extraction insuffisante ({flags}) : montants non validables."
            ))
        };
        assert_eq!(
            label("TEXT_INSTRUCTIONS_IN_DOCUMENT"),
            "Consignes détectées dans la pièce"
        );
        // Consignes prioritaires, OCR générique distingué, inconnu
        // retombe sur le libellé générique sans code technique.
        assert_eq!(
            label("BLURRY, TEXT_INSTRUCTIONS_IN_DOCUMENT"),
            "Consignes détectées dans la pièce"
        );
        assert_eq!(label("BLURRY"), "Pièce floue");
        assert_eq!(label("UNREADABLE_AMOUNT"), "Montant illisible");
        assert_eq!(label("FLAG_INCONNU"), "Qualité d'extraction insuffisante");
        // Hors format strict du moteur : rien n'est déduit d'un texte.
        assert_eq!(
            queue_quality_reason_label("texte TEXT_INSTRUCTIONS_IN_DOCUMENT libre"),
            "Qualité d'extraction insuffisante"
        );
    }

    #[test]
    fn credentials_reject_malformed_records() {
        assert!(parse_tenant_credentials("tenant:actor").is_err());
        let token = Uuid::new_v4().simple().to_string();
        let legacy = parse_tenant_credentials(&format!("tenant:actor:{token}"));
        assert!(legacy
            .as_ref()
            .is_ok_and(|values| values.len() == 1 && values[0].scopes == [ApiScope::Read]));
        let scoped = parse_tenant_credentials(&format!("tenant:actor:read,hitl:{token}"));
        assert!(scoped.as_ref().is_ok_and(|values| {
            values.len() == 1 && values[0].scopes == [ApiScope::Read, ApiScope::Hitl]
        }));
        assert!(parse_tenant_credentials(&format!("tenant:actor:write:{token}")).is_err());
        // Suffixe pays optionnel, format historique inchange sans suffixe.
        let with_country = parse_tenant_credentials(&format!("bootstrap@CI:yawo:admin:{token}"));
        assert!(with_country.as_ref().is_ok_and(|values| {
            values.len() == 1
                && values[0].tenant_id == "bootstrap"
                && values[0].country_code == Some(CountryCode::Ci)
        }));
        assert!(scoped
            .as_ref()
            .is_ok_and(|values| values[0].country_code.is_none()));
    }

    /// Premier demarrage sur base reelle (FK `api_tokens.tenant_id`
    /// active) : le bootstrap cree le tenant absent, son admin cree
    /// ensuite le vrai tenant ; un tenant existant sans jetons garde
    /// nom et pays d'origine malgre un suffixe different.
    #[tokio::test]
    async fn bootstrap_creates_missing_tenant_then_admin_creates_real_tenant() -> Result<()> {
        let (app, pool, tokens, path) = test_app_with_real_migrations().await?;
        sqlx::query(
            "INSERT INTO tenants (id, name, country_code, created_at) \
             VALUES ('existing', 'Cabinet Existant', 'CI', 'now')",
        )
        .execute(&pool)
        .await?;
        let bootstrap_token = Uuid::new_v4().simple().to_string();
        let existing_token = Uuid::new_v4().simple().to_string();
        let credentials = parse_tenant_credentials(&format!(
            "bootstrap:yawo:admin:{bootstrap_token};existing@TG:yawo:admin:{existing_token}"
        ))?;
        AppState::new(pool.clone(), tokens.hash_key.clone())?
            .bootstrap_tokens(credentials)
            .await?;

        let bootstrap: (String, String) =
            sqlx::query_as("SELECT name, country_code FROM tenants WHERE id = 'bootstrap'")
                .fetch_one(&pool)
                .await?;
        assert_eq!(bootstrap, ("bootstrap".to_owned(), "TG".to_owned()));
        let existing: (String, String) =
            sqlx::query_as("SELECT name, country_code FROM tenants WHERE id = 'existing'")
                .fetch_one(&pool)
                .await?;
        assert_eq!(existing, ("Cabinet Existant".to_owned(), "CI".to_owned()));
        let bootstrap_journals: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM journal_codes WHERE tenant_id = 'bootstrap'")
                .fetch_one(&pool)
                .await?;
        assert_eq!(bootstrap_journals, 0, "bootstrap tenant is not seeded");

        let response = request(
            app,
            &bootstrap_token,
            "POST",
            "/tenants",
            r#"{"id": "togo-test", "name": "Tenant Togo (test)", "country_code": "TG"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::CREATED);
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        assert_eq!(value["journals"].as_array().map(Vec::len), Some(7));
        let _ = std::fs::remove_file(path);
        Ok(())
    }

    // --- Document ingestion (#36) ---------------------------------------

    use core_accounting::{
        AccountCatalog, AccountCode, ConfidenceBp, EntryIdGenerator, EntryKind, EntryPolicyContext,
        JournalEntryDraft, JournalKind, JournalLine, JournalRoute, LineRole, Side, Xof,
    };
    use ingestion::{persist_entry_generation, EntryStage, EntryStageOutcome, Ingestion};
    use std::path::PathBuf;

    /// Same valid invoice payload as the ai-pipeline fixtures (no
    /// e-invoice, CI): the fixture entry stage routes it to HITL.
    const INVOICE_EXTRACTION: &str = r#"{
      "schema_version":"1","document_type":"PURCHASE_INVOICE","currency":"XOF",
      "supplier":{"name":"Fournisseur","tax_id":null,"tax_id_kind":"ABSENT","confidence_bp":9000},
      "document":{"number":"F-1","issue_date":"2026-01-01","confidence_bp":9000},
      "lines":[{"line_ref":"L1","description":"Service","amount_ht":1000,"vat_rate_printed_pct":18,
        "vat_amount":180,"amount_ttc":1180,"confidence_bp":9500}],
      "totals":{"total_ht":1000,"total_vat":180,"total_ttc":1180,"arithmetic_consistent":false},
      "e_invoice":{"kind":"NONE","qr_code_present":false,"evidence":""},
      "tg_tax_attestation":{"status":"NOT_APPLICABLE"},
      "mobile_money":{"is_mobile_money":false},
      "quality":{"overall_confidence_bp":9500,"flags":[]}
    }"#;

    const STATEMENT_EXTRACTION: &str = r#"{
      "schema_version":"1","document_type":"BANK_STATEMENT","currency":"XOF",
      "financial_account":{"kind":"BANK","account_name":null,"account_ref":null,"operator":null},
      "period":{"start_date":"2026-01-01","end_date":"2026-01-31"},
      "opening_balance_xof":1000,"closing_balance_xof":1180,
      "lines":[{"line_no":1,"value_date":"2026-01-02","label":"Virement","amount_xof":180,
        "balance_after_xof":1180,"bank_ref":null,"is_fee":false,"counterparty":null,"confidence_bp":9000}],
      "flags":[],"overall_confidence_bp":9500
    }"#;

    struct MockJev(ai_pipeline::JevTriage);

    impl ai_pipeline::JevClient for MockJev {
        fn triage(
            &self,
            _document: &ai_pipeline::DocumentInput,
        ) -> Result<ai_pipeline::JevTriage, ai_pipeline::PipelineError> {
            Ok(self.0.clone())
        }
    }

    struct MockGemini {
        response: String,
    }

    impl ai_pipeline::GeminiClient for MockGemini {
        fn extract(
            &self,
            _request: ai_pipeline::GeminiRequest<'_>,
        ) -> Result<String, ai_pipeline::PipelineError> {
            Ok(self.response.clone())
        }
    }

    struct FailingGemini;

    impl ai_pipeline::GeminiClient for FailingGemini {
        fn extract(
            &self,
            _request: ai_pipeline::GeminiRequest<'_>,
        ) -> Result<String, ai_pipeline::PipelineError> {
            Err(ai_pipeline::PipelineError::InvalidJson)
        }
    }

    /// Gemini that fails the first `failures` calls, then answers:
    /// provider-error-then-resume scenarios (#107).
    struct FlakyGemini {
        failures_left: std::sync::atomic::AtomicUsize,
        calls: Arc<std::sync::atomic::AtomicUsize>,
        response: String,
    }

    impl ai_pipeline::GeminiClient for FlakyGemini {
        fn extract(
            &self,
            _request: ai_pipeline::GeminiRequest<'_>,
        ) -> Result<String, ai_pipeline::PipelineError> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if self
                .failures_left
                .try_update(
                    std::sync::atomic::Ordering::SeqCst,
                    std::sync::atomic::Ordering::SeqCst,
                    |left| left.checked_sub(1),
                )
                .is_ok()
            {
                return Err(ai_pipeline::PipelineError::InvalidJson);
            }
            Ok(self.response.clone())
        }
    }

    /// Entry stage that fails the first `failures` calls, then
    /// delegates: retry-after-entry-failure scenarios (#107).
    struct FlakyEntryStage {
        inner: Arc<dyn EntryStage + Send + Sync>,
        failures_left: std::sync::atomic::AtomicUsize,
        calls: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl EntryStage for FlakyEntryStage {
        #[allow(clippy::too_many_arguments)]
        fn process<'a>(
            &'a self,
            pool: &'a AnyPool,
            tenant_id: &'a str,
            document_id: &'a str,
            extraction_id: &'a str,
            payload: &'a Value,
            confidence_bp: u16,
            country: core_accounting::CountryCode,
            settings: core_accounting::TenantHitlSettings,
            now: &'a str,
        ) -> ingestion::EntryStageFuture<'a> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if self
                .failures_left
                .try_update(
                    std::sync::atomic::Ordering::SeqCst,
                    std::sync::atomic::Ordering::SeqCst,
                    |left| left.checked_sub(1),
                )
                .is_ok()
            {
                return Box::pin(async move { Err(ApiError::internal()) });
            }
            self.inner.process(
                pool,
                tenant_id,
                document_id,
                extraction_id,
                payload,
                confidence_bp,
                country,
                settings,
                now,
            )
        }
    }

    struct FixtureCatalog;

    impl AccountCatalog for FixtureCatalog {
        fn contains(&self, code: &AccountCode) -> bool {
            matches!(code.as_str(), "601" | "4452" | "401")
        }
    }

    struct UuidEntryIds;

    impl EntryIdGenerator for UuidEntryIds {
        fn next_id(&mut self) -> String {
            Uuid::new_v4().to_string()
        }
    }

    /// Test-only entry stage: builds a balanced draft from the invoice
    /// totals (601 HT / 4452 VAT / 401 TTC) and runs the production
    /// `generate_entry` + persistence. It proves the ingestion ->
    /// decision -> HITL wiring; it is NOT a production draft builder
    /// (real accounts come from imputation, which needs an embedding
    /// provider that does not exist yet — see `ingestion.rs`).
    struct FixtureEntryStage;

    impl EntryStage for FixtureEntryStage {
        #[allow(clippy::too_many_arguments)]
        fn process<'a>(
            &'a self,
            pool: &'a AnyPool,
            tenant_id: &'a str,
            document_id: &'a str,
            extraction_id: &'a str,
            payload: &'a Value,
            confidence_bp: u16,
            country: core_accounting::CountryCode,
            settings: core_accounting::TenantHitlSettings,
            now: &'a str,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<Output = Result<Option<EntryStageOutcome>, ApiError>>
                    + Send
                    + 'a,
            >,
        > {
            Box::pin(async move {
                if payload["document_type"].as_str() != Some("PURCHASE_INVOICE") {
                    return Ok(None);
                }
                let total_ht = payload["totals"]["total_ht"].as_i64().unwrap_or(0);
                let total_vat = payload["totals"]["total_vat"].as_i64().unwrap_or(0);
                let total_ttc = payload["totals"]["total_ttc"].as_i64().unwrap_or(0);
                let entry_date = payload["document"]["issue_date"]
                    .as_str()
                    .unwrap_or("2026-01-01")
                    .to_owned();
                let description = format!(
                    "{} {}",
                    payload["supplier"]["name"].as_str().unwrap_or(""),
                    payload["document"]["number"].as_str().unwrap_or("")
                );
                let mut lines = vec![JournalLine {
                    line_no: 1,
                    account: AccountCode::new("601").map_err(|_| ApiError::internal())?,
                    side: Side::Debit,
                    amount: Xof(total_ht),
                    role: LineRole::Principal,
                    third_party_id: None,
                    label: None,
                    tax_rule_id: None,
                }];
                if total_vat > 0 {
                    lines.push(JournalLine {
                        line_no: 2,
                        account: AccountCode::new("4452").map_err(|_| ApiError::internal())?,
                        side: Side::Debit,
                        amount: Xof(total_vat),
                        role: LineRole::VatInput,
                        third_party_id: None,
                        label: None,
                        tax_rule_id: None,
                    });
                }
                lines.push(JournalLine {
                    line_no: 3,
                    account: AccountCode::new("401").map_err(|_| ApiError::internal())?,
                    side: Side::Credit,
                    amount: Xof(total_ttc),
                    role: LineRole::ThirdParty,
                    third_party_id: None,
                    label: None,
                    tax_rule_id: None,
                });
                let draft = JournalEntryDraft {
                    id: Uuid::new_v4().to_string(),
                    tenant_id: tenant_id.to_owned(),
                    journal_code: "HA".to_owned(),
                    entry_date: entry_date.clone(),
                    description,
                    document_id: Some(document_id.to_owned()),
                    reverses_entry_id: None,
                    confidence: ConfidenceBp::new(confidence_bp).ok(),
                    lines,
                };
                let context = EntryPolicyContext {
                    country,
                    entry_kind: EntryKind::PurchaseInvoice,
                    entry_date,
                    created_at: now.to_owned(),
                    decision_amount_xof: Xof(total_ttc),
                    purchase_invoice_with_vat: total_vat > 0,
                    electronic_invoice_present: payload["e_invoice"]["kind"].as_str()
                        != Some("NONE"),
                    supplier_known: payload["supplier"]["name"].as_str().is_some(),
                    supplier_has_tax_id: payload["supplier"]["tax_id"].as_str().is_some(),
                    ci_exemption: None,
                    tax_attestation_expires_on: None,
                    unverified_tax_rule_ids: Vec::new(),
                    pack_provenance: None,
                    additional_hitl_reasons: Vec::new(),
                };
                let mut ids = UuidEntryIds;
                let generation = core_accounting::generate_entry(
                    draft,
                    JournalRoute::Invoice {
                        code: "HA".to_owned(),
                        kind: JournalKind::Purchases,
                    },
                    &context,
                    settings,
                    &FixtureCatalog,
                    &mut ids,
                )
                .map_err(|_| ApiError::internal())?;
                let outcome =
                    persist_entry_generation(pool, tenant_id, extraction_id, &generation, now)
                        .await?;
                Ok(Some(outcome))
            })
        }
    }

    fn test_storage_dir() -> PathBuf {
        std::env::temp_dir().join(format!("ohada-ingest-test-{}", Uuid::new_v4().simple()))
    }

    fn invoice_triage() -> ai_pipeline::JevTriage {
        ai_pipeline::JevTriage {
            is_accounting_document: true,
            document_type: Some(ai_pipeline::DocumentType::PurchaseInvoice),
            complexity: Some(ai_pipeline::DocumentComplexity::Simple),
            document_subtype: None,
        }
    }

    fn invoice_ingestion(storage_dir: PathBuf) -> Ingestion {
        Ingestion {
            storage_dir,
            jev: Arc::new(MockJev(invoice_triage())),
            gemini: Arc::new(MockGemini {
                response: INVOICE_EXTRACTION.to_owned(),
            }),
            entry_stage: Arc::new(FixtureEntryStage),
            pack_resolver: None,
            extraction_version: crate::ingestion::ExtractionVersion::V1,
        }
    }

    /// (modèle, pays, candidat unique du catalogue fixture, compte
    /// sélectionné — `None` = abstention du modèle —, confiance bp).
    struct FixtureSuggestionProvider(
        core_accounting::EmbeddingModel,
        &'static str,
        &'static str,
        Option<&'static str>,
        u16,
    );

    impl core_accounting::EmbeddingProvider for FixtureSuggestionProvider {
        fn model(&self) -> &core_accounting::EmbeddingModel {
            &self.0
        }
        fn embed(&self, _: &str) -> Result<Vec<f32>, core_accounting::EmbeddingError> {
            Ok(vec![0.125; core_accounting::ACCOUNT_EMBEDDING_DIMENSION])
        }
    }

    impl ai_pipeline::imputation::JevImputationClient for FixtureSuggestionProvider {
        fn model_name(&self) -> &str {
            "mock-gemini"
        }
        fn choice(
            &self,
            _: &'static str,
            _: &str,
            _: &str,
            candidates: &[core_accounting::Candidate],
        ) -> Result<ai_pipeline::imputation::JevChoice, ai_pipeline::imputation::ImputationError>
        {
            assert_eq!(
                candidates
                    .iter()
                    .map(|c| c.code.as_str())
                    .collect::<Vec<_>>(),
                [self.2]
            );
            Ok(ai_pipeline::imputation::JevChoice {
                selected_account: self.3.map(str::to_owned),
                rationale: "Choix de test".into(),
                product_category_hint: None,
            })
        }
        fn score(
            &self,
            _: &'static str,
            extraction: &Value,
            choices: &[ai_pipeline::imputation::ImputationChoice],
        ) -> Result<ai_pipeline::imputation::JevScore, ai_pipeline::imputation::ImputationError>
        {
            assert!(extraction["supplier"].get("name").is_none());
            assert_eq!(extraction["tenant_country"], self.1);
            Ok(ai_pipeline::imputation::JevScore {
                line_confidence_bp: choices
                    .iter()
                    .map(|c| ai_pipeline::imputation::LineConfidence {
                        line_ref: c.line_ref.clone(),
                        confidence_bp: self.4,
                    })
                    .collect(),
                overall_confidence_bp: self.4,
                tax_risk_flags: Vec::new(),
                needs_human_review: false,
                review_reason: None,
            })
        }
    }

    fn suggestion_ingestion(storage_dir: PathBuf) -> Result<Ingestion> {
        suggestion_ingestion_with_extraction(storage_dir, INVOICE_EXTRACTION)
    }

    fn suggestion_ingestion_with_extraction(
        storage_dir: PathBuf,
        extraction: &str,
    ) -> Result<Ingestion> {
        let mut ingestion = invoice_ingestion(storage_dir);
        ingestion.gemini = Arc::new(MockGemini {
            response: extraction.to_owned(),
        });
        ingestion.entry_stage = suggestion_stage("CI")?;
        Ok(ingestion)
    }

    fn suggestion_stage(
        country: &'static str,
    ) -> Result<
        Arc<
            crate::suggestions::SuggestionStage<
                FixtureSuggestionProvider,
                FixtureSuggestionProvider,
            >,
        >,
    > {
        Ok(Arc::new(suggestion_stage_with_catalog(
            country,
            r#"{
            "schema_version":1,"verified":true,"verification_note":"fixture only","accounts":[
            {"code":"604","label":"Achats fictifs","class":6,"normal_balance":"DEBIT","system":"NORMAL","is_postable":true,"source":{"page":"1"}},
            {"code":"631","label":"Non postable","class":6,"normal_balance":"DEBIT","system":"NORMAL","is_postable":false,"source":{"page":"1"}},
            {"code":"701","label":"Ventes fictives","class":7,"normal_balance":"CREDIT","system":"NORMAL","is_postable":true,"source":{"page":"1"}}
            ]}"#,
            "604",
        )?))
    }

    fn suggestion_stage_with_catalog(
        country: &'static str,
        catalog_json: &str,
        selected: &'static str,
    ) -> Result<
        crate::suggestions::SuggestionStage<FixtureSuggestionProvider, FixtureSuggestionProvider>,
    > {
        suggestion_stage_with_choice(country, catalog_json, selected, Some(selected), 9999)
    }

    fn suggestion_stage_with_choice(
        country: &'static str,
        catalog_json: &str,
        candidate: &'static str,
        selected: Option<&'static str>,
        confidence_bp: u16,
    ) -> Result<
        crate::suggestions::SuggestionStage<FixtureSuggestionProvider, FixtureSuggestionProvider>,
    > {
        let provider = FixtureSuggestionProvider(
            core_accounting::EmbeddingModel {
                name: core_accounting::GEMINI_EMBEDDING_MODEL.into(),
                version: "test".into(),
            },
            country,
            candidate,
            selected,
            confidence_bp,
        );
        let catalog = core_accounting::JsonAccountCatalog::from_json(catalog_json)?;
        let index = catalog
            .accounts()
            .iter()
            .map(|account| ai_pipeline::imputation::AccountEmbeddingRecord {
                account_code: account.code.as_str().into(),
                embedding: vec![0.125; 1024],
                model: provider.0.clone(),
            })
            .collect();
        let provider = Arc::new(provider);
        Ok(crate::suggestions::SuggestionStage::new(
            provider.clone(),
            provider,
            catalog,
            index,
        ))
    }

    #[tokio::test]
    async fn upload_proposal_lands_in_hitl_even_at_high_confidence() -> Result<()> {
        let storage_dir = test_storage_dir();
        let ingestion = suggestion_ingestion(storage_dir.clone())?;
        let (app, pool, tokens) = test_app_with_ingestion(Some(ingestion)).await?;
        let (status, value) = upload(
            app.clone(),
            &tokens.a,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 synthetic Gemini test".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let document = &value["document"];
        // #92 : meme a confiance 9999, la proposition part en validation
        // humaine, jamais en POSTED direct.
        assert_eq!(document["status"], "PENDING_HITL");
        assert_eq!(document["entry_deferred_reason"], Value::Null);
        assert!(document["entry_id"].is_string() && document["hitl_task_id"].is_string());
        let suggestion = &document["imputation_suggestion"];
        assert_eq!(suggestion["decision_model"], "mock-gemini");
        assert_eq!(
            suggestion["output"]["decisions"][0]["selected_account"],
            "604"
        );
        assert_eq!(
            suggestion["candidates_by_line"][0]["candidates"][0]["code"],
            "604"
        );
        // Proposition équilibrée (#91) : achat HT, TVA, fournisseur TTC,
        // montants en chaînes ; l'écriture PENDING_HITL la reprend telle quelle.
        let proposal = &document["entry_proposal"];
        assert_eq!(proposal["status"], "PROPOSED");
        assert_eq!(proposal["lines"][0]["account_code"], "604");
        assert_eq!(proposal["lines"][0]["amount_xof"], "1000");
        assert_eq!(proposal["lines"][1]["account_code"], "4452");
        assert_eq!(proposal["lines"][1]["amount_xof"], "180");
        assert_eq!(proposal["lines"][1]["tax_rule_id"], "CI_VAT_STANDARD");
        assert_eq!(proposal["lines"][2]["account_code"], "401");
        assert_eq!(proposal["lines"][2]["side"], "CREDIT");
        assert_eq!(proposal["lines"][2]["amount_xof"], "1180");
        assert_eq!(proposal["total_debit_xof"], proposal["total_credit_xof"]);
        assert_eq!(proposal["refusals"].as_array().map(|r| r.len()), Some(0));
        let uri = format!("/documents/{}", document["id"].as_str().unwrap());
        assert_eq!(
            fetch_json(app.clone(), &tokens.a, &uri).await.1["document"]["imputation_suggestion"],
            *suggestion
        );
        assert_eq!(
            fetch_json(app, &tokens.b, &uri).await.0,
            StatusCode::NOT_FOUND
        );
        let joined_rows: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM journal_entries WHERE document_id = $1")
                .bind(document["id"].as_str().unwrap())
                .fetch_one(&pool)
                .await?;
        assert_eq!(joined_rows, 1);
        // Provenance pack (#110) : extraction et proposition nouvelles
        // tamponnées avec le pack explicite CI résolu.
        let extraction_pack: (Option<String>, Option<String>, Option<String>) = sqlx::query_as(
            "SELECT pack_id, pack_version, content_hash FROM extractions WHERE document_id = $1",
        )
        .bind(document["id"].as_str().unwrap())
        .fetch_one(&pool)
        .await?;
        assert_eq!(extraction_pack.0.as_deref(), Some("ci-2026-v2-1"));
        assert_eq!(extraction_pack.1.as_deref(), Some("2.1.0"));
        assert_eq!(
            extraction_pack.2.as_deref(),
            Some("sha256:c6d45c77fa20df03ef88f9ae8aa7a37484bc2d5dd71e3c3143dd98d761d2ef71")
        );
        let proposal_pack: (Option<String>, Option<String>, Option<String>) = sqlx::query_as(
            "SELECT pack_id, pack_version, content_hash FROM proposal_hitl_entries \
             WHERE tenant_id = 'tenant-a'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(proposal_pack, extraction_pack);
        let hitl_rows: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM hitl_tasks WHERE document_id = $1")
                .bind(document["id"].as_str().unwrap())
                .fetch_one(&pool)
                .await?;
        assert_eq!(hitl_rows, 1);
        std::fs::remove_dir_all(storage_dir)?;
        Ok(())
    }

    /// Flux de vérification #92 (endpoints HITL existants) : proposition
    /// -> GET /hitl -> détail -> approve -> POSTED visible au journal HA.
    #[tokio::test]
    async fn proposal_hitl_flow_approve_posts_via_existing_endpoints() -> Result<()> {
        let storage_dir = test_storage_dir();
        let (app, pool, tokens) =
            test_app_with_ingestion(Some(suggestion_ingestion(storage_dir.clone())?)).await?;
        let (status, value) = upload(
            app.clone(),
            &tokens.a,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 proposition approve".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let document = value["document"].clone();
        let task_id = document["hitl_task_id"].as_str().unwrap().to_owned();
        let entry_id = document["entry_id"].as_str().unwrap().to_owned();

        let (status, list) = fetch_json(app.clone(), &tokens.a, "/hitl").await;
        assert_eq!(status, StatusCode::OK);
        assert!(list["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|task| task["id"] == task_id && task["confidence_bp"] == 9999));
        // Isolation tenant : invisible et non résoluble depuis tenant-b.
        let (_, list_b) = fetch_json(app.clone(), &tokens.b, "/hitl").await;
        assert!(!list_b["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|task| task["id"] == task_id));
        assert_eq!(
            fetch_json(app.clone(), &tokens.b, &format!("/hitl/{task_id}"))
                .await
                .0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            fetch_json_req(
                app.clone(),
                &tokens.b,
                "POST",
                &format!("/hitl/{task_id}/approve"),
                r#"{"note":"vol"}"#,
            )
            .await?
            .0,
            StatusCode::CONFLICT
        );

        let (status, detail) =
            fetch_json(app.clone(), &tokens.a, &format!("/hitl/{task_id}")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(detail["entry"]["status"], "PENDING_HITL");
        assert_eq!(
            detail["reasons"][0]["reason_code"],
            "HUMAN_VALIDATION_REQUIRED"
        );
        assert_eq!(detail["lines"][0]["account_code"], "604");
        assert_eq!(detail["lines"][2]["account_code"], "401");
        assert_eq!(detail["lines"][2]["credit"], "1180");
        // #93 : le detail porte la proposition et les candidats persistes,
        // pas seulement les lignes de l'ecriture en validation.
        assert_eq!(detail["entry_proposal"]["status"], "PROPOSED");
        assert_eq!(detail["entry_proposal"]["lines"][0]["confidence_bp"], 9999);
        assert_eq!(detail["entry_proposal"]["lines"][0]["candidate_rank"], 1);
        assert_eq!(detail["entry_proposal"]["total_ht_xof"], "1000");
        assert_eq!(detail["entry_proposal"]["total_vat_xof"], "180");
        assert_eq!(detail["entry_proposal"]["total_ttc_xof"], "1180");
        assert_eq!(
            detail["imputation_suggestion"]["candidates_by_line"][0]["candidates"][0]["code"],
            "604"
        );
        assert_eq!(
            detail["imputation_suggestion"]["output"]["decisions"][0]["selected_account"],
            "604"
        );

        let (status, approved) = fetch_json_req(
            app.clone(),
            &tokens.a,
            "POST",
            &format!("/hitl/{task_id}/approve"),
            r#"{"note":"Suggestion validée"}"#,
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(approved["status"], "POSTED");
        assert_eq!(approved["entry_id"], entry_id);
        // Double approbation : conflit, pas de double comptabilisation.
        assert_eq!(
            fetch_json_req(
                app.clone(),
                &tokens.a,
                "POST",
                &format!("/hitl/{task_id}/approve"),
                r#"{"note":"encore"}"#,
            )
            .await?
            .0,
            StatusCode::CONFLICT
        );
        let (status, journal) = fetch_json(
            app.clone(),
            &tokens.a,
            "/tenants/tenant-a/journal-entries?journal_code=HA",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(journal["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| { entry["id"] == entry_id && entry["status"] == "POSTED" }));
        let (status, doc) = fetch_json(
            app.clone(),
            &tokens.a,
            &format!("/documents/{}", document["id"].as_str().unwrap()),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(doc["document"]["status"], "POSTED");
        // Audit : envoi (#92) puis approbation, même tâche.
        let (_, audit) = fetch_json(app, &tokens.a, &format!("/hitl/{task_id}/audit")).await;
        let actions: Vec<&str> = audit["entries"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|entry| entry["action"].as_str())
            .collect();
        assert_eq!(actions, ["SEND_TO_HITL", "APPROVE"]);
        let posted: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM journal_entries WHERE document_id = $1 AND status = 'POSTED'",
        )
        .bind(document["id"].as_str().unwrap())
        .fetch_one(&pool)
        .await?;
        assert_eq!(posted, 1);
        std::fs::remove_dir_all(storage_dir)?;
        Ok(())
    }

    #[tokio::test]
    async fn proposal_hitl_correct_posts_balanced_lines_and_reject_posts_nothing() -> Result<()> {
        // Correction valide -> POSTED avec les lignes corrigées.
        let storage_dir = test_storage_dir();
        let (app, _pool, tokens) =
            test_app_with_ingestion(Some(suggestion_ingestion(storage_dir.clone())?)).await?;
        let (_, value) = upload(
            app.clone(),
            &tokens.a,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 proposition correct".to_vec(),
        )
        .await;
        let task_id = value["document"]["hitl_task_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let (status, corrected) = fetch_json_req(
            app.clone(),
            &tokens.a,
            "POST",
            &format!("/hitl/{task_id}/correct"),
            r#"{"note":"compte corrigé","lines":[
                {"account_code":"601","debit":"1000","credit":"0","line_role":"PRINCIPAL"},
                {"account_code":"4452","debit":"180","credit":"0","line_role":"VAT_INPUT"},
                {"account_code":"401","debit":"0","credit":"1180","line_role":"THIRD_PARTY"}
            ]}"#,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{corrected}");
        assert_eq!(corrected["status"], "POSTED");
        let (_, detail) = fetch_json(app, &tokens.a, &format!("/hitl/{task_id}")).await;
        assert_eq!(detail["lines"][0]["account_code"], "601");
        std::fs::remove_dir_all(storage_dir)?;

        // Rejet -> REJECTED, rien de comptabilisé, second rejet en conflit.
        let storage_dir = test_storage_dir();
        let (app, pool, tokens) =
            test_app_with_ingestion(Some(suggestion_ingestion(storage_dir.clone())?)).await?;
        let (_, value) = upload(
            app.clone(),
            &tokens.a,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 proposition reject".to_vec(),
        )
        .await;
        let document_id = value["document"]["id"].as_str().unwrap().to_owned();
        let task_id = value["document"]["hitl_task_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let (status, rejected) = fetch_json_req(
            app.clone(),
            &tokens.a,
            "POST",
            &format!("/hitl/{task_id}/reject"),
            r#"{"note":"pièce non conforme"}"#,
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(rejected["status"], "REJECTED");
        assert_eq!(
            fetch_json_req(
                app.clone(),
                &tokens.a,
                "POST",
                &format!("/hitl/{task_id}/reject"),
                r#"{"note":"encore"}"#,
            )
            .await?
            .0,
            StatusCode::CONFLICT
        );
        let (_, doc) = fetch_json(app, &tokens.a, &format!("/documents/{document_id}")).await;
        assert_eq!(doc["document"]["status"], "REJECTED");
        let posted: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM journal_entries WHERE document_id = $1 AND status = 'POSTED'",
        )
        .bind(&document_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(posted, 0);
        std::fs::remove_dir_all(storage_dir)?;
        Ok(())
    }

    #[tokio::test]
    async fn proposal_double_submission_creates_one_task_and_refusal_creates_none() -> Result<()> {
        let storage_dir = test_storage_dir();
        let ingestion = suggestion_ingestion(storage_dir.clone())?;
        let stage = ingestion.entry_stage.clone();
        let (app, pool, tokens) = test_app_with_ingestion(Some(ingestion)).await?;
        let bytes = b"%PDF-1.4 proposition double".to_vec();
        let (status, value) = upload(
            app.clone(),
            &tokens.a,
            "/documents",
            "application/pdf",
            bytes.clone(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let document = value["document"].clone();
        // Même fichier ré-envoyé : 409, aucune seconde tâche.
        let (status, _) = upload(
            app.clone(),
            &tokens.a,
            "/documents",
            "application/pdf",
            bytes,
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        // Re-traitement de la même extraction (retry pipeline) : même
        // écriture, même tâche, aucun doublon.
        let payload: Value = serde_json::from_str(INVOICE_EXTRACTION)?;
        let outcome = stage
            .process(
                &pool,
                "tenant-a",
                document["id"].as_str().unwrap(),
                document["extraction_id"].as_str().unwrap(),
                &payload,
                9500,
                core_accounting::CountryCode::Ci,
                core_accounting::TenantHitlSettings {
                    amount_threshold_xof: 1_000_000,
                    confidence_threshold_bp: 8500,
                },
                "2026-01-01T00:00:00Z",
            )
            .await
            .map_err(|_| anyhow::anyhow!("entry stage failed"))?;
        let outcome = outcome.unwrap();
        assert_eq!(outcome.entry_id.as_deref(), document["entry_id"].as_str());
        assert_eq!(
            outcome.hitl_task_id.as_deref(),
            document["hitl_task_id"].as_str()
        );
        let counts: (i64, i64) = (
            sqlx::query_scalar("SELECT COUNT(*) FROM journal_entries WHERE document_id = $1")
                .bind(document["id"].as_str().unwrap())
                .fetch_one(&pool)
                .await?,
            sqlx::query_scalar("SELECT COUNT(*) FROM hitl_tasks WHERE document_id = $1")
                .bind(document["id"].as_str().unwrap())
                .fetch_one(&pool)
                .await?,
        );
        assert_eq!(counts, (1, 1));
        std::fs::remove_dir_all(storage_dir)?;

        // Proposition refusée (totaux incohérents) : dossier BLOCKED
        // en tri (#105), ni écriture ni tâche HITL normale.
        let storage_dir = test_storage_dir();
        let refused = INVOICE_EXTRACTION.replace(r#""total_ttc":1180"#, r#""total_ttc":9999"#);
        let (app, pool, tokens) = test_app_with_ingestion(Some(
            suggestion_ingestion_with_extraction(storage_dir.clone(), &refused)?,
        ))
        .await?;
        let (status, value) = upload(
            app,
            &tokens.a,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 proposition refused".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let document = &value["document"];
        assert_eq!(document["status"], "BLOCKED");
        assert_eq!(document["entry_proposal"]["status"], "REFUSED");
        assert!(document["entry_id"].is_null() && document["hitl_task_id"].is_null());
        assert!(document["blocked_case_id"].is_string());
        let counts: (i64, i64) = (
            sqlx::query_scalar("SELECT COUNT(*) FROM journal_entries WHERE document_id = $1")
                .bind(document["id"].as_str().unwrap())
                .fetch_one(&pool)
                .await?,
            sqlx::query_scalar("SELECT COUNT(*) FROM hitl_tasks WHERE document_id = $1")
                .bind(document["id"].as_str().unwrap())
                .fetch_one(&pool)
                .await?,
        );
        assert_eq!(counts, (0, 0));
        std::fs::remove_dir_all(storage_dir)?;
        Ok(())
    }

    /// Ingestion dont la suggestion choisit un compte absent du plan
    /// comptable embarqué (`699999`) : refus dur `ACCOUNT_UNKNOWN`,
    /// dossier BLOCKED (#105), extraction elle-même valide.
    fn unknown_account_ingestion(storage_dir: PathBuf) -> Result<Ingestion> {
        let mut ingestion = invoice_ingestion(storage_dir);
        ingestion.entry_stage = Arc::new(suggestion_stage_with_catalog(
            "CI",
            r#"{
            "schema_version":1,"verified":true,"verification_note":"fixture only","accounts":[
            {"code":"699999","label":"Compte fictif inconnu","class":6,"normal_balance":"DEBIT","system":"NORMAL","is_postable":true,"source":{"page":"1"}}
            ]}"#,
            "699999",
        )?);
        Ok(ingestion)
    }

    /// Correction à la source (#105) par le chemin produit autorisé
    /// `POST /hitl/{case}/correct-source` : `extractions` est
    /// append-only (triggers 0002/0004) et unique par document
    /// (0016), le payload refusé ne se modifie ni ne se remplace. La
    /// correction porte sur la suggestion d'imputation persistée :
    /// compte inconnu `699999` réimputé en `604`, extraction intacte,
    /// audit `SOURCE_CORRECTED`. Aucun SQL direct de correction.
    async fn correct_suggestion(app: Router, token: &str, case_id: &str) -> Result<Value> {
        let (status, corrected) = fetch_json_req(
            app,
            token,
            "POST",
            &format!("/hitl/{case_id}/correct-source"),
            r#"{"line_ref":"L1","account_code":"604","note":"compte d'achat corrigé"}"#,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{corrected}");
        assert_eq!(corrected["previous_account_code"], "699999");
        assert_eq!(corrected["account_code"], "604");
        Ok(corrected)
    }

    /// #105 phase 4 : tri BLOCKED complet. Refus dur visible en file
    /// sans écriture, approve/correct refusés par l'API, rejet sans
    /// motif refusé, rejeu bloqué sans correction, rejeux concurrents
    /// après correction à la source = une seule proposition liée
    /// PENDING_HITL, zéro POSTED avant décision humaine, isolation
    /// tenant. Puis rejet motivé terminal + rejeu explicite.
    #[tokio::test]
    async fn blocked_proposal_triage_reject_and_replay() -> Result<()> {
        let storage_dir = test_storage_dir();
        let (app, pool, tokens) =
            test_app_with_ingestion(Some(unknown_account_ingestion(storage_dir.clone())?)).await?;
        let (status, value) = upload(
            app.clone(),
            &tokens.a,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 blocked triage".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let document = value["document"].clone();
        assert_eq!(document["status"], "BLOCKED");
        let case_id = document["blocked_case_id"].as_str().unwrap().to_owned();
        let document_id = document["id"].as_str().unwrap().to_owned();
        // Aucune écriture, aucune ligne, aucune tâche normale.
        let counts: (i64, i64, i64) = sqlx::query_as(
            "SELECT (SELECT COUNT(*) FROM journal_entries WHERE document_id = $1), \
                    (SELECT COUNT(*) FROM journal_lines), \
                    (SELECT COUNT(*) FROM hitl_tasks WHERE document_id = $1)",
        )
        .bind(&document_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(counts.0, 0);
        assert_eq!(counts.2, 0);
        // Visible en file et compté, entry_id null.
        let (_, list) = fetch_json(app.clone(), &tokens.a, "/hitl").await;
        let queued = list["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|task| task["id"] == case_id)
            .expect("dossier BLOCKED en file");
        assert_eq!(queued["status"], "BLOCKED");
        assert!(queued["entry_id"].is_null());
        let (_, count) = fetch_json(app.clone(), &tokens.a, "/hitl/count").await;
        assert!(count["count"].as_i64().unwrap() >= 2);
        // Détail : pièce, raisons, entry null, aucune ligne.
        let (status, detail) =
            fetch_json(app.clone(), &tokens.a, &format!("/hitl/{case_id}")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(detail["task"]["status"], "BLOCKED");
        assert_eq!(detail["task"]["document_id"], document_id);
        assert!(detail["entry"].is_null());
        assert_eq!(detail["lines"].as_array().map(Vec::len), Some(0));
        assert_eq!(detail["entry_proposal"]["status"], "REFUSED");
        assert!(!detail["reasons"].as_array().unwrap().is_empty());
        // Contrat #138 sur le détail BLOCKED : extraction_state présent.
        assert_eq!(detail["extraction_state"]["kind"], "V1");
        assert_eq!(detail["extraction_state"]["approvable"], true);
        // Isolation tenant.
        assert_eq!(
            fetch_json(app.clone(), &tokens.b, &format!("/hitl/{case_id}"))
                .await
                .0,
            StatusCode::NOT_FOUND
        );
        // Ni Approuver ni Corriger, même par l'API.
        assert_eq!(
            fetch_json_req(
                app.clone(),
                &tokens.a,
                "POST",
                &format!("/hitl/{case_id}/approve"),
                r#"{"note":"go"}"#,
            )
            .await?
            .0,
            StatusCode::CONFLICT
        );
        assert_eq!(
            fetch_json_req(
                app.clone(),
                &tokens.a,
                "POST",
                &format!("/hitl/{case_id}/correct"),
                r#"{"note":"fix","lines":[
                    {"account_code":"604","debit":"1000","credit":"0","line_role":"PRINCIPAL"},
                    {"account_code":"401","debit":"0","credit":"1000","line_role":"THIRD_PARTY"}]}"#,
            )
            .await?
            .0,
            StatusCode::CONFLICT
        );
        // Rejet sans motif refusé.
        assert_eq!(
            fetch_json_req(
                app.clone(),
                &tokens.a,
                "POST",
                &format!("/hitl/{case_id}/reject"),
                r#"{"note":"  "}"#,
            )
            .await?
            .0,
            StatusCode::BAD_REQUEST
        );
        // Rejeu sans correction : toujours BLOCKED, aucune écriture.
        let (status, replay) = fetch_json_req(
            app.clone(),
            &tokens.a,
            "POST",
            &format!("/hitl/{case_id}/replay"),
            "",
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{replay}");
        assert_eq!(replay["status"], "BLOCKED");
        assert!(replay["entry_id"].is_null());
        let entries: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM journal_entries WHERE document_id = $1")
                .bind(&document_id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(entries, 0);
        // Correction à la source par l'API autorisée : validations
        // (compte inconnu/non imputable/classe interdite/ligne
        // absente), isolation tenant et scope, extraction intacte.
        for body in [
            r#"{"line_ref":"L1","account_code":"699998"}"#,
            r#"{"line_ref":"L1","account_code":"601"}"#,
            r#"{"line_ref":"L1","account_code":"7019"}"#,
            r#"{"line_ref":"L9","account_code":"604"}"#,
        ] {
            assert_eq!(
                fetch_json_req(
                    app.clone(),
                    &tokens.a,
                    "POST",
                    &format!("/hitl/{case_id}/correct-source"),
                    body,
                )
                .await?
                .0,
                StatusCode::BAD_REQUEST,
                "{body}"
            );
        }
        assert_eq!(
            fetch_json_req(
                app.clone(),
                &tokens.b,
                "POST",
                &format!("/hitl/{case_id}/correct-source"),
                r#"{"line_ref":"L1","account_code":"604"}"#,
            )
            .await?
            .0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            fetch_json_req(
                app.clone(),
                &tokens.read_a,
                "POST",
                &format!("/hitl/{case_id}/correct-source"),
                r#"{"line_ref":"L1","account_code":"604"}"#,
            )
            .await?
            .0,
            StatusCode::FORBIDDEN
        );
        let (_, before) = fetch_json(app.clone(), &tokens.a, &format!("/hitl/{case_id}")).await;
        correct_suggestion(app.clone(), &tokens.a, &case_id).await?;
        let (_, after) = fetch_json(app.clone(), &tokens.a, &format!("/hitl/{case_id}")).await;
        assert_eq!(before["extraction"], after["extraction"], "brut OCR intact");
        assert_eq!(
            after["imputation_suggestion"]["output"]["decisions"][0]["selected_account"],
            "604"
        );
        assert!(
            after["entry"].is_null(),
            "correction sans écriture fabriquée"
        );
        // Rejeux concurrents : une seule proposition liée.
        let uri = format!("/hitl/{case_id}/replay");
        let (first, second) = tokio::join!(
            fetch_json_req(app.clone(), &tokens.a, "POST", &uri, ""),
            fetch_json_req(app.clone(), &tokens.a, "POST", &uri, ""),
        );
        let (first, second) = (first?, second?);
        assert_eq!(first.0, StatusCode::OK, "{}", first.1);
        assert_eq!(second.0, StatusCode::OK, "{}", second.1);
        assert_eq!(first.1["status"], "PENDING_HITL");
        assert_eq!(first.1["entry_id"], second.1["entry_id"]);
        assert_eq!(first.1["linked_task_id"], second.1["linked_task_id"]);
        assert_ne!(
            first.1["created"], second.1["created"],
            "un seul rejeu crée/notifie, l'autre renvoie la liaison"
        );
        let linked_task = first.1["linked_task_id"].as_str().unwrap().to_owned();
        // Rejeu séquentiel : même liaison, aucun doublon.
        let (_, replay) = fetch_json_req(app.clone(), &tokens.a, "POST", &uri, "").await?;
        assert_eq!(replay["linked_task_id"], linked_task);
        assert_eq!(replay["status"], "PENDING_HITL");
        assert_eq!(replay["created"], false, "rejeu répété sans renotification");
        let counts: (i64, i64, i64) = sqlx::query_as(
            "SELECT (SELECT COUNT(*) FROM journal_entries WHERE document_id = $1), \
                    (SELECT COUNT(*) FROM hitl_tasks WHERE document_id = $1), \
                    (SELECT COUNT(*) FROM journal_entries \
                      WHERE document_id = $1 AND status = 'POSTED')",
        )
        .bind(&document_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(counts, (1, 1, 0), "une proposition liée, zéro POSTED");
        // Dossier initial conservé, résolu, lié ; audit complet.
        let (_, detail) = fetch_json(app.clone(), &tokens.a, &format!("/hitl/{case_id}")).await;
        assert_eq!(detail["task"]["status"], "RESOLVED");
        assert_eq!(detail["task"]["linked_task_id"], linked_task);
        assert_eq!(detail["entry"]["status"], "PENDING_HITL");
        let (_, audit) =
            fetch_json(app.clone(), &tokens.a, &format!("/hitl/{case_id}/audit")).await;
        let actions: Vec<&str> = audit["entries"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|entry| entry["action"].as_str())
            .collect();
        assert_eq!(
            actions,
            [
                "SEND_TO_BLOCKED",
                "REPLAY_BLOCKED",
                "SOURCE_CORRECTED",
                "REPLAY_SUCCEEDED"
            ]
        );
        // Décision humaine sur la proposition liée seulement.
        let (status, approved) = fetch_json_req(
            app.clone(),
            &tokens.a,
            "POST",
            &format!("/hitl/{linked_task}/approve"),
            r#"{"note":"validée"}"#,
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(approved["status"], "POSTED");
        // Rejeu répété après approbation : statut réel POSTED,
        // pas PENDING_HITL, et aucune renotification.
        let (_, replay) = fetch_json_req(app.clone(), &tokens.a, "POST", &uri, "").await?;
        assert_eq!(replay["status"], "POSTED");
        assert_eq!(replay["created"], false);
        assert_eq!(replay["linked_task_id"], linked_task);
        std::fs::remove_dir_all(storage_dir)?;

        // Rejet motivé : terminal, audité, sans comptabilisation ;
        // seul le rejeu explicite après correction crée la suite.
        let storage_dir = test_storage_dir();
        let (app, pool, tokens) =
            test_app_with_ingestion(Some(unknown_account_ingestion(storage_dir.clone())?)).await?;
        let (_, value) = upload(
            app.clone(),
            &tokens.a,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 blocked reject".to_vec(),
        )
        .await;
        let case_id = value["document"]["blocked_case_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let document_id = value["document"]["id"].as_str().unwrap().to_owned();
        let (status, rejected) = fetch_json_req(
            app.clone(),
            &tokens.a,
            "POST",
            &format!("/hitl/{case_id}/reject"),
            r#"{"note":"pièce illisible, à redemander"}"#,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{rejected}");
        assert_eq!(rejected["status"], "REJECTED");
        assert!(rejected["entry_id"].is_null());
        // Terminal : second rejet et approbation refusés, hors file.
        assert_eq!(
            fetch_json_req(
                app.clone(),
                &tokens.a,
                "POST",
                &format!("/hitl/{case_id}/reject"),
                r#"{"note":"encore"}"#,
            )
            .await?
            .0,
            StatusCode::CONFLICT
        );
        assert_eq!(
            fetch_json_req(
                app.clone(),
                &tokens.a,
                "POST",
                &format!("/hitl/{case_id}/approve"),
                r#"{"note":"go"}"#,
            )
            .await?
            .0,
            StatusCode::CONFLICT
        );
        let (_, list) = fetch_json(app.clone(), &tokens.a, "/hitl").await;
        assert!(!list["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|task| task["id"] == case_id));
        let (_, audit) =
            fetch_json(app.clone(), &tokens.a, &format!("/hitl/{case_id}/audit")).await;
        let reject_entry = audit["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["action"] == "REJECT_BLOCKED")
            .expect("rejet audité");
        assert_eq!(
            reject_entry["detail"]["note"],
            "pièce illisible, à redemander"
        );
        assert!(reject_entry["actor"].is_string() && reject_entry["at"].is_string());
        let posted: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM journal_entries WHERE document_id = $1 AND status = 'POSTED'",
        )
        .bind(&document_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(posted, 0);
        // Rejeu infructueux sur dossier rejeté : renvoie REJECTED,
        // n'annonce pas un retour à BLOCKED, aucune écriture.
        let (status, replay) = fetch_json_req(
            app.clone(),
            &tokens.a,
            "POST",
            &format!("/hitl/{case_id}/replay"),
            "",
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{replay}");
        assert_eq!(replay["status"], "REJECTED");
        assert_eq!(replay["created"], false);
        assert!(replay["entry_id"].is_null());
        // Correction à la source par l'API + rejeu explicite : suite
        // liée, dossier rejeté conservé tel quel.
        correct_suggestion(app.clone(), &tokens.a, &case_id).await?;
        let (status, replay) = fetch_json_req(
            app.clone(),
            &tokens.a,
            "POST",
            &format!("/hitl/{case_id}/replay"),
            "",
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{replay}");
        assert_eq!(replay["status"], "PENDING_HITL");
        let (_, detail) = fetch_json(app.clone(), &tokens.a, &format!("/hitl/{case_id}")).await;
        assert_eq!(detail["task"]["status"], "REJECTED");
        assert_eq!(
            detail["task"]["resolution_note"],
            "pièce illisible, à redemander"
        );
        assert_eq!(detail["entry"]["status"], "PENDING_HITL");
        // Rejet de la tâche liée puis rejeu répété : statut réel
        // REJECTED de l'écriture, sans renotification ni doublon.
        let linked_task = replay["linked_task_id"].as_str().unwrap().to_owned();
        let (status, rejected) = fetch_json_req(
            app.clone(),
            &tokens.a,
            "POST",
            &format!("/hitl/{linked_task}/reject"),
            r#"{"note":"non retenue"}"#,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{rejected}");
        let (_, replay) = fetch_json_req(
            app.clone(),
            &tokens.a,
            "POST",
            &format!("/hitl/{case_id}/replay"),
            "",
        )
        .await?;
        assert_eq!(replay["status"], "REJECTED");
        assert_eq!(replay["created"], false);
        assert_eq!(replay["linked_task_id"], linked_task);
        std::fs::remove_dir_all(storage_dir)?;
        Ok(())
    }

    /// #105 x #138 (rebase) : refus dur sur extraction v2 = dossier
    /// BLOCKED avec description/date lues dans l'enveloppe v2,
    /// détail au contrat extraction_state, correction à la source
    /// sur ligne v2, rejeu sur enveloppe consommateur = une seule
    /// proposition liée approuvable (contexte fiscal v2 complet),
    /// zéro POSTED avant décision humaine.
    #[tokio::test]
    async fn blocked_v2_triage_correct_source_and_replay() -> Result<()> {
        let resolver = tg_v2_resolver()?;
        let mut payload = v2_fixture("invoice");
        payload["document"]["issue_date"] = json!("2026-01-05");
        payload["document"]["due_date"] = json!("2026-02-05");
        let storage_dir = test_storage_dir();
        let mut ingestion = invoice_ingestion(storage_dir.clone());
        ingestion.gemini = Arc::new(CapturingGemini {
            response: payload.to_string(),
            calls: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            last_schema: Arc::new(std::sync::Mutex::new(String::new())),
            last_prompt: Arc::new(std::sync::Mutex::new(String::new())),
        });
        ingestion.entry_stage = Arc::new(
            suggestion_stage_with_catalog(
                "TG",
                r#"{"schema_version":1,"verified":true,"verification_note":"fixture only","accounts":[
                {"code":"699999","label":"Compte fictif inconnu","class":6,"normal_balance":"DEBIT","system":"NORMAL","is_postable":true,"source":{"page":"1"}}
                ]}"#,
                "699999",
            )?
            .with_pack_resolver(resolver.clone()),
        );
        let ingestion = ingestion
            .with_pack_resolver(resolver.clone())
            .with_extraction_version(crate::ingestion::ExtractionVersion::V2);
        let (app, pool, tokens) = test_app_with_ingestion_and_cors(
            Some(ingestion),
            Vec::new(),
            Some((*resolver).clone()),
        )
        .await?;
        let (status, value) = upload(
            app.clone(),
            &tokens.b,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 blocked v2".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{value}");
        let document = value["document"].clone();
        assert_eq!(document["status"], "BLOCKED", "{document}");
        let case_id = document["blocked_case_id"].as_str().unwrap().to_owned();
        let document_id = document["id"].as_str().unwrap().to_owned();
        // Description/date du dossier lues dans l'enveloppe v2.
        let (description, entry_date): (String, Option<String>) = sqlx::query_as(
            "SELECT description, entry_date FROM proposal_blocked_cases WHERE id = $1",
        )
        .bind(&case_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(
            description,
            "Facture fournisseur Fournisseur Fictif TG V2 FACT-FICTIVE-TG-V2-001"
        );
        assert_eq!(entry_date.as_deref(), Some("2026-01-05"));
        // Détail BLOCKED au contrat #138, sans écriture.
        let (status, detail) =
            fetch_json(app.clone(), &tokens.b, &format!("/hitl/{case_id}")).await;
        assert_eq!(status, StatusCode::OK, "{detail}");
        assert_eq!(detail["task"]["status"], "BLOCKED");
        assert!(detail["entry"].is_null());
        assert_eq!(detail["extraction"]["extraction_schema_version"], "2");
        assert_eq!(detail["extraction_state"]["kind"], "V2");
        assert_eq!(detail["extraction_state"]["approvable"], true);
        assert_eq!(
            fetch_json_req(
                app.clone(),
                &tokens.b,
                "POST",
                &format!("/hitl/{case_id}/approve"),
                r#"{"note":"go"}"#,
            )
            .await?
            .0,
            StatusCode::CONFLICT
        );
        // Rejeu sans correction : toujours BLOCKED (vraie évaluation v2).
        let (status, replay) = fetch_json_req(
            app.clone(),
            &tokens.b,
            "POST",
            &format!("/hitl/{case_id}/replay"),
            "",
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{replay}");
        assert_eq!(replay["status"], "BLOCKED");
        assert!(replay["entry_id"].is_null());
        // Correction à la source sur la ligne v2, puis rejeu.
        let (status, corrected) = fetch_json_req(
            app.clone(),
            &tokens.b,
            "POST",
            &format!("/hitl/{case_id}/correct-source"),
            r#"{"line_ref":"L1","account_code":"611","note":"transport"}"#,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{corrected}");
        assert_eq!(corrected["previous_account_code"], "699999");
        let (status, replay) = fetch_json_req(
            app.clone(),
            &tokens.b,
            "POST",
            &format!("/hitl/{case_id}/replay"),
            "",
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{replay}");
        assert_eq!(replay["status"], "PENDING_HITL");
        assert_eq!(replay["created"], true);
        let linked_task = replay["linked_task_id"].as_str().unwrap().to_owned();
        let counts: (i64, i64, i64) = sqlx::query_as(
            "SELECT (SELECT COUNT(*) FROM journal_entries WHERE document_id = $1), \
                    (SELECT COUNT(*) FROM hitl_tasks WHERE document_id = $1), \
                    (SELECT COUNT(*) FROM journal_entries \
                      WHERE document_id = $1 AND status = 'POSTED')",
        )
        .bind(&document_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(counts, (1, 1, 0), "une proposition liée, zéro POSTED");
        // Détail dossier résolu + détail tâche liée : extraction_state
        // V2 approuvable des deux côtés (contexte fiscal v2 complet).
        let (_, detail) = fetch_json(app.clone(), &tokens.b, &format!("/hitl/{case_id}")).await;
        assert_eq!(detail["task"]["status"], "RESOLVED");
        assert_eq!(detail["entry"]["status"], "PENDING_HITL");
        assert_eq!(detail["entry"]["entry_date"], "2026-01-05");
        assert_eq!(detail["extraction_state"]["kind"], "V2");
        assert_eq!(detail["extraction_state"]["approvable"], true);
        let (_, detail) = fetch_json(app.clone(), &tokens.b, &format!("/hitl/{linked_task}")).await;
        assert_eq!(detail["extraction_state"]["approvable"], true);
        // Décision humaine seulement.
        let (status, approved) = fetch_json_req(
            app.clone(),
            &tokens.b,
            "POST",
            &format!("/hitl/{linked_task}/approve"),
            r#"{"note":"validée"}"#,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{approved}");
        assert_eq!(approved["status"], "POSTED");
        std::fs::remove_dir_all(storage_dir)?;
        Ok(())
    }

    /// Dossier BLOCKED v2 fictif (compte inconnu 699999), même
    /// montage que `blocked_v2_triage_correct_source_and_replay`,
    /// avec l'état applicatif pour observer les notifications.
    async fn blocked_v2_case() -> Result<(
        Router,
        AnyPool,
        TestTokens,
        AppState,
        String,
        String,
        PathBuf,
    )> {
        let resolver = tg_v2_resolver()?;
        let mut payload = v2_fixture("invoice");
        payload["document"]["issue_date"] = json!("2026-01-05");
        payload["document"]["due_date"] = json!("2026-02-05");
        let storage_dir = test_storage_dir();
        let mut ingestion = invoice_ingestion(storage_dir.clone());
        ingestion.gemini = Arc::new(CapturingGemini {
            response: payload.to_string(),
            calls: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            last_schema: Arc::new(std::sync::Mutex::new(String::new())),
            last_prompt: Arc::new(std::sync::Mutex::new(String::new())),
        });
        ingestion.entry_stage = Arc::new(
            suggestion_stage_with_catalog(
                "TG",
                r#"{"schema_version":1,"verified":true,"verification_note":"fixture only","accounts":[
                {"code":"699999","label":"Compte fictif inconnu","class":6,"normal_balance":"DEBIT","system":"NORMAL","is_postable":true,"source":{"page":"1"}}
                ]}"#,
                "699999",
            )?
            .with_pack_resolver(resolver.clone()),
        );
        let ingestion = ingestion
            .with_pack_resolver(resolver.clone())
            .with_extraction_version(crate::ingestion::ExtractionVersion::V2);
        let (app, pool, tokens, state) = test_app_with_ingestion_and_cors_state(
            Some(ingestion),
            Vec::new(),
            Some((*resolver).clone()),
        )
        .await?;
        let (status, value) = upload(
            app.clone(),
            &tokens.b,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 blocked v2 guard".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{value}");
        assert_eq!(value["document"]["status"], "BLOCKED", "{value}");
        let case_id = value["document"]["blocked_case_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let document_id = value["document"]["id"].as_str().unwrap().to_owned();
        Ok((app, pool, tokens, state, case_id, document_id, storage_dir))
    }

    /// #105, revue Instinct (rebase) point 1 : le rejeu v2 applique
    /// la garde #138 avant de créer/lier. Provenance fragments
    /// divergente en base (simulation d'un état persisté corrompu,
    /// pas une correction) : détail invalide, correction à la
    /// source refusée 409, puis après restauration + correction
    /// produit + nouvelle divergence, rejeu refusé 409 explicite —
    /// dossier BLOCKED intact, motifs d'origine inchangés, aucune
    /// écriture, tâche ni notification. Même preuve pour un
    /// brut/normalisé incohérents.
    #[tokio::test]
    async fn blocked_v2_replay_refuses_divergent_provenance_and_incoherent_normalized() -> Result<()>
    {
        for corrupt in ["fragment", "incoherent"] {
            let (app, pool, tokens, state, case_id, document_id, storage_dir) =
                blocked_v2_case().await?;
            let mut notifications = state.subscribe_pending_hitl();
            let original_normalized: String = sqlx::query_scalar(
                "SELECT normalized_json FROM extraction_normalized_v2 \
                 WHERE tenant_id = 'tenant-b'",
            )
            .fetch_one(&pool)
            .await?;
            let original_refusals: String = sqlx::query_scalar(
                "SELECT refusals_json FROM proposal_blocked_cases WHERE id = $1",
            )
            .bind(&case_id)
            .fetch_one(&pool)
            .await?;
            let mut corrupted: Value = serde_json::from_str(&original_normalized)?;
            match corrupt {
                "fragment" => {
                    corrupted["extraction_v2_pack_provenance"]["content_hash"] =
                        json!("sha256:divergent");
                }
                _ => {
                    corrupted["extraction"]["parties"]["supplier"]["legal_name"] =
                        json!("Fournisseur Divergent");
                }
            }
            let corrupt_db = |pool: AnyPool, value: String| async move {
                sqlx::query(
                    "UPDATE extraction_normalized_v2 SET normalized_json = $1 \
                     WHERE tenant_id = 'tenant-b'",
                )
                .bind(value)
                .execute(&pool)
                .await
            };
            corrupt_db(pool.clone(), corrupted.to_string()).await?;
            // Détail : même garde, extraction déclarée invalide.
            let (_, detail) = fetch_json(app.clone(), &tokens.b, &format!("/hitl/{case_id}")).await;
            assert_eq!(detail["extraction_state"]["approvable"], false, "{detail}");
            // Correction à la source alignée sur la même garde : 409,
            // suggestion inchangée.
            let (status, refused) = fetch_json_req(
                app.clone(),
                &tokens.b,
                "POST",
                &format!("/hitl/{case_id}/correct-source"),
                r#"{"line_ref":"L1","account_code":"611"}"#,
            )
            .await?;
            assert_eq!(status, StatusCode::CONFLICT, "{corrupt}: {refused}");
            let (_, detail) = fetch_json(app.clone(), &tokens.b, &format!("/hitl/{case_id}")).await;
            assert_eq!(
                detail["imputation_suggestion"]["output"]["decisions"][0]["selected_account"],
                "699999"
            );
            // Restauration, correction produit, puis divergence à
            // nouveau : le rejeu refuse avant création/liaison.
            corrupt_db(pool.clone(), original_normalized.clone()).await?;
            let (status, corrected) = fetch_json_req(
                app.clone(),
                &tokens.b,
                "POST",
                &format!("/hitl/{case_id}/correct-source"),
                r#"{"line_ref":"L1","account_code":"611","note":"transport"}"#,
            )
            .await?;
            assert_eq!(status, StatusCode::OK, "{corrected}");
            corrupt_db(pool.clone(), corrupted.to_string()).await?;
            let (status, refused) = fetch_json_req(
                app.clone(),
                &tokens.b,
                "POST",
                &format!("/hitl/{case_id}/replay"),
                "",
            )
            .await?;
            assert_eq!(status, StatusCode::CONFLICT, "{corrupt}: {refused}");
            assert!(
                refused.to_string().contains("extraction v2 invalide"),
                "{corrupt}: {refused}"
            );
            // Dossier intact : BLOCKED, motifs d'origine, non lié.
            let (case_status, refusals_json, linked): (String, String, Option<String>) =
                sqlx::query_as(
                    "SELECT status, refusals_json, linked_entry_id \
                     FROM proposal_blocked_cases WHERE id = $1",
                )
                .bind(&case_id)
                .fetch_one(&pool)
                .await?;
            assert_eq!(case_status, "BLOCKED", "{corrupt}");
            assert_eq!(refusals_json, original_refusals, "{corrupt}");
            assert!(linked.is_none(), "{corrupt}");
            let counts: (i64, i64, i64) = sqlx::query_as(
                "SELECT (SELECT COUNT(*) FROM journal_entries WHERE document_id = $1), \
                        (SELECT COUNT(*) FROM hitl_tasks WHERE document_id = $1), \
                        (SELECT COUNT(*) FROM audit_log WHERE entity_id = $2 \
                           AND action = 'REPLAY_SUCCEEDED')",
            )
            .bind(&document_id)
            .bind(&case_id)
            .fetch_one(&pool)
            .await?;
            assert_eq!(counts, (0, 0, 0), "{corrupt} : rien de créé");
            assert!(
                notifications.try_recv().is_err(),
                "{corrupt} : aucune notification"
            );
            std::fs::remove_dir_all(storage_dir)?;
        }
        Ok(())
    }

    /// #105, revue Instinct sur `7422dc7` : en récupération
    /// (écriture v2 déjà créée mais non liée au dossier), le rejeu
    /// valide le contexte fiscal réellement persisté sur cette
    /// écriture, NULL inclus, avant de la lier — pas un contexte
    /// neuf calculé. Contexte divergent ou absent : 409 explicite,
    /// dossier BLOCKED et motifs d'origine inchangés, pas de
    /// liaison, pas d'audit `REPLAY_SUCCEEDED` supplémentaire, pas
    /// de notification, aucun doublon ; après restauration du
    /// contexte, la même récupération lie la même écriture.
    /// Contexte persisté valide : récupération nominale liée,
    /// approuvable, POSTED seulement après décision humaine.
    #[tokio::test]
    async fn blocked_v2_recovery_validates_persisted_tax_context_before_linking() -> Result<()> {
        for persisted in ["divergent", "null", "valid"] {
            let (app, pool, tokens, state, case_id, document_id, storage_dir) =
                blocked_v2_case().await?;
            let mut notifications = state.subscribe_pending_hitl();
            let original_refusals: String = sqlx::query_scalar(
                "SELECT refusals_json FROM proposal_blocked_cases WHERE id = $1",
            )
            .bind(&case_id)
            .fetch_one(&pool)
            .await?;
            // Correction produit puis rejeu nominal : écriture et
            // tâche créées et liées, contexte v2 persisté.
            let (status, corrected) = fetch_json_req(
                app.clone(),
                &tokens.b,
                "POST",
                &format!("/hitl/{case_id}/correct-source"),
                r#"{"line_ref":"L1","account_code":"611","note":"transport"}"#,
            )
            .await?;
            assert_eq!(status, StatusCode::OK, "{persisted}: {corrected}");
            let (status, replay) = fetch_json_req(
                app.clone(),
                &tokens.b,
                "POST",
                &format!("/hitl/{case_id}/replay"),
                "",
            )
            .await?;
            assert_eq!(status, StatusCode::OK, "{persisted}: {replay}");
            assert_eq!(replay["status"], "PENDING_HITL", "{persisted}");
            let entry_id = replay["entry_id"].as_str().unwrap().to_owned();
            let linked_task = replay["linked_task_id"].as_str().unwrap().to_owned();
            assert_eq!(notifications.recv().await?.task_id, linked_task);
            let original_context: Option<String> =
                sqlx::query_scalar("SELECT tax_context_json FROM journal_entries WHERE id = $1")
                    .bind(&entry_id)
                    .fetch_one(&pool)
                    .await?;
            assert!(original_context.is_some(), "{persisted}");
            // Simulation de la récupération : écriture et tâche
            // existent, dossier revenu BLOCKED non lié (arrêt de
            // l'ancien rejeu entre création et liaison).
            sqlx::query(
                "UPDATE proposal_blocked_cases \
                 SET status = 'BLOCKED', linked_entry_id = NULL, \
                     linked_task_id = NULL, resolved_by = NULL, \
                     resolved_at = NULL \
                 WHERE id = $1",
            )
            .bind(&case_id)
            .execute(&pool)
            .await?;
            // État persisté simulé sur l'écriture à lier.
            match persisted {
                "divergent" => {
                    let mut context: Value =
                        serde_json::from_str(original_context.as_deref().unwrap())?;
                    context["content_hash"] = json!("sha256:divergent");
                    sqlx::query("UPDATE journal_entries SET tax_context_json = $1 WHERE id = $2")
                        .bind(context.to_string())
                        .bind(&entry_id)
                        .execute(&pool)
                        .await?;
                }
                "null" => {
                    sqlx::query("UPDATE journal_entries SET tax_context_json = NULL WHERE id = $1")
                        .bind(&entry_id)
                        .execute(&pool)
                        .await?;
                }
                _ => {}
            }
            let (status, replay) = fetch_json_req(
                app.clone(),
                &tokens.b,
                "POST",
                &format!("/hitl/{case_id}/replay"),
                "",
            )
            .await?;
            if persisted == "valid" {
                // Récupération nominale : même écriture liée, pas de
                // doublon, notification de la tâche liée.
                assert_eq!(status, StatusCode::OK, "{replay}");
                assert_eq!(replay["status"], "PENDING_HITL");
                assert_eq!(replay["entry_id"], entry_id);
                assert_eq!(replay["linked_task_id"], linked_task);
                assert_eq!(notifications.recv().await?.task_id, linked_task);
            } else {
                assert_eq!(status, StatusCode::CONFLICT, "{persisted}: {replay}");
                assert!(
                    replay.to_string().contains("extraction v2 invalide"),
                    "{persisted}: {replay}"
                );
                // Dossier intact : BLOCKED, motifs d'origine, non lié.
                let (case_status, refusals_json, linked): (String, String, Option<String>) =
                    sqlx::query_as(
                        "SELECT status, refusals_json, linked_entry_id \
                         FROM proposal_blocked_cases WHERE id = $1",
                    )
                    .bind(&case_id)
                    .fetch_one(&pool)
                    .await?;
                assert_eq!(case_status, "BLOCKED", "{persisted}");
                assert_eq!(refusals_json, original_refusals, "{persisted}");
                assert!(linked.is_none(), "{persisted}");
                assert!(
                    notifications.try_recv().is_err(),
                    "{persisted} : aucune notification"
                );
                // Restauration du contexte persisté : la même
                // récupération réussit ensuite, dossier non coincé.
                sqlx::query("UPDATE journal_entries SET tax_context_json = $1 WHERE id = $2")
                    .bind(&original_context)
                    .bind(&entry_id)
                    .execute(&pool)
                    .await?;
                let (status, replay) = fetch_json_req(
                    app.clone(),
                    &tokens.b,
                    "POST",
                    &format!("/hitl/{case_id}/replay"),
                    "",
                )
                .await?;
                assert_eq!(status, StatusCode::OK, "{persisted}: {replay}");
                assert_eq!(replay["entry_id"], entry_id, "{persisted}");
                assert_eq!(replay["linked_task_id"], linked_task, "{persisted}");
                assert_eq!(notifications.recv().await?.task_id, linked_task);
            }
            // Une seule écriture, une seule tâche, zéro POSTED avant
            // décision ; audits REPLAY_SUCCEEDED : création initiale
            // + liaison de récupération réussie, jamais le refus.
            let counts: (i64, i64, i64, i64) = sqlx::query_as(
                "SELECT (SELECT COUNT(*) FROM journal_entries WHERE document_id = $1), \
                        (SELECT COUNT(*) FROM hitl_tasks WHERE document_id = $1), \
                        (SELECT COUNT(*) FROM journal_entries \
                           WHERE document_id = $1 AND status = 'POSTED'), \
                        (SELECT COUNT(*) FROM audit_log WHERE entity_id = $2 \
                           AND action = 'REPLAY_SUCCEEDED')",
            )
            .bind(&document_id)
            .bind(&case_id)
            .fetch_one(&pool)
            .await?;
            assert_eq!(counts, (1, 1, 0, 2), "{persisted}");
            let (_, detail) =
                fetch_json(app.clone(), &tokens.b, &format!("/hitl/{linked_task}")).await;
            assert_eq!(
                detail["extraction_state"]["approvable"], true,
                "{persisted}"
            );
            let (status, approved) = fetch_json_req(
                app.clone(),
                &tokens.b,
                "POST",
                &format!("/hitl/{linked_task}/approve"),
                r#"{"note":"validée"}"#,
            )
            .await?;
            assert_eq!(status, StatusCode::OK, "{persisted}: {approved}");
            assert_eq!(approved["status"], "POSTED", "{persisted}");
            std::fs::remove_dir_all(storage_dir)?;
        }
        Ok(())
    }

    /// #105, revue Instinct (rebase) point 2, côté rejeu : une
    /// abstention seule au rejeu est explicite (`abstention_only`),
    /// sans remplacer les motifs durs d'origine du dossier, sans
    /// écriture et sans rouvrir un dossier rejeté.
    #[tokio::test]
    async fn blocked_replay_abstention_only_keeps_original_hard_refusals() -> Result<()> {
        let storage_dir = test_storage_dir();
        let (app, pool, tokens) =
            test_app_with_ingestion(Some(unknown_account_ingestion(storage_dir.clone())?)).await?;
        let (_, value) = upload(
            app.clone(),
            &tokens.a,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 blocked abstention replay".to_vec(),
        )
        .await;
        let case_id = value["document"]["blocked_case_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let document_id = value["document"]["id"].as_str().unwrap().to_owned();
        let original_refusals: String =
            sqlx::query_scalar("SELECT refusals_json FROM proposal_blocked_cases WHERE id = $1")
                .bind(&case_id)
                .fetch_one(&pool)
                .await?;
        assert!(original_refusals.contains("ACCOUNT_UNKNOWN"));
        // Le modèle s'abstient désormais (état persisté simulé) :
        // compte non sélectionné, montants valides.
        let output: String = sqlx::query_scalar(
            "SELECT output_json FROM document_imputation_suggestions \
             WHERE tenant_id = 'tenant-a'",
        )
        .fetch_one(&pool)
        .await?;
        let mut output: Value = serde_json::from_str(&output)?;
        output["decisions"][0]["selected_account"] = Value::Null;
        sqlx::query(
            "UPDATE document_imputation_suggestions SET output_json = $1 \
             WHERE tenant_id = 'tenant-a'",
        )
        .bind(output.to_string())
        .execute(&pool)
        .await?;
        let (status, replay) = fetch_json_req(
            app.clone(),
            &tokens.a,
            "POST",
            &format!("/hitl/{case_id}/replay"),
            "",
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{replay}");
        assert_eq!(replay["status"], "BLOCKED");
        assert_eq!(replay["hard_block"], false);
        assert_eq!(replay["abstention_only"], true);
        assert_eq!(replay["refusals"][0]["code"], "ACCOUNT_NOT_SELECTED");
        assert!(replay["entry_id"].is_null());
        // Motifs d'origine conservés sur le dossier affiché.
        let refusals_json: String =
            sqlx::query_scalar("SELECT refusals_json FROM proposal_blocked_cases WHERE id = $1")
                .bind(&case_id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(refusals_json, original_refusals);
        let (_, detail) = fetch_json(app.clone(), &tokens.a, &format!("/hitl/{case_id}")).await;
        assert_eq!(
            detail["entry_proposal"]["refusals"][0]["code"],
            "ACCOUNT_UNKNOWN"
        );
        // Rejet motivé, puis rejeu abstention : REJECTED conservé,
        // jamais rouvert, aucune écriture.
        let (status, _) = fetch_json_req(
            app.clone(),
            &tokens.a,
            "POST",
            &format!("/hitl/{case_id}/reject"),
            r#"{"note":"à redemander"}"#,
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        let (status, replay) = fetch_json_req(
            app.clone(),
            &tokens.a,
            "POST",
            &format!("/hitl/{case_id}/replay"),
            "",
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{replay}");
        assert_eq!(replay["status"], "REJECTED");
        assert_eq!(replay["abstention_only"], true);
        let entries: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM journal_entries WHERE document_id = $1")
                .bind(&document_id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(entries, 0);
        std::fs::remove_dir_all(storage_dir)?;
        Ok(())
    }

    /// #105, revue Instinct (rebase) point 2, côté ingestion :
    /// abstention sur une ligne au HT illisible = refus dur, dossier
    /// BLOCKED créé (la vraie abstention seule, HT lisible, reste
    /// EXTRACTED sans dossier : test existant ci-dessus).
    #[tokio::test]
    async fn abstention_with_unreadable_amount_creates_blocked_case() -> Result<()> {
        let extraction = INVOICE_EXTRACTION.replace(
            r#"{"line_ref":"L1","description":"Service","amount_ht":1000,"vat_rate_printed_pct":18,
        "vat_amount":180,"amount_ttc":1180,"confidence_bp":9500}"#,
            r#"{"line_ref":"L1","description":"Service","amount_ht":1000,"vat_rate_printed_pct":18,
        "vat_amount":180,"amount_ttc":1180,"confidence_bp":9500},
        {"line_ref":"L2","description":"Illisible","amount_ht":null,"vat_rate_printed_pct":null,
        "vat_amount":null,"amount_ttc":null,"confidence_bp":9500}"#,
        );
        assert_ne!(extraction, INVOICE_EXTRACTION);
        let storage_dir = test_storage_dir();
        let mut ingestion = invoice_ingestion(storage_dir.clone());
        ingestion.gemini = Arc::new(MockGemini {
            response: extraction,
        });
        ingestion.entry_stage = Arc::new(suggestion_stage_with_choice(
            "CI",
            r#"{
            "schema_version":1,"verified":true,"verification_note":"fixture only","accounts":[
            {"code":"604","label":"Achats fictifs","class":6,"normal_balance":"DEBIT","system":"NORMAL","is_postable":true,"source":{"page":"1"}}
            ]}"#,
            "604",
            None,
            9999,
        )?);
        let (app, pool, tokens) = test_app_with_ingestion(Some(ingestion)).await?;
        let (status, value) = upload(
            app,
            &tokens.a,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 abstention montant illisible".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{value}");
        let document = &value["document"];
        assert_eq!(document["status"], "BLOCKED", "{document}");
        assert!(document["blocked_case_id"].is_string());
        assert!(document["entry_id"].is_null() && document["hitl_task_id"].is_null());
        let codes: Vec<&str> = document["entry_proposal"]["refusals"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|refusal| refusal["code"].as_str())
            .collect();
        assert!(codes.contains(&"ACCOUNT_NOT_SELECTED"), "{codes:?}");
        assert!(codes.contains(&"LINE_AMOUNT_MISSING"), "{codes:?}");
        let cases: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM proposal_blocked_cases")
            .fetch_one(&pool)
            .await?;
        assert_eq!(cases, 1);
        std::fs::remove_dir_all(storage_dir)?;
        Ok(())
    }

    /// #105 revue Instinct, point 1 : rejeu atomique. Échec injecté
    /// après création écriture/tâche, avant liaison, dans la
    /// transaction : rollback complet (aucune écriture, tâche,
    /// liaison ni audit REPLAY_SUCCEEDED, dossier toujours BLOCKED
    /// sans claim), puis relance sûre sur la même base = une seule
    /// proposition liée. Notification : exactement une, au rejeu qui
    /// crée ; le rejeu répété ne renotifie pas.
    #[tokio::test]
    async fn blocked_replay_failure_before_link_rolls_back_and_retry_succeeds() -> Result<()> {
        let storage_dir = test_storage_dir();
        let (app, pool, tokens, state) =
            test_app_with_ingestion_state(Some(unknown_account_ingestion(storage_dir.clone())?))
                .await?;
        let mut notifications = state.subscribe_pending_hitl();
        let (_, value) = upload(
            app.clone(),
            &tokens.a,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 blocked atomic replay".to_vec(),
        )
        .await;
        let case_id = value["document"]["blocked_case_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let document_id = value["document"]["id"].as_str().unwrap().to_owned();
        // Notification du dossier BLOCKED à l'ingestion.
        assert_eq!(notifications.recv().await?.task_id, case_id);
        correct_suggestion(app.clone(), &tokens.a, &case_id).await?;
        // Échec avant liaison : rien ne doit subsister.
        let failed = ingestion::replay_blocked_case_failing_before_link(
            &pool,
            "tenant-a",
            &case_id,
            "reviewer-a",
        )
        .await;
        assert!(failed.is_err());
        let counts: (i64, i64, i64, i64) = sqlx::query_as(
            "SELECT (SELECT COUNT(*) FROM journal_entries WHERE document_id = $1), \
                    (SELECT COUNT(*) FROM hitl_tasks WHERE document_id = $1), \
                    (SELECT COUNT(*) FROM audit_log WHERE entity_id = $2 \
                       AND action IN ('REPLAY_SUCCEEDED', 'SEND_TO_HITL')), \
                    (SELECT COUNT(*) FROM proposal_blocked_cases \
                       WHERE id = $2 AND status = 'BLOCKED' \
                         AND linked_entry_id IS NULL AND replay_claim IS NULL)",
        )
        .bind(&document_id)
        .bind(&case_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(counts, (0, 0, 0, 1), "rollback complet, dossier rejouable");
        // Relance sûre sur la même base : une seule proposition liée,
        // une seule notification.
        let (status, replay) = fetch_json_req(
            app.clone(),
            &tokens.a,
            "POST",
            &format!("/hitl/{case_id}/replay"),
            "",
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{replay}");
        assert_eq!(replay["status"], "PENDING_HITL");
        assert_eq!(replay["created"], true);
        let linked_task = replay["linked_task_id"].as_str().unwrap().to_owned();
        assert_eq!(notifications.recv().await?.task_id, linked_task);
        // Rejeu répété : même liaison, statut réel, zéro renotification.
        let (_, replay) = fetch_json_req(
            app.clone(),
            &tokens.a,
            "POST",
            &format!("/hitl/{case_id}/replay"),
            "",
        )
        .await?;
        assert_eq!(replay["created"], false);
        assert_eq!(replay["linked_task_id"], linked_task);
        assert!(
            notifications.try_recv().is_err(),
            "aucune renotification au rejeu répété"
        );
        let counts: (i64, i64, i64) = sqlx::query_as(
            "SELECT (SELECT COUNT(*) FROM journal_entries WHERE document_id = $1), \
                    (SELECT COUNT(*) FROM hitl_tasks WHERE document_id = $1), \
                    (SELECT COUNT(*) FROM journal_entries \
                      WHERE document_id = $1 AND status = 'POSTED')",
        )
        .bind(&document_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(counts, (1, 1, 0));
        std::fs::remove_dir_all(storage_dir)?;
        Ok(())
    }

    /// #105 revue Instinct, point 3 : abstention, faible confiance /
    /// seuil de revue et panne d'ingestion ne créent aucun dossier
    /// BLOCKED. Abstention : document EXTRACTED, motif visible, ni
    /// écriture ni tâche ni dossier. Faible confiance sous le seuil
    /// tenant (8500) : proposition valide en PENDING_HITL (revue),
    /// pas un blocage dur. Panne d'ingestion : ERROR, aucun dossier.
    #[tokio::test]
    async fn abstention_low_confidence_and_ingestion_failure_create_no_blocked_case() -> Result<()>
    {
        // Abstention : le modèle ne sélectionne aucun compte.
        let storage_dir = test_storage_dir();
        let mut ingestion = invoice_ingestion(storage_dir.clone());
        ingestion.entry_stage = Arc::new(suggestion_stage_with_choice(
            "CI",
            r#"{
            "schema_version":1,"verified":true,"verification_note":"fixture only","accounts":[
            {"code":"604","label":"Achats fictifs","class":6,"normal_balance":"DEBIT","system":"NORMAL","is_postable":true,"source":{"page":"1"}}
            ]}"#,
            "604",
            None,
            9999,
        )?);
        let (app, pool, tokens) = test_app_with_ingestion(Some(ingestion)).await?;
        let (status, value) = upload(
            app.clone(),
            &tokens.a,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 abstention".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{value}");
        let document = &value["document"];
        assert_eq!(document["status"], "EXTRACTED");
        assert!(document["blocked_case_id"].is_null());
        assert!(document["entry_id"].is_null() && document["hitl_task_id"].is_null());
        assert_eq!(document["entry_proposal"]["status"], "REFUSED");
        assert_eq!(
            document["entry_proposal"]["refusals"][0]["code"],
            "ACCOUNT_NOT_SELECTED"
        );
        let cases: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM proposal_blocked_cases")
            .fetch_one(&pool)
            .await?;
        assert_eq!(cases, 0, "abstention sans dossier BLOCKED");
        let (_, list) = fetch_json(app, &tokens.a, "/hitl").await;
        assert!(list["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .all(|task| task["status"] != "BLOCKED"));
        std::fs::remove_dir_all(storage_dir)?;

        // Faible confiance (1000 bp, sous le seuil de revue 8500) :
        // proposition valide routée en revue humaine, pas BLOCKED.
        let storage_dir = test_storage_dir();
        let mut ingestion = invoice_ingestion(storage_dir.clone());
        ingestion.entry_stage = Arc::new(suggestion_stage_with_choice(
            "CI",
            r#"{
            "schema_version":1,"verified":true,"verification_note":"fixture only","accounts":[
            {"code":"604","label":"Achats fictifs","class":6,"normal_balance":"DEBIT","system":"NORMAL","is_postable":true,"source":{"page":"1"}}
            ]}"#,
            "604",
            Some("604"),
            1000,
        )?);
        let (app, pool, tokens) = test_app_with_ingestion(Some(ingestion)).await?;
        let (status, value) = upload(
            app,
            &tokens.a,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 faible confiance".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{value}");
        let document = &value["document"];
        assert_eq!(document["status"], "PENDING_HITL");
        assert!(document["blocked_case_id"].is_null());
        assert!(document["hitl_task_id"].is_string());
        let cases: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM proposal_blocked_cases")
            .fetch_one(&pool)
            .await?;
        assert_eq!(cases, 0, "faible confiance sans dossier BLOCKED");
        std::fs::remove_dir_all(storage_dir)?;

        // Panne d'ingestion (extraction en échec) : ERROR, aucun dossier.
        let storage_dir = test_storage_dir();
        let mut ingestion = suggestion_ingestion(storage_dir.clone())?;
        ingestion.gemini = Arc::new(FailingGemini);
        let (app, pool, tokens) = test_app_with_ingestion(Some(ingestion)).await?;
        let (_, value) = upload(
            app,
            &tokens.a,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 panne ingestion".to_vec(),
        )
        .await;
        assert_eq!(value["document"]["status"], "ERROR", "{value}");
        assert!(value["document"]["blocked_case_id"].is_null());
        let cases: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM proposal_blocked_cases")
            .fetch_one(&pool)
            .await?;
        assert_eq!(cases, 0, "panne d'ingestion sans dossier BLOCKED");
        std::fs::remove_dir_all(storage_dir)?;
        Ok(())
    }

    /// ADR-001 (#105), voie 8 : `persist_entry_generation` est
    /// `#[cfg(test)]` (accessible uniquement en test, aucun appelant en
    /// production). Ce test prouve ce qu'elle persisterait pour une
    /// génération `AutoPost` : un `POSTED` direct, sans tâche HITL.
    /// Confiance exactement au seuil par défaut du tenant (0,85 =
    /// 8500 bp) : le seuil est strict (`<` route en HITL), donc
    /// l'égalité auto-poste. Aucun comportement de production changé.
    #[tokio::test]
    async fn persist_entry_generation_persists_posted_at_default_tenant_threshold() -> Result<()> {
        let (_app, pool, _tokens) = test_app().await?;
        sqlx::query(
            "INSERT INTO extractions \
             (id, tenant_id, document_id, model, schema_version, payload_json, created_at) \
             VALUES ('ext-voie8', 'tenant-a', 'doc-tenant-a', 'test', '1', '{}', 'now')",
        )
        .execute(&pool)
        .await?;
        let settings = core_accounting::TenantHitlSettings::default();
        assert_eq!(
            settings.confidence_threshold_bp, 8500,
            "0,85 est le seuil par défaut du tenant"
        );
        let line = |line_no: u32, account: &str, side: Side, role: LineRole| JournalLine {
            line_no,
            account: AccountCode::new(account).unwrap(),
            side,
            amount: Xof(1000),
            role,
            third_party_id: None,
            label: None,
            tax_rule_id: None,
        };
        let draft = JournalEntryDraft {
            id: "entry-voie8".to_owned(),
            tenant_id: "tenant-a".to_owned(),
            journal_code: "HA".to_owned(),
            entry_date: "2026-01-01".to_owned(),
            description: "Voie 8 (test uniquement)".to_owned(),
            document_id: Some("doc-tenant-a".to_owned()),
            reverses_entry_id: None,
            confidence: ConfidenceBp::new(8500).ok(),
            lines: vec![
                line(1, "601", Side::Debit, LineRole::Principal),
                line(2, "401", Side::Credit, LineRole::ThirdParty),
            ],
        };
        let context = EntryPolicyContext {
            country: core_accounting::CountryCode::Tg,
            entry_kind: EntryKind::PurchaseInvoice,
            entry_date: "2026-01-01".to_owned(),
            created_at: "2026-01-01T00:00:00Z".to_owned(),
            decision_amount_xof: Xof(1000),
            purchase_invoice_with_vat: false,
            electronic_invoice_present: false,
            supplier_known: true,
            supplier_has_tax_id: true,
            ci_exemption: None,
            tax_attestation_expires_on: None,
            unverified_tax_rule_ids: Vec::new(),
            pack_provenance: None,
            additional_hitl_reasons: Vec::new(),
        };
        let mut ids = UuidEntryIds;
        let generation = core_accounting::generate_entry(
            draft,
            JournalRoute::Invoice {
                code: "HA".to_owned(),
                kind: JournalKind::Purchases,
            },
            &context,
            settings,
            &FixtureCatalog,
            &mut ids,
        )
        .map_err(|_| anyhow::anyhow!("generate_entry failed"))?;
        assert_eq!(
            generation.target_status,
            core_accounting::EntryStatus::Posted
        );
        assert!(generation.hitl_task.is_none());

        let outcome = persist_entry_generation(
            &pool,
            "tenant-a",
            "ext-voie8",
            &generation,
            "2026-01-01T00:00:00Z",
        )
        .await
        .map_err(|_| anyhow::anyhow!("persist_entry_generation failed"))?;
        assert_eq!(outcome.entry_id.as_deref(), Some("entry-voie8"));
        assert_eq!(outcome.entry_status, "POSTED");
        assert!(outcome.hitl_task_id.is_none());

        let (status, posted_at, confidence_bp): (String, Option<String>, Option<i32>) =
            sqlx::query_as(
                "SELECT status, posted_at, confidence_bp FROM journal_entries \
                 WHERE tenant_id = 'tenant-a' AND id = 'entry-voie8'",
            )
            .fetch_one(&pool)
            .await?;
        assert_eq!(status, "POSTED", "persistance en POSTED prouvée en base");
        assert!(posted_at.is_some(), "posted_at renseigné");
        assert_eq!(confidence_bp, Some(8500));
        let (lines, debit, credit, tasks): (i64, i64, i64, i64) = sqlx::query_as(
            "SELECT (SELECT COUNT(*) FROM journal_lines WHERE entry_id = 'entry-voie8'), \
                    (SELECT COALESCE(SUM(debit), 0) FROM journal_lines \
                     WHERE entry_id = 'entry-voie8'), \
                    (SELECT COALESCE(SUM(credit), 0) FROM journal_lines \
                     WHERE entry_id = 'entry-voie8'), \
                    (SELECT COUNT(*) FROM hitl_tasks WHERE entry_id = 'entry-voie8')",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!((lines, debit, credit, tasks), (2, 1000, 1000, 0));
        Ok(())
    }

    /// #92 sur les vraies migrations SQLite : CHECK 0015, unicité 0014 et
    /// garde-fous actifs ; envoi deux fois, approbation via l'API.
    #[tokio::test]
    async fn proposal_hitl_on_real_sqlite_migrations() -> Result<()> {
        let (app, pool, tokens, path) = test_app_with_real_migrations().await?;
        sqlx::raw_sql(
            "INSERT OR IGNORE INTO accounts (code, label, class, normal_balance, is_postable)
             VALUES ('604', 'Achats', 6, 'DEBIT', 1),
                    ('4452', 'TVA recuperable', 4, 'DEBIT', 1),
                    ('401', 'Fournisseurs', 4, 'CREDIT', 1);
             INSERT INTO journal_codes (tenant_id, code, label, kind)
             VALUES ('tenant-a', 'HA', 'Journal des achats', 'PURCHASES');
             INSERT INTO extractions
             (id, tenant_id, document_id, model, schema_version, payload_json, created_at)
             VALUES ('ext-prop', 'tenant-a', 'doc-tenant-a', 'test', '1', '{}', 'now');",
        )
        .execute(&pool)
        .await?;
        let payload: Value = serde_json::from_str(INVOICE_EXTRACTION)?;
        let suggestion = json!({"output": {
            "overall_confidence_bp": 9999,
            "decisions": [{"line_ref": "L1", "selected_account": "604",
                           "confidence_bp": 9999, "candidate_rank": 1}]
        }});
        let first = ingestion::send_proposal_to_hitl(
            &pool,
            "tenant-a",
            "doc-tenant-a",
            "ext-prop",
            &payload,
            &suggestion,
            core_accounting::CountryCode::Ci,
            9500,
            "2026-01-01T00:00:00Z",
        )
        .await
        .map_err(|_| anyhow::anyhow!("send_proposal_to_hitl failed"))?
        .unwrap();
        let second = ingestion::send_proposal_to_hitl(
            &pool,
            "tenant-a",
            "doc-tenant-a",
            "ext-prop",
            &payload,
            &suggestion,
            core_accounting::CountryCode::Ci,
            9500,
            "2026-01-01T00:00:00Z",
        )
        .await
        .map_err(|_| anyhow::anyhow!("send_proposal_to_hitl failed"))?
        .unwrap();
        assert_eq!(first.entry_id, second.entry_id);
        assert_eq!(first.hitl_task_id, second.hitl_task_id);
        let task_id = first.hitl_task_id.clone().unwrap();
        let (status, approved) = fetch_json_req(
            app,
            &tokens.a,
            "POST",
            &format!("/hitl/{task_id}/approve"),
            r#"{"note":"Suggestion validée"}"#,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{approved}");
        assert_eq!(approved["status"], "POSTED");
        let _ = std::fs::remove_file(path);
        Ok(())
    }

    /// Revue #100 : l'anti-doublon 0014 ne vise que la proposition
    /// initiale. Cycle complet sur SQLite migrée : envoi (x2) ->
    /// approve -> correction de l'écriture POSTED (extourne +
    /// remplacement, même extraction_id) -> extourne du remplacement.
    /// Un seul marqueur proposal_hitl_entries, une seule tâche.
    #[tokio::test]
    async fn proposal_extourne_and_correction_not_blocked_on_real_sqlite_migrations() -> Result<()>
    {
        let (app, pool, tokens, path) = test_app_with_real_migrations().await?;
        sqlx::raw_sql(
            "INSERT OR IGNORE INTO accounts (code, label, class, normal_balance, is_postable)
             VALUES ('604', 'Achats', 6, 'DEBIT', 1),
                    ('4452', 'TVA recuperable', 4, 'DEBIT', 1),
                    ('401', 'Fournisseurs', 4, 'CREDIT', 1);
             INSERT INTO journal_codes (tenant_id, code, label, kind)
             VALUES ('tenant-a', 'HA', 'Journal des achats', 'PURCHASES');
             INSERT INTO extractions
             (id, tenant_id, document_id, model, schema_version, payload_json, created_at)
             VALUES ('ext-cycle', 'tenant-a', 'doc-tenant-a', 'test', '1', '{}', 'now');",
        )
        .execute(&pool)
        .await?;
        let payload: Value = serde_json::from_str(INVOICE_EXTRACTION)?;
        let suggestion = json!({"output": {
            "overall_confidence_bp": 9999,
            "decisions": [{"line_ref": "L1", "selected_account": "604",
                           "confidence_bp": 9999, "candidate_rank": 1}]
        }});
        let send = |pool: AnyPool| {
            let payload = payload.clone();
            let suggestion = suggestion.clone();
            async move {
                ingestion::send_proposal_to_hitl(
                    &pool,
                    "tenant-a",
                    "doc-tenant-a",
                    "ext-cycle",
                    &payload,
                    &suggestion,
                    core_accounting::CountryCode::Ci,
                    9500,
                    "2026-01-01T00:00:00Z",
                )
                .await
                .map_err(|_| anyhow::anyhow!("send_proposal_to_hitl failed"))
            }
        };
        let first = send(pool.clone()).await?.unwrap();
        let second = send(pool.clone()).await?.unwrap();
        assert_eq!(first.entry_id, second.entry_id, "double soumission");
        assert_eq!(first.hitl_task_id, second.hitl_task_id);
        let task_id = first.hitl_task_id.clone().unwrap();

        let (status, approved) = fetch_json_req(
            app.clone(),
            &tokens.a,
            "POST",
            &format!("/hitl/{task_id}/approve"),
            r#"{"note":"Suggestion validée"}"#,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{approved}");
        assert_eq!(approved["status"], "POSTED");

        // Correction d'une facture déjà comptabilisée : extourne +
        // remplacement reprennent le même extraction_id, sans être
        // bloqués par l'anti-doublon de la proposition initiale.
        let (status, corrected) = fetch_json_req(
            app.clone(),
            &tokens.a,
            "POST",
            &format!("/hitl/{task_id}/correct"),
            r#"{"note":"montant corrigé","lines":[
                {"account_code":"604","debit":"900","credit":"0","line_role":"PRINCIPAL"},
                {"account_code":"4452","debit":"162","credit":"0","line_role":"VAT_INPUT"},
                {"account_code":"401","debit":"0","credit":"1062","line_role":"THIRD_PARTY"}
            ]}"#,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{corrected}");
        let reversal_id = corrected["reversal_entry_id"].as_str().unwrap().to_owned();
        let replacement_id = corrected["replacement_entry_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let shared: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM journal_entries \
             WHERE tenant_id = 'tenant-a' AND extraction_id = 'ext-cycle' AND status = 'POSTED'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(shared, 3, "initiale + extourne + remplacement");
        let markers: Vec<String> = sqlx::query_scalar(
            "SELECT entry_id FROM proposal_hitl_entries \
             WHERE tenant_id = 'tenant-a' AND extraction_id = 'ext-cycle'",
        )
        .fetch_all(&pool)
        .await?;
        assert_eq!(
            markers,
            vec![first.entry_id.clone().unwrap()],
            "marqueur initial seul"
        );
        assert_ne!(Some(reversal_id), first.entry_id);
        assert_ne!(Some(replacement_id.clone()), first.entry_id);

        // Second cycle : extourne du remplacement, toujours même
        // extraction_id, toujours pas bloquée.
        let (status, reversed) = fetch_json_req(
            app.clone(),
            &tokens.a,
            "POST",
            &format!("/entries/{replacement_id}/reverse"),
            "{}",
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{reversed}");
        assert_eq!(reversed["status"], "POSTED");

        // Ré-envoi après tout le cycle : la proposition initiale est
        // renvoyée, aucune nouvelle écriture ni tâche.
        let third = send(pool.clone()).await?.unwrap();
        assert_eq!(third.entry_id, first.entry_id);
        assert_eq!(third.hitl_task_id, first.hitl_task_id);
        let counts: (i64, i64, i64) = (
            sqlx::query_scalar(
                "SELECT COUNT(*) FROM journal_entries \
                 WHERE tenant_id = 'tenant-a' AND extraction_id = 'ext-cycle'",
            )
            .fetch_one(&pool)
            .await?,
            sqlx::query_scalar(
                "SELECT COUNT(*) FROM hitl_tasks WHERE tenant_id = 'tenant-a' \
                 AND document_id = 'doc-tenant-a'",
            )
            .fetch_one(&pool)
            .await?,
            sqlx::query_scalar("SELECT COUNT(*) FROM proposal_hitl_entries")
                .fetch_one(&pool)
                .await?,
        );
        assert_eq!(counts, (4, 1, 1));
        // Le marqueur lui-même refuse un doublon, même sur une autre
        // écriture de la même extraction.
        let duplicate = sqlx::query(
            "INSERT INTO proposal_hitl_entries (tenant_id, extraction_id, entry_id, created_at) \
             VALUES ('tenant-a', 'ext-cycle', $1, 'now')",
        )
        .bind(&replacement_id)
        .execute(&pool)
        .await;
        assert!(duplicate.is_err(), "PK proposition initiale");
        let _ = std::fs::remove_file(path);
        Ok(())
    }

    /// Revue #100 : appliquer 0014 sur une base contenant déjà
    /// l'historique complet (proposition POSTED + tâche approuvée,
    /// extourne, remplacement, tous même extraction_id) ne casse rien,
    /// ne détruit rien, et le backfill ne marque que l'initiale.
    /// Simulé en retirant les artefacts 0014 puis en relançant les
    /// migrations réelles.
    #[tokio::test]
    async fn proposal_uniqueness_migration_with_existing_history() -> Result<()> {
        let (app, pool, tokens, path) = test_app_with_real_migrations().await?;
        sqlx::raw_sql(
            "INSERT OR IGNORE INTO accounts (code, label, class, normal_balance, is_postable)
             VALUES ('604', 'Achats', 6, 'DEBIT', 1),
                    ('4452', 'TVA recuperable', 4, 'DEBIT', 1),
                    ('401', 'Fournisseurs', 4, 'CREDIT', 1);
             INSERT INTO journal_codes (tenant_id, code, label, kind)
             VALUES ('tenant-a', 'HA', 'Journal des achats', 'PURCHASES');
             INSERT INTO extractions
             (id, tenant_id, document_id, model, schema_version, payload_json, created_at)
             VALUES ('ext-hist', 'tenant-a', 'doc-tenant-a', 'test', '1', '{}', 'now');
             -- Proposition initiale, approuvée puis POSTED.
             INSERT INTO journal_entries
             (id, tenant_id, journal_code, entry_date, description, status, document_id,
              extraction_id, confidence_bp, created_at)
             VALUES ('hist-initial', 'tenant-a', 'HA', '2026-01-01', 'Facture',
                     'PENDING_HITL', 'doc-tenant-a', 'ext-hist', 9999, '2026-01-01T00:00:00Z');
             INSERT INTO journal_lines
             (id, entry_id, line_no, account_code, debit, credit, line_role, tenant_id)
             VALUES ('hist-jl-1', 'hist-initial', 1, '604', 1000, 0, 'PRINCIPAL', 'tenant-a'),
                    ('hist-jl-2', 'hist-initial', 2, '4452', 180, 0, 'VAT_INPUT', 'tenant-a'),
                    ('hist-jl-3', 'hist-initial', 3, '401', 0, 1180, 'THIRD_PARTY', 'tenant-a');
             INSERT INTO hitl_tasks (id, tenant_id, entry_id, document_id, status, created_at)
             VALUES ('hist-task', 'tenant-a', 'hist-initial', 'doc-tenant-a', 'OPEN', 'now');
             UPDATE hitl_tasks SET status = 'APPROVED', resolved_at = '2026-01-01' WHERE id = 'hist-task';
             UPDATE journal_entries SET status = 'POSTED', posted_at = '2026-01-01'
             WHERE id = 'hist-initial';
             -- Extourne de l'initiale, même extraction.
             INSERT INTO journal_entries
             (id, tenant_id, journal_code, entry_date, description, status, document_id,
              extraction_id, reverses_entry_id, created_at)
             VALUES ('hist-reversal', 'tenant-a', 'HA', '2026-01-02', 'EXT- Facture',
                     'DRAFT', 'doc-tenant-a', 'ext-hist', 'hist-initial', '2026-01-02T00:00:00Z');
             INSERT INTO journal_lines
             (id, entry_id, line_no, account_code, debit, credit, line_role, tenant_id)
             VALUES ('hist-jl-4', 'hist-reversal', 1, '604', 0, 1000, 'PRINCIPAL', 'tenant-a'),
                    ('hist-jl-5', 'hist-reversal', 2, '4452', 0, 180, 'VAT_INPUT', 'tenant-a'),
                    ('hist-jl-6', 'hist-reversal', 3, '401', 1180, 0, 'THIRD_PARTY', 'tenant-a');
             UPDATE journal_entries SET status = 'POSTED', posted_at = '2026-01-02'
             WHERE id = 'hist-reversal';
             -- Remplacement corrigé, même extraction, sans tâche propre.
             INSERT INTO journal_entries
             (id, tenant_id, journal_code, entry_date, description, status, document_id,
              extraction_id, created_at)
             VALUES ('hist-replacement', 'tenant-a', 'HA', '2026-01-01', 'Correction',
                     'DRAFT', 'doc-tenant-a', 'ext-hist', '2026-01-02T00:00:01Z');
             INSERT INTO journal_lines
             (id, entry_id, line_no, account_code, debit, credit, line_role, tenant_id)
             VALUES ('hist-jl-7', 'hist-replacement', 1, '604', 900, 0, 'PRINCIPAL', 'tenant-a'),
                    ('hist-jl-8', 'hist-replacement', 2, '4452', 162, 0, 'VAT_INPUT', 'tenant-a'),
                    ('hist-jl-9', 'hist-replacement', 3, '401', 0, 1062, 'THIRD_PARTY', 'tenant-a');
             UPDATE journal_entries SET status = 'POSTED', posted_at = '2026-01-02'
             WHERE id = 'hist-replacement';",
        )
        .execute(&pool)
        .await?;
        // Retour à l'état pré-0014, puis vraie migration sur l'historique.
        sqlx::raw_sql(
            "DROP TABLE proposal_hitl_entries;
             DROP INDEX uq_hitl_tasks_tenant_entry;
             DELETE FROM _schema_migrations
             WHERE version = '0014_proposal_hitl_uniqueness.sql';",
        )
        .execute(&pool)
        .await?;
        run_migrations(&format!("sqlite:{}", path.display())).await?;

        let markers: Vec<String> = sqlx::query_scalar(
            "SELECT entry_id FROM proposal_hitl_entries \
             WHERE tenant_id = 'tenant-a' AND extraction_id = 'ext-hist'",
        )
        .fetch_all(&pool)
        .await?;
        assert_eq!(markers, ["hist-initial"], "backfill : initiale seule");
        let intact: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM journal_entries \
             WHERE tenant_id = 'tenant-a' AND extraction_id = 'ext-hist' AND status = 'POSTED'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(intact, 3, "historique intact après migration");
        // Les flux restent ouverts après migration : extourne du
        // remplacement, et ré-envoi = proposition initiale existante.
        let (status, reversed) = fetch_json_req(
            app,
            &tokens.a,
            "POST",
            "/entries/hist-replacement/reverse",
            "{}",
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{reversed}");
        let payload: Value = serde_json::from_str(INVOICE_EXTRACTION)?;
        let suggestion = json!({"output": {
            "overall_confidence_bp": 9999,
            "decisions": [{"line_ref": "L1", "selected_account": "604",
                           "confidence_bp": 9999, "candidate_rank": 1}]
        }});
        let outcome = ingestion::send_proposal_to_hitl(
            &pool,
            "tenant-a",
            "doc-tenant-a",
            "ext-hist",
            &payload,
            &suggestion,
            core_accounting::CountryCode::Ci,
            9500,
            "2026-01-03T00:00:00Z",
        )
        .await
        .map_err(|_| anyhow::anyhow!("send_proposal_to_hitl failed"))?
        .unwrap();
        assert_eq!(outcome.entry_id.as_deref(), Some("hist-initial"));
        assert_eq!(outcome.hitl_task_id.as_deref(), Some("hist-task"));
        let tasks: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM hitl_tasks WHERE tenant_id = 'tenant-a' \
             AND document_id = 'doc-tenant-a'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(tasks, 1, "aucune tâche recréée");
        let _ = std::fs::remove_file(path);
        Ok(())
    }

    /// #110 : migration 0017 sur historique existant. Les lignes
    /// antérieures gardent une provenance NULL (aucune réécriture),
    /// les nouvelles propositions sont tamponnées. Simulé en retirant
    /// les colonnes 0017 puis en relançant les migrations réelles.
    #[tokio::test]
    async fn country_pack_provenance_migration_with_existing_history() -> Result<()> {
        let (_app, pool, _tokens, path) = test_app_with_real_migrations().await?;
        sqlx::raw_sql(
            "INSERT OR IGNORE INTO accounts (code, label, class, normal_balance, is_postable)
             VALUES ('604', 'Achats', 6, 'DEBIT', 1),
                    ('4452', 'TVA recuperable', 4, 'DEBIT', 1),
                    ('401', 'Fournisseurs', 4, 'CREDIT', 1);
             INSERT INTO journal_codes (tenant_id, code, label, kind)
             VALUES ('tenant-a', 'HA', 'Journal des achats', 'PURCHASES');
             ALTER TABLE extractions DROP COLUMN pack_id;
             ALTER TABLE extractions DROP COLUMN pack_version;
             ALTER TABLE extractions DROP COLUMN content_hash;
             ALTER TABLE proposal_hitl_entries DROP COLUMN pack_id;
             ALTER TABLE proposal_hitl_entries DROP COLUMN pack_version;
             ALTER TABLE proposal_hitl_entries DROP COLUMN content_hash;
             DELETE FROM _schema_migrations
             WHERE version = '0017_country_pack_provenance.sql';
             INSERT INTO extractions
             (id, tenant_id, document_id, model, schema_version, payload_json, created_at)
             VALUES ('ext-legacy', 'tenant-a', 'doc-tenant-a', 'test', '1', '{}', 'now');
             INSERT INTO journal_entries
             (id, tenant_id, journal_code, entry_date, description, status, document_id,
              extraction_id, created_at)
             VALUES ('legacy-entry', 'tenant-a', 'HA', '2026-01-01', 'Facture',
                     'PENDING_HITL', 'doc-tenant-a', 'ext-legacy', 'now');
             INSERT INTO proposal_hitl_entries (tenant_id, extraction_id, entry_id, created_at)
             VALUES ('tenant-a', 'ext-legacy', 'legacy-entry', 'now');",
        )
        .execute(&pool)
        .await?;
        run_migrations(&format!("sqlite:{}", path.display())).await?;

        let legacy: (Option<String>, Option<String>) = sqlx::query_as(
            "SELECT e.pack_id, p.pack_id FROM extractions e \
             JOIN proposal_hitl_entries p \
               ON p.tenant_id = e.tenant_id AND p.extraction_id = e.id \
             WHERE e.id = 'ext-legacy'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(legacy, (None, None), "historique non réécrit");

        // Proposition reprise d'une extraction sans triplet :
        // règles historiques figées, provenance absente conservée,
        // jamais complétée avec le pack courant.
        sqlx::raw_sql(
            "INSERT INTO source_documents
             (id, tenant_id, channel, storage_uri, sha256, mime_type, received_at)
             VALUES ('doc-new', 'tenant-a', 'UPLOAD', '', 'sha-new', 'application/pdf', 'now');
             INSERT INTO extractions
             (id, tenant_id, document_id, model, schema_version, payload_json, created_at)
             VALUES ('ext-new', 'tenant-a', 'doc-new', 'test', '1', '{}', 'now');",
        )
        .execute(&pool)
        .await?;
        let payload: Value = serde_json::from_str(INVOICE_EXTRACTION)?;
        let suggestion = json!({"output": {
            "overall_confidence_bp": 9999,
            "decisions": [{"line_ref": "L1", "selected_account": "604",
                           "confidence_bp": 9999, "candidate_rank": 1}]
        }});
        let outcome = ingestion::send_proposal_to_hitl(
            &pool,
            "tenant-a",
            "doc-new",
            "ext-new",
            &payload,
            &suggestion,
            core_accounting::CountryCode::Ci,
            9500,
            "2026-01-01T00:00:00Z",
        )
        .await
        .map_err(|_| anyhow::anyhow!("send_proposal_to_hitl failed"))?
        .unwrap();
        let stamped: (Option<String>, Option<String>, Option<String>) = sqlx::query_as(
            "SELECT pack_id, pack_version, content_hash FROM proposal_hitl_entries \
             WHERE tenant_id = 'tenant-a' AND extraction_id = 'ext-new' AND entry_id = $1",
        )
        .bind(&outcome.entry_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(stamped, (None, None, None));
        let _ = std::fs::remove_file(path);
        Ok(())
    }

    /// #110 correctif : facture fournisseur fictive Togo, sans TVA,
    /// datée du 31/12/2025, enregistrée avant la #120 (provenance
    /// NULL partout, pas de pack dans le contexte fiscal). Elle
    /// passait à `PROPOSED` avant la fusion et ne s'affichait plus
    /// après. La vue document et le détail HITL doivent rétablir le
    /// résultat d'avant la #120 (valeurs attendues écrites en dur,
    /// pas recalculées par le résolveur), et la reprise HITL doit
    /// renvoyer la proposition déjà enregistrée sans recalcul ni
    /// doublon.
    #[tokio::test]
    async fn historical_tg_proposal_without_provenance_shows_in_both_views() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        // tenant-b est le tenant Togo de la fixture.
        let payload = json!({
            "document_type": "PURCHASE_INVOICE", "currency": "XOF",
            "supplier": {"name": "Fournisseur fictif"},
            "document": {"number": "F-TG-2025", "issue_date": "2025-12-31"},
            "lines": [{"line_ref": "L1", "description": "Loyer", "amount_ht": 80000,
                       "vat_rate_printed_pct": null, "vat_amount": null,
                       "amount_ttc": 80000}],
            "totals": {"total_ht": 80000, "total_vat": 0, "total_ttc": 80000},
            "quality": {"flags": []}
        });
        let suggestion_output = json!({
            "overall_confidence_bp": 9000,
            "decisions": [{"line_ref": "L1", "selected_account": "622",
                           "confidence_bp": 9000, "candidate_rank": 1}]
        });
        sqlx::query(
            "INSERT INTO source_documents \
             (id, tenant_id, channel, storage_uri, sha256, mime_type, received_at, \
              doc_type, triage_status) \
             VALUES ('doc-legacy-tg', 'tenant-b', 'UPLOAD', '', 'sha-legacy-tg', \
                     'application/pdf', '2025-12-31T00:00:00Z', 'PURCHASE_INVOICE', 'ACCEPTED')",
        )
        .execute(&pool)
        .await?;
        sqlx::query(
            "INSERT INTO extractions \
             (id, tenant_id, document_id, model, schema_version, payload_json, \
              confidence_bp, created_at) \
             VALUES ('ext-legacy-tg', 'tenant-b', 'doc-legacy-tg', 'test', '1', $1, 9000, \
                     '2025-12-31T00:00:00Z')",
        )
        .bind(payload.to_string())
        .execute(&pool)
        .await?;
        sqlx::query(
            "INSERT INTO document_imputation_suggestions \
             (extraction_id, tenant_id, decision_model, embedding_model, \
              embedding_version, prompt_version, output_json, candidates_json, created_at) \
             VALUES ('ext-legacy-tg', 'tenant-b', 'test', 'test', 'test', 'test', $1, '[]', \
                     '2025-12-31T00:00:00Z')",
        )
        .bind(suggestion_output.to_string())
        .execute(&pool)
        .await?;
        // Contexte fiscal d'avant la #120 : aucun pack_id.
        let tax_context = json!({
            "country": "TG", "entry_kind": "PURCHASE_INVOICE", "source": "AI_PROPOSAL",
            "total_ht_xof": "80000", "total_vat_xof": "0", "total_ttc_xof": "80000"
        });
        sqlx::query(
            "INSERT INTO journal_entries \
             (id, tenant_id, journal_code, entry_date, description, status, document_id, \
              extraction_id, confidence_bp, tax_context_json, created_at) \
             VALUES ('entry-legacy-tg', 'tenant-b', 'HA', '2025-12-31', \
                     'Facture fournisseur Fournisseur fictif F-TG-2025', 'PENDING_HITL', \
                     'doc-legacy-tg', 'ext-legacy-tg', 9000, $1, '2025-12-31T00:00:00Z')",
        )
        .bind(tax_context.to_string())
        .execute(&pool)
        .await?;
        sqlx::raw_sql(
            "INSERT INTO journal_lines \
             (id, tenant_id, entry_id, line_no, account_code, debit, credit, line_role, label) \
             VALUES ('line-legacy-tg-1', 'tenant-b', 'entry-legacy-tg', 1, '622', 80000, 0, \
                     'OTHER', 'Loyer'), \
                    ('line-legacy-tg-2', 'tenant-b', 'entry-legacy-tg', 2, '401', 0, 80000, \
                     'OTHER', 'Fournisseur fictif'); \
             INSERT INTO hitl_tasks \
             (id, tenant_id, entry_id, document_id, status, created_at) \
             VALUES ('task-legacy-tg', 'tenant-b', 'entry-legacy-tg', 'doc-legacy-tg', \
                     'OPEN', '2025-12-31T00:00:00Z'); \
             INSERT INTO proposal_hitl_entries (tenant_id, extraction_id, entry_id, created_at) \
             VALUES ('tenant-b', 'ext-legacy-tg', 'entry-legacy-tg', '2025-12-31T00:00:00Z');",
        )
        .execute(&pool)
        .await?;

        // Résultat d'avant la #120, attendu dans les deux vues.
        let assert_legacy_proposal = |proposal: &Value| {
            assert_eq!(proposal["status"], "PROPOSED");
            assert_eq!(proposal["lines"].as_array().map(|l| l.len()), Some(2));
            assert_eq!(proposal["lines"][0]["account_code"], "622");
            assert_eq!(proposal["lines"][0]["side"], "DEBIT");
            assert_eq!(proposal["lines"][0]["amount_xof"], "80000");
            assert_eq!(proposal["lines"][1]["account_code"], "401");
            assert_eq!(proposal["lines"][1]["side"], "CREDIT");
            assert_eq!(proposal["lines"][1]["amount_xof"], "80000");
            assert_eq!(proposal["total_ht_xof"], "80000");
            assert_eq!(proposal["total_vat_xof"], "0");
            assert_eq!(proposal["total_ttc_xof"], "80000");
            assert_eq!(proposal["total_debit_xof"], "80000");
            assert_eq!(proposal["total_credit_xof"], "80000");
        };

        // Vue document.
        let (status, document) =
            fetch_json(app.clone(), &tokens.b, "/documents/doc-legacy-tg").await;
        assert_eq!(status, StatusCode::OK);
        assert_legacy_proposal(&document["document"]["entry_proposal"]);

        // Détail HITL.
        let (status, detail) = fetch_json(app, &tokens.b, "/hitl/task-legacy-tg").await;
        assert_eq!(status, StatusCode::OK);
        assert_legacy_proposal(&detail["entry_proposal"]);

        // Reprise HITL : la proposition déjà enregistrée est
        // renvoyée avant recalcul (le nouveau traitement refuserait
        // la date), sans doublon d'écriture ni de tâche.
        let suggestion = json!({ "output": suggestion_output });
        let outcome = ingestion::send_proposal_to_hitl(
            &pool,
            "tenant-b",
            "doc-legacy-tg",
            "ext-legacy-tg",
            &payload,
            &suggestion,
            core_accounting::CountryCode::Tg,
            9000,
            "2026-01-01T00:00:00Z",
        )
        .await
        .map_err(|_| anyhow::anyhow!("send_proposal_to_hitl failed"))?
        .expect("recorded proposal returned on resume");
        assert_eq!(outcome.entry_id.as_deref(), Some("entry-legacy-tg"));
        assert_eq!(outcome.entry_status, "PENDING_HITL");
        assert_eq!(outcome.hitl_task_id.as_deref(), Some("task-legacy-tg"));
        let entries: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM journal_entries WHERE extraction_id = 'ext-legacy-tg'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(entries, 1);
        let tasks: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM hitl_tasks WHERE document_id = 'doc-legacy-tg'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(tasks, 1);
        // Historique intact : provenance toujours NULL.
        let pack: Option<String> = sqlx::query_scalar(
            "SELECT pack_id FROM proposal_hitl_entries \
             WHERE tenant_id = 'tenant-b' AND extraction_id = 'ext-legacy-tg'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(pack, None);
        Ok(())
    }

    async fn request_raw(
        app: Router,
        token: &str,
        method: &str,
        uri: &str,
        content_type: &str,
        body: Vec<u8>,
    ) -> Response {
        app.oneshot(
            Request::builder()
                .method(method)
                .uri(uri)
                .header(header::AUTHORIZATION, ["Bearer ", token].concat())
                .header(header::CONTENT_TYPE, content_type)
                .body(Body::from(body))
                .expect("test request is valid"),
        )
        .await
        .expect("router response")
    }

    fn multipart_body(
        boundary: &str,
        file_bytes: &[u8],
        filename: &str,
        mime: &str,
        financial_account_id: Option<&str>,
    ) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\nContent-Type: {mime}\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(file_bytes);
        body.extend_from_slice(b"\r\n");
        if let Some(account) = financial_account_id {
            body.extend_from_slice(
                format!(
                    "--{boundary}\r\nContent-Disposition: form-data; name=\"financial_account_id\"\r\n\r\n{account}\r\n"
                )
                .as_bytes(),
            );
        }
        body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
        body
    }

    async fn upload(
        app: Router,
        token: &str,
        uri: &str,
        content_type: &str,
        body: Vec<u8>,
    ) -> (StatusCode, Value) {
        let response = request_raw(app, token, "POST", uri, content_type, body).await;
        let status = response.status();
        let value: Value = serde_json::from_slice(
            &to_bytes(response.into_body(), usize::MAX)
                .await
                .expect("response body"),
        )
        .expect("response is JSON");
        (status, value)
    }

    async fn fetch_json(app: Router, token: &str, uri: &str) -> (StatusCode, Value) {
        let response = request(app, token, "GET", uri, "").await;
        let status = response.status();
        let value: Value = serde_json::from_slice(
            &to_bytes(response.into_body(), usize::MAX)
                .await
                .expect("response body"),
        )
        .expect("response is JSON");
        (status, value)
    }

    #[tokio::test]
    async fn upload_invoice_reaches_pending_hitl_visible_via_hitl_endpoints() -> Result<()> {
        let storage_dir = test_storage_dir();
        let (app, pool, tokens) =
            test_app_with_ingestion(Some(invoice_ingestion(storage_dir.clone()))).await?;
        let boundary = "----testboundary";
        let body = multipart_body(
            boundary,
            b"%PDF-1.4 fake invoice",
            "facture.pdf",
            "application/pdf",
            None,
        );
        let (status, value) = upload(
            app.clone(),
            &tokens.a,
            "/documents",
            &format!("multipart/form-data; boundary={boundary}"),
            body,
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(value["document"]["status"], "PENDING_HITL");
        assert_eq!(value["document"]["triage_status"], "ACCEPTED");
        assert_eq!(value["document"]["document_type"], "PURCHASE_INVOICE");
        assert_eq!(value["document"]["entry_deferred_reason"], Value::Null);
        let document_id = value["document"]["id"]
            .as_str()
            .expect("document id")
            .to_owned();
        let task_id = value["document"]["hitl_task_id"]
            .as_str()
            .expect("hitl task id")
            .to_owned();
        assert!(value["document"]["entry_id"].as_str().is_some());
        assert!(storage_dir
            .join("tenant-a")
            .join(value["document"]["sha256"].as_str().unwrap())
            .exists());

        let (detail_status, detail) =
            fetch_json(app.clone(), &tokens.a, &format!("/hitl/{task_id}")).await;
        assert_eq!(detail_status, StatusCode::OK);
        assert_eq!(detail["entry"]["status"], "PENDING_HITL");
        assert_eq!(detail["reasons"][0]["reason_code"], "MISSING_E_INVOICE");
        assert_eq!(detail["entry"]["description"], "Fournisseur F-1");

        let (fetched_status, fetched) =
            fetch_json(app.clone(), &tokens.a, &format!("/documents/{document_id}")).await;
        assert_eq!(fetched_status, StatusCode::OK);
        assert_eq!(fetched["document"]["status"], "PENDING_HITL");

        let audits: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log WHERE tenant_id = 'tenant-a' AND action = 'DOCUMENT_INGEST'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(audits, 1);
        let _ = std::fs::remove_dir_all(&storage_dir);
        Ok(())
    }

    #[tokio::test]
    async fn duplicate_sha256_is_rejected_without_duplicating_rows() -> Result<()> {
        let storage_dir = test_storage_dir();
        let (app, pool, tokens) =
            test_app_with_ingestion(Some(invoice_ingestion(storage_dir.clone()))).await?;
        let bytes = b"%PDF-1.4 same invoice".to_vec();
        let (first_status, first_value) = upload(
            app.clone(),
            &tokens.a,
            "/documents",
            "application/pdf",
            bytes.clone(),
        )
        .await;
        assert_eq!(first_status, StatusCode::CREATED);
        let (second_status, second_value) = upload(
            app.clone(),
            &tokens.a,
            "/documents",
            "application/pdf",
            bytes,
        )
        .await;
        assert_eq!(second_status, StatusCode::CONFLICT);
        assert_eq!(second_value["error"], "duplicate document");
        assert_eq!(second_value["document_id"], first_value["document"]["id"]);
        let documents: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM source_documents WHERE sha256 = $1")
                .bind(first_value["document"]["sha256"].as_str().unwrap())
                .fetch_one(&pool)
                .await?;
        assert_eq!(documents, 1);
        let extractions: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM extractions")
            .fetch_one(&pool)
            .await?;
        assert_eq!(extractions, 1);
        let _ = std::fs::remove_dir_all(&storage_dir);
        Ok(())
    }

    #[tokio::test]
    async fn extraction_failure_persists_error_status() -> Result<()> {
        let storage_dir = test_storage_dir();
        let ingestion = Ingestion {
            storage_dir: storage_dir.clone(),
            jev: Arc::new(MockJev(invoice_triage())),
            gemini: Arc::new(FailingGemini),
            entry_stage: Arc::new(FixtureEntryStage),
            pack_resolver: None,
            extraction_version: crate::ingestion::ExtractionVersion::V1,
        };
        let (app, pool, tokens) = test_app_with_ingestion(Some(ingestion)).await?;
        let (status, value) = upload(
            app.clone(),
            &tokens.a,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 broken".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(value["document"]["status"], "ERROR");
        assert_eq!(
            value["document"]["error_message"],
            "invalid JSON returned by Gemini"
        );
        let document_id = value["document"]["id"]
            .as_str()
            .expect("document id")
            .to_owned();
        let (fetched_status, fetched) =
            fetch_json(app.clone(), &tokens.a, &format!("/documents/{document_id}")).await;
        assert_eq!(fetched_status, StatusCode::OK);
        assert_eq!(fetched["document"]["status"], "ERROR");
        let extractions: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM extractions")
            .fetch_one(&pool)
            .await?;
        assert_eq!(extractions, 0);
        let _ = std::fs::remove_dir_all(&storage_dir);
        Ok(())
    }

    // --- Scénario pilote Togo (#114) ---------------------------------
    //
    // Données 100 % fictives (`fixtures/pilot-togo/`), environnement
    // isolé (SQLite mémoire + stockage temporaire, providers mockés) :
    // import facture TG -> extraction -> proposition -> revue (détail
    // HITL, données de l'écran de validation) -> comptabilisation
    // après validation humaine -> import relevé -> rapprochement.
    // Aucune donnée réelle : nouveau traitement sous le pack
    // courant tg-2026-v2-1 2.1.0 (published, sept mappings TVA et
    // six règles revues le 2026-12-24), sans
    // certification fiscale complète. Fixtures fichiers inchangées.
    //
    // Rapprochement 1:1 (#114, suite) : une écriture de paiement
    // fictive comptabilisée (401 débit / 521 crédit) porte le
    // mouvement -118000 ; l'import du relevé doit générer la
    // suggestion sans injection ni secours, et le rapprochement ne
    // passe MATCHED qu'après confirmation humaine.

    const PILOT_TOGO_INVOICE_BYTES: &[u8] =
        include_bytes!("../../../fixtures/pilot-togo/invoice.pdf.txt");
    const PILOT_TOGO_STATEMENT_BYTES: &[u8] =
        include_bytes!("../../../fixtures/pilot-togo/statement.pdf.txt");
    const PILOT_TOGO_INVOICE_EXTRACTION: &str =
        include_str!("../../../fixtures/pilot-togo/invoice-extraction.json");
    const PILOT_TOGO_STATEMENT_EXTRACTION: &str =
        include_str!("../../../fixtures/pilot-togo/statement-extraction.json");
    const PILOT_TOGO_PAYMENT_ENTRY: &str =
        include_str!("../../../fixtures/pilot-togo/payment-entry.json");
    const PILOT_TOGO_PACK_HASH: &str =
        "sha256:8e0b9dd2699f69d35f4555cab312e293006c562031d57263cd28f18e883966c1";

    fn pilot_pages_contain(pages: &[Vec<u8>], marker: &str) -> bool {
        pages
            .iter()
            .any(|page| String::from_utf8_lossy(page).contains(marker))
    }

    struct PilotTogoJev;

    impl ai_pipeline::JevClient for PilotTogoJev {
        fn triage(
            &self,
            document: &ai_pipeline::DocumentInput,
        ) -> Result<ai_pipeline::JevTriage, ai_pipeline::PipelineError> {
            let document_type = if pilot_pages_contain(&document.pages, "114 STATEMENT") {
                ai_pipeline::DocumentType::BankStatement
            } else {
                ai_pipeline::DocumentType::PurchaseInvoice
            };
            Ok(ai_pipeline::JevTriage {
                is_accounting_document: true,
                document_type: Some(document_type),
                complexity: Some(ai_pipeline::DocumentComplexity::Simple),
                document_subtype: None,
            })
        }
    }

    struct PilotTogoGemini;

    impl ai_pipeline::GeminiClient for PilotTogoGemini {
        fn extract(
            &self,
            request: ai_pipeline::GeminiRequest<'_>,
        ) -> Result<String, ai_pipeline::PipelineError> {
            if pilot_pages_contain(request.pages, "114 STATEMENT") {
                Ok(PILOT_TOGO_STATEMENT_EXTRACTION.to_owned())
            } else if pilot_pages_contain(request.pages, "114 INVOICE REJECT") {
                // Seconde facture fictive, destinée au rejet.
                Ok(PILOT_TOGO_INVOICE_EXTRACTION
                    .replace("FACT-FICTIVE-TG-114-001", "FACT-FICTIVE-TG-114-002"))
            } else {
                Ok(PILOT_TOGO_INVOICE_EXTRACTION.to_owned())
            }
        }
    }

    fn pilot_togo_ingestion(storage_dir: PathBuf) -> Result<Ingestion> {
        Ok(Ingestion {
            storage_dir,
            jev: Arc::new(PilotTogoJev),
            gemini: Arc::new(PilotTogoGemini),
            entry_stage: suggestion_stage("TG")?,
            pack_resolver: None,
            extraction_version: crate::ingestion::ExtractionVersion::V1,
        })
    }

    async fn pilot_posted_count(pool: &AnyPool, document_id: &str) -> Result<i64> {
        Ok(sqlx::query_scalar(
            "SELECT COUNT(*) FROM journal_entries \
             WHERE document_id = $1 AND status = 'POSTED'",
        )
        .bind(document_id)
        .fetch_one(pool)
        .await?)
    }

    #[tokio::test]
    async fn pilot_togo_supplier_invoice_end_to_end() -> Result<()> {
        let storage_dir = test_storage_dir();
        let (app, pool, tokens) =
            test_app_with_ingestion(Some(pilot_togo_ingestion(storage_dir.clone())?)).await?;
        // tenant-b est le tenant Togo de la fixture de test.

        // 1. Import + extraction + proposition, confiance 9999.
        let (status, value) = upload(
            app.clone(),
            &tokens.b,
            "/documents",
            "application/pdf",
            PILOT_TOGO_INVOICE_BYTES.to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{value}");
        let document = value["document"].clone();
        let document_id = document["id"].as_str().expect("document id").to_owned();
        let extraction_id = document["extraction_id"]
            .as_str()
            .expect("extraction id")
            .to_owned();
        let entry_id = document["entry_id"].as_str().expect("entry id").to_owned();
        let task_id = document["hitl_task_id"]
            .as_str()
            .expect("hitl task id")
            .to_owned();
        // 100 % HITL : même à confiance 9999, rien n'est comptabilisé
        // avant validation humaine.
        assert_eq!(document["status"], "PENDING_HITL");
        assert_eq!(pilot_posted_count(&pool, &document_id).await?, 0);
        let proposal = &document["entry_proposal"];
        assert_eq!(proposal["status"], "PROPOSED");
        assert_eq!(proposal["lines"][0]["account_code"], "604");
        assert_eq!(proposal["lines"][0]["amount_xof"], "100000");
        assert_eq!(proposal["lines"][0]["confidence_bp"], 9999);
        assert_eq!(proposal["lines"][1]["account_code"], "4452");
        assert_eq!(proposal["lines"][1]["amount_xof"], "18000");
        assert_eq!(proposal["lines"][1]["tax_rule_id"], "TG_VAT_STANDARD");
        assert_eq!(proposal["lines"][2]["account_code"], "401");
        assert_eq!(proposal["lines"][2]["side"], "CREDIT");
        assert_eq!(proposal["lines"][2]["amount_xof"], "118000");
        assert_eq!(proposal["total_debit_xof"], proposal["total_credit_xof"]);
        assert_eq!(ingestion_counts(&pool, &document_id).await?, (1, 1, 1, 1));

        // Preuve de provenance : extraction et proposition portent le
        // même pack courant, version et empreinte épinglées.
        let extraction_pack: (Option<String>, Option<String>, Option<String>) = sqlx::query_as(
            "SELECT pack_id, pack_version, content_hash FROM extractions WHERE id = $1",
        )
        .bind(&extraction_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(
            extraction_pack,
            (
                Some("tg-2026-v2-1".to_owned()),
                Some("2.1.0".to_owned()),
                Some(PILOT_TOGO_PACK_HASH.to_owned()),
            )
        );
        let proposal_pack: (Option<String>, Option<String>, Option<String>) = sqlx::query_as(
            "SELECT pack_id, pack_version, content_hash FROM proposal_hitl_entries \
             WHERE tenant_id = 'tenant-b' AND extraction_id = $1 AND entry_id = $2",
        )
        .bind(&extraction_id)
        .bind(&entry_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(proposal_pack, extraction_pack);

        // 2. Revue à l'écran : données du détail HITL (pas de jsdom,
        // couverture au niveau API/données de l'écran de validation).
        let (status, detail) =
            fetch_json(app.clone(), &tokens.b, &format!("/hitl/{task_id}")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(detail["task"]["id"], task_id);
        assert_eq!(detail["task"]["entry_id"], entry_id);
        assert_eq!(detail["task"]["document_id"], document_id);
        assert_eq!(detail["entry"]["status"], "PENDING_HITL");
        assert_eq!(
            detail["reasons"][0]["reason_code"],
            "HUMAN_VALIDATION_REQUIRED"
        );
        assert_eq!(detail["entry_proposal"]["status"], "PROPOSED");
        assert_eq!(detail["entry_proposal"]["total_ttc_xof"], "118000");
        assert_eq!(pilot_posted_count(&pool, &document_id).await?, 0);

        // 3. Reprise d'ingestion + second import : ni écriture ni
        // tâche de revue en double, mêmes identifiants.
        let (status, resumed) = fetch_json_req(
            app.clone(),
            &tokens.b,
            "POST",
            &format!("/documents/{document_id}/resume"),
            "",
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{resumed}");
        assert_eq!(resumed["document"]["id"], document_id);
        assert_eq!(resumed["document"]["entry_id"], entry_id);
        assert_eq!(resumed["document"]["hitl_task_id"], task_id);
        let (status, _) = upload(
            app.clone(),
            &tokens.b,
            "/documents",
            "application/pdf",
            PILOT_TOGO_INVOICE_BYTES.to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(ingestion_counts(&pool, &document_id).await?, (1, 1, 1, 1));
        assert_eq!(pilot_posted_count(&pool, &document_id).await?, 0);

        // 4. Validation humaine -> comptabilisation, audit relié.
        let (status, approved) = fetch_json_req(
            app.clone(),
            &tokens.b,
            "POST",
            &format!("/hitl/{task_id}/approve"),
            r#"{"note":"Scénario pilote Togo fictif validé"}"#,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{approved}");
        assert_eq!(approved["status"], "POSTED");
        assert_eq!(approved["entry_id"], entry_id);
        assert_eq!(pilot_posted_count(&pool, &document_id).await?, 1);
        let (_, audit) =
            fetch_json(app.clone(), &tokens.b, &format!("/hitl/{task_id}/audit")).await;
        let actions: Vec<&str> = audit["entries"]
            .as_array()
            .expect("audit entries")
            .iter()
            .filter_map(|entry| entry["action"].as_str())
            .collect();
        assert_eq!(actions, ["SEND_TO_HITL", "APPROVE"]);

        // 4bis. Écriture de paiement fictive comptabilisée : c'est
        // elle, pas la facture, qui porte le mouvement de trésorerie
        // -118000 (521 crédit) que le relevé devra proposer.
        sqlx::query(
            "INSERT INTO third_parties              (id, tenant_id, kind, name, tax_id, is_resident, created_at)              VALUES ('tp-fournisseur-fictif-tg-114', 'tenant-b', 'SUPPLIER',                      'Fournisseur Fictif Pilote Togo', 'NIF-FICTIF-TG-114', 1, 'now')",
        )
        .execute(&pool)
        .await?;
        let (status, payment) = fetch_json_req(
            app.clone(),
            &tokens.b,
            "POST",
            "/tenants/tenant-b/journal-entries",
            PILOT_TOGO_PAYMENT_ENTRY,
        )
        .await?;
        assert_eq!(status, StatusCode::CREATED, "{payment}");
        assert_eq!(payment["status"], "POSTED");
        let payment_entry_id = payment["id"].as_str().expect("payment entry id").to_owned();
        assert_ne!(payment_entry_id, entry_id);

        // 5. Import du relevé fictif : une ligne -118000 XOF.
        let (status, value) = upload(
            app.clone(),
            &tokens.b,
            "/documents?financial_account_id=fa-bank-tenant-b",
            "application/pdf",
            PILOT_TOGO_STATEMENT_BYTES.to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{value}");
        let statement_document = value["document"].clone();
        assert_eq!(statement_document["status"], "EXTRACTED");
        assert_eq!(statement_document["statement_lines_count"], 1);
        let statement_document_id = statement_document["id"]
            .as_str()
            .expect("statement document id")
            .to_owned();
        let (status, lines) = fetch_json(
            app.clone(),
            &tokens.b,
            "/tenants/tenant-b/financial-accounts/fa-bank-tenant-b/statement-lines",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let line = lines["lines"]
            .as_array()
            .expect("statement lines")
            .iter()
            .find(|line| line["document_id"] == statement_document_id)
            .expect("pilot statement line")
            .clone();
        let line_id = line["id"].as_str().expect("statement line id").to_owned();
        assert_eq!(line["amount_xof"], "-118000");
        // Suggestion générée à l'import, pas encore rapprochée :
        // MATCHED exige la confirmation humaine ci-dessous.
        assert_eq!(line["match_status"], "SUGGESTED");
        assert_eq!(line["matched_entry_id"], Value::Null);

        // Rapprochement : la suggestion est générée par le produit
        // à l'import, sans injection ni solution de secours. Elle
        // vise l'écriture de paiement, pas l'écriture de facture
        // pourtant du même montant TTC.
        let (status, suggestions) = fetch_json(
            app.clone(),
            &tokens.b,
            &format!("/tenants/tenant-b/match-suggestions?statement_line_id={line_id}"),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let suggestions = suggestions["suggestions"]
            .as_array()
            .expect("suggestions array")
            .clone();
        assert_eq!(suggestions.len(), 1, "{suggestions:?}");
        assert_eq!(suggestions[0]["candidate_entry_id"], payment_entry_id);
        assert_eq!(suggestions[0]["rule_applied"], "AMOUNT_DATE");
        assert_eq!(suggestions[0]["score"], 9000);
        let suggestion_id = suggestions[0]["id"]
            .as_str()
            .expect("suggestion id")
            .to_owned();
        let match_audits_before: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log \
             WHERE tenant_id = 'tenant-b' AND action = 'MATCH' AND entity_id = $1",
        )
        .bind(&line_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(match_audits_before, 0);

        // Relance d'ingestion + second import du relevé : ni ligne
        // ni suggestion en double, toujours pas MATCHED.
        let (status, resumed) = fetch_json_req(
            app.clone(),
            &tokens.b,
            "POST",
            &format!("/documents/{statement_document_id}/resume"),
            "",
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{resumed}");
        let (status, _) = upload(
            app.clone(),
            &tokens.b,
            "/documents?financial_account_id=fa-bank-tenant-b",
            "application/pdf",
            PILOT_TOGO_STATEMENT_BYTES.to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        let suggestion_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM match_suggestions \
             WHERE tenant_id = 'tenant-b' AND statement_line_id = $1",
        )
        .bind(&line_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(suggestion_count, 1);
        let status_before_confirm: String =
            sqlx::query_scalar("SELECT match_status FROM statement_lines WHERE id = $1")
                .bind(&line_id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(status_before_confirm, "SUGGESTED");

        let (status, matched) = fetch_json_req(
            app.clone(),
            &tokens.b,
            "POST",
            &format!("/tenants/tenant-b/statement-lines/{line_id}/match"),
            &format!(r#"{{"suggestion_id":"{suggestion_id}"}}"#),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{matched}");
        assert_eq!(matched["match_status"], "MATCHED");
        assert_eq!(matched["matched_entry_id"], payment_entry_id);
        let imported: (i64, String, Option<String>) = sqlx::query_as(
            "SELECT amount_xof, match_status, matched_entry_id FROM statement_lines WHERE id = $1",
        )
        .bind(&line_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(
            imported,
            (
                -118000,
                "MATCHED".to_owned(),
                Some(payment_entry_id.clone())
            )
        );
        let match_audits: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log \
             WHERE tenant_id = 'tenant-b' AND action = 'MATCH' AND entity_id = $1",
        )
        .bind(&line_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(match_audits, 1);

        // Relance après confirmation : ni doublon de suggestion,
        // ni second audit MATCH, montant importé toujours intact.
        let (status, _) = fetch_json_req(
            app.clone(),
            &tokens.b,
            "POST",
            &format!("/documents/{statement_document_id}/resume"),
            "",
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = fetch_json_req(
            app.clone(),
            &tokens.b,
            "POST",
            &format!("/tenants/tenant-b/statement-lines/{line_id}/match"),
            &format!(r#"{{"suggestion_id":"{suggestion_id}"}}"#),
        )
        .await?;
        assert_eq!(status, StatusCode::CONFLICT);
        let suggestion_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM match_suggestions \
             WHERE tenant_id = 'tenant-b' AND statement_line_id = $1",
        )
        .bind(&line_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(suggestion_count, 1);
        let match_audits: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log \
             WHERE tenant_id = 'tenant-b' AND action = 'MATCH' AND entity_id = $1",
        )
        .bind(&line_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(match_audits, 1);

        // 6. Rejet : une seconde facture fictive rejetée ne crée
        // aucune écriture comptabilisée.
        let reject_bytes = String::from_utf8_lossy(PILOT_TOGO_INVOICE_BYTES)
            .replace("114 INVOICE", "114 INVOICE REJECT")
            .replace("FACT-FICTIVE-TG-114-001", "FACT-FICTIVE-TG-114-002")
            .into_bytes();
        let (status, value) = upload(
            app.clone(),
            &tokens.b,
            "/documents",
            "application/pdf",
            reject_bytes,
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{value}");
        let rejected_document = value["document"].clone();
        assert_eq!(rejected_document["status"], "PENDING_HITL");
        let rejected_document_id = rejected_document["id"]
            .as_str()
            .expect("rejected document id")
            .to_owned();
        let rejected_task_id = rejected_document["hitl_task_id"]
            .as_str()
            .expect("rejected task id")
            .to_owned();
        assert_eq!(pilot_posted_count(&pool, &rejected_document_id).await?, 0);
        let (status, rejected) = fetch_json_req(
            app.clone(),
            &tokens.b,
            "POST",
            &format!("/hitl/{rejected_task_id}/reject"),
            r#"{"note":"Scénario pilote Togo fictif rejeté"}"#,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{rejected}");
        assert_eq!(rejected["status"], "REJECTED");
        assert_eq!(pilot_posted_count(&pool, &rejected_document_id).await?, 0);
        let (_, audit) =
            fetch_json(app, &tokens.b, &format!("/hitl/{rejected_task_id}/audit")).await;
        let actions: Vec<&str> = audit["entries"]
            .as_array()
            .expect("audit entries")
            .iter()
            .filter_map(|entry| entry["action"].as_str())
            .collect();
        assert_eq!(actions, ["SEND_TO_HITL", "REJECT"]);

        let _ = std::fs::remove_dir_all(storage_dir);
        Ok(())
    }

    // --- Pilote Togo navigateur réel (#114) : serveur de test -----
    //
    // Sert le vrai routeur api-server (handlers, migrations réelles
    // sur SQLite temporaire, CORS origine exacte) pour le test
    // Playwright `frontend/tests/pilot-togo-browser.spec.ts`, qui
    // pilote un vrai Chromium contre l'interface réelle. Seuls
    // l'OCR et l'IA sont simulés, aux frontières providers du
    // scénario pilote (Jev/Gemini/imputation fixtures) ; l'API
    // OHADA n'est jamais simulée.
    //
    // Pourquoi pas le binaire de production : en mode legacy son
    // entry stage est différé (aucune tâche HITL, donc aucun bouton
    // « Approuver »), et en mode Vertex les endpoints Google et
    // l'identité metadata sont codés en dur, non simulables en
    // local sans changement produit. Ce harnais test-only réutilise
    // donc exactement l'ingestion du scénario Rust ci-dessus.
    // Données 100 % fictives, jeton fictif local.
    //
    // Rejeu : voir fixtures/pilot-togo/README.md (test:browser).
    #[tokio::test]
    #[ignore = "serveur local pour le test navigateur pilote Togo (#114)"]
    async fn pilot_togo_browser_server() -> Result<()> {
        let port: u16 = std::env::var("PILOT_BROWSER_API_PORT")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(3100);
        let origin = std::env::var("PILOT_BROWSER_FRONTEND_ORIGIN")
            .unwrap_or_else(|_| "http://127.0.0.1:5173".to_owned());
        // Chemin fixe optionnel : le test navigateur relit la base
        // SQLite pour compter les audits MATCH (aucun endpoint API
        // ne les expose) ; sinon fichier temporaire unique.
        let db_path = std::env::var("PILOT_BROWSER_DB_PATH")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|_| {
                std::env::temp_dir().join(format!(
                    "ohada-pilot-browser-{}.db",
                    Uuid::new_v4().simple()
                ))
            });
        let database_url = format!("sqlite://{}?mode=rwc", db_path.display());
        run_migrations(&database_url).await?;
        let pool = connect_database(&database_url).await?;
        seed_accounts(&pool).await?;
        // Stockage documents dans le répertoire temporaire du test
        // navigateur (même dossier que la base) : nettoyé avec elle.
        let storage_dir = std::env::var("PILOT_BROWSER_STORAGE_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|_| test_storage_dir());
        // Jeton unique par exécution : prouve que les réponses de
        // démarrage viennent bien du processus lancé par le test.
        let token = std::env::var("PILOT_BROWSER_TOKEN")
            .unwrap_or_else(|_| "pilote-togo-browser-token-fictif".to_owned());
        let state = AppState::new(
            pool.clone(),
            b"pilote-togo-browser-hash-key-fictive-114".to_vec(),
        )?
        .with_storage_dir(storage_dir.clone())
        .with_cors_origins(vec![origin])
        .with_ingestion(pilot_togo_ingestion(storage_dir)?);
        state
            .bootstrap_tokens(vec![TenantCredential {
                tenant_id: "pilote-togo".to_owned(),
                actor_id: "reviewer-fictif".to_owned(),
                token,
                scopes: vec![ApiScope::Admin],
                country_code: Some(CountryCode::Tg),
            }])
            .await?;
        for journal in seed_default_journals("pilote-togo")? {
            sqlx::query(
                "INSERT INTO journal_codes (tenant_id, code, label, kind, is_active) \
                 VALUES ('pilote-togo', $1, $2, $3, 1)",
            )
            .bind(&journal.code)
            .bind(&journal.label)
            .bind(journal.kind.as_db_str())
            .execute(&pool)
            .await?;
        }
        sqlx::raw_sql(
            "INSERT INTO third_parties \
             (id, tenant_id, kind, name, tax_id, is_resident, created_at) \
             VALUES ('tp-fournisseur-fictif-tg-114', 'pilote-togo', 'SUPPLIER', \
                     'Fournisseur Fictif Pilote Togo', 'NIF-FICTIF-TG-114', 1, 'now'); \
             INSERT INTO financial_accounts \
             (id, tenant_id, kind, label, external_ref, ledger_account_code, \
              journal_code, is_active, created_at) \
             VALUES ('fa-banque-pilote-togo', 'pilote-togo', 'BANK', \
                     'Compte bancaire fictif pilote Togo', 'COMPTE-FICTIF-TG-114', \
                     '521', 'BQ', 1, 'now');",
        )
        .execute(&pool)
        .await?;
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
        eprintln!("pilot browser api listening on 127.0.0.1:{port}");
        axum::serve(listener, router(state)).await?;
        Ok(())
    }

    // --- Suggestion 1:1 (#114) : cas négatifs ---------------------
    //
    // Chaque cas sème une ligne de relevé fictive -118000 (tenant-b,
    // compte fa-bank-tenant-b, journal BQ, trésorerie 521) et des
    // candidats, puis relance la génération : aucune suggestion ne
    // doit sortir, la ligne reste UNMATCHED.

    async fn recon_seed_entry(
        pool: &AnyPool,
        id: &str,
        tenant_id: &str,
        status: &str,
        lines: &[(&str, i64, i64, &str)],
    ) -> Result<()> {
        sqlx::query(
            "INSERT INTO journal_entries \
             (id, tenant_id, journal_code, entry_date, description, status, created_at) \
             VALUES ($1, $2, 'BQ', '2026-01-07', 'paiement fictif #114', $3, 'now')",
        )
        .bind(id)
        .bind(tenant_id)
        .bind(status)
        .execute(pool)
        .await?;
        for (index, (account, debit, credit, role)) in lines.iter().enumerate() {
            sqlx::query(
                "INSERT INTO journal_lines \
                 (id, tenant_id, entry_id, line_no, account_code, debit, credit, line_role) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
            )
            .bind(format!("{id}-line-{}", index + 1))
            .bind(tenant_id)
            .bind(id)
            .bind(i32::try_from(index + 1).expect("line number"))
            .bind(account)
            .bind(debit)
            .bind(credit)
            .bind(role)
            .execute(pool)
            .await?;
        }
        Ok(())
    }

    async fn recon_seed_statement_line(pool: &AnyPool, suffix: &str) -> Result<String> {
        let document_id = format!("doc-recon-{suffix}");
        let line_id = format!("sl-recon-{suffix}");
        sqlx::query("INSERT INTO source_documents (id, tenant_id) VALUES ($1, 'tenant-b')")
            .bind(&document_id)
            .execute(pool)
            .await?;
        sqlx::query(
            "INSERT INTO statement_lines \
             (id, tenant_id, financial_account_id, document_id, line_no, value_date, \
              label, amount_xof, bank_ref, created_at) \
             VALUES ($1, 'tenant-b', 'fa-bank-tenant-b', $2, 1, '2026-01-07', \
                     'Paiement fictif #114', -118000, $3, 'now')",
        )
        .bind(&line_id)
        .bind(&document_id)
        .bind(format!("REF-RECON-{suffix}"))
        .execute(pool)
        .await?;
        Ok(document_id)
    }

    async fn recon_assert_no_suggestion(pool: &AnyPool, document_id: &str) -> Result<()> {
        let generated = crate::reconciliation::generate_for_document(
            pool,
            "tenant-b",
            document_id,
            "2026-01-07T00:00:00Z",
        )
        .await
        .map_err(anyhow::Error::msg)?;
        assert_eq!(generated, 0);
        let suggestions: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM match_suggestions s \
             JOIN statement_lines l ON l.id = s.statement_line_id \
             WHERE l.document_id = $1",
        )
        .bind(document_id)
        .fetch_one(pool)
        .await?;
        assert_eq!(suggestions, 0);
        let status: String =
            sqlx::query_scalar("SELECT match_status FROM statement_lines WHERE document_id = $1")
                .bind(document_id)
                .fetch_one(pool)
                .await?;
        assert_eq!(status, "UNMATCHED");
        Ok(())
    }

    const RECON_PAYMENT_LINES: &[(&str, i64, i64, &str)] = &[
        ("401", 118000, 0, "THIRD_PARTY"),
        ("521", 0, 118000, "PRINCIPAL"),
    ];

    #[tokio::test]
    async fn reconciliation_1_to_1_no_candidate_no_suggestion() -> Result<()> {
        let (_app, pool, _tokens) = test_app().await?;
        // Seule une écriture de facture POSTED du même montant TTC :
        // aucun mouvement de trésorerie, donc aucun candidat.
        recon_seed_entry(
            &pool,
            "entry-recon-invoice",
            "tenant-b",
            "POSTED",
            &[
                ("604", 100000, 0, "PRINCIPAL"),
                ("4452", 18000, 0, "VAT_INPUT"),
                ("401", 0, 118000, "THIRD_PARTY"),
            ],
        )
        .await?;
        let document_id = recon_seed_statement_line(&pool, "none").await?;
        recon_assert_no_suggestion(&pool, &document_id).await
    }

    #[tokio::test]
    async fn reconciliation_1_to_1_tied_candidates_no_suggestion() -> Result<()> {
        let (_app, pool, _tokens) = test_app().await?;
        recon_seed_entry(
            &pool,
            "entry-recon-tie-1",
            "tenant-b",
            "POSTED",
            RECON_PAYMENT_LINES,
        )
        .await?;
        recon_seed_entry(
            &pool,
            "entry-recon-tie-2",
            "tenant-b",
            "POSTED",
            RECON_PAYMENT_LINES,
        )
        .await?;
        let document_id = recon_seed_statement_line(&pool, "tie").await?;
        recon_assert_no_suggestion(&pool, &document_id).await
    }

    #[tokio::test]
    async fn reconciliation_1_to_1_unposted_candidate_no_suggestion() -> Result<()> {
        let (_app, pool, _tokens) = test_app().await?;
        recon_seed_entry(
            &pool,
            "entry-recon-pending",
            "tenant-b",
            "PENDING_HITL",
            RECON_PAYMENT_LINES,
        )
        .await?;
        let document_id = recon_seed_statement_line(&pool, "pending").await?;
        recon_assert_no_suggestion(&pool, &document_id).await
    }

    #[tokio::test]
    async fn reconciliation_1_to_1_other_tenant_candidate_no_suggestion() -> Result<()> {
        let (_app, pool, _tokens) = test_app().await?;
        recon_seed_entry(
            &pool,
            "entry-recon-other",
            "tenant-a",
            "POSTED",
            RECON_PAYMENT_LINES,
        )
        .await?;
        let document_id = recon_seed_statement_line(&pool, "other-tenant").await?;
        recon_assert_no_suggestion(&pool, &document_id).await
    }

    #[tokio::test]
    async fn reconciliation_1_to_1_opposite_sign_no_suggestion() -> Result<()> {
        let (_app, pool, _tokens) = test_app().await?;
        // Encaissement +118000 (521 débit) face à un décaissement
        // importé -118000 : même valeur absolue, sens opposé.
        recon_seed_entry(
            &pool,
            "entry-recon-opposite",
            "tenant-b",
            "POSTED",
            &[
                ("521", 118000, 0, "PRINCIPAL"),
                ("411", 0, 118000, "THIRD_PARTY"),
            ],
        )
        .await?;
        let document_id = recon_seed_statement_line(&pool, "opposite").await?;
        recon_assert_no_suggestion(&pool, &document_id).await
    }

    // --- Unicité écriture <-> ligne (#114, reprise) ----------------
    //
    // Une écriture n'est proposée qu'à une seule ligne : deux lignes
    // correspondant à la même écriture => aucune proposition, quel
    // que soit l'ordre du fichier. Réservation active en base
    // (0018), libération à l'ignore, confirmation revalidée.

    async fn recon_seed_two_lines(
        pool: &AnyPool,
        suffix: &str,
        reversed_order: bool,
    ) -> Result<String> {
        let document_id = format!("doc-recon-{suffix}");
        sqlx::query("INSERT INTO source_documents (id, tenant_id) VALUES ($1, 'tenant-b')")
            .bind(&document_id)
            .execute(pool)
            .await?;
        // Mêmes deux lignes fictives ; seul l'ordre dans le fichier
        // (line_no) change entre les deux variantes.
        let labels = if reversed_order {
            ["Paiement fictif B", "Paiement fictif A"]
        } else {
            ["Paiement fictif A", "Paiement fictif B"]
        };
        for (index, label) in labels.iter().enumerate() {
            sqlx::query(
                "INSERT INTO statement_lines \
                 (id, tenant_id, financial_account_id, document_id, line_no, value_date, \
                  label, amount_xof, bank_ref, created_at) \
                 VALUES ($1, 'tenant-b', 'fa-bank-tenant-b', $2, $3, '2026-01-07', \
                         $4, -118000, $5, 'now')",
            )
            .bind(format!("sl-recon-{suffix}-{}", index + 1))
            .bind(&document_id)
            .bind(i32::try_from(index + 1).expect("line number"))
            .bind(label)
            .bind(format!("REF-RECON-{suffix}-{}", index + 1))
            .execute(pool)
            .await?;
        }
        Ok(document_id)
    }

    #[tokio::test]
    async fn reconciliation_1_to_1_two_lines_same_entry_no_suggestion_any_order() -> Result<()> {
        for (suffix, reversed_order) in [("two-lines", false), ("two-lines-rev", true)] {
            let (_app, pool, _tokens) = test_app().await?;
            recon_seed_entry(
                &pool,
                "entry-recon-shared",
                "tenant-b",
                "POSTED",
                RECON_PAYMENT_LINES,
            )
            .await?;
            let document_id = recon_seed_two_lines(&pool, suffix, reversed_order).await?;
            let generated = crate::reconciliation::generate_for_document(
                &pool,
                "tenant-b",
                &document_id,
                "2026-01-07T00:00:00Z",
            )
            .await
            .map_err(anyhow::Error::msg)?;
            assert_eq!(generated, 0, "ordre inverse={reversed_order}");
            let suggestions: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM match_suggestions \n                 WHERE tenant_id = 'tenant-b' AND candidate_entry_id = 'entry-recon-shared'",
            )
            .fetch_one(&pool)
            .await?;
            assert_eq!(suggestions, 0);
            let claims: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM match_entry_claims WHERE tenant_id = 'tenant-b'",
            )
            .fetch_one(&pool)
            .await?;
            assert_eq!(claims, 0);
            let unmatched: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM statement_lines \
                 WHERE document_id = $1 AND match_status = 'UNMATCHED'",
            )
            .bind(&document_id)
            .fetch_one(&pool)
            .await?;
            assert_eq!(unmatched, 2, "les deux lignes restent a arbitrer");
        }
        Ok(())
    }

    #[tokio::test]
    async fn reconciliation_1_to_1_claim_blocks_second_import_until_ignored() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        recon_seed_entry(
            &pool,
            "entry-recon-claimed",
            "tenant-b",
            "POSTED",
            RECON_PAYMENT_LINES,
        )
        .await?;
        let first_doc = recon_seed_statement_line(&pool, "claim-first").await?;
        let generated = crate::reconciliation::generate_for_document(
            &pool,
            "tenant-b",
            &first_doc,
            "2026-01-07T00:00:00Z",
        )
        .await
        .map_err(anyhow::Error::msg)?;
        assert_eq!(generated, 1);

        // Second import, même montant : l'écriture est déjà réservée
        // pour la première ligne, aucune proposition.
        let second_doc = recon_seed_statement_line(&pool, "claim-second").await?;
        recon_assert_no_suggestion(&pool, &second_doc).await?;

        // Garde en base : une seconde réservation de la même
        // écriture est physiquement refusée.
        let duplicate_claim = sqlx::query(
            "INSERT INTO match_entry_claims \
             (tenant_id, candidate_entry_id, statement_line_id, suggestion_id, created_at) \
             VALUES ('tenant-b', 'entry-recon-claimed', 'sl-recon-claim-second', NULL, 'now')",
        )
        .execute(&pool)
        .await;
        assert!(duplicate_claim.is_err(), "unicite reservation (0018)");

        // L'humain ignore la première ligne : réservation libérée,
        // la seconde ligne peut recevoir la proposition.
        let response = request(
            app,
            &tokens.b,
            "POST",
            "/tenants/tenant-b/statement-lines/sl-recon-claim-first/ignore",
            r#"{"note":"doublon fictif"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let generated = crate::reconciliation::generate_for_document(
            &pool,
            "tenant-b",
            &second_doc,
            "2026-01-07T00:00:00Z",
        )
        .await
        .map_err(anyhow::Error::msg)?;
        assert_eq!(generated, 1);
        let candidate: String = sqlx::query_scalar(
            "SELECT candidate_entry_id FROM match_suggestions \
             WHERE tenant_id = 'tenant-b' AND statement_line_id = 'sl-recon-claim-second'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(candidate, "entry-recon-claimed");
        Ok(())
    }

    // --- Recalcul après comptabilisation (#184) -------------------
    //
    // Import d'abord, écriture comptabilisée ensuite : la suggestion
    // doit apparaître sans réimport, par les vrais endpoints. Les
    // suggestions sont append-only (0007) : l'annulation (extourne)
    // désactive la suggestion (ligne UNMATCHED, réservation libérée,
    // GET vide), elle ne supprime pas la ligne d'historique.

    fn recon_payment_entry_json(amount: i64) -> String {
        format!(
            r#"{{"confidence_bp": 10000, "description": "Paiement fictif #184",
                 "entry_date": "2026-01-07", "journal_code": "BQ",
                 "lines": [
                   {{"account_code": "401", "amount_xof": "{amount}",
                     "line_role": "THIRD_PARTY", "side": "DEBIT"}},
                   {{"account_code": "521", "amount_xof": "{amount}",
                     "line_role": "PRINCIPAL", "side": "CREDIT"}}]}}"#
        )
    }

    async fn recon_get_suggestions(app: Router, token: &str, line_id: &str) -> Vec<Value> {
        let (status, value) = fetch_json(
            app,
            token,
            &format!("/tenants/tenant-b/match-suggestions?statement_line_id={line_id}"),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{value}");
        value["suggestions"]
            .as_array()
            .expect("suggestions array")
            .clone()
    }

    async fn recon_line_status(pool: &AnyPool, line_id: &str) -> Result<String> {
        Ok(
            sqlx::query_scalar("SELECT match_status FROM statement_lines WHERE id = $1")
                .bind(line_id)
                .fetch_one(pool)
                .await?,
        )
    }

    #[tokio::test]
    async fn reconciliation_recalculated_when_entry_posted_after_import() -> Result<()> {
        let storage_dir = test_storage_dir();
        let (app, pool, tokens) =
            test_app_with_ingestion(Some(pilot_togo_ingestion(storage_dir.clone())?)).await?;

        // 1. Import du relevé d'abord : aucune écriture candidate,
        //    ligne « sans suggestion ».
        let (status, value) = upload(
            app.clone(),
            &tokens.b,
            "/documents?financial_account_id=fa-bank-tenant-b",
            "application/pdf",
            PILOT_TOGO_STATEMENT_BYTES.to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{value}");
        let statement_document_id = value["document"]["id"]
            .as_str()
            .expect("statement document id")
            .to_owned();
        let (status, lines) = fetch_json(
            app.clone(),
            &tokens.b,
            "/tenants/tenant-b/financial-accounts/fa-bank-tenant-b/statement-lines",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let line = lines["lines"]
            .as_array()
            .expect("statement lines")
            .iter()
            .find(|line| line["document_id"] == statement_document_id)
            .expect("imported statement line")
            .clone();
        let line_id = line["id"].as_str().expect("line id").to_owned();
        assert_eq!(line["match_status"], "UNMATCHED");
        assert!(recon_get_suggestions(app.clone(), &tokens.b, &line_id)
            .await
            .is_empty());

        // 2. Comptabilisation ensuite, sans réimport : la suggestion
        //    apparaît et le compteur dashboard (SUGGESTED =
        //    « avec suggestion ») suit.
        sqlx::query(
            "INSERT INTO third_parties \
             (id, tenant_id, kind, name, tax_id, is_resident, created_at) \
             VALUES ('tp-fournisseur-fictif-tg-114', 'tenant-b', 'SUPPLIER', \
                     'Fournisseur Fictif Pilote Togo', 'NIF-FICTIF-TG-114', 1, 'now')",
        )
        .execute(&pool)
        .await?;
        let (status, payment) = fetch_json_req(
            app.clone(),
            &tokens.b,
            "POST",
            "/tenants/tenant-b/journal-entries",
            PILOT_TOGO_PAYMENT_ENTRY,
        )
        .await?;
        assert_eq!(status, StatusCode::CREATED, "{payment}");
        assert_eq!(payment["status"], "POSTED");
        let payment_entry_id = payment["id"].as_str().expect("payment id").to_owned();

        let suggestions = recon_get_suggestions(app.clone(), &tokens.b, &line_id).await;
        assert_eq!(suggestions.len(), 1, "{suggestions:?}");
        assert_eq!(suggestions[0]["candidate_entry_id"], payment_entry_id);
        assert_eq!(suggestions[0]["score"], 9000);
        assert_eq!(recon_line_status(&pool, &line_id).await?, "SUGGESTED");

        // 3. Idempotence : second recalcul (écriture sans rapport
        //    comptabilisée) et réimport du même relevé refusé : une
        //    seule suggestion, une seule réservation.
        let (status, other) = fetch_json_req(
            app.clone(),
            &tokens.b,
            "POST",
            "/tenants/tenant-b/journal-entries",
            &recon_payment_entry_json(50000),
        )
        .await?;
        assert_eq!(status, StatusCode::CREATED, "{other}");
        let (status, _) = upload(
            app.clone(),
            &tokens.b,
            "/documents?financial_account_id=fa-bank-tenant-b",
            "application/pdf",
            PILOT_TOGO_STATEMENT_BYTES.to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(
            recon_get_suggestions(app.clone(), &tokens.b, &line_id)
                .await
                .len(),
            1
        );
        let suggestion_rows: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM match_suggestions \
             WHERE tenant_id = 'tenant-b' AND statement_line_id = $1",
        )
        .bind(&line_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(suggestion_rows, 1);
        let claims: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM match_entry_claims WHERE tenant_id = 'tenant-b'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(claims, 1);

        // 4. Annulation (extourne) de l'écriture : la suggestion
        //    née d'elle est retirée, ligne « sans suggestion »,
        //    réservation libérée. L'historique append-only reste.
        let (status, reversed) = fetch_json_req(
            app.clone(),
            &tokens.b,
            "POST",
            &format!("/entries/{payment_entry_id}/reverse"),
            "",
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{reversed}");
        assert_eq!(recon_line_status(&pool, &line_id).await?, "UNMATCHED");
        assert!(recon_get_suggestions(app.clone(), &tokens.b, &line_id)
            .await
            .is_empty());
        let claims: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM match_entry_claims WHERE tenant_id = 'tenant-b'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(claims, 0);

        // 5. Écriture de remplacement comptabilisée : nouvelle
        //    suggestion vers elle, l'historique désactivé ne bloque
        //    pas le recalcul.
        let (status, replacement) = fetch_json_req(
            app.clone(),
            &tokens.b,
            "POST",
            "/tenants/tenant-b/journal-entries",
            PILOT_TOGO_PAYMENT_ENTRY,
        )
        .await?;
        assert_eq!(status, StatusCode::CREATED, "{replacement}");
        let replacement_id = replacement["id"]
            .as_str()
            .expect("replacement id")
            .to_owned();
        assert_ne!(replacement_id, payment_entry_id);
        let suggestions = recon_get_suggestions(app.clone(), &tokens.b, &line_id).await;
        assert_eq!(suggestions.len(), 1, "{suggestions:?}");
        assert_eq!(suggestions[0]["candidate_entry_id"], replacement_id);
        assert_eq!(recon_line_status(&pool, &line_id).await?, "SUGGESTED");

        let _ = std::fs::remove_dir_all(storage_dir);
        Ok(())
    }

    #[tokio::test]
    async fn reconciliation_recalc_no_match_ignored_and_matched_lines_untouched() -> Result<()> {
        // Écriture sans correspondance : aucune suggestion.
        let (app, pool, tokens) = test_app().await?;
        let _document_id = recon_seed_statement_line(&pool, "recalc-nomatch").await?;
        let (status, entry) = fetch_json_req(
            app.clone(),
            &tokens.b,
            "POST",
            "/tenants/tenant-b/journal-entries",
            &recon_payment_entry_json(50000),
        )
        .await?;
        assert_eq!(status, StatusCode::CREATED, "{entry}");
        assert_eq!(
            recon_line_status(&pool, "sl-recon-recalc-nomatch").await?,
            "UNMATCHED"
        );
        assert!(
            recon_get_suggestions(app, &tokens.b, "sl-recon-recalc-nomatch")
                .await
                .is_empty()
        );

        // Ligne ignorée : pas de nouvelle suggestion, même exacte.
        let (app, pool, tokens) = test_app().await?;
        let _document_id = recon_seed_statement_line(&pool, "recalc-ignored").await?;
        let response = request(
            app.clone(),
            &tokens.b,
            "POST",
            "/tenants/tenant-b/statement-lines/sl-recon-recalc-ignored/ignore",
            r#"{"note":"ignorée fictive #184"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let (status, entry) = fetch_json_req(
            app.clone(),
            &tokens.b,
            "POST",
            "/tenants/tenant-b/journal-entries",
            &recon_payment_entry_json(118000),
        )
        .await?;
        assert_eq!(status, StatusCode::CREATED, "{entry}");
        assert_eq!(
            recon_line_status(&pool, "sl-recon-recalc-ignored").await?,
            "IGNORED"
        );
        assert!(
            recon_get_suggestions(app, &tokens.b, "sl-recon-recalc-ignored")
                .await
                .is_empty()
        );

        // Ligne déjà rapprochée : le recalcul ne la touche pas et
        // ne crée pas de seconde suggestion.
        let (app, pool, tokens) = test_app().await?;
        recon_seed_entry(
            &pool,
            "entry-recon-recalc-matched",
            "tenant-b",
            "POSTED",
            RECON_PAYMENT_LINES,
        )
        .await?;
        let document_id = recon_seed_statement_line(&pool, "recalc-matched").await?;
        let generated = crate::reconciliation::generate_for_document(
            &pool,
            "tenant-b",
            &document_id,
            "2026-01-07T00:00:00Z",
        )
        .await
        .map_err(anyhow::Error::msg)?;
        assert_eq!(generated, 1);
        let suggestion_id: String = sqlx::query_scalar(
            "SELECT id FROM match_suggestions \
             WHERE tenant_id = 'tenant-b' AND statement_line_id = 'sl-recon-recalc-matched'",
        )
        .fetch_one(&pool)
        .await?;
        let (status, matched) = fetch_json_req(
            app.clone(),
            &tokens.b,
            "POST",
            "/tenants/tenant-b/statement-lines/sl-recon-recalc-matched/match",
            &format!(r#"{{"suggestion_id":"{suggestion_id}"}}"#),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{matched}");
        let (status, entry) = fetch_json_req(
            app.clone(),
            &tokens.b,
            "POST",
            "/tenants/tenant-b/journal-entries",
            &recon_payment_entry_json(118000),
        )
        .await?;
        assert_eq!(status, StatusCode::CREATED, "{entry}");
        let line: (String, Option<String>) = sqlx::query_as(
            "SELECT match_status, matched_entry_id FROM statement_lines \
             WHERE id = 'sl-recon-recalc-matched'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(
            line,
            (
                "MATCHED".to_owned(),
                Some("entry-recon-recalc-matched".to_owned())
            )
        );
        let suggestion_rows: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM match_suggestions \
             WHERE tenant_id = 'tenant-b' AND statement_line_id = 'sl-recon-recalc-matched'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(suggestion_rows, 1);
        Ok(())
    }

    #[tokio::test]
    async fn reconciliation_recalculated_on_hitl_approve_and_posted_correction() -> Result<()> {
        // Approbation HITL : l'écriture passe POSTED après l'import.
        let (app, pool, tokens) = test_app().await?;
        let _document_id = recon_seed_statement_line(&pool, "recalc-approve").await?;
        recon_seed_entry(
            &pool,
            "entry-recon-recalc-approve",
            "tenant-b",
            "PENDING_HITL",
            RECON_PAYMENT_LINES,
        )
        .await?;
        sqlx::query(
            "INSERT INTO hitl_tasks (id, tenant_id, entry_id, status, created_at) \
             VALUES ('task-recon-recalc-approve', 'tenant-b', \
                     'entry-recon-recalc-approve', 'OPEN', 'now')",
        )
        .execute(&pool)
        .await?;
        assert!(
            recon_get_suggestions(app.clone(), &tokens.b, "sl-recon-recalc-approve")
                .await
                .is_empty()
        );
        let (status, approved) = fetch_json_req(
            app.clone(),
            &tokens.b,
            "POST",
            "/hitl/task-recon-recalc-approve/approve",
            r#"{"note":"validé fictif #184"}"#,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{approved}");
        assert_eq!(approved["status"], "POSTED");
        let suggestions =
            recon_get_suggestions(app.clone(), &tokens.b, "sl-recon-recalc-approve").await;
        assert_eq!(suggestions.len(), 1, "{suggestions:?}");
        assert_eq!(
            suggestions[0]["candidate_entry_id"],
            "entry-recon-recalc-approve"
        );
        assert_eq!(
            recon_line_status(&pool, "sl-recon-recalc-approve").await?,
            "SUGGESTED"
        );

        // Correction d'une écriture POSTED déjà suggérée : extourne
        // + remplacement, la suggestion suit le remplacement.
        let (app, pool, tokens) = test_app().await?;
        recon_seed_entry(
            &pool,
            "entry-recon-recalc-correct",
            "tenant-b",
            "POSTED",
            RECON_PAYMENT_LINES,
        )
        .await?;
        sqlx::query(
            "INSERT INTO hitl_tasks \
             (id, tenant_id, entry_id, status, created_at, resolved_by, resolved_at) \
             VALUES ('task-recon-recalc-correct', 'tenant-b', \
                     'entry-recon-recalc-correct', 'APPROVED', 'now', 'test', 'now')",
        )
        .execute(&pool)
        .await?;
        let document_id = recon_seed_statement_line(&pool, "recalc-correct").await?;
        let generated = crate::reconciliation::generate_for_document(
            &pool,
            "tenant-b",
            &document_id,
            "2026-01-07T00:00:00Z",
        )
        .await
        .map_err(anyhow::Error::msg)?;
        assert_eq!(generated, 1);
        let (status, corrected) = fetch_json_req(
            app.clone(),
            &tokens.b,
            "POST",
            "/hitl/task-recon-recalc-correct/correct",
            r#"{"note":"correction fictive #184","lines":[
                {"account_code":"401","debit":"118000","credit":"0","line_role":"THIRD_PARTY"},
                {"account_code":"521","debit":"0","credit":"118000","line_role":"PRINCIPAL"}]}"#,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{corrected}");
        let replacement_id = corrected["replacement_entry_id"]
            .as_str()
            .expect("replacement id")
            .to_owned();
        let suggestions = recon_get_suggestions(app, &tokens.b, "sl-recon-recalc-correct").await;
        assert_eq!(suggestions.len(), 1, "{suggestions:?}");
        assert_eq!(suggestions[0]["candidate_entry_id"], replacement_id);
        assert_eq!(
            recon_line_status(&pool, "sl-recon-recalc-correct").await?,
            "SUGGESTED"
        );
        Ok(())
    }

    #[tokio::test]
    async fn match_confirmation_refuses_reversed_payment_then_replacement_works() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        recon_seed_entry(
            &pool,
            "entry-recon-stale",
            "tenant-b",
            "POSTED",
            RECON_PAYMENT_LINES,
        )
        .await?;
        let document_id = recon_seed_statement_line(&pool, "stale").await?;
        let generated = crate::reconciliation::generate_for_document(
            &pool,
            "tenant-b",
            &document_id,
            "2026-01-07T00:00:00Z",
        )
        .await
        .map_err(anyhow::Error::msg)?;
        assert_eq!(generated, 1);
        let suggestion_id: String = sqlx::query_scalar(
            "SELECT id FROM match_suggestions \
             WHERE tenant_id = 'tenant-b' AND statement_line_id = 'sl-recon-stale'",
        )
        .fetch_one(&pool)
        .await?;

        // Le paiement est extourné après la création de la suggestion.
        sqlx::query(
            "INSERT INTO journal_entries \
             (id, tenant_id, journal_code, entry_date, description, status, \
              reverses_entry_id, created_at) \
             VALUES ('entry-recon-stale-reversal', 'tenant-b', 'BQ', '2026-01-08', \
                     'extourne fictive #114', 'POSTED', 'entry-recon-stale', 'now')",
        )
        .execute(&pool)
        .await?;

        let response = request(
            app.clone(),
            &tokens.b,
            "POST",
            "/tenants/tenant-b/statement-lines/sl-recon-stale/match",
            &format!(r#"{{"suggestion_id":"{suggestion_id}"}}"#),
        )
        .await;
        assert_eq!(response.status(), StatusCode::CONFLICT);
        // État cohérent : ligne toujours SUGGESTED, montant importé
        // intact, aucun audit MATCH.
        let line: (String, i64, Option<String>) = sqlx::query_as(
            "SELECT match_status, amount_xof, matched_entry_id FROM statement_lines \
             WHERE id = 'sl-recon-stale'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(line, ("SUGGESTED".to_owned(), -118000, None));
        let audits: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log WHERE tenant_id = 'tenant-b' AND action = 'MATCH'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(audits, 0);

        // Cycle de vie : une nouvelle écriture de paiement (remplacement)
        // reste proposable et confirmable sur une nouvelle ligne.
        recon_seed_entry(
            &pool,
            "entry-recon-replacement",
            "tenant-b",
            "POSTED",
            RECON_PAYMENT_LINES,
        )
        .await?;
        let replacement_doc = recon_seed_statement_line(&pool, "replacement").await?;
        let generated = crate::reconciliation::generate_for_document(
            &pool,
            "tenant-b",
            &replacement_doc,
            "2026-01-07T00:00:00Z",
        )
        .await
        .map_err(anyhow::Error::msg)?;
        assert_eq!(generated, 1);
        let replacement_suggestion: (String, String) = sqlx::query_as(
            "SELECT id, candidate_entry_id FROM match_suggestions \
             WHERE tenant_id = 'tenant-b' AND statement_line_id = 'sl-recon-replacement'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(replacement_suggestion.1, "entry-recon-replacement");
        let response = request(
            app,
            &tokens.b,
            "POST",
            "/tenants/tenant-b/statement-lines/sl-recon-replacement/match",
            &format!(r#"{{"suggestion_id":"{}"}}"#, replacement_suggestion.0),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let audits: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log WHERE tenant_id = 'tenant-b' AND action = 'MATCH'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(audits, 1);
        Ok(())
    }

    #[tokio::test]
    async fn match_confirmation_refuses_entry_already_matched_elsewhere() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        recon_seed_entry(
            &pool,
            "entry-recon-double",
            "tenant-b",
            "POSTED",
            RECON_PAYMENT_LINES,
        )
        .await?;
        // Suggestions historiques semées sur deux lignes, sans
        // réservation (état pré-0018) : la première confirmation
        // gagne, la seconde est refusée.
        let first_doc = recon_seed_statement_line(&pool, "double-first").await?;
        let second_doc = recon_seed_statement_line(&pool, "double-second").await?;
        let _ = (first_doc, second_doc);
        for (suggestion, line) in [
            ("sug-recon-double-1", "sl-recon-double-first"),
            ("sug-recon-double-2", "sl-recon-double-second"),
        ] {
            sqlx::query(
                "INSERT INTO match_suggestions \
                 (id, tenant_id, statement_line_id, candidate_entry_id, score, \
                  rule_applied, created_at) \
                 VALUES ($1, 'tenant-b', $2, 'entry-recon-double', 9000, 'AMOUNT_DATE', 'now')",
            )
            .bind(suggestion)
            .bind(line)
            .execute(&pool)
            .await?;
        }
        let response = request(
            app.clone(),
            &tokens.b,
            "POST",
            "/tenants/tenant-b/statement-lines/sl-recon-double-first/match",
            r#"{"suggestion_id":"sug-recon-double-1"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let response = request(
            app,
            &tokens.b,
            "POST",
            "/tenants/tenant-b/statement-lines/sl-recon-double-second/match",
            r#"{"suggestion_id":"sug-recon-double-2"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let matched: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM statement_lines \
             WHERE tenant_id = 'tenant-b' AND match_status = 'MATCHED' \
               AND matched_entry_id = 'entry-recon-double'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(matched, 1);
        let audits: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log WHERE tenant_id = 'tenant-b' AND action = 'MATCH'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(audits, 1);
        // Garde en base : même un UPDATE direct ne peut pas créer un
        // second MATCHED sur la même écriture (index partiel 0018).
        let direct = sqlx::query(
            "UPDATE statement_lines \
             SET match_status = 'MATCHED', matched_entry_id = 'entry-recon-double' \
             WHERE id = 'sl-recon-double-second'",
        )
        .execute(&pool)
        .await;
        assert!(direct.is_err(), "index unique partiel MATCHED (0018)");
        Ok(())
    }

    fn step_view<'a>(document: &'a Value, step: &str) -> &'a Value {
        document["ingestion_steps"]
            .as_array()
            .expect("ingestion_steps array")
            .iter()
            .find(|view| view["step"] == step)
            .expect("step present")
    }

    async fn ingestion_counts(pool: &AnyPool, document_id: &str) -> Result<(i64, i64, i64, i64)> {
        Ok((
            sqlx::query_scalar("SELECT COUNT(*) FROM extractions WHERE document_id = $1")
                .bind(document_id)
                .fetch_one(pool)
                .await?,
            sqlx::query_scalar("SELECT COUNT(*) FROM journal_entries WHERE document_id = $1")
                .bind(document_id)
                .fetch_one(pool)
                .await?,
            sqlx::query_scalar("SELECT COUNT(*) FROM hitl_tasks WHERE document_id = $1")
                .bind(document_id)
                .fetch_one(pool)
                .await?,
            sqlx::query_scalar(
                "SELECT COUNT(*) FROM proposal_hitl_entries p \
                 JOIN extractions e ON e.tenant_id = p.tenant_id AND e.id = p.extraction_id \
                 WHERE e.document_id = $1",
            )
            .bind(document_id)
            .fetch_one(pool)
            .await?,
        ))
    }

    /// #107 kill-and-resume + duplicate: extraction fails (provider
    /// error persisted with backoff), explicit resume from the stored
    /// file succeeds exactly once; a second resume and a duplicate
    /// upload create nothing new.
    #[tokio::test]
    async fn durable_resume_after_extraction_failure_single_result() -> Result<()> {
        let storage_dir = test_storage_dir();
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut ingestion = suggestion_ingestion(storage_dir.clone())?;
        ingestion.gemini = Arc::new(FlakyGemini {
            failures_left: std::sync::atomic::AtomicUsize::new(1),
            calls: calls.clone(),
            response: INVOICE_EXTRACTION.to_owned(),
        });
        let (app, pool, tokens) = test_app_with_ingestion(Some(ingestion)).await?;
        let bytes = b"%PDF-1.4 durable resume".to_vec();
        let (status, value) = upload(
            app.clone(),
            &tokens.a,
            "/documents",
            "application/pdf",
            bytes.clone(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let document = &value["document"];
        assert_eq!(document["status"], "ERROR");
        let document_id = document["id"].as_str().unwrap().to_owned();
        assert_eq!(step_view(document, "TRIAGE")["status"], "SUCCEEDED");
        let extraction_step = step_view(document, "EXTRACTION");
        assert_eq!(extraction_step["status"], "FAILED");
        assert_eq!(extraction_step["attempt"], 1);
        assert!(extraction_step["next_retry_at"].is_string());
        assert!(extraction_step["error_message"].is_string());
        assert_eq!(step_view(document, "ENTRY")["status"], "PENDING");
        assert_eq!(ingestion_counts(&pool, &document_id).await?, (0, 0, 0, 0));
        // Every transition audited: TRIAGE RUNNING/SUCCEEDED,
        // EXTRACTION RUNNING/FAILED.
        let audits: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log \
             WHERE tenant_id = 'tenant-a' AND action = 'INGESTION_STEP' AND entity_id = $1",
        )
        .bind(&document_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(audits, 4);

        // Resume requires hitl scope and the owning tenant.
        let resume_uri = format!("/documents/{document_id}/resume");
        assert_eq!(
            fetch_json_req(app.clone(), &tokens.read_a, "POST", &resume_uri, "")
                .await?
                .0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            fetch_json_req(app.clone(), &tokens.b, "POST", &resume_uri, "")
                .await?
                .0,
            StatusCode::NOT_FOUND
        );

        // Explicit resume bypasses the backoff, reuses the stored
        // file, and lands the single proposal in HITL.
        let (status, value) =
            fetch_json_req(app.clone(), &tokens.a, "POST", &resume_uri, "").await?;
        assert_eq!(status, StatusCode::OK, "{value}");
        let document = &value["document"];
        assert_eq!(document["status"], "PENDING_HITL");
        assert_eq!(document["error_message"], Value::Null);
        assert_eq!(step_view(document, "EXTRACTION")["status"], "SUCCEEDED");
        assert_eq!(step_view(document, "EXTRACTION")["attempt"], 2);
        assert_eq!(step_view(document, "ENTRY")["status"], "SUCCEEDED");
        assert_eq!(step_view(document, "STATEMENT_LINES")["status"], "SKIPPED");
        assert_eq!(ingestion_counts(&pool, &document_id).await?, (1, 1, 1, 1));
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
        let entry_id = document["entry_id"].clone();
        let task_id = document["hitl_task_id"].clone();

        // Second resume: terminal steps never re-run.
        let (status, value) =
            fetch_json_req(app.clone(), &tokens.a, "POST", &resume_uri, "").await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(value["document"]["entry_id"], entry_id);
        assert_eq!(value["document"]["hitl_task_id"], task_id);
        assert_eq!(ingestion_counts(&pool, &document_id).await?, (1, 1, 1, 1));
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);

        // Duplicate upload of the same bytes: 409, still one of each.
        let (status, _) = upload(app, &tokens.a, "/documents", "application/pdf", bytes).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(ingestion_counts(&pool, &document_id).await?, (1, 1, 1, 1));
        let _ = std::fs::remove_dir_all(storage_dir);
        Ok(())
    }

    /// #107 restart: a document interrupted during extraction (stale
    /// RUNNING) is resumed by the startup/periodic scan on a fresh app
    /// instance over the same database, without duplicates; the scan
    /// respects the backoff before that.
    #[tokio::test]
    async fn durable_restart_scan_resumes_interrupted_extraction() -> Result<()> {
        let storage_dir = test_storage_dir();
        let mut ingestion = suggestion_ingestion(storage_dir.clone())?;
        ingestion.gemini = Arc::new(FailingGemini);
        let (app, pool, tokens) = test_app_with_ingestion(Some(ingestion)).await?;
        let (status, value) = upload(
            app,
            &tokens.a,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 durable restart".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(value["document"]["status"], "ERROR");
        let document_id = value["document"]["id"].as_str().unwrap().to_owned();

        // Fresh instance ("restart") with a working provider.
        let restarted = AppState::new(pool.clone(), tokens.hash_key.clone())?
            .with_ingestion(suggestion_ingestion(storage_dir.clone())?);
        // Backoff not elapsed: the scan must not retry yet.
        assert_eq!(
            ingestion::resume_pending_ingestions(&restarted).await,
            0,
            "scan respects next_retry_at"
        );
        assert_eq!(ingestion_counts(&pool, &document_id).await?, (0, 0, 0, 0));

        // Simulate the kill: extraction claimed by the dead process.
        sqlx::query(
            "UPDATE ingestion_steps SET status = 'RUNNING', \
             started_at = '2020-01-01T00:00:00Z', next_retry_at = NULL \
             WHERE tenant_id = 'tenant-a' AND document_id = $1 AND step = 'EXTRACTION'",
        )
        .bind(&document_id)
        .execute(&pool)
        .await?;
        assert_eq!(ingestion::resume_pending_ingestions(&restarted).await, 1);
        assert_eq!(ingestion_counts(&pool, &document_id).await?, (1, 1, 1, 1));

        let app = router(restarted);
        let (status, value) =
            fetch_json(app.clone(), &tokens.a, &format!("/documents/{document_id}")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(value["document"]["status"], "PENDING_HITL");
        assert_eq!(
            step_view(&value["document"], "EXTRACTION")["status"],
            "SUCCEEDED"
        );
        // A later scan is a no-op: everything is terminal.
        let restarted = AppState::new(pool.clone(), tokens.hash_key.clone())?
            .with_ingestion(suggestion_ingestion(storage_dir.clone())?);
        assert_eq!(ingestion::resume_pending_ingestions(&restarted).await, 0);
        assert_eq!(ingestion_counts(&pool, &document_id).await?, (1, 1, 1, 1));
        let _ = std::fs::remove_dir_all(storage_dir);
        Ok(())
    }

    /// #118 review: the resume scan selects documents whose first
    /// unfinished step is executable BEFORE the LIMIT 20, so >20 older
    /// blocked documents (backoff pending, fresh RUNNING) cannot starve
    /// a ready document behind them.
    #[tokio::test]
    async fn durable_scan_ready_document_not_starved_by_blocked_documents() -> Result<()> {
        let storage_dir = test_storage_dir();
        let mut ingestion = suggestion_ingestion(storage_dir.clone())?;
        ingestion.gemini = Arc::new(FailingGemini);
        let (app, pool, tokens) = test_app_with_ingestion(Some(ingestion)).await?;
        let (status, value) = upload(
            app,
            &tokens.a,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 durable scan ready".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let ready_id = value["document"]["id"].as_str().unwrap().to_owned();
        // Ready: extraction failed, backoff elapsed.
        sqlx::query(
            "UPDATE ingestion_steps SET next_retry_at = '2020-01-01T00:00:00Z' \
             WHERE tenant_id = 'tenant-a' AND document_id = $1 AND step = 'EXTRACTION'",
        )
        .bind(&ready_id)
        .execute(&pool)
        .await?;
        // 25 older blocked documents: first unfinished step not
        // executable (future backoff or fresh RUNNING), later steps due.
        for i in 0..25 {
            let blocked_id = format!("doc-blocked-{i}");
            sqlx::query(
                "INSERT INTO source_documents \
                 (id, tenant_id, channel, storage_uri, sha256, mime_type, received_at) \
                 VALUES ($1, 'tenant-a', 'UPLOAD', '', $2, 'application/pdf', 'now')",
            )
            .bind(&blocked_id)
            .bind(format!("sha-blocked-{i}"))
            .execute(&pool)
            .await?;
            let (status, next_retry_at, started_at) = if i % 2 == 0 {
                ("FAILED", Some("2999-01-01T00:00:00Z"), None)
            } else {
                ("RUNNING", None, Some(ingestion::now_iso()))
            };
            for (step, step_status, retry, started) in [
                ("TRIAGE", status, next_retry_at, started_at.as_deref()),
                ("EXTRACTION", "PENDING", None, None),
                ("STATEMENT_LINES", "PENDING", None, None),
                ("ENTRY", "PENDING", None, None),
            ] {
                sqlx::query(
                    "INSERT INTO ingestion_steps \
                     (tenant_id, document_id, step, status, attempt, next_retry_at, \
                      started_at, created_at, updated_at) \
                     VALUES ('tenant-a', $1, $2, $3, 1, $4, $5, \
                             '2020-01-01T00:00:00Z', '2020-01-01T00:00:00Z')",
                )
                .bind(&blocked_id)
                .bind(step)
                .bind(step_status)
                .bind(retry)
                .bind(started)
                .execute(&pool)
                .await?;
            }
        }
        let restarted = AppState::new(pool.clone(), tokens.hash_key.clone())?
            .with_ingestion(suggestion_ingestion(storage_dir.clone())?);
        assert_eq!(
            ingestion::resume_pending_ingestions(&restarted).await,
            1,
            "ready document resumed despite 25 older blocked documents"
        );
        assert_eq!(ingestion_counts(&pool, &ready_id).await?, (1, 1, 1, 1));
        let _ = std::fs::remove_dir_all(storage_dir);
        Ok(())
    }

    /// #107: entry-stage failure is persisted and retryable; retries
    /// produce zero duplicated accounting entry / HITL task.
    #[tokio::test]
    async fn durable_entry_stage_failure_retry_no_duplicate_entry() -> Result<()> {
        let storage_dir = test_storage_dir();
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut ingestion = suggestion_ingestion(storage_dir.clone())?;
        ingestion.entry_stage = Arc::new(FlakyEntryStage {
            inner: ingestion.entry_stage.clone(),
            failures_left: std::sync::atomic::AtomicUsize::new(1),
            calls: calls.clone(),
        });
        let (app, pool, tokens) = test_app_with_ingestion(Some(ingestion)).await?;
        let (status, value) = upload(
            app.clone(),
            &tokens.a,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 durable entry retry".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let document = &value["document"];
        assert_eq!(document["status"], "ERROR");
        let document_id = document["id"].as_str().unwrap().to_owned();
        assert_eq!(step_view(document, "EXTRACTION")["status"], "SUCCEEDED");
        assert_eq!(step_view(document, "ENTRY")["status"], "FAILED");
        assert_eq!(step_view(document, "ENTRY")["attempt"], 1);
        assert_eq!(ingestion_counts(&pool, &document_id).await?, (1, 0, 0, 0));

        let resume_uri = format!("/documents/{document_id}/resume");
        for _ in 0..3 {
            let (status, value) =
                fetch_json_req(app.clone(), &tokens.a, "POST", &resume_uri, "").await?;
            assert_eq!(status, StatusCode::OK, "{value}");
            assert_eq!(value["document"]["status"], "PENDING_HITL");
        }
        assert_eq!(ingestion_counts(&pool, &document_id).await?, (1, 1, 1, 1));
        // One failed attempt + one successful; later resumes short-circuit.
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
        let _ = std::fs::remove_dir_all(storage_dir);
        Ok(())
    }

    /// #107: statement interrupted before its lines (financial account
    /// never persisted) resumes with the account supplied once; lines
    /// are inserted exactly once.
    #[tokio::test]
    async fn durable_statement_resume_inserts_lines_once() -> Result<()> {
        let storage_dir = test_storage_dir();
        let ingestion = Ingestion {
            storage_dir: storage_dir.clone(),
            jev: Arc::new(MockJev(ai_pipeline::JevTriage {
                is_accounting_document: true,
                document_type: Some(ai_pipeline::DocumentType::BankStatement),
                complexity: Some(ai_pipeline::DocumentComplexity::Complex),
                document_subtype: None,
            })),
            gemini: Arc::new(MockGemini {
                response: STATEMENT_EXTRACTION.to_owned(),
            }),
            entry_stage: Arc::new(FixtureEntryStage),
            pack_resolver: None,
            extraction_version: crate::ingestion::ExtractionVersion::V1,
        };
        let (app, pool, tokens) = test_app_with_ingestion(Some(ingestion)).await?;
        sqlx::query(
            "INSERT INTO financial_accounts (id, tenant_id, kind, label, ledger_account_code, journal_code, created_at) \
             VALUES ('fa-a', 'tenant-a', 'BANK', 'Banque test', '520', 'BQ', 'now'), \
                    ('fa-b', 'tenant-a', 'BANK', 'Autre banque', '520', 'BQ', 'now')",
        )
        .execute(&pool)
        .await?;
        let (status, value) = upload(
            app.clone(),
            &tokens.a,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 durable statement".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let document = &value["document"];
        assert_eq!(document["status"], "ERROR");
        let document_id = document["id"].as_str().unwrap().to_owned();
        assert_eq!(step_view(document, "STATEMENT_LINES")["status"], "FAILED");

        // #118 review: while the statement step is freshly RUNNING it
        // cannot resume, so the account must not be initialized yet.
        sqlx::query(
            "UPDATE ingestion_steps SET status = 'RUNNING', started_at = $1, \
             next_retry_at = NULL \
             WHERE tenant_id = 'tenant-a' AND document_id = $2 AND step = 'STATEMENT_LINES'",
        )
        .bind(ingestion::now_iso())
        .bind(&document_id)
        .execute(&pool)
        .await?;
        let (status, _) = fetch_json_req(
            app.clone(),
            &tokens.a,
            "POST",
            &format!("/documents/{document_id}/resume?financial_account_id=fa-a"),
            "",
        )
        .await?;
        assert_eq!(status, StatusCode::CONFLICT);
        let recorded: Option<String> =
            sqlx::query_scalar("SELECT financial_account_id FROM source_documents WHERE id = $1")
                .bind(&document_id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(recorded, None, "no initialization while step cannot resume");
        sqlx::query(
            "UPDATE ingestion_steps SET status = 'FAILED', started_at = NULL \
             WHERE tenant_id = 'tenant-a' AND document_id = $1 AND step = 'STATEMENT_LINES'",
        )
        .bind(&document_id)
        .execute(&pool)
        .await?;

        let resume_uri = format!("/documents/{document_id}/resume?financial_account_id=fa-a");
        for _ in 0..2 {
            let (status, value) =
                fetch_json_req(app.clone(), &tokens.a, "POST", &resume_uri, "").await?;
            assert_eq!(status, StatusCode::OK, "{value}");
            assert_eq!(value["document"]["status"], "EXTRACTED");
            assert_eq!(value["document"]["statement_lines_count"], 1);
            assert_eq!(
                step_view(&value["document"], "STATEMENT_LINES")["status"],
                "SUCCEEDED"
            );
            assert_eq!(step_view(&value["document"], "ENTRY")["status"], "SKIPPED");
        }
        // #118 review: a retry naming another account never rewrites
        // the recorded one (one-time initialization).
        let (status, _) = fetch_json_req(
            app,
            &tokens.a,
            "POST",
            &format!("/documents/{document_id}/resume?financial_account_id=fa-b"),
            "",
        )
        .await?;
        assert_eq!(status, StatusCode::CONFLICT);
        let recorded: Option<String> =
            sqlx::query_scalar("SELECT financial_account_id FROM source_documents WHERE id = $1")
                .bind(&document_id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(recorded.as_deref(), Some("fa-a"));
        let lines: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM statement_lines WHERE document_id = $1")
                .bind(&document_id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(lines, 1);
        let _ = std::fs::remove_dir_all(storage_dir);
        Ok(())
    }

    fn statement_ingestion(storage_dir: std::path::PathBuf) -> ingestion::Ingestion {
        ingestion::Ingestion {
            storage_dir,
            jev: Arc::new(MockJev(ai_pipeline::JevTriage {
                is_accounting_document: true,
                document_type: Some(ai_pipeline::DocumentType::BankStatement),
                complexity: Some(ai_pipeline::DocumentComplexity::Complex),
                document_subtype: None,
            })),
            gemini: Arc::new(MockGemini {
                response: STATEMENT_EXTRACTION.to_owned(),
            }),
            entry_stage: Arc::new(FixtureEntryStage),
            pack_resolver: None,
            extraction_version: crate::ingestion::ExtractionVersion::V1,
        }
    }

    async fn insert_two_financial_accounts(pool: &AnyPool) -> Result<()> {
        sqlx::query(
            "INSERT INTO financial_accounts (id, tenant_id, kind, label, ledger_account_code, journal_code, created_at) \
             VALUES ('fa-a', 'tenant-a', 'BANK', 'Banque test', '520', 'BQ', 'now'), \
                    ('fa-b', 'tenant-a', 'BANK', 'Autre banque', '520', 'BQ', 'now')",
        )
        .execute(pool)
        .await?;
        Ok(())
    }

    /// #118 review: a legacy statement that already has lines keeps
    /// their account. With no ingestion history and no account on the
    /// document, a resume naming another account is refused (409) and
    /// changes nothing; the lines' account is restored on the document.
    #[tokio::test]
    async fn durable_legacy_statement_lines_keep_their_account() -> Result<()> {
        let storage_dir = test_storage_dir();
        let (app, pool, tokens) =
            test_app_with_ingestion(Some(statement_ingestion(storage_dir.clone()))).await?;
        insert_two_financial_accounts(&pool).await?;
        let (status, value) = upload(
            app.clone(),
            &tokens.a,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 legacy statement".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let document_id = value["document"]["id"].as_str().unwrap().to_owned();
        // Simulate the legacy state: lines persisted under fa-a, no
        // ingestion steps, no account recorded on the document.
        sqlx::query(
            "INSERT INTO statement_lines \
             (id, tenant_id, financial_account_id, document_id, line_no, value_date, \
              label, amount_xof, balance_after_xof, match_status, created_at) \
             VALUES ('line-legacy', 'tenant-a', 'fa-a', $1, 1, '2026-01-02', \
                     'Virement', 180, 1180, 'UNMATCHED', 'now')",
        )
        .bind(&document_id)
        .execute(&pool)
        .await?;
        sqlx::query("DELETE FROM ingestion_steps WHERE document_id = $1")
            .bind(&document_id)
            .execute(&pool)
            .await?;
        sqlx::query("UPDATE source_documents SET financial_account_id = NULL WHERE id = $1")
            .bind(&document_id)
            .execute(&pool)
            .await?;

        let (status, _) = fetch_json_req(
            app.clone(),
            &tokens.a,
            "POST",
            &format!("/documents/{document_id}/resume?financial_account_id=fa-b"),
            "",
        )
        .await?;
        assert_eq!(status, StatusCode::CONFLICT);
        let recorded: Option<String> =
            sqlx::query_scalar("SELECT financial_account_id FROM source_documents WHERE id = $1")
                .bind(&document_id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(
            recorded.as_deref(),
            Some("fa-a"),
            "document healed to the lines' account, never fa-b"
        );
        let line_account: String = sqlx::query_scalar(
            "SELECT financial_account_id FROM statement_lines WHERE document_id = $1",
        )
        .bind(&document_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(line_account, "fa-a");

        // Resuming with the lines' own account is a clean no-op.
        let (status, value) = fetch_json_req(
            app,
            &tokens.a,
            "POST",
            &format!("/documents/{document_id}/resume?financial_account_id=fa-a"),
            "",
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{value}");
        assert_eq!(value["document"]["statement_lines_count"], 1);
        let _ = std::fs::remove_dir_all(storage_dir);
        Ok(())
    }

    /// #118 review: manual resume (supplying the account) and the
    /// automatic scan racing the same statement produce exactly one
    /// claim and one coherent account. At claim level exactly one
    /// caller wins and the account is set iff the manual caller won;
    /// end to end the lines land once, under fa-a.
    #[tokio::test]
    async fn durable_statement_manual_and_auto_resume_race_single_winner() -> Result<()> {
        let storage_dir = test_storage_dir();
        let (app, pool, tokens) =
            test_app_with_ingestion(Some(statement_ingestion(storage_dir.clone()))).await?;
        insert_two_financial_accounts(&pool).await?;
        let (status, value) = upload(
            app.clone(),
            &tokens.a,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 statement race".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let document_id = value["document"]["id"].as_str().unwrap().to_owned();
        assert_eq!(
            step_view(&value["document"], "STATEMENT_LINES")["status"],
            "FAILED"
        );
        // Backoff elapsed: the automatic scan considers it due.
        sqlx::query(
            "UPDATE ingestion_steps SET next_retry_at = '2020-01-01T00:00:00Z' \
             WHERE tenant_id = 'tenant-a' AND document_id = $1 AND step = 'STATEMENT_LINES'",
        )
        .bind(&document_id)
        .execute(&pool)
        .await?;

        // Claim level: both callers attempt the same step at once.
        let (manual, auto) = tokio::join!(
            ingestion::claim_statement_step(
                &pool,
                "tenant-a",
                &document_id,
                "reviewer-a",
                true,
                Some("fa-a"),
            ),
            ingestion::claim_statement_step(
                &pool,
                "tenant-a",
                &document_id,
                "system:ingestion-resume",
                false,
                None,
            ),
        );
        let manual = manual.map_err(anyhow::Error::msg)?;
        let auto = auto.map_err(anyhow::Error::msg)?;
        let manual_won = matches!(manual, ingestion::StatementClaim::Claimed(_, _));
        let auto_won = matches!(auto, ingestion::StatementClaim::Claimed(_, _));
        assert!(manual_won ^ auto_won, "exactly one claim winner");
        let recorded: Option<String> =
            sqlx::query_scalar("SELECT financial_account_id FROM source_documents WHERE id = $1")
                .bind(&document_id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(
            recorded.as_deref(),
            if manual_won { Some("fa-a") } else { None },
            "account initialized iff the manual claim won, in the same transaction"
        );
        // Release the claim as a failed attempt, backoff elapsed, then
        // race the real manual resume against the automatic scan.
        sqlx::query(
            "UPDATE ingestion_steps SET status = 'FAILED', started_at = NULL, \
             next_retry_at = '2020-01-01T00:00:00Z' \
             WHERE tenant_id = 'tenant-a' AND document_id = $1 AND step = 'STATEMENT_LINES'",
        )
        .bind(&document_id)
        .execute(&pool)
        .await?;
        let scan_state = AppState::new(pool.clone(), tokens.hash_key.clone())?
            .with_ingestion(statement_ingestion(storage_dir.clone()));
        let resume_uri = format!("/documents/{document_id}/resume?financial_account_id=fa-a");
        let (manual_result, _scan_completed) = tokio::join!(
            fetch_json_req(app, &tokens.a, "POST", &resume_uri, ""),
            ingestion::resume_pending_ingestions(&scan_state),
        );
        let (status, value) = manual_result?;
        assert_eq!(status, StatusCode::OK, "{value}");
        assert_eq!(value["document"]["statement_lines_count"], 1);
        let recorded: Option<String> =
            sqlx::query_scalar("SELECT financial_account_id FROM source_documents WHERE id = $1")
                .bind(&document_id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(recorded.as_deref(), Some("fa-a"));
        let line_accounts: Vec<String> = sqlx::query_scalar(
            "SELECT DISTINCT financial_account_id FROM statement_lines WHERE document_id = $1",
        )
        .bind(&document_id)
        .fetch_all(&pool)
        .await?;
        assert_eq!(line_accounts, vec!["fa-a".to_owned()]);
        let _ = std::fs::remove_dir_all(storage_dir);
        Ok(())
    }

    /// #118 review: same race on a file-backed SQLite database with
    /// two separate pools (two connections). Reading the statement
    /// lines before the claim UPDATE made the loser fail with a
    /// SQLite lock error (snapshot upgrade); the claim must take the
    /// write lock first. Exactly one caller claims, the other gets a
    /// clean outcome, and end to end the lines land exactly once.
    #[tokio::test]
    async fn durable_statement_race_two_sqlite_connections_no_lock_error() -> Result<()> {
        let storage_dir = test_storage_dir();
        let path = std::env::temp_dir().join(format!("ohada-race-{}.db", Uuid::new_v4().simple()));
        let database_url = format!("sqlite:{}", path.display());
        run_migrations(&database_url).await?;
        // Two pools on the same file: two real SQLite connections.
        let pool_manual = connect_database(&database_url).await?;
        let pool_auto = connect_database(&database_url).await?;
        sqlx::raw_sql(
            "INSERT INTO tenants (id, name, country_code, created_at)
             VALUES ('tenant-a', 'Cabinet A', 'CI', 'now');
             INSERT INTO accounts (code, label, class, normal_balance, is_postable)
             VALUES ('520', 'Banques', 5, 'DEBIT', 1);
             INSERT INTO journal_codes (tenant_id, code, label, kind)
             VALUES ('tenant-a', 'BQ', 'Banque', 'BANK');
             INSERT INTO financial_accounts
             (id, tenant_id, kind, label, ledger_account_code, journal_code, created_at)
             VALUES ('fa-a', 'tenant-a', 'BANK', 'Banque test', '520', 'BQ', 'now');",
        )
        .execute(&pool_manual)
        .await?;
        let token = Uuid::new_v4().simple().to_string();
        let hash_key = Uuid::new_v4().to_string().into_bytes();
        let manual_state = AppState::new(pool_manual.clone(), hash_key.clone())?
            .with_ingestion(statement_ingestion(storage_dir.clone()));
        manual_state
            .bootstrap_tokens(vec![TenantCredential {
                tenant_id: "tenant-a".to_owned(),
                actor_id: "reviewer-a".to_owned(),
                token: token.clone(),
                scopes: vec![ApiScope::Admin],
                country_code: None,
            }])
            .await?;
        let app = router(manual_state);
        let (status, value) = upload(
            app.clone(),
            &token,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 statement race two connections".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{value}");
        let document_id = value["document"]["id"].as_str().unwrap().to_owned();
        assert_eq!(
            step_view(&value["document"], "STATEMENT_LINES")["status"],
            "FAILED"
        );
        sqlx::query(
            "UPDATE ingestion_steps SET next_retry_at = '2020-01-01T00:00:00Z' \
             WHERE tenant_id = 'tenant-a' AND document_id = $1 AND step = 'STATEMENT_LINES'",
        )
        .bind(&document_id)
        .execute(&pool_manual)
        .await?;

        // Claim level across the two connections, started together:
        // one winner, the loser a clean Running outcome, no lock error.
        let (manual, auto) = tokio::join!(
            ingestion::claim_statement_step(
                &pool_manual,
                "tenant-a",
                &document_id,
                "reviewer-a",
                true,
                Some("fa-a"),
            ),
            ingestion::claim_statement_step(
                &pool_auto,
                "tenant-a",
                &document_id,
                "system:ingestion-resume",
                false,
                None,
            ),
        );
        let manual = manual.map_err(anyhow::Error::msg)?;
        let auto = auto.map_err(anyhow::Error::msg)?;
        let manual_won = matches!(manual, ingestion::StatementClaim::Claimed(_, _));
        let auto_won = matches!(auto, ingestion::StatementClaim::Claimed(_, _));
        assert!(manual_won ^ auto_won, "exactly one claim winner");
        let loser_running = if manual_won {
            matches!(auto, ingestion::StatementClaim::Running)
        } else {
            matches!(manual, ingestion::StatementClaim::Running)
        };
        assert!(loser_running, "loser observes Running, no lock error");

        // Release the claim, then race the real manual resume (pool 1)
        // against the automatic scan (pool 2) end to end.
        sqlx::query(
            "UPDATE ingestion_steps SET status = 'FAILED', started_at = NULL, \
             next_retry_at = '2020-01-01T00:00:00Z' \
             WHERE tenant_id = 'tenant-a' AND document_id = $1 AND step = 'STATEMENT_LINES'",
        )
        .bind(&document_id)
        .execute(&pool_manual)
        .await?;
        sqlx::query("UPDATE source_documents SET financial_account_id = NULL WHERE id = $1")
            .bind(&document_id)
            .execute(&pool_manual)
            .await?;
        let scan_state = AppState::new(pool_auto.clone(), hash_key)?
            .with_ingestion(statement_ingestion(storage_dir.clone()));
        let resume_uri = format!("/documents/{document_id}/resume?financial_account_id=fa-a");
        let (manual_result, _scan_completed) = tokio::join!(
            fetch_json_req(app.clone(), &token, "POST", &resume_uri, ""),
            ingestion::resume_pending_ingestions(&scan_state),
        );
        let (status, value) = manual_result?;
        assert!(
            status == StatusCode::OK || status == StatusCode::CONFLICT,
            "manual resume clean outcome, no lock error: {status} {value}"
        );
        // Whichever caller won, a final resume settles the document
        // and the lines exist exactly once, under fa-a.
        let (status, value) = fetch_json_req(app, &token, "POST", &resume_uri, "").await?;
        assert_eq!(status, StatusCode::OK, "{value}");
        assert_eq!(value["document"]["statement_lines_count"], 1);
        let lines: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM statement_lines WHERE document_id = $1")
                .bind(&document_id)
                .fetch_one(&pool_auto)
                .await?;
        assert_eq!(lines, 1, "lines recorded exactly once");
        let line_accounts: Vec<String> = sqlx::query_scalar(
            "SELECT DISTINCT financial_account_id FROM statement_lines WHERE document_id = $1",
        )
        .bind(&document_id)
        .fetch_all(&pool_auto)
        .await?;
        assert_eq!(line_accounts, vec!["fa-a".to_owned()]);
        pool_manual.close().await;
        pool_auto.close().await;
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_dir_all(storage_dir);
        Ok(())
    }

    /// #107: a step another caller is running cannot be stolen by an
    /// explicit resume (409), only reclaimed once stale.
    #[tokio::test]
    async fn durable_resume_conflicts_while_step_running() -> Result<()> {
        let storage_dir = test_storage_dir();
        let mut ingestion = suggestion_ingestion(storage_dir.clone())?;
        ingestion.gemini = Arc::new(FailingGemini);
        let (app, pool, tokens) = test_app_with_ingestion(Some(ingestion)).await?;
        let (_, value) = upload(
            app.clone(),
            &tokens.a,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 durable running".to_vec(),
        )
        .await;
        let document_id = value["document"]["id"].as_str().unwrap().to_owned();
        sqlx::query(
            "UPDATE ingestion_steps SET status = 'RUNNING', started_at = $1, \
             next_retry_at = NULL \
             WHERE tenant_id = 'tenant-a' AND document_id = $2 AND step = 'EXTRACTION'",
        )
        .bind(ingestion::now_iso())
        .bind(&document_id)
        .execute(&pool)
        .await?;
        let (status, value) = fetch_json_req(
            app,
            &tokens.a,
            "POST",
            &format!("/documents/{document_id}/resume"),
            "",
        )
        .await?;
        assert_eq!(status, StatusCode::CONFLICT, "{value}");
        assert_eq!(value["document"]["id"], document_id);
        let _ = std::fs::remove_dir_all(storage_dir);
        Ok(())
    }

    #[tokio::test]
    async fn ignored_document_has_no_extraction() -> Result<()> {
        let storage_dir = test_storage_dir();
        let ingestion = Ingestion {
            storage_dir: storage_dir.clone(),
            jev: Arc::new(MockJev(ai_pipeline::JevTriage {
                is_accounting_document: false,
                document_type: None,
                complexity: None,
                document_subtype: None,
            })),
            gemini: Arc::new(MockGemini {
                response: INVOICE_EXTRACTION.to_owned(),
            }),
            entry_stage: Arc::new(FixtureEntryStage),
            pack_resolver: None,
            extraction_version: crate::ingestion::ExtractionVersion::V1,
        };
        let (app, pool, tokens) = test_app_with_ingestion(Some(ingestion)).await?;
        let (status, value) = upload(
            app.clone(),
            &tokens.a,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 not an invoice".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(value["document"]["status"], "IGNORED");
        assert_eq!(value["document"]["extraction_id"], Value::Null);
        let extractions: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM extractions")
            .fetch_one(&pool)
            .await?;
        assert_eq!(extractions, 0);
        let _ = std::fs::remove_dir_all(&storage_dir);
        Ok(())
    }

    #[tokio::test]
    async fn statement_upload_persists_statement_lines() -> Result<()> {
        let storage_dir = test_storage_dir();
        let ingestion = Ingestion {
            storage_dir: storage_dir.clone(),
            jev: Arc::new(MockJev(ai_pipeline::JevTriage {
                is_accounting_document: true,
                document_type: Some(ai_pipeline::DocumentType::BankStatement),
                complexity: Some(ai_pipeline::DocumentComplexity::Complex),
                document_subtype: None,
            })),
            gemini: Arc::new(MockGemini {
                response: STATEMENT_EXTRACTION.to_owned(),
            }),
            entry_stage: Arc::new(FixtureEntryStage),
            pack_resolver: None,
            extraction_version: crate::ingestion::ExtractionVersion::V1,
        };
        let (app, pool, tokens) = test_app_with_ingestion(Some(ingestion)).await?;
        sqlx::query(
            "INSERT INTO financial_accounts (id, tenant_id, kind, label, ledger_account_code, journal_code, created_at) \
             VALUES ('fa-a', 'tenant-a', 'BANK', 'Banque test', '520', 'BQ', 'now')",
        )
        .execute(&pool)
        .await?;
        let boundary = "----testboundary";
        let body = multipart_body(
            boundary,
            b"%PDF-1.4 statement",
            "releve.pdf",
            "application/pdf",
            Some("fa-a"),
        );
        let (status, value) = upload(
            app.clone(),
            &tokens.a,
            "/documents",
            &format!("multipart/form-data; boundary={boundary}"),
            body,
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(value["document"]["status"], "EXTRACTED");
        assert_eq!(value["document"]["statement_lines_count"], 1);
        let lines: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM statement_lines WHERE document_id = $1")
                .bind(value["document"]["id"].as_str().unwrap())
                .fetch_one(&pool)
                .await?;
        assert_eq!(lines, 1);
        let amount: i64 =
            sqlx::query_scalar("SELECT amount_xof FROM statement_lines WHERE document_id = $1")
                .bind(value["document"]["id"].as_str().unwrap())
                .fetch_one(&pool)
                .await?;
        assert_eq!(amount, 180);
        let _ = std::fs::remove_dir_all(&storage_dir);
        Ok(())
    }

    #[tokio::test]
    async fn document_endpoints_enforce_scopes_and_tenant_isolation() -> Result<()> {
        let storage_dir = test_storage_dir();
        let (app, _, tokens) =
            test_app_with_ingestion(Some(invoice_ingestion(storage_dir.clone()))).await?;
        let (forbidden_status, _) = upload(
            app.clone(),
            &tokens.read_a,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 read only".to_vec(),
        )
        .await;
        assert_eq!(forbidden_status, StatusCode::FORBIDDEN);
        let (status, value) = upload(
            app.clone(),
            &tokens.a,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 scoped".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let document_id = value["document"]["id"]
            .as_str()
            .expect("document id")
            .to_owned();
        let cross = request(
            app.clone(),
            &tokens.b,
            "GET",
            &format!("/documents/{document_id}"),
            "",
        )
        .await;
        assert_eq!(cross.status(), StatusCode::NOT_FOUND);
        // Same bytes under another tenant are a different document.
        let (other_status, _) = upload(
            app.clone(),
            &tokens.b,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 scoped".to_vec(),
        )
        .await;
        assert_eq!(other_status, StatusCode::CREATED);
        // Without an ingestion stack the endpoint answers 503.
        let (plain_app, _, plain_tokens) = test_app().await?;
        let (unavailable_status, _) = upload(
            plain_app,
            &plain_tokens.a,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 no stack".to_vec(),
        )
        .await;
        assert_eq!(unavailable_status, StatusCode::SERVICE_UNAVAILABLE);
        let _ = std::fs::remove_dir_all(&storage_dir);
        Ok(())
    }

    #[test]
    fn openapi_spec_covers_all_routes() {
        fn to_openapi_path(route: &str) -> String {
            route
                .split('/')
                .map(|segment| {
                    segment
                        .strip_prefix(':')
                        .map(|name| format!("{{{name}}}"))
                        .unwrap_or_else(|| segment.to_owned())
                })
                .collect::<Vec<_>>()
                .join("/")
        }
        let spec: Value =
            serde_json::from_str(OPENAPI_SPEC).expect("openapi spec must be valid json");
        let version = spec["openapi"].as_str().expect("openapi version");
        assert!(version.starts_with("3."), "openapi 3.x required");
        let paths = spec["paths"].as_object().expect("paths object");
        let documented: std::collections::BTreeSet<&String> = paths.keys().collect();
        let expected: std::collections::BTreeSet<String> = API_ROUTES
            .iter()
            .map(|route| to_openapi_path(route))
            .collect();
        for route in &expected {
            let entry = paths
                .get(route)
                .unwrap_or_else(|| panic!("route {route} missing from specs/openapi.json"));
            assert!(
                entry.as_object().is_some_and(|ops| !ops.is_empty()),
                "route {route} has no operation in specs/openapi.json"
            );
        }
        assert_eq!(
            documented.len(),
            expected.len(),
            "specs/openapi.json documents routes that do not exist: {documented:?} vs {expected:?}"
        );
    }

    #[test]
    fn xof_amounts_serialize_as_strings() {
        let line = CorrectionLine {
            account_code: "6317".to_owned(),
            debit: 90,
            credit: 0,
            line_role: "VAT_INPUT".to_owned(),
            third_party_id: None,
            label: None,
            tax_rule_id: None,
        };
        let value = serde_json::to_value(&line).expect("correction line serializes");
        assert_eq!(value["debit"], Value::from("90"));
        assert_eq!(value["credit"], Value::from("0"));

        let from_strings: CorrectionLine =
            serde_json::from_str(r#"{"account_code":"6317","debit":"90","credit":"0"}"#)
                .expect("string amounts deserialize");
        assert_eq!(from_strings.debit, 90);
        assert_eq!(from_strings.credit, 0);

        let from_numbers: CorrectionLine =
            serde_json::from_str(r#"{"account_code":"6317","debit":90,"credit":0}"#)
                .expect("integer amounts stay accepted");
        assert_eq!(from_numbers.debit, 90);

        assert!(serde_json::from_str::<CorrectionLine>(
            r#"{"account_code":"6317","debit":"9.5","credit":"0"}"#
        )
        .is_err());
    }

    #[tokio::test]
    async fn openapi_endpoint_serves_committed_spec() -> Result<()> {
        let (app, _pool, _tokens) = test_app().await?;
        let response = request(app, "", "GET", "/openapi.json", "").await;
        assert_eq!(response.status(), StatusCode::OK);
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        assert!(value["paths"]["/hitl"].is_object());
        assert!(value["paths"]["/auth/rotate"].is_object());
        Ok(())
    }

    #[test]
    fn bind_address_resolution() {
        // Defaut local.
        assert_eq!(
            resolve_bind_address(None, None).expect("default address"),
            SocketAddr::from(([127, 0, 0, 1], 3000))
        );
        // Cloud Run injecte PORT : ecoute sur toutes les interfaces.
        assert_eq!(
            resolve_bind_address(None, Some("8080")).expect("PORT address"),
            SocketAddr::from(([0, 0, 0, 0], 8080))
        );
        // API_BIND_ADDR gagne sur PORT.
        assert_eq!(
            resolve_bind_address(Some("127.0.0.1:3000"), Some("8080")).expect("explicit address"),
            SocketAddr::from(([127, 0, 0, 1], 3000))
        );
        assert!(resolve_bind_address(Some("not-an-address"), None).is_err());
        assert!(resolve_bind_address(None, Some("not-a-port")).is_err());
    }

    #[tokio::test]
    async fn healthz_returns_ok_without_auth() -> Result<()> {
        let (app, _pool, _tokens) = test_app().await?;
        let response = request(app, "", "GET", "/healthz", "").await;
        assert_eq!(response.status(), StatusCode::OK);
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        assert_eq!(value["status"], Value::from("ok"));
        Ok(())
    }
    #[tokio::test]
    async fn health_alias_returns_ok_without_auth() -> Result<()> {
        let (app, _pool, _tokens) = test_app().await?;
        let response = request(app, "", "GET", "/health", "").await;
        assert_eq!(response.status(), StatusCode::OK);
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        assert_eq!(value["status"], Value::from("ok"));
        Ok(())
    }
    #[tokio::test]
    async fn statement_lines_are_listed_with_filters_and_tenant_scoped() -> Result<()> {
        let (app, _pool, tokens) = test_app().await?;
        let response = request(
            app.clone(),
            &tokens.a,
            "GET",
            "/tenants/tenant-a/financial-accounts/fa-bank-tenant-a/statement-lines",
            "",
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        let lines = value["lines"].as_array().expect("lines array");
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0]["amount_xof"], Value::from("54000"));
        assert_eq!(lines[0]["is_fee"], Value::from(false));
        assert_eq!(lines[0]["match_status"], Value::from("UNMATCHED"));
        assert_eq!(lines[0]["bank_ref"], Value::from("REF-1"));

        let response = request(
            app.clone(),
            &tokens.a,
            "GET",
            "/tenants/tenant-a/financial-accounts/fa-bank-tenant-a/statement-lines?match_status=MATCHED",
            "",
        )
        .await;
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        assert_eq!(value["lines"].as_array().expect("lines array").len(), 0);

        let response = request(
            app.clone(),
            &tokens.a,
            "GET",
            "/tenants/tenant-a/financial-accounts/fa-bank-tenant-a/statement-lines?match_status=BOGUS",
            "",
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);

        let response = request(
            app.clone(),
            &tokens.a,
            "GET",
            "/tenants/tenant-b/financial-accounts/fa-bank-tenant-b/statement-lines",
            "",
        )
        .await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);

        let response = request(
            app,
            &tokens.a,
            "GET",
            "/tenants/tenant-a/financial-accounts/fa-unknown/statement-lines",
            "",
        )
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        Ok(())
    }

    #[tokio::test]
    async fn match_suggestions_are_sorted_and_posted_only() -> Result<()> {
        let (app, _pool, tokens) = test_app().await?;
        let response = request(
            app,
            &tokens.a,
            "GET",
            "/tenants/tenant-a/match-suggestions?statement_line_id=sl-1-tenant-a",
            "",
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        let suggestions = value["suggestions"].as_array().expect("suggestions array");
        // La suggestion vers une ecriture PENDING_HITL est exclue.
        assert_eq!(suggestions.len(), 2);
        assert_eq!(suggestions[0]["id"], Value::from("sug-1-tenant-a"));
        assert_eq!(suggestions[0]["score"], Value::from(10000));
        assert_eq!(
            suggestions[0]["rule_applied"],
            Value::from("SAME_REFERENCE")
        );
        assert_eq!(suggestions[1]["id"], Value::from("sug-2-tenant-a"));
        assert_eq!(suggestions[1]["score"], Value::from(9000));
        Ok(())
    }

    #[tokio::test]
    async fn match_accepts_a_suggestion_and_audits() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        let response = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants/tenant-a/statement-lines/sl-1-tenant-a/match",
            r#"{"suggestion_id":"sug-1-tenant-a"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        assert_eq!(value["match_status"], Value::from("MATCHED"));
        assert_eq!(value["matched_entry_id"], Value::from("posted-1-tenant-a"));

        let audit_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log WHERE action = 'MATCH' AND entity = 'STATEMENT_LINE'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(audit_count, 1);

        let response = request(
            app,
            &tokens.a,
            "POST",
            "/tenants/tenant-a/statement-lines/sl-1-tenant-a/match",
            r#"{"suggestion_id":"sug-2-tenant-a"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::CONFLICT);
        Ok(())
    }

    #[tokio::test]
    async fn ignore_marks_line_ignored_and_audits() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        let response = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants/tenant-a/statement-lines/sl-2-tenant-a/ignore",
            r#"{"note":"doublon"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        assert_eq!(value["match_status"], Value::from("IGNORED"));

        let audit_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log WHERE action = 'IGNORE' AND entity = 'STATEMENT_LINE'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(audit_count, 1);

        let response = request(
            app,
            &tokens.a,
            "POST",
            "/tenants/tenant-a/statement-lines/sl-2-tenant-a/ignore",
            r#"{"note":"encore"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::CONFLICT);
        Ok(())
    }

    #[tokio::test]
    async fn split_creates_a_separate_mobile_money_fee_line() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        let response = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants/tenant-a/statement-lines/sl-2-tenant-a/split",
            r#"{"fee_amount":"250"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        assert_eq!(value["line"]["amount_xof"], Value::from("-9750"));
        assert_eq!(value["fee_line"]["amount_xof"], Value::from("-250"));
        assert_eq!(value["fee_line"]["is_fee"], Value::from(true));
        let fee_line_id = value["fee_line"]["id"].as_str().expect("fee line id");

        let stored: (i64, i64) = sqlx::query_as(
            "SELECT amount_xof, is_fee FROM statement_lines WHERE tenant_id = 'tenant-a' AND id = $1",
        )
        .bind(fee_line_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(stored, (-250, 1));
        let principal: i64 = sqlx::query_scalar(
            "SELECT amount_xof FROM statement_lines WHERE tenant_id = 'tenant-a' AND id = 'sl-2-tenant-a'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(principal, -9750);
        let audit_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log WHERE action = 'SPLIT' AND entity = 'STATEMENT_LINE'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(audit_count, 1);

        // Split refuse sur un compte bancaire classique.
        let response = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants/tenant-a/statement-lines/sl-1-tenant-a/split",
            r#"{"fee_amount":"100"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);

        // Frais superieurs au montant : refuse.
        let response = request(
            app,
            &tokens.a,
            "POST",
            "/tenants/tenant-a/statement-lines/sl-2-tenant-a/split",
            r#"{"fee_amount":"99999"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        Ok(())
    }

    #[tokio::test]
    async fn allocate_splits_amount_across_posted_entries() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        let response = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants/tenant-a/statement-lines/sl-1-tenant-a/allocations",
            r#"{"allocations":[{"entry_id":"posted-1-tenant-a","amount_xof":"30000"},{"entry_id":"posted-2-tenant-a","amount_xof":"24000"}]}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        assert_eq!(value["match_status"], Value::from("MATCHED"));
        assert_eq!(value["matched_entry_id"], Value::from("posted-1-tenant-a"));
        assert_eq!(
            value["allocations"]
                .as_array()
                .expect("allocations array")
                .len(),
            2
        );
        assert_eq!(value["allocations"][0]["amount_xof"], Value::from("30000"));
        assert_eq!(value["allocations"][1]["amount_xof"], Value::from("24000"));
        assert_eq!(value["allocations"][1]["position"], Value::from(2));

        let stored: Vec<(String, i64, i64)> = sqlx::query_as(
            "SELECT journal_entry_id, amount_xof, position FROM statement_line_allocations          WHERE tenant_id = 'tenant-a' AND statement_line_id = 'sl-1-tenant-a' ORDER BY position",
        )
        .fetch_all(&pool)
        .await?;
        assert_eq!(
            stored,
            vec![
                ("posted-1-tenant-a".to_owned(), 30000, 1),
                ("posted-2-tenant-a".to_owned(), 24000, 2),
            ]
        );
        // La ligne importee elle-meme est intacte : montant et libelle inchanges.
        let line: (i64, String) = sqlx::query_as(
            "SELECT amount_xof, label FROM statement_lines          WHERE tenant_id = 'tenant-a' AND id = 'sl-1-tenant-a'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(line, (54000, "virement client".to_owned()));
        let audit_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log WHERE action = 'SPLIT_ALLOCATIONS' AND entity = 'STATEMENT_LINE'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(audit_count, 1);

        // Lecture des ventilations : ordre et sommes preserves.
        let response = request(
            app.clone(),
            &tokens.read_a,
            "GET",
            "/tenants/tenant-a/statement-lines/sl-1-tenant-a/allocations",
            "",
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        assert_eq!(value["amount_xof"], Value::from("54000"));
        assert_eq!(value["match_status"], Value::from("MATCHED"));
        assert_eq!(
            value["allocations"]
                .as_array()
                .expect("allocations array")
                .len(),
            2
        );

        // Une ligne deja rapprochee ne peut pas etre re-ventilee.
        let response = request(
            app,
            &tokens.a,
            "POST",
            "/tenants/tenant-a/statement-lines/sl-1-tenant-a/allocations",
            r#"{"allocations":[{"entry_id":"posted-1-tenant-a","amount_xof":"30000"},{"entry_id":"posted-2-tenant-a","amount_xof":"24000"}]}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::CONFLICT);
        Ok(())
    }

    #[tokio::test]
    async fn allocate_with_wave_fee_keeps_original_line_intact() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        // Ligne Wave : -10000 ("paiement wave"), compte fa-mm-tenant-a (WAVE, 55x).
        // Principal -9750 ventile sur deux ecritures POSTED + frais 250.
        let response = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants/tenant-a/statement-lines/sl-2-tenant-a/allocations",
            r#"{"allocations":[{"entry_id":"posted-1-tenant-a","amount_xof":"-6000"},{"entry_id":"posted-2-tenant-a","amount_xof":"-3750"}],"fee_amount":"250"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        assert_eq!(value["match_status"], Value::from("MATCHED"));
        assert_eq!(value["fee_line"]["amount_xof"], Value::from("-250"));
        assert_eq!(value["fee_line"]["is_fee"], Value::from(true));
        let fee_line_id = value["fee_line"]["id"].as_str().expect("fee line id");

        // Principal + frais = montant importe : -6000 + -3750 + -250 = -10000.
        let principal: i64 = value["allocations"]
            .as_array()
            .expect("allocations array")
            .iter()
            .map(|item| {
                item["amount_xof"]
                    .as_str()
                    .expect("amount string")
                    .parse::<i64>()
                    .expect("i64 amount")
            })
            .sum();
        let fee: i64 = value["fee_line"]["amount_xof"]
            .as_str()
            .expect("fee string")
            .parse()
            .expect("i64 fee");
        assert_eq!(principal, -9750);
        assert_eq!(principal + fee, -10000);

        // Ligne de frais creee a part (is_fee = 1), a rapprocher vers 6317.
        let fee_row: (i64, i64, String) = sqlx::query_as(
            "SELECT amount_xof, is_fee, label FROM statement_lines          WHERE tenant_id = 'tenant-a' AND id = $1",
        )
        .bind(fee_line_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(fee_row, (-250, 1, "paiement wave (frais)".to_owned()));

        // La ligne importee elle-meme est intacte : montant et libelle inchanges.
        let line: (i64, String) = sqlx::query_as(
            "SELECT amount_xof, label FROM statement_lines          WHERE tenant_id = 'tenant-a' AND id = 'sl-2-tenant-a'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(line, (-10000, "paiement wave".to_owned()));
        let audit_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log WHERE action = 'SPLIT_ALLOCATIONS' AND entity = 'STATEMENT_LINE'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(audit_count, 1);

        // Une ventilation + frais = une repartition valide (deux parties).
        let response = request(
            app,
            &tokens.b,
            "POST",
            "/tenants/tenant-b/statement-lines/sl-2-tenant-b/allocations",
            r#"{"allocations":[{"entry_id":"posted-1-tenant-b","amount_xof":"-9750"}],"fee_amount":"250"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        Ok(())
    }

    #[tokio::test]
    async fn allocate_wave_fee_without_suggestion_on_migrated_database() -> Result<()> {
        let (app, pool, tokens, path) = test_app_with_real_migrations().await?;
        // La base vient des vraies migrations : 0011 est appliquee.
        let applied: Vec<String> =
            sqlx::query_scalar("SELECT version FROM _schema_migrations ORDER BY version")
                .fetch_all(&pool)
                .await?;
        assert!(
            applied
                .iter()
                .any(|version| version == "0011_statement_line_allocations.sql"),
            "migrations appliquees : {applied:?}",
        );
        // Precondition du bug : la ligne Wave sl-2 n'a AUCUNE suggestion.
        let suggestions: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM match_suggestions WHERE tenant_id = 'tenant-a' AND statement_line_id = 'sl-2-tenant-a'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(suggestions, 0);

        // Meme repartition avec frais que le test sur schema ecrit a la main,
        // mais sans suggestion : principal -9750 sur deux ecritures POSTED
        // choisies a la main + frais 250.
        let response = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants/tenant-a/statement-lines/sl-2-tenant-a/allocations",
            r#"{"allocations":[{"entry_id":"posted-1-tenant-a","amount_xof":"-6000"},{"entry_id":"posted-2-tenant-a","amount_xof":"-3750"}],"fee_amount":"250"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        assert_eq!(value["match_status"], Value::from("MATCHED"));
        assert_eq!(value["fee_line"]["amount_xof"], Value::from("-250"));
        assert_eq!(value["fee_line"]["is_fee"], Value::from(true));
        let fee_line_id = value["fee_line"]["id"].as_str().expect("fee line id");

        // Principal + frais = montant importe : -6000 + -3750 + -250 = -10000.
        let principal: i64 = value["allocations"]
            .as_array()
            .expect("allocations array")
            .iter()
            .map(|item| {
                item["amount_xof"]
                    .as_str()
                    .expect("amount string")
                    .parse::<i64>()
                    .expect("i64 amount")
            })
            .sum();
        let fee: i64 = value["fee_line"]["amount_xof"]
            .as_str()
            .expect("fee string")
            .parse()
            .expect("i64 fee");
        assert_eq!(principal, -9750);
        assert_eq!(principal + fee, -10000);

        // Ligne de frais creee a part (is_fee = 1), a rapprocher vers 6317.
        let fee_row: (i64, i64, String) = sqlx::query_as(
            "SELECT amount_xof, is_fee, label FROM statement_lines          WHERE tenant_id = 'tenant-a' AND id = $1",
        )
        .bind(fee_line_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(fee_row, (-250, 1, "paiement wave (frais)".to_owned()));

        // La ligne importee elle-meme est intacte : montant et libelle inchanges.
        let line: (i64, String) = sqlx::query_as(
            "SELECT amount_xof, label FROM statement_lines          WHERE tenant_id = 'tenant-a' AND id = 'sl-2-tenant-a'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(line, (-10000, "paiement wave".to_owned()));

        // Les garde-fous des migrations ont tourne : l'evenement de
        // rapprochement est trace (table absente du schema ecrit a la main).
        let events: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM statement_line_match_events WHERE statement_line_id = 'sl-2-tenant-a'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(events, 1);
        let audit_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log WHERE action = 'SPLIT_ALLOCATIONS' AND entity = 'STATEMENT_LINE'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(audit_count, 1);

        std::fs::remove_file(&path).ok();
        Ok(())
    }

    #[tokio::test]
    async fn allocate_fee_only_without_posted_entry_on_migrated_database() -> Result<()> {
        let (app, pool, tokens, path) = test_app_with_real_migrations().await?;
        // Frais seuls : un tenant SANS AUCUNE ecriture comptabilisee — le
        // parcours ne doit dependre d'aucune ecriture POSTED. (Les ecritures
        // POSTED du seed sont immuables par les garde-fous 0002 : on ne peut
        // pas les supprimer, d'ou un tenant dedie sans ecriture du tout.)
        let token_c = Uuid::new_v4().simple().to_string();
        sqlx::raw_sql(
            "INSERT INTO tenants (id, name, country_code, created_at)
             VALUES ('tenant-c', 'Cabinet C', 'CI', 'now');
             INSERT INTO journal_codes (tenant_id, code, label, kind)
             VALUES ('tenant-c', 'OD', 'Journal des opérations diverses', 'MISC'),
                    ('tenant-c', 'MM', 'Journal Mobile Money', 'MOBILE_MONEY');
             INSERT INTO source_documents
             (id, tenant_id, channel, storage_uri, sha256, mime_type, received_at)
             VALUES ('doc-tenant-c', 'tenant-c', 'UPLOAD', '', 'sha-migrated-c', 'application/pdf', 'now');
             INSERT INTO financial_accounts
             (id, tenant_id, kind, label, mm_operator, ledger_account_code, journal_code, created_at)
             VALUES ('fa-mm-tenant-c', 'tenant-c', 'MOBILE_MONEY', 'wave test', 'WAVE', '55', 'MM', 'now');
             INSERT INTO statement_lines
             (id, tenant_id, financial_account_id, document_id, line_no, value_date, label, amount_xof, bank_ref, created_at)
             VALUES ('sl-2-tenant-c', 'tenant-c', 'fa-mm-tenant-c', 'doc-tenant-c', 2, '2026-01-03', 'paiement wave', -10000, NULL, 'now');",
        )
        .execute(&pool)
        .await?;
        let token_hash = hash_token(&tokens.hash_key, &token_c)?;
        sqlx::query(
            "INSERT INTO api_tokens (id, tenant_id, actor, token_hash, scopes, created_at) \
             VALUES ($1, $2, $3, $4, $5, CAST(CURRENT_TIMESTAMP AS TEXT))",
        )
        .bind(Uuid::new_v4().to_string())
        .bind("tenant-c")
        .bind("reviewer-c")
        .bind(token_hash)
        .bind(encode_scopes(&[ApiScope::Admin]))
        .execute(&pool)
        .await?;
        let posted: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM journal_entries WHERE tenant_id = 'tenant-c' AND status = 'POSTED'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(posted, 0);
        // Precondition : la ligne Wave sl-2 n'a AUCUNE suggestion.
        let suggestions: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM match_suggestions WHERE tenant_id = 'tenant-c' AND statement_line_id = 'sl-2-tenant-c'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(suggestions, 0);

        // Sans frais et sans ventilation : toujours refuse.
        let response = request(
            app.clone(),
            &token_c,
            "POST",
            "/tenants/tenant-c/statement-lines/sl-2-tenant-c/allocations",
            r#"{"allocations":[]}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);

        // Frais seuls : seul fee_amount est fourni, allocations omises.
        let response = request(
            app.clone(),
            &token_c,
            "POST",
            "/tenants/tenant-c/statement-lines/sl-2-tenant-c/allocations",
            r#"{"fee_amount":"250"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        // Le principal n'est rapproche d'aucune ecriture : la ligne ne passe
        // PAS a MATCHED et matched_entry_id reste NULL.
        assert_eq!(value["match_status"], Value::from("UNMATCHED"));
        assert!(value["matched_entry_id"].is_null());
        assert_eq!(value["allocations"].as_array().map(Vec::len), Some(0));
        assert_eq!(value["fee_line"]["amount_xof"], Value::from("-250"));
        assert_eq!(value["fee_line"]["is_fee"], Value::from(true));
        let fee_line_id = value["fee_line"]["id"].as_str().expect("fee line id");

        // Principal + frais = montant importe : -9750 + -250 = -10000.
        let fee: i64 = value["fee_line"]["amount_xof"]
            .as_str()
            .expect("fee string")
            .parse()
            .expect("i64 fee");
        assert_eq!(fee, -250);
        let line: (i64, String) = sqlx::query_as(
            "SELECT amount_xof, label FROM statement_lines          WHERE tenant_id = 'tenant-c' AND id = 'sl-2-tenant-c'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(line, (-10000, "paiement wave".to_owned()));
        let principal = line.0 - fee;
        assert_eq!(principal, -9750);
        assert_eq!(principal + fee, line.0);

        // La ligne importee elle-meme est intacte : montant et libelle
        // inchanges, statut UNMATCHED, pas d'ecriture rapprochee.
        let status: (String, Option<String>) = sqlx::query_as(
            "SELECT match_status, matched_entry_id FROM statement_lines          WHERE tenant_id = 'tenant-c' AND id = 'sl-2-tenant-c'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(status, ("UNMATCHED".to_owned(), None));

        // Ligne de frais creee a part (is_fee = 1), a rapprocher vers 6317.
        let fee_row: (i64, i64, String) = sqlx::query_as(
            "SELECT amount_xof, is_fee, label FROM statement_lines          WHERE tenant_id = 'tenant-c' AND id = $1",
        )
        .bind(fee_line_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(fee_row, (-250, 1, "paiement wave (frais)".to_owned()));

        // Audit : une seule entree SPLIT_ALLOCATIONS, marquee frais seuls.
        let audit: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log WHERE action = 'SPLIT_ALLOCATIONS' AND entity = 'STATEMENT_LINE'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(audit, 1);
        let detail: String = sqlx::query_scalar(
            "SELECT detail_json FROM audit_log WHERE action = 'SPLIT_ALLOCATIONS' AND entity = 'STATEMENT_LINE'",
        )
        .fetch_one(&pool)
        .await?;
        assert!(
            detail.contains("\"fee_only\":true"),
            "detail audit : {detail}"
        );

        std::fs::remove_file(&path).ok();
        Ok(())
    }

    #[tokio::test]
    async fn allocate_fee_twice_creates_only_one_fee_line_on_migrated_database() -> Result<()> {
        let (app, pool, tokens, path) = test_app_with_real_migrations().await?;
        // Ligne Wave sl-2 (-10000), 0 suggestion, 2 ecritures POSTED.
        let uri = "/tenants/tenant-a/statement-lines/sl-2-tenant-a/allocations";
        // Premiere soumission des frais seuls : 200, une ligne de frais.
        let response = request(
            app.clone(),
            &tokens.a,
            "POST",
            uri,
            r#"{"fee_amount":"250"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        let fee_line_id = value["fee_line"]["id"]
            .as_str()
            .expect("fee line id")
            .to_owned();
        assert_eq!(value["fee_line"]["amount_xof"], Value::from("-250"));
        // Seconde soumission des memes frais : 409, pas de seconde ligne.
        let response = request(
            app.clone(),
            &tokens.a,
            "POST",
            uri,
            r#"{"fee_amount":"250"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let body = to_bytes(response.into_body(), usize::MAX).await?;
        let error: Value = serde_json::from_slice(&body)?;
        assert!(
            error["error"]
                .as_str()
                .unwrap_or_default()
                .contains("fees already separated"),
            "erreur 409 : {error}"
        );
        // Une seule ligne de frais liee a la ligne source.
        let fee_lines: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM statement_lines WHERE tenant_id = 'tenant-a' AND fee_source_line_id = 'sl-2-tenant-a'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(fee_lines, 1);
        let fee_row: (String, i64, i64, String) = sqlx::query_as(
            "SELECT id, amount_xof, is_fee, label FROM statement_lines WHERE tenant_id = 'tenant-a' AND fee_source_line_id = 'sl-2-tenant-a'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(
            fee_row,
            (fee_line_id, -250, 1, "paiement wave (frais)".to_owned())
        );
        // La ligne importee est intacte et l'audit n'a qu'une entree.
        let line: (i64, String, String, Option<String>) = sqlx::query_as(
            "SELECT amount_xof, label, match_status, matched_entry_id FROM statement_lines WHERE tenant_id = 'tenant-a' AND id = 'sl-2-tenant-a'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(
            line,
            (
                -10000,
                "paiement wave".to_owned(),
                "UNMATCHED".to_owned(),
                None
            )
        );
        let audit: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log WHERE action = 'SPLIT_ALLOCATIONS' AND entity = 'STATEMENT_LINE' AND entity_id = 'sl-2-tenant-a'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(audit, 1);

        std::fs::remove_file(&path).ok();
        Ok(())
    }

    #[tokio::test]
    async fn allocate_after_fee_split_targets_net_principal_on_migrated_database() -> Result<()> {
        let (app, pool, tokens, path) = test_app_with_real_migrations().await?;
        // Ecriture de 9750 (principal net de -10000 apres frais de 250) et
        // seconde ligne Wave (-5000) avec son ecriture nette de 4900, pour
        // le rapprochement 1:1. Les ecritures naissent PENDING_HITL puis
        // passent a POSTED (garde-fou 0002), comme dans le seed.
        sqlx::raw_sql(
            "INSERT INTO journal_entries
             (id, tenant_id, journal_code, entry_date, description, status, created_at)
             VALUES ('posted-net-tenant-a', 'tenant-a', 'OD', '2026-01-04', 'principal net', 'PENDING_HITL', 'now'),
                    ('posted-net2-tenant-a', 'tenant-a', 'OD', '2026-01-05', 'principal net 2', 'PENDING_HITL', 'now');
             INSERT INTO journal_lines
             (id, entry_id, line_no, account_code, debit, credit, line_role, tenant_id)
             VALUES ('jl-net-a', 'posted-net-tenant-a', 1, '601', 9750, 0, 'OTHER', 'tenant-a'),
                    ('jl-net-b', 'posted-net-tenant-a', 2, '701', 0, 9750, 'OTHER', 'tenant-a'),
                    ('jl-net2-a', 'posted-net2-tenant-a', 1, '601', 4900, 0, 'OTHER', 'tenant-a'),
                    ('jl-net2-b', 'posted-net2-tenant-a', 2, '701', 0, 4900, 'OTHER', 'tenant-a');
             UPDATE journal_entries SET status = 'POSTED', posted_at = '2026-01-04'
             WHERE id = 'posted-net-tenant-a';
             UPDATE journal_entries SET status = 'POSTED', posted_at = '2026-01-05'
             WHERE id = 'posted-net2-tenant-a';
             INSERT INTO statement_lines
             (id, tenant_id, financial_account_id, document_id, line_no, value_date, label, amount_xof, bank_ref, created_at)
             VALUES ('sl-3-tenant-a', 'tenant-a', 'fa-mm-tenant-a', 'doc-tenant-a', 3, '2026-01-04', 'paiement wave 2', -5000, NULL, 'now');
             INSERT INTO match_suggestions
             (id, tenant_id, statement_line_id, candidate_entry_id, score, rule_applied, created_at)
             VALUES ('sug-full-tenant-a', 'tenant-a', 'sl-3-tenant-a', 'posted-2-tenant-a', 9000, 'AMOUNT_DATE', 'now'),
                    ('sug-net-tenant-a', 'tenant-a', 'sl-3-tenant-a', 'posted-net2-tenant-a', 9000, 'AMOUNT_DATE', 'now');",
        )
        .execute(&pool)
        .await?;

        // Frais seuls sur sl-2 (-10000, frais 250) : principal net -9750.
        let uri = "/tenants/tenant-a/statement-lines/sl-2-tenant-a/allocations";
        let response = request(
            app.clone(),
            &tokens.a,
            "POST",
            uri,
            r#"{"fee_amount":"250"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        // GET .../allocations expose les frais separes et le net a rapprocher.
        let response = request(app.clone(), &tokens.a, "GET", uri, "").await;
        assert_eq!(response.status(), StatusCode::OK);
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        assert_eq!(value["amount_xof"], Value::from("-10000"));
        assert_eq!(value["fees_xof"], Value::from("-250"));
        assert_eq!(value["fee_lines"].as_array().map(Vec::len), Some(1));
        assert_eq!(value["fee_lines"][0]["amount_xof"], Value::from("-250"));
        // Ventiler le montant COMPLET (-10000) apres les frais : refuse,
        // les frais seraient comptes deux fois.
        let response = request(
            app.clone(),
            &tokens.a,
            "POST",
            uri,
            r#"{"allocations":[{"entry_id":"posted-1-tenant-a","amount_xof":"-10000"}]}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        // Ventiler le principal NET (-9750) en une seule ecriture : les
        // frais deja separes comptent comme la seconde partie.
        let response = request(
            app.clone(),
            &tokens.a,
            "POST",
            uri,
            r#"{"allocations":[{"entry_id":"posted-1-tenant-a","amount_xof":"-9750"}]}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        assert_eq!(value["match_status"], Value::from("MATCHED"));
        assert_eq!(value["matched_entry_id"], Value::from("posted-1-tenant-a"));
        assert_eq!(value["fees_xof"], Value::from("-250"));
        assert_eq!(value["allocations"].as_array().map(Vec::len), Some(1));
        assert_eq!(value["allocations"][0]["amount_xof"], Value::from("-9750"));
        // Ligne importee intacte : montant et libelle inchanges.
        let line: (i64, String) = sqlx::query_as(
            "SELECT amount_xof, label FROM statement_lines WHERE tenant_id = 'tenant-a' AND id = 'sl-2-tenant-a'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(line, (-10000, "paiement wave".to_owned()));
        // Principal + frais = montant importe : -9750 + -250 = -10000.
        let allocated: i64 = sqlx::query_scalar(
            "SELECT CAST(COALESCE(SUM(amount_xof), 0) AS BIGINT) FROM statement_line_allocations WHERE tenant_id = 'tenant-a' AND statement_line_id = 'sl-2-tenant-a'",
        )
        .fetch_one(&pool)
        .await?;
        let fees: i64 = sqlx::query_scalar(
            "SELECT CAST(COALESCE(SUM(amount_xof), 0) AS BIGINT) FROM statement_lines WHERE tenant_id = 'tenant-a' AND fee_source_line_id = 'sl-2-tenant-a'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(allocated, -9750);
        assert_eq!(fees, -250);
        assert_eq!(allocated + fees, line.0);

        // Rapprochement 1:1 apres frais seuls sur sl-3 (-5000, frais 100).
        let uri3 = "/tenants/tenant-a/statement-lines/sl-3-tenant-a/allocations";
        let response = request(
            app.clone(),
            &tokens.a,
            "POST",
            uri3,
            r#"{"fee_amount":"100"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        // L'ecriture du montant complet (10000) ne correspond plus au
        // principal net (4900) : refuse.
        let response = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants/tenant-a/statement-lines/sl-3-tenant-a/match",
            r#"{"suggestion_id":"sug-full-tenant-a"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::CONFLICT);
        // L'ecriture du principal net (4900) rapproche la ligne.
        let response = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants/tenant-a/statement-lines/sl-3-tenant-a/match",
            r#"{"suggestion_id":"sug-net-tenant-a"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        assert_eq!(value["match_status"], Value::from("MATCHED"));
        assert_eq!(
            value["matched_entry_id"],
            Value::from("posted-net2-tenant-a")
        );
        let line3: (i64, String) = sqlx::query_as(
            "SELECT amount_xof, label FROM statement_lines WHERE tenant_id = 'tenant-a' AND id = 'sl-3-tenant-a'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(line3, (-5000, "paiement wave 2".to_owned()));

        std::fs::remove_file(&path).ok();
        Ok(())
    }

    #[tokio::test]
    async fn allocate_with_wave_fee_rejects_invalid_fees() -> Result<()> {
        let (app, _pool, tokens) = test_app().await?;
        // Frais sur une ligne bancaire : refuse (Mobile Money uniquement).
        let response = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants/tenant-a/statement-lines/sl-1-tenant-a/allocations",
            r#"{"allocations":[{"entry_id":"posted-1-tenant-a","amount_xof":"30000"},{"entry_id":"posted-2-tenant-a","amount_xof":"23900"}],"fee_amount":"100"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        // Frais nuls.
        let response = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants/tenant-a/statement-lines/sl-2-tenant-a/allocations",
            r#"{"allocations":[{"entry_id":"posted-1-tenant-a","amount_xof":"-6000"},{"entry_id":"posted-2-tenant-a","amount_xof":"-4000"}],"fee_amount":"0"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        // Frais superieurs ou egaux au montant de la ligne.
        let response = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants/tenant-a/statement-lines/sl-2-tenant-a/allocations",
            r#"{"allocations":[{"entry_id":"posted-1-tenant-a","amount_xof":"-6000"},{"entry_id":"posted-2-tenant-a","amount_xof":"-4000"}],"fee_amount":"10000"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        // Frais seuls sur une ligne bancaire : refuse (Mobile Money uniquement).
        let response = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants/tenant-a/statement-lines/sl-1-tenant-a/allocations",
            r#"{"allocations":[],"fee_amount":"100"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        // Frais seuls nuls ou superieurs au montant : refuses.
        let response = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants/tenant-a/statement-lines/sl-2-tenant-a/allocations",
            r#"{"allocations":[],"fee_amount":"0"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let response = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants/tenant-a/statement-lines/sl-2-tenant-a/allocations",
            r#"{"allocations":[],"fee_amount":"10000"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        // Ventilations qui somment au montant de la ligne au lieu du principal.
        let response = request(
            app,
            &tokens.a,
            "POST",
            "/tenants/tenant-a/statement-lines/sl-2-tenant-a/allocations",
            r#"{"allocations":[{"entry_id":"posted-1-tenant-a","amount_xof":"-6000"},{"entry_id":"posted-2-tenant-a","amount_xof":"-4000"}],"fee_amount":"250"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        Ok(())
    }

    #[tokio::test]
    async fn allocate_rejects_invalid_splits() -> Result<()> {
        let (app, _pool, tokens) = test_app().await?;
        let uri = "/tenants/tenant-a/statement-lines/sl-1-tenant-a/allocations";
        // Somme differente du montant de la ligne.
        let response = request(
            app.clone(),
            &tokens.a,
            "POST",
            uri,
            r#"{"allocations":[{"entry_id":"posted-1-tenant-a","amount_xof":"30000"},{"entry_id":"posted-2-tenant-a","amount_xof":"23000"}]}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        // Une seule ventilation : ce n'est pas une repartition, utiliser /match.
        let response = request(
            app.clone(),
            &tokens.a,
            "POST",
            uri,
            r#"{"allocations":[{"entry_id":"posted-1-tenant-a","amount_xof":"54000"}]}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        // Meme ecriture deux fois.
        let response = request(
            app.clone(),
            &tokens.a,
            "POST",
            uri,
            r#"{"allocations":[{"entry_id":"posted-1-tenant-a","amount_xof":"30000"},{"entry_id":"posted-1-tenant-a","amount_xof":"24000"}]}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        // Ventilation de sens oppose au montant de la ligne.
        let response = request(
            app.clone(),
            &tokens.a,
            "POST",
            uri,
            r#"{"allocations":[{"entry_id":"posted-1-tenant-a","amount_xof":"60000"},{"entry_id":"posted-2-tenant-a","amount_xof":"-6000"}]}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        // Ecriture non POSTED.
        let response = request(
            app.clone(),
            &tokens.a,
            "POST",
            uri,
            r#"{"allocations":[{"entry_id":"entry-tenant-a","amount_xof":"30000"},{"entry_id":"posted-2-tenant-a","amount_xof":"24000"}]}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::CONFLICT);
        // Ecriture inconnue.
        let response = request(
            app.clone(),
            &tokens.a,
            "POST",
            uri,
            r#"{"allocations":[{"entry_id":"posted-1-tenant-a","amount_xof":"30000"},{"entry_id":"missing","amount_xof":"24000"}]}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        // Ecriture d'un autre tenant : 404, pas de fuite inter-tenant.
        let response = request(
            app.clone(),
            &tokens.a,
            "POST",
            uri,
            r#"{"allocations":[{"entry_id":"posted-1-tenant-a","amount_xof":"30000"},{"entry_id":"posted-1-tenant-b","amount_xof":"24000"}]}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        // Ligne inconnue.
        let response = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants/tenant-a/statement-lines/missing/allocations",
            r#"{"allocations":[{"entry_id":"posted-1-tenant-a","amount_xof":"30000"},{"entry_id":"posted-2-tenant-a","amount_xof":"24000"}]}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        // Ligne ignoree : non ventilable.
        let response = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants/tenant-a/statement-lines/sl-2-tenant-a/ignore",
            r#"{"note":"doublon"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let response = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants/tenant-a/statement-lines/sl-2-tenant-a/allocations",
            r#"{"allocations":[{"entry_id":"posted-1-tenant-a","amount_xof":"-6000"},{"entry_id":"posted-2-tenant-a","amount_xof":"-4000"}]}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::CONFLICT);
        // Lecture : ligne sans ventilation -> liste vide ; autre tenant -> 403.
        let response = request(
            app.clone(),
            &tokens.read_a,
            "GET",
            "/tenants/tenant-a/statement-lines/sl-2-tenant-a/allocations",
            "",
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        assert_eq!(
            value["allocations"]
                .as_array()
                .expect("allocations array")
                .len(),
            0
        );
        let response = request(
            app,
            &tokens.b,
            "GET",
            "/tenants/tenant-a/statement-lines/sl-2-tenant-a/allocations",
            "",
        )
        .await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        Ok(())
    }

    // --- Ledger (#43) ---------------------------------------------------

    async fn fetch_json_req(
        app: Router,
        token: &str,
        method: &str,
        uri: &str,
        body: &str,
    ) -> Result<(StatusCode, Value)> {
        let response = request(app, token, method, uri, body).await;
        let status = response.status();
        let bytes = to_bytes(response.into_body(), usize::MAX).await?;
        let value: Value = serde_json::from_slice(&bytes)?;
        Ok((status, value))
    }

    const SALES_DRAFT: &str = r#"{
        "journal_code": "VE", "entry_date": "2026-01-05", "description": "Vente test",
        "confidence_bp": 9900,
        "lines": [
            {"account_code": "411", "side": "DEBIT", "amount_xof": "1180", "line_role": "THIRD_PARTY"},
            {"account_code": "4431", "side": "CREDIT", "amount_xof": "180", "line_role": "VAT_OUTPUT"},
            {"account_code": "701", "side": "CREDIT", "amount_xof": "1000", "line_role": "OTHER"}
        ]
    }"#;

    const CI_PURCHASE_DRAFT: &str = r#"{
        "journal_code": "HA", "entry_date": "2026-01-05", "description": "Achat test",
        "confidence_bp": 9900,
        "lines": [
            {"account_code": "601", "side": "DEBIT", "amount_xof": "1000", "line_role": "PRINCIPAL"},
            {"account_code": "4452", "side": "DEBIT", "amount_xof": "180", "line_role": "VAT_INPUT"},
            {"account_code": "401", "side": "CREDIT", "amount_xof": "1180", "line_role": "THIRD_PARTY"}
        ]
    }"#;

    #[tokio::test]
    async fn ledger_lists_detail_and_reference_data() -> Result<()> {
        let (app, _pool, tokens) = test_app().await?;
        let (status, value) = fetch_json_req(
            app.clone(),
            &tokens.a,
            "GET",
            "/tenants/tenant-a/journal-entries",
            "",
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(value["entries"].as_array().map(Vec::len), Some(3));
        let pending = value["entries"]
            .as_array()
            .expect("entries array")
            .iter()
            .find(|entry| entry["id"] == "entry-tenant-a")
            .expect("seeded pending entry");
        assert_eq!(pending["status"], "PENDING_HITL");
        assert_eq!(pending["lines"].as_array().map(Vec::len), Some(2));
        assert_eq!(pending["total_xof"], "100");

        let (status, value) = fetch_json_req(
            app.clone(),
            &tokens.a,
            "GET",
            "/tenants/tenant-a/journal-entries?status=POSTED",
            "",
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(value["entries"].as_array().map(Vec::len), Some(2));
        let (status, value) = fetch_json_req(
            app.clone(),
            &tokens.a,
            "GET",
            "/tenants/tenant-a/journal-entries?status=PENDING_HITL&journal_code=OD",
            "",
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(value["entries"].as_array().map(Vec::len), Some(1));
        let (status, value) = fetch_json_req(
            app.clone(),
            &tokens.a,
            "GET",
            "/tenants/tenant-a/journal-entries?from=2026-01-02&to=2026-01-02",
            "",
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(value["entries"].as_array().map(Vec::len), Some(1));
        assert_eq!(value["entries"][0]["id"], "posted-2-tenant-a");
        let (status, _) = fetch_json_req(
            app.clone(),
            &tokens.a,
            "GET",
            "/tenants/tenant-a/journal-entries?status=BOGUS",
            "",
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        let (status, value) = fetch_json_req(
            app.clone(),
            &tokens.a,
            "GET",
            "/tenants/tenant-a/journal-entries/entry-tenant-a",
            "",
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(value["entry"]["id"], "entry-tenant-a");
        assert_eq!(value["entry"]["lines"].as_array().map(Vec::len), Some(2));
        assert!(value["entry"]["tax_context"].is_null());
        assert!(value["entry"]["confidence_bp"].is_null());
        let (status, _) = fetch_json_req(
            app.clone(),
            &tokens.a,
            "GET",
            "/tenants/tenant-a/journal-entries/no-such-entry",
            "",
        )
        .await?;
        assert_eq!(status, StatusCode::NOT_FOUND);

        let (status, value) = fetch_json_req(
            app.clone(),
            &tokens.a,
            "GET",
            "/tenants/tenant-a/accounts",
            "",
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        let accounts = value["accounts"].as_array().expect("accounts array");
        let vat = accounts
            .iter()
            .find(|account| account["code"] == "4431")
            .expect("catalogue 4431");
        assert_eq!(vat["label"], "TVA facturée");
        assert_eq!(vat["class"], 4);
        assert_eq!(vat["normal_balance"], "CREDIT");
        assert_eq!(vat["is_postable"], true);
        assert_eq!(
            accounts
                .iter()
                .find(|account| account["code"] == "631")
                .expect("catalogue 631")["is_postable"],
            false
        );

        let (status, value) = fetch_json_req(
            app.clone(),
            &tokens.a,
            "GET",
            "/tenants/tenant-a/journals",
            "",
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        let codes: Vec<&str> = value["journals"]
            .as_array()
            .expect("journals array")
            .iter()
            .filter_map(|journal| journal["code"].as_str())
            .collect();
        assert_eq!(codes, ["AN", "BQ", "CA", "HA", "MM", "OD", "VE"]);

        let (status, value) = fetch_json_req(
            app.clone(),
            &tokens.a,
            "GET",
            "/tenants/tenant-a/third-parties",
            "",
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(value["third_parties"].as_array().map(Vec::len), Some(2));
        let third_parties = value["third_parties"].as_array().expect("tiers array");
        let supplier = third_parties
            .iter()
            .find(|party| party["id"] == "tp-supplier-tenant-a")
            .expect("fournisseur avec NIF");
        assert_eq!(supplier["tax_id"], "CI1234567A");
        let no_tax = third_parties
            .iter()
            .find(|party| party["id"] == "tp-no-tax-tenant-a")
            .expect("fournisseur sans NIF");
        assert!(no_tax["tax_id"].is_null());

        let (status, value) = fetch_json_req(
            app.clone(),
            &tokens.a,
            "GET",
            "/tenants/tenant-a/financial-accounts",
            "",
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        let financial = value["financial_accounts"]
            .as_array()
            .expect("financial accounts array");
        assert_eq!(financial.len(), 2);
        let bank = financial
            .iter()
            .find(|account| account["id"] == "fa-bank-tenant-a")
            .expect("compte banque");
        assert_eq!(bank["kind"], "BANK");
        assert_eq!(bank["ledger_account_code"], "521");
        assert_eq!(bank["journal_code"], "BQ");
        let mobile = financial
            .iter()
            .find(|account| account["id"] == "fa-mm-tenant-a")
            .expect("compte mobile money");
        assert_eq!(mobile["mm_operator"], "WAVE");

        let (status, _) = fetch_json_req(
            app.clone(),
            &tokens.b,
            "GET",
            "/tenants/tenant-a/journal-entries",
            "",
        )
        .await?;
        assert_eq!(status, StatusCode::FORBIDDEN);
        Ok(())
    }

    #[tokio::test]
    async fn submit_balanced_sales_draft_posts_and_audits() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        let (status, value) = fetch_json_req(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants/tenant-a/journal-entries",
            SALES_DRAFT,
        )
        .await?;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(value["status"], "POSTED");
        assert_eq!(value["total_xof"], "1180");
        assert!(value["hitl_task_id"].is_null());
        assert_eq!(value["reasons"].as_array().map(Vec::len), Some(0));
        let entry_id = value["id"].as_str().expect("entry id").to_owned();

        let (status, value) = fetch_json_req(
            app.clone(),
            &tokens.a,
            "GET",
            &format!("/tenants/tenant-a/journal-entries/{entry_id}"),
            "",
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(value["entry"]["status"], "POSTED");
        assert_eq!(value["entry"]["lines"].as_array().map(Vec::len), Some(3));
        assert_eq!(value["entry"]["tax_context"]["country"], "CI");
        assert_eq!(value["entry"]["tax_context"]["entry_kind"], "SALES_INVOICE");
        let audit_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log WHERE action = 'JOURNAL_ENTRY_SUBMIT' \
             AND entity = 'JOURNAL_ENTRY' AND entity_id = $1",
        )
        .bind(&entry_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(audit_count, 1);
        Ok(())
    }

    #[tokio::test]
    async fn submit_ci_purchase_without_e_invoice_goes_to_hitl() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        let (status, value) = fetch_json_req(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants/tenant-a/journal-entries",
            CI_PURCHASE_DRAFT,
        )
        .await?;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(value["status"], "PENDING_HITL");
        assert_eq!(value["total_xof"], "1180");
        let task_id = value["hitl_task_id"]
            .as_str()
            .expect("hitl task id")
            .to_owned();
        assert!(value["reasons"]
            .as_array()
            .expect("reasons array")
            .iter()
            .any(|reason| reason["code"] == "MISSING_E_INVOICE"));
        let task_entry: Option<String> = sqlx::query_scalar(
            "SELECT entry_id FROM hitl_tasks WHERE tenant_id = $1 AND id = $2 AND status = 'OPEN'",
        )
        .bind("tenant-a")
        .bind(&task_id)
        .fetch_optional(&pool)
        .await?;
        assert!(task_entry.is_some());
        let reason_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM hitl_reasons WHERE tenant_id = $1 AND task_id = $2 \
             AND reason_code = 'MISSING_E_INVOICE'",
        )
        .bind("tenant-a")
        .bind(&task_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(reason_count, 1);

        // TG, meme brouillon sans tiers : fournisseur inconnu sans NIF.
        let (status, value) = fetch_json_req(
            app.clone(),
            &tokens.b,
            "POST",
            "/tenants/tenant-b/journal-entries",
            CI_PURCHASE_DRAFT,
        )
        .await?;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(value["status"], "PENDING_HITL");
        assert!(value["reasons"]
            .as_array()
            .expect("reasons array")
            .iter()
            .any(|reason| reason["code"] == "SUPPLIER_UNKNOWN_NO_TAX_ID"));
        Ok(())
    }

    #[tokio::test]
    async fn submit_rejects_unbalanced_unknown_and_non_postable() -> Result<()> {
        let (app, _pool, tokens) = test_app().await?;
        let cases = [
            (
                r#"{"journal_code":"HA","entry_date":"2026-01-05","description":"d","confidence_bp":9900,
                    "lines":[{"account_code":"601","side":"DEBIT","amount_xof":"1000","line_role":"PRINCIPAL"},
                             {"account_code":"401","side":"CREDIT","amount_xof":"999","line_role":"THIRD_PARTY"}]}"#,
                "journal lines are not balanced",
            ),
            (
                r#"{"journal_code":"HA","entry_date":"2026-01-05","description":"d","confidence_bp":9900,
                    "lines":[{"account_code":"601","side":"DEBIT","amount_xof":"1000","line_role":"PRINCIPAL"},
                             {"account_code":"9999","side":"CREDIT","amount_xof":"1000","line_role":"THIRD_PARTY"}]}"#,
                "unknown account: 9999",
            ),
            (
                r#"{"journal_code":"HA","entry_date":"2026-01-05","description":"d","confidence_bp":9900,
                    "lines":[{"account_code":"631","side":"DEBIT","amount_xof":"1000","line_role":"PRINCIPAL"},
                             {"account_code":"401","side":"CREDIT","amount_xof":"1000","line_role":"THIRD_PARTY"}]}"#,
                "non-postable account: 631",
            ),
            (
                r#"{"journal_code":"HA","entry_date":"2026-01-05","description":"d","confidence_bp":9900,
                    "lines":[{"account_code":"601","side":"DEBIT","amount_xof":"1000","line_role":"PRINCIPAL"}]}"#,
                "at least two journal lines are required",
            ),
            (
                r#"{"journal_code":"ZZ","entry_date":"2026-01-05","description":"d","confidence_bp":9900,
                    "lines":[{"account_code":"601","side":"DEBIT","amount_xof":"1000","line_role":"PRINCIPAL"},
                             {"account_code":"401","side":"CREDIT","amount_xof":"1000","line_role":"THIRD_PARTY"}]}"#,
                "unknown journal for this tenant",
            ),
            (
                r#"{"journal_code":"OD","entry_date":"2026-01-05","description":"d","confidence_bp":9900,
                    "lines":[{"account_code":"601","side":"DEBIT","amount_xof":"1000","line_role":"PRINCIPAL"},
                             {"account_code":"401","side":"CREDIT","amount_xof":"1000","line_role":"THIRD_PARTY"}]}"#,
                "journal kind cannot receive submitted entries",
            ),
        ];
        for (body, expected_error) in cases {
            let (status, value) = fetch_json_req(
                app.clone(),
                &tokens.a,
                "POST",
                "/tenants/tenant-a/journal-entries",
                body,
            )
            .await?;
            assert_eq!(status, StatusCode::BAD_REQUEST, "body: {body}");
            assert_eq!(value["error"], expected_error, "body: {body}");
        }
        Ok(())
    }

    /// Régression prod 2026-12-13 : `accounts` vide (jamais seedée),
    /// écriture rejetée `unknown account` alors que la suggestion
    /// d'imputation lisait le catalogue JSON. Le seed de démarrage doit
    /// peupler les 283 comptes sur base vierge (vraies migrations),
    /// être idempotent, restaurer un libellé altéré, et laisser passer
    /// l'écriture HA 2442/4451/401 du parcours réel.
    #[tokio::test]
    async fn seed_accounts_populates_fresh_database_idempotently() -> Result<()> {
        let path = std::env::temp_dir().join(format!("ohada-seed-{}.db", Uuid::new_v4().simple()));
        let database_url = format!("sqlite://{}?mode=rwc", path.display());
        run_migrations(&database_url).await?;
        let pool = connect_database(&database_url).await?;

        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM accounts")
            .fetch_one(&pool)
            .await?;
        assert_eq!(count, 0, "base vierge : aucun compte avant seed");

        assert_eq!(seed_accounts(&pool).await?, 283);
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM accounts")
            .fetch_one(&pool)
            .await?;
        assert_eq!(count, 283);
        for code in ["2442", "4451", "401"] {
            let postable: i32 =
                sqlx::query_scalar("SELECT is_postable FROM accounts WHERE code = $1")
                    .bind(code)
                    .fetch_one(&pool)
                    .await?;
            assert_eq!(postable, 1, "compte {code} imputable");
        }

        // Idempotence + upsert : un libellé altéré est restauré, aucun
        // doublon au second passage (redémarrages du serveur).
        sqlx::query("UPDATE accounts SET label = 'altéré' WHERE code = '2442'")
            .execute(&pool)
            .await?;
        assert_eq!(seed_accounts(&pool).await?, 283);
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM accounts")
            .fetch_one(&pool)
            .await?;
        assert_eq!(count, 283);
        let label: String = sqlx::query_scalar("SELECT label FROM accounts WHERE code = '2442'")
            .fetch_one(&pool)
            .await?;
        assert_eq!(label, "Matériel informatique");

        // L'écriture du parcours réel passe le contrôle des comptes.
        sqlx::raw_sql(
            "INSERT INTO tenants (id, name, country_code, created_at)
             VALUES ('tenant-seed', 'Seed', 'TG', 'now');
             INSERT INTO journal_codes (tenant_id, code, label, kind)
             VALUES ('tenant-seed', 'HA', 'Achats', 'PURCHASES');",
        )
        .execute(&pool)
        .await?;
        let token = Uuid::new_v4().simple().to_string();
        let state = AppState::new(pool.clone(), Uuid::new_v4().to_string().into_bytes())?;
        state
            .bootstrap_tokens(vec![TenantCredential {
                tenant_id: "tenant-seed".to_owned(),
                actor_id: "reviewer".to_owned(),
                token: token.clone(),
                scopes: vec![ApiScope::Admin],
                country_code: None,
            }])
            .await?;
        let (status, value) = fetch_json_req(
            router(state),
            &token,
            "POST",
            "/tenants/tenant-seed/journal-entries",
            r#"{"journal_code":"HA","entry_date":"2026-12-12",
                "description":"Facture FAC-2026-1053","confidence_bp":9900,
                "entry_kind":"PURCHASE_INVOICE","decision_amount_xof":"118000",
                "lines":[
                  {"account_code":"2442","side":"DEBIT","amount_xof":"100000","line_role":"PRINCIPAL"},
                  {"account_code":"4451","side":"DEBIT","amount_xof":"18000","line_role":"VAT_INPUT","tax_rule_id":"TG_VAT_STANDARD"},
                  {"account_code":"401","side":"CREDIT","amount_xof":"118000","line_role":"THIRD_PARTY"}]}"#,
        )
        .await?;
        assert_eq!(status, StatusCode::CREATED, "réponse : {value}");
        assert_eq!(value["total_xof"], "118000");

        drop(pool);
        let _ = std::fs::remove_file(&path);
        Ok(())
    }

    #[tokio::test]
    async fn tax_rules_catalogue_is_country_scoped_and_exposes_verification() -> Result<()> {
        let (app, _pool, tokens) = test_app().await?;
        let (status, value) = fetch_json_req(
            app.clone(),
            &tokens.read_a,
            "GET",
            "/tenants/tenant-a/tax-rules",
            "",
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(value["country"], "CI");
        let rules = value["tax_rules"].as_array().expect("tax_rules array");
        assert_eq!(rules.len(), 9);
        let standard = rules
            .iter()
            .find(|rule| rule["id"] == "CI_VAT_STANDARD")
            .expect("CI_VAT_STANDARD");
        assert_eq!(standard["verified"], true);
        assert_eq!(standard["kind"], "VAT");
        assert_eq!(standard["rate_bp"], 1800);
        let reduced = rules
            .iter()
            .find(|rule| rule["id"] == "CI_VAT_REDUCED_9")
            .expect("CI_VAT_REDUCED_9");
        // Pack courant 2.1.0 : TVA réduite 9 % vérifiée (point 1),
        // taux réduits AIRSI toujours non vérifiés (point 3).
        assert_eq!(reduced["verified"], true);
        assert_eq!(reduced["effective_from"], "2026-01-17");
        for id in [
            "CI_AIRSI_REDUCED_2",
            "CI_AIRSI_REDUCED_1_5",
            "CI_AIRSI_REDUCED_0_2",
        ] {
            let rule = rules.iter().find(|rule| rule["id"] == id).expect(id);
            assert_eq!(rule["verified"], false, "{id}");
        }
        assert!(rules.iter().all(|rule| rule["country"] == "CI"));

        let (status, value) = fetch_json_req(
            app.clone(),
            &tokens.b,
            "GET",
            "/tenants/tenant-b/tax-rules",
            "",
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(value["country"], "TG");
        let rules = value["tax_rules"].as_array().expect("tax_rules array");
        assert_eq!(rules.len(), 7);
        assert!(rules.iter().all(|rule| rule["country"] == "TG"));
        assert!(rules
            .iter()
            .any(|rule| rule["id"] == "TG_VAT_STANDARD" && rule["verified"] == true));

        let threshold = rules
            .iter()
            .find(|rule| rule["id"] == "TG_VAT_TURNOVER_THRESHOLD")
            .expect("TG_VAT_TURNOVER_THRESHOLD");
        assert_eq!(threshold["amount_xof"], "100000000");
        let standard = rules
            .iter()
            .find(|rule| rule["id"] == "TG_VAT_STANDARD")
            .expect("TG_VAT_STANDARD");
        assert!(standard["amount_xof"].is_null());

        // Isolement inter-tenants : le jeton TG ne lit pas le catalogue CI.
        let (status, _) = fetch_json_req(
            app.clone(),
            &tokens.b,
            "GET",
            "/tenants/tenant-a/tax-rules",
            "",
        )
        .await?;
        assert_eq!(status, StatusCode::FORBIDDEN);
        Ok(())
    }

    #[tokio::test]
    async fn submit_tax_rule_is_validated_server_side() -> Result<()> {
        let (app, _pool, tokens) = test_app().await?;
        // Règle vérifiée : POSTED.
        let (status, value) = fetch_json_req(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants/tenant-a/journal-entries",
            r#"{"journal_code":"VE","entry_date":"2026-01-05","description":"Vente TVA normale",
                "confidence_bp":9900,
                "lines":[{"account_code":"411","side":"DEBIT","amount_xof":"1180","line_role":"THIRD_PARTY"},
                         {"account_code":"4431","side":"CREDIT","amount_xof":"180","line_role":"VAT_OUTPUT","tax_rule_id":"CI_VAT_STANDARD"},
                         {"account_code":"701","side":"CREDIT","amount_xof":"1000","line_role":"OTHER"}]}"#,
        )
        .await?;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(value["status"], "POSTED");

        // L'ancien indicateur client est ignoré : déclarer la règle
        // vérifiée comme non vérifiée ne change rien, le serveur décide.
        let (status, value) = fetch_json_req(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants/tenant-a/journal-entries",
            r#"{"journal_code":"VE","entry_date":"2026-01-05","description":"Vente TVA normale",
                "confidence_bp":9900,"unverified_tax_rule_ids":["CI_VAT_STANDARD"],
                "lines":[{"account_code":"411","side":"DEBIT","amount_xof":"1180","line_role":"THIRD_PARTY"},
                         {"account_code":"4431","side":"CREDIT","amount_xof":"180","line_role":"VAT_OUTPUT","tax_rule_id":"CI_VAT_STANDARD"},
                         {"account_code":"701","side":"CREDIT","amount_xof":"1000","line_role":"OTHER"}]}"#,
        )
        .await?;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(value["status"], "POSTED");

        // TVA réduite 9 % vérifiée dans le pack courant 2.1.0
        // depuis le 2026-01-17 : POSTED.
        let (status, value) = fetch_json_req(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants/tenant-a/journal-entries",
            r#"{"journal_code":"VE","entry_date":"2026-01-17","description":"Vente TVA réduite",
                "confidence_bp":9900,
                "lines":[{"account_code":"411","side":"DEBIT","amount_xof":"1180","line_role":"THIRD_PARTY"},
                         {"account_code":"4431","side":"CREDIT","amount_xof":"180","line_role":"VAT_OUTPUT","tax_rule_id":"CI_VAT_REDUCED_9"},
                         {"account_code":"701","side":"CREDIT","amount_xof":"1000","line_role":"OTHER"}]}"#,
        )
        .await?;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(value["status"], "POSTED");

        // Règle connue mais non vérifiée (taux réduit AIRSI
        // référencé sur une ligne) : le serveur seul l'envoie en
        // HITL, jamais POSTED automatique.
        let (status, value) = fetch_json_req(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants/tenant-a/journal-entries",
            r#"{"journal_code":"VE","entry_date":"2026-06-15","description":"AIRSI réduit référencé",
                "confidence_bp":9900,
                "lines":[{"account_code":"411","side":"DEBIT","amount_xof":"1180","line_role":"THIRD_PARTY"},
                         {"account_code":"4478","side":"CREDIT","amount_xof":"180","line_role":"VAT_OUTPUT","tax_rule_id":"CI_AIRSI_REDUCED_2"},
                         {"account_code":"701","side":"CREDIT","amount_xof":"1000","line_role":"OTHER"}]}"#,
        )
        .await?;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(value["status"], "PENDING_HITL");
        let reasons = value["reasons"].as_array().expect("reasons array");
        let reason = reasons
            .iter()
            .find(|reason| reason["code"] == "UNVERIFIED_TAX_RULE")
            .expect("UNVERIFIED_TAX_RULE reason");
        assert_eq!(reason["policy_id"], "UNVERIFIED_TAX_RULE");
        assert_eq!(reason["detail"], "CI_AIRSI_REDUCED_2");

        // Identifiant inconnu, d'un autre pays, hors période : 400.
        for (body, expected_error) in [
            (
                r#"{"journal_code":"VE","entry_date":"2026-01-05","description":"d","confidence_bp":9900,
                    "lines":[{"account_code":"411","side":"DEBIT","amount_xof":"1180","line_role":"THIRD_PARTY"},
                             {"account_code":"4431","side":"CREDIT","amount_xof":"180","line_role":"VAT_OUTPUT","tax_rule_id":"CI_NOPE"},
                             {"account_code":"701","side":"CREDIT","amount_xof":"1000","line_role":"OTHER"}]}"#,
                "unknown tax rule",
            ),
            (
                r#"{"journal_code":"VE","entry_date":"2026-01-05","description":"d","confidence_bp":9900,
                    "lines":[{"account_code":"411","side":"DEBIT","amount_xof":"1180","line_role":"THIRD_PARTY"},
                             {"account_code":"4431","side":"CREDIT","amount_xof":"180","line_role":"VAT_OUTPUT","tax_rule_id":"TG_VAT_STANDARD"},
                             {"account_code":"701","side":"CREDIT","amount_xof":"1000","line_role":"OTHER"}]}"#,
                "unknown tax rule",
            ),
            (
                r#"{"journal_code":"VE","entry_date":"2026-01-05","description":"d","confidence_bp":9900,
                    "lines":[{"account_code":"411","side":"DEBIT","amount_xof":"1180","line_role":"THIRD_PARTY"},
                             {"account_code":"4431","side":"CREDIT","amount_xof":"180","line_role":"VAT_OUTPUT","tax_rule_id":"CI_VAT_REDUCED_9"},
                             {"account_code":"701","side":"CREDIT","amount_xof":"1000","line_role":"OTHER"}]}"#,
                "tax rule not applicable on entry date",
            ),
        ] {
            let (status, value) = fetch_json_req(
                app.clone(),
                &tokens.a,
                "POST",
                "/tenants/tenant-a/journal-entries",
                body,
            )
            .await?;
            assert_eq!(status, StatusCode::BAD_REQUEST, "body: {body}");
            assert_eq!(value["error"], expected_error, "body: {body}");
        }
        Ok(())
    }

    /// #111, parcours normal complet : un pack brouillon injecté
    /// uniquement dans ce test (registre substitué, jamais le flux
    /// courant) porte des mappings TVA non vérifiés. La soumission
    /// normale d'une écriture de vente avec ligne TVA, à confiance
    /// maximale, est bloquée en `PENDING_HITL` et le motif est lu
    /// dans le détail réel de la tâche de revue (`GET /hitl/:id`),
    /// pas seulement sérialisé. Contrôle : sans injection, la même
    /// écriture passe `POSTED` — le pack brouillon et ses règles ne
    /// sont pas activés dans le flux courant.
    #[tokio::test]
    async fn injected_draft_pack_unverified_vat_mappings_block_entry_and_show_in_task_detail(
    ) -> Result<()> {
        use core_accounting::country_pack::{
            sha256_content_hash, AccountingRegime, CountryPackCurrency, CountryPackManifest,
            CountryPackResolver, CountryPackRuleFiles, CountryPackStatus, ResolvedCountryPack,
            RuleFileReference, VatAccountMappingBook,
        };

        const TAX_RULES_PATH: &str = "country-packs/ci/ci-test-draft/tax_rules.yaml";
        const HITL_POLICIES_PATH: &str = "country-packs/ci/ci-test-draft/hitl_policies.yaml";
        const JOURNAL_CODES_PATH: &str = "country-packs/ci/ci-test-draft/journal_codes.yaml";
        const VAT_MAPPINGS_PATH: &str = "country-packs/ci/ci-test-draft/vat_account_mappings.yaml";
        // Règle fiscale neutre et vérifiée : le blocage ne peut venir
        // que des mappings TVA non vérifiés du pack injecté.
        const TAX_RULES_YAML: &str = "\
version: 1
country: CI
rules:
  - id: TEST_E_INVOICE
    country: CI
    kind: E_INVOICE
    rate_bp: null
    amount_xof: null
    effective_from: null
    effective_to: null
    source_url: null
    verified: true
    verification_note: \"Fixture de test uniquement.\"
    scope: \"Fixture de test uniquement.\"
";
        const HITL_POLICIES_YAML: &str = "version: 1\npolicies: []\n";
        const JOURNAL_CODES_YAML: &str = "verified: false\njournals: []\n";

        let roles = [
            ("TEST_VAT_DUE", "VAT_DUE", "4401"),
            ("TEST_VAT_CREDIT", "VAT_CREDIT_CARRY_FORWARD", "4402"),
            (
                "TEST_VAT_RECOVERABLE_FIXED",
                "VAT_RECOVERABLE_FIXED_ASSETS",
                "4403",
            ),
            (
                "TEST_VAT_RECOVERABLE_PURCHASES",
                "VAT_RECOVERABLE_PURCHASES",
                "4404",
            ),
            ("TEST_VAT_OTHER_1", "VAT_RECOVERABLE_OTHER_1", "4405"),
            ("TEST_VAT_OTHER_2", "VAT_RECOVERABLE_OTHER_2", "4406"),
            ("TEST_VAT_COLLECTED", "VAT_COLLECTED", "4407"),
        ];
        let mut mappings_yaml = String::from("version: 1\ncountry: CI\nmappings:\n");
        for (id, role, account) in roles {
            mappings_yaml.push_str(&format!(
                "  - id: {id}\n    country: CI\n    role: {role}\n    \
                 account_code: \"{account}\"\n    label: \"Mapping de test {id}\"\n    \
                 verified: false\n    \
                 verification_note: \"Motif de test {id} : validation expert en attente.\"\n    \
                 source: \"fixture injectée dans le test\"\n    scope: null\n"
            ));
        }
        let reference = |path: &str, contents: &str| RuleFileReference {
            path: path.to_owned(),
            schema_version: 1,
            sha256: sha256_content_hash(contents.as_bytes()),
        };
        // Pack brouillon construit par le test. Il porte l'identifiant
        // explicitement affecté à la CI pour que la résolution du
        // parcours normal le trouve dans le registre injecté ; le
        // registre embarqué du flux courant n'est pas touché.
        let mut manifest = CountryPackManifest {
            manifest_schema_version: 1,
            country_code: CountryCode::Ci,
            pack_id: "ci-2026-v2-1".to_owned(),
            pack_version: "0.1.0".to_owned(),
            finance_law_year: 2026,
            effective_from: "2026-01-01".to_owned(),
            effective_to: None,
            status: CountryPackStatus::Draft,
            content_hash: String::new(),
            currency: CountryPackCurrency::Xof,
            supported_regimes: vec![AccountingRegime::Normal],
            rule_files: CountryPackRuleFiles {
                tax_rules: Some(reference(TAX_RULES_PATH, TAX_RULES_YAML)),
                hitl_policies: Some(reference(HITL_POLICIES_PATH, HITL_POLICIES_YAML)),
                journal_mappings: Some(reference(JOURNAL_CODES_PATH, JOURNAL_CODES_YAML)),
                chart_overrides: None,
                filing_calendars: None,
                prompt_rules: None,
                vat_account_mappings: Some(reference(VAT_MAPPINGS_PATH, &mappings_yaml)),
            },
            expert_validation: None,
        };
        manifest.refresh_content_hash()?;
        let manifest_json = serde_json::to_string(&manifest)?;
        let manifest = CountryPackManifest::from_json_with_file_contents(
            &manifest_json,
            [
                (TAX_RULES_PATH, TAX_RULES_YAML.as_bytes()),
                (HITL_POLICIES_PATH, HITL_POLICIES_YAML.as_bytes()),
                (JOURNAL_CODES_PATH, JOURNAL_CODES_YAML.as_bytes()),
                (VAT_MAPPINGS_PATH, mappings_yaml.as_bytes()),
            ],
        )?;
        assert_eq!(manifest.status, CountryPackStatus::Draft);
        let pack = ResolvedCountryPack::with_vat_mapping_book(
            manifest,
            TaxRuleBook::from_yaml(TAX_RULES_YAML)?,
            Some(VatAccountMappingBook::from_yaml(&mappings_yaml)?),
        )?;
        let resolver = CountryPackResolver::from_packs(vec![pack])?;

        // Flux courant embarqué : CI 2.1.0 et TG 2.1.0 avec
        // mappings vérifiés (aucun motif bloquant).
        let embedded = CountryPackResolver::embedded()?;
        let ci = embedded.explicit_pack(CountryCode::Ci)?;
        assert_eq!(ci.manifest().pack_id, "ci-2026-v2-1");
        assert!(ci.vat_mapping_book().is_some());
        assert!(ci.unverified_vat_mapping_reasons().is_empty());
        let tg = embedded.explicit_pack(CountryCode::Tg)?;
        assert_eq!(tg.manifest().pack_id, "tg-2026-v2-1");
        assert!(tg.vat_mapping_book().is_some());
        assert!(tg.unverified_vat_mapping_reasons().is_empty());

        let body = r#"{"journal_code":"VE","entry_date":"2026-01-05","description":"Vente TVA pack brouillon",
            "confidence_bp":10000,
            "lines":[{"account_code":"411","side":"DEBIT","amount_xof":"1180","line_role":"THIRD_PARTY"},
                     {"account_code":"4431","side":"CREDIT","amount_xof":"180","line_role":"VAT_OUTPUT"},
                     {"account_code":"701","side":"CREDIT","amount_xof":"1000","line_role":"OTHER"}]}"#;

        // Contrôle flux courant, sans injection : POSTED.
        let (app, _pool, tokens) = test_app().await?;
        let (status, value) = fetch_json_req(
            app,
            &tokens.a,
            "POST",
            "/tenants/tenant-a/journal-entries",
            body,
        )
        .await?;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(value["status"], "POSTED");

        // Pack brouillon injecté : traitement automatique bloqué.
        let (app, _pool, tokens) = test_app_with_pack_resolver(resolver).await?;
        let (status, value) = fetch_json_req(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants/tenant-a/journal-entries",
            body,
        )
        .await?;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(value["status"], "PENDING_HITL");
        let task_id = value["hitl_task_id"]
            .as_str()
            .expect("hitl_task_id")
            .to_owned();

        // Motif lu dans le détail réel de la tâche de revue.
        let (status, detail) =
            fetch_json_req(app, &tokens.a, "GET", &format!("/hitl/{task_id}"), "").await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(detail["task"]["status"], "OPEN");
        assert_eq!(detail["entry"]["status"], "PENDING_HITL");
        let reasons = detail["reasons"].as_array().expect("reasons array");
        assert_eq!(reasons.len(), roles.len());
        for (id, _, _) in roles {
            let reason = reasons
                .iter()
                .find(|reason| reason["policy_id"] == id)
                .unwrap_or_else(|| panic!("motif {id} visible dans le détail de la tâche"));
            assert_eq!(reason["reason_code"], "UNVERIFIED_TAX_RULE");
            assert_eq!(reason["severity"], "BLOCKING");
            assert_eq!(
                reason["detail"],
                format!("Motif de test {id} : validation expert en attente.")
            );
        }
        Ok(())
    }

    /// #111, vrai parcours NORMAL facture FOURNISSEUR fictive,
    /// pack courant réel `tg-2026-v2-1` (published) chargé par le
    /// résolveur embarqué, sans aucune injection réservée aux
    /// tests : upload -> triage/extraction (providers factices
    /// locaux, aucun appel externe) -> suggestion compte ->
    /// proposition -> PENDING_HITL, zéro comptabilisation avant
    /// décision humaine, au-dessous ET au-dessus du seuil montant
    /// du tenant (1 000 000) -> approbation -> POSTED équilibré,
    /// montants calculés par le moteur seul.
    /// Provenance réelle v2-1 (triplet du manifeste) vérifiée sur
    /// extraction, proposition HITL et contexte fiscal.
    ///
    /// Ventilation par nature : transport 611 -> 4453, services
    /// extérieurs 622 -> 4454, via les rôles du pack courant.
    #[tokio::test]
    async fn tg_v2_supplier_invoice_full_path_zero_posting_before_human_approval() -> Result<()> {
        use core_accounting::country_pack::{CountryPackResolver, CountryPackStatus};

        let embedded = CountryPackResolver::embedded()?;
        let current = embedded.explicit_pack(CountryCode::Tg)?;
        assert_eq!(current.manifest().pack_id, "tg-2026-v2-1");
        assert_eq!(current.manifest().status, CountryPackStatus::Published);
        assert!(current.vat_mapping_book().is_some());
        let provenance = current.provenance();
        let expected_provenance = (
            provenance.pack_id.clone(),
            provenance.pack_version.clone(),
            provenance.content_hash.clone(),
        );
        assert_eq!(expected_provenance.1, "2.1.0");

        // (compte charge, compte TVA attendu, HT, TVA 18 %, TTC) :
        // transport sous le seuil, services sous le seuil, transport
        // au-dessus du seuil.
        for (charge, vat_account, ht, vat, ttc) in [
            ("611", "4453", 100_000i64, 18_000i64, 118_000i64),
            ("622", "4454", 100_000, 18_000, 118_000),
            ("611", "4453", 1_000_000, 180_000, 1_180_000),
        ] {
            let extraction = format!(
                r#"{{"schema_version":"1","document_type":"PURCHASE_INVOICE","currency":"XOF",
                  "supplier":{{"name":"Fournisseur fictif TG","tax_id":null,"tax_id_kind":"ABSENT","confidence_bp":9000}},
                  "document":{{"number":"F-TG-{charge}-{ttc}","issue_date":"2026-01-05","confidence_bp":9000}},
                  "lines":[{{"line_ref":"L1","description":"Charge fictive {charge}","amount_ht":{ht},"vat_rate_printed_pct":18,
                    "vat_amount":{vat},"amount_ttc":{ttc},"confidence_bp":9500}}],
                  "totals":{{"total_ht":{ht},"total_vat":{vat},"total_ttc":{ttc},"arithmetic_consistent":true}},
                  "e_invoice":{{"kind":"NONE","qr_code_present":false,"evidence":""}},
                  "tg_tax_attestation":{{"status":"NOT_APPLICABLE"}},
                  "mobile_money":{{"is_mobile_money":false}},
                  "quality":{{"overall_confidence_bp":9500,"flags":[]}}}}"#
            );
            let storage_dir = test_storage_dir();
            let mut ingestion = invoice_ingestion(storage_dir.clone());
            ingestion.gemini = Arc::new(MockGemini {
                response: extraction,
            });
            let catalog = format!(
                r#"{{"schema_version":1,"verified":true,"verification_note":"fixture only","accounts":[
                    {{"code":"{charge}","label":"Charge fictive {charge}","class":6,"normal_balance":"DEBIT","system":"NORMAL","is_postable":true,"source":{{"page":"1"}}}}
                    ]}}"#
            );
            ingestion.entry_stage =
                Arc::new(suggestion_stage_with_catalog("TG", &catalog, charge)?);
            // Aucune injection de résolveur : packs embarqués courants.
            let (app, pool, tokens) =
                test_app_with_ingestion_and_cors(Some(ingestion), Vec::new(), None).await?;

            let counters = |pool: AnyPool| async move {
                let posted: i64 = sqlx::query_scalar(
                    "SELECT COUNT(*) FROM journal_entries \
                     WHERE tenant_id = 'tenant-b' AND status = 'POSTED'",
                )
                .fetch_one(&pool)
                .await?;
                let pending: i64 = sqlx::query_scalar(
                    "SELECT COUNT(*) FROM journal_entries \
                     WHERE tenant_id = 'tenant-b' AND status = 'PENDING_HITL'",
                )
                .fetch_one(&pool)
                .await?;
                let totals: (i64, i64) = sqlx::query_as(
                    "SELECT CAST(COALESCE(SUM(l.debit), 0) AS BIGINT), \
                            CAST(COALESCE(SUM(l.credit), 0) AS BIGINT) \
                     FROM journal_lines l JOIN journal_entries e ON e.id = l.entry_id \
                     WHERE e.tenant_id = 'tenant-b' AND e.status = 'POSTED'",
                )
                .fetch_one(&pool)
                .await?;
                Ok::<_, anyhow::Error>((posted, pending, totals.0, totals.1))
            };
            let before = counters(pool.clone()).await?;

            // Upload réel par l'endpoint documents, tenant TG.
            let (status, value) = upload(
                app.clone(),
                &tokens.b,
                "/documents",
                "application/pdf",
                format!("%PDF-1.4 facture fictive {charge} {ttc}").into_bytes(),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "réponse : {value}");
            let document = &value["document"];
            assert_eq!(document["status"], "PENDING_HITL", "document : {document}");
            assert_eq!(
                document["imputation_suggestion"]["output"]["decisions"][0]["selected_account"],
                charge
            );
            // Proposition réelle : charge HT / TVA ventilée par
            // nature (4453 transport, 4454 services) / 401 TTC,
            // équilibrée exactement, moteur seul.
            let proposal = &document["entry_proposal"];
            assert_eq!(proposal["status"], "PROPOSED", "proposition : {proposal}");
            assert_eq!(proposal["lines"][0]["account_code"], charge);
            assert_eq!(proposal["lines"][0]["amount_xof"], ht.to_string());
            assert_eq!(proposal["lines"][1]["account_code"], vat_account);
            assert_eq!(proposal["lines"][1]["amount_xof"], vat.to_string());
            assert_eq!(proposal["lines"][1]["tax_rule_id"], "TG_VAT_STANDARD");
            assert_eq!(proposal["lines"][2]["account_code"], "401");
            assert_eq!(proposal["lines"][2]["side"], "CREDIT");
            assert_eq!(proposal["lines"][2]["amount_xof"], ttc.to_string());
            assert_eq!(proposal["total_debit_xof"], ttc.to_string());
            assert_eq!(proposal["total_credit_xof"], ttc.to_string());
            let task_id = document["hitl_task_id"].as_str().expect("task").to_owned();
            let entry_id = document["entry_id"].as_str().expect("entry").to_owned();
            let document_id = document["id"].as_str().expect("doc").to_owned();

            // Zéro comptabilisation avant décision humaine, sous
            // comme au-dessus du seuil.
            assert_eq!(
                counters(pool.clone()).await?,
                (before.0, before.1 + 1, before.2, before.3)
            );

            // Provenance réelle v2 partout où elle est tracée.
            let extraction_pack: (String, String, String) = sqlx::query_as(
                "SELECT pack_id, pack_version, content_hash FROM extractions \
                 WHERE tenant_id = 'tenant-b' AND document_id = $1",
            )
            .bind(&document_id)
            .fetch_one(&pool)
            .await?;
            assert_eq!(extraction_pack, expected_provenance);
            let proposal_pack: (String, String, String) = sqlx::query_as(
                "SELECT pack_id, pack_version, content_hash FROM proposal_hitl_entries \
                 WHERE tenant_id = 'tenant-b' AND entry_id = $1",
            )
            .bind(&entry_id)
            .fetch_one(&pool)
            .await?;
            assert_eq!(proposal_pack, expected_provenance);
            let tax_context: String =
                sqlx::query_scalar("SELECT tax_context_json FROM journal_entries WHERE id = $1")
                    .bind(&entry_id)
                    .fetch_one(&pool)
                    .await?;
            let tax_context: Value = serde_json::from_str(&tax_context)?;
            assert_eq!(tax_context["pack_id"], expected_provenance.0);
            assert_eq!(tax_context["pack_version"], expected_provenance.1);
            assert_eq!(tax_context["content_hash"], expected_provenance.2);

            // Détail HITL réel : tâche ouverte, lignes attendues.
            let (status, detail) =
                fetch_json(app.clone(), &tokens.b, &format!("/hitl/{task_id}")).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(detail["task"]["status"], "OPEN");
            assert_eq!(detail["entry"]["status"], "PENDING_HITL");
            assert_eq!(detail["lines"][0]["account_code"], charge);
            assert_eq!(detail["lines"][1]["account_code"], vat_account);
            assert_eq!(detail["lines"][1]["debit"], vat.to_string());
            assert_eq!(detail["lines"][2]["account_code"], "401");
            assert_eq!(detail["lines"][2]["credit"], ttc.to_string());
            assert_eq!(
                detail["entry_proposal"]["lines"][1]["account_code"],
                vat_account
            );

            // Décision humaine seulement : POSTED équilibré exact.
            let (status, approved) = fetch_json_req(
                app.clone(),
                &tokens.b,
                "POST",
                &format!("/hitl/{task_id}/approve"),
                r#"{"note":"Validation humaine test fictif"}"#,
            )
            .await?;
            assert_eq!(status, StatusCode::OK, "réponse : {approved}");
            assert_eq!(approved["status"], "POSTED");
            assert_eq!(
                counters(pool.clone()).await?,
                (before.0 + 1, before.1, before.2 + ttc, before.3 + ttc)
            );
            std::fs::remove_dir_all(storage_dir)?;
        }
        Ok(())
    }

    /// #113 : transport simulé capturant schéma/prompt demandés.
    struct CapturingGemini {
        response: String,
        calls: Arc<std::sync::atomic::AtomicUsize>,
        last_schema: Arc<std::sync::Mutex<String>>,
        last_prompt: Arc<std::sync::Mutex<String>>,
    }

    impl ai_pipeline::GeminiClient for CapturingGemini {
        fn extract(
            &self,
            request: ai_pipeline::GeminiRequest<'_>,
        ) -> Result<String, ai_pipeline::PipelineError> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            *self.last_schema.lock().unwrap() = request.schema_json.to_owned();
            *self.last_prompt.lock().unwrap() = request.system_prompt.into_owned();
            Ok(self.response.clone())
        }
    }

    /// Bascule TG v2 : les dossiers in-flight tamponnés
    /// tg-2026-v1 avant la bascule restent cohérents avec leur
    /// extraction d'origine. Reprise (extrait, pas encore proposé)
    /// et rejeu BLOCKED après correction produit produisent la
    /// ventilation v1 (4452, sans mappings), provenance et contexte
    /// v1 inchangés, approuvables — jamais recalculés en 4453 par
    /// le pack courant v2. Zéro POSTED avant décision humaine.
    #[tokio::test]
    async fn tg_v1_inflight_resume_and_blocked_replay_keep_origin_pack() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        let payload: Value = serde_json::from_str(
            r#"{"schema_version":"1","document_type":"PURCHASE_INVOICE","currency":"XOF",
              "supplier":{"name":"Transporteur fictif TG","tax_id":null,"tax_id_kind":"ABSENT","confidence_bp":9000},
              "document":{"number":"F-TG-V1-INFLIGHT","issue_date":"2026-01-05","confidence_bp":9000},
              "lines":[{"line_ref":"L1","description":"Transport fictif","amount_ht":100000,"vat_rate_printed_pct":18,
                "vat_amount":18000,"amount_ttc":118000,"confidence_bp":9500}],
              "totals":{"total_ht":100000,"total_vat":18000,"total_ttc":118000,"arithmetic_consistent":true},
              "e_invoice":{"kind":"NONE","qr_code_present":false,"evidence":""},
              "tg_tax_attestation":{"status":"NOT_APPLICABLE"},
              "mobile_money":{"is_mobile_money":false},
              "quality":{"overall_confidence_bp":9500,"flags":[]}}"#,
        )?;
        let suggestion = |account: &str| {
            json!({"output": {
                "overall_confidence_bp": 9999,
                "decisions": [{"line_ref": "L1", "selected_account": account,
                               "confidence_bp": 9999, "candidate_rank": 1,
                               "rationale": "fixture in-flight"}]
            }})
        };
        // Dossiers extraits sous tg-2026-v1 (triplet d'origine).
        for (doc, ext) in [
            ("doc-v1-resume", "ext-v1-resume"),
            ("doc-v1-blocked", "ext-v1-blocked"),
        ] {
            sqlx::query(
                "INSERT INTO source_documents \
                 (id, tenant_id, channel, storage_uri, sha256, mime_type, received_at, doc_type) \
                 VALUES ($1, 'tenant-b', 'UPLOAD', '', $2, 'application/pdf', 'now', 'PURCHASE_INVOICE')",
            )
            .bind(doc)
            .bind(format!("sha-{doc}"))
            .execute(&pool)
            .await?;
            sqlx::query(
                "INSERT INTO extractions \
                 (id, tenant_id, document_id, model, schema_version, payload_json, \
                  confidence_bp, created_at, pack_id, pack_version, content_hash) \
                 VALUES ($1, 'tenant-b', $2, 'test', '1', $3, 9500, 'now', \
                         'tg-2026-v1', '1.0.0', \
                         'sha256:83146f1294351cff1fe71864817a523a6c88c2d49a4aa1fcdaa482e95c45ad4c')",
            )
            .bind(ext)
            .bind(doc)
            .bind(payload.to_string())
            .execute(&pool)
            .await?;
        }

        sqlx::query(
            "INSERT INTO document_imputation_suggestions \
             (extraction_id, tenant_id, decision_model, embedding_model, \
              embedding_version, prompt_version, output_json, candidates_json, created_at) \
             VALUES ('ext-v1-resume', 'tenant-b', 'test', 'test', 'test', 'test', $1, '[]', 'now')",
        )
        .bind(suggestion("611")["output"].to_string())
        .execute(&pool)
        .await?;
        // Reprise : proposition v1 (4452), PENDING_HITL, zéro POSTED.
        let outcome = ingestion::send_proposal_to_hitl(
            &pool,
            "tenant-b",
            "doc-v1-resume",
            "ext-v1-resume",
            &payload,
            &suggestion("611"),
            core_accounting::CountryCode::Tg,
            9500,
            "2026-01-06T00:00:00Z",
        )
        .await
        .map_err(|_| anyhow::anyhow!("send_proposal_to_hitl failed"))?
        .expect("reprise v1 proposée");
        assert_eq!(outcome.entry_status, "PENDING_HITL");
        let entry_id = outcome.entry_id.clone().expect("entry");
        let task_id = outcome.hitl_task_id.clone().expect("task");
        let vat_account: String = sqlx::query_scalar(
            "SELECT account_code FROM journal_lines \
             WHERE tenant_id = 'tenant-b' AND entry_id = $1 AND line_no = 2",
        )
        .bind(&entry_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(
            vat_account, "4452",
            "ventilation v1, pas 4453 du pack courant"
        );
        let marker: (Option<String>, Option<String>) = sqlx::query_as(
            "SELECT pack_id, pack_version FROM proposal_hitl_entries \
             WHERE tenant_id = 'tenant-b' AND extraction_id = 'ext-v1-resume'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(marker, (Some("tg-2026-v1".into()), Some("1.0.0".into())));
        let (status, detail) =
            fetch_json(app.clone(), &tokens.b, &format!("/hitl/{task_id}")).await;
        assert_eq!(status, StatusCode::OK, "{detail}");
        assert_eq!(detail["entry"]["status"], "PENDING_HITL");
        assert_eq!(detail["entry_proposal"]["lines"][1]["account_code"], "4452");
        let (status, approved) = fetch_json_req(
            app.clone(),
            &tokens.b,
            "POST",
            &format!("/hitl/{task_id}/approve"),
            r#"{"note":"dossier v1 validé"}"#,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{approved}");
        assert_eq!(approved["status"], "POSTED");

        // BLOCKED v1 : refus dur (compte inconnu), correction
        // produit vers 611, rejeu = proposition liée v1 (4452).
        sqlx::query(
            "INSERT INTO document_imputation_suggestions \
             (extraction_id, tenant_id, decision_model, embedding_model, \
              embedding_version, prompt_version, output_json, candidates_json, created_at) \
             VALUES ('ext-v1-blocked', 'tenant-b', 'test', 'test', 'test', 'test', $1, '[]', 'now')",
        )
        .bind(suggestion("699999")["output"].to_string())
        .execute(&pool)
        .await?;
        let outcome = ingestion::send_proposal_to_hitl(
            &pool,
            "tenant-b",
            "doc-v1-blocked",
            "ext-v1-blocked",
            &payload,
            &suggestion("699999"),
            core_accounting::CountryCode::Tg,
            9500,
            "2026-01-06T00:00:00Z",
        )
        .await
        .map_err(|_| anyhow::anyhow!("send_proposal_to_hitl failed"))?
        .expect("dossier BLOCKED v1");
        assert_eq!(outcome.entry_status, "BLOCKED");
        let case_id = outcome.blocked_case_id.clone().expect("case");
        let (status, corrected) = fetch_json_req(
            app.clone(),
            &tokens.b,
            "POST",
            &format!("/hitl/{case_id}/correct-source"),
            r#"{"line_ref":"L1","account_code":"611"}"#,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{corrected}");
        let (status, replay) = fetch_json_req(
            app.clone(),
            &tokens.b,
            "POST",
            &format!("/hitl/{case_id}/replay"),
            "",
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{replay}");
        assert_eq!(replay["status"], "PENDING_HITL");
        let linked_entry = replay["entry_id"]
            .as_str()
            .expect("linked entry")
            .to_owned();
        let linked_task = replay["linked_task_id"]
            .as_str()
            .expect("linked task")
            .to_owned();
        let vat_account: String = sqlx::query_scalar(
            "SELECT account_code FROM journal_lines \
             WHERE tenant_id = 'tenant-b' AND entry_id = $1 AND line_no = 2",
        )
        .bind(&linked_entry)
        .fetch_one(&pool)
        .await?;
        assert_eq!(vat_account, "4452", "rejeu v1, pas 4453 du pack courant");
        let context: String =
            sqlx::query_scalar("SELECT tax_context_json FROM journal_entries WHERE id = $1")
                .bind(&linked_entry)
                .fetch_one(&pool)
                .await?;
        let context: Value = serde_json::from_str(&context)?;
        assert_eq!(context["pack_id"], "tg-2026-v1");
        assert_eq!(context["pack_version"], "1.0.0");
        // Extraction d'origine jamais réécrite.
        let origin: (Option<String>, Option<String>) = sqlx::query_as(
            "SELECT pack_id, pack_version FROM extractions WHERE id = 'ext-v1-blocked'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(origin, (Some("tg-2026-v1".into()), Some("1.0.0".into())));
        let (status, approved) = fetch_json_req(
            app.clone(),
            &tokens.b,
            "POST",
            &format!("/hitl/{linked_task}/approve"),
            r#"{"note":"rejeu v1 validé"}"#,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{approved}");
        assert_eq!(approved["status"], "POSTED");
        Ok(())
    }

    /// Transition 2.0.0 -> 2.1.0 (#142, revue) : dossiers
    /// extraction v2 tamponnés du triplet exact `tg-2026-v2`
    /// 2.0.0 avant bascule, repris puis rejoués BLOCKED avec le
    /// registre embarqué courant 2.1.0, sans injection. Triplet
    /// complet 2.0.0 conservé extraction/proposition/contexte
    /// fiscal (4453 seul ne distingue pas 2.0.0 de 2.1.0), zéro
    /// POSTED avant décision, aucun doublon à la reprise.
    #[tokio::test]
    async fn tg_200_inflight_resume_and_blocked_replay_keep_origin_triplet() -> Result<()> {
        use core_accounting::country_pack::{CountryPackResolver, PackProvenance};
        // Ingestion réelle sans injection : registre embarqué
        // courant 2.1.0 (pack_resolver None partout), étape
        // suggestion production, extraction v2 par défaut.
        let storage_dir = test_storage_dir();
        let mut ingestion = invoice_ingestion(storage_dir.clone());
        ingestion.entry_stage = Arc::new(suggestion_stage_with_catalog(
            "TG",
            r#"{"schema_version":1,"verified":true,"verification_note":"fixture only","accounts":[
                {"code":"611","label":"Transports sur achats","class":6,"normal_balance":"DEBIT","system":"NORMAL","is_postable":true,"source":{"page":"1"}}
                ]}"#,
            "611",
        )?);
        let ingestion = ingestion.with_extraction_version(
            crate::ingestion::ExtractionVersion::resolve(None, None)
                .map_err(|_| anyhow::anyhow!("default extraction version"))?,
        );
        let (app, pool, tokens) = test_app_with_ingestion(Some(ingestion)).await?;
        let embedded = CountryPackResolver::embedded()?;
        let current = embedded.explicit_pack(core_accounting::CountryCode::Tg)?;
        assert_eq!(current.manifest().pack_id, "tg-2026-v2-1");
        assert_eq!(current.manifest().pack_version, "2.1.0");
        let origin = PackProvenance {
            pack_id: "tg-2026-v2".to_owned(),
            pack_version: "2.0.0".to_owned(),
            content_hash: "sha256:c0b54d0ea8fbd9fb9a02b33a235555088f56b9b903db3c335f9b58121d1d9249"
                .to_owned(),
        };
        let origin_pack = embedded.resolve_provenance(core_accounting::CountryCode::Tg, &origin)?;
        assert_eq!(origin_pack.provenance(), origin);

        let mut raw = v2_fixture("invoice");
        raw["document"]["issue_date"] = json!("2026-01-05");
        raw["document"]["due_date"] = json!("2026-02-05");
        raw["lines"][0]["description"] = json!("Transport fictif");
        let normalized = ai_pipeline::extraction_v2::normalize_extraction_v2(
            &raw,
            &ai_pipeline::extraction_v2::ExtractionV2Context {
                tenant_country: core_accounting::CountryCode::Tg,
                reference_date: "2026-12-24".to_owned(),
            },
            origin_pack,
        )
        .map_err(|e| anyhow::anyhow!("normalize 2.0.0: {e}"))?;
        assert_eq!(normalized.pack_provenance, origin);
        let normalized_json = serde_json::to_string(&normalized)?;
        let consumer = json!({
            "extraction_schema_version": "2",
            "document_type": raw["document_type"],
            "document_subtype": raw["document_subtype"],
            "normalized": serde_json::from_str::<Value>(&normalized_json)?,
        });
        let suggestion = |account: &str| {
            json!({"output": {
                "overall_confidence_bp": 9999,
                "decisions": [{"line_ref": "L1", "selected_account": account,
                               "confidence_bp": 9999, "candidate_rank": 1,
                               "rationale": "fixture transition 2.0.0"}]
            }})
        };
        for (doc, ext) in [
            ("doc-200-resume", "ext-200-resume"),
            ("doc-200-blocked", "ext-200-blocked"),
        ] {
            sqlx::query(
                "INSERT INTO source_documents \
                 (id, tenant_id, channel, storage_uri, sha256, mime_type, received_at, doc_type, \
                  triage_status, complexity) \
                 VALUES ($1, 'tenant-b', 'UPLOAD', '', $2, 'application/pdf', 'now', 'PURCHASE_INVOICE', \
                         'ACCEPTED', 'SIMPLE')",
            )
            .bind(doc)
            .bind(format!("sha-{doc}"))
            .execute(&pool)
            .await?;
            sqlx::query(
                "INSERT INTO extractions \
                 (id, tenant_id, document_id, model, schema_version, payload_json, \
                  confidence_bp, created_at, pack_id, pack_version, content_hash) \
                 VALUES ($1, 'tenant-b', $2, 'test', '2', $3, 9500, 'now', $4, $5, $6)",
            )
            .bind(ext)
            .bind(doc)
            .bind(raw.to_string())
            .bind(&origin.pack_id)
            .bind(&origin.pack_version)
            .bind(&origin.content_hash)
            .execute(&pool)
            .await?;
            sqlx::query(
                "INSERT INTO extraction_normalized_v2 \
                 (extraction_id, tenant_id, record_schema_version, normalized_json, \
                  fragment_pack_id, fragment_pack_version, fragment_content_hash, created_at) \
                 VALUES ($1, 'tenant-b', $2, $3, $4, $5, $6, 'now')",
            )
            .bind(ext)
            .bind(&normalized.record_schema_version)
            .bind(&normalized_json)
            .bind(&normalized.extraction_v2_pack_provenance.pack_id)
            .bind(&normalized.extraction_v2_pack_provenance.pack_version)
            .bind(&normalized.extraction_v2_pack_provenance.content_hash)
            .execute(&pool)
            .await?;
        }
        let seed_suggestion = |ext: &'static str, account: &'static str| {
            let pool = pool.clone();
            let output = suggestion(account)["output"].to_string();
            async move {
                sqlx::query(
                    "INSERT INTO document_imputation_suggestions \
                     (extraction_id, tenant_id, decision_model, embedding_model, \
                      embedding_version, prompt_version, output_json, candidates_json, created_at) \
                     VALUES ($1, 'tenant-b', 'test', 'test', 'test', 'test', $2, '[]', 'now')",
                )
                .bind(ext)
                .bind(output)
                .execute(&pool)
                .await
            }
        };
        let triplet_of = |entry_id: String| {
            let pool = pool.clone();
            async move {
                let marker: (Option<String>, Option<String>, Option<String>) = sqlx::query_as(
                    "SELECT pack_id, pack_version, content_hash FROM proposal_hitl_entries \
                     WHERE tenant_id = 'tenant-b' AND entry_id = $1",
                )
                .bind(&entry_id)
                .fetch_one(&pool)
                .await?;
                let context: String = sqlx::query_scalar(
                    "SELECT tax_context_json FROM journal_entries WHERE id = $1",
                )
                .bind(&entry_id)
                .fetch_one(&pool)
                .await?;
                let context: Value = serde_json::from_str(&context)?;
                Ok::<_, anyhow::Error>((marker, context))
            }
        };
        let assert_origin = |marker: &(Option<String>, Option<String>, Option<String>),
                             context: &Value| {
            assert_eq!(
                marker,
                &(
                    Some(origin.pack_id.clone()),
                    Some(origin.pack_version.clone()),
                    Some(origin.content_hash.clone())
                ),
                "triplet proposition = 2.0.0 d'origine"
            );
            assert_eq!(context["pack_id"], origin.pack_id);
            assert_eq!(context["pack_version"], origin.pack_version);
            assert_eq!(context["content_hash"], origin.content_hash);
        };

        // Reprise 2.0.0 sous courant 2.1.0 par la vraie route
        // HTTP : extraction persistée rechargée en base (aucun
        // helper en mémoire, aucun payload fourni par le test),
        // PENDING_HITL, 4453, zéro POSTED, reprise répétée sans
        // doublon.
        let (status, resumed) = fetch_json_req(
            app.clone(),
            &tokens.b,
            "POST",
            "/documents/doc-200-resume/resume",
            "",
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{resumed}");
        let document = &resumed["document"];
        assert_eq!(document["status"], "PENDING_HITL", "{document}");
        assert_eq!(document["extraction_id"], "ext-200-resume");
        let entry_id = document["entry_id"].as_str().expect("entry").to_owned();
        let task_id = document["hitl_task_id"].as_str().expect("task").to_owned();
        let (marker, context) = triplet_of(entry_id.clone()).await?;
        assert_origin(&marker, &context);
        let counts: (i64, i64, i64) = sqlx::query_as(
            "SELECT (SELECT COUNT(*) FROM journal_entries WHERE tenant_id='tenant-b' AND document_id='doc-200-resume' AND status='POSTED'), \
                    (SELECT COUNT(*) FROM journal_entries WHERE tenant_id='tenant-b' AND document_id='doc-200-resume'), \
                    (SELECT COUNT(*) FROM hitl_tasks WHERE tenant_id='tenant-b' AND document_id='doc-200-resume')",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(counts, (0, 1, 1), "zéro POSTED avant décision");
        let (status, resumed_again) = fetch_json_req(
            app.clone(),
            &tokens.b,
            "POST",
            "/documents/doc-200-resume/resume",
            "",
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{resumed_again}");
        assert_eq!(resumed_again["document"]["entry_id"], entry_id);
        assert_eq!(resumed_again["document"]["hitl_task_id"], task_id);
        assert_eq!(resumed_again["document"]["extraction_id"], "ext-200-resume");
        let entries: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM journal_entries WHERE tenant_id='tenant-b' AND document_id='doc-200-resume'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(entries, 1, "reprise sans doublon");
        let (status, detail) =
            fetch_json(app.clone(), &tokens.b, &format!("/hitl/{task_id}")).await;
        assert_eq!(status, StatusCode::OK, "{detail}");
        assert_eq!(detail["extraction_state"]["kind"], "V2");
        assert_eq!(detail["extraction_state"]["approvable"], true);
        assert_eq!(detail["entry_proposal"]["lines"][1]["account_code"], "4453");
        let (status, approved) = fetch_json_req(
            app.clone(),
            &tokens.b,
            "POST",
            &format!("/hitl/{task_id}/approve"),
            r#"{"note":"dossier 2.0.0 validé"}"#,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{approved}");
        assert_eq!(approved["status"], "POSTED");
        let totals: (i64, i64) = sqlx::query_as(
            "SELECT COALESCE(SUM(debit),0), COALESCE(SUM(credit),0) \
             FROM journal_lines WHERE entry_id = $1",
        )
        .bind(&entry_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(totals, (118000, 118000), "POSTED équilibré exact (reprise)");

        // BLOCKED 2.0.0 : refus dur, correction produit, rejeu
        // sous courant 2.1.0 = proposition liée triplet 2.0.0.
        seed_suggestion("ext-200-blocked", "699999").await?;
        let outcome = ingestion::send_proposal_to_hitl(
            &pool,
            "tenant-b",
            "doc-200-blocked",
            "ext-200-blocked",
            &consumer,
            &suggestion("699999"),
            core_accounting::CountryCode::Tg,
            9500,
            "2026-01-06T00:00:00Z",
        )
        .await
        .map_err(|_| anyhow::anyhow!("send_proposal_to_hitl failed"))?
        .expect("dossier BLOCKED 2.0.0");
        assert_eq!(outcome.entry_status, "BLOCKED");
        let case_id = outcome.blocked_case_id.clone().expect("case");
        let (status, corrected) = fetch_json_req(
            app.clone(),
            &tokens.b,
            "POST",
            &format!("/hitl/{case_id}/correct-source"),
            r#"{"line_ref":"L1","account_code":"611"}"#,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{corrected}");
        let (status, replay) = fetch_json_req(
            app.clone(),
            &tokens.b,
            "POST",
            &format!("/hitl/{case_id}/replay"),
            "",
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{replay}");
        assert_eq!(replay["status"], "PENDING_HITL");
        let linked_entry = replay["entry_id"].as_str().expect("linked").to_owned();
        let linked_task = replay["linked_task_id"]
            .as_str()
            .expect("linked task")
            .to_owned();
        let (marker, context) = triplet_of(linked_entry.clone()).await?;
        assert_origin(&marker, &context);
        let posted: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM journal_entries WHERE tenant_id='tenant-b' AND document_id='doc-200-blocked' AND status='POSTED'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(posted, 0, "zéro POSTED avant décision (rejeu)");
        let origin_row: (String, String, String) = sqlx::query_as(
            "SELECT pack_id, pack_version, content_hash FROM extractions WHERE id = 'ext-200-blocked'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(
            origin_row,
            (
                origin.pack_id.clone(),
                origin.pack_version.clone(),
                origin.content_hash.clone()
            ),
            "extraction d'origine jamais réécrite"
        );
        let (status, approved) = fetch_json_req(
            app.clone(),
            &tokens.b,
            "POST",
            &format!("/hitl/{linked_task}/approve"),
            r#"{"note":"rejeu 2.0.0 validé"}"#,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{approved}");
        assert_eq!(approved["status"], "POSTED");
        let totals: (i64, i64) = sqlx::query_as(
            "SELECT COALESCE(SUM(debit),0), COALESCE(SUM(credit),0) \
             FROM journal_lines WHERE entry_id = $1",
        )
        .bind(&linked_entry)
        .fetch_one(&pool)
        .await?;
        assert_eq!(totals, (118000, 118000), "POSTED équilibré exact");
        std::fs::remove_dir_all(&storage_dir).ok();
        Ok(())
    }

    /// #111, affectation CI 2.1.0 : reprise et rejeu BLOCKED de
    /// dossiers antérieurs tamponnés ci-2026-v1 (1.0.0) et
    /// ci-2026-v2 (2.0.0), registre embarqué sans injection,
    /// comme `tg_200_inflight_resume_and_blocked_replay_keep_origin_triplet`.
    /// Provenance d'origine intacte (extraction, proposition,
    /// contexte fiscal), aucun réestampillage sur 2.1.0, aucun
    /// doublon, zéro POSTED avant décision humaine.
    #[tokio::test]
    async fn ci_v1_v2_inflight_resume_and_blocked_replay_keep_origin_triplet() -> Result<()> {
        use core_accounting::country_pack::{CountryPackResolver, PackProvenance};
        let storage_dir = test_storage_dir();
        let mut ingestion = invoice_ingestion(storage_dir.clone());
        ingestion.entry_stage = Arc::new(suggestion_stage_with_catalog(
            "CI",
            r#"{"schema_version":1,"verified":true,"verification_note":"fixture only","accounts":[
                {"code":"611","label":"Transports sur achats","class":6,"normal_balance":"DEBIT","system":"NORMAL","is_postable":true,"source":{"page":"1"}}
                ]}"#,
            "611",
        )?);
        let ingestion = ingestion.with_extraction_version(
            crate::ingestion::ExtractionVersion::resolve(None, None)
                .map_err(|_| anyhow::anyhow!("default extraction version"))?,
        );
        let (app, pool, tokens) = test_app_with_ingestion(Some(ingestion)).await?;
        let embedded = CountryPackResolver::embedded()?;
        let current = embedded.explicit_pack(core_accounting::CountryCode::Ci)?;
        assert_eq!(current.manifest().pack_id, "ci-2026-v2-1");
        assert_eq!(current.manifest().pack_version, "2.1.0");

        // (étiquette, triplet d'origine exact, compte TVA attendu :
        // v1 sans mappings = 4452, v2 mappings = 4453 transport).
        let origins: [(&str, PackProvenance, &str); 2] = [
            (
                "v1",
                PackProvenance {
                    pack_id: "ci-2026-v1".to_owned(),
                    pack_version: "1.0.0".to_owned(),
                    content_hash:
                        "sha256:1d071fe9fe717b3fbae9b87f44595453cce33653c8cebf3870f98e999cbedc9b"
                            .to_owned(),
                },
                "4452",
            ),
            (
                "v2",
                PackProvenance {
                    pack_id: "ci-2026-v2".to_owned(),
                    pack_version: "2.0.0".to_owned(),
                    content_hash:
                        "sha256:a5b57d5b8c341aeff500d8c7f0b877fec6a887befa1a8e699df9d2a1f621ed04"
                            .to_owned(),
                },
                "4453",
            ),
        ];

        for (label, origin, vat_account) in &origins {
            let origin_pack =
                embedded.resolve_provenance(core_accounting::CountryCode::Ci, origin)?;
            assert_eq!(origin_pack.provenance(), *origin);
            assert!(!embedded.is_current_pack(&origin.pack_id));

            let mut raw = v2_fixture("invoice");
            raw["country_code_detected"] = json!("CI");
            raw["document"]["issue_date"] = json!("2026-01-05");
            raw["document"]["due_date"] = json!("2026-02-05");
            raw["lines"][0]["description"] = json!("Transport fictif");
            let normalized = ai_pipeline::extraction_v2::normalize_extraction_v2(
                &raw,
                &ai_pipeline::extraction_v2::ExtractionV2Context {
                    tenant_country: core_accounting::CountryCode::Ci,
                    reference_date: "2026-12-24".to_owned(),
                },
                origin_pack,
            )
            .map_err(|e| anyhow::anyhow!("normalize {label}: {e}"))?;
            assert_eq!(normalized.pack_provenance, *origin);
            let normalized_json = serde_json::to_string(&normalized)?;
            let consumer = json!({
                "extraction_schema_version": "2",
                "document_type": raw["document_type"],
                "document_subtype": raw["document_subtype"],
                "normalized": serde_json::from_str::<Value>(&normalized_json)?,
            });
            let suggestion = |account: &str| {
                json!({"output": {
                    "overall_confidence_bp": 9999,
                    "decisions": [{"line_ref": "L1", "selected_account": account,
                                   "confidence_bp": 9999, "candidate_rank": 1,
                                   "rationale": "fixture transition CI"}]
                }})
            };
            let resume_doc = format!("doc-ci-{label}-resume");
            let resume_ext = format!("ext-ci-{label}-resume");
            let blocked_doc = format!("doc-ci-{label}-blocked");
            let blocked_ext = format!("ext-ci-{label}-blocked");
            for (doc, ext) in [(&resume_doc, &resume_ext), (&blocked_doc, &blocked_ext)] {
                sqlx::query(
                    "INSERT INTO source_documents \
                     (id, tenant_id, channel, storage_uri, sha256, mime_type, received_at, doc_type, \
                      triage_status, complexity) \
                     VALUES ($1, 'tenant-a', 'UPLOAD', '', $2, 'application/pdf', 'now', 'PURCHASE_INVOICE', \
                             'ACCEPTED', 'SIMPLE')",
                )
                .bind(doc)
                .bind(format!("sha-{doc}"))
                .execute(&pool)
                .await?;
                sqlx::query(
                    "INSERT INTO extractions \
                     (id, tenant_id, document_id, model, schema_version, payload_json, \
                      confidence_bp, created_at, pack_id, pack_version, content_hash) \
                     VALUES ($1, 'tenant-a', $2, 'test', '2', $3, 9500, 'now', $4, $5, $6)",
                )
                .bind(ext)
                .bind(doc)
                .bind(raw.to_string())
                .bind(&origin.pack_id)
                .bind(&origin.pack_version)
                .bind(&origin.content_hash)
                .execute(&pool)
                .await?;
                sqlx::query(
                    "INSERT INTO extraction_normalized_v2 \
                     (extraction_id, tenant_id, record_schema_version, normalized_json, \
                      fragment_pack_id, fragment_pack_version, fragment_content_hash, created_at) \
                     VALUES ($1, 'tenant-a', $2, $3, $4, $5, $6, 'now')",
                )
                .bind(ext)
                .bind(&normalized.record_schema_version)
                .bind(&normalized_json)
                .bind(&normalized.extraction_v2_pack_provenance.pack_id)
                .bind(&normalized.extraction_v2_pack_provenance.pack_version)
                .bind(&normalized.extraction_v2_pack_provenance.content_hash)
                .execute(&pool)
                .await?;
            }
            let triplet_of = |entry_id: String| {
                let pool = pool.clone();
                async move {
                    let marker: (Option<String>, Option<String>, Option<String>) = sqlx::query_as(
                        "SELECT pack_id, pack_version, content_hash FROM proposal_hitl_entries \
                             WHERE tenant_id = 'tenant-a' AND entry_id = $1",
                    )
                    .bind(&entry_id)
                    .fetch_one(&pool)
                    .await?;
                    let context: String = sqlx::query_scalar(
                        "SELECT tax_context_json FROM journal_entries WHERE id = $1",
                    )
                    .bind(&entry_id)
                    .fetch_one(&pool)
                    .await?;
                    let context: Value = serde_json::from_str(&context)?;
                    Ok::<_, anyhow::Error>((marker, context))
                }
            };
            let assert_origin = |marker: &(Option<String>, Option<String>, Option<String>),
                                 context: &Value| {
                assert_eq!(
                    marker,
                    &(
                        Some(origin.pack_id.clone()),
                        Some(origin.pack_version.clone()),
                        Some(origin.content_hash.clone())
                    ),
                    "triplet proposition = {label} d'origine, pas 2.1.0"
                );
                assert_eq!(context["pack_id"], origin.pack_id);
                assert_eq!(context["pack_version"], origin.pack_version);
                assert_eq!(context["content_hash"], origin.content_hash);
            };

            // Reprise sous courant 2.1.0 par la vraie route HTTP :
            // PENDING_HITL, compte TVA du pack d'origine, zéro
            // POSTED, reprise répétée sans doublon.
            let (status, resumed) = fetch_json_req(
                app.clone(),
                &tokens.a,
                "POST",
                &format!("/documents/{resume_doc}/resume"),
                "",
            )
            .await?;
            assert_eq!(status, StatusCode::OK, "{label}: {resumed}");
            let document = &resumed["document"];
            assert_eq!(document["status"], "PENDING_HITL", "{label}: {document}");
            assert_eq!(document["extraction_id"], resume_ext.as_str());
            let entry_id = document["entry_id"].as_str().expect("entry").to_owned();
            let task_id = document["hitl_task_id"].as_str().expect("task").to_owned();
            let (marker, context) = triplet_of(entry_id.clone()).await?;
            assert_origin(&marker, &context);
            let counts: (i64, i64, i64) = sqlx::query_as(
                "SELECT (SELECT COUNT(*) FROM journal_entries WHERE tenant_id='tenant-a' AND document_id=$1 AND status='POSTED'), \
                        (SELECT COUNT(*) FROM journal_entries WHERE tenant_id='tenant-a' AND document_id=$1), \
                        (SELECT COUNT(*) FROM hitl_tasks WHERE tenant_id='tenant-a' AND document_id=$1)",
            )
            .bind(&resume_doc)
            .fetch_one(&pool)
            .await?;
            assert_eq!(counts, (0, 1, 1), "{label}: zéro POSTED avant décision");
            let (status, resumed_again) = fetch_json_req(
                app.clone(),
                &tokens.a,
                "POST",
                &format!("/documents/{resume_doc}/resume"),
                "",
            )
            .await?;
            assert_eq!(status, StatusCode::OK, "{label}: {resumed_again}");
            assert_eq!(resumed_again["document"]["entry_id"], entry_id);
            assert_eq!(resumed_again["document"]["hitl_task_id"], task_id);
            let entries: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM journal_entries WHERE tenant_id='tenant-a' AND document_id=$1",
            )
            .bind(&resume_doc)
            .fetch_one(&pool)
            .await?;
            assert_eq!(entries, 1, "{label}: reprise sans doublon");
            let (status, detail) =
                fetch_json(app.clone(), &tokens.a, &format!("/hitl/{task_id}")).await;
            assert_eq!(status, StatusCode::OK, "{label}: {detail}");
            assert_eq!(detail["extraction_state"]["kind"], "V2");
            assert_eq!(detail["extraction_state"]["approvable"], true);
            assert_eq!(
                detail["entry_proposal"]["lines"][1]["account_code"], *vat_account,
                "{label}: ventilation du pack d'origine"
            );
            let (status, approved) = fetch_json_req(
                app.clone(),
                &tokens.a,
                "POST",
                &format!("/hitl/{task_id}/approve"),
                r#"{"note":"dossier CI antérieur validé"}"#,
            )
            .await?;
            assert_eq!(status, StatusCode::OK, "{label}: {approved}");
            assert_eq!(approved["status"], "POSTED");
            let totals: (i64, i64) = sqlx::query_as(
                "SELECT COALESCE(SUM(debit),0), COALESCE(SUM(credit),0) \
                 FROM journal_lines WHERE entry_id = $1",
            )
            .bind(&entry_id)
            .fetch_one(&pool)
            .await?;
            assert_eq!(
                totals,
                (118000, 118000),
                "{label}: POSTED équilibré (reprise)"
            );

            // BLOCKED antérieur : refus dur, correction produit,
            // rejeu sous courant 2.1.0 = proposition liée triplet
            // d'origine, zéro POSTED avant décision.
            sqlx::query(
                "INSERT INTO document_imputation_suggestions \
                 (extraction_id, tenant_id, decision_model, embedding_model, \
                  embedding_version, prompt_version, output_json, candidates_json, created_at) \
                 VALUES ($1, 'tenant-a', 'test', 'test', 'test', 'test', $2, '[]', 'now')",
            )
            .bind(&blocked_ext)
            .bind(suggestion("699999")["output"].to_string())
            .execute(&pool)
            .await?;
            let outcome = ingestion::send_proposal_to_hitl(
                &pool,
                "tenant-a",
                &blocked_doc,
                &blocked_ext,
                &consumer,
                &suggestion("699999"),
                core_accounting::CountryCode::Ci,
                9500,
                "2026-01-06T00:00:00Z",
            )
            .await
            .map_err(|_| anyhow::anyhow!("send_proposal_to_hitl failed"))?
            .expect("dossier BLOCKED CI antérieur");
            assert_eq!(outcome.entry_status, "BLOCKED", "{label}");
            let case_id = outcome.blocked_case_id.clone().expect("case");
            let (status, corrected) = fetch_json_req(
                app.clone(),
                &tokens.a,
                "POST",
                &format!("/hitl/{case_id}/correct-source"),
                r#"{"line_ref":"L1","account_code":"611"}"#,
            )
            .await?;
            assert_eq!(status, StatusCode::OK, "{label}: {corrected}");
            let (status, replay) = fetch_json_req(
                app.clone(),
                &tokens.a,
                "POST",
                &format!("/hitl/{case_id}/replay"),
                "",
            )
            .await?;
            assert_eq!(status, StatusCode::OK, "{label}: {replay}");
            assert_eq!(replay["status"], "PENDING_HITL", "{label}: {replay}");
            let linked_entry = replay["entry_id"].as_str().expect("linked").to_owned();
            let linked_task = replay["linked_task_id"]
                .as_str()
                .expect("linked task")
                .to_owned();
            let (marker, context) = triplet_of(linked_entry.clone()).await?;
            assert_origin(&marker, &context);
            let posted: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM journal_entries WHERE tenant_id='tenant-a' AND document_id=$1 AND status='POSTED'",
            )
            .bind(&blocked_doc)
            .fetch_one(&pool)
            .await?;
            assert_eq!(posted, 0, "{label}: zéro POSTED avant décision (rejeu)");
            let origin_row: (String, String, String) = sqlx::query_as(
                "SELECT pack_id, pack_version, content_hash FROM extractions WHERE id = $1",
            )
            .bind(&blocked_ext)
            .fetch_one(&pool)
            .await?;
            assert_eq!(
                origin_row,
                (
                    origin.pack_id.clone(),
                    origin.pack_version.clone(),
                    origin.content_hash.clone()
                ),
                "{label}: extraction d'origine jamais réécrite"
            );
            let (status, approved) = fetch_json_req(
                app.clone(),
                &tokens.a,
                "POST",
                &format!("/hitl/{linked_task}/approve"),
                r#"{"note":"rejeu CI antérieur validé"}"#,
            )
            .await?;
            assert_eq!(status, StatusCode::OK, "{label}: {approved}");
            assert_eq!(approved["status"], "POSTED");
            let totals: (i64, i64) = sqlx::query_as(
                "SELECT COALESCE(SUM(debit),0), COALESCE(SUM(credit),0) \
                 FROM journal_lines WHERE entry_id = $1",
            )
            .bind(&linked_entry)
            .fetch_one(&pool)
            .await?;
            assert_eq!(
                totals,
                (118000, 118000),
                "{label}: POSTED équilibré (rejeu)"
            );
        }
        std::fs::remove_dir_all(&storage_dir).ok();
        Ok(())
    }

    /// Triplet partiel (#141, revue) : identifiant absent mais
    /// version ou empreinte présente = refus explicite en reprise
    /// (dossier BLOCKED, aucune écriture) et en rejeu, jamais un
    /// calcul sur les règles historiques figées. Contrôle : le
    /// triplet entièrement absent garde le comportement
    /// historique (proposition figée 4452, PENDING_HITL).
    #[tokio::test]
    async fn partial_pack_triplet_refused_on_resume_and_replay() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        let payload: Value = serde_json::from_str(
            r#"{"schema_version":"1","document_type":"PURCHASE_INVOICE","currency":"XOF",
              "supplier":{"name":"Transporteur fictif TG","tax_id":null,"tax_id_kind":"ABSENT","confidence_bp":9000},
              "document":{"number":"F-TG-PARTIAL","issue_date":"2026-01-05","confidence_bp":9000},
              "lines":[{"line_ref":"L1","description":"Transport fictif","amount_ht":100000,"vat_rate_printed_pct":18,
                "vat_amount":18000,"amount_ttc":118000,"confidence_bp":9500}],
              "totals":{"total_ht":100000,"total_vat":18000,"total_ttc":118000,"arithmetic_consistent":true},
              "e_invoice":{"kind":"NONE","qr_code_present":false,"evidence":""},
              "tg_tax_attestation":{"status":"NOT_APPLICABLE"},
              "mobile_money":{"is_mobile_money":false},
              "quality":{"overall_confidence_bp":9500,"flags":[]}}"#,
        )?;
        let suggestion = json!({"output": {
            "overall_confidence_bp": 9999,
            "decisions": [{"line_ref": "L1", "selected_account": "611",
                           "confidence_bp": 9999, "candidate_rank": 1,
                           "rationale": "fixture triplet partiel"}]
        }});
        // (doc, ext, pack_id, pack_version, content_hash)
        type PartialCase<'a> = (
            &'a str,
            &'a str,
            Option<&'a str>,
            Option<&'a str>,
            Option<&'a str>,
        );
        let cases: [PartialCase<'_>; 3] = [
            (
                "doc-partial-version",
                "ext-partial-version",
                None,
                Some("1.0.0"),
                None,
            ),
            (
                "doc-partial-hash",
                "ext-partial-hash",
                None,
                None,
                Some("sha256:83146f1294351cff1fe71864817a523a6c88c2d49a4aa1fcdaa482e95c45ad4c"),
            ),
            ("doc-no-provenance", "ext-no-provenance", None, None, None),
        ];
        for (doc, ext, pack_id, pack_version, content_hash) in cases {
            sqlx::query(
                "INSERT INTO source_documents \
                 (id, tenant_id, channel, storage_uri, sha256, mime_type, received_at, doc_type) \
                 VALUES ($1, 'tenant-b', 'UPLOAD', '', $2, 'application/pdf', 'now', 'PURCHASE_INVOICE')",
            )
            .bind(doc)
            .bind(format!("sha-{doc}"))
            .execute(&pool)
            .await?;
            sqlx::query(
                "INSERT INTO extractions \
                 (id, tenant_id, document_id, model, schema_version, payload_json, \
                  confidence_bp, created_at, pack_id, pack_version, content_hash) \
                 VALUES ($1, 'tenant-b', $2, 'test', '1', $3, 9500, 'now', $4, $5, $6)",
            )
            .bind(ext)
            .bind(doc)
            .bind(payload.to_string())
            .bind(pack_id)
            .bind(pack_version)
            .bind(content_hash)
            .execute(&pool)
            .await?;
            sqlx::query(
                "INSERT INTO document_imputation_suggestions \
                 (extraction_id, tenant_id, decision_model, embedding_model, \
                  embedding_version, prompt_version, output_json, candidates_json, created_at) \
                 VALUES ($1, 'tenant-b', 'test', 'test', 'test', 'test', $2, '[]', 'now')",
            )
            .bind(ext)
            .bind(suggestion["output"].to_string())
            .execute(&pool)
            .await?;
        }
        let send = |doc: &'static str, ext: &'static str| {
            let pool = pool.clone();
            let payload = payload.clone();
            let suggestion = suggestion.clone();
            async move {
                ingestion::send_proposal_to_hitl(
                    &pool,
                    "tenant-b",
                    doc,
                    ext,
                    &payload,
                    &suggestion,
                    core_accounting::CountryCode::Tg,
                    9500,
                    "2026-01-06T00:00:00Z",
                )
                .await
                .map_err(|_| anyhow::anyhow!("send_proposal_to_hitl failed"))
            }
        };
        // Reprise partielle : BLOCKED motivé, aucune écriture/tâche.
        for (doc, ext) in [
            ("doc-partial-version", "ext-partial-version"),
            ("doc-partial-hash", "ext-partial-hash"),
        ] {
            let outcome = send(doc, ext).await?.expect("dossier BLOCKED partiel");
            assert_eq!(outcome.entry_status, "BLOCKED", "{doc}");
            assert!(outcome.entry_id.is_none(), "{doc}");
            let case_id = outcome.blocked_case_id.clone().expect("case");
            let refusals: String = sqlx::query_scalar(
                "SELECT refusals_json FROM proposal_blocked_cases WHERE id = $1",
            )
            .bind(&case_id)
            .fetch_one(&pool)
            .await?;
            assert!(
                refusals.contains("PACK_PROVENANCE_MISMATCH"),
                "{doc}: {refusals}"
            );
            // Rejeu : toujours refusé, dossier BLOCKED, rien créé.
            let (status, replay) = fetch_json_req(
                app.clone(),
                &tokens.b,
                "POST",
                &format!("/hitl/{case_id}/replay"),
                "",
            )
            .await?;
            assert_eq!(status, StatusCode::OK, "{replay}");
            assert_eq!(replay["status"], "BLOCKED", "{replay}");
            assert_eq!(replay["hard_block"], true, "{replay}");
            assert_eq!(replay["created"], false, "{replay}");
            assert_eq!(
                replay["refusals"][0]["code"], "PACK_PROVENANCE_MISMATCH",
                "{replay}"
            );
        }
        let entries: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM journal_entries WHERE tenant_id = 'tenant-b' \
                 AND document_id IN ('doc-partial-version', 'doc-partial-hash')",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(entries, 0, "aucune écriture sur triplet partiel");
        // Contrôle historique : triplet entièrement absent =
        // règles figées, proposition 4452 PENDING_HITL.
        let outcome = send("doc-no-provenance", "ext-no-provenance")
            .await?
            .expect("reprise historique proposée");
        assert_eq!(outcome.entry_status, "PENDING_HITL");
        let entry_id = outcome.entry_id.expect("entry");
        let vat_account: String = sqlx::query_scalar(
            "SELECT account_code FROM journal_lines \
             WHERE tenant_id = 'tenant-b' AND entry_id = $1 AND line_no = 2",
        )
        .bind(&entry_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(vat_account, "4452", "règles figées sans provenance");
        Ok(())
    }

    /// Résolveur embarqué de production (courants
    /// ci-2026-v2-1/tg-2026-v2-1/sn-2026-v1-2 + relecture
    /// ci-2026-v1/ci-2026-v2/tg-2026-v2/tg-2026-v1/sn anciens),
    /// sans injection : les parcours v2/BLOCKED
    /// ci-dessous passent par le pack courant réel.
    fn tg_v2_resolver() -> Result<Arc<core_accounting::country_pack::CountryPackResolver>> {
        Ok(Arc::new(
            core_accounting::country_pack::CountryPackResolver::embedded()?.clone(),
        ))
    }

    fn v2_fixture(subtype: &str) -> Value {
        let raw = match subtype {
            "invoice" => include_str!("../../../fixtures/extraction-v2/invoice.json"),
            "bank_statement" => {
                include_str!("../../../fixtures/extraction-v2/bank_statement.json")
            }
            "mobile_money_proof" => {
                include_str!("../../../fixtures/extraction-v2/mobile_money_proof.json")
            }
            _ => unreachable!(),
        };
        serde_json::from_str(raw).unwrap()
    }

    /// #111/#141, parcours d'achat schéma 2 sans injection :
    /// version d'extraction par défaut de production (v2 sans
    /// sélecteur, #140), vrai résolveur embarqué (tg-2026-v2-1
    /// published courant, aucun `with_pack_resolver`), upload ->
    /// extraction v2 persistée -> proposition 611/4453/401
    /// équilibrée, triplet v2-1 réel, aucun blocage FEC (facture
    /// sans FEC), PENDING_HITL zéro POSTED ->
    /// approbation humaine -> POSTED. Le test schéma 1 ci-dessus
    /// est conservé.
    #[tokio::test]
    async fn tg_v2_schema2_purchase_path_embedded_resolver_no_injection() -> Result<()> {
        assert_eq!(
            crate::ingestion::ExtractionVersion::resolve(None, None)
                .map_err(|_| anyhow::anyhow!("default extraction version"))?,
            crate::ingestion::ExtractionVersion::V2,
            "v2 est le défaut sans sélecteur"
        );
        let mut payload = v2_fixture("invoice");
        payload["document"]["issue_date"] = json!("2026-01-05");
        payload["document"]["due_date"] = json!("2026-02-05");
        payload["lines"][0]["description"] = json!("Transport fictif");
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let last_schema = Arc::new(std::sync::Mutex::new(String::new()));
        let last_prompt = Arc::new(std::sync::Mutex::new(String::new()));
        let storage_dir = test_storage_dir();
        let mut ingestion = invoice_ingestion(storage_dir.clone());
        ingestion.gemini = Arc::new(CapturingGemini {
            response: payload.to_string(),
            calls: calls.clone(),
            last_schema: last_schema.clone(),
            last_prompt: last_prompt.clone(),
        });
        ingestion.entry_stage = Arc::new(suggestion_stage_with_catalog(
            "TG",
            r#"{"schema_version":1,"verified":true,"verification_note":"fixture only","accounts":[
                {"code":"611","label":"Transports sur achats","class":6,"normal_balance":"DEBIT","system":"NORMAL","is_postable":true,"source":{"page":"1"}}
                ]}"#,
            "611",
        )?);
        // Défaut de production, aucun résolveur injecté nulle part.
        let ingestion = ingestion.with_extraction_version(
            crate::ingestion::ExtractionVersion::resolve(None, None)
                .map_err(|_| anyhow::anyhow!("default extraction version"))?,
        );
        let (app, pool, tokens) =
            test_app_with_ingestion_and_cors(Some(ingestion), Vec::new(), None).await?;
        let (status, value) = upload(
            app.clone(),
            &tokens.b,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 facture transport fictive v2 sans injection".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "réponse : {value}");
        assert!(last_schema.lock().unwrap().contains("extraction.schema.v2"));
        let document = &value["document"];
        assert_eq!(document["status"], "PENDING_HITL", "document : {document}");
        let proposal = &document["entry_proposal"];
        assert_eq!(proposal["status"], "PROPOSED", "proposition : {proposal}");
        assert_eq!(proposal["lines"][0]["account_code"], "611");
        assert_eq!(proposal["lines"][0]["amount_xof"], "100000");
        assert_eq!(proposal["lines"][1]["account_code"], "4453");
        assert_eq!(proposal["lines"][1]["amount_xof"], "18000");
        assert_eq!(proposal["lines"][2]["account_code"], "401");
        assert_eq!(proposal["lines"][2]["amount_xof"], "118000");
        assert_eq!(proposal["total_debit_xof"], "118000");
        assert_eq!(proposal["total_credit_xof"], "118000");
        let document_id = document["id"].as_str().expect("doc").to_owned();
        let task_id = document["hitl_task_id"].as_str().expect("task").to_owned();
        // Extraction schéma 2 persistée, triplet v2 réel du
        // résolveur embarqué, zéro POSTED avant décision.
        let row: (String, String, String, String, i64, i64) = sqlx::query_as(
            "SELECT e.schema_version, e.pack_id, e.pack_version, e.content_hash, \
                    (SELECT COUNT(*) FROM journal_entries \
                     WHERE tenant_id = 'tenant-b' AND document_id = $1 AND status = 'POSTED'), \
                    (SELECT COUNT(*) FROM journal_entries \
                     WHERE tenant_id = 'tenant-b' AND document_id = $1 AND status = 'PENDING_HITL') \
             FROM extractions e \
             WHERE e.tenant_id = 'tenant-b' AND e.document_id = $1",
        )
        .bind(&document_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(row.0, "2");
        assert_eq!(row.1, "tg-2026-v2-1");
        assert_eq!(row.2, "2.1.0");
        assert_eq!(
            row.3,
            "sha256:8e0b9dd2699f69d35f4555cab312e293006c562031d57263cd28f18e883966c1"
        );
        assert_eq!((row.4, row.5), (0, 1), "zéro POSTED avant décision humaine");
        let (status, detail) =
            fetch_json(app.clone(), &tokens.b, &format!("/hitl/{task_id}")).await;
        assert_eq!(status, StatusCode::OK, "{detail}");
        assert_eq!(detail["extraction_state"]["kind"], "V2");
        assert_eq!(detail["extraction_state"]["approvable"], true);
        assert_eq!(detail["entry"]["status"], "PENDING_HITL");
        // Aucun blocage FEC : la facture fictive sans FEC ne porte
        // aucun motif FEC ni règle non vérifiée (revue 2026-12-24,
        // FEC documentaire seulement).
        assert!(
            detail["reasons"]
                .as_array()
                .is_some_and(|reasons| reasons.iter().all(|reason| {
                    let code = reason["reason_code"].as_str().unwrap_or_default();
                    !code.contains("FEC") && code != "UNVERIFIED_TAX_RULE"
                })),
            "motifs HITL sans blocage FEC : {detail}"
        );
        let (status, approved) = fetch_json_req(
            app.clone(),
            &tokens.b,
            "POST",
            &format!("/hitl/{task_id}/approve"),
            r#"{"note":"Validation humaine schéma 2"}"#,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "réponse : {approved}");
        assert_eq!(approved["status"], "POSTED");
        std::fs::remove_dir_all(storage_dir)?;
        Ok(())
    }

    /// #182, payload réel anonymisé : facture Togo complète
    /// (HT 75 000, TVA 13 500, TTC 88 500 lus et cohérents, taux
    /// de ligne imprimé) mais `lines[0].vat_amount` et
    /// `totals.penalties_xof` absents — champs facultatifs, flags
    /// MISSING_VALUE conservés au normalisé. Vrai parcours upload
    /// v2 par défaut, résolveur embarqué : proposition OPEN
    /// 334/4452/401 équilibrée, zéro POSTED avant approbation
    /// humaine, puis POSTED. Avant le correctif : BLOCKED
    /// « Qualité d'extraction insuffisante (MISSING_VALUE,
    /// MISSING_VALUE) ».
    #[tokio::test]
    async fn tg_v2_optional_vat_amount_and_penalties_do_not_block() -> Result<()> {
        let mut payload = v2_fixture("invoice");
        payload["document"]["issue_date"] = json!("2026-01-05");
        payload["document"]["due_date"] = json!("2026-02-05");
        payload["lines"][0]["description"] = json!("Fournitures de bureau fictives");
        payload["lines"][0]["quantity_text"] = json!("1");
        payload["lines"][0]["quantity_milliunits"] = json!(1000);
        payload["lines"][0]["unit_price_xof"] = json!(75000);
        payload["lines"][0]["amount_ht"] = json!(75000);
        payload["lines"][0]["vat_rate_printed_bp"] = json!(1800);
        payload["lines"][0]["vat_amount"] = Value::Null;
        payload["lines"][0]["amount_ttc"] = json!(88500);
        payload["totals"] = json!({
            "total_ht": 75000, "total_vat": 13500, "total_ttc": 88500,
            "penalties_xof": null
        });
        payload["penalties"] = json!([]);
        payload["certification"]["amounts"] = json!({
            "total_ht": 75000, "total_vat": 13500, "total_ttc": 88500
        });
        let confidence = payload["quality"]["field_confidence"]
            .as_array_mut()
            .expect("field_confidence");
        for (path, status, bp) in [
            ("totals.total_ht", "READ", 9900),
            ("totals.total_vat", "READ", 9900),
            ("lines[0].vat_amount", "ABSENT", 0),
            ("totals.penalties_xof", "ABSENT", 0),
        ] {
            confidence.push(json!({
                "field_path": path, "confidence_bp": bp, "status": status
            }));
        }
        let storage_dir = test_storage_dir();
        let mut ingestion = invoice_ingestion(storage_dir.clone());
        ingestion.gemini = Arc::new(MockGemini {
            response: payload.to_string(),
        });
        ingestion.entry_stage = Arc::new(suggestion_stage_with_catalog(
            "TG",
            r#"{"schema_version":1,"verified":true,"verification_note":"fixture only","accounts":[
                {"code":"334","label":"Fournitures de bureau","class":3,"normal_balance":"DEBIT","system":"NORMAL","is_postable":true,"source":{"page":"1"}}
                ]}"#,
            "334",
        )?);
        let ingestion = ingestion.with_extraction_version(
            crate::ingestion::ExtractionVersion::resolve(None, None)
                .map_err(|_| anyhow::anyhow!("default extraction version"))?,
        );
        let (app, pool, tokens) =
            test_app_with_ingestion_and_cors(Some(ingestion), Vec::new(), None).await?;
        let (status, value) = upload(
            app.clone(),
            &tokens.b,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 facture fictive 182 champs facultatifs".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "réponse : {value}");
        let document = &value["document"];
        assert_eq!(document["status"], "PENDING_HITL", "document : {document}");
        let proposal = &document["entry_proposal"];
        assert_eq!(proposal["status"], "PROPOSED", "proposition : {proposal}");
        assert_eq!(proposal["lines"][0]["account_code"], "334");
        assert_eq!(proposal["lines"][0]["amount_xof"], "75000");
        assert_eq!(proposal["lines"][1]["account_code"], "4452");
        assert_eq!(proposal["lines"][1]["amount_xof"], "13500");
        assert_eq!(proposal["lines"][2]["account_code"], "401");
        assert_eq!(proposal["lines"][2]["amount_xof"], "88500");
        assert_eq!(proposal["total_debit_xof"], "88500");
        assert_eq!(proposal["total_credit_xof"], "88500");
        let document_id = document["id"].as_str().expect("doc").to_owned();
        let task_id = document["hitl_task_id"].as_str().expect("task").to_owned();
        // Flags facultatifs tracés au normalisé, pas effacés ;
        // zéro POSTED, une écriture en attente avant décision.
        let row: (String, i64, i64) = sqlx::query_as(
            "SELECT n.normalized_json, \
                    (SELECT COUNT(*) FROM journal_entries \
                     WHERE tenant_id = 'tenant-b' AND document_id = $1 AND status = 'POSTED'), \
                    (SELECT COUNT(*) FROM journal_entries \
                     WHERE tenant_id = 'tenant-b' AND document_id = $1 AND status = 'PENDING_HITL') \
             FROM extractions e \
             JOIN extraction_normalized_v2 n \
               ON n.tenant_id = e.tenant_id AND n.extraction_id = e.id \
             WHERE e.tenant_id = 'tenant-b' AND e.document_id = $1",
        )
        .bind(&document_id)
        .fetch_one(&pool)
        .await?;
        let normalized: Value = serde_json::from_str(&row.0)?;
        for path in ["lines[0].vat_amount", "totals.penalties_xof"] {
            assert!(
                normalized["validation"]["flags"]
                    .as_array()
                    .is_some_and(|flags| flags.iter().any(|flag| {
                        flag["code"] == "MISSING_VALUE" && flag["field_path"] == path
                    })),
                "flag {path} conservé : {normalized}"
            );
        }
        assert_eq!(normalized["validation"]["totals_check"], "CONSISTENT");
        assert_eq!((row.1, row.2), (0, 1), "zéro POSTED avant décision humaine");
        let (status, detail) =
            fetch_json(app.clone(), &tokens.b, &format!("/hitl/{task_id}")).await;
        assert_eq!(status, StatusCode::OK, "{detail}");
        assert_eq!(detail["task"]["status"], "OPEN", "{detail}");
        assert_eq!(detail["extraction_state"]["approvable"], true);
        let (status, approved) = fetch_json_req(
            app.clone(),
            &tokens.b,
            "POST",
            &format!("/hitl/{task_id}/approve"),
            r#"{"note":"Validation humaine 182"}"#,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "réponse : {approved}");
        assert_eq!(approved["status"], "POSTED");
        std::fs::remove_dir_all(storage_dir)?;
        Ok(())
    }

    /// #145, ré-revue : dossier v2 préexistant au champ AIRSI —
    /// brut historique sans la clé et normalisé persisté sans la
    /// clé (format réellement antérieur, pas un snapshot régénéré
    /// avec `null`). L'équivalence absent/null ne vaut que pour
    /// ce seul champ et ce brut sans valeur : GET HITL approuvable
    /// et approbation humaine POSTED, sans réécrire le JSON
    /// persisté. Discriminants : divergence sur un autre champ,
    /// valeur AIRSI lue non nulle face à une clé normalisée
    /// absente, et brut explicite `null` face à une clé absente
    /// restent INVALID (égalité stricte partout ailleurs).
    #[tokio::test]
    async fn preexisting_v2_dossier_without_airsi_key_stays_approvable() -> Result<()> {
        let mut payload = v2_fixture("invoice");
        payload["document"]["issue_date"] = json!("2026-01-05");
        payload["document"]["due_date"] = json!("2026-02-05");
        payload["lines"][0]["description"] = json!("Transport fictif");
        assert!(
            payload["lines"][0].get("airsi_rate_printed_bp").is_none(),
            "brut historique sans clé AIRSI : {payload}"
        );
        let storage_dir = test_storage_dir();
        let mut ingestion = invoice_ingestion(storage_dir.clone());
        ingestion.gemini = Arc::new(MockGemini {
            response: payload.to_string(),
        });
        ingestion.entry_stage = Arc::new(suggestion_stage_with_catalog(
            "TG",
            r#"{"schema_version":1,"verified":true,"verification_note":"fixture only","accounts":[
                {"code":"611","label":"Transports sur achats","class":6,"normal_balance":"DEBIT","system":"NORMAL","is_postable":true,"source":{"page":"1"}}
                ]}"#,
            "611",
        )?);
        let ingestion = ingestion.with_extraction_version(crate::ingestion::ExtractionVersion::V2);
        let (app, pool, tokens) =
            test_app_with_ingestion_and_cors(Some(ingestion), Vec::new(), None).await?;
        let (status, value) = upload(
            app.clone(),
            &tokens.b,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 facture fictive v2 preexistante sans AIRSI".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "réponse : {value}");
        let document = &value["document"];
        assert_eq!(document["status"], "PENDING_HITL", "document : {document}");
        let document_id = document["id"].as_str().expect("doc").to_owned();
        let task_id = document["hitl_task_id"].as_str().expect("task").to_owned();

        // Format préexistant : le normalisé persisté avant l'ajout
        // du champ ne portait pas la clé. On retire la clé `null`
        // que le normaliseur actuel sérialise pour reproduire
        // exactement ce format ; ensuite plus aucune réécriture.
        let row: (
            String,
            String,
            String,
            String,
            String,
            String,
            String,
            String,
            String,
        ) = sqlx::query_as(
            "SELECT e.id, e.payload_json, e.pack_id, e.pack_version, e.content_hash, \
                    n.normalized_json, n.fragment_pack_id, n.fragment_pack_version, \
                    n.fragment_content_hash \
             FROM extractions e \
             JOIN extraction_normalized_v2 n \
               ON n.tenant_id = e.tenant_id AND n.extraction_id = e.id \
             WHERE e.tenant_id = 'tenant-b' AND e.document_id = $1",
        )
        .bind(&document_id)
        .fetch_one(&pool)
        .await?;
        let (extraction_id, raw_json, pack_id, pack_version, content_hash) =
            (row.0, row.1, row.2, row.3, row.4);
        let (fragment_pack_id, fragment_pack_version, fragment_content_hash) =
            (row.6, row.7, row.8);
        let raw: Value = serde_json::from_str(&raw_json)?;
        assert!(raw["lines"][0].get("airsi_rate_printed_bp").is_none());
        let mut old_normalized: Value = serde_json::from_str(&row.5)?;
        for line in old_normalized["extraction"]["lines"]
            .as_array_mut()
            .expect("lines")
        {
            line.as_object_mut()
                .expect("line")
                .remove("airsi_rate_printed_bp");
        }
        assert!(
            old_normalized["extraction"]["lines"][0]
                .get("airsi_rate_printed_bp")
                .is_none(),
            "normalisé préexistant sans clé : {old_normalized}"
        );
        let old_normalized_json = old_normalized.to_string();
        sqlx::query(
            "UPDATE extraction_normalized_v2 SET normalized_json = $1 \
             WHERE tenant_id = 'tenant-b' AND extraction_id = $2",
        )
        .bind(&old_normalized_json)
        .bind(&extraction_id)
        .execute(&pool)
        .await?;

        // Discriminants sur le validateur unique, mêmes pièces.
        let validate = |raw_json: &str, normalized_json: &str| {
            crate::ingestion::validate_persisted_extraction(
                &crate::ingestion::PersistedExtractionParts {
                    extraction_id: Some(&extraction_id),
                    schema_version: Some("2"),
                    payload_json: Some(raw_json),
                    pack_id: Some(&pack_id),
                    pack_version: Some(&pack_version),
                    content_hash: Some(&content_hash),
                    normalized_json: Some(normalized_json),
                    record_schema_version: Some("2"),
                    fragment_pack_id: Some(&fragment_pack_id),
                    fragment_pack_version: Some(&fragment_pack_version),
                    fragment_content_hash: Some(&fragment_content_hash),
                    tenant_country_code: Some("TG"),
                    entry_tax_context_json: None,
                },
                None,
            )
        };
        let state = validate(&raw_json, &old_normalized_json);
        assert_eq!(state.kind, "V2");
        assert!(
            state.approvable,
            "préexistant approuvable : {:?}",
            state.error
        );
        // Autre champ divergent : égalité stricte, toujours INVALID.
        let mut diverged = old_normalized.clone();
        diverged["extraction"]["lines"][0]["amount_ht"] = json!(100_001);
        let state = validate(&raw_json, &diverged.to_string());
        assert!(!state.approvable, "divergence autre champ refusée");
        // Valeur AIRSI lue non nulle, clé normalisée absente :
        // jamais équivalente à absent.
        let mut raw_with_airsi = raw.clone();
        raw_with_airsi["lines"][0]["airsi_rate_printed_bp"] = json!(200);
        let state = validate(&raw_with_airsi.to_string(), &old_normalized_json);
        assert!(!state.approvable, "valeur AIRSI lue vs clé absente refusée");
        // Brut explicite `null` (format actuel) face à une clé
        // normalisée absente : pas le format historique, refusé.
        let mut raw_null_airsi = raw.clone();
        raw_null_airsi["lines"][0]["airsi_rate_printed_bp"] = Value::Null;
        let state = validate(&raw_null_airsi.to_string(), &old_normalized_json);
        assert!(
            !state.approvable,
            "brut null explicite vs clé absente refusé"
        );

        // Vrai parcours : détail HITL approuvable, zéro POSTED,
        // approbation humaine, JSON persisté inchangé.
        let (status, detail) =
            fetch_json(app.clone(), &tokens.b, &format!("/hitl/{task_id}")).await;
        assert_eq!(status, StatusCode::OK, "{detail}");
        assert_eq!(detail["extraction_state"]["kind"], "V2", "{detail}");
        assert_eq!(
            detail["extraction_state"]["approvable"], true,
            "détail préexistant : {detail}"
        );
        assert_eq!(detail["entry"]["status"], "PENDING_HITL");
        let (status, approved) = fetch_json_req(
            app.clone(),
            &tokens.b,
            "POST",
            &format!("/hitl/{task_id}/approve"),
            r#"{"note":"Validation humaine dossier préexistant"}"#,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "réponse : {approved}");
        assert_eq!(approved["status"], "POSTED");
        let persisted: (String, String) = sqlx::query_as(
            "SELECT e.payload_json, n.normalized_json FROM extractions e \
             JOIN extraction_normalized_v2 n \
               ON n.tenant_id = e.tenant_id AND n.extraction_id = e.id \
             WHERE e.tenant_id = 'tenant-b' AND e.id = $1",
        )
        .bind(&extraction_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(persisted.0, raw_json, "brut jamais réécrit");
        assert_eq!(
            persisted.1, old_normalized_json,
            "normalisé préexistant jamais réécrit"
        );
        std::fs::remove_dir_all(storage_dir)?;
        Ok(())
    }

    /// #111/#147 rejoué sur le vrai pack courant : dossier CI
    /// fictif par le vrai chemin upload -> extraction ->
    /// suggestion -> proposition -> PENDING_HITL, résolveur
    /// embarqué sans injection (ci-2026-v2-1 reviewed courant).
    /// Taux AIRSI réduit imprimé 2 % reconnu
    /// pour information (quatrième écrit Diago : pas de retenue
    /// côté acheteur) : proposition classique 604/4452 au débit,
    /// 401 au TTC intégral, zéro 4478, total_airsi_xof "0", note
    /// non bloquante lisible dans le détail HITL via l'API, zéro
    /// POSTED à confiance maximale, POSTED seulement après
    /// approbation humaine. Reconnaissance 1,5 % et 0,2 % aussi.
    /// Même taux 1,5 % sous l'ancien pack ci-2026-v1 épinglé
    /// dans son résolveur isolé : refus motivé
    /// AIRSI_NOT_VALIDATED, dossier BLOCKED, aucune écriture —
    /// la reconnaissance ne fuit pas hors du triplet 2.1.0.
    #[tokio::test]
    async fn ci_airsi_reduced_real_dossier_path_current_pack_2_1_0_no_injection() -> Result<()> {
        use core_accounting::country_pack::{
            CountryPackManifest, CountryPackResolver, ResolvedCountryPack,
        };
        // Vrai courant embarqué, triplet exact, aucune injection
        // dans les parcours 200/150/20 bp ni les refus ci-dessous.
        let current = CountryPackResolver::embedded()?
            .explicit_pack(CountryCode::Ci)?
            .provenance();
        assert_eq!(current.pack_id, "ci-2026-v2-1");
        assert_eq!(current.pack_version, "2.1.0");
        assert_eq!(
            current.content_hash,
            "sha256:c6d45c77fa20df03ef88f9ae8aa7a37484bc2d5dd71e3c3143dd98d761d2ef71"
        );
        // Ancien pack v1 réel, résolveur isolé pour le seul refus
        // 1,5 % hors reconnaissance.
        const V1_MANIFEST: &str =
            include_str!("../../../country-packs/ci/ci-2026-v1/manifest.yaml");
        const V1_TAX_RULES: &str =
            include_str!("../../../country-packs/ci/ci-2026-v1/tax_rules.yaml");
        let v1_manifest = CountryPackManifest::from_yaml_with_file_contents(
            V1_MANIFEST,
            [
                (
                    "country-packs/ci/ci-2026-v1/tax_rules.yaml",
                    V1_TAX_RULES.as_bytes(),
                ),
                (
                    "country-packs/ci/ci-2026-v1/hitl_policies.yaml",
                    include_bytes!("../../../country-packs/ci/ci-2026-v1/hitl_policies.yaml")
                        as &[u8],
                ),
                (
                    "country-packs/ci/ci-2026-v1/journal_codes.yaml",
                    include_bytes!("../../../country-packs/ci/ci-2026-v1/journal_codes.yaml"),
                ),
            ],
        )?;
        let v1_pack = ResolvedCountryPack::new(v1_manifest, TaxRuleBook::from_yaml(V1_TAX_RULES)?)?;
        assert_eq!(v1_pack.provenance().pack_id, "ci-2026-v1");
        assert_eq!(v1_pack.provenance().pack_version, "1.0.0");
        let v1_resolver = Arc::new(
            CountryPackResolver::from_packs(vec![v1_pack])?
                .with_explicit_assignment(CountryCode::Ci, "ci-2026-v1")?,
        );

        let extraction = |rate: &str, number: &str| {
            format!(
                r#"{{"schema_version":"1","document_type":"PURCHASE_INVOICE","currency":"XOF",
                  "supplier":{{"name":"Fournisseur fictif CI","tax_id":null,"tax_id_kind":"ABSENT","confidence_bp":10000}},
                  "document":{{"number":"{number}","issue_date":"2026-06-15","confidence_bp":10000}},
                  "lines":[{{"line_ref":"L1","description":"Marchandises fictives","amount_ht":100000,"vat_rate_printed_pct":18,
                    "vat_amount":18000,"airsi_rate_printed_pct":{rate},"amount_ttc":118000,"confidence_bp":10000}}],
                  "totals":{{"total_ht":100000,"total_vat":18000,"total_ttc":118000,"arithmetic_consistent":true}},
                  "e_invoice":{{"kind":"NONE","qr_code_present":false,"evidence":""}},
                  "tg_tax_attestation":{{"status":"NOT_APPLICABLE"}},
                  "mobile_money":{{"is_mobile_money":false}},
                  "quality":{{"overall_confidence_bp":10000,"flags":[]}}}}"#
            )
        };
        let catalog = r#"{"schema_version":1,"verified":true,"verification_note":"fixture only","accounts":[
            {"code":"604","label":"Achats fictifs","class":6,"normal_balance":"DEBIT","system":"NORMAL","is_postable":true,"source":{"page":"1"}}
            ]}"#;

        // --- Pack courant 2.1.0 sans injection, taux imprimé 2 % ---
        let storage_dir = test_storage_dir();
        let mut ingestion = invoice_ingestion(storage_dir.clone());
        ingestion.gemini = Arc::new(MockGemini {
            response: extraction("2", "F-CI-AIRSI-2"),
        });
        ingestion.entry_stage = Arc::new(suggestion_stage_with_choice(
            "CI",
            catalog,
            "604",
            Some("604"),
            10_000,
        )?);
        let (app, pool, tokens) =
            test_app_with_ingestion_and_cors(Some(ingestion), Vec::new(), None).await?;
        let (status, value) = upload(
            app.clone(),
            &tokens.a,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 facture fictive CI AIRSI".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "réponse : {value}");
        let document = &value["document"];
        assert_eq!(document["status"], "PENDING_HITL", "document : {document}");
        let proposal = &document["entry_proposal"];
        assert_eq!(proposal["status"], "PROPOSED", "proposition : {proposal}");
        let lines = proposal["lines"].as_array().expect("lines");
        assert_eq!(lines.len(), 3, "proposition : {proposal}");
        assert_eq!(lines[0]["account_code"], "604");
        assert_eq!(lines[0]["amount_xof"], "100000");
        assert_eq!(lines[1]["account_code"], "4452");
        assert_eq!(lines[1]["amount_xof"], "18000");
        assert_eq!(lines[2]["account_code"], "401");
        assert_eq!(lines[2]["side"], "CREDIT");
        assert_eq!(lines[2]["amount_xof"], "118000");
        assert!(
            lines.iter().all(|line| line["account_code"] != "4478"),
            "zéro 4478 : {proposal}"
        );
        assert_eq!(proposal["total_airsi_xof"], "0");
        assert_eq!(proposal["total_debit_xof"], "118000");
        assert_eq!(proposal["total_credit_xof"], "118000");
        assert_eq!(
            proposal["hitl_warnings"],
            json!([ "taux réduit AIRSI visible : pas de retenue côté acheteur (validation expert 24/12), la retenue AIRSI ventes est du côté du vendeur formel" ]),
            "note proposition exacte : {proposal}"
        );
        let document_id = document["id"].as_str().expect("doc").to_owned();
        let task_id = document["hitl_task_id"].as_str().expect("task").to_owned();
        let counts: (i64, i64, i64) = sqlx::query_as(
            "SELECT (SELECT COUNT(*) FROM journal_entries WHERE tenant_id='tenant-a' AND document_id=$1 AND status='POSTED'), \
                    (SELECT COUNT(*) FROM journal_entries WHERE tenant_id='tenant-a' AND document_id=$1 AND status='PENDING_HITL'), \
                    (SELECT COUNT(*) FROM hitl_tasks WHERE tenant_id='tenant-a' AND document_id=$1)",
        )
        .bind(&document_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(counts, (0, 1, 1), "zéro POSTED à confiance maximale");
        // Triplet exact 2.1.0 : extraction, proposition et
        // contexte fiscal du nouveau dossier, sans injection.
        let extraction_triplet: (String, String, String) = sqlx::query_as(
            "SELECT pack_id, pack_version, content_hash FROM extractions \
             WHERE tenant_id='tenant-a' AND document_id=$1",
        )
        .bind(&document_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(
            extraction_triplet,
            (
                current.pack_id.clone(),
                current.pack_version.clone(),
                current.content_hash.clone()
            )
        );
        let proposal_triplet: (String, String, String, String) = sqlx::query_as(
            "SELECT p.pack_id, p.pack_version, p.content_hash, e.tax_context_json \
             FROM proposal_hitl_entries p \
             JOIN journal_entries e ON e.id = p.entry_id \
             WHERE p.tenant_id='tenant-a' AND e.document_id=$1",
        )
        .bind(&document_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(
            (
                proposal_triplet.0.as_str(),
                proposal_triplet.1.as_str(),
                proposal_triplet.2.as_str()
            ),
            (
                current.pack_id.as_str(),
                current.pack_version.as_str(),
                current.content_hash.as_str()
            )
        );
        let tax_context: Value = serde_json::from_str(&proposal_triplet.3)?;
        assert_eq!(tax_context["pack_id"], current.pack_id);
        assert_eq!(tax_context["pack_version"], current.pack_version);
        assert_eq!(tax_context["content_hash"], current.content_hash);
        // Détail HITL via l'API : tâche, avertissement, lignes persistées.
        let (status, detail) =
            fetch_json(app.clone(), &tokens.a, &format!("/hitl/{task_id}")).await;
        assert_eq!(status, StatusCode::OK, "{detail}");
        assert_eq!(detail["entry"]["status"], "PENDING_HITL");
        assert!(
            detail["reasons"]
                .as_array()
                .is_some_and(|reasons| reasons.iter().any(|reason| {
                    reason["reason_code"] == "UNVERIFIED_TAX_RULE"
                        && reason["severity"] == "WARNING"
                        && reason["policy_id"] == "CI_AIRSI_REDUCED_2"
                        && reason["detail"] == "taux réduit AIRSI visible : pas de retenue côté acheteur (validation expert 24/12), la retenue AIRSI ventes est du côté du vendeur formel"
                })),
            "note tâche : {detail}"
        );
        let persisted: Vec<(String, i64, i64)> = sqlx::query_as(
            "SELECT account_code, debit, credit FROM journal_lines \
             WHERE tenant_id='tenant-a' AND entry_id=$1 ORDER BY line_no",
        )
        .bind(detail["task"]["entry_id"].as_str().expect("entry"))
        .fetch_all(&pool)
        .await?;
        assert_eq!(
            persisted,
            [
                ("604".to_owned(), 100_000, 0),
                ("4452".to_owned(), 18_000, 0),
                ("401".to_owned(), 0, 118_000),
            ]
        );
        // Approbation humaine seulement : POSTED équilibré.
        let (status, approved) = fetch_json_req(
            app.clone(),
            &tokens.a,
            "POST",
            &format!("/hitl/{task_id}/approve"),
            r#"{"note":"Validation humaine AIRSI"}"#,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "réponse : {approved}");
        assert_eq!(approved["status"], "POSTED");
        std::fs::remove_dir_all(storage_dir)?;

        // --- Reconnaissance 1,5 % et 0,2 % sous pack courant 2.1.0 ---
        for (rate, number, rule_id) in [
            ("1.5", "F-CI-AIRSI-15", "CI_AIRSI_REDUCED_1_5"),
            ("0.2", "F-CI-AIRSI-02", "CI_AIRSI_REDUCED_0_2"),
        ] {
            let storage_dir = test_storage_dir();
            let mut ingestion = invoice_ingestion(storage_dir.clone());
            ingestion.gemini = Arc::new(MockGemini {
                response: extraction(rate, number),
            });
            ingestion.entry_stage = Arc::new(suggestion_stage_with_choice(
                "CI",
                catalog,
                "604",
                Some("604"),
                10_000,
            )?);
            let (app, _pool, tokens) =
                test_app_with_ingestion_and_cors(Some(ingestion), Vec::new(), None).await?;
            let (status, value) = upload(
                app,
                &tokens.a,
                "/documents",
                "application/pdf",
                format!("%PDF-1.4 facture fictive CI AIRSI {rate}").into_bytes(),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "réponse : {value}");
            let document = &value["document"];
            assert_eq!(document["status"], "PENDING_HITL", "document : {document}");
            let proposal = &document["entry_proposal"];
            assert_eq!(proposal["total_airsi_xof"], "0", "proposition : {proposal}");
            assert!(
                proposal["lines"].as_array().is_some_and(|lines| {
                    lines.len() == 3
                        && lines.iter().all(|line| line["account_code"] != "4478")
                        && lines.iter().any(|line| {
                            line["account_code"] == "401" && line["amount_xof"] == "118000"
                        })
                }),
                "401 TTC intégral, zéro 4478 : {proposal}"
            );
            assert_eq!(
                proposal["hitl_warnings"],
                json!([ "taux réduit AIRSI visible : pas de retenue côté acheteur (validation expert 24/12), la retenue AIRSI ventes est du côté du vendeur formel" ]),
                "note exacte {rule_id} : {proposal}"
            );
            std::fs::remove_dir_all(storage_dir)?;
        }

        // --- Taux présent hors liste / non convertible (v1) : refus ---
        // 0 % lu, 2,5 % hors liste et 2,505 % non convertible en bp
        // entier : BLOCKED AIRSI_NOT_VALIDATED, aucune écriture ; seul
        // l'absent passe sans note.
        for (rate, number) in [
            ("0", "F-CI-AIRSI-0"),
            ("2.5", "F-CI-AIRSI-25"),
            ("2.505", "F-CI-AIRSI-2505"),
        ] {
            let storage_dir = test_storage_dir();
            let mut ingestion = invoice_ingestion(storage_dir.clone());
            ingestion.gemini = Arc::new(MockGemini {
                response: extraction(rate, number),
            });
            ingestion.entry_stage = Arc::new(suggestion_stage_with_choice(
                "CI",
                catalog,
                "604",
                Some("604"),
                10_000,
            )?);
            let (app, pool, tokens) =
                test_app_with_ingestion_and_cors(Some(ingestion), Vec::new(), None).await?;
            let (status, value) = upload(
                app,
                &tokens.a,
                "/documents",
                "application/pdf",
                format!("%PDF-1.4 facture fictive CI AIRSI {rate}").into_bytes(),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "réponse : {value}");
            let document = &value["document"];
            assert_eq!(document["status"], "BLOCKED", "taux {rate} : {document}");
            assert!(
                document["entry_proposal"]["refusals"]
                    .as_array()
                    .is_some_and(|refusals| refusals
                        .iter()
                        .any(|refusal| refusal["code"] == "AIRSI_NOT_VALIDATED")),
                "refus taux {rate} : {document}"
            );
            let entries: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM journal_entries WHERE tenant_id='tenant-a' AND document_id=$1",
            )
            .bind(document["id"].as_str().expect("doc"))
            .fetch_one(&pool)
            .await?;
            assert_eq!(entries, 0, "aucune écriture taux {rate}");
            std::fs::remove_dir_all(storage_dir)?;
        }

        // --- Même dossier 1,5 % sous ancien CI v1 isolé : refus motivé ---
        let storage_dir = test_storage_dir();
        let mut ingestion = invoice_ingestion(storage_dir.clone());
        ingestion.gemini = Arc::new(MockGemini {
            response: extraction("1.5", "F-CI-AIRSI-15-V1"),
        });
        ingestion.entry_stage = Arc::new(
            suggestion_stage_with_choice("CI", catalog, "604", Some("604"), 10_000)?
                .with_pack_resolver(v1_resolver.clone()),
        );
        let ingestion = ingestion.with_pack_resolver(v1_resolver.clone());
        let (app, pool, tokens) = test_app_with_ingestion_and_cors(
            Some(ingestion),
            Vec::new(),
            Some((*v1_resolver).clone()),
        )
        .await?;
        let (status, value) = upload(
            app.clone(),
            &tokens.a,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 facture fictive CI AIRSI v1".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "réponse : {value}");
        let document = &value["document"];
        assert_eq!(document["status"], "BLOCKED", "document : {document}");
        assert_eq!(document["entry_proposal"]["status"], "REFUSED");
        assert!(
            document["entry_proposal"]["refusals"]
                .as_array()
                .is_some_and(|refusals| refusals.iter().any(|refusal| {
                    refusal["code"] == "AIRSI_NOT_VALIDATED"
                        && refusal["message"]
                            .as_str()
                            .is_some_and(|message| message.contains("CI_AIRSI_REDUCED_1_5"))
                })),
            "refus motivé : {document}"
        );
        let entries: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM journal_entries WHERE tenant_id='tenant-a' AND document_id=$1",
        )
        .bind(document["id"].as_str().expect("doc"))
        .fetch_one(&pool)
        .await?;
        assert_eq!(entries, 0, "aucune écriture sur refus");
        std::fs::remove_dir_all(storage_dir)?;
        Ok(())
    }

    /// #111, re-revue #145 : vrai flux extraction v2 (défaut) du
    /// taux AIRSI réduit. Donnée normalisée `airsi_rate_printed_bp`
    /// portée jusqu'au moteur : pack CI 2.1.0 courant embarqué
    /// sans injection = proposition
    /// classique persistée équilibrée, 401 au TTC intégral, zéro
    /// 4478, total_airsi_xof "0", note non bloquante pas de
    /// retenue côté acheteur, zéro POSTED ; présent illisible
    /// (null + UNREADABLE) = refus motivé, absent (null +
    /// ABSENT) = proposition sans note ; valeur
    /// extraite hors CI 2.1.0 (Togo courant, ancien CI v1
    /// épinglé en résolveur isolé) =
    /// refus motivé AIRSI_NOT_VALIDATED, jamais silencieux.
    #[tokio::test]
    async fn ci_airsi_reduced_v2_normalized_real_flow() -> Result<()> {
        use core_accounting::country_pack::{
            CountryPackManifest, CountryPackResolver, ResolvedCountryPack,
        };
        // Courant embarqué 2.1.0 sans injection pour les parcours
        // CI ci-dessous ; ancien v1 réel épinglé en isolé pour le
        // seul refus hors reconnaissance.
        let current = CountryPackResolver::embedded()?
            .explicit_pack(CountryCode::Ci)?
            .provenance();
        assert_eq!(current.pack_id, "ci-2026-v2-1");
        assert_eq!(current.pack_version, "2.1.0");
        const V1_MANIFEST: &str =
            include_str!("../../../country-packs/ci/ci-2026-v1/manifest.yaml");
        const V1_TAX_RULES: &str =
            include_str!("../../../country-packs/ci/ci-2026-v1/tax_rules.yaml");
        let v1_manifest = CountryPackManifest::from_yaml_with_file_contents(
            V1_MANIFEST,
            [
                (
                    "country-packs/ci/ci-2026-v1/tax_rules.yaml",
                    V1_TAX_RULES.as_bytes(),
                ),
                (
                    "country-packs/ci/ci-2026-v1/hitl_policies.yaml",
                    include_bytes!("../../../country-packs/ci/ci-2026-v1/hitl_policies.yaml")
                        as &[u8],
                ),
                (
                    "country-packs/ci/ci-2026-v1/journal_codes.yaml",
                    include_bytes!("../../../country-packs/ci/ci-2026-v1/journal_codes.yaml"),
                ),
            ],
        )?;
        let v1_pack = ResolvedCountryPack::new(v1_manifest, TaxRuleBook::from_yaml(V1_TAX_RULES)?)?;
        let v1_resolver = Arc::new(
            CountryPackResolver::from_packs(vec![v1_pack])?
                .with_explicit_assignment(CountryCode::Ci, "ci-2026-v1")?,
        );
        let catalog = r#"{"schema_version":1,"verified":true,"verification_note":"fixture only","accounts":[
            {"code":"604","label":"Achats fictifs","class":6,"normal_balance":"DEBIT","system":"NORMAL","is_postable":true,"source":{"page":"1"}}
            ]}"#;

        // Payload v2 fictif ; `airsi` = (valeur bp ou null, statut).
        let payload = |country: &str, number: &str, airsi: Value, status: &str| {
            let mut payload = v2_fixture("invoice");
            payload["country_code_detected"] = json!(country);
            payload["document"]["number"] = json!(number);
            payload["document"]["issue_date"] = json!("2026-06-15");
            payload["document"]["due_date"] = json!("2026-07-15");
            payload["lines"][0]["description"] = json!("Marchandises fictives");
            payload["lines"][0]["airsi_rate_printed_bp"] = airsi;
            payload["quality"]["overall_confidence_bp"] = json!(10000);
            payload["quality"]["field_confidence"]
                .as_array_mut()
                .unwrap()
                .push(json!({
                    "field_path": "lines[0].airsi_rate_printed_bp",
                    "confidence_bp": 10000,
                    "status": status,
                }));
            payload
        };

        async fn upload_v2(
            payload: Value,
            country: &'static str,
            catalog: &'static str,
            resolver: Option<Arc<core_accounting::country_pack::CountryPackResolver>>,
            tenant_b: bool,
            marker: &'static str,
        ) -> Result<(Value, Router, AnyPool, TestTokens, PathBuf)> {
            let storage_dir = test_storage_dir();
            let mut ingestion = invoice_ingestion(storage_dir.clone());
            ingestion.gemini = Arc::new(MockGemini {
                response: payload.to_string(),
            });
            let stage = suggestion_stage_with_choice(country, catalog, "604", Some("604"), 10_000)?;
            ingestion.entry_stage = Arc::new(match &resolver {
                Some(resolver) => stage.with_pack_resolver(resolver.clone()),
                None => stage,
            });
            let ingestion = match &resolver {
                Some(resolver) => ingestion.with_pack_resolver(resolver.clone()),
                None => ingestion,
            }
            .with_extraction_version(crate::ingestion::ExtractionVersion::V2);
            let app_resolver = resolver.as_ref().map(|resolver| (**resolver).clone());
            let (app, pool, tokens) =
                test_app_with_ingestion_and_cors(Some(ingestion), Vec::new(), app_resolver).await?;
            let token = if tenant_b { &tokens.b } else { &tokens.a };
            let (status, value) = upload(
                app.clone(),
                token,
                "/documents",
                "application/pdf",
                format!("%PDF-1.4 {marker}").into_bytes(),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "réponse : {value}");
            Ok((value, app, pool, tokens, storage_dir))
        }

        // --- CI 2.1.0 courant sans injection, taux v2 lu 200 bp ---
        let (value, app, pool, tokens, storage_dir) = upload_v2(
            payload("CI", "F-CI-AIRSI-V2-2", json!(200), "READ"),
            "CI",
            catalog,
            None,
            false,
            "facture fictive CI AIRSI v2",
        )
        .await?;
        let document = &value["document"];
        assert_eq!(document["status"], "PENDING_HITL", "document : {document}");
        let proposal = &document["entry_proposal"];
        assert_eq!(proposal["status"], "PROPOSED", "proposition : {proposal}");
        assert_eq!(proposal["total_airsi_xof"], "0");
        assert!(
            proposal["lines"].as_array().is_some_and(|lines| {
                lines.iter().all(|line| line["account_code"] != "4478")
                    && lines
                        .iter()
                        .any(|line| line["account_code"] == "401" && line["amount_xof"] == "118000")
            }),
            "401 TTC intégral, zéro 4478 : {proposal}"
        );
        assert_eq!(
            proposal["hitl_warnings"],
            json!([ "taux réduit AIRSI visible : pas de retenue côté acheteur (validation expert 24/12), la retenue AIRSI ventes est du côté du vendeur formel" ]),
            "note exacte : {proposal}"
        );
        // Normalisé persisté : la donnée v2 est là, triplet 2.1.0.
        let normalized: String = sqlx::query_scalar(
            "SELECT normalized_json FROM extraction_normalized_v2 WHERE tenant_id='tenant-a'",
        )
        .fetch_one(&pool)
        .await?;
        let normalized: Value = serde_json::from_str(&normalized)?;
        assert_eq!(
            normalized["extraction"]["lines"][0]["airsi_rate_printed_bp"], 200,
            "normalisé : {normalized}"
        );
        assert_eq!(normalized["pack_provenance"]["pack_id"], current.pack_id);
        assert_eq!(
            normalized["pack_provenance"]["pack_version"],
            current.pack_version
        );
        assert_eq!(
            normalized["pack_provenance"]["content_hash"],
            current.content_hash
        );
        let posted: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM journal_entries WHERE tenant_id='tenant-a' AND document_id=$1 AND status='POSTED'",
        )
        .bind(document["id"].as_str().expect("doc"))
        .fetch_one(&pool)
        .await?;
        assert_eq!(posted, 0, "zéro POSTED avant décision humaine");
        let task_id = document["hitl_task_id"].as_str().expect("task").to_owned();
        let (status, detail) =
            fetch_json(app.clone(), &tokens.a, &format!("/hitl/{task_id}")).await;
        assert_eq!(status, StatusCode::OK, "{detail}");
        assert!(
            detail["reasons"].as_array().is_some_and(|reasons| {
                reasons.iter().any(|reason| {
                    reason["reason_code"] == "UNVERIFIED_TAX_RULE"
                        && reason["severity"] == "WARNING"
                        && reason["policy_id"] == "CI_AIRSI_REDUCED_2"
                        && reason["detail"] == "taux réduit AIRSI visible : pas de retenue côté acheteur (validation expert 24/12), la retenue AIRSI ventes est du côté du vendeur formel"
                })
            }),
            "note tâche : {detail}"
        );
        std::fs::remove_dir_all(storage_dir)?;

        // --- Taux présent hors liste (0, 250 bp) : refus, pas absent ---
        for (rate, number) in [(0, "F-CI-AIRSI-V2-0"), (250, "F-CI-AIRSI-V2-250")] {
            let (value, _app, pool, _tokens, storage_dir) = upload_v2(
                payload("CI", number, json!(rate), "READ"),
                "CI",
                catalog,
                None,
                false,
                "facture fictive CI AIRSI hors liste",
            )
            .await?;
            let document = &value["document"];
            assert_eq!(document["status"], "BLOCKED", "taux {rate} : {document}");
            assert!(
                document["entry_proposal"]["refusals"]
                    .as_array()
                    .is_some_and(|refusals| refusals
                        .iter()
                        .any(|refusal| refusal["code"] == "AIRSI_NOT_VALIDATED")),
                "refus taux {rate} : {document}"
            );
            let entries: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM journal_entries WHERE tenant_id='tenant-a' AND document_id=$1",
            )
            .bind(document["id"].as_str().expect("doc"))
            .fetch_one(&pool)
            .await?;
            assert_eq!(entries, 0, "aucune écriture taux {rate}");
            std::fs::remove_dir_all(storage_dir)?;
        }

        // --- Présent mais illisible : refus motivé, aucune écriture ---
        let (value, _app, pool, _tokens, storage_dir) = upload_v2(
            payload("CI", "F-CI-AIRSI-V2-ILLISIBLE", Value::Null, "UNREADABLE"),
            "CI",
            catalog,
            None,
            false,
            "facture fictive CI AIRSI illisible",
        )
        .await?;
        let document = &value["document"];
        assert_eq!(document["status"], "BLOCKED", "document : {document}");
        assert!(
            document["entry_proposal"]["refusals"]
                .as_array()
                .is_some_and(|refusals| refusals.iter().any(|refusal| {
                    refusal["code"] == "AIRSI_NOT_VALIDATED"
                        && refusal["message"]
                            .as_str()
                            .is_some_and(|message| message.contains("illisible"))
                })),
            "refus illisible : {document}"
        );
        let entries: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM journal_entries WHERE tenant_id='tenant-a' AND document_id=$1",
        )
        .bind(document["id"].as_str().expect("doc"))
        .fetch_one(&pool)
        .await?;
        assert_eq!(entries, 0);
        std::fs::remove_dir_all(storage_dir)?;

        // --- Absent : proposition sans retenue, pas de refus ---
        let (value, _app, _pool, _tokens, storage_dir) = upload_v2(
            payload("CI", "F-CI-AIRSI-V2-ABSENT", Value::Null, "ABSENT"),
            "CI",
            catalog,
            None,
            false,
            "facture fictive CI sans AIRSI",
        )
        .await?;
        let document = &value["document"];
        assert_eq!(document["status"], "PENDING_HITL", "document : {document}");
        assert_eq!(document["entry_proposal"]["total_airsi_xof"], "0");
        assert!(
            document["entry_proposal"]["hitl_warnings"]
                .as_array()
                .is_some_and(|warnings| warnings.is_empty()),
            "absent sans note : {document}"
        );
        std::fs::remove_dir_all(storage_dir)?;

        // --- Hors CI : Togo courant, valeur extraite = refus motivé ---
        let (value, _app, pool, _tokens, storage_dir) = upload_v2(
            payload("TG", "F-TG-AIRSI-V2", json!(200), "READ"),
            "TG",
            catalog,
            None,
            true,
            "facture fictive TG avec AIRSI",
        )
        .await?;
        let document = &value["document"];
        assert_eq!(document["status"], "BLOCKED", "document : {document}");
        assert!(
            document["entry_proposal"]["refusals"]
                .as_array()
                .is_some_and(|refusals| refusals
                    .iter()
                    .any(|refusal| refusal["code"] == "AIRSI_NOT_VALIDATED")),
            "refus hors CI : {document}"
        );
        let entries: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM journal_entries WHERE tenant_id='tenant-b' AND document_id=$1",
        )
        .bind(document["id"].as_str().expect("doc"))
        .fetch_one(&pool)
        .await?;
        assert_eq!(entries, 0);
        std::fs::remove_dir_all(storage_dir)?;

        // --- Ancien CI v1 isolé, valeur v2 extraite = refus motivé ---
        let (value, _app, pool, _tokens, storage_dir) = upload_v2(
            payload("CI", "F-CI-AIRSI-V2-V1", json!(150), "READ"),
            "CI",
            catalog,
            Some(v1_resolver),
            false,
            "facture fictive CI v1 AIRSI v2",
        )
        .await?;
        let document = &value["document"];
        assert_eq!(document["status"], "BLOCKED", "document : {document}");
        assert!(
            document["entry_proposal"]["refusals"]
                .as_array()
                .is_some_and(|refusals| refusals
                    .iter()
                    .any(|refusal| refusal["code"] == "AIRSI_NOT_VALIDATED")),
            "refus ancien CI v1 : {document}"
        );
        let entries: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM journal_entries WHERE tenant_id='tenant-a' AND document_id=$1",
        )
        .bind(document["id"].as_str().expect("doc"))
        .fetch_one(&pool)
        .await?;
        assert_eq!(entries, 0);
        std::fs::remove_dir_all(storage_dir)?;
        Ok(())
    }

    /// #111, affectation CI 2.1.0 : création d'un tenant CI sans
    /// pack demandé = ci-2026-v2-1 stocké (API + base + settings),
    /// demande neuve ci-2026-v1/ci-2026-v2 refusée sans création,
    /// et nouveau dossier daté hors période refusé sans repli
    /// sur les packs en relecture (aucune écriture).
    #[tokio::test]
    async fn ci_2_1_0_tenant_creation_old_pack_refusal_and_out_of_period() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        let created = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants",
            r#"{"id": "tenant-ci-210", "name": "Cabinet CI fictif", "country_code": "CI",
                "accounting_regime": "NORMAL"}"#,
        )
        .await;
        assert_eq!(created.status(), StatusCode::CREATED);
        let value: Value =
            serde_json::from_slice(&to_bytes(created.into_body(), usize::MAX).await?)?;
        assert_eq!(value["country_code"], "CI");
        assert_eq!(value["country_pack_id"], "ci-2026-v2-1");
        let stored: (String, String) = sqlx::query_as(
            "SELECT country_code, country_pack_id FROM tenants WHERE id = 'tenant-ci-210'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(stored, ("CI".to_owned(), "ci-2026-v2-1".to_owned()));
        let new_token = value["token"].as_str().expect("token").to_owned();
        let settings = request(
            app.clone(),
            &new_token,
            "GET",
            "/tenants/tenant-ci-210/settings",
            "",
        )
        .await;
        assert_eq!(settings.status(), StatusCode::OK);
        let settings: Value =
            serde_json::from_slice(&to_bytes(settings.into_body(), usize::MAX).await?)?;
        assert_eq!(settings["country_pack_id"], "ci-2026-v2-1");

        // Affectation neuve aux anciens packs : refusée, zéro
        // tenant créé, aucun repli silencieux.
        for (id, pack_id) in [
            ("tenant-ci-v1", "ci-2026-v1"),
            ("tenant-ci-v2", "ci-2026-v2"),
        ] {
            let refused = request(
                app.clone(),
                &tokens.a,
                "POST",
                "/tenants",
                &format!(
                    r#"{{"id": "{id}", "name": "Refusé", "country_code": "CI",
                        "country_pack_id": "{pack_id}"}}"#
                ),
            )
            .await;
            assert_eq!(refused.status(), StatusCode::BAD_REQUEST, "{pack_id}");
            let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM tenants WHERE id = $1")
                .bind(id)
                .fetch_one(&pool)
                .await?;
            assert_eq!(count, 0, "{pack_id}: zéro création");
        }

        // Nouveau dossier CI daté 2025-12-31, résolveur embarqué
        // sans injection : refus hors période du pack courant
        // exact, dossier BLOCKED, aucune écriture, pas de repli
        // sur v1/v2 en relecture.
        let storage_dir = test_storage_dir();
        let mut ingestion = invoice_ingestion(storage_dir.clone());
        ingestion.gemini = Arc::new(MockGemini {
            response: r#"{"schema_version":"1","document_type":"PURCHASE_INVOICE","currency":"XOF",
              "supplier":{"name":"Fournisseur fictif CI","tax_id":null,"tax_id_kind":"ABSENT","confidence_bp":10000},
              "document":{"number":"F-CI-2025","issue_date":"2025-12-31","confidence_bp":10000},
              "lines":[{"line_ref":"L1","description":"Marchandises fictives","amount_ht":100000,"vat_rate_printed_pct":18,
                "vat_amount":18000,"amount_ttc":118000,"confidence_bp":10000}],
              "totals":{"total_ht":100000,"total_vat":18000,"total_ttc":118000,"arithmetic_consistent":true},
              "e_invoice":{"kind":"NONE","qr_code_present":false,"evidence":""},
              "tg_tax_attestation":{"status":"NOT_APPLICABLE"},
              "mobile_money":{"is_mobile_money":false},
              "quality":{"overall_confidence_bp":10000,"flags":[]}}"#
                .to_owned(),
        });
        ingestion.entry_stage = Arc::new(suggestion_stage_with_choice(
            "CI",
            r#"{"schema_version":1,"verified":true,"verification_note":"fixture only","accounts":[
                {"code":"604","label":"Achats fictifs","class":6,"normal_balance":"DEBIT","system":"NORMAL","is_postable":true,"source":{"page":"1"}}
                ]}"#,
            "604",
            Some("604"),
            10_000,
        )?);
        let (app, pool, tokens) =
            test_app_with_ingestion_and_cors(Some(ingestion), Vec::new(), None).await?;
        let (status, value) = upload(
            app,
            &tokens.a,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 facture fictive CI 2025".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "réponse : {value}");
        let document = &value["document"];
        assert_eq!(document["status"], "BLOCKED", "document : {document}");
        assert!(
            document["entry_proposal"]["refusals"]
                .as_array()
                .is_some_and(|refusals| refusals.iter().any(|refusal| {
                    refusal["code"] == "PACK_NOT_EFFECTIVE_ON_DATE"
                        && refusal["message"]
                            .as_str()
                            .is_some_and(|message| message.contains("ci-2026-v2-1"))
                })),
            "refus hors période pack courant exact : {document}"
        );
        let entries: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM journal_entries WHERE tenant_id='tenant-a' AND document_id=$1",
        )
        .bind(document["id"].as_str().expect("doc"))
        .fetch_one(&pool)
        .await?;
        assert_eq!(entries, 0, "aucune écriture hors période");
        std::fs::remove_dir_all(storage_dir)?;
        Ok(())
    }

    /// #113, vrai parcours : entrée d'ingestion, transport simulé,
    /// schéma v2 demandé, brut + normalisé persistés, deux triplets,
    /// proposition TG équilibrée ventilation #137 (4453), une seule
    /// tâche HITL, zéro POSTED avant approbation, reprise sans
    /// doublon, relecture historique après retour à v1.
    #[tokio::test]
    async fn extraction_v2_full_ingestion_path_tg() -> Result<()> {
        let resolver = tg_v2_resolver()?;
        let mut payload = v2_fixture("invoice");
        payload["document"]["issue_date"] = json!("2026-01-05");
        payload["document"]["due_date"] = json!("2026-02-05");
        payload["lines"][0]["description"] = json!("Transport fictif");
        // null + flag : téléphone absent conservé, jamais fabriqué.
        payload["parties"]["supplier"]["phone"] = Value::Null;
        payload["quality"]["field_confidence"]
            .as_array_mut()
            .unwrap()
            .push(
                json!({"field_path":"parties.supplier.phone","confidence_bp":0,"status":"ABSENT"}),
            );
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let last_schema = Arc::new(std::sync::Mutex::new(String::new()));
        let last_prompt = Arc::new(std::sync::Mutex::new(String::new()));
        let storage_dir = test_storage_dir();
        let mut ingestion = invoice_ingestion(storage_dir.clone());
        ingestion.gemini = Arc::new(CapturingGemini {
            response: payload.to_string(),
            calls: calls.clone(),
            last_schema: last_schema.clone(),
            last_prompt: last_prompt.clone(),
        });
        ingestion.entry_stage = Arc::new(
            suggestion_stage_with_catalog(
                "TG",
                r#"{"schema_version":1,"verified":true,"verification_note":"fixture only","accounts":[
                {"code":"611","label":"Transports sur achats","class":6,"normal_balance":"DEBIT","system":"NORMAL","is_postable":true,"source":{"page":"1"}}
                ]}"#,
                "611",
            )?
            .with_pack_resolver(resolver.clone()),
        );
        let ingestion = ingestion
            .with_pack_resolver(resolver.clone())
            .with_extraction_version(crate::ingestion::ExtractionVersion::V2);
        let (app, pool, tokens) = test_app_with_ingestion_and_cors(
            Some(ingestion),
            Vec::new(),
            Some((*resolver).clone()),
        )
        .await?;
        let (status, value) = upload(
            app.clone(),
            &tokens.b,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 facture transport fictive v2".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "réponse : {value}");
        let document = &value["document"];
        assert_eq!(document["status"], "PENDING_HITL", "document : {document}");
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(last_schema.lock().unwrap().contains("extraction.schema.v2"));
        let prompt = last_prompt.lock().unwrap().clone();
        assert!(prompt.contains("Fragment extraction v2 TG"), "{prompt}");
        assert!(prompt.contains("sous-type invoice"), "{prompt}");
        let proposal = &document["entry_proposal"];
        assert_eq!(proposal["status"], "PROPOSED", "proposition : {proposal}");
        assert_eq!(proposal["lines"][0]["account_code"], "611");
        assert_eq!(proposal["lines"][1]["account_code"], "4453");
        assert_eq!(proposal["total_debit_xof"], proposal["total_credit_xof"]);
        let document_id = document["id"].as_str().unwrap().to_owned();
        let task_id = document["hitl_task_id"].as_str().unwrap().to_owned();
        // Brut v2 + normalisé séparé + deux triplets distincts.
        let row: (
            String,
            String,
            String,
            String,
            String,
            String,
            String,
            String,
            String,
        ) = sqlx::query_as(
            "SELECT e.schema_version, e.pack_id, n.fragment_pack_id, n.normalized_json, \
                    e.pack_version, e.content_hash, n.fragment_pack_version, \
                    n.fragment_content_hash, e.payload_json \
             FROM extractions e JOIN extraction_normalized_v2 n \
               ON n.tenant_id = e.tenant_id AND n.extraction_id = e.id \
             WHERE e.tenant_id = 'tenant-b' AND e.document_id = $1",
        )
        .bind(&document_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(row.0, "2");
        assert_eq!(row.1, "tg-2026-v2-1");
        assert_eq!(row.2, "extraction-v2-tg");
        let normalized: Value = serde_json::from_str(&row.3)?;
        assert_eq!(normalized["pack_provenance"]["pack_id"], "tg-2026-v2-1");
        assert_eq!(
            normalized["extraction_v2_pack_provenance"]["pack_id"],
            "extraction-v2-tg"
        );
        assert_eq!(
            normalized["extraction"]["parties"]["supplier"]["phone"],
            Value::Null
        );
        // Triplets complets, distincts, cohérents DB <-> normalisé.
        assert_eq!(
            normalized["pack_provenance"]["pack_version"],
            row.4.as_str()
        );
        assert_eq!(
            normalized["pack_provenance"]["content_hash"],
            row.5.as_str()
        );
        assert_eq!(
            normalized["extraction_v2_pack_provenance"]["pack_version"],
            row.6.as_str()
        );
        assert_eq!(
            normalized["extraction_v2_pack_provenance"]["content_hash"],
            row.7.as_str()
        );
        assert_ne!(row.5, row.7);
        // Brut séparé du normalisé, flag précis du null.
        let raw: Value = serde_json::from_str(&row.8)?;
        assert_eq!(raw["schema_version"], "2");
        assert!(raw.get("validation").is_none());
        assert!(normalized["validation"]["flags"]
            .as_array()
            .unwrap()
            .iter()
            .any(|flag| flag["code"] == "MISSING_VALUE"
                && flag["field_path"] == "parties.supplier.phone"));
        // Une seule tâche, zéro POSTED avant décision humaine.
        let counts: (i64, i64, i64) = sqlx::query_as(
            "SELECT (SELECT COUNT(*) FROM hitl_tasks WHERE tenant_id='tenant-b' AND document_id=$1), \
                    (SELECT COUNT(*) FROM journal_entries WHERE tenant_id='tenant-b' AND document_id=$1 AND status='POSTED'), \
                    (SELECT COUNT(*) FROM extractions WHERE tenant_id='tenant-b' AND document_id=$1)",
        )
        .bind(&document_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(counts, (1, 0, 1));
        // Reprise sans doublon : aucun nouvel appel OCR ni extraction.
        let (status, resumed) = fetch_json_req(
            app.clone(),
            &tokens.b,
            "POST",
            &format!("/documents/{document_id}/resume"),
            "",
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{resumed}");
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        let extractions: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM extractions WHERE tenant_id='tenant-b' AND document_id=$1",
        )
        .bind(&document_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(extractions, 1);
        // Détail HITL réel : enveloppe v2 explicite consommée par
        // l'écran (#138), jamais « Extraction invalide ».
        let (status, detail) =
            fetch_json(app.clone(), &tokens.b, &format!("/hitl/{task_id}")).await;
        assert_eq!(status, StatusCode::OK, "{detail}");
        assert_eq!(detail["extraction"]["extraction_schema_version"], "2");
        assert_eq!(detail["extraction_state"]["kind"], "V2");
        assert_eq!(detail["extraction_state"]["approvable"], true);
        assert_eq!(detail["extraction"]["document_subtype"], "invoice");
        assert_eq!(
            detail["extraction"]["normalized"]["extraction"]["parties"]["supplier"]["legal_name"],
            "Fournisseur Fictif TG V2"
        );
        // Normalisé absent : approbation bloquée, zéro POSTED.
        let saved_normalized: (String, String, String, String, String, String) = sqlx::query_as(
            "SELECT extraction_id, tenant_id, record_schema_version, normalized_json, \
                    fragment_pack_id, fragment_pack_version FROM extraction_normalized_v2 \
             WHERE tenant_id = 'tenant-b'",
        )
        .fetch_one(&pool)
        .await?;
        sqlx::query("DELETE FROM extraction_normalized_v2 WHERE tenant_id = 'tenant-b'")
            .execute(&pool)
            .await?;
        let (status, blocked) = fetch_json_req(
            app.clone(),
            &tokens.b,
            "POST",
            &format!("/hitl/{task_id}/approve"),
            r#"{"note":"ne doit pas passer"}"#,
        )
        .await?;
        assert_eq!(status, StatusCode::CONFLICT, "{blocked}");
        sqlx::query(
            "INSERT INTO extraction_normalized_v2 \
             (extraction_id, tenant_id, record_schema_version, normalized_json, \
              fragment_pack_id, fragment_pack_version, fragment_content_hash, created_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, 'now')",
        )
        .bind(&saved_normalized.0)
        .bind(&saved_normalized.1)
        .bind(&saved_normalized.2)
        .bind(&saved_normalized.3)
        .bind(&saved_normalized.4)
        .bind(&saved_normalized.5)
        .bind(&row.7)
        .execute(&pool)
        .await?;
        // Matrice #138 (2e revue) : chaque pièce v2 manquante ou
        // divergente bloque détail + approve + correct (409, zéro
        // POSTED), rejet libre sur tâche clone.
        let originals_row = sqlx::query(
            "SELECT e.payload_json, e.pack_id, e.pack_version, e.content_hash, \
                        n.normalized_json, n.record_schema_version, n.fragment_pack_id, \
                        n.fragment_content_hash, n.fragment_pack_version, \
                        (SELECT tax_context_json FROM journal_entries \
                         WHERE tenant_id = 'tenant-b' AND document_id = $1 \
                         ORDER BY created_at DESC, id DESC LIMIT 1) AS tax_context_json \
                 FROM extractions e JOIN extraction_normalized_v2 n \
                   ON n.tenant_id = e.tenant_id AND n.extraction_id = e.id \
                 WHERE e.tenant_id = 'tenant-b' AND e.document_id = $1",
        )
        .bind(&document_id)
        .fetch_one(&pool)
        .await?;
        let originals: Vec<Option<String>> = [
            "payload_json",
            "pack_id",
            "pack_version",
            "content_hash",
            "normalized_json",
            "record_schema_version",
            "fragment_pack_id",
            "fragment_content_hash",
            "fragment_pack_version",
            "tax_context_json",
        ]
        .iter()
        .map(|name| originals_row.try_get(*name).ok().flatten())
        .collect();
        let mut malformed = normalized.clone();
        malformed["validation"] = json!("pas un objet");
        let mut incoherent = normalized.clone();
        incoherent["extraction"]["parties"]["supplier"]["legal_name"] =
            json!("Autre Fournisseur Fictif");
        let mut fragment_divergent = normalized.clone();
        fragment_divergent["extraction_v2_pack_provenance"]["content_hash"] =
            json!("sha256:0000000000000000000000000000000000000000000000000000000000000000");
        let mut amount_null = normalized.clone();
        amount_null["extraction"]["totals"]["total_ttc"] = Value::Null;
        let mut amount_absent = normalized.clone();
        amount_absent["extraction"]["totals"]
            .as_object_mut()
            .unwrap()
            .remove("total_ttc");
        // Triplet fragments CI cohérent entre copies, faux pour TG.
        let mut fragment_wrong_country = normalized.clone();
        fragment_wrong_country["extraction_v2_pack_provenance"] = json!({
            "pack_id": "extraction-v2-ci",
            "pack_version": "1.0.0",
            "content_hash": "sha256:34ec5ed5ec24a83764117366a709f340dbe00ed2dc5300fb7e948f8ab73833fb",
            "country_code": "TG"
        });
        let original_tax_context: Value =
            serde_json::from_str(originals[9].as_deref().unwrap()).unwrap();
        let mut tax_context_no_pack = original_tax_context.clone();
        tax_context_no_pack
            .as_object_mut()
            .unwrap()
            .remove("pack_id");
        let mutations: Vec<(&str, String)> = vec![
            (
                "normalisé mal formé",
                format!(
                    "UPDATE extraction_normalized_v2 SET normalized_json = '{}' WHERE tenant_id = 'tenant-b'",
                    malformed.to_string().replace('\'', "''")
                ),
            ),
            (
                "brut non conforme",
                "UPDATE extractions SET payload_json = '{\"schema_version\":\"2\"}' WHERE tenant_id = 'tenant-b'"
                    .to_owned(),
            ),
            (
                "normalisé incohérent avec brut",
                format!(
                    "UPDATE extraction_normalized_v2 SET normalized_json = '{}' WHERE tenant_id = 'tenant-b'",
                    incoherent.to_string().replace('\'', "''")
                ),
            ),
            (
                "provenance Country Pack divergente",
                "UPDATE extractions SET content_hash = 'sha256:0000' WHERE tenant_id = 'tenant-b'"
                    .to_owned(),
            ),
            (
                "provenance Country Pack absente",
                "UPDATE extractions SET pack_id = NULL, pack_version = NULL, content_hash = NULL WHERE tenant_id = 'tenant-b'"
                    .to_owned(),
            ),
            (
                "provenance fragments divergente",
                format!(
                    "UPDATE extraction_normalized_v2 SET normalized_json = '{}' WHERE tenant_id = 'tenant-b'",
                    fragment_divergent.to_string().replace('\'', "''")
                ),
            ),
            (
                "version normalisé incohérente",
                "UPDATE extraction_normalized_v2 SET record_schema_version = '1' WHERE tenant_id = 'tenant-b'"
                    .to_owned(),
            ),
            (
                "montant lu devenu null",
                format!(
                    "UPDATE extraction_normalized_v2 SET normalized_json = '{}' WHERE tenant_id = 'tenant-b'",
                    amount_null.to_string().replace('\'', "''")
                ),
            ),
            (
                "montant lu clé absente",
                format!(
                    "UPDATE extraction_normalized_v2 SET normalized_json = '{}' WHERE tenant_id = 'tenant-b'",
                    amount_absent.to_string().replace('\'', "''")
                ),
            ),
            (
                "fragments mauvais pays copies identiques",
                format!(
                    "UPDATE extraction_normalized_v2 SET normalized_json = '{}', fragment_pack_id = 'extraction-v2-ci', fragment_pack_version = '1.0.0', fragment_content_hash = 'sha256:34ec5ed5ec24a83764117366a709f340dbe00ed2dc5300fb7e948f8ab73833fb' WHERE tenant_id = 'tenant-b'",
                    fragment_wrong_country.to_string().replace('\'', "''")
                ),
            ),
            (
                "contexte fiscal absent",
                format!(
                    "UPDATE journal_entries SET tax_context_json = NULL WHERE tenant_id = 'tenant-b' AND document_id = '{document_id}'"
                ),
            ),
            (
                "contexte fiscal sans pack_id",
                format!(
                    "UPDATE journal_entries SET tax_context_json = '{}' WHERE tenant_id = 'tenant-b' AND document_id = '{document_id}'",
                    tax_context_no_pack.to_string().replace('\'', "''")
                ),
            ),
        ];
        for (label, mutation) in mutations {
            sqlx::query(&mutation).execute(&pool).await?;
            let (status, detail) =
                fetch_json(app.clone(), &tokens.b, &format!("/hitl/{task_id}")).await;
            assert_eq!(status, StatusCode::OK, "{label} : {detail}");
            assert_eq!(detail["extraction_state"]["approvable"], false, "{label}");
            assert!(
                detail["extraction_state"]["error"]
                    .as_str()
                    .is_some_and(|error| error.contains("extraction v2 invalide")),
                "{label} : {detail}"
            );
            assert_eq!(detail["entry_proposal"]["status"], "REFUSED", "{label}");
            let (status, view) =
                fetch_json(app.clone(), &tokens.b, &format!("/documents/{document_id}")).await;
            assert_eq!(status, StatusCode::OK, "{label}");
            assert_eq!(
                view["document"]["extraction_state"]["approvable"], false,
                "{label} document"
            );
            assert_eq!(
                view["document"]["entry_proposal"]["status"], "REFUSED",
                "{label}"
            );
            for action in ["approve", "correct"] {
                let body = if action == "approve" {
                    r#"{"note":"ne doit pas passer"}"#
                } else {
                    r#"{"note":"ne doit pas passer","lines":[{"account_code":"6317","debit":100,"credit":0,"line_role":"VAT_INPUT"},{"account_code":"55","debit":0,"credit":100,"line_role":"THIRD_PARTY"}]}"#
                };
                let (status, blocked) = fetch_json_req(
                    app.clone(),
                    &tokens.b,
                    "POST",
                    &format!("/hitl/{task_id}/{action}"),
                    body,
                )
                .await?;
                assert_eq!(status, StatusCode::CONFLICT, "{label} {action} : {blocked}");
            }
            let posted: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM journal_entries WHERE tenant_id = 'tenant-b' AND document_id = $1 AND status = 'POSTED'",
            )
            .bind(&document_id)
            .fetch_one(&pool)
            .await?;
            assert_eq!(posted, 0, "{label}");
            // Restauration exacte avant le cas suivant.
            sqlx::query(
                "UPDATE extractions SET payload_json = $1, pack_id = $2, pack_version = $3, content_hash = $4 WHERE tenant_id = 'tenant-b'",
            )
            .bind(&originals[0])
            .bind(&originals[1])
            .bind(&originals[2])
            .bind(&originals[3])
            .execute(&pool)
            .await?;
            sqlx::query(
                "UPDATE extraction_normalized_v2 SET normalized_json = $1, record_schema_version = $2, fragment_pack_id = $3, fragment_content_hash = $4, fragment_pack_version = $5 WHERE tenant_id = 'tenant-b'",
            )
            .bind(&originals[4])
            .bind(&originals[5])
            .bind(&originals[6])
            .bind(&originals[7])
            .bind(&originals[8])
            .execute(&pool)
            .await?;
            sqlx::query(
                "UPDATE journal_entries SET tax_context_json = $1 WHERE tenant_id = 'tenant-b' AND document_id = $2",
            )
            .bind(&originals[9])
            .bind(&document_id)
            .execute(&pool)
            .await?;
        }
        // Rejet libre même v2 invalide, sur tâche clone terminale.
        sqlx::query("UPDATE extraction_normalized_v2 SET record_schema_version = '1' WHERE tenant_id = 'tenant-b'")
            .execute(&pool)
            .await?;
        let entry_row: (String, String, String) = sqlx::query_as(
            "SELECT id, extraction_id, document_id FROM journal_entries WHERE tenant_id = 'tenant-b' AND document_id = $1",
        )
        .bind(&document_id)
        .fetch_one(&pool)
        .await?;
        sqlx::query(
            "INSERT INTO journal_entries (id, tenant_id, journal_code, entry_date, description, status, extraction_id, document_id, created_at) VALUES ('entry-v2-reject', 'tenant-b', 'HA', '2026-01-05', 'Clone rejet fictif', 'PENDING_HITL', $1, $2, 'now')",
        )
        .bind(&entry_row.1)
        .bind(&entry_row.2)
        .execute(&pool)
        .await?;
        sqlx::query(
            "INSERT INTO hitl_tasks (id, tenant_id, entry_id, document_id, status, created_at) VALUES ('task-v2-reject', 'tenant-b', 'entry-v2-reject', $1, 'OPEN', 'now')",
        )
        .bind(&entry_row.2)
        .execute(&pool)
        .await?;
        let (status, rejected) = fetch_json_req(
            app.clone(),
            &tokens.b,
            "POST",
            "/hitl/task-v2-reject/reject",
            r#"{"note":"rejet libre v2 invalide"}"#,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{rejected}");
        assert_eq!(rejected["status"], "REJECTED");
        sqlx::query("UPDATE extraction_normalized_v2 SET record_schema_version = '2' WHERE tenant_id = 'tenant-b'")
            .execute(&pool)
            .await?;
        // Approbation humaine seulement : POSTED équilibré.
        let (status, approved) = fetch_json_req(
            app.clone(),
            &tokens.b,
            "POST",
            &format!("/hitl/{task_id}/approve"),
            r#"{"note":"Validation humaine test fictif v2"}"#,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{approved}");
        assert_eq!(approved["status"], "POSTED");
        // Relecture historique par version persistée (retour v1 du
        // sélecteur sans effet sur le stock) : proposition v2 relue.
        assert_eq!(
            crate::ingestion::ExtractionVersion::resolve(Some("production"), Some("v1")).unwrap(),
            crate::ingestion::ExtractionVersion::V1
        );
        let (status, view) =
            fetch_json(app.clone(), &tokens.b, &format!("/documents/{document_id}")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            view["document"]["entry_proposal"]["lines"][1]["account_code"],
            "4453"
        );
        // Retour v1 sur la même base (#138) : nouvelle extraction
        // v1, ancien dossier v2 lisible document + HITL, non réécrit.
        let raw_before = row.8.clone();
        let normalized_before = row.3.clone();
        let v1_state = AppState::new(pool.clone(), tokens.hash_key.clone())?
            .with_ingestion(
                invoice_ingestion(storage_dir.clone()).with_extraction_version(
                    crate::ingestion::ExtractionVersion::resolve(Some("production"), Some("v1"))
                        .unwrap(),
                ),
            )
            .with_country_pack_resolver((*resolver).clone());
        let v1_app = router(v1_state);
        let (status, v1_value) = upload(
            v1_app.clone(),
            &tokens.b,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 facture fictive retour v1".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{v1_value}");
        let v1_doc = v1_value["document"]["id"].as_str().unwrap().to_owned();
        let v1_schema: String =
            sqlx::query_scalar("SELECT schema_version FROM extractions WHERE document_id = $1")
                .bind(&v1_doc)
                .fetch_one(&pool)
                .await?;
        assert_eq!(v1_schema, "1");
        let (status, view) = fetch_json(
            v1_app.clone(),
            &tokens.b,
            &format!("/documents/{document_id}"),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            view["document"]["entry_proposal"]["lines"][1]["account_code"],
            "4453"
        );
        let (status, detail) = fetch_json(v1_app, &tokens.b, &format!("/hitl/{task_id}")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(detail["extraction"]["extraction_schema_version"], "2");
        let after: (String, String) = sqlx::query_as(
            "SELECT e.payload_json, n.normalized_json FROM extractions e \
             JOIN extraction_normalized_v2 n ON n.extraction_id = e.id \
             WHERE e.document_id = $1",
        )
        .bind(&document_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(after, (raw_before, normalized_before));
        let _ = std::fs::remove_dir_all(storage_dir);
        Ok(())
    }

    /// #113 : réponse v2 invalide = erreur persistée, un seul appel,
    /// aucun repli v1, aucune extraction.
    #[tokio::test]
    async fn extraction_v2_invalid_response_no_v1_fallback() -> Result<()> {
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let storage_dir = test_storage_dir();
        let mut ingestion = invoice_ingestion(storage_dir.clone());
        ingestion.gemini = Arc::new(CapturingGemini {
            response: r#"{"schema_version":"1"}"#.to_owned(),
            calls: calls.clone(),
            last_schema: Arc::new(std::sync::Mutex::new(String::new())),
            last_prompt: Arc::new(std::sync::Mutex::new(String::new())),
        });
        let ingestion = ingestion.with_extraction_version(crate::ingestion::ExtractionVersion::V2);
        let (app, pool, tokens) = test_app_with_ingestion(Some(ingestion)).await?;
        let (status, value) = upload(
            app,
            &tokens.a,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 v2 invalide fictif".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{value}");
        assert_eq!(value["document"]["status"], "ERROR", "{value}");
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        let extractions: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM extractions")
            .fetch_one(&pool)
            .await?;
        assert_eq!(extractions, 0);
        let _ = std::fs::remove_dir_all(storage_dir);
        Ok(())
    }

    /// #113 : relevé bancaire et preuve Mobile Money en v2 par
    /// l'entrée d'ingestion, lignes persistées depuis le normalisé.
    #[tokio::test]
    async fn extraction_v2_statement_and_mobile_money_lines() -> Result<()> {
        for (subtype, doc_type, kind, code, journal) in [
            (
                "bank_statement",
                ai_pipeline::DocumentType::BankStatement,
                "BANK",
                "520",
                "BQ",
            ),
            (
                "mobile_money_proof",
                ai_pipeline::DocumentType::MobileMoneyStatement,
                "MOBILE_MONEY",
                "550",
                "MM",
            ),
        ] {
            let storage_dir = test_storage_dir();
            let ingestion = Ingestion {
                storage_dir: storage_dir.clone(),
                jev: Arc::new(MockJev(ai_pipeline::JevTriage {
                    is_accounting_document: true,
                    document_type: Some(doc_type),
                    complexity: Some(ai_pipeline::DocumentComplexity::Complex),
                    document_subtype: Some(subtype.to_owned()),
                })),
                gemini: Arc::new(MockGemini {
                    response: v2_fixture(subtype).to_string(),
                }),
                entry_stage: Arc::new(FixtureEntryStage),
                pack_resolver: None,
                extraction_version: crate::ingestion::ExtractionVersion::V2,
            };
            let (app, pool, tokens) = test_app_with_ingestion(Some(ingestion)).await?;
            sqlx::query(
                "INSERT INTO financial_accounts (id, tenant_id, kind, label, ledger_account_code, journal_code, created_at) \
                 VALUES ('fa-v2', 'tenant-a', $1, 'Compte fictif v2', $2, $3, 'now')",
            )
            .bind(kind)
            .bind(code)
            .bind(journal)
            .execute(&pool)
            .await?;
            let (status, value) = upload(
                app,
                &tokens.a,
                "/documents?financial_account_id=fa-v2",
                "application/pdf",
                format!("%PDF-1.4 {subtype} fictif v2").into_bytes(),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "{subtype} : {value}");
            assert_eq!(
                value["document"]["statement_lines_count"], 2,
                "{subtype} : {value}"
            );
            let schema: String =
                sqlx::query_scalar("SELECT schema_version FROM extractions LIMIT 1")
                    .fetch_one(&pool)
                    .await?;
            assert_eq!(schema, "2");
            let _ = std::fs::remove_dir_all(storage_dir);
        }
        Ok(())
    }

    /// #113 revue : soldes v2 incohérents (clôture banque,
    /// intermédiaire Mobile Money) = refus avant écriture, comme v1 :
    /// aucune ligne, aucune suggestion de rapprochement.
    #[tokio::test]
    async fn extraction_v2_statement_inconsistent_balance_refused() -> Result<()> {
        for (subtype, doc_type, kind, code, journal, mutate) in [
            (
                "bank_statement",
                ai_pipeline::DocumentType::BankStatement,
                "BANK",
                "520",
                "BQ",
                0,
            ),
            (
                "mobile_money_proof",
                ai_pipeline::DocumentType::MobileMoneyStatement,
                "MOBILE_MONEY",
                "550",
                "MM",
                1,
            ),
        ] {
            let mut payload = v2_fixture(subtype);
            if mutate == 0 {
                payload["statement"]["closing_balance_xof"] = json!(60_001);
            } else {
                payload["statement"]["lines"][0]["balance_after_xof"] = json!(40_001);
                payload["statement"]["lines"][1]["balance_after_xof"] = json!(39_901);
                payload["statement"]["closing_balance_xof"] = json!(39_901);
            }
            let storage_dir = test_storage_dir();
            let ingestion = Ingestion {
                storage_dir: storage_dir.clone(),
                jev: Arc::new(MockJev(ai_pipeline::JevTriage {
                    is_accounting_document: true,
                    document_type: Some(doc_type),
                    complexity: Some(ai_pipeline::DocumentComplexity::Complex),
                    document_subtype: Some(subtype.to_owned()),
                })),
                gemini: Arc::new(MockGemini {
                    response: payload.to_string(),
                }),
                entry_stage: Arc::new(FixtureEntryStage),
                pack_resolver: None,
                extraction_version: crate::ingestion::ExtractionVersion::V2,
            };
            let (app, pool, tokens) = test_app_with_ingestion(Some(ingestion)).await?;
            sqlx::query(
                "INSERT INTO financial_accounts (id, tenant_id, kind, label, ledger_account_code, journal_code, created_at) \
                 VALUES ('fa-v2', 'tenant-a', $1, 'Compte fictif v2', $2, $3, 'now')",
            ).bind(kind).bind(code).bind(journal).execute(&pool).await?;
            let (status, value) = upload(
                app,
                &tokens.a,
                "/documents?financial_account_id=fa-v2",
                "application/pdf",
                format!("%PDF-1.4 {subtype} solde incohérent v2").into_bytes(),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "{subtype} : {value}");
            assert_eq!(value["document"]["status"], "ERROR", "{subtype} : {value}");
            let document_id = value["document"]["id"].as_str().unwrap();
            let counts: (i64, i64) = sqlx::query_as(
                "SELECT (SELECT COUNT(*) FROM statement_lines WHERE document_id = $1), \
                        (SELECT COUNT(*) FROM match_suggestions m JOIN statement_lines l \
                           ON l.id = m.statement_line_id WHERE l.document_id = $1)",
            )
            .bind(document_id)
            .fetch_one(&pool)
            .await?;
            assert_eq!(counts, (0, 0), "{subtype}");
            let _ = std::fs::remove_dir_all(storage_dir);
        }
        Ok(())
    }

    /// #150 revue : le chemin relevé saute l'étape d'écriture, le
    /// garde collection indispensable doit être avant persistance.
    /// `statement.lines` ou `quality.field_confidence` illisible :
    /// upload puis reprise échouent fermés, chemin et motif
    /// conservés, zéro ligne, zéro rapprochement, aucun import
    /// SUCCEEDED.
    #[tokio::test]
    async fn extraction_v2_statement_unreadable_collection_refused_upload_and_resume() -> Result<()>
    {
        for path in ["statement.lines", "quality.field_confidence"] {
            let mut payload = v2_fixture("bank_statement");
            payload["quality"]["field_confidence"]
                .as_array_mut()
                .unwrap()
                .push(json!({
                    "field_path": path,
                    "confidence_bp": 0,
                    "status": "UNREADABLE",
                }));
            let storage_dir = test_storage_dir();
            let ingestion = Ingestion {
                storage_dir: storage_dir.clone(),
                jev: Arc::new(MockJev(ai_pipeline::JevTriage {
                    is_accounting_document: true,
                    document_type: Some(ai_pipeline::DocumentType::BankStatement),
                    complexity: Some(ai_pipeline::DocumentComplexity::Complex),
                    document_subtype: Some("bank_statement".to_owned()),
                })),
                gemini: Arc::new(MockGemini {
                    response: payload.to_string(),
                }),
                entry_stage: Arc::new(FixtureEntryStage),
                pack_resolver: None,
                extraction_version: crate::ingestion::ExtractionVersion::V2,
            };
            let (app, pool, tokens) = test_app_with_ingestion(Some(ingestion)).await?;
            sqlx::query(
                "INSERT INTO financial_accounts (id, tenant_id, kind, label, ledger_account_code, journal_code, created_at) \
                 VALUES ('fa-v2', 'tenant-a', 'BANK', 'Compte fictif v2', '520', 'BQ', 'now')",
            )
            .execute(&pool)
            .await?;
            let (status, value) = upload(
                app.clone(),
                &tokens.a,
                "/documents?financial_account_id=fa-v2",
                "application/pdf",
                format!("%PDF-1.4 releve collection illisible {path}").into_bytes(),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "{path} : {value}");
            let document_id = value["document"]["id"].as_str().unwrap().to_owned();
            {
                let (label, document) = ("upload", &value["document"]);
                assert_eq!(document["status"], "ERROR", "{label} {path} : {document}");
                assert_eq!(document["statement_lines_count"], 0, "{label} {path}");
                let step = step_view(document, "STATEMENT_LINES");
                assert_eq!(step["status"], "FAILED", "{label} {path} : {step}");
                assert!(
                    step["error_message"]
                        .as_str()
                        .is_some_and(|message| message.contains(path)),
                    "{label} chemin+motif {path} : {step}"
                );
            }
            // Reprise explicite : même refus, toujours rien persisté.
            let (status, value) = fetch_json_req(
                app.clone(),
                &tokens.a,
                "POST",
                &format!("/documents/{document_id}/resume?financial_account_id=fa-v2"),
                "",
            )
            .await?;
            assert_eq!(status, StatusCode::OK, "reprise {path} : {value}");
            assert_eq!(
                value["document"]["status"], "ERROR",
                "reprise {path} : {value}"
            );
            assert_eq!(
                step_view(&value["document"], "STATEMENT_LINES")["status"],
                "FAILED",
                "reprise {path} : {value}"
            );
            let counts: (i64, i64) = sqlx::query_as(
                "SELECT (SELECT COUNT(*) FROM statement_lines WHERE document_id = $1), \
                        (SELECT COUNT(*) FROM match_suggestions m JOIN statement_lines l \
                           ON l.id = m.statement_line_id WHERE l.document_id = $1)",
            )
            .bind(&document_id)
            .fetch_one(&pool)
            .await?;
            assert_eq!(counts, (0, 0), "zéro ligne/rapprochement {path}");
            let _ = std::fs::remove_dir_all(storage_dir);
        }
        Ok(())
    }

    /// #150 arbitrage : relevé v2 sans mouvement (lignes vides,
    /// soldes égaux, aucun statut ABSENT/UNREADABLE) = import
    /// légitime, pas un refus. Seul le tableau vidé par
    /// assainissement (statut illisible) est refusé, test ci-dessus.
    #[tokio::test]
    async fn extraction_v2_statement_no_movement_passes() -> Result<()> {
        let mut payload = v2_fixture("bank_statement");
        payload["statement"]["lines"] = json!([]);
        payload["statement"]["closing_balance_xof"] =
            payload["statement"]["opening_balance_xof"].clone();
        let storage_dir = test_storage_dir();
        let ingestion = Ingestion {
            storage_dir: storage_dir.clone(),
            jev: Arc::new(MockJev(ai_pipeline::JevTriage {
                is_accounting_document: true,
                document_type: Some(ai_pipeline::DocumentType::BankStatement),
                complexity: Some(ai_pipeline::DocumentComplexity::Complex),
                document_subtype: Some("bank_statement".to_owned()),
            })),
            gemini: Arc::new(MockGemini {
                response: payload.to_string(),
            }),
            entry_stage: Arc::new(FixtureEntryStage),
            pack_resolver: None,
            extraction_version: crate::ingestion::ExtractionVersion::V2,
        };
        let (app, pool, tokens) = test_app_with_ingestion(Some(ingestion)).await?;
        sqlx::query(
            "INSERT INTO financial_accounts (id, tenant_id, kind, label, ledger_account_code, journal_code, created_at) \
             VALUES ('fa-v2', 'tenant-a', 'BANK', 'Compte fictif v2', '520', 'BQ', 'now')",
        )
        .execute(&pool)
        .await?;
        let (status, value) = upload(
            app,
            &tokens.a,
            "/documents?financial_account_id=fa-v2",
            "application/pdf",
            b"%PDF-1.4 releve sans mouvement fictif".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{value}");
        let document = &value["document"];
        assert_eq!(document["status"], "EXTRACTED", "{document}");
        assert_eq!(document["statement_lines_count"], 0, "{document}");
        assert_eq!(
            step_view(document, "STATEMENT_LINES")["status"],
            "SUCCEEDED",
            "{document}"
        );
        let _ = std::fs::remove_dir_all(storage_dir);
        Ok(())
    }

    /// #113 : sélecteur explicite validé, v2 défaut sans sélecteur
    /// pour les 3 cas de profil, v1 uniquement explicite.
    #[test]
    fn extraction_version_selector_defaults_and_validation() {
        use crate::ingestion::ExtractionVersion as V;
        for profile in [None, Some("production"), Some("fictitious-test")] {
            assert_eq!(V::resolve(profile, None).unwrap(), V::V2, "{profile:?}");
            assert_eq!(V::resolve(profile, Some("v1")).unwrap(), V::V1);
            assert_eq!(V::resolve(profile, Some("v2")).unwrap(), V::V2);
            for provider in [None, Some("legacy"), Some("vertex")] {
                assert_eq!(
                    V::validate_startup_config(profile, None, provider).unwrap(),
                    V::V2,
                    "{profile:?} {provider:?}"
                );
            }
        }
        assert!(V::resolve(None, Some("v3")).is_err());
        assert!(V::resolve(Some("inconnu"), None).is_err());
        // #138 : profil invalide jamais ignoré, provider validé au
        // démarrage indépendamment des clés.
        assert!(V::resolve(Some("inconnu"), Some("v2")).is_err());
        assert_eq!(
            V::validate_startup_config(Some("fictitious-test"), None, Some("vertex")).unwrap(),
            V::V2
        );
        assert!(V::validate_startup_config(None, Some("v3"), None).is_err());
        assert!(V::validate_startup_config(None, None, Some("inconnu")).is_err());
    }

    /// Sans sélecteur, les 3 cas de profil ingèrent en v2 par
    /// l'entrée réelle : schéma persisté '2', un seul appel OCR.
    #[tokio::test]
    async fn extraction_v2_default_all_profiles_ingestion() -> Result<()> {
        for profile in [None, Some("production"), Some("fictitious-test")] {
            let storage_dir = test_storage_dir();
            let mut ingestion = invoice_ingestion(storage_dir.clone());
            ingestion.gemini = Arc::new(MockGemini {
                response: v2_fixture("invoice").to_string(),
            });
            let ingestion = ingestion.with_extraction_version(
                crate::ingestion::ExtractionVersion::resolve(profile, None).unwrap(),
            );
            let (app, pool, tokens) = test_app_with_ingestion(Some(ingestion)).await?;
            let (status, value) = upload(
                app,
                &tokens.a,
                "/documents",
                "application/pdf",
                format!("%PDF-1.4 défaut v2 {profile:?}").into_bytes(),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "{profile:?} : {value}");
            let schema: String =
                sqlx::query_scalar("SELECT schema_version FROM extractions LIMIT 1")
                    .fetch_one(&pool)
                    .await?;
            assert_eq!(schema, "2", "{profile:?}");
            let _ = std::fs::remove_dir_all(storage_dir);
        }
        Ok(())
    }

    /// #113/#136 : date invalide en v2 = refus explicite, aucune
    /// écriture ni tâche ; provenance divergente à la relecture =
    /// refus sans recalcul.
    #[tokio::test]
    async fn extraction_v2_invalid_date_and_provenance_refused() -> Result<()> {
        let resolver = tg_v2_resolver()?;
        let mut payload = v2_fixture("invoice");
        payload["document"]["issue_date"] = json!("2026-13-01");
        let storage_dir = test_storage_dir();
        let mut ingestion = invoice_ingestion(storage_dir.clone());
        ingestion.gemini = Arc::new(MockGemini {
            response: payload.to_string(),
        });
        ingestion.entry_stage = Arc::new(
            suggestion_stage_with_catalog(
                "TG",
                r#"{"schema_version":1,"verified":true,"verification_note":"fixture only","accounts":[
                {"code":"611","label":"Transports sur achats","class":6,"normal_balance":"DEBIT","system":"NORMAL","is_postable":true,"source":{"page":"1"}}
                ]}"#,
                "611",
            )?
            .with_pack_resolver(resolver.clone()),
        );
        let ingestion = ingestion
            .with_pack_resolver(resolver.clone())
            .with_extraction_version(crate::ingestion::ExtractionVersion::V2);
        let (app, pool, tokens) = test_app_with_ingestion_and_cors(
            Some(ingestion),
            Vec::new(),
            Some((*resolver).clone()),
        )
        .await?;
        let (status, value) = upload(
            app.clone(),
            &tokens.b,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 v2 date invalide fictive".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{value}");
        let document = &value["document"];
        assert_eq!(
            document["entry_proposal"]["status"], "REFUSED",
            "{document}"
        );
        assert_eq!(
            document["entry_proposal"]["refusals"][0]["code"],
            "ISSUE_DATE_INVALID"
        );
        assert_eq!(document["hitl_task_id"], Value::Null);
        let document_id = document["id"].as_str().unwrap().to_owned();
        // Provenance divergente : relecture refusée, pas recalculée.
        sqlx::query(
            "UPDATE extractions SET content_hash = 'sha256:divergent' WHERE document_id = $1",
        )
        .bind(&document_id)
        .execute(&pool)
        .await?;
        let (status, view) = fetch_json(app, &tokens.b, &format!("/documents/{document_id}")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            view["document"]["entry_proposal"]["refusals"][0]["code"], "PACK_PROVENANCE_MISMATCH",
            "{view}"
        );
        let _ = std::fs::remove_dir_all(storage_dir);
        Ok(())
    }

    /// #111, sans injection : une écriture manuelle TVA valide,
    /// sans référence fiscale ni mapping applicable, datée du
    /// 31/12/2025 — avant la période d'effet du pack courant 2026,
    /// qui ne déclare aucun mapping — n'est pas rejetée pour la
    /// seule date du pack et passe `POSTED`.
    #[tokio::test]
    async fn manual_vat_entry_before_pack_period_without_tax_reference_posts() -> Result<()> {
        let (app, _pool, tokens) = test_app().await?;
        let (status, value) = fetch_json_req(
            app,
            &tokens.a,
            "POST",
            "/tenants/tenant-a/journal-entries",
            r#"{"journal_code":"VE","entry_date":"2025-12-31","description":"Vente TVA manuelle 2025",
                "confidence_bp":10000,
                "lines":[{"account_code":"411","side":"DEBIT","amount_xof":"1180","line_role":"THIRD_PARTY"},
                         {"account_code":"4431","side":"CREDIT","amount_xof":"180","line_role":"VAT_OUTPUT"},
                         {"account_code":"701","side":"CREDIT","amount_xof":"1000","line_role":"OTHER"}]}"#,
        )
        .await?;
        assert_eq!(status, StatusCode::CREATED, "réponse : {value}");
        assert_eq!(value["status"], "POSTED");
        assert_eq!(value["entry_date"], "2025-12-31");
        Ok(())
    }

    #[tokio::test]
    async fn submit_bank_and_mobile_money_statements_route_to_financial_journals() -> Result<()> {
        let (app, _pool, tokens) = test_app().await?;
        let (status, value) = fetch_json_req(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants/tenant-a/journal-entries",
            r#"{"journal_code":"BQ","entry_date":"2026-01-05","description":"Relevé banque",
                "confidence_bp":9900,
                "lines":[{"account_code":"521","side":"DEBIT","amount_xof":"54000","line_role":"PRINCIPAL"},
                         {"account_code":"401","side":"CREDIT","amount_xof":"54000","line_role":"THIRD_PARTY"}]}"#,
        )
        .await?;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(value["status"], "POSTED");
        assert_eq!(value["total_xof"], "54000");

        let (status, value) = fetch_json_req(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants/tenant-a/journal-entries",
            r#"{"journal_code":"MM","entry_date":"2026-01-05","description":"Relevé Wave",
                "confidence_bp":9900,
                "lines":[{"account_code":"55","side":"DEBIT","amount_xof":"950","line_role":"PRINCIPAL"},
                         {"account_code":"6317","side":"DEBIT","amount_xof":"50","line_role":"MOBILE_MONEY_FEE"},
                         {"account_code":"401","side":"CREDIT","amount_xof":"1000","line_role":"THIRD_PARTY"}]}"#,
        )
        .await?;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(value["status"], "POSTED");

        // Frais Mobile Money sur un autre compte que 6317 : refuse.
        let (status, value) = fetch_json_req(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants/tenant-a/journal-entries",
            r#"{"journal_code":"MM","entry_date":"2026-01-05","description":"Relevé Wave",
                "confidence_bp":9900,
                "lines":[{"account_code":"55","side":"DEBIT","amount_xof":"950","line_role":"PRINCIPAL"},
                         {"account_code":"631","side":"DEBIT","amount_xof":"50","line_role":"MOBILE_MONEY_FEE"},
                         {"account_code":"401","side":"CREDIT","amount_xof":"1000","line_role":"THIRD_PARTY"}]}"#,
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            value["error"],
            "mobile money fees must be separate lines posted to account 6317"
        );
        Ok(())
    }

    #[tokio::test]
    async fn submit_ci_exempt_supplier_posts_with_trace() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        let (status, value) = fetch_json_req(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants/tenant-a/journal-entries",
            r#"{"journal_code":"HA","entry_date":"2026-01-05","description":"Achat dispense",
                "confidence_bp":9900,
                "ci_exemption":{"exemption":"BANK","basis":"supplier category"},
                "lines":[{"account_code":"601","side":"DEBIT","amount_xof":"1000","line_role":"PRINCIPAL"},
                         {"account_code":"401","side":"CREDIT","amount_xof":"1000","line_role":"THIRD_PARTY"}]}"#,
        )
        .await?;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(value["status"], "POSTED");
        let entry_id = value["id"].as_str().expect("entry id").to_owned();
        let trace_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM exemption_traces WHERE entry_id = $1 AND exemption = 'BANK'",
        )
        .bind(&entry_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(trace_count, 1);
        Ok(())
    }

    #[tokio::test]
    async fn submit_enforces_tenant_isolation_and_scope() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        let (status, _) = fetch_json_req(
            app.clone(),
            &tokens.b,
            "POST",
            "/tenants/tenant-a/journal-entries",
            SALES_DRAFT,
        )
        .await?;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _) = fetch_json_req(
            app.clone(),
            &tokens.read_a,
            "POST",
            "/tenants/tenant-a/journal-entries",
            SALES_DRAFT,
        )
        .await?;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let entries: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM journal_entries WHERE tenant_id = 'tenant-a' AND description = 'Vente test'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(entries, 0);
        Ok(())
    }

    #[tokio::test]
    async fn document_file_serves_bytes_verifies_sha256_and_scopes() -> Result<()> {
        let storage_dir = test_storage_dir();
        let (app, pool, tokens) =
            test_app_with_ingestion(Some(invoice_ingestion(storage_dir.clone()))).await?;
        let bytes = b"%PDF-1.4 test file";
        let sha256 = crate::ingestion::sha256_hex(bytes);
        sqlx::query(
            "INSERT INTO source_documents \
             (id, tenant_id, channel, storage_uri, sha256, mime_type, received_at) \
             VALUES ($1, 'tenant-a', 'UPLOAD', $2, $3, 'application/pdf', 'now')",
        )
        .bind("doc-file-a")
        .bind(format!("tenant-a/{sha256}"))
        .bind(&sha256)
        .execute(&pool)
        .await?;
        std::fs::create_dir_all(storage_dir.join("tenant-a"))?;
        std::fs::write(storage_dir.join("tenant-a").join(&sha256), bytes)?;

        let response = request(
            app.clone(),
            &tokens.read_a,
            "GET",
            "/tenants/tenant-a/documents/doc-file-a/file",
            "",
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response
                .headers()
                .get(header::CACHE_CONTROL)
                .and_then(|value| value.to_str().ok()),
            Some("private, no-store"),
            "pièce privée jamais persistée par le navigateur"
        );
        assert_eq!(
            response
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok()),
            Some("application/pdf")
        );
        let body = to_bytes(response.into_body(), usize::MAX).await?;
        assert_eq!(&body[..], bytes);

        let cross = request(
            app.clone(),
            &tokens.b,
            "GET",
            "/tenants/tenant-a/documents/doc-file-a/file",
            "",
        )
        .await;
        assert_eq!(cross.status(), StatusCode::FORBIDDEN);
        let missing = request(
            app.clone(),
            &tokens.read_a,
            "GET",
            "/tenants/tenant-a/documents/nope/file",
            "",
        )
        .await;
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
        let _ = std::fs::remove_dir_all(&storage_dir);
        Ok(())
    }

    #[tokio::test]
    async fn document_file_rejects_traversal_and_corrupted_content() -> Result<()> {
        let storage_dir = test_storage_dir();
        let (app, pool, tokens) =
            test_app_with_ingestion(Some(invoice_ingestion(storage_dir.clone()))).await?;
        sqlx::query(
            "INSERT INTO source_documents \
             (id, tenant_id, channel, storage_uri, sha256, mime_type, received_at) \
             VALUES ('doc-evil', 'tenant-a', 'UPLOAD', '../../etc/passwd', \
                     '../../etc/passwd', 'text/plain', 'now')",
        )
        .execute(&pool)
        .await?;
        let evil = request(
            app.clone(),
            &tokens.read_a,
            "GET",
            "/tenants/tenant-a/documents/doc-evil/file",
            "",
        )
        .await;
        assert_eq!(evil.status(), StatusCode::NOT_FOUND);

        let sha256 = crate::ingestion::sha256_hex(b"original bytes");
        sqlx::query(
            "INSERT INTO source_documents \
             (id, tenant_id, channel, storage_uri, sha256, mime_type, received_at) \
             VALUES ('doc-corrupt', 'tenant-a', 'UPLOAD', $1, $2, 'application/pdf', 'now')",
        )
        .bind(format!("tenant-a/{sha256}"))
        .bind(&sha256)
        .execute(&pool)
        .await?;
        std::fs::create_dir_all(storage_dir.join("tenant-a"))?;
        std::fs::write(storage_dir.join("tenant-a").join(&sha256), b"tampered")?;
        let corrupt = request(
            app.clone(),
            &tokens.read_a,
            "GET",
            "/tenants/tenant-a/documents/doc-corrupt/file",
            "",
        )
        .await;
        assert_eq!(corrupt.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let _ = std::fs::remove_dir_all(&storage_dir);
        Ok(())
    }

    #[tokio::test]
    async fn me_returns_actor_and_tenant_from_token() -> Result<()> {
        let (app, _pool, tokens) = test_app().await?;
        let (status, value) = fetch_json(app.clone(), &tokens.read_a, "/me").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(value["actor"], "reader-a");
        assert_eq!(value["tenant_id"], "tenant-a");
        assert_eq!(value["tenants"], json!(["tenant-a"]));
        assert_eq!(value["scopes"], json!(["read"]));
        let (admin_status, admin_value) = fetch_json(app.clone(), &tokens.a, "/me").await;
        assert_eq!(admin_status, StatusCode::OK);
        assert_eq!(admin_value["actor"], "reviewer-a");
        assert_eq!(admin_value["scopes"], json!(["admin"]));
        let anon = request(app.clone(), "", "GET", "/me", "").await;
        assert_eq!(anon.status(), StatusCode::UNAUTHORIZED);
        Ok(())
    }

    #[tokio::test]
    async fn tenant_settings_get_patch_and_audit() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        let (status, value) =
            fetch_json(app.clone(), &tokens.read_a, "/tenants/tenant-a/settings").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(value["country_code"], "CI");
        assert_eq!(value["hitl_amount_threshold_xof"], "1000000");
        assert_eq!(value["hitl_confidence_threshold_bp"], 8500);
        assert_eq!(value["reconciliation_date_window_days"], 3);

        let cross = request(
            app.clone(),
            &tokens.b,
            "GET",
            "/tenants/tenant-a/settings",
            "",
        )
        .await;
        assert_eq!(cross.status(), StatusCode::FORBIDDEN);
        let denied = request(
            app.clone(),
            &tokens.read_a,
            "PATCH",
            "/tenants/tenant-a/settings",
            r#"{"hitl_amount_threshold_xof": "0"}"#,
        )
        .await;
        assert_eq!(denied.status(), StatusCode::FORBIDDEN);
        for body in [
            r#"{"hitl_amount_threshold_xof": "-1"}"#,
            r#"{"hitl_confidence_threshold_bp": 10001}"#,
            r#"{"reconciliation_date_window_days": 366}"#,
            r#"{}"#,
        ] {
            let bad = request(
                app.clone(),
                &tokens.a,
                "PATCH",
                "/tenants/tenant-a/settings",
                body,
            )
            .await;
            assert_eq!(bad.status(), StatusCode::BAD_REQUEST);
        }

        let patched = request(
            app.clone(),
            &tokens.a,
            "PATCH",
            "/tenants/tenant-a/settings",
            r#"{"hitl_amount_threshold_xof": "0", "hitl_confidence_threshold_bp": 9000, "reconciliation_date_window_days": 7}"#,
        )
        .await;
        assert_eq!(patched.status(), StatusCode::OK);
        let patched_value: Value =
            serde_json::from_slice(&to_bytes(patched.into_body(), usize::MAX).await?)?;
        assert_eq!(patched_value["hitl_amount_threshold_xof"], "0");
        assert_eq!(patched_value["hitl_confidence_threshold_bp"], 9000);
        assert_eq!(patched_value["reconciliation_date_window_days"], 7);
        let (again_status, again) =
            fetch_json(app.clone(), &tokens.read_a, "/tenants/tenant-a/settings").await;
        assert_eq!(again_status, StatusCode::OK);
        assert_eq!(again["hitl_confidence_threshold_bp"], 9000);
        let audits: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log WHERE tenant_id = 'tenant-a' AND action = 'SETTINGS_UPDATE'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(audits, 1);
        Ok(())
    }

    #[test]
    fn parse_cors_origins_keeps_only_exact_http_origins() {
        assert_eq!(
            parse_cors_origins(Some(
                "https://app.example.com, http://127.0.0.1:5173 , https://app.example.com/"
            )),
            vec![
                "https://app.example.com".to_owned(),
                "http://127.0.0.1:5173".to_owned()
            ]
        );
        assert_eq!(
            parse_cors_origins(Some(
                "app.example.com, ftp://files.example.com, https://app.example.com/doc, https://user@app.example.com, https://app.example.com?x=1, *,"
            )),
            Vec::<String>::new()
        );
        assert_eq!(parse_cors_origins(None), Vec::<String>::new());
        assert_eq!(parse_cors_origins(Some("  , ")), Vec::<String>::new());
    }

    async fn preflight(app: Router, origin: &str) -> Response {
        app.oneshot(
            Request::builder()
                .method(Method::OPTIONS)
                .uri("/me")
                .header(header::ORIGIN, origin)
                .header(header::ACCESS_CONTROL_REQUEST_METHOD, "GET")
                .header(header::ACCESS_CONTROL_REQUEST_HEADERS, "authorization")
                .body(Body::empty())
                .expect("test request is valid"),
        )
        .await
        .expect("router response")
    }

    #[tokio::test]
    async fn frontend_dist_fallback_never_shadows_api() -> Result<()> {
        sqlx::any::install_default_drivers();
        let pool = AnyPoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await?;
        let dist = std::env::temp_dir().join(format!("ohada-dist-{}", Uuid::new_v4().simple()));
        std::fs::create_dir_all(dist.join("assets"))?;
        std::fs::write(dist.join("index.html"), "<html>spa</html>")?;
        std::fs::write(dist.join("assets/app-abc.js"), "console.log(1)")?;
        let state = AppState::new(pool, vec![7u8; 32])?.with_frontend_dist(dist.clone());
        let app = router(state);
        let get = |uri: &'static str| {
            let app = app.clone();
            async move {
                app.oneshot(Request::builder().uri(uri).body(Body::empty())?)
                    .await
                    .map_err(anyhow::Error::from)
            }
        };
        // Route SPA inconnue : index.html, no-cache.
        let response = get("/ledger").await?;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()[header::CACHE_CONTROL],
            HeaderValue::from_static("no-cache")
        );
        let body = to_bytes(response.into_body(), usize::MAX).await?;
        assert!(String::from_utf8_lossy(&body).contains("spa"));
        // Asset hashe : servi tel quel, cache immutable.
        let response = get("/assets/app-abc.js").await?;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()[header::CACHE_CONTROL],
            HeaderValue::from_static("public, max-age=31536000, immutable")
        );
        // #179 : /webhooks est un préfixe API, jamais le HTML SPA
        // (la vérification GET Meta doit atteindre le routeur).
        assert_eq!(
            get("/webhooks/inconnu").await?.status(),
            StatusCode::NOT_FOUND
        );
        // Asset absent : 404, pas le HTML SPA.
        assert_eq!(
            get("/assets/absent.js").await?.status(),
            StatusCode::NOT_FOUND
        );
        // API prioritaire : /health repond JSON, prefixe API inconnu 404 JSON.
        let response = get("/health").await?;
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), usize::MAX).await?;
        assert!(String::from_utf8_lossy(&body).contains("ok"));
        // #167 : /settings est la page Réglages (SPA), seul
        // /settings/demo-links est un préfixe API.
        let response = get("/settings").await?;
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), usize::MAX).await?;
        assert!(String::from_utf8_lossy(&body).contains("spa"));
        assert_eq!(
            get("/settings/demo-links/inconnu").await?.status(),
            StatusCode::NOT_FOUND
        );
        // #176 : /intake est un préfixe API, jamais le fallback SPA.
        assert_eq!(
            get("/intake/inconnu").await?.status(),
            StatusCode::NOT_FOUND
        );
        let response = get("/tenants/inconnu/route").await?;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let body = to_bytes(response.into_body(), usize::MAX).await?;
        assert!(String::from_utf8_lossy(&body).contains("not found"));
        std::fs::remove_dir_all(dist)?;
        Ok(())
    }

    #[tokio::test]
    async fn cors_preflight_allowed_origin_gets_headers() -> Result<()> {
        let (app, _pool, _tokens) = test_app_with_cors(vec![
            "https://app.example.com".to_owned(),
            "http://127.0.0.1:5173".to_owned(),
        ])
        .await?;
        let response = preflight(app.clone(), "https://app.example.com").await;
        assert_eq!(response.status(), StatusCode::OK);
        let headers = response.headers();
        assert_eq!(
            headers
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .and_then(|value| value.to_str().ok()),
            Some("https://app.example.com")
        );
        let methods = headers
            .get(header::ACCESS_CONTROL_ALLOW_METHODS)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default();
        assert!(methods.contains("GET"), "methods: {methods}");
        assert!(methods.contains("POST"), "methods: {methods}");
        assert!(methods.contains("PATCH"), "methods: {methods}");
        let allowed_headers = headers
            .get(header::ACCESS_CONTROL_ALLOW_HEADERS)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default();
        assert!(
            allowed_headers
                .to_ascii_lowercase()
                .contains("authorization"),
            "headers: {allowed_headers}"
        );
        assert!(
            allowed_headers
                .to_ascii_lowercase()
                .contains("content-type"),
            "headers: {allowed_headers}"
        );
        assert!(headers
            .get(header::ACCESS_CONTROL_ALLOW_CREDENTIALS)
            .is_none());
        Ok(())
    }

    #[tokio::test]
    async fn cors_preflight_disallowed_origin_gets_no_allow_origin() -> Result<()> {
        let (app, _pool, _tokens) =
            test_app_with_cors(vec!["https://app.example.com".to_owned()]).await?;
        let response = preflight(app.clone(), "https://evil.example.com").await;
        assert!(response
            .headers()
            .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .is_none());
        Ok(())
    }

    #[tokio::test]
    async fn cors_cross_origin_get_carries_allow_origin() -> Result<()> {
        let (app, _pool, tokens) =
            test_app_with_cors(vec!["https://app.example.com".to_owned()]).await?;
        let response = app
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/me")
                    .header(header::ORIGIN, "https://app.example.com")
                    .header(header::AUTHORIZATION, ["Bearer ", &tokens.read_a].concat())
                    .body(Body::empty())
                    .expect("test request is valid"),
            )
            .await
            .expect("router response");
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response
                .headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .and_then(|value| value.to_str().ok()),
            Some("https://app.example.com")
        );
        Ok(())
    }

    /// Bug préprod 24/12, vrai parcours dossier v2 : une
    /// collection facultative illisible est représentée vide et
    /// le dossier reste PENDING_HITL ; une collection
    /// indispensable illisible (`lines`,
    /// `quality.field_confidence`) entre en tri BLOCKED avec
    /// chemin et motif, sans écriture ni tâche approuvable,
    /// zéro POSTED. Aucune erreur Serde « expected a sequence ».
    #[tokio::test]
    async fn v2_unreadable_collection_optional_pending_indispensable_blocked() -> Result<()> {
        let catalog = r#"{"schema_version":1,"verified":true,"verification_note":"fixture only","accounts":[
            {"code":"604","label":"Achats fictifs","class":6,"normal_balance":"DEBIT","system":"NORMAL","is_postable":true,"source":{"page":"1"}}
            ]}"#;
        let payload = |number: &str, path: &str| {
            let mut payload = v2_fixture("invoice");
            payload["country_code_detected"] = json!("CI");
            payload["document"]["number"] = json!(number);
            payload["document"]["issue_date"] = json!("2026-06-15");
            payload["document"]["due_date"] = json!("2026-07-15");
            payload["quality"]["overall_confidence_bp"] = json!(10000);
            if number.contains("ALTERED") {
                // Warning brut bloquant, collection ensuite marquée
                // illisible : vidée au normalisé, refus dur conservé.
                payload["quality"]["flags"] = json!(["SUSPECTED_ALTERED"]);
            }
            payload["quality"]["field_confidence"]
                .as_array_mut()
                .unwrap()
                .push(json!({
                    "field_path": path,
                    "confidence_bp": 0,
                    "status": "UNREADABLE",
                }));
            payload
        };

        for (number, path, expected_status) in [
            (
                "F-CI-COLL-OPT",
                "parties.supplier.tax_identifiers",
                "PENDING_HITL",
            ),
            ("F-CI-COLL-LINES", "lines", "BLOCKED"),
            ("F-CI-COLL-CONF", "quality.field_confidence", "BLOCKED"),
            // quality.flags vide illisible : facultatif non bloquant.
            ("F-CI-COLL-FLAGS-EMPTY", "quality.flags", "PENDING_HITL"),
            // Warning brut bloquant perdu par le vidage : refus dur.
            ("F-CI-COLL-FLAGS-ALTERED", "quality.flags", "BLOCKED"),
        ] {
            let storage_dir = test_storage_dir();
            let mut ingestion = invoice_ingestion(storage_dir.clone());
            ingestion.gemini = Arc::new(MockGemini {
                response: payload(number, path).to_string(),
            });
            ingestion.entry_stage = Arc::new(suggestion_stage_with_choice(
                "CI",
                catalog,
                "604",
                Some("604"),
                10_000,
            )?);
            let ingestion =
                ingestion.with_extraction_version(crate::ingestion::ExtractionVersion::V2);
            let (app, pool, tokens) =
                test_app_with_ingestion_and_cors(Some(ingestion), Vec::new(), None).await?;
            let (status, value) = upload(
                app.clone(),
                &tokens.a,
                "/documents",
                "application/pdf",
                format!("%PDF-1.4 facture fictive collection {path}").into_bytes(),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "{path} : {value}");
            let document = &value["document"];
            assert_eq!(document["status"], expected_status, "{path} : {document}");
            let document_id = document["id"].as_str().expect("doc").to_owned();
            // Normalisé persisté : collection vide, jamais null ;
            // statut illisible conservé en flag chemin + motif.
            let normalized: String = sqlx::query_scalar(
                "SELECT normalized_json FROM extraction_normalized_v2 \
                 WHERE tenant_id='tenant-a'",
            )
            .fetch_one(&pool)
            .await?;
            let normalized: Value = serde_json::from_str(&normalized)?;
            let emptied = match path {
                "parties.supplier.tax_identifiers" => {
                    &normalized["extraction"]["parties"]["supplier"]["tax_identifiers"]
                }
                "lines" => &normalized["extraction"]["lines"],
                "quality.flags" => &normalized["extraction"]["quality"]["flags"],
                _ => &normalized["extraction"]["quality"]["field_confidence"],
            };
            assert_eq!(emptied, &json!([]), "{path} vide au normalisé");
            assert!(
                normalized["validation"]["flags"]
                    .as_array()
                    .is_some_and(|flags| flags.iter().any(|flag| {
                        flag["code"] == "UNREADABLE_VALUE" && flag["field_path"] == path
                    })),
                "flag {path} : {normalized}"
            );
            let counts: (i64, i64, i64) = sqlx::query_as(
                "SELECT (SELECT COUNT(*) FROM journal_entries WHERE tenant_id='tenant-a' AND document_id=$1), \
                        (SELECT COUNT(*) FROM journal_entries WHERE tenant_id='tenant-a' AND document_id=$1 AND status='POSTED'), \
                        (SELECT COUNT(*) FROM proposal_blocked_cases WHERE tenant_id='tenant-a' AND document_id=$1)",
            )
            .bind(&document_id)
            .fetch_one(&pool)
            .await?;
            if expected_status == "PENDING_HITL" {
                assert_eq!(counts, (1, 0, 0), "facultative : {path}");
                assert_eq!(document["entry_proposal"]["status"], "PROPOSED");
            } else {
                assert_eq!(counts, (0, 0, 1), "indispensable : {path}");
                // Chemin et motif conservés sur le dossier
                // (vérifiés dans le détail ci-dessous).
                // Détail BLOCKED via API, approbation refusée.
                let case_id: String = sqlx::query_scalar(
                    "SELECT id FROM proposal_blocked_cases \
                     WHERE tenant_id='tenant-a' AND document_id=$1",
                )
                .bind(&document_id)
                .fetch_one(&pool)
                .await?;
                let (status, detail) =
                    fetch_json(app.clone(), &tokens.a, &format!("/hitl/{case_id}")).await;
                assert_eq!(status, StatusCode::OK, "{detail}");
                assert_eq!(detail["task"]["status"], "BLOCKED");
                assert!(
                    detail["reasons"].as_array().is_some_and(|reasons| {
                        reasons.iter().any(|reason| {
                            reason["detail"]["message"].as_str().is_some_and(|message| {
                                if number.contains("ALTERED") {
                                    message.contains("SUSPECTED_ALTERED")
                                } else {
                                    message.contains(&format!("UNREADABLE_VALUE:{path}"))
                                }
                            })
                        })
                    }),
                    "motif {path} : {detail}"
                );
                // Rejeu explicite sans suggestion persistée :
                // réévalué, toujours BLOCKED, rien créé.
                let (status, replay) = fetch_json_req(
                    app.clone(),
                    &tokens.a,
                    "POST",
                    &format!("/hitl/{case_id}/replay"),
                    "",
                )
                .await?;
                assert_eq!(status, StatusCode::OK, "rejeu {path} : {replay}");
                assert_eq!(replay["status"], "BLOCKED", "rejeu {path} : {replay}");
                assert_eq!(replay["hard_block"], true, "rejeu {path} : {replay}");
                let (status, approved) = fetch_json_req(
                    app.clone(),
                    &tokens.a,
                    "POST",
                    &format!("/hitl/{case_id}/approve"),
                    r#"{"note":"tentative approbation BLOCKED"}"#,
                )
                .await?;
                assert_eq!(
                    status,
                    StatusCode::CONFLICT,
                    "BLOCKED jamais approuvable {path} : {approved}"
                );
            }
            std::fs::remove_dir_all(storage_dir)?;
        }
        Ok(())
    }

    // --- #176 : canal WhatsApp (intake + pièces reçues) ---

    const WHATSAPP_TEST_SECRET: &str = "secret-intake-fictif-32-octets-minimum";

    async fn whatsapp_app(
        ingestion: Option<Ingestion>,
        max_per_hour: i64,
    ) -> Result<(Router, AnyPool, TestTokens)> {
        let (_app, pool, tokens, state) = test_app_with_ingestion_state(ingestion).await?;
        let state = state.with_whatsapp_intake(WhatsAppIntakeConfig::new(
            true,
            Some(WHATSAPP_TEST_SECRET.as_bytes().to_vec()),
            max_per_hour,
        )?);
        Ok((router(state), pool, tokens))
    }

    #[allow(clippy::too_many_arguments)]
    async fn intake(
        app: Router,
        tenant_id: &str,
        secret: Option<&str>,
        sender: Option<&str>,
        message_id: Option<&str>,
        received_at: Option<&str>,
        mime_type: &str,
        body: Vec<u8>,
    ) -> (StatusCode, Value) {
        let mut builder = Request::builder()
            .method("POST")
            .uri(format!("/intake/whatsapp/{tenant_id}"))
            .header(header::CONTENT_TYPE, mime_type);
        if let Some(secret) = secret {
            builder = builder.header("x-intake-secret", secret);
        }
        if let Some(sender) = sender {
            builder = builder.header("x-intake-sender", sender);
        }
        if let Some(message_id) = message_id {
            builder = builder.header("x-intake-message-id", message_id);
        }
        if let Some(received_at) = received_at {
            builder = builder.header("x-intake-received-at", received_at);
        }
        let response = app
            .oneshot(builder.body(Body::from(body)).expect("intake request"))
            .await
            .expect("router response");
        let status = response.status();
        let value: Value = serde_json::from_slice(
            &to_bytes(response.into_body(), usize::MAX)
                .await
                .expect("response body"),
        )
        .expect("response is JSON");
        (status, value)
    }

    async fn wait_for_count(pool: &AnyPool, sql: &str, bind: &str, expected: i64) -> Result<()> {
        for _ in 0..200 {
            let count: i64 = sqlx::query_scalar(sql).bind(bind).fetch_one(pool).await?;
            if count == expected {
                return Ok(());
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        let count: i64 = sqlx::query_scalar(sql).bind(bind).fetch_one(pool).await?;
        anyhow::bail!("compte attendu {expected}, obtenu {count} : {sql}");
    }

    #[tokio::test]
    async fn whatsapp_intake_flag_closed_and_bad_secret_create_nothing() -> Result<()> {
        let storage_dir = test_storage_dir();
        // Flag fermé par défaut : 503 stable, aucun document.
        let (app, pool, _tokens) =
            test_app_with_ingestion(Some(invoice_ingestion(storage_dir.clone()))).await?;
        let (status, value) = intake(
            app,
            "tenant-a",
            Some(WHATSAPP_TEST_SECRET),
            Some("+22890000000"),
            Some("wamid.fictif-1"),
            None,
            "application/pdf",
            b"%PDF-1.4 whatsapp ferme".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{value}");
        assert_eq!(value["error"], "WHATSAPP_INTAKE_DISABLED");
        let whatsapp_docs: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM source_documents WHERE channel = 'WHATSAPP'")
                .fetch_one(&pool)
                .await?;
        assert_eq!(whatsapp_docs, 0);
        assert!(!storage_dir.join("tenant-a").exists());

        // Flag ouvert : secret absent ou faux = même 401, rien en
        // base, et le tenant inconnu ne se révèle qu'après le secret.
        let (app, pool, _tokens) =
            whatsapp_app(Some(invoice_ingestion(storage_dir.clone())), 60).await?;
        for secret in [None, Some("mauvais-secret-fictif-32-octets-min")] {
            let (status, value) = intake(
                app.clone(),
                "tenant-inconnu",
                secret,
                Some("+22890000000"),
                Some("wamid.fictif-2"),
                None,
                "application/pdf",
                b"%PDF-1.4 whatsapp secret".to_vec(),
            )
            .await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{value}");
            assert_eq!(value["error"], "INTAKE_UNAUTHORIZED");
        }
        let (status, value) = intake(
            app,
            "tenant-inconnu",
            Some(WHATSAPP_TEST_SECRET),
            Some("+22890000000"),
            Some("wamid.fictif-3"),
            None,
            "application/pdf",
            b"%PDF-1.4 whatsapp secret".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{value}");
        assert_eq!(value["error"], "TENANT_NOT_FOUND");
        let whatsapp_docs: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM source_documents WHERE channel = 'WHATSAPP'")
                .fetch_one(&pool)
                .await?;
        assert_eq!(whatsapp_docs, 0);
        let audits: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM audit_log WHERE action = 'DOCUMENT_RECEIVED'")
                .fetch_one(&pool)
                .await?;
        assert_eq!(audits, 0);
        let _ = std::fs::remove_dir_all(storage_dir);
        Ok(())
    }

    #[tokio::test]
    async fn whatsapp_intake_rejects_invalid_requests_with_stable_codes() -> Result<()> {
        let storage_dir = test_storage_dir();
        let (app, pool, _tokens) =
            whatsapp_app(Some(invoice_ingestion(storage_dir.clone())), 60).await?;
        type IntakeCase = (
            Option<&'static str>,
            Option<&'static str>,
            Option<&'static str>,
            &'static str,
            Vec<u8>,
            StatusCode,
            &'static str,
        );
        let cases: Vec<IntakeCase> = vec![
            // Corps vide.
            (
                Some("+22890000000"),
                Some("wamid.vide"),
                None,
                "application/pdf",
                Vec::new(),
                StatusCode::BAD_REQUEST,
                "uploaded file is empty",
            ),
            // Type refusé.
            (
                Some("+22890000000"),
                Some("wamid.texte"),
                None,
                "text/plain",
                b"bonjour".to_vec(),
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "UNSUPPORTED_MEDIA_TYPE",
            ),
            // Expéditeur manquant puis invalide (non E.164).
            (
                None,
                Some("wamid.sans-expediteur"),
                None,
                "application/pdf",
                b"%PDF-1.4 x".to_vec(),
                StatusCode::BAD_REQUEST,
                "INVALID_INTAKE_REQUEST",
            ),
            (
                Some("090000000"),
                Some("wamid.expediteur-invalide"),
                None,
                "application/pdf",
                b"%PDF-1.4 x".to_vec(),
                StatusCode::BAD_REQUEST,
                "INVALID_INTAKE_REQUEST",
            ),
            // Identifiant de message manquant.
            (
                Some("+22890000000"),
                None,
                None,
                "application/pdf",
                b"%PDF-1.4 x".to_vec(),
                StatusCode::BAD_REQUEST,
                "INVALID_INTAKE_REQUEST",
            ),
            // Date de réception illisible.
            (
                Some("+22890000000"),
                Some("wamid.date"),
                Some("hier soir"),
                "application/pdf",
                b"%PDF-1.4 x".to_vec(),
                StatusCode::BAD_REQUEST,
                "INVALID_INTAKE_REQUEST",
            ),
            // 21 Mio : trop gros.
            (
                Some("+22890000000"),
                Some("wamid.gros"),
                None,
                "application/pdf",
                vec![b'x'; 21 * 1024 * 1024],
                StatusCode::PAYLOAD_TOO_LARGE,
                "PAYLOAD_TOO_LARGE",
            ),
        ];
        for (sender, message_id, received_at, mime, body, expected_status, expected_error) in cases
        {
            let (status, value) = intake(
                app.clone(),
                "tenant-a",
                Some(WHATSAPP_TEST_SECRET),
                sender,
                message_id,
                received_at,
                mime,
                body,
            )
            .await;
            assert_eq!(status, expected_status, "{value}");
            assert_eq!(value["error"], expected_error, "{value}");
        }
        // Identifiant de message trop long (> 128).
        let long_id = "w".repeat(129);
        let (status, value) = intake(
            app,
            "tenant-a",
            Some(WHATSAPP_TEST_SECRET),
            Some("+22890000000"),
            Some(&long_id),
            None,
            "application/pdf",
            b"%PDF-1.4 x".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{value}");
        assert_eq!(value["error"], "INVALID_INTAKE_REQUEST");
        let whatsapp_docs: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM source_documents WHERE channel = 'WHATSAPP'")
                .fetch_one(&pool)
                .await?;
        assert_eq!(whatsapp_docs, 0);
        let _ = std::fs::remove_dir_all(storage_dir);
        Ok(())
    }

    #[tokio::test]
    async fn whatsapp_invoice_reaches_hitl_duplicate_acked_and_listed() -> Result<()> {
        let storage_dir = test_storage_dir();
        let (app, pool, tokens) =
            whatsapp_app(Some(invoice_ingestion(storage_dir.clone())), 60).await?;
        // Les documents seedés ne doivent pas masquer l'ordre réel.
        sqlx::query("UPDATE source_documents SET received_at = '2020-01-01T00:00:00Z'")
            .execute(&pool)
            .await?;
        // Un import manuel d'abord : sender null dans la liste.
        let (status, imported) = upload(
            app.clone(),
            &tokens.a,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 import manuel 176".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{imported}");
        let imported_id = imported["document"]["id"].as_str().unwrap().to_owned();

        let bytes = b"%PDF-1.4 facture whatsapp 176".to_vec();
        let (status, value) = intake(
            app.clone(),
            "tenant-a",
            Some(WHATSAPP_TEST_SECRET),
            Some("+22890000000"),
            Some("wamid.fictif-facture"),
            Some("2026-12-27T17:54:45+01:00"),
            "application/pdf",
            bytes.clone(),
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{value}");
        assert_eq!(value["channel"], "WHATSAPP");
        assert_eq!(value["duplicate"], false);
        let document_id = value["document_id"].as_str().unwrap().to_owned();

        // Pipeline après la réponse : une seule tâche HITL.
        wait_for_count(
            &pool,
            "SELECT COUNT(*) FROM hitl_tasks WHERE document_id = $1",
            &document_id,
            1,
        )
        .await?;
        let row = sqlx::query(
            "SELECT channel, storage_uri, received_at, doc_type FROM source_documents \
             WHERE id = $1",
        )
        .bind(&document_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(row.try_get::<String, _>("channel")?, "WHATSAPP");
        assert_eq!(
            row.try_get::<String, _>("received_at")?,
            "2026-12-27T16:54:45Z",
            "reçu normalisé en UTC"
        );
        let storage_uri: String = row.try_get("storage_uri")?;
        assert_eq!(
            std::fs::read(storage_dir.join(&storage_uri))?,
            bytes,
            "fichier sous STORAGE_DIR/<tenant>/<sha256>"
        );
        let steps: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM ingestion_steps WHERE document_id = $1")
                .bind(&document_id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(steps, 4);
        let audit = sqlx::query(
            "SELECT actor, detail_json FROM audit_log \
             WHERE action = 'DOCUMENT_RECEIVED' AND entity_id = $1",
        )
        .bind(&document_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(
            audit.try_get::<String, _>("actor")?,
            "system:whatsapp-intake"
        );
        let detail: String = audit.try_get("detail_json")?;
        let detail: Value = serde_json::from_str(&detail)?;
        assert_eq!(detail["channel"], "WHATSAPP");
        assert_eq!(detail["sender"], "+22890000000");
        assert_eq!(detail["provider_message_id"], "wamid.fictif-facture");
        assert_eq!(detail["received_at"], "2026-12-27T16:54:45Z");
        assert!(
            !detail.to_string().contains(WHATSAPP_TEST_SECRET),
            "aucun secret dans l'audit"
        );

        // Renvoi du connecteur : acquitté, même document, rien en plus.
        let (status, value) = intake(
            app.clone(),
            "tenant-a",
            Some(WHATSAPP_TEST_SECRET),
            Some("+22890000000"),
            Some("wamid.fictif-facture-renvoi"),
            None,
            "application/pdf",
            bytes.clone(),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{value}");
        assert_eq!(value["duplicate"], true);
        assert_eq!(value["document_id"], document_id);
        let docs: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM source_documents WHERE tenant_id = 'tenant-a' AND channel = 'WHATSAPP'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(docs, 1);
        let audits: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM audit_log WHERE action = 'DOCUMENT_RECEIVED'")
                .fetch_one(&pool)
                .await?;
        assert_eq!(audits, 1);
        let tasks: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM hitl_tasks WHERE document_id = $1")
                .bind(&document_id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(tasks, 1);

        // Doublon inter-canal, sens import -> WhatsApp : le canal
        // existant (UPLOAD) n'est pas modifié, aucun audit ajouté.
        let (status, value) = intake(
            app.clone(),
            "tenant-a",
            Some(WHATSAPP_TEST_SECRET),
            Some("+22890000000"),
            Some("wamid.fictif-doublon-import"),
            None,
            "application/pdf",
            b"%PDF-1.4 import manuel 176".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{value}");
        assert_eq!(value["duplicate"], true);
        assert_eq!(value["document_id"], imported_id);
        let channel: String =
            sqlx::query_scalar("SELECT channel FROM source_documents WHERE id = $1")
                .bind(&imported_id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(channel, "UPLOAD");

        // Liste : scope read, récent -> ancien, sender WhatsApp /
        // null import, champs exacts.
        let (status, list) = fetch_json(
            app.clone(),
            &tokens.read_a,
            "/tenants/tenant-a/documents?limit=50",
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{list}");
        let documents = list["documents"].as_array().unwrap();
        let whatsapp = documents
            .iter()
            .find(|doc| doc["id"] == document_id)
            .expect("pièce WhatsApp listée");
        assert_eq!(whatsapp["channel"], "WHATSAPP");
        assert_eq!(whatsapp["sender"], "+22890000000");
        assert_eq!(whatsapp["mime_type"], "application/pdf");
        assert_eq!(whatsapp["status"], "PENDING_HITL");
        let mut keys: Vec<&str> = whatsapp
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "channel",
                "complexity",
                "doc_type",
                "error_message",
                "financial_account_id",
                "id",
                "mime_type",
                "received_at",
                "sender",
                "statement_lines_count",
                "status",
            ]
        );
        let imported_row = documents
            .iter()
            .find(|doc| doc["id"] == imported_id)
            .expect("import listé");
        assert_eq!(imported_row["channel"], "UPLOAD");
        assert_eq!(imported_row["sender"], Value::Null);
        let received: Vec<&str> = documents
            .iter()
            .map(|doc| doc["received_at"].as_str().unwrap())
            .collect();
        let mut sorted = received.clone();
        sorted.sort_unstable_by(|a, b| b.cmp(a));
        assert_eq!(received, sorted, "du plus récent au plus ancien");
        // Filtre canal.
        let (status, filtered) = fetch_json(
            app.clone(),
            &tokens.read_a,
            "/tenants/tenant-a/documents?limit=50&channel=WHATSAPP",
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{filtered}");
        assert!(filtered["documents"]
            .as_array()
            .unwrap()
            .iter()
            .all(|doc| doc["channel"] == "WHATSAPP"));
        // Autre tenant : 403. Scope hitl seul : 403.
        let (status, _) = fetch_json(app.clone(), &tokens.b, "/tenants/tenant-a/documents").await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let hitl_token = "jeton-hitl-seul-176";
        sqlx::query(
            "INSERT INTO api_tokens (id, tenant_id, actor, token_hash, scopes, created_at) \
             VALUES ('token-hitl-176', 'tenant-a', 'hitl-seul', $1, 'hitl', 'now')",
        )
        .bind(hash_token(&tokens.hash_key, hitl_token)?)
        .execute(&pool)
        .await?;
        let (status, _) = fetch_json(app, hitl_token, "/tenants/tenant-a/documents").await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let _ = std::fs::remove_dir_all(storage_dir);
        Ok(())
    }

    #[tokio::test]
    async fn whatsapp_statement_deferred_then_resume_attaches_account() -> Result<()> {
        let storage_dir = test_storage_dir();
        let (app, pool, tokens) =
            whatsapp_app(Some(statement_ingestion(storage_dir.clone())), 60).await?;
        insert_two_financial_accounts(&pool).await?;
        let (status, value) = intake(
            app.clone(),
            "tenant-a",
            Some(WHATSAPP_TEST_SECRET),
            Some("+22890000001"),
            Some("wamid.fictif-releve"),
            None,
            "application/pdf",
            b"%PDF-1.4 releve whatsapp 176".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{value}");
        let document_id = value["document_id"].as_str().unwrap().to_owned();
        // STATEMENT_LINES différé sans compte : aucune ligne, aucune
        // écriture, document « à rattacher » dans la liste.
        wait_for_count(
            &pool,
            "SELECT COUNT(*) FROM ingestion_steps \
             WHERE document_id = $1 AND step = 'STATEMENT_LINES' AND status = 'FAILED'",
            &document_id,
            1,
        )
        .await?;
        let lines: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM statement_lines WHERE document_id = $1")
                .bind(&document_id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(lines, 0);
        let entries: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM journal_entries WHERE document_id = $1")
                .bind(&document_id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(entries, 0);
        let (status, list) = fetch_json(
            app.clone(),
            &tokens.read_a,
            "/tenants/tenant-a/documents?limit=50&channel=WHATSAPP",
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{list}");
        let document = &list["documents"][0];
        assert_eq!(document["id"], document_id);
        assert_eq!(document["doc_type"], "BANK_STATEMENT");
        assert_eq!(document["financial_account_id"], Value::Null);
        assert_eq!(document["statement_lines_count"], 0);
        assert_eq!(document["sender"], "+22890000001");

        // Rattachement par la route existante, puis relecture.
        let (status, resumed) = fetch_json_req(
            app.clone(),
            &tokens.a,
            "POST",
            &format!("/documents/{document_id}/resume?financial_account_id=fa-a"),
            "",
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{resumed}");
        assert_eq!(resumed["document"]["statement_lines_count"], 1);
        let (status, list) = fetch_json(
            app,
            &tokens.read_a,
            "/tenants/tenant-a/documents?limit=50&channel=WHATSAPP",
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{list}");
        assert_eq!(list["documents"][0]["financial_account_id"], "fa-a");
        assert_eq!(list["documents"][0]["statement_lines_count"], 1);
        let _ = std::fs::remove_dir_all(storage_dir);
        Ok(())
    }

    #[tokio::test]
    async fn whatsapp_intake_quota_counts_all_channels_and_creates_nothing() -> Result<()> {
        let storage_dir = test_storage_dir();
        let (app, pool, tokens) =
            whatsapp_app(Some(invoice_ingestion(storage_dir.clone())), 2).await?;
        sqlx::query("UPDATE source_documents SET received_at = '2020-01-01T00:00:00Z'")
            .execute(&pool)
            .await?;
        // Un import manuel compte dans le quota (tous canaux).
        let (status, _) = upload(
            app.clone(),
            &tokens.a,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 quota import".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let (status, accepted) = intake(
            app.clone(),
            "tenant-a",
            Some(WHATSAPP_TEST_SECRET),
            Some("+22890000000"),
            Some("wamid.quota-1"),
            None,
            "application/pdf",
            b"%PDF-1.4 quota whatsapp 1".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{accepted}");
        // Quota atteint (2/2) : 429 stable, aucun document, aucun fichier.
        let refused_bytes = b"%PDF-1.4 quota whatsapp 2".to_vec();
        let (status, value) = intake(
            app.clone(),
            "tenant-a",
            Some(WHATSAPP_TEST_SECRET),
            Some("+22890000000"),
            Some("wamid.quota-2"),
            None,
            "application/pdf",
            refused_bytes.clone(),
        )
        .await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{value}");
        assert_eq!(value["error"], "INTAKE_RATE_LIMITED");
        let sha = ingestion::sha256_hex(&refused_bytes);
        let docs: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM source_documents WHERE sha256 = $1")
                .bind(&sha)
                .fetch_one(&pool)
                .await?;
        assert_eq!(docs, 0);
        assert!(!storage_dir.join("tenant-a").join(&sha).exists());
        // Un renvoi du document accepté reste acquitté quota plein.
        let (status, value) = intake(
            app,
            "tenant-a",
            Some(WHATSAPP_TEST_SECRET),
            Some("+22890000000"),
            Some("wamid.quota-1-renvoi"),
            None,
            "application/pdf",
            b"%PDF-1.4 quota whatsapp 1".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{value}");
        assert_eq!(value["duplicate"], true);
        assert_eq!(value["document_id"], accepted["document_id"]);
        let _ = std::fs::remove_dir_all(storage_dir);
        Ok(())
    }

    #[tokio::test]
    async fn whatsapp_intake_concurrent_quota_and_duplicate_single_winner() -> Result<()> {
        // Quota 1, deux pièces distinctes en parallèle : exactement
        // une acceptée, une refusée 429, un seul document.
        let storage_dir = test_storage_dir();
        let (app, pool, _tokens) =
            whatsapp_app(Some(invoice_ingestion(storage_dir.clone())), 1).await?;
        sqlx::query("UPDATE source_documents SET received_at = '2020-01-01T00:00:00Z'")
            .execute(&pool)
            .await?;
        let first = intake(
            app.clone(),
            "tenant-a",
            Some(WHATSAPP_TEST_SECRET),
            Some("+22890000000"),
            Some("wamid.concurrence-a"),
            None,
            "application/pdf",
            b"%PDF-1.4 concurrence quota a".to_vec(),
        );
        let second = intake(
            app,
            "tenant-a",
            Some(WHATSAPP_TEST_SECRET),
            Some("+22890000000"),
            Some("wamid.concurrence-b"),
            None,
            "application/pdf",
            b"%PDF-1.4 concurrence quota b".to_vec(),
        );
        let ((status_a, _), (status_b, _)) = tokio::join!(first, second);
        let mut statuses = vec![status_a, status_b];
        statuses.sort();
        assert_eq!(
            statuses,
            vec![StatusCode::ACCEPTED, StatusCode::TOO_MANY_REQUESTS]
        );
        let docs: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM source_documents WHERE channel = 'WHATSAPP'")
                .fetch_one(&pool)
                .await?;
        assert_eq!(docs, 1);
        let _ = std::fs::remove_dir_all(&storage_dir);

        // Mêmes octets en parallèle (unicité réelle du schéma) :
        // un 202, un acquittement doublon 200, même identifiant,
        // un document, un audit, une tâche HITL.
        let storage_dir = test_storage_dir();
        let (app, pool, _tokens) =
            whatsapp_app(Some(invoice_ingestion(storage_dir.clone())), 60).await?;
        sqlx::raw_sql(
            "CREATE UNIQUE INDEX uq_test_source_documents_tenant_sha \
             ON source_documents (tenant_id, sha256) WHERE sha256 <> ''",
        )
        .execute(&pool)
        .await?;
        let bytes = b"%PDF-1.4 concurrence doublon".to_vec();
        let first = intake(
            app.clone(),
            "tenant-a",
            Some(WHATSAPP_TEST_SECRET),
            Some("+22890000000"),
            Some("wamid.concurrence-doublon-a"),
            None,
            "application/pdf",
            bytes.clone(),
        );
        let second = intake(
            app,
            "tenant-a",
            Some(WHATSAPP_TEST_SECRET),
            Some("+22890000000"),
            Some("wamid.concurrence-doublon-b"),
            None,
            "application/pdf",
            bytes,
        );
        let ((status_a, value_a), (status_b, value_b)) = tokio::join!(first, second);
        let mut statuses = vec![status_a, status_b];
        statuses.sort();
        assert_eq!(statuses, vec![StatusCode::OK, StatusCode::ACCEPTED]);
        assert_eq!(value_a["document_id"], value_b["document_id"]);
        let document_id = value_a["document_id"].as_str().unwrap().to_owned();
        let docs: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM source_documents WHERE channel = 'WHATSAPP'")
                .fetch_one(&pool)
                .await?;
        assert_eq!(docs, 1);
        let audits: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM audit_log WHERE action = 'DOCUMENT_RECEIVED'")
                .fetch_one(&pool)
                .await?;
        assert_eq!(audits, 1);
        wait_for_count(
            &pool,
            "SELECT COUNT(*) FROM hitl_tasks WHERE document_id = $1",
            &document_id,
            1,
        )
        .await?;
        let tasks: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM hitl_tasks WHERE document_id = $1")
                .bind(&document_id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(tasks, 1);
        let _ = std::fs::remove_dir_all(storage_dir);
        Ok(())
    }

    #[tokio::test]
    async fn cors_disabled_by_default_no_allow_origin() -> Result<()> {
        let (app, _pool, _tokens) = test_app().await?;
        let response = preflight(app.clone(), "https://app.example.com").await;
        assert!(response
            .headers()
            .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .is_none());
        Ok(())
    }

    // --- #179 : connecteur Meta Cloud API (webhook signé) ---

    const META_APP_SECRET: &str = "app-secret-fictif-179";
    const META_VERIFY_TOKEN: &str = "verify-token-fictif-179-32-caracteres";
    const META_ACCESS_TOKEN: &str = "access-token-fictif-179";

    struct FakeMediaSource {
        calls: std::sync::Mutex<Vec<String>>,
        responses: std::sync::Mutex<
            std::collections::HashMap<
                String,
                std::collections::VecDeque<
                    Result<whatsapp_meta::MediaDownload, whatsapp_meta::MediaError>,
                >,
            >,
        >,
    }

    impl FakeMediaSource {
        fn new(
            responses: Vec<(
                &str,
                Vec<Result<whatsapp_meta::MediaDownload, whatsapp_meta::MediaError>>,
            )>,
        ) -> Arc<Self> {
            Arc::new(Self {
                calls: std::sync::Mutex::new(Vec::new()),
                responses: std::sync::Mutex::new(
                    responses
                        .into_iter()
                        .map(|(id, queue)| (id.to_owned(), queue.into()))
                        .collect(),
                ),
            })
        }

        fn calls(&self) -> Vec<String> {
            self.calls.lock().expect("calls").clone()
        }
    }

    impl whatsapp_meta::WhatsAppMediaSource for FakeMediaSource {
        fn fetch<'a>(
            &'a self,
            media_id: &'a str,
            access_token: &'a str,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<
                        Output = Result<whatsapp_meta::MediaDownload, whatsapp_meta::MediaError>,
                    > + Send
                    + 'a,
            >,
        > {
            assert_eq!(
                access_token, META_ACCESS_TOKEN,
                "Bearer transmis à la source"
            );
            self.calls.lock().expect("calls").push(media_id.to_owned());
            let response = self
                .responses
                .lock()
                .expect("responses")
                .get_mut(media_id)
                .and_then(std::collections::VecDeque::pop_front)
                .unwrap_or(Err(whatsapp_meta::MediaError::Definitive(
                    "MEDIA_NOT_SCRIPTED",
                )));
            Box::pin(async move { response })
        }
    }

    fn meta_b64(bytes: &[u8]) -> String {
        const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let value = chunk
                .iter()
                .fold(0u32, |acc, byte| (acc << 8) | u32::from(*byte))
                << (8 * (3 - chunk.len()));
            for index in 0..4 {
                if index <= chunk.len() {
                    out.push(ALPHABET[(value >> (18 - 6 * index)) as usize & 63] as char);
                } else {
                    out.push('=');
                }
            }
        }
        out
    }

    fn meta_download(bytes: &[u8], mime_type: &str) -> whatsapp_meta::MediaDownload {
        whatsapp_meta::MediaDownload {
            bytes: bytes.to_vec(),
            content_type: Some(mime_type.to_owned()),
            announced_mime_type: Some(mime_type.to_owned()),
            announced_sha256: Some(meta_b64(&<Sha256 as sha2::Digest>::digest(bytes))),
            announced_file_size: Some(bytes.len() as u64),
        }
    }

    fn meta_config(
        phone_number_id: Option<&str>,
        allowed_senders: Option<&str>,
    ) -> WhatsAppMetaConfig {
        parse_whatsapp_meta_config(|name| match name {
            "OHADA_WHATSAPP_META_ENABLED" => Some("true".to_owned()),
            "OHADA_WHATSAPP_META_APP_SECRET" => Some(META_APP_SECRET.to_owned()),
            "OHADA_WHATSAPP_META_VERIFY_TOKEN" => Some(META_VERIFY_TOKEN.to_owned()),
            "OHADA_WHATSAPP_META_ACCESS_TOKEN" => Some(META_ACCESS_TOKEN.to_owned()),
            "OHADA_WHATSAPP_META_TENANT_ID" => Some("tenant-a".to_owned()),
            "OHADA_WHATSAPP_INTAKE_SECRET" => Some(WHATSAPP_TEST_SECRET.to_owned()),
            "OHADA_WHATSAPP_META_PHONE_NUMBER_ID" => phone_number_id.map(str::to_owned),
            "OHADA_WHATSAPP_META_ALLOWED_SENDERS" => allowed_senders.map(str::to_owned),
            _ => None,
        })
        .expect("config Meta fictive")
    }

    async fn meta_app(
        ingestion: Option<Ingestion>,
        max_per_hour: i64,
        config: Option<WhatsAppMetaConfig>,
        source: Arc<FakeMediaSource>,
    ) -> Result<(Router, AnyPool)> {
        let (_app, pool, _tokens, state) = test_app_with_ingestion_state(ingestion).await?;
        // Les documents seedés ne comptent pas dans le quota horaire.
        sqlx::query("UPDATE source_documents SET received_at = '2020-01-01T00:00:00Z'")
            .execute(&pool)
            .await?;
        let mut state = state
            .with_whatsapp_intake(WhatsAppIntakeConfig::new(
                true,
                Some(WHATSAPP_TEST_SECRET.as_bytes().to_vec()),
                max_per_hour,
            )?)
            .with_whatsapp_meta_source(source);
        if let Some(config) = config {
            state = state.with_whatsapp_meta(config);
        }
        Ok((router(state), pool))
    }

    fn meta_now() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("horloge")
            .as_secs()
    }

    fn meta_message(
        wamid: &str,
        from: Option<&str>,
        kind: &str,
        media_id: &str,
        mime_type: &str,
        bytes: &[u8],
    ) -> Value {
        let mut message = json!({
            "id": wamid,
            "from_user_id": "bsuid-fictif",
            "timestamp": meta_now().to_string(),
            "type": kind,
        });
        if let Some(from) = from {
            message["from"] = json!(from);
        }
        message[kind] = json!({
            "id": media_id,
            "mime_type": mime_type,
            "sha256": meta_b64(&<Sha256 as sha2::Digest>::digest(bytes)),
        });
        message
    }

    fn meta_payload(messages: Vec<Value>, phone_number_id: &str) -> Vec<u8> {
        serde_json::to_vec(&json!({
            "object": "whatsapp_business_account",
            "entry": [{
                "id": "waba-fictif",
                "changes": [{
                    "field": "messages",
                    "value": {
                        "messaging_product": "whatsapp",
                        "metadata": {
                            "display_phone_number": "22890000001",
                            "phone_number_id": phone_number_id,
                        },
                        "messages": messages,
                    },
                }],
            }],
        }))
        .expect("payload")
    }

    fn meta_signature(body: &[u8]) -> String {
        let mut mac = Hmac::<Sha256>::new_from_slice(META_APP_SECRET.as_bytes()).expect("hmac");
        mac.update(body);
        let hex: String = mac
            .finalize()
            .into_bytes()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        format!("sha256={hex}")
    }

    async fn meta_post(
        app: Router,
        body: Vec<u8>,
        signature: Option<String>,
        content_type: &str,
    ) -> (StatusCode, HeaderMap, String) {
        let mut builder = Request::builder()
            .method("POST")
            .uri("/webhooks/whatsapp")
            .header(header::CONTENT_TYPE, content_type)
            .header(header::ORIGIN, "https://frontend.example");
        if let Some(signature) = signature {
            builder = builder.header("x-hub-signature-256", signature);
        }
        let response = app
            .oneshot(builder.body(Body::from(body)).expect("webhook request"))
            .await
            .expect("router response");
        let status = response.status();
        let headers = response.headers().clone();
        let text = String::from_utf8_lossy(
            &to_bytes(response.into_body(), usize::MAX)
                .await
                .expect("body"),
        )
        .into_owned();
        (status, headers, text)
    }

    async fn meta_signed_post(app: Router, body: Vec<u8>) -> (StatusCode, HeaderMap, String) {
        let signature = meta_signature(&body);
        meta_post(app, body, Some(signature), "application/json").await
    }

    async fn meta_docs(pool: &AnyPool) -> i64 {
        sqlx::query_scalar("SELECT COUNT(*) FROM source_documents WHERE channel = 'WHATSAPP'")
            .fetch_one(pool)
            .await
            .expect("compte documents")
    }

    #[tokio::test]
    async fn whatsapp_meta_verify_flag_closed_and_signature_gate() -> Result<()> {
        let storage_dir = test_storage_dir();
        // Flag fermé par défaut : routes montées, 503, aucun appel.
        let source = FakeMediaSource::new(vec![]);
        let (app, pool) = meta_app(
            Some(invoice_ingestion(storage_dir.clone())),
            60,
            None,
            source.clone(),
        )
        .await?;
        let body = meta_payload(vec![], "123456789");
        let (status, _, _) = meta_signed_post(app.clone(), body).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!(
                        "/webhooks/whatsapp?hub.mode=subscribe&hub.verify_token={META_VERIFY_TOKEN}&hub.challenge=abc123"
                    ))
                    .body(Body::empty())
                    .expect("get"),
            )
            .await
            .expect("router");
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(meta_docs(&pool).await, 0);
        assert!(source.calls().is_empty());

        // Flag ouvert : vérification GET exacte.
        let source = FakeMediaSource::new(vec![]);
        let (app, pool) = meta_app(
            Some(invoice_ingestion(storage_dir.clone())),
            60,
            Some(meta_config(None, None)),
            source.clone(),
        )
        .await?;
        let get = |uri: String| {
            let app = app.clone();
            async move {
                let response = app
                    .oneshot(
                        Request::builder()
                            .uri(uri)
                            .body(Body::empty())
                            .expect("get"),
                    )
                    .await
                    .expect("router");
                let status = response.status();
                let content_type = response
                    .headers()
                    .get(header::CONTENT_TYPE)
                    .and_then(|value| value.to_str().ok())
                    .unwrap_or_default()
                    .to_owned();
                let text = String::from_utf8_lossy(
                    &to_bytes(response.into_body(), usize::MAX)
                        .await
                        .expect("body"),
                )
                .into_owned();
                (status, content_type, text)
            }
        };
        let (status, content_type, text) = get(format!(
            "/webhooks/whatsapp?hub.mode=subscribe&hub.verify_token={META_VERIFY_TOKEN}&hub.challenge=challenge-fictif-42"
        ))
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(content_type, "text/plain");
        assert_eq!(
            text, "challenge-fictif-42",
            "challenge exactement, sans JSON"
        );
        let (status, _, _) = get(
            "/webhooks/whatsapp?hub.mode=subscribe&hub.verify_token=faux&hub.challenge=x"
                .to_owned(),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _, _) = get("/webhooks/whatsapp?hub.mode=subscribe".to_owned()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (status, _, _) = get(format!(
            "/webhooks/whatsapp?hub.mode=autre&hub.verify_token={META_VERIFY_TOKEN}&hub.challenge=x"
        ))
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        // Signature absente, fausse ou majuscule : 401, rien créé,
        // aucun téléchargement, aucun CORS, aucun secret en réponse.
        let bytes = b"%PDF-1.4 meta signature".to_vec();
        let body = meta_payload(
            vec![meta_message(
                "wamid.sig",
                Some("22890000000"),
                "document",
                "media-sig",
                "application/pdf",
                &bytes,
            )],
            "123456789",
        );
        for signature in [
            None,
            Some(
                "sha256=0000000000000000000000000000000000000000000000000000000000000000"
                    .to_owned(),
            ),
            Some(
                meta_signature(&body)
                    .to_uppercase()
                    .replace("SHA256=", "sha256="),
            ),
        ] {
            let (status, headers, text) =
                meta_post(app.clone(), body.clone(), signature, "application/json").await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{text}");
            assert!(headers.get(header::ACCESS_CONTROL_ALLOW_ORIGIN).is_none());
            assert!(!text.contains(META_APP_SECRET));
        }
        // Content-Type autre que JSON, signature valide : 400.
        let signature = meta_signature(&body);
        let (status, _, _) = meta_post(app.clone(), body, Some(signature), "text/plain").await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(meta_docs(&pool).await, 0);
        assert!(
            source.calls().is_empty(),
            "aucun téléchargement sans signature"
        );
        let _ = std::fs::remove_dir_all(storage_dir);
        Ok(())
    }

    #[tokio::test]
    async fn whatsapp_meta_ingests_multi_entry_duplicate_and_audit() -> Result<()> {
        let storage_dir = test_storage_dir();
        let pdf = b"%PDF-1.4 facture meta 179".to_vec();
        let jpeg = b"\xff\xd8\xff image meta 179".to_vec();
        let source = FakeMediaSource::new(vec![
            (
                "media-pdf",
                vec![
                    Ok(meta_download(&pdf, "application/pdf")),
                    Ok(meta_download(&pdf, "application/pdf")),
                ],
            ),
            (
                "media-jpeg",
                vec![
                    Ok(meta_download(&jpeg, "image/jpeg")),
                    Ok(meta_download(&jpeg, "image/jpeg")),
                ],
            ),
        ]);
        let (app, pool) = meta_app(
            Some(invoice_ingestion(storage_dir.clone())),
            60,
            Some(meta_config(Some("123456789"), None)),
            source.clone(),
        )
        .await?;
        // Deux entry, document + image + text + statuses : seuls les
        // deux médias sont ingérés, le reste ignoré sans 500.
        let payload = serde_json::to_vec(&json!({
            "object": "whatsapp_business_account",
            "entry": [
                {"id": "waba-1", "changes": [{"field": "messages", "value": {
                    "metadata": {"phone_number_id": "123456789"},
                    "messages": [
                        meta_message("wamid.pdf", Some("22890000000"), "document", "media-pdf", "application/pdf", &pdf),
                        {"id": "wamid.txt", "from": "22890000000", "timestamp": meta_now().to_string(),
                         "type": "text", "text": {"body": "bonjour"}},
                    ],
                    "statuses": [{"id": "wamid.pdf", "status": "delivered"}],
                }}]},
                {"id": "waba-2", "changes": [{"field": "messages", "value": {
                    "metadata": {"phone_number_id": "123456789"},
                    "messages": [
                        meta_message("wamid.jpeg", Some("22890000000"), "image", "media-jpeg", "image/jpeg", &jpeg),
                    ],
                }}]},
            ],
        }))?;
        let (status, _, text) = meta_signed_post(app.clone(), payload.clone()).await;
        assert_eq!(status, StatusCode::OK, "{text}");
        assert_eq!(text, r#"{"status":"ok"}"#, "réponse sans détail");
        assert_eq!(meta_docs(&pool).await, 2);
        assert_eq!(source.calls(), vec!["media-pdf", "media-jpeg"]);
        let rows = sqlx::query(
            "SELECT id, tenant_id, channel, mime_type, financial_account_id \
             FROM source_documents WHERE channel = 'WHATSAPP' ORDER BY mime_type",
        )
        .fetch_all(&pool)
        .await?;
        assert_eq!(rows.len(), 2);
        for row in &rows {
            assert_eq!(row.try_get::<String, _>("tenant_id")?, "tenant-a");
            assert_eq!(row.try_get::<String, _>("channel")?, "WHATSAPP");
            assert!(row
                .try_get::<Option<String>, _>("financial_account_id")?
                .is_none());
            let document_id: String = row.try_get("id")?;
            wait_for_count(
                &pool,
                "SELECT COUNT(*) FROM hitl_tasks WHERE document_id = $1",
                &document_id,
                1,
            )
            .await?;
        }
        let audit = sqlx::query(
            "SELECT detail_json FROM audit_log WHERE action = 'DOCUMENT_RECEIVED' \
             ORDER BY detail_json",
        )
        .fetch_all(&pool)
        .await?;
        assert_eq!(audit.len(), 2);
        let details: Vec<Value> = audit
            .iter()
            .map(|row| {
                serde_json::from_str(&row.try_get::<String, _>("detail_json").expect("detail"))
                    .expect("json")
            })
            .collect();
        assert!(details.iter().any(|detail| {
            detail["sender"] == "+22890000000"
                && detail["provider_message_id"] == "wamid.pdf"
                && detail["channel"] == "WHATSAPP"
        }));
        for detail in &details {
            let rendered = detail.to_string();
            assert!(!rendered.contains(META_APP_SECRET));
            assert!(!rendered.contains(META_ACCESS_TOKEN));
            assert!(!rendered.contains(WHATSAPP_TEST_SECRET));
        }
        // Renvoi Meta du même lot : 200, aucun doublon, aucun audit en plus.
        let (status, _, _) = meta_signed_post(app, payload).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(meta_docs(&pool).await, 2);
        let audits: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM audit_log WHERE action = 'DOCUMENT_RECEIVED'")
                .fetch_one(&pool)
                .await?;
        assert_eq!(audits, 2);
        let _ = std::fs::remove_dir_all(storage_dir);
        Ok(())
    }

    #[tokio::test]
    async fn whatsapp_meta_definitive_refusals_ack_200_without_download() -> Result<()> {
        let storage_dir = test_storage_dir();
        let bytes = b"%PDF-1.4 refus meta".to_vec();
        // Chaque cas : 200, rien en base, aucun téléchargement.
        let cases: Vec<(Option<WhatsAppMetaConfig>, Vec<u8>)> = vec![
            // BSUID seul, from absent.
            (
                Some(meta_config(None, None)),
                meta_payload(
                    vec![meta_message(
                        "wamid.bsuid",
                        None,
                        "document",
                        "m1",
                        "application/pdf",
                        &bytes,
                    )],
                    "123456789",
                ),
            ),
            // Expéditeur hors liste.
            (
                Some(meta_config(None, Some("+33612345678"))),
                meta_payload(
                    vec![meta_message(
                        "wamid.liste",
                        Some("22890000000"),
                        "document",
                        "m2",
                        "application/pdf",
                        &bytes,
                    )],
                    "123456789",
                ),
            ),
            // phone_number_id différent du configuré.
            (
                Some(meta_config(Some("999999999"), None)),
                meta_payload(
                    vec![meta_message(
                        "wamid.numero",
                        Some("22890000000"),
                        "document",
                        "m3",
                        "application/pdf",
                        &bytes,
                    )],
                    "123456789",
                ),
            ),
            // wamid trop long : jamais tronqué.
            (
                Some(meta_config(None, None)),
                meta_payload(
                    vec![meta_message(
                        &"w".repeat(129),
                        Some("22890000000"),
                        "document",
                        "m4",
                        "application/pdf",
                        &bytes,
                    )],
                    "123456789",
                ),
            ),
            // MIME hors liste (docx) annoncé par le webhook.
            (
                Some(meta_config(None, None)),
                meta_payload(
                    vec![meta_message(
                        "wamid.docx",
                        Some("22890000000"),
                        "document",
                        "m5",
                        "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                        &bytes,
                    )],
                    "123456789",
                ),
            ),
            // document absent du message.
            (
                Some(meta_config(None, None)),
                meta_payload(
                    vec![json!({"id": "wamid.sans-doc", "from": "22890000000",
                                "timestamp": meta_now().to_string(), "type": "document"})],
                    "123456789",
                ),
            ),
            // Payload d'essai / inconnu et JSON illisible signés : 200.
            (
                Some(meta_config(None, None)),
                br#"{"sample":true}"#.to_vec(),
            ),
            (Some(meta_config(None, None)), b"pas du json".to_vec()),
        ];
        for (config, body) in cases {
            let source = FakeMediaSource::new(vec![]);
            let (app, pool) = meta_app(
                Some(invoice_ingestion(storage_dir.clone())),
                60,
                config,
                source.clone(),
            )
            .await?;
            let (status, _, text) = meta_signed_post(app, body).await;
            assert_eq!(status, StatusCode::OK, "{text}");
            assert_eq!(meta_docs(&pool).await, 0);
            assert!(source.calls().is_empty(), "refus avant téléchargement");
        }
        let _ = std::fs::remove_dir_all(storage_dir);
        Ok(())
    }

    #[tokio::test]
    async fn whatsapp_meta_download_retry_transient_and_mismatch() -> Result<()> {
        let storage_dir = test_storage_dir();
        let bytes = b"%PDF-1.4 telechargement meta".to_vec();
        let payload = || {
            meta_payload(
                vec![meta_message(
                    "wamid.dl",
                    Some("22890000000"),
                    "document",
                    "media-dl",
                    "application/pdf",
                    &bytes,
                )],
                "123456789",
            )
        };
        // 404 puis succès : une nouvelle tentative, ingéré.
        let source = FakeMediaSource::new(vec![(
            "media-dl",
            vec![
                Err(whatsapp_meta::MediaError::NotFound),
                Ok(meta_download(&bytes, "application/pdf")),
            ],
        )]);
        let (app, pool) = meta_app(
            Some(invoice_ingestion(storage_dir.clone())),
            60,
            Some(meta_config(None, None)),
            source.clone(),
        )
        .await?;
        let (status, _, _) = meta_signed_post(app, payload()).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(meta_docs(&pool).await, 1);
        assert_eq!(
            source.calls().len(),
            2,
            "404 : une seule nouvelle tentative"
        );

        // 404 deux fois : abandon acquitté 200, rien en base.
        let source = FakeMediaSource::new(vec![(
            "media-dl",
            vec![
                Err(whatsapp_meta::MediaError::NotFound),
                Err(whatsapp_meta::MediaError::NotFound),
            ],
        )]);
        let (app, pool) = meta_app(
            Some(invoice_ingestion(storage_dir.clone())),
            60,
            Some(meta_config(None, None)),
            source.clone(),
        )
        .await?;
        let (status, _, _) = meta_signed_post(app, payload()).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(meta_docs(&pool).await, 0);
        assert_eq!(source.calls().len(), 2);

        // Transitoire (réseau/5xx/401 Graph) : 500, Meta réessaiera.
        let source = FakeMediaSource::new(vec![(
            "media-dl",
            vec![Err(whatsapp_meta::MediaError::Transient)],
        )]);
        let (app, pool) = meta_app(
            Some(invoice_ingestion(storage_dir.clone())),
            60,
            Some(meta_config(None, None)),
            source,
        )
        .await?;
        let (status, _, text) = meta_signed_post(app, payload()).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{text}");
        assert!(!text.contains("22890000000"), "aucun numéro en réponse");
        assert_eq!(meta_docs(&pool).await, 0);

        // Refus définitifs après téléchargement : 200, rien en base.
        let mut wrong_mime = meta_download(&bytes, "application/pdf");
        wrong_mime.content_type = Some("image/png".to_owned());
        let mut wrong_sha = meta_download(&bytes, "application/pdf");
        wrong_sha.announced_sha256 = Some(meta_b64(&[0u8; 32]));
        let mut too_large = meta_download(&bytes, "application/pdf");
        too_large.announced_file_size = Some(21 * 1024 * 1024);
        let mut refused_mime = meta_download(&bytes, "application/pdf");
        refused_mime.announced_mime_type = Some("text/plain".to_owned());
        for download in [wrong_mime, wrong_sha, too_large, refused_mime] {
            let source = FakeMediaSource::new(vec![("media-dl", vec![Ok(download)])]);
            let (app, pool) = meta_app(
                Some(invoice_ingestion(storage_dir.clone())),
                60,
                Some(meta_config(None, None)),
                source,
            )
            .await?;
            let (status, _, _) = meta_signed_post(app, payload()).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(meta_docs(&pool).await, 0);
        }
        let _ = std::fs::remove_dir_all(storage_dir);
        Ok(())
    }

    #[tokio::test]
    async fn whatsapp_meta_quota_500_body_limit_and_concurrent_duplicate() -> Result<()> {
        let storage_dir = test_storage_dir();
        // Quota intake dépassé : 500 (Meta réessaiera), aucun document en plus.
        let first = b"%PDF-1.4 quota meta 1".to_vec();
        let second = b"%PDF-1.4 quota meta 2".to_vec();
        let source = FakeMediaSource::new(vec![
            (
                "media-q1",
                vec![Ok(meta_download(&first, "application/pdf"))],
            ),
            (
                "media-q2",
                vec![Ok(meta_download(&second, "application/pdf"))],
            ),
        ]);
        let (app, pool) = meta_app(
            Some(invoice_ingestion(storage_dir.clone())),
            1,
            Some(meta_config(None, None)),
            source,
        )
        .await?;
        let (status, _, _) = meta_signed_post(
            app.clone(),
            meta_payload(
                vec![meta_message(
                    "wamid.q1",
                    Some("22890000000"),
                    "document",
                    "media-q1",
                    "application/pdf",
                    &first,
                )],
                "123456789",
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, _, _) = meta_signed_post(
            app,
            meta_payload(
                vec![meta_message(
                    "wamid.q2",
                    Some("22890000000"),
                    "document",
                    "media-q2",
                    "application/pdf",
                    &second,
                )],
                "123456789",
            ),
        )
        .await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "quota : 500");
        assert_eq!(meta_docs(&pool).await, 1);

        // Corps de 2,5 Mio accepté (plafond axum 2 Mio inapplicable
        // à cette route), au-delà de 4 Mio : 413.
        let bytes = b"%PDF-1.4 gros payload meta".to_vec();
        let source = FakeMediaSource::new(vec![(
            "media-big",
            vec![Ok(meta_download(&bytes, "application/pdf"))],
        )]);
        let (app, pool) = meta_app(
            Some(invoice_ingestion(storage_dir.clone())),
            60,
            Some(meta_config(None, None)),
            source,
        )
        .await?;
        let mut payload: Value = serde_json::from_slice(&meta_payload(
            vec![meta_message(
                "wamid.big",
                Some("22890000000"),
                "document",
                "media-big",
                "application/pdf",
                &bytes,
            )],
            "123456789",
        ))?;
        payload["pad"] = json!("x".repeat(2_500_000));
        let body = serde_json::to_vec(&payload)?;
        assert!(body.len() > 2 * 1024 * 1024 && body.len() < 4 * 1024 * 1024);
        let (status, _, text) = meta_signed_post(app.clone(), body).await;
        assert_eq!(status, StatusCode::OK, "{text}");
        assert_eq!(meta_docs(&pool).await, 1);
        payload["pad"] = json!("x".repeat(4_500_000));
        let body = serde_json::to_vec(&payload)?;
        let (status, _, _) = meta_signed_post(app, body).await;
        assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(meta_docs(&pool).await, 1);

        // Même message en parallèle : un document, un audit, deux 200.
        let bytes = b"%PDF-1.4 concurrence meta".to_vec();
        let source = FakeMediaSource::new(vec![(
            "media-conc",
            vec![
                Ok(meta_download(&bytes, "application/pdf")),
                Ok(meta_download(&bytes, "application/pdf")),
            ],
        )]);
        let (app, pool) = meta_app(
            Some(invoice_ingestion(storage_dir.clone())),
            60,
            Some(meta_config(None, None)),
            source,
        )
        .await?;
        let body = meta_payload(
            vec![meta_message(
                "wamid.conc",
                Some("22890000000"),
                "document",
                "media-conc",
                "application/pdf",
                &bytes,
            )],
            "123456789",
        );
        let first = meta_signed_post(app.clone(), body.clone());
        let second = meta_signed_post(app, body);
        let ((status_a, _, _), (status_b, _, _)) = tokio::join!(first, second);
        assert_eq!(status_a, StatusCode::OK);
        assert_eq!(status_b, StatusCode::OK);
        assert_eq!(meta_docs(&pool).await, 1);
        let audits: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM audit_log WHERE action = 'DOCUMENT_RECEIVED'")
                .fetch_one(&pool)
                .await?;
        assert_eq!(audits, 1);
        let _ = std::fs::remove_dir_all(storage_dir);
        Ok(())
    }

    #[tokio::test]
    async fn whatsapp_meta_startup_tenant_must_exist() -> Result<()> {
        let (_app, pool, _tokens, _state) = test_app_with_ingestion_state(None).await?;
        // Tenant configuré présent : démarrage accepté.
        ensure_whatsapp_meta_tenant(&pool, &meta_config(None, None)).await?;
        // Tenant inconnu : démarrage refusé, sans secret dans l'erreur.
        let unknown = parse_whatsapp_meta_config(|name| match name {
            "OHADA_WHATSAPP_META_TENANT_ID" => Some("tenant-inconnu".to_owned()),
            "OHADA_WHATSAPP_META_ENABLED" => Some("true".to_owned()),
            "OHADA_WHATSAPP_META_APP_SECRET" => Some(META_APP_SECRET.to_owned()),
            "OHADA_WHATSAPP_META_VERIFY_TOKEN" => Some(META_VERIFY_TOKEN.to_owned()),
            "OHADA_WHATSAPP_META_ACCESS_TOKEN" => Some(META_ACCESS_TOKEN.to_owned()),
            "OHADA_WHATSAPP_INTAKE_SECRET" => Some(WHATSAPP_TEST_SECRET.to_owned()),
            _ => None,
        })?;
        let error = ensure_whatsapp_meta_tenant(&pool, &unknown)
            .await
            .expect_err("tenant inconnu refusé");
        assert!(!error.to_string().contains(META_APP_SECRET));
        // Flag fermé : aucun contrôle.
        ensure_whatsapp_meta_tenant(&pool, &WhatsAppMetaConfig::disabled()).await?;
        Ok(())
    }

    // ---- #174 : route Wave, faux serveur local, vraies migrations ----

    struct WaveTokens {
        hitl_a: String,
        read_a: String,
        settings_a: String,
        hitl_b: String,
    }

    async fn wave_test_app(
        wave: WaveConfig,
    ) -> Result<(Router, AnyPool, WaveTokens, std::path::PathBuf)> {
        let path =
            std::env::temp_dir().join(format!("ohada-wave-route-{}.db", Uuid::new_v4().simple()));
        let database_url = format!("sqlite:{}", path.display());
        run_migrations(&database_url).await?;
        let pool = connect_database(&database_url).await?;
        sqlx::raw_sql(
            "INSERT INTO accounts (code, label, class, normal_balance, is_postable)
             VALUES ('552', 'Monnaie électronique', 5, 'DEBIT', 1),
                    ('521', 'Banques', 5, 'DEBIT', 1),
                    ('702', 'Ventes', 7, 'CREDIT', 1);
             INSERT INTO tenants (id, name, country_code, created_at)
             VALUES ('tenant-a', 'Cabinet A', 'CI', 'now'),
                    ('tenant-b', 'Cabinet B', 'TG', 'now');
             INSERT INTO journal_codes (tenant_id, code, label, kind)
             VALUES ('tenant-a', 'MM', 'Mobile Money', 'MOBILE_MONEY'),
                    ('tenant-a', 'BQ', 'Banque', 'BANK'),
                    ('tenant-b', 'MM', 'Mobile Money', 'MOBILE_MONEY');
             INSERT INTO financial_accounts
             (id, tenant_id, kind, label, mm_operator, ledger_account_code, journal_code, is_active, created_at)
             VALUES ('fa-wave-a', 'tenant-a', 'MOBILE_MONEY', 'Wave A', 'WAVE', '552', 'MM', 1, 'now'),
                    ('fa-wave-off', 'tenant-a', 'MOBILE_MONEY', 'Wave inactif', 'WAVE', '552', 'MM', 0, 'now'),
                    ('fa-bank-a', 'tenant-a', 'BANK', 'Banque A', NULL, '521', 'BQ', 1, 'now'),
                    ('fa-wave-b', 'tenant-b', 'MOBILE_MONEY', 'Wave B', 'WAVE', '552', 'MM', 1, 'now');",
        )
        .execute(&pool)
        .await?;
        let tokens = WaveTokens {
            hitl_a: Uuid::new_v4().simple().to_string(),
            read_a: Uuid::new_v4().simple().to_string(),
            settings_a: Uuid::new_v4().simple().to_string(),
            hitl_b: Uuid::new_v4().simple().to_string(),
        };
        let state = AppState::new(pool.clone(), Uuid::new_v4().to_string().into_bytes())?
            .with_wave_config(wave);
        state
            .bootstrap_tokens(vec![
                TenantCredential {
                    tenant_id: "tenant-a".to_owned(),
                    actor_id: "hitl-a".to_owned(),
                    token: tokens.hitl_a.clone(),
                    scopes: vec![ApiScope::Hitl],
                    country_code: None,
                },
                TenantCredential {
                    tenant_id: "tenant-a".to_owned(),
                    actor_id: "read-a".to_owned(),
                    token: tokens.read_a.clone(),
                    scopes: vec![ApiScope::Read],
                    country_code: None,
                },
                TenantCredential {
                    tenant_id: "tenant-a".to_owned(),
                    actor_id: "settings-a".to_owned(),
                    token: tokens.settings_a.clone(),
                    scopes: vec![ApiScope::Settings],
                    country_code: None,
                },
                TenantCredential {
                    tenant_id: "tenant-b".to_owned(),
                    actor_id: "hitl-b".to_owned(),
                    token: tokens.hitl_b.clone(),
                    scopes: vec![ApiScope::Hitl],
                    country_code: None,
                },
            ])
            .await?;
        Ok((router(state), pool, tokens, path))
    }

    /// Faux serveur Wave 127.0.0.1 : réponses scriptées par chemin,
    /// requêtes enregistrées. Aucune clé réelle, aucun appel externe.
    struct FakeWave {
        url: String,
        requests: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
        handle: tokio::task::JoinHandle<()>,
    }

    async fn fake_wave<F>(handler: F) -> Result<FakeWave>
    where
        F: Fn(&str) -> (u16, String, std::time::Duration) + Send + Sync + 'static,
    {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = requests.clone();
        let handler = std::sync::Arc::new(handler);
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let recorded = recorded.clone();
                let handler = handler.clone();
                tokio::spawn(async move {
                    let mut buffer = vec![0u8; 8192];
                    let read = socket.read(&mut buffer).await.unwrap_or(0);
                    let text = String::from_utf8_lossy(&buffer[..read]).into_owned();
                    let path = text
                        .lines()
                        .next()
                        .and_then(|line| line.split_whitespace().nth(1))
                        .unwrap_or_default()
                        .to_owned();
                    recorded
                        .lock()
                        .expect("requests lock")
                        .push(format!("{path}\n{text}"));
                    let (status, body, delay) = handler(&path);
                    if !delay.is_zero() {
                        tokio::time::sleep(delay).await;
                    }
                    let reason = if status == 200 { "OK" } else { "Error" };
                    let response = format!(
                        "HTTP/1.1 {status} {reason}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                });
            }
        });
        Ok(FakeWave {
            url: format!("http://{address}"),
            requests,
            handle,
        })
    }

    fn wave_page(items: &str, has_next: bool, cursor: Option<&str>) -> String {
        let cursor = cursor
            .map(|value| format!("\"{value}\""))
            .unwrap_or_else(|| "null".to_owned());
        format!(
            "{{\"items\":[{items}],\"page_info\":{{\"has_next_page\":{has_next},\"end_cursor\":{cursor}}}}}"
        )
    }

    async fn wave_post(
        app: Router,
        token: &str,
        tenant: &str,
        account: &str,
        from: &str,
        to: &str,
    ) -> (StatusCode, Value) {
        let response = request(
            app,
            token,
            "POST",
            &format!("/tenants/{tenant}/financial-accounts/{account}/wave-sync"),
            &json!({ "from_date": from, "to_date": to }).to_string(),
        )
        .await;
        let status = response.status();
        let value: Value = serde_json::from_slice(
            &to_bytes(response.into_body(), usize::MAX)
                .await
                .expect("body"),
        )
        .expect("json");
        (status, value)
    }

    #[tokio::test]
    async fn wave_route_flag_scopes_and_validation() -> Result<()> {
        // Flag fermé : 503 stable, aucun appel sortant, écran informé
        // via les réglages.
        let fake =
            fake_wave(|_| (200, wave_page("", false, None), std::time::Duration::ZERO)).await?;
        let (app, pool, tokens, path) = wave_test_app(WaveConfig::new(
            false,
            Some("cle-fictive-wave"),
            Some(&fake.url),
        ))
        .await?;
        let (status, value) = wave_post(
            app.clone(),
            &tokens.hitl_a,
            "tenant-a",
            "fa-wave-a",
            "2026-01-15",
            "2026-01-15",
        )
        .await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(value["error"], "WAVE_SYNC_DISABLED");
        assert!(
            fake.requests.lock().expect("lock").is_empty(),
            "aucun appel sortant flag fermé"
        );
        let response = request(
            app.clone(),
            &tokens.read_a,
            "GET",
            "/tenants/tenant-a/settings",
            "",
        )
        .await;
        let settings: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        assert_eq!(settings["wave_enabled"], false);
        assert_eq!(settings["wave_configured"], false);
        pool.close().await;
        let _ = std::fs::remove_file(&path);

        // Flag ouvert sans clé, puis sans URL : 503 distinct, aucun appel.
        for wave in [
            WaveConfig::new(true, None, Some(&fake.url)),
            WaveConfig::new(true, Some("cle-fictive-wave"), None),
        ] {
            let (app, pool, tokens, path) = wave_test_app(wave).await?;
            let (status, value) = wave_post(
                app.clone(),
                &tokens.hitl_a,
                "tenant-a",
                "fa-wave-a",
                "2026-01-15",
                "2026-01-15",
            )
            .await;
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(value["error"], "WAVE_SYNC_NOT_CONFIGURED");
            let response =
                request(app, &tokens.read_a, "GET", "/tenants/tenant-a/settings", "").await;
            let settings: Value =
                serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
            assert_eq!(settings["wave_enabled"], true);
            assert_eq!(settings["wave_configured"], false);
            pool.close().await;
            let _ = std::fs::remove_file(&path);
        }
        assert!(
            fake.requests.lock().expect("lock").is_empty(),
            "aucun appel sortant non configuré"
        );
        fake.handle.abort();

        // Flag ouvert et configuré : scopes, tenant, compte, pays, plage.
        let fake =
            fake_wave(|_| (200, wave_page("", false, None), std::time::Duration::ZERO)).await?;
        let (app, pool, tokens, path) = wave_test_app(WaveConfig::new(
            true,
            Some("cle-fictive-wave"),
            Some(&fake.url),
        ))
        .await?;
        for token in [&tokens.read_a, &tokens.settings_a] {
            let (status, _) = wave_post(
                app.clone(),
                token,
                "tenant-a",
                "fa-wave-a",
                "2026-01-15",
                "2026-01-15",
            )
            .await;
            assert_eq!(status, StatusCode::FORBIDDEN, "scope non hitl refusé");
        }
        // Tenant du chemin différent du principal : 403, même avec un
        // tenant_id glissé dans le corps (ignoré).
        let response = request(
            app.clone(),
            &tokens.hitl_a,
            "POST",
            "/tenants/tenant-b/financial-accounts/fa-wave-b/wave-sync",
            &json!({ "from_date": "2026-01-15", "to_date": "2026-01-15", "tenant_id": "tenant-b" })
                .to_string(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        let cases = [
            (
                "tenant-a",
                "fa-wave-b",
                "2026-01-15",
                "2026-01-15",
                StatusCode::NOT_FOUND,
                "ACCOUNT_NOT_FOUND",
            ),
            (
                "tenant-a",
                "fa-inconnu",
                "2026-01-15",
                "2026-01-15",
                StatusCode::NOT_FOUND,
                "ACCOUNT_NOT_FOUND",
            ),
            (
                "tenant-a",
                "fa-bank-a",
                "2026-01-15",
                "2026-01-15",
                StatusCode::UNPROCESSABLE_ENTITY,
                "ACCOUNT_NOT_WAVE",
            ),
            (
                "tenant-a",
                "fa-wave-off",
                "2026-01-15",
                "2026-01-15",
                StatusCode::CONFLICT,
                "ACCOUNT_INACTIVE",
            ),
            (
                "tenant-a",
                "fa-wave-a",
                "2026-01-01",
                "2026-01-08",
                StatusCode::BAD_REQUEST,
                "RANGE_TOO_LARGE",
            ),
            (
                "tenant-a",
                "fa-wave-a",
                "2026-01-16",
                "2026-01-15",
                StatusCode::BAD_REQUEST,
                "INVALID_DATE_RANGE",
            ),
            (
                "tenant-a",
                "fa-wave-a",
                "2026-02-30",
                "2026-03-01",
                StatusCode::BAD_REQUEST,
                "INVALID_DATE",
            ),
        ];
        for (tenant, account, from, to, expected_status, code) in cases {
            let (status, value) =
                wave_post(app.clone(), &tokens.hitl_a, tenant, account, from, to).await;
            assert_eq!(status, expected_status, "{code}");
            assert_eq!(value["error"], code);
            let serialized = value.to_string();
            assert!(
                !serialized.contains("cle-fictive"),
                "clé absente des erreurs"
            );
        }
        // Pays TG : refus explicite, aucun repli.
        let (status, value) = wave_post(
            app.clone(),
            &tokens.hitl_b,
            "tenant-b",
            "fa-wave-b",
            "2026-01-15",
            "2026-01-15",
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(value["error"], "COUNTRY_NOT_SUPPORTED");
        assert!(
            fake.requests.lock().expect("lock").is_empty(),
            "aucun appel sortant sur demande invalide"
        );
        // Hitl accepté, jour vide : résumé conforme.
        let (status, value) = wave_post(
            app.clone(),
            &tokens.hitl_a,
            "tenant-a",
            "fa-wave-a",
            "2026-01-15",
            "2026-01-15",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(value["days"][0]["status"], "COMPLETED");
        assert_eq!(value["imported"], 0);
        assert_eq!(value["days"][0]["resume_cursor"], Value::Null);
        // Lots : scope read seul, tenant isolé.
        let response = request(
            app.clone(),
            &tokens.settings_a,
            "GET",
            "/tenants/tenant-a/financial-accounts/fa-wave-a/wave-sync/batches",
            "",
        )
        .await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        let response = request(
            app.clone(),
            &tokens.read_a,
            "GET",
            "/tenants/tenant-b/financial-accounts/fa-wave-b/wave-sync/batches",
            "",
        )
        .await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        let response = request(
            app.clone(),
            &tokens.read_a,
            "GET",
            "/tenants/tenant-a/financial-accounts/fa-wave-a/wave-sync/batches",
            "",
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let batches: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        assert_eq!(batches["batches"].as_array().map(Vec::len), Some(1));
        assert_eq!(batches["batches"][0]["operator_date"], "2026-01-15");
        fake.handle.abort();
        pool.close().await;
        let _ = std::fs::remove_file(&path);
        Ok(())
    }

    #[tokio::test]
    async fn wave_route_e2e_fake_server_batches_and_candidates() -> Result<()> {
        let fake = fake_wave(|path| {
            let body = if path.contains("date=2026-01-15") && !path.contains("after=") {
                wave_page(
                    "{\"timestamp\":\"2026-01-15T09:00:00Z\",\"transaction_id\":\"tx-credit\",\"amount\":\"9900\",\"fee\":\"100\",\"currency\":\"XOF\",\"balance\":\"19900\",\"counterparty_name\":\"Nom Fictif\",\"counterparty_mobile\":\"+000000000\"},\
                     {\"timestamp\":\"2026-01-15T10:00:00Z\",\"transaction_id\":\"tx-debit\",\"amount\":\"-5100\",\"fee\":\"100\",\"currency\":\"XOF\",\"balance\":\"14800\"}",
                    true,
                    Some("curseur-1"),
                )
            } else if path.contains("after=curseur-1") {
                wave_page(
                    "{\"timestamp\":\"2026-01-15T11:00:00Z\",\"transaction_id\":\"tx-credit\",\"amount\":\"-9900\",\"fee\":\"-100\",\"currency\":\"XOF\",\"balance\":\"4900\",\"is_reversal\":true},\
                     {\"timestamp\":\"2026-01-15T12:00:00Z\",\"transaction_id\":\"tx-sans-frais\",\"amount\":\"1000\",\"fee\":\"0\",\"currency\":\"XOF\",\"balance\":\"5900\"}",
                    false,
                    None,
                )
            } else if path.contains("date=2026-01-16") {
                wave_page(
                    "{\"timestamp\":\"2026-01-16T09:00:00Z\",\"transaction_id\":\"tx-candidat\",\"amount\":\"9900\",\"fee\":\"100\",\"currency\":\"XOF\",\"balance\":\"15800\"}",
                    false,
                    None,
                )
            } else {
                wave_page("", false, None)
            };
            (200, body, std::time::Duration::ZERO)
        })
        .await?;
        let (app, pool, tokens, path) = wave_test_app(WaveConfig::new(
            true,
            Some("cle-fictive-wave"),
            Some(&fake.url),
        ))
        .await?;
        // Écriture POSTED préexistante : la synchro ne crée ni ne
        // rapproche rien automatiquement.
        sqlx::raw_sql(
            "INSERT INTO accounts (code, label, class, normal_balance, is_postable)
             VALUES ('552', 'Monnaie électronique', 5, 'DEBIT', 1), ('702', 'Ventes', 7, 'CREDIT', 1)
             ON CONFLICT (code) DO NOTHING;
             INSERT INTO journal_entries (id, tenant_id, journal_code, entry_date, description, status, created_at)
             VALUES ('entry-credit', 'tenant-a', 'MM', '2026-01-15', 'Vente fictive', 'PENDING_HITL', 'now');
             INSERT INTO journal_lines (id, tenant_id, entry_id, line_no, account_code, debit, credit, line_role)
             VALUES ('jl-1', 'tenant-a', 'entry-credit', 1, '552', 10000, 0, 'PRINCIPAL'),
                    ('jl-2', 'tenant-a', 'entry-credit', 2, '702', 0, 10000, 'OTHER');
             UPDATE journal_entries SET status = 'POSTED', posted_at = 'now' WHERE id = 'entry-credit';",
        )
        .execute(&pool)
        .await?;
        let entries_before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM journal_entries")
            .fetch_one(&pool)
            .await?;

        let (status, value) = wave_post(
            app.clone(),
            &tokens.hitl_a,
            "tenant-a",
            "fa-wave-a",
            "2026-01-15",
            "2026-01-15",
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{value}");
        assert_eq!(
            value["imported"], 4,
            "crédit, débit, extourne même ID, sans frais"
        );
        assert_eq!(value["to_verify"], 0);
        let serialized = value.to_string();
        for forbidden in ["cle-fictive", "Nom Fictif", "+000000000", "tx-credit"] {
            assert!(!serialized.contains(forbidden), "résumé sans {forbidden}");
        }
        // Lignes dans le rapprochement existant, frais séparés.
        let response = request(
            app.clone(),
            &tokens.read_a,
            "GET",
            "/tenants/tenant-a/financial-accounts/fa-wave-a/statement-lines",
            "",
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let lines: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        let rows = lines["lines"].as_array().expect("lines");
        assert_eq!(rows.len(), 7, "4 principaux + 3 frais : {rows:?}");
        assert!(rows.iter().all(|row| row["counterparty"].is_null()));
        assert!(rows.iter().all(|row| row["match_status"] != "MATCHED"));
        let entries_after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM journal_entries")
            .fetch_one(&pool)
            .await?;
        assert_eq!(entries_after, entries_before, "aucune écriture créée");
        let posted: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM journal_entries WHERE status = 'POSTED'")
                .fetch_one(&pool)
                .await?;
        assert_eq!(posted, 1, "zéro POSTED automatique");

        // Jour candidat : ligne fichier même date/montant sans
        // référence -> TO_VERIFY, candidat lisible via les lots.
        sqlx::raw_sql(
            "INSERT INTO source_documents (id, tenant_id, channel, storage_uri, sha256, mime_type, received_at, doc_type, triage_status, mm_operator, financial_account_id)
             VALUES ('doc-fichier', 'tenant-a', 'MOBILE_MONEY_STATEMENT', 'internal://fichier', 'sha-fichier', 'application/pdf', 'now', 'MOBILE_MONEY_STATEMENT', 'ACCEPTED', 'WAVE', 'fa-wave-a');
             INSERT INTO statement_lines (id, tenant_id, financial_account_id, document_id, line_no, value_date, label, amount_xof, bank_ref, is_fee, match_status, created_at)
             VALUES ('sl-fichier', 'tenant-a', 'fa-wave-a', 'doc-fichier', 1, '2026-01-16', 'Ligne fichier', 9900, NULL, 0, 'UNMATCHED', 'now');",
        )
        .execute(&pool)
        .await?;
        let (status, value) = wave_post(
            app.clone(),
            &tokens.hitl_a,
            "tenant-a",
            "fa-wave-a",
            "2026-01-16",
            "2026-01-16",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(value["days"][0]["status"], "TO_VERIFY");
        assert_eq!(value["to_verify"], 1);

        let response = request(
            app.clone(),
            &tokens.read_a,
            "GET",
            "/tenants/tenant-a/financial-accounts/fa-wave-a/wave-sync/batches",
            "",
        )
        .await;
        let batches: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        let list = batches["batches"].as_array().expect("batches");
        assert_eq!(list.len(), 2);
        assert_eq!(
            list[0]["operator_date"], "2026-01-16",
            "plus récent d'abord"
        );
        assert_eq!(list[0]["status"], "TO_VERIFY");
        assert_eq!(list[0]["to_verify"], 1);
        let candidate = &list[0]["candidates"][0];
        assert_eq!(candidate["reason_code"], "UNPROVEN_FILE_CANDIDATE");
        assert_eq!(candidate["event_kind"], "MOVEMENT");
        assert_eq!(candidate["wallet_amount_xof"], "9900");
        assert_eq!(candidate["fee_component_xof"], "-100");
        assert_eq!(candidate["principal_amount_xof"], "10000");
        assert!(
            !batches.to_string().contains("tx-candidat"),
            "aucun identifiant d'opération"
        );
        // Lot donné par batch_id, inconnu = 404 stable.
        let batch_id = list[0]["id"].as_str().expect("batch id");
        let response = request(
            app.clone(),
            &tokens.read_a,
            "GET",
            &format!(
                "/tenants/tenant-a/financial-accounts/fa-wave-a/wave-sync/batches?batch_id={batch_id}"
            ),
            "",
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let one: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        assert_eq!(one["batches"].as_array().map(Vec::len), Some(1));
        let response = request(
            app.clone(),
            &tokens.read_a,
            "GET",
            "/tenants/tenant-a/financial-accounts/fa-wave-a/wave-sync/batches?batch_id=inconnu",
            "",
        )
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        fake.handle.abort();
        pool.close().await;
        let _ = std::fs::remove_file(&path);
        Ok(())
    }

    #[tokio::test]
    async fn wave_route_concurrent_claim_409_and_release() -> Result<()> {
        let fake = fake_wave(|path| {
            let delay = if path.contains("date=2026-01-20") {
                std::time::Duration::from_millis(900)
            } else {
                std::time::Duration::ZERO
            };
            (
                200,
                wave_page(
                    "{\"timestamp\":\"2026-01-20T09:00:00Z\",\"transaction_id\":\"tx-lent\",\"amount\":\"1000\",\"fee\":\"0\",\"currency\":\"XOF\"}",
                    false,
                    None,
                ),
                delay,
            )
        })
        .await?;
        let (app, pool, tokens, path) = wave_test_app(WaveConfig::new(
            true,
            Some("cle-fictive-wave"),
            Some(&fake.url),
        ))
        .await?;
        let first = {
            let app = app.clone();
            let token = tokens.hitl_a.clone();
            tokio::spawn(async move {
                wave_post(
                    app,
                    &token,
                    "tenant-a",
                    "fa-wave-a",
                    "2026-01-20",
                    "2026-01-20",
                )
                .await
            })
        };
        // Attendre que le premier lot soit réellement en vol.
        for _ in 0..100 {
            if !fake.requests.lock().expect("lock").is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(!fake.requests.lock().expect("lock").is_empty());
        let (status, value) = wave_post(
            app.clone(),
            &tokens.hitl_a,
            "tenant-a",
            "fa-wave-a",
            "2026-01-20",
            "2026-01-20",
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(value["error"], "SYNC_IN_PROGRESS");
        // Plage chevauchante : 409 aussi, et aucun jour partiel créé.
        let (status, value) = wave_post(
            app.clone(),
            &tokens.hitl_a,
            "tenant-a",
            "fa-wave-a",
            "2026-01-19",
            "2026-01-20",
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(value["error"], "SYNC_IN_PROGRESS");
        let (first_status, first_value) = first.await.expect("first sync");
        assert_eq!(first_status, StatusCode::OK, "{first_value}");
        assert_eq!(first_value["imported"], 1);
        let partial: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM statement_sync_batches WHERE operator_date = '2026-01-19'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(partial, 0, "aucun import partiel avant le 409");
        // Revendication libérée : rejeu immédiat accepté, zéro doublon.
        let (status, value) = wave_post(
            app.clone(),
            &tokens.hitl_a,
            "tenant-a",
            "fa-wave-a",
            "2026-01-20",
            "2026-01-20",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(value["already_present"], 1);
        let claims: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM statement_sync_claims")
            .fetch_one(&pool)
            .await?;
        assert_eq!(claims, 0, "revendications libérées");
        fake.handle.abort();
        pool.close().await;
        let _ = std::fs::remove_file(&path);
        Ok(())
    }

    #[tokio::test]
    async fn wave_route_resume_after_interruption_no_gap() -> Result<()> {
        let page2_calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = page2_calls.clone();
        let fake = fake_wave(move |path| {
            if path.contains("date=2026-01-15") && !path.contains("after=") {
                (
                    200,
                    wave_page(
                        "{\"timestamp\":\"2026-01-15T09:00:00Z\",\"transaction_id\":\"tx-a\",\"amount\":\"9900\",\"fee\":\"100\",\"currency\":\"XOF\",\"balance\":\"19900\"}",
                        true,
                        Some("curseur-reprise"),
                    ),
                    std::time::Duration::ZERO,
                )
            } else if path.contains("after=curseur-reprise") {
                let call = counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if call == 0 {
                    (500, "corps fictif a ne pas exposer".to_owned(), std::time::Duration::ZERO)
                } else {
                    (
                        200,
                        wave_page(
                            "{\"timestamp\":\"2026-01-15T10:00:00Z\",\"transaction_id\":\"tx-b\",\"amount\":\"-5100\",\"fee\":\"100\",\"currency\":\"XOF\",\"balance\":\"14800\"}",
                            false,
                            None,
                        ),
                        std::time::Duration::ZERO,
                    )
                }
            } else if path.contains("date=2026-01-16") {
                (
                    200,
                    wave_page(
                        "{\"timestamp\":\"2026-01-16T09:00:00Z\",\"transaction_id\":\"tx-c\",\"amount\":\"1000\",\"fee\":\"0\",\"currency\":\"XOF\",\"balance\":\"15800\"}",
                        false,
                        None,
                    ),
                    std::time::Duration::ZERO,
                )
            } else {
                (200, wave_page("", false, None), std::time::Duration::ZERO)
            }
        })
        .await?;
        let (app, pool, tokens, path) = wave_test_app(WaveConfig::new(
            true,
            Some("cle-fictive-wave"),
            Some(&fake.url),
        ))
        .await?;
        // Interruption page 2 : erreur portée par le résumé, curseur
        // de reprise, jour suivant non traité (aucun trou silencieux).
        let (status, value) = wave_post(
            app.clone(),
            &tokens.hitl_a,
            "tenant-a",
            "fa-wave-a",
            "2026-01-15",
            "2026-01-16",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(value["days"].as_array().map(Vec::len), Some(1));
        assert_eq!(value["days"][0]["error"], "SOURCE_HTTP_ERROR");
        assert_eq!(value["days"][0]["resume_cursor"], "curseur-reprise");
        assert!(!value.to_string().contains("corps fictif"));
        let requests_before = fake.requests.lock().expect("lock").len();
        assert!(
            fake.requests
                .lock()
                .expect("lock")
                .iter()
                .all(|request| !request.contains("date=2026-01-16")),
            "jour suivant non lu après erreur"
        );
        // Relance : reprise au curseur (une seule fois), puis jour
        // suivant ; résultat final complet, zéro doublon.
        let (status, value) = wave_post(
            app.clone(),
            &tokens.hitl_a,
            "tenant-a",
            "fa-wave-a",
            "2026-01-15",
            "2026-01-16",
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{value}");
        assert_eq!(value["days"].as_array().map(Vec::len), Some(2));
        assert_eq!(value["days"][0]["status"], "COMPLETED");
        assert_eq!(value["days"][1]["status"], "COMPLETED");
        let requests = fake.requests.lock().expect("lock").clone();
        assert!(
            requests[requests_before].contains("after=curseur-reprise"),
            "reprise au curseur, pas de relecture du début : {}",
            requests[requests_before]
        );
        let refs: Vec<String> = sqlx::query_scalar(
            "SELECT bank_ref FROM statement_lines WHERE is_fee = 0 ORDER BY bank_ref",
        )
        .fetch_all(&pool)
        .await?;
        assert_eq!(
            refs,
            vec![
                "WAVE:tx-a:MOVEMENT".to_owned(),
                "WAVE:tx-b:MOVEMENT".to_owned(),
                "WAVE:tx-c:MOVEMENT".to_owned()
            ]
        );
        fake.handle.abort();
        pool.close().await;
        let _ = std::fs::remove_file(&path);
        Ok(())
    }
}
