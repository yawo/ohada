use anyhow::{bail, Result};
use axum::{
    extract::{Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::{any::AnyPoolOptions, Any, AnyPool, Row, Transaction};
use std::{collections::HashMap, sync::Arc};
use tokio::sync::broadcast;
use uuid::Uuid;

#[derive(Clone)]
pub struct AppState {
    pool: AnyPool,
    credentials: Arc<HashMap<String, TenantPrincipal>>,
    pending_hitl: broadcast::Sender<PendingHitlNotification>,
}

#[derive(Clone)]
struct TenantPrincipal {
    tenant_id: String,
    actor_id: String,
}

pub struct TenantCredential {
    pub tenant_id: String,
    pub actor_id: String,
    pub token: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct PendingHitlNotification {
    pub tenant_id: String,
    pub task_id: String,
}

impl AppState {
    pub fn new(pool: AnyPool, credentials: Vec<TenantCredential>) -> Result<Self> {
        let mut principals = HashMap::new();
        for credential in credentials {
            if credential.tenant_id.trim().is_empty()
                || credential.actor_id.trim().is_empty()
                || credential.token.trim().is_empty()
            {
                bail!("tenant credentials must not contain empty fields");
            }
            if principals
                .insert(
                    credential.token,
                    TenantPrincipal {
                        tenant_id: credential.tenant_id,
                        actor_id: credential.actor_id,
                    },
                )
                .is_some()
            {
                bail!("tenant credentials must use unique tokens");
            }
        }
        if principals.is_empty() {
            bail!("at least one tenant credential is required");
        }
        let (pending_hitl, _) = broadcast::channel(256);
        Ok(Self {
            pool,
            credentials: Arc::new(principals),
            pending_hitl,
        })
    }

    pub fn subscribe_pending_hitl(&self) -> broadcast::Receiver<PendingHitlNotification> {
        self.pending_hitl.subscribe()
    }

    pub fn notify_pending_hitl(&self, tenant_id: impl Into<String>, task_id: impl Into<String>) {
        let _ = self.pending_hitl.send(PendingHitlNotification {
            tenant_id: tenant_id.into(),
            task_id: task_id.into(),
        });
    }
}

pub fn parse_tenant_credentials(value: &str) -> Result<Vec<TenantCredential>> {
    let mut credentials = Vec::new();
    for record in value.split(';').filter(|record| !record.trim().is_empty()) {
        let mut fields = record.splitn(3, ':');
        let tenant_id = fields.next().unwrap_or_default();
        let actor_id = fields.next().unwrap_or_default();
        let token = fields.next().unwrap_or_default();
        if tenant_id.is_empty() || actor_id.is_empty() || token.is_empty() {
            bail!("API_TENANT_TOKENS entries must use tenant_id:actor_id:token");
        }
        credentials.push(TenantCredential {
            tenant_id: tenant_id.to_owned(),
            actor_id: actor_id.to_owned(),
            token: token.to_owned(),
        });
    }
    if credentials.is_empty() {
        bail!("API_TENANT_TOKENS must contain at least one credential");
    }
    Ok(credentials)
}

pub async fn connect_database(database_url: &str) -> Result<AnyPool> {
    sqlx::any::install_default_drivers();
    Ok(AnyPoolOptions::new()
        .max_connections(10)
        .connect(database_url)
        .await?)
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/hitl", get(list_tasks))
        .route("/hitl/count", get(count_tasks))
        .route("/hitl/:task_id", get(task_detail))
        .route("/hitl/:task_id/approve", post(approve_task))
        .route("/hitl/:task_id/correct", post(correct_task))
        .route("/hitl/:task_id/reject", post(reject_task))
        .with_state(state)
}

#[derive(Debug)]
struct ApiError {
    status: StatusCode,
    message: &'static str,
}

impl ApiError {
    fn new(status: StatusCode, message: &'static str) -> Self {
        Self { status, message }
    }

    fn internal() -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "internal server error")
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(_: sqlx::Error) -> Self {
        Self::internal()
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(json!({ "error": self.message }))).into_response()
    }
}

fn principal<'a>(
    headers: &HeaderMap,
    state: &'a AppState,
) -> Result<&'a TenantPrincipal, ApiError> {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .ok_or_else(|| ApiError::new(StatusCode::UNAUTHORIZED, "unauthorized"))?;
    state
        .credentials
        .get(token)
        .ok_or_else(|| ApiError::new(StatusCode::UNAUTHORIZED, "unauthorized"))
}

#[derive(Deserialize)]
struct ListQuery {
    limit: Option<i64>,
    offset: Option<i64>,
}

async fn list_tasks(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<ListQuery>,
) -> Result<Json<Value>, ApiError> {
    let principal = principal(&headers, &state)?;
    let limit = query.limit.unwrap_or(50).clamp(1, 100);
    let offset = query.offset.unwrap_or(0).max(0);
    let rows = sqlx::query(
        "SELECT t.id, t.entry_id, t.created_at, e.entry_date, e.description, e.confidence_bp \
         FROM hitl_tasks t JOIN journal_entries e ON e.id = t.entry_id AND e.tenant_id = t.tenant_id \
         WHERE t.tenant_id = $1 AND t.status = 'OPEN' AND e.status = 'PENDING_HITL' \
         ORDER BY t.created_at, t.id LIMIT $2 OFFSET $3",
    )
    .bind(&principal.tenant_id)
    .bind(limit)
    .bind(offset)
    .fetch_all(&state.pool)
    .await?;
    let tasks = rows
        .iter()
        .map(|row| {
            Ok(json!({
                "id": row.try_get::<String, _>("id")?,
                "entry_id": row.try_get::<String, _>("entry_id")?,
                "created_at": row.try_get::<String, _>("created_at")?,
                "entry_date": row.try_get::<String, _>("entry_date")?,
                "description": row.try_get::<String, _>("description")?,
                "confidence_bp": row.try_get::<Option<i64>, _>("confidence_bp")?,
            }))
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;
    Ok(Json(json!({ "tasks": tasks })))
}

async fn count_tasks(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let principal = principal(&headers, &state)?;
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM hitl_tasks t JOIN journal_entries e \
         ON e.id = t.entry_id AND e.tenant_id = t.tenant_id \
         WHERE t.tenant_id = $1 AND t.status = 'OPEN' AND e.status = 'PENDING_HITL'",
    )
    .bind(&principal.tenant_id)
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(json!({ "count": count })))
}

async fn task_detail(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let principal = principal(&headers, &state)?;
    let row = task_row(&state.pool, &principal.tenant_id, &task_id)
        .await?
        .ok_or_else(not_found)?;
    let entry_id: String = row.try_get("entry_id")?;
    let extraction_json: Option<String> = row.try_get("payload_json")?;
    let line_rows = sqlx::query(
        "SELECT l.line_no, l.account_code, l.debit, l.credit, l.line_role, \
         l.third_party_id, l.label, l.tax_rule_id \
         FROM journal_lines l WHERE l.tenant_id = $1 AND l.entry_id = $2 ORDER BY l.line_no",
    )
    .bind(&principal.tenant_id)
    .bind(&entry_id)
    .fetch_all(&state.pool)
    .await?;
    let lines = line_rows
        .iter()
        .map(|line| {
            Ok(json!({
                "line_no": line.try_get::<i64, _>("line_no")?,
                "account_code": line.try_get::<String, _>("account_code")?,
                "debit": line.try_get::<i64, _>("debit")?,
                "credit": line.try_get::<i64, _>("credit")?,
                "line_role": line.try_get::<String, _>("line_role")?,
                "third_party_id": line.try_get::<Option<String>, _>("third_party_id")?,
                "label": line.try_get::<Option<String>, _>("label")?,
                "tax_rule_id": line.try_get::<Option<String>, _>("tax_rule_id")?,
            }))
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;
    let reason_rows = sqlx::query(
        "SELECT r.reason_code, r.severity, r.policy_id, r.detail_json \
         FROM hitl_reasons r WHERE r.tenant_id = $1 AND r.task_id = $2 ORDER BY r.id",
    )
    .bind(&principal.tenant_id)
    .bind(&task_id)
    .fetch_all(&state.pool)
    .await?;
    let reasons = reason_rows
        .iter()
        .map(|reason| {
            let detail: Option<String> = reason.try_get("detail_json")?;
            Ok(json!({
                "reason_code": reason.try_get::<String, _>("reason_code")?,
                "severity": reason.try_get::<String, _>("severity")?,
                "policy_id": reason.try_get::<Option<String>, _>("policy_id")?,
                "detail": detail.and_then(|value| serde_json::from_str::<Value>(&value).ok()),
            }))
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;
    let imputation_rows = sqlx::query(
        "SELECT r.line_ref, r.candidates_json, r.selected_code, r.confidence_bp, \
         r.model, r.prompt_version, r.output_json, r.created_at \
         FROM imputation_runs r WHERE r.tenant_id = $1 AND r.entry_id = $2 ORDER BY r.created_at, r.id",
    )
    .bind(&principal.tenant_id)
    .bind(&entry_id)
    .fetch_all(&state.pool)
    .await?;
    let imputation = imputation_rows
        .iter()
        .map(|run| {
            let candidates: String = run.try_get("candidates_json")?;
            let output: String = run.try_get("output_json")?;
            Ok(json!({
                "line_ref": run.try_get::<String, _>("line_ref")?,
                "candidates": serde_json::from_str::<Value>(&candidates).unwrap_or(Value::Null),
                "selected_code": run.try_get::<Option<String>, _>("selected_code")?,
                "confidence_bp": run.try_get::<Option<i64>, _>("confidence_bp")?,
                "model": run.try_get::<String, _>("model")?,
                "prompt_version": run.try_get::<String, _>("prompt_version")?,
                "decision": serde_json::from_str::<Value>(&output).unwrap_or(Value::Null),
                "created_at": run.try_get::<String, _>("created_at")?,
            }))
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;
    Ok(Json(json!({
        "task": {
            "id": task_id,
            "entry_id": entry_id,
            "document_id": row.try_get::<Option<String>, _>("document_id")?,
            "status": row.try_get::<String, _>("status")?,
            "created_at": row.try_get::<String, _>("created_at")?,
            "resolved_by": row.try_get::<Option<String>, _>("resolved_by")?,
            "resolved_at": row.try_get::<Option<String>, _>("resolved_at")?,
            "resolution_note": row.try_get::<Option<String>, _>("resolution_note")?,
        },
        "entry": {
            "status": row.try_get::<String, _>("entry_status")?,
            "entry_date": row.try_get::<String, _>("entry_date")?,
            "description": row.try_get::<String, _>("description")?,
            "confidence_bp": row.try_get::<Option<i64>, _>("confidence_bp")?,
            "tax_context": row.try_get::<Option<String>, _>("tax_context_json")?
                .and_then(|value| serde_json::from_str::<Value>(&value).ok()),
        },
        "extraction": extraction_json
            .and_then(|value| serde_json::from_str::<Value>(&value).ok()),
        "imputation": imputation,
        "reasons": reasons,
        "lines": lines,
    })))
}

async fn task_row(
    pool: &AnyPool,
    tenant_id: &str,
    task_id: &str,
) -> Result<Option<sqlx::any::AnyRow>, sqlx::Error> {
    sqlx::query(TASK_DETAIL_QUERY)
        .bind(tenant_id)
        .bind(task_id)
        .fetch_optional(pool)
        .await
}

async fn task_row_tx(
    tx: &mut Transaction<'_, Any>,
    tenant_id: &str,
    task_id: &str,
) -> Result<Option<sqlx::any::AnyRow>, sqlx::Error> {
    sqlx::query(TASK_DETAIL_QUERY)
        .bind(tenant_id)
        .bind(task_id)
        .fetch_optional(&mut **tx)
        .await
}

const TASK_DETAIL_QUERY: &str =
    "SELECT t.id, t.entry_id, t.document_id, t.status, t.created_at, t.resolved_by, \
     t.resolved_at, t.resolution_note, e.status AS entry_status, e.entry_date, \
     e.description, e.confidence_bp, e.extraction_id, e.tax_context_json, x.payload_json \
     FROM hitl_tasks t \
     JOIN journal_entries e ON e.id = t.entry_id AND e.tenant_id = t.tenant_id \
     LEFT JOIN extractions x ON x.id = e.extraction_id AND x.tenant_id = e.tenant_id \
     WHERE t.tenant_id = $1 AND t.id = $2";

async fn approve_task(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
    Json(request): Json<ResolutionRequest>,
) -> Result<Json<Value>, ApiError> {
    let principal = principal(&headers, &state)?;
    let mut tx = state.pool.begin().await?;
    let entry_id = open_pending_entry(&mut tx, &principal.tenant_id, &task_id).await?;
    sqlx::query(
        "UPDATE hitl_tasks SET status = 'APPROVED', resolved_by = $1, \
         resolved_at = CAST(CURRENT_TIMESTAMP AS TEXT), resolution_note = $2 \
         WHERE tenant_id = $3 AND id = $4 AND status = 'OPEN'",
    )
    .bind(&principal.actor_id)
    .bind(&request.note)
    .bind(&principal.tenant_id)
    .bind(&task_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE journal_entries SET status = 'POSTED', posted_at = CAST(CURRENT_TIMESTAMP AS TEXT) \
         WHERE tenant_id = $1 AND id = $2 AND status = 'PENDING_HITL'",
    )
    .bind(&principal.tenant_id)
    .bind(&entry_id)
    .execute(&mut *tx)
    .await?;
    write_audit(
        &mut tx,
        principal,
        "APPROVE",
        "HITL_TASK",
        &task_id,
        json!({ "entry_id": entry_id, "note": request.note }),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(
        json!({ "task_id": task_id, "entry_id": entry_id, "status": "POSTED" }),
    ))
}

async fn reject_task(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
    Json(request): Json<ResolutionRequest>,
) -> Result<Json<Value>, ApiError> {
    let principal = principal(&headers, &state)?;
    let mut tx = state.pool.begin().await?;
    let entry_id = open_pending_entry(&mut tx, &principal.tenant_id, &task_id).await?;
    sqlx::query(
        "UPDATE hitl_tasks SET status = 'REJECTED', resolved_by = $1, \
         resolved_at = CAST(CURRENT_TIMESTAMP AS TEXT), resolution_note = $2 \
         WHERE tenant_id = $3 AND id = $4 AND status = 'OPEN'",
    )
    .bind(&principal.actor_id)
    .bind(&request.note)
    .bind(&principal.tenant_id)
    .bind(&task_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE journal_entries SET status = 'REJECTED' \
         WHERE tenant_id = $1 AND id = $2 AND status = 'PENDING_HITL'",
    )
    .bind(&principal.tenant_id)
    .bind(&entry_id)
    .execute(&mut *tx)
    .await?;
    write_audit(
        &mut tx,
        principal,
        "REJECT",
        "HITL_TASK",
        &task_id,
        json!({ "entry_id": entry_id, "note": request.note }),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(
        json!({ "task_id": task_id, "entry_id": entry_id, "status": "REJECTED" }),
    ))
}

async fn correct_task(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
    Json(request): Json<CorrectionRequest>,
) -> Result<Json<Value>, ApiError> {
    let principal = principal(&headers, &state)?;
    validate_lines(&request.lines)?;
    let mut tx = state.pool.begin().await?;
    let task = task_row_tx(&mut tx, &principal.tenant_id, &task_id)
        .await?
        .ok_or_else(not_found)?;
    let entry_id: String = task.try_get("entry_id")?;
    let task_status: String = task.try_get("status")?;
    let entry_status: String = task.try_get("entry_status")?;
    validate_accounts(&mut tx, &principal.tenant_id, &request.lines).await?;
    let before = load_lines(&mut tx, &principal.tenant_id, &entry_id).await?;

    if task_status == "OPEN" && entry_status == "PENDING_HITL" {
        sqlx::query("DELETE FROM journal_lines WHERE tenant_id = $1 AND entry_id = $2")
            .bind(&principal.tenant_id)
            .bind(&entry_id)
            .execute(&mut *tx)
            .await?;
        insert_lines(&mut tx, &principal.tenant_id, &entry_id, &request.lines).await?;
        sqlx::query(
            "UPDATE hitl_tasks SET status = 'CORRECTED', resolved_by = $1, \
             resolved_at = CAST(CURRENT_TIMESTAMP AS TEXT), resolution_note = $2 \
             WHERE tenant_id = $3 AND id = $4 AND status = 'OPEN'",
        )
        .bind(&principal.actor_id)
        .bind(&request.note)
        .bind(&principal.tenant_id)
        .bind(&task_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "UPDATE journal_entries SET status = 'POSTED', posted_at = CAST(CURRENT_TIMESTAMP AS TEXT) \
             WHERE tenant_id = $1 AND id = $2 AND status = 'PENDING_HITL'",
        )
        .bind(&principal.tenant_id)
        .bind(&entry_id)
        .execute(&mut *tx)
        .await?;
        write_audit(
            &mut tx,
            principal,
            "CORRECT",
            "HITL_TASK",
            &task_id,
            json!({ "entry_id": entry_id, "note": request.note, "before": before, "after": request.lines }),
        )
        .await?;
        tx.commit().await?;
        return Ok(Json(json!({
            "task_id": task_id,
            "entry_id": entry_id,
            "status": "POSTED",
            "reversal_entry_id": Value::Null,
            "replacement_entry_id": Value::Null,
        })));
    }

    if entry_status != "POSTED" || !matches!(task_status.as_str(), "APPROVED" | "CORRECTED") {
        return Err(conflict("task is not in a correctable state"));
    }
    let reversal_id = Uuid::new_v4().to_string();
    let replacement_id = Uuid::new_v4().to_string();
    create_posted_correction(
        &mut tx,
        &principal.tenant_id,
        &entry_id,
        &reversal_id,
        &replacement_id,
        &request.lines,
    )
    .await?;
    write_audit(
        &mut tx,
        principal,
        "CORRECT_POSTED_VIA_REVERSAL",
        "JOURNAL_ENTRY",
        &entry_id,
        json!({
            "task_id": task_id,
            "reversal_entry_id": reversal_id,
            "replacement_entry_id": replacement_id,
            "note": request.note,
            "before": before,
            "after": request.lines,
        }),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(json!({
        "task_id": task_id,
        "entry_id": entry_id,
        "status": "POSTED",
        "reversal_entry_id": reversal_id,
        "replacement_entry_id": replacement_id,
    })))
}

#[derive(Deserialize)]
struct ResolutionRequest {
    note: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct CorrectionLine {
    pub account_code: String,
    pub debit: i64,
    pub credit: i64,
    #[serde(default = "default_line_role")]
    pub line_role: String,
    pub third_party_id: Option<String>,
    pub label: Option<String>,
    pub tax_rule_id: Option<String>,
}

fn default_line_role() -> String {
    "OTHER".to_owned()
}

#[derive(Deserialize)]
struct CorrectionRequest {
    note: Option<String>,
    lines: Vec<CorrectionLine>,
}

fn validate_lines(lines: &[CorrectionLine]) -> Result<(), ApiError> {
    if lines.len() < 2 {
        return Err(bad_request("at least two journal lines are required"));
    }
    let mut debits = 0i64;
    let mut credits = 0i64;
    for line in lines {
        if line.debit < 0
            || line.credit < 0
            || (line.debit == 0) == (line.credit == 0)
            || !matches!(
                line.line_role.as_str(),
                "PRINCIPAL"
                    | "VAT_INPUT"
                    | "VAT_OUTPUT"
                    | "WITHHOLDING"
                    | "MOBILE_MONEY_FEE"
                    | "THIRD_PARTY"
                    | "OTHER"
            )
        {
            return Err(bad_request("invalid journal line"));
        }
        debits = debits
            .checked_add(line.debit)
            .ok_or_else(|| bad_request("journal line totals overflow"))?;
        credits = credits
            .checked_add(line.credit)
            .ok_or_else(|| bad_request("journal line totals overflow"))?;
    }
    if debits != credits {
        return Err(bad_request("journal lines are not balanced"));
    }
    Ok(())
}

async fn validate_accounts(
    tx: &mut Transaction<'_, Any>,
    tenant_id: &str,
    lines: &[CorrectionLine],
) -> Result<(), ApiError> {
    for line in lines {
        let postable: Option<i64> =
            sqlx::query_scalar("SELECT is_postable FROM accounts WHERE code = $1")
                .bind(&line.account_code)
                .fetch_optional(&mut **tx)
                .await?;
        if postable != Some(1) {
            return Err(bad_request("unknown or non-postable account"));
        }
        if let Some(third_party_id) = &line.third_party_id {
            let exists: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM third_parties WHERE tenant_id = $1 AND id = $2",
            )
            .bind(tenant_id)
            .bind(third_party_id)
            .fetch_one(&mut **tx)
            .await?;
            if exists != 1 {
                return Err(bad_request("third party does not belong to this tenant"));
            }
        }
    }
    Ok(())
}

async fn open_pending_entry(
    tx: &mut Transaction<'_, Any>,
    tenant_id: &str,
    task_id: &str,
) -> Result<String, ApiError> {
    let row = sqlx::query(
        "SELECT t.entry_id FROM hitl_tasks t JOIN journal_entries e \
         ON e.id = t.entry_id AND e.tenant_id = t.tenant_id \
         WHERE t.tenant_id = $1 AND t.id = $2 AND t.status = 'OPEN' AND e.status = 'PENDING_HITL'",
    )
    .bind(tenant_id)
    .bind(task_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| {
        ApiError::new(
            StatusCode::CONFLICT,
            "task is missing, resolved, or not pending",
        )
    })?;
    Ok(row.try_get("entry_id")?)
}

async fn load_lines(
    tx: &mut Transaction<'_, Any>,
    tenant_id: &str,
    entry_id: &str,
) -> Result<Vec<CorrectionLine>, ApiError> {
    let rows = sqlx::query(
        "SELECT account_code, debit, credit, line_role, third_party_id, label, tax_rule_id \
         FROM journal_lines WHERE tenant_id = $1 AND entry_id = $2 ORDER BY line_no",
    )
    .bind(tenant_id)
    .bind(entry_id)
    .fetch_all(&mut **tx)
    .await?;
    rows.iter()
        .map(|row| {
            Ok(CorrectionLine {
                account_code: row.try_get("account_code")?,
                debit: row.try_get("debit")?,
                credit: row.try_get("credit")?,
                line_role: row.try_get("line_role")?,
                third_party_id: row.try_get("third_party_id")?,
                label: row.try_get("label")?,
                tax_rule_id: row.try_get("tax_rule_id")?,
            })
        })
        .collect()
}

async fn insert_lines(
    tx: &mut Transaction<'_, Any>,
    tenant_id: &str,
    entry_id: &str,
    lines: &[CorrectionLine],
) -> Result<(), ApiError> {
    for (index, line) in lines.iter().enumerate() {
        sqlx::query(
            "INSERT INTO journal_lines \
             (id, tenant_id, entry_id, line_no, account_code, debit, credit, line_role, \
              third_party_id, label, tax_rule_id) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
        )
        .bind(Uuid::new_v4().to_string())
        .bind(tenant_id)
        .bind(entry_id)
        .bind(i64::try_from(index + 1).map_err(|_| bad_request("too many journal lines"))?)
        .bind(&line.account_code)
        .bind(line.debit)
        .bind(line.credit)
        .bind(&line.line_role)
        .bind(&line.third_party_id)
        .bind(&line.label)
        .bind(&line.tax_rule_id)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

async fn create_posted_correction(
    tx: &mut Transaction<'_, Any>,
    tenant_id: &str,
    original_id: &str,
    reversal_id: &str,
    replacement_id: &str,
    corrected_lines: &[CorrectionLine],
) -> Result<(), ApiError> {
    let original = sqlx::query(
        "SELECT journal_code, entry_date, description, document_id, extraction_id, \
         confidence_bp, tax_context_json FROM journal_entries \
         WHERE tenant_id = $1 AND id = $2 AND status = 'POSTED'",
    )
    .bind(tenant_id)
    .bind(original_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| conflict("posted entry no longer exists"))?;
    let existing_reversal: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM journal_entries WHERE tenant_id = $1 AND reverses_entry_id = $2",
    )
    .bind(tenant_id)
    .bind(original_id)
    .fetch_one(&mut **tx)
    .await?;
    if existing_reversal != 0 {
        return Err(conflict("posted entry already has a reversal"));
    }
    let journal_code: String = original.try_get("journal_code")?;
    let entry_date: String = original.try_get("entry_date")?;
    let description: String = original.try_get("description")?;
    let document_id: Option<String> = original.try_get("document_id")?;
    let extraction_id: Option<String> = original.try_get("extraction_id")?;
    let confidence_bp: Option<i64> = original.try_get("confidence_bp")?;
    let tax_context_json: Option<String> = original.try_get("tax_context_json")?;
    let previous_lines = load_lines(tx, tenant_id, original_id).await?;
    let reversal_description = format!("Extourne {original_id}");
    sqlx::query(
        "INSERT INTO journal_entries \
         (id, tenant_id, journal_code, entry_date, description, status, document_id, \
          extraction_id, reverses_entry_id, confidence_bp, tax_context_json, created_at, posted_at) \
         VALUES ($1, $2, $3, $4, $5, 'DRAFT', $6, $7, $8, $9, $10, CAST(CURRENT_TIMESTAMP AS TEXT), NULL)",
    )
    .bind(reversal_id)
    .bind(tenant_id)
    .bind(&journal_code)
    .bind(&entry_date)
    .bind(reversal_description)
    .bind(&document_id)
    .bind(&extraction_id)
    .bind(original_id)
    .bind(confidence_bp)
    .bind(&tax_context_json)
    .execute(&mut **tx)
    .await?;
    let reversed_lines = previous_lines
        .iter()
        .map(|line| CorrectionLine {
            account_code: line.account_code.clone(),
            debit: line.credit,
            credit: line.debit,
            line_role: line.line_role.clone(),
            third_party_id: line.third_party_id.clone(),
            label: line.label.clone(),
            tax_rule_id: line.tax_rule_id.clone(),
        })
        .collect::<Vec<_>>();
    insert_lines(tx, tenant_id, reversal_id, &reversed_lines).await?;
    sqlx::query(
        "UPDATE journal_entries SET status = 'POSTED', posted_at = CAST(CURRENT_TIMESTAMP AS TEXT) \
         WHERE tenant_id = $1 AND id = $2 AND status = 'DRAFT'",
    )
    .bind(tenant_id)
    .bind(reversal_id)
    .execute(&mut **tx)
    .await?;

    let replacement_description = format!("Correction de {original_id}: {description}");
    sqlx::query(
        "INSERT INTO journal_entries \
         (id, tenant_id, journal_code, entry_date, description, status, document_id, \
          extraction_id, reverses_entry_id, confidence_bp, tax_context_json, created_at, posted_at) \
         VALUES ($1, $2, $3, $4, $5, 'DRAFT', $6, $7, NULL, $8, $9, CAST(CURRENT_TIMESTAMP AS TEXT), NULL)",
    )
    .bind(replacement_id)
    .bind(tenant_id)
    .bind(journal_code)
    .bind(entry_date)
    .bind(replacement_description)
    .bind(document_id)
    .bind(extraction_id)
    .bind(confidence_bp)
    .bind(tax_context_json)
    .execute(&mut **tx)
    .await?;
    insert_lines(tx, tenant_id, replacement_id, corrected_lines).await?;
    sqlx::query(
        "UPDATE journal_entries SET status = 'POSTED', posted_at = CAST(CURRENT_TIMESTAMP AS TEXT) \
         WHERE tenant_id = $1 AND id = $2 AND status = 'DRAFT'",
    )
    .bind(tenant_id)
    .bind(replacement_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn write_audit(
    tx: &mut Transaction<'_, Any>,
    principal: &TenantPrincipal,
    action: &str,
    entity: &str,
    entity_id: &str,
    detail: Value,
) -> Result<(), ApiError> {
    let detail = serde_json::to_string(&detail).map_err(|_| ApiError::internal())?;
    sqlx::query(
        "INSERT INTO audit_log (id, tenant_id, actor, action, entity, entity_id, detail_json, at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, CAST(CURRENT_TIMESTAMP AS TEXT))",
    )
    .bind(Uuid::new_v4().to_string())
    .bind(&principal.tenant_id)
    .bind(&principal.actor_id)
    .bind(action)
    .bind(entity)
    .bind(entity_id)
    .bind(detail)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

fn not_found() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "task not found")
}

fn bad_request(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, message)
}

fn conflict(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::CONFLICT, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        body::{to_bytes, Body},
        http::Request,
    };
    use sqlx::any::AnyPoolOptions;
    use tower::ServiceExt;

    async fn test_app() -> Result<(Router, AnyPool)> {
        sqlx::any::install_default_drivers();
        let pool = AnyPoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await?;
        sqlx::raw_sql(
            "CREATE TABLE journal_entries (
                 id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL, journal_code TEXT NOT NULL,
                 entry_date TEXT NOT NULL, description TEXT NOT NULL, status TEXT NOT NULL,
                 document_id TEXT, extraction_id TEXT, reverses_entry_id TEXT, confidence_bp INTEGER,
                 tax_context_json TEXT, created_at TEXT NOT NULL, posted_at TEXT
             );
             CREATE TABLE journal_lines (
                 id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL, entry_id TEXT NOT NULL,
                 line_no INTEGER NOT NULL, account_code TEXT NOT NULL, debit INTEGER NOT NULL,
                 credit INTEGER NOT NULL, line_role TEXT NOT NULL, third_party_id TEXT,
                 label TEXT, tax_rule_id TEXT
             );
             CREATE TABLE hitl_tasks (
                 id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL, entry_id TEXT NOT NULL,
                 document_id TEXT, status TEXT NOT NULL, created_at TEXT NOT NULL,
                 assigned_to TEXT, resolved_by TEXT, resolved_at TEXT, resolution_note TEXT
             );
             CREATE TABLE hitl_reasons (
                 id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL, task_id TEXT NOT NULL,
                 reason_code TEXT NOT NULL, severity TEXT NOT NULL, policy_id TEXT, detail_json TEXT
             );
             CREATE TABLE imputation_runs (
                 id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL, entry_id TEXT NOT NULL,
                 line_ref TEXT NOT NULL, candidates_json TEXT NOT NULL, selected_code TEXT,
                 confidence_bp INTEGER, model TEXT NOT NULL, prompt_version TEXT NOT NULL,
                 output_json TEXT NOT NULL, created_at TEXT NOT NULL
             );
             CREATE TABLE extractions (
                 id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL, payload_json TEXT NOT NULL
             );
             CREATE TABLE audit_log (
                 id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL, actor TEXT NOT NULL, action TEXT NOT NULL,
                 entity TEXT NOT NULL, entity_id TEXT NOT NULL, detail_json TEXT, at TEXT NOT NULL
             );
             CREATE TABLE accounts (code TEXT PRIMARY KEY, is_postable INTEGER NOT NULL);
             CREATE TABLE third_parties (id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL);
             CREATE TRIGGER prevent_posted_entry_update BEFORE UPDATE ON journal_entries
             WHEN OLD.status = 'POSTED' BEGIN SELECT RAISE(ABORT, 'posted entry immutable'); END;
             CREATE TRIGGER prevent_posted_line_delete BEFORE DELETE ON journal_lines
             WHEN (SELECT status FROM journal_entries WHERE id = OLD.entry_id) = 'POSTED'
             BEGIN SELECT RAISE(ABORT, 'posted lines immutable'); END;
             CREATE TRIGGER prevent_posted_task_update BEFORE UPDATE ON hitl_tasks
             WHEN (SELECT status FROM journal_entries WHERE id = OLD.entry_id) = 'POSTED'
             BEGIN SELECT RAISE(ABORT, 'posted task immutable'); END;
             CREATE TRIGGER require_balanced_posting BEFORE UPDATE OF status ON journal_entries
             WHEN NEW.status = 'POSTED' AND (
                 (SELECT COUNT(*) FROM journal_lines WHERE entry_id = NEW.id) < 2 OR
                 (SELECT COALESCE(SUM(debit), 0) FROM journal_lines WHERE entry_id = NEW.id) <>
                 (SELECT COALESCE(SUM(credit), 0) FROM journal_lines WHERE entry_id = NEW.id) OR
                 EXISTS (SELECT 1 FROM hitl_tasks WHERE entry_id = NEW.id AND status = 'OPEN')
             ) BEGIN SELECT RAISE(ABORT, 'entry not postable'); END;
             CREATE TRIGGER prevent_reversal_change BEFORE UPDATE ON journal_entries
             WHEN OLD.status = 'POSTED' BEGIN SELECT RAISE(ABORT, 'posted entry immutable'); END;",
        )
        .execute(&pool)
        .await?;
        sqlx::query("INSERT INTO accounts (code, is_postable) VALUES ('6317', 1), ('55', 1)")
            .execute(&pool)
            .await?;
        for tenant_id in ["tenant-a", "tenant-b"] {
            sqlx::query(
                "INSERT INTO journal_entries
                 (id, tenant_id, journal_code, entry_date, description, status, created_at)
                 VALUES ($1, $2, 'OD', '2026-01-01', 'test entry', 'PENDING_HITL', 'now')",
            )
            .bind(format!("entry-{tenant_id}"))
            .bind(tenant_id)
            .execute(&pool)
            .await?;
            sqlx::query(
                "INSERT INTO journal_lines
                 (id, tenant_id, entry_id, line_no, account_code, debit, credit, line_role)
                 VALUES ($1, $2, $3, 1, '6317', 100, 0, 'OTHER'),
                        ($4, $5, $6, 2, '55', 0, 100, 'OTHER')",
            )
            .bind(format!("line-debit-{tenant_id}"))
            .bind(tenant_id)
            .bind(format!("entry-{tenant_id}"))
            .bind(format!("line-credit-{tenant_id}"))
            .bind(tenant_id)
            .bind(format!("entry-{tenant_id}"))
            .execute(&pool)
            .await?;
            sqlx::query(
                "INSERT INTO hitl_tasks (id, tenant_id, entry_id, status, created_at)
                 VALUES ($1, $2, $3, 'OPEN', 'now')",
            )
            .bind(format!("task-{tenant_id}"))
            .bind(tenant_id)
            .bind(format!("entry-{tenant_id}"))
            .execute(&pool)
            .await?;
            sqlx::query(
                "INSERT INTO hitl_reasons
                 (id, tenant_id, task_id, reason_code, severity, detail_json)
                 VALUES ($1, $2, $3, 'LOW_CONFIDENCE', 'BLOCKING', '{}')",
            )
            .bind(format!("reason-{tenant_id}"))
            .bind(tenant_id)
            .bind(format!("task-{tenant_id}"))
            .execute(&pool)
            .await?;
        }
        let app = router(AppState::new(
            pool.clone(),
            vec![
                TenantCredential {
                    tenant_id: "tenant-a".to_owned(),
                    actor_id: "reviewer-a".to_owned(),
                    token: "token-a".to_owned(),
                },
                TenantCredential {
                    tenant_id: "tenant-b".to_owned(),
                    actor_id: "reviewer-b".to_owned(),
                    token: "token-b".to_owned(),
                },
            ],
        )?);
        Ok((app, pool))
    }

    async fn request(app: Router, token: &str, method: &str, uri: &str, body: &str) -> Response {
        app.oneshot(
            Request::builder()
                .method(method)
                .uri(uri)
                .header(header::AUTHORIZATION, ["Bearer ", token].concat())
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_owned()))
                .expect("test request is valid"),
        )
        .await
        .expect("router response")
    }

    #[tokio::test]
    async fn tenant_scope_and_approval_cycle_are_enforced() -> Result<()> {
        let (app, pool) = test_app().await?;
        let list = request(app.clone(), "token-a", "GET", "/hitl", "").await;
        assert_eq!(list.status(), StatusCode::OK);
        let body = to_bytes(list.into_body(), usize::MAX).await?;
        let value: Value = serde_json::from_slice(&body)?;
        assert_eq!(value["tasks"].as_array().map(Vec::len), Some(1));
        assert_eq!(value["tasks"][0]["id"], "task-tenant-a");

        let cross_tenant = request(app.clone(), "token-a", "GET", "/hitl/task-tenant-b", "").await;
        assert_eq!(cross_tenant.status(), StatusCode::NOT_FOUND);

        let approved = request(
            app.clone(),
            "token-a",
            "POST",
            "/hitl/task-tenant-a/approve",
            r#"{"note":"verified"}"#,
        )
        .await;
        assert_eq!(approved.status(), StatusCode::OK);
        let status: String =
            sqlx::query_scalar("SELECT status FROM journal_entries WHERE id = 'entry-tenant-a'")
                .fetch_one(&pool)
                .await?;
        assert_eq!(status, "POSTED");
        let audit_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log WHERE tenant_id = 'tenant-a' AND action = 'APPROVE'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(audit_count, 1);
        Ok(())
    }

    #[tokio::test]
    async fn correction_posts_and_records_audit() -> Result<()> {
        let (app, pool) = test_app().await?;
        let response = request(
            app,
            "token-a",
            "POST",
            "/hitl/task-tenant-a/correct",
            r#"{"note":"corrected tax coding","lines":[
                {"account_code":"6317","debit":90,"credit":0,"line_role":"VAT_INPUT"},
                {"account_code":"55","debit":0,"credit":90,"line_role":"THIRD_PARTY"}
            ]}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let rows: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM journal_lines WHERE entry_id = 'entry-tenant-a' AND debit = 90",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(rows, 1);
        let action: String =
            sqlx::query_scalar("SELECT action FROM audit_log WHERE tenant_id = 'tenant-a'")
                .fetch_one(&pool)
                .await?;
        assert_eq!(action, "CORRECT");
        Ok(())
    }

    #[tokio::test]
    async fn task_detail_returns_extraction_imputation_and_reasons() -> Result<()> {
        let (app, pool) = test_app().await?;
        sqlx::query("INSERT INTO extractions (id, tenant_id, payload_json) VALUES ($1, $2, $3)")
            .bind("extraction-a")
            .bind("tenant-a")
            .bind(r#"{"supplier":"Example Ltd"}"#)
            .execute(&pool)
            .await?;
        sqlx::query(
            "UPDATE journal_entries SET extraction_id = $1 WHERE id = $2 AND tenant_id = $3",
        )
        .bind("extraction-a")
        .bind("entry-tenant-a")
        .bind("tenant-a")
        .execute(&pool)
        .await?;
        sqlx::query(
            "INSERT INTO imputation_runs
             (id, tenant_id, entry_id, line_ref, candidates_json, selected_code, confidence_bp,
              model, prompt_version, output_json, created_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
        )
        .bind("run-a")
        .bind("tenant-a")
        .bind("entry-tenant-a")
        .bind("line-1")
        .bind(r#"[{"code":"6317"}]"#)
        .bind("6317")
        .bind(9200i64)
        .bind("Jev")
        .bind("v1")
        .bind(r#"{"rationale":"bank fees"}"#)
        .bind("now")
        .execute(&pool)
        .await?;

        let response = request(app, "token-a", "GET", "/hitl/task-tenant-a", "").await;
        assert_eq!(response.status(), StatusCode::OK);
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        assert_eq!(value["extraction"]["supplier"], "Example Ltd");
        assert_eq!(value["imputation"][0]["decision"]["rationale"], "bank fees");
        assert_eq!(value["reasons"][0]["reason_code"], "LOW_CONFIDENCE");
        Ok(())
    }

    #[tokio::test]
    async fn rejection_changes_entry_and_audits_action() -> Result<()> {
        let (app, pool) = test_app().await?;
        let response = request(
            app,
            "token-a",
            "POST",
            "/hitl/task-tenant-a/reject",
            r#"{"note":"supporting document missing"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let entry_status: String =
            sqlx::query_scalar("SELECT status FROM journal_entries WHERE id = 'entry-tenant-a'")
                .fetch_one(&pool)
                .await?;
        assert_eq!(entry_status, "REJECTED");
        let audit_action: String =
            sqlx::query_scalar("SELECT action FROM audit_log WHERE tenant_id = 'tenant-a'")
                .fetch_one(&pool)
                .await?;
        assert_eq!(audit_action, "REJECT");
        Ok(())
    }

    #[tokio::test]
    async fn posted_correction_creates_a_reversal_without_editing_original() -> Result<()> {
        let (app, pool) = test_app().await?;
        let approved = request(
            app.clone(),
            "token-a",
            "POST",
            "/hitl/task-tenant-a/approve",
            r#"{}"#,
        )
        .await;
        assert_eq!(approved.status(), StatusCode::OK);

        let response = request(
            app,
            "token-a",
            "POST",
            "/hitl/task-tenant-a/correct",
            r#"{"lines":[
                {"account_code":"6317","debit":90,"credit":0},
                {"account_code":"55","debit":0,"credit":90}
            ]}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let original: i64 = sqlx::query_scalar(
            "SELECT debit FROM journal_lines WHERE entry_id = 'entry-tenant-a' AND line_no = 1",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(original, 100);
        let reversal_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM journal_entries WHERE reverses_entry_id = 'entry-tenant-a' AND status = 'POSTED'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(reversal_count, 1);
        let audit_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log WHERE action = 'CORRECT_POSTED_VIA_REVERSAL'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(audit_count, 1);
        Ok(())
    }

    #[tokio::test]
    async fn internal_notification_and_count_hook_are_available() -> Result<()> {
        let (app, pool) = test_app().await?;
        let state = AppState::new(
            pool,
            vec![TenantCredential {
                tenant_id: "tenant-a".to_owned(),
                actor_id: "reviewer-a".to_owned(),
                token: "token-a".to_owned(),
            }],
        )?;
        let mut receiver = state.subscribe_pending_hitl();
        state.notify_pending_hitl("tenant-a", "task-tenant-a");
        assert_eq!(receiver.recv().await?.task_id, "task-tenant-a");

        let count = request(app, "token-a", "GET", "/hitl/count", "").await;
        let value: Value = serde_json::from_slice(&to_bytes(count.into_body(), usize::MAX).await?)?;
        assert_eq!(value["count"], 1);
        Ok(())
    }

    #[test]
    fn credentials_reject_malformed_records() {
        assert!(parse_tenant_credentials("tenant:actor").is_err());
        assert!(parse_tenant_credentials("tenant:actor:token")
            .map(|credentials| credentials.len())
            .is_ok_and(|length| length == 1));
    }
}
