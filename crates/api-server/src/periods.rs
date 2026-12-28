//! Clôture du mois (#196) : verrouillage de période, contrôles et
//! paquet du mois.
//!
//! Granularité : le mois (`YYYY-MM`), bornes inclusives du premier
//! au dernier jour. Un mois sans ligne `accounting_periods` est
//! ouvert ; la ligne naît à la première clôture. Le verrou est
//! applicatif : toute écriture *datée* dans un mois clos est
//! refusée (409 `period_closed`, mois nommé) à la création, à
//! l'approbation/correction HITL (date de l'écriture produite), à
//! l'extourne (date produite : le jour courant, donc un mois clos
//! passé reste extournable) et au rapprochement (`value_date` de
//! la ligne). Aucune figure figée : les états d'un mois clos se
//! recalculent à l'identique avant et après clôture.
//!
//! Contrôles bloquants : pièces HITL ouvertes et écritures non
//! comptabilisées (`DRAFT`, `PENDING_HITL`) datées dans le mois.
//! Avertissements à acquitter explicitement : lignes de relevé non
//! rapprochées, absence d'écriture d'ouverture (journal `OPENING`),
//! mappings TVA non vérifiés du pack, situation TVA du dossier non
//! déclarée (le champ M1 n'existe pas encore dans ce périmètre :
//! le contrôle est donc toujours signalé, jamais deviné).

use crate::{
    authenticate, bad_request, ingestion, load_tenant_ledger_settings, require_tenant_path,
    valid_report_date, vat_report_roles, vat_role_name, write_audit, ApiError, ApiScope, AppState,
};
use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    Json,
};
use core_accounting::country_pack::{CountryPackResolver, VatMappingRole};
use core_accounting::CountryCode;
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::{Any, AnyPool, Row, Transaction};
use std::collections::BTreeMap;
use uuid::Uuid;

// ---------------------------------------------------------------------------
// Mois : bornes et validation (fonctions pures, testées unitairement)
// ---------------------------------------------------------------------------

/// Dernier jour du mois (février bissextile compris).
pub(crate) fn days_in_month(year: i64, month: i64) -> Option<i64> {
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => Some(31),
        4 | 6 | 9 | 11 => Some(30),
        2 if leap => Some(29),
        2 => Some(28),
        _ => None,
    }
}

/// `YYYY-MM` strict -> (premier jour, dernier jour) inclusifs.
pub(crate) fn period_bounds(period: &str) -> Option<(String, String)> {
    let bytes = period.as_bytes();
    if bytes.len() != 7 || bytes[4] != b'-' {
        return None;
    }
    let year: i64 = period.get(0..4)?.parse().ok()?;
    let month: i64 = period.get(5..7)?.parse().ok()?;
    if !(1..=9999).contains(&year) {
        return None;
    }
    let last = days_in_month(year, month)?;
    Some((format!("{period}-01"), format!("{period}-{last:02}")))
}

/// Mois suivant (`2026-12` -> `2027-01`), `None` si invalide.
pub(crate) fn next_period(period: &str) -> Option<String> {
    period_bounds(period)?;
    let year: i64 = period.get(0..4)?.parse().ok()?;
    let month: i64 = period.get(5..7)?.parse().ok()?;
    if month == 12 {
        Some(format!("{:04}-01", year + 1))
    } else {
        Some(format!("{year:04}-{:02}", month + 1))
    }
}

/// Mois d'une date `YYYY-MM-DD` valide, sinon `None`.
pub(crate) fn period_of_date(date: &str) -> Option<String> {
    if valid_report_date(date) {
        date.get(0..7).map(str::to_owned)
    } else {
        None
    }
}

fn parse_period(period: &str) -> Result<(String, String), ApiError> {
    period_bounds(period).ok_or_else(|| bad_request("invalid period: expected YYYY-MM"))
}

/// Borne de liste : `YYYY-MM` ou `YYYY-MM-DD` (mois retenu).
fn parse_period_bound(value: &str) -> Result<String, ApiError> {
    if period_bounds(value).is_some() {
        return Ok(value.to_owned());
    }
    period_of_date(value)
        .ok_or_else(|| bad_request("invalid from/to: expected YYYY-MM or YYYY-MM-DD"))
}

// ---------------------------------------------------------------------------
// Garde de verrouillage
// ---------------------------------------------------------------------------

fn period_closed_error(period: &str) -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        format!("period_closed: le mois {period} est clôturé"),
    )
    .with_detail(json!({ "code": "period_closed", "period": period }))
}

/// Même garde dans une transaction (routes d'écriture) : la lecture
/// voit l'état transactionnel, le refus annule toute écriture.
pub(crate) async fn ensure_period_open_tx(
    tx: &mut Transaction<'_, Any>,
    tenant_id: &str,
    date: &str,
) -> Result<(), ApiError> {
    let Some(period) = period_of_date(date) else {
        return Ok(());
    };
    let status: Option<String> = sqlx::query_scalar(
        "SELECT status FROM accounting_periods WHERE tenant_id = $1 AND period_key = $2",
    )
    .bind(tenant_id)
    .bind(&period)
    .fetch_optional(&mut **tx)
    .await?;
    if status.as_deref() == Some("CLOSED") {
        return Err(period_closed_error(&period));
    }
    Ok(())
}

/// Garde rapprochement : `value_date` de la ligne de relevé.
pub(crate) async fn ensure_statement_line_period_open(
    tx: &mut Transaction<'_, Any>,
    tenant_id: &str,
    line_id: &str,
) -> Result<(), ApiError> {
    let value_date: Option<String> = sqlx::query_scalar(
        "SELECT value_date FROM statement_lines WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(line_id)
    .fetch_optional(&mut **tx)
    .await?;
    // Ligne absente : la route répondra 404 comme avant.
    if let Some(value_date) = value_date {
        ensure_period_open_tx(tx, tenant_id, &value_date).await?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Contrôles
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PeriodControl {
    pub code: &'static str,
    pub severity: &'static str,
    pub count: i64,
    pub screen: &'static str,
    pub items: Vec<String>,
}

impl PeriodControl {
    fn to_json(&self) -> Value {
        json!({
            "code": self.code,
            "severity": self.severity,
            "count": self.count,
            "screen": self.screen,
            "items": self.items,
        })
    }
    fn is_blocking(&self) -> bool {
        self.severity == "BLOCKING" && self.count > 0
    }
    fn is_warning(&self) -> bool {
        self.severity == "WARNING" && self.count > 0
    }
}

/// Sévérités figées par l'issue #196 (fonction pure testée).
pub(crate) fn control_severity(code: &str) -> Option<&'static str> {
    match code {
        "HITL_OPEN" | "UNPOSTED_ENTRIES" => Some("BLOCKING"),
        "UNMATCHED_STATEMENT_LINES"
        | "NO_OPENING_ENTRY"
        | "UNVERIFIED_VAT_MAPPINGS"
        | "VAT_SITUATION_UNDECLARED" => Some("WARNING"),
        _ => None,
    }
}

/// Avertissements présents non acquittés (fonction pure testée).
pub(crate) fn unacknowledged_warnings(
    controls: &[PeriodControl],
    acknowledged: &[String],
) -> Vec<&'static str> {
    controls
        .iter()
        .filter(|control| control.is_warning())
        .filter(|control| !acknowledged.iter().any(|code| code == control.code))
        .map(|control| control.code)
        .collect()
}

pub(crate) async fn pack_for(
    state: &AppState,
    tenant_id: &str,
) -> Result<
    (
        CountryCode,
        core_accounting::country_pack::ResolvedCountryPack,
    ),
    ApiError,
> {
    let Some(tenant) = load_tenant_ledger_settings(&state.pool, tenant_id).await? else {
        return Err(bad_request("tenant not registered"));
    };
    if tenant.country == CountryCode::Sn && !state.sn_enabled {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "SN tenant out of service: SN disabled by feature flag OHADA_SN_ENABLED",
        ));
    }
    let embedded;
    let resolver = match &state.country_pack_resolver {
        Some(injected) => injected.as_ref(),
        None => {
            embedded = CountryPackResolver::embedded().map_err(|_| ApiError::internal())?;
            embedded
        }
    };
    let pack = resolver
        .explicit_pack(tenant.country)
        .map_err(|_| ApiError::internal())?;
    Ok((tenant.country, pack.clone()))
}

async fn compute_controls(
    state: &AppState,
    tenant_id: &str,
    start: &str,
    end: &str,
) -> Result<Vec<PeriodControl>, ApiError> {
    let hitl_items: Vec<String> = sqlx::query_scalar(
        "SELECT t.id FROM hitl_tasks t \
         JOIN journal_entries e ON e.tenant_id = t.tenant_id AND e.id = t.entry_id \
         WHERE t.tenant_id = $1 AND t.status = 'OPEN' \
           AND e.entry_date >= $2 AND e.entry_date <= $3 \
         ORDER BY e.entry_date, t.id",
    )
    .bind(tenant_id)
    .bind(start)
    .bind(end)
    .fetch_all(&state.pool)
    .await?;
    let unposted_items: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM journal_entries \
         WHERE tenant_id = $1 AND status IN ('DRAFT', 'PENDING_HITL') \
           AND entry_date >= $2 AND entry_date <= $3 \
         ORDER BY entry_date, id",
    )
    .bind(tenant_id)
    .bind(start)
    .bind(end)
    .fetch_all(&state.pool)
    .await?;
    let unmatched_items: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM statement_lines \
         WHERE tenant_id = $1 AND match_status IN ('UNMATCHED', 'SUGGESTED') \
           AND value_date >= $2 AND value_date <= $3 \
         ORDER BY value_date, id",
    )
    .bind(tenant_id)
    .bind(start)
    .bind(end)
    .fetch_all(&state.pool)
    .await?;
    let opening_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM journal_entries e \
         JOIN journal_codes j ON j.tenant_id = e.tenant_id AND j.code = e.journal_code \
         WHERE e.tenant_id = $1 AND e.status = 'POSTED' AND j.kind = 'OPENING'",
    )
    .bind(tenant_id)
    .fetch_one(&state.pool)
    .await?;
    let vat_liable: Option<i32> =
        sqlx::query_scalar("SELECT vat_liable FROM tenants WHERE id = $1")
            .bind(tenant_id)
            .fetch_optional(&state.pool)
            .await?
            .flatten();
    let (_, pack) = pack_for(state, tenant_id).await?;
    let unverified: Vec<String> = pack
        .vat_mapping_book()
        .map(|book| {
            VatMappingRole::REQUIRED
                .iter()
                .filter_map(|role| book.find(*role))
                .filter(|mapping| !mapping.verified)
                .map(|mapping| vat_role_name(mapping.role).to_owned())
                .collect()
        })
        .unwrap_or_default();
    let control = |code: &'static str, screen: &'static str, items: Vec<String>| PeriodControl {
        code,
        severity: control_severity(code).unwrap_or("WARNING"),
        count: i64::try_from(items.len()).unwrap_or(i64::MAX),
        screen,
        items,
    };
    Ok(vec![
        control("HITL_OPEN", "hitl", hitl_items),
        control("UNPOSTED_ENTRIES", "ledger", unposted_items),
        control(
            "UNMATCHED_STATEMENT_LINES",
            "reconciliation",
            unmatched_items,
        ),
        PeriodControl {
            code: "NO_OPENING_ENTRY",
            severity: "WARNING",
            count: i64::from(opening_count == 0),
            screen: "ledger",
            items: Vec::new(),
        },
        control("UNVERIFIED_VAT_MAPPINGS", "reports", unverified),
        // Situation TVA déclarée du dossier (#197, tenants.vat_liable) :
        // NULL = non déclarée, avertissement à acquitter ; 0 ou 1 =
        // déclarée, contrôle absent. Jamais déduite des pièces.
        PeriodControl {
            code: "VAT_SITUATION_UNDECLARED",
            severity: "WARNING",
            count: i64::from(vat_liable.is_none()),
            screen: "settings",
            items: Vec::new(),
        },
    ])
}

// ---------------------------------------------------------------------------
// Lecture des périodes
// ---------------------------------------------------------------------------

struct PeriodRow {
    status: String,
    closed_at: Option<String>,
    closed_by: Option<String>,
    closed_note: Option<String>,
    reopened_at: Option<String>,
    reopened_by: Option<String>,
    reopen_note: Option<String>,
}

async fn period_row(
    pool: &AnyPool,
    tenant_id: &str,
    period: &str,
) -> Result<Option<PeriodRow>, ApiError> {
    let row = sqlx::query(
        "SELECT status, closed_at, closed_by, closed_note, \
                reopened_at, reopened_by, reopen_note \
         FROM accounting_periods WHERE tenant_id = $1 AND period_key = $2",
    )
    .bind(tenant_id)
    .bind(period)
    .fetch_optional(pool)
    .await?;
    match row {
        Some(row) => Ok(Some(PeriodRow {
            status: row.try_get("status")?,
            closed_at: row.try_get("closed_at")?,
            closed_by: row.try_get("closed_by")?,
            closed_note: row.try_get("closed_note")?,
            reopened_at: row.try_get("reopened_at")?,
            reopened_by: row.try_get("reopened_by")?,
            reopen_note: row.try_get("reopen_note")?,
        })),
        None => Ok(None),
    }
}

fn period_json(
    period: &str,
    start: &str,
    end: &str,
    row: Option<&PeriodRow>,
    pending_hitl: i64,
    drafts: i64,
    unposted: i64,
) -> Value {
    json!({
        "period": period,
        "period_start": start,
        "period_end": end,
        "status": row.map(|r| r.status.as_str()).unwrap_or("OPEN"),
        "pending_hitl_count": pending_hitl,
        "draft_count": drafts,
        "unposted_count": unposted,
        "closed_at": row.and_then(|r| r.closed_at.clone()),
        "closed_by": row.and_then(|r| r.closed_by.clone()),
        "closed_note": row.and_then(|r| r.closed_note.clone()),
        "reopened_at": row.and_then(|r| r.reopened_at.clone()),
        "reopened_by": row.and_then(|r| r.reopened_by.clone()),
        "reopen_note": row.and_then(|r| r.reopen_note.clone()),
    })
}

#[derive(Deserialize)]
pub(crate) struct PeriodsQuery {
    from: Option<String>,
    to: Option<String>,
}

/// `GET /tenants/{id}/periods?from&to` (scope read) : mois de la
/// plage (défaut : 12 derniers mois), statut, pièces en attente,
/// brouillons, qui a clôturé et quand.
pub(crate) async fn list_periods(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(tenant_id): Path<String>,
    Query(query): Query<PeriodsQuery>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let current = period_of_date(&ingestion::today_iso()).ok_or_else(ApiError::internal)?;
    let to = match &query.to {
        Some(value) => parse_period_bound(value)?,
        None => current.clone(),
    };
    let from = match &query.from {
        Some(value) => parse_period_bound(value)?,
        None => {
            // 12 mois finissant à `to`.
            let mut cursor = to.clone();
            for _ in 0..11 {
                let year: i64 = cursor[0..4].parse().map_err(|_| ApiError::internal())?;
                let month: i64 = cursor[5..7].parse().map_err(|_| ApiError::internal())?;
                cursor = if month == 1 {
                    format!("{:04}-12", year - 1)
                } else {
                    format!("{year:04}-{:02}", month - 1)
                };
            }
            cursor
        }
    };
    if from > to {
        return Err(bad_request("invalid period range: from must be <= to"));
    }
    let mut months = Vec::new();
    let mut cursor = from.clone();
    loop {
        months.push(cursor.clone());
        if cursor == to {
            break;
        }
        if months.len() >= 120 {
            return Err(bad_request("period range too large: 120 months maximum"));
        }
        cursor = next_period(&cursor).ok_or_else(ApiError::internal)?;
    }
    let (range_start, _) = parse_period(&from)?;
    let (_, range_end) = parse_period(&to)?;
    let rows = sqlx::query(
        "SELECT period_key, status, closed_at, closed_by, closed_note, \
                reopened_at, reopened_by, reopen_note \
         FROM accounting_periods \
         WHERE tenant_id = $1 AND period_key >= $2 AND period_key <= $3",
    )
    .bind(&tenant_id)
    .bind(&from)
    .bind(&to)
    .fetch_all(&state.pool)
    .await?;
    let mut stored: BTreeMap<String, PeriodRow> = BTreeMap::new();
    for row in rows {
        stored.insert(
            row.try_get("period_key")?,
            PeriodRow {
                status: row.try_get("status")?,
                closed_at: row.try_get("closed_at")?,
                closed_by: row.try_get("closed_by")?,
                closed_note: row.try_get("closed_note")?,
                reopened_at: row.try_get("reopened_at")?,
                reopened_by: row.try_get("reopened_by")?,
                reopen_note: row.try_get("reopen_note")?,
            },
        );
    }
    // Compteurs par mois en deux requêtes groupées (jamais N+1).
    let mut pending: BTreeMap<String, i64> = BTreeMap::new();
    for row in sqlx::query(
        "SELECT SUBSTR(e.entry_date, 1, 7) AS period_key, COUNT(*) AS n \
         FROM hitl_tasks t \
         JOIN journal_entries e ON e.tenant_id = t.tenant_id AND e.id = t.entry_id \
         WHERE t.tenant_id = $1 AND t.status = 'OPEN' \
           AND e.entry_date >= $2 AND e.entry_date <= $3 \
         GROUP BY SUBSTR(e.entry_date, 1, 7)",
    )
    .bind(&tenant_id)
    .bind(&range_start)
    .bind(&range_end)
    .fetch_all(&state.pool)
    .await?
    {
        pending.insert(row.try_get("period_key")?, row.try_get("n")?);
    }
    let mut drafts: BTreeMap<String, i64> = BTreeMap::new();
    let mut unposted: BTreeMap<String, i64> = BTreeMap::new();
    for row in sqlx::query(
        "SELECT SUBSTR(entry_date, 1, 7) AS period_key, status, COUNT(*) AS n \
         FROM journal_entries \
         WHERE tenant_id = $1 AND status IN ('DRAFT', 'PENDING_HITL') \
           AND entry_date >= $2 AND entry_date <= $3 \
         GROUP BY SUBSTR(entry_date, 1, 7), status",
    )
    .bind(&tenant_id)
    .bind(&range_start)
    .bind(&range_end)
    .fetch_all(&state.pool)
    .await?
    {
        let key: String = row.try_get("period_key")?;
        let n: i64 = row.try_get("n")?;
        *unposted.entry(key.clone()).or_insert(0) += n;
        if row.try_get::<String, _>("status")? == "DRAFT" {
            *drafts.entry(key).or_insert(0) += n;
        }
    }
    let periods: Vec<Value> = months
        .iter()
        .map(|period| {
            let (start, end) = period_bounds(period).unwrap_or_default();
            period_json(
                period,
                &start,
                &end,
                stored.get(period),
                pending.get(period).copied().unwrap_or(0),
                drafts.get(period).copied().unwrap_or(0),
                unposted.get(period).copied().unwrap_or(0),
            )
        })
        .collect();
    Ok(Json(json!({
        "tenant_id": tenant_id,
        "from": from,
        "to": to,
        "periods": periods,
    })))
}

/// `GET /tenants/{id}/periods/{period}/controls` (scope read).
pub(crate) async fn period_controls(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, period)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let (start, end) = parse_period(&period)?;
    let controls = compute_controls(&state, &tenant_id, &start, &end).await?;
    let row = period_row(&state.pool, &tenant_id, &period).await?;
    Ok(Json(json!({
        "tenant_id": tenant_id,
        "period": period,
        "period_start": start,
        "period_end": end,
        "status": row.as_ref().map(|r| r.status.as_str()).unwrap_or("OPEN"),
        "can_close": !controls.iter().any(PeriodControl::is_blocking)
            && row.as_ref().map(|r| r.status.as_str()) != Some("CLOSED"),
        "controls": controls.iter().map(PeriodControl::to_json).collect::<Vec<_>>(),
    })))
}

// ---------------------------------------------------------------------------
// Clôture / réouverture (scope settings, auditées)
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ClosePeriodRequest {
    #[serde(default)]
    acknowledged_warnings: Vec<String>,
    #[serde(default)]
    note: Option<String>,
}

/// `POST /tenants/{id}/periods/{period}/close` (scope settings) :
/// 409 avec les contrôles bloquants s'il en reste, 400 si un
/// avertissement n'est pas acquitté, audit `PERIOD_CLOSED`.
pub(crate) async fn close_period(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, period)): Path<(String, String)>,
    Json(request): Json<ClosePeriodRequest>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Settings).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let (start, end) = parse_period(&period)?;
    let existing = period_row(&state.pool, &tenant_id, &period).await?;
    if existing.as_ref().map(|r| r.status.as_str()) == Some("CLOSED") {
        return Err(period_closed_error(&period));
    }
    let controls = compute_controls(&state, &tenant_id, &start, &end).await?;
    let blocking: Vec<&PeriodControl> = controls.iter().filter(|c| c.is_blocking()).collect();
    if !blocking.is_empty() {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            format!("period_close_blocked: le mois {period} a des contrôles bloquants"),
        )
        .with_detail(json!({
            "code": "period_close_blocked",
            "period": period,
            "controls": blocking.iter().map(|c| c.to_json()).collect::<Vec<_>>(),
        })));
    }
    let missing = unacknowledged_warnings(&controls, &request.acknowledged_warnings);
    if !missing.is_empty() {
        return Err(
            bad_request(format!("warnings not acknowledged: {}", missing.join(", "))).with_detail(
                json!({
                    "code": "warnings_not_acknowledged",
                    "period": period,
                    "warnings": missing,
                }),
            ),
        );
    }
    let acknowledged: Vec<&str> = controls
        .iter()
        .filter(|c| c.is_warning())
        .map(|c| c.code)
        .collect();
    let warnings_json = serde_json::to_string(&acknowledged).map_err(|_| ApiError::internal())?;
    let note = request
        .note
        .as_deref()
        .map(str::trim)
        .filter(|note| !note.is_empty())
        .map(str::to_owned);
    let mut tx = state.pool.begin().await?;
    // Relecture dans la transaction : une clôture concurrente gagne,
    // la seconde reçoit le même 409 nommé (pas de double audit).
    let current: Option<String> = sqlx::query_scalar(
        "SELECT status FROM accounting_periods WHERE tenant_id = $1 AND period_key = $2",
    )
    .bind(&tenant_id)
    .bind(&period)
    .fetch_optional(&mut *tx)
    .await?;
    if current.as_deref() == Some("CLOSED") {
        return Err(period_closed_error(&period));
    }
    if current.is_some() {
        sqlx::query(
            "UPDATE accounting_periods SET status = 'CLOSED', \
             closed_at = CAST(CURRENT_TIMESTAMP AS TEXT), closed_by = $1, \
             closed_note = $2, closed_warnings_json = $3 \
             WHERE tenant_id = $4 AND period_key = $5 AND status = 'OPEN'",
        )
        .bind(&principal.actor_id)
        .bind(&note)
        .bind(&warnings_json)
        .bind(&tenant_id)
        .bind(&period)
        .execute(&mut *tx)
        .await?;
    } else {
        sqlx::query(
            "INSERT INTO accounting_periods \
             (id, tenant_id, period_key, period_start, period_end, status, \
              closed_at, closed_by, closed_note, closed_warnings_json) \
             VALUES ($1, $2, $3, $4, $5, 'CLOSED', \
                     CAST(CURRENT_TIMESTAMP AS TEXT), $6, $7, $8)",
        )
        .bind(Uuid::new_v4().to_string())
        .bind(&tenant_id)
        .bind(&period)
        .bind(&start)
        .bind(&end)
        .bind(&principal.actor_id)
        .bind(&note)
        .bind(&warnings_json)
        .execute(&mut *tx)
        .await?;
    }
    write_audit(
        &mut tx,
        &principal,
        "PERIOD_CLOSED",
        "ACCOUNTING_PERIOD",
        &period,
        json!({
            "period": period,
            "period_start": start,
            "period_end": end,
            "note": note,
            "acknowledged_warnings": acknowledged,
            "controls": controls.iter().map(PeriodControl::to_json).collect::<Vec<_>>(),
        }),
    )
    .await?;
    tx.commit().await?;
    let row = period_row(&state.pool, &tenant_id, &period).await?;
    Ok(Json(json!({
        "tenant_id": tenant_id,
        "period": period_json(&period, &start, &end, row.as_ref(), 0, 0, 0),
        "acknowledged_warnings": acknowledged,
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReopenPeriodRequest {
    note: Option<String>,
}

/// `POST /tenants/{id}/periods/{period}/reopen` (scope settings,
/// motif obligatoire, audit `PERIOD_REOPENED`).
pub(crate) async fn reopen_period(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, period)): Path<(String, String)>,
    Json(request): Json<ReopenPeriodRequest>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Settings).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let (start, end) = parse_period(&period)?;
    let note = request
        .note
        .as_deref()
        .map(str::trim)
        .filter(|note| !note.is_empty())
        .ok_or_else(|| bad_request("reopen reason (note) is required"))?
        .to_owned();
    let mut tx = state.pool.begin().await?;
    let updated = sqlx::query(
        "UPDATE accounting_periods SET status = 'OPEN', \
         reopened_at = CAST(CURRENT_TIMESTAMP AS TEXT), reopened_by = $1, \
         reopen_note = $2 \
         WHERE tenant_id = $3 AND period_key = $4 AND status = 'CLOSED'",
    )
    .bind(&principal.actor_id)
    .bind(&note)
    .bind(&tenant_id)
    .bind(&period)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            format!("period_not_closed: le mois {period} n'est pas clôturé"),
        )
        .with_detail(json!({ "code": "period_not_closed", "period": period })));
    }
    write_audit(
        &mut tx,
        &principal,
        "PERIOD_REOPENED",
        "ACCOUNTING_PERIOD",
        &period,
        json!({ "period": period, "note": note }),
    )
    .await?;
    tx.commit().await?;
    let row = period_row(&state.pool, &tenant_id, &period).await?;
    Ok(Json(json!({
        "tenant_id": tenant_id,
        "period": period_json(&period, &start, &end, row.as_ref(), 0, 0, 0),
    })))
}

// ---------------------------------------------------------------------------
// Paquet du mois
// ---------------------------------------------------------------------------

/// `GET /tenants/{id}/periods/{period}/package` (scope read) :
/// manifeste (mêmes chiffres que les écrans États/Retenues, avant
/// et après clôture) + liens vers les exports existants.
pub(crate) async fn period_package(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, period)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let (start, end) = parse_period(&period)?;
    let (country, pack) = pack_for(&state, &tenant_id).await?;
    let row = period_row(&state.pool, &tenant_id, &period).await?;

    // Balance du mois : mêmes agrégats POSTED que l'écran États.
    let balance = sqlx::query(
        "SELECT CAST(COALESCE(SUM(l.debit), 0) AS BIGINT) AS total_debit_xof, \
                CAST(COALESCE(SUM(l.credit), 0) AS BIGINT) AS total_credit_xof, \
                COUNT(DISTINCT e.id) AS entry_count \
         FROM journal_entries e \
         LEFT JOIN journal_lines l ON l.tenant_id = e.tenant_id AND l.entry_id = e.id \
         WHERE e.tenant_id = $1 AND e.status = 'POSTED' \
           AND e.entry_date >= $2 AND e.entry_date <= $3",
    )
    .bind(&tenant_id)
    .bind(&start)
    .bind(&end)
    .fetch_one(&state.pool)
    .await?;
    let total_debit: i64 = balance.try_get("total_debit_xof")?;
    let total_credit: i64 = balance.try_get("total_credit_xof")?;
    let entry_count: i64 = balance.try_get("entry_count")?;

    // Net TVA signé : collectée (crédit - débit) moins récupérable
    // (débit - crédit), comptes par rôle du pack, comme l'état TVA.
    let book = pack.vat_mapping_book().ok_or_else(ApiError::internal)?;
    let mut vat_net: i64 = 0;
    for role in vat_report_roles() {
        let Some(mapping) = book.find(role) else {
            continue;
        };
        let movement: i64 = sqlx::query_scalar(
            "SELECT CAST(COALESCE(SUM(CASE WHEN $4 = 1 THEN l.credit - l.debit \
                                           ELSE l.debit - l.credit END), 0) AS BIGINT) \
             FROM journal_entries e \
             JOIN journal_lines l ON l.tenant_id = e.tenant_id AND l.entry_id = e.id \
             WHERE e.tenant_id = $1 AND e.status = 'POSTED' \
               AND e.entry_date >= $2 AND e.entry_date <= $3 \
               AND l.account_code = $5",
        )
        .bind(&tenant_id)
        .bind(&start)
        .bind(&end)
        .bind(i32::from(role == VatMappingRole::VatCollected))
        .bind(&mapping.account_code)
        .fetch_one(&state.pool)
        .await?;
        vat_net = if role == VatMappingRole::VatCollected {
            vat_net.checked_add(movement)
        } else {
            vat_net.checked_sub(movement)
        }
        .ok_or_else(ApiError::internal)?;
    }

    // Retenues par nature : lignes WITHHOLDING POSTED signées
    // (crédit - débit) et nature du contexte structuré, comme le
    // récap #192 (extourne = annulation exacte).
    let withholding_rows = sqlx::query(
        "SELECT e.tax_context_json, \
                CAST(COALESCE(SUM(l.credit - l.debit), 0) AS BIGINT) AS amount_xof \
         FROM journal_entries e \
         JOIN journal_lines l ON l.tenant_id = e.tenant_id AND l.entry_id = e.id \
          AND l.line_role = 'WITHHOLDING' \
         WHERE e.tenant_id = $1 AND e.status = 'POSTED' \
           AND e.entry_date >= $2 AND e.entry_date <= $3 \
         GROUP BY e.id, e.tax_context_json",
    )
    .bind(&tenant_id)
    .bind(&start)
    .bind(&end)
    .fetch_all(&state.pool)
    .await?;
    let mut by_nature: BTreeMap<String, i64> = BTreeMap::new();
    let mut attestation_parties: BTreeMap<String, String> = BTreeMap::new();
    for withholding in &withholding_rows {
        let context: Option<Value> = withholding
            .try_get::<Option<String>, _>("tax_context_json")?
            .and_then(|text| serde_json::from_str(&text).ok());
        let Some(detail) = context
            .as_ref()
            .and_then(|context| context.get("withholding"))
            .filter(|value| value.is_object())
        else {
            continue;
        };
        let nature = detail["nature"].as_str().unwrap_or_default();
        if nature != "ART99" && nature != "ART98" {
            continue;
        }
        let amount: i64 = withholding.try_get("amount_xof")?;
        let total = by_nature.entry(nature.to_owned()).or_insert(0);
        *total = total.checked_add(amount).ok_or_else(ApiError::internal)?;
        if let Some(party) = detail["third_party_id"].as_str() {
            attestation_parties.insert(
                party.to_owned(),
                detail["supplier_name"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
            );
        }
    }
    let withholdings: Vec<Value> = by_nature
        .iter()
        .filter(|(_, amount)| **amount != 0)
        .map(|(nature, amount)| {
            json!({
                "nature": nature,
                "article": if nature == "ART98" { "98" } else { "99" },
                "total_xof": amount.to_string(),
            })
        })
        .collect();
    let withholding_total: i64 = by_nature
        .values()
        .try_fold(0i64, |acc, amount| acc.checked_add(*amount))
        .ok_or_else(ApiError::internal)?;

    let thresholds = sqlx::query(
        "SELECT hitl_amount_threshold_xof, hitl_confidence_threshold_bp, \
                reconciliation_date_window_days \
         FROM tenants WHERE id = $1",
    )
    .bind(&tenant_id)
    .fetch_one(&state.pool)
    .await?;

    let base = format!("/tenants/{tenant_id}");
    let mut exports = vec![
        json!({
            "kind": "trial_balance_csv",
            "label": "Balance générale (CSV)",
            "url": format!("{base}/reports/trial-balance?from={start}&to={end}"),
        }),
        json!({
            "kind": "vat_csv",
            "label": "État TVA (CSV)",
            "url": format!("{base}/reports/vat?from={start}&to={end}"),
        }),
        json!({
            "kind": "withholdings_csv",
            "label": "Récap retenues (CSV)",
            "url": format!("{base}/withholdings?from={start}&to={end}&format=csv"),
        }),
    ];
    for (party, name) in &attestation_parties {
        exports.push(json!({
            "kind": "withholding_attestation",
            "label": format!("Attestation de retenue — {name}"),
            "third_party_id": party,
            "url": format!(
                "{base}/withholdings/attestation?third_party_id={party}&from={start}&to={end}"
            ),
        }));
    }

    Ok(Json(json!({
        "tenant_id": tenant_id,
        "country_code": crate::country_code_label(country),
        "period": period,
        "period_start": start,
        "period_end": end,
        "status": row.as_ref().map(|r| r.status.as_str()).unwrap_or("OPEN"),
        "pack_id": pack.manifest().pack_id,
        "pack_version": pack.manifest().pack_version,
        "pack_content_hash": pack.manifest().content_hash,
        "thresholds": {
            "hitl_amount_threshold_xof": thresholds
                .try_get::<i64, _>("hitl_amount_threshold_xof")?.to_string(),
            "hitl_confidence_threshold_bp": thresholds
                .try_get::<i32, _>("hitl_confidence_threshold_bp")?,
            "reconciliation_date_window_days": thresholds
                .try_get::<i32, _>("reconciliation_date_window_days")?,
        },
        "entry_count": entry_count,
        "trial_balance": {
            "total_debit_xof": total_debit.to_string(),
            "total_credit_xof": total_credit.to_string(),
        },
        "vat_net_xof": vat_net.to_string(),
        "withholdings": withholdings,
        "withholding_total_xof": withholding_total.to_string(),
        "closed_by": row.as_ref().filter(|r| r.status == "CLOSED").and_then(|r| r.closed_by.clone()),
        "closed_at": row.as_ref().filter(|r| r.status == "CLOSED").and_then(|r| r.closed_at.clone()),
        "exports": exports,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn period_bounds_month_edges() {
        // Février bissextile / non bissextile, décembre, janvier.
        assert_eq!(
            period_bounds("2024-02"),
            Some(("2024-02-01".into(), "2024-02-29".into()))
        );
        assert_eq!(
            period_bounds("2026-02"),
            Some(("2026-02-01".into(), "2026-02-28".into()))
        );
        assert_eq!(
            period_bounds("2000-02").map(|b| b.1),
            Some("2000-02-29".into())
        );
        assert_eq!(
            period_bounds("1900-02").map(|b| b.1),
            Some("1900-02-28".into())
        );
        assert_eq!(
            period_bounds("2026-12"),
            Some(("2026-12-01".into(), "2026-12-31".into()))
        );
        assert_eq!(
            period_bounds("2027-01"),
            Some(("2027-01-01".into(), "2027-01-31".into()))
        );
        assert_eq!(period_bounds("2026-13"), None);
        assert_eq!(period_bounds("2026-00"), None);
        assert_eq!(period_bounds("2026-1"), None);
        assert_eq!(period_bounds("decembre"), None);
        assert_eq!(next_period("2026-12").as_deref(), Some("2027-01"));
        assert_eq!(next_period("2026-01").as_deref(), Some("2026-02"));
        assert_eq!(period_of_date("2024-02-29").as_deref(), Some("2024-02"));
        assert_eq!(period_of_date("2026-02-29"), None);
        assert_eq!(period_of_date("2026-12-31").as_deref(), Some("2026-12"));
    }

    #[test]
    fn control_severities_and_acknowledgement() {
        assert_eq!(control_severity("HITL_OPEN"), Some("BLOCKING"));
        assert_eq!(control_severity("UNPOSTED_ENTRIES"), Some("BLOCKING"));
        for code in [
            "UNMATCHED_STATEMENT_LINES",
            "NO_OPENING_ENTRY",
            "UNVERIFIED_VAT_MAPPINGS",
            "VAT_SITUATION_UNDECLARED",
        ] {
            assert_eq!(control_severity(code), Some("WARNING"), "{code}");
        }
        assert_eq!(control_severity("INCONNU"), None);
        let controls = vec![
            PeriodControl {
                code: "HITL_OPEN",
                severity: "BLOCKING",
                count: 1,
                screen: "hitl",
                items: vec!["task-1".into()],
            },
            PeriodControl {
                code: "NO_OPENING_ENTRY",
                severity: "WARNING",
                count: 1,
                screen: "ledger",
                items: Vec::new(),
            },
            PeriodControl {
                code: "UNMATCHED_STATEMENT_LINES",
                severity: "WARNING",
                count: 0,
                screen: "reconciliation",
                items: Vec::new(),
            },
        ];
        // Avertissement présent non acquitté : refus ; acquitté : ok.
        // Un avertissement à zéro n'exige aucun acquittement.
        assert_eq!(
            unacknowledged_warnings(&controls, &[]),
            vec!["NO_OPENING_ENTRY"]
        );
        assert!(unacknowledged_warnings(&controls, &["NO_OPENING_ENTRY".to_owned()]).is_empty());
        assert!(controls[0].is_blocking());
        assert!(!controls[2].is_warning());
    }
}
