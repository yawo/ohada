//! Retenues TG art. 98/99 (#192) : marquage cabinet des tiers,
//! récapitulatif mensuel, CSV et attestation de retenue.
//!
//! Source unique du récap : les écritures `POSTED` portant une
//! ligne `WITHHOLDING` et le contexte fiscal structuré
//! (`tax_context_json.withholding`) écrit à la proposition puis
//! corrigé en revue. Montants signés (crédit − débit) : une
//! extourne POSTED annule exactement la retenue d'origine, un
//! remplacement la réémet — jamais de double comptage. Le CSV est
//! généré depuis les mêmes lignes agrégées que l'écran.

use crate::{
    authenticate, bad_request, not_found, require_tenant_path, write_audit, ApiError, ApiScope,
    AppState,
};
use axum::{
    extract::{Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::Row;
use std::collections::BTreeMap;

// ---------------------------------------------------------------------------
// PATCH tiers : is_resident + withholding_subject (cabinet, scope hitl)
// ---------------------------------------------------------------------------

/// Corps limité aux deux champs cabinet : tout autre champ est
/// refusé (`deny_unknown_fields`), l'IA ne marque jamais un tiers.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ThirdPartyPatch {
    /// `Some(Some(bool))` = renseigner, `Some(None)` = effacer
    /// (retour inconnu), `None` = inchangé.
    #[serde(default, deserialize_with = "double_option")]
    is_resident: Option<Option<bool>>,
    #[serde(default, deserialize_with = "double_option")]
    withholding_subject: Option<Option<bool>>,
}

fn double_option<'de, D>(deserializer: D) -> Result<Option<Option<bool>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Some(Option::<bool>::deserialize(deserializer)?))
}

fn bool_json(value: Option<i32>) -> Value {
    match value {
        Some(v) => json!(v != 0),
        None => Value::Null,
    }
}

pub(crate) async fn patch_third_party(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, third_party_id)): Path<(String, String)>,
    Json(request): Json<ThirdPartyPatch>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
    require_tenant_path(&principal, &tenant_id)?;
    if request.is_resident.is_none() && request.withholding_subject.is_none() {
        return Err(bad_request(
            "is_resident and/or withholding_subject is required",
        ));
    }
    let mut tx = state.pool.begin().await?;
    let before = sqlx::query(
        "SELECT id, kind, name, tax_id, is_resident, withholding_subject \
         FROM third_parties WHERE tenant_id = $1 AND id = $2",
    )
    .bind(&tenant_id)
    .bind(&third_party_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(not_found)?;
    let before_resident: Option<i32> = before.try_get("is_resident")?;
    let before_subject: Option<i32> = before.try_get("withholding_subject")?;
    let new_resident = match request.is_resident {
        Some(value) => value.map(i32::from),
        None => before_resident,
    };
    let new_subject = match request.withholding_subject {
        Some(value) => value.map(i32::from),
        None => before_subject,
    };
    sqlx::query(
        "UPDATE third_parties SET is_resident = $1, withholding_subject = $2 \
         WHERE tenant_id = $3 AND id = $4",
    )
    .bind(new_resident)
    .bind(new_subject)
    .bind(&tenant_id)
    .bind(&third_party_id)
    .execute(&mut *tx)
    .await?;
    write_audit(
        &mut tx,
        &principal,
        "THIRD_PARTY_WITHHOLDING_MARKING",
        "THIRD_PARTY",
        &third_party_id,
        json!({
            "before": {
                "is_resident": bool_json(before_resident),
                "withholding_subject": bool_json(before_subject),
            },
            "after": {
                "is_resident": bool_json(new_resident),
                "withholding_subject": bool_json(new_subject),
            },
        }),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(json!({
        "id": before.try_get::<String, _>("id")?,
        "kind": before.try_get::<String, _>("kind")?,
        "name": before.try_get::<String, _>("name")?,
        "tax_id": before.try_get::<Option<String>, _>("tax_id")?,
        "is_resident": bool_json(new_resident),
        "withholding_subject": bool_json(new_subject),
    })))
}

// ---------------------------------------------------------------------------
// Récap mensuel + CSV + attestation
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub(crate) struct WithholdingsQuery {
    from: Option<String>,
    to: Option<String>,
    /// `csv` pour l'export, absent/`json` pour l'écran : mêmes
    /// lignes agrégées dans les deux cas.
    format: Option<String>,
}

#[derive(Deserialize)]
pub(crate) struct AttestationQuery {
    third_party_id: String,
    from: String,
    to: String,
    nature: Option<String>,
}

fn valid_date(value: &str) -> bool {
    value.len() == 10
        && value.bytes().enumerate().all(|(index, byte)| match index {
            4 | 7 => byte == b'-',
            _ => byte.is_ascii_digit(),
        })
        && value[5..7]
            .parse::<u32>()
            .is_ok_and(|month| (1..=12).contains(&month))
        && value[8..10]
            .parse::<u32>()
            .is_ok_and(|day| (1..=31).contains(&day))
}

/// Une retenue POSTED signée, lue depuis l'écriture et son
/// contexte fiscal structuré.
#[derive(Clone)]
struct WithholdingRow {
    entry_id: String,
    entry_date: String,
    month: String,
    nature: String,
    rule_id: String,
    rate_bp: i64,
    base_xof: i64,
    amount_xof: i64,
    third_party_id: Option<String>,
    supplier_name: String,
    annexe_nominative_required: bool,
    deadline: String,
}

async fn load_rows(
    state: &AppState,
    tenant_id: &str,
    from: &str,
    to: &str,
) -> Result<Vec<WithholdingRow>, ApiError> {
    // CAST AS BIGINT : sur PostgreSQL, SUM(BIGINT) renvoie NUMERIC,
    // illisible en i64 par sqlx (SQLite renvoie un entier).
    let rows = sqlx::query(
        "SELECT e.id AS entry_id, e.entry_date, e.tax_context_json, \
                e.reverses_entry_id, \
                CAST(COALESCE(SUM(l.credit - l.debit), 0) AS BIGINT) AS amount_xof \
         FROM journal_entries e \
         JOIN journal_lines l \
           ON l.tenant_id = e.tenant_id AND l.entry_id = e.id \
          AND l.line_role = 'WITHHOLDING' \
         WHERE e.tenant_id = $1 AND e.status = 'POSTED' \
           AND e.entry_date >= $2 AND e.entry_date <= $3 \
         GROUP BY e.id, e.entry_date, e.tax_context_json, e.reverses_entry_id \
         ORDER BY e.entry_date, e.id",
    )
    .bind(tenant_id)
    .bind(from)
    .bind(to)
    .fetch_all(&state.pool)
    .await?;
    let mut out = Vec::new();
    for row in rows {
        let context: Option<Value> = row
            .try_get::<Option<String>, _>("tax_context_json")?
            .and_then(|text| serde_json::from_str(&text).ok());
        let Some(withholding) = context
            .as_ref()
            .and_then(|context| context.get("withholding"))
            .filter(|value| value.is_object())
        else {
            // Ligne WITHHOLDING sans contexte structuré (ancienne
            // écriture, saisie manuelle) : hors récap art. 98/99,
            // jamais devinée.
            continue;
        };
        let nature = withholding["nature"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        if nature != "ART99" && nature != "ART98" {
            continue;
        }
        let entry_date: String = row.try_get("entry_date")?;
        let month = entry_date.get(0..7).unwrap_or_default().to_owned();
        let signed_amount: i64 = row.try_get("amount_xof")?;
        // Assiette signée comme le montant : l'extourne porte le
        // même contexte, son assiette s'annule avec l'origine.
        let base = withholding["base_xof"]
            .as_str()
            .and_then(|value| value.parse::<i64>().ok())
            .unwrap_or(0);
        let sign = if signed_amount < 0 { -1 } else { 1 };
        out.push(WithholdingRow {
            entry_id: row.try_get("entry_id")?,
            entry_date,
            month: month.clone(),
            nature: nature.clone(),
            rule_id: withholding["rule_id"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            rate_bp: withholding["rate_bp"].as_i64().unwrap_or(0),
            base_xof: base * sign,
            amount_xof: signed_amount,
            third_party_id: withholding["third_party_id"].as_str().map(str::to_owned),
            supplier_name: withholding["supplier_name"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            annexe_nominative_required: withholding["annexe_nominative_required"]
                .as_bool()
                .unwrap_or(false),
            deadline: core_accounting::withholding::withholding_deadline(&nature, &month)
                .unwrap_or_default(),
        });
    }
    Ok(out)
}

/// Agrégat écran/CSV : mois × nature × fournisseur × taux.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct AggregateKey {
    month: String,
    nature: String,
    rule_id: String,
    third_party_id: String,
    supplier_name: String,
    rate_bp: i64,
}

fn aggregate(rows: &[WithholdingRow]) -> Vec<(AggregateKey, i64, i64, String, bool)> {
    let mut map: BTreeMap<AggregateKey, (i64, i64, String, bool)> = BTreeMap::new();
    for row in rows {
        let key = AggregateKey {
            month: row.month.clone(),
            nature: row.nature.clone(),
            rule_id: row.rule_id.clone(),
            third_party_id: row.third_party_id.clone().unwrap_or_default(),
            supplier_name: row.supplier_name.clone(),
            rate_bp: row.rate_bp,
        };
        let entry = map
            .entry(key)
            .or_insert((0, 0, row.deadline.clone(), false));
        entry.0 += row.base_xof;
        entry.1 += row.amount_xof;
        entry.3 = entry.3 || row.annexe_nominative_required;
    }
    // Un agrégat entièrement extourné (base et montant nuls) ne
    // paraît ni à l'écran ni au CSV : pas de double comptage.
    map.into_iter()
        .filter(|(_, (base, amount, _, _))| *base != 0 || *amount != 0)
        .map(|(key, (base, amount, deadline, annexe))| (key, base, amount, deadline, annexe))
        .collect()
}

fn recap_json(rows: &[WithholdingRow], from: &str, to: &str) -> Value {
    let aggregates = aggregate(rows);
    let mut months: BTreeMap<(String, String), (i64, i64, String)> = BTreeMap::new();
    for (key, base, amount, deadline, _) in &aggregates {
        let entry = months
            .entry((key.month.clone(), key.nature.clone()))
            .or_insert((0, 0, deadline.clone()));
        entry.0 += base;
        entry.1 += amount;
    }
    json!({
        "from": from,
        "to": to,
        "months": months.iter().map(|((month, nature), (base, amount, deadline))| json!({
            "month": month,
            "nature": nature,
            "article": if nature == "ART98" { "98" } else { "99" },
            "base_xof": base.to_string(),
            "total_xof": amount.to_string(),
            "deadline": deadline,
        })).collect::<Vec<_>>(),
        "suppliers": aggregates.iter().map(|(key, base, amount, deadline, annexe)| json!({
            "month": key.month,
            "nature": key.nature,
            "rule_id": key.rule_id,
            "article": if key.nature == "ART98" { "98" } else { "99" },
            "third_party_id": if key.third_party_id.is_empty() { Value::Null } else { json!(key.third_party_id) },
            "supplier_name": key.supplier_name,
            "rate_bp": key.rate_bp,
            "base_xof": base.to_string(),
            "amount_xof": amount.to_string(),
            "deadline": deadline,
            "annexe_nominative_required": annexe,
        })).collect::<Vec<_>>(),
        "total_xof": aggregates.iter().map(|(_, _, amount, _, _)| amount).sum::<i64>().to_string(),
    })
}

fn csv_escape(value: &str) -> String {
    if value.contains([';', '"', '\n', '\r']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_owned()
    }
}

/// CSV strictement issu des mêmes agrégats que l'écran.
fn recap_csv(rows: &[WithholdingRow]) -> String {
    let mut out = String::from(
        "mois;nature;article;fournisseur;taux_bp;base_xof;montant_xof;echeance;annexe_nominative\n",
    );
    for (key, base, amount, deadline, annexe) in aggregate(rows) {
        out.push_str(&format!(
            "{};{};{};{};{};{};{};{};{}\n",
            key.month,
            key.nature,
            if key.nature == "ART98" { "98" } else { "99" },
            csv_escape(&key.supplier_name),
            key.rate_bp,
            base,
            amount,
            deadline,
            if annexe { "oui" } else { "non" },
        ));
    }
    out
}

pub(crate) async fn list_withholdings(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(tenant_id): Path<String>,
    Query(query): Query<WithholdingsQuery>,
) -> Result<Response, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let from = query.from.as_deref().unwrap_or("0000-01-01");
    let to = query.to.as_deref().unwrap_or("9999-12-31");
    if !valid_date(from) || !valid_date(to) || from > to {
        return Err(bad_request("from/to must be YYYY-MM-DD with from <= to"));
    }
    let rows = load_rows(&state, &tenant_id, from, to).await?;
    match query.format.as_deref() {
        None | Some("json") => Ok(Json(recap_json(&rows, from, to)).into_response()),
        Some("csv") => Ok((
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
                (
                    header::CONTENT_DISPOSITION,
                    "attachment; filename=\"retenues-tg.csv\"",
                ),
            ],
            recap_csv(&rows),
        )
            .into_response()),
        Some(_) => Err(bad_request("format must be json or csv")),
    }
}

/// Attestation de retenue imprimable par fournisseur/période +
/// annexe nominative des retenues 20 % art. 99 de la période.
/// Données structurées ; l'écran rend le document imprimable.
pub(crate) async fn withholding_attestation(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(tenant_id): Path<String>,
    Query(query): Query<AttestationQuery>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    require_tenant_path(&principal, &tenant_id)?;
    if !valid_date(&query.from) || !valid_date(&query.to) || query.from > query.to {
        return Err(bad_request("from/to must be YYYY-MM-DD with from <= to"));
    }
    if let Some(nature) = query.nature.as_deref() {
        if nature != "ART99" && nature != "ART98" {
            return Err(bad_request("nature must be ART99 or ART98"));
        }
    }
    let tenant_name: Option<String> = sqlx::query_scalar("SELECT name FROM tenants WHERE id = $1")
        .bind(&tenant_id)
        .fetch_optional(&state.pool)
        .await?;
    let supplier =
        sqlx::query("SELECT id, name, tax_id FROM third_parties WHERE tenant_id = $1 AND id = $2")
            .bind(&tenant_id)
            .bind(&query.third_party_id)
            .fetch_optional(&state.pool)
            .await?
            .ok_or_else(not_found)?;
    let rows: Vec<WithholdingRow> = load_rows(&state, &tenant_id, &query.from, &query.to)
        .await?
        .into_iter()
        .filter(|row| {
            row.third_party_id.as_deref() == Some(query.third_party_id.as_str())
                && query
                    .nature
                    .as_deref()
                    .map_or(true, |nature| row.nature == nature)
        })
        .collect();
    let aggregates = aggregate(&rows);
    // Annexe nominative : paiements 20 % art. 99 (sans NIF ni
    // attestation) de la période, un par écriture nette positive.
    let annexe: Vec<Value> = rows
        .iter()
        .filter(|row| row.annexe_nominative_required && row.amount_xof > 0)
        .map(|row| {
            json!({
                "entry_id": row.entry_id,
                "entry_date": row.entry_date,
                "supplier_name": row.supplier_name,
                "base_xof": row.base_xof.to_string(),
                "rate_bp": row.rate_bp,
                "amount_xof": row.amount_xof.to_string(),
                "deadline": row.deadline,
            })
        })
        .collect();
    Ok(Json(json!({
        "cabinet_name": tenant_name,
        "supplier": {
            "id": supplier.try_get::<String, _>("id")?,
            "name": supplier.try_get::<String, _>("name")?,
            "tax_id": supplier.try_get::<Option<String>, _>("tax_id")?,
        },
        "from": query.from,
        "to": query.to,
        "lines": aggregates.iter().map(|(key, base, amount, deadline, annexe)| json!({
            "month": key.month,
            "nature": key.nature,
            "rule_id": key.rule_id,
            "article": if key.nature == "ART98" { "98" } else { "99" },
            "article_reference": if key.nature == "ART98" {
                "Article 98 du Livre des procédures fiscales (Togo)"
            } else {
                "Article 99 du Livre des procédures fiscales (Togo)"
            },
            "rate_bp": key.rate_bp,
            "base_xof": base.to_string(),
            "amount_xof": amount.to_string(),
            "remittance_deadline": deadline,
            "annexe_nominative_required": annexe,
        })).collect::<Vec<_>>(),
        "total_base_xof": aggregates.iter().map(|(_, base, _, _, _)| base).sum::<i64>().to_string(),
        "total_amount_xof": aggregates.iter().map(|(_, _, amount, _, _)| amount).sum::<i64>().to_string(),
        "annexe_nominative": annexe,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(month: &str, nature: &str, base: i64, amount: i64) -> WithholdingRow {
        WithholdingRow {
            entry_id: "e".to_owned(),
            entry_date: format!("{month}-15"),
            month: month.to_owned(),
            nature: nature.to_owned(),
            rule_id: "TG_WITHHOLDING_ART99_3".to_owned(),
            rate_bp: 300,
            base_xof: base,
            amount_xof: amount,
            third_party_id: Some("tp".to_owned()),
            supplier_name: "Prestataire Fictif".to_owned(),
            annexe_nominative_required: false,
            deadline: "2026-07-15".to_owned(),
        }
    }

    #[test]
    fn reversal_nets_out_and_csv_matches_screen() {
        let rows = vec![
            row("2026-06", "ART99", 100_000, 3_000),
            row("2026-06", "ART99", -100_000, -3_000),
            row("2026-06", "ART98", 50_000, 10_000),
        ];
        let recap = recap_json(&rows, "2026-06-01", "2026-06-30");
        assert_eq!(recap["total_xof"], "10000");
        assert_eq!(recap["suppliers"].as_array().map(Vec::len), Some(1));
        let csv = recap_csv(&rows);
        assert!(csv.contains("2026-06;ART98;98;Prestataire Fictif;300;50000;10000;"));
        assert_eq!(csv.lines().count(), 2);
    }
}

/// Correction de retenue en revue (#192) : taux et/ou assiette
/// corrigés explicitement, montant lu sur la ligne WITHHOLDING
/// corrigée (équilibre déjà refusé par `validate_lines` si
/// déséquilibré, écart de 1 XOF compris).
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct WithholdingCorrection {
    pub rate_bp: Option<i64>,
    #[serde(default, deserialize_with = "de_opt_xof")]
    pub base_xof: Option<i64>,
}

fn de_opt_xof<'de, D>(deserializer: D) -> Result<Option<i64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    match Option::<Value>::deserialize(deserializer)? {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => text
            .parse::<i64>()
            .map(Some)
            .map_err(|_| serde::de::Error::custom("invalid XOF amount string")),
        Some(Value::Number(number)) => number
            .as_i64()
            .map(Some)
            .ok_or_else(|| serde::de::Error::custom("XOF amount must be an integer")),
        Some(_) => Err(serde::de::Error::custom("invalid XOF amount")),
    }
}

/// Contexte fiscal après correction de la retenue, ou `None` si
/// l'écriture n'en portait pas et qu'aucune correction de retenue
/// n'est demandée. L'original est conservé dans
/// `withholding.correction` et dans l'audit de correction
/// (before/after des lignes) : jamais de changement d'assiette
/// sans trace — une assiette différente exige une note.
pub(crate) fn corrected_tax_context(
    original_context_json: Option<&str>,
    lines: &[crate::CorrectionLine],
    correction: Option<&WithholdingCorrection>,
    note: Option<&str>,
    actor: &str,
) -> Result<Option<String>, ApiError> {
    let Some(mut context) = original_context_json
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
        .filter(|value| value.is_object())
    else {
        if correction.is_some() {
            return Err(bad_request(
                "withholding correction without withholding context",
            ));
        }
        return Ok(None);
    };
    let Some(withholding) = context
        .get("withholding")
        .filter(|value| value.is_object())
        .cloned()
    else {
        if correction.is_some() {
            return Err(bad_request(
                "withholding correction without withholding on this entry",
            ));
        }
        return Ok(None);
    };
    let withholding_lines: Vec<&crate::CorrectionLine> = lines
        .iter()
        .filter(|line| line.line_role == "WITHHOLDING")
        .collect();
    if withholding_lines.len() > 1 {
        return Err(bad_request("at most one withholding line is allowed"));
    }
    let corrected_amount = withholding_lines
        .first()
        .map(|line| line.credit - line.debit)
        .unwrap_or(0);
    if corrected_amount < 0 {
        return Err(bad_request("withholding line must be a credit"));
    }
    let original_base = withholding["base_xof"]
        .as_str()
        .and_then(|value| value.parse::<i64>().ok())
        .unwrap_or(0);
    let original_amount = withholding["amount_xof"]
        .as_str()
        .and_then(|value| value.parse::<i64>().ok())
        .unwrap_or(0);
    let original_rate = withholding["rate_bp"].as_i64().unwrap_or(0);
    let base = correction
        .and_then(|correction| correction.base_xof)
        .unwrap_or(original_base);
    let rate = correction
        .and_then(|correction| correction.rate_bp)
        .unwrap_or(original_rate);
    if base < 0 || !(0..=10_000).contains(&rate) {
        return Err(bad_request("invalid withholding base or rate"));
    }
    if base != original_base && note.map(str::trim).map_or(true, |note| note.is_empty()) {
        return Err(bad_request(
            "changing the withholding base requires a note (trace)",
        ));
    }
    // Taux corrigé explicitement : le montant de la ligne doit
    // être exactement assiette × taux arrondi, sinon refus.
    if correction.is_some_and(|correction| correction.rate_bp.is_some()) {
        let expected = ((i128::from(base) * i128::from(rate) + 5_000) / 10_000) as i64;
        if corrected_amount != expected {
            return Err(bad_request(
                "withholding amount does not match corrected rate and base",
            ));
        }
    }
    if corrected_amount == original_amount && base == original_base && rate == original_rate {
        return Ok(None);
    }
    let mut updated = withholding.clone();
    updated["base_xof"] = json!(base.to_string());
    updated["amount_xof"] = json!(corrected_amount.to_string());
    updated["rate_bp"] = json!(rate);
    updated["correction"] = json!({
        "original_base_xof": original_base.to_string(),
        "original_amount_xof": original_amount.to_string(),
        "original_rate_bp": original_rate,
        "corrected_by": actor,
        "note": note,
    });
    context["withholding"] = updated;
    context["total_withholding_xof"] = json!(corrected_amount.to_string());
    Ok(Some(context.to_string()))
}
