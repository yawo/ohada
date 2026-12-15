use super::manifest::country_code_str;
use super::{CountryPackError, CountryPackManifest};
use std::collections::BTreeSet;

/// Valide un ensemble de manifestes comme un registre de packs.
///
/// En plus de la validation individuelle, deux packs du même pays ne peuvent
/// pas avoir des périodes d'effet qui se chevauchent : à une date donnée, le
/// choix du pack ne doit jamais être ambigu. Les bornes sont incluses et une
/// période sans `effective_to` est ouverte.
pub fn validate_country_pack_manifests(
    manifests: &[CountryPackManifest],
) -> Result<(), CountryPackError> {
    for manifest in manifests {
        manifest.validate()?;
    }

    let mut identities = BTreeSet::new();
    for manifest in manifests {
        let identity = (
            country_code_str(manifest.country_code),
            manifest.pack_id.as_str(),
            manifest.pack_version.as_str(),
        );
        if !identities.insert(identity) {
            return Err(CountryPackError::DuplicatePackIdentity {
                country: identity.0.to_owned(),
                pack_id: identity.1.to_owned(),
                pack_version: identity.2.to_owned(),
            });
        }
    }

    for (index, first) in manifests.iter().enumerate() {
        for second in &manifests[index + 1..] {
            if first.country_code != second.country_code {
                continue;
            }
            let overlaps = first.effective_from.as_str() <= second.effective_to_or_open_ended()
                && second.effective_from.as_str() <= first.effective_to_or_open_ended();
            if overlaps {
                return Err(CountryPackError::OverlappingEffectivePeriods {
                    country: country_code_str(first.country_code).to_owned(),
                    first_pack_id: first.pack_id.clone(),
                    second_pack_id: second.pack_id.clone(),
                });
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::country_pack::manifest::tests::valid_manifest;
    use crate::model::CountryCode;

    #[test]
    fn same_country_overlapping_periods_are_rejected() {
        let first = valid_manifest(CountryCode::Ci);
        let mut second = first.clone();
        second.pack_id = "ci-2026-v2".to_owned();
        second.pack_version = "2.0.0".to_owned();
        second.effective_from = "2026-07-01".to_owned();
        second.refresh_content_hash().expect("hash second pack");

        assert_eq!(
            validate_country_pack_manifests(&[first, second]),
            Err(CountryPackError::OverlappingEffectivePeriods {
                country: "CI".to_owned(),
                first_pack_id: "ci-2026-v1".to_owned(),
                second_pack_id: "ci-2026-v2".to_owned(),
            })
        );
    }

    #[test]
    fn adjacent_periods_and_other_countries_are_accepted() {
        let mut ci_2026 = valid_manifest(CountryCode::Ci);
        ci_2026.effective_to = Some("2026-12-31".to_owned());
        ci_2026.refresh_content_hash().expect("hash CI 2026");

        let mut ci_2027 = ci_2026.clone();
        ci_2027.pack_id = "ci-2027-v1".to_owned();
        ci_2027.pack_version = "1.0.0".to_owned();
        ci_2027.finance_law_year = 2027;
        ci_2027.effective_from = "2027-01-01".to_owned();
        ci_2027.effective_to = None;
        ci_2027.refresh_content_hash().expect("hash CI 2027");

        let tg = valid_manifest(CountryCode::Tg);
        validate_country_pack_manifests(&[ci_2026, ci_2027, tg])
            .expect("adjacent CI packs and overlapping TG pack are unambiguous");
    }

    #[test]
    fn duplicate_pack_identity_is_rejected() {
        let manifest = valid_manifest(CountryCode::Tg);
        assert_eq!(
            validate_country_pack_manifests(&[manifest.clone(), manifest]),
            Err(CountryPackError::DuplicatePackIdentity {
                country: "TG".to_owned(),
                pack_id: "tg-2026-v1".to_owned(),
                pack_version: "1.0.0".to_owned(),
            })
        );
    }
}
