//! Bilan SYSCOHADA (#214) : actif brut/amortissements/net, passif,
//! routage par le sens du solde, équilibre affiché.
//!
//! Décisions (issue #214) :
//! - Calculé, jamais figé : chaque appel relit les écritures POSTED
//!   jusqu'à la date d'arrêté. Aucune table, aucun instantané.
//! - Le modèle est une donnée (`specs/syscohada_balance_sheet.yaml`,
//!   chargé via `statements.rs` consommé tel quel) : aucun code de
//!   compte dans ce module, un test de garde le vérifie. Le chargeur
//!   de #213 porte `side` par ligne et des formules vers des refs
//!   antérieures : les détails précèdent donc leurs totaux dans le
//!   fichier, et `printed_sign` encode les sens particuliers
//!   (`-` capital non appelé, `+/-` lignes acceptant les deux sens).
//! - Routage par le sens du solde, jamais par le préfixe seul :
//!   actif = soldes débiteurs des classes 1 à 5, passif = soldes
//!   créditeurs. Un solde du sens opposé à sa ligne officielle va
//!   au seau « comptes non affectés » du côté de son sens, inclus
//!   dans le total général de ce côté : rien n'est supprimé ni
//!   fusionné en silence, aucun compte d'attente n'est inventé.
//! - Le résultat net de l'exercice (CJ) est calculé par une requête
//!   propre sur les classes 6, 7 et 8 de l'exercice arrêté à la
//!   date d'arrêté, jamais lu dans un compte ; CJ1 porte les
//!   soldes des comptes de résultat antérieurs (ligne ajoutée au
//!   tableau officiel, écart documenté dans le modèle).
//! - Équilibre exigé et affiché : l'écart actif - passif est rendu
//!   tel quel, jamais absorbé par une ligne d'équilibrage.
//! - Amortissements partagés entre lignes (mention (p) du tableau
//!   officiel, comptes génériques du plan) : répartis au prorata
//!   des bruts des lignes concernées, reste au plus fort brut.
//! - Rien n'est validé par un expert : `verified: false`, mention
//!   affichée, régime SMT averti mais calculé.

use crate::income_statement::{CatalogAccount, FiscalYearInfo, LedgerLine, StatementControl};
use crate::statements::{parse_statement_model, StatementLineKind, StatementModel};
use crate::{
    authenticate, bad_request, report_tenant_country, require_tenant_path, valid_report_date,
    ApiError, ApiScope, AppState,
};
use axum::{
    extract::{Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::{AnyPool, Row};
use std::collections::BTreeMap;
use std::sync::OnceLock;

pub(crate) const BALANCE_SHEET_YAML: &str =
    include_str!("../../../specs/syscohada_balance_sheet.yaml");

pub(crate) fn balance_sheet_model() -> Result<StatementModel, ApiError> {
    static MODEL: OnceLock<Result<StatementModel, String>> = OnceLock::new();
    match MODEL.get_or_init(|| {
        parse_statement_model(BALANCE_SHEET_YAML).map_err(|error| error.to_string())
    }) {
        Ok(model) => Ok(model.clone()),
        Err(message) => Err(ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "statement model invalid",
        )
        .with_detail(json!({
            "code": "statement_model_invalid",
            "detail": message,
        }))),
    }
}

/// Comptes de report du résultat déclarés par le modèle sur la
/// ligne CJ (bénéfice, perte), dans cet ordre. Jamais codés en dur.
pub(crate) fn result_accounts(model: &StatementModel) -> Option<(String, String)> {
    let codes = &model.line("CJ")?.accounts.as_ref()?.codes;
    match codes.as_slice() {
        [profit, loss] => Some((profit.clone(), loss.clone())),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Calcul pur : modèle + plan + soldes par compte -> bilan
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ComputeError {
    Overflow,
}

impl ComputeError {
    pub(crate) fn into_api_error(self) -> ApiError {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "balance sheet amount overflow",
        )
        .with_detail(json!({ "code": "balance_sheet_overflow" }))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ComputedLine {
    pub gross_xof: i64,
    pub depreciation_xof: i64,
    pub net_xof: i64,
    pub accounts: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ComputedBalanceSheet {
    /// Aligné sur les lignes du modèle.
    pub lines: Vec<ComputedLine>,
    pub unmapped_actif: Vec<(String, i64)>,
    pub unmapped_passif: Vec<(String, i64)>,
    pub unmapped_actif_xof: i64,
    pub unmapped_passif_xof: i64,
    pub lines_without_postable: Vec<String>,
    pub total_actif_xof: i64,
    pub total_passif_xof: i64,
    /// Écart actif - passif, jamais absorbé.
    pub gap_xof: i64,
}

fn checked_add(total: i64, amount: i64) -> Result<i64, ComputeError> {
    total.checked_add(amount).ok_or(ComputeError::Overflow)
}

fn is_balance_account(account_code: &str) -> bool {
    matches!(
        account_code.chars().next(),
        Some('1' | '2' | '3' | '4' | '5')
    )
}

/// Longueur du motif le plus long couvrant le compte (préfixe ou
/// code exact), pour départager les lignes qui partagent un compte.
fn match_len(accounts: &crate::statements::StatementAccounts, code: &str) -> Option<usize> {
    if !accounts.covers(code) {
        return None;
    }
    let mut best = 0usize;
    for prefix in &accounts.prefixes {
        if code.starts_with(prefix.as_str()) {
            best = best.max(prefix.len());
        }
    }
    for exact in &accounts.codes {
        if exact == code {
            best = best.max(exact.len() + 100);
        }
    }
    Some(best)
}

/// Calcule le bilan. `balances` : solde signé débit - crédit par
/// compte (classes 1 à 5, cumul jusqu'à l'arrêté). `result_xof` :
/// résultat calculé de l'exercice (crédit - débit classes 6/7/8).
pub(crate) fn compute_balance_sheet(
    model: &StatementModel,
    catalog: &[CatalogAccount],
    balances: &BTreeMap<String, i64>,
    result_xof: i64,
) -> Result<ComputedBalanceSheet, ComputeError> {
    let mut lines: Vec<ComputedLine> = vec![ComputedLine::default(); model.lines.len()];
    let mut lines_without_postable = Vec::new();
    for (index, line) in model.lines.iter().enumerate() {
        if line.kind != StatementLineKind::Line || line.reference == "CJ" {
            continue;
        }
        let Some(accounts) = &line.accounts else {
            continue;
        };
        let mut has_postable = false;
        for account in catalog {
            if accounts.covers(&account.code) {
                lines[index].accounts.push(account.code.clone());
                has_postable = has_postable || account.is_postable;
            }
        }
        if !has_postable {
            lines_without_postable.push(line.reference.clone());
        }
    }

    let mut unmapped_actif: Vec<(String, i64)> = Vec::new();
    let mut unmapped_passif: Vec<(String, i64)> = Vec::new();

    // Amortissements/dépréciations d'abord (soldes créditeurs) :
    // un compte couvert par plusieurs lignes est réparti au
    // prorata des bruts, calculés dans un premier passage.
    let mut gross: Vec<i64> = vec![0; model.lines.len()];
    let mut depreciation_alloc: Vec<i64> = vec![0; model.lines.len()];

    // Premier passage : bruts et passif (hors amortissements).
    // Un compte d'amortissement est reconnu par les
    // `depreciation_accounts` d'au moins une ligne d'actif et
    // n'entre jamais en brut/passif par ses préfixes de bilan.
    let depreciation_candidates = |code: &str| -> Vec<(usize, usize)> {
        model
            .lines
            .iter()
            .enumerate()
            .filter_map(|(index, line)| {
                let depr = line.depreciation_accounts.as_ref()?;
                if let Some(len) = match_len(depr, code) {
                    // Compte générique du plan (ex. amortissements
                    // du matériel) : les lignes dont un motif est un
                    // sous-compte de ce code partagent aussi le solde,
                    // au prorata des bruts.
                    let generic = depr
                        .prefixes
                        .iter()
                        .any(|prefix| prefix.len() > code.len() && prefix.starts_with(code));
                    return Some((index, if generic { code.len() } else { len }));
                }
                // Ligne sans motif couvrant le code générique mais
                // déclarant ses sous-comptes : candidate au prorata.
                let declares_subaccount = depr
                    .prefixes
                    .iter()
                    .any(|prefix| prefix.len() > code.len() && prefix.starts_with(code));
                declares_subaccount.then_some((index, code.len()))
            })
            .collect()
    };

    for (code, balance) in balances {
        if *balance == 0 || !is_balance_account(code) {
            continue;
        }
        let debit_balance = *balance > 0;
        let candidates = depreciation_candidates(code);
        if !candidates.is_empty() && !debit_balance {
            continue; // traité au passage amortissements
        }
        if !candidates.is_empty() && debit_balance {
            // Amortissement débiteur : sens opposé, seau actif.
            unmapped_actif.push((code.clone(), *balance));
            continue;
        }
        // Lignes candidates par le sens : actif si débiteur,
        // passif si créditeur, lignes +/- des deux côtés,
        // CB (printed_sign "-") attend un solde débiteur au passif.
        let mut best: Option<(usize, usize)> = None;
        for (index, line) in model.lines.iter().enumerate() {
            if line.kind != StatementLineKind::Line || line.reference == "CJ" {
                continue;
            }
            let Some(accounts) = &line.accounts else {
                continue;
            };
            let Some(len) = match_len(accounts, code) else {
                continue;
            };
            let side = line.side.as_deref().unwrap_or("");
            let any_sign = line.printed_sign.as_deref() == Some("+/-");
            let negative_line = line.printed_sign.as_deref() == Some("-");
            let accepts = any_sign
                || (side == "ACTIF" && debit_balance)
                || (side == "PASSIF" && !debit_balance && !negative_line)
                || (side == "PASSIF" && debit_balance && negative_line);
            if !accepts {
                continue;
            }
            if best.map_or(true, |(_, best_len)| len > best_len) {
                best = Some((index, len));
            }
        }
        match best {
            Some((index, _)) => {
                let line = &model.lines[index];
                let amount = if line.side.as_deref() == Some("ACTIF") {
                    *balance
                } else {
                    // Passif : crédit - débit (CB débiteur sort
                    // négatif, CH/CJ1 portent leur sens réel).
                    balance.checked_neg().ok_or(ComputeError::Overflow)?
                };
                gross[index] = checked_add(gross[index], amount)?;
            }
            None => {
                if debit_balance {
                    unmapped_actif.push((code.clone(), *balance));
                } else {
                    unmapped_passif.push((
                        code.clone(),
                        balance.checked_neg().ok_or(ComputeError::Overflow)?,
                    ));
                }
            }
        }
    }

    // Passage amortissements : solde créditeur positif, réparti
    // entre lignes candidates au plus long motif, au prorata des
    // bruts (reste à la ligne au plus fort brut, à défaut la
    // première).
    for (code, balance) in balances {
        if *balance >= 0 || !is_balance_account(code) {
            continue;
        }
        let candidates = depreciation_candidates(code);
        if candidates.is_empty() {
            continue;
        }
        let amount = balance.checked_neg().ok_or(ComputeError::Overflow)?;
        let max_len = candidates.iter().map(|(_, len)| *len).max().unwrap_or(0);
        let targets: Vec<usize> = candidates
            .iter()
            .filter(|(_, len)| *len == max_len)
            .map(|(index, _)| *index)
            .collect();
        if targets.len() == 1 {
            depreciation_alloc[targets[0]] = checked_add(depreciation_alloc[targets[0]], amount)?;
            continue;
        }
        let total_gross: i128 = targets.iter().map(|index| gross[*index] as i128).sum();
        let mut allocated = 0i64;
        let mut shares: Vec<(usize, i64)> = Vec::new();
        for index in &targets {
            let share = if total_gross > 0 {
                ((amount as i128 * gross[*index] as i128) / total_gross) as i64
            } else {
                0
            };
            allocated = checked_add(allocated, share)?;
            shares.push((*index, share));
        }
        let remainder = amount
            .checked_sub(allocated)
            .ok_or(ComputeError::Overflow)?;
        let remainder_target = targets
            .iter()
            .max_by_key(|index| gross[**index])
            .copied()
            .unwrap_or(targets[0]);
        for (index, share) in shares {
            let extra = if index == remainder_target {
                remainder
            } else {
                0
            };
            depreciation_alloc[index] =
                checked_add(depreciation_alloc[index], checked_add(share, extra)?)?;
        }
    }

    for (index, line) in model.lines.iter().enumerate() {
        if line.kind != StatementLineKind::Line {
            continue;
        }
        if line.reference == "CJ" {
            lines[index].net_xof = result_xof;
            continue;
        }
        lines[index].gross_xof = gross[index];
        lines[index].depreciation_xof = depreciation_alloc[index];
        lines[index].net_xof = gross[index]
            .checked_sub(depreciation_alloc[index])
            .ok_or(ComputeError::Overflow)?;
    }

    let mut unmapped_actif_xof = 0i64;
    for (_, amount) in &unmapped_actif {
        unmapped_actif_xof = checked_add(unmapped_actif_xof, *amount)?;
    }
    let mut unmapped_passif_xof = 0i64;
    for (_, amount) in &unmapped_passif {
        unmapped_passif_xof = checked_add(unmapped_passif_xof, *amount)?;
    }

    // Totaux par formule (refs antérieures), seau inclus dans le
    // total général de son côté (BZ actif, DZ passif).
    let index_of = |reference: &str| {
        model
            .lines
            .iter()
            .position(|line| line.reference == reference)
    };
    for (index, line) in model.lines.iter().enumerate() {
        if line.kind != StatementLineKind::Subtotal {
            continue;
        }
        let mut total = 0i64;
        let mut gross_total = 0i64;
        let mut depreciation_total = 0i64;
        if let Some(formula) = &line.formula {
            for term in formula {
                let (sign, target) = match term.strip_prefix('-') {
                    Some(target) => (-1i64, target),
                    None => (1i64, term.strip_prefix('+').unwrap_or(term.as_str())),
                };
                let Some(target_index) = index_of(target) else {
                    continue;
                };
                total = checked_add(
                    total,
                    lines[target_index]
                        .net_xof
                        .checked_mul(sign)
                        .ok_or(ComputeError::Overflow)?,
                )?;
                gross_total = checked_add(
                    gross_total,
                    lines[target_index]
                        .gross_xof
                        .checked_mul(sign)
                        .ok_or(ComputeError::Overflow)?,
                )?;
                depreciation_total = checked_add(
                    depreciation_total,
                    lines[target_index]
                        .depreciation_xof
                        .checked_mul(sign)
                        .ok_or(ComputeError::Overflow)?,
                )?;
            }
        }
        if line.reference == "BZ" {
            total = checked_add(total, unmapped_actif_xof)?;
            gross_total = checked_add(gross_total, unmapped_actif_xof)?;
        }
        if line.reference == "DZ" {
            total = checked_add(total, unmapped_passif_xof)?;
        }
        lines[index].net_xof = total;
        lines[index].gross_xof = gross_total;
        lines[index].depreciation_xof = depreciation_total;
    }

    let total_actif_xof = index_of("BZ")
        .map(|index| lines[index].net_xof)
        .unwrap_or(0);
    let total_passif_xof = index_of("DZ")
        .map(|index| lines[index].net_xof)
        .unwrap_or(0);
    let gap_xof = total_actif_xof
        .checked_sub(total_passif_xof)
        .ok_or(ComputeError::Overflow)?;

    Ok(ComputedBalanceSheet {
        lines,
        unmapped_actif,
        unmapped_passif,
        unmapped_actif_xof,
        unmapped_passif_xof,
        lines_without_postable,
        total_actif_xof,
        total_passif_xof,
        gap_xof,
    })
}

// ---------------------------------------------------------------------------
// Lectures partagées (bilan + clôture annuelle)
// ---------------------------------------------------------------------------

pub(crate) async fn load_catalog(pool: &AnyPool) -> Result<Vec<CatalogAccount>, ApiError> {
    let rows = sqlx::query("SELECT code, label, is_postable FROM accounts ORDER BY code")
        .fetch_all(pool)
        .await?;
    rows.iter()
        .map(|row| {
            Ok(CatalogAccount {
                code: row.try_get("code")?,
                label: row.try_get("label")?,
                is_postable: row.try_get::<i32, _>("is_postable")? != 0,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()
        .map_err(ApiError::from)
}

pub(crate) async fn load_fiscal_years(
    pool: &AnyPool,
    tenant_id: &str,
) -> Result<Vec<FiscalYearInfo>, ApiError> {
    let rows = sqlx::query(
        "SELECT id, label, start_date, end_date, status, opening_entry_id, \
                closed_at, closed_by, closed_note, reopened_at, reopened_by, \
                reopen_note, created_at \
         FROM fiscal_years WHERE tenant_id = $1 ORDER BY start_date",
    )
    .bind(tenant_id)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            Ok(FiscalYearInfo {
                id: row.try_get("id")?,
                label: row.try_get("label")?,
                start_date: row.try_get("start_date")?,
                end_date: row.try_get("end_date")?,
                status: row.try_get("status")?,
                opening_entry_id: row.try_get("opening_entry_id")?,
                closed_at: row.try_get("closed_at")?,
                closed_by: row.try_get("closed_by")?,
                closed_note: row.try_get("closed_note")?,
                reopened_at: row.try_get("reopened_at")?,
                reopened_by: row.try_get("reopened_by")?,
                reopen_note: row.try_get("reopen_note")?,
                created_at: row.try_get("created_at")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()
        .map_err(ApiError::from)
}

/// Soldes débit - crédit par compte, écritures POSTED de
/// l'exercice (`from` = premier jour, à-nouveaux inclus) jusqu'à
/// `as_of` inclus : l'à-nouveaux remplace les soldes antérieurs,
/// les cumuler compterait deux fois. `is_opening` sépare les
/// à-nouveaux.
pub(crate) async fn load_balances(
    pool: &AnyPool,
    tenant_id: &str,
    from: &str,
    as_of: &str,
) -> Result<Vec<LedgerLine>, ApiError> {
    let rows = sqlx::query(
        "SELECT l.account_code AS account_code, \
                CASE WHEN COALESCE(j.kind, '') = 'OPENING' THEN 1 ELSE 0 END AS is_opening, \
                CAST(COALESCE(SUM(l.debit), 0) AS BIGINT) AS total_debit_xof, \
                CAST(COALESCE(SUM(l.credit), 0) AS BIGINT) AS total_credit_xof \
         FROM journal_entries e \
         JOIN journal_lines l ON l.tenant_id = e.tenant_id AND l.entry_id = e.id \
         LEFT JOIN journal_codes j ON j.tenant_id = e.tenant_id AND j.code = e.journal_code \
         WHERE e.tenant_id = $1 AND e.status = 'POSTED' \
           AND e.entry_date >= $2 AND e.entry_date <= $3 \
         GROUP BY l.account_code, \
                  CASE WHEN COALESCE(j.kind, '') = 'OPENING' THEN 1 ELSE 0 END \
         ORDER BY l.account_code",
    )
    .bind(tenant_id)
    .bind(from)
    .bind(as_of)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            Ok(LedgerLine {
                account_code: row.try_get("account_code")?,
                debit: row.try_get("total_debit_xof")?,
                credit: row.try_get("total_credit_xof")?,
                is_opening: row.try_get::<i32, _>("is_opening")? != 0,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()
        .map_err(ApiError::from)
}

/// Résultat calculé de l'exercice : crédit - débit des classes
/// 6, 7 et 8 entre `from` et `to`, à-nouveaux exclus (comme le
/// compte de résultat, dont XI doit égaler CJ à la clôture).
/// Renvoie aussi les comptes de résultat portés par les
/// à-nouveaux de la période (exclus, contrôlés).
pub(crate) async fn load_result(
    pool: &AnyPool,
    tenant_id: &str,
    from: &str,
    to: &str,
) -> Result<(i64, Vec<(String, i64)>), ApiError> {
    let rows = sqlx::query(
        "SELECT l.account_code AS account_code, \
                CASE WHEN COALESCE(j.kind, '') = 'OPENING' THEN 1 ELSE 0 END AS is_opening, \
                CAST(COALESCE(SUM(l.debit), 0) AS BIGINT) AS total_debit_xof, \
                CAST(COALESCE(SUM(l.credit), 0) AS BIGINT) AS total_credit_xof \
         FROM journal_entries e \
         JOIN journal_lines l ON l.tenant_id = e.tenant_id AND l.entry_id = e.id \
         LEFT JOIN journal_codes j ON j.tenant_id = e.tenant_id AND j.code = e.journal_code \
         WHERE e.tenant_id = $1 AND e.status = 'POSTED' \
           AND e.entry_date >= $2 AND e.entry_date <= $3 \
         GROUP BY l.account_code, \
                  CASE WHEN COALESCE(j.kind, '') = 'OPENING' THEN 1 ELSE 0 END \
         ORDER BY l.account_code",
    )
    .bind(tenant_id)
    .bind(from)
    .bind(to)
    .fetch_all(pool)
    .await?;
    let mut result = 0i64;
    let mut opening: BTreeMap<String, i64> = BTreeMap::new();
    for row in &rows {
        let code: String = row.try_get("account_code")?;
        if !matches!(code.chars().next(), Some('6' | '7' | '8')) {
            continue;
        }
        let debit: i64 = row.try_get("total_debit_xof")?;
        let credit: i64 = row.try_get("total_credit_xof")?;
        let amount = credit.checked_sub(debit).ok_or_else(ApiError::internal)?;
        if row.try_get::<i32, _>("is_opening")? != 0 {
            let total = opening.get(&code).copied().unwrap_or(0);
            opening.insert(
                code,
                total.checked_add(amount).ok_or_else(ApiError::internal)?,
            );
        } else {
            result = result.checked_add(amount).ok_or_else(ApiError::internal)?;
        }
    }
    Ok((result, opening.into_iter().collect()))
}

pub(crate) fn balances_map(ledger: &[LedgerLine]) -> Result<BTreeMap<String, i64>, ApiError> {
    let mut balances: BTreeMap<String, i64> = BTreeMap::new();
    for line in ledger {
        let amount = line
            .debit
            .checked_sub(line.credit)
            .ok_or_else(ApiError::internal)?;
        let total = balances.get(&line.account_code).copied().unwrap_or(0);
        balances.insert(
            line.account_code.clone(),
            total.checked_add(amount).ok_or_else(ApiError::internal)?,
        );
    }
    Ok(balances)
}

pub(crate) fn fiscal_year_value(year: &FiscalYearInfo) -> Value {
    json!({
        "id": year.id,
        "label": year.label,
        "start_date": year.start_date,
        "end_date": year.end_date,
        "status": year.status,
        "opening_present": year.opening_entry_id.is_some(),
        "opening_entry": Value::Null,
        "closed_at": year.closed_at,
        "closed_by": year.closed_by,
        "closed_note": year.closed_note,
        "reopened_at": year.reopened_at,
        "reopened_by": year.reopened_by,
        "reopen_note": year.reopen_note,
        "created_at": year.created_at,
    })
}

pub(crate) fn named_bad_request(code: &'static str, message: &'static str) -> ApiError {
    bad_request(message).with_detail(json!({ "code": code }))
}

// ---------------------------------------------------------------------------
// Routes bilan
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub(crate) struct BalanceSheetQuery {
    fiscal_year_id: Option<String>,
    as_of: Option<String>,
}

struct ReportData {
    json: Value,
    csv: String,
    as_of: String,
}

fn csv_escape(value: &str) -> String {
    if value.contains([';', '"', '\n', '\r']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_owned()
    }
}

async fn compute_at(
    state: &AppState,
    tenant_id: &str,
    model: &StatementModel,
    catalog: &[CatalogAccount],
    year: &FiscalYearInfo,
    as_of: &str,
) -> Result<(ComputedBalanceSheet, i64, Vec<(String, i64)>), ApiError> {
    let ledger = load_balances(&state.pool, tenant_id, &year.start_date, as_of).await?;
    let balances = balances_map(&ledger)?;
    let (result, opening_result) =
        load_result(&state.pool, tenant_id, &year.start_date, as_of).await?;
    let computed = compute_balance_sheet(model, catalog, &balances, result)
        .map_err(ComputeError::into_api_error)?;
    Ok((computed, result, opening_result))
}

async fn compute_report(
    state: &AppState,
    tenant_id: &str,
    query: &BalanceSheetQuery,
) -> Result<ReportData, ApiError> {
    let fiscal_year_id = query
        .fiscal_year_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let as_of_param = query
        .as_of
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if fiscal_year_id.is_some() && as_of_param.is_some() {
        return Err(named_bad_request(
            "balance_sheet_period_conflict",
            "fiscal_year_id et as_of sont mutuellement exclusifs : choisir un seul mode",
        ));
    }
    if fiscal_year_id.is_none() && as_of_param.is_none() {
        return Err(named_bad_request(
            "balance_sheet_period_required",
            "fournir fiscal_year_id, ou as_of pour une date d'arrêté",
        ));
    }
    let _country = report_tenant_country(state, tenant_id).await?;
    let accounting_regime: Option<String> =
        sqlx::query_scalar("SELECT accounting_regime FROM tenants WHERE id = $1")
            .bind(tenant_id)
            .fetch_optional(&state.pool)
            .await?;
    let years = load_fiscal_years(&state.pool, tenant_id).await?;
    let (year, as_of) = if let Some(fiscal_year_id) = fiscal_year_id {
        let Some(year) = years.iter().find(|year| year.id == fiscal_year_id) else {
            return Err(
                ApiError::new(StatusCode::NOT_FOUND, "fiscal year not found")
                    .with_detail(json!({ "code": "fiscal_year_not_found" })),
            );
        };
        (year.clone(), year.end_date.clone())
    } else {
        let as_of = as_of_param.unwrap_or_default();
        if !valid_report_date(as_of) {
            return Err(named_bad_request(
                "invalid_as_of",
                "as_of invalide : date YYYY-MM-DD réelle attendue",
            ));
        }
        let Some(year) = years
            .iter()
            .find(|year| year.start_date.as_str() <= as_of && as_of <= year.end_date.as_str())
        else {
            return Err(named_bad_request(
                "as_of_outside_fiscal_year",
                "date d'arrêté hors de tout exercice déclaré : un résultat s'attribue à un exercice",
            ));
        };
        (year.clone(), as_of.to_owned())
    };
    let previous = crate::income_statement::previous_fiscal_year(&years, &year.start_date).cloned();

    let model = balance_sheet_model()?;
    let catalog = load_catalog(&state.pool).await?;
    let (computed, result, opening_result) =
        compute_at(state, tenant_id, &model, &catalog, &year, &as_of).await?;
    let comparative = match &previous {
        Some(previous) => Some(
            compute_at(
                state,
                tenant_id,
                &model,
                &catalog,
                previous,
                &previous.end_date.clone(),
            )
            .await?,
        ),
        None => None,
    };

    let mut controls: Vec<StatementControl> = Vec::new();
    if computed.gap_xof != 0 {
        controls.push(StatementControl {
            code: "BALANCE_SHEET_GAP",
            severity: "error",
            count: 1,
            amount_xof: Some(computed.gap_xof),
            accounts: Vec::new(),
            refs: vec!["BZ".to_owned(), "DZ".to_owned()],
            target_screen: Some("/etats/bilan"),
            message: format!(
                "Le bilan ne balance pas : écart actif - passif de {} XOF, \
                 nommé et jamais absorbé. Causes possibles : résultat d'un \
                 exercice antérieur non reporté, écritures hors exercice \
                 déclaré, à-nouveaux incomplets.",
                computed.gap_xof
            ),
        });
    }
    for (side, unmapped, amount) in [
        (
            "actif",
            &computed.unmapped_actif,
            computed.unmapped_actif_xof,
        ),
        (
            "passif",
            &computed.unmapped_passif,
            computed.unmapped_passif_xof,
        ),
    ] {
        if unmapped.is_empty() {
            continue;
        }
        let accounts: Vec<String> = unmapped.iter().map(|(code, _)| code.clone()).collect();
        controls.push(StatementControl {
            code: if side == "actif" {
                "UNMAPPED_ACCOUNTS_ACTIF"
            } else {
                "UNMAPPED_ACCOUNTS_PASSIF"
            },
            severity: "warning",
            count: accounts.len(),
            amount_xof: Some(amount),
            message: format!(
                "Comptes non affectés côté {side} (solde du sens opposé à leur \
                 ligne officielle ou hors modèle) : {}. Inclus dans le total \
                 général {side}, jamais fusionnés en silence.",
                accounts.join(", ")
            ),
            accounts,
            refs: Vec::new(),
            target_screen: Some("/etats/bilan"),
        });
    }
    if !computed.lines_without_postable.is_empty() {
        controls.push(StatementControl {
            code: "LINES_WITHOUT_POSTABLE_ACCOUNT",
            severity: "info",
            count: computed.lines_without_postable.len(),
            amount_xof: None,
            accounts: Vec::new(),
            message: format!(
                "Postes qu'aucun compte postable du plan ne couvre aujourd'hui : {}. \
                 Une ligne à zéro peut donc signifier « compte absent du plan », \
                 pas « aucun mouvement ».",
                computed.lines_without_postable.join(", ")
            ),
            refs: computed.lines_without_postable.clone(),
            target_screen: None,
        });
    }
    if !opening_result.is_empty() {
        let accounts: Vec<String> = opening_result
            .iter()
            .map(|(code, _)| code.clone())
            .collect();
        controls.push(StatementControl {
            code: "OPENING_RESULT_ACCOUNTS",
            severity: "warning",
            count: accounts.len(),
            amount_xof: None,
            message: format!(
                "Les à-nouveaux portent des comptes de résultat : {}. Exclus du \
                 résultat calculé CJ ; un à-nouveau ne devrait reprendre que \
                 des comptes de bilan.",
                accounts.join(", ")
            ),
            accounts,
            refs: Vec::new(),
            target_screen: Some("/exercice"),
        });
    }
    if let Some(previous) = &previous {
        if previous.status != "CLOSED" {
            controls.push(StatementControl {
                code: "COMPARATIVE_NOT_CLOSED",
                severity: "warning",
                count: 1,
                amount_xof: None,
                accounts: Vec::new(),
                refs: Vec::new(),
                target_screen: Some("/exercice"),
                message: format!(
                    "L'exercice précédent « {} » n'est pas clos : les chiffres du \
                     comparatif N-1 peuvent encore bouger.",
                    previous.label
                ),
            });
        }
    }
    if accounting_regime.as_deref() == Some("SMT") {
        controls.push(StatementControl {
            code: "SMT_REGIME",
            severity: "warning",
            count: 1,
            amount_xof: None,
            accounts: Vec::new(),
            refs: Vec::new(),
            target_screen: Some("/settings"),
            message: "Dossier en régime SMT : le modèle affiché est celui du système \
                      normal SYSCOHADA. État calculé quand même, à relire avec le cabinet."
                .to_owned(),
        });
    }
    controls.push(StatementControl {
        code: "MODEL_NOT_VERIFIED",
        severity: "info",
        count: 1,
        amount_xof: None,
        accounts: Vec::new(),
        refs: Vec::new(),
        target_screen: None,
        message: "Correspondance postes/comptes non vérifiée par un expert-comptable \
                  (passif : correspondance usuelle, colonne des comptes coupée dans \
                  la transcription publique consultée). Ligne CJ1 ajoutée au tableau \
                  officiel, écart documenté dans le modèle."
            .to_owned(),
    });

    let (profit_account, loss_account) = result_accounts(&model).unwrap_or_default();
    let side_lines = |side: &str| -> Vec<Value> {
        model
            .lines
            .iter()
            .enumerate()
            .filter(|(_, line)| line.side.as_deref() == Some(side))
            .map(|(index, line)| {
                let computed_line = &computed.lines[index];
                let net_n1 = comparative
                    .as_ref()
                    .map(|(comparative, _, _)| comparative.lines[index].net_xof);
                json!({
                    "ref": line.reference,
                    "label": line.label,
                    "kind": line.kind.as_str(),
                    "gross_xof": if side == "ACTIF" {
                        json!(computed_line.gross_xof.to_string())
                    } else {
                        Value::Null
                    },
                    "depreciation_xof": if side == "ACTIF" {
                        json!(computed_line.depreciation_xof.to_string())
                    } else {
                        Value::Null
                    },
                    "net_xof": computed_line.net_xof.to_string(),
                    "net_n1_xof": net_n1.map(|amount| amount.to_string()),
                    "accounts": computed_line.accounts,
                    "note": line.accounts.as_ref().and_then(|accounts| accounts.deviation.clone()),
                })
            })
            .collect()
    };
    let unmapped_json = |unmapped: &[(String, i64)], amount: i64| {
        json!({
            "amount_xof": amount.to_string(),
            "accounts": unmapped.iter().map(|(code, amount)| json!({
                "account_code": code,
                "amount_xof": amount.to_string(),
            })).collect::<Vec<_>>(),
        })
    };

    let mut csv = String::from("ref;libelle;brut_xof;amortissements_xof;net_xof;net_n1_xof\n");
    for side in ["ACTIF", "PASSIF"] {
        csv.push_str(&format!("{side};;;;;\n"));
        for (index, line) in model.lines.iter().enumerate() {
            if line.side.as_deref() != Some(side) {
                continue;
            }
            let computed_line = &computed.lines[index];
            let net_n1 = comparative
                .as_ref()
                .map(|(comparative, _, _)| comparative.lines[index].net_xof.to_string())
                .unwrap_or_default();
            let (gross, depreciation) = if side == "ACTIF" {
                (
                    computed_line.gross_xof.to_string(),
                    computed_line.depreciation_xof.to_string(),
                )
            } else {
                (String::new(), String::new())
            };
            csv.push_str(&format!(
                "{};{};{};{};{};{}\n",
                csv_escape(&line.reference),
                csv_escape(&line.label),
                gross,
                depreciation,
                computed_line.net_xof,
                net_n1
            ));
        }
        let (unmapped, amount, comparative_amount) = if side == "ACTIF" {
            (
                &computed.unmapped_actif,
                computed.unmapped_actif_xof,
                comparative
                    .as_ref()
                    .map(|(comparative, _, _)| comparative.unmapped_actif_xof),
            )
        } else {
            (
                &computed.unmapped_passif,
                computed.unmapped_passif_xof,
                comparative
                    .as_ref()
                    .map(|(comparative, _, _)| comparative.unmapped_passif_xof),
            )
        };
        if !unmapped.is_empty() {
            csv.push_str(&format!(
                "UNMAPPED_{side};Comptes non affectés (inclus dans le total général);{};;{};{}\n",
                if side == "ACTIF" {
                    amount.to_string()
                } else {
                    String::new()
                },
                amount,
                comparative_amount
                    .map(|amount| amount.to_string())
                    .unwrap_or_default()
            ));
        }
    }

    Ok(ReportData {
        json: json!({
            "tenant_id": tenant_id,
            "as_of": as_of,
            "fiscal_year": fiscal_year_value(&year),
            "comparative": match &previous {
                Some(previous) => json!({
                    "as_of": previous.end_date,
                    "fiscal_year": fiscal_year_value(previous),
                }),
                None => Value::Null,
            },
            "actif": { "lines": side_lines("ACTIF") },
            "passif": { "lines": side_lines("PASSIF") },
            "result": {
                "net_xof": result.to_string(),
                "profit_account": profit_account,
                "loss_account": loss_account,
            },
            "unmapped": {
                "actif": unmapped_json(&computed.unmapped_actif, computed.unmapped_actif_xof),
                "passif": unmapped_json(&computed.unmapped_passif, computed.unmapped_passif_xof),
            },
            "totals": {
                "actif_xof": computed.total_actif_xof.to_string(),
                "passif_xof": computed.total_passif_xof.to_string(),
                "gap_xof": computed.gap_xof.to_string(),
                "balanced": computed.gap_xof == 0,
            },
            "controls": controls.iter().map(StatementControl::to_json).collect::<Vec<_>>(),
            "disclaimer": "Bilan calculé à partir des écritures comptabilisées — \
                           structure à valider par l'expert-comptable \
                           (correspondance postes/comptes non vérifiée, \
                           ligne CJ1 ajoutée au tableau officiel).",
            "model": {
                "framework": model.framework,
                "source": model.source,
                "verified": model.verified,
                "validation": model.validation,
            },
        }),
        csv,
        as_of,
    })
}

/// `GET /tenants/{id}/reports/balance-sheet` (scope read).
pub(crate) async fn balance_sheet(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(tenant_id): Path<String>,
    Query(query): Query<BalanceSheetQuery>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    require_tenant_path(&principal, &tenant_id)?;
    Ok(Json(compute_report(&state, &tenant_id, &query).await?.json))
}

/// `GET /tenants/{id}/reports/balance-sheet.csv` (scope read).
pub(crate) async fn balance_sheet_csv(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(tenant_id): Path<String>,
    Query(query): Query<BalanceSheetQuery>,
) -> Result<Response, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let report = compute_report(&state, &tenant_id, &query).await?;
    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8".to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"bilan-{}.csv\"", report.as_of),
            ),
        ],
        report.csv,
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog() -> Vec<CatalogAccount> {
        let raw: Value =
            serde_json::from_str(include_str!("../../../specs/syscohada_accounts.json"))
                .expect("catalogue JSON");
        raw["accounts"]
            .as_array()
            .expect("accounts")
            .iter()
            .map(|account| CatalogAccount {
                code: account["code"].as_str().expect("code").to_owned(),
                label: account["label"].as_str().expect("label").to_owned(),
                is_postable: account["is_postable"].as_bool().expect("is_postable"),
            })
            .collect()
    }

    fn model() -> StatementModel {
        parse_statement_model(BALANCE_SHEET_YAML).expect("modèle embarqué valide")
    }

    fn balances(pairs: &[(&str, i64)]) -> BTreeMap<String, i64> {
        pairs
            .iter()
            .map(|(code, amount)| (code.to_string(), *amount))
            .collect()
    }

    fn net(computed: &ComputedBalanceSheet, model: &StatementModel, reference: &str) -> i64 {
        let index = model
            .lines
            .iter()
            .position(|line| line.reference == reference)
            .expect("ref du modèle");
        computed.lines[index].net_xof
    }

    #[test]
    fn embedded_model_shape_and_empty_balance() {
        let model = model();
        assert_eq!(model.lines.len(), 58);
        assert!(!model.verified);
        assert_eq!(
            result_accounts(&model),
            Some(("131".to_owned(), "139".to_owned()))
        );
        let computed =
            compute_balance_sheet(&model, &catalog(), &BTreeMap::new(), 0).expect("calcul");
        assert_eq!(computed.total_actif_xof, 0);
        assert_eq!(computed.total_passif_xof, 0);
        assert_eq!(computed.gap_xof, 0);
        for reference in ["BU", "CM", "DN", "DQ", "DV"] {
            assert!(
                computed
                    .lines_without_postable
                    .contains(&reference.to_owned()),
                "{reference} sans compte postable signalé"
            );
        }
    }

    #[test]
    fn sign_routing_three_named_cases() {
        let model = model();
        // Client créditeur, banque créditrice, fournisseur débiteur.
        let computed = compute_balance_sheet(
            &model,
            &catalog(),
            &balances(&[("411", -30_000), ("521", -50_000), ("401", 20_000)]),
            0,
        )
        .expect("calcul");
        assert_eq!(net(&computed, &model, "BI"), 0, "client créditeur hors BI");
        assert_eq!(net(&computed, &model, "BS"), 0, "banque créditrice hors BS");
        assert_eq!(
            net(&computed, &model, "DR"),
            50_000,
            "banque créditrice en DR"
        );
        assert_eq!(
            net(&computed, &model, "DJ"),
            0,
            "fournisseur débiteur hors DJ"
        );
        assert_eq!(computed.unmapped_passif, [("411".to_owned(), 30_000)]);
        assert_eq!(computed.unmapped_actif, [("401".to_owned(), 20_000)]);
        // Totaux incluent les seaux : équilibre conservé.
        assert_eq!(computed.total_actif_xof, 20_000);
        assert_eq!(computed.total_passif_xof, 80_000);
        assert_eq!(computed.gap_xof, -60_000);
    }

    #[test]
    fn gross_depreciation_net_and_totals() {
        let model = model();
        let computed = compute_balance_sheet(
            &model,
            &catalog(),
            &balances(&[("244", 1_000_000), ("284", -250_000), ("401", -750_000)]),
            0,
        )
        .expect("calcul");
        let index = model
            .lines
            .iter()
            .position(|line| line.reference == "AM")
            .expect("AM");
        assert_eq!(computed.lines[index].gross_xof, 1_000_000);
        assert_eq!(computed.lines[index].depreciation_xof, 250_000);
        assert_eq!(computed.lines[index].net_xof, 750_000);
        assert_eq!(net(&computed, &model, "AZ"), 750_000);
        assert_eq!(net(&computed, &model, "BZ"), 750_000);
        assert_eq!(computed.gap_xof, 0);
    }

    #[test]
    fn exclusions_and_shared_depreciation_prorata() {
        let model = model();
        let computed = compute_balance_sheet(
            &model,
            &catalog(),
            &balances(&[
                ("419", -10_000), // DI, pas BI
                ("409", 5_000),   // BH, pas DJ
                ("245", 300_000), // AN, pas AM
                ("244", 100_000), // AM
                ("284", -40_000), // partagé AM/AN au prorata 1:3
                ("4998", -7_000), // DH, pas DN
            ]),
            0,
        )
        .expect("calcul");
        assert_eq!(net(&computed, &model, "DI"), 10_000);
        assert_eq!(net(&computed, &model, "BH"), 5_000);
        assert_eq!(net(&computed, &model, "DH"), 7_000);
        assert_eq!(net(&computed, &model, "DN"), 0);
        assert_eq!(net(&computed, &model, "AM"), 90_000);
        assert_eq!(net(&computed, &model, "AN"), 270_000);
    }

    #[test]
    fn cj_cj1_ch_cb_signs() {
        let model = model();
        // Résultat N calculé 40 000, résultat N-1 sur 131 : 25 000,
        // report à nouveau débiteur 129 : 5 000, capital non appelé
        // 109 débiteur : 10 000, capital 101 créditeur : 100 000,
        // banque débitrice pour équilibrer.
        let computed = compute_balance_sheet(
            &model,
            &catalog(),
            &balances(&[
                ("101", -100_000),
                ("109", 10_000),
                ("129", 5_000),
                ("131", -25_000),
                ("521", 150_000),
            ]),
            40_000,
        )
        .expect("calcul");
        assert_eq!(net(&computed, &model, "CA"), 100_000);
        assert_eq!(net(&computed, &model, "CB"), -10_000);
        assert_eq!(net(&computed, &model, "CH"), -5_000);
        assert_eq!(net(&computed, &model, "CJ"), 40_000);
        assert_eq!(net(&computed, &model, "CJ1"), 25_000);
        assert_eq!(net(&computed, &model, "CP"), 150_000);
        assert_eq!(computed.gap_xof, 0);
        // Perte antérieure sur 139 débiteur : CJ1 négatif.
        let computed = compute_balance_sheet(
            &model,
            &catalog(),
            &balances(&[("139", 12_000), ("401", -12_000)]),
            0,
        )
        .expect("calcul");
        assert_eq!(net(&computed, &model, "CJ1"), -12_000);
        assert_eq!(computed.gap_xof, 0);
    }

    #[test]
    fn i64_limits_refused_cleanly() {
        let model = model();
        assert_eq!(
            compute_balance_sheet(
                &model,
                &catalog(),
                &balances(&[("521", i64::MAX), ("571", 1)]),
                0
            ),
            Err(ComputeError::Overflow)
        );
    }

    #[test]
    fn changing_yaml_prefix_changes_balance_without_code_change() {
        let yaml = BALANCE_SHEET_YAML.replace(
            "prefixes: [\"52\", \"53\", \"54\", \"55\", \"57\", \"581\", \"582\"]",
            "prefixes: [\"52\", \"53\", \"54\", \"55\", \"581\", \"582\"]",
        );
        assert_ne!(yaml, BALANCE_SHEET_YAML);
        let model = parse_statement_model(&yaml).expect("modèle modifié valide");
        let computed = compute_balance_sheet(&model, &catalog(), &balances(&[("571", 9_000)]), 0)
            .expect("calcul");
        assert_eq!(net(&computed, &model, "BS"), 0);
        assert_eq!(computed.unmapped_actif, [("571".to_owned(), 9_000)]);
    }

    #[test]
    fn no_account_code_in_production_code() {
        let source = include_str!("balance_sheet.rs");
        let production = source.split("#[cfg(test)]").next().expect("production");
        let mut in_string = false;
        let mut escaped = false;
        let mut run = 0usize;
        for character in production.chars() {
            if in_string && !escaped && character == '"' {
                in_string = false;
                run = 0;
                continue;
            }
            if !in_string && character == '"' {
                in_string = true;
                run = 0;
                continue;
            }
            escaped = in_string && character == '\\' && !escaped;
            if in_string && character.is_ascii_digit() {
                run += 1;
                assert!(run < 3, "code de compte suspect dans une chaîne");
            } else if in_string {
                run = 0;
            }
        }
    }
}
