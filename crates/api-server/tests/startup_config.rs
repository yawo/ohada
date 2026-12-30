//! #138 (2e revue) : démarrage réel du binaire — config invalide
//! refusée avant toute opération DB, sans clés provider ; profil
//! fictif valide accepté par le contrôle de config.

use std::process::Command;

fn run(envs: &[(&str, &str)]) -> std::process::Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_api-server"));
    command
        .env_clear()
        .env(
            "DATABASE_URL",
            "sqlite:///nonexistent-dir-138/ohada.db?mode=rwc",
        )
        .env("API_TOKEN_HASH_KEY", "x".repeat(32));
    for (key, value) in envs {
        command.env(key, value);
    }
    command.output().expect("binary runs")
}

#[test]
fn invalid_selector_refused_before_database() {
    let output = run(&[("OHADA_EXTRACTION_VERSION", "v3")]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("invalid startup configuration"),
        "stderr : {stderr}"
    );
    assert!(stderr.contains("OHADA_EXTRACTION_VERSION"), "{stderr}");
}

#[test]
fn invalid_profile_refused_even_with_explicit_selector() {
    let output = run(&[
        ("OHADA_PROFILE", "inconnu"),
        ("OHADA_EXTRACTION_VERSION", "v2"),
    ]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("invalid startup configuration"), "{stderr}");
    assert!(stderr.contains("OHADA_PROFILE"), "{stderr}");
}

#[cfg(unix)]
#[test]
fn non_utf8_values_refused_before_database() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    // #140 revue : présent mais non UTF-8 ≠ absent. Le défaut v2 ne
    // doit jamais s'activer sur un sélecteur illisible, et profil /
    // provider illisibles sont refusés avant la DB.
    let invalid = OsString::from_vec(vec![0xff, 0xfe]);
    for (key, extra) in [
        ("OHADA_PROFILE", None),
        ("OHADA_EXTRACTION_VERSION", None),
        // Provider illisible même avec sélecteur v2 valide.
        (
            "OHADA_AI_PROVIDER",
            Some(("OHADA_EXTRACTION_VERSION", "v2")),
        ),
    ] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_api-server"));
        command
            .env_clear()
            .env(
                "DATABASE_URL",
                "sqlite:///nonexistent-dir-140/ohada.db?mode=rwc",
            )
            .env("API_TOKEN_HASH_KEY", "x".repeat(32))
            .env(key, &invalid);
        if let Some((extra_key, extra_value)) = extra {
            command.env(extra_key, extra_value);
        }
        let output = command.output().expect("binary runs");
        assert!(!output.status.success(), "{key} non UTF-8 accepté");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("invalid startup configuration"),
            "{key} : {stderr}"
        );
        assert!(stderr.contains(key), "{key} : {stderr}");
    }
}

#[test]
fn fictitious_profile_passes_config_control() {
    // Config valide : l'échec vient ensuite de la DB injoignable,
    // pas du contrôle de config — le profil fictif est sélectionné.
    let output = run(&[("OHADA_PROFILE", "fictitious-test")]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !stderr.contains("invalid startup configuration"),
        "stderr : {stderr}"
    );
}

#[test]
fn google_auth_invalid_config_refused_before_database() {
    // #163 : flag illisible, flag ouvert incomplet, origine publique
    // non exacte et TTL hors bornes bloquent le démarrage.
    for envs in [
        vec![("OHADA_GOOGLE_AUTH_ENABLED", "oui")],
        vec![("OHADA_GOOGLE_AUTH_ENABLED", "true")],
        vec![
            ("OHADA_GOOGLE_AUTH_ENABLED", "true"),
            ("GOOGLE_OIDC_ISSUER", "https://accounts.google.com"),
            ("GOOGLE_OIDC_CLIENT_ID", "client-test"),
            ("GOOGLE_OIDC_CLIENT_SECRET", "secret-test"),
            ("OHADA_PUBLIC_ORIGIN", "http://app.example.test"),
        ],
        vec![
            ("OHADA_GOOGLE_AUTH_ENABLED", "true"),
            ("GOOGLE_OIDC_ISSUER", "https://accounts.google.com"),
            ("GOOGLE_OIDC_CLIENT_ID", "client-test"),
            ("GOOGLE_OIDC_CLIENT_SECRET", "secret-test"),
            ("OHADA_PUBLIC_ORIGIN", "https://app.example.test"),
            ("OHADA_BROWSER_SESSION_TTL_SECONDS", "60"),
        ],
    ] {
        let output = run(&envs);
        assert!(!output.status.success(), "{envs:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("invalid startup configuration"),
            "{envs:?} : {stderr}"
        );
        assert!(!stderr.contains("secret-test"), "secret journalisé");
    }
}

#[test]
fn google_auth_disabled_or_valid_passes_config_control() {
    // Rollback par flag : désactivé, les autres variables sont
    // ignorées ; activé complet, l'échec vient de la DB injoignable.
    for envs in [
        vec![
            ("OHADA_GOOGLE_AUTH_ENABLED", "false"),
            ("OHADA_PUBLIC_ORIGIN", "pas-une-origine"),
        ],
        vec![
            ("OHADA_GOOGLE_AUTH_ENABLED", "true"),
            ("GOOGLE_OIDC_ISSUER", "https://accounts.google.com"),
            ("GOOGLE_OIDC_CLIENT_ID", "client-test"),
            ("GOOGLE_OIDC_CLIENT_SECRET", "secret-test"),
            ("OHADA_PUBLIC_ORIGIN", "https://app.example.test"),
        ],
    ] {
        let output = run(&envs);
        assert!(!output.status.success(), "{envs:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            !stderr.contains("invalid startup configuration"),
            "{envs:?} : {stderr}"
        );
    }
}

#[test]
fn demo_link_invalid_config_refused_before_database() {
    // #164 : flag illisible, flag ouvert incomplet, origine non
    // exacte et liste de tenants vide bloquent le démarrage.
    for envs in [
        vec![("OHADA_DEMO_LINK_ENABLED", "oui")],
        vec![("OHADA_DEMO_LINK_ENABLED", "true")],
        vec![
            ("OHADA_DEMO_LINK_ENABLED", "true"),
            ("OHADA_PUBLIC_ORIGIN", "http://app.example.test"),
            ("OHADA_DEMO_TENANT_IDS", "tenant-demo"),
        ],
        vec![
            ("OHADA_DEMO_LINK_ENABLED", "true"),
            ("OHADA_PUBLIC_ORIGIN", "https://app.example.test"),
            ("OHADA_DEMO_TENANT_IDS", " , "),
        ],
        vec![
            ("OHADA_DEMO_LINK_ENABLED", "true"),
            ("OHADA_PUBLIC_ORIGIN", "https://app.example.test"),
            ("OHADA_DEMO_TENANT_IDS", "tenant-demo"),
            ("OHADA_DEMO_TRUST_X_FORWARDED_FOR", "oui"),
        ],
    ] {
        let output = run(&envs);
        assert!(!output.status.success(), "{envs:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("invalid startup configuration"),
            "{envs:?} : {stderr}"
        );
    }
    // Désactivé : les autres variables sont ignorées (rollback).
    let output = run(&[
        ("OHADA_DEMO_LINK_ENABLED", "false"),
        ("OHADA_DEMO_TENANT_IDS", "pas une liste"),
    ]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !stderr.contains("invalid startup configuration"),
        "stderr : {stderr}"
    );
}

#[test]
fn wave_invalid_config_refused_before_database() {
    // #174 : flag illisible et URL de base invalide (flag ouvert)
    // bloquent le démarrage avant toute opération DB, sans journaliser
    // la clé.
    for envs in [
        vec![("OHADA_WAVE_ENABLED", "oui")],
        vec![
            ("OHADA_WAVE_ENABLED", "true"),
            ("OHADA_WAVE_API_KEY", "cle-fictive-wave"),
            ("OHADA_WAVE_BASE_URL", "wave.example.test"),
        ],
        vec![
            ("OHADA_WAVE_ENABLED", "true"),
            ("OHADA_WAVE_API_KEY", "cle-fictive-wave"),
            ("OHADA_WAVE_BASE_URL", "https://user:pass@wave.example.test"),
        ],
        vec![
            ("OHADA_WAVE_ENABLED", "true"),
            ("OHADA_WAVE_API_KEY", "cle-fictive-wave"),
            ("OHADA_WAVE_BASE_URL", "https://wave.example.test/?cle=1"),
        ],
    ] {
        let output = run(&envs);
        assert!(!output.status.success(), "{envs:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("invalid startup configuration"),
            "{envs:?} : {stderr}"
        );
        assert!(stderr.contains("OHADA_WAVE"), "{envs:?} : {stderr}");
        assert!(!stderr.contains("cle-fictive-wave"), "clé journalisée");
    }
}

#[test]
fn wave_disabled_or_open_unconfigured_passes_config_control() {
    // Flag fermé : clé/URL ignorées (rollback). Flag ouvert sans clé
    // ou sans URL : démarrage accepté, la route répondra 503
    // WAVE_SYNC_NOT_CONFIGURED. L'échec vient ensuite de la DB.
    for envs in [
        vec![
            ("OHADA_WAVE_ENABLED", "false"),
            ("OHADA_WAVE_BASE_URL", "pas-une-url"),
        ],
        vec![("OHADA_WAVE_ENABLED", "true")],
        vec![
            ("OHADA_WAVE_ENABLED", "true"),
            ("OHADA_WAVE_API_KEY", "cle-fictive-wave"),
            ("OHADA_WAVE_BASE_URL", "http://127.0.0.1:9"),
        ],
    ] {
        let output = run(&envs);
        assert!(!output.status.success(), "{envs:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            !stderr.contains("invalid startup configuration"),
            "{envs:?} : {stderr}"
        );
        assert!(!stderr.contains("cle-fictive-wave"), "clé journalisée");
    }
}

#[test]
fn whatsapp_intake_invalid_config_refused_before_database() {
    // #176 : flag illisible, quota illisible/non positif, flag
    // ouvert sans secret ou secret < 32 octets bloquent le
    // démarrage, avant toute opération DB, sans journaliser le
    // secret.
    for envs in [
        vec![("OHADA_WHATSAPP_INTAKE_ENABLED", "oui")],
        vec![("OHADA_WHATSAPP_INTAKE_ENABLED", "true")],
        vec![
            ("OHADA_WHATSAPP_INTAKE_ENABLED", "true"),
            ("OHADA_WHATSAPP_INTAKE_SECRET", "secret-court-fictif"),
        ],
        vec![("OHADA_WHATSAPP_INTAKE_MAX_PER_HOUR", "beaucoup")],
        vec![("OHADA_WHATSAPP_INTAKE_MAX_PER_HOUR", "0")],
        vec![("OHADA_WHATSAPP_INTAKE_MAX_PER_HOUR", "-1")],
    ] {
        let output = run(&envs);
        assert!(!output.status.success(), "{envs:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("invalid startup configuration"),
            "{envs:?} : {stderr}"
        );
        assert!(
            stderr.contains("OHADA_WHATSAPP_INTAKE"),
            "{envs:?} : {stderr}"
        );
        assert!(!stderr.contains("secret-court-fictif"), "secret journalisé");
    }
}

#[test]
fn whatsapp_intake_disabled_or_valid_passes_config_control() {
    // Rollback par flag : désactivé, le secret est ignoré ;
    // activé avec secret >= 32 octets, l'échec vient ensuite de
    // la DB injoignable, pas du contrôle de config.
    for envs in [
        vec![
            ("OHADA_WHATSAPP_INTAKE_ENABLED", "false"),
            ("OHADA_WHATSAPP_INTAKE_SECRET", "court"),
        ],
        vec![
            ("OHADA_WHATSAPP_INTAKE_ENABLED", "true"),
            (
                "OHADA_WHATSAPP_INTAKE_SECRET",
                "secret-intake-fictif-32-octets-minimum",
            ),
            ("OHADA_WHATSAPP_INTAKE_MAX_PER_HOUR", "30"),
        ],
    ] {
        let output = run(&envs);
        assert!(!output.status.success(), "{envs:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            !stderr.contains("invalid startup configuration"),
            "{envs:?} : {stderr}"
        );
        assert!(
            !stderr.contains("secret-intake-fictif"),
            "secret journalisé"
        );
    }
}

#[test]
fn whatsapp_meta_invalid_config_refused_before_database() {
    // #179 : flag illisible, ou flag ouvert sans App Secret, verify
    // token (>= 32 caractères), access token, tenant ou secret
    // d'intake #176 bloquent le démarrage, avant toute opération
    // DB, sans journaliser aucun secret.
    let valid: Vec<(&str, &str)> = vec![
        ("OHADA_WHATSAPP_META_ENABLED", "true"),
        ("OHADA_WHATSAPP_META_APP_SECRET", "app-secret-fictif-179"),
        (
            "OHADA_WHATSAPP_META_VERIFY_TOKEN",
            "verify-token-fictif-179-32-caracteres",
        ),
        (
            "OHADA_WHATSAPP_META_ACCESS_TOKEN",
            "access-token-fictif-179",
        ),
        ("OHADA_WHATSAPP_META_TENANT_ID", "tenant-a"),
        (
            "OHADA_WHATSAPP_INTAKE_SECRET",
            "secret-intake-fictif-32-octets-minimum",
        ),
    ];
    let mut cases: Vec<Vec<(&str, &str)>> = vec![vec![("OHADA_WHATSAPP_META_ENABLED", "oui")]];
    for missing in [
        "OHADA_WHATSAPP_META_APP_SECRET",
        "OHADA_WHATSAPP_META_VERIFY_TOKEN",
        "OHADA_WHATSAPP_META_ACCESS_TOKEN",
        "OHADA_WHATSAPP_META_TENANT_ID",
        "OHADA_WHATSAPP_INTAKE_SECRET",
    ] {
        cases.push(
            valid
                .iter()
                .copied()
                .filter(|(name, _)| *name != missing)
                .collect(),
        );
    }
    let mut short_verify = valid.clone();
    short_verify[2].1 = "court-fictif";
    cases.push(short_verify);
    for envs in cases {
        let output = run(&envs);
        assert!(!output.status.success(), "{envs:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("invalid startup configuration"),
            "{envs:?} : {stderr}"
        );
        assert!(stderr.contains("OHADA_WHATSAPP"), "{envs:?} : {stderr}");
        for secret in [
            "app-secret-fictif",
            "verify-token-fictif",
            "access-token-fictif",
            "secret-intake-fictif",
            "court-fictif",
        ] {
            assert!(!stderr.contains(secret), "secret journalisé : {stderr}");
        }
    }
}

#[test]
fn whatsapp_meta_disabled_or_valid_passes_config_control() {
    // Rollback par flag : désactivé, le reste est ignoré ; activé
    // avec la configuration complète fictive, l'échec vient ensuite
    // de la DB injoignable, pas du contrôle de config.
    for envs in [
        vec![
            ("OHADA_WHATSAPP_META_ENABLED", "false"),
            ("OHADA_WHATSAPP_META_VERIFY_TOKEN", "court"),
        ],
        vec![
            ("OHADA_WHATSAPP_META_ENABLED", "true"),
            ("OHADA_WHATSAPP_META_APP_SECRET", "app-secret-fictif-179"),
            (
                "OHADA_WHATSAPP_META_VERIFY_TOKEN",
                "verify-token-fictif-179-32-caracteres",
            ),
            (
                "OHADA_WHATSAPP_META_ACCESS_TOKEN",
                "access-token-fictif-179",
            ),
            ("OHADA_WHATSAPP_META_TENANT_ID", "tenant-a"),
            (
                "OHADA_WHATSAPP_INTAKE_SECRET",
                "secret-intake-fictif-32-octets-minimum",
            ),
            ("OHADA_WHATSAPP_META_PHONE_NUMBER_ID", "123456789"),
            ("OHADA_WHATSAPP_META_ALLOWED_SENDERS", "+22890000000"),
        ],
    ] {
        let output = run(&envs);
        assert!(!output.status.success(), "{envs:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            !stderr.contains("invalid startup configuration"),
            "{envs:?} : {stderr}"
        );
        assert!(
            !stderr.contains("fictif-179"),
            "secret journalisé : {stderr}"
        );
    }
}

#[test]
fn copilot_invalid_config_refused_before_database() {
    // #221 : flag illisible, plafond illisible ou nul, flag ouvert
    // sans client Gemini exploitable (aucune clé dans l'env de
    // test) bloquent le démarrage avant la DB.
    for envs in [
        vec![("OHADA_COPILOT_ENABLED", "oui")],
        vec![("OHADA_COPILOT_DAILY_QUESTIONS", "beaucoup")],
        vec![("OHADA_COPILOT_DAILY_QUESTIONS", "0")],
        vec![("OHADA_COPILOT_ENABLED", "true")],
        vec![
            ("OHADA_COPILOT_ENABLED", "true"),
            ("OHADA_AI_PROVIDER", "autre"),
        ],
    ] {
        let output = run(&envs);
        assert!(!output.status.success(), "{envs:?} accepté");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("invalid startup configuration"),
            "{envs:?} : {stderr}"
        );
        assert!(
            stderr.contains("OHADA_COPILOT") || stderr.contains("OHADA_AI_PROVIDER"),
            "{envs:?} : {stderr}"
        );
    }
}
