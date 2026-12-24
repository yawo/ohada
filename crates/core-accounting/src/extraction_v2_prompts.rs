//! Fragments de prompt d'extraction v2 (#113), hors Country Pack.
//!
//! Les ajouts v2 vivent dans `prompts/extraction-v2/`, à part des
//! packs Côte d'Ivoire et Togo que le flux v1 utilise : ils ne sont
//! ni référencés par les manifestes, ni hashés dans les packs, et ne
//! changent ni leur version ni leur `content_hash`. Les instructions
//! OCR communes restent dans `prompts/extraction_v2_core.md`, et
//! aucune règle fiscale n'est décidée par ces fragments.

use crate::model::CountryCode;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use thiserror::Error;

#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum ExtractionV2PromptError {
    #[error("fragments de prompt d'extraction v2 invalides: {0}")]
    Invalid(String),
    #[error("version de fragments de prompt d'extraction v2 non supportée: {0}")]
    UnsupportedVersion(u32),
    #[error("fragments de prompt du pays {actual} incompatibles avec le pays {expected}")]
    CountryMismatch { expected: String, actual: String },
}

fn country_code_str(country: CountryCode) -> &'static str {
    match country {
        CountryCode::Ci => "CI",
        CountryCode::Tg => "TG",
        CountryCode::Sn => "SN",
    }
}

const CI_PROMPT_RULES_YAML: &str =
    include_str!("../../../prompts/extraction-v2/ci_prompt_rules.yaml");
const TG_PROMPT_RULES_YAML: &str =
    include_str!("../../../prompts/extraction-v2/tg_prompt_rules.yaml");
const SN_PROMPT_RULES_YAML: &str =
    include_str!("../../../prompts/extraction-v2/sn_prompt_rules.yaml");

/// Fragments v2 embarqués pour un pays, chargés depuis
/// `prompts/extraction-v2/` — jamais depuis le Country Pack, dont la
/// version et le hash restent ceux du flux v1.
pub fn embedded_extraction_v2_prompt_rules(
    country: CountryCode,
) -> Result<ExtractionV2PromptRules, ExtractionV2PromptError> {
    let yaml = match country {
        CountryCode::Ci => CI_PROMPT_RULES_YAML,
        CountryCode::Tg => TG_PROMPT_RULES_YAML,
        CountryCode::Sn => SN_PROMPT_RULES_YAML,
    };
    let rules = ExtractionV2PromptRules::from_yaml(yaml)?;
    rules.validate_country(country)?;
    Ok(rules)
}

pub const SUPPORTED_PROMPT_RULES_VERSION: u32 = 1;

/// Sous-types de document de l'extraction v2 (#113), dans l'ordre du
/// ticket. Les clés des fragments doivent couvrir exactement cette
/// liste : un sous-type sans fragment, ou un fragment inconnu, est
/// une erreur explicite, pas un repli silencieux.
pub const EXTRACTION_V2_SUBTYPES: [&str; 9] = [
    "invoice",
    "simplified_receipt",
    "cash_receipt",
    "credit_note",
    "FNE",
    "RNE",
    "non_FNE_invoice",
    "bank_statement",
    "mobile_money_proof",
];

/// Fragments de prompt v2 versionnés d'un pays, hors pack.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExtractionV2PromptRules {
    pub version: u32,
    /// Identifiant du pack d'extraction v2 autonome, distinct des
    /// Country Packs v1 : `extraction-v2-ci` / `extraction-v2-tg`.
    pub pack_id: String,
    pub pack_version: String,
    pub content_hash: String,
    pub country: CountryCode,
    pub fragments: BTreeMap<String, String>,
}

impl ExtractionV2PromptRules {
    pub fn from_yaml(yaml: &str) -> Result<Self, ExtractionV2PromptError> {
        let rules: Self = serde_yaml::from_str(yaml)
            .map_err(|error| ExtractionV2PromptError::Invalid(error.to_string()))?;
        rules.validate()?;
        Ok(rules)
    }

    pub fn validate(&self) -> Result<(), ExtractionV2PromptError> {
        if self.version != SUPPORTED_PROMPT_RULES_VERSION {
            return Err(ExtractionV2PromptError::UnsupportedVersion(self.version));
        }
        let expected_pack_id = format!(
            "extraction-v2-{}",
            country_code_str(self.country).to_lowercase()
        );
        if self.pack_id != expected_pack_id {
            return Err(ExtractionV2PromptError::Invalid(format!(
                "pack_id {} incompatible avec le pays {} (attendu {expected_pack_id})",
                self.pack_id,
                country_code_str(self.country)
            )));
        }
        if self.pack_version.is_empty()
            || !self
                .pack_version
                .split('.')
                .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
        {
            return Err(ExtractionV2PromptError::Invalid(format!(
                "pack_version invalide: {}",
                self.pack_version
            )));
        }
        if self.content_hash != self.computed_content_hash() {
            return Err(ExtractionV2PromptError::Invalid(format!(
                "content_hash du pack d'extraction v2 incohérent pour {} {}",
                self.pack_id, self.pack_version
            )));
        }
        for subtype in EXTRACTION_V2_SUBTYPES {
            match self.fragments.get(subtype) {
                Some(fragment) if !fragment.trim().is_empty() => {}
                _ => {
                    return Err(ExtractionV2PromptError::Invalid(format!(
                        "fragment manquant ou vide pour le sous-type {subtype}"
                    )));
                }
            }
        }
        for subtype in self.fragments.keys() {
            if !EXTRACTION_V2_SUBTYPES.contains(&subtype.as_str()) {
                return Err(ExtractionV2PromptError::Invalid(format!(
                    "sous-type inconnu dans les fragments: {subtype}"
                )));
            }
        }
        Ok(())
    }

    pub fn validate_country(&self, country: CountryCode) -> Result<(), ExtractionV2PromptError> {
        self.validate()?;
        if self.country != country {
            return Err(ExtractionV2PromptError::CountryMismatch {
                expected: country_code_str(country).to_owned(),
                actual: country_code_str(self.country).to_owned(),
            });
        }
        Ok(())
    }

    pub fn fragment(&self, subtype: &str) -> Option<&str> {
        self.fragments.get(subtype).map(String::as_str)
    }

    pub fn provenance(&self) -> ExtractionV2PackProvenance {
        ExtractionV2PackProvenance {
            pack_id: self.pack_id.clone(),
            pack_version: self.pack_version.clone(),
            content_hash: self.content_hash.clone(),
            country_code: self.country,
        }
    }

    fn computed_content_hash(&self) -> String {
        let mut hasher = Sha256::new();
        hasher.update(self.pack_id.as_bytes());
        hasher.update(b"\n");
        hasher.update(self.pack_version.as_bytes());
        hasher.update(b"\n");
        hasher.update(country_code_str(self.country).as_bytes());
        hasher.update(b"\n");
        for (subtype, fragment) in &self.fragments {
            hasher.update(subtype.as_bytes());
            hasher.update([0u8]);
            hasher.update(fragment.as_bytes());
            hasher.update(b"\n");
        }
        format!("sha256:{:x}", hasher.finalize())
    }
}

/// Provenance du pack d'extraction v2 utilisé, enregistrée dans la
/// sortie normalisée à côté de la provenance du Country Pack v1.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExtractionV2PackProvenance {
    pub pack_id: String,
    pub pack_version: String,
    pub content_hash: String,
    pub country_code: CountryCode,
}

/// Provenances historiques reconnues (#138, 3e revue) : triplets
/// d'anciennes versions de fragments encore lisibles en relecture.
/// Vide tant qu'aucune version n'a été remplacée ; ajouter ici, sans
/// jamais réécrire les extractions persistées, quand les fragments
/// embarqués changeront de version.
const HISTORICAL_EXTRACTION_V2_PACK_PROVENANCES: &[(&str, &str, &str, CountryCode)] = &[];

/// Un triplet de fragments est reconnu pour un pays s'il est celui des
/// fragments embarqués de ce pays ou une provenance historique
/// enregistrée pour ce pays. Un triplet d'un autre pays, même
/// cohérent entre ses copies, n'est jamais reconnu.
pub fn extraction_v2_pack_provenance_recognized(
    country: CountryCode,
    provenance: &ExtractionV2PackProvenance,
) -> bool {
    if provenance.country_code != country {
        return false;
    }
    if HISTORICAL_EXTRACTION_V2_PACK_PROVENANCES.iter().any(
        |(pack_id, pack_version, content_hash, historical_country)| {
            *historical_country == country
                && provenance.pack_id == *pack_id
                && provenance.pack_version == *pack_version
                && provenance.content_hash == *content_hash
        },
    ) {
        return true;
    }
    embedded_extraction_v2_prompt_rules(country)
        .map(|rules| rules.provenance() == *provenance)
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_prompt_rules_cover_every_subtype() {
        for country in [CountryCode::Ci, CountryCode::Tg] {
            let rules = embedded_extraction_v2_prompt_rules(country).expect("prompt rules load");
            assert_eq!(rules.fragments.len(), EXTRACTION_V2_SUBTYPES.len());
            for subtype in EXTRACTION_V2_SUBTYPES {
                assert!(rules.fragment(subtype).is_some(), "fragment {subtype}");
            }
        }
    }

    #[test]
    fn v2_pack_provenance_is_versioned_and_hash_checked() {
        for (country, pack_id) in [
            (CountryCode::Ci, "extraction-v2-ci"),
            (CountryCode::Tg, "extraction-v2-tg"),
        ] {
            let rules = embedded_extraction_v2_prompt_rules(country).expect("prompt rules load");
            let provenance = rules.provenance();
            assert_eq!(provenance.pack_id, pack_id);
            assert_eq!(provenance.pack_version, "1.0.0");
            assert!(provenance.content_hash.starts_with("sha256:"));
            let mut tampered = rules.clone();
            tampered
                .fragments
                .insert("invoice".to_owned(), "fragment modifié".to_owned());
            assert!(matches!(
                tampered.validate(),
                Err(ExtractionV2PromptError::Invalid(_))
            ));
        }
    }

    #[test]
    fn provenance_recognized_only_for_its_country() {
        let tg = embedded_extraction_v2_prompt_rules(CountryCode::Tg)
            .expect("tg rules")
            .provenance();
        let ci = embedded_extraction_v2_prompt_rules(CountryCode::Ci)
            .expect("ci rules")
            .provenance();
        assert!(extraction_v2_pack_provenance_recognized(
            CountryCode::Tg,
            &tg
        ));
        assert!(!extraction_v2_pack_provenance_recognized(
            CountryCode::Tg,
            &ci
        ));
        // Triplet CI déguisé en TG : country_code seul ne suffit pas.
        let mut disguised = ci.clone();
        disguised.country_code = CountryCode::Tg;
        assert!(!extraction_v2_pack_provenance_recognized(
            CountryCode::Tg,
            &disguised
        ));
        let mut tampered = tg;
        tampered.content_hash = "sha256:0000".to_owned();
        assert!(!extraction_v2_pack_provenance_recognized(
            CountryCode::Tg,
            &tampered
        ));
    }

    #[test]
    fn prompt_rules_reject_missing_unknown_and_wrong_country() {
        let rules =
            embedded_extraction_v2_prompt_rules(CountryCode::Ci).expect("prompt rules load");
        assert!(matches!(
            rules.validate_country(CountryCode::Tg),
            Err(ExtractionV2PromptError::CountryMismatch { .. })
        ));

        let mut missing = rules.clone();
        missing.fragments.remove("credit_note");
        assert!(matches!(
            missing.validate(),
            Err(ExtractionV2PromptError::Invalid(_))
        ));

        let mut unknown = rules;
        unknown
            .fragments
            .insert("utility_bill".to_owned(), "fragment".to_owned());
        assert!(matches!(
            unknown.validate(),
            Err(ExtractionV2PromptError::Invalid(_))
        ));
    }
}
