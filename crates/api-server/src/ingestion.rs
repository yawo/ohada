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
//! # Durable ingestion (#107)
//! Each pipeline step (`TRIAGE`, `EXTRACTION`, `STATEMENT_LINES`,
//! `ENTRY`) is a persisted `ingestion_steps` row (migration 0016):
//! status, attempt count, error, `next_retry_at` (exponential backoff
//! after a provider error) and timestamps. Claiming a step is one
//! conditional `UPDATE`, so concurrent relaunches, duplicate uploads
//! and process restarts cannot run the same step twice; the artifacts
//! themselves stay guarded by their uniqueness (one extraction per
//! document and one statement line per line number, 0016; the initial
//! proposal/HITL marker, 0014). Every transition is audited
//! (`INGESTION_STEP`). An interrupted document is relaunched without
//! re-upload from the stored file, either explicitly
//! (`POST /documents/:id/resume`, which bypasses the backoff but not a
//! step still running) or automatically by the startup/periodic scan
//! ([`resume_pending_ingestions`], which respects the backoff). A
//! `RUNNING` step older than the stale threshold is reclaimable: its
//! process is presumed dead. Future email/WhatsApp/API connectors
//! enqueue the same normalized [`IngestionCommand`].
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
    select_document_subtype_v2,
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
use core_accounting::country_pack::{
    CountryPackError, CountryPackResolver, PackProvenance, VatAccountMappingBook,
};
use core_accounting::withholding::{AttestationFact, WithholdingFacts};
use core_accounting::{
    propose_purchase_entry_with_vat_mappings, refusals_are_hard_block, tax::TaxRuleBook,
    CountryCode as CoreCountryCode, ExtractedPurchaseLine, HitlReasonCode, JsonAccountCatalog,
    ProposalOutcome, ProposalRefusal, ProposalRefusalCode, PurchaseEntryProposal,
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

pub(crate) const ALLOWED_MIME_TYPES: [&str; 4] =
    ["application/pdf", "image/png", "image/jpeg", "image/webp"];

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
    /// `None` for a BLOCKED triage case (#105): no journal entry is
    /// created, fictitious or otherwise.
    pub entry_id: Option<String>,
    pub entry_status: String,
    pub hitl_task_id: Option<String>,
    pub blocked_case_id: Option<String>,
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

/// Sélecteur explicite de version d'extraction (#113), indépendant
/// de `OHADA_AI_PROVIDER` : sans `OHADA_EXTRACTION_VERSION`, v2 est
/// le défaut des nouvelles extractions pour tout profil valide
/// (absent, `production`, `fictitious-test`). v1 ne s'obtient
/// qu'avec `OHADA_EXTRACTION_VERSION=v1`. Valeur invalide = erreur
/// de démarrage, jamais un repli.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtractionVersion {
    V1,
    V2,
}

impl ExtractionVersion {
    /// Lecture commune (#140 revue) : `NotPresent` seul autorise le
    /// défaut ; une valeur présente mais non UTF-8 est une erreur
    /// identifiant la variable, jamais traitée comme absente.
    fn read_env(name: &'static str) -> Result<Option<String>, PipelineError> {
        match std::env::var(name) {
            Ok(value) => Ok(Some(value)),
            Err(std::env::VarError::NotPresent) => Ok(None),
            Err(std::env::VarError::NotUnicode(_)) => Err(PipelineError::VertexConfig(name)),
        }
    }

    pub fn from_env() -> Result<Self, PipelineError> {
        Self::resolve(
            Self::read_env("OHADA_PROFILE")?.as_deref(),
            Self::read_env("OHADA_EXTRACTION_VERSION")?.as_deref(),
        )
    }

    pub fn resolve(profile: Option<&str>, selector: Option<&str>) -> Result<Self, PipelineError> {
        // Profil toujours validé, même avec sélecteur explicite
        // (revue #138) : une config invalide ne passe jamais.
        match profile {
            None | Some("production") | Some("fictitious-test") => {}
            Some(_) => return Err(PipelineError::VertexConfig("OHADA_PROFILE")),
        }
        match selector {
            Some("v1") => Ok(Self::V1),
            Some("v2") => Ok(Self::V2),
            Some(_) => Err(PipelineError::VertexConfig("OHADA_EXTRACTION_VERSION")),
            None => Ok(Self::V2),
        }
    }

    /// Validation de démarrage (#138), indépendante du provider :
    /// profil, sélecteur et provider invalides bloquent le serveur,
    /// ils ne coupent pas silencieusement l'ingestion.
    pub fn validate_startup_config(
        profile: Option<&str>,
        selector: Option<&str>,
        provider: Option<&str>,
    ) -> Result<Self, PipelineError> {
        let version = Self::resolve(profile, selector)?;
        match provider {
            None | Some("legacy") | Some("vertex") => Ok(version),
            Some(_) => Err(PipelineError::VertexConfig("OHADA_AI_PROVIDER")),
        }
    }

    pub fn validate_startup_env() -> Result<Self, PipelineError> {
        Self::validate_startup_config(
            Self::read_env("OHADA_PROFILE")?.as_deref(),
            Self::read_env("OHADA_EXTRACTION_VERSION")?.as_deref(),
            Self::read_env("OHADA_AI_PROVIDER")?.as_deref(),
        )
    }
}

/// Vue consommateur d'une extraction persistée, déterminée par sa
/// version persistée (#113) : v1 = payload brut v1 ; v2 = enveloppe
/// explicite portant le normalisé versionné, jamais déguisée en v1.
pub(crate) fn consumer_payload(
    schema_version: &str,
    payload: &Value,
    normalized: Option<&Value>,
) -> Value {
    if schema_version == "2" {
        json!({
            "extraction_schema_version": "2",
            "document_type": payload["document_type"],
            "document_subtype": payload["document_subtype"],
            "normalized": normalized,
        })
    } else {
        payload.clone()
    }
}

fn is_v2_payload(payload: &Value) -> bool {
    payload["extraction_schema_version"] == "2"
}

/// État d'extraction décidé par le backend (#138, 2e revue) : source
/// unique pour le détail HITL/document, l'écran et approve/correct.
/// `NONE` = tâche manuelle sans OCR attendu, approuvable ; `V2`
/// incomplet/incohérent = non approuvable, erreur explicite.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ExtractionState {
    pub kind: &'static str,
    pub approvable: bool,
    pub error: Option<String>,
}

impl ExtractionState {
    pub(crate) fn to_json(&self) -> Value {
        json!({
            "kind": self.kind,
            "approvable": self.approvable,
            "error": self.error,
        })
    }
}

/// Pièces persistées d'une extraction, telles que relues en base.
#[derive(Default)]
pub(crate) struct PersistedExtractionParts<'a> {
    pub extraction_id: Option<&'a str>,
    pub schema_version: Option<&'a str>,
    pub payload_json: Option<&'a str>,
    pub pack_id: Option<&'a str>,
    pub pack_version: Option<&'a str>,
    pub content_hash: Option<&'a str>,
    pub normalized_json: Option<&'a str>,
    pub record_schema_version: Option<&'a str>,
    pub fragment_pack_id: Option<&'a str>,
    pub fragment_pack_version: Option<&'a str>,
    pub fragment_content_hash: Option<&'a str>,
    /// Pays du tenant en base, quand l'appelant le connaît : le
    /// normalisé ne peut pas le redéclarer autrement.
    pub tenant_country_code: Option<&'a str>,
    /// Contexte fiscal de l'écriture liée : `None` = pas d'écriture
    /// à contrôler (vue document sans écriture), `Some(None)` =
    /// écriture sans contexte, `Some(Some(json))` = contexte relu.
    pub entry_tax_context_json: Option<Option<&'a str>>,
}

fn v2_invalid(error: impl Into<String>) -> ExtractionState {
    ExtractionState {
        kind: "V2",
        approvable: false,
        error: Some(error.into()),
    }
}

/// Clés exactement attendues dans un objet JSON persisté (#138, 3e
/// revue) : une clé requise absente ne doit pas devenir un `None`
/// silencieux à la désérialisation typée.
fn has_exact_keys(value: &Value, expected: &[&str]) -> bool {
    value.as_object().is_some_and(|object| {
        object.len() == expected.len() && expected.iter().all(|key| object.contains_key(*key))
    })
}

/// Validation unique selon la version persistée (#138) : v1 et
/// manuel inchangés ; v2 exige brut lisible conforme au schéma v2,
/// normalisé typé complet, cohérence brut/normalisé et les deux
/// triplets de provenance complets, cohérents entre colonnes et
/// normalisé, Country Pack résoluble par `resolve_provenance`.
/// Aucun repli historique v1 pour une ligne v2.
pub(crate) fn validate_persisted_extraction(
    parts: &PersistedExtractionParts<'_>,
    resolver: Option<&CountryPackResolver>,
) -> ExtractionState {
    if parts.extraction_id.is_none() {
        return ExtractionState {
            kind: "NONE",
            approvable: true,
            error: None,
        };
    }
    match parts.schema_version {
        Some("1") => ExtractionState {
            kind: "V1",
            approvable: true,
            error: None,
        },
        Some("2") => validate_persisted_v2(parts, resolver),
        other => ExtractionState {
            kind: "INVALID",
            approvable: false,
            error: Some(format!(
                "version d'extraction persistée inconnue : {}",
                other.unwrap_or("absente")
            )),
        },
    }
}

/// Cohérence normalisé/brut (#145, ré-revue) : égalité stricte,
/// à une seule équivalence près — un dossier v2 préexistant au
/// champ additif `airsi_rate_printed_bp` porte un brut historique
/// sans la clé et un normalisé persisté sans la clé, alors que
/// l'attendu actuel sérialise `null`. Absent vaut alors `null`
/// pour ce seul champ, ligne par ligne, uniquement quand le brut
/// historique n'a pas la clé. Une valeur AIRSI lue non nulle, un
/// brut explicite `null` (format actuel) ou toute divergence sur
/// un autre champ restent incohérents. Le JSON persisté n'est
/// jamais réécrit : l'adaptation ne vit que dans la comparaison.
fn normalized_matches_expected(normalized: &Value, expected: &Value, raw: &Value) -> bool {
    if normalized == expected {
        return true;
    }
    let mut adapted = normalized.clone();
    let (Some(lines), Some(raw_lines)) = (adapted["lines"].as_array_mut(), raw["lines"].as_array())
    else {
        return false;
    };
    if lines.len() != raw_lines.len() {
        return false;
    }
    for (line, raw_line) in lines.iter_mut().zip(raw_lines) {
        let (Some(object), Some(raw_object)) = (line.as_object_mut(), raw_line.as_object()) else {
            return false;
        };
        if !object.contains_key("airsi_rate_printed_bp")
            && !raw_object.contains_key("airsi_rate_printed_bp")
        {
            object.insert("airsi_rate_printed_bp".to_owned(), Value::Null);
        }
    }
    adapted == *expected
}

fn validate_persisted_v2(
    parts: &PersistedExtractionParts<'_>,
    resolver: Option<&CountryPackResolver>,
) -> ExtractionState {
    let Some(payload_json) = parts.payload_json else {
        return v2_invalid("extraction v2 invalide : brut absent");
    };
    let raw: Value = match serde_json::from_str(payload_json) {
        Ok(raw) => raw,
        Err(_) => return v2_invalid("extraction v2 invalide : brut illisible"),
    };
    if ai_pipeline::extraction_v2::validate_extraction_v2_schema(&raw).is_err()
        || serde_json::from_value::<ai_pipeline::extraction_v2::ExtractionV2>(raw.clone()).is_err()
    {
        return v2_invalid("extraction v2 invalide : brut non conforme au schéma v2");
    }
    if parts.record_schema_version != Some("2") {
        return v2_invalid("extraction v2 invalide : normalisé absent ou version incohérente");
    }
    let Some(normalized_json) = parts.normalized_json else {
        return v2_invalid("extraction v2 invalide : normalisé absent");
    };
    // Clés requises dans le JSON tel que persisté, avant toute
    // désérialisation en `Option` qui masquerait une clé absente.
    let normalized_value: Value = match serde_json::from_str(normalized_json) {
        Ok(value) => value,
        Err(_) => return v2_invalid("extraction v2 invalide : normalisé mal formé"),
    };
    if !has_exact_keys(
        &normalized_value,
        &[
            "record_schema_version",
            "source_schema_version",
            "tenant_country_code",
            "pack_provenance",
            "extraction_v2_pack_provenance",
            "extraction",
            "validation",
        ],
    ) || !has_exact_keys(
        &normalized_value["validation"],
        &[
            "status",
            "flags",
            "totals_check",
            "lines_sum_check",
            "certified_amounts_check",
            "statement_balance_check",
            "totals_difference_xof",
        ],
    ) || !has_exact_keys(
        &normalized_value["pack_provenance"],
        &["pack_id", "pack_version", "content_hash"],
    ) || !has_exact_keys(
        &normalized_value["extraction_v2_pack_provenance"],
        &["pack_id", "pack_version", "content_hash", "country_code"],
    ) || ai_pipeline::extraction_v2::validate_extraction_v2_schema(
        &normalized_value["extraction"],
    )
    .is_err()
    {
        return v2_invalid("extraction v2 invalide : normalisé mal formé ou clé requise absente");
    }
    let normalized: ai_pipeline::extraction_v2::NormalizedExtractionV2 =
        match serde_json::from_value(normalized_value.clone()) {
            Ok(normalized) => normalized,
            Err(_) => return v2_invalid("extraction v2 invalide : normalisé mal formé"),
        };
    if normalized.record_schema_version != "2"
        || normalized.source_schema_version != "2"
        || normalized.extraction.schema_version != "2"
    {
        return v2_invalid("extraction v2 invalide : versions du normalisé incohérentes");
    }
    // Pays du tenant en base : le normalisé ne le redéclare pas.
    if let Some(tenant_country) = parts.tenant_country_code {
        let declared = match normalized.tenant_country_code {
            CoreCountryCode::Ci => "CI",
            CoreCountryCode::Tg => "TG",
            CoreCountryCode::Sn => "SN",
        };
        if declared != tenant_country {
            return v2_invalid("extraction v2 invalide : pays du normalisé divergent du tenant");
        }
    }
    // Cohérence stricte brut -> normalisé : seul écart admis, la
    // mise à null d'un champ absent/illisible contredit, avec son
    // flag. Un montant lu disparu (null ou clé absente) bloque.
    let (expected_extraction, contradicted_paths) =
        match ai_pipeline::extraction_v2::expected_normalized_extraction(&raw) {
            Ok(expected) => expected,
            Err(_) => {
                return v2_invalid("extraction v2 invalide : brut non conforme au schéma v2");
            }
        };
    if !normalized_matches_expected(&normalized_value["extraction"], &expected_extraction, &raw) {
        return v2_invalid("extraction v2 invalide : normalisé incohérent avec le brut");
    }
    let flagged_contradictions: Vec<&str> = normalized
        .validation
        .flags
        .iter()
        .filter(|flag| {
            flag.code
                == ai_pipeline::extraction_v2::ValidationFlagCodeV2::FieldValueContradictsStatus
        })
        .map(|flag| flag.field_path.as_str())
        .collect();
    if flagged_contradictions.len() != contradicted_paths.len()
        || !contradicted_paths
            .iter()
            .all(|path| flagged_contradictions.contains(&path.as_str()))
    {
        return v2_invalid(
            "extraction v2 invalide : flag de contradiction statut/valeur absent ou divergent",
        );
    }
    // Triplet Country Pack : colonnes complètes = normalisé, résoluble.
    let pack = &normalized.pack_provenance;
    if parts.pack_id != Some(pack.pack_id.as_str())
        || parts.pack_version != Some(pack.pack_version.as_str())
        || parts.content_hash != Some(pack.content_hash.as_str())
        || pack.pack_id.is_empty()
        || pack.pack_version.is_empty()
        || pack.content_hash.is_empty()
    {
        return v2_invalid(
            "extraction v2 invalide : provenance Country Pack absente ou divergente",
        );
    }
    let embedded;
    let resolver = match resolver {
        Some(resolver) => resolver,
        None => match CountryPackResolver::embedded() {
            Ok(resolver) => {
                embedded = resolver;
                embedded
            }
            Err(_) => {
                return v2_invalid("extraction v2 invalide : registre de packs illisible");
            }
        },
    };
    if resolver
        .resolve_provenance(normalized.tenant_country_code, pack)
        .is_err()
    {
        return v2_invalid(
            "extraction v2 invalide : provenance Country Pack divergente ou inconnue",
        );
    }
    // Triplet fragments : colonnes = normalisé, et provenance
    // reconnue pour ce pays (embarquée ou historique enregistrée),
    // pas seulement cohérente entre ses deux copies.
    let fragment = &normalized.extraction_v2_pack_provenance;
    if parts.fragment_pack_id != Some(fragment.pack_id.as_str())
        || parts.fragment_pack_version != Some(fragment.pack_version.as_str())
        || parts.fragment_content_hash != Some(fragment.content_hash.as_str())
        || !core_accounting::extraction_v2_prompts::extraction_v2_pack_provenance_recognized(
            normalized.tenant_country_code,
            fragment,
        )
    {
        return v2_invalid(
            "extraction v2 invalide : provenance du pack de fragments absente, divergente ou non reconnue pour ce pays",
        );
    }
    // Contexte fiscal de l'écriture liée : même contrôle que
    // détail/approve/correct. Absent ou divergent, jamais de repli
    // sur les règles historiques v1 pour une tâche v2.
    if let Some(entry_tax_context) = parts.entry_tax_context_json {
        let context: Value =
            match entry_tax_context.and_then(|json| serde_json::from_str(json).ok()) {
                Some(context) => context,
                None => {
                    return v2_invalid(
                    "extraction v2 invalide : contexte fiscal de l'écriture absent ou illisible",
                );
                }
            };
        let country = match normalized.tenant_country_code {
            CoreCountryCode::Ci => "CI",
            CoreCountryCode::Tg => "TG",
            CoreCountryCode::Sn => "SN",
        };
        if context["source"] != "AI_PROPOSAL"
            || context["extraction_schema_version"] != "2"
            || context["country"] != country
            || context["pack_id"] != pack.pack_id.as_str()
            || context["pack_version"] != pack.pack_version.as_str()
            || context["content_hash"] != pack.content_hash.as_str()
            || context["fragment_pack_id"] != fragment.pack_id.as_str()
            || context["fragment_pack_version"] != fragment.pack_version.as_str()
            || context["fragment_content_hash"] != fragment.content_hash.as_str()
        {
            return v2_invalid(
                "extraction v2 invalide : contexte fiscal de l'écriture absent ou divergent de la provenance v2",
            );
        }
    }
    ExtractionState {
        kind: "V2",
        approvable: true,
        error: None,
    }
}

/// Pièces persistées possédées d'une extraction relue en
/// transaction (#105, revue Instinct) : détail, correction à la
/// source et rejeu lisent la même extraction — celle du dossier
/// (`proposal_blocked_cases.extraction_id`), jamais la dernière du
/// document — et la valident par le même
/// `validate_persisted_extraction` (#138 : cohérence brut/normalisé
/// et les deux triplets de provenance).
struct OwnedPersistedExtraction {
    extraction_id: String,
    schema_version: Option<String>,
    payload_json: Option<String>,
    pack_id: Option<String>,
    pack_version: Option<String>,
    content_hash: Option<String>,
    normalized_json: Option<String>,
    record_schema_version: Option<String>,
    fragment_pack_id: Option<String>,
    fragment_pack_version: Option<String>,
    fragment_content_hash: Option<String>,
    tenant_country_code: Option<String>,
    confidence_bp: Option<i32>,
}

impl OwnedPersistedExtraction {
    fn parts<'a>(
        &'a self,
        entry_tax_context_json: Option<Option<&'a str>>,
    ) -> PersistedExtractionParts<'a> {
        PersistedExtractionParts {
            extraction_id: Some(&self.extraction_id),
            schema_version: self.schema_version.as_deref(),
            payload_json: self.payload_json.as_deref(),
            pack_id: self.pack_id.as_deref(),
            pack_version: self.pack_version.as_deref(),
            content_hash: self.content_hash.as_deref(),
            normalized_json: self.normalized_json.as_deref(),
            record_schema_version: self.record_schema_version.as_deref(),
            fragment_pack_id: self.fragment_pack_id.as_deref(),
            fragment_pack_version: self.fragment_pack_version.as_deref(),
            fragment_content_hash: self.fragment_content_hash.as_deref(),
            tenant_country_code: self.tenant_country_code.as_deref(),
            entry_tax_context_json,
        }
    }

    /// Garde v2 de #138, sans écriture liée à contrôler.
    fn validate(&self, resolver: &CountryPackResolver) -> ExtractionState {
        validate_persisted_extraction(&self.parts(None), Some(resolver))
    }

    /// Même garde avec le contexte fiscal de l'écriture qui sera
    /// liée : celui qui sera écrit pour une nouvelle proposition,
    /// ou celui réellement persisté (`None` = NULL en base) pour
    /// une écriture récupérée déjà créée mais non liée. Un triplet
    /// divergent entre extraction, normalisé et contexte bloque
    /// avant toute création/liaison, pas à l'approbation.
    fn validate_with_entry_context(
        &self,
        resolver: &CountryPackResolver,
        tax_context_json: Option<&str>,
    ) -> ExtractionState {
        validate_persisted_extraction(&self.parts(Some(tax_context_json)), Some(resolver))
    }

    fn consumer_payload(&self) -> Option<Value> {
        let raw: Value = serde_json::from_str(self.payload_json.as_deref()?).ok()?;
        let normalized = self
            .normalized_json
            .as_deref()
            .and_then(|json| serde_json::from_str::<Value>(json).ok());
        Some(consumer_payload(
            self.schema_version.as_deref().unwrap_or("1"),
            &raw,
            normalized.as_ref(),
        ))
    }
}

async fn load_persisted_extraction_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    tenant_id: &str,
    extraction_id: &str,
) -> Result<Option<OwnedPersistedExtraction>, ApiError> {
    let row = sqlx::query(
        "SELECT x.id, x.confidence_bp, x.payload_json, x.schema_version,                 x.pack_id, x.pack_version, x.content_hash,                 n.normalized_json, n.record_schema_version,                 n.fragment_pack_id, n.fragment_pack_version,                 n.fragment_content_hash, tn.country_code AS tenant_country_code          FROM extractions x          JOIN tenants tn ON tn.id = x.tenant_id          LEFT JOIN extraction_normalized_v2 n            ON n.tenant_id = x.tenant_id AND n.extraction_id = x.id          WHERE x.tenant_id = $1 AND x.id = $2",
    )
    .bind(tenant_id)
    .bind(extraction_id)
    .fetch_optional(&mut **tx)
    .await?;
    row.map(|row| {
        let get = |name: &str| row.try_get::<Option<String>, _>(name).ok().flatten();
        Ok(OwnedPersistedExtraction {
            extraction_id: row.try_get("id")?,
            schema_version: get("schema_version"),
            payload_json: get("payload_json"),
            pack_id: get("pack_id"),
            pack_version: get("pack_version"),
            content_hash: get("content_hash"),
            normalized_json: get("normalized_json"),
            record_schema_version: get("record_schema_version"),
            fragment_pack_id: get("fragment_pack_id"),
            fragment_pack_version: get("fragment_pack_version"),
            fragment_content_hash: get("fragment_content_hash"),
            tenant_country_code: get("tenant_country_code"),
            confidence_bp: row.try_get("confidence_bp")?,
        })
    })
    .transpose()
}

fn payload_issue_date(payload: &Value) -> &str {
    if is_v2_payload(payload) {
        payload["normalized"]["extraction"]["document"]["issue_date"]
            .as_str()
            .unwrap_or_default()
    } else {
        payload["document"]["issue_date"]
            .as_str()
            .unwrap_or_default()
    }
}

/// Échéance lue sur la pièce (#202) : payload normalisé v2
/// `document.due_date` (v1 : champ racine historique). Date
/// calendaire invalide ou absente = `None`, jamais fabriquée ni
/// corrigée ; elle est conservée de la proposition à
/// l'approbation/correction via `journal_entries.due_date`.
fn payload_due_date(payload: &Value) -> Option<String> {
    let raw = if is_v2_payload(payload) {
        payload["normalized"]["extraction"]["document"]["due_date"].as_str()
    } else {
        payload["document"]["due_date"].as_str()
    }?;
    let raw = raw.trim();
    crate::valid_report_date(raw).then(|| raw.to_owned())
}

/// Référence de facture du payload (#202) : `document.number`,
/// à défaut `document.invoice_reference` (payload normalisé v2 ;
/// v1 : mêmes champs racine s'ils existent). `None` si absente,
/// jamais fabriquée.
fn payload_invoice_reference(payload: &Value) -> Option<String> {
    let document = if is_v2_payload(payload) {
        &payload["normalized"]["extraction"]["document"]
    } else {
        &payload["document"]
    };
    ["number", "invoice_reference"]
        .iter()
        .filter_map(|field| document[*field].as_str())
        .map(str::trim)
        .find(|value| !value.is_empty())
        .map(str::to_owned)
}

/// Libellé de ligne de proposition (#202) : sans échéance, la
/// référence de facture est ajoutée au libellé de la ligne tiers
/// (suggestion de lettrage par référence) ; sinon inchangé.
fn proposal_line_label(
    label: &Option<String>,
    role: core_accounting::LineRole,
    invoice_reference: &Option<String>,
) -> Option<String> {
    match (invoice_reference, role) {
        (Some(reference), core_accounting::LineRole::ThirdParty)
            if !label
                .as_deref()
                .is_some_and(|label| label.contains(reference.as_str())) =>
        {
            Some(match label.as_deref().map(str::trim) {
                Some(label) if !label.is_empty() => format!("{label} — Réf. {reference}"),
                _ => format!("Réf. {reference}"),
            })
        }
        _ => label.clone(),
    }
}

/// Référence à porter dans le libellé tiers : seulement sans échéance.
fn label_invoice_reference(payload: &Value) -> Option<String> {
    if payload_due_date(payload).is_none() {
        payload_invoice_reference(payload)
    } else {
        None
    }
}

/// Everything the ingestion endpoints need besides the database pool:
/// storage location, provider clients, and the entry stage.
pub struct Ingestion {
    pub storage_dir: PathBuf,
    pub jev: Arc<dyn JevClient + Send + Sync>,
    pub gemini: Arc<dyn GeminiClient + Send + Sync>,
    pub(crate) entry_stage: Arc<dyn EntryStage + Send + Sync>,
    /// Registre de packs injecté (tests) ; `None` = packs embarqués
    /// courants (ci-2026-v2-1 / tg-2026-v2-2 / sn-2026-v1-2) + relecture ci-2026-v1/ci-2026-v2/tg-2026-v2-1/tg-2026-v2/tg-2026-v1/sn-2026-v1/sn-2026-v1-1.
    /// La production ne l'injecte jamais.
    pub(crate) pack_resolver: Option<Arc<CountryPackResolver>>,
    pub(crate) extraction_version: ExtractionVersion,
}

impl Ingestion {
    /// Build an ingestion stack with explicit provider clients and
    /// the deferred entry stage (no entry generation). Used by the
    /// PostgreSQL concurrency tests (#114) to exercise the real
    /// statement-import path (`POST /documents` -> extraction ->
    /// statement lines -> 1:1 suggestions) with mocked providers;
    /// production wiring stays [`Ingestion::from_env`].
    pub fn new(
        storage_dir: PathBuf,
        jev: Arc<dyn JevClient + Send + Sync>,
        gemini: Arc<dyn GeminiClient + Send + Sync>,
    ) -> Self {
        Self {
            storage_dir,
            jev,
            gemini,
            entry_stage: Arc::new(DeferredEntryStage),
            pack_resolver: None,
            extraction_version: ExtractionVersion::V1,
        }
    }

    /// Sélecteur explicite (#113), tests et profil test fictif.
    pub fn with_extraction_version(mut self, version: ExtractionVersion) -> Self {
        self.extraction_version = version;
        self
    }

    /// Injecte un registre de packs pays (#111, test fictif
    /// uniquement) : provenance et proposition suivent le pack
    /// injecté, avec son identité réelle.
    pub fn with_pack_resolver(mut self, resolver: Arc<CountryPackResolver>) -> Self {
        self.pack_resolver = Some(resolver);
        self
    }

    fn resolver(&self) -> Option<Arc<CountryPackResolver>> {
        match &self.pack_resolver {
            Some(resolver) => Some(resolver.clone()),
            None => CountryPackResolver::embedded()
                .ok()
                .map(|resolver| Arc::new(resolver.clone())),
        }
    }

    /// Build the production ingestion stack from the environment:
    /// `OHADA_AI_PROVIDER=vertex` uses Cloud Run identity and a validated catalog snapshot.
    /// Legacy mode retains its Jev and Gemini Developer API configuration.
    pub fn from_env(storage_dir: PathBuf) -> Result<Self, PipelineError> {
        let extraction_version = ExtractionVersion::from_env()?;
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
                    pack_resolver: None,
                    extraction_version,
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
            pack_resolver: None,
            extraction_version,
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
        // #184 : recalcul borné, même transaction (chemin test-only
        // aujourd'hui, même règle si un entry stage le réactive).
        crate::reconciliation::recalculate_for_posted_entry_tx(
            &mut tx,
            tenant_id,
            &draft.id,
            &now_iso(),
        )
        .await
        .map_err(|_| ApiError::internal())?;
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
        entry_id: Some(draft.id.clone()),
        entry_status: target_status.to_owned(),
        hitl_task_id,
        blocked_case_id: None,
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

pub(crate) fn format_iso(total_seconds: u64) -> String {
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
        "SN" => CoreCountryCode::Sn,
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

pub(crate) async fn persist_error(
    pool: &AnyPool,
    tenant_id: &str,
    document_id: &str,
    message: &str,
) -> Result<(), ApiError> {
    // Only fill a missing diagnostic: a step failure already persisted
    // its own message (and a concurrent resume may have cleared it).
    sqlx::query(
        "UPDATE source_documents SET error_message = $1 \
         WHERE tenant_id = $2 AND id = $3 AND error_message IS NULL",
    )
    .bind(message)
    .bind(tenant_id)
    .bind(document_id)
    .execute(pool)
    .await?;
    Ok(())
}

// --- Durable ingestion steps (#107) -----------------------------------

pub(crate) const STEP_TRIAGE: &str = "TRIAGE";
pub(crate) const STEP_EXTRACTION: &str = "EXTRACTION";
pub(crate) const STEP_STATEMENT_LINES: &str = "STATEMENT_LINES";
pub(crate) const STEP_ENTRY: &str = "ENTRY";
const INGESTION_STEPS: [&str; 4] = [
    STEP_TRIAGE,
    STEP_EXTRACTION,
    STEP_STATEMENT_LINES,
    STEP_ENTRY,
];

/// A `RUNNING` step started longer ago than this is presumed
/// interrupted (process killed): provider calls time out well before.
const STALE_RUNNING_SECONDS: u64 = 15 * 60;

/// Exponential backoff after a failed attempt: 30s, 60s, 120s, ...
/// capped at one hour. Persisted as `next_retry_at`; the automatic
/// scan respects it, an explicit resume bypasses it.
fn backoff_seconds(attempt: i32) -> u64 {
    let exponent = u32::try_from(attempt.saturating_sub(1)).unwrap_or(0).min(7);
    (30u64 << exponent).min(3_600)
}

fn now_epoch_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

pub(crate) fn iso_offset_seconds(offset: i64) -> String {
    let epoch = i64::try_from(now_epoch_seconds()).unwrap_or(0);
    format_iso(u64::try_from(epoch.saturating_add(offset)).unwrap_or(0))
}

fn step_rank(step: &str) -> usize {
    INGESTION_STEPS
        .iter()
        .position(|known| *known == step)
        .unwrap_or(INGESTION_STEPS.len())
}

#[derive(Debug, Clone)]
struct IngestionStepView {
    step: String,
    status: String,
    attempt: i32,
    error_message: Option<String>,
    next_retry_at: Option<String>,
    started_at: Option<String>,
    finished_at: Option<String>,
    updated_at: String,
}

async fn load_ingestion_steps(
    pool: &AnyPool,
    tenant_id: &str,
    document_id: &str,
) -> Result<Vec<IngestionStepView>, ApiError> {
    let rows = sqlx::query(
        "SELECT step, status, attempt, error_message, next_retry_at, started_at, \
         finished_at, updated_at FROM ingestion_steps \
         WHERE tenant_id = $1 AND document_id = $2",
    )
    .bind(tenant_id)
    .bind(document_id)
    .fetch_all(pool)
    .await?;
    let mut steps = rows
        .iter()
        .map(|row| {
            Ok(IngestionStepView {
                step: row.try_get("step")?,
                status: row.try_get("status")?,
                attempt: row.try_get("attempt")?,
                error_message: row.try_get("error_message")?,
                next_retry_at: row.try_get("next_retry_at")?,
                started_at: row.try_get("started_at")?,
                finished_at: row.try_get("finished_at")?,
                updated_at: row.try_get("updated_at")?,
            })
        })
        .collect::<Result<Vec<_>, ApiError>>()?;
    steps.sort_by_key(|view| step_rank(&view.step));
    Ok(steps)
}

/// Create the four `PENDING` step rows if missing (upload creates them
/// in the document transaction; resume creates them for documents that
/// predate migration 0016). Idempotent: the primary key arbitrates.
async fn ensure_ingestion_steps(
    pool: &AnyPool,
    tenant_id: &str,
    document_id: &str,
) -> Result<(), String> {
    let now = now_iso();
    for step in INGESTION_STEPS {
        let inserted = sqlx::query(
            "INSERT INTO ingestion_steps \
             (tenant_id, document_id, step, status, attempt, created_at, updated_at) \
             VALUES ($1, $2, $3, 'PENDING', 0, $4, $4)",
        )
        .bind(tenant_id)
        .bind(document_id)
        .bind(step)
        .bind(&now)
        .execute(pool)
        .await;
        match inserted {
            Ok(_) => {}
            Err(error) if is_unique_violation(&error) => {}
            Err(_) => return Err("persistence operation failed".to_owned()),
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn audit_step_transition(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    tenant_id: &str,
    document_id: &str,
    actor: &str,
    step: &str,
    status: &str,
    attempt: i32,
    error_message: Option<&str>,
    next_retry_at: Option<&str>,
) -> Result<(), ApiError> {
    write_audit_for_tenant(
        tx,
        tenant_id,
        actor,
        "INGESTION_STEP",
        "SOURCE_DOCUMENT",
        document_id,
        json!({
            "step": step,
            "status": status,
            "attempt": attempt,
            "error": error_message,
            "next_retry_at": next_retry_at,
        }),
    )
    .await
}

enum StepClaim {
    /// This caller owns the step for `attempt`.
    Claimed(i32),
    /// Already `SUCCEEDED` or `SKIPPED`: never run again.
    Done,
    /// Another caller is running it (fresh `RUNNING`).
    Running,
    /// Failed/pending but the backoff has not elapsed.
    Backoff(Option<String>),
}

/// Conditional claim `UPDATE` inside an open transaction: exactly
/// one concurrent caller transitions the row to `RUNNING` and
/// increments `attempt`. Returns the claimed attempt, or `None` when
/// the step is not claimable right now (done, freshly running, or
/// backoff not elapsed unless `force`).
#[allow(clippy::too_many_arguments)]
async fn claim_step_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    tenant_id: &str,
    document_id: &str,
    step: &str,
    actor: &str,
    force: bool,
) -> Result<Option<i32>, String> {
    let now = now_iso();
    let stale_cutoff = iso_offset_seconds(-i64::try_from(STALE_RUNNING_SECONDS).unwrap_or(900));
    let updated = sqlx::query(
        "UPDATE ingestion_steps \
         SET status = 'RUNNING', attempt = attempt + 1, started_at = $1, \
             finished_at = NULL, error_message = NULL, next_retry_at = NULL, \
             updated_at = $1 \
         WHERE tenant_id = $2 AND document_id = $3 AND step = $4 AND ( \
             (status IN ('PENDING', 'FAILED') \
              AND ($5 = 1 OR next_retry_at IS NULL OR next_retry_at <= $1)) \
             OR (status = 'RUNNING' \
                 AND (started_at IS NULL OR started_at <= $6)) \
         )",
    )
    .bind(&now)
    .bind(tenant_id)
    .bind(document_id)
    .bind(step)
    .bind(if force { 1i32 } else { 0i32 })
    .bind(&stale_cutoff)
    .execute(&mut **tx)
    .await
    .map_err(|_| "persistence operation failed".to_owned())?;
    if updated.rows_affected() != 1 {
        return Ok(None);
    }
    let attempt: i32 = sqlx::query_scalar(
        "SELECT attempt FROM ingestion_steps \
         WHERE tenant_id = $1 AND document_id = $2 AND step = $3",
    )
    .bind(tenant_id)
    .bind(document_id)
    .bind(step)
    .fetch_one(&mut **tx)
    .await
    .map_err(|_| "persistence operation failed".to_owned())?;
    audit_step_transition(
        tx,
        tenant_id,
        document_id,
        actor,
        step,
        "RUNNING",
        attempt,
        None,
        None,
    )
    .await
    .map_err(|_| "persistence operation failed".to_owned())?;
    Ok(Some(attempt))
}

/// Why a step could not be claimed, read after the failed claim.
async fn unclaimed_step_outcome(
    pool: &AnyPool,
    tenant_id: &str,
    document_id: &str,
    step: &str,
) -> Result<StepClaim, String> {
    let row = sqlx::query(
        "SELECT status, next_retry_at FROM ingestion_steps \
         WHERE tenant_id = $1 AND document_id = $2 AND step = $3",
    )
    .bind(tenant_id)
    .bind(document_id)
    .bind(step)
    .fetch_optional(pool)
    .await
    .map_err(|_| "persistence operation failed".to_owned())?;
    let Some(row) = row else {
        return Err("persistence operation failed".to_owned());
    };
    let status: String = row
        .try_get("status")
        .map_err(|_| "persistence operation failed".to_owned())?;
    Ok(match status.as_str() {
        "SUCCEEDED" | "SKIPPED" => StepClaim::Done,
        "RUNNING" => StepClaim::Running,
        _ => StepClaim::Backoff(
            row.try_get("next_retry_at")
                .map_err(|_| "persistence operation failed".to_owned())?,
        ),
    })
}

/// Atomically claim one step. The conditional `UPDATE` is the lock;
/// everyone else observes the outcome. A stale `RUNNING` row
/// (interrupted process) is reclaimable, as is a `FAILED` row whose
/// backoff elapsed (or immediately when `force`, the explicit
/// resume). The transition is audited in the same transaction.
#[allow(clippy::too_many_arguments)]
async fn claim_step(
    pool: &AnyPool,
    tenant_id: &str,
    document_id: &str,
    step: &str,
    actor: &str,
    force: bool,
) -> Result<StepClaim, String> {
    let mut tx = pool
        .begin()
        .await
        .map_err(|_| "persistence operation failed".to_owned())?;
    match claim_step_in_tx(&mut tx, tenant_id, document_id, step, actor, force).await? {
        Some(attempt) => {
            tx.commit()
                .await
                .map_err(|_| "persistence operation failed".to_owned())?;
            Ok(StepClaim::Claimed(attempt))
        }
        None => {
            let _ = tx.rollback().await;
            unclaimed_step_outcome(pool, tenant_id, document_id, step).await
        }
    }
}

pub(crate) enum StatementClaim {
    /// This caller owns the step for `attempt`; lines go to this
    /// account (`None` when none was ever recorded or supplied).
    Claimed(i32, Option<String>),
    Done,
    Running,
    Backoff(Option<String>),
    /// The supplied account conflicts with the recorded account or
    /// with the account of already persisted lines. Nothing changed.
    AccountConflict,
}

/// Claim `STATEMENT_LINES` and, in the SAME transaction, initialize
/// the statement account when a resume supplied one (#118 review):
/// initialization happens only if the step is actually claimed (still
/// to do), only once (`financial_account_id IS NULL`), and never when
/// statement lines already exist — their account is authoritative,
/// even for a legacy document with no ingestion history. A manual
/// resume and the automatic scan racing the same statement therefore
/// produce exactly one claim and one coherent account: the loser
/// rolls back, account included.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn claim_statement_step(
    pool: &AnyPool,
    tenant_id: &str,
    document_id: &str,
    actor: &str,
    force: bool,
    requested_account: Option<&str>,
) -> Result<StatementClaim, String> {
    let mut tx = pool
        .begin()
        .await
        .map_err(|_| "persistence operation failed".to_owned())?;
    // Write lock FIRST (#118 review): the conditional claim UPDATE is
    // the first statement of the transaction, before reading the
    // statement lines. On SQLite a deferred transaction that reads
    // first holds a snapshot whose upgrade to a write fails with a
    // lock error when a concurrent resume commits in between
    // (SQLITE_BUSY_SNAPSHOT, busy handler not invoked); claiming
    // first takes the reserved lock up front, so the loser waits
    // (busy timeout) and then observes the winner's RUNNING row.
    // On PostgreSQL the UPDATE row-locks the step the same way.
    // Claim, line check and account initialization stay atomic:
    // every refusal below rolls the claim back.
    let claimed_attempt = claim_step_in_tx(
        &mut tx,
        tenant_id,
        document_id,
        STEP_STATEMENT_LINES,
        actor,
        force,
    )
    .await?;
    let line_accounts: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT financial_account_id FROM statement_lines \
         WHERE tenant_id = $1 AND document_id = $2",
    )
    .bind(tenant_id)
    .bind(document_id)
    .fetch_all(&mut *tx)
    .await
    .map_err(|_| "persistence operation failed".to_owned())?;
    if !line_accounts.is_empty() {
        let _ = tx.rollback().await;
        return Ok(match requested_account {
            Some(requested) if !(line_accounts.len() == 1 && line_accounts[0] == requested) => {
                StatementClaim::AccountConflict
            }
            _ => StatementClaim::Done,
        });
    }
    let Some(attempt) = claimed_attempt else {
        let _ = tx.rollback().await;
        return Ok(
            match unclaimed_step_outcome(pool, tenant_id, document_id, STEP_STATEMENT_LINES).await?
            {
                StepClaim::Claimed(_) => {
                    return Err("persistence operation failed".to_owned());
                }
                StepClaim::Done => StatementClaim::Done,
                StepClaim::Running => StatementClaim::Running,
                StepClaim::Backoff(next_retry_at) => StatementClaim::Backoff(next_retry_at),
            },
        );
    };
    let current: Option<Option<String>> = sqlx::query_scalar(
        "SELECT financial_account_id FROM source_documents \
         WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(document_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|_| "persistence operation failed".to_owned())?;
    let account = match (current.flatten(), requested_account) {
        (Some(existing), Some(requested)) if existing != requested => {
            let _ = tx.rollback().await;
            return Ok(StatementClaim::AccountConflict);
        }
        (Some(existing), _) => Some(existing),
        (None, Some(requested)) => {
            let updated = sqlx::query(
                "UPDATE source_documents SET financial_account_id = $1 \
                 WHERE tenant_id = $2 AND id = $3 AND financial_account_id IS NULL \
                   AND NOT EXISTS (SELECT 1 FROM statement_lines \
                                   WHERE tenant_id = $2 AND document_id = $3)",
            )
            .bind(requested)
            .bind(tenant_id)
            .bind(document_id)
            .execute(&mut *tx)
            .await
            .map_err(|_| "persistence operation failed".to_owned())?;
            if updated.rows_affected() != 1 {
                let _ = tx.rollback().await;
                return Ok(StatementClaim::AccountConflict);
            }
            Some(requested.to_owned())
        }
        (None, None) => None,
    };
    tx.commit()
        .await
        .map_err(|_| "persistence operation failed".to_owned())?;
    Ok(StatementClaim::Claimed(attempt, account))
}

/// Persist a terminal step transition (`SUCCEEDED` / `SKIPPED`) plus
/// its audit trace, once: a row already in that state is left alone
/// (no duplicate audit). When `attempt` is given, only the claim owner
/// may finish the step, so a reclaimed stale claim cannot overwrite
/// the newer attempt's state.
#[allow(clippy::too_many_arguments)]
async fn finish_step(
    pool: &AnyPool,
    tenant_id: &str,
    document_id: &str,
    step: &str,
    status: &str,
    attempt: Option<i32>,
    actor: &str,
) -> Result<(), String> {
    let now = now_iso();
    let mut tx = pool
        .begin()
        .await
        .map_err(|_| "persistence operation failed".to_owned())?;
    let updated = sqlx::query(
        "UPDATE ingestion_steps \
         SET status = $1, error_message = NULL, next_retry_at = NULL, \
             finished_at = $2, updated_at = $2 \
         WHERE tenant_id = $3 AND document_id = $4 AND step = $5 \
           AND status <> $1 AND (CAST($6 AS INTEGER) IS NULL OR attempt = CAST($6 AS INTEGER))",
    )
    .bind(status)
    .bind(&now)
    .bind(tenant_id)
    .bind(document_id)
    .bind(step)
    .bind(attempt)
    .execute(&mut *tx)
    .await
    .map_err(|_| "persistence operation failed".to_owned())?;
    if updated.rows_affected() == 1 {
        let current_attempt: i32 = sqlx::query_scalar(
            "SELECT attempt FROM ingestion_steps \
             WHERE tenant_id = $1 AND document_id = $2 AND step = $3",
        )
        .bind(tenant_id)
        .bind(document_id)
        .bind(step)
        .fetch_one(&mut *tx)
        .await
        .map_err(|_| "persistence operation failed".to_owned())?;
        audit_step_transition(
            &mut tx,
            tenant_id,
            document_id,
            actor,
            step,
            status,
            current_attempt,
            None,
            None,
        )
        .await
        .map_err(|_| "persistence operation failed".to_owned())?;
    }
    tx.commit()
        .await
        .map_err(|_| "persistence operation failed".to_owned())
}

/// Persist a step failure: `FAILED` with the error and the next retry
/// instant (backoff), the document `error_message` (visible `ERROR`
/// status), and the audit trace, in one transaction.
#[allow(clippy::too_many_arguments)]
async fn fail_step(
    pool: &AnyPool,
    tenant_id: &str,
    document_id: &str,
    step: &str,
    attempt: i32,
    message: &str,
    actor: &str,
) -> Result<String, String> {
    let now = now_iso();
    let next_retry_at =
        iso_offset_seconds(i64::try_from(backoff_seconds(attempt)).unwrap_or(3_600));
    let mut tx = pool
        .begin()
        .await
        .map_err(|_| "persistence operation failed".to_owned())?;
    let updated = sqlx::query(
        "UPDATE ingestion_steps \
         SET status = 'FAILED', error_message = $1, next_retry_at = $2, \
             finished_at = $3, updated_at = $3 \
         WHERE tenant_id = $4 AND document_id = $5 AND step = $6 AND attempt = $7",
    )
    .bind(message)
    .bind(&next_retry_at)
    .bind(&now)
    .bind(tenant_id)
    .bind(document_id)
    .bind(step)
    .bind(attempt)
    .execute(&mut *tx)
    .await
    .map_err(|_| "persistence operation failed".to_owned())?;
    if updated.rows_affected() == 1 {
        sqlx::query(
            "UPDATE source_documents SET error_message = $1 \
             WHERE tenant_id = $2 AND id = $3",
        )
        .bind(message)
        .bind(tenant_id)
        .bind(document_id)
        .execute(&mut *tx)
        .await
        .map_err(|_| "persistence operation failed".to_owned())?;
        audit_step_transition(
            &mut tx,
            tenant_id,
            document_id,
            actor,
            step,
            "FAILED",
            attempt,
            Some(message),
            Some(&next_retry_at),
        )
        .await
        .map_err(|_| "persistence operation failed".to_owned())?;
    }
    tx.commit()
        .await
        .map_err(|_| "persistence operation failed".to_owned())?;
    Ok(next_retry_at)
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
    extraction_state: ExtractionState,
    imputation_suggestion: Option<Value>,
    entry_proposal: Option<Value>,
    confidence_bp: Option<i32>,
    entry_id: Option<String>,
    entry_status: Option<String>,
    hitl_task_id: Option<String>,
    blocked_case_id: Option<String>,
    blocked_status: Option<String>,
    statement_lines_count: i64,
    ingestion_steps: Vec<IngestionStepView>,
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
    } else if matches!(view.blocked_status.as_deref(), Some("BLOCKED")) {
        "BLOCKED"
    } else if matches!(view.blocked_status.as_deref(), Some("REJECTED")) {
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
        && view.blocked_case_id.is_none()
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

/// Identité fournisseur lue sur la pièce (v2 normalisé ou v1) :
/// nom, identifiants fiscaux, attestation et dispense. Aucune
/// valeur fabriquée : absent/illisible reste absent/illisible.
struct SupplierEvidence {
    name: Option<String>,
    tax_ids: Vec<String>,
    attestation: AttestationFact,
    attestation_reference: Option<String>,
    attestation_expiry: Option<String>,
    attestation_confidence_bp: Option<u16>,
    exemption_valid: bool,
    exemption_reference: Option<String>,
    /// Résidence portée par la pièce quand elle l'expose (#197) ;
    /// l'extraction v2 ne la porte pas : `None`.
    is_resident: Option<bool>,
}

fn attestation_fact(status: Option<&str>) -> AttestationFact {
    match status {
        Some("PRESENT_VALID_DATE") => AttestationFact::PresentValidDate,
        Some("PRESENT_EXPIRED") => AttestationFact::PresentExpired,
        Some("PRESENT_DATE_UNREADABLE") => AttestationFact::PresentDateUnreadable,
        Some("ABSENT") => AttestationFact::Absent,
        _ => AttestationFact::NotApplicable,
    }
}

fn supplier_evidence(payload: &Value) -> SupplierEvidence {
    let issue_date = payload_issue_date(payload);
    if is_v2_payload(payload) {
        let extraction = &payload["normalized"]["extraction"];
        let supplier = &extraction["parties"]["supplier"];
        let tax_ids = supplier["tax_identifiers"]
            .as_array()
            .map(|identifiers| {
                identifiers
                    .iter()
                    .filter_map(|identifier| {
                        identifier["value"]
                            .as_str()
                            .map(str::trim)
                            .filter(|value| !value.is_empty())
                            .map(str::to_owned)
                    })
                    .collect()
            })
            .unwrap_or_default();
        let attestation = &extraction["tax_evidence"]["attestation"];
        // Dispense valable : présente et non expirée à la date du
        // document. Présente illisible/expirée : pas de dispense.
        let exemption = extraction["tax_evidence"]["exemptions"]
            .as_array()
            .and_then(|exemptions| {
                exemptions.iter().find(|exemption| {
                    exemption["status"] == "PRESENT"
                        && exemption["expiry_date"]
                            .as_str()
                            .map_or(true, |expiry| expiry >= issue_date)
                })
            });
        SupplierEvidence {
            name: supplier["legal_name"].as_str().map(str::to_owned),
            tax_ids,
            attestation: attestation_fact(attestation["status"].as_str()),
            attestation_reference: attestation["reference"].as_str().map(str::to_owned),
            attestation_expiry: attestation["expiry_date"].as_str().map(str::to_owned),
            attestation_confidence_bp: attestation["confidence_bp"]
                .as_u64()
                .and_then(|value| u16::try_from(value).ok()),
            exemption_valid: exemption.is_some(),
            exemption_reference: exemption
                .and_then(|exemption| exemption["reference"].as_str())
                .map(str::to_owned),
            is_resident: supplier["is_resident"].as_bool(),
        }
    } else {
        let attestation = &payload["tg_tax_attestation"];
        SupplierEvidence {
            name: payload["supplier"]["name"].as_str().map(str::to_owned),
            tax_ids: payload["supplier"]["tax_id"]
                .as_str()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(|value| vec![value.to_owned()])
                .unwrap_or_default(),
            attestation: attestation_fact(attestation["status"].as_str()),
            attestation_reference: attestation["reference"].as_str().map(str::to_owned),
            attestation_expiry: attestation["expiry_date"].as_str().map(str::to_owned),
            attestation_confidence_bp: attestation["confidence_bp"]
                .as_u64()
                .and_then(|value| u16::try_from(value).ok()),
            exemption_valid: false,
            exemption_reference: None,
            is_resident: payload["supplier"]["is_resident"].as_bool(),
        }
    }
}

/// Faits de retenue TG (#192) pour une proposition : tiers cabinet
/// résolu de façon unique (NIF exact d'abord, sinon nom exact
/// normalisé), jamais par ordre de lignes ; ambiguïté explicite.
/// Hors TG : `None`, aucun changement CI/SN. Le marquage
/// assujetti/résidence vient du cabinet, jamais de l'IA ; le NIF
/// peut venir du tiers ou de la pièce.
async fn resolve_withholding_facts<'e, E>(
    executor: E,
    tenant_id: &str,
    payload: &Value,
    country: CoreCountryCode,
) -> Result<Option<WithholdingFacts>, ApiError>
where
    E: sqlx::Executor<'e, Database = sqlx::Any>,
{
    if country != CoreCountryCode::Tg {
        return Ok(None);
    }
    let evidence = supplier_evidence(payload);
    // #197 : même résolution que la fiche tiers (NIF exact, puis
    // nom normalisé casse/accents/espaces), ambiguïté explicite.
    // Tous rôles : un NIF exact porté par une fiche client désigne
    // la même personne morale (réutilisée sans changer son rôle) ;
    // le nom seul ne rapproche que les fiches fournisseur.
    let candidates = crate::fiscal_identity::load_third_parties(executor, tenant_id, None).await?;
    let resolution = crate::fiscal_identity::resolve_third_party(
        &candidates,
        evidence.name.as_deref(),
        &evidence.tax_ids,
    );
    let (third_party, ambiguous) = match &resolution {
        crate::fiscal_identity::ThirdPartyResolution::Unique(index) => {
            (Some(&candidates[*index]), false)
        }
        crate::fiscal_identity::ThirdPartyResolution::Ambiguous(_) => (None, true),
        crate::fiscal_identity::ThirdPartyResolution::None => (None, false),
    };
    let cabinet_tax_id = third_party
        .and_then(|file| file.tax_id.clone())
        .filter(|value| !value.trim().is_empty());
    Ok(Some(WithholdingFacts {
        third_party_id: third_party.map(|file| file.id.clone()),
        supplier_name: evidence.name.clone(),
        subject: third_party.and_then(|file| file.withholding_subject),
        is_resident: third_party.and_then(|file| file.is_resident),
        attestation: evidence.attestation,
        attestation_reference: evidence.attestation_reference,
        attestation_expiry: evidence.attestation_expiry,
        attestation_confidence_bp: evidence.attestation_confidence_bp,
        has_nif: cabinet_tax_id.is_some() || !evidence.tax_ids.is_empty(),
        exemption_valid: evidence.exemption_valid,
        exemption_reference: evidence.exemption_reference,
        match_ambiguous: ambiguous,
    }))
}

/// Proposition d'écriture équilibrée (#91) ou motifs de refus, calculée
/// depuis l'extraction persistée et la suggestion de comptes du modèle.
/// Les montants viennent de l'extraction, jamais du modèle.
///
/// Nouveau traitement (#110) : pays du tenant, pack explicitement
/// affecté et date du document, datation stricte. Date absente ou
/// invalide : refus explicite demandant la correction de la date,
/// aucun repli non daté sur le pack courant. Date valide hors
/// période d'effet : refus explicite, pas de réinterprétation avec
/// un autre pack. La provenance n'est renvoyée que si le pack a été
/// résolu à la date du document.
#[cfg(test)]
pub(crate) fn build_entry_proposal(
    payload: &Value,
    suggestion: &Value,
    country: CoreCountryCode,
) -> Option<(ProposalOutcome, Option<PackProvenance>)> {
    build_entry_proposal_with_resolver(
        payload,
        suggestion,
        country,
        CountryPackResolver::embedded().ok()?,
        None,
    )
}

pub(crate) fn build_entry_proposal_with_resolver(
    payload: &Value,
    suggestion: &Value,
    country: CoreCountryCode,
    resolver: &CountryPackResolver,
    withholding_facts: Option<&WithholdingFacts>,
) -> Option<(ProposalOutcome, Option<PackProvenance>)> {
    let issue_date = payload_issue_date(payload);
    let resolved = match resolver.resolve_explicit(country, issue_date) {
        Ok(pack) => pack,
        Err(CountryPackError::InvalidDate(_)) => {
            return Some((refused_invalid_issue_date(issue_date), None));
        }
        Err(error @ CountryPackError::PackNotEffectiveOnDate { .. }) => {
            return Some((
                ProposalOutcome::Refused(vec![ProposalRefusal::new(
                    ProposalRefusalCode::PackNotEffectiveOnDate,
                    format!(
                        "Date d'émission hors période d'effet du pack pays ({error}) : \
                         aucune proposition, corriger la date ou attendre le pack applicable."
                    ),
                )]),
                None,
            ));
        }
        Err(_) => return None,
    };
    let provenance = resolved.provenance();
    let outcome = build_proposal_with_tax_book(
        payload,
        suggestion,
        country,
        resolved.tax_rule_book(),
        resolved.vat_mapping_book(),
        withholding_facts,
    )?;
    Some((outcome, Some(provenance)))
}

/// Proposition pour un dossier déjà extrait (reprise, rejeu
/// BLOCKED) : cohérente avec l'extraction d'origine, jamais
/// recalculée avec le pack courant quand un triplet est enregistré
/// — un dossier tamponné tg-2026-v1 avant la bascule v2 se relit,
/// se reprend et se rejoue avec tg-2026-v1 (relecture), sans
/// réécriture de sa provenance. Triplet divergent : refus dur
/// explicite, jamais reporté sur le pack courant. Sans triplet :
/// règles historiques figées, provenance absente conservée.
fn build_entry_proposal_for_origin(
    payload: &Value,
    suggestion: &Value,
    country: CoreCountryCode,
    resolver: &CountryPackResolver,
    origin: Option<&PackProvenance>,
    withholding_facts: Option<&WithholdingFacts>,
) -> Option<(ProposalOutcome, Option<PackProvenance>)> {
    let outcome = build_entry_proposal_for_display_with_resolver(
        payload,
        suggestion,
        country,
        origin,
        resolver,
        withholding_facts,
    )?;
    Some((outcome, origin.cloned()))
}

/// Refus explicite de datation (#110) : date absente ou invalide,
/// jamais de repli non daté.
fn refused_invalid_issue_date(issue_date: &str) -> ProposalOutcome {
    let message = if issue_date.trim().is_empty() {
        "Date d'émission absente : corriger la date du document, \
         aucune proposition sans date valide."
            .to_owned()
    } else {
        format!(
            "Date d'émission invalide ({issue_date}) : corriger la date du document \
             au format YYYY-MM-DD, aucune proposition sans date valide."
        )
    };
    ProposalOutcome::Refused(vec![ProposalRefusal::new(
        ProposalRefusalCode::IssueDateInvalid,
        message,
    )])
}

/// Proposition recalculée pour l'affichage (vue document, détail
/// HITL), selon la provenance enregistrée (#110) :
/// - provenance présente : le pack d'origine est retrouvé par
///   `resolve_provenance` (`pack_id` + `pack_version` +
///   `content_hash` vérifiés). Pack manquant ou version/empreinte
///   divergente : écart signalé en refus explicite, sans recalcul
///   avec le pack courant ni avec les règles figées. Provenance
///   exacte : contrôle de date conservé, sans repli non daté
///   (date absente/invalide ou hors période = refus explicite) ;
/// - provenance absente (ligne antérieure à la #120) : résultat
///   d'avant la #120, calculé avec les règles historiques FIGÉES
///   (`TaxRuleBook::historical_for_country`, specs/historical/),
///   jamais le pack courant ni son contrôle de période — un
///   document daté d'avant l'effet du pack (ex. 31/12/2025) reste
///   affiché, et une évolution ultérieure des règles du pack ne
///   réinterprète pas l'historique.
fn build_entry_proposal_for_display_opt(
    payload: &Value,
    suggestion: &Value,
    country: CoreCountryCode,
    provenance: Option<&PackProvenance>,
    injected: Option<&CountryPackResolver>,
) -> Option<ProposalOutcome> {
    let resolver = match injected {
        Some(resolver) => resolver,
        None => CountryPackResolver::embedded().ok()?,
    };
    // Affichage recalculé sans accès base : les faits cabinet du
    // tiers ne sont pas relus ici, la retenue persistée fait foi
    // via tax_context + lignes de l'écriture (détail HITL).
    build_entry_proposal_for_display_with_resolver(
        payload, suggestion, country, provenance, resolver, None,
    )
}

/// Même calcul, résolveur injecté : permet au test discriminant de
/// prouver qu'un pack courant aux règles différentes ne change pas
/// le résultat d'une ancienne ligne sans provenance.
fn build_entry_proposal_for_display_with_resolver(
    payload: &Value,
    suggestion: &Value,
    country: CoreCountryCode,
    provenance: Option<&PackProvenance>,
    resolver: &CountryPackResolver,
    withholding_facts: Option<&WithholdingFacts>,
) -> Option<ProposalOutcome> {
    match provenance {
        Some(provenance) => {
            let resolved = match resolver.resolve_provenance(country, provenance) {
                Ok(pack) => pack,
                Err(error) => {
                    return Some(ProposalOutcome::Refused(vec![ProposalRefusal::new(
                        ProposalRefusalCode::PackProvenanceMismatch,
                        format!(
                            "Provenance du pack pays divergente ({error}) : \
                             proposition non recalculée, ni avec le pack courant \
                             ni avec les règles historiques."
                        ),
                    )]));
                }
            };
            let issue_date = payload_issue_date(payload);
            // Date contrôlée sur le pack exact du triplet, pas sur
            // une autre version du même identifiant ni sur le
            // pack courant (#141, revue).
            match resolver.resolve_provenance_on_date(country, provenance, issue_date) {
                Ok(_) => {}
                Err(CountryPackError::InvalidDate(_)) => {
                    return Some(refused_invalid_issue_date(issue_date));
                }
                Err(error @ CountryPackError::PackNotEffectiveOnDate { .. }) => {
                    return Some(ProposalOutcome::Refused(vec![ProposalRefusal::new(
                        ProposalRefusalCode::PackNotEffectiveOnDate,
                        format!(
                            "Date d'émission hors période d'effet du pack pays \
                             enregistré ({error}) : proposition non recalculée."
                        ),
                    )]));
                }
                Err(_) => return None,
            }
            build_proposal_with_tax_book(
                payload,
                suggestion,
                country,
                resolved.tax_rule_book(),
                resolved.vat_mapping_book(),
                withholding_facts,
            )
        }
        None => {
            // Règles figées d'avant la #120 uniquement : le résolveur
            // (pack courant) n'est pas consulté pour ces lignes.
            let tax_book = TaxRuleBook::historical_for_country(country).ok()?;
            // Aucun livre de mappings pour l'historique figé : le
            // résultat d'avant la ventilation par nature est gardé.
            build_proposal_with_tax_book(payload, suggestion, country, &tax_book, None, None)
        }
    }
}

/// Provenance enregistrée reconstruite depuis ses trois colonnes /
/// champs. Seul le triplet entièrement absent désigne le dossier
/// historique sans provenance (règles figées). Tout triplet
/// partiel — identifiant absent mais version ou empreinte
/// présente, comme identifiant présent sans version/empreinte —
/// est conservé tel quel (champs absents vides) : il échouera
/// `resolve_provenance` en refus explicite, sans calcul sur les
/// règles figées ni création d'écriture, en reprise comme en
/// rejeu, et jamais complété avec le pack courant.
pub(crate) fn recorded_provenance(
    pack_id: Option<&str>,
    pack_version: Option<&str>,
    content_hash: Option<&str>,
) -> Option<PackProvenance> {
    if pack_id.is_none() && pack_version.is_none() && content_hash.is_none() {
        return None;
    }
    Some(PackProvenance {
        pack_id: pack_id.unwrap_or_default().to_owned(),
        pack_version: pack_version.unwrap_or_default().to_owned(),
        content_hash: content_hash.unwrap_or_default().to_owned(),
    })
}

/// Collection indispensable v2 absente/illisible, représentée
/// vide au normalisé (`lines`, `statement.lines`,
/// `quality.field_confidence`) : refus dur de proposition, tri
/// BLOCKED avec chemin et motif — jamais assimilée à lue, et
/// l'imputation n'a pas à échouer avant l'évaluation (lignes
/// vides = aucune suggestion possible).
pub(crate) fn v2_indispensable_collection_block(payload: &Value) -> bool {
    is_v2_payload(payload)
        && payload["normalized"]["validation"]["flags"]
            .as_array()
            .is_some_and(|flags| {
                flags.iter().any(|flag| {
                    matches!(
                        flag["code"].as_str(),
                        Some("MISSING_VALUE" | "UNREADABLE_VALUE")
                    ) && matches!(
                        flag["field_path"].as_str(),
                        Some("lines" | "statement.lines" | "quality.field_confidence")
                    )
                })
            })
}

/// Champ facultatif v2 absent/illisible qui ne bloque jamais la
/// proposition à lui seul (#182) : le flag reste tracé au
/// normalisé, seul le refus générique QUALITY_FLAGS_PRESENT est
/// levé. `totals.penalties_xof` : pas de pénalités imprimées =
/// rien à comptabiliser, jamais un montant manquant.
/// `lines[i].vat_amount` : le moteur recalcule la TVA depuis le
/// taux imprimé et la compare au total TVA imprimé ; le montant
/// de ligne n'est indispensable que si ni le taux de la ligne ni
/// le total TVA du document ne sont lisibles. Dans les autres
/// cas les gardes du moteur restent souveraines (totaux absents
/// ou incohérents refusent toujours, ligne par ligne).
fn v2_optional_field_missing_not_blocking(extraction: &Value, path: &str) -> bool {
    if path == "totals.penalties_xof" {
        return true;
    }
    let Some(index) = path
        .strip_prefix("lines[")
        .and_then(|rest| rest.strip_suffix("].vat_amount"))
        .and_then(|index| index.parse::<usize>().ok())
    else {
        return false;
    };
    let Some(line) = extraction["lines"]
        .as_array()
        .and_then(|lines| lines.get(index))
    else {
        return false;
    };
    line["vat_rate_printed_bp"].as_u64().is_some()
        || extraction["totals"]["total_vat"].as_i64().is_some()
}

fn build_proposal_with_tax_book(
    payload: &Value,
    suggestion: &Value,
    country: CoreCountryCode,
    tax_book: &TaxRuleBook,
    vat_mappings: Option<&VatAccountMappingBook>,
    withholding_facts: Option<&WithholdingFacts>,
) -> Option<ProposalOutcome> {
    let catalog = proposal_catalog()?;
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
    let input = if is_v2_payload(payload) {
        // Consommateur v2 (#113) : le normalisé versionné, lu comme
        // v2. null et flags conservés, taux imprimé déjà en bp,
        // aucune valeur fabriquée ni corrigée (5 XOF = contrôle).
        let extraction = &payload["normalized"]["extraction"];
        let mut quality_flags: Vec<String> = extraction["quality"]["flags"]
            .as_array()
            .map(|flags| {
                flags
                    .iter()
                    .filter_map(|flag| flag.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        if let Some(flags) = payload["normalized"]["validation"]["flags"].as_array() {
            // quality.flags marquée absente/illisible est vidée au
            // normalisé (#150) : un warning brut bloquant ne doit
            // pas perdre son refus dur. validate_quality le porte
            // en MODEL_QUALITY_FLAG (detail = code du modèle) ;
            // on le réinjecte sans doublon quand il a été vidé.
            for flag in flags {
                if flag["code"] == "MODEL_QUALITY_FLAG" {
                    if let Some(detail) = flag["detail"].as_str() {
                        if !quality_flags.iter().any(|existing| existing == detail) {
                            quality_flags.push(detail.to_owned());
                        }
                    }
                }
            }
            // Seuls les flags touchant montants/date/devise bloquent
            // la proposition ; un champ optionnel absent (null+flag)
            // reste tracé au normalisé sans refuser l'écriture.
            quality_flags.extend(flags.iter().filter_map(|flag| {
                let code = flag["code"].as_str()?;
                let path = flag["field_path"].as_str().unwrap_or_default();
                let blocking = matches!(
                    code,
                    "NON_XOF_CURRENCY"
                        | "UNREADABLE_CURRENCY"
                        | "TOTALS_INCONSISTENT"
                        | "LINE_TOTALS_INCONSISTENT"
                        | "LINES_SUM_INCONSISTENT"
                        | "QUANTITY_UNIT_PRICE_INCONSISTENT"
                        | "INVALID_DATE"
                        | "FUTURE_ISSUE_DATE"
                        | "PACK_NOT_EFFECTIVE_ON_DOCUMENT_DATE"
                        | "SUBTYPE_DOCUMENT_TYPE_MISMATCH"
                ) || (matches!(code, "MISSING_VALUE" | "UNREADABLE_VALUE")
                    // AIRSI absent = pas de retenue, jamais bloquant ;
                    // présent illisible = refus motivé du moteur
                    // (AIRSI_NOT_VALIDATED), pas un flag générique.
                    && !path.ends_with(".airsi_rate_printed_bp")
                    // Champs facultatifs (#182) : pénalités absentes
                    // et montant TVA de ligne recalculable depuis
                    // taux/total ne bloquent pas ; flags conservés.
                    && !v2_optional_field_missing_not_blocking(extraction, path)
                    && (path.starts_with("totals.")
                        || path.starts_with("lines")
                        || path == "document.issue_date"
                        || path == "parties.supplier.legal_name"
                        // Collections indispensables illisibles ou
                        // absentes, représentées vides au normalisé :
                        // jamais assimilées à lues, dossier BLOCKED.
                        || matches!(
                            path,
                            "statement.lines" | "quality.field_confidence"
                        )));
                // Chemin conservé dans le motif pour ces
                // collections : le dossier BLOCKED doit dire
                // quelle collection est illisible/absente.
                blocking.then(|| {
                    if matches!(
                        path,
                        "lines" | "statement.lines" | "quality.field_confidence"
                    ) {
                        format!("{code}:{path}")
                    } else {
                        code.to_owned()
                    }
                })
            }));
        }
        PurchaseProposalInput {
            country,
            issue_date: extraction["document"]["issue_date"]
                .as_str()
                .map(str::to_owned),
            currency_is_xof: extraction["currency"] == "XOF",
            quality_flags,
            supplier_name: extraction["parties"]["supplier"]["legal_name"]
                .as_str()
                .map(str::to_owned),
            lines: extraction["lines"]
                .as_array()
                .map(|lines| {
                    lines
                        .iter()
                        .enumerate()
                        .map(|(index, line)| ExtractedPurchaseLine {
                            line_ref: line["line_ref"].as_str().unwrap_or_default().to_owned(),
                            description: line["description"]
                                .as_str()
                                .unwrap_or_default()
                                .to_owned(),
                            amount_ht: line["amount_ht"].as_i64(),
                            vat_rate_printed_bp: line["vat_rate_printed_bp"]
                                .as_u64()
                                .and_then(|value| u32::try_from(value).ok()),
                            vat_amount: line["vat_amount"].as_i64(),
                            airsi_rate_printed_bp: line["airsi_rate_printed_bp"]
                                .as_u64()
                                .and_then(|value| u32::try_from(value).ok()),
                            airsi_rate_unsupported: !line["airsi_rate_printed_bp"].is_null()
                                && line["airsi_rate_printed_bp"].as_u64().is_none(),
                            airsi_rate_unreadable: extraction["quality"]["field_confidence"]
                                .as_array()
                                .is_some_and(|fields| {
                                    fields.iter().any(|field| {
                                        field["field_path"]
                                            == format!("lines[{index}].airsi_rate_printed_bp")
                                            && field["status"] == "UNREADABLE"
                                    })
                                }),
                            amount_ttc: line["amount_ttc"].as_i64(),
                        })
                        .collect()
                })
                .unwrap_or_default(),
            total_ht: extraction["totals"]["total_ht"].as_i64(),
            total_vat: extraction["totals"]["total_vat"].as_i64(),
            total_ttc: extraction["totals"]["total_ttc"].as_i64(),
            suggestions,
            withholding_facts: withholding_facts.cloned(),
        }
    } else {
        PurchaseProposalInput {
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
            lines: payload["lines"]
                .as_array()
                .map(|lines| {
                    lines
                        .iter()
                        .map(|line| ExtractedPurchaseLine {
                            line_ref: line["line_ref"].as_str().unwrap_or_default().to_owned(),
                            description: line["description"]
                                .as_str()
                                .unwrap_or_default()
                                .to_owned(),
                            amount_ht: line["amount_ht"].as_i64(),
                            vat_rate_printed_bp: printed_rate_bp(&line["vat_rate_printed_pct"]),
                            vat_amount: line["vat_amount"].as_i64(),
                            airsi_rate_printed_bp: printed_rate_bp(&line["airsi_rate_printed_pct"]),
                            // v1 sans statut par champ : null = absent ;
                            // numérique présent non convertible en bp
                            // entier = non pris en charge, pas absent.
                            airsi_rate_unsupported: line["airsi_rate_printed_pct"].is_number()
                                && printed_rate_bp(&line["airsi_rate_printed_pct"]).is_none(),
                            airsi_rate_unreadable: false,
                            amount_ttc: line["amount_ttc"].as_i64(),
                        })
                        .collect()
                })
                .unwrap_or_default(),
            total_ht: payload["totals"]["total_ht"].as_i64(),
            total_vat: payload["totals"]["total_vat"].as_i64(),
            total_ttc: payload["totals"]["total_ttc"].as_i64(),
            suggestions,
            withholding_facts: withholding_facts.cloned(),
        }
    };
    Some(propose_purchase_entry_with_vat_mappings(
        &input,
        catalog,
        tax_book,
        vat_mappings,
    ))
}

/// Vue JSON de la proposition (#91), montants XOF en chaînes
/// (convention DTO), recalculée selon la provenance enregistrée :
/// pack nommé daté si connu, résultat historique d'avant la #120 si
/// la provenance est absente — jamais le pack courant pour une
/// ancienne ligne (#110).
/// Refus explicite de relecture (#138) : v2 invalide/provenance
/// divergente, aucune proposition recalculée ni règle historique.
pub(crate) fn refused_proposal_json(error: &str) -> Value {
    json!({
        "status": "REFUSED",
        "lines": [],
        "refusals": [{
            "code": "PACK_PROVENANCE_MISMATCH",
            "message": error,
            "line_ref": null,
        }],
    })
}

#[cfg(test)]
pub(crate) fn entry_proposal_json_for_pack(
    payload: &Value,
    suggestion: &Value,
    country: CoreCountryCode,
    provenance: Option<&PackProvenance>,
) -> Option<Value> {
    entry_proposal_json_for_pack_resolver(payload, suggestion, country, provenance, None)
}

pub(crate) fn entry_proposal_json_for_pack_resolver(
    payload: &Value,
    suggestion: &Value,
    country: CoreCountryCode,
    provenance: Option<&PackProvenance>,
    resolver: Option<&CountryPackResolver>,
) -> Option<Value> {
    entry_proposal_json(build_entry_proposal_for_display_opt(
        payload, suggestion, country, provenance, resolver,
    )?)
}

/// Même vue JSON, résolveur injecté (test discriminant #110).
#[cfg(test)]
fn entry_proposal_json_for_pack_with_resolver(
    payload: &Value,
    suggestion: &Value,
    country: CoreCountryCode,
    provenance: Option<&PackProvenance>,
    resolver: &CountryPackResolver,
) -> Option<Value> {
    entry_proposal_json(build_entry_proposal_for_display_with_resolver(
        payload, suggestion, country, provenance, resolver, None,
    )?)
}

fn entry_proposal_json(outcome: ProposalOutcome) -> Option<Value> {
    Some(match outcome {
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
            "total_airsi_xof": proposal.total_airsi_xof.to_string(),
            "total_withholding_xof": proposal.total_withholding_xof.to_string(),
            "withholding": proposal.withholding.as_ref().map(|decision| json!({
                "nature": decision.nature,
                "rule_id": decision.rule_id,
                "rate_bp": decision.rate_bp,
                "base_xof": decision.base_xof.to_string(),
                "amount_xof": decision.amount_xof.to_string(),
                "account_code": decision.account_code,
                "account_label": decision.account_label,
                "third_party_id": decision.third_party_id,
                "supplier_name": decision.supplier_name,
                "annexe_nominative_required": decision.annexe_nominative_required,
                "deadline": decision.deadline,
                "motive": serde_json::to_value(&decision.motive).unwrap_or(Value::Null),
            })),
            "withholding_motive": proposal.withholding_motive.as_ref()
                .map(|motive| serde_json::to_value(motive).unwrap_or(Value::Null)),
            "hitl_warnings": proposal.hitl_warnings.iter().map(|warning| &warning.detail).collect::<Vec<_>>(),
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
#[cfg(test)]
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
    send_proposal_to_hitl_with_resolver(
        pool,
        tenant_id,
        document_id,
        extraction_id,
        payload,
        suggestion,
        country,
        confidence_bp,
        now,
        None,
    )
    .await
}

fn proposal_description(payload: &Value) -> String {
    // Payload v2 (#138) : fournisseur/numéro sous l'enveloppe
    // normalisée ; v1 : champs racine historiques.
    let (supplier, number) = if is_v2_payload(payload) {
        (
            payload["normalized"]["extraction"]["parties"]["supplier"]["legal_name"]
                .as_str()
                .unwrap_or_default()
                .trim(),
            payload["normalized"]["extraction"]["document"]["number"]
                .as_str()
                .unwrap_or_default()
                .trim(),
        )
    } else {
        (
            payload["supplier"]["name"]
                .as_str()
                .unwrap_or_default()
                .trim(),
            payload["document"]["number"]
                .as_str()
                .unwrap_or_default()
                .trim(),
        )
    };
    match (supplier.is_empty(), number.is_empty()) {
        (false, false) => format!("Facture fournisseur {supplier} {number}"),
        (false, true) => format!("Facture fournisseur {supplier}"),
        (true, false) => format!("Facture fournisseur {number}"),
        (true, true) => "Facture fournisseur".to_owned(),
    }
}

pub(crate) fn refusals_json(refusals: &[ProposalRefusal]) -> Value {
    json!(refusals
        .iter()
        .map(|refusal| json!({
            "code": serde_name(&refusal.code),
            "message": refusal.message,
            "line_ref": refusal.line_ref,
        }))
        .collect::<Vec<_>>())
}

/// Dossier BLOCKED existant pour une extraction, quel que soit son
/// statut : la reprise ne le recrée ni ne le rouvre.
pub(crate) async fn existing_blocked_outcome(
    pool: &AnyPool,
    tenant_id: &str,
    extraction_id: &str,
) -> Result<Option<EntryStageOutcome>, ApiError> {
    let row = sqlx::query(
        "SELECT b.id, b.status, b.linked_entry_id, b.linked_task_id, \
                e.status AS linked_entry_status \
         FROM proposal_blocked_cases b \
         LEFT JOIN journal_entries e \
           ON e.tenant_id = b.tenant_id AND e.id = b.linked_entry_id \
         WHERE b.tenant_id = $1 AND b.extraction_id = $2",
    )
    .bind(tenant_id)
    .bind(extraction_id)
    .fetch_optional(pool)
    .await?;
    row.map(|row| {
        let status: String = row.try_get("status")?;
        Ok(EntryStageOutcome {
            entry_id: row.try_get("linked_entry_id")?,
            // Statut réel de l'écriture liée (PENDING_HITL, POSTED,
            // REJECTED), jamais un PENDING_HITL figé après décision.
            entry_status: match row.try_get::<Option<String>, _>("linked_entry_status")? {
                Some(linked_status) => linked_status,
                None if status == "RESOLVED" => "PENDING_HITL".to_owned(),
                None => status,
            },
            hitl_task_id: row.try_get("linked_task_id")?,
            blocked_case_id: Some(row.try_get("id")?),
        })
    })
    .transpose()
}

/// Crée le dossier BLOCKED (#105) : statut, pièce et raisons, aucune
/// écriture ni ligne. Idempotent par extraction (unicité 0020) :
/// une création concurrente renvoie le dossier gagnant.
#[allow(clippy::too_many_arguments)]
async fn create_blocked_case(
    pool: &AnyPool,
    tenant_id: &str,
    document_id: &str,
    extraction_id: &str,
    payload: &Value,
    suggestion: &Value,
    confidence_bp: u16,
    refusals: &[ProposalRefusal],
    provenance: Option<&PackProvenance>,
    now: &str,
) -> Result<EntryStageOutcome, ApiError> {
    let case_id = Uuid::new_v4().to_string();
    let overall_confidence = suggestion["output"]["overall_confidence_bp"]
        .as_u64()
        .and_then(|value| u16::try_from(value).ok())
        .filter(|value| *value <= 10_000)
        .unwrap_or(confidence_bp);
    let refusals_value = refusals_json(refusals);
    let mut tx = pool.begin().await?;
    let inserted = async {
        sqlx::query(
            "INSERT INTO proposal_blocked_cases \
             (id, tenant_id, document_id, extraction_id, status, description, \
              entry_date, refusals_json, pack_id, pack_version, content_hash, \
              confidence_bp, created_at) \
             VALUES ($1, $2, $3, $4, 'BLOCKED', $5, $6, $7, $8, $9, $10, $11, $12)",
        )
        .bind(&case_id)
        .bind(tenant_id)
        .bind(document_id)
        .bind(extraction_id)
        .bind(proposal_description(payload))
        .bind({
            let d = payload_issue_date(payload);
            (!d.is_empty()).then_some(d)
        })
        .bind(refusals_value.to_string())
        .bind(provenance.map(|p| p.pack_id.clone()))
        .bind(provenance.map(|p| p.pack_version.clone()))
        .bind(provenance.map(|p| p.content_hash.clone()))
        .bind(i32::from(overall_confidence))
        .bind(now)
        .execute(&mut *tx)
        .await
        .map_err(|error| (is_unique_violation(&error), ApiError::from(error)))?;
        write_audit_for_tenant(
            &mut tx,
            tenant_id,
            "system:ai-proposal",
            "SEND_TO_BLOCKED",
            "HITL_TASK",
            &case_id,
            json!({
                "document_id": document_id,
                "extraction_id": extraction_id,
                "refusals": refusals_value,
                "pack_id": provenance.map(|p| p.pack_id.clone()),
                "pack_version": provenance.map(|p| p.pack_version.clone()),
                "content_hash": provenance.map(|p| p.content_hash.clone()),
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
            Ok(EntryStageOutcome {
                entry_id: None,
                entry_status: "BLOCKED".to_owned(),
                hitl_task_id: None,
                blocked_case_id: Some(case_id),
            })
        }
        Err((unique_violation, error)) => {
            let _ = tx.rollback().await;
            if unique_violation {
                if let Some(existing) =
                    existing_blocked_outcome(pool, tenant_id, extraction_id).await?
                {
                    return Ok(existing);
                }
            }
            Err(error)
        }
    }
}

/// Verrouille la ligne du dossier dans la transaction courante
/// (#105, revue Instinct : rejeu atomique et sérialisé). L'`UPDATE`
/// sans effet métier prend le verrou d'écriture de la ligne —
/// verrou de ligne PostgreSQL, réservation d'écriture SQLite (les
/// autres écrivains attendent `busy_timeout`) — et efface au passage
/// un éventuel `replay_claim` hérité de l'ancien rejeu non atomique :
/// plus aucun claim commité avant l'évaluation, donc plus de dossier
/// coincé après un arrêt. Renvoie `false` si le dossier n'existe pas
/// pour ce tenant.
async fn lock_blocked_case(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    tenant_id: &str,
    case_id: &str,
) -> Result<bool, ApiError> {
    let locked = sqlx::query(
        "UPDATE proposal_blocked_cases SET replay_claim = NULL \
         WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(case_id)
    .execute(&mut **tx)
    .await?;
    Ok(locked.rows_affected() == 1)
}

/// Rejeu explicite d'un dossier BLOCKED (#105) après correction à la
/// source : relance la vraie évaluation sur la dernière extraction et
/// la suggestion persistées du document, sans effacer le dossier
/// initial.
///
/// Atomique et sérialisé (revue Instinct) : une seule transaction
/// verrouille le dossier (`lock_blocked_case`), relit son état,
/// évalue (fonction pure), puis crée écriture + tâche, lie le
/// dossier et écrit les audits, ou met à jour les raisons et
/// l'audit de rejeu. Un arrêt avant le commit ne laisse rien de
/// visible : ni claim, ni tâche orpheline non liée, la relance sur
/// la même base est sûre. Un rejeu concurrent attend le verrou puis
/// renvoie la proposition liée par le gagnant, sans renotifier
/// (`created: false`) et avec le statut réel de l'écriture liée
/// (PENDING_HITL, POSTED après approbation, REJECTED après rejet).
/// Un rejeu infructueux sur un dossier déjà rejeté renvoie
/// `REJECTED`, jamais un retour fictif à BLOCKED ; le statut du
/// dossier n'est pas rouvert.
pub(crate) async fn replay_blocked_case(
    pool: &AnyPool,
    tenant_id: &str,
    case_id: &str,
    actor: &str,
    injected_resolver: Option<&CountryPackResolver>,
) -> Result<Option<Value>, ApiError> {
    replay_blocked_case_inner(pool, tenant_id, case_id, actor, injected_resolver, false).await
}

/// Injection d'échec pour le test d'atomicité : échoue après la
/// création écriture/tâche, avant la liaison, dans la transaction.
/// Le rollback doit tout effacer et la relance réussir.
#[cfg(test)]
pub(crate) async fn replay_blocked_case_failing_before_link(
    pool: &AnyPool,
    tenant_id: &str,
    case_id: &str,
    actor: &str,
) -> Result<Option<Value>, ApiError> {
    replay_blocked_case_inner(pool, tenant_id, case_id, actor, None, true).await
}

async fn replay_blocked_case_inner(
    pool: &AnyPool,
    tenant_id: &str,
    case_id: &str,
    actor: &str,
    injected_resolver: Option<&CountryPackResolver>,
    fail_before_link: bool,
) -> Result<Option<Value>, ApiError> {
    // Deux tentatives au plus : si l'envoi initial concurrent a créé
    // la proposition (marqueur 0014) pendant notre transaction,
    // l'insertion échoue en unicité, on rollback tout et la seconde
    // tentative lie la proposition existante au lieu d'en créer une.
    for attempt in 0..2 {
        let mut tx = pool.begin().await?;
        let result = replay_blocked_case_tx(
            &mut tx,
            tenant_id,
            case_id,
            actor,
            injected_resolver,
            fail_before_link,
        )
        .await;
        match result {
            Ok(value) => {
                tx.commit().await?;
                return Ok(value);
            }
            Err(ReplayFailure::UniqueProposal) if attempt == 0 => {
                let _ = tx.rollback().await;
            }
            Err(ReplayFailure::Api(error)) => {
                let _ = tx.rollback().await;
                return Err(error);
            }
            Err(ReplayFailure::UniqueProposal) => {
                let _ = tx.rollback().await;
                return Err(ApiError::new(
                    StatusCode::CONFLICT,
                    "blocked replay already in progress",
                ));
            }
        }
    }
    unreachable!("la boucle de rejeu retourne toujours")
}

enum ReplayFailure {
    Api(ApiError),
    UniqueProposal,
}

impl From<ApiError> for ReplayFailure {
    fn from(error: ApiError) -> Self {
        Self::Api(error)
    }
}

impl From<sqlx::Error> for ReplayFailure {
    fn from(error: sqlx::Error) -> Self {
        Self::Api(error.into())
    }
}

#[allow(clippy::too_many_arguments)]
async fn replay_blocked_case_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    tenant_id: &str,
    case_id: &str,
    actor: &str,
    injected_resolver: Option<&CountryPackResolver>,
    fail_before_link: bool,
) -> Result<Option<Value>, ReplayFailure> {
    if !lock_blocked_case(tx, tenant_id, case_id).await? {
        return Ok(None);
    }
    let row = sqlx::query(
        "SELECT document_id, extraction_id, status, linked_entry_id, linked_task_id \
         FROM proposal_blocked_cases WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(case_id)
    .fetch_one(&mut **tx)
    .await?;
    let document_id: String = row.try_get("document_id")?;
    let case_extraction_id: String = row.try_get("extraction_id")?;
    let case_status: String = row.try_get("status")?;
    // Déjà lié (rejeu répété, concurrent perdant, après décision
    // humaine) : statut réel de l'écriture, aucune renotification.
    if let (Some(entry_id), Some(task_id)) = (
        row.try_get::<Option<String>, _>("linked_entry_id")?,
        row.try_get::<Option<String>, _>("linked_task_id")?,
    ) {
        let entry_status: Option<String> = sqlx::query_scalar(
            "SELECT status FROM journal_entries WHERE tenant_id = $1 AND id = $2",
        )
        .bind(tenant_id)
        .bind(&entry_id)
        .fetch_optional(&mut **tx)
        .await?;
        return Ok(Some(json!({
            "task_id": case_id,
            "blocked_case_id": case_id,
            "linked_task_id": task_id,
            "entry_id": entry_id,
            "status": entry_status.unwrap_or_else(|| "PENDING_HITL".to_owned()),
            "created": false,
            "hard_block": false,
            "abstention_only": false,
        })));
    }
    // Source corrigée : l'extraction du dossier, la même que le
    // détail et la correction à la source (#105, revue Instinct),
    // et sa suggestion persistée, lues dans la même transaction.
    // Absentes : pas un refus dur, le dossier reste en l'état et le
    // rejeu est refusé explicitement (rollback, rien d'écrit).
    let extraction = load_persisted_extraction_tx(tx, tenant_id, &case_extraction_id)
        .await?
        .ok_or_else(|| ApiError::new(StatusCode::CONFLICT, "no extraction to replay"))?;
    let extraction_id = extraction.extraction_id.clone();
    let embedded;
    let resolver = match injected_resolver {
        Some(resolver) => resolver,
        None => {
            embedded = CountryPackResolver::embedded().map_err(|_| ApiError::internal())?;
            embedded
        }
    };
    // Garde v2 de #138 avant toute résolution par rejeu : cohérence
    // brut/normalisé et les deux triplets de provenance, comme au
    // détail. Divergente : 409 explicite, rollback, dossier intact,
    // aucune écriture, tâche ni notification — le dossier ne sort
    // pas de BLOCKED pour échouer ensuite à l'approbation.
    let extraction_state = extraction.validate(resolver);
    if !extraction_state.approvable {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            extraction_state
                .error
                .unwrap_or_else(|| "extraction invalide".to_owned()),
        )
        .into());
    }
    // Même enveloppe consommateur que l'évaluation initiale (#138) :
    // le brut v2 seul n'a ni date ni lignes au format attendu.
    let payload = extraction
        .consumer_payload()
        .ok_or_else(|| ApiError::new(StatusCode::CONFLICT, "extraction unreadable"))?;
    let confidence_bp = extraction
        .confidence_bp
        .and_then(|value| u16::try_from(value).ok())
        .unwrap_or(0);
    let suggestion_output: Option<String> = sqlx::query_scalar(
        "SELECT output_json FROM document_imputation_suggestions \
         WHERE tenant_id = $1 AND extraction_id = $2",
    )
    .bind(tenant_id)
    .bind(&extraction_id)
    .fetch_optional(&mut **tx)
    .await?;
    let suggestion = match suggestion_output
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .map(|output| json!({ "output": output }))
    {
        Some(suggestion) => suggestion,
        // Collection indispensable illisible : aucune suggestion
        // n'a pu être produite à l'ingestion, le rejeu réévalue
        // quand même et reste BLOCKED avec chemin et motif.
        None if v2_indispensable_collection_block(&payload) => {
            json!({ "output": { "decisions": [] } })
        }
        None => {
            return Err(ApiError::new(StatusCode::CONFLICT, "no suggestion to replay").into());
        }
    };
    let country = match extraction.tenant_country_code.as_deref() {
        Some("CI") => CoreCountryCode::Ci,
        Some("TG") => CoreCountryCode::Tg,
        Some("SN") => CoreCountryCode::Sn,
        _ => return Err(ApiError::internal().into()),
    };
    let now = now_iso();
    // Rejeu cohérent avec l'extraction d'origine : triplet
    // enregistré relu tel quel (tg-2026-v1 en relecture après la
    // bascule v2), sans triplet règles figées, divergent refusé.
    let origin = recorded_provenance(
        extraction.pack_id.as_deref(),
        extraction.pack_version.as_deref(),
        extraction.content_hash.as_deref(),
    );
    let withholding_facts =
        resolve_withholding_facts(&mut **tx, tenant_id, &payload, country).await?;
    match build_entry_proposal_for_origin(
        &payload,
        &suggestion,
        country,
        resolver,
        origin.as_ref(),
        withholding_facts.as_ref(),
    ) {
        Some((ProposalOutcome::Refused(refusals), provenance)) => {
            // Cause toujours présente. Refus dur : raisons à jour sur
            // le dossier initial. Abstention seule après correction :
            // résultat explicite (`abstention_only`), mais les motifs
            // durs d'origine du dossier ne sont pas remplacés par
            // l'abstention tout en continuant à l'afficher comme
            // refus dur ; statut inchangé (BLOCKED reste BLOCKED,
            // REJECTED reste REJECTED, jamais rouvert), audit,
            // aucune écriture.
            let hard_block = refusals_are_hard_block(&refusals);
            let refusals_value = refusals_json(&refusals);
            if hard_block {
                sqlx::query(
                    "UPDATE proposal_blocked_cases \
                     SET refusals_json = $1, pack_id = $2, pack_version = $3, \
                         content_hash = $4 \
                     WHERE tenant_id = $5 AND id = $6 AND linked_entry_id IS NULL",
                )
                .bind(refusals_value.to_string())
                .bind(provenance.as_ref().map(|p| p.pack_id.clone()))
                .bind(provenance.as_ref().map(|p| p.pack_version.clone()))
                .bind(provenance.as_ref().map(|p| p.content_hash.clone()))
                .bind(tenant_id)
                .bind(case_id)
                .execute(&mut **tx)
                .await?;
            }
            write_audit_for_tenant(
                tx,
                tenant_id,
                actor,
                "REPLAY_BLOCKED",
                "HITL_TASK",
                case_id,
                json!({
                    "document_id": document_id,
                    "extraction_id": extraction_id,
                    "case_status": case_status,
                    "hard_block": hard_block,
                    "abstention_only": !hard_block,
                    "refusals": refusals_value,
                }),
            )
            .await?;
            Ok(Some(json!({
                "task_id": case_id,
                "blocked_case_id": case_id,
                "linked_task_id": Value::Null,
                "entry_id": Value::Null,
                "status": case_status,
                "created": false,
                "hard_block": hard_block,
                "abstention_only": !hard_block,
                "refusals": refusals_value,
            })))
        }
        Some((ProposalOutcome::Proposed(proposal), provenance)) => {
            // Proposition déjà créée pour cette extraction mais non
            // liée (arrêt de l'ancien rejeu entre création et
            // liaison, ou envoi initial concurrent) : on la lie au
            // lieu d'en créer une seconde.
            let existing = sqlx::query(
                "SELECT e.id AS entry_id, e.status AS entry_status, \
                        e.tax_context_json AS tax_context_json, t.id AS task_id \
                 FROM proposal_hitl_entries p \
                 JOIN journal_entries e ON e.tenant_id = p.tenant_id AND e.id = p.entry_id \
                 LEFT JOIN hitl_tasks t ON t.tenant_id = e.tenant_id AND t.entry_id = e.id \
                 WHERE p.tenant_id = $1 AND p.extraction_id = $2",
            )
            .bind(tenant_id)
            .bind(&extraction_id)
            .fetch_optional(&mut **tx)
            .await?;
            // Garde v2 avant de créer ou de lier, sur le contexte
            // fiscal de l'écriture qui sera effectivement liée :
            // contexte réellement persisté (NULL inclus) pour une
            // écriture récupérée, contexte qui sera écrit pour une
            // nouvelle proposition. Valider un contexte neuf puis
            // lier une écriture au contexte divergent laisserait le
            // dossier sortir de BLOCKED pour échouer à
            // l'approbation : divergence = 409, rollback, dossier
            // intact, ni liaison, ni audit, ni notification.
            let persisted_context: Option<Option<String>> = match &existing {
                Some(existing) => Some(existing.try_get("tax_context_json")?),
                None => None,
            };
            let computed_context;
            let entry_context: Option<&str> = match &persisted_context {
                Some(persisted) => persisted.as_deref(),
                None => {
                    computed_context = proposal_tax_context_json(
                        &payload,
                        country,
                        &proposal,
                        provenance.as_ref(),
                        None,
                    );
                    Some(&computed_context)
                }
            };
            let extraction_state = extraction.validate_with_entry_context(resolver, entry_context);
            if !extraction_state.approvable {
                return Err(ApiError::new(
                    StatusCode::CONFLICT,
                    extraction_state
                        .error
                        .unwrap_or_else(|| "extraction invalide".to_owned()),
                )
                .into());
            }
            let (entry_id, task_id, entry_status, created) = match existing {
                Some(existing) => {
                    let status: String = existing.try_get("entry_status")?;
                    let task_id: Option<String> = existing.try_get("task_id")?;
                    let Some(task_id) = task_id else {
                        return Err(ApiError::internal().into());
                    };
                    let created = status == "PENDING_HITL";
                    (
                        existing.try_get::<String, _>("entry_id")?,
                        task_id,
                        status,
                        created,
                    )
                }
                None => {
                    let (entry_id, task_id) = insert_proposal_hitl_tx(
                        tx,
                        tenant_id,
                        &document_id,
                        &extraction_id,
                        &payload,
                        &suggestion,
                        country,
                        confidence_bp,
                        &now,
                        &proposal,
                        provenance.as_ref(),
                    )
                    .await
                    .map_err(|(unique, error)| {
                        if unique {
                            ReplayFailure::UniqueProposal
                        } else {
                            ReplayFailure::Api(error)
                        }
                    })?;
                    (entry_id, task_id, "PENDING_HITL".to_owned(), true)
                }
            };
            if fail_before_link {
                // Test d'atomicité uniquement : tout ce qui précède
                // doit disparaître au rollback.
                return Err(ApiError::internal().into());
            }
            // Liaison dans la même transaction que la création et
            // l'audit ; un dossier REJECTED garde son statut terminal.
            let linked = sqlx::query(
                "UPDATE proposal_blocked_cases \
                 SET linked_entry_id = $1, linked_task_id = $2, \
                     status = CASE WHEN status = 'BLOCKED' THEN 'RESOLVED' ELSE status END, \
                     resolved_by = CASE WHEN status = 'BLOCKED' THEN $3 ELSE resolved_by END, \
                     resolved_at = CASE WHEN status = 'BLOCKED' \
                         THEN CAST(CURRENT_TIMESTAMP AS TEXT) ELSE resolved_at END \
                 WHERE tenant_id = $4 AND id = $5 AND linked_entry_id IS NULL",
            )
            .bind(&entry_id)
            .bind(&task_id)
            .bind(actor)
            .bind(tenant_id)
            .bind(case_id)
            .execute(&mut **tx)
            .await?;
            if linked.rows_affected() == 0 {
                return Err(
                    ApiError::new(StatusCode::CONFLICT, "blocked case already linked").into(),
                );
            }
            write_audit_for_tenant(
                tx,
                tenant_id,
                actor,
                "REPLAY_SUCCEEDED",
                "HITL_TASK",
                case_id,
                json!({
                    "document_id": document_id,
                    "extraction_id": extraction_id,
                    "entry_id": entry_id,
                    "linked_task_id": task_id,
                }),
            )
            .await?;
            Ok(Some(json!({
                "task_id": case_id,
                "blocked_case_id": case_id,
                "linked_task_id": task_id,
                "entry_id": entry_id,
                "status": entry_status,
                "created": created,
                "hard_block": false,
                "abstention_only": false,
            })))
        }
        _ => Err(ApiError::new(StatusCode::CONFLICT, "proposal cannot be evaluated").into()),
    }
}

/// Correction à la source autorisée (#105, revue Instinct) : le plus
/// petit chemin produit pour lever un blocage de compte. Un humain
/// (scope `hitl`, tenant du jeton) corrige le compte sélectionné
/// d'une ligne dans la suggestion d'imputation persistée du dossier
/// BLOCKED/REJECTED non lié. Le brut OCR/extraction n'est jamais
/// modifié (append-only), aucune écriture ni ligne n'est fabriquée :
/// seul le rejeu explicite réévalue ensuite. Compte validé contre le
/// catalogue SYSCOHADA embarqué (existant, imputable, classe d'achat
/// 2/3/6, même périmètre que l'évaluateur). Ancien compte, confiance
/// et justification du modèle sont conservés dans l'audit
/// `SOURCE_CORRECTED` (acteur, date via `audit_log.at`, note).
/// Sérialisé avec le rejeu par le verrou de ligne du dossier, dans
/// une seule transaction avec l'audit.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn correct_blocked_source(
    pool: &AnyPool,
    tenant_id: &str,
    case_id: &str,
    actor: &str,
    line_ref: &str,
    account_code: &str,
    note: Option<&str>,
    injected_resolver: Option<&CountryPackResolver>,
) -> Result<Option<Value>, ApiError> {
    let line_ref = line_ref.trim();
    let account_code = account_code.trim();
    if line_ref.is_empty() || account_code.is_empty() {
        return Err(bad_request("line_ref and account_code are required"));
    }
    let catalog = proposal_catalog().ok_or_else(ApiError::internal)?;
    let account = catalog
        .accounts()
        .iter()
        .find(|account| account.code.as_str() == account_code)
        .ok_or_else(|| bad_request("unknown account"))?;
    if !account.is_postable {
        return Err(bad_request("account is not postable"));
    }
    if !matches!(account.class, 2 | 3 | 6) {
        return Err(bad_request(
            "account class is not a purchase class (2, 3, 6)",
        ));
    }
    let mut tx = pool.begin().await?;
    let embedded;
    let resolver = match injected_resolver {
        Some(resolver) => resolver,
        None => {
            embedded = CountryPackResolver::embedded().map_err(|_| ApiError::internal())?;
            embedded
        }
    };
    let result = correct_blocked_source_tx(
        &mut tx,
        tenant_id,
        case_id,
        actor,
        line_ref,
        account_code,
        note,
        resolver,
    )
    .await;
    match result {
        Ok(value) => {
            tx.commit().await?;
            Ok(value)
        }
        Err(error) => {
            let _ = tx.rollback().await;
            Err(error)
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn correct_blocked_source_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    tenant_id: &str,
    case_id: &str,
    actor: &str,
    line_ref: &str,
    account_code: &str,
    note: Option<&str>,
    resolver: &CountryPackResolver,
) -> Result<Option<Value>, ApiError> {
    if !lock_blocked_case(tx, tenant_id, case_id).await? {
        return Ok(None);
    }
    let row = sqlx::query(
        "SELECT document_id, extraction_id, status, linked_entry_id \
         FROM proposal_blocked_cases WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(case_id)
    .fetch_one(&mut **tx)
    .await?;
    let document_id: String = row.try_get("document_id")?;
    let extraction_id: String = row.try_get("extraction_id")?;
    let case_status: String = row.try_get("status")?;
    if row
        .try_get::<Option<String>, _>("linked_entry_id")?
        .is_some()
        || !matches!(case_status.as_str(), "BLOCKED" | "REJECTED")
    {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "blocked case is already resolved",
        ));
    }
    // Même extraction du dossier et même garde v2 que détail et
    // rejeu (#105, revue Instinct) : une provenance divergente ou un
    // brut/normalisé incohérent refuse la correction (409) au lieu
    // de laisser corriger puis échouer au rejeu. La ligne corrigée
    // doit exister dans cette extraction (jamais de ligne
    // fabriquée) ; le payload n'est que lu.
    let extraction = load_persisted_extraction_tx(tx, tenant_id, &extraction_id)
        .await?
        .ok_or_else(|| ApiError::new(StatusCode::CONFLICT, "extraction unreadable"))?;
    let extraction_state = extraction.validate(resolver);
    if !extraction_state.approvable {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            extraction_state
                .error
                .unwrap_or_else(|| "extraction invalide".to_owned()),
        ));
    }
    let payload = extraction
        .consumer_payload()
        .ok_or_else(|| ApiError::new(StatusCode::CONFLICT, "extraction unreadable"))?;
    // Lignes v1 à la racine, lignes v2 sous l'enveloppe normalisée.
    let lines = if is_v2_payload(&payload) {
        &payload["normalized"]["extraction"]["lines"]
    } else {
        &payload["lines"]
    };
    let line_known = lines
        .as_array()
        .is_some_and(|lines| lines.iter().any(|line| line["line_ref"] == line_ref));
    if !line_known {
        return Err(bad_request("line_ref is not in the extraction"));
    }
    let suggestion_row = sqlx::query(
        "SELECT output_json, candidates_json FROM document_imputation_suggestions \
         WHERE tenant_id = $1 AND extraction_id = $2",
    )
    .bind(tenant_id)
    .bind(&extraction_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| ApiError::new(StatusCode::CONFLICT, "no suggestion to correct"))?;
    let mut output: Value =
        serde_json::from_str(&suggestion_row.try_get::<String, _>("output_json")?)
            .map_err(|_| ApiError::internal())?;
    let candidates: Value =
        serde_json::from_str(&suggestion_row.try_get::<String, _>("candidates_json")?)
            .unwrap_or_else(|_| json!([]));
    // Rang du compte corrigé parmi les candidats du modèle, s'il y
    // figurait ; sinon null (choix humain hors candidats).
    let candidate_rank = candidates
        .as_array()
        .and_then(|by_line| {
            by_line
                .iter()
                .find(|entry| entry["line_ref"] == line_ref)
                .and_then(|entry| entry["candidates"].as_array())
                .and_then(|list| {
                    list.iter()
                        .position(|candidate| candidate["code"] == account_code)
                })
        })
        .map(|position| position + 1);
    let decisions = output["decisions"]
        .as_array_mut()
        .ok_or_else(ApiError::internal)?;
    let (previous_account, previous_confidence, previous_rationale) =
        match decisions.iter_mut().find(|d| d["line_ref"] == line_ref) {
            Some(decision) => {
                let previous = (
                    decision["selected_account"].clone(),
                    decision["confidence_bp"].clone(),
                    decision["rationale"].clone(),
                );
                decision["selected_account"] = json!(account_code);
                decision["candidate_rank"] = json!(candidate_rank);
                decision["rationale"] = json!(format!(
                    "Correction humaine par {actor} (ancien compte {}).{}",
                    previous.0.as_str().unwrap_or("non sélectionné"),
                    note.map(|note| format!(" Motif : {note}"))
                        .unwrap_or_default()
                ));
                previous
            }
            None => {
                // Suggestion absente pour une ligne réelle (abstention
                // mêlée à un blocage dur) : la décision humaine est
                // ajoutée, confiance modèle 0, auditée comme telle.
                decisions.push(json!({
                    "line_ref": line_ref,
                    "selected_account": account_code,
                    "candidate_rank": candidate_rank,
                    "confidence_bp": 0,
                    "rationale": format!(
                        "Correction humaine par {actor} (aucune suggestion du modèle).{}",
                        note.map(|note| format!(" Motif : {note}"))
                            .unwrap_or_default()
                    ),
                    "product_category_hint": Value::Null,
                }));
                (Value::Null, Value::Null, Value::Null)
            }
        };
    let updated = sqlx::query(
        "UPDATE document_imputation_suggestions SET output_json = $1 \
         WHERE tenant_id = $2 AND extraction_id = $3",
    )
    .bind(output.to_string())
    .bind(tenant_id)
    .bind(&extraction_id)
    .execute(&mut **tx)
    .await?;
    if updated.rows_affected() != 1 {
        return Err(ApiError::internal());
    }
    write_audit_for_tenant(
        tx,
        tenant_id,
        actor,
        "SOURCE_CORRECTED",
        "HITL_TASK",
        case_id,
        json!({
            "document_id": document_id,
            "extraction_id": extraction_id,
            "line_ref": line_ref,
            "previous_account_code": previous_account,
            "previous_confidence_bp": previous_confidence,
            "previous_rationale": previous_rationale,
            "account_code": account_code,
            "candidate_rank": candidate_rank,
            "note": note,
        }),
    )
    .await?;
    Ok(Some(json!({
        "task_id": case_id,
        "blocked_case_id": case_id,
        "line_ref": line_ref,
        "previous_account_code": previous_account,
        "account_code": account_code,
        "status": case_status,
    })))
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn send_proposal_to_hitl_with_resolver(
    pool: &AnyPool,
    tenant_id: &str,
    document_id: &str,
    extraction_id: &str,
    payload: &Value,
    suggestion: &Value,
    country: CoreCountryCode,
    confidence_bp: u16,
    now: &str,
    injected_resolver: Option<&CountryPackResolver>,
) -> Result<Option<EntryStageOutcome>, ApiError> {
    // Reprise HITL (#110) : la proposition déjà enregistrée est
    // renvoyée avant tout recalcul. Une ancienne ligne sans
    // provenance, datée d'avant l'effet du pack courant, ne doit pas
    // disparaître parce que le nouveau traitement la refuserait.
    if let Some(existing) = existing_proposal_outcome(pool, tenant_id, extraction_id).await? {
        return Ok(Some(existing));
    }
    // Dossier BLOCKED déjà créé pour cette extraction (#105) :
    // renvoyé tel quel, jamais recréé ni rouvert silencieusement.
    if let Some(existing) = existing_blocked_outcome(pool, tenant_id, extraction_id).await? {
        return Ok(Some(existing));
    }
    let embedded;
    let resolver = match injected_resolver {
        Some(resolver) => resolver,
        None => {
            embedded = match CountryPackResolver::embedded() {
                Ok(resolver) => resolver,
                Err(_) => return Ok(None),
            };
            embedded
        }
    };
    // Reprise d'un dossier déjà extrait : la proposition suit le
    // triplet d'origine de l'extraction persistée (tg-2026-v1 en
    // relecture après la bascule v2), sans triplet les règles
    // figées, triplet divergent refus dur jamais reporté sur le
    // pack courant. Extraction fraîche : son triplet est celui du
    // pack courant tamponné à l'insertion, même résultat. Ligne
    // d'extraction absente (appel direct) : nouveau traitement,
    // pack courant daté.
    let origin_row = sqlx::query(
        "SELECT pack_id, pack_version, content_hash FROM extractions \
         WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(extraction_id)
    .fetch_optional(pool)
    .await?;
    let withholding_facts = resolve_withholding_facts(pool, tenant_id, payload, country).await?;
    let evaluated = match &origin_row {
        Some(row) => {
            let origin = recorded_provenance(
                row.try_get::<Option<String>, _>("pack_id")?.as_deref(),
                row.try_get::<Option<String>, _>("pack_version")?.as_deref(),
                row.try_get::<Option<String>, _>("content_hash")?.as_deref(),
            );
            build_entry_proposal_for_origin(
                payload,
                suggestion,
                country,
                resolver,
                origin.as_ref(),
                withholding_facts.as_ref(),
            )
        }
        None => build_entry_proposal_with_resolver(
            payload,
            suggestion,
            country,
            resolver,
            withholding_facts.as_ref(),
        ),
    };
    let (proposal, provenance) = match evaluated {
        Some((ProposalOutcome::Proposed(proposal), provenance)) => (proposal, provenance),
        // Refus métier dur et motivé (#105, ADR 001 §3) : dossier
        // BLOCKED visible en file HITL, sans écriture fictive.
        // Abstention seule (compte non sélectionné / suggestion
        // absente) : résultat valide à revoir, pas un blocage
        // dur — aucun dossier, aucune écriture fabriquée, le
        // document reste EXTRACTED avec le motif visible dans
        // `entry_proposal`. Une panne d'ingestion ou de
        // résolution (None) n'est pas un refus dur non plus.
        Some((ProposalOutcome::Refused(refusals), _)) if !refusals_are_hard_block(&refusals) => {
            return Ok(None);
        }
        Some((ProposalOutcome::Refused(refusals), provenance)) => {
            return create_blocked_case(
                pool,
                tenant_id,
                document_id,
                extraction_id,
                payload,
                suggestion,
                confidence_bp,
                &refusals,
                provenance.as_ref(),
                now,
            )
            .await
            .map(Some);
        }
        _ => return Ok(None),
    };
    let mut tx = pool.begin().await?;
    let inserted = insert_proposal_hitl_tx(
        &mut tx,
        tenant_id,
        document_id,
        extraction_id,
        payload,
        suggestion,
        country,
        confidence_bp,
        now,
        &proposal,
        provenance.as_ref(),
    )
    .await;
    match inserted {
        Ok((entry_id, task_id)) => {
            tx.commit().await?;
            Ok(Some(EntryStageOutcome {
                entry_id: Some(entry_id),
                entry_status: "PENDING_HITL".to_owned(),
                hitl_task_id: Some(task_id),
                blocked_case_id: None,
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

/// Contexte fiscal écrit sur l'écriture de proposition : source
/// unique, relue telle quelle par la garde v2 au rejeu avant
/// création/liaison (#105) puis au détail/à l'approbation (#138).
fn proposal_tax_context_json(
    payload: &Value,
    country: CoreCountryCode,
    proposal: &PurchaseEntryProposal,
    provenance: Option<&PackProvenance>,
    fiscal_identity: Option<&Value>,
) -> String {
    json!({
        "country": match country { CoreCountryCode::Ci => "CI", CoreCountryCode::Tg => "TG", CoreCountryCode::Sn => "SN" },
        "entry_kind": "PURCHASE_INVOICE",
        "source": "AI_PROPOSAL",
        "total_ht_xof": proposal.total_ht_xof.to_string(),
        "total_vat_xof": proposal.total_vat_xof.to_string(),
        "total_ttc_xof": proposal.total_ttc_xof.to_string(),
        "total_airsi_xof": proposal.total_airsi_xof.to_string(),
        "total_withholding_xof": proposal.total_withholding_xof.to_string(),
        // Snapshot structuré de la retenue (#192) : source du
        // récap/CSV/attestation après POSTED, corrigé en revue
        // avec trace de l'original. Motif porté même sans retenue.
        "withholding": proposal.withholding.as_ref().map(|decision| json!({
            "nature": decision.nature,
            "rule_id": decision.rule_id,
            "rate_bp": decision.rate_bp,
            "base_xof": decision.base_xof.to_string(),
            "amount_xof": decision.amount_xof.to_string(),
            "account_code": decision.account_code,
            "account_label": decision.account_label,
            "mapping_id": decision.mapping_id,
            // Fiche tiers résolue/créée dans la transaction (#197)
            // prioritaire sur l'id de la décision (absent quand la
            // fiche vient d'être créée) ; montants inchangés.
            "third_party_id": fiscal_identity
                .and_then(|fiscal| fiscal["third_party_id"].as_str())
                .map(str::to_owned)
                .or_else(|| decision.third_party_id.clone()),
            "supplier_name": decision.supplier_name,
            "annexe_nominative_required": decision.annexe_nominative_required,
            "deadline": decision.deadline,
            "motive": serde_json::to_value(&decision.motive).unwrap_or(Value::Null),
        })),
        "withholding_motive": proposal.withholding_motive.as_ref()
            .map(|motive| serde_json::to_value(motive).unwrap_or(Value::Null)),
        "pack_id": provenance.map(|p| p.pack_id.clone()),
        "pack_version": provenance.map(|p| p.pack_version.clone()),
        "content_hash": provenance.map(|p| p.content_hash.clone()),
        "extraction_schema_version": if is_v2_payload(payload) { "2" } else { "1" },
        "fragment_pack_id": payload["normalized"]["extraction_v2_pack_provenance"]["pack_id"],
        "fragment_pack_version": payload["normalized"]["extraction_v2_pack_provenance"]["pack_version"],
        "fragment_content_hash": payload["normalized"]["extraction_v2_pack_provenance"]["content_hash"],
        // #197 : instantané identité fiscale à la proposition
        // (situation TVA déclarée, fiche tiers, NIF proposé).
        "fiscal_identity": fiscal_identity.cloned().unwrap_or(Value::Null),
    })
    .to_string()
}

/// Crée écriture `PENDING_HITL` + lignes + tâche + raisons +
/// marqueur 0014 + audit `SEND_TO_HITL` dans la transaction de
/// l'appelant (#92/#105) : l'envoi initial y met sa propre
/// transaction, le rejeu BLOCKED la partage avec la liaison du
/// dossier et l'audit `REPLAY_SUCCEEDED` (atomicité). L'erreur
/// porte le drapeau de violation d'unicité (marqueur 0014) pour
/// que l'appelant renvoie ou lie la proposition gagnante.
#[allow(clippy::too_many_arguments)]
async fn insert_proposal_hitl_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    tenant_id: &str,
    document_id: &str,
    extraction_id: &str,
    payload: &Value,
    suggestion: &Value,
    country: CoreCountryCode,
    confidence_bp: u16,
    now: &str,
    proposal: &PurchaseEntryProposal,
    provenance: Option<&PackProvenance>,
) -> Result<(String, String), (bool, ApiError)> {
    let entry_id = Uuid::new_v4().to_string();
    let task_id = Uuid::new_v4().to_string();
    let entry_date = payload_issue_date(payload).to_owned();
    let description = proposal_description(payload);
    // #202 : échéance conservée sur l'écriture de proposition
    // (approbation = même écriture, correction = même écriture ou
    // remplacement copiant due_date). Sans échéance, la référence
    // de facture va dans le libellé de la ligne tiers pour le
    // lettrage par référence ; aucun autre changement.
    let due_date = payload_due_date(payload);
    let invoice_reference = label_invoice_reference(payload);
    let overall_confidence = suggestion["output"]["overall_confidence_bp"]
        .as_u64()
        .and_then(|value| u16::try_from(value).ok())
        .filter(|value| *value <= 10_000)
        .unwrap_or(confidence_bp);
    // #197 : fiche tiers de référence, résolue ou créée dans la
    // même transaction que la proposition (rollback = ni fiche ni
    // proposition orpheline ; rejeu = réutilisation, pas de
    // doublon). NIF exact puis nom normalisé ; ambiguïté = aucun
    // tiers proposé, le cabinet tranche en revue. Un champ cabinet
    // n'est jamais écrasé ; un NIF de la pièce absent de la fiche
    // est proposé en revue (motif), jamais écrit en silence — la
    // fiche créée par ingestion ne porte donc que le nom.
    let evidence = supplier_evidence(payload);
    let facts = crate::fiscal_identity::DocumentIdentityFacts {
        name: evidence.name.clone(),
        tax_ids: evidence.tax_ids.clone(),
        is_resident: evidence.is_resident,
        issue_date: entry_date.clone(),
    };
    // Sérialisation par dossier avant résolution/création de la
    // fiche : deux ingestions concurrentes du même fournisseur
    // produisent une seule fiche (la seconde relit celle de la
    // première), l'index unique 0038 gardant le NIF en base.
    crate::fiscal_identity::lock_tenant_third_parties(tx, tenant_id)
        .await
        .map_err(|error| (false, error))?;
    let candidates = crate::fiscal_identity::load_third_parties(&mut **tx, tenant_id, None)
        .await
        .map_err(|error| (false, error))?;
    let resolution = crate::fiscal_identity::resolve_third_party(
        &candidates,
        facts.name.as_deref(),
        &facts.tax_ids,
    );
    let mut ambiguous_ids: Vec<String> = Vec::new();
    let mut created_third_party = false;
    let third_party_file: Option<crate::fiscal_identity::ThirdPartyFile> = match &resolution {
        crate::fiscal_identity::ThirdPartyResolution::Unique(index) => {
            Some(candidates[*index].clone())
        }
        crate::fiscal_identity::ThirdPartyResolution::Ambiguous(ids) => {
            ambiguous_ids = ids.clone();
            None
        }
        crate::fiscal_identity::ThirdPartyResolution::None => {
            match facts
                .name
                .as_deref()
                .map(str::trim)
                .filter(|name| !name.is_empty())
            {
                Some(name) => {
                    let file = crate::fiscal_identity::ThirdPartyFile {
                        id: Uuid::new_v4().to_string(),
                        kind: "SUPPLIER".to_owned(),
                        name: name.to_owned(),
                        tax_id: None,
                        is_resident: None,
                        withholding_subject: None,
                        attestation_ref: None,
                        attestation_expiry: None,
                    };
                    sqlx::query(
                        "INSERT INTO third_parties \
                         (id, tenant_id, kind, name, tax_id, is_resident, \
                          withholding_subject, attestation_ref, attestation_expiry, created_at) \
                         VALUES ($1, $2, 'SUPPLIER', $3, NULL, NULL, NULL, NULL, NULL, $4)",
                    )
                    .bind(&file.id)
                    .bind(tenant_id)
                    .bind(&file.name)
                    .bind(now)
                    .execute(&mut **tx)
                    .await
                    .map_err(|error| (is_unique_violation(&error), ApiError::from(error)))?;
                    write_audit_for_tenant(
                        tx,
                        tenant_id,
                        "system:ai-proposal",
                        "THIRD_PARTY_CREATED",
                        "THIRD_PARTY",
                        &file.id,
                        json!({ "before": Value::Null, "after": file.to_json(), "source": "INGESTION" }),
                    )
                    .await
                    .map_err(|error| (false, error))?;
                    created_third_party = true;
                    Some(file)
                }
                None => None,
            }
        }
    };
    // Course création cabinet / ingestion : la proposition a été
    // évaluée avant la transaction, la fiche résolue ici peut être
    // plus récente (assujettie) que les faits d'évaluation. Si la
    // retenue a été écartée pour ambiguïté/assujettissement ou
    // résidence inconnus alors que la fiche résolue tranche, la
    // proposition est recalculée dans la transaction sur le pack
    // d'origine — jamais comptabilisable sans la retenue due.
    let mut proposal_owned: Option<PurchaseEntryProposal> = None;
    if country == CoreCountryCode::Tg {
        if let Some(file) = &third_party_file {
            let motive_code = proposal
                .withholding_motive
                .as_ref()
                .map(|motive| motive.code.as_str());
            if file.withholding_subject == Some(true)
                && proposal.total_withholding_xof == 0
                && matches!(
                    motive_code,
                    Some("THIRD_PARTY_AMBIGUOUS" | "SUBJECT_UNKNOWN" | "RESIDENCE_UNKNOWN")
                )
            {
                let resolver =
                    CountryPackResolver::embedded().map_err(|_| (false, ApiError::internal()))?;
                {
                    let withholding_facts = WithholdingFacts {
                        third_party_id: Some(file.id.clone()),
                        supplier_name: evidence.name.clone(),
                        subject: file.withholding_subject,
                        is_resident: file.is_resident,
                        attestation: evidence.attestation,
                        attestation_reference: evidence.attestation_reference.clone(),
                        attestation_expiry: evidence.attestation_expiry.clone(),
                        attestation_confidence_bp: evidence.attestation_confidence_bp,
                        has_nif: file
                            .tax_id
                            .as_deref()
                            .is_some_and(|tax_id| !tax_id.trim().is_empty())
                            || !evidence.tax_ids.is_empty(),
                        exemption_valid: evidence.exemption_valid,
                        exemption_reference: evidence.exemption_reference.clone(),
                        match_ambiguous: false,
                    };
                    match build_entry_proposal_for_origin(
                        payload,
                        suggestion,
                        country,
                        resolver,
                        provenance,
                        Some(&withholding_facts),
                    ) {
                        Some((ProposalOutcome::Proposed(rebuilt), _)) => {
                            proposal_owned = Some(rebuilt);
                        }
                        // Recalcul impossible : aucune tâche
                        // comptabilisable sans la retenue due,
                        // erreur explicite plutôt que perte silencieuse.
                        _ => {
                            return Err((
                                false,
                                ApiError::new(
                                    StatusCode::CONFLICT,
                                    "proposal cannot be recomputed with the resolved \
                                     third-party file: withholding would be lost",
                                ),
                            ));
                        }
                    }
                }
            }
        }
    }
    let proposal: &PurchaseEntryProposal = proposal_owned.as_ref().unwrap_or(proposal);
    let divergence = third_party_file
        .as_ref()
        .map(|file| crate::fiscal_identity::file_divergence(file, &facts));
    // Instantané complet de l'identité du dossier à la
    // proposition (nom, NIF, adresse, situation TVA et sa date
    // d'effet) : revue, récap et attestation relisent cet
    // instantané, une modification ultérieure des réglages ne
    // réécrit pas le passé. La situation TVA est jugée à la date
    // de la pièce (date d'effet), jamais rétroactivement.
    let tenant_row = sqlx::query(
        "SELECT name, vat_liable, vat_liable_since, tax_id, legal_address \
         FROM tenants WHERE id = $1",
    )
    .bind(tenant_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|error| (false, ApiError::from(error)))?;
    let tenant_text = |column: &str| -> Option<String> {
        tenant_row
            .as_ref()
            .and_then(|row| row.try_get::<Option<String>, _>(column).ok())
            .flatten()
    };
    let declared_vat_liable: Option<bool> = tenant_row
        .as_ref()
        .and_then(|row| row.try_get::<Option<i32>, _>("vat_liable").ok())
        .flatten()
        .map(|value| value != 0);
    let vat_liable_since = tenant_text("vat_liable_since");
    let tenant_vat_liable = crate::fiscal_identity::vat_liable_at(
        declared_vat_liable,
        vat_liable_since.as_deref(),
        &entry_date,
    );
    let ambiguous_files: Vec<Value> = candidates
        .iter()
        .filter(|file| ambiguous_ids.contains(&file.id))
        .map(crate::fiscal_identity::ThirdPartyFile::to_json)
        .collect();
    let fiscal_identity = json!({
        "tenant_name": tenant_text("name"),
        "tenant_vat_liable": tenant_vat_liable,
        "tenant_vat_liable_declared": declared_vat_liable,
        "tenant_vat_liable_since": vat_liable_since,
        "tenant_vat_liable_label": crate::fiscal_identity::vat_liable_label(tenant_vat_liable),
        "tenant_tax_id": tenant_text("tax_id"),
        "tenant_legal_address": tenant_text("legal_address"),
        "third_party_id": third_party_file.as_ref().map(|file| file.id.clone()),
        "third_party_file": third_party_file
            .as_ref()
            .map(crate::fiscal_identity::ThirdPartyFile::to_json),
        "third_party_created": created_third_party,
        "ambiguous_third_party_ids": ambiguous_ids.clone(),
        "ambiguous_third_parties": ambiguous_files,
        "proposed_tax_id": divergence
            .as_ref()
            .and_then(|divergence| divergence.proposed_tax_id.clone()),
        "document_tax_ids": facts.tax_ids,
        "document_supplier_name": facts.name,
    });
    let tax_context = proposal_tax_context_json(
        payload,
        country,
        proposal,
        provenance,
        Some(&fiscal_identity),
    );
    sqlx::query(
        "INSERT INTO journal_entries \
         (id, tenant_id, journal_code, entry_date, description, status, document_id, \
          extraction_id, reverses_entry_id, confidence_bp, tax_context_json, created_at, posted_at, \
          due_date) \
         VALUES ($1, $2, 'HA', $3, $4, 'PENDING_HITL', $5, $6, NULL, $7, $8, $9, NULL, $10)",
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
    .bind(&due_date)
    .execute(&mut **tx)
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
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
        )
        .bind(Uuid::new_v4().to_string())
        .bind(tenant_id)
        .bind(&entry_id)
        .bind(i32::try_from(line.line_no).map_err(|_| (false, ApiError::internal()))?)
        .bind(&line.account_code)
        .bind(debit)
        .bind(credit)
        .bind(serde_name(&line.role))
        .bind(
            // Tiers cabinet sur la contrepartie et la retenue
            // (#192) : le récap et l'attestation retrouvent le
            // fournisseur sans deviner depuis le libellé.
            match line.role {
                core_accounting::LineRole::Withholding | core_accounting::LineRole::ThirdParty => {
                    third_party_file
                        .as_ref()
                        .map(|file| file.id.clone())
                        .or_else(|| {
                            proposal
                                .withholding
                                .as_ref()
                                .and_then(|decision| decision.third_party_id.clone())
                        })
                }
                _ => None,
            },
        )
        .bind(proposal_line_label(
            &line.label,
            line.role,
            &invoice_reference,
        ))
        .bind(&line.tax_rule_id)
        .execute(&mut **tx)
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
    .execute(&mut **tx)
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
    .execute(&mut **tx)
    .await
    .map_err(|error| (is_unique_violation(&error), ApiError::from(error)))?;
    // Motifs identité fiscale (#197) : aucun montant modifié.
    // TVA sur dossier déclaré non assujetti = bloquant ;
    // divergence fiche/pièce (NIF, résidence, NIF proposé) et
    // ambiguïté de fiche = avertissement THIRD_PARTY_FILE_MISMATCH ;
    // attestation au dossier expirée à la date de la pièce =
    // avertissement TAX_ATTESTATION_EXPIRED, taux inchangé.
    let mut fiscal_reasons: Vec<(HitlReasonCode, &str, &str, Value)> = Vec::new();
    if crate::fiscal_identity::vat_on_non_liable_tenant(tenant_vat_liable, proposal.total_vat_xof) {
        fiscal_reasons.push((
            HitlReasonCode::VatOnNonLiableTenant,
            "BLOCKING",
            "TENANT_FISCAL_IDENTITY",
            json!({
                "tenant_vat_liable": tenant_vat_liable,
                "tenant_vat_liable_since": fiscal_identity["tenant_vat_liable_since"].clone(),
                "document_date": entry_date,
                "tenant_vat_liable_label": "non assujetti",
                "total_vat_xof": proposal.total_vat_xof.to_string(),
                "message": "Pièce portant de la TVA sur un dossier déclaré non assujetti : montants inchangés, à relire.",
            }),
        ));
    }
    if !ambiguous_ids.is_empty() {
        fiscal_reasons.push((
            HitlReasonCode::ThirdPartyFileMismatch,
            "BLOCKING",
            "THIRD_PARTY_FILE",
            json!({
                "ambiguous_third_party_ids": ambiguous_ids,
                "document_supplier_name": facts.name,
                "document_tax_ids": facts.tax_ids,
                "message": "Plusieurs fiches tiers correspondent à la pièce : aucune proposée, le cabinet tranche.",
            }),
        ));
    } else if let (Some(file), Some(divergence)) = (&third_party_file, &divergence) {
        if divergence.tax_id_mismatch
            || divergence.residence_mismatch
            || divergence.proposed_tax_id.is_some()
        {
            fiscal_reasons.push((
                HitlReasonCode::ThirdPartyFileMismatch,
                "WARNING",
                "THIRD_PARTY_FILE",
                divergence.to_json(file, &facts),
            ));
        }
        if divergence.attestation_expired {
            fiscal_reasons.push((
                HitlReasonCode::TaxAttestationExpired,
                "WARNING",
                "THIRD_PARTY_FILE",
                divergence.to_json(file, &facts),
            ));
        }
    }
    for (code, severity, policy_id, detail) in &fiscal_reasons {
        sqlx::query(
            "INSERT INTO hitl_reasons \
             (id, tenant_id, task_id, reason_code, severity, policy_id, detail_json) \
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(Uuid::new_v4().to_string())
        .bind(tenant_id)
        .bind(&task_id)
        .bind(serde_name(code))
        .bind(severity)
        .bind(policy_id)
        .bind(detail.to_string())
        .execute(&mut **tx)
        .await
        .map_err(|error| (is_unique_violation(&error), ApiError::from(error)))?;
    }
    // Notes non bloquantes du moteur (taux réduit AIRSI visible,
    // pack CI 2.1.0 : pas de retenue côté acheteur) : motif
    // UNVERIFIED_TAX_RULE en sévérité WARNING, lisible dans le
    // détail de la tâche. La proposition est déjà PENDING_HITL
    // (validation humaine obligatoire), jamais POSTED.
    for warning in &proposal.hitl_warnings {
        sqlx::query(
            "INSERT INTO hitl_reasons \
             (id, tenant_id, task_id, reason_code, severity, policy_id, detail_json) \
             VALUES ($1, $2, $3, $4, 'WARNING', $5, $6)",
        )
        .bind(Uuid::new_v4().to_string())
        .bind(tenant_id)
        .bind(&task_id)
        .bind(serde_name(
            &if warning.policy_id.starts_with("TG_WITHHOLDING_") {
                HitlReasonCode::WithholdingReview
            } else {
                HitlReasonCode::UnverifiedTaxRule
            },
        ))
        .bind(&warning.policy_id)
        .bind(
            // Motif de retenue structuré (#192) plutôt que la seule
            // phrase : règle/taux/assiette/faits auditables en revue.
            if warning.policy_id.starts_with("TG_WITHHOLDING_") {
                proposal
                    .withholding_motive
                    .as_ref()
                    .and_then(|motive| serde_json::to_string(motive).ok())
                    .unwrap_or_else(|| serde_json::to_string(&warning.detail).unwrap_or_default())
            } else {
                serde_json::to_string(&warning.detail).unwrap_or_default()
            },
        )
        .execute(&mut **tx)
        .await
        .map_err(|error| (is_unique_violation(&error), ApiError::from(error)))?;
    }
    // Marqueur d'unicité de la proposition initiale (0014) : seule
    // cette insertion le crée. Extourne et remplacement copient
    // extraction_id sans passer ici, ils restent donc possibles.
    sqlx::query(
        "INSERT INTO proposal_hitl_entries \
         (tenant_id, extraction_id, entry_id, created_at, \
          pack_id, pack_version, content_hash) \
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(tenant_id)
    .bind(extraction_id)
    .bind(&entry_id)
    .bind(now)
    .bind(provenance.map(|p| p.pack_id.clone()))
    .bind(provenance.map(|p| p.pack_version.clone()))
    .bind(provenance.map(|p| p.content_hash.clone()))
    .execute(&mut **tx)
    .await
    .map_err(|error| (is_unique_violation(&error), ApiError::from(error)))?;
    write_audit_for_tenant(
        tx,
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
            "pack_id": provenance.map(|p| p.pack_id.clone()),
            "pack_version": provenance.map(|p| p.pack_version.clone()),
            "content_hash": provenance.map(|p| p.content_hash.clone()),
        }),
    )
    .await
    .map_err(|error| (false, error))?;
    Ok((entry_id, task_id))
}

/// Garde d'approbation/correction (audit #197) : une ambiguïté de
/// fiche tiers non tranchée bloque la comptabilisation — approuver
/// sans tiers perdrait la retenue et rendrait l'attestation
/// impossible après POSTED. Le cabinet rattache d'abord la fiche
/// choisie (`POST /hitl/{task_id}/third-party`), qui recalcule la
/// retenue. Vaut aussi pour les tâches créées avant ce correctif
/// (motif alors en avertissement) : l'instantané fait foi.
pub(crate) fn ensure_third_party_resolved(tax_context_json: Option<&str>) -> Result<(), ApiError> {
    let Some(context) = tax_context_json.and_then(|text| serde_json::from_str::<Value>(text).ok())
    else {
        return Ok(());
    };
    let fiscal = &context["fiscal_identity"];
    let ambiguous = fiscal["ambiguous_third_party_ids"]
        .as_array()
        .is_some_and(|ids| !ids.is_empty());
    if ambiguous && fiscal["third_party_id"].as_str().is_none() {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "Plusieurs fiches tiers correspondent à la pièce : rattachez la fiche \
             choisie avant d'approuver ou de corriger, sinon la retenue et \
             l'attestation seraient perdues",
        ));
    }
    Ok(())
}

/// Rattachement explicite d'une fiche tiers à une tâche HITL
/// ouverte (audit #197) : le cabinet tranche l'ambiguïté (ou lie
/// une fiche quand aucune n'a été proposée), la proposition est
/// recalculée avec les faits cabinet de la fiche choisie — retenue
/// art. 98/99 comprise — sur le pack d'origine enregistré, lignes
/// et contexte fiscal remplacés dans la même transaction, audit
/// `THIRD_PARTY_ATTACHED`. Jamais sur une écriture POSTED (correction
/// par extourne), jamais hors du dossier, jamais une fiche hors de
/// la liste ambiguë quand l'ambiguïté est le motif du rattachement.
pub(crate) async fn attach_third_party_to_task(
    pool: &AnyPool,
    tenant_id: &str,
    task_id: &str,
    third_party_id: &str,
    actor: &str,
    injected_resolver: Option<&CountryPackResolver>,
) -> Result<Value, ApiError> {
    let mut tx = pool.begin().await?;
    crate::fiscal_identity::lock_tenant_third_parties(&mut tx, tenant_id).await?;
    let row = sqlx::query(
        "SELECT t.entry_id, t.status AS task_status, e.status AS entry_status, \
                e.extraction_id, e.tax_context_json, x.payload_json, \
                x.schema_version AS extraction_schema_version, \
                tn.country_code AS tenant_country_code, tn.name AS tenant_name, \
                tn.vat_liable, tn.vat_liable_since, tn.tax_id AS tenant_tax_id, \
                tn.legal_address AS tenant_legal_address \
         FROM hitl_tasks t \
         JOIN journal_entries e ON e.id = t.entry_id AND e.tenant_id = t.tenant_id \
         JOIN tenants tn ON tn.id = t.tenant_id \
         LEFT JOIN extractions x ON x.id = e.extraction_id AND x.tenant_id = e.tenant_id \
         LEFT JOIN extraction_normalized_v2 n \
           ON n.extraction_id = x.id AND n.tenant_id = x.tenant_id \
         WHERE t.tenant_id = $1 AND t.id = $2",
    )
    .bind(tenant_id)
    .bind(task_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "task not found"))?;
    // normalized_json lu séparément : la jointure ci-dessus ne le
    // sélectionne pas pour garder la requête lisible sur les deux
    // moteurs ; extraction v2 uniquement.
    let extraction_id: Option<String> = row.try_get("extraction_id")?;
    let normalized_json: Option<String> = match &extraction_id {
        Some(id) => sqlx::query_scalar(
            "SELECT normalized_json FROM extraction_normalized_v2 \
             WHERE tenant_id = $1 AND extraction_id = $2",
        )
        .bind(tenant_id)
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .flatten(),
        None => None,
    };
    let task_status: String = row.try_get("task_status")?;
    let entry_status: String = row.try_get("entry_status")?;
    if task_status != "OPEN" || entry_status != "PENDING_HITL" {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "third party can only be attached to an open task pending validation",
        ));
    }
    let entry_id: String = row.try_get("entry_id")?;
    let tax_context_json: Option<String> = row.try_get("tax_context_json")?;
    let mut context: Value = tax_context_json
        .as_deref()
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
        .filter(|value| value.is_object())
        .unwrap_or_else(|| json!({}));
    let mut fiscal: Value = context["fiscal_identity"]
        .as_object()
        .map(|_| context["fiscal_identity"].clone())
        .unwrap_or_else(|| json!({}));
    let ambiguous_ids: Vec<String> = fiscal["ambiguous_third_party_ids"]
        .as_array()
        .map(|ids| {
            ids.iter()
                .filter_map(|id| id.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    if ambiguous_ids.is_empty() && fiscal["third_party_id"].as_str().is_some() {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "a third-party file is already attached to this task",
        ));
    }
    if !ambiguous_ids.is_empty() && !ambiguous_ids.iter().any(|id| id == third_party_id) {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "chosen third-party file is not one of the ambiguous candidates",
        ));
    }
    let files = crate::fiscal_identity::load_third_parties(&mut *tx, tenant_id, None).await?;
    let Some(file) = files.iter().find(|file| file.id == third_party_id).cloned() else {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "third-party file not found in this tenant",
        ));
    };
    let payload: Option<Value> = row
        .try_get::<Option<String>, _>("payload_json")?
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .map(|raw| {
            let normalized = normalized_json
                .as_deref()
                .and_then(|text| serde_json::from_str::<Value>(text).ok());
            consumer_payload(
                row.try_get::<Option<String>, _>("extraction_schema_version")
                    .ok()
                    .flatten()
                    .as_deref()
                    .unwrap_or("1"),
                &raw,
                normalized.as_ref(),
            )
        });
    let suggestion: Option<Value> = match &extraction_id {
        Some(id) => {
            let suggestion_row = sqlx::query(
                "SELECT output_json FROM document_imputation_suggestions \
                 WHERE tenant_id = $1 AND extraction_id = $2",
            )
            .bind(tenant_id)
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
            suggestion_row.and_then(|suggestion_row| {
                suggestion_row
                    .try_get::<String, _>("output_json")
                    .ok()
                    .and_then(|text| serde_json::from_str::<Value>(&text).ok())
                    .map(|output| json!({ "output": output }))
            })
        }
        None => None,
    };
    let country = match context["country"].as_str() {
        Some("CI") => CoreCountryCode::Ci,
        Some("SN") => CoreCountryCode::Sn,
        Some("TG") => CoreCountryCode::Tg,
        _ => match row.try_get::<String, _>("tenant_country_code") {
            Ok(code) if code == "CI" => CoreCountryCode::Ci,
            Ok(code) if code == "SN" => CoreCountryCode::Sn,
            _ => CoreCountryCode::Tg,
        },
    };
    // Instantané identité : celui de la proposition est conservé ;
    // une tâche antérieure sans instantané complet fige l'identité
    // au moment du rattachement, jamais relue ensuite.
    if fiscal.get("tenant_tax_id").is_none() {
        fiscal["tenant_name"] = json!(row.try_get::<Option<String>, _>("tenant_name")?);
        fiscal["tenant_tax_id"] = json!(row.try_get::<Option<String>, _>("tenant_tax_id")?);
        fiscal["tenant_legal_address"] =
            json!(row.try_get::<Option<String>, _>("tenant_legal_address")?);
        fiscal["tenant_vat_liable_since"] =
            json!(row.try_get::<Option<String>, _>("vat_liable_since")?);
    }
    let before_third_party_id = fiscal["third_party_id"].clone();
    fiscal["third_party_id"] = json!(file.id);
    fiscal["third_party_file"] = file.to_json();
    fiscal["third_party_created"] = json!(false);
    fiscal["ambiguous_third_party_ids"] = json!([]);
    fiscal["ambiguous_third_parties"] = json!([]);

    let mut withholding_json = Value::Null;
    let mut total_withholding_xof = "0".to_owned();
    let mut recomputed = false;
    if let (Some(payload), Some(suggestion)) = (&payload, &suggestion) {
        let evidence = supplier_evidence(payload);
        let facts = crate::fiscal_identity::DocumentIdentityFacts {
            name: evidence.name.clone(),
            tax_ids: evidence.tax_ids.clone(),
            is_resident: evidence.is_resident,
            issue_date: payload_issue_date(payload).to_owned(),
        };
        let divergence = crate::fiscal_identity::file_divergence(&file, &facts);
        fiscal["proposed_tax_id"] = json!(divergence.proposed_tax_id);
        fiscal["document_tax_ids"] = json!(facts.tax_ids);
        fiscal["document_supplier_name"] = json!(facts.name);
        let withholding_facts = if country == CoreCountryCode::Tg {
            Some(WithholdingFacts {
                third_party_id: Some(file.id.clone()),
                supplier_name: evidence.name.clone(),
                subject: file.withholding_subject,
                is_resident: file.is_resident,
                attestation: evidence.attestation,
                attestation_reference: evidence.attestation_reference.clone(),
                attestation_expiry: evidence.attestation_expiry.clone(),
                attestation_confidence_bp: evidence.attestation_confidence_bp,
                has_nif: file
                    .tax_id
                    .as_deref()
                    .is_some_and(|tax_id| !tax_id.trim().is_empty())
                    || !evidence.tax_ids.is_empty(),
                exemption_valid: evidence.exemption_valid,
                exemption_reference: evidence.exemption_reference.clone(),
                match_ambiguous: false,
            })
        } else {
            None
        };
        let resolver = match injected_resolver {
            Some(resolver) => resolver,
            None => CountryPackResolver::embedded().map_err(|_| ApiError::internal())?,
        };
        let provenance = recorded_provenance(
            context["pack_id"].as_str(),
            context["pack_version"].as_str(),
            context["content_hash"].as_str(),
        );
        let evaluated = build_entry_proposal_for_origin(
            payload,
            suggestion,
            country,
            resolver,
            provenance.as_ref(),
            withholding_facts.as_ref(),
        );
        let proposal = match evaluated {
            Some((ProposalOutcome::Proposed(proposal), _)) => proposal,
            Some((ProposalOutcome::Refused(refusals), _)) => {
                return Err(ApiError::new(
                    StatusCode::CONFLICT,
                    format!(
                        "proposal cannot be recomputed with the chosen file: {}",
                        refusals
                            .iter()
                            .map(|refusal| refusal.message.clone())
                            .collect::<Vec<_>>()
                            .join(" ; ")
                    ),
                ));
            }
            None => return Err(ApiError::internal()),
        };
        // #202 : le recalcul remplace les lignes ; l'échéance vit
        // sur l'écriture (inchangée) et la référence sans échéance
        // est réappliquée au libellé de la ligne tiers.
        let invoice_reference = label_invoice_reference(payload);
        sqlx::query("DELETE FROM journal_lines WHERE tenant_id = $1 AND entry_id = $2")
            .bind(tenant_id)
            .bind(&entry_id)
            .execute(&mut *tx)
            .await?;
        for line in &proposal.lines {
            let (debit, credit) = match line.side {
                Side::Debit => (line.amount_xof, 0i64),
                Side::Credit => (0i64, line.amount_xof),
            };
            sqlx::query(
                "INSERT INTO journal_lines \
                 (id, tenant_id, entry_id, line_no, account_code, debit, credit, line_role, \
                  third_party_id, label, tax_rule_id) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
            )
            .bind(Uuid::new_v4().to_string())
            .bind(tenant_id)
            .bind(&entry_id)
            .bind(i32::try_from(line.line_no).map_err(|_| ApiError::internal())?)
            .bind(&line.account_code)
            .bind(debit)
            .bind(credit)
            .bind(serde_name(&line.role))
            .bind(match line.role {
                core_accounting::LineRole::Withholding | core_accounting::LineRole::ThirdParty => {
                    Some(file.id.clone())
                }
                _ => None,
            })
            .bind(proposal_line_label(
                &line.label,
                line.role,
                &invoice_reference,
            ))
            .bind(&line.tax_rule_id)
            .execute(&mut *tx)
            .await?;
        }
        let regenerated: Value = serde_json::from_str(&proposal_tax_context_json(
            payload,
            country,
            &proposal,
            provenance.as_ref(),
            Some(&fiscal),
        ))
        .map_err(|_| ApiError::internal())?;
        if let (Some(context_object), Some(regenerated_object)) =
            (context.as_object_mut(), regenerated.as_object())
        {
            for (key, value) in regenerated_object {
                context_object.insert(key.clone(), value.clone());
            }
        }
        withholding_json = context["withholding"].clone();
        total_withholding_xof = proposal.total_withholding_xof.to_string();
        recomputed = true;
        // Divergences de la fiche choisie, ajoutées en motifs
        // (append-only : l'ancien motif d'ambiguïté reste l'historique).
        let mut reasons: Vec<(&str, Value)> = Vec::new();
        if divergence.tax_id_mismatch
            || divergence.residence_mismatch
            || divergence.proposed_tax_id.is_some()
        {
            reasons.push((
                "THIRD_PARTY_FILE_MISMATCH",
                divergence.to_json(&file, &facts),
            ));
        }
        if divergence.attestation_expired {
            reasons.push(("TAX_ATTESTATION_EXPIRED", divergence.to_json(&file, &facts)));
        }
        for (code, detail) in reasons {
            sqlx::query(
                "INSERT INTO hitl_reasons \
                 (id, tenant_id, task_id, reason_code, severity, policy_id, detail_json) \
                 VALUES ($1, $2, $3, $4, 'WARNING', 'THIRD_PARTY_FILE', $5)",
            )
            .bind(Uuid::new_v4().to_string())
            .bind(tenant_id)
            .bind(task_id)
            .bind(code)
            .bind(detail.to_string())
            .execute(&mut *tx)
            .await?;
        }
    } else if payload.is_some() && !ambiguous_ids.is_empty() {
        // Proposition d'origine non recalculable (suggestion
        // absente) : rattacher sans recalculer la retenue
        // rouvrirait le trou — refus explicite, tâche toujours
        // bloquée plutôt que comptabilisable sans retenue.
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "proposal cannot be recomputed (imputation suggestion missing): \
             third party not attached, approval stays blocked",
        ));
    } else {
        // Tâche sans proposition recalculable (manuelle/ancienne) :
        // rattachement des lignes existantes, aucun montant touché.
        context["fiscal_identity"] = fiscal.clone();
        sqlx::query(
            "UPDATE journal_lines SET third_party_id = $1 \
             WHERE tenant_id = $2 AND entry_id = $3 \
               AND line_role IN ('THIRD_PARTY', 'WITHHOLDING')",
        )
        .bind(&file.id)
        .bind(tenant_id)
        .bind(&entry_id)
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query(
        "UPDATE journal_entries SET tax_context_json = $1 \
         WHERE tenant_id = $2 AND id = $3 AND status = 'PENDING_HITL'",
    )
    .bind(context.to_string())
    .bind(tenant_id)
    .bind(&entry_id)
    .execute(&mut *tx)
    .await?;
    write_audit_for_tenant(
        &mut tx,
        tenant_id,
        actor,
        "THIRD_PARTY_ATTACHED",
        "HITL_TASK",
        task_id,
        json!({
            "entry_id": entry_id,
            "before_third_party_id": before_third_party_id,
            "ambiguous_third_party_ids": ambiguous_ids,
            "third_party_id": file.id,
            "withholding_recomputed": recomputed,
            "total_withholding_xof": total_withholding_xof,
        }),
    )
    .await?;
    tx.commit().await?;
    Ok(json!({
        "task_id": task_id,
        "entry_id": entry_id,
        "status": "PENDING_HITL",
        "third_party_id": file.id,
        "third_party_file": file.to_json(),
        "withholding_recomputed": recomputed,
        "total_withholding_xof": total_withholding_xof,
        "withholding": withholding_json,
    }))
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
            entry_id: Some(row.try_get("entry_id")?),
            entry_status: row.try_get("entry_status")?,
            hitl_task_id: row.try_get("task_id")?,
            blocked_case_id: None,
        })
    })
    .transpose()
}

async fn load_document_view(
    pool: &AnyPool,
    tenant_id: &str,
    document_id: &str,
    resolver: Option<&CountryPackResolver>,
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
    let tenant_country_code: Option<String> =
        sqlx::query_scalar("SELECT country_code FROM tenants WHERE id = $1")
            .bind(tenant_id)
            .fetch_optional(pool)
            .await?;
    // Écriture de proposition liée à l'extraction : son contexte
    // fiscal est contrôlé par le même validateur que
    // détail/approve/correct, pas celui d'une écriture ultérieure
    // du même document.
    let linked_entry = sqlx::query(
        "SELECT e.tax_context_json, e.extraction_id FROM proposal_hitl_entries p \
         JOIN journal_entries e ON e.tenant_id = p.tenant_id AND e.id = p.entry_id \
         JOIN extractions x ON x.tenant_id = p.tenant_id AND x.id = p.extraction_id \
         WHERE x.tenant_id = $1 AND x.document_id = $2 \
         ORDER BY x.created_at DESC, x.id DESC LIMIT 1",
    )
    .bind(tenant_id)
    .bind(document_id)
    .fetch_optional(pool)
    .await?;
    let linked_entry_extraction_id: Option<String> = linked_entry
        .as_ref()
        .and_then(|entry| entry.try_get::<Option<String>, _>("extraction_id").ok())
        .flatten();
    let linked_entry_tax_context: Option<String> = linked_entry
        .as_ref()
        .and_then(|entry| entry.try_get::<Option<String>, _>("tax_context_json").ok())
        .flatten();
    let extraction = sqlx::query(
        "SELECT e.id, e.confidence_bp, e.payload_json, e.schema_version, e.pack_id, e.pack_version, e.content_hash, n.normalized_json, n.record_schema_version, n.fragment_pack_id, n.fragment_pack_version, n.fragment_content_hash \
         FROM extractions e LEFT JOIN extraction_normalized_v2 n \
           ON n.tenant_id = e.tenant_id AND n.extraction_id = e.id \
         WHERE e.tenant_id = $1 AND e.document_id = $2 ORDER BY e.created_at DESC, e.id DESC LIMIT 1",
    )
    .bind(tenant_id)
    .bind(document_id)
    .fetch_optional(pool)
    .await?;
    let (extraction_id, confidence_bp, extraction_payload, extraction_provenance, extraction_state) =
        match extraction {
            Some(extraction) => (
                Some(extraction.try_get::<String, _>("id")?),
                extraction.try_get::<Option<i32>, _>("confidence_bp")?,
                extraction
                    .try_get::<String, _>("payload_json")
                    .ok()
                    .and_then(|payload| serde_json::from_str::<Value>(&payload).ok())
                    .map(|payload| {
                        let normalized = extraction
                            .try_get::<Option<String>, _>("normalized_json")
                            .ok()
                            .flatten()
                            .and_then(|json| serde_json::from_str::<Value>(&json).ok());
                        consumer_payload(
                            extraction
                                .try_get::<String, _>("schema_version")
                                .as_deref()
                                .unwrap_or("1"),
                            &payload,
                            normalized.as_ref(),
                        )
                    }),
                recorded_provenance(
                    extraction
                        .try_get::<Option<String>, _>("pack_id")?
                        .as_deref(),
                    extraction
                        .try_get::<Option<String>, _>("pack_version")?
                        .as_deref(),
                    extraction
                        .try_get::<Option<String>, _>("content_hash")?
                        .as_deref(),
                ),
                validate_persisted_extraction(
                    &PersistedExtractionParts {
                        extraction_id: extraction.try_get::<String, _>("id").ok().as_deref(),
                        schema_version: extraction
                            .try_get::<String, _>("schema_version")
                            .ok()
                            .as_deref(),
                        payload_json: extraction
                            .try_get::<String, _>("payload_json")
                            .ok()
                            .as_deref(),
                        pack_id: extraction
                            .try_get::<Option<String>, _>("pack_id")
                            .ok()
                            .flatten()
                            .as_deref(),
                        pack_version: extraction
                            .try_get::<Option<String>, _>("pack_version")
                            .ok()
                            .flatten()
                            .as_deref(),
                        content_hash: extraction
                            .try_get::<Option<String>, _>("content_hash")
                            .ok()
                            .flatten()
                            .as_deref(),
                        normalized_json: extraction
                            .try_get::<Option<String>, _>("normalized_json")
                            .ok()
                            .flatten()
                            .as_deref(),
                        record_schema_version: extraction
                            .try_get::<Option<String>, _>("record_schema_version")
                            .ok()
                            .flatten()
                            .as_deref(),
                        fragment_pack_id: extraction
                            .try_get::<Option<String>, _>("fragment_pack_id")
                            .ok()
                            .flatten()
                            .as_deref(),
                        fragment_pack_version: extraction
                            .try_get::<Option<String>, _>("fragment_pack_version")
                            .ok()
                            .flatten()
                            .as_deref(),
                        fragment_content_hash: extraction
                            .try_get::<Option<String>, _>("fragment_content_hash")
                            .ok()
                            .flatten()
                            .as_deref(),
                        tenant_country_code: tenant_country_code.as_deref(),
                        entry_tax_context_json: match (
                            linked_entry_extraction_id.as_deref(),
                            extraction.try_get::<String, _>("id").ok().as_deref(),
                        ) {
                            (Some(linked), Some(current)) if linked == current => {
                                Some(linked_entry_tax_context.as_deref())
                            }
                            _ => None,
                        },
                    },
                    resolver,
                ),
            ),
            None => (
                None,
                None,
                None,
                None,
                ExtractionState {
                    kind: "NONE",
                    approvable: true,
                    error: None,
                },
            ),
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
        (Some("PURCHASE_INVOICE"), Some(payload), Some(suggestion))
            if extraction_state.approvable =>
        {
            let country: Option<String> =
                sqlx::query_scalar("SELECT country_code FROM tenants WHERE id = $1")
                    .bind(tenant_id)
                    .fetch_optional(pool)
                    .await?;
            match country.as_deref() {
                Some("CI") => entry_proposal_json_for_pack_resolver(
                    payload,
                    suggestion,
                    CoreCountryCode::Ci,
                    extraction_provenance.as_ref(),
                    resolver,
                ),
                Some("TG") => entry_proposal_json_for_pack_resolver(
                    payload,
                    suggestion,
                    CoreCountryCode::Tg,
                    extraction_provenance.as_ref(),
                    resolver,
                ),
                Some("SN") => entry_proposal_json_for_pack_resolver(
                    payload,
                    suggestion,
                    CoreCountryCode::Sn,
                    extraction_provenance.as_ref(),
                    resolver,
                ),
                _ => None,
            }
        }
        _ => None,
    };
    let entry_proposal = if extraction_state.approvable {
        entry_proposal
    } else {
        Some(refused_proposal_json(
            extraction_state
                .error
                .as_deref()
                .unwrap_or("extraction invalide"),
        ))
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
    let blocked = sqlx::query(
        "SELECT id, status FROM proposal_blocked_cases \
         WHERE tenant_id = $1 AND document_id = $2 \
         ORDER BY created_at DESC, id DESC LIMIT 1",
    )
    .bind(tenant_id)
    .bind(document_id)
    .fetch_optional(pool)
    .await?;
    let (blocked_case_id, blocked_status) = match blocked {
        Some(row) => (
            Some(row.try_get::<String, _>("id")?),
            Some(row.try_get::<String, _>("status")?),
        ),
        None => (None, None),
    };
    let statement_lines_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM statement_lines WHERE tenant_id = $1 AND document_id = $2",
    )
    .bind(tenant_id)
    .bind(document_id)
    .fetch_one(pool)
    .await?;
    let ingestion_steps = load_ingestion_steps(pool, tenant_id, document_id).await?;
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
        extraction_state,
        imputation_suggestion,
        entry_proposal,
        confidence_bp,
        entry_id,
        entry_status,
        hitl_task_id,
        blocked_case_id,
        blocked_status,
        statement_lines_count,
        ingestion_steps,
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
            "extraction_state": view.extraction_state.to_json(),
            "imputation_suggestion": view.imputation_suggestion,
            "entry_proposal": view.entry_proposal,
            "confidence_bp": view.confidence_bp,
            "entry_id": view.entry_id,
            "entry_status": view.entry_status,
            "hitl_task_id": view.hitl_task_id,
            "blocked_case_id": view.blocked_case_id,
            "blocked_status": view.blocked_status,
            "entry_deferred_reason": entry_deferred_reason(view),
            "statement_lines_count": view.statement_lines_count,
            "ingestion_steps": view.ingestion_steps.iter().map(|step| json!({
                "step": step.step,
                "status": step.status,
                "attempt": step.attempt,
                "error_message": step.error_message,
                "next_retry_at": step.next_retry_at,
                "started_at": step.started_at,
                "finished_at": step.finished_at,
                "updated_at": step.updated_at,
            })).collect::<Vec<_>>(),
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
    // v2 (#113) : lignes du normalisé, lues comme v2 ; null =
    // refus explicite ci-dessous, jamais valeur fabriquée.
    let v2_lines;
    let lines = if is_v2_payload(payload) {
        v2_lines = payload["normalized"]["extraction"]["statement"]["lines"].clone();
        v2_lines
            .as_array()
            .ok_or_else(|| "statement extraction has no lines".to_owned())?
    } else {
        payload["lines"]
            .as_array()
            .ok_or_else(|| "statement extraction has no lines".to_owned())?
    };
    // Collection indispensable v2 absente/illisible (#150
    // revue) : le chemin relevé saute l'étape d'écriture, le
    // garde doit donc être ici, avant toute persistance de ligne
    // ou suggestion de rapprochement. Échec fermé, chemin et
    // motif conservés. Le refus repose uniquement sur les
    // statuts ABSENT/UNREADABLE : un relevé sans mouvement
    // (lignes vides, soldes égaux, rien d'illisible) reste
    // légitime et passe.
    if is_v2_payload(payload) {
        if let Some(flags) = payload["normalized"]["validation"]["flags"].as_array() {
            if let Some(flag) = flags.iter().find(|flag| {
                matches!(
                    flag["code"].as_str(),
                    Some("MISSING_VALUE" | "UNREADABLE_VALUE")
                ) && matches!(
                    flag["field_path"].as_str(),
                    Some("statement.lines" | "quality.field_confidence")
                )
            }) {
                return Err(format!(
                    "statement collection unavailable: {}:{}",
                    flag["code"].as_str().unwrap_or_default(),
                    flag["field_path"].as_str().unwrap_or_default()
                ));
            }
        }
    }
    // v2 (#138) : les refus de solde v1 sont restaurés. Le
    // normaliseur signale clôture/intermédiaire incohérents ;
    // échec métier avant toute ligne ou suggestion, montants
    // inchangés.
    if is_v2_payload(payload) {
        let validation = &payload["normalized"]["validation"];
        let inconsistent = validation["statement_balance_check"] == "INCONSISTENT"
            || validation["flags"].as_array().is_some_and(|flags| {
                flags.iter().any(|flag| {
                    matches!(
                        flag["code"].as_str(),
                        Some(
                            "STATEMENT_BALANCE_INCONSISTENT"
                                | "STATEMENT_RUNNING_BALANCE_INCONSISTENT"
                        )
                    )
                })
            });
        if inconsistent {
            return Err("statement balance is inconsistent".to_owned());
        }
    }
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
    // Suggestion 1:1 (#114) dans la même transaction : ligne et
    // suggestion sont persistées atomiquement, la ligne passe
    // SUGGESTED sans être rapprochée (confirmation humaine requise).
    crate::reconciliation::generate_for_document_tx(&mut tx, tenant_id, document_id, now).await?;
    tx.commit()
        .await
        .map_err(|_| "statement lines could not be persisted".to_owned())?;
    Ok(())
}

/// Demande d'ingestion normalisée partagée (#176) : import manuel
/// (`UPLOAD`) et intake WhatsApp (`WHATSAPP`) passent par la même
/// persistance — sha256, idempotence `(tenant_id, sha256)`, fichier
/// sous `STORAGE_DIR/<tenant>/<sha256>`, `source_documents` et les
/// quatre lignes `ingestion_steps` dans une seule transaction.
pub(crate) struct IngestBytes<'a> {
    pub tenant_id: &'a str,
    pub channel: &'a str,
    pub bytes: &'a [u8],
    pub mime_type: &'a str,
    pub financial_account_id: Option<&'a str>,
    pub received_at: &'a str,
    /// Provenance optionnelle écrite dans la même transaction :
    /// `(actor, detail)` pour `DOCUMENT_RECEIVED` (#176). Jamais de
    /// secret dans le détail.
    pub audit: Option<(&'a str, Value)>,
    /// Quota optionnel `(maximum, reçu depuis)` (#176) : compté
    /// dans la transaction, sous le verrou de la ligne tenant,
    /// après le contrôle de doublon et avant toute écriture de
    /// fichier — un refus ne crée ni document ni fichier.
    pub quota: Option<(i64, &'a str)>,
}

pub(crate) enum IngestBytesOutcome {
    Created(String),
    /// Même `(tenant_id, sha256)` déjà présent, quel que soit son
    /// canal : aucun document, aucun fichier, aucun audit en plus,
    /// le canal existant n'est jamais modifié.
    Duplicate(String),
    QuotaExceeded,
}

async fn existing_document_id(
    pool: &AnyPool,
    tenant_id: &str,
    sha256: &str,
) -> Result<Option<String>, ApiError> {
    let existing =
        sqlx::query("SELECT id FROM source_documents WHERE tenant_id = $1 AND sha256 = $2")
            .bind(tenant_id)
            .bind(sha256)
            .fetch_optional(pool)
            .await?;
    existing
        .map(|row| row.try_get::<String, _>("id").map_err(ApiError::from))
        .transpose()
}

pub(crate) async fn ingest_bytes(
    ingestion: &Ingestion,
    pool: &AnyPool,
    request: IngestBytes<'_>,
) -> Result<IngestBytesOutcome, ApiError> {
    let sha256 = sha256_hex(request.bytes);
    if let Some(existing) = existing_document_id(pool, request.tenant_id, &sha256).await? {
        return Ok(IngestBytesOutcome::Duplicate(existing));
    }
    let document_id = Uuid::new_v4().to_string();
    let storage_uri = format!("{}/{sha256}", request.tenant_id);
    let storage_path = ingestion.storage_dir.join(request.tenant_id).join(&sha256);
    // Document + durable step rows (#107) in one transaction: a kill
    // after this commit always leaves a resumable document. The
    // tenant row lock serializes quota counting and insertion per
    // tenant (#176): two concurrent intakes cannot both pass the
    // quota, and a concurrent duplicate is re-read under the lock.
    let mut tx = pool.begin().await?;
    sqlx::query("UPDATE tenants SET id = id WHERE id = $1")
        .bind(request.tenant_id)
        .execute(&mut *tx)
        .await?;
    let duplicate: Option<String> =
        sqlx::query_scalar("SELECT id FROM source_documents WHERE tenant_id = $1 AND sha256 = $2")
            .bind(request.tenant_id)
            .bind(&sha256)
            .fetch_optional(&mut *tx)
            .await?;
    if let Some(existing) = duplicate {
        let _ = tx.rollback().await;
        return Ok(IngestBytesOutcome::Duplicate(existing));
    }
    if let Some((maximum, since)) = request.quota {
        let received: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM source_documents \
             WHERE tenant_id = $1 AND received_at >= $2",
        )
        .bind(request.tenant_id)
        .bind(since)
        .fetch_one(&mut *tx)
        .await?;
        if received >= maximum {
            let _ = tx.rollback().await;
            return Ok(IngestBytesOutcome::QuotaExceeded);
        }
    }
    if let Some(parent) = storage_path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|_| ApiError::internal())?;
    }
    if !storage_path.exists() {
        let temp_path = storage_path.with_extension(format!("tmp-{}", Uuid::new_v4().simple()));
        tokio::fs::write(&temp_path, request.bytes)
            .await
            .map_err(|_| ApiError::internal())?;
        if tokio::fs::rename(&temp_path, &storage_path).await.is_err() {
            let _ = tokio::fs::remove_file(&temp_path).await;
            // Un écrivain concurrent du même contenu a gagné la
            // course du fichier : le contenu est identique par
            // construction (nom = sha256), on continue si le
            // fichier est là, sinon erreur interne.
            if !storage_path.exists() {
                let _ = tx.rollback().await;
                return Err(ApiError::internal());
            }
        }
    }
    let inserted = sqlx::query(
        "INSERT INTO source_documents \
         (id, tenant_id, channel, storage_uri, sha256, mime_type, received_at, \
          doc_type, triage_status, complexity, mm_operator, error_message, \
          financial_account_id) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, NULL, 'RECEIVED', NULL, NULL, NULL, $8)",
    )
    .bind(&document_id)
    .bind(request.tenant_id)
    .bind(request.channel)
    .bind(&storage_uri)
    .bind(&sha256)
    .bind(request.mime_type)
    .bind(request.received_at)
    .bind(request.financial_account_id)
    .execute(&mut *tx)
    .await;
    if let Err(error) = inserted {
        let _ = tx.rollback().await;
        // Concurrent upload of the same bytes won the (tenant, sha256)
        // uniqueness: same answer as the sequential duplicate.
        if is_unique_violation(&error) {
            if let Some(existing) = existing_document_id(pool, request.tenant_id, &sha256).await? {
                return Ok(IngestBytesOutcome::Duplicate(existing));
            }
        }
        return Err(ApiError::internal());
    }
    for step in INGESTION_STEPS {
        sqlx::query(
            "INSERT INTO ingestion_steps \
             (tenant_id, document_id, step, status, attempt, created_at, updated_at) \
             VALUES ($1, $2, $3, 'PENDING', 0, $4, $4)",
        )
        .bind(request.tenant_id)
        .bind(&document_id)
        .bind(step)
        .bind(request.received_at)
        .execute(&mut *tx)
        .await
        .map_err(|_| ApiError::internal())?;
    }
    if let Some((actor, detail)) = &request.audit {
        write_audit_for_tenant(
            &mut tx,
            request.tenant_id,
            actor,
            "DOCUMENT_RECEIVED",
            "SOURCE_DOCUMENT",
            &document_id,
            detail.clone(),
        )
        .await?;
    }
    tx.commit().await?;
    Ok(IngestBytesOutcome::Created(document_id))
}

pub(crate) async fn upload_document(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<UploadQuery>,
    request: axum::http::Request<Body>,
) -> Result<impl IntoResponse, ApiError> {
    // Authentification d'abord (#164) : une session lecture seule
    // est refusée 403 même si l'ingestion n'est pas configurée.
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
    let ingestion = match state.ingestion() {
        Some(ingestion) => ingestion,
        None => {
            return Err(ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "ingestion not configured",
            ));
        }
    };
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
    let Some(_tenant) = load_tenant_settings(&state.pool, &tenant_id).await? else {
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
    let document_id = match ingest_bytes(
        &ingestion,
        &state.pool,
        IngestBytes {
            tenant_id: &tenant_id,
            channel: "UPLOAD",
            bytes: &uploaded.bytes,
            mime_type: &uploaded.mime_type,
            financial_account_id: uploaded.financial_account_id.as_deref(),
            received_at: &now_iso(),
            audit: None,
            quota: None,
        },
    )
    .await?
    {
        IngestBytesOutcome::Created(document_id) => document_id,
        IngestBytesOutcome::Duplicate(document_id) => {
            return Ok((
                StatusCode::CONFLICT,
                Json(json!({ "error": "duplicate document", "document_id": document_id })),
            ));
        }
        // Aucun quota sur l'import manuel : variante inatteignable.
        IngestBytesOutcome::QuotaExceeded => return Err(ApiError::internal()),
    };
    let command = IngestionCommand {
        tenant_id: tenant_id.clone(),
        document_id: document_id.clone(),
        actor: principal.actor_id.clone(),
        force: false,
        statement_account_id: None,
    };
    let mut entry_id = None;
    let mut entry_status = None;
    let mut hitl_task_id = None;
    let mut blocked_case_id = None;
    let mut pipeline_error = None;
    match process_document(&ingestion, &state.pool, &command).await {
        Ok(IngestionOutcome::Completed(Some(outcome))) => {
            entry_id = outcome.entry_id.clone();
            entry_status = Some(outcome.entry_status.clone());
            hitl_task_id = outcome.hitl_task_id.clone();
            blocked_case_id = outcome.blocked_case_id.clone();
            if let Some(task_id) = &outcome.hitl_task_id {
                state.notify_pending_hitl(&tenant_id, task_id);
            }
            if let Some(case_id) = &outcome.blocked_case_id {
                state.notify_pending_hitl(&tenant_id, case_id);
            }
        }
        Ok(IngestionOutcome::Completed(None)) => {}
        Ok(
            IngestionOutcome::InProgress
            | IngestionOutcome::Backoff { .. }
            | IngestionOutcome::AccountConflict,
        ) => {}
        Err(error) => {
            // Step failures are already persisted by process_document;
            // this covers failures before any step could be claimed.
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
            json!({ "entry_id": entry_id, "entry_status": entry_status, "hitl_task_id": hitl_task_id, "blocked_case_id": blocked_case_id, "error": pipeline_error }),
        )
        .await;
        let _ = tx.commit().await;
    }
    let view = load_document_view(
        &state.pool,
        &tenant_id,
        &document_id,
        state.country_pack_resolver().map(|r| &**r),
    )
    .await?
    .ok_or_else(ApiError::internal)?;
    Ok((StatusCode::CREATED, Json(document_json(&view))))
}

/// Normalized ingestion command (#107): upload, explicit resume and
/// the automatic scan all enqueue this same command; future
/// email/WhatsApp/API connectors will too, once they have persisted
/// the file and the `source_documents` row.
pub(crate) struct IngestionCommand {
    pub tenant_id: String,
    pub document_id: String,
    /// Audit actor (`reviewer-a`, `system:ingestion-resume`, ...).
    pub actor: String,
    /// Explicit relaunch: bypass the backoff (never a running step).
    pub force: bool,
    /// Statement account supplied by an explicit resume (#107): only
    /// ever persisted atomically with claiming the STATEMENT_LINES
    /// step, and never over existing statement lines.
    pub statement_account_id: Option<String>,
}

pub(crate) enum IngestionOutcome {
    /// Pipeline reached a terminal state for now (entry produced,
    /// deferred/refused, ignored, statement lines persisted).
    Completed(Option<EntryStageOutcome>),
    /// Another caller owns the current step.
    InProgress,
    /// A step failed earlier and its backoff has not elapsed.
    Backoff {
        step: String,
        next_retry_at: Option<String>,
    },
    /// A resume named a statement account that conflicts with the
    /// account already recorded (document or existing lines).
    AccountConflict,
}

struct StoredDocument {
    channel: String,
    storage_uri: String,
    sha256: String,
    mime_type: String,
    received_at: String,
    doc_type: Option<String>,
    triage_status: String,
    complexity: Option<String>,
    document_subtype: Option<String>,
    financial_account_id: Option<String>,
}

async fn load_stored_document(
    pool: &AnyPool,
    tenant_id: &str,
    document_id: &str,
) -> Result<Option<StoredDocument>, String> {
    let row = sqlx::query(
        "SELECT channel, storage_uri, sha256, mime_type, received_at, doc_type, \
         triage_status, complexity, document_subtype, financial_account_id FROM source_documents \
         WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(document_id)
    .fetch_optional(pool)
    .await
    .map_err(|_| "persistence operation failed".to_owned())?;
    row.map(|row| {
        Ok(StoredDocument {
            channel: row
                .try_get("channel")
                .map_err(|_| "persistence operation failed".to_owned())?,
            storage_uri: row
                .try_get("storage_uri")
                .map_err(|_| "persistence operation failed".to_owned())?,
            sha256: row
                .try_get("sha256")
                .map_err(|_| "persistence operation failed".to_owned())?,
            mime_type: row
                .try_get("mime_type")
                .map_err(|_| "persistence operation failed".to_owned())?,
            received_at: row
                .try_get("received_at")
                .map_err(|_| "persistence operation failed".to_owned())?,
            doc_type: row
                .try_get("doc_type")
                .map_err(|_| "persistence operation failed".to_owned())?,
            triage_status: row
                .try_get("triage_status")
                .map_err(|_| "persistence operation failed".to_owned())?,
            complexity: row
                .try_get("complexity")
                .map_err(|_| "persistence operation failed".to_owned())?,
            document_subtype: row
                .try_get("document_subtype")
                .map_err(|_| "persistence operation failed".to_owned())?,
            financial_account_id: row
                .try_get("financial_account_id")
                .map_err(|_| "persistence operation failed".to_owned())?,
        })
    })
    .transpose()
}

/// Read the stored file back (resume never needs a re-upload) and
/// verify it still matches the recorded hash.
async fn read_stored_file(
    ingestion: &Ingestion,
    document: &StoredDocument,
) -> Result<Vec<u8>, String> {
    // storage_uri is server-built (`<tenant>/<sha256>`), never user
    // input; refuse anything else before touching the filesystem.
    let mut parts = document.storage_uri.split('/');
    let (Some(_tenant), Some(file), None) = (parts.next(), parts.next(), parts.next()) else {
        return Err("stored document file is unavailable".to_owned());
    };
    if file != document.sha256 {
        return Err("stored document file is unavailable".to_owned());
    }
    let path = ingestion.storage_dir.join(&document.storage_uri);
    let bytes = tokio::fs::read(&path)
        .await
        .map_err(|_| "stored document file is unavailable".to_owned())?;
    if sha256_hex(&bytes) != document.sha256 {
        return Err("stored document file does not match its recorded hash".to_owned());
    }
    Ok(bytes)
}

fn document_input(
    command: &IngestionCommand,
    document: &StoredDocument,
    extraction_id: &str,
    country: CoreCountryCode,
    bytes: Vec<u8>,
) -> DocumentInput {
    DocumentInput {
        id: command.document_id.clone(),
        extraction_id: extraction_id.to_owned(),
        tenant_id: command.tenant_id.clone(),
        country_code: match country {
            CoreCountryCode::Ci => ai_pipeline::CountryCode::Ci,
            CoreCountryCode::Tg => ai_pipeline::CountryCode::Tg,
            CoreCountryCode::Sn => ai_pipeline::CountryCode::Sn,
        },
        channel: match document.channel.as_str() {
            "WHATSAPP" => ai_pipeline::DocumentChannel::Whatsapp,
            "EMAIL" => ai_pipeline::DocumentChannel::Email,
            _ => ai_pipeline::DocumentChannel::Upload,
        },
        storage_uri: document.storage_uri.clone(),
        sha256: document.sha256.clone(),
        mime_type: document.mime_type.clone(),
        received_at: document.received_at.clone(),
        processed_at: now_iso(),
        today: today_iso(),
        pages: vec![bytes],
    }
}

struct PersistedExtraction {
    id: String,
    payload: Value,
    confidence_bp: u16,
}

async fn load_persisted_extraction(
    pool: &AnyPool,
    tenant_id: &str,
    document_id: &str,
) -> Result<Option<PersistedExtraction>, String> {
    let row = sqlx::query(
        "SELECT e.id, e.payload_json, e.schema_version, e.confidence_bp, n.normalized_json \
         FROM extractions e LEFT JOIN extraction_normalized_v2 n \
           ON n.tenant_id = e.tenant_id AND n.extraction_id = e.id \
         WHERE e.tenant_id = $1 AND e.document_id = $2 \
         ORDER BY e.created_at DESC, e.id DESC LIMIT 1",
    )
    .bind(tenant_id)
    .bind(document_id)
    .fetch_optional(pool)
    .await
    .map_err(|_| "persistence operation failed".to_owned())?;
    let Some(row) = row else {
        return Ok(None);
    };
    let payload_json: String = row
        .try_get("payload_json")
        .map_err(|_| "persistence operation failed".to_owned())?;
    let confidence_bp: Option<i32> = row
        .try_get("confidence_bp")
        .map_err(|_| "persistence operation failed".to_owned())?;
    let raw: Value = serde_json::from_str(&payload_json)
        .map_err(|_| "persisted extraction is unreadable".to_owned())?;
    let normalized = row
        .try_get::<Option<String>, _>("normalized_json")
        .map_err(|_| "persistence operation failed".to_owned())?
        .map(|json| serde_json::from_str::<Value>(&json))
        .transpose()
        .map_err(|_| "persisted extraction is unreadable".to_owned())?;
    let schema_version: String = row
        .try_get("schema_version")
        .map_err(|_| "persistence operation failed".to_owned())?;
    if schema_version == "2" && normalized.is_none() {
        return Err("persisted extraction v2 without normalized record".to_owned());
    }
    Ok(Some(PersistedExtraction {
        id: row
            .try_get("id")
            .map_err(|_| "persistence operation failed".to_owned())?,
        payload: consumer_payload(&schema_version, &raw, normalized.as_ref()),
        confidence_bp: u16::try_from(confidence_bp.unwrap_or(0)).unwrap_or(0),
    }))
}

/// Entry already produced for this document (initial proposal, or any
/// entry referencing the document): the ENTRY step must not run again,
/// whatever its recorded state (interruption after the entry commit,
/// HITL rejection, correction...).
async fn existing_entry_outcome(
    pool: &AnyPool,
    tenant_id: &str,
    document_id: &str,
) -> Result<Option<EntryStageOutcome>, String> {
    let row = sqlx::query(
        "SELECT e.id AS entry_id, e.status AS entry_status, t.id AS task_id \
         FROM journal_entries e \
         LEFT JOIN hitl_tasks t ON t.tenant_id = e.tenant_id AND t.entry_id = e.id \
         WHERE e.tenant_id = $1 AND e.document_id = $2 \
         ORDER BY e.created_at, e.id LIMIT 1",
    )
    .bind(tenant_id)
    .bind(document_id)
    .fetch_optional(pool)
    .await
    .map_err(|_| "persistence operation failed".to_owned())?;
    if let Some(row) = row {
        return Ok(Some(EntryStageOutcome {
            entry_id: Some(
                row.try_get("entry_id")
                    .map_err(|_| "persistence operation failed".to_owned())?,
            ),
            entry_status: row
                .try_get("entry_status")
                .map_err(|_| "persistence operation failed".to_owned())?,
            hitl_task_id: row
                .try_get("task_id")
                .map_err(|_| "persistence operation failed".to_owned())?,
            blocked_case_id: None,
        }));
    }
    // Dossier BLOCKED (#105) : l'étape ENTRY a abouti à un tri, elle
    // ne doit pas rejouer toute seule ; seul le rejeu explicite relance
    // l'évaluation.
    let blocked = sqlx::query(
        "SELECT id, status, linked_entry_id, linked_task_id \
         FROM proposal_blocked_cases \
         WHERE tenant_id = $1 AND document_id = $2 \
         ORDER BY created_at, id LIMIT 1",
    )
    .bind(tenant_id)
    .bind(document_id)
    .fetch_optional(pool)
    .await
    .map_err(|_| "persistence operation failed".to_owned())?;
    blocked
        .map(|row| {
            let status: String = row
                .try_get("status")
                .map_err(|_| "persistence operation failed".to_owned())?;
            Ok(EntryStageOutcome {
                entry_id: row
                    .try_get("linked_entry_id")
                    .map_err(|_| "persistence operation failed".to_owned())?,
                entry_status: if status == "RESOLVED" {
                    "PENDING_HITL".to_owned()
                } else {
                    status
                },
                hitl_task_id: row
                    .try_get("linked_task_id")
                    .map_err(|_| "persistence operation failed".to_owned())?,
                blocked_case_id: Some(
                    row.try_get("id")
                        .map_err(|_| "persistence operation failed".to_owned())?,
                ),
            })
        })
        .transpose()
}

async fn clear_document_error(
    pool: &AnyPool,
    tenant_id: &str,
    document_id: &str,
) -> Result<(), String> {
    sqlx::query(
        "UPDATE source_documents SET error_message = NULL \
         WHERE tenant_id = $1 AND id = $2 AND error_message IS NOT NULL",
    )
    .bind(tenant_id)
    .bind(document_id)
    .execute(pool)
    .await
    .map_err(|_| "persistence operation failed".to_owned())?;
    Ok(())
}

/// Run (or resume) the pipeline for one persisted document:
/// triage -> extraction -> statement lines / entry stage, persisting
/// and auditing each step transition. Steps already `SUCCEEDED` (or
/// whose artifact already exists) are never re-run, so a relaunch, a
/// duplicate upload, a restart or a retry after a provider error
/// converges on one extraction, one proposal, one HITL task and one
/// entry. Returns `Err(message)` when a step failed: the failure is
/// already persisted (`FAILED` + backoff + document `ERROR`).
pub(crate) async fn process_document(
    ingestion: &Ingestion,
    pool: &AnyPool,
    command: &IngestionCommand,
) -> Result<IngestionOutcome, String> {
    let tenant_id = command.tenant_id.as_str();
    let document_id = command.document_id.as_str();
    let actor = command.actor.as_str();
    let mut document = load_stored_document(pool, tenant_id, document_id)
        .await?
        .ok_or_else(|| "document not found".to_owned())?;
    let tenant = load_tenant_settings(pool, tenant_id)
        .await
        .map_err(|_| "persistence operation failed".to_owned())?
        .ok_or_else(|| "tenant not registered".to_owned())?;
    ensure_ingestion_steps(pool, tenant_id, document_id).await?;

    // --- Triage -------------------------------------------------------
    if document.triage_status == "IGNORED" {
        finish_step(
            pool,
            tenant_id,
            document_id,
            STEP_TRIAGE,
            "SUCCEEDED",
            None,
            actor,
        )
        .await?;
        for step in [STEP_EXTRACTION, STEP_STATEMENT_LINES, STEP_ENTRY] {
            finish_step(pool, tenant_id, document_id, step, "SKIPPED", None, actor).await?;
        }
        clear_document_error(pool, tenant_id, document_id).await?;
        return Ok(IngestionOutcome::Completed(None));
    }
    let triage_done = document.triage_status == "ACCEPTED"
        && document.doc_type.is_some()
        && document.complexity.is_some();
    if triage_done {
        finish_step(
            pool,
            tenant_id,
            document_id,
            STEP_TRIAGE,
            "SUCCEEDED",
            None,
            actor,
        )
        .await?;
    } else {
        let attempt = match claim_step(
            pool,
            tenant_id,
            document_id,
            STEP_TRIAGE,
            actor,
            command.force,
        )
        .await?
        {
            StepClaim::Claimed(attempt) => attempt,
            StepClaim::Running => return Ok(IngestionOutcome::InProgress),
            StepClaim::Backoff(next_retry_at) => {
                return Ok(IngestionOutcome::Backoff {
                    step: STEP_TRIAGE.to_owned(),
                    next_retry_at,
                })
            }
            StepClaim::Done => {
                // Another caller finished triage between our load and
                // the claim: re-read and continue from persisted state.
                document = load_stored_document(pool, tenant_id, document_id)
                    .await?
                    .ok_or_else(|| "document not found".to_owned())?;
                if document.triage_status == "IGNORED" {
                    for step in [STEP_EXTRACTION, STEP_STATEMENT_LINES, STEP_ENTRY] {
                        finish_step(pool, tenant_id, document_id, step, "SKIPPED", None, actor)
                            .await?;
                    }
                    clear_document_error(pool, tenant_id, document_id).await?;
                    return Ok(IngestionOutcome::Completed(None));
                }
                if !(document.triage_status == "ACCEPTED"
                    && document.doc_type.is_some()
                    && document.complexity.is_some())
                {
                    return Ok(IngestionOutcome::InProgress);
                }
                // Fall through to extraction with the reloaded document.
                return process_after_triage(ingestion, pool, command, &tenant, document).await;
            }
        };
        let bytes = match read_stored_file(ingestion, &document).await {
            Ok(bytes) => bytes,
            Err(message) => {
                fail_step(
                    pool,
                    tenant_id,
                    document_id,
                    STEP_TRIAGE,
                    attempt,
                    &message,
                    actor,
                )
                .await?;
                return Err(message);
            }
        };
        let triage_extraction_id = Uuid::new_v4().to_string();
        let input = document_input(
            command,
            &document,
            &triage_extraction_id,
            tenant.country,
            bytes,
        );
        let jev = ingestion.jev.clone();
        let triage = match spawn_blocking(move || DocumentTriage::new(jev).triage(&input)).await {
            Ok(Ok(triage)) => triage,
            Ok(Err(error)) => {
                let message = pipeline_error_message(&error);
                fail_step(
                    pool,
                    tenant_id,
                    document_id,
                    STEP_TRIAGE,
                    attempt,
                    &message,
                    actor,
                )
                .await?;
                return Err(message);
            }
            Err(_) => {
                let message = "pipeline task failed".to_owned();
                fail_step(
                    pool,
                    tenant_id,
                    document_id,
                    STEP_TRIAGE,
                    attempt,
                    &message,
                    actor,
                )
                .await?;
                return Err(message);
            }
        };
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
        if triage.is_accounting_document && (document_type.is_none() || complexity.is_none()) {
            let message = "invalid triage response".to_owned();
            fail_step(
                pool,
                tenant_id,
                document_id,
                STEP_TRIAGE,
                attempt,
                &message,
                actor,
            )
            .await?;
            return Err(message);
        }
        // Triage result + step transition + audit, one transaction.
        let now = now_iso();
        let mut tx = pool
            .begin()
            .await
            .map_err(|_| "persistence operation failed".to_owned())?;
        sqlx::query(
            "UPDATE source_documents SET triage_status = $1, doc_type = $2, complexity = $3, document_subtype = $6 \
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
        .bind(triage.document_subtype.as_deref())
        .execute(&mut *tx)
        .await
        .map_err(|_| "persistence operation failed".to_owned())?;
        sqlx::query(
            "UPDATE ingestion_steps SET status = 'SUCCEEDED', error_message = NULL, \
             next_retry_at = NULL, finished_at = $1, updated_at = $1 \
             WHERE tenant_id = $2 AND document_id = $3 AND step = $4 AND attempt = $5",
        )
        .bind(&now)
        .bind(tenant_id)
        .bind(document_id)
        .bind(STEP_TRIAGE)
        .bind(attempt)
        .execute(&mut *tx)
        .await
        .map_err(|_| "persistence operation failed".to_owned())?;
        audit_step_transition(
            &mut tx,
            tenant_id,
            document_id,
            actor,
            STEP_TRIAGE,
            "SUCCEEDED",
            attempt,
            None,
            None,
        )
        .await
        .map_err(|_| "persistence operation failed".to_owned())?;
        tx.commit()
            .await
            .map_err(|_| "persistence operation failed".to_owned())?;
        if !triage.is_accounting_document {
            for step in [STEP_EXTRACTION, STEP_STATEMENT_LINES, STEP_ENTRY] {
                finish_step(pool, tenant_id, document_id, step, "SKIPPED", None, actor).await?;
            }
            clear_document_error(pool, tenant_id, document_id).await?;
            return Ok(IngestionOutcome::Completed(None));
        }
        document = load_stored_document(pool, tenant_id, document_id)
            .await?
            .ok_or_else(|| "document not found".to_owned())?;
    }
    process_after_triage(ingestion, pool, command, &tenant, document).await
}

/// Extraction -> statement lines / entry stage, from persisted triage.
async fn process_after_triage(
    ingestion: &Ingestion,
    pool: &AnyPool,
    command: &IngestionCommand,
    tenant: &TenantSettings,
    document: StoredDocument,
) -> Result<IngestionOutcome, String> {
    let tenant_id = command.tenant_id.as_str();
    let document_id = command.document_id.as_str();
    let actor = command.actor.as_str();
    let document_type = document
        .doc_type
        .clone()
        .ok_or_else(|| "invalid triage response".to_owned())?;

    // --- Extraction ---------------------------------------------------
    let extraction = match load_persisted_extraction(pool, tenant_id, document_id).await? {
        Some(existing) => {
            finish_step(
                pool,
                tenant_id,
                document_id,
                STEP_EXTRACTION,
                "SUCCEEDED",
                None,
                actor,
            )
            .await?;
            existing
        }
        None => {
            let attempt = match claim_step(
                pool,
                tenant_id,
                document_id,
                STEP_EXTRACTION,
                actor,
                command.force,
            )
            .await?
            {
                StepClaim::Claimed(attempt) => attempt,
                StepClaim::Running => return Ok(IngestionOutcome::InProgress),
                StepClaim::Backoff(next_retry_at) => {
                    return Ok(IngestionOutcome::Backoff {
                        step: STEP_EXTRACTION.to_owned(),
                        next_retry_at,
                    })
                }
                StepClaim::Done => {
                    // Finished concurrently: reuse the winner's row.
                    return match load_persisted_extraction(pool, tenant_id, document_id).await? {
                        Some(existing) => {
                            process_after_extraction(
                                ingestion,
                                pool,
                                command,
                                tenant,
                                &document,
                                &document_type,
                                existing,
                            )
                            .await
                        }
                        None => Ok(IngestionOutcome::InProgress),
                    };
                }
            };
            let extraction_id = Uuid::new_v4().to_string();
            let bytes = match read_stored_file(ingestion, &document).await {
                Ok(bytes) => bytes,
                Err(message) => {
                    fail_step(
                        pool,
                        tenant_id,
                        document_id,
                        STEP_EXTRACTION,
                        attempt,
                        &message,
                        actor,
                    )
                    .await?;
                    return Err(message);
                }
            };
            let input = document_input(command, &document, &extraction_id, tenant.country, bytes);
            let pipeline_type = match document_type.as_str() {
                "PURCHASE_INVOICE" => ai_pipeline::DocumentType::PurchaseInvoice,
                "SALES_INVOICE" => ai_pipeline::DocumentType::SalesInvoice,
                "BANK_STATEMENT" => ai_pipeline::DocumentType::BankStatement,
                _ => ai_pipeline::DocumentType::MobileMoneyStatement,
            };
            let pipeline_complexity = match document.complexity.as_deref() {
                Some("COMPLEX") => ai_pipeline::DocumentComplexity::Complex,
                _ => ai_pipeline::DocumentComplexity::Simple,
            };
            // Provenance pack (#110/#113) : pack explicitement
            // affecté au pays du tenant, résolu avant l'extraction
            // v2 (la normalisation le lit) et tamponné à l'insertion.
            let resolver = match ingestion.resolver() {
                Some(resolver) => resolver,
                None => {
                    let message = "country pack unavailable".to_owned();
                    fail_step(
                        pool,
                        tenant_id,
                        document_id,
                        STEP_EXTRACTION,
                        attempt,
                        &message,
                        actor,
                    )
                    .await?;
                    return Err(message);
                }
            };
            let pack = match resolver.explicit_pack(tenant.country) {
                Ok(pack) => pack.clone(),
                Err(_) => {
                    let message = "country pack unavailable".to_owned();
                    fail_step(
                        pool,
                        tenant_id,
                        document_id,
                        STEP_EXTRACTION,
                        attempt,
                        &message,
                        actor,
                    )
                    .await?;
                    return Err(message);
                }
            };
            let provenance = pack.provenance();
            let gemini = ingestion.gemini.clone();
            let version = ingestion.extraction_version;
            let triage_subtype = document.document_subtype.clone();
            let extracted = spawn_blocking(move || match version {
                ExtractionVersion::V1 => OcrExtractor::new(gemini)
                    .extract(&input, pipeline_type, pipeline_complexity)
                    .map(|(model, payload, confidence)| (model, payload, None, confidence)),
                ExtractionVersion::V2 => {
                    // Sélection explicite du sous-type, un seul appel
                    // OCR, aucun repli v1 si v2 échoue (#113).
                    let subtype =
                        select_document_subtype_v2(pipeline_type, triage_subtype.as_deref())?;
                    OcrExtractor::new(gemini)
                        .extract_v2(&input, pipeline_type, pipeline_complexity, subtype, &pack)
                        .map(|(model, payload, normalized, confidence)| {
                            (model, payload, Some(normalized), confidence)
                        })
                }
            })
            .await;
            let (model, payload, normalized, confidence_bp) = match extracted {
                Ok(Ok(result)) => result,
                Ok(Err(error)) => {
                    let message = pipeline_error_message(&error);
                    fail_step(
                        pool,
                        tenant_id,
                        document_id,
                        STEP_EXTRACTION,
                        attempt,
                        &message,
                        actor,
                    )
                    .await?;
                    return Err(message);
                }
                Err(_) => {
                    let message = "pipeline task failed".to_owned();
                    fail_step(
                        pool,
                        tenant_id,
                        document_id,
                        STEP_EXTRACTION,
                        attempt,
                        &message,
                        actor,
                    )
                    .await?;
                    return Err(message);
                }
            };
            let model_name = ingestion.gemini.model_name(model);
            let payload_json = match serde_json::to_string(&payload) {
                Ok(payload_json) => payload_json,
                Err(_) => {
                    let message = "serialization failed".to_owned();
                    fail_step(
                        pool,
                        tenant_id,
                        document_id,
                        STEP_EXTRACTION,
                        attempt,
                        &message,
                        actor,
                    )
                    .await?;
                    return Err(message);
                }
            };
            let now = now_iso();
            let schema_version = if normalized.is_some() { "2" } else { "1" };
            let normalized_json = match normalized.as_ref().map(serde_json::to_string).transpose() {
                Ok(json) => json,
                Err(_) => {
                    let message = "serialization failed".to_owned();
                    fail_step(
                        pool,
                        tenant_id,
                        document_id,
                        STEP_EXTRACTION,
                        attempt,
                        &message,
                        actor,
                    )
                    .await?;
                    return Err(message);
                }
            };
            // Brut + normalisé dans une transaction : jamais l'un
            // sans l'autre, reprise sans doublon (#107/#113).
            let inserted = async {
                let mut tx = pool.begin().await?;
                sqlx::query(
                    "INSERT INTO extractions \
                     (id, tenant_id, document_id, model, schema_version, payload_json, confidence_bp, created_at, \
                      pack_id, pack_version, content_hash) \
                     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
                )
                .bind(&extraction_id)
                .bind(tenant_id)
                .bind(document_id)
                .bind(model_name)
                .bind(schema_version)
                .bind(&payload_json)
                .bind(i32::from(confidence_bp))
                .bind(&now)
                .bind(&provenance.pack_id)
                .bind(&provenance.pack_version)
                .bind(&provenance.content_hash)
                .execute(&mut *tx)
                .await?;
                if let (Some(normalized), Some(normalized_json)) =
                    (normalized.as_ref(), normalized_json.as_ref())
                {
                    let fragment = &normalized.extraction_v2_pack_provenance;
                    sqlx::query(
                        "INSERT INTO extraction_normalized_v2 \
                         (extraction_id, tenant_id, record_schema_version, normalized_json, \
                          fragment_pack_id, fragment_pack_version, fragment_content_hash, created_at) \
                         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
                    )
                    .bind(&extraction_id)
                    .bind(tenant_id)
                    .bind(&normalized.record_schema_version)
                    .bind(normalized_json)
                    .bind(&fragment.pack_id)
                    .bind(&fragment.pack_version)
                    .bind(&fragment.content_hash)
                    .bind(&now)
                    .execute(&mut *tx)
                    .await?;
                }
                tx.commit().await
            }
            .await;
            match inserted {
                Ok(_) => {
                    finish_step(
                        pool,
                        tenant_id,
                        document_id,
                        STEP_EXTRACTION,
                        "SUCCEEDED",
                        Some(attempt),
                        actor,
                    )
                    .await?;
                    PersistedExtraction {
                        id: extraction_id,
                        payload: consumer_payload(
                            schema_version,
                            &payload,
                            normalized_json
                                .as_deref()
                                .and_then(|json| serde_json::from_str::<Value>(json).ok())
                                .as_ref(),
                        ),
                        confidence_bp,
                    }
                }
                Err(error) if is_unique_violation(&error) => {
                    // Concurrent winner (unique index 0016): its
                    // extraction is canonical, ours is discarded.
                    finish_step(
                        pool,
                        tenant_id,
                        document_id,
                        STEP_EXTRACTION,
                        "SUCCEEDED",
                        Some(attempt),
                        actor,
                    )
                    .await?;
                    load_persisted_extraction(pool, tenant_id, document_id)
                        .await?
                        .ok_or_else(|| "persistence operation failed".to_owned())?
                }
                Err(_) => {
                    let message = "persistence operation failed".to_owned();
                    fail_step(
                        pool,
                        tenant_id,
                        document_id,
                        STEP_EXTRACTION,
                        attempt,
                        &message,
                        actor,
                    )
                    .await?;
                    return Err(message);
                }
            }
        }
    };

    process_after_extraction(
        ingestion,
        pool,
        command,
        tenant,
        &document,
        &document_type,
        extraction,
    )
    .await
}

/// Statement lines / entry stage, from a persisted extraction.
#[allow(clippy::too_many_arguments)]
async fn process_after_extraction(
    ingestion: &Ingestion,
    pool: &AnyPool,
    command: &IngestionCommand,
    tenant: &TenantSettings,
    document: &StoredDocument,
    document_type: &str,
    extraction: PersistedExtraction,
) -> Result<IngestionOutcome, String> {
    let tenant_id = command.tenant_id.as_str();
    let document_id = command.document_id.as_str();
    let actor = command.actor.as_str();
    if matches!(document_type, "BANK_STATEMENT" | "MOBILE_MONEY_STATEMENT") {
        finish_step(
            pool,
            tenant_id,
            document_id,
            STEP_ENTRY,
            "SKIPPED",
            None,
            actor,
        )
        .await?;
        let line_accounts: Vec<String> = sqlx::query_scalar(
            "SELECT DISTINCT financial_account_id FROM statement_lines \
             WHERE tenant_id = $1 AND document_id = $2",
        )
        .bind(tenant_id)
        .bind(document_id)
        .fetch_all(pool)
        .await
        .map_err(|_| "persistence operation failed".to_owned())?;
        if !line_accounts.is_empty() {
            // Lines already persisted (possibly by a legacy document
            // with no ingestion history): their account is
            // authoritative. Heal the document row to it, and refuse
            // a resume naming another account (#118 review).
            if line_accounts.len() == 1 {
                sqlx::query(
                    "UPDATE source_documents SET financial_account_id = $1 \
                     WHERE tenant_id = $2 AND id = $3 \
                       AND (financial_account_id IS NULL \
                            OR financial_account_id <> $1)",
                )
                .bind(&line_accounts[0])
                .bind(tenant_id)
                .bind(document_id)
                .execute(pool)
                .await
                .map_err(|_| "persistence operation failed".to_owned())?;
            }
            if let Some(requested) = command.statement_account_id.as_deref() {
                if !(line_accounts.len() == 1 && line_accounts[0] == requested) {
                    return Ok(IngestionOutcome::AccountConflict);
                }
            }
            // Relance sur lignes déjà persistées : génération 1:1
            // idempotente (#114), aucun doublon si la suggestion
            // existe déjà ou si la ligne a été rapprochée entre-temps.
            crate::reconciliation::generate_for_document(pool, tenant_id, document_id, &now_iso())
                .await?;
            finish_step(
                pool,
                tenant_id,
                document_id,
                STEP_STATEMENT_LINES,
                "SUCCEEDED",
                None,
                actor,
            )
            .await?;
            clear_document_error(pool, tenant_id, document_id).await?;
            return Ok(IngestionOutcome::Completed(None));
        }
        let (attempt, financial_account_id) = match claim_statement_step(
            pool,
            tenant_id,
            document_id,
            actor,
            command.force,
            command.statement_account_id.as_deref(),
        )
        .await?
        {
            StatementClaim::Claimed(attempt, account) => (attempt, account),
            StatementClaim::Running => return Ok(IngestionOutcome::InProgress),
            StatementClaim::Backoff(next_retry_at) => {
                return Ok(IngestionOutcome::Backoff {
                    step: STEP_STATEMENT_LINES.to_owned(),
                    next_retry_at,
                })
            }
            StatementClaim::Done => {
                clear_document_error(pool, tenant_id, document_id).await?;
                return Ok(IngestionOutcome::Completed(None));
            }
            StatementClaim::AccountConflict => {
                return Ok(IngestionOutcome::AccountConflict);
            }
        };
        let Some(financial_account_id) = financial_account_id.as_deref() else {
            let message = "statement upload requires financial_account_id".to_owned();
            fail_step(
                pool,
                tenant_id,
                document_id,
                STEP_STATEMENT_LINES,
                attempt,
                &message,
                actor,
            )
            .await?;
            return Err(message);
        };
        match insert_statement_lines(
            pool,
            tenant_id,
            document_id,
            financial_account_id,
            &extraction.payload,
            &now_iso(),
        )
        .await
        {
            Ok(()) => {
                finish_step(
                    pool,
                    tenant_id,
                    document_id,
                    STEP_STATEMENT_LINES,
                    "SUCCEEDED",
                    Some(attempt),
                    actor,
                )
                .await?;
                clear_document_error(pool, tenant_id, document_id).await?;
                Ok(IngestionOutcome::Completed(None))
            }
            Err(message) => {
                // Unique line index (0016): a concurrent resume won.
                let lines: i64 = sqlx::query_scalar(
                    "SELECT COUNT(*) FROM statement_lines \
                     WHERE tenant_id = $1 AND document_id = $2",
                )
                .bind(tenant_id)
                .bind(document_id)
                .fetch_one(pool)
                .await
                .map_err(|_| "persistence operation failed".to_owned())?;
                if lines > 0 {
                    crate::reconciliation::generate_for_document(
                        pool,
                        tenant_id,
                        document_id,
                        &now_iso(),
                    )
                    .await?;
                    finish_step(
                        pool,
                        tenant_id,
                        document_id,
                        STEP_STATEMENT_LINES,
                        "SUCCEEDED",
                        Some(attempt),
                        actor,
                    )
                    .await?;
                    clear_document_error(pool, tenant_id, document_id).await?;
                    return Ok(IngestionOutcome::Completed(None));
                }
                fail_step(
                    pool,
                    tenant_id,
                    document_id,
                    STEP_STATEMENT_LINES,
                    attempt,
                    &message,
                    actor,
                )
                .await?;
                Err(message)
            }
        }
    } else {
        if let Some(requested) = command.statement_account_id.as_deref() {
            if document.financial_account_id.as_deref() != Some(requested) {
                return Ok(IngestionOutcome::AccountConflict);
            }
        }
        finish_step(
            pool,
            tenant_id,
            document_id,
            STEP_STATEMENT_LINES,
            "SKIPPED",
            None,
            actor,
        )
        .await?;
        if let Some(existing) = existing_entry_outcome(pool, tenant_id, document_id).await? {
            finish_step(
                pool,
                tenant_id,
                document_id,
                STEP_ENTRY,
                "SUCCEEDED",
                None,
                actor,
            )
            .await?;
            clear_document_error(pool, tenant_id, document_id).await?;
            return Ok(IngestionOutcome::Completed(Some(existing)));
        }
        let attempt = match claim_step(
            pool,
            tenant_id,
            document_id,
            STEP_ENTRY,
            actor,
            command.force,
        )
        .await?
        {
            StepClaim::Claimed(attempt) => attempt,
            StepClaim::Running => return Ok(IngestionOutcome::InProgress),
            StepClaim::Backoff(next_retry_at) => {
                return Ok(IngestionOutcome::Backoff {
                    step: STEP_ENTRY.to_owned(),
                    next_retry_at,
                })
            }
            StepClaim::Done => {
                // Entry stage already terminal (proposal refused or
                // deferred): a resume must not re-run it.
                clear_document_error(pool, tenant_id, document_id).await?;
                return Ok(IngestionOutcome::Completed(
                    existing_entry_outcome(pool, tenant_id, document_id).await?,
                ));
            }
        };
        let outcome = ingestion
            .entry_stage
            .process(
                pool,
                tenant_id,
                document_id,
                &extraction.id,
                &extraction.payload,
                extraction.confidence_bp,
                tenant.country,
                tenant.settings,
                &now_iso(),
            )
            .await;
        match outcome {
            Ok(outcome) => {
                finish_step(
                    pool,
                    tenant_id,
                    document_id,
                    STEP_ENTRY,
                    "SUCCEEDED",
                    Some(attempt),
                    actor,
                )
                .await?;
                clear_document_error(pool, tenant_id, document_id).await?;
                Ok(IngestionOutcome::Completed(outcome))
            }
            Err(_) => {
                // The proposal marker (0014) may have been committed
                // by a concurrent caller before this error surfaced:
                // then the entry exists and the step is done.
                if let Some(existing) = existing_entry_outcome(pool, tenant_id, document_id).await?
                {
                    finish_step(
                        pool,
                        tenant_id,
                        document_id,
                        STEP_ENTRY,
                        "SUCCEEDED",
                        Some(attempt),
                        actor,
                    )
                    .await?;
                    clear_document_error(pool, tenant_id, document_id).await?;
                    return Ok(IngestionOutcome::Completed(Some(existing)));
                }
                let message = "entry stage failed".to_owned();
                fail_step(
                    pool,
                    tenant_id,
                    document_id,
                    STEP_ENTRY,
                    attempt,
                    &message,
                    actor,
                )
                .await?;
                Err(message)
            }
        }
    }
}

/// Automatic resume scan (#107): relaunch due documents (pending,
/// failed past their backoff, or stale `RUNNING` from a killed
/// process), oldest first, bounded per pass. Called at startup and
/// periodically by `main`; safe under concurrency because step claims
/// are atomic. Returns how many documents reached a terminal state.
pub async fn resume_pending_ingestions(state: &AppState) -> usize {
    let Some(ingestion) = state.ingestion() else {
        return 0;
    };
    let pool = state.pool.clone();
    let now = now_iso();
    let stale_cutoff = iso_offset_seconds(-i64::try_from(STALE_RUNNING_SECONDS).unwrap_or(900));
    // Select only documents whose FIRST unfinished step is executable
    // before applying the LIMIT: a document blocked on an earlier step
    // (backoff not elapsed, fresh RUNNING) must not consume a slot and
    // starve ready documents behind it (#118 review).
    let due = sqlx::query(
        "SELECT s.tenant_id, s.document_id FROM ingestion_steps s \
         WHERE ((s.status IN ('PENDING', 'FAILED') \
                AND (s.next_retry_at IS NULL OR s.next_retry_at <= $1)) \
            OR (s.status = 'RUNNING' AND (s.started_at IS NULL OR s.started_at <= $2))) \
           AND NOT EXISTS ( \
             SELECT 1 FROM ingestion_steps t \
             WHERE t.tenant_id = s.tenant_id AND t.document_id = s.document_id \
               AND t.status NOT IN ('SUCCEEDED', 'SKIPPED') \
               AND (CASE t.step WHEN 'TRIAGE' THEN 0 WHEN 'EXTRACTION' THEN 1 \
                        WHEN 'STATEMENT_LINES' THEN 2 WHEN 'ENTRY' THEN 3 ELSE 4 END) \
                 < (CASE s.step WHEN 'TRIAGE' THEN 0 WHEN 'EXTRACTION' THEN 1 \
                        WHEN 'STATEMENT_LINES' THEN 2 WHEN 'ENTRY' THEN 3 ELSE 4 END)) \
         GROUP BY s.tenant_id, s.document_id \
         ORDER BY MIN(s.updated_at) LIMIT 20",
    )
    .bind(&now)
    .bind(&stale_cutoff)
    .fetch_all(&pool)
    .await;
    let due = match due {
        Ok(due) => due,
        Err(error) => {
            eprintln!("warning: ingestion resume scan failed: {error}");
            return 0;
        }
    };
    let mut completed = 0;
    for row in due {
        let (Ok(tenant_id), Ok(document_id)) = (
            row.try_get::<String, _>("tenant_id"),
            row.try_get::<String, _>("document_id"),
        ) else {
            continue;
        };
        let command = IngestionCommand {
            tenant_id: tenant_id.clone(),
            document_id: document_id.clone(),
            actor: "system:ingestion-resume".to_owned(),
            force: false,
            statement_account_id: None,
        };
        match process_document(&ingestion, &pool, &command).await {
            Ok(IngestionOutcome::Completed(outcome)) => {
                completed += 1;
                if let Some(task_id) = outcome.and_then(|outcome| outcome.hitl_task_id) {
                    state.notify_pending_hitl(&tenant_id, &task_id);
                }
            }
            Ok(
                IngestionOutcome::InProgress
                | IngestionOutcome::Backoff { .. }
                | IngestionOutcome::AccountConflict,
            ) => {}
            Err(message) => {
                eprintln!("warning: ingestion resume failed for document {document_id}: {message}");
            }
        }
    }
    completed
}

#[derive(Deserialize)]
pub(crate) struct ResumeQuery {
    financial_account_id: Option<String>,
}

/// `POST /documents/:id/resume` (#107): relaunch an interrupted or
/// failed document from its stored file, without re-upload. Scope
/// `hitl` like upload. Bypasses the backoff, never a step another
/// caller is running (409). A statement whose financial account was
/// never persisted can receive it once via `?financial_account_id=`.
/// Answers 200 with the document view (status `ERROR` if the resumed
/// step failed again, with the new backoff in `ingestion_steps`).
pub(crate) async fn resume_document(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(document_id): Path<String>,
    Query(query): Query<ResumeQuery>,
) -> Result<impl IntoResponse, ApiError> {
    // Authentification d'abord (#164) : une session lecture seule
    // est refusée 403 même si l'ingestion n'est pas configurée.
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
    let ingestion = match state.ingestion() {
        Some(ingestion) => ingestion,
        None => {
            return Err(ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "ingestion not configured",
            ));
        }
    };
    let tenant_id = principal.tenant_id.clone();
    if load_document_view(
        &state.pool,
        &tenant_id,
        &document_id,
        state.country_pack_resolver().map(|r| &**r),
    )
    .await?
    .is_none()
    {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "document not found"));
    }
    if let Some(financial_account_id) = &query.financial_account_id {
        // Validate only; never write here. Initialization happens
        // atomically with claiming STATEMENT_LINES inside
        // process_document, only if that step is still to do and no
        // statement lines exist yet (#118 review).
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
    let command = IngestionCommand {
        tenant_id: tenant_id.clone(),
        document_id: document_id.clone(),
        actor: principal.actor_id.clone(),
        force: true,
        statement_account_id: query.financial_account_id.clone(),
    };
    let outcome = process_document(&ingestion, &state.pool, &command).await;
    let mut conflict_detail = json!({});
    let (status, pipeline_error) = match &outcome {
        Ok(IngestionOutcome::Completed(outcome)) => {
            if let Some(task_id) = outcome
                .as_ref()
                .and_then(|outcome| outcome.hitl_task_id.as_deref())
            {
                state.notify_pending_hitl(&tenant_id, task_id);
            }
            (StatusCode::OK, None)
        }
        Ok(IngestionOutcome::InProgress) => (StatusCode::CONFLICT, None),
        Ok(IngestionOutcome::Backoff {
            step,
            next_retry_at,
        }) => {
            conflict_detail = json!({ "step": step, "next_retry_at": next_retry_at });
            (StatusCode::CONFLICT, None)
        }
        Ok(IngestionOutcome::AccountConflict) => {
            conflict_detail = json!({ "reason": "statement_account_conflict" });
            (StatusCode::CONFLICT, None)
        }
        Err(message) => (StatusCode::OK, Some(message.clone())),
    };
    if let Ok(mut tx) = state.pool.begin().await {
        let _ = write_audit(
            &mut tx,
            &principal,
            "DOCUMENT_RESUME",
            "SOURCE_DOCUMENT",
            &document_id,
            json!({ "error": pipeline_error }),
        )
        .await;
        let _ = tx.commit().await;
    }
    let view = load_document_view(
        &state.pool,
        &tenant_id,
        &document_id,
        state.country_pack_resolver().map(|r| &**r),
    )
    .await?
    .ok_or_else(ApiError::internal)?;
    let body = document_json(&view);
    if status == StatusCode::CONFLICT {
        return Ok((
            status,
            Json(json!({
                "error": "ingestion already in progress",
                "detail": conflict_detail,
                "document": body["document"].clone(),
            })),
        ));
    }
    Ok((status, Json(body)))
}

pub(crate) async fn get_document(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(document_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    let view = load_document_view(
        &state.pool,
        &principal.tenant_id,
        &document_id,
        state.country_pack_resolver().map(|r| &**r),
    )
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
    fn backoff_grows_then_caps() {
        assert_eq!(backoff_seconds(1), 30);
        assert_eq!(backoff_seconds(2), 60);
        assert_eq!(backoff_seconds(3), 120);
        assert_eq!(backoff_seconds(7), 1_920);
        assert_eq!(backoff_seconds(8), 3_600);
        assert_eq!(backoff_seconds(100), 3_600);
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
        let proposal =
            entry_proposal_json_for_pack(&payload, &suggestion, CoreCountryCode::Ci, None)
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
        let proposal =
            entry_proposal_json_for_pack(&payload, &suggestion, CoreCountryCode::Tg, None)
                .expect("proposal computed");
        assert_eq!(proposal["status"], "PROPOSED");
        assert_eq!(proposal["lines"].as_array().map(|l| l.len()), Some(2));
        assert_eq!(proposal["total_vat_xof"], "0");
        assert_eq!(proposal["total_debit_xof"], "80000");
        assert_eq!(proposal["total_credit_xof"], "80000");
    }

    /// #182, matrice des champs facultatifs v2 : pénalités
    /// absentes/illisibles et montant TVA de ligne absent avec
    /// taux + total TVA lisibles proposent (334/4452/401,
    /// équilibré) ; chaque mutation indispensable refuse —
    /// total TTC absent, TVA de ligne sans taux ni total, total
    /// TVA absent malgré taux, taux absent malgré total (aucune
    /// TVA devinée), HT de ligne absent, collection `lines`
    /// absente. Le parcours HTTP complet est couvert par
    /// `tg_v2_optional_vat_amount_and_penalties_do_not_block`.
    #[test]
    fn v2_optional_fields_matrix() {
        fn payload() -> Value {
            json!({
                "extraction_schema_version": "2",
                "normalized": {
                    "extraction": {
                        "currency": "XOF",
                        "document": {"issue_date": "2026-01-05"},
                        "parties": {"supplier": {"legal_name": "Fournisseur fictif"}},
                        "lines": [{"line_ref": "L1", "description": "Fournitures fictives",
                                   "amount_ht": 75000, "vat_rate_printed_bp": 1800,
                                   "vat_amount": null, "airsi_rate_printed_bp": null,
                                   "amount_ttc": 88500}],
                        "totals": {"total_ht": 75000, "total_vat": 13500,
                                   "total_ttc": 88500, "penalties_xof": null},
                        "quality": {"flags": []}
                    },
                    "validation": {"flags": [
                        {"code": "MISSING_VALUE", "field_path": "lines[0].vat_amount"},
                        {"code": "MISSING_VALUE", "field_path": "totals.penalties_xof"}
                    ]}
                }
            })
        }
        let suggestion = json!({"output": {"decisions": [
            {"line_ref": "L1", "selected_account": "334", "candidate_rank": 1,
             "confidence_bp": 9900}
        ]}});
        let outcome = |payload: &Value| {
            build_entry_proposal(payload, &suggestion, CoreCountryCode::Tg)
                .expect("proposal computed")
                .0
        };

        // Cas complet #182 : proposé, équilibré, comptes exacts.
        match outcome(&payload()) {
            ProposalOutcome::Proposed(proposal) => {
                let accounts: Vec<&str> = proposal
                    .lines
                    .iter()
                    .map(|line| line.account_code.as_str())
                    .collect();
                assert_eq!(accounts, ["334", "4452", "401"]);
                assert_eq!(proposal.total_debit_xof, 88500);
                assert_eq!(proposal.total_credit_xof, 88500);
            }
            ProposalOutcome::Refused(refusals) => {
                panic!("champs facultatifs refusés : {refusals:?}")
            }
        }
        // Pénalités illisibles seules : jamais bloquantes.
        let mut unreadable_penalties = payload();
        unreadable_penalties["normalized"]["validation"]["flags"] = json!([
            {"code": "UNREADABLE_VALUE", "field_path": "totals.penalties_xof"}
        ]);
        assert!(matches!(
            outcome(&unreadable_penalties),
            ProposalOutcome::Proposed(_)
        ));

        // Mutations indispensables : refusées une à une.
        let mut no_ttc = payload();
        no_ttc["normalized"]["extraction"]["totals"]["total_ttc"] = Value::Null;
        no_ttc["normalized"]["validation"]["flags"]
            .as_array_mut()
            .unwrap()
            .push(json!({"code": "MISSING_VALUE", "field_path": "totals.total_ttc"}));
        let mut no_rate_no_total_vat = payload();
        no_rate_no_total_vat["normalized"]["extraction"]["lines"][0]["vat_rate_printed_bp"] =
            Value::Null;
        no_rate_no_total_vat["normalized"]["extraction"]["totals"]["total_vat"] = Value::Null;
        no_rate_no_total_vat["normalized"]["validation"]["flags"]
            .as_array_mut()
            .unwrap()
            .push(json!({"code": "MISSING_VALUE", "field_path": "totals.total_vat"}));
        let mut rate_no_total_vat = payload();
        rate_no_total_vat["normalized"]["extraction"]["totals"]["total_vat"] = Value::Null;
        rate_no_total_vat["normalized"]["validation"]["flags"]
            .as_array_mut()
            .unwrap()
            .push(json!({"code": "MISSING_VALUE", "field_path": "totals.total_vat"}));
        let mut total_vat_no_rate = payload();
        total_vat_no_rate["normalized"]["extraction"]["lines"][0]["vat_rate_printed_bp"] =
            Value::Null;
        let mut no_line_ht = payload();
        no_line_ht["normalized"]["extraction"]["lines"][0]["amount_ht"] = Value::Null;
        no_line_ht["normalized"]["validation"]["flags"]
            .as_array_mut()
            .unwrap()
            .push(json!({"code": "MISSING_VALUE", "field_path": "lines[0].amount_ht"}));
        let mut no_lines_collection = payload();
        no_lines_collection["normalized"]["validation"]["flags"]
            .as_array_mut()
            .unwrap()
            .push(json!({"code": "MISSING_VALUE", "field_path": "lines"}));
        for (name, mutated) in [
            ("total_ttc absent", no_ttc),
            ("ni taux ni total TVA", no_rate_no_total_vat),
            ("taux sans total TVA", rate_no_total_vat),
            ("total TVA sans taux", total_vat_no_rate),
            ("HT de ligne absent", no_line_ht),
            ("collection lines absente", no_lines_collection),
        ] {
            assert!(
                matches!(outcome(&mutated), ProposalOutcome::Refused(_)),
                "{name} doit rester refusé"
            );
        }
    }

    /// Facture fournisseur fictive Togo, sans TVA, datée du
    /// 31/12/2025 (#110) : avant la #120 elle passait à `PROPOSED` ;
    /// après, sans provenance, elle ne s'affichait plus car le pack
    /// tg-2026-v1 n'est effectif qu'à partir du 01/01/2026. Les
    /// valeurs attendues sont celles du moteur d'avant la #120
    /// (622 débit 80000, 401 crédit 80000, TVA 0), écrites en dur —
    /// pas recalculées par le résolveur des deux côtés.
    fn tg_2025_no_vat_invoice() -> (Value, Value) {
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
        let suggestion = json!({"output": {"decisions": [
            {"line_ref": "L1", "selected_account": "622", "candidate_rank": 1,
             "confidence_bp": 9000}
        ]}});
        (payload, suggestion)
    }

    #[test]
    fn historical_proposal_without_provenance_is_displayed_again() {
        let (payload, suggestion) = tg_2025_no_vat_invoice();
        // Ancienne ligne sans provenance : résultat d'avant la #120,
        // sans le pack courant ni son contrôle de période.
        let proposal =
            entry_proposal_json_for_pack(&payload, &suggestion, CoreCountryCode::Tg, None)
                .expect("historical proposal displayed");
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
        assert_eq!(proposal["refusals"].as_array().map(|r| r.len()), Some(0));
    }

    /// Test discriminant du gel historique (#110, revue #121) : le
    /// pack courant injecté a des règles DIFFÉRENTES des règles
    /// historiques (TVA TG mutée à 20 % au lieu de 18 %). Une ligne
    /// avec provenance, dans la période, est bien refusée par ce
    /// pack muté — la mutation est effective. La même facture
    /// 31/12/2025 SANS provenance doit pourtant garder le résultat
    /// d'avant la #120, calculé avec les règles figées : si
    /// l'affichage historique repassait par le pack courant, ce
    /// test échouerait. Valeurs attendues en dur (622 débit 80000,
    /// 4452 débit 14400 = 18 % de 80000, 401 crédit 94400), pas
    /// recalculées par le résolveur des deux côtés. Ce chemin
    /// d'affichage est celui des deux vues (document et détail
    /// HITL), couvertes en intégration par
    /// `historical_tg_proposal_without_provenance_shows_in_both_views`.
    #[test]
    fn historical_display_ignores_current_pack_rules() {
        use core_accounting::country_pack::ResolvedCountryPack;

        // Résolveur « futur » : même manifeste tg-2026-v1, mais
        // TG_VAT_STANDARD à 2000 bp dans le livre du pack courant.
        let embedded = CountryPackResolver::embedded().expect("embedded packs");
        let tg_pack = embedded
            .explicit_pack(CoreCountryCode::Tg)
            .expect("tg pack");
        let mut mutated_book = tg_pack.tax_rule_book().clone();
        for rule in &mut mutated_book.rules {
            if rule.id == "TG_VAT_STANDARD" {
                rule.rate_bp = Some(2000);
            }
        }
        let mutated_resolver = CountryPackResolver::from_packs(vec![ResolvedCountryPack::new(
            tg_pack.manifest().clone(),
            mutated_book,
        )
        .expect("mutated pack valid")])
        .expect("mutated resolver valid");

        // Facture TG avec TVA 18 % imprimée, datée du 31/12/2025.
        let payload = json!({
            "document_type": "PURCHASE_INVOICE", "currency": "XOF",
            "supplier": {"name": "Fournisseur fictif"},
            "document": {"number": "F-TG-2025-TVA", "issue_date": "2025-12-31"},
            "lines": [{"line_ref": "L1", "description": "Loyer", "amount_ht": 80000,
                       "vat_rate_printed_pct": 18, "vat_amount": 14400,
                       "amount_ttc": 94400}],
            "totals": {"total_ht": 80000, "total_vat": 14400, "total_ttc": 94400},
            "quality": {"flags": []}
        });
        let suggestion = json!({"output": {"decisions": [
            {"line_ref": "L1", "selected_account": "622", "candidate_rank": 1,
             "confidence_bp": 9000}
        ]}});

        // Sanité : avec provenance et dans la période, le pack muté
        // refuse le taux imprimé de 18 % (sa règle est à 20 %).
        let mut in_period = payload.clone();
        in_period["document"]["issue_date"] = json!("2026-01-05");
        let refused = entry_proposal_json_for_pack_with_resolver(
            &in_period,
            &suggestion,
            CoreCountryCode::Tg,
            Some(&tg_pack.provenance()),
            &mutated_resolver,
        )
        .expect("proposal computed with mutated pack");
        assert_eq!(refused["status"], "REFUSED");

        // Sans provenance : règles figées d'avant la #120, le pack
        // courant muté ne change rien.
        let proposal = entry_proposal_json_for_pack_with_resolver(
            &payload,
            &suggestion,
            CoreCountryCode::Tg,
            None,
            &mutated_resolver,
        )
        .expect("historical proposal displayed");
        assert_eq!(proposal["status"], "PROPOSED");
        assert_eq!(proposal["lines"].as_array().map(|l| l.len()), Some(3));
        assert_eq!(proposal["lines"][0]["account_code"], "622");
        assert_eq!(proposal["lines"][0]["side"], "DEBIT");
        assert_eq!(proposal["lines"][0]["amount_xof"], "80000");
        assert_eq!(proposal["lines"][1]["account_code"], "4452");
        assert_eq!(proposal["lines"][1]["side"], "DEBIT");
        assert_eq!(proposal["lines"][1]["amount_xof"], "14400");
        assert_eq!(proposal["lines"][1]["tax_rule_id"], "TG_VAT_STANDARD");
        assert_eq!(proposal["lines"][2]["account_code"], "401");
        assert_eq!(proposal["lines"][2]["side"], "CREDIT");
        assert_eq!(proposal["lines"][2]["amount_xof"], "94400");
        assert_eq!(proposal["total_ht_xof"], "80000");
        assert_eq!(proposal["total_vat_xof"], "14400");
        assert_eq!(proposal["total_ttc_xof"], "94400");
        assert_eq!(proposal["total_debit_xof"], "94400");
        assert_eq!(proposal["total_credit_xof"], "94400");

        // Et la facture fictive sans TVA du 31/12/2025 garde aussi
        // son résultat d'avant la #120 sous le pack muté.
        let (no_vat_payload, no_vat_suggestion) = tg_2025_no_vat_invoice();
        let proposal = entry_proposal_json_for_pack_with_resolver(
            &no_vat_payload,
            &no_vat_suggestion,
            CoreCountryCode::Tg,
            None,
            &mutated_resolver,
        )
        .expect("historical no-vat proposal displayed");
        assert_eq!(proposal["status"], "PROPOSED");
        assert_eq!(proposal["lines"][0]["account_code"], "622");
        assert_eq!(proposal["lines"][0]["amount_xof"], "80000");
        assert_eq!(proposal["lines"][1]["account_code"], "401");
        assert_eq!(proposal["lines"][1]["amount_xof"], "80000");
        assert_eq!(proposal["total_vat_xof"], "0");
        assert_eq!(proposal["total_ttc_xof"], "80000");
    }

    /// Provenance exacte du pack TG embarqué, telle qu'enregistrée
    /// sur une extraction/proposition nouvelle.
    fn embedded_tg_provenance() -> PackProvenance {
        CountryPackResolver::embedded()
            .expect("embedded packs")
            .explicit_pack(CoreCountryCode::Tg)
            .expect("tg pack")
            .provenance()
    }

    /// #111, fixtures d'ingestion : pack réel `tg-2026-v2`
    /// (reviewed, relecture seule) résolu par provenance exacte. Pour chaque nature — 61,
    /// 62, 63, autre achat, immobilisation — le compte TVA, le
    /// montant exact recalculé par le moteur (18 % de 100 000) et
    /// l'équilibre sont vérifiés sur la proposition d'ingestion.
    /// Sans provenance (historique figé), 61 reste en 4452.
    #[test]
    fn ingestion_fixtures_ventilate_vat_by_nature_with_tg_v2_pack() {
        use core_accounting::country_pack::{
            CountryPackManifest, ResolvedCountryPack, VatAccountMappingBook,
        };

        const TG_V2_MANIFEST: &str =
            include_str!("../../../country-packs/tg/tg-2026-v2/manifest.yaml");
        const TG_V2_TAX_RULES: &str =
            include_str!("../../../country-packs/tg/tg-2026-v2/tax_rules.yaml");
        const TG_V2_MAPPINGS: &str =
            include_str!("../../../country-packs/tg/tg-2026-v2/vat_account_mappings.yaml");
        let manifest = CountryPackManifest::from_yaml_with_file_contents(
            TG_V2_MANIFEST,
            [
                (
                    "country-packs/tg/tg-2026-v2/tax_rules.yaml",
                    TG_V2_TAX_RULES.as_bytes(),
                ),
                (
                    "country-packs/tg/tg-2026-v2/hitl_policies.yaml",
                    include_bytes!("../../../country-packs/tg/tg-2026-v2/hitl_policies.yaml")
                        as &[u8],
                ),
                (
                    "country-packs/tg/tg-2026-v2/journal_codes.yaml",
                    include_bytes!("../../../country-packs/tg/tg-2026-v2/journal_codes.yaml"),
                ),
                (
                    "country-packs/tg/tg-2026-v2/vat_account_mappings.yaml",
                    TG_V2_MAPPINGS.as_bytes(),
                ),
            ],
        )
        .expect("tg-2026-v2 manifest");
        assert_eq!(manifest.pack_id, "tg-2026-v2");
        let pack = ResolvedCountryPack::with_vat_mapping_book(
            manifest,
            TaxRuleBook::from_yaml(TG_V2_TAX_RULES).expect("tg v2 tax rules"),
            Some(VatAccountMappingBook::from_yaml(TG_V2_MAPPINGS).expect("tg v2 mappings")),
        )
        .expect("tg v2 pack");
        let provenance = pack.provenance();
        let resolver = CountryPackResolver::from_packs(vec![pack]).expect("resolver");

        for (purchase, vat_account) in [
            ("611", "4453"),
            ("622", "4454"),
            ("6324", "4454"),
            ("604", "4452"),
            ("2442", "4451"),
        ] {
            let payload = json!({
                "document_type": "PURCHASE_INVOICE", "currency": "XOF",
                "supplier": {"name": "Fournisseur fictif TG"},
                "document": {"number": "F-TG-VENTILATION", "issue_date": "2026-01-05"},
                "lines": [{"line_ref": "L1", "description": "Charge fictive",
                           "amount_ht": 100000, "vat_rate_printed_pct": 18,
                           "vat_amount": 18000, "amount_ttc": 118000}],
                "totals": {"total_ht": 100000, "total_vat": 18000, "total_ttc": 118000},
                "quality": {"flags": []}
            });
            let suggestion = json!({"output": {"decisions": [
                {"line_ref": "L1", "selected_account": purchase, "candidate_rank": 1,
                 "confidence_bp": 9500}
            ]}});
            let proposal = entry_proposal_json_for_pack_with_resolver(
                &payload,
                &suggestion,
                CoreCountryCode::Tg,
                Some(&provenance),
                &resolver,
            )
            .expect("proposal computed");
            assert_eq!(proposal["status"], "PROPOSED", "purchase {purchase}");
            assert_eq!(proposal["lines"][0]["account_code"], purchase);
            assert_eq!(proposal["lines"][0]["amount_xof"], "100000");
            assert_eq!(
                proposal["lines"][1]["account_code"], vat_account,
                "purchase {purchase}"
            );
            assert_eq!(proposal["lines"][1]["amount_xof"], "18000");
            assert_eq!(proposal["lines"][1]["tax_rule_id"], "TG_VAT_STANDARD");
            assert_eq!(proposal["lines"][2]["account_code"], "401");
            assert_eq!(proposal["lines"][2]["amount_xof"], "118000");
            assert_eq!(proposal["total_debit_xof"], "118000");
            assert_eq!(proposal["total_credit_xof"], "118000");
        }

        // Historique sans provenance : résultat figé d'avant la
        // ventilation, le pack v2 injecté ne le réinterprète pas.
        let payload = json!({
            "document_type": "PURCHASE_INVOICE", "currency": "XOF",
            "supplier": {"name": "Fournisseur fictif TG"},
            "document": {"number": "F-TG-ANCIENNE", "issue_date": "2025-12-31"},
            "lines": [{"line_ref": "L1", "description": "Transport fictif",
                       "amount_ht": 100000, "vat_rate_printed_pct": 18,
                       "vat_amount": 18000, "amount_ttc": 118000}],
            "totals": {"total_ht": 100000, "total_vat": 18000, "total_ttc": 118000},
            "quality": {"flags": []}
        });
        let suggestion = json!({"output": {"decisions": [
            {"line_ref": "L1", "selected_account": "611", "candidate_rank": 1,
             "confidence_bp": 9500}
        ]}});
        let proposal = entry_proposal_json_for_pack_with_resolver(
            &payload,
            &suggestion,
            CoreCountryCode::Tg,
            None,
            &resolver,
        )
        .expect("historical proposal displayed");
        assert_eq!(proposal["status"], "PROPOSED");
        assert_eq!(proposal["lines"][1]["account_code"], "4452");
        assert_eq!(proposal["lines"][1]["amount_xof"], "18000");
        assert_eq!(proposal["total_debit_xof"], "118000");
        assert_eq!(proposal["total_credit_xof"], "118000");
    }

    #[test]
    fn proposal_with_provenance_keeps_date_control() {
        let (payload, suggestion) = tg_2025_no_vat_invoice();
        let provenance = embedded_tg_provenance();
        // Avec provenance exacte : contrôle de date conservé, hors
        // période = refus explicite, pas d'affichage recalculé.
        let refused = entry_proposal_json_for_pack(
            &payload,
            &suggestion,
            CoreCountryCode::Tg,
            Some(&provenance),
        )
        .expect("explicit refusal displayed");
        assert_eq!(refused["status"], "REFUSED");
        assert_eq!(refused["refusals"][0]["code"], "PACK_NOT_EFFECTIVE_ON_DATE");
        assert_eq!(refused["lines"].as_array().map(|l| l.len()), Some(0));
        // Même facture dans la période du pack : affichée, mêmes
        // valeurs attendues qu'avant la #120.
        let mut in_period = payload.clone();
        in_period["document"]["issue_date"] = json!("2026-01-05");
        let proposal = entry_proposal_json_for_pack(
            &in_period,
            &suggestion,
            CoreCountryCode::Tg,
            Some(&provenance),
        )
        .expect("proposal with provenance displayed");
        assert_eq!(proposal["status"], "PROPOSED");
        assert_eq!(proposal["lines"][0]["account_code"], "622");
        assert_eq!(proposal["total_ttc_xof"], "80000");
        assert_eq!(proposal["total_vat_xof"], "0");
        // Date invalide avec provenance exacte : refus explicite,
        // aucun repli non daté sur le pack nommé.
        let mut invalid = payload;
        invalid["document"]["issue_date"] = json!("31/12/2025");
        let refused = entry_proposal_json_for_pack(
            &invalid,
            &suggestion,
            CoreCountryCode::Tg,
            Some(&provenance),
        )
        .expect("explicit refusal displayed");
        assert_eq!(refused["status"], "REFUSED");
        assert_eq!(refused["refusals"][0]["code"], "ISSUE_DATE_INVALID");
    }

    /// Relecture historique avec provenance (#110) : version ou
    /// empreinte divergente, pack manquant ou provenance partielle
    /// = écart signalé en refus explicite, sans recalcul — ni pack
    /// courant, ni règles figées. Le contrôle : la même facture
    /// sans provenance (règles figées) et avec provenance exacte
    /// (dans la période) est bien proposée.
    #[test]
    fn display_with_diverged_provenance_is_refused_without_recalculation() {
        let (payload, suggestion) = tg_2025_no_vat_invoice();
        let mut in_period = payload.clone();
        in_period["document"]["issue_date"] = json!("2026-01-05");
        let exact = embedded_tg_provenance();

        // Contrôles positifs : provenance exacte dans la période et
        // absence de provenance (règles figées #121) proposent.
        let proposal = entry_proposal_json_for_pack(
            &in_period,
            &suggestion,
            CoreCountryCode::Tg,
            Some(&exact),
        )
        .expect("exact provenance displayed");
        assert_eq!(proposal["status"], "PROPOSED");
        let proposal =
            entry_proposal_json_for_pack(&payload, &suggestion, CoreCountryCode::Tg, None)
                .expect("historical proposal displayed");
        assert_eq!(proposal["status"], "PROPOSED");

        let mut diverged_version = exact.clone();
        diverged_version.pack_version = "9.9.9".to_owned();
        let mut diverged_hash = exact.clone();
        diverged_hash.content_hash = "0".repeat(64);
        let mut unknown_pack = exact.clone();
        unknown_pack.pack_id = "tg-2099-v9".to_owned();
        let partial =
            recorded_provenance(Some("tg-2026-v1"), None, None).expect("partial provenance kept");
        // Identifiant absent mais version ou empreinte présente :
        // triplet partiel, pas un dossier historique sans
        // provenance — refus explicite, aucun calcul figé.
        let partial_no_id_version =
            recorded_provenance(None, Some("1.0.0"), None).expect("partial provenance kept");
        let partial_no_id_hash = recorded_provenance(
            None,
            None,
            Some("sha256:83146f1294351cff1fe71864817a523a6c88c2d49a4aa1fcdaa482e95c45ad4c"),
        )
        .expect("partial provenance kept");
        assert!(recorded_provenance(None, None, None).is_none());

        for diverged in [
            diverged_version,
            diverged_hash,
            unknown_pack,
            partial,
            partial_no_id_version,
            partial_no_id_hash,
        ] {
            let refused = entry_proposal_json_for_pack(
                &in_period,
                &suggestion,
                CoreCountryCode::Tg,
                Some(&diverged),
            )
            .expect("divergence signalled");
            assert_eq!(refused["status"], "REFUSED", "{diverged:?}");
            assert_eq!(
                refused["refusals"][0]["code"], "PACK_PROVENANCE_MISMATCH",
                "{diverged:?}"
            );
            assert_eq!(refused["lines"].as_array().map(|l| l.len()), Some(0));
            assert!(refused["refusals"][0]["message"]
                .as_str()
                .is_some_and(|message| message.contains("non recalculée")));
        }
    }

    #[test]
    fn new_processing_keeps_date_control_and_provenance() {
        let (payload, suggestion) = tg_2025_no_vat_invoice();
        // Nouveau traitement daté du 31/12/2025 : refus explicite
        // hors période, aucune provenance tamponnée.
        let (outcome, provenance) =
            build_entry_proposal(&payload, &suggestion, CoreCountryCode::Tg)
                .expect("explicit refusal");
        assert!(matches!(outcome, ProposalOutcome::Refused(_)));
        assert!(provenance.is_none());
        // Dans la période : proposition + provenance du pack explicite.
        let mut in_period = payload.clone();
        in_period["document"]["issue_date"] = json!("2026-01-05");
        let (outcome, provenance) =
            build_entry_proposal(&in_period, &suggestion, CoreCountryCode::Tg)
                .expect("new proposal computed");
        assert!(matches!(outcome, ProposalOutcome::Proposed(_)));
        let provenance = provenance.expect("dated provenance");
        assert_eq!(provenance.pack_id, "tg-2026-v2-2");
        assert_eq!(provenance.pack_version, "2.2.0");
        assert_eq!(
            provenance.content_hash,
            "sha256:7622a5d070d379a8e8e4bedf5a9c226347fc04812f703a0da10f113e58733811"
        );
    }

    #[test]
    fn new_proposal_refuses_absent_invalid_and_out_of_period_dates() {
        let (payload, suggestion) = tg_2025_no_vat_invoice();
        // Date valide hors période : refus explicite, pas de repli,
        // aucune provenance.
        let (outcome, provenance) =
            build_entry_proposal(&payload, &suggestion, CoreCountryCode::Tg)
                .expect("explicit refusal");
        assert!(provenance.is_none());
        let ProposalOutcome::Refused(refusals) = outcome else {
            panic!("out-of-period date must be refused");
        };
        assert_eq!(
            refusals[0].code,
            ProposalRefusalCode::PackNotEffectiveOnDate
        );
        // Date absente : refus explicite demandant correction.
        let mut absent = payload.clone();
        absent["document"]
            .as_object_mut()
            .expect("document object")
            .remove("issue_date");
        let (outcome, provenance) = build_entry_proposal(&absent, &suggestion, CoreCountryCode::Tg)
            .expect("explicit refusal");
        assert!(provenance.is_none());
        let ProposalOutcome::Refused(refusals) = outcome else {
            panic!("absent date must be refused");
        };
        assert_eq!(refusals[0].code, ProposalRefusalCode::IssueDateInvalid);
        assert!(refusals[0].message.contains("absente"));
        assert!(refusals[0].message.contains("corriger"));
        // Date invalide : refus explicite, aucun repli non daté.
        let mut invalid = payload.clone();
        invalid["document"]["issue_date"] = json!("31/12/2025");
        let (outcome, provenance) =
            build_entry_proposal(&invalid, &suggestion, CoreCountryCode::Tg)
                .expect("explicit refusal");
        assert!(provenance.is_none());
        let ProposalOutcome::Refused(refusals) = outcome else {
            panic!("invalid date must be refused");
        };
        assert_eq!(refusals[0].code, ProposalRefusalCode::IssueDateInvalid);
        assert!(refusals[0].message.contains("31/12/2025"));
        // Date valide dans la période : proposition + provenance.
        let mut in_period = payload;
        in_period["document"]["issue_date"] = json!("2026-01-05");
        let (outcome, provenance) =
            build_entry_proposal(&in_period, &suggestion, CoreCountryCode::Tg)
                .expect("proposal computed");
        assert!(matches!(outcome, ProposalOutcome::Proposed(_)));
        assert!(provenance.is_some());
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
            extraction_state: ExtractionState {
                kind: "NONE",
                approvable: true,
                error: None,
            },
            confidence_bp: None,
            entry_id: None,
            entry_status: None,
            hitl_task_id: None,
            blocked_case_id: None,
            blocked_status: None,
            statement_lines_count: 0,
            ingestion_steps: Vec::new(),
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
                extraction_state: ExtractionState {
                    kind: "NONE",
                    approvable: true,
                    error: None,
                },
                confidence_bp: None,
                entry_id: None,
                entry_status: None,
                hitl_task_id: None,
                blocked_case_id: None,
                blocked_status: None,
                statement_lines_count: 0,
                ingestion_steps: Vec::new(),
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
                extraction_state: ExtractionState {
                    kind: "V1",
                    approvable: true,
                    error: None,
                },
                confidence_bp: None,
                entry_id: None,
                entry_status: None,
                hitl_task_id: None,
                blocked_case_id: None,
                blocked_status: None,
                statement_lines_count: 0,
                ingestion_steps: Vec::new(),
            }
        };
        assert_eq!(derive_status(&failed), "ERROR");
        assert_eq!(entry_deferred_reason(&failed), None);
    }
}
