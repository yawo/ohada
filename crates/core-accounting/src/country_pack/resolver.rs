//! Résolveur de Country Pack (#110).
//!
//! Le pack est toujours choisi explicitement : pays du tenant +
//! `pack_id` nommé + date du document/écriture. Il n'y a aucune
//! sélection silencieuse du « dernier » pack, et un document hors de
//! la période d'effet du pack choisi est refusé plutôt que
//! réinterprété avec un autre pack. L'affectation explicite actuelle
//! CI/TG (`ci-2026-v1` / `tg-2026-v1`, brouillons) est une constante
//! nommée, pas un tri par date : l'affectation par tenant viendra
//! avec le modèle tenant/régime, sans changer ce contrat.

use super::{
    validate_country_pack_manifests, CountryPackError, CountryPackManifest, CountryPackStatus,
    VatAccountMappingBook,
};
use crate::model::CountryCode;
use crate::model::HitlReason;
use crate::tax::{validate_date, TaxRuleBook};
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

/// Identité persistée d'un pack résolu : provenance des extractions
/// et propositions nouvelles (migration 0017). L'historique garde
/// `NULL`, jamais réécrit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackProvenance {
    pub pack_id: String,
    pub pack_version: String,
    pub content_hash: String,
}

/// Pack chargé et validé, prêt à appliquer ses règles fiscales.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedCountryPack {
    manifest: CountryPackManifest,
    tax_rule_book: TaxRuleBook,
    /// Livre de mappings TVA du pack, si le manifeste en déclare un
    /// (#111). `None` pour les packs courants v1 : aucun mapping
    /// n'est alors consulté ni activé dans le flux courant.
    vat_mapping_book: Option<VatAccountMappingBook>,
}

impl ResolvedCountryPack {
    /// Pack chargé depuis un manifeste et son livre fiscal, après
    /// contrôle de cohérence pays/version du livre avec le manifeste.
    pub fn new(
        manifest: CountryPackManifest,
        tax_rule_book: TaxRuleBook,
    ) -> Result<Self, CountryPackError> {
        Self::with_vat_mapping_book(manifest, tax_rule_book, None)
    }

    /// Comme [`Self::new`], avec le livre de mappings TVA déclaré par
    /// le manifeste, contrôlé en cohérence (pays, version, statut).
    pub fn with_vat_mapping_book(
        manifest: CountryPackManifest,
        tax_rule_book: TaxRuleBook,
        vat_mapping_book: Option<VatAccountMappingBook>,
    ) -> Result<Self, CountryPackError> {
        manifest.validate_tax_rule_book(&tax_rule_book)?;
        if let Some(book) = &vat_mapping_book {
            manifest.validate_vat_mapping_book(book)?;
        }
        Ok(Self {
            manifest,
            tax_rule_book,
            vat_mapping_book,
        })
    }

    pub fn manifest(&self) -> &CountryPackManifest {
        &self.manifest
    }

    pub fn tax_rule_book(&self) -> &TaxRuleBook {
        &self.tax_rule_book
    }

    pub fn vat_mapping_book(&self) -> Option<&VatAccountMappingBook> {
        self.vat_mapping_book.as_ref()
    }

    /// Motifs bloquants des mappings TVA non vérifiés du pack résolu
    /// (#111) : tout traitement fiscal automatique s'appuyant sur ce
    /// pack part en revue humaine avec ces motifs. Vide si le pack
    /// ne déclare pas de mappings (flux courant v1) ou s'ils sont
    /// tous vérifiés.
    pub fn unverified_vat_mapping_reasons(&self) -> Vec<HitlReason> {
        self.vat_mapping_book
            .as_ref()
            .map(VatAccountMappingBook::hitl_reasons)
            .unwrap_or_default()
    }

    pub fn provenance(&self) -> PackProvenance {
        PackProvenance {
            pack_id: self.manifest.pack_id.clone(),
            pack_version: self.manifest.pack_version.clone(),
            content_hash: self.manifest.content_hash.clone(),
        }
    }
}

struct EmbeddedPack {
    manifest_yaml: &'static str,
    files: [(&'static str, &'static [u8]); 3],
}

const EMBEDDED_PACKS: [EmbeddedPack; 2] = [
    EmbeddedPack {
        manifest_yaml: include_str!("../../../../country-packs/ci/ci-2026-v1/manifest.yaml"),
        files: [
            (
                "country-packs/ci/ci-2026-v1/tax_rules.yaml",
                include_bytes!("../../../../country-packs/ci/ci-2026-v1/tax_rules.yaml"),
            ),
            (
                "country-packs/ci/ci-2026-v1/hitl_policies.yaml",
                include_bytes!("../../../../country-packs/ci/ci-2026-v1/hitl_policies.yaml"),
            ),
            (
                "country-packs/ci/ci-2026-v1/journal_codes.yaml",
                include_bytes!("../../../../country-packs/ci/ci-2026-v1/journal_codes.yaml"),
            ),
        ],
    },
    EmbeddedPack {
        manifest_yaml: include_str!("../../../../country-packs/tg/tg-2026-v1/manifest.yaml"),
        files: [
            (
                "country-packs/tg/tg-2026-v1/tax_rules.yaml",
                include_bytes!("../../../../country-packs/tg/tg-2026-v1/tax_rules.yaml"),
            ),
            (
                "country-packs/tg/tg-2026-v1/hitl_policies.yaml",
                include_bytes!("../../../../country-packs/tg/tg-2026-v1/hitl_policies.yaml"),
            ),
            (
                "country-packs/tg/tg-2026-v1/journal_codes.yaml",
                include_bytes!("../../../../country-packs/tg/tg-2026-v1/journal_codes.yaml"),
            ),
        ],
    },
];

/// Registre de packs validés. La résolution est exacte et explicite.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CountryPackResolver {
    packs: Vec<ResolvedCountryPack>,
    /// Affectations explicites injectées (tests #111 : pack brouillon
    /// par le parcours normal, provenance réelle). Vide en
    /// production : l'affectation constante v1 s'applique.
    explicit_assignments: Vec<(CountryCode, String)>,
}

impl CountryPackResolver {
    /// Packs embarqués dans le binaire (`country-packs/`), chargés et
    /// validés une fois : manifestes stricts, hash des fichiers,
    /// livre fiscal cohérent, périodes sans chevauchement par pays.
    pub fn embedded() -> Result<&'static Self, CountryPackError> {
        static EMBEDDED: OnceLock<Result<CountryPackResolver, CountryPackError>> = OnceLock::new();
        EMBEDDED
            .get_or_init(|| {
                let mut packs = Vec::with_capacity(EMBEDDED_PACKS.len());
                for embedded in &EMBEDDED_PACKS {
                    let manifest = CountryPackManifest::from_yaml_with_file_contents(
                        embedded.manifest_yaml,
                        embedded.files,
                    )?;
                    let tax_yaml = embedded
                        .files
                        .iter()
                        .find(|(path, _)| path.ends_with("/tax_rules.yaml"))
                        .map(|(_, bytes)| *bytes)
                        .ok_or(CountryPackError::MissingRequiredRuleFile { kind: "tax_rules" })?;
                    let tax_yaml = std::str::from_utf8(tax_yaml)
                        .map_err(|error| CountryPackError::InvalidTaxRuleBook(error.to_string()))?;
                    let tax_rule_book = TaxRuleBook::from_yaml(tax_yaml)
                        .map_err(|error| CountryPackError::InvalidTaxRuleBook(error.to_string()))?;
                    let vat_mapping_book = match &manifest.rule_files.vat_account_mappings {
                        Some(reference) => {
                            let bytes = embedded
                                .files
                                .iter()
                                .find(|(path, _)| *path == reference.path)
                                .map(|(_, bytes)| *bytes)
                                .ok_or(CountryPackError::MissingRuleFile {
                                    kind: "vat_account_mappings",
                                    path: reference.path.clone(),
                                })?;
                            let yaml = std::str::from_utf8(bytes).map_err(|error| {
                                CountryPackError::InvalidVatMappingBook(error.to_string())
                            })?;
                            Some(VatAccountMappingBook::from_yaml(yaml).map_err(|error| {
                                CountryPackError::InvalidVatMappingBook(error.to_string())
                            })?)
                        }
                        None => None,
                    };
                    packs.push(ResolvedCountryPack::with_vat_mapping_book(
                        manifest,
                        tax_rule_book,
                        vat_mapping_book,
                    )?);
                }
                Self::from_packs(packs)
            })
            .as_ref()
            .map_err(Clone::clone)
    }

    pub fn from_packs(packs: Vec<ResolvedCountryPack>) -> Result<Self, CountryPackError> {
        let manifests: Vec<_> = packs.iter().map(|pack| pack.manifest.clone()).collect();
        validate_country_pack_manifests(&manifests)?;
        for pack in &packs {
            pack.manifest.validate_tax_rule_book(&pack.tax_rule_book)?;
            if let Some(book) = &pack.vat_mapping_book {
                pack.manifest.validate_vat_mapping_book(book)?;
            }
        }
        Ok(Self {
            packs,
            explicit_assignments: Vec::new(),
        })
    }

    /// Injecte une affectation explicite pays -> pack nommé (#111,
    /// test fictif uniquement) : la provenance tamponnée est celle
    /// du pack réel injecté, jamais un renommage. Le pack doit
    /// exister dans le registre et appartenir au pays.
    pub fn with_explicit_assignment(
        mut self,
        country: CountryCode,
        pack_id: &str,
    ) -> Result<Self, CountryPackError> {
        self.resolve_named(country, pack_id)?;
        self.explicit_assignments
            .retain(|(assigned, _)| *assigned != country);
        self.explicit_assignments
            .push((country, pack_id.to_owned()));
        Ok(self)
    }

    fn assigned_pack_id(&self, country: CountryCode) -> &str {
        self.explicit_assignments
            .iter()
            .find(|(assigned, _)| *assigned == country)
            .map(|(_, pack_id)| pack_id.as_str())
            .unwrap_or_else(|| Self::explicit_pack_id(country))
    }

    /// Affectation explicite actuelle par pays. Constante nommée, pas
    /// un « latest » : changer de pack est un acte explicite, et les
    /// documents historiques gardent la provenance enregistrée.
    pub fn explicit_pack_id(country: CountryCode) -> &'static str {
        match country {
            CountryCode::Ci => "ci-2026-v1",
            CountryCode::Tg => "tg-2026-v1",
        }
    }

    /// Résolution complète : pays du tenant, pack nommé, date du
    /// document/écriture dans la période d'effet du pack.
    pub fn resolve(
        &self,
        country: CountryCode,
        pack_id: &str,
        document_date: &str,
    ) -> Result<&ResolvedCountryPack, CountryPackError> {
        validate_date(document_date)
            .map_err(|_| CountryPackError::InvalidDate(document_date.to_owned()))?;
        let pack = self.resolve_named(country, pack_id)?;
        let manifest = &pack.manifest;
        if document_date < manifest.effective_from.as_str()
            || document_date > manifest.effective_to_or_open_ended()
        {
            return Err(CountryPackError::PackNotEffectiveOnDate {
                pack_id: manifest.pack_id.clone(),
                date: document_date.to_owned(),
                effective_from: manifest.effective_from.clone(),
                effective_to: manifest.effective_to.clone(),
            });
        }
        Ok(pack)
    }

    /// Résolution du pack explicitement affecté au pays, à la date du
    /// document/écriture. Chemin de production actuel.
    pub fn resolve_explicit(
        &self,
        country: CountryCode,
        document_date: &str,
    ) -> Result<&ResolvedCountryPack, CountryPackError> {
        self.resolve(country, self.assigned_pack_id(country), document_date)
    }

    /// Pack explicitement affecté au pays, sans contrôle de date.
    ///
    /// Réservé à l'adaptateur de compatibilité
    /// `TaxRuleBook::for_country` et aux lectures catalogue : tout
    /// calcul sur un document/écriture passe par `resolve` daté.
    pub fn explicit_pack(
        &self,
        country: CountryCode,
    ) -> Result<&ResolvedCountryPack, CountryPackError> {
        self.resolve_named(country, self.assigned_pack_id(country))
    }

    /// Pack nommé explicitement, sans contrôle de date (relecture
    /// d'une provenance déjà enregistrée, catalogue).
    pub fn resolve_named(
        &self,
        country: CountryCode,
        pack_id: &str,
    ) -> Result<&ResolvedCountryPack, CountryPackError> {
        let pack = self
            .packs
            .iter()
            .find(|pack| pack.manifest.pack_id == pack_id)
            .ok_or_else(|| CountryPackError::UnknownPackId(pack_id.to_owned()))?;
        if pack.manifest.country_code != country {
            return Err(CountryPackError::PackCountryMismatch {
                pack_id: pack_id.to_owned(),
                expected: super::manifest::country_code_str(country).to_owned(),
                actual: super::manifest::country_code_str(pack.manifest.country_code).to_owned(),
            });
        }
        Ok(pack)
    }

    /// Retrouve le pack d'origine d'une provenance déjà enregistrée :
    /// même `pack_id`, même `pack_version` et même `content_hash`,
    /// sans contrôle de date. Toute divergence est refusée
    /// explicitement plutôt que réinterprétée avec le pack actuel.
    pub fn resolve_provenance(
        &self,
        country: CountryCode,
        provenance: &PackProvenance,
    ) -> Result<&ResolvedCountryPack, CountryPackError> {
        let pack = self.resolve_named(country, &provenance.pack_id)?;
        if pack.manifest.pack_version != provenance.pack_version
            || pack.manifest.content_hash != provenance.content_hash
        {
            return Err(CountryPackError::ProvenanceMismatch {
                pack_id: provenance.pack_id.clone(),
                recorded_version: provenance.pack_version.clone(),
                recorded_hash: provenance.content_hash.clone(),
                actual_version: pack.manifest.pack_version.clone(),
                actual_hash: pack.manifest.content_hash.clone(),
            });
        }
        Ok(pack)
    }

    pub fn packs(&self) -> &[ResolvedCountryPack] {
        &self.packs
    }
}

/// Statut des packs embarqués : brouillon tant qu'un expert-comptable
/// local n'a pas validé les règles. Exposé pour les tests et l'audit.
pub fn embedded_pack_status(country: CountryCode) -> Result<CountryPackStatus, CountryPackError> {
    Ok(CountryPackResolver::embedded()?
        .explicit_pack(country)?
        .manifest
        .status)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tax::TaxRuleKind;

    const CI_SPECS_TAX: &[u8] = include_bytes!("../../../../specs/tax_rules_ci.yaml");
    const TG_SPECS_TAX: &[u8] = include_bytes!("../../../../specs/tax_rules_tg.yaml");
    const SPECS_HITL: &[u8] = include_bytes!("../../../../specs/hitl_policies.yaml");
    const SPECS_JOURNALS: &[u8] = include_bytes!("../../../../specs/journal_codes.yaml");

    #[test]
    fn embedded_packs_are_draft_copies_of_current_yaml() {
        let resolver = CountryPackResolver::embedded().expect("embedded packs load");
        assert_eq!(resolver.packs().len(), 2);
        for (country, pack_id, unverified) in [
            (CountryCode::Ci, "ci-2026-v1", 7),
            (CountryCode::Tg, "tg-2026-v1", 6),
        ] {
            let pack = resolver
                .resolve(country, pack_id, "2026-06-15")
                .expect("explicit pack resolves on document date");
            assert_eq!(pack.manifest.status, CountryPackStatus::Draft);
            assert_eq!(pack.manifest.pack_version, "1.0.0");
            assert_eq!(
                pack.tax_rule_book
                    .rules
                    .iter()
                    .filter(|rule| !rule.verified)
                    .count(),
                unverified,
                "règles non vérifiées inchangées pour {pack_id}"
            );
            assert_eq!(pack.provenance().pack_id, pack_id);
            assert_eq!(pack.provenance().content_hash, pack.manifest.content_hash);
        }
        // Copies exactes des YAML actuels : aucun résultat ne bouge.
        assert_eq!(
            EMBEDDED_PACKS[0].files[0].1, CI_SPECS_TAX,
            "tax_rules CI copié à l'octet"
        );
        assert_eq!(
            EMBEDDED_PACKS[1].files[0].1, TG_SPECS_TAX,
            "tax_rules TG copié à l'octet"
        );
        for embedded in &EMBEDDED_PACKS {
            assert_eq!(embedded.files[1].1, SPECS_HITL);
            assert_eq!(embedded.files[2].1, SPECS_JOURNALS);
        }
    }

    #[test]
    fn resolver_matches_legacy_tax_books_on_fixtures() {
        // Équivalence #110 : mêmes rule_id et mêmes raisons HITL que
        // l'ancien chargement specs/tax_rules_*.yaml, pour chaque
        // nature et des dates représentatives des fixtures.
        let resolver = CountryPackResolver::embedded().expect("embedded packs load");
        for country in [CountryCode::Ci, CountryCode::Tg] {
            let legacy = TaxRuleBook::for_country(country).expect("legacy book");
            let resolved = resolver
                .resolve_explicit(country, "2026-06-15")
                .expect("resolved pack");
            assert_eq!(&resolved.tax_rule_book, &legacy);
            for kind in [
                TaxRuleKind::Vat,
                TaxRuleKind::Withholding,
                TaxRuleKind::EInvoice,
                TaxRuleKind::Airsi,
            ] {
                for date in ["2026-01-05", "2026-03-10", "2026-06-15"] {
                    let before = legacy.resolve(country, kind, date).expect("legacy resolve");
                    let after = resolved
                        .tax_rule_book
                        .resolve(country, kind, date)
                        .expect("pack resolve");
                    let ids = |resolution: &crate::tax::TaxResolution<'_>| {
                        resolution
                            .rules
                            .iter()
                            .map(|rule| rule.id.clone())
                            .collect::<Vec<_>>()
                    };
                    assert_eq!(ids(&before), ids(&after));
                    assert_eq!(before.hitl_reasons, after.hitl_reasons);
                }
            }
        }
    }

    /// Valeurs épinglées des packs que le flux v1 utilise (#113) :
    /// les ajouts v2 vivent hors pack et ne doivent changer ni la
    /// version ni le hash enregistrés en provenance.
    const PINNED_V1_PACKS: [(CountryCode, &str, &str, &str); 2] = [
        (
            CountryCode::Ci,
            "ci-2026-v1",
            "1.0.0",
            "sha256:1d071fe9fe717b3fbae9b87f44595453cce33653c8cebf3870f98e999cbedc9b",
        ),
        (
            CountryCode::Tg,
            "tg-2026-v1",
            "1.0.0",
            "sha256:83146f1294351cff1fe71864817a523a6c88c2d49a4aa1fcdaa482e95c45ad4c",
        ),
    ];

    #[test]
    fn v1_packs_keep_exact_pinned_version_and_hash() {
        let resolver = CountryPackResolver::embedded().expect("embedded packs load");
        for (country, pack_id, version, hash) in PINNED_V1_PACKS {
            let pack = resolver.explicit_pack(country).expect("explicit pack");
            assert_eq!(pack.manifest.pack_id, pack_id);
            assert_eq!(pack.manifest.pack_version, version);
            assert_eq!(pack.manifest.content_hash, hash);
            assert_eq!(pack.provenance().pack_version, version);
            assert_eq!(pack.provenance().content_hash, hash);
            // Aucun ajout v2 référencé par le manifeste v1.
            assert!(pack.manifest.rule_files.prompt_rules.is_none());
        }
    }

    #[test]
    fn recorded_provenance_still_resolves_to_original_pack() {
        let resolver = CountryPackResolver::embedded().expect("embedded packs load");
        for (country, pack_id, version, hash) in PINNED_V1_PACKS {
            // Provenance telle qu'enregistrée avant les ajouts v2.
            let recorded = PackProvenance {
                pack_id: pack_id.to_owned(),
                pack_version: version.to_owned(),
                content_hash: hash.to_owned(),
            };
            let pack = resolver
                .resolve_provenance(country, &recorded)
                .expect("recorded provenance resolves");
            assert_eq!(pack.provenance(), recorded);

            let mut diverged = recorded;
            diverged.content_hash =
                "sha256:0000000000000000000000000000000000000000000000000000000000000000"
                    .to_owned();
            assert!(matches!(
                resolver.resolve_provenance(country, &diverged),
                Err(CountryPackError::ProvenanceMismatch { .. })
            ));
        }
    }

    #[test]
    fn resolver_refuses_unknown_mismatched_and_out_of_period_packs() {
        let resolver = CountryPackResolver::embedded().expect("embedded packs load");
        assert_eq!(
            resolver.resolve(CountryCode::Ci, "ci-2099-v9", "2026-06-15"),
            Err(CountryPackError::UnknownPackId("ci-2099-v9".to_owned()))
        );
        assert!(matches!(
            resolver.resolve(CountryCode::Tg, "ci-2026-v1", "2026-06-15"),
            Err(CountryPackError::PackCountryMismatch { .. })
        ));
        // Pas de réinterprétation historique : un document 2025 ne
        // prend pas silencieusement le pack 2026.
        assert!(matches!(
            resolver.resolve_explicit(CountryCode::Ci, "2025-12-31"),
            Err(CountryPackError::PackNotEffectiveOnDate { .. })
        ));
        assert!(matches!(
            resolver.resolve_explicit(CountryCode::Ci, "15/06/2026"),
            Err(CountryPackError::InvalidDate(_))
        ));
    }
}
