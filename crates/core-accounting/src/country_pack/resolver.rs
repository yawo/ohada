//! Résolveur de Country Pack (#110).
//!
//! Le pack est toujours choisi explicitement : pays du tenant +
//! `pack_id` nommé + date du document/écriture. Il n'y a aucune
//! sélection silencieuse du « dernier » pack, et un document hors de
//! la période d'effet du pack choisi est refusé plutôt que
//! réinterprété avec un autre pack. L'affectation explicite actuelle
//! CI/TG/SN (`ci-2026-v2-1` reviewed / `tg-2026-v2-1` published /
//! `sn-2026-v1-2` published sur le périmètre retenu, e-facture
//! hors périmètre, pas une certification fiscale générale) est une
//! constante nommée, pas un tri par date ni un
//! repli silencieux : l'affectation par tenant viendra avec le
//! modèle tenant/régime, sans changer ce contrat.
//!
//! Deux jeux distincts : les packs *courants* (affectables aux
//! nouveaux traitements, périodes sans chevauchement par pays) et
//! le *registre de relecture* immuable (packs courants plus les
//! packs retirés des affectations, ex. `ci-2026-v1`,
//! `ci-2026-v2`, `tg-2026-v2` et `tg-2026-v1`, résolubles
//! uniquement par triplet d'origine enregistré). Les périodes des
//! deux manifestes TG se chevauchent depuis le 01/01/2026 : le
//! contrôle de non-chevauchement s'applique au jeu courant, jamais
//! en réécrivant les dates des manifestes (partie de l'empreinte).

use super::{
    validate_country_pack_manifests, validate_reread_registry_manifests, CountryPackError,
    CountryPackManifest, CountryPackStatus, VatAccountMappingBook,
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
    /// (#111). `None` pour `ci-2026-v1` et `tg-2026-v1`, en
    /// relecture : aucun mapping n'est alors consulté.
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
        mut tax_rule_book: TaxRuleBook,
        vat_mapping_book: Option<VatAccountMappingBook>,
    ) -> Result<Self, CountryPackError> {
        manifest.validate_tax_rule_book(&tax_rule_book)?;
        // Provenance du livre = triplet exact du manifeste : elle
        // borne les exceptions d'avertissement (AIRSI CI 2.1.0).
        tax_rule_book.pack_provenance = Some(PackProvenance {
            pack_id: manifest.pack_id.clone(),
            pack_version: manifest.pack_version.clone(),
            content_hash: manifest.content_hash.clone(),
        });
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
    /// ne déclare pas de mappings (packs v1 en relecture) ou s'ils
    /// sont tous vérifiés (packs courants CI 2.1.0 et TG 2.1.0).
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
    files: &'static [(&'static str, &'static [u8])],
}

/// Packs courants embarqués : affectables aux nouveaux traitements.
/// CI est explicitement `ci-2026-v2-1` reviewed (trois taux réduits
/// AIRSI non vérifiés, `published` refusé) ; TG est explicitement
/// `tg-2026-v2-1`, SN explicitement `sn-2026-v1-2` published
/// (création tenant SN gardée par `OHADA_SN_ENABLED`, fermé par
/// défaut). Manifeste, livre fiscal et mappings réels, aucune
/// injection.
const EMBEDDED_CURRENT_PACKS: [EmbeddedPack; 3] = [
    EmbeddedPack {
        manifest_yaml: include_str!("../../../../country-packs/ci/ci-2026-v2-1/manifest.yaml"),
        files: &[
            (
                "country-packs/ci/ci-2026-v2-1/tax_rules.yaml",
                include_bytes!("../../../../country-packs/ci/ci-2026-v2-1/tax_rules.yaml"),
            ),
            (
                "country-packs/ci/ci-2026-v2-1/hitl_policies.yaml",
                include_bytes!("../../../../country-packs/ci/ci-2026-v2-1/hitl_policies.yaml"),
            ),
            (
                "country-packs/ci/ci-2026-v2-1/journal_codes.yaml",
                include_bytes!("../../../../country-packs/ci/ci-2026-v2-1/journal_codes.yaml"),
            ),
            (
                "country-packs/ci/ci-2026-v2-1/vat_account_mappings.yaml",
                include_bytes!(
                    "../../../../country-packs/ci/ci-2026-v2-1/vat_account_mappings.yaml"
                ),
            ),
        ],
    },
    EmbeddedPack {
        manifest_yaml: include_str!("../../../../country-packs/tg/tg-2026-v2-2/manifest.yaml"),
        files: &[
            (
                "country-packs/tg/tg-2026-v2-2/tax_rules.yaml",
                include_bytes!("../../../../country-packs/tg/tg-2026-v2-2/tax_rules.yaml"),
            ),
            (
                "country-packs/tg/tg-2026-v2-2/hitl_policies.yaml",
                include_bytes!("../../../../country-packs/tg/tg-2026-v2-2/hitl_policies.yaml"),
            ),
            (
                "country-packs/tg/tg-2026-v2-2/journal_codes.yaml",
                include_bytes!("../../../../country-packs/tg/tg-2026-v2-2/journal_codes.yaml"),
            ),
            (
                "country-packs/tg/tg-2026-v2-2/vat_account_mappings.yaml",
                include_bytes!(
                    "../../../../country-packs/tg/tg-2026-v2-2/vat_account_mappings.yaml"
                ),
            ),
        ],
    },
    EmbeddedPack {
        manifest_yaml: include_str!("../../../../country-packs/sn/sn-2026-v1-2/manifest.yaml"),
        files: &[
            (
                "country-packs/sn/sn-2026-v1-2/tax_rules.yaml",
                include_bytes!("../../../../country-packs/sn/sn-2026-v1-2/tax_rules.yaml"),
            ),
            (
                "country-packs/sn/sn-2026-v1-2/hitl_policies.yaml",
                include_bytes!("../../../../country-packs/sn/sn-2026-v1-2/hitl_policies.yaml"),
            ),
            (
                "country-packs/sn/sn-2026-v1-2/journal_codes.yaml",
                include_bytes!("../../../../country-packs/sn/sn-2026-v1-2/journal_codes.yaml"),
            ),
            (
                "country-packs/sn/sn-2026-v1-2/vat_account_mappings.yaml",
                include_bytes!(
                    "../../../../country-packs/sn/sn-2026-v1-2/vat_account_mappings.yaml"
                ),
            ),
        ],
    },
];

/// Packs retirés des affectations courantes mais conservés au
/// registre de relecture immuable : un dossier existant tamponné
/// `ci-2026-v1`, `ci-2026-v2`, `tg-2026-v2`, `tg-2026-v1`,
/// `sn-2026-v1` ou `sn-2026-v1-1` se
/// relit avec son pack d'origine par triplet exact, jamais
/// reporté sur le pack courant ni sur le dernier pack. Aucun
/// nouveau traitement ne peut les recevoir par l'affectation
/// explicite.
const EMBEDDED_REREAD_PACKS: [EmbeddedPack; 7] = [
    EmbeddedPack {
        manifest_yaml: include_str!("../../../../country-packs/tg/tg-2026-v2-1/manifest.yaml"),
        files: &[
            (
                "country-packs/tg/tg-2026-v2-1/tax_rules.yaml",
                include_bytes!("../../../../country-packs/tg/tg-2026-v2-1/tax_rules.yaml"),
            ),
            (
                "country-packs/tg/tg-2026-v2-1/hitl_policies.yaml",
                include_bytes!("../../../../country-packs/tg/tg-2026-v2-1/hitl_policies.yaml"),
            ),
            (
                "country-packs/tg/tg-2026-v2-1/journal_codes.yaml",
                include_bytes!("../../../../country-packs/tg/tg-2026-v2-1/journal_codes.yaml"),
            ),
            (
                "country-packs/tg/tg-2026-v2-1/vat_account_mappings.yaml",
                include_bytes!(
                    "../../../../country-packs/tg/tg-2026-v2-1/vat_account_mappings.yaml"
                ),
            ),
        ],
    },
    EmbeddedPack {
        manifest_yaml: include_str!("../../../../country-packs/tg/tg-2026-v2/manifest.yaml"),
        files: &[
            (
                "country-packs/tg/tg-2026-v2/tax_rules.yaml",
                include_bytes!("../../../../country-packs/tg/tg-2026-v2/tax_rules.yaml"),
            ),
            (
                "country-packs/tg/tg-2026-v2/hitl_policies.yaml",
                include_bytes!("../../../../country-packs/tg/tg-2026-v2/hitl_policies.yaml"),
            ),
            (
                "country-packs/tg/tg-2026-v2/journal_codes.yaml",
                include_bytes!("../../../../country-packs/tg/tg-2026-v2/journal_codes.yaml"),
            ),
            (
                "country-packs/tg/tg-2026-v2/vat_account_mappings.yaml",
                include_bytes!("../../../../country-packs/tg/tg-2026-v2/vat_account_mappings.yaml"),
            ),
        ],
    },
    EmbeddedPack {
        manifest_yaml: include_str!("../../../../country-packs/tg/tg-2026-v1/manifest.yaml"),
        files: &[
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
    EmbeddedPack {
        manifest_yaml: include_str!("../../../../country-packs/sn/sn-2026-v1/manifest.yaml"),
        files: &[
            (
                "country-packs/sn/sn-2026-v1/tax_rules.yaml",
                include_bytes!("../../../../country-packs/sn/sn-2026-v1/tax_rules.yaml"),
            ),
            (
                "country-packs/sn/sn-2026-v1/hitl_policies.yaml",
                include_bytes!("../../../../country-packs/sn/sn-2026-v1/hitl_policies.yaml"),
            ),
            (
                "country-packs/sn/sn-2026-v1/journal_codes.yaml",
                include_bytes!("../../../../country-packs/sn/sn-2026-v1/journal_codes.yaml"),
            ),
            (
                "country-packs/sn/sn-2026-v1/vat_account_mappings.yaml",
                include_bytes!("../../../../country-packs/sn/sn-2026-v1/vat_account_mappings.yaml"),
            ),
        ],
    },
    EmbeddedPack {
        manifest_yaml: include_str!("../../../../country-packs/sn/sn-2026-v1-1/manifest.yaml"),
        files: &[
            (
                "country-packs/sn/sn-2026-v1-1/tax_rules.yaml",
                include_bytes!("../../../../country-packs/sn/sn-2026-v1-1/tax_rules.yaml"),
            ),
            (
                "country-packs/sn/sn-2026-v1-1/hitl_policies.yaml",
                include_bytes!("../../../../country-packs/sn/sn-2026-v1-1/hitl_policies.yaml"),
            ),
            (
                "country-packs/sn/sn-2026-v1-1/journal_codes.yaml",
                include_bytes!("../../../../country-packs/sn/sn-2026-v1-1/journal_codes.yaml"),
            ),
            (
                "country-packs/sn/sn-2026-v1-1/vat_account_mappings.yaml",
                include_bytes!(
                    "../../../../country-packs/sn/sn-2026-v1-1/vat_account_mappings.yaml"
                ),
            ),
        ],
    },
    EmbeddedPack {
        manifest_yaml: include_str!("../../../../country-packs/ci/ci-2026-v1/manifest.yaml"),
        files: &[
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
        manifest_yaml: include_str!("../../../../country-packs/ci/ci-2026-v2/manifest.yaml"),
        files: &[
            (
                "country-packs/ci/ci-2026-v2/tax_rules.yaml",
                include_bytes!("../../../../country-packs/ci/ci-2026-v2/tax_rules.yaml"),
            ),
            (
                "country-packs/ci/ci-2026-v2/hitl_policies.yaml",
                include_bytes!("../../../../country-packs/ci/ci-2026-v2/hitl_policies.yaml"),
            ),
            (
                "country-packs/ci/ci-2026-v2/journal_codes.yaml",
                include_bytes!("../../../../country-packs/ci/ci-2026-v2/journal_codes.yaml"),
            ),
            (
                "country-packs/ci/ci-2026-v2/vat_account_mappings.yaml",
                include_bytes!("../../../../country-packs/ci/ci-2026-v2/vat_account_mappings.yaml"),
            ),
        ],
    },
];

fn load_embedded_pack(embedded: &EmbeddedPack) -> Result<ResolvedCountryPack, CountryPackError> {
    let manifest = CountryPackManifest::from_yaml_with_file_contents(
        embedded.manifest_yaml,
        embedded.files.iter().copied(),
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
            let yaml = std::str::from_utf8(bytes)
                .map_err(|error| CountryPackError::InvalidVatMappingBook(error.to_string()))?;
            Some(
                VatAccountMappingBook::from_yaml(yaml)
                    .map_err(|error| CountryPackError::InvalidVatMappingBook(error.to_string()))?,
            )
        }
        None => None,
    };
    ResolvedCountryPack::with_vat_mapping_book(manifest, tax_rule_book, vat_mapping_book)
}

/// Registre de packs validés. La résolution est exacte et explicite.
///
/// `packs` est le registre de relecture immuable complet ;
/// `current_identities` désigne, par triplet complet, le
/// sous-ensemble courant, seul affectable aux nouveaux traitements
/// et seul soumis au contrôle de non-chevauchement des périodes.
/// Un même `pack_id` peut exister en plusieurs versions au
/// registre : l'identifiant seul ne désigne jamais un pack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CountryPackResolver {
    packs: Vec<ResolvedCountryPack>,
    current_identities: Vec<PackProvenance>,
    /// Affectations explicites injectées (tests : pack par le
    /// parcours normal, provenance réelle). Vide en production :
    /// l'affectation constante courante s'applique. Une injection
    /// ne peut viser qu'un pack du jeu courant du résolveur
    /// construit, jamais un pack de relecture seule.
    explicit_assignments: Vec<(CountryCode, String)>,
}

impl CountryPackResolver {
    /// Packs embarqués dans le binaire (`country-packs/`), chargés et
    /// validés une fois : manifestes stricts, hash des fichiers,
    /// livres fiscaux et mappings cohérents, périodes courantes sans
    /// chevauchement par pays, registre de relecture à identités
    /// uniques. Courants : `ci-2026-v2-1`, `tg-2026-v2-1`,
    /// `sn-2026-v1-2`. Relecture seule en plus : `ci-2026-v1`,
    /// `ci-2026-v2`, `tg-2026-v2`, `tg-2026-v1`, `sn-2026-v1`,
    /// `sn-2026-v1-1`.
    pub fn embedded() -> Result<&'static Self, CountryPackError> {
        static EMBEDDED: OnceLock<Result<CountryPackResolver, CountryPackError>> = OnceLock::new();
        EMBEDDED
            .get_or_init(|| {
                let current = EMBEDDED_CURRENT_PACKS
                    .iter()
                    .map(load_embedded_pack)
                    .collect::<Result<Vec<_>, _>>()?;
                let reread_only = EMBEDDED_REREAD_PACKS
                    .iter()
                    .map(load_embedded_pack)
                    .collect::<Result<Vec<_>, _>>()?;
                Self::from_current_and_reread_packs(current, reread_only)
            })
            .as_ref()
            .map_err(Clone::clone)
    }

    /// Construit un résolveur dont tous les packs fournis sont
    /// courants (et donc aussi au registre de relecture) : périodes
    /// sans chevauchement exigées. Chemin des tests qui injectent
    /// un pack nommé ; la production utilise [`Self::embedded`].
    pub fn from_packs(packs: Vec<ResolvedCountryPack>) -> Result<Self, CountryPackError> {
        Self::from_current_and_reread_packs(packs, Vec::new())
    }

    /// Construit un résolveur en séparant jeu courant et packs de
    /// relecture seule. Le jeu courant passe le contrôle de
    /// non-chevauchement ; le registre complet (courants +
    /// relecture) passe le contrôle d'identités uniques, périodes
    /// chevauchantes tolérées pour les packs retirés.
    pub fn from_current_and_reread_packs(
        current: Vec<ResolvedCountryPack>,
        reread_only: Vec<ResolvedCountryPack>,
    ) -> Result<Self, CountryPackError> {
        let current_manifests: Vec<_> = current.iter().map(|pack| pack.manifest.clone()).collect();
        validate_country_pack_manifests(&current_manifests)?;
        let current_identities: Vec<PackProvenance> =
            current.iter().map(|pack| pack.provenance()).collect();
        let mut packs = current;
        packs.extend(reread_only);
        let registry_manifests: Vec<_> = packs.iter().map(|pack| pack.manifest.clone()).collect();
        validate_reread_registry_manifests(&registry_manifests)?;
        for pack in &packs {
            pack.manifest.validate_tax_rule_book(&pack.tax_rule_book)?;
            if let Some(book) = &pack.vat_mapping_book {
                pack.manifest.validate_vat_mapping_book(book)?;
            }
        }
        Ok(Self {
            packs,
            current_identities,
            explicit_assignments: Vec::new(),
        })
    }

    /// Injecte une affectation explicite pays -> pack nommé (tests
    /// uniquement) : la provenance tamponnée est celle du pack
    /// réel injecté, jamais un renommage. Le pack doit appartenir
    /// au pays et au jeu courant de ce résolveur : un pack de
    /// relecture seule (ex. tg-2026-v1 embarqué) ne peut pas être
    /// réaffecté aux nouveaux traitements par cette voie.
    pub fn with_explicit_assignment(
        mut self,
        country: CountryCode,
        pack_id: &str,
    ) -> Result<Self, CountryPackError> {
        // Affectation limitée au jeu courant : un pack présent
        // uniquement en relecture ne devient jamais courant par
        // cette voie, même si son identifiant est celui affecté
        // par défaut.
        self.current_named(country, pack_id)?;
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
            CountryCode::Ci => "ci-2026-v2-1",
            CountryCode::Tg => "tg-2026-v2-2",
            // #112 : affectation explicite SN 1.2.0 published,
            // e-facture hors périmètre ; création tenant gardée par
            // OHADA_SN_ENABLED, aucun repli CI/TG.
            CountryCode::Sn => "sn-2026-v1-2",
        }
    }

    /// Vrai si ce pack précis (triplet complet) est courant.
    fn is_current(&self, pack: &ResolvedCountryPack) -> bool {
        self.current_identities.contains(&pack.provenance())
    }

    /// Packs courants portant cet identifiant pour ce pays.
    /// Plusieurs versions courantes d'un même identifiant sont
    /// possibles sur des périodes disjointes ; un pack de
    /// relecture seule n'y figure jamais.
    fn current_candidates(
        &self,
        country: CountryCode,
        pack_id: &str,
    ) -> Result<Vec<&ResolvedCountryPack>, CountryPackError> {
        let named: Vec<&ResolvedCountryPack> = self
            .packs
            .iter()
            .filter(|pack| pack.manifest.pack_id == pack_id)
            .collect();
        if named.is_empty() {
            return Err(CountryPackError::UnknownPackId(pack_id.to_owned()));
        }
        let current: Vec<&ResolvedCountryPack> = named
            .iter()
            .copied()
            .filter(|pack| self.is_current(pack))
            .collect();
        if current.is_empty() {
            // Présent au registre mais en relecture seule : pas
            // affectable, donc inconnu du jeu courant.
            return Err(CountryPackError::UnknownPackId(pack_id.to_owned()));
        }
        if current
            .iter()
            .all(|pack| pack.manifest.country_code != country)
        {
            return Err(CountryPackError::PackCountryMismatch {
                pack_id: pack_id.to_owned(),
                expected: super::manifest::country_code_str(country).to_owned(),
                actual: super::manifest::country_code_str(current[0].manifest.country_code)
                    .to_owned(),
            });
        }
        Ok(current
            .into_iter()
            .filter(|pack| pack.manifest.country_code == country)
            .collect())
    }

    /// Pack courant nommé, sans contrôle de date : refusé si
    /// plusieurs versions courantes portent l'identifiant (la date
    /// départage alors via [`Self::resolve`]).
    fn current_named(
        &self,
        country: CountryCode,
        pack_id: &str,
    ) -> Result<&ResolvedCountryPack, CountryPackError> {
        let candidates = self.current_candidates(country, pack_id)?;
        match candidates.as_slice() {
            [pack] => Ok(pack),
            _ => Err(CountryPackError::AmbiguousPackId(pack_id.to_owned())),
        }
    }

    fn check_effective_on(
        pack: &ResolvedCountryPack,
        document_date: &str,
    ) -> Result<(), CountryPackError> {
        validate_date(document_date)
            .map_err(|_| CountryPackError::InvalidDate(document_date.to_owned()))?;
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
        Ok(())
    }

    /// Résolution complète d'un nouveau traitement : pays du
    /// tenant, pack nommé **du jeu courant**, date du
    /// document/écriture dans la période d'effet. Un pack de
    /// relecture seule est refusé même nommé explicitement ; si
    /// plusieurs versions courantes portent l'identifiant, la
    /// date choisit celle en vigueur (périodes disjointes), sans
    /// jamais prendre la première du registre.
    pub fn resolve(
        &self,
        country: CountryCode,
        pack_id: &str,
        document_date: &str,
    ) -> Result<&ResolvedCountryPack, CountryPackError> {
        validate_date(document_date)
            .map_err(|_| CountryPackError::InvalidDate(document_date.to_owned()))?;
        let candidates = self.current_candidates(country, pack_id)?;
        let effective: Vec<&ResolvedCountryPack> = candidates
            .iter()
            .copied()
            .filter(|pack| Self::check_effective_on(pack, document_date).is_ok())
            .collect();
        match effective.as_slice() {
            [pack] => Ok(pack),
            [] => Err(CountryPackError::PackNotEffectiveOnDate {
                pack_id: candidates[0].manifest.pack_id.clone(),
                date: document_date.to_owned(),
                effective_from: candidates[0].manifest.effective_from.clone(),
                effective_to: candidates[0].manifest.effective_to.clone(),
            }),
            _ => Err(CountryPackError::AmbiguousPackId(pack_id.to_owned())),
        }
    }

    /// Résolution du pack explicitement affecté au pays, à la date du
    /// document/écriture. Chemin de production actuel. Si
    /// l'identifiant affecté n'est présent qu'en relecture, refus :
    /// il ne devient pas courant par défaut.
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
    /// Limité au jeu courant, comme toute affectation.
    pub fn explicit_pack(
        &self,
        country: CountryCode,
    ) -> Result<&ResolvedCountryPack, CountryPackError> {
        self.current_named(country, self.assigned_pack_id(country))
    }

    /// Pack nommé explicitement au registre de relecture, sans
    /// contrôle de date (catalogue, identité épinglée). Refusé si
    /// plusieurs versions portent l'identifiant : la relecture
    /// d'un dossier passe par le triplet complet
    /// ([`Self::resolve_provenance`]), jamais par la première
    /// correspondance.
    pub fn resolve_named(
        &self,
        country: CountryCode,
        pack_id: &str,
    ) -> Result<&ResolvedCountryPack, CountryPackError> {
        let named: Vec<&ResolvedCountryPack> = self
            .packs
            .iter()
            .filter(|pack| pack.manifest.pack_id == pack_id)
            .collect();
        let pack = match named.as_slice() {
            [] => return Err(CountryPackError::UnknownPackId(pack_id.to_owned())),
            [pack] => *pack,
            _ => return Err(CountryPackError::AmbiguousPackId(pack_id.to_owned())),
        };
        if pack.manifest.country_code != country {
            return Err(CountryPackError::PackCountryMismatch {
                pack_id: pack_id.to_owned(),
                expected: super::manifest::country_code_str(country).to_owned(),
                actual: super::manifest::country_code_str(pack.manifest.country_code).to_owned(),
            });
        }
        Ok(pack)
    }

    /// Retrouve le pack d'origine d'une provenance déjà enregistrée,
    /// sur l'identité complète (`pack_id` + `pack_version` +
    /// `content_hash`), sans contrôle de date. Plusieurs versions
    /// d'un même identifiant au registre : seule la correspondance
    /// exacte du triplet est retenue, quelle que soit sa position.
    /// Toute divergence est refusée explicitement plutôt que
    /// réinterprétée avec le pack actuel.
    pub fn resolve_provenance(
        &self,
        country: CountryCode,
        provenance: &PackProvenance,
    ) -> Result<&ResolvedCountryPack, CountryPackError> {
        let named: Vec<&ResolvedCountryPack> = self
            .packs
            .iter()
            .filter(|pack| pack.manifest.pack_id == provenance.pack_id)
            .collect();
        if named.is_empty() {
            return Err(CountryPackError::UnknownPackId(provenance.pack_id.clone()));
        }
        if let Some(pack) = named.iter().find(|pack| {
            pack.manifest.pack_version == provenance.pack_version
                && pack.manifest.content_hash == provenance.content_hash
        }) {
            if pack.manifest.country_code != country {
                return Err(CountryPackError::PackCountryMismatch {
                    pack_id: provenance.pack_id.clone(),
                    expected: super::manifest::country_code_str(country).to_owned(),
                    actual: super::manifest::country_code_str(pack.manifest.country_code)
                        .to_owned(),
                });
            }
            return Ok(pack);
        }
        Err(CountryPackError::ProvenanceMismatch {
            pack_id: provenance.pack_id.clone(),
            recorded_version: provenance.pack_version.clone(),
            recorded_hash: provenance.content_hash.clone(),
            actual_version: named[0].manifest.pack_version.clone(),
            actual_hash: named[0].manifest.content_hash.clone(),
        })
    }

    /// Comme [`Self::resolve_provenance`], avec le contrôle de date
    /// appliqué à ce même pack exact (relecture d'un dossier :
    /// période du pack d'origine, pas celle d'une autre version
    /// du même identifiant ni du pack courant).
    pub fn resolve_provenance_on_date(
        &self,
        country: CountryCode,
        provenance: &PackProvenance,
        document_date: &str,
    ) -> Result<&ResolvedCountryPack, CountryPackError> {
        let pack = self.resolve_provenance(country, provenance)?;
        Self::check_effective_on(pack, document_date)?;
        Ok(pack)
    }

    /// Registre de relecture complet (courants + relecture seule).
    pub fn packs(&self) -> &[ResolvedCountryPack] {
        &self.packs
    }

    /// Packs courants, seuls affectables aux nouveaux traitements.
    pub fn current_packs(&self) -> Vec<&ResolvedCountryPack> {
        self.packs
            .iter()
            .filter(|pack| self.is_current(pack))
            .collect()
    }

    /// Vrai si le pack nommé est dans le jeu courant (affectable),
    /// faux pour un pack de relecture seule ou inconnu.
    pub fn is_current_pack(&self, pack_id: &str) -> bool {
        self.current_identities
            .iter()
            .any(|identity| identity.pack_id == pack_id)
    }
}

/// Statut du pack courant embarqué du pays (CI reviewed, TG et
/// SN published sur leur périmètre retenu). Exposé pour les tests et
/// l'audit ; ne vaut pas certification fiscale complète.
pub fn embedded_pack_status(country: CountryCode) -> Result<CountryPackStatus, CountryPackError> {
    Ok(CountryPackResolver::embedded()?
        .explicit_pack(country)?
        .manifest
        .status)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{route, ConfidenceBp, Routing, DEFAULT_CONFIDENCE_THRESHOLD_BP};
    use crate::tax::TaxRuleKind;

    const CI_SPECS_TAX: &[u8] = include_bytes!("../../../../specs/tax_rules_ci.yaml");
    const TG_SPECS_TAX: &[u8] = include_bytes!("../../../../specs/tax_rules_tg.yaml");
    const SPECS_HITL: &[u8] = include_bytes!("../../../../specs/hitl_policies.yaml");
    const SPECS_JOURNALS: &[u8] = include_bytes!("../../../../specs/journal_codes.yaml");

    #[test]
    fn embedded_current_packs_are_ci_v2_1_reviewed_tg_v2_2_and_sn_v1_2_published() {
        let resolver = CountryPackResolver::embedded().expect("embedded packs load");
        // Registre de relecture complet vs jeu courant affectable.
        assert_eq!(resolver.packs().len(), 10);
        let current_ids: Vec<&str> = resolver
            .current_packs()
            .iter()
            .map(|pack| pack.manifest.pack_id.as_str())
            .collect();
        assert_eq!(
            current_ids,
            ["ci-2026-v2-1", "tg-2026-v2-2", "sn-2026-v1-2"]
        );
        assert!(resolver.is_current_pack("ci-2026-v2-1"));
        assert!(!resolver.is_current_pack("ci-2026-v1"));
        assert!(!resolver.is_current_pack("ci-2026-v2"));
        assert!(resolver.is_current_pack("tg-2026-v2-2"));
        assert!(!resolver.is_current_pack("tg-2026-v2-1"));
        assert!(!resolver.is_current_pack("tg-2026-v2"));
        assert!(!resolver.is_current_pack("tg-2026-v1"));
        assert!(resolver.is_current_pack("sn-2026-v1-2"));
        assert!(!resolver.is_current_pack("sn-2026-v1"));
        assert!(!resolver.is_current_pack("sn-2026-v1-1"));
        assert_eq!(
            CountryPackResolver::explicit_pack_id(CountryCode::Ci),
            "ci-2026-v2-1"
        );
        assert_eq!(
            CountryPackResolver::explicit_pack_id(CountryCode::Tg),
            "tg-2026-v2-2"
        );
        assert_eq!(
            CountryPackResolver::explicit_pack_id(CountryCode::Sn),
            "sn-2026-v1-2"
        );

        // CI 2.1.0 reviewed courant : triplet exact figé, mappings
        // réels vérifiés, trois taux réduits AIRSI non vérifiés
        // (published refusé, prouvé plus bas par le vrai chargeur).
        let ci = resolver
            .resolve_explicit(CountryCode::Ci, "2026-06-15")
            .expect("CI current resolves");
        assert_eq!(ci.manifest.pack_id, "ci-2026-v2-1");
        assert_eq!(ci.manifest.status, CountryPackStatus::Reviewed);
        assert_eq!(ci.manifest.pack_version, "2.1.0");
        assert_eq!(
            ci.provenance(),
            PackProvenance {
                pack_id: "ci-2026-v2-1".to_owned(),
                pack_version: "2.1.0".to_owned(),
                content_hash:
                    "sha256:c6d45c77fa20df03ef88f9ae8aa7a37484bc2d5dd71e3c3143dd98d761d2ef71"
                        .to_owned(),
            }
        );
        let ci_mappings = ci.vat_mapping_book().expect("real CI VAT mappings loaded");
        assert_eq!(ci_mappings.mappings.len(), 8);
        assert!(ci_mappings.mappings.iter().all(|mapping| mapping.verified));
        assert!(ci.unverified_vat_mapping_reasons().is_empty());
        for (id, rate_bp) in [
            ("CI_AIRSI_REDUCED_2", 200),
            ("CI_AIRSI_REDUCED_1_5", 150),
            ("CI_AIRSI_REDUCED_0_2", 20),
        ] {
            let rule = ci
                .tax_rule_book
                .find(id)
                .unwrap_or_else(|| panic!("{id} loaded"));
            assert!(!rule.verified, "{id} reste non vérifié");
            assert_eq!(rule.rate_bp, Some(rate_bp), "{id} taux");
        }
        // Anciens CI relecture seule par triplet exact, jamais
        // affectables aux nouveaux traitements.
        for (pack_id, version, hash) in [
            (
                "ci-2026-v1",
                "1.0.0",
                "sha256:1d071fe9fe717b3fbae9b87f44595453cce33653c8cebf3870f98e999cbedc9b",
            ),
            (
                "ci-2026-v2",
                "2.0.0",
                "sha256:a5b57d5b8c341aeff500d8c7f0b877fec6a887befa1a8e699df9d2a1f621ed04",
            ),
        ] {
            let old = resolver
                .resolve_named(CountryCode::Ci, pack_id)
                .expect("CI reread resolves by name");
            assert_eq!(old.manifest.pack_version, version);
            assert_eq!(old.manifest.content_hash, hash);
            assert_eq!(
                resolver
                    .resolve_provenance(CountryCode::Ci, &old.provenance())
                    .expect("triplet exact CI")
                    .provenance(),
                old.provenance()
            );
            assert!(matches!(
                resolver.resolve(CountryCode::Ci, pack_id, "2026-06-15"),
                Err(CountryPackError::UnknownPackId(_))
            ));
            assert!(matches!(
                resolver
                    .clone()
                    .with_explicit_assignment(CountryCode::Ci, pack_id),
                Err(CountryPackError::UnknownPackId(_))
            ));
        }

        let tg = resolver
            .resolve_explicit(CountryCode::Tg, "2026-06-15")
            .expect("TG current resolves");
        assert_eq!(tg.manifest.pack_id, "tg-2026-v2-2");
        assert_eq!(tg.manifest.pack_version, "2.2.0");
        // published : les sept mappings TVA (revue 2026-12-23)
        // et les six règles fiscales restantes (revue 2026-12-24)
        // sont vérifiés ; FEC documentaire seulement, sans
        // calendrier officiel ni blocage en son absence.
        assert_eq!(tg.manifest.status, CountryPackStatus::Published);
        assert_eq!(tg.tax_rule_book.rules.len(), 7);
        assert!(tg.tax_rule_book.rules.iter().all(|rule| rule.verified));
        for rule_id in [
            "TG_VAT_TURNOVER_THRESHOLD",
            "TG_FEC_REQUIREMENTS",
            "TG_WITHHOLDING_ART99_3",
            "TG_WITHHOLDING_ART99_5",
            "TG_WITHHOLDING_ART99_20",
            "TG_WITHHOLDING_ART98_NON_RESIDENT",
        ] {
            let rule = tg
                .tax_rule_book
                .find(rule_id)
                .unwrap_or_else(|| panic!("{rule_id} loaded"));
            assert!(rule.verified, "{rule_id} verified");
            assert!(
                rule.verification_note
                    .as_deref()
                    .is_some_and(|note| note.contains("2026-12-24")),
                "{rule_id} revue datée"
            );
        }
        // Aucun taux ni montant ne bouge par rapport à 2.0.0.
        let tg_v2_book = resolver
            .resolve_named(CountryCode::Tg, "tg-2026-v2")
            .expect("TG v2 reread")
            .tax_rule_book();
        for (before, after) in tg_v2_book.rules.iter().zip(&tg.tax_rule_book.rules) {
            assert_eq!(before.id, after.id);
            assert_eq!(before.rate_bp, after.rate_bp);
            assert_eq!(before.amount_xof, after.amount_xof);
        }
        assert_eq!(
            tg.tax_rule_book
                .find("TG_VAT_STANDARD")
                .expect("standard VAT"),
            tg_v2_book.find("TG_VAT_STANDARD").expect("standard VAT v2")
        );
        let validation = tg
            .manifest
            .expert_validation
            .as_ref()
            .expect("expert validation preserved");
        assert_eq!(validation.reviewed_on.as_deref(), Some("2026-12-28"));
        assert!(validation.sources[1].contains("447"));
        let mappings = tg.vat_mapping_book().expect("real VAT mappings loaded");
        assert_eq!(mappings.mappings.len(), 9);
        assert!(mappings.mappings.iter().all(|mapping| mapping.verified));
        assert!(tg.unverified_vat_mapping_reasons().is_empty());
        assert_eq!(
            tg.manifest.content_hash,
            "sha256:7622a5d070d379a8e8e4bedf5a9c226347fc04812f703a0da10f113e58733811"
        );
        assert_eq!(tg.provenance().pack_version, "2.2.0");
        // #192 : les deux mappings de retenue partagent le compte
        // collectif 447, vérifiés, libellés exacts ; jamais 4478.
        for (role, label) in [
            (
                crate::country_pack::VatMappingRole::TgWithholdingArt99Resident,
                "Retenues art. 99 LPF, prestataires résidents",
            ),
            (
                crate::country_pack::VatMappingRole::TgWithholdingArt98NonResident,
                "Retenues art. 98 LPF, non-résidents",
            ),
        ] {
            let mapping = mappings.find(role).expect("withholding mapping");
            assert_eq!(mapping.account_code, "447");
            assert_eq!(mapping.label, label);
            assert!(mapping.verified);
        }
        // tg-2026-v2-1 intact en relecture seule par triplet
        // exact : l'ancien triplet ne résout jamais vers v2-2 et
        // v2-1 n'est plus affectable aux nouveaux traitements.
        let old_tg = resolver
            .resolve_named(CountryCode::Tg, "tg-2026-v2-1")
            .expect("TG v2-1 reread");
        assert_eq!(old_tg.manifest.pack_version, "2.1.0");
        assert_eq!(
            old_tg.manifest.content_hash,
            "sha256:8e0b9dd2699f69d35f4555cab312e293006c562031d57263cd28f18e883966c1"
        );
        assert_eq!(
            resolver
                .resolve_provenance(CountryCode::Tg, &old_tg.provenance())
                .expect("old triplet exact")
                .provenance(),
            old_tg.provenance()
        );
        assert!(matches!(
            resolver.resolve(CountryCode::Tg, "tg-2026-v2-1", "2026-06-15"),
            Err(CountryPackError::UnknownPackId(_))
        ));

        // SN 1.2.0 published, e-facture hors périmètre : 5 règles
        // vérifiées, aucune règle e-facture, 8 mappings vérifiés.
        let sn = resolver
            .resolve_explicit(CountryCode::Sn, "2026-06-15")
            .expect("SN current resolves");
        assert_eq!(sn.manifest.pack_id, "sn-2026-v1-2");
        assert_eq!(sn.manifest.pack_version, "1.2.0");
        assert_eq!(sn.manifest.status, CountryPackStatus::Published);
        assert_eq!(
            sn.manifest.content_hash,
            "sha256:a695b62bcb765647f836f1b1120238b25435ad42cc4c7cfcfeb55cf836a35f07"
        );
        assert_eq!(sn.tax_rule_book.rules.len(), 5);
        assert!(sn.tax_rule_book.rules.iter().all(|rule| rule.verified));
        assert!(sn.tax_rule_book.find("SN_E_INVOICE_ART447").is_none());
        let sn_mappings = sn.vat_mapping_book().expect("SN mappings");
        assert_eq!(sn_mappings.mappings.len(), 8);
        assert!(sn_mappings.mappings.iter().all(|m| m.verified));
        // Anciens SN relecture seule par triplet exact, jamais
        // affectables aux nouveaux traitements.
        for (pack_id, version) in [("sn-2026-v1", "1.0.0"), ("sn-2026-v1-1", "1.1.0")] {
            let old = resolver
                .resolve_named(CountryCode::Sn, pack_id)
                .expect("SN reread resolves by name");
            assert_eq!(old.manifest.pack_version, version);
            let triplet = old.provenance();
            assert_eq!(
                resolver
                    .resolve_provenance(CountryCode::Sn, &triplet)
                    .expect("triplet exact SN")
                    .manifest
                    .pack_version,
                version
            );
            assert!(resolver
                .resolve(CountryCode::Sn, pack_id, "2026-06-15")
                .is_err());
            assert!(resolver
                .clone()
                .with_explicit_assignment(CountryCode::Sn, pack_id)
                .is_err());
        }

        // Dates des deux manifestes TG inchangées (partie du hash),
        // périodes ouvertes qui se chevauchent : seul le jeu courant
        // est soumis au non-chevauchement.
        let tg_v1 = resolver
            .resolve_named(CountryCode::Tg, "tg-2026-v1")
            .expect("TG v1 reread resolves by name");
        let tg_v2 = resolver
            .resolve_named(CountryCode::Tg, "tg-2026-v2")
            .expect("TG v2 reread resolves by name");
        assert_eq!(tg_v2.manifest.pack_version, "2.0.0");
        assert_eq!(
            tg_v2.manifest.content_hash,
            "sha256:c0b54d0ea8fbd9fb9a02b33a235555088f56b9b903db3c335f9b58121d1d9249"
        );
        for pack in [tg, tg_v2, tg_v1] {
            assert_eq!(pack.manifest.effective_from, "2026-01-01");
            assert_eq!(pack.manifest.effective_to, None);
        }
        assert_eq!(tg_v1.manifest.status, CountryPackStatus::Draft);
        assert!(tg_v1.vat_mapping_book().is_none());

        // Copies exactes des YAML : aucun taux/seuil ne bouge.
        assert_ne!(
            EMBEDDED_CURRENT_PACKS[0].files[0].1, CI_SPECS_TAX,
            "tax_rules CI 2.1.0 : revue partielle, pas la copie v1"
        );
        assert_eq!(
            EMBEDDED_REREAD_PACKS[6].files[0].1, CI_SPECS_TAX,
            "tax_rules CI v1 intact à l'octet en relecture"
        );
        assert_eq!(
            EMBEDDED_REREAD_PACKS[5].files[0].1, CI_SPECS_TAX,
            "tax_rules CI v2 intact à l'octet en relecture"
        );
        assert_ne!(
            EMBEDDED_CURRENT_PACKS[1].files[0].1, TG_SPECS_TAX,
            "tax_rules TG v2-1 : six règles revues, pas la copie v1"
        );
        assert_eq!(
            EMBEDDED_REREAD_PACKS[1].files[0].1, TG_SPECS_TAX,
            "tax_rules TG v2 intact à l'octet"
        );
        assert_eq!(
            EMBEDDED_REREAD_PACKS[2].files[0].1, TG_SPECS_TAX,
            "tax_rules TG v1 intact à l'octet"
        );
        // #192 : règles/politiques/journaux inchangés à l'octet
        // entre 2.1.0 (relecture) et 2.2.0 (courant) ; seuls les
        // mappings gagnent les deux retenues 447.
        for index in 0..3 {
            assert_eq!(
                EMBEDDED_CURRENT_PACKS[1].files[index].1, EMBEDDED_REREAD_PACKS[0].files[index].1,
                "fichier TG inchangé entre 2.1.0 et 2.2.0"
            );
        }
        assert_ne!(
            EMBEDDED_CURRENT_PACKS[1].files[3].1, EMBEDDED_REREAD_PACKS[0].files[3].1,
            "vat_account_mappings augmenté des retenues #192"
        );
        // CI/TG : HITL/journaux copies specs. SN : politiques
        // propres, 1.2.0 identiques à 1.1.0.
        for embedded in EMBEDDED_CURRENT_PACKS[..2]
            .iter()
            .chain(&EMBEDDED_REREAD_PACKS[..3])
            .chain(&EMBEDDED_REREAD_PACKS[5..])
        {
            assert_eq!(embedded.files[1].1, SPECS_HITL);
            assert_eq!(embedded.files[2].1, SPECS_JOURNALS);
        }
        assert_eq!(
            EMBEDDED_REREAD_PACKS[4].files[1].1,
            EMBEDDED_CURRENT_PACKS[2].files[1].1
        );
        assert_eq!(
            EMBEDDED_REREAD_PACKS[4].files[2].1,
            EMBEDDED_CURRENT_PACKS[2].files[2].1
        );
    }

    #[test]
    fn reread_only_pack_cannot_be_reassigned_to_new_processing() {
        let resolver = CountryPackResolver::embedded()
            .expect("embedded packs load")
            .clone();
        // ci-2026-v1, ci-2026-v2, tg-2026-v2 et tg-2026-v1 sont au
        // registre mais hors jeu courant : l'injection
        // d'affectation les refuse, pas de réactivation
        // silencieuse pour les nouveaux traitements, et la
        // résolution datée nommée les refuse aussi.
        for (country, pack_id) in [
            (CountryCode::Ci, "ci-2026-v1"),
            (CountryCode::Ci, "ci-2026-v2"),
        ] {
            assert!(matches!(
                resolver.clone().with_explicit_assignment(country, pack_id),
                Err(CountryPackError::UnknownPackId(_))
            ));
            assert!(matches!(
                resolver.resolve(country, pack_id, "2026-06-15"),
                Err(CountryPackError::UnknownPackId(_))
            ));
        }
        for pack_id in ["tg-2026-v2-1", "tg-2026-v2", "tg-2026-v1"] {
            assert!(matches!(
                resolver
                    .clone()
                    .with_explicit_assignment(CountryCode::Tg, pack_id),
                Err(CountryPackError::UnknownPackId(_))
            ));
            assert!(matches!(
                resolver.resolve(CountryCode::Tg, pack_id, "2026-06-15"),
                Err(CountryPackError::UnknownPackId(_))
            ));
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

    /// Valeurs épinglées des packs v1 (#113) : ci-2026-v1 et
    /// tg-2026-v1 en relecture seule. Ni version ni hash enregistrés
    /// en provenance ne doivent changer.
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
            // Relecture par nom/triplet : tg-2026-v1 n'est plus le
            // pack courant TG mais son identité épinglée ne bouge pas.
            let pack = resolver
                .resolve_named(country, pack_id)
                .expect("v1 pack in reread registry");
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
        // Triplet v2 réel : relecture seule depuis v2-1 courant.
        let recorded_v2 = PackProvenance {
            pack_id: "tg-2026-v2".to_owned(),
            pack_version: "2.0.0".to_owned(),
            content_hash: "sha256:c0b54d0ea8fbd9fb9a02b33a235555088f56b9b903db3c335f9b58121d1d9249"
                .to_owned(),
        };
        assert_eq!(
            resolver
                .resolve_provenance(CountryCode::Tg, &recorded_v2)
                .expect("v2 provenance resolves")
                .provenance(),
            recorded_v2
        );
        // Triplet divergent jamais reporté sur le pack courant :
        // version v1 avec hash v2 (et inversement) refusées.
        for diverged in [
            PackProvenance {
                pack_id: "tg-2026-v1".to_owned(),
                pack_version: "1.0.0".to_owned(),
                content_hash: recorded_v2.content_hash.clone(),
            },
            PackProvenance {
                pack_id: "tg-2026-v2".to_owned(),
                pack_version: "1.0.0".to_owned(),
                content_hash: recorded_v2.content_hash.clone(),
            },
            // Triplets partiels ou croisés v2 / v2-1 : jamais
            // complétés par le dernier pack.
            PackProvenance {
                pack_id: "tg-2026-v2-1".to_owned(),
                pack_version: "2.0.0".to_owned(),
                content_hash: recorded_v2.content_hash.clone(),
            },
            PackProvenance {
                pack_id: "tg-2026-v2".to_owned(),
                pack_version: "2.1.0".to_owned(),
                content_hash:
                    "sha256:8e0b9dd2699f69d35f4555cab312e293006c562031d57263cd28f18e883966c1"
                        .to_owned(),
            },
            PackProvenance {
                pack_id: "tg-2026-v2-1".to_owned(),
                pack_version: String::new(),
                content_hash: String::new(),
            },
        ] {
            assert!(matches!(
                resolver.resolve_provenance(CountryCode::Tg, &diverged),
                Err(CountryPackError::ProvenanceMismatch { .. })
            ));
        }
    }

    /// Deux versions sous le même `pack_id` au registre (courante
    /// v2, historique v1 en relecture, périodes chevauchantes) :
    /// la relecture suit le triplet exact, quelle que soit la
    /// position, la date s'applique à ce pack, le nom seul est
    /// ambigu, et l'affectation courante reste la v2.
    #[test]
    fn provenance_resolves_exact_version_among_same_pack_id() {
        let embedded = CountryPackResolver::embedded().expect("embedded packs load");
        let current = embedded
            .explicit_pack(CountryCode::Tg)
            .expect("TG current")
            .clone();
        assert_eq!(current.manifest.pack_id, "tg-2026-v2-2");
        // Historique fictif : même identifiant, version 1.0.0,
        // période close fin 2026, empreinte recalculée.
        let mut historical = current.clone();
        historical.manifest.pack_version = "1.0.0".to_owned();
        historical.manifest.effective_to = Some("2026-12-31".to_owned());
        historical
            .manifest
            .refresh_content_hash()
            .expect("hash historical");
        let historical_provenance = historical.provenance();
        assert_ne!(historical_provenance, current.provenance());

        // Courant d'abord, historique ensuite : l'ancien code
        // prenait la première correspondance par identifiant et
        // refusait le triplet historique exact.
        let resolver = CountryPackResolver::from_current_and_reread_packs(
            vec![current.clone()],
            vec![historical],
        )
        .expect("registry with two versions of tg-2026-v2-2");
        let reread = resolver
            .resolve_provenance(CountryCode::Tg, &historical_provenance)
            .expect("exact historical triplet resolves");
        assert_eq!(reread.provenance(), historical_provenance);
        assert_eq!(
            resolver
                .resolve_provenance(CountryCode::Tg, &current.provenance())
                .expect("exact current triplet resolves")
                .provenance(),
            current.provenance()
        );
        // Date appliquée au pack exact : hors période historique
        // refusé, alors que le pack courant ouvert l'accepterait.
        assert!(resolver
            .resolve_provenance_on_date(CountryCode::Tg, &historical_provenance, "2026-06-15")
            .is_ok());
        assert!(matches!(
            resolver.resolve_provenance_on_date(
                CountryCode::Tg,
                &historical_provenance,
                "2027-01-15"
            ),
            Err(CountryPackError::PackNotEffectiveOnDate { .. })
        ));
        // Nom seul ambigu, affectation courante inchangée.
        assert!(matches!(
            resolver.resolve_named(CountryCode::Tg, "tg-2026-v2-2"),
            Err(CountryPackError::AmbiguousPackId(_))
        ));
        assert_eq!(
            resolver
                .resolve_explicit(CountryCode::Tg, "2027-01-15")
                .expect("current pack still assigned")
                .provenance(),
            current.provenance()
        );
        assert_eq!(resolver.current_packs().len(), 1);
    }

    /// Identifiant affecté par défaut présent uniquement en
    /// relecture : il ne devient pas courant, ni par résolution
    /// explicite, ni par résolution nommée datée, ni par
    /// injection d'affectation. Le triplet reste relisible.
    #[test]
    fn assigned_pack_only_in_reread_never_becomes_current() {
        let embedded = CountryPackResolver::embedded().expect("embedded packs load");
        let tg_v2 = embedded
            .explicit_pack(CountryCode::Tg)
            .expect("TG current")
            .clone();
        let ci = embedded
            .explicit_pack(CountryCode::Ci)
            .expect("CI current")
            .clone();
        // tg-2026-v2-2 (affecté par défaut à TG) seulement en
        // relecture ; seul ci-2026-v2-1 est courant.
        let resolver =
            CountryPackResolver::from_current_and_reread_packs(vec![ci], vec![tg_v2.clone()])
                .expect("registry with TG pack in reread only");
        assert!(!resolver.is_current_pack("tg-2026-v2-2"));
        assert!(matches!(
            resolver.resolve_explicit(CountryCode::Tg, "2026-06-15"),
            Err(CountryPackError::UnknownPackId(_))
        ));
        assert!(matches!(
            resolver.explicit_pack(CountryCode::Tg),
            Err(CountryPackError::UnknownPackId(_))
        ));
        assert!(matches!(
            resolver.resolve(CountryCode::Tg, "tg-2026-v2-2", "2026-06-15"),
            Err(CountryPackError::UnknownPackId(_))
        ));
        assert!(matches!(
            resolver
                .clone()
                .with_explicit_assignment(CountryCode::Tg, "tg-2026-v2-2"),
            Err(CountryPackError::UnknownPackId(_))
        ));
        // Relecture par triplet exact toujours possible.
        assert_eq!(
            resolver
                .resolve_provenance(CountryCode::Tg, &tg_v2.provenance())
                .expect("reread by triplet")
                .provenance(),
            tg_v2.provenance()
        );
    }

    #[test]
    fn resolver_refuses_unknown_mismatched_and_out_of_period_packs() {
        let resolver = CountryPackResolver::embedded().expect("embedded packs load");
        assert_eq!(
            resolver.resolve(CountryCode::Ci, "ci-2099-v9", "2026-06-15"),
            Err(CountryPackError::UnknownPackId("ci-2099-v9".to_owned()))
        );
        assert!(matches!(
            resolver.resolve(CountryCode::Tg, "ci-2026-v2-1", "2026-06-15"),
            Err(CountryPackError::PackCountryMismatch { .. })
        ));
        // Pack CI retiré nommé pour TG : relecture seule, refusé
        // sans repli sur le pack courant d'un autre pays.
        assert!(matches!(
            resolver.resolve(CountryCode::Tg, "ci-2026-v1", "2026-06-15"),
            Err(CountryPackError::UnknownPackId(_))
        ));
        // Pas de réinterprétation historique : un document 2025 ne
        // prend pas silencieusement le pack 2026.
        assert!(matches!(
            resolver.resolve_explicit(CountryCode::Ci, "2025-12-31"),
            Err(CountryPackError::PackNotEffectiveOnDate { ref pack_id, .. })
                if pack_id == "ci-2026-v2-1"
        ));
        assert!(matches!(
            resolver.resolve_explicit(CountryCode::Ci, "15/06/2026"),
            Err(CountryPackError::InvalidDate(_))
        ));
        // Datation stricte TG v2 : avant le 01/01/2026 refus explicite,
        // aucun repli sur tg-2026-v1 ni sur l'historique figé.
        assert!(matches!(
            resolver.resolve_explicit(CountryCode::Tg, "2025-12-31"),
            Err(CountryPackError::PackNotEffectiveOnDate { ref pack_id, .. })
                if pack_id == "tg-2026-v2-2"
        ));
        assert!(matches!(
            resolver.resolve_explicit(CountryCode::Tg, ""),
            Err(CountryPackError::InvalidDate(_))
        ));
    }
    /// Revue CI partielle du 2026-12-24 (#111) : le pack réel
    /// `ci-2026-v2-1` (2.1.0, reviewed) se charge par le chargeur
    /// existant, triplet exact, triplets croisés refusés, quatre
    /// règles, sept mappings TVA et le mapping AIRSI 4478
    /// confirmés, trois taux réduits AIRSI non vérifiés reconnus
    /// pour information dans le flux achats (pas de retenue côté
    /// acheteur, aucun calcul), `published` refusé. L'embarqué
    /// l'affecte explicitement aux nouveaux dossiers CI ;
    /// `ci-2026-v1` et `ci-2026-v2` restent en relecture seule
    /// par triplet exact, jamais affectables, et le routage
    /// d'une référence AIRSI non vérifiée part en HITL à
    /// confiance maximale : zéro POSTED avant décision humaine.
    #[test]
    fn ci_v2_1_reviewed_partial_pack_loads_and_is_current() {
        let ci_v2_1_files: &[(&str, &[u8])] = &[
            (
                "country-packs/ci/ci-2026-v2-1/tax_rules.yaml",
                include_bytes!("../../../../country-packs/ci/ci-2026-v2-1/tax_rules.yaml"),
            ),
            (
                "country-packs/ci/ci-2026-v2-1/hitl_policies.yaml",
                include_bytes!("../../../../country-packs/ci/ci-2026-v2-1/hitl_policies.yaml"),
            ),
            (
                "country-packs/ci/ci-2026-v2-1/journal_codes.yaml",
                include_bytes!("../../../../country-packs/ci/ci-2026-v2-1/journal_codes.yaml"),
            ),
            (
                "country-packs/ci/ci-2026-v2-1/vat_account_mappings.yaml",
                include_bytes!(
                    "../../../../country-packs/ci/ci-2026-v2-1/vat_account_mappings.yaml"
                ),
            ),
        ];
        let ci_v2_1_manifest_yaml =
            include_str!("../../../../country-packs/ci/ci-2026-v2-1/manifest.yaml");
        let ci_v2_1 = load_embedded_pack(&EmbeddedPack {
            manifest_yaml: ci_v2_1_manifest_yaml,
            files: ci_v2_1_files,
        })
        .expect("ci-2026-v2-1 real files load through existing loader");
        assert_eq!(ci_v2_1.manifest.pack_id, "ci-2026-v2-1");
        assert_eq!(ci_v2_1.manifest.pack_version, "2.1.0");
        assert_eq!(ci_v2_1.manifest.status, CountryPackStatus::Reviewed);
        let triplet = ci_v2_1.provenance();
        assert_eq!(
            triplet.content_hash,
            "sha256:c6d45c77fa20df03ef88f9ae8aa7a37484bc2d5dd71e3c3143dd98d761d2ef71"
        );
        let validation = ci_v2_1
            .manifest
            .expert_validation
            .as_ref()
            .expect("expert validation tracée");
        assert_eq!(
            validation.reviewer.as_deref(),
            Some("Moussa Diago, expert-comptable (réponse signée)")
        );
        assert_eq!(validation.reviewed_on.as_deref(), Some("2026-12-24"));
        assert_eq!(validation.sources.len(), 8);

        // Trois règles confirmées, périmètres et sources exacts.
        let book = ci_v2_1.tax_rule_book();
        for (id, rate_bp, point) in [
            ("CI_VAT_REDUCED_9", Some(900), "Point 1"),
            ("CI_FNE_VAT_DEDUCTION", None, "Point 2"),
            ("CI_AIRSI_SERVICE_WITHHOLDING_2", Some(200), "Point 4"),
            (
                "CI_AIRSI_PUBLIC_SERVICE_WITHHOLDING_5",
                Some(500),
                "Point 5",
            ),
        ] {
            let rule = book.find(id).unwrap_or_else(|| panic!("{id} loaded"));
            assert!(rule.verified, "{id} verified");
            assert_eq!(rule.rate_bp, rate_bp, "{id} rate");
            assert!(
                rule.verification_note
                    .as_deref()
                    .is_some_and(|note| note.contains(point) && note.contains("2026-12-24")),
                "{id} note sourcée par point"
            );
        }
        assert_eq!(
            book.find("CI_VAT_REDUCED_9")
                .expect("vat 9")
                .effective_from
                .as_deref(),
            Some("2026-01-17")
        );
        assert!(book
            .find("CI_VAT_REDUCED_9")
            .expect("vat 9")
            .scope
            .as_deref()
            .is_some_and(|scope| scope.contains("jute") && scope.contains("engrais")));
        assert!(book
            .find("CI_FNE_VAT_DEDUCTION")
            .expect("fne")
            .scope
            .as_deref()
            .is_some_and(|scope| scope.contains("145 LPF") && scope.contains("perte")));
        assert!(book
            .find("CI_AIRSI_SERVICE_WITHHOLDING_2")
            .expect("airsi service")
            .scope
            .as_deref()
            .is_some_and(|scope| scope.contains("RNI/RSI") && scope.contains("libératoire")));

        // Trois taux réduits AIRSI non vérifiés : reconnaissance
        // achats pour information (quatrième écrit Diago), aucun
        // calcul, référence sur une ligne toujours bloquante,
        // jamais POSTED automatique.
        let unverified_airsi = [
            ("CI_AIRSI_REDUCED_2", 200),
            ("CI_AIRSI_REDUCED_1_5", 150),
            ("CI_AIRSI_REDUCED_0_2", 20),
        ];
        assert!(book.find("CI_AIRSI_REDUCED_2_5").is_none());
        for (id, rate_bp) in unverified_airsi {
            let rule = book.find(id).unwrap_or_else(|| panic!("{id} loaded"));
            assert!(!rule.verified, "{id} unverified");
            assert_eq!(rule.rate_bp, Some(rate_bp), "{id} rate");
            assert!(book.is_airsi_reduced_purchase_recognition(rule));
            assert!(
                matches!(
                    book.calculate_tax(rule, crate::model::Xof(100_000)),
                    Err(crate::tax::TaxError::UnverifiedTaxRule(_))
                ),
                "{id} aucun calcul"
            );
            assert_eq!(
                book.validate_references(&[id.to_owned()], "2026-06-15")
                    .expect("reference known"),
                [id.to_owned()],
                "{id} référencée = revue humaine"
            );
        }
        let airsi = book
            .resolve(CountryCode::Ci, TaxRuleKind::Airsi, "2026-06-15")
            .expect("airsi resolve");
        assert_eq!(airsi.hitl_reasons.len(), 3);
        for (id, _) in unverified_airsi {
            assert!(airsi.hitl_reasons.iter().any(|reason| {
                reason.policy_id.as_deref() == Some(id)
                    && reason.severity == crate::model::Severity::Blocking
                    && reason.detail.as_deref().is_some_and(|detail| {
                        detail.contains("liste officielle des produits DGI")
                            && detail.contains("ne se retient pas côté acheteur")
                    })
            }));
        }
        // Confiance maximale + avertissement = HITL, jamais POSTED.
        assert!(matches!(
            route(
                ConfidenceBp::new(10_000).expect("confidence"),
                DEFAULT_CONFIDENCE_THRESHOLD_BP,
                airsi.hitl_reasons.clone(),
            ),
            Routing::Hitl(_)
        ));
        // Toute autre règle non vérifiée reste refusée au calcul,
        // avec motif : règle historique CI TVA réduite 9 %.
        let historical =
            TaxRuleBook::historical_for_country(CountryCode::Ci).expect("historical book");
        let other = historical
            .find("CI_VAT_REDUCED_9")
            .expect("historical vat 9");
        assert!(!historical.is_airsi_reduced_purchase_recognition(other));
        assert!(matches!(
            other.calculate_tax(crate::model::Xof(100_000)),
            Err(crate::tax::TaxError::UnverifiedTaxRule(_))
        ));
        // Non-régression v1/v2/historique : mêmes identifiants
        // 1,5 % / 0,2 % hors triplet 2.1.0 = reconnaissance
        // refusée, calcul refusé et motif ordinaire. Le livre
        // 2.1.0 privé de sa provenance refuse aussi.
        for (label, old_book) in [
            (
                "v1",
                TaxRuleBook::from_yaml(include_str!(
                    "../../../../country-packs/ci/ci-2026-v1/tax_rules.yaml"
                ))
                .expect("ci v1 tax rules"),
            ),
            (
                "v2",
                TaxRuleBook::from_yaml(include_str!(
                    "../../../../country-packs/ci/ci-2026-v2/tax_rules.yaml"
                ))
                .expect("ci v2 tax rules"),
            ),
            ("historique", historical.clone()),
        ] {
            for id in ["CI_AIRSI_REDUCED_1_5", "CI_AIRSI_REDUCED_0_2"] {
                let rule = old_book.find(id).unwrap_or_else(|| panic!("{label} {id}"));
                assert!(
                    !old_book.is_airsi_reduced_purchase_recognition(rule),
                    "{label} {id}"
                );
                assert!(
                    matches!(
                        old_book.calculate_tax(rule, crate::model::Xof(100_000)),
                        Err(crate::tax::TaxError::UnverifiedTaxRule(_))
                    ),
                    "{label} {id} calcul refusé"
                );
            }
            let resolved = old_book
                .resolve(CountryCode::Ci, TaxRuleKind::Airsi, "2026-06-15")
                .expect("old airsi resolve");
            assert!(
                resolved.hitl_reasons.iter().all(|reason| reason
                    .detail
                    .as_deref()
                    .is_none_or(|detail| !detail.contains(
                        "taux réduit AIRSI non vérifié, liste officielle DGI manquante"
                    ))),
                "{label} motif ordinaire inchangé"
            );
        }
        let mut stripped = book.clone();
        stripped.pack_provenance = None;
        let rule = stripped.find("CI_AIRSI_REDUCED_2").expect("reduced 2");
        assert!(!stripped.is_airsi_reduced_purchase_recognition(rule));
        assert!(matches!(
            stripped.calculate_tax(rule, crate::model::Xof(100_000)),
            Err(crate::tax::TaxError::UnverifiedTaxRule(_))
        ));

        // Sept mappings TVA confirmés (point 7) + mapping AIRSI
        // 4478 confirmé (point 6), codes/rôles/libellés/périmètres.
        let mappings = ci_v2_1.vat_mapping_book().expect("mappings loaded");
        assert_eq!(mappings.mappings.len(), 8);
        assert!(mappings.mappings.iter().all(|mapping| mapping.verified));
        assert!(mappings.mappings[..7].iter().all(|mapping| mapping
            .verification_note
            .as_deref()
            .is_some_and(|note| note.contains("Point 7"))
            && mapping.source.contains("Point 7")));
        assert!(ci_v2_1.unverified_vat_mapping_reasons().is_empty());
        let by_account: Vec<(&str, &str)> = mappings
            .mappings
            .iter()
            .map(|mapping| (mapping.account_code.as_str(), mapping.label.as_str()))
            .collect();
        assert_eq!(
            by_account,
            [
                ("4441", "État, TVA due"),
                ("4449", "État, crédit de TVA à reporter"),
                ("4451", "TVA récupérable sur immobilisations"),
                ("4452", "TVA récupérable sur achats"),
                ("4453", "TVA récupérable sur transport"),
                (
                    "4454",
                    "TVA récupérable sur services extérieurs et autres charges"
                ),
                ("4431", "TVA facturée sur ventes de biens"),
                ("4478", "Retenues AIRSI"),
            ]
        );
        let airsi_mapping = mappings
            .find(crate::country_pack::VatMappingRole::AirsiWithholding)
            .expect("mapping AIRSI 4478");
        assert_eq!(airsi_mapping.account_code, "4478");
        assert!(airsi_mapping.verified);

        // `published` refusé par le vrai chargeur (trois taux
        // réduits AIRSI non vérifiés), le hash excluant le statut.
        let published_yaml = ci_v2_1_manifest_yaml.replace("status: reviewed", "status: published");
        assert!(matches!(
            CountryPackManifest::from_yaml_with_file_contents(
                &published_yaml,
                ci_v2_1_files.iter().copied(),
            ),
            Err(CountryPackError::UnverifiedRulePublishable(_))
        ));

        // Embarqué : courant CI 2.1.0 au triplet exact, v1/v2 en
        // relecture seule par triplet exact, jamais affectables.
        let embedded = CountryPackResolver::embedded().expect("embedded packs load");
        assert_eq!(
            CountryPackResolver::explicit_pack_id(CountryCode::Ci),
            "ci-2026-v2-1"
        );
        let current = embedded
            .resolve_explicit(CountryCode::Ci, "2026-06-15")
            .expect("CI current resolves");
        assert_eq!(current.provenance(), triplet);
        assert!(embedded.is_current_pack("ci-2026-v2-1"));
        assert!(!embedded.is_current_pack("ci-2026-v1"));
        assert!(!embedded.is_current_pack("ci-2026-v2"));
        // Date hors période : refus sur le pack courant exact,
        // aucun repli sur v1/v2 en relecture.
        assert!(matches!(
            embedded.resolve_explicit(CountryCode::Ci, "2025-12-31"),
            Err(CountryPackError::PackNotEffectiveOnDate { ref pack_id, .. })
                if pack_id == "ci-2026-v2-1"
        ));
        let ci_v1 = embedded
            .resolve_named(CountryCode::Ci, "ci-2026-v1")
            .expect("CI v1 reread")
            .clone();
        let ci_v1_triplet = ci_v1.provenance();
        assert_eq!(ci_v1_triplet.pack_version, "1.0.0");
        assert_eq!(
            ci_v1_triplet.content_hash,
            "sha256:1d071fe9fe717b3fbae9b87f44595453cce33653c8cebf3870f98e999cbedc9b"
        );
        assert!(ci_v1.vat_mapping_book().is_none());
        let ci_v2 = embedded
            .resolve_named(CountryCode::Ci, "ci-2026-v2")
            .expect("CI v2 reread")
            .clone();
        assert_eq!(ci_v2.manifest.status, CountryPackStatus::Draft);
        let ci_v2_triplet = ci_v2.provenance();
        assert_eq!(ci_v2_triplet.pack_version, "2.0.0");
        assert_eq!(
            ci_v2_triplet.content_hash,
            "sha256:a5b57d5b8c341aeff500d8c7f0b877fec6a887befa1a8e699df9d2a1f621ed04"
        );

        // Registre isolé de même forme : courant 2.1.0, relecture
        // v1/v2. Triplets exacts relus, croisés refusés, mauvais
        // pays refusé, aucune réaffectation des anciens packs.
        let isolated = CountryPackResolver::from_current_and_reread_packs(
            vec![ci_v2_1.clone()],
            vec![ci_v1, ci_v2],
        )
        .expect("isolated registry");
        for exact in [&triplet, &ci_v1_triplet, &ci_v2_triplet] {
            assert_eq!(
                isolated
                    .resolve_provenance(CountryCode::Ci, exact)
                    .expect("triplet exact")
                    .provenance(),
                *exact
            );
            assert_eq!(
                embedded
                    .resolve_provenance(CountryCode::Ci, exact)
                    .expect("triplet exact embarqué")
                    .provenance(),
                *exact
            );
        }
        for crossed in [
            PackProvenance {
                pack_id: "ci-2026-v2-1".to_owned(),
                pack_version: "2.0.0".to_owned(),
                content_hash: triplet.content_hash.clone(),
            },
            PackProvenance {
                pack_id: "ci-2026-v2".to_owned(),
                pack_version: "2.1.0".to_owned(),
                content_hash: ci_v2_triplet.content_hash.clone(),
            },
            PackProvenance {
                pack_id: "ci-2026-v2-1".to_owned(),
                pack_version: "2.1.0".to_owned(),
                content_hash: ci_v2_triplet.content_hash.clone(),
            },
            PackProvenance {
                pack_id: "ci-2026-v2".to_owned(),
                pack_version: "2.0.0".to_owned(),
                content_hash: triplet.content_hash.clone(),
            },
            PackProvenance {
                pack_id: "ci-2026-v1".to_owned(),
                pack_version: "2.1.0".to_owned(),
                content_hash: triplet.content_hash.clone(),
            },
            PackProvenance {
                pack_id: "ci-2026-v2-1".to_owned(),
                pack_version: "1.0.0".to_owned(),
                content_hash: ci_v1_triplet.content_hash.clone(),
            },
            PackProvenance {
                pack_id: "ci-2026-v2-1".to_owned(),
                pack_version: String::new(),
                content_hash: String::new(),
            },
        ] {
            assert!(matches!(
                isolated.resolve_provenance(CountryCode::Ci, &crossed),
                Err(CountryPackError::ProvenanceMismatch { .. })
            ));
            assert!(matches!(
                embedded.resolve_provenance(CountryCode::Ci, &crossed),
                Err(CountryPackError::ProvenanceMismatch { .. })
            ));
        }
        // Mauvais pays : triplet CI exact demandé pour TG refusé.
        assert!(matches!(
            embedded.resolve_provenance(CountryCode::Tg, &triplet),
            Err(CountryPackError::PackCountryMismatch { .. })
        ));
        assert!(matches!(
            embedded.resolve_provenance(CountryCode::Tg, &ci_v1_triplet),
            Err(CountryPackError::PackCountryMismatch { .. })
        ));
        // Anciens packs non affectables, isolé comme embarqué.
        for pack_id in ["ci-2026-v1", "ci-2026-v2"] {
            for resolver in [&isolated, embedded] {
                assert!(!resolver.is_current_pack(pack_id));
                assert!(matches!(
                    resolver.resolve(CountryCode::Ci, pack_id, "2026-06-15"),
                    Err(CountryPackError::UnknownPackId(_))
                ));
                assert!(matches!(
                    resolver
                        .clone()
                        .with_explicit_assignment(CountryCode::Ci, pack_id),
                    Err(CountryPackError::UnknownPackId(_))
                ));
            }
        }
    }
}
