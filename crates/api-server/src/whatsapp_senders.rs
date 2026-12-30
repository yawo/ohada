//! Réglages des expéditeurs WhatsApp (#234) : enregistrement des
//! numéros, appairage à un dossier ou source connue (dossier par
//! défaut), changement de dossier, retrait.
//!
//! Routes globales `/settings/whatsapp-senders*`, scope
//! `settings` (ou `admin`), session démo refusée. Un dossier visé
//! doit exister et être accessible à l'appelant (dossier actif,
//! adhésion cabinet ou opérateur cabinet) ; la liste ne montre
//! que les lignes des dossiers accessibles, sources connues
//! comprises quand le dossier par défaut est accessible.
//! Ajouts, changements et retraits sont audités avec le numéro
//! masqué : le numéro complet ne vit que dans la table et dans
//! l'audit de la pièce reçue.

use crate::ingestion::now_iso;
use crate::{
    authenticate, bad_request, conflict, write_audit_for_tenant, ApiError, ApiScope, AppState,
    AuthKind, TenantPrincipal,
};
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::Row;
use uuid::Uuid;

fn forbidden() -> ApiError {
    ApiError::new(
        StatusCode::FORBIDDEN,
        "dossier non accessible pour cet expéditeur WhatsApp",
    )
}

fn not_found() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "expéditeur WhatsApp introuvable")
}

/// Numéro masqué pour l'audit : 4 derniers chiffres.
fn masked(phone: &str) -> String {
    let digits: String = phone.chars().filter(char::is_ascii_digit).collect();
    if digits.len() >= 4 {
        format!("***{}", &digits[digits.len() - 4..])
    } else {
        "***".to_owned()
    }
}

/// E.164 strict pour l'enregistrement : `+`, premier chiffre non
/// nul, 8 à 15 chiffres. Espaces, points et tirets tolérés à la
/// saisie, jamais stockés.
fn normalize_phone(value: &str) -> Option<String> {
    let cleaned: String = value
        .chars()
        .filter(|c| !matches!(c, ' ' | '.' | '-' | '(' | ')'))
        .collect();
    let digits = cleaned.strip_prefix('+')?;
    if (8..=15).contains(&digits.len())
        && !digits.starts_with('0')
        && digits.bytes().all(|byte| byte.is_ascii_digit())
    {
        Some(cleaned)
    } else {
        None
    }
}

fn validate_label(value: &str) -> Result<String, ApiError> {
    let label = value.trim();
    if label.chars().count() > 80 {
        return Err(bad_request("libellé trop long (80 caractères maximum)"));
    }
    Ok(label.to_owned())
}

/// L'appelant peut-il administrer les expéditeurs de ce dossier ?
/// `None` = source connue : dossier par défaut configuré, ou
/// aucun défaut configuré (pré-enregistrement avant activation).
fn can_access(state: &AppState, principal: &TenantPrincipal, tenant_id: Option<&str>) -> bool {
    if principal.cabinet_operator {
        return true;
    }
    let target = match tenant_id {
        Some(tenant_id) => Some(tenant_id),
        None => state.whatsapp_meta.default_tenant_id(),
    };
    match target {
        None => true,
        Some(target) => {
            principal.tenant_id == target
                || principal
                    .dossiers
                    .iter()
                    .any(|dossier| dossier.id == target)
        }
    }
}

async fn authorize(state: &AppState, headers: &HeaderMap) -> Result<TenantPrincipal, ApiError> {
    let principal = authenticate(headers, state, ApiScope::Settings).await?;
    if principal.auth_kind == AuthKind::DemoSession {
        return Err(forbidden());
    }
    Ok(principal)
}

async fn require_tenant(
    state: &AppState,
    principal: &TenantPrincipal,
    tenant_id: Option<&str>,
) -> Result<(), ApiError> {
    if let Some(tenant_id) = tenant_id {
        let exists: Option<String> = sqlx::query_scalar("SELECT id FROM tenants WHERE id = $1")
            .bind(tenant_id)
            .fetch_optional(&state.pool)
            .await?;
        if exists.is_none() {
            return Err(ApiError::new(StatusCode::NOT_FOUND, "dossier introuvable"));
        }
    }
    if !can_access(state, principal, tenant_id) {
        return Err(forbidden());
    }
    Ok(())
}

struct Sender {
    id: String,
    phone: String,
    label: String,
    tenant_id: Option<String>,
    tenant_name: Option<String>,
    created_at: String,
    created_by: String,
}

impl Sender {
    fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "phone": self.phone,
            "label": self.label,
            "tenant_id": self.tenant_id,
            "tenant_name": self.tenant_name,
            "created_at": self.created_at,
            "created_by": self.created_by,
        })
    }
}

fn sender_from_row(row: &sqlx::any::AnyRow) -> Result<Sender, ApiError> {
    Ok(Sender {
        id: row.try_get("id")?,
        phone: row.try_get("phone_e164")?,
        label: row.try_get("label")?,
        tenant_id: row.try_get("tenant_id")?,
        tenant_name: row.try_get("tenant_name")?,
        created_at: row.try_get("created_at")?,
        created_by: row.try_get("created_by")?,
    })
}

const SENDER_SELECT: &str = "SELECT s.id, s.phone_e164, s.label, s.tenant_id, \
     t.name AS tenant_name, s.created_at, s.created_by \
     FROM whatsapp_senders s LEFT JOIN tenants t ON t.id = s.tenant_id";

async fn load_sender(state: &AppState, id: &str) -> Result<Option<Sender>, ApiError> {
    let row = sqlx::query(&format!(
        "{SENDER_SELECT} WHERE s.id = $1 AND s.revoked_at IS NULL"
    ))
    .bind(id)
    .fetch_optional(&state.pool)
    .await?;
    row.as_ref().map(sender_from_row).transpose()
}

/// `GET /settings/whatsapp-senders` : lignes actives accessibles.
pub(crate) async fn list_senders(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let principal = authorize(&state, &headers).await?;
    let rows = sqlx::query(&format!(
        "{SENDER_SELECT} WHERE s.revoked_at IS NULL ORDER BY s.label, s.phone_e164"
    ))
    .fetch_all(&state.pool)
    .await?;
    let mut senders = Vec::new();
    for row in &rows {
        let sender = sender_from_row(row)?;
        if can_access(&state, &principal, sender.tenant_id.as_deref()) {
            senders.push(sender.to_json());
        }
    }
    Ok(Json(json!({
        "senders": senders,
        "default_tenant_id": state.whatsapp_meta.default_tenant_id(),
    })))
}

#[derive(Deserialize)]
pub(crate) struct CreateSenderRequest {
    phone: String,
    #[serde(default)]
    label: String,
    #[serde(default)]
    tenant_id: Option<String>,
}

/// `POST /settings/whatsapp-senders` : enregistrement, appairé
/// ou source connue. Doublon actif = `409` clair, contrainte en
/// base en filet (course entre deux ajouts).
pub(crate) async fn create_sender(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<CreateSenderRequest>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let principal = authorize(&state, &headers).await?;
    let phone = normalize_phone(&request.phone).ok_or_else(|| {
        bad_request("numéro invalide : format E.164 attendu, par exemple +22890000000")
    })?;
    let label = validate_label(&request.label)?;
    let tenant_id = request
        .tenant_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    require_tenant(&state, &principal, tenant_id).await?;
    let existing: Option<String> = sqlx::query_scalar(
        "SELECT id FROM whatsapp_senders WHERE phone_e164 = $1 AND revoked_at IS NULL",
    )
    .bind(&phone)
    .fetch_optional(&state.pool)
    .await?;
    if existing.is_some() {
        return Err(conflict(
            "ce numéro est déjà enregistré : un numéro ne peut être appairé qu'à un seul dossier",
        ));
    }
    let id = Uuid::new_v4().to_string();
    let mut tx = state.pool.begin().await?;
    let inserted = sqlx::query(
        "INSERT INTO whatsapp_senders \
         (id, tenant_id, phone_e164, label, created_at, created_by, revoked_at) \
         VALUES ($1, $2, $3, $4, $5, $6, NULL)",
    )
    .bind(&id)
    .bind(tenant_id)
    .bind(&phone)
    .bind(&label)
    .bind(now_iso())
    .bind(&principal.actor_id)
    .execute(&mut *tx)
    .await;
    if let Err(error) = inserted {
        let text = error.to_string().to_lowercase();
        if text.contains("unique") || text.contains("uq_whatsapp_senders") {
            return Err(conflict(
                "ce numéro est déjà enregistré : un numéro ne peut être appairé qu'à un seul dossier",
            ));
        }
        return Err(ApiError::from(error));
    }
    write_audit_for_tenant(
        &mut tx,
        tenant_id.unwrap_or(&principal.tenant_id),
        &principal.actor_id,
        "WHATSAPP_SENDER_REGISTERED",
        "WHATSAPP_SENDER",
        &id,
        json!({ "sender_masked": masked(&phone), "tenant_id": tenant_id }),
    )
    .await?;
    tx.commit().await?;
    let sender = load_sender(&state, &id)
        .await?
        .ok_or_else(ApiError::internal)?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "sender": sender.to_json() })),
    ))
}

/// `PATCH /settings/whatsapp-senders/:id` : change le dossier
/// (`tenant_id` chaîne) ou le retire (`tenant_id: null`, retour
/// source connue). Le routage des envois suivants suit, sans
/// redéploiement.
pub(crate) async fn patch_sender(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let principal = authorize(&state, &headers).await?;
    let Some(field) = body.get("tenant_id") else {
        return Err(bad_request("tenant_id requis (dossier ou null)"));
    };
    let tenant_id = match field {
        Value::Null => None,
        Value::String(value) if !value.trim().is_empty() => Some(value.trim()),
        _ => return Err(bad_request("tenant_id invalide (dossier ou null)")),
    };
    let current = load_sender(&state, &id).await?.ok_or_else(not_found)?;
    if !can_access(&state, &principal, current.tenant_id.as_deref()) {
        return Err(forbidden());
    }
    require_tenant(&state, &principal, tenant_id).await?;
    let mut tx = state.pool.begin().await?;
    let updated = sqlx::query(
        "UPDATE whatsapp_senders SET tenant_id = $1 \
         WHERE id = $2 AND revoked_at IS NULL",
    )
    .bind(tenant_id)
    .bind(&id)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() != 1 {
        return Err(not_found());
    }
    write_audit_for_tenant(
        &mut tx,
        tenant_id.unwrap_or(&principal.tenant_id),
        &principal.actor_id,
        "WHATSAPP_SENDER_REPAIRED",
        "WHATSAPP_SENDER",
        &id,
        json!({
            "sender_masked": masked(&current.phone),
            "from_tenant_id": current.tenant_id,
            "to_tenant_id": tenant_id,
        }),
    )
    .await?;
    tx.commit().await?;
    let sender = load_sender(&state, &id)
        .await?
        .ok_or_else(ApiError::internal)?;
    Ok(Json(json!({ "sender": sender.to_json() })))
}

/// `DELETE /settings/whatsapp-senders/:id` : retrait (révocation,
/// historique conservé). Les envois suivants sont refusés.
pub(crate) async fn delete_sender(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let principal = authorize(&state, &headers).await?;
    let current = load_sender(&state, &id).await?.ok_or_else(not_found)?;
    if !can_access(&state, &principal, current.tenant_id.as_deref()) {
        return Err(forbidden());
    }
    let mut tx = state.pool.begin().await?;
    let updated = sqlx::query(
        "UPDATE whatsapp_senders SET revoked_at = $1 \
         WHERE id = $2 AND revoked_at IS NULL",
    )
    .bind(now_iso())
    .bind(&id)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() != 1 {
        return Err(not_found());
    }
    write_audit_for_tenant(
        &mut tx,
        current.tenant_id.as_deref().unwrap_or(&principal.tenant_id),
        &principal.actor_id,
        "WHATSAPP_SENDER_REVOKED",
        "WHATSAPP_SENDER",
        &id,
        json!({
            "sender_masked": masked(&current.phone),
            "tenant_id": current.tenant_id,
        }),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(json!({ "status": "revoked", "id": id })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phone_normalization_strict_e164() {
        assert_eq!(
            normalize_phone("+22890000000").as_deref(),
            Some("+22890000000")
        );
        assert_eq!(
            normalize_phone("+228 90 00 00 00").as_deref(),
            Some("+22890000000")
        );
        assert_eq!(
            normalize_phone("+33 6 12 34 56 78").as_deref(),
            Some("+33612345678")
        );
        for invalid in [
            "",
            "22890000000",
            "+1234567",
            "+022890000000",
            "+2289000000000000",
            "+2289000000a",
            "pas-un-numero",
        ] {
            assert_eq!(normalize_phone(invalid), None, "{invalid}");
        }
        assert_eq!(masked("+22890001234"), "***1234");
    }
}
