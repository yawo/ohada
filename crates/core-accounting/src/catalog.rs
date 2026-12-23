use crate::model::{AccountCatalog, AccountCode};
use serde::Deserialize;
use std::collections::HashSet;
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum NormalBalance {
    Debit,
    Credit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AccountSystem {
    Normal,
    Smt,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogAccount {
    pub code: AccountCode,
    pub label: String,
    pub class: u8,
    pub normal_balance: NormalBalance,
    pub system: AccountSystem,
    pub is_postable: bool,
    pub source: AccountSource,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct AccountSource {
    pub url: Option<String>,
    pub page: Option<String>,
}

#[derive(Debug, Error)]
pub enum CatalogError {
    #[error("invalid accounts catalog JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    InvalidCode(#[from] crate::model::AccountingError),
    #[error("account {code} declares class {declared}, but its code is class {actual}")]
    ClassMismatch {
        code: String,
        declared: u8,
        actual: u8,
    },
    #[error("duplicate account code: {0}")]
    DuplicateCode(String),
    #[error("account {0} has no source URL or page")]
    MissingSource(String),
    #[error("unsupported account catalog schema version: {0}")]
    UnsupportedVersion(u8),
}

#[derive(Debug, Deserialize)]
struct RawCatalog {
    schema_version: u8,
    verified: bool,
    #[serde(rename = "verification_note")]
    _verification_note: String,
    accounts: Vec<RawAccount>,
}

#[derive(Debug, Deserialize)]
struct RawAccount {
    code: String,
    label: String,
    class: u8,
    normal_balance: NormalBalance,
    system: AccountSystem,
    is_postable: bool,
    source: AccountSource,
}

/// Validated account data loaded from `specs/syscohada_accounts.json`.
#[derive(Debug, Clone)]
pub struct JsonAccountCatalog {
    verified: bool,
    accounts: Vec<CatalogAccount>,
    codes: HashSet<AccountCode>,
}

impl JsonAccountCatalog {
    pub fn from_json(json: &str) -> Result<Self, CatalogError> {
        let raw: RawCatalog = serde_json::from_str(json)?;
        if raw.schema_version != 1 {
            return Err(CatalogError::UnsupportedVersion(raw.schema_version));
        }
        let mut accounts = Vec::with_capacity(raw.accounts.len());
        let mut codes = HashSet::with_capacity(raw.accounts.len());

        for item in raw.accounts {
            let code = AccountCode::new(&item.code)?;
            let actual_class = code.class();
            if item.class != actual_class {
                return Err(CatalogError::ClassMismatch {
                    code: item.code,
                    declared: item.class,
                    actual: actual_class,
                });
            }
            if !codes.insert(code.clone()) {
                return Err(CatalogError::DuplicateCode(item.code));
            }
            if item.source.url.as_deref().map_or(true, str::is_empty)
                && item.source.page.as_deref().map_or(true, str::is_empty)
            {
                return Err(CatalogError::MissingSource(item.code));
            }
            accounts.push(CatalogAccount {
                code,
                label: item.label,
                class: item.class,
                normal_balance: item.normal_balance,
                system: item.system,
                is_postable: item.is_postable,
                source: item.source,
            });
        }

        Ok(Self {
            verified: raw.verified,
            accounts,
            codes,
        })
    }

    pub fn is_verified(&self) -> bool {
        self.verified
    }

    pub fn accounts(&self) -> &[CatalogAccount] {
        &self.accounts
    }
}

impl AccountCatalog for JsonAccountCatalog {
    fn contains(&self, code: &AccountCode) -> bool {
        self.codes.contains(code)
    }

    fn is_postable(&self, code: &AccountCode) -> bool {
        self.accounts
            .iter()
            .find(|account| &account.code == code)
            .is_some_and(|account| account.is_postable)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENTRY: &str = r#""label":"test","class":4,"normal_balance":"CREDIT","system":"NORMAL","is_postable":true,"source":{"url":"https://example.org/source","page":null}"#;

    fn catalog(accounts: &str) -> String {
        format!(
            r#"{{"schema_version":1,"verified":false,"verification_note":"example","accounts":[{accounts}]}}"#
        )
    }

    #[test]
    fn loads_valid_catalog_and_implements_lookup() -> Result<(), CatalogError> {
        let json = catalog(&format!(r#"{{"code":"4431",{ENTRY}}}"#));
        let loaded = JsonAccountCatalog::from_json(&json)?;
        let code = AccountCode::new("4431")?;
        assert!(!loaded.is_verified());
        assert!(loaded.contains(&code));
        assert_eq!(loaded.accounts().len(), 1);
        Ok(())
    }

    #[test]
    fn rejects_duplicate_codes() {
        let entry = format!(r#"{{"code":"4431",{ENTRY}}}"#);
        let json = catalog(&format!("{entry},{entry}"));
        assert!(matches!(
            JsonAccountCatalog::from_json(&json),
            Err(CatalogError::DuplicateCode(code)) if code == "4431"
        ));
    }

    #[test]
    fn rejects_inconsistent_class() {
        let json = catalog(
            r#"{"code":"4431","label":"test","class":5,"normal_balance":"CREDIT","system":"NORMAL","is_postable":true,"source":{"url":"https://example.org/source","page":null}}"#,
        );
        assert!(matches!(
            JsonAccountCatalog::from_json(&json),
            Err(CatalogError::ClassMismatch { .. })
        ));
    }

    #[test]
    fn rejects_invalid_account_code() {
        for code in ["0", "52x", "123456789"] {
            let json = catalog(&format!(r#"{{"code":"{code}",{ENTRY}}}"#));
            assert!(matches!(
                JsonAccountCatalog::from_json(&json),
                Err(CatalogError::InvalidCode(_))
            ));
        }
    }

    #[test]
    fn loads_repository_catalog() -> Result<(), CatalogError> {
        let loaded =
            JsonAccountCatalog::from_json(include_str!("../../../specs/syscohada_accounts.json"))?;
        assert!(loaded.is_verified());
        assert_eq!(loaded.accounts().len(), 282);
        for anchor in ["401", "411", "4453", "4454", "521", "6317", "7019"] {
            assert!(
                loaded
                    .accounts()
                    .iter()
                    .any(|account| account.code.as_str() == anchor),
                "anchor account {anchor} missing from repository catalog"
            );
        }
        Ok(())
    }

    #[test]
    fn rejects_accounts_without_sources() {
        let json = catalog(
            r#"{"code":"4431","label":"test","class":4,"normal_balance":"CREDIT","system":"NORMAL","is_postable":true,"source":{"url":null,"page":null}}"#,
        );
        assert!(matches!(
            JsonAccountCatalog::from_json(&json),
            Err(CatalogError::MissingSource(code)) if code == "4431"
        ));
    }

    #[test]
    fn rejects_unsupported_schema_version() {
        let json =
            r#"{"schema_version":2,"verified":false,"verification_note":"example","accounts":[]}"#;
        assert!(matches!(
            JsonAccountCatalog::from_json(json),
            Err(CatalogError::UnsupportedVersion(2))
        ));
    }
}
