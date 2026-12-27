//! Génération des suggestions de rapprochement 1:1 à l'import d'un relevé (#114).
//!
//! Le moteur pur existant (`core_accounting::reconcile`) décide ; ce
//! module ne fait que lui présenter des candidats issus de la base et
//! persister le résultat lorsqu'il est sans ambiguïté. Une suggestion
//! ne rapproche rien : la ligne passe `UNMATCHED -> SUGGESTED`, et
//! seul l'endpoint de confirmation humaine existant la fait passer à
//! `MATCHED` (avec l'audit `MATCH`).
//!
//! Règle 1:1 appliquée ici, volontairement étroite (ni split, ni
//! frais) :
//! - ligne importée non-frais, encore `UNMATCHED`, sans suggestion ;
//! - candidat du même tenant, dans le journal du compte financier du
//!   relevé, portant exactement une ligne `PRINCIPAL` sur le compte
//!   de trésorerie de ce compte financier ;
//! - le mouvement signé de cette ligne (`débit - crédit`) égale
//!   exactement le principal net des frais déjà séparés (montant
//!   importé moins les lignes de frais liées, #169 ; sans frais
//!   séparés, le montant signé importé) : le montant TTC d'une
//!   facture (compte fournisseur) ne suffit donc jamais, il faut
//!   l'écriture de paiement comptabilisée ;
//! - dates dans la fenêtre de rapprochement du tenant ;
//! - candidat `POSTED` (filtré par le moteur pur), non extourné, non
//!   déjà rapproché, ventilé ou proposé pour une autre ligne ;
//! - un seul candidat à la règle la plus forte : à égalité, aucune
//!   suggestion n'est persistée, l'arbitrage reste humain ;
//! - une écriture n'est proposée qu'à une seule ligne : si deux
//!   lignes du même import correspondent à la même écriture, rien
//!   n'est proposé pour elle (l'humain tranche, pas l'ordre du
//!   fichier) ; entre imports, la réservation active
//!   `match_entry_claims` (migration 0018) exclut toute écriture
//!   déjà proposée ou rapprochée ailleurs, y compris en concurrence.
//! - les réservations sont prises dans un ordre stable par
//!   identifiant d'écriture, jamais dans l'ordre des lignes : deux
//!   imports simultanés dont les lignes sont en ordre inverse
//!   réservent dans le même ordre et ne s'interbloquent pas. Les
//!   autres chemins qui réservent (confirmation 1:1, allocations)
//!   ne prennent qu'une seule réservation, donc aucun ordre à
//!   aligner de leur côté.

use core_accounting::{
    reconcile, EntryCandidate, EntryStatus, ReconciliationResult, StatementLine, Xof,
};
use sha2::{Digest, Sha256};
use sqlx::{Any, AnyPool, Row, Transaction};
use std::collections::HashMap;

const PERSISTENCE_ERROR: &str = "statement lines could not be persisted";

/// Génère les suggestions 1:1 des lignes déjà persistées d'un
/// document, dans sa propre transaction. Idempotent : une ligne qui
/// porte déjà une suggestion, ou qui n'est plus `UNMATCHED`, est
/// laissée telle quelle ; une relance ne crée aucun doublon.
pub(crate) async fn generate_for_document(
    pool: &AnyPool,
    tenant_id: &str,
    document_id: &str,
    now: &str,
) -> Result<usize, String> {
    let mut tx = pool
        .begin()
        .await
        .map_err(|_| PERSISTENCE_ERROR.to_owned())?;
    let generated = generate_for_document_tx(&mut tx, tenant_id, document_id, now).await?;
    tx.commit()
        .await
        .map_err(|_| PERSISTENCE_ERROR.to_owned())?;
    Ok(generated)
}

/// Même génération, dans la transaction d'import des lignes : les
/// lignes et leurs suggestions sont persistées atomiquement.
pub(crate) async fn generate_for_document_tx(
    tx: &mut Transaction<'_, Any>,
    tenant_id: &str,
    document_id: &str,
    now: &str,
) -> Result<usize, String> {
    let window_days: i32 =
        sqlx::query_scalar("SELECT reconciliation_date_window_days FROM tenants WHERE id = $1")
            .bind(tenant_id)
            .fetch_optional(&mut **tx)
            .await
            .map_err(|_| PERSISTENCE_ERROR.to_owned())?
            .ok_or_else(|| PERSISTENCE_ERROR.to_owned())?;
    let window_days = u16::try_from(window_days).map_err(|_| PERSISTENCE_ERROR.to_owned())?;

    let lines = sqlx::query(
        "SELECT l.id, l.financial_account_id, l.value_date, l.amount_xof, l.is_fee, \
                l.match_status, fa.ledger_account_code, fa.journal_code \
         FROM statement_lines l \
         JOIN financial_accounts fa \
           ON fa.id = l.financial_account_id AND fa.tenant_id = l.tenant_id \
         WHERE l.tenant_id = $1 AND l.document_id = $2 \
         ORDER BY l.line_no, l.id",
    )
    .bind(tenant_id)
    .bind(document_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(|_| PERSISTENCE_ERROR.to_owned())?;

    // Phase 1 : calculer, sans rien persister, la correspondance de
    // chaque ligne éligible. Une écriture qui correspond à deux
    // lignes du même import n'est proposée à aucune : l'humain
    // tranche, pas l'ordre du fichier. Le comptage porte sur les
    // correspondances du moteur (candidat unique ou candidats à
    // égalité), donc le résultat est indépendant de l'ordre.
    let mut proposals: Vec<(String, core_accounting::MatchSuggestion)> = Vec::new();
    let mut lines_per_entry: HashMap<String, usize> = HashMap::new();
    for line in &lines {
        let line_id: String = line
            .try_get("id")
            .map_err(|_| PERSISTENCE_ERROR.to_owned())?;
        let is_fee: i32 = line
            .try_get("is_fee")
            .map_err(|_| PERSISTENCE_ERROR.to_owned())?;
        let match_status: String = line
            .try_get("match_status")
            .map_err(|_| PERSISTENCE_ERROR.to_owned())?;
        if is_fee != 0 || match_status != "UNMATCHED" {
            continue;
        }
        // Idempotence : une suggestion existante (générée ou semée)
        // n'est ni dupliquée ni remplacée par une relance.
        let existing: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM match_suggestions \
             WHERE tenant_id = $1 AND statement_line_id = $2",
        )
        .bind(tenant_id)
        .bind(&line_id)
        .fetch_one(&mut **tx)
        .await
        .map_err(|_| PERSISTENCE_ERROR.to_owned())?;
        if existing > 0 {
            continue;
        }

        let financial_account_id: String = line
            .try_get("financial_account_id")
            .map_err(|_| PERSISTENCE_ERROR.to_owned())?;
        let ledger_account_code: String = line
            .try_get("ledger_account_code")
            .map_err(|_| PERSISTENCE_ERROR.to_owned())?;
        let journal_code: String = line
            .try_get("journal_code")
            .map_err(|_| PERSISTENCE_ERROR.to_owned())?;
        let amount_xof: i64 = line
            .try_get("amount_xof")
            .map_err(|_| PERSISTENCE_ERROR.to_owned())?;
        // Principal net des frais déjà séparés (#169) : le montant
        // importé est l'effet portefeuille total (principal +
        // composante frais signée, ligne `is_fee = 1` liée par
        // `fee_source_line_id`). La suggestion vise le principal
        // brut, comme la confirmation 1:1 et les allocations.
        // Sans frais séparés, cible inchangée.
        let separated_fees: i64 = sqlx::query_scalar(
            "SELECT CAST(COALESCE(SUM(amount_xof), 0) AS BIGINT) \
             FROM statement_lines \
             WHERE tenant_id = $1 AND fee_source_line_id = $2",
        )
        .bind(tenant_id)
        .bind(&line_id)
        .fetch_one(&mut **tx)
        .await
        .map_err(|_| PERSISTENCE_ERROR.to_owned())?;
        let amount_xof = amount_xof
            .checked_sub(separated_fees)
            .ok_or_else(|| PERSISTENCE_ERROR.to_owned())?;
        if amount_xof == 0 {
            // Frais séparés égaux au montant importé : aucun
            // principal à proposer, la ligne reste à l'humain.
            continue;
        }
        let value_date: String = line
            .try_get("value_date")
            .map_err(|_| PERSISTENCE_ERROR.to_owned())?;

        // Les écritures ne portent pas de compte financier : si un
        // autre compte actif du tenant partage journal et compte de
        // trésorerie, le candidat serait ambigu entre comptes.
        let twin_accounts: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM financial_accounts \
             WHERE tenant_id = $1 AND id <> $2 AND is_active = 1 \
               AND journal_code = $3 AND ledger_account_code = $4",
        )
        .bind(tenant_id)
        .bind(&financial_account_id)
        .bind(&journal_code)
        .bind(&ledger_account_code)
        .fetch_one(&mut **tx)
        .await
        .map_err(|_| PERSISTENCE_ERROR.to_owned())?;
        if twin_accounts > 0 {
            continue;
        }

        let rows = sqlx::query(
            "SELECT e.id, e.status, e.entry_date, \
                    CAST(jl.debit - jl.credit AS BIGINT) AS movement_xof \
             FROM journal_entries e \
             JOIN journal_lines jl \
               ON jl.entry_id = e.id AND jl.tenant_id = e.tenant_id \
             WHERE e.tenant_id = $1 AND e.journal_code = $2 \
               AND e.reverses_entry_id IS NULL \
               AND jl.account_code = $3 AND jl.line_role = 'PRINCIPAL' \
               AND CAST(jl.debit - jl.credit AS BIGINT) = $4 \
               AND (SELECT COUNT(*) FROM journal_lines x \
                    WHERE x.tenant_id = e.tenant_id AND x.entry_id = e.id \
                      AND x.account_code = $3) = 1 \
               AND NOT EXISTS (SELECT 1 FROM journal_lines f \
                    WHERE f.tenant_id = e.tenant_id AND f.entry_id = e.id \
                      AND f.line_role = 'MOBILE_MONEY_FEE') \
               AND NOT EXISTS (SELECT 1 FROM journal_entries r \
                    WHERE r.tenant_id = e.tenant_id \
                      AND r.reverses_entry_id = e.id AND r.status = 'POSTED') \
               AND NOT EXISTS (SELECT 1 FROM statement_lines m \
                    WHERE m.tenant_id = e.tenant_id \
                      AND m.matched_entry_id = e.id) \
               AND NOT EXISTS (SELECT 1 FROM statement_line_allocations a \
                    WHERE a.tenant_id = e.tenant_id \
                      AND a.journal_entry_id = e.id) \
               AND NOT EXISTS (SELECT 1 FROM match_entry_claims c \
                    WHERE c.tenant_id = e.tenant_id \
                      AND c.candidate_entry_id = e.id) \
               AND NOT EXISTS (SELECT 1 FROM match_suggestions s \
                    JOIN statement_lines sl \
                      ON sl.tenant_id = s.tenant_id \
                     AND sl.id = s.statement_line_id \
                    WHERE s.tenant_id = e.tenant_id \
                      AND s.candidate_entry_id = e.id \
                      AND s.statement_line_id <> $5 \
                      AND sl.match_status IN ('SUGGESTED', 'MATCHED')) \
             ORDER BY e.entry_date, e.id",
        )
        .bind(tenant_id)
        .bind(&journal_code)
        .bind(&ledger_account_code)
        .bind(amount_xof)
        .bind(&line_id)
        .fetch_all(&mut **tx)
        .await
        .map_err(|_| PERSISTENCE_ERROR.to_owned())?;

        let mut candidates = Vec::with_capacity(rows.len());
        for row in &rows {
            let status: String = row
                .try_get("status")
                .map_err(|_| PERSISTENCE_ERROR.to_owned())?;
            let status = match status.as_str() {
                "DRAFT" => EntryStatus::Draft,
                "PENDING_HITL" => EntryStatus::PendingHitl,
                "POSTED" => EntryStatus::Posted,
                "REJECTED" => EntryStatus::Rejected,
                _ => return Err(PERSISTENCE_ERROR.to_owned()),
            };
            candidates.push(EntryCandidate {
                id: row
                    .try_get("id")
                    .map_err(|_| PERSISTENCE_ERROR.to_owned())?,
                status,
                amount: Xof(row
                    .try_get("movement_xof")
                    .map_err(|_| PERSISTENCE_ERROR.to_owned())?),
                value_date: row
                    .try_get("entry_date")
                    .map_err(|_| PERSISTENCE_ERROR.to_owned())?,
                // Aucune référence d'écriture n'existe en base : la
                // règle SAME_REFERENCE ne peut pas être prouvée, seul
                // AMOUNT_DATE (montant signé exact + fenêtre) joue.
                reference: None,
                mobile_money_split: None,
            });
        }

        let statement = StatementLine {
            id: line_id.clone(),
            amount: Xof(amount_xof),
            value_date,
            reference: None,
            is_fee: false,
        };
        // Seul le candidat unique sera persisté. `Suggested`
        // (plusieurs candidats à égalité) ne produit aucune
        // suggestion, mais ses candidats comptent dans le
        // comptage inter-lignes : une écriture qui correspond
        // aussi à une autre ligne n'est proposée à aucune.
        match reconcile(&statement, &candidates, window_days) {
            Ok(ReconciliationResult::AutoMatch(suggestion)) => {
                *lines_per_entry
                    .entry(suggestion.candidate_entry_id.clone())
                    .or_insert(0) += 1;
                proposals.push((line_id, suggestion));
            }
            Ok(ReconciliationResult::Suggested(suggestions)) => {
                for suggestion in suggestions {
                    *lines_per_entry
                        .entry(suggestion.candidate_entry_id)
                        .or_insert(0) += 1;
                }
            }
            Ok(ReconciliationResult::Unmatched) => {}
            Err(_) => return Err(PERSISTENCE_ERROR.to_owned()),
        }
    }

    // Phase 2 : persister les propositions sans ambiguïté
    // inter-lignes. La réservation active (0018) est insérée en
    // premier, en ON CONFLICT DO NOTHING : si un import ou une
    // confirmation concurrente a déjà réservé l'écriture, cette
    // ligne reste simplement UNMATCHED, sans suggestion, et
    // l'import n'échoue pas.
    //
    // Ordre de réservation stable par identifiant d'écriture, pas
    // par ordre des lignes du fichier : deux imports simultanés en
    // ordre de lignes inverse réservent alors dans le même ordre.
    // Sans ce tri, chacun peut détenir la réservation que l'autre
    // attend (insertion spéculative PostgreSQL) et la base avorte
    // l'un des deux imports en interblocage. Le tri ne change pas
    // le résultat : les propositions ambiguës inter-lignes sont
    // déjà écartées, et à écriture égale l'ordre des lignes est un
    // simple départage déterministe.
    proposals.sort_by(|(line_a, suggestion_a), (line_b, suggestion_b)| {
        suggestion_a
            .candidate_entry_id
            .cmp(&suggestion_b.candidate_entry_id)
            .then_with(|| line_a.cmp(line_b))
    });
    let mut generated = 0usize;
    for (line_id, suggestion) in proposals {
        if lines_per_entry
            .get(&suggestion.candidate_entry_id)
            .copied()
            .unwrap_or(0)
            > 1
        {
            continue;
        }
        let claim = sqlx::query(
            "INSERT INTO match_entry_claims \
             (tenant_id, candidate_entry_id, statement_line_id, suggestion_id, created_at) \
             VALUES ($1, $2, $3, $4, $5) \
             ON CONFLICT (tenant_id, candidate_entry_id) DO NOTHING",
        )
        .bind(tenant_id)
        .bind(&suggestion.candidate_entry_id)
        .bind(&line_id)
        .bind(suggestion_id(
            tenant_id,
            &line_id,
            &suggestion.candidate_entry_id,
        ))
        .bind(now)
        .execute(&mut **tx)
        .await
        .map_err(|_| PERSISTENCE_ERROR.to_owned())?;
        if claim.rows_affected() == 0 {
            continue;
        }

        sqlx::query(
            "INSERT INTO match_suggestions \
             (id, tenant_id, statement_line_id, candidate_entry_id, score, rule_applied, created_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(suggestion_id(
            tenant_id,
            &line_id,
            &suggestion.candidate_entry_id,
        ))
        .bind(tenant_id)
        .bind(&line_id)
        .bind(&suggestion.candidate_entry_id)
        .bind(i32::from(suggestion.score))
        .bind(suggestion.rule.as_str())
        .bind(now)
        .execute(&mut **tx)
        .await
        .map_err(|_| PERSISTENCE_ERROR.to_owned())?;
        let updated = sqlx::query(
            "UPDATE statement_lines SET match_status = 'SUGGESTED' \
             WHERE tenant_id = $1 AND id = $2 AND match_status = 'UNMATCHED'",
        )
        .bind(tenant_id)
        .bind(&line_id)
        .execute(&mut **tx)
        .await
        .map_err(|_| PERSISTENCE_ERROR.to_owned())?;
        if updated.rows_affected() == 0 {
            return Err(PERSISTENCE_ERROR.to_owned());
        }
        generated += 1;
    }
    Ok(generated)
}

/// Identifiant déterministe du couple (ligne, candidat) : la clé
/// primaire interdit physiquement un doublon de la même suggestion.
fn suggestion_id(tenant_id: &str, statement_line_id: &str, candidate_entry_id: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(tenant_id.as_bytes());
    hasher.update([0]);
    hasher.update(statement_line_id.as_bytes());
    hasher.update([0]);
    hasher.update(candidate_entry_id.as_bytes());
    format!("sug-{:x}", hasher.finalize())
}
