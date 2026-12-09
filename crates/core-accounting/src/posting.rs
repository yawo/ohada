//! Deterministic entry validation, HITL decisions, and persistence-ready artifacts.

use crate::{
    route, AccountCatalog, AccountCode, AccountingError, BalancedEntry, ConfidenceBp,
    CountryCode, EntryStatus, HitlReason, HitlReasonCode, JournalEntryDraft, JournalKind,
    LineRole, Routing, Severity, TenantHitlSettings, Xof,
};
use serde::Deserialize;
use thiserror::Error;

const HITL_POLICIES_YAML: &str = include_str!("../../../specs/hitl_policies.yaml");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    PurchaseInvoice,
    SalesInvoice,
    BankStatement,
    MobileMoneyStatement,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FinancialAccountKind {
    Bank,
    MobileMoney,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JournalRoute {
    Invoice {
        code: String,
        kind: JournalKind,
    },
    FinancialAccount {
        kind: FinancialAccountKind,
        journal_code: String,
        journal_kind: JournalKind,
        ledger_account: AccountCode,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExemptionEvidence {
    pub exemption: String,
    pub basis: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryPolicyContext {
    pub country: CountryCode,
    pub entry_kind: EntryKind,
    pub entry_date: String,
    pub created_at: String,
    pub decision_amount_xof: Xof,
    pub purchase_invoice_with_vat: bool,
    pub electronic_invoice_present: bool,
    pub supplier_known: bool,
    pub supplier_has_tax_id: bool,
    pub ci_exemption: Option<ExemptionEvidence>,
    /// Inclusive expiration date: an attestation expiring on `entry_date` is still valid.
    pub tax_attestation_expires_on: Option<String>,
    /// IDs returned by the applicable, date-resolved tax rules.
    pub unverified_tax_rule_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HitlReasonRecord {
    pub id: String,
    pub reason: HitlReason,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HitlTaskPlan {
    pub id: String,
    pub tenant_id: String,
    pub entry_id: String,
    pub document_id: Option<String>,
    pub created_at: String,
    pub reasons: Vec<HitlReasonRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExemptionTracePlan {
    pub id: String,
    pub entry_id: String,
    pub exemption: String,
    pub basis: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone)]
pub struct EntryGeneration {
    /// Target status. Repositories must insert as DRAFT, persist lines/artifacts, then
    /// transition to POSTED in the same transaction so the database guards remain active.
    pub target_status: EntryStatus,
    pub entry: BalancedEntry,
    pub hitl_task: Option<HitlTaskPlan>,
    pub exemption_traces: Vec<ExemptionTracePlan>,
}

pub trait EntryIdGenerator {
    fn next_id(&mut self) -> String;
}

#[derive(Debug, Error)]
pub enum EntryGenerationError {
    #[error("invalid HITL policy specification: {0}")]
    InvalidPolicySpec(#[from] serde_yaml::Error),
    #[error("required HITL policy is missing or incompatible: {0}")]
    InvalidPolicy(String),
    #[error("invalid HITL tenant settings")]
    InvalidSettings,
    #[error("invalid date, expected a real calendar date in YYYY-MM-DD format: {0}")]
    InvalidDate(String),
    #[error("decision amount cannot be negative")]
    NegativeDecisionAmount,
    #[error("journal route does not match the entry or financial account")]
    InvalidJournalRoute,
    #[error("financial account ledger account must be a postable bank 52x or mobile money 55x account")]
    InvalidFinancialAccount,
    #[error("Mobile Money entries require a principal line on the configured 55x account")]
    MissingMobileMoneyPrincipal,
    #[error("statement entries require a principal line on the configured financial account")]
    MissingFinancialAccountPrincipal,
    #[error("Mobile Money fees must be separate lines posted to account 6317")]
    InvalidMobileMoneyFee,
    #[error("generated artifact ID must not be empty")]
    EmptyGeneratedId,
    #[error(transparent)]
    Accounting(#[from] AccountingError),
}

#[derive(Debug, Deserialize)]
struct PolicySpec {
    id: String,
    country: String,
    action: PolicyAction,
    reason_code: Option<HitlReasonCode>,
    severity: Option<Severity>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum PolicyAction {
    PendingHitl,
    TraceOnly,
}

#[derive(Debug, Deserialize)]
struct PolicyBook {
    policies: Vec<PolicySpec>,
}

impl PolicyBook {
    fn configured() -> Result<Self, EntryGenerationError> {
        Ok(serde_yaml::from_str(HITL_POLICIES_YAML)?)
    }

    fn hitl_reason(
        &self,
        id: &str,
        country: CountryCode,
        detail: Option<String>,
    ) -> Result<HitlReason, EntryGenerationError> {
        let policy = self
            .policies
            .iter()
            .find(|policy| policy.id == id)
            .ok_or_else(|| EntryGenerationError::InvalidPolicy(id.to_owned()))?;
        if !country_matches(&policy.country, country)
            || !matches!(policy.action, PolicyAction::PendingHitl)
        {
            return Err(EntryGenerationError::InvalidPolicy(id.to_owned()));
        }
        let code = policy
            .reason_code
            .ok_or_else(|| EntryGenerationError::InvalidPolicy(id.to_owned()))?;
        let severity = policy
            .severity
            .ok_or_else(|| EntryGenerationError::InvalidPolicy(id.to_owned()))?;
        if severity != Severity::Blocking {
            return Err(EntryGenerationError::InvalidPolicy(id.to_owned()));
        }
        Ok(HitlReason {
            code,
            severity,
            policy_id: Some(id.to_owned()),
            detail,
        })
    }
}

fn country_matches(policy_country: &str, country: CountryCode) -> bool {
    policy_country == "ANY"
        || matches!(
            (policy_country, country),
            ("CI", CountryCode::Ci) | ("TG", CountryCode::Tg)
        )
}

pub fn generate_entry(
    mut draft: JournalEntryDraft,
    journal_route: JournalRoute,
    context: &EntryPolicyContext,
    settings: TenantHitlSettings,
    catalog: &dyn AccountCatalog,
    ids: &mut dyn EntryIdGenerator,
) -> Result<EntryGeneration, EntryGenerationError> {
    validate_date(&context.entry_date)?;
    if let Some(expiration) = context.tax_attestation_expires_on.as_deref() {
        validate_date(expiration)?;
    }
    if context.decision_amount_xof.0 < 0
        || settings.amount_threshold_xof < 0
        || settings.confidence_threshold_bp > 10_000
    {
        return Err(if context.decision_amount_xof.0 < 0 {
            EntryGenerationError::NegativeDecisionAmount
        } else {
            EntryGenerationError::InvalidSettings
        });
    }

    validate_journal_route(&mut draft, context.entry_kind, journal_route, catalog)?;
    validate_mobile_money_lines(&draft, context.entry_kind, catalog)?;

    let policy_book = PolicyBook::configured()?;
    let mut reasons = Vec::new();
    let mut exemption_traces = Vec::new();

    if context.country == CountryCode::Ci
        && context.entry_kind == EntryKind::PurchaseInvoice
        && context.purchase_invoice_with_vat
    {
        if let Some(exemption) = &context.ci_exemption {
            let policy = policy_book
                .policies
                .iter()
                .find(|policy| policy.id == "CI_EXEMPT_SUPPLIER_TRACE")
                .ok_or_else(|| {
                    EntryGenerationError::InvalidPolicy("CI_EXEMPT_SUPPLIER_TRACE".into())
                })?;
            if !country_matches(&policy.country, context.country)
                || !matches!(policy.action, PolicyAction::TraceOnly)
            {
                return Err(EntryGenerationError::InvalidPolicy(
                    "CI_EXEMPT_SUPPLIER_TRACE".into(),
                ));
            }
            exemption_traces.push(ExemptionTracePlan {
                id: generated_id(ids)?,
                entry_id: draft.id.clone(),
                exemption: exemption.exemption.clone(),
                basis: exemption.basis.clone(),
                created_at: context.created_at.clone(),
            });
        } else if !context.electronic_invoice_present {
            reasons.push(policy_book.hitl_reason(
                "CI_MISSING_E_INVOICE",
                context.country,
                None,
            )?);
        }
    }

    if context.country == CountryCode::Tg {
        if !context.supplier_known && !context.supplier_has_tax_id {
            reasons.push(policy_book.hitl_reason(
                "TG_UNKNOWN_SUPPLIER_NO_TAX_ID",
                context.country,
                None,
            )?);
        }
        if context
            .tax_attestation_expires_on
            .as_deref()
            .is_some_and(|expires_on| expires_on < context.entry_date.as_str())
        {
            reasons.push(policy_book.hitl_reason(
                "TG_TAX_ATTESTATION_EXPIRED",
                context.country,
                None,
            )?);
        }
    }

    if let Some(reason) = settings.amount_reason(context.decision_amount_xof) {
        reasons.push(policy_book.hitl_reason(
            "AMOUNT_OVER_THRESHOLD",
            context.country,
            reason.detail,
        )?);
    }
    for rule_id in &context.unverified_tax_rule_ids {
        reasons.push(policy_book.hitl_reason(
            "UNVERIFIED_TAX_RULE",
            context.country,
            Some(rule_id.clone()),
        )?);
    }

    let confidence = draft
        .confidence
        .unwrap_or(ConfidenceBp::new(0)?);
    if draft.confidence.is_none() {
        reasons.push(HitlReason {
            code: HitlReasonCode::LowConfidence,
            severity: Severity::Blocking,
            policy_id: None,
            detail: Some("confidence score unavailable".into()),
        });
    }
    let routing = route(
        confidence,
        settings.confidence_threshold_bp,
        reasons,
    );
    let (target_status, hitl_task) = match routing {
        Routing::AutoPost => (EntryStatus::Posted, None),
        Routing::Hitl(reasons) => {
            let reason_records = reasons
                .into_iter()
                .map(|reason| {
                    Ok(HitlReasonRecord {
                        id: generated_id(ids)?,
                        reason,
                    })
                })
                .collect::<Result<Vec<_>, EntryGenerationError>>()?;
            (
                EntryStatus::PendingHitl,
                Some(HitlTaskPlan {
                    id: generated_id(ids)?,
                    tenant_id: draft.tenant_id.clone(),
                    entry_id: draft.id.clone(),
                    document_id: draft.document_id.clone(),
                    created_at: context.created_at.clone(),
                    reasons: reason_records,
                }),
            )
        }
    };

    let entry = draft.balance(catalog)?;
    Ok(EntryGeneration {
        target_status,
        entry,
        hitl_task,
        exemption_traces,
    })
}

fn generated_id(ids: &mut dyn EntryIdGenerator) -> Result<String, EntryGenerationError> {
    let id = ids.next_id();
    if id.trim().is_empty() {
        return Err(EntryGenerationError::EmptyGeneratedId);
    }
    Ok(id)
}

fn validate_journal_route(
    draft: &mut JournalEntryDraft,
    entry_kind: EntryKind,
    route: JournalRoute,
    catalog: &dyn AccountCatalog,
) -> Result<(), EntryGenerationError> {
    let code = match (entry_kind, route) {
        (
            EntryKind::PurchaseInvoice,
            JournalRoute::Invoice {
                code,
                kind: JournalKind::Purchases,
            },
        ) => code,
        (
            EntryKind::SalesInvoice,
            JournalRoute::Invoice {
                code,
                kind: JournalKind::Sales,
            },
        ) => code,
        (
            EntryKind::BankStatement,
            JournalRoute::FinancialAccount {
                kind: FinancialAccountKind::Bank,
                journal_code,
                journal_kind: JournalKind::Bank,
                ledger_account,
            },
        ) if ledger_account.as_str().starts_with("52") => {
            if !catalog.is_postable(&ledger_account)
                || !draft.lines.iter().any(|line| {
                    line.role == LineRole::Principal && line.account == ledger_account
                })
            {
                return Err(EntryGenerationError::MissingFinancialAccountPrincipal);
            }
            journal_code
        }
        (
            EntryKind::MobileMoneyStatement,
            JournalRoute::FinancialAccount {
                kind: FinancialAccountKind::MobileMoney,
                journal_code,
                journal_kind: journal_kind @ (JournalKind::Bank | JournalKind::MobileMoney),
                ledger_account,
            },
        ) if ledger_account.as_str().starts_with("55") => {
            if !catalog.is_postable(&ledger_account)
                || !draft.lines.iter().any(|line| {
                    line.role == LineRole::Principal && line.account == ledger_account
                })
            {
                return Err(EntryGenerationError::MissingMobileMoneyPrincipal);
            }
            journal_code
        }
        _ => return Err(EntryGenerationError::InvalidJournalRoute),
    };
    if code.trim().is_empty() {
        return Err(EntryGenerationError::InvalidJournalRoute);
    }
    draft.journal_code = code;
    Ok(())
}

fn validate_mobile_money_lines(
    draft: &JournalEntryDraft,
    entry_kind: EntryKind,
    catalog: &dyn AccountCatalog,
) -> Result<(), EntryGenerationError> {
    if entry_kind != EntryKind::MobileMoneyStatement {
        if draft.lines.iter().any(|line| line.role == LineRole::MobileMoneyFee) {
            return Err(EntryGenerationError::InvalidMobileMoneyFee);
        }
        return Ok(());
    }
    for line in &draft.lines {
        let account = line.account.as_str();
        if (line.role == LineRole::MobileMoneyFee && account != "6317")
            || (account == "6317" && line.role != LineRole::MobileMoneyFee)
        {
            return Err(EntryGenerationError::InvalidMobileMoneyFee);
        }
        if line.role == LineRole::Principal
            && (!account.starts_with("55") || !catalog.is_postable(&line.account))
        {
            return Err(EntryGenerationError::InvalidFinancialAccount);
        }
    }
    Ok(())
}

fn validate_date(date: &str) -> Result<(), EntryGenerationError> {
    let invalid = || EntryGenerationError::InvalidDate(date.to_owned());
    if date.len() != 10
        || !date.bytes().enumerate().all(|(index, byte)| match index {
            4 | 7 => byte == b'-',
            _ => byte.is_ascii_digit(),
        })
    {
        return Err(invalid());
    }
    let year = date[0..4].parse::<u32>().map_err(|_| invalid())?;
    let month = date[5..7].parse::<u32>().map_err(|_| invalid())?;
    let day = date[8..10].parse::<u32>().map_err(|_| invalid())?;
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return Err(invalid()),
    };
    if day == 0 || day > days {
        return Err(invalid());
    }
    Ok(())
}
