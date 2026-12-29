//! Notes annexes SYSCOHADA (#217) : les notes du système normal
//! dans l'ordre officiel, statuts explicites, cohérence avec le
//! bilan et le compte de résultat contrôlée.
//!
//! Décisions :
//! - Calculé, jamais figé : chaque appel relit les écritures
//!   POSTED. Aucune table, aucun instantané, aucune migration.
//!   Un exercice clos rend les mêmes chiffres, à l'octet près sur
//!   le CSV, avant et après la clôture.
//! - Le modèle est une donnée (specs/syscohada_notes_annexes.yaml) :
//!   numéros, intitulés, lignes, comptes, bases, signes, formules
//!   et rattachements vivent dans le YAML, aucun code de compte
//!   dans ce module, un test de garde le vérifie. Changer un
//!   préfixe dans le YAML change le résultat sans recompiler.
//! - Trois statuts, jamais une case vide : CALCULE quand au moins
//!   une ligne est non nulle, NEANT quand toutes les lignes sont
//!   à zéro (le mot Néant en toutes lettres, à l'écran et dans le
//!   CSV, jamais un blanc ni un zéro nu), A_COMPLETER pour les
//!   notes dont le contenu n'est pas porté par l'application
//!   (méthodes, effectifs, engagements, événements postérieurs,
//!   filiales) avec le libellé À compléter par le cabinet et
//!   aucun texte inventé.
//! - Bases de calcul déclarées par ligne : solde d'ouverture
//!   (à-nouveaux de la période remplaçant les soldes antérieurs,
//!   comme au bilan), mouvements de la période hors à-nouveaux,
//!   solde de clôture (ouverture plus mouvements), ou formule
//!   sur des lignes antérieures de la même note. Signe déclaré
//!   par ligne, débit - crédit ou crédit - débit, pour que les
//!   lignes rattachées égalent leur poste d'état.
//! - Cohérence contrôlée, jamais supposée : une ligne restates
//!   doit égaler exactement le poste de bilan ou de compte de
//!   résultat visé, sinon NOTE_DIVERGENCE nomme la note, la ref
//!   et les deux montants. Rien n'est corrigé en silence.
//! - Couverture du plan : une ligne dont aucun compte postable
//!   du plan n'est couvert est nommée par
//!   LINES_WITHOUT_POSTABLE_ACCOUNT, ligne et comptes manquants,
//!   car un zéro peut vouloir dire compte absent du plan.
//! - Régime SMT : avertissement nommé, état calculé quand même.
//! - Rien n'est validé par un expert : modèle non vérifié,
//!   mention affichée sur l'écran et dans le JSON.

use crate::balance_sheet::{balance_sheet_model, compute_balance_sheet, load_catalog};
use crate::cash_flow::{
    accounting_regime, checked_add, csv_escape, fiscal_year_json, load_buckets, model_json,
    opening_date_control, opening_result_control, resolve_period, smt_control, ComputeError,
    LedgerBuckets, ReportQuery, DISCLAIMER,
};
use crate::income_statement::{compute_statement, CatalogAccount, LedgerLine, StatementControl};
use crate::statements::{parse_statement_model, StatementAccounts, StatementModel};
use crate::{authenticate, require_tenant_path, ApiError, ApiScope, AppState};
use axum::{
    extract::{Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;

pub(crate) const NOTES_ANNEXES_YAML: &str =
    include_str!("../../../specs/syscohada_notes_annexes.yaml");

fn notes_model() -> Result<NotesModel, ApiError> {
    static MODEL: OnceLock<Result<NotesModel, String>> = OnceLock::new();
    match MODEL.get_or_init(|| {
        let balance =
            parse_statement_model(include_str!("../../../specs/syscohada_balance_sheet.yaml"))
                .map_err(|error| error.to_string())?;
        let income = parse_statement_model(include_str!(
            "../../../specs/syscohada_income_statement.yaml"
        ))
        .map_err(|error| error.to_string())?;
        parse_notes_model(NOTES_ANNEXES_YAML, &balance, &income).map_err(|error| error.to_string())
    }) {
        Ok(model) => Ok(model.clone()),
        Err(message) => Err(ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "statement model invalid",
        )
        .with_detail(json!({
            "code": "statement_model_invalid",
            "detail": message,
        }))),
    }
}

// ---------------------------------------------------------------------------
// Modèle des notes : chargement et validation nommée
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub(crate) enum NoteKind {
    Table,
    Texte,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub(crate) enum RowBasis {
    OpeningBalance,
    /// Soldes débiteurs d'ouverture seulement, routage par le
    /// sens du solde comme au bilan.
    OpeningDebitBalance,
    Movement,
    ClosingBalance,
    /// Soldes débiteurs de clôture seulement, en positif.
    ClosingDebitBalance,
    /// Soldes créditeurs de clôture seulement, en positif.
    ClosingCreditBalance,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub(crate) enum RowSign {
    DebitCredit,
    CreditDebit,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NoteRestates {
    pub statement: String,
    #[serde(rename = "ref")]
    pub reference: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NoteRow {
    #[serde(rename = "ref")]
    pub reference: String,
    pub label: String,
    #[serde(default)]
    pub basis: Option<RowBasis>,
    #[serde(default)]
    pub sign: Option<RowSign>,
    #[serde(default)]
    pub accounts: Option<StatementAccounts>,
    #[serde(default)]
    pub formula: Option<Vec<String>>,
    #[serde(default)]
    pub restates: Option<NoteRestates>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Note {
    pub numero: u32,
    pub titre: String,
    pub kind: NoteKind,
    #[serde(default)]
    pub deviation: Option<String>,
    #[serde(default)]
    pub rows: Vec<NoteRow>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NotesModel {
    pub schema_version: u32,
    pub model: String,
    pub framework: String,
    pub source: String,
    pub verified: bool,
    pub validation: String,
    pub notes: Vec<Note>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NotesModelError(pub String);

impl std::fmt::Display for NotesModelError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "notes model invalid: {}", self.0)
    }
}

impl std::error::Error for NotesModelError {}

fn invalid(message: impl Into<String>) -> NotesModelError {
    NotesModelError(message.into())
}

/// Parse et valide le modèle des notes contre les modèles de
/// bilan et de compte de résultat pour les rattachements.
/// Numérotation continue de un à N sans trou ni doublon, refs
/// uniques dans une note, formules vers des refs antérieures de
/// la même note, kind cohérent avec la présence de lignes :
/// toute violation est une erreur nommée, jamais une panique.
pub(crate) fn parse_notes_model(
    yaml: &str,
    balance_sheet: &StatementModel,
    income_statement: &StatementModel,
) -> Result<NotesModel, NotesModelError> {
    let model: NotesModel = serde_yaml::from_str(yaml)
        .map_err(|error| invalid(format!("yaml parse failed: {error}")))?;
    if model.schema_version != 1 {
        return Err(invalid(format!(
            "unsupported schema_version {}",
            model.schema_version
        )));
    }
    if model.notes.is_empty() {
        return Err(invalid("model has no notes"));
    }
    for (index, note) in model.notes.iter().enumerate() {
        let expected = u32::try_from(index + 1).unwrap_or(u32::MAX);
        if note.numero != expected {
            return Err(invalid(format!(
                "note numbering is not continuous: expected {expected}, found {}",
                note.numero
            )));
        }
        if note.titre.trim().is_empty() {
            return Err(invalid(format!("note {}: empty titre", note.numero)));
        }
        match note.kind {
            NoteKind::Texte => {
                if !note.rows.is_empty() {
                    return Err(invalid(format!(
                        "note {}: TEXTE must not carry accounting rows",
                        note.numero
                    )));
                }
            }
            NoteKind::Table => {
                if note.rows.is_empty() {
                    return Err(invalid(format!(
                        "note {}: TABLE must carry at least one row",
                        note.numero
                    )));
                }
            }
        }
        let mut seen: HashSet<&str> = HashSet::new();
        for row in &note.rows {
            let reference = row.reference.as_str();
            if reference.trim().is_empty() {
                return Err(invalid(format!("note {}: row with empty ref", note.numero)));
            }
            if !seen.insert(reference) {
                return Err(invalid(format!(
                    "note {}: duplicate ref {reference}",
                    note.numero
                )));
            }
            if row.label.trim().is_empty() {
                return Err(invalid(format!(
                    "note {} row {reference}: empty label",
                    note.numero
                )));
            }
            match (&row.accounts, &row.formula) {
                (Some(accounts), None) => {
                    if accounts.is_empty() {
                        return Err(invalid(format!(
                            "note {} row {reference}: accounts without codes nor prefixes",
                            note.numero
                        )));
                    }
                    for pattern in accounts
                        .codes
                        .iter()
                        .chain(accounts.prefixes.iter())
                        .chain(accounts.exclude_codes.iter())
                        .chain(accounts.exclude_prefixes.iter())
                    {
                        if pattern.is_empty() || !pattern.bytes().all(|byte| byte.is_ascii_digit())
                        {
                            return Err(invalid(format!(
                                "note {} row {reference}: invalid account pattern",
                                note.numero
                            )));
                        }
                    }
                }
                (None, Some(formula)) => {
                    if formula.is_empty() {
                        return Err(invalid(format!(
                            "note {} row {reference}: empty formula",
                            note.numero
                        )));
                    }
                    let mut terms: HashSet<&str> = HashSet::new();
                    for term in formula {
                        let Some(target) =
                            term.strip_prefix('+').or_else(|| term.strip_prefix('-'))
                        else {
                            return Err(invalid(format!(
                                "note {} row {reference}: formula term must start with + or -",
                                note.numero
                            )));
                        };
                        if !seen.contains(target) || target == reference {
                            return Err(invalid(format!(
                                "note {} row {reference}: formula references unknown or later ref {target}",
                                note.numero
                            )));
                        }
                        if !terms.insert(target) {
                            return Err(invalid(format!(
                                "note {} row {reference}: formula references {target} twice",
                                note.numero
                            )));
                        }
                    }
                }
                (Some(_), Some(_)) => {
                    return Err(invalid(format!(
                        "note {} row {reference}: accounts and formula are mutually exclusive",
                        note.numero
                    )));
                }
                (None, None) => {
                    return Err(invalid(format!(
                        "note {} row {reference}: neither accounts nor formula",
                        note.numero
                    )));
                }
            }
            if let Some(restates) = &row.restates {
                let target_model = match restates.statement.as_str() {
                    "balance_sheet" => balance_sheet,
                    "income_statement" => income_statement,
                    other => {
                        return Err(invalid(format!(
                            "note {} row {reference}: unknown restates statement {other}",
                            note.numero
                        )));
                    }
                };
                if target_model.line(&restates.reference).is_none() {
                    return Err(invalid(format!(
                        "note {} row {reference}: restates references unknown ref {}",
                        note.numero, restates.reference
                    )));
                }
            }
        }
    }
    Ok(model)
}

// ---------------------------------------------------------------------------
// Calcul pur : modèle + plan + seaux + montants des états -> notes
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NoteStatus {
    Calcule,
    Neant,
    ACompleter,
}

impl NoteStatus {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Calcule => "CALCULE",
            Self::Neant => "NEANT",
            Self::ACompleter => "A_COMPLETER",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ComputedNoteRow {
    pub amount_xof: i64,
    pub accounts: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ComputedNote {
    pub status: NoteStatus,
    pub rows: Vec<ComputedNoteRow>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NoteDivergence {
    pub numero: u32,
    pub row_ref: String,
    pub statement: String,
    pub statement_ref: String,
    pub note_amount_xof: i64,
    pub statement_amount_xof: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ComputedNotes {
    pub notes: Vec<ComputedNote>,
    pub divergences: Vec<NoteDivergence>,
    /// Lignes sans compte postable, au format note:ref, avec les
    /// motifs de comptes déclarés par la ligne.
    pub lines_without_postable: Vec<(String, Vec<String>)>,
    pub notes_a_completer: Vec<u32>,
}

/// Montants des postes des deux états, par ref, pour les
/// contrôles restates. Fournis par l'appelant depuis les modules
/// bilan et compte de résultat, jamais recalculés ici.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct StatementAmounts {
    pub balance_sheet: BTreeMap<String, i64>,
    pub income_statement: BTreeMap<String, i64>,
}

fn sum_accounts(
    accounts: &StatementAccounts,
    balances: &BTreeMap<String, i64>,
    sign: RowSign,
    routed: Option<bool>,
) -> Result<i64, ComputeError> {
    let mut total = 0i64;
    for (code, amount) in balances {
        if !accounts.covers(code) {
            continue;
        }
        // Routage par le sens du solde, comme au bilan : une
        // banque débitrice n'est pas un crédit de trésorerie, un
        // client créditeur n'est pas une créance.
        let signed = match routed {
            Some(true) => {
                if *amount <= 0 {
                    continue;
                }
                *amount
            }
            Some(false) => {
                if *amount >= 0 {
                    continue;
                }
                amount.checked_neg().ok_or(ComputeError::Overflow)?
            }
            None => match sign {
                RowSign::DebitCredit => *amount,
                RowSign::CreditDebit => amount.checked_neg().ok_or(ComputeError::Overflow)?,
            },
        };
        total = checked_add(total, signed)?;
    }
    Ok(total)
}

/// Calcule les notes. Fonction pure testable à partir du modèle,
/// du plan, des seaux du grand livre et des montants des états.
pub(crate) fn compute_notes(
    model: &NotesModel,
    catalog: &[CatalogAccount],
    buckets: &LedgerBuckets,
    statement_amounts: &StatementAmounts,
) -> Result<ComputedNotes, ComputeError> {
    let opening = buckets.opening_balances();
    let closing = buckets.closing_balances()?;
    let mut computed_notes: Vec<ComputedNote> = Vec::with_capacity(model.notes.len());
    let mut divergences: Vec<NoteDivergence> = Vec::new();
    let mut lines_without_postable: Vec<(String, Vec<String>)> = Vec::new();
    let mut notes_a_completer: Vec<u32> = Vec::new();

    for note in &model.notes {
        if note.kind == NoteKind::Texte {
            notes_a_completer.push(note.numero);
            computed_notes.push(ComputedNote {
                status: NoteStatus::ACompleter,
                rows: Vec::new(),
            });
            continue;
        }
        let mut rows: Vec<ComputedNoteRow> = Vec::with_capacity(note.rows.len());
        let mut amounts: BTreeMap<String, i64> = BTreeMap::new();
        for row in &note.rows {
            let (amount, resolved) = if let Some(accounts) = &row.accounts {
                let basis = row.basis.unwrap_or(RowBasis::Movement);
                let sign = row.sign.unwrap_or(RowSign::DebitCredit);
                let (source, routed) = match basis {
                    RowBasis::OpeningBalance => (opening, None),
                    RowBasis::OpeningDebitBalance => (opening, Some(true)),
                    RowBasis::Movement => (&buckets.movements, None),
                    RowBasis::ClosingBalance => (&closing, None),
                    RowBasis::ClosingDebitBalance => (&closing, Some(true)),
                    RowBasis::ClosingCreditBalance => (&closing, Some(false)),
                };
                let amount = sum_accounts(accounts, source, sign, routed)?;
                let mut resolved: Vec<String> = Vec::new();
                let mut has_postable = false;
                for account in catalog {
                    if accounts.covers(&account.code) {
                        resolved.push(account.code.clone());
                        has_postable = has_postable || account.is_postable;
                    }
                }
                if !has_postable {
                    let mut patterns = accounts.codes.clone();
                    patterns.extend(accounts.prefixes.iter().cloned());
                    lines_without_postable
                        .push((format!("{}:{}", note.numero, row.reference), patterns));
                }
                (amount, resolved)
            } else if let Some(formula) = &row.formula {
                let mut total = 0i64;
                for term in formula {
                    let (sign, target) = match term.strip_prefix('-') {
                        Some(target) => (-1i64, target),
                        None => (1i64, term.strip_prefix('+').unwrap_or(term.as_str())),
                    };
                    let target_amount = amounts.get(target).copied().unwrap_or(0);
                    let signed = target_amount
                        .checked_mul(sign)
                        .ok_or(ComputeError::Overflow)?;
                    total = checked_add(total, signed)?;
                }
                (total, Vec::new())
            } else {
                (0, Vec::new())
            };
            if let Some(restates) = &row.restates {
                let statement_amount = match restates.statement.as_str() {
                    "balance_sheet" => statement_amounts
                        .balance_sheet
                        .get(&restates.reference)
                        .copied(),
                    _ => statement_amounts
                        .income_statement
                        .get(&restates.reference)
                        .copied(),
                };
                if let Some(statement_amount) = statement_amount {
                    if statement_amount != amount {
                        divergences.push(NoteDivergence {
                            numero: note.numero,
                            row_ref: row.reference.clone(),
                            statement: restates.statement.clone(),
                            statement_ref: restates.reference.clone(),
                            note_amount_xof: amount,
                            statement_amount_xof: statement_amount,
                        });
                    }
                }
            }
            amounts.insert(row.reference.clone(), amount);
            rows.push(ComputedNoteRow {
                amount_xof: amount,
                accounts: resolved,
            });
        }
        let status = if rows.iter().all(|row| row.amount_xof == 0) {
            NoteStatus::Neant
        } else {
            NoteStatus::Calcule
        };
        computed_notes.push(ComputedNote { status, rows });
    }

    Ok(ComputedNotes {
        notes: computed_notes,
        divergences,
        lines_without_postable,
        notes_a_completer,
    })
}

// ---------------------------------------------------------------------------
// Routes
// ---------------------------------------------------------------------------

struct ReportData {
    json: Value,
    csv: String,
    from: String,
    to: String,
}

/// Calcul complet partagé par le JSON et le CSV. Accessible en
/// pub(crate) pour que la liasse produise le même document.
#[allow(dead_code)]
pub(crate) async fn compute_notes_report(
    state: &AppState,
    tenant_id: &str,
    query: &ReportQuery,
) -> Result<(Value, String, String, String), ApiError> {
    let report = compute_report(state, tenant_id, query).await?;
    Ok((report.json, report.csv, report.from, report.to))
}

async fn compute_report(
    state: &AppState,
    tenant_id: &str,
    query: &ReportQuery,
) -> Result<ReportData, ApiError> {
    let period = resolve_period(state, tenant_id, query).await?;
    let regime = accounting_regime(state, tenant_id).await?;
    let model = notes_model()?;
    let catalog = load_catalog(&state.pool).await?;
    let buckets = load_buckets(&state.pool, tenant_id, &period.from, &period.to).await?;

    // Montants des états pour les contrôles restates, calculés
    // par leurs modules sur les mêmes seaux.
    let closing_balances = buckets
        .closing_balances()
        .map_err(ComputeError::into_api_error)?;
    let result_xof = {
        let mut total = 0i64;
        for (code, amount) in &buckets.movements {
            if matches!(code.chars().next(), Some('6' | '7' | '8')) {
                total = total.checked_sub(*amount).ok_or_else(ApiError::internal)?;
            }
        }
        total
    };
    let balance_model = balance_sheet_model()?;
    let balance = compute_balance_sheet(&balance_model, &catalog, &closing_balances, result_xof)
        .map_err(|error| error.into_api_error())?;
    let income_model = parse_statement_model(include_str!(
        "../../../specs/syscohada_income_statement.yaml"
    ))
    .map_err(|error| {
        ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "statement model invalid")
            .with_detail(json!({ "code": "statement_model_invalid", "detail": error.to_string() }))
    })?;
    let income_ledger: Vec<LedgerLine> = buckets
        .movements
        .iter()
        .map(|(code, amount)| LedgerLine {
            account_code: code.clone(),
            debit: (*amount).max(0),
            credit: (-*amount).max(0),
            is_opening: false,
        })
        .collect();
    let income = compute_statement(&income_model, &catalog, &income_ledger).map_err(|error| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "income statement computation failed",
        )
        .with_detail(json!({ "code": "income_statement_computation_failed", "detail": format!("{error:?}") }))
    })?;
    let statement_amounts = StatementAmounts {
        balance_sheet: balance_model
            .lines
            .iter()
            .enumerate()
            .map(|(index, line)| (line.reference.clone(), balance.lines[index].net_xof))
            .collect(),
        income_statement: income_model
            .lines
            .iter()
            .enumerate()
            .map(|(index, line)| (line.reference.clone(), income.amounts[index]))
            .collect(),
    };

    let computed = compute_notes(&model, &catalog, &buckets, &statement_amounts)
        .map_err(ComputeError::into_api_error)?;

    let mut controls: Vec<StatementControl> = Vec::new();
    for divergence in &computed.divergences {
        controls.push(StatementControl {
            code: "NOTE_DIVERGENCE",
            severity: "warning",
            count: 1,
            amount_xof: Some(
                divergence
                    .note_amount_xof
                    .checked_sub(divergence.statement_amount_xof)
                    .ok_or_else(ApiError::internal)?,
            ),
            accounts: Vec::new(),
            refs: vec![
                format!("{}:{}", divergence.numero, divergence.row_ref),
                divergence.statement_ref.clone(),
            ],
            target_screen: Some("/etats/notes-annexes"),
            message: format!(
                "Note {} ligne {} : le montant de la note ({}) diffère du poste \
                 {} {} ({}) ; écart nommé, rien n'est corrigé en silence.",
                divergence.numero,
                divergence.row_ref,
                divergence.note_amount_xof,
                if divergence.statement == "balance_sheet" {
                    "de bilan"
                } else {
                    "de compte de résultat"
                },
                divergence.statement_ref,
                divergence.statement_amount_xof
            ),
        });
    }
    if !computed.notes_a_completer.is_empty() {
        let numeros: Vec<String> = computed
            .notes_a_completer
            .iter()
            .map(|numero| numero.to_string())
            .collect();
        controls.push(StatementControl {
            code: "NOTES_A_COMPLETER",
            severity: "info",
            count: numeros.len(),
            amount_xof: None,
            accounts: Vec::new(),
            refs: numeros.clone(),
            target_screen: Some("/etats/notes-annexes"),
            message: format!(
                "Notes à compléter par le cabinet, contenu non porté par \
                 l'application et aucun texte inventé : {}.",
                numeros.join(", ")
            ),
        });
    }
    if !computed.lines_without_postable.is_empty() {
        let refs: Vec<String> = computed
            .lines_without_postable
            .iter()
            .map(|(reference, _)| reference.clone())
            .collect();
        let mut patterns: Vec<String> = Vec::new();
        for (_, line_patterns) in &computed.lines_without_postable {
            for pattern in line_patterns {
                if !patterns.contains(pattern) {
                    patterns.push(pattern.clone());
                }
            }
        }
        let detail: Vec<String> = computed
            .lines_without_postable
            .iter()
            .map(|(reference, line_patterns)| format!("{reference} ({})", line_patterns.join(", ")))
            .collect();
        controls.push(StatementControl {
            code: "LINES_WITHOUT_POSTABLE_ACCOUNT",
            severity: "info",
            count: refs.len(),
            amount_xof: None,
            accounts: patterns,
            message: format!(
                "Lignes de notes qu'aucun compte postable du plan ne couvre \
                 aujourd'hui, ligne et comptes manquants : {}. Une note à zéro \
                 peut donc signifier compte absent du plan, pas aucun mouvement.",
                detail.join(" ; ")
            ),
            refs,
            target_screen: None,
        });
    }
    if let Some(control) = opening_result_control(&buckets) {
        controls.push(control);
    }
    if let Some(control) = opening_date_control(&buckets, &period.from) {
        controls.push(control);
    }
    if let Some(control) = smt_control(regime.as_deref()) {
        controls.push(control);
    }

    let mut notes_json = Vec::with_capacity(model.notes.len());
    let mut csv = String::from("note;titre;ref;libelle;montant_xof;statut\n");
    for (note, computed_note) in model.notes.iter().zip(computed.notes.iter()) {
        let rows_json: Vec<Value> = note
            .rows
            .iter()
            .zip(computed_note.rows.iter())
            .map(|(row, computed_row)| {
                json!({
                    "ref": row.reference,
                    "label": row.label,
                    "montant_xof": computed_row.amount_xof.to_string(),
                    "accounts": computed_row.accounts,
                    "restates": row.restates.as_ref().map(|restates| json!({
                        "statement": restates.statement,
                        "ref": restates.reference,
                    })),
                    "note": row.accounts.as_ref().and_then(|accounts| accounts.deviation.clone()),
                })
            })
            .collect();
        notes_json.push(json!({
            "numero": note.numero,
            "titre": note.titre,
            "statut": computed_note.status.as_str(),
            "rows": rows_json,
            "note": note.deviation,
        }));
        match computed_note.status {
            NoteStatus::Neant => {
                csv.push_str(&format!(
                    "{};{};;Néant;Néant;NEANT\n",
                    note.numero,
                    csv_escape(&note.titre)
                ));
            }
            NoteStatus::ACompleter => {
                csv.push_str(&format!(
                    "{};{};;À compléter par le cabinet;;A_COMPLETER\n",
                    note.numero,
                    csv_escape(&note.titre)
                ));
            }
            NoteStatus::Calcule => {
                for (row, computed_row) in note.rows.iter().zip(computed_note.rows.iter()) {
                    csv.push_str(&format!(
                        "{};{};{};{};{};CALCULE\n",
                        note.numero,
                        csv_escape(&note.titre),
                        csv_escape(&row.reference),
                        csv_escape(&row.label),
                        computed_row.amount_xof
                    ));
                }
            }
        }
    }

    // Le modèle JSON suit la même forme que les autres états.
    let model_value = model_json(&StatementModel {
        schema_version: model.schema_version,
        model: model.model.clone(),
        framework: model.framework.clone(),
        source: model.source.clone(),
        verified: model.verified,
        validation: model.validation.clone(),
        unassigned_into: None,
        treasury: None,
        lines: Vec::new(),
    });

    Ok(ReportData {
        json: json!({
            "tenant_id": tenant_id,
            "mode": period.mode,
            "period": { "from": period.from, "to": period.to },
            "fiscal_year": fiscal_year_json(&period),
            "notes": notes_json,
            "controls": controls.iter().map(StatementControl::to_json).collect::<Vec<_>>(),
            "disclaimer": DISCLAIMER,
            "model": model_value,
        }),
        csv,
        from: period.from.clone(),
        to: period.to.clone(),
    })
}

/// GET /tenants/{id}/reports/notes-annexes (scope read) : notes
/// de l'exercice ou de la période libre, dans l'ordre du modèle,
/// statuts et contrôles. Montants i64 XOF en chaîne.
pub(crate) async fn notes_annexes(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(tenant_id): Path<String>,
    Query(query): Query<ReportQuery>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    require_tenant_path(&principal, &tenant_id)?;
    Ok(Json(compute_report(&state, &tenant_id, &query).await?.json))
}

/// GET /tenants/{id}/reports/notes-annexes.csv (scope read) :
/// mêmes notes, mêmes statuts et montants que le JSON, Néant en
/// toutes lettres, séparateur point-virgule.
pub(crate) async fn notes_annexes_csv(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(tenant_id): Path<String>,
    Query(query): Query<ReportQuery>,
) -> Result<Response, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let report = compute_report(&state, &tenant_id, &query).await?;
    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8".to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!(
                    "attachment; filename=\"notes-annexes-{}-{}.csv\"",
                    report.from, report.to
                ),
            ),
        ],
        report.csv,
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog() -> Vec<CatalogAccount> {
        let raw: Value =
            serde_json::from_str(include_str!("../../../specs/syscohada_accounts.json"))
                .expect("catalogue JSON");
        raw["accounts"]
            .as_array()
            .expect("accounts")
            .iter()
            .map(|account| CatalogAccount {
                code: account["code"].as_str().expect("code").to_owned(),
                label: account["label"].as_str().expect("label").to_owned(),
                is_postable: account["is_postable"].as_bool().expect("is_postable"),
            })
            .collect()
    }

    fn balance_model() -> StatementModel {
        parse_statement_model(include_str!("../../../specs/syscohada_balance_sheet.yaml"))
            .expect("bilan")
    }

    fn income_model() -> StatementModel {
        parse_statement_model(include_str!(
            "../../../specs/syscohada_income_statement.yaml"
        ))
        .expect("compte de résultat")
    }

    fn model() -> NotesModel {
        parse_notes_model(NOTES_ANNEXES_YAML, &balance_model(), &income_model())
            .expect("modèle embarqué valide")
    }

    fn buckets(
        before: &[(&str, i64)],
        opening: &[(&str, i64)],
        movements: &[(&str, i64)],
    ) -> LedgerBuckets {
        let map = |pairs: &[(&str, i64)]| -> BTreeMap<String, i64> {
            let mut map: BTreeMap<String, i64> = BTreeMap::new();
            for (code, amount) in pairs {
                *map.entry(code.to_string()).or_insert(0) += *amount;
            }
            map
        };
        LedgerBuckets {
            before: map(before),
            opening: map(opening),
            movements: map(movements),
            has_opening: !opening.is_empty(),
            opening_date: (!opening.is_empty()).then(|| "2026-01-01".to_owned()),
        }
    }

    fn note(computed: &ComputedNotes, numero: u32) -> &ComputedNote {
        &computed.notes[(numero - 1) as usize]
    }

    fn row_amount(
        model: &NotesModel,
        computed: &ComputedNotes,
        numero: u32,
        reference: &str,
    ) -> i64 {
        let note_model = &model.notes[(numero - 1) as usize];
        let index = note_model
            .rows
            .iter()
            .position(|row| row.reference == reference)
            .expect("ligne de note");
        computed.notes[(numero - 1) as usize].rows[index].amount_xof
    }

    #[test]
    fn embedded_model_has_continuous_numbering_and_all_notes() {
        let model = model();
        assert_eq!(model.notes.len(), 36);
        assert!(!model.verified);
        for (index, note) in model.notes.iter().enumerate() {
            assert_eq!(note.numero, u32::try_from(index + 1).expect("numero"));
            match note.kind {
                NoteKind::Table => assert!(!note.rows.is_empty(), "note {}", note.numero),
                NoteKind::Texte => assert!(note.rows.is_empty(), "note {}", note.numero),
            }
        }
    }

    #[test]
    fn empty_ledger_neant_and_a_completer() {
        let model = model();
        let computed = compute_notes(
            &model,
            &catalog(),
            &LedgerBuckets::default(),
            &StatementAmounts::default(),
        )
        .expect("calcul");
        for (note_model, computed_note) in model.notes.iter().zip(computed.notes.iter()) {
            match note_model.kind {
                NoteKind::Table => {
                    assert_eq!(
                        computed_note.status,
                        NoteStatus::Neant,
                        "note {}",
                        note_model.numero
                    );
                    assert!(computed_note.rows.iter().all(|row| row.amount_xof == 0));
                }
                NoteKind::Texte => {
                    assert_eq!(computed_note.status, NoteStatus::ACompleter);
                    assert!(computed_note.rows.is_empty(), "aucun texte inventé");
                }
            }
        }
        assert_eq!(computed.notes_a_completer, [1, 2, 31, 34, 35, 36]);
        assert!(computed.divergences.is_empty());
        // Couverture : les lignes dont les comptes sont absents du
        // plan sont nommées avec leurs motifs.
        let refs: Vec<&str> = computed
            .lines_without_postable
            .iter()
            .map(|(reference, _)| reference.as_str())
            .collect();
        assert!(refs.contains(&"12:TRANSFERTS_FIN"), "{refs:?}");
        assert!(refs.contains(&"20:ESCOMPTE"), "{refs:?}");
        assert!(refs.contains(&"22:VAR_MATIERES"), "{refs:?}");
        let escompte = computed
            .lines_without_postable
            .iter()
            .find(|(reference, _)| reference == "20:ESCOMPTE")
            .expect("escompte nommé");
        assert_eq!(escompte.1, ["564", "565"]);
    }

    #[test]
    fn calculated_note_formula_and_restates() {
        let model = model();
        let buckets = buckets(
            &[],
            &[("241", 200_000), ("284", -50_000), ("101", -150_000)],
            &[
                ("241", 100_000),
                ("521", -100_000),
                ("681", 30_000),
                ("284", -30_000),
            ],
        );
        let mut amounts = StatementAmounts::default();
        amounts.balance_sheet.insert("AZ".to_owned(), 220_000);
        let computed = compute_notes(&model, &catalog(), &buckets, &amounts).expect("calcul");
        assert_eq!(note(&computed, 3).status, NoteStatus::Calcule);
        assert_eq!(row_amount(&model, &computed, 3, "OUV"), 200_000);
        assert_eq!(row_amount(&model, &computed, 3, "AUG"), 100_000);
        assert_eq!(row_amount(&model, &computed, 3, "CLOT"), 300_000);
        assert_eq!(row_amount(&model, &computed, 3, "AMORT"), 80_000);
        assert_eq!(row_amount(&model, &computed, 3, "NET"), 220_000);
        assert!(computed.divergences.is_empty(), "restates conforme");
        // Écart introduit : divergence nommée avec les deux montants.
        amounts.balance_sheet.insert("AZ".to_owned(), 219_000);
        let computed = compute_notes(&model, &catalog(), &buckets, &amounts).expect("calcul");
        assert_eq!(computed.divergences.len(), 1);
        let divergence = &computed.divergences[0];
        assert_eq!(divergence.numero, 3);
        assert_eq!(divergence.statement_ref, "AZ");
        assert_eq!(divergence.note_amount_xof, 220_000);
        assert_eq!(divergence.statement_amount_xof, 219_000);
    }

    #[test]
    fn movement_rows_match_income_statement_sign() {
        let model = model();
        let buckets = buckets(
            &[],
            &[],
            &[
                ("411", 118_000),
                ("702", -100_000),
                ("4431", -18_000),
                ("604", 40_000),
                ("401", -40_000),
            ],
        );
        let mut amounts = StatementAmounts::default();
        amounts.income_statement.insert("TB".to_owned(), 100_000);
        amounts.income_statement.insert("XB".to_owned(), 100_000);
        amounts.income_statement.insert("RE".to_owned(), -40_000);
        amounts.income_statement.insert("XI".to_owned(), 60_000);
        let computed = compute_notes(&model, &catalog(), &buckets, &amounts).expect("calcul");
        assert_eq!(
            row_amount(&model, &computed, 21, "VENTES_PRODUITS"),
            100_000
        );
        assert_eq!(row_amount(&model, &computed, 21, "CA"), 100_000);
        assert_eq!(row_amount(&model, &computed, 22, "AUTRES_ACHATS"), -40_000);
        assert_eq!(row_amount(&model, &computed, 14, "RESULTAT"), 60_000);
        assert!(
            computed.divergences.is_empty(),
            "{:?}",
            computed.divergences
        );
    }

    #[test]
    fn invalid_models_are_named_errors() {
        let balance = balance_model();
        let income = income_model();
        // Numérotation trouée.
        let yaml = NOTES_ANNEXES_YAML.replace("numero: 2", "numero: 9");
        let error = parse_notes_model(&yaml, &balance, &income).expect_err("trou refusé");
        assert!(error.0.contains("not continuous"), "{error}");
        // Ref dupliquée dans une note.
        let yaml = NOTES_ANNEXES_YAML.replace("ref: AUG", "ref: OUV");
        let error = parse_notes_model(&yaml, &balance, &income).expect_err("doublon refusé");
        assert!(error.0.contains("duplicate ref OUV"), "{error}");
        // Note TEXTE avec des lignes comptables.
        let yaml = r#"
schema_version: 1
model: notes_annexes
framework: "Cadre fictif"
source: "Source fictive"
verified: false
validation: expert-comptable
notes:
  - numero: 1
    titre: "Note fictive"
    kind: TEXTE
    rows:
      - ref: A
        label: "Ligne fictive"
        accounts:
          prefixes: ["52"]
"#;
        let error =
            parse_notes_model(yaml, &balance, &income).expect_err("texte avec lignes refusé");
        assert!(error.0.contains("TEXTE must not carry"), "{error}");
        // Rattachement inconnu.
        let yaml = NOTES_ANNEXES_YAML.replace("ref: \"AZ\"", "ref: \"ZZ\"");
        let error =
            parse_notes_model(&yaml, &balance, &income).expect_err("restates inconnu refusé");
        assert!(error.0.contains("unknown ref ZZ"), "{error}");
    }

    #[test]
    fn i64_limits_refused_cleanly() {
        let model = model();
        let error = compute_notes(
            &model,
            &catalog(),
            &buckets(&[], &[], &[("702", i64::MIN), ("704", -1)]),
            &StatementAmounts::default(),
        )
        .expect_err("dépassement refusé");
        assert_eq!(error, ComputeError::Overflow);
    }

    #[test]
    fn changing_yaml_prefix_changes_result_without_code_change() {
        let yaml = NOTES_ANNEXES_YAML.replace("prefixes: [\"61\"]", "prefixes: [\"62\"]");
        assert_ne!(yaml, NOTES_ANNEXES_YAML);
        let model = parse_notes_model(&yaml, &balance_model(), &income_model())
            .expect("modèle modifié valide");
        let computed = compute_notes(
            &model,
            &catalog(),
            &buckets(&[], &[], &[("621", 12_000), ("401", -12_000)]),
            &StatementAmounts::default(),
        )
        .expect("calcul");
        assert_eq!(row_amount(&model, &computed, 23, "TRANSPORTS"), -12_000);
    }

    #[test]
    fn no_account_code_in_production_code() {
        let source = include_str!("notes_annexes.rs");
        let production = source.split("#[cfg(test)]").next().expect("production");
        let mut in_string = false;
        let mut escaped = false;
        let mut run = 0usize;
        for character in production.chars() {
            if in_string && !escaped && character == '"' {
                in_string = false;
                run = 0;
                continue;
            }
            if !in_string && character == '"' {
                in_string = true;
                run = 0;
                continue;
            }
            escaped = in_string && character == '\\' && !escaped;
            if in_string && character.is_ascii_digit() {
                run += 1;
                assert!(
                    run < 3,
                    "code de compte suspect dans une chaîne de production"
                );
            } else if in_string {
                run = 0;
            }
        }
    }
}
