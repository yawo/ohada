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
    assert_eq!(seed_accounts(&pool).await?, 280);
    assert_eq!(seed_accounts(&pool).await?, 280);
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
    assert_eq!(seed_accounts(&pool).await?, 280);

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
