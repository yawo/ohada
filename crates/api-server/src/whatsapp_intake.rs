//! Canal WhatsApp (#176) : route d'intake normalisée et liste des
//! pièces reçues.
//!
//! `POST /intake/whatsapp/{tenant_id}` reçoit un envoi déjà
//! normalisé par un connecteur (Meta Cloud API retenu, lot séparé) :
//! corps binaire brut, métadonnées en en-têtes `X-Intake-*`,
//! authentification par secret partagé comparé à temps constant.
//! Aucun appel réseau sortant, aucune session, aucun
//! `financial_account_id` : un expéditeur ne choisit pas le compte.
//! Le document traverse ensuite le pipeline d'ingestion existant
//! sans changement, après la réponse (`tokio::spawn`) ;
//! `resume_pending_ingestions` reste le filet de sécurité.
//!
//! Flag fermé par défaut (`OHADA_WHATSAPP_INTAKE_ENABLED`) : la
//! route répond `503 WHATSAPP_INTAKE_DISABLED` et ne crée rien.
//! Le secret ne vit que dans l'environnement : jamais en base,
//! jamais dans une réponse, un journal ou l'audit de provenance.

use crate::ingestion::{
    ingest_bytes, now_iso, process_document, IngestBytes, IngestBytesOutcome, IngestionCommand,
    IngestionOutcome, ALLOWED_MIME_TYPES, MAX_FILE_BYTES,
};
use crate::{authenticate, bad_request, require_tenant_path, ApiError, ApiScope, AppState};
use axum::{
    body::{to_bytes, Body},
    extract::{Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::IntoResponse,
    Json,
};
use hmac::{Hmac, Mac};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::Sha256;
use sqlx::Row;
use std::sync::Arc;

pub(crate) const WHATSAPP_INTAKE_ACTOR: &str = "system:whatsapp-intake";

/// Configuration du canal WhatsApp (#176), portée par un seul
/// champ d'`AppState`, à côté de `sn_enabled`. Le secret n'est
/// jamais affiché : pas de `Debug` dérivé sur la valeur.
#[derive(Clone, Default)]
pub struct WhatsAppIntakeConfig {
    enabled: bool,
    secret: Option<Arc<Vec<u8>>>,
    max_per_hour: i64,
}

impl std::fmt::Debug for WhatsAppIntakeConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("WhatsAppIntakeConfig")
            .field("enabled", &self.enabled)
            .field("secret", &self.secret.as_ref().map(|_| "<redacted>"))
            .field("max_per_hour", &self.max_per_hour)
            .finish()
    }
}

impl WhatsAppIntakeConfig {
    pub fn disabled() -> Self {
        Self {
            enabled: false,
            secret: None,
            max_per_hour: 60,
        }
    }

    /// Construction directe (tests) : mêmes règles que le parseur
    /// d'environnement — flag ouvert exige un secret d'au moins
    /// 32 octets et un quota strictement positif.
    pub fn new(enabled: bool, secret: Option<Vec<u8>>, max_per_hour: i64) -> anyhow::Result<Self> {
        if max_per_hour <= 0 {
            anyhow::bail!("OHADA_WHATSAPP_INTAKE_MAX_PER_HOUR must be a positive integer");
        }
        if enabled {
            match &secret {
                Some(secret) if secret.len() >= 32 => {}
                _ => anyhow::bail!(
                    "OHADA_WHATSAPP_INTAKE_SECRET is required (at least 32 bytes) \
                     when OHADA_WHATSAPP_INTAKE_ENABLED is on"
                ),
            }
        }
        Ok(Self {
            enabled,
            secret: secret.map(Arc::new),
            max_per_hour,
        })
    }
}

/// Parse strict de la configuration d'intake (#176), avant toute
/// opération DB : flag illisible, quota illisible ou non positif,
/// flag ouvert sans secret d'au moins 32 octets = démarrage
/// bloqué. Flag fermé : le secret est ignoré (rollback par flag),
/// le quota reste validé. Aucune valeur de secret dans les erreurs.
pub fn parse_whatsapp_intake_config(
    get: impl Fn(&str) -> Option<String>,
) -> anyhow::Result<WhatsAppIntakeConfig> {
    let enabled = match get("OHADA_WHATSAPP_INTAKE_ENABLED").as_deref() {
        None | Some("false") | Some("0") => false,
        Some("true") | Some("1") => true,
        Some(_) => anyhow::bail!("OHADA_WHATSAPP_INTAKE_ENABLED invalid value"),
    };
    let max_per_hour = match get("OHADA_WHATSAPP_INTAKE_MAX_PER_HOUR") {
        None => 60,
        Some(value) => value
            .trim()
            .parse::<i64>()
            .ok()
            .filter(|maximum| *maximum > 0)
            .ok_or_else(|| {
                anyhow::anyhow!("OHADA_WHATSAPP_INTAKE_MAX_PER_HOUR must be a positive integer")
            })?,
    };
    let secret = if enabled {
        get("OHADA_WHATSAPP_INTAKE_SECRET").map(String::into_bytes)
    } else {
        None
    };
    WhatsAppIntakeConfig::new(enabled, secret, max_per_hour)
}

/// Comparaison à temps constant du secret présenté : les deux
/// valeurs sont réduites par HMAC-SHA256 (clé de domaine fixe),
/// puis les empreintes de même longueur sont comparées sans
/// court-circuit. Ni `==` sur les chaînes, ni fuite de longueur.
pub(crate) fn secret_matches(expected: &[u8], presented: &[u8]) -> bool {
    fn digest(value: &[u8]) -> [u8; 32] {
        let mut mac = Hmac::<Sha256>::new_from_slice(b"ohada-whatsapp-intake-secret")
            .unwrap_or_else(|_| Hmac::<Sha256>::new_from_slice(b"ohada").expect("hmac key"));
        mac.update(value);
        mac.finalize().into_bytes().into()
    }
    let expected = digest(expected);
    let presented = digest(presented);
    let mut diff = 0u8;
    for (left, right) in expected.iter().zip(presented.iter()) {
        diff |= left ^ right;
    }
    diff == 0
}

/// E.164 strict : `+`, premier chiffre non nul, 7 à 15 chiffres.
pub(crate) fn valid_e164(value: &str) -> bool {
    let Some(digits) = value.strip_prefix('+') else {
        return false;
    };
    (7..=15).contains(&digits.len())
        && !digits.starts_with('0')
        && digits.bytes().all(|byte| byte.is_ascii_digit())
}

/// Jours depuis l'époque Unix (algorithme civil de Howard
/// Hinnant, inverse de `civil_from_days` d'`ingestion`).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let month_prime = if month > 2 { month - 3 } else { month + 9 } as i64;
    let day_of_year = (153 * month_prime + 2) / 5 + i64::from(day) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// ISO-8601 avec fuseau explicite (`Z` ou `±HH:MM`), normalisé en
/// UTC `YYYY-MM-DDTHH:MM:SSZ` — le format de `received_at`, donc
/// comparable en chaîne pour le quota et l'ordre de la liste.
/// Date/heure invalide ou fuseau absent : `None`.
fn normalize_received_at(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    if bytes.len() < 20 {
        return None;
    }
    let number = |range: std::ops::Range<usize>| -> Option<i64> { value.get(range)?.parse().ok() };
    if bytes.get(4) != Some(&b'-')
        || bytes.get(7) != Some(&b'-')
        || bytes.get(10) != Some(&b'T')
        || bytes.get(13) != Some(&b':')
        || bytes.get(16) != Some(&b':')
    {
        return None;
    }
    let year = number(0..4)?;
    let month = u32::try_from(number(5..7)?).ok()?;
    let day = u32::try_from(number(8..10)?).ok()?;
    let hour = number(11..13)?;
    let minute = number(14..16)?;
    let second = number(17..19)?;
    if !(1..=12).contains(&month)
        || day == 0
        || day > days_in_month(year, month)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }
    let rest = value.get(19..)?;
    let rest = match rest.strip_prefix('.') {
        Some(fraction) => {
            let digits = fraction
                .bytes()
                .take_while(|byte| byte.is_ascii_digit())
                .count();
            if digits == 0 {
                return None;
            }
            fraction.get(digits..)?
        }
        None => rest,
    };
    let offset_seconds = if rest == "Z" {
        0
    } else {
        let sign = match rest.as_bytes().first() {
            Some(b'+') => 1i64,
            Some(b'-') => -1i64,
            _ => return None,
        };
        if rest.len() != 6 || rest.as_bytes().get(3) != Some(&b':') {
            return None;
        }
        let offset_hour: i64 = rest.get(1..3)?.parse().ok()?;
        let offset_minute: i64 = rest.get(4..6)?.parse().ok()?;
        if offset_hour > 14 || offset_minute > 59 || (offset_hour == 14 && offset_minute != 0) {
            return None;
        }
        sign * (offset_hour * 3_600 + offset_minute * 60)
    };
    let epoch = days_from_civil(year, month, day) * 86_400 + hour * 3_600 + minute * 60 + second
        - offset_seconds;
    let epoch = u64::try_from(epoch).ok()?;
    Some(crate::ingestion::format_iso(epoch))
}

fn coded_error(status: StatusCode, code: &'static str) -> ApiError {
    ApiError::new(status, code)
}

/// Issue d'une remise à l'intake (#176), partagée entre le
/// wrapper HTTP et le connecteur Meta (#179) : aucune duplication
/// du quota, de l'idempotence, de l'audit ni du lancement pipeline.
#[derive(Debug)]
pub(crate) enum IntakeReceiveOutcome {
    Created(String),
    Duplicate(String),
}

/// Refus/échec de la remise partagée. Le wrapper HTTP les traduit
/// en codes stables (#176) ; le connecteur Meta (#179) distingue
/// définitif (acquitté 200) et transitoire (500, Meta réessaie).
#[derive(Debug)]
pub(crate) enum IntakeReceiveError {
    TenantNotFound,
    InvalidRequest,
    UnsupportedMediaType,
    EmptyFile,
    PayloadTooLarge,
    IngestionUnavailable,
    QuotaExceeded,
    Internal(ApiError),
}

impl From<sqlx::Error> for IntakeReceiveError {
    fn from(error: sqlx::Error) -> Self {
        Self::Internal(ApiError::from(error))
    }
}

/// Remise partagée à l'intake (#176/#179) : validations (tenant,
/// expéditeur E.164, wamid ≤ 128, horodatage, MIME, taille),
/// quota horaire, `ingest_bytes` (sha256, déduplication tout
/// canal), audit `DOCUMENT_RECEIVED`, lancement du pipeline après
/// création. La vérification du secret d'intake reste dans le
/// wrapper HTTP : le webhook Meta est authentifié par sa
/// signature, pas par ce secret. Aucun `financial_account_id`.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn receive(
    state: &AppState,
    tenant_id: &str,
    sender: &str,
    message_id: &str,
    received_at: &str,
    mime_type: &str,
    bytes: &[u8],
) -> Result<IntakeReceiveOutcome, IntakeReceiveError> {
    let tenant_exists: Option<String> = sqlx::query_scalar("SELECT id FROM tenants WHERE id = $1")
        .bind(tenant_id)
        .fetch_optional(&state.pool)
        .await?;
    if tenant_exists.is_none() {
        return Err(IntakeReceiveError::TenantNotFound);
    }
    let Some(received_at) = normalize_received_at(received_at) else {
        return Err(IntakeReceiveError::InvalidRequest);
    };
    if !valid_e164(sender)
        || message_id.is_empty()
        || message_id.chars().count() > 128
        || message_id.chars().any(char::is_control)
    {
        return Err(IntakeReceiveError::InvalidRequest);
    }
    if !ALLOWED_MIME_TYPES.contains(&mime_type) {
        return Err(IntakeReceiveError::UnsupportedMediaType);
    }
    let Some(ingestion) = state.ingestion() else {
        return Err(IntakeReceiveError::IngestionUnavailable);
    };
    if bytes.is_empty() {
        return Err(IntakeReceiveError::EmptyFile);
    }
    if bytes.len() > MAX_FILE_BYTES {
        return Err(IntakeReceiveError::PayloadTooLarge);
    }
    let since = crate::ingestion::iso_offset_seconds(-3_600);
    let outcome = ingest_bytes(
        &ingestion,
        &state.pool,
        IngestBytes {
            tenant_id,
            channel: "WHATSAPP",
            bytes,
            mime_type,
            financial_account_id: None,
            received_at: &received_at,
            audit: Some((
                WHATSAPP_INTAKE_ACTOR,
                json!({
                    "channel": "WHATSAPP",
                    "sender": sender,
                    "provider_message_id": message_id,
                    "received_at": received_at,
                }),
            )),
            quota: Some((state.whatsapp_intake.max_per_hour, &since)),
        },
    )
    .await
    .map_err(IntakeReceiveError::Internal)?;
    match outcome {
        IngestBytesOutcome::Duplicate(document_id) => {
            Ok(IntakeReceiveOutcome::Duplicate(document_id))
        }
        IngestBytesOutcome::QuotaExceeded => Err(IntakeReceiveError::QuotaExceeded),
        IngestBytesOutcome::Created(document_id) => {
            // Pipeline inchangé, après la création : l'appelant ne
            // bloque pas sur le fournisseur. Un échec avant toute
            // étape est persisté comme pour l'import ; la reprise
            // automatique reste le filet de sécurité.
            let state = state.clone();
            let tenant_id = tenant_id.to_owned();
            let spawned_document_id = document_id.clone();
            tokio::spawn(async move {
                let command = IngestionCommand {
                    tenant_id: tenant_id.clone(),
                    document_id: spawned_document_id.clone(),
                    actor: WHATSAPP_INTAKE_ACTOR.to_owned(),
                    force: false,
                    statement_account_id: None,
                };
                match process_document(&ingestion, &state.pool, &command).await {
                    Ok(IngestionOutcome::Completed(Some(outcome))) => {
                        if let Some(task_id) = &outcome.hitl_task_id {
                            state.notify_pending_hitl(&tenant_id, task_id);
                        }
                        if let Some(case_id) = &outcome.blocked_case_id {
                            state.notify_pending_hitl(&tenant_id, case_id);
                        }
                    }
                    Ok(_) => {}
                    Err(error) => {
                        let _ = crate::ingestion::persist_error(
                            &state.pool,
                            &tenant_id,
                            &spawned_document_id,
                            &error,
                        )
                        .await;
                    }
                }
            });
            Ok(IntakeReceiveOutcome::Created(document_id))
        }
    }
}

/// `POST /intake/whatsapp/{tenant_id}` (#176) : sans session, le
/// connecteur n'envoie pas de cookie — `csrf_guard` ne s'applique
/// qu'à une session valide, la route n'est pas exemptée. Wrapper
/// mince : flag, secret à temps constant, en-têtes, borne de
/// lecture, puis remise partagée [`receive`].
pub(crate) async fn whatsapp_intake(
    State(state): State<AppState>,
    Path(tenant_id): Path<String>,
    headers: HeaderMap,
    request: axum::http::Request<Body>,
) -> Result<impl IntoResponse, ApiError> {
    let config = state.whatsapp_intake.clone();
    if !config.enabled {
        return Err(coded_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "WHATSAPP_INTAKE_DISABLED",
        ));
    }
    // Secret d'abord, sans dire pourquoi : absent, illisible ou
    // faux donnent la même réponse, rien n'est lu ni créé.
    let presented = headers.get("x-intake-secret").map(|value| value.as_bytes());
    let authorized = match (&config.secret, presented) {
        (Some(expected), Some(presented)) => secret_matches(expected, presented),
        _ => false,
    };
    if !authorized {
        return Err(coded_error(StatusCode::UNAUTHORIZED, "INTAKE_UNAUTHORIZED"));
    }
    let header_text = |name: &str| -> Option<String> {
        headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
    };
    let sender = header_text("x-intake-sender");
    let message_id = header_text("x-intake-message-id");
    let received_at = match headers.get("x-intake-received-at") {
        None => Some(now_iso()),
        Some(value) => value
            .to_str()
            .ok()
            .and_then(|value| normalize_received_at(value.trim())),
    };
    let (Some(sender), Some(message_id), Some(received_at)) = (sender, message_id, received_at)
    else {
        return Err(coded_error(
            StatusCode::BAD_REQUEST,
            "INVALID_INTAKE_REQUEST",
        ));
    };
    let mime_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_owned();
    // Borne lue avant allocation complète : au-delà de 20 Mio,
    // 413 sans document (même borne que l'import).
    let bytes = match to_bytes(request.into_body(), MAX_FILE_BYTES + 1).await {
        Ok(bytes) => bytes,
        Err(_) => {
            return Err(coded_error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "PAYLOAD_TOO_LARGE",
            ));
        }
    };
    match receive(
        &state,
        &tenant_id,
        &sender,
        &message_id,
        &received_at,
        &mime_type,
        &bytes,
    )
    .await
    {
        Ok(IntakeReceiveOutcome::Duplicate(document_id)) => Ok((
            StatusCode::OK,
            Json(json!({ "document_id": document_id, "duplicate": true })),
        )),
        Ok(IntakeReceiveOutcome::Created(document_id)) => Ok((
            StatusCode::ACCEPTED,
            Json(json!({
                "document_id": document_id,
                "channel": "WHATSAPP",
                "duplicate": false,
            })),
        )),
        Err(IntakeReceiveError::TenantNotFound) => {
            Err(coded_error(StatusCode::NOT_FOUND, "TENANT_NOT_FOUND"))
        }
        Err(IntakeReceiveError::InvalidRequest) => Err(coded_error(
            StatusCode::BAD_REQUEST,
            "INVALID_INTAKE_REQUEST",
        )),
        Err(IntakeReceiveError::UnsupportedMediaType) => Err(coded_error(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "UNSUPPORTED_MEDIA_TYPE",
        )),
        Err(IntakeReceiveError::EmptyFile) => Err(bad_request("uploaded file is empty")),
        Err(IntakeReceiveError::PayloadTooLarge) => Err(coded_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "PAYLOAD_TOO_LARGE",
        )),
        Err(IntakeReceiveError::IngestionUnavailable) => Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "ingestion not configured",
        )),
        Err(IntakeReceiveError::QuotaExceeded) => Err(coded_error(
            StatusCode::TOO_MANY_REQUESTS,
            "INTAKE_RATE_LIMITED",
        )),
        Err(IntakeReceiveError::Internal(error)) => Err(error),
    }
}

#[derive(Deserialize)]
pub(crate) struct ReceivedDocumentsQuery {
    limit: Option<i64>,
    channel: Option<String>,
}

/// Statut dérivé de la liste : même logique que le détail
/// document (`derive_status`), depuis les colonnes relues.
fn received_status(
    error_message: Option<&str>,
    entry_status: Option<&str>,
    blocked_status: Option<&str>,
    extraction_count: i64,
    triage_status: &str,
) -> &'static str {
    if error_message.is_some() {
        "ERROR"
    } else if entry_status == Some("PENDING_HITL") {
        "PENDING_HITL"
    } else if entry_status == Some("POSTED") {
        "POSTED"
    } else if entry_status == Some("REJECTED") || blocked_status == Some("REJECTED") {
        "REJECTED"
    } else if blocked_status == Some("BLOCKED") {
        "BLOCKED"
    } else if extraction_count > 0 {
        "EXTRACTED"
    } else {
        match triage_status {
            "ACCEPTED" => "ACCEPTED",
            "IGNORED" => "IGNORED",
            _ => "RECEIVED",
        }
    }
}

/// `GET /tenants/{tenant_id}/documents` (#176) : pièces reçues du
/// tenant du principal, de la plus récente à la plus ancienne.
/// Scope `read` ; chemin d'un autre tenant = 403. `sender` vient
/// de l'audit `DOCUMENT_RECEIVED`, `null` pour un import.
pub(crate) async fn list_received_documents(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(tenant_id): Path<String>,
    Query(query): Query<ReceivedDocumentsQuery>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let limit = query.limit.unwrap_or(50);
    if !(1..=200).contains(&limit) {
        return Err(bad_request("invalid limit"));
    }
    if let Some(channel) = &query.channel {
        if !matches!(
            channel.as_str(),
            "WHATSAPP" | "EMAIL" | "UPLOAD" | "BANK_STATEMENT" | "MOBILE_MONEY_STATEMENT"
        ) {
            return Err(bad_request("invalid channel"));
        }
    }
    let rows = sqlx::query(
        "SELECT d.id, d.received_at, d.channel, d.mime_type, d.doc_type, \
                d.triage_status, d.complexity, d.financial_account_id, d.error_message, \
                (SELECT COUNT(*) FROM statement_lines sl \
                  WHERE sl.tenant_id = d.tenant_id AND sl.document_id = d.id) \
                  AS statement_lines_count, \
                (SELECT COUNT(*) FROM extractions x \
                  WHERE x.tenant_id = d.tenant_id AND x.document_id = d.id) \
                  AS extraction_count, \
                (SELECT e.status FROM journal_entries e \
                  WHERE e.tenant_id = d.tenant_id AND e.document_id = d.id \
                  ORDER BY e.created_at DESC, e.id DESC LIMIT 1) AS entry_status, \
                (SELECT b.status FROM proposal_blocked_cases b \
                  WHERE b.tenant_id = d.tenant_id AND b.document_id = d.id \
                  ORDER BY b.created_at DESC, b.id DESC LIMIT 1) AS blocked_status, \
                (SELECT a.detail_json FROM audit_log a \
                  WHERE a.tenant_id = d.tenant_id \
                    AND a.action = 'DOCUMENT_RECEIVED' \
                    AND a.entity = 'SOURCE_DOCUMENT' AND a.entity_id = d.id \
                  ORDER BY a.at DESC, a.id DESC LIMIT 1) AS received_detail \
         FROM source_documents d \
         WHERE d.tenant_id = $1 AND ($2 IS NULL OR d.channel = $2) \
         ORDER BY d.received_at DESC, d.id DESC LIMIT $3",
    )
    .bind(&tenant_id)
    .bind(query.channel.as_deref())
    .bind(limit)
    .fetch_all(&state.pool)
    .await?;
    let mut documents = Vec::with_capacity(rows.len());
    for row in &rows {
        let error_message: Option<String> = row.try_get("error_message")?;
        let entry_status: Option<String> = row.try_get("entry_status")?;
        let blocked_status: Option<String> = row.try_get("blocked_status")?;
        let extraction_count: i64 = row.try_get("extraction_count")?;
        let triage_status: String = row.try_get("triage_status")?;
        let sender = row
            .try_get::<Option<String>, _>("received_detail")?
            .and_then(|detail| serde_json::from_str::<Value>(&detail).ok())
            .and_then(|detail| {
                detail
                    .get("sender")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            });
        documents.push(json!({
            "id": row.try_get::<String, _>("id")?,
            "received_at": row.try_get::<String, _>("received_at")?,
            "channel": row.try_get::<String, _>("channel")?,
            "sender": sender,
            "mime_type": row.try_get::<String, _>("mime_type")?,
            "doc_type": row.try_get::<Option<String>, _>("doc_type")?,
            "status": received_status(
                error_message.as_deref(),
                entry_status.as_deref(),
                blocked_status.as_deref(),
                extraction_count,
                &triage_status,
            ),
            "complexity": row.try_get::<Option<String>, _>("complexity")?,
            "financial_account_id": row.try_get::<Option<String>, _>("financial_account_id")?,
            "statement_lines_count": row.try_get::<i64, _>("statement_lines_count")?,
            "error_message": error_message,
        }));
    }
    Ok(Json(json!({ "documents": documents })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_flag_closed_by_default_and_secret_ignored() {
        let config = parse_whatsapp_intake_config(|_| None).expect("disabled");
        assert!(!config.enabled);
        assert_eq!(config.max_per_hour, 60);
        let config = parse_whatsapp_intake_config(|name| match name {
            "OHADA_WHATSAPP_INTAKE_ENABLED" => Some("false".to_owned()),
            "OHADA_WHATSAPP_INTAKE_SECRET" => Some("court".to_owned()),
            _ => None,
        })
        .expect("flag fermé : secret ignoré");
        assert!(!config.enabled);
        assert!(config.secret.is_none());
    }

    #[test]
    fn config_invalid_values_block_startup_without_leaking_secret() {
        for get in [
            |name: &str| (name == "OHADA_WHATSAPP_INTAKE_ENABLED").then(|| "oui".to_owned()),
            |name: &str| match name {
                "OHADA_WHATSAPP_INTAKE_ENABLED" => Some("true".to_owned()),
                _ => None,
            },
            |name: &str| match name {
                "OHADA_WHATSAPP_INTAKE_ENABLED" => Some("true".to_owned()),
                "OHADA_WHATSAPP_INTAKE_SECRET" => Some("trop-court".to_owned()),
                _ => None,
            },
            |name: &str| match name {
                "OHADA_WHATSAPP_INTAKE_MAX_PER_HOUR" => Some("zéro".to_owned()),
                _ => None,
            },
            |name: &str| match name {
                "OHADA_WHATSAPP_INTAKE_MAX_PER_HOUR" => Some("0".to_owned()),
                _ => None,
            },
            |name: &str| match name {
                "OHADA_WHATSAPP_INTAKE_MAX_PER_HOUR" => Some("-5".to_owned()),
                _ => None,
            },
        ] {
            let error = parse_whatsapp_intake_config(get).expect_err("config invalide refusée");
            assert!(!error.to_string().contains("trop-court"), "{error}");
        }
        let config = parse_whatsapp_intake_config(|name| match name {
            "OHADA_WHATSAPP_INTAKE_ENABLED" => Some("1".to_owned()),
            "OHADA_WHATSAPP_INTAKE_SECRET" => Some("s".repeat(32)),
            "OHADA_WHATSAPP_INTAKE_MAX_PER_HOUR" => Some("5".to_owned()),
            _ => None,
        })
        .expect("config valide");
        assert!(config.enabled);
        assert_eq!(config.max_per_hour, 5);
        assert!(!format!("{config:?}").contains(&"s".repeat(32)));
    }

    #[test]
    fn e164_and_received_at_validation() {
        assert!(valid_e164("+22890000000"));
        assert!(valid_e164("+33612345678"));
        for invalid in [
            "22890000000",
            "+02890000000",
            "+22890",
            "+2289000000000000",
            "+228 90000000",
            "",
        ] {
            assert!(!valid_e164(invalid), "{invalid}");
        }
        assert_eq!(
            normalize_received_at("2026-12-27T16:54:45Z").as_deref(),
            Some("2026-12-27T16:54:45Z")
        );
        assert_eq!(
            normalize_received_at("2026-12-27T17:54:45+01:00").as_deref(),
            Some("2026-12-27T16:54:45Z")
        );
        assert_eq!(
            normalize_received_at("2026-12-27T11:54:45.123-05:00").as_deref(),
            Some("2026-12-27T16:54:45Z")
        );
        for invalid in [
            "2026-12-27 16:54:45Z",
            "2026-12-27T16:54:45",
            "2026-02-30T16:54:45Z",
            "2026-13-27T16:54:45Z",
            "2026-12-27T25:54:45Z",
            "hier",
        ] {
            assert_eq!(normalize_received_at(invalid), None, "{invalid}");
        }
    }

    #[test]
    fn secret_comparison_accepts_only_exact_secret() {
        let expected = b"secret-de-test-32-octets-minimum!!";
        assert!(secret_matches(expected, expected));
        assert!(!secret_matches(
            expected,
            b"secret-de-test-32-octets-minimum!x"
        ));
        assert!(!secret_matches(expected, b"court"));
        assert!(!secret_matches(expected, b""));
    }
}
