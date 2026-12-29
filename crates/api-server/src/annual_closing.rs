//! Clôture annuelle (#214) : report du résultat et à-nouveaux
//! N+1 calculés depuis le grand livre.
//!
//! Décisions (issue #214) :
//! - Aucune écriture de clôture ne solde les classes 6, 7 et 8
//!   dans l'exercice N (cela détruirait son compte de résultat) :
//!   le résultat est porté une seule fois, par l'à-nouveaux de
//!   N+1, sur le compte bénéfice ou perte déclaré au modèle.
//! - Le report lit le grand livre, jamais le bilan : soldes
//!   cumulés des classes 1 à 5 au dernier jour de N, y compris
//!   les comptes qu'aucune ligne du bilan ne couvre. Aucun compte
//!   omis, aucun inventé, aucune ligne à zéro.
//! - Le brouillon passe par le chemin de #203 : même journal
//!   OPENING, même date (premier jour de N+1), mêmes validateurs,
//!   même pointeur `opening_entry_id`, même refus d'un second
//!   à-nouveaux. `opening_import.source = closing_carry_forward`.
//!   La comptabilisation reste la route existante.
//! - Conditions toutes nommées ; l'aperçu ne refuse rien et
//!   n'écrit rien, la génération refuse en 409/400 nommés.
//! - Avertissements acquittables explicitement, acquittement
//!   tracé dans l'audit. Réouverture de N après le report :
//!   contrôle nommé, correction par extourne puis nouveau report.

use crate::balance_sheet::{
    balance_sheet_model, balances_map, compute_balance_sheet, fiscal_year_value, load_balances,
    load_catalog, load_fiscal_years, load_result, result_accounts,
};
use crate::income_statement::{FiscalYearInfo, StatementControl};
use crate::{
    authenticate, fiscal_identity, insert_lines, periods, require_tenant_path, validate_accounts,
    validate_lines, write_audit, ApiError, ApiScope, AppState, CorrectionLine,
};
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::Row;
use std::collections::BTreeMap;
use uuid::Uuid;

// ---------------------------------------------------------------------------
// Calcul pur du report
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CarryLine {
    pub account_code: String,
    pub label: String,
    pub debit_xof: i64,
    pub credit_xof: i64,
    /// `BALANCE` ou `RESULT`.
    pub source: &'static str,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CarryForward {
    pub lines: Vec<CarryLine>,
    pub total_debit_xof: i64,
    pub total_credit_xof: i64,
    /// Comptes de classes 6, 7 et 8 exclus, avec motif.
    pub excluded: Vec<(String, i64, &'static str)>,
}

impl CarryForward {
    pub(crate) fn balanced(&self) -> bool {
        self.total_debit_xof == self.total_credit_xof && self.lines.len() >= 2
    }
}

/// Lignes proposées : soldes classes 1 à 5 (débit - crédit),
/// ligne de résultat fusionnée si le compte de report porte déjà
/// un solde antérieur. `labels` : code -> libellé du plan.
pub(crate) fn compute_carry_forward(
    balances: &BTreeMap<String, i64>,
    result_xof: i64,
    profit_account: &str,
    loss_account: &str,
    labels: &BTreeMap<String, String>,
) -> Result<CarryForward, ApiError> {
    let mut amounts: BTreeMap<String, (i64, &'static str)> = BTreeMap::new();
    let mut excluded = Vec::new();
    for (code, balance) in balances {
        if *balance == 0 {
            continue;
        }
        match code.chars().next() {
            Some('1' | '2' | '3' | '4' | '5') => {
                amounts.insert(code.clone(), (*balance, "BALANCE"));
            }
            Some('6' | '7' | '8') => {
                excluded.push((
                    code.clone(),
                    *balance,
                    "compte de gestion : soldé par la ligne de résultat, jamais repris tel quel",
                ));
            }
            _ => {
                excluded.push((
                    code.clone(),
                    *balance,
                    "classe hors bilan et hors gestion : non repris",
                ));
            }
        }
    }
    if result_xof != 0 {
        // Bénéfice : crédit du compte bénéfice (solde débit-crédit
        // négatif) ; perte : débit du compte perte.
        let (account, signed) = if result_xof > 0 {
            (profit_account, -result_xof)
        } else {
            (
                loss_account,
                result_xof.checked_neg().ok_or_else(ApiError::internal)?,
            )
        };
        let entry = amounts.entry(account.to_owned()).or_insert((0, "RESULT"));
        entry.0 = entry.0.checked_add(signed).ok_or_else(ApiError::internal)?;
        entry.1 = "RESULT";
    }
    let mut lines = Vec::new();
    let mut total_debit = 0i64;
    let mut total_credit = 0i64;
    for (code, (signed, source)) in amounts {
        if signed == 0 {
            continue;
        }
        let (debit, credit) = if signed > 0 {
            (signed, 0)
        } else {
            (0, signed.checked_neg().ok_or_else(ApiError::internal)?)
        };
        total_debit = total_debit
            .checked_add(debit)
            .ok_or_else(ApiError::internal)?;
        total_credit = total_credit
            .checked_add(credit)
            .ok_or_else(ApiError::internal)?;
        lines.push(CarryLine {
            label: labels.get(&code).cloned().unwrap_or_default(),
            account_code: code,
            debit_xof: debit,
            credit_xof: credit,
            source,
        });
    }
    Ok(CarryForward {
        lines,
        total_debit_xof: total_debit,
        total_credit_xof: total_credit,
        excluded,
    })
}

/// Lendemain d'une date YYYY-MM-DD (fonction pure).
pub(crate) fn next_day(date: &str) -> Option<String> {
    let mut parts = date.split('-');
    let year: i64 = parts.next()?.parse().ok()?;
    let month: i64 = parts.next()?.parse().ok()?;
    let day: i64 = parts.next()?.parse().ok()?;
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let last = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return None,
    };
    let (year, month, day) = if day < last {
        (year, month, day + 1)
    } else if month < 12 {
        (year, month + 1, 1)
    } else {
        (year + 1, 1, 1)
    };
    Some(format!("{year:04}-{month:02}-{day:02}"))
}

// ---------------------------------------------------------------------------
// Aperçu partagé (GET closing + génération)
// ---------------------------------------------------------------------------

struct ClosingPreview {
    source: FiscalYearInfo,
    target: Option<FiscalYearInfo>,
    result_xof: i64,
    profit_account: String,
    loss_account: String,
    carry: CarryForward,
    existing_opening: Option<Value>,
    controls: Vec<StatementControl>,
    /// Codes de refus bloquants (409), dans l'ordre.
    refusals: Vec<(&'static str, String)>,
    /// Codes d'avertissement à acquitter.
    warnings: Vec<&'static str>,
}

impl ClosingPreview {
    fn can_draft(&self) -> bool {
        self.refusals.is_empty() && self.carry.balanced()
    }
}

async fn existing_opening(
    state: &AppState,
    tenant_id: &str,
    year: &FiscalYearInfo,
) -> Result<Option<Value>, ApiError> {
    let Some(entry_id) = &year.opening_entry_id else {
        return Ok(None);
    };
    let row = sqlx::query(
        "SELECT e.id, e.status, e.entry_date, e.journal_code, e.tax_context_json, \
                CAST(COALESCE((SELECT SUM(l.debit) FROM journal_lines l \
                               WHERE l.tenant_id = e.tenant_id AND l.entry_id = e.id), 0) AS BIGINT) AS total_xof \
         FROM journal_entries e \
         WHERE e.tenant_id = $1 AND e.id = $2 AND e.status IN ('DRAFT', 'POSTED') \
           AND NOT EXISTS (SELECT 1 FROM journal_entries r \
                           WHERE r.tenant_id = e.tenant_id AND r.reverses_entry_id = e.id)",
    )
    .bind(tenant_id)
    .bind(entry_id)
    .fetch_optional(&state.pool)
    .await?;
    Ok(match row {
        Some(row) => Some(json!({
            "id": row.try_get::<String, _>("id")?,
            "status": row.try_get::<String, _>("status")?,
            "entry_date": row.try_get::<String, _>("entry_date")?,
            "journal_code": row.try_get::<String, _>("journal_code")?,
            "total_xof": row.try_get::<i64, _>("total_xof")?.to_string(),
            "tax_context_json": row.try_get::<Option<String>, _>("tax_context_json")?,
        })),
        None => None,
    })
}

async fn build_preview(
    state: &AppState,
    tenant_id: &str,
    fiscal_year_id: &str,
) -> Result<ClosingPreview, ApiError> {
    let years = load_fiscal_years(&state.pool, tenant_id).await?;
    let Some(source) = years.iter().find(|year| year.id == fiscal_year_id).cloned() else {
        return Err(
            ApiError::new(StatusCode::NOT_FOUND, "fiscal year not found")
                .with_detail(json!({ "code": "fiscal_year_not_found" })),
        );
    };
    let contiguous_start = next_day(&source.end_date);
    let target = years
        .iter()
        .filter(|year| year.start_date > source.end_date)
        .min_by(|a, b| a.start_date.cmp(&b.start_date))
        .cloned();

    let model = balance_sheet_model()?;
    let (profit_account, loss_account) = result_accounts(&model).unwrap_or_default();
    let catalog = load_catalog(&state.pool).await?;
    let labels: BTreeMap<String, String> = catalog
        .iter()
        .map(|account| (account.code.clone(), account.label.clone()))
        .collect();
    let ledger =
        load_balances(&state.pool, tenant_id, &source.start_date, &source.end_date).await?;
    let balances = balances_map(&ledger)?;
    let (result_xof, opening_result) =
        load_result(&state.pool, tenant_id, &source.start_date, &source.end_date).await?;
    let carry = compute_carry_forward(
        &balances,
        result_xof,
        &profit_account,
        &loss_account,
        &labels,
    )?;

    let posted_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM journal_entries \
         WHERE tenant_id = $1 AND status = 'POSTED' \
           AND entry_date >= $2 AND entry_date <= $3",
    )
    .bind(tenant_id)
    .bind(&source.start_date)
    .bind(&source.end_date)
    .fetch_one(&state.pool)
    .await?;
    let accounting_regime: Option<String> =
        sqlx::query_scalar("SELECT accounting_regime FROM tenants WHERE id = $1")
            .bind(tenant_id)
            .fetch_optional(&state.pool)
            .await?;

    let existing = match &target {
        Some(target) => existing_opening(state, tenant_id, target).await?,
        None => None,
    };

    let mut controls: Vec<StatementControl> = Vec::new();
    let mut refusals: Vec<(&'static str, String)> = Vec::new();
    let mut warnings: Vec<&'static str> = Vec::new();
    let mut refuse = |code: &'static str, message: String, controls: &mut Vec<StatementControl>| {
        refusals.push((code, message.clone()));
        controls.push(StatementControl {
            code,
            severity: "error",
            count: 1,
            amount_xof: None,
            accounts: Vec::new(),
            refs: Vec::new(),
            target_screen: Some("/exercice"),
            message,
        });
    };

    if source.status != "CLOSED" {
        refuse(
            "source_fiscal_year_not_closed",
            format!(
                "L'exercice source « {} » n'est pas clos : ses soldes peuvent encore bouger.",
                source.label
            ),
            &mut controls,
        );
    }
    match &target {
        None => refuse(
            "target_fiscal_year_missing",
            "Aucun exercice suivant déclaré : ouvrir l'exercice N+1 avant le report.".to_owned(),
            &mut controls,
        ),
        Some(target) => {
            if contiguous_start.as_deref() != Some(target.start_date.as_str()) {
                refuse(
                    "target_fiscal_year_not_contiguous",
                    format!(
                        "L'exercice suivant « {} » commence le {}, pas le lendemain de la fin de « {} » ({}).",
                        target.label,
                        target.start_date,
                        source.label,
                        contiguous_start.as_deref().unwrap_or_default()
                    ),
                    &mut controls,
                );
            }
            if target.status != "OPEN" {
                refuse(
                    "target_fiscal_year_not_open",
                    format!("L'exercice cible « {} » n'est pas ouvert.", target.label),
                    &mut controls,
                );
            }
            if existing.is_some() {
                refuse(
                    "opening_entry_exists",
                    format!(
                        "L'exercice cible « {} » porte déjà un à-nouveau : extournez-le pour générer un nouveau report.",
                        target.label
                    ),
                    &mut controls,
                );
            }
        }
    }
    if posted_count == 0 {
        refuse(
            "source_fiscal_year_empty",
            format!(
                "L'exercice source « {} » ne porte aucune écriture comptabilisée.",
                source.label
            ),
            &mut controls,
        );
    }
    // Compte de report postable et de classe 1, jamais codé en dur.
    let result_account = if result_xof > 0 {
        Some(&profit_account)
    } else if result_xof < 0 {
        Some(&loss_account)
    } else {
        None
    };
    let postable = |code: &str| {
        catalog
            .iter()
            .any(|account| account.code == code && account.is_postable)
    };
    if let Some(account) = result_account {
        if !account.starts_with('1') || !postable(account) {
            refuse(
                "result_account_not_postable",
                format!(
                    "Résultat non nul mais compte de report {account} absent du plan ou non imputable."
                ),
                &mut controls,
            );
        }
    } else if !postable(&profit_account) || !postable(&loss_account) {
        warnings.push("result_account_missing");
        controls.push(StatementControl {
            code: "result_account_missing",
            severity: "warning",
            count: 1,
            amount_xof: None,
            accounts: vec![profit_account.clone(), loss_account.clone()],
            refs: Vec::new(),
            target_screen: Some("/exercice"),
            message: "Compte de report du résultat absent du plan ou non imputable \
                      (résultat nul : aucune ligne de résultat générée)."
                .to_owned(),
        });
    }
    if !carry.balanced() {
        refuse(
            "closing_carry_forward_unbalanced",
            format!(
                "Report déséquilibré : débit {} XOF, crédit {} XOF. Aucune ligne \
                 d'équilibrage n'est produite ; vérifier les écritures hors \
                 exercice et les résultats antérieurs non reportés.",
                carry.total_debit_xof, carry.total_credit_xof
            ),
            &mut controls,
        );
    }
    if !opening_result.is_empty() {
        warnings.push("opening_result_accounts");
        let accounts: Vec<String> = opening_result
            .iter()
            .map(|(code, _)| code.clone())
            .collect();
        controls.push(StatementControl {
            code: "opening_result_accounts",
            severity: "warning",
            count: accounts.len(),
            amount_xof: None,
            message: format!(
                "Comptes de classes 6, 7 et 8 portés par l'à-nouveaux de l'exercice \
                 source, exclus du report : {}.",
                accounts.join(", ")
            ),
            accounts,
            refs: Vec::new(),
            target_screen: Some("/exercice"),
        });
    }
    // Comptes non affectés du bilan source, en avertissement.
    let computed = compute_balance_sheet(&model, &catalog, &balances, result_xof)
        .map_err(crate::balance_sheet::ComputeError::into_api_error)?;
    let unmapped: Vec<String> = computed
        .unmapped_actif
        .iter()
        .chain(computed.unmapped_passif.iter())
        .map(|(code, _)| code.clone())
        .collect();
    if !unmapped.is_empty() {
        warnings.push("unmapped_accounts");
        controls.push(StatementControl {
            code: "unmapped_accounts",
            severity: "warning",
            count: unmapped.len(),
            amount_xof: None,
            message: format!(
                "Comptes non affectés au bilan de l'exercice source : {}. Ils sont \
                 quand même repris dans le report (lecture du grand livre).",
                unmapped.join(", ")
            ),
            accounts: unmapped,
            refs: Vec::new(),
            target_screen: Some("/etats/bilan"),
        });
    }
    if source.reopened_at.is_some() {
        warnings.push("source_fiscal_year_reopened");
        controls.push(StatementControl {
            code: "source_fiscal_year_reopened",
            severity: "warning",
            count: 1,
            amount_xof: None,
            accounts: Vec::new(),
            refs: Vec::new(),
            target_screen: Some("/exercice"),
            message: "L'exercice source a été rouvert : un report déjà généré a été \
                      calculé sur des soldes qui ont pu changer. Correction par \
                      extourne de l'à-nouveaux N+1 puis nouveau report, jamais par \
                      modification."
                .to_owned(),
        });
    }
    if accounting_regime.as_deref() == Some("SMT") {
        warnings.push("smt_regime");
        controls.push(StatementControl {
            code: "smt_regime",
            severity: "warning",
            count: 1,
            amount_xof: None,
            accounts: Vec::new(),
            refs: Vec::new(),
            target_screen: Some("/settings"),
            message: "Dossier en régime SMT : modèle du système normal, report calculé \
                      quand même, à relire avec le cabinet."
                .to_owned(),
        });
    }
    warnings.push("model_not_verified");
    controls.push(StatementControl {
        code: "model_not_verified",
        severity: "warning",
        count: 1,
        amount_xof: None,
        accounts: Vec::new(),
        refs: Vec::new(),
        target_screen: None,
        message: "Correspondance postes/comptes du bilan non vérifiée par un \
                  expert-comptable (ligne CJ1 ajoutée au tableau officiel)."
            .to_owned(),
    });

    Ok(ClosingPreview {
        source,
        target,
        result_xof,
        profit_account,
        loss_account,
        carry,
        existing_opening: existing,
        controls,
        refusals,
        warnings,
    })
}

fn preview_json(tenant_id: &str, preview: &ClosingPreview) -> Value {
    json!({
        "tenant_id": tenant_id,
        "source_fiscal_year": fiscal_year_value(&preview.source),
        "target_fiscal_year": preview.target.as_ref().map(fiscal_year_value),
        "result": {
            "net_xof": preview.result_xof.to_string(),
            "profit_account": preview.profit_account,
            "loss_account": preview.loss_account,
        },
        "lines": preview.carry.lines.iter().map(|line| json!({
            "account_code": line.account_code,
            "label": line.label,
            "debit_xof": line.debit_xof.to_string(),
            "credit_xof": line.credit_xof.to_string(),
            "source": line.source,
        })).collect::<Vec<_>>(),
        "excluded": preview.carry.excluded.iter().map(|(code, amount, reason)| json!({
            "account_code": code,
            "amount_xof": amount.to_string(),
            "reason": reason,
        })).collect::<Vec<_>>(),
        "total_debit_xof": preview.carry.total_debit_xof.to_string(),
        "total_credit_xof": preview.carry.total_credit_xof.to_string(),
        "balanced": preview.carry.balanced(),
        "existing_opening_entry": preview.existing_opening,
        "controls": preview.controls.iter().map(StatementControl::to_json).collect::<Vec<_>>(),
        "warnings": preview.warnings,
        "can_draft": preview.can_draft(),
    })
}

/// `GET /tenants/{id}/fiscal-years/{fy}/closing` (scope read) :
/// aperçu du report, n'écrit rien, ne refuse rien.
pub(crate) async fn closing_preview(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, fiscal_year_id)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let preview = build_preview(&state, &tenant_id, &fiscal_year_id).await?;
    Ok(Json(preview_json(&tenant_id, &preview)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ClosingDraftRequest {
    #[serde(default)]
    acknowledged_warnings: Vec<String>,
}

/// `POST /tenants/{id}/fiscal-years/{fy}/closing/draft` (scope
/// hitl, audit `FISCAL_YEAR_CARRY_FORWARD_DRAFTED`) : crée le
/// brouillon d'à-nouveaux N+1, ne comptabilise rien.
pub(crate) async fn closing_draft(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, fiscal_year_id)): Path<(String, String)>,
    Json(request): Json<ClosingDraftRequest>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let preview = build_preview(&state, &tenant_id, &fiscal_year_id).await?;
    if let Some((code, message)) = preview.refusals.first() {
        return Err(ApiError::new(StatusCode::CONFLICT, message.clone()).with_detail(json!({
            "code": code,
            "controls": preview.controls.iter().map(StatementControl::to_json).collect::<Vec<_>>(),
        })));
    }
    let unacknowledged: Vec<&str> = preview
        .warnings
        .iter()
        .copied()
        .filter(|code| !request.acknowledged_warnings.iter().any(|ack| ack == code))
        .collect();
    if !unacknowledged.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "avertissement(s) de clôture annuelle non acquitté(s)",
        )
        .with_detail(json!({
            "code": "closing_warning_not_acknowledged",
            "unacknowledged_warnings": unacknowledged,
            "controls": preview.controls.iter().map(StatementControl::to_json).collect::<Vec<_>>(),
        })));
    }
    let target = preview.target.clone().ok_or_else(ApiError::internal)?;

    let mut tx = state.pool.begin().await?;
    fiscal_identity::lock_tenant_third_parties(&mut tx, &tenant_id).await?;
    // Revérification sous verrou : cible toujours ouverte et sans
    // à-nouveau courant (double génération = 409 nommé).
    let target_status: Option<String> =
        sqlx::query_scalar("SELECT status FROM fiscal_years WHERE tenant_id = $1 AND id = $2")
            .bind(&tenant_id)
            .bind(&target.id)
            .fetch_optional(&mut *tx)
            .await?;
    if target_status.as_deref() != Some("OPEN") {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "target_fiscal_year_not_open: l'exercice cible n'est plus ouvert",
        )
        .with_detail(json!({ "code": "target_fiscal_year_not_open" })));
    }
    let opening_entry_id: Option<Option<String>> = sqlx::query_scalar(
        "SELECT opening_entry_id FROM fiscal_years WHERE tenant_id = $1 AND id = $2",
    )
    .bind(&tenant_id)
    .bind(&target.id)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(Some(entry_id)) = &opening_entry_id {
        let current: Option<String> = sqlx::query_scalar(
            "SELECT e.id FROM journal_entries e \
             WHERE e.tenant_id = $1 AND e.id = $2 AND e.status IN ('DRAFT', 'POSTED') \
               AND NOT EXISTS (SELECT 1 FROM journal_entries r \
                               WHERE r.tenant_id = e.tenant_id AND r.reverses_entry_id = e.id)",
        )
        .bind(&tenant_id)
        .bind(entry_id)
        .fetch_optional(&mut *tx)
        .await?;
        if current.is_some() {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "opening_entry_exists: l'exercice cible porte déjà un à-nouveau",
            )
            .with_detail(json!({ "code": "opening_entry_exists" })));
        }
    }
    periods::ensure_period_open_tx(&mut tx, &tenant_id, &target.start_date).await?;
    let journal_code: Option<String> = sqlx::query_scalar(
        "SELECT code FROM journal_codes \
         WHERE tenant_id = $1 AND kind = 'OPENING' AND is_active = 1 ORDER BY code",
    )
    .bind(&tenant_id)
    .fetch_optional(&mut *tx)
    .await?;
    let journal_code = journal_code.ok_or_else(|| {
        ApiError::new(
            StatusCode::CONFLICT,
            "opening_journal_missing: aucun journal d'à-nouveaux (kind OPENING) actif pour ce dossier",
        )
        .with_detail(json!({ "code": "opening_journal_missing" }))
    })?;
    let lines: Vec<CorrectionLine> = preview
        .carry
        .lines
        .iter()
        .map(|line| CorrectionLine {
            account_code: line.account_code.clone(),
            debit: line.debit_xof,
            credit: line.credit_xof,
            line_role: "OTHER".to_owned(),
            third_party_id: None,
            label: Some(if line.source == "RESULT" {
                format!("Résultat de l'exercice {} reporté", preview.source.label)
            } else {
                line.label.clone()
            }),
            tax_rule_id: None,
        })
        .collect();
    validate_lines(&lines)?;
    validate_accounts(&mut tx, &tenant_id, &lines).await?;
    let entry_id = Uuid::new_v4().to_string();
    let description = format!("À-nouveaux — exercice {}", target.label);
    sqlx::query(
        "INSERT INTO journal_entries \
         (id, tenant_id, journal_code, entry_date, description, status, document_id, \
          extraction_id, reverses_entry_id, confidence_bp, tax_context_json, created_at, posted_at) \
         VALUES ($1, $2, $3, $4, $5, 'DRAFT', NULL, NULL, NULL, NULL, $6, \
                 CAST(CURRENT_TIMESTAMP AS TEXT), NULL)",
    )
    .bind(&entry_id)
    .bind(&tenant_id)
    .bind(&journal_code)
    .bind(&target.start_date)
    .bind(&description)
    .bind(
        json!({
            "opening_import": {
                "fiscal_year_id": target.id,
                "fiscal_year_label": target.label,
                "source": "closing_carry_forward",
                "source_fiscal_year_id": preview.source.id,
                "source_fiscal_year_label": preview.source.label,
            }
        })
        .to_string(),
    )
    .execute(&mut *tx)
    .await?;
    insert_lines(&mut tx, &tenant_id, &entry_id, &lines).await?;
    sqlx::query("UPDATE fiscal_years SET opening_entry_id = $1 WHERE tenant_id = $2 AND id = $3")
        .bind(&entry_id)
        .bind(&tenant_id)
        .bind(&target.id)
        .execute(&mut *tx)
        .await?;
    write_audit(
        &mut tx,
        &principal,
        "FISCAL_YEAR_CARRY_FORWARD_DRAFTED",
        "FISCAL_YEAR",
        &fiscal_year_id,
        json!({
            "source_fiscal_year_id": preview.source.id,
            "target_fiscal_year_id": target.id,
            "entry_id": entry_id,
            "journal_code": journal_code,
            "result_xof": preview.result_xof.to_string(),
            "total_xof": preview.carry.total_debit_xof.to_string(),
            "line_count": preview.carry.lines.len(),
            "acknowledged_warnings": request.acknowledged_warnings,
        }),
    )
    .await?;
    tx.commit().await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "tenant_id": tenant_id,
            "source_fiscal_year_id": preview.source.id,
            "target_fiscal_year_id": target.id,
            "entry_id": entry_id,
            "status": "DRAFT",
            "journal_code": journal_code,
            "entry_date": target.start_date,
            "result_xof": preview.result_xof.to_string(),
            "total_debit_xof": preview.carry.total_debit_xof.to_string(),
            "total_credit_xof": preview.carry.total_credit_xof.to_string(),
            "line_count": preview.carry.lines.len(),
        })),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn balances(pairs: &[(&str, i64)]) -> BTreeMap<String, i64> {
        pairs
            .iter()
            .map(|(code, amount)| (code.to_string(), *amount))
            .collect()
    }

    fn labels() -> BTreeMap<String, String> {
        BTreeMap::new()
    }

    #[test]
    fn profit_loss_zero_result_lines() {
        // Bénéfice 40 000 : banque débitrice 140 000, fournisseur
        // créditeur 100 000, résultat crédité au compte bénéfice.
        let carry = compute_carry_forward(
            &balances(&[("521", 140_000), ("401", -100_000)]),
            40_000,
            "131",
            "139",
            &labels(),
        )
        .expect("report");
        assert!(carry.balanced());
        let result_line = carry
            .lines
            .iter()
            .find(|line| line.source == "RESULT")
            .expect("ligne résultat");
        assert_eq!(result_line.account_code, "131");
        assert_eq!(result_line.credit_xof, 40_000);
        // Perte 15 000 : débit du compte perte.
        let carry = compute_carry_forward(
            &balances(&[("521", 85_000), ("401", -100_000)]),
            -15_000,
            "131",
            "139",
            &labels(),
        )
        .expect("report");
        assert!(carry.balanced());
        let result_line = carry
            .lines
            .iter()
            .find(|line| line.source == "RESULT")
            .expect("ligne résultat");
        assert_eq!(result_line.account_code, "139");
        assert_eq!(result_line.debit_xof, 15_000);
        // Résultat nul : aucune ligne résultat, aucune ligne à zéro.
        let carry = compute_carry_forward(
            &balances(&[("521", 100_000), ("401", -100_000), ("411", 0)]),
            0,
            "131",
            "139",
            &labels(),
        )
        .expect("report");
        assert!(carry.balanced());
        assert_eq!(carry.lines.len(), 2);
        assert!(carry.lines.iter().all(|line| line.source == "BALANCE"));
    }

    #[test]
    fn excluded_classes_and_uncovered_account_carried() {
        // Compte de bilan hors couverture du modèle repris quand
        // même ; classes 6/7/8 exclues avec motif.
        let carry = compute_carry_forward(
            &balances(&[
                ("488", 10_000),
                ("521", 90_000),
                ("401", -60_000),
                ("701", -50_000),
                ("601", 10_000),
            ]),
            40_000,
            "131",
            "139",
            &labels(),
        )
        .expect("report");
        assert!(carry.balanced());
        assert!(carry.lines.iter().any(|line| line.account_code == "488"));
        assert_eq!(carry.excluded.len(), 2);
        assert!(carry
            .excluded
            .iter()
            .all(|(_, _, reason)| reason.contains("gestion")));
    }

    #[test]
    fn result_merged_with_previous_balance_same_account() {
        // Résultat antérieur déjà sur le compte bénéfice : une
        // seule ligne, somme des deux.
        let carry = compute_carry_forward(
            &balances(&[("521", 165_000), ("131", -25_000), ("401", -100_000)]),
            40_000,
            "131",
            "139",
            &labels(),
        )
        .expect("report");
        assert!(carry.balanced());
        let lines: Vec<_> = carry
            .lines
            .iter()
            .filter(|line| line.account_code == "131")
            .collect();
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].credit_xof, 65_000);
        assert_eq!(lines[0].source, "RESULT");
    }

    #[test]
    fn next_day_bounds() {
        assert_eq!(next_day("2026-12-31").as_deref(), Some("2027-01-01"));
        assert_eq!(next_day("2028-02-28").as_deref(), Some("2028-02-29"));
        assert_eq!(next_day("2026-02-28").as_deref(), Some("2026-03-01"));
        assert_eq!(next_day("2026-06-30").as_deref(), Some("2026-07-01"));
    }

    #[test]
    fn no_account_code_in_production_code() {
        let source = include_str!("annual_closing.rs");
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
