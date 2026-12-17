//! Fragments de prompt d'extraction v2 chargés depuis le Country Pack
//! (#113). Le pack ne contient que des instructions d'extraction par
//! sous-type de document ; les instructions OCR communes restent dans
//! `prompts/extraction_v2_core.md`, et aucune règle fiscale n'est
//! décidée par ces fragments.

use super::CountryPackError;
use crate::model::CountryCode;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const SUPPORTED_PROMPT_RULES_VERSION: u32 = 1;

/// Sous-types de document de l'extraction v2 (#113), dans l'ordre du
/// ticket. Les clés des fragments du pack doivent couvrir exactement
/// cette liste : un sous-type sans fragment, ou un fragment inconnu,
/// est une erreur de pack, pas un repli silencieux.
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

/// Fragments de prompt versionnés d'un pack.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CountryPackPromptRules {
    pub version: u32,
    pub country: CountryCode,
    pub fragments: BTreeMap<String, String>,
}

impl CountryPackPromptRules {
    pub fn from_yaml(yaml: &str) -> Result<Self, CountryPackError> {
        let rules: Self = serde_yaml::from_str(yaml)
            .map_err(|error| CountryPackError::InvalidPromptRules(error.to_string()))?;
        rules.validate()?;
        Ok(rules)
    }

    pub fn validate(&self) -> Result<(), CountryPackError> {
        if self.version != SUPPORTED_PROMPT_RULES_VERSION {
            return Err(CountryPackError::UnsupportedPromptRulesVersion(
                self.version,
            ));
        }
        for subtype in EXTRACTION_V2_SUBTYPES {
            match self.fragments.get(subtype) {
                Some(fragment) if !fragment.trim().is_empty() => {}
                _ => {
                    return Err(CountryPackError::InvalidPromptRules(format!(
                        "fragment manquant ou vide pour le sous-type {subtype}"
                    )));
                }
            }
        }
        for subtype in self.fragments.keys() {
            if !EXTRACTION_V2_SUBTYPES.contains(&subtype.as_str()) {
                return Err(CountryPackError::InvalidPromptRules(format!(
                    "sous-type inconnu dans les fragments: {subtype}"
                )));
            }
        }
        Ok(())
    }

    pub fn validate_country(&self, country: CountryCode) -> Result<(), CountryPackError> {
        self.validate()?;
        if self.country != country {
            return Err(CountryPackError::PromptRulesCountryMismatch {
                expected: super::manifest::country_code_str(country).to_owned(),
                actual: super::manifest::country_code_str(self.country).to_owned(),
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

    const CI_PROMPT_RULES: &str =
        include_str!("../../../../country-packs/ci/ci-2026-v1/prompt_rules.yaml");
    const TG_PROMPT_RULES: &str =
        include_str!("../../../../country-packs/tg/tg-2026-v1/prompt_rules.yaml");

    #[test]
    fn embedded_prompt_rules_cover_every_subtype() {
        for (yaml, country) in [
            (CI_PROMPT_RULES, CountryCode::Ci),
            (TG_PROMPT_RULES, CountryCode::Tg),
        ] {
            let rules = CountryPackPromptRules::from_yaml(yaml).expect("prompt rules load");
            rules.validate_country(country).expect("country matches");
            assert_eq!(rules.fragments.len(), EXTRACTION_V2_SUBTYPES.len());
            for subtype in EXTRACTION_V2_SUBTYPES {
                assert!(rules.fragment(subtype).is_some(), "fragment {subtype}");
            }
        }
    }

    #[test]
    fn prompt_rules_reject_missing_unknown_and_wrong_country() {
        let rules = CountryPackPromptRules::from_yaml(CI_PROMPT_RULES).expect("prompt rules load");
        assert!(matches!(
            rules.validate_country(CountryCode::Tg),
            Err(CountryPackError::PromptRulesCountryMismatch { .. })
        ));

        let mut missing = rules.clone();
        missing.fragments.remove("credit_note");
        assert!(matches!(
            missing.validate(),
            Err(CountryPackError::InvalidPromptRules(_))
        ));

        let mut unknown = rules;
        unknown
            .fragments
            .insert("utility_bill".to_owned(), "fragment".to_owned());
        assert!(matches!(
            unknown.validate(),
            Err(CountryPackError::InvalidPromptRules(_))
        ));
    }
}
