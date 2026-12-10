use serde::Deserialize;
use thiserror::Error;

const DEFAULT_JOURNALS_YAML: &str = include_str!("../../../specs/journal_codes.yaml");

impl JournalKind {
    /// Code stocke en base (`journal_codes.kind`), identique au nom
    /// SCREAMING_SNAKE_CASE de la contrainte CHECK de la migration 0001.
    pub fn as_db_str(self) -> &'static str {
        match self {
            Self::Purchases => "PURCHASES",
            Self::Sales => "SALES",
            Self::Bank => "BANK",
            Self::Cash => "CASH",
            Self::MobileMoney => "MOBILE_MONEY",
            Self::Misc => "MISC",
            Self::Opening => "OPENING",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum JournalKind {
    Purchases,
    Sales,
    Bank,
    Cash,
    MobileMoney,
    Misc,
    Opening,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TenantJournal {
    pub tenant_id: String,
    pub code: String,
    pub label: String,
    pub kind: JournalKind,
    pub is_active: bool,
}

#[derive(Debug, Deserialize)]
struct JournalSpec {
    journals: Vec<JournalDefinition>,
}

#[derive(Debug, Deserialize)]
struct JournalDefinition {
    code: String,
    label: String,
    kind: JournalKind,
}

#[derive(Debug, Error)]
pub enum JournalSeedError {
    #[error("invalid default journal specification: {0}")]
    InvalidSpec(#[from] serde_yaml::Error),
}

pub fn seed_default_journals(
    tenant: impl Into<String>,
) -> Result<Vec<TenantJournal>, JournalSeedError> {
    let spec: JournalSpec = serde_yaml::from_str(DEFAULT_JOURNALS_YAML)?;
    let tenant_id = tenant.into();

    Ok(spec
        .journals
        .into_iter()
        .map(|journal| TenantJournal {
            tenant_id: tenant_id.clone(),
            code: journal.code,
            label: journal.label,
            kind: journal.kind,
            is_active: true,
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seeds_all_default_journals_for_tenant_and_keeps_them_editable(
    ) -> Result<(), JournalSeedError> {
        let mut journals = seed_default_journals("tenant-1")?;
        let codes: Vec<_> = journals
            .iter()
            .map(|journal| journal.code.as_str())
            .collect();

        assert_eq!(codes, ["HA", "VE", "BQ", "CA", "OD", "AN", "MM"]);
        assert!(journals
            .iter()
            .all(|journal| journal.tenant_id == "tenant-1" && journal.is_active));

        journals[0].label = "Achats personnalisés".into();
        journals[0].is_active = false;
        assert_eq!(journals[0].label, "Achats personnalisés");
        assert!(!journals[0].is_active);
        Ok(())
    }
}
