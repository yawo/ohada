//! Compte de résultat SYSCOHADA : soldes intermédiaires,
//! comparatif N-1 et couverture du plan.
//!
//! Décisions :
//! - Calculé, jamais figé : chaque appel relit les écritures
//!   POSTED, aucune table ni instantané. Un mois clos ou un
//!   exercice clos rendent les mêmes chiffres avant et après
//!   clôture, par construction.
//! - Le modèle est une donnée (`specs/syscohada_income_statement.yaml`,
//!   chargé via `statements.rs`) : aucun code de compte dans ce
//!   module, un test de garde le vérifie sur le code de production.
//! - Une seule convention de signe : montant d'une ligne = somme
//!   des (crédit - débit) de ses comptes, solde = somme algébrique
//!   de ses lignes. Les achats sortent négatifs, les ventes
//!   positives, un déstockage négatif. L'écran affiche la valeur
//!   absolue avec le signe imprimé du modèle (`printed_sign`),
//!   jamais un signe recalculé. Arithmétique i64 contrôlée à
//!   chaque addition, aucun flottant.
//! - Les à-nouveaux (journal de genre OPENING) sont exclus des
//!   mouvements ; un contrôle nommé liste les comptes de résultat
//!   qu'ils porteraient.
//! - Couverture : tout compte de classe 6, 7 ou 8 mouvementé hors
//!   modèle tombe dans le seau « comptes non affectés », qui entre
//!   dans le solde désigné par le modèle (`unassigned_into`) pour
//!   que le résultat net égale toujours le résultat lu dans la
//!   balance. Un contrôle liste aussi les lignes qu'aucun compte
//!   postable du plan ne couvre.
//! - Comparatif : exercice précédent en mode exercice (colonne
//!   vide, pas de zéro trompeur, s'il n'existe pas), mêmes dates
//!   un an plus tôt en période libre (29 février ramené au 28).
//! - Régime SMT : avertissement nommé, état calculé quand même.
//! - Rien n'est validé par un expert : le modèle porte
//!   `verified: false`, l'écran affiche la mention.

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

/// Modèle embarqué, chargé et validé une fois. Invalide = erreur
/// interne nommée (`statement_model_invalid`), jamais de panique.
const INCOME_STATEMENT_YAML: &str = include_str!("../../../specs/syscohada_income_statement.yaml");

fn income_statement_model() -> Result<StatementModel, ApiError> {
    static MODEL: OnceLock<Result<StatementModel, String>> = OnceLock::new();
    match MODEL.get_or_init(|| {
        parse_statement_model(INCOME_STATEMENT_YAML).map_err(|error| error.to_string())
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

// ---------------------------------------------------------------------------
// Calcul pur : modèle + plan + lignes de grand livre -> postes
// ---------------------------------------------------------------------------

/// Compte du plan (table `accounts`, globale au dépôt).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CatalogAccount {
    pub code: String,
    pub label: String,
    pub is_postable: bool,
}

/// Ligne de grand livre agrégée par compte (débit/crédit de la
/// période, écritures POSTED). `is_opening` marque les lignes
/// d'à-nouveaux, exclues des mouvements mais contrôlées.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LedgerLine {
    pub account_code: String,
    pub debit: i64,
    pub credit: i64,
    pub is_opening: bool,
}

/// Erreur de calcul nommée : dépassement i64 ou collision de
/// modèle (un compte rattaché à deux lignes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ComputeError {
    Overflow,
    Collision {
        account_code: String,
        refs: Vec<String>,
    },
}

impl ComputeError {
    fn into_api_error(self) -> ApiError {
        match self {
            Self::Overflow => ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "income statement amount overflow",
            )
            .with_detail(json!({ "code": "income_statement_overflow" })),
            Self::Collision { account_code, refs } => ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "statement model collision",
            )
            .with_detail(json!({
                "code": "statement_model_collision",
                "account_code": account_code,
                "refs": refs,
            })),
        }
    }
}

/// Résultat du calcul pur, aligné sur les lignes du modèle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ComputedStatement {
    /// Montant algébrique par poste, dans l'ordre du modèle.
    pub amounts: Vec<i64>,
    /// Comptes du plan résolus par poste (vide pour un solde).
    pub resolved_accounts: Vec<Vec<String>>,
    /// Postes qu'aucun compte postable du plan ne couvre.
    pub lines_without_postable: Vec<String>,
    /// Seau « comptes non affectés » : montant et comptes triés.
    pub unassigned_amount: i64,
    pub unassigned_accounts: Vec<(String, i64)>,
    /// Comptes de résultat portés par les à-nouveaux de la période.
    pub opening_amount: i64,
    pub opening_accounts: Vec<(String, i64)>,
}

fn is_result_account(account_code: &str) -> bool {
    matches!(account_code.chars().next(), Some('6' | '7' | '8'))
}

fn checked_add(total: i64, amount: i64) -> Result<i64, ComputeError> {
    total.checked_add(amount).ok_or(ComputeError::Overflow)
}

/// Calcule les postes du modèle à partir de lignes de grand livre.
/// Fonction pure testable : résolution des comptes (union moins
/// exclusions, un compte du plan dans une seule ligne au plus),
/// agrégation crédit - débit, à-nouveaux exclus, seau non affecté
/// rattaché au solde désigné par le modèle, soldes algébriques.
pub(crate) fn compute_statement(
    model: &StatementModel,
    catalog: &[CatalogAccount],
    ledger: &[LedgerLine],
) -> Result<ComputedStatement, ComputeError> {
    // Résolution contre le plan : collision = erreur de modèle.
    let mut resolved_accounts: Vec<Vec<String>> = vec![Vec::new(); model.lines.len()];
    let mut lines_without_postable: Vec<String> = Vec::new();
    for (index, line) in model.lines.iter().enumerate() {
        if line.kind != StatementLineKind::Line {
            continue;
        }
        let Some(accounts) = &line.accounts else {
            continue;
        };
        let mut has_postable = false;
        for account in catalog {
            if accounts.covers(&account.code) {
                resolved_accounts[index].push(account.code.clone());
                has_postable = has_postable || account.is_postable;
            }
        }
        if !has_postable {
            lines_without_postable.push(line.reference.clone());
        }
    }
    for account in catalog {
        let refs: Vec<String> = model
            .lines
            .iter()
            .filter(|line| {
                line.accounts
                    .as_ref()
                    .is_some_and(|accounts| accounts.covers(&account.code))
            })
            .map(|line| line.reference.clone())
            .collect();
        if refs.len() > 1 {
            return Err(ComputeError::Collision {
                account_code: account.code.clone(),
                refs,
            });
        }
    }

    // Agrégation par compte, à-nouveaux séparés des mouvements.
    let mut movements: BTreeMap<String, i64> = BTreeMap::new();
    let mut opening: BTreeMap<String, i64> = BTreeMap::new();
    for line in ledger {
        let amount = line
            .credit
            .checked_sub(line.debit)
            .ok_or(ComputeError::Overflow)?;
        let bucket = if line.is_opening {
            &mut opening
        } else {
            &mut movements
        };
        let total = bucket.get(&line.account_code).copied().unwrap_or(0);
        bucket.insert(line.account_code.clone(), checked_add(total, amount)?);
    }

    let mut amounts: Vec<i64> = vec![0; model.lines.len()];
    let mut unassigned: BTreeMap<String, i64> = BTreeMap::new();
    for (account_code, amount) in &movements {
        let covering: Vec<usize> = model
            .lines
            .iter()
            .enumerate()
            .filter(|(_, line)| {
                line.accounts
                    .as_ref()
                    .is_some_and(|accounts| accounts.covers(account_code))
            })
            .map(|(index, _)| index)
            .collect();
        match covering.as_slice() {
            [index] => {
                amounts[*index] = checked_add(amounts[*index], *amount)?;
            }
            [] => {
                if is_result_account(account_code) {
                    unassigned.insert(account_code.clone(), *amount);
                }
            }
            _ => {
                return Err(ComputeError::Collision {
                    account_code: account_code.clone(),
                    refs: covering
                        .iter()
                        .map(|index| model.lines[*index].reference.clone())
                        .collect(),
                });
            }
        }
    }
    let mut unassigned_amount = 0i64;
    for amount in unassigned.values() {
        unassigned_amount = checked_add(unassigned_amount, *amount)?;
    }

    // Soldes dans l'ordre du modèle : les formules ne référencent
    // que des refs antérieures (validé au chargement).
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
        if let Some(formula) = &line.formula {
            for term in formula {
                let (sign, target) = match term.strip_prefix('-') {
                    Some(target) => (-1i64, target),
                    None => (1i64, term.strip_prefix('+').unwrap_or(term.as_str())),
                };
                let Some(target_index) = index_of(target) else {
                    continue;
                };
                let amount = amounts[target_index]
                    .checked_mul(sign)
                    .ok_or(ComputeError::Overflow)?;
                total = checked_add(total, amount)?;
            }
        }
        if model.unassigned_into.as_deref() == Some(line.reference.as_str()) {
            total = checked_add(total, unassigned_amount)?;
        }
        amounts[index] = total;
    }

    let opening_accounts: Vec<(String, i64)> = opening
        .into_iter()
        .filter(|(account_code, _)| is_result_account(account_code))
        .collect();
    let mut opening_amount = 0i64;
    for (_, amount) in &opening_accounts {
        opening_amount = checked_add(opening_amount, *amount)?;
    }

    Ok(ComputedStatement {
        amounts,
        resolved_accounts,
        lines_without_postable,
        unassigned_amount,
        unassigned_accounts: unassigned.into_iter().collect(),
        opening_amount,
        opening_accounts,
    })
}

// ---------------------------------------------------------------------------
// Périodes, comparatif, durées (fonctions pures)
// ---------------------------------------------------------------------------

/// Même date un an plus tôt, 29 février ramené au 28.
pub(crate) fn previous_year_date(date: &str) -> String {
    let Some((year, rest)) = date.split_once('-') else {
        return date.to_owned();
    };
    let Ok(year) = year.parse::<i64>() else {
        return date.to_owned();
    };
    let rest = if rest == "02-29" { "02-28" } else { rest };
    format!("{:04}-{rest}", year - 1)
}

/// Durée d'une période inclusive en mois entiers : un exercice
/// 1er janvier - 31 décembre vaut douze mois, bissextile ou non.
pub(crate) fn months_inclusive(start: &str, end: &str) -> i64 {
    let parse = |date: &str| -> Option<(i64, i64, i64)> {
        let mut parts = date.split('-');
        let year = parts.next()?.parse().ok()?;
        let month = parts.next()?.parse().ok()?;
        let day = parts.next()?.parse().ok()?;
        Some((year, month, day))
    };
    let (Some((start_year, start_month, start_day)), Some((end_year, end_month, end_day))) =
        (parse(start), parse(end))
    else {
        return 0;
    };
    let mut months = (end_year - start_year) * 12 + (end_month - start_month) + 1;
    let leap = (end_year % 4 == 0 && end_year % 100 != 0) || end_year % 400 == 0;
    let last_day = match end_month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        _ => 28,
    };
    if end_day < start_day && end_day != last_day {
        months -= 1;
    }
    months.max(0)
}

/// Exercice déclaré, lu pour l'état (même forme JSON que la liste
/// des exercices).
#[derive(Clone, Debug)]
pub(crate) struct FiscalYearInfo {
    pub id: String,
    pub label: String,
    pub start_date: String,
    pub end_date: String,
    pub status: String,
    pub opening_entry_id: Option<String>,
    pub closed_at: Option<String>,
    pub closed_by: Option<String>,
    pub closed_note: Option<String>,
    pub reopened_at: Option<String>,
    pub reopened_by: Option<String>,
    pub reopen_note: Option<String>,
    pub created_at: String,
}

/// Exercice précédent : fin strictement avant le début affiché, le
/// plus récent. Aucun = pas de comparatif, pas de zéro trompeur.
pub(crate) fn previous_fiscal_year<'a>(
    years: &'a [FiscalYearInfo],
    start_date: &str,
) -> Option<&'a FiscalYearInfo> {
    years
        .iter()
        .filter(|year| year.end_date.as_str() < start_date)
        .max_by(|a, b| {
            a.end_date
                .cmp(&b.end_date)
                .then_with(|| a.start_date.cmp(&b.start_date))
        })
}

// ---------------------------------------------------------------------------
// Contrôles structurés
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub(crate) struct StatementControl {
    pub code: &'static str,
    pub severity: &'static str,
    pub count: usize,
    pub amount_xof: Option<i64>,
    pub accounts: Vec<String>,
    pub refs: Vec<String>,
    pub target_screen: Option<&'static str>,
    pub message: String,
}

impl StatementControl {
    pub(crate) fn to_json(&self) -> Value {
        json!({
            "code": self.code,
            "severity": self.severity,
            "count": self.count,
            "amount_xof": self.amount_xof.map(|amount| amount.to_string()),
            "accounts": self.accounts,
            "refs": self.refs,
            "target_screen": self.target_screen,
            "message": self.message,
        })
    }
}

fn unassigned_control(computed: &ComputedStatement, comparative: bool) -> Option<StatementControl> {
    if computed.unassigned_accounts.is_empty() {
        return None;
    }
    let accounts: Vec<String> = computed
        .unassigned_accounts
        .iter()
        .map(|(code, _)| code.clone())
        .collect();
    Some(StatementControl {
        code: if comparative {
            "UNASSIGNED_ACCOUNTS_COMPARATIVE"
        } else {
            "UNASSIGNED_ACCOUNTS"
        },
        severity: "warning",
        count: accounts.len(),
        amount_xof: Some(computed.unassigned_amount),
        message: format!(
            "Comptes de résultat non affectés à un poste du modèle{} : {}. \
             Leur montant est inclus dans le résultat net pour rester égal à la balance ; \
             à rattacher au modèle ou à corriger au grand livre.",
            if comparative { " (comparatif N-1)" } else { "" },
            accounts.join(", ")
        ),
        accounts,
        refs: Vec::new(),
        target_screen: Some("/etats"),
    })
}

fn opening_control(computed: &ComputedStatement, comparative: bool) -> Option<StatementControl> {
    if computed.opening_accounts.is_empty() {
        return None;
    }
    let accounts: Vec<String> = computed
        .opening_accounts
        .iter()
        .map(|(code, _)| code.clone())
        .collect();
    Some(StatementControl {
        code: if comparative {
            "OPENING_RESULT_ACCOUNTS_COMPARATIVE"
        } else {
            "OPENING_RESULT_ACCOUNTS"
        },
        severity: "warning",
        count: accounts.len(),
        amount_xof: Some(computed.opening_amount),
        message: format!(
            "Les à-nouveaux{} portent des comptes de résultat : {}. \
             Ils sont exclus des mouvements de l'état ; un à-nouveau ne devrait \
             reprendre que des comptes de bilan, à corriger avec le cabinet.",
            if comparative {
                " du comparatif N-1"
            } else {
                ""
            },
            accounts.join(", ")
        ),
        accounts,
        refs: Vec::new(),
        target_screen: Some("/exercice"),
    })
}

// ---------------------------------------------------------------------------
// Routes
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub(crate) struct IncomeStatementQuery {
    fiscal_year_id: Option<String>,
    from: Option<String>,
    to: Option<String>,
}

struct ReportData {
    json: Value,
    csv: String,
    from: String,
    to: String,
}

fn named_bad_request(code: &'static str, message: &'static str) -> ApiError {
    bad_request(message).with_detail(json!({ "code": code }))
}

async fn load_catalog(pool: &AnyPool) -> Result<Vec<CatalogAccount>, ApiError> {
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

async fn load_ledger(
    pool: &AnyPool,
    tenant_id: &str,
    from: &str,
    to: &str,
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
    .bind(to)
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

async fn load_fiscal_years(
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

/// Objet exercice complet, même forme que `GET .../fiscal-years`.
async fn fiscal_year_json(
    pool: &AnyPool,
    tenant_id: &str,
    year: &FiscalYearInfo,
) -> Result<Value, ApiError> {
    let opening_entry = match &year.opening_entry_id {
        Some(entry_id) => {
            let row = sqlx::query(
                "SELECT e.id, e.status, e.entry_date, e.journal_code, \
                        CAST(COALESCE((SELECT SUM(l.debit) FROM journal_lines l \
                                       WHERE l.tenant_id = e.tenant_id \
                                         AND l.entry_id = e.id), 0) AS BIGINT) AS total_xof \
                 FROM journal_entries e \
                 WHERE e.tenant_id = $1 AND e.id = $2 \
                   AND e.status IN ('DRAFT', 'POSTED') \
                   AND NOT EXISTS (SELECT 1 FROM journal_entries r \
                                   WHERE r.tenant_id = e.tenant_id \
                                     AND r.reverses_entry_id = e.id)",
            )
            .bind(tenant_id)
            .bind(entry_id)
            .fetch_optional(pool)
            .await?;
            match row {
                Some(row) => Some(json!({
                    "id": row.try_get::<String, _>("id")?,
                    "status": row.try_get::<String, _>("status")?,
                    "entry_date": row.try_get::<String, _>("entry_date")?,
                    "journal_code": row.try_get::<String, _>("journal_code")?,
                    "total_xof": row.try_get::<i64, _>("total_xof")?.to_string(),
                })),
                None => None,
            }
        }
        None => None,
    };
    let opening_present = opening_entry
        .as_ref()
        .is_some_and(|entry| entry["status"] == "POSTED");
    Ok(json!({
        "id": year.id,
        "label": year.label,
        "start_date": year.start_date,
        "end_date": year.end_date,
        "status": year.status,
        "opening_present": opening_present,
        "opening_entry": opening_entry,
        "closed_at": year.closed_at,
        "closed_by": year.closed_by,
        "closed_note": year.closed_note,
        "reopened_at": year.reopened_at,
        "reopened_by": year.reopened_by,
        "reopen_note": year.reopen_note,
        "created_at": year.created_at,
    }))
}

fn csv_escape(value: &str) -> String {
    if value.contains([';', '"', '\n', '\r']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_owned()
    }
}

/// Calcul complet partagé par le JSON et le CSV : mêmes lignes,
/// mêmes chiffres, par construction.
async fn compute_report(
    state: &AppState,
    tenant_id: &str,
    query: &IncomeStatementQuery,
) -> Result<ReportData, ApiError> {
    // Deux modes de période, jamais mélangés.
    let fiscal_year_id = query
        .fiscal_year_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if query.fiscal_year_id.is_some() && fiscal_year_id.is_none() {
        return Err(named_bad_request(
            "invalid_period",
            "fiscal_year_id vide : fournir un exercice ou une période from/to",
        ));
    }
    let has_period = query.from.is_some() || query.to.is_some();
    if fiscal_year_id.is_some() && has_period {
        return Err(named_bad_request(
            "income_statement_period_conflict",
            "fiscal_year_id et from/to sont mutuellement exclusifs : choisir un seul mode de période",
        ));
    }
    if fiscal_year_id.is_none() && !has_period {
        return Err(named_bad_request(
            "income_statement_period_required",
            "fournir fiscal_year_id, ou from et to pour une période libre",
        ));
    }

    // Dossier du principal seulement, régime lu pour le contrôle SMT.
    let _country = report_tenant_country(state, tenant_id).await?;
    let accounting_regime: Option<String> =
        sqlx::query_scalar("SELECT accounting_regime FROM tenants WHERE id = $1")
            .bind(tenant_id)
            .fetch_optional(&state.pool)
            .await?;
    let years = load_fiscal_years(&state.pool, tenant_id).await?;

    let mut controls: Vec<StatementControl> = Vec::new();
    let (mode, from, to, fiscal_year, comparative_period, comparative_year, comparative_mode) =
        if let Some(fiscal_year_id) = fiscal_year_id {
            let Some(year) = years.iter().find(|year| year.id == fiscal_year_id) else {
                return Err(
                    ApiError::new(StatusCode::NOT_FOUND, "fiscal year not found")
                        .with_detail(json!({ "code": "fiscal_year_not_found" })),
                );
            };
            let previous = previous_fiscal_year(&years, &year.start_date).cloned();
            if let Some(previous) = &previous {
                let current_months = months_inclusive(&year.start_date, &year.end_date);
                let previous_months = months_inclusive(&previous.start_date, &previous.end_date);
                if current_months != previous_months {
                    controls.push(StatementControl {
                        code: "COMPARATIVE_DURATION_DIFFERS",
                        severity: "warning",
                        count: 1,
                        amount_xof: None,
                        accounts: Vec::new(),
                        refs: Vec::new(),
                        target_screen: Some("/exercice"),
                        message: format!(
                            "Durées différentes : exercice affiché {current_months} mois, \
                             exercice précédent {previous_months} mois. \
                             Le comparatif N-1 n'est pas à durée égale."
                        ),
                    });
                }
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
                            "L'exercice précédent « {} » n'est pas clos : \
                             les chiffres du comparatif N-1 peuvent encore bouger.",
                            previous.label
                        ),
                    });
                }
            }
            (
                "fiscal_year",
                year.start_date.clone(),
                year.end_date.clone(),
                Some(year.clone()),
                previous
                    .as_ref()
                    .map(|previous| (previous.start_date.clone(), previous.end_date.clone())),
                previous,
                "fiscal_year",
            )
        } else {
            let (Some(from), Some(to)) = (query.from.as_deref(), query.to.as_deref()) else {
                return Err(named_bad_request(
                    "invalid_period",
                    "période libre : from et to sont requis ensemble",
                ));
            };
            if !valid_report_date(from) || !valid_report_date(to) || from > to {
                return Err(named_bad_request(
                    "invalid_period",
                    "période invalide : dates YYYY-MM-DD réelles, from avant to",
                ));
            }
            let contained = years
                .iter()
                .any(|year| year.start_date.as_str() <= from && to <= year.end_date.as_str());
            if !contained {
                controls.push(StatementControl {
                    code: "PERIOD_OUTSIDE_FISCAL_YEAR",
                    severity: "info",
                    count: 1,
                    amount_xof: None,
                    accounts: Vec::new(),
                    refs: Vec::new(),
                    target_screen: Some("/exercice"),
                    message: "Période hors de tout exercice déclaré : état intermédiaire \
                              calculé sur les dates demandées, comparatif aux mêmes dates \
                              un an plus tôt."
                        .to_owned(),
                });
            }
            (
                "period",
                from.to_owned(),
                to.to_owned(),
                None,
                Some((previous_year_date(from), previous_year_date(to))),
                None,
                "period",
            )
        };

    let model = income_statement_model()?;
    let catalog = load_catalog(&state.pool).await?;
    let ledger = load_ledger(&state.pool, tenant_id, &from, &to).await?;
    let computed =
        compute_statement(&model, &catalog, &ledger).map_err(ComputeError::into_api_error)?;
    let comparative_computed = match &comparative_period {
        Some((comparative_from, comparative_to)) => {
            let comparative_ledger =
                load_ledger(&state.pool, tenant_id, comparative_from, comparative_to).await?;
            Some(
                compute_statement(&model, &catalog, &comparative_ledger)
                    .map_err(ComputeError::into_api_error)?,
            )
        }
        None => None,
    };

    if let Some(control) = unassigned_control(&computed, false) {
        controls.push(control);
    }
    if let Some(comparative) = &comparative_computed {
        if let Some(control) = unassigned_control(comparative, true) {
            controls.push(control);
        }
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
    if let Some(control) = opening_control(&computed, false) {
        controls.push(control);
    }
    if let Some(comparative) = &comparative_computed {
        if let Some(control) = opening_control(comparative, true) {
            controls.push(control);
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

    let mut lines_json = Vec::with_capacity(model.lines.len());
    let mut csv = String::from("ref;libelle;net_xof;net_n1_xof\n");
    for (index, line) in model.lines.iter().enumerate() {
        let net = computed.amounts[index];
        let net_n1 = comparative_computed
            .as_ref()
            .map(|comparative| comparative.amounts[index]);
        lines_json.push(json!({
            "ref": line.reference,
            "label": line.label,
            "kind": line.kind.as_str(),
            "printed_sign": line.printed_sign,
            "net_xof": net.to_string(),
            "net_n1_xof": net_n1.map(|amount| amount.to_string()),
            "accounts": computed.resolved_accounts[index],
            "note": line.accounts.as_ref().and_then(|accounts| accounts.deviation.clone()),
        }));
        csv.push_str(&format!(
            "{};{};{};{}\n",
            csv_escape(&line.reference),
            csv_escape(&line.label),
            net,
            net_n1.map(|amount| amount.to_string()).unwrap_or_default()
        ));
    }

    let fiscal_year_value = match &fiscal_year {
        Some(year) => fiscal_year_json(&state.pool, tenant_id, year).await?,
        None => Value::Null,
    };
    let comparative_value = match &comparative_period {
        Some((comparative_from, comparative_to)) => json!({
            "period": { "from": comparative_from, "to": comparative_to },
            "fiscal_year": match &comparative_year {
                Some(year) => fiscal_year_json(&state.pool, tenant_id, year).await?,
                None => Value::Null,
            },
            "mode": comparative_mode,
        }),
        None => Value::Null,
    };
    let unassigned_json = |computed: &ComputedStatement| {
        json!({
            "amount_xof": computed.unassigned_amount.to_string(),
            "accounts": computed.unassigned_accounts.iter().map(|(code, amount)| json!({
                "account_code": code,
                "amount_xof": amount.to_string(),
            })).collect::<Vec<_>>(),
        })
    };

    Ok(ReportData {
        json: json!({
            "tenant_id": tenant_id,
            "mode": mode,
            "period": { "from": from, "to": to },
            "fiscal_year": fiscal_year_value,
            "comparative": comparative_value,
            "lines": lines_json,
            "unassigned": unassigned_json(&computed),
            "unassigned_n1": comparative_computed.as_ref().map(unassigned_json),
            "controls": controls.iter().map(StatementControl::to_json).collect::<Vec<_>>(),
            "disclaimer": "État calculé à partir des écritures comptabilisées — \
                           structure à valider par l'expert-comptable \
                           (correspondance postes/comptes non vérifiée).",
            "model": {
                "framework": model.framework,
                "source": model.source,
                "verified": model.verified,
                "validation": model.validation,
            },
        }),
        csv,
        from,
        to,
    })
}

/// `GET /tenants/{id}/reports/income-statement` (scope read) :
/// compte de résultat de l'exercice ou de la période libre,
/// comparatif N-1, contrôles structurés. Montants i64 XOF en
/// chaîne, convention crédit - débit (charges négatives).
pub(crate) async fn income_statement(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(tenant_id): Path<String>,
    Query(query): Query<IncomeStatementQuery>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    require_tenant_path(&principal, &tenant_id)?;
    Ok(Json(compute_report(&state, &tenant_id, &query).await?.json))
}

/// `GET /tenants/{id}/reports/income-statement.csv` (scope read) :
/// mêmes lignes, mêmes chiffres que le JSON, séparateur `;`.
pub(crate) async fn income_statement_csv(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(tenant_id): Path<String>,
    Query(query): Query<IncomeStatementQuery>,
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
                format!(
                    "attachment; filename=\"compte-de-resultat-{}-{}.csv\"",
                    report.from, report.to
                ),
            ),
        ],
        report.csv,
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::statements::parse_statement_model;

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
        parse_statement_model(INCOME_STATEMENT_YAML).expect("modèle embarqué valide")
    }

    fn line(account_code: &str, debit: i64, credit: i64) -> LedgerLine {
        LedgerLine {
            account_code: account_code.to_owned(),
            debit,
            credit,
            is_opening: false,
        }
    }

    fn amount(computed: &ComputedStatement, model: &StatementModel, reference: &str) -> i64 {
        let index = model
            .lines
            .iter()
            .position(|line| line.reference == reference)
            .expect("ref du modèle");
        computed.amounts[index]
    }

    #[test]
    fn embedded_model_has_42_postes_and_no_collision_on_real_plan() {
        let model = model();
        assert_eq!(model.lines.len(), 42);
        assert_eq!(
            model
                .lines
                .iter()
                .filter(|line| line.kind == StatementLineKind::Line)
                .count(),
            33
        );
        assert_eq!(
            model
                .lines
                .iter()
                .filter(|line| line.kind == StatementLineKind::Subtotal)
                .count(),
            9
        );
        assert!(!model.verified);
        assert_eq!(model.validation, "expert-comptable");
        let computed = compute_statement(&model, &catalog(), &[]).expect("plan sans collision");
        assert!(computed.amounts.iter().all(|amount| *amount == 0));
        // Lignes sans compte postable dans le plan actuel : RD, RF, TM.
        assert_eq!(computed.lines_without_postable, ["RD", "RF", "TM"]);
        // Écart RB documenté dans le modèle, pas dans le code.
        let rb = model.line("RB").expect("RB");
        assert!(rb
            .accounts
            .as_ref()
            .and_then(|accounts| accounts.deviation.as_deref())
            .is_some_and(|deviation| deviation.contains("603")));
    }

    #[test]
    fn sign_convention_rabais_and_destockage() {
        let model = model();
        let ledger = vec![
            line("701", 0, 100_000), // vente créditrice positive
            line("7019", 5_000, 0),  // rabais accordé en débit réduit TA
            line("601", 60_000, 0),  // achat débiteur négatif
            line("6019", 0, 3_000),  // rabais obtenu en crédit réduit RA
            line("603", 8_000, 0),   // déstockage négatif (compte unique du plan)
            line("411", 55_000, 0),  // bilan : hors état
        ];
        let computed = compute_statement(&model, &catalog(), &ledger).expect("calcul");
        assert_eq!(amount(&computed, &model, "TA"), 95_000);
        assert_eq!(amount(&computed, &model, "RA"), -57_000);
        assert_eq!(amount(&computed, &model, "RB"), -8_000);
        assert_eq!(amount(&computed, &model, "XA"), 30_000);
        assert_eq!(amount(&computed, &model, "XB"), 95_000);
        assert_eq!(amount(&computed, &model, "XI"), 30_000);
        assert!(computed.unassigned_accounts.is_empty());
    }

    #[test]
    fn cascade_all_subtotals() {
        let model = model();
        // Un compte par ligne, montants choisis pour vérifier chaque solde.
        let ledger = vec![
            line("701", 0, 100),
            line("601", 40, 0),
            line("603", 0, 10),
            line("702", 0, 20),
            line("705", 0, 30),
            line("707", 0, 5),
            line("734", 5, 0),
            line("721", 0, 7),
            line("718", 0, 3),
            line("751", 0, 4),
            line("781", 0, 2),
            line("602", 20, 0),
            line("6032", 0, 6),
            line("604", 10, 0),
            line("6033", 2, 0),
            line("611", 8, 0),
            line("621", 9, 0),
            line("641", 3, 0),
            line("651", 4, 0),
            line("661", 30, 0),
            line("791", 0, 5),
            line("681", 11, 0),
            line("771", 0, 6),
            line("797", 0, 1),
            line("787", 0, 2),
            line("671", 4, 0),
            line("697", 1, 0),
            line("821", 0, 9),
            line("841", 0, 3),
            line("811", 7, 0),
            line("831", 2, 0),
            line("871", 2, 0),
            line("891", 10, 0),
        ];
        let computed = compute_statement(&model, &catalog(), &ledger).expect("calcul");
        assert_eq!(amount(&computed, &model, "XA"), 70);
        assert_eq!(amount(&computed, &model, "XB"), 155);
        assert_eq!(amount(&computed, &model, "XC"), 86);
        assert_eq!(amount(&computed, &model, "XD"), 56);
        assert_eq!(amount(&computed, &model, "XE"), 50);
        assert_eq!(amount(&computed, &model, "XF"), 4);
        assert_eq!(amount(&computed, &model, "XG"), 54);
        assert_eq!(amount(&computed, &model, "XH"), 3);
        assert_eq!(amount(&computed, &model, "XI"), 45);
        assert!(computed.unassigned_accounts.is_empty());
    }

    #[test]
    fn zero_line_and_unassigned_bucket_enters_net_result() {
        let model = model();
        let ledger = vec![
            line("702", 0, 50_000),
            line("699", 7_000, 0), // classe 6 hors modèle
            line("789", 0, 2_000), // classe 7 hors modèle
            line("521", 45_000, 0),
        ];
        let computed = compute_statement(&model, &catalog(), &ledger).expect("calcul");
        assert_eq!(amount(&computed, &model, "TA"), 0, "ligne à zéro rendue");
        assert_eq!(computed.unassigned_amount, -5_000);
        assert_eq!(
            computed.unassigned_accounts,
            [("699".to_owned(), -7_000), ("789".to_owned(), 2_000)]
        );
        // XI = résultat balance classes 6/7/8 : 50 000 - 7 000 + 2 000.
        assert_eq!(amount(&computed, &model, "XI"), 45_000);
    }

    #[test]
    fn opening_journal_excluded_and_controlled() {
        let model = model();
        let mut opening_sale = line("701", 0, 999_000);
        opening_sale.is_opening = true;
        let mut opening_bank = line("521", 999_000, 0);
        opening_bank.is_opening = true;
        let ledger = vec![line("702", 0, 10_000), opening_sale, opening_bank];
        let computed = compute_statement(&model, &catalog(), &ledger).expect("calcul");
        assert_eq!(amount(&computed, &model, "TA"), 0);
        assert_eq!(amount(&computed, &model, "XI"), 10_000);
        assert_eq!(
            computed.opening_accounts,
            [("701".to_owned(), 999_000)],
            "seul le compte de résultat de l'à-nouveau est listé"
        );
        let control = opening_control(&computed, false).expect("contrôle à-nouveau");
        assert_eq!(control.code, "OPENING_RESULT_ACCOUNTS");
        assert_eq!(control.accounts, ["701"]);
    }

    #[test]
    fn i64_limits_refused_cleanly() {
        let model = model();
        let ledger = vec![line("701", 0, i64::MAX), line("702", 0, 1)];
        assert_eq!(
            compute_statement(&model, &catalog(), &ledger),
            Err(ComputeError::Overflow),
            "XB déborderait : refus nommé, pas de dépassement silencieux"
        );
        let ledger = vec![line("701", 0, i64::MAX), line("701", 0, 1)];
        assert_eq!(
            compute_statement(&model, &catalog(), &ledger),
            Err(ComputeError::Overflow)
        );
        let ledger = vec![line("601", i64::MAX, 0), line("602", 2, 0)];
        assert_eq!(
            compute_statement(&model, &catalog(), &ledger),
            Err(ComputeError::Overflow)
        );
    }

    #[test]
    fn collision_is_model_error() {
        let yaml = r#"
schema_version: 1
model: test_model
framework: "Cadre fictif"
source: "Source fictive"
verified: false
validation: expert-comptable
lines:
  - ref: TA
    label: Ventes fictives
    kind: LINE
    accounts:
      prefixes: ["70"]
  - ref: TB
    label: Autres ventes fictives
    kind: LINE
    accounts:
      prefixes: ["701"]
"#;
        let model = parse_statement_model(yaml).expect("modèle syntaxiquement valide");
        let error = compute_statement(&model, &catalog(), &[]).expect_err("collision refusée");
        match error {
            ComputeError::Collision { account_code, refs } => {
                assert_eq!(account_code, "701");
                assert_eq!(refs, ["TA", "TB"]);
            }
            other => panic!("collision attendue, reçu {other:?}"),
        }
    }

    #[test]
    fn changing_yaml_prefix_changes_result_without_code_change() {
        let yaml = INCOME_STATEMENT_YAML.replace("prefixes: [\"701\"]", "prefixes: [\"702\"]");
        assert_ne!(yaml, INCOME_STATEMENT_YAML);
        // TB couvre aussi 702 : retirer 702 de TB pour isoler l'effet.
        let yaml = yaml.replace(
            "prefixes: [\"702\", \"703\", \"704\"]",
            "prefixes: [\"703\", \"704\"]",
        );
        let model = parse_statement_model(&yaml).expect("modèle modifié valide");
        let computed =
            compute_statement(&model, &catalog(), &[line("702", 0, 12_000)]).expect("calcul");
        assert_eq!(amount(&computed, &model, "TA"), 12_000);
        assert_eq!(amount(&computed, &model, "TB"), 0);
    }

    #[test]
    fn no_account_code_in_production_code() {
        // Garde : aucun code de compte (suite de 3 chiffres ou plus)
        // dans le code de production du module ; le modèle est une
        // donnée de specs/. Les tests, eux, nomment des comptes.
        let source = include_str!("income_statement.rs");
        let production = source
            .split("#[cfg(test)]")
            .next()
            .expect("partie production");
        // Un code de compte vivrait dans un littéral chaîne :
        // aucune chaîne de production ne porte 3 chiffres ou plus
        // (les constantes arithmétiques, elles, sont libres).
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
                assert!(
                    run < 3,
                    "code de compte suspect dans une chaîne de production"
                );
            } else if in_string {
                run = 0;
            }
        }
    }

    #[test]
    fn period_helpers() {
        assert_eq!(previous_year_date("2026-03-15"), "2025-03-15");
        assert_eq!(previous_year_date("2028-02-29"), "2027-02-28");
        assert_eq!(months_inclusive("2026-01-01", "2026-12-31"), 12);
        assert_eq!(months_inclusive("2028-01-01", "2028-12-31"), 12);
        assert_eq!(months_inclusive("2025-07-01", "2026-06-30"), 12);
        assert_eq!(months_inclusive("2026-01-01", "2026-06-30"), 6);
        assert_eq!(months_inclusive("2026-01-15", "2027-01-14"), 12);
    }

    #[test]
    fn previous_fiscal_year_selection() {
        let year = |id: &str, start: &str, end: &str, status: &str| FiscalYearInfo {
            id: id.to_owned(),
            label: id.to_owned(),
            start_date: start.to_owned(),
            end_date: end.to_owned(),
            status: status.to_owned(),
            opening_entry_id: None,
            closed_at: None,
            closed_by: None,
            closed_note: None,
            reopened_at: None,
            reopened_by: None,
            reopen_note: None,
            created_at: "now".to_owned(),
        };
        let years = vec![
            year("fy-2024", "2024-01-01", "2024-12-31", "CLOSED"),
            year("fy-2025", "2025-01-01", "2025-12-31", "CLOSED"),
            year("fy-2026", "2026-01-01", "2026-12-31", "OPEN"),
        ];
        assert_eq!(
            previous_fiscal_year(&years, "2026-01-01").map(|year| year.id.as_str()),
            Some("fy-2025")
        );
        assert!(previous_fiscal_year(&years, "2024-01-01").is_none());
        // Un exercice qui se termine le jour même du début n'est pas
        // « précédent » : sa fin doit précéder le début affiché.
        assert_eq!(
            previous_fiscal_year(&years, "2025-12-31").map(|year| year.id.as_str()),
            Some("fy-2024")
        );
    }
}
