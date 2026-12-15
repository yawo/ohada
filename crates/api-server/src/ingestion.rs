//! Document ingestion (#36): `POST /documents` upload and
//! `GET /documents/:id` status.
//!
//! Flow, in the same order as `crates/ai-pipeline`:
//!
//! ```text
//! upload -> sha256 -> idempotence (tenant_id, sha256) -> store file
//!   -> insert source_documents (RECEIVED) -> triage -> update triage
//!   -> Gemini extraction -> insert extraction
//!   -> statements: insert statement_lines (needs financial_account_id)
//!   -> invoices: entry stage (proposition #91 -> PENDING_HITL + tache HITL, #92)
//! ```
//!
//! Any pipeline error is persisted on the document (`error_message`) and
//! the document status becomes `ERROR`; the upload itself still returns
//! `201` with that status, so the caller can poll `GET /documents/:id`.
//! Nothing here panics on provider data: no `unwrap()` / `expect()` in
//! production code.
//!
//! # Why the entry stage is pluggable
//! Vertex mode saves the account suggestion, then (#92) sends a valid
//! purchase proposal to human validation: one `PENDING_HITL` entry and
//! exactly one HITL task per extraction, whatever the model confidence.
//! Only approval or a valid correction through the existing HITL API
//! posts it; rejection posts nothing. A refused proposal creates neither
//! entry nor task. Legacy mode defers imputation.
//!
//! # Upload formats
//!
//! - Raw binary: whole body is the file, `Content-Type` is its MIME type,
//!   metadata via query string (`?financial_account_id=...`).
//! - `multipart/form-data`: field `file` (binary) plus optional text field
//!   `financial_account_id`.
//!
//! Allowed MIME types: `application/pdf`, `image/png`, `image/jpeg`,
//! `image/webp`. Max file size 20 MiB (the Gemini prompt limit).
//!
//! Files are stored under `STORAGE_DIR/<tenant_id>/<sha256>` — the hash is
//! the filename, so no user-supplied name ever reaches the filesystem
//! (no path traversal) and a re-upload of the same bytes is a no-op on disk.
//! `storage_uri` stored in the database is the relative `<tenant>/<sha256>`
//! path. Upload requires the `hitl` scope (it creates ledger artifacts);
//! `admin` also passes, `read` does not.

use crate::{
    authenticate, bad_request, is_unique_violation, write_audit, write_audit_for_tenant, ApiError,
    ApiScope, AppState,
};
use ai_pipeline::{
    clients::{HttpGeminiClient, HttpJevClient},
    decisions::GeminiDecisions,
    vertex::VertexGemini,
    DocumentInput, DocumentTriage, GeminiClient, JevClient, OcrExtractor, PipelineError,
    ProviderApiKeys,
};
use axum::{
    body::{to_bytes, Body},
    extract::{FromRequest, Multipart, Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::IntoResponse,
    Json,
};
use core_accounting::{
    propose_purchase_entry, tax::TaxRuleBook, CountryCode as CoreCountryCode,
    ExtractedPurchaseLine, HitlReasonCode, JsonAccountCatalog, ProposalOutcome,
    PurchaseProposalInput, Side, SuggestedPurchaseAccount, TenantHitlSettings,
};
#[cfg(test)]
use core_accounting::{EntryGeneration, EntryStatus};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{AnyPool, Row};
use std::{
    path::PathBuf,
    pin::Pin,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::task::spawn_blocking;
use uuid::Uuid;

/// Max upload size, 20 MiB (Gemini prompt limit for inline media).
pub const MAX_FILE_BYTES: usize = 20 * 1024 * 1024;

const ALLOWED_MIME_TYPES: [&str; 4] = ["application/pdf", "image/png", "image/jpeg", "image/webp"];

pub(crate) type EntryStageFuture<'a> = Pin<
    Box<dyn std::future::Future<Output = Result<Option<EntryStageOutcome>, ApiError>> + Send + 'a>,
>;

/// The entry stage: turns a persisted extraction into a journal entry
/// (`generate_entry` -> `PENDING_HITL` or `POSTED`) or defers it.
/// The boxed future keeps the trait dyn-compatible.
pub(crate) trait EntryStage: Send + Sync {
    #[allow(clippy::too_many_arguments)]
    fn process<'a>(
        &'a self,
        pool: &'a AnyPool,
        tenant_id: &'a str,
        document_id: &'a str,
        extraction_id: &'a str,
        payload: &'a Value,
        confidence_bp: u16,
        country: CoreCountryCode,
        settings: TenantHitlSettings,
        now: &'a str,
    ) -> Pin<
        Box<
            dyn std::future::Future<Output = Result<Option<EntryStageOutcome>, ApiError>>
                + Send
                + 'a,
        >,
    >;
}

/// Outcome of a stage that produced an entry.
#[derive(Debug, Clone)]
pub(crate) struct EntryStageOutcome {
    pub entry_id: String,
    pub entry_status: String,
    pub hitl_task_id: Option<String>,
}

/// Production entry stage: defers entry generation (see module docs).
pub(crate) struct DeferredEntryStage;

impl EntryStage for DeferredEntryStage {
    #[allow(clippy::too_many_arguments)]
    fn process<'a>(
        &'a self,
        _pool: &'a AnyPool,
        _tenant_id: &'a str,
        _document_id: &'a str,
        _extraction_id: &'a str,
        _payload: &'a Value,
        _confidence_bp: u16,
        _country: CoreCountryCode,
        _settings: TenantHitlSettings,
        _now: &'a str,
    ) -> Pin<
        Box<
            dyn std::future::Future<Output = Result<Option<EntryStageOutcome>, ApiError>>
                + Send
                + 'a,
        >,
    > {
        Box::pin(async move { Ok(None) })
    }
}

/// Everything the ingestion endpoints need besides the database pool:
/// storage location, provider clients, and the entry stage.
pub struct Ingestion {
    pub storage_dir: PathBuf,
    pub jev: Arc<dyn JevClient + Send + Sync>,
    pub gemini: Arc<dyn GeminiClient + Send + Sync>,
    pub(crate) entry_stage: Arc<dyn EntryStage + Send + Sync>,
}

impl Ingestion {
    /// Build the production ingestion stack from the environment:
    /// `OHADA_AI_PROVIDER=vertex` uses Cloud Run identity and a validated catalog snapshot.
    /// Legacy mode retains its Jev and Gemini Developer API configuration.
    pub fn from_env(storage_dir: PathBuf) -> Result<Self, PipelineError> {
        match std::env::var("OHADA_AI_PROVIDER").as_deref() {
            Ok("vertex") => {
                let vertex = Arc::new(VertexGemini::from_env()?);
                let decisions = Arc::new(GeminiDecisions::from_env()?);
                let stage =
                    crate::suggestions::SuggestionStage::from_env(vertex.clone(), decisions)?;
                return Ok(Self {
                    storage_dir,
                    jev: vertex.clone(),
                    gemini: vertex,
                    entry_stage: Arc::new(stage),
                });
            }
            Ok("legacy") | Err(std::env::VarError::NotPresent) => {}
            _ => return Err(PipelineError::VertexConfig("OHADA_AI_PROVIDER")),
        }
        let _keys = ProviderApiKeys::from_env()?;
        Ok(Self {
            storage_dir,
            jev: Arc::new(HttpJevClient::from_env()?),
            gemini: Arc::new(HttpGeminiClient::from_env()?),
            entry_stage: Arc::new(DeferredEntryStage),
        })
    }
}

/// `SCREAMING_SNAKE_CASE` name of a serde-serializable domain enum
/// (`LineRole`, `HitlReasonCode`), as stored by the database CHECKs.
#[allow(dead_code)]
fn serde_name(value: &impl Serialize) -> String {
    serde_json::to_string(value)
        .map(|encoded| encoded.trim_matches('"').to_owned())
        .unwrap_or_default()
}

/// Persist a [`EntryGeneration`] (from `core_accounting::generate_entry`)
/// in one transaction: entry as `DRAFT`, then its lines, HITL task +
/// reasons and exemption traces, then transition to the target status
/// (`PENDING_HITL` or `POSTED`) so the database guards stay active
/// (see `posting.rs`: insert as DRAFT, persist artifacts, then transition).
// ADR-001 (issue #105), inventory path 8: test-only. No production
// caller exists (the production entry stage is `send_proposal_to_hitl`,
// 100 % HITL for AI purchase proposals), so this function is not
// compiled into the production binary at all; tests use it to prove
// what an `AutoPost` generation would persist. Any future production
// entry stage must route AI purchase proposals to HITL, never here,
// without the ADR-001 section 2 gates.
#[cfg(test)]
pub(crate) async fn persist_entry_generation(
    pool: &AnyPool,
    tenant_id: &str,
    extraction_id: &str,
    generation: &EntryGeneration,
    now: &str,
) -> Result<EntryStageOutcome, ApiError> {
    let draft = generation.entry.draft();
    let target_status = match generation.target_status {
        EntryStatus::PendingHitl => "PENDING_HITL",
        EntryStatus::Posted => "POSTED",
        EntryStatus::Draft => "DRAFT",
        EntryStatus::Rejected => "REJECTED",
    };
    let mut tx = pool.begin().await?;
    sqlx::query(
        "INSERT INTO journal_entries \
         (id, tenant_id, journal_code, entry_date, description, status, document_id, \
          extraction_id, reverses_entry_id, confidence_bp, tax_context_json, created_at, posted_at) \
         VALUES ($1, $2, $3, $4, $5, 'DRAFT', $6, $7, NULL, $8, NULL, $9, NULL)",
    )
    .bind(&draft.id)
    .bind(tenant_id)
    .bind(&draft.journal_code)
    .bind(&draft.entry_date)
    .bind(&draft.description)
    .bind(&draft.document_id)
    .bind(extraction_id)
    .bind(draft.confidence.map(|confidence| i32::from(confidence.get())))
    .bind(now)
    .execute(&mut *tx)
    .await?;
    for line in &draft.lines {
        let (debit, credit) = match line.side {
            core_accounting::Side::Debit => (line.amount.0, 0i64),
            core_accounting::Side::Credit => (0i64, line.amount.0),
        };
        sqlx::query(
            "INSERT INTO journal_lines \
             (id, tenant_id, entry_id, line_no, account_code, debit, credit, line_role, \
              third_party_id, label, tax_rule_id) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
        )
        .bind(Uuid::new_v4().to_string())
        .bind(tenant_id)
        .bind(&draft.id)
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
        .bind(tenant_id)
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
            .bind(tenant_id)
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
        .bind(tenant_id)
        .bind(&draft.id)
        .execute(&mut *tx)
        .await?;
    } else if target_status == "PENDING_HITL" {
        sqlx::query(
            "UPDATE journal_entries SET status = 'PENDING_HITL' \
             WHERE tenant_id = $1 AND id = $2 AND status = 'DRAFT'",
        )
        .bind(tenant_id)
        .bind(&draft.id)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(EntryStageOutcome {
        entry_id: draft.id.clone(),
        entry_status: target_status.to_owned(),
        hitl_task_id,
    })
}

/// UTC `YYYY-MM-DDTHH:MM:SSZ` for `received_at` / `processed_at`.
pub(crate) fn now_iso() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    format_iso(seconds)
}

/// UTC `YYYY-MM-DD` for the pipeline prompt ("date du jour").
pub(crate) fn today_iso() -> String {
    now_iso().chars().take(10).collect()
}

fn format_iso(total_seconds: u64) -> String {
    let days = (total_seconds / 86_400) as i64;
    let seconds_of_day = total_seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        seconds_of_day / 3_600,
        (seconds_of_day / 60) % 60,
        seconds_of_day % 60
    )
}

/// Howard Hinnant's civil-from-days algorithm; no chrono dependency.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if month <= 2 { y + 1 } else { y }, month, day)
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

#[derive(Deserialize)]
pub(crate) struct UploadQuery {
    financial_account_id: Option<String>,
}

struct UploadedFile {
    bytes: Vec<u8>,
    mime_type: String,
    financial_account_id: Option<String>,
}

async fn parse_upload(
    headers: &HeaderMap,
    query: UploadQuery,
    request: axum::http::Request<Body>,
) -> Result<UploadedFile, ApiError> {
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    if content_type.starts_with("multipart/form-data") {
        let mut multipart = Multipart::from_request(request, &())
            .await
            .map_err(|_| bad_request("invalid multipart upload"))?;
        let mut file: Option<(Vec<u8>, String)> = None;
        let mut financial_account_id = None;
        while let Some(field) = multipart
            .next_field()
            .await
            .map_err(|_| bad_request("invalid multipart upload"))?
        {
            match field.name().unwrap_or_default() {
                "file" => {
                    let mime = field
                        .content_type()
                        .map(|mime| mime.to_string())
                        .unwrap_or_default();
                    let bytes = field
                        .bytes()
                        .await
                        .map_err(|_| bad_request("invalid multipart upload"))?
                        .to_vec();
                    file = Some((bytes, mime));
                }
                "financial_account_id" => {
                    financial_account_id = field
                        .text()
                        .await
                        .ok()
                        .map(|value| value.trim().to_owned())
                        .filter(|value| !value.is_empty());
                }
                _ => {}
            }
        }
        let (bytes, mime_type) =
            file.ok_or_else(|| bad_request("multipart upload requires a file field"))?;
        Ok(UploadedFile {
            bytes,
            mime_type,
            financial_account_id,
        })
    } else {
        let mime_type = content_type
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_owned();
        let bytes = to_bytes(request.into_body(), MAX_FILE_BYTES)
            .await
            .map_err(|_| bad_request("request body too large"))?
            .to_vec();
        Ok(UploadedFile {
            bytes,
            mime_type,
            financial_account_id: query.financial_account_id,
        })
    }
}

struct TenantSettings {
    country: CoreCountryCode,
    settings: TenantHitlSettings,
}

async fn load_tenant_settings(
    pool: &AnyPool,
    tenant_id: &str,
) -> Result<Option<TenantSettings>, ApiError> {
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
    let country_code: String = row.try_get("country_code")?;
    let country = match country_code.as_str() {
        "CI" => CoreCountryCode::Ci,
        "TG" => CoreCountryCode::Tg,
        _ => return Ok(None),
    };
    let amount_threshold_xof: i64 = row.try_get("hitl_amount_threshold_xof")?;
    let confidence_threshold_bp: i32 = row.try_get("hitl_confidence_threshold_bp")?;
    Ok(Some(TenantSettings {
        country,
        settings: TenantHitlSettings {
            amount_threshold_xof,
            confidence_threshold_bp: u16::try_from(confidence_threshold_bp)
                .map_err(|_| ApiError::internal())?,
        },
    }))
}

async fn persist_error(
    pool: &AnyPool,
    tenant_id: &str,
    document_id: &str,
    message: &str,
) -> Result<(), ApiError> {
    sqlx::query("UPDATE source_documents SET error_message = $1 WHERE tenant_id = $2 AND id = $3")
        .bind(message)
        .bind(tenant_id)
        .bind(document_id)
        .execute(pool)
        .await?;
    Ok(())
}

struct DocumentView {
    id: String,
    tenant_id: String,
    channel: String,
    storage_uri: String,
    sha256: String,
    mime_type: String,
    received_at: String,
    document_type: Option<String>,
    triage_status: String,
    error_message: Option<String>,
    extraction_id: Option<String>,
    imputation_suggestion: Option<Value>,
    entry_proposal: Option<Value>,
    confidence_bp: Option<i32>,
    entry_id: Option<String>,
    entry_status: Option<String>,
    hitl_task_id: Option<String>,
    statement_lines_count: i64,
}

fn derive_status(view: &DocumentView) -> &'static str {
    if view.error_message.is_some() {
        "ERROR"
    } else if matches!(view.entry_status.as_deref(), Some("PENDING_HITL")) {
        "PENDING_HITL"
    } else if matches!(view.entry_status.as_deref(), Some("POSTED")) {
        "POSTED"
    } else if matches!(view.entry_status.as_deref(), Some("REJECTED")) {
        "REJECTED"
    } else if view.extraction_id.is_some() {
        "EXTRACTED"
    } else {
        match view.triage_status.as_str() {
            "ACCEPTED" => "ACCEPTED",
            "IGNORED" => "IGNORED",
            _ => "RECEIVED",
        }
    }
}

fn entry_deferred_reason(view: &DocumentView) -> Option<&'static str> {
    if view.extraction_id.is_some()
        && view.entry_id.is_none()
        && view.error_message.is_none()
        && matches!(
            view.document_type.as_deref(),
            Some("PURCHASE_INVOICE") | Some("SALES_INVOICE")
        )
    {
        Some(if view.imputation_suggestion.is_some() {
            "SUGGESTION_ONLY"
        } else {
            "IMPUTATION_UNAVAILABLE"
        })
    } else {
        None
    }
}

/// Catalogue SYSCOHADA embarqué, pour valider les comptes suggérés et les
/// comptes TVA/fournisseur de la proposition (#91).
fn proposal_catalog() -> Option<&'static JsonAccountCatalog> {
    static CATALOG: std::sync::OnceLock<Option<JsonAccountCatalog>> = std::sync::OnceLock::new();
    CATALOG
        .get_or_init(|| {
            JsonAccountCatalog::from_json(include_str!("../../../specs/syscohada_accounts.json"))
                .ok()
                .filter(|catalog| catalog.is_verified())
        })
        .as_ref()
}

/// Taux imprimé en pourcentage (18, 9, 18.0) vers points de base.
/// `None` si illisible ou non exact au point de base.
fn printed_rate_bp(value: &Value) -> Option<u32> {
    let pct = value.as_f64()?;
    if !pct.is_finite() || !(0.0..=100.0).contains(&pct) {
        return None;
    }
    let bp = pct * 100.0;
    if (bp - bp.round()).abs() > 1e-9 {
        return None;
    }
    u32::try_from(bp.round() as i64).ok()
}

/// Proposition d'écriture équilibrée (#91) ou motifs de refus, calculée
/// depuis l'extraction persistée et la suggestion de comptes du modèle.
/// Les montants viennent de l'extraction, jamais du modèle.
pub(crate) fn build_entry_proposal(
    payload: &Value,
    suggestion: &Value,
    country: CoreCountryCode,
) -> Option<ProposalOutcome> {
    let catalog = proposal_catalog()?;
    let tax_book = TaxRuleBook::for_country(country).ok()?;
    let lines = payload["lines"]
        .as_array()
        .map(|lines| {
            lines
                .iter()
                .map(|line| ExtractedPurchaseLine {
                    line_ref: line["line_ref"].as_str().unwrap_or_default().to_owned(),
                    description: line["description"].as_str().unwrap_or_default().to_owned(),
                    amount_ht: line["amount_ht"].as_i64(),
                    vat_rate_printed_bp: printed_rate_bp(&line["vat_rate_printed_pct"]),
                    vat_amount: line["vat_amount"].as_i64(),
                    amount_ttc: line["amount_ttc"].as_i64(),
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let suggestions = suggestion["output"]["decisions"]
        .as_array()
        .map(|decisions| {
            decisions
                .iter()
                .map(|decision| SuggestedPurchaseAccount {
                    line_ref: decision["line_ref"].as_str().unwrap_or_default().to_owned(),
                    account_code: decision["selected_account"].as_str().map(str::to_owned),
                    confidence_bp: decision["confidence_bp"]
                        .as_u64()
                        .and_then(|value| u16::try_from(value).ok())
                        .unwrap_or(0),
                    candidate_rank: decision["candidate_rank"]
                        .as_u64()
                        .and_then(|value| u8::try_from(value).ok()),
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let input = PurchaseProposalInput {
        country,
        issue_date: payload["document"]["issue_date"]
            .as_str()
            .map(str::to_owned),
        currency_is_xof: payload["currency"] == "XOF",
        quality_flags: payload["quality"]["flags"]
            .as_array()
            .map(|flags| {
                flags
                    .iter()
                    .filter_map(|flag| flag.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default(),
        supplier_name: payload["supplier"]["name"].as_str().map(str::to_owned),
        lines,
        total_ht: payload["totals"]["total_ht"].as_i64(),
        total_vat: payload["totals"]["total_vat"].as_i64(),
        total_ttc: payload["totals"]["total_ttc"].as_i64(),
        suggestions,
    };
    Some(propose_purchase_entry(&input, catalog, &tax_book))
}

/// Vue JSON de la proposition (#91), montants XOF en chaînes (convention DTO).
pub(crate) fn entry_proposal_json(
    payload: &Value,
    suggestion: &Value,
    country: CoreCountryCode,
) -> Option<Value> {
    Some(match build_entry_proposal(payload, suggestion, country)? {
        ProposalOutcome::Proposed(proposal) => json!({
            "status": "PROPOSED",
            "lines": proposal.lines.iter().map(|line| json!({
                "line_no": line.line_no,
                "line_ref": line.line_ref,
                "account_code": line.account_code,
                "side": serde_name(&line.side),
                "amount_xof": line.amount_xof.to_string(),
                "role": serde_name(&line.role),
                "label": line.label,
                "tax_rule_id": line.tax_rule_id,
                "confidence_bp": line.confidence_bp,
                "candidate_rank": line.candidate_rank,
            })).collect::<Vec<_>>(),
            "total_ht_xof": proposal.total_ht_xof.to_string(),
            "total_vat_xof": proposal.total_vat_xof.to_string(),
            "total_ttc_xof": proposal.total_ttc_xof.to_string(),
            "total_debit_xof": proposal.total_debit_xof.to_string(),
            "total_credit_xof": proposal.total_credit_xof.to_string(),
            "refusals": [],
        }),
        ProposalOutcome::Refused(refusals) => json!({
            "status": "REFUSED",
            "lines": [],
            "refusals": refusals.iter().map(|refusal| json!({
                "code": serde_name(&refusal.code),
                "message": refusal.message,
                "line_ref": refusal.line_ref,
            })).collect::<Vec<_>>(),
        }),
    })
}

/// Envoi en validation humaine (#92) : une proposition valide devient une
/// écriture `PENDING_HITL` (journal HA) + exactement une tâche HITL
/// `OPEN`, même si Gemini est très confiant. Réutilise l'API et l'audit
/// HITL existants : seule une approbation ou une correction valide
/// comptabilise, un rejet ne comptabilise rien. Proposition refusée :
/// ni écriture ni tâche. Idempotent par extraction (double soumission :
/// l'écriture/tâche existantes sont renvoyées). L'anti-doublon est
/// limité à cette proposition initiale : la ligne `proposal_hitl_entries`
/// (PK tenant+extraction, migration 0014) n'est écrite qu'ici, jamais
/// par l'extourne ni par l'écriture de remplacement d'une correction,
/// qui reprennent pourtant le même `extraction_id`.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn send_proposal_to_hitl(
    pool: &AnyPool,
    tenant_id: &str,
    document_id: &str,
    extraction_id: &str,
    payload: &Value,
    suggestion: &Value,
    country: CoreCountryCode,
    confidence_bp: u16,
    now: &str,
) -> Result<Option<EntryStageOutcome>, ApiError> {
    let Some(ProposalOutcome::Proposed(proposal)) =
        build_entry_proposal(payload, suggestion, country)
    else {
        return Ok(None);
    };
    if let Some(existing) = existing_proposal_outcome(pool, tenant_id, extraction_id).await? {
        return Ok(Some(existing));
    }
    let entry_id = Uuid::new_v4().to_string();
    let task_id = Uuid::new_v4().to_string();
    let entry_date = payload["document"]["issue_date"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let supplier = payload["supplier"]["name"]
        .as_str()
        .unwrap_or_default()
        .trim();
    let number = payload["document"]["number"]
        .as_str()
        .unwrap_or_default()
        .trim();
    let description = match (supplier.is_empty(), number.is_empty()) {
        (false, false) => format!("Facture fournisseur {supplier} {number}"),
        (false, true) => format!("Facture fournisseur {supplier}"),
        (true, false) => format!("Facture fournisseur {number}"),
        (true, true) => "Facture fournisseur".to_owned(),
    };
    let overall_confidence = suggestion["output"]["overall_confidence_bp"]
        .as_u64()
        .and_then(|value| u16::try_from(value).ok())
        .filter(|value| *value <= 10_000)
        .unwrap_or(confidence_bp);
    let tax_context = json!({
        "country": match country { CoreCountryCode::Ci => "CI", CoreCountryCode::Tg => "TG" },
        "entry_kind": "PURCHASE_INVOICE",
        "source": "AI_PROPOSAL",
        "total_ht_xof": proposal.total_ht_xof.to_string(),
        "total_vat_xof": proposal.total_vat_xof.to_string(),
        "total_ttc_xof": proposal.total_ttc_xof.to_string(),
    })
    .to_string();
    let mut tx = pool.begin().await?;
    let inserted = async {
        sqlx::query(
            "INSERT INTO journal_entries \
             (id, tenant_id, journal_code, entry_date, description, status, document_id, \
              extraction_id, reverses_entry_id, confidence_bp, tax_context_json, created_at, posted_at) \
             VALUES ($1, $2, 'HA', $3, $4, 'PENDING_HITL', $5, $6, NULL, $7, $8, $9, NULL)",
        )
        .bind(&entry_id)
        .bind(tenant_id)
        .bind(&entry_date)
        .bind(&description)
        .bind(document_id)
        .bind(extraction_id)
        .bind(i32::from(overall_confidence))
        .bind(&tax_context)
        .bind(now)
        .execute(&mut *tx)
        .await
        .map_err(|error| (is_unique_violation(&error), ApiError::from(error)))?;
        for line in &proposal.lines {
            let (debit, credit) = match line.side {
                Side::Debit => (line.amount_xof, 0i64),
                Side::Credit => (0i64, line.amount_xof),
            };
            sqlx::query(
                "INSERT INTO journal_lines \
                 (id, tenant_id, entry_id, line_no, account_code, debit, credit, line_role, \
                  third_party_id, label, tax_rule_id) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, NULL, $9, $10)",
            )
            .bind(Uuid::new_v4().to_string())
            .bind(tenant_id)
            .bind(&entry_id)
            .bind(i32::try_from(line.line_no).map_err(|_| (false, ApiError::internal()))?)
            .bind(&line.account_code)
            .bind(debit)
            .bind(credit)
            .bind(serde_name(&line.role))
            .bind(&line.label)
            .bind(&line.tax_rule_id)
            .execute(&mut *tx)
            .await
            .map_err(|error| (is_unique_violation(&error), ApiError::from(error)))?;
        }
        sqlx::query(
            "INSERT INTO hitl_tasks \
             (id, tenant_id, entry_id, document_id, status, created_at, assigned_to, \
              resolved_by, resolved_at, resolution_note) \
             VALUES ($1, $2, $3, $4, 'OPEN', $5, NULL, NULL, NULL, NULL)",
        )
        .bind(&task_id)
        .bind(tenant_id)
        .bind(&entry_id)
        .bind(document_id)
        .bind(now)
        .execute(&mut *tx)
        .await
        .map_err(|error| (is_unique_violation(&error), ApiError::from(error)))?;
        sqlx::query(
            "INSERT INTO hitl_reasons \
             (id, tenant_id, task_id, reason_code, severity, policy_id, detail_json) \
             VALUES ($1, $2, $3, $4, 'BLOCKING', 'AI_PROPOSAL_HUMAN_VALIDATION', $5)",
        )
        .bind(Uuid::new_v4().to_string())
        .bind(tenant_id)
        .bind(&task_id)
        .bind(serde_name(&HitlReasonCode::HumanValidationRequired))
        .bind(
            json!({
                "confidence_bp": overall_confidence,
                "total_ttc_xof": proposal.total_ttc_xof.to_string(),
                "lines": proposal.lines.iter().map(|line| json!({
                    "line_ref": line.line_ref,
                    "account_code": line.account_code,
                    "confidence_bp": line.confidence_bp,
                    "candidate_rank": line.candidate_rank,
                })).collect::<Vec<_>>(),
            })
            .to_string(),
        )
        .execute(&mut *tx)
        .await
        .map_err(|error| (is_unique_violation(&error), ApiError::from(error)))?;
        // Marqueur d'unicité de la proposition initiale (0014) : seule
        // cette insertion le crée. Extourne et remplacement copient
        // extraction_id sans passer ici, ils restent donc possibles.
        sqlx::query(
            "INSERT INTO proposal_hitl_entries \
             (tenant_id, extraction_id, entry_id, created_at) \
             VALUES ($1, $2, $3, $4)",
        )
        .bind(tenant_id)
        .bind(extraction_id)
        .bind(&entry_id)
        .bind(now)
        .execute(&mut *tx)
        .await
        .map_err(|error| (is_unique_violation(&error), ApiError::from(error)))?;
        write_audit_for_tenant(
            &mut tx,
            tenant_id,
            "system:ai-proposal",
            "SEND_TO_HITL",
            "HITL_TASK",
            &task_id,
            json!({
                "entry_id": entry_id,
                "document_id": document_id,
                "extraction_id": extraction_id,
                "confidence_bp": overall_confidence,
                "total_ttc_xof": proposal.total_ttc_xof.to_string(),
            }),
        )
        .await
        .map_err(|error| (false, error))?;
        Ok::<(), (bool, ApiError)>(())
    }
    .await;
    match inserted {
        Ok(()) => {
            tx.commit().await?;
            Ok(Some(EntryStageOutcome {
                entry_id,
                entry_status: "PENDING_HITL".to_owned(),
                hitl_task_id: Some(task_id),
            }))
        }
        Err((unique_violation, error)) => {
            let _ = tx.rollback().await;
            // Envoi concurrent de la même proposition : la PK
            // proposal_hitl_entries (0014) a tranché, on renvoie
            // l'écriture/tâche gagnantes.
            if unique_violation {
                if let Some(existing) =
                    existing_proposal_outcome(pool, tenant_id, extraction_id).await?
                {
                    return Ok(Some(existing));
                }
            }
            Err(error)
        }
    }
}

async fn existing_proposal_outcome(
    pool: &AnyPool,
    tenant_id: &str,
    extraction_id: &str,
) -> Result<Option<EntryStageOutcome>, ApiError> {
    // Proposition initiale uniquement, via le marqueur 0014 : une
    // extourne ou un remplacement partageant l'extraction_id ne doit
    // jamais être confondu avec elle.
    let row = sqlx::query(
        "SELECT e.id AS entry_id, e.status AS entry_status, t.id AS task_id \
         FROM proposal_hitl_entries p \
         JOIN journal_entries e ON e.tenant_id = p.tenant_id AND e.id = p.entry_id \
         LEFT JOIN hitl_tasks t ON t.tenant_id = e.tenant_id AND t.entry_id = e.id \
         WHERE p.tenant_id = $1 AND p.extraction_id = $2",
    )
    .bind(tenant_id)
    .bind(extraction_id)
    .fetch_optional(pool)
    .await?;
    row.map(|row| {
        Ok(EntryStageOutcome {
            entry_id: row.try_get("entry_id")?,
            entry_status: row.try_get("entry_status")?,
            hitl_task_id: row.try_get("task_id")?,
        })
    })
    .transpose()
}

async fn load_document_view(
    pool: &AnyPool,
    tenant_id: &str,
    document_id: &str,
) -> Result<Option<DocumentView>, ApiError> {
    let row = sqlx::query(
        "SELECT id, tenant_id, channel, storage_uri, sha256, mime_type, received_at, \
         doc_type, triage_status, error_message FROM source_documents \
         WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(document_id)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let document_type: Option<String> = row.try_get("doc_type")?;
    let extraction = sqlx::query(
        "SELECT id, confidence_bp, payload_json FROM extractions \
         WHERE tenant_id = $1 AND document_id = $2 ORDER BY created_at DESC, id DESC LIMIT 1",
    )
    .bind(tenant_id)
    .bind(document_id)
    .fetch_optional(pool)
    .await?;
    let (extraction_id, confidence_bp, extraction_payload) = match extraction {
        Some(extraction) => (
            Some(extraction.try_get::<String, _>("id")?),
            extraction.try_get::<Option<i32>, _>("confidence_bp")?,
            extraction
                .try_get::<String, _>("payload_json")
                .ok()
                .and_then(|payload| serde_json::from_str::<Value>(&payload).ok()),
        ),
        None => (None, None, None),
    };
    let imputation_suggestion = match extraction_id.as_deref() {
        Some(id) => crate::suggestions::load(pool, tenant_id, id).await?,
        None => None,
    };
    // Proposition d'écriture équilibrée (#91) : recalculée de façon
    // déterministe depuis l'extraction et la suggestion de comptes.
    // Aucune écriture n'est créée ; l'envoi en HITL est #92.
    let entry_proposal = match (
        document_type.as_deref(),
        extraction_payload.as_ref(),
        imputation_suggestion.as_ref(),
    ) {
        (Some("PURCHASE_INVOICE"), Some(payload), Some(suggestion)) => {
            let country: Option<String> =
                sqlx::query_scalar("SELECT country_code FROM tenants WHERE id = $1")
                    .bind(tenant_id)
                    .fetch_optional(pool)
                    .await?;
            match country.as_deref() {
                Some("CI") => entry_proposal_json(payload, suggestion, CoreCountryCode::Ci),
                Some("TG") => entry_proposal_json(payload, suggestion, CoreCountryCode::Tg),
                _ => None,
            }
        }
        _ => None,
    };
    let entry = sqlx::query(
        "SELECT id, status FROM journal_entries \
         WHERE tenant_id = $1 AND document_id = $2 ORDER BY created_at DESC, id DESC LIMIT 1",
    )
    .bind(tenant_id)
    .bind(document_id)
    .fetch_optional(pool)
    .await?;
    let (entry_id, entry_status) = match entry {
        Some(entry) => (
            Some(entry.try_get::<String, _>("id")?),
            Some(entry.try_get::<String, _>("status")?),
        ),
        None => (None, None),
    };
    let hitl_task_id = match &entry_id {
        Some(entry_id) => {
            let task = sqlx::query(
                "SELECT id FROM hitl_tasks WHERE tenant_id = $1 AND entry_id = $2 \
                 AND status = 'OPEN' ORDER BY created_at DESC, id DESC LIMIT 1",
            )
            .bind(tenant_id)
            .bind(entry_id)
            .fetch_optional(pool)
            .await?;
            task.map(|task| task.try_get::<String, _>("id"))
                .transpose()?
        }
        None => None,
    };
    let statement_lines_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM statement_lines WHERE tenant_id = $1 AND document_id = $2",
    )
    .bind(tenant_id)
    .bind(document_id)
    .fetch_one(pool)
    .await?;
    Ok(Some(DocumentView {
        id: row.try_get("id")?,
        tenant_id: row.try_get("tenant_id")?,
        channel: row.try_get("channel")?,
        storage_uri: row.try_get("storage_uri")?,
        sha256: row.try_get("sha256")?,
        mime_type: row.try_get("mime_type")?,
        received_at: row.try_get("received_at")?,
        document_type,
        triage_status: row.try_get("triage_status")?,
        error_message: row.try_get("error_message")?,
        extraction_id,
        imputation_suggestion,
        entry_proposal,
        confidence_bp,
        entry_id,
        entry_status,
        hitl_task_id,
        statement_lines_count,
    }))
}

fn document_json(view: &DocumentView) -> Value {
    json!({
        "document": {
            "id": view.id,
            "tenant_id": view.tenant_id,
            "channel": view.channel,
            "storage_uri": view.storage_uri,
            "sha256": view.sha256,
            "mime_type": view.mime_type,
            "received_at": view.received_at,
            "document_type": view.document_type,
            "triage_status": view.triage_status,
            "status": derive_status(view),
            "error_message": view.error_message,
            "extraction_id": view.extraction_id,
            "imputation_suggestion": view.imputation_suggestion,
            "entry_proposal": view.entry_proposal,
            "confidence_bp": view.confidence_bp,
            "entry_id": view.entry_id,
            "entry_status": view.entry_status,
            "hitl_task_id": view.hitl_task_id,
            "entry_deferred_reason": entry_deferred_reason(view),
            "statement_lines_count": view.statement_lines_count,
        }
    })
}

fn pipeline_error_message(error: &PipelineError) -> String {
    // PipelineError Display strings are generic (no keys, no payloads).
    format!("{error}")
}

/// Insert the statement lines of an extracted statement. Errors are
/// returned as plain messages so the caller can persist them on the
/// document as `ERROR`; the financial account's existence for this tenant
/// is checked earlier in the upload handler (400), so a missing account
/// here is a persistence failure, not a client error.
async fn insert_statement_lines(
    pool: &AnyPool,
    tenant_id: &str,
    document_id: &str,
    financial_account_id: &str,
    payload: &Value,
    now: &str,
) -> Result<(), String> {
    let account =
        sqlx::query("SELECT kind FROM financial_accounts WHERE tenant_id = $1 AND id = $2")
            .bind(tenant_id)
            .bind(financial_account_id)
            .fetch_optional(pool)
            .await
            .map_err(|_| "statement lines could not be persisted".to_owned())?
            .ok_or_else(|| "statement lines could not be persisted".to_owned())?;
    let kind: String = account
        .try_get("kind")
        .map_err(|_| "statement lines could not be persisted".to_owned())?;
    let document_type = payload["document_type"].as_str().unwrap_or_default();
    let expected_kind = match document_type {
        "BANK_STATEMENT" => "BANK",
        "MOBILE_MONEY_STATEMENT" => "MOBILE_MONEY",
        _ => {
            return Err("statement extraction has an unexpected document type".to_owned());
        }
    };
    if kind != expected_kind {
        return Err("financial account kind does not match the statement type".to_owned());
    }
    let lines = payload["lines"]
        .as_array()
        .ok_or_else(|| "statement extraction has no lines".to_owned())?;
    let mut tx = pool
        .begin()
        .await
        .map_err(|_| "statement lines could not be persisted".to_owned())?;
    for line in lines {
        let line_no = line["line_no"]
            .as_i64()
            .ok_or_else(|| "statement line is missing a required field".to_owned())?;
        let amount = line["amount_xof"]
            .as_i64()
            .ok_or_else(|| "statement line is missing a required field".to_owned())?;
        if amount == 0 {
            return Err("statement line amount must not be zero".to_owned());
        }
        sqlx::query(
            "INSERT INTO statement_lines \
             (id, tenant_id, financial_account_id, document_id, line_no, value_date, label, \
              amount_xof, balance_after_xof, counterparty, bank_ref, is_fee, match_status, \
              matched_entry_id, created_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, 'UNMATCHED', NULL, $13)",
        )
        .bind(Uuid::new_v4().to_string())
        .bind(tenant_id)
        .bind(financial_account_id)
        .bind(document_id)
        .bind(
            i32::try_from(line_no)
                .map_err(|_| "statement line number is out of range".to_owned())?,
        )
        .bind(
            line["value_date"]
                .as_str()
                .ok_or_else(|| "statement line is missing a required field".to_owned())?,
        )
        .bind(
            line["label"]
                .as_str()
                .ok_or_else(|| "statement line is missing a required field".to_owned())?,
        )
        .bind(amount)
        .bind(line["balance_after_xof"].as_i64())
        .bind(line["counterparty"].as_str())
        .bind(line["bank_ref"].as_str())
        .bind(if line["is_fee"].as_bool().unwrap_or(false) {
            1i32
        } else {
            0i32
        })
        .bind(now)
        .execute(&mut *tx)
        .await
        .map_err(|_| "statement lines could not be persisted".to_owned())?;
    }
    tx.commit()
        .await
        .map_err(|_| "statement lines could not be persisted".to_owned())?;
    Ok(())
}

pub(crate) async fn upload_document(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<UploadQuery>,
    request: axum::http::Request<Body>,
) -> Result<impl IntoResponse, ApiError> {
    let ingestion = match state.ingestion() {
        Some(ingestion) => ingestion,
        None => {
            return Err(ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "ingestion not configured",
            ));
        }
    };
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
    let uploaded = parse_upload(&headers, query, request).await?;
    if uploaded.bytes.is_empty() {
        return Err(bad_request("uploaded file is empty"));
    }
    if uploaded.bytes.len() > MAX_FILE_BYTES {
        return Err(bad_request("uploaded file exceeds the 20 MiB limit"));
    }
    if !ALLOWED_MIME_TYPES.contains(&uploaded.mime_type.as_str()) {
        return Err(ApiError::new(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "unsupported document type",
        ));
    }
    let tenant_id = principal.tenant_id.clone();
    let Some(tenant) = load_tenant_settings(&state.pool, &tenant_id).await? else {
        return Err(bad_request("tenant not registered"));
    };
    if let Some(financial_account_id) = &uploaded.financial_account_id {
        let account =
            sqlx::query("SELECT id FROM financial_accounts WHERE tenant_id = $1 AND id = $2")
                .bind(&tenant_id)
                .bind(financial_account_id)
                .fetch_optional(&state.pool)
                .await?;
        if account.is_none() {
            return Err(bad_request(
                "financial account does not belong to this tenant",
            ));
        }
    }
    let sha256 = sha256_hex(&uploaded.bytes);
    if let Some(existing) =
        sqlx::query("SELECT id FROM source_documents WHERE tenant_id = $1 AND sha256 = $2")
            .bind(&tenant_id)
            .bind(&sha256)
            .fetch_optional(&state.pool)
            .await?
    {
        let document_id: String = existing.try_get("id")?;
        return Ok((
            StatusCode::CONFLICT,
            Json(json!({ "error": "duplicate document", "document_id": document_id })),
        ));
    }
    let document_id = Uuid::new_v4().to_string();
    let extraction_id = Uuid::new_v4().to_string();
    let received_at = now_iso();
    let storage_uri = format!("{tenant_id}/{sha256}");
    let storage_path = ingestion.storage_dir.join(&tenant_id).join(&sha256);
    if let Some(parent) = storage_path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|_| ApiError::internal())?;
    }
    if !storage_path.exists() {
        let temp_path = storage_path.with_extension(format!("tmp-{}", Uuid::new_v4().simple()));
        tokio::fs::write(&temp_path, &uploaded.bytes)
            .await
            .map_err(|_| ApiError::internal())?;
        if let Err(error) = tokio::fs::rename(&temp_path, &storage_path).await {
            let _ = tokio::fs::remove_file(&temp_path).await;
            return Err(match error.kind() {
                std::io::ErrorKind::AlreadyExists => ApiError::internal(),
                _ => ApiError::internal(),
            });
        }
    }
    sqlx::query(
        "INSERT INTO source_documents \
         (id, tenant_id, channel, storage_uri, sha256, mime_type, received_at, \
          doc_type, triage_status, complexity, mm_operator, error_message) \
         VALUES ($1, $2, 'UPLOAD', $3, $4, $5, $6, NULL, 'RECEIVED', NULL, NULL, NULL)",
    )
    .bind(&document_id)
    .bind(&tenant_id)
    .bind(&storage_uri)
    .bind(&sha256)
    .bind(&uploaded.mime_type)
    .bind(&received_at)
    .execute(&state.pool)
    .await
    .map_err(|_| ApiError::internal())?;

    let pipeline_country = match tenant.country {
        CoreCountryCode::Ci => ai_pipeline::CountryCode::Ci,
        CoreCountryCode::Tg => ai_pipeline::CountryCode::Tg,
    };
    let input = DocumentInput {
        id: document_id.clone(),
        extraction_id: extraction_id.clone(),
        tenant_id: tenant_id.clone(),
        country_code: pipeline_country,
        channel: ai_pipeline::DocumentChannel::Upload,
        storage_uri: storage_uri.clone(),
        sha256: sha256.clone(),
        mime_type: uploaded.mime_type.clone(),
        received_at: received_at.clone(),
        processed_at: received_at.clone(),
        today: today_iso(),
        pages: vec![uploaded.bytes],
    };
    let pool = state.pool.clone();
    let mut entry_id = None;
    let mut entry_status = None;
    let mut hitl_task_id = None;
    let mut pipeline_error = None;
    match run_pipeline(
        &ingestion,
        &pool,
        &tenant_id,
        &document_id,
        &extraction_id,
        input,
        uploaded.financial_account_id.as_deref(),
        tenant.country,
        tenant.settings,
    )
    .await
    {
        Ok(Some(outcome)) => {
            entry_id = Some(outcome.entry_id.clone());
            entry_status = Some(outcome.entry_status.clone());
            hitl_task_id = outcome.hitl_task_id.clone();
            if let Some(task_id) = &outcome.hitl_task_id {
                state.notify_pending_hitl(&tenant_id, task_id);
            }
        }
        Ok(None) => {}
        Err(error) => {
            let _ = persist_error(&state.pool, &tenant_id, &document_id, &error).await;
            pipeline_error = Some(error);
        }
    }
    // Best-effort audit: the pipeline rows are already committed, so a
    // failed audit must not turn a successful ingestion into a 500.
    if let Ok(mut tx) = state.pool.begin().await {
        let _ = write_audit(
            &mut tx,
            &principal,
            "DOCUMENT_INGEST",
            "SOURCE_DOCUMENT",
            &document_id,
            json!({ "entry_id": entry_id, "entry_status": entry_status, "hitl_task_id": hitl_task_id, "error": pipeline_error }),
        )
        .await;
        let _ = tx.commit().await;
    }
    let view = load_document_view(&state.pool, &tenant_id, &document_id)
        .await?
        .ok_or_else(ApiError::internal)?;
    Ok((StatusCode::CREATED, Json(document_json(&view))))
}

/// Run triage -> extraction -> statement lines / entry stage, persisting
/// each step. Returns `Ok(None)` when no entry was produced (ignored
/// document, or the entry stage deferred it), `Ok(Some(outcome))` when an
/// entry was produced, or `Err(message)` when a step failed — the caller
/// persists the message on the document as `ERROR`.
#[allow(clippy::too_many_arguments)]
async fn run_pipeline(
    ingestion: &Ingestion,
    pool: &AnyPool,
    tenant_id: &str,
    document_id: &str,
    extraction_id: &str,
    input: DocumentInput,
    financial_account_id: Option<&str>,
    country: CoreCountryCode,
    settings: TenantHitlSettings,
) -> Result<Option<EntryStageOutcome>, String> {
    let jev = ingestion.jev.clone();
    let triage_input = input.clone();
    let triage = spawn_blocking(move || DocumentTriage::new(jev).triage(&triage_input))
        .await
        .map_err(|_| "pipeline task failed".to_owned())?
        .map_err(|error| pipeline_error_message(&error))?;
    let document_type = triage
        .document_type
        .map(|document_type| match document_type {
            ai_pipeline::DocumentType::PurchaseInvoice => "PURCHASE_INVOICE",
            ai_pipeline::DocumentType::SalesInvoice => "SALES_INVOICE",
            ai_pipeline::DocumentType::BankStatement => "BANK_STATEMENT",
            ai_pipeline::DocumentType::MobileMoneyStatement => "MOBILE_MONEY_STATEMENT",
        });
    let complexity = triage.complexity.map(|complexity| match complexity {
        ai_pipeline::DocumentComplexity::Simple => "SIMPLE",
        ai_pipeline::DocumentComplexity::Complex => "COMPLEX",
    });
    sqlx::query(
        "UPDATE source_documents SET triage_status = $1, doc_type = $2, complexity = $3 \
         WHERE tenant_id = $4 AND id = $5",
    )
    .bind(if triage.is_accounting_document {
        "ACCEPTED"
    } else {
        "IGNORED"
    })
    .bind(document_type)
    .bind(complexity)
    .bind(tenant_id)
    .bind(document_id)
    .execute(pool)
    .await
    .map_err(|_| "persistence operation failed".to_owned())?;
    if !triage.is_accounting_document {
        return Ok(None);
    }
    let document_type = triage
        .document_type
        .ok_or_else(|| "invalid triage response".to_owned())?;
    let triage_complexity = triage
        .complexity
        .ok_or_else(|| "invalid triage response".to_owned())?;
    let gemini = ingestion.gemini.clone();
    let extract_input = input.clone();
    let (model, payload, confidence_bp) = spawn_blocking(move || {
        OcrExtractor::new(gemini).extract(&extract_input, document_type, triage_complexity)
    })
    .await
    .map_err(|_| "pipeline task failed".to_owned())?
    .map_err(|error| pipeline_error_message(&error))?;
    let model_name = ingestion.gemini.model_name(model);
    let payload_json =
        serde_json::to_string(&payload).map_err(|_| "serialization failed".to_owned())?;
    let now = now_iso();
    sqlx::query(
        "INSERT INTO extractions \
         (id, tenant_id, document_id, model, schema_version, payload_json, confidence_bp, created_at) \
         VALUES ($1, $2, $3, $4, '1', $5, $6, $7)",
    )
    .bind(extraction_id)
    .bind(tenant_id)
    .bind(document_id)
    .bind(model_name)
    .bind(&payload_json)
    .bind(i32::from(confidence_bp))
    .bind(&now)
    .execute(pool)
    .await
    .map_err(|_| "persistence operation failed".to_owned())?;
    if matches!(
        document_type,
        ai_pipeline::DocumentType::BankStatement | ai_pipeline::DocumentType::MobileMoneyStatement
    ) {
        let Some(financial_account_id) = financial_account_id else {
            return Err("statement upload requires financial_account_id".to_owned());
        };
        insert_statement_lines(
            pool,
            tenant_id,
            document_id,
            financial_account_id,
            &payload,
            &now,
        )
        .await?;
        return Ok(None);
    }
    let outcome = ingestion
        .entry_stage
        .process(
            pool,
            tenant_id,
            document_id,
            extraction_id,
            &payload,
            confidence_bp,
            country,
            settings,
            &now,
        )
        .await
        .map_err(|_| "entry stage failed".to_owned())?;
    Ok(outcome)
}

pub(crate) async fn get_document(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(document_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    let view = load_document_view(&state.pool, &principal.tenant_id, &document_id)
        .await?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "document not found"))?;
    Ok(Json(document_json(&view)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_from_days_matches_known_dates() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(20_454), (2026, 1, 1));
        assert_eq!(format_iso(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_iso(1_767_225_600), "2026-01-01T00:00:00Z");
    }

    #[test]
    fn sha256_hex_matches_known_digest() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn entry_proposal_json_refuses_inconsistent_totals_with_reason() {
        let payload = json!({
            "document_type": "PURCHASE_INVOICE", "currency": "XOF",
            "supplier": {"name": "Fournisseur"},
            "document": {"number": "F-2", "issue_date": "2026-01-05"},
            "lines": [{"line_ref": "L1", "description": "Service", "amount_ht": 1000,
                       "vat_rate_printed_pct": 18, "vat_amount": 180, "amount_ttc": 1180}],
            "totals": {"total_ht": 1000, "total_vat": 180, "total_ttc": 9999},
            "quality": {"flags": []}
        });
        let suggestion = json!({"output": {"decisions": [
            {"line_ref": "L1", "selected_account": "604", "candidate_rank": 1,
             "confidence_bp": 9500}
        ]}});
        let proposal = entry_proposal_json(&payload, &suggestion, CoreCountryCode::Ci)
            .expect("proposal computed");
        assert_eq!(proposal["status"], "REFUSED");
        assert_eq!(proposal["lines"].as_array().map(|l| l.len()), Some(0));
        assert_eq!(proposal["refusals"][0]["code"], "TOTALS_INCONSISTENT");
        assert!(proposal["refusals"][0]["message"]
            .as_str()
            .is_some_and(|message| !message.is_empty()));
    }

    #[test]
    fn entry_proposal_json_without_vat() {
        let payload = json!({
            "document_type": "PURCHASE_INVOICE", "currency": "XOF",
            "supplier": {"name": "Fournisseur"},
            "document": {"number": "F-3", "issue_date": "2026-01-05"},
            "lines": [{"line_ref": "L1", "description": "Loyer", "amount_ht": 80000,
                       "vat_rate_printed_pct": null, "vat_amount": null,
                       "amount_ttc": 80000}],
            "totals": {"total_ht": 80000, "total_vat": 0, "total_ttc": 80000},
            "quality": {"flags": []}
        });
        let suggestion = json!({"output": {"decisions": [
            {"line_ref": "L1", "selected_account": "622", "candidate_rank": 2,
             "confidence_bp": 9000}
        ]}});
        let proposal = entry_proposal_json(&payload, &suggestion, CoreCountryCode::Tg)
            .expect("proposal computed");
        assert_eq!(proposal["status"], "PROPOSED");
        assert_eq!(proposal["lines"].as_array().map(|l| l.len()), Some(2));
        assert_eq!(proposal["total_vat_xof"], "0");
        assert_eq!(proposal["total_debit_xof"], "80000");
        assert_eq!(proposal["total_credit_xof"], "80000");
    }

    #[test]
    fn derive_status_prefers_error_then_entry_then_extraction() {
        let base = DocumentView {
            id: "doc".to_owned(),
            tenant_id: "tenant-a".to_owned(),
            channel: "UPLOAD".to_owned(),
            storage_uri: "tenant-a/abc".to_owned(),
            sha256: "abc".to_owned(),
            mime_type: "application/pdf".to_owned(),
            received_at: "2026-01-01T00:00:00Z".to_owned(),
            document_type: Some("PURCHASE_INVOICE".to_owned()),
            triage_status: "ACCEPTED".to_owned(),
            error_message: None,
            imputation_suggestion: None,
            entry_proposal: None,
            extraction_id: None,
            confidence_bp: None,
            entry_id: None,
            entry_status: None,
            hitl_task_id: None,
            statement_lines_count: 0,
        };
        assert_eq!(derive_status(&base), "ACCEPTED");
        let extracted = DocumentView {
            imputation_suggestion: None,
            entry_proposal: None,
            extraction_id: Some("ext-1".to_owned()),
            ..DocumentView {
                id: base.id.clone(),
                tenant_id: base.tenant_id.clone(),
                channel: base.channel.clone(),
                storage_uri: base.storage_uri.clone(),
                sha256: base.sha256.clone(),
                mime_type: base.mime_type.clone(),
                received_at: base.received_at.clone(),
                document_type: base.document_type.clone(),
                triage_status: base.triage_status.clone(),
                error_message: None,
                imputation_suggestion: None,
                entry_proposal: None,
                extraction_id: None,
                confidence_bp: None,
                entry_id: None,
                entry_status: None,
                hitl_task_id: None,
                statement_lines_count: 0,
            }
        };
        assert_eq!(derive_status(&extracted), "EXTRACTED");
        assert_eq!(
            entry_deferred_reason(&extracted),
            Some("IMPUTATION_UNAVAILABLE")
        );
        let failed = DocumentView {
            error_message: Some("Gemini extraction request failed".to_owned()),
            ..DocumentView {
                id: base.id.clone(),
                tenant_id: base.tenant_id.clone(),
                channel: base.channel.clone(),
                storage_uri: base.storage_uri.clone(),
                sha256: base.sha256.clone(),
                mime_type: base.mime_type.clone(),
                received_at: base.received_at.clone(),
                document_type: base.document_type.clone(),
                triage_status: base.triage_status.clone(),
                error_message: None,
                imputation_suggestion: None,
                entry_proposal: None,
                extraction_id: Some("ext-1".to_owned()),
                confidence_bp: None,
                entry_id: None,
                entry_status: None,
                hitl_task_id: None,
                statement_lines_count: 0,
            }
        };
        assert_eq!(derive_status(&failed), "ERROR");
        assert_eq!(entry_deferred_reason(&failed), None);
    }
}
