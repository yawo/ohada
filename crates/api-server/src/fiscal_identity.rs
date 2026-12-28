//! Identité fiscale du dossier et fiche tiers (#197).
//!
//! - `vat_liable` est déclaré par le cabinet, jamais déduit :
//!   NULL = « non déclarée », distinct de `false` (« non
//!   assujetti »). Le drapeau ne change aucun montant ; il ne
//!   produit que des motifs de revue et des bandeaux.
//! - La fiche tiers est la référence : l'ingestion réutilise un
//!   tiers existant (NIF exact, puis nom normalisé casse/accents/
//!   espaces), n'écrase jamais un champ saisi par le cabinet et
//!   propose en revue un NIF apporté par la pièce sans l'écrire.
//! - L'attestation de régularité sur la fiche (référence +
//!   expiration) est un contrôle de revue : expirée à la date de
//!   la pièce = avertissement, le taux de retenue ne change pas
//!   (le moteur `withholding` n'est pas touché).

use crate::{
    authenticate, bad_request, is_unique_violation, not_found, require_tenant_path, write_audit,
    ApiError, ApiScope, AppState,
};
use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::Row;
use uuid::Uuid;

// ---------------------------------------------------------------------------
// Normalisation et validation (pures, testées unitairement)
// ---------------------------------------------------------------------------

/// Nom normalisé pour le rapprochement tiers : minuscules, accents
/// repliés, espaces (dont insécables) réduits à un seul. La
/// ponctuation est conservée : seuls casse/accents/espaces sont
/// neutralisés (#197).
pub(crate) fn normalize_name(value: &str) -> String {
    let mut folded = String::with_capacity(value.len());
    for ch in value.chars() {
        for lower in ch.to_lowercase() {
            match lower {
                'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => folded.push('a'),
                'ç' | 'ć' | 'č' => folded.push('c'),
                'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => folded.push('e'),
                'ì' | 'í' | 'î' | 'ï' | 'ī' | 'ĭ' | 'į' | 'ı' => folded.push('i'),
                'ñ' | 'ń' | 'ň' => folded.push('n'),
                'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ŏ' | 'ő' => folded.push('o'),
                'ù' | 'ú' | 'û' | 'ü' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => folded.push('u'),
                'ý' | 'ÿ' => folded.push('y'),
                'æ' => folded.push_str("ae"),
                'œ' => folded.push_str("oe"),
                'ß' => folded.push_str("ss"),
                other => folded.push(other),
            }
        }
    }
    folded.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Date `YYYY-MM-DD` strictement calendaire (mois/jour réels,
/// bissextile comprise). Présente mais invalide = refus, jamais
/// traitée comme absente.
pub(crate) fn valid_calendar_date(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return false;
    }
    if !bytes
        .iter()
        .enumerate()
        .all(|(index, byte)| index == 4 || index == 7 || byte.is_ascii_digit())
    {
        return false;
    }
    let parse = |range: std::ops::Range<usize>| value[range].parse::<u32>().unwrap_or(0);
    let (year, month, day) = (parse(0..4), parse(5..7), parse(8..10));
    if year == 0 || !(1..=12).contains(&month) || day == 0 {
        return false;
    }
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let days_in_month = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        _ => 28,
    };
    day <= days_in_month
}

/// Texte nullable saisi par le cabinet : trimé, vide = effacé
/// (`None`). L'absence du champ reste distincte (PATCH partiel).
pub(crate) fn clean_optional_text(value: Option<String>) -> Option<String> {
    value
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty())
}

/// Libellé de la situation TVA déclarée du dossier.
pub(crate) fn vat_liable_label(vat_liable: Option<bool>) -> &'static str {
    match vat_liable {
        None => "non déclarée",
        Some(true) => "assujetti",
        Some(false) => "non assujetti",
    }
}

// ---------------------------------------------------------------------------
// Fiche tiers : lecture, résolution, divergences
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ThirdPartyFile {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub tax_id: Option<String>,
    pub is_resident: Option<bool>,
    pub withholding_subject: Option<bool>,
    pub attestation_ref: Option<String>,
    pub attestation_expiry: Option<String>,
}

impl ThirdPartyFile {
    pub(crate) fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "kind": self.kind,
            "name": self.name,
            "tax_id": self.tax_id,
            "is_resident": self.is_resident,
            "withholding_subject": self.withholding_subject,
            "attestation_ref": self.attestation_ref,
            "attestation_expiry": self.attestation_expiry,
        })
    }
}

fn file_from_row(row: &sqlx::any::AnyRow) -> Result<ThirdPartyFile, ApiError> {
    Ok(ThirdPartyFile {
        id: row.try_get("id")?,
        kind: row.try_get("kind")?,
        name: row.try_get("name")?,
        tax_id: row.try_get("tax_id")?,
        is_resident: row
            .try_get::<Option<i32>, _>("is_resident")?
            .map(|value| value != 0),
        withholding_subject: row
            .try_get::<Option<i32>, _>("withholding_subject")?
            .map(|value| value != 0),
        attestation_ref: row.try_get("attestation_ref")?,
        attestation_expiry: row.try_get("attestation_expiry")?,
    })
}

const FILE_COLUMNS: &str =
    "id, kind, name, tax_id, is_resident, withholding_subject, attestation_ref, attestation_expiry";

pub(crate) async fn load_third_parties<'e, E>(
    executor: E,
    tenant_id: &str,
    kind: Option<&str>,
) -> Result<Vec<ThirdPartyFile>, ApiError>
where
    E: sqlx::Executor<'e, Database = sqlx::Any>,
{
    let rows = match kind {
        Some(kind) => {
            sqlx::query(&format!(
                "SELECT {FILE_COLUMNS} FROM third_parties \
                 WHERE tenant_id = $1 AND kind = $2 ORDER BY name, id"
            ))
            .bind(tenant_id)
            .bind(kind)
            .fetch_all(executor)
            .await?
        }
        None => {
            sqlx::query(&format!(
                "SELECT {FILE_COLUMNS} FROM third_parties \
                 WHERE tenant_id = $1 ORDER BY name, id"
            ))
            .bind(tenant_id)
            .fetch_all(executor)
            .await?
        }
    };
    rows.iter().map(file_from_row).collect()
}

/// Résolution d'un tiers depuis les faits d'une pièce : NIF exact
/// d'abord, puis nom normalisé. Deux candidats = ambiguïté
/// explicite, l'ordre des lignes n'arbitre jamais.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ThirdPartyResolution {
    Unique(usize),
    Ambiguous(Vec<String>),
    None,
}

pub(crate) fn resolve_third_party(
    candidates: &[ThirdPartyFile],
    document_name: Option<&str>,
    document_tax_ids: &[String],
) -> ThirdPartyResolution {
    let by_tax_id: Vec<usize> = candidates
        .iter()
        .enumerate()
        .filter(|(_, candidate)| {
            candidate
                .tax_id
                .as_deref()
                .map(str::trim)
                .filter(|tax_id| !tax_id.is_empty())
                .is_some_and(|tax_id| {
                    document_tax_ids
                        .iter()
                        .any(|document| document.trim() == tax_id)
                })
        })
        .map(|(index, _)| index)
        .collect();
    let matched = if !by_tax_id.is_empty() {
        by_tax_id
    } else if let Some(name) = document_name.map(normalize_name).filter(|n| !n.is_empty()) {
        // Nom seul : fiches fournisseur uniquement. Une fiche
        // client homonyme n'est jamais rattachée sur le seul nom
        // (rôle différent) ; en revanche un NIF exact porté par
        // une fiche client désigne la même personne morale et est
        // réutilisé tel quel, sans changer son rôle ni ses champs
        // cabinet (audit #197).
        candidates
            .iter()
            .enumerate()
            .filter(|(_, candidate)| {
                candidate.kind == "SUPPLIER" && normalize_name(&candidate.name) == name
            })
            .map(|(index, _)| index)
            .collect()
    } else {
        Vec::new()
    };
    match matched.len() {
        0 => ThirdPartyResolution::None,
        1 => ThirdPartyResolution::Unique(matched[0]),
        _ => ThirdPartyResolution::Ambiguous(
            matched
                .iter()
                .map(|index| candidates[*index].id.clone())
                .collect(),
        ),
    }
}

/// Faits d'identité lus sur la pièce, comparés à la fiche.
#[derive(Clone, Debug, Default)]
pub(crate) struct DocumentIdentityFacts {
    pub name: Option<String>,
    pub tax_ids: Vec<String>,
    /// Résidence portée par la pièce quand elle l'expose
    /// (l'extraction v2 ne la porte pas : `None`, aucune
    /// divergence inventée).
    pub is_resident: Option<bool>,
    pub issue_date: String,
}

/// Divergence fiche/pièce à signaler en revue. `proposed_tax_id`
/// est un NIF de la pièce absent de la fiche : proposé, jamais
/// écrit en silence.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct FileDivergence {
    pub tax_id_mismatch: bool,
    pub proposed_tax_id: Option<String>,
    pub residence_mismatch: bool,
    pub attestation_expired: bool,
}

impl FileDivergence {
    pub(crate) fn to_json(&self, file: &ThirdPartyFile, facts: &DocumentIdentityFacts) -> Value {
        json!({
            "third_party_id": file.id,
            "file_tax_id": file.tax_id,
            "document_tax_ids": facts.tax_ids,
            "tax_id_mismatch": self.tax_id_mismatch,
            "proposed_tax_id": self.proposed_tax_id,
            "file_is_resident": file.is_resident,
            "document_is_resident": facts.is_resident,
            "residence_mismatch": self.residence_mismatch,
            "attestation_ref": file.attestation_ref,
            "attestation_expiry": file.attestation_expiry,
            "attestation_expired": self.attestation_expired,
            "document_date": facts.issue_date,
        })
    }
}

/// Compare la fiche (référence cabinet) aux faits de la pièce.
/// Ne modifie rien : ni la fiche, ni aucun taux.
pub(crate) fn file_divergence(
    file: &ThirdPartyFile,
    facts: &DocumentIdentityFacts,
) -> FileDivergence {
    let file_tax_id = file
        .tax_id
        .as_deref()
        .map(str::trim)
        .filter(|tax_id| !tax_id.is_empty());
    let document_tax_id = facts
        .tax_ids
        .iter()
        .map(|tax_id| tax_id.trim())
        .find(|tax_id| !tax_id.is_empty());
    let (tax_id_mismatch, proposed_tax_id) = match (file_tax_id, document_tax_id) {
        (Some(file_tax_id), Some(document_tax_id)) => (file_tax_id != document_tax_id, None),
        (None, Some(document_tax_id)) => (false, Some(document_tax_id.to_owned())),
        _ => (false, None),
    };
    FileDivergence {
        tax_id_mismatch,
        proposed_tax_id,
        residence_mismatch: matches!(
            (file.is_resident, facts.is_resident),
            (Some(file_resident), Some(document_resident)) if file_resident != document_resident
        ),
        attestation_expired: file.attestation_expiry.as_deref().is_some_and(|expiry| {
            valid_calendar_date(expiry)
                && valid_calendar_date(&facts.issue_date)
                && expiry < facts.issue_date.as_str()
        }),
    }
}

/// Motif TVA sur dossier non assujetti : seulement si le cabinet a
/// déclaré `vat_liable = false` et que la pièce porte de la TVA
/// (montant non nul). NULL (« non déclarée ») ne produit rien.
pub(crate) fn vat_on_non_liable_tenant(vat_liable: Option<bool>, total_vat_xof: i64) -> bool {
    vat_liable == Some(false) && total_vat_xof != 0
}

/// Situation TVA déclarée applicable à la date d'une pièce : la
/// date d'effet (`vat_liable_since`) borne la déclaration — une
/// pièce antérieure n'est jamais jugée rétroactivement sur une
/// situation déclarée à effet ultérieur (avant la date d'effet,
/// la situation est « non déclarée » pour cette pièce). Sans date
/// d'effet, la déclaration vaut pour toutes les pièces (état
/// antérieur à la saisie de la date). Date d'effet ou de pièce
/// illisible : aucune application devinée.
pub(crate) fn vat_liable_at(
    vat_liable: Option<bool>,
    vat_liable_since: Option<&str>,
    issue_date: &str,
) -> Option<bool> {
    match vat_liable_since.map(str::trim).filter(|d| !d.is_empty()) {
        None => vat_liable,
        Some(since) => {
            if valid_calendar_date(since) && valid_calendar_date(issue_date) && issue_date >= since
            {
                vat_liable
            } else {
                None
            }
        }
    }
}

/// Verrou de sérialisation des fiches tiers d'un dossier, pris en
/// début de transaction avant toute lecture-résolution-création :
/// `UPDATE` sur la ligne tenant (même patron que l'ingestion),
/// verrou de ligne PostgreSQL et verrou d'écriture SQLite. Deux
/// créations/ingestions concurrentes du même dossier se
/// sérialisent donc : la seconde relit la fiche de la première au
/// lieu d'en créer un doublon. L'index unique 0038 reste le
/// garde-fou base, y compris hors de ce chemin.
pub(crate) async fn lock_tenant_third_parties(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    tenant_id: &str,
) -> Result<(), ApiError> {
    sqlx::query("UPDATE tenants SET id = id WHERE id = $1")
        .bind(tenant_id)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// API tiers : liste, création, fiche (PATCH)
// ---------------------------------------------------------------------------

const KINDS: [&str; 3] = ["SUPPLIER", "CUSTOMER", "OTHER"];
pub(crate) const DEFAULT_LIMIT: i64 = 200;
pub(crate) const MAX_LIMIT: i64 = 500;

#[derive(Deserialize)]
pub(crate) struct ThirdPartiesQuery {
    kind: Option<String>,
    q: Option<String>,
    limit: Option<i64>,
}

/// `GET /tenants/{id}/third-parties?kind=&q=&limit=` (scope read,
/// tri par nom, limite explicite renvoyée). Recherche sur nom
/// normalisé (casse/accents/espaces) et NIF.
pub(crate) async fn list_third_parties(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(tenant_id): Path<String>,
    Query(query): Query<ThirdPartiesQuery>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    require_tenant_path(&principal, &tenant_id)?;
    if let Some(kind) = query.kind.as_deref() {
        if !KINDS.contains(&kind) {
            return Err(bad_request("kind must be SUPPLIER, CUSTOMER or OTHER"));
        }
    }
    let limit = query.limit.unwrap_or(DEFAULT_LIMIT);
    if !(1..=MAX_LIMIT).contains(&limit) {
        return Err(bad_request(format!(
            "limit must be between 1 and {MAX_LIMIT}"
        )));
    }
    let files = load_third_parties(&state.pool, &tenant_id, query.kind.as_deref()).await?;
    let needle = query
        .q
        .as_deref()
        .map(normalize_name)
        .filter(|q| !q.is_empty());
    let filtered: Vec<&ThirdPartyFile> = files
        .iter()
        .filter(|file| match &needle {
            None => true,
            Some(needle) => {
                normalize_name(&file.name).contains(needle.as_str())
                    || file
                        .tax_id
                        .as_deref()
                        .is_some_and(|tax_id| normalize_name(tax_id).contains(needle.as_str()))
            }
        })
        .collect();
    let total = filtered.len();
    let third_parties: Vec<Value> = filtered
        .into_iter()
        .take(usize::try_from(limit).unwrap_or(0))
        .map(ThirdPartyFile::to_json)
        .collect();
    Ok(Json(json!({
        "third_parties": third_parties,
        "limit": limit,
        "total": total,
    })))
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
pub(crate) struct ThirdPartyCreate {
    name: String,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    tax_id: Option<String>,
    #[serde(default)]
    is_resident: Option<bool>,
    #[serde(default)]
    withholding_subject: Option<bool>,
    #[serde(default)]
    attestation_ref: Option<String>,
    #[serde(default)]
    attestation_expiry: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ThirdPartyPatch {
    #[serde(default, deserialize_with = "double_option")]
    name: Option<Option<String>>,
    #[serde(default, deserialize_with = "double_option")]
    kind: Option<Option<String>>,
    #[serde(default, deserialize_with = "double_option")]
    tax_id: Option<Option<String>>,
    #[serde(default, deserialize_with = "double_option")]
    is_resident: Option<Option<bool>>,
    #[serde(default, deserialize_with = "double_option")]
    withholding_subject: Option<Option<bool>>,
    #[serde(default, deserialize_with = "double_option")]
    attestation_ref: Option<Option<String>>,
    #[serde(default, deserialize_with = "double_option")]
    attestation_expiry: Option<Option<String>>,
}

fn validate_kind(kind: &str) -> Result<String, ApiError> {
    if KINDS.contains(&kind) {
        Ok(kind.to_owned())
    } else {
        Err(bad_request("kind must be SUPPLIER, CUSTOMER or OTHER"))
    }
}

fn validate_expiry(value: Option<String>) -> Result<Option<String>, ApiError> {
    match clean_optional_text(value) {
        None => Ok(None),
        Some(date) if valid_calendar_date(&date) => Ok(Some(date)),
        Some(_) => Err(bad_request(
            "attestation_expiry must be a valid YYYY-MM-DD date",
        )),
    }
}

/// Un NIF déjà porté par un autre tiers du même dossier est refusé
/// en 409 en nommant le tiers en conflit. Comparaison après trim
/// des deux côtés (saisie et fiche stockée), comme l'index unique
/// 0038 qui reste la garde en base. Même NIF dans un autre
/// dossier : sans effet.
async fn refuse_duplicate_tax_id(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    tenant_id: &str,
    tax_id: Option<&str>,
    exclude_id: Option<&str>,
) -> Result<(), ApiError> {
    let Some(tax_id) = tax_id.map(str::trim).filter(|tax_id| !tax_id.is_empty()) else {
        return Ok(());
    };
    let rows = sqlx::query(
        "SELECT id, name FROM third_parties \
         WHERE tenant_id = $1 AND trim(tax_id) = $2 ORDER BY name, id",
    )
    .bind(tenant_id)
    .bind(tax_id)
    .fetch_all(&mut **tx)
    .await?;
    for row in &rows {
        let id: String = row.try_get("id")?;
        if Some(id.as_str()) == exclude_id {
            continue;
        }
        let name: String = row.try_get("name")?;
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            format!(
                "NIF {tax_id} déjà porté par le tiers « {name} » ({id}) de ce dossier : \
                 corrigez la fiche existante plutôt que d'en créer une seconde"
            ),
        ));
    }
    Ok(())
}

/// Violation de l'index unique 0038 (tenant, NIF) : 409 explicite,
/// jamais un 500. Le contrôle applicatif sous verrou nomme le
/// tiers en conflit dans le chemin normal ; ce repli couvre une
/// écriture concurrente hors verrou.
fn duplicate_tax_id_error(error: sqlx::Error, tax_id: Option<&str>) -> ApiError {
    if is_unique_violation(&error) {
        ApiError::new(
            StatusCode::CONFLICT,
            format!(
                "NIF {} déjà porté par un tiers de ce dossier : \
                 corrigez la fiche existante plutôt que d'en créer une seconde",
                tax_id.map(str::trim).unwrap_or_default()
            ),
        )
    } else {
        ApiError::from(error)
    }
}

/// `POST /tenants/{id}/third-parties` (scope hitl, audité).
/// Double soumission avec le même NIF : la seconde est refusée
/// en 409 nommant la première, aucun doublon créé.
pub(crate) async fn create_third_party(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(tenant_id): Path<String>,
    Json(request): Json<ThirdPartyCreate>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let name = request.name.trim().to_owned();
    if name.is_empty() {
        return Err(bad_request("name must not be empty"));
    }
    let kind = validate_kind(request.kind.as_deref().unwrap_or("SUPPLIER"))?;
    let tax_id = clean_optional_text(request.tax_id);
    let attestation_ref = clean_optional_text(request.attestation_ref);
    let attestation_expiry = validate_expiry(request.attestation_expiry)?;
    let mut tx = state.pool.begin().await?;
    lock_tenant_third_parties(&mut tx, &tenant_id).await?;
    refuse_duplicate_tax_id(&mut tx, &tenant_id, tax_id.as_deref(), None).await?;
    let file = ThirdPartyFile {
        id: Uuid::new_v4().to_string(),
        kind,
        name,
        tax_id,
        is_resident: request.is_resident,
        withholding_subject: request.withholding_subject,
        attestation_ref,
        attestation_expiry,
    };
    sqlx::query(
        "INSERT INTO third_parties \
         (id, tenant_id, kind, name, tax_id, is_resident, withholding_subject, \
          attestation_ref, attestation_expiry, created_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, CAST(CURRENT_TIMESTAMP AS TEXT))",
    )
    .bind(&file.id)
    .bind(&tenant_id)
    .bind(&file.kind)
    .bind(&file.name)
    .bind(&file.tax_id)
    .bind(file.is_resident.map(i32::from))
    .bind(file.withholding_subject.map(i32::from))
    .bind(&file.attestation_ref)
    .bind(&file.attestation_expiry)
    .execute(&mut *tx)
    .await
    .map_err(|error| duplicate_tax_id_error(error, file.tax_id.as_deref()))?;
    write_audit(
        &mut tx,
        &principal,
        "THIRD_PARTY_CREATED",
        "THIRD_PARTY",
        &file.id,
        json!({ "before": Value::Null, "after": file.to_json() }),
    )
    .await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(file.to_json())))
}

/// `PATCH /tenants/{id}/third-parties/{id}` (scope hitl) : fiche
/// complète, champs fournis uniquement (`null` = effacer / revenir
/// inconnu), audit `THIRD_PARTY_UPDATED` avant/après. Saisi par le
/// cabinet, jamais par l'IA.
pub(crate) async fn patch_third_party(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, third_party_id)): Path<(String, String)>,
    Json(request): Json<ThirdPartyPatch>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
    require_tenant_path(&principal, &tenant_id)?;
    if request.name.is_none()
        && request.kind.is_none()
        && request.tax_id.is_none()
        && request.is_resident.is_none()
        && request.withholding_subject.is_none()
        && request.attestation_ref.is_none()
        && request.attestation_expiry.is_none()
    {
        return Err(bad_request("at least one third-party field is required"));
    }
    let mut tx = state.pool.begin().await?;
    lock_tenant_third_parties(&mut tx, &tenant_id).await?;
    let before_row = sqlx::query(&format!(
        "SELECT {FILE_COLUMNS} FROM third_parties WHERE tenant_id = $1 AND id = $2"
    ))
    .bind(&tenant_id)
    .bind(&third_party_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(not_found)?;
    let before = file_from_row(&before_row)?;
    let mut after = before.clone();
    if let Some(name) = request.name {
        let name = name
            .map(|value| value.trim().to_owned())
            .unwrap_or_default();
        if name.is_empty() {
            return Err(bad_request("name must not be empty"));
        }
        after.name = name;
    }
    if let Some(kind) = request.kind {
        after.kind = validate_kind(kind.as_deref().unwrap_or_default())?;
    }
    if let Some(tax_id) = request.tax_id {
        after.tax_id = clean_optional_text(tax_id);
    }
    if let Some(is_resident) = request.is_resident {
        after.is_resident = is_resident;
    }
    if let Some(withholding_subject) = request.withholding_subject {
        after.withholding_subject = withholding_subject;
    }
    if let Some(attestation_ref) = request.attestation_ref {
        after.attestation_ref = clean_optional_text(attestation_ref);
    }
    if let Some(attestation_expiry) = request.attestation_expiry {
        after.attestation_expiry = validate_expiry(attestation_expiry)?;
    }
    refuse_duplicate_tax_id(
        &mut tx,
        &tenant_id,
        after.tax_id.as_deref(),
        Some(&third_party_id),
    )
    .await?;
    sqlx::query(
        "UPDATE third_parties SET kind = $1, name = $2, tax_id = $3, \
         is_resident = $4, withholding_subject = $5, attestation_ref = $6, \
         attestation_expiry = $7 WHERE tenant_id = $8 AND id = $9",
    )
    .bind(&after.kind)
    .bind(&after.name)
    .bind(&after.tax_id)
    .bind(after.is_resident.map(i32::from))
    .bind(after.withholding_subject.map(i32::from))
    .bind(&after.attestation_ref)
    .bind(&after.attestation_expiry)
    .bind(&tenant_id)
    .bind(&third_party_id)
    .execute(&mut *tx)
    .await
    .map_err(|error| duplicate_tax_id_error(error, after.tax_id.as_deref()))?;
    if after != before {
        write_audit(
            &mut tx,
            &principal,
            "THIRD_PARTY_UPDATED",
            "THIRD_PARTY",
            &third_party_id,
            json!({ "before": before.to_json(), "after": after.to_json() }),
        )
        .await?;
    }
    tx.commit().await?;
    Ok(Json(after.to_json()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(id: &str, name: &str, tax_id: Option<&str>) -> ThirdPartyFile {
        ThirdPartyFile {
            id: id.to_owned(),
            kind: "SUPPLIER".to_owned(),
            name: name.to_owned(),
            tax_id: tax_id.map(str::to_owned),
            is_resident: None,
            withholding_subject: None,
            attestation_ref: None,
            attestation_expiry: None,
        }
    }

    #[test]
    fn normalize_name_folds_case_accents_and_spaces() {
        assert_eq!(
            normalize_name("  Société   Générale\u{00a0}de  Négoce "),
            "societe generale de negoce"
        );
        assert_eq!(normalize_name("Œuvre Ça"), "oeuvre ca");
        assert_eq!(normalize_name("FOURNISSEUR"), "fournisseur");
    }

    #[test]
    fn resolution_prefers_exact_tax_id_then_normalized_name() {
        let candidates = vec![
            file("tp-name", "Société Fictive", Some("NIF-AUTRE")),
            file("tp-nif", "Autre Nom", Some("NIF-197")),
        ];
        // NIF exact prioritaire, même si le nom désigne un autre tiers.
        assert_eq!(
            resolve_third_party(
                &candidates,
                Some("societe fictive"),
                &["NIF-197".to_owned()]
            ),
            ThirdPartyResolution::Unique(1)
        );
        // Sans NIF connu : nom normalisé (casse/accents/espaces).
        assert_eq!(
            resolve_third_party(&candidates, Some("  SOCIETE   fictive "), &[]),
            ThirdPartyResolution::Unique(0)
        );
        assert_eq!(
            resolve_third_party(&candidates, Some("Inconnu"), &["NIF-X".to_owned()]),
            ThirdPartyResolution::None
        );
    }

    #[test]
    fn resolution_ambiguity_never_uses_order() {
        let a = file("tp-a", "Société Fictive", None);
        let b = file("tp-b", "Societe Fictive", None);
        for candidates in [vec![a.clone(), b.clone()], vec![b, a]] {
            match resolve_third_party(&candidates, Some("SOCIÉTÉ FICTIVE"), &[]) {
                ThirdPartyResolution::Ambiguous(ids) => {
                    assert_eq!(ids.len(), 2);
                    assert!(ids.contains(&"tp-a".to_owned()));
                    assert!(ids.contains(&"tp-b".to_owned()));
                }
                other => panic!("ambiguïté attendue, obtenu {other:?}"),
            }
        }
        // Deux fiches portant le même NIF : ambiguïté aussi.
        let dup = vec![
            file("tp-1", "Un", Some("NIF-DUP")),
            file("tp-2", "Deux", Some("NIF-DUP")),
        ];
        assert!(matches!(
            resolve_third_party(&dup, Some("Un"), &["NIF-DUP".to_owned()]),
            ThirdPartyResolution::Ambiguous(_)
        ));
    }

    #[test]
    fn resolution_reuses_customer_file_by_tax_id_not_by_name() {
        let mut client = file("tp-client", "Client Fictif", Some("NIF-CLIENT"));
        client.kind = "CUSTOMER".to_owned();
        // NIF exact : la fiche client est réutilisée, rôle inchangé.
        assert_eq!(
            resolve_third_party(
                std::slice::from_ref(&client),
                Some("Fournisseur Fictif"),
                &["NIF-CLIENT".to_owned()]
            ),
            ThirdPartyResolution::Unique(0)
        );
        // Nom seul homonyme d'un client : aucun rattachement.
        assert_eq!(
            resolve_third_party(&[client], Some("client fictif"), &[]),
            ThirdPartyResolution::None
        );
    }

    #[test]
    fn vat_liable_at_respects_effective_date() {
        // Avant la date d'effet : non déclarée pour cette pièce,
        // aucun motif rétroactif. Le jour même et après : déclarée.
        assert_eq!(
            vat_liable_at(Some(false), Some("2026-07-01"), "2026-06-30"),
            None
        );
        assert_eq!(
            vat_liable_at(Some(false), Some("2026-07-01"), "2026-07-01"),
            Some(false)
        );
        assert_eq!(
            vat_liable_at(Some(true), Some("2026-07-01"), "2026-06-15"),
            None
        );
        // Sans date d'effet : déclaration pour toutes les pièces.
        assert_eq!(vat_liable_at(Some(false), None, "2020-01-01"), Some(false));
        assert_eq!(vat_liable_at(None, Some("2026-07-01"), "2026-08-01"), None);
        // Date illisible : rien de deviné.
        assert_eq!(
            vat_liable_at(Some(false), Some("2026-07-01"), "15/06/2026"),
            None
        );
    }

    #[test]
    fn calendar_dates_are_strict() {
        assert!(valid_calendar_date("2026-02-28"));
        assert!(valid_calendar_date("2028-02-29"));
        assert!(!valid_calendar_date("2026-02-29"));
        assert!(!valid_calendar_date("2026-02-30"));
        assert!(!valid_calendar_date("2026-13-01"));
        assert!(!valid_calendar_date("2026-00-10"));
        assert!(!valid_calendar_date("2026-1-01"));
        assert!(!valid_calendar_date("28/02/2026"));
        assert!(!valid_calendar_date(""));
    }

    #[test]
    fn divergence_proposes_new_tax_id_without_writing_it() {
        let mut fiche = file("tp", "Fournisseur Fictif", None);
        fiche.is_resident = Some(true);
        fiche.attestation_ref = Some("ATT-FICTIVE".to_owned());
        fiche.attestation_expiry = Some("2026-01-31".to_owned());
        let facts = DocumentIdentityFacts {
            name: Some("Fournisseur Fictif".to_owned()),
            tax_ids: vec!["NIF-NOUVEAU".to_owned()],
            is_resident: Some(false),
            issue_date: "2026-06-15".to_owned(),
        };
        let divergence = file_divergence(&fiche, &facts);
        assert!(!divergence.tax_id_mismatch);
        assert_eq!(divergence.proposed_tax_id.as_deref(), Some("NIF-NOUVEAU"));
        assert!(divergence.residence_mismatch);
        assert!(divergence.attestation_expired);
        // La fiche cabinet est inchangée par la comparaison.
        assert_eq!(fiche.tax_id, None);
        assert_eq!(fiche.is_resident, Some(true));
    }

    #[test]
    fn divergence_tax_id_mismatch_and_valid_attestation() {
        let mut fiche = file("tp", "Fournisseur Fictif", Some("NIF-CABINET"));
        fiche.attestation_expiry = Some("2026-12-31".to_owned());
        let facts = DocumentIdentityFacts {
            name: None,
            tax_ids: vec!["NIF-PIECE".to_owned()],
            is_resident: None,
            issue_date: "2026-06-15".to_owned(),
        };
        let divergence = file_divergence(&fiche, &facts);
        assert!(divergence.tax_id_mismatch);
        assert_eq!(divergence.proposed_tax_id, None);
        assert!(!divergence.residence_mismatch);
        assert!(!divergence.attestation_expired);
        // Expiration le jour même de la pièce : encore valable.
        fiche.attestation_expiry = Some("2026-06-15".to_owned());
        assert!(!file_divergence(&fiche, &facts).attestation_expired);
    }

    #[test]
    fn vat_reason_only_for_declared_non_liable_with_vat() {
        assert!(vat_on_non_liable_tenant(Some(false), 18_000));
        assert!(vat_on_non_liable_tenant(Some(false), -18_000));
        assert!(!vat_on_non_liable_tenant(Some(false), 0));
        assert!(!vat_on_non_liable_tenant(Some(true), 18_000));
        // NULL = non déclarée : jamais assimilée à non assujetti.
        assert!(!vat_on_non_liable_tenant(None, 18_000));
        assert_eq!(vat_liable_label(None), "non déclarée");
        assert_eq!(vat_liable_label(Some(true)), "assujetti");
        assert_eq!(vat_liable_label(Some(false)), "non assujetti");
    }
}
