//! Intégration #111 : un pack **brouillon injecté dans le test**
//! (contenus construits ici, aucun fichier du dépôt, aucun branchement
//! au flux courant) portant des mappings TVA non vérifiés.
//!
//! Ce que ce test démontre, et seulement cela :
//! 1. le manifeste brouillon injecté se charge avec ses contenus ;
//! 2. l'usage automatique de chaque mapping non vérifié est refusé ;
//! 3. le routage part en revue humaine (`Routing::Hitl`) même à
//!    confiance maximale, avec un motif bloquant sérialisable —
//!    code, sévérité, identifiant et détail — donc affichable tel
//!    quel en revue humaine.
//!
//! Il ne démontre ni un écran/API HITL, ni le flux courant : les
//! packs brouillons v2 ne sont pas branchés dessus et aucune règle
//! n'est activée (voir `docs/fiscal-validation.md` § 5). Le parcours
//! normal jusqu'au détail de la tâche de revue est démontré par le
//! test API `injected_draft_pack_unverified_vat_mappings_block_entry_and_show_in_task_detail`.

use core_accounting::country_pack::{
    sha256_content_hash, AccountingRegime, CountryPackCurrency, CountryPackManifest,
    CountryPackRuleFiles, CountryPackStatus, RuleFileReference, VatAccountMappingBook,
    VatMappingRole, VatMappingUseRefusal,
};
use core_accounting::model::{
    ConfidenceBp, CountryCode, HitlReasonCode, Routing, Severity, DEFAULT_CONFIDENCE_THRESHOLD_BP,
};

const TAX_RULES_PATH: &str = "country-packs/tg/tg-test-draft/tax_rules.yaml";
const HITL_POLICIES_PATH: &str = "country-packs/tg/tg-test-draft/hitl_policies.yaml";
const JOURNAL_CODES_PATH: &str = "country-packs/tg/tg-test-draft/journal_codes.yaml";
const VAT_MAPPINGS_PATH: &str = "country-packs/tg/tg-test-draft/vat_account_mappings.yaml";

/// Règle fiscale neutre et vérifiée : elle isole le blocage sur les
/// seuls mappings TVA non vérifiés du pack injecté.
const TAX_RULES_YAML: &str = "\
version: 1
country: TG
rules:
  - id: TEST_E_INVOICE
    country: TG
    kind: E_INVOICE
    rate_bp: null
    amount_xof: null
    effective_from: null
    effective_to: null
    source_url: null
    verified: true
    verification_note: \"Fixture de test uniquement.\"
    scope: \"Fixture de test uniquement.\"
";

const HITL_POLICIES_YAML: &str = "version: 1\npolicies: []\n";
const JOURNAL_CODES_YAML: &str = "verified: false\njournals: []\n";

/// Livre de mappings complet (7 rôles requis), comptes fictifs de
/// classe 4 propres au test, tous `verified: false` avec motif.
fn injected_mappings_yaml() -> String {
    let roles = [
        ("TEST_VAT_DUE", "VAT_DUE", "4401"),
        ("TEST_VAT_CREDIT", "VAT_CREDIT_CARRY_FORWARD", "4402"),
        (
            "TEST_VAT_RECOVERABLE_FIXED",
            "VAT_RECOVERABLE_FIXED_ASSETS",
            "4403",
        ),
        (
            "TEST_VAT_RECOVERABLE_PURCHASES",
            "VAT_RECOVERABLE_PURCHASES",
            "4404",
        ),
        ("TEST_VAT_OTHER_1", "VAT_RECOVERABLE_OTHER_1", "4405"),
        ("TEST_VAT_OTHER_2", "VAT_RECOVERABLE_OTHER_2", "4406"),
        ("TEST_VAT_COLLECTED", "VAT_COLLECTED", "4407"),
    ];
    let mut yaml = String::from("version: 1\ncountry: TG\nmappings:\n");
    for (id, role, account) in roles {
        yaml.push_str(&format!(
            "  - id: {id}\n    country: TG\n    role: {role}\n    \
             account_code: \"{account}\"\n    label: \"Mapping de test {id}\"\n    \
             verified: false\n    \
             verification_note: \"Motif de test {id} : validation expert en attente.\"\n    \
             source: \"fixture injectée dans le test\"\n    scope: null\n"
        ));
    }
    yaml
}

fn reference(path: &str, contents: &str) -> RuleFileReference {
    RuleFileReference {
        path: path.to_owned(),
        schema_version: 1,
        sha256: sha256_content_hash(contents.as_bytes()),
    }
}

/// Manifeste brouillon construit et injecté par le test, chargé avec
/// les contenus exacts qu'il référence.
fn injected_draft_pack(mappings_yaml: &str) -> CountryPackManifest {
    let mut manifest = CountryPackManifest {
        manifest_schema_version: 1,
        country_code: CountryCode::Tg,
        pack_id: "tg-test-draft".to_owned(),
        pack_version: "0.1.0".to_owned(),
        finance_law_year: 2026,
        effective_from: "2026-01-01".to_owned(),
        effective_to: None,
        status: CountryPackStatus::Draft,
        content_hash: String::new(),
        currency: CountryPackCurrency::Xof,
        supported_regimes: vec![AccountingRegime::Normal],
        rule_files: CountryPackRuleFiles {
            tax_rules: Some(reference(TAX_RULES_PATH, TAX_RULES_YAML)),
            hitl_policies: Some(reference(HITL_POLICIES_PATH, HITL_POLICIES_YAML)),
            journal_mappings: Some(reference(JOURNAL_CODES_PATH, JOURNAL_CODES_YAML)),
            chart_overrides: None,
            filing_calendars: None,
            prompt_rules: None,
            vat_account_mappings: Some(reference(VAT_MAPPINGS_PATH, mappings_yaml)),
        },
        expert_validation: None,
    };
    manifest
        .refresh_content_hash()
        .expect("content hash du pack injecté");
    let manifest_json = serde_json::to_string(&manifest).expect("manifeste sérialisable");
    CountryPackManifest::from_json_with_file_contents(
        &manifest_json,
        [
            (TAX_RULES_PATH, TAX_RULES_YAML.as_bytes()),
            (HITL_POLICIES_PATH, HITL_POLICIES_YAML.as_bytes()),
            (JOURNAL_CODES_PATH, JOURNAL_CODES_YAML.as_bytes()),
            (VAT_MAPPINGS_PATH, mappings_yaml.as_bytes()),
        ],
    )
    .expect("le pack brouillon injecté se charge avec ses contenus")
}

#[test]
fn injected_draft_pack_unverified_mapping_blocks_automatic_and_shows_hitl_reason(
) -> Result<(), Box<dyn std::error::Error>> {
    let mappings_yaml = injected_mappings_yaml();
    let manifest = injected_draft_pack(&mappings_yaml);
    assert_eq!(manifest.status, CountryPackStatus::Draft);
    assert!(manifest.expert_validation.is_none());

    let book = VatAccountMappingBook::from_yaml(&mappings_yaml)?;
    assert!(book.mappings.iter().all(|mapping| !mapping.verified));

    // Traitement automatique refusé pour chaque rôle, avec motif.
    for role in VatMappingRole::REQUIRED {
        let Err(VatMappingUseRefusal::Unverified(reason)) = book.automatic_use(role) else {
            panic!("un mapping non vérifié doit refuser l'usage automatique pour {role:?}");
        };
        assert_eq!(reason.code, HitlReasonCode::UnverifiedTaxRule);
        assert_eq!(reason.severity, Severity::Blocking);
        assert!(reason
            .detail
            .as_deref()
            .is_some_and(|detail| detail.contains("validation expert en attente")));
    }

    // Confiance maximale : routage revue humaine, jamais automatique.
    let routing = book.route_automatic(ConfidenceBp::new(10_000)?, DEFAULT_CONFIDENCE_THRESHOLD_BP);
    let Routing::Hitl(reasons) = routing else {
        panic!("des mappings non vérifiés doivent router en revue humaine");
    };
    assert_eq!(reasons.len(), VatMappingRole::REQUIRED.len());

    // Motif visible en revue humaine : la forme sérialisée porte le
    // code, la sévérité, l'identifiant du mapping et son détail.
    let visible = serde_json::to_value(&reasons)?;
    let visible = visible.as_array().expect("motifs sérialisés en liste");
    assert!(visible.iter().all(|reason| {
        reason["code"] == "UNVERIFIED_TAX_RULE"
            && reason["severity"] == "BLOCKING"
            && reason["policy_id"]
                .as_str()
                .is_some_and(|id| id.starts_with("TEST_VAT_"))
            && reason["detail"]
                .as_str()
                .is_some_and(|detail| detail.contains("validation expert en attente"))
    }));
    Ok(())
}
