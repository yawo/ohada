//! Baseline de régression CI/TG (#106).
//!
//! Filet de sécurité avant les évolutions (packs pays, schéma v2,
//! ingestion durable) : fixtures fictives CI et TG
//! (`fixtures/baseline/{ci,tg}.json` — 1 écriture comptabilisée,
//! 1 tâche HITL en attente, 1 document facture, 1 relevé banque ou
//! Mobile Money par pays) rejouées sur les vraies migrations, via les
//! vrais handlers, et réponses API représentatives comparées aux
//! snapshots commités (`fixtures/baseline/snapshots/`).
//!
//! - SQLite : `baseline_sqlite` tourne dans `cargo test --workspace`.
//! - PostgreSQL : `baseline_postgres` est `#[ignore]`, comme
//!   `pg_smoke` ; l'activer avec `TEST_DATABASE_URL` (base dédiée,
//!   éphémère en CI) et `--ignored baseline_postgres`. Les identifiants
//!   portent un suffixe unique par exécution : un rerun sur la même
//!   base ne collisionne pas, et la normalisation des snapshots efface
//!   ce suffixe, donc SQLite et PostgreSQL doivent produire exactement
//!   les mêmes snapshots.
//! - Mise à jour volontaire des snapshots (diff expliqué et relu en
//!   PR) : `UPDATE_BASELINE_SNAPSHOTS=1 cargo test -p api-server
//!   --test baseline_regression baseline_sqlite`. Tout autre diff
//!   fait échouer le test.
//!
//! Normalisation : jetons, UUID générés, suffixe d'exécution et
//! horodatages générés par l'API sont remplacés par des marqueurs ;
//! les clés sont triées. Le reste (statuts, montants XOF en chaîne,
//! raisons HITL, formes de réponse) est comparé tel quel.
//!
//! Upload : sans pipeline d'ingestion configuré, l'upload réel n'est
//! pas rejouable ici ; le statut document est couvert par
//! `GET /documents/{id}` sur le document facture des fixtures (le
//! parcours d'upload avec ingestion mockée reste couvert par les
//! tests unitaires de `lib.rs`).

use anyhow::{anyhow, Result};
use api_server::{
    connect_database, router, run_migrations, seed_accounts, ApiScope, AppState, TenantCredential,
};
use axum::{
    body::{to_bytes, Body},
    http::{header, Request, StatusCode},
    Router,
};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::AnyPool;
use std::path::PathBuf;
use tower::ServiceExt;
use uuid::Uuid;

const CI_FIXTURE: &str = include_str!("../../../fixtures/baseline/ci.json");
const TG_FIXTURE: &str = include_str!("../../../fixtures/baseline/tg.json");
const API_SNAPSHOT: &str = include_str!("../../../fixtures/baseline/snapshots/api-contract.json");
const OPENAPI_SNAPSHOT: &str =
    include_str!("../../../fixtures/baseline/snapshots/openapi-contract.json");

fn snapshot_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/baseline/snapshots")
}

async fn request(
    app: Router,
    token: &str,
    method: &str,
    uri: &str,
    body: &str,
) -> Result<(StatusCode, Value)> {
    let response = app
        .oneshot(
            Request::builder()
                .method(method)
                .uri(uri)
                .header(header::AUTHORIZATION, ["Bearer ", token].concat())
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_owned()))?,
        )
        .await?;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await?;
    let value: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, value))
}

/// Enregistre une réponse dans le snapshot, en exigeant le statut
/// attendu : un changement de statut est un diff de contrat.
fn capture(
    snapshot: &mut Map<String, Value>,
    name: &str,
    expected: StatusCode,
    got: (StatusCode, Value),
) -> Result<Value> {
    let (status, value) = got;
    if status != expected {
        return Err(anyhow!(
            "baseline {name}: statut {status}, attendu {expected} : {value}"
        ));
    }
    snapshot.insert(
        name.to_owned(),
        json!({"status": status.as_u16(), "body": value.clone()}),
    );
    Ok(value)
}

fn is_uuid(text: &str) -> bool {
    text.len() == 36
        && text.chars().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}

/// Remplace tout ce qui varie d'une exécution à l'autre (suffixe,
/// UUID, jeton, horodatages générés) et trie les clés, pour que le
/// snapshot ne diffère que sur un vrai changement de contrat.
fn normalize(value: &Value, suffix: &str, key: Option<&str>) -> Value {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let mut out = Map::new();
            for k in keys {
                out.insert(k.clone(), normalize(&map[k], suffix, Some(k)));
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| normalize(item, suffix, key))
                .collect(),
        ),
        Value::String(text) => {
            if key == Some("token") {
                return Value::String("<token>".to_owned());
            }
            if matches!(
                key,
                Some("created_at" | "posted_at" | "resolved_at" | "received_at" | "at")
            ) {
                return Value::String("<timestamp>".to_owned());
            }
            if is_uuid(text) {
                return Value::String("<uuid>".to_owned());
            }
            Value::String(text.replace(suffix, "<suffix>"))
        }
        other => other.clone(),
    }
}

fn check_snapshot(name: &str, file: &str, committed: &str, actual: &Value) -> Result<()> {
    let rendered = format!("{}\n", serde_json::to_string_pretty(actual)?);
    if std::env::var("UPDATE_BASELINE_SNAPSHOTS").as_deref() == Ok("1") {
        std::fs::write(snapshot_dir().join(file), rendered)?;
        return Ok(());
    }
    let expected: Value = serde_json::from_str(committed)?;
    if *actual != expected {
        // Premier écart, pour un message actionnable sans dump complet.
        let mut detail = String::new();
        if let (Value::Object(got), Value::Object(want)) = (actual, &expected) {
            for (key, want_value) in want {
                if got.get(key) != Some(want_value) {
                    detail = format!(
                        "\npremier écart sur « {key} » :\n  attendu : {want_value}\n  obtenu  : {}",
                        got.get(key).cloned().unwrap_or(Value::Null)
                    );
                    break;
                }
            }
            if detail.is_empty() {
                let extra: Vec<&String> = got.keys().filter(|k| !want.contains_key(*k)).collect();
                detail = format!("\nclés en trop : {extra:?}");
            }
        }
        return Err(anyhow!(
            "snapshot baseline « {name} » différent du snapshot commité.{detail}\n\
             Si le changement est voulu et expliqué, régénérer avec \
             UPDATE_BASELINE_SNAPSHOTS=1 et relire le diff en PR."
        ));
    }
    Ok(())
}

struct Country {
    code: &'static str,
    fixture: Value,
    tenant_id: String,
    token: String,
    posted_entry_id: String,
    hitl_entry_id: String,
    hitl_task_id: String,
    invoice_doc_id: String,
    statement_doc_id: String,
    statement_line_id: String,
    statement_account_id: String,
}

fn text<'a>(value: &'a Value, key: &str) -> Result<&'a str> {
    value[key]
        .as_str()
        .ok_or_else(|| anyhow!("fixture: champ texte « {key} » absent dans {value}"))
}

async fn seed_entry(
    pool: &AnyPool,
    tenant_id: &str,
    entry_id: &str,
    document_id: &str,
    entry: &Value,
    posted: bool,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO journal_entries \
         (id, tenant_id, journal_code, entry_date, description, status, document_id, \
          confidence_bp, created_at) \
         VALUES ($1, $2, $3, $4, $5, 'PENDING_HITL', $6, $7, '2026-01-06T00:00:00Z')",
    )
    .bind(entry_id)
    .bind(tenant_id)
    .bind(text(entry, "journal_code")?)
    .bind(text(entry, "entry_date")?)
    .bind(text(entry, "description")?)
    .bind(document_id)
    .bind(entry["confidence_bp"].as_i64())
    .execute(pool)
    .await?;
    let lines = entry["lines"]
        .as_array()
        .ok_or_else(|| anyhow!("fixture: lines absent"))?;
    let mut debit_total = 0i64;
    let mut credit_total = 0i64;
    for (index, line) in lines.iter().enumerate() {
        let debit = line["debit"].as_i64().unwrap_or(0);
        let credit = line["credit"].as_i64().unwrap_or(0);
        debit_total += debit;
        credit_total += credit;
        sqlx::query(
            "INSERT INTO journal_lines \
             (id, tenant_id, entry_id, line_no, account_code, debit, credit, line_role) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        )
        .bind(format!("{entry_id}-line-{}", index + 1))
        .bind(tenant_id)
        .bind(entry_id)
        .bind(i32::try_from(index + 1)?)
        .bind(text(line, "account_code")?)
        .bind(debit)
        .bind(credit)
        .bind(text(line, "line_role")?)
        .execute(pool)
        .await?;
    }
    if debit_total != credit_total || lines.len() < 2 {
        return Err(anyhow!(
            "fixture {entry_id}: écriture déséquilibrée ({debit_total} != {credit_total})"
        ));
    }
    if posted {
        // Une écriture naît PENDING_HITL (garde-fou migrations), puis
        // passe POSTED par UPDATE, comme les autres seeds du dépôt.
        sqlx::query(
            "UPDATE journal_entries SET status = 'POSTED', \
             posted_at = '2026-01-06T00:00:00Z' WHERE tenant_id = $1 AND id = $2",
        )
        .bind(tenant_id)
        .bind(entry_id)
        .execute(pool)
        .await?;
    }
    Ok(())
}

async fn seed_country(
    app: &Router,
    pool: &AnyPool,
    admin_token: &str,
    suffix: &str,
    code: &'static str,
    fixture_json: &str,
    snapshot: &mut Map<String, Value>,
) -> Result<Country> {
    let fixture: Value = serde_json::from_str(fixture_json)?;
    let lower = code.to_lowercase();
    let tenant_id = format!("baseline-{lower}-{suffix}");
    let accounts: Vec<Value> = fixture["financial_accounts"]
        .as_array()
        .ok_or_else(|| anyhow!("fixture {code}: financial_accounts absent"))?
        .iter()
        .map(|account| {
            let mut account = account.clone();
            let key = account["key"].as_str().unwrap_or("account").to_owned();
            account["id"] = json!(format!("fa-{key}-{lower}-{suffix}"));
            if let Value::Object(map) = &mut account {
                map.remove("key");
            }
            account
        })
        .collect();
    let created = capture(
        snapshot,
        &format!("tenant_create_{lower}"),
        StatusCode::CREATED,
        request(
            app.clone(),
            admin_token,
            "POST",
            "/tenants",
            &json!({
                "id": tenant_id,
                "name": text(&fixture, "tenant_name")?,
                "country_code": code,
                "financial_accounts": accounts,
            })
            .to_string(),
        )
        .await?,
    )?;
    let token = created["token"]
        .as_str()
        .ok_or_else(|| anyhow!("création tenant {code}: jeton absent : {created}"))?
        .to_owned();

    let invoice_doc_id = format!("doc-invoice-{lower}-{suffix}");
    let statement_doc_id = format!("doc-statement-{lower}-{suffix}");
    for (doc_id, doc) in [
        (&invoice_doc_id, &fixture["invoice_document"]),
        (&statement_doc_id, &fixture["statement_document"]),
    ] {
        sqlx::query(
            "INSERT INTO source_documents \
             (id, tenant_id, channel, storage_uri, sha256, mime_type, received_at, \
              doc_type, triage_status, complexity, mm_operator) \
             VALUES ($1, $2, $3, '', $4, 'application/pdf', '2026-01-06T00:00:00Z', \
                     $5, $6, $7, $8)",
        )
        .bind(doc_id)
        .bind(&tenant_id)
        .bind(text(doc, "channel")?)
        .bind(format!("sha-baseline-{doc_id}"))
        .bind(doc["doc_type"].as_str())
        .bind(doc["triage_status"].as_str())
        .bind(doc["complexity"].as_str())
        .bind(doc["mm_operator"].as_str())
        .execute(pool)
        .await?;
    }
    sqlx::query(
        "INSERT INTO extractions \
         (id, tenant_id, document_id, model, schema_version, payload_json, created_at) \
         VALUES ($1, $2, $3, 'baseline', '1', $4, '2026-01-06T00:00:00Z')",
    )
    .bind(format!("ext-invoice-{lower}-{suffix}"))
    .bind(&tenant_id)
    .bind(&invoice_doc_id)
    .bind(json!({"supplier": {"name": format!("Fournisseur baseline {code}")}}).to_string())
    .execute(pool)
    .await?;

    let posted_entry_id = format!("entry-posted-{lower}-{suffix}");
    seed_entry(
        pool,
        &tenant_id,
        &posted_entry_id,
        &invoice_doc_id,
        &fixture["posted_entry"],
        true,
    )
    .await?;
    let hitl_entry_id = format!("entry-hitl-{lower}-{suffix}");
    seed_entry(
        pool,
        &tenant_id,
        &hitl_entry_id,
        &invoice_doc_id,
        &fixture["hitl_entry"],
        false,
    )
    .await?;
    let hitl_task_id = format!("task-hitl-{lower}-{suffix}");
    sqlx::query(
        "INSERT INTO hitl_tasks \
         (id, tenant_id, entry_id, document_id, status, created_at) \
         VALUES ($1, $2, $3, $4, 'OPEN', '2026-01-06T00:00:00Z')",
    )
    .bind(&hitl_task_id)
    .bind(&tenant_id)
    .bind(&hitl_entry_id)
    .bind(&invoice_doc_id)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO hitl_reasons \
         (id, tenant_id, task_id, reason_code, severity, detail_json) \
         VALUES ($1, $2, $3, $4, 'BLOCKING', '{}')",
    )
    .bind(format!("reason-hitl-{lower}-{suffix}"))
    .bind(&tenant_id)
    .bind(&hitl_task_id)
    .bind(text(&fixture["hitl_entry"], "reason_code")?)
    .execute(pool)
    .await?;

    let line = &fixture["statement_lines"][0];
    let statement_line_id = format!("sl-{}-{lower}-{suffix}", text(line, "key")?);
    let statement_account_id = format!("fa-{}-{lower}-{suffix}", text(line, "account_key")?);
    sqlx::query(
        "INSERT INTO statement_lines \
         (id, tenant_id, financial_account_id, document_id, line_no, value_date, \
          label, amount_xof, bank_ref, created_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, '2026-01-07T00:00:00Z')",
    )
    .bind(&statement_line_id)
    .bind(&tenant_id)
    .bind(&statement_account_id)
    .bind(&statement_doc_id)
    .bind(line["line_no"].as_i64().unwrap_or(1))
    .bind(text(line, "value_date")?)
    .bind(text(line, "label")?)
    .bind(
        line["amount_xof"]
            .as_i64()
            .ok_or_else(|| anyhow!("fixture {code}: amount_xof absent"))?,
    )
    .bind(line["bank_ref"].as_str())
    .execute(pool)
    .await?;
    if !fixture["match_suggestion"].is_null() {
        sqlx::query(
            "INSERT INTO match_suggestions \
             (id, tenant_id, statement_line_id, candidate_entry_id, score, \
              rule_applied, created_at) \
             VALUES ($1, $2, $3, $4, $5, $6, '2026-01-07T00:00:00Z')",
        )
        .bind(format!("sug-{lower}-{suffix}"))
        .bind(&tenant_id)
        .bind(&statement_line_id)
        .bind(&posted_entry_id)
        .bind(fixture["match_suggestion"]["score"].as_i64().unwrap_or(0))
        .bind(text(&fixture["match_suggestion"], "rule_applied")?)
        .execute(pool)
        .await?;
    }

    Ok(Country {
        code,
        fixture,
        tenant_id,
        token,
        posted_entry_id,
        hitl_entry_id,
        hitl_task_id,
        invoice_doc_id,
        statement_doc_id,
        statement_line_id,
        statement_account_id,
    })
}

async fn run_baseline(database_url: &str, suffix: &str) -> Result<()> {
    run_migrations(database_url).await?;
    let pool = connect_database(database_url).await?;
    // Seed des comptes du catalogue (282), comme au démarrage prod.
    assert_eq!(seed_accounts(&pool).await?, 282);

    let admin_token = Uuid::new_v4().simple().to_string();
    let state = AppState::new(pool.clone(), Uuid::new_v4().to_string().into_bytes())?;
    state
        .bootstrap_tokens(vec![TenantCredential {
            tenant_id: format!("baseline-admin-{suffix}"),
            actor_id: "baseline-admin".to_owned(),
            token: admin_token.clone(),
            scopes: vec![ApiScope::Admin],
            country_code: None,
        }])
        .await?;
    let app = router(state);

    let mut snapshot = Map::new();
    let ci = seed_country(
        &app,
        &pool,
        &admin_token,
        suffix,
        "CI",
        CI_FIXTURE,
        &mut snapshot,
    )
    .await?;
    let tg = seed_country(
        &app,
        &pool,
        &admin_token,
        suffix,
        "TG",
        TG_FIXTURE,
        &mut snapshot,
    )
    .await?;

    // Lectures de contrat par pays : settings, statut document, HITL.
    for country in [&ci, &tg] {
        let lower = country.code.to_lowercase();
        capture(
            &mut snapshot,
            &format!("settings_{lower}"),
            StatusCode::OK,
            request(
                app.clone(),
                &country.token,
                "GET",
                &format!("/tenants/{}/settings", country.tenant_id),
                "",
            )
            .await?,
        )?;
        capture(
            &mut snapshot,
            &format!("document_invoice_{lower}"),
            StatusCode::OK,
            request(
                app.clone(),
                &country.token,
                "GET",
                &format!("/documents/{}", country.invoice_doc_id),
                "",
            )
            .await?,
        )?;
        capture(
            &mut snapshot,
            &format!("hitl_list_{lower}"),
            StatusCode::OK,
            request(app.clone(), &country.token, "GET", "/hitl", "").await?,
        )?;
        capture(
            &mut snapshot,
            &format!("hitl_detail_{lower}"),
            StatusCode::OK,
            request(
                app.clone(),
                &country.token,
                "GET",
                &format!("/hitl/{}", country.hitl_task_id),
                "",
            )
            .await?,
        )?;
        capture(
            &mut snapshot,
            &format!("statement_lines_{lower}"),
            StatusCode::OK,
            request(
                app.clone(),
                &country.token,
                "GET",
                &format!(
                    "/tenants/{}/financial-accounts/{}/statement-lines",
                    country.tenant_id, country.statement_account_id
                ),
                "",
            )
            .await?,
        )?;
        let _ = (&country.fixture, &country.statement_doc_id);
    }

    // HITL approve (CI) : la tâche fixture passe POSTED.
    capture(
        &mut snapshot,
        "hitl_approve_ci",
        StatusCode::OK,
        request(
            app.clone(),
            &ci.token,
            "POST",
            &format!("/hitl/{}/approve", ci.hitl_task_id),
            r#"{"note":"baseline approve"}"#,
        )
        .await?,
    )?;
    // HITL correct (TG) : lignes corrigées équilibrées, même total.
    capture(
        &mut snapshot,
        "hitl_correct_tg",
        StatusCode::OK,
        request(
            app.clone(),
            &tg.token,
            "POST",
            &format!("/hitl/{}/correct", tg.hitl_task_id),
            r#"{"note":"baseline correct","lines":[
                {"account_code":"604","debit":"9000","credit":"0","line_role":"PRINCIPAL"},
                {"account_code":"4452","debit":"1620","credit":"0","line_role":"VAT_INPUT"},
                {"account_code":"401","debit":"0","credit":"10620","line_role":"THIRD_PARTY"}
            ]}"#,
        )
        .await?,
    )?;
    // Soumission d'écriture (TG) en confiance basse -> PENDING_HITL,
    // puis rejet de la tâche créée : couvre submit + reject.
    let submitted = capture(
        &mut snapshot,
        "journal_entry_submit_tg",
        StatusCode::CREATED,
        request(
            app.clone(),
            &tg.token,
            "POST",
            &format!("/tenants/{}/journal-entries", tg.tenant_id),
            r#"{"journal_code":"HA","entry_date":"2026-01-08",
                "description":"Ecriture a rejeter baseline TG","confidence_bp":7000,
                "lines":[
                  {"account_code":"604","side":"DEBIT","amount_xof":"5000","line_role":"PRINCIPAL"},
                  {"account_code":"401","side":"CREDIT","amount_xof":"5000","line_role":"THIRD_PARTY"}
                ]}"#,
        )
        .await?,
    )?;
    let reject_task = submitted["hitl_task_id"]
        .as_str()
        .ok_or_else(|| anyhow!("soumission TG: hitl_task_id absent : {submitted}"))?
        .to_owned();
    capture(
        &mut snapshot,
        "hitl_reject_tg",
        StatusCode::OK,
        request(
            app.clone(),
            &tg.token,
            "POST",
            &format!("/hitl/{reject_task}/reject"),
            r#"{"note":"baseline reject"}"#,
        )
        .await?,
    )?;

    // Écritures : liste et détail (CI, après approbation).
    capture(
        &mut snapshot,
        "journal_entries_ci",
        StatusCode::OK,
        request(
            app.clone(),
            &ci.token,
            "GET",
            &format!("/tenants/{}/journal-entries", ci.tenant_id),
            "",
        )
        .await?,
    )?;
    capture(
        &mut snapshot,
        "journal_entry_detail_ci",
        StatusCode::OK,
        request(
            app.clone(),
            &ci.token,
            "GET",
            &format!(
                "/tenants/{}/journal-entries/{}",
                ci.tenant_id, ci.posted_entry_id
            ),
            "",
        )
        .await?,
    )?;
    let _ = &ci.hitl_entry_id;
    let _ = &tg.hitl_entry_id;

    // Rapprochement CI : allocation Mobile Money, principal -9750 et
    // frais 250 séparés, vers l'écriture comptabilisée fixture.
    let allocations_uri = format!(
        "/tenants/{}/statement-lines/{}/allocations",
        ci.tenant_id, ci.statement_line_id
    );
    capture(
        &mut snapshot,
        "allocations_post_ci",
        StatusCode::OK,
        request(
            app.clone(),
            &ci.token,
            "POST",
            &allocations_uri,
            &json!({
                "allocations": [{"entry_id": ci.posted_entry_id, "amount_xof": "-9750"}],
                "fee_amount": "250",
            })
            .to_string(),
        )
        .await?,
    )?;
    capture(
        &mut snapshot,
        "allocations_get_ci",
        StatusCode::OK,
        request(app.clone(), &ci.token, "GET", &allocations_uri, "").await?,
    )?;

    // Rapprochement TG : suggestions puis match 1:1 sur la suggestion.
    capture(
        &mut snapshot,
        "match_suggestions_tg",
        StatusCode::OK,
        request(
            app.clone(),
            &tg.token,
            "GET",
            &format!(
                "/tenants/{}/match-suggestions?statement_line_id={}",
                tg.tenant_id, tg.statement_line_id
            ),
            "",
        )
        .await?,
    )?;
    capture(
        &mut snapshot,
        "match_post_tg",
        StatusCode::OK,
        request(
            app.clone(),
            &tg.token,
            "POST",
            &format!(
                "/tenants/{}/statement-lines/{}/match",
                tg.tenant_id, tg.statement_line_id
            ),
            &json!({"suggestion_id": format!("sug-tg-{suffix}")}).to_string(),
        )
        .await?,
    )?;

    // OpenAPI servi : chemins/méthodes/schémas + empreinte canonique.
    let (status, openapi) = request(app, &ci.token, "GET", "/openapi.json", "").await?;
    if status != StatusCode::OK {
        return Err(anyhow!("GET /openapi.json: statut {status}"));
    }
    let mut paths = Map::new();
    if let Some(map) = openapi["paths"].as_object() {
        let mut keys: Vec<&String> = map.keys().collect();
        keys.sort();
        for key in keys {
            let mut methods: Vec<&String> = map[key]
                .as_object()
                .map(|ops| ops.keys().collect())
                .unwrap_or_default();
            methods.sort();
            paths.insert(key.clone(), json!(methods));
        }
    }
    let mut schemas: Vec<&String> = openapi["components"]["schemas"]
        .as_object()
        .map(|map| map.keys().collect())
        .unwrap_or_default();
    schemas.sort();
    let canonical = serde_json::to_string(&normalize(&openapi, suffix, None))?;
    let digest = Sha256::digest(canonical.as_bytes());
    let openapi_snapshot = json!({
        "openapi": openapi["openapi"],
        "info": openapi["info"],
        "paths": paths,
        "schemas": schemas,
        "sha256_canonical": digest.iter().map(|b| format!("{b:02x}")).collect::<String>(),
    });

    let api_snapshot = normalize(&Value::Object(snapshot), suffix, None);
    check_snapshot(
        "api-contract",
        "api-contract.json",
        API_SNAPSHOT,
        &api_snapshot,
    )?;
    check_snapshot(
        "openapi-contract",
        "openapi-contract.json",
        OPENAPI_SNAPSHOT,
        &normalize(&openapi_snapshot, suffix, None),
    )?;
    Ok(())
}

#[tokio::test]
async fn baseline_sqlite() -> Result<()> {
    let path = std::env::temp_dir().join(format!("ohada-baseline-{}.db", Uuid::new_v4().simple()));
    let database_url = format!("sqlite://{}?mode=rwc", path.display());
    let result = run_baseline(&database_url, "sqlite").await;
    let _ = std::fs::remove_file(&path);
    result
}

#[tokio::test]
#[ignore = "PostgreSQL baseline: set TEST_DATABASE_URL and run with --ignored baseline_postgres"]
async fn baseline_postgres() -> Result<()> {
    let Ok(database_url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("baseline_postgres: TEST_DATABASE_URL absent, baseline ignorée");
        return Ok(());
    };
    if !database_url.starts_with("postgres") {
        return Err(anyhow!(
            "TEST_DATABASE_URL doit pointer sur PostgreSQL, pas SQLite"
        ));
    }
    let suffix = Uuid::new_v4().simple().to_string()[..12].to_owned();
    run_baseline(&database_url, &suffix).await
}
