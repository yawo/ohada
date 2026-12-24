//! Manifeste versionné des Country Packs.
//!
//! #109 décrit et valide un pack ; #110 branche le résolveur
//! explicite (pays du tenant + pack nommé + date du document) et
//! persiste l'identité résolue (`pack_id`, `pack_version`,
//! `content_hash`) sur les nouvelles extractions et propositions,
//! sans réinterpréter les documents historiques.

mod manifest;
mod resolver;
mod validation;
mod vat_mappings;

pub use manifest::{
    sha256_content_hash, AccountingRegime, CountryPackCurrency, CountryPackManifest,
    CountryPackRuleFiles, CountryPackStatus, ExpertValidation, RuleFileReference,
};
pub use resolver::{
    embedded_pack_status, CountryPackResolver, PackProvenance, ResolvedCountryPack,
};
pub use validation::{validate_country_pack_manifests, validate_reread_registry_manifests};
pub use vat_mappings::{
    VatAccountMapping, VatAccountMappingBook, VatMappingError, VatMappingRole, VatMappingUseRefusal,
};

use thiserror::Error;

/// Erreurs explicites de désérialisation et de validation d'un manifeste.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum CountryPackError {
    #[error("manifeste Country Pack invalide: {0}")]
    InvalidManifest(String),
    #[error("version de schéma de manifeste non supportée: {0}")]
    UnsupportedManifestSchemaVersion(u32),
    #[error("pack_id invalide pour le pays {country}: {pack_id}")]
    InvalidPackId { country: String, pack_id: String },
    #[error("pack_version invalide, format MAJEUR.MINEUR.CORRECTIF attendu: {0}")]
    InvalidPackVersion(String),
    #[error("année de loi de finances invalide: {0}")]
    InvalidFinanceLawYear(u16),
    #[error("date invalide, format attendu YYYY-MM-DD: {0}")]
    InvalidDate(String),
    #[error("période d'effet invalide: {effective_from} > {effective_to}")]
    InvalidEffectivePeriod {
        effective_from: String,
        effective_to: String,
    },
    #[error("régimes comptables supportés invalides: {0}")]
    InvalidSupportedRegimes(String),
    #[error("fichier de règles requis manquant: {kind}")]
    MissingRequiredRuleFile { kind: &'static str },
    #[error("fichier de règles référencé introuvable: {kind} ({path})")]
    MissingRuleFile { kind: &'static str, path: String },
    #[error("référence de fichier de règles invalide: {kind} ({reason})")]
    InvalidRuleFileReference { kind: &'static str, reason: String },
    #[error("hash SHA-256 invalide pour {field}: {value}")]
    InvalidContentHash { field: &'static str, value: String },
    #[error("content_hash incohérent: déclaré {declared}, calculé {computed}")]
    ContentHashMismatch { declared: String, computed: String },
    #[error(
        "hash incohérent pour le fichier {kind} ({path}): déclaré {declared}, calculé {computed}"
    )]
    RuleFileHashMismatch {
        kind: &'static str,
        path: String,
        declared: String,
        computed: String,
    },
    #[error("métadonnées de validation expert-comptable requises pour le statut {status}")]
    MissingExpertValidation { status: &'static str },
    #[error("métadonnées de validation expert-comptable invalides: {0}")]
    InvalidExpertValidation(String),
    #[error("livre de règles du pays {actual} incompatible avec le pack {expected}")]
    TaxRuleCountryMismatch { expected: String, actual: String },
    #[error(
        "version de schéma des règles fiscales incohérente: manifeste {expected}, fichier {actual}"
    )]
    TaxRuleSchemaVersionMismatch { expected: u32, actual: u32 },
    #[error("livre de règles fiscales référencé invalide: {0}")]
    InvalidTaxRuleBook(String),
    #[error("règle non vérifiée dans un pack publié: {0}")]
    UnverifiedRulePublishable(String),
    #[error("livre de mappings TVA du pays {actual} incompatible avec le pack {expected}")]
    VatMappingCountryMismatch { expected: String, actual: String },
    #[error(
        "version de schéma des mappings TVA incohérente: manifeste {expected}, fichier {actual}"
    )]
    VatMappingSchemaVersionMismatch { expected: u32, actual: u32 },
    #[error("livre de mappings TVA référencé invalide: {0}")]
    InvalidVatMappingBook(String),
    #[error("identité de pack dupliquée: {country}/{pack_id}@{pack_version}")]
    DuplicatePackIdentity {
        country: String,
        pack_id: String,
        pack_version: String,
    },
    #[error("pack inconnu: {0}")]
    UnknownPackId(String),
    #[error("pack_id ambigu, plusieurs versions au registre: {0}")]
    AmbiguousPackId(String),
    #[error("pack {pack_id} du pays {actual}, incompatible avec le tenant {expected}")]
    PackCountryMismatch {
        pack_id: String,
        expected: String,
        actual: String,
    },
    #[error(
        "pack {pack_id} hors période d'effet à la date {date} ({effective_from}..{effective_to:?})"
    )]
    PackNotEffectiveOnDate {
        pack_id: String,
        date: String,
        effective_from: String,
        effective_to: Option<String>,
    },
    #[error("périodes d'effet chevauchantes pour {country}: {first_pack_id} et {second_pack_id}")]
    OverlappingEffectivePeriods {
        country: String,
        first_pack_id: String,
        second_pack_id: String,
    },
    #[error(
        "provenance enregistrée incohérente pour {pack_id}: version {recorded_version} / hash {recorded_hash}, pack actuel {actual_version} / {actual_hash}"
    )]
    ProvenanceMismatch {
        pack_id: String,
        recorded_version: String,
        recorded_hash: String,
        actual_version: String,
        actual_hash: String,
    },
}
