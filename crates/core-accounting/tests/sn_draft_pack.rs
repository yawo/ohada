//! #112 : pack Sénégal draft chargé en voie isolée uniquement.
//! Le résolveur embarqué courant ne contient pas SN (aucune
//! affectation, aucun repli CI/TG) ; seul un résolveur construit
//! par ce test peut monter le draft, et ses règles/mappings non
//! vérifiés routent en revue humaine avec motif, sans automatisation.

use core_accounting::country_pack::{
    CountryPackManifest, CountryPackResolver, CountryPackStatus, ResolvedCountryPack,
    VatAccountMappingBook, VatMappingRole, VatMappingUseRefusal,
};
use core_accounting::model::{
    ConfidenceBp, CountryCode, HitlReasonCode, Routing, Severity, DEFAULT_CONFIDENCE_THRESHOLD_BP,
};
use core_accounting::tax::TaxRuleBook;

const MANIFEST: &str = include_str!("../../../country-packs/sn/sn-2026-v1/manifest.yaml");
const TAX: &str = include_str!("../../../country-packs/sn/sn-2026-v1/tax_rules.yaml");
const HITL: &str = include_str!("../../../country-packs/sn/sn-2026-v1/hitl_policies.yaml");
const JOURNAL: &str = include_str!("../../../country-packs/sn/sn-2026-v1/journal_codes.yaml");
const MAPPINGS: &str =
    include_str!("../../../country-packs/sn/sn-2026-v1/vat_account_mappings.yaml");

fn draft_pack() -> ResolvedCountryPack {
    let manifest = CountryPackManifest::from_yaml_with_file_contents(
        MANIFEST,
        [
            ("country-packs/sn/sn-2026-v1/tax_rules.yaml", TAX.as_bytes()),
            (
                "country-packs/sn/sn-2026-v1/hitl_policies.yaml",
                HITL.as_bytes(),
            ),
            (
                "country-packs/sn/sn-2026-v1/journal_codes.yaml",
                JOURNAL.as_bytes(),
            ),
            (
                "country-packs/sn/sn-2026-v1/vat_account_mappings.yaml",
                MAPPINGS.as_bytes(),
            ),
        ],
    )
    .expect("pack SN draft charge avec empreintes exactes");
    assert_eq!(manifest.status, CountryPackStatus::Draft);
    assert!(manifest.expert_validation.is_none());
    ResolvedCountryPack::with_vat_mapping_book(
        manifest,
        TaxRuleBook::from_yaml(TAX).expect("règles SN"),
        Some(VatAccountMappingBook::from_yaml(MAPPINGS).expect("mappings SN")),
    )
    .expect("pack SN cohérent")
}

#[test]
fn sn_draft_pack_loads_isolated_and_unverified_rules_route_to_hitl() {
    let pack = draft_pack();
    assert!(pack
        .tax_rule_book()
        .rules
        .iter()
        .all(|rule| !rule.verified && rule.country == CountryCode::Sn));
    let book = pack.vat_mapping_book().expect("mappings SN");
    assert!(book.mappings.iter().all(|mapping| !mapping.verified));
    for role in VatMappingRole::REQUIRED {
        let Err(VatMappingUseRefusal::Unverified(reason)) = book.automatic_use(role) else {
            panic!("mapping SN non vérifié doit refuser l'automatique {role:?}");
        };
        assert_eq!(reason.code, HitlReasonCode::UnverifiedTaxRule);
        assert_eq!(reason.severity, Severity::Blocking);
    }
    let Routing::Hitl(reasons) = book.route_automatic(
        ConfidenceBp::new(10_000).expect("confiance max"),
        DEFAULT_CONFIDENCE_THRESHOLD_BP,
    ) else {
        panic!("SN non vérifié doit router HITL même à confiance max");
    };
    assert_eq!(reasons.len(), VatMappingRole::REQUIRED.len());
    // Références fiscales SN non vérifiées signalées, jamais appliquées.
    let unverified = pack
        .tax_rule_book()
        .validate_references(&["SN_VAT_STANDARD".to_owned()], "2026-06-15")
        .expect("règle SN connue");
    assert_eq!(unverified, ["SN_VAT_STANDARD"]);
}

#[test]
fn embedded_resolver_sn_assignment_is_published_v1_2_no_fallback() {
    let resolver = CountryPackResolver::embedded().expect("packs embarqués");
    // Affectation explicite SN 1.2.0 published embarquée ; le
    // draft 1.0.0 reste relecture seule, jamais affectable.
    let sn = resolver
        .resolve_explicit(CountryCode::Sn, "2026-06-15")
        .expect("SN 1.2.0");
    assert_eq!(sn.manifest().pack_id, "sn-2026-v1-2");
    assert_eq!(sn.manifest().status, CountryPackStatus::Published);
    assert!(resolver
        .resolve(CountryCode::Sn, "sn-2026-v1", "2026-06-15")
        .is_err());
    assert!(resolver
        .resolve(CountryCode::Sn, "sn-2026-v1-1", "2026-06-15")
        .is_err());
    // CI 2.1.0/TG inchangés par SN.
    assert_eq!(
        resolver
            .resolve_explicit(CountryCode::Ci, "2026-06-15")
            .expect("CI")
            .manifest()
            .pack_id,
        "ci-2026-v2-1"
    );
    assert_eq!(
        resolver
            .resolve_explicit(CountryCode::Tg, "2026-06-15")
            .expect("TG")
            .manifest()
            .pack_id,
        "tg-2026-v2-1"
    );
}

#[test]
fn sn_test_tenant_pack_only_via_isolated_fixture_resolver() {
    // Voie de test isolée : résolveur construit ici, jamais embarqué.
    let resolver = CountryPackResolver::from_packs(vec![draft_pack()])
        .expect("résolveur fixture")
        .with_explicit_assignment(CountryCode::Sn, "sn-2026-v1")
        .expect("affectation fixture");
    let pack = resolver
        .resolve_explicit(CountryCode::Sn, "2026-06-15")
        .expect("draft SN en fixture");
    assert_eq!(pack.manifest().status, CountryPackStatus::Draft);
    assert_eq!(pack.unverified_vat_mapping_reasons().len(), 7);
}
