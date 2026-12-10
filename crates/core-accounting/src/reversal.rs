//! Extourne (contre-passation) d'une ecriture POSTED (issue #37, CLAUDE.md invariant 3).
//!
//! Une ecriture POSTED est intangible : elle ne peut jamais etre modifiee ni
//! supprimee. La seule correction possible est une nouvelle ecriture, l'extourne,
//! qui inverse exactement chaque ligne (debit <-> credit, memes montants `i64`
//! XOF) et reference l'originale via `reverses_entry_id`. L'extourne nait
//! POSTED : elle ne passe pas par HITL. L'originale n'est jamais modifiee ;
//! "marquee comme extournee" signifie simplement qu'une extourne la reference.
//!
//! Regles appliquees ici (les gardes SQL les repetent en base) :
//! - l'originale doit etre POSTED ;
//! - l'originale ne doit pas etre elle-meme une extourne ;
//! - une seule extourne par ecriture (unicite en base ; l'appelant verifie
//!   l'absence d'extourne existante avant d'appeler cette fonction) ;
//! - journal d'origine par defaut, libelle prefixe `EXT-`, date du jour du tenant.

use crate::posting::validate_date;
use crate::{
    AccountCatalog, AccountingError, BalancedEntry, EntryStatus, JournalEntryDraft, JournalLine,
    Side,
};
use thiserror::Error;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ReversalError {
    #[error("only a POSTED entry can be reversed")]
    NotPosted,
    #[error("entry is itself a reversal and cannot be reversed")]
    IsReversal,
    #[error("reversal id must not be empty")]
    EmptyReversalId,
    #[error("invalid reversal date, expected a real calendar date in YYYY-MM-DD format: {0}")]
    InvalidDate(String),
    #[error(transparent)]
    Accounting(#[from] AccountingError),
}

/// Genere l'extourne d'une ecriture POSTED, equilibree et validee.
///
/// `original` est l'ecriture telle que lue en base, `original_status` son
/// statut courant. `reversal_date` est la date du jour du tenant
/// (YYYY-MM-DD). Le libelle est `EXT- <description d'origine>` et le
/// journal celui de l'originale. Les montants ne sont jamais recalcules :
/// chaque ligne est inversee a montant egal, donc l'extourne a exactement
/// les totaux inverses de l'originale ; `balance()` verifie l'equilibre
/// avec arithmetique verifiee (depassement `i64` refuse).
pub fn reverse_entry(
    original: &JournalEntryDraft,
    original_status: EntryStatus,
    reversal_id: &str,
    reversal_date: &str,
    catalog: &dyn AccountCatalog,
) -> Result<BalancedEntry, ReversalError> {
    if original_status != EntryStatus::Posted {
        return Err(ReversalError::NotPosted);
    }
    if original.reverses_entry_id.is_some() {
        return Err(ReversalError::IsReversal);
    }
    if reversal_id.trim().is_empty() {
        return Err(ReversalError::EmptyReversalId);
    }
    validate_date(reversal_date)
        .map_err(|_| ReversalError::InvalidDate(reversal_date.to_owned()))?;
    let lines = original
        .lines
        .iter()
        .map(|line| JournalLine {
            line_no: line.line_no,
            account: line.account.clone(),
            side: match line.side {
                Side::Debit => Side::Credit,
                Side::Credit => Side::Debit,
            },
            amount: line.amount,
            role: line.role,
            third_party_id: line.third_party_id.clone(),
            label: line.label.clone(),
            tax_rule_id: line.tax_rule_id.clone(),
        })
        .collect();
    let draft = JournalEntryDraft {
        id: reversal_id.to_owned(),
        tenant_id: original.tenant_id.clone(),
        journal_code: original.journal_code.clone(),
        entry_date: reversal_date.to_owned(),
        description: format!("EXT- {}", original.description),
        document_id: original.document_id.clone(),
        reverses_entry_id: Some(original.id.clone()),
        confidence: original.confidence,
        lines,
    };
    Ok(draft.balance(catalog)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AccountCode, ConfidenceBp, LineRole, Xof};

    struct All;
    impl AccountCatalog for All {
        fn contains(&self, _: &AccountCode) -> bool {
            true
        }
    }

    struct DenyAll;
    impl AccountCatalog for DenyAll {
        fn contains(&self, _: &AccountCode) -> bool {
            false
        }
    }

    fn line(
        n: u32,
        account: &str,
        side: Side,
        amount: i64,
    ) -> Result<JournalLine, AccountingError> {
        Ok(JournalLine {
            line_no: n,
            account: AccountCode::new(account)?,
            side,
            amount: Xof(amount),
            role: LineRole::Other,
            third_party_id: None,
            label: None,
            tax_rule_id: None,
        })
    }

    fn draft(lines: Vec<JournalLine>) -> JournalEntryDraft {
        JournalEntryDraft {
            id: "entry-1".into(),
            tenant_id: "tenant-a".into(),
            journal_code: "BQ".into(),
            entry_date: "2026-01-02".into(),
            description: "virement client".into(),
            document_id: Some("doc-1".into()),
            reverses_entry_id: None,
            confidence: Some(ConfidenceBp::new(9_000).expect("valid confidence")),
            lines,
        }
    }

    fn two_lines() -> Result<Vec<JournalLine>, AccountingError> {
        Ok(vec![
            line(1, "6317", Side::Debit, 100)?,
            line(2, "55", Side::Credit, 100)?,
        ])
    }

    #[test]
    fn reversal_inverts_sides_and_balances() -> Result<(), ReversalError> {
        let reversed = reverse_entry(
            &draft(two_lines().map_err(ReversalError::Accounting)?),
            EntryStatus::Posted,
            "entry-2",
            "2026-12-10",
            &All,
        )?;
        let draft = reversed.draft();
        assert_eq!(draft.id, "entry-2");
        assert_eq!(draft.tenant_id, "tenant-a");
        assert_eq!(draft.journal_code, "BQ");
        assert_eq!(draft.entry_date, "2026-12-10");
        assert_eq!(draft.description, "EXT- virement client");
        assert_eq!(draft.document_id.as_deref(), Some("doc-1"));
        assert_eq!(draft.reverses_entry_id.as_deref(), Some("entry-1"));
        assert_eq!(reversed.total(), Xof(100));
        assert_eq!(draft.lines[0].side, Side::Credit);
        assert_eq!(draft.lines[0].amount, Xof(100));
        assert_eq!(draft.lines[1].side, Side::Debit);
        assert_eq!(draft.lines[1].amount, Xof(100));
        Ok(())
    }

    #[test]
    fn reversal_preserves_roles_parties_and_labels() -> Result<(), ReversalError> {
        let mut lines = two_lines().map_err(ReversalError::Accounting)?;
        lines[0].role = LineRole::MobileMoneyFee;
        lines[0].third_party_id = Some("tp-1".into());
        lines[0].label = Some("frais wave".into());
        lines[0].tax_rule_id = Some("CI_TVA_18".into());
        let reversed = reverse_entry(
            &draft(lines),
            EntryStatus::Posted,
            "entry-2",
            "2026-12-10",
            &All,
        )?;
        let first = &reversed.draft().lines[0];
        assert_eq!(first.role, LineRole::MobileMoneyFee);
        assert_eq!(first.third_party_id.as_deref(), Some("tp-1"));
        assert_eq!(first.label.as_deref(), Some("frais wave"));
        assert_eq!(first.tax_rule_id.as_deref(), Some("CI_TVA_18"));
        Ok(())
    }

    #[test]
    fn non_posted_entries_are_rejected() -> Result<(), ReversalError> {
        let original = draft(two_lines().map_err(ReversalError::Accounting)?);
        for status in [
            EntryStatus::Draft,
            EntryStatus::PendingHitl,
            EntryStatus::Rejected,
        ] {
            assert_eq!(
                reverse_entry(&original, status, "entry-2", "2026-12-10", &All).err(),
                Some(ReversalError::NotPosted)
            );
        }
        Ok(())
    }

    #[test]
    fn reversal_of_a_reversal_is_rejected() -> Result<(), ReversalError> {
        let mut original = draft(two_lines().map_err(ReversalError::Accounting)?);
        original.reverses_entry_id = Some("entry-0".into());
        assert_eq!(
            reverse_entry(
                &original,
                EntryStatus::Posted,
                "entry-2",
                "2026-12-10",
                &All
            )
            .err(),
            Some(ReversalError::IsReversal)
        );
        Ok(())
    }

    #[test]
    fn empty_reversal_id_is_rejected() -> Result<(), ReversalError> {
        let original = draft(two_lines().map_err(ReversalError::Accounting)?);
        assert_eq!(
            reverse_entry(&original, EntryStatus::Posted, "  ", "2026-12-10", &All).err(),
            Some(ReversalError::EmptyReversalId)
        );
        Ok(())
    }

    #[test]
    fn invalid_reversal_dates_are_rejected() -> Result<(), ReversalError> {
        let original = draft(two_lines().map_err(ReversalError::Accounting)?);
        for date in ["2026-02-30", "10/12/2026", "2026-13-01", ""] {
            assert_eq!(
                reverse_entry(&original, EntryStatus::Posted, "entry-2", date, &All).err(),
                Some(ReversalError::InvalidDate(date.to_owned()))
            );
        }
        Ok(())
    }

    #[test]
    fn unbalanced_original_is_rejected() -> Result<(), ReversalError> {
        let lines = vec![
            line(1, "6317", Side::Debit, 100).map_err(ReversalError::Accounting)?,
            line(2, "55", Side::Credit, 99).map_err(ReversalError::Accounting)?,
        ];
        assert_eq!(
            reverse_entry(
                &draft(lines),
                EntryStatus::Posted,
                "entry-2",
                "2026-12-10",
                &All
            )
            .err(),
            Some(ReversalError::Accounting(AccountingError::Unbalanced {
                // L'extourne inverse les cotes : debit 100 / credit 99 devient 99 / 100.
                debit: 99,
                credit: 100
            }))
        );
        Ok(())
    }

    #[test]
    fn overflow_is_rejected() -> Result<(), ReversalError> {
        let half = i64::MAX / 2 + 1;
        let lines = vec![
            line(1, "6317", Side::Debit, half).map_err(ReversalError::Accounting)?,
            line(2, "601", Side::Debit, half).map_err(ReversalError::Accounting)?,
            line(3, "55", Side::Credit, i64::MAX).map_err(ReversalError::Accounting)?,
        ];
        assert_eq!(
            reverse_entry(
                &draft(lines),
                EntryStatus::Posted,
                "entry-2",
                "2026-12-10",
                &All
            )
            .err(),
            Some(ReversalError::Accounting(AccountingError::Overflow))
        );
        Ok(())
    }

    #[test]
    fn unknown_account_is_rejected() -> Result<(), ReversalError> {
        let original = draft(two_lines().map_err(ReversalError::Accounting)?);
        assert_eq!(
            reverse_entry(
                &original,
                EntryStatus::Posted,
                "entry-2",
                "2026-12-10",
                &DenyAll
            )
            .err(),
            Some(ReversalError::Accounting(AccountingError::UnknownAccount(
                "6317".into()
            )))
        );
        Ok(())
    }
}
