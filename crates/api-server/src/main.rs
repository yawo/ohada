use anyhow::{Context, Result};
use api_server::{
    connect_database, ensure_whatsapp_meta_tenant, parse_copilot_config, parse_cors_origins,
    parse_demo_auth_config, parse_google_auth_config, parse_sn_enabled, parse_tenant_credentials,
    parse_wave_config, parse_whatsapp_intake_config, parse_whatsapp_meta_config,
    resolve_bind_address, router, run_migrations, seed_accounts, AppState,
};
use std::env;

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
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
    // #112 : flag SN fermé par défaut, valeur illisible = démarrage bloqué.
    // #163 : connexion Google désactivée par défaut ; flag ouvert
    // avec configuration incomplète/invalide = démarrage bloqué,
    // avant toute opération DB. Le secret vient de l'environnement
    // (Secret Manager en préprod), jamais du dépôt ni des logs.
    let google_auth = parse_google_auth_config(|name| match env::var(name) {
        Ok(value) => Some(value),
        Err(env::VarError::NotPresent) => None,
        Err(_) => Some(String::new()),
    })
    .map_err(|error| anyhow::anyhow!("invalid startup configuration: {error}"))?;
    // #164 : lien de démo désactivé par défaut ; flag ouvert avec
    // origine ou liste de tenants fictifs invalide = démarrage
    // bloqué, avant toute opération DB.
    let demo_auth = parse_demo_auth_config(|name| match env::var(name) {
        Ok(value) => Some(value),
        Err(env::VarError::NotPresent) => None,
        Err(_) => Some(String::new()),
    })
    .map_err(|error| anyhow::anyhow!("invalid startup configuration: {error}"))?;
    // #174 : synchronisation Wave fermée par défaut ; flag illisible
    // ou URL de base invalide = démarrage bloqué, avant toute
    // opération DB. La clé vient de l'environnement (Secret Manager
    // en préprod), jamais du dépôt ni des logs ; flag ouvert sans
    // clé, la route répond 503 WAVE_SYNC_NOT_CONFIGURED.
    let wave_config = parse_wave_config(|name| match env::var(name) {
        Ok(value) => Some(value),
        Err(env::VarError::NotPresent) => None,
        Err(_) => Some(String::new()),
    })
    .map_err(|error| anyhow::anyhow!("invalid startup configuration: {error}"))?;
    // #176 : canal WhatsApp fermé par défaut ; flag/quota
    // illisibles ou flag ouvert sans secret >= 32 octets =
    // démarrage bloqué, avant toute opération DB. Le secret vient
    // de l'environnement, jamais du dépôt ni des logs.
    let whatsapp_intake = parse_whatsapp_intake_config(|name| match env::var(name) {
        Ok(value) => Some(value),
        Err(env::VarError::NotPresent) => None,
        Err(_) => Some(String::new()),
    })
    .map_err(|error| anyhow::anyhow!("invalid startup configuration: {error}"))?;
    // #179 : connecteur Meta fermé par défaut ; flag illisible ou
    // flag ouvert sans App Secret, verify token (>= 32 caractères),
    // access token, tenant destinataire ou secret d'intake #176 =
    // démarrage bloqué, avant toute opération DB. Secrets
    // d'environnement uniquement, jamais du dépôt ni des logs.
    let whatsapp_meta = parse_whatsapp_meta_config(|name| match env::var(name) {
        Ok(value) => Some(value),
        Err(env::VarError::NotPresent) => None,
        Err(_) => Some(String::new()),
    })
    .map_err(|error| anyhow::anyhow!("invalid startup configuration: {error}"))?;
    // #221 : Copilot en lecture fermé par défaut ; flag ou plafond
    // illisible, ou flag ouvert sans client Gemini exploitable =
    // démarrage bloqué, avant toute opération DB. L'activation en
    // préprod reste à l'accord de l'utilisateur.
    let copilot_config = parse_copilot_config(|name| match env::var(name) {
        Ok(value) => Some(value),
        Err(env::VarError::NotPresent) => None,
        Err(_) => Some(String::new()),
    })
    .map_err(|error| anyhow::anyhow!("invalid startup configuration: {error}"))?;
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
    let pool_for_whatsapp_meta = pool.clone();
    // Plan comptable : seed idempotent depuis le catalogue embarqué,
    // après les migrations et avant de servir. Sans comptes, le ledger
    // rejette toute écriture (`unknown account`) ; un échec ici avorte
    // le démarrage plutôt que de servir un ledger inutilisable.
    let seeded = seed_accounts(&pool).await?;
    eprintln!("seeded {seeded} accounts from embedded SYSCOHADA catalog");
    let mut state = AppState::new(pool, token_hash_key)?
        .with_sn_enabled(sn_enabled)
        .with_wave_config(wave_config)
        .with_copilot_config(copilot_config)
        .with_whatsapp_intake(whatsapp_intake)
        .with_whatsapp_meta(whatsapp_meta.clone())
        .with_google_auth(google_auth)?
        .with_demo_auth(demo_auth)?;
    if let Some(credentials) = credentials {
        state.bootstrap_tokens(credentials).await?;
    }
    // #179 : flag Meta ouvert, le tenant destinataire doit exister
    // (après migrations et bootstrap éventuel), sinon démarrage
    // refusé avant de servir.
    ensure_whatsapp_meta_tenant(&pool_for_whatsapp_meta, &whatsapp_meta).await?;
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
    // Nettoyage démo + verrous de liaison (#164/#166) hors chemin
    // public : démarrage puis chaque heure, flag démo ouvert ou
    // fermé (callback Google et déconnexion créent des lignes de
    // verrou même flag fermé). Plusieurs instances peuvent purger
    // en parallèle (DELETE idempotents bornés à la rétention).
    {
        let state = state.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(3600));
            loop {
                interval.tick().await;
                if !api_server::purge_demo_records_once(&state).await {
                    eprintln!("warning: demo purge failed");
                }
            }
        });
    }
    let listener = tokio::net::TcpListener::bind(address).await?;
    // ConnectInfo : adresse du pair pour le quota démo par source
    // (repli quand X-Forwarded-For est inexploitable).
    axum::serve(
        listener,
        router(state).into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .await?;
    Ok(())
}
