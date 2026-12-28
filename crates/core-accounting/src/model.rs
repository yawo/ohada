//! Types du grand livre SYSCOHADA et du routage HITL (CLAUDE.md sections 3 et 5).
//! Montants : `Xof(i64)`, unite exacte du FCFA, jamais de flottant.
//! Le type `BalancedEntry` ne se construit que par `JournalEntryDraft::balance()` : une ecriture
//! desequilibree ou a moins de 2 lignes ne peut pas etre convertie en `BalancedEntry`.
//! La verification d'existence des comptes dans specs/syscohada_accounts.json reste a faire par l'appelant
//! (`AccountCatalog`), et la base repete l'equilibre par trigger.

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum AccountingError {
    #[error("montant negatif ou nul interdit sur une ligne")]
    NonPositiveAmount,
    #[error("code compte invalide: {0}")]
    InvalidAccountCode(String),
    #[error("compte inconnu du plan comptable: {0}")]
    UnknownAccount(String),
    #[error("compte non imputable: {0}")]
    NonPostableAccount(String),
    #[error("moins de 2 lignes")]
    TooFewLines,
    #[error("ecriture desequilibree: debit {debit} != credit {credit}")]
    Unbalanced { debit: i64, credit: i64 },
    #[error("solde de releve incoherent: solde calcule {expected} != solde final {actual}")]
    StatementBalanceMismatch { expected: i64, actual: i64 },
    #[error("depassement de capacite i64")]
    Overflow,
    #[error("score de confiance hors de 0..=10000")]
    InvalidConfidence,
}

/// Montant en FCFA (XOF), entier signe, sans decimales.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Xof(pub i64);

/// Verifie que le solde initial additionne aux montants signes du releve donne le solde final.
pub fn validate_statement_balance(
    opening_balance: Xof,
    line_amounts: &[Xof],
    closing_balance: Xof,
) -> Result<(), AccountingError> {
    let expected = line_amounts
        .iter()
        .try_fold(opening_balance.0, |balance, amount| {
            balance
                .checked_add(amount.0)
                .ok_or(AccountingError::Overflow)
        })?;
    if expected != closing_balance.0 {
        return Err(AccountingError::StatementBalanceMismatch {
            expected,
            actual: closing_balance.0,
        });
    }
    Ok(())
}

/// Code compte: chiffres uniquement, classe 1 a 9 en premier chiffre.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct AccountCode(String);

impl AccountCode {
    pub fn new(s: &str) -> Result<Self, AccountingError> {
        let ok = !s.is_empty()
            && s.len() <= 8
            && s.bytes().all(|b| b.is_ascii_digit())
            && matches!(s.as_bytes().first(), Some(b'1'..=b'9'));
        if ok {
            Ok(Self(s.to_owned()))
        } else {
            Err(AccountingError::InvalidAccountCode(s.to_owned()))
        }
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
    pub fn class(&self) -> u8 {
        self.0.as_bytes().first().map(|b| b - b'0').unwrap_or(0)
    }
}
impl TryFrom<String> for AccountCode {
    type Error = AccountingError;
    fn try_from(s: String) -> Result<Self, Self::Error> {
        Self::new(&s)
    }
}
impl From<AccountCode> for String {
    fn from(a: AccountCode) -> String {
        a.0
    }
}

/// Fourni par l'appelant, charge depuis specs/syscohada_accounts.json.
pub trait AccountCatalog {
    fn contains(&self, code: &AccountCode) -> bool;

    fn is_postable(&self, _code: &AccountCode) -> bool {
        true
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CountryCode {
    Ci,
    Tg,
    Sn,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum EntryStatus {
    Draft,
    PendingHitl,
    Posted,
    Rejected,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum LineRole {
    Principal,
    VatInput,
    VatOutput,
    Withholding,
    MobileMoneyFee,
    ThirdParty,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Side {
    Debit,
    Credit,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JournalLine {
    pub line_no: u32,
    pub account: AccountCode,
    pub side: Side,
    pub amount: Xof, // strictement positif ; le sens est dans `side`
    pub role: LineRole,
    pub third_party_id: Option<String>,
    pub label: Option<String>,
    /// Reference a une regle de specs/tax_rules_*.yaml (jamais un taux libre).
    pub tax_rule_id: Option<String>,
}

/// Confiance en points de base (0.85 => 8500). Entier: pas de flottant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "u16", into = "u16")]
pub struct ConfidenceBp(u16);
impl ConfidenceBp {
    pub fn new(v: u16) -> Result<Self, AccountingError> {
        if v <= 10_000 {
            Ok(Self(v))
        } else {
            Err(AccountingError::InvalidConfidence)
        }
    }
    pub fn get(self) -> u16 {
        self.0
    }
}
impl TryFrom<u16> for ConfidenceBp {
    type Error = AccountingError;
    fn try_from(v: u16) -> Result<Self, Self::Error> {
        Self::new(v)
    }
}
impl From<ConfidenceBp> for u16 {
    fn from(c: ConfidenceBp) -> u16 {
        c.0
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JournalEntryDraft {
    pub id: String,
    pub tenant_id: String,
    pub journal_code: String,
    pub entry_date: String, // YYYY-MM-DD
    pub description: String,
    pub document_id: Option<String>,
    pub reverses_entry_id: Option<String>,
    pub confidence: Option<ConfidenceBp>,
    pub lines: Vec<JournalLine>,
}

/// Ecriture verifiee: >= 2 lignes, montants > 0, comptes connus, somme debit == somme credit.
#[derive(Debug, Clone, Serialize)]
pub struct BalancedEntry {
    draft: JournalEntryDraft,
    total: Xof,
}
impl BalancedEntry {
    pub fn draft(&self) -> &JournalEntryDraft {
        &self.draft
    }
    pub fn total(&self) -> Xof {
        self.total
    }
}

impl JournalEntryDraft {
    pub fn balance(self, catalog: &dyn AccountCatalog) -> Result<BalancedEntry, AccountingError> {
        if self.lines.len() < 2 {
            return Err(AccountingError::TooFewLines);
        }
        let (mut d, mut c) = (0i64, 0i64);
        for l in &self.lines {
            if l.amount.0 <= 0 {
                return Err(AccountingError::NonPositiveAmount);
            }
            if !catalog.contains(&l.account) {
                return Err(AccountingError::UnknownAccount(
                    l.account.as_str().to_owned(),
                ));
            }
            if !catalog.is_postable(&l.account) {
                return Err(AccountingError::NonPostableAccount(
                    l.account.as_str().to_owned(),
                ));
            }
            let acc = match l.side {
                Side::Debit => &mut d,
                Side::Credit => &mut c,
            };
            *acc = acc
                .checked_add(l.amount.0)
                .ok_or(AccountingError::Overflow)?;
        }
        if d != c {
            return Err(AccountingError::Unbalanced {
                debit: d,
                credit: c,
            });
        }
        Ok(BalancedEntry {
            total: Xof(d),
            draft: self,
        })
    }
}

// ---------------------------------------------------------------------------
// Routage HITL (CLAUDE.md section 5.4)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum HitlReasonCode {
    LowConfidence,
    MissingEInvoice,
    SupplierUnknownNoTaxId,
    TaxAttestationExpired,
    AmountOverThreshold,
    UnverifiedTaxRule,
    AccountNotInCandidates,
    ProposalUnbalanced,
    MobileMoneySplitUncertain,
    ExtractionInconsistent,
    /// Proposition IA : validation humaine systematique, meme a confiance elevee (#92).
    HumanValidationRequired,
    /// Retenue à la source TG (#192) : motif explicite à relire
    /// (inconnu, dispense, pack sans mapping), non bloquant.
    WithholdingReview,
    /// Pièce portant de la TVA sur un dossier déclaré non
    /// assujetti (#197) : bloquant, aucun montant modifié.
    VatOnNonLiableTenant,
    /// NIF ou résidence de la pièce différents de la fiche tiers
    /// (#197) : avertissement, taux inchangé.
    ThirdPartyFileMismatch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Severity {
    Blocking,
    Warning,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HitlReason {
    pub code: HitlReasonCode,
    pub severity: Severity,
    pub policy_id: Option<String>,
    pub detail: Option<String>,
}

/// Seuil de bascule par defaut: 0.85 (CLAUDE.md section 5.4).
pub const DEFAULT_CONFIDENCE_THRESHOLD_BP: u16 = 8_500;
pub const DEFAULT_HITL_AMOUNT_THRESHOLD_XOF: i64 = 1_000_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Routing {
    /// Validation automatique possible: `status = POSTED`.
    AutoPost,
    /// `status = PENDING_HITL` + tache HITL avec ces raisons.
    Hitl(Vec<HitlReason>),
}

/// Regle generale: confiance < seuil OU au moins une raison BLOCKING => HITL.
/// Les raisons viennent du moteur de regles (specs/hitl_policies.yaml, tax_engine), pas du LLM.
/// Un score de confiance eleve n'annule jamais une raison BLOCKING (ex. CI sans FNE a 99 % de confiance).
pub fn route(
    confidence: ConfidenceBp,
    threshold_bp: u16,
    mut rule_reasons: Vec<HitlReason>,
) -> Routing {
    if confidence.get() < threshold_bp {
        rule_reasons.push(HitlReason {
            code: HitlReasonCode::LowConfidence,
            severity: Severity::Blocking,
            policy_id: None,
            detail: None,
        });
    }
    if rule_reasons
        .iter()
        .any(|r| r.severity == Severity::Blocking)
    {
        Routing::Hitl(rule_reasons)
    } else {
        Routing::AutoPost
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct All;
    impl AccountCatalog for All {
        fn contains(&self, _: &AccountCode) -> bool {
            true
        }
    }
    fn line(n: u32, a: &str, side: Side, amt: i64) -> Result<JournalLine, AccountingError> {
        Ok(JournalLine {
            line_no: n,
            account: AccountCode::new(a)?,
            side,
            amount: Xof(amt),
            role: LineRole::Other,
            third_party_id: None,
            label: None,
            tax_rule_id: None,
        })
    }
    fn draft(lines: Vec<JournalLine>) -> JournalEntryDraft {
        JournalEntryDraft {
            id: "e".into(),
            tenant_id: "t".into(),
            journal_code: "OD".into(),
            entry_date: "2026-01-01".into(),
            description: "d".into(),
            document_id: None,
            reverses_entry_id: None,
            confidence: None,
            lines,
        }
    }

    #[test]
    fn balanced_entry_ok() -> Result<(), AccountingError> {
        let d = draft(vec![
            line(1, "6317", Side::Debit, 100)?,
            line(2, "55", Side::Credit, 100)?,
        ]);
        assert_eq!(d.balance(&All)?.total(), Xof(100));
        Ok(())
    }
    #[test]
    fn unbalanced_rejected() -> Result<(), AccountingError> {
        let d = draft(vec![
            line(1, "6317", Side::Debit, 100)?,
            line(2, "55", Side::Credit, 99)?,
        ]);
        assert_eq!(
            d.balance(&All).err(),
            Some(AccountingError::Unbalanced {
                debit: 100,
                credit: 99
            })
        );
        Ok(())
    }
    #[test]
    fn one_line_rejected() -> Result<(), AccountingError> {
        let d = draft(vec![line(1, "6317", Side::Debit, 100)?]);
        assert_eq!(d.balance(&All).err(), Some(AccountingError::TooFewLines));
        Ok(())
    }
    #[test]
    fn blocking_reason_overrides_high_confidence() -> Result<(), AccountingError> {
        let r = HitlReason {
            code: HitlReasonCode::MissingEInvoice,
            severity: Severity::Blocking,
            policy_id: None,
            detail: None,
        };
        let out = route(
            ConfidenceBp::new(9_900)?,
            DEFAULT_CONFIDENCE_THRESHOLD_BP,
            vec![r],
        );
        assert!(matches!(out, Routing::Hitl(_)));
        Ok(())
    }
    #[test]
    fn low_confidence_routes_to_hitl() -> Result<(), AccountingError> {
        let out = route(
            ConfidenceBp::new(8_499)?,
            DEFAULT_CONFIDENCE_THRESHOLD_BP,
            vec![],
        );
        assert!(matches!(out, Routing::Hitl(_)));
        assert_eq!(
            route(
                ConfidenceBp::new(8_500)?,
                DEFAULT_CONFIDENCE_THRESHOLD_BP,
                vec![]
            ),
            Routing::AutoPost
        );
        Ok(())
    }

    #[test]
    fn statement_balance_consistent() -> Result<(), AccountingError> {
        validate_statement_balance(Xof(100_000), &[Xof(75_000), Xof(-25_000)], Xof(150_000))
    }

    #[test]
    fn statement_balance_mismatch_is_rejected() {
        assert_eq!(
            validate_statement_balance(Xof(100_000), &[Xof(75_000), Xof(-25_000)], Xof(149_999)),
            Err(AccountingError::StatementBalanceMismatch {
                expected: 150_000,
                actual: 149_999
            })
        );
    }

    #[test]
    fn statement_balance_overflow_is_rejected() {
        assert_eq!(
            validate_statement_balance(Xof(i64::MAX), &[Xof(1)], Xof(i64::MIN)),
            Err(AccountingError::Overflow)
        );
    }

    #[test]
    fn statement_schema_examples_validate() -> Result<(), Box<dyn std::error::Error>> {
        let schema: serde_json::Value = serde_json::from_str(include_str!(
            "../../../specs/schemas/statement_extraction.schema.json"
        ))?;
        let validator = jsonschema::validator_for(&schema)?;
        let examples = schema["examples"]
            .as_array()
            .ok_or("schema examples missing")?;

        assert_eq!(examples.len(), 2);
        assert!(schema["x-examples-fictitious"].as_bool() == Some(true));
        for example in examples {
            assert!(validator.is_valid(example), "invalid example: {example}");
        }
        Ok(())
    }
}
