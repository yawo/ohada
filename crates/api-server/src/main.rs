use anyhow::{Context, Result};
use api_server::{
    connect_database, parse_cors_origins, parse_sn_enabled, parse_tenant_credentials,
    resolve_bind_address, router, run_migrations, seed_accounts, AppState,
};
use std::env;

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    // Enrôlement administré Google (#163), opérateur uniquement :
    // api-server google-identity enroll --subject <sub> --tenant <id>
    //   --actor <acteur> --scopes read[,hitl] [--email-hint <courriel>]
    // api-server google-identity disable --subject <sub>
    // Le sub est confirmé hors navigateur ; aucun lien côté navigateur.
    if args.first().is_some_and(|arg| arg == "google-identity") {
        return google_identity_cli(&args[1..]).await;
    }
    if !args.is_empty() {
        anyhow::ensure!(
            args.len() == 2 && args[0] == "--build-vertex-catalog",
            "usage: api-server [--build-vertex-catalog CATALOG.json]"
        );
        let catalog = std::path::PathBuf::from(&args[1]);
        let snapshot = tokio::task::spawn_blocking(move || {
            api_server::build_vertex_catalog_snapshot(&catalog)
        })
        .await??;
        println!("{snapshot}");
        return Ok(());
    }
    // Config extraction/provider invalide = démarrage bloqué (#138),
    // avant toute opération DB, indépendamment des clés provider.
    api_server::ingestion::ExtractionVersion::validate_startup_env()
        .map_err(|error| anyhow::anyhow!("invalid startup configuration: {error}"))?;
    // Connexion Google (#163) : désactivée par défaut, configuration
    // incomplète/invalide = démarrage bloqué avant toute opération DB.
    let google_auth = api_server::google_auth::google_auth_from_env()
        .map_err(|error| anyhow::anyhow!("invalid startup configuration: {error}"))?;
    // #112 : flag SN fermé par défaut, valeur illisible = démarrage bloqué.
    let sn_enabled = match env::var("OHADA_SN_ENABLED") {
        Ok(value) => parse_sn_enabled(Some(&value))?,
        Err(env::VarError::NotPresent) => parse_sn_enabled(None)?,
        Err(error) => anyhow::bail!("OHADA_SN_ENABLED unreadable: {error}"),
    };
    let database_url = env::var("DATABASE_URL").context("DATABASE_URL must be set")?;
    let address = resolve_bind_address(
        env::var("API_BIND_ADDR").ok().as_deref(),
        env::var("PORT").ok().as_deref(),
    )?;
    let token_hash_key = env::var("API_TOKEN_HASH_KEY")
        .context("API_TOKEN_HASH_KEY must be set to a stable secret of at least 32 bytes")?
        .into_bytes();
    // Les migrations s'appliquent au demarrage, avant de servir : meme
    // fichiers et meme ordre que `scripts/migrate.py` (SQLite en dev,
    // PostgreSQL 17 + pgvector en production via DATABASE_URL).
    run_migrations(&database_url).await?;
    let credentials = env::var("API_TENANT_TOKENS")
        .ok()
        .map(|value| parse_tenant_credentials(&value))
        .transpose()?;
    let pool = connect_database(&database_url).await?;
    // Plan comptable : seed idempotent depuis le catalogue embarqué,
    // après les migrations et avant de servir. Sans comptes, le ledger
    // rejette toute écriture (`unknown account`) ; un échec ici avorte
    // le démarrage plutôt que de servir un ledger inutilisable.
    let seeded = seed_accounts(&pool).await?;
    eprintln!("seeded {seeded} accounts from embedded SYSCOHADA catalog");
    let mut state = AppState::new(pool, token_hash_key)?.with_sn_enabled(sn_enabled);
    if let Some(google_auth) = google_auth {
        eprintln!("google sign-in enabled (form_post, preauthorized identities only)");
        state = state.with_google_auth(google_auth);
    }
    if let Some(credentials) = credentials {
        state.bootstrap_tokens(credentials).await?;
    }
    // Without provider credentials, the server still starts,
    // but POST /documents answers 503.
    let storage_dir = env::var("STORAGE_DIR").unwrap_or_else(|_| "storage".to_owned());
    state = state.with_storage_dir(storage_dir.clone().into());
    // CORS : origines du frontend autorisees (`CORS_ALLOWED_ORIGINS`,
    // separees par des virgules). Vide par defaut : quand le frontend et
    // l'API sont servis sur deux origines, il faut la renseigner avec
    // l'origine exacte du frontend, sinon le navigateur bloque les appels.
    let cors_env = env::var("CORS_ALLOWED_ORIGINS").ok();
    let cors_origins = parse_cors_origins(cors_env.as_deref());
    if cors_env
        .as_deref()
        .is_some_and(|value| !value.trim().is_empty())
        && cors_origins.is_empty()
    {
        eprintln!(
            "warning: CORS_ALLOWED_ORIGINS set but no valid origin parsed; cross-origin requests stay blocked"
        );
    }
    state = state.with_cors_origins(cors_origins);
    // Frontend servi par le meme service (meme origine, zero CORS) :
    // FRONTEND_DIST_DIR, sinon emplacements usuels si index.html existe.
    let frontend_dist = std::env::var("FRONTEND_DIST_DIR")
        .map(std::path::PathBuf::from)
        .ok()
        .or_else(|| {
            ["/app/frontend/dist", "frontend/dist"]
                .into_iter()
                .map(std::path::PathBuf::from)
                .find(|dist| dist.join("index.html").is_file())
        });
    if let Some(dist) = frontend_dist {
        eprintln!("serving frontend from {}", dist.display());
        state = state.with_frontend_dist(dist);
    }
    // reqwest's blocking clients start their own runtime. Construct them
    // outside the async context, just like the calls made by the pipeline.
    let ingestion = tokio::task::spawn_blocking(move || {
        api_server::ingestion::Ingestion::from_env(storage_dir.into())
    })
    .await
    .context("document ingestion initialization task failed")?;
    match ingestion {
        Ok(ingestion) => state = state.with_ingestion(ingestion),
        Err(error) => eprintln!("warning: document ingestion disabled: {error}"),
    }
    // Ingestion durable (#107) : reprise automatique des documents
    // interrompus ou en échec (backoff respecté), au démarrage puis
    // chaque minute. Les revendications d'étapes sont atomiques, donc
    // plusieurs instances peuvent scanner sans doublon.
    {
        let state = state.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(60));
            loop {
                interval.tick().await;
                let completed = api_server::ingestion::resume_pending_ingestions(&state).await;
                if completed > 0 {
                    eprintln!("ingestion resume scan completed {completed} document(s)");
                }
            }
        });
    }
    let listener = tokio::net::TcpListener::bind(address).await?;
    axum::serve(listener, router(state)).await?;
    Ok(())
}

fn cli_flag(args: &[std::ffi::OsString], name: &str) -> Option<String> {
    args.windows(2)
        .find(|pair| pair[0] == name)
        .map(|pair| pair[1].to_string_lossy().into_owned())
}

async fn google_identity_cli(args: &[std::ffi::OsString]) -> Result<()> {
    let action = args
        .first()
        .map(|arg| arg.to_string_lossy().into_owned())
        .unwrap_or_default();
    let database_url = env::var("DATABASE_URL")
        .context("DATABASE_URL must be set (sqlite:... or postgres://...)")?;
    api_server::run_migrations(&database_url).await?;
    let pool = api_server::connect_database(&database_url).await?;
    let subject = cli_flag(args, "--subject")
        .context("usage: google-identity enroll|disable --subject <sub> ...")?;
    match action.as_str() {
        "enroll" => {
            let tenant = cli_flag(args, "--tenant").context("--tenant is required")?;
            let actor = cli_flag(args, "--actor").context("--actor is required")?;
            let scopes = cli_flag(args, "--scopes").unwrap_or_else(|| "read".to_owned());
            let email_hint = cli_flag(args, "--email-hint");
            api_server::google_auth::enroll_identity(
                &pool,
                &subject,
                &tenant,
                &actor,
                &scopes,
                email_hint.as_deref(),
            )
            .await?;
            println!("identity enrolled for tenant {tenant} actor {actor} scopes {scopes}");
            Ok(())
        }
        "disable" => {
            let revoked = api_server::google_auth::disable_identity(&pool, &subject).await?;
            println!("identity disabled, {revoked} session(s) revoked");
            Ok(())
        }
        _ => anyhow::bail!("usage: google-identity enroll|disable --subject <sub> ..."),
    }
}
