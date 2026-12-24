//! Chargement et application des règles fiscales versionnées dans `specs/tax_rules_*.yaml`.

use crate::model::{CountryCode, HitlReason, HitlReasonCode, Severity, Xof};
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TaxRuleKind {
    Vat,
    Withholding,
    EInvoice,
    Airsi,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaxRule {
    pub id: String,
    pub country: CountryCode,
    pub kind: TaxRuleKind,
    pub rate_bp: Option<u32>,
    pub amount_xof: Option<i64>,
    pub effective_from: Option<String>,
    pub effective_to: Option<String>,
    pub source_url: Option<String>,
    pub verified: bool,
    pub verification_note: Option<String>,
    pub scope: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaxRuleBook {
    pub version: u32,
    pub country: CountryCode,
    pub rules: Vec<TaxRule>,
    /// Provenance du pack dont ce livre est issu, posée par le
    /// résolveur Country Pack. `None` pour un livre lu hors pack
    /// (YAML historique figé, fixture) : aucune exception
    /// d'avertissement ne s'y applique.
    #[serde(skip)]
    pub pack_provenance: Option<crate::country_pack::PackProvenance>,
}

/// Exception temporaire approuvée le 2026-12-24 : seuls ces trois
/// taux réduits AIRSI CI (ventes/importations), encore non vérifiés
/// faute de liste officielle DGI, peuvent être calculés/proposés.
/// La proposition part toujours en HITL avec l'avertissement
/// explicite ci-dessous, aucun POSTED automatique ; toute autre
/// règle non vérifiée reste refusée au calcul et bloquante.
/// Retirer l'exception dès la liste officielle DGI obtenue.
pub const UNVERIFIED_AIRSI_REDUCED_WARNING: &str =
    "taux réduit AIRSI non vérifié, liste officielle DGI manquante ; schéma d'écriture hypothèse non validée par l'expert (retenue opérée par l'acheteur, assiette HT, fournisseur diminué au crédit du 4478 non confirmés)";

/// Triplet exact du seul pack couvert par l'exception temporaire
/// ci-dessus : `ci-2026-v2-1` 2.1.0 reviewed, non affecté. Les
/// packs CI v1/v2 portent les mêmes identifiants 1,5 % / 0,2 %
/// (et 2,5 % historique) : sans cette borne par provenance,
/// l'exception les autoriserait aussi et changerait leurs motifs.
pub const AIRSI_REDUCED_EXCEPTION_PACK_ID: &str = "ci-2026-v2-1";
pub const AIRSI_REDUCED_EXCEPTION_PACK_VERSION: &str = "2.1.0";
pub const AIRSI_REDUCED_EXCEPTION_CONTENT_HASH: &str =
    "sha256:b3d355818968daa0380d74849795c69b33cf8b17a7e3579e93a9ccbb3fb358ed";

/// Vrai uniquement pour le triplet exact du pack 2.1.0.
pub fn is_airsi_reduced_exception_provenance(
    provenance: Option<&crate::country_pack::PackProvenance>,
) -> bool {
    provenance.is_some_and(|provenance| {
        provenance.pack_id == AIRSI_REDUCED_EXCEPTION_PACK_ID
            && provenance.pack_version == AIRSI_REDUCED_EXCEPTION_PACK_VERSION
            && provenance.content_hash == AIRSI_REDUCED_EXCEPTION_CONTENT_HASH
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaxResolution<'a> {
    pub rules: Vec<&'a TaxRule>,
    pub hitl_reasons: Vec<HitlReason>,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum TaxError {
    #[error("date invalide, format attendu YYYY-MM-DD: {0}")]
    InvalidDate(String),
    #[error("regle fiscale invalide: {0}")]
    InvalidRule(String),
    #[error("regle fiscale inconnue: {0}")]
    UnknownTaxRule(String),
    #[error("regle fiscale hors periode de validite: {0}")]
    TaxRuleNotApplicable(String),
    #[error("regle fiscale non verifiee: {0}")]
    UnverifiedTaxRule(String),
    #[error("la regle ne contient aucun taux applicable")]
    MissingRate,
    #[error("montant de base negatif interdit")]
    NegativeBase,
    #[error("depassement de capacite i64")]
    Overflow,
}

impl TaxRuleBook {
    // YAML de specs/ : référence d'équivalence pour les tests
    // uniquement ; la production charge les packs (#110) ou les
    // règles historiques figées ci-dessous.
    #[cfg(test)]
    const CI_RULES_YAML: &str = include_str!("../../../specs/tax_rules_ci.yaml");
    #[cfg(test)]
    const TG_RULES_YAML: &str = include_str!("../../../specs/tax_rules_tg.yaml");

    // Règles historiques figées (#110) : copies octet pour octet des
    // YAML chargés avant la #120, dans specs/historical/. Ne jamais
    // les aligner sur un pack ou sur specs/ : leur SHA-256 est
    // épinglé par test, et un changement de règles courantes ne doit
    // pas réinterpréter les anciennes propositions sans provenance.
    const HISTORICAL_CI_RULES_YAML: &str =
        include_str!("../../../specs/historical/tax_rules_ci.yaml");
    const HISTORICAL_TG_RULES_YAML: &str =
        include_str!("../../../specs/historical/tax_rules_tg.yaml");

    /// Adaptateur de compatibilité (#110) : livre de règles du pack
    /// COURANT explicitement affecté au pays du tenant, via le
    /// résolveur Country Pack. Sans date : réservé aux lectures
    /// catalogue et aux anciens appels ; tout calcul sur un
    /// document/écriture passe par `CountryPackResolver::resolve`
    /// daté, qui refuse un pack hors période d'effet au lieu de
    /// réinterpréter. Ne jamais l'utiliser pour une ancienne ligne
    /// sans provenance : voir `historical_for_country`.
    pub fn for_country(country: CountryCode) -> Result<Self, TaxError> {
        let resolver = crate::country_pack::CountryPackResolver::embedded()
            .map_err(|error| TaxError::InvalidRule(error.to_string()))?;
        let pack = resolver
            .explicit_pack(country)
            .map_err(|error| TaxError::InvalidRule(error.to_string()))?;
        Ok(pack.tax_rule_book().clone())
    }

    /// Livre de règles historiques figées d'avant la #120 (#110),
    /// pour recalculer l'affichage des anciennes lignes sans
    /// provenance de pack (vue document, détail HITL). Indépendant
    /// du pack courant et de `specs/tax_rules_*.yaml` : une évolution
    /// ultérieure des règles courantes ne réinterprète pas
    /// l'historique. Les nouveaux traitements et les lignes avec
    /// provenance passent par le résolveur Country Pack daté.
    pub fn historical_for_country(country: CountryCode) -> Result<Self, TaxError> {
        let yaml = match country {
            CountryCode::Ci => Self::HISTORICAL_CI_RULES_YAML,
            CountryCode::Tg => Self::HISTORICAL_TG_RULES_YAML,
            // #112 : aucun historique SN, jamais de repli CI/TG.
            CountryCode::Sn => {
                return Err(TaxError::InvalidRule(
                    "no historical tax rules for SN (draft pack, not activated)".to_owned(),
                ))
            }
        };
        Self::from_yaml(yaml)
    }

    pub fn find(&self, id: &str) -> Option<&TaxRule> {
        self.rules.iter().find(|rule| rule.id == id)
    }

    /// Exception temporaire bornée par provenance : vrai
    /// uniquement si ce livre est celui du pack CI 2.1.0 exact
    /// (triplet complet) ET la règle est l'un des trois taux
    /// réduits AIRSI non vérifiés (identifiant et taux exacts).
    /// Le même identifiant dans v1/v2/historique reste refusé.
    pub fn is_unverified_airsi_reduced_exception(&self, rule: &TaxRule) -> bool {
        is_airsi_reduced_exception_provenance(self.pack_provenance.as_ref())
            && rule.is_airsi_reduced_rate()
    }

    /// Calcule une règle de ce livre : vérifiée, ou taux réduit
    /// AIRSI de l'exception bornée par provenance ci-dessus.
    /// Toute autre règle non vérifiée est refusée avec motif.
    pub fn calculate_tax(&self, rule: &TaxRule, base: Xof) -> Result<Xof, TaxError> {
        if !rule.verified && !self.is_unverified_airsi_reduced_exception(rule) {
            return Err(TaxError::UnverifiedTaxRule(rule.id.clone()));
        }
        let rate_bp = rule.rate_bp.ok_or(TaxError::MissingRate)?;
        if rate_bp > 10_000 {
            return Err(TaxError::InvalidRule(rule.id.clone()));
        }
        calculate_tax(base, rate_bp)
    }

    /// Valide les identifiants de règles référencés par les lignes d'une
    /// écriture, à la date d'écriture : identifiant inconnu (ou d'un autre
    /// pays) et règle hors période de validité sont rejetés ; retourne les
    /// identifiants des règles connues mais non vérifiées, que le serveur
    /// enverra en HITL. Le client ne décide jamais de cet aiguillage.
    pub fn validate_references(&self, ids: &[String], date: &str) -> Result<Vec<String>, TaxError> {
        validate_date(date)?;
        let mut unverified: Vec<String> = Vec::new();
        for id in ids {
            let rule = self
                .find(id)
                .ok_or_else(|| TaxError::UnknownTaxRule(id.clone()))?;
            if rule
                .effective_from
                .as_deref()
                .is_some_and(|from| from > date)
                || rule.effective_to.as_deref().is_some_and(|to| to < date)
            {
                return Err(TaxError::TaxRuleNotApplicable(format!("{id} on {date}")));
            }
            if !rule.verified && !unverified.contains(id) {
                unverified.push(id.clone());
            }
        }
        Ok(unverified)
    }

    pub fn from_yaml(yaml: &str) -> Result<Self, TaxError> {
        let book: Self =
            serde_yaml::from_str(yaml).map_err(|error| TaxError::InvalidRule(error.to_string()))?;
        book.validate()?;
        Ok(book)
    }

    pub fn validate(&self) -> Result<(), TaxError> {
        for rule in &self.rules {
            if rule.id.trim().is_empty() || rule.country != self.country {
                return Err(TaxError::InvalidRule(rule.id.clone()));
            }
            match (rule.rate_bp, rule.amount_xof) {
                (Some(rate), None) if rate <= 10_000 => {}
                (None, Some(amount)) if amount >= 0 => {}
                (None, None) if rule.kind == TaxRuleKind::EInvoice => {}
                _ => return Err(TaxError::InvalidRule(rule.id.clone())),
            }
            if let Some(from) = &rule.effective_from {
                validate_date(from)?;
            }
            if let Some(to) = &rule.effective_to {
                validate_date(to)?;
            }
            if let (Some(from), Some(to)) = (&rule.effective_from, &rule.effective_to) {
                if from > to {
                    return Err(TaxError::InvalidRule(rule.id.clone()));
                }
            }
        }
        Ok(())
    }

    /// Retourne toutes les règles applicables, et une raison bloquante pour chaque règle
    /// non vérifiée. Plusieurs règles peuvent partager une nature fiscale (ex. retenues).
    pub fn resolve(
        &self,
        country: CountryCode,
        kind: TaxRuleKind,
        date: &str,
    ) -> Result<TaxResolution<'_>, TaxError> {
        validate_date(date)?;
        let rules: Vec<_> = self
            .rules
            .iter()
            .filter(|rule| {
                rule.country == country
                    && rule.kind == kind
                    && rule
                        .effective_from
                        .as_deref()
                        .map_or(true, |from| from <= date)
                    && rule.effective_to.as_deref().map_or(true, |to| to >= date)
            })
            .collect();
        let hitl_reasons = rules
            .iter()
            .filter(|rule| !rule.verified)
            .map(|rule| HitlReason {
                code: HitlReasonCode::UnverifiedTaxRule,
                severity: Severity::Blocking,
                policy_id: Some(rule.id.clone()),
                detail: if self.is_unverified_airsi_reduced_exception(rule) {
                    Some(format!(
                        "{} : {}",
                        UNVERIFIED_AIRSI_REDUCED_WARNING, rule.id
                    ))
                } else {
                    rule.verification_note.clone()
                },
            })
            .collect();
        Ok(TaxResolution {
            rules,
            hitl_reasons,
        })
    }
}

impl TaxRule {
    /// Forme d'un taux réduit AIRSI CI (identifiant ET taux
    /// exacts), sans provenance : ne suffit jamais à autoriser
    /// un calcul, voir `TaxRuleBook::is_unverified_airsi_reduced_exception`.
    pub fn is_airsi_reduced_rate(&self) -> bool {
        !self.verified
            && self.country == CountryCode::Ci
            && self.kind == TaxRuleKind::Airsi
            && matches!(
                (self.id.as_str(), self.rate_bp),
                ("CI_AIRSI_REDUCED_2", Some(200))
                    | ("CI_AIRSI_REDUCED_1_5", Some(150))
                    | ("CI_AIRSI_REDUCED_0_2", Some(20))
            )
    }

    /// Calcul hors livre : règles vérifiées uniquement. Le calcul
    /// sous exception passe par `TaxRuleBook::calculate_tax`,
    /// qui contrôle la provenance du pack.
    pub fn calculate_tax(&self, base: Xof) -> Result<Xof, TaxError> {
        if !self.verified {
            return Err(TaxError::UnverifiedTaxRule(self.id.clone()));
        }
        let rate_bp = self.rate_bp.ok_or(TaxError::MissingRate)?;
        if rate_bp > 10_000 {
            return Err(TaxError::InvalidRule(self.id.clone()));
        }
        calculate_tax(base, rate_bp)
    }
}

/// Calcule un taux en points de base, arrondi au FCFA le plus proche; les demis
/// sont arrondis à l'entier supérieur. Le calcul intermédiaire utilise un entier large.
fn calculate_tax(base: Xof, rate_bp: u32) -> Result<Xof, TaxError> {
    if base.0 < 0 {
        return Err(TaxError::NegativeBase);
    }
    let numerator = i128::from(base.0) * i128::from(rate_bp) + 5_000;
    let amount = numerator / 10_000;
    let amount = i64::try_from(amount).map_err(|_| TaxError::Overflow)?;
    Ok(Xof(amount))
}

pub(crate) fn validate_date(date: &str) -> Result<(), TaxError> {
    let invalid = || TaxError::InvalidDate(date.to_owned());
    if date.len() != 10
        || !date.bytes().enumerate().all(|(index, byte)| match index {
            4 | 7 => byte == b'-',
            _ => byte.is_ascii_digit(),
        })
    {
        return Err(invalid());
    }
    let year = date[0..4].parse::<u32>().map_err(|_| invalid())?;
    let month = date[5..7].parse::<u32>().map_err(|_| invalid())?;
    let day = date[8..10].parse::<u32>().map_err(|_| invalid())?;
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days_in_month = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return Err(invalid()),
    };
    if day == 0 || day > days_in_month {
        return Err(invalid());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const CI_RULES: &str = TaxRuleBook::CI_RULES_YAML;
    const TG_RULES: &str = TaxRuleBook::TG_RULES_YAML;

    fn rule<'a>(book: &'a TaxRuleBook, id: &str) -> &'a TaxRule {
        book.rules
            .iter()
            .find(|rule| rule.id == id)
            .expect("test rule exists")
    }

    #[test]
    fn verified_ci_vat_uses_integer_rounding() -> Result<(), TaxError> {
        let book = TaxRuleBook::from_yaml(CI_RULES)?;
        let ci_rule = rule(&book, "CI_VAT_STANDARD");
        assert_eq!(ci_rule.calculate_tax(Xof(10_000))?, Xof(1_800));
        assert_eq!(ci_rule.calculate_tax(Xof(25))?, Xof(5));
        assert_eq!(ci_rule.calculate_tax(Xof(24))?, Xof(4));
        assert_eq!(ci_rule.calculate_tax(Xof(26))?, Xof(5));
        let tg_book = TaxRuleBook::from_yaml(TG_RULES)?;
        let tg_rule = rule(&tg_book, "TG_VAT_STANDARD");
        assert_eq!(tg_rule.calculate_tax(Xof(10_000))?, Xof(1_800));
        assert_eq!(tg_rule.calculate_tax(Xof(24))?, Xof(4));
        assert_eq!(tg_rule.calculate_tax(Xof(25))?, Xof(5));
        Ok(())
    }

    #[test]
    fn ci_reduced_vat_is_unverified_and_routes_to_hitl() -> Result<(), TaxError> {
        let book = TaxRuleBook::from_yaml(CI_RULES)?;
        let resolution = book.resolve(CountryCode::Ci, TaxRuleKind::Vat, "2026-01-17")?;
        assert!(resolution
            .rules
            .iter()
            .any(|rule| rule.id == "CI_VAT_REDUCED_9"));
        assert!(resolution
            .hitl_reasons
            .iter()
            .any(|reason| reason.code == HitlReasonCode::UnverifiedTaxRule));
        assert_eq!(
            rule(&book, "CI_VAT_REDUCED_9").calculate_tax(Xof(10_000)),
            Err(TaxError::UnverifiedTaxRule("CI_VAT_REDUCED_9".into()))
        );
        Ok(())
    }

    #[test]
    fn tg_withholding_rates_have_expected_rounding_boundaries() -> Result<(), TaxError> {
        let book = TaxRuleBook::from_yaml(TG_RULES)?;
        for (id, below, tie, above, below_result, tie_result, above_result) in [
            ("TG_WITHHOLDING_ART99_3", 49, 50, 51, 1, 2, 2),
            ("TG_WITHHOLDING_ART99_5", 9, 10, 11, 0, 1, 1),
            ("TG_WITHHOLDING_ART99_20", 2, 3, 4, 0, 1, 1),
            ("TG_WITHHOLDING_ART98_NON_RESIDENT", 2, 3, 4, 0, 1, 1),
        ] {
            let current = rule(&book, id);
            let rate = current.rate_bp.ok_or(TaxError::MissingRate)?;
            assert_eq!(calculate_tax(Xof(below), rate)?, Xof(below_result));
            assert_eq!(calculate_tax(Xof(tie), rate)?, Xof(tie_result));
            assert_eq!(calculate_tax(Xof(above), rate)?, Xof(above_result));
        }
        Ok(())
    }

    #[test]
    fn lookup_filters_country_kind_and_effective_date() -> Result<(), TaxError> {
        let book = TaxRuleBook::from_yaml(CI_RULES)?;
        let before = book.resolve(CountryCode::Ci, TaxRuleKind::Vat, "2026-01-16")?;
        let after = book.resolve(CountryCode::Ci, TaxRuleKind::Vat, "2026-01-17")?;
        assert!(!before
            .rules
            .iter()
            .any(|rule| rule.id == "CI_VAT_REDUCED_9"));
        assert!(after.rules.iter().any(|rule| rule.id == "CI_VAT_REDUCED_9"));
        assert!(book
            .resolve(CountryCode::Tg, TaxRuleKind::Vat, "2026-01-17")?
            .rules
            .is_empty());
        assert!(book
            .resolve(CountryCode::Ci, TaxRuleKind::EInvoice, "2026-01-17")?
            .hitl_reasons
            .iter()
            .any(|reason| reason.code == HitlReasonCode::UnverifiedTaxRule));
        Ok(())
    }

    #[test]
    fn rejects_invalid_dates_and_negative_bases() {
        assert_eq!(calculate_tax(Xof(-1), 0), Err(TaxError::NegativeBase));
        let book = TaxRuleBook::from_yaml(CI_RULES).expect("country rules parse");
        assert!(matches!(
            book.resolve(CountryCode::Ci, TaxRuleKind::Vat, "2026-02-30"),
            Err(TaxError::InvalidDate(_))
        ));
    }

    #[test]
    fn historical_tax_books_are_frozen_pre_120_rules() -> Result<(), TaxError> {
        use sha2::{Digest, Sha256};
        // Gel (#110) : le contenu figé est épinglé par hash. Modifier
        // specs/historical/ casse ce test, volontairement.
        for (yaml, expected_sha256) in [
            (
                TaxRuleBook::HISTORICAL_CI_RULES_YAML,
                "1c38ba5c3af58a8746917a0cd1d7bceeaa7ede510389729da033230055d8e7c2",
            ),
            (
                TaxRuleBook::HISTORICAL_TG_RULES_YAML,
                "0e608503bf60f81a23c43f17514ab0182df413a44842f9284703a07c47def4f0",
            ),
        ] {
            let digest = Sha256::digest(yaml.as_bytes());
            let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
            assert_eq!(hex, expected_sha256);
        }
        // Valeurs d'avant la #120, écrites en dur.
        let tg = TaxRuleBook::historical_for_country(CountryCode::Tg)?;
        let tg_vat = rule(&tg, "TG_VAT_STANDARD");
        assert_eq!(tg_vat.rate_bp, Some(1800));
        assert!(tg_vat.verified);
        assert_eq!(tg.rules.iter().filter(|rule| !rule.verified).count(), 6);
        let ci = TaxRuleBook::historical_for_country(CountryCode::Ci)?;
        let ci_vat = rule(&ci, "CI_VAT_STANDARD");
        assert_eq!(ci_vat.rate_bp, Some(1800));
        assert!(ci_vat.verified);
        assert_eq!(ci.rules.iter().filter(|rule| !rule.verified).count(), 7);
        // Discriminant : même si le livre du pack courant changeait
        // (ici taux TG muté à 20 %), le livre historique reste celui
        // d'avant la #120.
        let mut current = TaxRuleBook::for_country(CountryCode::Tg)?;
        for current_rule in &mut current.rules {
            if current_rule.id == "TG_VAT_STANDARD" {
                current_rule.rate_bp = Some(2000);
            }
        }
        assert_ne!(current, tg);
        let tg_again = TaxRuleBook::historical_for_country(CountryCode::Tg)?;
        assert_eq!(rule(&tg_again, "TG_VAT_STANDARD").rate_bp, Some(1800));
        Ok(())
    }

    #[test]
    fn validate_references_decides_server_side() -> Result<(), TaxError> {
        let ci = TaxRuleBook::for_country(CountryCode::Ci)?;
        let tg = TaxRuleBook::for_country(CountryCode::Tg)?;
        // Règle vérifiée : rien à signaler.
        assert_eq!(
            ci.validate_references(&["CI_VAT_STANDARD".to_owned()], "2026-01-05")?,
            Vec::<String>::new()
        );
        // Règle connue mais non vérifiée : retournée, jamais rejetée.
        assert_eq!(
            ci.validate_references(&["CI_VAT_REDUCED_9".to_owned()], "2026-01-17")?,
            vec!["CI_VAT_REDUCED_9".to_owned()]
        );
        // Dédupliquée.
        assert_eq!(
            ci.validate_references(
                &["CI_VAT_REDUCED_9".to_owned(), "CI_VAT_REDUCED_9".to_owned()],
                "2026-01-17"
            )?,
            vec!["CI_VAT_REDUCED_9".to_owned()]
        );
        // Identifiant inconnu : rejet.
        assert!(matches!(
            ci.validate_references(&["CI_NOPE".to_owned()], "2026-01-05"),
            Err(TaxError::UnknownTaxRule(_))
        ));
        // Règle d'un autre pays : inconnue ici.
        assert!(matches!(
            ci.validate_references(&["TG_VAT_STANDARD".to_owned()], "2026-01-05"),
            Err(TaxError::UnknownTaxRule(_))
        ));
        assert!(matches!(
            tg.validate_references(&["CI_VAT_STANDARD".to_owned()], "2026-01-05"),
            Err(TaxError::UnknownTaxRule(_))
        ));
        // Règle hors période de validité : rejet (taux réduit effectif le 2026-01-17).
        assert!(matches!(
            ci.validate_references(&["CI_VAT_REDUCED_9".to_owned()], "2026-01-05"),
            Err(TaxError::TaxRuleNotApplicable(_))
        ));
        Ok(())
    }
}
