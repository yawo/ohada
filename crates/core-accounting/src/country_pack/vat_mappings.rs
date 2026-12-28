//! Mappings de comptes TVA SYSCOHADA en données de Country Pack (#111).
//!
//! Les numéros de comptes vivent dans `vat_account_mappings.yaml` du
//! pack, jamais en dur dans le code, et aucun taux n'y est supposé :
//! les taux restent dans `tax_rules.yaml`. Tant qu'un mapping est
//! `verified: false` (validation écrite de l'expert-comptable local
//! en attente, voir `docs/fiscal-validation.md`), il bloque tout
//! traitement fiscal automatique : [`VatAccountMappingBook::automatic_use`]
//! refuse et [`VatAccountMappingBook::hitl_reasons`] fournit le motif
//! bloquant à afficher en revue humaine. Aucune déclaration, même
//! brouillon, ne s'appuie sur un mapping non validé.
//!
//! Arrondis : montants entiers XOF, écriture toujours exactement
//! équilibrée. La tolérance de 5 XOF est un contrôle d'extraction
//! OCR (`HT + TVA = TTC` imprimés), jamais une tolérance
//! d'équilibre d'écriture : un écart de 1 XOF bloque l'écriture
//! (voir `JournalEntryDraft::balance`).

use crate::model::{
    AccountCode, ConfidenceBp, CountryCode, HitlReason, HitlReasonCode, Routing, Severity,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use thiserror::Error;

/// Rôle fiscal d'un mapping TVA. Le compte associé est une donnée du
/// pack ; le rôle ne code aucun numéro de compte.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum VatMappingRole {
    /// TVA nette due de la période (régularisation).
    VatDue,
    /// Crédit de TVA à reporter sur la période suivante.
    VatCreditCarryForward,
    /// TVA récupérable sur immobilisations.
    VatRecoverableFixedAssets,
    /// TVA récupérable sur achats.
    VatRecoverablePurchases,
    /// Autre sous-compte de TVA récupérable par nature, à préciser
    /// par l'expert local (libellé non confirmé au catalogue).
    #[serde(rename = "VAT_RECOVERABLE_OTHER_1")]
    VatRecoverableOther1,
    /// Autre sous-compte de TVA récupérable par nature, à préciser
    /// par l'expert local (libellé non confirmé au catalogue).
    #[serde(rename = "VAT_RECOVERABLE_OTHER_2")]
    VatRecoverableOther2,
    /// TVA collectée/facturée, périmètre par fait générateur à
    /// valider : ne jamais agréger toutes les ventes sans validation.
    VatCollected,
    /// Retenues AIRSI (point 6 confirmé le 2026-12-24 : compte
    /// 4478 dans le pack CI 2.1.0). Rôle optionnel, hors des sept
    /// rôles TVA requis ; aucun autre pack n'est tenu de le porter.
    AirsiWithholding,
    /// Retenues SN art. 200/201 (points 5/6 confirmés le
    /// 2026-12-24 : compte 4478 dans le pack SN 1.1.0). Rôle
    /// optionnel, hors des sept rôles TVA requis ; aucun autre
    /// pack n'est tenu de le porter, aucun branchement moteur.
    #[serde(rename = "SN_WITHHOLDING_ART200_201")]
    SnWithholdingArt200201,
    /// Retenues TG art. 99 LPF, prestataires résidents (#192) :
    /// compte collectif 447 confirmé par écrit par l'expert
    /// togolais (crédit, subdivision selon le plan de comptes),
    /// jamais 4478 (AIRSI CI) ni un nouveau 447x. Rôle optionnel,
    /// hors des sept rôles TVA requis.
    #[serde(rename = "TG_WITHHOLDING_ART99_RESIDENT")]
    TgWithholdingArt99Resident,
    /// Retenues TG art. 98 LPF, prestataires non-résidents
    /// (#192) : même compte collectif 447 que l'art. 99, nature
    /// distinguée par le rôle et la règle, pas par le compte.
    #[serde(rename = "TG_WITHHOLDING_ART98_NON_RESIDENT")]
    TgWithholdingArt98NonResident,
}

impl VatMappingRole {
    /// Rôles de retenue à la source : plusieurs natures peuvent
    /// partager le même compte collectif (447 TG art. 98/99),
    /// la distinction vit dans le rôle et la règle fiscale.
    pub fn is_withholding(self) -> bool {
        matches!(
            self,
            Self::AirsiWithholding
                | Self::SnWithholdingArt200201
                | Self::TgWithholdingArt99Resident
                | Self::TgWithholdingArt98NonResident
        )
    }
}

impl VatMappingRole {
    /// Rôles requis pour un livre de mappings complet (#111).
    pub const REQUIRED: [Self; 7] = [
        Self::VatDue,
        Self::VatCreditCarryForward,
        Self::VatRecoverableFixedAssets,
        Self::VatRecoverablePurchases,
        Self::VatRecoverableOther1,
        Self::VatRecoverableOther2,
        Self::VatCollected,
    ];
}

/// Un mapping rôle -> compte, tel que déclaré dans les données du pack.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VatAccountMapping {
    pub id: String,
    pub country: CountryCode,
    pub role: VatMappingRole,
    pub account_code: String,
    pub label: String,
    pub verified: bool,
    pub verification_note: Option<String>,
    pub source: String,
    pub scope: Option<String>,
}

impl VatAccountMapping {
    /// Motif HITL bloquant si le mapping n'est pas vérifié.
    pub fn hitl_reason(&self) -> Option<HitlReason> {
        if self.verified {
            return None;
        }
        Some(HitlReason {
            code: HitlReasonCode::UnverifiedTaxRule,
            severity: Severity::Blocking,
            policy_id: Some(self.id.clone()),
            detail: self.verification_note.clone(),
        })
    }
}

/// Livre de mappings TVA d'un pack pays.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VatAccountMappingBook {
    pub version: u32,
    pub country: CountryCode,
    pub mappings: Vec<VatAccountMapping>,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum VatMappingError {
    #[error("livre de mappings TVA invalide: {0}")]
    InvalidBook(String),
    #[error("mapping TVA inconnu pour le rôle {0:?}")]
    UnknownRole(VatMappingRole),
}

impl VatAccountMappingBook {
    pub fn from_yaml(yaml: &str) -> Result<Self, VatMappingError> {
        let book: Self = serde_yaml::from_str(yaml)
            .map_err(|error| VatMappingError::InvalidBook(error.to_string()))?;
        book.validate()?;
        Ok(book)
    }

    pub fn validate(&self) -> Result<(), VatMappingError> {
        let invalid = |message: String| VatMappingError::InvalidBook(message);
        if self.version == 0 {
            return Err(invalid("version doit être supérieure à 0".to_owned()));
        }
        let mut ids = BTreeSet::new();
        let mut roles = BTreeSet::new();
        // Compte -> rôles qui le portent : un compte collectif de
        // retenues peut être partagé entre natures de retenue
        // (447 TG art. 98/99, #192), jamais avec un rôle TVA ni
        // entre rôles TVA.
        let mut accounts: std::collections::BTreeMap<&str, Vec<VatMappingRole>> =
            std::collections::BTreeMap::new();
        for mapping in &self.mappings {
            if mapping.id.trim().is_empty() || !ids.insert(mapping.id.as_str()) {
                return Err(invalid(format!("id dupliqué ou vide: {}", mapping.id)));
            }
            if mapping.country != self.country {
                return Err(invalid(format!(
                    "mapping {} d'un autre pays que le livre",
                    mapping.id
                )));
            }
            if !roles.insert(mapping.role) {
                return Err(invalid(format!("rôle dupliqué: {:?}", mapping.role)));
            }
            let account = AccountCode::new(&mapping.account_code)
                .map_err(|_| invalid(format!("compte invalide: {}", mapping.account_code)))?;
            if account.class() != 4 {
                return Err(invalid(format!(
                    "compte TVA hors classe 4: {}",
                    mapping.account_code
                )));
            }
            let sharing = accounts.entry(mapping.account_code.as_str()).or_default();
            if !sharing.is_empty()
                && !(mapping.role.is_withholding()
                    && sharing.iter().all(|role| role.is_withholding()))
            {
                return Err(invalid(format!(
                    "compte dupliqué: {}",
                    mapping.account_code
                )));
            }
            sharing.push(mapping.role);
            if mapping.label.trim().is_empty() || mapping.source.trim().is_empty() {
                return Err(invalid(format!(
                    "libellé ou source manquant: {}",
                    mapping.id
                )));
            }
            if !mapping.verified
                && mapping
                    .verification_note
                    .as_deref()
                    .map_or(true, |note| note.trim().is_empty())
            {
                return Err(invalid(format!(
                    "mapping non vérifié sans motif: {}",
                    mapping.id
                )));
            }
        }
        for role in VatMappingRole::REQUIRED {
            if !roles.contains(&role) {
                return Err(invalid(format!("rôle requis manquant: {role:?}")));
            }
        }
        Ok(())
    }

    pub fn find(&self, role: VatMappingRole) -> Option<&VatAccountMapping> {
        self.mappings.iter().find(|mapping| mapping.role == role)
    }

    /// Motifs HITL bloquants de tous les mappings non vérifiés,
    /// affichables tels quels en revue humaine.
    pub fn hitl_reasons(&self) -> Vec<HitlReason> {
        self.mappings
            .iter()
            .filter_map(VatAccountMapping::hitl_reason)
            .collect()
    }

    /// Usage automatique d'un mapping : refusé tant qu'il n'est pas
    /// vérifié. L'appelant part en HITL avec le motif retourné ;
    /// aucune confiance, même maximale, ne passe outre (voir
    /// [`Self::route_automatic`]).
    pub fn automatic_use(
        &self,
        role: VatMappingRole,
    ) -> Result<&VatAccountMapping, VatMappingUseRefusal> {
        let mapping = self
            .find(role)
            .ok_or(VatMappingUseRefusal::UnknownRole(role))?;
        match mapping.hitl_reason() {
            Some(reason) => Err(VatMappingUseRefusal::Unverified(reason)),
            None => Ok(mapping),
        }
    }

    /// Routage d'un traitement fiscal automatique s'appuyant sur ce
    /// livre : tout mapping non vérifié force HITL, quelle que soit
    /// la confiance.
    pub fn route_automatic(&self, confidence: ConfidenceBp, threshold_bp: u16) -> Routing {
        crate::model::route(confidence, threshold_bp, self.hitl_reasons())
    }
}

/// Refus d'usage automatique d'un mapping TVA.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum VatMappingUseRefusal {
    #[error("mapping TVA inconnu pour le rôle {0:?}")]
    UnknownRole(VatMappingRole),
    #[error("mapping TVA non vérifié: traitement automatique bloqué, revue humaine requise")]
    Unverified(HitlReason),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::country_pack::{CountryPackManifest, CountryPackStatus};
    use crate::model::{
        AccountCatalog, AccountingError, JournalEntryDraft, JournalLine, LineRole, Side, Xof,
        DEFAULT_CONFIDENCE_THRESHOLD_BP,
    };

    const CI_V2_MANIFEST: &str =
        include_str!("../../../../country-packs/ci/ci-2026-v2/manifest.yaml");
    const TG_V2_MANIFEST: &str =
        include_str!("../../../../country-packs/tg/tg-2026-v2/manifest.yaml");
    const CI_V2_MAPPINGS: &str =
        include_str!("../../../../country-packs/ci/ci-2026-v2/vat_account_mappings.yaml");
    const TG_V2_MAPPINGS: &str =
        include_str!("../../../../country-packs/tg/tg-2026-v2/vat_account_mappings.yaml");

    fn v2_files(country: CountryCode) -> Vec<(&'static str, &'static [u8])> {
        match country {
            CountryCode::Ci => vec![
                (
                    "country-packs/ci/ci-2026-v2/tax_rules.yaml",
                    include_bytes!("../../../../country-packs/ci/ci-2026-v2/tax_rules.yaml")
                        as &[u8],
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
                    CI_V2_MAPPINGS.as_bytes(),
                ),
            ],
            CountryCode::Tg => vec![
                (
                    "country-packs/tg/tg-2026-v2/tax_rules.yaml",
                    include_bytes!("../../../../country-packs/tg/tg-2026-v2/tax_rules.yaml")
                        as &[u8],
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
                    TG_V2_MAPPINGS.as_bytes(),
                ),
            ],
            CountryCode::Sn => vec![
                (
                    "country-packs/sn/sn-2026-v1/tax_rules.yaml",
                    include_bytes!("../../../../country-packs/sn/sn-2026-v1/tax_rules.yaml")
                        as &[u8],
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
                    include_bytes!(
                        "../../../../country-packs/sn/sn-2026-v1/vat_account_mappings.yaml"
                    ),
                ),
            ],
        }
    }

    #[test]
    fn v2_packs_carry_vat_mappings_from_data_ci_draft_tg_reviewed() {
        for (country, manifest_yaml, mappings_yaml, pack_id) in [
            (
                CountryCode::Ci,
                CI_V2_MANIFEST,
                CI_V2_MAPPINGS,
                "ci-2026-v2",
            ),
            (
                CountryCode::Tg,
                TG_V2_MANIFEST,
                TG_V2_MAPPINGS,
                "tg-2026-v2",
            ),
        ] {
            let manifest =
                CountryPackManifest::from_yaml_with_file_contents(manifest_yaml, v2_files(country))
                    .expect("draft v2 pack loads with exact referenced contents");
            assert_eq!(manifest.pack_id, pack_id);
            assert_eq!(manifest.pack_version, "2.0.0");
            match country {
                // CI v2 historique : draft, aucune validation,
                // mappings non vérifiés, relecture seule
                // (courant CI = ci-2026-v2-1).
                CountryCode::Ci => {
                    assert_eq!(manifest.status, CountryPackStatus::Draft);
                    assert!(manifest.expert_validation.is_none());
                }
                // TG : reviewed pour les sept mappings confirmés par
                // écrit le 2026-12-23 (#111), pack courant des
                // nouveaux traitements ; pas published (six règles
                // fiscales encore non vérifiées).
                CountryCode::Tg => {
                    assert_eq!(manifest.status, CountryPackStatus::Reviewed);
                    let validation = manifest
                        .expert_validation
                        .as_ref()
                        .expect("validation TG tracée");
                    assert_eq!(validation.reviewed_on.as_deref(), Some("2026-12-23"));
                }
                CountryCode::Sn => {
                    assert_eq!(manifest.status, CountryPackStatus::Draft);
                    assert!(manifest.expert_validation.is_none());
                }
            }

            let book = VatAccountMappingBook::from_yaml(mappings_yaml).expect("mappings parse");
            assert_eq!(book.country, country);
            // Comptes attendus lus dans les données du pack (#111),
            // jamais 4455/4456 pour la régularisation.
            let accounts: Vec<&str> = book
                .mappings
                .iter()
                .map(|mapping| mapping.account_code.as_str())
                .collect();
            assert_eq!(
                accounts,
                ["4441", "4449", "4451", "4452", "4453", "4454", "4431"]
            );
            match country {
                CountryCode::Ci => {
                    assert!(book.mappings.iter().all(|mapping| !mapping.verified))
                }
                // TG : 7 mappings vérifiés (confirmation écrite
                // 2026-12-23, 4453/4454 inclus).
                CountryCode::Tg => assert!(book.mappings.iter().all(|mapping| {
                    mapping.verified
                        && mapping
                            .verification_note
                            .as_deref()
                            .is_some_and(|note| note.contains("2026-12-23"))
                })),
                CountryCode::Sn => {
                    assert!(book.mappings.iter().all(|mapping| !mapping.verified))
                }
            }
            assert!(book
                .mappings
                .iter()
                .all(|mapping| !mapping.source.trim().is_empty()));
        }
    }

    #[test]
    fn unverified_mapping_blocks_automatic_use_and_routes_to_hitl_with_reason(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // CI uniquement : les mappings TG sont vérifiés depuis la
        // confirmation écrite du 2026-12-23 (#111).
        for mappings_yaml in [CI_V2_MAPPINGS] {
            let book = VatAccountMappingBook::from_yaml(mappings_yaml)?;
            for role in VatMappingRole::REQUIRED {
                let Err(VatMappingUseRefusal::Unverified(reason)) = book.automatic_use(role) else {
                    panic!("unverified mapping must refuse automatic use for {role:?}");
                };
                assert_eq!(reason.code, HitlReasonCode::UnverifiedTaxRule);
                assert_eq!(reason.severity, Severity::Blocking);
                assert!(reason.policy_id.is_some());
                assert!(reason
                    .detail
                    .as_deref()
                    .is_some_and(|detail| !detail.trim().is_empty()));
            }
            // Confiance maximale : toujours HITL, jamais d'auto-post.
            let routing =
                book.route_automatic(ConfidenceBp::new(10_000)?, DEFAULT_CONFIDENCE_THRESHOLD_BP);
            let Routing::Hitl(reasons) = routing else {
                panic!("unverified mappings must route to HITL");
            };
            assert_eq!(reasons.len(), VatMappingRole::REQUIRED.len());
            assert!(reasons
                .iter()
                .all(|reason| reason.severity == Severity::Blocking));
        }
        Ok(())
    }

    #[test]
    fn tg_verified_mappings_fixture_vat_all_seven_confirmed(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Pack courant TG chargé depuis ses fichiers réels, 7
        // mappings vérifiés
        // (confirmation écrite expert 2026-12-23, 4453/4454 inclus),
        // usage automatique autorisé par rôle.
        let manifest = CountryPackManifest::from_yaml_with_file_contents(
            TG_V2_MANIFEST,
            v2_files(CountryCode::Tg),
        )
        .expect("tg v2 pack loads");
        assert_eq!(manifest.status, CountryPackStatus::Reviewed);
        let book = VatAccountMappingBook::from_yaml(TG_V2_MAPPINGS)?;
        for role in VatMappingRole::REQUIRED {
            let mapping = book
                .automatic_use(role)
                .unwrap_or_else(|_| panic!("mapping TG vérifié utilisable pour {role:?}"));
            assert!(mapping.verified);
        }
        // Libellés exacts confirmés par écrit pour 4453/4454.
        assert_eq!(
            book.automatic_use(VatMappingRole::VatRecoverableOther1)
                .expect("4453 vérifié")
                .label,
            "TVA récupérable sur transport"
        );
        assert_eq!(
            book.automatic_use(VatMappingRole::VatRecoverableOther2)
                .expect("4454 vérifié")
                .label,
            "TVA récupérable sur services extérieurs et autres charges"
        );
        // Aucun motif bloquant de mapping : le garde-fou humain du
        // chemin normal est prouvé par le test d'intégration API
        // (seuil montant), pas par un mapping non vérifié.
        assert!(book.hitl_reasons().is_empty());
        assert!(matches!(
            book.route_automatic(ConfidenceBp::new(10_000)?, DEFAULT_CONFIDENCE_THRESHOLD_BP),
            Routing::AutoPost
        ));

        // Calcul TVA sur la fixture fictive existante
        // fixtures/extraction/tg-01-nominale.json : HT 100 000,
        // TVA imprimée 18 000, TTC 118 000. Le taux vient de la
        // règle du pack (TG_VAT_STANDARD, vérifiée), pas du test.
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../fixtures/extraction/tg-01-nominale.json"
        ))?;
        let ht = fixture["totals"]["total_ht"].as_i64().expect("total_ht");
        let printed_vat = fixture["totals"]["total_vat"].as_i64().expect("total_vat");
        let ttc = fixture["totals"]["total_ttc"].as_i64().expect("total_ttc");
        let tax_book = crate::tax::TaxRuleBook::from_yaml(include_str!(
            "../../../../country-packs/tg/tg-2026-v2/tax_rules.yaml"
        ))?;
        let rule = tax_book.find("TG_VAT_STANDARD").expect("règle TVA TG");
        assert!(rule.verified);
        assert_eq!(rule.calculate_tax(Xof(ht))?, Xof(printed_vat));
        assert_eq!(ht + printed_vat, ttc);
        // Le mapping récupérable sur achats du pack porte la ligne TVA.
        assert_eq!(
            book.automatic_use(VatMappingRole::VatRecoverablePurchases)
                .expect("4452 vérifié")
                .account_code,
            "4452"
        );
        Ok(())
    }

    #[test]
    fn one_xof_imbalance_always_blocks_the_entry() -> Result<(), Box<dyn std::error::Error>> {
        // La tolérance de 5 XOF ne concerne que le contrôle
        // d'extraction HT + TVA = TTC : 1 XOF d'écart bloque
        // l'écriture, sans exception.
        struct All;
        impl AccountCatalog for All {
            fn contains(&self, _: &AccountCode) -> bool {
                true
            }
        }
        let line = |line_no: u32, account: &str, side: Side, amount: i64| {
            Ok::<_, AccountingError>(JournalLine {
                line_no,
                account: AccountCode::new(account)?,
                side,
                amount: Xof(amount),
                role: LineRole::Other,
                third_party_id: None,
                label: None,
                tax_rule_id: None,
            })
        };
        let draft = JournalEntryDraft {
            id: "e".into(),
            tenant_id: "t".into(),
            journal_code: "OD".into(),
            entry_date: "2026-01-01".into(),
            description: "régularisation TVA".into(),
            document_id: None,
            reverses_entry_id: None,
            confidence: None,
            lines: vec![
                line(1, "4431", Side::Debit, 18_000)?,
                line(2, "4441", Side::Credit, 17_999)?,
            ],
        };
        assert_eq!(
            draft.balance(&All).err(),
            Some(AccountingError::Unbalanced {
                debit: 18_000,
                credit: 17_999
            })
        );
        Ok(())
    }

    #[test]
    fn rejects_incomplete_or_duplicated_mapping_books() {
        let incomplete = CI_V2_MAPPINGS.replace("role: VAT_DUE", "role: VAT_COLLECTED");
        assert!(matches!(
            VatAccountMappingBook::from_yaml(&incomplete),
            Err(VatMappingError::InvalidBook(_))
        ));
        let no_reason = CI_V2_MAPPINGS.replacen(
            "verification_note: \"TVA nette due",
            "verification_note: \"",
            1,
        );
        // Note tronquée mais non vide : toujours valide ; en revanche
        // un motif absent est refusé.
        assert!(VatAccountMappingBook::from_yaml(&no_reason).is_ok());
        let mut book = VatAccountMappingBook::from_yaml(CI_V2_MAPPINGS).expect("book");
        book.mappings[0].verification_note = None;
        assert!(matches!(
            book.validate(),
            Err(VatMappingError::InvalidBook(_))
        ));
    }
}
