//! Exercice comptable (#203) : ouverture déclarée, reprise des
//! à-nouveaux importée et verrou d'exercice.
//!
//! Décisions (documentées aussi dans la PR) :
//! - Exercice déclaré (libellé, début, fin inclusives), long ou
//!   décalé accepté ; l'écran ne propose le 1er janvier–31 décembre
//!   de l'année courante que comme proposition. Un seul exercice
//!   `OPEN` par dossier, tout chevauchement avec un exercice
//!   existant (ouvert ou clos) refusé 409 en nommant le conflit.
//!   Contrôle applicatif sous le verrou tenant de #197
//!   (`fiscal_identity::lock_tenant_third_parties`, `UPDATE` sur la
//!   ligne tenant), aucune contrainte base de chevauchement.
//! - Dossier sans exercice déclaré : comportement inchangé, le
//!   verrou mensuel #196 reste seul maître. Migration additive,
//!   aucun exercice créé pour l'existant, aucune écriture
//!   historique invalidée.
//! - Sémantique du verrou de date : aucun exercice => autorisé ;
//!   date dans l'exercice ouvert => autorisé ; date dans un
//!   exercice clos => refusé 409 `fiscal_year_closed` ; exercice
//!   ouvert existant et date hors de ses bornes => refusé 409
//!   `entry_outside_fiscal_year` (exercice et date nommés) ;
//!   seuls des exercices clos et date hors de leurs bornes =>
//!   autorisé (l'exercice suivant n'est pas encore déclaré, les
//!   bornes closes restent verrouillées). Le verrou s'ajoute à
//!   #196, il ne le remplace pas.
//! - À-nouveaux importés, jamais calculés : une écriture sur le
//!   journal `OPENING`, une ligne par compte, débit ou crédit,
//!   équilibre exact exigé, écart exact nommé, aucune ligne
//!   d'équilibrage ni compte d'attente. Brouillon d'abord, puis
//!   comptabilisation explicite (scope hitl) après aperçu ; les
//!   règles de comptabilisation existantes s'appliquent. Aucun
//!   recalcul de TVA ni de retenues : les soldes déclarés, compte
//!   de TVA compris, sont repris tels quels.
//! - Un seul à-nouveau courant par exercice : le pointeur
//!   `fiscal_years.opening_entry_id` désigne le brouillon ou
//!   l'écriture POSTED non extournée. Un second import direct est
//!   refusé 409 en nommant l'écriture existante ; la correction
//!   passe par l'extourne, après laquelle un nouvel import est
//!   accepté et remplace le pointeur (l'ancienne écriture et son
//!   extourne restent au grand livre). Un brouillon compte : il se
//!   comptabilise, puis s'extourne si besoin.
//! - Clôture d'exercice : tous les mois intersectant les bornes
//!   doivent être clos (409 listant les mois ouverts, aucune
//!   clôture en masse). L'absence d'à-nouveaux comptabilisés est
//!   un avertissement à acquitter explicitement, pas un blocage.
//!   Réouverture scope settings, motif obligatoire, audit. La
//!   réouverture est refusée si un autre exercice est ouvert.

use crate::{
    authenticate, bad_request, fiscal_identity, insert_lines, load_lines, periods,
    require_tenant_path, valid_report_date, validate_accounts, validate_lines, write_audit,
    ApiError, ApiScope, AppState, CorrectionLine,
};
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::{Any, AnyPool, Row, Transaction};
use std::collections::{BTreeMap, HashMap};
use uuid::Uuid;

// ---------------------------------------------------------------------------
// Fonctions pures : bornes, chevauchement, mois, décision de date
// ---------------------------------------------------------------------------

/// Mois `YYYY-MM` intersectant `[start, end]` (bornes inclusives),
/// dans l'ordre. Dates invalides ou `start > end` : liste vide.
pub(crate) fn months_intersecting(start: &str, end: &str) -> Vec<String> {
    if !valid_report_date(start) || !valid_report_date(end) || start > end {
        return Vec::new();
    }
    let mut months = Vec::new();
    let mut cursor = start[0..7].to_owned();
    let last = &end[0..7];
    loop {
        months.push(cursor.clone());
        if cursor.as_str() >= last {
            break;
        }
        match periods::next_period(&cursor) {
            Some(next) => cursor = next,
            None => break,
        }
        if months.len() > 600 {
            break;
        }
    }
    months
}

/// Chevauchement de bornes inclusives (fonction pure testée).
pub(crate) fn bounds_overlap(a_start: &str, a_end: &str, b_start: &str, b_end: &str) -> bool {
    a_start <= b_end && b_start <= a_end
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FiscalYearBounds {
    pub id: String,
    pub label: String,
    pub start_date: String,
    pub end_date: String,
    pub status: String,
}

/// Décision du verrou de date (fonction pure testée, voir l'en-tête
/// du module pour la sémantique complète).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DateDecision {
    Allowed,
    InsideClosed(usize),
    OutsideOpen(usize),
}

pub(crate) fn decide_entry_date(years: &[FiscalYearBounds], date: &str) -> DateDecision {
    for (index, year) in years.iter().enumerate() {
        if year.status == "CLOSED"
            && year.start_date.as_str() <= date
            && date <= year.end_date.as_str()
        {
            return DateDecision::InsideClosed(index);
        }
    }
    if let Some((index, open)) = years
        .iter()
        .enumerate()
        .find(|(_, year)| year.status == "OPEN")
    {
        if date < open.start_date.as_str() || date > open.end_date.as_str() {
            return DateDecision::OutsideOpen(index);
        }
    }
    DateDecision::Allowed
}

fn date_refusal(year: &FiscalYearBounds, date: &str, closed: bool) -> ApiError {
    let (code, message) = if closed {
        (
            "fiscal_year_closed",
            format!(
                "fiscal_year_closed: l'exercice {} ({} au {}) est clôturé, écriture datée du {date} refusée",
                year.label, year.start_date, year.end_date
            ),
        )
    } else {
        (
            "entry_outside_fiscal_year",
            format!(
                "entry_outside_fiscal_year: écriture datée du {date} hors de l'exercice ouvert {} ({} au {})",
                year.label, year.start_date, year.end_date
            ),
        )
    };
    ApiError::new(StatusCode::CONFLICT, message).with_detail(json!({
        "code": code,
        "entry_date": date,
        "fiscal_year": {
            "id": year.id,
            "label": year.label,
            "start_date": year.start_date,
            "end_date": year.end_date,
            "status": year.status,
        },
    }))
}

/// Garde du verrou d'exercice dans une transaction d'écriture.
/// Date invalide : laissée aux validations existantes (comme #196).
pub(crate) async fn ensure_entry_date_allowed_tx(
    tx: &mut Transaction<'_, Any>,
    tenant_id: &str,
    date: &str,
) -> Result<(), ApiError> {
    if !valid_report_date(date) {
        return Ok(());
    }
    let rows = sqlx::query(
        "SELECT id, label, start_date, end_date, status FROM fiscal_years \
         WHERE tenant_id = $1 ORDER BY start_date",
    )
    .bind(tenant_id)
    .fetch_all(&mut **tx)
    .await?;
    let years: Vec<FiscalYearBounds> = rows
        .iter()
        .map(|row| {
            Ok(FiscalYearBounds {
                id: row.try_get("id")?,
                label: row.try_get("label")?,
                start_date: row.try_get("start_date")?,
                end_date: row.try_get("end_date")?,
                status: row.try_get("status")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;
    match decide_entry_date(&years, date) {
        DateDecision::Allowed => Ok(()),
        DateDecision::InsideClosed(index) => Err(date_refusal(&years[index], date, true)),
        DateDecision::OutsideOpen(index) => Err(date_refusal(&years[index], date, false)),
    }
}

/// Garde rapprochement : `value_date` de la ligne de relevé.
/// Ligne absente : la route répondra 404 comme avant.
pub(crate) async fn ensure_statement_line_date_allowed(
    tx: &mut Transaction<'_, Any>,
    tenant_id: &str,
    line_id: &str,
) -> Result<(), ApiError> {
    let value_date: Option<String> = sqlx::query_scalar(
        "SELECT value_date FROM statement_lines WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(line_id)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some(value_date) = value_date {
        ensure_entry_date_allowed_tx(tx, tenant_id, &value_date).await?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Import CSV des à-nouveaux : parseur strict, erreurs par ligne
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OpeningLine {
    pub line_no: usize,
    pub account_code: String,
    pub account_label: Option<String>,
    pub label: String,
    pub debit: i64,
    pub credit: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OpeningError {
    pub line_no: usize,
    pub code: &'static str,
    pub message: String,
}

impl OpeningError {
    fn to_json(&self) -> Value {
        json!({ "line": self.line_no, "code": self.code, "message": self.message })
    }
}

#[derive(Clone, Debug)]
pub(crate) struct OpeningPreview {
    pub lines: Vec<OpeningLine>,
    pub errors: Vec<OpeningError>,
    pub total_debit: i64,
    pub total_credit: i64,
}

impl OpeningPreview {
    /// Écart signé débit - crédit (exact, borné par les totaux i64).
    pub(crate) fn gap(&self) -> i64 {
        self.total_debit.saturating_sub(self.total_credit)
    }
    pub(crate) fn is_valid(&self) -> bool {
        self.errors.is_empty() && self.gap() == 0 && self.lines.len() >= 2
    }
    fn to_json(&self) -> Value {
        json!({
            "valid": self.is_valid(),
            "balanced": self.gap() == 0,
            "lines": self.lines.iter().map(|line| json!({
                "line": line.line_no,
                "account_code": line.account_code,
                "account_label": line.account_label,
                "label": line.label,
                "debit_xof": line.debit.to_string(),
                "credit_xof": line.credit.to_string(),
            })).collect::<Vec<_>>(),
            "errors": self.errors.iter().map(OpeningError::to_json).collect::<Vec<_>>(),
            "total_debit_xof": self.total_debit.to_string(),
            "total_credit_xof": self.total_credit.to_string(),
            "gap_xof": self.gap().to_string(),
            "gap_abs_xof": self.gap().unsigned_abs().to_string(),
        })
    }
}

/// Enregistrements CSV : champs et numéro de ligne de départ
/// (1-based). Guillemets doubles gérés (`""` = guillemet littéral,
/// séparateur et saut de ligne dans un champ quoté), CRLF accepté.
fn parse_csv_records(
    text: &str,
    delimiter: char,
) -> Result<Vec<(usize, Vec<String>)>, OpeningError> {
    let mut records = Vec::new();
    let mut fields: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut field_quoted = false;
    let mut line_no = 1usize;
    let mut record_start = 1usize;
    let mut chars = text.chars().peekable();
    let mut push_record = |fields: &mut Vec<String>, field: &mut String, start: usize| {
        fields.push(std::mem::take(field));
        records.push((start, std::mem::take(fields)));
    };
    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                if ch == '\n' {
                    line_no += 1;
                }
                field.push(ch);
            }
            continue;
        }
        match ch {
            '"' if field.is_empty() && !field_quoted => {
                in_quotes = true;
                field_quoted = true;
            }
            '"' => {
                return Err(OpeningError {
                    line_no: record_start,
                    code: "invalid_csv",
                    message: format!("ligne {record_start} : guillemet inattendu"),
                });
            }
            ch if ch == delimiter => {
                fields.push(std::mem::take(&mut field));
                field_quoted = false;
            }
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                push_record(&mut fields, &mut field, record_start);
                field_quoted = false;
                line_no += 1;
                record_start = line_no;
            }
            '\n' => {
                push_record(&mut fields, &mut field, record_start);
                field_quoted = false;
                line_no += 1;
                record_start = line_no;
            }
            _ => field.push(ch),
        }
    }
    if in_quotes {
        return Err(OpeningError {
            line_no: record_start,
            code: "invalid_csv",
            message: format!("ligne {record_start} : guillemet non fermé"),
        });
    }
    if !field.is_empty() || !fields.is_empty() || field_quoted {
        push_record(&mut fields, &mut field, record_start);
    }
    Ok(records)
}

fn normalize_header(value: &str) -> String {
    value
        .trim()
        .to_lowercase()
        .chars()
        .map(|ch| match ch {
            'é' | 'è' | 'ê' => 'e',
            'à' => 'a',
            _ => ch,
        })
        .collect()
}

/// Montant XOF strict : chiffres seuls, aucun espace ni séparateur
/// de milliers, pas de signe. Champ vide = absent (`None`).
fn parse_amount(raw: &str, line_no: usize, column: &str) -> Result<Option<i64>, OpeningError> {
    if raw.is_empty() {
        return Ok(None);
    }
    let error = |code: &'static str, message: String| OpeningError {
        line_no,
        code,
        message,
    };
    if raw.chars().any(char::is_whitespace) {
        return Err(error(
            "amount_whitespace",
            format!(
                "ligne {line_no} : montant {column} « {raw} » avec espaces ou séparateur de milliers refusé"
            ),
        ));
    }
    if let Some(rest) = raw.strip_prefix('-') {
        if !rest.is_empty() && rest.chars().all(|ch| ch.is_ascii_digit()) {
            return Err(error(
                "negative_amount",
                format!("ligne {line_no} : montant {column} négatif « {raw} » refusé"),
            ));
        }
    }
    if !raw.chars().all(|ch| ch.is_ascii_digit()) {
        return Err(error(
            "invalid_amount",
            format!(
                "ligne {line_no} : montant {column} « {raw} » invalide (entier XOF, chiffres seuls)"
            ),
        ));
    }
    let value: i64 = raw.parse().map_err(|_| {
        error(
            "amount_overflow",
            format!("ligne {line_no} : montant {column} « {raw} » hors limites i64"),
        )
    })?;
    if value == 0 {
        return Err(error(
            "zero_amount",
            format!("ligne {line_no} : montant {column} à zéro refusé"),
        ));
    }
    Ok(Some(value))
}

/// Analyse complète du CSV d'à-nouveaux contre le plan de comptes
/// (`code -> (libellé, imputable)`). Aucune écriture : l'aperçu et
/// la création partagent exactement cette analyse, donc aucun
/// import partiel n'est possible. Toutes les lignes refusées sont
/// rapportées avec leur numéro et le motif.
pub(crate) fn analyze_opening_csv(
    csv: &str,
    accounts: &HashMap<String, (String, bool)>,
) -> OpeningPreview {
    let mut preview = OpeningPreview {
        lines: Vec::new(),
        errors: Vec::new(),
        total_debit: 0,
        total_credit: 0,
    };
    let text = csv.strip_prefix('\u{feff}').unwrap_or(csv);
    if text.trim().is_empty() {
        preview.errors.push(OpeningError {
            line_no: 1,
            code: "empty_file",
            message: "fichier vide : en-tête compte;libelle;debit;credit attendu".to_owned(),
        });
        return preview;
    }
    // Séparateur détecté sur la première ligne non vide, hors guillemets.
    let header_line = text
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("");
    let count_outside_quotes = |needle: char| {
        let mut in_quotes = false;
        let mut count = 0usize;
        for ch in header_line.chars() {
            match ch {
                '"' => in_quotes = !in_quotes,
                ch if ch == needle && !in_quotes => count += 1,
                _ => {}
            }
        }
        count
    };
    let delimiter = if count_outside_quotes(';') >= count_outside_quotes(',')
        && count_outside_quotes(';') > 0
    {
        ';'
    } else if count_outside_quotes(',') > 0 {
        ','
    } else {
        preview.errors.push(OpeningError {
            line_no: 1,
            code: "invalid_header",
            message: "en-tête non reconnu : compte;libelle;debit;credit attendu".to_owned(),
        });
        return preview;
    };
    let records = match parse_csv_records(text, delimiter) {
        Ok(records) => records,
        Err(error) => {
            preview.errors.push(error);
            return preview;
        }
    };
    let mut records = records
        .into_iter()
        .filter(|(_, fields)| fields.iter().any(|field| !field.trim().is_empty()));
    let Some((header_no, header)) = records.next() else {
        preview.errors.push(OpeningError {
            line_no: 1,
            code: "empty_file",
            message: "fichier vide : en-tête compte;libelle;debit;credit attendu".to_owned(),
        });
        return preview;
    };
    // En-tête reconnu : les quatre colonnes, dans n'importe quel
    // ordre, aucune colonne en plus ni en double.
    let mut columns: HashMap<&'static str, usize> = HashMap::new();
    for (index, raw) in header.iter().enumerate() {
        let name = match normalize_header(raw).as_str() {
            "compte" => "compte",
            "libelle" => "libelle",
            "debit" => "debit",
            "credit" => "credit",
            _ => {
                preview.errors.push(OpeningError {
                    line_no: header_no,
                    code: "invalid_header",
                    message: format!(
                        "ligne {header_no} : colonne « {} » non reconnue (compte, libelle, debit, credit attendus)",
                        raw.trim()
                    ),
                });
                return preview;
            }
        };
        if columns.insert(name, index).is_some() {
            preview.errors.push(OpeningError {
                line_no: header_no,
                code: "invalid_header",
                message: format!("ligne {header_no} : colonne « {name} » en double"),
            });
            return preview;
        }
    }
    if columns.len() != 4 {
        preview.errors.push(OpeningError {
            line_no: header_no,
            code: "invalid_header",
            message: format!(
                "ligne {header_no} : en-tête incomplet, compte, libelle, debit et credit sont requis"
            ),
        });
        return preview;
    }
    let (col_account, col_label, col_debit, col_credit) = (
        columns["compte"],
        columns["libelle"],
        columns["debit"],
        columns["credit"],
    );
    let mut seen_accounts: HashMap<String, usize> = HashMap::new();
    let mut data_rows = 0usize;
    for (line_no, fields) in records {
        data_rows += 1;
        if fields.len() != 4 {
            preview.errors.push(OpeningError {
                line_no,
                code: "invalid_columns",
                message: format!(
                    "ligne {line_no} : {} colonne(s), 4 attendues (compte, libelle, debit, credit)",
                    fields.len()
                ),
            });
            continue;
        }
        let account_code = fields[col_account].trim().to_owned();
        let label = fields[col_label].trim().to_owned();
        let mut line_ok = true;
        if account_code.is_empty() {
            preview.errors.push(OpeningError {
                line_no,
                code: "missing_account",
                message: format!("ligne {line_no} : compte manquant"),
            });
            line_ok = false;
        } else if let Some(first) = seen_accounts.get(&account_code) {
            preview.errors.push(OpeningError {
                line_no,
                code: "duplicate_account",
                message: format!(
                    "ligne {line_no} : compte {account_code} déjà présent ligne {first} (une ligne par compte)"
                ),
            });
            line_ok = false;
        } else {
            seen_accounts.insert(account_code.clone(), line_no);
            match accounts.get(&account_code) {
                None => {
                    preview.errors.push(OpeningError {
                        line_no,
                        code: "unknown_account",
                        message: format!("ligne {line_no} : compte {account_code} inconnu"),
                    });
                    line_ok = false;
                }
                Some((_, false)) => {
                    preview.errors.push(OpeningError {
                        line_no,
                        code: "non_postable_account",
                        message: format!("ligne {line_no} : compte {account_code} non imputable"),
                    });
                    line_ok = false;
                }
                Some(_) => {}
            }
        }
        let debit = match parse_amount(&fields[col_debit], line_no, "débit") {
            Ok(value) => value,
            Err(error) => {
                preview.errors.push(error);
                line_ok = false;
                None
            }
        };
        let credit = match parse_amount(&fields[col_credit], line_no, "crédit") {
            Ok(value) => value,
            Err(error) => {
                preview.errors.push(error);
                line_ok = false;
                None
            }
        };
        let (debit, credit) = match (debit, credit) {
            (Some(_), Some(_)) => {
                preview.errors.push(OpeningError {
                    line_no,
                    code: "both_amounts",
                    message: format!(
                        "ligne {line_no} : débit et crédit renseignés, un seul montant par ligne"
                    ),
                });
                line_ok = false;
                (0, 0)
            }
            (None, None) => {
                // Si un montant présent était invalide, l'erreur est
                // déjà rapportée ; sinon les deux colonnes sont vides.
                if fields[col_debit].is_empty() && fields[col_credit].is_empty() {
                    preview.errors.push(OpeningError {
                        line_no,
                        code: "missing_amount",
                        message: format!("ligne {line_no} : aucun montant, débit ou crédit requis"),
                    });
                }
                line_ok = false;
                (0, 0)
            }
            (Some(debit), None) => (debit, 0),
            (None, Some(credit)) => (0, credit),
        };
        if !line_ok {
            continue;
        }
        match (
            preview.total_debit.checked_add(debit),
            preview.total_credit.checked_add(credit),
        ) {
            (Some(total_debit), Some(total_credit)) => {
                preview.total_debit = total_debit;
                preview.total_credit = total_credit;
            }
            _ => {
                preview.errors.push(OpeningError {
                    line_no,
                    code: "amount_overflow",
                    message: format!("ligne {line_no} : totaux hors limites i64"),
                });
                continue;
            }
        }
        let account_label = accounts.get(&account_code).map(|(label, _)| label.clone());
        preview.lines.push(OpeningLine {
            line_no,
            account_code,
            label: if label.is_empty() {
                account_label.clone().unwrap_or_default()
            } else {
                label
            },
            account_label,
            debit,
            credit,
        });
    }
    if data_rows < 2 {
        preview.errors.push(OpeningError {
            line_no: header_no,
            code: "too_few_lines",
            message: "au moins deux lignes de soldes sont requises".to_owned(),
        });
    }
    preview
}

// ---------------------------------------------------------------------------
// Lecture des exercices et de l'à-nouveau courant
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub(crate) struct FiscalYearRow {
    pub id: String,
    pub label: String,
    pub start_date: String,
    pub end_date: String,
    pub status: String,
    pub opening_entry_id: Option<String>,
    pub closed_at: Option<String>,
    pub closed_by: Option<String>,
    pub closed_note: Option<String>,
    pub reopened_at: Option<String>,
    pub reopened_by: Option<String>,
    pub reopen_note: Option<String>,
    pub created_at: String,
}

const FISCAL_YEAR_COLUMNS: &str = "id, label, start_date, end_date, status, opening_entry_id, \
    closed_at, closed_by, closed_note, reopened_at, reopened_by, reopen_note, created_at";

fn fiscal_year_from_row(row: &sqlx::any::AnyRow) -> Result<FiscalYearRow, ApiError> {
    Ok(FiscalYearRow {
        id: row.try_get("id")?,
        label: row.try_get("label")?,
        start_date: row.try_get("start_date")?,
        end_date: row.try_get("end_date")?,
        status: row.try_get("status")?,
        opening_entry_id: row.try_get("opening_entry_id")?,
        closed_at: row.try_get("closed_at")?,
        closed_by: row.try_get("closed_by")?,
        closed_note: row.try_get("closed_note")?,
        reopened_at: row.try_get("reopened_at")?,
        reopened_by: row.try_get("reopened_by")?,
        reopen_note: row.try_get("reopen_note")?,
        created_at: row.try_get("created_at")?,
    })
}

async fn list_fiscal_year_rows(
    pool: &AnyPool,
    tenant_id: &str,
) -> Result<Vec<FiscalYearRow>, ApiError> {
    let rows = sqlx::query(&format!(
        "SELECT {FISCAL_YEAR_COLUMNS} FROM fiscal_years \
         WHERE tenant_id = $1 ORDER BY start_date"
    ))
    .bind(tenant_id)
    .fetch_all(pool)
    .await?;
    rows.iter().map(fiscal_year_from_row).collect()
}

async fn fiscal_year_row(
    pool: &AnyPool,
    tenant_id: &str,
    fiscal_year_id: &str,
) -> Result<Option<FiscalYearRow>, ApiError> {
    let row = sqlx::query(&format!(
        "SELECT {FISCAL_YEAR_COLUMNS} FROM fiscal_years \
         WHERE tenant_id = $1 AND id = $2"
    ))
    .bind(tenant_id)
    .bind(fiscal_year_id)
    .fetch_optional(pool)
    .await?;
    row.as_ref().map(fiscal_year_from_row).transpose()
}

async fn fiscal_year_row_tx(
    tx: &mut Transaction<'_, Any>,
    tenant_id: &str,
    fiscal_year_id: &str,
) -> Result<Option<FiscalYearRow>, ApiError> {
    let row = sqlx::query(&format!(
        "SELECT {FISCAL_YEAR_COLUMNS} FROM fiscal_years \
         WHERE tenant_id = $1 AND id = $2"
    ))
    .bind(tenant_id)
    .bind(fiscal_year_id)
    .fetch_optional(&mut **tx)
    .await?;
    row.as_ref().map(fiscal_year_from_row).transpose()
}

/// À-nouveau courant : écriture pointée, brouillon ou POSTED, non
/// extournée. `None` si aucun import ou si l'écriture pointée a
/// été extournée (un nouvel import est alors accepté).
#[derive(Clone, Debug)]
pub(crate) struct OpeningEntry {
    pub id: String,
    pub status: String,
    pub entry_date: String,
    pub journal_code: String,
    pub total_xof: i64,
}

impl OpeningEntry {
    fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "status": self.status,
            "entry_date": self.entry_date,
            "journal_code": self.journal_code,
            "total_xof": self.total_xof.to_string(),
        })
    }
}

async fn current_opening_entry_tx(
    tx: &mut Transaction<'_, Any>,
    tenant_id: &str,
    year: &FiscalYearRow,
) -> Result<Option<OpeningEntry>, ApiError> {
    let Some(entry_id) = &year.opening_entry_id else {
        return Ok(None);
    };
    let row = sqlx::query(
        "SELECT e.id, e.status, e.entry_date, e.journal_code, \
                CAST(COALESCE((SELECT SUM(l.debit) FROM journal_lines l \
                               WHERE l.tenant_id = e.tenant_id AND l.entry_id = e.id), 0) AS BIGINT) AS total_xof \
         FROM journal_entries e \
         WHERE e.tenant_id = $1 AND e.id = $2 AND e.status IN ('DRAFT', 'POSTED') \
           AND NOT EXISTS (SELECT 1 FROM journal_entries r \
                           WHERE r.tenant_id = e.tenant_id AND r.reverses_entry_id = e.id)",
    )
    .bind(tenant_id)
    .bind(entry_id)
    .fetch_optional(&mut **tx)
    .await?;
    match row {
        Some(row) => Ok(Some(OpeningEntry {
            id: row.try_get("id")?,
            status: row.try_get("status")?,
            entry_date: row.try_get("entry_date")?,
            journal_code: row.try_get("journal_code")?,
            total_xof: row.try_get("total_xof")?,
        })),
        None => Ok(None),
    }
}

async fn current_opening_entry(
    pool: &AnyPool,
    tenant_id: &str,
    year: &FiscalYearRow,
) -> Result<Option<OpeningEntry>, ApiError> {
    let mut tx = pool.begin().await?;
    let opening = current_opening_entry_tx(&mut tx, tenant_id, year).await?;
    tx.rollback().await?;
    Ok(opening)
}

fn fiscal_year_json(year: &FiscalYearRow, opening: Option<&OpeningEntry>) -> Value {
    json!({
        "id": year.id,
        "label": year.label,
        "start_date": year.start_date,
        "end_date": year.end_date,
        "status": year.status,
        // « À-nouveaux présent » = à-nouveau courant comptabilisé
        // de cet exercice, pas un historique extourné.
        "opening_present": opening.is_some_and(|entry| entry.status == "POSTED"),
        "opening_entry": opening.map(OpeningEntry::to_json),
        "closed_at": year.closed_at,
        "closed_by": year.closed_by,
        "closed_note": year.closed_note,
        "reopened_at": year.reopened_at,
        "reopened_by": year.reopened_by,
        "reopen_note": year.reopen_note,
        "created_at": year.created_at,
    })
}

fn fiscal_year_not_found() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "fiscal year not found")
        .with_detail(json!({ "code": "fiscal_year_not_found" }))
}

/// `GET /tenants/{id}/fiscal-years` (scope read) : exercices du
/// dossier, exercice ouvert courant (ou `null`), à-nouveau présent.
pub(crate) async fn list_fiscal_years(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(tenant_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let years = list_fiscal_year_rows(&state.pool, &tenant_id).await?;
    let mut rendered = Vec::with_capacity(years.len());
    let mut open_year = Value::Null;
    for year in &years {
        let opening = current_opening_entry(&state.pool, &tenant_id, year).await?;
        let value = fiscal_year_json(year, opening.as_ref());
        if year.status == "OPEN" {
            open_year = value.clone();
        }
        rendered.push(value);
    }
    Ok(Json(json!({
        "tenant_id": tenant_id,
        "fiscal_years": rendered,
        "open_fiscal_year": open_year,
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct OpenFiscalYearRequest {
    label: String,
    start_date: String,
    end_date: String,
}

/// `POST /tenants/{id}/fiscal-years` (scope settings, audit
/// `FISCAL_YEAR_OPENED`) : déclare et ouvre un exercice. Refus
/// 409 nommé si un exercice est déjà ouvert ou si les bornes
/// chevauchent un exercice existant.
pub(crate) async fn open_fiscal_year(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(tenant_id): Path<String>,
    Json(request): Json<OpenFiscalYearRequest>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Settings).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let label = request.label.trim().to_owned();
    if label.is_empty() || label.chars().count() > 120 {
        return Err(bad_request("label is required (120 characters maximum)"));
    }
    if !valid_report_date(&request.start_date) || !valid_report_date(&request.end_date) {
        return Err(bad_request(
            "invalid start_date/end_date: expected YYYY-MM-DD",
        ));
    }
    if request.start_date >= request.end_date {
        return Err(bad_request("start_date must be before end_date"));
    }
    let mut tx = state.pool.begin().await?;
    // Verrou tenant #197 : deux ouvertures concurrentes se
    // sérialisent, la seconde relit l'exercice de la première.
    fiscal_identity::lock_tenant_third_parties(&mut tx, &tenant_id).await?;
    let rows = sqlx::query(&format!(
        "SELECT {FISCAL_YEAR_COLUMNS} FROM fiscal_years \
         WHERE tenant_id = $1 ORDER BY start_date"
    ))
    .bind(&tenant_id)
    .fetch_all(&mut *tx)
    .await?;
    let existing: Vec<FiscalYearRow> = rows
        .iter()
        .map(fiscal_year_from_row)
        .collect::<Result<_, _>>()?;
    if let Some(open) = existing.iter().find(|year| year.status == "OPEN") {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            format!(
                "fiscal_year_already_open: l'exercice {} ({} au {}) est déjà ouvert",
                open.label, open.start_date, open.end_date
            ),
        )
        .with_detail(json!({
            "code": "fiscal_year_already_open",
            "fiscal_year": fiscal_year_json(open, None),
        })));
    }
    if let Some(conflict) = existing.iter().find(|year| {
        bounds_overlap(
            &request.start_date,
            &request.end_date,
            &year.start_date,
            &year.end_date,
        )
    }) {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            format!(
                "fiscal_year_overlap: les bornes {} au {} chevauchent l'exercice {} ({} au {}, {})",
                request.start_date,
                request.end_date,
                conflict.label,
                conflict.start_date,
                conflict.end_date,
                conflict.status
            ),
        )
        .with_detail(json!({
            "code": "fiscal_year_overlap",
            "fiscal_year": fiscal_year_json(conflict, None),
        })));
    }
    let id = Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO fiscal_years \
         (id, tenant_id, label, start_date, end_date, status, created_at) \
         VALUES ($1, $2, $3, $4, $5, 'OPEN', CAST(CURRENT_TIMESTAMP AS TEXT))",
    )
    .bind(&id)
    .bind(&tenant_id)
    .bind(&label)
    .bind(&request.start_date)
    .bind(&request.end_date)
    .execute(&mut *tx)
    .await?;
    write_audit(
        &mut tx,
        &principal,
        "FISCAL_YEAR_OPENED",
        "FISCAL_YEAR",
        &id,
        json!({
            "label": label,
            "start_date": request.start_date,
            "end_date": request.end_date,
        }),
    )
    .await?;
    tx.commit().await?;
    let year = fiscal_year_row(&state.pool, &tenant_id, &id)
        .await?
        .ok_or_else(ApiError::internal)?;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "tenant_id": tenant_id,
            "fiscal_year": fiscal_year_json(&year, None),
        })),
    ))
}

// ---------------------------------------------------------------------------
// Contrôles, clôture, réouverture
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub(crate) struct FiscalYearControl {
    pub code: &'static str,
    pub severity: &'static str,
    pub count: i64,
    pub screen: &'static str,
    pub items: Vec<String>,
    pub requires_acknowledgement: bool,
}

impl FiscalYearControl {
    fn to_json(&self) -> Value {
        json!({
            "code": self.code,
            "severity": self.severity,
            "count": self.count,
            "screen": self.screen,
            "items": self.items,
            "requires_acknowledgement": self.requires_acknowledgement,
        })
    }
}

/// Mois ouverts intersectant l'exercice (absent de
/// `accounting_periods` = ouvert, sémantique #196), dans une
/// transaction pour la relecture de clôture.
async fn open_months_tx(
    tx: &mut Transaction<'_, Any>,
    tenant_id: &str,
    year: &FiscalYearRow,
) -> Result<Vec<String>, ApiError> {
    let months = months_intersecting(&year.start_date, &year.end_date);
    let closed: Vec<String> = sqlx::query_scalar(
        "SELECT period_key FROM accounting_periods \
         WHERE tenant_id = $1 AND status = 'CLOSED'",
    )
    .bind(tenant_id)
    .fetch_all(&mut **tx)
    .await?;
    Ok(months
        .into_iter()
        .filter(|month| !closed.contains(month))
        .collect())
}

async fn compute_controls(
    pool: &AnyPool,
    tenant_id: &str,
    year: &FiscalYearRow,
) -> Result<Vec<FiscalYearControl>, ApiError> {
    let mut tx = pool.begin().await?;
    let open_months = open_months_tx(&mut tx, tenant_id, year).await?;
    let opening = current_opening_entry_tx(&mut tx, tenant_id, year).await?;
    tx.rollback().await?;
    let unposted_items: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM journal_entries \
         WHERE tenant_id = $1 AND status IN ('DRAFT', 'PENDING_HITL') \
           AND entry_date >= $2 AND entry_date <= $3 \
         ORDER BY entry_date, id",
    )
    .bind(tenant_id)
    .bind(&year.start_date)
    .bind(&year.end_date)
    .fetch_all(pool)
    .await?;
    let unmatched_items: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM statement_lines \
         WHERE tenant_id = $1 AND match_status IN ('UNMATCHED', 'SUGGESTED') \
           AND value_date >= $2 AND value_date <= $3 \
         ORDER BY value_date, id",
    )
    .bind(tenant_id)
    .bind(&year.start_date)
    .bind(&year.end_date)
    .fetch_all(pool)
    .await?;
    let count = |items: &[String]| i64::try_from(items.len()).unwrap_or(i64::MAX);
    let opening_posted = opening
        .as_ref()
        .is_some_and(|entry| entry.status == "POSTED");
    Ok(vec![
        FiscalYearControl {
            code: "OPEN_MONTHS",
            severity: "BLOCKING",
            count: count(&open_months),
            screen: "cloture",
            items: open_months,
            requires_acknowledgement: false,
        },
        FiscalYearControl {
            code: "NO_OPENING_ENTRY",
            severity: "WARNING",
            count: i64::from(!opening_posted),
            screen: "exercice",
            items: opening
                .filter(|entry| entry.status != "POSTED")
                .map(|entry| entry.id)
                .into_iter()
                .collect(),
            requires_acknowledgement: true,
        },
        FiscalYearControl {
            code: "UNPOSTED_ENTRIES",
            severity: "WARNING",
            count: count(&unposted_items),
            screen: "ledger",
            items: unposted_items,
            requires_acknowledgement: false,
        },
        FiscalYearControl {
            code: "UNMATCHED_STATEMENT_LINES",
            severity: "WARNING",
            count: count(&unmatched_items),
            screen: "reconciliation",
            items: unmatched_items,
            requires_acknowledgement: false,
        },
    ])
}

/// `GET /tenants/{id}/fiscal-years/{fy}/controls` (scope read).
pub(crate) async fn fiscal_year_controls(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, fiscal_year_id)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let year = fiscal_year_row(&state.pool, &tenant_id, &fiscal_year_id)
        .await?
        .ok_or_else(fiscal_year_not_found)?;
    let opening = current_opening_entry(&state.pool, &tenant_id, &year).await?;
    let controls = compute_controls(&state.pool, &tenant_id, &year).await?;
    let can_close = year.status == "OPEN"
        && !controls
            .iter()
            .any(|control| control.severity == "BLOCKING" && control.count > 0);
    Ok(Json(json!({
        "tenant_id": tenant_id,
        "fiscal_year": fiscal_year_json(&year, opening.as_ref()),
        "can_close": can_close,
        "controls": controls.iter().map(FiscalYearControl::to_json).collect::<Vec<_>>(),
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CloseFiscalYearRequest {
    #[serde(default)]
    acknowledged_warnings: Vec<String>,
    #[serde(default)]
    note: Option<String>,
}

/// `POST /tenants/{id}/fiscal-years/{fy}/close` (scope settings,
/// audit `FISCAL_YEAR_CLOSED`) : 409 listant les mois ouverts,
/// 400 si l'absence d'à-nouveaux n'est pas acquittée.
pub(crate) async fn close_fiscal_year(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, fiscal_year_id)): Path<(String, String)>,
    Json(request): Json<CloseFiscalYearRequest>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Settings).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let year = fiscal_year_row(&state.pool, &tenant_id, &fiscal_year_id)
        .await?
        .ok_or_else(fiscal_year_not_found)?;
    let controls = compute_controls(&state.pool, &tenant_id, &year).await?;
    let note = request
        .note
        .as_deref()
        .map(str::trim)
        .filter(|note| !note.is_empty())
        .map(str::to_owned);
    let mut tx = state.pool.begin().await?;
    fiscal_identity::lock_tenant_third_parties(&mut tx, &tenant_id).await?;
    // Relecture transactionnelle : statut, mois ouverts et
    // à-nouveau sont revérifiés sous verrou (un mois rouvert entre
    // l'aperçu des contrôles et la clôture bloque bien).
    let current = fiscal_year_row_tx(&mut tx, &tenant_id, &fiscal_year_id)
        .await?
        .ok_or_else(fiscal_year_not_found)?;
    if current.status == "CLOSED" {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            format!(
                "fiscal_year_already_closed: l'exercice {} est déjà clôturé",
                current.label
            ),
        )
        .with_detail(json!({
            "code": "fiscal_year_already_closed",
            "fiscal_year": fiscal_year_json(&current, None),
        })));
    }
    let open_months = open_months_tx(&mut tx, &tenant_id, &current).await?;
    if !open_months.is_empty() {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            format!(
                "fiscal_year_close_blocked: mois encore ouverts dans l'exercice {} : {}",
                current.label,
                open_months.join(", ")
            ),
        )
        .with_detail(json!({
            "code": "fiscal_year_close_blocked",
            "fiscal_year": fiscal_year_json(&current, None),
            "open_months": open_months,
        })));
    }
    let opening = current_opening_entry_tx(&mut tx, &tenant_id, &current).await?;
    let opening_posted = opening
        .as_ref()
        .is_some_and(|entry| entry.status == "POSTED");
    let mut acknowledged: Vec<&'static str> = Vec::new();
    if !opening_posted {
        if !request
            .acknowledged_warnings
            .iter()
            .any(|code| code == "NO_OPENING_ENTRY")
        {
            return Err(
                bad_request("warnings not acknowledged: NO_OPENING_ENTRY").with_detail(json!({
                    "code": "warnings_not_acknowledged",
                    "warnings": ["NO_OPENING_ENTRY"],
                })),
            );
        }
        acknowledged.push("NO_OPENING_ENTRY");
    }
    let warnings_json = serde_json::to_string(&acknowledged).map_err(|_| ApiError::internal())?;
    let updated = sqlx::query(
        "UPDATE fiscal_years SET status = 'CLOSED', \
         closed_at = CAST(CURRENT_TIMESTAMP AS TEXT), closed_by = $1, \
         closed_note = $2, closed_warnings_json = $3 \
         WHERE tenant_id = $4 AND id = $5 AND status = 'OPEN'",
    )
    .bind(&principal.actor_id)
    .bind(&note)
    .bind(&warnings_json)
    .bind(&tenant_id)
    .bind(&fiscal_year_id)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "fiscal_year_already_closed: exercice déjà clôturé",
        )
        .with_detail(json!({ "code": "fiscal_year_already_closed" })));
    }
    write_audit(
        &mut tx,
        &principal,
        "FISCAL_YEAR_CLOSED",
        "FISCAL_YEAR",
        &fiscal_year_id,
        json!({
            "label": current.label,
            "start_date": current.start_date,
            "end_date": current.end_date,
            "note": note,
            "acknowledged_warnings": acknowledged,
            "controls": controls.iter().map(FiscalYearControl::to_json).collect::<Vec<_>>(),
        }),
    )
    .await?;
    tx.commit().await?;
    let year = fiscal_year_row(&state.pool, &tenant_id, &fiscal_year_id)
        .await?
        .ok_or_else(ApiError::internal)?;
    let opening = current_opening_entry(&state.pool, &tenant_id, &year).await?;
    Ok(Json(json!({
        "tenant_id": tenant_id,
        "fiscal_year": fiscal_year_json(&year, opening.as_ref()),
        "acknowledged_warnings": acknowledged,
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReopenFiscalYearRequest {
    note: Option<String>,
}

/// `POST /tenants/{id}/fiscal-years/{fy}/reopen` (scope settings,
/// motif obligatoire, audit `FISCAL_YEAR_REOPENED`). Refusé si un
/// autre exercice est ouvert (un seul OPEN par dossier).
pub(crate) async fn reopen_fiscal_year(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, fiscal_year_id)): Path<(String, String)>,
    Json(request): Json<ReopenFiscalYearRequest>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Settings).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let note = request
        .note
        .as_deref()
        .map(str::trim)
        .filter(|note| !note.is_empty())
        .ok_or_else(|| bad_request("reopen reason (note) is required"))?
        .to_owned();
    let mut tx = state.pool.begin().await?;
    fiscal_identity::lock_tenant_third_parties(&mut tx, &tenant_id).await?;
    let current = fiscal_year_row_tx(&mut tx, &tenant_id, &fiscal_year_id)
        .await?
        .ok_or_else(fiscal_year_not_found)?;
    if current.status != "CLOSED" {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            format!(
                "fiscal_year_not_closed: l'exercice {} n'est pas clôturé",
                current.label
            ),
        )
        .with_detail(json!({
            "code": "fiscal_year_not_closed",
            "fiscal_year": fiscal_year_json(&current, None),
        })));
    }
    let other_open = sqlx::query(&format!(
        "SELECT {FISCAL_YEAR_COLUMNS} FROM fiscal_years \
         WHERE tenant_id = $1 AND status = 'OPEN' AND id <> $2 ORDER BY start_date"
    ))
    .bind(&tenant_id)
    .bind(&fiscal_year_id)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(row) = other_open {
        let open = fiscal_year_from_row(&row)?;
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            format!(
                "fiscal_year_already_open: l'exercice {} ({} au {}) est déjà ouvert",
                open.label, open.start_date, open.end_date
            ),
        )
        .with_detail(json!({
            "code": "fiscal_year_already_open",
            "fiscal_year": fiscal_year_json(&open, None),
        })));
    }
    sqlx::query(
        "UPDATE fiscal_years SET status = 'OPEN', \
         reopened_at = CAST(CURRENT_TIMESTAMP AS TEXT), reopened_by = $1, \
         reopen_note = $2 \
         WHERE tenant_id = $3 AND id = $4 AND status = 'CLOSED'",
    )
    .bind(&principal.actor_id)
    .bind(&note)
    .bind(&tenant_id)
    .bind(&fiscal_year_id)
    .execute(&mut *tx)
    .await?;
    write_audit(
        &mut tx,
        &principal,
        "FISCAL_YEAR_REOPENED",
        "FISCAL_YEAR",
        &fiscal_year_id,
        json!({
            "label": current.label,
            "start_date": current.start_date,
            "end_date": current.end_date,
            "note": note,
        }),
    )
    .await?;
    tx.commit().await?;
    let year = fiscal_year_row(&state.pool, &tenant_id, &fiscal_year_id)
        .await?
        .ok_or_else(ApiError::internal)?;
    let opening = current_opening_entry(&state.pool, &tenant_id, &year).await?;
    Ok(Json(json!({
        "tenant_id": tenant_id,
        "fiscal_year": fiscal_year_json(&year, opening.as_ref()),
    })))
}

// ---------------------------------------------------------------------------
// Import des à-nouveaux : aperçu, brouillon, comptabilisation
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct OpeningImportRequest {
    csv: String,
}

async fn load_accounts_map_tx(
    tx: &mut Transaction<'_, Any>,
) -> Result<HashMap<String, (String, bool)>, ApiError> {
    let rows = sqlx::query("SELECT code, label, is_postable FROM accounts")
        .fetch_all(&mut **tx)
        .await?;
    let mut accounts = HashMap::with_capacity(rows.len());
    for row in rows {
        accounts.insert(
            row.try_get::<String, _>("code")?,
            (
                row.try_get::<String, _>("label")?,
                row.try_get::<i32, _>("is_postable")? == 1,
            ),
        );
    }
    Ok(accounts)
}

async fn load_accounts_map(pool: &AnyPool) -> Result<HashMap<String, (String, bool)>, ApiError> {
    let mut tx = pool.begin().await?;
    let accounts = load_accounts_map_tx(&mut tx).await?;
    tx.rollback().await?;
    Ok(accounts)
}

fn opening_import_refusal(preview: &OpeningPreview) -> ApiError {
    let gap = preview.gap();
    let message = if preview.errors.is_empty() && gap != 0 {
        format!(
            "opening_import_unbalanced: à-nouveaux déséquilibrés, écart exact de {} XOF (débit - crédit = {gap} XOF)",
            gap.unsigned_abs()
        )
    } else {
        "opening_import_invalid: import des à-nouveaux refusé, aucune ligne importée".to_owned()
    };
    let mut detail = preview.to_json();
    if let Some(object) = detail.as_object_mut() {
        object.insert(
            "code".to_owned(),
            json!(if preview.errors.is_empty() && gap != 0 {
                "opening_import_unbalanced"
            } else {
                "opening_import_invalid"
            }),
        );
    }
    ApiError::new(StatusCode::BAD_REQUEST, message).with_detail(detail)
}

fn existing_opening_refusal(year: &FiscalYearRow, opening: &OpeningEntry) -> ApiError {
    let guidance = if opening.status == "POSTED" {
        "extournez-la pour importer un nouvel à-nouveau"
    } else {
        "comptabilisez ce brouillon, puis extournez-le si un nouvel import est nécessaire"
    };
    ApiError::new(
        StatusCode::CONFLICT,
        format!(
            "opening_entry_exists: l'exercice {} a déjà un à-nouveau {} ({}) ; {guidance}",
            year.label, opening.id, opening.status
        ),
    )
    .with_detail(json!({
        "code": "opening_entry_exists",
        "fiscal_year": fiscal_year_json(year, Some(opening)),
        "opening_entry": opening.to_json(),
    }))
}

fn year_not_open_refusal(year: &FiscalYearRow) -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        format!(
            "fiscal_year_closed: l'exercice {} ({} au {}) est clôturé, import des à-nouveaux refusé",
            year.label, year.start_date, year.end_date
        ),
    )
    .with_detail(json!({
        "code": "fiscal_year_closed",
        "fiscal_year": fiscal_year_json(year, None),
    }))
}

/// `POST /tenants/{id}/fiscal-years/{fy}/opening/preview` (scope
/// hitl) : analyse le CSV, n'écrit rien. L'aperçu rapporte les
/// lignes mappées, les totaux, l'écart exact et chaque ligne
/// refusée (numéro + motif), même sur exercice clos (contrôle
/// signalé) ; la création, elle, exige un exercice ouvert.
pub(crate) async fn preview_opening_import(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, fiscal_year_id)): Path<(String, String)>,
    Json(request): Json<OpeningImportRequest>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let year = fiscal_year_row(&state.pool, &tenant_id, &fiscal_year_id)
        .await?
        .ok_or_else(fiscal_year_not_found)?;
    let accounts = load_accounts_map(&state.pool).await?;
    let preview = analyze_opening_csv(&request.csv, &accounts);
    let opening = current_opening_entry(&state.pool, &tenant_id, &year).await?;
    let mut body = preview.to_json();
    if let Some(object) = body.as_object_mut() {
        object.insert("tenant_id".to_owned(), json!(tenant_id));
        object.insert(
            "fiscal_year".to_owned(),
            fiscal_year_json(&year, opening.as_ref()),
        );
        object.insert(
            "existing_opening_entry".to_owned(),
            opening
                .as_ref()
                .map(OpeningEntry::to_json)
                .unwrap_or(Value::Null),
        );
    }
    Ok(Json(body))
}

/// `POST /tenants/{id}/fiscal-years/{fy}/opening` (scope hitl,
/// audit `FISCAL_YEAR_OPENING_IMPORTED`) : crée le brouillon
/// d'à-nouveaux daté du premier jour de l'exercice, sur le
/// journal `OPENING` du dossier. Aucun import partiel : la même
/// analyse que l'aperçu doit être valide et équilibrée.
pub(crate) async fn create_opening_import(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, fiscal_year_id)): Path<(String, String)>,
    Json(request): Json<OpeningImportRequest>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let mut tx = state.pool.begin().await?;
    fiscal_identity::lock_tenant_third_parties(&mut tx, &tenant_id).await?;
    let year = fiscal_year_row_tx(&mut tx, &tenant_id, &fiscal_year_id)
        .await?
        .ok_or_else(fiscal_year_not_found)?;
    if year.status != "OPEN" {
        return Err(year_not_open_refusal(&year));
    }
    if let Some(opening) = current_opening_entry_tx(&mut tx, &tenant_id, &year).await? {
        return Err(existing_opening_refusal(&year, &opening));
    }
    // Verrous de date : le premier jour est dans l'exercice ouvert
    // par construction ; le mois #196 du premier jour peut, lui,
    // être clos — refus nommé, comme toute écriture datée.
    ensure_entry_date_allowed_tx(&mut tx, &tenant_id, &year.start_date).await?;
    periods::ensure_period_open_tx(&mut tx, &tenant_id, &year.start_date).await?;
    let accounts = load_accounts_map_tx(&mut tx).await?;
    let preview = analyze_opening_csv(&request.csv, &accounts);
    if !preview.is_valid() {
        return Err(opening_import_refusal(&preview));
    }
    let journal_code: Option<String> = sqlx::query_scalar(
        "SELECT code FROM journal_codes \
         WHERE tenant_id = $1 AND kind = 'OPENING' AND is_active = 1 ORDER BY code",
    )
    .bind(&tenant_id)
    .fetch_optional(&mut *tx)
    .await?;
    let journal_code = journal_code.ok_or_else(|| {
        ApiError::new(
            StatusCode::CONFLICT,
            "opening_journal_missing: aucun journal d'à-nouveaux (kind OPENING) actif pour ce dossier",
        )
        .with_detail(json!({ "code": "opening_journal_missing" }))
    })?;
    let lines: Vec<CorrectionLine> = preview
        .lines
        .iter()
        .map(|line| CorrectionLine {
            account_code: line.account_code.clone(),
            debit: line.debit,
            credit: line.credit,
            line_role: "OTHER".to_owned(),
            third_party_id: None,
            label: Some(line.label.clone()),
            tax_rule_id: None,
        })
        .collect();
    // Règles de comptabilisation existantes, dès le brouillon.
    validate_lines(&lines)?;
    validate_accounts(&mut tx, &tenant_id, &lines).await?;
    let entry_id = Uuid::new_v4().to_string();
    let description = format!("À-nouveaux — exercice {}", year.label);
    sqlx::query(
        "INSERT INTO journal_entries \
         (id, tenant_id, journal_code, entry_date, description, status, document_id, \
          extraction_id, reverses_entry_id, confidence_bp, tax_context_json, created_at, posted_at) \
         VALUES ($1, $2, $3, $4, $5, 'DRAFT', NULL, NULL, NULL, NULL, $6, \
                 CAST(CURRENT_TIMESTAMP AS TEXT), NULL)",
    )
    .bind(&entry_id)
    .bind(&tenant_id)
    .bind(&journal_code)
    .bind(&year.start_date)
    .bind(&description)
    .bind(
        json!({
            "opening_import": {
                "fiscal_year_id": year.id,
                "fiscal_year_label": year.label,
                "source": "csv",
            }
        })
        .to_string(),
    )
    .execute(&mut *tx)
    .await?;
    insert_lines(&mut tx, &tenant_id, &entry_id, &lines).await?;
    sqlx::query("UPDATE fiscal_years SET opening_entry_id = $1 WHERE tenant_id = $2 AND id = $3")
        .bind(&entry_id)
        .bind(&tenant_id)
        .bind(&fiscal_year_id)
        .execute(&mut *tx)
        .await?;
    write_audit(
        &mut tx,
        &principal,
        "FISCAL_YEAR_OPENING_IMPORTED",
        "FISCAL_YEAR",
        &fiscal_year_id,
        json!({
            "label": year.label,
            "start_date": year.start_date,
            "entry_id": entry_id,
            "journal_code": journal_code,
            "total_xof": preview.total_debit.to_string(),
            "line_count": preview.lines.len(),
        }),
    )
    .await?;
    tx.commit().await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "tenant_id": tenant_id,
            "fiscal_year_id": fiscal_year_id,
            "entry_id": entry_id,
            "status": "DRAFT",
            "journal_code": journal_code,
            "entry_date": year.start_date,
            "total_debit_xof": preview.total_debit.to_string(),
            "total_credit_xof": preview.total_credit.to_string(),
            "line_count": preview.lines.len(),
        })),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PostOpeningRequest {
    #[serde(default)]
    entry_id: Option<String>,
}

/// `POST /tenants/{id}/fiscal-years/{fy}/opening/post` (scope
/// hitl, audit `FISCAL_YEAR_OPENING_POSTED`) : comptabilise
/// explicitement le brouillon d'à-nouveaux courant. Double envoi :
/// 409 nommé, aucun doublon.
pub(crate) async fn post_opening_import(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, fiscal_year_id)): Path<(String, String)>,
    Json(request): Json<PostOpeningRequest>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let mut tx = state.pool.begin().await?;
    fiscal_identity::lock_tenant_third_parties(&mut tx, &tenant_id).await?;
    let year = fiscal_year_row_tx(&mut tx, &tenant_id, &fiscal_year_id)
        .await?
        .ok_or_else(fiscal_year_not_found)?;
    if year.status != "OPEN" {
        return Err(year_not_open_refusal(&year));
    }
    let opening = current_opening_entry_tx(&mut tx, &tenant_id, &year)
        .await?
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::CONFLICT,
                format!(
                    "opening_entry_missing: aucun à-nouveau à comptabiliser pour l'exercice {}",
                    year.label
                ),
            )
            .with_detail(json!({ "code": "opening_entry_missing" }))
        })?;
    if let Some(entry_id) = &request.entry_id {
        if entry_id != &opening.id {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                format!(
                    "opening_entry_mismatch: l'à-nouveau courant de l'exercice {} est {}",
                    year.label, opening.id
                ),
            )
            .with_detail(json!({
                "code": "opening_entry_mismatch",
                "opening_entry": opening.to_json(),
            })));
        }
    }
    if opening.status == "POSTED" {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            format!(
                "opening_already_posted: l'à-nouveau {} de l'exercice {} est déjà comptabilisé",
                opening.id, year.label
            ),
        )
        .with_detail(json!({
            "code": "opening_already_posted",
            "opening_entry": opening.to_json(),
        })));
    }
    ensure_entry_date_allowed_tx(&mut tx, &tenant_id, &opening.entry_date).await?;
    periods::ensure_period_open_tx(&mut tx, &tenant_id, &opening.entry_date).await?;
    let lines = load_lines(&mut tx, &tenant_id, &opening.id).await?;
    validate_lines(&lines)?;
    validate_accounts(&mut tx, &tenant_id, &lines).await?;
    let updated = sqlx::query(
        "UPDATE journal_entries \
         SET status = 'POSTED', posted_at = CAST(CURRENT_TIMESTAMP AS TEXT) \
         WHERE tenant_id = $1 AND id = $2 AND status = 'DRAFT'",
    )
    .bind(&tenant_id)
    .bind(&opening.id)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "opening_already_posted: à-nouveau déjà comptabilisé",
        )
        .with_detail(json!({ "code": "opening_already_posted" })));
    }
    write_audit(
        &mut tx,
        &principal,
        "FISCAL_YEAR_OPENING_POSTED",
        "FISCAL_YEAR",
        &fiscal_year_id,
        json!({
            "label": year.label,
            "start_date": year.start_date,
            "entry_id": opening.id,
            "journal_code": opening.journal_code,
            "total_xof": opening.total_xof.to_string(),
        }),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(json!({
        "tenant_id": tenant_id,
        "fiscal_year_id": fiscal_year_id,
        "entry_id": opening.id,
        "status": "POSTED",
        "journal_code": opening.journal_code,
        "entry_date": opening.entry_date,
        "total_xof": opening.total_xof.to_string(),
    })))
}

// ---------------------------------------------------------------------------
// Balance générale : colonnes d'à-nouveaux (#203, ajout à #193)
// ---------------------------------------------------------------------------

/// À-nouveau courant comptabilisé le plus récent du dossier
/// (exercice au début le plus tardif), pour les colonnes
/// d'ouverture de la balance. Un à-nouveau extourné ne compte
/// pas ; `has_opening_entry` (#193, tout POSTED sur journal
/// OPENING) reste le drapeau de référence, inchangé.
pub(crate) struct CurrentOpening {
    pub fiscal_year_id: String,
    pub fiscal_year_label: String,
    pub entry_id: String,
    pub entry_date: String,
    /// Solde signé débit - crédit par compte.
    pub balances: BTreeMap<String, i64>,
    pub total_debit: i64,
    pub total_credit: i64,
}

pub(crate) async fn current_posted_opening(
    pool: &AnyPool,
    tenant_id: &str,
) -> Result<Option<CurrentOpening>, ApiError> {
    let row = sqlx::query(
        "SELECT fy.id AS fiscal_year_id, fy.label AS fiscal_year_label, \
                e.id AS entry_id, e.entry_date AS entry_date \
         FROM fiscal_years fy \
         JOIN journal_entries e ON e.tenant_id = fy.tenant_id AND e.id = fy.opening_entry_id \
         WHERE fy.tenant_id = $1 AND e.status = 'POSTED' \
           AND NOT EXISTS (SELECT 1 FROM journal_entries r \
                           WHERE r.tenant_id = e.tenant_id AND r.reverses_entry_id = e.id) \
         ORDER BY fy.start_date DESC LIMIT 1",
    )
    .bind(tenant_id)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let entry_id: String = row.try_get("entry_id")?;
    let lines = sqlx::query(
        "SELECT account_code, \
                CAST(COALESCE(SUM(debit), 0) AS BIGINT) AS total_debit_xof, \
                CAST(COALESCE(SUM(credit), 0) AS BIGINT) AS total_credit_xof \
         FROM journal_lines WHERE tenant_id = $1 AND entry_id = $2 \
         GROUP BY account_code ORDER BY account_code",
    )
    .bind(tenant_id)
    .bind(&entry_id)
    .fetch_all(pool)
    .await?;
    let mut balances = BTreeMap::new();
    let mut total_debit = 0i64;
    let mut total_credit = 0i64;
    for line in &lines {
        let debit: i64 = line.try_get("total_debit_xof")?;
        let credit: i64 = line.try_get("total_credit_xof")?;
        total_debit = total_debit
            .checked_add(debit)
            .ok_or_else(ApiError::internal)?;
        total_credit = total_credit
            .checked_add(credit)
            .ok_or_else(ApiError::internal)?;
        balances.insert(
            line.try_get::<String, _>("account_code")?,
            debit.checked_sub(credit).ok_or_else(ApiError::internal)?,
        );
    }
    Ok(Some(CurrentOpening {
        fiscal_year_id: row.try_get("fiscal_year_id")?,
        fiscal_year_label: row.try_get("fiscal_year_label")?,
        entry_id,
        entry_date: row.try_get("entry_date")?,
        balances,
        total_debit,
        total_credit,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn year(label: &str, start: &str, end: &str, status: &str) -> FiscalYearBounds {
        FiscalYearBounds {
            id: format!("fy-{label}"),
            label: label.to_owned(),
            start_date: start.to_owned(),
            end_date: end.to_owned(),
            status: status.to_owned(),
        }
    }

    #[test]
    fn date_decision_bounds_leap_shifted_long() {
        // Aucun exercice : autorisé (comportement actuel inchangé).
        assert_eq!(decide_entry_date(&[], "2026-06-15"), DateDecision::Allowed);
        // Exercice décalé et long, février bissextile inclus.
        let years = vec![year("2027-2028", "2027-04-01", "2028-09-30", "OPEN")];
        assert_eq!(
            decide_entry_date(&years, "2027-03-31"),
            DateDecision::OutsideOpen(0)
        );
        assert_eq!(
            decide_entry_date(&years, "2027-04-01"),
            DateDecision::Allowed
        );
        assert_eq!(
            decide_entry_date(&years, "2028-02-29"),
            DateDecision::Allowed
        );
        assert_eq!(
            decide_entry_date(&years, "2028-09-30"),
            DateDecision::Allowed
        );
        assert_eq!(
            decide_entry_date(&years, "2028-10-01"),
            DateDecision::OutsideOpen(0)
        );
        // Exercice clos seul : bornes verrouillées, hors bornes
        // autorisé (exercice suivant pas encore déclaré).
        let years = vec![year("2026", "2026-01-01", "2026-12-31", "CLOSED")];
        assert_eq!(
            decide_entry_date(&years, "2026-01-01"),
            DateDecision::InsideClosed(0)
        );
        assert_eq!(
            decide_entry_date(&years, "2026-12-31"),
            DateDecision::InsideClosed(0)
        );
        assert_eq!(
            decide_entry_date(&years, "2027-01-01"),
            DateDecision::Allowed
        );
        assert_eq!(
            decide_entry_date(&years, "2025-12-31"),
            DateDecision::Allowed
        );
        // Clos + ouvert suivant : la date du clos nomme le clos,
        // hors des deux nomme l'ouvert.
        let years = vec![
            year("2026", "2026-01-01", "2026-12-31", "CLOSED"),
            year("2027", "2027-01-01", "2027-12-31", "OPEN"),
        ];
        assert_eq!(
            decide_entry_date(&years, "2026-06-15"),
            DateDecision::InsideClosed(0)
        );
        assert_eq!(
            decide_entry_date(&years, "2027-06-15"),
            DateDecision::Allowed
        );
        assert_eq!(
            decide_entry_date(&years, "2028-01-01"),
            DateDecision::OutsideOpen(1)
        );
    }

    #[test]
    fn overlap_and_months_intersecting() {
        assert!(bounds_overlap(
            "2026-01-01",
            "2026-12-31",
            "2026-12-31",
            "2027-06-30"
        ));
        assert!(bounds_overlap(
            "2026-06-01",
            "2026-06-30",
            "2026-01-01",
            "2026-12-31"
        ));
        assert!(!bounds_overlap(
            "2026-01-01",
            "2026-12-31",
            "2027-01-01",
            "2027-12-31"
        ));
        assert_eq!(
            months_intersecting("2026-01-15", "2026-03-02"),
            vec!["2026-01", "2026-02", "2026-03"]
        );
        assert_eq!(
            months_intersecting("2028-02-01", "2028-02-29"),
            vec!["2028-02"]
        );
        assert_eq!(months_intersecting("2026-12-01", "2027-01-31").len(), 2);
        assert!(months_intersecting("2026-12-31", "2026-01-01").is_empty());
        assert!(months_intersecting("invalide", "2026-01-01").is_empty());
    }

    fn accounts() -> HashMap<String, (String, bool)> {
        HashMap::from([
            ("521".to_owned(), ("Banques".to_owned(), true)),
            ("401".to_owned(), ("Fournisseurs".to_owned(), true)),
            ("4431".to_owned(), ("TVA facturée".to_owned(), true)),
            ("631".to_owned(), ("Frais bancaires".to_owned(), false)),
        ])
    }

    #[test]
    fn csv_semicolon_comma_header_variants() {
        let preview = analyze_opening_csv(
            "compte;libelle;debit;credit\n521;Banque;100000;\n401;Fournisseurs;;100000\n",
            &accounts(),
        );
        assert!(preview.is_valid(), "{:?}", preview.errors);
        assert_eq!(preview.total_debit, 100000);
        assert_eq!(preview.gap(), 0);
        // Virgule, accents, ordre de colonnes différent, CRLF, BOM,
        // libellé quoté contenant le séparateur, ligne vide finale.
        let preview = analyze_opening_csv(
            "\u{feff}crédit,compte,libellé,débit\r\n,521,\"Banque, fictive\",100000\r\n100000,401,Fournisseurs,\r\n\r\n",
            &accounts(),
        );
        assert!(preview.is_valid(), "{:?}", preview.errors);
        assert_eq!(preview.lines[0].label, "Banque, fictive");
        // Libellé vide : libellé du compte repris.
        let preview = analyze_opening_csv(
            "compte;libelle;debit;credit\n521;;5;\n401;;;5\n",
            &accounts(),
        );
        assert!(preview.is_valid(), "{:?}", preview.errors);
        assert_eq!(preview.lines[0].label, "Banques");
    }

    #[test]
    fn csv_refusals_line_numbered_no_partial() {
        // Inconnu, non imputable, doublon : chaque ligne nommée.
        let preview = analyze_opening_csv(
            "compte;libelle;debit;credit\n999;Inconnu;100;\n631;Parent;100;\n521;Banque;100;\n521;Bis;;100\n",
            &accounts(),
        );
        assert!(!preview.is_valid());
        let codes: Vec<(&str, usize)> = preview
            .errors
            .iter()
            .map(|error| (error.code, error.line_no))
            .collect();
        assert_eq!(
            codes,
            vec![
                ("unknown_account", 2),
                ("non_postable_account", 3),
                ("duplicate_account", 5),
            ]
        );
        // Espaces / séparateur de milliers, négatif, zéro, les deux
        // montants, aucun montant, colonne en trop.
        for (csv, code) in [
            (
                "compte;libelle;debit;credit\n521;B;1 000;\n401;F;;1000\n",
                "amount_whitespace",
            ),
            (
                "compte;libelle;debit;credit\n521;B; 1000;\n401;F;;1000\n",
                "amount_whitespace",
            ),
            (
                "compte;libelle;debit;credit\n521;B;-1000;\n401;F;;1000\n",
                "negative_amount",
            ),
            (
                "compte;libelle;debit;credit\n521;B;0;\n401;F;;1000\n",
                "zero_amount",
            ),
            (
                "compte;libelle;debit;credit\n521;B;1000;1000\n401;F;;1000\n",
                "both_amounts",
            ),
            (
                "compte;libelle;debit;credit\n521;B;;\n401;F;;1000\n",
                "missing_amount",
            ),
            (
                "compte;libelle;debit;credit\n521;B;1000;;extra\n401;F;;1000\n",
                "invalid_columns",
            ),
            (
                "compte;libelle;debit;credit\n521;B;10.5;\n401;F;;1000\n",
                "invalid_amount",
            ),
        ] {
            let preview = analyze_opening_csv(csv, &accounts());
            assert!(
                preview.errors.iter().any(|error| error.code == code),
                "{code} attendu, reçu {:?}",
                preview.errors
            );
            assert!(!preview.is_valid());
        }
        // Vide, en-tête seul, une seule ligne, en-tête inconnu.
        for csv in [
            "",
            "  \n",
            "compte;libelle;debit;credit\n",
            "compte;libelle;debit;credit\n521;B;100;\n",
            "account;label;debit;credit\n521;B;100;\n401;F;;100\n",
            "521;B;100;\n401;F;;100\n",
        ] {
            let preview = analyze_opening_csv(csv, &accounts());
            assert!(!preview.is_valid(), "{csv:?}");
            assert!(!preview.errors.is_empty(), "{csv:?}");
        }
    }

    #[test]
    fn csv_balance_exact_gap_and_i64_limits() {
        let preview = analyze_opening_csv(
            "compte;libelle;debit;credit\n521;B;100001;\n401;F;;100000\n",
            &accounts(),
        );
        assert!(preview.errors.is_empty());
        assert_eq!(preview.gap(), 1);
        assert!(!preview.is_valid());
        let preview = analyze_opening_csv(
            "compte;libelle;debit;credit\n521;B;99999;\n401;F;;100000\n",
            &accounts(),
        );
        assert_eq!(preview.gap(), -1);
        // Limite i64 : montant maximal accepté, dépassement refusé,
        // somme de deux maxima refusée sans panique.
        let max = i64::MAX.to_string();
        let preview = analyze_opening_csv(
            &format!("compte;libelle;debit;credit\n521;B;{max};\n401;F;;{max}\n"),
            &accounts(),
        );
        assert!(preview.is_valid(), "{:?}", preview.errors);
        let preview = analyze_opening_csv(
            "compte;libelle;debit;credit\n521;B;99999999999999999999;\n401;F;;1\n",
            &accounts(),
        );
        assert!(preview
            .errors
            .iter()
            .any(|error| error.code == "amount_overflow"));
        let preview = analyze_opening_csv(
            &format!("compte;libelle;debit;credit\n521;B;{max};\n4431;T;{max};\n401;F;;1\n"),
            &accounts(),
        );
        assert!(preview
            .errors
            .iter()
            .any(|error| error.code == "amount_overflow"));
    }
}
