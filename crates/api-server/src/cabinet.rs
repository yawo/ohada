//! Cabinet multi-dossiers (#204) : bascule de dossier actif,
//! liste/création de dossiers, membres et rôles par dossier.
//!
//! Invariants : le dossier actif vient de la session, jamais du
//! corps de requête pour les routes métier ; changer de dossier
//! est une action serveur CSRF-protégée (middleware), auditée,
//! qui fait tourner l'identifiant de session et incrémente la
//! génération de liaison (#166) — les réponses de l'ancien
//! dossier ne peuvent plus toucher la nouvelle session. Créer un
//! dossier exige le droit dédié `cabinet_operators`, jamais un
//! scope métier ni `admin`. Aucune auto-inscription : un membre
//! est une identité déjà préautorisée, liée par son identifiant ;
//! le courriel ne sert qu'à la retrouver à l'écran.

use crate::auth;
use crate::{
    authenticate_allow_removed_active, bad_request, conflict, create_tenant_inner, de_xof_opt,
    unix_timestamp, write_audit_for_tenant, ApiError, ApiScope, AppState, AuthKind,
    CreateTenantRequest, TenantPrincipal,
};
use axum::{
    extract::{Path, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::Row;
use uuid::Uuid;

fn forbidden(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, message)
}

fn require_browser(principal: &TenantPrincipal) -> Result<&str, ApiError> {
    if principal.auth_kind == AuthKind::DemoSession {
        return Err(forbidden(
            "une session démo ne peut pas basculer de dossier",
        ));
    }
    if principal.auth_kind != AuthKind::BrowserSession {
        return Err(forbidden("session navigateur requise"));
    }
    principal
        .identity_id
        .as_deref()
        .ok_or_else(|| forbidden("session navigateur requise"))
}

#[derive(Deserialize)]
pub(crate) struct SwitchDossierRequest {
    tenant_id: String,
}

/// `POST /auth/session/dossier` : bascule du dossier actif.
pub(crate) async fn switch_dossier(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<SwitchDossierRequest>,
) -> Result<Response, ApiError> {
    let principal = authenticate_allow_removed_active(&headers, &state, ApiScope::Read).await?;
    let identity_id = require_browser(&principal)?.to_owned();
    let target = request.tenant_id.trim();
    if !principal
        .dossiers
        .iter()
        .any(|dossier| dossier.id == target)
    {
        return Err(forbidden("adhésion requise pour ce dossier"));
    }
    let now = unix_timestamp()?;
    let row = sqlx::query(
        "SELECT browser_binding_hash, expires_at FROM browser_sessions WHERE id_hash = $1",
    )
    .bind(&principal.token_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| ApiError::new(StatusCode::UNAUTHORIZED, "unauthorized"))?;
    let binding_hash: Option<String> = row.try_get("browser_binding_hash")?;
    let expires_at: i64 = row.try_get("expires_at")?;
    let new_session_id = auth::random_secret();
    let new_session_hash =
        auth::hash_secret(&state.token_hash_key, "browser-session", &new_session_id)?;
    let mut tx = state.pool.begin().await?;
    let mut generation = 0i64;
    if let Some(binding_hash) = &binding_hash {
        let (locked, _) = auth::lock_binding(&mut tx, binding_hash, now).await?;
        auth::bump_binding_generation(&mut tx, binding_hash).await?;
        generation = locked + 1;
    }
    // Revalider l'adhésion dans la transaction : un retrait
    // concurrent ne doit pas laisser basculer vers un dossier perdu.
    let membership: Option<String> = sqlx::query_scalar(
        "SELECT tenant_id FROM tenant_memberships \
         WHERE identity_id = $1 AND tenant_id = $2 AND disabled_at IS NULL",
    )
    .bind(&identity_id)
    .bind(target)
    .fetch_optional(&mut *tx)
    .await?;
    if membership.is_none() {
        return Err(forbidden("adhésion requise pour ce dossier"));
    }
    let updated = sqlx::query(
        "UPDATE browser_sessions SET id_hash = $1, active_tenant_id = $2, last_seen_at = $3 \
         WHERE id_hash = $4 AND revoked_at IS NULL",
    )
    .bind(&new_session_hash)
    .bind(target)
    .bind(now)
    .bind(&principal.token_id)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() != 1 {
        return Err(ApiError::new(StatusCode::UNAUTHORIZED, "unauthorized"));
    }
    write_audit_for_tenant(
        &mut tx,
        target,
        &principal.actor_id,
        "DOSSIER_SWITCHED",
        "TENANT",
        target,
        json!({ "from_tenant_id": principal.tenant_id, "to_tenant_id": target }),
    )
    .await?;
    tx.commit().await?;
    let dossiers = auth::load_dossiers(&state.pool, &identity_id).await?;
    let mut response = Json(json!({
        "tenant_id": target,
        "dossiers": dossiers.iter().map(|dossier| dossier.to_json()).collect::<Vec<_>>(),
        "session_generation": generation,
    }))
    .into_response();
    let max_age = (expires_at - now).max(0);
    if let Ok(cookie) = HeaderValue::from_str(&auth::session_cookie(&new_session_id, max_age)) {
        response.headers_mut().append(header::SET_COOKIE, cookie);
    }
    Ok(response)
}

/// `GET /cabinet/dossiers` : dossiers de l'appelant et ses rôles.
pub(crate) async fn list_dossiers(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate_allow_removed_active(&headers, &state, ApiScope::Read).await?;
    Ok(Json(json!({
        "tenant_id": principal.tenant_id,
        "active_dossier_removed": principal.active_dossier_removed,
        "cabinet_operator": principal.cabinet_operator,
        "dossiers": principal.dossiers.iter().map(|dossier| dossier.to_json()).collect::<Vec<_>>(),
    })))
}

#[derive(Deserialize)]
pub(crate) struct CreateDossierRequest {
    name: String,
    country_code: String,
    #[serde(default)]
    country_pack_id: Option<String>,
    #[serde(default)]
    accounting_regime: Option<String>,
    #[serde(default, deserialize_with = "de_xof_opt")]
    hitl_amount_threshold_xof: Option<i64>,
}

/// `POST /cabinet/dossiers` : création par un opérateur cabinet,
/// identifiant généré par le serveur, aucun compte financier,
/// aucun jeton émis, créateur propriétaire.
pub(crate) async fn create_dossier(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<CreateDossierRequest>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let principal = authenticate_allow_removed_active(&headers, &state, ApiScope::Read).await?;
    let identity_id = require_browser(&principal)?.to_owned();
    if !principal.cabinet_operator {
        return Err(forbidden(
            "droit opérateur cabinet requis pour créer un dossier",
        ));
    }
    let tenant_id = Uuid::new_v4().to_string();
    let created = create_tenant_inner(
        &state,
        &principal.actor_id,
        CreateTenantRequest {
            id: tenant_id.clone(),
            name: request.name,
            country_code: request.country_code,
            country_pack_id: request.country_pack_id,
            accounting_regime: request.accounting_regime,
            hitl_amount_threshold_xof: request.hitl_amount_threshold_xof,
            financial_accounts: Vec::new(),
        },
        false,
        Some(&identity_id),
    )
    .await?;
    let dossiers = auth::load_dossiers(&state.pool, &identity_id).await?;
    let dossier = dossiers
        .iter()
        .find(|dossier| dossier.id == tenant_id)
        .map(|dossier| dossier.to_json());
    Ok((
        StatusCode::CREATED,
        Json(json!({ "dossier": dossier, "created": created })),
    ))
}

/// Autorisation membres : propriétaire du dossier ou opérateur
/// cabinet. Rend le dossier de l'appelant s'il y a une adhésion.
fn authorize_members<'a>(
    principal: &'a TenantPrincipal,
    tenant_id: &str,
) -> Result<Option<&'a crate::DossierAccess>, ApiError> {
    require_browser(principal)?;
    let own = principal
        .dossiers
        .iter()
        .find(|dossier| dossier.id == tenant_id);
    if principal.cabinet_operator || own.is_some_and(|dossier| dossier.is_owner) {
        Ok(own)
    } else {
        Err(forbidden(
            "propriétaire du dossier ou opérateur cabinet requis",
        ))
    }
}

async fn require_tenant_exists(state: &AppState, tenant_id: &str) -> Result<(), ApiError> {
    let found: Option<String> = sqlx::query_scalar("SELECT id FROM tenants WHERE id = $1")
        .bind(tenant_id)
        .fetch_optional(&state.pool)
        .await?;
    if found.is_none() {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "dossier introuvable"));
    }
    Ok(())
}

/// `GET /tenants/{id}/members` : adhésions du dossier.
pub(crate) async fn list_members(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(tenant_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate_allow_removed_active(&headers, &state, ApiScope::Read).await?;
    authorize_members(&principal, &tenant_id)?;
    require_tenant_exists(&state, &tenant_id).await?;
    let rows = sqlx::query(
        "SELECT m.identity_id, m.scopes, m.is_owner, m.disabled_at, \
                i.actor_id, i.display_email, i.disabled_at AS identity_disabled_at \
         FROM tenant_memberships m \
         JOIN browser_identities i ON i.id = m.identity_id \
         WHERE m.tenant_id = $1 AND m.disabled_at IS NULL \
         ORDER BY i.display_email, m.identity_id",
    )
    .bind(&tenant_id)
    .fetch_all(&state.pool)
    .await?;
    let mut members = Vec::with_capacity(rows.len());
    for row in &rows {
        let scopes = crate::decode_scopes(&row.try_get::<String, _>("scopes")?)
            .ok_or_else(ApiError::internal)?;
        members.push(json!({
            "identity_id": row.try_get::<String, _>("identity_id")?,
            "actor": row.try_get::<String, _>("actor_id")?,
            "email": row.try_get::<Option<String>, _>("display_email")?,
            "scopes": scopes.iter().map(|scope| scope.as_str()).collect::<Vec<_>>(),
            "is_owner": row.try_get::<i32, _>("is_owner")? != 0,
            "identity_disabled": row.try_get::<Option<i64>, _>("identity_disabled_at")?.is_some(),
        }));
    }
    Ok(Json(json!({ "tenant_id": tenant_id, "members": members })))
}

#[derive(Deserialize)]
pub(crate) struct UpsertMemberRequest {
    scopes: Vec<String>,
    #[serde(default)]
    is_owner: bool,
    /// Retrouver une identité préautorisée par son courriel
    /// d'affichage quand l'identifiant n'est pas connu à l'écran ;
    /// la liaison reste par identifiant d'identité.
    #[serde(default)]
    email: Option<String>,
}

fn canonical_scopes(requested: &[String]) -> Result<Vec<ApiScope>, ApiError> {
    let mut scopes = vec![ApiScope::Read];
    for name in requested {
        let scope = match name.as_str() {
            "read" => ApiScope::Read,
            "hitl" => ApiScope::Hitl,
            "settings" => ApiScope::Settings,
            _ => return Err(bad_request("scopes must be read, hitl and/or settings")),
        };
        if !scopes.contains(&scope) {
            scopes.push(scope);
        }
    }
    // Ordre canonique du CHECK : read, hitl, settings.
    scopes.sort_by_key(|scope| match scope {
        ApiScope::Read => 0,
        ApiScope::Hitl => 1,
        ApiScope::Settings => 2,
        ApiScope::Admin => 3,
    });
    Ok(scopes)
}

async fn resolve_member_identity(
    state: &AppState,
    identity_id: &str,
    email: Option<&str>,
) -> Result<String, ApiError> {
    let found: Option<String> =
        sqlx::query_scalar("SELECT id FROM browser_identities WHERE id = $1 AND issuer != $2")
            .bind(identity_id)
            .bind(auth::DEMO_ISSUER)
            .fetch_optional(&state.pool)
            .await?;
    if let Some(id) = found {
        return Ok(id);
    }
    if let Some(email) = email.map(str::trim).filter(|email| !email.is_empty()) {
        let rows: Vec<String> = sqlx::query_scalar(
            "SELECT id FROM browser_identities \
             WHERE display_email = $1 AND issuer != $2 AND disabled_at IS NULL",
        )
        .bind(email)
        .bind(auth::DEMO_ISSUER)
        .fetch_all(&state.pool)
        .await?;
        return match rows.len() {
            1 => Ok(rows.into_iter().next().unwrap_or_default()),
            0 => Err(ApiError::new(
                StatusCode::NOT_FOUND,
                "identité non préautorisée, voir l'opérateur",
            )),
            _ => Err(conflict(
                "plusieurs identités préautorisées pour ce courriel, voir l'opérateur",
            )),
        };
    }
    Err(ApiError::new(
        StatusCode::NOT_FOUND,
        "identité non préautorisée, voir l'opérateur",
    ))
}

async fn active_owner_count(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    tenant_id: &str,
) -> Result<i64, ApiError> {
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM tenant_memberships \
         WHERE tenant_id = $1 AND is_owner = 1 AND disabled_at IS NULL",
    )
    .bind(tenant_id)
    .fetch_one(&mut **tx)
    .await?;
    Ok(count)
}

/// `PUT /tenants/{id}/members/{identity_id}` : scopes et rôle.
pub(crate) async fn upsert_member(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, identity_id)): Path<(String, String)>,
    Json(request): Json<UpsertMemberRequest>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate_allow_removed_active(&headers, &state, ApiScope::Read).await?;
    let own = authorize_members(&principal, &tenant_id)?.cloned();
    require_tenant_exists(&state, &tenant_id).await?;
    let scopes = canonical_scopes(&request.scopes)?;
    // Personne ne s'attribue ni n'attribue un droit qu'il n'a pas
    // sur ce dossier (l'opérateur cabinet est le droit dédié).
    if !principal.cabinet_operator {
        let own = own.ok_or_else(|| forbidden("propriétaire du dossier requis"))?;
        if scopes.iter().any(|scope| !own.scopes.contains(scope)) {
            return Err(forbidden(
                "impossible d'attribuer un droit que vous n'avez pas sur ce dossier",
            ));
        }
    }
    let target_id = resolve_member_identity(&state, &identity_id, request.email.as_deref()).await?;
    let scopes_value = scopes
        .iter()
        .map(|scope| scope.as_str())
        .collect::<Vec<_>>()
        .join(",");
    let now = unix_timestamp()?;
    let mut tx = state.pool.begin().await?;
    // Sérialiser sur le dossier : dernier propriétaire et
    // retraits concurrents se décident dans la transaction.
    sqlx::query("UPDATE tenants SET id = id WHERE id = $1")
        .bind(&tenant_id)
        .execute(&mut *tx)
        .await?;
    let existing = sqlx::query(
        "SELECT is_owner, disabled_at FROM tenant_memberships \
         WHERE identity_id = $1 AND tenant_id = $2",
    )
    .bind(&target_id)
    .bind(&tenant_id)
    .fetch_optional(&mut *tx)
    .await?;
    let was_active_owner = existing.as_ref().is_some_and(|row| {
        row.try_get::<i32, _>("is_owner").unwrap_or(0) != 0
            && row
                .try_get::<Option<i64>, _>("disabled_at")
                .ok()
                .flatten()
                .is_none()
    });
    if was_active_owner && !request.is_owner && active_owner_count(&mut tx, &tenant_id).await? <= 1
    {
        return Err(conflict("le dernier propriétaire ne peut pas être retiré"));
    }
    sqlx::query(
        "INSERT INTO tenant_memberships \
         (identity_id, tenant_id, scopes, is_owner, created_at, disabled_at) \
         VALUES ($1, $2, $3, $4, $5, NULL) \
         ON CONFLICT (identity_id, tenant_id) DO UPDATE SET \
           scopes = excluded.scopes, is_owner = excluded.is_owner, disabled_at = NULL",
    )
    .bind(&target_id)
    .bind(&tenant_id)
    .bind(&scopes_value)
    .bind(i32::from(request.is_owner))
    .bind(now)
    .execute(&mut *tx)
    .await?;
    write_audit_for_tenant(
        &mut tx,
        &tenant_id,
        &principal.actor_id,
        "DOSSIER_MEMBER_UPSERTED",
        "TENANT",
        &tenant_id,
        json!({
            "identity_id": target_id,
            "scopes": scopes.iter().map(|scope| scope.as_str()).collect::<Vec<_>>(),
            "is_owner": request.is_owner,
        }),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(json!({
        "tenant_id": tenant_id,
        "identity_id": target_id,
        "scopes": scopes.iter().map(|scope| scope.as_str()).collect::<Vec<_>>(),
        "is_owner": request.is_owner,
    })))
}

/// `DELETE /tenants/{id}/members/{identity_id}` : retrait
/// (désactivation de l'adhésion, historique conservé).
pub(crate) async fn remove_member(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, identity_id)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate_allow_removed_active(&headers, &state, ApiScope::Read).await?;
    authorize_members(&principal, &tenant_id)?;
    require_tenant_exists(&state, &tenant_id).await?;
    let now = unix_timestamp()?;
    let mut tx = state.pool.begin().await?;
    sqlx::query("UPDATE tenants SET id = id WHERE id = $1")
        .bind(&tenant_id)
        .execute(&mut *tx)
        .await?;
    let existing = sqlx::query(
        "SELECT is_owner FROM tenant_memberships \
         WHERE identity_id = $1 AND tenant_id = $2 AND disabled_at IS NULL",
    )
    .bind(&identity_id)
    .bind(&tenant_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(existing) = existing else {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "membre introuvable"));
    };
    if existing.try_get::<i32, _>("is_owner")? != 0
        && active_owner_count(&mut tx, &tenant_id).await? <= 1
    {
        return Err(conflict("le dernier propriétaire ne peut pas être retiré"));
    }
    sqlx::query(
        "UPDATE tenant_memberships SET disabled_at = $1 \
         WHERE identity_id = $2 AND tenant_id = $3 AND disabled_at IS NULL",
    )
    .bind(now)
    .bind(&identity_id)
    .bind(&tenant_id)
    .execute(&mut *tx)
    .await?;
    write_audit_for_tenant(
        &mut tx,
        &tenant_id,
        &principal.actor_id,
        "DOSSIER_MEMBER_REMOVED",
        "TENANT",
        &tenant_id,
        json!({ "identity_id": identity_id }),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(
        json!({ "tenant_id": tenant_id, "identity_id": identity_id, "removed": true }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::{BrowserAuth, DemoAuthConfig, GoogleAuthConfig};
    use crate::{connect_database, router, run_migrations, TenantCredential};
    use axum::body::{to_bytes, Body};
    use axum::http::Request;
    use serde_json::Value;
    use tower::ServiceExt;

    const ORIGIN: &str = "https://app.example.test";

    struct Fixture {
        app: axum::Router,
        pool: sqlx::AnyPool,
        db_path: std::path::PathBuf,
    }

    async fn fixture() -> Fixture {
        let db_path =
            std::env::temp_dir().join(format!("ohada-cabinet204-{}.db", Uuid::new_v4().simple()));
        let url = format!("sqlite:{}", db_path.display());
        run_migrations(&url).await.expect("migrations");
        let pool = connect_database(&url).await.expect("pool");
        let state = AppState::new(pool.clone(), vec![7u8; 32])
            .expect("state")
            .with_browser_auth(
                BrowserAuth::google(GoogleAuthConfig {
                    issuer: "https://issuer.example.test".to_owned(),
                    client_id: "client-test".to_owned(),
                    client_secret: "secret-test".to_owned(),
                    public_origin: ORIGIN.to_owned(),
                    session_ttl_seconds: 14_400,
                })
                .expect("google")
                .with_demo(Some(DemoAuthConfig {
                    public_origin: ORIGIN.to_owned(),
                    tenant_ids: vec!["tenant-b".to_owned()],
                    trust_x_forwarded_for: false,
                }))
                .expect("demo"),
            );
        state
            .bootstrap_tokens(vec![
                TenantCredential {
                    tenant_id: "tenant-a".to_owned(),
                    actor_id: "admin-a".to_owned(),
                    token: "token-admin-a".to_owned(),
                    scopes: vec![ApiScope::Admin],
                    country_code: Some(core_accounting::CountryCode::Tg),
                },
                TenantCredential {
                    tenant_id: "tenant-b".to_owned(),
                    actor_id: "admin-b".to_owned(),
                    token: "token-admin-b".to_owned(),
                    scopes: vec![ApiScope::Admin],
                    country_code: Some(core_accounting::CountryCode::Ci),
                },
            ])
            .await
            .expect("bootstrap");
        sqlx::query("UPDATE tenants SET name = 'Dossier A' WHERE id = 'tenant-a'")
            .execute(&pool)
            .await
            .expect("name a");
        sqlx::query("UPDATE tenants SET name = 'Dossier B' WHERE id = 'tenant-b'")
            .execute(&pool)
            .await
            .expect("name b");
        Fixture {
            app: router(state),
            pool,
            db_path,
        }
    }

    async fn identity(fixture: &Fixture, id: &str, tenant: &str, email: &str, scopes: &str) {
        let now = unix_timestamp().expect("now");
        sqlx::query(
            "INSERT INTO browser_identities \
             (id, issuer, subject, tenant_id, actor_id, display_email, scopes, \
              disabled_at, created_at, updated_at) \
             VALUES ($1, 'https://issuer.example.test', $2, $3, $1, $4, $5, NULL, $6, $6)",
        )
        .bind(id)
        .bind(format!("sub-{id}"))
        .bind(tenant)
        .bind(email)
        .bind(scopes)
        .bind(now)
        .execute(&fixture.pool)
        .await
        .expect("identity");
    }

    async fn membership(
        fixture: &Fixture,
        identity_id: &str,
        tenant: &str,
        scopes: &str,
        owner: bool,
    ) {
        sqlx::query(
            "INSERT INTO tenant_memberships \
             (identity_id, tenant_id, scopes, is_owner, created_at, disabled_at) \
             VALUES ($1, $2, $3, $4, $5, NULL)",
        )
        .bind(identity_id)
        .bind(tenant)
        .bind(scopes)
        .bind(i32::from(owner))
        .bind(unix_timestamp().expect("now"))
        .execute(&fixture.pool)
        .await
        .expect("membership");
    }

    async fn session(fixture: &Fixture, identity_id: &str, active: Option<&str>) -> String {
        let session_id = format!("session-{}-{}", identity_id, Uuid::new_v4().simple());
        let hash = auth::hash_secret(&[7u8; 32], "browser-session", &session_id).expect("hash");
        let now = unix_timestamp().expect("now");
        sqlx::query(
            "INSERT INTO browser_sessions \
             (id_hash, identity_id, created_at, expires_at, revoked_at, last_seen_at, \
              browser_binding_hash, active_tenant_id) \
             VALUES ($1, $2, $3, $4, NULL, $3, 'binding-204', $5)",
        )
        .bind(&hash)
        .bind(identity_id)
        .bind(now)
        .bind(now + 3600)
        .bind(active)
        .execute(&fixture.pool)
        .await
        .expect("session");
        format!("__Host-ohada_session={session_id}")
    }

    async fn request(
        app: &axum::Router,
        method: &str,
        uri: &str,
        cookie: &str,
        csrf: Option<&str>,
        body: &str,
    ) -> (StatusCode, HeaderMap, Value) {
        let mut builder = Request::builder()
            .method(method)
            .uri(uri)
            .header("cookie", cookie)
            .header("origin", ORIGIN)
            .header("content-type", "application/json");
        if let Some(csrf) = csrf {
            builder = builder.header("x-ohada-csrf", csrf);
        }
        let response = app
            .clone()
            .oneshot(builder.body(Body::from(body.to_owned())).expect("request"))
            .await
            .expect("response");
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body");
        let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, headers, value)
    }

    async fn me(fixture: &Fixture, cookie: &str) -> (StatusCode, Value, String) {
        let (status, _, value) = request(&fixture.app, "GET", "/me", cookie, None, "").await;
        let csrf = value["csrf_token"].as_str().unwrap_or_default().to_owned();
        (status, value, csrf)
    }

    #[tokio::test]
    async fn multi_dossier_switch_creation_members_and_removal() {
        let fixture = fixture().await;
        // Alice : identité read seul, adhésions A (read,hitl, owner)
        // et B (read) — les droits viennent de l'adhésion.
        identity(
            &fixture,
            "alice",
            "tenant-a",
            "alice@cabinet.example",
            "read",
        )
        .await;
        membership(&fixture, "alice", "tenant-a", "read,hitl", true).await;
        membership(&fixture, "alice", "tenant-b", "read", false).await;
        identity(&fixture, "bob", "tenant-a", "bob@cabinet.example", "read").await;
        let cookie = session(&fixture, "alice", Some("tenant-a")).await;

        let (status, value, csrf) = me(&fixture, &cookie).await;
        assert_eq!(status, StatusCode::OK, "{value}");
        assert_eq!(value["tenant_id"], "tenant-a");
        assert_eq!(value["scopes"], json!(["read", "hitl"]));
        assert_eq!(value["dossiers"].as_array().map(Vec::len), Some(2));
        assert_eq!(value["cabinet_operator"], false);

        // Dossier non actif : 403 même avec adhésion.
        let (status, _, _) = request(
            &fixture.app,
            "GET",
            "/tenants/tenant-b/settings",
            &cookie,
            None,
            "",
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        // Création sans droit cabinet : 403, aucun dossier créé.
        let (status, _, _) = request(
            &fixture.app,
            "POST",
            "/cabinet/dossiers",
            &cookie,
            Some(&csrf),
            r#"{"name":"Refusé","country_code":"TG"}"#,
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        // Bascule vers B : cookie renouvelé, audit, génération.
        let (status, headers, value) = request(
            &fixture.app,
            "POST",
            "/auth/session/dossier",
            &cookie,
            Some(&csrf),
            r#"{"tenant_id":"tenant-b"}"#,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{value}");
        assert_eq!(value["session_generation"], 1);
        let new_cookie = headers
            .get(header::SET_COOKIE)
            .and_then(|value| value.to_str().ok())
            .expect("cookie")
            .split(';')
            .next()
            .expect("pair")
            .to_owned();
        assert_ne!(new_cookie, cookie);
        let (status, _, _) = request(&fixture.app, "GET", "/me", &cookie, None, "").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "ancienne session morte");
        let (status, value, csrf) = me(&fixture, &new_cookie).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(value["tenant_id"], "tenant-b");
        assert_eq!(value["scopes"], json!(["read"]));
        let audits: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM audit_log WHERE action = 'DOSSIER_SWITCHED'")
                .fetch_one(&fixture.pool)
                .await
                .expect("audit");
        assert_eq!(audits, 1);

        // Bascule sans adhésion refusée.
        let (status, _, _) = request(
            &fixture.app,
            "POST",
            "/auth/session/dossier",
            &new_cookie,
            Some(&csrf),
            r#"{"tenant_id":"tenant-inconnu"}"#,
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        // Opérateur cabinet : création TG, identifiant généré,
        // journaux semés, propriétaire, aucun jeton.
        let now = unix_timestamp().expect("now");
        sqlx::query(
            "INSERT INTO cabinet_operators (identity_id, disabled_at, created_at, updated_at) \
             VALUES ('alice', NULL, $1, $1)",
        )
        .bind(now)
        .execute(&fixture.pool)
        .await
        .expect("operator");
        let (status, _, value) = request(
            &fixture.app,
            "POST",
            "/cabinet/dossiers",
            &new_cookie,
            Some(&csrf),
            r#"{"name":"Client Fictif SARL","country_code":"TG","accounting_regime":"NORMAL"}"#,
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{value}");
        let created_id = value["dossier"]["id"].as_str().expect("id").to_owned();
        assert!(Uuid::parse_str(&created_id).is_ok(), "UUID généré");
        assert_eq!(value["dossier"]["is_owner"], true);
        assert!(value["created"].get("token").is_none(), "aucun jeton émis");
        let journals: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM journal_codes WHERE tenant_id = $1")
                .bind(&created_id)
                .fetch_one(&fixture.pool)
                .await
                .expect("journals");
        assert!(journals >= 7);

        // SN flag fermé : refus nommé, aucun dossier créé.
        let tenants_before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM tenants")
            .fetch_one(&fixture.pool)
            .await
            .expect("tenants");
        let (status, _, value) = request(
            &fixture.app,
            "POST",
            "/cabinet/dossiers",
            &new_cookie,
            Some(&csrf),
            r#"{"name":"SN Fictif","country_code":"SN"}"#,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{value}");
        let tenants_after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM tenants")
            .fetch_one(&fixture.pool)
            .await
            .expect("tenants");
        assert_eq!(tenants_before, tenants_after);

        // Membres de A : ajout de Bob par courriel, inconnu 404,
        // dernier propriétaire protégé, retrait après second owner.
        let (status, _, value) = request(
            &fixture.app,
            "PUT",
            "/tenants/tenant-a/members/nouveau-membre",
            &new_cookie,
            Some(&csrf),
            r#"{"scopes":["read","hitl"],"is_owner":false,"email":"bob@cabinet.example"}"#,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{value}");
        assert_eq!(value["identity_id"], "bob");
        let (status, _, value) = request(
            &fixture.app,
            "PUT",
            "/tenants/tenant-a/members/nouveau-membre",
            &new_cookie,
            Some(&csrf),
            r#"{"scopes":["read"],"is_owner":false,"email":"inconnu@cabinet.example"}"#,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{value}");
        assert!(value["error"]
            .as_str()
            .unwrap_or_default()
            .contains("non préautorisée"));

        // Bob non-propriétaire : membres refusés.
        let bob_cookie = session(&fixture, "bob", Some("tenant-a")).await;
        let (status, _, _) = request(
            &fixture.app,
            "GET",
            "/tenants/tenant-a/members",
            &bob_cookie,
            None,
            "",
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        // Alice dernier propriétaire de A : retrait 409.
        // (Alice est aussi opératrice : le garde dernier owner prime.)
        let (status, _, _) = request(
            &fixture.app,
            "DELETE",
            "/tenants/tenant-a/members/alice",
            &new_cookie,
            Some(&csrf),
            "",
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);

        // Bob devient propriétaire, Alice bascule sur A, puis son
        // adhésion A est retirée pendant la session.
        let (status, _, _) = request(
            &fixture.app,
            "PUT",
            "/tenants/tenant-a/members/bob",
            &new_cookie,
            Some(&csrf),
            r#"{"scopes":["read","hitl"],"is_owner":true}"#,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, headers, _) = request(
            &fixture.app,
            "POST",
            "/auth/session/dossier",
            &new_cookie,
            Some(&csrf),
            r#"{"tenant_id":"tenant-a"}"#,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let alice_cookie = headers
            .get(header::SET_COOKIE)
            .and_then(|value| value.to_str().ok())
            .expect("cookie")
            .split(';')
            .next()
            .expect("pair")
            .to_owned();
        let (_, _, _) = me(&fixture, &alice_cookie).await;
        // Bob retire Alice de A.
        let (_, _, bob_csrf) = me(&fixture, &bob_cookie).await;
        let (status, _, _) = request(
            &fixture.app,
            "DELETE",
            "/tenants/tenant-a/members/alice",
            &bob_cookie,
            Some(&bob_csrf),
            "",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        // Requête métier suivante : refus explicite, pas de bascule.
        let (status, _, value) = request(
            &fixture.app,
            "GET",
            "/tenants/tenant-a/settings",
            &alice_cookie,
            None,
            "",
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(value["error"]
            .as_str()
            .unwrap_or_default()
            .contains("retirée"));
        // /me expose l'état et les dossiers restants ; bascule OK.
        let (status, value, alice_csrf) = me(&fixture, &alice_cookie).await;
        assert_eq!(status, StatusCode::OK, "{value}");
        assert_eq!(value["active_dossier_removed"], true);
        assert!(value["dossiers"]
            .as_array()
            .is_some_and(|dossiers| dossiers.iter().all(|d| d["id"] != "tenant-a")));
        let _ = alice_csrf;
        let (status, _, _) = request(
            &fixture.app,
            "POST",
            "/auth/session/dossier",
            &alice_cookie,
            Some(&alice_csrf),
            r#"{"tenant_id":"tenant-b"}"#,
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        // Identité désactivée : toutes les adhésions inertes.
        sqlx::query("UPDATE browser_identities SET disabled_at = $1 WHERE id = 'bob'")
            .bind(now)
            .execute(&fixture.pool)
            .await
            .expect("disable");
        let (status, _, _) = request(&fixture.app, "GET", "/me", &bob_cookie, None, "").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        let _ = std::fs::remove_file(&fixture.db_path);
    }

    #[tokio::test]
    async fn enrollment_without_membership_and_demo_switch_refused() {
        let fixture = fixture().await;
        // Enrôlement opérateur sans ligne d'adhésion : première
        // requête crée l'adhésion propriétaire, sans doublon.
        identity(
            &fixture,
            "carol",
            "tenant-a",
            "carol@cabinet.example",
            "read,settings",
        )
        .await;
        let cookie = session(&fixture, "carol", None).await;
        for _ in 0..2 {
            let (status, value, _) = me(&fixture, &cookie).await;
            assert_eq!(status, StatusCode::OK, "{value}");
            assert_eq!(value["tenant_id"], "tenant-a");
            assert_eq!(value["scopes"], json!(["read", "settings"]));
            assert_eq!(value["dossiers"][0]["is_owner"], true);
        }
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM tenant_memberships WHERE identity_id = 'carol'",
        )
        .fetch_one(&fixture.pool)
        .await
        .expect("count");
        assert_eq!(count, 1);

        // Session démo : bascule refusée 403, dossier inchangé.
        let now = unix_timestamp().expect("now");
        sqlx::query(
            "INSERT INTO browser_identities \
             (id, issuer, subject, tenant_id, actor_id, display_email, scopes, \
              disabled_at, created_at, updated_at) \
             VALUES ('demo-1', 'ohada-demo', 'demo-1', 'tenant-b', 'demo', NULL, \
                     'read', NULL, $1, $1)",
        )
        .bind(now)
        .execute(&fixture.pool)
        .await
        .expect("demo identity");
        let demo_session = session(&fixture, "demo-1", Some("tenant-b")).await;
        let demo_cookie =
            demo_session.replace("__Host-ohada_session=", "__Host-ohada_demo_session=");
        let (status, value, csrf) = me(&fixture, &demo_cookie).await;
        assert_eq!(status, StatusCode::OK, "{value}");
        assert_eq!(value["auth_method"], "demo_session");
        let (status, _, _) = request(
            &fixture.app,
            "POST",
            "/auth/session/dossier",
            &demo_cookie,
            Some(&csrf),
            r#"{"tenant_id":"tenant-a"}"#,
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let _ = std::fs::remove_file(&fixture.db_path);
    }
}
