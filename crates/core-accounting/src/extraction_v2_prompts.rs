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
    }
}

const CI_PROMPT_RULES_YAML: &str =
    include_str!("../../../prompts/extraction-v2/ci_prompt_rules.yaml");
const TG_PROMPT_RULES_YAML: &str =
    include_str!("../../../prompts/extraction-v2/tg_prompt_rules.yaml");

/// Fragments v2 embarqués pour un pays, chargés depuis
/// `prompts/extraction-v2/` — jamais depuis le Country Pack, dont la
/// version et le hash restent ceux du flux v1.
pub fn embedded_extraction_v2_prompt_rules(
    country: CountryCode,
) -> Result<ExtractionV2PromptRules, ExtractionV2PromptError> {
    let yaml = match country {
        CountryCode::Ci => CI_PROMPT_RULES_YAML,
        CountryCode::Tg => TG_PROMPT_RULES_YAML,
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
