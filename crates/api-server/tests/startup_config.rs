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
