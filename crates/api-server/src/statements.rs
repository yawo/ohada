//! Chargeur générique des modèles d'états financiers (#213).
//!
//! Un modèle est une donnée YAML de `specs/` (refs, libellés,
//! comptes couverts, formules des soldes), jamais du code : ce
//! module lit un fichier, valide le schéma et renvoie le modèle
//! typé. Il est générique pour que la vague suivante (bilan) le
//! consomme tel quel : `side` et `depreciation_accounts` sont
//! supportés dès maintenant, inutilisés par le compte de résultat.
//! Toute extension doit être additive.
//!
//! Validation : refs uniques, `formula` ne référençant que des
//! refs existantes et antérieures, `kind` cohérent (une ligne a
//! des comptes et pas de formule, un solde a une formule et pas de
//! comptes), aucune ligne sans comptes ni formule, aucun préfixe
//! ou code vide ou non numérique, aucune exclusion qui vide une
//! ligne. Un modèle invalide est une erreur nommée
//! (`StatementModelError`), jamais une panique : aucun
//! `unwrap()`/`expect()` en production.

use serde::Deserialize;
use std::collections::HashSet;
use std::fmt;
use std::path::Path;

/// Erreur nommée de modèle d'état : le message nomme la règle
/// violée et la ref concernée quand il y en a une.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StatementModelError(pub String);

impl fmt::Display for StatementModelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "statement model invalid: {}", self.0)
    }
}

impl std::error::Error for StatementModelError {}

fn invalid(message: impl Into<String>) -> StatementModelError {
    StatementModelError(message.into())
}

/// Nature d'un poste du modèle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub(crate) enum StatementLineKind {
    Line,
    Subtotal,
    /// Solde de trésorerie à l'ouverture (#217) : ni comptes ni
    /// formule, rempli par le module consommateur depuis le bloc
    /// `treasury` du modèle.
    OpeningBalance,
    /// Solde de trésorerie à la clôture (#217), même règle.
    ClosingBalance,
}

impl StatementLineKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Line => "LINE",
            Self::Subtotal => "SUBTOTAL",
            Self::OpeningBalance => "OPENING_BALANCE",
            Self::ClosingBalance => "CLOSING_BALANCE",
        }
    }
}

/// Comptes couverts par une ligne : union des codes exacts et des
/// préfixes, moins les exclusions. `deviation` documente un écart
/// assumé entre le modèle officiel et le plan du dépôt.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct StatementAccounts {
    pub codes: Vec<String>,
    pub prefixes: Vec<String>,
    pub exclude_codes: Vec<String>,
    pub exclude_prefixes: Vec<String>,
    pub deviation: Option<String>,
}

impl StatementAccounts {
    /// Le compte tombe-t-il dans cette ligne (union moins
    /// exclusions) ? Fonction pure, sans catalogue : un compte
    /// futur couvert par un préfixe est rattaché dès son
    /// apparition au grand livre.
    pub(crate) fn covers(&self, account_code: &str) -> bool {
        let included = self.codes.iter().any(|code| code == account_code)
            || self
                .prefixes
                .iter()
                .any(|prefix| account_code.starts_with(prefix.as_str()));
        if !included {
            return false;
        }
        let excluded = self.exclude_codes.iter().any(|code| code == account_code)
            || self
                .exclude_prefixes
                .iter()
                .any(|prefix| account_code.starts_with(prefix.as_str()));
        !excluded
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.codes.is_empty() && self.prefixes.is_empty()
    }

    /// Reste-t-il au moins une inclusion non vidée par les
    /// exclusions ? Un code exact survit s'il n'est pas exclu ; un
    /// préfixe survit sauf si un préfixe d'exclusion le couvre
    /// entièrement (préfixe de lui-même). Exclure des codes exacts
    /// ne vide jamais un préfixe (des sous-comptes peuvent
    /// exister demain).
    fn has_surviving_inclusion(&self) -> bool {
        let code_survives = self.codes.iter().any(|code| {
            !self.exclude_codes.contains(code)
                && !self
                    .exclude_prefixes
                    .iter()
                    .any(|prefix| code.starts_with(prefix.as_str()))
        });
        let prefix_survives = self.prefixes.iter().any(|prefix| {
            !self
                .exclude_prefixes
                .iter()
                .any(|excluded| prefix.starts_with(excluded.as_str()))
        });
        code_survives || prefix_survives
    }
}

/// Un poste du modèle, dans l'ordre d'affichage.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct StatementLine {
    #[serde(rename = "ref")]
    pub reference: String,
    pub label: String,
    pub kind: StatementLineKind,
    /// Signe imprimé du modèle (`+`, `-`, `+/-`) : l'écran affiche
    /// la valeur absolue avec ce signe, jamais un signe recalculé.
    /// Champ additif (#213) ; absent = aucun signe imprimé.
    #[serde(default)]
    pub printed_sign: Option<String>,
    #[serde(default)]
    pub accounts: Option<StatementAccounts>,
    /// Côté bilan (`ACTIF` / `PASSIF`), inutilisé ici, supporté
    /// pour la vague suivante.
    #[serde(default)]
    pub side: Option<String>,
    /// Comptes d'amortissement associés (bilan), inutilisé ici.
    #[serde(default)]
    pub depreciation_accounts: Option<StatementAccounts>,
    /// Formule d'un solde : liste de `+REF` / `-REF` antérieures.
    #[serde(default)]
    pub formula: Option<Vec<String>>,
}

/// Bloc trésorerie d'un modèle de flux (#217) : préfixes de la
/// trésorerie-actif et de la trésorerie-passif (repris du modèle
/// de bilan) et refs des deux lignes de solde qui les reçoivent.
/// Champ additif ; absent des modèles existants.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct StatementTreasury {
    pub actif: StatementAccounts,
    pub passif: StatementAccounts,
    pub opening_ref: String,
    pub closing_ref: String,
}

/// Modèle d'état complet, tel que lu dans `specs/`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct StatementModel {
    pub schema_version: u32,
    pub model: String,
    pub framework: String,
    pub source: String,
    pub verified: bool,
    pub validation: String,
    /// Solde recevant le seau « comptes non affectés » (compte de
    /// résultat : le résultat net). Champ additif ; absent =
    /// aucun seau rattaché.
    #[serde(default)]
    pub unassigned_into: Option<String>,
    /// Bloc trésorerie (#217), facultatif : absent = aucun solde
    /// de trésorerie dans le modèle.
    #[serde(default)]
    pub treasury: Option<StatementTreasury>,
    pub lines: Vec<StatementLine>,
}

impl StatementModel {
    pub(crate) fn line(&self, reference: &str) -> Option<&StatementLine> {
        self.lines.iter().find(|line| line.reference == reference)
    }
}

/// Lit et valide un modèle depuis un chemin de fichier unique.
/// Consommé par la vague bilan / un override par pack ; le compte
/// de résultat embarque son modèle et passe par le parseur.
#[allow(dead_code)]
/// Un override par pack pays reste possible plus tard sans
/// toucher au code : l'appelant choisit le chemin.
pub(crate) fn load_statement_model(path: &Path) -> Result<StatementModel, StatementModelError> {
    let yaml = std::fs::read_to_string(path).map_err(|error| {
        invalid(format!(
            "cannot read statement model {}: {error}",
            path.display()
        ))
    })?;
    parse_statement_model(&yaml)
}

/// Parse et valide un modèle YAML. Toute violation est une erreur
/// nommée, jamais une panique.
pub(crate) fn parse_statement_model(yaml: &str) -> Result<StatementModel, StatementModelError> {
    let model: StatementModel = serde_yaml::from_str(yaml)
        .map_err(|error| invalid(format!("yaml parse failed: {error}")))?;
    validate_statement_model(&model)?;
    Ok(model)
}

fn validate_account_patterns(
    reference: &str,
    field: &str,
    patterns: &[String],
) -> Result<(), StatementModelError> {
    for pattern in patterns {
        if pattern.is_empty() {
            return Err(invalid(format!(
                "line {reference}: empty account pattern in {field}"
            )));
        }
        if !pattern.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(invalid(format!(
                "line {reference}: non-numeric account pattern '{pattern}' in {field}"
            )));
        }
    }
    Ok(())
}

fn validate_accounts(
    reference: &str,
    field: &str,
    accounts: &StatementAccounts,
) -> Result<(), StatementModelError> {
    validate_account_patterns(reference, field, &accounts.codes)?;
    validate_account_patterns(reference, field, &accounts.prefixes)?;
    validate_account_patterns(reference, field, &accounts.exclude_codes)?;
    validate_account_patterns(reference, field, &accounts.exclude_prefixes)?;
    Ok(())
}

fn validate_statement_model(model: &StatementModel) -> Result<(), StatementModelError> {
    if model.schema_version != 1 {
        return Err(invalid(format!(
            "unsupported schema_version {}",
            model.schema_version
        )));
    }
    if model.model.trim().is_empty() {
        return Err(invalid("model name is empty"));
    }
    if model.lines.is_empty() {
        return Err(invalid("model has no lines"));
    }
    let mut seen: HashSet<&str> = HashSet::new();
    for line in &model.lines {
        let reference = line.reference.as_str();
        if reference.trim().is_empty() {
            return Err(invalid("line with empty ref"));
        }
        if !seen.insert(reference) {
            return Err(invalid(format!("duplicate ref {reference}")));
        }
        if line.label.trim().is_empty() {
            return Err(invalid(format!("line {reference}: empty label")));
        }
        if let Some(sign) = &line.printed_sign {
            if !matches!(sign.as_str(), "+" | "-" | "+/-") {
                return Err(invalid(format!(
                    "line {reference}: invalid printed_sign '{sign}'"
                )));
            }
        }
        if let Some(side) = &line.side {
            if !matches!(side.as_str(), "ACTIF" | "PASSIF") {
                return Err(invalid(format!("line {reference}: invalid side '{side}'")));
            }
        }
        if let Some(depreciation) = &line.depreciation_accounts {
            validate_accounts(reference, "depreciation_accounts", depreciation)?;
        }
        match line.kind {
            StatementLineKind::Line => {
                if line.formula.is_some() {
                    return Err(invalid(format!(
                        "line {reference}: LINE must not carry a formula"
                    )));
                }
                let Some(accounts) = &line.accounts else {
                    return Err(invalid(format!(
                        "line {reference}: LINE without accounts nor formula"
                    )));
                };
                if accounts.is_empty() {
                    return Err(invalid(format!(
                        "line {reference}: LINE without accounts nor formula"
                    )));
                }
                validate_accounts(reference, "accounts", accounts)?;
                if !accounts.has_surviving_inclusion() {
                    return Err(invalid(format!(
                        "line {reference}: exclusions empty the line"
                    )));
                }
            }
            StatementLineKind::Subtotal => {
                if line.accounts.is_some() {
                    return Err(invalid(format!(
                        "line {reference}: SUBTOTAL must not carry accounts"
                    )));
                }
                let Some(formula) = &line.formula else {
                    return Err(invalid(format!(
                        "line {reference}: SUBTOTAL without formula"
                    )));
                };
                if formula.is_empty() {
                    return Err(invalid(format!(
                        "line {reference}: SUBTOTAL with empty formula"
                    )));
                }
                let mut terms: HashSet<&str> = HashSet::new();
                for term in formula {
                    let Some(target) = term.strip_prefix('+').or_else(|| term.strip_prefix('-'))
                    else {
                        return Err(invalid(format!(
                            "line {reference}: formula term '{term}' must start with + or -"
                        )));
                    };
                    if target == reference {
                        return Err(invalid(format!(
                            "line {reference}: formula references itself"
                        )));
                    }
                    if !seen.contains(target) {
                        return Err(invalid(format!(
                            "line {reference}: formula references unknown or later ref {target}"
                        )));
                    }
                    if !terms.insert(target) {
                        return Err(invalid(format!(
                            "line {reference}: formula references {target} twice"
                        )));
                    }
                }
            }
            StatementLineKind::OpeningBalance | StatementLineKind::ClosingBalance => {
                if line.accounts.is_some() {
                    return Err(invalid(format!(
                        "line {reference}: {} must not carry accounts",
                        line.kind.as_str()
                    )));
                }
                if line.formula.is_some() {
                    return Err(invalid(format!(
                        "line {reference}: {} must not carry a formula",
                        line.kind.as_str()
                    )));
                }
                if line.depreciation_accounts.is_some() {
                    return Err(invalid(format!(
                        "line {reference}: {} must not carry depreciation_accounts",
                        line.kind.as_str()
                    )));
                }
            }
        }
    }
    // Lignes de solde de trésorerie : au plus une de chaque nature,
    // et le bloc treasury les désigne exactement (#217).
    let opening_lines: Vec<&StatementLine> = model
        .lines
        .iter()
        .filter(|line| line.kind == StatementLineKind::OpeningBalance)
        .collect();
    let closing_lines: Vec<&StatementLine> = model
        .lines
        .iter()
        .filter(|line| line.kind == StatementLineKind::ClosingBalance)
        .collect();
    if opening_lines.len() > 1 {
        return Err(invalid("more than one OPENING_BALANCE line"));
    }
    if closing_lines.len() > 1 {
        return Err(invalid("more than one CLOSING_BALANCE line"));
    }
    match &model.treasury {
        None => {
            if !opening_lines.is_empty() || !closing_lines.is_empty() {
                return Err(invalid("treasury balance line without a treasury block"));
            }
        }
        Some(treasury) => {
            for (field, accounts) in [
                ("treasury.actif", &treasury.actif),
                ("treasury.passif", &treasury.passif),
            ] {
                if accounts.is_empty() || !accounts.has_surviving_inclusion() {
                    return Err(invalid(format!("{field} without surviving accounts")));
                }
                validate_accounts(field, field, accounts)?;
            }
            match opening_lines.as_slice() {
                [line] if line.reference == treasury.opening_ref => {}
                _ => {
                    return Err(invalid(format!(
                        "treasury.opening_ref {} does not designate the OPENING_BALANCE line",
                        treasury.opening_ref
                    )));
                }
            }
            match closing_lines.as_slice() {
                [line] if line.reference == treasury.closing_ref => {}
                _ => {
                    return Err(invalid(format!(
                        "treasury.closing_ref {} does not designate the CLOSING_BALANCE line",
                        treasury.closing_ref
                    )));
                }
            }
        }
    }
    if let Some(target) = &model.unassigned_into {
        match model.line(target) {
            Some(line) if line.kind == StatementLineKind::Subtotal => {}
            Some(_) => {
                return Err(invalid(format!(
                    "unassigned_into {target} is not a SUBTOTAL"
                )));
            }
            None => {
                return Err(invalid(format!(
                    "unassigned_into references unknown ref {target}"
                )));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID: &str = r#"
schema_version: 1
model: test_model
framework: "Cadre fictif"
source: "Source fictive"
verified: false
validation: expert-comptable
unassigned_into: XZ
lines:
  - ref: TA
    label: Ventes fictives
    kind: LINE
    printed_sign: "+"
    accounts:
      prefixes: ["701"]
  - ref: RA
    label: Achats fictifs
    kind: LINE
    printed_sign: "-"
    accounts:
      codes: ["603"]
      prefixes: ["601"]
      exclude_codes: ["6019"]
      deviation: "Écart fictif documenté."
  - ref: XZ
    label: SOLDE FICTIF
    kind: SUBTOTAL
    printed_sign: "+/-"
    formula: ["+TA", "+RA"]
"#;

    fn mutated(from: &str, to: &str) -> String {
        let yaml = VALID.replace(from, to);
        assert_ne!(yaml, VALID, "mutation sans effet : {from}");
        yaml
    }

    #[test]
    fn valid_model_parses_with_all_fields() {
        let model = parse_statement_model(VALID).expect("modèle valide");
        assert_eq!(model.lines.len(), 3);
        assert_eq!(model.unassigned_into.as_deref(), Some("XZ"));
        assert!(!model.verified);
        let ra = model.line("RA").expect("RA");
        let accounts = ra.accounts.as_ref().expect("comptes RA");
        assert!(accounts.covers("601"));
        assert!(accounts.covers("6011"));
        assert!(accounts.covers("603"));
        assert!(!accounts.covers("6019"));
        assert!(!accounts.covers("602"));
        assert_eq!(
            accounts.deviation.as_deref(),
            Some("Écart fictif documenté.")
        );
    }

    #[test]
    fn duplicate_ref_is_named_error() {
        let yaml = mutated("ref: RA", "ref: TA");
        let error = parse_statement_model(&yaml).expect_err("ref dupliquée refusée");
        assert!(error.0.contains("duplicate ref TA"), "{error}");
    }

    #[test]
    fn formula_unknown_ref_is_named_error() {
        let yaml = mutated("\"+RA\"", "\"+ZZ\"");
        let error = parse_statement_model(&yaml).expect_err("ref inconnue refusée");
        assert!(error.0.contains("unknown or later ref ZZ"), "{error}");
    }

    #[test]
    fn formula_later_ref_is_named_error() {
        // XZ (solde) avant RA : la formule vise une ref postérieure.
        let yaml = r#"
schema_version: 1
model: test_model
framework: "Cadre fictif"
source: "Source fictive"
verified: false
validation: expert-comptable
lines:
  - ref: TA
    label: Ventes fictives
    kind: LINE
    accounts:
      prefixes: ["701"]
  - ref: XZ
    label: SOLDE FICTIF
    kind: SUBTOTAL
    formula: ["+TA", "+RA"]
  - ref: RA
    label: Achats fictifs
    kind: LINE
    accounts:
      prefixes: ["601"]
"#;
        let error = parse_statement_model(yaml).expect_err("ref postérieure refusée");
        assert!(error.0.contains("unknown or later ref RA"), "{error}");
    }

    #[test]
    fn line_without_accounts_nor_formula_is_named_error() {
        let yaml = mutated("    accounts:\n      prefixes: [\"701\"]\n", "");
        let error = parse_statement_model(&yaml).expect_err("ligne sans comptes refusée");
        assert!(
            error.0.contains("LINE without accounts nor formula"),
            "{error}"
        );
    }

    #[test]
    fn subtotal_without_formula_is_named_error() {
        let yaml = mutated("    formula: [\"+TA\", \"+RA\"]\n", "");
        let error = parse_statement_model(&yaml).expect_err("solde sans formule refusé");
        assert!(error.0.contains("SUBTOTAL without formula"), "{error}");
    }

    #[test]
    fn empty_prefix_is_named_error() {
        let yaml = mutated("prefixes: [\"701\"]", "prefixes: [\"\"]");
        let error = parse_statement_model(&yaml).expect_err("préfixe vide refusé");
        assert!(error.0.contains("empty account pattern"), "{error}");
    }

    #[test]
    fn exclusion_emptying_line_is_named_error() {
        // Préfixe entièrement exclu par un préfixe d'exclusion plus court.
        let yaml = mutated(
            "      prefixes: [\"701\"]\n",
            "      prefixes: [\"701\"]\n      exclude_prefixes: [\"70\"]\n",
        );
        let error = parse_statement_model(&yaml).expect_err("exclusion vidant la ligne refusée");
        assert!(error.0.contains("exclusions empty the line"), "{error}");
        // Code exact unique exclu nommément.
        let yaml = r#"
schema_version: 1
model: test_model
framework: "Cadre fictif"
source: "Source fictive"
verified: false
validation: expert-comptable
lines:
  - ref: TA
    label: Ventes fictives
    kind: LINE
    accounts:
      codes: ["701"]
      exclude_codes: ["701"]
"#;
        let error = parse_statement_model(yaml).expect_err("code exclu refusé");
        assert!(error.0.contains("exclusions empty the line"), "{error}");
    }

    #[test]
    fn kind_incoherent_is_named_error() {
        let yaml = mutated(
            "    kind: LINE\n    printed_sign: \"+\"\n",
            "    kind: LINE\n    printed_sign: \"+\"\n    formula: [\"+RA\"]\n",
        );
        let error = parse_statement_model(&yaml).expect_err("LINE avec formule refusée");
        assert!(error.0.contains("LINE must not carry a formula"), "{error}");
    }

    #[test]
    fn invalid_yaml_is_named_error_not_panic() {
        let error = parse_statement_model("lines: [").expect_err("yaml invalide refusé");
        assert!(error.0.contains("yaml parse failed"), "{error}");
        let error = load_statement_model(Path::new("/nonexistent/model.yaml"))
            .expect_err("fichier absent refusé");
        assert!(error.0.contains("cannot read statement model"), "{error}");
    }

    const CASH_FLOW: &str = r#"
schema_version: 1
model: cash_flow_test
framework: "Cadre fictif"
source: "Source fictive"
verified: false
validation: expert-comptable
treasury:
  actif: { prefixes: ["52"] }
  passif: { prefixes: ["56"] }
  opening_ref: "TREO"
  closing_ref: "TREC"
lines:
  - ref: TREO
    label: Ouverture
    kind: OPENING_BALANCE
  - ref: RES
    label: Résultat
    kind: LINE
    accounts:
      prefixes: ["6", "7"]
  - ref: ZA
    label: Bloc
    kind: SUBTOTAL
    formula: ["-RES"]
  - ref: TREC
    label: Clôture
    kind: CLOSING_BALANCE
"#;

    #[test]
    fn treasury_model_parses_and_absent_treasury_is_tolerated() {
        let model = parse_statement_model(CASH_FLOW).expect("modèle flux valide");
        let treasury = model.treasury.as_ref().expect("bloc treasury");
        assert_eq!(treasury.opening_ref, "TREO");
        assert_eq!(treasury.closing_ref, "TREC");
        assert!(treasury.actif.covers("521"));
        // Les modèles existants, sans treasury, restent valides.
        let plain = parse_statement_model(VALID).expect("modèle sans treasury");
        assert!(plain.treasury.is_none());
    }

    #[test]
    fn opening_balance_with_accounts_or_formula_is_named_error() {
        let yaml = CASH_FLOW.replace(
            "    kind: OPENING_BALANCE\n",
            "    kind: OPENING_BALANCE\n    accounts:\n      prefixes: [\"52\"]\n",
        );
        assert_ne!(yaml, CASH_FLOW);
        let error = parse_statement_model(&yaml).expect_err("comptes refusés");
        assert!(
            error.0.contains("OPENING_BALANCE must not carry accounts"),
            "{error}"
        );
        let yaml = CASH_FLOW.replace(
            "    kind: CLOSING_BALANCE\n",
            "    kind: CLOSING_BALANCE\n    formula: [\"+ZA\"]\n",
        );
        let error = parse_statement_model(&yaml).expect_err("formule refusée");
        assert!(
            error.0.contains("CLOSING_BALANCE must not carry a formula"),
            "{error}"
        );
    }

    #[test]
    fn closing_balance_must_be_unique_and_designated() {
        let yaml = CASH_FLOW
            .replace("ref: TREO", "ref: TREX")
            .replace("kind: OPENING_BALANCE", "kind: CLOSING_BALANCE");
        let error = parse_statement_model(&yaml).expect_err("deux clôtures refusées");
        assert!(error.0.contains("more than one CLOSING_BALANCE"), "{error}");
        let yaml = CASH_FLOW.replace("opening_ref: \"TREO\"", "opening_ref: \"ZA\"");
        let error = parse_statement_model(&yaml).expect_err("ref mal désignée refusée");
        assert!(error.0.contains("treasury.opening_ref ZA"), "{error}");
        // Ligne de solde sans bloc treasury : refusée nommément.
        let yaml = CASH_FLOW.replace(
            "treasury:\n  actif: { prefixes: [\"52\"] }\n  passif: { prefixes: [\"56\"] }\n  opening_ref: \"TREO\"\n  closing_ref: \"TREC\"\n",
            "",
        );
        assert_ne!(yaml, CASH_FLOW);
        let error = parse_statement_model(&yaml).expect_err("solde sans treasury refusé");
        assert!(error.0.contains("without a treasury block"), "{error}");
    }

    #[test]
    fn merged_models_still_parse_unchanged() {
        // Non-régression #217 : les deux modèles fusionnés se
        // chargent tels quels après l'extension additive.
        let income = parse_statement_model(include_str!(
            "../../../specs/syscohada_income_statement.yaml"
        ))
        .expect("compte de résultat inchangé");
        assert_eq!(income.lines.len(), 42);
        assert!(income.treasury.is_none());
        let balance =
            parse_statement_model(include_str!("../../../specs/syscohada_balance_sheet.yaml"))
                .expect("bilan inchangé");
        assert_eq!(balance.lines.len(), 58);
        assert!(balance.treasury.is_none());
        assert!(balance.lines.iter().all(|line| matches!(
            line.kind,
            StatementLineKind::Line | StatementLineKind::Subtotal
        )));
    }
}
