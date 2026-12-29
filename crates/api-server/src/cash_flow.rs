//! Tableau des flux de trésorerie SYSCOHADA (#217) : blocs
//! opérationnel, investissement et financement, trésorerie
//! d'ouverture et de clôture, bouclages vérifiés.
//!
//! Décisions :
//! - Calculé, jamais figé : chaque appel relit les écritures
//!   POSTED. Aucune table, aucun instantané, aucune migration.
//!   Un exercice clos rend les mêmes chiffres, à l'octet près sur
//!   le CSV, avant et après la clôture.
//! - Le modèle est une donnée (specs/syscohada_cash_flow.yaml,
//!   chargé via statements.rs) : aucun code de compte dans ce
//!   module, un test de garde le vérifie sur le code de
//!   production. Changer un préfixe dans le YAML change le
//!   résultat sans recompiler le calcul.
//! - Convention débit - crédit, explicite et inverse du compte
//!   de résultat : montant d'une ligne = somme des (débit -
//!   crédit) des mouvements POSTED de ses comptes sur la période,
//!   journal de genre OPENING exclu. Un encaissement est positif,
//!   un décaissement négatif. Les formules des blocs appliquent
//!   le signe de flux. Arithmétique i64 contrôlée à chaque
//!   addition, aucun flottant, aucun arrondi.
//! - Trésorerie définie une fois : préfixes du bloc treasury du
//!   modèle, repris des lignes de trésorerie du bilan. Ouverture
//!   = soldes avant le premier jour de la période, remplacés par
//!   les lignes de l'à-nouveaux de la période quand il existe
//!   (comme le bilan : l'à-nouveaux reprend les soldes, les
//!   cumuler compterait deux fois). Clôture = ouverture plus
//!   mouvements de la période, OPENING exclu. Un à-nouveaux ne
//!   produit donc aucun flux et se retrouve entièrement dans la
//!   trésorerie d'ouverture. Le routage par le sens du solde suit
//!   le bilan : solde débiteur d'un compte de trésorerie-actif en
//!   positif, solde créditeur d'un compte de trésorerie-passif
//!   en négatif, sens opposé hors trésorerie nette.
//! - Deux bouclages vérifiés, aucun rabattement : somme des
//!   trois blocs contre variation (CASH_FLOW_UNRECONCILED),
//!   trésorerie nette de clôture contre le bilan arrêté au
//!   dernier jour (CASH_FLOW_VS_BALANCE_SHEET), résultat du
//!   tableau contre le résultat net du compte de résultat
//!   (CASH_FLOW_RESULT_MISMATCH). Un écart est nommé avec son
//!   montant, jamais absorbé par une ligne d'équilibrage.
//! - Régime SMT : avertissement nommé, état calculé quand même.
//! - Rien n'est validé par un expert : modèle non vérifié,
//!   mention affichée sur l'écran et dans le JSON.

use crate::balance_sheet::{
    balance_sheet_model, compute_balance_sheet, fiscal_year_value, load_catalog, load_fiscal_years,
};
use crate::income_statement::{
    compute_statement, CatalogAccount, FiscalYearInfo, StatementControl,
};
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
/// interne nommée, jamais de panique.
pub(crate) const CASH_FLOW_YAML: &str = include_str!("../../../specs/syscohada_cash_flow.yaml");

pub(crate) fn cash_flow_model() -> Result<StatementModel, ApiError> {
    static MODEL: OnceLock<Result<StatementModel, String>> = OnceLock::new();
    match MODEL
        .get_or_init(|| parse_statement_model(CASH_FLOW_YAML).map_err(|error| error.to_string()))
    {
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

/// Mention expert commune aux deux états de la vague.
pub(crate) const DISCLAIMER: &str = "État calculé à partir des écritures comptabilisées — \
    structure à valider par l'expert-comptable \
    (correspondance postes/comptes non vérifiée).";

// ---------------------------------------------------------------------------
// Période et grand livre partagés avec les notes annexes
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub(crate) struct ReportQuery {
    fiscal_year_id: Option<String>,
    from: Option<String>,
    to: Option<String>,
}

pub(crate) struct ResolvedPeriod {
    pub mode: &'static str,
    pub from: String,
    pub to: String,
    pub fiscal_year: Option<FiscalYearInfo>,
}

pub(crate) fn named_bad_request(code: &'static str, message: &'static str) -> ApiError {
    bad_request(message).with_detail(json!({ "code": code }))
}

/// Deux modes de période, jamais mélangés, mêmes règles que le
/// compte de résultat : exercice déclaré ou période libre.
pub(crate) async fn resolve_period(
    state: &AppState,
    tenant_id: &str,
    query: &ReportQuery,
) -> Result<ResolvedPeriod, ApiError> {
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
            "period_conflict",
            "fiscal_year_id et from/to sont mutuellement exclusifs : choisir un seul mode de période",
        ));
    }
    if fiscal_year_id.is_none() && !has_period {
        return Err(named_bad_request(
            "period_required",
            "fournir fiscal_year_id, ou from et to pour une période libre",
        ));
    }
    // Dossier du principal seulement, pays et régime contrôlés
    // comme les autres états.
    let _country = report_tenant_country(state, tenant_id).await?;
    if let Some(fiscal_year_id) = fiscal_year_id {
        let years = load_fiscal_years(&state.pool, tenant_id).await?;
        let Some(year) = years.iter().find(|year| year.id == fiscal_year_id) else {
            return Err(
                ApiError::new(StatusCode::NOT_FOUND, "fiscal year not found")
                    .with_detail(json!({ "code": "fiscal_year_not_found" })),
            );
        };
        Ok(ResolvedPeriod {
            mode: "fiscal_year",
            from: year.start_date.clone(),
            to: year.end_date.clone(),
            fiscal_year: Some(year.clone()),
        })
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
        Ok(ResolvedPeriod {
            mode: "period",
            from: from.to_owned(),
            to: to.to_owned(),
            fiscal_year: None,
        })
    }
}

/// Grand livre agrégé par compte en trois seaux débit - crédit :
/// soldes avant la période, à-nouveaux de la période, mouvements
/// de la période hors à-nouveaux. Fonction d'entrée pure des
/// deux calculs, rejouable telle quelle par la liasse.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct LedgerBuckets {
    pub before: BTreeMap<String, i64>,
    pub opening: BTreeMap<String, i64>,
    pub movements: BTreeMap<String, i64>,
    /// Un à-nouveaux POSTED existe dans la période.
    pub has_opening: bool,
    /// Date du premier à-nouveaux de la période, si elle diffère
    /// du premier jour elle est signalée par un contrôle.
    pub opening_date: Option<String>,
}

impl LedgerBuckets {
    /// Soldes d'ouverture par compte : l'à-nouveaux de la période
    /// remplace les soldes antérieurs quand il existe, comme au
    /// bilan, sinon les soldes antérieurs font l'ouverture.
    pub(crate) fn opening_balances(&self) -> &BTreeMap<String, i64> {
        if self.has_opening {
            &self.opening
        } else {
            &self.before
        }
    }

    /// Soldes de clôture par compte : ouverture plus mouvements.
    pub(crate) fn closing_balances(&self) -> Result<BTreeMap<String, i64>, ComputeError> {
        let mut closing = self.opening_balances().clone();
        for (code, amount) in &self.movements {
            let total = closing.get(code).copied().unwrap_or(0);
            closing.insert(code.clone(), checked_add(total, *amount)?);
        }
        Ok(closing)
    }

    /// Comptes de résultat portés par l'à-nouveaux de la période,
    /// exclus des mouvements et contrôlés, jamais absorbés.
    pub(crate) fn opening_result_accounts(&self) -> Vec<(String, i64)> {
        self.opening
            .iter()
            .filter(|(code, _)| matches!(code.chars().next(), Some('6' | '7' | '8')))
            .map(|(code, amount)| (code.clone(), *amount))
            .collect()
    }
}

pub(crate) async fn load_buckets(
    pool: &AnyPool,
    tenant_id: &str,
    from: &str,
    to: &str,
) -> Result<LedgerBuckets, ApiError> {
    let rows = sqlx::query(
        "SELECT l.account_code AS account_code, \
                CASE WHEN e.entry_date < $2 THEN 0 \
                     WHEN COALESCE(j.kind, '') = 'OPENING' THEN 1 \
                     ELSE 2 END AS bucket, \
                CAST(COALESCE(SUM(l.debit), 0) AS BIGINT) AS total_debit_xof, \
                CAST(COALESCE(SUM(l.credit), 0) AS BIGINT) AS total_credit_xof \
         FROM journal_entries e \
         JOIN journal_lines l ON l.tenant_id = e.tenant_id AND l.entry_id = e.id \
         LEFT JOIN journal_codes j ON j.tenant_id = e.tenant_id AND j.code = e.journal_code \
         WHERE e.tenant_id = $1 AND e.status = 'POSTED' \
           AND e.entry_date <= $3 \
         GROUP BY l.account_code, \
                  CASE WHEN e.entry_date < $2 THEN 0 \
                       WHEN COALESCE(j.kind, '') = 'OPENING' THEN 1 \
                       ELSE 2 END \
         ORDER BY l.account_code",
    )
    .bind(tenant_id)
    .bind(from)
    .bind(to)
    .fetch_all(pool)
    .await?;
    let mut buckets = LedgerBuckets::default();
    for row in &rows {
        let code: String = row.try_get("account_code")?;
        let debit: i64 = row.try_get("total_debit_xof")?;
        let credit: i64 = row.try_get("total_credit_xof")?;
        let amount = debit.checked_sub(credit).ok_or_else(ApiError::internal)?;
        let bucket = match row.try_get::<i32, _>("bucket")? {
            0 => &mut buckets.before,
            1 => &mut buckets.opening,
            _ => &mut buckets.movements,
        };
        let total = bucket.get(&code).copied().unwrap_or(0);
        bucket.insert(
            code,
            total.checked_add(amount).ok_or_else(ApiError::internal)?,
        );
    }
    let opening_date: Option<String> = sqlx::query_scalar(
        "SELECT MIN(e.entry_date) FROM journal_entries e \
         JOIN journal_codes j ON j.tenant_id = e.tenant_id AND j.code = e.journal_code \
         WHERE e.tenant_id = $1 AND e.status = 'POSTED' \
           AND j.kind = 'OPENING' AND e.entry_date >= $2 AND e.entry_date <= $3",
    )
    .bind(tenant_id)
    .bind(from)
    .bind(to)
    .fetch_optional(pool)
    .await?
    .flatten();
    buckets.has_opening = opening_date.is_some();
    buckets.opening_date = opening_date;
    Ok(buckets)
}

pub(crate) async fn accounting_regime(
    state: &AppState,
    tenant_id: &str,
) -> Result<Option<String>, ApiError> {
    let regime: Option<String> =
        sqlx::query_scalar("SELECT accounting_regime FROM tenants WHERE id = $1")
            .bind(tenant_id)
            .fetch_optional(&state.pool)
            .await?;
    Ok(regime)
}

pub(crate) fn smt_control(regime: Option<&str>) -> Option<StatementControl> {
    (regime == Some("SMT")).then(|| StatementControl {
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
    })
}

pub(crate) fn opening_result_control(buckets: &LedgerBuckets) -> Option<StatementControl> {
    let accounts = buckets.opening_result_accounts();
    if accounts.is_empty() {
        return None;
    }
    let codes: Vec<String> = accounts.iter().map(|(code, _)| code.clone()).collect();
    let amount: i64 = accounts.iter().map(|(_, amount)| *amount).sum();
    Some(StatementControl {
        code: "OPENING_RESULT_ACCOUNTS",
        severity: "warning",
        count: codes.len(),
        amount_xof: Some(amount),
        message: format!(
            "Les à-nouveaux portent des comptes de résultat : {}. \
             Ils sont exclus des mouvements de l'état ; un à-nouveau ne devrait \
             reprendre que des comptes de bilan, à corriger avec le cabinet.",
            codes.join(", ")
        ),
        accounts: codes,
        refs: Vec::new(),
        target_screen: Some("/exercice"),
    })
}

pub(crate) fn opening_date_control(
    buckets: &LedgerBuckets,
    from: &str,
) -> Option<StatementControl> {
    let date = buckets.opening_date.as_deref()?;
    (date != from).then(|| StatementControl {
        code: "OPENING_NOT_AT_PERIOD_START",
        severity: "warning",
        count: 1,
        amount_xof: None,
        accounts: Vec::new(),
        refs: Vec::new(),
        target_screen: Some("/exercice"),
        message: format!(
            "L'à-nouveaux de la période est daté du {date}, pas du premier jour \
             de la période ({from}) : il remplace quand même les soldes antérieurs \
             dans l'ouverture, à relire avec le cabinet."
        ),
    })
}

pub(crate) fn csv_escape(value: &str) -> String {
    if value.contains([';', '"', '\n', '\r']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_owned()
    }
}

pub(crate) fn model_json(model: &StatementModel) -> Value {
    json!({
        "framework": model.framework,
        "source": model.source,
        "verified": model.verified,
        "validation": model.validation,
    })
}

pub(crate) fn fiscal_year_json(period: &ResolvedPeriod) -> Value {
    match &period.fiscal_year {
        Some(year) => fiscal_year_value(year),
        None => Value::Null,
    }
}

// ---------------------------------------------------------------------------
// Calcul pur : modèle + plan + seaux -> tableau des flux
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ComputeError {
    Overflow,
    Collision {
        account_code: String,
        refs: Vec<String>,
    },
    InvalidModel(String),
}

impl ComputeError {
    pub(crate) fn into_api_error(self) -> ApiError {
        match self {
            Self::Overflow => ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "cash flow amount overflow",
            )
            .with_detail(json!({ "code": "cash_flow_overflow" })),
            Self::Collision { account_code, refs } => ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "statement model collision",
            )
            .with_detail(json!({
                "code": "statement_model_collision",
                "account_code": account_code,
                "refs": refs,
            })),
            Self::InvalidModel(detail) => {
                ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "statement model invalid")
                    .with_detail(json!({
                        "code": "statement_model_invalid",
                        "detail": detail,
                    }))
            }
        }
    }
}

pub(crate) fn checked_add(total: i64, amount: i64) -> Result<i64, ComputeError> {
    total.checked_add(amount).ok_or(ComputeError::Overflow)
}

fn checked_sub(total: i64, amount: i64) -> Result<i64, ComputeError> {
    total.checked_sub(amount).ok_or(ComputeError::Overflow)
}

/// Résultat du calcul pur, aligné sur les lignes du modèle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ComputedCashFlow {
    pub amounts: Vec<i64>,
    pub resolved_accounts: Vec<Vec<String>>,
    pub lines_without_postable: Vec<String>,
    pub opening_xof: i64,
    pub closing_xof: i64,
    pub variation_xof: i64,
    /// Somme des trois blocs, lue sur le sous-total de variation.
    pub blocks_xof: i64,
    /// Mouvements hors trésorerie tombés dans aucune ligne.
    pub unassigned_accounts: Vec<(String, i64)>,
}

impl ComputedCashFlow {
    pub(crate) fn amount(&self, model: &StatementModel, reference: &str) -> i64 {
        model
            .lines
            .iter()
            .position(|line| line.reference == reference)
            .map(|index| self.amounts[index])
            .unwrap_or(0)
    }
}

/// Trésorerie nette d'un jeu de soldes, routage par le sens du
/// solde comme au bilan : débiteur actif en positif, créditeur
/// passif en négatif, sens opposé hors trésorerie nette.
fn treasury_net(
    model: &StatementModel,
    balances: &BTreeMap<String, i64>,
) -> Result<i64, ComputeError> {
    let Some(treasury) = &model.treasury else {
        return Err(ComputeError::InvalidModel(
            "cash flow model without treasury block".to_owned(),
        ));
    };
    let mut total = 0i64;
    for (code, balance) in balances {
        let counted = (*balance > 0 && treasury.actif.covers(code))
            || (*balance < 0 && treasury.passif.covers(code));
        if counted {
            total = checked_add(total, *balance)?;
        }
    }
    Ok(total)
}

fn is_treasury_account(model: &StatementModel, code: &str) -> bool {
    model
        .treasury
        .as_ref()
        .is_some_and(|treasury| treasury.actif.covers(code) || treasury.passif.covers(code))
}

/// Calcule le tableau des flux. Fonction pure testable : modèle,
/// plan et seaux en entrée, montants et positions en sortie. Un
/// compte du plan ou du grand livre rattaché à deux lignes est
/// une collision de modèle nommée, jamais un double comptage.
pub(crate) fn compute_cash_flow(
    model: &StatementModel,
    catalog: &[CatalogAccount],
    buckets: &LedgerBuckets,
) -> Result<ComputedCashFlow, ComputeError> {
    let Some(treasury) = &model.treasury else {
        return Err(ComputeError::InvalidModel(
            "cash flow model without treasury block".to_owned(),
        ));
    };
    for reference in ["RES", "ZA", "ZB", "ZC", "ZD"] {
        if model.line(reference).is_none() {
            return Err(ComputeError::InvalidModel(format!(
                "cash flow model without {reference} line"
            )));
        }
    }
    // Résolution contre le plan et couverture postable.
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
    let covering = |code: &str| -> Vec<usize> {
        model
            .lines
            .iter()
            .enumerate()
            .filter(|(_, line)| {
                line.kind == StatementLineKind::Line
                    && line
                        .accounts
                        .as_ref()
                        .is_some_and(|accounts| accounts.covers(code))
            })
            .map(|(index, _)| index)
            .collect()
    };
    for account in catalog {
        let refs: Vec<String> = covering(&account.code)
            .iter()
            .map(|index| model.lines[*index].reference.clone())
            .collect();
        if refs.len() > 1 {
            return Err(ComputeError::Collision {
                account_code: account.code.clone(),
                refs,
            });
        }
        if !refs.is_empty() && is_treasury_account(model, &account.code) {
            return Err(ComputeError::Collision {
                account_code: account.code.clone(),
                refs,
            });
        }
    }

    // Mouvements débit - crédit affectés ligne par ligne.
    let mut amounts: Vec<i64> = vec![0; model.lines.len()];
    let mut unassigned_accounts: Vec<(String, i64)> = Vec::new();
    for (code, amount) in &buckets.movements {
        if is_treasury_account(model, code) {
            continue;
        }
        match covering(code).as_slice() {
            [index] => {
                amounts[*index] = checked_add(amounts[*index], *amount)?;
            }
            [] => unassigned_accounts.push((code.clone(), *amount)),
            indexes => {
                return Err(ComputeError::Collision {
                    account_code: code.clone(),
                    refs: indexes
                        .iter()
                        .map(|index| model.lines[*index].reference.clone())
                        .collect(),
                });
            }
        }
    }

    // Positions de trésorerie et injection des lignes de solde.
    let opening_xof = treasury_net(model, buckets.opening_balances())?;
    let closing_balances = buckets.closing_balances()?;
    let closing_xof = treasury_net(model, &closing_balances)?;
    let variation_xof = checked_sub(closing_xof, opening_xof)?;
    for (index, line) in model.lines.iter().enumerate() {
        match line.kind {
            StatementLineKind::OpeningBalance => amounts[index] = opening_xof,
            StatementLineKind::ClosingBalance => amounts[index] = closing_xof,
            _ => {}
        }
    }
    let _ = treasury;

    // Sous-totaux dans l'ordre du modèle, refs antérieures.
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
        amounts[index] = total;
    }
    let blocks_xof = index_of("ZD").map(|index| amounts[index]).unwrap_or(0);

    Ok(ComputedCashFlow {
        amounts,
        resolved_accounts,
        lines_without_postable,
        opening_xof,
        closing_xof,
        variation_xof,
        blocks_xof,
        unassigned_accounts,
    })
}

// ---------------------------------------------------------------------------
// Routes
// ---------------------------------------------------------------------------

struct ReportData {
    json: Value,
    csv: String,
    from: String,
    to: String,
}

/// Calcul complet partagé par le JSON et le CSV : mêmes lignes,
/// mêmes chiffres, par construction. Accessible en pub(crate)
/// pour que la liasse produise exactement le même document.
#[allow(dead_code)]
pub(crate) async fn compute_cash_flow_report(
    state: &AppState,
    tenant_id: &str,
    query: &ReportQuery,
) -> Result<(Value, String, String, String), ApiError> {
    let report = compute_report(state, tenant_id, query).await?;
    Ok((report.json, report.csv, report.from, report.to))
}

async fn compute_report(
    state: &AppState,
    tenant_id: &str,
    query: &ReportQuery,
) -> Result<ReportData, ApiError> {
    let period = resolve_period(state, tenant_id, query).await?;
    let regime = accounting_regime(state, tenant_id).await?;
    let model = cash_flow_model()?;
    let catalog = load_catalog(&state.pool).await?;
    let buckets = load_buckets(&state.pool, tenant_id, &period.from, &period.to).await?;
    let computed =
        compute_cash_flow(&model, &catalog, &buckets).map_err(ComputeError::into_api_error)?;

    // Recoupements : bilan arrêté au dernier jour et résultat net
    // du compte de résultat, calculés par leurs modules.
    let closing_balances = buckets
        .closing_balances()
        .map_err(ComputeError::into_api_error)?;
    let result_xof = {
        let mut total = 0i64;
        for (code, amount) in &buckets.movements {
            if matches!(code.chars().next(), Some('6' | '7' | '8')) {
                total = total.checked_sub(*amount).ok_or_else(ApiError::internal)?;
            }
        }
        total
    };
    let balance_model = balance_sheet_model()?;
    let balance = compute_balance_sheet(&balance_model, &catalog, &closing_balances, result_xof)
        .map_err(|error| error.into_api_error())?;
    let balance_amount = |reference: &str| -> i64 {
        balance_model
            .lines
            .iter()
            .position(|line| line.reference == reference)
            .map(|index| balance.lines[index].net_xof)
            .unwrap_or(0)
    };
    let balance_treasury = balance_amount("BT")
        .checked_sub(balance_amount("DT"))
        .ok_or_else(ApiError::internal)?;
    let income_model = parse_statement_model(include_str!(
        "../../../specs/syscohada_income_statement.yaml"
    ))
    .map_err(|error| {
        ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "statement model invalid")
            .with_detail(json!({ "code": "statement_model_invalid", "detail": error.to_string() }))
    })?;
    let income_ledger: Vec<crate::income_statement::LedgerLine> = buckets
        .movements
        .iter()
        .map(|(code, amount)| crate::income_statement::LedgerLine {
            account_code: code.clone(),
            debit: (*amount).max(0),
            credit: (-*amount).max(0),
            is_opening: false,
        })
        .collect();
    let income = compute_statement(&income_model, &catalog, &income_ledger).map_err(|error| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "income statement computation failed",
        )
        .with_detail(json!({ "code": "income_statement_computation_failed", "detail": format!("{error:?}") }))
    })?;
    let xi = income_model
        .lines
        .iter()
        .position(|line| line.reference == "XI")
        .map(|index| income.amounts[index])
        .unwrap_or(0);
    let res = computed.amount(&model, "RES");

    let mut controls: Vec<StatementControl> = Vec::new();
    if computed.blocks_xof != computed.variation_xof {
        let gap = computed
            .blocks_xof
            .checked_sub(computed.variation_xof)
            .ok_or_else(ApiError::internal)?;
        controls.push(StatementControl {
            code: "CASH_FLOW_UNRECONCILED",
            severity: "warning",
            count: 1,
            amount_xof: Some(gap),
            accounts: Vec::new(),
            refs: vec![
                "ZA".to_owned(),
                "ZB".to_owned(),
                "ZC".to_owned(),
                "ZD".to_owned(),
            ],
            target_screen: Some("/etats/flux-de-tresorerie"),
            message: format!(
                "La somme des trois blocs ({}) diffère de la variation de \
                 trésorerie ({}) de {gap} XOF : écart nommé, jamais absorbé \
                 par une ligne d'équilibrage.",
                computed.blocks_xof, computed.variation_xof
            ),
        });
    }
    if computed.closing_xof != balance_treasury {
        let gap = computed
            .closing_xof
            .checked_sub(balance_treasury)
            .ok_or_else(ApiError::internal)?;
        controls.push(StatementControl {
            code: "CASH_FLOW_VS_BALANCE_SHEET",
            severity: "warning",
            count: 1,
            amount_xof: Some(gap),
            accounts: Vec::new(),
            refs: vec!["BT".to_owned(), "DT".to_owned()],
            target_screen: Some("/etats/bilan"),
            message: format!(
                "La trésorerie nette de clôture du tableau ({}) diffère de la \
                 trésorerie du bilan arrêté au dernier jour ({}) de {gap} XOF.",
                computed.closing_xof, balance_treasury
            ),
        });
    }
    if res.checked_add(xi).ok_or_else(ApiError::internal)? != 0 {
        let gap = res.checked_add(xi).ok_or_else(ApiError::internal)?;
        controls.push(StatementControl {
            code: "CASH_FLOW_RESULT_MISMATCH",
            severity: "warning",
            count: 1,
            amount_xof: Some(gap),
            accounts: Vec::new(),
            refs: vec!["RES".to_owned(), "XI".to_owned()],
            target_screen: Some("/etats/compte-de-resultat"),
            message: format!(
                "Le résultat lu par le tableau ({res}) ne vaut pas l'opposé du \
                 résultat net du compte de résultat ({xi}) : écart de {gap} XOF."
            ),
        });
    }
    if !computed.unassigned_accounts.is_empty() {
        let codes: Vec<String> = computed
            .unassigned_accounts
            .iter()
            .map(|(code, _)| code.clone())
            .collect();
        controls.push(StatementControl {
            code: "CASH_FLOW_UNASSIGNED_ACCOUNTS",
            severity: "warning",
            count: codes.len(),
            amount_xof: None,
            message: format!(
                "Comptes mouvementés hors trésorerie tombés dans aucune ligne \
                 du modèle : {}. Leur flux n'entre dans aucun bloc.",
                codes.join(", ")
            ),
            accounts: codes,
            refs: Vec::new(),
            target_screen: Some("/etats/flux-de-tresorerie"),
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
                 Une ligne à zéro peut donc signifier compte absent du plan, \
                 pas aucun mouvement.",
                computed.lines_without_postable.join(", ")
            ),
            refs: computed.lines_without_postable.clone(),
            target_screen: None,
        });
    }
    if let Some(control) = opening_result_control(&buckets) {
        controls.push(control);
    }
    if let Some(control) = opening_date_control(&buckets, &period.from) {
        controls.push(control);
    }
    if computed.amount(&model, "ZA") == 0
        && computed.amount(&model, "ZB") == 0
        && computed.amount(&model, "ZC") == 0
    {
        controls.push(StatementControl {
            code: "NO_CASH_FLOW",
            severity: "info",
            count: 1,
            amount_xof: Some(0),
            accounts: Vec::new(),
            refs: Vec::new(),
            target_screen: None,
            message: "Aucun flux sur l'exercice.".to_owned(),
        });
    }
    if let Some(control) = smt_control(regime.as_deref()) {
        controls.push(control);
    }

    let mut lines_json = Vec::with_capacity(model.lines.len());
    let mut csv = String::from("ref;libelle;montant_xof\n");
    for (index, line) in model.lines.iter().enumerate() {
        let amount = computed.amounts[index];
        lines_json.push(json!({
            "ref": line.reference,
            "label": line.label,
            "kind": line.kind.as_str(),
            "montant_xof": amount.to_string(),
            "accounts": computed.resolved_accounts[index],
            "note": line.accounts.as_ref().and_then(|accounts| accounts.deviation.clone()),
        }));
        csv.push_str(&format!(
            "{};{};{}\n",
            csv_escape(&line.reference),
            csv_escape(&line.label),
            amount
        ));
    }

    Ok(ReportData {
        json: json!({
            "tenant_id": tenant_id,
            "mode": period.mode,
            "period": { "from": period.from, "to": period.to },
            "fiscal_year": fiscal_year_json(&period),
            "treasury": {
                "opening_xof": computed.opening_xof.to_string(),
                "closing_xof": computed.closing_xof.to_string(),
                "variation_xof": computed.variation_xof.to_string(),
            },
            "lines": lines_json,
            "controls": controls.iter().map(StatementControl::to_json).collect::<Vec<_>>(),
            "disclaimer": DISCLAIMER,
            "model": model_json(&model),
        }),
        csv,
        from: period.from.clone(),
        to: period.to.clone(),
    })
}

/// GET /tenants/{id}/reports/cash-flow (scope read) : tableau des
/// flux de l'exercice ou de la période libre, blocs, trésorerie
/// d'ouverture et de clôture, contrôles de bouclage. Montants i64
/// XOF en chaîne, convention débit - crédit.
pub(crate) async fn cash_flow(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(tenant_id): Path<String>,
    Query(query): Query<ReportQuery>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    require_tenant_path(&principal, &tenant_id)?;
    Ok(Json(compute_report(&state, &tenant_id, &query).await?.json))
}

/// GET /tenants/{id}/reports/cash-flow.csv (scope read) : mêmes
/// lignes, mêmes chiffres que le JSON, séparateur point-virgule.
pub(crate) async fn cash_flow_csv(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(tenant_id): Path<String>,
    Query(query): Query<ReportQuery>,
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
                    "attachment; filename=\"flux-de-tresorerie-{}-{}.csv\"",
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
        parse_statement_model(CASH_FLOW_YAML).expect("modèle embarqué valide")
    }

    fn buckets(
        before: &[(&str, i64)],
        opening: &[(&str, i64)],
        movements: &[(&str, i64)],
    ) -> LedgerBuckets {
        let map = |pairs: &[(&str, i64)]| -> BTreeMap<String, i64> {
            let mut map: BTreeMap<String, i64> = BTreeMap::new();
            for (code, amount) in pairs {
                *map.entry(code.to_string()).or_insert(0) += *amount;
            }
            map
        };
        LedgerBuckets {
            before: map(before),
            opening: map(opening),
            movements: map(movements),
            has_opening: !opening.is_empty(),
            opening_date: (!opening.is_empty()).then(|| "2026-01-01".to_owned()),
        }
    }

    fn amount(computed: &ComputedCashFlow, model: &StatementModel, reference: &str) -> i64 {
        computed.amount(model, reference)
    }

    #[test]
    fn embedded_model_partition_has_no_collision_on_real_plan() {
        let model = model();
        assert!(!model.verified);
        let computed = compute_cash_flow(&model, &catalog(), &LedgerBuckets::default())
            .expect("plan sans collision");
        assert!(computed.amounts.iter().all(|amount| *amount == 0));
        assert_eq!(computed.opening_xof, 0);
        assert_eq!(computed.closing_xof, 0);
        assert_eq!(computed.variation_xof, 0);
        assert_eq!(computed.blocks_xof, 0);
    }

    #[test]
    fn treasury_prefixes_match_balance_sheet_lines() {
        let cash = model();
        let balance =
            parse_statement_model(include_str!("../../../specs/syscohada_balance_sheet.yaml"))
                .expect("bilan");
        let prefixes_of = |refs: &[&str]| -> Vec<String> {
            let mut prefixes: Vec<String> = refs
                .iter()
                .flat_map(|reference| {
                    balance
                        .line(reference)
                        .and_then(|line| line.accounts.as_ref())
                        .map(|accounts| accounts.prefixes.clone())
                        .unwrap_or_default()
                })
                .collect();
            prefixes.sort();
            prefixes
        };
        let treasury = cash.treasury.as_ref().expect("treasury");
        let mut actif = treasury.actif.prefixes.clone();
        actif.sort();
        let mut passif = treasury.passif.prefixes.clone();
        passif.sort();
        assert_eq!(actif, prefixes_of(&["BQ", "BR", "BS"]));
        assert_eq!(passif, prefixes_of(&["DQ", "DR"]));
    }

    #[test]
    fn sign_convention_capital_client_and_disbursement() {
        let model = model();
        // Apport en capital : débit banque, crédit capital.
        let computed = compute_cash_flow(
            &model,
            &catalog(),
            &buckets(&[], &[], &[("521", 300_000), ("101", -300_000)]),
        )
        .expect("calcul");
        assert_eq!(amount(&computed, &model, "CAP"), -300_000);
        assert_eq!(
            amount(&computed, &model, "ZC"),
            300_000,
            "financement positif"
        );
        assert_eq!(computed.closing_xof, 300_000);
        assert_eq!(computed.blocks_xof, computed.variation_xof);
        // Encaissement client puis décaissement fournisseur.
        let computed = compute_cash_flow(
            &model,
            &catalog(),
            &buckets(
                &[],
                &[],
                &[("411", 38_000), ("702", -118_000), ("401", 80_000)],
            ),
        )
        .expect("calcul");
        // Vente à crédit 118 000, encaissement partiel, paiement
        // fournisseur 80 000 : trésorerie +80 000 - 80 000 = 0
        // sur la banque nette des deux flux, opérationnel bouclé.
        assert_eq!(amount(&computed, &model, "RES"), -118_000);
        assert_eq!(computed.blocks_xof, computed.variation_xof);
        let computed = compute_cash_flow(
            &model,
            &catalog(),
            &buckets(&[], &[], &[("521", 50_000), ("702", -50_000)]),
        )
        .expect("calcul");
        assert_eq!(
            amount(&computed, &model, "ZA"),
            50_000,
            "encaissement positif"
        );
        let computed = compute_cash_flow(
            &model,
            &catalog(),
            &buckets(
                &[],
                &[("521", 50_000), ("101", -50_000)],
                &[("521", -20_000), ("401", 20_000)],
            ),
        )
        .expect("calcul");
        assert_eq!(
            amount(&computed, &model, "ZA"),
            -20_000,
            "décaissement négatif"
        );
        assert_eq!(computed.opening_xof, 50_000);
        assert_eq!(computed.closing_xof, 30_000);
    }

    #[test]
    fn opening_entry_is_opening_treasury_not_a_flow() {
        let model = model();
        // À-nouveaux au premier jour, aucun mouvement : tout est
        // dans l'ouverture, aucun bloc ne bouge.
        let computed = compute_cash_flow(
            &model,
            &catalog(),
            &buckets(
                &[("521", 999_000), ("101", -999_000)],
                &[("521", 120_000), ("401", -20_000), ("101", -100_000)],
                &[],
            ),
        )
        .expect("calcul");
        assert_eq!(
            computed.opening_xof, 120_000,
            "à-nouveaux, pas le cumul antérieur"
        );
        assert_eq!(computed.closing_xof, 120_000);
        assert_eq!(amount(&computed, &model, "ZA"), 0);
        assert_eq!(amount(&computed, &model, "ZB"), 0);
        assert_eq!(amount(&computed, &model, "ZC"), 0);
        assert_eq!(amount(&computed, &model, "TREO"), 120_000);
        assert_eq!(amount(&computed, &model, "TREC"), 120_000);
        // Sans à-nouveaux, les soldes antérieurs font l'ouverture.
        let computed = compute_cash_flow(
            &model,
            &catalog(),
            &buckets(
                &[("521", 70_000), ("101", -70_000)],
                &[],
                &[("521", 10_000), ("702", -10_000)],
            ),
        )
        .expect("calcul");
        assert_eq!(computed.opening_xof, 70_000);
        assert_eq!(computed.closing_xof, 80_000);
        assert_eq!(computed.blocks_xof, 10_000);
    }

    #[test]
    fn negative_treasury_and_blocks_reconcile() {
        let model = model();
        // Crédit de trésorerie créditeur : trésorerie nette
        // négative, bouclage des blocs intact.
        let computed = compute_cash_flow(
            &model,
            &catalog(),
            &buckets(&[], &[], &[("604", 40_000), ("561", -40_000)]),
        )
        .expect("calcul");
        assert_eq!(computed.closing_xof, -40_000);
        assert_eq!(amount(&computed, &model, "RES"), 40_000);
        assert_eq!(amount(&computed, &model, "ZA"), -40_000);
        assert_eq!(computed.blocks_xof, computed.variation_xof);
        // Banque créditrice : routée en trésorerie-passif.
        let computed = compute_cash_flow(
            &model,
            &catalog(),
            &buckets(&[], &[("521", -15_000), ("101", 15_000)], &[]),
        )
        .expect("calcul");
        assert_eq!(computed.opening_xof, -15_000);
    }

    #[test]
    fn investment_and_financing_blocks() {
        let model = model();
        let computed = compute_cash_flow(
            &model,
            &catalog(),
            &buckets(
                &[],
                &[("521", 500_000), ("101", -500_000)],
                &[
                    ("241", 200_000),
                    ("521", -200_000),
                    ("521", 100_000),
                    ("162", -100_000),
                    ("162", 30_000),
                    ("521", -30_000),
                ],
            ),
        )
        .expect("calcul");
        assert_eq!(
            amount(&computed, &model, "ZB"),
            -200_000,
            "acquisition en sortie"
        );
        assert_eq!(
            amount(&computed, &model, "ZC"),
            70_000,
            "emprunt net des remboursements"
        );
        assert_eq!(computed.closing_xof, 370_000);
        assert_eq!(computed.blocks_xof, computed.variation_xof);
    }

    #[test]
    fn unreconciled_gap_is_named_by_amounts_not_absorbed() {
        let model = model();
        // Titre de placement créditeur : sens opposé, hors
        // trésorerie nette du bilan, les blocs ne bouclent pas et
        // l'écart est exactement le mouvement.
        let computed = compute_cash_flow(
            &model,
            &catalog(),
            &buckets(&[], &[], &[("501", -25_000), ("702", 25_000)]),
        )
        .expect("calcul");
        assert_eq!(computed.closing_xof, 0);
        assert_eq!(computed.blocks_xof, -25_000);
        assert_eq!(computed.blocks_xof - computed.variation_xof, -25_000);
        assert!(
            model
                .lines
                .iter()
                .all(|line| !line.label.contains("équilibrage")),
            "aucune ligne d'équilibrage au modèle"
        );
    }

    #[test]
    fn i64_limits_refused_cleanly() {
        let model = model();
        let error = compute_cash_flow(
            &model,
            &catalog(),
            &buckets(&[], &[], &[("702", i64::MIN), ("704", -1)]),
        )
        .expect_err("dépassement refusé");
        assert_eq!(error, ComputeError::Overflow);
    }

    #[test]
    fn changing_yaml_prefix_changes_result_without_code_change() {
        let yaml = CASH_FLOW_YAML.replace("prefixes: [\"3\"]", "prefixes: [\"31\"]");
        assert_ne!(yaml, CASH_FLOW_YAML);
        let model = parse_statement_model(&yaml).expect("modèle modifié valide");
        let computed = compute_cash_flow(
            &model,
            &catalog(),
            &buckets(&[], &[], &[("321", 12_000), ("401", -12_000)]),
        )
        .expect("calcul");
        assert_eq!(amount(&computed, &model, "VAR_STOCKS"), 0);
        assert_eq!(computed.unassigned_accounts, [("321".to_owned(), 12_000)]);
    }

    #[test]
    fn no_account_code_in_production_code() {
        let source = include_str!("cash_flow.rs");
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
                assert!(
                    run < 3,
                    "code de compte suspect dans une chaîne de production"
                );
            } else if in_string {
                run = 0;
            }
        }
    }
}
