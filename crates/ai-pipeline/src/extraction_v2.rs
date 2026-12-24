//! Extraction v2 (#113), branchée sur l'ingestion par sélecteur
//! explicite (v2 par défaut en profil test fictif, v1 sinon).
//!
//! Schéma `extraction.schema.v2.json`, sortie normalisée versionnée
//! et contrôles déterministes post-extraction. Le brut v2 est
//! immuable, le normalisé persisté séparément ; aucun repli v1.
//!
//! Invariants : montants XOF en `i64`, taux imprimé et confiances en
//! points de base, valeur absente ou illisible = `null` + flag, aucune
//! valeur ni règle fiscale inventée. La tolérance de 5 XOF sert
//! uniquement à vérifier les totaux extraits ; elle ne corrige aucun
//! montant et n'équilibre jamais une écriture.

use core_accounting::country_pack::{PackProvenance, ResolvedCountryPack};
use core_accounting::extraction_v2_prompts::{
    embedded_extraction_v2_prompt_rules, ExtractionV2PackProvenance,
};
use core_accounting::tax::TaxRuleKind;
use core_accounting::CountryCode;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;
use thiserror::Error;

pub const EXTRACTION_V2_SCHEMA: &str =
    include_str!("../../../specs/schemas/extraction.schema.v2.json");
pub const EXTRACTION_V2_CORE_PROMPT: &str = include_str!("../../../prompts/extraction_v2_core.md");

/// Tolérance de contrôle des totaux extraits, en XOF. Contrôle
/// d'extraction uniquement : jamais une correction, jamais un
/// équilibrage d'écriture.
pub const EXTRACTION_TOTALS_TOLERANCE_XOF: i64 = 5;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ExtractionV2Error {
    #[error("JSON d'extraction v2 invalide")]
    InvalidJson,
    #[error("validation du schéma d'extraction v2 échouée à {0}")]
    SchemaValidation(String),
    #[error("enregistrement d'extraction v2 invalide: {0}")]
    InvalidRecord(String),
    #[error("date de référence invalide, format attendu YYYY-MM-DD: {0}")]
    InvalidReferenceDate(String),
    #[error("pack du pays {actual} incompatible avec le tenant {expected}")]
    PackCountryMismatch { expected: String, actual: String },
    #[error("chemin de champ v2 invalide ou inconnu, rejeté: {0}")]
    InvalidFieldPath(String),
}

/// Contexte d'appel de la normalisation v2. Le pack est résolu par
/// l'appelant (pays du tenant + pack explicite + date) ; ce module le
/// lit sans modifier ses règles ni le routage CI/TG.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractionV2Context {
    pub tenant_country: CountryCode,
    /// Date du jour de l'appelant, `YYYY-MM-DD`, pour les contrôles de
    /// dates futures et d'expiration.
    pub reference_date: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DocumentTypeV2 {
    PurchaseInvoice,
    SalesInvoice,
    BankStatement,
    MobileMoneyStatement,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DocumentSubtypeV2 {
    #[serde(rename = "invoice")]
    Invoice,
    #[serde(rename = "simplified_receipt")]
    SimplifiedReceipt,
    #[serde(rename = "cash_receipt")]
    CashReceipt,
    #[serde(rename = "credit_note")]
    CreditNote,
    #[serde(rename = "FNE")]
    Fne,
    #[serde(rename = "RNE")]
    Rne,
    #[serde(rename = "non_FNE_invoice")]
    NonFneInvoice,
    #[serde(rename = "bank_statement")]
    BankStatement,
    #[serde(rename = "mobile_money_proof")]
    MobileMoneyProof,
}

impl DocumentSubtypeV2 {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Invoice => "invoice",
            Self::SimplifiedReceipt => "simplified_receipt",
            Self::CashReceipt => "cash_receipt",
            Self::CreditNote => "credit_note",
            Self::Fne => "FNE",
            Self::Rne => "RNE",
            Self::NonFneInvoice => "non_FNE_invoice",
            Self::BankStatement => "bank_statement",
            Self::MobileMoneyProof => "mobile_money_proof",
        }
    }

    fn is_invoice_like(self) -> bool {
        matches!(
            self,
            Self::Invoice
                | Self::SimplifiedReceipt
                | Self::CashReceipt
                | Self::CreditNote
                | Self::Fne
                | Self::Rne
                | Self::NonFneInvoice
        )
    }

    fn is_receipt(self) -> bool {
        matches!(self, Self::SimplifiedReceipt | Self::CashReceipt)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CurrencyV2 {
    Xof,
    Other,
    Unreadable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CountryDetectedV2 {
    Ci,
    Tg,
    Sn,
    Other,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TaxIdentifierKindV2 {
    Ifu,
    Ninea,
    Nif,
    Ncc,
    Other,
    Absent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaxIdentifierV2 {
    pub kind: TaxIdentifierKindV2,
    pub value: Option<String>,
    pub confidence_bp: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PartyV2 {
    pub legal_name: Option<String>,
    pub tax_identifiers: Vec<TaxIdentifierV2>,
    pub rccm: Option<String>,
    pub address: Option<String>,
    pub phone: Option<String>,
    pub confidence_bp: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PartiesV2 {
    pub supplier: PartyV2,
    pub client: PartyV2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PaymentModeV2 {
    Cash,
    BankTransfer,
    MobileMoney,
    Card,
    Cheque,
    Other,
    Unreadable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServicePeriodV2 {
    pub start_date: Option<String>,
    pub end_date: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UtilityReferencesV2 {
    pub meter_reference: Option<String>,
    pub customer_reference: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DocumentV2 {
    pub number: Option<String>,
    pub invoice_reference: Option<String>,
    pub original_invoice_reference: Option<String>,
    pub issue_date: Option<String>,
    pub due_date: Option<String>,
    pub service_period: ServicePeriodV2,
    pub payment_mode: Option<PaymentModeV2>,
    pub utility: UtilityReferencesV2,
    pub confidence_bp: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExtractionLineV2 {
    pub line_ref: String,
    pub description: Option<String>,
    pub quantity_text: Option<String>,
    pub quantity_milliunits: Option<i64>,
    pub unit_price_xof: Option<i64>,
    pub amount_ht: Option<i64>,
    pub vat_rate_printed_bp: Option<u32>,
    /// Taux AIRSI réduit imprimé (bp), additif : clé absente des
    /// enregistrements antérieurs = absent, jamais illisible.
    /// Présent mais illisible = `null` + statut UNREADABLE dans
    /// `field_confidence`, distinction portée jusqu'au moteur.
    #[serde(default)]
    pub airsi_rate_printed_bp: Option<u32>,
    pub vat_amount: Option<i64>,
    pub amount_ttc: Option<i64>,
    pub confidence_bp: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TotalsV2 {
    pub total_ht: Option<i64>,
    pub total_vat: Option<i64>,
    pub total_ttc: Option<i64>,
    pub penalties_xof: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PenaltyV2 {
    pub label: Option<String>,
    pub amount_xof: Option<i64>,
    pub confidence_bp: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CertificationKindV2 {
    Fne,
    Rne,
    Fec,
    None,
    Unreadable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CertifiedAmountsV2 {
    pub total_ht: Option<i64>,
    pub total_vat: Option<i64>,
    pub total_ttc: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CertificationV2 {
    pub kind: CertificationKindV2,
    pub reference: Option<String>,
    pub ncc: Option<String>,
    pub qr_code_present: Option<bool>,
    pub qr_token_text: Option<String>,
    pub visual_present: Option<bool>,
    pub serial_number: Option<String>,
    pub fingerprint_present: Option<bool>,
    pub certification_timestamp: Option<String>,
    pub amounts: Option<CertifiedAmountsV2>,
    pub evidence: Option<String>,
    pub confidence_bp: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AttestationStatusV2 {
    PresentValidDate,
    PresentExpired,
    PresentDateUnreadable,
    Absent,
    NotApplicable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaxAttestationV2 {
    pub status: AttestationStatusV2,
    pub reference: Option<String>,
    pub expiry_date: Option<String>,
    pub confidence_bp: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ExemptionStatusV2 {
    Present,
    Absent,
    Unreadable,
    NotApplicable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExemptionV2 {
    pub status: ExemptionStatusV2,
    pub kind: Option<String>,
    pub reference: Option<String>,
    pub expiry_date: Option<String>,
    pub evidence: Option<String>,
    pub confidence_bp: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaxEvidenceV2 {
    pub attestation: TaxAttestationV2,
    pub exemptions: Vec<ExemptionV2>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum FinancialAccountKindV2 {
    Bank,
    MobileMoney,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum MobileMoneyOperatorV2 {
    Wave,
    OrangeMoney,
    MtnMomo,
    MixxByYas,
    Flooz,
    MoovMoney,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FinancialAccountV2 {
    pub kind: FinancialAccountKindV2,
    pub account_name: Option<String>,
    pub account_ref: Option<String>,
    pub operator: Option<MobileMoneyOperatorV2>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StatementPeriodV2 {
    pub start_date: Option<String>,
    pub end_date: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StatementLineV2 {
    pub line_no: u32,
    pub value_date: Option<String>,
    pub label: Option<String>,
    pub amount_xof: Option<i64>,
    pub balance_after_xof: Option<i64>,
    pub bank_ref: Option<String>,
    pub is_fee: bool,
    pub counterparty: Option<String>,
    pub confidence_bp: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StatementV2 {
    pub financial_account: FinancialAccountV2,
    pub period: StatementPeriodV2,
    pub opening_balance_xof: Option<i64>,
    pub closing_balance_xof: Option<i64>,
    pub lines: Vec<StatementLineV2>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum MobileMoneyDirectionV2 {
    In,
    Out,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MobileMoneyV2 {
    pub is_mobile_money: bool,
    pub operator: Option<MobileMoneyOperatorV2>,
    pub transaction_id: Option<String>,
    pub direction: Option<MobileMoneyDirectionV2>,
    pub principal_amount_xof: Option<i64>,
    pub operator_fee_amount_xof: Option<i64>,
    pub confidence_bp: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum QualityFlagV2 {
    Blurry,
    Cropped,
    MultiPageIncomplete,
    Handwritten,
    LowResolution,
    SuspectedAltered,
    TextInstructionsInDocument,
    NotAnAccountingDocument,
    UnreadableValue,
    MissingValue,
    UnreadableAmount,
}

impl QualityFlagV2 {
    fn as_str(self) -> &'static str {
        match self {
            Self::Blurry => "BLURRY",
            Self::Cropped => "CROPPED",
            Self::MultiPageIncomplete => "MULTI_PAGE_INCOMPLETE",
            Self::Handwritten => "HANDWRITTEN",
            Self::LowResolution => "LOW_RESOLUTION",
            Self::SuspectedAltered => "SUSPECTED_ALTERED",
            Self::TextInstructionsInDocument => "TEXT_INSTRUCTIONS_IN_DOCUMENT",
            Self::NotAnAccountingDocument => "NOT_AN_ACCOUNTING_DOCUMENT",
            Self::UnreadableValue => "UNREADABLE_VALUE",
            Self::MissingValue => "MISSING_VALUE",
            Self::UnreadableAmount => "UNREADABLE_AMOUNT",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum FieldStatusV2 {
    Read,
    Absent,
    Unreadable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FieldConfidenceV2 {
    pub field_path: String,
    pub confidence_bp: u16,
    pub status: FieldStatusV2,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QualityV2 {
    pub overall_confidence_bp: u16,
    pub flags: Vec<QualityFlagV2>,
    pub field_confidence: Vec<FieldConfidenceV2>,
}

/// Extraction v2 telle que produite par le modèle et validée par
/// `extraction.schema.v2.json`. Aucune valeur n'est corrigée ici.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExtractionV2 {
    pub schema_version: String,
    pub document_type: DocumentTypeV2,
    pub document_subtype: DocumentSubtypeV2,
    pub currency: CurrencyV2,
    pub country_code_detected: CountryDetectedV2,
    pub parties: PartiesV2,
    pub document: DocumentV2,
    pub lines: Vec<ExtractionLineV2>,
    pub totals: TotalsV2,
    pub penalties: Vec<PenaltyV2>,
    pub certification: CertificationV2,
    pub tax_evidence: TaxEvidenceV2,
    pub statement: Option<StatementV2>,
    pub mobile_money: MobileMoneyV2,
    pub quality: QualityV2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ValidationStatusV2 {
    Valid,
    Flagged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CheckStatusV2 {
    Consistent,
    WithinTolerance,
    Inconsistent,
    Unknown,
    NotApplicable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ValidationFlagCodeV2 {
    MissingValue,
    UnreadableValue,
    ModelQualityFlag,
    DuplicateFieldConfidence,
    FieldValueContradictsStatus,
    NonXofCurrency,
    UnreadableCurrency,
    CountryMismatch,
    CountryUnknown,
    SubtypeDocumentTypeMismatch,
    CertificationSubtypeMismatch,
    InvalidDate,
    FutureIssueDate,
    DueDateBeforeIssueDate,
    ServicePeriodInverted,
    StatementPeriodInverted,
    StatementLineOutsidePeriod,
    PackNotEffectiveOnDocumentDate,
    TotalsInconsistent,
    LineTotalsInconsistent,
    LinesSumInconsistent,
    QuantityUnitPriceInconsistent,
    PenaltiesInconsistent,
    PrintedVatRateNotInPack,
    UnverifiedPrintedVatRate,
    MissingPrintedVatRate,
    TaxIdentifierInconsistent,
    DuplicateTaxIdentifierKind,
    MissingOriginalInvoiceReference,
    MissingLines,
    MissingCertificationField,
    QrTokenUnreadable,
    CertificationInconsistent,
    CertifiedAmountsInconsistent,
    TaxAttestationExpired,
    TaxAttestationDateUnreadable,
    ExemptionExpired,
    MissingExemptionReference,
    MissingStatement,
    UnexpectedStatement,
    StatementBalanceInconsistent,
    StatementRunningBalanceInconsistent,
    FeeLineNotNegative,
    MobileMoneyInconsistent,
    AmountOverflow,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ValidationFlagV2 {
    pub code: ValidationFlagCodeV2,
    pub field_path: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExtractionV2Validation {
    pub status: ValidationStatusV2,
    pub flags: Vec<ValidationFlagV2>,
    pub totals_check: CheckStatusV2,
    pub lines_sum_check: CheckStatusV2,
    pub certified_amounts_check: CheckStatusV2,
    pub statement_balance_check: CheckStatusV2,
    /// Écart signé `TTC - (HT + TVA)` quand les trois totaux sont
    /// lisibles. Informatif : jamais appliqué aux montants.
    pub totals_difference_xof: Option<i64>,
}

/// Sortie normalisée versionnée v2 : extraction inchangée, provenance
/// du pack lu et résultat des contrôles déterministes. Enregistrement
/// séparé du JSON brut ; rien n'est persisté par ce module et le flux
/// courant reste sur v1.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NormalizedExtractionV2 {
    pub record_schema_version: String,
    pub source_schema_version: String,
    pub tenant_country_code: CountryCode,
    pub pack_provenance: PackProvenance,
    /// Provenance du pack d'extraction v2 (fragments) rattaché à cette
    /// normalisation, distincte du Country Pack v1 ci-dessus.
    pub extraction_v2_pack_provenance: ExtractionV2PackProvenance,
    pub extraction: ExtractionV2,
    pub validation: ExtractionV2Validation,
}

/// Valide un payload contre `extraction.schema.v2.json`.
pub fn validate_extraction_v2_schema(payload: &Value) -> Result<(), ExtractionV2Error> {
    let schema: Value = serde_json::from_str(EXTRACTION_V2_SCHEMA)
        .map_err(|_| ExtractionV2Error::InvalidRecord("schéma v2 illisible".to_owned()))?;
    let validator = jsonschema::validator_for(&schema)
        .map_err(|_| ExtractionV2Error::InvalidRecord("schéma v2 invalide".to_owned()))?;
    let errors = validator
        .iter_errors(payload)
        .map(|error| error.instance_path().to_string())
        .collect::<Vec<_>>();
    if errors.is_empty() {
        Ok(())
    } else {
        Err(ExtractionV2Error::SchemaValidation(errors.join(", ")))
    }
}

/// Assemble le prompt v2 : instructions OCR communes du prompt cœur +
/// fragment du sous-type chargé depuis `prompts/extraction-v2/`, hors
/// Country Pack — les packs v1 restent intacts, version et hash
/// inchangés. Le pack résolu ne sert qu'à identifier le pays ; aucun
/// repli sur un autre pays. Lecture seule : le flux courant v1
/// n'utilise pas ce prompt.
pub fn extraction_v2_prompt(
    pack: &ResolvedCountryPack,
    subtype: DocumentSubtypeV2,
) -> Option<String> {
    let rules = embedded_extraction_v2_prompt_rules(pack.manifest().country_code).ok()?;
    let fragment = rules.fragment(subtype.as_str())?;
    Some(format!(
        "{}\n\n## Fragment extraction v2 {} — sous-type {}\n{}",
        EXTRACTION_V2_CORE_PROMPT.trim_end(),
        country_code_str(pack.manifest().country_code),
        subtype.as_str(),
        fragment
    ))
}

/// Normalise une extraction v2 brute : validation du schéma, lecture
/// du pack résolu et contrôles déterministes. Les valeurs extraites,
/// les confiances par champ et `confidence_bp` sont conservées telles
/// quelles ; un total incohérent est signalé, jamais corrigé.
pub fn normalize_extraction_v2(
    raw: &Value,
    context: &ExtractionV2Context,
    pack: &ResolvedCountryPack,
) -> Result<NormalizedExtractionV2, ExtractionV2Error> {
    if !valid_date(&context.reference_date) {
        return Err(ExtractionV2Error::InvalidReferenceDate(
            context.reference_date.clone(),
        ));
    }
    if pack.manifest().country_code != context.tenant_country {
        return Err(ExtractionV2Error::PackCountryMismatch {
            expected: country_code_str(context.tenant_country).to_owned(),
            actual: country_code_str(pack.manifest().country_code).to_owned(),
        });
    }
    validate_extraction_v2_schema(raw)?;
    let declared: ExtractionV2 = serde_json::from_value(raw.clone())
        .map_err(|error| ExtractionV2Error::InvalidRecord(error.to_string()))?;
    // Format unique de chemin de champ, identique au schéma et au
    // prompt. Invalide ou inconnu : rejet explicite, jamais ignoré.
    for field in &declared.quality.field_confidence {
        parse_field_path(&field.field_path)
            .filter(|segments| resolve_field_path(raw, segments).is_some())
            .ok_or_else(|| ExtractionV2Error::InvalidFieldPath(field.field_path.clone()))?;
    }
    let extraction_v2_pack_provenance = embedded_extraction_v2_prompt_rules(context.tenant_country)
        .map(|rules| rules.provenance())
        .map_err(|error| ExtractionV2Error::InvalidRecord(error.to_string()))?;
    // Contradiction statut/valeur : un champ marqué absent ou
    // illisible ne peut pas porter de valeur dans la sortie
    // normalisée. Scalaire/objet : `null` sur un clone. Collection
    // du schéma (Vec, jamais nullable) : `[]`, jamais `null` —
    // sinon la relecture du clone échoue en
    // « invalid type: null, expected a sequence ». Le JSON brut
    // d'entrée n'est jamais modifié, et le statut déclaré reste
    // porté par les flags : une collection illisible représentée
    // vide n'est pas assimilée à lue.
    let (sanitized, contradicted_paths) = sanitize_declared(raw, &declared);
    let extraction: ExtractionV2 = serde_json::from_value(sanitized)
        .map_err(|error| ExtractionV2Error::InvalidRecord(error.to_string()))?;
    if extraction.schema_version != "2" {
        return Err(ExtractionV2Error::InvalidRecord(format!(
            "schema_version {} non supportée",
            extraction.schema_version
        )));
    }
    let validation = validate_extraction(
        &extraction,
        &declared.quality,
        context,
        pack,
        &contradicted_paths,
    );
    Ok(NormalizedExtractionV2 {
        record_schema_version: "2".to_owned(),
        source_schema_version: extraction.schema_version.clone(),
        tenant_country_code: context.tenant_country,
        pack_provenance: pack.provenance(),
        extraction_v2_pack_provenance,
        extraction,
        validation,
    })
}

/// Équivalent JSON de [`normalize_extraction_v2`].
pub fn normalize_extraction_v2_json(
    raw_json: &str,
    context: &ExtractionV2Context,
    pack: &ResolvedCountryPack,
) -> Result<NormalizedExtractionV2, ExtractionV2Error> {
    let raw: Value = serde_json::from_str(raw_json).map_err(|_| ExtractionV2Error::InvalidJson)?;
    normalize_extraction_v2(&raw, context, pack)
}

/// Extraction normalisée attendue depuis le brut (#138, 3e revue) :
/// le seul écart admis est la mise à `null` d'un champ marqué absent
/// ou illisible alors qu'une valeur était lue (collection du
/// schéma : `[]`, jamais `null`). Tout autre écart —
/// montant lu devenu `null`, clé disparue, valeur modifiée — n'aurait
/// pas été produit par le normaliseur. Renvoie aussi les chemins
/// contredits, qui doivent porter le flag correspondant.
pub fn expected_normalized_extraction(
    raw: &Value,
) -> Result<(Value, Vec<String>), ExtractionV2Error> {
    validate_extraction_v2_schema(raw)?;
    let declared: ExtractionV2 = serde_json::from_value(raw.clone())
        .map_err(|error| ExtractionV2Error::InvalidRecord(error.to_string()))?;
    for field in &declared.quality.field_confidence {
        parse_field_path(&field.field_path)
            .filter(|segments| resolve_field_path(raw, segments).is_some())
            .ok_or_else(|| ExtractionV2Error::InvalidFieldPath(field.field_path.clone()))?;
    }
    let (mut sanitized, contradicted_paths) = sanitize_declared(raw, &declared);
    // Champ additif AIRSI : le normaliseur sérialise toujours la
    // clé (`null` si absente) ; un brut antérieur sans la clé
    // attend donc `null`, pas une clé disparue ni une valeur.
    if let Some(lines) = sanitized["lines"].as_array_mut() {
        for line in lines {
            if let Some(object) = line.as_object_mut() {
                object
                    .entry("airsi_rate_printed_bp".to_owned())
                    .or_insert(Value::Null);
            }
        }
    }
    Ok((sanitized, contradicted_paths))
}

/// Collections entières du schéma v2 (`Vec`, type `array` non
/// nullable) et
/// leur rôle dans la proposition. Facultative absente/illisible :
/// représentée `[]`, statut conservé en flag, pas de blocage à
/// elle seule. Indispensable illisible (lignes de facture, lignes
/// de relevé, confiances par champ) : représentée `[]` pour rester
/// lisible, mais le flag chemin+motif bloque la proposition et
/// route le dossier en tri BLOCKED côté consommateur — jamais
/// assimilée à une collection lue vide.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CollectionKind {
    Optional,
    Indispensable,
}

fn collection_kind(field_path: &str) -> Option<CollectionKind> {
    match field_path {
        "parties.supplier.tax_identifiers"
        | "parties.client.tax_identifiers"
        | "tax_evidence.exemptions"
        | "penalties"
        | "quality.flags" => Some(CollectionKind::Optional),
        "lines" | "statement.lines" | "quality.field_confidence" => {
            Some(CollectionKind::Indispensable)
        }
        _ => None,
    }
}

/// Clone assaini partagé normalisation/relecture : même écart
/// admis des deux côtés, brut intact. Renvoie aussi les chemins
/// contredits (valeur présente malgré ABSENT/UNREADABLE ; pour une
/// collection, tableau non vide retiré — un tableau déjà vide ne
/// contredit rien, son statut reste porté par le flag qualité).
fn sanitize_declared(raw: &Value, declared: &ExtractionV2) -> (Value, Vec<String>) {
    let mut sanitized = raw.clone();
    let mut contradicted_paths = Vec::new();
    for field in &declared.quality.field_confidence {
        if field.status == FieldStatusV2::Read {
            continue;
        }
        let removed = if collection_kind(&field.field_path).is_some() {
            empty_collection_at_path(&mut sanitized, &field.field_path)
        } else {
            null_value_at_path(&mut sanitized, &field.field_path)
        };
        if removed {
            contradicted_paths.push(field.field_path.clone());
        }
    }
    (sanitized, contradicted_paths)
}

/// Représente vide la collection au chemin si elle porte des
/// éléments. Renvoie `true` si des éléments ont été retirés.
fn empty_collection_at_path(root: &mut Value, field_path: &str) -> bool {
    let Some(segments) = parse_field_path(field_path) else {
        return false;
    };
    let mut current = root;
    for segment in &segments {
        let Some(next) = current.get_mut(segment.name) else {
            return false;
        };
        current = next;
        if let Some(index) = segment.index {
            let Some(next) = current.get_mut(index) else {
                return false;
            };
            current = next;
        }
    }
    match current.as_array() {
        Some(items) if !items.is_empty() => {
            *current = Value::Array(Vec::new());
            true
        }
        _ => false,
    }
}

fn country_code_str(country: CountryCode) -> &'static str {
    match country {
        CountryCode::Ci => "CI",
        CountryCode::Tg => "TG",
        CountryCode::Sn => "SN",
    }
}

fn valid_date(date: &str) -> bool {
    if date.len() != 10
        || !date.bytes().enumerate().all(|(index, byte)| match index {
            4 | 7 => byte == b'-',
            _ => byte.is_ascii_digit(),
        })
    {
        return false;
    }
    let parsed = (
        date[0..4].parse::<u32>(),
        date[5..7].parse::<u32>(),
        date[8..10].parse::<u32>(),
    );
    let (Ok(year), Ok(month), Ok(day)) = parsed else {
        return false;
    };
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days_in_month = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    day >= 1 && day <= days_in_month
}

struct Flags {
    flags: Vec<ValidationFlagV2>,
    seen: BTreeSet<(ValidationFlagCodeV2, String, String)>,
}

impl Flags {
    fn new() -> Self {
        Self {
            flags: Vec::new(),
            seen: BTreeSet::new(),
        }
    }

    fn push(&mut self, code: ValidationFlagCodeV2, field_path: &str, detail: &str) {
        let key = (code, field_path.to_owned(), detail.to_owned());
        if self.seen.insert(key) {
            self.flags.push(ValidationFlagV2 {
                code,
                field_path: field_path.to_owned(),
                detail: detail.to_owned(),
            });
        }
    }

    fn missing(&mut self, field_path: &str) {
        if self.flags.iter().any(|flag| {
            flag.code == ValidationFlagCodeV2::UnreadableValue && flag.field_path == field_path
        }) {
            return;
        }
        self.push(
            ValidationFlagCodeV2::MissingValue,
            field_path,
            "valeur absente ou illisible, laissée à null",
        );
    }
}

fn difference_status(difference: i128) -> CheckStatusV2 {
    if difference == 0 {
        CheckStatusV2::Consistent
    } else if difference.abs() <= i128::from(EXTRACTION_TOTALS_TOLERANCE_XOF) {
        CheckStatusV2::WithinTolerance
    } else {
        CheckStatusV2::Inconsistent
    }
}

/// Format unique de chemin de champ v2, identique au schéma
/// (`field_path.pattern`) et au prompt cœur : segments `snake_case`
/// séparés par des points, indice de tableau accolé entre crochets
/// (`totals.total_ttc`, `lines[0].amount_xof`). Tout autre format
/// renvoie `None` et est rejeté par l'appelant.
fn parse_field_path(field_path: &str) -> Option<Vec<FieldPathSegment<'_>>> {
    if field_path.is_empty() {
        return None;
    }
    let mut segments = Vec::new();
    for part in field_path.split('.') {
        let (name, index) = match part.split_once('[') {
            Some((name, rest)) => {
                let digits = rest.strip_suffix(']')?;
                if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                (name, Some(digits.parse::<usize>().ok()?))
            }
            None => (part, None),
        };
        let mut chars = name.chars();
        let first = chars.next()?;
        if !first.is_ascii_lowercase()
            || !chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        {
            return None;
        }
        segments.push(FieldPathSegment { name, index });
    }
    Some(segments)
}

struct FieldPathSegment<'a> {
    name: &'a str,
    index: Option<usize>,
}

fn resolve_field_path<'a>(root: &'a Value, segments: &[FieldPathSegment<'_>]) -> Option<&'a Value> {
    let mut current = root;
    for segment in segments {
        current = current.get(segment.name)?;
        if let Some(index) = segment.index {
            current = current.get(index)?;
        }
    }
    Some(current)
}

/// Met à `null` la valeur au chemin si elle existe et n'est pas déjà
/// `null`. Renvoie `true` si une valeur a été retirée. Le chemin a
/// été validé et résolu avant l'appel.
fn null_value_at_path(root: &mut Value, field_path: &str) -> bool {
    let Some(segments) = parse_field_path(field_path) else {
        return false;
    };
    let mut current = root;
    for segment in &segments {
        let Some(next) = current.get_mut(segment.name) else {
            return false;
        };
        current = next;
        if let Some(index) = segment.index {
            let Some(next) = current.get_mut(index) else {
                return false;
            };
            current = next;
        }
    }
    if current.is_null() {
        return false;
    }
    *current = Value::Null;
    true
}

fn validate_extraction(
    extraction: &ExtractionV2,
    declared_quality: &QualityV2,
    context: &ExtractionV2Context,
    pack: &ResolvedCountryPack,
    contradicted_paths: &[String],
) -> ExtractionV2Validation {
    let mut flags = Flags::new();
    for field_path in contradicted_paths {
        flags.push(
            ValidationFlagCodeV2::FieldValueContradictsStatus,
            field_path,
            if collection_kind(field_path).is_some() {
                "collection marquée absente ou illisible mais éléments présents ; représentée vide dans la sortie normalisée, JSON brut inchangé"
            } else {
                "champ marqué absent ou illisible mais valeur présente ; mise à null dans la sortie normalisée, JSON brut inchangé"
            },
        );
    }

    validate_currency_country(extraction, context, &mut flags);
    validate_subtype_coherence(extraction, &mut flags);
    validate_quality(declared_quality, &mut flags);
    validate_parties(extraction, &mut flags);
    let issue_date = validate_document_dates(extraction, context, &mut flags);
    validate_pack_period(extraction, pack, issue_date.as_deref(), &mut flags);
    let (totals_check, totals_difference_xof) = validate_totals(extraction, &mut flags);
    let lines_sum_check =
        validate_lines(extraction, context, pack, issue_date.as_deref(), &mut flags);
    validate_penalties(extraction, &mut flags);
    let certified_amounts_check = validate_certification(extraction, context, &mut flags);
    validate_tax_evidence(extraction, context, issue_date.as_deref(), &mut flags);
    let statement_balance_check = validate_statement(extraction, &mut flags);
    validate_mobile_money(extraction, &mut flags);

    let status = if flags.flags.is_empty() {
        ValidationStatusV2::Valid
    } else {
        ValidationStatusV2::Flagged
    };
    ExtractionV2Validation {
        status,
        flags: flags.flags,
        totals_check,
        lines_sum_check,
        certified_amounts_check,
        statement_balance_check,
        totals_difference_xof,
    }
}

fn validate_currency_country(
    extraction: &ExtractionV2,
    context: &ExtractionV2Context,
    flags: &mut Flags,
) {
    match extraction.currency {
        CurrencyV2::Xof => {}
        CurrencyV2::Other => flags.push(
            ValidationFlagCodeV2::NonXofCurrency,
            "currency",
            "devise autre que XOF constatée ; aucun taux de change appliqué",
        ),
        CurrencyV2::Unreadable => flags.push(
            ValidationFlagCodeV2::UnreadableCurrency,
            "currency",
            "devise illisible ; XOF non supposé",
        ),
    }
    let detected = match extraction.country_code_detected {
        CountryDetectedV2::Ci => Some(CountryCode::Ci),
        CountryDetectedV2::Tg => Some(CountryCode::Tg),
        CountryDetectedV2::Sn => Some(CountryCode::Sn),
        CountryDetectedV2::Other => None,
        CountryDetectedV2::Unknown => {
            flags.push(
                ValidationFlagCodeV2::CountryUnknown,
                "country_code_detected",
                "pays de la pièce inconnu ; routage du tenant inchangé",
            );
            return;
        }
    };
    if detected != Some(context.tenant_country) {
        flags.push(
            ValidationFlagCodeV2::CountryMismatch,
            "country_code_detected",
            "pays constaté différent du pays du tenant ; aucun reroutage",
        );
    }
}

fn validate_subtype_coherence(extraction: &ExtractionV2, flags: &mut Flags) {
    let subtype = extraction.document_subtype;
    let coherent = match subtype {
        DocumentSubtypeV2::BankStatement => {
            extraction.document_type == DocumentTypeV2::BankStatement
        }
        DocumentSubtypeV2::MobileMoneyProof => matches!(
            extraction.document_type,
            DocumentTypeV2::MobileMoneyStatement
                | DocumentTypeV2::PurchaseInvoice
                | DocumentTypeV2::Other
        ),
        _ => matches!(
            extraction.document_type,
            DocumentTypeV2::PurchaseInvoice | DocumentTypeV2::SalesInvoice
        ),
    };
    if !coherent {
        flags.push(
            ValidationFlagCodeV2::SubtypeDocumentTypeMismatch,
            "document_subtype",
            "sous-type incohérent avec le type de document",
        );
    }
    match subtype {
        DocumentSubtypeV2::Fne if extraction.certification.kind != CertificationKindV2::Fne => {
            flags.push(
                ValidationFlagCodeV2::CertificationSubtypeMismatch,
                "certification.kind",
                "sous-type FNE sans certification FNE constatée",
            );
        }
        DocumentSubtypeV2::Rne if extraction.certification.kind != CertificationKindV2::Rne => {
            flags.push(
                ValidationFlagCodeV2::CertificationSubtypeMismatch,
                "certification.kind",
                "sous-type RNE sans certification RNE constatée",
            );
        }
        DocumentSubtypeV2::NonFneInvoice
            if matches!(
                extraction.certification.kind,
                CertificationKindV2::Fne | CertificationKindV2::Rne
            ) =>
        {
            flags.push(
                ValidationFlagCodeV2::CertificationSubtypeMismatch,
                "certification.kind",
                "sous-type non_FNE_invoice avec certification FNE/RNE constatée",
            );
        }
        _ => {}
    }
}

fn validate_quality(declared_quality: &QualityV2, flags: &mut Flags) {
    // Flags déclarés (brut), pas ceux du normalisé : si
    // `quality.flags` est marquée absente/illisible, elle est
    // représentée vide au normalisé, mais un warning brut
    // bloquant (SUSPECTED_ALTERED, MULTI_PAGE_INCOMPLETE, ...)
    // doit conserver son refus dur côté consommateur — jamais
    // perdu par le vidage. Collection vide déclarée : aucun
    // flag fabriqué, cas facultatif non bloquant conservé.
    for flag in &declared_quality.flags {
        flags.push(
            ValidationFlagCodeV2::ModelQualityFlag,
            "quality.flags",
            flag.as_str(),
        );
    }
    let mut seen_paths = BTreeSet::new();
    // Statuts déclarés, pas ceux du normalisé : si
    // `quality.field_confidence` elle-même est marquée
    // absente/illisible, le normalisé la représente vide et ses
    // propres statuts disparaîtraient — le chemin et le motif
    // doivent survivre en flag (collection indispensable).
    for field in &declared_quality.field_confidence {
        if !seen_paths.insert(field.field_path.clone()) {
            flags.push(
                ValidationFlagCodeV2::DuplicateFieldConfidence,
                &field.field_path,
                "confiance par champ dupliquée pour ce chemin",
            );
        }
        match field.status {
            FieldStatusV2::Read => {}
            FieldStatusV2::Absent => {
                if collection_kind(&field.field_path).is_some() {
                    // Même garde que Flags::missing : un illisible
                    // déjà signalé sur ce chemin prime.
                    if !flags.flags.iter().any(|flag| {
                        flag.code == ValidationFlagCodeV2::UnreadableValue
                            && flag.field_path == field.field_path
                    }) {
                        flags.push(
                            ValidationFlagCodeV2::MissingValue,
                            &field.field_path,
                            "collection absente, représentée vide dans la sortie normalisée",
                        );
                    }
                } else {
                    flags.missing(&field.field_path);
                }
            }
            FieldStatusV2::Unreadable => flags.push(
                ValidationFlagCodeV2::UnreadableValue,
                &field.field_path,
                if collection_kind(&field.field_path).is_some() {
                    "collection illisible, représentée vide dans la sortie normalisée sans être assimilée à lue"
                } else {
                    "valeur illisible, laissée à null"
                },
            ),
        }
    }
}

fn validate_party(party: &PartyV2, path: &str, flags: &mut Flags) {
    let mut kinds = BTreeSet::new();
    for (index, identifier) in party.tax_identifiers.iter().enumerate() {
        let identifier_path = format!("{path}.tax_identifiers[{index}]");
        if !kinds.insert(identifier.kind) {
            flags.push(
                ValidationFlagCodeV2::DuplicateTaxIdentifierKind,
                &identifier_path,
                "même nature d'identifiant fiscal répétée pour cette partie",
            );
        }
        match (identifier.kind, &identifier.value) {
            (TaxIdentifierKindV2::Absent, Some(_)) => flags.push(
                ValidationFlagCodeV2::TaxIdentifierInconsistent,
                &identifier_path,
                "identifiant marqué absent mais valeur présente",
            ),
            (TaxIdentifierKindV2::Absent, None) => {}
            (_, None) => flags.missing(&format!("{identifier_path}.value")),
            (_, Some(_)) => {}
        }
        // Aucun format d'identifiant n'est contrôlé : le pack ne
        // contient aucune règle de format validée (#113).
    }
}

fn validate_parties(extraction: &ExtractionV2, flags: &mut Flags) {
    validate_party(&extraction.parties.supplier, "parties.supplier", flags);
    validate_party(&extraction.parties.client, "parties.client", flags);
    if extraction.document_subtype.is_invoice_like()
        && extraction.parties.supplier.legal_name.is_none()
    {
        flags.missing("parties.supplier.legal_name");
    }
}

fn check_date(value: &Option<String>, field_path: &str, flags: &mut Flags) -> Option<String> {
    match value {
        Some(date) if valid_date(date) => Some(date.clone()),
        Some(_) => {
            flags.push(
                ValidationFlagCodeV2::InvalidDate,
                field_path,
                "date invalide, format attendu YYYY-MM-DD",
            );
            None
        }
        None => None,
    }
}

fn validate_document_dates(
    extraction: &ExtractionV2,
    context: &ExtractionV2Context,
    flags: &mut Flags,
) -> Option<String> {
    let document = &extraction.document;
    if extraction.document_subtype.is_invoice_like() {
        if document.number.is_none() && document.invoice_reference.is_none() {
            flags.missing("document.number");
        }
        if document.issue_date.is_none() {
            flags.missing("document.issue_date");
        }
    }
    if extraction.document_subtype == DocumentSubtypeV2::CreditNote
        && document.original_invoice_reference.is_none()
    {
        flags.push(
            ValidationFlagCodeV2::MissingOriginalInvoiceReference,
            "document.original_invoice_reference",
            "référence de la facture d'origine absente ou illisible, laissée à null",
        );
    }
    let issue_date = check_date(&document.issue_date, "document.issue_date", flags);
    let due_date = check_date(&document.due_date, "document.due_date", flags);
    let service_start = check_date(
        &document.service_period.start_date,
        "document.service_period.start_date",
        flags,
    );
    let service_end = check_date(
        &document.service_period.end_date,
        "document.service_period.end_date",
        flags,
    );
    if let Some(issue) = &issue_date {
        if issue.as_str() > context.reference_date.as_str() {
            flags.push(
                ValidationFlagCodeV2::FutureIssueDate,
                "document.issue_date",
                "date d'émission postérieure à la date de référence",
            );
        }
        if let Some(due) = &due_date {
            if due.as_str() < issue.as_str() {
                flags.push(
                    ValidationFlagCodeV2::DueDateBeforeIssueDate,
                    "document.due_date",
                    "échéance antérieure à la date d'émission",
                );
            }
        }
    }
    if let (Some(start), Some(end)) = (&service_start, &service_end) {
        if start.as_str() > end.as_str() {
            flags.push(
                ValidationFlagCodeV2::ServicePeriodInverted,
                "document.service_period",
                "période de service inversée",
            );
        }
    }
    issue_date
}

fn validate_pack_period(
    extraction: &ExtractionV2,
    pack: &ResolvedCountryPack,
    issue_date: Option<&str>,
    flags: &mut Flags,
) {
    let Some(issue_date) = issue_date else {
        return;
    };
    let manifest = pack.manifest();
    if issue_date < manifest.effective_from.as_str()
        || issue_date > manifest.effective_to_or_open_ended()
    {
        flags.push(
            ValidationFlagCodeV2::PackNotEffectiveOnDocumentDate,
            "document.issue_date",
            "document hors période d'effet du pack lu ; aucune réinterprétation",
        );
    }
    let _ = extraction;
}

fn validate_totals(extraction: &ExtractionV2, flags: &mut Flags) -> (CheckStatusV2, Option<i64>) {
    let subtype = extraction.document_subtype;
    if !subtype.is_invoice_like() {
        return (CheckStatusV2::NotApplicable, None);
    }
    let totals = &extraction.totals;
    if subtype.is_receipt() {
        if totals.total_ttc.is_none() {
            flags.missing("totals.total_ttc");
        }
    } else {
        if totals.total_ht.is_none() {
            flags.missing("totals.total_ht");
        }
        if totals.total_vat.is_none() {
            flags.missing("totals.total_vat");
        }
        if totals.total_ttc.is_none() {
            flags.missing("totals.total_ttc");
        }
    }
    let (Some(ht), Some(vat), Some(ttc)) = (totals.total_ht, totals.total_vat, totals.total_ttc)
    else {
        return (CheckStatusV2::Unknown, None);
    };
    let difference = i128::from(ttc) - (i128::from(ht) + i128::from(vat));
    let status = difference_status(difference);
    if status == CheckStatusV2::Inconsistent {
        flags.push(
            ValidationFlagCodeV2::TotalsInconsistent,
            "totals",
            "HT + TVA différent du TTC au-delà de la tolérance de 5 XOF ; montants inchangés",
        );
    }
    let difference_xof = i64::try_from(difference).ok();
    if difference_xof.is_none() {
        flags.push(
            ValidationFlagCodeV2::AmountOverflow,
            "totals",
            "écart de totaux hors capacité i64",
        );
    }
    (status, difference_xof)
}

fn allowed_printed_vat_rates(
    pack: &ResolvedCountryPack,
    country: CountryCode,
    date: &str,
) -> Vec<(u32, bool)> {
    pack.tax_rule_book()
        .rules
        .iter()
        .filter(|rule| {
            rule.country == country
                && rule.kind == TaxRuleKind::Vat
                && rule
                    .effective_from
                    .as_deref()
                    .map_or(true, |from| from <= date)
                && rule.effective_to.as_deref().map_or(true, |to| to >= date)
        })
        .filter_map(|rule| rule.rate_bp.map(|rate| (rate, rule.verified)))
        .collect()
}

fn validate_lines(
    extraction: &ExtractionV2,
    context: &ExtractionV2Context,
    pack: &ResolvedCountryPack,
    issue_date: Option<&str>,
    flags: &mut Flags,
) -> CheckStatusV2 {
    let subtype = extraction.document_subtype;
    if !subtype.is_invoice_like() {
        return CheckStatusV2::NotApplicable;
    }
    if extraction.lines.is_empty() && !subtype.is_receipt() {
        flags.push(
            ValidationFlagCodeV2::MissingLines,
            "lines",
            "aucune ligne détaillée extraite",
        );
    }
    let rate_date = issue_date.unwrap_or(&context.reference_date);
    let manifest = pack.manifest();
    let pack_effective = issue_date.map_or(true, |date| {
        date >= manifest.effective_from.as_str() && date <= manifest.effective_to_or_open_ended()
    });
    let allowed_rates = if pack_effective {
        allowed_printed_vat_rates(pack, context.tenant_country, rate_date)
    } else {
        Vec::new()
    };

    let mut sums = [0i128; 3];
    let mut sums_complete = !extraction.lines.is_empty();
    for (index, line) in extraction.lines.iter().enumerate() {
        let path = format!("lines[{index}]");
        if line.description.is_none() {
            flags.missing(&format!("{path}.description"));
        }
        for (field, amount) in [
            ("amount_ht", line.amount_ht),
            ("vat_amount", line.vat_amount),
            ("amount_ttc", line.amount_ttc),
        ] {
            if amount.is_none() && !subtype.is_receipt() {
                flags.missing(&format!("{path}.{field}"));
            }
        }
        if let (Some(ht), Some(vat), Some(ttc)) = (line.amount_ht, line.vat_amount, line.amount_ttc)
        {
            let difference = i128::from(ttc) - (i128::from(ht) + i128::from(vat));
            if difference_status(difference) == CheckStatusV2::Inconsistent {
                flags.push(
                    ValidationFlagCodeV2::LineTotalsInconsistent,
                    &path,
                    "HT + TVA de ligne différent du TTC au-delà de 5 XOF ; montants inchangés",
                );
            }
            sums[0] += i128::from(ht);
            sums[1] += i128::from(vat);
            sums[2] += i128::from(ttc);
        } else {
            sums_complete = false;
        }
        if let (Some(quantity), Some(unit_price), Some(ht)) = (
            line.quantity_milliunits,
            line.unit_price_xof,
            line.amount_ht,
        ) {
            // quantité (milli-unités) × prix unitaire, comparé au HT
            // en milli-XOF : contrôle d'extraction à 5 XOF près.
            let expected_milli = i128::from(quantity) * i128::from(unit_price);
            let difference_milli = i128::from(ht) * 1000 - expected_milli;
            if difference_milli.abs() > i128::from(EXTRACTION_TOTALS_TOLERANCE_XOF) * 1000 {
                flags.push(
                    ValidationFlagCodeV2::QuantityUnitPriceInconsistent,
                    &path,
                    "quantité × prix unitaire différent du HT au-delà de 5 XOF ; montants inchangés",
                );
            }
        }
        match line.vat_rate_printed_bp {
            Some(0) => {
                // TVA imprimée à 0 : constat d'extraction, pas une
                // règle du pack ni une autorisation de déduction.
            }
            Some(rate) if pack_effective => {
                let matching: Vec<bool> = allowed_rates
                    .iter()
                    .filter(|(allowed, _)| *allowed == rate)
                    .map(|(_, verified)| *verified)
                    .collect();
                if matching.is_empty() {
                    flags.push(
                        ValidationFlagCodeV2::PrintedVatRateNotInPack,
                        &format!("{path}.vat_rate_printed_bp"),
                        "taux imprimé absent des règles TVA du pack résolu à la date du document",
                    );
                } else if matching.iter().all(|verified| !verified) {
                    flags.push(
                        ValidationFlagCodeV2::UnverifiedPrintedVatRate,
                        &format!("{path}.vat_rate_printed_bp"),
                        "taux imprimé présent dans le pack mais règle non vérifiée",
                    );
                }
            }
            Some(_) => {}
            None => {
                if line.vat_amount.is_some_and(|vat| vat != 0) {
                    flags.push(
                        ValidationFlagCodeV2::MissingPrintedVatRate,
                        &format!("{path}.vat_rate_printed_bp"),
                        "montant de TVA présent sans taux imprimé lisible",
                    );
                }
            }
        }
    }

    let totals = &extraction.totals;
    let (Some(total_ht), Some(total_vat), Some(total_ttc)) =
        (totals.total_ht, totals.total_vat, totals.total_ttc)
    else {
        return CheckStatusV2::Unknown;
    };
    if !sums_complete {
        return CheckStatusV2::Unknown;
    }
    let differences = [
        i128::from(total_ht) - sums[0],
        i128::from(total_vat) - sums[1],
        i128::from(total_ttc) - sums[2],
    ];
    let worst = differences
        .iter()
        .map(|difference| difference.abs())
        .max()
        .unwrap_or(0);
    let status = if worst == 0 {
        CheckStatusV2::Consistent
    } else if worst <= i128::from(EXTRACTION_TOTALS_TOLERANCE_XOF) {
        CheckStatusV2::WithinTolerance
    } else {
        CheckStatusV2::Inconsistent
    };
    if status == CheckStatusV2::Inconsistent {
        flags.push(
            ValidationFlagCodeV2::LinesSumInconsistent,
            "lines",
            "somme des lignes différente des totaux au-delà de 5 XOF ; montants inchangés",
        );
    }
    status
}

fn validate_penalties(extraction: &ExtractionV2, flags: &mut Flags) {
    if extraction.penalties.is_empty() {
        return;
    }
    let mut sum = 0i128;
    let mut complete = true;
    for (index, penalty) in extraction.penalties.iter().enumerate() {
        match penalty.amount_xof {
            Some(amount) => sum += i128::from(amount),
            None => {
                complete = false;
                flags.missing(&format!("penalties[{index}].amount_xof"));
            }
        }
    }
    match extraction.totals.penalties_xof {
        Some(total) if complete => {
            let difference = i128::from(total) - sum;
            if difference_status(difference) == CheckStatusV2::Inconsistent {
                flags.push(
                    ValidationFlagCodeV2::PenaltiesInconsistent,
                    "totals.penalties_xof",
                    "total des pénalités différent de la somme des pénalités au-delà de 5 XOF",
                );
            }
        }
        Some(_) => {}
        None => flags.missing("totals.penalties_xof"),
    }
}

fn validate_certification(
    extraction: &ExtractionV2,
    context: &ExtractionV2Context,
    flags: &mut Flags,
) -> CheckStatusV2 {
    let certification = &extraction.certification;
    let certified = matches!(
        certification.kind,
        CertificationKindV2::Fne | CertificationKindV2::Rne | CertificationKindV2::Fec
    );
    if certified {
        if certification.reference.is_none() && certification.serial_number.is_none() {
            flags.push(
                ValidationFlagCodeV2::MissingCertificationField,
                "certification.reference",
                "référence de certification absente ou illisible, laissée à null",
            );
        }
        if matches!(
            certification.kind,
            CertificationKindV2::Fne | CertificationKindV2::Rne
        ) && certification.ncc.is_none()
        {
            flags.push(
                ValidationFlagCodeV2::MissingCertificationField,
                "certification.ncc",
                "NCC absent ou illisible, laissé à null",
            );
        }
        match certification.qr_code_present {
            Some(true) => {
                if certification.qr_token_text.is_none() {
                    flags.push(
                        ValidationFlagCodeV2::QrTokenUnreadable,
                        "certification.qr_token_text",
                        "QR présent mais token illisible, laissé à null",
                    );
                }
            }
            Some(false) => flags.push(
                ValidationFlagCodeV2::MissingCertificationField,
                "certification.qr_code_present",
                "certification constatée sans QR code",
            ),
            None => flags.push(
                ValidationFlagCodeV2::MissingCertificationField,
                "certification.qr_code_present",
                "présence du QR code illisible, laissée à null",
            ),
        }
    }
    if certification.qr_code_present == Some(false) && certification.qr_token_text.is_some() {
        flags.push(
            ValidationFlagCodeV2::CertificationInconsistent,
            "certification.qr_token_text",
            "token QR présent alors que le QR est marqué absent",
        );
    }
    if let Some(timestamp) = &certification.certification_timestamp {
        let date_part = timestamp.get(..10).unwrap_or(timestamp.as_str());
        if !valid_date(date_part) {
            flags.push(
                ValidationFlagCodeV2::InvalidDate,
                "certification.certification_timestamp",
                "horodatage de certification invalide",
            );
        } else if date_part > context.reference_date.as_str() {
            flags.push(
                ValidationFlagCodeV2::FutureIssueDate,
                "certification.certification_timestamp",
                "horodatage de certification postérieur à la date de référence",
            );
        }
    }

    let Some(amounts) = &certification.amounts else {
        return if certified {
            CheckStatusV2::Unknown
        } else {
            CheckStatusV2::NotApplicable
        };
    };
    let totals = &extraction.totals;
    let pairs = [
        (amounts.total_ht, totals.total_ht),
        (amounts.total_vat, totals.total_vat),
        (amounts.total_ttc, totals.total_ttc),
    ];
    if pairs
        .iter()
        .any(|(certified, ocr)| certified.is_none() || ocr.is_none())
    {
        return CheckStatusV2::Unknown;
    }
    let worst = pairs
        .iter()
        .filter_map(|(certified, ocr)| match (certified, ocr) {
            (Some(certified), Some(ocr)) => Some((i128::from(*certified) - i128::from(*ocr)).abs()),
            _ => None,
        })
        .max()
        .unwrap_or(0);
    let status = if worst == 0 {
        CheckStatusV2::Consistent
    } else if worst <= i128::from(EXTRACTION_TOTALS_TOLERANCE_XOF) {
        CheckStatusV2::WithinTolerance
    } else {
        CheckStatusV2::Inconsistent
    };
    if status == CheckStatusV2::Inconsistent {
        flags.push(
            ValidationFlagCodeV2::CertifiedAmountsInconsistent,
            "certification.amounts",
            "montants certifiés différents des montants OCR au-delà de 5 XOF ; montants inchangés",
        );
    }
    status
}

fn validate_tax_evidence(
    extraction: &ExtractionV2,
    context: &ExtractionV2Context,
    issue_date: Option<&str>,
    flags: &mut Flags,
) {
    let attestation = &extraction.tax_evidence.attestation;
    let expiry = check_date(
        &attestation.expiry_date,
        "tax_evidence.attestation.expiry_date",
        flags,
    );
    match attestation.status {
        AttestationStatusV2::PresentValidDate => {
            if attestation.expiry_date.is_none() {
                flags.missing("tax_evidence.attestation.expiry_date");
            } else if let Some(expiry) = &expiry {
                let compared_to = issue_date.unwrap_or(&context.reference_date);
                if expiry.as_str() < compared_to {
                    flags.push(
                        ValidationFlagCodeV2::TaxAttestationExpired,
                        "tax_evidence.attestation.expiry_date",
                        "attestation expirée à la date du document malgré le statut constaté",
                    );
                }
            }
        }
        AttestationStatusV2::PresentExpired => flags.push(
            ValidationFlagCodeV2::TaxAttestationExpired,
            "tax_evidence.attestation.status",
            "attestation de régularité fiscale expirée",
        ),
        AttestationStatusV2::PresentDateUnreadable => flags.push(
            ValidationFlagCodeV2::TaxAttestationDateUnreadable,
            "tax_evidence.attestation.expiry_date",
            "date d'expiration de l'attestation illisible, laissée à null",
        ),
        AttestationStatusV2::Absent | AttestationStatusV2::NotApplicable => {}
    }
    for (index, exemption) in extraction.tax_evidence.exemptions.iter().enumerate() {
        let path = format!("tax_evidence.exemptions[{index}]");
        let expiry = check_date(
            &exemption.expiry_date,
            &format!("{path}.expiry_date"),
            flags,
        );
        if exemption.status == ExemptionStatusV2::Present && exemption.reference.is_none() {
            flags.push(
                ValidationFlagCodeV2::MissingExemptionReference,
                &format!("{path}.reference"),
                "exonération constatée sans référence lisible, laissée à null",
            );
        }
        if let Some(expiry) = &expiry {
            let compared_to = issue_date.unwrap_or(&context.reference_date);
            if expiry.as_str() < compared_to {
                flags.push(
                    ValidationFlagCodeV2::ExemptionExpired,
                    &format!("{path}.expiry_date"),
                    "exonération expirée à la date du document",
                );
            }
        }
    }
}

fn validate_statement(extraction: &ExtractionV2, flags: &mut Flags) -> CheckStatusV2 {
    let subtype = extraction.document_subtype;
    let statement_expected = matches!(
        subtype,
        DocumentSubtypeV2::BankStatement | DocumentSubtypeV2::MobileMoneyProof
    );
    let Some(statement) = &extraction.statement else {
        if statement_expected {
            flags.push(
                ValidationFlagCodeV2::MissingStatement,
                "statement",
                "relevé attendu pour ce sous-type mais absent",
            );
            return CheckStatusV2::Unknown;
        }
        return CheckStatusV2::NotApplicable;
    };
    if !statement_expected {
        flags.push(
            ValidationFlagCodeV2::UnexpectedStatement,
            "statement",
            "relevé présent sur un sous-type facture/reçu",
        );
    }
    let period_start = check_date(
        &statement.period.start_date,
        "statement.period.start_date",
        flags,
    );
    let period_end = check_date(
        &statement.period.end_date,
        "statement.period.end_date",
        flags,
    );
    if statement_expected {
        if statement.period.start_date.is_none() {
            flags.missing("statement.period.start_date");
        }
        if statement.period.end_date.is_none() {
            flags.missing("statement.period.end_date");
        }
        if statement.opening_balance_xof.is_none() {
            flags.missing("statement.opening_balance_xof");
        }
        if statement.closing_balance_xof.is_none() {
            flags.missing("statement.closing_balance_xof");
        }
    }
    if let (Some(start), Some(end)) = (&period_start, &period_end) {
        if start.as_str() > end.as_str() {
            flags.push(
                ValidationFlagCodeV2::StatementPeriodInverted,
                "statement.period",
                "période de relevé inversée",
            );
        }
    }

    let mut complete =
        statement.opening_balance_xof.is_some() && statement.closing_balance_xof.is_some();
    let mut running = statement.opening_balance_xof.map(i128::from);
    for (index, line) in statement.lines.iter().enumerate() {
        let path = format!("statement.lines[{index}]");
        let value_date = check_date(&line.value_date, &format!("{path}.value_date"), flags);
        if line.value_date.is_none() {
            flags.missing(&format!("{path}.value_date"));
        }
        if let (Some(date), Some(start), Some(end)) = (&value_date, &period_start, &period_end) {
            if date.as_str() < start.as_str() || date.as_str() > end.as_str() {
                flags.push(
                    ValidationFlagCodeV2::StatementLineOutsidePeriod,
                    &format!("{path}.value_date"),
                    "ligne de relevé hors période",
                );
            }
        }
        let Some(amount) = line.amount_xof else {
            complete = false;
            flags.missing(&format!("{path}.amount_xof"));
            continue;
        };
        if line.is_fee && amount >= 0 {
            flags.push(
                ValidationFlagCodeV2::FeeLineNotNegative,
                &format!("{path}.amount_xof"),
                "ligne de frais non négative ; frais toujours séparés du principal",
            );
        }
        if let Some(balance) = running {
            let expected = balance + i128::from(amount);
            if let Some(balance_after) = line.balance_after_xof {
                if i128::from(balance_after) != expected {
                    flags.push(
                        ValidationFlagCodeV2::StatementRunningBalanceInconsistent,
                        &format!("{path}.balance_after_xof"),
                        "solde après ligne incohérent ; montants inchangés",
                    );
                }
                running = Some(i128::from(balance_after));
            } else {
                running = Some(expected);
            }
        }
    }
    if !complete {
        return CheckStatusV2::Unknown;
    }
    match (running, statement.closing_balance_xof) {
        (Some(balance), Some(closing)) if balance == i128::from(closing) => {
            CheckStatusV2::Consistent
        }
        (Some(_), Some(_)) => {
            flags.push(
                ValidationFlagCodeV2::StatementBalanceInconsistent,
                "statement.closing_balance_xof",
                "solde d'ouverture + lignes différent du solde de clôture ; montants inchangés",
            );
            CheckStatusV2::Inconsistent
        }
        _ => CheckStatusV2::Unknown,
    }
}

fn validate_mobile_money(extraction: &ExtractionV2, flags: &mut Flags) {
    let mobile = &extraction.mobile_money;
    if extraction.document_subtype == DocumentSubtypeV2::MobileMoneyProof && !mobile.is_mobile_money
    {
        flags.push(
            ValidationFlagCodeV2::MobileMoneyInconsistent,
            "mobile_money.is_mobile_money",
            "preuve Mobile Money sans bloc Mobile Money constaté",
        );
    }
    if !mobile.is_mobile_money {
        return;
    }
    if mobile.transaction_id.is_none()
        && extraction.document_subtype == DocumentSubtypeV2::MobileMoneyProof
    {
        flags.missing("mobile_money.transaction_id");
    }
    if mobile.principal_amount_xof.is_none() {
        flags.missing("mobile_money.principal_amount_xof");
    }
    if mobile.operator_fee_amount_xof.is_none() {
        flags.missing("mobile_money.operator_fee_amount_xof");
    }
    if mobile.principal_amount_xof.is_some_and(|amount| amount < 0)
        || mobile
            .operator_fee_amount_xof
            .is_some_and(|amount| amount < 0)
    {
        flags.push(
            ValidationFlagCodeV2::MobileMoneyInconsistent,
            "mobile_money",
            "principal ou frais Mobile Money négatif ; sens porté par direction",
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_accounting::country_pack::CountryPackResolver;
    use serde_json::json;

    const GOLDEN_CASES: [(&str, &str, CountryCode, &str, &str); 9] = [
        (
            "invoice",
            include_str!("../../../fixtures/extraction-v2/invoice.json"),
            CountryCode::Tg,
            "2026-04-15",
            include_str!("../../../fixtures/extraction-v2/expected/invoice.normalized.json"),
        ),
        (
            "simplified_receipt",
            include_str!("../../../fixtures/extraction-v2/simplified_receipt.json"),
            CountryCode::Ci,
            "2026-03-16",
            include_str!(
                "../../../fixtures/extraction-v2/expected/simplified_receipt.normalized.json"
            ),
        ),
        (
            "cash_receipt",
            include_str!("../../../fixtures/extraction-v2/cash_receipt.json"),
            CountryCode::Tg,
            "2026-04-12",
            include_str!("../../../fixtures/extraction-v2/expected/cash_receipt.normalized.json"),
        ),
        (
            "credit_note",
            include_str!("../../../fixtures/extraction-v2/credit_note.json"),
            CountryCode::Ci,
            "2026-03-21",
            include_str!("../../../fixtures/extraction-v2/expected/credit_note.normalized.json"),
        ),
        (
            "FNE",
            include_str!("../../../fixtures/extraction-v2/FNE.json"),
            CountryCode::Ci,
            "2026-03-11",
            include_str!("../../../fixtures/extraction-v2/expected/FNE.normalized.json"),
        ),
        (
            "RNE",
            include_str!("../../../fixtures/extraction-v2/RNE.json"),
            CountryCode::Ci,
            "2026-03-13",
            include_str!("../../../fixtures/extraction-v2/expected/RNE.normalized.json"),
        ),
        (
            "non_FNE_invoice",
            include_str!("../../../fixtures/extraction-v2/non_FNE_invoice.json"),
            CountryCode::Ci,
            "2026-03-14",
            include_str!(
                "../../../fixtures/extraction-v2/expected/non_FNE_invoice.normalized.json"
            ),
        ),
        (
            "bank_statement",
            include_str!("../../../fixtures/extraction-v2/bank_statement.json"),
            CountryCode::Tg,
            "2026-03-01",
            include_str!("../../../fixtures/extraction-v2/expected/bank_statement.normalized.json"),
        ),
        (
            "mobile_money_proof",
            include_str!("../../../fixtures/extraction-v2/mobile_money_proof.json"),
            CountryCode::Tg,
            "2026-03-06",
            include_str!(
                "../../../fixtures/extraction-v2/expected/mobile_money_proof.normalized.json"
            ),
        ),
    ];

    fn normalize_fixture(
        raw_json: &str,
        country: CountryCode,
        reference_date: &str,
    ) -> NormalizedExtractionV2 {
        let resolver = CountryPackResolver::embedded().expect("embedded packs");
        let pack = resolver.explicit_pack(country).expect("explicit pack");
        normalize_extraction_v2_json(
            raw_json,
            &ExtractionV2Context {
                tenant_country: country,
                reference_date: reference_date.to_owned(),
            },
            pack,
        )
        .expect("fixture v2 normalizes")
    }

    fn normalize_value(
        raw: &Value,
        country: CountryCode,
        reference_date: &str,
    ) -> NormalizedExtractionV2 {
        let resolver = CountryPackResolver::embedded().expect("embedded packs");
        let pack = resolver.explicit_pack(country).expect("explicit pack");
        normalize_extraction_v2(
            raw,
            &ExtractionV2Context {
                tenant_country: country,
                reference_date: reference_date.to_owned(),
            },
            pack,
        )
        .expect("payload v2 normalizes")
    }

    fn fixture_value(subtype: &str) -> Value {
        let (_, raw, _, _, _) = GOLDEN_CASES
            .iter()
            .find(|(name, _, _, _, _)| *name == subtype)
            .expect("golden case");
        serde_json::from_str(raw).expect("fixture JSON")
    }

    fn has_flag(normalized: &NormalizedExtractionV2, code: ValidationFlagCodeV2) -> bool {
        normalized
            .validation
            .flags
            .iter()
            .any(|flag| flag.code == code)
    }

    #[test]
    fn golden_v2_fixtures_match_expected_normalized_output() {
        let update = std::env::var_os("UPDATE_EXTRACTION_V2_GOLDEN").is_some();
        for (subtype, raw, country, reference_date, expected) in GOLDEN_CASES {
            let normalized = normalize_fixture(raw, country, reference_date);
            assert_eq!(normalized.extraction.document_subtype.as_str(), subtype);
            assert_eq!(normalized.record_schema_version, "2");
            assert_eq!(normalized.source_schema_version, "2");
            assert_eq!(
                normalized.pack_provenance.pack_id,
                CountryPackResolver::explicit_pack_id(country)
            );
            let actual = serde_json::to_value(&normalized).expect("normalized JSON");
            if update {
                let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../fixtures/extraction-v2/expected")
                    .join(format!("{subtype}.normalized.json"));
                let mut text = serde_json::to_string_pretty(&actual).expect("expected JSON text");
                text.push('\n');
                std::fs::write(path, text).expect("write golden expected");
            } else {
                let expected: Value =
                    serde_json::from_str(expected).expect("expected fixture JSON");
                assert_eq!(actual, expected, "golden v2 {subtype}");
            }
        }
    }

    #[test]
    fn airsi_printed_rate_v2_read_absent_unreadable_and_legacy_key() {
        // Lu : conservé tel quel dans le normalisé.
        let mut raw = fixture_value("invoice");
        raw["lines"][0]["airsi_rate_printed_bp"] = json!(200);
        raw["quality"]["field_confidence"]
            .as_array_mut()
            .unwrap()
            .push(json!({"field_path":"lines[0].airsi_rate_printed_bp","confidence_bp":9800,"status":"READ"}));
        let normalized = normalize_value(&raw, CountryCode::Tg, "2026-04-15");
        assert_eq!(
            normalized.extraction.lines[0].airsi_rate_printed_bp,
            Some(200)
        );

        // Présent illisible avec valeur contradictoire : null +
        // flag, valeur absente de toute la sortie, brut inchangé.
        let mut raw = fixture_value("invoice");
        raw["lines"][0]["airsi_rate_printed_bp"] = json!(200);
        raw["quality"]["field_confidence"]
            .as_array_mut()
            .unwrap()
            .push(json!({"field_path":"lines[0].airsi_rate_printed_bp","confidence_bp":0,"status":"UNREADABLE"}));
        let normalized = normalize_value(&raw, CountryCode::Tg, "2026-04-15");
        assert_eq!(normalized.extraction.lines[0].airsi_rate_printed_bp, None);
        assert!(has_flag(
            &normalized,
            ValidationFlagCodeV2::FieldValueContradictsStatus
        ));
        assert_eq!(raw["lines"][0]["airsi_rate_printed_bp"], 200);

        // Clé absente (enregistrement antérieur) : valide, null,
        // et l'attendu brut -> normalisé porte la clé à null.
        let raw = fixture_value("invoice");
        assert!(raw["lines"][0].get("airsi_rate_printed_bp").is_none());
        let normalized = normalize_value(&raw, CountryCode::Tg, "2026-04-15");
        assert_eq!(normalized.extraction.lines[0].airsi_rate_printed_bp, None);
        let (expected, _) = expected_normalized_extraction(&raw).expect("expected");
        assert!(expected["lines"][0]["airsi_rate_printed_bp"].is_null());
    }

    #[test]
    fn golden_illegible_and_inconsistent_cases_are_flagged_not_corrected() {
        let simplified = normalize_fixture(GOLDEN_CASES[1].1, CountryCode::Ci, "2026-03-16");
        assert_eq!(
            simplified.extraction.parties.supplier.tax_identifiers[0].value,
            None
        );
        assert_eq!(simplified.extraction.quality.overall_confidence_bp, 7000);
        assert_eq!(
            simplified.extraction.quality.field_confidence[0].confidence_bp,
            5000
        );
        assert!(has_flag(&simplified, ValidationFlagCodeV2::UnreadableValue));
        assert_eq!(simplified.validation.totals_check, CheckStatusV2::Unknown);

        let cash = normalize_fixture(GOLDEN_CASES[2].1, CountryCode::Tg, "2026-04-12");
        assert_eq!(cash.extraction.totals.total_ttc, Some(11806));
        assert_eq!(cash.validation.totals_difference_xof, Some(6));
        assert_eq!(cash.validation.totals_check, CheckStatusV2::Inconsistent);
        assert!(has_flag(&cash, ValidationFlagCodeV2::TotalsInconsistent));
    }

    #[test]
    fn totals_tolerance_boundary_is_five_xof_and_never_corrects_amounts() {
        for (difference, expected_status, flagged) in [
            (5, CheckStatusV2::WithinTolerance, false),
            (6, CheckStatusV2::Inconsistent, true),
            (-5, CheckStatusV2::WithinTolerance, false),
            (-6, CheckStatusV2::Inconsistent, true),
        ] {
            let mut raw = fixture_value("invoice");
            raw["totals"]["total_ttc"] = json!(118000 + difference);
            let normalized = normalize_value(&raw, CountryCode::Tg, "2026-04-15");
            assert_eq!(normalized.validation.totals_check, expected_status);
            assert_eq!(
                normalized.validation.totals_difference_xof,
                Some(difference)
            );
            assert_eq!(
                has_flag(&normalized, ValidationFlagCodeV2::TotalsInconsistent),
                flagged
            );
            assert_eq!(
                normalized.extraction.totals.total_ttc,
                Some(118000 + difference),
                "la tolérance ne corrige jamais le total extrait"
            );
        }
    }

    #[test]
    fn absent_or_unreadable_field_with_value_is_nulled_raw_unchanged() {
        let mut raw = fixture_value("invoice");
        // Valeurs présentes, mais statuts contradictoires.
        assert!(raw["totals"]["total_ttc"].is_number());
        assert!(raw["parties"]["supplier"]["legal_name"].is_string());
        for field in raw["quality"]["field_confidence"]
            .as_array_mut()
            .expect("field_confidence array")
        {
            if field["field_path"] == "totals.total_ttc" {
                field["status"] = json!("UNREADABLE");
            }
        }
        raw["quality"]["field_confidence"]
            .as_array_mut()
            .expect("field_confidence array")
            .push(json!({
                "field_path": "parties.supplier.legal_name",
                "confidence_bp": 0,
                "status": "ABSENT"
            }));
        let raw_before = raw.clone();
        let raw_text_before = serde_json::to_string(&raw).expect("raw JSON text");

        let normalized = normalize_value(&raw, CountryCode::Tg, "2026-04-15");

        assert_eq!(normalized.extraction.totals.total_ttc, None);
        assert_eq!(normalized.extraction.parties.supplier.legal_name, None);
        assert!(has_flag(
            &normalized,
            ValidationFlagCodeV2::FieldValueContradictsStatus
        ));
        let contradicted: Vec<_> = normalized
            .validation
            .flags
            .iter()
            .filter(|flag| flag.code == ValidationFlagCodeV2::FieldValueContradictsStatus)
            .map(|flag| flag.field_path.as_str())
            .collect();
        assert!(contradicted.contains(&"totals.total_ttc"));
        assert!(contradicted.contains(&"parties.supplier.legal_name"));
        // Le JSON brut d'entrée est inchangé, valeur et statut compris.
        assert_eq!(raw, raw_before);
        assert_eq!(
            serde_json::to_string(&raw).expect("raw JSON text after"),
            raw_text_before
        );
        assert!(raw["totals"]["total_ttc"].is_number());
    }

    /// Bug préprod 24/12 : une collection marquée ABSENT ou
    /// UNREADABLE était mise à `null` par le normaliseur, puis la
    /// relecture du clone échouait (« invalid type: null,
    /// expected a sequence »). Le brut préprod n'étant pas
    /// disponible, le chemin exact n'est pas confirmé : on couvre
    /// toutes les collections du schéma. Facultative : `[]` +
    /// statut en flag. Indispensable illisible : `[]` + chemin et
    /// motif en flag, jamais assimilée à lue (le consommateur
    /// bloque, dossier BLOCKED). Brut intact, relecture
    /// brut -> normalisé cohérente des deux côtés.
    #[test]
    fn absent_or_unreadable_collection_is_emptied_never_nulled() {
        let mark = |raw: &mut Value, path: &str, status: &str| {
            raw["quality"]["field_confidence"]
                .as_array_mut()
                .expect("field_confidence array")
                .push(json!({
                    "field_path": path,
                    "confidence_bp": 0,
                    "status": status
                }));
        };
        let flag_at =
            |normalized: &NormalizedExtractionV2, code: ValidationFlagCodeV2, path: &str| {
                normalized
                    .validation
                    .flags
                    .iter()
                    .any(|flag| flag.code == code && flag.field_path == path)
            };

        // Facultatives non vides : vidées, contradiction + statut
        // signalés, aucune valeur retirée ne ressort.
        for (path, status, code) in [
            (
                "parties.supplier.tax_identifiers",
                "ABSENT",
                ValidationFlagCodeV2::MissingValue,
            ),
            (
                "parties.supplier.tax_identifiers",
                "UNREADABLE",
                ValidationFlagCodeV2::UnreadableValue,
            ),
            (
                "tax_evidence.exemptions",
                "UNREADABLE",
                ValidationFlagCodeV2::UnreadableValue,
            ),
            ("penalties", "ABSENT", ValidationFlagCodeV2::MissingValue),
        ] {
            let mut raw = fixture_value("invoice");
            mark(&mut raw, path, status);
            let raw_before = raw.clone();
            let normalized = normalize_value(&raw, CountryCode::Tg, "2026-04-15");
            let extraction_json =
                serde_json::to_value(&normalized.extraction).expect("extraction JSON");
            let emptied = match path {
                "parties.supplier.tax_identifiers" => {
                    &extraction_json["parties"]["supplier"]["tax_identifiers"]
                }
                "tax_evidence.exemptions" => &extraction_json["tax_evidence"]["exemptions"],
                _ => &extraction_json["penalties"],
            };
            assert_eq!(emptied, &json!([]), "{path} {status} représentée vide");
            assert!(
                flag_at(&normalized, code, path),
                "statut {status} conservé pour {path} : {:?}",
                normalized.validation.flags
            );
            assert!(flag_at(
                &normalized,
                ValidationFlagCodeV2::FieldValueContradictsStatus,
                path
            ));
            // Relecture : l'attendu brut -> normalisé est le même
            // écart, chemin contredit inclus.
            let (expected, contradicted) = expected_normalized_extraction(&raw).expect("expected");
            assert_eq!(extraction_json, expected, "relecture cohérente {path}");
            assert!(contradicted.iter().any(|p| p == path));
            assert_eq!(raw, raw_before, "brut inchangé {path}");
        }

        // Facultative déjà vide marquée illisible : pas de
        // contradiction fabriquée, statut quand même signalé.
        let mut raw = fixture_value("invoice");
        assert_eq!(raw["quality"]["flags"], json!([]));
        mark(&mut raw, "quality.flags", "UNREADABLE");
        let normalized = normalize_value(&raw, CountryCode::Tg, "2026-04-15");
        assert!(normalized.extraction.quality.flags.is_empty());
        assert!(flag_at(
            &normalized,
            ValidationFlagCodeV2::UnreadableValue,
            "quality.flags"
        ));
        assert!(!flag_at(
            &normalized,
            ValidationFlagCodeV2::FieldValueContradictsStatus,
            "quality.flags"
        ));

        // quality.flags non vide marquée illisible : vidée au
        // normalisé, mais le warning brut bloquant survit en
        // MODEL_QUALITY_FLAG pour le refus dur consommateur.
        let mut raw = fixture_value("invoice");
        raw["quality"]["flags"] = json!(["SUSPECTED_ALTERED", "MULTI_PAGE_INCOMPLETE"]);
        mark(&mut raw, "quality.flags", "UNREADABLE");
        let normalized = normalize_value(&raw, CountryCode::Tg, "2026-04-15");
        assert!(normalized.extraction.quality.flags.is_empty());
        for detail in ["SUSPECTED_ALTERED", "MULTI_PAGE_INCOMPLETE"] {
            assert!(
                normalized.validation.flags.iter().any(|flag| {
                    flag.code == ValidationFlagCodeV2::ModelQualityFlag && flag.detail == detail
                }),
                "warning brut conservé {detail} : {:?}",
                normalized.validation.flags
            );
        }

        // Indispensable `lines` absente puis illisible : vidée,
        // chemin + motif en flags (MissingLines inclus), relecture
        // cohérente. Le blocage dossier est prouvé côté API.
        for (status, code) in [
            ("ABSENT", ValidationFlagCodeV2::MissingValue),
            ("UNREADABLE", ValidationFlagCodeV2::UnreadableValue),
        ] {
            let mut raw = fixture_value("invoice");
            mark(&mut raw, "lines", status);
            let raw_before = raw.clone();
            let normalized = normalize_value(&raw, CountryCode::Tg, "2026-04-15");
            assert!(normalized.extraction.lines.is_empty(), "lines {status}");
            assert!(flag_at(&normalized, code, "lines"), "motif lines {status}");
            assert!(has_flag(&normalized, ValidationFlagCodeV2::MissingLines));
            assert!(flag_at(
                &normalized,
                ValidationFlagCodeV2::FieldValueContradictsStatus,
                "lines"
            ));
            let (expected, contradicted) = expected_normalized_extraction(&raw).expect("expected");
            assert_eq!(
                serde_json::to_value(&normalized.extraction).expect("extraction JSON"),
                expected,
                "relecture cohérente lines {status}"
            );
            assert!(contradicted.iter().any(|p| p == "lines"));
            assert_eq!(raw, raw_before, "brut inchangé lines {status}");
        }

        // Indispensable `statement.lines` illisible (relevé).
        let mut raw = fixture_value("bank_statement");
        mark(&mut raw, "statement.lines", "UNREADABLE");
        let normalized = normalize_value(&raw, CountryCode::Tg, "2026-03-01");
        assert!(normalized
            .extraction
            .statement
            .as_ref()
            .expect("statement")
            .lines
            .is_empty());
        assert!(flag_at(
            &normalized,
            ValidationFlagCodeV2::UnreadableValue,
            "statement.lines"
        ));
        let (expected, _) = expected_normalized_extraction(&raw).expect("expected");
        assert_eq!(
            serde_json::to_value(&normalized.extraction).expect("extraction JSON"),
            expected,
            "relecture cohérente statement.lines"
        );

        // Indispensable `quality.field_confidence` illisible : le
        // normalisé la représente vide, mais chemin et motif
        // survivent en flag — jamais un dossier silencieusement
        // approuvable sans statuts.
        let mut raw = fixture_value("invoice");
        mark(&mut raw, "quality.field_confidence", "UNREADABLE");
        let normalized = normalize_value(&raw, CountryCode::Tg, "2026-04-15");
        assert!(normalized.extraction.quality.field_confidence.is_empty());
        assert!(flag_at(
            &normalized,
            ValidationFlagCodeV2::UnreadableValue,
            "quality.field_confidence"
        ));
        assert!(flag_at(
            &normalized,
            ValidationFlagCodeV2::FieldValueContradictsStatus,
            "quality.field_confidence"
        ));
        let (expected, contradicted) = expected_normalized_extraction(&raw).expect("expected");
        assert_eq!(
            serde_json::to_value(&normalized.extraction).expect("extraction JSON"),
            expected,
            "relecture cohérente quality.field_confidence"
        );
        assert!(contradicted.iter().any(|p| p == "quality.field_confidence"));

        // `null` fourni directement par le modèle : non confirmé
        // par le repro (le message Serde vient de la relecture du
        // clone assaini, le schéma rejette un `null` d'entrée).
        // Frontière d'entrée inchangée : refus explicite, aucune
        // tolérance globale aux JSON invalides.
        for path in ["lines", "parties.supplier.tax_identifiers"] {
            let mut raw = fixture_value("invoice");
            match path {
                "lines" => raw["lines"] = Value::Null,
                _ => raw["parties"]["supplier"]["tax_identifiers"] = Value::Null,
            }
            let resolver = CountryPackResolver::embedded().expect("embedded packs");
            let pack = resolver
                .explicit_pack(CountryCode::Tg)
                .expect("explicit pack");
            let result = normalize_extraction_v2(
                &raw,
                &ExtractionV2Context {
                    tenant_country: CountryCode::Tg,
                    reference_date: "2026-04-15".to_owned(),
                },
                pack,
            );
            assert!(
                matches!(result, Err(ExtractionV2Error::SchemaValidation(_))),
                "null direct {path} refusé au schéma, obtenu {result:?}"
            );
        }
    }

    #[test]
    fn filled_reference_marked_unreadable_leaks_nowhere_in_normalized_output() {
        let mut raw = fixture_value("invoice");
        raw["document"]["invoice_reference"] = json!("REF-ILLISIBLE-FICTIVE-999");
        raw["quality"]["field_confidence"]
            .as_array_mut()
            .expect("field_confidence array")
            .push(json!({
                "field_path": "document.invoice_reference",
                "confidence_bp": 0,
                "status": "UNREADABLE"
            }));
        let raw_before = raw.clone();

        let normalized = normalize_value(&raw, CountryCode::Tg, "2026-04-15");

        assert_eq!(normalized.extraction.document.invoice_reference, None);
        let serialized = serde_json::to_string(&normalized).expect("normalized JSON");
        assert!(
            !serialized.contains("REF-ILLISIBLE-FICTIVE-999"),
            "aucune valeur de la référence illisible ne doit ressortir"
        );
        assert!(has_flag(
            &normalized,
            ValidationFlagCodeV2::FieldValueContradictsStatus
        ));
        assert_eq!(raw, raw_before, "JSON brut inchangé");
        assert_eq!(
            normalized.extraction_v2_pack_provenance.pack_id,
            "extraction-v2-tg"
        );
        assert_eq!(
            normalized.extraction_v2_pack_provenance.pack_version,
            "1.0.0"
        );
    }

    #[test]
    fn invalid_or_unknown_field_paths_are_rejected_explicitly() {
        for bad_path in [
            "lines.0.amount_ht",
            "totals/total_ttc",
            "$.totals.total_ttc",
            "Totals.total_ttc",
            "totals..total_ttc",
            "totals.unknown_field",
            "lines[99].amount_ht",
            "parties.supplier.tax_identifiers[x].value",
            "",
        ] {
            let mut raw = fixture_value("invoice");
            raw["quality"]["field_confidence"]
                .as_array_mut()
                .expect("field_confidence array")
                .push(json!({
                    "field_path": bad_path,
                    "confidence_bp": 0,
                    "status": "UNREADABLE"
                }));
            let resolver = CountryPackResolver::embedded().expect("embedded packs");
            let pack = resolver
                .explicit_pack(CountryCode::Tg)
                .expect("explicit pack");
            let result = normalize_extraction_v2(
                &raw,
                &ExtractionV2Context {
                    tenant_country: CountryCode::Tg,
                    reference_date: "2026-04-15".to_owned(),
                },
                pack,
            );
            assert!(
                matches!(
                    result,
                    Err(ExtractionV2Error::InvalidFieldPath(_))
                        | Err(ExtractionV2Error::SchemaValidation(_))
                ),
                "chemin {bad_path:?} doit être rejeté, obtenu {result:?}"
            );
        }
        // Le format canonique avec indice accolé est accepté et résolu.
        let mut raw = fixture_value("invoice");
        raw["quality"]["field_confidence"]
            .as_array_mut()
            .expect("field_confidence array")
            .push(json!({
                "field_path": "parties.supplier.tax_identifiers[0].value",
                "confidence_bp": 0,
                "status": "UNREADABLE"
            }));
        let normalized = normalize_value(&raw, CountryCode::Tg, "2026-04-15");
        assert_eq!(
            normalized.extraction.parties.supplier.tax_identifiers[0].value,
            None
        );
    }

    #[test]
    fn v1_fixtures_still_parse_unchanged() {
        const V1_FIXTURES: [&str; 15] = [
            include_str!("../../../fixtures/extraction/ci-01-fne-tva18.json"),
            include_str!("../../../fixtures/extraction/ci-02-sans-fne-exonere.json"),
            include_str!("../../../fixtures/extraction/ci-03-sans-fne-non-exonere.json"),
            include_str!("../../../fixtures/extraction/ci-04-tva-reduite-9.json"),
            include_str!("../../../fixtures/extraction/ci-05-montant-illisible.json"),
            include_str!("../../../fixtures/extraction/statement-bank-ci.json"),
            include_str!("../../../fixtures/extraction/statement-bank-incoherent.json"),
            include_str!("../../../fixtures/extraction/statement-bank-tg.json"),
            include_str!("../../../fixtures/extraction/statement-mobile-moov.json"),
            include_str!("../../../fixtures/extraction/statement-mobile-orange.json"),
            include_str!("../../../fixtures/extraction/statement-mobile-wave.json"),
            include_str!("../../../fixtures/extraction/tg-01-nominale.json"),
            include_str!("../../../fixtures/extraction/tg-02-attestation-valide.json"),
            include_str!("../../../fixtures/extraction/tg-03-attestation-expiree.json"),
            include_str!("../../../fixtures/extraction/tg-04-fournisseur-sans-nif.json"),
        ];
        for raw in V1_FIXTURES {
            let payload: Value = serde_json::from_str(raw).expect("fixture v1 JSON");
            let before = payload.clone();
            assert_eq!(payload["schema_version"], "1");
            let schema = if matches!(
                payload["document_type"].as_str(),
                Some("BANK_STATEMENT" | "MOBILE_MONEY_STATEMENT")
            ) {
                crate::STATEMENT_SCHEMA
            } else {
                crate::EXTRACTION_SCHEMA
            };
            crate::validate_schema(schema, &payload).expect("fixture v1 validates");
            assert_eq!(payload, before, "JSON brut v1 immuable");
        }
        assert!(crate::EXTRACTION_SCHEMA.contains("\"const\": \"1\""));
        assert!(EXTRACTION_V2_SCHEMA.contains("\"const\": \"2\""));
    }

    #[test]
    fn schema_v2_rejects_unknown_fields_v1_and_float_amounts() {
        let mut raw = fixture_value("invoice");
        raw["unexpected"] = json!(true);
        assert!(validate_extraction_v2_schema(&raw).is_err());

        let mut raw = fixture_value("invoice");
        raw["schema_version"] = json!("1");
        assert!(validate_extraction_v2_schema(&raw).is_err());

        let mut raw = fixture_value("invoice");
        raw["totals"]["total_ttc"] = json!(118000.5);
        assert!(validate_extraction_v2_schema(&raw).is_err());
    }

    #[test]
    fn deterministic_controls_cover_currency_country_and_dates() {
        let mut raw = fixture_value("invoice");
        raw["currency"] = json!("OTHER");
        raw["country_code_detected"] = json!("SN");
        raw["document"]["issue_date"] = json!("2026-04-20");
        raw["document"]["due_date"] = json!("2026-04-01");
        raw["document"]["service_period"]["start_date"] = json!("2026-04-30");
        raw["document"]["service_period"]["end_date"] = json!("2026-04-01");
        let normalized = normalize_value(&raw, CountryCode::Tg, "2026-04-15");
        for code in [
            ValidationFlagCodeV2::NonXofCurrency,
            ValidationFlagCodeV2::CountryMismatch,
            ValidationFlagCodeV2::FutureIssueDate,
            ValidationFlagCodeV2::DueDateBeforeIssueDate,
            ValidationFlagCodeV2::ServicePeriodInverted,
        ] {
            assert!(has_flag(&normalized, code), "flag {code:?}");
        }

        let mut raw = fixture_value("invoice");
        raw["document"]["issue_date"] = json!("2026-02-30");
        let normalized = normalize_value(&raw, CountryCode::Tg, "2026-04-15");
        assert!(has_flag(&normalized, ValidationFlagCodeV2::InvalidDate));
    }

    #[test]
    fn printed_vat_rate_is_checked_against_resolved_pack_only() {
        let mut raw = fixture_value("FNE");
        raw["lines"][0]["vat_rate_printed_bp"] = json!(900);
        // Pack courant CI 2.1.0 : TVA réduite 9 % vérifiée depuis
        // le 2026-01-17 (point 1), aucun flag à cette date.
        let normalized = normalize_value(&raw, CountryCode::Ci, "2026-03-11");
        assert_eq!(normalized.pack_provenance.pack_id, "ci-2026-v2-1");
        assert!(!has_flag(
            &normalized,
            ValidationFlagCodeV2::UnverifiedPrintedVatRate
        ));
        assert!(!has_flag(
            &normalized,
            ValidationFlagCodeV2::PrintedVatRateNotInPack
        ));
        // Même taux sous le pack historique ci-2026-v1 en
        // relecture : règle non vérifiée, flag conservé.
        let resolver = CountryPackResolver::embedded().expect("embedded packs");
        let historical = resolver
            .resolve_named(CountryCode::Ci, "ci-2026-v1")
            .expect("CI v1 reread");
        let normalized = normalize_extraction_v2(
            &raw,
            &ExtractionV2Context {
                tenant_country: CountryCode::Ci,
                reference_date: "2026-03-11".to_owned(),
            },
            historical,
        )
        .expect("historical payload normalizes");
        assert_eq!(normalized.pack_provenance.pack_id, "ci-2026-v1");
        assert!(has_flag(
            &normalized,
            ValidationFlagCodeV2::UnverifiedPrintedVatRate
        ));

        raw["document"]["issue_date"] = json!("2026-01-10");
        let normalized = normalize_value(&raw, CountryCode::Ci, "2026-03-11");
        assert!(has_flag(
            &normalized,
            ValidationFlagCodeV2::PrintedVatRateNotInPack
        ));

        let mut raw = fixture_value("invoice");
        raw["lines"][0]["vat_rate_printed_bp"] = json!(1000);
        let normalized = normalize_value(&raw, CountryCode::Tg, "2026-04-15");
        assert!(has_flag(
            &normalized,
            ValidationFlagCodeV2::PrintedVatRateNotInPack
        ));

        // Aucune règle de format d'identifiant validée dans le pack :
        // un format inhabituel n'est pas rejeté par invention.
        let mut raw = fixture_value("invoice");
        raw["parties"]["supplier"]["tax_identifiers"][0]["value"] = json!("??-format-libre");
        let normalized = normalize_value(&raw, CountryCode::Tg, "2026-04-15");
        assert!(!has_flag(
            &normalized,
            ValidationFlagCodeV2::TaxIdentifierInconsistent
        ));
    }

    #[test]
    fn pack_period_and_certification_controls_do_not_reinterpret() {
        let mut raw = fixture_value("invoice");
        raw["document"]["issue_date"] = json!("2025-12-31");
        let normalized = normalize_value(&raw, CountryCode::Tg, "2026-04-15");
        assert!(has_flag(
            &normalized,
            ValidationFlagCodeV2::PackNotEffectiveOnDocumentDate
        ));
        assert!(!has_flag(
            &normalized,
            ValidationFlagCodeV2::PrintedVatRateNotInPack
        ));

        let mut raw = fixture_value("FNE");
        raw["certification"]["qr_token_text"] = Value::Null;
        raw["certification"]["amounts"]["total_ttc"] = json!(177006);
        let normalized = normalize_value(&raw, CountryCode::Ci, "2026-03-11");
        assert!(has_flag(
            &normalized,
            ValidationFlagCodeV2::QrTokenUnreadable
        ));
        assert!(has_flag(
            &normalized,
            ValidationFlagCodeV2::CertifiedAmountsInconsistent
        ));
        assert_eq!(
            normalized.validation.certified_amounts_check,
            CheckStatusV2::Inconsistent
        );
    }

    #[test]
    fn attestation_exemption_penalties_and_quantity_controls() {
        let mut raw = fixture_value("invoice");
        raw["tax_evidence"]["attestation"]["expiry_date"] = json!("2026-04-01");
        raw["tax_evidence"]["exemptions"][0]["expiry_date"] = json!("2026-04-01");
        raw["totals"]["penalties_xof"] = json!(5006);
        raw["lines"][0]["unit_price_xof"] = json!(60000);
        let normalized = normalize_value(&raw, CountryCode::Tg, "2026-04-15");
        for code in [
            ValidationFlagCodeV2::TaxAttestationExpired,
            ValidationFlagCodeV2::ExemptionExpired,
            ValidationFlagCodeV2::PenaltiesInconsistent,
            ValidationFlagCodeV2::QuantityUnitPriceInconsistent,
        ] {
            assert!(has_flag(&normalized, code), "flag {code:?}");
        }
        assert_eq!(normalized.extraction.totals.penalties_xof, Some(5006));
    }

    #[test]
    fn statement_and_mobile_money_controls_keep_fees_separate() {
        let mut raw = fixture_value("bank_statement");
        raw["statement"]["closing_balance_xof"] = json!(60001);
        let normalized = normalize_value(&raw, CountryCode::Tg, "2026-03-01");
        assert_eq!(
            normalized.validation.statement_balance_check,
            CheckStatusV2::Inconsistent
        );
        assert!(has_flag(
            &normalized,
            ValidationFlagCodeV2::StatementBalanceInconsistent
        ));

        let mut raw = fixture_value("mobile_money_proof");
        raw["statement"]["lines"][1]["amount_xof"] = json!(100);
        raw["mobile_money"]["operator_fee_amount_xof"] = Value::Null;
        let normalized = normalize_value(&raw, CountryCode::Tg, "2026-03-06");
        assert!(has_flag(
            &normalized,
            ValidationFlagCodeV2::FeeLineNotNegative
        ));
        assert!(has_flag(&normalized, ValidationFlagCodeV2::MissingValue));
        assert_eq!(
            normalized.extraction.mobile_money.principal_amount_xof,
            Some(10000)
        );
        assert_eq!(
            normalized.extraction.mobile_money.operator_fee_amount_xof,
            None
        );
    }

    #[test]
    fn prompt_v2_combines_core_and_fragment_outside_pack() {
        let resolver = CountryPackResolver::embedded().expect("embedded packs");
        let ci = resolver.explicit_pack(CountryCode::Ci).expect("CI pack");
        let prompt = extraction_v2_prompt(ci, DocumentSubtypeV2::Fne).expect("FNE prompt");
        assert!(prompt.contains("Prompt cœur : extraction v2"));
        assert!(prompt.contains("Fragment extraction v2 CI — sous-type FNE"));
        assert!(prompt.contains("token QR"));

        let tg = resolver.explicit_pack(CountryCode::Tg).expect("TG pack");
        let prompt =
            extraction_v2_prompt(tg, DocumentSubtypeV2::Invoice).expect("TG invoice prompt");
        assert!(prompt.contains("attestation fiscale"));
        assert!(prompt.contains("IFU ou NIF"));
    }
}
