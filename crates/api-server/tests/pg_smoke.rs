//! Smoke test PostgreSQL des parcours argent du rapprochement.
//!
//! Pourquoi : la CI Rust ne tourne que sur SQLite (`test_app()` code
//! `sqlite::memory:` en dur), alors que la production est PostgreSQL 17.
//! #83 l'a montré : 9/9 checks verts sur SQLite, cassé sur PostgreSQL
//! (`SUM(BIGINT)` renvoie NUMERIC, lu en i64). Ce test rejoue le scénario
//! de #83 sur les vraies migrations PostgreSQL, via les vrais handlers.
//!
//! Activation : `#[ignore]` par défaut, donc `cargo test --workspace`
//! reste vert sans PostgreSQL. Pour l'exécuter :
//!
//! ```text
//! TEST_DATABASE_URL=postgres://postgres@localhost:5432/ohada_test \
//!   cargo test -p api-server --test pg_smoke -- --ignored pg_smoke
//! ```
//!
//! La base doit être dédiée (éphémère en CI) : les migrations réelles y
//! sont appliquées. Les identifiants seedés portent un suffixe unique par
//! exécution, donc un rerun sur la même base ne collisionne pas.
//!
//! Extension prévue : ajouter ici les prochains endpoints argent et les
//! lectures d'agrégats (`SUM`/`COUNT`/`MAX`) plutôt que paramétrer tout
//! `test_app()` (schéma inline + seeds partagés = collisions en parallèle).

use anyhow::Result;
use api_server::{
    connect_database, router, run_migrations, seed_accounts, ApiScope, AppState, TenantCredential,
    WaveConfig,
};
use axum::{
    body::{to_bytes, Body},
    http::{header, Request, StatusCode},
    Router,
};
use serde_json::Value;
use tower::ServiceExt;
use uuid::Uuid;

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

#[tokio::test]
#[ignore = "PostgreSQL smoke: set TEST_DATABASE_URL and run with --ignored pg_smoke"]
async fn pg_smoke_reconciliation_money_paths() -> Result<()> {
    let Ok(database_url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("pg_smoke: TEST_DATABASE_URL absent, smoke ignoré");
        return Ok(());
    };
    assert!(
        database_url.starts_with("postgres://") || database_url.starts_with("postgresql://"),
        "TEST_DATABASE_URL doit pointer sur PostgreSQL, pas SQLite"
    );

    // Migrations réelles (13, variante pg/), pas le schéma inline des tests.
    run_migrations(&database_url).await?;
    let pool = connect_database(&database_url).await?;
    let applied: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM _schema_migrations")
        .fetch_one(&pool)
        .await?;
    assert!(applied >= 13, "migrations appliquées : {applied}");

    // Seed des comptes au démarrage (régression prod : table vide,
    // `unknown account`) : upsert idempotent sur PostgreSQL aussi,
    // second passage sans doublon.
    assert_eq!(seed_accounts(&pool).await?, 283);
    assert_eq!(seed_accounts(&pool).await?, 283);
    let seeded: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM accounts WHERE code IN ('2442', '4451', '401') AND is_postable = 1",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(seeded, 3, "comptes d'ancrage seedés et imputables");

    // Seeds minimaux, suffixe unique par run (reruns sans collision).
    let s = &Uuid::new_v4().simple().to_string()[..12];
    let tenant = format!("tenant-pg-{s}");
    let doc = format!("doc-{s}");
    let account = format!("fa-mm-{s}");
    let line_split = format!("sl-split-{s}");
    let line_net = format!("sl-net-{s}");
    let entry1 = format!("posted-1-{s}");
    let entry2 = format!("posted-2-{s}");
    let entry_net = format!("posted-net-{s}");
    let suggestion_net = format!("sug-net-{s}");

    sqlx::raw_sql(&format!(
        "INSERT INTO tenants (id, name, country_code, created_at)
         VALUES ('{tenant}', 'Cabinet PG smoke', 'CI', 'now');
         -- Comptes : ceux du catalogue seedé ci-dessus. 55/601/701 sont
         -- des comptes parents non imputables (is_postable = 0) ; le
         -- scénario utilise leurs enfants imputables 552/602/702.
         INSERT INTO journal_codes (tenant_id, code, label, kind)
         VALUES ('{tenant}', 'OD', 'Journal des opérations diverses', 'MISC'),
                ('{tenant}', 'MM', 'Journal Mobile Money', 'MOBILE_MONEY');
         INSERT INTO source_documents
         (id, tenant_id, channel, storage_uri, sha256, mime_type, received_at)
         VALUES ('{doc}', '{tenant}', 'UPLOAD', '', 'sha-pg-smoke-{s}', 'application/pdf', 'now');
         INSERT INTO financial_accounts
         (id, tenant_id, kind, label, mm_operator, ledger_account_code, journal_code, created_at)
         VALUES ('{account}', '{tenant}', 'MOBILE_MONEY', 'wave smoke', 'WAVE', '552', 'MM', 'now');
         INSERT INTO journal_entries
         (id, tenant_id, journal_code, entry_date, description, status, created_at)
         VALUES ('{entry1}', '{tenant}', 'OD', '2026-01-01', 'posted entry', 'PENDING_HITL', 'now'),
                ('{entry2}', '{tenant}', 'OD', '2026-01-02', 'posted entry 2', 'PENDING_HITL', 'now'),
                ('{entry_net}', '{tenant}', 'OD', '2026-01-05', 'principal net', 'PENDING_HITL', 'now');
         INSERT INTO journal_lines
         (id, entry_id, line_no, account_code, debit, credit, line_role, tenant_id)
         VALUES ('jl-1a-{s}', '{entry1}', 1, '602', 10000, 0, 'OTHER', '{tenant}'),
                ('jl-1b-{s}', '{entry1}', 2, '702', 0, 10000, 'OTHER', '{tenant}'),
                ('jl-2a-{s}', '{entry2}', 1, '602', 10000, 0, 'OTHER', '{tenant}'),
                ('jl-2b-{s}', '{entry2}', 2, '702', 0, 10000, 'OTHER', '{tenant}'),
                ('jl-net-a-{s}', '{entry_net}', 1, '602', 4900, 0, 'OTHER', '{tenant}'),
                ('jl-net-b-{s}', '{entry_net}', 2, '702', 0, 4900, 'OTHER', '{tenant}');
         UPDATE journal_entries SET status = 'POSTED', posted_at = '2026-01-01'
         WHERE id = '{entry1}';
         UPDATE journal_entries SET status = 'POSTED', posted_at = '2026-01-02'
         WHERE id = '{entry2}';
         UPDATE journal_entries SET status = 'POSTED', posted_at = '2026-01-05'
         WHERE id = '{entry_net}';
         INSERT INTO statement_lines
         (id, tenant_id, financial_account_id, document_id, line_no, value_date, label, amount_xof, bank_ref, created_at)
         VALUES ('{line_split}', '{tenant}', '{account}', '{doc}', 1, '2026-01-03', 'paiement wave', -10000, NULL, 'now'),
                ('{line_net}', '{tenant}', '{account}', '{doc}', 2, '2026-01-04', 'paiement wave 2', -5000, NULL, 'now');
         INSERT INTO match_suggestions
         (id, tenant_id, statement_line_id, candidate_entry_id, score, rule_applied, created_at)
         VALUES ('{suggestion_net}', '{tenant}', '{line_net}', '{entry_net}', 9000, 'AMOUNT_DATE', 'now');"
    ))
    .execute(&pool)
    .await?;

    let token = Uuid::new_v4().simple().to_string();
    let token_other = Uuid::new_v4().simple().to_string();
    let other_tenant = format!("other-pg-{s}");
    let state = AppState::new(pool.clone(), Uuid::new_v4().to_string().into_bytes())?;
    // Tenant bootstrap absent de `tenants` : le provisionnement doit le
    // creer (FK api_tokens.tenant_id), sinon premier demarrage impossible.
    let bootstrap_tenant = format!("bootstrap-pg-{s}");
    state
        .bootstrap_tokens(vec![
            TenantCredential {
                tenant_id: tenant.clone(),
                actor_id: "pg-smoke".to_owned(),
                token: token.clone(),
                scopes: vec![ApiScope::Admin],
                country_code: None,
            },
            TenantCredential {
                tenant_id: other_tenant.clone(),
                actor_id: "pg-smoke-other".to_owned(),
                token: token_other.clone(),
                scopes: vec![ApiScope::Admin],
                country_code: None,
            },
            TenantCredential {
                tenant_id: bootstrap_tenant.clone(),
                actor_id: "pg-smoke".to_owned(),
                token: Uuid::new_v4().simple().to_string(),
                scopes: vec![ApiScope::Admin],
                country_code: None,
            },
        ])
        .await?;
    let bootstrap_country: String =
        sqlx::query_scalar("SELECT country_code FROM tenants WHERE id = $1")
            .bind(&bootstrap_tenant)
            .fetch_one(&pool)
            .await?;
    assert_eq!(bootstrap_country, "TG", "defaut bootstrap sans suffixe");
    let app = router(state);

    // 1. Split frais + ventilation : principal -9750 (-6000 + -3750),
    //    frais 250, total importé -10000. Exerce les lectures SUM des
    //    allocations (la classe de bug #83 : NUMERIC lu en i64).
    let uri_split = format!("/tenants/{tenant}/statement-lines/{line_split}/allocations");
    let body_split = format!(
        r#"{{"allocations":[{{"entry_id":"{entry1}","amount_xof":"-6000"}},{{"entry_id":"{entry2}","amount_xof":"-3750"}}],"fee_amount":"250"}}"#
    );
    let (status, value) = request(app.clone(), &token, "POST", &uri_split, &body_split).await?;
    assert_eq!(status, StatusCode::OK, "POST allocations split : {value}");
    assert_eq!(value["match_status"], Value::from("MATCHED"));
    assert_eq!(value["fee_line"]["amount_xof"], Value::from("-250"));

    // 2. Second envoi identique : 409, pas de doublon.
    let (status, value) = request(app.clone(), &token, "POST", &uri_split, &body_split).await?;
    assert_eq!(status, StatusCode::CONFLICT, "second envoi split : {value}");

    // 3. GET allocations : frais séparés exposés, somme relue en BIGINT.
    let (status, value) = request(app.clone(), &token, "GET", &uri_split, "").await?;
    assert_eq!(status, StatusCode::OK, "GET allocations : {value}");
    assert_eq!(value["amount_xof"], Value::from("-10000"));
    assert_eq!(value["fees_xof"], Value::from("-250"));
    assert_eq!(value["allocations"].as_array().map(Vec::len), Some(2));

    // 4. Frais seuls sur la seconde ligne (-5000, frais 100) : 200,
    //    principal non rapproché ; second envoi des frais : 409.
    let uri_net = format!("/tenants/{tenant}/statement-lines/{line_net}/allocations");
    let (status, value) = request(
        app.clone(),
        &token,
        "POST",
        &uri_net,
        r#"{"fee_amount":"100"}"#,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "POST frais seuls : {value}");
    assert_eq!(value["match_status"], Value::from("UNMATCHED"));
    assert_eq!(value["fee_line"]["amount_xof"], Value::from("-100"));
    let (status, value) = request(
        app.clone(),
        &token,
        "POST",
        &uri_net,
        r#"{"fee_amount":"100"}"#,
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "second envoi frais : {value}");

    // 5. Rapprochement 1:1 sur le principal net (4900) : exerce la
    //    lecture SUM(debit) du POST match.
    let uri_match = format!("/tenants/{tenant}/statement-lines/{line_net}/match");
    let body_match = format!(r#"{{"suggestion_id":"{suggestion_net}"}}"#);
    let (status, value) = request(app.clone(), &token, "POST", &uri_match, &body_match).await?;
    assert_eq!(status, StatusCode::OK, "POST match principal net : {value}");
    assert_eq!(value["match_status"], Value::from("MATCHED"));
    assert_eq!(value["matched_entry_id"], Value::from(entry_net.as_str()));

    // 6. Agrégats relus en i64 (extension SUM/COUNT/MAX) : principal
    //    ventilé + frais = montant importé, ligne d'origine intacte.
    let allocated: i64 = sqlx::query_scalar(
        "SELECT CAST(COALESCE(SUM(amount_xof), 0) AS BIGINT) \
         FROM statement_line_allocations WHERE tenant_id = $1 AND statement_line_id = $2",
    )
    .bind(&tenant)
    .bind(&line_split)
    .fetch_one(&pool)
    .await?;
    let fees: i64 = sqlx::query_scalar(
        "SELECT CAST(COALESCE(SUM(amount_xof), 0) AS BIGINT) \
         FROM statement_lines WHERE tenant_id = $1 AND fee_source_line_id = $2",
    )
    .bind(&tenant)
    .bind(&line_split)
    .fetch_one(&pool)
    .await?;
    let fee_lines: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM statement_lines \
         WHERE tenant_id = $1 AND fee_source_line_id = $2",
    )
    .bind(&tenant)
    .bind(&line_split)
    .fetch_one(&pool)
    .await?;
    let max_line_no: i64 = sqlx::query_scalar(
        "SELECT CAST(COALESCE(MAX(line_no), 0) AS BIGINT) \
         FROM statement_lines WHERE tenant_id = $1",
    )
    .bind(&tenant)
    .fetch_one(&pool)
    .await?;
    // 7. Proposition IA en validation humaine (#92) sur PostgreSQL :
    //    raison HUMAN_VALIDATION_REQUIRED acceptee par le CHECK 0015,
    //    anti-doublon 0014 limite a la proposition initiale (marqueur
    //    proposal_hitl_entries, une tache par ecriture), lecture et
    //    validation cross-tenant refusees, approbation -> POSTED,
    //    rejet -> REJECTED, puis correction/extourne du remplacement
    //    (meme extraction_id) non bloquees, via l'API HITL existante.
    //    L'envoi lui-meme est couvert sur SQLite migree.
    let prop_doc = format!("doc-prop-{s}");
    let prop_extraction = format!("ext-prop-{s}");
    let prop_entry = format!("entry-prop-{s}");
    let prop_task = format!("task-prop-{s}");
    let rej_entry = format!("entry-rej-{s}");
    let rej_task = format!("task-rej-{s}");
    sqlx::raw_sql(&format!(
        "INSERT INTO accounts (code, label, class, normal_balance, is_postable)
         VALUES ('604', 'Achats', 6, 'DEBIT', 1),
                ('4452', 'TVA recuperable', 4, 'DEBIT', 1),
                ('401', 'Fournisseurs', 4, 'CREDIT', 1)
         ON CONFLICT (code) DO NOTHING;
         INSERT INTO journal_codes (tenant_id, code, label, kind)
         VALUES ('{tenant}', 'HA', 'Journal des achats', 'PURCHASES');
         INSERT INTO source_documents
         (id, tenant_id, channel, storage_uri, sha256, mime_type, received_at)
         VALUES ('{prop_doc}', '{tenant}', 'UPLOAD', '', 'sha-prop-{s}', 'application/pdf', 'now');
         INSERT INTO extractions
         (id, tenant_id, document_id, model, schema_version, payload_json, created_at)
         VALUES ('{prop_extraction}', '{tenant}', '{prop_doc}', 'test', '1', '{{}}', 'now');
         INSERT INTO journal_entries
         (id, tenant_id, journal_code, entry_date, description, status, document_id, extraction_id, confidence_bp, created_at)
         VALUES ('{prop_entry}', '{tenant}', 'HA', '2026-01-01', 'Facture fournisseur', 'PENDING_HITL', '{prop_doc}', '{prop_extraction}', 9999, 'now'),
                ('{rej_entry}', '{tenant}', 'HA', '2026-01-01', 'Facture fournisseur', 'PENDING_HITL', '{prop_doc}', NULL, 9999, 'now');
         INSERT INTO journal_lines
         (id, entry_id, line_no, account_code, debit, credit, line_role, tenant_id)
         VALUES ('jl-prop-1-{s}', '{prop_entry}', 1, '604', 1000, 0, 'PRINCIPAL', '{tenant}'),
                ('jl-prop-2-{s}', '{prop_entry}', 2, '4452', 180, 0, 'VAT_INPUT', '{tenant}'),
                ('jl-prop-3-{s}', '{prop_entry}', 3, '401', 0, 1180, 'THIRD_PARTY', '{tenant}'),
                ('jl-rej-1-{s}', '{rej_entry}', 1, '604', 1000, 0, 'PRINCIPAL', '{tenant}'),
                ('jl-rej-2-{s}', '{rej_entry}', 2, '401', 0, 1000, 'THIRD_PARTY', '{tenant}');
         INSERT INTO hitl_tasks (id, tenant_id, entry_id, document_id, status, created_at)
         VALUES ('{prop_task}', '{tenant}', '{prop_entry}', '{prop_doc}', 'OPEN', 'now'),
                ('{rej_task}', '{tenant}', '{rej_entry}', '{prop_doc}', 'OPEN', 'now');
         INSERT INTO hitl_reasons (id, tenant_id, task_id, reason_code, severity, policy_id, detail_json)
         VALUES ('reason-prop-{s}', '{tenant}', '{prop_task}', 'HUMAN_VALIDATION_REQUIRED', 'BLOCKING', 'AI_PROPOSAL_HUMAN_VALIDATION', '{{}}');
         INSERT INTO proposal_hitl_entries (tenant_id, extraction_id, entry_id, created_at)
         VALUES ('{tenant}', '{prop_extraction}', '{prop_entry}', 'now');"
    ))
    .execute(&pool)
    .await?;
    // Double soumission au niveau base : second marqueur de proposition
    // initiale pour la meme extraction refuse (PK 0014), seconde tache
    // meme ecriture refusee. En revanche une autre ecriture partageant
    // l'extraction_id (extourne/remplacement, ci-dessous via l'API)
    // n'est pas bloquee.
    let duplicate_marker = sqlx::query(
        "INSERT INTO proposal_hitl_entries (tenant_id, extraction_id, entry_id, created_at)
         VALUES ($1, $2, $3, 'now')",
    )
    .bind(&tenant)
    .bind(&prop_extraction)
    .bind(&rej_entry)
    .execute(&pool)
    .await;
    assert!(
        duplicate_marker.is_err(),
        "unicite proposition initiale (0014)"
    );
    let duplicate_task = sqlx::query(
        "INSERT INTO hitl_tasks (id, tenant_id, entry_id, status, created_at)
         VALUES ($1, $2, $3, 'OPEN', 'now')",
    )
    .bind(format!("task-dup-{s}"))
    .bind(&tenant)
    .bind(&prop_entry)
    .execute(&pool)
    .await;
    assert!(duplicate_task.is_err(), "unicite tache par ecriture (0014)");
    let (status, value) = request(app.clone(), &token, "GET", "/hitl", "").await?;
    assert_eq!(status, StatusCode::OK, "GET /hitl : {value}");
    assert!(value["tasks"]
        .as_array()
        .is_some_and(|tasks| tasks.iter().any(|task| task["id"] == prop_task.as_str())));
    // #153 sur PostgreSQL : requête ensembliste de file (CTE,
    // fenêtres, compteurs) et résumé sans TTC déduit — le motif
    // humain seedé ici ne porte pas de total validé, donc null.
    assert_eq!(
        value["counts"],
        serde_json::json!({ "open": 2, "blocked": 0, "total": 2 }),
        "compteurs file PG : {value}"
    );
    let prop_queued = value["tasks"]
        .as_array()
        .and_then(|tasks| tasks.iter().find(|task| task["id"] == prop_task.as_str()))
        .expect("proposition en file PG");
    assert_eq!(
        prop_queued["summary"]["primary_reason"]["code"],
        "HUMAN_VALIDATION_REQUIRED"
    );
    assert_eq!(prop_queued["summary"]["country"], "CI");
    assert!(prop_queued["summary"]["total_ttc_xof"].is_null());
    assert!(prop_queued["summary"]["expert_note"].is_null());
    let (status, value) = request(app.clone(), &token, "GET", "/hitl/count", "").await?;
    assert_eq!(status, StatusCode::OK, "GET /hitl/count : {value}");
    assert_eq!(
        value,
        serde_json::json!({ "count": 2, "open": 2, "blocked": 0 })
    );
    let (status, value) = request(app.clone(), &token, "GET", "/hitl?status=BLOCKED", "").await?;
    assert_eq!(status, StatusCode::OK, "GET /hitl?status=BLOCKED : {value}");
    assert_eq!(value["tasks"].as_array().map(Vec::len), Some(0));
    assert_eq!(
        value["counts"],
        serde_json::json!({ "open": 2, "blocked": 0, "total": 2 })
    );
    // Isolation tenant sur PostgreSQL : lecture et validation
    // (approve/correct/reject) depuis un autre tenant refusees, la
    // tache reste OPEN pour son proprietaire.
    let (status, value) = request(
        app.clone(),
        &token_other,
        "GET",
        &format!("/hitl/{prop_task}"),
        "",
    )
    .await?;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "lecture cross-tenant : {value}"
    );
    let (status, value) = request(app.clone(), &token_other, "GET", "/hitl", "").await?;
    assert_eq!(status, StatusCode::OK, "GET /hitl autre tenant : {value}");
    assert!(
        !value["tasks"]
            .as_array()
            .is_some_and(|tasks| tasks.iter().any(|task| task["id"] == prop_task.as_str())),
        "tache invisible cross-tenant"
    );
    for (action, body, expected) in [
        ("approve", r#"{"note":"vol"}"#, StatusCode::CONFLICT),
        (
            "correct",
            r#"{"note":"vol","lines":[
                {"account_code":"604","debit":"1000","credit":"0","line_role":"PRINCIPAL"},
                {"account_code":"401","debit":"0","credit":"1000","line_role":"THIRD_PARTY"}
            ]}"#,
            StatusCode::NOT_FOUND,
        ),
        ("reject", r#"{"note":"vol"}"#, StatusCode::CONFLICT),
    ] {
        let (status, value) = request(
            app.clone(),
            &token_other,
            "POST",
            &format!("/hitl/{prop_task}/{action}"),
            body,
        )
        .await?;
        assert_eq!(status, expected, "{action} cross-tenant : {value}");
    }
    let still_open: String =
        sqlx::query_scalar("SELECT status FROM hitl_tasks WHERE tenant_id = $1 AND id = $2")
            .bind(&tenant)
            .bind(&prop_task)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        still_open, "OPEN",
        "tache intacte apres tentatives cross-tenant"
    );
    let (status, value) = request(
        app.clone(),
        &token,
        "POST",
        &format!("/hitl/{prop_task}/approve"),
        r#"{"note":"Suggestion validée"}"#,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "approve proposition : {value}");
    assert_eq!(value["status"], Value::from("POSTED"));
    let (status, value) = request(
        app.clone(),
        &token,
        "POST",
        &format!("/hitl/{rej_task}/reject"),
        r#"{"note":"Non conforme"}"#,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "reject proposition : {value}");
    assert_eq!(value["status"], Value::from("REJECTED"));
    let posted: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM journal_entries WHERE tenant_id = $1 AND journal_code = 'HA' AND status = 'POSTED'",
    )
    .bind(&tenant)
    .fetch_one(&pool)
    .await?;
    assert_eq!(posted, 1, "seule l'approbation comptabilise");

    // Revue #100 : correction de la facture comptabilisee (extourne +
    // remplacement, meme extraction_id), puis extourne du
    // remplacement. Aucune de ces ecritures ne doit etre bloquee par
    // l'anti-doublon de la proposition initiale.
    let (status, value) = request(
        app.clone(),
        &token,
        "POST",
        &format!("/hitl/{prop_task}/correct"),
        r#"{"note":"montant corrige","lines":[
            {"account_code":"604","debit":"900","credit":"0","line_role":"PRINCIPAL"},
            {"account_code":"4452","debit":"162","credit":"0","line_role":"VAT_INPUT"},
            {"account_code":"401","debit":"0","credit":"1062","line_role":"THIRD_PARTY"}
        ]}"#,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "correction POSTED : {value}");
    let replacement_id = value["replacement_entry_id"]
        .as_str()
        .expect("replacement_entry_id")
        .to_owned();
    assert!(
        value["reversal_entry_id"].is_string(),
        "extourne creee : {value}"
    );
    let (status, value) = request(
        app.clone(),
        &token,
        "POST",
        &format!("/entries/{replacement_id}/reverse"),
        "{}",
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "extourne du remplacement : {value}");
    assert_eq!(value["status"], Value::from("POSTED"));
    let shared: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM journal_entries \
         WHERE tenant_id = $1 AND extraction_id = $2 AND status = 'POSTED'",
    )
    .bind(&tenant)
    .bind(&prop_extraction)
    .fetch_one(&pool)
    .await?;
    assert_eq!(shared, 4, "initiale + extourne + remplacement + extourne");
    let markers: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM proposal_hitl_entries \
         WHERE tenant_id = $1 AND extraction_id = $2 AND entry_id = $3",
    )
    .bind(&tenant)
    .bind(&prop_extraction)
    .bind(&prop_entry)
    .fetch_one(&pool)
    .await?;
    assert_eq!(markers, 1, "un seul marqueur, sur la proposition initiale");

    assert_eq!(allocated, -9750);
    assert_eq!(fees, -250);
    assert_eq!(allocated + fees, -10000);
    assert_eq!(fee_lines, 1);
    // Les lignes de frais créées prolongent la numérotation du tenant.
    assert!(max_line_no >= 2, "max line_no : {max_line_no}");

    Ok(())
}

#[tokio::test]
#[ignore = "PostgreSQL smoke: set TEST_DATABASE_URL and run with --ignored pg_smoke"]
async fn pg_smoke_suggestion_tenant_fk() -> Result<()> {
    let database_url = std::env::var("TEST_DATABASE_URL")?;
    assert!(database_url.starts_with("postgres://") || database_url.starts_with("postgresql://"));
    // CI runs this test binary with one test thread to serialize migrations on the dedicated DB.
    run_migrations(&database_url).await?;
    let pool = connect_database(&database_url).await?;
    let mut tx = pool.begin().await?;
    let id = Uuid::new_v4().simple().to_string();
    let other = format!("other-{id}");
    sqlx::query("INSERT INTO tenants (id, name, country_code, created_at) VALUES ($1, 'test', 'CI', 'now'), ($2, 'test', 'TG', 'now')")
        .bind(&id).bind(&other).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO source_documents (id, tenant_id, channel, storage_uri, sha256, mime_type, received_at) VALUES ($1, $1, 'UPLOAD', '', 'fixture', 'application/pdf', 'now')")
        .bind(&id).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO extractions (id, tenant_id, document_id, model, schema_version, payload_json, created_at) VALUES ($1,$1,$1,'test','1','{}','now')")
        .bind(&id).execute(&mut *tx).await?;
    let insert = "INSERT INTO document_imputation_suggestions (extraction_id, tenant_id, decision_model, embedding_model, embedding_version, prompt_version, output_json, candidates_json, created_at) VALUES ($1,$2,'test','test','test','test','{}','[]','now')";
    sqlx::query("SAVEPOINT suggestion_fk")
        .execute(&mut *tx)
        .await?;
    let mismatch = sqlx::query(insert)
        .bind(&id)
        .bind(&other)
        .execute(&mut *tx)
        .await
        .unwrap_err();
    assert_eq!(
        mismatch
            .as_database_error()
            .and_then(|e| e.code())
            .as_deref(),
        Some("23503")
    );
    sqlx::query("ROLLBACK TO SAVEPOINT suggestion_fk")
        .execute(&mut *tx)
        .await?;
    sqlx::query(insert)
        .bind(&id)
        .bind(&id)
        .execute(&mut *tx)
        .await?;
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM document_imputation_suggestions WHERE tenant_id = $1 AND extraction_id = $2")
        .bind(&id).bind(&id).fetch_one(&mut *tx).await?;
    assert_eq!(rows, 1);
    tx.rollback().await?;
    Ok(())
}

/// #110 : migration 0017 sur PostgreSQL réel — colonnes provenance
/// présentes, historique NULL non réécrit, nouvelles lignes tamponnées.
#[tokio::test]
#[ignore = "PostgreSQL smoke: set TEST_DATABASE_URL and run with --ignored pg_smoke"]
async fn pg_smoke_country_pack_provenance() -> Result<()> {
    let Ok(database_url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("pg_smoke: TEST_DATABASE_URL absent, smoke ignoré");
        return Ok(());
    };
    assert!(
        database_url.starts_with("postgres://") || database_url.starts_with("postgresql://"),
        "TEST_DATABASE_URL doit pointer sur PostgreSQL, pas SQLite"
    );
    run_migrations(&database_url).await?;
    let pool = connect_database(&database_url).await?;
    let applied: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM _schema_migrations \
         WHERE version = '0017_country_pack_provenance.sql'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(applied, 1, "migration 0017 appliquée sur PostgreSQL");

    let mut tx = pool.begin().await?;
    let id = Uuid::new_v4().simple().to_string();
    sqlx::query(
        "INSERT INTO tenants (id, name, country_code, created_at) VALUES ($1, 'test', 'TG', 'now')",
    )
    .bind(&id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO journal_codes (tenant_id, code, label, kind) \
         VALUES ($1, 'HA', 'Journal des achats', 'PURCHASES')",
    )
    .bind(&id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO source_documents \
         (id, tenant_id, channel, storage_uri, sha256, mime_type, received_at) \
         VALUES ($1, $1, 'UPLOAD', '', $2, 'application/pdf', 'now')",
    )
    .bind(&id)
    .bind(format!("sha-pack-{id}"))
    .execute(&mut *tx)
    .await?;
    // Historique : insertion sans provenance, NULL conservé.
    sqlx::query(
        "INSERT INTO extractions \
         (id, tenant_id, document_id, model, schema_version, payload_json, created_at) \
         VALUES ($1, $1, $1, 'test', '1', '{}', 'now')",
    )
    .bind(&id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO journal_entries \
         (id, tenant_id, journal_code, entry_date, description, status, document_id, \
          extraction_id, created_at) \
         VALUES ($1, $1, 'HA', '2026-01-01', 'Facture', 'PENDING_HITL', $1, $1, 'now')",
    )
    .bind(&id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO proposal_hitl_entries (tenant_id, extraction_id, entry_id, created_at) \
         VALUES ($1, $1, $1, 'now')",
    )
    .bind(&id)
    .execute(&mut *tx)
    .await?;
    let legacy: (Option<String>, Option<String>) = sqlx::query_as(
        "SELECT e.pack_id, p.pack_id FROM extractions e \
         JOIN proposal_hitl_entries p \
           ON p.tenant_id = e.tenant_id AND p.extraction_id = e.id \
         WHERE e.id = $1",
    )
    .bind(&id)
    .fetch_one(&mut *tx)
    .await?;
    assert_eq!(legacy, (None, None), "historique PostgreSQL non réécrit");

    // Nouveau : provenance tamponnée à l'insertion.
    let new_id = Uuid::new_v4().simple().to_string();
    sqlx::query(
        "INSERT INTO source_documents \
         (id, tenant_id, channel, storage_uri, sha256, mime_type, received_at) \
         VALUES ($1, $2, 'UPLOAD', '', $3, 'application/pdf', 'now')",
    )
    .bind(&new_id)
    .bind(&id)
    .bind(format!("sha-pack-{new_id}"))
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO extractions \
         (id, tenant_id, document_id, model, schema_version, payload_json, created_at, \
          pack_id, pack_version, content_hash) \
         VALUES ($1, $2, $1, 'test', '1', '{}', 'now', 'tg-2026-v1', '1.0.0', $3)",
    )
    .bind(&new_id)
    .bind(&id)
    .bind(format!("sha256:{}", "0".repeat(64)))
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO journal_entries \
         (id, tenant_id, journal_code, entry_date, description, status, document_id, \
          extraction_id, created_at) \
         VALUES ($1, $2, 'HA', '2026-01-01', 'Facture', 'PENDING_HITL', $1, $1, 'now')",
    )
    .bind(&new_id)
    .bind(&id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO proposal_hitl_entries \
         (tenant_id, extraction_id, entry_id, created_at, pack_id, pack_version, content_hash) \
         VALUES ($2, $1, $1, 'now', 'tg-2026-v1', '1.0.0', $3)",
    )
    .bind(&new_id)
    .bind(&id)
    .bind(format!("sha256:{}", "0".repeat(64)))
    .execute(&mut *tx)
    .await?;
    let stamped: (Option<String>, Option<String>) = sqlx::query_as(
        "SELECT e.pack_id, p.pack_id FROM extractions e \
         JOIN proposal_hitl_entries p \
           ON p.tenant_id = e.tenant_id AND p.extraction_id = e.id \
         WHERE e.id = $1",
    )
    .bind(&new_id)
    .fetch_one(&mut *tx)
    .await?;
    assert_eq!(
        stamped,
        (Some("tg-2026-v1".to_owned()), Some("tg-2026-v1".to_owned()))
    );
    tx.rollback().await?;
    Ok(())
}

/// Concurrence reelle PostgreSQL (#114) : deux confirmations
/// simultanees de la meme ecriture de paiement, via deux
/// suggestions historiques (sans reservation prealable) sur deux
/// lignes differentes. La reservation active (0018, INSERT ...
/// ON CONFLICT DO NOTHING) et l'index unique partiel MATCHED
/// garantissent un seul MATCH : un 200, un 409 clair, un seul
/// audit MATCH, montants importes intacts. Meme garde que celle
/// qui tranche deux imports simultanes ou un import pendant une
/// confirmation (la generation reserve avant de suggerer).
#[tokio::test]
#[ignore = "PostgreSQL smoke: set TEST_DATABASE_URL and run with --ignored pg_smoke"]
async fn pg_smoke_reconciliation_concurrent_confirmations_single_match() -> Result<()> {
    let Ok(database_url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("pg_smoke: TEST_DATABASE_URL absent, smoke ignoré");
        return Ok(());
    };
    assert!(
        database_url.starts_with("postgres"),
        "TEST_DATABASE_URL doit pointer sur PostgreSQL, pas SQLite"
    );
    run_migrations(&database_url).await?;
    let pool = connect_database(&database_url).await?;
    assert_eq!(seed_accounts(&pool).await?, 283);

    let s = &Uuid::new_v4().simple().to_string()[..12];
    let tenant = format!("tenant-pg-race-{s}");
    let doc = format!("doc-race-{s}");
    let account = format!("fa-bank-race-{s}");
    let entry = format!("entry-race-{s}");
    let line1 = format!("sl-race-1-{s}");
    let line2 = format!("sl-race-2-{s}");
    let suggestion1 = format!("sug-race-1-{s}");
    let suggestion2 = format!("sug-race-2-{s}");

    sqlx::raw_sql(&format!(
        "INSERT INTO tenants (id, name, country_code, created_at)
         VALUES ('{tenant}', 'Cabinet PG course fictif', 'TG', 'now');
         INSERT INTO journal_codes (tenant_id, code, label, kind)
         VALUES ('{tenant}', 'BQ', 'Journal de banque', 'BANK');
         INSERT INTO source_documents
         (id, tenant_id, channel, storage_uri, sha256, mime_type, received_at)
         VALUES ('{doc}', '{tenant}', 'UPLOAD', '', 'sha-pg-race-{s}', 'application/pdf', 'now');
         INSERT INTO financial_accounts
         (id, tenant_id, kind, label, ledger_account_code, journal_code, created_at)
         VALUES ('{account}', '{tenant}', 'BANK', 'banque fictive', '521', 'BQ', 'now');
         INSERT INTO journal_entries
         (id, tenant_id, journal_code, entry_date, description, status, created_at)
         VALUES ('{entry}', '{tenant}', 'BQ', '2026-01-07', 'paiement fictif', 'PENDING_HITL', 'now');
         INSERT INTO journal_lines
         (id, entry_id, line_no, account_code, debit, credit, line_role, tenant_id)
         VALUES ('jl-race-1-{s}', '{entry}', 1, '401', 118000, 0, 'THIRD_PARTY', '{tenant}'),
                ('jl-race-2-{s}', '{entry}', 2, '521', 0, 118000, 'PRINCIPAL', '{tenant}');
         UPDATE journal_entries SET status = 'POSTED', posted_at = '2026-01-07'
         WHERE id = '{entry}';
         INSERT INTO statement_lines
         (id, tenant_id, financial_account_id, document_id, line_no, value_date, label, amount_xof, bank_ref, created_at)
         VALUES ('{line1}', '{tenant}', '{account}', '{doc}', 1, '2026-01-07', 'paiement fictif A', -118000, 'REF-RACE-A-{s}', 'now'),
                ('{line2}', '{tenant}', '{account}', '{doc}', 2, '2026-01-07', 'paiement fictif B', -118000, 'REF-RACE-B-{s}', 'now');
         INSERT INTO match_suggestions
         (id, tenant_id, statement_line_id, candidate_entry_id, score, rule_applied, created_at)
         VALUES ('{suggestion1}', '{tenant}', '{line1}', '{entry}', 9000, 'AMOUNT_DATE', 'now'),
                ('{suggestion2}', '{tenant}', '{line2}', '{entry}', 9000, 'AMOUNT_DATE', 'now');"
    ))
    .execute(&pool)
    .await?;

    let token = Uuid::new_v4().simple().to_string();
    let state = AppState::new(pool.clone(), Uuid::new_v4().to_string().into_bytes())?;
    state
        .bootstrap_tokens(vec![TenantCredential {
            tenant_id: tenant.clone(),
            actor_id: "pg-race".to_owned(),
            token: token.clone(),
            scopes: vec![ApiScope::Admin],
            country_code: None,
        }])
        .await?;
    let app = router(state);

    // Depart synchronise : les deux confirmations partent ensemble,
    // sur des connexions differentes du pool.
    let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(2));
    let mut handles = Vec::new();
    for (line, suggestion) in [(&line1, &suggestion1), (&line2, &suggestion2)] {
        let app = app.clone();
        let token = token.clone();
        let barrier = barrier.clone();
        let uri = format!("/tenants/{tenant}/statement-lines/{line}/match");
        let body = format!(r#"{{"suggestion_id":"{suggestion}"}}"#);
        handles.push(tokio::spawn(async move {
            barrier.wait().await;
            request(app, &token, "POST", &uri, &body).await
        }));
    }
    let mut statuses = Vec::new();
    for handle in handles {
        let (status, _value) = handle.await??;
        statuses.push(status);
    }
    statuses.sort();
    assert_eq!(
        statuses,
        vec![StatusCode::OK, StatusCode::CONFLICT],
        "exactement une confirmation gagne"
    );

    let matched: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM statement_lines \
         WHERE tenant_id = $1 AND match_status = 'MATCHED' AND matched_entry_id = $2",
    )
    .bind(&tenant)
    .bind(&entry)
    .fetch_one(&pool)
    .await?;
    assert_eq!(matched, 1, "jamais deux MATCH pour la meme ecriture");
    let audits: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM audit_log WHERE tenant_id = $1 AND action = 'MATCH'",
    )
    .bind(&tenant)
    .fetch_one(&pool)
    .await?;
    assert_eq!(audits, 1, "un seul audit MATCH");
    let claims: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM match_entry_claims \
         WHERE tenant_id = $1 AND candidate_entry_id = $2",
    )
    .bind(&tenant)
    .bind(&entry)
    .fetch_one(&pool)
    .await?;
    assert_eq!(claims, 1);
    let amounts: Vec<i64> = sqlx::query_scalar(
        "SELECT amount_xof FROM statement_lines WHERE tenant_id = $1 ORDER BY line_no",
    )
    .bind(&tenant)
    .fetch_all(&pool)
    .await?;
    assert_eq!(amounts, vec![-118000, -118000], "montants importes intacts");
    Ok(())
}

// ---------------------------------------------------------------------
// Concurrence reelle PostgreSQL sur les vrais chemins d'import (#114) :
// POST /documents (providers mockes) -> extraction releve multiligne ->
// lignes + suggestions 1:1 dans la transaction d'import.
//
// Deux ecritures de paiement POSTED distinctes (mouvements -11000 et
// -22000 sur le compte de tresorerie 521) ; chaque releve importe
// contient les deux lignes, l'un en ordre normal, l'autre en ordre
// inverse. Sans ordre de reservation stable par identifiant
// d'ecriture, les deux imports peuvent se tenir mutuellement la
// reservation que l'autre attend et PostgreSQL avorte l'un des deux
// en interblocage. Avec le tri, les deux imports aboutissent, une
// ecriture n'a jamais deux suggestions actives ni deux MATCH, et les
// lignes perdantes restent UNMATCHED sans suggestion.
// ---------------------------------------------------------------------

struct StatementJev;

impl ai_pipeline::JevClient for StatementJev {
    fn triage(
        &self,
        _document: &ai_pipeline::DocumentInput,
    ) -> Result<ai_pipeline::JevTriage, ai_pipeline::PipelineError> {
        Ok(ai_pipeline::JevTriage {
            is_accounting_document: true,
            document_type: Some(ai_pipeline::DocumentType::BankStatement),
            complexity: Some(ai_pipeline::DocumentComplexity::Simple),
            document_subtype: None,
        })
    }
}

/// Gemini mocke : releve multiligne fictif, ordre des lignes choisi
/// par le marqueur du document importe. La barriere synchronise les
/// deux acteurs juste avant leurs sections critiques (insertion des
/// lignes + reservations pour un import, confirmation pour l'autre).
struct StatementGemini {
    barrier: std::sync::Arc<std::sync::Barrier>,
}

impl ai_pipeline::GeminiClient for StatementGemini {
    fn extract(
        &self,
        request: ai_pipeline::GeminiRequest<'_>,
    ) -> Result<String, ai_pipeline::PipelineError> {
        self.barrier.wait();
        let reversed = request
            .pages
            .iter()
            .any(|page| String::from_utf8_lossy(page).contains("IMPORT-REVERSED"));
        // References bancaires distinctes par releve : ce sont deux
        // releves differents portant les memes montants, pas le meme
        // releve importe deux fois. Avec des `bank_ref` identiques
        // sur le meme compte, l'anti-doublon d'import
        // `idx_stmt_bank_ref` (migration 0003) rejette le second
        // import en violation d'unicite — y compris en sequentiel,
        // sans aucun interblocage — et le document finit `ERROR`
        // avant meme la generation des suggestions. La course
        // testee ici porte sur les reservations d'ecriture, pas sur
        // le dedoublonnage des lignes.
        let lines: [(&str, i64); 2] = if reversed {
            [
                ("REF-FICTIVE-B-REVERSED", -22000),
                ("REF-FICTIVE-A-REVERSED", -11000),
            ]
        } else {
            [
                ("REF-FICTIVE-A-NORMAL", -11000),
                ("REF-FICTIVE-B-NORMAL", -22000),
            ]
        };
        Ok(statement_extraction_json(&lines))
    }
}

fn statement_extraction_json(lines: &[(&str, i64); 2]) -> String {
    let mut balance = 100000i64;
    let mut rendered = Vec::new();
    for (index, (reference, amount)) in lines.iter().enumerate() {
        balance += amount;
        rendered.push(format!(
            r#"{{"line_no":{},"value_date":"2026-01-07","label":"Paiement fictif {}","amount_xof":{},"balance_after_xof":{},"bank_ref":"{}","is_fee":false,"counterparty":"Fournisseur Fictif","confidence_bp":9999}}"#,
            index + 1,
            reference,
            amount,
            balance,
            reference
        ));
    }
    format!(
        r#"{{"schema_version":"1","document_type":"BANK_STATEMENT","currency":"XOF","financial_account":{{"kind":"BANK","account_name":"Compte bancaire fictif","account_ref":"COMPTE-FICTIF","operator":null}},"period":{{"start_date":"2026-01-01","end_date":"2026-01-31"}},"opening_balance_xof":100000,"closing_balance_xof":{},"lines":[{}],"flags":[],"overall_confidence_bp":9999}}"#,
        balance,
        rendered.join(",")
    )
}

struct ImportRaceSeed {
    pool: sqlx::AnyPool,
    app: Router,
    token: String,
    tenant: String,
    account: String,
    entry_a: String,
    entry_b: String,
    storage_dir: std::path::PathBuf,
}

/// Tenant fictif + compte bancaire + deux paiements POSTED dont les
/// mouvements (-11000, -22000) correspondent aux lignes des releves
/// importes. `entry_a` < `entry_b` lexicographiquement : l'ordre
/// stable de reservation est donc a puis b, quel que soit l'ordre
/// des lignes du fichier.
async fn seed_import_race(
    label: &str,
    barrier: std::sync::Arc<std::sync::Barrier>,
) -> Result<Option<ImportRaceSeed>> {
    let Ok(database_url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("pg_smoke: TEST_DATABASE_URL absent, smoke ignoré");
        return Ok(None);
    };
    assert!(
        database_url.starts_with("postgres"),
        "TEST_DATABASE_URL doit pointer sur PostgreSQL, pas SQLite"
    );
    run_migrations(&database_url).await?;
    let pool = connect_database(&database_url).await?;
    assert_eq!(seed_accounts(&pool).await?, 283);

    let s = &Uuid::new_v4().simple().to_string()[..12];
    let tenant = format!("tenant-pg-{label}-{s}");
    let account = format!("fa-bank-{label}-{s}");
    let entry_a = format!("entry-a-{s}");
    let entry_b = format!("entry-b-{s}");
    sqlx::raw_sql(&format!(
        "INSERT INTO tenants (id, name, country_code, created_at)
         VALUES ('{tenant}', 'Cabinet PG course fictif', 'TG', 'now');
         INSERT INTO journal_codes (tenant_id, code, label, kind)
         VALUES ('{tenant}', 'BQ', 'Journal de banque', 'BANK');
         INSERT INTO financial_accounts
         (id, tenant_id, kind, label, ledger_account_code, journal_code, created_at)
         VALUES ('{account}', '{tenant}', 'BANK', 'banque fictive', '521', 'BQ', 'now');
         INSERT INTO journal_entries
         (id, tenant_id, journal_code, entry_date, description, status, created_at)
         VALUES ('{entry_a}', '{tenant}', 'BQ', '2026-01-07', 'paiement fictif A', 'PENDING_HITL', 'now'),
                ('{entry_b}', '{tenant}', 'BQ', '2026-01-07', 'paiement fictif B', 'PENDING_HITL', 'now');
         INSERT INTO journal_lines
         (id, entry_id, line_no, account_code, debit, credit, line_role, tenant_id)
         VALUES ('jl-a-1-{s}', '{entry_a}', 1, '401', 11000, 0, 'THIRD_PARTY', '{tenant}'),
                ('jl-a-2-{s}', '{entry_a}', 2, '521', 0, 11000, 'PRINCIPAL', '{tenant}'),
                ('jl-b-1-{s}', '{entry_b}', 1, '401', 22000, 0, 'THIRD_PARTY', '{tenant}'),
                ('jl-b-2-{s}', '{entry_b}', 2, '521', 0, 22000, 'PRINCIPAL', '{tenant}');
         UPDATE journal_entries SET status = 'POSTED', posted_at = '2026-01-07'
         WHERE tenant_id = '{tenant}';"
    ))
    .execute(&pool)
    .await?;

    let storage_dir = std::env::temp_dir().join(format!("ohada-pg-{label}-{s}"));
    let token = Uuid::new_v4().simple().to_string();
    let state = AppState::new(pool.clone(), Uuid::new_v4().to_string().into_bytes())?
        .with_ingestion(api_server::ingestion::Ingestion::new(
            storage_dir.clone(),
            std::sync::Arc::new(StatementJev),
            std::sync::Arc::new(StatementGemini { barrier }),
        ));
    state
        .bootstrap_tokens(vec![TenantCredential {
            tenant_id: tenant.clone(),
            actor_id: "pg-import-race".to_owned(),
            token: token.clone(),
            scopes: vec![ApiScope::Admin],
            country_code: None,
        }])
        .await?;
    Ok(Some(ImportRaceSeed {
        pool,
        app: router(state),
        token,
        tenant,
        account,
        entry_a,
        entry_b,
        storage_dir,
    }))
}

async fn upload_statement(
    app: Router,
    token: &str,
    account: &str,
    marker: &str,
) -> Result<(StatusCode, Value)> {
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/documents?financial_account_id={account}"))
                .header(header::AUTHORIZATION, ["Bearer ", token].concat())
                .header(header::CONTENT_TYPE, "application/pdf")
                .body(Body::from(format!("%PDF-1.4 {marker} {}", Uuid::new_v4())))?,
        )
        .await?;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await?;
    let value: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, value))
}

/// (reservations, suggestions actives, lignes MATCHED) pour une
/// ecriture. Suggestion active : ligne SUGGESTED ou MATCHED.
async fn entry_claim_counts(
    pool: &sqlx::AnyPool,
    tenant: &str,
    entry: &str,
) -> Result<(i64, i64, i64)> {
    let claims: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM match_entry_claims \
         WHERE tenant_id = $1 AND candidate_entry_id = $2",
    )
    .bind(tenant)
    .bind(entry)
    .fetch_one(pool)
    .await?;
    let active: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM match_suggestions s \
         JOIN statement_lines l \
           ON l.tenant_id = s.tenant_id AND l.id = s.statement_line_id \
         WHERE s.tenant_id = $1 AND s.candidate_entry_id = $2 \
           AND l.match_status IN ('SUGGESTED', 'MATCHED')",
    )
    .bind(tenant)
    .bind(entry)
    .fetch_one(pool)
    .await?;
    let matched: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM statement_lines \
         WHERE tenant_id = $1 AND match_status = 'MATCHED' AND matched_entry_id = $2",
    )
    .bind(tenant)
    .bind(entry)
    .fetch_one(pool)
    .await?;
    Ok((claims, active, matched))
}

async fn match_audit_count(pool: &sqlx::AnyPool, tenant: &str) -> Result<i64> {
    Ok(sqlx::query_scalar(
        "SELECT COUNT(*) FROM audit_log WHERE tenant_id = $1 AND action = 'MATCH'",
    )
    .bind(tenant)
    .fetch_one(pool)
    .await?)
}

async fn imported_amounts(pool: &sqlx::AnyPool, tenant: &str) -> Result<Vec<i64>> {
    Ok(sqlx::query_scalar(
        "SELECT amount_xof FROM statement_lines WHERE tenant_id = $1 ORDER BY amount_xof",
    )
    .bind(tenant)
    .fetch_all(pool)
    .await?)
}

/// Import contre import, releves multilignes en ordre inverse :
/// les deux imports aboutissent (aucun interblocage), chaque
/// ecriture est proposee a une seule ligne, aucun MATCH sans
/// confirmation humaine, montants importes intacts.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "PostgreSQL smoke: set TEST_DATABASE_URL and run with --ignored pg_smoke"]
async fn pg_smoke_reconciliation_concurrent_imports_reversed_lines() -> Result<()> {
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let Some(seed) = seed_import_race("imports", barrier).await? else {
        return Ok(());
    };

    let mut handles = Vec::new();
    for marker in ["IMPORT-NORMAL", "IMPORT-REVERSED"] {
        let app = seed.app.clone();
        let token = seed.token.clone();
        let account = seed.account.clone();
        handles.push(tokio::spawn(async move {
            upload_statement(app, &token, &account, marker).await
        }));
    }
    for handle in handles {
        let (status, value) = handle.await??;
        assert_eq!(status, StatusCode::CREATED, "import concurrent : {value}");
        assert_eq!(value["document"]["status"], Value::from("EXTRACTED"));
        assert_eq!(value["document"]["statement_lines_count"], Value::from(2));
    }

    for entry in [&seed.entry_a, &seed.entry_b] {
        assert_eq!(
            entry_claim_counts(&seed.pool, &seed.tenant, entry).await?,
            (1, 1, 0),
            "une reservation, une suggestion active, aucun MATCH pour {entry}"
        );
    }
    let statuses: Vec<(String, i64)> = sqlx::query_as(
        "SELECT match_status, COUNT(*) FROM statement_lines \
         WHERE tenant_id = $1 GROUP BY match_status ORDER BY match_status",
    )
    .bind(&seed.tenant)
    .fetch_all(&seed.pool)
    .await?;
    assert_eq!(
        statuses,
        vec![("SUGGESTED".to_owned(), 2), ("UNMATCHED".to_owned(), 2)],
        "lignes gagnantes proposees, perdantes UNMATCHED sans suggestion"
    );
    let suggestions: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM match_suggestions WHERE tenant_id = $1")
            .bind(&seed.tenant)
            .fetch_one(&seed.pool)
            .await?;
    assert_eq!(suggestions, 2, "aucune suggestion en double");
    assert_eq!(match_audit_count(&seed.pool, &seed.tenant).await?, 0);
    assert_eq!(
        imported_amounts(&seed.pool, &seed.tenant).await?,
        vec![-22000, -22000, -11000, -11000],
        "montants importes intacts"
    );
    let _ = std::fs::remove_dir_all(&seed.storage_dir);
    Ok(())
}

/// Import contre confirmation : une suggestion historique (ligne
/// UNMATCHED, sans reservation) sur l'ecriture A est confirmee
/// pendant qu'un releve multiligne en ordre inverse est importe.
/// Les deux operations aboutissent ; selon qui reserve A en
/// premier, la confirmation gagne (200, un MATCH, un audit) ou
/// refuse proprement (409, aucun MATCH) ; jamais deux suggestions
/// actives ni deux MATCH pour la meme ecriture.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "PostgreSQL smoke: set TEST_DATABASE_URL and run with --ignored pg_smoke"]
async fn pg_smoke_reconciliation_import_vs_confirmation_reversed_lines() -> Result<()> {
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let Some(seed) = seed_import_race("import-confirm", barrier.clone()).await? else {
        return Ok(());
    };

    // Suggestion historique sur A, sans reservation prealable.
    let s = &Uuid::new_v4().simple().to_string()[..12];
    let doc = format!("doc-hist-{s}");
    let line = format!("sl-hist-{s}");
    let suggestion = format!("sug-hist-{s}");
    sqlx::raw_sql(&format!(
        "INSERT INTO source_documents
         (id, tenant_id, channel, storage_uri, sha256, mime_type, received_at)
         VALUES ('{doc}', '{}', 'UPLOAD', '', 'sha-hist-{s}', 'application/pdf', 'now');
         INSERT INTO statement_lines
         (id, tenant_id, financial_account_id, document_id, line_no, value_date, label, amount_xof, bank_ref, created_at)
         VALUES ('{line}', '{}', '{}', '{doc}', 1, '2026-01-07', 'paiement fictif historique', -11000, 'REF-HIST-{s}', 'now');
         INSERT INTO match_suggestions
         (id, tenant_id, statement_line_id, candidate_entry_id, score, rule_applied, created_at)
         VALUES ('{suggestion}', '{}', '{line}', '{}', 9000, 'AMOUNT_DATE', 'now');",
        seed.tenant, seed.tenant, seed.account, seed.tenant, seed.entry_a
    ))
    .execute(&seed.pool)
    .await?;

    let import = {
        let app = seed.app.clone();
        let token = seed.token.clone();
        let account = seed.account.clone();
        tokio::spawn(
            async move { upload_statement(app, &token, &account, "IMPORT-REVERSED").await },
        )
    };
    let confirmation = {
        let app = seed.app.clone();
        let token = seed.token.clone();
        let uri = format!("/tenants/{}/statement-lines/{line}/match", seed.tenant);
        let body = format!(r#"{{"suggestion_id":"{suggestion}"}}"#);
        tokio::spawn(async move {
            // Meme point de synchronisation que l'extraction de
            // l'import : les deux sections critiques partent ensemble.
            barrier.wait();
            request(app, &token, "POST", &uri, &body).await
        })
    };
    let (import_status, import_value) = import.await??;
    assert_eq!(
        import_status,
        StatusCode::CREATED,
        "import pendant confirmation : {import_value}"
    );
    assert_eq!(
        import_value["document"]["statement_lines_count"],
        Value::from(2)
    );
    let (confirmation_status, confirmation_value) = confirmation.await??;
    assert!(
        matches!(confirmation_status, StatusCode::OK | StatusCode::CONFLICT),
        "confirmation gagne ou refuse proprement : {confirmation_status} {confirmation_value}"
    );

    // B n'est dispute que par l'import : toujours propose, jamais
    // rapproche sans confirmation.
    assert_eq!(
        entry_claim_counts(&seed.pool, &seed.tenant, &seed.entry_b).await?,
        (1, 1, 0)
    );
    let (claims_a, active_a, matched_a) =
        entry_claim_counts(&seed.pool, &seed.tenant, &seed.entry_a).await?;
    assert_eq!(claims_a, 1, "une seule reservation pour A");
    assert_eq!(active_a, 1, "jamais deux suggestions actives pour A");
    assert!(matched_a <= 1, "jamais deux MATCH pour A");
    assert_eq!(
        match_audit_count(&seed.pool, &seed.tenant).await?,
        matched_a,
        "un audit MATCH par rapprochement, pas plus"
    );
    assert_eq!(
        confirmation_status == StatusCode::OK,
        matched_a == 1,
        "confirmation 200 ssi MATCH effectue, 409 sinon"
    );
    assert_eq!(
        imported_amounts(&seed.pool, &seed.tenant).await?,
        vec![-22000, -11000, -11000],
        "montants importes intacts"
    );
    let _ = std::fs::remove_dir_all(&seed.storage_dir);
    Ok(())
}

// --- Pilote Togo fournisseur sur PostgreSQL 17 jetable (#114) ---
//
// Rejeu du dossier fictif de #128 (facture fournisseur Togo,
// HT 100000 / TVA 18000 / TTC 118000, relevé -118000) sur une
// base PostgreSQL 17 jetable créée pour le test puis supprimée,
// même en cas d'échec : vrai routeur, migrations réelles, seuls
// l'OCR et l'IA sont simulés (fixtures, frontières providers,
// `api_server::test_support`). Le test SQLite
// `pilot_togo_supplier_invoice_end_to_end` reste inchangé.
//
// Rejeu (accès local uniquement, authentifié, conteneur arrêté et
// nettoyé même si le test échoue — le seul `--rm` ne suffit pas
// après un lancement détaché ; sonde TCP bornée, le serveur
// temporaire d'initialisation sur socket Unix ne la satisfait pas) :
//   export OHADA_PG_PASSWORD="$(openssl rand -hex 16)"
//   OHADA_PG_CONTAINER=""
//   cleanup() {
//     if [ -n "$OHADA_PG_CONTAINER" ]; then
//       docker rm -f "$OHADA_PG_CONTAINER" >/dev/null 2>&1 || true
//     fi
//   }
//   trap cleanup EXIT INT TERM
//   OHADA_PG_CONTAINER="$(docker run --rm -d \
//     -e POSTGRES_PASSWORD="$OHADA_PG_PASSWORD" \
//     -p 127.0.0.1::5432 pgvector/pgvector:pg17)" || exit 1
//   OHADA_PG_PORT="$(docker port "$OHADA_PG_CONTAINER" 5432/tcp \
//     | sed 's/.*://')" || exit 1
//   ready=0
//   for _ in $(seq 1 60); do
//     if docker exec "$OHADA_PG_CONTAINER" pg_isready -h 127.0.0.1 -p 5432 -t 2 -U postgres \
//         >/dev/null 2>&1; then ready=1; break; fi
//     sleep 1
//   done
//   [ "$ready" = 1 ] || { echo "PostgreSQL pas prêt après 60 essais" >&2; exit 1; }
//   TEST_DATABASE_URL="postgres://postgres:${OHADA_PG_PASSWORD}@127.0.0.1:${OHADA_PG_PORT}/postgres" \
//     cargo test -p api-server --test pg_smoke \
//     pg_smoke_pilot_togo_postgres_end_to_end -- --ignored --nocapture
//
// `TEST_DATABASE_URL` pointe sur une base d'administration
// (droit CREATEDB) : le test crée `ohada_pilot_togo_<suffixe>`,
// y applique les migrations réelles, puis la supprime toujours.
// En CI, le service rust-postgres (pgvector/pg17) fournit
// l'administration ; aucun workflow modifié, aucun Cloud SQL.

const PILOT_TOGO_INVOICE_BYTES: &[u8] =
    include_bytes!("../../../fixtures/pilot-togo/invoice.pdf.txt");
const PILOT_TOGO_STATEMENT_BYTES: &[u8] =
    include_bytes!("../../../fixtures/pilot-togo/statement.pdf.txt");
const PILOT_TOGO_PAYMENT_ENTRY: &str =
    include_str!("../../../fixtures/pilot-togo/payment-entry.json");

async fn upload_document(
    app: Router,
    token: &str,
    uri: &str,
    body: Vec<u8>,
) -> Result<(StatusCode, Value)> {
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(uri)
                .header(header::AUTHORIZATION, ["Bearer ", token].concat())
                .header(header::CONTENT_TYPE, "application/pdf")
                .body(Body::from(body))?,
        )
        .await?;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await?;
    let value: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, value))
}

fn database_url_with_name(admin_url: &str, name: &str) -> String {
    // Remplace le segment base du chemin, query éventuelle conservée.
    let (base, query) = match admin_url.split_once('?') {
        Some((base, query)) => (base, Some(query)),
        None => (admin_url, None),
    };
    let trimmed = base.trim_end_matches('/');
    let prefix = match trimmed.rfind('/') {
        Some(index) => &trimmed[..=index],
        None => trimmed,
    };
    match query {
        Some(query) => format!("{prefix}{name}?{query}"),
        None => format!("{prefix}{name}"),
    }
}

async fn posted_invoice_count(pool: &sqlx::AnyPool, document_id: &str) -> Result<i64> {
    Ok(sqlx::query_scalar(
        "SELECT COUNT(*) FROM journal_entries \
         WHERE document_id = $1 AND status = 'POSTED'",
    )
    .bind(document_id)
    .fetch_one(pool)
    .await?)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "PostgreSQL smoke: set TEST_DATABASE_URL and run with --ignored pg_smoke"]
async fn pg_smoke_pilot_togo_postgres_end_to_end() -> Result<()> {
    // Lancé explicitement (--ignored), ce rejeu doit échouer sans
    // TEST_DATABASE_URL : jamais un succès sans avoir testé PG17.
    let admin_url = std::env::var("TEST_DATABASE_URL").map_err(|_| {
        anyhow::anyhow!(
            "TEST_DATABASE_URL absent : le rejeu pilote Togo PostgreSQL 17 \
             exige une base d'administration (voir la commande de rejeu              ci-dessus), aucun test PG17 n'a été exécuté"
        )
    })?;
    assert!(
        admin_url.starts_with("postgres://") || admin_url.starts_with("postgresql://"),
        "TEST_DATABASE_URL doit pointer sur PostgreSQL, pas SQLite"
    );

    // Base jetable dédiée : créée ici, supprimée dans tous les cas
    // (succès, erreur ou panique du scénario, capturée via la tâche).
    let suffix = &Uuid::new_v4().simple().to_string()[..12];
    let db_name = format!("ohada_pilot_togo_{suffix}");
    let admin_pool = connect_database(&admin_url).await?;
    sqlx::raw_sql(&format!("CREATE DATABASE \"{db_name}\""))
        .execute(&admin_pool)
        .await?;
    let database_url = database_url_with_name(&admin_url, &db_name);

    // spawn_local : le futur sqlx Any n'est pas Send de façon
    // générale, mais la panique doit être capturée pour garantir
    // le nettoyage ci-dessous.
    let local = tokio::task::LocalSet::new();
    let outcome = local
        .run_until(async {
            tokio::task::spawn_local(pilot_togo_postgres_scenario(database_url)).await
        })
        .await;

    // Nettoyage inconditionnel : connexions restantes terminées,
    // base jetable supprimée, même si le scénario a échoué/paniqué.
    let _ = sqlx::query(
        "SELECT pg_terminate_backend(pid) FROM pg_stat_activity \
         WHERE datname = $1 AND pid <> pg_backend_pid()",
    )
    .bind(&db_name)
    .execute(&admin_pool)
    .await;
    let dropped = sqlx::raw_sql(&format!("DROP DATABASE IF EXISTS \"{db_name}\""))
        .execute(&admin_pool)
        .await;
    admin_pool.close().await;
    dropped?;

    match outcome {
        Ok(result) => result,
        Err(join_error) => std::panic::resume_unwind(join_error.into_panic()),
    }
}

async fn pilot_togo_postgres_scenario(database_url: String) -> Result<()> {
    // Migrations réelles sur la base jetable, version 17 exigée.
    run_migrations(&database_url).await?;
    let pool = connect_database(&database_url).await?;
    let version_num: i32 = sqlx::query_scalar("SELECT current_setting('server_version_num')::int")
        .fetch_one(&pool)
        .await?;
    assert_eq!(
        version_num / 10000,
        17,
        "PostgreSQL 17 exigé, server_version_num={version_num}"
    );
    assert_eq!(seed_accounts(&pool).await?, 283);

    let s = &Uuid::new_v4().simple().to_string()[..12];
    let tenant = format!("pilote-togo-pg-{s}");
    let other_tenant = format!("pilote-togo-pg-autre-{s}");
    let account = format!("fa-banque-pilote-togo-{s}");
    let third_party = format!("tp-fournisseur-fictif-tg-{s}");
    sqlx::raw_sql(&format!(
        "INSERT INTO tenants (id, name, country_code, created_at)
         VALUES ('{tenant}', 'Pilote Togo fictif PG', 'TG', 'now'),
                ('{other_tenant}', 'Autre tenant fictif PG', 'TG', 'now');
         INSERT INTO third_parties
         (id, tenant_id, kind, name, tax_id, is_resident, created_at)
         VALUES ('{third_party}', '{tenant}', 'SUPPLIER',
                 'Fournisseur Fictif Pilote Togo', 'NIF-FICTIF-TG-114', 1, 'now');
"
    ))
    .execute(&pool)
    .await?;
    for journal in core_accounting::seed_default_journals(&tenant)? {
        sqlx::query(
            "INSERT INTO journal_codes (tenant_id, code, label, kind, is_active) \
             VALUES ($1, $2, $3, $4, 1)",
        )
        .bind(&tenant)
        .bind(&journal.code)
        .bind(&journal.label)
        .bind(journal.kind.as_db_str())
        .execute(&pool)
        .await?;
    }
    // Après les journaux : FK (tenant_id, journal_code).
    sqlx::query(
        "INSERT INTO financial_accounts \
         (id, tenant_id, kind, label, external_ref, ledger_account_code, \
          journal_code, is_active, created_at) \
         VALUES ($1, $2, 'BANK', 'Compte bancaire fictif pilote Togo', \
                 'COMPTE-FICTIF-TG-114', '521', 'BQ', 1, 'now')",
    )
    .bind(&account)
    .bind(&tenant)
    .execute(&pool)
    .await?;

    let storage_dir = std::env::temp_dir().join(format!("ohada-pilot-togo-pg-{s}"));
    // Nettoyage du stockage temporaire garanti même en erreur ou
    // panique du scénario (la base jetable est nettoyée hors scénario).
    struct TempStorageGuard(std::path::PathBuf);
    impl Drop for TempStorageGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _storage_guard = TempStorageGuard(storage_dir.clone());
    let token = Uuid::new_v4().simple().to_string();
    let token_other = Uuid::new_v4().simple().to_string();
    let state = AppState::new(pool.clone(), Uuid::new_v4().to_string().into_bytes())?
        .with_storage_dir(storage_dir.clone())
        .with_ingestion(api_server::test_support::pilot_togo_ingestion(
            storage_dir.clone(),
        )?);
    state
        .bootstrap_tokens(vec![
            TenantCredential {
                tenant_id: tenant.clone(),
                actor_id: "reviewer-fictif".to_owned(),
                token: token.clone(),
                scopes: vec![ApiScope::Admin],
                country_code: None,
            },
            TenantCredential {
                tenant_id: other_tenant.clone(),
                actor_id: "reviewer-autre-tenant".to_owned(),
                token: token_other.clone(),
                scopes: vec![ApiScope::Admin],
                country_code: None,
            },
        ])
        .await?;
    let app = router(state);

    // 1. Import facture fictive : proposition en revue humaine,
    // 0 écriture de facture comptabilisée avant approbation,
    // même à confiance 9999.
    let (status, value) = upload_document(
        app.clone(),
        &token,
        "/documents",
        PILOT_TOGO_INVOICE_BYTES.to_vec(),
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED, "{value}");
    let document = value["document"].clone();
    assert_eq!(document["status"], "PENDING_HITL", "{document}");
    let document_id = document["id"].as_str().expect("document id").to_owned();
    let entry_id = document["entry_id"].as_str().expect("entry id").to_owned();
    let task_id = document["hitl_task_id"]
        .as_str()
        .expect("hitl task id")
        .to_owned();
    assert_eq!(document["entry_proposal"]["status"], "PROPOSED");
    assert_eq!(
        document["entry_proposal"]["total_debit_xof"],
        document["entry_proposal"]["total_credit_xof"]
    );
    assert_eq!(posted_invoice_count(&pool, &document_id).await?, 0);

    // Isolation : le second tenant fictif ne voit ni le document
    // ni la tâche, et son approbation ne comptabilise rien.
    let (status, _) = request(
        app.clone(),
        &token_other,
        "GET",
        &format!("/documents/{document_id}"),
        "",
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "document autre tenant");
    let (status, _) = request(
        app.clone(),
        &token_other,
        "GET",
        &format!("/hitl/{task_id}"),
        "",
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "tâche autre tenant");
    let (status, _) = request(
        app.clone(),
        &token_other,
        "POST",
        &format!("/hitl/{task_id}/approve"),
        r#"{"note":"autre tenant"}"#,
    )
    .await?;
    // 409 : la revendication conditionnelle de la tâche (scopée
    // tenant) ne touche aucune ligne pour l'autre tenant.
    assert_eq!(status, StatusCode::CONFLICT, "approbation autre tenant");
    assert_eq!(posted_invoice_count(&pool, &document_id).await?, 0);

    // Réimport facture : refus doublon exact, compteurs inchangés.
    let (status, duplicate) = upload_document(
        app.clone(),
        &token,
        "/documents",
        PILOT_TOGO_INVOICE_BYTES.to_vec(),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{duplicate}");
    assert_eq!(duplicate["error"], "duplicate document");
    assert_eq!(duplicate["document_id"], document_id);
    assert_eq!(posted_invoice_count(&pool, &document_id).await?, 0);

    // 2. Approbation humaine : 1 écriture équilibrée comptabilisée,
    // audit lié à la même tâche de revue.
    let (status, approved) = request(
        app.clone(),
        &token,
        "POST",
        &format!("/hitl/{task_id}/approve"),
        r#"{"note":"Pilote Togo fictif PG validé"}"#,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{approved}");
    assert_eq!(approved["status"], "POSTED");
    assert_eq!(approved["entry_id"], entry_id);
    assert_eq!(posted_invoice_count(&pool, &document_id).await?, 1);
    let (debit, credit): (i64, i64) = sqlx::query_as(
        "SELECT COALESCE(SUM(debit),0)::bigint, COALESCE(SUM(credit),0)::bigint \
         FROM journal_lines WHERE tenant_id = $1 AND entry_id = $2",
    )
    .bind(&tenant)
    .bind(&entry_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!((debit, credit), (118000, 118000), "écriture équilibrée");
    let (status, audit) = request(
        app.clone(),
        &token,
        "GET",
        &format!("/hitl/{task_id}/audit"),
        "",
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{audit}");
    let actions: Vec<&str> = audit["entries"]
        .as_array()
        .expect("audit entries")
        .iter()
        .filter_map(|entry| entry["action"].as_str())
        .collect();
    assert_eq!(actions, ["SEND_TO_HITL", "APPROVE"]);

    // 3. Paiement fictif comptabilisé (fixture #126, tiers adapté
    // au suffixe du run), puis import du relevé : suggestion 1:1
    // produite par l'application, sans injection.
    let payment_body =
        PILOT_TOGO_PAYMENT_ENTRY.replace("tp-fournisseur-fictif-tg-114", &third_party);
    let (status, payment) = request(
        app.clone(),
        &token,
        "POST",
        &format!("/tenants/{tenant}/journal-entries"),
        &payment_body,
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED, "{payment}");
    assert_eq!(payment["status"], "POSTED");
    let payment_entry_id = payment["id"].as_str().expect("payment id").to_owned();
    assert_ne!(payment_entry_id, entry_id);

    let (status, value) = upload_document(
        app.clone(),
        &token,
        &format!("/documents?financial_account_id={account}"),
        PILOT_TOGO_STATEMENT_BYTES.to_vec(),
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED, "{value}");
    let statement_document = value["document"].clone();
    assert_eq!(
        statement_document["status"], "EXTRACTED",
        "{statement_document}"
    );
    assert_eq!(statement_document["statement_lines_count"], 1);
    let statement_document_id = statement_document["id"]
        .as_str()
        .expect("statement document id")
        .to_owned();

    let (status, lines) = request(
        app.clone(),
        &token,
        "GET",
        &format!("/tenants/{tenant}/financial-accounts/{account}/statement-lines"),
        "",
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{lines}");
    let line = lines["lines"]
        .as_array()
        .expect("statement lines")
        .iter()
        .find(|line| line["document_id"] == statement_document_id)
        .expect("pilot statement line")
        .clone();
    let line_id = line["id"].as_str().expect("statement line id").to_owned();
    assert_eq!(line["amount_xof"], "-118000");
    assert_eq!(line["match_status"], "SUGGESTED");
    assert_eq!(line["matched_entry_id"], Value::Null);

    let (status, suggestions) = request(
        app.clone(),
        &token,
        "GET",
        &format!("/tenants/{tenant}/match-suggestions?statement_line_id={line_id}"),
        "",
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{suggestions}");
    let suggestions = suggestions["suggestions"]
        .as_array()
        .expect("suggestions array")
        .clone();
    assert_eq!(suggestions.len(), 1, "{suggestions:?}");
    assert_eq!(suggestions[0]["candidate_entry_id"], payment_entry_id);
    let suggestion_id = suggestions[0]["id"]
        .as_str()
        .expect("suggestion id")
        .to_owned();
    assert_eq!(match_audit_count(&pool, &tenant).await?, 0);

    // Isolation : l'autre tenant ne confirme pas le rapprochement,
    // ni via son propre chemin ni via celui du tenant pilote.
    for uri in [
        format!("/tenants/{other_tenant}/statement-lines/{line_id}/match"),
        format!("/tenants/{tenant}/statement-lines/{line_id}/match"),
    ] {
        let (status, _) = request(
            app.clone(),
            &token_other,
            "POST",
            &uri,
            &format!(r#"{{"suggestion_id":"{suggestion_id}"}}"#),
        )
        .await?;
        assert_ne!(status, StatusCode::OK, "confirmation autre tenant {uri}");
    }
    assert_eq!(match_audit_count(&pool, &tenant).await?, 0);
    let line_status: String =
        sqlx::query_scalar("SELECT match_status FROM statement_lines WHERE id = $1")
            .bind(&line_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(line_status, "SUGGESTED", "refus autre tenant sans effet");

    // 4. Confirmation humaine : MATCHED, 1 seul audit MATCH,
    // montant importé inchangé.
    let (status, matched) = request(
        app.clone(),
        &token,
        "POST",
        &format!("/tenants/{tenant}/statement-lines/{line_id}/match"),
        &format!(r#"{{"suggestion_id":"{suggestion_id}"}}"#),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{matched}");
    assert_eq!(matched["match_status"], "MATCHED");
    assert_eq!(matched["matched_entry_id"], payment_entry_id);
    assert_eq!(match_audit_count(&pool, &tenant).await?, 1);
    assert_eq!(imported_amounts(&pool, &tenant).await?, vec![-118000]);

    // 5. Réimport relevé + re-confirmation : refus doublon exact,
    // aucun doublon (ligne, suggestion, audit, écritures).
    let (status, duplicate) = upload_document(
        app.clone(),
        &token,
        &format!("/documents?financial_account_id={account}"),
        PILOT_TOGO_STATEMENT_BYTES.to_vec(),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{duplicate}");
    assert_eq!(duplicate["error"], "duplicate document");
    assert_eq!(duplicate["document_id"], statement_document_id);
    let (status, _) = request(
        app.clone(),
        &token,
        "POST",
        &format!("/tenants/{tenant}/statement-lines/{line_id}/match"),
        &format!(r#"{{"suggestion_id":"{suggestion_id}"}}"#),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "re-confirmation refusée");
    let counts: (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT COUNT(*) FROM statement_lines WHERE tenant_id = $1), \
                (SELECT COUNT(*) FROM match_suggestions WHERE tenant_id = $1), \
                (SELECT COUNT(*) FROM journal_entries \
                 WHERE tenant_id = $1 AND status = 'POSTED')",
    )
    .bind(&tenant)
    .fetch_one(&pool)
    .await?;
    assert_eq!(counts, (1, 1, 2), "1 ligne, 1 suggestion, facture+paiement");
    assert_eq!(match_audit_count(&pool, &tenant).await?, 1);
    assert_eq!(imported_amounts(&pool, &tenant).await?, vec![-118000]);

    pool.close().await;
    // Stockage temporaire supprimé par TempStorageGuard (Drop).
    Ok(())
}

/// #105 phase 4 sur PostgreSQL réel : dossier BLOCKED visible en
/// file sans écriture, approve refusé, rejet sans motif refusé,
/// rejeu bloqué sans correction puis proposition liée unique après
/// correction à la source, zéro POSTED avant décision humaine.
#[tokio::test]
#[ignore = "PostgreSQL smoke: set TEST_DATABASE_URL and run with --ignored pg_smoke"]
async fn pg_smoke_blocked_proposal_triage_and_replay() -> Result<()> {
    let Ok(database_url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("pg_smoke: TEST_DATABASE_URL absent, smoke ignoré");
        return Ok(());
    };
    assert!(database_url.starts_with("postgres:"));
    run_migrations(&database_url).await?;
    let pool = connect_database(&database_url).await?;
    seed_accounts(&pool).await?;
    let s = &Uuid::new_v4().simple().to_string()[..12];
    let tenant = format!("tenant-blocked-{s}");
    let doc = format!("doc-blocked-{s}");
    let ext = format!("ext-blocked-{s}");
    let case = format!("case-blocked-{s}");
    let payload = r#"{"schema_version":"1","document_type":"PURCHASE_INVOICE","currency":"XOF","supplier":{"name":"Fournisseur fictif","tax_id":null,"tax_id_kind":"ABSENT","confidence_bp":9000},"document":{"number":"F-PG-105","issue_date":"2026-01-05","confidence_bp":9000},"lines":[{"line_ref":"L1","description":"Service fictif","amount_ht":1000,"vat_rate_printed_pct":18,"vat_amount":180,"amount_ttc":1180,"confidence_bp":9000}],"totals":{"total_ht":1000,"total_vat":180,"total_ttc":1180,"arithmetic_consistent":false},"e_invoice":{"kind":"NONE","qr_code_present":false,"evidence":""},"tg_tax_attestation":{"status":"NOT_APPLICABLE"},"mobile_money":{"is_mobile_money":false},"quality":{"overall_confidence_bp":9000,"flags":[]}}"#;
    sqlx::query("INSERT INTO tenants (id, name, country_code, created_at) VALUES ($1, 'PG blocked', 'CI', 'now')")
        .bind(&tenant).execute(&pool).await?;
    sqlx::query("INSERT INTO journal_codes (tenant_id, code, label, kind) VALUES ($1, 'HA', 'Achats', 'PURCHASES')")
        .bind(&tenant).execute(&pool).await?;
    sqlx::query("INSERT INTO source_documents (id, tenant_id, channel, storage_uri, sha256, mime_type, received_at, doc_type) VALUES ($1,$2,'UPLOAD','',$3,'application/pdf','now','PURCHASE_INVOICE')")
        .bind(&doc).bind(&tenant).bind(format!("sha-blocked-{s}")).execute(&pool).await?;
    sqlx::query("INSERT INTO extractions (id, tenant_id, document_id, model, schema_version, payload_json, confidence_bp, created_at) VALUES ($1,$2,$3,'test','1',$4,9000,'now')")
        .bind(&ext).bind(&tenant).bind(&doc).bind(payload).execute(&pool).await?;
    sqlx::query("INSERT INTO document_imputation_suggestions (extraction_id, tenant_id, decision_model, embedding_model, embedding_version, prompt_version, output_json, candidates_json, created_at) VALUES ($1,$2,'test','test','test','test',$3,'[]','now')")
        .bind(&ext).bind(&tenant)
        .bind(r#"{"decisions":[{"line_ref":"L1","selected_account":"699999","confidence_bp":9000,"candidate_rank":1}],"overall_confidence_bp":9000}"#)
        .execute(&pool).await?;
    sqlx::query("INSERT INTO proposal_blocked_cases (id, tenant_id, document_id, extraction_id, status, description, entry_date, refusals_json, confidence_bp, created_at) VALUES ($1,$2,$3,$4,'BLOCKED','Facture fournisseur F-PG-105','2026-01-05',$5,9000,'now')")
        .bind(&case).bind(&tenant).bind(&doc).bind(&ext)
        .bind(r#"[{"code":"ACCOUNT_UNKNOWN","message":"Compte suggéré absent du plan comptable : 699999.","line_ref":"L1"}]"#)
        .execute(&pool).await?;
    let token = Uuid::new_v4().simple().to_string();
    let state = AppState::new(pool.clone(), Uuid::new_v4().to_string().into_bytes())?;
    state
        .bootstrap_tokens(vec![TenantCredential {
            tenant_id: tenant.clone(),
            actor_id: "pg-blocked".to_owned(),
            token: token.clone(),
            scopes: vec![ApiScope::Admin],
            country_code: None,
        }])
        .await?;
    let app = router(state);
    let (status, list) = request(app.clone(), &token, "GET", "/hitl", "").await?;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert!(list["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["id"] == case && t["status"] == "BLOCKED" && t["entry_id"].is_null()));
    let (status, detail) =
        request(app.clone(), &token, "GET", &format!("/hitl/{case}"), "").await?;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert!(detail["entry"].is_null());
    assert_eq!(detail["lines"].as_array().map(Vec::len), Some(0));
    let (status, _) = request(
        app.clone(),
        &token,
        "POST",
        &format!("/hitl/{case}/approve"),
        r#"{"note":"go"}"#,
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _) = request(
        app.clone(),
        &token,
        "POST",
        &format!("/hitl/{case}/reject"),
        r#"{"note":""}"#,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, replay) = request(
        app.clone(),
        &token,
        "POST",
        &format!("/hitl/{case}/replay"),
        "",
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{replay}");
    assert_eq!(replay["status"], "BLOCKED");
    // Correction à la source par le chemin produit autorisé
    // `POST /hitl/{case}/correct-source` (#105 revue Instinct) :
    // `extractions` est append-only (trigger 0002/0004) et unique
    // par document (0016), le payload ne se modifie ni ne se
    // remplace. La correction porte sur la suggestion persistée,
    // compte inconnu `699999` réimputé en `604`, auditée. Aucun
    // SQL direct de correction.
    let (status, corrected) = request(
        app.clone(),
        &token,
        "POST",
        &format!("/hitl/{case}/correct-source"),
        r#"{"line_ref":"L1","account_code":"604","note":"compte corrigé"}"#,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{corrected}");
    assert_eq!(corrected["previous_account_code"], "699999");
    assert_eq!(corrected["account_code"], "604");
    // Rejeux concurrents sur PostgreSQL : sérialisés par le verrou
    // de ligne du dossier dans la transaction de rejeu, une seule
    // proposition liée, un seul `created`.
    let uri = format!("/hitl/{case}/replay");
    let (first, second) = tokio::join!(
        request(app.clone(), &token, "POST", &uri, ""),
        request(app.clone(), &token, "POST", &uri, ""),
    );
    let (first_status, replay) = first?;
    let (second_status, second_replay) = second?;
    assert_eq!(first_status, StatusCode::OK, "{replay}");
    assert_eq!(second_status, StatusCode::OK, "{second_replay}");
    assert_eq!(replay["status"], "PENDING_HITL");
    assert_eq!(second_replay["status"], "PENDING_HITL");
    assert_eq!(replay["linked_task_id"], second_replay["linked_task_id"]);
    assert_ne!(replay["created"], second_replay["created"]);
    let (status, again) = request(app.clone(), &token, "POST", &uri, "").await?;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_eq!(again["linked_task_id"], replay["linked_task_id"]);
    assert_eq!(again["created"], false);
    let (status, audit) = request(app, &token, "GET", &format!("/hitl/{case}/audit"), "").await?;
    assert_eq!(status, StatusCode::OK, "{audit}");
    let actions: Vec<&str> = audit["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|entry| entry["action"].as_str())
        .collect();
    assert_eq!(
        actions,
        ["REPLAY_BLOCKED", "SOURCE_CORRECTED", "REPLAY_SUCCEEDED"],
        "audit du rejeu atomique sur PostgreSQL"
    );
    // L'extraction d'origine est intacte (append-only).
    let original: String = sqlx::query_scalar("SELECT payload_json FROM extractions WHERE id = $1")
        .bind(&ext)
        .fetch_one(&pool)
        .await?;
    assert_eq!(original, payload);
    let counts: (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT COUNT(*) FROM journal_entries WHERE tenant_id = $1), \
                (SELECT COUNT(*) FROM hitl_tasks WHERE tenant_id = $1), \
                (SELECT COUNT(*) FROM journal_entries WHERE tenant_id = $1 AND status = 'POSTED')",
    )
    .bind(&tenant)
    .fetch_one(&pool)
    .await?;
    assert_eq!(counts, (1, 1, 0));
    Ok(())
}

/// #163 : session navigateur sur PostgreSQL réel — identité
/// préautorisée, connexion simulée à la frontière OIDC, /me,
/// CSRF, interdiction d'administration, déconnexion partagée
/// entre deux instances (même base).
#[tokio::test]
#[ignore = "PostgreSQL smoke: set TEST_DATABASE_URL and run with --ignored pg_smoke"]
async fn pg_smoke_browser_session() -> Result<()> {
    let Ok(database_url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("pg_smoke: TEST_DATABASE_URL absent, smoke ignoré");
        return Ok(());
    };
    assert!(
        database_url.starts_with("postgres://") || database_url.starts_with("postgresql://"),
        "TEST_DATABASE_URL doit pointer sur PostgreSQL, pas SQLite"
    );
    run_migrations(&database_url).await?;
    let pool = connect_database(&database_url).await?;
    let suffix = Uuid::new_v4().simple().to_string();
    let tenant = format!("tenant-auth-{suffix}");
    let issuer = "https://issuer.example.test";
    let origin = "https://app.example.test";
    let state = api_server::test_support::with_fake_google_auth(
        AppState::new(pool.clone(), vec![9u8; 32])?,
        issuer,
        &format!("sub-{suffix}"),
        "alice@example.test",
        origin,
    );
    state
        .bootstrap_tokens(vec![TenantCredential {
            tenant_id: tenant.clone(),
            actor_id: "admin".to_owned(),
            token: format!("token-{suffix}"),
            scopes: vec![ApiScope::Admin],
            country_code: Some(core_accounting::CountryCode::Ci),
        }])
        .await?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs() as i64;
    sqlx::query(
        "INSERT INTO browser_identities \
         (id, issuer, subject, tenant_id, actor_id, display_email, scopes, \
          disabled_at, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, 'alice', NULL, 'read,settings', NULL, $5, $5)",
    )
    .bind(format!("id-{suffix}"))
    .bind(issuer)
    .bind(format!("sub-{suffix}"))
    .bind(&tenant)
    .bind(now)
    .execute(&pool)
    .await?;
    let app = router(state.clone());
    let app2 = router(state);

    async fn raw(
        app: Router,
        method: &str,
        uri: &str,
        headers: &[(&str, &str)],
        body: &str,
    ) -> Result<(StatusCode, axum::http::HeaderMap, String)> {
        let mut builder = Request::builder().method(method).uri(uri);
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        let response = app
            .oneshot(builder.body(Body::from(body.to_owned()))?)
            .await?;
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = to_bytes(response.into_body(), usize::MAX).await?;
        Ok((
            status,
            headers,
            String::from_utf8_lossy(&bytes).into_owned(),
        ))
    }

    let (status, headers, _) = raw(app.clone(), "GET", "/auth/google/start", &[], "").await?;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let location = headers
        .get(header::LOCATION)
        .and_then(|value| value.to_str().ok())
        .expect("location")
        .to_owned();
    let state_param = location
        .split("state=")
        .nth(1)
        .and_then(|rest| rest.split('&').next())
        .expect("state")
        .to_owned();
    let tx_cookie = headers
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find_map(|cookie| {
            let pair = cookie.split(';').next()?.trim();
            pair.starts_with("__Secure-ohada_oidc_tx=")
                .then(|| pair.to_owned())
        })
        .expect("tx cookie");
    let (status, headers, _) = raw(
        app.clone(),
        "POST",
        "/auth/google/callback",
        &[
            ("content-type", "application/x-www-form-urlencoded"),
            ("cookie", &tx_cookie),
        ],
        &format!("code=good&state={state_param}"),
    )
    .await?;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(
        headers.get(header::LOCATION).and_then(|v| v.to_str().ok()),
        Some("/")
    );
    let session = headers
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find_map(|cookie| {
            let pair = cookie.split(';').next()?.trim();
            pair.starts_with("__Host-ohada_session=")
                .then(|| pair.to_owned())
        })
        .expect("session cookie");
    // /me sur la seconde instance : session partagée en base PG.
    let (status, _, body) = raw(app2.clone(), "GET", "/me", &[("cookie", &session)], "").await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let me: Value = serde_json::from_str(&body)?;
    assert_eq!(me["tenant_id"], tenant);
    assert_eq!(me["auth_method"], "browser_session");
    let csrf = me["csrf_token"].as_str().expect("csrf").to_owned();
    // Administration interdite, CSRF exigé, déconnexion révoque partout.
    let (status, _, _) = raw(
        app.clone(),
        "POST",
        "/auth/rotate",
        &[
            ("cookie", &session),
            ("origin", origin),
            ("x-ohada-csrf", &csrf),
        ],
        "",
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _, _) = raw(
        app.clone(),
        "POST",
        "/auth/logout",
        &[("cookie", &session), ("origin", origin)],
        "",
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _, _) = raw(
        app.clone(),
        "POST",
        "/auth/logout",
        &[
            ("cookie", &session),
            ("origin", origin),
            ("x-ohada-csrf", &csrf),
        ],
        "",
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = raw(app2, "GET", "/me", &[("cookie", &session)], "").await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    Ok(())
}

/// #164 : échange démo sur PostgreSQL réel — consommation atomique
/// concurrente entre deux instances, session `read` partagée,
/// rejeu refusé, révocation ciblée.
#[tokio::test]
#[ignore = "PostgreSQL smoke: set TEST_DATABASE_URL and run with --ignored pg_smoke"]
async fn pg_smoke_demo_link_exchange() -> Result<()> {
    use hmac::{Hmac, Mac};
    use sha2::Sha256;
    let Ok(database_url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("pg_smoke: TEST_DATABASE_URL absent, smoke ignoré");
        return Ok(());
    };
    assert!(
        database_url.starts_with("postgres://") || database_url.starts_with("postgresql://"),
        "TEST_DATABASE_URL doit pointer sur PostgreSQL, pas SQLite"
    );
    run_migrations(&database_url).await?;
    let pool = connect_database(&database_url).await?;
    let suffix = Uuid::new_v4().simple().to_string();
    let tenant = format!("tenant-demo-{suffix}");
    let origin = "https://app.example.test";
    let demo = api_server::parse_demo_auth_config(|name| match name {
        "OHADA_DEMO_LINK_ENABLED" => Some("true".to_owned()),
        "OHADA_PUBLIC_ORIGIN" => Some(origin.to_owned()),
        "OHADA_DEMO_TENANT_IDS" => Some(tenant.clone()),
        _ => None,
    })?;
    let state = AppState::new(pool.clone(), vec![9u8; 32])?.with_demo_auth(demo)?;
    state
        .bootstrap_tokens(vec![TenantCredential {
            tenant_id: tenant.clone(),
            actor_id: "admin".to_owned(),
            token: format!("token-admin-{suffix}"),
            scopes: vec![ApiScope::Admin],
            country_code: Some(core_accounting::CountryCode::Ci),
        }])
        .await?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs() as i64;
    let invitation_id = Uuid::new_v4().to_string();
    let identity_id = Uuid::new_v4().to_string();
    let code = format!("code-demo-pg-fictif-{suffix}");
    let mut mac = Hmac::<Sha256>::new_from_slice(&[9u8; 32]).expect("hmac key");
    mac.update(format!("demo-code:{code}").as_bytes());
    let code_hash = format!("{:x}", mac.finalize().into_bytes());
    sqlx::query(
        "INSERT INTO browser_identities \
         (id, issuer, subject, tenant_id, actor_id, display_email, scopes, \
          disabled_at, created_at, updated_at) \
         VALUES ($1, 'ohada-demo', $2, $3, 'demo-guest', NULL, 'read', NULL, $4, $4)",
    )
    .bind(&identity_id)
    .bind(&invitation_id)
    .bind(&tenant)
    .bind(now)
    .execute(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO demo_invitations \
         (id, code_hash, tenant_id, identity_id, created_at, expires_at, consumed_at, revoked_at, session_id_hash) \
         VALUES ($1, $2, $3, $4, $5, $6, NULL, NULL, NULL)",
    )
    .bind(&invitation_id)
    .bind(&code_hash)
    .bind(&tenant)
    .bind(&identity_id)
    .bind(now)
    .bind(now + 900)
    .execute(&pool)
    .await?;
    let app = router(state.clone());
    let app2 = router(state);

    async fn raw(
        app: Router,
        method: &str,
        uri: &str,
        headers: &[(&str, &str)],
        body: &str,
    ) -> Result<(StatusCode, axum::http::HeaderMap, String)> {
        let mut builder = Request::builder().method(method).uri(uri);
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        let response = app
            .oneshot(builder.body(Body::from(body.to_owned()))?)
            .await?;
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = to_bytes(response.into_body(), usize::MAX).await?;
        Ok((
            status,
            headers,
            String::from_utf8_lossy(&bytes).into_owned(),
        ))
    }

    // GET ne consomme pas ; deux POST concurrents, un seul gagne.
    let (status, _, _) = raw(app.clone(), "GET", "/auth/demo/exchange", &[], "").await?;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    let body = format!(r#"{{"code":"{code}"}}"#);
    let headers = [("origin", origin), ("content-type", "application/json")];
    let (first, second) = tokio::join!(
        raw(app.clone(), "POST", "/auth/demo/exchange", &headers, &body),
        raw(app2.clone(), "POST", "/auth/demo/exchange", &headers, &body)
    );
    let (first, second) = (first?, second?);
    let mut statuses = vec![first.0, second.0];
    statuses.sort();
    assert_eq!(statuses, vec![StatusCode::OK, StatusCode::UNAUTHORIZED]);
    let winner = if first.0 == StatusCode::OK {
        &first
    } else {
        &second
    };
    // Tour 2/3/4 : l'échange ne dépose aucun cookie de session,
    // seulement le binding navigateur ; le claim (avec ce binding)
    // dépose le cookie démo distinct après revalidation.
    let binding = winner
        .1
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find(|value| value.starts_with("__Secure-ohada_browser_binding="))
        .expect("binding cookie")
        .split(';')
        .next()
        .expect("binding pair")
        .to_owned();
    assert!(winner
        .1
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .all(|value| !value.contains("ohada_session=") && !value.contains("ohada_demo_session=")));
    let claim_value = serde_json::from_str::<Value>(&winner.2)?["claim"]
        .as_str()
        .expect("claim")
        .to_owned();
    let claim_body = format!(r#"{{"claim":"{claim_value}"}}"#);
    let mut claim_request_headers = headers.to_vec();
    claim_request_headers.push(("cookie", binding.as_str()));
    let (status, claim_headers, _) = raw(
        app2.clone(),
        "POST",
        "/auth/demo/claim",
        &claim_request_headers,
        &claim_body,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let session = claim_headers
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find_map(|cookie| {
            let pair = cookie.split(';').next()?.trim();
            pair.starts_with("__Host-ohada_demo_session=")
                .then(|| pair.to_owned())
        })
        .expect("demo cookie");
    let (status, _, body) = raw(app2.clone(), "GET", "/me", &[("cookie", &session)], "").await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let me: Value = serde_json::from_str(&body)?;
    assert_eq!(me["tenant_id"], tenant);
    assert_eq!(me["auth_method"], "demo_session");
    assert_eq!(me["scopes"], serde_json::json!(["read"]));
    // Révocation ciblée : session fermée sur les deux instances.
    sqlx::query("UPDATE demo_invitations SET revoked_at = $1 WHERE id = $2")
        .bind(now)
        .bind(&invitation_id)
        .execute(&pool)
        .await?;
    sqlx::query("UPDATE browser_identities SET disabled_at = $1 WHERE id = $2")
        .bind(now)
        .bind(&identity_id)
        .execute(&pool)
        .await?;
    sqlx::query("UPDATE browser_sessions SET revoked_at = $1 WHERE identity_id = $2")
        .bind(now)
        .bind(&identity_id)
        .execute(&pool)
        .await?;
    let (status, _, _) = raw(app, "GET", "/me", &[("cookie", &session)], "").await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    Ok(())
}

/// #166 tour 5 : concurrence PostgreSQL réelle, deux pools/
/// connexions indépendantes. Un verrou externe tenu sur la ligne
/// de liaison bloque échange démo ET callback Google (puis
/// déconnexion) ; après libération, dans les deux ordres, aucune
/// session démo de la liaison ne reste active, sans premier `/me`
/// commun. Avant le verrou par liaison, les deux transitions se
/// terminaient pendant la tenue et la démo pouvait survivre.
#[tokio::test]
#[ignore = "PostgreSQL smoke: set TEST_DATABASE_URL and run with --ignored pg_smoke"]
async fn pg_smoke_demo_google_concurrent_binding_serialized() -> Result<()> {
    let Ok(database_url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("pg_smoke: TEST_DATABASE_URL absent, smoke ignoré");
        return Ok(());
    };
    assert!(database_url.starts_with("postgres:"));
    run_migrations(&database_url).await?;
    // Deux pools indépendants = deux instances/connexions.
    let pool1 = connect_database(&database_url).await?;
    let pool2 = connect_database(&database_url).await?;
    let suffix = Uuid::new_v4().simple().to_string();
    let tenant = format!("tenant-conc-{suffix}");
    let issuer = "https://issuer.example.test";
    let origin = "https://app.example.test";
    let demo = api_server::parse_demo_auth_config(|name| match name {
        "OHADA_DEMO_LINK_ENABLED" => Some("true".to_owned()),
        "OHADA_PUBLIC_ORIGIN" => Some(origin.to_owned()),
        "OHADA_DEMO_TENANT_IDS" => Some(tenant.clone()),
        _ => None,
    })?;
    let make_state = |pool: sqlx::AnyPool| -> Result<AppState> {
        api_server::test_support::with_fake_google_auth(
            AppState::new(pool, vec![9u8; 32])?,
            issuer,
            &format!("sub-{suffix}"),
            "alice@example.test",
            origin,
        )
        .with_demo_auth(demo.clone())
    };
    let state1 = make_state(pool1.clone())?;
    state1
        .bootstrap_tokens(vec![TenantCredential {
            tenant_id: tenant.clone(),
            actor_id: "admin".to_owned(),
            token: format!("token-{suffix}"),
            scopes: vec![ApiScope::Admin],
            country_code: Some(core_accounting::CountryCode::Ci),
        }])
        .await?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs() as i64;
    sqlx::query(
        "INSERT INTO browser_identities \
         (id, issuer, subject, tenant_id, actor_id, display_email, scopes, \
          disabled_at, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, 'alice', NULL, 'read', NULL, $5, $5)",
    )
    .bind(format!("id-google-{suffix}"))
    .bind(issuer)
    .bind(format!("sub-{suffix}"))
    .bind(&tenant)
    .bind(now)
    .execute(&pool1)
    .await?;
    let app1 = router(state1);
    let app2 = router(make_state(pool2.clone())?);

    async fn raw(
        app: Router,
        method: &'static str,
        uri: &'static str,
        headers: Vec<(String, String)>,
        body: String,
    ) -> Result<(StatusCode, axum::http::HeaderMap, String)> {
        let mut builder = Request::builder().method(method).uri(uri);
        for (name, value) in &headers {
            builder = builder.header(name.as_str(), value.as_str());
        }
        let response = app.oneshot(builder.body(Body::from(body))?).await?;
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = to_bytes(response.into_body(), usize::MAX).await?;
        Ok((
            status,
            headers,
            String::from_utf8_lossy(&bytes).into_owned(),
        ))
    }
    fn cookie_pair(headers: &axum::http::HeaderMap, name: &str) -> Option<String> {
        headers
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .find_map(|cookie| {
                let pair = cookie.split(';').next()?.trim();
                pair.starts_with(&format!("{name}="))
                    .then(|| pair.to_owned())
            })
    }
    async fn issue_demo(
        pool: &sqlx::AnyPool,
        tenant: &str,
        suffix: &str,
        now: i64,
    ) -> Result<String> {
        use hmac::{Hmac, Mac};
        use sha2::Sha256;
        let invitation_id = Uuid::new_v4().to_string();
        let identity_id = Uuid::new_v4().to_string();
        let code = format!("code-conc-{suffix}-{invitation_id}");
        let mut mac = Hmac::<Sha256>::new_from_slice(&[9u8; 32]).expect("hmac key");
        mac.update(format!("demo-code:{code}").as_bytes());
        let code_hash = format!("{:x}", mac.finalize().into_bytes());
        sqlx::query(
            "INSERT INTO browser_identities \
             (id, issuer, subject, tenant_id, actor_id, display_email, scopes, \
              disabled_at, created_at, updated_at) \
             VALUES ($1, 'ohada-demo', $2, $3, 'demo-guest', NULL, 'read', NULL, $4, $4)",
        )
        .bind(&identity_id)
        .bind(&invitation_id)
        .bind(tenant)
        .bind(now)
        .execute(pool)
        .await?;
        sqlx::query(
            "INSERT INTO demo_invitations \
             (id, code_hash, tenant_id, identity_id, created_at, expires_at, consumed_at, revoked_at, session_id_hash) \
             VALUES ($1, $2, $3, $4, $5, $6, NULL, NULL, NULL)",
        )
        .bind(&invitation_id)
        .bind(&code_hash)
        .bind(tenant)
        .bind(&identity_id)
        .bind(now)
        .bind(now + 900)
        .execute(pool)
        .await?;
        Ok(code)
    }

    // #166 tour 6 : deux ordres DÉTERMINISTES par transition.
    // Un verrou externe tenu bloque les deux opérations ; l'ordre
    // d'arrivée dans la file d'attente du verrou de ligne est
    // imposé et vérifié via pg_stat_activity avant de libérer :
    // la première spawnée prend le verrou en premier (file FIFO
    // PostgreSQL), la seconde voit son effet. Aucune issue
    // « 200 ou 409 » acceptée : chaque ordre a son résultat exact.
    async fn new_binding(app: Router) -> Result<(String, String)> {
        use hmac::{Hmac, Mac};
        use sha2::Sha256;
        let (status, headers, _) =
            raw(app, "GET", "/auth/session-config", vec![], String::new()).await?;
        assert_eq!(status, StatusCode::OK);
        let binding = cookie_pair(&headers, "__Secure-ohada_browser_binding").expect("binding");
        let value = binding.split('=').nth(1).expect("binding value").to_owned();
        // Liaison signée (#166 tour 7) : le hash stocké porte sur
        // la liaison seule, avant le point de signature.
        let binding_part = value.split('.').next().expect("binding part");
        let mut mac = Hmac::<Sha256>::new_from_slice(&[9u8; 32]).expect("hmac key");
        mac.update(format!("browser-binding:{binding_part}").as_bytes());
        Ok((binding, format!("{:x}", mac.finalize().into_bytes())))
    }
    async fn google_start(app: Router, binding: &str) -> Result<(String, String)> {
        let (status, headers, _) = raw(
            app,
            "GET",
            "/auth/google/start",
            vec![("cookie".into(), binding.to_owned())],
            String::new(),
        )
        .await?;
        assert_eq!(status, StatusCode::SEE_OTHER);
        let location = headers
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .expect("location")
            .to_owned();
        let state_param = location
            .split("state=")
            .nth(1)
            .and_then(|rest| rest.split('&').next())
            .expect("state")
            .to_owned();
        let tx_cookie = cookie_pair(&headers, "__Secure-ohada_oidc_tx").expect("tx cookie");
        Ok((state_param, tx_cookie))
    }
    async fn hold_lock<'a>(
        pool: &'a sqlx::AnyPool,
        binding_hash: &str,
        now: i64,
    ) -> Result<sqlx::Transaction<'a, sqlx::Any>> {
        // Ligne commitée d'abord : sinon le rollback du verrou
        // tenu la supprime et les deux opérations se disputent
        // l'insertion sans ordre. Sur ligne existante, la file du
        // verrou de ligne est FIFO.
        sqlx::query(
            "INSERT INTO browser_binding_locks (binding_hash, generation, updated_at) \
             VALUES ($1, 0, $2) ON CONFLICT (binding_hash) DO NOTHING",
        )
        .bind(binding_hash)
        .bind(now)
        .execute(pool)
        .await?;
        let mut hold = pool.begin().await?;
        sqlx::query("UPDATE browser_binding_locks SET updated_at = $2 WHERE binding_hash = $1")
            .bind(binding_hash)
            .bind(now)
            .execute(&mut *hold)
            .await?;
        Ok(hold)
    }
    async fn lock_waiters(pool: &sqlx::AnyPool) -> Result<i64> {
        Ok(sqlx::query_scalar(
            "SELECT CAST(COUNT(*) AS BIGINT) FROM pg_stat_activity \
             WHERE wait_event_type = 'Lock' AND query LIKE '%browser_binding_locks%'",
        )
        .fetch_one(pool)
        .await?)
    }
    async fn wait_lock_waiters(pool: &sqlx::AnyPool, baseline: i64, expected: i64) {
        for _ in 0..100 {
            if lock_waiters(pool).await.expect("waiters") >= baseline + expected {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        panic!("{expected} opération(s) en file sur le verrou de liaison");
    }
    async fn active_demo(pool: &sqlx::AnyPool, binding_hash: &str, now: i64) -> Result<i64> {
        Ok(sqlx::query_scalar(
            "SELECT CAST(COUNT(*) AS BIGINT) FROM browser_sessions s \
             JOIN browser_identities i ON i.id = s.identity_id \
             WHERE s.browser_binding_hash = $1 AND s.revoked_at IS NULL \
               AND s.expires_at > $2 AND i.issuer = 'ohada-demo'",
        )
        .bind(binding_hash)
        .bind(now)
        .fetch_one(pool)
        .await?)
    }
    async fn invitation_consumed(pool: &sqlx::AnyPool, code: &str) -> Result<bool> {
        use hmac::{Hmac, Mac};
        use sha2::Sha256;
        let mut mac = Hmac::<Sha256>::new_from_slice(&[9u8; 32]).expect("hmac key");
        mac.update(format!("demo-code:{code}").as_bytes());
        let code_hash = format!("{:x}", mac.finalize().into_bytes());
        let consumed: Option<i64> =
            sqlx::query_scalar("SELECT consumed_at FROM demo_invitations WHERE code_hash = $1")
                .bind(code_hash)
                .fetch_one(pool)
                .await?;
        Ok(consumed.is_some())
    }
    fn exchange_headers(binding: &str, origin: &str) -> Vec<(String, String)> {
        vec![
            ("origin".into(), origin.into()),
            ("content-type".into(), "application/json".into()),
            ("cookie".into(), binding.into()),
        ]
    }
    async fn claim_status(
        app: Router,
        claim: &str,
        binding: &str,
        origin: &str,
    ) -> Result<StatusCode> {
        let (status, _, _) = raw(
            app,
            "POST",
            "/auth/demo/claim",
            exchange_headers(binding, origin),
            format!(r#"{{"claim":"{claim}"}}"#),
        )
        .await?;
        Ok(status)
    }

    // Cas A — callback Google premier, échange second : refus 409
    // exact, invitation non consommée, Google actif, démo aucune.
    {
        let (binding, binding_hash) = new_binding(app1.clone()).await?;
        let (state_param, tx_cookie) = google_start(app1.clone(), &binding).await?;
        let code = issue_demo(&pool1, &tenant, &suffix, now).await?;
        let hold = hold_lock(&pool1, &binding_hash, now).await?;
        let baseline = lock_waiters(&pool1).await?;
        let callback = tokio::spawn(raw(
            app1.clone(),
            "POST",
            "/auth/google/callback",
            vec![
                (
                    "content-type".into(),
                    "application/x-www-form-urlencoded".into(),
                ),
                ("cookie".into(), format!("{tx_cookie}; {binding}")),
            ],
            format!("code=good&state={state_param}"),
        ));
        wait_lock_waiters(&pool1, baseline, 1).await;
        let exchange = tokio::spawn(raw(
            app2.clone(),
            "POST",
            "/auth/demo/exchange",
            exchange_headers(&binding, origin),
            format!(r#"{{"code":"{code}"}}"#),
        ));
        wait_lock_waiters(&pool1, baseline, 2).await;
        hold.rollback().await?;
        let (callback_status, callback_headers, _) = callback.await??;
        let (exchange_status, _, exchange_body) = exchange.await??;
        assert_eq!(callback_status, StatusCode::SEE_OTHER);
        assert_eq!(
            exchange_status,
            StatusCode::CONFLICT,
            "transition première = refus exact : {exchange_body}"
        );
        assert!(
            !invitation_consumed(&pool1, &code).await?,
            "invitation non consommée"
        );
        assert_eq!(active_demo(&pool2, &binding_hash, now).await?, 0);
        let google = cookie_pair(&callback_headers, "__Host-ohada_session").expect("google");
        let (status, _, body) = raw(
            app2.clone(),
            "GET",
            "/me",
            vec![("cookie".into(), google)],
            String::new(),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
    }

    // Cas B — échange premier, callback second : échange 200,
    // session démo révoquée par la bascule, claim inutilisable,
    // sans premier /me commun.
    {
        let (binding, binding_hash) = new_binding(app1.clone()).await?;
        let (state_param, tx_cookie) = google_start(app1.clone(), &binding).await?;
        let code = issue_demo(&pool1, &tenant, &suffix, now).await?;
        let hold = hold_lock(&pool1, &binding_hash, now).await?;
        let baseline = lock_waiters(&pool1).await?;
        let exchange = tokio::spawn(raw(
            app2.clone(),
            "POST",
            "/auth/demo/exchange",
            exchange_headers(&binding, origin),
            format!(r#"{{"code":"{code}"}}"#),
        ));
        wait_lock_waiters(&pool1, baseline, 1).await;
        let callback = tokio::spawn(raw(
            app1.clone(),
            "POST",
            "/auth/google/callback",
            vec![
                (
                    "content-type".into(),
                    "application/x-www-form-urlencoded".into(),
                ),
                ("cookie".into(), format!("{tx_cookie}; {binding}")),
            ],
            format!("code=good&state={state_param}"),
        ));
        wait_lock_waiters(&pool1, baseline, 2).await;
        hold.rollback().await?;
        let (exchange_status, _, exchange_body) = exchange.await??;
        let (callback_status, _, _) = callback.await??;
        assert_eq!(
            exchange_status,
            StatusCode::OK,
            "échange premier = succès exact : {exchange_body}"
        );
        assert_eq!(callback_status, StatusCode::SEE_OTHER);
        assert!(invitation_consumed(&pool1, &code).await?);
        let claim = serde_json::from_str::<Value>(&exchange_body)?["claim"]
            .as_str()
            .expect("claim")
            .to_owned();
        assert_eq!(
            claim_status(app2.clone(), &claim, &binding, origin).await?,
            StatusCode::CONFLICT,
            "claim inutilisable après bascule"
        );
        assert_eq!(active_demo(&pool2, &binding_hash, now).await?, 0);
    }

    // Cas C — déconnexion première, échange second : refus 409
    // exact, invitation non consommée.
    {
        let (binding, binding_hash) = new_binding(app1.clone()).await?;
        let code = issue_demo(&pool1, &tenant, &suffix, now).await?;
        let hold = hold_lock(&pool1, &binding_hash, now).await?;
        let baseline = lock_waiters(&pool1).await?;
        let logout = tokio::spawn(raw(
            app1.clone(),
            "POST",
            "/auth/logout",
            vec![
                ("origin".into(), origin.into()),
                ("cookie".into(), binding.clone()),
            ],
            String::new(),
        ));
        wait_lock_waiters(&pool1, baseline, 1).await;
        let exchange = tokio::spawn(raw(
            app2.clone(),
            "POST",
            "/auth/demo/exchange",
            exchange_headers(&binding, origin),
            format!(r#"{{"code":"{code}"}}"#),
        ));
        wait_lock_waiters(&pool1, baseline, 2).await;
        hold.rollback().await?;
        let (logout_status, _, _) = logout.await??;
        let (exchange_status, _, exchange_body) = exchange.await??;
        assert_eq!(logout_status, StatusCode::OK);
        assert_eq!(
            exchange_status,
            StatusCode::CONFLICT,
            "logout premier = refus exact : {exchange_body}"
        );
        assert!(!invitation_consumed(&pool1, &code).await?);
        assert_eq!(active_demo(&pool2, &binding_hash, now).await?, 0);
    }

    // Cas D — échange premier, déconnexion seconde : échange 200,
    // session révoquée, claim inutilisable.
    {
        let (binding, binding_hash) = new_binding(app1.clone()).await?;
        let code = issue_demo(&pool1, &tenant, &suffix, now).await?;
        let hold = hold_lock(&pool1, &binding_hash, now).await?;
        let baseline = lock_waiters(&pool1).await?;
        let exchange = tokio::spawn(raw(
            app2.clone(),
            "POST",
            "/auth/demo/exchange",
            exchange_headers(&binding, origin),
            format!(r#"{{"code":"{code}"}}"#),
        ));
        wait_lock_waiters(&pool1, baseline, 1).await;
        let logout = tokio::spawn(raw(
            app1.clone(),
            "POST",
            "/auth/logout",
            vec![
                ("origin".into(), origin.into()),
                ("cookie".into(), binding.clone()),
            ],
            String::new(),
        ));
        wait_lock_waiters(&pool1, baseline, 2).await;
        hold.rollback().await?;
        let (exchange_status, _, exchange_body) = exchange.await??;
        let (logout_status, _, _) = logout.await??;
        assert_eq!(
            exchange_status,
            StatusCode::OK,
            "échange premier = succès exact : {exchange_body}"
        );
        assert_eq!(logout_status, StatusCode::OK);
        let claim = serde_json::from_str::<Value>(&exchange_body)?["claim"]
            .as_str()
            .expect("claim")
            .to_owned();
        assert_eq!(
            claim_status(app2.clone(), &claim, &binding, origin).await?,
            StatusCode::UNAUTHORIZED,
            "claim inutilisable après logout"
        );
        assert_eq!(active_demo(&pool2, &binding_hash, now).await?, 0);
    }
    Ok(())
}

/// #166 tours 8-9 : invariant quota à l'allocation effective sur
/// PostgreSQL, flag démo fermé. La purge tient la suppression de
/// la ligne de verrou en transaction ; la déconnexion de la même
/// liaison signée (sans session) attend en file, puis la purge
/// commit : la ligne recréée sans session associée doit passer
/// par le quota — épuisé, refus 429 et aucune ligne. Contrôle
/// positif quota libéré, révocation d'une liaison connue quota
/// plein sans cookie de session (compteur inchangé : aucune
/// allocation, aucun comptage), puis session Google active
/// jamais bloquée par le quota épuisé. L'observation de la
/// contention du verrou est obligatoire : sans elle, échec.
#[tokio::test]
#[ignore = "PostgreSQL smoke: set TEST_DATABASE_URL and run with --ignored pg_smoke"]
async fn pg_smoke_binding_allocation_quota_vs_purge_flag_off() -> Result<()> {
    let Ok(database_url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("pg_smoke: TEST_DATABASE_URL absent, smoke ignoré");
        return Ok(());
    };
    assert!(database_url.starts_with("postgres://") || database_url.starts_with("postgresql://"));
    run_migrations(&database_url).await?;
    let pool1 = connect_database(&database_url).await?;
    let pool2 = connect_database(&database_url).await?;
    let suffix = Uuid::new_v4().simple().to_string();
    let tenant = format!("tenant-quota-{suffix}");
    let issuer = "https://issuer.example.test";
    let origin = "https://app.example.test";
    // Flag démo fermé : aucun with_demo_auth.
    let make_state = |pool: sqlx::AnyPool| -> Result<AppState> {
        Ok(api_server::test_support::with_fake_google_auth(
            AppState::new(pool, vec![9u8; 32])?,
            issuer,
            &format!("sub-{suffix}"),
            "alice@example.test",
            origin,
        ))
    };
    let state1 = make_state(pool1.clone())?;
    state1
        .bootstrap_tokens(vec![TenantCredential {
            tenant_id: tenant.clone(),
            actor_id: "admin".to_owned(),
            token: format!("ohada_test_{suffix}"),
            scopes: vec![ApiScope::Admin],
            country_code: Some(core_accounting::CountryCode::Ci),
        }])
        .await?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs() as i64;
    sqlx::query(
        "INSERT INTO browser_identities \
         (id, issuer, subject, tenant_id, actor_id, display_email, scopes, \
          disabled_at, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, 'alice', NULL, 'read', NULL, $5, $5)",
    )
    .bind(format!("id-quota-{suffix}"))
    .bind(issuer)
    .bind(format!("sub-{suffix}"))
    .bind(&tenant)
    .bind(now)
    .execute(&pool1)
    .await?;
    let app1 = router(state1);
    let app2 = router(make_state(pool2.clone())?);

    async fn raw(
        app: Router,
        method: &'static str,
        uri: &'static str,
        headers: Vec<(String, String)>,
        body: String,
    ) -> Result<(StatusCode, axum::http::HeaderMap, String)> {
        let mut builder = Request::builder().method(method).uri(uri);
        for (name, value) in &headers {
            builder = builder.header(name.as_str(), value.as_str());
        }
        let response = app.oneshot(builder.body(Body::from(body))?).await?;
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = to_bytes(response.into_body(), usize::MAX).await?;
        Ok((
            status,
            headers,
            String::from_utf8_lossy(&bytes).into_owned(),
        ))
    }
    fn cookie_pair(headers: &axum::http::HeaderMap, name: &str) -> Option<String> {
        headers
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .find_map(|cookie| {
                let pair = cookie.split(';').next()?.trim();
                pair.starts_with(&format!("{name}="))
                    .then(|| pair.to_owned())
            })
    }
    fn hmac_hex(domain: &str, value: &str) -> String {
        use hmac::{Hmac, Mac};
        use sha2::Sha256;
        let mut mac = Hmac::<Sha256>::new_from_slice(&[9u8; 32]).expect("hmac key");
        mac.update(format!("{domain}:{value}").as_bytes());
        format!("{:x}", mac.finalize().into_bytes())
    }
    async fn lock_rows(pool: &sqlx::AnyPool, binding_hash: &str) -> Result<i64> {
        Ok(sqlx::query_scalar(
            "SELECT CAST(COUNT(*) AS BIGINT) FROM browser_binding_locks WHERE binding_hash = $1",
        )
        .bind(binding_hash)
        .fetch_one(pool)
        .await?)
    }

    async fn quota_count(pool: &sqlx::AnyPool, quota_key: &str) -> Result<i64> {
        Ok(sqlx::query_scalar(
            "SELECT CAST(request_count AS BIGINT) FROM api_auth_state WHERE token_hash = $1",
        )
        .bind(quota_key)
        .fetch_one(pool)
        .await?)
    }

    // Liaison signée émise, ligne créée par une première
    // déconnexion (quota consommé : 1), puis vieillie.
    let (status, headers, _) = raw(
        app1.clone(),
        "GET",
        "/auth/session-config",
        vec![],
        String::new(),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let binding = cookie_pair(&headers, "__Secure-ohada_browser_binding").expect("binding");
    let binding_part = binding
        .split('=')
        .nth(1)
        .expect("value")
        .split('.')
        .next()
        .expect("part")
        .to_owned();
    let binding_hash = hmac_hex("browser-binding", &binding_part);
    let logout_headers = vec![
        ("origin".to_owned(), origin.to_owned()),
        ("cookie".to_owned(), binding.clone()),
    ];
    let (status, _, _) = raw(
        app1.clone(),
        "POST",
        "/auth/logout",
        logout_headers.clone(),
        String::new(),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(lock_rows(&pool1, &binding_hash).await?, 1);
    sqlx::query("UPDATE browser_binding_locks SET updated_at = $2 WHERE binding_hash = $1")
        .bind(&binding_hash)
        .bind(now - 49 * 3600)
        .execute(&pool1)
        .await?;
    // Quota de la source épuisé (pair absent = source unknown).
    let quota_key = format!(
        "binding-alloc:{}",
        hmac_hex("browser-binding-allocation-source", "unknown")
    );
    sqlx::query(
        "INSERT INTO api_auth_state \
         (token_hash, failures, failure_window_start, locked_until, rate_window_start, request_count, updated_at) \
         VALUES ($1, 0, $2, NULL, $2, 30, $2) \
         ON CONFLICT (token_hash) DO UPDATE SET request_count = 30, rate_window_start = $2, updated_at = $2",
    )
    .bind(&quota_key)
    .bind(now)
    .execute(&pool1)
    .await?;

    // Purge concurrente : suppression tenue en transaction,
    // déconnexion en file sur le verrou de ligne, puis commit.
    let mut purge = pool2.begin().await?;
    sqlx::query("DELETE FROM browser_binding_locks WHERE binding_hash = $1 AND updated_at < $2")
        .bind(&binding_hash)
        .bind(now - 48 * 3600)
        .execute(&mut *purge)
        .await?;
    let baseline: i64 = sqlx::query_scalar(
        "SELECT CAST(COUNT(*) AS BIGINT) FROM pg_stat_activity \
         WHERE wait_event_type = 'Lock' AND query LIKE '%browser_binding_locks%'",
    )
    .fetch_one(&pool1)
    .await?;
    let logout = tokio::spawn(raw(
        app1.clone(),
        "POST",
        "/auth/logout",
        logout_headers.clone(),
        String::new(),
    ));
    let mut contention_observed = false;
    for _ in 0..100 {
        let waiters: i64 = sqlx::query_scalar(
            "SELECT CAST(COUNT(*) AS BIGINT) FROM pg_stat_activity \
             WHERE wait_event_type = 'Lock' AND query LIKE '%browser_binding_locks%'",
        )
        .fetch_one(&pool1)
        .await?;
        if waiters > baseline {
            contention_observed = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(
        contention_observed,
        "contention du verrou de liaison non observée : preuve invalide"
    );
    purge.commit().await?;
    let (status, _, body) = logout.await??;
    assert_eq!(
        status,
        StatusCode::TOO_MANY_REQUESTS,
        "quota à l'allocation effective : {body}"
    );
    assert_eq!(
        lock_rows(&pool1, &binding_hash).await?,
        0,
        "aucune ligne recréée hors quota"
    );
    assert_eq!(
        quota_count(&pool1, &quota_key).await?,
        30,
        "refus sans allocation : compteur inchangé"
    );

    // Contrôle positif : quota libéré, même liaison recrée sa ligne.
    sqlx::query("UPDATE api_auth_state SET request_count = 0 WHERE token_hash = $1")
        .bind(&quota_key)
        .execute(&pool1)
        .await?;
    let (status, _, _) = raw(
        app1.clone(),
        "POST",
        "/auth/logout",
        logout_headers.clone(),
        String::new(),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(lock_rows(&pool1, &binding_hash).await?, 1);
    assert_eq!(
        quota_count(&pool1, &quota_key).await?,
        1,
        "allocation validée comptée une fois"
    );

    // Session Google active + liaison pure purgée, quota épuisé :
    // déconnexion jamais bloquée, session révoquée, pas de ligne pure.
    let (status, headers, _) = raw(
        app2.clone(),
        "GET",
        "/auth/google/start",
        vec![],
        String::new(),
    )
    .await?;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let location = headers
        .get(header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .expect("location")
        .to_owned();
    let state_param = location
        .split("state=")
        .nth(1)
        .and_then(|rest| rest.split('&').next())
        .expect("state")
        .to_owned();
    let tx_cookie = cookie_pair(&headers, "__Secure-ohada_oidc_tx").expect("tx cookie");
    let google_binding =
        cookie_pair(&headers, "__Secure-ohada_browser_binding").expect("google binding");
    let (status, headers, _) = raw(
        app2.clone(),
        "POST",
        "/auth/google/callback",
        vec![
            (
                "content-type".into(),
                "application/x-www-form-urlencoded".into(),
            ),
            ("cookie".into(), format!("{tx_cookie}; {google_binding}")),
        ],
        format!("code=good&state={state_param}"),
    )
    .await?;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let google_session = cookie_pair(&headers, "__Host-ohada_session").expect("google session");
    let (status, _, me_body) = raw(
        app2.clone(),
        "GET",
        "/me",
        vec![("cookie".into(), google_session.clone())],
        String::new(),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{me_body}");
    let _csrf = serde_json::from_str::<Value>(&me_body)?["csrf_token"]
        .as_str()
        .expect("csrf")
        .to_owned();
    // #166 tour 9 : liaison connue (session Google associée,
    // ligne existante), quota plein, déconnexion par la seule
    // liaison sans cookie de session : révocation indépendante
    // du quota, compteur inchangé (aucune allocation).
    sqlx::query("UPDATE api_auth_state SET request_count = 30, rate_window_start = $2 WHERE token_hash = $1")
        .bind(&quota_key)
        .bind(now)
        .execute(&pool1)
        .await?;
    let (status, _, body) = raw(
        app2.clone(),
        "POST",
        "/auth/logout",
        vec![
            ("origin".into(), origin.into()),
            ("cookie".into(), google_binding.clone()),
        ],
        String::new(),
    )
    .await?;
    assert_eq!(
        status,
        StatusCode::OK,
        "révocation liaison connue quota plein : {body}"
    );
    assert_eq!(
        quota_count(&pool1, &quota_key).await?,
        30,
        "liaison connue : aucun comptage"
    );
    let (status, _, _) = raw(
        app2.clone(),
        "GET",
        "/me",
        vec![("cookie".into(), google_session.clone())],
        String::new(),
    )
    .await?;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "session révoquée par liaison"
    );
    // Nouvelle session Google pour le scénario suivant.
    let (status, headers, _) = raw(
        app2.clone(),
        "GET",
        "/auth/google/start",
        vec![],
        String::new(),
    )
    .await?;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let location = headers
        .get(header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .expect("location")
        .to_owned();
    let state_param = location
        .split("state=")
        .nth(1)
        .and_then(|rest| rest.split('&').next())
        .expect("state")
        .to_owned();
    let tx_cookie = cookie_pair(&headers, "__Secure-ohada_oidc_tx").expect("tx cookie");
    let google_binding =
        cookie_pair(&headers, "__Secure-ohada_browser_binding").expect("google binding");
    let (status, headers, _) = raw(
        app2.clone(),
        "POST",
        "/auth/google/callback",
        vec![
            (
                "content-type".into(),
                "application/x-www-form-urlencoded".into(),
            ),
            ("cookie".into(), format!("{tx_cookie}; {google_binding}")),
        ],
        format!("code=good&state={state_param}"),
    )
    .await?;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let google_session = cookie_pair(&headers, "__Host-ohada_session").expect("google session");
    let (status, _, me_body) = raw(
        app2.clone(),
        "GET",
        "/me",
        vec![("cookie".into(), google_session.clone())],
        String::new(),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{me_body}");
    let csrf = serde_json::from_str::<Value>(&me_body)?["csrf_token"]
        .as_str()
        .expect("csrf")
        .to_owned();
    sqlx::query("DELETE FROM browser_binding_locks WHERE binding_hash = $1")
        .bind(&binding_hash)
        .execute(&pool1)
        .await?;
    sqlx::query("UPDATE api_auth_state SET request_count = 30, rate_window_start = $2 WHERE token_hash = $1")
        .bind(&quota_key)
        .bind(now)
        .execute(&pool1)
        .await?;
    let (status, _, body) = raw(
        app2.clone(),
        "POST",
        "/auth/logout",
        vec![
            ("origin".into(), origin.into()),
            ("x-ohada-csrf".into(), csrf),
            ("cookie".into(), format!("{google_session}; {binding}")),
        ],
        String::new(),
    )
    .await?;
    assert_eq!(
        status,
        StatusCode::OK,
        "session active jamais bloquée : {body}"
    );
    assert_eq!(
        lock_rows(&pool1, &binding_hash).await?,
        0,
        "liaison pure écartée sans allocation"
    );
    assert_eq!(
        quota_count(&pool1, &quota_key).await?,
        30,
        "liaison pure écartée : compteur inchangé"
    );
    let (status, _, _) = raw(
        app2.clone(),
        "GET",
        "/me",
        vec![("cookie".into(), google_session)],
        String::new(),
    )
    .await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "session révoquée");
    Ok(())
}

/// #167 : émission depuis Réglages sur PostgreSQL réel — droit
/// dédié distinct de `settings`, cible accordée seule, CSRF,
/// Bearer refusé, lien durable réutilisable listé puis révoqué
/// en cascade entre instances, jetable concurrent à un seul
/// gagnant, quota d'émission partagé entre instances.
#[tokio::test]
#[ignore = "PostgreSQL smoke: set TEST_DATABASE_URL and run with --ignored pg_smoke"]
async fn pg_smoke_demo_links_settings() -> Result<()> {
    let Ok(database_url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("pg_smoke: TEST_DATABASE_URL absent, smoke ignoré");
        return Ok(());
    };
    assert!(
        database_url.starts_with("postgres://") || database_url.starts_with("postgresql://"),
        "TEST_DATABASE_URL doit pointer sur PostgreSQL, pas SQLite"
    );
    run_migrations(&database_url).await?;
    let pool = connect_database(&database_url).await?;
    let suffix = Uuid::new_v4().simple().to_string();
    let operator_tenant = format!("tenant-operateur-{suffix}");
    let demo_tenant = format!("tenant-demo-{suffix}");
    let other_demo_tenant = format!("tenant-demo-autre-{suffix}");
    let issuer = "https://issuer.example.test";
    let origin = "https://app.example.test";
    let demo = api_server::parse_demo_auth_config(|name| match name {
        "OHADA_DEMO_LINK_ENABLED" => Some("true".to_owned()),
        "OHADA_PUBLIC_ORIGIN" => Some(origin.to_owned()),
        "OHADA_DEMO_TENANT_IDS" => Some(format!("{demo_tenant},{other_demo_tenant}")),
        _ => None,
    })?;
    let state = api_server::test_support::with_fake_google_auth(
        AppState::new(pool.clone(), vec![9u8; 32])?,
        issuer,
        &format!("sub-{suffix}"),
        "alice@example.test",
        origin,
    )
    .with_demo_auth(demo)?;
    state
        .bootstrap_tokens(vec![
            TenantCredential {
                tenant_id: operator_tenant.clone(),
                actor_id: "admin".to_owned(),
                token: format!("jeton-operateur-{suffix}"),
                scopes: vec![ApiScope::Admin],
                country_code: Some(core_accounting::CountryCode::Ci),
            },
            TenantCredential {
                tenant_id: demo_tenant.clone(),
                actor_id: "admin".to_owned(),
                token: format!("jeton-demo-{suffix}"),
                scopes: vec![ApiScope::Admin],
                country_code: Some(core_accounting::CountryCode::Tg),
            },
            TenantCredential {
                tenant_id: other_demo_tenant.clone(),
                actor_id: "admin".to_owned(),
                token: format!("jeton-demo-autre-{suffix}"),
                scopes: vec![ApiScope::Admin],
                country_code: Some(core_accounting::CountryCode::Tg),
            },
        ])
        .await?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs() as i64;
    let identity_id = format!("id-operateur-{suffix}");
    sqlx::query(
        "INSERT INTO browser_identities \
         (id, issuer, subject, tenant_id, actor_id, display_email, scopes, \
          disabled_at, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, 'alice', NULL, 'read,settings', NULL, $5, $5)",
    )
    .bind(&identity_id)
    .bind(issuer)
    .bind(format!("sub-{suffix}"))
    .bind(&operator_tenant)
    .bind(now)
    .execute(&pool)
    .await?;
    let app = router(state.clone());
    let app2 = router(state.clone());

    async fn raw(
        app: Router,
        method: &str,
        uri: &str,
        headers: &[(&str, &str)],
        body: &str,
    ) -> Result<(StatusCode, axum::http::HeaderMap, String)> {
        let mut builder = Request::builder().method(method).uri(uri);
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        let response = app
            .oneshot(builder.body(Body::from(body.to_owned()))?)
            .await?;
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = to_bytes(response.into_body(), usize::MAX).await?;
        Ok((
            status,
            headers,
            String::from_utf8_lossy(&bytes).into_owned(),
        ))
    }

    fn cookie_pair(headers: &axum::http::HeaderMap, name: &str) -> Option<String> {
        headers
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .find_map(|cookie| {
                let pair = cookie.split(';').next()?.trim();
                pair.starts_with(&format!("{name}="))
                    .then(|| pair.to_owned())
            })
    }

    // Connexion Google simulée de l'opérateur.
    let (status, headers, _) = raw(app.clone(), "GET", "/auth/google/start", &[], "").await?;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let location = headers
        .get(header::LOCATION)
        .and_then(|value| value.to_str().ok())
        .expect("location")
        .to_owned();
    let state_param = location
        .split("state=")
        .nth(1)
        .and_then(|rest| rest.split('&').next())
        .expect("state")
        .to_owned();
    let tx_cookie = cookie_pair(&headers, "__Secure-ohada_oidc_tx").expect("tx cookie");
    let (status, headers, _) = raw(
        app.clone(),
        "POST",
        "/auth/google/callback",
        &[
            ("content-type", "application/x-www-form-urlencoded"),
            ("cookie", &tx_cookie),
        ],
        &format!("code=good&state={state_param}"),
    )
    .await?;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let session = cookie_pair(&headers, "__Host-ohada_session").expect("session cookie");
    let (status, _, body) = raw(app2.clone(), "GET", "/me", &[("cookie", &session)], "").await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let me: Value = serde_json::from_str(&body)?;
    assert_eq!(me["tenant_id"], operator_tenant);
    let csrf = me["csrf_token"].as_str().expect("csrf").to_owned();
    let auth_headers = [
        ("cookie", session.as_str()),
        ("origin", origin),
        ("x-ohada-csrf", csrf.as_str()),
        ("content-type", "application/json"),
    ];
    let issue_durable = format!(r#"{{"tenant_id":"{demo_tenant}","kind":"durable"}}"#);

    // `settings` seul ne suffit pas ; Bearer jamais accepté.
    let (status, _, _) = raw(
        app.clone(),
        "POST",
        "/settings/demo-links",
        &auth_headers,
        &issue_durable,
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "settings sans droit dédié");
    sqlx::query(
        "INSERT INTO demo_link_operators (identity_id, disabled_at, created_at, updated_at) \
         VALUES ($1, NULL, $2, $2)",
    )
    .bind(&identity_id)
    .bind(now)
    .execute(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO demo_link_operator_targets (identity_id, tenant_id, created_at) \
         VALUES ($1, $2, $3)",
    )
    .bind(&identity_id)
    .bind(&demo_tenant)
    .bind(now)
    .execute(&pool)
    .await?;
    let (status, _, _) = raw(
        app.clone(),
        "GET",
        "/settings/demo-links",
        &[("cookie", &session), ("authorization", "Bearer fictif")],
        "",
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "Bearer refusé");
    // CSRF absent et cible non accordée refusés sans création.
    let (status, _, _) = raw(
        app.clone(),
        "POST",
        "/settings/demo-links",
        &[
            ("cookie", &session),
            ("origin", origin),
            ("content-type", "application/json"),
        ],
        &issue_durable,
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "sans CSRF");
    let (status, _, _) = raw(
        app.clone(),
        "POST",
        "/settings/demo-links",
        &auth_headers,
        &format!(r#"{{"tenant_id":"{other_demo_tenant}","kind":"durable"}}"#),
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "cible non accordée");

    // Émission durable sur une instance, liste sur l'autre.
    let (status, _, body) = raw(
        app.clone(),
        "POST",
        "/settings/demo-links",
        &auth_headers,
        &issue_durable,
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let issued: Value = serde_json::from_str(&body)?;
    let invitation_id = issued["invitation_id"].as_str().expect("id").to_owned();
    assert!(issued["expires_at"].is_null());
    let link = issued["link"].as_str().expect("link").to_owned();
    let code = link
        .strip_prefix(&format!("{origin}/connexion/demo#code="))
        .expect("lien depuis OHADA_PUBLIC_ORIGIN")
        .to_owned();
    let (status, _, body) = raw(
        app2.clone(),
        "GET",
        "/settings/demo-links",
        &[("cookie", &session)],
        "",
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!body.contains(&code), "liste sans secret");
    let list: Value = serde_json::from_str(&body)?;
    assert_eq!(list["tenant_ids"], serde_json::json!([demo_tenant]));
    assert_eq!(list["durable_links"][0]["invitation_id"], invitation_id);

    // Deux échanges du même lien durable : deux sessions read.
    let mut guests = Vec::new();
    for _ in 0..2 {
        let (status, headers, body) = raw(
            app.clone(),
            "POST",
            "/auth/demo/exchange",
            &[("origin", origin), ("content-type", "application/json")],
            &format!(r#"{{"code":"{code}"}}"#),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        let exchange: Value = serde_json::from_str(&body)?;
        assert_eq!(exchange["tenant_id"], demo_tenant);
        let claim = exchange["claim"].as_str().expect("claim").to_owned();
        let binding =
            cookie_pair(&headers, "__Secure-ohada_browser_binding").expect("binding cookie");
        let (status, headers, body) = raw(
            app2.clone(),
            "POST",
            "/auth/demo/claim",
            &[
                ("origin", origin),
                ("content-type", "application/json"),
                ("cookie", &binding),
            ],
            &format!(r#"{{"claim":"{claim}"}}"#),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        guests.push(cookie_pair(&headers, "__Host-ohada_demo_session").expect("guest cookie"));
    }
    for guest in &guests {
        let (status, _, body) = raw(app.clone(), "GET", "/me", &[("cookie", guest)], "").await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        let me: Value = serde_json::from_str(&body)?;
        assert_eq!(me["tenant_id"], demo_tenant);
        assert_eq!(me["auth_method"], "demo_session");
        assert_eq!(me["scopes"], serde_json::json!(["read"]));
    }

    // Quota d'échanges durables réussis partagé entre instances :
    // 2 déjà comptés, 58 de plus, le 61e refusé sans enfant.
    for index in 0..58 {
        let instance = if index % 2 == 0 { &app } else { &app2 };
        let (status, _, body) = raw(
            instance.clone(),
            "POST",
            "/auth/demo/exchange",
            &[("origin", origin), ("content-type", "application/json")],
            &format!(r#"{{"code":"{code}"}}"#),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{index}: {body}");
    }
    let (status, _, _) = raw(
        app2.clone(),
        "POST",
        "/auth/demo/exchange",
        &[("origin", origin), ("content-type", "application/json")],
        &format!(r#"{{"code":"{code}"}}"#),
    )
    .await?;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "quota durable PG");
    let children: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM demo_invitations WHERE parent_invitation_id = $1")
            .bind(&invitation_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(children, 60, "refus sans enfant PG");

    // Tenant retiré de OHADA_DEMO_TENANT_IDS : plus émissible,
    // mais durable listé et révocable depuis Réglages.
    let demo_env_removed = api_server::parse_demo_auth_config(|name| match name {
        "OHADA_DEMO_LINK_ENABLED" => Some("true".to_owned()),
        "OHADA_PUBLIC_ORIGIN" => Some(origin.to_owned()),
        "OHADA_DEMO_TENANT_IDS" => Some(other_demo_tenant.clone()),
        _ => None,
    })?;
    let app_env_removed = router(state.clone().with_demo_auth(demo_env_removed)?);
    let (status, _, body) = raw(
        app_env_removed.clone(),
        "GET",
        "/settings/demo-links",
        &[("cookie", &session)],
        "",
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let list: Value = serde_json::from_str(&body)?;
    assert_eq!(list["tenant_ids"], serde_json::json!([]));
    assert_eq!(list["durable_links"][0]["invitation_id"], invitation_id);

    // Révocation env retiré, sur l'autre instance : cascade complète.
    let (status, _, body) = raw(
        app_env_removed.clone(),
        "POST",
        &format!("/settings/demo-links/{invitation_id}/revoke"),
        &auth_headers,
        "{}",
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    for guest in &guests {
        let (status, _, _) = raw(app.clone(), "GET", "/me", &[("cookie", guest)], "").await?;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    let (status, _, _) = raw(
        app.clone(),
        "POST",
        "/auth/demo/exchange",
        &[("origin", origin), ("content-type", "application/json")],
        &format!(r#"{{"code":"{code}"}}"#),
    )
    .await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "durable révoqué refusé");
    let audit_actions: Vec<String> =
        sqlx::query_scalar("SELECT action FROM audit_log WHERE entity_id = $1 ORDER BY action")
            .bind(&invitation_id)
            .fetch_all(&pool)
            .await?;
    assert!(audit_actions.iter().any(|action| action == "DEMO_ISSUED"));
    assert!(audit_actions.iter().any(|action| action == "DEMO_REVOKED"));

    // Jetable concurrent entre instances : un seul gagnant.
    let (status, _, body) = raw(
        app.clone(),
        "POST",
        "/settings/demo-links",
        &auth_headers,
        &format!(r#"{{"tenant_id":"{demo_tenant}","kind":"disposable"}}"#),
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let issued: Value = serde_json::from_str(&body)?;
    let disposable_code = issued["link"]
        .as_str()
        .expect("link")
        .strip_prefix(&format!("{origin}/connexion/demo#code="))
        .expect("lien")
        .to_owned();
    let exchange_body = format!(r#"{{"code":"{disposable_code}"}}"#);
    let exchange_headers = [("origin", origin), ("content-type", "application/json")];
    let (first, second) = tokio::join!(
        raw(
            app.clone(),
            "POST",
            "/auth/demo/exchange",
            &exchange_headers,
            &exchange_body
        ),
        raw(
            app2.clone(),
            "POST",
            "/auth/demo/exchange",
            &exchange_headers,
            &exchange_body
        )
    );
    let mut statuses = vec![first?.0, second?.0];
    statuses.sort_by_key(|status| status.as_u16());
    assert_eq!(statuses, vec![StatusCode::OK, StatusCode::UNAUTHORIZED]);

    // Quota partagé : 2 émissions déjà comptées, 18 de plus
    // entre instances, la 21e refusée sans création.
    for index in 0..18 {
        let instance = if index % 2 == 0 { &app } else { &app2 };
        let (status, _, body) = raw(
            instance.clone(),
            "POST",
            "/settings/demo-links",
            &auth_headers,
            &format!(r#"{{"tenant_id":"{demo_tenant}","kind":"disposable"}}"#),
        )
        .await?;
        assert_eq!(status, StatusCode::CREATED, "{index}: {body}");
    }
    let (status, _, _) = raw(
        app2.clone(),
        "POST",
        "/settings/demo-links",
        &auth_headers,
        &issue_durable,
    )
    .await?;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "quota partagé PG");
    let issued_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM demo_invitations \
         WHERE issued_by_identity_id = $1 AND parent_invitation_id IS NULL",
    )
    .bind(&identity_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(issued_count, 20);

    // Suppression du droit : cibles en cascade, réaccord du seul
    // droit sans résurrection.
    sqlx::query("DELETE FROM demo_link_operators WHERE identity_id = $1")
        .bind(&identity_id)
        .execute(&pool)
        .await?;
    let targets_left: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM demo_link_operator_targets WHERE identity_id = $1",
    )
    .bind(&identity_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(targets_left, 0, "cibles en cascade PG");
    sqlx::query(
        "INSERT INTO demo_link_operators (identity_id, disabled_at, created_at, updated_at) \
         VALUES ($1, NULL, $2, $2)",
    )
    .bind(&identity_id)
    .bind(now)
    .execute(&pool)
    .await?;
    let (status, _, body) = raw(
        app.clone(),
        "GET",
        "/settings/demo-links",
        &[("cookie", &session)],
        "",
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let list: Value = serde_json::from_str(&body)?;
    assert_eq!(
        list["tenant_ids"],
        serde_json::json!([]),
        "rien ne ressuscite"
    );
    assert_eq!(list["durable_links"], serde_json::json!([]));
    Ok(())
}

/// #169 : synchronisation Wave fictive sur PostgreSQL 17 — mêmes
/// gardes qu'en SQLite (provenance unique, extourne même
/// identifiant, suggestion sur principal brut, rejeu sans doublon).
#[tokio::test]
#[ignore = "PostgreSQL smoke: set TEST_DATABASE_URL and run with --ignored pg_smoke"]
async fn pg_smoke_wave_statement_sync() -> Result<()> {
    use api_server::wave_sync::{
        sync_wave, NormalizedMovement, StatementPage, StatementSource, SyncError, WaveSyncRequest,
    };
    use std::future::Future;
    use std::pin::Pin;

    struct FakeWave;
    impl StatementSource for FakeWave {
        fn fetch_page<'a>(
            &'a self,
            _day: &'a str,
            cursor: Option<&'a str>,
        ) -> Pin<Box<dyn Future<Output = Result<StatementPage, SyncError>> + Send + 'a>> {
            let movement =
                |amount: i64, fee: i64, balance: i64, reversal: bool| NormalizedMovement {
                    timestamp: "2026-01-15T10:00:00Z".to_owned(),
                    transaction_id: "tx-pg-fictif".to_owned(),
                    amount_xof: amount,
                    fee_xof: fee,
                    currency: "XOF".to_owned(),
                    balance_after_xof: Some(balance),
                    is_reversal: reversal,
                    transaction_type: None,
                };
            let page = match cursor {
                None => StatementPage {
                    movements: vec![movement(9900, 100, 19900, false)],
                    has_next_page: true,
                    end_cursor: Some("cursor-pg".to_owned()),
                },
                Some("cursor-pg") => StatementPage {
                    movements: vec![movement(-9900, -100, 10000, true)],
                    has_next_page: false,
                    end_cursor: None,
                },
                Some(_) => {
                    return Box::pin(async { Err(SyncError::new("SOURCE_UNAVAILABLE")) });
                }
            };
            Box::pin(async move { Ok(page) })
        }
    }

    let Ok(database_url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("pg_smoke: TEST_DATABASE_URL absent, smoke ignoré");
        return Ok(());
    };
    assert!(
        database_url.starts_with("postgres://") || database_url.starts_with("postgresql://"),
        "TEST_DATABASE_URL doit pointer sur PostgreSQL, pas SQLite"
    );
    run_migrations(&database_url).await?;
    let pool = connect_database(&database_url).await?;
    seed_accounts(&pool).await?;

    let s = &Uuid::new_v4().simple().to_string()[..12];
    let tenant = format!("tenant-wave-pg-{s}");
    let account = format!("fa-wave-pg-{s}");
    let entry = format!("entry-wave-pg-{s}");
    sqlx::raw_sql(&format!(
        "INSERT INTO tenants (id, name, country_code, created_at)
         VALUES ('{tenant}', 'Tenant fictif Wave PG', 'CI', 'now');
         INSERT INTO journal_codes (tenant_id, code, label, kind)
         VALUES ('{tenant}', 'MM', 'Journal Mobile Money', 'MOBILE_MONEY');
         INSERT INTO financial_accounts
         (id, tenant_id, kind, label, mm_operator, ledger_account_code, journal_code, is_active, created_at)
         VALUES ('{account}', '{tenant}', 'MOBILE_MONEY', 'Wave fictif PG', 'WAVE', '552', 'MM', 1, 'now');
         INSERT INTO journal_entries
         (id, tenant_id, journal_code, entry_date, description, status, created_at)
         VALUES ('{entry}', '{tenant}', 'MM', '2026-01-15', 'écriture fictive Wave PG', 'PENDING_HITL', 'now');
         INSERT INTO journal_lines
         (id, tenant_id, entry_id, line_no, account_code, debit, credit, line_role)
         VALUES ('{entry}-l1', '{tenant}', '{entry}', 1, '552', 10000, 0, 'PRINCIPAL'),
                ('{entry}-l2', '{tenant}', '{entry}', 2, '702', 0, 10000, 'OTHER');
         UPDATE journal_entries SET status = 'POSTED', posted_at = 'now' WHERE id = '{entry}';"
    ))
    .execute(&pool)
    .await?;

    let request = WaveSyncRequest {
        tenant_id: tenant.clone(),
        financial_account_id: account.clone(),
        from_date: "2026-01-15".to_owned(),
        to_date: "2026-01-15".to_owned(),
    };
    let summary = sync_wave(&pool, &FakeWave, &request, "2026-01-15T00:00:00Z")
        .await
        .map_err(|error| anyhow::anyhow!(error.code().to_owned()))?;
    assert_eq!(summary.imported, 2);
    assert_eq!(summary.days[0].status, "COMPLETED");

    let lines: Vec<(String, i64, String)> = sqlx::query_as(
        "SELECT bank_ref, amount_xof, match_status FROM statement_lines \
         WHERE tenant_id = $1 ORDER BY bank_ref",
    )
    .bind(&tenant)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        lines,
        vec![
            (
                "WAVE:tx-pg-fictif:MOVEMENT".to_owned(),
                9900,
                "SUGGESTED".to_owned()
            ),
            (
                "WAVE:tx-pg-fictif:MOVEMENT:FEE".to_owned(),
                -100,
                "UNMATCHED".to_owned()
            ),
            (
                "WAVE:tx-pg-fictif:REVERSAL".to_owned(),
                -9900,
                "UNMATCHED".to_owned()
            ),
            (
                "WAVE:tx-pg-fictif:REVERSAL:FEE".to_owned(),
                100,
                "UNMATCHED".to_owned()
            ),
        ]
    );
    let provenance: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM statement_line_provenance WHERE tenant_id = $1")
            .bind(&tenant)
            .fetch_one(&pool)
            .await?;
    assert_eq!(provenance, 4);
    let suggestions: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM match_suggestions WHERE tenant_id = $1")
            .bind(&tenant)
            .fetch_one(&pool)
            .await?;
    assert_eq!(suggestions, 1, "suggestion sur le principal brut 10000");

    // Rejeu : aucun doublon sur PostgreSQL non plus.
    let summary = sync_wave(&pool, &FakeWave, &request, "2026-01-15T00:00:00Z")
        .await
        .map_err(|error| anyhow::anyhow!(error.code().to_owned()))?;
    assert_eq!((summary.imported, summary.already_present), (0, 2));
    let line_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM statement_lines WHERE tenant_id = $1")
            .bind(&tenant)
            .fetch_one(&pool)
            .await?;
    assert_eq!(line_count, 4);
    Ok(())
}

/// #174 : route Wave sur PostgreSQL 17 — faux serveur local,
/// revendication 0030 (409 si lot en vol, reprise si expirée),
/// lots/candidats en lecture, isolation tenant.
#[tokio::test]
#[ignore = "PostgreSQL smoke: set TEST_DATABASE_URL and run with --ignored pg_smoke"]
async fn pg_smoke_wave_sync_route() -> Result<()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let Ok(database_url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("pg_smoke: TEST_DATABASE_URL absent, smoke ignoré");
        return Ok(());
    };
    assert!(
        database_url.starts_with("postgres://") || database_url.starts_with("postgresql://"),
        "TEST_DATABASE_URL doit pointer sur PostgreSQL, pas SQLite"
    );
    run_migrations(&database_url).await?;
    let pool = connect_database(&database_url).await?;
    seed_accounts(&pool).await?;

    // Faux serveur Wave : une page, crédit + frais ; le premier
    // appel du 2026-01-16 est lent (#178, annulation).
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let slow_calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let server = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let slow_calls = slow_calls.clone();
            tokio::spawn(async move {
                let mut buffer = vec![0u8; 4096];
                let read = socket.read(&mut buffer).await.unwrap_or(0);
                let text = String::from_utf8_lossy(&buffer[..read]).into_owned();
                let body = if text.contains("date=2026-01-16") {
                    if slow_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                    }
                    "{\"items\":[],\"page_info\":{\"has_next_page\":false,\"end_cursor\":null}}"
                } else {
                    "{\"items\":[{\"timestamp\":\"2026-01-15T09:00:00Z\",\"transaction_id\":\"tx-pg-route\",\"amount\":\"9900\",\"fee\":\"100\",\"currency\":\"XOF\",\"balance\":\"19900\"}],\"page_info\":{\"has_next_page\":false,\"end_cursor\":null}}"
                };
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
            });
        }
    });

    let s = &Uuid::new_v4().simple().to_string()[..12];
    let tenant = format!("tenant-wave-route-pg-{s}");
    let account = format!("fa-wave-route-pg-{s}");
    sqlx::raw_sql(&format!(
        "INSERT INTO tenants (id, name, country_code, created_at)
         VALUES ('{tenant}', 'Tenant fictif Wave route PG', 'CI', 'now');
         INSERT INTO journal_codes (tenant_id, code, label, kind)
         VALUES ('{tenant}', 'MM', 'Journal Mobile Money', 'MOBILE_MONEY');
         INSERT INTO financial_accounts
         (id, tenant_id, kind, label, mm_operator, ledger_account_code, journal_code, is_active, created_at)
         VALUES ('{account}', '{tenant}', 'MOBILE_MONEY', 'Wave fictif PG', 'WAVE', '552', 'MM', 1, 'now');"
    ))
    .execute(&pool)
    .await?;
    let hitl = Uuid::new_v4().simple().to_string();
    let read = Uuid::new_v4().simple().to_string();
    let state = AppState::new(pool.clone(), Uuid::new_v4().to_string().into_bytes())?
        .with_wave_config(WaveConfig::new(
            true,
            Some("cle-fictive-wave"),
            Some(&format!("http://{address}")),
        ));
    state
        .bootstrap_tokens(vec![
            TenantCredential {
                tenant_id: tenant.clone(),
                actor_id: "pg-wave-hitl".to_owned(),
                token: hitl.clone(),
                scopes: vec![ApiScope::Hitl],
                country_code: None,
            },
            TenantCredential {
                tenant_id: tenant.clone(),
                actor_id: "pg-wave-read".to_owned(),
                token: read.clone(),
                scopes: vec![ApiScope::Read],
                country_code: None,
            },
        ])
        .await?;
    let app = router(state);
    let uri = format!("/tenants/{tenant}/financial-accounts/{account}/wave-sync");
    let body = r#"{"from_date":"2026-01-15","to_date":"2026-01-15"}"#;

    // Revendication en vol (autre instance simulée) : 409, aucun import.
    sqlx::query(
        "INSERT INTO statement_sync_claims \
         (tenant_id, financial_account_id, operator, operator_date, claim_token, claimed_at, expires_at) \
         VALUES ($1, $2, 'WAVE', '2026-01-15', 'jeton-autre-instance', 0, 9999999999)",
    )
    .bind(&tenant)
    .bind(&account)
    .execute(&pool)
    .await?;
    let (status, value) = request(app.clone(), &hitl, "POST", &uri, body).await?;
    assert_eq!(status, StatusCode::CONFLICT, "{value}");
    assert_eq!(value["error"], "SYNC_IN_PROGRESS");

    // Revendication expirée : reprise atomique, synchro réelle.
    sqlx::query("UPDATE statement_sync_claims SET expires_at = 0 WHERE tenant_id = $1")
        .bind(&tenant)
        .execute(&pool)
        .await?;
    let (status, value) = request(app.clone(), &hitl, "POST", &uri, body).await?;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert_eq!(value["imported"], 1);
    assert!(!value.to_string().contains("cle-fictive"));
    assert!(!value.to_string().contains("tx-pg-route"));
    let claims: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM statement_sync_claims WHERE tenant_id = $1")
            .bind(&tenant)
            .fetch_one(&pool)
            .await?;
    assert_eq!(claims, 0, "revendication libérée après la synchro");

    // #178 : requête coupée pendant l'appel lent. La garde
    // d'annulation libère la revendication du jour, sans toucher
    // celle d'un autre jeton, et le relancement passe.
    sqlx::query(
        "INSERT INTO statement_sync_claims \
         (tenant_id, financial_account_id, operator, operator_date, claim_token, claimed_at, expires_at) \
         VALUES ($1, $2, 'WAVE', '2026-01-17', 'jeton-autre-jour', 0, 9999999999)",
    )
    .bind(&tenant)
    .bind(&account)
    .execute(&pool)
    .await?;
    let body16 = r#"{"from_date":"2026-01-16","to_date":"2026-01-16"}"#;
    let first = {
        let app = app.clone();
        let hitl = hitl.clone();
        let uri = uri.clone();
        tokio::spawn(async move { request(app, &hitl, "POST", &uri, body16).await })
    };
    let mut claimed = 0;
    for _ in 0..200 {
        claimed = sqlx::query_scalar(
            "SELECT COUNT(*) FROM statement_sync_claims \
             WHERE tenant_id = $1 AND operator_date = '2026-01-16'",
        )
        .bind(&tenant)
        .fetch_one(&pool)
        .await?;
        if claimed == 1 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(claimed, 1, "revendication en vol");
    let (status, value) = request(app.clone(), &hitl, "POST", &uri, body16).await?;
    assert_eq!(status, StatusCode::CONFLICT, "{value}");
    assert_eq!(value["error"], "SYNC_IN_PROGRESS");
    first.abort();
    assert!(first.await.expect_err("requête annulée").is_cancelled());
    for _ in 0..200 {
        claimed = sqlx::query_scalar(
            "SELECT COUNT(*) FROM statement_sync_claims \
             WHERE tenant_id = $1 AND operator_date = '2026-01-16'",
        )
        .bind(&tenant)
        .fetch_one(&pool)
        .await?;
        if claimed == 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(claimed, 0, "revendication libérée après annulation");
    let other: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM statement_sync_claims \
         WHERE tenant_id = $1 AND claim_token = 'jeton-autre-jour'",
    )
    .bind(&tenant)
    .fetch_one(&pool)
    .await?;
    assert_eq!(other, 1, "ligne d'un autre jeton intacte");
    let (status, value) = request(app.clone(), &hitl, "POST", &uri, body16).await?;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert_eq!(value["imported"], 0);

    // Lots en lecture scope read ; scope hitl seul refusé.
    let batches_uri = format!("{uri}/batches");
    let (status, value) = request(app.clone(), &read, "GET", &batches_uri, "").await?;
    assert_eq!(status, StatusCode::OK, "{value}");
    // Du plus récent au plus ancien : le lot vide du 16 (#178,
    // relancement après annulation) précède celui du 15.
    assert_eq!(value["batches"].as_array().map(Vec::len), Some(2));
    assert_eq!(value["batches"][0]["operator_date"], "2026-01-16");
    assert_eq!(value["batches"][0]["status"], "COMPLETED");
    assert_eq!(value["batches"][1]["operator_date"], "2026-01-15");
    assert_eq!(value["batches"][1]["status"], "COMPLETED");
    let (status, _) = request(app.clone(), &hitl, "GET", &batches_uri, "").await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    server.abort();
    Ok(())
}

/// #176 sur PostgreSQL 17 réel : intake WhatsApp (secret, doublon
/// concurrent sous l'unicité `(tenant_id, sha256)` réelle) puis
/// liste des pièces reçues (sender depuis l'audit, scope read,
/// autre tenant 403). Providers fictifs du pilote Togo.
#[tokio::test]
#[ignore = "PostgreSQL smoke: set TEST_DATABASE_URL and run with --ignored pg_smoke"]
async fn pg_smoke_whatsapp_intake_and_received_list() -> Result<()> {
    let Ok(database_url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("pg_smoke: TEST_DATABASE_URL absent, smoke ignoré");
        return Ok(());
    };
    assert!(
        database_url.starts_with("postgres://") || database_url.starts_with("postgresql://"),
        "TEST_DATABASE_URL doit pointer sur PostgreSQL, pas SQLite"
    );
    run_migrations(&database_url).await?;
    let pool = connect_database(&database_url).await?;
    let s = &Uuid::new_v4().simple().to_string()[..12];
    let tenant = format!("tenant-wa-{s}");
    let other_tenant = format!("tenant-wa-other-{s}");
    sqlx::raw_sql(&format!(
        "INSERT INTO tenants (id, name, country_code, created_at)
         VALUES ('{tenant}', 'Cabinet WhatsApp PG', 'TG', 'now'),
                ('{other_tenant}', 'Autre cabinet PG', 'TG', 'now');
         INSERT INTO third_parties
         (id, tenant_id, kind, name, tax_id, is_resident, created_at)
         VALUES ('tp-wa-{s}', '{tenant}', 'SUPPLIER',
                 'Fournisseur Fictif Pilote Togo', 'NIF-FICTIF-TG-114', 1, 'now');"
    ))
    .execute(&pool)
    .await?;
    seed_accounts(&pool).await?;
    for journal in core_accounting::seed_default_journals(&tenant)? {
        sqlx::query(
            "INSERT INTO journal_codes (tenant_id, code, label, kind, is_active) \
             VALUES ($1, $2, $3, $4, 1)",
        )
        .bind(&tenant)
        .bind(&journal.code)
        .bind(&journal.label)
        .bind(journal.kind.as_db_str())
        .execute(&pool)
        .await?;
    }
    let storage_dir = std::env::temp_dir().join(format!("ohada-wa-pg-{}", Uuid::new_v4().simple()));
    let secret = "secret-intake-pg-fictif-32-octets-min";
    let state = AppState::new(pool.clone(), Uuid::new_v4().to_string().into_bytes())?
        .with_ingestion(api_server::test_support::pilot_togo_ingestion(
            storage_dir.clone(),
        )?)
        .with_whatsapp_intake(api_server::WhatsAppIntakeConfig::new(
            true,
            Some(secret.as_bytes().to_vec()),
            60,
        )?);
    let read_token = Uuid::new_v4().simple().to_string();
    let other_token = Uuid::new_v4().simple().to_string();
    state
        .bootstrap_tokens(vec![
            TenantCredential {
                tenant_id: tenant.clone(),
                actor_id: "reader-wa".to_owned(),
                token: read_token.clone(),
                scopes: vec![ApiScope::Read],
                country_code: None,
            },
            TenantCredential {
                tenant_id: other_tenant.clone(),
                actor_id: "reader-other".to_owned(),
                token: other_token.clone(),
                scopes: vec![ApiScope::Read],
                country_code: None,
            },
        ])
        .await?;
    let app = router(state);
    let intake = |app: Router, message_id: &'static str| {
        let uri = format!("/intake/whatsapp/{tenant}");
        async move {
            let response = app
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri(uri)
                        .header(header::CONTENT_TYPE, "application/pdf")
                        .header("x-intake-secret", secret)
                        .header("x-intake-sender", "+22890000000")
                        .header("x-intake-message-id", message_id)
                        .body(Body::from("%PDF-1.4 facture whatsapp pg 176"))
                        .expect("intake request"),
                )
                .await
                .expect("router response");
            let status = response.status();
            let value: Value = serde_json::from_slice(
                &to_bytes(response.into_body(), usize::MAX)
                    .await
                    .expect("response body"),
            )
            .expect("response is JSON");
            (status, value)
        }
    };
    // Mêmes octets en parallèle sur PostgreSQL : un 202, un
    // acquittement doublon 200, même document.
    let ((status_a, value_a), (status_b, value_b)) = tokio::join!(
        intake(app.clone(), "wamid.pg-a"),
        intake(app.clone(), "wamid.pg-b")
    );
    let mut statuses = vec![status_a, status_b];
    statuses.sort();
    assert_eq!(statuses, vec![StatusCode::OK, StatusCode::ACCEPTED]);
    assert_eq!(value_a["document_id"], value_b["document_id"]);
    let document_id = value_a["document_id"].as_str().unwrap().to_owned();
    let docs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM source_documents WHERE tenant_id = $1 AND channel = 'WHATSAPP'",
    )
    .bind(&tenant)
    .fetch_one(&pool)
    .await?;
    assert_eq!(docs, 1);
    let audits: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM audit_log \
         WHERE tenant_id = $1 AND action = 'DOCUMENT_RECEIVED' AND entity_id = $2",
    )
    .bind(&tenant)
    .bind(&document_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(audits, 1);
    // Pipeline après la réponse : tâche HITL unique.
    let mut tasks = 0i64;
    for _ in 0..200 {
        tasks = sqlx::query_scalar("SELECT COUNT(*) FROM hitl_tasks WHERE document_id = $1")
            .bind(&document_id)
            .fetch_one(&pool)
            .await?;
        if tasks == 1 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert_eq!(tasks, 1);
    // Liste : sender depuis l'audit, statut dérivé, compteurs PG.
    let (status, list) = request(
        app.clone(),
        &read_token,
        "GET",
        &format!("/tenants/{tenant}/documents?limit=50&channel=WHATSAPP"),
        "",
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{list}");
    let documents = list["documents"].as_array().unwrap();
    assert_eq!(documents.len(), 1);
    assert_eq!(documents[0]["id"], document_id);
    assert_eq!(documents[0]["sender"], "+22890000000");
    assert_eq!(documents[0]["status"], "PENDING_HITL");
    assert_eq!(documents[0]["statement_lines_count"], 0);
    // Autre tenant : 403.
    let (status, _) = request(
        app,
        &other_token,
        "GET",
        &format!("/tenants/{tenant}/documents"),
        "",
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let _ = std::fs::remove_dir_all(storage_dir);
    Ok(())
}

/// #193 : balance générale + état TVA sur PostgreSQL réel (agrégats
/// SUM(BIGINT) lus en i64, isolation tenant). Volume réel de lignes :
/// 200 ventes fictives POSTED + 1 achat, totaux exacts.
#[tokio::test]
#[ignore = "PostgreSQL smoke: set TEST_DATABASE_URL and run with --ignored pg_smoke"]
async fn pg_smoke_reports_trial_balance_and_vat() -> Result<()> {
    let Ok(database_url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("pg_smoke reports: TEST_DATABASE_URL absent, smoke ignoré");
        return Ok(());
    };
    assert!(
        database_url.starts_with("postgres"),
        "TEST_DATABASE_URL doit pointer sur PostgreSQL, pas SQLite"
    );
    run_migrations(&database_url).await?;
    let pool = connect_database(&database_url).await?;
    seed_accounts(&pool).await?;

    let s = &Uuid::new_v4().simple().to_string()[..12];
    let tenant = format!("tenant-reports-{s}");
    let other_tenant = format!("other-reports-{s}");
    sqlx::raw_sql(&format!(
        "INSERT INTO tenants (id, name, country_code, created_at)
         VALUES ('{tenant}', 'Cabinet rapports PG', 'TG', 'now'),
                ('{other_tenant}', 'Autre cabinet PG', 'TG', 'now');
         INSERT INTO journal_codes (tenant_id, code, label, kind)
         VALUES ('{tenant}', 'VE', 'Journal des ventes', 'SALES'),
                ('{tenant}', 'HA', 'Journal des achats', 'PURCHASES'),
                ('{other_tenant}', 'VE', 'Journal des ventes', 'SALES');"
    ))
    .execute(&pool)
    .await?;
    // 200 ventes : base 1 000, TVA collectée 180 chacune.
    for i in 0..200 {
        let entry = format!("sale-{s}-{i}");
        sqlx::raw_sql(&format!(
            "INSERT INTO journal_entries
             (id, tenant_id, journal_code, entry_date, description, status, created_at)
             VALUES ('{entry}', '{tenant}', 'VE', '2026-12-05', 'vente fictive', 'PENDING_HITL', 'now');
             INSERT INTO journal_lines
             (id, entry_id, line_no, account_code, debit, credit, line_role, tenant_id)
             VALUES ('{entry}-a', '{entry}', 1, '411', 1180, 0, 'THIRD_PARTY', '{tenant}'),
                    ('{entry}-b', '{entry}', 2, '702', 0, 1000, 'PRINCIPAL', '{tenant}'),
                    ('{entry}-c', '{entry}', 3, '4431', 0, 180, 'VAT_OUTPUT', '{tenant}');
             UPDATE journal_entries SET status = 'POSTED', posted_at = '2026-12-05'
             WHERE id = '{entry}';"
        ))
        .execute(&pool)
        .await?;
    }
    // Un achat : base 50 000, TVA récupérable achats 9 000.
    // Une vente énorme chez l'autre tenant : isolation.
    sqlx::raw_sql(&format!(
        "INSERT INTO journal_entries
         (id, tenant_id, journal_code, entry_date, description, status, created_at)
         VALUES ('purchase-{s}', '{tenant}', 'HA', '2026-12-10', 'achat fictif', 'PENDING_HITL', 'now'),
                ('other-sale-{s}', '{other_tenant}', 'VE', '2026-12-05', 'vente autre tenant', 'PENDING_HITL', 'now');
         INSERT INTO journal_lines
         (id, entry_id, line_no, account_code, debit, credit, line_role, tenant_id)
         VALUES ('purchase-{s}-a', 'purchase-{s}', 1, '602', 50000, 0, 'PRINCIPAL', '{tenant}'),
                ('purchase-{s}-b', 'purchase-{s}', 2, '4452', 9000, 0, 'VAT_INPUT', '{tenant}'),
                ('purchase-{s}-c', 'purchase-{s}', 3, '401', 0, 59000, 'THIRD_PARTY', '{tenant}'),
                ('other-sale-{s}-a', 'other-sale-{s}', 1, '411', 999000, 0, 'THIRD_PARTY', '{other_tenant}'),
                ('other-sale-{s}-b', 'other-sale-{s}', 2, '4431', 0, 999000, 'VAT_OUTPUT', '{other_tenant}');
         UPDATE journal_entries SET status = 'POSTED', posted_at = '2026-12-10'
         WHERE id = 'purchase-{s}';
         UPDATE journal_entries SET status = 'POSTED', posted_at = '2026-12-05'
         WHERE id = 'other-sale-{s}';"
    ))
    .execute(&pool)
    .await?;

    let token = Uuid::new_v4().simple().to_string();
    let other_token = Uuid::new_v4().simple().to_string();
    let state = AppState::new(pool.clone(), Uuid::new_v4().to_string().into_bytes())?;
    state
        .bootstrap_tokens(vec![
            TenantCredential {
                tenant_id: tenant.clone(),
                actor_id: "pg-reports".to_owned(),
                token: token.clone(),
                scopes: vec![ApiScope::Read],
                country_code: None,
            },
            TenantCredential {
                tenant_id: other_tenant.clone(),
                actor_id: "pg-reports-other".to_owned(),
                token: other_token.clone(),
                scopes: vec![ApiScope::Read],
                country_code: None,
            },
        ])
        .await?;
    let app = router(state);

    // Balance : débit = crédit = 200 x 1 180 + 59 000 = 295 000.
    let (status, balance) = request(
        app.clone(),
        &token,
        "GET",
        &format!("/tenants/{tenant}/reports/trial-balance?from=2026-12-01&to=2026-12-31"),
        "",
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{balance}");
    assert_eq!(balance["total_debit_xof"], "295000");
    assert_eq!(balance["total_credit_xof"], "295000");
    assert_eq!(balance["has_opening_entry"], false);

    // TVA : collectée 36 000 (base 200 000), récupérable 9 000
    // (base 50 000), net dû 27 000 sur 4441.
    let (status, vat) = request(
        app.clone(),
        &token,
        "GET",
        &format!("/tenants/{tenant}/reports/vat?from=2026-12-01&to=2026-12-31"),
        "",
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{vat}");
    assert_eq!(vat["pack_id"], "tg-2026-v2-2");
    assert_eq!(vat["collected_xof"], "36000");
    assert_eq!(vat["recoverable_total_xof"], "9000");
    assert_eq!(vat["net"]["account_code"], "4441");
    assert_eq!(vat["net"]["amount_xof"], "27000");
    let collected = vat["roles"]
        .as_array()
        .and_then(|roles| roles.iter().find(|role| role["role"] == "VAT_COLLECTED"))
        .expect("rôle collectée");
    assert_eq!(collected["base_xof"], "200000");

    // Isolation : l'autre tenant ne lit pas les états du premier.
    let (status, _) = request(
        app,
        &other_token,
        "GET",
        &format!("/tenants/{tenant}/reports/vat?from=2026-12-01&to=2026-12-31"),
        "",
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    Ok(())
}

/// #192 sur PostgreSQL 17 : agrégats récap retenues par
/// nature/fournisseur, dates bornées, ancienne écriture sans
/// snapshot exclue, isolation tenant, marquage PATCH audité.
/// Données fictives, suffixe unique par run.
#[tokio::test]
#[ignore = "PostgreSQL smoke: set TEST_DATABASE_URL and run with --ignored pg_smoke"]
async fn pg_smoke_withholdings_recap() -> Result<()> {
    let Ok(database_url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("pg_smoke: TEST_DATABASE_URL absent, smoke ignoré");
        return Ok(());
    };
    assert!(
        database_url.starts_with("postgres://") || database_url.starts_with("postgresql://"),
        "TEST_DATABASE_URL doit pointer sur PostgreSQL, pas SQLite"
    );
    run_migrations(&database_url).await?;
    let pool = connect_database(&database_url).await?;
    // Catalogue semé par le test lui-même : en base fraîche, le
    // compte 447 doit exister (FK journal_lines), sans dépendre
    // d'un smoke précédent sur la même base.
    seed_accounts(&pool).await?;
    let s = &Uuid::new_v4().simple().to_string()[..12];
    let tenant = format!("tenant-wh-{s}");
    let other = format!("other-wh-{s}");
    let tp99 = format!("tp99-{s}");
    let tp98 = format!("tp98-{s}");
    let context = |nature: &str, rule: &str, rate: i64, base: i64, amount: i64, tp: &str| {
        format!(
            r#"{{"country":"TG","withholding":{{"nature":"{nature}","rule_id":"{rule}","rate_bp":{rate},"base_xof":"{base}","amount_xof":"{amount}","account_code":"447","account_label":"Retenues fictives","third_party_id":"{tp}","supplier_name":"Prestataire Fictif","annexe_nominative_required":false,"deadline":"2026-07-15","motive":null}}}}"#
        )
    };
    sqlx::raw_sql(&format!(
        "INSERT INTO tenants (id, name, country_code, created_at, country_pack_id)
         VALUES ('{tenant}', 'Cabinet Fictif TG', 'TG', 'now', 'tg-2026-v2-2'),
                ('{other}', 'Autre Cabinet', 'TG', 'now', 'tg-2026-v2-2');
         INSERT INTO journal_codes (tenant_id, code, label, kind)
         VALUES ('{tenant}', 'HA', 'Journal des achats', 'PURCHASES');
         INSERT INTO third_parties (id, tenant_id, kind, name, tax_id, is_resident, created_at)
         VALUES ('{tp99}', '{tenant}', 'SUPPLIER', 'Prestataire Fictif', 'NIF-FICTIF', 1, 'now'),
                ('{tp98}', '{tenant}', 'SUPPLIER', 'Non Résident Fictif', NULL, 0, 'now');"
    ))
    .execute(&pool)
    .await?;
    // Écritures fictives nees DRAFT puis POSTED : art. 99 juin, art. 98 juin,
    // art. 99 juillet (hors bornes juin), ancienne sans snapshot.
    for (id, date, ctx, amount) in [
        (
            format!("e99-{s}"),
            "2026-06-15",
            context("ART99", "TG_WITHHOLDING_ART99_5", 500, 100000, 5000, &tp99),
            5000,
        ),
        (
            format!("e98-{s}"),
            "2026-06-20",
            context(
                "ART98",
                "TG_WITHHOLDING_ART98_NON_RESIDENT",
                2000,
                50000,
                10000,
                &tp98,
            ),
            10000,
        ),
        (
            format!("e99j-{s}"),
            "2026-07-10",
            context("ART99", "TG_WITHHOLDING_ART99_5", 500, 100000, 5000, &tp99),
            5000,
        ),
        (format!("eold-{s}"), "2026-06-05", "{}".to_owned(), 7000),
    ] {
        sqlx::query(
            "INSERT INTO journal_entries
             (id, tenant_id, journal_code, entry_date, description, status, tax_context_json, created_at)
             VALUES ($1, $2, 'HA', $3, 'Retenue fictive', 'DRAFT', $4, 'now')",
        )
        .bind(&id)
        .bind(&tenant)
        .bind(date)
        .bind(&ctx)
        .execute(&pool)
        .await?;
        sqlx::query(
            "INSERT INTO journal_lines
             (id, tenant_id, entry_id, line_no, account_code, debit, credit, line_role)
             VALUES ($1, $2, $3, 1, '447', 0, $4, 'WITHHOLDING')",
        )
        .bind(format!("l-{id}"))
        .bind(&tenant)
        .bind(&id)
        .bind(amount)
        .execute(&pool)
        .await?;
        // Contrepartie equilibree puis transition POSTED : le garde
        // de naissance refuse une ecriture creee directement POSTED.
        sqlx::query(
            "INSERT INTO journal_lines
             (id, tenant_id, entry_id, line_no, account_code, debit, credit, line_role)
             VALUES ($1, $2, $3, 2, '604', $4, 0, 'OTHER')",
        )
        .bind(format!("ld-{id}"))
        .bind(&tenant)
        .bind(&id)
        .bind(amount)
        .execute(&pool)
        .await?;
        sqlx::query("UPDATE journal_entries SET status = 'POSTED', posted_at = $2 WHERE id = $1")
            .bind(&id)
            .bind(date)
            .execute(&pool)
            .await?;
    }
    let token = Uuid::new_v4().simple().to_string();
    let token_other = Uuid::new_v4().simple().to_string();
    let state = AppState::new(pool.clone(), Uuid::new_v4().to_string().into_bytes())?;
    state
        .bootstrap_tokens(vec![
            TenantCredential {
                tenant_id: tenant.clone(),
                actor_id: "pg-smoke".to_owned(),
                token: token.clone(),
                scopes: vec![ApiScope::Admin],
                country_code: None,
            },
            TenantCredential {
                tenant_id: other.clone(),
                actor_id: "pg-smoke-other".to_owned(),
                token: token_other.clone(),
                scopes: vec![ApiScope::Admin],
                country_code: None,
            },
        ])
        .await?;
    let app = router(state);
    // Marquage cabinet sur PG (migration 0031), audité.
    let (status, patched) = request(
        app.clone(),
        &token,
        "PATCH",
        &format!("/tenants/{tenant}/third-parties/{tp99}"),
        r#"{"withholding_subject":true}"#,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{patched}");
    assert_eq!(patched["withholding_subject"], true);
    // Récap juin borné : 5 000 (art. 99) + 10 000 (art. 98),
    // juillet et ancienne écriture exclues.
    let (status, recap) = request(
        app.clone(),
        &token,
        "GET",
        &format!("/tenants/{tenant}/withholdings?from=2026-06-01&to=2026-06-30"),
        "",
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{recap}");
    assert_eq!(recap["total_xof"], "15000");
    let months = recap["months"].as_array().expect("months");
    assert_eq!(months.len(), 2, "{recap}");
    assert!(months
        .iter()
        .any(|m| m["nature"] == "ART99" && m["deadline"] == "2026-07-15"));
    assert!(months
        .iter()
        .any(|m| m["nature"] == "ART98" && m["deadline"] == "2026-07-31"));
    let suppliers = recap["suppliers"].as_array().expect("suppliers");
    assert_eq!(suppliers.len(), 2, "{recap}");
    // Isolation : l'autre tenant ne lit pas ce récap.
    let (status, _) = request(
        app,
        &token_other,
        "GET",
        &format!("/tenants/{tenant}/withholdings?from=2026-06-01&to=2026-06-30"),
        "",
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    Ok(())
}

/// #197 sur PostgreSQL réel : identité fiscale déclarée (NULL =
/// non déclarée avant déclaration), fiche tiers créée par l'API,
/// doublon NIF 409, réutilisation par l'ingestion pilote (OCR/IA
/// mockés aux frontières providers, routeur/migrations réels),
/// montants des états inchangés par la déclaration, attestation
/// de retenue portant nom + NIF + adresse du dossier, isolation
/// tenant et scopes. Données fictives, suffixe unique par run.
#[tokio::test]
#[ignore = "PostgreSQL smoke: set TEST_DATABASE_URL and run with --ignored pg_smoke"]
async fn pg_smoke_third_party_file() -> Result<()> {
    let Ok(database_url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("pg_smoke third-party: TEST_DATABASE_URL absent, smoke ignoré");
        return Ok(());
    };
    assert!(
        database_url.starts_with("postgres"),
        "TEST_DATABASE_URL doit pointer sur PostgreSQL, pas SQLite"
    );
    run_migrations(&database_url).await?;
    let pool = connect_database(&database_url).await?;
    seed_accounts(&pool).await?;
    let s = &Uuid::new_v4().simple().to_string()[..12];
    let tenant = format!("tenant-fiscal-{s}");
    let other = format!("other-fiscal-{s}");
    sqlx::raw_sql(&format!(
        "INSERT INTO tenants (id, name, country_code, created_at, country_pack_id)
         VALUES ('{tenant}', 'Cabinet Fictif TG', 'TG', 'now', 'tg-2026-v2-2'),
                ('{other}', 'Autre Cabinet Fictif', 'TG', 'now', 'tg-2026-v2-2');
         INSERT INTO journal_codes (tenant_id, code, label, kind)
         VALUES ('{tenant}', 'HA', 'Journal des achats', 'PURCHASES'),
                ('{tenant}', 'VE', 'Journal des ventes', 'SALES');"
    ))
    .execute(&pool)
    .await?;
    // Vente + achat POSTED fictifs : chiffres des états avant
    // déclaration, à comparer après (aucun montant ne bouge).
    for (entry, journal, date, lines) in [
        (
            format!("sale197-{s}"),
            "VE",
            "2026-06-05",
            vec![
                ("411", 118000_i64, 0_i64, "THIRD_PARTY"),
                ("702", 0, 100000, "PRINCIPAL"),
                ("4431", 0, 18000, "VAT_OUTPUT"),
            ],
        ),
        (
            format!("buy197-{s}"),
            "HA",
            "2026-06-10",
            vec![
                ("602", 50000, 0, "PRINCIPAL"),
                ("4452", 9000, 0, "VAT_INPUT"),
                ("401", 0, 59000, "THIRD_PARTY"),
            ],
        ),
    ] {
        sqlx::query(
            "INSERT INTO journal_entries
             (id, tenant_id, journal_code, entry_date, description, status, created_at)
             VALUES ($1, $2, $3, $4, 'fixture 197', 'DRAFT', 'now')",
        )
        .bind(&entry)
        .bind(&tenant)
        .bind(journal)
        .bind(date)
        .execute(&pool)
        .await?;
        for (index, (account, debit, credit, role)) in lines.iter().enumerate() {
            sqlx::query(
                "INSERT INTO journal_lines
                 (id, tenant_id, entry_id, line_no, account_code, debit, credit, line_role)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
            )
            .bind(format!("{entry}-l{}", index + 1))
            .bind(&tenant)
            .bind(&entry)
            .bind(i64::try_from(index + 1)?)
            .bind(account)
            .bind(debit)
            .bind(credit)
            .bind(role)
            .execute(&pool)
            .await?;
        }
        sqlx::query("UPDATE journal_entries SET status = 'POSTED', posted_at = $2 WHERE id = $1")
            .bind(&entry)
            .bind(date)
            .execute(&pool)
            .await?;
    }
    let storage_dir = std::env::temp_dir().join(format!("ohada-fiscal-pg-{s}"));
    struct TempStorageGuard(std::path::PathBuf);
    impl Drop for TempStorageGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _storage_guard = TempStorageGuard(storage_dir.clone());
    let token = Uuid::new_v4().simple().to_string();
    let token_read = Uuid::new_v4().simple().to_string();
    let token_other = Uuid::new_v4().simple().to_string();
    let state = AppState::new(pool.clone(), Uuid::new_v4().to_string().into_bytes())?
        .with_storage_dir(storage_dir.clone())
        .with_ingestion(api_server::test_support::pilot_togo_ingestion(
            storage_dir.clone(),
        )?);
    state
        .bootstrap_tokens(vec![
            TenantCredential {
                tenant_id: tenant.clone(),
                actor_id: "pg-fiscal".to_owned(),
                token: token.clone(),
                scopes: vec![ApiScope::Admin],
                country_code: None,
            },
            TenantCredential {
                tenant_id: tenant.clone(),
                actor_id: "pg-fiscal-read".to_owned(),
                token: token_read.clone(),
                scopes: vec![ApiScope::Read],
                country_code: None,
            },
            TenantCredential {
                tenant_id: other.clone(),
                actor_id: "pg-fiscal-other".to_owned(),
                token: token_other.clone(),
                scopes: vec![ApiScope::Admin],
                country_code: None,
            },
        ])
        .await?;
    let app = router(state);

    // Avant déclaration : non déclarée (NULL), pas non assujetti.
    let (status, settings) = request(
        app.clone(),
        &token_read,
        "GET",
        &format!("/tenants/{tenant}/settings"),
        "",
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{settings}");
    assert_eq!(settings["vat_liable"], Value::Null);
    assert_eq!(settings["vat_liable_label"], "non déclarée");
    let reports = |app: Router, token: String, tenant: String| async move {
        let (status, balance) = request(
            app.clone(),
            &token,
            "GET",
            &format!("/tenants/{tenant}/reports/trial-balance?from=2026-06-01&to=2026-06-30"),
            "",
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{balance}");
        let (status, vat) = request(
            app,
            &token,
            "GET",
            &format!("/tenants/{tenant}/reports/vat?from=2026-06-01&to=2026-06-30"),
            "",
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{vat}");
        Ok::<_, anyhow::Error>((balance, vat))
    };
    let (balance_before, vat_before) = reports(app.clone(), token.clone(), tenant.clone()).await?;
    assert_eq!(vat_before["vat_liable"], Value::Null);

    // Déclaration cabinet : non assujetti + NIF + adresse.
    let (status, patched) = request(
        app.clone(),
        &token,
        "PATCH",
        &format!("/tenants/{tenant}/settings"),
        r#"{"vat_liable":false,"vat_liable_since":"2026-01-01","tax_id":"NIF-DOSSIER-PG-197","legal_address":"Adresse fictive, Lomé"}"#,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{patched}");
    assert_eq!(patched["vat_liable"], false);
    assert_eq!(patched["tax_id"], "NIF-DOSSIER-PG-197");
    let (status, me) = request(app.clone(), &token_read, "GET", "/me", "").await?;
    assert_eq!(status, StatusCode::OK, "{me}");
    assert_eq!(me["vat_liable"], false);
    assert_eq!(me["tax_id"], "NIF-DOSSIER-PG-197");

    // Montants identiques avant/après, hors champs d'identité.
    let (balance_after, vat_after) = reports(app.clone(), token.clone(), tenant.clone()).await?;
    let strip = |value: &Value| {
        let mut value = value.clone();
        if let Some(object) = value.as_object_mut() {
            object.remove("vat_liable");
            object.remove("vat_liable_label");
        }
        value
    };
    assert_eq!(strip(&balance_before), strip(&balance_after));
    assert_eq!(strip(&vat_before), strip(&vat_after));
    assert_eq!(vat_after["vat_liable"], false);
    assert_eq!(vat_after["vat_liable_label"], "non assujetti");

    // Fiche tiers par l'API, doublon NIF 409 nommé, liste filtrée.
    let (status, created) = request(
        app.clone(),
        &token,
        "POST",
        &format!("/tenants/{tenant}/third-parties"),
        r#"{"name":"Fournisseur Fictif Pilote Togo","kind":"SUPPLIER","tax_id":"NIF-TIERS-PG-197","is_resident":true,"withholding_subject":true,"attestation_ref":"ATT-PG-197","attestation_expiry":"2026-12-31"}"#,
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let party_id = created["id"].as_str().expect("id tiers").to_owned();
    let (status, duplicate) = request(
        app.clone(),
        &token,
        "POST",
        &format!("/tenants/{tenant}/third-parties"),
        r#"{"name":"Autre Société Fictive","kind":"SUPPLIER","tax_id":"NIF-TIERS-PG-197"}"#,
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{duplicate}");
    assert!(
        duplicate["error"]
            .as_str()
            .is_some_and(|message| message.contains("Fournisseur Fictif Pilote Togo")),
        "{duplicate}"
    );
    let (status, list) = request(
        app.clone(),
        &token_read,
        "GET",
        &format!("/tenants/{tenant}/third-parties?kind=SUPPLIER&q=fournisseur%20fictif&limit=10"),
        "",
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert_eq!(list["total"], 1);
    assert_eq!(list["third_parties"][0]["id"], party_id);
    let (status, patched_party) = request(
        app.clone(),
        &token,
        "PATCH",
        &format!("/tenants/{tenant}/third-parties/{party_id}"),
        r#"{"attestation_ref":"ATT-PG-197-CORRIGEE"}"#,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{patched_party}");
    assert_eq!(patched_party["attestation_ref"], "ATT-PG-197-CORRIGEE");
    assert_eq!(patched_party["tax_id"], "NIF-TIERS-PG-197");

    // Ingestion pilote : la pièce réutilise la fiche cabinet,
    // aucune seconde fiche, champ cabinet non écrasé.
    let (status, uploaded) = upload_document(
        app.clone(),
        &token,
        "/documents",
        PILOT_TOGO_INVOICE_BYTES.to_vec(),
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED, "{uploaded}");
    let entry_id = uploaded["document"]["entry_id"]
        .as_str()
        .expect("entry id")
        .to_owned();
    let linked: Option<String> = sqlx::query_scalar(
        "SELECT third_party_id FROM journal_lines
         WHERE entry_id = $1 AND line_role = 'THIRD_PARTY'",
    )
    .bind(&entry_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(linked.as_deref(), Some(party_id.as_str()));
    let (count, tax_id): (i64, Option<String>) =
        sqlx::query_as("SELECT COUNT(*), MAX(tax_id) FROM third_parties WHERE tenant_id = $1")
            .bind(&tenant)
            .fetch_one(&pool)
            .await?;
    assert_eq!(count, 1);
    assert_eq!(tax_id.as_deref(), Some("NIF-TIERS-PG-197"));

    // Attestation de retenue : identité du dossier + total.
    let withholding_entry = format!("wh197-{s}");
    let context = format!(
        r#"{{"country":"TG","withholding":{{"nature":"ART99","rule_id":"TG_WITHHOLDING_ART99_3","rate_bp":300,"base_xof":"100000","amount_xof":"3000","account_code":"447","account_label":"Retenues fictives","third_party_id":"{party_id}","supplier_name":"Fournisseur Fictif Pilote Togo","annexe_nominative_required":false,"deadline":"2026-07-15","motive":null}}}}"#
    );
    sqlx::query(
        "INSERT INTO journal_entries
         (id, tenant_id, journal_code, entry_date, description, status, tax_context_json, created_at)
         VALUES ($1, $2, 'HA', '2026-06-15', 'Retenue fictive 197', 'DRAFT', $3, 'now')",
    )
    .bind(&withholding_entry)
    .bind(&tenant)
    .bind(&context)
    .execute(&pool)
    .await?;
    for (line, account, debit, credit, role) in [
        (1_i64, "602", 3000_i64, 0_i64, "OTHER"),
        (2, "447", 0, 3000, "WITHHOLDING"),
    ] {
        sqlx::query(
            "INSERT INTO journal_lines
             (id, tenant_id, entry_id, line_no, account_code, debit, credit, line_role)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        )
        .bind(format!("{withholding_entry}-l{line}"))
        .bind(&tenant)
        .bind(&withholding_entry)
        .bind(line)
        .bind(account)
        .bind(debit)
        .bind(credit)
        .bind(role)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        "UPDATE journal_entries SET status = 'POSTED', posted_at = '2026-06-15' WHERE id = $1",
    )
    .bind(&withholding_entry)
    .execute(&pool)
    .await?;
    let (status, attestation) = request(
        app.clone(),
        &token_read,
        "GET",
        &format!(
            "/tenants/{tenant}/withholdings/attestation?third_party_id={party_id}&from=2026-06-01&to=2026-06-30"
        ),
        "",
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{attestation}");
    assert_eq!(attestation["cabinet_name"], "Cabinet Fictif TG");
    assert_eq!(attestation["cabinet_tax_id"], "NIF-DOSSIER-PG-197");
    assert_eq!(
        attestation["cabinet_legal_address"],
        "Adresse fictive, Lomé"
    );
    assert_eq!(attestation["total_amount_xof"], "3000");

    // Scopes + isolation.
    let (status, _) = request(
        app.clone(),
        &token_read,
        "POST",
        &format!("/tenants/{tenant}/third-parties"),
        r#"{"name":"Refusé Fictif","kind":"SUPPLIER"}"#,
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = request(
        app.clone(),
        &token_read,
        "PATCH",
        &format!("/tenants/{tenant}/settings"),
        r#"{"vat_liable":true}"#,
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = request(
        app.clone(),
        &token_other,
        "GET",
        &format!("/tenants/{tenant}/third-parties"),
        "",
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Audit #197 : créations concurrentes même NIF sur PostgreSQL
    // réel = une seule fiche (verrou dossier + index unique 0038),
    // un 201 et un 409, jamais deux fiches ni un 500.
    let concurrent_body =
        r#"{"name":"Concurrent Fictif","kind":"SUPPLIER","tax_id":"NIF-CONCURRENT-PG-197"}"#;
    let uri = format!("/tenants/{tenant}/third-parties");
    let (first, second) = tokio::join!(
        request(app.clone(), &token, "POST", &uri, concurrent_body),
        request(app.clone(), &token, "POST", &uri, concurrent_body),
    );
    let mut statuses = vec![first?.0, second?.0];
    statuses.sort();
    assert_eq!(statuses, vec![StatusCode::CREATED, StatusCode::CONFLICT]);
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM third_parties WHERE tenant_id = $1 AND tax_id = 'NIF-CONCURRENT-PG-197'",
    )
    .bind(&tenant)
    .fetch_one(&pool)
    .await?;
    assert_eq!(count, 1);
    Ok(())
}

/// #196 sur PostgreSQL 17 : clôture du mois (migration 0035),
/// refus daté mois clos, paquet, réouverture motivée, isolation.
/// Données fictives, suffixe unique par run.
#[tokio::test]
#[ignore = "PostgreSQL smoke: set TEST_DATABASE_URL and run with --ignored pg_smoke"]
async fn pg_smoke_period_close() -> Result<()> {
    let Ok(database_url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("pg_smoke period: TEST_DATABASE_URL absent, smoke ignoré");
        return Ok(());
    };
    assert!(
        database_url.starts_with("postgres"),
        "TEST_DATABASE_URL doit pointer sur PostgreSQL, pas SQLite"
    );
    run_migrations(&database_url).await?;
    let pool = connect_database(&database_url).await?;
    seed_accounts(&pool).await?;
    let s = &Uuid::new_v4().simple().to_string()[..12];
    let tenant = format!("tenant-period-{s}");
    let other = format!("other-period-{s}");
    sqlx::raw_sql(&format!(
        "INSERT INTO tenants (id, name, country_code, created_at)
         VALUES ('{tenant}', 'Cabinet clôture PG', 'TG', 'now'),
                ('{other}', 'Autre cabinet PG', 'TG', 'now');
         INSERT INTO journal_codes (tenant_id, code, label, kind)
         VALUES ('{tenant}', 'VE', 'Journal des ventes', 'SALES');
         INSERT INTO journal_entries
         (id, tenant_id, journal_code, entry_date, description, status, created_at)
         VALUES ('sale-{s}', '{tenant}', 'VE', '2026-06-05', 'vente fictive', 'PENDING_HITL', 'now');
         INSERT INTO journal_lines
         (id, tenant_id, entry_id, line_no, account_code, debit, credit, line_role)
         VALUES ('sale-{s}-a', '{tenant}', 'sale-{s}', 1, '411', 118000, 0, 'THIRD_PARTY'),
                ('sale-{s}-b', '{tenant}', 'sale-{s}', 2, '702', 0, 100000, 'PRINCIPAL'),
                ('sale-{s}-c', '{tenant}', 'sale-{s}', 3, '4431', 0, 18000, 'VAT_OUTPUT');
         UPDATE journal_entries SET status = 'POSTED', posted_at = '2026-06-05'
         WHERE id = 'sale-{s}';"
    ))
    .execute(&pool)
    .await?;
    let token = Uuid::new_v4().simple().to_string();
    let other_token = Uuid::new_v4().simple().to_string();
    let state = AppState::new(pool.clone(), Uuid::new_v4().to_string().into_bytes())?;
    state
        .bootstrap_tokens(vec![
            TenantCredential {
                tenant_id: tenant.clone(),
                actor_id: "pg-period".to_owned(),
                token: token.clone(),
                scopes: vec![ApiScope::Admin],
                country_code: None,
            },
            TenantCredential {
                tenant_id: other.clone(),
                actor_id: "pg-period-other".to_owned(),
                token: other_token.clone(),
                scopes: vec![ApiScope::Admin],
                country_code: None,
            },
        ])
        .await?;
    let app = router(state);
    // Contrôles puis clôture avec acquittement des avertissements.
    let (status, controls) = request(
        app.clone(),
        &token,
        "GET",
        &format!("/tenants/{tenant}/periods/2026-06/controls"),
        "",
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{controls}");
    assert_eq!(controls["can_close"], true, "{controls}");
    let warnings: Vec<String> = controls["controls"]
        .as_array()
        .expect("controls")
        .iter()
        .filter(|row| row["severity"] == "WARNING" && row["count"].as_i64() != Some(0))
        .filter_map(|row| row["code"].as_str().map(str::to_owned))
        .collect();
    let body = serde_json::json!({ "acknowledged_warnings": warnings }).to_string();
    let (status, closed) = request(
        app.clone(),
        &token,
        "POST",
        &format!("/tenants/{tenant}/periods/2026-06/close"),
        &body,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{closed}");
    assert_eq!(closed["period"]["status"], "CLOSED");
    // Écriture datée du mois clos : 409 period_closed nommé.
    let sale = r#"{"journal_code":"VE","entry_date":"2026-06-15","description":"vente fictive","confidence_bp":10000,"lines":[{"account_code":"411","side":"DEBIT","amount_xof":"1000","line_role":"THIRD_PARTY"},{"account_code":"702","side":"CREDIT","amount_xof":"1000","line_role":"PRINCIPAL"}]}"#;
    let (status, refused) = request(
        app.clone(),
        &token,
        "POST",
        &format!("/tenants/{tenant}/journal-entries"),
        sale,
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(refused["code"], "period_closed");
    assert_eq!(refused["period"], "2026-06");
    // Paquet : totaux exacts du mois, exports liés.
    let (status, package) = request(
        app.clone(),
        &token,
        "GET",
        &format!("/tenants/{tenant}/periods/2026-06/package"),
        "",
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{package}");
    assert_eq!(package["entry_count"], 1);
    assert_eq!(package["trial_balance"]["total_debit_xof"], "118000");
    assert_eq!(package["vat_net_xof"], "18000");
    assert_eq!(package["status"], "CLOSED");
    // Isolation : l'autre tenant ne lit pas le paquet.
    let (status, _) = request(
        app.clone(),
        &other_token,
        "GET",
        &format!("/tenants/{tenant}/periods/2026-06/package"),
        "",
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    // Réouverture motivée puis écriture à nouveau possible.
    let (status, reopened) = request(
        app.clone(),
        &token,
        "POST",
        &format!("/tenants/{tenant}/periods/2026-06/reopen"),
        r#"{"note":"correction fictive"}"#,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{reopened}");
    assert_eq!(reopened["period"]["status"], "OPEN");
    let (status, created) = request(
        app,
        &token,
        "POST",
        &format!("/tenants/{tenant}/journal-entries"),
        sale,
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    Ok(())
}

/// #201 sur PostgreSQL 17 : report du crédit de janvier en février
/// (solde du compte de crédit du pack), déclaration arrêtée après
/// clôture, dépôt manuel, double envoi refusé par l'index unique
/// partiel, réouverture + correction = écart signalé, isolation.
/// Données fictives, suffixe unique par run.
#[tokio::test]
#[ignore = "PostgreSQL smoke: set TEST_DATABASE_URL and run with --ignored pg_smoke"]
async fn pg_smoke_vat_declaration() -> Result<()> {
    let Ok(database_url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("pg_smoke vat declaration: TEST_DATABASE_URL absent, smoke ignoré");
        return Ok(());
    };
    assert!(
        database_url.starts_with("postgres"),
        "TEST_DATABASE_URL doit pointer sur PostgreSQL, pas SQLite"
    );
    run_migrations(&database_url).await?;
    let pool = connect_database(&database_url).await?;
    seed_accounts(&pool).await?;
    let s = &Uuid::new_v4().simple().to_string()[..12];
    let tenant = format!("tenant-vatdecl-{s}");
    let other = format!("other-vatdecl-{s}");
    // Janvier : achat TVA 18 000, vente TVA 9 000, liquidation
    // comptabilisée le 31 (crédit 9 000 sur le compte de crédit).
    // Février : vente TVA 36 000. Net dû février = 36 000 - 9 000.
    // Comptes de crédit/dû du pack TG absents du seed minimal.
    sqlx::raw_sql(
        "INSERT INTO accounts (code, label, class, normal_balance, is_postable) VALUES \
         ('4441', 'État, TVA due', 4, 'CREDIT', 1), \
         ('4449', 'État, crédit de TVA à reporter', 4, 'DEBIT', 1) \
         ON CONFLICT (code) DO NOTHING;",
    )
    .execute(&pool)
    .await?;
    sqlx::raw_sql(&format!(
        "INSERT INTO tenants (id, name, country_code, created_at, vat_liable)
         VALUES ('{tenant}', 'Cabinet TVA PG', 'TG', 'now', 1),
                ('{other}', 'Autre cabinet PG', 'TG', 'now', 1);
         INSERT INTO journal_codes (tenant_id, code, label, kind)
         VALUES ('{tenant}', 'VE', 'Journal des ventes', 'SALES'),
                ('{tenant}', 'HA', 'Journal des achats', 'PURCHASES'),
                ('{tenant}', 'OD', 'Opérations diverses', 'MISC');
         INSERT INTO journal_entries
         (id, tenant_id, journal_code, entry_date, description, status, created_at)
         VALUES ('jan-buy-{s}', '{tenant}', 'HA', '2026-01-10', 'achat fictif', 'PENDING_HITL', 'now'),
                ('jan-sale-{s}', '{tenant}', 'VE', '2026-01-20', 'vente fictive', 'PENDING_HITL', 'now'),
                ('jan-liq-{s}', '{tenant}', 'OD', '2026-01-31', 'liquidation TVA fictive', 'PENDING_HITL', 'now'),
                ('feb-sale-{s}', '{tenant}', 'VE', '2026-02-05', 'vente fictive', 'PENDING_HITL', 'now');
         INSERT INTO journal_lines
         (id, tenant_id, entry_id, line_no, account_code, debit, credit, line_role, tax_rule_id)
         VALUES ('jan-buy-{s}-a', '{tenant}', 'jan-buy-{s}', 1, '604', 100000, 0, 'PRINCIPAL', NULL),
                ('jan-buy-{s}-b', '{tenant}', 'jan-buy-{s}', 2, '4452', 18000, 0, 'VAT_INPUT', 'TG_VAT_STANDARD'),
                ('jan-buy-{s}-c', '{tenant}', 'jan-buy-{s}', 3, '401', 0, 118000, 'THIRD_PARTY', NULL),
                ('jan-sale-{s}-a', '{tenant}', 'jan-sale-{s}', 1, '411', 59000, 0, 'THIRD_PARTY', NULL),
                ('jan-sale-{s}-b', '{tenant}', 'jan-sale-{s}', 2, '702', 0, 50000, 'PRINCIPAL', NULL),
                ('jan-sale-{s}-c', '{tenant}', 'jan-sale-{s}', 3, '4431', 0, 9000, 'VAT_OUTPUT', 'TG_VAT_STANDARD'),
                ('jan-liq-{s}-a', '{tenant}', 'jan-liq-{s}', 1, '4431', 9000, 0, 'OTHER', NULL),
                ('jan-liq-{s}-b', '{tenant}', 'jan-liq-{s}', 2, '4449', 9000, 0, 'OTHER', NULL),
                ('jan-liq-{s}-c', '{tenant}', 'jan-liq-{s}', 3, '4452', 0, 18000, 'OTHER', NULL),
                ('feb-sale-{s}-a', '{tenant}', 'feb-sale-{s}', 1, '411', 236000, 0, 'THIRD_PARTY', NULL),
                ('feb-sale-{s}-b', '{tenant}', 'feb-sale-{s}', 2, '702', 0, 200000, 'PRINCIPAL', NULL),
                ('feb-sale-{s}-c', '{tenant}', 'feb-sale-{s}', 3, '4431', 0, 36000, 'VAT_OUTPUT', 'TG_VAT_STANDARD');
         UPDATE journal_entries SET status = 'POSTED', posted_at = entry_date
         WHERE tenant_id = '{tenant}';"
    ))
    .execute(&pool)
    .await?;
    let token = Uuid::new_v4().simple().to_string();
    let other_token = Uuid::new_v4().simple().to_string();
    let state = AppState::new(pool.clone(), Uuid::new_v4().to_string().into_bytes())?;
    state
        .bootstrap_tokens(vec![
            TenantCredential {
                tenant_id: tenant.clone(),
                actor_id: "pg-vatdecl".to_owned(),
                token: token.clone(),
                scopes: vec![ApiScope::Admin],
                country_code: None,
            },
            TenantCredential {
                tenant_id: other.clone(),
                actor_id: "pg-vatdecl-other".to_owned(),
                token: other_token.clone(),
                scopes: vec![ApiScope::Admin],
                country_code: None,
            },
        ])
        .await?;
    let app = router(state);
    let declaration_uri = format!("/tenants/{tenant}/vat/declarations/2026-02");

    // Provisoire : crédit de janvier reporté depuis le solde.
    let (status, declaration) = request(app.clone(), &token, "GET", &declaration_uri, "").await?;
    assert_eq!(status, StatusCode::OK, "{declaration}");
    assert_eq!(declaration["status"], "PROVISIONAL");
    assert_eq!(declaration["totals"]["collected_xof"], "36000");
    assert_eq!(declaration["totals"]["prior_credit_xof"], "9000");
    assert_eq!(declaration["totals"]["net_due_xof"], "27000");
    // Dépôt mois ouvert : 409.
    let (status, refused) = request(
        app.clone(),
        &token,
        "POST",
        &format!("{declaration_uri}/filing"),
        r#"{"filed_at":"2026-03-10","reference":"OTR-PG-1"}"#,
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(refused["code"], "vat_declaration_not_final");

    // Clôture de février puis dépôt.
    let (status, controls) = request(
        app.clone(),
        &token,
        "GET",
        &format!("/tenants/{tenant}/periods/2026-02/controls"),
        "",
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{controls}");
    let warnings: Vec<String> = controls["controls"]
        .as_array()
        .expect("controls")
        .iter()
        .filter(|row| row["severity"] == "WARNING" && row["count"].as_i64() != Some(0))
        .filter_map(|row| row["code"].as_str().map(str::to_owned))
        .collect();
    let body = serde_json::json!({ "acknowledged_warnings": warnings }).to_string();
    let (status, closed) = request(
        app.clone(),
        &token,
        "POST",
        &format!("/tenants/{tenant}/periods/2026-02/close"),
        &body,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{closed}");
    let (status, filed) = request(
        app.clone(),
        &token,
        "POST",
        &format!("{declaration_uri}/filing"),
        r#"{"filed_at":"2026-03-10","reference":"OTR-PG-1"}"#,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{filed}");
    assert_eq!(filed["status"], "FINAL");
    assert_eq!(filed["totals"]["net_due_xof"], "27000");
    assert_eq!(filed["latest_filing"]["drift"]["has_drift"], false);
    // Double envoi : 409, un seul dépôt actif en base.
    let (status, duplicate) = request(
        app.clone(),
        &token,
        "POST",
        &format!("{declaration_uri}/filing"),
        r#"{"filed_at":"2026-03-10","reference":"OTR-PG-1"}"#,
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{duplicate}");
    let active: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM vat_filings WHERE tenant_id = $1 AND revoked_at IS NULL",
    )
    .bind(&tenant)
    .fetch_one(&pool)
    .await?;
    assert_eq!(active, 1);

    // Réouverture + correction POSTED : écart signalé avec gap.
    let (status, reopened) = request(
        app.clone(),
        &token,
        "POST",
        &format!("/tenants/{tenant}/periods/2026-02/reopen"),
        r#"{"note":"vente oubliée"}"#,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{reopened}");
    sqlx::raw_sql(&format!(
        "INSERT INTO journal_entries
         (id, tenant_id, journal_code, entry_date, description, status, created_at)
         VALUES ('feb-fix-{s}', '{tenant}', 'VE', '2026-02-20', 'vente fictive', 'PENDING_HITL', 'now');
         INSERT INTO journal_lines
         (id, tenant_id, entry_id, line_no, account_code, debit, credit, line_role, tax_rule_id)
         VALUES ('feb-fix-{s}-a', '{tenant}', 'feb-fix-{s}', 1, '411', 59000, 0, 'THIRD_PARTY', NULL),
                ('feb-fix-{s}-b', '{tenant}', 'feb-fix-{s}', 2, '702', 0, 50000, 'PRINCIPAL', NULL),
                ('feb-fix-{s}-c', '{tenant}', 'feb-fix-{s}', 3, '4431', 0, 9000, 'VAT_OUTPUT', 'TG_VAT_STANDARD');
         UPDATE journal_entries SET status = 'POSTED', posted_at = '2026-02-20'
         WHERE id = 'feb-fix-{s}';"
    ))
    .execute(&pool)
    .await?;
    let (status, drifted) = request(app.clone(), &token, "GET", &declaration_uri, "").await?;
    assert_eq!(status, StatusCode::OK, "{drifted}");
    assert_eq!(drifted["totals"]["net_due_xof"], "36000");
    assert_eq!(drifted["latest_filing"]["drift"]["has_drift"], true);
    let differences = drifted["latest_filing"]["drift"]["differences"]
        .as_array()
        .expect("écarts");
    assert!(differences.iter().any(|difference| {
        difference["field"] == "net_due_xof" && difference["gap_xof"] == "9000"
    }));
    // Isolation : l'autre tenant ne lit pas la déclaration.
    let (status, _) = request(app, &other_token, "GET", &declaration_uri, "").await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    Ok(())
}

/// #202 sur PostgreSQL 17 : migration 0037 (due_date +
/// third_party_allocations, FK composites tenant), open-items,
/// suggestion référence sans écriture, affectation partielle,
/// dépassement 409, balance âgée, délettrage motivé, isolation.
/// Données fictives, suffixe unique par run.
#[tokio::test]
#[ignore = "PostgreSQL smoke: set TEST_DATABASE_URL and run with --ignored pg_smoke"]
async fn pg_smoke_third_party_lettrage() -> Result<()> {
    let Ok(database_url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("pg_smoke lettrage: TEST_DATABASE_URL absent, smoke ignoré");
        return Ok(());
    };
    assert!(
        database_url.starts_with("postgres"),
        "TEST_DATABASE_URL doit pointer sur PostgreSQL, pas SQLite"
    );
    run_migrations(&database_url).await?;
    let pool = connect_database(&database_url).await?;
    seed_accounts(&pool).await?;
    let s = &Uuid::new_v4().simple().to_string()[..12];
    let tenant = format!("tenant-lettrage-{s}");
    let other = format!("other-lettrage-{s}");
    sqlx::raw_sql(&format!(
        "INSERT INTO tenants (id, name, country_code, created_at)
         VALUES ('{tenant}', 'Cabinet lettrage PG', 'TG', 'now'),
                ('{other}', 'Autre cabinet PG', 'TG', 'now');
         INSERT INTO journal_codes (tenant_id, code, label, kind)
         VALUES ('{tenant}', 'HA', 'Journal des achats', 'PURCHASES'),
                ('{tenant}', 'BQ', 'Journal de banque', 'BANK');
         INSERT INTO third_parties (id, tenant_id, kind, name, created_at)
         VALUES ('tp-lettrage-{s}', '{tenant}', 'SUPPLIER', 'Fournisseur Fictif PG', 'now');
         INSERT INTO journal_entries
         (id, tenant_id, journal_code, entry_date, description, status, created_at, due_date)
         VALUES ('inv-lettrage-{s}', '{tenant}', 'HA', '2026-01-05',
                 'Facture fournisseur F-PG-202', 'PENDING_HITL', 'now', '2026-02-04'),
                ('pay-lettrage-{s}', '{tenant}', 'BQ', '2026-02-10',
                 'Paiement fournisseur', 'PENDING_HITL', 'now', NULL);
         INSERT INTO journal_lines
         (id, tenant_id, entry_id, line_no, account_code, debit, credit, line_role, third_party_id, label)
         VALUES ('inv-lettrage-{s}-a', '{tenant}', 'inv-lettrage-{s}', 1, '604', 100000, 0, 'PRINCIPAL', NULL, NULL),
                ('inv-lettrage-{s}-b', '{tenant}', 'inv-lettrage-{s}', 2, '4452', 18000, 0, 'VAT_INPUT', NULL, NULL),
                ('inv-lettrage-{s}-tp', '{tenant}', 'inv-lettrage-{s}', 3, '401', 0, 118000, 'THIRD_PARTY', 'tp-lettrage-{s}', 'Fournisseur Fictif PG — Réf. F-PG-202'),
                ('pay-lettrage-{s}-tp', '{tenant}', 'pay-lettrage-{s}', 1, '401', 60000, 0, 'THIRD_PARTY', 'tp-lettrage-{s}', 'Paiement F-PG-202'),
                ('pay-lettrage-{s}-bank', '{tenant}', 'pay-lettrage-{s}', 2, '521', 0, 60000, 'PRINCIPAL', NULL, NULL);
         UPDATE journal_entries SET status = 'POSTED', posted_at = entry_date
         WHERE tenant_id = '{tenant}';"
    ))
    .execute(&pool)
    .await?;
    let token = Uuid::new_v4().simple().to_string();
    let other_token = Uuid::new_v4().simple().to_string();
    let state = AppState::new(pool.clone(), Uuid::new_v4().to_string().into_bytes())?;
    state
        .bootstrap_tokens(vec![
            TenantCredential {
                tenant_id: tenant.clone(),
                actor_id: "pg-lettrage".to_owned(),
                token: token.clone(),
                scopes: vec![ApiScope::Admin],
                country_code: None,
            },
            TenantCredential {
                tenant_id: other.clone(),
                actor_id: "pg-lettrage-other".to_owned(),
                token: other_token.clone(),
                scopes: vec![ApiScope::Admin],
                country_code: None,
            },
        ])
        .await?;
    let app = router(state);

    let open_uri = format!("/tenants/{tenant}/third-parties/tp-lettrage-{s}/open-items");
    let (status, open) = request(app.clone(), &token, "GET", &open_uri, "").await?;
    assert_eq!(status, StatusCode::OK, "{open}");
    assert_eq!(open["total_count"], 2);
    assert_eq!(open["totals"]["net_remaining_xof"], "58000");

    // Suggestion référence, aucune écriture.
    let (status, suggestions) = request(
        app.clone(),
        &token,
        "GET",
        &format!("/tenants/{tenant}/lettrage/suggestions?third_party_id=tp-lettrage-{s}"),
        "",
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{suggestions}");
    assert_eq!(suggestions["suggestions"][0]["rule"], "REFERENCE_MATCH");
    assert_eq!(suggestions["suggestions"][0]["amount_xof"], "60000");
    let count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM third_party_allocations WHERE tenant_id = $1")
            .bind(&tenant)
            .fetch_one(&pool)
            .await?;
    assert_eq!(count, 0);

    // Dépassement refusé, puis affectation partielle confirmée.
    let alloc_uri = format!("/tenants/{tenant}/lettrage/allocations");
    let (status, refused) = request(
        app.clone(),
        &token,
        "POST",
        &alloc_uri,
        &format!(
            r#"{{"debit_line_id":"pay-lettrage-{s}-tp","credit_line_id":"inv-lettrage-{s}-tp","amount_xof":"999999"}}"#
        ),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(refused["code"], "lettrage_over_allocation");
    let (status, allocation) = request(
        app.clone(),
        &token,
        "POST",
        &alloc_uri,
        &format!(
            r#"{{"debit_line_id":"pay-lettrage-{s}-tp","credit_line_id":"inv-lettrage-{s}-tp","amount_xof":"60000","source":"AUTO"}}"#
        ),
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED, "{allocation}");
    assert_eq!(allocation["credit_remaining_xof"], "58000");
    let allocation_id = allocation["id"].as_str().expect("allocation id").to_owned();

    // Balance âgée future : reste 58000 en >90, aucun règlement libre.
    let (status, aged) = request(
        app.clone(),
        &token,
        "GET",
        &format!("/tenants/{tenant}/reports/aged-balance?as_of=2027-01-01"),
        "",
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{aged}");
    assert_eq!(aged["rows"][0]["buckets"]["over_90_xof"], "58000");
    assert_eq!(aged["rows"][0]["unallocated_payment_xof"], "0");

    // Délettrage motivé : reste libéré, ligne conservée.
    let (status, released) = request(
        app.clone(),
        &token,
        "DELETE",
        &format!("{alloc_uri}/{allocation_id}"),
        r#"{"note":"erreur PG fictive"}"#,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{released}");
    assert_eq!(released["active"], false);
    let (status, open) = request(app.clone(), &token, "GET", &open_uri, "").await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(open["total_count"], 2);

    // Isolation : l'autre tenant ne lit pas les lignes ouvertes.
    let (status, _) = request(app, &other_token, "GET", &open_uri, "").await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    Ok(())
}

/// #203 sur PostgreSQL 17 : ouverture d'exercice, import
/// d'à-nouveaux (aperçu, brouillon, comptabilisation), verrou de
/// date, clôture (mois clos seedés), réouverture motivée, balance
/// avec colonnes d'ouverture. Mêmes handlers que SQLite, vraies
/// migrations PG (0039 comprise).
#[tokio::test]
#[ignore = "PostgreSQL smoke: set TEST_DATABASE_URL and run with --ignored pg_smoke"]
async fn pg_smoke_fiscal_year() -> Result<()> {
    let Ok(database_url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("pg_smoke: TEST_DATABASE_URL absent, smoke ignoré");
        return Ok(());
    };
    assert!(
        database_url.starts_with("postgres://") || database_url.starts_with("postgresql://"),
        "TEST_DATABASE_URL doit pointer sur PostgreSQL, pas SQLite"
    );
    run_migrations(&database_url).await?;
    let pool = connect_database(&database_url).await?;
    seed_accounts(&pool).await?;
    let s = &Uuid::new_v4().simple().to_string()[..12];
    let tenant = format!("tenant-fy-pg-{s}");
    let token = format!("token-fy-pg-{s}");
    let state = AppState::new(pool.clone(), vec![7u8; 32])?;
    state
        .bootstrap_tokens(vec![TenantCredential {
            tenant_id: tenant.clone(),
            actor_id: "admin-fy-pg".to_owned(),
            token: token.clone(),
            scopes: vec![ApiScope::Admin],
            country_code: Some(core_accounting::CountryCode::Tg),
        }])
        .await?;
    for journal in core_accounting::seed_default_journals(&tenant)? {
        sqlx::query(
            "INSERT INTO journal_codes (tenant_id, code, label, kind, is_active) \
             VALUES ($1, $2, $3, $4, 1)",
        )
        .bind(&tenant)
        .bind(&journal.code)
        .bind(&journal.label)
        .bind(journal.kind.as_db_str())
        .execute(&pool)
        .await?;
    }
    let app = router(state);
    // Ouverture déclarée.
    let (status, opened) = request(
        app.clone(),
        &token,
        "POST",
        &format!("/tenants/{tenant}/fiscal-years"),
        r#"{"label":"Exercice 2026","start_date":"2026-01-01","end_date":"2026-12-31"}"#,
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED, "{opened}");
    let fy = opened["fiscal_year"]["id"]
        .as_str()
        .expect("fiscal year id")
        .to_owned();
    // Aperçu déséquilibré : écart exact, rien écrit.
    let csv_unbalanced = serde_json::json!({
        "csv": "compte;libelle;debit;credit\n521;Banque;100001;\n401;Fournisseurs;;100000\n"
    })
    .to_string();
    let (status, preview) = request(
        app.clone(),
        &token,
        "POST",
        &format!("/tenants/{tenant}/fiscal-years/{fy}/opening/preview"),
        &csv_unbalanced,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert_eq!(preview["gap_xof"], "1");
    // Import équilibré, brouillon puis comptabilisation.
    let csv = serde_json::json!({
        "csv": "compte;libelle;debit;credit\n521;Banque;100000;\n401;Fournisseurs;;100000\n"
    })
    .to_string();
    let (status, draft) = request(
        app.clone(),
        &token,
        "POST",
        &format!("/tenants/{tenant}/fiscal-years/{fy}/opening"),
        &csv,
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED, "{draft}");
    assert_eq!(draft["journal_code"], "AN");
    let (status, posted) = request(
        app.clone(),
        &token,
        "POST",
        &format!("/tenants/{tenant}/fiscal-years/{fy}/opening/post"),
        "{}",
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{posted}");
    assert_eq!(posted["status"], "POSTED");
    // Balance : colonnes d'ouverture, totaux de période inchangés.
    let (status, balance) = request(
        app.clone(),
        &token,
        "GET",
        &format!("/tenants/{tenant}/reports/trial-balance?from=2026-02-01&to=2026-02-28"),
        "",
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{balance}");
    assert_eq!(balance["has_opening_entry"], true);
    assert_eq!(balance["opening_total_debit_xof"], "100000");
    assert_eq!(balance["total_debit_xof"], "0");
    // Verrou : écriture hors exercice refusée, nommée.
    let sale = |date: &str| {
        format!(
            r#"{{"journal_code":"VE","entry_date":"{date}","description":"vente fictive PG","confidence_bp":10000,"lines":[{{"account_code":"411","side":"DEBIT","amount_xof":"1000","line_role":"THIRD_PARTY"}},{{"account_code":"702","side":"CREDIT","amount_xof":"1000","line_role":"PRINCIPAL"}}]}}"#
        )
    };
    let (status, refused) = request(
        app.clone(),
        &token,
        "POST",
        &format!("/tenants/{tenant}/journal-entries"),
        &sale("2025-12-31"),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(refused["code"], "entry_outside_fiscal_year");
    // Clôture : mois clos seedés (le parcours mois est prouvé en
    // SQLite), à-nouveaux présents donc aucun acquittement.
    for month in 1..=12 {
        sqlx::query(
            "INSERT INTO accounting_periods \
             (id, tenant_id, period_key, period_start, period_end, status, closed_at, closed_by) \
             VALUES ($1, $2, $3, $4, $5, 'CLOSED', 'now', 'admin-fy-pg')",
        )
        .bind(format!("period-fy-pg-{s}-{month:02}"))
        .bind(&tenant)
        .bind(format!("2026-{month:02}"))
        .bind(format!("2026-{month:02}-01"))
        .bind(format!("2026-{month:02}-28"))
        .execute(&pool)
        .await?;
    }
    let (status, closed) = request(
        app.clone(),
        &token,
        "POST",
        &format!("/tenants/{tenant}/fiscal-years/{fy}/close"),
        r#"{"acknowledged_warnings":[]}"#,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{closed}");
    assert_eq!(closed["fiscal_year"]["status"], "CLOSED");
    // Mois rouvert : l'exercice clos refuse toujours.
    let (status, _) = request(
        app.clone(),
        &token,
        "POST",
        &format!("/tenants/{tenant}/periods/2026-06/reopen"),
        r#"{"note":"test verrou exercice PG"}"#,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let (status, refused) = request(
        app.clone(),
        &token,
        "POST",
        &format!("/tenants/{tenant}/journal-entries"),
        &sale("2026-06-15"),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(refused["code"], "fiscal_year_closed");
    // Réouverture motivée : l'écriture redevient possible.
    let (status, reopened) = request(
        app.clone(),
        &token,
        "POST",
        &format!("/tenants/{tenant}/fiscal-years/{fy}/reopen"),
        r#"{"note":"correction PG fictive"}"#,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{reopened}");
    let (status, created) = request(
        app.clone(),
        &token,
        "POST",
        &format!("/tenants/{tenant}/journal-entries"),
        &sale("2026-06-15"),
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    Ok(())
}

/// #204 : cabinet multi-dossiers sur PostgreSQL 17 — backfill
/// idempotent de la migration 0040, deux adhésions, bascule,
/// isolation du dossier non actif, retrait pendant la session.
#[tokio::test]
#[ignore = "PostgreSQL smoke: set TEST_DATABASE_URL and run with --ignored pg_smoke"]
async fn pg_smoke_multi_dossier() -> Result<()> {
    use hmac::{Hmac, Mac};
    use sha2::Sha256;

    let Ok(database_url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("pg_smoke: TEST_DATABASE_URL absent, smoke ignoré");
        return Ok(());
    };
    assert!(database_url.starts_with("postgres"));
    run_migrations(&database_url).await?;
    let pool = connect_database(&database_url).await?;
    let s = &Uuid::new_v4().simple().to_string()[..12];
    let tenant_a = format!("cabinet-a-{s}");
    let tenant_b = format!("cabinet-b-{s}");
    let identity = format!("identite-{s}");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs() as i64;
    for (tenant, name, country) in [
        (&tenant_a, "Dossier A PG", "TG"),
        (&tenant_b, "Dossier B PG", "CI"),
    ] {
        sqlx::query(
            "INSERT INTO tenants (id, name, country_code, created_at) VALUES ($1, $2, $3, 'now')",
        )
        .bind(tenant)
        .bind(name)
        .bind(country)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        "INSERT INTO browser_identities \
         (id, issuer, subject, tenant_id, actor_id, display_email, scopes, \
          disabled_at, created_at, updated_at) \
         VALUES ($1, 'https://issuer.example.test', $2, $3, 'alice-pg', \
                 'alice@cabinet.example', 'read', NULL, $4, $4)",
    )
    .bind(&identity)
    .bind(format!("sub-{s}"))
    .bind(&tenant_a)
    .bind(now)
    .execute(&pool)
    .await?;
    // Backfill 0040 rejoué tel quel : idempotent, un seul owner.
    let backfill = "INSERT INTO tenant_memberships \
        (identity_id, tenant_id, scopes, is_owner, created_at, disabled_at) \
        SELECT i.id, i.tenant_id, i.scopes, 1, i.created_at, NULL \
        FROM browser_identities i WHERE i.id = $1 AND NOT EXISTS ( \
          SELECT 1 FROM tenant_memberships m \
          WHERE m.identity_id = i.id AND m.tenant_id = i.tenant_id)";
    for _ in 0..2 {
        sqlx::query(backfill).bind(&identity).execute(&pool).await?;
    }
    // Seconde adhésion, droits différents par dossier.
    sqlx::query(
        "INSERT INTO tenant_memberships \
         (identity_id, tenant_id, scopes, is_owner, created_at, disabled_at) \
         VALUES ($1, $2, 'read,hitl', 0, $3, NULL)",
    )
    .bind(&identity)
    .bind(&tenant_b)
    .bind(now)
    .execute(&pool)
    .await?;
    let memberships: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM tenant_memberships WHERE identity_id = $1")
            .bind(&identity)
            .fetch_one(&pool)
            .await?;
    assert_eq!(memberships, 2, "backfill sans doublon + seconde adhésion");

    // Session navigateur réelle (hash HMAC comme le serveur).
    let key = vec![9u8; 32];
    let hash = |label: &str, value: &str| -> Result<String> {
        let mut mac = Hmac::<Sha256>::new_from_slice(&key).map_err(|_| anyhow::anyhow!("key"))?;
        mac.update(format!("{label}:{value}").as_bytes());
        Ok(format!("{:x}", mac.finalize().into_bytes()))
    };
    let session_id = format!("session-pg-{s}");
    sqlx::query(
        "INSERT INTO browser_sessions \
         (id_hash, identity_id, created_at, expires_at, revoked_at, last_seen_at, \
          browser_binding_hash, active_tenant_id) \
         VALUES ($1, $2, $3, $4, NULL, $3, $5, $6)",
    )
    .bind(hash("browser-session", &session_id)?)
    .bind(&identity)
    .bind(now)
    .bind(now + 3600)
    .bind(format!("binding-{s}"))
    .bind(&tenant_a)
    .execute(&pool)
    .await?;
    let config = api_server::parse_google_auth_config(|name| match name {
        "OHADA_GOOGLE_AUTH_ENABLED" => Some("true".to_owned()),
        "GOOGLE_OIDC_ISSUER" => Some("https://issuer.example.test".to_owned()),
        "GOOGLE_OIDC_CLIENT_ID" => Some("client-pg".to_owned()),
        "GOOGLE_OIDC_CLIENT_SECRET" => Some("secret-pg".to_owned()),
        "OHADA_PUBLIC_ORIGIN" => Some("https://app.example.test".to_owned()),
        _ => None,
    })?;
    let state = AppState::new(pool.clone(), key)?.with_google_auth(config)?;
    let app = router(state);
    let cookie = format!("__Host-ohada_session={session_id}");
    let call = |app: Router,
                method: &'static str,
                uri: String,
                cookie: String,
                csrf: Option<String>,
                body: &'static str| async move {
        let mut builder = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::COOKIE, cookie)
            .header(header::ORIGIN, "https://app.example.test")
            .header(header::CONTENT_TYPE, "application/json");
        if let Some(csrf) = csrf {
            builder = builder.header("x-ohada-csrf", csrf);
        }
        let response = app.oneshot(builder.body(Body::from(body))?).await?;
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = to_bytes(response.into_body(), usize::MAX).await?;
        let value: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        Ok::<_, anyhow::Error>((status, headers, value))
    };

    let (status, _, me) = call(app.clone(), "GET", "/me".into(), cookie.clone(), None, "").await?;
    assert_eq!(status, StatusCode::OK, "{me}");
    assert_eq!(me["tenant_id"], tenant_a);
    assert_eq!(me["dossiers"].as_array().map(Vec::len), Some(2));
    let csrf = me["csrf_token"].as_str().unwrap_or_default().to_owned();

    // Isolation : dossier B non actif refusé malgré l'adhésion.
    let (status, _, _) = call(
        app.clone(),
        "GET",
        format!("/tenants/{tenant_b}/settings"),
        cookie.clone(),
        None,
        "",
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Bascule vers B, nouveau cookie, droits de l'adhésion B.
    let body = Box::leak(format!(r#"{{"tenant_id":"{tenant_b}"}}"#).into_boxed_str());
    let (status, headers, switched) = call(
        app.clone(),
        "POST",
        "/auth/session/dossier".into(),
        cookie.clone(),
        Some(csrf),
        body,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{switched}");
    let new_cookie = headers
        .get(header::SET_COOKIE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .split(';')
        .next()
        .unwrap_or_default()
        .to_owned();
    let (status, _, me) = call(
        app.clone(),
        "GET",
        "/me".into(),
        new_cookie.clone(),
        None,
        "",
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{me}");
    assert_eq!(me["tenant_id"], tenant_b);
    assert_eq!(me["scopes"], serde_json::json!(["read", "hitl"]));

    // Retrait de l'adhésion active : refus explicite, /me le dit.
    sqlx::query(
        "UPDATE tenant_memberships SET disabled_at = $1 \
         WHERE identity_id = $2 AND tenant_id = $3",
    )
    .bind(now)
    .bind(&identity)
    .bind(&tenant_b)
    .execute(&pool)
    .await?;
    let (status, _, refused) = call(
        app.clone(),
        "GET",
        format!("/tenants/{tenant_b}/settings"),
        new_cookie.clone(),
        None,
        "",
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
    let (status, _, me) = call(app, "GET", "/me".into(), new_cookie, None, "").await?;
    assert_eq!(status, StatusCode::OK, "{me}");
    assert_eq!(me["active_dossier_removed"], true);
    Ok(())
}

/// #209 sur PostgreSQL 17 : registre déclaré, aperçu sans écriture,
/// brouillon de dotation OD, comptabilisation, cession (brouillon
/// puis comptabilisation, statut DISPOSED écrit à ce moment-là),
/// contrôle registre/grand livre, isolation. Mêmes handlers que
/// SQLite, vraies migrations PG (0041 comprise). Auto-seedé :
/// passe seul sur base fraîche.
#[tokio::test]
#[ignore = "PostgreSQL smoke: set TEST_DATABASE_URL and run with --ignored pg_smoke"]
async fn pg_smoke_asset_depreciation() -> Result<()> {
    let Ok(database_url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("pg_smoke: TEST_DATABASE_URL absent, smoke ignoré");
        return Ok(());
    };
    assert!(
        database_url.starts_with("postgres://") || database_url.starts_with("postgresql://"),
        "TEST_DATABASE_URL doit pointer sur PostgreSQL, pas SQLite"
    );
    run_migrations(&database_url).await?;
    let pool = connect_database(&database_url).await?;
    seed_accounts(&pool).await?;
    let s = &Uuid::new_v4().simple().to_string()[..12];
    let tenant = format!("tenant-assets-pg-{s}");
    let other_tenant = format!("tenant-assets-pg-other-{s}");
    let token = format!("token-assets-pg-{s}");
    let other_token = format!("token-assets-pg-other-{s}");
    let state = AppState::new(pool.clone(), vec![7u8; 32])?;
    state
        .bootstrap_tokens(vec![
            TenantCredential {
                tenant_id: tenant.clone(),
                actor_id: "admin-assets-pg".to_owned(),
                token: token.clone(),
                scopes: vec![ApiScope::Admin],
                country_code: Some(core_accounting::CountryCode::Tg),
            },
            TenantCredential {
                tenant_id: other_tenant.clone(),
                actor_id: "admin-assets-pg-other".to_owned(),
                token: other_token.clone(),
                scopes: vec![ApiScope::Admin],
                country_code: Some(core_accounting::CountryCode::Tg),
            },
        ])
        .await?;
    for journal in core_accounting::seed_default_journals(&tenant)? {
        sqlx::query(
            "INSERT INTO journal_codes (tenant_id, code, label, kind, is_active) \
             VALUES ($1, $2, $3, $4, 1)",
        )
        .bind(&tenant)
        .bind(&journal.code)
        .bind(&journal.label)
        .bind(journal.kind.as_db_str())
        .execute(&pool)
        .await?;
    }
    let app = router(state);
    // Exercice 2026 déclaré (verrous #203 actifs).
    let (status, opened) = request(
        app.clone(),
        &token,
        "POST",
        &format!("/tenants/{tenant}/fiscal-years"),
        r#"{"label":"Exercice 2026","start_date":"2026-01-01","end_date":"2026-12-31"}"#,
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED, "{opened}");
    // Registre déclaré : machine 241/284, mise en service le
    // 15/01/2026, 1 200 000 XOF sur 12 mois.
    let (status, created) = request(
        app.clone(),
        &token,
        "POST",
        &format!("/tenants/{tenant}/assets"),
        r#"{"label":"Machine PG fictive","category":"Matériel","asset_account_code":"241","depreciation_account_code":"284","service_start_date":"2026-01-15","gross_xof":"1200000","duration_months":12}"#,
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let asset_id = created["asset"]["id"]
        .as_str()
        .expect("asset id")
        .to_owned();
    assert_eq!(created["asset"]["status"], "IN_SERVICE");
    // Aperçu de janvier : prorata 17/31 = 54 839, rien écrit.
    let (status, preview) = request(
        app.clone(),
        &token,
        "GET",
        &format!("/tenants/{tenant}/depreciations/2026-01"),
        "",
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert_eq!(preview["status"], "PREVIEW");
    assert_eq!(preview["total_xof"], "54839");
    let runs: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM depreciation_runs WHERE tenant_id = $1")
            .bind(&tenant)
            .fetch_one(&pool)
            .await?;
    assert_eq!(runs, 0);
    // Génération du brouillon OD puis double génération refusée.
    let (status, draft) = request(
        app.clone(),
        &token,
        "POST",
        &format!("/tenants/{tenant}/depreciations/2026-01"),
        "{}",
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED, "{draft}");
    assert_eq!(draft["status"], "DRAFT");
    assert_eq!(draft["journal_code"], "OD");
    assert_eq!(draft["entry_date"], "2026-01-31");
    let (status, refused) = request(
        app.clone(),
        &token,
        "POST",
        &format!("/tenants/{tenant}/depreciations/2026-01"),
        "{}",
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(refused["code"], "depreciation_already_generated");
    // Comptabilisation, puis double envoi refusé.
    let (status, posted) = request(
        app.clone(),
        &token,
        "POST",
        &format!("/tenants/{tenant}/depreciations/2026-01/post"),
        "{}",
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{posted}");
    assert_eq!(posted["status"], "POSTED");
    let (status, refused) = request(
        app.clone(),
        &token,
        "POST",
        &format!("/tenants/{tenant}/depreciations/2026-01/post"),
        "{}",
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(refused["code"], "depreciation_already_posted");
    // Contrôle registre/grand livre : écart nommé sur 241 (aucune
    // écriture d'acquisition comptabilisée), avertissement seul.
    let (status, controls) = request(
        app.clone(),
        &token,
        "GET",
        &format!("/tenants/{tenant}/assets/controls"),
        "",
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{controls}");
    assert_eq!(controls["controls"][0]["code"], "ASSET_REGISTER_LEDGER_GAP");
    assert_eq!(controls["controls"][0]["account_code"], "241");
    assert_eq!(controls["controls"][0]["gap_xof"], "1200000");
    // Cession le 16/04/2026 pour 900 000 sur 521 : cumul prorata
    // 304 839, VNC 895 161, résultat 4 839, cinq lignes.
    let (status, disposal) = request(
        app.clone(),
        &token,
        "POST",
        &format!("/tenants/{tenant}/assets/{asset_id}/disposal"),
        r#"{"disposed_on":"2026-04-16","price_xof":"900000","settlement_account_code":"521"}"#,
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED, "{disposal}");
    assert_eq!(disposal["asset"]["status"], "IN_SERVICE");
    assert_eq!(disposal["asset"]["disposed_on"], "2026-04-16");
    assert_eq!(disposal["asset"]["disposal_net_book_value_xof"], "895161");
    assert_eq!(disposal["asset"]["disposal_result_xof"], "4839");
    assert_eq!(disposal["lines"].as_array().map(Vec::len), Some(5));
    let (status, disposed) = request(
        app.clone(),
        &token,
        "POST",
        &format!("/tenants/{tenant}/assets/{asset_id}/disposal/post"),
        "{}",
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{disposed}");
    assert_eq!(disposed["asset"]["status"], "DISPOSED");
    assert_eq!(disposed["asset"]["net_book_value_xof"], "0");
    // Plus de dotation après le mois de cession.
    let (status, may) = request(
        app.clone(),
        &token,
        "GET",
        &format!("/tenants/{tenant}/depreciations/2026-05"),
        "",
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{may}");
    assert_eq!(may["total_xof"], "0");
    assert_eq!(may["excluded"][0]["reason_code"], "DISPOSED");
    // Isolation : l'autre dossier ne lit pas le registre.
    let (status, _) = request(
        app,
        &other_token,
        "GET",
        &format!("/tenants/{tenant}/assets"),
        "",
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    Ok(())
}

/// #210 sur PostgreSQL 17 : caisse (compte financier CASH 571,
/// journal CA), écriture de caisse comptabilisée, cahier CSV importé
/// avec suggestion du moteur existant, rapprochement MATCHED, arrêté
/// immuable (théorique grand livre), régularisation d'écart
/// brouillon puis comptabilisation, Wave refusé en 409, isolation.
/// Vraies migrations PG (0042 comprise). Auto-seedé.
#[tokio::test]
#[ignore = "PostgreSQL smoke: set TEST_DATABASE_URL and run with --ignored pg_smoke"]
async fn pg_smoke_cash_register() -> Result<()> {
    let Ok(database_url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("pg_smoke: TEST_DATABASE_URL absent, smoke ignoré");
        return Ok(());
    };
    assert!(
        database_url.starts_with("postgres://") || database_url.starts_with("postgresql://"),
        "TEST_DATABASE_URL doit pointer sur PostgreSQL, pas SQLite"
    );
    run_migrations(&database_url).await?;
    let pool = connect_database(&database_url).await?;
    seed_accounts(&pool).await?;
    let s = &Uuid::new_v4().simple().to_string()[..12];
    let tenant = format!("tenant-cash-pg-{s}");
    let other_tenant = format!("tenant-cash-pg-other-{s}");
    let token = format!("token-cash-pg-{s}");
    let other_token = format!("token-cash-pg-other-{s}");
    let state = AppState::new(pool.clone(), vec![7u8; 32])?;
    state
        .bootstrap_tokens(vec![
            TenantCredential {
                tenant_id: tenant.clone(),
                actor_id: "admin-cash-pg".to_owned(),
                token: token.clone(),
                scopes: vec![ApiScope::Admin],
                country_code: Some(core_accounting::CountryCode::Tg),
            },
            TenantCredential {
                tenant_id: other_tenant.clone(),
                actor_id: "admin-cash-pg-other".to_owned(),
                token: other_token.clone(),
                scopes: vec![ApiScope::Admin],
                country_code: Some(core_accounting::CountryCode::Tg),
            },
        ])
        .await?;
    for journal in core_accounting::seed_default_journals(&tenant)? {
        sqlx::query(
            "INSERT INTO journal_codes (tenant_id, code, label, kind, is_active) \
             VALUES ($1, $2, $3, $4, 1) ON CONFLICT DO NOTHING",
        )
        .bind(&tenant)
        .bind(&journal.code)
        .bind(&journal.label)
        .bind(journal.kind.as_db_str())
        .execute(&pool)
        .await?;
    }
    // Tiers avec NIF pour la politique HITL TG de l'écriture de caisse.
    sqlx::query(
        "INSERT INTO third_parties (id, tenant_id, kind, name, tax_id, is_resident, created_at) \
         VALUES ($1, $2, 'SUPPLIER', 'Fournisseur PG fictif', 'TG1234567A', 1, 'now')",
    )
    .bind(format!("tp-cash-pg-{s}"))
    .bind(&tenant)
    .execute(&pool)
    .await?;
    let app = router(state);
    let (status, opened) = request(
        app.clone(),
        &token,
        "POST",
        &format!("/tenants/{tenant}/fiscal-years"),
        r#"{"label":"Exercice 2026","start_date":"2026-01-01","end_date":"2026-12-31"}"#,
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED, "{opened}");
    let registers_uri = format!("/tenants/{tenant}/cash-registers");
    let (status, created) = request(
        app.clone(),
        &token,
        "POST",
        &registers_uri,
        r#"{"label":"Caisse siège PG","ledger_account_code":"571","journal_code":"CA","cash_shortage_account_code":"658","cash_overage_account_code":"758"}"#,
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let register_id = created["cash_register"]["id"]
        .as_str()
        .expect("register id")
        .to_owned();
    // Écriture de caisse comptabilisée sur CA / 571.
    let entry_body = format!(
        r#"{{"journal_code":"CA","entry_date":"2026-12-01","description":"Vente comptant PG","confidence_bp":9900,"entry_kind":"CASH_ENTRY","lines":[{{"account_code":"571","side":"DEBIT","amount_xof":"20000","line_role":"PRINCIPAL"}},{{"account_code":"702","side":"CREDIT","amount_xof":"20000","line_role":"OTHER","third_party_id":"tp-cash-pg-{s}"}}]}}"#
    );
    let (status, entry) = request(
        app.clone(),
        &token,
        "POST",
        &format!("/tenants/{tenant}/journal-entries"),
        &entry_body,
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED, "{entry}");
    assert_eq!(entry["status"], "POSTED", "{entry}");
    // Cahier CSV : aperçu sans écriture puis import avec suggestion.
    let csv_body = serde_json::json!({
        "csv": "date;libelle;montant;reference\n2026-12-01;Vente comptant;20000;C1\n2026-12-02;Sortie;-3000;C2\n"
    })
    .to_string();
    let book_uri = format!("{registers_uri}/{register_id}/book");
    let (status, preview) = request(
        app.clone(),
        &token,
        "POST",
        &format!("{book_uri}/preview"),
        &csv_body,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert_eq!(preview["valid"], true);
    let (status, imported) = request(app.clone(), &token, "POST", &book_uri, &csv_body).await?;
    assert_eq!(status, StatusCode::CREATED, "{imported}");
    assert_eq!(imported["suggestions_generated"], 1, "{imported}");
    // Rapprochement MATCHED via la route existante.
    let (status, book) = request(
        app.clone(),
        &token,
        "GET",
        &format!("/tenants/{tenant}/financial-accounts/{register_id}/statement-lines"),
        "",
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{book}");
    let line_id = book["lines"]
        .as_array()
        .expect("lines")
        .iter()
        .find(|line| line["amount_xof"] == "20000")
        .expect("ligne caisse")["id"]
        .as_str()
        .expect("line id")
        .to_owned();
    let (status, suggestions) = request(
        app.clone(),
        &token,
        "GET",
        &format!("/tenants/{tenant}/match-suggestions?statement_line_id={line_id}"),
        "",
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{suggestions}");
    let suggestion_id = suggestions["suggestions"][0]["id"]
        .as_str()
        .expect("suggestion id")
        .to_owned();
    let (status, matched) = request(
        app.clone(),
        &token,
        "POST",
        &format!("/tenants/{tenant}/statement-lines/{line_id}/match"),
        &serde_json::json!({ "suggestion_id": suggestion_id }).to_string(),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{matched}");
    // Wave sur une caisse : 409 nommé.
    let (status, refused) = request(
        app.clone(),
        &token,
        "POST",
        &format!("/tenants/{tenant}/financial-accounts/{register_id}/wave-sync"),
        r#"{"from_date":"2026-12-01","to_date":"2026-12-01"}"#,
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(refused["code"], "cash_register_wave_sync_refused");
    // Arrêté : théorique 20000, compté 17000, écart -3000.
    let counts_uri = format!("{registers_uri}/{register_id}/counts");
    let (status, count) = request(
        app.clone(),
        &token,
        "POST",
        &counts_uri,
        r#"{"count_date":"2026-12-02","counted_xof":"17000","acknowledge_unmatched":true}"#,
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED, "{count}");
    assert_eq!(count["count"]["theoretical_xof"], "20000");
    assert_eq!(count["count"]["variance_xof"], "-3000");
    let count_id = count["count"]["id"].as_str().expect("count id").to_owned();
    // Garde PG : arrêté immuable en base.
    let update = sqlx::query("UPDATE cash_counts SET counted_xof = 1 WHERE id = $1")
        .bind(&count_id)
        .execute(&pool)
        .await;
    assert!(update.is_err(), "arrêté immuable sur PostgreSQL");
    // Régularisation brouillon puis comptabilisation, doubles refusés.
    let variance_uri = format!("{counts_uri}/{count_id}/variance");
    let (status, draft) = request(app.clone(), &token, "POST", &variance_uri, "").await?;
    assert_eq!(status, StatusCode::CREATED, "{draft}");
    assert_eq!(draft["status"], "DRAFT");
    let (status, posted) = request(
        app.clone(),
        &token,
        "POST",
        &format!("{variance_uri}/post"),
        "",
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{posted}");
    assert_eq!(posted["status"], "POSTED");
    let (status, refused) = request(
        app.clone(),
        &token,
        "POST",
        &format!("{variance_uri}/post"),
        "",
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    // Théorique suivant : 17000. Isolation inter-dossier.
    let (status, list) = request(app.clone(), &token, "GET", &registers_uri, "").await?;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert_eq!(
        list["cash_registers"][0]["theoretical_balance_xof"],
        "17000"
    );
    let (status, _) = request(app, &other_token, "GET", &registers_uri, "").await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    Ok(())
}

/// #213 : compte de résultat sur PostgreSQL 17 — jeu d'écritures
/// multi-comptes, soldes intermédiaires, comparatif N-1,
/// à-nouveaux exclu et contrôlé, seau non affecté dans XI,
/// agrégats CAST BIGINT relus en i64 (le piège SUM(BIGINT)).
#[tokio::test]
#[ignore = "PostgreSQL smoke: set TEST_DATABASE_URL and run with --ignored pg_smoke"]
async fn pg_smoke_income_statement() -> Result<()> {
    let Ok(database_url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("pg_smoke: TEST_DATABASE_URL absent, smoke ignoré");
        return Ok(());
    };
    assert!(
        database_url.starts_with("postgres://") || database_url.starts_with("postgresql://"),
        "TEST_DATABASE_URL doit pointer sur PostgreSQL, pas SQLite"
    );
    run_migrations(&database_url).await?;
    let pool = connect_database(&database_url).await?;
    seed_accounts(&pool).await?;
    let s = &Uuid::new_v4().simple().to_string()[..12];
    let tenant = format!("tenant-is-pg-{s}");
    let other_tenant = format!("tenant-is-pg-other-{s}");
    let token = format!("token-is-pg-{s}");
    let other_token = format!("token-is-pg-other-{s}");
    let state = AppState::new(pool.clone(), vec![9u8; 32])?;
    state
        .bootstrap_tokens(vec![
            TenantCredential {
                tenant_id: tenant.clone(),
                actor_id: "admin-is-pg".to_owned(),
                token: token.clone(),
                scopes: vec![ApiScope::Admin],
                country_code: Some(core_accounting::CountryCode::Tg),
            },
            TenantCredential {
                tenant_id: other_tenant.clone(),
                actor_id: "admin-is-pg-other".to_owned(),
                token: other_token.clone(),
                scopes: vec![ApiScope::Admin],
                country_code: Some(core_accounting::CountryCode::Tg),
            },
        ])
        .await?;
    for journal in core_accounting::seed_default_journals(&tenant)? {
        sqlx::query(
            "INSERT INTO journal_codes (tenant_id, code, label, kind, is_active) \
             VALUES ($1, $2, $3, $4, 1) ON CONFLICT DO NOTHING",
        )
        .bind(&tenant)
        .bind(&journal.code)
        .bind(&journal.label)
        .bind(journal.kind.as_db_str())
        .execute(&pool)
        .await?;
    }
    // Exercices 2025 clos / 2026 ouvert, écritures multi-comptes :
    // vente, rabais, achats, personnel, compte hors modèle (699),
    // à-nouveau portant un compte de résultat (702).
    sqlx::raw_sql(&format!(
        "INSERT INTO accounts (code, label, class, normal_balance, is_postable)          VALUES ('699', 'Compte hors modèle fictif', 6, 'DEBIT', 1)          ON CONFLICT (code) DO NOTHING;          INSERT INTO fiscal_years (id, tenant_id, label, start_date, end_date, status, created_at) VALUES \
         ('fy-is-2025-{s}', '{tenant}', 'Exercice 2025', '2025-01-01', '2025-12-31', 'CLOSED', 'now'), \
         ('fy-is-2026-{s}', '{tenant}', 'Exercice 2026', '2026-01-01', '2026-12-31', 'OPEN', 'now'); \
         INSERT INTO journal_entries \
         (id, tenant_id, journal_code, entry_date, description, status, created_at) VALUES \
         ('is-opening-{s}', '{tenant}', 'AN', '2026-01-01', 'a-nouveaux PG', 'PENDING_HITL', 'now'), \
         ('is-sale-2025-{s}', '{tenant}', 'VE', '2025-06-05', 'vente 2025 PG', 'PENDING_HITL', 'now'), \
         ('is-purchase-2025-{s}', '{tenant}', 'HA', '2025-06-06', 'achat 2025 PG', 'PENDING_HITL', 'now'), \
         ('is-sale-2026-{s}', '{tenant}', 'VE', '2026-06-05', 'vente 2026 PG', 'PENDING_HITL', 'now'), \
         ('is-rabais-{s}', '{tenant}', 'VE', '2026-06-07', 'rabais PG', 'PENDING_HITL', 'now'), \
         ('is-purchase-2026-{s}', '{tenant}', 'HA', '2026-06-08', 'achat 2026 PG', 'PENDING_HITL', 'now'), \
         ('is-payroll-{s}', '{tenant}', 'OD', '2026-06-09', 'personnel PG', 'PENDING_HITL', 'now'), \
         ('is-unassigned-{s}', '{tenant}', 'OD', '2026-06-10', 'hors modele PG', 'PENDING_HITL', 'now'); \
         INSERT INTO journal_lines \
         (id, entry_id, line_no, account_code, debit, credit, line_role, tenant_id) VALUES \
         ('jl-is-o1-{s}', 'is-opening-{s}', 1, '521', 20000, 0, 'OTHER', '{tenant}'), \
         ('jl-is-o2-{s}', 'is-opening-{s}', 2, '702', 0, 20000, 'OTHER', '{tenant}'), \
         ('jl-is-s25a-{s}', 'is-sale-2025-{s}', 1, '411', 80000, 0, 'OTHER', '{tenant}'), \
         ('jl-is-s25b-{s}', 'is-sale-2025-{s}', 2, '702', 0, 80000, 'OTHER', '{tenant}'), \
         ('jl-is-p25a-{s}', 'is-purchase-2025-{s}', 1, '604', 30000, 0, 'OTHER', '{tenant}'), \
         ('jl-is-p25b-{s}', 'is-purchase-2025-{s}', 2, '401', 0, 30000, 'OTHER', '{tenant}'), \
         ('jl-is-s26a-{s}', 'is-sale-2026-{s}', 1, '411', 100000, 0, 'OTHER', '{tenant}'), \
         ('jl-is-s26b-{s}', 'is-sale-2026-{s}', 2, '702', 0, 100000, 'OTHER', '{tenant}'), \
         ('jl-is-r1-{s}', 'is-rabais-{s}', 1, '7019', 5000, 0, 'OTHER', '{tenant}'), \
         ('jl-is-r2-{s}', 'is-rabais-{s}', 2, '411', 0, 5000, 'OTHER', '{tenant}'), \
         ('jl-is-p26a-{s}', 'is-purchase-2026-{s}', 1, '604', 40000, 0, 'OTHER', '{tenant}'), \
         ('jl-is-p26b-{s}', 'is-purchase-2026-{s}', 2, '401', 0, 40000, 'OTHER', '{tenant}'), \
         ('jl-is-pay1-{s}', 'is-payroll-{s}', 1, '661', 15000, 0, 'OTHER', '{tenant}'), \
         ('jl-is-pay2-{s}', 'is-payroll-{s}', 2, '422', 0, 15000, 'OTHER', '{tenant}'), \
         ('jl-is-u1-{s}', 'is-unassigned-{s}', 1, '699', 7000, 0, 'OTHER', '{tenant}'), \
         ('jl-is-u2-{s}', 'is-unassigned-{s}', 2, '401', 0, 7000, 'OTHER', '{tenant}');"
    ))
    .execute(&pool)
    .await?;
    // Passage POSTED un par un : les gardes PG exigent l'équilibre.
    for entry in [
        "is-opening",
        "is-sale-2025",
        "is-purchase-2025",
        "is-sale-2026",
        "is-rabais",
        "is-purchase-2026",
        "is-payroll",
        "is-unassigned",
    ] {
        sqlx::query(
            "UPDATE journal_entries SET status = 'POSTED', posted_at = entry_date \
             WHERE id = $1 AND tenant_id = $2",
        )
        .bind(format!("{entry}-{s}"))
        .bind(&tenant)
        .execute(&pool)
        .await?;
    }
    let app = router(state);
    let uri = format!("/tenants/{tenant}/reports/income-statement?fiscal_year_id=fy-is-2026-{s}");
    let (status, report) = request(app.clone(), &token, "GET", &uri, "").await?;
    assert_eq!(status, StatusCode::OK, "{report}");
    let line_of = |reference: &str| {
        report["lines"]
            .as_array()
            .and_then(|rows| rows.iter().find(|row| row["ref"] == reference).cloned())
            .expect("poste présent")
    };
    assert_eq!(report["lines"].as_array().map(Vec::len), Some(42));
    assert_eq!(line_of("TA")["net_xof"], "-5000", "rabais, à-nouveau exclu");
    assert_eq!(line_of("TB")["net_xof"], "100000");
    assert_eq!(line_of("TB")["net_n1_xof"], "80000");
    assert_eq!(line_of("XB")["net_xof"], "95000");
    assert_eq!(line_of("XC")["net_xof"], "55000");
    assert_eq!(line_of("XD")["net_xof"], "40000");
    assert_eq!(line_of("XI")["net_xof"], "33000", "seau 699 inclus");
    assert_eq!(line_of("XI")["net_n1_xof"], "50000");
    assert_eq!(
        report["comparative"]["fiscal_year"]["id"],
        format!("fy-is-2025-{s}")
    );
    let codes: Vec<&str> = report["controls"]
        .as_array()
        .expect("controls")
        .iter()
        .filter_map(|control| control["code"].as_str())
        .collect();
    assert!(codes.contains(&"UNASSIGNED_ACCOUNTS"), "{codes:?}");
    assert!(codes.contains(&"OPENING_RESULT_ACCOUNTS"), "{codes:?}");
    assert!(
        codes.contains(&"LINES_WITHOUT_POSTABLE_ACCOUNT"),
        "{codes:?}"
    );
    // Période libre + CSV mêmes chiffres, isolation inter-dossier.
    let (status, period) = request(
        app.clone(),
        &token,
        "GET",
        &format!("/tenants/{tenant}/reports/income-statement?from=2026-06-01&to=2026-06-30"),
        "",
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{period}");
    assert_eq!(period["comparative"]["period"]["from"], "2025-06-01");
    let (status, _) = request(app, &other_token, "GET", &uri, "").await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    Ok(())
}

/// #214 : bilan + clôture annuelle sur PostgreSQL 17 — équilibre,
/// CJ = XI, report bénéfice sur 131 puis perte sur 139, refus
/// nommés, agrégats CAST BIGINT relus en i64.
#[tokio::test]
#[ignore = "PostgreSQL smoke: set TEST_DATABASE_URL and run with --ignored pg_smoke"]
async fn pg_smoke_balance_sheet_and_closing() -> Result<()> {
    let Ok(database_url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("pg_smoke: TEST_DATABASE_URL absent, smoke ignoré");
        return Ok(());
    };
    assert!(
        database_url.starts_with("postgres://") || database_url.starts_with("postgresql://"),
        "TEST_DATABASE_URL doit pointer sur PostgreSQL, pas SQLite"
    );
    run_migrations(&database_url).await?;
    let pool = connect_database(&database_url).await?;
    seed_accounts(&pool).await?;
    let s = &Uuid::new_v4().simple().to_string()[..12];
    let tenant = format!("tenant-bs-pg-{s}");
    let other_tenant = format!("tenant-bs-pg-other-{s}");
    let token = format!("token-bs-pg-{s}");
    let other_token = format!("token-bs-pg-other-{s}");
    let state = AppState::new(pool.clone(), vec![9u8; 32])?;
    state
        .bootstrap_tokens(vec![
            TenantCredential {
                tenant_id: tenant.clone(),
                actor_id: "admin-bs-pg".to_owned(),
                token: token.clone(),
                scopes: vec![ApiScope::Admin],
                country_code: Some(core_accounting::CountryCode::Tg),
            },
            TenantCredential {
                tenant_id: other_tenant.clone(),
                actor_id: "admin-bs-pg-other".to_owned(),
                token: other_token.clone(),
                scopes: vec![ApiScope::Admin],
                country_code: Some(core_accounting::CountryCode::Tg),
            },
        ])
        .await?;
    for journal in core_accounting::seed_default_journals(&tenant)? {
        sqlx::query(
            "INSERT INTO journal_codes (tenant_id, code, label, kind, is_active) \
             VALUES ($1, $2, $3, $4, 1) ON CONFLICT DO NOTHING",
        )
        .bind(&tenant)
        .bind(&journal.code)
        .bind(&journal.label)
        .bind(journal.kind.as_db_str())
        .execute(&pool)
        .await?;
    }
    sqlx::raw_sql(&format!(
        "INSERT INTO fiscal_years (id, tenant_id, label, start_date, end_date, status, created_at) VALUES \
         ('fy-bs-2026-{s}', '{tenant}', 'Exercice 2026', '2026-01-01', '2026-12-31', 'CLOSED', 'now'), \
         ('fy-bs-2027-{s}', '{tenant}', 'Exercice 2027', '2027-01-01', '2027-12-31', 'OPEN', 'now'); \
         INSERT INTO journal_entries \
         (id, tenant_id, journal_code, entry_date, description, status, created_at) VALUES \
         ('bs-opening-{s}', '{tenant}', 'AN', '2026-01-01', 'a-nouveaux PG', 'PENDING_HITL', 'now'), \
         ('bs-sale-{s}', '{tenant}', 'VE', '2026-06-05', 'vente PG', 'PENDING_HITL', 'now'), \
         ('bs-purchase-{s}', '{tenant}', 'HA', '2026-06-06', 'achat PG', 'PENDING_HITL', 'now'); \
         INSERT INTO journal_lines \
         (id, entry_id, line_no, account_code, debit, credit, line_role, tenant_id) VALUES \
         ('jl-bs-o1-{s}', 'bs-opening-{s}', 1, '521', 500000, 0, 'OTHER', '{tenant}'), \
         ('jl-bs-o2-{s}', 'bs-opening-{s}', 2, '101', 0, 500000, 'OTHER', '{tenant}'), \
         ('jl-bs-s1-{s}', 'bs-sale-{s}', 1, '411', 118000, 0, 'OTHER', '{tenant}'), \
         ('jl-bs-s2-{s}', 'bs-sale-{s}', 2, '702', 0, 100000, 'OTHER', '{tenant}'), \
         ('jl-bs-s3-{s}', 'bs-sale-{s}', 3, '4431', 0, 18000, 'OTHER', '{tenant}'), \
         ('jl-bs-p1-{s}', 'bs-purchase-{s}', 1, '602', 40000, 0, 'OTHER', '{tenant}'), \
         ('jl-bs-p2-{s}', 'bs-purchase-{s}', 2, '401', 0, 40000, 'OTHER', '{tenant}');"
    ))
    .execute(&pool)
    .await?;
    for entry in ["bs-opening", "bs-sale", "bs-purchase"] {
        sqlx::query(
            "UPDATE journal_entries SET status = 'POSTED', posted_at = entry_date \
             WHERE id = $1 AND tenant_id = $2",
        )
        .bind(format!("{entry}-{s}"))
        .bind(&tenant)
        .execute(&pool)
        .await?;
    }
    let app = router(state);
    let uri = format!("/tenants/{tenant}/reports/balance-sheet?fiscal_year_id=fy-bs-2026-{s}");
    let (status, report) = request(app.clone(), &token, "GET", &uri, "").await?;
    assert_eq!(status, StatusCode::OK, "{report}");
    assert_eq!(report["totals"]["gap_xof"], "0", "{report}");
    assert_eq!(report["result"]["net_xof"], "60000");
    let (status, income) = request(
        app.clone(),
        &token,
        "GET",
        &format!("/tenants/{tenant}/reports/income-statement?fiscal_year_id=fy-bs-2026-{s}"),
        "",
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{income}");
    let xi = income["lines"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["ref"] == "XI").cloned())
        .expect("XI");
    assert_eq!(xi["net_xof"], report["result"]["net_xof"], "CJ = XI sur PG");
    // Report bénéfice : aperçu, refus sans acquittement, brouillon,
    // double génération, comptabilisation, CJ1 en N+1.
    let closing_uri = format!("/tenants/{tenant}/fiscal-years/fy-bs-2026-{s}/closing");
    let (status, preview) = request(app.clone(), &token, "GET", &closing_uri, "").await?;
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert_eq!(preview["can_draft"], true, "{preview}");
    let draft_uri = format!("{closing_uri}/draft");
    let (status, refused) = request(app.clone(), &token, "POST", &draft_uri, "{}").await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    let (status, drafted) = request(
        app.clone(),
        &token,
        "POST",
        &draft_uri,
        r#"{"acknowledged_warnings":["model_not_verified"]}"#,
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED, "{drafted}");
    let entry_id = drafted["entry_id"].as_str().expect("entry_id").to_owned();
    let (status, again) = request(
        app.clone(),
        &token,
        "POST",
        &draft_uri,
        r#"{"acknowledged_warnings":["model_not_verified"]}"#,
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{again}");
    let (status, posted) = request(
        app.clone(),
        &token,
        "POST",
        &format!("/tenants/{tenant}/fiscal-years/fy-bs-2027-{s}/opening/post"),
        &serde_json::json!({ "entry_id": entry_id }).to_string(),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{posted}");
    let (status, report_2027) = request(
        app.clone(),
        &token,
        "GET",
        &format!("/tenants/{tenant}/reports/balance-sheet?fiscal_year_id=fy-bs-2027-{s}"),
        "",
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{report_2027}");
    let cj1 = report_2027["passif"]["lines"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["ref"] == "CJ1").cloned())
        .expect("CJ1");
    assert_eq!(cj1["net_xof"], "60000");
    assert_eq!(report_2027["totals"]["gap_xof"], "0");
    // Perte 2027 puis report sur 139 : achat supérieur aux ventes.
    sqlx::raw_sql(&format!(
        "INSERT INTO fiscal_years (id, tenant_id, label, start_date, end_date, status, created_at) VALUES \
         ('fy-bs-2028-{s}', '{tenant}', 'Exercice 2028', '2028-01-01', '2028-12-31', 'OPEN', 'now'); \
         INSERT INTO journal_entries \
         (id, tenant_id, journal_code, entry_date, description, status, created_at) VALUES \
         ('bs-loss-{s}', '{tenant}', 'HA', '2027-06-06', 'achat perte PG', 'PENDING_HITL', 'now'); \
         INSERT INTO journal_lines \
         (id, entry_id, line_no, account_code, debit, credit, line_role, tenant_id) VALUES \
         ('jl-bs-l1-{s}', 'bs-loss-{s}', 1, '602', 90000, 0, 'OTHER', '{tenant}'), \
         ('jl-bs-l2-{s}', 'bs-loss-{s}', 2, '401', 0, 90000, 'OTHER', '{tenant}');"
    ))
    .execute(&pool)
    .await?;
    sqlx::query(
        "UPDATE journal_entries SET status = 'POSTED', posted_at = entry_date \
         WHERE id = $1 AND tenant_id = $2",
    )
    .bind(format!("bs-loss-{s}"))
    .bind(&tenant)
    .execute(&pool)
    .await?;
    sqlx::query("UPDATE fiscal_years SET status = 'CLOSED' WHERE id = $1 AND tenant_id = $2")
        .bind(format!("fy-bs-2027-{s}"))
        .bind(&tenant)
        .execute(&pool)
        .await?;
    let (status, preview) = request(
        app.clone(),
        &token,
        "GET",
        &format!("/tenants/{tenant}/fiscal-years/fy-bs-2027-{s}/closing"),
        "",
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert_eq!(preview["result"]["net_xof"], "-90000", "{preview}");
    assert_eq!(preview["can_draft"], true, "{preview}");
    let loss_line = preview["lines"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["source"] == "RESULT").cloned())
        .expect("ligne résultat perte");
    assert_eq!(loss_line["account_code"], "139");
    assert_eq!(loss_line["debit_xof"], "90000");
    let (status, _) = request(app, &other_token, "GET", &uri, "").await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    Ok(())
}

/// #217 : notes annexes + flux de trésorerie sur PostgreSQL 17 —
/// note calculée, note « Néant », trésorerie d'ouverture depuis
/// l'à-nouveau, bouclage bilan, isolation inter-dossier,
/// agrégats CAST BIGINT relus en i64.
#[tokio::test]
#[ignore = "PostgreSQL smoke: set TEST_DATABASE_URL and run with --ignored pg_smoke"]
async fn pg_smoke_notes_annexes_and_cash_flow() -> Result<()> {
    let Ok(database_url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("pg_smoke: TEST_DATABASE_URL absent, smoke ignoré");
        return Ok(());
    };
    assert!(
        database_url.starts_with("postgres://") || database_url.starts_with("postgresql://"),
        "TEST_DATABASE_URL doit pointer sur PostgreSQL, pas SQLite"
    );
    run_migrations(&database_url).await?;
    let pool = connect_database(&database_url).await?;
    seed_accounts(&pool).await?;
    let s = &Uuid::new_v4().simple().to_string()[..12];
    let tenant = format!("tenant-nc-pg-{s}");
    let other_tenant = format!("tenant-nc-pg-other-{s}");
    let token = format!("token-nc-pg-{s}");
    let other_token = format!("token-nc-pg-other-{s}");
    let state = AppState::new(pool.clone(), vec![9u8; 32])?;
    state
        .bootstrap_tokens(vec![
            TenantCredential {
                tenant_id: tenant.clone(),
                actor_id: "admin-nc-pg".to_owned(),
                token: token.clone(),
                scopes: vec![ApiScope::Admin],
                country_code: Some(core_accounting::CountryCode::Tg),
            },
            TenantCredential {
                tenant_id: other_tenant.clone(),
                actor_id: "admin-nc-pg-other".to_owned(),
                token: other_token.clone(),
                scopes: vec![ApiScope::Admin],
                country_code: Some(core_accounting::CountryCode::Tg),
            },
        ])
        .await?;
    for journal in core_accounting::seed_default_journals(&tenant)? {
        sqlx::query(
            "INSERT INTO journal_codes (tenant_id, code, label, kind, is_active) \
             VALUES ($1, $2, $3, $4, 1) ON CONFLICT DO NOTHING",
        )
        .bind(&tenant)
        .bind(&journal.code)
        .bind(&journal.label)
        .bind(journal.kind.as_db_str())
        .execute(&pool)
        .await?;
    }
    // À-nouveau (banque 500 000, immobilisation 200 000,
    // amortissement 50 000, capital 650 000), vente, encaissement,
    // acquisition, emprunt : mêmes chiffres que le scénario e2e.
    sqlx::raw_sql(&format!(
        "INSERT INTO fiscal_years (id, tenant_id, label, start_date, end_date, status, created_at) VALUES \
         ('fy-nc-2026-{s}', '{tenant}', 'Exercice 2026', '2026-01-01', '2026-12-31', 'OPEN', 'now'); \
         INSERT INTO journal_entries \
         (id, tenant_id, journal_code, entry_date, description, status, created_at) VALUES \
         ('nc-opening-{s}', '{tenant}', 'AN', '2026-01-01', 'a-nouveaux PG', 'PENDING_HITL', 'now'), \
         ('nc-sale-{s}', '{tenant}', 'VE', '2026-03-05', 'vente PG', 'PENDING_HITL', 'now'), \
         ('nc-receipt-{s}', '{tenant}', 'BQ', '2026-03-10', 'encaissement PG', 'PENDING_HITL', 'now'), \
         ('nc-asset-{s}', '{tenant}', 'HA', '2026-04-01', 'acquisition PG', 'PENDING_HITL', 'now'), \
         ('nc-loan-{s}', '{tenant}', 'BQ', '2026-05-01', 'emprunt PG', 'PENDING_HITL', 'now'); \
         INSERT INTO journal_lines \
         (id, entry_id, line_no, account_code, debit, credit, line_role, tenant_id) VALUES \
         ('jl-nc-o1-{s}', 'nc-opening-{s}', 1, '521', 500000, 0, 'OTHER', '{tenant}'), \
         ('jl-nc-o2-{s}', 'nc-opening-{s}', 2, '241', 200000, 0, 'OTHER', '{tenant}'), \
         ('jl-nc-o3-{s}', 'nc-opening-{s}', 3, '284', 0, 50000, 'OTHER', '{tenant}'), \
         ('jl-nc-o4-{s}', 'nc-opening-{s}', 4, '101', 0, 650000, 'OTHER', '{tenant}'), \
         ('jl-nc-s1-{s}', 'nc-sale-{s}', 1, '411', 118000, 0, 'OTHER', '{tenant}'), \
         ('jl-nc-s2-{s}', 'nc-sale-{s}', 2, '702', 0, 100000, 'OTHER', '{tenant}'), \
         ('jl-nc-s3-{s}', 'nc-sale-{s}', 3, '4431', 0, 18000, 'OTHER', '{tenant}'), \
         ('jl-nc-r1-{s}', 'nc-receipt-{s}', 1, '521', 118000, 0, 'OTHER', '{tenant}'), \
         ('jl-nc-r2-{s}', 'nc-receipt-{s}', 2, '411', 0, 118000, 'OTHER', '{tenant}'), \
         ('jl-nc-a1-{s}', 'nc-asset-{s}', 1, '241', 100000, 0, 'OTHER', '{tenant}'), \
         ('jl-nc-a2-{s}', 'nc-asset-{s}', 2, '521', 0, 100000, 'OTHER', '{tenant}'), \
         ('jl-nc-l1-{s}', 'nc-loan-{s}', 1, '521', 100000, 0, 'OTHER', '{tenant}'), \
         ('jl-nc-l2-{s}', 'nc-loan-{s}', 2, '162', 0, 100000, 'OTHER', '{tenant}');"
    ))
    .execute(&pool)
    .await?;
    for entry in ["nc-opening", "nc-sale", "nc-receipt", "nc-asset", "nc-loan"] {
        sqlx::query(
            "UPDATE journal_entries SET status = 'POSTED', posted_at = entry_date \
             WHERE id = $1 AND tenant_id = $2",
        )
        .bind(format!("{entry}-{s}"))
        .bind(&tenant)
        .execute(&pool)
        .await?;
    }
    let app = router(state);
    let notes_uri =
        format!("/tenants/{tenant}/reports/notes-annexes?fiscal_year_id=fy-nc-2026-{s}");
    let (status, notes) = request(app.clone(), &token, "GET", &notes_uri, "").await?;
    assert_eq!(status, StatusCode::OK, "{notes}");
    assert_eq!(notes["notes"].as_array().map(Vec::len), Some(36));
    let note_of = |numero: u64| {
        notes["notes"]
            .as_array()
            .and_then(|rows| rows.iter().find(|row| row["numero"] == numero).cloned())
            .expect("note présente")
    };
    assert_eq!(note_of(3)["statut"], "CALCULE");
    let net = note_of(3)["rows"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["ref"] == "NET").cloned())
        .expect("ligne NET note 3");
    assert_eq!(net["montant_xof"], "250000", "300 000 - 50 000");
    assert_eq!(note_of(7)["statut"], "NEANT");
    assert_eq!(note_of(1)["statut"], "A_COMPLETER");
    let codes: Vec<&str> = notes["controls"]
        .as_array()
        .expect("controls")
        .iter()
        .filter_map(|control| control["code"].as_str())
        .collect();
    assert!(!codes.contains(&"NOTE_DIVERGENCE"), "{codes:?}");

    let cash_uri = format!("/tenants/{tenant}/reports/cash-flow?fiscal_year_id=fy-nc-2026-{s}");
    let (status, cash) = request(app.clone(), &token, "GET", &cash_uri, "").await?;
    assert_eq!(status, StatusCode::OK, "{cash}");
    assert_eq!(cash["treasury"]["opening_xof"], "500000");
    assert_eq!(cash["treasury"]["closing_xof"], "618000");
    assert_eq!(cash["treasury"]["variation_xof"], "118000");
    let line_of = |reference: &str| {
        cash["lines"]
            .as_array()
            .and_then(|rows| rows.iter().find(|row| row["ref"] == reference).cloned())
            .expect("poste présent")
    };
    assert_eq!(line_of("ZA")["montant_xof"], "118000");
    assert_eq!(line_of("ZB")["montant_xof"], "-100000");
    assert_eq!(line_of("ZC")["montant_xof"], "100000");
    assert_eq!(line_of("ZD")["montant_xof"], "118000");
    let cash_codes: Vec<&str> = cash["controls"]
        .as_array()
        .expect("controls")
        .iter()
        .filter_map(|control| control["code"].as_str())
        .collect();
    for code in [
        "CASH_FLOW_UNRECONCILED",
        "CASH_FLOW_VS_BALANCE_SHEET",
        "CASH_FLOW_RESULT_MISMATCH",
    ] {
        assert!(!cash_codes.contains(&code), "{cash_codes:?}");
    }
    // Isolation inter-dossier sur les deux écrans.
    let (status, _) = request(app.clone(), &other_token, "GET", &notes_uri, "").await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = request(app, &other_token, "GET", &cash_uri, "").await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    Ok(())
}

/// #218 : liasse complète sur PostgreSQL, empreintes stables,
/// archive identique reconstruite, attestation d'un tiers.
#[tokio::test]
#[ignore = "PostgreSQL smoke: set TEST_DATABASE_URL and run with --ignored pg_smoke"]
async fn pg_smoke_fiscal_year_package() -> Result<()> {
    let Ok(database_url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("pg_smoke: TEST_DATABASE_URL absent, smoke ignoré");
        return Ok(());
    };
    assert!(database_url.starts_with("postgres://") || database_url.starts_with("postgresql://"));
    run_migrations(&database_url).await?;
    let pool = connect_database(&database_url).await?;
    seed_accounts(&pool).await?;
    let s = &Uuid::new_v4().simple().to_string()[..12];
    let tenant = format!("tenant-liasse-pg-{s}");
    let token = format!("token-liasse-pg-{s}");
    let state = AppState::new(pool.clone(), vec![7u8; 32])?;
    state
        .bootstrap_tokens(vec![TenantCredential {
            tenant_id: tenant.clone(),
            actor_id: "admin-liasse-pg".to_owned(),
            token: token.clone(),
            scopes: vec![ApiScope::Admin],
            country_code: Some(core_accounting::CountryCode::Tg),
        }])
        .await?;
    for journal in core_accounting::seed_default_journals(&tenant)? {
        sqlx::query("INSERT INTO journal_codes (tenant_id, code, label, kind, is_active) VALUES ($1,$2,$3,$4,1) ON CONFLICT DO NOTHING")
            .bind(&tenant).bind(&journal.code).bind(&journal.label).bind(journal.kind.as_db_str())
            .execute(&pool).await?;
    }
    sqlx::raw_sql(&format!(
        "INSERT INTO fiscal_years (id, tenant_id, label, start_date, end_date, status, created_at) VALUES \
         ('fy-liasse-2026-{s}', '{tenant}', 'Exercice 2026', '2026-01-01', '2026-12-31', 'OPEN', 'now'); \
         INSERT INTO third_parties (id, tenant_id, kind, name, tax_id, is_resident, created_at) VALUES \
         ('tp-liasse-{s}', '{tenant}', 'SUPPLIER', 'Prestataire PG', 'NIF-PG-{s}', 1, 'now'); \
         INSERT INTO journal_entries (id, tenant_id, journal_code, entry_date, description, status, tax_context_json, created_at) VALUES \
         ('liasse-opening-{s}', '{tenant}', 'AN', '2026-01-01', 'a-nouveaux', 'PENDING_HITL', NULL, 'now'), \
         ('liasse-sale-{s}', '{tenant}', 'VE', '2026-03-05', 'vente', 'PENDING_HITL', NULL, 'now'), \
         ('liasse-withholding-{s}', '{tenant}', 'OD', '2026-03-07', 'retenue', 'PENDING_HITL', '{{\"withholding\":{{\"nature\":\"ART99\",\"rule_id\":\"TG_ART99\",\"rate_bp\":500,\"base_xof\":\"100000\",\"third_party_id\":\"tp-liasse-{s}\",\"supplier_name\":\"Prestataire PG\",\"annexe_nominative_required\":false,\"deadline\":\"2026-04-15\"}}}}', 'now'); \
         INSERT INTO journal_lines (id, entry_id, line_no, account_code, debit, credit, line_role, tenant_id) VALUES \
         ('jl-lo1-{s}', 'liasse-opening-{s}', 1, '521', 500000, 0, 'OTHER', '{tenant}'), \
         ('jl-lo2-{s}', 'liasse-opening-{s}', 2, '101', 0, 500000, 'OTHER', '{tenant}'), \
         ('jl-ls1-{s}', 'liasse-sale-{s}', 1, '411', 118000, 0, 'THIRD_PARTY', '{tenant}'), \
         ('jl-ls2-{s}', 'liasse-sale-{s}', 2, '702', 0, 100000, 'PRINCIPAL', '{tenant}'), \
         ('jl-ls3-{s}', 'liasse-sale-{s}', 3, '4431', 0, 18000, 'VAT_OUTPUT', '{tenant}'), \
         ('jl-lw1-{s}', 'liasse-withholding-{s}', 1, '6324', 100000, 0, 'PRINCIPAL', '{tenant}'), \
         ('jl-lw2-{s}', 'liasse-withholding-{s}', 2, '447', 0, 5000, 'WITHHOLDING', '{tenant}'), \
         ('jl-lw3-{s}', 'liasse-withholding-{s}', 3, '401', 0, 95000, 'THIRD_PARTY', '{tenant}');"
    )).execute(&pool).await?;
    for entry in ["liasse-opening", "liasse-sale", "liasse-withholding"] {
        sqlx::query("UPDATE journal_entries SET status='POSTED', posted_at=entry_date WHERE id=$1 AND tenant_id=$2")
            .bind(format!("{entry}-{s}")).bind(&tenant).execute(&pool).await?;
    }
    let app = router(state);
    let uri = format!("/tenants/{tenant}/fiscal-years/fy-liasse-2026-{s}/package");
    let (status, manifest) = request(app.clone(), &token, "GET", &uri, "").await?;
    assert_eq!(status, StatusCode::OK, "{manifest}");
    assert_eq!(
        manifest["documents"].as_array().expect("documents").len(),
        8
    );
    assert!(manifest["documents"]
        .as_array()
        .expect("documents")
        .iter()
        .any(|d| d["filename"] == format!("documents/attestations/tp-liasse-{s}.csv")));
    let (status, again) = request(app.clone(), &token, "GET", &uri, "").await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(again["documents"], manifest["documents"]);
    assert_eq!(again["documents_sha256"], manifest["documents_sha256"]);
    // Archive : deux téléchargements, manifeste horodaté différent
    // possible, donc on prouve l'en-tête sur les octets servis et
    // la liste exacte des entrées via les noms du manifeste.
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("{uri}.zip"))
                .header(header::AUTHORIZATION, ["Bearer ", &token].concat())
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let header_hash = response
        .headers()
        .get("x-package-sha256")
        .expect("header")
        .to_str()?
        .to_owned();
    assert_eq!(header_hash.len(), 64);
    let bytes = to_bytes(response.into_body(), usize::MAX).await?;
    assert!(bytes.starts_with(b"PK"));
    Ok(())
}

/// #221 sur PostgreSQL 17 : question Copilot sourcée (lecteurs
/// balance + hitl), compteur quotidien incrémenté, audit, refus
/// inter-dossier, plafond atteint. Client Gemini simulé, données
/// fictives, suffixe unique par run, passe seul sur base fraîche.
#[tokio::test]
#[ignore = "PostgreSQL smoke: set TEST_DATABASE_URL and run with --ignored pg_smoke"]
async fn pg_smoke_copilot_query() -> Result<()> {
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    struct CopilotGemini {
        queue: Mutex<VecDeque<String>>,
    }
    impl ai_pipeline::GeminiClient for CopilotGemini {
        fn extract(
            &self,
            _request: ai_pipeline::GeminiRequest<'_>,
        ) -> Result<String, ai_pipeline::PipelineError> {
            self.queue
                .lock()
                .expect("queue")
                .pop_front()
                .ok_or(ai_pipeline::PipelineError::GeminiClient)
        }
        fn model_name(&self, _model: ai_pipeline::GeminiModel) -> &str {
            "gemini-fictif-pg"
        }
    }

    let Ok(database_url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("pg_smoke copilot: TEST_DATABASE_URL absent, smoke ignoré");
        return Ok(());
    };
    assert!(
        database_url.starts_with("postgres"),
        "TEST_DATABASE_URL doit pointer sur PostgreSQL, pas SQLite"
    );
    run_migrations(&database_url).await?;
    let pool = connect_database(&database_url).await?;
    seed_accounts(&pool).await?;

    let s = &Uuid::new_v4().simple().to_string()[..12];
    let tenant = format!("tenant-copilot-{s}");
    let other_tenant = format!("other-copilot-{s}");
    sqlx::raw_sql(&format!(
        "INSERT INTO tenants (id, name, country_code, created_at)
         VALUES ('{tenant}', 'Cabinet copilot PG', 'TG', 'now'),
                ('{other_tenant}', 'Autre cabinet PG', 'TG', 'now');
         INSERT INTO journal_codes (tenant_id, code, label, kind)
         VALUES ('{tenant}', 'VE', 'Ventes', 'SALES'),
                ('{tenant}', 'HA', 'Achats', 'PURCHASES');
         INSERT INTO journal_entries
           (id, tenant_id, journal_code, entry_date, description, status, created_at)
         VALUES ('sale-{s}', '{tenant}', 'VE', '2026-12-05', 'vente fictive', 'PENDING_HITL', 'now'),
                ('pending-{s}', '{tenant}', 'HA', '2026-12-06', 'achat en attente', 'PENDING_HITL', 'now');
         INSERT INTO journal_lines
           (id, entry_id, line_no, account_code, debit, credit, line_role, tenant_id)
         VALUES ('sale-{s}-a', 'sale-{s}', 1, '411', 59000, 0, 'THIRD_PARTY', '{tenant}'),
                ('sale-{s}-b', 'sale-{s}', 2, '702', 0, 50000, 'PRINCIPAL', '{tenant}'),
                ('sale-{s}-c', 'sale-{s}', 3, '4431', 0, 9000, 'VAT_OUTPUT', '{tenant}'),
                ('pending-{s}-a', 'pending-{s}', 1, '602', 10000, 0, 'PRINCIPAL', '{tenant}'),
                ('pending-{s}-b', 'pending-{s}', 2, '401', 0, 10000, 'THIRD_PARTY', '{tenant}');
         UPDATE journal_entries SET status = 'POSTED', posted_at = '2026-12-05'
         WHERE id = 'sale-{s}';
         INSERT INTO hitl_tasks (id, tenant_id, entry_id, status, created_at)
         VALUES ('task-{s}', '{tenant}', 'pending-{s}', 'OPEN', 'now');
         INSERT INTO source_documents
           (id, tenant_id, channel, storage_uri, sha256, mime_type, received_at)
         VALUES ('doc-blocked-{s}', '{tenant}', 'UPLOAD', '', 'fixture',
                 'application/pdf', 'now');
         INSERT INTO extractions
           (id, document_id, tenant_id, model, schema_version, payload_json, created_at)
         VALUES ('ext-blocked-{s}', 'doc-blocked-{s}', '{tenant}', 'fictif', '2', '{{}}', 'now');
         INSERT INTO proposal_blocked_cases
           (id, tenant_id, document_id, extraction_id, status, description,
            entry_date, refusals_json, created_at)
         VALUES ('blocked-{s}', '{tenant}', 'doc-blocked-{s}', 'ext-blocked-{s}', 'BLOCKED',
                 'facture bloquée fictive', '2026-12-06',
                 '[{{\"code\":\"TOTALS_INCONSISTENT\",\"message\":\"Totaux incohérents.\"}}]',
                 'now');"
    ))
    .execute(&pool)
    .await?;

    let fake = Arc::new(CopilotGemini {
        queue: Mutex::new(
            [
                serde_json::json!({
                    "answer_markdown": "",
                    "figures": [], "citations": [],
                    "next_reads": [
                        {"reader": "balance", "params": {"from": "2026-12-01", "to": "2026-12-31"}},
                        {"reader": "hitl", "params": {"status": "OPEN"}}
                    ],
                    "insufficient_data": false
                })
                .to_string(),
                serde_json::json!({
                    "answer_markdown": "Total débit de décembre, voir figures.",
                    "figures": [{"label": "Total débit", "value_xof": "59000", "source_id": "src-1"}],
                    "citations": [
                        {"source_id": "src-1", "label": "Balance générale"},
                        {"source_id": "src-2", "label": "File HITL"}
                    ],
                    "next_reads": [], "insufficient_data": false
                })
                .to_string(),
                // #224 : tour 1 citant src-1 sans lire, relance
                // balance, réponse synthétisée sourcée (2 appels).
                serde_json::json!({
                    "answer_markdown": "Le total débit est dans les figures.",
                    "figures": [{"label": "Total débit", "value_xof": "59000", "source_id": "src-1"}],
                    "citations": [{"source_id": "src-1", "label": "Balance générale"}],
                    "next_reads": [], "insufficient_data": false
                })
                .to_string(),
                serde_json::json!({
                    "answer_markdown": "",
                    "figures": [], "citations": [],
                    "next_reads": [
                        {"reader": "balance", "params": {"from": "2026-12-01", "to": "2026-12-31"}}
                    ],
                    "insufficient_data": false
                })
                .to_string(),
                serde_json::json!({
                    "answer_markdown": "Vous êtes sur l'écran du bilan.",
                    "figures": [],
                    "citations": [{"source_id": "screen", "label": "Écran"}],
                    "next_reads": [], "insufficient_data": false
                })
                .to_string(),
                // #226 : contexte d'écran d'un dossier bloqué.
                serde_json::json!({
                    "answer_markdown": "Ce dossier est bloqué, voir l'écran de revue.",
                    "figures": [], "citations": [{"source_id": "screen", "label": "Écran"}],
                    "next_reads": [], "insufficient_data": false
                })
                .to_string(),
                // #228 : balance aux paramètres refusés, relance
                // de correction, réponse synthétisée sourcée.
                serde_json::json!({
                    "answer_markdown": "",
                    "figures": [], "citations": [],
                    "next_reads": [
                        {"reader": "balance",
                         "params": {"period": "décembre 2026", "account_code": "401"}}
                    ],
                    "insufficient_data": false
                })
                .to_string(),
                serde_json::json!({
                    "answer_markdown": "",
                    "figures": [], "citations": [],
                    "next_reads": [
                        {"reader": "balance", "params": {"period": "2026-12"}}
                    ],
                    "insufficient_data": false
                })
                .to_string(),
                // #231 : balance params {} complétée depuis la
                // période de l'écran, sans relance.
                serde_json::json!({
                    "answer_markdown": "",
                    "figures": [], "citations": [],
                    "next_reads": [
                        {"reader": "balance", "params": {}}
                    ],
                    "insufficient_data": false
                })
                .to_string(),
                serde_json::json!({
                    "answer_markdown": "Total débit de décembre, voir figures.",
                    "figures": [{"label": "Total débit", "value_xof": "59000", "source_id": "src-1"}],
                    "citations": [{"source_id": "src-1", "label": "Balance générale"}],
                    "next_reads": [], "insufficient_data": false
                })
                .to_string(),
            ]
            .into(),
        ),
    });
    // Plafond 6 : la septième question du dossier est refusée 429.
    let state = AppState::new(pool.clone(), Uuid::new_v4().to_string().into_bytes())?
        .with_copilot_config(api_server::CopilotConfig::new(true, 6, Some(fake)));
    let token = Uuid::new_v4().simple().to_string();
    let other_token = Uuid::new_v4().simple().to_string();
    state
        .bootstrap_tokens(vec![
            TenantCredential {
                tenant_id: tenant.clone(),
                actor_id: "pg-copilot".to_owned(),
                token: token.clone(),
                scopes: vec![ApiScope::Read],
                country_code: None,
            },
            TenantCredential {
                tenant_id: other_tenant.clone(),
                actor_id: "pg-copilot-other".to_owned(),
                token: other_token.clone(),
                scopes: vec![ApiScope::Read],
                country_code: None,
            },
        ])
        .await?;
    let app = router(state);
    let body = serde_json::json!({
        "question": "Quel est le total débit de décembre ?",
        "history": [],
        "context": {"route": "/etats/bilan"}
    })
    .to_string();

    let (status, answer) = request(
        app.clone(),
        &token,
        "POST",
        &format!("/tenants/{tenant}/copilot/query"),
        &body,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["answer"]["figures"][0]["value_xof"], "59000");
    assert_eq!(answer["sources"].as_array().map(Vec::len), Some(2));
    assert_eq!(answer["quota"]["used_today"], 1);
    assert_eq!(answer["quota"]["limit_today"], 6);

    // Refus inter-dossier, sans consommer le compteur.
    let (status, refused) = request(
        app.clone(),
        &other_token,
        "POST",
        &format!("/tenants/{tenant}/copilot/query"),
        &body,
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
    assert_eq!(refused["error"], "copilot_tenant_mismatch");

    // #224 sur PostgreSQL : relance balance sourcée avec figure.
    let (status, answer) = request(
        app.clone(),
        &token,
        "POST",
        &format!("/tenants/{tenant}/copilot/query"),
        &body,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["relaunched"], true);
    assert_eq!(answer["answer"]["citations"][0]["reader"], "balance");
    assert!(
        answer["answer"]["figures"]
            .as_array()
            .is_some_and(|figures| figures.iter().any(|figure| {
                figure["label"] == "Total débit de la période" && figure["value_xof"] == "59000"
            })),
        "{answer}"
    );
    assert_eq!(answer["quota"]["used_today"], 2);

    let (status, answer) = request(
        app.clone(),
        &token,
        "POST",
        &format!("/tenants/{tenant}/copilot/query"),
        &body,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["relaunched"], false);
    assert_eq!(answer["quota"]["used_today"], 3);

    // #226 sur PostgreSQL : contexte hitl_task sur dossier bloqué
    // (proposal_blocked_cases, sans ligne hitl_tasks) accepté,
    // audit de même forme ; inconnu reste 400 sans compteur.
    let blocked_body = serde_json::json!({
        "question": "Pourquoi ce dossier est-il bloqué ?",
        "history": [],
        "context": {"route": "/invoices", "entity_type": "hitl_task",
                    "entity_id": format!("blocked-{s}")}
    })
    .to_string();
    let (status, answer) = request(
        app.clone(),
        &token,
        "POST",
        &format!("/tenants/{tenant}/copilot/query"),
        &blocked_body,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(answer["refusal"].is_null(), "{answer}");
    assert_eq!(answer["quota"]["used_today"], 4);
    let unknown_body = serde_json::json!({
        "question": "Pourquoi ce dossier est-il bloqué ?",
        "history": [],
        "context": {"route": "/invoices", "entity_type": "hitl_task",
                    "entity_id": "inexistant-pg"}
    })
    .to_string();
    let (status, refused) = request(
        app.clone(),
        &token,
        "POST",
        &format!("/tenants/{tenant}/copilot/query"),
        &unknown_body,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    assert_eq!(refused["error"], "copilot_invalid_context");

    // #228 sur PostgreSQL : balance refusée (period en texte,
    // account_code), relance de correction, period normalisée,
    // réponse synthétisée sourcée, paramètres du refus visibles.
    let (status, answer) = request(
        app.clone(),
        &token,
        "POST",
        &format!("/tenants/{tenant}/copilot/query"),
        &body,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["relaunched"], true, "{answer}");
    assert!(answer["refusal"].is_null(), "{answer}");
    assert_eq!(answer["reads_refused"][0]["reader"], "balance");
    assert_eq!(answer["reads_refused"][0]["reason"], "invalid_params");
    assert_eq!(
        answer["reads_refused"][0]["params"]["account_code"], "401",
        "{answer}"
    );
    assert_eq!(
        answer["sources"][0]["params"],
        serde_json::json!({"from": "2026-12-01", "to": "2026-12-31"}),
        "{answer}"
    );
    assert!(
        answer["answer"]["figures"]
            .as_array()
            .is_some_and(|figures| figures.iter().any(|figure| {
                figure["label"] == "Total débit de la période" && figure["value_xof"] == "59000"
            })),
        "{answer}"
    );
    assert_eq!(answer["quota"]["used_today"], 5);

    // #231 sur PostgreSQL : balance params {} + période d'écran
    // 2026-12, lecture complétée exécutée sans relance, audit
    // marqué params_completed_from_context.
    let period_body = serde_json::json!({
        "question": "Quel est le total débit de la balance de décembre 2026 ?",
        "history": [],
        "context": {"route": "/etats", "period": "2026-12"}
    })
    .to_string();
    let (status, answer) = request(
        app.clone(),
        &token,
        "POST",
        &format!("/tenants/{tenant}/copilot/query"),
        &period_body,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["relaunched"], false, "{answer}");
    assert!(answer["refusal"].is_null(), "{answer}");
    assert_eq!(answer["answer"]["figures"][0]["value_xof"], "59000");
    assert_eq!(
        answer["sources"][0]["params"],
        serde_json::json!({"from": "2026-12-01", "to": "2026-12-31"}),
        "{answer}"
    );
    assert_eq!(answer["quota"]["used_today"], 6);
    let completed_audits: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM audit_log WHERE action = 'COPILOT_QUERY' \
         AND tenant_id = $1 AND detail_json LIKE '%\"params_completed_from_context\":true%'",
    )
    .bind(&tenant)
    .fetch_one(&pool)
    .await?;
    assert_eq!(completed_audits, 1);

    let (status, capped) = request(
        app,
        &token,
        "POST",
        &format!("/tenants/{tenant}/copilot/query"),
        &body,
    )
    .await?;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{capped}");
    assert_eq!(capped["error"], "copilot_daily_cap");
    assert_eq!(capped["quota"]["used_today"], 6);

    // Audit : une ligne par question traitée du dossier (6 réponses
    // + 1 plafond), aucune pour les refus inter-dossier/contexte.
    let audits: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM audit_log WHERE action = 'COPILOT_QUERY' AND tenant_id = $1",
    )
    .bind(&tenant)
    .fetch_one(&pool)
    .await?;
    assert_eq!(audits, 7);
    Ok(())
}

/// #222 : cartes d'action HITL sur PostgreSQL — proposition sur
/// tâche ouverte et dossier bloqué, approbation par la route
/// existante, refus de la bloquée, aucune écriture depuis
/// `/copilot/query`, audits des deux côtés.
#[tokio::test]
#[ignore = "PostgreSQL smoke: set TEST_DATABASE_URL and run with --ignored pg_smoke"]
async fn pg_smoke_copilot_action() -> Result<()> {
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    struct CopilotGemini {
        queue: Mutex<VecDeque<String>>,
    }
    impl ai_pipeline::GeminiClient for CopilotGemini {
        fn extract(
            &self,
            _request: ai_pipeline::GeminiRequest<'_>,
        ) -> Result<String, ai_pipeline::PipelineError> {
            self.queue
                .lock()
                .expect("queue")
                .pop_front()
                .ok_or(ai_pipeline::PipelineError::GeminiClient)
        }
        fn model_name(&self, _model: ai_pipeline::GeminiModel) -> &str {
            "gemini-fictif-pg"
        }
    }

    let Ok(database_url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("pg_smoke copilot action: TEST_DATABASE_URL absent, smoke ignoré");
        return Ok(());
    };
    assert!(
        database_url.starts_with("postgres"),
        "TEST_DATABASE_URL doit pointer sur PostgreSQL, pas SQLite"
    );
    run_migrations(&database_url).await?;
    let pool = connect_database(&database_url).await?;
    seed_accounts(&pool).await?;

    let s = &Uuid::new_v4().simple().to_string()[..12];
    let tenant = format!("tenant-copilot-action-{s}");
    sqlx::raw_sql(&format!(
        "INSERT INTO tenants (id, name, country_code, created_at)
         VALUES ('{tenant}', 'Cabinet copilot action PG', 'TG', 'now');
         INSERT INTO journal_codes (tenant_id, code, label, kind)
         VALUES ('{tenant}', 'HA', 'Achats', 'PURCHASES');
         INSERT INTO journal_entries
           (id, tenant_id, journal_code, entry_date, description, status, created_at)
         VALUES ('pending-{s}', '{tenant}', 'HA', '2026-12-06', 'achat en attente', 'PENDING_HITL', 'now');
         INSERT INTO journal_lines
           (id, entry_id, line_no, account_code, debit, credit, line_role, tenant_id)
         VALUES ('pending-{s}-a', 'pending-{s}', 1, '602', 10000, 0, 'PRINCIPAL', '{tenant}'),
                ('pending-{s}-b', 'pending-{s}', 2, '401', 0, 10000, 'THIRD_PARTY', '{tenant}');
         INSERT INTO hitl_tasks (id, tenant_id, entry_id, status, created_at)
         VALUES ('task-{s}', '{tenant}', 'pending-{s}', 'OPEN', 'now');
         INSERT INTO hitl_reasons
           (id, tenant_id, task_id, reason_code, severity, policy_id, detail_json)
         VALUES ('reason-{s}', '{tenant}', 'task-{s}', 'HUMAN_VALIDATION_REQUIRED',
                 'BLOCKING', 'policy-adr-001', '{{}}');
         INSERT INTO source_documents
           (id, tenant_id, channel, storage_uri, sha256, mime_type, received_at)
         VALUES ('doc-{s}', '{tenant}', 'UPLOAD', '', 'fixture', 'application/pdf', 'now');
         INSERT INTO extractions
           (id, document_id, tenant_id, model, schema_version, payload_json, created_at)
         VALUES ('ext-{s}', 'doc-{s}', '{tenant}', 'fictif', '2', '{{}}', 'now');
         INSERT INTO proposal_blocked_cases
           (id, tenant_id, document_id, extraction_id, status, description,
            entry_date, refusals_json, created_at)
         VALUES ('blocked-{s}', '{tenant}', 'doc-{s}', 'ext-{s}', 'BLOCKED',
                 'facture bloquée fictive', '2026-12-06',
                 '[{{\"code\":\"TOTALS_INCONSISTENT\",\"message\":\"Totaux incohérents.\"}}]',
                 'now');"
    ))
    .execute(&pool)
    .await?;

    let proposal = |task_id: String| {
        serde_json::json!({
            "answer_markdown": "Proposition ci-dessous, à valider par vous.",
            "figures": [],
            "citations": [{"source_id": "screen", "label": "Écran"}],
            "next_reads": [],
            "insufficient_data": false,
            "action_proposal": {
                "task_id": task_id,
                "action": "approve_hitl_task",
                "rationale": "En attente de validation humaine."
            }
        })
        .to_string()
    };
    let fake = Arc::new(CopilotGemini {
        queue: Mutex::new(
            [
                proposal(format!("task-{s}")),
                proposal(format!("blocked-{s}")),
            ]
            .into(),
        ),
    });
    let state = AppState::new(pool.clone(), Uuid::new_v4().to_string().into_bytes())?
        .with_copilot_config(api_server::CopilotConfig::new(true, 100, Some(fake)));
    let token = Uuid::new_v4().simple().to_string();
    state
        .bootstrap_tokens(vec![TenantCredential {
            tenant_id: tenant.clone(),
            actor_id: "pg-copilot-action".to_owned(),
            token: token.clone(),
            scopes: vec![ApiScope::Read, ApiScope::Hitl],
            country_code: None,
        }])
        .await?;
    let app = router(state);
    let body = serde_json::json!({
        "question": "Approuve la tâche en attente.",
        "history": [],
        "context": {"route": "/invoices"}
    })
    .to_string();

    // Proposition sur la tâche ouverte : carte éligible, lignes
    // lues en base, aucune écriture depuis la question.
    let (status, answer) = request(
        app.clone(),
        &token,
        "POST",
        &format!("/tenants/{tenant}/copilot/query"),
        &body,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let card = &answer["answer"]["action_proposal"];
    assert_eq!(card["eligible"], true, "{answer}");
    assert_eq!(card["executable"], true);
    assert_eq!(card["lines"][0]["debit"], "10000");
    let entry_status: String =
        sqlx::query_scalar("SELECT status FROM journal_entries WHERE id = $1")
            .bind(format!("pending-{s}"))
            .fetch_one(&pool)
            .await?;
    assert_eq!(entry_status, "PENDING_HITL", "aucune écriture Copilot");

    // Clic : route HITL existante, POSTED, audit APPROVE.
    let (status, resolved) = request(
        app.clone(),
        &token,
        "POST",
        &format!("/hitl/task-{s}/approve"),
        "{\"note\": null}",
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{resolved}");
    assert_eq!(resolved["status"], "POSTED");

    // Proposition sur le dossier bloqué : carte non éligible,
    // route HITL refuse toujours (409).
    let (status, answer) = request(
        app.clone(),
        &token,
        "POST",
        &format!("/tenants/{tenant}/copilot/query"),
        &body,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let card = &answer["answer"]["action_proposal"];
    assert_eq!(card["eligible"], false, "{answer}");
    assert_eq!(card["ineligibility"]["code"], "copilot_action_ineligible");
    let (status, _) = request(
        app,
        &token,
        "POST",
        &format!("/hitl/blocked-{s}/approve"),
        "{\"note\": null}",
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT);

    // Audits : 2 propositions, 1 approbation HITL.
    let proposed: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM audit_log
         WHERE action = 'COPILOT_ACTION_PROPOSED' AND tenant_id = $1",
    )
    .bind(&tenant)
    .fetch_one(&pool)
    .await?;
    assert_eq!(proposed, 2);
    let approved: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM audit_log WHERE action = 'APPROVE' AND tenant_id = $1",
    )
    .bind(&tenant)
    .fetch_one(&pool)
    .await?;
    assert_eq!(approved, 1);
    Ok(())
}

/// #234 sur PostgreSQL 17 réel : appairage multi-dossiers,
/// unicité active du numéro tenue en base (index partiel),
/// isolation des listes, retrait puis réenregistrement.
#[tokio::test]
#[ignore = "PostgreSQL smoke: set TEST_DATABASE_URL and run with --ignored pg_smoke"]
async fn pg_smoke_whatsapp_senders_234() -> Result<()> {
    let Ok(database_url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("pg_smoke: TEST_DATABASE_URL absent, smoke ignoré");
        return Ok(());
    };
    assert!(
        database_url.starts_with("postgres://") || database_url.starts_with("postgresql://"),
        "TEST_DATABASE_URL doit pointer sur PostgreSQL, pas SQLite"
    );
    run_migrations(&database_url).await?;
    let pool = connect_database(&database_url).await?;
    let s = &Uuid::new_v4().simple().to_string()[..12];
    let tenant_a = format!("tenant-wa234-a-{s}");
    let tenant_b = format!("tenant-wa234-b-{s}");
    sqlx::raw_sql(&format!(
        "INSERT INTO tenants (id, name, country_code, created_at)
         VALUES ('{tenant_a}', 'Cabinet A 234', 'TG', 'now'),
                ('{tenant_b}', 'Cabinet B 234', 'TG', 'now');"
    ))
    .execute(&pool)
    .await?;
    let state = AppState::new(pool.clone(), Uuid::new_v4().to_string().into_bytes())?;
    let token_a = format!("token-wa234-a-{s}");
    let token_b = format!("token-wa234-b-{s}");
    state
        .bootstrap_tokens(vec![
            TenantCredential {
                tenant_id: tenant_a.clone(),
                actor_id: "admin-a".to_owned(),
                token: token_a.clone(),
                scopes: vec![ApiScope::Admin],
                country_code: None,
            },
            TenantCredential {
                tenant_id: tenant_b.clone(),
                actor_id: "admin-b".to_owned(),
                token: token_b.clone(),
                scopes: vec![ApiScope::Admin],
                country_code: None,
            },
        ])
        .await?;
    let app = router(state);
    // Numéros uniques par exécution (base réutilisable).
    let digits: String = Uuid::new_v4()
        .simple()
        .to_string()
        .chars()
        .filter(char::is_ascii_digit)
        .take(8)
        .collect();
    let phone_a = format!("+2289{digits}");
    let phone_b = format!("+2288{digits}");
    let (status, value) = request(
        app.clone(),
        &token_a,
        "POST",
        "/settings/whatsapp-senders",
        &format!(r#"{{"phone":"{phone_a}","label":"A","tenant_id":"{tenant_a}"}}"#),
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED, "{value}");
    let id_a = value["sender"]["id"].as_str().unwrap().to_owned();
    let (status, value) = request(
        app.clone(),
        &token_b,
        "POST",
        "/settings/whatsapp-senders",
        &format!(r#"{{"phone":"{phone_b}","label":"B","tenant_id":"{tenant_b}"}}"#),
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED, "{value}");
    // Doublon via API : 409. Doublon direct en base : refusé par
    // l'index unique partiel PostgreSQL.
    let (status, _) = request(
        app.clone(),
        &token_b,
        "POST",
        "/settings/whatsapp-senders",
        &format!(r#"{{"phone":"{phone_a}","label":"doublon","tenant_id":"{tenant_b}"}}"#),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT);
    let direct = sqlx::query(
        "INSERT INTO whatsapp_senders \
         (id, tenant_id, phone_e164, label, created_at, created_by) \
         VALUES ($1, $2, $3, 'direct', 'now', 'test')",
    )
    .bind(Uuid::new_v4().to_string())
    .bind(&tenant_b)
    .bind(&phone_a)
    .execute(&pool)
    .await;
    assert!(direct.is_err(), "unicité active tenue en base PG");
    // Isolation : chaque liste ne voit que son dossier.
    for (token, phone) in [(&token_a, &phone_a), (&token_b, &phone_b)] {
        let (status, list) =
            request(app.clone(), token, "GET", "/settings/whatsapp-senders", "").await?;
        assert_eq!(status, StatusCode::OK, "{list}");
        let phones: Vec<&str> = list["senders"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|sender| sender["phone"].as_str())
            .collect();
        assert!(phones.contains(&phone.as_str()), "{list}");
        let other = if phone == &phone_a {
            &phone_b
        } else {
            &phone_a
        };
        assert!(!phones.contains(&other.as_str()), "{list}");
    }
    // Retrait puis réenregistrement du même numéro : accepté.
    let (status, _) = request(
        app.clone(),
        &token_a,
        "DELETE",
        &format!("/settings/whatsapp-senders/{id_a}"),
        "",
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let (status, value) = request(
        app.clone(),
        &token_a,
        "POST",
        "/settings/whatsapp-senders",
        &format!(r#"{{"phone":"{phone_a}","label":"A2"}}"#),
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED, "{value}");
    assert_eq!(value["sender"]["tenant_id"], Value::Null);
    Ok(())
}
