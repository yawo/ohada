//! Liasse de fin d'exercice (#218) : calculée, jamais stockée.
use crate::{
    authenticate, balance_sheet, cash_flow, compute_trial_balance_report, compute_vat_report,
    csv_escape_cell, fiscal_years, income_statement, ingestion, notes_annexes, periods,
    require_tenant_path, trial_balance_csv, vat_report_csv, withholding, ApiError, ApiScope,
    AppState, AuthKind,
};
use axum::{
    body::to_bytes,
    extract::{Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::Row;
use std::collections::BTreeSet;
use std::io::{Cursor, Write};

#[derive(Clone)]
struct Document {
    kind: &'static str,
    label: String,
    filename: String,
    bytes: Vec<u8>,
}
impl Document {
    fn sha(&self) -> String {
        hex(&Sha256::digest(&self.bytes))
    }
    fn json(&self) -> Value {
        json!({"kind":self.kind,"label":self.label,"filename":self.filename,"media_type":"text/csv; charset=utf-8","sha256":self.sha(),"byte_size":self.bytes.len()})
    }
}
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
#[cfg(test)]
pub(crate) fn sha256_hex_for_test(bytes: &[u8]) -> String {
    sha(bytes)
}
fn sha(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}
fn failed(kind: &str) -> ApiError {
    ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "package_document_failed")
        .with_detail(json!({"code":"package_document_failed","kind":kind}))
}
fn documents_sha(documents: &[Document]) -> String {
    let mut rows: Vec<_> = documents
        .iter()
        .map(|d| (d.kind, d.filename.clone(), d.sha()))
        .collect();
    rows.sort();
    let mut h = Sha256::new();
    for (kind, filename, digest) in rows {
        h.update(kind.as_bytes());
        h.update([0]);
        h.update(filename.as_bytes());
        h.update([0]);
        h.update(digest.as_bytes());
        h.update(b"\n");
    }
    hex(&h.finalize())
}
fn validate(documents: &[Document]) -> Result<(), ApiError> {
    const REQUIRED: [&str; 7] = [
        "balance_sheet",
        "income_statement",
        "notes_annexes",
        "cash_flow",
        "trial_balance",
        "vat",
        "withholdings",
    ];
    for kind in REQUIRED {
        if documents.iter().filter(|d| d.kind == kind).count() != 1 {
            return Err(failed(kind));
        }
    }
    if documents.iter().any(|d| d.bytes.is_empty()) {
        let kind = documents
            .iter()
            .find(|d| d.bytes.is_empty())
            .map(|d| d.kind)
            .unwrap_or("unknown");
        return Err(failed(kind));
    }
    Ok(())
}
fn build_zip(manifest: &Value, documents: &[Document]) -> Result<Vec<u8>, ApiError> {
    validate(documents)?;
    let mut entries: Vec<(String, Vec<u8>)> = documents
        .iter()
        .map(|d| (d.filename.clone(), d.bytes.clone()))
        .collect();
    let mut manifest_bytes =
        serde_json::to_vec_pretty(manifest).map_err(|_| ApiError::internal())?;
    manifest_bytes.push(b'\n');
    entries.push(("manifeste.json".into(), manifest_bytes));
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Stored)
        .last_modified_time(zip::DateTime::default());
    for (name, bytes) in entries {
        writer
            .start_file(name, options)
            .map_err(|_| ApiError::internal())?;
        writer.write_all(&bytes).map_err(|_| ApiError::internal())?;
    }
    Ok(writer
        .finish()
        .map_err(|_| ApiError::internal())?
        .into_inner())
}
async fn response_bytes(response: Response) -> Result<Vec<u8>, ApiError> {
    Ok(to_bytes(response.into_body(), usize::MAX)
        .await
        .map_err(|_| ApiError::internal())?
        .to_vec())
}
fn query<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, ApiError> {
    serde_json::from_value(value).map_err(|_| ApiError::internal())
}

struct Package {
    manifest: Value,
    documents: Vec<Document>,
    start: String,
    end: String,
}

async fn build_package(
    state: &AppState,
    headers: &HeaderMap,
    tenant_id: &str,
    fiscal_year_id: &str,
    generated_at: String,
) -> Result<Package, ApiError> {
    let principal = authenticate(headers, state, ApiScope::Read).await?;
    require_tenant_path(&principal, tenant_id)?;
    let year = sqlx::query("SELECT id,label,start_date,end_date,status,closed_at,closed_by FROM fiscal_years WHERE tenant_id=$1 AND id=$2")
        .bind(tenant_id).bind(fiscal_year_id).fetch_optional(&state.pool).await?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND,"fiscal year not found").with_detail(json!({"code":"fiscal_year_not_found"})))?;
    let (start, end, label, status): (String, String, String, String) = (
        year.try_get("start_date")?,
        year.try_get("end_date")?,
        year.try_get("label")?,
        year.try_get("status")?,
    );
    let closed_at: Option<String> = year.try_get("closed_at")?;
    let closed_by: Option<String> = year.try_get("closed_by")?;
    let tenant = sqlx::query("SELECT name,country_code,accounting_regime,hitl_amount_threshold_xof,hitl_confidence_threshold_bp,reconciliation_date_window_days FROM tenants WHERE id=$1")
        .bind(tenant_id).fetch_optional(&state.pool).await?.ok_or_else(ApiError::internal)?;
    let (country, pack) = periods::pack_for(state, tenant_id).await?;
    let mut documents = Vec::new();
    // Bilan / compte de résultat : handlers CSV existants, mêmes octets que l'écran.
    let balance = balance_sheet::balance_sheet_csv(
        State(state.clone()),
        headers.clone(),
        Path(tenant_id.to_owned()),
        Query(query(json!({"fiscal_year_id":fiscal_year_id}))?),
    )
    .await
    .map_err(|_| failed("balance_sheet"))?;
    documents.push(Document {
        kind: "balance_sheet",
        label: "Bilan".into(),
        filename: "documents/bilan.csv".into(),
        bytes: response_bytes(balance)
            .await
            .map_err(|_| failed("balance_sheet"))?,
    });
    let income = income_statement::income_statement_csv(
        State(state.clone()),
        headers.clone(),
        Path(tenant_id.to_owned()),
        Query(query(json!({"fiscal_year_id":fiscal_year_id}))?),
    )
    .await
    .map_err(|_| failed("income_statement"))?;
    documents.push(Document {
        kind: "income_statement",
        label: "Compte de résultat".into(),
        filename: "documents/compte-de-resultat.csv".into(),
        bytes: response_bytes(income)
            .await
            .map_err(|_| failed("income_statement"))?,
    });
    let report_query = || query::<cash_flow::ReportQuery>(json!({"fiscal_year_id":fiscal_year_id}));
    let (notes_json, notes_csv, _, _) =
        notes_annexes::compute_notes_report(state, tenant_id, &report_query()?)
            .await
            .map_err(|_| failed("notes_annexes"))?;
    documents.push(Document {
        kind: "notes_annexes",
        label: "Notes annexes".into(),
        filename: "documents/notes-annexes.csv".into(),
        bytes: notes_csv.into_bytes(),
    });
    let (_, cash_csv, _, _) =
        cash_flow::compute_cash_flow_report(state, tenant_id, &report_query()?)
            .await
            .map_err(|_| failed("cash_flow"))?;
    documents.push(Document {
        kind: "cash_flow",
        label: "Tableau des flux de trésorerie".into(),
        filename: "documents/flux-de-tresorerie.csv".into(),
        bytes: cash_csv.into_bytes(),
    });
    let trial = compute_trial_balance_report(state, tenant_id, &start, &end)
        .await
        .map_err(|_| failed("trial_balance"))?;
    documents.push(Document {
        kind: "trial_balance",
        label: "Balance générale".into(),
        filename: "documents/balance-generale.csv".into(),
        bytes: trial_balance_csv(&trial).into_bytes(),
    });
    let vat = compute_vat_report(state, tenant_id, &start, &end)
        .await
        .map_err(|_| failed("vat"))?;
    documents.push(Document {
        kind: "vat",
        label: "État TVA".into(),
        filename: "documents/etat-tva.csv".into(),
        bytes: vat_report_csv(&vat).into_bytes(),
    });
    let recap = withholding::list_withholdings(
        State(state.clone()),
        headers.clone(),
        Path(tenant_id.to_owned()),
        Query(query(json!({"from":start,"to":end,"format":"csv"}))?),
    )
    .await
    .map_err(|_| failed("withholdings"))?;
    documents.push(Document {
        kind: "withholdings",
        label: "Récapitulatif des retenues".into(),
        filename: "documents/retenues.csv".into(),
        bytes: response_bytes(recap)
            .await
            .map_err(|_| failed("withholdings"))?,
    });
    // Attestations par tiers présent dans les retenues POSTED.
    let rows=sqlx::query("SELECT e.tax_context_json FROM journal_entries e JOIN journal_lines l ON l.tenant_id=e.tenant_id AND l.entry_id=e.id AND l.line_role='WITHHOLDING' WHERE e.tenant_id=$1 AND e.status='POSTED' AND e.entry_date>=$2 AND e.entry_date<=$3")
        .bind(tenant_id).bind(&start).bind(&end).fetch_all(&state.pool).await.map_err(|_|failed("withholding_attestation"))?;
    let mut parties = BTreeSet::new();
    for row in rows {
        if let Some(ctx) = row
            .try_get::<Option<String>, _>("tax_context_json")
            .ok()
            .flatten()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        {
            if let Some(id) = ctx["withholding"]["third_party_id"].as_str() {
                parties.insert(id.to_owned());
            }
        }
    }
    for party in parties {
        let Json(att) = withholding::withholding_attestation(
            State(state.clone()),
            headers.clone(),
            Path(tenant_id.to_owned()),
            Query(query(
                json!({"third_party_id":party,"from":start,"to":end}),
            )?),
        )
        .await
        .map_err(|_| failed("withholding_attestation"))?;
        // Une attestation sans ligne nette (extourne) n'est pas produite.
        if att["lines"]
            .as_array()
            .map(|l| l.is_empty())
            .unwrap_or(true)
        {
            continue;
        }
        let mut csv = String::from("cabinet;cabinet_nif;fournisseur;fournisseur_nif;debut;fin\n");
        let cell = |v: &Value| csv_escape_cell(v.as_str().unwrap_or_default());
        csv.push_str(&format!(
            "{};{};{};{};{};{}\n",
            cell(&att["cabinet_name"]),
            cell(&att["cabinet_tax_id"]),
            cell(&att["supplier"]["name"]),
            cell(&att["supplier"]["tax_id"]),
            start,
            end
        ));
        csv.push_str(
            "mois;nature;article;regle;taux_bp;base_xof;montant_xof;echeance;annexe_nominative\n",
        );
        for line in att["lines"].as_array().cloned().unwrap_or_default() {
            csv.push_str(&format!(
                "{};{};{};{};{};{};{};{};{}\n",
                cell(&line["month"]),
                cell(&line["nature"]),
                cell(&line["article"]),
                cell(&line["rule_id"]),
                line["rate_bp"],
                cell(&line["base_xof"]),
                cell(&line["amount_xof"]),
                cell(&line["remittance_deadline"]),
                line["annexe_nominative_required"]
            ));
        }
        csv.push_str(&format!(
            "total;;;;;{};{};;\n",
            cell(&att["total_base_xof"]),
            cell(&att["total_amount_xof"])
        ));
        let name = att["supplier"]["name"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        documents.push(Document {
            kind: "withholding_attestation",
            label: format!("Attestation de retenue — {name}"),
            filename: format!("documents/attestations/{party}.csv"),
            bytes: csv.into_bytes(),
        });
    }
    validate(&documents)?;
    // Contrôles exercice tels quels + NOTE_DIVERGENCE.
    let Json(controls_json) = fiscal_years::fiscal_year_controls(
        State(state.clone()),
        headers.clone(),
        Path((tenant_id.to_owned(), fiscal_year_id.to_owned())),
    )
    .await?;
    let mut controls = controls_json["controls"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    if let Some(note_controls) = notes_json["controls"].as_array() {
        controls.extend(
            note_controls
                .iter()
                .filter(|c| c["code"].as_str() == Some("NOTE_DIVERGENCE"))
                .cloned(),
        );
    }
    let mut warnings = Vec::new();
    if status != "CLOSED" {
        warnings.push(json!({"code":"FISCAL_YEAR_OPEN","message":"Liasse produite sur un exercice ouvert : les chiffres peuvent encore bouger."}));
    }
    let auth_type = match principal.auth_kind {
        AuthKind::Bearer => "bearer",
        AuthKind::BrowserSession => "browser_session",
        AuthKind::DemoSession => "demo_session",
    };
    let manifest = json!({
        "tenant_id":tenant_id,"tenant_name":tenant.try_get::<String,_>("name")?,
        "country_code":crate::country_code_label(country),
        "accounting_regime":tenant.try_get::<Option<String>,_>("accounting_regime")?,
        "fiscal_year":{"id":fiscal_year_id,"label":label,"start_date":start,"end_date":end,"status":status,"closed_at":closed_at,"closed_by":closed_by},
        "period":{"from":start,"to":end},
        "pack":{"pack_id":pack.manifest().pack_id,"pack_version":pack.manifest().pack_version,"content_hash":pack.manifest().content_hash},
        "thresholds":{"hitl_amount_threshold_xof":tenant.try_get::<i64,_>("hitl_amount_threshold_xof")?.to_string(),"hitl_confidence_threshold_bp":tenant.try_get::<i32,_>("hitl_confidence_threshold_bp")?,"reconciliation_date_window_days":tenant.try_get::<i32,_>("reconciliation_date_window_days")?},
        "actor":{"actor_id":principal.actor_id,"authentication_type":auth_type,"scopes":principal.scopes.iter().map(|s|s.as_str()).collect::<Vec<_>>()},
        "generated_at":generated_at,
        "documents":documents.iter().map(Document::json).collect::<Vec<_>>(),
        "documents_sha256":documents_sha(&documents),
        "controls":controls,"warnings":warnings,
        "disclaimer":"Liasse calculée à partir des écritures comptabilisées — structure à valider par l'expert-comptable. Ce n'est ni une DSF ni un format de dépôt ou de télédéclaration."
    });
    Ok(Package {
        manifest,
        documents,
        start,
        end,
    })
}

pub(crate) async fn package_manifest(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, fiscal_year_id)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        build_package(
            &state,
            &headers,
            &tenant_id,
            &fiscal_year_id,
            ingestion::now_iso(),
        )
        .await?
        .manifest,
    ))
}
pub(crate) async fn package_zip(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, fiscal_year_id)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    let package = build_package(
        &state,
        &headers,
        &tenant_id,
        &fiscal_year_id,
        ingestion::now_iso(),
    )
    .await?;
    let bytes = build_zip(&package.manifest, &package.documents)?;
    let digest = sha(&bytes);
    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/zip".to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!(
                    "attachment; filename=\"liasse-{}-{}.zip\"",
                    package.start, package.end
                ),
            ),
            (header::HeaderName::from_static("x-package-sha256"), digest),
        ],
        bytes,
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn docs() -> Vec<Document> {
        [
            "balance_sheet",
            "income_statement",
            "notes_annexes",
            "cash_flow",
            "trial_balance",
            "vat",
            "withholdings",
        ]
        .iter()
        .enumerate()
        .map(|(i, kind)| Document {
            kind,
            label: kind.to_string(),
            filename: format!("documents/{i}.csv"),
            bytes: format!("{kind}\n").into_bytes(),
        })
        .collect()
    }
    #[test]
    fn zip_deterministic_sorted_stored_and_hash_changes() {
        let manifest = json!({"generated_at":"2026-01-01T00:00:00Z","actor":{"actor_id":"a"}});
        let a = build_zip(&manifest, &docs()).expect("zip");
        let b = build_zip(&manifest, &docs()).expect("zip");
        assert_eq!(a, b);
        assert_eq!(sha(&a), sha(&b));
        let mut changed = docs();
        changed[0].bytes[0] ^= 1;
        assert_ne!(sha(&a), sha(&build_zip(&manifest, &changed).expect("zip")));
        assert_ne!(docs()[0].sha(), changed[0].sha());
        let mut archive = zip::ZipArchive::new(Cursor::new(a)).expect("archive");
        let names: Vec<_> = (0..archive.len())
            .map(|i| archive.by_index(i).expect("entry").name().to_owned())
            .collect();
        let mut sorted = names.clone();
        sorted.sort();
        assert_eq!(names, sorted);
        for i in 0..archive.len() {
            let e = archive.by_index(i).expect("entry");
            assert_eq!(e.compression(), zip::CompressionMethod::Stored);
            assert_eq!(e.last_modified(), Some(zip::DateTime::default()));
        }
    }
    #[test]
    fn server_csv_columns_opening_totals_and_escaping() {
        let trial = crate::trial_balance_csv(&json!({
            "opening_entry_id":"an1","total_debit_xof":"10","total_credit_xof":"10",
            "accounts":[{"account_code":"401","label":"Fournisseur; \"A\"","opening_balance_xof":"-5","total_debit_xof":"10","total_credit_xof":"10","balance_xof":"0","final_balance_xof":"-5","balance_side":"ZERO"}]
        }));
        assert!(trial.starts_with("Compte;Libellé;Solde d'ouverture (XOF);"));
        assert!(trial.contains("\"Fournisseur; \"\"A\"\"\""));
        assert!(trial.contains("Totaux généraux;;10;10;;;"));
        let vat = crate::vat_report_csv(&json!({
            "roles":[{"role":"VAT_COLLECTED","account_code":"4431","label":"TVA; facturée","base_xof":"100","amount_xof":"18"}],
            "recoverable_total_xof":"0","net":{"side":"DUE","account_code":"4441","label":"TVA due","amount_xof":"18"}
        }));
        assert!(vat.starts_with("Nature;Compte;Libellé du pack;Base HT (XOF);Montant (XOF)\n"));
        assert!(vat.contains("TVA récupérable totale;;;;0"));
        assert!(vat.contains("TVA nette due;4441;TVA due;;18"));
    }
    #[test]
    fn documents_hash_ignores_actor_and_time_and_missing_fails() {
        assert_eq!(documents_sha(&docs()), documents_sha(&docs()));
        let mut missing = docs();
        missing.pop();
        assert!(validate(&missing).is_err());
        assert!(build_zip(&json!({}), &missing).is_err());
    }
}
