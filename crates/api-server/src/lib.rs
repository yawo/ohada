use anyhow::{bail, Result};
use axum::{
    extract::{Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use core_accounting::seed_default_journals;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::Sha256;
use sqlx::{any::AnyPoolOptions, Any, AnyPool, Row, Transaction};
use std::{collections::HashMap, sync::Arc, time::SystemTime};
use tokio::sync::broadcast;
use uuid::Uuid;

pub mod ingestion;

#[derive(Clone)]
pub struct AppState {
    pool: AnyPool,
    token_hash_key: Arc<Vec<u8>>,
    pending_hitl: broadcast::Sender<PendingHitlNotification>,
    /// Document ingestion stack (`POST /documents`); `None` disables the
    /// endpoint with 503 (e.g. provider keys missing at startup).
    ingestion: Option<Arc<ingestion::Ingestion>>,
}

#[derive(Clone)]
struct TenantPrincipal {
    tenant_id: String,
    actor_id: String,
    token_id: String,
    scopes: Vec<ApiScope>,
}

pub struct TenantCredential {
    pub tenant_id: String,
    pub actor_id: String,
    pub token: String,
    pub scopes: Vec<ApiScope>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ApiScope {
    Read,
    Hitl,
    Admin,
}

impl ApiScope {
    fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Hitl => "hitl",
            Self::Admin => "admin",
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct PendingHitlNotification {
    pub tenant_id: String,
    pub task_id: String,
}

impl AppState {
    pub fn new(pool: AnyPool, token_hash_key: Vec<u8>) -> Result<Self> {
        if token_hash_key.len() < 32 {
            bail!("API_TOKEN_HASH_KEY must be at least 32 bytes");
        }
        let (pending_hitl, _) = broadcast::channel(256);
        Ok(Self {
            pool,
            token_hash_key: Arc::new(token_hash_key),
            pending_hitl,
            ingestion: None,
        })
    }

    /// Attach the document ingestion stack built by
    /// [`ingestion::Ingestion::from_env`].
    pub fn with_ingestion(mut self, ingestion: ingestion::Ingestion) -> Self {
        self.ingestion = Some(Arc::new(ingestion));
        self
    }

    pub(crate) fn ingestion(&self) -> Option<Arc<ingestion::Ingestion>> {
        self.ingestion.clone()
    }

    pub async fn bootstrap_tokens(&self, credentials: Vec<TenantCredential>) -> Result<()> {
        if credentials.is_empty() {
            bail!("at least one tenant credential is required");
        }
        let mut hashes = HashMap::new();
        let mut seed_tenant = HashMap::new();
        let mut tx = self.pool.begin().await?;
        for credential in &credentials {
            if credential.tenant_id.trim().is_empty()
                || credential.actor_id.trim().is_empty()
                || credential.token.trim().is_empty()
                || credential.scopes.is_empty()
            {
                bail!("tenant credentials must not contain empty fields");
            }
            let token_hash = hash_token(&self.token_hash_key, &credential.token)?;
            if hashes.insert(token_hash.clone(), ()).is_some() {
                bail!("tenant credentials must use unique tokens");
            }
            if !seed_tenant.contains_key(&credential.tenant_id) {
                let existing: i64 =
                    sqlx::query_scalar("SELECT COUNT(*) FROM api_tokens WHERE tenant_id = $1")
                        .bind(&credential.tenant_id)
                        .fetch_one(&mut *tx)
                        .await?;
                seed_tenant.insert(credential.tenant_id.clone(), existing == 0);
            }
        }
        for credential in credentials {
            if !seed_tenant
                .get(&credential.tenant_id)
                .copied()
                .unwrap_or(false)
            {
                continue;
            }
            let token_hash = hash_token(&self.token_hash_key, &credential.token)?;
            let scopes = encode_scopes(&credential.scopes);
            sqlx::query(
                "INSERT INTO api_tokens (id, tenant_id, actor, token_hash, scopes, created_at) \
                 VALUES ($1, $2, $3, $4, $5, CAST(CURRENT_TIMESTAMP AS TEXT)) \
                 ON CONFLICT (token_hash) DO NOTHING",
            )
            .bind(Uuid::new_v4().to_string())
            .bind(credential.tenant_id)
            .bind(credential.actor_id)
            .bind(token_hash)
            .bind(scopes)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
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
        let fields = record.splitn(4, ':').collect::<Vec<_>>();
        let tenant_id = fields.first().copied().unwrap_or_default();
        let actor_id = fields.get(1).copied().unwrap_or_default();
        let (scopes, token) = if fields.len() == 4 {
            let scopes = parse_scopes(fields[2])
                .ok_or_else(|| anyhow::anyhow!("API_TENANT_TOKENS contains an unknown scope"))?;
            (scopes, fields[3].to_owned())
        } else {
            (
                vec![ApiScope::Read],
                fields.get(2).copied().unwrap_or_default().to_owned(),
            )
        };
        if tenant_id.is_empty() || actor_id.is_empty() || token.is_empty() {
            bail!("API_TENANT_TOKENS entries must use tenant_id:actor_id:[scopes:]token");
        }
        credentials.push(TenantCredential {
            tenant_id: tenant_id.to_owned(),
            actor_id: actor_id.to_owned(),
            token,
            scopes,
        });
    }
    if credentials.is_empty() {
        bail!("API_TENANT_TOKENS must contain at least one credential");
    }
    Ok(credentials)
}

fn parse_scopes(value: &str) -> Option<Vec<ApiScope>> {
    let scopes = value
        .split(',')
        .map(|scope| match scope {
            "read" => Some(ApiScope::Read),
            "hitl" => Some(ApiScope::Hitl),
            "admin" => Some(ApiScope::Admin),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()?;
    if scopes.is_empty() {
        return None;
    }
    Some(scopes)
}

fn encode_scopes(scopes: &[ApiScope]) -> String {
    scopes
        .iter()
        .map(|scope| scope.as_str())
        .collect::<Vec<_>>()
        .join(",")
}

fn decode_scopes(scopes: &str) -> Option<Vec<ApiScope>> {
    parse_scopes(scopes)
}

fn hash_token(key: &[u8], token: &str) -> Result<String> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key)
        .map_err(|_| anyhow::anyhow!("invalid API_TOKEN_HASH_KEY"))?;
    mac.update(token.as_bytes());
    Ok(format!("{:x}", mac.finalize().into_bytes()))
}

const AUTH_FAILURE_LIMIT: u32 = 5;
const AUTH_FAILURE_WINDOW_SECONDS: i64 = 300;
const AUTH_LOCK_DURATION_SECONDS: i64 = 300;
const RATE_LIMIT_REQUESTS: i64 = 60;
const RATE_LIMIT_WINDOW_SECONDS: i64 = 60;

/// Seuil HITL par defaut (XOF) applique a la creation d'un tenant, sauf
/// valeur fournie dans la requete. Meme defaut que la colonne
/// `tenants.hitl_amount_threshold_xof` (migration 0001) et que la regle
/// `AMOUNT_OVER_THRESHOLD` de `specs/hitl_policies.yaml` (defaut provisoire
/// a valider avec un cabinet pilote) ; `0` desactive le seuil.
const DEFAULT_HITL_AMOUNT_THRESHOLD_XOF: i64 = 1_000_000;

/// Operateurs Mobile Money acceptes (`financial_accounts.mm_operator`,
/// migration 0003).
const MM_OPERATORS: &[&str] = &[
    "WAVE",
    "ORANGE_MONEY",
    "MTN_MOMO",
    "MIXX_BY_YAS",
    "FLOOZ",
    "MOOV_MONEY",
    "OTHER",
];

fn unix_timestamp() -> Result<i64, ApiError> {
    let seconds = SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| ApiError::internal())?
        .as_secs();
    i64::try_from(seconds).map_err(|_| ApiError::internal())
}

async fn authenticate(
    headers: &HeaderMap,
    state: &AppState,
    required_scope: ApiScope,
) -> Result<TenantPrincipal, ApiError> {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .unwrap_or_default();
    let token_hash = hash_token(&state.token_hash_key, token).map_err(|_| ApiError::internal())?;
    let now = unix_timestamp()?;
    let locked_until: Option<i64> =
        sqlx::query_scalar("SELECT locked_until FROM api_auth_state WHERE token_hash = $1")
            .bind(&token_hash)
            .fetch_optional(&state.pool)
            .await?
            .flatten();
    if locked_until.is_some_and(|until| until > now) {
        audit_auth_event(
            &state.pool,
            None,
            "anonymous",
            "AUTH_FAILURE",
            &token_hash,
            "locked",
        )
        .await?;
        return Err(ApiError::new(
            StatusCode::LOCKED,
            "authentication temporarily locked",
        ));
    }

    let row = if token.is_empty() {
        None
    } else {
        sqlx::query(
            "SELECT id, tenant_id, actor, scopes FROM api_tokens \
             WHERE token_hash = $1 AND revoked_at IS NULL",
        )
        .bind(&token_hash)
        .fetch_optional(&state.pool)
        .await?
    };
    let Some(row) = row else {
        let locked_until: Option<i64> = sqlx::query_scalar(
            "INSERT INTO api_auth_state \
             (token_hash, failures, failure_window_start, locked_until, rate_window_start, request_count, updated_at) \
             VALUES ($1, 1, $2, NULL, $2, 0, $2) \
             ON CONFLICT (token_hash) DO UPDATE SET \
               failures = CASE WHEN $2 - api_auth_state.failure_window_start >= $3 \
                               THEN 1 ELSE api_auth_state.failures + 1 END, \
               failure_window_start = CASE WHEN $2 - api_auth_state.failure_window_start >= $3 \
                                           THEN $2 ELSE api_auth_state.failure_window_start END, \
               locked_until = CASE \
                 WHEN CASE WHEN $2 - api_auth_state.failure_window_start >= $3 \
                           THEN 1 ELSE api_auth_state.failures + 1 END >= $4 \
                 THEN $2 + $5 ELSE NULL END, \
               updated_at = $2 \
             RETURNING locked_until",
        )
        .bind(&token_hash)
        .bind(now)
        .bind(AUTH_FAILURE_WINDOW_SECONDS)
        .bind(i64::from(AUTH_FAILURE_LIMIT))
        .bind(AUTH_LOCK_DURATION_SECONDS)
        .fetch_one(&state.pool)
        .await?;
        audit_auth_event(
            &state.pool,
            None,
            "anonymous",
            "AUTH_FAILURE",
            &token_hash,
            "invalid_token",
        )
        .await?;
        if locked_until.is_some_and(|until| until > now) {
            audit_auth_event(
                &state.pool,
                None,
                "anonymous",
                "AUTH_LOCKOUT",
                &token_hash,
                "repeated_authentication_failures",
            )
            .await?;
            return Err(ApiError::new(
                StatusCode::LOCKED,
                "authentication temporarily locked",
            ));
        }
        return Err(ApiError::new(StatusCode::UNAUTHORIZED, "unauthorized"));
    };

    let tenant_id: String = row.try_get("tenant_id")?;
    let actor_id: String = row.try_get("actor")?;
    let token_id: String = row.try_get("id")?;
    let scope_value: String = row.try_get("scopes")?;
    let scopes = decode_scopes(&scope_value).ok_or_else(ApiError::internal)?;
    let request_count: i64 = sqlx::query_scalar(
        "INSERT INTO api_auth_state \
         (token_hash, failures, failure_window_start, locked_until, rate_window_start, request_count, updated_at) \
         VALUES ($1, 0, $2, NULL, $2, 1, $2) \
         ON CONFLICT (token_hash) DO UPDATE SET \
           failures = 0, failure_window_start = $2, locked_until = NULL, \
           request_count = CASE WHEN $2 - api_auth_state.rate_window_start >= $3 \
                                THEN 1 ELSE api_auth_state.request_count + 1 END, \
           rate_window_start = CASE WHEN $2 - api_auth_state.rate_window_start >= $3 \
                                    THEN $2 ELSE api_auth_state.rate_window_start END, \
           updated_at = $2 \
         RETURNING request_count",
    )
    .bind(&token_hash)
    .bind(now)
    .bind(RATE_LIMIT_WINDOW_SECONDS)
    .fetch_one(&state.pool)
    .await?;
    audit_auth_event(
        &state.pool,
        Some(&tenant_id),
        &actor_id,
        "AUTH_SUCCESS",
        &token_hash,
        "authenticated",
    )
    .await?;
    if request_count > RATE_LIMIT_REQUESTS {
        audit_auth_event(
            &state.pool,
            Some(&tenant_id),
            &actor_id,
            "AUTH_RATE_LIMITED",
            &token_hash,
            "request_limit_exceeded",
        )
        .await?;
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "rate limit exceeded",
        ));
    }
    if !scopes.contains(&ApiScope::Admin) && !scopes.contains(&required_scope) {
        audit_auth_event(
            &state.pool,
            Some(&tenant_id),
            &actor_id,
            "AUTH_SCOPE_DENIED",
            &token_hash,
            required_scope.as_str(),
        )
        .await?;
        return Err(ApiError::new(StatusCode::FORBIDDEN, "insufficient scope"));
    }
    Ok(TenantPrincipal {
        tenant_id,
        actor_id,
        token_id,
        scopes,
    })
}

async fn audit_auth_event(
    pool: &AnyPool,
    tenant_id: Option<&str>,
    actor: &str,
    action: &str,
    token_hash: &str,
    detail: &str,
) -> Result<(), ApiError> {
    sqlx::query(
        "INSERT INTO audit_log (id, tenant_id, actor, action, entity, entity_id, detail_json, at) \
         VALUES ($1, $2, $3, $4, 'API_TOKEN', $5, $6, CAST(CURRENT_TIMESTAMP AS TEXT))",
    )
    .bind(Uuid::new_v4().to_string())
    .bind(tenant_id)
    .bind(actor)
    .bind(action)
    .bind(token_hash)
    .bind(json!({ "detail": detail }).to_string())
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn connect_database(database_url: &str) -> Result<AnyPool> {
    sqlx::any::install_default_drivers();
    Ok(AnyPoolOptions::new()
        .max_connections(10)
        .connect(database_url)
        .await?)
}

/// Spec OpenAPI commitee, servie telle quelle par `GET /openapi.json`.
/// Elle doit couvrir exactement `API_ROUTES` : le test
/// `openapi_spec_covers_all_routes` casse la CI sinon.
const OPENAPI_SPEC: &str = include_str!("../../../specs/openapi.json");

/// Routes exposees par l'API, en syntaxe axum. Source unique partagee par le
/// routeur et le test de couverture du contrat OpenAPI.
pub const API_ROUTES: &[&str] = &[
    "/auth/rotate",
    "/documents",
    "/documents/:id",
    "/hitl",
    "/hitl/count",
    "/hitl/:task_id",
    "/hitl/:task_id/approve",
    "/hitl/:task_id/correct",
    "/hitl/:task_id/reject",
    "/openapi.json",
    "/tenants",
    "/tenants/:tenant_id/financial-accounts/:financial_account_id/statement-lines",
    "/tenants/:tenant_id/match-suggestions",
    "/tenants/:tenant_id/statement-lines/:line_id/match",
    "/tenants/:tenant_id/statement-lines/:line_id/ignore",
    "/tenants/:tenant_id/statement-lines/:line_id/split",
];

async fn openapi_spec() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "application/json")], OPENAPI_SPEC)
}

/// Verifie que le tenant du chemin correspond au tenant du jeton (403 sinon).
fn require_tenant_path(principal: &TenantPrincipal, tenant_id: &str) -> Result<(), ApiError> {
    if principal.tenant_id != tenant_id {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "tenant path mismatch"));
    }
    Ok(())
}

#[derive(Deserialize)]
struct StatementLinesQuery {
    match_status: Option<String>,
    from: Option<String>,
    to: Option<String>,
}

fn statement_line_json(row: &sqlx::any::AnyRow) -> Result<Value, sqlx::Error> {
    Ok(json!({
        "id": row.try_get::<String, _>("id")?,
        "financial_account_id": row.try_get::<String, _>("financial_account_id")?,
        "document_id": row.try_get::<String, _>("document_id")?,
        "line_no": row.try_get::<i32, _>("line_no")?,
        "value_date": row.try_get::<String, _>("value_date")?,
        "label": row.try_get::<String, _>("label")?,
        "amount_xof": row.try_get::<i64, _>("amount_xof")?.to_string(),
        "balance_after_xof": row
            .try_get::<Option<i64>, _>("balance_after_xof")?
            .map(|value| value.to_string()),
        "counterparty": row.try_get::<Option<String>, _>("counterparty")?,
        "bank_ref": row.try_get::<Option<String>, _>("bank_ref")?,
        "is_fee": row.try_get::<i32, _>("is_fee")? != 0,
        "match_status": row.try_get::<String, _>("match_status")?,
        "matched_entry_id": row.try_get::<Option<String>, _>("matched_entry_id")?,
    }))
}

async fn list_statement_lines(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, financial_account_id)): Path<(String, String)>,
    Query(query): Query<StatementLinesQuery>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let account_exists: Option<String> =
        sqlx::query_scalar("SELECT id FROM financial_accounts WHERE tenant_id = $1 AND id = $2")
            .bind(&tenant_id)
            .bind(&financial_account_id)
            .fetch_optional(&state.pool)
            .await?;
    if account_exists.is_none() {
        return Err(not_found());
    }
    if let Some(status) = &query.match_status {
        if !matches!(
            status.as_str(),
            "UNMATCHED" | "SUGGESTED" | "MATCHED" | "IGNORED"
        ) {
            return Err(bad_request("invalid match_status"));
        }
    }
    let rows = sqlx::query(
        "SELECT id, financial_account_id, document_id, line_no, value_date, label,          amount_xof, balance_after_xof, counterparty, bank_ref, is_fee, match_status,          matched_entry_id FROM statement_lines          WHERE tenant_id = $1 AND financial_account_id = $2          AND ($3 IS NULL OR match_status = $3)          AND ($4 IS NULL OR value_date >= $4)          AND ($5 IS NULL OR value_date <= $5)          ORDER BY value_date, line_no, id",
    )
    .bind(&tenant_id)
    .bind(&financial_account_id)
    .bind(query.match_status.as_deref())
    .bind(query.from.as_deref())
    .bind(query.to.as_deref())
    .fetch_all(&state.pool)
    .await?;
    let lines = rows
        .iter()
        .map(statement_line_json)
        .collect::<Result<Vec<_>, sqlx::Error>>()?;
    Ok(Json(json!({ "lines": lines })))
}

#[derive(Deserialize)]
struct MatchSuggestionsQuery {
    statement_line_id: String,
}

async fn list_match_suggestions(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(tenant_id): Path<String>,
    Query(query): Query<MatchSuggestionsQuery>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let line_exists: Option<String> =
        sqlx::query_scalar("SELECT id FROM statement_lines WHERE tenant_id = $1 AND id = $2")
            .bind(&tenant_id)
            .bind(&query.statement_line_id)
            .fetch_optional(&state.pool)
            .await?;
    if line_exists.is_none() {
        return Err(not_found());
    }
    // Seules les ecritures POSTED sont candidates, meme si une suggestion plus
    // ancienne pointe vers une ecriture depuis rejetee.
    let rows = sqlx::query(
        "SELECT s.id, s.statement_line_id, s.candidate_entry_id, s.score, s.rule_applied,          s.created_at FROM match_suggestions s          JOIN journal_entries e ON e.id = s.candidate_entry_id AND e.tenant_id = s.tenant_id          WHERE s.tenant_id = $1 AND s.statement_line_id = $2 AND e.status = 'POSTED'          ORDER BY s.score DESC, s.created_at, s.id",
    )
    .bind(&tenant_id)
    .bind(&query.statement_line_id)
    .fetch_all(&state.pool)
    .await?;
    let suggestions = rows
        .iter()
        .map(|row| {
            Ok(json!({
                "id": row.try_get::<String, _>("id")?,
                "statement_line_id": row.try_get::<String, _>("statement_line_id")?,
                "candidate_entry_id": row.try_get::<String, _>("candidate_entry_id")?,
                "score": row.try_get::<i32, _>("score")?,
                "rule_applied": row.try_get::<String, _>("rule_applied")?,
                "created_at": row.try_get::<String, _>("created_at")?,
            }))
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;
    Ok(Json(json!({ "suggestions": suggestions })))
}

#[derive(Deserialize)]
struct MatchRequest {
    suggestion_id: String,
}

async fn match_statement_line(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, line_id)): Path<(String, String)>,
    Json(request): Json<MatchRequest>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let mut tx = state.pool.begin().await?;
    let suggestion = sqlx::query(
        "SELECT candidate_entry_id FROM match_suggestions          WHERE tenant_id = $1 AND id = $2 AND statement_line_id = $3",
    )
    .bind(&tenant_id)
    .bind(&request.suggestion_id)
    .bind(&line_id)
    .fetch_optional(&mut *tx)
    .await?;
    let candidate_entry_id: String = match suggestion {
        Some(row) => row.try_get("candidate_entry_id")?,
        None => return Err(not_found()),
    };
    let entry_status: Option<String> =
        sqlx::query_scalar("SELECT status FROM journal_entries WHERE tenant_id = $1 AND id = $2")
            .bind(&tenant_id)
            .bind(&candidate_entry_id)
            .fetch_optional(&mut *tx)
            .await?;
    if entry_status.as_deref() != Some("POSTED") {
        return Err(conflict("candidate entry is not posted"));
    }
    let updated = sqlx::query(
        "UPDATE statement_lines SET match_status = 'MATCHED', matched_entry_id = $1          WHERE tenant_id = $2 AND id = $3 AND match_status IN ('UNMATCHED', 'SUGGESTED')",
    )
    .bind(&candidate_entry_id)
    .bind(&tenant_id)
    .bind(&line_id)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(conflict("statement line is not matchable"));
    }
    write_audit(
        &mut tx,
        &principal,
        "MATCH",
        "STATEMENT_LINE",
        &line_id,
        json!({
            "suggestion_id": request.suggestion_id,
            "matched_entry_id": candidate_entry_id,
        }),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(json!({
        "id": line_id,
        "match_status": "MATCHED",
        "matched_entry_id": candidate_entry_id,
    })))
}

async fn ignore_statement_line(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, line_id)): Path<(String, String)>,
    Json(request): Json<ResolutionRequest>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let mut tx = state.pool.begin().await?;
    let status: Option<String> = sqlx::query_scalar(
        "SELECT match_status FROM statement_lines WHERE tenant_id = $1 AND id = $2",
    )
    .bind(&tenant_id)
    .bind(&line_id)
    .fetch_optional(&mut *tx)
    .await?;
    let status = match status {
        Some(status) => status,
        None => return Err(not_found()),
    };
    if !matches!(status.as_str(), "UNMATCHED" | "SUGGESTED") {
        return Err(conflict("statement line is not ignorable"));
    }
    sqlx::query(
        "UPDATE statement_lines SET match_status = 'IGNORED', matched_entry_id = NULL          WHERE tenant_id = $1 AND id = $2",
    )
    .bind(&tenant_id)
    .bind(&line_id)
    .execute(&mut *tx)
    .await?;
    write_audit(
        &mut tx,
        &principal,
        "IGNORE",
        "STATEMENT_LINE",
        &line_id,
        json!({ "note": request.note }),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(json!({ "id": line_id, "match_status": "IGNORED" })))
}

#[derive(Deserialize)]
struct SplitRequest {
    #[serde(deserialize_with = "de_xof")]
    fee_amount: i64,
}

async fn split_statement_line(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, line_id)): Path<(String, String)>,
    Json(request): Json<SplitRequest>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
    require_tenant_path(&principal, &tenant_id)?;
    if request.fee_amount <= 0 {
        return Err(bad_request("fee amount must be positive"));
    }
    let mut tx = state.pool.begin().await?;
    let row = sqlx::query(
        "SELECT l.financial_account_id, l.document_id, l.value_date, l.label, l.amount_xof,          l.counterparty, l.match_status, fa.kind FROM statement_lines l          JOIN financial_accounts fa ON fa.id = l.financial_account_id AND fa.tenant_id = l.tenant_id          WHERE l.tenant_id = $1 AND l.id = $2",
    )
    .bind(&tenant_id)
    .bind(&line_id)
    .fetch_optional(&mut *tx)
    .await?;
    let row = match row {
        Some(row) => row,
        None => return Err(not_found()),
    };
    let kind: String = row.try_get("kind")?;
    if kind != "MOBILE_MONEY" {
        return Err(bad_request("split only applies to mobile money lines"));
    }
    let match_status: String = row.try_get("match_status")?;
    if match_status == "MATCHED" {
        return Err(conflict("statement line already matched"));
    }
    let amount: i64 = row.try_get("amount_xof")?;
    if request.fee_amount >= amount.abs() {
        return Err(bad_request("fee amount must be below the line amount"));
    }
    // Montants signes: les frais gardent le sens de la ligne d'origine et ne
    // sont jamais fusionnes au principal (CLAUDE.md, comptes 55x et 6317).
    let sign: i64 = if amount < 0 { -1 } else { 1 };
    let fee_signed = sign * request.fee_amount;
    let principal_amount = amount - fee_signed;
    let document_id: String = row.try_get("document_id")?;
    let next_line_no: i32 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(line_no), 0) + 1 FROM statement_lines          WHERE tenant_id = $1 AND document_id = $2",
    )
    .bind(&tenant_id)
    .bind(&document_id)
    .fetch_one(&mut *tx)
    .await?;
    let fee_line_id = Uuid::new_v4().to_string();
    let fee_label = format!("{} (frais)", row.try_get::<String, _>("label")?);
    sqlx::query(
        "INSERT INTO statement_lines          (id, tenant_id, financial_account_id, document_id, line_no, value_date, label,           amount_xof, counterparty, is_fee, match_status, created_at)          VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 1, 'UNMATCHED',          CAST(CURRENT_TIMESTAMP AS TEXT))",
    )
    .bind(&fee_line_id)
    .bind(&tenant_id)
    .bind(row.try_get::<String, _>("financial_account_id")?)
    .bind(&document_id)
    .bind(next_line_no)
    .bind(row.try_get::<String, _>("value_date")?)
    .bind(&fee_label)
    .bind(fee_signed)
    .bind(row.try_get::<Option<String>, _>("counterparty")?)
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE statement_lines SET amount_xof = $1 WHERE tenant_id = $2 AND id = $3")
        .bind(principal_amount)
        .bind(&tenant_id)
        .bind(&line_id)
        .execute(&mut *tx)
        .await?;
    write_audit(
        &mut tx,
        &principal,
        "SPLIT",
        "STATEMENT_LINE",
        &line_id,
        json!({
            "fee_line_id": fee_line_id,
            "fee_amount": request.fee_amount.to_string(),
        }),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(json!({
        "line": { "id": line_id, "amount_xof": principal_amount.to_string() },
        "fee_line": {
            "id": fee_line_id,
            "amount_xof": fee_signed.to_string(),
            "is_fee": true,
        },
    })))
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/auth/rotate", post(rotate_token))
        .route("/documents", post(ingestion::upload_document))
        .route("/documents/:id", get(ingestion::get_document))
        .route("/hitl", get(list_tasks))
        .route("/hitl/count", get(count_tasks))
        .route("/hitl/:task_id", get(task_detail))
        .route("/hitl/:task_id/approve", post(approve_task))
        .route("/hitl/:task_id/correct", post(correct_task))
        .route("/hitl/:task_id/reject", post(reject_task))
        .route("/openapi.json", get(openapi_spec))
        .route("/tenants", post(create_tenant))
        .route(
            "/tenants/:tenant_id/financial-accounts/:financial_account_id/statement-lines",
            get(list_statement_lines),
        )
        .route(
            "/tenants/:tenant_id/match-suggestions",
            get(list_match_suggestions),
        )
        .route(
            "/tenants/:tenant_id/statement-lines/:line_id/match",
            post(match_statement_line),
        )
        .route(
            "/tenants/:tenant_id/statement-lines/:line_id/ignore",
            post(ignore_statement_line),
        )
        .route(
            "/tenants/:tenant_id/statement-lines/:line_id/split",
            post(split_statement_line),
        )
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
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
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
                "confidence_bp": row.try_get::<Option<i32>, _>("confidence_bp")?,
            }))
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;
    Ok(Json(json!({ "tasks": tasks })))
}

async fn count_tasks(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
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
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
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
                "line_no": line.try_get::<i32, _>("line_no")?,
                "account_code": line.try_get::<String, _>("account_code")?,
                "debit": line.try_get::<i64, _>("debit")?.to_string(),
                "credit": line.try_get::<i64, _>("credit")?.to_string(),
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
                "confidence_bp": run.try_get::<Option<i32>, _>("confidence_bp")?,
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
            "confidence_bp": row.try_get::<Option<i32>, _>("confidence_bp")?,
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
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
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
        &principal,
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
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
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
        &principal,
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
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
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
            &principal,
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
        &principal,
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

/// Montants XOF (i64) serialises en string dans les DTO (`"54000"`), decision
/// FRONTEND.md 0.2 #4. La deserialisation accepte aussi les entiers JSON pour
/// rester compatible avec les clients existants.
fn ser_xof<S: serde::Serializer>(value: &i64, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&value.to_string())
}

fn de_xof<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<i64, D::Error> {
    match Value::deserialize(deserializer)? {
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

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct CorrectionLine {
    pub account_code: String,
    #[serde(serialize_with = "ser_xof", deserialize_with = "de_xof")]
    pub debit: i64,
    #[serde(serialize_with = "ser_xof", deserialize_with = "de_xof")]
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
        let postable: Option<i32> =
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
        .bind(i32::try_from(index + 1).map_err(|_| bad_request("too many journal lines"))?)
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
    let confidence_bp: Option<i32> = original.try_get("confidence_bp")?;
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
    write_audit_for_tenant(
        tx,
        &principal.tenant_id,
        &principal.actor_id,
        action,
        entity,
        entity_id,
        detail,
    )
    .await
}

async fn write_audit_for_tenant(
    tx: &mut Transaction<'_, Any>,
    tenant_id: &str,
    actor: &str,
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
    .bind(tenant_id)
    .bind(actor)
    .bind(action)
    .bind(entity)
    .bind(entity_id)
    .bind(detail)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn rotate_token(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Admin).await?;
    let token = format!("ohada_{}", Uuid::new_v4().simple());
    let token_hash = hash_token(&state.token_hash_key, &token).map_err(|_| ApiError::internal())?;
    let token_id = Uuid::new_v4().to_string();
    let scopes = encode_scopes(&principal.scopes);
    let mut tx = state.pool.begin().await?;
    sqlx::query("UPDATE tenants SET id = id WHERE id = $1")
        .bind(&principal.tenant_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "UPDATE api_tokens SET revoked_at = CAST(CURRENT_TIMESTAMP AS TEXT) \
         WHERE tenant_id = $1 AND revoked_at IS NULL",
    )
    .bind(&principal.tenant_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO api_tokens (id, tenant_id, actor, token_hash, scopes, created_at) \
         VALUES ($1, $2, $3, $4, $5, CAST(CURRENT_TIMESTAMP AS TEXT))",
    )
    .bind(&token_id)
    .bind(&principal.tenant_id)
    .bind(&principal.actor_id)
    .bind(&token_hash)
    .bind(scopes)
    .execute(&mut *tx)
    .await?;
    write_audit(
        &mut tx,
        &principal,
        "TOKEN_ROTATE",
        "API_TOKEN",
        &principal.token_id,
        json!({ "new_token_id": token_id, "scopes": principal.scopes.iter().map(|scope| scope.as_str()).collect::<Vec<_>>() }),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(json!({
        "token": token,
        "scopes": principal.scopes.iter().map(|scope| scope.as_str()).collect::<Vec<_>>(),
    })))
}

fn not_found() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "task not found")
}

/// Montant XOF optionnel dans un DTO : accepte string, entier ou absence
/// (voir `de_xof` pour la convention string).
fn de_xof_opt<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<i64>, D::Error> {
    let value = Option::<Value>::deserialize(deserializer)?;
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => text
            .parse::<i64>()
            .map(Some)
            .map_err(|_| serde::de::Error::custom("invalid XOF amount string")),
        Some(Value::Number(number)) => number
            .as_i64()
            .map(Some)
            .ok_or_else(|| serde::de::Error::custom("XOF amount must be an integer")),
        Some(_) => Err(serde::de::Error::custom(
            "XOF amount must be a string or an integer",
        )),
    }
}

#[derive(Deserialize)]
struct CreateFinancialAccountRequest {
    id: Option<String>,
    kind: String,
    label: String,
    mm_operator: Option<String>,
    external_ref: Option<String>,
    ledger_account_code: String,
    journal_code: String,
}

#[derive(Deserialize)]
struct CreateTenantRequest {
    id: String,
    name: String,
    country_code: String,
    #[serde(default, deserialize_with = "de_xof_opt")]
    hitl_amount_threshold_xof: Option<i64>,
    #[serde(default)]
    financial_accounts: Vec<CreateFinancialAccountRequest>,
}

fn validate_financial_account(account: &CreateFinancialAccountRequest) -> Result<(), ApiError> {
    if account.label.trim().is_empty()
        || account.ledger_account_code.trim().is_empty()
        || account.journal_code.trim().is_empty()
        || account.id.as_ref().is_some_and(|id| id.trim().is_empty())
    {
        return Err(bad_request("financial account fields must not be empty"));
    }
    let ledger_code = account.ledger_account_code.as_str();
    match account.kind.as_str() {
        "BANK" => {
            if !ledger_code.starts_with("52") {
                return Err(bad_request(
                    "bank financial account requires a 52x ledger account",
                ));
            }
            if account.mm_operator.is_some() {
                return Err(bad_request(
                    "bank financial account must not carry a mobile money operator",
                ));
            }
        }
        "MOBILE_MONEY" => {
            if !ledger_code.starts_with("55") {
                return Err(bad_request(
                    "mobile money financial account requires a 55x ledger account",
                ));
            }
            match account.mm_operator.as_deref() {
                Some(operator) if MM_OPERATORS.contains(&operator) => {}
                _ => {
                    return Err(bad_request(
                        "mobile money financial account requires a known operator",
                    ));
                }
            }
        }
        _ => {
            return Err(bad_request(
                "financial account kind must be BANK or MOBILE_MONEY",
            ))
        }
    }
    Ok(())
}

/// `POST /tenants` (scope admin) : cree un tenant avec son `country_code`,
/// insere les journaux par defaut via `seed_default_journals`, cree les
/// comptes financiers fournis a la creation, applique le seuil HITL du
/// tenant, emet le premier jeton API (mecanisme hache, issue #35) et trace
/// la creation dans `audit_log`. Tout est realise dans une seule
/// transaction ; un doublon d'identifiant est refuse en 409.
async fn create_tenant(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<CreateTenantRequest>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Admin).await?;
    let tenant_id = request.id.trim().to_owned();
    let name = request.name.trim().to_owned();
    if tenant_id.is_empty() || name.is_empty() {
        return Err(bad_request("tenant id and name must not be empty"));
    }
    if !matches!(request.country_code.as_str(), "CI" | "TG") {
        return Err(bad_request("country_code must be CI or TG"));
    }
    let threshold = request
        .hitl_amount_threshold_xof
        .unwrap_or(DEFAULT_HITL_AMOUNT_THRESHOLD_XOF);
    if threshold < 0 {
        return Err(bad_request("hitl_amount_threshold_xof must be >= 0"));
    }
    for account in &request.financial_accounts {
        validate_financial_account(account)?;
    }

    let mut tx = state.pool.begin().await?;
    let existing: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM tenants WHERE id = $1")
        .bind(&tenant_id)
        .fetch_one(&mut *tx)
        .await?;
    if existing != 0 {
        return Err(conflict("tenant already exists"));
    }
    sqlx::query(
        "INSERT INTO tenants (id, name, country_code, hitl_amount_threshold_xof, created_at) \
         VALUES ($1, $2, $3, $4, CAST(CURRENT_TIMESTAMP AS TEXT))",
    )
    .bind(&tenant_id)
    .bind(&name)
    .bind(&request.country_code)
    .bind(threshold)
    .execute(&mut *tx)
    .await?;

    let journals = seed_default_journals(&tenant_id).map_err(|_| ApiError::internal())?;
    let mut journal_codes = Vec::with_capacity(journals.len());
    for journal in &journals {
        sqlx::query(
            "INSERT INTO journal_codes (tenant_id, code, label, kind, is_active) \
             VALUES ($1, $2, $3, $4, 1)",
        )
        .bind(&tenant_id)
        .bind(&journal.code)
        .bind(&journal.label)
        .bind(journal.kind.as_db_str())
        .execute(&mut *tx)
        .await?;
        journal_codes.push(journal.code.clone());
    }

    let mut created_accounts = Vec::with_capacity(request.financial_accounts.len());
    for account in &request.financial_accounts {
        if !journal_codes.contains(&account.journal_code) {
            return Err(bad_request(
                "financial account journal_code must be one of the seeded journals",
            ));
        }
        let postable: Option<i32> =
            sqlx::query_scalar("SELECT is_postable FROM accounts WHERE code = $1")
                .bind(&account.ledger_account_code)
                .fetch_optional(&mut *tx)
                .await?;
        if postable != Some(1) {
            return Err(bad_request("unknown or non-postable ledger account"));
        }
        let account_id = account
            .id
            .clone()
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        sqlx::query(
            "INSERT INTO financial_accounts \
             (id, tenant_id, kind, label, mm_operator, external_ref, \
              ledger_account_code, journal_code, created_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, CAST(CURRENT_TIMESTAMP AS TEXT))",
        )
        .bind(&account_id)
        .bind(&tenant_id)
        .bind(&account.kind)
        .bind(&account.label)
        .bind(&account.mm_operator)
        .bind(&account.external_ref)
        .bind(&account.ledger_account_code)
        .bind(&account.journal_code)
        .execute(&mut *tx)
        .await?;
        created_accounts.push(json!({
            "id": account_id,
            "kind": account.kind,
            "ledger_account_code": account.ledger_account_code,
            "journal_code": account.journal_code,
        }));
    }

    let token = format!("ohada_{}", Uuid::new_v4().simple());
    let token_hash = hash_token(&state.token_hash_key, &token).map_err(|_| ApiError::internal())?;
    let token_id = Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO api_tokens (id, tenant_id, actor, token_hash, scopes, created_at) \
         VALUES ($1, $2, 'admin', $3, 'admin', CAST(CURRENT_TIMESTAMP AS TEXT))",
    )
    .bind(&token_id)
    .bind(&tenant_id)
    .bind(&token_hash)
    .execute(&mut *tx)
    .await?;
    write_audit_for_tenant(
        &mut tx,
        &tenant_id,
        &principal.actor_id,
        "TENANT_CREATE",
        "TENANT",
        &tenant_id,
        json!({
            "country_code": request.country_code,
            "journals": journal_codes.len(),
            "financial_accounts": created_accounts.len(),
            "token_id": token_id,
        }),
    )
    .await?;
    tx.commit().await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "id": tenant_id,
            "name": name,
            "country_code": request.country_code,
            "hitl_amount_threshold_xof": threshold.to_string(),
            "journals": journal_codes,
            "financial_accounts": created_accounts,
            "token": token,
            "token_scopes": ["admin"],
        })),
    ))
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

    struct TestTokens {
        a: String,
        b: String,
        read_a: String,
        hash_key: Vec<u8>,
    }

    async fn test_app() -> Result<(Router, AnyPool, TestTokens)> {
        test_app_with_ingestion(None).await
    }

    async fn test_app_with_ingestion(
        ingestion: Option<ingestion::Ingestion>,
    ) -> Result<(Router, AnyPool, TestTokens)> {
        sqlx::any::install_default_drivers();
        let pool = AnyPoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await?;
        sqlx::raw_sql(
            "CREATE TABLE tenants (
                 id TEXT PRIMARY KEY, name TEXT NOT NULL,
                 country_code TEXT NOT NULL CHECK (country_code IN ('CI', 'TG')),
                 currency TEXT NOT NULL DEFAULT 'XOF' CHECK (currency = 'XOF'),
                 hitl_amount_threshold_xof BIGINT NOT NULL DEFAULT 1000000
                     CHECK (hitl_amount_threshold_xof >= 0),
                 hitl_confidence_threshold_bp INTEGER NOT NULL DEFAULT 8500
                     CHECK (hitl_confidence_threshold_bp BETWEEN 0 AND 10000),
                 created_at TEXT NOT NULL
             );
             INSERT INTO tenants (id, name, country_code, created_at)
             VALUES ('tenant-a', 'Cabinet A', 'CI', 'now'),
                    ('tenant-b', 'Cabinet B', 'TG', 'now');
             CREATE TABLE api_tokens (
                 id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL, actor TEXT NOT NULL,
                 token_hash TEXT NOT NULL UNIQUE, scopes TEXT NOT NULL,
                 created_at TEXT NOT NULL, revoked_at TEXT
             );
             CREATE TABLE api_auth_state (
                 token_hash TEXT PRIMARY KEY, failures INTEGER NOT NULL,
                 failure_window_start INTEGER NOT NULL, locked_until INTEGER,
                 rate_window_start INTEGER NOT NULL, request_count INTEGER NOT NULL,
                 updated_at INTEGER NOT NULL
             );
             CREATE TABLE journal_entries (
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
                 id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL, document_id TEXT,
                 model TEXT, schema_version TEXT, payload_json TEXT NOT NULL,
                 confidence_bp INTEGER, created_at TEXT
             );
             CREATE TABLE source_documents (
                 id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL,
                 channel TEXT NOT NULL DEFAULT 'UPLOAD',
                 storage_uri TEXT NOT NULL DEFAULT '',
                 sha256 TEXT NOT NULL DEFAULT '', mime_type TEXT NOT NULL DEFAULT 'application/pdf',
                 received_at TEXT NOT NULL DEFAULT 'now', doc_type TEXT,
                 triage_status TEXT NOT NULL DEFAULT 'RECEIVED',
                 complexity TEXT, mm_operator TEXT, error_message TEXT
             );
             CREATE TABLE audit_log (
                 id TEXT PRIMARY KEY, tenant_id TEXT, actor TEXT NOT NULL, action TEXT NOT NULL,
                 entity TEXT NOT NULL, entity_id TEXT NOT NULL, detail_json TEXT, at TEXT NOT NULL
             );
             CREATE TABLE accounts (code TEXT PRIMARY KEY, is_postable INTEGER NOT NULL);
             CREATE TABLE journal_codes (
                 tenant_id TEXT NOT NULL, code TEXT NOT NULL, label TEXT NOT NULL,
                 kind TEXT NOT NULL, is_active INTEGER NOT NULL DEFAULT 1
             );
             CREATE TABLE financial_accounts (
                 id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL, kind TEXT NOT NULL,
                 label TEXT NOT NULL, mm_operator TEXT, external_ref TEXT,
                 ledger_account_code TEXT NOT NULL, journal_code TEXT NOT NULL,
                 is_active INTEGER NOT NULL DEFAULT 1, created_at TEXT NOT NULL
             );
             CREATE TABLE statement_lines (
                 id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL,
                 financial_account_id TEXT NOT NULL, document_id TEXT NOT NULL,
                 line_no INTEGER NOT NULL, value_date TEXT NOT NULL, label TEXT NOT NULL,
                 amount_xof INTEGER NOT NULL, balance_after_xof INTEGER,
                 counterparty TEXT, bank_ref TEXT, is_fee INTEGER NOT NULL DEFAULT 0,
                 match_status TEXT NOT NULL DEFAULT 'UNMATCHED',
                 matched_entry_id TEXT, created_at TEXT NOT NULL
             );
             CREATE TABLE match_suggestions (
                 id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL,
                 statement_line_id TEXT NOT NULL, candidate_entry_id TEXT NOT NULL,
                 score INTEGER NOT NULL, rule_applied TEXT NOT NULL, created_at TEXT NOT NULL
             );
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
        sqlx::query(
            "INSERT INTO accounts (code, is_postable) VALUES ('6317', 1), ('55', 1),
             ('4452', 1), ('401', 1), ('601', 1), ('521', 1), ('551', 1)",
        )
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
            sqlx::raw_sql(&format!(
                "INSERT INTO journal_codes (tenant_id, code, label, kind) \
                 VALUES ('{t}', 'BQ', 'Journal de banque', 'BANK'), \
                        ('{t}', 'MM', 'Journal Mobile Money', 'MOBILE_MONEY');
                 INSERT INTO source_documents (id, tenant_id) VALUES ('doc-{t}', '{t}');
                 INSERT INTO financial_accounts
                 (id, tenant_id, kind, label, ledger_account_code, journal_code, created_at)
                 VALUES ('fa-bank-{t}', '{t}', 'BANK', 'banque test', '521', 'BQ', 'now'),
                        ('fa-mm-{t}', '{t}', 'MOBILE_MONEY', 'wave test', '55', 'MM', 'now');
                 UPDATE financial_accounts SET mm_operator = 'WAVE' WHERE id = 'fa-mm-{t}';
                 INSERT INTO journal_entries
                 (id, tenant_id, journal_code, entry_date, description, status, created_at)
                 VALUES ('posted-1-{t}', '{t}', 'OD', '2026-01-01', 'posted entry', 'POSTED', 'now'),
                        ('posted-2-{t}', '{t}', 'OD', '2026-01-02', 'posted entry 2', 'POSTED', 'now');
                 INSERT INTO statement_lines
                 (id, tenant_id, financial_account_id, document_id, line_no, value_date,
                  label, amount_xof, bank_ref, created_at)
                 VALUES ('sl-1-{t}', '{t}', 'fa-bank-{t}', 'doc-{t}', 1, '2026-01-02',
                         'virement client', 54000, 'REF-1', 'now'),
                        ('sl-2-{t}', '{t}', 'fa-mm-{t}', 'doc-{t}', 2, '2026-01-03',
                         'paiement wave', -10000, NULL, 'now');
                 INSERT INTO match_suggestions
                 (id, tenant_id, statement_line_id, candidate_entry_id, score, rule_applied, created_at)
                 VALUES ('sug-1-{t}', '{t}', 'sl-1-{t}', 'posted-1-{t}', 10000, 'SAME_REFERENCE', 'now'),
                        ('sug-2-{t}', '{t}', 'sl-1-{t}', 'posted-2-{t}', 9000, 'AMOUNT_DATE', 'now'),
                        ('sug-3-{t}', '{t}', 'sl-1-{t}', 'entry-{t}', 8000, 'MOBILE_MONEY_SPLIT', 'now');",
                t = tenant_id
            ))
            .execute(&pool)
            .await?;
        }
        let tokens = TestTokens {
            a: Uuid::new_v4().simple().to_string(),
            b: Uuid::new_v4().simple().to_string(),
            read_a: Uuid::new_v4().simple().to_string(),
            hash_key: Uuid::new_v4().to_string().into_bytes(),
        };
        let mut state = AppState::new(pool.clone(), tokens.hash_key.clone())?;
        if let Some(ingestion) = ingestion {
            state = state.with_ingestion(ingestion);
        }
        state
            .bootstrap_tokens(vec![
                TenantCredential {
                    tenant_id: "tenant-a".to_owned(),
                    actor_id: "reviewer-a".to_owned(),
                    token: tokens.a.clone(),
                    scopes: vec![ApiScope::Admin],
                },
                TenantCredential {
                    tenant_id: "tenant-b".to_owned(),
                    actor_id: "reviewer-b".to_owned(),
                    token: tokens.b.clone(),
                    scopes: vec![ApiScope::Admin],
                },
                TenantCredential {
                    tenant_id: "tenant-a".to_owned(),
                    actor_id: "reader-a".to_owned(),
                    token: tokens.read_a.clone(),
                    scopes: vec![ApiScope::Read],
                },
            ])
            .await?;
        Ok((router(state), pool, tokens))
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
        let (app, pool, tokens) = test_app().await?;
        let list = request(app.clone(), &tokens.a, "GET", "/hitl", "").await;
        assert_eq!(list.status(), StatusCode::OK);
        let body = to_bytes(list.into_body(), usize::MAX).await?;
        let value: Value = serde_json::from_slice(&body)?;
        assert_eq!(value["tasks"].as_array().map(Vec::len), Some(1));
        assert_eq!(value["tasks"][0]["id"], "task-tenant-a");

        let cross_tenant = request(app.clone(), &tokens.a, "GET", "/hitl/task-tenant-b", "").await;
        assert_eq!(cross_tenant.status(), StatusCode::NOT_FOUND);
        let tenant_b_list = request(app.clone(), &tokens.b, "GET", "/hitl", "").await;
        let tenant_b_value: Value =
            serde_json::from_slice(&to_bytes(tenant_b_list.into_body(), usize::MAX).await?)?;
        assert_eq!(tenant_b_value["tasks"][0]["id"], "task-tenant-b");

        let approved = request(
            app.clone(),
            &tokens.a,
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
    async fn tenant_creation_seeds_journals_accounts_threshold_token_and_audits() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        let response = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants",
            r#"{
                "id": "tenant-c", "name": "Cabinet C", "country_code": "CI",
                "financial_accounts": [
                    {"id": "fa-bank-c", "kind": "BANK", "label": "SGBCI courant",
                     "ledger_account_code": "521", "journal_code": "BQ"},
                    {"id": "fa-mm-c", "kind": "MOBILE_MONEY", "label": "Wave entreprise",
                     "mm_operator": "WAVE", "ledger_account_code": "551", "journal_code": "MM"}
                ]
            }"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::CREATED);
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        assert_eq!(value["id"], "tenant-c");
        assert_eq!(value["country_code"], "CI");
        assert_eq!(value["hitl_amount_threshold_xof"], "1000000");
        assert_eq!(
            value["journals"].as_array().map(Vec::len),
            Some(7),
            "all default journals are seeded"
        );
        for code in ["HA", "VE", "BQ", "CA", "OD", "AN", "MM"] {
            assert!(value["journals"]
                .as_array()
                .is_some_and(|journals| journals.iter().any(|journal| journal == code)));
        }
        assert_eq!(
            value["financial_accounts"].as_array().map(Vec::len),
            Some(2)
        );
        let token = value["token"].as_str().expect("first token returned once");
        assert!(token.starts_with("ohada_"));
        assert_eq!(value["token_scopes"], json!(["admin"]));

        let tenant: (String, i64) = sqlx::query_as(
            "SELECT country_code, hitl_amount_threshold_xof FROM tenants WHERE id = 'tenant-c'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(tenant, ("CI".to_owned(), 1_000_000));
        let journal_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM journal_codes WHERE tenant_id = 'tenant-c'")
                .fetch_one(&pool)
                .await?;
        assert_eq!(journal_count, 7);
        let journal_kinds: Vec<String> = sqlx::query_scalar(
            "SELECT kind FROM journal_codes WHERE tenant_id = 'tenant-c' ORDER BY code",
        )
        .fetch_all(&pool)
        .await?;
        assert_eq!(
            journal_kinds,
            [
                "OPENING",
                "BANK",
                "CASH",
                "PURCHASES",
                "MOBILE_MONEY",
                "MISC",
                "SALES"
            ]
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>()
        );
        let account_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM financial_accounts WHERE tenant_id = 'tenant-c'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(account_count, 2);
        let other_tenant_journals: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM journal_codes WHERE tenant_id = 'tenant-a'")
                .fetch_one(&pool)
                .await?;
        assert_eq!(other_tenant_journals, 2, "other tenants are untouched");
        let stored_hash: String =
            sqlx::query_scalar("SELECT token_hash FROM api_tokens WHERE tenant_id = 'tenant-c'")
                .fetch_one(&pool)
                .await?;
        assert_ne!(stored_hash, token, "only the token hash is stored");
        let audit: (String, String) = sqlx::query_as(
            "SELECT action, entity FROM audit_log \
             WHERE tenant_id = 'tenant-c' AND action = 'TENANT_CREATE'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(audit, ("TENANT_CREATE".to_owned(), "TENANT".to_owned()));

        // Le premier jeton authentifie le nouveau tenant.
        let list = request(app.clone(), token, "GET", "/hitl", "").await;
        assert_eq!(list.status(), StatusCode::OK);

        // Doublon refuse proprement, sans effet de bord.
        let duplicate = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants",
            r#"{"id": "tenant-c", "name": "Cabinet C", "country_code": "CI"}"#,
        )
        .await;
        assert_eq!(duplicate.status(), StatusCode::CONFLICT);
        let tenant_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM tenants WHERE id = 'tenant-c'")
                .fetch_one(&pool)
                .await?;
        assert_eq!(tenant_count, 1);

        // Pays invalide et seuil explicite a zero (desactive).
        let invalid_country = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants",
            r#"{"id": "tenant-d", "name": "Cabinet D", "country_code": "FR"}"#,
        )
        .await;
        assert_eq!(invalid_country.status(), StatusCode::BAD_REQUEST);
        let disabled = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants",
            r#"{"id": "tenant-d", "name": "Cabinet D", "country_code": "TG",
                "hitl_amount_threshold_xof": "0"}"#,
        )
        .await;
        assert_eq!(disabled.status(), StatusCode::CREATED);
        let disabled_value: Value =
            serde_json::from_slice(&to_bytes(disabled.into_body(), usize::MAX).await?)?;
        assert_eq!(disabled_value["hitl_amount_threshold_xof"], "0");
        Ok(())
    }

    #[tokio::test]
    async fn correction_posts_and_records_audit() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        let response = request(
            app,
            &tokens.a,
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
        let action: String = sqlx::query_scalar(
            "SELECT action FROM audit_log WHERE tenant_id = 'tenant-a' AND action = 'CORRECT'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(action, "CORRECT");
        Ok(())
    }

    #[tokio::test]
    async fn task_detail_returns_extraction_imputation_and_reasons() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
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

        let response = request(app, &tokens.a, "GET", "/hitl/task-tenant-a", "").await;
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
        let (app, pool, tokens) = test_app().await?;
        let response = request(
            app,
            &tokens.a,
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
        let audit_action: String = sqlx::query_scalar(
            "SELECT action FROM audit_log WHERE tenant_id = 'tenant-a' AND action = 'REJECT'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(audit_action, "REJECT");
        Ok(())
    }

    #[tokio::test]
    async fn posted_correction_creates_a_reversal_without_editing_original() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        let approved = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/hitl/task-tenant-a/approve",
            r#"{}"#,
        )
        .await;
        assert_eq!(approved.status(), StatusCode::OK);

        let response = request(
            app,
            &tokens.a,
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
        let (app, pool, tokens) = test_app().await?;
        let state = AppState::new(pool, tokens.hash_key.clone())?;
        let mut receiver = state.subscribe_pending_hitl();
        state.notify_pending_hitl("tenant-a", "task-tenant-a");
        assert_eq!(receiver.recv().await?.task_id, "task-tenant-a");

        let count = request(app, &tokens.a, "GET", "/hitl/count", "").await;
        let value: Value = serde_json::from_slice(&to_bytes(count.into_body(), usize::MAX).await?)?;
        assert_eq!(value["count"], 1);
        Ok(())
    }

    #[tokio::test]
    async fn rotation_revokes_old_token_and_audits_without_storing_plaintext() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        let response = request(app.clone(), &tokens.a, "POST", "/auth/rotate", "").await;
        assert_eq!(response.status(), StatusCode::OK);
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        let replacement = value["token"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("rotation response omitted token"))?;

        let old_token = request(app.clone(), &tokens.a, "GET", "/hitl", "").await;
        assert_eq!(old_token.status(), StatusCode::UNAUTHORIZED);
        let new_token = request(app.clone(), replacement, "GET", "/hitl", "").await;
        assert_eq!(new_token.status(), StatusCode::OK);

        let stored_hash: String = sqlx::query_scalar(
            "SELECT token_hash FROM api_tokens WHERE tenant_id = 'tenant-a' AND revoked_at IS NULL",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(stored_hash, hash_token(&tokens.hash_key, replacement)?);
        assert_ne!(stored_hash, replacement);
        let revoked: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM api_tokens WHERE token_hash = $1 AND revoked_at IS NOT NULL",
        )
        .bind(hash_token(&tokens.hash_key, &tokens.a)?)
        .fetch_one(&pool)
        .await?;
        assert_eq!(revoked, 1);
        let restarted = router(AppState::new(pool.clone(), tokens.hash_key.clone())?);
        let bootstrap = AppState::new(pool.clone(), tokens.hash_key.clone())?;
        bootstrap
            .bootstrap_tokens(vec![TenantCredential {
                tenant_id: "tenant-a".to_owned(),
                actor_id: "reviewer-a".to_owned(),
                token: tokens.a.clone(),
                scopes: vec![ApiScope::Admin],
            }])
            .await?;
        let old_after_restart = request(restarted, &tokens.a, "GET", "/hitl", "").await;
        assert_eq!(old_after_restart.status(), StatusCode::UNAUTHORIZED);
        let rotations: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log WHERE tenant_id = 'tenant-a' AND action = 'TOKEN_ROTATE'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(rotations, 1);
        Ok(())
    }

    #[tokio::test]
    async fn unknown_tokens_are_rejected_and_audited() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        let unknown = Uuid::new_v4().simple().to_string();
        let response = request(app, &unknown, "GET", "/hitl", "").await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        let (tenant_id, action): (Option<String>, String) =
            sqlx::query_as("SELECT tenant_id, action FROM audit_log WHERE entity_id = $1")
                .bind(hash_token(&tokens.hash_key, &unknown)?)
                .fetch_one(&pool)
                .await?;
        assert_eq!(tenant_id, None);
        assert_eq!(action, "AUTH_FAILURE");
        Ok(())
    }

    #[tokio::test]
    async fn insufficient_scope_is_forbidden_and_audited() -> Result<()> {
        let (_, pool, tokens) = test_app().await?;
        let token = Uuid::new_v4().simple().to_string();
        sqlx::query(
            "INSERT INTO api_tokens (id, tenant_id, actor, token_hash, scopes, created_at) \
             VALUES ($1, 'tenant-a', 'reader', $2, 'read', 'now')",
        )
        .bind(Uuid::new_v4().to_string())
        .bind(hash_token(&tokens.hash_key, &token)?)
        .execute(&pool)
        .await?;
        let app = router(AppState::new(pool.clone(), tokens.hash_key.clone())?);

        let read = request(app.clone(), &token, "GET", "/hitl", "").await;
        assert_eq!(read.status(), StatusCode::OK);
        let write = request(app, &token, "POST", "/hitl/task-tenant-a/approve", "{}").await;
        assert_eq!(write.status(), StatusCode::FORBIDDEN);
        let denied: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log WHERE tenant_id = 'tenant-a' AND action = 'AUTH_SCOPE_DENIED'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(denied, 1);
        Ok(())
    }

    #[tokio::test]
    async fn repeated_authentication_failures_trigger_temporary_lockout() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        let second_app = router(AppState::new(pool.clone(), tokens.hash_key.clone())?);
        let unknown = Uuid::new_v4().simple().to_string();
        for attempt in 0..AUTH_FAILURE_LIMIT {
            let current_app = if attempt % 2 == 0 {
                app.clone()
            } else {
                second_app.clone()
            };
            let response = request(current_app, &unknown, "GET", "/hitl", "").await;
            let expected = if attempt + 1 == AUTH_FAILURE_LIMIT {
                StatusCode::LOCKED
            } else {
                StatusCode::UNAUTHORIZED
            };
            assert_eq!(response.status(), expected);
        }
        let locked = request(second_app, &unknown, "GET", "/hitl", "").await;
        assert_eq!(locked.status(), StatusCode::LOCKED);
        let lockouts: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log WHERE action = 'AUTH_LOCKOUT' AND entity_id = $1",
        )
        .bind(hash_token(&tokens.hash_key, &unknown)?)
        .fetch_one(&pool)
        .await?;
        assert_eq!(lockouts, 1);
        let failures: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log WHERE action = 'AUTH_FAILURE' AND entity_id = $1",
        )
        .bind(hash_token(&tokens.hash_key, &unknown)?)
        .fetch_one(&pool)
        .await?;
        assert_eq!(failures, i64::from(AUTH_FAILURE_LIMIT) + 1);
        Ok(())
    }

    #[tokio::test]
    async fn authenticated_requests_are_rate_limited_per_token() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        let second_app = router(AppState::new(pool, tokens.hash_key.clone())?);
        for request_number in 0..RATE_LIMIT_REQUESTS {
            let current_app = if request_number % 2 == 0 {
                app.clone()
            } else {
                second_app.clone()
            };
            let response = request(current_app, &tokens.a, "GET", "/hitl/count", "").await;
            assert_eq!(response.status(), StatusCode::OK);
        }
        let limited = request(second_app, &tokens.a, "GET", "/hitl/count", "").await;
        assert_eq!(limited.status(), StatusCode::TOO_MANY_REQUESTS);
        Ok(())
    }

    #[test]
    fn credentials_reject_malformed_records() {
        assert!(parse_tenant_credentials("tenant:actor").is_err());
        let token = Uuid::new_v4().simple().to_string();
        let legacy = parse_tenant_credentials(&format!("tenant:actor:{token}"));
        assert!(legacy
            .as_ref()
            .is_ok_and(|values| values.len() == 1 && values[0].scopes == [ApiScope::Read]));
        let scoped = parse_tenant_credentials(&format!("tenant:actor:read,hitl:{token}"));
        assert!(scoped.as_ref().is_ok_and(|values| {
            values.len() == 1 && values[0].scopes == [ApiScope::Read, ApiScope::Hitl]
        }));
        assert!(parse_tenant_credentials(&format!("tenant:actor:write:{token}")).is_err());
    }

    // --- Document ingestion (#36) ---------------------------------------

    use core_accounting::{
        AccountCatalog, AccountCode, ConfidenceBp, EntryIdGenerator, EntryKind, EntryPolicyContext,
        JournalEntryDraft, JournalKind, JournalLine, JournalRoute, LineRole, Side, Xof,
    };
    use ingestion::{persist_entry_generation, EntryStage, EntryStageOutcome, Ingestion};
    use std::path::PathBuf;

    /// Same valid invoice payload as the ai-pipeline fixtures (no
    /// e-invoice, CI): the fixture entry stage routes it to HITL.
    const INVOICE_EXTRACTION: &str = r#"{
      "schema_version":"1","document_type":"PURCHASE_INVOICE","currency":"XOF",
      "supplier":{"name":"Fournisseur","tax_id":null,"tax_id_kind":"ABSENT","confidence_bp":9000},
      "document":{"number":"F-1","issue_date":"2026-01-01","confidence_bp":9000},
      "lines":[{"line_ref":"L1","description":"Service","amount_ht":1000,"vat_rate_printed_pct":18,
        "vat_amount":180,"amount_ttc":1180,"confidence_bp":9500}],
      "totals":{"total_ht":1000,"total_vat":180,"total_ttc":1180,"arithmetic_consistent":false},
      "e_invoice":{"kind":"NONE","qr_code_present":false,"evidence":""},
      "tg_tax_attestation":{"status":"NOT_APPLICABLE"},
      "mobile_money":{"is_mobile_money":false},
      "quality":{"overall_confidence_bp":9500,"flags":[]}
    }"#;

    const STATEMENT_EXTRACTION: &str = r#"{
      "schema_version":"1","document_type":"BANK_STATEMENT","currency":"XOF",
      "financial_account":{"kind":"BANK","account_name":null,"account_ref":null,"operator":null},
      "period":{"start_date":"2026-01-01","end_date":"2026-01-31"},
      "opening_balance_xof":1000,"closing_balance_xof":1180,
      "lines":[{"line_no":1,"value_date":"2026-01-02","label":"Virement","amount_xof":180,
        "balance_after_xof":1180,"bank_ref":null,"is_fee":false,"counterparty":null,"confidence_bp":9000}],
      "flags":[],"overall_confidence_bp":9500
    }"#;

    struct MockJev(ai_pipeline::JevTriage);

    impl ai_pipeline::JevClient for MockJev {
        fn triage(
            &self,
            _document: &ai_pipeline::DocumentInput,
        ) -> Result<ai_pipeline::JevTriage, ai_pipeline::PipelineError> {
            Ok(self.0.clone())
        }
    }

    struct MockGemini {
        response: String,
    }

    impl ai_pipeline::GeminiClient for MockGemini {
        fn extract(
            &self,
            _request: ai_pipeline::GeminiRequest<'_>,
        ) -> Result<String, ai_pipeline::PipelineError> {
            Ok(self.response.clone())
        }
    }

    struct FailingGemini;

    impl ai_pipeline::GeminiClient for FailingGemini {
        fn extract(
            &self,
            _request: ai_pipeline::GeminiRequest<'_>,
        ) -> Result<String, ai_pipeline::PipelineError> {
            Err(ai_pipeline::PipelineError::InvalidJson)
        }
    }

    struct FixtureCatalog;

    impl AccountCatalog for FixtureCatalog {
        fn contains(&self, code: &AccountCode) -> bool {
            matches!(code.as_str(), "601" | "4452" | "401")
        }
    }

    struct UuidEntryIds;

    impl EntryIdGenerator for UuidEntryIds {
        fn next_id(&mut self) -> String {
            Uuid::new_v4().to_string()
        }
    }

    /// Test-only entry stage: builds a balanced draft from the invoice
    /// totals (601 HT / 4452 VAT / 401 TTC) and runs the production
    /// `generate_entry` + persistence. It proves the ingestion ->
    /// decision -> HITL wiring; it is NOT a production draft builder
    /// (real accounts come from imputation, which needs an embedding
    /// provider that does not exist yet — see `ingestion.rs`).
    struct FixtureEntryStage;

    impl EntryStage for FixtureEntryStage {
        #[allow(clippy::too_many_arguments)]
        fn process<'a>(
            &'a self,
            pool: &'a AnyPool,
            tenant_id: &'a str,
            document_id: &'a str,
            extraction_id: &'a str,
            payload: &'a Value,
            confidence_bp: u16,
            country: core_accounting::CountryCode,
            settings: core_accounting::TenantHitlSettings,
            now: &'a str,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<Output = Result<Option<EntryStageOutcome>, ApiError>>
                    + Send
                    + 'a,
            >,
        > {
            Box::pin(async move {
                if payload["document_type"].as_str() != Some("PURCHASE_INVOICE") {
                    return Ok(None);
                }
                let total_ht = payload["totals"]["total_ht"].as_i64().unwrap_or(0);
                let total_vat = payload["totals"]["total_vat"].as_i64().unwrap_or(0);
                let total_ttc = payload["totals"]["total_ttc"].as_i64().unwrap_or(0);
                let entry_date = payload["document"]["issue_date"]
                    .as_str()
                    .unwrap_or("2026-01-01")
                    .to_owned();
                let description = format!(
                    "{} {}",
                    payload["supplier"]["name"].as_str().unwrap_or(""),
                    payload["document"]["number"].as_str().unwrap_or("")
                );
                let mut lines = vec![JournalLine {
                    line_no: 1,
                    account: AccountCode::new("601").map_err(|_| ApiError::internal())?,
                    side: Side::Debit,
                    amount: Xof(total_ht),
                    role: LineRole::Principal,
                    third_party_id: None,
                    label: None,
                    tax_rule_id: None,
                }];
                if total_vat > 0 {
                    lines.push(JournalLine {
                        line_no: 2,
                        account: AccountCode::new("4452").map_err(|_| ApiError::internal())?,
                        side: Side::Debit,
                        amount: Xof(total_vat),
                        role: LineRole::VatInput,
                        third_party_id: None,
                        label: None,
                        tax_rule_id: None,
                    });
                }
                lines.push(JournalLine {
                    line_no: 3,
                    account: AccountCode::new("401").map_err(|_| ApiError::internal())?,
                    side: Side::Credit,
                    amount: Xof(total_ttc),
                    role: LineRole::ThirdParty,
                    third_party_id: None,
                    label: None,
                    tax_rule_id: None,
                });
                let draft = JournalEntryDraft {
                    id: Uuid::new_v4().to_string(),
                    tenant_id: tenant_id.to_owned(),
                    journal_code: "HA".to_owned(),
                    entry_date: entry_date.clone(),
                    description,
                    document_id: Some(document_id.to_owned()),
                    reverses_entry_id: None,
                    confidence: ConfidenceBp::new(confidence_bp).ok(),
                    lines,
                };
                let context = EntryPolicyContext {
                    country,
                    entry_kind: EntryKind::PurchaseInvoice,
                    entry_date,
                    created_at: now.to_owned(),
                    decision_amount_xof: Xof(total_ttc),
                    purchase_invoice_with_vat: total_vat > 0,
                    electronic_invoice_present: payload["e_invoice"]["kind"].as_str()
                        != Some("NONE"),
                    supplier_known: payload["supplier"]["name"].as_str().is_some(),
                    supplier_has_tax_id: payload["supplier"]["tax_id"].as_str().is_some(),
                    ci_exemption: None,
                    tax_attestation_expires_on: None,
                    unverified_tax_rule_ids: Vec::new(),
                };
                let mut ids = UuidEntryIds;
                let generation = core_accounting::generate_entry(
                    draft,
                    JournalRoute::Invoice {
                        code: "HA".to_owned(),
                        kind: JournalKind::Purchases,
                    },
                    &context,
                    settings,
                    &FixtureCatalog,
                    &mut ids,
                )
                .map_err(|_| ApiError::internal())?;
                let outcome =
                    persist_entry_generation(pool, tenant_id, extraction_id, &generation, now)
                        .await?;
                Ok(Some(outcome))
            })
        }
    }

    fn test_storage_dir() -> PathBuf {
        std::env::temp_dir().join(format!("ohada-ingest-test-{}", Uuid::new_v4().simple()))
    }

    fn invoice_triage() -> ai_pipeline::JevTriage {
        ai_pipeline::JevTriage {
            is_accounting_document: true,
            document_type: Some(ai_pipeline::DocumentType::PurchaseInvoice),
            complexity: Some(ai_pipeline::DocumentComplexity::Simple),
        }
    }

    fn invoice_ingestion(storage_dir: PathBuf) -> Ingestion {
        Ingestion {
            storage_dir,
            jev: Arc::new(MockJev(invoice_triage())),
            gemini: Arc::new(MockGemini {
                response: INVOICE_EXTRACTION.to_owned(),
            }),
            entry_stage: Arc::new(FixtureEntryStage),
        }
    }

    async fn request_raw(
        app: Router,
        token: &str,
        method: &str,
        uri: &str,
        content_type: &str,
        body: Vec<u8>,
    ) -> Response {
        app.oneshot(
            Request::builder()
                .method(method)
                .uri(uri)
                .header(header::AUTHORIZATION, ["Bearer ", token].concat())
                .header(header::CONTENT_TYPE, content_type)
                .body(Body::from(body))
                .expect("test request is valid"),
        )
        .await
        .expect("router response")
    }

    fn multipart_body(
        boundary: &str,
        file_bytes: &[u8],
        filename: &str,
        mime: &str,
        financial_account_id: Option<&str>,
    ) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\nContent-Type: {mime}\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(file_bytes);
        body.extend_from_slice(b"\r\n");
        if let Some(account) = financial_account_id {
            body.extend_from_slice(
                format!(
                    "--{boundary}\r\nContent-Disposition: form-data; name=\"financial_account_id\"\r\n\r\n{account}\r\n"
                )
                .as_bytes(),
            );
        }
        body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
        body
    }

    async fn upload(
        app: Router,
        token: &str,
        uri: &str,
        content_type: &str,
        body: Vec<u8>,
    ) -> (StatusCode, Value) {
        let response = request_raw(app, token, "POST", uri, content_type, body).await;
        let status = response.status();
        let value: Value = serde_json::from_slice(
            &to_bytes(response.into_body(), usize::MAX)
                .await
                .expect("response body"),
        )
        .expect("response is JSON");
        (status, value)
    }

    async fn fetch_json(app: Router, token: &str, uri: &str) -> (StatusCode, Value) {
        let response = request(app, token, "GET", uri, "").await;
        let status = response.status();
        let value: Value = serde_json::from_slice(
            &to_bytes(response.into_body(), usize::MAX)
                .await
                .expect("response body"),
        )
        .expect("response is JSON");
        (status, value)
    }

    #[tokio::test]
    async fn upload_invoice_reaches_pending_hitl_visible_via_hitl_endpoints() -> Result<()> {
        let storage_dir = test_storage_dir();
        let (app, pool, tokens) =
            test_app_with_ingestion(Some(invoice_ingestion(storage_dir.clone()))).await?;
        let boundary = "----testboundary";
        let body = multipart_body(
            boundary,
            b"%PDF-1.4 fake invoice",
            "facture.pdf",
            "application/pdf",
            None,
        );
        let (status, value) = upload(
            app.clone(),
            &tokens.a,
            "/documents",
            &format!("multipart/form-data; boundary={boundary}"),
            body,
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(value["document"]["status"], "PENDING_HITL");
        assert_eq!(value["document"]["triage_status"], "ACCEPTED");
        assert_eq!(value["document"]["document_type"], "PURCHASE_INVOICE");
        assert_eq!(value["document"]["entry_deferred_reason"], Value::Null);
        let document_id = value["document"]["id"]
            .as_str()
            .expect("document id")
            .to_owned();
        let task_id = value["document"]["hitl_task_id"]
            .as_str()
            .expect("hitl task id")
            .to_owned();
        assert!(value["document"]["entry_id"].as_str().is_some());
        assert!(storage_dir
            .join("tenant-a")
            .join(value["document"]["sha256"].as_str().unwrap())
            .exists());

        let (detail_status, detail) =
            fetch_json(app.clone(), &tokens.a, &format!("/hitl/{task_id}")).await;
        assert_eq!(detail_status, StatusCode::OK);
        assert_eq!(detail["entry"]["status"], "PENDING_HITL");
        assert_eq!(detail["reasons"][0]["reason_code"], "MISSING_E_INVOICE");
        assert_eq!(detail["entry"]["description"], "Fournisseur F-1");

        let (fetched_status, fetched) =
            fetch_json(app.clone(), &tokens.a, &format!("/documents/{document_id}")).await;
        assert_eq!(fetched_status, StatusCode::OK);
        assert_eq!(fetched["document"]["status"], "PENDING_HITL");

        let audits: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log WHERE tenant_id = 'tenant-a' AND action = 'DOCUMENT_INGEST'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(audits, 1);
        let _ = std::fs::remove_dir_all(&storage_dir);
        Ok(())
    }

    #[tokio::test]
    async fn duplicate_sha256_is_rejected_without_duplicating_rows() -> Result<()> {
        let storage_dir = test_storage_dir();
        let (app, pool, tokens) =
            test_app_with_ingestion(Some(invoice_ingestion(storage_dir.clone()))).await?;
        let bytes = b"%PDF-1.4 same invoice".to_vec();
        let (first_status, first_value) = upload(
            app.clone(),
            &tokens.a,
            "/documents",
            "application/pdf",
            bytes.clone(),
        )
        .await;
        assert_eq!(first_status, StatusCode::CREATED);
        let (second_status, second_value) = upload(
            app.clone(),
            &tokens.a,
            "/documents",
            "application/pdf",
            bytes,
        )
        .await;
        assert_eq!(second_status, StatusCode::CONFLICT);
        assert_eq!(second_value["error"], "duplicate document");
        assert_eq!(second_value["document_id"], first_value["document"]["id"]);
        let documents: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM source_documents WHERE sha256 = $1")
                .bind(first_value["document"]["sha256"].as_str().unwrap())
                .fetch_one(&pool)
                .await?;
        assert_eq!(documents, 1);
        let extractions: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM extractions")
            .fetch_one(&pool)
            .await?;
        assert_eq!(extractions, 1);
        let _ = std::fs::remove_dir_all(&storage_dir);
        Ok(())
    }

    #[tokio::test]
    async fn extraction_failure_persists_error_status() -> Result<()> {
        let storage_dir = test_storage_dir();
        let ingestion = Ingestion {
            storage_dir: storage_dir.clone(),
            jev: Arc::new(MockJev(invoice_triage())),
            gemini: Arc::new(FailingGemini),
            entry_stage: Arc::new(FixtureEntryStage),
        };
        let (app, pool, tokens) = test_app_with_ingestion(Some(ingestion)).await?;
        let (status, value) = upload(
            app.clone(),
            &tokens.a,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 broken".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(value["document"]["status"], "ERROR");
        assert_eq!(
            value["document"]["error_message"],
            "invalid JSON returned by Gemini"
        );
        let document_id = value["document"]["id"]
            .as_str()
            .expect("document id")
            .to_owned();
        let (fetched_status, fetched) =
            fetch_json(app.clone(), &tokens.a, &format!("/documents/{document_id}")).await;
        assert_eq!(fetched_status, StatusCode::OK);
        assert_eq!(fetched["document"]["status"], "ERROR");
        let extractions: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM extractions")
            .fetch_one(&pool)
            .await?;
        assert_eq!(extractions, 0);
        let _ = std::fs::remove_dir_all(&storage_dir);
        Ok(())
    }

    #[tokio::test]
    async fn ignored_document_has_no_extraction() -> Result<()> {
        let storage_dir = test_storage_dir();
        let ingestion = Ingestion {
            storage_dir: storage_dir.clone(),
            jev: Arc::new(MockJev(ai_pipeline::JevTriage {
                is_accounting_document: false,
                document_type: None,
                complexity: None,
            })),
            gemini: Arc::new(MockGemini {
                response: INVOICE_EXTRACTION.to_owned(),
            }),
            entry_stage: Arc::new(FixtureEntryStage),
        };
        let (app, pool, tokens) = test_app_with_ingestion(Some(ingestion)).await?;
        let (status, value) = upload(
            app.clone(),
            &tokens.a,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 not an invoice".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(value["document"]["status"], "IGNORED");
        assert_eq!(value["document"]["extraction_id"], Value::Null);
        let extractions: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM extractions")
            .fetch_one(&pool)
            .await?;
        assert_eq!(extractions, 0);
        let _ = std::fs::remove_dir_all(&storage_dir);
        Ok(())
    }

    #[tokio::test]
    async fn statement_upload_persists_statement_lines() -> Result<()> {
        let storage_dir = test_storage_dir();
        let ingestion = Ingestion {
            storage_dir: storage_dir.clone(),
            jev: Arc::new(MockJev(ai_pipeline::JevTriage {
                is_accounting_document: true,
                document_type: Some(ai_pipeline::DocumentType::BankStatement),
                complexity: Some(ai_pipeline::DocumentComplexity::Complex),
            })),
            gemini: Arc::new(MockGemini {
                response: STATEMENT_EXTRACTION.to_owned(),
            }),
            entry_stage: Arc::new(FixtureEntryStage),
        };
        let (app, pool, tokens) = test_app_with_ingestion(Some(ingestion)).await?;
        sqlx::query(
            "INSERT INTO financial_accounts (id, tenant_id, kind, label, ledger_account_code, journal_code, created_at) \
             VALUES ('fa-a', 'tenant-a', 'BANK', 'Banque test', '520', 'BQ', 'now')",
        )
        .execute(&pool)
        .await?;
        let boundary = "----testboundary";
        let body = multipart_body(
            boundary,
            b"%PDF-1.4 statement",
            "releve.pdf",
            "application/pdf",
            Some("fa-a"),
        );
        let (status, value) = upload(
            app.clone(),
            &tokens.a,
            "/documents",
            &format!("multipart/form-data; boundary={boundary}"),
            body,
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(value["document"]["status"], "EXTRACTED");
        assert_eq!(value["document"]["statement_lines_count"], 1);
        let lines: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM statement_lines WHERE document_id = $1")
                .bind(value["document"]["id"].as_str().unwrap())
                .fetch_one(&pool)
                .await?;
        assert_eq!(lines, 1);
        let amount: i64 =
            sqlx::query_scalar("SELECT amount_xof FROM statement_lines WHERE document_id = $1")
                .bind(value["document"]["id"].as_str().unwrap())
                .fetch_one(&pool)
                .await?;
        assert_eq!(amount, 180);
        let _ = std::fs::remove_dir_all(&storage_dir);
        Ok(())
    }

    #[tokio::test]
    async fn document_endpoints_enforce_scopes_and_tenant_isolation() -> Result<()> {
        let storage_dir = test_storage_dir();
        let (app, _, tokens) =
            test_app_with_ingestion(Some(invoice_ingestion(storage_dir.clone()))).await?;
        let (forbidden_status, _) = upload(
            app.clone(),
            &tokens.read_a,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 read only".to_vec(),
        )
        .await;
        assert_eq!(forbidden_status, StatusCode::FORBIDDEN);
        let (status, value) = upload(
            app.clone(),
            &tokens.a,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 scoped".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let document_id = value["document"]["id"]
            .as_str()
            .expect("document id")
            .to_owned();
        let cross = request(
            app.clone(),
            &tokens.b,
            "GET",
            &format!("/documents/{document_id}"),
            "",
        )
        .await;
        assert_eq!(cross.status(), StatusCode::NOT_FOUND);
        // Same bytes under another tenant are a different document.
        let (other_status, _) = upload(
            app.clone(),
            &tokens.b,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 scoped".to_vec(),
        )
        .await;
        assert_eq!(other_status, StatusCode::CREATED);
        // Without an ingestion stack the endpoint answers 503.
        let (plain_app, _, plain_tokens) = test_app().await?;
        let (unavailable_status, _) = upload(
            plain_app,
            &plain_tokens.a,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 no stack".to_vec(),
        )
        .await;
        assert_eq!(unavailable_status, StatusCode::SERVICE_UNAVAILABLE);
        let _ = std::fs::remove_dir_all(&storage_dir);
        Ok(())
    }

    #[test]
    fn openapi_spec_covers_all_routes() {
        fn to_openapi_path(route: &str) -> String {
            route
                .split('/')
                .map(|segment| {
                    segment
                        .strip_prefix(':')
                        .map(|name| format!("{{{name}}}"))
                        .unwrap_or_else(|| segment.to_owned())
                })
                .collect::<Vec<_>>()
                .join("/")
        }
        let spec: Value =
            serde_json::from_str(OPENAPI_SPEC).expect("openapi spec must be valid json");
        let version = spec["openapi"].as_str().expect("openapi version");
        assert!(version.starts_with("3."), "openapi 3.x required");
        let paths = spec["paths"].as_object().expect("paths object");
        let documented: std::collections::BTreeSet<&String> = paths.keys().collect();
        let expected: std::collections::BTreeSet<String> = API_ROUTES
            .iter()
            .map(|route| to_openapi_path(route))
            .collect();
        for route in &expected {
            let entry = paths
                .get(route)
                .unwrap_or_else(|| panic!("route {route} missing from specs/openapi.json"));
            assert!(
                entry.as_object().is_some_and(|ops| !ops.is_empty()),
                "route {route} has no operation in specs/openapi.json"
            );
        }
        assert_eq!(
            documented.len(),
            expected.len(),
            "specs/openapi.json documents routes that do not exist: {documented:?} vs {expected:?}"
        );
    }

    #[test]
    fn xof_amounts_serialize_as_strings() {
        let line = CorrectionLine {
            account_code: "6317".to_owned(),
            debit: 90,
            credit: 0,
            line_role: "VAT_INPUT".to_owned(),
            third_party_id: None,
            label: None,
            tax_rule_id: None,
        };
        let value = serde_json::to_value(&line).expect("correction line serializes");
        assert_eq!(value["debit"], Value::from("90"));
        assert_eq!(value["credit"], Value::from("0"));

        let from_strings: CorrectionLine =
            serde_json::from_str(r#"{"account_code":"6317","debit":"90","credit":"0"}"#)
                .expect("string amounts deserialize");
        assert_eq!(from_strings.debit, 90);
        assert_eq!(from_strings.credit, 0);

        let from_numbers: CorrectionLine =
            serde_json::from_str(r#"{"account_code":"6317","debit":90,"credit":0}"#)
                .expect("integer amounts stay accepted");
        assert_eq!(from_numbers.debit, 90);

        assert!(serde_json::from_str::<CorrectionLine>(
            r#"{"account_code":"6317","debit":"9.5","credit":"0"}"#
        )
        .is_err());
    }

    #[tokio::test]
    async fn openapi_endpoint_serves_committed_spec() -> Result<()> {
        let (app, _pool, _tokens) = test_app().await?;
        let response = request(app, "", "GET", "/openapi.json", "").await;
        assert_eq!(response.status(), StatusCode::OK);
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        assert!(value["paths"]["/hitl"].is_object());
        assert!(value["paths"]["/auth/rotate"].is_object());
        Ok(())
    }
    #[tokio::test]
    async fn statement_lines_are_listed_with_filters_and_tenant_scoped() -> Result<()> {
        let (app, _pool, tokens) = test_app().await?;
        let response = request(
            app.clone(),
            &tokens.a,
            "GET",
            "/tenants/tenant-a/financial-accounts/fa-bank-tenant-a/statement-lines",
            "",
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        let lines = value["lines"].as_array().expect("lines array");
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0]["amount_xof"], Value::from("54000"));
        assert_eq!(lines[0]["is_fee"], Value::from(false));
        assert_eq!(lines[0]["match_status"], Value::from("UNMATCHED"));
        assert_eq!(lines[0]["bank_ref"], Value::from("REF-1"));

        let response = request(
            app.clone(),
            &tokens.a,
            "GET",
            "/tenants/tenant-a/financial-accounts/fa-bank-tenant-a/statement-lines?match_status=MATCHED",
            "",
        )
        .await;
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        assert_eq!(value["lines"].as_array().expect("lines array").len(), 0);

        let response = request(
            app.clone(),
            &tokens.a,
            "GET",
            "/tenants/tenant-a/financial-accounts/fa-bank-tenant-a/statement-lines?match_status=BOGUS",
            "",
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);

        let response = request(
            app.clone(),
            &tokens.a,
            "GET",
            "/tenants/tenant-b/financial-accounts/fa-bank-tenant-b/statement-lines",
            "",
        )
        .await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);

        let response = request(
            app,
            &tokens.a,
            "GET",
            "/tenants/tenant-a/financial-accounts/fa-unknown/statement-lines",
            "",
        )
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        Ok(())
    }

    #[tokio::test]
    async fn match_suggestions_are_sorted_and_posted_only() -> Result<()> {
        let (app, _pool, tokens) = test_app().await?;
        let response = request(
            app,
            &tokens.a,
            "GET",
            "/tenants/tenant-a/match-suggestions?statement_line_id=sl-1-tenant-a",
            "",
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        let suggestions = value["suggestions"].as_array().expect("suggestions array");
        // La suggestion vers une ecriture PENDING_HITL est exclue.
        assert_eq!(suggestions.len(), 2);
        assert_eq!(suggestions[0]["id"], Value::from("sug-1-tenant-a"));
        assert_eq!(suggestions[0]["score"], Value::from(10000));
        assert_eq!(
            suggestions[0]["rule_applied"],
            Value::from("SAME_REFERENCE")
        );
        assert_eq!(suggestions[1]["id"], Value::from("sug-2-tenant-a"));
        assert_eq!(suggestions[1]["score"], Value::from(9000));
        Ok(())
    }

    #[tokio::test]
    async fn match_accepts_a_suggestion_and_audits() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        let response = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants/tenant-a/statement-lines/sl-1-tenant-a/match",
            r#"{"suggestion_id":"sug-1-tenant-a"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        assert_eq!(value["match_status"], Value::from("MATCHED"));
        assert_eq!(value["matched_entry_id"], Value::from("posted-1-tenant-a"));

        let audit_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log WHERE action = 'MATCH' AND entity = 'STATEMENT_LINE'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(audit_count, 1);

        let response = request(
            app,
            &tokens.a,
            "POST",
            "/tenants/tenant-a/statement-lines/sl-1-tenant-a/match",
            r#"{"suggestion_id":"sug-2-tenant-a"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::CONFLICT);
        Ok(())
    }

    #[tokio::test]
    async fn ignore_marks_line_ignored_and_audits() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        let response = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants/tenant-a/statement-lines/sl-2-tenant-a/ignore",
            r#"{"note":"doublon"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        assert_eq!(value["match_status"], Value::from("IGNORED"));

        let audit_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log WHERE action = 'IGNORE' AND entity = 'STATEMENT_LINE'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(audit_count, 1);

        let response = request(
            app,
            &tokens.a,
            "POST",
            "/tenants/tenant-a/statement-lines/sl-2-tenant-a/ignore",
            r#"{"note":"encore"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::CONFLICT);
        Ok(())
use axum::{
    extract::{Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use core_accounting::seed_default_journals;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::Sha256;
use sqlx::{any::AnyPoolOptions, Any, AnyPool, Row, Transaction};
use std::{collections::HashMap, sync::Arc, time::SystemTime};
use tokio::sync::broadcast;
use uuid::Uuid;

pub mod ingestion;

#[derive(Clone)]
pub struct AppState {
    pool: AnyPool,
    token_hash_key: Arc<Vec<u8>>,
    pending_hitl: broadcast::Sender<PendingHitlNotification>,
    /// Document ingestion stack (`POST /documents`); `None` disables the
    /// endpoint with 503 (e.g. provider keys missing at startup).
    ingestion: Option<Arc<ingestion::Ingestion>>,
}

#[derive(Clone)]
struct TenantPrincipal {
    tenant_id: String,
    actor_id: String,
    token_id: String,
    scopes: Vec<ApiScope>,
}

pub struct TenantCredential {
    pub tenant_id: String,
    pub actor_id: String,
    pub token: String,
    pub scopes: Vec<ApiScope>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ApiScope {
    Read,
    Hitl,
    Admin,
}

impl ApiScope {
    fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Hitl => "hitl",
            Self::Admin => "admin",
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct PendingHitlNotification {
    pub tenant_id: String,
    pub task_id: String,
}

impl AppState {
    pub fn new(pool: AnyPool, token_hash_key: Vec<u8>) -> Result<Self> {
        if token_hash_key.len() < 32 {
            bail!("API_TOKEN_HASH_KEY must be at least 32 bytes");
        }
        let (pending_hitl, _) = broadcast::channel(256);
        Ok(Self {
            pool,
            token_hash_key: Arc::new(token_hash_key),
            pending_hitl,
            ingestion: None,
        })
    }

    /// Attach the document ingestion stack built by
    /// [`ingestion::Ingestion::from_env`].
    pub fn with_ingestion(mut self, ingestion: ingestion::Ingestion) -> Self {
        self.ingestion = Some(Arc::new(ingestion));
        self
    }

    pub(crate) fn ingestion(&self) -> Option<Arc<ingestion::Ingestion>> {
        self.ingestion.clone()
    }

    pub async fn bootstrap_tokens(&self, credentials: Vec<TenantCredential>) -> Result<()> {
        if credentials.is_empty() {
            bail!("at least one tenant credential is required");
        }
        let mut hashes = HashMap::new();
        let mut seed_tenant = HashMap::new();
        let mut tx = self.pool.begin().await?;
        for credential in &credentials {
            if credential.tenant_id.trim().is_empty()
                || credential.actor_id.trim().is_empty()
                || credential.token.trim().is_empty()
                || credential.scopes.is_empty()
            {
                bail!("tenant credentials must not contain empty fields");
            }
            let token_hash = hash_token(&self.token_hash_key, &credential.token)?;
            if hashes.insert(token_hash.clone(), ()).is_some() {
                bail!("tenant credentials must use unique tokens");
            }
            if !seed_tenant.contains_key(&credential.tenant_id) {
                let existing: i64 =
                    sqlx::query_scalar("SELECT COUNT(*) FROM api_tokens WHERE tenant_id = $1")
                        .bind(&credential.tenant_id)
                        .fetch_one(&mut *tx)
                        .await?;
                seed_tenant.insert(credential.tenant_id.clone(), existing == 0);
            }
        }
        for credential in credentials {
            if !seed_tenant
                .get(&credential.tenant_id)
                .copied()
                .unwrap_or(false)
            {
                continue;
            }
            let token_hash = hash_token(&self.token_hash_key, &credential.token)?;
            let scopes = encode_scopes(&credential.scopes);
            sqlx::query(
                "INSERT INTO api_tokens (id, tenant_id, actor, token_hash, scopes, created_at) \
                 VALUES ($1, $2, $3, $4, $5, CAST(CURRENT_TIMESTAMP AS TEXT)) \
                 ON CONFLICT (token_hash) DO NOTHING",
            )
            .bind(Uuid::new_v4().to_string())
            .bind(credential.tenant_id)
            .bind(credential.actor_id)
            .bind(token_hash)
            .bind(scopes)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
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
        let fields = record.splitn(4, ':').collect::<Vec<_>>();
        let tenant_id = fields.first().copied().unwrap_or_default();
        let actor_id = fields.get(1).copied().unwrap_or_default();
        let (scopes, token) = if fields.len() == 4 {
            let scopes = parse_scopes(fields[2])
                .ok_or_else(|| anyhow::anyhow!("API_TENANT_TOKENS contains an unknown scope"))?;
            (scopes, fields[3].to_owned())
        } else {
            (
                vec![ApiScope::Read],
                fields.get(2).copied().unwrap_or_default().to_owned(),
            )
        };
        if tenant_id.is_empty() || actor_id.is_empty() || token.is_empty() {
            bail!("API_TENANT_TOKENS entries must use tenant_id:actor_id:[scopes:]token");
        }
        credentials.push(TenantCredential {
            tenant_id: tenant_id.to_owned(),
            actor_id: actor_id.to_owned(),
            token,
            scopes,
        });
    }
    if credentials.is_empty() {
        bail!("API_TENANT_TOKENS must contain at least one credential");
    }
    Ok(credentials)
}

fn parse_scopes(value: &str) -> Option<Vec<ApiScope>> {
    let scopes = value
        .split(',')
        .map(|scope| match scope {
            "read" => Some(ApiScope::Read),
            "hitl" => Some(ApiScope::Hitl),
            "admin" => Some(ApiScope::Admin),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()?;
    if scopes.is_empty() {
        return None;
    }
    Some(scopes)
}

fn encode_scopes(scopes: &[ApiScope]) -> String {
    scopes
        .iter()
        .map(|scope| scope.as_str())
        .collect::<Vec<_>>()
        .join(",")
}

fn decode_scopes(scopes: &str) -> Option<Vec<ApiScope>> {
    parse_scopes(scopes)
}

fn hash_token(key: &[u8], token: &str) -> Result<String> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key)
        .map_err(|_| anyhow::anyhow!("invalid API_TOKEN_HASH_KEY"))?;
    mac.update(token.as_bytes());
    Ok(format!("{:x}", mac.finalize().into_bytes()))
}

const AUTH_FAILURE_LIMIT: u32 = 5;
const AUTH_FAILURE_WINDOW_SECONDS: i64 = 300;
const AUTH_LOCK_DURATION_SECONDS: i64 = 300;
const RATE_LIMIT_REQUESTS: i64 = 60;
const RATE_LIMIT_WINDOW_SECONDS: i64 = 60;

/// Seuil HITL par defaut (XOF) applique a la creation d'un tenant, sauf
/// valeur fournie dans la requete. Meme defaut que la colonne
/// `tenants.hitl_amount_threshold_xof` (migration 0001) et que la regle
/// `AMOUNT_OVER_THRESHOLD` de `specs/hitl_policies.yaml` (defaut provisoire
/// a valider avec un cabinet pilote) ; `0` desactive le seuil.
const DEFAULT_HITL_AMOUNT_THRESHOLD_XOF: i64 = 1_000_000;

/// Operateurs Mobile Money acceptes (`financial_accounts.mm_operator`,
/// migration 0003).
const MM_OPERATORS: &[&str] = &[
    "WAVE",
    "ORANGE_MONEY",
    "MTN_MOMO",
    "MIXX_BY_YAS",
    "FLOOZ",
    "MOOV_MONEY",
    "OTHER",
];

fn unix_timestamp() -> Result<i64, ApiError> {
    let seconds = SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| ApiError::internal())?
        .as_secs();
    i64::try_from(seconds).map_err(|_| ApiError::internal())
}

async fn authenticate(
    headers: &HeaderMap,
    state: &AppState,
    required_scope: ApiScope,
) -> Result<TenantPrincipal, ApiError> {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .unwrap_or_default();
    let token_hash = hash_token(&state.token_hash_key, token).map_err(|_| ApiError::internal())?;
    let now = unix_timestamp()?;
    let locked_until: Option<i64> =
        sqlx::query_scalar("SELECT locked_until FROM api_auth_state WHERE token_hash = $1")
            .bind(&token_hash)
            .fetch_optional(&state.pool)
            .await?
            .flatten();
    if locked_until.is_some_and(|until| until > now) {
        audit_auth_event(
            &state.pool,
            None,
            "anonymous",
            "AUTH_FAILURE",
            &token_hash,
            "locked",
        )
        .await?;
        return Err(ApiError::new(
            StatusCode::LOCKED,
            "authentication temporarily locked",
        ));
    }

    let row = if token.is_empty() {
        None
    } else {
        sqlx::query(
            "SELECT id, tenant_id, actor, scopes FROM api_tokens \
             WHERE token_hash = $1 AND revoked_at IS NULL",
        )
        .bind(&token_hash)
        .fetch_optional(&state.pool)
        .await?
    };
    let Some(row) = row else {
        let locked_until: Option<i64> = sqlx::query_scalar(
            "INSERT INTO api_auth_state \
             (token_hash, failures, failure_window_start, locked_until, rate_window_start, request_count, updated_at) \
             VALUES ($1, 1, $2, NULL, $2, 0, $2) \
             ON CONFLICT (token_hash) DO UPDATE SET \
               failures = CASE WHEN $2 - api_auth_state.failure_window_start >= $3 \
                               THEN 1 ELSE api_auth_state.failures + 1 END, \
               failure_window_start = CASE WHEN $2 - api_auth_state.failure_window_start >= $3 \
                                           THEN $2 ELSE api_auth_state.failure_window_start END, \
               locked_until = CASE \
                 WHEN CASE WHEN $2 - api_auth_state.failure_window_start >= $3 \
                           THEN 1 ELSE api_auth_state.failures + 1 END >= $4 \
                 THEN $2 + $5 ELSE NULL END, \
               updated_at = $2 \
             RETURNING locked_until",
        )
        .bind(&token_hash)
        .bind(now)
        .bind(AUTH_FAILURE_WINDOW_SECONDS)
        .bind(i64::from(AUTH_FAILURE_LIMIT))
        .bind(AUTH_LOCK_DURATION_SECONDS)
        .fetch_one(&state.pool)
        .await?;
        audit_auth_event(
            &state.pool,
            None,
            "anonymous",
            "AUTH_FAILURE",
            &token_hash,
            "invalid_token",
        )
        .await?;
        if locked_until.is_some_and(|until| until > now) {
            audit_auth_event(
                &state.pool,
                None,
                "anonymous",
                "AUTH_LOCKOUT",
                &token_hash,
                "repeated_authentication_failures",
            )
            .await?;
            return Err(ApiError::new(
                StatusCode::LOCKED,
                "authentication temporarily locked",
            ));
        }
        return Err(ApiError::new(StatusCode::UNAUTHORIZED, "unauthorized"));
    };

    let tenant_id: String = row.try_get("tenant_id")?;
    let actor_id: String = row.try_get("actor")?;
    let token_id: String = row.try_get("id")?;
    let scope_value: String = row.try_get("scopes")?;
    let scopes = decode_scopes(&scope_value).ok_or_else(ApiError::internal)?;
    let request_count: i64 = sqlx::query_scalar(
        "INSERT INTO api_auth_state \
         (token_hash, failures, failure_window_start, locked_until, rate_window_start, request_count, updated_at) \
         VALUES ($1, 0, $2, NULL, $2, 1, $2) \
         ON CONFLICT (token_hash) DO UPDATE SET \
           failures = 0, failure_window_start = $2, locked_until = NULL, \
           request_count = CASE WHEN $2 - api_auth_state.rate_window_start >= $3 \
                                THEN 1 ELSE api_auth_state.request_count + 1 END, \
           rate_window_start = CASE WHEN $2 - api_auth_state.rate_window_start >= $3 \
                                    THEN $2 ELSE api_auth_state.rate_window_start END, \
           updated_at = $2 \
         RETURNING request_count",
    )
    .bind(&token_hash)
    .bind(now)
    .bind(RATE_LIMIT_WINDOW_SECONDS)
    .fetch_one(&state.pool)
    .await?;
    audit_auth_event(
        &state.pool,
        Some(&tenant_id),
        &actor_id,
        "AUTH_SUCCESS",
        &token_hash,
        "authenticated",
    )
    .await?;
    if request_count > RATE_LIMIT_REQUESTS {
        audit_auth_event(
            &state.pool,
            Some(&tenant_id),
            &actor_id,
            "AUTH_RATE_LIMITED",
            &token_hash,
            "request_limit_exceeded",
        )
        .await?;
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "rate limit exceeded",
        ));
    }
    if !scopes.contains(&ApiScope::Admin) && !scopes.contains(&required_scope) {
        audit_auth_event(
            &state.pool,
            Some(&tenant_id),
            &actor_id,
            "AUTH_SCOPE_DENIED",
            &token_hash,
            required_scope.as_str(),
        )
        .await?;
        return Err(ApiError::new(StatusCode::FORBIDDEN, "insufficient scope"));
    }
    Ok(TenantPrincipal {
        tenant_id,
        actor_id,
        token_id,
        scopes,
    })
}

async fn audit_auth_event(
    pool: &AnyPool,
    tenant_id: Option<&str>,
    actor: &str,
    action: &str,
    token_hash: &str,
    detail: &str,
) -> Result<(), ApiError> {
    sqlx::query(
        "INSERT INTO audit_log (id, tenant_id, actor, action, entity, entity_id, detail_json, at) \
         VALUES ($1, $2, $3, $4, 'API_TOKEN', $5, $6, CAST(CURRENT_TIMESTAMP AS TEXT))",
    )
    .bind(Uuid::new_v4().to_string())
    .bind(tenant_id)
    .bind(actor)
    .bind(action)
    .bind(token_hash)
    .bind(json!({ "detail": detail }).to_string())
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn connect_database(database_url: &str) -> Result<AnyPool> {
    sqlx::any::install_default_drivers();
    Ok(AnyPoolOptions::new()
        .max_connections(10)
        .connect(database_url)
        .await?)
}

/// Spec OpenAPI commitee, servie telle quelle par `GET /openapi.json`.
/// Elle doit couvrir exactement `API_ROUTES` : le test
/// `openapi_spec_covers_all_routes` casse la CI sinon.
const OPENAPI_SPEC: &str = include_str!("../../../specs/openapi.json");

/// Routes exposees par l'API, en syntaxe axum. Source unique partagee par le
/// routeur et le test de couverture du contrat OpenAPI.
pub const API_ROUTES: &[&str] = &[
    "/auth/rotate",
    "/documents",
    "/documents/:id",
    "/hitl",
    "/hitl/count",
    "/hitl/:task_id",
    "/hitl/:task_id/approve",
    "/hitl/:task_id/correct",
    "/hitl/:task_id/reject",
    "/openapi.json",
    "/tenants",
    "/tenants/:tenant_id/financial-accounts/:financial_account_id/statement-lines",
    "/tenants/:tenant_id/match-suggestions",
    "/tenants/:tenant_id/statement-lines/:line_id/match",
    "/tenants/:tenant_id/statement-lines/:line_id/ignore",
    "/tenants/:tenant_id/statement-lines/:line_id/split",
];

async fn openapi_spec() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "application/json")], OPENAPI_SPEC)
}

/// Verifie que le tenant du chemin correspond au tenant du jeton (403 sinon).
fn require_tenant_path(principal: &TenantPrincipal, tenant_id: &str) -> Result<(), ApiError> {
    if principal.tenant_id != tenant_id {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "tenant path mismatch"));
    }
    Ok(())
}

#[derive(Deserialize)]
struct StatementLinesQuery {
    match_status: Option<String>,
    from: Option<String>,
    to: Option<String>,
}

fn statement_line_json(row: &sqlx::any::AnyRow) -> Result<Value, sqlx::Error> {
    Ok(json!({
        "id": row.try_get::<String, _>("id")?,
        "financial_account_id": row.try_get::<String, _>("financial_account_id")?,
        "document_id": row.try_get::<String, _>("document_id")?,
        "line_no": row.try_get::<i32, _>("line_no")?,
        "value_date": row.try_get::<String, _>("value_date")?,
        "label": row.try_get::<String, _>("label")?,
        "amount_xof": row.try_get::<i64, _>("amount_xof")?.to_string(),
        "balance_after_xof": row
            .try_get::<Option<i64>, _>("balance_after_xof")?
            .map(|value| value.to_string()),
        "counterparty": row.try_get::<Option<String>, _>("counterparty")?,
        "bank_ref": row.try_get::<Option<String>, _>("bank_ref")?,
        "is_fee": row.try_get::<i32, _>("is_fee")? != 0,
        "match_status": row.try_get::<String, _>("match_status")?,
        "matched_entry_id": row.try_get::<Option<String>, _>("matched_entry_id")?,
    }))
}

async fn list_statement_lines(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, financial_account_id)): Path<(String, String)>,
    Query(query): Query<StatementLinesQuery>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let account_exists: Option<String> =
        sqlx::query_scalar("SELECT id FROM financial_accounts WHERE tenant_id = $1 AND id = $2")
            .bind(&tenant_id)
            .bind(&financial_account_id)
            .fetch_optional(&state.pool)
            .await?;
    if account_exists.is_none() {
        return Err(not_found());
    }
    if let Some(status) = &query.match_status {
        if !matches!(
            status.as_str(),
            "UNMATCHED" | "SUGGESTED" | "MATCHED" | "IGNORED"
        ) {
            return Err(bad_request("invalid match_status"));
        }
    }
    let rows = sqlx::query(
        "SELECT id, financial_account_id, document_id, line_no, value_date, label,          amount_xof, balance_after_xof, counterparty, bank_ref, is_fee, match_status,          matched_entry_id FROM statement_lines          WHERE tenant_id = $1 AND financial_account_id = $2          AND ($3 IS NULL OR match_status = $3)          AND ($4 IS NULL OR value_date >= $4)          AND ($5 IS NULL OR value_date <= $5)          ORDER BY value_date, line_no, id",
    )
    .bind(&tenant_id)
    .bind(&financial_account_id)
    .bind(query.match_status.as_deref())
    .bind(query.from.as_deref())
    .bind(query.to.as_deref())
    .fetch_all(&state.pool)
    .await?;
    let lines = rows
        .iter()
        .map(statement_line_json)
        .collect::<Result<Vec<_>, sqlx::Error>>()?;
    Ok(Json(json!({ "lines": lines })))
}

#[derive(Deserialize)]
struct MatchSuggestionsQuery {
    statement_line_id: String,
}

async fn list_match_suggestions(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(tenant_id): Path<String>,
    Query(query): Query<MatchSuggestionsQuery>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let line_exists: Option<String> =
        sqlx::query_scalar("SELECT id FROM statement_lines WHERE tenant_id = $1 AND id = $2")
            .bind(&tenant_id)
            .bind(&query.statement_line_id)
            .fetch_optional(&state.pool)
            .await?;
    if line_exists.is_none() {
        return Err(not_found());
    }
    // Seules les ecritures POSTED sont candidates, meme si une suggestion plus
    // ancienne pointe vers une ecriture depuis rejetee.
    let rows = sqlx::query(
        "SELECT s.id, s.statement_line_id, s.candidate_entry_id, s.score, s.rule_applied,          s.created_at FROM match_suggestions s          JOIN journal_entries e ON e.id = s.candidate_entry_id AND e.tenant_id = s.tenant_id          WHERE s.tenant_id = $1 AND s.statement_line_id = $2 AND e.status = 'POSTED'          ORDER BY s.score DESC, s.created_at, s.id",
    )
    .bind(&tenant_id)
    .bind(&query.statement_line_id)
    .fetch_all(&state.pool)
    .await?;
    let suggestions = rows
        .iter()
        .map(|row| {
            Ok(json!({
                "id": row.try_get::<String, _>("id")?,
                "statement_line_id": row.try_get::<String, _>("statement_line_id")?,
                "candidate_entry_id": row.try_get::<String, _>("candidate_entry_id")?,
                "score": row.try_get::<i32, _>("score")?,
                "rule_applied": row.try_get::<String, _>("rule_applied")?,
                "created_at": row.try_get::<String, _>("created_at")?,
            }))
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;
    Ok(Json(json!({ "suggestions": suggestions })))
}

#[derive(Deserialize)]
struct MatchRequest {
    suggestion_id: String,
}

async fn match_statement_line(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, line_id)): Path<(String, String)>,
    Json(request): Json<MatchRequest>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let mut tx = state.pool.begin().await?;
    let suggestion = sqlx::query(
        "SELECT candidate_entry_id FROM match_suggestions          WHERE tenant_id = $1 AND id = $2 AND statement_line_id = $3",
    )
    .bind(&tenant_id)
    .bind(&request.suggestion_id)
    .bind(&line_id)
    .fetch_optional(&mut *tx)
    .await?;
    let candidate_entry_id: String = match suggestion {
        Some(row) => row.try_get("candidate_entry_id")?,
        None => return Err(not_found()),
    };
    let entry_status: Option<String> =
        sqlx::query_scalar("SELECT status FROM journal_entries WHERE tenant_id = $1 AND id = $2")
            .bind(&tenant_id)
            .bind(&candidate_entry_id)
            .fetch_optional(&mut *tx)
            .await?;
    if entry_status.as_deref() != Some("POSTED") {
        return Err(conflict("candidate entry is not posted"));
    }
    let updated = sqlx::query(
        "UPDATE statement_lines SET match_status = 'MATCHED', matched_entry_id = $1          WHERE tenant_id = $2 AND id = $3 AND match_status IN ('UNMATCHED', 'SUGGESTED')",
    )
    .bind(&candidate_entry_id)
    .bind(&tenant_id)
    .bind(&line_id)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(conflict("statement line is not matchable"));
    }
    write_audit(
        &mut tx,
        &principal,
        "MATCH",
        "STATEMENT_LINE",
        &line_id,
        json!({
            "suggestion_id": request.suggestion_id,
            "matched_entry_id": candidate_entry_id,
        }),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(json!({
        "id": line_id,
        "match_status": "MATCHED",
        "matched_entry_id": candidate_entry_id,
    })))
}

async fn ignore_statement_line(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, line_id)): Path<(String, String)>,
    Json(request): Json<ResolutionRequest>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let mut tx = state.pool.begin().await?;
    let status: Option<String> = sqlx::query_scalar(
        "SELECT match_status FROM statement_lines WHERE tenant_id = $1 AND id = $2",
    )
    .bind(&tenant_id)
    .bind(&line_id)
    .fetch_optional(&mut *tx)
    .await?;
    let status = match status {
        Some(status) => status,
        None => return Err(not_found()),
    };
    if !matches!(status.as_str(), "UNMATCHED" | "SUGGESTED") {
        return Err(conflict("statement line is not ignorable"));
    }
    sqlx::query(
        "UPDATE statement_lines SET match_status = 'IGNORED', matched_entry_id = NULL          WHERE tenant_id = $1 AND id = $2",
    )
    .bind(&tenant_id)
    .bind(&line_id)
    .execute(&mut *tx)
    .await?;
    write_audit(
        &mut tx,
        &principal,
        "IGNORE",
        "STATEMENT_LINE",
        &line_id,
        json!({ "note": request.note }),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(json!({ "id": line_id, "match_status": "IGNORED" })))
}

#[derive(Deserialize)]
struct SplitRequest {
    #[serde(deserialize_with = "de_xof")]
    fee_amount: i64,
}

async fn split_statement_line(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, line_id)): Path<(String, String)>,
    Json(request): Json<SplitRequest>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
    require_tenant_path(&principal, &tenant_id)?;
    if request.fee_amount <= 0 {
        return Err(bad_request("fee amount must be positive"));
    }
    let mut tx = state.pool.begin().await?;
    let row = sqlx::query(
        "SELECT l.financial_account_id, l.document_id, l.value_date, l.label, l.amount_xof,          l.counterparty, l.match_status, fa.kind FROM statement_lines l          JOIN financial_accounts fa ON fa.id = l.financial_account_id AND fa.tenant_id = l.tenant_id          WHERE l.tenant_id = $1 AND l.id = $2",
    )
    .bind(&tenant_id)
    .bind(&line_id)
    .fetch_optional(&mut *tx)
    .await?;
    let row = match row {
        Some(row) => row,
        None => return Err(not_found()),
    };
    let kind: String = row.try_get("kind")?;
    if kind != "MOBILE_MONEY" {
        return Err(bad_request("split only applies to mobile money lines"));
    }
    let match_status: String = row.try_get("match_status")?;
    if match_status == "MATCHED" {
        return Err(conflict("statement line already matched"));
    }
    let amount: i64 = row.try_get("amount_xof")?;
    if request.fee_amount >= amount.abs() {
        return Err(bad_request("fee amount must be below the line amount"));
    }
    // Montants signes: les frais gardent le sens de la ligne d'origine et ne
    // sont jamais fusionnes au principal (CLAUDE.md, comptes 55x et 6317).
    let sign: i64 = if amount < 0 { -1 } else { 1 };
    let fee_signed = sign * request.fee_amount;
    let principal_amount = amount - fee_signed;
    let document_id: String = row.try_get("document_id")?;
    let next_line_no: i32 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(line_no), 0) + 1 FROM statement_lines          WHERE tenant_id = $1 AND document_id = $2",
    )
    .bind(&tenant_id)
    .bind(&document_id)
    .fetch_one(&mut *tx)
    .await?;
    let fee_line_id = Uuid::new_v4().to_string();
    let fee_label = format!("{} (frais)", row.try_get::<String, _>("label")?);
    sqlx::query(
        "INSERT INTO statement_lines          (id, tenant_id, financial_account_id, document_id, line_no, value_date, label,           amount_xof, counterparty, is_fee, match_status, created_at)          VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 1, 'UNMATCHED',          CAST(CURRENT_TIMESTAMP AS TEXT))",
    )
    .bind(&fee_line_id)
    .bind(&tenant_id)
    .bind(row.try_get::<String, _>("financial_account_id")?)
    .bind(&document_id)
    .bind(next_line_no)
    .bind(row.try_get::<String, _>("value_date")?)
    .bind(&fee_label)
    .bind(fee_signed)
    .bind(row.try_get::<Option<String>, _>("counterparty")?)
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE statement_lines SET amount_xof = $1 WHERE tenant_id = $2 AND id = $3")
        .bind(principal_amount)
        .bind(&tenant_id)
        .bind(&line_id)
        .execute(&mut *tx)
        .await?;
    write_audit(
        &mut tx,
        &principal,
        "SPLIT",
        "STATEMENT_LINE",
        &line_id,
        json!({
            "fee_line_id": fee_line_id,
            "fee_amount": request.fee_amount.to_string(),
        }),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(json!({
        "line": { "id": line_id, "amount_xof": principal_amount.to_string() },
        "fee_line": {
            "id": fee_line_id,
            "amount_xof": fee_signed.to_string(),
            "is_fee": true,
        },
    })))
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/auth/rotate", post(rotate_token))
        .route("/documents", post(ingestion::upload_document))
        .route("/documents/:id", get(ingestion::get_document))
        .route("/hitl", get(list_tasks))
        .route("/hitl/count", get(count_tasks))
        .route("/hitl/:task_id", get(task_detail))
        .route("/hitl/:task_id/approve", post(approve_task))
        .route("/hitl/:task_id/correct", post(correct_task))
        .route("/hitl/:task_id/reject", post(reject_task))
        .route("/openapi.json", get(openapi_spec))
        .route("/tenants", post(create_tenant))
        .route(
            "/tenants/:tenant_id/financial-accounts/:financial_account_id/statement-lines",
            get(list_statement_lines),
        )
        .route(
            "/tenants/:tenant_id/match-suggestions",
            get(list_match_suggestions),
        )
        .route(
            "/tenants/:tenant_id/statement-lines/:line_id/match",
            post(match_statement_line),
        )
        .route(
            "/tenants/:tenant_id/statement-lines/:line_id/ignore",
            post(ignore_statement_line),
        )
        .route(
            "/tenants/:tenant_id/statement-lines/:line_id/split",
            post(split_statement_line),
        )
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
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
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
                "confidence_bp": row.try_get::<Option<i32>, _>("confidence_bp")?,
            }))
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;
    Ok(Json(json!({ "tasks": tasks })))
}

async fn count_tasks(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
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
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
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
                "line_no": line.try_get::<i32, _>("line_no")?,
                "account_code": line.try_get::<String, _>("account_code")?,
                "debit": line.try_get::<i64, _>("debit")?.to_string(),
                "credit": line.try_get::<i64, _>("credit")?.to_string(),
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
                "confidence_bp": run.try_get::<Option<i32>, _>("confidence_bp")?,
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
            "confidence_bp": row.try_get::<Option<i32>, _>("confidence_bp")?,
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
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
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
        &principal,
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
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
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
        &principal,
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
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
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
            &principal,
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
        &principal,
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

/// Montants XOF (i64) serialises en string dans les DTO (`"54000"`), decision
/// FRONTEND.md 0.2 #4. La deserialisation accepte aussi les entiers JSON pour
/// rester compatible avec les clients existants.
fn ser_xof<S: serde::Serializer>(value: &i64, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&value.to_string())
}

fn de_xof<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<i64, D::Error> {
    match Value::deserialize(deserializer)? {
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

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct CorrectionLine {
    pub account_code: String,
    #[serde(serialize_with = "ser_xof", deserialize_with = "de_xof")]
    pub debit: i64,
    #[serde(serialize_with = "ser_xof", deserialize_with = "de_xof")]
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
        let postable: Option<i32> =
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
        .bind(i32::try_from(index + 1).map_err(|_| bad_request("too many journal lines"))?)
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
    let confidence_bp: Option<i32> = original.try_get("confidence_bp")?;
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
    write_audit_for_tenant(
        tx,
        &principal.tenant_id,
        &principal.actor_id,
        action,
        entity,
        entity_id,
        detail,
    )
    .await
}

async fn write_audit_for_tenant(
    tx: &mut Transaction<'_, Any>,
    tenant_id: &str,
    actor: &str,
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
    .bind(tenant_id)
    .bind(actor)
    .bind(action)
    .bind(entity)
    .bind(entity_id)
    .bind(detail)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn rotate_token(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Admin).await?;
    let token = format!("ohada_{}", Uuid::new_v4().simple());
    let token_hash = hash_token(&state.token_hash_key, &token).map_err(|_| ApiError::internal())?;
    let token_id = Uuid::new_v4().to_string();
    let scopes = encode_scopes(&principal.scopes);
    let mut tx = state.pool.begin().await?;
    sqlx::query("UPDATE tenants SET id = id WHERE id = $1")
        .bind(&principal.tenant_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "UPDATE api_tokens SET revoked_at = CAST(CURRENT_TIMESTAMP AS TEXT) \
         WHERE tenant_id = $1 AND revoked_at IS NULL",
    )
    .bind(&principal.tenant_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO api_tokens (id, tenant_id, actor, token_hash, scopes, created_at) \
         VALUES ($1, $2, $3, $4, $5, CAST(CURRENT_TIMESTAMP AS TEXT))",
    )
    .bind(&token_id)
    .bind(&principal.tenant_id)
    .bind(&principal.actor_id)
    .bind(&token_hash)
    .bind(scopes)
    .execute(&mut *tx)
    .await?;
    write_audit(
        &mut tx,
        &principal,
        "TOKEN_ROTATE",
        "API_TOKEN",
        &principal.token_id,
        json!({ "new_token_id": token_id, "scopes": principal.scopes.iter().map(|scope| scope.as_str()).collect::<Vec<_>>() }),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(json!({
        "token": token,
        "scopes": principal.scopes.iter().map(|scope| scope.as_str()).collect::<Vec<_>>(),
    })))
}

fn not_found() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "task not found")
}

/// Montant XOF optionnel dans un DTO : accepte string, entier ou absence
/// (voir `de_xof` pour la convention string).
fn de_xof_opt<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<i64>, D::Error> {
    let value = Option::<Value>::deserialize(deserializer)?;
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => text
            .parse::<i64>()
            .map(Some)
            .map_err(|_| serde::de::Error::custom("invalid XOF amount string")),
        Some(Value::Number(number)) => number
            .as_i64()
            .map(Some)
            .ok_or_else(|| serde::de::Error::custom("XOF amount must be an integer")),
        Some(_) => Err(serde::de::Error::custom(
            "XOF amount must be a string or an integer",
        )),
    }
}

#[derive(Deserialize)]
struct CreateFinancialAccountRequest {
    id: Option<String>,
    kind: String,
    label: String,
    mm_operator: Option<String>,
    external_ref: Option<String>,
    ledger_account_code: String,
    journal_code: String,
}

#[derive(Deserialize)]
struct CreateTenantRequest {
    id: String,
    name: String,
    country_code: String,
    #[serde(default, deserialize_with = "de_xof_opt")]
    hitl_amount_threshold_xof: Option<i64>,
    #[serde(default)]
    financial_accounts: Vec<CreateFinancialAccountRequest>,
}

fn validate_financial_account(account: &CreateFinancialAccountRequest) -> Result<(), ApiError> {
    if account.label.trim().is_empty()
        || account.ledger_account_code.trim().is_empty()
        || account.journal_code.trim().is_empty()
        || account.id.as_ref().is_some_and(|id| id.trim().is_empty())
    {
        return Err(bad_request("financial account fields must not be empty"));
    }
    let ledger_code = account.ledger_account_code.as_str();
    match account.kind.as_str() {
        "BANK" => {
            if !ledger_code.starts_with("52") {
                return Err(bad_request(
                    "bank financial account requires a 52x ledger account",
                ));
            }
            if account.mm_operator.is_some() {
                return Err(bad_request(
                    "bank financial account must not carry a mobile money operator",
                ));
            }
        }
        "MOBILE_MONEY" => {
            if !ledger_code.starts_with("55") {
                return Err(bad_request(
                    "mobile money financial account requires a 55x ledger account",
                ));
            }
            match account.mm_operator.as_deref() {
                Some(operator) if MM_OPERATORS.contains(&operator) => {}
                _ => {
                    return Err(bad_request(
                        "mobile money financial account requires a known operator",
                    ));
                }
            }
        }
        _ => {
            return Err(bad_request(
                "financial account kind must be BANK or MOBILE_MONEY",
            ))
        }
    }
    Ok(())
}

/// `POST /tenants` (scope admin) : cree un tenant avec son `country_code`,
/// insere les journaux par defaut via `seed_default_journals`, cree les
/// comptes financiers fournis a la creation, applique le seuil HITL du
/// tenant, emet le premier jeton API (mecanisme hache, issue #35) et trace
/// la creation dans `audit_log`. Tout est realise dans une seule
/// transaction ; un doublon d'identifiant est refuse en 409.
async fn create_tenant(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<CreateTenantRequest>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Admin).await?;
    let tenant_id = request.id.trim().to_owned();
    let name = request.name.trim().to_owned();
    if tenant_id.is_empty() || name.is_empty() {
        return Err(bad_request("tenant id and name must not be empty"));
    }
    if !matches!(request.country_code.as_str(), "CI" | "TG") {
        return Err(bad_request("country_code must be CI or TG"));
    }
    let threshold = request
        .hitl_amount_threshold_xof
        .unwrap_or(DEFAULT_HITL_AMOUNT_THRESHOLD_XOF);
    if threshold < 0 {
        return Err(bad_request("hitl_amount_threshold_xof must be >= 0"));
    }
    for account in &request.financial_accounts {
        validate_financial_account(account)?;
    }

    let mut tx = state.pool.begin().await?;
    let existing: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM tenants WHERE id = $1")
        .bind(&tenant_id)
        .fetch_one(&mut *tx)
        .await?;
    if existing != 0 {
        return Err(conflict("tenant already exists"));
    }
    sqlx::query(
        "INSERT INTO tenants (id, name, country_code, hitl_amount_threshold_xof, created_at) \
         VALUES ($1, $2, $3, $4, CAST(CURRENT_TIMESTAMP AS TEXT))",
    )
    .bind(&tenant_id)
    .bind(&name)
    .bind(&request.country_code)
    .bind(threshold)
    .execute(&mut *tx)
    .await?;

    let journals = seed_default_journals(&tenant_id).map_err(|_| ApiError::internal())?;
    let mut journal_codes = Vec::with_capacity(journals.len());
    for journal in &journals {
        sqlx::query(
            "INSERT INTO journal_codes (tenant_id, code, label, kind, is_active) \
             VALUES ($1, $2, $3, $4, 1)",
        )
        .bind(&tenant_id)
        .bind(&journal.code)
        .bind(&journal.label)
        .bind(journal.kind.as_db_str())
        .execute(&mut *tx)
        .await?;
        journal_codes.push(journal.code.clone());
    }

    let mut created_accounts = Vec::with_capacity(request.financial_accounts.len());
    for account in &request.financial_accounts {
        if !journal_codes.contains(&account.journal_code) {
            return Err(bad_request(
                "financial account journal_code must be one of the seeded journals",
            ));
        }
        let postable: Option<i32> =
            sqlx::query_scalar("SELECT is_postable FROM accounts WHERE code = $1")
                .bind(&account.ledger_account_code)
                .fetch_optional(&mut *tx)
                .await?;
        if postable != Some(1) {
            return Err(bad_request("unknown or non-postable ledger account"));
        }
        let account_id = account
            .id
            .clone()
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        sqlx::query(
            "INSERT INTO financial_accounts \
             (id, tenant_id, kind, label, mm_operator, external_ref, \
              ledger_account_code, journal_code, created_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, CAST(CURRENT_TIMESTAMP AS TEXT))",
        )
        .bind(&account_id)
        .bind(&tenant_id)
        .bind(&account.kind)
        .bind(&account.label)
        .bind(&account.mm_operator)
        .bind(&account.external_ref)
        .bind(&account.ledger_account_code)
        .bind(&account.journal_code)
        .execute(&mut *tx)
        .await?;
        created_accounts.push(json!({
            "id": account_id,
            "kind": account.kind,
            "ledger_account_code": account.ledger_account_code,
            "journal_code": account.journal_code,
        }));
    }

    let token = format!("ohada_{}", Uuid::new_v4().simple());
    let token_hash = hash_token(&state.token_hash_key, &token).map_err(|_| ApiError::internal())?;
    let token_id = Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO api_tokens (id, tenant_id, actor, token_hash, scopes, created_at) \
         VALUES ($1, $2, 'admin', $3, 'admin', CAST(CURRENT_TIMESTAMP AS TEXT))",
    )
    .bind(&token_id)
    .bind(&tenant_id)
    .bind(&token_hash)
    .execute(&mut *tx)
    .await?;
    write_audit_for_tenant(
        &mut tx,
        &tenant_id,
        &principal.actor_id,
        "TENANT_CREATE",
        "TENANT",
        &tenant_id,
        json!({
            "country_code": request.country_code,
            "journals": journal_codes.len(),
            "financial_accounts": created_accounts.len(),
            "token_id": token_id,
        }),
    )
    .await?;
    tx.commit().await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "id": tenant_id,
            "name": name,
            "country_code": request.country_code,
            "hitl_amount_threshold_xof": threshold.to_string(),
            "journals": journal_codes,
            "financial_accounts": created_accounts,
            "token": token,
            "token_scopes": ["admin"],
        })),
    ))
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

    struct TestTokens {
        a: String,
        b: String,
        read_a: String,
        hash_key: Vec<u8>,
    }

    async fn test_app() -> Result<(Router, AnyPool, TestTokens)> {
        test_app_with_ingestion(None).await
    }

    async fn test_app_with_ingestion(
        ingestion: Option<ingestion::Ingestion>,
    ) -> Result<(Router, AnyPool, TestTokens)> {
        sqlx::any::install_default_drivers();
        let pool = AnyPoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await?;
        sqlx::raw_sql(
            "CREATE TABLE tenants (
                 id TEXT PRIMARY KEY, name TEXT NOT NULL,
                 country_code TEXT NOT NULL CHECK (country_code IN ('CI', 'TG')),
                 currency TEXT NOT NULL DEFAULT 'XOF' CHECK (currency = 'XOF'),
                 hitl_amount_threshold_xof BIGINT NOT NULL DEFAULT 1000000
                     CHECK (hitl_amount_threshold_xof >= 0),
                 hitl_confidence_threshold_bp INTEGER NOT NULL DEFAULT 8500
                     CHECK (hitl_confidence_threshold_bp BETWEEN 0 AND 10000),
                 created_at TEXT NOT NULL
             );
             INSERT INTO tenants (id, name, country_code, created_at)
             VALUES ('tenant-a', 'Cabinet A', 'CI', 'now'),
                    ('tenant-b', 'Cabinet B', 'TG', 'now');
             CREATE TABLE api_tokens (
                 id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL, actor TEXT NOT NULL,
                 token_hash TEXT NOT NULL UNIQUE, scopes TEXT NOT NULL,
                 created_at TEXT NOT NULL, revoked_at TEXT
             );
             CREATE TABLE api_auth_state (
                 token_hash TEXT PRIMARY KEY, failures INTEGER NOT NULL,
                 failure_window_start INTEGER NOT NULL, locked_until INTEGER,
                 rate_window_start INTEGER NOT NULL, request_count INTEGER NOT NULL,
                 updated_at INTEGER NOT NULL
             );
             CREATE TABLE journal_entries (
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
                 id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL, document_id TEXT,
                 model TEXT, schema_version TEXT, payload_json TEXT NOT NULL,
                 confidence_bp INTEGER, created_at TEXT
             );
             CREATE TABLE source_documents (
                 id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL,
                 channel TEXT NOT NULL DEFAULT 'UPLOAD',
                 storage_uri TEXT NOT NULL DEFAULT '',
                 sha256 TEXT NOT NULL DEFAULT '', mime_type TEXT NOT NULL DEFAULT 'application/pdf',
                 received_at TEXT NOT NULL DEFAULT 'now', doc_type TEXT,
                 triage_status TEXT NOT NULL DEFAULT 'RECEIVED',
                 complexity TEXT, mm_operator TEXT, error_message TEXT
             );
             CREATE TABLE audit_log (
                 id TEXT PRIMARY KEY, tenant_id TEXT, actor TEXT NOT NULL, action TEXT NOT NULL,
                 entity TEXT NOT NULL, entity_id TEXT NOT NULL, detail_json TEXT, at TEXT NOT NULL
             );
             CREATE TABLE accounts (code TEXT PRIMARY KEY, is_postable INTEGER NOT NULL);
             CREATE TABLE journal_codes (
                 tenant_id TEXT NOT NULL, code TEXT NOT NULL, label TEXT NOT NULL,
                 kind TEXT NOT NULL, is_active INTEGER NOT NULL DEFAULT 1
             );
             CREATE TABLE financial_accounts (
                 id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL, kind TEXT NOT NULL,
                 label TEXT NOT NULL, mm_operator TEXT, external_ref TEXT,
                 ledger_account_code TEXT NOT NULL, journal_code TEXT NOT NULL,
                 is_active INTEGER NOT NULL DEFAULT 1, created_at TEXT NOT NULL
             );
             CREATE TABLE statement_lines (
                 id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL,
                 financial_account_id TEXT NOT NULL, document_id TEXT NOT NULL,
                 line_no INTEGER NOT NULL, value_date TEXT NOT NULL, label TEXT NOT NULL,
                 amount_xof INTEGER NOT NULL, balance_after_xof INTEGER,
                 counterparty TEXT, bank_ref TEXT, is_fee INTEGER NOT NULL DEFAULT 0,
                 match_status TEXT NOT NULL DEFAULT 'UNMATCHED',
                 matched_entry_id TEXT, created_at TEXT NOT NULL
             );
             CREATE TABLE match_suggestions (
                 id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL,
                 statement_line_id TEXT NOT NULL, candidate_entry_id TEXT NOT NULL,
                 score INTEGER NOT NULL, rule_applied TEXT NOT NULL, created_at TEXT NOT NULL
             );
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
        sqlx::query(
            "INSERT INTO accounts (code, is_postable) VALUES ('6317', 1), ('55', 1),
             ('4452', 1), ('401', 1), ('601', 1), ('521', 1), ('551', 1)",
        )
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
            sqlx::raw_sql(&format!(
                "INSERT INTO journal_codes (tenant_id, code, label, kind) \
                 VALUES ('{t}', 'BQ', 'Journal de banque', 'BANK'), \
                        ('{t}', 'MM', 'Journal Mobile Money', 'MOBILE_MONEY');
                 INSERT INTO source_documents (id, tenant_id) VALUES ('doc-{t}', '{t}');
                 INSERT INTO financial_accounts
                 (id, tenant_id, kind, label, ledger_account_code, journal_code, created_at)
                 VALUES ('fa-bank-{t}', '{t}', 'BANK', 'banque test', '521', 'BQ', 'now'),
                        ('fa-mm-{t}', '{t}', 'MOBILE_MONEY', 'wave test', '55', 'MM', 'now');
                 UPDATE financial_accounts SET mm_operator = 'WAVE' WHERE id = 'fa-mm-{t}';
                 INSERT INTO journal_entries
                 (id, tenant_id, journal_code, entry_date, description, status, created_at)
                 VALUES ('posted-1-{t}', '{t}', 'OD', '2026-01-01', 'posted entry', 'POSTED', 'now'),
                        ('posted-2-{t}', '{t}', 'OD', '2026-01-02', 'posted entry 2', 'POSTED', 'now');
                 INSERT INTO statement_lines
                 (id, tenant_id, financial_account_id, document_id, line_no, value_date,
                  label, amount_xof, bank_ref, created_at)
                 VALUES ('sl-1-{t}', '{t}', 'fa-bank-{t}', 'doc-{t}', 1, '2026-01-02',
                         'virement client', 54000, 'REF-1', 'now'),
                        ('sl-2-{t}', '{t}', 'fa-mm-{t}', 'doc-{t}', 2, '2026-01-03',
                         'paiement wave', -10000, NULL, 'now');
                 INSERT INTO match_suggestions
                 (id, tenant_id, statement_line_id, candidate_entry_id, score, rule_applied, created_at)
                 VALUES ('sug-1-{t}', '{t}', 'sl-1-{t}', 'posted-1-{t}', 10000, 'SAME_REFERENCE', 'now'),
                        ('sug-2-{t}', '{t}', 'sl-1-{t}', 'posted-2-{t}', 9000, 'AMOUNT_DATE', 'now'),
                        ('sug-3-{t}', '{t}', 'sl-1-{t}', 'entry-{t}', 8000, 'MOBILE_MONEY_SPLIT', 'now');",
                t = tenant_id
            ))
            .execute(&pool)
            .await?;
        }
        let tokens = TestTokens {
            a: Uuid::new_v4().simple().to_string(),
            b: Uuid::new_v4().simple().to_string(),
            read_a: Uuid::new_v4().simple().to_string(),
            hash_key: Uuid::new_v4().to_string().into_bytes(),
        };
        let mut state = AppState::new(pool.clone(), tokens.hash_key.clone())?;
        if let Some(ingestion) = ingestion {
            state = state.with_ingestion(ingestion);
        }
        state
            .bootstrap_tokens(vec![
                TenantCredential {
                    tenant_id: "tenant-a".to_owned(),
                    actor_id: "reviewer-a".to_owned(),
                    token: tokens.a.clone(),
                    scopes: vec![ApiScope::Admin],
                },
                TenantCredential {
                    tenant_id: "tenant-b".to_owned(),
                    actor_id: "reviewer-b".to_owned(),
                    token: tokens.b.clone(),
                    scopes: vec![ApiScope::Admin],
                },
                TenantCredential {
                    tenant_id: "tenant-a".to_owned(),
                    actor_id: "reader-a".to_owned(),
                    token: tokens.read_a.clone(),
                    scopes: vec![ApiScope::Read],
                },
            ])
            .await?;
        Ok((router(state), pool, tokens))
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
        let (app, pool, tokens) = test_app().await?;
        let list = request(app.clone(), &tokens.a, "GET", "/hitl", "").await;
        assert_eq!(list.status(), StatusCode::OK);
        let body = to_bytes(list.into_body(), usize::MAX).await?;
        let value: Value = serde_json::from_slice(&body)?;
        assert_eq!(value["tasks"].as_array().map(Vec::len), Some(1));
        assert_eq!(value["tasks"][0]["id"], "task-tenant-a");

        let cross_tenant = request(app.clone(), &tokens.a, "GET", "/hitl/task-tenant-b", "").await;
        assert_eq!(cross_tenant.status(), StatusCode::NOT_FOUND);
        let tenant_b_list = request(app.clone(), &tokens.b, "GET", "/hitl", "").await;
        let tenant_b_value: Value =
            serde_json::from_slice(&to_bytes(tenant_b_list.into_body(), usize::MAX).await?)?;
        assert_eq!(tenant_b_value["tasks"][0]["id"], "task-tenant-b");

        let approved = request(
            app.clone(),
            &tokens.a,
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
    async fn tenant_creation_seeds_journals_accounts_threshold_token_and_audits() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        let response = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants",
            r#"{
                "id": "tenant-c", "name": "Cabinet C", "country_code": "CI",
                "financial_accounts": [
                    {"id": "fa-bank-c", "kind": "BANK", "label": "SGBCI courant",
                     "ledger_account_code": "521", "journal_code": "BQ"},
                    {"id": "fa-mm-c", "kind": "MOBILE_MONEY", "label": "Wave entreprise",
                     "mm_operator": "WAVE", "ledger_account_code": "551", "journal_code": "MM"}
                ]
            }"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::CREATED);
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        assert_eq!(value["id"], "tenant-c");
        assert_eq!(value["country_code"], "CI");
        assert_eq!(value["hitl_amount_threshold_xof"], "1000000");
        assert_eq!(
            value["journals"].as_array().map(Vec::len),
            Some(7),
            "all default journals are seeded"
        );
        for code in ["HA", "VE", "BQ", "CA", "OD", "AN", "MM"] {
            assert!(value["journals"]
                .as_array()
                .is_some_and(|journals| journals.iter().any(|journal| journal == code)));
        }
        assert_eq!(
            value["financial_accounts"].as_array().map(Vec::len),
            Some(2)
        );
        let token = value["token"].as_str().expect("first token returned once");
        assert!(token.starts_with("ohada_"));
        assert_eq!(value["token_scopes"], json!(["admin"]));

        let tenant: (String, i64) = sqlx::query_as(
            "SELECT country_code, hitl_amount_threshold_xof FROM tenants WHERE id = 'tenant-c'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(tenant, ("CI".to_owned(), 1_000_000));
        let journal_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM journal_codes WHERE tenant_id = 'tenant-c'")
                .fetch_one(&pool)
                .await?;
        assert_eq!(journal_count, 7);
        let journal_kinds: Vec<String> = sqlx::query_scalar(
            "SELECT kind FROM journal_codes WHERE tenant_id = 'tenant-c' ORDER BY code",
        )
        .fetch_all(&pool)
        .await?;
        assert_eq!(
            journal_kinds,
            [
                "OPENING",
                "BANK",
                "CASH",
                "PURCHASES",
                "MOBILE_MONEY",
                "MISC",
                "SALES"
            ]
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>()
        );
        let account_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM financial_accounts WHERE tenant_id = 'tenant-c'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(account_count, 2);
        let other_tenant_journals: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM journal_codes WHERE tenant_id = 'tenant-a'")
                .fetch_one(&pool)
                .await?;
        assert_eq!(other_tenant_journals, 2, "other tenants are untouched");
        let stored_hash: String =
            sqlx::query_scalar("SELECT token_hash FROM api_tokens WHERE tenant_id = 'tenant-c'")
                .fetch_one(&pool)
                .await?;
        assert_ne!(stored_hash, token, "only the token hash is stored");
        let audit: (String, String) = sqlx::query_as(
            "SELECT action, entity FROM audit_log \
             WHERE tenant_id = 'tenant-c' AND action = 'TENANT_CREATE'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(audit, ("TENANT_CREATE".to_owned(), "TENANT".to_owned()));

        // Le premier jeton authentifie le nouveau tenant.
        let list = request(app.clone(), token, "GET", "/hitl", "").await;
        assert_eq!(list.status(), StatusCode::OK);

        // Doublon refuse proprement, sans effet de bord.
        let duplicate = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants",
            r#"{"id": "tenant-c", "name": "Cabinet C", "country_code": "CI"}"#,
        )
        .await;
        assert_eq!(duplicate.status(), StatusCode::CONFLICT);
        let tenant_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM tenants WHERE id = 'tenant-c'")
                .fetch_one(&pool)
                .await?;
        assert_eq!(tenant_count, 1);

        // Pays invalide et seuil explicite a zero (desactive).
        let invalid_country = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants",
            r#"{"id": "tenant-d", "name": "Cabinet D", "country_code": "FR"}"#,
        )
        .await;
        assert_eq!(invalid_country.status(), StatusCode::BAD_REQUEST);
        let disabled = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants",
            r#"{"id": "tenant-d", "name": "Cabinet D", "country_code": "TG",
                "hitl_amount_threshold_xof": "0"}"#,
        )
        .await;
        assert_eq!(disabled.status(), StatusCode::CREATED);
        let disabled_value: Value =
            serde_json::from_slice(&to_bytes(disabled.into_body(), usize::MAX).await?)?;
        assert_eq!(disabled_value["hitl_amount_threshold_xof"], "0");
        Ok(())
    }

    #[tokio::test]
    async fn correction_posts_and_records_audit() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        let response = request(
            app,
            &tokens.a,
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
        let action: String = sqlx::query_scalar(
            "SELECT action FROM audit_log WHERE tenant_id = 'tenant-a' AND action = 'CORRECT'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(action, "CORRECT");
        Ok(())
    }

    #[tokio::test]
    async fn task_detail_returns_extraction_imputation_and_reasons() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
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

        let response = request(app, &tokens.a, "GET", "/hitl/task-tenant-a", "").await;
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
        let (app, pool, tokens) = test_app().await?;
        let response = request(
            app,
            &tokens.a,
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
        let audit_action: String = sqlx::query_scalar(
            "SELECT action FROM audit_log WHERE tenant_id = 'tenant-a' AND action = 'REJECT'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(audit_action, "REJECT");
        Ok(())
    }

    #[tokio::test]
    async fn posted_correction_creates_a_reversal_without_editing_original() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        let approved = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/hitl/task-tenant-a/approve",
            r#"{}"#,
        )
        .await;
        assert_eq!(approved.status(), StatusCode::OK);

        let response = request(
            app,
            &tokens.a,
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
        let (app, pool, tokens) = test_app().await?;
        let state = AppState::new(pool, tokens.hash_key.clone())?;
        let mut receiver = state.subscribe_pending_hitl();
        state.notify_pending_hitl("tenant-a", "task-tenant-a");
        assert_eq!(receiver.recv().await?.task_id, "task-tenant-a");

        let count = request(app, &tokens.a, "GET", "/hitl/count", "").await;
        let value: Value = serde_json::from_slice(&to_bytes(count.into_body(), usize::MAX).await?)?;
        assert_eq!(value["count"], 1);
        Ok(())
    }

    #[tokio::test]
    async fn rotation_revokes_old_token_and_audits_without_storing_plaintext() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        let response = request(app.clone(), &tokens.a, "POST", "/auth/rotate", "").await;
        assert_eq!(response.status(), StatusCode::OK);
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        let replacement = value["token"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("rotation response omitted token"))?;

        let old_token = request(app.clone(), &tokens.a, "GET", "/hitl", "").await;
        assert_eq!(old_token.status(), StatusCode::UNAUTHORIZED);
        let new_token = request(app.clone(), replacement, "GET", "/hitl", "").await;
        assert_eq!(new_token.status(), StatusCode::OK);

        let stored_hash: String = sqlx::query_scalar(
            "SELECT token_hash FROM api_tokens WHERE tenant_id = 'tenant-a' AND revoked_at IS NULL",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(stored_hash, hash_token(&tokens.hash_key, replacement)?);
        assert_ne!(stored_hash, replacement);
        let revoked: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM api_tokens WHERE token_hash = $1 AND revoked_at IS NOT NULL",
        )
        .bind(hash_token(&tokens.hash_key, &tokens.a)?)
        .fetch_one(&pool)
        .await?;
        assert_eq!(revoked, 1);
        let restarted = router(AppState::new(pool.clone(), tokens.hash_key.clone())?);
        let bootstrap = AppState::new(pool.clone(), tokens.hash_key.clone())?;
        bootstrap
            .bootstrap_tokens(vec![TenantCredential {
                tenant_id: "tenant-a".to_owned(),
                actor_id: "reviewer-a".to_owned(),
                token: tokens.a.clone(),
                scopes: vec![ApiScope::Admin],
            }])
            .await?;
        let old_after_restart = request(restarted, &tokens.a, "GET", "/hitl", "").await;
        assert_eq!(old_after_restart.status(), StatusCode::UNAUTHORIZED);
        let rotations: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log WHERE tenant_id = 'tenant-a' AND action = 'TOKEN_ROTATE'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(rotations, 1);
        Ok(())
    }

    #[tokio::test]
    async fn unknown_tokens_are_rejected_and_audited() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        let unknown = Uuid::new_v4().simple().to_string();
        let response = request(app, &unknown, "GET", "/hitl", "").await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        let (tenant_id, action): (Option<String>, String) =
            sqlx::query_as("SELECT tenant_id, action FROM audit_log WHERE entity_id = $1")
                .bind(hash_token(&tokens.hash_key, &unknown)?)
                .fetch_one(&pool)
                .await?;
        assert_eq!(tenant_id, None);
        assert_eq!(action, "AUTH_FAILURE");
        Ok(())
    }

    #[tokio::test]
    async fn insufficient_scope_is_forbidden_and_audited() -> Result<()> {
        let (_, pool, tokens) = test_app().await?;
        let token = Uuid::new_v4().simple().to_string();
        sqlx::query(
            "INSERT INTO api_tokens (id, tenant_id, actor, token_hash, scopes, created_at) \
             VALUES ($1, 'tenant-a', 'reader', $2, 'read', 'now')",
        )
        .bind(Uuid::new_v4().to_string())
        .bind(hash_token(&tokens.hash_key, &token)?)
        .execute(&pool)
        .await?;
        let app = router(AppState::new(pool.clone(), tokens.hash_key.clone())?);

        let read = request(app.clone(), &token, "GET", "/hitl", "").await;
        assert_eq!(read.status(), StatusCode::OK);
        let write = request(app, &token, "POST", "/hitl/task-tenant-a/approve", "{}").await;
        assert_eq!(write.status(), StatusCode::FORBIDDEN);
        let denied: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log WHERE tenant_id = 'tenant-a' AND action = 'AUTH_SCOPE_DENIED'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(denied, 1);
        Ok(())
    }

    #[tokio::test]
    async fn repeated_authentication_failures_trigger_temporary_lockout() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        let second_app = router(AppState::new(pool.clone(), tokens.hash_key.clone())?);
        let unknown = Uuid::new_v4().simple().to_string();
        for attempt in 0..AUTH_FAILURE_LIMIT {
            let current_app = if attempt % 2 == 0 {
                app.clone()
            } else {
                second_app.clone()
            };
            let response = request(current_app, &unknown, "GET", "/hitl", "").await;
            let expected = if attempt + 1 == AUTH_FAILURE_LIMIT {
                StatusCode::LOCKED
            } else {
                StatusCode::UNAUTHORIZED
            };
            assert_eq!(response.status(), expected);
        }
        let locked = request(second_app, &unknown, "GET", "/hitl", "").await;
        assert_eq!(locked.status(), StatusCode::LOCKED);
        let lockouts: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log WHERE action = 'AUTH_LOCKOUT' AND entity_id = $1",
        )
        .bind(hash_token(&tokens.hash_key, &unknown)?)
        .fetch_one(&pool)
        .await?;
        assert_eq!(lockouts, 1);
        let failures: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log WHERE action = 'AUTH_FAILURE' AND entity_id = $1",
        )
        .bind(hash_token(&tokens.hash_key, &unknown)?)
        .fetch_one(&pool)
        .await?;
        assert_eq!(failures, i64::from(AUTH_FAILURE_LIMIT) + 1);
        Ok(())
    }

    #[tokio::test]
    async fn authenticated_requests_are_rate_limited_per_token() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        let second_app = router(AppState::new(pool, tokens.hash_key.clone())?);
        for request_number in 0..RATE_LIMIT_REQUESTS {
            let current_app = if request_number % 2 == 0 {
                app.clone()
            } else {
                second_app.clone()
            };
            let response = request(current_app, &tokens.a, "GET", "/hitl/count", "").await;
            assert_eq!(response.status(), StatusCode::OK);
        }
        let limited = request(second_app, &tokens.a, "GET", "/hitl/count", "").await;
        assert_eq!(limited.status(), StatusCode::TOO_MANY_REQUESTS);
        Ok(())
    }

    #[test]
    fn credentials_reject_malformed_records() {
        assert!(parse_tenant_credentials("tenant:actor").is_err());
        let token = Uuid::new_v4().simple().to_string();
        let legacy = parse_tenant_credentials(&format!("tenant:actor:{token}"));
        assert!(legacy
            .as_ref()
            .is_ok_and(|values| values.len() == 1 && values[0].scopes == [ApiScope::Read]));
        let scoped = parse_tenant_credentials(&format!("tenant:actor:read,hitl:{token}"));
        assert!(scoped.as_ref().is_ok_and(|values| {
            values.len() == 1 && values[0].scopes == [ApiScope::Read, ApiScope::Hitl]
        }));
        assert!(parse_tenant_credentials(&format!("tenant:actor:write:{token}")).is_err());
    }

    // --- Document ingestion (#36) ---------------------------------------

    use core_accounting::{
        AccountCatalog, AccountCode, ConfidenceBp, EntryIdGenerator, EntryKind, EntryPolicyContext,
        JournalEntryDraft, JournalKind, JournalLine, JournalRoute, LineRole, Side, Xof,
    };
    use ingestion::{persist_entry_generation, EntryStage, EntryStageOutcome, Ingestion};
    use std::path::PathBuf;

    /// Same valid invoice payload as the ai-pipeline fixtures (no
    /// e-invoice, CI): the fixture entry stage routes it to HITL.
    const INVOICE_EXTRACTION: &str = r#"{
      "schema_version":"1","document_type":"PURCHASE_INVOICE","currency":"XOF",
      "supplier":{"name":"Fournisseur","tax_id":null,"tax_id_kind":"ABSENT","confidence_bp":9000},
      "document":{"number":"F-1","issue_date":"2026-01-01","confidence_bp":9000},
      "lines":[{"line_ref":"L1","description":"Service","amount_ht":1000,"vat_rate_printed_pct":18,
        "vat_amount":180,"amount_ttc":1180,"confidence_bp":9500}],
      "totals":{"total_ht":1000,"total_vat":180,"total_ttc":1180,"arithmetic_consistent":false},
      "e_invoice":{"kind":"NONE","qr_code_present":false,"evidence":""},
      "tg_tax_attestation":{"status":"NOT_APPLICABLE"},
      "mobile_money":{"is_mobile_money":false},
      "quality":{"overall_confidence_bp":9500,"flags":[]}
    }"#;

    const STATEMENT_EXTRACTION: &str = r#"{
      "schema_version":"1","document_type":"BANK_STATEMENT","currency":"XOF",
      "financial_account":{"kind":"BANK","account_name":null,"account_ref":null,"operator":null},
      "period":{"start_date":"2026-01-01","end_date":"2026-01-31"},
      "opening_balance_xof":1000,"closing_balance_xof":1180,
      "lines":[{"line_no":1,"value_date":"2026-01-02","label":"Virement","amount_xof":180,
        "balance_after_xof":1180,"bank_ref":null,"is_fee":false,"counterparty":null,"confidence_bp":9000}],
      "flags":[],"overall_confidence_bp":9500
    }"#;

    struct MockJev(ai_pipeline::JevTriage);

    impl ai_pipeline::JevClient for MockJev {
        fn triage(
            &self,
            _document: &ai_pipeline::DocumentInput,
        ) -> Result<ai_pipeline::JevTriage, ai_pipeline::PipelineError> {
            Ok(self.0.clone())
        }
    }

    struct MockGemini {
        response: String,
    }

    impl ai_pipeline::GeminiClient for MockGemini {
        fn extract(
            &self,
            _request: ai_pipeline::GeminiRequest<'_>,
        ) -> Result<String, ai_pipeline::PipelineError> {
            Ok(self.response.clone())
        }
    }

    struct FailingGemini;

    impl ai_pipeline::GeminiClient for FailingGemini {
        fn extract(
            &self,
            _request: ai_pipeline::GeminiRequest<'_>,
        ) -> Result<String, ai_pipeline::PipelineError> {
            Err(ai_pipeline::PipelineError::InvalidJson)
        }
    }

    struct FixtureCatalog;

    impl AccountCatalog for FixtureCatalog {
        fn contains(&self, code: &AccountCode) -> bool {
            matches!(code.as_str(), "601" | "4452" | "401")
        }
    }

    struct UuidEntryIds;

    impl EntryIdGenerator for UuidEntryIds {
        fn next_id(&mut self) -> String {
            Uuid::new_v4().to_string()
        }
    }

    /// Test-only entry stage: builds a balanced draft from the invoice
    /// totals (601 HT / 4452 VAT / 401 TTC) and runs the production
    /// `generate_entry` + persistence. It proves the ingestion ->
    /// decision -> HITL wiring; it is NOT a production draft builder
    /// (real accounts come from imputation, which needs an embedding
    /// provider that does not exist yet — see `ingestion.rs`).
    struct FixtureEntryStage;

    impl EntryStage for FixtureEntryStage {
        #[allow(clippy::too_many_arguments)]
        fn process<'a>(
            &'a self,
            pool: &'a AnyPool,
            tenant_id: &'a str,
            document_id: &'a str,
            extraction_id: &'a str,
            payload: &'a Value,
            confidence_bp: u16,
            country: core_accounting::CountryCode,
            settings: core_accounting::TenantHitlSettings,
            now: &'a str,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<Output = Result<Option<EntryStageOutcome>, ApiError>>
                    + Send
                    + 'a,
            >,
        > {
            Box::pin(async move {
                if payload["document_type"].as_str() != Some("PURCHASE_INVOICE") {
                    return Ok(None);
                }
                let total_ht = payload["totals"]["total_ht"].as_i64().unwrap_or(0);
                let total_vat = payload["totals"]["total_vat"].as_i64().unwrap_or(0);
                let total_ttc = payload["totals"]["total_ttc"].as_i64().unwrap_or(0);
                let entry_date = payload["document"]["issue_date"]
                    .as_str()
                    .unwrap_or("2026-01-01")
                    .to_owned();
                let description = format!(
                    "{} {}",
                    payload["supplier"]["name"].as_str().unwrap_or(""),
                    payload["document"]["number"].as_str().unwrap_or("")
                );
                let mut lines = vec![JournalLine {
                    line_no: 1,
                    account: AccountCode::new("601").map_err(|_| ApiError::internal())?,
                    side: Side::Debit,
                    amount: Xof(total_ht),
                    role: LineRole::Principal,
                    third_party_id: None,
                    label: None,
                    tax_rule_id: None,
                }];
                if total_vat > 0 {
                    lines.push(JournalLine {
                        line_no: 2,
                        account: AccountCode::new("4452").map_err(|_| ApiError::internal())?,
                        side: Side::Debit,
                        amount: Xof(total_vat),
                        role: LineRole::VatInput,
                        third_party_id: None,
                        label: None,
                        tax_rule_id: None,
                    });
                }
                lines.push(JournalLine {
                    line_no: 3,
                    account: AccountCode::new("401").map_err(|_| ApiError::internal())?,
                    side: Side::Credit,
                    amount: Xof(total_ttc),
                    role: LineRole::ThirdParty,
                    third_party_id: None,
                    label: None,
                    tax_rule_id: None,
                });
                let draft = JournalEntryDraft {
                    id: Uuid::new_v4().to_string(),
                    tenant_id: tenant_id.to_owned(),
                    journal_code: "HA".to_owned(),
                    entry_date: entry_date.clone(),
                    description,
                    document_id: Some(document_id.to_owned()),
                    reverses_entry_id: None,
                    confidence: ConfidenceBp::new(confidence_bp).ok(),
                    lines,
                };
                let context = EntryPolicyContext {
                    country,
                    entry_kind: EntryKind::PurchaseInvoice,
                    entry_date,
                    created_at: now.to_owned(),
                    decision_amount_xof: Xof(total_ttc),
                    purchase_invoice_with_vat: total_vat > 0,
                    electronic_invoice_present: payload["e_invoice"]["kind"].as_str()
                        != Some("NONE"),
                    supplier_known: payload["supplier"]["name"].as_str().is_some(),
                    supplier_has_tax_id: payload["supplier"]["tax_id"].as_str().is_some(),
                    ci_exemption: None,
                    tax_attestation_expires_on: None,
                    unverified_tax_rule_ids: Vec::new(),
                };
                let mut ids = UuidEntryIds;
                let generation = core_accounting::generate_entry(
                    draft,
                    JournalRoute::Invoice {
                        code: "HA".to_owned(),
                        kind: JournalKind::Purchases,
                    },
                    &context,
                    settings,
                    &FixtureCatalog,
                    &mut ids,
                )
                .map_err(|_| ApiError::internal())?;
                let outcome =
                    persist_entry_generation(pool, tenant_id, extraction_id, &generation, now)
                        .await?;
                Ok(Some(outcome))
            })
        }
    }

    fn test_storage_dir() -> PathBuf {
        std::env::temp_dir().join(format!("ohada-ingest-test-{}", Uuid::new_v4().simple()))
    }

    fn invoice_triage() -> ai_pipeline::JevTriage {
        ai_pipeline::JevTriage {
            is_accounting_document: true,
            document_type: Some(ai_pipeline::DocumentType::PurchaseInvoice),
            complexity: Some(ai_pipeline::DocumentComplexity::Simple),
        }
    }

    fn invoice_ingestion(storage_dir: PathBuf) -> Ingestion {
        Ingestion {
            storage_dir,
            jev: Arc::new(MockJev(invoice_triage())),
            gemini: Arc::new(MockGemini {
                response: INVOICE_EXTRACTION.to_owned(),
            }),
            entry_stage: Arc::new(FixtureEntryStage),
        }
    }

    async fn request_raw(
        app: Router,
        token: &str,
        method: &str,
        uri: &str,
        content_type: &str,
        body: Vec<u8>,
    ) -> Response {
        app.oneshot(
            Request::builder()
                .method(method)
                .uri(uri)
                .header(header::AUTHORIZATION, ["Bearer ", token].concat())
                .header(header::CONTENT_TYPE, content_type)
                .body(Body::from(body))
                .expect("test request is valid"),
        )
        .await
        .expect("router response")
    }

    fn multipart_body(
        boundary: &str,
        file_bytes: &[u8],
        filename: &str,
        mime: &str,
        financial_account_id: Option<&str>,
    ) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\nContent-Type: {mime}\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(file_bytes);
        body.extend_from_slice(b"\r\n");
        if let Some(account) = financial_account_id {
            body.extend_from_slice(
                format!(
                    "--{boundary}\r\nContent-Disposition: form-data; name=\"financial_account_id\"\r\n\r\n{account}\r\n"
                )
                .as_bytes(),
            );
        }
        body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
        body
    }

    async fn upload(
        app: Router,
        token: &str,
        uri: &str,
        content_type: &str,
        body: Vec<u8>,
    ) -> (StatusCode, Value) {
        let response = request_raw(app, token, "POST", uri, content_type, body).await;
        let status = response.status();
        let value: Value = serde_json::from_slice(
            &to_bytes(response.into_body(), usize::MAX)
                .await
                .expect("response body"),
        )
        .expect("response is JSON");
        (status, value)
    }

    async fn fetch_json(app: Router, token: &str, uri: &str) -> (StatusCode, Value) {
        let response = request(app, token, "GET", uri, "").await;
        let status = response.status();
        let value: Value = serde_json::from_slice(
            &to_bytes(response.into_body(), usize::MAX)
                .await
                .expect("response body"),
        )
        .expect("response is JSON");
        (status, value)
    }

    #[tokio::test]
    async fn upload_invoice_reaches_pending_hitl_visible_via_hitl_endpoints() -> Result<()> {
        let storage_dir = test_storage_dir();
        let (app, pool, tokens) =
            test_app_with_ingestion(Some(invoice_ingestion(storage_dir.clone()))).await?;
        let boundary = "----testboundary";
        let body = multipart_body(
            boundary,
            b"%PDF-1.4 fake invoice",
            "facture.pdf",
            "application/pdf",
            None,
        );
        let (status, value) = upload(
            app.clone(),
            &tokens.a,
            "/documents",
            &format!("multipart/form-data; boundary={boundary}"),
            body,
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(value["document"]["status"], "PENDING_HITL");
        assert_eq!(value["document"]["triage_status"], "ACCEPTED");
        assert_eq!(value["document"]["document_type"], "PURCHASE_INVOICE");
        assert_eq!(value["document"]["entry_deferred_reason"], Value::Null);
        let document_id = value["document"]["id"]
            .as_str()
            .expect("document id")
            .to_owned();
        let task_id = value["document"]["hitl_task_id"]
            .as_str()
            .expect("hitl task id")
            .to_owned();
        assert!(value["document"]["entry_id"].as_str().is_some());
        assert!(storage_dir
            .join("tenant-a")
            .join(value["document"]["sha256"].as_str().unwrap())
            .exists());

        let (detail_status, detail) =
            fetch_json(app.clone(), &tokens.a, &format!("/hitl/{task_id}")).await;
        assert_eq!(detail_status, StatusCode::OK);
        assert_eq!(detail["entry"]["status"], "PENDING_HITL");
        assert_eq!(detail["reasons"][0]["reason_code"], "MISSING_E_INVOICE");
        assert_eq!(detail["entry"]["description"], "Fournisseur F-1");

        let (fetched_status, fetched) =
            fetch_json(app.clone(), &tokens.a, &format!("/documents/{document_id}")).await;
        assert_eq!(fetched_status, StatusCode::OK);
        assert_eq!(fetched["document"]["status"], "PENDING_HITL");

        let audits: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log WHERE tenant_id = 'tenant-a' AND action = 'DOCUMENT_INGEST'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(audits, 1);
        let _ = std::fs::remove_dir_all(&storage_dir);
        Ok(())
    }

    #[tokio::test]
    async fn duplicate_sha256_is_rejected_without_duplicating_rows() -> Result<()> {
        let storage_dir = test_storage_dir();
        let (app, pool, tokens) =
            test_app_with_ingestion(Some(invoice_ingestion(storage_dir.clone()))).await?;
        let bytes = b"%PDF-1.4 same invoice".to_vec();
        let (first_status, first_value) = upload(
            app.clone(),
            &tokens.a,
            "/documents",
            "application/pdf",
            bytes.clone(),
        )
        .await;
        assert_eq!(first_status, StatusCode::CREATED);
        let (second_status, second_value) = upload(
            app.clone(),
            &tokens.a,
            "/documents",
            "application/pdf",
            bytes,
        )
        .await;
        assert_eq!(second_status, StatusCode::CONFLICT);
        assert_eq!(second_value["error"], "duplicate document");
        assert_eq!(second_value["document_id"], first_value["document"]["id"]);
        let documents: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM source_documents WHERE sha256 = $1")
                .bind(first_value["document"]["sha256"].as_str().unwrap())
                .fetch_one(&pool)
                .await?;
        assert_eq!(documents, 1);
        let extractions: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM extractions")
            .fetch_one(&pool)
            .await?;
        assert_eq!(extractions, 1);
        let _ = std::fs::remove_dir_all(&storage_dir);
        Ok(())
    }

    #[tokio::test]
    async fn extraction_failure_persists_error_status() -> Result<()> {
        let storage_dir = test_storage_dir();
        let ingestion = Ingestion {
            storage_dir: storage_dir.clone(),
            jev: Arc::new(MockJev(invoice_triage())),
            gemini: Arc::new(FailingGemini),
            entry_stage: Arc::new(FixtureEntryStage),
        };
        let (app, pool, tokens) = test_app_with_ingestion(Some(ingestion)).await?;
        let (status, value) = upload(
            app.clone(),
            &tokens.a,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 broken".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(value["document"]["status"], "ERROR");
        assert_eq!(
            value["document"]["error_message"],
            "invalid JSON returned by Gemini"
        );
        let document_id = value["document"]["id"]
            .as_str()
            .expect("document id")
            .to_owned();
        let (fetched_status, fetched) =
            fetch_json(app.clone(), &tokens.a, &format!("/documents/{document_id}")).await;
        assert_eq!(fetched_status, StatusCode::OK);
        assert_eq!(fetched["document"]["status"], "ERROR");
        let extractions: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM extractions")
            .fetch_one(&pool)
            .await?;
        assert_eq!(extractions, 0);
        let _ = std::fs::remove_dir_all(&storage_dir);
        Ok(())
    }

    #[tokio::test]
    async fn ignored_document_has_no_extraction() -> Result<()> {
        let storage_dir = test_storage_dir();
        let ingestion = Ingestion {
            storage_dir: storage_dir.clone(),
            jev: Arc::new(MockJev(ai_pipeline::JevTriage {
                is_accounting_document: false,
                document_type: None,
                complexity: None,
            })),
            gemini: Arc::new(MockGemini {
                response: INVOICE_EXTRACTION.to_owned(),
            }),
            entry_stage: Arc::new(FixtureEntryStage),
        };
        let (app, pool, tokens) = test_app_with_ingestion(Some(ingestion)).await?;
        let (status, value) = upload(
            app.clone(),
            &tokens.a,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 not an invoice".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(value["document"]["status"], "IGNORED");
        assert_eq!(value["document"]["extraction_id"], Value::Null);
        let extractions: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM extractions")
            .fetch_one(&pool)
            .await?;
        assert_eq!(extractions, 0);
        let _ = std::fs::remove_dir_all(&storage_dir);
        Ok(())
    }

    #[tokio::test]
    async fn statement_upload_persists_statement_lines() -> Result<()> {
        let storage_dir = test_storage_dir();
        let ingestion = Ingestion {
            storage_dir: storage_dir.clone(),
            jev: Arc::new(MockJev(ai_pipeline::JevTriage {
                is_accounting_document: true,
                document_type: Some(ai_pipeline::DocumentType::BankStatement),
                complexity: Some(ai_pipeline::DocumentComplexity::Complex),
            })),
            gemini: Arc::new(MockGemini {
                response: STATEMENT_EXTRACTION.to_owned(),
            }),
            entry_stage: Arc::new(FixtureEntryStage),
        };
        let (app, pool, tokens) = test_app_with_ingestion(Some(ingestion)).await?;
        sqlx::query(
            "INSERT INTO financial_accounts (id, tenant_id, kind, label, ledger_account_code, journal_code, created_at) \
             VALUES ('fa-a', 'tenant-a', 'BANK', 'Banque test', '520', 'BQ', 'now')",
        )
        .execute(&pool)
        .await?;
        let boundary = "----testboundary";
        let body = multipart_body(
            boundary,
            b"%PDF-1.4 statement",
            "releve.pdf",
            "application/pdf",
            Some("fa-a"),
        );
        let (status, value) = upload(
            app.clone(),
            &tokens.a,
            "/documents",
            &format!("multipart/form-data; boundary={boundary}"),
            body,
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(value["document"]["status"], "EXTRACTED");
        assert_eq!(value["document"]["statement_lines_count"], 1);
        let lines: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM statement_lines WHERE document_id = $1")
                .bind(value["document"]["id"].as_str().unwrap())
                .fetch_one(&pool)
                .await?;
        assert_eq!(lines, 1);
        let amount: i64 =
            sqlx::query_scalar("SELECT amount_xof FROM statement_lines WHERE document_id = $1")
                .bind(value["document"]["id"].as_str().unwrap())
                .fetch_one(&pool)
                .await?;
        assert_eq!(amount, 180);
        let _ = std::fs::remove_dir_all(&storage_dir);
        Ok(())
    }

    #[tokio::test]
    async fn document_endpoints_enforce_scopes_and_tenant_isolation() -> Result<()> {
        let storage_dir = test_storage_dir();
        let (app, _, tokens) =
            test_app_with_ingestion(Some(invoice_ingestion(storage_dir.clone()))).await?;
        let (forbidden_status, _) = upload(
            app.clone(),
            &tokens.read_a,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 read only".to_vec(),
        )
        .await;
        assert_eq!(forbidden_status, StatusCode::FORBIDDEN);
        let (status, value) = upload(
            app.clone(),
            &tokens.a,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 scoped".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let document_id = value["document"]["id"]
            .as_str()
            .expect("document id")
            .to_owned();
        let cross = request(
            app.clone(),
            &tokens.b,
            "GET",
            &format!("/documents/{document_id}"),
            "",
        )
        .await;
        assert_eq!(cross.status(), StatusCode::NOT_FOUND);
        // Same bytes under another tenant are a different document.
        let (other_status, _) = upload(
            app.clone(),
            &tokens.b,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 scoped".to_vec(),
        )
        .await;
        assert_eq!(other_status, StatusCode::CREATED);
        // Without an ingestion stack the endpoint answers 503.
        let (plain_app, _, plain_tokens) = test_app().await?;
        let (unavailable_status, _) = upload(
            plain_app,
            &plain_tokens.a,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 no stack".to_vec(),
        )
        .await;
        assert_eq!(unavailable_status, StatusCode::SERVICE_UNAVAILABLE);
        let _ = std::fs::remove_dir_all(&storage_dir);
        Ok(())
    }

    #[test]
    fn openapi_spec_covers_all_routes() {
        fn to_openapi_path(route: &str) -> String {
            route
                .split('/')
                .map(|segment| {
                    segment
                        .strip_prefix(':')
                        .map(|name| format!("{{{name}}}"))
                        .unwrap_or_else(|| segment.to_owned())
                })
                .collect::<Vec<_>>()
                .join("/")
        }
        let spec: Value =
            serde_json::from_str(OPENAPI_SPEC).expect("openapi spec must be valid json");
        let version = spec["openapi"].as_str().expect("openapi version");
        assert!(version.starts_with("3."), "openapi 3.x required");
        let paths = spec["paths"].as_object().expect("paths object");
        let documented: std::collections::BTreeSet<&String> = paths.keys().collect();
        let expected: std::collections::BTreeSet<String> = API_ROUTES
            .iter()
            .map(|route| to_openapi_path(route))
            .collect();
        for route in &expected {
            let entry = paths
                .get(route)
                .unwrap_or_else(|| panic!("route {route} missing from specs/openapi.json"));
            assert!(
                entry.as_object().is_some_and(|ops| !ops.is_empty()),
                "route {route} has no operation in specs/openapi.json"
            );
        }
        assert_eq!(
            documented.len(),
            expected.len(),
            "specs/openapi.json documents routes that do not exist: {documented:?} vs {expected:?}"
        );
    }

    #[test]
    fn xof_amounts_serialize_as_strings() {
        let line = CorrectionLine {
            account_code: "6317".to_owned(),
            debit: 90,
            credit: 0,
            line_role: "VAT_INPUT".to_owned(),
            third_party_id: None,
            label: None,
            tax_rule_id: None,
        };
        let value = serde_json::to_value(&line).expect("correction line serializes");
        assert_eq!(value["debit"], Value::from("90"));
        assert_eq!(value["credit"], Value::from("0"));

        let from_strings: CorrectionLine =
            serde_json::from_str(r#"{"account_code":"6317","debit":"90","credit":"0"}"#)
                .expect("string amounts deserialize");
        assert_eq!(from_strings.debit, 90);
        assert_eq!(from_strings.credit, 0);

        let from_numbers: CorrectionLine =
            serde_json::from_str(r#"{"account_code":"6317","debit":90,"credit":0}"#)
                .expect("integer amounts stay accepted");
        assert_eq!(from_numbers.debit, 90);

        assert!(serde_json::from_str::<CorrectionLine>(
            r#"{"account_code":"6317","debit":"9.5","credit":"0"}"#
        )
        .is_err());
    }

    #[tokio::test]
    async fn openapi_endpoint_serves_committed_spec() -> Result<()> {
        let (app, _pool, _tokens) = test_app().await?;
        let response = request(app, "", "GET", "/openapi.json", "").await;
        assert_eq!(response.status(), StatusCode::OK);
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        assert!(value["paths"]["/hitl"].is_object());
        assert!(value["paths"]["/auth/rotate"].is_object());
        Ok(())
    }
    #[tokio::test]
    async fn statement_lines_are_listed_with_filters_and_tenant_scoped() -> Result<()> {
        let (app, _pool, tokens) = test_app().await?;
        let response = request(
            app.clone(),
            &tokens.a,
            "GET",
            "/tenants/tenant-a/financial-accounts/fa-bank-tenant-a/statement-lines",
            "",
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        let lines = value["lines"].as_array().expect("lines array");
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0]["amount_xof"], Value::from("54000"));
        assert_eq!(lines[0]["is_fee"], Value::from(false));
        assert_eq!(lines[0]["match_status"], Value::from("UNMATCHED"));
        assert_eq!(lines[0]["bank_ref"], Value::from("REF-1"));

        let response = request(
            app.clone(),
            &tokens.a,
            "GET",
            "/tenants/tenant-a/financial-accounts/fa-bank-tenant-a/statement-lines?match_status=MATCHED",
            "",
        )
        .await;
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        assert_eq!(value["lines"].as_array().expect("lines array").len(), 0);

        let response = request(
            app.clone(),
            &tokens.a,
            "GET",
            "/tenants/tenant-a/financial-accounts/fa-bank-tenant-a/statement-lines?match_status=BOGUS",
            "",
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);

        let response = request(
            app.clone(),
            &tokens.a,
            "GET",
            "/tenants/tenant-b/financial-accounts/fa-bank-tenant-b/statement-lines",
            "",
        )
        .await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);

        let response = request(
            app,
            &tokens.a,
            "GET",
            "/tenants/tenant-a/financial-accounts/fa-unknown/statement-lines",
            "",
        )
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        Ok(())
    }

    #[tokio::test]
    async fn match_suggestions_are_sorted_and_posted_only() -> Result<()> {
        let (app, _pool, tokens) = test_app().await?;
        let response = request(
            app,
use axum::{
    extract::{Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use core_accounting::seed_default_journals;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::Sha256;
use sqlx::{any::AnyPoolOptions, Any, AnyPool, Row, Transaction};
use std::{collections::HashMap, sync::Arc, time::SystemTime};
use tokio::sync::broadcast;
use uuid::Uuid;

pub mod ingestion;

#[derive(Clone)]
pub struct AppState {
    pool: AnyPool,
    token_hash_key: Arc<Vec<u8>>,
    pending_hitl: broadcast::Sender<PendingHitlNotification>,
    /// Document ingestion stack (`POST /documents`); `None` disables the
    /// endpoint with 503 (e.g. provider keys missing at startup).
    ingestion: Option<Arc<ingestion::Ingestion>>,
}

#[derive(Clone)]
struct TenantPrincipal {
    tenant_id: String,
    actor_id: String,
    token_id: String,
    scopes: Vec<ApiScope>,
}

pub struct TenantCredential {
    pub tenant_id: String,
    pub actor_id: String,
    pub token: String,
    pub scopes: Vec<ApiScope>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ApiScope {
    Read,
    Hitl,
    Admin,
}

impl ApiScope {
    fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Hitl => "hitl",
            Self::Admin => "admin",
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct PendingHitlNotification {
    pub tenant_id: String,
    pub task_id: String,
}

impl AppState {
    pub fn new(pool: AnyPool, token_hash_key: Vec<u8>) -> Result<Self> {
        if token_hash_key.len() < 32 {
            bail!("API_TOKEN_HASH_KEY must be at least 32 bytes");
        }
        let (pending_hitl, _) = broadcast::channel(256);
        Ok(Self {
            pool,
            token_hash_key: Arc::new(token_hash_key),
            pending_hitl,
            ingestion: None,
        })
    }

    /// Attach the document ingestion stack built by
    /// [`ingestion::Ingestion::from_env`].
    pub fn with_ingestion(mut self, ingestion: ingestion::Ingestion) -> Self {
        self.ingestion = Some(Arc::new(ingestion));
        self
    }

    pub(crate) fn ingestion(&self) -> Option<Arc<ingestion::Ingestion>> {
        self.ingestion.clone()
    }

    pub async fn bootstrap_tokens(&self, credentials: Vec<TenantCredential>) -> Result<()> {
        if credentials.is_empty() {
            bail!("at least one tenant credential is required");
        }
        let mut hashes = HashMap::new();
        let mut seed_tenant = HashMap::new();
        let mut tx = self.pool.begin().await?;
        for credential in &credentials {
            if credential.tenant_id.trim().is_empty()
                || credential.actor_id.trim().is_empty()
                || credential.token.trim().is_empty()
                || credential.scopes.is_empty()
            {
                bail!("tenant credentials must not contain empty fields");
            }
            let token_hash = hash_token(&self.token_hash_key, &credential.token)?;
            if hashes.insert(token_hash.clone(), ()).is_some() {
                bail!("tenant credentials must use unique tokens");
            }
            if !seed_tenant.contains_key(&credential.tenant_id) {
                let existing: i64 =
                    sqlx::query_scalar("SELECT COUNT(*) FROM api_tokens WHERE tenant_id = $1")
                        .bind(&credential.tenant_id)
                        .fetch_one(&mut *tx)
                        .await?;
                seed_tenant.insert(credential.tenant_id.clone(), existing == 0);
            }
        }
        for credential in credentials {
            if !seed_tenant
                .get(&credential.tenant_id)
                .copied()
                .unwrap_or(false)
            {
                continue;
            }
            let token_hash = hash_token(&self.token_hash_key, &credential.token)?;
            let scopes = encode_scopes(&credential.scopes);
            sqlx::query(
                "INSERT INTO api_tokens (id, tenant_id, actor, token_hash, scopes, created_at) \
                 VALUES ($1, $2, $3, $4, $5, CAST(CURRENT_TIMESTAMP AS TEXT)) \
                 ON CONFLICT (token_hash) DO NOTHING",
            )
            .bind(Uuid::new_v4().to_string())
            .bind(credential.tenant_id)
            .bind(credential.actor_id)
            .bind(token_hash)
            .bind(scopes)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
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
        let fields = record.splitn(4, ':').collect::<Vec<_>>();
        let tenant_id = fields.first().copied().unwrap_or_default();
        let actor_id = fields.get(1).copied().unwrap_or_default();
        let (scopes, token) = if fields.len() == 4 {
            let scopes = parse_scopes(fields[2])
                .ok_or_else(|| anyhow::anyhow!("API_TENANT_TOKENS contains an unknown scope"))?;
            (scopes, fields[3].to_owned())
        } else {
            (
                vec![ApiScope::Read],
                fields.get(2).copied().unwrap_or_default().to_owned(),
            )
        };
        if tenant_id.is_empty() || actor_id.is_empty() || token.is_empty() {
            bail!("API_TENANT_TOKENS entries must use tenant_id:actor_id:[scopes:]token");
        }
        credentials.push(TenantCredential {
            tenant_id: tenant_id.to_owned(),
            actor_id: actor_id.to_owned(),
            token,
            scopes,
        });
    }
    if credentials.is_empty() {
        bail!("API_TENANT_TOKENS must contain at least one credential");
    }
    Ok(credentials)
}

fn parse_scopes(value: &str) -> Option<Vec<ApiScope>> {
    let scopes = value
        .split(',')
        .map(|scope| match scope {
            "read" => Some(ApiScope::Read),
            "hitl" => Some(ApiScope::Hitl),
            "admin" => Some(ApiScope::Admin),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()?;
    if scopes.is_empty() {
        return None;
    }
    Some(scopes)
}

fn encode_scopes(scopes: &[ApiScope]) -> String {
    scopes
        .iter()
        .map(|scope| scope.as_str())
        .collect::<Vec<_>>()
        .join(",")
}

fn decode_scopes(scopes: &str) -> Option<Vec<ApiScope>> {
    parse_scopes(scopes)
}

fn hash_token(key: &[u8], token: &str) -> Result<String> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key)
        .map_err(|_| anyhow::anyhow!("invalid API_TOKEN_HASH_KEY"))?;
    mac.update(token.as_bytes());
    Ok(format!("{:x}", mac.finalize().into_bytes()))
}

const AUTH_FAILURE_LIMIT: u32 = 5;
const AUTH_FAILURE_WINDOW_SECONDS: i64 = 300;
const AUTH_LOCK_DURATION_SECONDS: i64 = 300;
const RATE_LIMIT_REQUESTS: i64 = 60;
const RATE_LIMIT_WINDOW_SECONDS: i64 = 60;

/// Seuil HITL par defaut (XOF) applique a la creation d'un tenant, sauf
/// valeur fournie dans la requete. Meme defaut que la colonne
/// `tenants.hitl_amount_threshold_xof` (migration 0001) et que la regle
/// `AMOUNT_OVER_THRESHOLD` de `specs/hitl_policies.yaml` (defaut provisoire
/// a valider avec un cabinet pilote) ; `0` desactive le seuil.
const DEFAULT_HITL_AMOUNT_THRESHOLD_XOF: i64 = 1_000_000;

/// Operateurs Mobile Money acceptes (`financial_accounts.mm_operator`,
/// migration 0003).
const MM_OPERATORS: &[&str] = &[
    "WAVE",
    "ORANGE_MONEY",
    "MTN_MOMO",
    "MIXX_BY_YAS",
    "FLOOZ",
    "MOOV_MONEY",
    "OTHER",
];

fn unix_timestamp() -> Result<i64, ApiError> {
    let seconds = SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| ApiError::internal())?
        .as_secs();
    i64::try_from(seconds).map_err(|_| ApiError::internal())
}

async fn authenticate(
    headers: &HeaderMap,
    state: &AppState,
    required_scope: ApiScope,
) -> Result<TenantPrincipal, ApiError> {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .unwrap_or_default();
    let token_hash = hash_token(&state.token_hash_key, token).map_err(|_| ApiError::internal())?;
    let now = unix_timestamp()?;
    let locked_until: Option<i64> =
        sqlx::query_scalar("SELECT locked_until FROM api_auth_state WHERE token_hash = $1")
            .bind(&token_hash)
            .fetch_optional(&state.pool)
            .await?
            .flatten();
    if locked_until.is_some_and(|until| until > now) {
        audit_auth_event(
            &state.pool,
            None,
            "anonymous",
            "AUTH_FAILURE",
            &token_hash,
            "locked",
        )
        .await?;
        return Err(ApiError::new(
            StatusCode::LOCKED,
            "authentication temporarily locked",
        ));
    }

    let row = if token.is_empty() {
        None
    } else {
        sqlx::query(
            "SELECT id, tenant_id, actor, scopes FROM api_tokens \
             WHERE token_hash = $1 AND revoked_at IS NULL",
        )
        .bind(&token_hash)
        .fetch_optional(&state.pool)
        .await?
    };
    let Some(row) = row else {
        let locked_until: Option<i64> = sqlx::query_scalar(
            "INSERT INTO api_auth_state \
             (token_hash, failures, failure_window_start, locked_until, rate_window_start, request_count, updated_at) \
             VALUES ($1, 1, $2, NULL, $2, 0, $2) \
             ON CONFLICT (token_hash) DO UPDATE SET \
               failures = CASE WHEN $2 - api_auth_state.failure_window_start >= $3 \
                               THEN 1 ELSE api_auth_state.failures + 1 END, \
               failure_window_start = CASE WHEN $2 - api_auth_state.failure_window_start >= $3 \
                                           THEN $2 ELSE api_auth_state.failure_window_start END, \
               locked_until = CASE \
                 WHEN CASE WHEN $2 - api_auth_state.failure_window_start >= $3 \
                           THEN 1 ELSE api_auth_state.failures + 1 END >= $4 \
                 THEN $2 + $5 ELSE NULL END, \
               updated_at = $2 \
             RETURNING locked_until",
        )
        .bind(&token_hash)
        .bind(now)
        .bind(AUTH_FAILURE_WINDOW_SECONDS)
        .bind(i64::from(AUTH_FAILURE_LIMIT))
        .bind(AUTH_LOCK_DURATION_SECONDS)
        .fetch_one(&state.pool)
        .await?;
        audit_auth_event(
            &state.pool,
            None,
            "anonymous",
            "AUTH_FAILURE",
            &token_hash,
            "invalid_token",
        )
        .await?;
        if locked_until.is_some_and(|until| until > now) {
            audit_auth_event(
                &state.pool,
                None,
                "anonymous",
                "AUTH_LOCKOUT",
                &token_hash,
                "repeated_authentication_failures",
            )
            .await?;
            return Err(ApiError::new(
                StatusCode::LOCKED,
                "authentication temporarily locked",
            ));
        }
        return Err(ApiError::new(StatusCode::UNAUTHORIZED, "unauthorized"));
    };

    let tenant_id: String = row.try_get("tenant_id")?;
    let actor_id: String = row.try_get("actor")?;
    let token_id: String = row.try_get("id")?;
    let scope_value: String = row.try_get("scopes")?;
    let scopes = decode_scopes(&scope_value).ok_or_else(ApiError::internal)?;
    let request_count: i64 = sqlx::query_scalar(
        "INSERT INTO api_auth_state \
         (token_hash, failures, failure_window_start, locked_until, rate_window_start, request_count, updated_at) \
         VALUES ($1, 0, $2, NULL, $2, 1, $2) \
         ON CONFLICT (token_hash) DO UPDATE SET \
           failures = 0, failure_window_start = $2, locked_until = NULL, \
           request_count = CASE WHEN $2 - api_auth_state.rate_window_start >= $3 \
                                THEN 1 ELSE api_auth_state.request_count + 1 END, \
           rate_window_start = CASE WHEN $2 - api_auth_state.rate_window_start >= $3 \
                                    THEN $2 ELSE api_auth_state.rate_window_start END, \
           updated_at = $2 \
         RETURNING request_count",
    )
    .bind(&token_hash)
    .bind(now)
    .bind(RATE_LIMIT_WINDOW_SECONDS)
    .fetch_one(&state.pool)
    .await?;
    audit_auth_event(
        &state.pool,
        Some(&tenant_id),
        &actor_id,
        "AUTH_SUCCESS",
        &token_hash,
        "authenticated",
    )
    .await?;
    if request_count > RATE_LIMIT_REQUESTS {
        audit_auth_event(
            &state.pool,
            Some(&tenant_id),
            &actor_id,
            "AUTH_RATE_LIMITED",
            &token_hash,
            "request_limit_exceeded",
        )
        .await?;
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "rate limit exceeded",
        ));
    }
    if !scopes.contains(&ApiScope::Admin) && !scopes.contains(&required_scope) {
        audit_auth_event(
            &state.pool,
            Some(&tenant_id),
            &actor_id,
            "AUTH_SCOPE_DENIED",
            &token_hash,
            required_scope.as_str(),
        )
        .await?;
        return Err(ApiError::new(StatusCode::FORBIDDEN, "insufficient scope"));
    }
    Ok(TenantPrincipal {
        tenant_id,
        actor_id,
        token_id,
        scopes,
    })
}

async fn audit_auth_event(
    pool: &AnyPool,
    tenant_id: Option<&str>,
    actor: &str,
    action: &str,
    token_hash: &str,
    detail: &str,
) -> Result<(), ApiError> {
    sqlx::query(
        "INSERT INTO audit_log (id, tenant_id, actor, action, entity, entity_id, detail_json, at) \
         VALUES ($1, $2, $3, $4, 'API_TOKEN', $5, $6, CAST(CURRENT_TIMESTAMP AS TEXT))",
    )
    .bind(Uuid::new_v4().to_string())
    .bind(tenant_id)
    .bind(actor)
    .bind(action)
    .bind(token_hash)
    .bind(json!({ "detail": detail }).to_string())
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn connect_database(database_url: &str) -> Result<AnyPool> {
    sqlx::any::install_default_drivers();
    Ok(AnyPoolOptions::new()
        .max_connections(10)
        .connect(database_url)
        .await?)
}

/// Spec OpenAPI commitee, servie telle quelle par `GET /openapi.json`.
/// Elle doit couvrir exactement `API_ROUTES` : le test
/// `openapi_spec_covers_all_routes` casse la CI sinon.
const OPENAPI_SPEC: &str = include_str!("../../../specs/openapi.json");

/// Routes exposees par l'API, en syntaxe axum. Source unique partagee par le
/// routeur et le test de couverture du contrat OpenAPI.
pub const API_ROUTES: &[&str] = &[
    "/auth/rotate",
    "/documents",
    "/documents/:id",
    "/hitl",
    "/hitl/count",
    "/hitl/:task_id",
    "/hitl/:task_id/approve",
    "/hitl/:task_id/correct",
    "/hitl/:task_id/reject",
    "/openapi.json",
    "/tenants",
    "/tenants/:tenant_id/financial-accounts/:financial_account_id/statement-lines",
    "/tenants/:tenant_id/match-suggestions",
    "/tenants/:tenant_id/statement-lines/:line_id/match",
    "/tenants/:tenant_id/statement-lines/:line_id/ignore",
    "/tenants/:tenant_id/statement-lines/:line_id/split",
];

async fn openapi_spec() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "application/json")], OPENAPI_SPEC)
}

/// Verifie que le tenant du chemin correspond au tenant du jeton (403 sinon).
fn require_tenant_path(principal: &TenantPrincipal, tenant_id: &str) -> Result<(), ApiError> {
    if principal.tenant_id != tenant_id {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "tenant path mismatch"));
    }
    Ok(())
}

#[derive(Deserialize)]
struct StatementLinesQuery {
    match_status: Option<String>,
    from: Option<String>,
    to: Option<String>,
}

fn statement_line_json(row: &sqlx::any::AnyRow) -> Result<Value, sqlx::Error> {
    Ok(json!({
        "id": row.try_get::<String, _>("id")?,
        "financial_account_id": row.try_get::<String, _>("financial_account_id")?,
        "document_id": row.try_get::<String, _>("document_id")?,
        "line_no": row.try_get::<i32, _>("line_no")?,
        "value_date": row.try_get::<String, _>("value_date")?,
        "label": row.try_get::<String, _>("label")?,
        "amount_xof": row.try_get::<i64, _>("amount_xof")?.to_string(),
        "balance_after_xof": row
            .try_get::<Option<i64>, _>("balance_after_xof")?
            .map(|value| value.to_string()),
        "counterparty": row.try_get::<Option<String>, _>("counterparty")?,
        "bank_ref": row.try_get::<Option<String>, _>("bank_ref")?,
        "is_fee": row.try_get::<i32, _>("is_fee")? != 0,
        "match_status": row.try_get::<String, _>("match_status")?,
        "matched_entry_id": row.try_get::<Option<String>, _>("matched_entry_id")?,
    }))
}

async fn list_statement_lines(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, financial_account_id)): Path<(String, String)>,
    Query(query): Query<StatementLinesQuery>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let account_exists: Option<String> =
        sqlx::query_scalar("SELECT id FROM financial_accounts WHERE tenant_id = $1 AND id = $2")
            .bind(&tenant_id)
            .bind(&financial_account_id)
            .fetch_optional(&state.pool)
            .await?;
    if account_exists.is_none() {
        return Err(not_found());
    }
    if let Some(status) = &query.match_status {
        if !matches!(
            status.as_str(),
            "UNMATCHED" | "SUGGESTED" | "MATCHED" | "IGNORED"
        ) {
            return Err(bad_request("invalid match_status"));
        }
    }
    let rows = sqlx::query(
        "SELECT id, financial_account_id, document_id, line_no, value_date, label,          amount_xof, balance_after_xof, counterparty, bank_ref, is_fee, match_status,          matched_entry_id FROM statement_lines          WHERE tenant_id = $1 AND financial_account_id = $2          AND ($3 IS NULL OR match_status = $3)          AND ($4 IS NULL OR value_date >= $4)          AND ($5 IS NULL OR value_date <= $5)          ORDER BY value_date, line_no, id",
    )
    .bind(&tenant_id)
    .bind(&financial_account_id)
    .bind(query.match_status.as_deref())
    .bind(query.from.as_deref())
    .bind(query.to.as_deref())
    .fetch_all(&state.pool)
    .await?;
    let lines = rows
        .iter()
        .map(statement_line_json)
        .collect::<Result<Vec<_>, sqlx::Error>>()?;
    Ok(Json(json!({ "lines": lines })))
}

#[derive(Deserialize)]
struct MatchSuggestionsQuery {
    statement_line_id: String,
}

async fn list_match_suggestions(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(tenant_id): Path<String>,
    Query(query): Query<MatchSuggestionsQuery>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let line_exists: Option<String> =
        sqlx::query_scalar("SELECT id FROM statement_lines WHERE tenant_id = $1 AND id = $2")
            .bind(&tenant_id)
            .bind(&query.statement_line_id)
            .fetch_optional(&state.pool)
            .await?;
    if line_exists.is_none() {
        return Err(not_found());
    }
    // Seules les ecritures POSTED sont candidates, meme si une suggestion plus
    // ancienne pointe vers une ecriture depuis rejetee.
    let rows = sqlx::query(
        "SELECT s.id, s.statement_line_id, s.candidate_entry_id, s.score, s.rule_applied,          s.created_at FROM match_suggestions s          JOIN journal_entries e ON e.id = s.candidate_entry_id AND e.tenant_id = s.tenant_id          WHERE s.tenant_id = $1 AND s.statement_line_id = $2 AND e.status = 'POSTED'          ORDER BY s.score DESC, s.created_at, s.id",
    )
    .bind(&tenant_id)
    .bind(&query.statement_line_id)
    .fetch_all(&state.pool)
    .await?;
    let suggestions = rows
        .iter()
        .map(|row| {
            Ok(json!({
                "id": row.try_get::<String, _>("id")?,
                "statement_line_id": row.try_get::<String, _>("statement_line_id")?,
                "candidate_entry_id": row.try_get::<String, _>("candidate_entry_id")?,
                "score": row.try_get::<i32, _>("score")?,
                "rule_applied": row.try_get::<String, _>("rule_applied")?,
                "created_at": row.try_get::<String, _>("created_at")?,
            }))
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;
    Ok(Json(json!({ "suggestions": suggestions })))
}

#[derive(Deserialize)]
struct MatchRequest {
    suggestion_id: String,
}

async fn match_statement_line(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, line_id)): Path<(String, String)>,
    Json(request): Json<MatchRequest>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let mut tx = state.pool.begin().await?;
    let suggestion = sqlx::query(
        "SELECT candidate_entry_id FROM match_suggestions          WHERE tenant_id = $1 AND id = $2 AND statement_line_id = $3",
    )
    .bind(&tenant_id)
    .bind(&request.suggestion_id)
    .bind(&line_id)
    .fetch_optional(&mut *tx)
    .await?;
    let candidate_entry_id: String = match suggestion {
        Some(row) => row.try_get("candidate_entry_id")?,
        None => return Err(not_found()),
    };
    let entry_status: Option<String> =
        sqlx::query_scalar("SELECT status FROM journal_entries WHERE tenant_id = $1 AND id = $2")
            .bind(&tenant_id)
            .bind(&candidate_entry_id)
            .fetch_optional(&mut *tx)
            .await?;
    if entry_status.as_deref() != Some("POSTED") {
        return Err(conflict("candidate entry is not posted"));
    }
    let updated = sqlx::query(
        "UPDATE statement_lines SET match_status = 'MATCHED', matched_entry_id = $1          WHERE tenant_id = $2 AND id = $3 AND match_status IN ('UNMATCHED', 'SUGGESTED')",
    )
    .bind(&candidate_entry_id)
    .bind(&tenant_id)
    .bind(&line_id)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(conflict("statement line is not matchable"));
    }
    write_audit(
        &mut tx,
        &principal,
        "MATCH",
        "STATEMENT_LINE",
        &line_id,
        json!({
            "suggestion_id": request.suggestion_id,
            "matched_entry_id": candidate_entry_id,
        }),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(json!({
        "id": line_id,
        "match_status": "MATCHED",
        "matched_entry_id": candidate_entry_id,
    })))
}

async fn ignore_statement_line(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, line_id)): Path<(String, String)>,
    Json(request): Json<ResolutionRequest>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let mut tx = state.pool.begin().await?;
    let status: Option<String> = sqlx::query_scalar(
        "SELECT match_status FROM statement_lines WHERE tenant_id = $1 AND id = $2",
    )
    .bind(&tenant_id)
    .bind(&line_id)
    .fetch_optional(&mut *tx)
    .await?;
    let status = match status {
        Some(status) => status,
        None => return Err(not_found()),
    };
    if !matches!(status.as_str(), "UNMATCHED" | "SUGGESTED") {
        return Err(conflict("statement line is not ignorable"));
    }
    sqlx::query(
        "UPDATE statement_lines SET match_status = 'IGNORED', matched_entry_id = NULL          WHERE tenant_id = $1 AND id = $2",
    )
    .bind(&tenant_id)
    .bind(&line_id)
    .execute(&mut *tx)
    .await?;
    write_audit(
        &mut tx,
        &principal,
        "IGNORE",
        "STATEMENT_LINE",
        &line_id,
        json!({ "note": request.note }),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(json!({ "id": line_id, "match_status": "IGNORED" })))
}

#[derive(Deserialize)]
struct SplitRequest {
    #[serde(deserialize_with = "de_xof")]
    fee_amount: i64,
}

async fn split_statement_line(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, line_id)): Path<(String, String)>,
    Json(request): Json<SplitRequest>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
    require_tenant_path(&principal, &tenant_id)?;
    if request.fee_amount <= 0 {
        return Err(bad_request("fee amount must be positive"));
    }
    let mut tx = state.pool.begin().await?;
    let row = sqlx::query(
        "SELECT l.financial_account_id, l.document_id, l.value_date, l.label, l.amount_xof,          l.counterparty, l.match_status, fa.kind FROM statement_lines l          JOIN financial_accounts fa ON fa.id = l.financial_account_id AND fa.tenant_id = l.tenant_id          WHERE l.tenant_id = $1 AND l.id = $2",
    )
    .bind(&tenant_id)
    .bind(&line_id)
    .fetch_optional(&mut *tx)
    .await?;
    let row = match row {
        Some(row) => row,
        None => return Err(not_found()),
    };
    let kind: String = row.try_get("kind")?;
    if kind != "MOBILE_MONEY" {
        return Err(bad_request("split only applies to mobile money lines"));
    }
    let match_status: String = row.try_get("match_status")?;
    if match_status == "MATCHED" {
        return Err(conflict("statement line already matched"));
    }
    let amount: i64 = row.try_get("amount_xof")?;
    if request.fee_amount >= amount.abs() {
        return Err(bad_request("fee amount must be below the line amount"));
    }
    // Montants signes: les frais gardent le sens de la ligne d'origine et ne
    // sont jamais fusionnes au principal (CLAUDE.md, comptes 55x et 6317).
    let sign: i64 = if amount < 0 { -1 } else { 1 };
    let fee_signed = sign * request.fee_amount;
    let principal_amount = amount - fee_signed;
    let document_id: String = row.try_get("document_id")?;
    let next_line_no: i32 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(line_no), 0) + 1 FROM statement_lines          WHERE tenant_id = $1 AND document_id = $2",
    )
    .bind(&tenant_id)
    .bind(&document_id)
    .fetch_one(&mut *tx)
    .await?;
    let fee_line_id = Uuid::new_v4().to_string();
    let fee_label = format!("{} (frais)", row.try_get::<String, _>("label")?);
    sqlx::query(
        "INSERT INTO statement_lines          (id, tenant_id, financial_account_id, document_id, line_no, value_date, label,           amount_xof, counterparty, is_fee, match_status, created_at)          VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 1, 'UNMATCHED',          CAST(CURRENT_TIMESTAMP AS TEXT))",
    )
    .bind(&fee_line_id)
    .bind(&tenant_id)
    .bind(row.try_get::<String, _>("financial_account_id")?)
    .bind(&document_id)
    .bind(next_line_no)
    .bind(row.try_get::<String, _>("value_date")?)
    .bind(&fee_label)
    .bind(fee_signed)
    .bind(row.try_get::<Option<String>, _>("counterparty")?)
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE statement_lines SET amount_xof = $1 WHERE tenant_id = $2 AND id = $3")
        .bind(principal_amount)
        .bind(&tenant_id)
        .bind(&line_id)
        .execute(&mut *tx)
        .await?;
    write_audit(
        &mut tx,
        &principal,
        "SPLIT",
        "STATEMENT_LINE",
        &line_id,
        json!({
            "fee_line_id": fee_line_id,
            "fee_amount": request.fee_amount.to_string(),
        }),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(json!({
        "line": { "id": line_id, "amount_xof": principal_amount.to_string() },
        "fee_line": {
            "id": fee_line_id,
            "amount_xof": fee_signed.to_string(),
            "is_fee": true,
        },
    })))
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/auth/rotate", post(rotate_token))
        .route("/documents", post(ingestion::upload_document))
        .route("/documents/:id", get(ingestion::get_document))
        .route("/hitl", get(list_tasks))
        .route("/hitl/count", get(count_tasks))
        .route("/hitl/:task_id", get(task_detail))
        .route("/hitl/:task_id/approve", post(approve_task))
        .route("/hitl/:task_id/correct", post(correct_task))
        .route("/hitl/:task_id/reject", post(reject_task))
        .route("/openapi.json", get(openapi_spec))
        .route("/tenants", post(create_tenant))
        .route(
            "/tenants/:tenant_id/financial-accounts/:financial_account_id/statement-lines",
            get(list_statement_lines),
        )
        .route(
            "/tenants/:tenant_id/match-suggestions",
            get(list_match_suggestions),
        )
        .route(
            "/tenants/:tenant_id/statement-lines/:line_id/match",
            post(match_statement_line),
        )
        .route(
            "/tenants/:tenant_id/statement-lines/:line_id/ignore",
            post(ignore_statement_line),
        )
        .route(
            "/tenants/:tenant_id/statement-lines/:line_id/split",
            post(split_statement_line),
        )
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
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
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
                "confidence_bp": row.try_get::<Option<i32>, _>("confidence_bp")?,
            }))
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;
    Ok(Json(json!({ "tasks": tasks })))
}

async fn count_tasks(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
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
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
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
                "line_no": line.try_get::<i32, _>("line_no")?,
                "account_code": line.try_get::<String, _>("account_code")?,
                "debit": line.try_get::<i64, _>("debit")?.to_string(),
                "credit": line.try_get::<i64, _>("credit")?.to_string(),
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
                "confidence_bp": run.try_get::<Option<i32>, _>("confidence_bp")?,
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
            "confidence_bp": row.try_get::<Option<i32>, _>("confidence_bp")?,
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
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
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
        &principal,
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
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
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
        &principal,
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
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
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
            &principal,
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
        &principal,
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

/// Montants XOF (i64) serialises en string dans les DTO (`"54000"`), decision
/// FRONTEND.md 0.2 #4. La deserialisation accepte aussi les entiers JSON pour
/// rester compatible avec les clients existants.
fn ser_xof<S: serde::Serializer>(value: &i64, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&value.to_string())
}

fn de_xof<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<i64, D::Error> {
    match Value::deserialize(deserializer)? {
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

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct CorrectionLine {
    pub account_code: String,
    #[serde(serialize_with = "ser_xof", deserialize_with = "de_xof")]
    pub debit: i64,
    #[serde(serialize_with = "ser_xof", deserialize_with = "de_xof")]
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
        let postable: Option<i32> =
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
        .bind(i32::try_from(index + 1).map_err(|_| bad_request("too many journal lines"))?)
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
    let confidence_bp: Option<i32> = original.try_get("confidence_bp")?;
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
    write_audit_for_tenant(
        tx,
        &principal.tenant_id,
        &principal.actor_id,
        action,
        entity,
        entity_id,
        detail,
    )
    .await
}

async fn write_audit_for_tenant(
    tx: &mut Transaction<'_, Any>,
    tenant_id: &str,
    actor: &str,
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
    .bind(tenant_id)
    .bind(actor)
    .bind(action)
    .bind(entity)
    .bind(entity_id)
    .bind(detail)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn rotate_token(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Admin).await?;
    let token = format!("ohada_{}", Uuid::new_v4().simple());
    let token_hash = hash_token(&state.token_hash_key, &token).map_err(|_| ApiError::internal())?;
    let token_id = Uuid::new_v4().to_string();
    let scopes = encode_scopes(&principal.scopes);
    let mut tx = state.pool.begin().await?;
    sqlx::query("UPDATE tenants SET id = id WHERE id = $1")
        .bind(&principal.tenant_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "UPDATE api_tokens SET revoked_at = CAST(CURRENT_TIMESTAMP AS TEXT) \
         WHERE tenant_id = $1 AND revoked_at IS NULL",
    )
    .bind(&principal.tenant_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO api_tokens (id, tenant_id, actor, token_hash, scopes, created_at) \
         VALUES ($1, $2, $3, $4, $5, CAST(CURRENT_TIMESTAMP AS TEXT))",
    )
    .bind(&token_id)
    .bind(&principal.tenant_id)
    .bind(&principal.actor_id)
    .bind(&token_hash)
    .bind(scopes)
    .execute(&mut *tx)
    .await?;
    write_audit(
        &mut tx,
        &principal,
        "TOKEN_ROTATE",
        "API_TOKEN",
        &principal.token_id,
        json!({ "new_token_id": token_id, "scopes": principal.scopes.iter().map(|scope| scope.as_str()).collect::<Vec<_>>() }),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(json!({
        "token": token,
        "scopes": principal.scopes.iter().map(|scope| scope.as_str()).collect::<Vec<_>>(),
    })))
}

fn not_found() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "task not found")
}

/// Montant XOF optionnel dans un DTO : accepte string, entier ou absence
/// (voir `de_xof` pour la convention string).
fn de_xof_opt<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<i64>, D::Error> {
    let value = Option::<Value>::deserialize(deserializer)?;
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => text
            .parse::<i64>()
            .map(Some)
            .map_err(|_| serde::de::Error::custom("invalid XOF amount string")),
        Some(Value::Number(number)) => number
            .as_i64()
            .map(Some)
            .ok_or_else(|| serde::de::Error::custom("XOF amount must be an integer")),
        Some(_) => Err(serde::de::Error::custom(
            "XOF amount must be a string or an integer",
        )),
    }
}

#[derive(Deserialize)]
struct CreateFinancialAccountRequest {
    id: Option<String>,
    kind: String,
    label: String,
    mm_operator: Option<String>,
    external_ref: Option<String>,
    ledger_account_code: String,
    journal_code: String,
}

#[derive(Deserialize)]
struct CreateTenantRequest {
    id: String,
    name: String,
    country_code: String,
    #[serde(default, deserialize_with = "de_xof_opt")]
    hitl_amount_threshold_xof: Option<i64>,
    #[serde(default)]
    financial_accounts: Vec<CreateFinancialAccountRequest>,
}

fn validate_financial_account(account: &CreateFinancialAccountRequest) -> Result<(), ApiError> {
    if account.label.trim().is_empty()
        || account.ledger_account_code.trim().is_empty()
        || account.journal_code.trim().is_empty()
        || account.id.as_ref().is_some_and(|id| id.trim().is_empty())
    {
        return Err(bad_request("financial account fields must not be empty"));
    }
    let ledger_code = account.ledger_account_code.as_str();
    match account.kind.as_str() {
        "BANK" => {
            if !ledger_code.starts_with("52") {
                return Err(bad_request(
                    "bank financial account requires a 52x ledger account",
                ));
            }
            if account.mm_operator.is_some() {
                return Err(bad_request(
                    "bank financial account must not carry a mobile money operator",
                ));
            }
        }
        "MOBILE_MONEY" => {
            if !ledger_code.starts_with("55") {
                return Err(bad_request(
                    "mobile money financial account requires a 55x ledger account",
                ));
            }
            match account.mm_operator.as_deref() {
                Some(operator) if MM_OPERATORS.contains(&operator) => {}
                _ => {
                    return Err(bad_request(
                        "mobile money financial account requires a known operator",
                    ));
                }
            }
        }
        _ => {
            return Err(bad_request(
                "financial account kind must be BANK or MOBILE_MONEY",
            ))
        }
    }
    Ok(())
}

/// `POST /tenants` (scope admin) : cree un tenant avec son `country_code`,
/// insere les journaux par defaut via `seed_default_journals`, cree les
/// comptes financiers fournis a la creation, applique le seuil HITL du
/// tenant, emet le premier jeton API (mecanisme hache, issue #35) et trace
/// la creation dans `audit_log`. Tout est realise dans une seule
/// transaction ; un doublon d'identifiant est refuse en 409.
async fn create_tenant(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<CreateTenantRequest>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Admin).await?;
    let tenant_id = request.id.trim().to_owned();
    let name = request.name.trim().to_owned();
    if tenant_id.is_empty() || name.is_empty() {
        return Err(bad_request("tenant id and name must not be empty"));
    }
    if !matches!(request.country_code.as_str(), "CI" | "TG") {
        return Err(bad_request("country_code must be CI or TG"));
    }
    let threshold = request
        .hitl_amount_threshold_xof
        .unwrap_or(DEFAULT_HITL_AMOUNT_THRESHOLD_XOF);
    if threshold < 0 {
        return Err(bad_request("hitl_amount_threshold_xof must be >= 0"));
    }
    for account in &request.financial_accounts {
        validate_financial_account(account)?;
    }

    let mut tx = state.pool.begin().await?;
    let existing: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM tenants WHERE id = $1")
        .bind(&tenant_id)
        .fetch_one(&mut *tx)
        .await?;
    if existing != 0 {
        return Err(conflict("tenant already exists"));
    }
    sqlx::query(
        "INSERT INTO tenants (id, name, country_code, hitl_amount_threshold_xof, created_at) \
         VALUES ($1, $2, $3, $4, CAST(CURRENT_TIMESTAMP AS TEXT))",
    )
    .bind(&tenant_id)
    .bind(&name)
    .bind(&request.country_code)
    .bind(threshold)
    .execute(&mut *tx)
    .await?;

    let journals = seed_default_journals(&tenant_id).map_err(|_| ApiError::internal())?;
    let mut journal_codes = Vec::with_capacity(journals.len());
    for journal in &journals {
        sqlx::query(
            "INSERT INTO journal_codes (tenant_id, code, label, kind, is_active) \
             VALUES ($1, $2, $3, $4, 1)",
        )
        .bind(&tenant_id)
        .bind(&journal.code)
        .bind(&journal.label)
        .bind(journal.kind.as_db_str())
        .execute(&mut *tx)
        .await?;
        journal_codes.push(journal.code.clone());
    }

    let mut created_accounts = Vec::with_capacity(request.financial_accounts.len());
    for account in &request.financial_accounts {
        if !journal_codes.contains(&account.journal_code) {
            return Err(bad_request(
                "financial account journal_code must be one of the seeded journals",
            ));
        }
        let postable: Option<i32> =
            sqlx::query_scalar("SELECT is_postable FROM accounts WHERE code = $1")
                .bind(&account.ledger_account_code)
                .fetch_optional(&mut *tx)
                .await?;
        if postable != Some(1) {
            return Err(bad_request("unknown or non-postable ledger account"));
        }
        let account_id = account
            .id
            .clone()
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        sqlx::query(
            "INSERT INTO financial_accounts \
             (id, tenant_id, kind, label, mm_operator, external_ref, \
              ledger_account_code, journal_code, created_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, CAST(CURRENT_TIMESTAMP AS TEXT))",
        )
        .bind(&account_id)
        .bind(&tenant_id)
        .bind(&account.kind)
        .bind(&account.label)
        .bind(&account.mm_operator)
        .bind(&account.external_ref)
        .bind(&account.ledger_account_code)
        .bind(&account.journal_code)
        .execute(&mut *tx)
        .await?;
        created_accounts.push(json!({
            "id": account_id,
            "kind": account.kind,
            "ledger_account_code": account.ledger_account_code,
            "journal_code": account.journal_code,
        }));
    }

    let token = format!("ohada_{}", Uuid::new_v4().simple());
    let token_hash = hash_token(&state.token_hash_key, &token).map_err(|_| ApiError::internal())?;
    let token_id = Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO api_tokens (id, tenant_id, actor, token_hash, scopes, created_at) \
         VALUES ($1, $2, 'admin', $3, 'admin', CAST(CURRENT_TIMESTAMP AS TEXT))",
    )
    .bind(&token_id)
    .bind(&tenant_id)
    .bind(&token_hash)
    .execute(&mut *tx)
    .await?;
    write_audit_for_tenant(
        &mut tx,
        &tenant_id,
        &principal.actor_id,
        "TENANT_CREATE",
        "TENANT",
        &tenant_id,
        json!({
            "country_code": request.country_code,
            "journals": journal_codes.len(),
            "financial_accounts": created_accounts.len(),
            "token_id": token_id,
        }),
    )
    .await?;
    tx.commit().await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "id": tenant_id,
            "name": name,
            "country_code": request.country_code,
            "hitl_amount_threshold_xof": threshold.to_string(),
            "journals": journal_codes,
            "financial_accounts": created_accounts,
            "token": token,
            "token_scopes": ["admin"],
        })),
    ))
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

    struct TestTokens {
        a: String,
        b: String,
        read_a: String,
        hash_key: Vec<u8>,
    }

    async fn test_app() -> Result<(Router, AnyPool, TestTokens)> {
        test_app_with_ingestion(None).await
    }

    async fn test_app_with_ingestion(
        ingestion: Option<ingestion::Ingestion>,
    ) -> Result<(Router, AnyPool, TestTokens)> {
        sqlx::any::install_default_drivers();
        let pool = AnyPoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await?;
        sqlx::raw_sql(
            "CREATE TABLE tenants (
                 id TEXT PRIMARY KEY, name TEXT NOT NULL,
                 country_code TEXT NOT NULL CHECK (country_code IN ('CI', 'TG')),
                 currency TEXT NOT NULL DEFAULT 'XOF' CHECK (currency = 'XOF'),
                 hitl_amount_threshold_xof BIGINT NOT NULL DEFAULT 1000000
                     CHECK (hitl_amount_threshold_xof >= 0),
                 hitl_confidence_threshold_bp INTEGER NOT NULL DEFAULT 8500
                     CHECK (hitl_confidence_threshold_bp BETWEEN 0 AND 10000),
                 created_at TEXT NOT NULL
             );
             INSERT INTO tenants (id, name, country_code, created_at)
             VALUES ('tenant-a', 'Cabinet A', 'CI', 'now'),
                    ('tenant-b', 'Cabinet B', 'TG', 'now');
             CREATE TABLE api_tokens (
                 id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL, actor TEXT NOT NULL,
                 token_hash TEXT NOT NULL UNIQUE, scopes TEXT NOT NULL,
                 created_at TEXT NOT NULL, revoked_at TEXT
             );
             CREATE TABLE api_auth_state (
                 token_hash TEXT PRIMARY KEY, failures INTEGER NOT NULL,
                 failure_window_start INTEGER NOT NULL, locked_until INTEGER,
                 rate_window_start INTEGER NOT NULL, request_count INTEGER NOT NULL,
                 updated_at INTEGER NOT NULL
             );
             CREATE TABLE journal_entries (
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
                 id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL, document_id TEXT,
                 model TEXT, schema_version TEXT, payload_json TEXT NOT NULL,
                 confidence_bp INTEGER, created_at TEXT
             );
             CREATE TABLE source_documents (
                 id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL,
                 channel TEXT NOT NULL DEFAULT 'UPLOAD',
                 storage_uri TEXT NOT NULL DEFAULT '',
                 sha256 TEXT NOT NULL DEFAULT '', mime_type TEXT NOT NULL DEFAULT 'application/pdf',
                 received_at TEXT NOT NULL DEFAULT 'now', doc_type TEXT,
                 triage_status TEXT NOT NULL DEFAULT 'RECEIVED',
                 complexity TEXT, mm_operator TEXT, error_message TEXT
             );
             CREATE TABLE audit_log (
                 id TEXT PRIMARY KEY, tenant_id TEXT, actor TEXT NOT NULL, action TEXT NOT NULL,
                 entity TEXT NOT NULL, entity_id TEXT NOT NULL, detail_json TEXT, at TEXT NOT NULL
             );
             CREATE TABLE accounts (code TEXT PRIMARY KEY, is_postable INTEGER NOT NULL);
             CREATE TABLE journal_codes (
                 tenant_id TEXT NOT NULL, code TEXT NOT NULL, label TEXT NOT NULL,
                 kind TEXT NOT NULL, is_active INTEGER NOT NULL DEFAULT 1
             );
             CREATE TABLE financial_accounts (
                 id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL, kind TEXT NOT NULL,
                 label TEXT NOT NULL, mm_operator TEXT, external_ref TEXT,
                 ledger_account_code TEXT NOT NULL, journal_code TEXT NOT NULL,
                 is_active INTEGER NOT NULL DEFAULT 1, created_at TEXT NOT NULL
             );
             CREATE TABLE statement_lines (
                 id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL,
                 financial_account_id TEXT NOT NULL, document_id TEXT NOT NULL,
                 line_no INTEGER NOT NULL, value_date TEXT NOT NULL, label TEXT NOT NULL,
                 amount_xof INTEGER NOT NULL, balance_after_xof INTEGER,
                 counterparty TEXT, bank_ref TEXT, is_fee INTEGER NOT NULL DEFAULT 0,
                 match_status TEXT NOT NULL DEFAULT 'UNMATCHED',
                 matched_entry_id TEXT, created_at TEXT NOT NULL
             );
             CREATE TABLE match_suggestions (
                 id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL,
                 statement_line_id TEXT NOT NULL, candidate_entry_id TEXT NOT NULL,
                 score INTEGER NOT NULL, rule_applied TEXT NOT NULL, created_at TEXT NOT NULL
             );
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
        sqlx::query(
            "INSERT INTO accounts (code, is_postable) VALUES ('6317', 1), ('55', 1),
             ('4452', 1), ('401', 1), ('601', 1), ('521', 1), ('551', 1)",
        )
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
            sqlx::raw_sql(&format!(
                "INSERT INTO journal_codes (tenant_id, code, label, kind) \
                 VALUES ('{t}', 'BQ', 'Journal de banque', 'BANK'), \
                        ('{t}', 'MM', 'Journal Mobile Money', 'MOBILE_MONEY');
                 INSERT INTO source_documents (id, tenant_id) VALUES ('doc-{t}', '{t}');
                 INSERT INTO financial_accounts
                 (id, tenant_id, kind, label, ledger_account_code, journal_code, created_at)
                 VALUES ('fa-bank-{t}', '{t}', 'BANK', 'banque test', '521', 'BQ', 'now'),
                        ('fa-mm-{t}', '{t}', 'MOBILE_MONEY', 'wave test', '55', 'MM', 'now');
                 UPDATE financial_accounts SET mm_operator = 'WAVE' WHERE id = 'fa-mm-{t}';
                 INSERT INTO journal_entries
                 (id, tenant_id, journal_code, entry_date, description, status, created_at)
                 VALUES ('posted-1-{t}', '{t}', 'OD', '2026-01-01', 'posted entry', 'POSTED', 'now'),
                        ('posted-2-{t}', '{t}', 'OD', '2026-01-02', 'posted entry 2', 'POSTED', 'now');
                 INSERT INTO statement_lines
                 (id, tenant_id, financial_account_id, document_id, line_no, value_date,
                  label, amount_xof, bank_ref, created_at)
                 VALUES ('sl-1-{t}', '{t}', 'fa-bank-{t}', 'doc-{t}', 1, '2026-01-02',
                         'virement client', 54000, 'REF-1', 'now'),
                        ('sl-2-{t}', '{t}', 'fa-mm-{t}', 'doc-{t}', 2, '2026-01-03',
                         'paiement wave', -10000, NULL, 'now');
                 INSERT INTO match_suggestions
                 (id, tenant_id, statement_line_id, candidate_entry_id, score, rule_applied, created_at)
                 VALUES ('sug-1-{t}', '{t}', 'sl-1-{t}', 'posted-1-{t}', 10000, 'SAME_REFERENCE', 'now'),
                        ('sug-2-{t}', '{t}', 'sl-1-{t}', 'posted-2-{t}', 9000, 'AMOUNT_DATE', 'now'),
                        ('sug-3-{t}', '{t}', 'sl-1-{t}', 'entry-{t}', 8000, 'MOBILE_MONEY_SPLIT', 'now');",
                t = tenant_id
            ))
            .execute(&pool)
            .await?;
        }
        let tokens = TestTokens {
            a: Uuid::new_v4().simple().to_string(),
            b: Uuid::new_v4().simple().to_string(),
            read_a: Uuid::new_v4().simple().to_string(),
            hash_key: Uuid::new_v4().to_string().into_bytes(),
        };
        let mut state = AppState::new(pool.clone(), tokens.hash_key.clone())?;
        if let Some(ingestion) = ingestion {
            state = state.with_ingestion(ingestion);
        }
        state
            .bootstrap_tokens(vec![
                TenantCredential {
                    tenant_id: "tenant-a".to_owned(),
                    actor_id: "reviewer-a".to_owned(),
                    token: tokens.a.clone(),
                    scopes: vec![ApiScope::Admin],
                },
                TenantCredential {
                    tenant_id: "tenant-b".to_owned(),
                    actor_id: "reviewer-b".to_owned(),
                    token: tokens.b.clone(),
                    scopes: vec![ApiScope::Admin],
                },
                TenantCredential {
                    tenant_id: "tenant-a".to_owned(),
                    actor_id: "reader-a".to_owned(),
                    token: tokens.read_a.clone(),
                    scopes: vec![ApiScope::Read],
                },
            ])
            .await?;
        Ok((router(state), pool, tokens))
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
        let (app, pool, tokens) = test_app().await?;
        let list = request(app.clone(), &tokens.a, "GET", "/hitl", "").await;
        assert_eq!(list.status(), StatusCode::OK);
        let body = to_bytes(list.into_body(), usize::MAX).await?;
        let value: Value = serde_json::from_slice(&body)?;
        assert_eq!(value["tasks"].as_array().map(Vec::len), Some(1));
        assert_eq!(value["tasks"][0]["id"], "task-tenant-a");

        let cross_tenant = request(app.clone(), &tokens.a, "GET", "/hitl/task-tenant-b", "").await;
        assert_eq!(cross_tenant.status(), StatusCode::NOT_FOUND);
        let tenant_b_list = request(app.clone(), &tokens.b, "GET", "/hitl", "").await;
        let tenant_b_value: Value =
            serde_json::from_slice(&to_bytes(tenant_b_list.into_body(), usize::MAX).await?)?;
        assert_eq!(tenant_b_value["tasks"][0]["id"], "task-tenant-b");

        let approved = request(
            app.clone(),
            &tokens.a,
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
    async fn tenant_creation_seeds_journals_accounts_threshold_token_and_audits() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        let response = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants",
            r#"{
                "id": "tenant-c", "name": "Cabinet C", "country_code": "CI",
                "financial_accounts": [
                    {"id": "fa-bank-c", "kind": "BANK", "label": "SGBCI courant",
                     "ledger_account_code": "521", "journal_code": "BQ"},
                    {"id": "fa-mm-c", "kind": "MOBILE_MONEY", "label": "Wave entreprise",
                     "mm_operator": "WAVE", "ledger_account_code": "551", "journal_code": "MM"}
                ]
            }"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::CREATED);
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        assert_eq!(value["id"], "tenant-c");
        assert_eq!(value["country_code"], "CI");
        assert_eq!(value["hitl_amount_threshold_xof"], "1000000");
        assert_eq!(
            value["journals"].as_array().map(Vec::len),
            Some(7),
            "all default journals are seeded"
        );
        for code in ["HA", "VE", "BQ", "CA", "OD", "AN", "MM"] {
            assert!(value["journals"]
                .as_array()
                .is_some_and(|journals| journals.iter().any(|journal| journal == code)));
        }
        assert_eq!(
            value["financial_accounts"].as_array().map(Vec::len),
            Some(2)
        );
        let token = value["token"].as_str().expect("first token returned once");
        assert!(token.starts_with("ohada_"));
        assert_eq!(value["token_scopes"], json!(["admin"]));

        let tenant: (String, i64) = sqlx::query_as(
            "SELECT country_code, hitl_amount_threshold_xof FROM tenants WHERE id = 'tenant-c'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(tenant, ("CI".to_owned(), 1_000_000));
        let journal_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM journal_codes WHERE tenant_id = 'tenant-c'")
                .fetch_one(&pool)
                .await?;
        assert_eq!(journal_count, 7);
        let journal_kinds: Vec<String> = sqlx::query_scalar(
            "SELECT kind FROM journal_codes WHERE tenant_id = 'tenant-c' ORDER BY code",
        )
        .fetch_all(&pool)
        .await?;
        assert_eq!(
            journal_kinds,
            [
                "OPENING",
                "BANK",
                "CASH",
                "PURCHASES",
                "MOBILE_MONEY",
                "MISC",
                "SALES"
            ]
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>()
        );
        let account_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM financial_accounts WHERE tenant_id = 'tenant-c'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(account_count, 2);
        let other_tenant_journals: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM journal_codes WHERE tenant_id = 'tenant-a'")
                .fetch_one(&pool)
                .await?;
        assert_eq!(other_tenant_journals, 2, "other tenants are untouched");
        let stored_hash: String =
            sqlx::query_scalar("SELECT token_hash FROM api_tokens WHERE tenant_id = 'tenant-c'")
                .fetch_one(&pool)
                .await?;
        assert_ne!(stored_hash, token, "only the token hash is stored");
        let audit: (String, String) = sqlx::query_as(
            "SELECT action, entity FROM audit_log \
             WHERE tenant_id = 'tenant-c' AND action = 'TENANT_CREATE'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(audit, ("TENANT_CREATE".to_owned(), "TENANT".to_owned()));

        // Le premier jeton authentifie le nouveau tenant.
        let list = request(app.clone(), token, "GET", "/hitl", "").await;
        assert_eq!(list.status(), StatusCode::OK);

        // Doublon refuse proprement, sans effet de bord.
        let duplicate = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants",
            r#"{"id": "tenant-c", "name": "Cabinet C", "country_code": "CI"}"#,
        )
        .await;
        assert_eq!(duplicate.status(), StatusCode::CONFLICT);
        let tenant_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM tenants WHERE id = 'tenant-c'")
                .fetch_one(&pool)
                .await?;
        assert_eq!(tenant_count, 1);

        // Pays invalide et seuil explicite a zero (desactive).
        let invalid_country = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants",
            r#"{"id": "tenant-d", "name": "Cabinet D", "country_code": "FR"}"#,
        )
        .await;
        assert_eq!(invalid_country.status(), StatusCode::BAD_REQUEST);
        let disabled = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants",
            r#"{"id": "tenant-d", "name": "Cabinet D", "country_code": "TG",
                "hitl_amount_threshold_xof": "0"}"#,
        )
        .await;
        assert_eq!(disabled.status(), StatusCode::CREATED);
        let disabled_value: Value =
            serde_json::from_slice(&to_bytes(disabled.into_body(), usize::MAX).await?)?;
        assert_eq!(disabled_value["hitl_amount_threshold_xof"], "0");
        Ok(())
    }

    #[tokio::test]
    async fn correction_posts_and_records_audit() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        let response = request(
            app,
            &tokens.a,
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
        let action: String = sqlx::query_scalar(
            "SELECT action FROM audit_log WHERE tenant_id = 'tenant-a' AND action = 'CORRECT'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(action, "CORRECT");
        Ok(())
    }

    #[tokio::test]
    async fn task_detail_returns_extraction_imputation_and_reasons() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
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

        let response = request(app, &tokens.a, "GET", "/hitl/task-tenant-a", "").await;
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
        let (app, pool, tokens) = test_app().await?;
        let response = request(
            app,
            &tokens.a,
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
        let audit_action: String = sqlx::query_scalar(
            "SELECT action FROM audit_log WHERE tenant_id = 'tenant-a' AND action = 'REJECT'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(audit_action, "REJECT");
        Ok(())
    }

    #[tokio::test]
    async fn posted_correction_creates_a_reversal_without_editing_original() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        let approved = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/hitl/task-tenant-a/approve",
            r#"{}"#,
        )
        .await;
        assert_eq!(approved.status(), StatusCode::OK);

        let response = request(
            app,
            &tokens.a,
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
        let (app, pool, tokens) = test_app().await?;
        let state = AppState::new(pool, tokens.hash_key.clone())?;
        let mut receiver = state.subscribe_pending_hitl();
        state.notify_pending_hitl("tenant-a", "task-tenant-a");
        assert_eq!(receiver.recv().await?.task_id, "task-tenant-a");

        let count = request(app, &tokens.a, "GET", "/hitl/count", "").await;
        let value: Value = serde_json::from_slice(&to_bytes(count.into_body(), usize::MAX).await?)?;
        assert_eq!(value["count"], 1);
        Ok(())
    }

    #[tokio::test]
    async fn rotation_revokes_old_token_and_audits_without_storing_plaintext() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        let response = request(app.clone(), &tokens.a, "POST", "/auth/rotate", "").await;
        assert_eq!(response.status(), StatusCode::OK);
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        let replacement = value["token"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("rotation response omitted token"))?;

        let old_token = request(app.clone(), &tokens.a, "GET", "/hitl", "").await;
        assert_eq!(old_token.status(), StatusCode::UNAUTHORIZED);
        let new_token = request(app.clone(), replacement, "GET", "/hitl", "").await;
        assert_eq!(new_token.status(), StatusCode::OK);

        let stored_hash: String = sqlx::query_scalar(
            "SELECT token_hash FROM api_tokens WHERE tenant_id = 'tenant-a' AND revoked_at IS NULL",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(stored_hash, hash_token(&tokens.hash_key, replacement)?);
        assert_ne!(stored_hash, replacement);
        let revoked: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM api_tokens WHERE token_hash = $1 AND revoked_at IS NOT NULL",
        )
        .bind(hash_token(&tokens.hash_key, &tokens.a)?)
        .fetch_one(&pool)
        .await?;
        assert_eq!(revoked, 1);
        let restarted = router(AppState::new(pool.clone(), tokens.hash_key.clone())?);
        let bootstrap = AppState::new(pool.clone(), tokens.hash_key.clone())?;
        bootstrap
            .bootstrap_tokens(vec![TenantCredential {
                tenant_id: "tenant-a".to_owned(),
                actor_id: "reviewer-a".to_owned(),
                token: tokens.a.clone(),
                scopes: vec![ApiScope::Admin],
            }])
            .await?;
        let old_after_restart = request(restarted, &tokens.a, "GET", "/hitl", "").await;
        assert_eq!(old_after_restart.status(), StatusCode::UNAUTHORIZED);
        let rotations: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log WHERE tenant_id = 'tenant-a' AND action = 'TOKEN_ROTATE'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(rotations, 1);
        Ok(())
    }

    #[tokio::test]
    async fn unknown_tokens_are_rejected_and_audited() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        let unknown = Uuid::new_v4().simple().to_string();
        let response = request(app, &unknown, "GET", "/hitl", "").await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        let (tenant_id, action): (Option<String>, String) =
            sqlx::query_as("SELECT tenant_id, action FROM audit_log WHERE entity_id = $1")
                .bind(hash_token(&tokens.hash_key, &unknown)?)
                .fetch_one(&pool)
                .await?;
        assert_eq!(tenant_id, None);
        assert_eq!(action, "AUTH_FAILURE");
        Ok(())
    }

    #[tokio::test]
    async fn insufficient_scope_is_forbidden_and_audited() -> Result<()> {
        let (_, pool, tokens) = test_app().await?;
        let token = Uuid::new_v4().simple().to_string();
        sqlx::query(
            "INSERT INTO api_tokens (id, tenant_id, actor, token_hash, scopes, created_at) \
             VALUES ($1, 'tenant-a', 'reader', $2, 'read', 'now')",
        )
        .bind(Uuid::new_v4().to_string())
        .bind(hash_token(&tokens.hash_key, &token)?)
        .execute(&pool)
        .await?;
        let app = router(AppState::new(pool.clone(), tokens.hash_key.clone())?);

        let read = request(app.clone(), &token, "GET", "/hitl", "").await;
        assert_eq!(read.status(), StatusCode::OK);
        let write = request(app, &token, "POST", "/hitl/task-tenant-a/approve", "{}").await;
        assert_eq!(write.status(), StatusCode::FORBIDDEN);
        let denied: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log WHERE tenant_id = 'tenant-a' AND action = 'AUTH_SCOPE_DENIED'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(denied, 1);
        Ok(())
    }

    #[tokio::test]
    async fn repeated_authentication_failures_trigger_temporary_lockout() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        let second_app = router(AppState::new(pool.clone(), tokens.hash_key.clone())?);
        let unknown = Uuid::new_v4().simple().to_string();
        for attempt in 0..AUTH_FAILURE_LIMIT {
            let current_app = if attempt % 2 == 0 {
                app.clone()
            } else {
                second_app.clone()
            };
            let response = request(current_app, &unknown, "GET", "/hitl", "").await;
            let expected = if attempt + 1 == AUTH_FAILURE_LIMIT {
                StatusCode::LOCKED
            } else {
                StatusCode::UNAUTHORIZED
            };
            assert_eq!(response.status(), expected);
        }
        let locked = request(second_app, &unknown, "GET", "/hitl", "").await;
        assert_eq!(locked.status(), StatusCode::LOCKED);
        let lockouts: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log WHERE action = 'AUTH_LOCKOUT' AND entity_id = $1",
        )
        .bind(hash_token(&tokens.hash_key, &unknown)?)
        .fetch_one(&pool)
        .await?;
        assert_eq!(lockouts, 1);
        let failures: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log WHERE action = 'AUTH_FAILURE' AND entity_id = $1",
        )
        .bind(hash_token(&tokens.hash_key, &unknown)?)
        .fetch_one(&pool)
        .await?;
        assert_eq!(failures, i64::from(AUTH_FAILURE_LIMIT) + 1);
        Ok(())
    }

    #[tokio::test]
    async fn authenticated_requests_are_rate_limited_per_token() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        let second_app = router(AppState::new(pool, tokens.hash_key.clone())?);
        for request_number in 0..RATE_LIMIT_REQUESTS {
            let current_app = if request_number % 2 == 0 {
                app.clone()
            } else {
                second_app.clone()
            };
            let response = request(current_app, &tokens.a, "GET", "/hitl/count", "").await;
            assert_eq!(response.status(), StatusCode::OK);
        }
        let limited = request(second_app, &tokens.a, "GET", "/hitl/count", "").await;
        assert_eq!(limited.status(), StatusCode::TOO_MANY_REQUESTS);
        Ok(())
    }

    #[test]
    fn credentials_reject_malformed_records() {
        assert!(parse_tenant_credentials("tenant:actor").is_err());
        let token = Uuid::new_v4().simple().to_string();
        let legacy = parse_tenant_credentials(&format!("tenant:actor:{token}"));
        assert!(legacy
            .as_ref()
            .is_ok_and(|values| values.len() == 1 && values[0].scopes == [ApiScope::Read]));
        let scoped = parse_tenant_credentials(&format!("tenant:actor:read,hitl:{token}"));
        assert!(scoped.as_ref().is_ok_and(|values| {
            values.len() == 1 && values[0].scopes == [ApiScope::Read, ApiScope::Hitl]
        }));
        assert!(parse_tenant_credentials(&format!("tenant:actor:write:{token}")).is_err());
    }

    // --- Document ingestion (#36) ---------------------------------------

    use core_accounting::{
        AccountCatalog, AccountCode, ConfidenceBp, EntryIdGenerator, EntryKind, EntryPolicyContext,
        JournalEntryDraft, JournalKind, JournalLine, JournalRoute, LineRole, Side, Xof,
    };
    use ingestion::{persist_entry_generation, EntryStage, EntryStageOutcome, Ingestion};
    use std::path::PathBuf;

    /// Same valid invoice payload as the ai-pipeline fixtures (no
    /// e-invoice, CI): the fixture entry stage routes it to HITL.
    const INVOICE_EXTRACTION: &str = r#"{
      "schema_version":"1","document_type":"PURCHASE_INVOICE","currency":"XOF",
      "supplier":{"name":"Fournisseur","tax_id":null,"tax_id_kind":"ABSENT","confidence_bp":9000},
      "document":{"number":"F-1","issue_date":"2026-01-01","confidence_bp":9000},
      "lines":[{"line_ref":"L1","description":"Service","amount_ht":1000,"vat_rate_printed_pct":18,
        "vat_amount":180,"amount_ttc":1180,"confidence_bp":9500}],
      "totals":{"total_ht":1000,"total_vat":180,"total_ttc":1180,"arithmetic_consistent":false},
      "e_invoice":{"kind":"NONE","qr_code_present":false,"evidence":""},
      "tg_tax_attestation":{"status":"NOT_APPLICABLE"},
      "mobile_money":{"is_mobile_money":false},
      "quality":{"overall_confidence_bp":9500,"flags":[]}
    }"#;

    const STATEMENT_EXTRACTION: &str = r#"{
      "schema_version":"1","document_type":"BANK_STATEMENT","currency":"XOF",
      "financial_account":{"kind":"BANK","account_name":null,"account_ref":null,"operator":null},
      "period":{"start_date":"2026-01-01","end_date":"2026-01-31"},
      "opening_balance_xof":1000,"closing_balance_xof":1180,
      "lines":[{"line_no":1,"value_date":"2026-01-02","label":"Virement","amount_xof":180,
        "balance_after_xof":1180,"bank_ref":null,"is_fee":false,"counterparty":null,"confidence_bp":9000}],
      "flags":[],"overall_confidence_bp":9500
    }"#;

    struct MockJev(ai_pipeline::JevTriage);

    impl ai_pipeline::JevClient for MockJev {
        fn triage(
            &self,
            _document: &ai_pipeline::DocumentInput,
        ) -> Result<ai_pipeline::JevTriage, ai_pipeline::PipelineError> {
            Ok(self.0.clone())
        }
    }

    struct MockGemini {
        response: String,
    }

    impl ai_pipeline::GeminiClient for MockGemini {
        fn extract(
            &self,
            _request: ai_pipeline::GeminiRequest<'_>,
        ) -> Result<String, ai_pipeline::PipelineError> {
            Ok(self.response.clone())
        }
    }

    struct FailingGemini;

    impl ai_pipeline::GeminiClient for FailingGemini {
        fn extract(
            &self,
            _request: ai_pipeline::GeminiRequest<'_>,
        ) -> Result<String, ai_pipeline::PipelineError> {
            Err(ai_pipeline::PipelineError::InvalidJson)
        }
    }

    struct FixtureCatalog;

    impl AccountCatalog for FixtureCatalog {
        fn contains(&self, code: &AccountCode) -> bool {
            matches!(code.as_str(), "601" | "4452" | "401")
        }
    }

    struct UuidEntryIds;

    impl EntryIdGenerator for UuidEntryIds {
        fn next_id(&mut self) -> String {
            Uuid::new_v4().to_string()
        }
    }

    /// Test-only entry stage: builds a balanced draft from the invoice
    /// totals (601 HT / 4452 VAT / 401 TTC) and runs the production
    /// `generate_entry` + persistence. It proves the ingestion ->
    /// decision -> HITL wiring; it is NOT a production draft builder
    /// (real accounts come from imputation, which needs an embedding
    /// provider that does not exist yet — see `ingestion.rs`).
    struct FixtureEntryStage;

    impl EntryStage for FixtureEntryStage {
        #[allow(clippy::too_many_arguments)]
        fn process<'a>(
            &'a self,
            pool: &'a AnyPool,
            tenant_id: &'a str,
            document_id: &'a str,
            extraction_id: &'a str,
            payload: &'a Value,
            confidence_bp: u16,
            country: core_accounting::CountryCode,
            settings: core_accounting::TenantHitlSettings,
            now: &'a str,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<Output = Result<Option<EntryStageOutcome>, ApiError>>
                    + Send
                    + 'a,
            >,
        > {
            Box::pin(async move {
                if payload["document_type"].as_str() != Some("PURCHASE_INVOICE") {
                    return Ok(None);
                }
                let total_ht = payload["totals"]["total_ht"].as_i64().unwrap_or(0);
                let total_vat = payload["totals"]["total_vat"].as_i64().unwrap_or(0);
                let total_ttc = payload["totals"]["total_ttc"].as_i64().unwrap_or(0);
                let entry_date = payload["document"]["issue_date"]
                    .as_str()
                    .unwrap_or("2026-01-01")
                    .to_owned();
                let description = format!(
                    "{} {}",
                    payload["supplier"]["name"].as_str().unwrap_or(""),
                    payload["document"]["number"].as_str().unwrap_or("")
                );
                let mut lines = vec![JournalLine {
                    line_no: 1,
                    account: AccountCode::new("601").map_err(|_| ApiError::internal())?,
                    side: Side::Debit,
                    amount: Xof(total_ht),
                    role: LineRole::Principal,
                    third_party_id: None,
                    label: None,
                    tax_rule_id: None,
                }];
                if total_vat > 0 {
                    lines.push(JournalLine {
                        line_no: 2,
                        account: AccountCode::new("4452").map_err(|_| ApiError::internal())?,
                        side: Side::Debit,
                        amount: Xof(total_vat),
                        role: LineRole::VatInput,
                        third_party_id: None,
                        label: None,
                        tax_rule_id: None,
                    });
                }
                lines.push(JournalLine {
                    line_no: 3,
                    account: AccountCode::new("401").map_err(|_| ApiError::internal())?,
                    side: Side::Credit,
                    amount: Xof(total_ttc),
                    role: LineRole::ThirdParty,
                    third_party_id: None,
                    label: None,
                    tax_rule_id: None,
                });
                let draft = JournalEntryDraft {
                    id: Uuid::new_v4().to_string(),
                    tenant_id: tenant_id.to_owned(),
                    journal_code: "HA".to_owned(),
                    entry_date: entry_date.clone(),
                    description,
                    document_id: Some(document_id.to_owned()),
                    reverses_entry_id: None,
                    confidence: ConfidenceBp::new(confidence_bp).ok(),
                    lines,
                };
                let context = EntryPolicyContext {
                    country,
                    entry_kind: EntryKind::PurchaseInvoice,
                    entry_date,
                    created_at: now.to_owned(),
                    decision_amount_xof: Xof(total_ttc),
                    purchase_invoice_with_vat: total_vat > 0,
                    electronic_invoice_present: payload["e_invoice"]["kind"].as_str()
                        != Some("NONE"),
                    supplier_known: payload["supplier"]["name"].as_str().is_some(),
                    supplier_has_tax_id: payload["supplier"]["tax_id"].as_str().is_some(),
                    ci_exemption: None,
                    tax_attestation_expires_on: None,
                    unverified_tax_rule_ids: Vec::new(),
                };
                let mut ids = UuidEntryIds;
                let generation = core_accounting::generate_entry(
                    draft,
                    JournalRoute::Invoice {
                        code: "HA".to_owned(),
                        kind: JournalKind::Purchases,
                    },
                    &context,
                    settings,
                    &FixtureCatalog,
                    &mut ids,
                )
                .map_err(|_| ApiError::internal())?;
                let outcome =
                    persist_entry_generation(pool, tenant_id, extraction_id, &generation, now)
                        .await?;
                Ok(Some(outcome))
            })
        }
    }

    fn test_storage_dir() -> PathBuf {
        std::env::temp_dir().join(format!("ohada-ingest-test-{}", Uuid::new_v4().simple()))
    }

    fn invoice_triage() -> ai_pipeline::JevTriage {
        ai_pipeline::JevTriage {
            is_accounting_document: true,
            document_type: Some(ai_pipeline::DocumentType::PurchaseInvoice),
            complexity: Some(ai_pipeline::DocumentComplexity::Simple),
        }
    }

    fn invoice_ingestion(storage_dir: PathBuf) -> Ingestion {
        Ingestion {
            storage_dir,
            jev: Arc::new(MockJev(invoice_triage())),
            gemini: Arc::new(MockGemini {
                response: INVOICE_EXTRACTION.to_owned(),
            }),
            entry_stage: Arc::new(FixtureEntryStage),
        }
    }

    async fn request_raw(
        app: Router,
        token: &str,
        method: &str,
        uri: &str,
        content_type: &str,
        body: Vec<u8>,
    ) -> Response {
        app.oneshot(
            Request::builder()
                .method(method)
                .uri(uri)
                .header(header::AUTHORIZATION, ["Bearer ", token].concat())
                .header(header::CONTENT_TYPE, content_type)
                .body(Body::from(body))
                .expect("test request is valid"),
        )
        .await
        .expect("router response")
    }

    fn multipart_body(
        boundary: &str,
        file_bytes: &[u8],
        filename: &str,
        mime: &str,
        financial_account_id: Option<&str>,
    ) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\nContent-Type: {mime}\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(file_bytes);
        body.extend_from_slice(b"\r\n");
        if let Some(account) = financial_account_id {
            body.extend_from_slice(
                format!(
                    "--{boundary}\r\nContent-Disposition: form-data; name=\"financial_account_id\"\r\n\r\n{account}\r\n"
                )
                .as_bytes(),
            );
        }
        body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
        body
    }

    async fn upload(
        app: Router,
        token: &str,
        uri: &str,
        content_type: &str,
        body: Vec<u8>,
    ) -> (StatusCode, Value) {
        let response = request_raw(app, token, "POST", uri, content_type, body).await;
        let status = response.status();
        let value: Value = serde_json::from_slice(
            &to_bytes(response.into_body(), usize::MAX)
                .await
                .expect("response body"),
        )
        .expect("response is JSON");
        (status, value)
    }

    async fn fetch_json(app: Router, token: &str, uri: &str) -> (StatusCode, Value) {
        let response = request(app, token, "GET", uri, "").await;
        let status = response.status();
        let value: Value = serde_json::from_slice(
            &to_bytes(response.into_body(), usize::MAX)
                .await
                .expect("response body"),
        )
        .expect("response is JSON");
        (status, value)
    }

    #[tokio::test]
    async fn upload_invoice_reaches_pending_hitl_visible_via_hitl_endpoints() -> Result<()> {
        let storage_dir = test_storage_dir();
        let (app, pool, tokens) =
            test_app_with_ingestion(Some(invoice_ingestion(storage_dir.clone()))).await?;
        let boundary = "----testboundary";
        let body = multipart_body(
            boundary,
            b"%PDF-1.4 fake invoice",
            "facture.pdf",
            "application/pdf",
            None,
        );
        let (status, value) = upload(
            app.clone(),
            &tokens.a,
            "/documents",
            &format!("multipart/form-data; boundary={boundary}"),
            body,
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(value["document"]["status"], "PENDING_HITL");
        assert_eq!(value["document"]["triage_status"], "ACCEPTED");
        assert_eq!(value["document"]["document_type"], "PURCHASE_INVOICE");
        assert_eq!(value["document"]["entry_deferred_reason"], Value::Null);
        let document_id = value["document"]["id"]
            .as_str()
            .expect("document id")
            .to_owned();
        let task_id = value["document"]["hitl_task_id"]
            .as_str()
            .expect("hitl task id")
            .to_owned();
        assert!(value["document"]["entry_id"].as_str().is_some());
        assert!(storage_dir
            .join("tenant-a")
            .join(value["document"]["sha256"].as_str().unwrap())
            .exists());

        let (detail_status, detail) =
            fetch_json(app.clone(), &tokens.a, &format!("/hitl/{task_id}")).await;
        assert_eq!(detail_status, StatusCode::OK);
        assert_eq!(detail["entry"]["status"], "PENDING_HITL");
        assert_eq!(detail["reasons"][0]["reason_code"], "MISSING_E_INVOICE");
        assert_eq!(detail["entry"]["description"], "Fournisseur F-1");

        let (fetched_status, fetched) =
            fetch_json(app.clone(), &tokens.a, &format!("/documents/{document_id}")).await;
        assert_eq!(fetched_status, StatusCode::OK);
        assert_eq!(fetched["document"]["status"], "PENDING_HITL");

        let audits: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log WHERE tenant_id = 'tenant-a' AND action = 'DOCUMENT_INGEST'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(audits, 1);
        let _ = std::fs::remove_dir_all(&storage_dir);
        Ok(())
    }

    #[tokio::test]
    async fn duplicate_sha256_is_rejected_without_duplicating_rows() -> Result<()> {
        let storage_dir = test_storage_dir();
        let (app, pool, tokens) =
            test_app_with_ingestion(Some(invoice_ingestion(storage_dir.clone()))).await?;
        let bytes = b"%PDF-1.4 same invoice".to_vec();
        let (first_status, first_value) = upload(
            app.clone(),
            &tokens.a,
            "/documents",
            "application/pdf",
            bytes.clone(),
        )
        .await;
        assert_eq!(first_status, StatusCode::CREATED);
        let (second_status, second_value) = upload(
            app.clone(),
            &tokens.a,
            "/documents",
            "application/pdf",
            bytes,
        )
        .await;
        assert_eq!(second_status, StatusCode::CONFLICT);
        assert_eq!(second_value["error"], "duplicate document");
        assert_eq!(second_value["document_id"], first_value["document"]["id"]);
        let documents: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM source_documents WHERE sha256 = $1")
                .bind(first_value["document"]["sha256"].as_str().unwrap())
                .fetch_one(&pool)
                .await?;
        assert_eq!(documents, 1);
        let extractions: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM extractions")
            .fetch_one(&pool)
            .await?;
        assert_eq!(extractions, 1);
        let _ = std::fs::remove_dir_all(&storage_dir);
        Ok(())
    }

    #[tokio::test]
    async fn extraction_failure_persists_error_status() -> Result<()> {
        let storage_dir = test_storage_dir();
        let ingestion = Ingestion {
            storage_dir: storage_dir.clone(),
            jev: Arc::new(MockJev(invoice_triage())),
            gemini: Arc::new(FailingGemini),
            entry_stage: Arc::new(FixtureEntryStage),
        };
        let (app, pool, tokens) = test_app_with_ingestion(Some(ingestion)).await?;
        let (status, value) = upload(
            app.clone(),
            &tokens.a,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 broken".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(value["document"]["status"], "ERROR");
        assert_eq!(
            value["document"]["error_message"],
            "invalid JSON returned by Gemini"
        );
        let document_id = value["document"]["id"]
            .as_str()
            .expect("document id")
            .to_owned();
        let (fetched_status, fetched) =
            fetch_json(app.clone(), &tokens.a, &format!("/documents/{document_id}")).await;
        assert_eq!(fetched_status, StatusCode::OK);
        assert_eq!(fetched["document"]["status"], "ERROR");
        let extractions: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM extractions")
            .fetch_one(&pool)
            .await?;
        assert_eq!(extractions, 0);
        let _ = std::fs::remove_dir_all(&storage_dir);
        Ok(())
    }

    #[tokio::test]
    async fn ignored_document_has_no_extraction() -> Result<()> {
        let storage_dir = test_storage_dir();
        let ingestion = Ingestion {
            storage_dir: storage_dir.clone(),
            jev: Arc::new(MockJev(ai_pipeline::JevTriage {
                is_accounting_document: false,
                document_type: None,
                complexity: None,
            })),
            gemini: Arc::new(MockGemini {
                response: INVOICE_EXTRACTION.to_owned(),
            }),
            entry_stage: Arc::new(FixtureEntryStage),
        };
        let (app, pool, tokens) = test_app_with_ingestion(Some(ingestion)).await?;
        let (status, value) = upload(
            app.clone(),
            &tokens.a,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 not an invoice".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(value["document"]["status"], "IGNORED");
        assert_eq!(value["document"]["extraction_id"], Value::Null);
        let extractions: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM extractions")
            .fetch_one(&pool)
            .await?;
        assert_eq!(extractions, 0);
        let _ = std::fs::remove_dir_all(&storage_dir);
        Ok(())
    }

    #[tokio::test]
    async fn statement_upload_persists_statement_lines() -> Result<()> {
        let storage_dir = test_storage_dir();
        let ingestion = Ingestion {
            storage_dir: storage_dir.clone(),
            jev: Arc::new(MockJev(ai_pipeline::JevTriage {
                is_accounting_document: true,
                document_type: Some(ai_pipeline::DocumentType::BankStatement),
                complexity: Some(ai_pipeline::DocumentComplexity::Complex),
            })),
            gemini: Arc::new(MockGemini {
                response: STATEMENT_EXTRACTION.to_owned(),
            }),
            entry_stage: Arc::new(FixtureEntryStage),
        };
        let (app, pool, tokens) = test_app_with_ingestion(Some(ingestion)).await?;
        sqlx::query(
            "INSERT INTO financial_accounts (id, tenant_id, kind, label, ledger_account_code, journal_code, created_at) \
             VALUES ('fa-a', 'tenant-a', 'BANK', 'Banque test', '520', 'BQ', 'now')",
        )
        .execute(&pool)
        .await?;
        let boundary = "----testboundary";
        let body = multipart_body(
            boundary,
            b"%PDF-1.4 statement",
            "releve.pdf",
            "application/pdf",
            Some("fa-a"),
        );
        let (status, value) = upload(
            app.clone(),
            &tokens.a,
            "/documents",
            &format!("multipart/form-data; boundary={boundary}"),
            body,
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(value["document"]["status"], "EXTRACTED");
        assert_eq!(value["document"]["statement_lines_count"], 1);
        let lines: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM statement_lines WHERE document_id = $1")
                .bind(value["document"]["id"].as_str().unwrap())
                .fetch_one(&pool)
                .await?;
        assert_eq!(lines, 1);
        let amount: i64 =
            sqlx::query_scalar("SELECT amount_xof FROM statement_lines WHERE document_id = $1")
                .bind(value["document"]["id"].as_str().unwrap())
                .fetch_one(&pool)
                .await?;
        assert_eq!(amount, 180);
        let _ = std::fs::remove_dir_all(&storage_dir);
        Ok(())
    }

    #[tokio::test]
    async fn document_endpoints_enforce_scopes_and_tenant_isolation() -> Result<()> {
        let storage_dir = test_storage_dir();
        let (app, _, tokens) =
            test_app_with_ingestion(Some(invoice_ingestion(storage_dir.clone()))).await?;
        let (forbidden_status, _) = upload(
            app.clone(),
            &tokens.read_a,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 read only".to_vec(),
        )
        .await;
        assert_eq!(forbidden_status, StatusCode::FORBIDDEN);
        let (status, value) = upload(
            app.clone(),
            &tokens.a,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 scoped".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let document_id = value["document"]["id"]
            .as_str()
            .expect("document id")
            .to_owned();
        let cross = request(
            app.clone(),
            &tokens.b,
            "GET",
            &format!("/documents/{document_id}"),
            "",
        )
        .await;
        assert_eq!(cross.status(), StatusCode::NOT_FOUND);
        // Same bytes under another tenant are a different document.
        let (other_status, _) = upload(
            app.clone(),
            &tokens.b,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 scoped".to_vec(),
        )
        .await;
        assert_eq!(other_status, StatusCode::CREATED);
        // Without an ingestion stack the endpoint answers 503.
        let (plain_app, _, plain_tokens) = test_app().await?;
        let (unavailable_status, _) = upload(
            plain_app,
            &plain_tokens.a,
            "/documents",
            "application/pdf",
            b"%PDF-1.4 no stack".to_vec(),
        )
        .await;
        assert_eq!(unavailable_status, StatusCode::SERVICE_UNAVAILABLE);
        let _ = std::fs::remove_dir_all(&storage_dir);
        Ok(())
    }

    #[test]
    fn openapi_spec_covers_all_routes() {
        fn to_openapi_path(route: &str) -> String {
            route
                .split('/')
                .map(|segment| {
                    segment
                        .strip_prefix(':')
                        .map(|name| format!("{{{name}}}"))
                        .unwrap_or_else(|| segment.to_owned())
                })
                .collect::<Vec<_>>()
                .join("/")
        }
        let spec: Value =
            serde_json::from_str(OPENAPI_SPEC).expect("openapi spec must be valid json");
        let version = spec["openapi"].as_str().expect("openapi version");
        assert!(version.starts_with("3."), "openapi 3.x required");
        let paths = spec["paths"].as_object().expect("paths object");
        let documented: std::collections::BTreeSet<&String> = paths.keys().collect();
        let expected: std::collections::BTreeSet<String> = API_ROUTES
            .iter()
            .map(|route| to_openapi_path(route))
            .collect();
        for route in &expected {
            let entry = paths
                .get(route)
                .unwrap_or_else(|| panic!("route {route} missing from specs/openapi.json"));
            assert!(
                entry.as_object().is_some_and(|ops| !ops.is_empty()),
                "route {route} has no operation in specs/openapi.json"
            );
        }
        assert_eq!(
            documented.len(),
            expected.len(),
            "specs/openapi.json documents routes that do not exist: {documented:?} vs {expected:?}"
        );
    }

    #[test]
    fn xof_amounts_serialize_as_strings() {
        let line = CorrectionLine {
            account_code: "6317".to_owned(),
            debit: 90,
            credit: 0,
            line_role: "VAT_INPUT".to_owned(),
            third_party_id: None,
            label: None,
            tax_rule_id: None,
        };
        let value = serde_json::to_value(&line).expect("correction line serializes");
        assert_eq!(value["debit"], Value::from("90"));
        assert_eq!(value["credit"], Value::from("0"));

        let from_strings: CorrectionLine =
            serde_json::from_str(r#"{"account_code":"6317","debit":"90","credit":"0"}"#)
                .expect("string amounts deserialize");
        assert_eq!(from_strings.debit, 90);
        assert_eq!(from_strings.credit, 0);

        let from_numbers: CorrectionLine =
            serde_json::from_str(r#"{"account_code":"6317","debit":90,"credit":0}"#)
                .expect("integer amounts stay accepted");
        assert_eq!(from_numbers.debit, 90);

        assert!(serde_json::from_str::<CorrectionLine>(
            r#"{"account_code":"6317","debit":"9.5","credit":"0"}"#
        )
        .is_err());
    }

    #[tokio::test]
    async fn openapi_endpoint_serves_committed_spec() -> Result<()> {
        let (app, _pool, _tokens) = test_app().await?;
        let response = request(app, "", "GET", "/openapi.json", "").await;
        assert_eq!(response.status(), StatusCode::OK);
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        assert!(value["paths"]["/hitl"].is_object());
        assert!(value["paths"]["/auth/rotate"].is_object());
        Ok(())
    }
    #[tokio::test]
    async fn statement_lines_are_listed_with_filters_and_tenant_scoped() -> Result<()> {
        let (app, _pool, tokens) = test_app().await?;
        let response = request(
            app.clone(),
            &tokens.a,
            "GET",
            "/tenants/tenant-a/financial-accounts/fa-bank-tenant-a/statement-lines",
            "",
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        let lines = value["lines"].as_array().expect("lines array");
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0]["amount_xof"], Value::from("54000"));
        assert_eq!(lines[0]["is_fee"], Value::from(false));
        assert_eq!(lines[0]["match_status"], Value::from("UNMATCHED"));
        assert_eq!(lines[0]["bank_ref"], Value::from("REF-1"));

        let response = request(
            app.clone(),
            &tokens.a,
            "GET",
            "/tenants/tenant-a/financial-accounts/fa-bank-tenant-a/statement-lines?match_status=MATCHED",
            "",
        )
        .await;
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        assert_eq!(value["lines"].as_array().expect("lines array").len(), 0);

        let response = request(
            app.clone(),
            &tokens.a,
            "GET",
            "/tenants/tenant-a/financial-accounts/fa-bank-tenant-a/statement-lines?match_status=BOGUS",
            "",
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);

        let response = request(
            app.clone(),
            &tokens.a,
            "GET",
            "/tenants/tenant-b/financial-accounts/fa-bank-tenant-b/statement-lines",
            "",
        )
        .await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);

        let response = request(
            app,
            &tokens.a,
            "GET",
            "/tenants/tenant-a/financial-accounts/fa-unknown/statement-lines",
            "",
        )
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        Ok(())
    }

    #[tokio::test]
    async fn match_suggestions_are_sorted_and_posted_only() -> Result<()> {
        let (app, _pool, tokens) = test_app().await?;
        let response = request(
            app,
            &tokens.a,
            "GET",
            "/tenants/tenant-a/match-suggestions?statement_line_id=sl-1-tenant-a",
            "",
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        let suggestions = value["suggestions"].as_array().expect("suggestions array");
        // La suggestion vers une ecriture PENDING_HITL est exclue.
        assert_eq!(suggestions.len(), 2);
        assert_eq!(suggestions[0]["id"], Value::from("sug-1-tenant-a"));
        assert_eq!(suggestions[0]["score"], Value::from(10000));
        assert_eq!(
            suggestions[0]["rule_applied"],
            Value::from("SAME_REFERENCE")
        );
        assert_eq!(suggestions[1]["id"], Value::from("sug-2-tenant-a"));
        assert_eq!(suggestions[1]["score"], Value::from(9000));
        Ok(())
    }

    #[tokio::test]
    async fn match_accepts_a_suggestion_and_audits() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        let response = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants/tenant-a/statement-lines/sl-1-tenant-a/match",
            r#"{"suggestion_id":"sug-1-tenant-a"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        assert_eq!(value["match_status"], Value::from("MATCHED"));
        assert_eq!(value["matched_entry_id"], Value::from("posted-1-tenant-a"));

        let audit_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log WHERE action = 'MATCH' AND entity = 'STATEMENT_LINE'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(audit_count, 1);

        let response = request(
            app,
            &tokens.a,
            "POST",
            "/tenants/tenant-a/statement-lines/sl-1-tenant-a/match",
            r#"{"suggestion_id":"sug-2-tenant-a"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::CONFLICT);
        Ok(())
    }

    #[tokio::test]
    async fn ignore_marks_line_ignored_and_audits() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        let response = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants/tenant-a/statement-lines/sl-2-tenant-a/ignore",
            r#"{"note":"doublon"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        assert_eq!(value["match_status"], Value::from("IGNORED"));

        let audit_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log WHERE action = 'IGNORE' AND entity = 'STATEMENT_LINE'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(audit_count, 1);

        let response = request(
            app,
            &tokens.a,
            "POST",
            "/tenants/tenant-a/statement-lines/sl-2-tenant-a/ignore",
            r#"{"note":"encore"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::CONFLICT);
        Ok(())
    }

    #[tokio::test]
    async fn split_creates_a_separate_mobile_money_fee_line() -> Result<()> {
        let (app, pool, tokens) = test_app().await?;
        let response = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants/tenant-a/statement-lines/sl-2-tenant-a/split",
            r#"{"fee_amount":"250"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
        assert_eq!(value["line"]["amount_xof"], Value::from("-9750"));
        assert_eq!(value["fee_line"]["amount_xof"], Value::from("-250"));
        assert_eq!(value["fee_line"]["is_fee"], Value::from(true));
        let fee_line_id = value["fee_line"]["id"].as_str().expect("fee line id");

        let stored: (i64, i64) = sqlx::query_as(
            "SELECT amount_xof, is_fee FROM statement_lines WHERE tenant_id = 'tenant-a' AND id = $1",
        )
        .bind(fee_line_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(stored, (-250, 1));
        let principal: i64 = sqlx::query_scalar(
            "SELECT amount_xof FROM statement_lines WHERE tenant_id = 'tenant-a' AND id = 'sl-2-tenant-a'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(principal, -9750);
        let audit_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log WHERE action = 'SPLIT' AND entity = 'STATEMENT_LINE'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(audit_count, 1);

        // Split refuse sur un compte bancaire classique.
        let response = request(
            app.clone(),
            &tokens.a,
            "POST",
            "/tenants/tenant-a/statement-lines/sl-1-tenant-a/split",
            r#"{"fee_amount":"100"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);

        // Frais superieurs au montant : refuse.
        let response = request(
            app,
            &tokens.a,
            "POST",
            "/tenants/tenant-a/statement-lines/sl-2-tenant-a/split",
            r#"{"fee_amount":"99999"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        Ok(())
    }
}
