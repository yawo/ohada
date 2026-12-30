//! Migrations appliquees au demarrage du serveur.
//!
//! Memes fichiers SQL et meme ordre que `scripts/migrate.py` (utilise par
//! `make migrate-sqlite` / `make migrate-pg` et par CI) : les migrations
//! communes de `migrations/`, puis la variante specifique au moteur
//! (`migrations/sqlite/` ou `migrations/pg/`). Chaque migration appliquee
//! est enregistree dans `_schema_migrations`, ce qui rend l'operation
//! idempotente : un redemarrage ne rejoue rien.
//!
//! Moteur choisi d'apres `DATABASE_URL` : `sqlite:` en dev (et dans
//! l'image Docker de test), `postgres://` / `postgresql://` en production
//! (Cloud Run, PostgreSQL 17 + pgvector).
//!
//! Cas particulier SQLite : la migration `0006_account_embeddings_sqlite.sql`
//! cree une table virtuelle `vec0`, qui exige l'extension sqlite-vec.
//! sqlx sait charger une extension (`SqliteConnectOptions::extension`), mais
//! il faut le chemin du `.so` : definir `SQLITE_VEC_PATH` (dans l'image
//! Docker, `/usr/local/lib/vec0.so`). Sans cette variable, la migration 0006
//! est ignoree avec un avertissement et le serveur demarre quand meme : la
//! mode Vertex utilise un snapshot indépendant de `account_embeddings`, et
//! `make migrate-sqlite` reste disponible pour l'appliquer manuellement.

use anyhow::{bail, Context, Result};
use std::collections::HashSet;
use std::str::FromStr;

/// Table de suivi des migrations, identique a `scripts/migrate.py`.
pub const MIGRATION_TABLE: &str = "_schema_migrations";

/// Migration SQLite necessitant l'extension sqlite-vec (`vec0`).
const SQLITE_VEC_MIGRATION: &str = "0006_account_embeddings_sqlite.sql";

/// Migrations qui reconstruisent des tables sous SQLite (memes que dans
/// `scripts/migrate.py`) : les cles etrangeres sont coupees le temps de
/// l'operation, puis verifiees avant de les reactiver.
const TABLE_REBUILD_MIGRATIONS: &[&str] = &[
    "0004_tenant_isolation.sql",
    "0009_authentication.sql",
    "0021_senegal_draft_tenant_config.sql",
    "0028_demo_link_operator_targets_cascade.sql",
    "0042_cash_registers.sql",
];

/// (nom de version, contenu SQL) dans l'ordre d'application SQLite.
/// Ordre identique a `MIGRATIONS["sqlite"]` de `scripts/migrate.py`.
const SQLITE_MIGRATIONS: &[(&str, &str)] = &[
    (
        "0001_ledger.sql",
        include_str!("../../../migrations/0001_ledger.sql"),
    ),
    (
        "0002_guards_sqlite.sql",
        include_str!("../../../migrations/sqlite/0002_guards_sqlite.sql"),
    ),
    (
        "0003_money_routing.sql",
        include_str!("../../../migrations/0003_money_routing.sql"),
    ),
    (
        "0004_tenant_isolation.sql",
        include_str!("../../../migrations/sqlite/0004_tenant_isolation.sql"),
    ),
    (
        "0005_statement_line_guards.sql",
        include_str!("../../../migrations/sqlite/0005_statement_line_guards.sql"),
    ),
    (
        "0006_account_embeddings_sqlite.sql",
        include_str!("../../../migrations/sqlite/0006_account_embeddings_sqlite.sql"),
    ),
    (
        "0007_reconciliation.sql",
        include_str!("../../../migrations/0007_reconciliation.sql"),
    ),
    (
        "0007_reconciliation_guards.sql",
        include_str!("../../../migrations/sqlite/0007_reconciliation_guards.sql"),
    ),
    (
        "0008_extraction_confidence.sql",
        include_str!("../../../migrations/0008_extraction_confidence.sql"),
    ),
    (
        "0009_authentication.sql",
        include_str!("../../../migrations/sqlite/0009_authentication.sql"),
    ),
    (
        "0010_document_ingestion.sql",
        include_str!("../../../migrations/0010_document_ingestion.sql"),
    ),
    (
        "0011_statement_line_allocations.sql",
        include_str!("../../../migrations/0011_statement_line_allocations.sql"),
    ),
    (
        "0012_statement_line_fee_source.sql",
        include_str!("../../../migrations/0012_statement_line_fee_source.sql"),
    ),
    (
        "0013_document_imputation_suggestions.sql",
        include_str!("../../../migrations/0013_document_imputation_suggestions.sql"),
    ),
    (
        "0014_proposal_hitl_uniqueness.sql",
        include_str!("../../../migrations/0014_proposal_hitl_uniqueness.sql"),
    ),
    (
        "0015_hitl_reason_human_validation_sqlite.sql",
        include_str!("../../../migrations/sqlite/0015_hitl_reason_human_validation_sqlite.sql"),
    ),
    (
        "0016_durable_ingestion.sql",
        include_str!("../../../migrations/0016_durable_ingestion.sql"),
    ),
    (
        "0017_country_pack_provenance.sql",
        include_str!("../../../migrations/0017_country_pack_provenance.sql"),
    ),
    (
        "0018_match_entry_claims.sql",
        include_str!("../../../migrations/0018_match_entry_claims.sql"),
    ),
    (
        "0019_extraction_v2.sql",
        include_str!("../../../migrations/0019_extraction_v2.sql"),
    ),
    (
        "0020_proposal_blocked_cases.sql",
        include_str!("../../../migrations/0020_proposal_blocked_cases.sql"),
    ),
    (
        "0021_senegal_draft_tenant_config.sql",
        include_str!("../../../migrations/sqlite/0021_senegal_draft_tenant_config.sql"),
    ),
    (
        "0022_browser_sessions.sql",
        include_str!("../../../migrations/0022_browser_sessions.sql"),
    ),
    (
        "0023_demo_invitations.sql",
        include_str!("../../../migrations/0023_demo_invitations.sql"),
    ),
    (
        "0024_demo_claim.sql",
        include_str!("../../../migrations/0024_demo_claim.sql"),
    ),
    (
        "0025_browser_binding.sql",
        include_str!("../../../migrations/0025_browser_binding.sql"),
    ),
    (
        "0026_browser_binding_locks.sql",
        include_str!("../../../migrations/0026_browser_binding_locks.sql"),
    ),
    (
        "0027_demo_link_operators.sql",
        include_str!("../../../migrations/0027_demo_link_operators.sql"),
    ),
    (
        "0028_demo_link_operator_targets_cascade.sql",
        include_str!("../../../migrations/sqlite/0028_demo_link_operator_targets_cascade.sql"),
    ),
    (
        "0029_wave_statement_sync.sql",
        include_str!("../../../migrations/0029_wave_statement_sync.sql"),
    ),
    (
        "0030_wave_sync_claims.sql",
        include_str!("../../../migrations/0030_wave_sync_claims.sql"),
    ),
    (
        "0031_third_party_withholding_subject.sql",
        include_str!("../../../migrations/0031_third_party_withholding_subject.sql"),
    ),
    (
        "0032_hitl_reason_withholding_review_sqlite.sql",
        include_str!("../../../migrations/sqlite/0032_hitl_reason_withholding_review_sqlite.sql"),
    ),
    (
        "0033_tenant_fiscal_identity.sql",
        include_str!("../../../migrations/0033_tenant_fiscal_identity.sql"),
    ),
    (
        "0034_hitl_reason_fiscal_identity_sqlite.sql",
        include_str!("../../../migrations/sqlite/0034_hitl_reason_fiscal_identity_sqlite.sql"),
    ),
    (
        "0038_third_party_tax_id_unique.sql",
        include_str!("../../../migrations/0038_third_party_tax_id_unique.sql"),
    ),
    (
        "0035_accounting_periods.sql",
        include_str!("../../../migrations/0035_accounting_periods.sql"),
    ),
    (
        "0036_vat_filings.sql",
        include_str!("../../../migrations/0036_vat_filings.sql"),
    ),
    (
        "0037_third_party_lettrage.sql",
        include_str!("../../../migrations/0037_third_party_lettrage.sql"),
    ),
    (
        "0039_fiscal_years.sql",
        include_str!("../../../migrations/0039_fiscal_years.sql"),
    ),
    (
        "0040_tenant_memberships.sql",
        include_str!("../../../migrations/0040_tenant_memberships.sql"),
    ),
    (
        "0041_assets.sql",
        include_str!("../../../migrations/0041_assets.sql"),
    ),
    (
        "0042_cash_registers.sql",
        include_str!("../../../migrations/sqlite/0042_cash_registers.sql"),
    ),
    (
        "0043_whatsapp_senders.sql",
        include_str!("../../../migrations/0043_whatsapp_senders.sql"),
    ),
];

/// (nom de version, contenu SQL) dans l'ordre d'application PostgreSQL.
/// Ordre identique a `MIGRATIONS["pg"]` de `scripts/migrate.py`.
const PG_MIGRATIONS: &[(&str, &str)] = &[
    (
        "0001_ledger.sql",
        include_str!("../../../migrations/0001_ledger.sql"),
    ),
    (
        "0002_guards_pg.sql",
        include_str!("../../../migrations/pg/0002_guards_pg.sql"),
    ),
    (
        "0003_money_routing.sql",
        include_str!("../../../migrations/0003_money_routing.sql"),
    ),
    (
        "0004_tenant_isolation.sql",
        include_str!("../../../migrations/pg/0004_tenant_isolation.sql"),
    ),
    (
        "0005_statement_line_guards.sql",
        include_str!("../../../migrations/pg/0005_statement_line_guards.sql"),
    ),
    (
        "0006_account_embeddings_pg.sql",
        include_str!("../../../migrations/pg/0006_account_embeddings_pg.sql"),
    ),
    (
        "0007_reconciliation.sql",
        include_str!("../../../migrations/0007_reconciliation.sql"),
    ),
    (
        "0007_reconciliation_guards.sql",
        include_str!("../../../migrations/pg/0007_reconciliation_guards.sql"),
    ),
    (
        "0008_extraction_confidence.sql",
        include_str!("../../../migrations/0008_extraction_confidence.sql"),
    ),
    (
        "0009_authentication.sql",
        include_str!("../../../migrations/pg/0009_authentication.sql"),
    ),
    (
        "0010_document_ingestion.sql",
        include_str!("../../../migrations/0010_document_ingestion.sql"),
    ),
    (
        "0011_statement_line_allocations.sql",
        include_str!("../../../migrations/0011_statement_line_allocations.sql"),
    ),
    (
        "0012_statement_line_fee_source.sql",
        include_str!("../../../migrations/0012_statement_line_fee_source.sql"),
    ),
    (
        "0013_document_imputation_suggestions.sql",
        include_str!("../../../migrations/0013_document_imputation_suggestions.sql"),
    ),
    (
        "0014_proposal_hitl_uniqueness.sql",
        include_str!("../../../migrations/0014_proposal_hitl_uniqueness.sql"),
    ),
    (
        "0015_hitl_reason_human_validation_pg.sql",
        include_str!("../../../migrations/pg/0015_hitl_reason_human_validation_pg.sql"),
    ),
    (
        "0016_durable_ingestion.sql",
        include_str!("../../../migrations/0016_durable_ingestion.sql"),
    ),
    (
        "0017_country_pack_provenance.sql",
        include_str!("../../../migrations/0017_country_pack_provenance.sql"),
    ),
    (
        "0018_match_entry_claims.sql",
        include_str!("../../../migrations/0018_match_entry_claims.sql"),
    ),
    (
        "0019_extraction_v2.sql",
        include_str!("../../../migrations/0019_extraction_v2.sql"),
    ),
    (
        "0020_proposal_blocked_cases.sql",
        include_str!("../../../migrations/0020_proposal_blocked_cases.sql"),
    ),
    (
        "0021_senegal_draft_tenant_config.sql",
        include_str!("../../../migrations/pg/0021_senegal_draft_tenant_config.sql"),
    ),
    (
        "0022_browser_sessions.sql",
        include_str!("../../../migrations/0022_browser_sessions.sql"),
    ),
    (
        "0023_demo_invitations.sql",
        include_str!("../../../migrations/0023_demo_invitations.sql"),
    ),
    (
        "0024_demo_claim.sql",
        include_str!("../../../migrations/0024_demo_claim.sql"),
    ),
    (
        "0025_browser_binding.sql",
        include_str!("../../../migrations/0025_browser_binding.sql"),
    ),
    (
        "0026_browser_binding_locks.sql",
        include_str!("../../../migrations/0026_browser_binding_locks.sql"),
    ),
    (
        "0027_demo_link_operators.sql",
        include_str!("../../../migrations/0027_demo_link_operators.sql"),
    ),
    (
        "0028_demo_link_operator_targets_cascade.sql",
        include_str!("../../../migrations/pg/0028_demo_link_operator_targets_cascade.sql"),
    ),
    (
        "0029_wave_statement_sync.sql",
        include_str!("../../../migrations/0029_wave_statement_sync.sql"),
    ),
    (
        "0030_wave_sync_claims.sql",
        include_str!("../../../migrations/0030_wave_sync_claims.sql"),
    ),
    (
        "0031_third_party_withholding_subject.sql",
        include_str!("../../../migrations/0031_third_party_withholding_subject.sql"),
    ),
    (
        "0032_hitl_reason_withholding_review_pg.sql",
        include_str!("../../../migrations/pg/0032_hitl_reason_withholding_review_pg.sql"),
    ),
    (
        "0033_tenant_fiscal_identity.sql",
        include_str!("../../../migrations/0033_tenant_fiscal_identity.sql"),
    ),
    (
        "0034_hitl_reason_fiscal_identity_pg.sql",
        include_str!("../../../migrations/pg/0034_hitl_reason_fiscal_identity_pg.sql"),
    ),
    (
        "0038_third_party_tax_id_unique.sql",
        include_str!("../../../migrations/0038_third_party_tax_id_unique.sql"),
    ),
    (
        "0035_accounting_periods.sql",
        include_str!("../../../migrations/0035_accounting_periods.sql"),
    ),
    (
        "0036_vat_filings.sql",
        include_str!("../../../migrations/0036_vat_filings.sql"),
    ),
    (
        "0037_third_party_lettrage.sql",
        include_str!("../../../migrations/0037_third_party_lettrage.sql"),
    ),
    (
        "0039_fiscal_years.sql",
        include_str!("../../../migrations/0039_fiscal_years.sql"),
    ),
    (
        "0040_tenant_memberships.sql",
        include_str!("../../../migrations/0040_tenant_memberships.sql"),
    ),
    (
        "0041_assets.sql",
        include_str!("../../../migrations/0041_assets.sql"),
    ),
    (
        "0042_cash_registers.sql",
        include_str!("../../../migrations/pg/0042_cash_registers.sql"),
    ),
    (
        "0043_whatsapp_senders.sql",
        include_str!("../../../migrations/0043_whatsapp_senders.sql"),
    ),
];

/// Applique les migrations manquantes pour `database_url`, puis rend la main.
/// A appeler au demarrage, avant de servir les requetes.
pub async fn run_migrations(database_url: &str) -> Result<()> {
    let vec_extension = std::env::var("SQLITE_VEC_PATH")
        .ok()
        .filter(|v| !v.is_empty());
    run_migrations_with_vec_extension(database_url, vec_extension.as_deref()).await
}

/// Comme [`run_migrations`], avec le chemin de l'extension sqlite-vec
/// explicite (plutot que lu dans `SQLITE_VEC_PATH`) : point d'entree
/// testable.
async fn run_migrations_with_vec_extension(
    database_url: &str,
    vec_extension: Option<&str>,
) -> Result<()> {
    if database_url.starts_with("sqlite:") {
        apply_sqlite(database_url, vec_extension).await
    } else if database_url.starts_with("postgres://") || database_url.starts_with("postgresql://") {
        apply_postgres(database_url).await
    } else {
        bail!("DATABASE_URL must start with sqlite: or postgres://");
    }
}

fn migration_sql(version: &str, sql: &str) -> String {
    format!("BEGIN;\n{sql}\nINSERT INTO {MIGRATION_TABLE} (version) VALUES ('{version}');\nCOMMIT;")
}

async fn apply_sqlite(database_url: &str, vec_extension: Option<&str>) -> Result<()> {
    use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

    let mut options =
        SqliteConnectOptions::from_str(database_url).context("invalid sqlite DATABASE_URL")?;
    options = options.create_if_missing(true);
    if let Some(path) = vec_extension {
        options = options.extension(path.to_owned());
    }
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .context("cannot open SQLite database for migrations")?;
    let mut conn = pool.acquire().await?;

    sqlx::query(&format!(
        "CREATE TABLE IF NOT EXISTS {MIGRATION_TABLE} (version TEXT PRIMARY KEY)"
    ))
    .execute(&mut *conn)
    .await?;
    let applied: HashSet<String> =
        sqlx::query_scalar(&format!("SELECT version FROM {MIGRATION_TABLE}"))
            .fetch_all(&mut *conn)
            .await?
            .into_iter()
            .collect();

    for (version, sql) in SQLITE_MIGRATIONS {
        if applied.contains(*version) {
            continue;
        }
        if *version == SQLITE_VEC_MIGRATION && vec_extension.is_none() {
            eprintln!(
                "warning: skipping migration {version} (sqlite-vec extension not configured; \
                 set SQLITE_VEC_PATH to the vec0 shared library, or run `make migrate-sqlite`)"
            );
            continue;
        }
        let rebuild = TABLE_REBUILD_MIGRATIONS.contains(version);
        if rebuild {
            sqlx::query("PRAGMA foreign_keys=OFF")
                .execute(&mut *conn)
                .await?;
        }
        sqlx::raw_sql(&migration_sql(version, sql))
            .execute(&mut *conn)
            .await
            .with_context(|| format!("applying migration {version}"))?;
        if rebuild {
            let violations = sqlx::query("PRAGMA foreign_key_check")
                .fetch_all(&mut *conn)
                .await?;
            sqlx::query("PRAGMA foreign_keys=ON")
                .execute(&mut *conn)
                .await?;
            if !violations.is_empty() {
                bail!("foreign-key violations after migration {version}");
            }
        }
        eprintln!("applied migration {version}");
    }
    Ok(())
}

async fn apply_postgres(database_url: &str) -> Result<()> {
    use sqlx::postgres::PgPoolOptions;

    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect(database_url)
        .await
        .context("cannot connect to PostgreSQL for migrations")?;
    let mut conn = pool.acquire().await?;

    sqlx::query(&format!(
        "CREATE TABLE IF NOT EXISTS {MIGRATION_TABLE} (version TEXT PRIMARY KEY)"
    ))
    .execute(&mut *conn)
    .await?;
    let applied: HashSet<String> =
        sqlx::query_scalar(&format!("SELECT version FROM {MIGRATION_TABLE}"))
            .fetch_all(&mut *conn)
            .await?
            .into_iter()
            .collect();

    for (version, sql) in PG_MIGRATIONS {
        if applied.contains(*version) {
            continue;
        }
        sqlx::raw_sql(&migration_sql(version, sql))
            .execute(&mut *conn)
            .await
            .with_context(|| format!("applying migration {version}"))?;
        eprintln!("applied migration {version}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Extrait, dans l'ordre, les noms de fichiers `*.sql` cites dans un
    /// bloc `MIGRATIONS[...]` de `scripts/migrate.py`.
    fn migrate_py_versions(kind: &str) -> Vec<String> {
        const MIGRATE_PY: &str = include_str!("../../../scripts/migrate.py");
        let block_start = MIGRATE_PY
            .find(&format!("\"{kind}\": ("))
            .unwrap_or_else(|| panic!("migrate.py has no {kind} block"));
        let block = &MIGRATE_PY[block_start..];
        let block_end = block.find("),\n").expect("migrate.py block end");
        let block = &block[..block_end];
        block
            .match_indices(".sql")
            .map(|(index, _)| {
                let before = &block[..index];
                let start = before.rfind('/').map_or(0, |i| i + 1);
                format!("{}.sql", &before[start..])
            })
            .collect()
    }

    #[test]
    fn migration_lists_mirror_migrate_py() {
        let sqlite_expected: Vec<&str> = SQLITE_MIGRATIONS.iter().map(|(v, _)| *v).collect();
        assert_eq!(
            migrate_py_versions("sqlite"),
            sqlite_expected,
            "SQLite migration list diverged from scripts/migrate.py"
        );
        let pg_expected: Vec<&str> = PG_MIGRATIONS.iter().map(|(v, _)| *v).collect();
        assert_eq!(
            migrate_py_versions("pg"),
            pg_expected,
            "PostgreSQL migration list diverged from scripts/migrate.py"
        );
    }

    #[tokio::test]
    async fn sqlite_migrations_apply_and_are_idempotent() -> Result<()> {
        // Sans extension sqlite-vec : 0006 est ignoree avec un avertissement,
        // toutes les autres migrations s'appliquent.
        // (Fichier temporaire : une base `sqlite::memory:` ne survit pas a
        // la fermeture du pool.)
        let dir = std::env::temp_dir().join("ohada-migration-idempotent-test.db");
        let _ = std::fs::remove_file(&dir);
        let file_url = format!("sqlite:{}", dir.display());
        run_migrations_with_vec_extension(&file_url, None).await?;
        let applied = applied_versions(&file_url).await?;
        assert_eq!(applied.len(), SQLITE_MIGRATIONS.len() - 1);
        assert!(!applied.contains(SQLITE_VEC_MIGRATION));
        assert!(applied.contains("0001_ledger.sql"));
        assert!(applied.contains("0010_document_ingestion.sql"));

        // Second passage : rien a appliquer, schema inchange.
        run_migrations_with_vec_extension(&file_url, None).await?;
        let applied_again = applied_versions(&file_url).await?;
        assert_eq!(applied, applied_again);
        let _ = std::fs::remove_file(&dir);
        Ok(())
    }

    #[tokio::test]
    async fn sqlite_migrations_create_expected_tables() -> Result<()> {
        // Fichier temporaire : une base `sqlite::memory:` ne survit pas a
        // la fermeture du pool.
        let dir = std::env::temp_dir().join("ohada-migration-test.db");
        let _ = std::fs::remove_file(&dir);
        let file_url = format!("sqlite:{}", dir.display());
        run_migrations_with_vec_extension(&file_url, None).await?;
        let options =
            sqlx::sqlite::SqliteConnectOptions::from_str(&file_url)?.create_if_missing(true);
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await?;
        let tables: Vec<String> = sqlx::query_scalar(
            "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
        )
        .fetch_all(&pool)
        .await?;
        for expected in [
            "tenants",
            "accounts",
            "journal_entries",
            "journal_lines",
            "hitl_tasks",
            "api_tokens",
            "source_documents",
            "ingestion_steps",
            "audit_log",
            "_schema_migrations",
        ] {
            assert!(
                tables.contains(&expected.to_string()),
                "missing table {expected}"
            );
        }
        assert!(
            !tables.contains(&"account_embeddings".to_string()),
            "account_embeddings must be absent without the sqlite-vec extension"
        );
        let _ = std::fs::remove_file(&dir);
        Ok(())
    }

    /// #192 : sur le schema reel migre (pas le schema de test fait
    /// main), le motif WITHHOLDING_REVIEW est accepte par le CHECK
    /// 0032 et un code inconnu reste refuse.
    #[tokio::test]
    async fn sqlite_hitl_reason_withholding_review_check() -> Result<()> {
        let dir = std::env::temp_dir().join("ohada-migration-0032-test.db");
        let _ = std::fs::remove_file(&dir);
        let file_url = format!("sqlite:{}", dir.display());
        run_migrations_with_vec_extension(&file_url, None).await?;
        let options =
            sqlx::sqlite::SqliteConnectOptions::from_str(&file_url)?.create_if_missing(true);
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await?;
        sqlx::raw_sql(
            "INSERT INTO tenants (id, name, country_code, created_at)
             VALUES ('tenant-tg', 'Cabinet fictif', 'TG', 'now');
             INSERT INTO journal_codes (tenant_id, code, label, kind)
             VALUES ('tenant-tg', 'HA', 'Journal des achats', 'PURCHASES');
             INSERT INTO journal_entries
               (id, tenant_id, journal_code, entry_date, description, status, created_at)
             VALUES ('entry-wh', 'tenant-tg', 'HA', '2026-06-15', 'facture fictive',
                     'PENDING_HITL', 'now');
             INSERT INTO hitl_tasks (id, tenant_id, entry_id, status, created_at)
             VALUES ('task-wh', 'tenant-tg', 'entry-wh', 'OPEN', 'now');
             INSERT INTO hitl_reasons
               (id, tenant_id, task_id, reason_code, severity, policy_id, detail_json)
             VALUES ('reason-wh', 'tenant-tg', 'task-wh', 'WITHHOLDING_REVIEW',
                     'WARNING', 'TG_WITHHOLDING_SUBJECT_UNKNOWN', '{}');",
        )
        .execute(&pool)
        .await?;
        let bogus = sqlx::query(
            "INSERT INTO hitl_reasons
               (id, tenant_id, task_id, reason_code, severity)
             VALUES ('reason-bogus', 'tenant-tg', 'task-wh', 'CODE_INCONNU', 'WARNING')",
        )
        .execute(&pool)
        .await;
        assert!(bogus.is_err(), "unknown reason code must stay refused");
        let _ = std::fs::remove_file(&dir);
        Ok(())
    }

    /// #197 : historique pré-0033 semé sur le schéma 0032 (dossier TG
    /// et tiers existants, motif WITHHOLDING_REVIEW), puis 0033/0034 :
    /// vat_liable reste NULL (« non déclarée », pas false), aucun
    /// backfill, les deux nouveaux motifs sont acceptés, un code
    /// inconnu reste refusé et l'append-only survit à la reconstruction.
    #[tokio::test]
    async fn sqlite_fiscal_identity_migration_over_existing_history() -> Result<()> {
        let dir = std::env::temp_dir().join("ohada-migration-0033-0034-test.db");
        let _ = std::fs::remove_file(&dir);
        let file_url = format!("sqlite:{}", dir.display());
        let options =
            sqlx::sqlite::SqliteConnectOptions::from_str(&file_url)?.create_if_missing(true);
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await?;
        sqlx::query(&format!(
            "CREATE TABLE IF NOT EXISTS {MIGRATION_TABLE} (version TEXT PRIMARY KEY)"
        ))
        .execute(&pool)
        .await?;
        for (version, sql) in SQLITE_MIGRATIONS {
            if *version > "0032_hitl_reason_withholding_review_sqlite.sql"
                || *version == SQLITE_VEC_MIGRATION
            {
                continue;
            }
            sqlx::raw_sql(&migration_sql(version, sql))
                .execute(&pool)
                .await?;
        }
        sqlx::raw_sql(
            "INSERT INTO tenants (id, name, country_code, created_at)
             VALUES ('tenant-tg-197', 'Cabinet fictif TG', 'TG', 'now');
             INSERT INTO journal_codes (tenant_id, code, label, kind)
             VALUES ('tenant-tg-197', 'HA', 'Journal des achats', 'PURCHASES');
             INSERT INTO third_parties (id, tenant_id, kind, name, tax_id, created_at)
             VALUES ('tp-197', 'tenant-tg-197', 'SUPPLIER', 'Fournisseur Fictif', 'NIF-FICTIF-197', 'now');
             INSERT INTO journal_entries
               (id, tenant_id, journal_code, entry_date, description, status, created_at)
             VALUES ('entry-197', 'tenant-tg-197', 'HA', '2026-06-15', 'facture fictive',
                     'PENDING_HITL', 'now');
             INSERT INTO hitl_tasks (id, tenant_id, entry_id, status, created_at)
             VALUES ('task-197', 'tenant-tg-197', 'entry-197', 'OPEN', 'now');
             INSERT INTO hitl_reasons
               (id, tenant_id, task_id, reason_code, severity)
             VALUES ('reason-old-197', 'tenant-tg-197', 'task-197', 'WITHHOLDING_REVIEW', 'WARNING');",
        )
        .execute(&pool)
        .await?;
        drop(pool);
        run_migrations_with_vec_extension(&file_url, None).await?;
        let options =
            sqlx::sqlite::SqliteConnectOptions::from_str(&file_url)?.create_if_missing(true);
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await?;
        let vat_liable: Option<i32> =
            sqlx::query_scalar("SELECT vat_liable FROM tenants WHERE id = 'tenant-tg-197'")
                .fetch_one(&pool)
                .await?;
        assert_eq!(vat_liable, None, "NULL = non déclarée, jamais false");
        let attestation: Option<String> =
            sqlx::query_scalar("SELECT attestation_ref FROM third_parties WHERE id = 'tp-197'")
                .fetch_one(&pool)
                .await?;
        assert_eq!(attestation, None);
        sqlx::raw_sql(
            "INSERT INTO hitl_reasons (id, tenant_id, task_id, reason_code, severity)
             VALUES ('reason-vat-197', 'tenant-tg-197', 'task-197',
                     'VAT_ON_NON_LIABLE_TENANT', 'BLOCKING'),
                    ('reason-mismatch-197', 'tenant-tg-197', 'task-197',
                     'THIRD_PARTY_FILE_MISMATCH', 'WARNING');",
        )
        .execute(&pool)
        .await?;
        let bogus = sqlx::query(
            "INSERT INTO hitl_reasons (id, tenant_id, task_id, reason_code, severity)
             VALUES ('reason-bogus-197', 'tenant-tg-197', 'task-197', 'CODE_INCONNU', 'WARNING')",
        )
        .execute(&pool)
        .await;
        assert!(bogus.is_err());
        let update =
            sqlx::query("UPDATE hitl_reasons SET severity = 'WARNING' WHERE id = 'reason-vat-197'")
                .execute(&pool)
                .await;
        assert!(update.is_err(), "append-only trigger must survive 0034");
        let _ = std::fs::remove_file(&dir);
        Ok(())
    }

    #[tokio::test]
    async fn sqlite_migrations_apply_vec_extension_when_available() -> Result<()> {
        // Chemin du vec0.so : SQLITE_VEC_PATH si defini, sinon l'installation
        // pip standard. Sans extension disponible, le test ne peut rien
        // prouver : il signale le cas et passe (le job Docker CI couvre le
        // cas avec extension).
        let candidates = [
            std::env::var("SQLITE_VEC_PATH").ok(),
            Some("/usr/local/lib/python3.12/dist-packages/sqlite_vec/vec0.so".to_string()),
            Some("/usr/local/lib/python3.11/dist-packages/sqlite_vec/vec0.so".to_string()),
        ];
        let Some(path) = candidates
            .into_iter()
            .flatten()
            .find(|p| std::path::Path::new(p).exists())
        else {
            eprintln!("skipping vec extension test: no vec0.so available");
            return Ok(());
        };
        let dir = std::env::temp_dir().join("ohada-migration-vec-test.db");
        let _ = std::fs::remove_file(&dir);
        let file_url = format!("sqlite:{}", dir.display());
        run_migrations_with_vec_extension(&file_url, Some(&path)).await?;
        let applied = applied_versions(&file_url).await?;
        assert!(
            applied.contains(SQLITE_VEC_MIGRATION),
            "0006 must be applied when the sqlite-vec extension is configured"
        );
        let options = sqlx::sqlite::SqliteConnectOptions::from_str(&file_url)?
            .create_if_missing(true)
            .extension(path);
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await?;
        let tables: Vec<String> = sqlx::query_scalar(
            "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'",
        )
        .fetch_all(&pool)
        .await?;
        assert!(tables.contains(&"account_embeddings".to_string()));
        let _ = std::fs::remove_file(&dir);
        Ok(())
    }

    #[tokio::test]
    async fn unknown_database_scheme_is_rejected() {
        assert!(run_migrations("mysql://localhost/ohada").await.is_err());
        assert!(run_migrations("").await.is_err());
    }

    /// Base SQLite migree jusqu'a 0017 (sans 0018, sans sqlite-vec),
    /// prete a recevoir un historique pre-0018.
    async fn pool_before_0018(name: &str) -> Result<(sqlx::SqlitePool, std::path::PathBuf)> {
        let dir = std::env::temp_dir().join(format!("ohada-migration-0018-{name}.db"));
        let _ = std::fs::remove_file(&dir);
        let file_url = format!("sqlite:{}", dir.display());
        let options =
            sqlx::sqlite::SqliteConnectOptions::from_str(&file_url)?.create_if_missing(true);
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await?;
        sqlx::query(&format!(
            "CREATE TABLE {MIGRATION_TABLE} (version TEXT PRIMARY KEY)"
        ))
        .execute(&pool)
        .await?;
        for (version, sql) in SQLITE_MIGRATIONS {
            if *version == SQLITE_VEC_MIGRATION
                || matches!(
                    *version,
                    "0018_match_entry_claims.sql"
                        | "0019_extraction_v2.sql"
                        | "0020_proposal_blocked_cases.sql"
                )
            {
                continue;
            }
            let rebuild = TABLE_REBUILD_MIGRATIONS.contains(version);
            if rebuild {
                sqlx::query("PRAGMA foreign_keys=OFF")
                    .execute(&pool)
                    .await?;
            }
            sqlx::raw_sql(&migration_sql(version, sql))
                .execute(&pool)
                .await
                .with_context(|| format!("applying migration {version}"))?;
            if rebuild {
                sqlx::query("PRAGMA foreign_keys=ON").execute(&pool).await?;
            }
        }
        Ok((pool, dir))
    }

    /// Historique fictif pre-0018 : une suggestion active (ligne
    /// SUGGESTED), un rapprochement MATCHED, une suggestion inactive
    /// (ligne UNMATCHED). `violating` ajoute une seconde ligne
    /// SUGGESTED proposant la meme ecriture que la premiere.
    async fn seed_pre_0018_history(pool: &sqlx::SqlitePool, violating: bool) -> Result<()> {
        sqlx::raw_sql(
            "INSERT INTO tenants (id, name, country_code, created_at)
             VALUES ('tenant-tg', 'Cabinet fictif', 'TG', 'now');
             INSERT INTO accounts (code, label, class, normal_balance, is_postable)
             VALUES ('401', 'Fournisseurs', 4, 'CREDIT', 1),
                    ('521', 'Banques', 5, 'DEBIT', 1);
             INSERT INTO journal_codes (tenant_id, code, label, kind)
             VALUES ('tenant-tg', 'BQ', 'Journal de banque', 'BANK');
             INSERT INTO source_documents
               (id, tenant_id, channel, storage_uri, sha256, mime_type, received_at)
             VALUES ('doc-hist', 'tenant-tg', 'UPLOAD', '', 'sha-hist', 'application/pdf', 'now');
             INSERT INTO financial_accounts
               (id, tenant_id, kind, label, ledger_account_code, journal_code, created_at)
             VALUES ('fa-hist', 'tenant-tg', 'BANK', 'banque fictive', '521', 'BQ', 'now');
             INSERT INTO journal_entries
               (id, tenant_id, journal_code, entry_date, description, status, created_at)
             VALUES ('entry-suggested', 'tenant-tg', 'BQ', '2026-01-07', 'paiement fictif', 'PENDING_HITL', 'now'),
                    ('entry-matched', 'tenant-tg', 'BQ', '2026-01-07', 'paiement fictif', 'PENDING_HITL', 'now'),
                    ('entry-inactive', 'tenant-tg', 'BQ', '2026-01-07', 'paiement fictif', 'PENDING_HITL', 'now');
             INSERT INTO journal_lines
               (id, entry_id, line_no, account_code, debit, credit, line_role, tenant_id)
             VALUES ('jl-s1', 'entry-suggested', 1, '401', 118000, 0, 'THIRD_PARTY', 'tenant-tg'),
                    ('jl-s2', 'entry-suggested', 2, '521', 0, 118000, 'PRINCIPAL', 'tenant-tg'),
                    ('jl-m1', 'entry-matched', 1, '401', 118000, 0, 'THIRD_PARTY', 'tenant-tg'),
                    ('jl-m2', 'entry-matched', 2, '521', 0, 118000, 'PRINCIPAL', 'tenant-tg'),
                    ('jl-i1', 'entry-inactive', 1, '401', 118000, 0, 'THIRD_PARTY', 'tenant-tg'),
                    ('jl-i2', 'entry-inactive', 2, '521', 0, 118000, 'PRINCIPAL', 'tenant-tg');
             UPDATE journal_entries SET status = 'POSTED', posted_at = '2026-01-07';
             INSERT INTO statement_lines
               (id, tenant_id, financial_account_id, document_id, line_no, value_date,
                label, amount_xof, bank_ref, match_status, matched_entry_id, created_at)
             VALUES ('sl-suggested', 'tenant-tg', 'fa-hist', 'doc-hist', 1, '2026-01-07',
                     'paiement fictif', -118000, 'REF-H1', 'SUGGESTED', NULL, 'now'),
                    ('sl-matched', 'tenant-tg', 'fa-hist', 'doc-hist', 2, '2026-01-07',
                     'paiement fictif', -118000, 'REF-H2', 'MATCHED', 'entry-matched', 'now'),
                    ('sl-inactive', 'tenant-tg', 'fa-hist', 'doc-hist', 3, '2026-01-07',
                     'paiement fictif', -118000, 'REF-H3', 'UNMATCHED', NULL, 'now');
             INSERT INTO match_suggestions
               (id, tenant_id, statement_line_id, candidate_entry_id, score, rule_applied, created_at)
             VALUES ('sug-hist-1', 'tenant-tg', 'sl-suggested', 'entry-suggested', 9000, 'AMOUNT_DATE', 'now'),
                    ('sug-hist-2', 'tenant-tg', 'sl-matched', 'entry-matched', 9000, 'AMOUNT_DATE', 'now'),
                    ('sug-hist-3', 'tenant-tg', 'sl-inactive', 'entry-inactive', 9000, 'AMOUNT_DATE', 'now');",
        )
        .execute(pool)
        .await?;
        if violating {
            sqlx::raw_sql(
                "INSERT INTO statement_lines
                   (id, tenant_id, financial_account_id, document_id, line_no, value_date,
                    label, amount_xof, bank_ref, match_status, matched_entry_id, created_at)
                 VALUES ('sl-violating', 'tenant-tg', 'fa-hist', 'doc-hist', 4, '2026-01-07',
                         'paiement fictif', -118000, 'REF-H4', 'SUGGESTED', NULL, 'now');
                 INSERT INTO match_suggestions
                   (id, tenant_id, statement_line_id, candidate_entry_id, score, rule_applied, created_at)
                 VALUES ('sug-hist-4', 'tenant-tg', 'sl-violating', 'entry-suggested', 9000, 'AMOUNT_DATE', 'now');",
            )
            .execute(pool)
            .await?;
        }
        Ok(())
    }

    #[tokio::test]
    async fn migration_0018_backfills_active_claims_over_existing_history() -> Result<()> {
        let (pool, dir) = pool_before_0018("backfill").await?;
        seed_pre_0018_history(&pool, false).await?;
        let (_, sql) = SQLITE_MIGRATIONS
            .iter()
            .find(|(version, _)| *version == "0018_match_entry_claims.sql")
            .expect("0018 listed");
        sqlx::raw_sql(&migration_sql("0018_match_entry_claims.sql", sql))
            .execute(&pool)
            .await?;

        // Reservations : SUGGESTED + MATCHED, pas la suggestion inactive.
        let claims: Vec<(String, String)> = sqlx::query_as(
            "SELECT candidate_entry_id, statement_line_id FROM match_entry_claims \
             ORDER BY candidate_entry_id",
        )
        .fetch_all(&pool)
        .await?;
        assert_eq!(
            claims,
            vec![
                ("entry-matched".to_owned(), "sl-matched".to_owned()),
                ("entry-suggested".to_owned(), "sl-suggested".to_owned()),
            ]
        );
        // Historique intact et utilisable.
        let suggestions: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM match_suggestions")
            .fetch_one(&pool)
            .await?;
        assert_eq!(suggestions, 3);
        let matched: (String, Option<String>, i64) = sqlx::query_as(
            "SELECT match_status, matched_entry_id, amount_xof FROM statement_lines \
             WHERE id = 'sl-matched'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(
            matched,
            (
                "MATCHED".to_owned(),
                Some("entry-matched".to_owned()),
                -118000
            )
        );
        // Relance complete : idempotente, 0018 deja enregistree.
        pool.close().await;
        let file_url = format!("sqlite:{}", dir.display());
        run_migrations_with_vec_extension(&file_url, None).await?;
        let applied = applied_versions(&file_url).await?;
        assert!(applied.contains("0018_match_entry_claims.sql"));
        let _ = std::fs::remove_file(&dir);
        Ok(())
    }

    #[tokio::test]
    async fn migration_0018_refuses_history_violating_uniqueness() -> Result<()> {
        let (pool, dir) = pool_before_0018("violating").await?;
        seed_pre_0018_history(&pool, true).await?;
        let (_, sql) = SQLITE_MIGRATIONS
            .iter()
            .find(|(version, _)| *version == "0018_match_entry_claims.sql")
            .expect("0018 listed");
        // Meme ecriture proposee a deux lignes SUGGESTED : la
        // migration echoue en entier, rien n'est modifie en silence.
        let result = sqlx::raw_sql(&migration_sql("0018_match_entry_claims.sql", sql))
            .execute(&pool)
            .await;
        assert!(
            result.is_err(),
            "0018 doit refuser l'historique en violation"
        );
        // La transaction de migration reste ouverte sur erreur :
        // le runner propage et ferme, ce qui rollback. Meme geste ici.
        sqlx::query("ROLLBACK").execute(&pool).await?;
        let claims_table: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_master \
             WHERE type = 'table' AND name = 'match_entry_claims'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(claims_table, 0, "rollback complet de la migration");
        let suggestions: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM match_suggestions")
            .fetch_one(&pool)
            .await?;
        assert_eq!(suggestions, 4, "historique intact apres refus");
        pool.close().await;
        let _ = std::fs::remove_file(&dir);
        Ok(())
    }

    /// #105 (rebase sur #138) : 0020 s'applique sur une base déjà
    /// migrée jusqu'à 0019 (extraction v2 de main) avec historique
    /// v2 existant, sans le modifier ni créer de dossier rétroactif ;
    /// relance idempotente.
    #[tokio::test]
    async fn migration_0020_applies_over_0019_history() -> Result<()> {
        let dir = std::env::temp_dir().join("ohada-migration-0020-history.db");
        let _ = std::fs::remove_file(&dir);
        let file_url = format!("sqlite:{}", dir.display());
        let options =
            sqlx::sqlite::SqliteConnectOptions::from_str(&file_url)?.create_if_missing(true);
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options.clone())
            .await?;
        sqlx::query(&format!(
            "CREATE TABLE {MIGRATION_TABLE} (version TEXT PRIMARY KEY)"
        ))
        .execute(&pool)
        .await?;
        for (version, sql) in SQLITE_MIGRATIONS {
            if *version == SQLITE_VEC_MIGRATION || *version == "0020_proposal_blocked_cases.sql" {
                continue;
            }
            let rebuild = TABLE_REBUILD_MIGRATIONS.contains(version);
            if rebuild {
                sqlx::query("PRAGMA foreign_keys=OFF")
                    .execute(&pool)
                    .await?;
            }
            sqlx::raw_sql(&migration_sql(version, sql))
                .execute(&pool)
                .await
                .with_context(|| format!("applying migration {version}"))?;
            if rebuild {
                sqlx::query("PRAGMA foreign_keys=ON").execute(&pool).await?;
            }
        }
        // Historique fictif post-0019 : extraction v2 + normalisé +
        // proposition en attente, avant l'arrivée du tri BLOCKED.
        sqlx::raw_sql(
            "INSERT INTO tenants (id, name, country_code, created_at)
             VALUES ('tenant-tg', 'Cabinet fictif', 'TG', 'now');
             INSERT INTO journal_codes (tenant_id, code, label, kind)
             VALUES ('tenant-tg', 'HA', 'Achats', 'PURCHASES');
             INSERT INTO source_documents
               (id, tenant_id, channel, storage_uri, sha256, mime_type, received_at, document_subtype)
             VALUES ('doc-v2', 'tenant-tg', 'UPLOAD', '', 'sha-v2', 'application/pdf', 'now', 'invoice');
             INSERT INTO extractions
               (id, document_id, model, schema_version, payload_json, created_at, tenant_id)
             VALUES ('ext-v2', 'doc-v2', 'fictif', '2', '{}', 'now', 'tenant-tg');
             INSERT INTO extraction_normalized_v2
               (extraction_id, tenant_id, record_schema_version, normalized_json,
                fragment_pack_id, fragment_pack_version, fragment_content_hash, created_at)
             VALUES ('ext-v2', 'tenant-tg', '2', '{}', 'extraction-v2-tg', '1.0.0', 'sha256:fictif', 'now');
             INSERT INTO journal_entries
               (id, tenant_id, journal_code, entry_date, description, status, document_id, extraction_id, created_at)
             VALUES ('entry-v2', 'tenant-tg', 'HA', '2026-01-05', 'facture fictive', 'PENDING_HITL', 'doc-v2', 'ext-v2', 'now');
             INSERT INTO hitl_tasks
               (id, tenant_id, entry_id, document_id, status, created_at)
             VALUES ('task-v2', 'tenant-tg', 'entry-v2', 'doc-v2', 'OPEN', 'now');",
        )
        .execute(&pool)
        .await?;
        pool.close().await;

        run_migrations_with_vec_extension(&file_url, None).await?;
        let applied = applied_versions(&file_url).await?;
        assert!(applied.contains("0019_extraction_v2.sql"));
        assert!(applied.contains("0020_proposal_blocked_cases.sql"));
        // Relance : idempotente.
        run_migrations_with_vec_extension(&file_url, None).await?;
        assert_eq!(applied, applied_versions(&file_url).await?);

        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await?;
        let counts: (i64, i64, i64, i64) = sqlx::query_as(
            "SELECT (SELECT COUNT(*) FROM extraction_normalized_v2), \
                    (SELECT COUNT(*) FROM journal_entries WHERE status = 'PENDING_HITL'), \
                    (SELECT COUNT(*) FROM hitl_tasks WHERE status = 'OPEN'), \
                    (SELECT COUNT(*) FROM proposal_blocked_cases)",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(
            counts,
            (1, 1, 1, 0),
            "historique intact, aucun dossier rétroactif"
        );
        pool.close().await;
        let _ = std::fs::remove_file(&dir);
        Ok(())
    }

    /// #167 : 0027 s'applique sur une base migrée jusqu'à 0026
    /// avec invitations démo #164 préexistantes (active et
    /// consommée) et leur audit, sans les réécrire : `kind`
    /// jetable par défaut, code/expiration/consommation intacts,
    /// aucune habilitation opérateur rétroactive ; relance
    /// idempotente.
    #[tokio::test]
    async fn migration_0027_applies_over_0026_demo_history() -> Result<()> {
        let dir =
            std::env::temp_dir().join(format!("ohada-migration-0027-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&dir);
        let file_url = format!("sqlite:{}", dir.display());
        let options =
            sqlx::sqlite::SqliteConnectOptions::from_str(&file_url)?.create_if_missing(true);
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options.clone())
            .await?;
        sqlx::query(&format!(
            "CREATE TABLE {MIGRATION_TABLE} (version TEXT PRIMARY KEY)"
        ))
        .execute(&pool)
        .await?;
        for (version, sql) in SQLITE_MIGRATIONS {
            if *version == SQLITE_VEC_MIGRATION
                || *version == "0027_demo_link_operators.sql"
                || *version == "0028_demo_link_operator_targets_cascade.sql"
            {
                continue;
            }
            let rebuild = TABLE_REBUILD_MIGRATIONS.contains(version);
            if rebuild {
                sqlx::query("PRAGMA foreign_keys=OFF")
                    .execute(&pool)
                    .await?;
            }
            sqlx::raw_sql(&migration_sql(version, sql))
                .execute(&pool)
                .await
                .with_context(|| format!("applying migration {version}"))?;
            if rebuild {
                sqlx::query("PRAGMA foreign_keys=ON").execute(&pool).await?;
            }
        }
        // Historique fictif #164 : une invitation encore active,
        // une consommée, audit d'émission sans secret.
        sqlx::raw_sql(
            "INSERT INTO tenants (id, name, country_code, created_at)
             VALUES ('tenant-demo-hist', 'Démo fictive', 'TG', 'now');
             INSERT INTO browser_identities
               (id, issuer, subject, tenant_id, actor_id, display_email, scopes,
                disabled_at, created_at, updated_at)
             VALUES ('ident-hist-1', 'ohada-demo', 'inv-hist-1', 'tenant-demo-hist',
                     'demo-guest', NULL, 'read', NULL, 1000, 1000),
                    ('ident-hist-2', 'ohada-demo', 'inv-hist-2', 'tenant-demo-hist',
                     'demo-guest', NULL, 'read', NULL, 1000, 1000);
             INSERT INTO demo_invitations
               (id, code_hash, tenant_id, identity_id, created_at, expires_at,
                consumed_at, revoked_at, session_id_hash, claim_hash, claim_expires_at)
             VALUES ('inv-hist-1', 'hash-hist-1', 'tenant-demo-hist', 'ident-hist-1',
                     1000, 1900, NULL, NULL, NULL, NULL, NULL),
                    ('inv-hist-2', 'hash-hist-2', 'tenant-demo-hist', 'ident-hist-2',
                     1000, 1900, 1200, NULL, 'session-hist', NULL, NULL);
             INSERT INTO audit_log
               (id, tenant_id, actor, action, entity, entity_id, detail_json, at)
             VALUES ('audit-hist-1', 'tenant-demo-hist', 'operator', 'DEMO_ISSUED',
                     'DEMO_INVITATION', 'inv-hist-1', '{\"detail\":\"issued\"}', 'now');",
        )
        .execute(&pool)
        .await?;
        // 0027 appliquée seule, puis historique audit : un
        // opérateur avec cible légitime et une cible orpheline
        // (droit supprimé, cible laissée par l'ancienne FK).
        let sql_0027 = SQLITE_MIGRATIONS
            .iter()
            .find(|(version, _)| *version == "0027_demo_link_operators.sql")
            .map(|(_, sql)| *sql)
            .expect("0027 present");
        sqlx::raw_sql(&migration_sql("0027_demo_link_operators.sql", sql_0027))
            .execute(&pool)
            .await?;
        sqlx::raw_sql(
            "INSERT INTO browser_identities
               (id, issuer, subject, tenant_id, actor_id, display_email, scopes,
                disabled_at, created_at, updated_at)
             VALUES ('ident-op-hist', 'https://issuer.example.test', 'sub-op',
                     'tenant-demo-hist', 'alice', NULL, 'read', NULL, 1000, 1000),
                    ('ident-orphelin', 'https://issuer.example.test', 'sub-orphelin',
                     'tenant-demo-hist', 'bob', NULL, 'read', NULL, 1000, 1000);
             INSERT INTO demo_link_operators
               (identity_id, disabled_at, created_at, updated_at)
             VALUES ('ident-op-hist', NULL, 1000, 1000);
             INSERT INTO demo_link_operator_targets
               (identity_id, tenant_id, created_at)
             VALUES ('ident-op-hist', 'tenant-demo-hist', 1000),
                    ('ident-orphelin', 'tenant-demo-hist', 1000);",
        )
        .execute(&pool)
        .await?;
        pool.close().await;

        run_migrations_with_vec_extension(&file_url, None).await?;
        let applied = applied_versions(&file_url).await?;
        assert!(applied.contains("0026_browser_binding_locks.sql"));
        assert!(applied.contains("0027_demo_link_operators.sql"));
        assert!(applied.contains("0028_demo_link_operator_targets_cascade.sql"));
        run_migrations_with_vec_extension(&file_url, None).await?;
        assert_eq!(applied, applied_versions(&file_url).await?);

        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await?;
        type HistoryRow = (
            String,
            String,
            i64,
            i64,
            Option<i64>,
            String,
            Option<String>,
            Option<String>,
        );
        let rows: Vec<HistoryRow> = sqlx::query_as(
            "SELECT id, code_hash, created_at, expires_at, consumed_at, kind, \
                    parent_invitation_id, issued_by_actor \
             FROM demo_invitations ORDER BY id",
        )
        .fetch_all(&pool)
        .await?;
        assert_eq!(
            rows,
            vec![
                (
                    "inv-hist-1".to_owned(),
                    "hash-hist-1".to_owned(),
                    1000,
                    1900,
                    None,
                    "disposable".to_owned(),
                    None,
                    None,
                ),
                (
                    "inv-hist-2".to_owned(),
                    "hash-hist-2".to_owned(),
                    1000,
                    1900,
                    Some(1200),
                    "disposable".to_owned(),
                    None,
                    None,
                ),
            ],
            "historique #164 intact, jetable par défaut"
        );
        let counts: (i64, i64, i64) = sqlx::query_as(
            "SELECT (SELECT COUNT(*) FROM demo_link_operators), \
                    (SELECT COUNT(*) FROM demo_link_operator_targets), \
                    (SELECT COUNT(*) FROM audit_log WHERE id = 'audit-hist-1')",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(counts, (1, 1, 1), "orpheline supprimée, légitime gardée");
        // Cascade 0028 : supprimer le droit supprime sa cible.
        sqlx::query("DELETE FROM demo_link_operators WHERE identity_id = 'ident-op-hist'")
            .execute(&pool)
            .await?;
        let targets_left: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM demo_link_operator_targets")
                .fetch_one(&pool)
                .await?;
        assert_eq!(targets_left, 0, "cibles en cascade après 0028");
        pool.close().await;
        let _ = std::fs::remove_file(&dir);
        Ok(())
    }

    /// Lit `_schema_migrations` d'une base SQLite deja migree.
    /// Audit #197 (0038) : un historique portant déjà deux fiches
    /// même dossier + même NIF fait échouer la migration entière
    /// (version non enregistrée, données intactes, aucune fusion
    /// silencieuse) ; après arbitrage cabinet, elle s'applique et
    /// l'index refuse tout nouveau doublon.
    #[tokio::test]
    async fn sqlite_third_party_tax_id_unique_over_duplicate_history() -> Result<()> {
        let dir = std::env::temp_dir().join("ohada-migration-0038-test.db");
        let _ = std::fs::remove_file(&dir);
        let file_url = format!("sqlite:{}", dir.display());
        let options =
            sqlx::sqlite::SqliteConnectOptions::from_str(&file_url)?.create_if_missing(true);
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await?;
        sqlx::query(&format!(
            "CREATE TABLE IF NOT EXISTS {MIGRATION_TABLE} (version TEXT PRIMARY KEY)"
        ))
        .execute(&pool)
        .await?;
        for (version, sql) in SQLITE_MIGRATIONS {
            if *version > "0034_hitl_reason_fiscal_identity_sqlite.sql"
                || *version == SQLITE_VEC_MIGRATION
            {
                continue;
            }
            sqlx::raw_sql(&migration_sql(version, sql))
                .execute(&pool)
                .await?;
        }
        sqlx::raw_sql(
            "INSERT INTO tenants (id, name, country_code, created_at)
             VALUES ('tenant-dup-197', 'Cabinet fictif', 'TG', 'now');
             INSERT INTO third_parties (id, tenant_id, kind, name, tax_id, created_at)
             VALUES ('tp-dup-1', 'tenant-dup-197', 'SUPPLIER', 'Un Fictif', 'NIF-DUP', 'now'),
                    ('tp-dup-2', 'tenant-dup-197', 'CUSTOMER', 'Deux Fictif', ' NIF-DUP ', 'now');",
        )
        .execute(&pool)
        .await?;
        drop(pool);
        let failed = run_migrations_with_vec_extension(&file_url, None).await;
        assert!(failed.is_err(), "doublon historique : migration refusée");
        let applied = applied_versions(&file_url).await?;
        assert!(!applied.contains("0038_third_party_tax_id_unique.sql"));
        // Arbitrage cabinet : le doublon est corrigé, reprise OK.
        let options =
            sqlx::sqlite::SqliteConnectOptions::from_str(&file_url)?.create_if_missing(true);
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await?;
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM third_parties")
            .fetch_one(&pool)
            .await?;
        assert_eq!(count, 2, "aucune fiche fusionnée/supprimée en silence");
        sqlx::query("UPDATE third_parties SET tax_id = NULL WHERE id = 'tp-dup-2'")
            .execute(&pool)
            .await?;
        drop(pool);
        run_migrations_with_vec_extension(&file_url, None).await?;
        let applied = applied_versions(&file_url).await?;
        assert!(applied.contains("0038_third_party_tax_id_unique.sql"));
        let _ = std::fs::remove_file(&dir);
        Ok(())
    }

    async fn applied_versions(database_url: &str) -> Result<HashSet<String>> {
        let options =
            sqlx::sqlite::SqliteConnectOptions::from_str(database_url)?.create_if_missing(true);
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await?;
        let versions: Vec<String> = sqlx::query_scalar("SELECT version FROM _schema_migrations")
            .fetch_all(&pool)
            .await?;
        Ok(versions.into_iter().collect())
    }
}
