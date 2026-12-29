//! Immobilisations (#209) : registre déclaré, plan
//! d'amortissement linéaire, dotation mensuelle et cession.
//!
//! Décisions (documentées aussi dans la PR et
//! `docs/expert-comptable.md`) :
//! - Registre **déclaré**, jamais déduit des pièces : une facture
//!   d'achat d'immobilisation reste une pièce HITL ordinaire et ne
//!   crée aucune immobilisation. Méthode linéaire uniquement, durée
//!   déclarée en mois par immobilisation, aucun barème ni taux.
//! - Base amortissable = valeur brute − valeur résiduelle.
//!   Dotation d'un mois = base / durée, au prorata des jours du
//!   mois où l'immobilisation est en service (mise en service
//!   incluse, cession exclue), arrondie au franc le plus proche
//!   par arrondi du cumul (le cumul ne dépasse jamais la base et
//!   le dernier mois de l'échéancier absorbe le reste : le cumul
//!   final égale exactement la base). Arithmétique entière
//!   (i64, intermédiaires i128), aucun flottant. Cette convention
//!   de prorata est une décision d'ingénierie, **à faire valider
//!   par l'expert-comptable avant un pilote réel**.
//! - Aucune écriture automatique, aucun ordonnanceur : aperçu du
//!   mois (n'écrit rien), geste qui crée **un brouillon** sur le
//!   journal `OD` daté du dernier jour du mois (débit 681 du
//!   total, un crédit par compte 28x concerné), geste qui le
//!   comptabilise. Un seul jeu de dotations par mois et par
//!   dossier : second geste 409 nommant l'écriture existante ;
//!   correction par extourne puis nouvelle génération (le run
//!   remplace alors son pointeur et son détail, comme
//!   l'à-nouveau de #203). Les verrous mensuel (#196) et
//!   d'exercice (#203) s'appliquent à la génération **et** à la
//!   comptabilisation.
//! - Cession déclarée (date, prix, compte de règlement classe 4
//!   ou 5 choisi par le cabinet) : brouillon `OD` daté du jour de
//!   cession, débit 812 (VNC à la date, échéancier au prorata
//!   cession exclue), débit 28x (amortissements cumulés à la
//!   date), crédit 2xx (valeur brute), débit règlement (prix),
//!   crédit 822 (prix). Aucune ligne à zéro : prix 0 (mise au
//!   rebut) donne trois lignes, deux si aucun amortissement.
//!   Statut `DISPOSED` à la comptabilisation seulement ; un
//!   brouillon de cession bloque déjà une seconde cession (409
//!   nommant l'écriture). Après extourne de l'écriture de
//!   cession comptabilisée, l'immobilisation redevient en service
//!   (statut effectif relu, champs de cession ignorés) et une
//!   nouvelle cession est possible. La dotation du mois de
//!   cession reste générable pour le prorata jusqu'à la veille de
//!   la cession, même après comptabilisation de la cession, pour
//!   que la charge du mois soit comptabilisée ; aucun mois
//!   postérieur n'inclut l'immobilisation cédée. Si la dotation
//!   du mois de cession a déjà été générée pour un montant
//!   différent du prorata (générée avant la cession déclarée), la
//!   cession est refusée 409 : comptabiliser puis extourner la
//!   dotation, déclarer la cession, régénérer le prorata.
//! - Comptes 681/812/822 : comptes du plan SYSCOHADA nommés par
//!   l'issue, validés imputables au catalogue à chaque geste ;
//!   aucun rôle de pack ne les porte aujourd'hui et les packs ne
//!   sont pas touchés par ce périmètre. Les comptes
//!   d'immobilisation (2xx hors 28x/29x), d'amortissement (28x)
//!   et de règlement (4x/5x) sont choisis par le cabinet, jamais
//!   codés en dur.
//! - Contrôle registre / grand livre : par compte
//!   d'immobilisation, somme des valeurs brutes du parc en
//!   service confrontée au solde POSTED du compte ; écart =
//!   avertissement nommé, jamais un blocage.
//! - Champs descriptifs modifiables ; champs chiffrés refusés 409
//!   dès qu'une dotation comptabilisée (ou un brouillon de
//!   dotation/cession vivant, dont les montants sont figés)
//!   existe, en nommant les écritures. Suppression seulement sans
//!   aucune dotation ni cession vivante.

use crate::{
    authenticate, fiscal_identity, fiscal_years, insert_lines, load_lines, periods,
    require_tenant_path, valid_report_date, validate_accounts, validate_lines, write_audit,
    ApiError, ApiScope, AppState, CorrectionLine,
};
use axum::{
    extract::{Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::{Any, AnyPool, Row, Transaction};
use std::collections::{BTreeMap, HashMap};
use uuid::Uuid;

/// Comptes du plan SYSCOHADA nommés par l'issue #209 (dotation,
/// valeur comptable et produit de cession). Validés imputables au
/// catalogue avant chaque écriture ; voir l'en-tête du module.
const DEPRECIATION_EXPENSE_ACCOUNT: &str = "681";
const DISPOSAL_BOOK_VALUE_ACCOUNT: &str = "812";
const DISPOSAL_PROCEEDS_ACCOUNT: &str = "822";

/// Borne de valeur brute acceptée : au-delà, les totaux du
/// registre et des écritures risqueraient le dépassement i64.
/// `i64::MAX` est donc refusé proprement en 400 nommé.
const MAX_GROSS_XOF: i64 = 1_000_000_000_000_000;

fn named_error(status: StatusCode, code: &'static str, message: String) -> ApiError {
    ApiError::new(status, message).with_detail(json!({ "code": code }))
}

fn named_bad(code: &'static str, message: String) -> ApiError {
    named_error(StatusCode::BAD_REQUEST, code, message)
}

fn named_conflict(code: &'static str, message: String) -> ApiError {
    named_error(StatusCode::CONFLICT, code, message)
}

// ---------------------------------------------------------------------------
// Dates : fonctions pures (aucun flottant, aucun calendrier externe)
// ---------------------------------------------------------------------------

fn date_parts(date: &str) -> Option<(i64, i64, i64)> {
    if !valid_report_date(date) {
        return None;
    }
    Some((
        date.get(0..4)?.parse().ok()?,
        date.get(5..7)?.parse().ok()?,
        date.get(8..10)?.parse().ok()?,
    ))
}

/// Jours depuis l'époque civile (algorithme de Howard Hinnant),
/// pour les écarts de jours exacts, février bissextile compris.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let month_prime = if month > 2 { month - 3 } else { month + 9 };
    let day_of_year = (153 * month_prime + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

fn date_to_days(date: &str) -> Option<i64> {
    let (year, month, day) = date_parts(date)?;
    Some(days_from_civil(year, month, day))
}

fn format_date(year: i64, month: i64, day: i64) -> String {
    format!("{year:04}-{month:02}-{day:02}")
}

/// Date + `months` mois calendaires, jour borné au dernier jour du
/// mois cible (31 janvier + 1 mois = 28/29 février).
fn add_months(date: &str, months: i64) -> Option<String> {
    let (year, month, day) = date_parts(date)?;
    let total = year * 12 + (month - 1) + months;
    let target_year = total.div_euclid(12);
    let target_month = total.rem_euclid(12) + 1;
    let last = periods::days_in_month(target_year, target_month)?;
    Some(format_date(target_year, target_month, day.min(last)))
}

fn month_start(period: &str) -> Option<String> {
    periods::period_bounds(period).map(|(start, _)| start)
}

fn next_month_start(period: &str) -> Option<String> {
    add_months(&month_start(period)?, 1)
}

// ---------------------------------------------------------------------------
// Échéancier : fonctions pures
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ScheduleLine {
    pub period: String,
    pub entry_date: String,
    pub days_in_service: i64,
    pub days_in_month: i64,
    pub amount_xof: i64,
    pub cumulative_xof: i64,
    pub net_book_value_xof: i64,
}

/// Échéancier linéaire au prorata des jours en service.
///
/// Service : `[service_start_date, service_start_date + durée)`,
/// tronqué à `disposed_on` (exclu) si la cession intervient avant
/// la fin naturelle. Arrondi du cumul : le cumul cible après un
/// mois est `arrondi(base × mois écoulés prorata / durée)`, borné
/// à la base ; le dernier mois de l'échéancier **naturel** absorbe
/// le reste pour égaler exactement la base (une troncature par
/// cession n'absorbe rien : la VNC de cession garde le prorata).
pub(crate) fn depreciation_schedule(
    gross_xof: i64,
    residual_xof: i64,
    duration_months: i64,
    service_start_date: &str,
    disposed_on: Option<&str>,
) -> Vec<ScheduleLine> {
    let base = i128::from(gross_xof - residual_xof);
    if base <= 0 || duration_months <= 0 {
        return Vec::new();
    }
    let Some(natural_end) = add_months(service_start_date, duration_months) else {
        return Vec::new();
    };
    let (end, natural) = match disposed_on {
        Some(disposed) if disposed < natural_end.as_str() => (disposed.to_owned(), false),
        _ => (natural_end, true),
    };
    let (Some(start_days), Some(end_days)) = (date_to_days(service_start_date), date_to_days(&end))
    else {
        return Vec::new();
    };
    if end_days <= start_days {
        return Vec::new();
    }
    // Fractions de mois écoulées en rationnel exact : dénominateur
    // commun des longueurs de mois possibles (28, 29, 30, 31).
    const DENOMINATOR: i128 = 377_580; // ppcm(28, 29, 30, 31)
    let mut lines = Vec::new();
    let mut elapsed_scaled: i128 = 0;
    let mut cumulative: i128 = 0;
    let mut period = service_start_date[0..7].to_owned();
    while let Some((first, last)) = periods::period_bounds(&period) {
        let (Some(first_days), Some(next_first)) =
            (date_to_days(&first), next_month_start(&period))
        else {
            break;
        };
        let Some(next_days) = date_to_days(&next_first) else {
            break;
        };
        if first_days >= end_days {
            break;
        }
        let service_days = end_days.min(next_days) - start_days.max(first_days);
        if service_days > 0 {
            let days_in_month = next_days - first_days;
            elapsed_scaled += i128::from(service_days) * (DENOMINATOR / i128::from(days_in_month));
            // Cumul cible arrondi au franc le plus proche (demi
            // supérieur), borné à la base.
            let numerator = base * elapsed_scaled;
            let denominator = i128::from(duration_months) * DENOMINATOR;
            let mut target = (2 * numerator + denominator) / (2 * denominator);
            if target > base {
                target = base;
            }
            if target < cumulative {
                target = cumulative;
            }
            let amount = target - cumulative;
            cumulative = target;
            lines.push(ScheduleLine {
                period: period.clone(),
                entry_date: last,
                days_in_service: service_days,
                days_in_month,
                amount_xof: i64::try_from(amount).unwrap_or(i64::MAX),
                cumulative_xof: i64::try_from(cumulative).unwrap_or(i64::MAX),
                net_book_value_xof: gross_xof - i64::try_from(cumulative).unwrap_or(i64::MAX),
            });
        }
        match periods::next_period(&period) {
            Some(next) => period = next,
            None => break,
        }
        if lines.len() > 700 {
            break;
        }
    }
    if natural {
        if let Some(last_line) = lines.last_mut() {
            let base_i64 = gross_xof - residual_xof;
            if last_line.cumulative_xof < base_i64 {
                last_line.amount_xof += base_i64 - last_line.cumulative_xof;
                last_line.cumulative_xof = base_i64;
                last_line.net_book_value_xof = residual_xof;
            }
        }
    }
    lines
}

/// Amortissements cumulés de l'échéancier à une date (exclue) :
/// prorata jusqu'à la veille, jamais au-delà de la base.
pub(crate) fn accumulated_at(
    gross_xof: i64,
    residual_xof: i64,
    duration_months: i64,
    service_start_date: &str,
    at_exclusive: &str,
) -> i64 {
    depreciation_schedule(
        gross_xof,
        residual_xof,
        duration_months,
        service_start_date,
        Some(at_exclusive),
    )
    .last()
    .map(|line| line.cumulative_xof)
    .unwrap_or(0)
}

/// VNC à la date de cession et résultat de cession (prix − VNC).
pub(crate) fn disposal_values(
    gross_xof: i64,
    residual_xof: i64,
    duration_months: i64,
    service_start_date: &str,
    disposed_on: &str,
    price_xof: i64,
) -> (i64, i64, i64) {
    let accumulated = accumulated_at(
        gross_xof,
        residual_xof,
        duration_months,
        service_start_date,
        disposed_on,
    );
    let net_book_value = gross_xof - accumulated;
    (accumulated, net_book_value, price_xof - net_book_value)
}

// ---------------------------------------------------------------------------
// Lecture du registre
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub(crate) struct AssetRow {
    pub id: String,
    pub label: String,
    pub category: String,
    pub asset_account_code: String,
    pub asset_account_label: String,
    pub depreciation_account_code: String,
    pub depreciation_account_label: String,
    pub service_start_date: String,
    pub gross_xof: i64,
    pub residual_xof: i64,
    pub duration_months: i64,
    pub document_id: Option<String>,
    pub status: String,
    pub disposed_on: Option<String>,
    pub disposal_price_xof: Option<i64>,
    pub disposal_settlement_account_code: Option<String>,
    pub disposal_entry_id: Option<String>,
    pub disposal_entry_status: Option<String>,
    pub disposal_entry_reversed: bool,
    pub created_at: String,
    pub updated_at: String,
    pub created_by: String,
}

impl AssetRow {
    /// Cession vivante : brouillon ou écriture comptabilisée non
    /// extournée. Une cession extournée ne bloque plus rien et
    /// l'immobilisation redevient en service.
    fn live_disposal(&self) -> bool {
        self.disposal_entry_id.is_some() && !self.disposal_entry_reversed
    }

    fn effective_status(&self) -> &'static str {
        if self.status == "DISPOSED" && self.live_disposal() {
            "DISPOSED"
        } else {
            "IN_SERVICE"
        }
    }

    /// Date de cession qui tronque l'échéancier (brouillon compris :
    /// ses montants sont figés sur ce prorata).
    fn schedule_disposed_on(&self) -> Option<&str> {
        if self.live_disposal() {
            self.disposed_on.as_deref()
        } else {
            None
        }
    }

    fn schedule(&self) -> Vec<ScheduleLine> {
        depreciation_schedule(
            self.gross_xof,
            self.residual_xof,
            self.duration_months,
            &self.service_start_date,
            self.schedule_disposed_on(),
        )
    }

    fn to_json(&self, accumulated_posted_xof: i64) -> Value {
        let disposed = self.effective_status() == "DISPOSED";
        let live = self.live_disposal();
        let (disposal_accumulated, disposal_vnc, disposal_result) = if live {
            match (self.disposed_on.as_deref(), self.disposal_price_xof) {
                (Some(on), Some(price)) => {
                    let (accumulated, vnc, result) = disposal_values(
                        self.gross_xof,
                        self.residual_xof,
                        self.duration_months,
                        &self.service_start_date,
                        on,
                        price,
                    );
                    (Some(accumulated), Some(vnc), Some(result))
                }
                _ => (None, None, None),
            }
        } else {
            (None, None, None)
        };
        json!({
            "id": self.id,
            "label": self.label,
            "category": self.category,
            "asset_account_code": self.asset_account_code,
            "asset_account_label": self.asset_account_label,
            "depreciation_account_code": self.depreciation_account_code,
            "depreciation_account_label": self.depreciation_account_label,
            "service_start_date": self.service_start_date,
            "gross_xof": self.gross_xof.to_string(),
            "residual_xof": self.residual_xof.to_string(),
            "base_xof": (self.gross_xof - self.residual_xof).to_string(),
            "duration_months": self.duration_months,
            "document_id": self.document_id,
            "status": self.effective_status(),
            "disposed_on": if live { self.disposed_on.clone() } else { None },
            "disposal_price_xof": if live { self.disposal_price_xof.map(|v| v.to_string()) } else { None },
            "disposal_settlement_account_code": if live { self.disposal_settlement_account_code.clone() } else { None },
            "disposal_entry_id": if live { self.disposal_entry_id.clone() } else { None },
            "disposal_entry_status": if live { self.disposal_entry_status.clone() } else { None },
            "disposal_accumulated_xof": disposal_accumulated.map(|v| v.to_string()),
            "disposal_net_book_value_xof": disposal_vnc.map(|v| v.to_string()),
            "disposal_result_xof": disposal_result.map(|v| v.to_string()),
            "accumulated_depreciation_xof": accumulated_posted_xof.to_string(),
            // Parc en service : VNC = brute − cumul comptabilisé.
            // Cédée comptabilisée : sortie du parc, VNC 0 (la VNC
            // de cession reste portée par disposal_*).
            "net_book_value_xof": if disposed { "0".to_owned() } else { (self.gross_xof - accumulated_posted_xof).to_string() },
            "created_at": self.created_at,
            "updated_at": self.updated_at,
            "created_by": self.created_by,
        })
    }
}

const ASSET_SELECT: &str = "SELECT a.id, a.label, a.category, a.asset_account_code, \
    aa.label AS asset_account_label, a.depreciation_account_code, \
    da.label AS depreciation_account_label, a.service_start_date, a.gross_xof, \
    a.residual_xof, a.duration_months, a.document_id, a.status, a.disposed_on, \
    a.disposal_price_xof, a.disposal_settlement_account_code, a.disposal_entry_id, \
    e.status AS disposal_entry_status, e.entry_date AS disposal_entry_date, \
    e.tax_context_json AS disposal_context, \
    CASE WHEN e.id IS NOT NULL AND EXISTS (SELECT 1 FROM journal_entries r \
        WHERE r.tenant_id = a.tenant_id AND r.reverses_entry_id = e.id \
          AND r.status = 'POSTED') THEN 1 ELSE 0 END AS disposal_entry_reversed, \
    a.created_at, a.updated_at, a.created_by \
    FROM assets a \
    JOIN accounts aa ON aa.code = a.asset_account_code \
    JOIN accounts da ON da.code = a.depreciation_account_code \
    LEFT JOIN journal_entries e ON e.tenant_id = a.tenant_id AND e.id = a.disposal_entry_id";

/// Champs de cession portés par le contexte de l'écriture
/// brouillon : tant que la cession n'est pas comptabilisée, la
/// ligne `assets` garde `status='IN_SERVICE'` et `disposed_on`
/// NULL (contrainte de la migration 0041 : DISPOSED ⇔
/// disposed_on), le brouillon vivant porte date, prix et compte
/// de règlement, relus ici. À la comptabilisation, ils sont
/// écrits sur la ligne.
fn disposal_context_fields(context: Option<&str>) -> (Option<String>, Option<i64>, Option<String>) {
    let Some(context) = context else {
        return (None, None, None);
    };
    let Ok(value) = serde_json::from_str::<Value>(context) else {
        return (None, None, None);
    };
    let disposal = &value["asset_disposal"];
    (
        disposal["disposed_on"].as_str().map(str::to_owned),
        disposal["price_xof"]
            .as_str()
            .and_then(|price| price.parse::<i64>().ok()),
        disposal["settlement_account_code"]
            .as_str()
            .map(str::to_owned),
    )
}

fn asset_from_row(row: &sqlx::any::AnyRow) -> Result<AssetRow, ApiError> {
    let entry_status: Option<String> = row.try_get("disposal_entry_status")?;
    let mut disposed_on: Option<String> = row.try_get("disposed_on")?;
    let mut disposal_price_xof: Option<i64> = row.try_get("disposal_price_xof")?;
    let mut disposal_settlement_account_code: Option<String> =
        row.try_get("disposal_settlement_account_code")?;
    if entry_status.as_deref() == Some("DRAFT") {
        let context: Option<String> = row.try_get("disposal_context")?;
        let (on, price, settlement) = disposal_context_fields(context.as_deref());
        disposed_on = on.or_else(|| row.try_get("disposal_entry_date").ok().flatten());
        disposal_price_xof = price;
        disposal_settlement_account_code = settlement;
    }
    Ok(AssetRow {
        id: row.try_get("id")?,
        label: row.try_get("label")?,
        category: row.try_get("category")?,
        asset_account_code: row.try_get("asset_account_code")?,
        asset_account_label: row.try_get("asset_account_label")?,
        depreciation_account_code: row.try_get("depreciation_account_code")?,
        depreciation_account_label: row.try_get("depreciation_account_label")?,
        service_start_date: row.try_get("service_start_date")?,
        gross_xof: row.try_get("gross_xof")?,
        residual_xof: row.try_get("residual_xof")?,
        duration_months: row.try_get::<i32, _>("duration_months")?.into(),
        document_id: row.try_get("document_id")?,
        status: row.try_get("status")?,
        disposed_on,
        disposal_price_xof,
        disposal_settlement_account_code,
        disposal_entry_id: row.try_get("disposal_entry_id")?,
        disposal_entry_status: entry_status,
        disposal_entry_reversed: row.try_get::<i32, _>("disposal_entry_reversed")? != 0,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
        created_by: row.try_get("created_by")?,
    })
}

async fn list_asset_rows(pool: &AnyPool, tenant_id: &str) -> Result<Vec<AssetRow>, ApiError> {
    let mut tx = pool.begin().await?;
    let assets = list_asset_rows_tx(&mut tx, tenant_id).await?;
    tx.rollback().await?;
    Ok(assets)
}

async fn list_asset_rows_tx(
    tx: &mut Transaction<'_, Any>,
    tenant_id: &str,
) -> Result<Vec<AssetRow>, ApiError> {
    let rows = sqlx::query(&format!(
        "{ASSET_SELECT} WHERE a.tenant_id = $1 \
         ORDER BY a.service_start_date, a.label, a.id"
    ))
    .bind(tenant_id)
    .fetch_all(&mut **tx)
    .await?;
    rows.iter().map(asset_from_row).collect()
}

async fn asset_row_tx(
    tx: &mut Transaction<'_, Any>,
    tenant_id: &str,
    asset_id: &str,
) -> Result<Option<AssetRow>, ApiError> {
    let row = sqlx::query(&format!(
        "{ASSET_SELECT} WHERE a.tenant_id = $1 AND a.id = $2"
    ))
    .bind(tenant_id)
    .bind(asset_id)
    .fetch_optional(&mut **tx)
    .await?;
    row.as_ref().map(asset_from_row).transpose()
}

async fn asset_row(
    pool: &AnyPool,
    tenant_id: &str,
    asset_id: &str,
) -> Result<Option<AssetRow>, ApiError> {
    let mut tx = pool.begin().await?;
    let asset = asset_row_tx(&mut tx, tenant_id, asset_id).await?;
    tx.rollback().await?;
    Ok(asset)
}

/// Cumul comptabilisé par immobilisation : dotations des runs
/// POSTED non extournés uniquement (un brouillon ne comptabilise
/// rien, une extourne annule).
async fn accumulated_posted_map(
    pool: &AnyPool,
    tenant_id: &str,
) -> Result<HashMap<String, i64>, ApiError> {
    let rows = sqlx::query(
        "SELECT d.asset_id AS asset_id, \
                CAST(COALESCE(SUM(d.amount_xof), 0) AS BIGINT) AS total_xof \
         FROM asset_depreciations d \
         JOIN depreciation_runs run ON run.id = d.run_id AND run.tenant_id = d.tenant_id \
         JOIN journal_entries e ON e.tenant_id = d.tenant_id AND e.id = run.entry_id \
         WHERE d.tenant_id = $1 AND e.status = 'POSTED' \
           AND NOT EXISTS (SELECT 1 FROM journal_entries r \
                           WHERE r.tenant_id = e.tenant_id AND r.reverses_entry_id = e.id \
                             AND r.status = 'POSTED') \
         GROUP BY d.asset_id",
    )
    .bind(tenant_id)
    .fetch_all(pool)
    .await?;
    let mut map = HashMap::with_capacity(rows.len());
    for row in rows {
        map.insert(
            row.try_get::<String, _>("asset_id")?,
            row.try_get::<i64, _>("total_xof")?,
        );
    }
    Ok(map)
}

fn asset_not_found() -> ApiError {
    named_error(
        StatusCode::NOT_FOUND,
        "asset_not_found",
        "asset_not_found: immobilisation introuvable dans ce dossier".to_owned(),
    )
}

// ---------------------------------------------------------------------------
// Validation des saisies
// ---------------------------------------------------------------------------

fn de_xof<'de, D>(deserializer: D) -> Result<i64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    match Value::deserialize(deserializer)? {
        Value::String(text) => text
            .trim()
            .parse::<i64>()
            .map_err(|_| serde::de::Error::custom("invalid XOF amount string")),
        Value::Number(number) => number
            .as_i64()
            .ok_or_else(|| serde::de::Error::custom("XOF amount must be an integer")),
        _ => Err(serde::de::Error::custom(
            "XOF amount must be a string or an integer",
        )),
    }
}

fn de_xof_opt<'de, D>(deserializer: D) -> Result<Option<i64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    match Option::<Value>::deserialize(deserializer)? {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => text
            .trim()
            .parse::<i64>()
            .map(Some)
            .map_err(|_| serde::de::Error::custom("invalid XOF amount string")),
        Some(Value::Number(number)) => number
            .as_i64()
            .map(Some)
            .ok_or_else(|| serde::de::Error::custom("XOF amount must be an integer")),
        Some(_) => Err(serde::de::Error::custom(
            "XOF amount must be a string or an integer",
        )),
    }
}

/// `document_id` en PATCH : absent = inchangé, `null` = détaché,
/// chaîne = rattaché.
fn de_double_option<'de, D>(deserializer: D) -> Result<Option<Option<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Some(Option::<String>::deserialize(deserializer)?))
}

#[derive(Clone, Debug)]
struct AssetValues {
    label: String,
    category: String,
    asset_account_code: String,
    depreciation_account_code: String,
    service_start_date: String,
    gross_xof: i64,
    residual_xof: i64,
    duration_months: i64,
    document_id: Option<String>,
}

fn validate_values(values: &AssetValues) -> Result<(), ApiError> {
    if values.label.is_empty() || values.label.chars().count() > 200 {
        return Err(named_bad(
            "invalid_label",
            "invalid_label: libellé requis (200 caractères maximum)".to_owned(),
        ));
    }
    if values.category.chars().count() > 100 {
        return Err(named_bad(
            "invalid_category",
            "invalid_category: catégorie trop longue (100 caractères maximum)".to_owned(),
        ));
    }
    let Some((year, _, _)) = date_parts(&values.service_start_date) else {
        return Err(named_bad(
            "invalid_service_start_date",
            format!(
                "invalid_service_start_date: date de mise en service « {} » invalide (YYYY-MM-DD attendu)",
                values.service_start_date
            ),
        ));
    };
    if !(1900..=2200).contains(&year) {
        return Err(named_bad(
            "invalid_service_start_date",
            format!(
                "invalid_service_start_date: date de mise en service « {} » hors bornes",
                values.service_start_date
            ),
        ));
    }
    if values.gross_xof <= 0 {
        return Err(named_bad(
            "invalid_gross_xof",
            "invalid_gross_xof: valeur brute strictement positive requise".to_owned(),
        ));
    }
    if values.gross_xof > MAX_GROSS_XOF {
        return Err(named_bad(
            "gross_xof_too_large",
            format!(
                "gross_xof_too_large: valeur brute {} hors limites acceptées (maximum {MAX_GROSS_XOF} XOF)",
                values.gross_xof
            ),
        ));
    }
    if values.residual_xof < 0 || values.residual_xof >= values.gross_xof {
        return Err(named_bad(
            "invalid_residual_xof",
            "invalid_residual_xof: valeur résiduelle positive ou nulle et inférieure à la valeur brute requise"
                .to_owned(),
        ));
    }
    if !(1..=600).contains(&values.duration_months) {
        return Err(named_bad(
            "invalid_duration_months",
            "invalid_duration_months: durée entre 1 et 600 mois requise".to_owned(),
        ));
    }
    Ok(())
}

async fn account_postable_tx(
    tx: &mut Transaction<'_, Any>,
    code: &str,
) -> Result<Option<bool>, ApiError> {
    let postable: Option<i32> =
        sqlx::query_scalar("SELECT is_postable FROM accounts WHERE code = $1")
            .bind(code)
            .fetch_optional(&mut **tx)
            .await?;
    Ok(postable.map(|value| value == 1))
}

/// Comptes déclarés : immobilisation 2xx imputable hors 28x/29x,
/// amortissement 28x imputable, justificatif du dossier.
async fn validate_asset_accounts_tx(
    tx: &mut Transaction<'_, Any>,
    tenant_id: &str,
    values: &AssetValues,
) -> Result<(), ApiError> {
    let asset_code = values.asset_account_code.as_str();
    if !asset_code.starts_with('2') || asset_code.starts_with("28") || asset_code.starts_with("29")
    {
        return Err(named_bad(
            "invalid_asset_account",
            format!(
                "invalid_asset_account: compte d'immobilisation {asset_code} hors classe 2 (28x amortissements et 29x dépréciations exclus)"
            ),
        ));
    }
    match account_postable_tx(tx, asset_code).await? {
        None => {
            return Err(named_bad(
                "unknown_asset_account",
                format!("unknown_asset_account: compte d'immobilisation {asset_code} inconnu"),
            ))
        }
        Some(false) => {
            return Err(named_bad(
                "non_postable_asset_account",
                format!(
                    "non_postable_asset_account: compte d'immobilisation {asset_code} non imputable"
                ),
            ))
        }
        Some(true) => {}
    }
    let depreciation_code = values.depreciation_account_code.as_str();
    if !depreciation_code.starts_with("28") {
        return Err(named_bad(
            "invalid_depreciation_account",
            format!(
                "invalid_depreciation_account: compte d'amortissement {depreciation_code} hors 28x"
            ),
        ));
    }
    match account_postable_tx(tx, depreciation_code).await? {
        None => {
            return Err(named_bad(
                "unknown_depreciation_account",
                format!(
                    "unknown_depreciation_account: compte d'amortissement {depreciation_code} inconnu"
                ),
            ))
        }
        Some(false) => {
            return Err(named_bad(
                "non_postable_depreciation_account",
                format!(
                    "non_postable_depreciation_account: compte d'amortissement {depreciation_code} non imputable"
                ),
            ))
        }
        Some(true) => {}
    }
    if let Some(document_id) = &values.document_id {
        let exists: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM source_documents WHERE tenant_id = $1 AND id = $2",
        )
        .bind(tenant_id)
        .bind(document_id)
        .fetch_one(&mut **tx)
        .await?;
        if exists != 1 {
            return Err(named_bad(
                "unknown_document",
                format!("unknown_document: justificatif {document_id} introuvable dans ce dossier"),
            ));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Registre : liste, création, fiche, modification, suppression, CSV
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub(crate) struct AssetListQuery {
    status: Option<String>,
    asset_account_code: Option<String>,
    service_from: Option<String>,
    service_to: Option<String>,
    cursor: Option<String>,
    limit: Option<i64>,
}

/// Totaux du parc en service (cédées exclues), jamais du filtre.
fn register_totals(assets: &[AssetRow], accumulated: &HashMap<String, i64>) -> Value {
    let mut gross: i128 = 0;
    let mut cumul: i128 = 0;
    let mut count: i64 = 0;
    for asset in assets {
        if asset.effective_status() == "IN_SERVICE" {
            gross += i128::from(asset.gross_xof);
            cumul += i128::from(accumulated.get(&asset.id).copied().unwrap_or(0));
            count += 1;
        }
    }
    json!({
        "in_service_count": count,
        "gross_xof": gross.to_string(),
        "accumulated_depreciation_xof": cumul.to_string(),
        "net_book_value_xof": (gross - cumul).to_string(),
    })
}

/// `GET /tenants/{id}/assets` (scope read) : registre filtrable
/// (statut effectif, compte, période de mise en service),
/// pagination par curseur (dernier id servi), totaux du parc en
/// service. N'écrit rien.
pub(crate) async fn list_assets(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(tenant_id): Path<String>,
    Query(query): Query<AssetListQuery>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    require_tenant_path(&principal, &tenant_id)?;
    if let Some(status) = &query.status {
        if !matches!(status.as_str(), "IN_SERVICE" | "DISPOSED") {
            return Err(named_bad(
                "invalid_status_filter",
                format!(
                    "invalid_status_filter: statut « {status} » inconnu (IN_SERVICE ou DISPOSED)"
                ),
            ));
        }
    }
    for (name, bound) in [
        ("service_from", &query.service_from),
        ("service_to", &query.service_to),
    ] {
        if let Some(bound) = bound {
            if !valid_report_date(bound) {
                return Err(named_bad(
                    "invalid_service_period",
                    format!("invalid_service_period: {name} « {bound} » invalide (YYYY-MM-DD)"),
                ));
            }
        }
    }
    if let (Some(from), Some(to)) = (&query.service_from, &query.service_to) {
        if from > to {
            return Err(named_bad(
                "invalid_service_period",
                "invalid_service_period: service_from après service_to".to_owned(),
            ));
        }
    }
    let limit = query.limit.unwrap_or(50);
    if !(1..=200).contains(&limit) {
        return Err(named_bad(
            "invalid_limit",
            "invalid_limit: limit entre 1 et 200".to_owned(),
        ));
    }
    let assets = list_asset_rows(&state.pool, &tenant_id).await?;
    let accumulated = accumulated_posted_map(&state.pool, &tenant_id).await?;
    let filtered: Vec<&AssetRow> = assets
        .iter()
        .filter(|asset| {
            query
                .status
                .as_deref()
                .map_or(true, |status| asset.effective_status() == status)
                && query
                    .asset_account_code
                    .as_deref()
                    .map_or(true, |code| asset.asset_account_code == code)
                && query
                    .service_from
                    .as_deref()
                    .map_or(true, |from| asset.service_start_date.as_str() >= from)
                && query
                    .service_to
                    .as_deref()
                    .map_or(true, |to| asset.service_start_date.as_str() <= to)
        })
        .collect();
    let start = match &query.cursor {
        None => 0,
        Some(cursor) => filtered
            .iter()
            .position(|asset| &asset.id == cursor)
            .map(|index| index + 1)
            .ok_or_else(|| {
                named_bad(
                    "invalid_cursor",
                    "invalid_cursor: curseur absent du registre filtré".to_owned(),
                )
            })?,
    };
    let page: Vec<&&AssetRow> = filtered
        .iter()
        .skip(start)
        .take(usize::try_from(limit).unwrap_or(50))
        .collect();
    let next_cursor = if start + page.len() < filtered.len() {
        page.last().map(|asset| asset.id.clone())
    } else {
        None
    };
    Ok(Json(json!({
        "tenant_id": tenant_id,
        "assets": page.iter().map(|asset| {
            asset.to_json(accumulated.get(&asset.id).copied().unwrap_or(0))
        }).collect::<Vec<_>>(),
        "total_count": filtered.len(),
        "next_cursor": next_cursor,
        "totals": register_totals(&assets, &accumulated),
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateAssetRequest {
    label: String,
    #[serde(default)]
    category: Option<String>,
    asset_account_code: String,
    depreciation_account_code: String,
    service_start_date: String,
    #[serde(deserialize_with = "de_xof")]
    gross_xof: i64,
    #[serde(default, deserialize_with = "de_xof_opt")]
    residual_xof: Option<i64>,
    duration_months: i64,
    #[serde(default)]
    document_id: Option<String>,
}

fn trimmed(value: &str) -> String {
    value.trim().to_owned()
}

/// `POST /tenants/{id}/assets` (scope hitl, audit `ASSET_CREATED`) :
/// saisie unitaire déclarée. Aucune écriture comptable créée.
pub(crate) async fn create_asset(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(tenant_id): Path<String>,
    Json(request): Json<CreateAssetRequest>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let values = AssetValues {
        label: trimmed(&request.label),
        category: trimmed(request.category.as_deref().unwrap_or("")),
        asset_account_code: trimmed(&request.asset_account_code),
        depreciation_account_code: trimmed(&request.depreciation_account_code),
        service_start_date: trimmed(&request.service_start_date),
        gross_xof: request.gross_xof,
        residual_xof: request.residual_xof.unwrap_or(0),
        duration_months: request.duration_months,
        document_id: request
            .document_id
            .as_deref()
            .map(trimmed)
            .filter(|id| !id.is_empty()),
    };
    validate_values(&values)?;
    let mut tx = state.pool.begin().await?;
    fiscal_identity::lock_tenant_third_parties(&mut tx, &tenant_id).await?;
    validate_asset_accounts_tx(&mut tx, &tenant_id, &values).await?;
    let id = Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO assets \
         (id, tenant_id, label, category, asset_account_code, depreciation_account_code, \
          service_start_date, gross_xof, residual_xof, duration_months, document_id, \
          status, created_at, updated_at, created_by) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, 'IN_SERVICE', \
                 CAST(CURRENT_TIMESTAMP AS TEXT), CAST(CURRENT_TIMESTAMP AS TEXT), $12)",
    )
    .bind(&id)
    .bind(&tenant_id)
    .bind(&values.label)
    .bind(&values.category)
    .bind(&values.asset_account_code)
    .bind(&values.depreciation_account_code)
    .bind(&values.service_start_date)
    .bind(values.gross_xof)
    .bind(values.residual_xof)
    .bind(i32::try_from(values.duration_months).unwrap_or(0))
    .bind(&values.document_id)
    .bind(&principal.actor_id)
    .execute(&mut *tx)
    .await?;
    write_audit(
        &mut tx,
        &principal,
        "ASSET_CREATED",
        "ASSET",
        &id,
        json!({
            "label": values.label,
            "category": values.category,
            "asset_account_code": values.asset_account_code,
            "depreciation_account_code": values.depreciation_account_code,
            "service_start_date": values.service_start_date,
            "gross_xof": values.gross_xof.to_string(),
            "residual_xof": values.residual_xof.to_string(),
            "duration_months": values.duration_months,
            "document_id": values.document_id,
        }),
    )
    .await?;
    let asset = asset_row_tx(&mut tx, &tenant_id, &id)
        .await?
        .ok_or_else(ApiError::internal)?;
    tx.commit().await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "tenant_id": tenant_id, "asset": asset.to_json(0) })),
    ))
}

/// Écritures vivantes liées à l'immobilisation (dotations brouillon
/// ou comptabilisées non extournées, cession vivante), pour les
/// refus nommés de modification/suppression.
async fn live_asset_entries_tx(
    tx: &mut Transaction<'_, Any>,
    tenant_id: &str,
    asset: &AssetRow,
) -> Result<Vec<(String, String, String)>, ApiError> {
    let rows = sqlx::query(
        "SELECT run.period_key AS period_key, e.id AS entry_id, e.status AS status \
         FROM asset_depreciations d \
         JOIN depreciation_runs run ON run.id = d.run_id AND run.tenant_id = d.tenant_id \
         JOIN journal_entries e ON e.tenant_id = d.tenant_id AND e.id = run.entry_id \
         WHERE d.tenant_id = $1 AND d.asset_id = $2 \
           AND NOT EXISTS (SELECT 1 FROM journal_entries r \
                           WHERE r.tenant_id = e.tenant_id AND r.reverses_entry_id = e.id \
                             AND r.status = 'POSTED') \
         ORDER BY run.period_key",
    )
    .bind(tenant_id)
    .bind(&asset.id)
    .fetch_all(&mut **tx)
    .await?;
    let mut entries: Vec<(String, String, String)> = rows
        .iter()
        .map(|row| {
            Ok((
                row.try_get::<String, _>("period_key")?,
                row.try_get::<String, _>("entry_id")?,
                row.try_get::<String, _>("status")?,
            ))
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;
    if asset.live_disposal() {
        if let (Some(entry_id), Some(status)) =
            (&asset.disposal_entry_id, &asset.disposal_entry_status)
        {
            entries.push((
                asset.disposed_on.clone().unwrap_or_default(),
                entry_id.clone(),
                status.clone(),
            ));
        }
    }
    Ok(entries)
}

fn entries_json(entries: &[(String, String, String)]) -> Value {
    json!(entries
        .iter()
        .map(|(period, entry_id, status)| json!({
            "period": period,
            "entry_id": entry_id,
            "status": status,
        }))
        .collect::<Vec<_>>())
}

/// `GET /tenants/{id}/assets/{asset_id}` (scope read) : fiche,
/// échéancier complet mois par mois (dotation, cumul, VNC, état
/// de génération du mois), cession enregistrée s'il y en a une.
pub(crate) async fn get_asset(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, asset_id)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let asset = asset_row(&state.pool, &tenant_id, &asset_id)
        .await?
        .ok_or_else(asset_not_found)?;
    let accumulated = accumulated_posted_map(&state.pool, &tenant_id).await?;
    // État de génération par mois pour cette immobilisation.
    let rows = sqlx::query(
        "SELECT run.period_key AS period_key, e.id AS entry_id, e.status AS status, \
                d.amount_xof AS amount_xof, \
                CASE WHEN EXISTS (SELECT 1 FROM journal_entries r \
                    WHERE r.tenant_id = e.tenant_id AND r.reverses_entry_id = e.id \
                      AND r.status = 'POSTED') THEN 1 ELSE 0 END AS reversed \
         FROM asset_depreciations d \
         JOIN depreciation_runs run ON run.id = d.run_id AND run.tenant_id = d.tenant_id \
         JOIN journal_entries e ON e.tenant_id = d.tenant_id AND e.id = run.entry_id \
         WHERE d.tenant_id = $1 AND d.asset_id = $2",
    )
    .bind(&tenant_id)
    .bind(&asset_id)
    .fetch_all(&state.pool)
    .await?;
    let mut runs: HashMap<String, (String, String, i64)> = HashMap::new();
    for row in rows {
        if row.try_get::<i32, _>("reversed")? == 0 {
            runs.insert(
                row.try_get::<String, _>("period_key")?,
                (
                    row.try_get::<String, _>("entry_id")?,
                    row.try_get::<String, _>("status")?,
                    row.try_get::<i64, _>("amount_xof")?,
                ),
            );
        }
    }
    let schedule: Vec<Value> = asset
        .schedule()
        .iter()
        .map(|line| {
            let run = runs.get(&line.period);
            json!({
                "period": line.period,
                "entry_date": line.entry_date,
                "days_in_service": line.days_in_service,
                "days_in_month": line.days_in_month,
                "amount_xof": line.amount_xof.to_string(),
                "cumulative_xof": line.cumulative_xof.to_string(),
                "net_book_value_xof": line.net_book_value_xof.to_string(),
                "generation_status": match run {
                    Some((_, status, _)) if status == "POSTED" => "POSTED",
                    Some(_) => "DRAFT",
                    None => "NOT_GENERATED",
                },
                "entry_id": run.map(|(entry_id, _, _)| entry_id.clone()),
                "generated_amount_xof": run.map(|(_, _, amount)| amount.to_string()),
            })
        })
        .collect();
    Ok(Json(json!({
        "tenant_id": tenant_id,
        "asset": asset.to_json(accumulated.get(&asset.id).copied().unwrap_or(0)),
        "schedule": schedule,
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PatchAssetRequest {
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    category: Option<String>,
    #[serde(default)]
    asset_account_code: Option<String>,
    #[serde(default)]
    depreciation_account_code: Option<String>,
    #[serde(default)]
    service_start_date: Option<String>,
    #[serde(default, deserialize_with = "de_xof_opt")]
    gross_xof: Option<i64>,
    #[serde(default, deserialize_with = "de_xof_opt")]
    residual_xof: Option<i64>,
    #[serde(default)]
    duration_months: Option<i64>,
    #[serde(default, deserialize_with = "de_double_option")]
    document_id: Option<Option<String>>,
}

/// `PATCH /tenants/{id}/assets/{asset_id}` (scope hitl, audit
/// `ASSET_UPDATED`) : descriptif toujours modifiable ; chiffré
/// refusé 409 nommé dès qu'une dotation comptabilisée (ou un
/// brouillon vivant aux montants figés) existe.
pub(crate) async fn patch_asset(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, asset_id)): Path<(String, String)>,
    Json(request): Json<PatchAssetRequest>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let mut tx = state.pool.begin().await?;
    fiscal_identity::lock_tenant_third_parties(&mut tx, &tenant_id).await?;
    let current = asset_row_tx(&mut tx, &tenant_id, &asset_id)
        .await?
        .ok_or_else(asset_not_found)?;
    let values = AssetValues {
        label: request
            .label
            .as_deref()
            .map(trimmed)
            .unwrap_or_else(|| current.label.clone()),
        category: request
            .category
            .as_deref()
            .map(trimmed)
            .unwrap_or_else(|| current.category.clone()),
        asset_account_code: request
            .asset_account_code
            .as_deref()
            .map(trimmed)
            .unwrap_or_else(|| current.asset_account_code.clone()),
        depreciation_account_code: request
            .depreciation_account_code
            .as_deref()
            .map(trimmed)
            .unwrap_or_else(|| current.depreciation_account_code.clone()),
        service_start_date: request
            .service_start_date
            .as_deref()
            .map(trimmed)
            .unwrap_or_else(|| current.service_start_date.clone()),
        gross_xof: request.gross_xof.unwrap_or(current.gross_xof),
        residual_xof: request.residual_xof.unwrap_or(current.residual_xof),
        duration_months: request.duration_months.unwrap_or(current.duration_months),
        document_id: match &request.document_id {
            None => current.document_id.clone(),
            Some(None) => None,
            Some(Some(id)) => Some(trimmed(id)).filter(|id| !id.is_empty()),
        },
    };
    validate_values(&values)?;
    let numeric_changed = values.asset_account_code != current.asset_account_code
        || values.depreciation_account_code != current.depreciation_account_code
        || values.service_start_date != current.service_start_date
        || values.gross_xof != current.gross_xof
        || values.residual_xof != current.residual_xof
        || values.duration_months != current.duration_months;
    if numeric_changed {
        let entries = live_asset_entries_tx(&mut tx, &tenant_id, &current).await?;
        if !entries.is_empty() {
            let names = entries
                .iter()
                .map(|(period, entry_id, status)| format!("{period} {entry_id} ({status})"))
                .collect::<Vec<_>>()
                .join(", ");
            return Err(named_conflict(
                "asset_locked_by_depreciation",
                format!(
                    "asset_locked_by_depreciation: champs chiffrés de « {} » verrouillés par les écritures {names} ; corriger par sortie puis nouvelle immobilisation",
                    current.label
                ),
            )
            .with_detail(json!({
                "code": "asset_locked_by_depreciation",
                "entries": entries_json(&entries),
            })));
        }
    }
    validate_asset_accounts_tx(&mut tx, &tenant_id, &values).await?;
    sqlx::query(
        "UPDATE assets SET label = $1, category = $2, asset_account_code = $3, \
         depreciation_account_code = $4, service_start_date = $5, gross_xof = $6, \
         residual_xof = $7, duration_months = $8, document_id = $9, \
         updated_at = CAST(CURRENT_TIMESTAMP AS TEXT) \
         WHERE tenant_id = $10 AND id = $11",
    )
    .bind(&values.label)
    .bind(&values.category)
    .bind(&values.asset_account_code)
    .bind(&values.depreciation_account_code)
    .bind(&values.service_start_date)
    .bind(values.gross_xof)
    .bind(values.residual_xof)
    .bind(i32::try_from(values.duration_months).unwrap_or(0))
    .bind(&values.document_id)
    .bind(&tenant_id)
    .bind(&asset_id)
    .execute(&mut *tx)
    .await?;
    write_audit(
        &mut tx,
        &principal,
        "ASSET_UPDATED",
        "ASSET",
        &asset_id,
        json!({
            "before": {
                "label": current.label,
                "category": current.category,
                "asset_account_code": current.asset_account_code,
                "depreciation_account_code": current.depreciation_account_code,
                "service_start_date": current.service_start_date,
                "gross_xof": current.gross_xof.to_string(),
                "residual_xof": current.residual_xof.to_string(),
                "duration_months": current.duration_months,
                "document_id": current.document_id,
            },
            "after": {
                "label": values.label,
                "category": values.category,
                "asset_account_code": values.asset_account_code,
                "depreciation_account_code": values.depreciation_account_code,
                "service_start_date": values.service_start_date,
                "gross_xof": values.gross_xof.to_string(),
                "residual_xof": values.residual_xof.to_string(),
                "duration_months": values.duration_months,
                "document_id": values.document_id,
            },
        }),
    )
    .await?;
    let asset = asset_row_tx(&mut tx, &tenant_id, &asset_id)
        .await?
        .ok_or_else(ApiError::internal)?;
    tx.commit().await?;
    let accumulated = accumulated_posted_map(&state.pool, &tenant_id).await?;
    Ok(Json(json!({
        "tenant_id": tenant_id,
        "asset": asset.to_json(accumulated.get(&asset.id).copied().unwrap_or(0)),
    })))
}

/// `DELETE /tenants/{id}/assets/{asset_id}` (scope hitl, audit
/// `ASSET_DELETED`) : seulement sans dotation ni cession vivante.
pub(crate) async fn delete_asset(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, asset_id)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let mut tx = state.pool.begin().await?;
    fiscal_identity::lock_tenant_third_parties(&mut tx, &tenant_id).await?;
    let current = asset_row_tx(&mut tx, &tenant_id, &asset_id)
        .await?
        .ok_or_else(asset_not_found)?;
    let entries = live_asset_entries_tx(&mut tx, &tenant_id, &current).await?;
    if !entries.is_empty() {
        let names = entries
            .iter()
            .map(|(period, entry_id, status)| format!("{period} {entry_id} ({status})"))
            .collect::<Vec<_>>()
            .join(", ");
        return Err(named_conflict(
            "asset_has_depreciation",
            format!(
                "asset_has_depreciation: « {} » a des écritures vivantes {names}, suppression refusée",
                current.label
            ),
        )
        .with_detail(json!({
            "code": "asset_has_depreciation",
            "entries": entries_json(&entries),
        })));
    }
    // Détail des runs extournés : liens morts, supprimés avec la
    // fiche (les écritures et extournes restent au grand livre).
    sqlx::query("DELETE FROM asset_depreciations WHERE tenant_id = $1 AND asset_id = $2")
        .bind(&tenant_id)
        .bind(&asset_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM assets WHERE tenant_id = $1 AND id = $2")
        .bind(&tenant_id)
        .bind(&asset_id)
        .execute(&mut *tx)
        .await?;
    write_audit(
        &mut tx,
        &principal,
        "ASSET_DELETED",
        "ASSET",
        &asset_id,
        json!({
            "label": current.label,
            "asset_account_code": current.asset_account_code,
            "gross_xof": current.gross_xof.to_string(),
        }),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(json!({
        "tenant_id": tenant_id,
        "asset_id": asset_id,
        "deleted": true,
    })))
}

fn csv_escape(value: &str) -> String {
    if value.contains([';', '"', '\n', '\r']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_owned()
    }
}

/// `GET /tenants/{id}/assets.csv` (scope read) : registre complet,
/// mêmes chiffres que l'écran.
pub(crate) async fn assets_csv(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(tenant_id): Path<String>,
) -> Result<Response, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let assets = list_asset_rows(&state.pool, &tenant_id).await?;
    let accumulated = accumulated_posted_map(&state.pool, &tenant_id).await?;
    let mut body = String::from(
        "libelle;categorie;compte_immobilisation;compte_amortissement;mise_en_service;\
         valeur_brute_xof;valeur_residuelle_xof;duree_mois;statut;amortissements_cumules_xof;\
         valeur_nette_comptable_xof;cession_le;prix_cession_xof\n",
    );
    for asset in &assets {
        let cumul = accumulated.get(&asset.id).copied().unwrap_or(0);
        let vnc = if asset.effective_status() == "DISPOSED" {
            0
        } else {
            asset.gross_xof - cumul
        };
        let live = asset.live_disposal();
        body.push_str(&format!(
            "{};{};{};{};{};{};{};{};{};{};{};{};{}\n",
            csv_escape(&asset.label),
            csv_escape(&asset.category),
            asset.asset_account_code,
            asset.depreciation_account_code,
            asset.service_start_date,
            asset.gross_xof,
            asset.residual_xof,
            asset.duration_months,
            asset.effective_status(),
            cumul,
            vnc,
            if live {
                asset.disposed_on.as_deref().unwrap_or("")
            } else {
                ""
            },
            if live {
                asset
                    .disposal_price_xof
                    .map(|v| v.to_string())
                    .unwrap_or_default()
            } else {
                String::new()
            },
        ));
    }
    Ok((
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8".to_owned()),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"immobilisations.csv\"".to_owned(),
            ),
        ],
        body,
    )
        .into_response())
}

/// `GET /tenants/{id}/assets/controls` (scope read) : par compte
/// d'immobilisation, valeurs brutes du parc en service contre
/// solde POSTED du compte. Écart = avertissement, jamais blocage.
pub(crate) async fn asset_controls(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(tenant_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let assets = list_asset_rows(&state.pool, &tenant_id).await?;
    let mut register: BTreeMap<String, i128> = BTreeMap::new();
    for asset in &assets {
        if asset.effective_status() == "IN_SERVICE" {
            *register
                .entry(asset.asset_account_code.clone())
                .or_default() += i128::from(asset.gross_xof);
        }
    }
    // Soldes POSTED des comptes 2xx imputables (hors 28x/29x).
    let rows = sqlx::query(
        "SELECT l.account_code AS account_code, \
                CAST(COALESCE(SUM(l.debit - l.credit), 0) AS BIGINT) AS balance_xof \
         FROM journal_lines l \
         JOIN journal_entries e ON e.tenant_id = l.tenant_id AND e.id = l.entry_id \
         WHERE l.tenant_id = $1 AND e.status = 'POSTED' \
           AND l.account_code LIKE '2%' \
           AND l.account_code NOT LIKE '28%' AND l.account_code NOT LIKE '29%' \
         GROUP BY l.account_code",
    )
    .bind(&tenant_id)
    .fetch_all(&state.pool)
    .await?;
    let mut ledger: BTreeMap<String, i128> = BTreeMap::new();
    for row in rows {
        ledger.insert(
            row.try_get::<String, _>("account_code")?,
            i128::from(row.try_get::<i64, _>("balance_xof")?),
        );
    }
    let mut accounts: Vec<String> = register.keys().chain(ledger.keys()).cloned().collect();
    accounts.sort();
    accounts.dedup();
    let mut controls = Vec::new();
    for account in accounts {
        let register_gross = register.get(&account).copied().unwrap_or(0);
        let ledger_balance = ledger.get(&account).copied().unwrap_or(0);
        let gap = register_gross - ledger_balance;
        if gap != 0 {
            controls.push(json!({
                "code": "ASSET_REGISTER_LEDGER_GAP",
                "severity": "WARNING",
                "account_code": account,
                "register_gross_xof": register_gross.to_string(),
                "ledger_balance_xof": ledger_balance.to_string(),
                "gap_xof": gap.to_string(),
                "screen": "immobilisations",
                "message": format!(
                    "Compte {account} : registre {register_gross} XOF, grand livre {ledger_balance} XOF, écart {gap} XOF (des immobilisations peuvent exister hors registre)"
                ),
            }));
        }
    }
    Ok(Json(json!({
        "tenant_id": tenant_id,
        "controls": controls,
    })))
}

// ---------------------------------------------------------------------------
// Dotation mensuelle : aperçu, brouillon, comptabilisation
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct MonthLine {
    asset_id: String,
    label: String,
    asset_account_code: String,
    depreciation_account_code: String,
    amount_xof: i64,
    cumulative_before_xof: i64,
    cumulative_after_xof: i64,
    net_book_value_after_xof: i64,
}

impl MonthLine {
    fn to_json(&self) -> Value {
        json!({
            "asset_id": self.asset_id,
            "label": self.label,
            "asset_account_code": self.asset_account_code,
            "depreciation_account_code": self.depreciation_account_code,
            "amount_xof": self.amount_xof.to_string(),
            "cumulative_before_xof": self.cumulative_before_xof.to_string(),
            "cumulative_after_xof": self.cumulative_after_xof.to_string(),
            "net_book_value_after_xof": self.net_book_value_after_xof.to_string(),
        })
    }
}

#[derive(Clone, Debug)]
struct MonthPreview {
    lines: Vec<MonthLine>,
    excluded: Vec<Value>,
    total_xof: i128,
    by_account: BTreeMap<String, i128>,
}

/// Aperçu calculé du mois depuis le registre relu : aucune
/// écriture, exclues nommées avec motif.
fn month_preview(assets: &[AssetRow], period: &str) -> MonthPreview {
    let (month_first, month_last) = periods::period_bounds(period).unwrap_or_default();
    let mut preview = MonthPreview {
        lines: Vec::new(),
        excluded: Vec::new(),
        total_xof: 0,
        by_account: BTreeMap::new(),
    };
    for asset in assets {
        let excluded = |code: &str, reason: String| {
            json!({
                "asset_id": asset.id,
                "label": asset.label,
                "reason_code": code,
                "reason": reason,
            })
        };
        if asset.service_start_date > month_last {
            preview.excluded.push(excluded(
                "NOT_YET_IN_SERVICE",
                format!(
                    "pas encore en service (mise en service le {})",
                    asset.service_start_date
                ),
            ));
            continue;
        }
        if let Some(disposed_on) = asset.schedule_disposed_on() {
            if disposed_on <= month_first.as_str() {
                preview.excluded.push(excluded(
                    "DISPOSED",
                    format!("cédée le {disposed_on}, aucune dotation après la cession"),
                ));
                continue;
            }
        }
        let schedule = asset.schedule();
        match schedule.iter().find(|line| line.period == period) {
            Some(line) => {
                preview.total_xof += i128::from(line.amount_xof);
                *preview
                    .by_account
                    .entry(asset.depreciation_account_code.clone())
                    .or_default() += i128::from(line.amount_xof);
                preview.lines.push(MonthLine {
                    asset_id: asset.id.clone(),
                    label: asset.label.clone(),
                    asset_account_code: asset.asset_account_code.clone(),
                    depreciation_account_code: asset.depreciation_account_code.clone(),
                    amount_xof: line.amount_xof,
                    cumulative_before_xof: line.cumulative_xof - line.amount_xof,
                    cumulative_after_xof: line.cumulative_xof,
                    net_book_value_after_xof: line.net_book_value_xof,
                });
            }
            None => {
                preview.excluded.push(excluded(
                    "FULLY_DEPRECIATED",
                    "entièrement amortie avant ce mois".to_owned(),
                ));
            }
        }
    }
    preview
}

#[derive(Clone, Debug)]
struct RunRow {
    id: String,
    entry_id: String,
    entry_status: String,
    entry_date: String,
    journal_code: String,
    total_xof: i64,
    reversed: bool,
}

async fn run_row_tx(
    tx: &mut Transaction<'_, Any>,
    tenant_id: &str,
    period: &str,
) -> Result<Option<RunRow>, ApiError> {
    let row = sqlx::query(
        "SELECT run.id AS id, run.entry_id AS entry_id, run.total_xof AS total_xof, \
                e.status AS entry_status, e.entry_date AS entry_date, \
                e.journal_code AS journal_code, \
                CASE WHEN EXISTS (SELECT 1 FROM journal_entries r \
                    WHERE r.tenant_id = e.tenant_id AND r.reverses_entry_id = e.id \
                      AND r.status = 'POSTED') THEN 1 ELSE 0 END AS reversed \
         FROM depreciation_runs run \
         JOIN journal_entries e ON e.tenant_id = run.tenant_id AND e.id = run.entry_id \
         WHERE run.tenant_id = $1 AND run.period_key = $2",
    )
    .bind(tenant_id)
    .bind(period)
    .fetch_optional(&mut **tx)
    .await?;
    match row {
        Some(row) => Ok(Some(RunRow {
            id: row.try_get("id")?,
            entry_id: row.try_get("entry_id")?,
            entry_status: row.try_get("entry_status")?,
            entry_date: row.try_get("entry_date")?,
            journal_code: row.try_get("journal_code")?,
            total_xof: row.try_get("total_xof")?,
            reversed: row.try_get::<i32, _>("reversed")? != 0,
        })),
        None => Ok(None),
    }
}

fn month_json(
    tenant_id: &str,
    period: &str,
    status: &str,
    run: Option<&RunRow>,
    preview: &MonthPreview,
    reversed_entry_id: Option<&str>,
) -> Value {
    let (_, entry_date) = periods::period_bounds(period).unwrap_or_default();
    json!({
        "tenant_id": tenant_id,
        "period": period,
        "entry_date": run.map(|run| run.entry_date.clone()).unwrap_or(entry_date),
        "status": status,
        "entry_id": run.map(|run| run.entry_id.clone()),
        "journal_code": run.map(|run| run.journal_code.clone()),
        "reversed_entry_id": reversed_entry_id,
        "total_xof": preview.total_xof.to_string(),
        "lines": preview.lines.iter().map(MonthLine::to_json).collect::<Vec<_>>(),
        "excluded": preview.excluded,
        "by_depreciation_account": preview.by_account.iter()
            .filter(|(_, total)| **total != 0)
            .map(|(account, total)| json!({
                "account_code": account,
                "total_xof": total.to_string(),
            })).collect::<Vec<_>>(),
    })
}

/// Lignes relues d'un run vivant (détail persisté, pas recalculé).
async fn run_preview_tx(
    tx: &mut Transaction<'_, Any>,
    tenant_id: &str,
    run: &RunRow,
) -> Result<MonthPreview, ApiError> {
    let rows = sqlx::query(
        "SELECT d.asset_id AS asset_id, d.amount_xof AS amount_xof, \
                a.label AS label, a.asset_account_code AS asset_account_code, \
                a.depreciation_account_code AS depreciation_account_code, \
                a.gross_xof AS gross_xof, a.residual_xof AS residual_xof, \
                a.duration_months AS duration_months, \
                a.service_start_date AS service_start_date, \
                a.disposed_on AS disposed_on, a.disposal_entry_id AS disposal_entry_id, \
                e.status AS disposal_entry_status, \
                e.tax_context_json AS disposal_context \
         FROM asset_depreciations d \
         JOIN assets a ON a.tenant_id = d.tenant_id AND a.id = d.asset_id \
         LEFT JOIN journal_entries e \
           ON e.tenant_id = a.tenant_id AND e.id = a.disposal_entry_id \
         WHERE d.tenant_id = $1 AND d.run_id = $2 \
         ORDER BY a.service_start_date, a.label, a.id",
    )
    .bind(tenant_id)
    .bind(&run.id)
    .fetch_all(&mut **tx)
    .await?;
    let mut preview = MonthPreview {
        lines: Vec::new(),
        excluded: Vec::new(),
        total_xof: 0,
        by_account: BTreeMap::new(),
    };
    for row in rows {
        let amount: i64 = row.try_get("amount_xof")?;
        let gross: i64 = row.try_get("gross_xof")?;
        let residual: i64 = row.try_get("residual_xof")?;
        let duration: i64 = row.try_get::<i32, _>("duration_months")?.into();
        let start: String = row.try_get("service_start_date")?;
        // Cumul d'échéancier avant ce mois, pour l'affichage ; le
        // montant du mois, lui, est celui persisté.
        let period = &run.entry_date[0..7];
        let mut disposed_on: Option<String> = row.try_get("disposed_on")?;
        if row
            .try_get::<Option<String>, _>("disposal_entry_status")?
            .as_deref()
            == Some("DRAFT")
        {
            let context: Option<String> = row.try_get("disposal_context")?;
            disposed_on = disposal_context_fields(context.as_deref())
                .0
                .or(disposed_on);
        }
        let schedule =
            depreciation_schedule(gross, residual, duration, &start, disposed_on.as_deref());
        let cumulative_after = schedule
            .iter()
            .find(|line| line.period == period)
            .map(|line| line.cumulative_xof)
            .unwrap_or(amount);
        preview.total_xof += i128::from(amount);
        *preview
            .by_account
            .entry(row.try_get::<String, _>("depreciation_account_code")?)
            .or_default() += i128::from(amount);
        preview.lines.push(MonthLine {
            asset_id: row.try_get("asset_id")?,
            label: row.try_get("label")?,
            asset_account_code: row.try_get("asset_account_code")?,
            depreciation_account_code: row.try_get("depreciation_account_code")?,
            amount_xof: amount,
            cumulative_before_xof: cumulative_after - amount,
            cumulative_after_xof: cumulative_after,
            net_book_value_after_xof: gross - cumulative_after,
        });
    }
    Ok(preview)
}

fn parse_depreciation_period(period: &str) -> Result<(String, String), ApiError> {
    periods::period_bounds(period).ok_or_else(|| {
        named_bad(
            "invalid_period",
            format!("invalid_period: période « {period} » invalide (YYYY-MM attendu)"),
        )
    })
}

/// `GET /tenants/{id}/depreciations/{period}` (scope read) : aperçu
/// calculé si le mois n'est pas généré, brouillon ou écriture
/// comptabilisée sinon. N'écrit rien.
pub(crate) async fn get_depreciation_month(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, period)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    require_tenant_path(&principal, &tenant_id)?;
    parse_depreciation_period(&period)?;
    let mut tx = state.pool.begin().await?;
    let run = run_row_tx(&mut tx, &tenant_id, &period).await?;
    let body = match &run {
        Some(run) if !run.reversed => {
            let preview = run_preview_tx(&mut tx, &tenant_id, run).await?;
            let status = if run.entry_status == "POSTED" {
                "POSTED"
            } else {
                "DRAFT"
            };
            month_json(&tenant_id, &period, status, Some(run), &preview, None)
        }
        _ => {
            let assets = list_asset_rows_tx(&mut tx, &tenant_id).await?;
            let preview = month_preview(&assets, &period);
            month_json(
                &tenant_id,
                &period,
                "PREVIEW",
                None,
                &preview,
                run.as_ref().map(|run| run.entry_id.as_str()),
            )
        }
    };
    tx.rollback().await?;
    Ok(Json(body))
}

async fn misc_journal_code_tx(
    tx: &mut Transaction<'_, Any>,
    tenant_id: &str,
) -> Result<String, ApiError> {
    let code: Option<String> = sqlx::query_scalar(
        "SELECT code FROM journal_codes \
         WHERE tenant_id = $1 AND kind = 'MISC' AND is_active = 1 \
         ORDER BY CASE WHEN code = 'OD' THEN 0 ELSE 1 END, code",
    )
    .bind(tenant_id)
    .fetch_optional(&mut **tx)
    .await?;
    code.ok_or_else(|| {
        named_conflict(
            "misc_journal_missing",
            "misc_journal_missing: aucun journal d'opérations diverses (kind MISC, OD) actif pour ce dossier"
                .to_owned(),
        )
    })
}

async fn insert_draft_entry_tx(
    tx: &mut Transaction<'_, Any>,
    tenant_id: &str,
    journal_code: &str,
    entry_date: &str,
    description: &str,
    context: Value,
    lines: &[CorrectionLine],
) -> Result<String, ApiError> {
    validate_lines(lines)?;
    validate_accounts(tx, tenant_id, lines).await?;
    let entry_id = Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO journal_entries \
         (id, tenant_id, journal_code, entry_date, description, status, document_id, \
          extraction_id, reverses_entry_id, confidence_bp, tax_context_json, created_at, posted_at) \
         VALUES ($1, $2, $3, $4, $5, 'DRAFT', NULL, NULL, NULL, NULL, $6, \
                 CAST(CURRENT_TIMESTAMP AS TEXT), NULL)",
    )
    .bind(&entry_id)
    .bind(tenant_id)
    .bind(journal_code)
    .bind(entry_date)
    .bind(description)
    .bind(context.to_string())
    .execute(&mut **tx)
    .await?;
    insert_lines(tx, tenant_id, &entry_id, lines).await?;
    Ok(entry_id)
}

fn entry_lines_json(lines: &[CorrectionLine]) -> Value {
    json!(lines
        .iter()
        .map(|line| json!({
            "account_code": line.account_code,
            "debit_xof": line.debit.to_string(),
            "credit_xof": line.credit.to_string(),
            "label": line.label,
        }))
        .collect::<Vec<_>>())
}

/// `POST /tenants/{id}/depreciations/{period}` (scope hitl, audit
/// `DEPRECIATION_DRAFTED`) : crée le brouillon OD du mois. 409 si
/// déjà généré (écriture nommée), mois clos ou hors exercice.
pub(crate) async fn create_depreciation_draft(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, period)): Path<(String, String)>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let (_, entry_date) = parse_depreciation_period(&period)?;
    let mut tx = state.pool.begin().await?;
    fiscal_identity::lock_tenant_third_parties(&mut tx, &tenant_id).await?;
    let existing = run_row_tx(&mut tx, &tenant_id, &period).await?;
    if let Some(run) = &existing {
        if !run.reversed {
            return Err(named_conflict(
                "depreciation_already_generated",
                format!(
                    "depreciation_already_generated: dotations de {period} déjà générées par l'écriture {} ({}) ; comptabiliser puis extourner pour régénérer",
                    run.entry_id, run.entry_status
                ),
            )
            .with_detail(json!({
                "code": "depreciation_already_generated",
                "period": period,
                "entry_id": run.entry_id,
                "entry_status": run.entry_status,
            })));
        }
    }
    fiscal_years::ensure_entry_date_allowed_tx(&mut tx, &tenant_id, &entry_date).await?;
    periods::ensure_period_open_tx(&mut tx, &tenant_id, &entry_date).await?;
    let assets = list_asset_rows_tx(&mut tx, &tenant_id).await?;
    let preview = month_preview(&assets, &period);
    if preview.total_xof <= 0 {
        return Err(named_conflict(
            "depreciation_nothing_to_generate",
            format!(
                "depreciation_nothing_to_generate: aucune dotation à générer pour {period} (total 0 XOF)"
            ),
        )
        .with_detail(json!({
            "code": "depreciation_nothing_to_generate",
            "period": period,
            "excluded": preview.excluded,
        })));
    }
    let total = i64::try_from(preview.total_xof).map_err(|_| {
        named_bad(
            "depreciation_total_overflow",
            "depreciation_total_overflow: total des dotations hors limites i64".to_owned(),
        )
    })?;
    if account_postable_tx(&mut tx, DEPRECIATION_EXPENSE_ACCOUNT).await? != Some(true) {
        return Err(named_bad(
            "non_postable_depreciation_expense_account",
            format!(
                "non_postable_depreciation_expense_account: compte {DEPRECIATION_EXPENSE_ACCOUNT} inconnu ou non imputable au catalogue"
            ),
        ));
    }
    let journal_code = misc_journal_code_tx(&mut tx, &tenant_id).await?;
    let mut lines = vec![CorrectionLine {
        account_code: DEPRECIATION_EXPENSE_ACCOUNT.to_owned(),
        debit: total,
        credit: 0,
        line_role: "OTHER".to_owned(),
        third_party_id: None,
        label: Some(format!("Dotations aux amortissements — {period}")),
        tax_rule_id: None,
    }];
    for (account, account_total) in &preview.by_account {
        if *account_total == 0 {
            continue;
        }
        lines.push(CorrectionLine {
            account_code: account.clone(),
            debit: 0,
            credit: i64::try_from(*account_total).map_err(|_| ApiError::internal())?,
            line_role: "OTHER".to_owned(),
            third_party_id: None,
            label: Some(format!("Amortissements — {period}")),
            tax_rule_id: None,
        });
    }
    let entry_id = insert_draft_entry_tx(
        &mut tx,
        &tenant_id,
        &journal_code,
        &entry_date,
        &format!("Dotations aux amortissements — {period}"),
        json!({
            "depreciation": {
                "period": period,
                "asset_count": preview.lines.len(),
            }
        }),
        &lines,
    )
    .await?;
    // Run courant : insertion, ou remplacement du pointeur après
    // extourne (détail mort supprimé, historique au grand livre).
    let run_id = match &existing {
        Some(run) => {
            sqlx::query("DELETE FROM asset_depreciations WHERE tenant_id = $1 AND run_id = $2")
                .bind(&tenant_id)
                .bind(&run.id)
                .execute(&mut *tx)
                .await?;
            sqlx::query(
                "UPDATE depreciation_runs SET entry_id = $1, total_xof = $2, \
                 created_at = CAST(CURRENT_TIMESTAMP AS TEXT), created_by = $3 \
                 WHERE tenant_id = $4 AND id = $5",
            )
            .bind(&entry_id)
            .bind(total)
            .bind(&principal.actor_id)
            .bind(&tenant_id)
            .bind(&run.id)
            .execute(&mut *tx)
            .await?;
            run.id.clone()
        }
        None => {
            let run_id = Uuid::new_v4().to_string();
            sqlx::query(
                "INSERT INTO depreciation_runs \
                 (id, tenant_id, period_key, entry_id, total_xof, created_at, created_by) \
                 VALUES ($1, $2, $3, $4, $5, CAST(CURRENT_TIMESTAMP AS TEXT), $6)",
            )
            .bind(&run_id)
            .bind(&tenant_id)
            .bind(&period)
            .bind(&entry_id)
            .bind(total)
            .bind(&principal.actor_id)
            .execute(&mut *tx)
            .await?;
            run_id
        }
    };
    for line in &preview.lines {
        sqlx::query(
            "INSERT INTO asset_depreciations \
             (id, tenant_id, run_id, asset_id, amount_xof, created_at) \
             VALUES ($1, $2, $3, $4, $5, CAST(CURRENT_TIMESTAMP AS TEXT))",
        )
        .bind(Uuid::new_v4().to_string())
        .bind(&tenant_id)
        .bind(&run_id)
        .bind(&line.asset_id)
        .bind(line.amount_xof)
        .execute(&mut *tx)
        .await?;
    }
    write_audit(
        &mut tx,
        &principal,
        "DEPRECIATION_DRAFTED",
        "DEPRECIATION_RUN",
        &run_id,
        json!({
            "period": period,
            "entry_id": entry_id,
            "journal_code": journal_code,
            "entry_date": entry_date,
            "total_xof": total.to_string(),
            "asset_count": preview.lines.len(),
        }),
    )
    .await?;
    let run = run_row_tx(&mut tx, &tenant_id, &period)
        .await?
        .ok_or_else(ApiError::internal)?;
    let body = month_json(&tenant_id, &period, "DRAFT", Some(&run), &preview, None);
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(body)))
}

/// `POST /tenants/{id}/depreciations/{period}/post` (scope hitl,
/// audit `DEPRECIATION_POSTED`) : comptabilise le brouillon du
/// mois, verrous revérifiés, double envoi 409 nommé.
pub(crate) async fn post_depreciation(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, period)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
    require_tenant_path(&principal, &tenant_id)?;
    parse_depreciation_period(&period)?;
    let mut tx = state.pool.begin().await?;
    fiscal_identity::lock_tenant_third_parties(&mut tx, &tenant_id).await?;
    let run = run_row_tx(&mut tx, &tenant_id, &period)
        .await?
        .filter(|run| !run.reversed)
        .ok_or_else(|| {
            named_conflict(
                "depreciation_not_generated",
                format!(
                    "depreciation_not_generated: aucune dotation générée pour {period} à comptabiliser"
                ),
            )
        })?;
    if run.entry_status == "POSTED" {
        return Err(named_conflict(
            "depreciation_already_posted",
            format!(
                "depreciation_already_posted: dotations de {period} déjà comptabilisées par l'écriture {}",
                run.entry_id
            ),
        )
        .with_detail(json!({
            "code": "depreciation_already_posted",
            "period": period,
            "entry_id": run.entry_id,
        })));
    }
    fiscal_years::ensure_entry_date_allowed_tx(&mut tx, &tenant_id, &run.entry_date).await?;
    periods::ensure_period_open_tx(&mut tx, &tenant_id, &run.entry_date).await?;
    let lines = load_lines(&mut tx, &tenant_id, &run.entry_id).await?;
    validate_lines(&lines)?;
    validate_accounts(&mut tx, &tenant_id, &lines).await?;
    let updated = sqlx::query(
        "UPDATE journal_entries \
         SET status = 'POSTED', posted_at = CAST(CURRENT_TIMESTAMP AS TEXT) \
         WHERE tenant_id = $1 AND id = $2 AND status = 'DRAFT'",
    )
    .bind(&tenant_id)
    .bind(&run.entry_id)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(named_conflict(
            "depreciation_already_posted",
            format!("depreciation_already_posted: dotations de {period} déjà comptabilisées"),
        ));
    }
    write_audit(
        &mut tx,
        &principal,
        "DEPRECIATION_POSTED",
        "DEPRECIATION_RUN",
        &run.id,
        json!({
            "period": period,
            "entry_id": run.entry_id,
            "journal_code": run.journal_code,
            "entry_date": run.entry_date,
            "total_xof": run.total_xof.to_string(),
        }),
    )
    .await?;
    let preview = run_preview_tx(&mut tx, &tenant_id, &run).await?;
    let posted_run = RunRow {
        entry_status: "POSTED".to_owned(),
        ..run
    };
    let body = month_json(
        &tenant_id,
        &period,
        "POSTED",
        Some(&posted_run),
        &preview,
        None,
    );
    tx.commit().await?;
    Ok(Json(body))
}

// ---------------------------------------------------------------------------
// Cession : brouillon, comptabilisation
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DisposalRequest {
    disposed_on: String,
    #[serde(deserialize_with = "de_xof")]
    price_xof: i64,
    settlement_account_code: String,
}

/// Lignes de l'écriture de cession, sans ligne à zéro, équilibrées
/// par construction (VNC + cumul = brute ; prix des deux côtés).
fn disposal_lines(
    asset: &AssetRow,
    accumulated_xof: i64,
    net_book_value_xof: i64,
    price_xof: i64,
    settlement_account_code: &str,
) -> Vec<CorrectionLine> {
    let line = |account: &str, debit: i64, credit: i64, label: String| CorrectionLine {
        account_code: account.to_owned(),
        debit,
        credit,
        line_role: "OTHER".to_owned(),
        third_party_id: None,
        label: Some(label),
        tax_rule_id: None,
    };
    let mut lines = Vec::new();
    if net_book_value_xof > 0 {
        lines.push(line(
            DISPOSAL_BOOK_VALUE_ACCOUNT,
            net_book_value_xof,
            0,
            format!("Valeur comptable de cession — {}", asset.label),
        ));
    }
    if accumulated_xof > 0 {
        lines.push(line(
            &asset.depreciation_account_code,
            accumulated_xof,
            0,
            format!("Amortissements cumulés — {}", asset.label),
        ));
    }
    lines.push(line(
        &asset.asset_account_code,
        0,
        asset.gross_xof,
        format!("Sortie d'immobilisation — {}", asset.label),
    ));
    if price_xof > 0 {
        lines.push(line(
            settlement_account_code,
            price_xof,
            0,
            format!("Prix de cession — {}", asset.label),
        ));
        lines.push(line(
            DISPOSAL_PROCEEDS_ACCOUNT,
            0,
            price_xof,
            format!("Produit de cession — {}", asset.label),
        ));
    }
    lines
}

/// `POST /tenants/{id}/assets/{asset_id}/disposal` (scope hitl,
/// audit `ASSET_DISPOSAL_DRAFTED`) : crée le brouillon de cession
/// sur OD. 409 si déjà cédée (brouillon compris), hors exercice,
/// mois clos, ou dotation du mois déjà générée pour un autre
/// montant que le prorata de cession.
pub(crate) async fn create_disposal_draft(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, asset_id)): Path<(String, String)>,
    Json(request): Json<DisposalRequest>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let disposed_on = trimmed(&request.disposed_on);
    let settlement = trimmed(&request.settlement_account_code);
    if !valid_report_date(&disposed_on) {
        return Err(named_bad(
            "invalid_disposed_on",
            format!(
                "invalid_disposed_on: date de cession « {disposed_on} » invalide (YYYY-MM-DD attendu)"
            ),
        ));
    }
    if request.price_xof < 0 || request.price_xof > MAX_GROSS_XOF {
        return Err(named_bad(
            "invalid_disposal_price",
            "invalid_disposal_price: prix de cession positif ou nul requis (0 = mise au rebut)"
                .to_owned(),
        ));
    }
    if !(settlement.starts_with('4') || settlement.starts_with('5')) {
        return Err(named_bad(
            "invalid_settlement_account",
            format!(
                "invalid_settlement_account: compte de règlement {settlement} hors classe 4 et 5"
            ),
        ));
    }
    let mut tx = state.pool.begin().await?;
    fiscal_identity::lock_tenant_third_parties(&mut tx, &tenant_id).await?;
    let asset = asset_row_tx(&mut tx, &tenant_id, &asset_id)
        .await?
        .ok_or_else(asset_not_found)?;
    if asset.live_disposal() {
        return Err(named_conflict(
            "asset_already_disposed",
            format!(
                "asset_already_disposed: « {} » a déjà une cession {} par l'écriture {} ({})",
                asset.label,
                asset.disposed_on.as_deref().unwrap_or(""),
                asset.disposal_entry_id.as_deref().unwrap_or(""),
                asset.disposal_entry_status.as_deref().unwrap_or("")
            ),
        )
        .with_detail(json!({
            "code": "asset_already_disposed",
            "entry_id": asset.disposal_entry_id,
            "entry_status": asset.disposal_entry_status,
            "disposed_on": asset.disposed_on,
        })));
    }
    if disposed_on < asset.service_start_date {
        return Err(named_bad(
            "disposal_before_service_start",
            format!(
                "disposal_before_service_start: cession le {disposed_on} avant la mise en service le {}",
                asset.service_start_date
            ),
        ));
    }
    match account_postable_tx(&mut tx, &settlement).await? {
        None => {
            return Err(named_bad(
                "unknown_settlement_account",
                format!("unknown_settlement_account: compte de règlement {settlement} inconnu"),
            ))
        }
        Some(false) => {
            return Err(named_bad(
                "non_postable_settlement_account",
                format!(
                "non_postable_settlement_account: compte de règlement {settlement} non imputable"
            ),
            ))
        }
        Some(true) => {}
    }
    for account in [DISPOSAL_BOOK_VALUE_ACCOUNT, DISPOSAL_PROCEEDS_ACCOUNT] {
        if account_postable_tx(&mut tx, account).await? != Some(true) {
            return Err(named_bad(
                "non_postable_disposal_account",
                format!(
                    "non_postable_disposal_account: compte {account} inconnu ou non imputable au catalogue"
                ),
            ));
        }
    }
    fiscal_years::ensure_entry_date_allowed_tx(&mut tx, &tenant_id, &disposed_on).await?;
    periods::ensure_period_open_tx(&mut tx, &tenant_id, &disposed_on).await?;
    // Dotations vivantes du mois de cession et des mois suivants :
    // le prorata de cession doit être celui déjà généré, et aucun
    // mois postérieur ne doit déjà porter cette immobilisation.
    let disposal_period = disposed_on[0..7].to_owned();
    let schedule = depreciation_schedule(
        asset.gross_xof,
        asset.residual_xof,
        asset.duration_months,
        &asset.service_start_date,
        Some(&disposed_on),
    );
    let partial_amount = schedule
        .iter()
        .find(|line| line.period == disposal_period)
        .map(|line| line.amount_xof)
        .unwrap_or(0);
    let rows = sqlx::query(
        "SELECT run.period_key AS period_key, e.id AS entry_id, e.status AS status, \
                d.amount_xof AS amount_xof \
         FROM asset_depreciations d \
         JOIN depreciation_runs run ON run.id = d.run_id AND run.tenant_id = d.tenant_id \
         JOIN journal_entries e ON e.tenant_id = d.tenant_id AND e.id = run.entry_id \
         WHERE d.tenant_id = $1 AND d.asset_id = $2 AND run.period_key >= $3 \
           AND NOT EXISTS (SELECT 1 FROM journal_entries r \
                           WHERE r.tenant_id = e.tenant_id AND r.reverses_entry_id = e.id \
                             AND r.status = 'POSTED') \
         ORDER BY run.period_key",
    )
    .bind(&tenant_id)
    .bind(&asset_id)
    .bind(&disposal_period)
    .fetch_all(&mut *tx)
    .await?;
    for row in rows {
        let period: String = row.try_get("period_key")?;
        let entry_id: String = row.try_get("entry_id")?;
        let status: String = row.try_get("status")?;
        let amount: i64 = row.try_get("amount_xof")?;
        if period > disposal_period {
            return Err(named_conflict(
                "depreciation_after_disposal_exists",
                format!(
                    "depreciation_after_disposal_exists: dotation de {period} déjà générée par l'écriture {entry_id} ({status}) pour « {} », cession le {disposed_on} refusée ; extourner cette dotation d'abord",
                    asset.label
                ),
            )
            .with_detail(json!({
                "code": "depreciation_after_disposal_exists",
                "period": period,
                "entry_id": entry_id,
                "entry_status": status,
            })));
        }
        if amount != partial_amount {
            return Err(named_conflict(
                "depreciation_period_mismatch",
                format!(
                    "depreciation_period_mismatch: dotation de {disposal_period} déjà générée pour {amount} XOF par l'écriture {entry_id} ({status}), prorata de cession {partial_amount} XOF ; comptabiliser puis extourner la dotation, déclarer la cession, régénérer le prorata"
                ),
            )
            .with_detail(json!({
                "code": "depreciation_period_mismatch",
                "period": disposal_period,
                "entry_id": entry_id,
                "entry_status": status,
                "generated_amount_xof": amount.to_string(),
                "disposal_prorata_xof": partial_amount.to_string(),
            })));
        }
    }
    // Mois de cession déjà généré sans cette immobilisation alors
    // qu'un prorata est dû : même refus, écriture nommée.
    if partial_amount > 0 {
        if let Some(run) = run_row_tx(&mut tx, &tenant_id, &disposal_period).await? {
            if !run.reversed {
                let in_run: i64 = sqlx::query_scalar(
                    "SELECT COUNT(*) FROM asset_depreciations \
                     WHERE tenant_id = $1 AND run_id = $2 AND asset_id = $3",
                )
                .bind(&tenant_id)
                .bind(&run.id)
                .bind(&asset_id)
                .fetch_one(&mut *tx)
                .await?;
                if in_run == 0 {
                    return Err(named_conflict(
                        "depreciation_period_mismatch",
                        format!(
                            "depreciation_period_mismatch: dotations de {disposal_period} déjà générées par l'écriture {} ({}) sans « {} », prorata de cession {partial_amount} XOF ; comptabiliser puis extourner, déclarer la cession, régénérer",
                            run.entry_id, run.entry_status, asset.label
                        ),
                    )
                    .with_detail(json!({
                        "code": "depreciation_period_mismatch",
                        "period": disposal_period,
                        "entry_id": run.entry_id,
                        "entry_status": run.entry_status,
                        "generated_amount_xof": "0",
                        "disposal_prorata_xof": partial_amount.to_string(),
                    })));
                }
            }
        }
    }
    let (accumulated, net_book_value, result) = disposal_values(
        asset.gross_xof,
        asset.residual_xof,
        asset.duration_months,
        &asset.service_start_date,
        &disposed_on,
        request.price_xof,
    );
    let journal_code = misc_journal_code_tx(&mut tx, &tenant_id).await?;
    let lines = disposal_lines(
        &asset,
        accumulated,
        net_book_value,
        request.price_xof,
        &settlement,
    );
    let entry_id = insert_draft_entry_tx(
        &mut tx,
        &tenant_id,
        &journal_code,
        &disposed_on,
        &format!("Cession d'immobilisation — {}", asset.label),
        json!({
            "asset_disposal": {
                "asset_id": asset.id,
                "disposed_on": disposed_on,
                "price_xof": request.price_xof.to_string(),
                "settlement_account_code": settlement,
                "accumulated_xof": accumulated.to_string(),
                "net_book_value_xof": net_book_value.to_string(),
                "result_xof": result.to_string(),
            }
        }),
        &lines,
    )
    .await?;
    // Brouillon : seul le pointeur d'écriture est posé (et une
    // cession extournée précédente effacée) ; date, prix et
    // règlement vivent dans le contexte de l'écriture jusqu'à la
    // comptabilisation (contrainte DISPOSED ⇔ disposed_on).
    sqlx::query(
        "UPDATE assets SET status = 'IN_SERVICE', disposed_on = NULL, \
         disposal_price_xof = NULL, disposal_settlement_account_code = NULL, \
         disposal_entry_id = $1, \
         updated_at = CAST(CURRENT_TIMESTAMP AS TEXT) \
         WHERE tenant_id = $2 AND id = $3",
    )
    .bind(&entry_id)
    .bind(&tenant_id)
    .bind(&asset_id)
    .execute(&mut *tx)
    .await?;
    write_audit(
        &mut tx,
        &principal,
        "ASSET_DISPOSAL_DRAFTED",
        "ASSET",
        &asset_id,
        json!({
            "label": asset.label,
            "disposed_on": disposed_on,
            "price_xof": request.price_xof.to_string(),
            "settlement_account_code": settlement,
            "accumulated_xof": accumulated.to_string(),
            "net_book_value_xof": net_book_value.to_string(),
            "result_xof": result.to_string(),
            "entry_id": entry_id,
            "journal_code": journal_code,
        }),
    )
    .await?;
    let updated = asset_row_tx(&mut tx, &tenant_id, &asset_id)
        .await?
        .ok_or_else(ApiError::internal)?;
    tx.commit().await?;
    let accumulated_posted = accumulated_posted_map(&state.pool, &tenant_id).await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "tenant_id": tenant_id,
            "asset": updated.to_json(accumulated_posted.get(&updated.id).copied().unwrap_or(0)),
            "entry_id": entry_id,
            "entry_status": "DRAFT",
            "journal_code": journal_code,
            "entry_date": disposed_on,
            "lines": entry_lines_json(&lines),
        })),
    ))
}

/// `POST /tenants/{id}/assets/{asset_id}/disposal/post` (scope
/// hitl, audit `ASSET_DISPOSED`) : comptabilise la cession, statut
/// `DISPOSED`, verrous revérifiés, double envoi 409 nommé.
pub(crate) async fn post_disposal(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, asset_id)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let mut tx = state.pool.begin().await?;
    fiscal_identity::lock_tenant_third_parties(&mut tx, &tenant_id).await?;
    let asset = asset_row_tx(&mut tx, &tenant_id, &asset_id)
        .await?
        .ok_or_else(asset_not_found)?;
    if !asset.live_disposal() {
        return Err(named_conflict(
            "disposal_not_drafted",
            format!(
                "disposal_not_drafted: aucune cession à comptabiliser pour « {} »",
                asset.label
            ),
        ));
    }
    let entry_id = asset.disposal_entry_id.clone().unwrap_or_default();
    if asset.disposal_entry_status.as_deref() == Some("POSTED") {
        return Err(named_conflict(
            "asset_already_disposed",
            format!(
                "asset_already_disposed: cession de « {} » déjà comptabilisée par l'écriture {entry_id}",
                asset.label
            ),
        )
        .with_detail(json!({
            "code": "asset_already_disposed",
            "entry_id": entry_id,
            "entry_status": "POSTED",
            "disposed_on": asset.disposed_on,
        })));
    }
    let disposed_on = asset.disposed_on.clone().unwrap_or_default();
    fiscal_years::ensure_entry_date_allowed_tx(&mut tx, &tenant_id, &disposed_on).await?;
    periods::ensure_period_open_tx(&mut tx, &tenant_id, &disposed_on).await?;
    let lines = load_lines(&mut tx, &tenant_id, &entry_id).await?;
    validate_lines(&lines)?;
    validate_accounts(&mut tx, &tenant_id, &lines).await?;
    let updated = sqlx::query(
        "UPDATE journal_entries \
         SET status = 'POSTED', posted_at = CAST(CURRENT_TIMESTAMP AS TEXT) \
         WHERE tenant_id = $1 AND id = $2 AND status = 'DRAFT'",
    )
    .bind(&tenant_id)
    .bind(&entry_id)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(named_conflict(
            "asset_already_disposed",
            format!(
                "asset_already_disposed: cession de « {} » déjà comptabilisée",
                asset.label
            ),
        ));
    }
    sqlx::query(
        "UPDATE assets SET status = 'DISPOSED', disposed_on = $1, \
         disposal_price_xof = $2, disposal_settlement_account_code = $3, \
         updated_at = CAST(CURRENT_TIMESTAMP AS TEXT) \
         WHERE tenant_id = $4 AND id = $5",
    )
    .bind(&disposed_on)
    .bind(asset.disposal_price_xof)
    .bind(&asset.disposal_settlement_account_code)
    .bind(&tenant_id)
    .bind(&asset_id)
    .execute(&mut *tx)
    .await?;
    write_audit(
        &mut tx,
        &principal,
        "ASSET_DISPOSED",
        "ASSET",
        &asset_id,
        json!({
            "label": asset.label,
            "disposed_on": asset.disposed_on,
            "price_xof": asset.disposal_price_xof.map(|v| v.to_string()),
            "settlement_account_code": asset.disposal_settlement_account_code,
            "entry_id": entry_id,
        }),
    )
    .await?;
    let updated_asset = asset_row_tx(&mut tx, &tenant_id, &asset_id)
        .await?
        .ok_or_else(ApiError::internal)?;
    tx.commit().await?;
    let accumulated_posted = accumulated_posted_map(&state.pool, &tenant_id).await?;
    Ok(Json(json!({
        "tenant_id": tenant_id,
        "asset": updated_asset
            .to_json(accumulated_posted.get(&updated_asset.id).copied().unwrap_or(0)),
        "entry_id": entry_id,
        "entry_status": "POSTED",
        "lines": entry_lines_json(&lines),
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn amounts(lines: &[ScheduleLine]) -> Vec<i64> {
        lines.iter().map(|line| line.amount_xof).collect()
    }

    #[test]
    fn schedule_exact_totals_1_12_60_residual() {
        // 1 mois, mise en service le 1er : un seul mois plein.
        let lines = depreciation_schedule(120_000, 0, 1, "2026-03-01", None);
        assert_eq!(amounts(&lines), vec![120_000]);
        assert_eq!(lines[0].net_book_value_xof, 0);
        // 12 mois divisant la base.
        let lines = depreciation_schedule(1_200_000, 0, 12, "2026-01-01", None);
        assert_eq!(lines.len(), 12);
        assert!(lines.iter().all(|line| line.amount_xof == 100_000));
        assert_eq!(
            lines.last().map(|line| line.cumulative_xof),
            Some(1_200_000)
        );
        // 60 mois, base non divisible : cumul exact, jamais au-delà,
        // VNC jamais négative, reste absorbé au dernier mois.
        let lines = depreciation_schedule(1_000_001, 1, 60, "2026-01-01", None);
        assert_eq!(lines.len(), 60);
        assert_eq!(
            lines.iter().map(|line| line.amount_xof).sum::<i64>(),
            1_000_000
        );
        assert!(lines.iter().all(|line| line.cumulative_xof <= 1_000_000));
        assert!(lines.iter().all(|line| line.net_book_value_xof >= 1));
        assert_eq!(lines.last().map(|line| line.net_book_value_xof), Some(1));
        // Valeur résiduelle non nulle : base = brute − résiduelle.
        let lines = depreciation_schedule(500_000, 50_000, 10, "2026-01-01", None);
        assert_eq!(
            lines.iter().map(|line| line.amount_xof).sum::<i64>(),
            450_000
        );
        assert_eq!(
            lines.last().map(|line| line.net_book_value_xof),
            Some(50_000)
        );
        // Petite base, longue durée : arrondi du cumul, pas de
        // dépassement précoce (100 / 60 : jamais 2 × 59).
        let lines = depreciation_schedule(100, 0, 60, "2026-01-01", None);
        assert_eq!(lines.iter().map(|line| line.amount_xof).sum::<i64>(), 100);
        assert!(lines.iter().all(|line| line.cumulative_xof <= 100));
    }

    #[test]
    fn schedule_prorata_hand_computed() {
        // Mise en service le 15 janvier, durée 12 mois, base
        // 1 200 000 : janvier 17/31 de 100 000 = 54 839 (arrondi),
        // février–décembre pleins, janvier suivant 14/31 absorbé
        // pour total exact.
        let lines = depreciation_schedule(1_200_000, 0, 12, "2026-01-15", None);
        assert_eq!(lines.len(), 13);
        assert_eq!(lines[0].period, "2026-01");
        assert_eq!(lines[0].days_in_service, 17);
        assert_eq!(lines[0].days_in_month, 31);
        assert_eq!(lines[0].amount_xof, 54_839);
        assert_eq!(lines[12].period, "2027-01");
        assert_eq!(lines[12].days_in_service, 14);
        assert_eq!(
            lines.iter().map(|line| line.amount_xof).sum::<i64>(),
            1_200_000
        );
        // Mise en service le 31 janvier, durée 1 mois : janvier
        // 1/31 de 310 000 = 10 000, février absorbe le reste.
        let lines = depreciation_schedule(310_000, 0, 1, "2026-01-31", None);
        assert_eq!(amounts(&lines), vec![10_000, 300_000]);
        // Février bissextile : mise en service le 15/02/2028,
        // durée 1 mois, base 290 000 : février 15/29 = 150 000,
        // mars absorbe 140 000.
        let lines = depreciation_schedule(290_000, 0, 1, "2028-02-15", None);
        assert_eq!(lines[0].days_in_month, 29);
        assert_eq!(lines[0].days_in_service, 15);
        assert_eq!(amounts(&lines), vec![150_000, 140_000]);
        // Cession en cours de mois (exclue) : mise en service le
        // 01/01, durée 12, base 1 200 000, cession le 16/04 :
        // janvier–mars pleins, avril 15/30 de 100 000 = 50 000,
        // rien après, aucun reste absorbé.
        let lines = depreciation_schedule(1_200_000, 0, 12, "2026-01-01", Some("2026-04-16"));
        assert_eq!(amounts(&lines), vec![100_000, 100_000, 100_000, 50_000]);
        assert_eq!(lines.last().map(|line| line.cumulative_xof), Some(350_000));
        // Cession le jour de mise en service : aucune dotation.
        assert!(depreciation_schedule(100_000, 0, 12, "2026-01-15", Some("2026-01-15")).is_empty());
    }

    #[test]
    fn disposal_values_gain_loss_zero() {
        // Gain : VNC 850 000 après 3,5 mois, prix 900 000.
        let (accumulated, vnc, result) =
            disposal_values(1_200_000, 0, 12, "2026-01-01", "2026-04-16", 900_000);
        assert_eq!((accumulated, vnc, result), (350_000, 850_000, 50_000));
        // Perte et mise au rebut.
        let (_, _, result) = disposal_values(1_200_000, 0, 12, "2026-01-01", "2026-04-16", 800_000);
        assert_eq!(result, -50_000);
        let (_, vnc, result) = disposal_values(1_200_000, 0, 12, "2026-01-01", "2026-04-16", 0);
        assert_eq!((vnc, result), (850_000, -850_000));
        // Entièrement amortie : cumul = base, VNC = résiduelle.
        let (accumulated, vnc, result) =
            disposal_values(500_000, 50_000, 10, "2026-01-01", "2027-06-01", 50_000);
        assert_eq!((accumulated, vnc, result), (450_000, 50_000, 0));
    }

    #[test]
    fn validation_bounds_and_i64_limits() {
        let base = AssetValues {
            label: "Machine fictive".to_owned(),
            category: String::new(),
            asset_account_code: "241".to_owned(),
            depreciation_account_code: "284".to_owned(),
            service_start_date: "2026-01-15".to_owned(),
            gross_xof: 1_000_000,
            residual_xof: 0,
            duration_months: 60,
            document_id: None,
        };
        assert!(validate_values(&base).is_ok());
        for values in [
            AssetValues {
                gross_xof: i64::MAX,
                ..base.clone()
            },
            AssetValues {
                gross_xof: 0,
                ..base.clone()
            },
            AssetValues {
                gross_xof: -1,
                ..base.clone()
            },
            AssetValues {
                residual_xof: 1_000_000,
                ..base.clone()
            },
            AssetValues {
                residual_xof: -1,
                ..base.clone()
            },
            AssetValues {
                duration_months: 0,
                ..base.clone()
            },
            AssetValues {
                duration_months: 601,
                ..base.clone()
            },
            AssetValues {
                service_start_date: "2026-02-29".to_owned(),
                ..base.clone()
            },
            AssetValues {
                label: String::new(),
                ..base.clone()
            },
        ] {
            assert!(validate_values(&values).is_err(), "{values:?}");
        }
    }
}
