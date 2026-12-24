use super::vat_mappings::VatAccountMappingBook;
use super::CountryPackError;
use crate::model::CountryCode;
use crate::tax::{validate_date, TaxRuleBook};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

const SUPPORTED_MANIFEST_SCHEMA_VERSION: u32 = 1;
const OPEN_ENDED_EFFECTIVE_TO: &str = "9999-12-31";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CountryPackStatus {
    Draft,
    Reviewed,
    Published,
    Retired,
}

impl CountryPackStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Reviewed => "reviewed",
            Self::Published => "published",
            Self::Retired => "retired",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CountryPackCurrency {
    #[serde(rename = "XOF")]
    Xof,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum AccountingRegime {
    #[serde(rename = "NORMAL")]
    Normal,
    #[serde(rename = "SMT")]
    Smt,
}

impl AccountingRegime {
    fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "NORMAL",
            Self::Smt => "SMT",
        }
    }
}

/// Référence immuable à un fichier de règles du pack.
///
/// Le hash porte sur les octets exacts du fichier. Le chemin est relatif à
/// la racine du dépôt/pack et ne peut pas sortir de cette racine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleFileReference {
    pub path: String,
    pub schema_version: u32,
    pub sha256: String,
}

/// Fichiers composant un Country Pack.
///
/// `tax_rules`, `hitl_policies` et `journal_mappings` sont requis dès ce
/// premier contrat, car ils correspondent aux règles déjà présentes dans le
/// dépôt. Les autres références sont optionnelles tant que leurs formats ne
/// sont pas introduits par les issues suivantes ; si elles sont présentes,
/// elles sont validées comme les références requises.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CountryPackRuleFiles {
    pub tax_rules: Option<RuleFileReference>,
    pub hitl_policies: Option<RuleFileReference>,
    pub journal_mappings: Option<RuleFileReference>,
    pub chart_overrides: Option<RuleFileReference>,
    pub filing_calendars: Option<RuleFileReference>,
    pub prompt_rules: Option<RuleFileReference>,
    /// Mappings de comptes TVA (#111), optionnels tant que le pack
    /// courant ne les porte pas. `default` + `skip_serializing_if`
    /// préservent à l'octet les manifestes et `content_hash` des
    /// packs existants (courant et historiques intacts).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vat_account_mappings: Option<RuleFileReference>,
}

impl CountryPackRuleFiles {
    fn references(&self) -> [(&'static str, Option<&RuleFileReference>, bool); 7] {
        [
            ("tax_rules", self.tax_rules.as_ref(), true),
            ("hitl_policies", self.hitl_policies.as_ref(), true),
            ("journal_mappings", self.journal_mappings.as_ref(), true),
            ("chart_overrides", self.chart_overrides.as_ref(), false),
            ("filing_calendars", self.filing_calendars.as_ref(), false),
            ("prompt_rules", self.prompt_rules.as_ref(), false),
            (
                "vat_account_mappings",
                self.vat_account_mappings.as_ref(),
                false,
            ),
        ]
    }
}

/// Validation par un expert-comptable local.
///
/// Obligatoire et complète pour `reviewed`, `published` et `retired`.
/// Un brouillon peut ne pas encore en avoir, mais des métadonnées présentes
/// doivent déjà être cohérentes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExpertValidation {
    pub reviewer: Option<String>,
    pub reviewed_on: Option<String>,
    pub sources: Vec<String>,
}

/// Manifeste strict d'un Country Pack versionné.
///
/// `content_hash` est le SHA-256 d'une représentation JSON canonique du
/// contenu adressable : identité, période d'effet, devise, régimes et
/// références hashées des fichiers. Le statut et les métadonnées de revue
/// sont volontairement exclus, afin qu'une transition draft -> reviewed ->
/// published ne change pas l'identité du contenu validé.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CountryPackManifest {
    pub manifest_schema_version: u32,
    pub country_code: CountryCode,
    pub pack_id: String,
    pub pack_version: String,
    pub finance_law_year: u16,
    pub effective_from: String,
    pub effective_to: Option<String>,
    pub status: CountryPackStatus,
    pub content_hash: String,
    pub currency: CountryPackCurrency,
    pub supported_regimes: Vec<AccountingRegime>,
    pub rule_files: CountryPackRuleFiles,
    pub expert_validation: Option<ExpertValidation>,
}

#[derive(Serialize)]
struct CanonicalContent<'a> {
    manifest_schema_version: u32,
    country_code: CountryCode,
    pack_id: &'a str,
    pack_version: &'a str,
    finance_law_year: u16,
    effective_from: &'a str,
    effective_to: Option<&'a str>,
    currency: CountryPackCurrency,
    supported_regimes: Vec<&'static str>,
    rule_files: &'a CountryPackRuleFiles,
}

/// Calcule le format de hash utilisé par les manifestes et leurs fichiers.
pub fn sha256_content_hash(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hash = String::with_capacity("sha256:".len() + digest.len() * 2);
    hash.push_str("sha256:");
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(hash, "{byte:02x}");
    }
    hash
}

impl CountryPackManifest {
    /// Charge un manifeste YAML, puis applique la validation sémantique et
    /// la vérification du `content_hash` déclaré.
    pub fn from_yaml(yaml: &str) -> Result<Self, CountryPackError> {
        let manifest: Self = serde_yaml::from_str(yaml)
            .map_err(|error| CountryPackError::InvalidManifest(error.to_string()))?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// Charge un manifeste JSON avec les mêmes règles strictes que le YAML.
    pub fn from_json(json: &str) -> Result<Self, CountryPackError> {
        let manifest: Self = serde_json::from_str(json)
            .map_err(|error| CountryPackError::InvalidManifest(error.to_string()))?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// Charge un manifeste YAML avec le contenu exact de ses fichiers.
    ///
    /// En plus du manifeste seul, ce chemin vérifie présence et hash de
    /// chaque fichier, parse le livre de règles fiscales référencé et refuse
    /// un pack publié contenant une règle non vérifiée.
    pub fn from_yaml_with_file_contents<'a, I>(
        yaml: &str,
        files: I,
    ) -> Result<Self, CountryPackError>
    where
        I: IntoIterator<Item = (&'a str, &'a [u8])>,
    {
        let manifest = Self::from_yaml(yaml)?;
        manifest.validate_with_file_contents(files)?;
        Ok(manifest)
    }

    /// Équivalent JSON de `from_yaml_with_file_contents`.
    pub fn from_json_with_file_contents<'a, I>(
        json: &str,
        files: I,
    ) -> Result<Self, CountryPackError>
    where
        I: IntoIterator<Item = (&'a str, &'a [u8])>,
    {
        let manifest = Self::from_json(json)?;
        manifest.validate_with_file_contents(files)?;
        Ok(manifest)
    }

    fn validate_with_file_contents<'a, I>(&self, files: I) -> Result<(), CountryPackError>
    where
        I: IntoIterator<Item = (&'a str, &'a [u8])>,
    {
        let contents: BTreeMap<&str, &[u8]> = files.into_iter().collect();
        self.validate_file_contents(contents.iter().map(|(path, bytes)| (*path, *bytes)))?;
        let tax_reference = self
            .rule_files
            .tax_rules
            .as_ref()
            .ok_or(CountryPackError::MissingRequiredRuleFile { kind: "tax_rules" })?;
        let tax_bytes = contents.get(tax_reference.path.as_str()).ok_or_else(|| {
            CountryPackError::MissingRuleFile {
                kind: "tax_rules",
                path: tax_reference.path.clone(),
            }
        })?;
        let tax_yaml = std::str::from_utf8(tax_bytes)
            .map_err(|error| CountryPackError::InvalidTaxRuleBook(error.to_string()))?;
        let book = TaxRuleBook::from_yaml(tax_yaml)
            .map_err(|error| CountryPackError::InvalidTaxRuleBook(error.to_string()))?;
        self.validate_tax_rule_book(&book)?;
        if let Some(reference) = &self.rule_files.vat_account_mappings {
            let bytes = contents.get(reference.path.as_str()).ok_or_else(|| {
                CountryPackError::MissingRuleFile {
                    kind: "vat_account_mappings",
                    path: reference.path.clone(),
                }
            })?;
            let yaml = std::str::from_utf8(bytes)
                .map_err(|error| CountryPackError::InvalidVatMappingBook(error.to_string()))?;
            let mappings = VatAccountMappingBook::from_yaml(yaml)
                .map_err(|error| CountryPackError::InvalidVatMappingBook(error.to_string()))?;
            self.validate_vat_mapping_book(&mappings)?;
        }
        Ok(())
    }

    /// Contrôle croisé avec le livre de mappings TVA référencé (#111).
    ///
    /// Même règle que les règles fiscales : un pack `published` ne
    /// peut contenir aucun mapping non vérifié. Un brouillon peut les
    /// porter, sans les présenter comme validés ni les activer.
    pub fn validate_vat_mapping_book(
        &self,
        book: &VatAccountMappingBook,
    ) -> Result<(), CountryPackError> {
        self.validate()?;
        if book.country != self.country_code {
            return Err(CountryPackError::VatMappingCountryMismatch {
                expected: country_code_str(self.country_code).to_owned(),
                actual: country_code_str(book.country).to_owned(),
            });
        }
        let reference = self.rule_files.vat_account_mappings.as_ref().ok_or(
            CountryPackError::MissingRequiredRuleFile {
                kind: "vat_account_mappings",
            },
        )?;
        if reference.schema_version != book.version {
            return Err(CountryPackError::VatMappingSchemaVersionMismatch {
                expected: reference.schema_version,
                actual: book.version,
            });
        }
        if self.status == CountryPackStatus::Published {
            if let Some(mapping) = book.mappings.iter().find(|mapping| !mapping.verified) {
                return Err(CountryPackError::UnverifiedRulePublishable(
                    mapping.id.clone(),
                ));
            }
        }
        Ok(())
    }

    pub fn content_hash(&self) -> &str {
        &self.content_hash
    }

    /// Recalcule le hash canonique, indépendamment du hash déclaré, du
    /// statut et des métadonnées de validation.
    pub fn computed_content_hash(&self) -> Result<String, CountryPackError> {
        let mut regimes: Vec<_> = self
            .supported_regimes
            .iter()
            .map(|regime| regime.as_str())
            .collect();
        regimes.sort_unstable();
        let canonical = CanonicalContent {
            manifest_schema_version: self.manifest_schema_version,
            country_code: self.country_code,
            pack_id: &self.pack_id,
            pack_version: &self.pack_version,
            finance_law_year: self.finance_law_year,
            effective_from: &self.effective_from,
            effective_to: self.effective_to.as_deref(),
            currency: self.currency,
            supported_regimes: regimes,
            rule_files: &self.rule_files,
        };
        let bytes = serde_json::to_vec(&canonical)
            .map_err(|error| CountryPackError::InvalidManifest(error.to_string()))?;
        Ok(sha256_content_hash(&bytes))
    }

    /// Met à jour `content_hash` après construction ou modification du
    /// contenu adressable. Utile aux outils d'auteur de pack et aux tests.
    pub fn refresh_content_hash(&mut self) -> Result<&str, CountryPackError> {
        self.content_hash = self.computed_content_hash()?;
        Ok(&self.content_hash)
    }

    pub fn effective_to_or_open_ended(&self) -> &str {
        self.effective_to
            .as_deref()
            .unwrap_or(OPEN_ENDED_EFFECTIVE_TO)
    }

    /// Validation sémantique complète du manifeste seul.
    ///
    /// Elle ne peut pas prouver l'existence des fichiers ni l'état vérifié
    /// des règles fiscales : utiliser `validate_available_files`,
    /// `validate_file_contents` et `validate_tax_rule_book` pour ces contrôles
    /// croisés explicites.
    pub fn validate(&self) -> Result<(), CountryPackError> {
        if self.manifest_schema_version != SUPPORTED_MANIFEST_SCHEMA_VERSION {
            return Err(CountryPackError::UnsupportedManifestSchemaVersion(
                self.manifest_schema_version,
            ));
        }
        validate_pack_id(self.country_code, &self.pack_id)?;
        validate_pack_version(&self.pack_version)?;
        if !(2000..=2100).contains(&self.finance_law_year) {
            return Err(CountryPackError::InvalidFinanceLawYear(
                self.finance_law_year,
            ));
        }
        validate_manifest_date(&self.effective_from)?;
        if let Some(effective_to) = &self.effective_to {
            validate_manifest_date(effective_to)?;
            if self.effective_from > *effective_to {
                return Err(CountryPackError::InvalidEffectivePeriod {
                    effective_from: self.effective_from.clone(),
                    effective_to: effective_to.clone(),
                });
            }
        }
        validate_supported_regimes(&self.supported_regimes)?;
        self.validate_rule_file_references()?;
        self.validate_expert_validation()?;
        validate_sha256_hash("content_hash", &self.content_hash)?;
        let computed = self.computed_content_hash()?;
        if self.content_hash != computed {
            return Err(CountryPackError::ContentHashMismatch {
                declared: self.content_hash.clone(),
                computed,
            });
        }
        Ok(())
    }

    /// Vérifie que chaque fichier référencé est présent dans l'ensemble
    /// fourni par l'appelant (filesystem, archive ou registre).
    pub fn validate_available_files<'a, I>(
        &self,
        available_files: I,
    ) -> Result<(), CountryPackError>
    where
        I: IntoIterator<Item = &'a str>,
    {
        self.validate()?;
        let available: BTreeSet<&str> = available_files.into_iter().collect();
        for (kind, reference, required) in self.rule_files.references() {
            match reference {
                Some(reference) if !available.contains(reference.path.as_str()) => {
                    return Err(CountryPackError::MissingRuleFile {
                        kind,
                        path: reference.path.clone(),
                    });
                }
                None if required => {
                    return Err(CountryPackError::MissingRequiredRuleFile { kind });
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Vérifie présence et hash exact de chaque fichier référencé.
    pub fn validate_file_contents<'a, I>(&self, files: I) -> Result<(), CountryPackError>
    where
        I: IntoIterator<Item = (&'a str, &'a [u8])>,
    {
        self.validate()?;
        let contents: BTreeMap<&str, &[u8]> = files.into_iter().collect();
        for (kind, reference, required) in self.rule_files.references() {
            match reference {
                Some(reference) => {
                    let bytes = contents.get(reference.path.as_str()).ok_or_else(|| {
                        CountryPackError::MissingRuleFile {
                            kind,
                            path: reference.path.clone(),
                        }
                    })?;
                    let computed = sha256_content_hash(bytes);
                    if reference.sha256 != computed {
                        return Err(CountryPackError::RuleFileHashMismatch {
                            kind,
                            path: reference.path.clone(),
                            declared: reference.sha256.clone(),
                            computed,
                        });
                    }
                }
                None if required => {
                    return Err(CountryPackError::MissingRequiredRuleFile { kind });
                }
                None => {}
            }
        }
        Ok(())
    }

    /// Contrôle croisé avec le livre de règles fiscales référencé.
    ///
    /// Un pack `published` ne peut contenir aucune règle non vérifiée : la
    /// publication vaut marqueur « publiable » pour tout son contenu. Un
    /// brouillon ou un pack en revue peut encore référencer les règles
    /// `[À VÉRIFIER]` actuelles, sans les présenter comme validées.
    pub fn validate_tax_rule_book(&self, book: &TaxRuleBook) -> Result<(), CountryPackError> {
        self.validate()?;
        if book.country != self.country_code {
            return Err(CountryPackError::TaxRuleCountryMismatch {
                expected: country_code_str(self.country_code).to_owned(),
                actual: country_code_str(book.country).to_owned(),
            });
        }
        let tax_reference = self
            .rule_files
            .tax_rules
            .as_ref()
            .ok_or(CountryPackError::MissingRequiredRuleFile { kind: "tax_rules" })?;
        if tax_reference.schema_version != book.version {
            return Err(CountryPackError::TaxRuleSchemaVersionMismatch {
                expected: tax_reference.schema_version,
                actual: book.version,
            });
        }
        if self.status == CountryPackStatus::Published {
            if let Some(rule) = book.rules.iter().find(|rule| !rule.verified) {
                return Err(CountryPackError::UnverifiedRulePublishable(rule.id.clone()));
            }
        }
        Ok(())
    }

    fn validate_rule_file_references(&self) -> Result<(), CountryPackError> {
        let mut paths = BTreeSet::new();
        for (kind, reference, required) in self.rule_files.references() {
            let Some(reference) = reference else {
                if required {
                    return Err(CountryPackError::MissingRequiredRuleFile { kind });
                }
                continue;
            };
            validate_rule_file_path(kind, &reference.path)?;
            if reference.schema_version == 0 {
                return Err(CountryPackError::InvalidRuleFileReference {
                    kind,
                    reason: "schema_version doit être supérieur à 0".to_owned(),
                });
            }
            validate_sha256_hash(kind, &reference.sha256)?;
            if !paths.insert(reference.path.as_str()) {
                return Err(CountryPackError::InvalidRuleFileReference {
                    kind,
                    reason: format!("chemin dupliqué: {}", reference.path),
                });
            }
        }
        Ok(())
    }

    fn validate_expert_validation(&self) -> Result<(), CountryPackError> {
        let requires_validation = matches!(
            self.status,
            CountryPackStatus::Reviewed | CountryPackStatus::Published | CountryPackStatus::Retired
        );
        let Some(validation) = &self.expert_validation else {
            if requires_validation {
                return Err(CountryPackError::MissingExpertValidation {
                    status: self.status.as_str(),
                });
            }
            return Ok(());
        };

        if let Some(reviewer) = &validation.reviewer {
            if reviewer.trim().is_empty() {
                return Err(CountryPackError::InvalidExpertValidation(
                    "reviewer vide".to_owned(),
                ));
            }
        }
        if let Some(reviewed_on) = &validation.reviewed_on {
            validate_manifest_date(reviewed_on).map_err(|_| {
                CountryPackError::InvalidExpertValidation(format!(
                    "reviewed_on invalide: {reviewed_on}"
                ))
            })?;
        }
        if validation
            .sources
            .iter()
            .any(|source| source.trim().is_empty())
        {
            return Err(CountryPackError::InvalidExpertValidation(
                "source vide".to_owned(),
            ));
        }
        if requires_validation
            && (validation.reviewer.is_none()
                || validation.reviewed_on.is_none()
                || validation.sources.is_empty())
        {
            return Err(CountryPackError::MissingExpertValidation {
                status: self.status.as_str(),
            });
        }
        Ok(())
    }
}

pub(crate) fn country_code_str(country: CountryCode) -> &'static str {
    match country {
        CountryCode::Ci => "CI",
        CountryCode::Tg => "TG",
        CountryCode::Sn => "SN",
    }
}

fn validate_manifest_date(date: &str) -> Result<(), CountryPackError> {
    validate_date(date).map_err(|_| CountryPackError::InvalidDate(date.to_owned()))
}

fn validate_pack_id(country: CountryCode, pack_id: &str) -> Result<(), CountryPackError> {
    let prefix = match country {
        CountryCode::Ci => "ci-",
        CountryCode::Tg => "tg-",
        CountryCode::Sn => "sn-",
    };
    let valid = pack_id.starts_with(prefix)
        && pack_id.len() > prefix.len()
        && pack_id.len() <= 64
        && !pack_id.ends_with('-')
        && !pack_id.contains("--")
        && pack_id
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-');
    if valid {
        Ok(())
    } else {
        Err(CountryPackError::InvalidPackId {
            country: country_code_str(country).to_owned(),
            pack_id: pack_id.to_owned(),
        })
    }
}

fn validate_pack_version(version: &str) -> Result<(), CountryPackError> {
    let parts: Vec<&str> = version.split('.').collect();
    let valid = parts.len() == 3
        && parts.iter().all(|part| {
            !part.is_empty()
                && part.bytes().all(|byte| byte.is_ascii_digit())
                && (part.len() == 1 || !part.starts_with('0'))
                && part.parse::<u32>().is_ok()
        });
    if valid {
        Ok(())
    } else {
        Err(CountryPackError::InvalidPackVersion(version.to_owned()))
    }
}

fn validate_supported_regimes(regimes: &[AccountingRegime]) -> Result<(), CountryPackError> {
    if regimes.is_empty() {
        return Err(CountryPackError::InvalidSupportedRegimes(
            "au moins un régime requis".to_owned(),
        ));
    }
    let unique: BTreeSet<_> = regimes.iter().collect();
    if unique.len() != regimes.len() {
        return Err(CountryPackError::InvalidSupportedRegimes(
            "régime dupliqué".to_owned(),
        ));
    }
    Ok(())
}

fn validate_rule_file_path(kind: &'static str, path: &str) -> Result<(), CountryPackError> {
    let invalid = |reason: &str| CountryPackError::InvalidRuleFileReference {
        kind,
        reason: reason.to_owned(),
    };
    if path.is_empty() || path.trim() != path {
        return Err(invalid("chemin vide ou entouré d'espaces"));
    }
    if path.starts_with('/') || path.contains('\\') || path.contains("//") || path.ends_with('/') {
        return Err(invalid("chemin relatif normalisé requis"));
    }
    if path
        .split('/')
        .any(|segment| segment.is_empty() || segment == "." || segment == "..")
    {
        return Err(invalid("segment de chemin interdit"));
    }
    if !path
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b'/'))
    {
        return Err(invalid("caractère interdit dans le chemin"));
    }
    let extension = path.rsplit('.').next().unwrap_or_default();
    if !matches!(extension, "yaml" | "yml" | "json" | "toml" | "md" | "txt") {
        return Err(invalid("extension de fichier de règles non supportée"));
    }
    Ok(())
}

fn validate_sha256_hash(field: &'static str, value: &str) -> Result<(), CountryPackError> {
    let Some(hex) = value.strip_prefix("sha256:") else {
        return Err(CountryPackError::InvalidContentHash {
            field,
            value: value.to_owned(),
        });
    };
    if hex.len() != 64
        || !hex
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(CountryPackError::InvalidContentHash {
            field,
            value: value.to_owned(),
        });
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const CI_TAX_RULES: &[u8] = include_bytes!("../../../../specs/tax_rules_ci.yaml");
    const TG_TAX_RULES: &[u8] = include_bytes!("../../../../specs/tax_rules_tg.yaml");
    const SN_TAX_RULES: &[u8] =
        include_bytes!("../../../../country-packs/sn/sn-2026-v1/tax_rules.yaml");
    const HITL_POLICIES: &[u8] = include_bytes!("../../../../specs/hitl_policies.yaml");
    const JOURNAL_CODES: &[u8] = include_bytes!("../../../../specs/journal_codes.yaml");

    fn reference(path: &str, bytes: &[u8]) -> RuleFileReference {
        RuleFileReference {
            path: path.to_owned(),
            schema_version: 1,
            sha256: sha256_content_hash(bytes),
        }
    }

    pub(crate) fn valid_manifest(country: CountryCode) -> CountryPackManifest {
        let (pack_id, tax_path, tax_bytes) = match country {
            CountryCode::Ci => ("ci-2026-v1", "specs/tax_rules_ci.yaml", CI_TAX_RULES),
            CountryCode::Tg => ("tg-2026-v1", "specs/tax_rules_tg.yaml", TG_TAX_RULES),
            CountryCode::Sn => (
                "sn-2026-v1",
                "country-packs/sn/sn-2026-v1/tax_rules.yaml",
                SN_TAX_RULES,
            ),
        };
        let mut manifest = CountryPackManifest {
            manifest_schema_version: 1,
            country_code: country,
            pack_id: pack_id.to_owned(),
            pack_version: "1.0.0".to_owned(),
            finance_law_year: 2026,
            effective_from: "2026-01-01".to_owned(),
            effective_to: None,
            status: CountryPackStatus::Draft,
            content_hash: sha256_content_hash(b"placeholder"),
            currency: CountryPackCurrency::Xof,
            supported_regimes: vec![AccountingRegime::Normal, AccountingRegime::Smt],
            rule_files: CountryPackRuleFiles {
                tax_rules: Some(reference(tax_path, tax_bytes)),
                hitl_policies: Some(reference("specs/hitl_policies.yaml", HITL_POLICIES)),
                journal_mappings: Some(reference("specs/journal_codes.yaml", JOURNAL_CODES)),
                chart_overrides: None,
                filing_calendars: None,
                prompt_rules: None,
                vat_account_mappings: None,
            },
            expert_validation: None,
        };
        manifest.refresh_content_hash().expect("hash test manifest");
        manifest
    }

    fn file_contents(country: CountryCode) -> Vec<(&'static str, &'static [u8])> {
        let tax = match country {
            CountryCode::Ci => ("specs/tax_rules_ci.yaml", CI_TAX_RULES),
            CountryCode::Tg => ("specs/tax_rules_tg.yaml", TG_TAX_RULES),
            CountryCode::Sn => ("country-packs/sn/sn-2026-v1/tax_rules.yaml", SN_TAX_RULES),
        };
        vec![
            tax,
            ("specs/hitl_policies.yaml", HITL_POLICIES),
            ("specs/journal_codes.yaml", JOURNAL_CODES),
        ]
    }

    #[test]
    fn valid_ci_and_tg_manifests_load_with_deterministic_hash() {
        for country in [CountryCode::Ci, CountryCode::Tg] {
            let manifest = valid_manifest(country);
            let yaml = serde_yaml::to_string(&manifest).expect("serialize manifest");
            let loaded = CountryPackManifest::from_yaml(&yaml).expect("load valid manifest");
            assert_eq!(loaded, manifest);
            assert_eq!(loaded.content_hash(), manifest.content_hash());
            loaded
                .validate_file_contents(file_contents(country))
                .expect("referenced files present with exact hashes");
            let book = TaxRuleBook::for_country(country).expect("existing tax rules");
            loaded
                .validate_tax_rule_book(&book)
                .expect("draft may reference unverified rules");
        }
    }

    #[test]
    fn hash_ignores_status_validation_and_regime_order_but_not_content() {
        let manifest = valid_manifest(CountryCode::Ci);
        let mut reordered = manifest.clone();
        reordered.supported_regimes.reverse();
        reordered.status = CountryPackStatus::Published;
        reordered.expert_validation = Some(ExpertValidation {
            reviewer: Some("Expert-comptable local".to_owned()),
            reviewed_on: Some("2026-01-02".to_owned()),
            sources: vec!["source officielle".to_owned()],
        });
        assert_eq!(
            reordered.computed_content_hash().expect("computed hash"),
            manifest.content_hash()
        );
        reordered
            .validate()
            .expect("published manifest shape valid");

        let mut changed = manifest.clone();
        changed
            .rule_files
            .tax_rules
            .as_mut()
            .expect("tax reference")
            .sha256 = sha256_content_hash(b"changed rules");
        assert_ne!(
            changed.computed_content_hash().expect("computed hash"),
            manifest.content_hash()
        );
    }

    #[test]
    fn rejects_unknown_fields_and_invalid_country() {
        let manifest = valid_manifest(CountryCode::Ci);
        let yaml = serde_yaml::to_string(&manifest).expect("serialize manifest");
        let unknown = format!("{yaml}unexpected_field: true\n");
        assert!(matches!(
            CountryPackManifest::from_yaml(&unknown),
            Err(CountryPackError::InvalidManifest(message)) if message.contains("unexpected_field")
        ));

        let invalid_country = yaml.replace("country_code: CI", "country_code: ML");
        assert!(matches!(
            CountryPackManifest::from_yaml(&invalid_country),
            Err(CountryPackError::InvalidManifest(message)) if message.contains("SN")
        ));
    }

    #[test]
    fn rejects_missing_required_and_referenced_files() {
        let mut manifest = valid_manifest(CountryCode::Ci);
        manifest.rule_files.tax_rules = None;
        assert_eq!(
            manifest.validate(),
            Err(CountryPackError::MissingRequiredRuleFile { kind: "tax_rules" })
        );

        let manifest = valid_manifest(CountryCode::Ci);
        assert_eq!(
            manifest
                .validate_available_files(["specs/tax_rules_ci.yaml", "specs/hitl_policies.yaml",]),
            Err(CountryPackError::MissingRuleFile {
                kind: "journal_mappings",
                path: "specs/journal_codes.yaml".to_owned(),
            })
        );
    }

    #[test]
    fn rejects_content_and_file_hash_mismatches() {
        let mut manifest = valid_manifest(CountryCode::Ci);
        manifest.content_hash = sha256_content_hash(b"other content");
        assert!(matches!(
            manifest.validate(),
            Err(CountryPackError::ContentHashMismatch { .. })
        ));

        let manifest = valid_manifest(CountryCode::Ci);
        let mut contents = file_contents(CountryCode::Ci);
        contents[0].1 = b"tampered";
        assert!(matches!(
            manifest.validate_file_contents(contents),
            Err(CountryPackError::RuleFileHashMismatch {
                kind: "tax_rules",
                ..
            })
        ));
    }

    #[test]
    fn published_pack_rejects_unverified_tax_rules() {
        let mut manifest = valid_manifest(CountryCode::Ci);
        manifest.status = CountryPackStatus::Published;
        manifest.expert_validation = Some(ExpertValidation {
            reviewer: Some("Expert-comptable local".to_owned()),
            reviewed_on: Some("2026-01-02".to_owned()),
            sources: vec!["source officielle".to_owned()],
        });
        // Livre du pack courant CI 2.1.0 : premier taux réduit
        // AIRSI non vérifié, published refusé.
        let book = TaxRuleBook::for_country(CountryCode::Ci).expect("CI tax rules");
        assert_eq!(
            manifest.validate_tax_rule_book(&book),
            Err(CountryPackError::UnverifiedRulePublishable(
                "CI_AIRSI_REDUCED_2".to_owned()
            ))
        );
    }

    #[test]
    fn loader_with_contents_parses_tax_rules_and_rejects_published_unverified() {
        let draft = valid_manifest(CountryCode::Tg);
        let yaml = serde_yaml::to_string(&draft).expect("serialize draft");
        let loaded = CountryPackManifest::from_yaml_with_file_contents(
            &yaml,
            file_contents(CountryCode::Tg),
        )
        .expect("draft loads with exact referenced contents");
        assert_eq!(loaded, draft);

        let mut published = draft;
        published.status = CountryPackStatus::Published;
        published.expert_validation = Some(ExpertValidation {
            reviewer: Some("Expert-comptable local".to_owned()),
            reviewed_on: Some("2026-01-02".to_owned()),
            sources: vec!["source officielle".to_owned()],
        });
        let yaml = serde_yaml::to_string(&published).expect("serialize published");
        assert_eq!(
            CountryPackManifest::from_yaml_with_file_contents(
                &yaml,
                file_contents(CountryCode::Tg),
            ),
            Err(CountryPackError::UnverifiedRulePublishable(
                "TG_VAT_TURNOVER_THRESHOLD".to_owned()
            ))
        );
    }

    #[test]
    fn rejects_semantic_manifest_errors() {
        let mut manifest = valid_manifest(CountryCode::Ci);
        manifest.pack_id = "tg-2026-v1".to_owned();
        assert!(matches!(
            manifest.validate(),
            Err(CountryPackError::InvalidPackId { .. })
        ));

        let mut manifest = valid_manifest(CountryCode::Ci);
        manifest.effective_from = "2026-02-30".to_owned();
        assert!(matches!(
            manifest.validate(),
            Err(CountryPackError::InvalidDate(_))
        ));

        let mut manifest = valid_manifest(CountryCode::Ci);
        manifest.effective_to = Some("2025-12-31".to_owned());
        assert!(matches!(
            manifest.validate(),
            Err(CountryPackError::InvalidEffectivePeriod { .. })
        ));

        let mut manifest = valid_manifest(CountryCode::Ci);
        manifest.supported_regimes.push(AccountingRegime::Normal);
        assert!(matches!(
            manifest.validate(),
            Err(CountryPackError::InvalidSupportedRegimes(_))
        ));

        let mut manifest = valid_manifest(CountryCode::Ci);
        manifest
            .rule_files
            .tax_rules
            .as_mut()
            .expect("tax reference")
            .path = "../tax_rules_ci.yaml".to_owned();
        assert!(matches!(
            manifest.validate(),
            Err(CountryPackError::InvalidRuleFileReference {
                kind: "tax_rules",
                ..
            })
        ));

        let mut manifest = valid_manifest(CountryCode::Ci);
        manifest.status = CountryPackStatus::Reviewed;
        assert_eq!(
            manifest.validate(),
            Err(CountryPackError::MissingExpertValidation { status: "reviewed" })
        );
    }
}
