//! Fichiers et reglages (#45) : `GET /tenants/{id}/documents/{doc_id}/file`,
//! `GET /me`, `GET /tenants/{id}/settings` et `PATCH /tenants/{id}/settings`.
//!
//! Securite fichier : le chemin servi n'est jamais construit a partir d'une
//! entree utilisateur. Il est derive du `sha256` enregistre en base, valide
//! comme 64 caracteres hexadecimaux minuscules, puis resolu sous
//! `STORAGE_DIR/<tenant>/<sha256>` ; le chemin canonique doit rester sous le
//! repertoire du tenant, sinon 404. Le contenu relu est verifie contre le
//! `sha256` enregistre (corruption -> 500) et servi avec le `mime_type`
//! enregistre. Aucun `unwrap()` / `expect()` dans ce module.
//!
//! Reglages : seuils (0001/0007) et identité fiscale du dossier
//! (#197, migration 0033 : `vat_liable` nullable déclaré par le
//! cabinet — NULL = non déclarée, jamais déduit —, date, NIF,
//! adresse légale, note). `PATCH` (scope settings) ne modifie que
//! les champs fournis ; seuils audités `SETTINGS_UPDATE`, identité
//! fiscale auditée `TENANT_FISCAL_IDENTITY_UPDATED` avant/après.

use crate::{
    authenticate, authenticate_allow_removed_active, bad_request, require_tenant_path,
    write_audit_for_tenant, ApiError, ApiScope, AppState,
};
use axum::{
    extract::{Path, State},
    http::{header, HeaderMap, StatusCode},
    response::IntoResponse,
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::Row;
use std::path::PathBuf;

/// Un sha256 valide : exactement 64 caracteres hexadecimaux minuscules.
/// Toute autre valeur (dont `..` ou `/`) est refusee avant tout acces disque.
fn is_valid_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Repertoire de stockage : celui configure sur l'etat, sinon celui de la
/// pile d'ingestion. `None` quand le stockage n'est pas configure du tout.
fn resolve_storage_dir(state: &AppState) -> Option<PathBuf> {
    state.storage_dir().or_else(|| {
        state
            .ingestion()
            .map(|ingestion| ingestion.storage_dir.clone())
    })
}

/// `GET /me` : acteur courant et tenant(s) resolus depuis le jeton.
/// N'importe quel scope valide suffit (lecture seule).
pub(crate) async fn get_me(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate_allow_removed_active(&headers, &state, ApiScope::Read).await?;
    // #197 : situation TVA déclarée et NIF du dossier pour les
    // bandeaux (NULL = non déclarée, jamais assimilée à false).
    let fiscal = sqlx::query("SELECT vat_liable, tax_id FROM tenants WHERE id = $1")
        .bind(&principal.tenant_id)
        .fetch_optional(&state.pool)
        .await?;
    let (vat_liable, tax_id) = match &fiscal {
        Some(row) => (
            row.try_get::<Option<i32>, _>("vat_liable")?
                .map(|value| value != 0),
            row.try_get::<Option<String>, _>("tax_id")?,
        ),
        None => (None, None),
    };
    Ok(Json(json!({
        "vat_liable": vat_liable,
        "vat_liable_label": crate::fiscal_identity::vat_liable_label(vat_liable),
        "tax_id": tax_id,
        "actor": principal.actor_id,
        "tenant_id": principal.tenant_id,
        "tenants": if principal.dossiers.is_empty() {
            vec![principal.tenant_id.clone()]
        } else {
            principal.dossiers.iter().map(|dossier| dossier.id.clone()).collect::<Vec<_>>()
        },
        // #204 : adhésions actives et état du dossier actif.
        "dossiers": principal.dossiers.iter().map(|dossier| dossier.to_json()).collect::<Vec<_>>(),
        "cabinet_operator": principal.cabinet_operator,
        "active_dossier_removed": principal.active_dossier_removed,
        "scopes": principal.scopes.iter().map(|scope| scope.as_str()).collect::<Vec<_>>(),
        "auth_method": match principal.auth_kind {
            crate::AuthKind::Bearer => "bearer",
            crate::AuthKind::BrowserSession => "browser_session",
            crate::AuthKind::DemoSession => "demo_session",
        },
        // #221 : bouton Copilot actif seulement si la route peut
        // répondre (flag ouvert et client exploitable).
        "copilot_enabled": state.copilot_config().is_configured(),
        "csrf_token": principal.csrf_token,
        "session_expires_at": principal.session_expires_at,
    })))
}

/// `GET /tenants/{id}/documents/{doc_id}/file` : sert le fichier uploade
/// (proxy same-origin depuis `STORAGE_DIR`, pas d'URL presignee).
/// Scope read, tenant du chemin = tenant du jeton (403 sinon).
pub(crate) async fn get_document_file(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, document_id)): Path<(String, String)>,
) -> Result<impl IntoResponse, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    require_tenant_path(&principal, &tenant_id)?;
    // #164 : la session démo est en lecture d'écran uniquement,
    // aucun téléchargement de pièce.
    if principal.auth_kind == crate::AuthKind::DemoSession {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "downloads are not available in demo session",
        ));
    }
    let row = sqlx::query(
        "SELECT storage_uri, sha256, mime_type FROM source_documents \
         WHERE tenant_id = $1 AND id = $2",
    )
    .bind(&tenant_id)
    .bind(&document_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "document not found"))?;
    let sha256: String = row.try_get("sha256")?;
    let mime_type: String = row.try_get("mime_type")?;
    if !is_valid_sha256(&sha256) {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "document not found"));
    }
    let storage_dir = resolve_storage_dir(&state).ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "document storage not configured",
        )
    })?;
    let tenant_dir = storage_dir.join(&tenant_id);
    let path = tenant_dir.join(&sha256);
    let canonical = tokio::fs::canonicalize(&path)
        .await
        .map_err(|_| ApiError::new(StatusCode::NOT_FOUND, "document file not found"))?;
    let canonical_tenant_dir = tokio::fs::canonicalize(&tenant_dir)
        .await
        .map_err(|_| ApiError::new(StatusCode::NOT_FOUND, "document file not found"))?;
    if !canonical.starts_with(&canonical_tenant_dir) {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "document not found"));
    }
    let bytes = tokio::fs::read(&canonical)
        .await
        .map_err(|_| ApiError::new(StatusCode::NOT_FOUND, "document file not found"))?;
    if crate::ingestion::sha256_hex(&bytes) != sha256 {
        return Err(ApiError::internal());
    }
    Ok(([(header::CONTENT_TYPE, mime_type)], bytes))
}

/// Identité fiscale déclarée du dossier (#197).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct FiscalIdentity {
    pub vat_liable: Option<bool>,
    pub vat_liable_since: Option<String>,
    pub tax_id: Option<String>,
    pub legal_address: Option<String>,
    pub vat_liable_note: Option<String>,
}

impl FiscalIdentity {
    pub(crate) fn to_json(&self) -> Value {
        json!({
            "vat_liable": self.vat_liable,
            "vat_liable_since": self.vat_liable_since,
            "tax_id": self.tax_id,
            "legal_address": self.legal_address,
            "vat_liable_note": self.vat_liable_note,
        })
    }
}

#[allow(clippy::too_many_arguments)]
fn settings_json(
    wave_enabled: bool,
    wave_configured: bool,
    tenant_id: &str,
    country_code: &str,
    hitl_amount_threshold_xof: i64,
    hitl_confidence_threshold_bp: i32,
    reconciliation_date_window_days: i32,
    country_pack_id: Option<&str>,
    accounting_regime: &str,
    country_pack_effective_from: Option<&str>,
    expert_confirmation_status: &str,
    fiscal: &FiscalIdentity,
) -> Value {
    json!({
        "tenant_id": tenant_id,
        "country_code": country_code,
        "country_pack_id": country_pack_id,
        "accounting_regime": accounting_regime,
        "country_pack_effective_from": country_pack_effective_from,
        "expert_confirmation_status": expert_confirmation_status,
        "hitl_amount_threshold_xof": hitl_amount_threshold_xof.to_string(),
        "hitl_confidence_threshold_bp": hitl_confidence_threshold_bp,
        "reconciliation_date_window_days": reconciliation_date_window_days,
        // #174 : état du flag Wave pour les écrans (aucune clé, aucun
        // hôte) — synchro active seulement si les deux sont vrais.
        "wave_enabled": wave_enabled,
        "wave_configured": wave_configured,
        // #197 : identité fiscale déclarée (NULL = non déclarée).
        "vat_liable": fiscal.vat_liable,
        "vat_liable_label": crate::fiscal_identity::vat_liable_label(fiscal.vat_liable),
        "vat_liable_since": fiscal.vat_liable_since,
        "tax_id": fiscal.tax_id,
        "legal_address": fiscal.legal_address,
        "vat_liable_note": fiscal.vat_liable_note,
    })
}

async fn load_settings(
    state: &AppState,
    tenant_id: &str,
) -> Result<
    Option<(
        String,
        i64,
        i32,
        i32,
        Option<String>,
        String,
        Option<String>,
        String,
        FiscalIdentity,
    )>,
    ApiError,
> {
    let row = sqlx::query(
        "SELECT country_code, hitl_amount_threshold_xof, hitl_confidence_threshold_bp, \
         reconciliation_date_window_days, country_pack_id, accounting_regime, \
         country_pack_effective_from, expert_confirmation_status, \
         vat_liable, vat_liable_since, tax_id, legal_address, vat_liable_note \
         FROM tenants WHERE id = $1",
    )
    .bind(tenant_id)
    .fetch_optional(&state.pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    Ok(Some((
        row.try_get("country_code")?,
        row.try_get("hitl_amount_threshold_xof")?,
        row.try_get("hitl_confidence_threshold_bp")?,
        row.try_get("reconciliation_date_window_days")?,
        row.try_get("country_pack_id")?,
        row.try_get("accounting_regime")?,
        row.try_get("country_pack_effective_from")?,
        row.try_get("expert_confirmation_status")?,
        FiscalIdentity {
            vat_liable: row
                .try_get::<Option<i32>, _>("vat_liable")?
                .map(|value| value != 0),
            vat_liable_since: row.try_get("vat_liable_since")?,
            tax_id: row.try_get("tax_id")?,
            legal_address: row.try_get("legal_address")?,
            vat_liable_note: row.try_get("vat_liable_note")?,
        },
    )))
}

/// `GET /tenants/{id}/settings` : reglages du tenant. Scope read, 403
/// inter-tenants, 404 si le tenant n'existe pas.
pub(crate) async fn get_tenant_settings(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(tenant_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let Some((
        country_code,
        amount,
        confidence,
        window,
        pack_id,
        regime,
        effective_from,
        expert_status,
        fiscal,
    )) = load_settings(&state, &tenant_id).await?
    else {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "tenant not found"));
    };
    Ok(Json(settings_json(
        state.wave_config().enabled,
        state.wave_config().is_configured(),
        &tenant_id,
        &country_code,
        amount,
        confidence,
        window,
        pack_id.as_deref(),
        &regime,
        effective_from.as_deref(),
        &expert_status,
        &fiscal,
    )))
}

fn double_option<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Ok(Some(Option::<T>::deserialize(deserializer)?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PatchTenantSettingsRequest {
    #[serde(default, deserialize_with = "crate::de_xof_opt")]
    hitl_amount_threshold_xof: Option<i64>,
    #[serde(default)]
    hitl_confidence_threshold_bp: Option<i32>,
    #[serde(default)]
    reconciliation_date_window_days: Option<i32>,
    // #197 : `Some(None)` = effacer / revenir « non déclarée »,
    // `None` = champ absent, inchangé (PATCH partiel).
    #[serde(default, deserialize_with = "double_option")]
    vat_liable: Option<Option<bool>>,
    #[serde(default, deserialize_with = "double_option")]
    vat_liable_since: Option<Option<String>>,
    #[serde(default, deserialize_with = "double_option")]
    tax_id: Option<Option<String>>,
    #[serde(default, deserialize_with = "double_option")]
    legal_address: Option<Option<String>>,
    #[serde(default, deserialize_with = "double_option")]
    vat_liable_note: Option<Option<String>>,
}

/// `PATCH /tenants/{id}/settings` (scope settings, admin Bearer
/// inclus ; une session navigateur n'y accède que si le droit
/// settings lui a été explicitement attribué, #163) : met a jour les seuils
/// fournis uniquement (entiers uniquement, `0` desactive le seuil de
/// montant). Chaque changement reel est ecrit dans `audit_log`.
pub(crate) async fn patch_tenant_settings(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(tenant_id): Path<String>,
    Json(request): Json<PatchTenantSettingsRequest>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Settings).await?;
    require_tenant_path(&principal, &tenant_id)?;
    if request.hitl_amount_threshold_xof.is_none()
        && request.hitl_confidence_threshold_bp.is_none()
        && request.reconciliation_date_window_days.is_none()
        && request.vat_liable.is_none()
        && request.vat_liable_since.is_none()
        && request.tax_id.is_none()
        && request.legal_address.is_none()
        && request.vat_liable_note.is_none()
    {
        return Err(bad_request("no settings field to update"));
    }
    // Date d'assujettissement présente mais invalide : refus
    // explicite, jamais traitée comme absente (#197).
    let vat_liable_since = match &request.vat_liable_since {
        Some(value) => {
            let cleaned = crate::fiscal_identity::clean_optional_text(value.clone());
            if let Some(date) = &cleaned {
                if !crate::fiscal_identity::valid_calendar_date(date) {
                    return Err(bad_request(
                        "vat_liable_since must be a valid YYYY-MM-DD date",
                    ));
                }
            }
            Some(cleaned)
        }
        None => None,
    };
    if let Some(amount) = request.hitl_amount_threshold_xof {
        if amount < 0 {
            return Err(bad_request("hitl_amount_threshold_xof must be >= 0"));
        }
    }
    if let Some(confidence) = request.hitl_confidence_threshold_bp {
        if !(0..=10_000).contains(&confidence) {
            return Err(bad_request(
                "hitl_confidence_threshold_bp must be between 0 and 10000",
            ));
        }
    }
    if let Some(window) = request.reconciliation_date_window_days {
        if !(0..=365).contains(&window) {
            return Err(bad_request(
                "reconciliation_date_window_days must be between 0 and 365",
            ));
        }
    }
    let Some((
        country_code,
        current_amount,
        current_confidence,
        current_window,
        pack_id,
        regime,
        effective_from,
        expert_status,
        current_fiscal,
    )) = load_settings(&state, &tenant_id).await?
    else {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "tenant not found"));
    };
    let amount = request.hitl_amount_threshold_xof.unwrap_or(current_amount);
    let confidence = request
        .hitl_confidence_threshold_bp
        .unwrap_or(current_confidence);
    let window = request
        .reconciliation_date_window_days
        .unwrap_or(current_window);
    let mut changes = serde_json::Map::new();
    if amount != current_amount {
        changes.insert(
            "hitl_amount_threshold_xof".to_owned(),
            json!({ "from": current_amount.to_string(), "to": amount.to_string() }),
        );
    }
    if confidence != current_confidence {
        changes.insert(
            "hitl_confidence_threshold_bp".to_owned(),
            json!({ "from": current_confidence, "to": confidence }),
        );
    }
    if window != current_window {
        changes.insert(
            "reconciliation_date_window_days".to_owned(),
            json!({ "from": current_window, "to": window }),
        );
    }
    // Identité fiscale après PATCH partiel : seuls les champs
    // fournis changent, les autres gardent la valeur cabinet.
    let mut fiscal = current_fiscal.clone();
    if let Some(vat_liable) = request.vat_liable {
        fiscal.vat_liable = vat_liable;
    }
    if let Some(since) = vat_liable_since {
        fiscal.vat_liable_since = since;
    }
    if let Some(tax_id) = request.tax_id {
        fiscal.tax_id = crate::fiscal_identity::clean_optional_text(tax_id);
    }
    if let Some(legal_address) = request.legal_address {
        fiscal.legal_address = crate::fiscal_identity::clean_optional_text(legal_address);
    }
    if let Some(note) = request.vat_liable_note {
        fiscal.vat_liable_note = crate::fiscal_identity::clean_optional_text(note);
    }
    let mut tx = state.pool.begin().await?;
    sqlx::query(
        "UPDATE tenants SET hitl_amount_threshold_xof = $1, \
         hitl_confidence_threshold_bp = $2, reconciliation_date_window_days = $3, \
         vat_liable = $4, vat_liable_since = $5, tax_id = $6, \
         legal_address = $7, vat_liable_note = $8 \
         WHERE id = $9",
    )
    .bind(amount)
    .bind(confidence)
    .bind(window)
    .bind(fiscal.vat_liable.map(i32::from))
    .bind(&fiscal.vat_liable_since)
    .bind(&fiscal.tax_id)
    .bind(&fiscal.legal_address)
    .bind(&fiscal.vat_liable_note)
    .bind(&tenant_id)
    .execute(&mut *tx)
    .await?;
    if !changes.is_empty() {
        write_audit_for_tenant(
            &mut tx,
            &tenant_id,
            &principal.actor_id,
            "SETTINGS_UPDATE",
            "TENANT",
            &tenant_id,
            json!({ "changes": changes }),
        )
        .await?;
    }
    if fiscal != current_fiscal {
        write_audit_for_tenant(
            &mut tx,
            &tenant_id,
            &principal.actor_id,
            "TENANT_FISCAL_IDENTITY_UPDATED",
            "TENANT",
            &tenant_id,
            json!({
                "before": current_fiscal.to_json(),
                "after": fiscal.to_json(),
            }),
        )
        .await?;
    }
    tx.commit().await?;
    Ok(Json(settings_json(
        state.wave_config().enabled,
        state.wave_config().is_configured(),
        &tenant_id,
        &country_code,
        amount,
        confidence,
        window,
        pack_id.as_deref(),
        &regime,
        effective_from.as_deref(),
        &expert_status,
        &fiscal,
    )))
}
