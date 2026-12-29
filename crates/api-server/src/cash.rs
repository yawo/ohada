//! Caisse (#210) : journal de caisse, cahier, arrêtés et rapprochement.
//!
//! Décisions (issue #210) :
//! - Une caisse est un compte financier `kind = 'CASH'` (compte 57x
//!   postable, journal de genre `CASH`) : le cahier est porté par
//!   `statement_lines` et le rapprochement est celui de la banque,
//!   sans second moteur. Un seul registre par compte 57x et par dossier.
//! - Le cahier s'importe en CSV (aperçu sans écriture, puis import
//!   tout-ou-rien, document source `UPLOAD` sans `doc_type`, empreinte
//!   sha256 du fichier, anti-doublon par référence). Aucune extraction IA.
//! - L'arrêté est la photo d'un comptant à une date : théorique lu dans
//!   le grand livre (lignes `POSTED` du 57x jusqu'à la date incluse),
//!   jamais dans le cahier. Immuable ; seule la régularisation se pose.
//! - L'écart n'est jamais comptabilisé d'office : brouillon proposé
//!   seulement si les deux comptes d'écart sont configurés par le
//!   cabinet (aucun compte codé en dur), comptabilisation explicite.
//! - Lignes du cahier non rapprochées à la date : avertissement
//!   acquittable et tracé, jamais un blocage. L'arrêté ne clôture pas
//!   le mois (`periods.rs` intact).

use crate::{
    authenticate, fiscal_identity, fiscal_years, ingestion, insert_lines, periods, reconciliation,
    require_tenant_path, valid_report_date, validate_accounts, validate_lines, write_audit,
    ApiError, ApiScope, AppState, CorrectionLine,
};
use axum::{
    extract::{Path, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{Any, AnyPool, Row, Transaction};
use std::collections::HashSet;
use uuid::Uuid;

fn named_error(status: StatusCode, code: &'static str, message: String) -> ApiError {
    ApiError::new(status, message).with_detail(json!({ "code": code }))
}

fn named_bad(code: &'static str, message: String) -> ApiError {
    named_error(StatusCode::BAD_REQUEST, code, message)
}

fn named_conflict(code: &'static str, message: String) -> ApiError {
    named_error(StatusCode::CONFLICT, code, message)
}

fn register_not_found() -> ApiError {
    named_error(
        StatusCode::NOT_FOUND,
        "cash_register_not_found",
        "cash_register_not_found: caisse absente de ce dossier".to_owned(),
    )
}

fn count_not_found() -> ApiError {
    named_error(
        StatusCode::NOT_FOUND,
        "cash_count_not_found",
        "cash_count_not_found: arrêté absent de cette caisse".to_owned(),
    )
}

// ---------------------------------------------------------------------------
// Registre de caisse
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct RegisterRow {
    id: String,
    label: String,
    ledger_account_code: String,
    journal_code: String,
    is_active: bool,
    cash_shortage_account_code: Option<String>,
    cash_overage_account_code: Option<String>,
    created_at: String,
}

impl RegisterRow {
    fn from_row(row: &sqlx::any::AnyRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            label: row.try_get("label")?,
            ledger_account_code: row.try_get("ledger_account_code")?,
            journal_code: row.try_get("journal_code")?,
            is_active: row.try_get::<i32, _>("is_active")? != 0,
            cash_shortage_account_code: row.try_get("cash_shortage_account_code")?,
            cash_overage_account_code: row.try_get("cash_overage_account_code")?,
            created_at: row.try_get("created_at")?,
        })
    }

    fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "label": self.label,
            "kind": "CASH",
            "ledger_account_code": self.ledger_account_code,
            "journal_code": self.journal_code,
            "is_active": self.is_active,
            "cash_shortage_account_code": self.cash_shortage_account_code,
            "cash_overage_account_code": self.cash_overage_account_code,
            "created_at": self.created_at,
        })
    }
}

const REGISTER_COLUMNS: &str = "id, label, ledger_account_code, journal_code, is_active, \
    cash_shortage_account_code, cash_overage_account_code, created_at";

async fn register_row_tx(
    tx: &mut Transaction<'_, Any>,
    tenant_id: &str,
    register_id: &str,
) -> Result<Option<RegisterRow>, ApiError> {
    let row = sqlx::query(&format!(
        "SELECT {REGISTER_COLUMNS} FROM financial_accounts \
         WHERE tenant_id = $1 AND id = $2 AND kind = 'CASH'"
    ))
    .bind(tenant_id)
    .bind(register_id)
    .fetch_optional(&mut **tx)
    .await?;
    row.as_ref()
        .map(RegisterRow::from_row)
        .transpose()
        .map_err(ApiError::from)
}

async fn register_row(
    pool: &AnyPool,
    tenant_id: &str,
    register_id: &str,
) -> Result<Option<RegisterRow>, ApiError> {
    let row = sqlx::query(&format!(
        "SELECT {REGISTER_COLUMNS} FROM financial_accounts \
         WHERE tenant_id = $1 AND id = $2 AND kind = 'CASH'"
    ))
    .bind(tenant_id)
    .bind(register_id)
    .fetch_optional(pool)
    .await?;
    row.as_ref()
        .map(RegisterRow::from_row)
        .transpose()
        .map_err(ApiError::from)
}

/// Théorique du compte 57x : somme signée des lignes `POSTED`
/// jusqu'à `as_of` inclus (tout l'historique si `None`), lue dans
/// le grand livre, jamais dans le cahier. i64 exact (CAST BIGINT,
/// `SUM` rend NUMERIC en PostgreSQL).
async fn theoretical_xof_tx(
    tx: &mut Transaction<'_, Any>,
    tenant_id: &str,
    ledger_account_code: &str,
    as_of: Option<&str>,
) -> Result<i64, ApiError> {
    let value: i64 = sqlx::query_scalar(
        "SELECT CAST(COALESCE(SUM(jl.debit - jl.credit), 0) AS BIGINT) \
         FROM journal_lines jl \
         JOIN journal_entries e ON e.id = jl.entry_id AND e.tenant_id = jl.tenant_id \
         WHERE jl.tenant_id = $1 AND jl.account_code = $2 AND e.status = 'POSTED' \
           AND ($3 IS NULL OR e.entry_date <= $3)",
    )
    .bind(tenant_id)
    .bind(ledger_account_code)
    .bind(as_of)
    .fetch_one(&mut **tx)
    .await?;
    Ok(value)
}

async fn theoretical_xof(
    pool: &AnyPool,
    tenant_id: &str,
    ledger_account_code: &str,
    as_of: Option<&str>,
) -> Result<i64, ApiError> {
    let mut tx = pool.begin().await?;
    let value = theoretical_xof_tx(&mut tx, tenant_id, ledger_account_code, as_of).await?;
    tx.rollback().await?;
    Ok(value)
}

fn trimmed(value: &str) -> String {
    value.trim().to_owned()
}

fn optional_code(value: &Option<String>) -> Option<String> {
    value
        .as_deref()
        .map(trimmed)
        .filter(|code| !code.is_empty())
}

/// Validation pure d'une caisse (hors base) : libellé, compte 57x,
/// comptes d'écart distincts du compte de caisse.
fn validate_register_values(
    label: &str,
    ledger_account_code: &str,
    shortage: &Option<String>,
    overage: &Option<String>,
) -> Result<(), ApiError> {
    if label.is_empty() {
        return Err(named_bad(
            "cash_label_required",
            "cash_label_required: le libellé de la caisse est requis".to_owned(),
        ));
    }
    if !ledger_account_code.starts_with("57") {
        return Err(named_bad(
            "cash_ledger_account_not_57x",
            format!(
                "cash_ledger_account_not_57x: compte « {ledger_account_code} » hors 57x, une caisse exige un compte 57x"
            ),
        ));
    }
    for (name, code) in [("manque", shortage), ("excédent", overage)] {
        if code.as_deref() == Some(ledger_account_code) {
            return Err(named_bad(
                "cash_variance_account_is_ledger",
                format!(
                    "cash_variance_account_is_ledger: le compte d'écart ({name}) ne peut pas être le compte de caisse {ledger_account_code}"
                ),
            ));
        }
    }
    Ok(())
}

async fn account_postable_tx(tx: &mut Transaction<'_, Any>, code: &str) -> Result<bool, ApiError> {
    let postable: Option<i32> =
        sqlx::query_scalar("SELECT is_postable FROM accounts WHERE code = $1")
            .bind(code)
            .fetch_optional(&mut **tx)
            .await?;
    Ok(postable == Some(1))
}

/// Contrôles en base d'une caisse : journal de genre CASH, comptes
/// postables, compte 57x non déjà pris par une autre caisse du dossier.
async fn validate_register_tx(
    tx: &mut Transaction<'_, Any>,
    tenant_id: &str,
    register: &RegisterRow,
    exclude_register_id: Option<&str>,
) -> Result<(), ApiError> {
    validate_register_values(
        &register.label,
        &register.ledger_account_code,
        &register.cash_shortage_account_code,
        &register.cash_overage_account_code,
    )?;
    let journal_kind: Option<String> = sqlx::query_scalar(
        "SELECT kind FROM journal_codes WHERE tenant_id = $1 AND code = $2 AND is_active = 1",
    )
    .bind(tenant_id)
    .bind(&register.journal_code)
    .fetch_optional(&mut **tx)
    .await?;
    match journal_kind.as_deref() {
        Some("CASH") => {}
        Some(kind) => {
            return Err(named_bad(
                "cash_journal_not_cash_kind",
                format!(
                    "cash_journal_not_cash_kind: le journal {} est de genre {kind}, une caisse exige un journal de genre CASH",
                    register.journal_code
                ),
            ))
        }
        None => {
            return Err(named_bad(
                "cash_journal_unknown",
                format!(
                    "cash_journal_unknown: journal {} inconnu ou inactif dans ce dossier",
                    register.journal_code
                ),
            ))
        }
    }
    if !account_postable_tx(tx, &register.ledger_account_code).await? {
        return Err(named_bad(
            "cash_ledger_account_not_postable",
            format!(
                "cash_ledger_account_not_postable: compte {} inconnu ou non postable",
                register.ledger_account_code
            ),
        ));
    }
    for (name, code) in [
        ("manque", &register.cash_shortage_account_code),
        ("excédent", &register.cash_overage_account_code),
    ] {
        if let Some(code) = code {
            if !account_postable_tx(tx, code).await? {
                return Err(named_bad(
                    "cash_variance_account_not_postable",
                    format!(
                        "cash_variance_account_not_postable: compte d'écart ({name}) {code} inconnu ou non postable"
                    ),
                ));
            }
        }
    }
    let taken: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM financial_accounts \
         WHERE tenant_id = $1 AND kind = 'CASH' AND ledger_account_code = $2 \
           AND ($3 IS NULL OR id <> $3)",
    )
    .bind(tenant_id)
    .bind(&register.ledger_account_code)
    .bind(exclude_register_id)
    .fetch_one(&mut **tx)
    .await?;
    if taken > 0 {
        return Err(named_bad(
            "cash_ledger_account_taken",
            format!(
                "cash_ledger_account_taken: le compte {} porte déjà une autre caisse dans ce dossier",
                register.ledger_account_code
            ),
        ));
    }
    Ok(())
}

/// `GET /tenants/{id}/cash-registers` (scope read) : caisses du
/// dossier, solde théorique, dernier arrêté, lignes non rapprochées.
pub(crate) async fn list_cash_registers(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(tenant_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let rows = sqlx::query(&format!(
        "SELECT {REGISTER_COLUMNS} FROM financial_accounts \
         WHERE tenant_id = $1 AND kind = 'CASH' ORDER BY created_at, id"
    ))
    .bind(&tenant_id)
    .fetch_all(&state.pool)
    .await?;
    let mut registers = Vec::with_capacity(rows.len());
    for row in &rows {
        let register = RegisterRow::from_row(row)?;
        let theoretical =
            theoretical_xof(&state.pool, &tenant_id, &register.ledger_account_code, None).await?;
        let last = sqlx::query(
            "SELECT id, count_date, counted_xof, theoretical_xof, variance_xof \
             FROM cash_counts WHERE tenant_id = $1 AND financial_account_id = $2 \
             ORDER BY count_date DESC, created_at DESC, id DESC LIMIT 1",
        )
        .bind(&tenant_id)
        .bind(&register.id)
        .fetch_optional(&state.pool)
        .await?;
        let unmatched: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM statement_lines \
             WHERE tenant_id = $1 AND financial_account_id = $2 \
               AND match_status IN ('UNMATCHED', 'SUGGESTED')",
        )
        .bind(&tenant_id)
        .bind(&register.id)
        .fetch_one(&state.pool)
        .await?;
        let mut value = register.to_json();
        value["theoretical_balance_xof"] = json!(theoretical.to_string());
        value["unmatched_line_count"] = json!(unmatched);
        value["last_count"] = match &last {
            Some(row) => json!({
                "id": row.try_get::<String, _>("id")?,
                "count_date": row.try_get::<String, _>("count_date")?,
                "counted_xof": row.try_get::<i64, _>("counted_xof")?.to_string(),
                "theoretical_xof": row.try_get::<i64, _>("theoretical_xof")?.to_string(),
                "variance_xof": row.try_get::<i64, _>("variance_xof")?.to_string(),
            }),
            None => Value::Null,
        };
        registers.push(value);
    }
    Ok(Json(
        json!({ "tenant_id": tenant_id, "cash_registers": registers }),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateCashRegisterRequest {
    label: String,
    ledger_account_code: String,
    #[serde(default)]
    journal_code: Option<String>,
    #[serde(default)]
    cash_shortage_account_code: Option<String>,
    #[serde(default)]
    cash_overage_account_code: Option<String>,
}

/// `POST /tenants/{id}/cash-registers` (scope hitl, audit
/// `CASH_REGISTER_CREATED`).
pub(crate) async fn create_cash_register(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(tenant_id): Path<String>,
    Json(request): Json<CreateCashRegisterRequest>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let register = RegisterRow {
        id: Uuid::new_v4().to_string(),
        label: trimmed(&request.label),
        ledger_account_code: trimmed(&request.ledger_account_code),
        journal_code: optional_code(&request.journal_code).unwrap_or_else(|| "CA".to_owned()),
        is_active: true,
        cash_shortage_account_code: optional_code(&request.cash_shortage_account_code),
        cash_overage_account_code: optional_code(&request.cash_overage_account_code),
        created_at: String::new(),
    };
    let mut tx = state.pool.begin().await?;
    fiscal_identity::lock_tenant_third_parties(&mut tx, &tenant_id).await?;
    validate_register_tx(&mut tx, &tenant_id, &register, None).await?;
    sqlx::query(
        "INSERT INTO financial_accounts \
         (id, tenant_id, kind, label, mm_operator, external_ref, ledger_account_code, \
          journal_code, is_active, created_at, cash_shortage_account_code, \
          cash_overage_account_code) \
         VALUES ($1, $2, 'CASH', $3, NULL, NULL, $4, $5, 1, \
                 CAST(CURRENT_TIMESTAMP AS TEXT), $6, $7)",
    )
    .bind(&register.id)
    .bind(&tenant_id)
    .bind(&register.label)
    .bind(&register.ledger_account_code)
    .bind(&register.journal_code)
    .bind(&register.cash_shortage_account_code)
    .bind(&register.cash_overage_account_code)
    .execute(&mut *tx)
    .await?;
    write_audit(
        &mut tx,
        &principal,
        "CASH_REGISTER_CREATED",
        "CASH_REGISTER",
        &register.id,
        json!({
            "label": register.label,
            "ledger_account_code": register.ledger_account_code,
            "journal_code": register.journal_code,
            "cash_shortage_account_code": register.cash_shortage_account_code,
            "cash_overage_account_code": register.cash_overage_account_code,
        }),
    )
    .await?;
    let created = register_row_tx(&mut tx, &tenant_id, &register.id)
        .await?
        .ok_or_else(ApiError::internal)?;
    tx.commit().await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "tenant_id": tenant_id, "cash_register": created.to_json() })),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PatchCashRegisterRequest {
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    is_active: Option<bool>,
    #[serde(default)]
    ledger_account_code: Option<String>,
    /// Présence du champ : `null` efface le compte d'écart.
    #[serde(default, deserialize_with = "de_present_opt")]
    cash_shortage_account_code: Option<Option<String>>,
    #[serde(default, deserialize_with = "de_present_opt")]
    cash_overage_account_code: Option<Option<String>>,
}

fn de_present_opt<'de, D>(deserializer: D) -> Result<Option<Option<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<String>::deserialize(deserializer).map(Some)
}

/// `PATCH /tenants/{id}/cash-registers/{register_id}` (scope hitl,
/// audit `CASH_REGISTER_UPDATED`) : libellé, activation, comptes
/// d'écart ; compte 57x refusé en 409 dès qu'une écriture ou une
/// ligne de cahier existe.
pub(crate) async fn patch_cash_register(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, register_id)): Path<(String, String)>,
    Json(request): Json<PatchCashRegisterRequest>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let mut tx = state.pool.begin().await?;
    fiscal_identity::lock_tenant_third_parties(&mut tx, &tenant_id).await?;
    let current = register_row_tx(&mut tx, &tenant_id, &register_id)
        .await?
        .ok_or_else(register_not_found)?;
    let mut updated = current.clone();
    if let Some(label) = &request.label {
        updated.label = trimmed(label);
    }
    if let Some(is_active) = request.is_active {
        updated.is_active = is_active;
    }
    if let Some(code) = &request.cash_shortage_account_code {
        updated.cash_shortage_account_code = optional_code(code);
    }
    if let Some(code) = &request.cash_overage_account_code {
        updated.cash_overage_account_code = optional_code(code);
    }
    if let Some(ledger) = &request.ledger_account_code {
        let ledger = trimmed(ledger);
        if ledger != current.ledger_account_code {
            let book_lines: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM statement_lines \
                 WHERE tenant_id = $1 AND financial_account_id = $2",
            )
            .bind(&tenant_id)
            .bind(&register_id)
            .fetch_one(&mut *tx)
            .await?;
            let entries: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM journal_lines jl \
                 JOIN journal_entries e ON e.id = jl.entry_id AND e.tenant_id = jl.tenant_id \
                 WHERE jl.tenant_id = $1 AND jl.account_code = $2 \
                   AND e.journal_code = $3 AND jl.line_role = 'PRINCIPAL'",
            )
            .bind(&tenant_id)
            .bind(&current.ledger_account_code)
            .bind(&current.journal_code)
            .fetch_one(&mut *tx)
            .await?;
            if book_lines > 0 || entries > 0 {
                return Err(named_conflict(
                    "cash_ledger_account_locked",
                    format!(
                        "cash_ledger_account_locked: le compte {} ne peut plus changer, {} ligne(s) de cahier et {} écriture(s) de caisse existent",
                        current.ledger_account_code, book_lines, entries
                    ),
                ));
            }
            updated.ledger_account_code = ledger;
        }
    }
    validate_register_tx(&mut tx, &tenant_id, &updated, Some(&register_id)).await?;
    sqlx::query(
        "UPDATE financial_accounts \
         SET label = $1, is_active = $2, ledger_account_code = $3, \
             cash_shortage_account_code = $4, cash_overage_account_code = $5 \
         WHERE tenant_id = $6 AND id = $7 AND kind = 'CASH'",
    )
    .bind(&updated.label)
    .bind(i32::from(updated.is_active))
    .bind(&updated.ledger_account_code)
    .bind(&updated.cash_shortage_account_code)
    .bind(&updated.cash_overage_account_code)
    .bind(&tenant_id)
    .bind(&register_id)
    .execute(&mut *tx)
    .await?;
    write_audit(
        &mut tx,
        &principal,
        "CASH_REGISTER_UPDATED",
        "CASH_REGISTER",
        &register_id,
        json!({
            "label": updated.label,
            "is_active": updated.is_active,
            "ledger_account_code": updated.ledger_account_code,
            "cash_shortage_account_code": updated.cash_shortage_account_code,
            "cash_overage_account_code": updated.cash_overage_account_code,
        }),
    )
    .await?;
    let saved = register_row_tx(&mut tx, &tenant_id, &register_id)
        .await?
        .ok_or_else(ApiError::internal)?;
    tx.commit().await?;
    Ok(Json(
        json!({ "tenant_id": tenant_id, "cash_register": saved.to_json() }),
    ))
}

// ---------------------------------------------------------------------------
// Cahier de caisse : analyse CSV pure, aperçu, import
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CashBookLine {
    pub line_no: usize,
    pub value_date: String,
    pub label: String,
    pub amount_xof: i64,
    pub reference: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CashBookError {
    pub line_no: usize,
    pub code: &'static str,
    pub message: String,
}

#[derive(Clone, Debug)]
pub(crate) struct CashBookPreview {
    pub lines: Vec<CashBookLine>,
    pub errors: Vec<CashBookError>,
    pub total_xof: i64,
}

impl CashBookPreview {
    pub(crate) fn is_valid(&self) -> bool {
        self.errors.is_empty() && !self.lines.is_empty()
    }

    fn to_json(&self, duplicate_references: &HashSet<String>) -> Value {
        json!({
            "valid": self.is_valid()
                && !self.lines.iter().any(|line| {
                    line.reference.as_ref().is_some_and(|r| duplicate_references.contains(r))
                }),
            "lines": self.lines.iter().map(|line| json!({
                "line": line.line_no,
                "value_date": line.value_date,
                "label": line.label,
                "amount_xof": line.amount_xof.to_string(),
                "reference": line.reference,
                "duplicate_reference": line.reference.as_ref()
                    .is_some_and(|r| duplicate_references.contains(r)),
            })).collect::<Vec<_>>(),
            "errors": self.errors.iter().map(|error| json!({
                "line": error.line_no,
                "code": error.code,
                "message": error.message,
            })).collect::<Vec<_>>(),
            "total_xof": self.total_xof.to_string(),
            "line_count": self.lines.len(),
        })
    }
}

/// Découpe CSV (guillemets doubles, CRLF) : duplication assumée de
/// celle de `fiscal_years.rs`, dont l'issue n'autorise que le mot de
/// visibilité — le type d'erreur y est privé, la découpe est donc
/// rejouée ici avec ses propres tests.
fn parse_csv_records(
    text: &str,
    delimiter: char,
) -> Result<Vec<(usize, Vec<String>)>, CashBookError> {
    let mut records = Vec::new();
    let mut fields: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut field_quoted = false;
    let mut line_no = 1usize;
    let mut record_start = 1usize;
    let mut chars = text.chars().peekable();
    macro_rules! push_record {
        () => {{
            fields.push(std::mem::take(&mut field));
            records.push((record_start, std::mem::take(&mut fields)));
        }};
    }
    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                if ch == '\n' {
                    line_no += 1;
                }
                field.push(ch);
            }
            continue;
        }
        match ch {
            '"' if field.is_empty() && !field_quoted => {
                in_quotes = true;
                field_quoted = true;
            }
            '"' => {
                return Err(CashBookError {
                    line_no: record_start,
                    code: "invalid_csv",
                    message: format!("ligne {record_start} : guillemet inattendu"),
                });
            }
            ch if ch == delimiter => {
                fields.push(std::mem::take(&mut field));
                field_quoted = false;
            }
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                push_record!();
                field_quoted = false;
                line_no += 1;
                record_start = line_no;
            }
            '\n' => {
                push_record!();
                field_quoted = false;
                line_no += 1;
                record_start = line_no;
            }
            _ => field.push(ch),
        }
    }
    if in_quotes {
        return Err(CashBookError {
            line_no: record_start,
            code: "invalid_csv",
            message: format!("ligne {record_start} : guillemet non fermé"),
        });
    }
    if !field.is_empty() || !fields.is_empty() || field_quoted {
        push_record!();
    }
    Ok(records)
}

fn normalize_header(value: &str) -> String {
    value
        .trim()
        .to_lowercase()
        .chars()
        .map(|ch| match ch {
            'é' | 'è' | 'ê' => 'e',
            'à' => 'a',
            _ => ch,
        })
        .collect()
}

/// Montant signé strict : signe facultatif, chiffres seuls, aucun
/// séparateur de milliers, jamais nul.
fn parse_signed_amount(raw: &str, line_no: usize) -> Result<i64, CashBookError> {
    let error = |code: &'static str, message: String| CashBookError {
        line_no,
        code,
        message,
    };
    let digits = raw.strip_prefix(['+', '-']).unwrap_or(raw);
    if digits.is_empty() || !digits.chars().all(|ch| ch.is_ascii_digit()) {
        return Err(error(
            "invalid_amount",
            format!(
                "ligne {line_no} : montant « {raw} » invalide (entier XOF signé, chiffres seuls, sans séparateur de milliers)"
            ),
        ));
    }
    let value: i64 = raw.parse().map_err(|_| {
        error(
            "invalid_amount",
            format!("ligne {line_no} : montant « {raw} » hors limites i64"),
        )
    })?;
    if value == 0 {
        return Err(error(
            "zero_amount",
            format!("ligne {line_no} : montant nul refusé"),
        ));
    }
    Ok(value)
}

/// Analyse du cahier : séparateurs `;` et `,`, BOM, en-tête reconnu
/// (date / libellé / montant / référence), lignes vides ignorées,
/// refus numérotés, doublon de référence dans le fichier refusé.
pub(crate) fn analyze_cash_book_csv(csv: &str) -> CashBookPreview {
    let text = csv.strip_prefix('\u{feff}').unwrap_or(csv);
    let first_line = text
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("");
    let delimiter = if first_line.matches(';').count() >= first_line.matches(',').count()
        && first_line.contains(';')
    {
        ';'
    } else {
        ','
    };
    let records = match parse_csv_records(text, delimiter) {
        Ok(records) => records,
        Err(error) => {
            return CashBookPreview {
                lines: Vec::new(),
                errors: vec![error],
                total_xof: 0,
            }
        }
    };
    let mut lines = Vec::new();
    let mut errors = Vec::new();
    let mut total: i64 = 0;
    let mut seen_references: HashSet<String> = HashSet::new();
    // Colonnes par défaut : date, libellé, montant, référence.
    let (mut date_col, mut label_col, mut amount_col, mut reference_col) =
        (0usize, 1usize, 2usize, Some(3usize));
    let mut header_consumed = false;
    for (line_no, fields) in records {
        let fields: Vec<String> = fields.iter().map(|field| field.trim().to_owned()).collect();
        if fields.iter().all(|field| field.is_empty()) {
            continue;
        }
        if !header_consumed && lines.is_empty() && errors.is_empty() {
            let normalized: Vec<String> = fields.iter().map(|f| normalize_header(f)).collect();
            let is_header = normalized.iter().any(|f| {
                matches!(
                    f.as_str(),
                    "date" | "libelle" | "label" | "montant" | "amount" | "reference" | "ref"
                )
            });
            if is_header {
                header_consumed = true;
                let find =
                    |names: &[&str]| normalized.iter().position(|f| names.contains(&f.as_str()));
                match (
                    find(&["date"]),
                    find(&["libelle", "label"]),
                    find(&["montant", "amount"]),
                ) {
                    (Some(d), Some(l), Some(a)) => {
                        date_col = d;
                        label_col = l;
                        amount_col = a;
                        reference_col = find(&["reference", "ref"]);
                    }
                    _ => errors.push(CashBookError {
                        line_no,
                        code: "invalid_header",
                        message: format!(
                            "ligne {line_no} : en-tête incomplet (date, libellé et montant requis)"
                        ),
                    }),
                }
                continue;
            }
        }
        let needed = [date_col, label_col, amount_col]
            .into_iter()
            .max()
            .unwrap_or(0);
        if fields.len() <= needed || fields.len() > 4 {
            errors.push(CashBookError {
                line_no,
                code: "malformed_line",
                message: format!(
                    "ligne {line_no} : ligne mal formée ({} champ(s), date, libellé, montant et référence facultative attendus)",
                    fields.len()
                ),
            });
            continue;
        }
        let value_date = fields[date_col].clone();
        if !valid_report_date(&value_date) {
            errors.push(CashBookError {
                line_no,
                code: "invalid_date",
                message: format!("ligne {line_no} : date « {value_date} » invalide (YYYY-MM-DD)"),
            });
            continue;
        }
        let label = fields[label_col].clone();
        if label.is_empty() {
            errors.push(CashBookError {
                line_no,
                code: "missing_label",
                message: format!("ligne {line_no} : libellé manquant"),
            });
            continue;
        }
        let amount = match parse_signed_amount(&fields[amount_col], line_no) {
            Ok(amount) => amount,
            Err(error) => {
                errors.push(error);
                continue;
            }
        };
        let reference = reference_col
            .and_then(|col| fields.get(col))
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        if let Some(reference) = &reference {
            if !seen_references.insert(reference.clone()) {
                errors.push(CashBookError {
                    line_no,
                    code: "duplicate_reference",
                    message: format!(
                        "ligne {line_no} : référence « {reference} » déjà présente dans le fichier"
                    ),
                });
                continue;
            }
        }
        match total.checked_add(amount) {
            Some(next) => total = next,
            None => {
                errors.push(CashBookError {
                    line_no,
                    code: "amount_overflow",
                    message: format!("ligne {line_no} : total du cahier hors limites i64"),
                });
                continue;
            }
        }
        lines.push(CashBookLine {
            line_no,
            value_date,
            label,
            amount_xof: amount,
            reference,
        });
    }
    if lines.is_empty() && errors.is_empty() {
        errors.push(CashBookError {
            line_no: 1,
            code: "empty_cash_book",
            message: "cahier vide : aucune ligne de mouvement".to_owned(),
        });
    }
    CashBookPreview {
        lines,
        errors,
        total_xof: total,
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CashBookImportRequest {
    csv: String,
}

async fn existing_references(
    pool: &AnyPool,
    tenant_id: &str,
    register_id: &str,
    preview: &CashBookPreview,
) -> Result<HashSet<String>, ApiError> {
    let references: Vec<String> = preview
        .lines
        .iter()
        .filter_map(|line| line.reference.clone())
        .collect();
    if references.is_empty() {
        return Ok(HashSet::new());
    }
    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT bank_ref FROM statement_lines \
         WHERE tenant_id = $1 AND financial_account_id = $2 AND bank_ref IS NOT NULL",
    )
    .bind(tenant_id)
    .bind(register_id)
    .fetch_all(pool)
    .await?;
    let existing: HashSet<String> = rows.into_iter().collect();
    Ok(references
        .into_iter()
        .filter(|reference| existing.contains(reference))
        .collect())
}

/// `POST /tenants/{id}/cash-registers/{register_id}/book/preview`
/// (scope hitl) : analyse du CSV, lignes acceptées et refusées
/// numérotées, total, doublons de référence. N'écrit rien.
pub(crate) async fn preview_cash_book(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, register_id)): Path<(String, String)>,
    Json(request): Json<CashBookImportRequest>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let register = register_row(&state.pool, &tenant_id, &register_id)
        .await?
        .ok_or_else(register_not_found)?;
    let preview = analyze_cash_book_csv(&request.csv);
    let duplicates = existing_references(&state.pool, &tenant_id, &register_id, &preview).await?;
    let mut body = preview.to_json(&duplicates);
    body["tenant_id"] = json!(tenant_id);
    body["cash_register_id"] = json!(register.id);
    Ok(Json(body))
}

/// `POST /tenants/{id}/cash-registers/{register_id}/book` (scope
/// hitl, audit `CASH_BOOK_IMPORTED`) : document source + lignes +
/// suggestions du moteur existant, tout-ou-rien.
pub(crate) async fn import_cash_book(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, register_id)): Path<(String, String)>,
    Json(request): Json<CashBookImportRequest>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let preview = analyze_cash_book_csv(&request.csv);
    let sha256 = format!("{:x}", Sha256::digest(request.csv.as_bytes()));
    let mut tx = state.pool.begin().await?;
    fiscal_identity::lock_tenant_third_parties(&mut tx, &tenant_id).await?;
    let register = register_row_tx(&mut tx, &tenant_id, &register_id)
        .await?
        .ok_or_else(register_not_found)?;
    if !register.is_active {
        return Err(named_conflict(
            "cash_register_inactive",
            format!(
                "cash_register_inactive: la caisse {} est inactive, import refusé",
                register.label
            ),
        ));
    }
    if !preview.is_valid() {
        let mut detail = preview.to_json(&HashSet::new());
        detail["code"] = json!("cash_book_invalid");
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "cash_book_invalid: import du cahier refusé, aucune ligne importée",
        )
        .with_detail(detail));
    }
    let same_file: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM source_documents WHERE tenant_id = $1 AND sha256 = $2",
    )
    .bind(&tenant_id)
    .bind(&sha256)
    .fetch_one(&mut *tx)
    .await?;
    if same_file > 0 {
        return Err(named_conflict(
            "cash_book_already_imported",
            "cash_book_already_imported: ce fichier de cahier a déjà été importé dans ce dossier"
                .to_owned(),
        ));
    }
    for line in &preview.lines {
        if let Some(reference) = &line.reference {
            let exists: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM statement_lines \
                 WHERE financial_account_id = $1 AND bank_ref = $2",
            )
            .bind(&register_id)
            .bind(reference)
            .fetch_one(&mut *tx)
            .await?;
            if exists > 0 {
                return Err(named_bad(
                    "cash_book_duplicate_reference",
                    format!(
                        "cash_book_duplicate_reference: ligne {} : référence « {reference} » déjà présente sur cette caisse",
                        line.line_no
                    ),
                ));
            }
        }
    }
    // Verrous de date des mouvements, comme toute ligne de relevé.
    let mut checked_dates: HashSet<&str> = HashSet::new();
    for line in &preview.lines {
        if checked_dates.insert(line.value_date.as_str()) {
            periods::ensure_period_open_tx(&mut tx, &tenant_id, &line.value_date).await?;
            fiscal_years::ensure_entry_date_allowed_tx(&mut tx, &tenant_id, &line.value_date)
                .await?;
        }
    }
    let document_id = Uuid::new_v4().to_string();
    let now = ingestion::now_iso();
    sqlx::query(
        "INSERT INTO source_documents \
         (id, tenant_id, channel, storage_uri, sha256, mime_type, received_at, \
          doc_type, triage_status, complexity, mm_operator) \
         VALUES ($1, $2, 'UPLOAD', $3, $4, 'text/csv', $5, NULL, 'ACCEPTED', NULL, NULL)",
    )
    .bind(&document_id)
    .bind(&tenant_id)
    .bind(format!("internal://cash-book/{document_id}"))
    .bind(&sha256)
    .bind(&now)
    .execute(&mut *tx)
    .await?;
    for (index, line) in preview.lines.iter().enumerate() {
        sqlx::query(
            "INSERT INTO statement_lines \
             (id, tenant_id, financial_account_id, document_id, line_no, value_date, \
              label, amount_xof, balance_after_xof, counterparty, bank_ref, is_fee, \
              match_status, matched_entry_id, created_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, NULL, NULL, $9, 0, \
                     'UNMATCHED', NULL, $10)",
        )
        .bind(Uuid::new_v4().to_string())
        .bind(&tenant_id)
        .bind(&register_id)
        .bind(&document_id)
        .bind(i32::try_from(index + 1).map_err(|_| ApiError::internal())?)
        .bind(&line.value_date)
        .bind(&line.label)
        .bind(line.amount_xof)
        .bind(&line.reference)
        .bind(&now)
        .execute(&mut *tx)
        .await?;
    }
    let suggestions =
        reconciliation::generate_for_document_tx(&mut tx, &tenant_id, &document_id, &now)
            .await
            .map_err(|_| ApiError::internal())?;
    write_audit(
        &mut tx,
        &principal,
        "CASH_BOOK_IMPORTED",
        "CASH_REGISTER",
        &register_id,
        json!({
            "document_id": document_id,
            "line_count": preview.lines.len(),
            "total_xof": preview.total_xof.to_string(),
            "suggestions_generated": suggestions,
        }),
    )
    .await?;
    tx.commit().await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "tenant_id": tenant_id,
            "cash_register_id": register_id,
            "document_id": document_id,
            "line_count": preview.lines.len(),
            "total_xof": preview.total_xof.to_string(),
            "suggestions_generated": suggestions,
        })),
    ))
}

// ---------------------------------------------------------------------------
// Arrêtés de caisse et régularisation d'écart
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct CountRow {
    id: String,
    count_date: String,
    counted_xof: i64,
    theoretical_xof: i64,
    variance_xof: i64,
    note: Option<String>,
    variance_entry_id: Option<String>,
    variance_entry_status: Option<String>,
    variance_posted_at: Option<String>,
    created_at: String,
    created_by: String,
    created_note_json: String,
    document_ids: Vec<String>,
}

impl CountRow {
    fn to_json(&self) -> Value {
        let warnings = serde_json::from_str::<Value>(&self.created_note_json)
            .ok()
            .and_then(|value| value.get("warnings").cloned())
            .unwrap_or_else(|| json!([]));
        json!({
            "id": self.id,
            "count_date": self.count_date,
            "counted_xof": self.counted_xof.to_string(),
            "theoretical_xof": self.theoretical_xof.to_string(),
            "variance_xof": self.variance_xof.to_string(),
            "note": self.note,
            "variance_entry_id": self.variance_entry_id,
            "variance_entry_status": self.variance_entry_status,
            "variance_posted_at": self.variance_posted_at,
            "created_at": self.created_at,
            "created_by": self.created_by,
            "warnings": warnings,
            "document_ids": self.document_ids,
        })
    }
}

async fn count_rows_tx(
    tx: &mut Transaction<'_, Any>,
    tenant_id: &str,
    register_id: &str,
    count_id: Option<&str>,
) -> Result<Vec<CountRow>, ApiError> {
    let rows = sqlx::query(
        "SELECT c.id, c.count_date, c.counted_xof, c.theoretical_xof, c.variance_xof, \
                c.note, c.variance_entry_id, e.status AS variance_entry_status, \
                c.variance_posted_at, c.created_at, c.created_by, c.created_note_json \
         FROM cash_counts c \
         LEFT JOIN journal_entries e \
           ON e.id = c.variance_entry_id AND e.tenant_id = c.tenant_id \
         WHERE c.tenant_id = $1 AND c.financial_account_id = $2 \
           AND ($3 IS NULL OR c.id = $3) \
         ORDER BY c.count_date, c.created_at, c.id",
    )
    .bind(tenant_id)
    .bind(register_id)
    .bind(count_id)
    .fetch_all(&mut **tx)
    .await?;
    let mut counts = Vec::with_capacity(rows.len());
    for row in &rows {
        let id: String = row.try_get("id")?;
        let document_ids: Vec<String> = sqlx::query_scalar(
            "SELECT document_id FROM cash_count_documents \
             WHERE count_id = $1 ORDER BY position",
        )
        .bind(&id)
        .fetch_all(&mut **tx)
        .await?;
        counts.push(CountRow {
            id,
            count_date: row.try_get("count_date")?,
            counted_xof: row.try_get("counted_xof")?,
            theoretical_xof: row.try_get("theoretical_xof")?,
            variance_xof: row.try_get("variance_xof")?,
            note: row.try_get("note")?,
            variance_entry_id: row.try_get("variance_entry_id")?,
            variance_entry_status: row.try_get("variance_entry_status")?,
            variance_posted_at: row.try_get("variance_posted_at")?,
            created_at: row.try_get("created_at")?,
            created_by: row.try_get("created_by")?,
            created_note_json: row.try_get("created_note_json")?,
            document_ids,
        });
    }
    Ok(counts)
}

async fn count_row_tx(
    tx: &mut Transaction<'_, Any>,
    tenant_id: &str,
    register_id: &str,
    count_id: &str,
) -> Result<Option<CountRow>, ApiError> {
    Ok(count_rows_tx(tx, tenant_id, register_id, Some(count_id))
        .await?
        .into_iter()
        .next())
}

/// `GET /tenants/{id}/cash-registers/{register_id}/counts` (read).
pub(crate) async fn list_cash_counts(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, register_id)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let mut tx = state.pool.begin().await?;
    register_row_tx(&mut tx, &tenant_id, &register_id)
        .await?
        .ok_or_else(register_not_found)?;
    let counts = count_rows_tx(&mut tx, &tenant_id, &register_id, None).await?;
    tx.rollback().await?;
    Ok(Json(json!({
        "tenant_id": tenant_id,
        "cash_register_id": register_id,
        "counts": counts.iter().map(CountRow::to_json).collect::<Vec<_>>(),
    })))
}

fn de_xof<'de, D>(deserializer: D) -> Result<i64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    match value {
        Value::String(text) => text
            .parse::<i64>()
            .map_err(|_| serde::de::Error::custom("invalid XOF amount string")),
        Value::Number(number) => number
            .as_i64()
            .ok_or_else(|| serde::de::Error::custom("XOF amount must be an integer")),
        _ => Err(serde::de::Error::custom(
            "XOF amount must be a string or an integer",
        )),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateCashCountRequest {
    count_date: String,
    #[serde(deserialize_with = "de_xof")]
    counted_xof: i64,
    #[serde(default)]
    note: Option<String>,
    #[serde(default)]
    document_ids: Vec<String>,
    #[serde(default)]
    acknowledge_unmatched: bool,
}

/// `POST /tenants/{id}/cash-registers/{register_id}/counts` (scope
/// hitl, audit `CASH_COUNT_RECORDED`) : arrêté immuable, 409 si mois
/// clos ou hors exercice, avertissement lignes non rapprochées tracé.
pub(crate) async fn create_cash_count(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, register_id)): Path<(String, String)>,
    Json(request): Json<CreateCashCountRequest>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let count_date = trimmed(&request.count_date);
    if !valid_report_date(&count_date) {
        return Err(named_bad(
            "cash_count_invalid_date",
            format!("cash_count_invalid_date: date « {count_date} » invalide (YYYY-MM-DD)"),
        ));
    }
    if request.counted_xof < 0 {
        return Err(named_bad(
            "cash_count_negative_counted",
            "cash_count_negative_counted: le comptant compté ne peut pas être négatif".to_owned(),
        ));
    }
    let mut document_ids: Vec<String> = Vec::new();
    for document_id in &request.document_ids {
        let document_id = trimmed(document_id);
        if document_id.is_empty() {
            return Err(named_bad(
                "cash_count_document_invalid",
                "cash_count_document_invalid: identifiant de justificatif vide".to_owned(),
            ));
        }
        if !document_ids.contains(&document_id) {
            document_ids.push(document_id);
        }
    }
    let mut tx = state.pool.begin().await?;
    fiscal_identity::lock_tenant_third_parties(&mut tx, &tenant_id).await?;
    let register = register_row_tx(&mut tx, &tenant_id, &register_id)
        .await?
        .ok_or_else(register_not_found)?;
    periods::ensure_period_open_tx(&mut tx, &tenant_id, &count_date).await?;
    fiscal_years::ensure_entry_date_allowed_tx(&mut tx, &tenant_id, &count_date).await?;
    for document_id in &document_ids {
        let exists: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM source_documents WHERE tenant_id = $1 AND id = $2",
        )
        .bind(&tenant_id)
        .bind(document_id)
        .fetch_one(&mut *tx)
        .await?;
        if exists != 1 {
            return Err(named_bad(
                "cash_count_document_not_in_tenant",
                format!(
                    "cash_count_document_not_in_tenant: justificatif {document_id} absent de ce dossier"
                ),
            ));
        }
    }
    let theoretical = theoretical_xof_tx(
        &mut tx,
        &tenant_id,
        &register.ledger_account_code,
        Some(&count_date),
    )
    .await?;
    let variance = request
        .counted_xof
        .checked_sub(theoretical)
        .ok_or_else(|| {
            named_bad(
                "cash_count_variance_overflow",
                "cash_count_variance_overflow: écart hors limites i64".to_owned(),
            )
        })?;
    let unmatched: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM statement_lines \
         WHERE tenant_id = $1 AND financial_account_id = $2 \
           AND match_status IN ('UNMATCHED', 'SUGGESTED') AND value_date <= $3",
    )
    .bind(&tenant_id)
    .bind(&register_id)
    .bind(&count_date)
    .fetch_one(&mut *tx)
    .await?;
    let warnings = if unmatched > 0 {
        json!([{
            "code": "unmatched_cash_book_lines",
            "count": unmatched,
            "as_of": count_date,
            "acknowledged": request.acknowledge_unmatched,
        }])
    } else {
        json!([])
    };
    let count_id = Uuid::new_v4().to_string();
    let now = ingestion::now_iso();
    let note = request
        .note
        .as_deref()
        .map(trimmed)
        .filter(|note| !note.is_empty());
    sqlx::query(
        "INSERT INTO cash_counts \
         (id, tenant_id, financial_account_id, count_date, counted_xof, \
          theoretical_xof, variance_xof, note, variance_entry_id, \
          variance_posted_at, created_at, created_by, created_note_json) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, NULL, NULL, $9, $10, $11)",
    )
    .bind(&count_id)
    .bind(&tenant_id)
    .bind(&register_id)
    .bind(&count_date)
    .bind(request.counted_xof)
    .bind(theoretical)
    .bind(variance)
    .bind(&note)
    .bind(&now)
    .bind(&principal.actor_id)
    .bind(json!({ "warnings": warnings }).to_string())
    .execute(&mut *tx)
    .await?;
    for (index, document_id) in document_ids.iter().enumerate() {
        sqlx::query(
            "INSERT INTO cash_count_documents (count_id, document_id, position) \
             VALUES ($1, $2, $3)",
        )
        .bind(&count_id)
        .bind(document_id)
        .bind(i32::try_from(index + 1).map_err(|_| ApiError::internal())?)
        .execute(&mut *tx)
        .await?;
    }
    write_audit(
        &mut tx,
        &principal,
        "CASH_COUNT_RECORDED",
        "CASH_COUNT",
        &count_id,
        json!({
            "cash_register_id": register_id,
            "count_date": count_date,
            "counted_xof": request.counted_xof.to_string(),
            "theoretical_xof": theoretical.to_string(),
            "variance_xof": variance.to_string(),
            "unmatched_line_count": unmatched,
            "acknowledge_unmatched": request.acknowledge_unmatched,
            "document_ids": document_ids,
        }),
    )
    .await?;
    let count = count_row_tx(&mut tx, &tenant_id, &register_id, &count_id)
        .await?
        .ok_or_else(ApiError::internal)?;
    tx.commit().await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "tenant_id": tenant_id,
            "cash_register_id": register_id,
            "count": count.to_json(),
        })),
    ))
}

/// Lignes du brouillon d'écart : manque (écart négatif) débit du
/// compte de manque, crédit du 57x ; excédent inverse. Fonction pure.
fn variance_lines(
    register: &RegisterRow,
    variance_xof: i64,
) -> Result<Vec<CorrectionLine>, ApiError> {
    if variance_xof == 0 {
        return Err(named_bad(
            "cash_variance_zero",
            "cash_variance_zero: écart nul, aucune régularisation à proposer".to_owned(),
        ));
    }
    let (Some(shortage), Some(overage)) = (
        register.cash_shortage_account_code.as_deref(),
        register.cash_overage_account_code.as_deref(),
    ) else {
        return Err(named_bad(
            "cash_variance_accounts_not_configured",
            "cash_variance_accounts_not_configured: comptes d'écart (manque et excédent) non configurés sur cette caisse, aucun brouillon proposé".to_owned(),
        ));
    };
    let amount = variance_xof.checked_abs().ok_or_else(|| {
        named_bad(
            "cash_count_variance_overflow",
            "cash_count_variance_overflow: écart hors limites i64".to_owned(),
        )
    })?;
    let line = |account: &str, debit: i64, credit: i64, role: &str, label: &str| CorrectionLine {
        account_code: account.to_owned(),
        debit,
        credit,
        line_role: role.to_owned(),
        third_party_id: None,
        label: Some(label.to_owned()),
        tax_rule_id: None,
    };
    if variance_xof < 0 {
        Ok(vec![
            line(shortage, amount, 0, "OTHER", "Écart de caisse (manque)"),
            line(
                &register.ledger_account_code,
                0,
                amount,
                "PRINCIPAL",
                "Écart de caisse (manque)",
            ),
        ])
    } else {
        Ok(vec![
            line(
                &register.ledger_account_code,
                amount,
                0,
                "PRINCIPAL",
                "Écart de caisse (excédent)",
            ),
            line(overage, 0, amount, "OTHER", "Écart de caisse (excédent)"),
        ])
    }
}

/// `POST .../counts/{count_id}/variance` (scope hitl, audit
/// `CASH_VARIANCE_DRAFTED`) : brouillon équilibré sur le journal de
/// caisse, jamais comptabilisé d'office.
pub(crate) async fn draft_cash_variance(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, register_id, count_id)): Path<(String, String, String)>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let mut tx = state.pool.begin().await?;
    fiscal_identity::lock_tenant_third_parties(&mut tx, &tenant_id).await?;
    let register = register_row_tx(&mut tx, &tenant_id, &register_id)
        .await?
        .ok_or_else(register_not_found)?;
    let count = count_row_tx(&mut tx, &tenant_id, &register_id, &count_id)
        .await?
        .ok_or_else(count_not_found)?;
    if let Some(entry_id) = &count.variance_entry_id {
        return Err(named_conflict(
            "cash_variance_already_drafted",
            format!(
                "cash_variance_already_drafted: l'arrêté {} porte déjà la régularisation {entry_id} ({})",
                count.id,
                count.variance_entry_status.as_deref().unwrap_or("?")
            ),
        ));
    }
    let lines = variance_lines(&register, count.variance_xof)?;
    periods::ensure_period_open_tx(&mut tx, &tenant_id, &count.count_date).await?;
    fiscal_years::ensure_entry_date_allowed_tx(&mut tx, &tenant_id, &count.count_date).await?;
    validate_lines(&lines)?;
    validate_accounts(&mut tx, &tenant_id, &lines).await?;
    let entry_id = Uuid::new_v4().to_string();
    let description = format!(
        "Régularisation d'écart de caisse — {} du {}",
        register.label, count.count_date
    );
    sqlx::query(
        "INSERT INTO journal_entries \
         (id, tenant_id, journal_code, entry_date, description, status, document_id, \
          extraction_id, reverses_entry_id, confidence_bp, tax_context_json, \
          created_at, posted_at) \
         VALUES ($1, $2, $3, $4, $5, 'DRAFT', NULL, NULL, NULL, NULL, $6, \
                 CAST(CURRENT_TIMESTAMP AS TEXT), NULL)",
    )
    .bind(&entry_id)
    .bind(&tenant_id)
    .bind(&register.journal_code)
    .bind(&count.count_date)
    .bind(&description)
    .bind(
        json!({
            "cash_variance": {
                "cash_register_id": register_id,
                "cash_count_id": count_id,
                "variance_xof": count.variance_xof.to_string(),
            }
        })
        .to_string(),
    )
    .execute(&mut *tx)
    .await?;
    insert_lines(&mut tx, &tenant_id, &entry_id, &lines).await?;
    let updated = sqlx::query(
        "UPDATE cash_counts SET variance_entry_id = $1 \
         WHERE tenant_id = $2 AND id = $3 AND variance_entry_id IS NULL",
    )
    .bind(&entry_id)
    .bind(&tenant_id)
    .bind(&count_id)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(named_conflict(
            "cash_variance_already_drafted",
            "cash_variance_already_drafted: régularisation déjà posée sur cet arrêté".to_owned(),
        ));
    }
    write_audit(
        &mut tx,
        &principal,
        "CASH_VARIANCE_DRAFTED",
        "CASH_COUNT",
        &count_id,
        json!({
            "cash_register_id": register_id,
            "entry_id": entry_id,
            "variance_xof": count.variance_xof.to_string(),
            "journal_code": register.journal_code,
        }),
    )
    .await?;
    let count = count_row_tx(&mut tx, &tenant_id, &register_id, &count_id)
        .await?
        .ok_or_else(ApiError::internal)?;
    tx.commit().await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "tenant_id": tenant_id,
            "cash_register_id": register_id,
            "count": count.to_json(),
            "entry_id": entry_id,
            "status": "DRAFT",
        })),
    ))
}

/// `POST .../counts/{count_id}/variance/post` (scope hitl, audit
/// `CASH_VARIANCE_POSTED`) : comptabilisation explicite, 409 en
/// double envoi et sur mois clos.
pub(crate) async fn post_cash_variance(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, register_id, count_id)): Path<(String, String, String)>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let mut tx = state.pool.begin().await?;
    fiscal_identity::lock_tenant_third_parties(&mut tx, &tenant_id).await?;
    register_row_tx(&mut tx, &tenant_id, &register_id)
        .await?
        .ok_or_else(register_not_found)?;
    let count = count_row_tx(&mut tx, &tenant_id, &register_id, &count_id)
        .await?
        .ok_or_else(count_not_found)?;
    let Some(entry_id) = count.variance_entry_id.clone() else {
        return Err(named_conflict(
            "cash_variance_draft_missing",
            "cash_variance_draft_missing: aucun brouillon d'écart à comptabiliser pour cet arrêté"
                .to_owned(),
        ));
    };
    if count.variance_posted_at.is_some()
        || count.variance_entry_status.as_deref() == Some("POSTED")
    {
        return Err(named_conflict(
            "cash_variance_already_posted",
            format!(
                "cash_variance_already_posted: la régularisation {entry_id} est déjà comptabilisée"
            ),
        ));
    }
    if count.variance_entry_status.as_deref() != Some("DRAFT") {
        return Err(named_conflict(
            "cash_variance_not_draft",
            format!(
                "cash_variance_not_draft: la régularisation {entry_id} est en statut {}, comptabilisation refusée",
                count.variance_entry_status.as_deref().unwrap_or("?")
            ),
        ));
    }
    periods::ensure_period_open_tx(&mut tx, &tenant_id, &count.count_date).await?;
    fiscal_years::ensure_entry_date_allowed_tx(&mut tx, &tenant_id, &count.count_date).await?;
    let updated = sqlx::query(
        "UPDATE journal_entries \
         SET status = 'POSTED', posted_at = CAST(CURRENT_TIMESTAMP AS TEXT) \
         WHERE tenant_id = $1 AND id = $2 AND status = 'DRAFT'",
    )
    .bind(&tenant_id)
    .bind(&entry_id)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(named_conflict(
            "cash_variance_already_posted",
            "cash_variance_already_posted: régularisation déjà comptabilisée".to_owned(),
        ));
    }
    let now = ingestion::now_iso();
    reconciliation::recalculate_for_posted_entry_tx(&mut tx, &tenant_id, &entry_id, &now)
        .await
        .map_err(|_| ApiError::internal())?;
    sqlx::query(
        "UPDATE cash_counts SET variance_posted_at = $1 \
         WHERE tenant_id = $2 AND id = $3 AND variance_posted_at IS NULL",
    )
    .bind(&now)
    .bind(&tenant_id)
    .bind(&count_id)
    .execute(&mut *tx)
    .await?;
    write_audit(
        &mut tx,
        &principal,
        "CASH_VARIANCE_POSTED",
        "CASH_COUNT",
        &count_id,
        json!({
            "cash_register_id": register_id,
            "entry_id": entry_id,
            "variance_xof": count.variance_xof.to_string(),
        }),
    )
    .await?;
    let count = count_row_tx(&mut tx, &tenant_id, &register_id, &count_id)
        .await?
        .ok_or_else(ApiError::internal)?;
    tx.commit().await?;
    Ok(Json(json!({
        "tenant_id": tenant_id,
        "cash_register_id": register_id,
        "count": count.to_json(),
        "entry_id": entry_id,
        "status": "POSTED",
    })))
}

fn csv_escape(value: &str) -> String {
    if value.contains([';', '"', '\n', '\r']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_owned()
    }
}

/// `GET /tenants/{id}/cash-registers/{register_id}/counts.csv`
/// (scope read) : arrêtés en CSV, mêmes chiffres que l'écran.
pub(crate) async fn cash_counts_csv(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, register_id)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let mut tx = state.pool.begin().await?;
    register_row_tx(&mut tx, &tenant_id, &register_id)
        .await?
        .ok_or_else(register_not_found)?;
    let counts = count_rows_tx(&mut tx, &tenant_id, &register_id, None).await?;
    tx.rollback().await?;
    let mut body = String::from(
        "date;compte_xof;theorique_xof;ecart_xof;note;regularisation;comptabilisee_le\n",
    );
    for count in &counts {
        body.push_str(&format!(
            "{};{};{};{};{};{};{}\n",
            count.count_date,
            count.counted_xof,
            count.theoretical_xof,
            count.variance_xof,
            csv_escape(count.note.as_deref().unwrap_or("")),
            count.variance_entry_id.as_deref().unwrap_or(""),
            count.variance_posted_at.as_deref().unwrap_or(""),
        ));
    }
    Ok((
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"arretes-caisse.csv\"",
            ),
        ],
        body,
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn register(shortage: Option<&str>, overage: Option<&str>) -> RegisterRow {
        RegisterRow {
            id: "reg-1".into(),
            label: "Caisse siège".into(),
            ledger_account_code: "571".into(),
            journal_code: "CA".into(),
            is_active: true,
            cash_shortage_account_code: shortage.map(str::to_owned),
            cash_overage_account_code: overage.map(str::to_owned),
            created_at: String::new(),
        }
    }

    #[test]
    fn csv_semicolon_header_bom_and_signed_amounts() {
        let preview = analyze_cash_book_csv(
            "\u{feff}date;libellé;montant;référence\r\n2026-12-01;Vente comptant;15000;R1\r\n\r\n2026-12-02;Achat fournitures;-4500;R2\r\n",
        );
        assert!(preview.is_valid(), "{:?}", preview.errors);
        assert_eq!(preview.lines.len(), 2);
        assert_eq!(preview.total_xof, 10_500);
        assert_eq!(preview.lines[0].reference.as_deref(), Some("R1"));
        assert_eq!(preview.lines[1].amount_xof, -4_500);
    }

    #[test]
    fn csv_comma_without_header_and_quoted_label() {
        let preview = analyze_cash_book_csv(
            "2026-12-01,\"Vente, comptant\",+2000\n2026-12-02,Sortie,-500,REF-9\n",
        );
        assert!(preview.is_valid(), "{:?}", preview.errors);
        assert_eq!(preview.lines[0].label, "Vente, comptant");
        assert_eq!(preview.total_xof, 1_500);
    }

    #[test]
    fn csv_refusals_are_numbered() {
        let preview = analyze_cash_book_csv(
            "date;libelle;montant;reference\n2026-02-30;Date fausse;100;A\n2026-12-01;Nul;0;B\n2026-12-01;Decimal;10.5;C\n2026-12-01;Milliers;1 000;D\n2026-12-01;Ok;100;E\n2026-12-02;Doublon;200;E\nligne;mal;formee;extra;champ\n",
        );
        assert!(!preview.is_valid());
        let codes: Vec<(usize, &str)> = preview
            .errors
            .iter()
            .map(|error| (error.line_no, error.code))
            .collect();
        assert_eq!(
            codes,
            vec![
                (2, "invalid_date"),
                (3, "zero_amount"),
                (4, "invalid_amount"),
                (5, "invalid_amount"),
                (7, "duplicate_reference"),
                (8, "malformed_line"),
            ]
        );
        assert_eq!(preview.lines.len(), 1);
    }

    #[test]
    fn variance_lines_shortage_overage_and_refusals() {
        let configured = register(Some("658"), Some("758"));
        let shortage = variance_lines(&configured, -3_000).expect("manque");
        assert_eq!(shortage[0].account_code, "658");
        assert_eq!(shortage[0].debit, 3_000);
        assert_eq!(shortage[1].account_code, "571");
        assert_eq!(shortage[1].credit, 3_000);
        assert_eq!(shortage[1].line_role, "PRINCIPAL");
        let overage = variance_lines(&configured, 2_500).expect("excédent");
        assert_eq!(overage[0].account_code, "571");
        assert_eq!(overage[0].debit, 2_500);
        assert_eq!(overage[1].account_code, "758");
        assert_eq!(overage[1].credit, 2_500);
        assert!(variance_lines(&configured, 0).is_err());
        assert!(variance_lines(&register(None, None), -100).is_err());
        assert!(variance_lines(&register(Some("658"), None), 100).is_err());
    }

    #[test]
    fn register_values_validation() {
        assert!(validate_register_values("Caisse", "571", &None, &None).is_ok());
        assert!(validate_register_values("", "571", &None, &None).is_err());
        assert!(validate_register_values("Caisse", "521", &None, &None).is_err());
        assert!(validate_register_values("Caisse", "571", &Some("571".into()), &None).is_err());
    }
}
