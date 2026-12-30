//! Connecteur WhatsApp Meta Cloud API (#179) : adaptateur
//! d'entrée, pas une messagerie.
//!
//! `GET /webhooks/whatsapp` répond à la vérification d'URL Meta,
//! `POST /webhooks/whatsapp` reçoit les événements signés
//! (HMAC-SHA256 du corps brut avec l'App Secret), télécharge les
//! pièces `document`/`image` via Graph API v27.0 derrière le trait
//! [`WhatsAppMediaSource`], puis remet chaque pièce à l'intake
//! normalisée de #176 via la fonction partagée
//! `whatsapp_intake::receive` (quota, déduplication, audit et
//! pipeline inchangés, aucune duplication).
//!
//! Routage par expéditeur (#234) : la table `whatsapp_senders`
//! est la seule porte d'entrée. Numéro appairé à un dossier =
//! pièces routées dans ce dossier ; source connue (sans dossier)
//! = dossier par défaut `OHADA_WHATSAPP_META_TENANT_ID` ; numéro
//! absent ou révoqué = refus `SENDER_NOT_PAIRED`, table vide
//! comprise, avant tout téléchargement. L'ancienne liste
//! `OHADA_WHATSAPP_META_ALLOWED_SENDERS` reste parsée mais ne
//! décide plus rien.
//!
//! Flag `OHADA_WHATSAPP_META_ENABLED` fermé par défaut : les deux
//! routes restent montées et répondent `503` (Meta réessaie
//! jusqu'à 7 jours, rien n'est perdu si on ouvre après coup).
//! Aucun message sortant, aucune réponse au client, aucun numéro
//! ni secret réel dans ce lot ; les secrets ne vivent que dans
//! l'environnement, jamais en base, dans une réponse, un journal
//! ou l'audit. Traitement synchrone et borné, pas de file
//! d'attente : un `500` explicite (Meta réessaiera) vaut mieux
//! qu'un `200` qui perd une pièce.

use crate::ingestion::{ALLOWED_MIME_TYPES, MAX_FILE_BYTES};
use crate::whatsapp_intake::{
    receive, secret_matches, valid_e164, IntakeReceiveError, IntakeReceiveOutcome,
};
use crate::AppState;
use axum::{
    body::Bytes,
    extract::{Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

/// Plafond du corps webhook : Meta annonce 3 Mio, le défaut axum
/// (2 Mio) est en dessous ; la route accepte 4 Mio.
pub(crate) const WEBHOOK_BODY_LIMIT: usize = 4 * 1024 * 1024;

/// Version Graph API courante (doc Meta vérifiée le 27/12/2026).
const GRAPH_API_VERSION: &str = "v27.0";

/// Configuration du connecteur Meta (#179), portée par `AppState`.
/// Aucun secret n'est affiché : `Debug` manuel expurgé.
#[derive(Clone, Default)]
pub struct WhatsAppMetaConfig {
    enabled: bool,
    app_secret: Option<Arc<Vec<u8>>>,
    verify_token: Option<Arc<Vec<u8>>>,
    access_token: Option<Arc<str>>,
    tenant_id: Option<String>,
    phone_number_id: Option<String>,
    allowed_senders: Vec<String>,
}

impl std::fmt::Debug for WhatsAppMetaConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("WhatsAppMetaConfig")
            .field("enabled", &self.enabled)
            .field(
                "app_secret",
                &self.app_secret.as_ref().map(|_| "<redacted>"),
            )
            .field(
                "verify_token",
                &self.verify_token.as_ref().map(|_| "<redacted>"),
            )
            .field(
                "access_token",
                &self.access_token.as_ref().map(|_| "<redacted>"),
            )
            .field("tenant_id", &self.tenant_id)
            .field("phone_number_id", &self.phone_number_id)
            .field("allowed_senders", &self.allowed_senders.len())
            .finish()
    }
}

impl WhatsAppMetaConfig {
    pub fn disabled() -> Self {
        Self::default()
    }

    /// Dossier par défaut des sources connues (#234), `None`
    /// quand le connecteur est fermé.
    pub(crate) fn default_tenant_id(&self) -> Option<&str> {
        self.tenant_id.as_deref()
    }
}

/// Valeur obligatoire non vide (espaces seuls = absente). La valeur
/// n'apparaît jamais dans l'erreur.
fn required(get: &impl Fn(&str) -> Option<String>, name: &str) -> anyhow::Result<String> {
    match get(name) {
        Some(value) if !value.trim().is_empty() => Ok(value),
        _ => anyhow::bail!("{name} is required when OHADA_WHATSAPP_META_ENABLED is on"),
    }
}

/// Parse strict de la configuration Meta (#179), avant toute
/// opération DB : flag illisible, ou flag ouvert sans App Secret,
/// verify token (32 caractères minimum), access token, tenant
/// destinataire ou secret d'intake de #176 (≥ 32 octets) =
/// démarrage bloqué. Flag fermé : tout le reste est ignoré
/// (rollback par flag). Aucune valeur de secret dans les erreurs.
pub fn parse_whatsapp_meta_config(
    get: impl Fn(&str) -> Option<String>,
) -> anyhow::Result<WhatsAppMetaConfig> {
    let enabled = match get("OHADA_WHATSAPP_META_ENABLED").as_deref() {
        None | Some("false") | Some("0") => false,
        Some("true") | Some("1") => true,
        Some(_) => anyhow::bail!("OHADA_WHATSAPP_META_ENABLED invalid value"),
    };
    if !enabled {
        return Ok(WhatsAppMetaConfig::disabled());
    }
    let app_secret = required(&get, "OHADA_WHATSAPP_META_APP_SECRET")?;
    let verify_token = required(&get, "OHADA_WHATSAPP_META_VERIFY_TOKEN")?;
    if verify_token.chars().count() < 32 {
        anyhow::bail!(
            "OHADA_WHATSAPP_META_VERIFY_TOKEN must be at least 32 characters \
             when OHADA_WHATSAPP_META_ENABLED is on"
        );
    }
    let access_token = required(&get, "OHADA_WHATSAPP_META_ACCESS_TOKEN")?
        .trim()
        .to_owned();
    let tenant_id = required(&get, "OHADA_WHATSAPP_META_TENANT_ID")?
        .trim()
        .to_owned();
    if tenant_id
        .chars()
        .any(|c| c.is_whitespace() || c.is_control())
    {
        anyhow::bail!("OHADA_WHATSAPP_META_TENANT_ID invalid value");
    }
    // Réutilise le secret d'intake de #176 : flag Meta ouvert sans
    // secret d'intake (≥ 32 octets, même règle que #176) =
    // démarrage refusé. La valeur n'est pas conservée : la remise
    // partagée ne la vérifie pas (signature Meta), le quota
    // `OHADA_WHATSAPP_INTAKE_MAX_PER_HOUR` reste porté par la
    // configuration d'intake.
    match get("OHADA_WHATSAPP_INTAKE_SECRET") {
        Some(secret) if secret.len() >= 32 => {}
        _ => anyhow::bail!(
            "OHADA_WHATSAPP_INTAKE_SECRET is required (at least 32 bytes) \
             when OHADA_WHATSAPP_META_ENABLED is on"
        ),
    }
    let phone_number_id = match get("OHADA_WHATSAPP_META_PHONE_NUMBER_ID") {
        None => None,
        Some(value) if value.trim().is_empty() => None,
        Some(value) => {
            let value = value.trim().to_owned();
            if !value.bytes().all(|byte| byte.is_ascii_digit()) {
                anyhow::bail!("OHADA_WHATSAPP_META_PHONE_NUMBER_ID must be digits");
            }
            Some(value)
        }
    };
    let mut allowed_senders = Vec::new();
    if let Some(list) = get("OHADA_WHATSAPP_META_ALLOWED_SENDERS") {
        for entry in list.split(',') {
            let entry = entry.trim();
            if entry.is_empty() {
                continue;
            }
            if !valid_e164(entry) {
                anyhow::bail!("OHADA_WHATSAPP_META_ALLOWED_SENDERS entries must be E.164 numbers");
            }
            if !allowed_senders.iter().any(|known| known == entry) {
                allowed_senders.push(entry.to_owned());
            }
        }
    }
    Ok(WhatsAppMetaConfig {
        enabled: true,
        app_secret: Some(Arc::new(app_secret.into_bytes())),
        verify_token: Some(Arc::new(verify_token.into_bytes())),
        access_token: Some(Arc::from(access_token.as_str())),
        tenant_id: Some(tenant_id),
        phone_number_id,
        allowed_senders,
    })
}

/// Au démarrage, flag ouvert : le tenant destinataire doit exister,
/// sinon démarrage refusé — un identifiant faux perdrait les
/// pièces en silence. Appelé par `main` après migrations et
/// bootstrap éventuel, avant de servir.
pub async fn ensure_whatsapp_meta_tenant(
    pool: &sqlx::AnyPool,
    config: &WhatsAppMetaConfig,
) -> anyhow::Result<()> {
    if !config.enabled {
        return Ok(());
    }
    let tenant_id = config
        .tenant_id
        .as_deref()
        .ok_or_else(|| anyhow::anyhow!("OHADA_WHATSAPP_META_TENANT_ID is required"))?;
    let exists: Option<String> = sqlx::query_scalar("SELECT id FROM tenants WHERE id = $1")
        .bind(tenant_id)
        .fetch_optional(pool)
        .await?;
    if exists.is_none() {
        anyhow::bail!("OHADA_WHATSAPP_META_TENANT_ID tenant does not exist; refusing to start");
    }
    Ok(())
}

/// Média téléchargé : octets bornés par la source, métadonnées
/// annoncées par Graph (à recouper avec le webhook par l'appelant).
#[derive(Debug)]
pub struct MediaDownload {
    pub bytes: Vec<u8>,
    /// `Content-Type` de la réponse de téléchargement, sans paramètres.
    pub content_type: Option<String>,
    /// `mime_type` annoncé par `GET /{media_id}`.
    pub announced_mime_type: Option<String>,
    /// `sha256` base64 annoncé par `GET /{media_id}`.
    pub announced_sha256: Option<String>,
    /// `file_size` annoncé par `GET /{media_id}`.
    pub announced_file_size: Option<u64>,
}

/// Échec de téléchargement, sans détail (ni URL, ni token, ni
/// corps Graph) : seule la catégorie décide de la réponse à Meta.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum MediaError {
    /// `404` Graph ou URL de média expirée : une nouvelle tentative.
    NotFound,
    /// Réseau, timeout, `5xx`/`401`/`403`/`429` Graph : Meta réessaiera.
    Transient,
    /// Refus définitif (autre `4xx`, URL non HTTPS, taille
    /// annoncée au-delà de la borne) : acquitté `200`.
    Definitive(&'static str),
}

/// Source média étroite (#179), modèle `wave_sync` : seule surface
/// qui touche le réseau, fausse en tests, aucun appel Meta en CI.
pub trait WhatsAppMediaSource: Send + Sync {
    fn fetch<'a>(
        &'a self,
        media_id: &'a str,
        access_token: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<MediaDownload, MediaError>> + Send + 'a>>;
}

/// Adaptateur Graph API réel : `GET /v27.0/{media_id}` puis
/// `GET <url>` (URL valable 5 minutes), Bearer des deux côtés,
/// client sans redirection pour ne jamais envoyer le token à un
/// autre hôte, timeout 30 s par requête, taille lue en flux avec
/// plafond. Construit par défaut dans `AppState` ; aucun appel
/// tant que le flag est fermé.
pub struct MetaMediaSource {
    client: reqwest::Client,
}

impl std::fmt::Debug for MetaMediaSource {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("MetaMediaSource").finish()
    }
}

impl MetaMediaSource {
    pub fn new() -> Self {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self { client }
    }
}

impl Default for MetaMediaSource {
    fn default() -> Self {
        Self::new()
    }
}

fn status_error(status: reqwest::StatusCode) -> MediaError {
    match status.as_u16() {
        404 | 410 => MediaError::NotFound,
        401 | 403 | 429 => MediaError::Transient,
        code if code >= 500 => MediaError::Transient,
        _ => MediaError::Definitive("MEDIA_HTTP_REFUSED"),
    }
}

/// Corps borné lu en flux, jamais un `bytes()` sans borne.
async fn read_bounded(
    mut response: reqwest::Response,
    limit: usize,
) -> Result<Vec<u8>, MediaError> {
    let mut body: Vec<u8> = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| MediaError::Transient)? {
        if body.len() + chunk.len() > limit {
            return Err(MediaError::Definitive("MEDIA_TOO_LARGE"));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

impl WhatsAppMediaSource for MetaMediaSource {
    fn fetch<'a>(
        &'a self,
        media_id: &'a str,
        access_token: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<MediaDownload, MediaError>> + Send + 'a>> {
        Box::pin(async move {
            // Identifiant de chemin sûr : jamais d'injection d'URL.
            if media_id.is_empty()
                || !media_id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
            {
                return Err(MediaError::Definitive("MEDIA_ID_INVALID"));
            }
            let metadata_url = format!("https://graph.facebook.com/{GRAPH_API_VERSION}/{media_id}");
            let response = self
                .client
                .get(&metadata_url)
                .bearer_auth(access_token)
                .send()
                .await
                .map_err(|_| MediaError::Transient)?;
            if !response.status().is_success() {
                return Err(status_error(response.status()));
            }
            let body = read_bounded(response, 64 * 1024).await?;
            let value: Value = serde_json::from_slice(&body)
                .map_err(|_| MediaError::Definitive("MEDIA_METADATA_INVALID"))?;
            let url = value
                .get("url")
                .and_then(Value::as_str)
                .ok_or(MediaError::Definitive("MEDIA_METADATA_INVALID"))?;
            // Le token ne part que vers HTTPS, sans redirection.
            if !url.starts_with("https://") {
                return Err(MediaError::Definitive("MEDIA_URL_INVALID"));
            }
            let announced_file_size = value.get("file_size").and_then(Value::as_u64);
            if announced_file_size.is_some_and(|size| size > MAX_FILE_BYTES as u64) {
                return Err(MediaError::Definitive("MEDIA_TOO_LARGE"));
            }
            let announced_mime_type = value
                .get("mime_type")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let announced_sha256 = value
                .get("sha256")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let response = self
                .client
                .get(url)
                .bearer_auth(access_token)
                .send()
                .await
                .map_err(|_| MediaError::Transient)?;
            if !response.status().is_success() {
                return Err(status_error(response.status()));
            }
            let content_type = response
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .map(|value| {
                    value
                        .split(';')
                        .next()
                        .unwrap_or_default()
                        .trim()
                        .to_owned()
                })
                .filter(|value| !value.is_empty());
            let bytes = read_bounded(response, MAX_FILE_BYTES + 1).await?;
            if bytes.len() > MAX_FILE_BYTES {
                return Err(MediaError::Definitive("MEDIA_TOO_LARGE"));
            }
            Ok(MediaDownload {
                bytes,
                content_type,
                announced_mime_type,
                announced_sha256,
                announced_file_size,
            })
        })
    }
}

/// Signature Meta : `sha256=<hex minuscule>` = HMAC-SHA256 du corps
/// brut avec l'App Secret, comparaison à temps constant
/// (`verify_slice`). Absent, mal formé (préfixe, majuscules,
/// longueur) ou différent : refus, rien d'autre.
fn signature_valid(app_secret: &[u8], header_value: Option<&str>, body: &[u8]) -> bool {
    let Some(hex) = header_value.and_then(|value| value.strip_prefix("sha256=")) else {
        return false;
    };
    if hex.len() != 64
        || !hex
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return false;
    }
    let mut presented = [0u8; 32];
    for (index, pair) in hex.as_bytes().chunks_exact(2).enumerate() {
        let digit = |byte: u8| -> u8 {
            if byte.is_ascii_digit() {
                byte - b'0'
            } else {
                byte - b'a' + 10
            }
        };
        presented[index] = digit(pair[0]) * 16 + digit(pair[1]);
    }
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(app_secret) else {
        return false;
    };
    mac.update(body);
    mac.verify_slice(&presented).is_ok()
}

/// Message document/image retenu du payload ; les autres types et
/// événements sont ignorés et comptés, jamais refusés à Meta.
#[derive(Debug, Default)]
struct MetaMessage {
    wamid: Option<String>,
    from: Option<String>,
    /// BSUID : toujours présent, jamais utilisé comme expéditeur
    /// en v1 (`from` absent = refus `SENDER_UNKNOWN`).
    #[allow(dead_code)]
    from_user_id: Option<String>,
    timestamp: Option<String>,
    kind: String,
    media_id: Option<String>,
    mime_type: Option<String>,
    sha256: Option<String>,
    phone_number_id: Option<String>,
}

#[derive(Debug, Default)]
struct ParsedPayload {
    messages: Vec<MetaMessage>,
    ignored: usize,
}

fn text(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).map(str::to_owned)
}

/// Lecture pure du payload Meta : `object =
/// "whatsapp_business_account"`, `entry[].changes[]` avec
/// `field = "messages"`, seuls `document`/`image` retenus. Tout le
/// reste (`statuses`, `errors`, `account_update`, payload d'essai
/// du panneau Meta, `text`, `audio`, …) est ignoré et compté. Le
/// champ `url` du payload n'est pas utilisé (déploiement
/// progressif, expiration 5 minutes) : chemin unique
/// `GET /{media_id}`.
fn parse_payload(value: &Value) -> ParsedPayload {
    let mut parsed = ParsedPayload::default();
    if value.get("object").and_then(Value::as_str) != Some("whatsapp_business_account") {
        parsed.ignored += 1;
        return parsed;
    }
    let Some(entries) = value.get("entry").and_then(Value::as_array) else {
        parsed.ignored += 1;
        return parsed;
    };
    for entry in entries {
        let Some(changes) = entry.get("changes").and_then(Value::as_array) else {
            parsed.ignored += 1;
            continue;
        };
        for change in changes {
            if change.get("field").and_then(Value::as_str) != Some("messages") {
                parsed.ignored += 1;
                continue;
            }
            let Some(change_value) = change.get("value") else {
                parsed.ignored += 1;
                continue;
            };
            let phone_number_id = text(
                change_value
                    .get("metadata")
                    .and_then(|metadata| metadata.get("phone_number_id")),
            );
            if let Some(statuses) = change_value.get("statuses").and_then(Value::as_array) {
                parsed.ignored += statuses.len();
            }
            if change_value.get("errors").is_some() {
                parsed.ignored += 1;
            }
            let Some(messages) = change_value.get("messages").and_then(Value::as_array) else {
                if change_value.get("statuses").is_none() && change_value.get("errors").is_none() {
                    parsed.ignored += 1;
                }
                continue;
            };
            for message in messages {
                let kind = text(message.get("type")).unwrap_or_default();
                if kind != "document" && kind != "image" {
                    parsed.ignored += 1;
                    continue;
                }
                let media = message.get(&kind);
                parsed.messages.push(MetaMessage {
                    wamid: text(message.get("id")),
                    from: text(message.get("from")),
                    from_user_id: text(message.get("from_user_id")),
                    timestamp: match message.get("timestamp") {
                        Some(Value::String(value)) => Some(value.clone()),
                        Some(Value::Number(value)) => value.as_u64().map(|v| v.to_string()),
                        _ => None,
                    },
                    media_id: text(media.and_then(|media| media.get("id"))),
                    mime_type: text(media.and_then(|media| media.get("mime_type"))),
                    sha256: text(media.and_then(|media| media.get("sha256"))),
                    phone_number_id: phone_number_id.clone(),
                    kind,
                });
            }
        }
    }
    parsed
}

/// Expéditeur normalisé E.164 : garder les chiffres, exiger 8 à
/// 15, premier non nul, préfixer `+` (contrat #176).
fn normalize_sender(from: &str) -> Option<String> {
    let digits: String = from.chars().filter(char::is_ascii_digit).collect();
    if !(8..=15).contains(&digits.len()) || digits.starts_with('0') {
        return None;
    }
    Some(format!("+{digits}"))
}

/// Ligne d'enregistrement d'un expéditeur (#234), telle que lue
/// en base pour la décision de routage.
#[derive(Debug, Clone)]
pub(crate) struct SenderRow {
    pub(crate) phone_e164: String,
    pub(crate) tenant_id: Option<String>,
    pub(crate) revoked: bool,
}

/// Décision de routage d'une pièce entrante (#234).
#[derive(Debug, Clone, Eq, PartialEq)]
pub(crate) enum IntakeDecision {
    /// Numéro appairé : ingestion dans ce dossier.
    Paired(String),
    /// Source connue sans dossier : dossier par défaut.
    Known(String),
    /// Refus nommé, acquitté `200`, aucun téléchargement.
    Refused(&'static str),
}

/// Décision pure de routage (#234) : `from` absent (BSUID seul)
/// ou malformé refusé, ligne active appairée routée vers son
/// dossier, ligne active sans dossier vers le dossier par
/// défaut, aucune ligne active (absent, révoqué, table vide)
/// refusé `SENDER_NOT_PAIRED`. Aucun repli d'acceptation.
pub(crate) fn resolve_intake_tenant(
    from: Option<&str>,
    rows: &[SenderRow],
    default_tenant: &str,
) -> IntakeDecision {
    let Some(from) = from.filter(|from| !from.trim().is_empty()) else {
        return IntakeDecision::Refused("SENDER_UNKNOWN");
    };
    let Some(sender) = normalize_sender(from) else {
        return IntakeDecision::Refused("SENDER_INVALID");
    };
    match rows
        .iter()
        .find(|row| !row.revoked && row.phone_e164 == sender)
    {
        Some(row) => match &row.tenant_id {
            Some(tenant_id) => IntakeDecision::Paired(tenant_id.clone()),
            None => IntakeDecision::Known(default_tenant.to_owned()),
        },
        None => IntakeDecision::Refused("SENDER_NOT_PAIRED"),
    }
}

/// Numéro masqué pour les journaux : 4 derniers chiffres.
fn masked_sender(sender: Option<&str>) -> String {
    match sender {
        Some(sender) => {
            let digits: String = sender.chars().filter(char::is_ascii_digit).collect();
            if digits.len() >= 4 {
                format!("***{}", &digits[digits.len() - 4..])
            } else {
                "***".to_owned()
            }
        }
        None => "***".to_owned(),
    }
}

/// Valeur sûre pour une ligne de journal : pas d'injection de
/// ligne, pas de corps de payload, aucun secret.
fn log_field(value: Option<&str>) -> String {
    match value {
        Some(value) if !value.is_empty() => value
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':' | '+') {
                    c
                } else {
                    '?'
                }
            })
            .collect(),
        _ => "-".to_owned(),
    }
}

/// Une ligne par message : wamid, `phone_number_id`, type,
/// résultat, `document_id` si connu, expéditeur masqué. Jamais de
/// corps, d'en-tête de signature, de secret ni de numéro complet.
fn log_message(
    message: &MetaMessage,
    sender: Option<&str>,
    result: &str,
    document_id: Option<&str>,
) {
    eprintln!(
        "whatsapp_meta wamid={} phone_number_id={} type={} result={} document_id={} sender={}",
        log_field(message.wamid.as_deref()),
        log_field(message.phone_number_id.as_deref()),
        log_field(Some(&message.kind)),
        log_field(Some(result)),
        log_field(document_id),
        masked_sender(sender),
    );
}

/// Décodage base64 standard (sha256 annoncé par Meta), sans
/// nouvelle dépendance. Alphabet strict, padding optionnel.
fn decode_base64(value: &str) -> Option<Vec<u8>> {
    fn digit(byte: u8) -> Option<u32> {
        match byte {
            b'A'..=b'Z' => Some(u32::from(byte - b'A')),
            b'a'..=b'z' => Some(u32::from(byte - b'a') + 26),
            b'0'..=b'9' => Some(u32::from(byte - b'0') + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let bytes = value.trim().trim_end_matches('=').as_bytes();
    if bytes.is_empty() || bytes.len() % 4 == 1 {
        return None;
    }
    let mut decoded = Vec::with_capacity(bytes.len() * 3 / 4);
    for chunk in bytes.chunks(4) {
        let mut accumulator = 0u32;
        for (index, byte) in chunk.iter().enumerate() {
            accumulator |= digit(*byte)? << (18 - 6 * index);
        }
        decoded.push((accumulator >> 16) as u8);
        if chunk.len() > 2 {
            decoded.push((accumulator >> 8) as u8);
        }
        if chunk.len() > 3 {
            decoded.push(accumulator as u8);
        }
    }
    Some(decoded)
}

/// Forme d'une empreinte annoncée, sans jamais porter sa valeur :
/// longueur, alphabet, blancs, padding, résultat du décodage.
/// temporaire, #233
#[derive(Debug, PartialEq, Eq)]
struct FingerprintShape {
    len: usize,
    alphabet: &'static str,
    whitespace: bool,
    padding: bool,
    decoded_len: Option<usize>,
}

impl std::fmt::Display for FingerprintShape {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "len={},alphabet={},blancs={},padding={},decode=",
            self.len, self.alphabet, self.whitespace, self.padding
        )?;
        match self.decoded_len {
            Some(len) => write!(f, "ok:{len}"),
            None => write!(f, "echec"),
        }
    }
}

/// temporaire, #233 : classer la forme annoncée pour trancher
/// URL-safe/hexadécimal contre fichier réellement différent,
/// sans journaliser l'empreinte elle-même.
fn fingerprint_shape(value: &str) -> FingerprintShape {
    let core = value.trim().trim_end_matches('=');
    let standard_only = core.chars().any(|c| matches!(c, '+' | '/'));
    let url_safe_only = core.chars().any(|c| matches!(c, '-' | '_'));
    let base64_chars = |extra: &[char]| {
        !core.is_empty()
            && core
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || extra.contains(&c))
    };
    let alphabet = if core.len() == 64 && core.chars().all(|c| c.is_ascii_hexdigit()) {
        "hex"
    } else if standard_only && url_safe_only && base64_chars(&['+', '/', '-', '_']) {
        "mixte"
    } else if url_safe_only && base64_chars(&['-', '_']) {
        "base64-url-safe"
    } else if base64_chars(&['+', '/']) {
        "base64-standard"
    } else {
        "inconnu"
    };
    FingerprintShape {
        len: value.chars().count(),
        alphabet,
        whitespace: value.chars().any(char::is_whitespace),
        padding: value.ends_with('='),
        decoded_len: decode_base64(value).map(|decoded| decoded.len()),
    }
}

/// temporaire, #233 : ligne de diagnostic du refus
/// `SHA256_MISMATCH`, formes des deux empreintes annoncées et
/// longueur de l'empreinte recalculée, jamais une valeur.
fn sha256_diag_line(webhook: Option<&str>, graph: Option<&str>) -> String {
    let shape = |value: Option<&str>| match value {
        Some(value) => fingerprint_shape(value).to_string(),
        None => "absent".to_owned(),
    };
    format!(
        "whatsapp_meta sha256_diag webhook={} graph={} computed_len=32",
        shape(webhook),
        shape(graph)
    )
}

/// `GET /webhooks/whatsapp` : vérification d'URL Meta. Flag fermé
/// `503`, paramètre manquant `400`, mode autre que `subscribe`
/// `400`, token faux `403` (comparaison à temps constant),
/// succès `200 text/plain` avec le challenge exactement.
pub(crate) async fn verify_webhook(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let config = state.whatsapp_meta.clone();
    if !config.enabled {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"status": "disabled"})),
        )
            .into_response();
    }
    let (Some(mode), Some(presented), Some(challenge)) = (
        params.get("hub.mode"),
        params.get("hub.verify_token"),
        params.get("hub.challenge"),
    ) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"status": "bad_request"})),
        )
            .into_response();
    };
    if mode != "subscribe" {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"status": "bad_request"})),
        )
            .into_response();
    }
    let expected = config.verify_token.as_deref().map(Vec::as_slice);
    let authorized = match expected {
        Some(expected) => secret_matches(expected, presented.as_bytes()),
        None => false,
    };
    if !authorized {
        return (StatusCode::FORBIDDEN, Json(json!({"status": "forbidden"}))).into_response();
    }
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/plain")],
        challenge.clone(),
    )
        .into_response()
}

/// Résultat d'un message : définitif (acquitté) ou transitoire
/// (Meta doit réessayer, réponse `500`).
enum MessageOutcome {
    Done,
    Retry,
}

async fn process_message(
    state: &AppState,
    config: &WhatsAppMetaConfig,
    message: &MetaMessage,
) -> MessageOutcome {
    let refused = |reason: &str, sender: Option<&str>| {
        log_message(message, sender, &format!("refused:{reason}"), None);
        MessageOutcome::Done
    };
    // Numéro destinataire différent du numéro configuré : acquitté
    // et journalisé, sans ingestion ni téléchargement.
    if let Some(expected) = &config.phone_number_id {
        if message.phone_number_id.as_deref() != Some(expected.as_str()) {
            return refused("PHONE_NUMBER_MISMATCH", message.from.as_deref());
        }
    }
    // `from` absent (BSUID seul) : refus journalisé, le contrat
    // #176 exige un E.164 ; accepter un BSUID serait un autre lot.
    let Some(from) = message
        .from
        .as_deref()
        .filter(|from| !from.trim().is_empty())
    else {
        return refused("SENDER_UNKNOWN", None);
    };
    let Some(sender) = normalize_sender(from) else {
        return refused("SENDER_INVALID", Some(from));
    };
    // Routage #234 : lecture de la table une fois par message,
    // décision avant tout téléchargement. Erreur de lecture =
    // transitoire (Meta réessaiera), jamais d'acceptation par
    // défaut. Le dossier résolu remplace le dossier configuré
    // pour la remise partagée.
    let Some(default_tenant) = config.tenant_id.as_deref() else {
        log_message(message, Some(&sender), "retry", None);
        return MessageOutcome::Retry;
    };
    let rows = match sqlx::query(
        "SELECT phone_e164, tenant_id, revoked_at FROM whatsapp_senders \
         WHERE phone_e164 = $1",
    )
    .bind(&sender)
    .fetch_all(&state.pool)
    .await
    {
        Ok(rows) => rows,
        Err(_) => {
            log_message(message, Some(&sender), "retry", None);
            return MessageOutcome::Retry;
        }
    };
    let mut sender_rows = Vec::with_capacity(rows.len());
    for row in &rows {
        use sqlx::Row as _;
        let parsed = (|| -> Result<SenderRow, sqlx::Error> {
            Ok(SenderRow {
                phone_e164: row.try_get("phone_e164")?,
                tenant_id: row.try_get("tenant_id")?,
                revoked: row.try_get::<Option<String>, _>("revoked_at")?.is_some(),
            })
        })();
        match parsed {
            Ok(row) => sender_rows.push(row),
            Err(_) => {
                log_message(message, Some(&sender), "retry", None);
                return MessageOutcome::Retry;
            }
        }
    }
    let tenant_id = match resolve_intake_tenant(Some(&sender), &sender_rows, default_tenant) {
        IntakeDecision::Paired(tenant_id) | IntakeDecision::Known(tenant_id) => tenant_id,
        IntakeDecision::Refused(reason) => return refused(reason, Some(&sender)),
    };
    // Le wamid est la clé de déduplication : trop long (> 128,
    // limite #176) ou illisible = refus, jamais tronqué.
    let Some(wamid) = message.wamid.as_deref().filter(|wamid| {
        !wamid.is_empty() && wamid.chars().count() <= 128 && !wamid.chars().any(char::is_control)
    }) else {
        return refused("WAMID_INVALID", Some(&sender));
    };
    // Horodatage Unix borné (2000-2100) : hors borne, refus
    // définitif plutôt qu'une date fabriquée par débordement.
    let Some(received_at) = message
        .timestamp
        .as_deref()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|value| (946_684_800..=4_102_444_800).contains(value))
        .map(crate::ingestion::format_iso)
    else {
        return refused("TIMESTAMP_INVALID", Some(&sender));
    };
    let Some(media_id) = message
        .media_id
        .as_deref()
        .filter(|id| !id.is_empty() && id.len() <= 256)
    else {
        return refused("MEDIA_MISSING", Some(&sender));
    };
    let Some(webhook_mime) = message.mime_type.as_deref() else {
        return refused("MIME_MISSING", Some(&sender));
    };
    if !ALLOWED_MIME_TYPES.contains(&webhook_mime) {
        return refused("MIME_NOT_ALLOWED", Some(&sender));
    }
    let Some(access_token) = config.access_token.as_deref() else {
        log_message(message, Some(&sender), "retry", None);
        return MessageOutcome::Retry;
    };
    // Téléchargement derrière le trait ; `404` = une seule
    // nouvelle tentative, puis abandon journalisé acquitté `200`.
    let mut attempt = 0;
    let download = loop {
        attempt += 1;
        match state
            .whatsapp_meta_source
            .fetch(media_id, access_token)
            .await
        {
            Ok(download) => break download,
            Err(MediaError::NotFound) if attempt < 2 => continue,
            Err(MediaError::NotFound) => return refused("MEDIA_NOT_FOUND", Some(&sender)),
            Err(MediaError::Definitive(reason)) => return refused(reason, Some(&sender)),
            Err(MediaError::Transient) => {
                log_message(message, Some(&sender), "retry", None);
                return MessageOutcome::Retry;
            }
        }
    };
    // Recoupements définitifs : Meta n'y peut rien, réessayer ne
    // changerait rien, acquitté `200`.
    if download
        .announced_file_size
        .is_some_and(|size| size > MAX_FILE_BYTES as u64)
        || download.bytes.len() > MAX_FILE_BYTES
    {
        return refused("MEDIA_TOO_LARGE", Some(&sender));
    }
    if download.bytes.is_empty() {
        return refused("MEDIA_EMPTY", Some(&sender));
    }
    for announced in [
        download.announced_mime_type.as_deref(),
        download.content_type.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        if !ALLOWED_MIME_TYPES.contains(&announced) {
            return refused("MIME_NOT_ALLOWED", Some(&sender));
        }
        if announced != webhook_mime {
            return refused("MIME_MISMATCH", Some(&sender));
        }
    }
    let computed = Sha256::digest(&download.bytes);
    for announced in [
        message.sha256.as_deref(),
        download.announced_sha256.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        match decode_base64(announced) {
            Some(expected) if expected.as_slice() == computed.as_slice() => {}
            _ => {
                // temporaire, #233 : formes annoncées seulement,
                // refus et réponse inchangés.
                eprintln!(
                    "{}",
                    sha256_diag_line(
                        message.sha256.as_deref(),
                        download.announced_sha256.as_deref()
                    )
                );
                return refused("SHA256_MISMATCH", Some(&sender));
            }
        }
    }
    // Remise à l'intake #176 par la fonction partagée : quota,
    // déduplication sha256, audit et pipeline inchangés. Aucun
    // `financial_account_id`, comme dans #176.
    match receive(
        state,
        &tenant_id,
        &sender,
        wamid,
        &received_at,
        webhook_mime,
        &download.bytes,
    )
    .await
    {
        Ok(IntakeReceiveOutcome::Created(document_id)) => {
            log_message(message, Some(&sender), "ingested", Some(&document_id));
            MessageOutcome::Done
        }
        Ok(IntakeReceiveOutcome::Duplicate(document_id)) => {
            log_message(message, Some(&sender), "duplicate", Some(&document_id));
            MessageOutcome::Done
        }
        // Quota dépassé, tenant disparu, ingestion indisponible,
        // échec interne : transitoire, Meta réessaiera jusqu'à
        // 7 jours ; l'idempotence fait retomber un renvoi déjà
        // ingéré sur `duplicate`.
        Err(
            IntakeReceiveError::QuotaExceeded
            | IntakeReceiveError::TenantNotFound
            | IntakeReceiveError::IngestionUnavailable
            | IntakeReceiveError::Internal(_),
        ) => {
            log_message(message, Some(&sender), "retry", None);
            MessageOutcome::Retry
        }
        // Refus définitifs de la remise (déjà pré-contrôlés ici) :
        // acquittés, rien ne changerait au renvoi.
        Err(
            IntakeReceiveError::InvalidRequest
            | IntakeReceiveError::UnsupportedMediaType
            | IntakeReceiveError::EmptyFile
            | IntakeReceiveError::PayloadTooLarge,
        ) => refused("INTAKE_REFUSED", Some(&sender)),
    }
}

/// `POST /webhooks/whatsapp` : événements Meta. Corps brut lu
/// avant tout parsing (la signature porte sur ces octets), limite
/// 4 Mio par route (`413` au-delà), signature absente/mal formée/
/// différente `401` sans rien créer ni télécharger, flag fermé
/// `503`. Payload illisible ou inconnu : `200` et journal (Meta ne
/// produira jamais une forme valide d'une forme illisible).
/// `500` si au moins un message a échoué de façon transitoire.
/// Aucun détail, token ni numéro dans la réponse.
pub(crate) async fn receive_webhook(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let config = state.whatsapp_meta.clone();
    if !config.enabled {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"status": "disabled"})),
        )
            .into_response();
    }
    let presented = headers
        .get("x-hub-signature-256")
        .and_then(|value| value.to_str().ok());
    let authorized = match config.app_secret.as_deref() {
        Some(secret) => signature_valid(secret, presented, &body),
        None => false,
    };
    if !authorized {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"status": "unauthorized"})),
        )
            .into_response();
    }
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .split(';')
        .next()
        .unwrap_or_default()
        .trim();
    if content_type != "application/json" {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"status": "bad_request"})),
        )
            .into_response();
    }
    let parsed = match serde_json::from_slice::<Value>(&body) {
        Ok(value) => parse_payload(&value),
        Err(_) => ParsedPayload {
            messages: Vec::new(),
            ignored: 1,
        },
    };
    if parsed.ignored > 0 {
        eprintln!("whatsapp_meta ignored={}", parsed.ignored);
    }
    // Chaque message indépendamment : l'échec de l'un ne bloque
    // pas les autres ; un seul échec transitoire suffit pour 500.
    let mut retry = false;
    for message in &parsed.messages {
        if matches!(
            process_message(&state, &config, message).await,
            MessageOutcome::Retry
        ) {
            retry = true;
        }
    }
    if retry {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"status": "retry"})),
        )
            .into_response()
    } else {
        (StatusCode::OK, Json(json!({"status": "ok"}))).into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_env(name: &str) -> Option<String> {
        match name {
            "OHADA_WHATSAPP_META_ENABLED" => Some("true".to_owned()),
            "OHADA_WHATSAPP_META_APP_SECRET" => Some("app-secret-fictif".to_owned()),
            "OHADA_WHATSAPP_META_VERIFY_TOKEN" => Some("v".repeat(32)),
            "OHADA_WHATSAPP_META_ACCESS_TOKEN" => Some("access-token-fictif".to_owned()),
            "OHADA_WHATSAPP_META_TENANT_ID" => Some("tenant-a".to_owned()),
            "OHADA_WHATSAPP_INTAKE_SECRET" => Some("i".repeat(32)),
            _ => None,
        }
    }

    #[test]
    fn config_flag_closed_by_default_and_rest_ignored() {
        let config = parse_whatsapp_meta_config(|_| None).expect("disabled");
        assert!(!config.enabled);
        let config = parse_whatsapp_meta_config(|name| match name {
            "OHADA_WHATSAPP_META_ENABLED" => Some("false".to_owned()),
            "OHADA_WHATSAPP_META_VERIFY_TOKEN" => Some("court".to_owned()),
            _ => None,
        })
        .expect("flag fermé : reste ignoré");
        assert!(!config.enabled);
        assert!(config.app_secret.is_none());
    }

    #[test]
    fn config_invalid_values_block_startup_without_leaking_secret() {
        for missing in [
            "OHADA_WHATSAPP_META_APP_SECRET",
            "OHADA_WHATSAPP_META_VERIFY_TOKEN",
            "OHADA_WHATSAPP_META_ACCESS_TOKEN",
            "OHADA_WHATSAPP_META_TENANT_ID",
            "OHADA_WHATSAPP_INTAKE_SECRET",
        ] {
            let error = parse_whatsapp_meta_config(|name| {
                if name == missing {
                    None
                } else {
                    valid_env(name)
                }
            })
            .expect_err("obligatoire manquant refusé");
            assert!(error.to_string().contains(missing), "{error}");
            assert!(!error.to_string().contains("fictif"), "{error}");
        }
        for (name, value) in [
            ("OHADA_WHATSAPP_META_ENABLED", "oui"),
            ("OHADA_WHATSAPP_META_VERIFY_TOKEN", "trop-court"),
            ("OHADA_WHATSAPP_INTAKE_SECRET", "trop-court"),
            ("OHADA_WHATSAPP_META_PHONE_NUMBER_ID", "abc"),
            ("OHADA_WHATSAPP_META_ALLOWED_SENDERS", "22890000000"),
            (
                "OHADA_WHATSAPP_META_ALLOWED_SENDERS",
                "+22890000000,pas-un-numero",
            ),
            ("OHADA_WHATSAPP_META_TENANT_ID", "tenant a"),
        ] {
            let error = parse_whatsapp_meta_config(|key| {
                if key == name {
                    Some(value.to_owned())
                } else {
                    valid_env(key)
                }
            })
            .expect_err("config invalide refusée");
            assert!(!error.to_string().contains("fictif"), "{error}");
        }
        let config = parse_whatsapp_meta_config(|name| match name {
            "OHADA_WHATSAPP_META_PHONE_NUMBER_ID" => Some("123456789".to_owned()),
            "OHADA_WHATSAPP_META_ALLOWED_SENDERS" => Some("+22890000000, +33612345678".to_owned()),
            other => valid_env(other),
        })
        .expect("config valide");
        assert!(config.enabled);
        assert_eq!(config.tenant_id.as_deref(), Some("tenant-a"));
        assert_eq!(config.phone_number_id.as_deref(), Some("123456789"));
        assert_eq!(config.allowed_senders.len(), 2);
        let debug = format!("{config:?}");
        assert!(!debug.contains("fictif"), "{debug}");
        assert!(!debug.contains(&"v".repeat(32)), "{debug}");
    }

    #[test]
    fn signature_known_vector_and_malformed_headers() {
        // Vecteur HMAC-SHA256 connu : clé "key".
        let body = b"The quick brown fox jumps over the lazy dog";
        let valid = "sha256=f7bc83f430538424b13298e6aa6fb143ef4d59a14946175997479dbc2d1a3cd8";
        assert!(signature_valid(b"key", Some(valid), body));
        assert!(!signature_valid(b"autre-cle", Some(valid), body));
        assert!(!signature_valid(b"key", Some(valid), b"autre corps"));
        for malformed in [
            None,
            Some(""),
            Some("f7bc83f430538424b13298e6aa6fb143ef4d59a14946175997479dbc2d1a3cd8"),
            Some("sha1=f7bc83f430538424b13298e6aa6fb143ef4d59a14946175997479dbc2d1a3cd8"),
            // Hex majuscule refusé (format Meta : minuscule).
            Some("sha256=F7BC83F430538424B13298E6AA6FB143EF4D59A14946175997479DBC2D1A3CD8"),
            // Longueur fausse.
            Some("sha256=f7bc83"),
            Some("sha256=f7bc83f430538424b13298e6aa6fb143ef4d59a14946175997479dbc2d1a3cd8ff"),
            Some("sha256=zzzz83f430538424b13298e6aa6fb143ef4d59a14946175997479dbc2d1a3cd8"),
        ] {
            assert!(!signature_valid(b"key", malformed, body), "{malformed:?}");
        }
    }

    #[test]
    fn payload_parsing_keeps_documents_and_images_counts_the_rest() {
        let value = json!({
            "object": "whatsapp_business_account",
            "entry": [
                {"id": "waba-fictif", "changes": [
                    {"field": "messages", "value": {
                        "messaging_product": "whatsapp",
                        "metadata": {"phone_number_id": "123456789"},
                        "contacts": [{"wa_id": "22890000000"}],
                        "messages": [
                            {"id": "wamid.doc", "from": "22890000000",
                             "from_user_id": "bsuid-fictif", "timestamp": "1767000000",
                             "type": "document",
                             "document": {"id": "media-1", "mime_type": "application/pdf",
                                          "sha256": "abc=", "filename": "facture.pdf"}},
                            {"id": "wamid.txt", "from": "22890000000",
                             "timestamp": "1767000001", "type": "text",
                             "text": {"body": "bonjour"}},
                            {"id": "wamid.img", "from_user_id": "bsuid-seul",
                             "timestamp": "1767000002", "type": "image",
                             "image": {"id": "media-2", "mime_type": "image/jpeg",
                                       "sha256": "def="}}
                        ],
                        "statuses": [{"id": "wamid.doc", "status": "delivered"}]
                    }},
                    {"field": "account_update", "value": {}}
                ]},
                {"id": "waba-fictif-2", "changes": [
                    {"field": "messages", "value": {
                        "metadata": {"phone_number_id": "123456789"},
                        "messages": [
                            {"id": "wamid.sans-doc", "from": "22890000000",
                             "timestamp": "1767000003", "type": "document"}
                        ]
                    }}
                ]}
            ]
        });
        let parsed = parse_payload(&value);
        assert_eq!(parsed.messages.len(), 3);
        // text + statuses + account_update ignorés et comptés.
        assert_eq!(parsed.ignored, 3);
        assert_eq!(parsed.messages[0].media_id.as_deref(), Some("media-1"));
        assert_eq!(
            parsed.messages[0].phone_number_id.as_deref(),
            Some("123456789")
        );
        assert!(parsed.messages[1].from.is_none());
        assert_eq!(
            parsed.messages[1].from_user_id.as_deref(),
            Some("bsuid-seul")
        );
        assert!(parsed.messages[2].media_id.is_none());
        // Payload d'essai / inconnu : ignoré, jamais d'erreur.
        for unknown in [
            json!({"object": "page", "entry": []}),
            json!({"sample": true}),
            json!({"object": "whatsapp_business_account"}),
            json!([]),
        ] {
            let parsed = parse_payload(&unknown);
            assert!(parsed.messages.is_empty());
            assert_eq!(parsed.ignored, 1);
        }
    }

    #[test]
    fn sender_normalization_masking_and_base64() {
        assert_eq!(
            normalize_sender("22890000000").as_deref(),
            Some("+22890000000")
        );
        assert_eq!(
            normalize_sender("+228 90 00 00 00").as_deref(),
            Some("+22890000000")
        );
        assert_eq!(
            normalize_sender("33612345678").as_deref(),
            Some("+33612345678")
        );
        for invalid in ["", "1234567", "022890000000", "2289000000000000"] {
            assert_eq!(normalize_sender(invalid), None, "{invalid}");
        }
        assert_eq!(masked_sender(Some("+22890000000")), "***0000");
        assert_eq!(masked_sender(Some("+33612345678")), "***5678");
        assert_eq!(masked_sender(None), "***");
        // sha256("") base64 connu.
        let empty = Sha256::digest(b"");
        assert_eq!(
            decode_base64("47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU=").as_deref(),
            Some(empty.as_slice())
        );
        assert_eq!(
            decode_base64("aGVsbG8=").as_deref(),
            Some(b"hello".as_slice())
        );
        for invalid in ["", "a", "aGVsbG8*", "===="] {
            assert_eq!(decode_base64(invalid), None, "{invalid}");
        }
    }

    #[test]
    fn fingerprint_shape_classifies_without_leaking_value() {
        // temporaire, #233
        let standard = fingerprint_shape("47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU=");
        assert_eq!(
            standard,
            FingerprintShape {
                len: 44,
                alphabet: "base64-standard",
                whitespace: false,
                padding: true,
                decoded_len: Some(32),
            }
        );
        assert_eq!(
            fingerprint_shape("U29tZVN0cmluZzMyQnl0ZXM=").alphabet,
            "base64-standard"
        );
        let url_safe = fingerprint_shape("47DEQpj8HBSa-_TImW-5JCeuQeRkm5NMpJWZG3hSuFU=");
        assert_eq!(url_safe.alphabet, "base64-url-safe");
        assert_eq!(url_safe.decoded_len, None);
        // Hexadécimal 64 : décodé comme base64 en 48 octets, la
        // forme journalisée distingue les deux causes.
        let hex =
            fingerprint_shape("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(hex.alphabet, "hex");
        assert_eq!(hex.len, 64);
        assert_eq!(hex.decoded_len, Some(48));
        assert_eq!(fingerprint_shape("").alphabet, "inconnu");
        assert_eq!(fingerprint_shape("").decoded_len, None);
        assert_eq!(fingerprint_shape("a").len, 1);
        assert_eq!(fingerprint_shape("a").decoded_len, None);
        let newline = fingerprint_shape("aGVsbG8=\n");
        assert!(newline.whitespace);
        assert!(!newline.padding);
        let trailing = fingerprint_shape("aGVsbG8= ");
        assert!(trailing.whitespace);
        assert_eq!(trailing.decoded_len, Some(5));
        assert_eq!(fingerprint_shape("aGVs+bG8-_").alphabet, "mixte");
        assert_eq!(fingerprint_shape("empreinte-é").alphabet, "inconnu");
        // La ligne ne porte aucune valeur annoncée.
        let announced = "47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU=";
        let line = sha256_diag_line(Some(announced), None);
        assert_eq!(
            line,
            "whatsapp_meta sha256_diag webhook=len=44,alphabet=base64-standard,\
             blancs=false,padding=true,decode=ok:32 graph=absent computed_len=32"
        );
        assert!(!line.contains(announced));
        assert!(!line.contains("47DEQpj8"));
    }

    #[test]
    fn intake_routing_decision_matrix_234() {
        let row = |phone: &str, tenant: Option<&str>, revoked: bool| SenderRow {
            phone_e164: phone.to_owned(),
            tenant_id: tenant.map(str::to_owned),
            revoked,
        };
        let rows = vec![
            row("+22890000001", Some("dossier-a"), false),
            row("+22890000002", Some("dossier-a"), false),
            row("+22890000003", None, false),
            row("+22890000004", Some("dossier-b"), true),
        ];
        // Appairé : son dossier, quel que soit le défaut. Deux
        // numéros du même dossier routent pareil.
        assert_eq!(
            resolve_intake_tenant(Some("22890000001"), &rows, "defaut"),
            IntakeDecision::Paired("dossier-a".to_owned())
        );
        assert_eq!(
            resolve_intake_tenant(Some("+22890000002"), &rows, "defaut"),
            IntakeDecision::Paired("dossier-a".to_owned())
        );
        // Source connue sans dossier : dossier par défaut.
        assert_eq!(
            resolve_intake_tenant(Some("22890000003"), &rows, "defaut"),
            IntakeDecision::Known("defaut".to_owned())
        );
        // Absent table non vide, révoqué seul, table vide : refus.
        for (from, table) in [
            (Some("22890000009"), rows.as_slice()),
            (Some("22890000004"), rows.as_slice()),
            (Some("22890000001"), &[][..]),
        ] {
            assert_eq!(
                resolve_intake_tenant(from, table, "defaut"),
                IntakeDecision::Refused("SENDER_NOT_PAIRED")
            );
        }
        // BSUID seul et malformé : refus nommés distincts.
        assert_eq!(
            resolve_intake_tenant(None, &rows, "defaut"),
            IntakeDecision::Refused("SENDER_UNKNOWN")
        );
        assert_eq!(
            resolve_intake_tenant(Some("123"), &rows, "defaut"),
            IntakeDecision::Refused("SENDER_INVALID")
        );
        // Révoqué + réenregistré actif : la ligne active décide.
        let rows = vec![
            row("+22890000005", Some("dossier-b"), true),
            row("+22890000005", None, false),
        ];
        assert_eq!(
            resolve_intake_tenant(Some("22890000005"), &rows, "defaut"),
            IntakeDecision::Known("defaut".to_owned())
        );
    }
}
