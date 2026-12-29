//! Deterministic entry validation, HITL decisions, and persistence-ready artifacts.

use crate::{
    route, AccountCatalog, AccountCode, AccountingError, BalancedEntry, CountryCode, EntryStatus,
    HitlReason, HitlReasonCode, JournalEntryDraft, JournalKind, LineRole, Routing, Severity,
    TenantHitlSettings, Xof,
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
    CashEntry,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FinancialAccountKind {
    Bank,
    MobileMoney,
    Cash,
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
    /// Caisse (#210) : journal de genre CASH, compte 57x du registre.
    Cash {
        journal_code: String,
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
    /// Provenance du pack dont les règles référencées sont
    /// issues, tracée pour l'audit. Une règle non vérifiée
    /// référencée sur une ligne reste bloquante, quel que soit
    /// le pack (reconnaissance AIRSI achats sans calcul).
    pub pack_provenance: Option<crate::country_pack::PackProvenance>,
    /// Motifs bloquants déjà résolus par l'appelant depuis le pack
    /// pays daté (ex. mappings TVA non vérifiés, #111) : ils forcent
    /// la revue humaine comme les autres motifs, confiance maximale
    /// comprise. Vide quand le pack résolu n'en porte aucun — cas du
    /// flux courant, dont le pack ne déclare pas de mappings TVA.
    pub additional_hitl_reasons: Vec<HitlReason>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HitlReasonRecord {
    pub id: String,
    pub task_id: String,
    pub tenant_id: String,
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
    pub tenant_id: String,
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
    #[error("entry date and decision date do not match")]
    EntryDateMismatch,
    #[error("decision amount cannot be negative")]
    NegativeDecisionAmount,
    #[error("journal route does not match the entry or financial account")]
    InvalidJournalRoute,
    #[error(
        "financial account ledger account must be a postable bank 52x or mobile money 55x account"
    )]
    InvalidFinancialAccount,
    #[error("Mobile Money entries require a principal line on the configured 55x account")]
    MissingMobileMoneyPrincipal,
    #[error("statement entries require a principal line on the configured financial account")]
    MissingFinancialAccountPrincipal,
    #[error("cash entries require a principal line on the configured 57x account")]
    MissingCashPrincipal,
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
    validate_date(&draft.entry_date)?;
    if draft.entry_date != context.entry_date {
        return Err(EntryGenerationError::EntryDateMismatch);
    }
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

    if context.country == CountryCode::Ci && context.entry_kind == EntryKind::PurchaseInvoice {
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
                tenant_id: draft.tenant_id.clone(),
                entry_id: draft.id.clone(),
                exemption: exemption.exemption.clone(),
                basis: exemption.basis.clone(),
                created_at: context.created_at.clone(),
            });
        } else if context.purchase_invoice_with_vat && !context.electronic_invoice_present {
            reasons.push(policy_book.hitl_reason("CI_MISSING_E_INVOICE", context.country, None)?);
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
        // Règle non vérifiée référencée sur une ligne comptable :
        // garde-fou bloquant, taux réduits AIRSI compris. La
        // reconnaissance du taux imprimé dans le flux achats ne
        // référence aucune règle sur une ligne et ne calcule rien.
        let detail = rule_id.clone();
        reasons.push(policy_book.hitl_reason(
            "UNVERIFIED_TAX_RULE",
            context.country,
            Some(detail),
        )?);
    }
    reasons.extend(context.additional_hitl_reasons.iter().cloned());

    let routing = match draft.confidence {
        Some(confidence) => route(confidence, settings.confidence_threshold_bp, reasons),
        None => {
            reasons.push(HitlReason {
                code: HitlReasonCode::LowConfidence,
                severity: Severity::Blocking,
                policy_id: None,
                detail: Some("confidence score unavailable".into()),
            });
            Routing::Hitl(reasons)
        }
    };
    let (target_status, hitl_task) = match routing {
        Routing::AutoPost => (EntryStatus::Posted, None),
        Routing::Hitl(reasons) => {
            let task_id = generated_id(ids)?;
            let reason_records = reasons
                .into_iter()
                .map(|reason| {
                    Ok(HitlReasonRecord {
                        id: generated_id(ids)?,
                        task_id: task_id.clone(),
                        tenant_id: draft.tenant_id.clone(),
                        reason,
                    })
                })
                .collect::<Result<Vec<_>, EntryGenerationError>>()?;
            (
                EntryStatus::PendingHitl,
                Some(HitlTaskPlan {
                    id: task_id,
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
    let code =
        match (entry_kind, route) {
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
                    || draft.lines.iter().any(|line| {
                        line.role == LineRole::Principal && line.account != ledger_account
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
                    journal_kind: JournalKind::Bank | JournalKind::MobileMoney,
                    ledger_account,
                },
            ) if ledger_account.as_str().starts_with("55") => {
                if !catalog.is_postable(&ledger_account)
                    || !draft.lines.iter().any(|line| {
                        line.role == LineRole::Principal && line.account == ledger_account
                    })
                    || draft.lines.iter().any(|line| {
                        line.role == LineRole::Principal && line.account != ledger_account
                    })
                {
                    return Err(EntryGenerationError::MissingMobileMoneyPrincipal);
                }
                journal_code
            }
            (
                EntryKind::CashEntry,
                JournalRoute::Cash {
                    journal_code,
                    ledger_account,
                },
            ) if ledger_account.as_str().starts_with("57") => {
                if !catalog.is_postable(&ledger_account)
                    || !draft.lines.iter().any(|line| {
                        line.role == LineRole::Principal && line.account == ledger_account
                    })
                    || draft.lines.iter().any(|line| {
                        line.role == LineRole::Principal && line.account != ledger_account
                    })
                {
                    return Err(EntryGenerationError::MissingCashPrincipal);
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
        if draft
            .lines
            .iter()
            .any(|line| line.role == LineRole::MobileMoneyFee)
        {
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

pub(crate) fn validate_date(date: &str) -> Result<(), EntryGenerationError> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ConfidenceBp;

    struct AllAccounts;

    impl AccountCatalog for AllAccounts {
        fn contains(&self, _: &AccountCode) -> bool {
            true
        }
    }

    struct NonPostableFeeAccount;

    impl AccountCatalog for NonPostableFeeAccount {
        fn contains(&self, _: &AccountCode) -> bool {
            true
        }

        fn is_postable(&self, account: &AccountCode) -> bool {
            account.as_str() != "6317"
        }
    }

    #[derive(Default)]
    struct TestIds(u32);

    impl EntryIdGenerator for TestIds {
        fn next_id(&mut self) -> String {
            self.0 += 1;
            format!("generated-{}", self.0)
        }
    }

    fn line(
        line_no: u32,
        account: &str,
        side: crate::Side,
        amount: i64,
        role: LineRole,
    ) -> Result<crate::JournalLine, AccountingError> {
        Ok(crate::JournalLine {
            line_no,
            account: AccountCode::new(account)?,
            side,
            amount: Xof(amount),
            role,
            third_party_id: None,
            label: None,
            tax_rule_id: None,
        })
    }

    fn draft(confidence: Option<u16>) -> Result<JournalEntryDraft, AccountingError> {
        Ok(JournalEntryDraft {
            id: "entry-1".into(),
            tenant_id: "tenant-1".into(),
            journal_code: "OD".into(),
            entry_date: "2026-12-09".into(),
            description: "Test entry".into(),
            document_id: Some("document-1".into()),
            reverses_entry_id: None,
            confidence: confidence.map(ConfidenceBp::new).transpose()?,
            lines: vec![
                line(1, "6317", crate::Side::Debit, 1_000, LineRole::Other)?,
                line(2, "55", crate::Side::Credit, 1_000, LineRole::Other)?,
            ],
        })
    }

    fn context(country: CountryCode, entry_kind: EntryKind) -> EntryPolicyContext {
        EntryPolicyContext {
            country,
            entry_kind,
            entry_date: "2026-12-09".into(),
            created_at: "2026-12-09T12:00:00Z".into(),
            decision_amount_xof: Xof(1_000),
            purchase_invoice_with_vat: true,
            electronic_invoice_present: false,
            supplier_known: true,
            supplier_has_tax_id: true,
            ci_exemption: None,
            tax_attestation_expires_on: None,
            unverified_tax_rule_ids: Vec::new(),
            pack_provenance: None,
            additional_hitl_reasons: Vec::new(),
        }
    }

    fn generate(
        draft: JournalEntryDraft,
        context: &EntryPolicyContext,
        settings: TenantHitlSettings,
        ids: &mut TestIds,
    ) -> Result<EntryGeneration, EntryGenerationError> {
        generate_entry(
            draft,
            JournalRoute::Invoice {
                code: "HA".into(),
                kind: JournalKind::Purchases,
            },
            context,
            settings,
            &AllAccounts,
            ids,
        )
    }

    fn has_policy(generation: &EntryGeneration, policy_id: &str) -> bool {
        generation.hitl_task.as_ref().is_some_and(|task| {
            task.reasons
                .iter()
                .any(|reason| reason.reason.policy_id.as_deref() == Some(policy_id))
        })
    }

    #[test]
    fn ci_purchase_without_e_invoice_routes_to_hitl() -> Result<(), EntryGenerationError> {
        let context = context(CountryCode::Ci, EntryKind::PurchaseInvoice);
        let generation = generate(
            draft(Some(9_900))?,
            &context,
            TenantHitlSettings::default(),
            &mut TestIds::default(),
        )?;

        assert_eq!(generation.target_status, EntryStatus::PendingHitl);
        assert!(has_policy(&generation, "CI_MISSING_E_INVOICE"));
        assert_eq!(
            generation.hitl_task.as_ref().map(|task| task.reasons.len()),
            Some(1)
        );
        if let Some(task) = generation.hitl_task.as_ref() {
            assert!(task
                .reasons
                .iter()
                .all(|reason| reason.task_id == task.id && reason.tenant_id == task.tenant_id));
        }
        Ok(())
    }

    #[test]
    fn ci_exempt_supplier_is_traced_without_blocking() -> Result<(), EntryGenerationError> {
        let mut context = context(CountryCode::Ci, EntryKind::PurchaseInvoice);
        context.ci_exemption = Some(ExemptionEvidence {
            exemption: "BANK".into(),
            basis: Some("supplier category".into()),
        });
        let generation = generate(
            draft(Some(9_900))?,
            &context,
            TenantHitlSettings::default(),
            &mut TestIds::default(),
        )?;

        assert_eq!(generation.target_status, EntryStatus::Posted);
        assert!(generation.hitl_task.is_none());
        assert_eq!(generation.exemption_traces.len(), 1);
        assert_eq!(generation.exemption_traces[0].exemption, "BANK");
        assert_eq!(generation.exemption_traces[0].tenant_id, "tenant-1");
        Ok(())
    }

    #[test]
    fn tg_unknown_supplier_without_tax_id_routes_to_hitl() -> Result<(), EntryGenerationError> {
        let mut context = context(CountryCode::Tg, EntryKind::PurchaseInvoice);
        context.supplier_known = false;
        context.supplier_has_tax_id = false;
        let generation = generate(
            draft(Some(9_900))?,
            &context,
            TenantHitlSettings::default(),
            &mut TestIds::default(),
        )?;

        assert!(has_policy(&generation, "TG_UNKNOWN_SUPPLIER_NO_TAX_ID"));
        Ok(())
    }

    #[test]
    fn tg_attestation_is_valid_on_its_expiration_date() -> Result<(), EntryGenerationError> {
        let mut context = context(CountryCode::Tg, EntryKind::PurchaseInvoice);
        context.tax_attestation_expires_on = Some(context.entry_date.clone());
        let generation = generate(
            draft(Some(9_900))?,
            &context,
            TenantHitlSettings::default(),
            &mut TestIds::default(),
        )?;
        assert!(!has_policy(&generation, "TG_TAX_ATTESTATION_EXPIRED"));
        assert_eq!(generation.target_status, EntryStatus::Posted);

        context.tax_attestation_expires_on = Some("2026-12-08".into());
        let expired = generate(
            draft(Some(9_900))?,
            &context,
            TenantHitlSettings::default(),
            &mut TestIds::default(),
        )?;
        assert!(has_policy(&expired, "TG_TAX_ATTESTATION_EXPIRED"));
        Ok(())
    }

    #[test]
    fn amount_threshold_is_strict_and_zero_disables_it() -> Result<(), EntryGenerationError> {
        let mut context = context(CountryCode::Ci, EntryKind::SalesInvoice);
        context.purchase_invoice_with_vat = false;
        context.decision_amount_xof = Xof(1_000_000);
        let mut draft = draft(Some(9_900))?;
        draft.journal_code = "VE".into();
        let route = JournalRoute::Invoice {
            code: "VE".into(),
            kind: JournalKind::Sales,
        };
        let at_threshold = generate_entry(
            draft.clone(),
            route.clone(),
            &context,
            TenantHitlSettings::default(),
            &AllAccounts,
            &mut TestIds::default(),
        )?;
        assert_eq!(at_threshold.target_status, EntryStatus::Posted);

        context.decision_amount_xof = Xof(1_000_001);
        let over_threshold = generate_entry(
            draft.clone(),
            route.clone(),
            &context,
            TenantHitlSettings::default(),
            &AllAccounts,
            &mut TestIds::default(),
        )?;
        assert!(has_policy(&over_threshold, "AMOUNT_OVER_THRESHOLD"));

        let disabled = generate_entry(
            draft,
            route,
            &context,
            TenantHitlSettings {
                amount_threshold_xof: 0,
                ..TenantHitlSettings::default()
            },
            &AllAccounts,
            &mut TestIds::default(),
        )?;
        assert_eq!(disabled.target_status, EntryStatus::Posted);
        Ok(())
    }

    #[test]
    fn confidence_threshold_is_strict() -> Result<(), EntryGenerationError> {
        let mut context = context(CountryCode::Tg, EntryKind::PurchaseInvoice);
        context.purchase_invoice_with_vat = false;

        let at_threshold = generate(
            draft(Some(8_500))?,
            &context,
            TenantHitlSettings::default(),
            &mut TestIds::default(),
        )?;
        assert_eq!(at_threshold.target_status, EntryStatus::Posted);

        let below_threshold = generate(
            draft(Some(8_499))?,
            &context,
            TenantHitlSettings::default(),
            &mut TestIds::default(),
        )?;
        assert_eq!(below_threshold.target_status, EntryStatus::PendingHitl);
        assert!(below_threshold.hitl_task.as_ref().is_some_and(|task| task
            .reasons
            .iter()
            .any(|reason| { reason.reason.code == HitlReasonCode::LowConfidence })));
        Ok(())
    }

    #[test]
    fn missing_confidence_is_always_sent_to_hitl() -> Result<(), EntryGenerationError> {
        let mut context = context(CountryCode::Tg, EntryKind::PurchaseInvoice);
        context.purchase_invoice_with_vat = false;
        let generation = generate(
            draft(None)?,
            &context,
            TenantHitlSettings {
                confidence_threshold_bp: 0,
                ..TenantHitlSettings::default()
            },
            &mut TestIds::default(),
        )?;

        assert_eq!(generation.target_status, EntryStatus::PendingHitl);
        assert_eq!(
            generation.hitl_task.as_ref().map(|task| task.reasons.len()),
            Some(1)
        );
        Ok(())
    }

    #[test]
    fn unverified_tax_rule_always_routes_to_hitl() -> Result<(), EntryGenerationError> {
        let mut context = context(CountryCode::Tg, EntryKind::PurchaseInvoice);
        context.purchase_invoice_with_vat = false;
        context
            .unverified_tax_rule_ids
            .push("TG_VAT_TURNOVER_THRESHOLD".into());
        let generation = generate(
            draft(Some(9_900))?,
            &context,
            TenantHitlSettings::default(),
            &mut TestIds::default(),
        )?;

        assert!(has_policy(&generation, "UNVERIFIED_TAX_RULE"));
        let detail = generation
            .hitl_task
            .as_ref()
            .and_then(|task| task.reasons.first())
            .and_then(|reason| reason.reason.detail.as_deref());
        assert_eq!(detail, Some("TG_VAT_TURNOVER_THRESHOLD"));
        Ok(())
    }

    #[test]
    fn mobile_money_fees_use_a_separate_6317_line_and_financial_journal(
    ) -> Result<(), EntryGenerationError> {
        let mut entry = draft(Some(9_900))?;
        entry.lines = vec![
            line(1, "55", crate::Side::Debit, 950, LineRole::Principal)?,
            line(2, "6317", crate::Side::Debit, 50, LineRole::MobileMoneyFee)?,
            line(3, "4431", crate::Side::Credit, 1_000, LineRole::Other)?,
        ];
        let mut context = context(CountryCode::Ci, EntryKind::MobileMoneyStatement);
        context.purchase_invoice_with_vat = false;
        let generation = generate_entry(
            entry,
            JournalRoute::FinancialAccount {
                kind: FinancialAccountKind::MobileMoney,
                journal_code: "BQ".into(),
                journal_kind: JournalKind::Bank,
                ledger_account: AccountCode::new("55")?,
            },
            &context,
            TenantHitlSettings::default(),
            &AllAccounts,
            &mut TestIds::default(),
        )?;

        assert_eq!(generation.entry.draft().journal_code, "BQ");
        assert_eq!(generation.target_status, EntryStatus::Posted);
        Ok(())
    }

    #[test]
    fn mobile_money_fee_cannot_be_merged_into_another_account() -> Result<(), EntryGenerationError>
    {
        let mut entry = draft(Some(9_900))?;
        entry.lines = vec![
            line(1, "55", crate::Side::Debit, 950, LineRole::Principal)?,
            line(2, "631", crate::Side::Debit, 50, LineRole::MobileMoneyFee)?,
            line(3, "4431", crate::Side::Credit, 1_000, LineRole::Other)?,
        ];
        let mut context = context(CountryCode::Ci, EntryKind::MobileMoneyStatement);
        context.purchase_invoice_with_vat = false;
        let result = generate_entry(
            entry,
            JournalRoute::FinancialAccount {
                kind: FinancialAccountKind::MobileMoney,
                journal_code: "MM".into(),
                journal_kind: JournalKind::MobileMoney,
                ledger_account: AccountCode::new("55")?,
            },
            &context,
            TenantHitlSettings::default(),
            &AllAccounts,
            &mut TestIds::default(),
        );
        assert!(matches!(
            result,
            Err(EntryGenerationError::InvalidMobileMoneyFee)
        ));
        Ok(())
    }

    #[test]
    fn non_postable_catalog_accounts_are_rejected() -> Result<(), EntryGenerationError> {
        let mut context = context(CountryCode::Tg, EntryKind::PurchaseInvoice);
        context.purchase_invoice_with_vat = false;
        let result = generate_entry(
            draft(Some(9_900))?,
            JournalRoute::Invoice {
                code: "HA".into(),
                kind: JournalKind::Purchases,
            },
            &context,
            TenantHitlSettings::default(),
            &NonPostableFeeAccount,
            &mut TestIds::default(),
        );

        assert!(matches!(
            result,
            Err(EntryGenerationError::Accounting(
                AccountingError::NonPostableAccount(account)
            )) if account == "6317"
        ));
        Ok(())
    }
    #[test]
    fn cash_route_requires_single_principal_on_postable_57x() -> Result<(), EntryGenerationError> {
        let ctx = context(CountryCode::Tg, EntryKind::CashEntry);
        let route = |account: &str| {
            Ok::<_, AccountingError>(JournalRoute::Cash {
                journal_code: "CA".into(),
                ledger_account: AccountCode::new(account)?,
            })
        };
        let mut ok = draft(Some(9_900))?;
        ok.lines = vec![
            line(1, "571", crate::Side::Debit, 1_000, LineRole::Principal)?,
            line(2, "701", crate::Side::Credit, 1_000, LineRole::Other)?,
        ];
        let generation = generate_entry(
            ok,
            route("571")?,
            &ctx,
            TenantHitlSettings::default(),
            &AllAccounts,
            &mut TestIds::default(),
        )?;
        assert_eq!(generation.entry.draft().journal_code, "CA");

        // Ligne principale absente.
        let mut missing = draft(Some(9_900))?;
        missing.lines = vec![
            line(1, "571", crate::Side::Debit, 1_000, LineRole::Other)?,
            line(2, "701", crate::Side::Credit, 1_000, LineRole::Other)?,
        ];
        assert!(matches!(
            generate_entry(
                missing,
                route("571")?,
                &ctx,
                TenantHitlSettings::default(),
                &AllAccounts,
                &mut TestIds::default()
            ),
            Err(EntryGenerationError::MissingCashPrincipal)
        ));

        // Ligne principale multiple (autre compte principal).
        let mut multiple = draft(Some(9_900))?;
        multiple.lines = vec![
            line(1, "571", crate::Side::Debit, 1_000, LineRole::Principal)?,
            line(2, "521", crate::Side::Credit, 1_000, LineRole::Principal)?,
        ];
        assert!(matches!(
            generate_entry(
                multiple,
                route("571")?,
                &ctx,
                TenantHitlSettings::default(),
                &AllAccounts,
                &mut TestIds::default()
            ),
            Err(EntryGenerationError::MissingCashPrincipal)
        ));

        // Compte hors 57x.
        let mut outside = draft(Some(9_900))?;
        outside.lines = vec![
            line(1, "521", crate::Side::Debit, 1_000, LineRole::Principal)?,
            line(2, "701", crate::Side::Credit, 1_000, LineRole::Other)?,
        ];
        assert!(matches!(
            generate_entry(
                outside,
                route("521")?,
                &ctx,
                TenantHitlSettings::default(),
                &AllAccounts,
                &mut TestIds::default()
            ),
            Err(EntryGenerationError::InvalidJournalRoute)
        ));
        Ok(())
    }
}
