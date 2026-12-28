//! Déclaration TVA du mois (#201) : registre, report du crédit,
//! trace de dépôt manuel.
//!
//! Décisions de l'issue, tenues ici :
//! - La déclaration est **calculée, jamais figée** : écritures
//!   `POSTED` du mois (mêmes rôles/comptes du pack que l'état TVA
//!   #193, aucun mapping dupliqué, aucun compte/taux en dur) plus le
//!   solde du compte de crédit du pack (rôle
//!   `VAT_CREDIT_CARRY_FORWARD`) à la veille du mois. Mois clos ou
//!   non, les mêmes chiffres se recalculent ; aucun total copié.
//! - Le crédit antérieur vient de ce solde, jamais d'une mémoire de
//!   déclaration. Si le mois précédent s'est terminé en crédit non
//!   comptabilisé sur ce compte, avertissement et écriture de report
//!   **proposée en brouillon** (lignes équilibrées affichées, jamais
//!   créée ni comptabilisée par l'application).
//! - Le dépôt est manuel (portail OTR) : l'application enregistre
//!   date, acteur, référence, note et totaux tels que déposés, puis
//!   signale tout écart si le mois rouvert (#196) est corrigé après
//!   coup. Elle ne transmet rien et ne clôture jamais le mois.
//! - « Arrêtée » si le mois est clos (#196), « provisoire » sinon.
//! - Dossier déclaré non assujetti (#197) : bandeau explicite,
//!   calcul inchangé, jamais un écran vide.
//! - Taux issus du pack via `tax_rule_id` : une ligne sans règle
//!   TVA connue du pack tombe dans le seau « règle inconnue » avec
//!   avertissement, jamais fusionnée dans un taux.

use crate::periods::{pack_for, period_bounds};
use crate::{
    authenticate, bad_request, country_code_label, fiscal_identity, queue_summary_identity,
    require_tenant_path, valid_report_date, vat_report_roles, vat_role_name, write_audit, ApiError,
    ApiScope, AppState,
};
use axum::{
    extract::{Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use core_accounting::country_pack::VatMappingRole;
use core_accounting::tax::TaxRuleKind;
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::Row;
use std::collections::BTreeMap;
use uuid::Uuid;

// ---------------------------------------------------------------------------
// Fonctions pures (testées unitairement)
// ---------------------------------------------------------------------------

/// Mois précédent (`2026-01` -> `2025-12`), `None` si invalide.
pub(crate) fn previous_period(period: &str) -> Option<String> {
    period_bounds(period)?;
    let year: i64 = period.get(0..4)?.parse().ok()?;
    let month: i64 = period.get(5..7)?.parse().ok()?;
    if month == 1 {
        if year <= 1 {
            return None;
        }
        Some(format!("{:04}-12", year - 1))
    } else {
        Some(format!("{year:04}-{:02}", month - 1))
    }
}

/// Veille du premier jour du mois : dernier jour du mois précédent.
fn eve_of_period(period: &str) -> Option<String> {
    let previous = previous_period(period)?;
    period_bounds(&previous).map(|(_, end)| end)
}

/// Totaux de déclaration, arithmétique i64 contrôlée.
/// `net_signed = collectée - récupérable - crédit antérieur` :
/// positif = net dû, négatif = crédit à reporter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DeclarationTotals {
    pub collected_xof: i64,
    pub recoverable_total_xof: i64,
    pub prior_credit_xof: i64,
    pub net_before_prior_credit_xof: i64,
    pub net_due_xof: i64,
    pub credit_to_carry_xof: i64,
}

pub(crate) fn compute_totals(
    collected_xof: i64,
    recoverable_total_xof: i64,
    prior_credit_xof: i64,
) -> Option<DeclarationTotals> {
    let net_before_prior_credit_xof = collected_xof.checked_sub(recoverable_total_xof)?;
    let net_signed = net_before_prior_credit_xof.checked_sub(prior_credit_xof)?;
    Some(DeclarationTotals {
        collected_xof,
        recoverable_total_xof,
        prior_credit_xof,
        net_before_prior_credit_xof,
        net_due_xof: net_signed.max(0),
        credit_to_carry_xof: net_signed.checked_neg()?.max(0),
    })
}

impl DeclarationTotals {
    fn side(&self) -> &'static str {
        if self.net_due_xof > 0 {
            "DUE"
        } else if self.credit_to_carry_xof > 0 {
            "CREDIT_CARRY_FORWARD"
        } else {
            "ZERO"
        }
    }

    /// Totaux tels que déposés, persistés avec le dépôt pour le
    /// contrôle d'écart ultérieur. Montants XOF en chaînes.
    fn filed_totals_json(&self) -> Value {
        json!({
            "collected_xof": self.collected_xof.to_string(),
            "recoverable_total_xof": self.recoverable_total_xof.to_string(),
            "prior_credit_xof": self.prior_credit_xof.to_string(),
            "net_due_xof": self.net_due_xof.to_string(),
            "credit_to_carry_xof": self.credit_to_carry_xof.to_string(),
        })
    }
}

/// Écarts entre totaux déposés et totaux recalculés (fonction pure).
/// Chaque écart porte le champ, la valeur déposée, la valeur
/// actuelle et le gap signé (actuel - déposé).
pub(crate) fn filing_differences(filed: &Value, current: &DeclarationTotals) -> Vec<Value> {
    let current_json = current.filed_totals_json();
    let mut differences = Vec::new();
    for field in [
        "collected_xof",
        "recoverable_total_xof",
        "prior_credit_xof",
        "net_due_xof",
        "credit_to_carry_xof",
    ] {
        let filed_value = filed[field]
            .as_str()
            .and_then(|text| text.parse::<i64>().ok());
        let current_value = current_json[field]
            .as_str()
            .and_then(|text| text.parse::<i64>().ok());
        if let (Some(filed_value), Some(current_value)) = (filed_value, current_value) {
            if filed_value != current_value {
                differences.push(json!({
                    "field": field,
                    "filed_xof": filed_value.to_string(),
                    "current_xof": current_value.to_string(),
                    "gap_xof": current_value
                        .checked_sub(filed_value)
                        .map(|gap| gap.to_string()),
                }));
            }
        }
    }
    differences
}

// ---------------------------------------------------------------------------
// Registre : une ligne par opération TVA POSTED du mois
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct RegisterRow {
    id: String,
    entry_id: String,
    entry_date: String,
    description: String,
    document_id: Option<String>,
    invoice_reference: Option<String>,
    third_party_id: Option<String>,
    third_party_name: Option<String>,
    base_xof: Option<i64>,
    rate_bp: Option<i64>,
    tax_rule_id: Option<String>,
    rule_verified: Option<bool>,
    unknown_rule: bool,
    amount_xof: i64,
    direction: &'static str,
    role: VatMappingRole,
    account_code: String,
    account_label: String,
    mapping_verified: bool,
    reverses_entry_id: Option<String>,
}

impl RegisterRow {
    fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "entry_id": self.entry_id,
            "entry_date": self.entry_date,
            "description": self.description,
            "document_id": self.document_id,
            "invoice_reference": self.invoice_reference,
            "third_party_id": self.third_party_id,
            "third_party_name": self.third_party_name,
            "base_xof": self.base_xof.map(|value| value.to_string()),
            "rate_bp": self.rate_bp,
            "tax_rule_id": self.tax_rule_id,
            "rule_verified": self.rule_verified,
            "unknown_rule": self.unknown_rule,
            "amount_xof": self.amount_xof.to_string(),
            "direction": self.direction,
            "role": vat_role_name(self.role),
            "account_code": self.account_code,
            "account_label": self.account_label,
            "mapping_verified": self.mapping_verified,
            "verified": !self.unknown_rule
                && self.rule_verified == Some(true)
                && self.mapping_verified,
            "reverses_entry_id": self.reverses_entry_id,
        })
    }
}

/// Ventilation par taux (fonction pure) : direction × rôle du pack ×
/// règle. Les lignes sans règle TVA connue du pack sont regroupées
/// dans le seau « règle inconnue » de leur direction/rôle, jamais
/// fusionnées dans un taux. Base HT sommée seulement quand elle est
/// connue ligne à ligne (`base_complete`), sinon partielle signalée.
fn rate_split(rows: &[RegisterRow]) -> Result<Vec<Value>, ApiError> {
    #[derive(PartialEq, Eq, PartialOrd, Ord)]
    struct Key {
        direction: &'static str,
        role: &'static str,
        tax_rule_id: Option<String>,
        rate_bp: Option<i64>,
        unknown_rule: bool,
    }
    struct Bucket {
        account_code: String,
        account_label: String,
        rule_verified: Option<bool>,
        base: i64,
        has_base: bool,
        base_complete: bool,
        amount: i64,
        line_count: i64,
    }
    let mut buckets: BTreeMap<Key, Bucket> = BTreeMap::new();
    for row in rows {
        let key = Key {
            direction: row.direction,
            role: vat_role_name(row.role),
            // Seau inconnu : l'identifiant fautif reste au registre,
            // la ventilation ne le promeut pas en taux.
            tax_rule_id: if row.unknown_rule {
                None
            } else {
                row.tax_rule_id.clone()
            },
            rate_bp: if row.unknown_rule { None } else { row.rate_bp },
            unknown_rule: row.unknown_rule,
        };
        let bucket = buckets.entry(key).or_insert_with(|| Bucket {
            account_code: row.account_code.clone(),
            account_label: row.account_label.clone(),
            rule_verified: if row.unknown_rule {
                None
            } else {
                row.rule_verified
            },
            base: 0,
            has_base: false,
            base_complete: true,
            amount: 0,
            line_count: 0,
        });
        bucket.amount = bucket
            .amount
            .checked_add(row.amount_xof)
            .ok_or_else(ApiError::internal)?;
        bucket.line_count = bucket
            .line_count
            .checked_add(1)
            .ok_or_else(ApiError::internal)?;
        match row.base_xof {
            Some(base) => {
                bucket.base = bucket
                    .base
                    .checked_add(base)
                    .ok_or_else(ApiError::internal)?;
                bucket.has_base = true;
            }
            None => bucket.base_complete = false,
        }
    }
    Ok(buckets
        .into_iter()
        .map(|(key, bucket)| {
            json!({
                "direction": key.direction,
                "role": key.role,
                "account_code": bucket.account_code,
                "account_label": bucket.account_label,
                "tax_rule_id": key.tax_rule_id,
                "rate_bp": key.rate_bp,
                "rule_verified": bucket.rule_verified,
                "unknown_rule": key.unknown_rule,
                "base_xof": if bucket.has_base {
                    json!(bucket.base.to_string())
                } else {
                    Value::Null
                },
                "base_complete": bucket.base_complete && bucket.has_base,
                "amount_xof": bucket.amount.to_string(),
                "line_count": bucket.line_count,
            })
        })
        .collect())
}

// ---------------------------------------------------------------------------
// Chargement
// ---------------------------------------------------------------------------

struct PackContext {
    country: core_accounting::CountryCode,
    pack: core_accounting::country_pack::ResolvedCountryPack,
}

fn parse_period(period: &str) -> Result<(String, String), ApiError> {
    period_bounds(period).ok_or_else(|| bad_request("invalid period: expected YYYY-MM"))
}

/// Lignes du registre d'une plage de dates : toutes les lignes des
/// écritures POSTED portant au moins une ligne sur un compte TVA du
/// pack (même périmètre que l'état #193), puis une ligne de
/// registre par ligne TVA. La base HT est reprise des lignes
/// PRINCIPAL de la même écriture quand l'écriture ne porte qu'une
/// seule ligne TVA (jamais recalculée depuis la TVA, jamais
/// ventilée sans source : sinon `null`).
async fn load_register(
    state: &AppState,
    tenant_id: &str,
    pack: &core_accounting::country_pack::ResolvedCountryPack,
    start: &str,
    end: &str,
) -> Result<Vec<RegisterRow>, ApiError> {
    let book = pack.vat_mapping_book().ok_or_else(ApiError::internal)?;
    let roles = vat_report_roles();
    let vat_accounts: Vec<&str> = roles
        .iter()
        .filter_map(|role| book.find(*role))
        .map(|mapping| mapping.account_code.as_str())
        .collect();
    let placeholders = vat_accounts
        .iter()
        .enumerate()
        .map(|(index, _)| format!("${}", index + 4))
        .collect::<Vec<_>>()
        .join(", ");
    let sql = format!(
        "SELECT e.id AS entry_id, e.entry_date, e.description, e.document_id, \
                e.reverses_entry_id, e.tax_context_json, \
                x.schema_version AS extraction_schema_version, \
                x.payload_json AS extraction_payload_json, \
                n.normalized_json AS normalized_json, \
                l.id AS line_id, l.line_no, l.account_code, l.debit, l.credit, \
                l.line_role, l.third_party_id, l.tax_rule_id \
         FROM journal_entries e \
         JOIN journal_lines l ON l.tenant_id = e.tenant_id AND l.entry_id = e.id \
         LEFT JOIN extractions x \
           ON x.id = e.extraction_id AND x.tenant_id = e.tenant_id \
         LEFT JOIN extraction_normalized_v2 n \
           ON n.extraction_id = x.id AND n.tenant_id = x.tenant_id \
         WHERE e.tenant_id = $1 AND e.status = 'POSTED' \
           AND e.entry_date >= $2 AND e.entry_date <= $3 \
           AND EXISTS (SELECT 1 FROM journal_lines v \
                       WHERE v.tenant_id = e.tenant_id AND v.entry_id = e.id \
                         AND v.account_code IN ({placeholders})) \
         ORDER BY e.entry_date, e.id, l.line_no"
    );
    let mut query = sqlx::query(&sql).bind(tenant_id).bind(start).bind(end);
    for account in &vat_accounts {
        query = query.bind(*account);
    }
    let rows = query.fetch_all(&state.pool).await?;

    // Regroupement par écriture, ordre de lecture conservé.
    struct EntryLines {
        entry_id: String,
        entry_date: String,
        description: String,
        document_id: Option<String>,
        reverses_entry_id: Option<String>,
        tax_context_json: Option<String>,
        extraction_schema_version: Option<String>,
        extraction_payload_json: Option<String>,
        normalized_json: Option<String>,
        lines: Vec<LineData>,
    }
    struct LineData {
        line_id: String,
        line_no: i64,
        account_code: String,
        debit: i64,
        credit: i64,
        line_role: String,
        third_party_id: Option<String>,
        tax_rule_id: Option<String>,
    }
    let mut entries: Vec<EntryLines> = Vec::new();
    for row in &rows {
        let entry_id: String = row.try_get("entry_id")?;
        if entries.last().map(|entry| entry.entry_id.as_str()) != Some(entry_id.as_str()) {
            entries.push(EntryLines {
                entry_id: entry_id.clone(),
                entry_date: row.try_get("entry_date")?,
                description: row.try_get("description")?,
                document_id: row.try_get("document_id")?,
                reverses_entry_id: row.try_get("reverses_entry_id")?,
                tax_context_json: row.try_get("tax_context_json")?,
                extraction_schema_version: row.try_get("extraction_schema_version")?,
                extraction_payload_json: row.try_get("extraction_payload_json")?,
                normalized_json: row.try_get("normalized_json")?,
                lines: Vec::new(),
            });
        }
        if let Some(entry) = entries.last_mut() {
            entry.lines.push(LineData {
                line_id: row.try_get("line_id")?,
                line_no: row.try_get::<i32, _>("line_no").map(i64::from)?,
                account_code: row.try_get("account_code")?,
                debit: row.try_get("debit")?,
                credit: row.try_get("credit")?,
                line_role: row.try_get("line_role")?,
                third_party_id: row.try_get("third_party_id")?,
                tax_rule_id: row.try_get("tax_rule_id")?,
            });
        }
    }

    // Noms des fiches tiers référencées par les lignes du dossier.
    let mut third_party_names: BTreeMap<String, String> = BTreeMap::new();
    {
        let name_rows = sqlx::query("SELECT id, name FROM third_parties WHERE tenant_id = $1")
            .bind(tenant_id)
            .fetch_all(&state.pool)
            .await?;
        for row in &name_rows {
            third_party_names.insert(row.try_get("id")?, row.try_get("name")?);
        }
    }

    let role_of = |account_code: &str| {
        roles.iter().copied().find(|role| {
            book.find(*role)
                .is_some_and(|mapping| mapping.account_code == account_code)
        })
    };
    let mut register = Vec::new();
    for entry in &entries {
        let vat_lines: Vec<&LineData> = entry
            .lines
            .iter()
            .filter(|line| role_of(&line.account_code).is_some())
            .collect();
        let mut principal_debit = 0i64;
        let mut principal_credit = 0i64;
        let mut has_principal = false;
        for line in &entry.lines {
            if line.line_role == "PRINCIPAL" {
                has_principal = true;
                principal_debit = principal_debit
                    .checked_add(line.debit)
                    .ok_or_else(ApiError::internal)?;
                principal_credit = principal_credit
                    .checked_add(line.credit)
                    .ok_or_else(ApiError::internal)?;
            }
        }
        let entry_third_party_id = entry
            .lines
            .iter()
            .find_map(|line| line.third_party_id.clone());
        // Identité de pièce : instantané fiscal de la proposition
        // (#197) d'abord, extraction persistée ensuite, jamais la
        // fiche courante renommée après comptabilisation.
        let context: Option<Value> = entry
            .tax_context_json
            .as_deref()
            .and_then(|text| serde_json::from_str(text).ok());
        let fiscal = context
            .as_ref()
            .map(|context| &context["fiscal_identity"])
            .filter(|fiscal| fiscal.is_object());
        let snapshot_third_party_id = fiscal
            .and_then(|fiscal| fiscal["third_party_id"].as_str())
            .map(str::to_owned);
        let snapshot_third_party_name = fiscal
            .and_then(|fiscal| fiscal["third_party_file"]["name"].as_str())
            .map(str::to_owned)
            .or_else(|| {
                fiscal
                    .and_then(|fiscal| fiscal["document_supplier_name"].as_str())
                    .map(str::to_owned)
            });
        let (extraction_supplier, invoice_reference, _) = queue_summary_identity(
            entry.extraction_schema_version.as_deref(),
            entry.extraction_payload_json.as_deref(),
            entry.normalized_json.as_deref(),
        );
        let vat_line_count = vat_lines.len();
        for line in vat_lines {
            let Some(role) = role_of(&line.account_code) else {
                continue;
            };
            let Some(mapping) = book.find(role) else {
                continue;
            };
            let collected = role == VatMappingRole::VatCollected;
            let amount_xof = if collected {
                line.credit.checked_sub(line.debit)
            } else {
                line.debit.checked_sub(line.credit)
            }
            .ok_or_else(ApiError::internal)?;
            let base_xof = if has_principal && vat_line_count == 1 {
                Some(
                    if collected {
                        principal_credit.checked_sub(principal_debit)
                    } else {
                        principal_debit.checked_sub(principal_credit)
                    }
                    .ok_or_else(ApiError::internal)?,
                )
            } else {
                None
            };
            // Règle du pack via tax_rule_id : inconnue, hors TVA ou
            // sans taux = seau « règle inconnue », jamais un taux libre.
            let rule = line.tax_rule_id.as_deref().and_then(|rule_id| {
                pack.tax_rule_book()
                    .rules
                    .iter()
                    .find(|rule| rule.id == rule_id && rule.kind == TaxRuleKind::Vat)
            });
            let (rate_bp, rule_verified, unknown_rule) = match rule {
                Some(rule) => match rule.rate_bp {
                    Some(rate) => (Some(i64::from(rate)), Some(rule.verified), false),
                    None => (None, Some(rule.verified), true),
                },
                None => (None, None, true),
            };
            let third_party_id = line
                .third_party_id
                .clone()
                .or_else(|| entry_third_party_id.clone())
                .or_else(|| snapshot_third_party_id.clone());
            let third_party_name = snapshot_third_party_name
                .clone()
                .or_else(|| {
                    third_party_id
                        .as_ref()
                        .and_then(|id| third_party_names.get(id).cloned())
                })
                .or_else(|| extraction_supplier.clone());
            register.push(RegisterRow {
                id: format!("{}:{}", entry.entry_id, line.line_no),
                entry_id: entry.entry_id.clone(),
                entry_date: entry.entry_date.clone(),
                description: entry.description.clone(),
                document_id: entry.document_id.clone(),
                invoice_reference: invoice_reference.clone(),
                third_party_id,
                third_party_name,
                base_xof,
                rate_bp,
                tax_rule_id: line.tax_rule_id.clone(),
                rule_verified,
                unknown_rule,
                amount_xof,
                direction: if collected { "COLLECTED" } else { "DEDUCTIBLE" },
                role,
                account_code: line.account_code.clone(),
                account_label: mapping.label.clone(),
                mapping_verified: mapping.verified,
                reverses_entry_id: entry.reverses_entry_id.clone(),
            });
            let _ = &line.line_id;
        }
    }
    Ok(register)
}

/// Solde (débit - crédit) d'un compte du pack sur les écritures
/// POSTED jusqu'à une date incluse : le crédit antérieur est le
/// solde du compte de crédit à la veille du mois.
async fn account_balance_until(
    state: &AppState,
    tenant_id: &str,
    account_code: &str,
    until: &str,
) -> Result<i64, ApiError> {
    let balance: i64 = sqlx::query_scalar(
        "SELECT CAST(COALESCE(SUM(l.debit - l.credit), 0) AS BIGINT) \
         FROM journal_entries e \
         JOIN journal_lines l ON l.tenant_id = e.tenant_id AND l.entry_id = e.id \
         WHERE e.tenant_id = $1 AND e.status = 'POSTED' \
           AND e.entry_date <= $2 AND l.account_code = $3",
    )
    .bind(tenant_id)
    .bind(until)
    .bind(account_code)
    .fetch_one(&state.pool)
    .await?;
    Ok(balance)
}

fn sum_direction(rows: &[RegisterRow], direction: &str) -> Result<i64, ApiError> {
    rows.iter()
        .filter(|row| row.direction == direction)
        .try_fold(0i64, |total, row| total.checked_add(row.amount_xof))
        .ok_or_else(ApiError::internal)
}

struct Filing {
    id: String,
    filed_at: String,
    filed_by: String,
    reference: Option<String>,
    note: Option<String>,
    totals: Value,
    created_at: String,
    revoked_at: Option<String>,
    revoked_by: Option<String>,
    revoke_note: Option<String>,
}

impl Filing {
    fn to_json(&self, current: &DeclarationTotals) -> Value {
        let differences = if self.revoked_at.is_none() {
            filing_differences(&self.totals, current)
        } else {
            Vec::new()
        };
        json!({
            "id": self.id,
            "filed_at": self.filed_at,
            "filed_by": self.filed_by,
            "reference": self.reference,
            "note": self.note,
            "totals": self.totals,
            "created_at": self.created_at,
            "revoked_at": self.revoked_at,
            "revoked_by": self.revoked_by,
            "revoke_note": self.revoke_note,
            "drift": {
                "has_drift": !differences.is_empty(),
                "differences": differences,
            },
        })
    }
}

async fn load_filings(
    state: &AppState,
    tenant_id: &str,
    period: &str,
) -> Result<Vec<Filing>, ApiError> {
    let rows = sqlx::query(
        "SELECT id, filed_at, filed_by, reference, note, totals_json, created_at, \
                revoked_at, revoked_by, revoke_note \
         FROM vat_filings WHERE tenant_id = $1 AND period_key = $2 \
         ORDER BY created_at DESC, id DESC",
    )
    .bind(tenant_id)
    .bind(period)
    .fetch_all(&state.pool)
    .await?;
    let mut filings = Vec::with_capacity(rows.len());
    for row in &rows {
        let totals_text: String = row.try_get("totals_json")?;
        filings.push(Filing {
            id: row.try_get("id")?,
            filed_at: row.try_get("filed_at")?,
            filed_by: row.try_get("filed_by")?,
            reference: row.try_get("reference")?,
            note: row.try_get("note")?,
            totals: serde_json::from_str(&totals_text).unwrap_or(Value::Null),
            created_at: row.try_get("created_at")?,
            revoked_at: row.try_get("revoked_at")?,
            revoked_by: row.try_get("revoked_by")?,
            revoke_note: row.try_get("revoke_note")?,
        });
    }
    Ok(filings)
}

struct Computed {
    declaration: Value,
    register: Vec<RegisterRow>,
    totals: DeclarationTotals,
    period_closed: bool,
}

/// Calcul complet de la déclaration d'un mois : registre, totaux,
/// report, contrôles, dépôt et écart. Aucune écriture en base.
async fn compute_declaration(
    state: &AppState,
    tenant_id: &str,
    period: &str,
) -> Result<Computed, ApiError> {
    let (start, end) = parse_period(period)?;
    let (country, pack) = pack_for(state, tenant_id).await?;
    let context = PackContext { country, pack };
    let book = context
        .pack
        .vat_mapping_book()
        .ok_or_else(ApiError::internal)?;
    let credit_mapping = book
        .find(VatMappingRole::VatCreditCarryForward)
        .ok_or_else(ApiError::internal)?;
    let due_mapping = book
        .find(VatMappingRole::VatDue)
        .ok_or_else(ApiError::internal)?;

    let register = load_register(state, tenant_id, &context.pack, &start, &end).await?;
    let collected = sum_direction(&register, "COLLECTED")?;
    let recoverable_total = sum_direction(&register, "DEDUCTIBLE")?;

    // Crédit antérieur : solde du compte de crédit du pack à la
    // veille du mois, jamais une mémoire de déclaration.
    let eve = eve_of_period(period).ok_or_else(ApiError::internal)?;
    let prior_credit =
        account_balance_until(state, tenant_id, &credit_mapping.account_code, &eve).await?;
    let totals = compute_totals(collected, recoverable_total, prior_credit)
        .ok_or_else(ApiError::internal)?;

    // Mois précédent : crédit attendu à sa fin vs solde comptabilisé.
    // Le crédit attendu se calcule comme la déclaration du mois
    // précédent (son propre crédit antérieur lu au solde à sa
    // veille) ; un écart signale une liquidation non comptabilisée.
    let previous = previous_period(period).ok_or_else(ApiError::internal)?;
    let (prev_start, prev_end) = parse_period(&previous)?;
    let prev_register =
        load_register(state, tenant_id, &context.pack, &prev_start, &prev_end).await?;
    let prev_collected = sum_direction(&prev_register, "COLLECTED")?;
    let prev_recoverable = sum_direction(&prev_register, "DEDUCTIBLE")?;
    let prev_eve = eve_of_period(&previous).unwrap_or_else(|| "0000-01-01".to_owned());
    let prev_prior_credit =
        account_balance_until(state, tenant_id, &credit_mapping.account_code, &prev_eve).await?;
    let prev_totals = compute_totals(prev_collected, prev_recoverable, prev_prior_credit)
        .ok_or_else(ApiError::internal)?;
    let expected_carry = prev_totals.credit_to_carry_xof;
    let prev_has_activity = !prev_register.is_empty() || prev_prior_credit != 0;
    let unbooked_credit = if prev_has_activity && expected_carry > prior_credit {
        expected_carry
            .checked_sub(prior_credit)
            .ok_or_else(ApiError::internal)?
    } else {
        0
    };
    let excess_credit = if prev_has_activity && prior_credit > expected_carry {
        prior_credit
            .checked_sub(expected_carry)
            .ok_or_else(ApiError::internal)?
    } else {
        0
    };

    // Écriture de report proposée en brouillon (liquidation du mois
    // précédent), seulement quand le solde n'a pas bougé depuis la
    // veille du mois précédent : la liquidation n'a manifestement
    // pas été comptabilisée, le brouillon équilibré la décrit sans
    // la créer. Solde partiellement mouvementé : avertissement
    // seul, aucun brouillon qui doublerait une comptabilisation.
    let proposed_carry_entry = if unbooked_credit > 0 && prior_credit == prev_prior_credit {
        proposed_liquidation(
            &context.pack,
            &prev_register,
            &prev_totals,
            prev_prior_credit,
            &prev_end,
            unbooked_credit,
        )?
    } else {
        None
    };

    // Situation du mois et du dossier.
    let period_status: Option<String> = sqlx::query_scalar(
        "SELECT status FROM accounting_periods WHERE tenant_id = $1 AND period_key = $2",
    )
    .bind(tenant_id)
    .bind(period)
    .fetch_optional(&state.pool)
    .await?;
    let period_closed = period_status.as_deref() == Some("CLOSED");
    let tenant_row = sqlx::query("SELECT name, vat_liable FROM tenants WHERE id = $1")
        .bind(tenant_id)
        .fetch_optional(&state.pool)
        .await?;
    let tenant_name: Option<String> = tenant_row
        .as_ref()
        .map(|row| row.try_get("name"))
        .transpose()?;
    let vat_liable: Option<bool> = tenant_row
        .as_ref()
        .map(|row| row.try_get::<Option<i32>, _>("vat_liable"))
        .transpose()?
        .flatten()
        .map(|value| value != 0);

    // Pièces exclues du calcul mais nommées : HITL ouvertes,
    // écritures non comptabilisées et dossiers bloqués datés du mois.
    let hitl_items: Vec<String> = sqlx::query_scalar(
        "SELECT t.id FROM hitl_tasks t \
         JOIN journal_entries e ON e.tenant_id = t.tenant_id AND e.id = t.entry_id \
         WHERE t.tenant_id = $1 AND t.status = 'OPEN' \
           AND e.entry_date >= $2 AND e.entry_date <= $3 \
         ORDER BY e.entry_date, t.id",
    )
    .bind(tenant_id)
    .bind(&start)
    .bind(&end)
    .fetch_all(&state.pool)
    .await?;
    let unposted_items: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM journal_entries \
         WHERE tenant_id = $1 AND status IN ('DRAFT', 'PENDING_HITL') \
           AND entry_date >= $2 AND entry_date <= $3 \
         ORDER BY entry_date, id",
    )
    .bind(tenant_id)
    .bind(&start)
    .bind(&end)
    .fetch_all(&state.pool)
    .await?;
    let blocked_items: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM proposal_blocked_cases \
         WHERE tenant_id = $1 AND status = 'BLOCKED' \
           AND entry_date >= $2 AND entry_date <= $3 \
         ORDER BY entry_date, id",
    )
    .bind(tenant_id)
    .bind(&start)
    .bind(&end)
    .fetch_all(&state.pool)
    .await?;

    let filings = load_filings(state, tenant_id, period).await?;
    let latest_filing = filings.iter().find(|filing| filing.revoked_at.is_none());
    let drift_differences = latest_filing
        .map(|filing| filing_differences(&filing.totals, &totals))
        .unwrap_or_default();

    // Contrôles structurés (code, sévérité, écran cible), présents
    // seulement : un contrôle à zéro ne paraît pas.
    let mut controls: Vec<Value> = Vec::new();
    let mut push_control = |code: &str, screen: &str, items: Vec<String>| {
        if !items.is_empty() {
            controls.push(json!({
                "code": code,
                "severity": "WARNING",
                "count": items.len(),
                "screen": screen,
                "items": items,
            }));
        }
    };
    push_control("PENDING_HITL_PIECES", "hitl", hitl_items);
    push_control("UNPOSTED_ENTRIES", "ledger", unposted_items);
    push_control("BLOCKED_PIECES", "hitl", blocked_items);
    push_control(
        "UNKNOWN_TAX_RULE",
        "ledger",
        register
            .iter()
            .filter(|row| row.unknown_rule)
            .map(|row| row.entry_id.clone())
            .collect(),
    );
    push_control(
        "UNVERIFIED_TAX_RULE",
        "ledger",
        register
            .iter()
            .filter(|row| !row.unknown_rule && row.rule_verified == Some(false))
            .map(|row| row.entry_id.clone())
            .collect(),
    );
    push_control(
        "BASE_NOT_ALLOCATED",
        "ledger",
        register
            .iter()
            .filter(|row| row.base_xof.is_none())
            .map(|row| row.entry_id.clone())
            .collect(),
    );
    push_control(
        "UNVERIFIED_VAT_MAPPINGS",
        "reports",
        VatMappingRole::REQUIRED
            .iter()
            .filter_map(|role| book.find(*role))
            .filter(|mapping| !mapping.verified)
            .map(|mapping| vat_role_name(mapping.role).to_owned())
            .collect(),
    );
    if vat_liable == Some(false) {
        push_control("VAT_NOT_LIABLE", "settings", vec![tenant_id.to_owned()]);
    }
    if vat_liable.is_none() {
        push_control(
            "VAT_SITUATION_UNDECLARED",
            "settings",
            vec![tenant_id.to_owned()],
        );
    }
    if unbooked_credit > 0 {
        push_control("PRIOR_CREDIT_NOT_BOOKED", "ledger", vec![previous.clone()]);
    }
    if excess_credit > 0 {
        push_control("PRIOR_CREDIT_EXCESS", "ledger", vec![previous.clone()]);
    }
    if prior_credit < 0 {
        push_control(
            "CREDIT_ACCOUNT_CREDIT_BALANCE",
            "ledger",
            vec![credit_mapping.account_code.clone()],
        );
    }
    if !drift_differences.is_empty() {
        if let Some(filing) = latest_filing {
            push_control("FILING_DRIFT", "vat", vec![filing.id.clone()]);
        }
    }

    // Récupérable ventilée par nature, dans l'ordre du pack (#193) :
    // la somme des natures égale le total, la somme du registre par
    // rôle égale chaque nature.
    let mut recoverable_by_nature = Vec::new();
    let mut collected_role = Value::Null;
    for role in vat_report_roles() {
        let mapping = book.find(role).ok_or_else(ApiError::internal)?;
        let role_rows: Vec<&RegisterRow> = register.iter().filter(|row| row.role == role).collect();
        let amount = role_rows
            .iter()
            .try_fold(0i64, |total, row| total.checked_add(row.amount_xof))
            .ok_or_else(ApiError::internal)?;
        let mut base = 0i64;
        let mut has_base = false;
        let mut base_complete = !role_rows.is_empty();
        for row in &role_rows {
            match row.base_xof {
                Some(value) => {
                    base = base.checked_add(value).ok_or_else(ApiError::internal)?;
                    has_base = true;
                }
                None => base_complete = false,
            }
        }
        let role_json = json!({
            "role": vat_role_name(role),
            "account_code": mapping.account_code,
            "label": mapping.label,
            "verified": mapping.verified,
            "amount_xof": amount.to_string(),
            "base_xof": if has_base { json!(base.to_string()) } else { Value::Null },
            "base_complete": base_complete && has_base,
        });
        if role == VatMappingRole::VatCollected {
            collected_role = role_json;
        } else {
            recoverable_by_nature.push(role_json);
        }
    }

    let manifest = context.pack.manifest();
    let declaration = json!({
        "tenant_id": tenant_id,
        "tenant_name": tenant_name,
        "period": period,
        "period_start": start,
        "period_end": end,
        "status": if period_closed { "FINAL" } else { "PROVISIONAL" },
        "period_status": if period_closed { "CLOSED" } else { "OPEN" },
        "country_code": country_code_label(context.country),
        "pack_id": manifest.pack_id,
        "pack_version": manifest.pack_version,
        "pack_content_hash": manifest.content_hash,
        "vat_liable": vat_liable,
        "vat_liable_label": fiscal_identity::vat_liable_label(vat_liable),
        "totals": {
            "collected_xof": totals.collected_xof.to_string(),
            "collected_role": collected_role,
            "recoverable_total_xof": totals.recoverable_total_xof.to_string(),
            "recoverable_by_nature": recoverable_by_nature,
            "prior_credit_xof": totals.prior_credit_xof.to_string(),
            "prior_credit_account_code": credit_mapping.account_code,
            "prior_credit_account_label": credit_mapping.label,
            "prior_credit_origin": {
                "kind": "CREDIT_ACCOUNT_BALANCE",
                "as_of": eve,
                "previous_period": previous,
                "previous_period_credit_to_carry_xof": expected_carry.to_string(),
                "booked": unbooked_credit == 0,
                "unbooked_credit_xof": unbooked_credit.to_string(),
                "excess_credit_xof": excess_credit.to_string(),
            },
            "net_before_prior_credit_xof": totals.net_before_prior_credit_xof.to_string(),
            "net_due_xof": totals.net_due_xof.to_string(),
            "credit_to_carry_xof": totals.credit_to_carry_xof.to_string(),
            "side": totals.side(),
            "net_account_code": if totals.side() == "CREDIT_CARRY_FORWARD" {
                credit_mapping.account_code.clone()
            } else {
                due_mapping.account_code.clone()
            },
            "net_account_label": if totals.side() == "CREDIT_CARRY_FORWARD" {
                credit_mapping.label.clone()
            } else {
                due_mapping.label.clone()
            },
        },
        "rate_split": rate_split(&register)?,
        "register_line_count": register.len(),
        "controls": controls,
        "proposed_carry_entry": proposed_carry_entry,
        "latest_filing": latest_filing.map(|filing| filing.to_json(&totals)),
        "filings": filings.iter().map(|filing| filing.to_json(&totals)).collect::<Vec<_>>(),
    });
    Ok(Computed {
        declaration,
        register,
        totals,
        period_closed,
    })
}

/// Brouillon de liquidation du mois précédent : solde les comptes
/// TVA du mois, consomme le crédit antérieur et porte le crédit à
/// reporter sur le compte de crédit du pack. Lignes équilibrées,
/// comptes et libellés du pack, jamais créée par l'application.
fn proposed_liquidation(
    pack: &core_accounting::country_pack::ResolvedCountryPack,
    prev_register: &[RegisterRow],
    prev_totals: &DeclarationTotals,
    prev_prior_credit: i64,
    prev_end: &str,
    unbooked_credit: i64,
) -> Result<Option<Value>, ApiError> {
    let book = pack.vat_mapping_book().ok_or_else(ApiError::internal)?;
    let mut lines: Vec<Value> = Vec::new();
    let mut total_debit = 0i64;
    let mut total_credit = 0i64;
    let mut push_line = |account_code: &str,
                         label: &str,
                         debit: i64,
                         credit: i64,
                         lines: &mut Vec<Value>|
     -> Result<(), ApiError> {
        if debit == 0 && credit == 0 {
            return Ok(());
        }
        total_debit = total_debit
            .checked_add(debit)
            .ok_or_else(ApiError::internal)?;
        total_credit = total_credit
            .checked_add(credit)
            .ok_or_else(ApiError::internal)?;
        lines.push(json!({
            "account_code": account_code,
            "label": label,
            "debit_xof": debit.to_string(),
            "credit_xof": credit.to_string(),
            "line_role": "OTHER",
        }));
        Ok(())
    };
    for role in vat_report_roles() {
        let mapping = book.find(role).ok_or_else(ApiError::internal)?;
        let amount = prev_register
            .iter()
            .filter(|row| row.role == role)
            .try_fold(0i64, |total, row| total.checked_add(row.amount_xof))
            .ok_or_else(ApiError::internal)?;
        // Collectée (crédit) se solde au débit, récupérable (débit)
        // au crédit ; un montant négatif (extournes dominantes)
        // inverse le sens de la jambe.
        let (debit, credit) = if role == VatMappingRole::VatCollected {
            if amount >= 0 {
                (amount, 0)
            } else {
                (0, amount.checked_neg().ok_or_else(ApiError::internal)?)
            }
        } else if amount >= 0 {
            (0, amount)
        } else {
            (amount.checked_neg().ok_or_else(ApiError::internal)?, 0)
        };
        push_line(
            &mapping.account_code,
            &mapping.label,
            debit,
            credit,
            &mut lines,
        )?;
    }
    // Compte de crédit : consommation du crédit antérieur et report
    // du nouveau crédit, jambe nette unique.
    let credit_mapping = book
        .find(VatMappingRole::VatCreditCarryForward)
        .ok_or_else(ApiError::internal)?;
    let credit_net = prev_totals
        .credit_to_carry_xof
        .checked_sub(prev_prior_credit)
        .ok_or_else(ApiError::internal)?;
    let (debit, credit) = if credit_net >= 0 {
        (credit_net, 0)
    } else {
        (0, credit_net.checked_neg().ok_or_else(ApiError::internal)?)
    };
    push_line(
        &credit_mapping.account_code,
        &credit_mapping.label,
        debit,
        credit,
        &mut lines,
    )?;
    if prev_totals.net_due_xof > 0 {
        let due_mapping = book
            .find(VatMappingRole::VatDue)
            .ok_or_else(ApiError::internal)?;
        push_line(
            &due_mapping.account_code,
            &due_mapping.label,
            0,
            prev_totals.net_due_xof,
            &mut lines,
        )?;
    }
    if total_debit != total_credit || lines.len() < 2 {
        // Brouillon non équilibré : ne rien proposer plutôt qu'un
        // brouillon faux.
        return Ok(None);
    }
    Ok(Some(json!({
        "status": "DRAFT_PROPOSED",
        "entry_date": prev_end,
        "journal_code": "OD",
        "description": "Report du crédit de TVA du mois précédent (brouillon proposé, à comptabiliser manuellement)",
        "amount_xof": unbooked_credit.to_string(),
        "lines": lines,
        "total_debit_xof": total_debit.to_string(),
        "total_credit_xof": total_credit.to_string(),
    })))
}

// ---------------------------------------------------------------------------
// CSV : mêmes chiffres que l'écran, générés depuis le même calcul
// ---------------------------------------------------------------------------

fn csv_escape(value: &str) -> String {
    if value.contains([';', '"', '\n', '\r']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_owned()
    }
}

fn csv_response(filename: &str, body: String) -> Response {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8".to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{filename}\""),
            ),
        ],
        body,
    )
        .into_response()
}

fn declaration_csv(declaration: &Value) -> String {
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    let totals = &declaration["totals"];
    let mut out = String::from("section;champ;valeur\n");
    let mut push = |section: &str, field: &str, value: &str| {
        out.push_str(&format!(
            "{};{};{}\n",
            csv_escape(section),
            csv_escape(field),
            csv_escape(value)
        ));
    };
    push("declaration", "periode", &text(&declaration["period"]));
    push("declaration", "statut", &text(&declaration["status"]));
    push("declaration", "pack", &text(&declaration["pack_id"]));
    push(
        "declaration",
        "pack_version",
        &text(&declaration["pack_version"]),
    );
    push(
        "declaration",
        "pack_content_hash",
        &text(&declaration["pack_content_hash"]),
    );
    push(
        "declaration",
        "situation_tva",
        &text(&declaration["vat_liable_label"]),
    );
    push(
        "totaux",
        "tva_collectee_xof",
        &text(&totals["collected_xof"]),
    );
    if let Some(natures) = totals["recoverable_by_nature"].as_array() {
        for nature in natures {
            push(
                "tva_recuperable",
                &format!(
                    "{} ({})",
                    text(&nature["label"]),
                    text(&nature["account_code"])
                ),
                &text(&nature["amount_xof"]),
            );
        }
    }
    push(
        "totaux",
        "tva_recuperable_totale_xof",
        &text(&totals["recoverable_total_xof"]),
    );
    push(
        "totaux",
        "credit_anterieur_xof",
        &text(&totals["prior_credit_xof"]),
    );
    push("totaux", "tva_nette_due_xof", &text(&totals["net_due_xof"]));
    push(
        "totaux",
        "credit_a_reporter_xof",
        &text(&totals["credit_to_carry_xof"]),
    );
    if let Some(split) = declaration["rate_split"].as_array() {
        for bucket in split {
            let rate = bucket["rate_bp"]
                .as_i64()
                .map(|rate| rate.to_string())
                .unwrap_or_else(|| "regle_inconnue".to_owned());
            push(
                "ventilation_taux",
                &format!(
                    "{};{};{};base_xof={}",
                    text(&bucket["direction"]),
                    text(&bucket["role"]),
                    rate,
                    bucket["base_xof"].as_str().unwrap_or_default()
                ),
                &text(&bucket["amount_xof"]),
            );
        }
    }
    out
}

fn register_csv(register: &[RegisterRow]) -> String {
    let mut out = String::from(
        "date;ecriture;document;reference_facture;tiers;base_ht_xof;taux_bp;regle;tva_xof;sens;compte;role;verifie\n",
    );
    for row in register {
        out.push_str(&format!(
            "{};{};{};{};{};{};{};{};{};{};{};{};{}\n",
            row.entry_date,
            csv_escape(&row.entry_id),
            csv_escape(row.document_id.as_deref().unwrap_or_default()),
            csv_escape(row.invoice_reference.as_deref().unwrap_or_default()),
            csv_escape(row.third_party_name.as_deref().unwrap_or_default()),
            row.base_xof
                .map(|value| value.to_string())
                .unwrap_or_default(),
            row.rate_bp
                .map(|value| value.to_string())
                .unwrap_or_default(),
            csv_escape(if row.unknown_rule {
                "regle_inconnue"
            } else {
                row.tax_rule_id.as_deref().unwrap_or_default()
            }),
            row.amount_xof,
            row.direction,
            row.account_code,
            vat_role_name(row.role),
            if !row.unknown_rule && row.rule_verified == Some(true) && row.mapping_verified {
                "oui"
            } else {
                "non"
            },
        ));
    }
    out
}

// ---------------------------------------------------------------------------
// Routes
// ---------------------------------------------------------------------------

/// `GET /tenants/{id}/vat/declarations/{period}` (scope read).
pub(crate) async fn get_declaration(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, period)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let computed = compute_declaration(&state, &tenant_id, &period).await?;
    Ok(Json(computed.declaration))
}

#[derive(Deserialize)]
pub(crate) struct RegisterQuery {
    limit: Option<i64>,
    cursor: Option<String>,
    direction: Option<String>,
    q: Option<String>,
}

/// `GET /tenants/{id}/vat/declarations/{period}/register` (scope
/// read) : registre paginé par curseur (dernier identifiant de
/// ligne rendu), filtrable par sens et recherche libre (tiers,
/// référence, écriture).
pub(crate) async fn get_register(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, period)): Path<(String, String)>,
    Query(query): Query<RegisterQuery>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let limit = query.limit.unwrap_or(100);
    if !(1..=500).contains(&limit) {
        return Err(bad_request("limit must be between 1 and 500"));
    }
    if let Some(direction) = query.direction.as_deref() {
        if direction != "COLLECTED" && direction != "DEDUCTIBLE" {
            return Err(bad_request("direction must be COLLECTED or DEDUCTIBLE"));
        }
    }
    let computed = compute_declaration(&state, &tenant_id, &period).await?;
    let needle = query
        .q
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_lowercase);
    let filtered: Vec<&RegisterRow> = computed
        .register
        .iter()
        .filter(|row| {
            query
                .direction
                .as_deref()
                .map_or(true, |direction| row.direction == direction)
        })
        .filter(|row| {
            needle.as_ref().map_or(true, |needle| {
                [
                    row.third_party_name.as_deref().unwrap_or_default(),
                    row.invoice_reference.as_deref().unwrap_or_default(),
                    row.entry_id.as_str(),
                    row.description.as_str(),
                ]
                .iter()
                .any(|field| field.to_lowercase().contains(needle.as_str()))
            })
        })
        .collect();
    let start_index = match query.cursor.as_deref() {
        None => 0,
        Some(cursor) => filtered
            .iter()
            .position(|row| row.id == cursor)
            .map(|index| index + 1)
            .ok_or_else(|| bad_request("unknown cursor"))?,
    };
    let page: Vec<&RegisterRow> = filtered
        .iter()
        .skip(start_index)
        .take(usize::try_from(limit).unwrap_or(100))
        .copied()
        .collect();
    let next_cursor = if start_index + page.len() < filtered.len() {
        page.last().map(|row| row.id.clone())
    } else {
        None
    };
    Ok(Json(json!({
        "tenant_id": tenant_id,
        "period": period,
        "rows": page.iter().map(|row| row.to_json()).collect::<Vec<_>>(),
        "total_count": filtered.len(),
        "next_cursor": next_cursor,
    })))
}

/// `GET .../declaration.csv` (scope read).
pub(crate) async fn get_declaration_csv(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, period)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let computed = compute_declaration(&state, &tenant_id, &period).await?;
    Ok(csv_response(
        &format!("declaration-tva-{period}.csv"),
        declaration_csv(&computed.declaration),
    ))
}

/// `GET .../register.csv` (scope read) : registre complet.
pub(crate) async fn get_register_csv(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, period)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let computed = compute_declaration(&state, &tenant_id, &period).await?;
    Ok(csv_response(
        &format!("registre-tva-{period}.csv"),
        register_csv(&computed.register),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FilingRequest {
    filed_at: String,
    #[serde(default)]
    reference: Option<String>,
    #[serde(default)]
    note: Option<String>,
}

fn trimmed(value: Option<String>) -> Option<String> {
    value
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty())
}

/// `POST .../filing` (scope hitl) : enregistre le dépôt manuel.
/// 409 si le mois n'est pas clos, 409 si un dépôt actif existe déjà
/// (double envoi), audit `VAT_DECLARATION_FILED`. Les totaux
/// persistés sont ceux recalculés à l'instant du dépôt.
pub(crate) async fn post_filing(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, period)): Path<(String, String)>,
    Json(request): Json<FilingRequest>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
    require_tenant_path(&principal, &tenant_id)?;
    parse_period(&period)?;
    if !valid_report_date(&request.filed_at) {
        return Err(bad_request("filed_at must be a valid YYYY-MM-DD date"));
    }
    let computed = compute_declaration(&state, &tenant_id, &period).await?;
    if !computed.period_closed {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            format!(
                "vat_declaration_not_final: le mois {period} n'est pas clôturé, déclaration provisoire"
            ),
        )
        .with_detail(json!({
            "code": "vat_declaration_not_final",
            "period": period,
        })));
    }
    let reference = trimmed(request.reference);
    let note = trimmed(request.note);
    let filing_id = Uuid::new_v4().to_string();
    let totals_json = serde_json::to_string(&computed.totals.filed_totals_json())
        .map_err(|_| ApiError::internal())?;
    let mut tx = state.pool.begin().await?;
    // Sérialisation avec clôture/réouverture et dépôts concurrents :
    // la ligne de période est verrouillée dans la transaction, puis
    // l'état est relu (un mois rouvert entre calcul et dépôt refuse).
    sqlx::query("UPDATE accounting_periods SET id = id WHERE tenant_id = $1 AND period_key = $2")
        .bind(&tenant_id)
        .bind(&period)
        .execute(&mut *tx)
        .await?;
    let status: Option<String> = sqlx::query_scalar(
        "SELECT status FROM accounting_periods WHERE tenant_id = $1 AND period_key = $2",
    )
    .bind(&tenant_id)
    .bind(&period)
    .fetch_optional(&mut *tx)
    .await?;
    if status.as_deref() != Some("CLOSED") {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            format!(
                "vat_declaration_not_final: le mois {period} n'est pas clôturé, déclaration provisoire"
            ),
        )
        .with_detail(json!({
            "code": "vat_declaration_not_final",
            "period": period,
        })));
    }
    let existing: Option<String> = sqlx::query_scalar(
        "SELECT id FROM vat_filings \
         WHERE tenant_id = $1 AND period_key = $2 AND revoked_at IS NULL",
    )
    .bind(&tenant_id)
    .bind(&period)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(existing_id) = existing {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            format!(
                "vat_filing_exists: un dépôt actif existe déjà pour {period}, le révoquer avant d'en enregistrer un autre"
            ),
        )
        .with_detail(json!({
            "code": "vat_filing_exists",
            "period": period,
            "filing_id": existing_id,
        })));
    }
    sqlx::query(
        "INSERT INTO vat_filings \
         (id, tenant_id, period_key, filed_at, filed_by, reference, note, totals_json, created_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, CAST(CURRENT_TIMESTAMP AS TEXT))",
    )
    .bind(&filing_id)
    .bind(&tenant_id)
    .bind(&period)
    .bind(&request.filed_at)
    .bind(&principal.actor_id)
    .bind(&reference)
    .bind(&note)
    .bind(&totals_json)
    .execute(&mut *tx)
    .await
    .map_err(|_| {
        // Index unique partiel : un dépôt concurrent a gagné.
        ApiError::new(
            StatusCode::CONFLICT,
            format!("vat_filing_exists: un dépôt actif existe déjà pour {period}"),
        )
        .with_detail(json!({ "code": "vat_filing_exists", "period": period }))
    })?;
    write_audit(
        &mut tx,
        &principal,
        "VAT_DECLARATION_FILED",
        "VAT_FILING",
        &filing_id,
        json!({
            "period": period,
            "filed_at": request.filed_at,
            "reference": reference,
            "note": note,
            "totals": computed.totals.filed_totals_json(),
        }),
    )
    .await?;
    tx.commit().await?;
    let recomputed = compute_declaration(&state, &tenant_id, &period).await?;
    Ok(Json(recomputed.declaration))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RevokeFilingRequest {
    note: Option<String>,
}

/// `DELETE .../filing/{filing_id}` (scope settings, motif
/// obligatoire) : révocation tracée, audit
/// `VAT_DECLARATION_FILING_REVOKED`. Après révocation, un nouveau
/// dépôt peut être enregistré.
pub(crate) async fn delete_filing(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, period, filing_id)): Path<(String, String, String)>,
    Json(request): Json<RevokeFilingRequest>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Settings).await?;
    require_tenant_path(&principal, &tenant_id)?;
    parse_period(&period)?;
    let note =
        trimmed(request.note).ok_or_else(|| bad_request("revoke reason (note) is required"))?;
    let mut tx = state.pool.begin().await?;
    let updated = sqlx::query(
        "UPDATE vat_filings \
         SET revoked_at = CAST(CURRENT_TIMESTAMP AS TEXT), revoked_by = $1, revoke_note = $2 \
         WHERE tenant_id = $3 AND period_key = $4 AND id = $5 AND revoked_at IS NULL",
    )
    .bind(&principal.actor_id)
    .bind(&note)
    .bind(&tenant_id)
    .bind(&period)
    .bind(&filing_id)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() == 0 {
        // Absent, autre dossier/mois ou déjà révoqué : distinguer
        // sans fuiter l'existence hors du dossier du principal.
        let exists: Option<String> = sqlx::query_scalar(
            "SELECT id FROM vat_filings WHERE tenant_id = $1 AND period_key = $2 AND id = $3",
        )
        .bind(&tenant_id)
        .bind(&period)
        .bind(&filing_id)
        .fetch_optional(&mut *tx)
        .await?;
        if exists.is_some() {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "vat_filing_already_revoked: ce dépôt est déjà révoqué",
            )
            .with_detail(json!({
                "code": "vat_filing_already_revoked",
                "period": period,
                "filing_id": filing_id,
            })));
        }
        return Err(ApiError::new(StatusCode::NOT_FOUND, "vat filing not found"));
    }
    write_audit(
        &mut tx,
        &principal,
        "VAT_DECLARATION_FILING_REVOKED",
        "VAT_FILING",
        &filing_id,
        json!({ "period": period, "note": note }),
    )
    .await?;
    tx.commit().await?;
    let computed = compute_declaration(&state, &tenant_id, &period).await?;
    Ok(Json(computed.declaration))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(
        direction: &'static str,
        role: VatMappingRole,
        rule: Option<&str>,
        rate: Option<i64>,
        base: Option<i64>,
        amount: i64,
    ) -> RegisterRow {
        RegisterRow {
            id: format!("e:{amount}"),
            entry_id: "e".to_owned(),
            entry_date: "2026-01-15".to_owned(),
            description: "fixture".to_owned(),
            document_id: None,
            invoice_reference: None,
            third_party_id: None,
            third_party_name: None,
            base_xof: base,
            rate_bp: rate,
            tax_rule_id: rule.map(str::to_owned),
            rule_verified: rule.map(|_| true),
            unknown_rule: rule.is_none(),
            amount_xof: amount,
            direction,
            role,
            account_code: "4431".to_owned(),
            account_label: "TVA".to_owned(),
            mapping_verified: true,
            reverses_entry_id: None,
        }
    }

    #[test]
    fn month_bounds_and_previous_period() {
        assert_eq!(previous_period("2026-01").as_deref(), Some("2025-12"));
        assert_eq!(previous_period("2026-12").as_deref(), Some("2026-11"));
        assert_eq!(previous_period("2026-13"), None);
        assert_eq!(eve_of_period("2024-03").as_deref(), Some("2024-02-29"));
        assert_eq!(eve_of_period("2026-03").as_deref(), Some("2026-02-28"));
        assert_eq!(eve_of_period("2027-01").as_deref(), Some("2026-12-31"));
    }

    #[test]
    fn credit_carry_previous_credit_due_and_zero() {
        // Janvier en crédit : reporté en février, il absorbe le dû.
        let january = compute_totals(9_000, 27_000, 0).expect("totaux");
        assert_eq!(january.credit_to_carry_xof, 18_000);
        assert_eq!(january.net_due_xof, 0);
        let february = compute_totals(36_000, 9_000, january.credit_to_carry_xof).expect("totaux");
        assert_eq!(february.net_due_xof, 9_000);
        assert_eq!(february.credit_to_carry_xof, 0);
        // Mois dû sans crédit antérieur, mois à zéro.
        let due = compute_totals(18_000, 9_000, 0).expect("totaux");
        assert_eq!((due.net_due_xof, due.credit_to_carry_xof), (9_000, 0));
        let zero = compute_totals(0, 0, 0).expect("totaux");
        assert_eq!(zero.side(), "ZERO");
        // Crédit antérieur supérieur au net : reste reporté.
        let carried = compute_totals(9_000, 0, 18_000).expect("totaux");
        assert_eq!(carried.credit_to_carry_xof, 9_000);
    }

    #[test]
    fn totals_checked_i64_limits() {
        assert!(compute_totals(i64::MAX, -1, 0).is_none());
        assert!(compute_totals(i64::MIN, 1, 0).is_none());
        assert!(compute_totals(0, 0, i64::MIN).is_none());
        let max = compute_totals(i64::MAX, 0, 0).expect("totaux");
        assert_eq!(max.net_due_xof, i64::MAX);
    }

    #[test]
    fn rate_split_and_unknown_rule_bucket() {
        let rows = vec![
            row(
                "COLLECTED",
                VatMappingRole::VatCollected,
                Some("TG_VAT_STANDARD"),
                Some(1800),
                Some(100_000),
                18_000,
            ),
            row(
                "COLLECTED",
                VatMappingRole::VatCollected,
                Some("TG_VAT_STANDARD"),
                Some(1800),
                Some(50_000),
                9_000,
            ),
            row(
                "DEDUCTIBLE",
                VatMappingRole::VatRecoverablePurchases,
                None,
                None,
                Some(10_000),
                1_800,
            ),
            row(
                "DEDUCTIBLE",
                VatMappingRole::VatRecoverablePurchases,
                Some("REGLE_INCONNUE"),
                None,
                None,
                900,
            ),
        ];
        // La ligne au rule_id inconnu est marquée inconnue par le
        // chargement ; ici on simule ce marquage.
        let mut rows = rows;
        rows[3].unknown_rule = true;
        rows[3].rule_verified = None;
        let split = rate_split(&rows).expect("ventilation");
        assert_eq!(split.len(), 2);
        let collected = split
            .iter()
            .find(|bucket| bucket["direction"] == "COLLECTED")
            .expect("collectée");
        assert_eq!(collected["rate_bp"], 1800);
        assert_eq!(collected["base_xof"], "150000");
        assert_eq!(collected["amount_xof"], "27000");
        assert_eq!(collected["base_complete"], true);
        let unknown = split
            .iter()
            .find(|bucket| bucket["unknown_rule"] == true)
            .expect("seau inconnu");
        assert_eq!(unknown["tax_rule_id"], Value::Null);
        assert_eq!(unknown["rate_bp"], Value::Null);
        assert_eq!(unknown["amount_xof"], "2700");
        assert_eq!(unknown["base_xof"], "10000");
        assert_eq!(unknown["base_complete"], false);
    }

    #[test]
    fn drift_after_reopen_reports_gap() {
        let filed = json!({
            "collected_xof": "18000",
            "recoverable_total_xof": "9000",
            "prior_credit_xof": "0",
            "net_due_xof": "9000",
            "credit_to_carry_xof": "0",
        });
        let same = compute_totals(18_000, 9_000, 0).expect("totaux");
        assert!(filing_differences(&filed, &same).is_empty());
        let corrected = compute_totals(27_000, 9_000, 0).expect("totaux");
        let differences = filing_differences(&filed, &corrected);
        assert_eq!(differences.len(), 2);
        let net = differences
            .iter()
            .find(|difference| difference["field"] == "net_due_xof")
            .expect("écart net");
        assert_eq!(net["filed_xof"], "9000");
        assert_eq!(net["current_xof"], "18000");
        assert_eq!(net["gap_xof"], "9000");
    }
}
