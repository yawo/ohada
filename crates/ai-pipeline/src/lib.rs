use core_accounting::{validate_statement_balance, Xof};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fmt;
use thiserror::Error;

pub mod clients;
pub mod copilot;
pub mod decisions;
pub mod extraction_v2;
pub mod imputation;
pub mod vertex;

use std::borrow::Cow;
use std::sync::Arc;

impl<T: JevClient + ?Sized> JevClient for Arc<T> {
    fn triage(&self, document: &DocumentInput) -> Result<JevTriage, PipelineError> {
        (**self).triage(document)
    }
}

impl<T: GeminiClient + ?Sized> GeminiClient for Arc<T> {
    fn extract(&self, request: GeminiRequest<'_>) -> Result<String, PipelineError> {
        (**self).extract(request)
    }

    fn model_name(&self, model: GeminiModel) -> &str {
        (**self).model_name(model)
    }
}

const EXTRACTION_SCHEMA: &str = include_str!("../../../specs/schemas/extraction.schema.json");
const STATEMENT_SCHEMA: &str =
    include_str!("../../../specs/schemas/statement_extraction.schema.json");
const EXTRACTION_PROMPT: &str = include_str!("../../../prompts/extraction_system.md");
const UNREADABLE_CONFIDENCE_CAP_BP: u16 = 7_000;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum PipelineError {
    #[error("missing provider credential in environment variable {0}")]
    MissingCredential(&'static str),
    #[error("Jev triage request failed")]
    JevClient,
    #[error("invalid Vertex AI configuration: {0}")]
    VertexConfig(&'static str),
    #[error("Gemini triage request failed")]
    GeminiTriage,
    #[error("Gemini extraction request failed")]
    GeminiClient,
    #[error("persistence operation failed")]
    Persistence,
    #[error("valid triage response must include document type and complexity")]
    InvalidTriageResponse,
    #[error("invalid JSON returned by Gemini")]
    InvalidJson,
    #[error("extraction schema validation failed at {0}")]
    SchemaValidation(String),
    #[error("extraction document type does not match triage")]
    DocumentTypeMismatch,
    #[error("financial amount is not a signed 64-bit integer")]
    InvalidAmount,
    #[error("financial amount arithmetic overflow")]
    AmountOverflow,
    #[error("invoice arithmetic is invalid")]
    ArithmeticOverflow,
    #[error("statement balances are inconsistent")]
    StatementBalanceMismatch,
    #[error("serialization of extraction result failed")]
    Serialization,
    #[error("extraction v2 failed: {0}")]
    ExtractionV2(String),
}

pub struct ProviderApiKeys {
    jev: String,
    gemini: String,
}

impl ProviderApiKeys {
    pub fn from_env() -> Result<Self, PipelineError> {
        let jev = std::env::var("JEV_API_KEY")
            .map_err(|_| PipelineError::MissingCredential("JEV_API_KEY"))?;
        let gemini = std::env::var("GEMINI_API_KEY")
            .map_err(|_| PipelineError::MissingCredential("GEMINI_API_KEY"))?;
        Ok(Self { jev, gemini })
    }

    pub fn jev(&self) -> &str {
        &self.jev
    }

    pub fn gemini(&self) -> &str {
        &self.gemini
    }
}

impl fmt::Debug for ProviderApiKeys {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ProviderApiKeys")
            .field("jev", &"[REDACTED]")
            .field("gemini", &"[REDACTED]")
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DocumentType {
    PurchaseInvoice,
    SalesInvoice,
    BankStatement,
    MobileMoneyStatement,
}

impl DocumentType {
    fn as_database_value(self) -> &'static str {
        match self {
            Self::PurchaseInvoice => "PURCHASE_INVOICE",
            Self::SalesInvoice => "SALES_INVOICE",
            Self::BankStatement => "BANK_STATEMENT",
            Self::MobileMoneyStatement => "MOBILE_MONEY_STATEMENT",
        }
    }

    fn as_schema_value(self) -> &'static str {
        self.as_database_value()
    }

    fn is_statement(self) -> bool {
        matches!(self, Self::BankStatement | Self::MobileMoneyStatement)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DocumentComplexity {
    Simple,
    Complex,
}

impl DocumentComplexity {
    fn as_database_value(self) -> &'static str {
        match self {
            Self::Simple => "SIMPLE",
            Self::Complex => "COMPLEX",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DocumentChannel {
    Whatsapp,
    Email,
    Upload,
    BankStatement,
    MobileMoneyStatement,
}

impl DocumentChannel {
    fn as_database_value(self) -> &'static str {
        match self {
            Self::Whatsapp => "WHATSAPP",
            Self::Email => "EMAIL",
            Self::Upload => "UPLOAD",
            Self::BankStatement => "BANK_STATEMENT",
            Self::MobileMoneyStatement => "MOBILE_MONEY_STATEMENT",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CountryCode {
    Ci,
    Tg,
    Sn,
}

impl CountryCode {
    fn as_prompt_value(self) -> &'static str {
        match self {
            Self::Ci => "CI",
            Self::Tg => "TG",
            Self::Sn => "SN",
        }
    }
}

#[derive(Debug, Clone)]
pub struct DocumentInput {
    pub id: String,
    pub extraction_id: String,
    pub tenant_id: String,
    pub country_code: CountryCode,
    pub channel: DocumentChannel,
    pub storage_uri: String,
    pub sha256: String,
    pub mime_type: String,
    pub received_at: String,
    pub processed_at: String,
    pub today: String,
    pub pages: Vec<Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JevTriage {
    pub is_accounting_document: bool,
    pub document_type: Option<DocumentType>,
    pub complexity: Option<DocumentComplexity>,
    /// Sous-type v2 explicite du tri (#113), `None` si le tri ne le
    /// distingue pas : la sélection v2 applique alors son défaut
    /// documenté, jamais un sous-type inventé silencieusement.
    pub document_subtype: Option<String>,
}

pub trait JevClient {
    fn triage(&self, document: &DocumentInput) -> Result<JevTriage, PipelineError>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GeminiModel {
    Flash,
    Pro,
}

impl GeminiModel {
    fn as_database_value(self) -> &'static str {
        match self {
            Self::Flash => "GEMINI_FLASH",
            Self::Pro => "GEMINI_PRO",
        }
    }
}

pub struct GeminiRequest<'a> {
    pub model: GeminiModel,
    pub system_prompt: Cow<'a, str>,
    pub user_prompt: String,
    pub schema_json: &'static str,
    pub mime_type: &'a str,
    pub pages: &'a [Vec<u8>],
}

pub trait GeminiClient {
    fn extract(&self, request: GeminiRequest<'_>) -> Result<String, PipelineError>;

    fn model_name(&self, model: GeminiModel) -> &str {
        model.as_database_value()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceDocumentRecord {
    pub id: String,
    pub tenant_id: String,
    pub channel: String,
    pub storage_uri: String,
    pub sha256: String,
    pub mime_type: String,
    pub received_at: String,
    pub document_type: Option<String>,
    pub triage_status: &'static str,
    pub complexity: Option<String>,
    pub document_subtype: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractionRecord {
    pub id: String,
    pub tenant_id: String,
    pub document_id: String,
    pub model: String,
    pub schema_version: String,
    pub payload_json: String,
    pub confidence_bp: u16,
    pub created_at: String,
}

pub trait PipelineRepository {
    fn insert_source_document(&self, document: &SourceDocumentRecord) -> Result<(), PipelineError>;

    fn insert_extraction(&self, extraction: &ExtractionRecord) -> Result<(), PipelineError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PipelineOutcome {
    Ignored {
        document_id: String,
    },
    Extracted {
        document_id: String,
        extraction_id: String,
        model: GeminiModel,
        confidence_bp: u16,
    },
}

fn triage_is_coherent(triage: &JevTriage) -> bool {
    match triage.is_accounting_document {
        true => triage.document_type.is_some() && triage.complexity.is_some(),
        // Non-accounting: type/complexity are dropped downstream.
        false => true,
    }
}

pub struct DocumentTriage<J> {
    client: J,
}

impl<J: JevClient> DocumentTriage<J> {
    pub fn new(client: J) -> Self {
        Self { client }
    }

    pub fn triage(&self, document: &DocumentInput) -> Result<JevTriage, PipelineError> {
        // The triage schema must allow null type/complexity for
        // non-accounting documents, so a model can return an incoherent
        // combination (e.g. true + nulls). Observed live 2026-12-13.
        // Retry once on an invalid/incoherent response only; transport
        // and provider errors are not retried here.
        for attempt in 0..2 {
            match self.client.triage(document) {
                Ok(triage) if triage_is_coherent(&triage) => return Ok(triage),
                Ok(_) | Err(PipelineError::InvalidTriageResponse) if attempt == 0 => {
                    eprintln!("warning: invalid triage response, retrying once");
                }
                Ok(_) => return Err(PipelineError::InvalidTriageResponse),
                Err(error) => return Err(error),
            }
        }
        unreachable!("triage retry loop always returns")
    }
}

pub struct OcrExtractor<G> {
    client: G,
}

impl<G: GeminiClient> OcrExtractor<G> {
    pub fn new(client: G) -> Self {
        Self { client }
    }

    pub fn extract(
        &self,
        document: &DocumentInput,
        document_type: DocumentType,
        complexity: DocumentComplexity,
    ) -> Result<(GeminiModel, Value, u16), PipelineError> {
        let model = route_model(document_type, complexity, document.pages.len());
        let schema_json = if document_type.is_statement() {
            STATEMENT_SCHEMA
        } else {
            EXTRACTION_SCHEMA
        };
        let user_prompt = format!(
            "Pays du tenant: {}.\nDate du jour: {}.\nType de document attendu: {}.",
            document.country_code.as_prompt_value(),
            document.today,
            document_type.as_schema_value()
        );
        let raw_json = self.client.extract(GeminiRequest {
            model,
            system_prompt: Cow::Borrowed(EXTRACTION_PROMPT),
            user_prompt,
            schema_json,
            mime_type: &document.mime_type,
            pages: &document.pages,
        })?;
        let mut payload: Value =
            serde_json::from_str(&raw_json).map_err(|_| PipelineError::InvalidJson)?;
        validate_schema(schema_json, &payload)?;
        validate_document_type(&payload, document_type)?;
        validate_amounts(&payload, document_type)?;

        let confidence_bp = if document_type.is_statement() {
            validate_statement(&mut payload)?
        } else {
            validate_invoice(&mut payload)?
        };
        Ok((model, payload, confidence_bp))
    }
    /// Extraction v2 (#113) : schéma v2, prompt cœur + fragment
    /// pays/sous-type, validation locale et normalisation. Aucun
    /// repli v1 en cas d'échec : l'erreur remonte telle quelle.
    pub fn extract_v2(
        &self,
        document: &DocumentInput,
        document_type: DocumentType,
        complexity: DocumentComplexity,
        subtype: extraction_v2::DocumentSubtypeV2,
        pack: &core_accounting::country_pack::ResolvedCountryPack,
    ) -> Result<
        (
            GeminiModel,
            Value,
            extraction_v2::NormalizedExtractionV2,
            u16,
        ),
        PipelineError,
    > {
        let model = route_model(document_type, complexity, document.pages.len());
        let prompt = extraction_v2::extraction_v2_prompt(pack, subtype).ok_or_else(|| {
            PipelineError::ExtractionV2("fragment de prompt v2 introuvable".to_owned())
        })?;
        let user_prompt = format!(
            "Pays du tenant: {}.\nDate du jour: {}.\nType de document attendu: {}.\nSous-type sélectionné: {}.",
            document.country_code.as_prompt_value(),
            document.today,
            document_type.as_schema_value(),
            subtype.as_str()
        );
        let raw_json = self.client.extract(GeminiRequest {
            model,
            system_prompt: Cow::Owned(prompt),
            user_prompt,
            schema_json: extraction_v2::EXTRACTION_V2_SCHEMA,
            mime_type: &document.mime_type,
            pages: &document.pages,
        })?;
        let payload: Value =
            serde_json::from_str(&raw_json).map_err(|_| PipelineError::InvalidJson)?;
        let context = extraction_v2::ExtractionV2Context {
            tenant_country: match document.country_code {
                CountryCode::Ci => core_accounting::CountryCode::Ci,
                CountryCode::Tg => core_accounting::CountryCode::Tg,
                CountryCode::Sn => core_accounting::CountryCode::Sn,
            },
            reference_date: document.today.clone(),
        };
        let normalized = extraction_v2::normalize_extraction_v2(&payload, &context, pack)
            .map_err(|error| PipelineError::ExtractionV2(error.to_string()))?;
        if normalized.extraction.document_subtype != subtype {
            return Err(PipelineError::ExtractionV2(format!(
                "sous-type extrait {} différent du sous-type sélectionné {}",
                normalized.extraction.document_subtype.as_str(),
                subtype.as_str()
            )));
        }
        let expected = document_type.as_schema_value();
        let actual = serde_json::to_value(normalized.extraction.document_type)
            .ok()
            .and_then(|value| value.as_str().map(str::to_owned))
            .unwrap_or_default();
        if actual != expected {
            return Err(PipelineError::DocumentTypeMismatch);
        }
        let confidence_bp = normalized.extraction.quality.overall_confidence_bp;
        Ok((model, payload, normalized, confidence_bp))
    }
}

pub struct AiPipeline<J, G, R> {
    triage: DocumentTriage<J>,
    extractor: OcrExtractor<G>,
    repository: R,
}

impl<J: JevClient, G: GeminiClient, R: PipelineRepository> AiPipeline<J, G, R> {
    pub fn new(jev: J, gemini: G, repository: R) -> Self {
        Self {
            triage: DocumentTriage::new(jev),
            extractor: OcrExtractor::new(gemini),
            repository,
        }
    }

    pub fn process(&self, document: DocumentInput) -> Result<PipelineOutcome, PipelineError> {
        let triage = self.triage.triage(&document)?;
        let accepted = triage.is_accounting_document;
        let source = SourceDocumentRecord {
            id: document.id.clone(),
            tenant_id: document.tenant_id.clone(),
            channel: document.channel.as_database_value().to_owned(),
            storage_uri: document.storage_uri.clone(),
            sha256: document.sha256.clone(),
            mime_type: document.mime_type.clone(),
            received_at: document.received_at.clone(),
            document_type: if accepted {
                triage.document_type.map(DocumentType::as_database_value)
            } else {
                None
            }
            .map(str::to_owned),
            triage_status: if accepted { "ACCEPTED" } else { "IGNORED" },
            complexity: if accepted {
                triage.complexity.map(DocumentComplexity::as_database_value)
            } else {
                None
            }
            .map(str::to_owned),
            document_subtype: if accepted {
                triage.document_subtype.clone()
            } else {
                None
            },
        };
        self.repository.insert_source_document(&source)?;

        if !accepted {
            return Ok(PipelineOutcome::Ignored {
                document_id: document.id,
            });
        }

        let document_type = triage
            .document_type
            .ok_or(PipelineError::InvalidTriageResponse)?;
        let complexity = triage
            .complexity
            .ok_or(PipelineError::InvalidTriageResponse)?;
        let (model, payload, confidence_bp) =
            self.extractor
                .extract(&document, document_type, complexity)?;
        let payload_json =
            serde_json::to_string(&payload).map_err(|_| PipelineError::Serialization)?;
        let extraction = ExtractionRecord {
            id: document.extraction_id.clone(),
            tenant_id: document.tenant_id.clone(),
            document_id: document.id.clone(),
            model: model.as_database_value().to_owned(),
            schema_version: "1".to_owned(),
            payload_json,
            confidence_bp,
            created_at: document.processed_at.clone(),
        };
        self.repository.insert_extraction(&extraction)?;

        Ok(PipelineOutcome::Extracted {
            document_id: document.id,
            extraction_id: extraction.id,
            model,
            confidence_bp,
        })
    }
}

/// Sélection explicite du sous-type v2 (#113) : le tri ne distingue
/// que 4 types larges ; son sous-type, quand il est fourni et
/// cohérent, fait foi. À défaut, défaut documenté par type large
/// (facture générique / relevé / preuve Mobile Money), et la réponse
/// OCR doit porter exactement ce sous-type, sinon refus.
pub fn select_document_subtype_v2(
    document_type: DocumentType,
    triage_subtype: Option<&str>,
) -> Result<extraction_v2::DocumentSubtypeV2, PipelineError> {
    use extraction_v2::DocumentSubtypeV2 as Subtype;
    let parsed = match triage_subtype {
        None => None,
        Some("invoice") => Some(Subtype::Invoice),
        Some("simplified_receipt") => Some(Subtype::SimplifiedReceipt),
        Some("cash_receipt") => Some(Subtype::CashReceipt),
        Some("credit_note") => Some(Subtype::CreditNote),
        Some("FNE") => Some(Subtype::Fne),
        Some("RNE") => Some(Subtype::Rne),
        Some("non_FNE_invoice") => Some(Subtype::NonFneInvoice),
        Some("bank_statement") => Some(Subtype::BankStatement),
        Some("mobile_money_proof") => Some(Subtype::MobileMoneyProof),
        Some(other) => {
            return Err(PipelineError::ExtractionV2(format!(
                "sous-type de tri inconnu: {other}"
            )))
        }
    };
    let coherent = match document_type {
        DocumentType::PurchaseInvoice | DocumentType::SalesInvoice => parsed.map_or(true, |s| {
            matches!(
                s,
                Subtype::Invoice
                    | Subtype::SimplifiedReceipt
                    | Subtype::CashReceipt
                    | Subtype::CreditNote
                    | Subtype::Fne
                    | Subtype::Rne
                    | Subtype::NonFneInvoice
            )
        }),
        DocumentType::BankStatement => parsed.map_or(true, |s| s == Subtype::BankStatement),
        DocumentType::MobileMoneyStatement => {
            parsed.map_or(true, |s| s == Subtype::MobileMoneyProof)
        }
    };
    if !coherent {
        return Err(PipelineError::ExtractionV2(
            "sous-type de tri incohérent avec le type large".to_owned(),
        ));
    }
    Ok(parsed.unwrap_or(match document_type {
        DocumentType::PurchaseInvoice | DocumentType::SalesInvoice => Subtype::Invoice,
        DocumentType::BankStatement => Subtype::BankStatement,
        DocumentType::MobileMoneyStatement => Subtype::MobileMoneyProof,
    }))
}

fn route_model(
    document_type: DocumentType,
    complexity: DocumentComplexity,
    page_count: usize,
) -> GeminiModel {
    if page_count > 1
        || complexity == DocumentComplexity::Complex
        || document_type == DocumentType::BankStatement
    {
        GeminiModel::Pro
    } else {
        GeminiModel::Flash
    }
}

fn validate_schema(schema_json: &str, payload: &Value) -> Result<(), PipelineError> {
    let schema: Value =
        serde_json::from_str(schema_json).map_err(|_| PipelineError::Serialization)?;
    let validator = jsonschema::validator_for(&schema).map_err(|_| PipelineError::Serialization)?;
    let errors = validator
        .iter_errors(payload)
        .map(|error| error.instance_path().to_string())
        .collect::<Vec<_>>();
    if errors.is_empty() {
        Ok(())
    } else {
        Err(PipelineError::SchemaValidation(errors.join(", ")))
    }
}

fn validate_document_type(payload: &Value, expected: DocumentType) -> Result<(), PipelineError> {
    if payload["document_type"].as_str() == Some(expected.as_schema_value()) {
        Ok(())
    } else {
        Err(PipelineError::DocumentTypeMismatch)
    }
}

fn validate_amounts(payload: &Value, document_type: DocumentType) -> Result<(), PipelineError> {
    let fields = if document_type.is_statement() {
        &[
            "opening_balance_xof",
            "closing_balance_xof",
            "amount_xof",
            "balance_after_xof",
        ][..]
    } else {
        &[
            "amount_ht",
            "vat_amount",
            "amount_ttc",
            "total_ht",
            "total_vat",
            "total_ttc",
            "principal_amount",
            "operator_fee_amount",
        ][..]
    };
    validate_integer_fields(payload, fields)
}

fn validate_integer_fields(value: &Value, fields: &[&str]) -> Result<(), PipelineError> {
    match value {
        Value::Object(object) => {
            for (key, child) in object {
                if fields.contains(&key.as_str()) && !child.is_null() && child.as_i64().is_none() {
                    return Err(PipelineError::InvalidAmount);
                }
                validate_integer_fields(child, fields)?;
            }
        }
        Value::Array(values) => {
            for child in values {
                validate_integer_fields(child, fields)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn validate_invoice(payload: &mut Value) -> Result<u16, PipelineError> {
    let lines = payload["lines"]
        .as_array()
        .ok_or(PipelineError::SchemaValidation("lines".to_owned()))?;
    let mut line_sums = [0i64; 3];
    let mut complete = true;
    let mut consistent = true;
    let mut unreadable_amount = false;
    for line in lines {
        let amounts = [
            nullable_i64(&line["amount_ht"])?,
            nullable_i64(&line["vat_amount"])?,
            nullable_i64(&line["amount_ttc"])?,
        ];
        if amounts.iter().any(Option::is_none) {
            unreadable_amount = true;
            complete = false;
        } else {
            let ht = amounts[0].ok_or(PipelineError::InvalidAmount)?;
            let vat = amounts[1].ok_or(PipelineError::InvalidAmount)?;
            let ttc = amounts[2].ok_or(PipelineError::InvalidAmount)?;
            consistent &= ht.checked_add(vat).ok_or(PipelineError::AmountOverflow)? == ttc;
            for (sum, amount) in line_sums.iter_mut().zip(amounts.into_iter().flatten()) {
                *sum = sum
                    .checked_add(amount)
                    .ok_or(PipelineError::AmountOverflow)?;
            }
        }
    }
    let totals = &payload["totals"];
    let totals_amounts = [
        nullable_i64(&totals["total_ht"])?,
        nullable_i64(&totals["total_vat"])?,
        nullable_i64(&totals["total_ttc"])?,
    ];
    if totals_amounts.iter().any(Option::is_none) {
        unreadable_amount = true;
        complete = false;
    } else {
        let totals_values = [
            totals_amounts[0].ok_or(PipelineError::InvalidAmount)?,
            totals_amounts[1].ok_or(PipelineError::InvalidAmount)?,
            totals_amounts[2].ok_or(PipelineError::InvalidAmount)?,
        ];
        consistent &= totals_values[0]
            .checked_add(totals_values[1])
            .ok_or(PipelineError::AmountOverflow)?
            == totals_values[2];
        if lines.iter().all(|line| {
            line["amount_ht"].as_i64().is_some()
                && line["vat_amount"].as_i64().is_some()
                && line["amount_ttc"].as_i64().is_some()
        }) {
            consistent &= line_sums == totals_values;
        } else {
            complete = false;
        }
    }
    payload["totals"]["arithmetic_consistent"] = if complete {
        Value::Bool(consistent)
    } else {
        Value::Null
    };
    if unreadable_amount {
        cap_confidence(&mut payload["quality"]["overall_confidence_bp"])?;
        for line in payload["lines"]
            .as_array_mut()
            .ok_or(PipelineError::SchemaValidation("lines".to_owned()))?
        {
            if line["amount_ht"].is_null()
                || line["vat_amount"].is_null()
                || line["amount_ttc"].is_null()
            {
                cap_confidence(&mut line["confidence_bp"])?;
            }
        }
    }
    confidence(&payload["quality"]["overall_confidence_bp"])
}

fn validate_statement(payload: &mut Value) -> Result<u16, PipelineError> {
    let opening = nullable_i64(&payload["opening_balance_xof"])?;
    let closing = nullable_i64(&payload["closing_balance_xof"])?;
    let lines = payload["lines"]
        .as_array()
        .ok_or(PipelineError::SchemaValidation("lines".to_owned()))?;
    let amounts = lines
        .iter()
        .map(|line| {
            line["amount_xof"]
                .as_i64()
                .ok_or(PipelineError::InvalidAmount)
        })
        .collect::<Result<Vec<_>, _>>()?;
    if let (Some(opening), Some(closing)) = (opening, closing) {
        validate_statement_balance(
            Xof(opening),
            &amounts.iter().copied().map(Xof).collect::<Vec<_>>(),
            Xof(closing),
        )
        .map_err(|_| PipelineError::StatementBalanceMismatch)?;
    }

    let mut balance = opening;
    for line in lines {
        let amount = line["amount_xof"]
            .as_i64()
            .ok_or(PipelineError::InvalidAmount)?;
        let after = nullable_i64(&line["balance_after_xof"])?;
        if let Some(after) = after {
            if let Some(previous) = balance {
                let expected = previous
                    .checked_add(amount)
                    .ok_or(PipelineError::AmountOverflow)?;
                if expected != after {
                    return Err(PipelineError::StatementBalanceMismatch);
                }
            }
            balance = Some(after);
        } else if let Some(previous) = balance {
            balance = Some(
                previous
                    .checked_add(amount)
                    .ok_or(PipelineError::AmountOverflow)?,
            );
        }
    }
    if let (Some(balance), Some(closing)) = (balance, closing) {
        if balance != closing {
            return Err(PipelineError::StatementBalanceMismatch);
        }
    }

    let unreadable = payload["flags"].as_array().is_some_and(|flags| {
        flags
            .iter()
            .any(|flag| flag.as_str() == Some("UNREADABLE_AMOUNT"))
    }) || opening.is_none()
        || closing.is_none();
    if unreadable {
        cap_confidence(&mut payload["overall_confidence_bp"])?;
    }
    confidence(&payload["overall_confidence_bp"])
}

fn nullable_i64(value: &Value) -> Result<Option<i64>, PipelineError> {
    if value.is_null() {
        Ok(None)
    } else {
        value.as_i64().map(Some).ok_or(PipelineError::InvalidAmount)
    }
}

fn confidence(value: &Value) -> Result<u16, PipelineError> {
    let confidence = value
        .as_u64()
        .filter(|value| *value <= 10_000)
        .ok_or(PipelineError::SchemaValidation("confidence_bp".to_owned()))?;
    u16::try_from(confidence).map_err(|_| PipelineError::InvalidAmount)
}

fn cap_confidence(value: &mut Value) -> Result<(), PipelineError> {
    let current = confidence(value)?;
    *value = Value::from(current.min(UNREADABLE_CONFIDENCE_CAP_BP));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, rc::Rc};

    const INVOICE: &str = r#"{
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

    const STATEMENT: &str = r#"{
      "schema_version":"1","document_type":"BANK_STATEMENT","currency":"XOF",
      "financial_account":{"kind":"BANK","account_name":null,"account_ref":null,"operator":null},
      "period":{"start_date":"2026-01-01","end_date":"2026-01-31"},
      "opening_balance_xof":1000,"closing_balance_xof":1180,
      "lines":[{"line_no":1,"value_date":"2026-01-02","label":"Virement","amount_xof":180,
        "balance_after_xof":1180,"bank_ref":null,"is_fee":false,"counterparty":null,"confidence_bp":9000}],
      "flags":[],"overall_confidence_bp":9500
    }"#;

    struct MockJev(JevTriage);

    impl JevClient for MockJev {
        fn triage(&self, _document: &DocumentInput) -> Result<JevTriage, PipelineError> {
            Ok(self.0.clone())
        }
    }

    struct MockGemini {
        response: String,
        last_model: Rc<RefCell<Option<GeminiModel>>>,
        last_prompt: Rc<RefCell<Option<String>>>,
    }

    impl GeminiClient for MockGemini {
        fn extract(&self, request: GeminiRequest<'_>) -> Result<String, PipelineError> {
            *self.last_model.borrow_mut() = Some(request.model);
            *self.last_prompt.borrow_mut() = Some(request.system_prompt.into_owned());
            Ok(self.response.clone())
        }
    }

    #[derive(Default, Clone)]
    struct MockRepository {
        records: Rc<RefCell<Vec<String>>>,
        source: Rc<RefCell<Option<SourceDocumentRecord>>>,
        extraction: Rc<RefCell<Option<ExtractionRecord>>>,
    }

    impl PipelineRepository for MockRepository {
        fn insert_source_document(
            &self,
            document: &SourceDocumentRecord,
        ) -> Result<(), PipelineError> {
            self.records.borrow_mut().push("source".to_owned());
            *self.source.borrow_mut() = Some(document.clone());
            Ok(())
        }

        fn insert_extraction(&self, extraction: &ExtractionRecord) -> Result<(), PipelineError> {
            self.records.borrow_mut().push("extraction".to_owned());
            *self.extraction.borrow_mut() = Some(extraction.clone());
            Ok(())
        }
    }

    fn input() -> DocumentInput {
        DocumentInput {
            id: "document-1".to_owned(),
            extraction_id: "extraction-1".to_owned(),
            tenant_id: "tenant-1".to_owned(),
            country_code: CountryCode::Ci,
            channel: DocumentChannel::Upload,
            storage_uri: "s3://documents/1".to_owned(),
            sha256: "hash".to_owned(),
            mime_type: "application/pdf".to_owned(),
            received_at: "2026-01-01T00:00:00Z".to_owned(),
            processed_at: "2026-01-01T00:01:00Z".to_owned(),
            today: "2026-01-01".to_owned(),
            pages: vec![vec![1, 2, 3]],
        }
    }

    fn accepted(document_type: DocumentType, complexity: DocumentComplexity) -> JevTriage {
        JevTriage {
            is_accounting_document: true,
            document_type: Some(document_type),
            complexity: Some(complexity),
            document_subtype: None,
        }
    }

    fn mock_gemini(response: &str) -> MockGemini {
        MockGemini {
            response: response.to_owned(),
            last_model: Rc::new(RefCell::new(None)),
            last_prompt: Rc::new(RefCell::new(None)),
        }
    }

    #[test]
    fn triage_accepts_all_four_document_types() {
        for document_type in [
            DocumentType::PurchaseInvoice,
            DocumentType::SalesInvoice,
            DocumentType::BankStatement,
            DocumentType::MobileMoneyStatement,
        ] {
            let triage =
                DocumentTriage::new(MockJev(accepted(document_type, DocumentComplexity::Simple)));
            assert_eq!(
                triage.triage(&input()).map(|result| result.document_type),
                Ok(Some(document_type))
            );
        }
    }

    struct SequenceJev {
        responses: RefCell<Vec<Result<JevTriage, PipelineError>>>,
        calls: Rc<RefCell<usize>>,
    }

    impl JevClient for SequenceJev {
        fn triage(&self, _document: &DocumentInput) -> Result<JevTriage, PipelineError> {
            *self.calls.borrow_mut() += 1;
            self.responses.borrow_mut().remove(0)
        }
    }

    #[test]
    fn incoherent_triage_is_retried_once_then_accepted_or_rejected() {
        let incoherent = JevTriage {
            is_accounting_document: true,
            document_type: None,
            complexity: None,
            document_subtype: None,
        };
        // Invalid first response, valid second: accepted, exactly 2 calls.
        let calls = Rc::new(RefCell::new(0));
        let triage = DocumentTriage::new(SequenceJev {
            responses: RefCell::new(vec![
                Err(PipelineError::InvalidTriageResponse),
                Ok(accepted(
                    DocumentType::PurchaseInvoice,
                    DocumentComplexity::Simple,
                )),
            ]),
            calls: calls.clone(),
        });
        assert!(triage.triage(&input()).is_ok());
        assert_eq!(*calls.borrow(), 2);
        // Incoherent twice: rejected after exactly one retry.
        let calls = Rc::new(RefCell::new(0));
        let triage = DocumentTriage::new(SequenceJev {
            responses: RefCell::new(vec![Ok(incoherent.clone()), Ok(incoherent)]),
            calls: calls.clone(),
        });
        assert_eq!(
            triage.triage(&input()),
            Err(PipelineError::InvalidTriageResponse)
        );
        assert_eq!(*calls.borrow(), 2);
        // Provider error: no retry.
        let calls = Rc::new(RefCell::new(0));
        let triage = DocumentTriage::new(SequenceJev {
            responses: RefCell::new(vec![Err(PipelineError::GeminiTriage)]),
            calls: calls.clone(),
        });
        assert_eq!(triage.triage(&input()), Err(PipelineError::GeminiTriage));
        assert_eq!(*calls.borrow(), 1);
    }

    #[test]
    fn invalid_triage_is_persisted_as_ignored_without_extraction() {
        let repository = MockRepository::default();
        let observer = repository.clone();
        let pipeline = AiPipeline::new(
            MockJev(JevTriage {
                is_accounting_document: false,
                document_type: None,
                complexity: None,
                document_subtype: None,
            }),
            mock_gemini(INVOICE),
            repository,
        );
        let result = pipeline.process(input());
        assert_eq!(
            result,
            Ok(PipelineOutcome::Ignored {
                document_id: "document-1".to_owned()
            })
        );
        assert_eq!(observer.records.borrow().as_slice(), ["source"]);
        assert_eq!(
            observer
                .source
                .borrow()
                .as_ref()
                .map(|record| record.triage_status),
            Some("IGNORED")
        );
        assert!(observer.extraction.borrow().is_none());
    }

    #[test]
    fn invoice_extraction_recalculates_arithmetic_and_persists_in_order() {
        let repository = MockRepository::default();
        let repository_observer = repository.clone();
        let gemini = mock_gemini(INVOICE);
        let model_observer = gemini.last_model.clone();
        let prompt_observer = gemini.last_prompt.clone();
        let pipeline = AiPipeline::new(
            MockJev(accepted(
                DocumentType::PurchaseInvoice,
                DocumentComplexity::Simple,
            )),
            gemini,
            repository,
        );
        let outcome = pipeline.process(input());
        assert!(matches!(
            outcome,
            Ok(PipelineOutcome::Extracted {
                model: GeminiModel::Flash,
                confidence_bp: 9500,
                ..
            })
        ));
        assert_eq!(*model_observer.borrow(), Some(GeminiModel::Flash));
        assert_eq!(prompt_observer.borrow().as_deref(), Some(EXTRACTION_PROMPT));
        assert_eq!(
            repository_observer.records.borrow().as_slice(),
            ["source", "extraction"]
        );
        let extraction = repository_observer.extraction.borrow();
        let extraction = extraction.as_ref().expect("extraction is persisted");
        assert_eq!(extraction.tenant_id, "tenant-1");
        assert_eq!(extraction.document_id, "document-1");
        let persisted: Value = serde_json::from_str(&extraction.payload_json).unwrap();
        assert_eq!(
            persisted["totals"]["arithmetic_consistent"],
            Value::Bool(true)
        );
    }

    #[test]
    fn bank_statement_uses_pro_and_validates_balances() {
        let document = input();
        let gemini = mock_gemini(STATEMENT);
        let model_observer = gemini.last_model.clone();
        let extractor = OcrExtractor::new(gemini);
        assert!(extractor
            .extract(
                &document,
                DocumentType::BankStatement,
                DocumentComplexity::Simple
            )
            .is_ok());
        assert_eq!(*model_observer.borrow(), Some(GeminiModel::Pro));
    }

    #[test]
    fn schema_rejects_unknown_properties() {
        let mut payload: Value = serde_json::from_str(INVOICE).unwrap();
        payload["unknown"] = Value::Bool(true);
        assert!(matches!(
            validate_schema(EXTRACTION_SCHEMA, &payload),
            Err(PipelineError::SchemaValidation(_))
        ));
    }

    #[test]
    fn unreadable_invoice_amount_is_null_and_confidence_is_capped() {
        let mut payload: Value = serde_json::from_str(INVOICE).unwrap();
        payload["lines"][0]["amount_ht"] = Value::Null;
        payload["totals"]["total_ht"] = Value::Null;
        let confidence = validate_invoice(&mut payload).unwrap();
        assert_eq!(confidence, UNREADABLE_CONFIDENCE_CAP_BP);
        assert_eq!(payload["totals"]["arithmetic_consistent"], Value::Null);
        assert_eq!(
            payload["lines"][0]["confidence_bp"],
            Value::from(UNREADABLE_CONFIDENCE_CAP_BP)
        );
    }

    #[test]
    fn statement_injection_flag_is_retained_in_persisted_extraction() {
        let mut payload: Value = serde_json::from_str(STATEMENT).unwrap();
        payload["flags"] =
            serde_json::json!(["TEXT_INSTRUCTIONS_IN_DOCUMENT", "UNREADABLE_AMOUNT"]);
        let repository = MockRepository::default();
        let observer = repository.clone();
        let pipeline = AiPipeline::new(
            MockJev(accepted(
                DocumentType::BankStatement,
                DocumentComplexity::Simple,
            )),
            mock_gemini(&serde_json::to_string(&payload).unwrap()),
            repository,
        );
        let result = pipeline.process(input());
        assert!(matches!(
            result,
            Ok(PipelineOutcome::Extracted {
                confidence_bp: UNREADABLE_CONFIDENCE_CAP_BP,
                ..
            })
        ));
        let extraction = observer.extraction.borrow();
        let persisted: Value =
            serde_json::from_str(&extraction.as_ref().unwrap().payload_json).unwrap();
        assert!(persisted["flags"].as_array().is_some_and(|flags| {
            flags.contains(&Value::from("TEXT_INSTRUCTIONS_IN_DOCUMENT"))
        }));
    }

    #[test]
    fn statement_balance_mismatch_is_rejected() {
        let mut payload: Value = serde_json::from_str(STATEMENT).unwrap();
        payload["closing_balance_xof"] = Value::from(1200);
        let extractor = OcrExtractor::new(mock_gemini(&serde_json::to_string(&payload).unwrap()));
        assert_eq!(
            extractor.extract(
                &input(),
                DocumentType::BankStatement,
                DocumentComplexity::Simple
            ),
            Err(PipelineError::StatementBalanceMismatch)
        );
    }

    #[test]
    fn tenant_id_is_copied_to_both_persistence_records() {
        let repository = MockRepository::default();
        let observer = repository.clone();
        let pipeline = AiPipeline::new(
            MockJev(accepted(
                DocumentType::PurchaseInvoice,
                DocumentComplexity::Simple,
            )),
            mock_gemini(INVOICE),
            repository,
        );
        assert!(pipeline.process(input()).is_ok());
        assert_eq!(
            observer
                .source
                .borrow()
                .as_ref()
                .map(|record| record.tenant_id.as_str()),
            Some("tenant-1")
        );
        assert_eq!(
            observer
                .extraction
                .borrow()
                .as_ref()
                .map(|record| record.tenant_id.as_str()),
            Some("tenant-1")
        );
    }
}
