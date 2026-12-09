//! Regles deterministes et pures de rapprochement des lignes de releve.
//! Les montants et scores sont des entiers; la fenetre par defaut de 3 jours est provisoire.

use crate::{AccountCode, EntryStatus, Xof};
use thiserror::Error;

const REFERENCE_SCORE: u16 = 10_000;
const AMOUNT_DATE_SCORE: u16 = 9_000;
const MOBILE_MONEY_SPLIT_SCORE: u16 = 8_000;

/// Fenetre de rapprochement provisoire; le tenant peut la configurer de 0 a 365 jours.
pub const DEFAULT_RECONCILIATION_DATE_WINDOW_DAYS: u16 = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatementLine {
    pub id: String,
    /// Montant signe: encaissement positif, decaissement negatif.
    pub amount: Xof,
    pub value_date: String,
    pub reference: Option<String>,
    pub is_fee: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MobileMoneySplit {
    /// Montants signes de chaque mouvement de tresorerie; leur somme doit egaler le total.
    pub principal_amount: Xof,
    pub fee_amount: Xof,
    pub principal_account: AccountCode,
    pub fee_account: AccountCode,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryCandidate {
    pub id: String,
    pub status: EntryStatus,
    pub amount: Xof,
    pub value_date: String,
    pub reference: Option<String>,
    pub mobile_money_split: Option<MobileMoneySplit>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchRule {
    SameReference,
    AmountDate,
    MobileMoneySplit,
}

impl MatchRule {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SameReference => "SAME_REFERENCE",
            Self::AmountDate => "AMOUNT_DATE",
            Self::MobileMoneySplit => "MOBILE_MONEY_SPLIT",
        }
    }

    fn score(self) -> u16 {
        match self {
            Self::SameReference => REFERENCE_SCORE,
            Self::AmountDate => AMOUNT_DATE_SCORE,
            Self::MobileMoneySplit => MOBILE_MONEY_SPLIT_SCORE,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchSuggestion {
    pub statement_line_id: String,
    pub candidate_entry_id: String,
    /// Points de base entre 0 et 10 000 (100 %), toujours entiers.
    pub score: u16,
    pub rule: MatchRule,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReconciliationResult {
    Unmatched,
    /// Un seul candidat correspond a la regle la plus forte: rapprochement automatique.
    AutoMatch(MatchSuggestion),
    /// Plusieurs candidats correspondent a la regle la plus forte: arbitrage humain requis.
    Suggested(Vec<MatchSuggestion>),
}

#[derive(Debug, Clone, Copy, Error, PartialEq, Eq)]
pub enum ReconciliationError {
    #[error("fenetre de rapprochement hors de 0..=365 jours")]
    InvalidDateWindow,
    #[error("date invalide; format attendu YYYY-MM-DD")]
    InvalidDate,
    #[error("depassement de capacite i64")]
    AmountOverflow,
}

/// Applique les regles dans l'ordre reference, montant/date, puis split Mobile Money.
/// Seules les ecritures POSTED sont candidates; cette fonction ne modifie aucune ecriture.
pub fn reconcile(
    statement: &StatementLine,
    candidates: &[EntryCandidate],
    date_window_days: u16,
) -> Result<ReconciliationResult, ReconciliationError> {
    if date_window_days > 365 {
        return Err(ReconciliationError::InvalidDateWindow);
    }
    let statement_date = parse_date(&statement.value_date)?;

    for rule in [
        MatchRule::SameReference,
        MatchRule::AmountDate,
        MatchRule::MobileMoneySplit,
    ] {
        let mut suggestions = Vec::new();
        for candidate in candidates
            .iter()
            .filter(|entry| entry.status == EntryStatus::Posted)
        {
            let candidate_date = parse_date(&candidate.value_date)?;
            if matches_rule(
                rule,
                statement,
                statement_date,
                candidate,
                candidate_date,
                date_window_days,
            )? {
                suggestions.push(MatchSuggestion {
                    statement_line_id: statement.id.clone(),
                    candidate_entry_id: candidate.id.clone(),
                    score: rule.score(),
                    rule,
                });
            }
        }
        match suggestions.len() {
            0 => {}
            1 => {
                return Ok(ReconciliationResult::AutoMatch(suggestions.remove(0)));
            }
            _ => return Ok(ReconciliationResult::Suggested(suggestions)),
        }
    }
    Ok(ReconciliationResult::Unmatched)
}

fn matches_rule(
    rule: MatchRule,
    statement: &StatementLine,
    statement_date: i64,
    candidate: &EntryCandidate,
    candidate_date: i64,
    date_window_days: u16,
) -> Result<bool, ReconciliationError> {
    match rule {
        MatchRule::SameReference => {
            let Some(reference) = statement
                .reference
                .as_deref()
                .filter(|value| !value.is_empty())
            else {
                return Ok(false);
            };
            if candidate.reference.as_deref() != Some(reference) {
                return Ok(false);
            }
            movement_amount(statement, candidate)
        }
        MatchRule::AmountDate => {
            if statement.is_fee || candidate.mobile_money_split.is_some() {
                return Ok(false);
            }
            Ok(statement.amount == candidate.amount
                && within_date_window(statement_date, candidate_date, date_window_days))
        }
        MatchRule::MobileMoneySplit => {
            let Some(split) = candidate.mobile_money_split.as_ref() else {
                return Ok(false);
            };
            if !within_date_window(statement_date, candidate_date, date_window_days)
                || !is_mobile_money_account(split.principal_account.as_str())
                || !is_fee_account(split.fee_account.as_str())
            {
                return Ok(false);
            }
            let total = split
                .principal_amount
                .0
                .checked_add(split.fee_amount.0)
                .ok_or(ReconciliationError::AmountOverflow)?;
            if total != candidate.amount.0 {
                return Ok(false);
            }
            Ok(if statement.is_fee {
                statement.amount == split.fee_amount
            } else {
                statement.amount == split.principal_amount
            })
        }
    }
}

fn movement_amount(
    statement: &StatementLine,
    candidate: &EntryCandidate,
) -> Result<bool, ReconciliationError> {
    if let Some(split) = candidate.mobile_money_split.as_ref() {
        let total = split
            .principal_amount
            .0
            .checked_add(split.fee_amount.0)
            .ok_or(ReconciliationError::AmountOverflow)?;
        if total != candidate.amount.0
            || !is_mobile_money_account(split.principal_account.as_str())
            || !is_fee_account(split.fee_account.as_str())
        {
            return Ok(false);
        }
        return Ok(if statement.is_fee {
            statement.amount == split.fee_amount
        } else {
            statement.amount == split.principal_amount
        });
    }
    Ok(!statement.is_fee && statement.amount == candidate.amount)
}

fn is_mobile_money_account(code: &str) -> bool {
    code.starts_with("55")
}

fn is_fee_account(code: &str) -> bool {
    code == "631" || code == "6317"
}

fn within_date_window(left: i64, right: i64, days: u16) -> bool {
    left.abs_diff(right) <= u64::from(days)
}

fn parse_date(value: &str) -> Result<i64, ReconciliationError> {
    if value.len() != 10
        || !value.bytes().enumerate().all(|(index, byte)| {
            if index == 4 || index == 7 {
                byte == b'-'
            } else {
                byte.is_ascii_digit()
            }
        })
    {
        return Err(ReconciliationError::InvalidDate);
    }
    let year = value[0..4]
        .parse::<i64>()
        .map_err(|_| ReconciliationError::InvalidDate)?;
    let month = value[5..7]
        .parse::<i64>()
        .map_err(|_| ReconciliationError::InvalidDate)?;
    let day = value[8..10]
        .parse::<i64>()
        .map_err(|_| ReconciliationError::InvalidDate)?;
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days_in_month = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return Err(ReconciliationError::InvalidDate),
    };
    if !(1..=9999).contains(&year) || day < 1 || day > days_in_month {
        return Err(ReconciliationError::InvalidDate);
    }
    let adjusted_year = year - if month <= 2 { 1 } else { 0 };
    let era = adjusted_year / 400;
    let year_of_era = adjusted_year - era * 400;
    let adjusted_month = month + if month > 2 { -3 } else { 9 };
    let day_of_year = (153 * adjusted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    Ok(era * 146_097 + day_of_era)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(value: &str) -> Result<AccountCode, crate::AccountingError> {
        AccountCode::new(value)
    }

    fn statement(amount: i64, date: &str) -> StatementLine {
        StatementLine {
            id: "statement-1".into(),
            amount: Xof(amount),
            value_date: date.into(),
            reference: Some("ref-1".into()),
            is_fee: false,
        }
    }

    fn candidate(id: &str, amount: i64, date: &str) -> EntryCandidate {
        EntryCandidate {
            id: id.into(),
            status: EntryStatus::Posted,
            amount: Xof(amount),
            value_date: date.into(),
            reference: Some("ref-1".into()),
            mobile_money_split: None,
        }
    }

    #[test]
    fn exact_reference_is_the_strongest_rule() -> Result<(), Box<dyn std::error::Error>> {
        let result = reconcile(
            &statement(-1200, "2026-03-10"),
            &[candidate("entry-1", -1200, "2026-03-10")],
            3,
        )?;
        assert!(matches!(
            result,
            ReconciliationResult::AutoMatch(MatchSuggestion {
                rule: MatchRule::SameReference,
                score: 10_000,
                ..
            })
        ));
        Ok(())
    }

    #[test]
    fn two_exact_candidates_are_suggested_not_auto_matched(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let result = reconcile(
            &statement(1200, "2026-03-10"),
            &[
                candidate("entry-1", 1200, "2026-03-10"),
                candidate("entry-2", 1200, "2026-03-10"),
            ],
            3,
        )?;
        assert!(
            matches!(result, ReconciliationResult::Suggested(suggestions) if suggestions.len() == 2)
        );
        Ok(())
    }

    #[test]
    fn amount_and_date_match_inclusive_window_only_without_reference(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut statement = statement(1200, "2026-03-10");
        statement.reference = None;
        let within = reconcile(&statement, &[candidate("entry-1", 1200, "2026-03-13")], 3)?;
        assert!(matches!(
            within,
            ReconciliationResult::AutoMatch(MatchSuggestion {
                rule: MatchRule::AmountDate,
                ..
            })
        ));
        let outside = reconcile(&statement, &[candidate("entry-1", 1200, "2026-03-14")], 3)?;
        assert_eq!(outside, ReconciliationResult::Unmatched);
        Ok(())
    }

    #[test]
    fn mobile_money_fee_and_principal_stay_separate() -> Result<(), Box<dyn std::error::Error>> {
        let split = MobileMoneySplit {
            principal_amount: Xof(-10_000),
            fee_amount: Xof(-100),
            principal_account: code("55")?,
            fee_account: code("6317")?,
        };
        let mut entry = candidate("entry-1", -10_100, "2026-03-10");
        entry.reference = None;
        entry.mobile_money_split = Some(split);
        let mut principal = statement(-10_000, "2026-03-10");
        principal.reference = None;
        let principal_result = reconcile(&principal, &[entry.clone()], 3)?;
        assert!(matches!(
            principal_result,
            ReconciliationResult::AutoMatch(MatchSuggestion {
                rule: MatchRule::MobileMoneySplit,
                ..
            })
        ));
        let mut fee = statement(-100, "2026-03-10");
        fee.reference = None;
        fee.is_fee = true;
        assert!(matches!(
            reconcile(&fee, &[entry], 3)?,
            ReconciliationResult::AutoMatch(MatchSuggestion {
                rule: MatchRule::MobileMoneySplit,
                ..
            })
        ));
        Ok(())
    }

    #[test]
    fn signed_amounts_must_match_exactly() -> Result<(), Box<dyn std::error::Error>> {
        let mut statement = statement(-1200, "2026-03-10");
        statement.reference = None;
        assert!(matches!(
            reconcile(&statement, &[candidate("entry-1", -1200, "2026-03-10")], 0)?,
            ReconciliationResult::AutoMatch(_)
        ));
        statement.amount = Xof(1200);
        assert!(matches!(
            reconcile(&statement, &[candidate("entry-1", 1200, "2026-03-10")], 0)?,
            ReconciliationResult::AutoMatch(_)
        ));
        statement.amount = Xof(-1200);
        assert_eq!(
            reconcile(&statement, &[candidate("entry-1", 1200, "2026-03-10")], 0)?,
            ReconciliationResult::Unmatched
        );
        Ok(())
    }

    #[test]
    fn non_posted_entries_cannot_be_matched() -> Result<(), Box<dyn std::error::Error>> {
        let mut draft = candidate("entry-1", 1200, "2026-03-10");
        draft.status = EntryStatus::Draft;
        let mut statement = statement(1200, "2026-03-10");
        statement.reference = None;
        assert_eq!(
            reconcile(&statement, &[draft], 3)?,
            ReconciliationResult::Unmatched
        );
        Ok(())
    }
}
