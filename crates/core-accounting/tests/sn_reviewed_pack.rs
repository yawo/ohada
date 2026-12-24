//! #112 : packs Sénégal 1.1.0 reviewed et 1.2.0 published.
//! Registre de test isolé : triplets exacts relus, croisés ou
//! incomplets et pays incorrect refusés, point 7 non vérifié donc
//! publier 1.1.0 refusé. Embarqué : SN affecté 1.2.0 published,
//! e-facture hors périmètre, anciens en relecture seule.

use core_accounting::country_pack::{
    CountryPackManifest, CountryPackResolver, CountryPackStatus, PackProvenance,
    ResolvedCountryPack, VatAccountMappingBook, VatMappingRole,
};
use core_accounting::model::CountryCode;
use core_accounting::tax::TaxRuleBook;

macro_rules! pack_files {
    ($dir:literal) => {
        (
            include_str!(concat!(
                "../../../country-packs/sn/",
                $dir,
                "/manifest.yaml"
            )),
            include_str!(concat!(
                "../../../country-packs/sn/",
                $dir,
                "/tax_rules.yaml"
            )),
            include_str!(concat!(
                "../../../country-packs/sn/",
                $dir,
                "/hitl_policies.yaml"
            )),
            include_str!(concat!(
                "../../../country-packs/sn/",
                $dir,
                "/journal_codes.yaml"
            )),
            include_str!(concat!(
                "../../../country-packs/sn/",
                $dir,
                "/vat_account_mappings.yaml"
            )),
        )
    };
}

fn load(dir: &str) -> ResolvedCountryPack {
    let (manifest, tax, hitl, journal, mappings) = match dir {
        "sn-2026-v1" => pack_files!("sn-2026-v1"),
        "sn-2026-v1-1" => pack_files!("sn-2026-v1-1"),
        "sn-2026-v1-2" => pack_files!("sn-2026-v1-2"),
        _ => unreachable!(),
    };
    let manifest = CountryPackManifest::from_yaml_with_file_contents(
        manifest,
        [
            (
                format!("country-packs/sn/{dir}/tax_rules.yaml").as_str(),
                tax.as_bytes(),
            ),
            (
                format!("country-packs/sn/{dir}/hitl_policies.yaml").as_str(),
                hitl.as_bytes(),
            ),
            (
                format!("country-packs/sn/{dir}/journal_codes.yaml").as_str(),
                journal.as_bytes(),
            ),
            (
                format!("country-packs/sn/{dir}/vat_account_mappings.yaml").as_str(),
                mappings.as_bytes(),
            ),
        ],
    )
    .expect("pack SN charge avec empreintes exactes");
    ResolvedCountryPack::with_vat_mapping_book(
        manifest,
        TaxRuleBook::from_yaml(tax).expect("règles SN"),
        Some(VatAccountMappingBook::from_yaml(mappings).expect("mappings SN")),
    )
    .expect("pack SN cohérent")
}

#[test]
fn sn_reviewed_pack_five_rules_eight_mappings_point7_open() {
    let pack = load("sn-2026-v1-1");
    assert_eq!(pack.manifest().status, CountryPackStatus::Reviewed);
    assert_eq!(pack.manifest().pack_id, "sn-2026-v1-1");
    assert_eq!(pack.manifest().pack_version, "1.1.0");
    let validation = pack
        .manifest()
        .expert_validation
        .as_ref()
        .expect("expert_validation");
    assert_eq!(validation.reviewed_on.as_deref(), Some("2026-12-24"));
    assert!(validation
        .reviewer
        .as_deref()
        .is_some_and(|r| r.contains("Moussa Diago")));
    assert_eq!(validation.sources.len(), 10);

    let verified: Vec<&str> = pack
        .tax_rule_book()
        .rules
        .iter()
        .filter(|rule| rule.verified)
        .map(|rule| rule.id.as_str())
        .collect();
    assert_eq!(
        verified,
        [
            "SN_VAT_STANDARD",
            "SN_VAT_TOURIST_REDUCED_10",
            "SN_VAT_LIABILITY_CGU_CEILING",
            "SN_WITHHOLDING_THIRD_PARTIES_5",
            "SN_WITHHOLDING_RENT_5",
        ]
    );
    let e_invoice = pack
        .tax_rule_book()
        .rules
        .iter()
        .find(|rule| rule.id == "SN_E_INVOICE_ART447")
        .expect("point 7");
    assert!(!e_invoice.verified);

    let book = pack.vat_mapping_book().expect("mappings");
    assert_eq!(book.mappings.len(), 8);
    assert!(book.mappings.iter().all(|mapping| mapping.verified));
    for role in VatMappingRole::REQUIRED {
        assert!(book.automatic_use(role).is_ok(), "{role:?}");
    }
    let withholding = book
        .find(VatMappingRole::SnWithholdingArt200201)
        .expect("mapping retenues optionnel");
    assert_eq!(withholding.account_code, "4478");
    assert_eq!(withholding.label, "Retenues art. 200/201");
    assert!(pack.unverified_vat_mapping_reasons().is_empty());
}

#[test]
fn sn_both_triplets_exact_reread_crossed_incomplete_wrong_country_refused() {
    let v1 = load("sn-2026-v1");
    let v11 = load("sn-2026-v1-1");
    let t1 = v1.provenance();
    let t11 = v11.provenance();
    // Aucun pack SN courant : les deux en relecture seule du
    // registre isolé, périodes chevauchantes tolérées.
    let resolver = CountryPackResolver::from_current_and_reread_packs(vec![], vec![v1, v11])
        .expect("registre isolé");
    assert_eq!(
        resolver
            .resolve_provenance(CountryCode::Sn, &t1)
            .expect("triplet 1.0.0")
            .manifest()
            .pack_version,
        "1.0.0"
    );
    assert_eq!(
        resolver
            .resolve_provenance(CountryCode::Sn, &t11)
            .expect("triplet 1.1.0")
            .manifest()
            .pack_version,
        "1.1.0"
    );
    // Croisés : id/version/hash de versions différentes.
    for crossed in [
        PackProvenance {
            pack_id: t11.pack_id.clone(),
            pack_version: t1.pack_version.clone(),
            content_hash: t11.content_hash.clone(),
        },
        PackProvenance {
            pack_id: t1.pack_id.clone(),
            pack_version: t11.pack_version.clone(),
            content_hash: t1.content_hash.clone(),
        },
        PackProvenance {
            pack_id: t11.pack_id.clone(),
            pack_version: t11.pack_version.clone(),
            content_hash: t1.content_hash.clone(),
        },
        // Incomplet : hash vide.
        PackProvenance {
            pack_id: t11.pack_id.clone(),
            pack_version: t11.pack_version.clone(),
            content_hash: String::new(),
        },
    ] {
        assert!(resolver
            .resolve_provenance(CountryCode::Sn, &crossed)
            .is_err());
    }
    // Pays incorrect.
    assert!(resolver.resolve_provenance(CountryCode::Tg, &t11).is_err());
    assert!(resolver.resolve_provenance(CountryCode::Ci, &t1).is_err());
}

#[test]
fn sn_published_v1_2_loader_and_reviewed_v1_1_publish_refused() {
    // Chargeur réel : 1.2.0 published, 5 règles + 8 mappings
    // vérifiés, aucune règle e-facture.
    let published = load("sn-2026-v1-2");
    assert_eq!(published.manifest().status, CountryPackStatus::Published);
    assert_eq!(published.manifest().pack_version, "1.2.0");
    assert_eq!(
        published.provenance().content_hash,
        "sha256:a695b62bcb765647f836f1b1120238b25435ad42cc4c7cfcfeb55cf836a35f07"
    );
    assert_eq!(published.tax_rule_book().rules.len(), 5);
    assert!(published.tax_rule_book().rules.iter().all(|r| r.verified));
    assert!(published
        .tax_rule_book()
        .rules
        .iter()
        .all(|r| r.id != "SN_E_INVOICE_ART447"));
    let mappings = published.vat_mapping_book().expect("mappings 1.2.0");
    assert_eq!(mappings.mappings.len(), 8);
    assert!(mappings.mappings.iter().all(|m| m.verified));
    // Point 7 non vérifié : passer published est refusé au chargement.
    let pack = load("sn-2026-v1-1");
    let mut manifest = pack.manifest().clone();
    manifest.status = CountryPackStatus::Published;
    assert!(ResolvedCountryPack::with_vat_mapping_book(
        manifest,
        pack.tax_rule_book().clone(),
        pack.vat_mapping_book().cloned(),
    )
    .is_err());
    // Embarqué : SN courant 1.2.0, anciens relecture seule par
    // triplet exact, jamais affectables, CI/TG inchangés.
    let resolver = CountryPackResolver::embedded().expect("embarqué");
    assert_eq!(
        resolver
            .resolve_explicit(CountryCode::Sn, "2026-06-15")
            .expect("SN embarqué")
            .provenance(),
        published.provenance()
    );
    assert!(resolver
        .resolve(CountryCode::Sn, "sn-2026-v1-1", "2026-06-15")
        .is_err());
    assert!(resolver
        .resolve(CountryCode::Sn, "sn-2026-v1", "2026-06-15")
        .is_err());
    for old in [load("sn-2026-v1"), load("sn-2026-v1-1")] {
        assert_eq!(
            resolver
                .resolve_provenance(CountryCode::Sn, &old.provenance())
                .expect("ancien triplet exact")
                .provenance(),
            old.provenance()
        );
    }
    // Croisé 1.2.0/1.1.0 et mauvais pays refusés.
    let crossed = PackProvenance {
        pack_id: published.provenance().pack_id,
        pack_version: "1.1.0".to_owned(),
        content_hash: published.provenance().content_hash,
    };
    assert!(resolver
        .resolve_provenance(CountryCode::Sn, &crossed)
        .is_err());
    assert!(resolver
        .resolve_provenance(CountryCode::Tg, &published.provenance())
        .is_err());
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
