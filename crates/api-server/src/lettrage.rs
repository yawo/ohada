//! Lettrage tiers + balance âgée (#202), backend uniquement.
//!
//! Décisions tenues ici :
//! - Seules les lignes `POSTED` de rôle `THIRD_PARTY` sont lettrées
//!   ou âgées. Le sens « facture » vient du `normal_balance` du
//!   compte au catalogue (401 crédit = dette fournisseur, 411 débit
//!   = créance client), jamais d'un numéro de compte codé en dur :
//!   ligne du sens normal = facture, ligne du sens inverse =
//!   règlement / avoir / avance.
//! - Reste d'une ligne = montant − affectations actives
//!   (`third_party_allocations`, migration 0037). Affectation
//!   partielle possible, jamais au-delà du reste de l'une des deux
//!   lignes (409), même compte et même tiers exigés (409), ligne
//!   sans tiers non lettrable (409, elle paraît en section séparée
//!   de la balance âgée). Une affectation touchant un mois clos
//!   (#196, l'une des deux dates d'écriture) est refusée 409
//!   `period_closed`, mois et deux dates nommés.
//! - Suggestions déterministes, lecture seule : référence commune
//!   (libellé/description), puis montant restant égal, sinon plus
//!   ancienne facture d'abord (FIFO). Score et règle rendus,
//!   aucune écriture sans confirmation humaine explicite
//!   (`POST .../lettrage/allocations`, source `AUTO` = suggestion
//!   confirmée, `MANUAL` = saisie).
//! - Délettrage motivé et audité : la ligne d'affectation n'est
//!   jamais supprimée, `released_at/by` + `release_note` sont posés.
//! - Balance âgée à une date `as_of` : restes de factures par
//!   tranches d'échéance (non échu, 1-30, 31-60, 61-90, >90 jours
//!   de retard, bornes exactes), échéance absente = date de pièce
//!   + `missing_due_date` signalé (nombre et montant). Les
//!     règlements non lettrés ne sont pas compensés dans les
//!     tranches : ils paraissent à part et le solde net reste
//!     cohérent (factures ouvertes − règlements non lettrés).
//!     Affectations lues à la date `as_of` (créées au plus tard ce
//!     jour-là, délettrées après) pour un arrêté rétrospectif exact.
//!     Lignes sans tiers : section séparée, par compte, mêmes
//!     tranches. CSV généré depuis le même calcul, mêmes chiffres.
//! - Scopes : lecture `read`, affectation/délettrage `hitl`
//!   (`admin` inclus par `authenticate`). Isolation : tout est
//!   borné au tenant du principal, hors dossier = 404.
//! - Montants i64 XOF sérialisés en string, aucun flottant.

use crate::{
    authenticate, bad_request, ingestion, require_tenant_path, valid_report_date, write_audit,
    ApiError, ApiScope, AppState,
};
use axum::{
    extract::{Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::{Any, Row, Transaction};
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

// ---------------------------------------------------------------------------
// Fonctions pures (testées unitairement)
// ---------------------------------------------------------------------------

/// Sens métier d'une ligne tiers, depuis le solde normal du compte.
pub(crate) fn line_direction(normal_balance: &str, debit: i64, credit: i64) -> &'static str {
    let invoice =
        (normal_balance == "CREDIT" && credit > 0) || (normal_balance == "DEBIT" && debit > 0);
    if invoice {
        "INVOICE"
    } else {
        "PAYMENT"
    }
}

/// Jours depuis l'époque civile (algorithme de Hinnant), pour des
/// écarts exacts entre dates `YYYY-MM-DD` valides.
pub(crate) fn days_from_civil(date: &str) -> Option<i64> {
    if !valid_report_date(date) {
        return None;
    }
    let year: i64 = date.get(0..4)?.parse().ok()?;
    let month: i64 = date.get(5..7)?.parse().ok()?;
    let day: i64 = date.get(8..10)?.parse().ok()?;
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

/// Écart en jours `later - earlier`, `None` si une date est invalide.
pub(crate) fn days_between(earlier: &str, later: &str) -> Option<i64> {
    Some(days_from_civil(later)? - days_from_civil(earlier)?)
}

/// Tranche d'ancienneté pour un retard en jours (échéance = jour 0,
/// non échu ; bornes 30/60/90 incluses dans la tranche basse).
pub(crate) fn aged_bucket(days_overdue: i64) -> &'static str {
    match days_overdue {
        i64::MIN..=0 => "not_due",
        1..=30 => "days_1_30",
        31..=60 => "days_31_60",
        61..=90 => "days_61_90",
        _ => "over_90",
    }
}

/// Jetons de référence d'un libellé/description : suites
/// alphanumériques compactées (séparateurs `-`, `/`, `.`, `_`
/// retirés), contenant au moins un chiffre et 4 caractères. Un nom
/// de tiers sans chiffre n'est jamais une référence.
pub(crate) fn reference_tokens(text: &str) -> HashSet<String> {
    let mut tokens = HashSet::new();
    let mut current = String::new();
    let flush = |current: &mut String, tokens: &mut HashSet<String>| {
        if current.len() >= 4 && current.chars().any(|c| c.is_ascii_digit()) {
            tokens.insert(std::mem::take(current));
        } else {
            current.clear();
        }
    };
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() {
            current.push(ch.to_ascii_uppercase());
        } else if matches!(ch, '-' | '/' | '.' | '_') && !current.is_empty() {
            // Séparateur interne d'une référence (F-2026-001) : on
            // compacte sans couper le jeton.
            continue;
        } else {
            flush(&mut current, &mut tokens);
        }
    }
    flush(&mut current, &mut tokens);
    tokens
}

/// Référence commune déterministe (plus long jeton partagé, puis
/// ordre lexicographique) entre deux textes, sinon `None`.
pub(crate) fn shared_reference(left: &str, right: &str) -> Option<String> {
    let left_tokens = reference_tokens(left);
    let right_tokens = reference_tokens(right);
    let mut shared: Vec<&String> = left_tokens.intersection(&right_tokens).collect();
    shared.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    shared.first().map(|token| (*token).clone())
}

/// Reste d'une ligne après affectations actives, borné à zéro pour
/// l'affichage (les gardes d'écriture empêchent tout dépassement).
pub(crate) fn remaining_xof(amount_xof: i64, allocated_xof: i64) -> i64 {
    amount_xof.saturating_sub(allocated_xof).max(0)
}

// ---------------------------------------------------------------------------
// Lignes tiers et affectations
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub(crate) struct ThirdPartyLine {
    pub line_id: String,
    pub entry_id: String,
    pub entry_date: String,
    pub due_date: Option<String>,
    pub description: String,
    pub journal_code: String,
    pub account_code: String,
    pub account_label: String,
    pub normal_balance: String,
    pub debit: i64,
    pub credit: i64,
    pub label: Option<String>,
    pub third_party_id: Option<String>,
    pub third_party_name: Option<String>,
    pub third_party_kind: Option<String>,
    pub allocated_xof: i64,
}

impl ThirdPartyLine {
    pub(crate) fn amount_xof(&self) -> i64 {
        self.debit.max(self.credit)
    }
    pub(crate) fn side(&self) -> &'static str {
        if self.debit > 0 {
            "DEBIT"
        } else {
            "CREDIT"
        }
    }
    pub(crate) fn direction(&self) -> &'static str {
        line_direction(&self.normal_balance, self.debit, self.credit)
    }
    pub(crate) fn remaining_xof(&self) -> i64 {
        remaining_xof(self.amount_xof(), self.allocated_xof)
    }
    pub(crate) fn effective_due_date(&self) -> &str {
        self.due_date.as_deref().unwrap_or(&self.entry_date)
    }
    pub(crate) fn missing_due_date(&self) -> bool {
        self.due_date.is_none()
    }
    fn reference_text(&self) -> String {
        format!(
            "{} {}",
            self.label.as_deref().unwrap_or_default(),
            self.description
        )
    }
    fn to_json(&self) -> Value {
        json!({
            "line_id": self.line_id,
            "entry_id": self.entry_id,
            "entry_date": self.entry_date,
            "due_date": self.due_date,
            "effective_due_date": self.effective_due_date(),
            "missing_due_date": self.missing_due_date(),
            "description": self.description,
            "journal_code": self.journal_code,
            "account_code": self.account_code,
            "account_label": self.account_label,
            "normal_balance": self.normal_balance,
            "side": self.side(),
            "direction": self.direction(),
            "debit_xof": self.debit.to_string(),
            "credit_xof": self.credit.to_string(),
            "amount_xof": self.amount_xof().to_string(),
            "allocated_xof": self.allocated_xof.to_string(),
            "remaining_xof": self.remaining_xof().to_string(),
            "label": self.label,
            "third_party_id": self.third_party_id,
            "third_party_name": self.third_party_name,
            "third_party_kind": self.third_party_kind,
        })
    }
}

#[derive(Clone, Debug)]
struct Allocation {
    id: String,
    debit_line_id: String,
    credit_line_id: String,
    amount_xof: i64,
    source: String,
    created_at: String,
    created_by: String,
    released_at: Option<String>,
    released_by: Option<String>,
    release_note: Option<String>,
}

impl Allocation {
    /// Active à la date `as_of` (jour inclus) ; `None` = état courant.
    fn active_at(&self, as_of: Option<&str>) -> bool {
        match as_of {
            None => self.released_at.is_none(),
            Some(day) => {
                self.created_at.get(0..10).is_some_and(|d| d <= day)
                    && self
                        .released_at
                        .as_deref()
                        .and_then(|at| at.get(0..10))
                        .map_or(true, |d| d > day)
            }
        }
    }
    fn to_json(&self, tenant_id: &str) -> Value {
        json!({
            "id": self.id,
            "tenant_id": tenant_id,
            "debit_line_id": self.debit_line_id,
            "credit_line_id": self.credit_line_id,
            "amount_xof": self.amount_xof.to_string(),
            "source": self.source,
            "created_at": self.created_at,
            "created_by": self.created_by,
            "released_at": self.released_at,
            "released_by": self.released_by,
            "release_note": self.release_note,
            "active": self.released_at.is_none(),
        })
    }
}

fn allocation_from_row(row: &sqlx::any::AnyRow) -> Result<Allocation, ApiError> {
    Ok(Allocation {
        id: row.try_get("id")?,
        debit_line_id: row.try_get("debit_line_id")?,
        credit_line_id: row.try_get("credit_line_id")?,
        amount_xof: row.try_get("amount_xof")?,
        source: row.try_get("source")?,
        created_at: row.try_get("created_at")?,
        created_by: row.try_get("created_by")?,
        released_at: row.try_get("released_at")?,
        released_by: row.try_get("released_by")?,
        release_note: row.try_get("release_note")?,
    })
}

const ALLOCATION_COLUMNS: &str = "id, debit_line_id, credit_line_id, amount_xof, source, \
     created_at, created_by, released_at, released_by, release_note";

async fn load_allocations<'e, E>(executor: E, tenant_id: &str) -> Result<Vec<Allocation>, ApiError>
where
    E: sqlx::Executor<'e, Database = Any>,
{
    let rows = sqlx::query(&format!(
        "SELECT {ALLOCATION_COLUMNS} FROM third_party_allocations \
         WHERE tenant_id = $1 ORDER BY created_at, id"
    ))
    .bind(tenant_id)
    .fetch_all(executor)
    .await?;
    rows.iter().map(allocation_from_row).collect()
}

/// Sommes affectées par ligne, à la date demandée (somme en Rust,
/// jamais `SUM` : NUMERIC côté PostgreSQL, cf. #83).
fn allocated_by_line(allocations: &[Allocation], as_of: Option<&str>) -> HashMap<String, i64> {
    let mut sums: HashMap<String, i64> = HashMap::new();
    for allocation in allocations.iter().filter(|a| a.active_at(as_of)) {
        for line_id in [&allocation.debit_line_id, &allocation.credit_line_id] {
            let entry = sums.entry(line_id.clone()).or_insert(0);
            *entry = entry.saturating_add(allocation.amount_xof);
        }
    }
    sums
}

/// Lignes tiers POSTED du dossier, affectations appliquées à
/// `as_of` (`None` = courant). Filtres optionnels en SQL bornés.
#[allow(clippy::too_many_arguments)]
async fn load_lines(
    state: &AppState,
    tenant_id: &str,
    third_party_id: Option<&str>,
    account_code: Option<&str>,
    entry_date_max: Option<&str>,
    as_of: Option<&str>,
) -> Result<Vec<ThirdPartyLine>, ApiError> {
    let rows = sqlx::query(
        "SELECT l.id AS line_id, l.entry_id, l.account_code, \
                a.label AS account_label, a.normal_balance, l.debit, l.credit, \
                l.label, l.third_party_id, tp.name AS third_party_name, \
                tp.kind AS third_party_kind, e.entry_date, e.due_date, \
                e.description, e.journal_code \
         FROM journal_lines l \
         JOIN journal_entries e ON e.tenant_id = l.tenant_id AND e.id = l.entry_id \
         JOIN accounts a ON a.code = l.account_code \
         LEFT JOIN third_parties tp \
           ON tp.tenant_id = l.tenant_id AND tp.id = l.third_party_id \
         WHERE l.tenant_id = $1 AND e.status = 'POSTED' \
           AND l.line_role = 'THIRD_PARTY' \
           AND ($2 IS NULL OR l.third_party_id = $2) \
           AND ($3 IS NULL OR l.account_code = $3) \
           AND ($4 IS NULL OR e.entry_date <= $4) \
         ORDER BY e.entry_date, e.id, l.line_no, l.id",
    )
    .bind(tenant_id)
    .bind(third_party_id)
    .bind(account_code)
    .bind(entry_date_max)
    .fetch_all(&state.pool)
    .await?;
    let allocations = load_allocations(&state.pool, tenant_id).await?;
    let allocated = allocated_by_line(&allocations, as_of);
    rows.iter()
        .map(|row| {
            let line_id: String = row.try_get("line_id")?;
            Ok(ThirdPartyLine {
                allocated_xof: allocated.get(&line_id).copied().unwrap_or(0),
                line_id,
                entry_id: row.try_get("entry_id")?,
                entry_date: row.try_get("entry_date")?,
                due_date: row.try_get("due_date")?,
                description: row.try_get("description")?,
                journal_code: row.try_get("journal_code")?,
                account_code: row.try_get("account_code")?,
                account_label: row.try_get("account_label")?,
                normal_balance: row.try_get("normal_balance")?,
                debit: row.try_get("debit")?,
                credit: row.try_get("credit")?,
                label: row.try_get("label")?,
                third_party_id: row.try_get("third_party_id")?,
                third_party_name: row.try_get("third_party_name")?,
                third_party_kind: row.try_get("third_party_kind")?,
            })
        })
        .collect()
}

fn parse_kind(kind: Option<&str>) -> Result<Option<&str>, ApiError> {
    match kind {
        None => Ok(None),
        Some(kind @ ("SUPPLIER" | "CUSTOMER" | "OTHER")) => Ok(Some(kind)),
        Some(_) => Err(bad_request("kind must be SUPPLIER, CUSTOMER or OTHER")),
    }
}

async fn load_third_party(
    state: &AppState,
    tenant_id: &str,
    third_party_id: &str,
) -> Result<(String, String), ApiError> {
    let row = sqlx::query("SELECT name, kind FROM third_parties WHERE tenant_id = $1 AND id = $2")
        .bind(tenant_id)
        .bind(third_party_id)
        .fetch_optional(&state.pool)
        .await?;
    let Some(row) = row else {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "third party not found",
        ));
    };
    Ok((row.try_get("name")?, row.try_get("kind")?))
}

// ---------------------------------------------------------------------------
// Routes lecture : open-items, statement, suggestions
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub(crate) struct OpenItemsQuery {
    kind: Option<String>,
    account: Option<String>,
}

/// `GET /tenants/{id}/third-parties/{tp}/open-items?kind=&account=`
/// (scope read) : lignes tiers POSTED au reste positif, factures et
/// règlements, triées par échéance effective. `kind` = type du tiers
/// (SUPPLIER/CUSTOMER/OTHER) ; un type différent rend une liste vide
/// explicite, jamais les lignes d'un autre type.
pub(crate) async fn open_items(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, third_party_id)): Path<(String, String)>,
    Query(query): Query<OpenItemsQuery>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let kind = parse_kind(query.kind.as_deref())?;
    let (name, tp_kind) = load_third_party(&state, &tenant_id, &third_party_id).await?;
    let account = query
        .account
        .as_deref()
        .map(str::trim)
        .filter(|account| !account.is_empty());
    let mut items: Vec<ThirdPartyLine> = if kind.map_or(true, |kind| kind == tp_kind) {
        load_lines(
            &state,
            &tenant_id,
            Some(&third_party_id),
            account,
            None,
            None,
        )
        .await?
        .into_iter()
        .filter(|line| line.remaining_xof() > 0)
        .collect()
    } else {
        Vec::new()
    };
    items.sort_by(|a, b| {
        a.effective_due_date()
            .cmp(b.effective_due_date())
            .then_with(|| a.entry_date.cmp(&b.entry_date))
            .then_with(|| a.line_id.cmp(&b.line_id))
    });
    let invoice_remaining: i64 = items
        .iter()
        .filter(|line| line.direction() == "INVOICE")
        .map(|line| line.remaining_xof())
        .fold(0i64, i64::saturating_add);
    let payment_remaining: i64 = items
        .iter()
        .filter(|line| line.direction() == "PAYMENT")
        .map(|line| line.remaining_xof())
        .fold(0i64, i64::saturating_add);
    Ok(Json(json!({
        "tenant_id": tenant_id,
        "third_party_id": third_party_id,
        "third_party_name": name,
        "third_party_kind": tp_kind,
        "items": items.iter().map(|line| line.to_json()).collect::<Vec<_>>(),
        "total_count": items.len(),
        "totals": {
            "invoice_remaining_xof": invoice_remaining.to_string(),
            "payment_remaining_xof": payment_remaining.to_string(),
            "net_remaining_xof": invoice_remaining.saturating_sub(payment_remaining).to_string(),
        },
    })))
}

#[derive(Deserialize)]
pub(crate) struct StatementQuery {
    from: Option<String>,
    to: Option<String>,
}

/// `GET /tenants/{id}/third-parties/{tp}/statement?from=&to=`
/// (scope read) : relevé du tiers par compte, solde d'ouverture
/// (avant `from`, signé débit − crédit), lignes POSTED de la
/// période avec solde courant, solde de clôture cohérent
/// (ouverture + mouvements = clôture, par compte et au total).
pub(crate) async fn statement(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, third_party_id)): Path<(String, String)>,
    Query(query): Query<StatementQuery>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    require_tenant_path(&principal, &tenant_id)?;
    for date in [&query.from, &query.to].into_iter().flatten() {
        if !valid_report_date(date) {
            return Err(bad_request("invalid from/to: expected YYYY-MM-DD"));
        }
    }
    if let (Some(from), Some(to)) = (&query.from, &query.to) {
        if from > to {
            return Err(bad_request("invalid period: from must be <= to"));
        }
    }
    let (name, tp_kind) = load_third_party(&state, &tenant_id, &third_party_id).await?;
    let lines = load_lines(&state, &tenant_id, Some(&third_party_id), None, None, None).await?;
    // Regroupement par compte, ordre de première apparition trié par code.
    let mut by_account: BTreeMap<String, Vec<&ThirdPartyLine>> = BTreeMap::new();
    for line in &lines {
        by_account
            .entry(line.account_code.clone())
            .or_default()
            .push(line);
    }
    let mut accounts = Vec::new();
    let mut total_opening = 0i64;
    let mut total_closing = 0i64;
    for (account_code, account_lines) in by_account {
        let first = account_lines[0];
        let mut running: i64 = account_lines
            .iter()
            .filter(|line| {
                query
                    .from
                    .as_deref()
                    .is_some_and(|from| line.entry_date.as_str() < from)
            })
            .map(|line| line.debit.saturating_sub(line.credit))
            .fold(0i64, i64::saturating_add);
        let opening = running;
        let mut rendered = Vec::new();
        for line in account_lines.iter().filter(|line| {
            query
                .from
                .as_deref()
                .map_or(true, |from| line.entry_date.as_str() >= from)
                && query
                    .to
                    .as_deref()
                    .map_or(true, |to| line.entry_date.as_str() <= to)
        }) {
            running = running.saturating_add(line.debit.saturating_sub(line.credit));
            let mut value = line.to_json();
            value["running_balance_xof"] = json!(running.to_string());
            rendered.push(value);
        }
        total_opening = total_opening.saturating_add(opening);
        total_closing = total_closing.saturating_add(running);
        accounts.push(json!({
            "account_code": account_code,
            "account_label": first.account_label,
            "normal_balance": first.normal_balance,
            "opening_balance_xof": opening.to_string(),
            "lines": rendered,
            "closing_balance_xof": running.to_string(),
        }));
    }
    let line_ids: std::collections::HashSet<&str> =
        lines.iter().map(|line| line.line_id.as_str()).collect();
    let allocations = load_allocations(&state.pool, &tenant_id).await?;
    let allocations: Vec<Value> = allocations
        .iter()
        .filter(|allocation| {
            line_ids.contains(allocation.debit_line_id.as_str())
                || line_ids.contains(allocation.credit_line_id.as_str())
        })
        .map(|allocation| allocation.to_json(&tenant_id))
        .collect();
    Ok(Json(json!({
        "tenant_id": tenant_id,
        "third_party_id": third_party_id,
        "third_party_name": name,
        "third_party_kind": tp_kind,
        "from": query.from,
        "to": query.to,
        "accounts": accounts,
        "allocations": allocations,
        "opening_balance_xof": total_opening.to_string(),
        "closing_balance_xof": total_closing.to_string(),
    })))
}

// ---------------------------------------------------------------------------
// Suggestions déterministes (lecture seule)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Suggestion {
    pub debit_line_id: String,
    pub credit_line_id: String,
    pub invoice_line_id: String,
    pub payment_line_id: String,
    pub third_party_id: String,
    pub account_code: String,
    pub amount_xof: i64,
    pub score: i64,
    pub rule: &'static str,
    pub reference: Option<String>,
}

/// Score/règle d'une paire facture/règlement (fonction pure).
pub(crate) fn suggestion_score(
    invoice: &ThirdPartyLine,
    payment: &ThirdPartyLine,
) -> (i64, &'static str, Option<String>) {
    let reference = shared_reference(&invoice.reference_text(), &payment.reference_text());
    let exact = invoice.remaining_xof() == payment.remaining_xof();
    match (reference.is_some(), exact) {
        (true, true) => (10_000, "REFERENCE_MATCH", reference),
        (true, false) => (9_500, "REFERENCE_MATCH", reference),
        (false, true) => (9_000, "EXACT_AMOUNT", None),
        (false, false) => (5_000, "OLDEST_FIRST", None),
    }
}

/// Appariements proposés (fonction pure, déterministe) : candidats
/// même tiers + même compte, triés score décroissant puis plus
/// ancienne facture (échéance effective, date, id) puis plus ancien
/// règlement, consommés en simulation pour ne jamais proposer plus
/// que le reste de chaque ligne. Aucune écriture.
pub(crate) fn build_suggestions(lines: &[ThirdPartyLine], limit: usize) -> Vec<Suggestion> {
    let open: Vec<&ThirdPartyLine> = lines
        .iter()
        .filter(|line| line.third_party_id.is_some() && line.remaining_xof() > 0)
        .collect();
    struct Candidate<'a> {
        invoice: &'a ThirdPartyLine,
        payment: &'a ThirdPartyLine,
        score: i64,
        rule: &'static str,
        reference: Option<String>,
    }
    let mut candidates = Vec::new();
    for invoice in open.iter().filter(|line| line.direction() == "INVOICE") {
        for payment in open.iter().filter(|line| line.direction() == "PAYMENT") {
            if invoice.third_party_id != payment.third_party_id
                || invoice.account_code != payment.account_code
            {
                continue;
            }
            let (score, rule, reference) = suggestion_score(invoice, payment);
            candidates.push(Candidate {
                invoice,
                payment,
                score,
                rule,
                reference,
            });
        }
    }
    candidates.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| {
                a.invoice
                    .effective_due_date()
                    .cmp(b.invoice.effective_due_date())
            })
            .then_with(|| a.invoice.entry_date.cmp(&b.invoice.entry_date))
            .then_with(|| a.invoice.line_id.cmp(&b.invoice.line_id))
            .then_with(|| a.payment.entry_date.cmp(&b.payment.entry_date))
            .then_with(|| a.payment.line_id.cmp(&b.payment.line_id))
    });
    let mut simulated: HashMap<&str, i64> = open
        .iter()
        .map(|line| (line.line_id.as_str(), line.remaining_xof()))
        .collect();
    let mut suggestions = Vec::new();
    for candidate in candidates {
        if suggestions.len() >= limit {
            break;
        }
        let invoice_left = simulated[candidate.invoice.line_id.as_str()];
        let payment_left = simulated[candidate.payment.line_id.as_str()];
        let amount = invoice_left.min(payment_left);
        if amount <= 0 {
            continue;
        }
        if let Some(left) = simulated.get_mut(candidate.invoice.line_id.as_str()) {
            *left -= amount;
        }
        if let Some(left) = simulated.get_mut(candidate.payment.line_id.as_str()) {
            *left -= amount;
        }
        let (debit_line_id, credit_line_id) = if candidate.invoice.debit > 0 {
            (
                candidate.invoice.line_id.clone(),
                candidate.payment.line_id.clone(),
            )
        } else {
            (
                candidate.payment.line_id.clone(),
                candidate.invoice.line_id.clone(),
            )
        };
        suggestions.push(Suggestion {
            debit_line_id,
            credit_line_id,
            invoice_line_id: candidate.invoice.line_id.clone(),
            payment_line_id: candidate.payment.line_id.clone(),
            third_party_id: candidate.invoice.third_party_id.clone().unwrap_or_default(),
            account_code: candidate.invoice.account_code.clone(),
            amount_xof: amount,
            score: candidate.score,
            rule: candidate.rule,
            reference: candidate.reference,
        });
    }
    suggestions
}

#[derive(Deserialize)]
pub(crate) struct SuggestionsQuery {
    third_party_id: Option<String>,
    limit: Option<i64>,
}

/// `GET /tenants/{id}/lettrage/suggestions?third_party_id=&limit=`
/// (scope read) : propositions de lettrage, aucune écriture.
pub(crate) async fn suggestions(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(tenant_id): Path<String>,
    Query(query): Query<SuggestionsQuery>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let limit = query.limit.unwrap_or(50);
    if !(1..=500).contains(&limit) {
        return Err(bad_request("limit must be between 1 and 500"));
    }
    if let Some(third_party_id) = query.third_party_id.as_deref() {
        load_third_party(&state, &tenant_id, third_party_id).await?;
    }
    let lines = load_lines(
        &state,
        &tenant_id,
        query.third_party_id.as_deref(),
        None,
        None,
        None,
    )
    .await?;
    let by_id: HashMap<&str, &ThirdPartyLine> = lines
        .iter()
        .map(|line| (line.line_id.as_str(), line))
        .collect();
    let proposed = build_suggestions(&lines, usize::try_from(limit).unwrap_or(50));
    let rendered: Vec<Value> = proposed
        .iter()
        .map(|suggestion| {
            let invoice = by_id[suggestion.invoice_line_id.as_str()];
            let payment = by_id[suggestion.payment_line_id.as_str()];
            json!({
                "third_party_id": suggestion.third_party_id,
                "third_party_name": invoice.third_party_name,
                "third_party_kind": invoice.third_party_kind,
                "account_code": suggestion.account_code,
                "debit_line_id": suggestion.debit_line_id,
                "credit_line_id": suggestion.credit_line_id,
                "invoice_line_id": suggestion.invoice_line_id,
                "payment_line_id": suggestion.payment_line_id,
                "amount_xof": suggestion.amount_xof.to_string(),
                "score": suggestion.score,
                "rule": suggestion.rule,
                "reference": suggestion.reference,
                "invoice_remaining_xof": invoice.remaining_xof().to_string(),
                "payment_remaining_xof": payment.remaining_xof().to_string(),
                "invoice_entry_date": invoice.entry_date,
                "invoice_due_date": invoice.due_date,
                "invoice_effective_due_date": invoice.effective_due_date(),
                "invoice_missing_due_date": invoice.missing_due_date(),
                "payment_entry_date": payment.entry_date,
            })
        })
        .collect();
    Ok(Json(json!({
        "tenant_id": tenant_id,
        "third_party_id": query.third_party_id,
        "suggestions": rendered,
        "total_count": rendered.len(),
    })))
}

// ---------------------------------------------------------------------------
// Affectation / délettrage (scope hitl, audités)
// ---------------------------------------------------------------------------

fn conflict_code(code: &'static str, message: String, detail: Value) -> ApiError {
    let mut fields = json!({ "code": code });
    if let (Some(target), Some(source)) = (fields.as_object_mut(), detail.as_object()) {
        target.extend(source.clone());
    }
    ApiError::new(StatusCode::CONFLICT, message).with_detail(fields)
}

/// Ligne lue dans la transaction d'affectation, quel que soit son
/// statut/rôle (pour distinguer 404 hors dossier et 409 métier).
struct CandidateLine {
    line_id: String,
    entry_date: String,
    status: String,
    line_role: String,
    account_code: String,
    debit: i64,
    credit: i64,
    third_party_id: Option<String>,
}

async fn load_candidate(
    tx: &mut Transaction<'_, Any>,
    tenant_id: &str,
    line_id: &str,
) -> Result<Option<CandidateLine>, ApiError> {
    let row = sqlx::query(
        "SELECT l.id AS line_id, l.account_code, l.debit, l.credit, \
                l.line_role, l.third_party_id, e.entry_date, e.status \
         FROM journal_lines l \
         JOIN journal_entries e ON e.tenant_id = l.tenant_id AND e.id = l.entry_id \
         WHERE l.tenant_id = $1 AND l.id = $2",
    )
    .bind(tenant_id)
    .bind(line_id)
    .fetch_optional(&mut **tx)
    .await?;
    row.map(|row| {
        Ok(CandidateLine {
            line_id: row.try_get("line_id")?,
            entry_date: row.try_get("entry_date")?,
            status: row.try_get("status")?,
            line_role: row.try_get("line_role")?,
            account_code: row.try_get("account_code")?,
            debit: row.try_get("debit")?,
            credit: row.try_get("credit")?,
            third_party_id: row.try_get("third_party_id")?,
        })
    })
    .transpose()
}

/// Mois clos (#196) touché par l'une des deux dates : 409 nommant
/// le ou les mois clos et les deux dates d'écriture.
async fn ensure_both_periods_open(
    tx: &mut Transaction<'_, Any>,
    tenant_id: &str,
    debit_date: &str,
    credit_date: &str,
) -> Result<(), ApiError> {
    let mut closed: Vec<String> = Vec::new();
    for date in [debit_date, credit_date] {
        let Some(period) = crate::periods::period_of_date(date) else {
            continue;
        };
        if closed.contains(&period) {
            continue;
        }
        let status: Option<String> = sqlx::query_scalar(
            "SELECT status FROM accounting_periods \
             WHERE tenant_id = $1 AND period_key = $2",
        )
        .bind(tenant_id)
        .bind(&period)
        .fetch_optional(&mut **tx)
        .await?;
        if status.as_deref() == Some("CLOSED") {
            closed.push(period);
        }
    }
    if closed.is_empty() {
        return Ok(());
    }
    Err(conflict_code(
        "period_closed",
        format!(
            "period_closed: mois clôturé(s) {} (dates des lignes : débit {debit_date}, crédit {credit_date})",
            closed.join(", ")
        ),
        json!({
            "period": closed[0],
            "closed_periods": closed,
            "debit_entry_date": debit_date,
            "credit_entry_date": credit_date,
        }),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AllocationRequest {
    debit_line_id: String,
    credit_line_id: String,
    amount_xof: String,
    #[serde(default)]
    source: Option<String>,
}

/// `POST /tenants/{id}/lettrage/allocations` (scope hitl) :
/// confirmation humaine d'une affectation, partielle possible.
pub(crate) async fn create_allocation(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(tenant_id): Path<String>,
    Json(request): Json<AllocationRequest>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let amount: i64 = request
        .amount_xof
        .trim()
        .parse()
        .map_err(|_| bad_request("amount_xof must be an integer string"))?;
    if amount <= 0 {
        return Err(bad_request("amount_xof must be > 0"));
    }
    let source = match request.source.as_deref() {
        None | Some("MANUAL") => "MANUAL",
        Some("AUTO") => "AUTO",
        Some(_) => return Err(bad_request("source must be AUTO or MANUAL")),
    };
    if request.debit_line_id == request.credit_line_id {
        return Err(conflict_code(
            "lettrage_same_line",
            "lettrage_same_line: une ligne ne se lettre pas avec elle-même".to_owned(),
            json!({ "line_id": request.debit_line_id }),
        ));
    }
    let mut tx = state.pool.begin().await?;
    // Sérialisation par dossier : deux confirmations concurrentes
    // ne peuvent pas dépasser ensemble le reste d'une ligne.
    sqlx::query("UPDATE tenants SET id = id WHERE id = $1")
        .bind(&tenant_id)
        .execute(&mut *tx)
        .await?;
    let debit = load_candidate(&mut tx, &tenant_id, &request.debit_line_id)
        .await?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "debit line not found"))?;
    let credit = load_candidate(&mut tx, &tenant_id, &request.credit_line_id)
        .await?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "credit line not found"))?;
    for (line, expected_side) in [(&debit, "DEBIT"), (&credit, "CREDIT")] {
        if line.status != "POSTED" || line.line_role != "THIRD_PARTY" {
            return Err(conflict_code(
                "lettrage_line_not_open",
                format!(
                    "lettrage_line_not_open: la ligne {} n'est pas une ligne tiers POSTED (statut {}, rôle {})",
                    line.line_id, line.status, line.line_role
                ),
                json!({ "line_id": line.line_id, "status": line.status, "line_role": line.line_role }),
            ));
        }
        let side_ok = if expected_side == "DEBIT" {
            line.debit > 0 && line.credit == 0
        } else {
            line.credit > 0 && line.debit == 0
        };
        if !side_ok {
            return Err(conflict_code(
                "lettrage_wrong_side",
                format!(
                    "lettrage_wrong_side: la ligne {} n'est pas au {expected_side}",
                    line.line_id
                ),
                json!({ "line_id": line.line_id, "expected_side": expected_side }),
            ));
        }
    }
    if debit.account_code != credit.account_code {
        return Err(conflict_code(
            "lettrage_account_mismatch",
            format!(
                "lettrage_account_mismatch: comptes différents ({} / {})",
                debit.account_code, credit.account_code
            ),
            json!({
                "debit_account_code": debit.account_code,
                "credit_account_code": credit.account_code,
            }),
        ));
    }
    match (&debit.third_party_id, &credit.third_party_id) {
        (None, _) | (_, None) => {
            return Err(conflict_code(
                "lettrage_third_party_required",
                "lettrage_third_party_required: une ligne sans tiers ne se lettre pas".to_owned(),
                json!({
                    "debit_third_party_id": debit.third_party_id,
                    "credit_third_party_id": credit.third_party_id,
                }),
            ));
        }
        (Some(a), Some(b)) if a != b => {
            return Err(conflict_code(
                "lettrage_third_party_mismatch",
                "lettrage_third_party_mismatch: tiers différents".to_owned(),
                json!({ "debit_third_party_id": a, "credit_third_party_id": b }),
            ));
        }
        _ => {}
    }
    ensure_both_periods_open(&mut tx, &tenant_id, &debit.entry_date, &credit.entry_date).await?;
    let allocations = load_allocations(&mut *tx, &tenant_id).await?;
    let allocated = allocated_by_line(&allocations, None);
    let debit_remaining = remaining_xof(
        debit.debit,
        allocated.get(&debit.line_id).copied().unwrap_or(0),
    );
    let credit_remaining = remaining_xof(
        credit.credit,
        allocated.get(&credit.line_id).copied().unwrap_or(0),
    );
    if amount > debit_remaining || amount > credit_remaining {
        return Err(conflict_code(
            "lettrage_over_allocation",
            format!(
                "lettrage_over_allocation: {amount} dépasse le reste (débit {debit_remaining}, crédit {credit_remaining})"
            ),
            json!({
                "amount_xof": amount.to_string(),
                "debit_remaining_xof": debit_remaining.to_string(),
                "credit_remaining_xof": credit_remaining.to_string(),
            }),
        ));
    }
    let allocation = Allocation {
        id: Uuid::new_v4().to_string(),
        debit_line_id: debit.line_id.clone(),
        credit_line_id: credit.line_id.clone(),
        amount_xof: amount,
        source: source.to_owned(),
        created_at: ingestion::now_iso(),
        created_by: principal.actor_id.clone(),
        released_at: None,
        released_by: None,
        release_note: None,
    };
    sqlx::query(
        "INSERT INTO third_party_allocations \
         (id, tenant_id, debit_line_id, credit_line_id, amount_xof, source, \
          created_at, created_by) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(&allocation.id)
    .bind(&tenant_id)
    .bind(&allocation.debit_line_id)
    .bind(&allocation.credit_line_id)
    .bind(allocation.amount_xof)
    .bind(&allocation.source)
    .bind(&allocation.created_at)
    .bind(&allocation.created_by)
    .execute(&mut *tx)
    .await?;
    write_audit(
        &mut tx,
        &principal,
        "THIRD_PARTY_ALLOCATED",
        "THIRD_PARTY_ALLOCATION",
        &allocation.id,
        json!({
            "debit_line_id": allocation.debit_line_id,
            "credit_line_id": allocation.credit_line_id,
            "amount_xof": amount.to_string(),
            "source": source,
            "account_code": debit.account_code,
            "third_party_id": debit.third_party_id,
        }),
    )
    .await?;
    tx.commit().await?;
    let mut value = allocation.to_json(&tenant_id);
    value["debit_remaining_xof"] = json!((debit_remaining - amount).to_string());
    value["credit_remaining_xof"] = json!((credit_remaining - amount).to_string());
    Ok((StatusCode::CREATED, Json(value)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReleaseRequest {
    note: Option<String>,
}

/// `DELETE /tenants/{id}/lettrage/allocations/{allocation_id}`
/// (scope hitl, corps `{note}` motif obligatoire) : délettrage
/// tracé, jamais de suppression physique.
pub(crate) async fn release_allocation(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((tenant_id, allocation_id)): Path<(String, String)>,
    Json(request): Json<ReleaseRequest>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Hitl).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let note = request
        .note
        .as_deref()
        .map(str::trim)
        .filter(|note| !note.is_empty())
        .ok_or_else(|| bad_request("release reason (note) is required"))?
        .to_owned();
    let mut tx = state.pool.begin().await?;
    sqlx::query("UPDATE tenants SET id = id WHERE id = $1")
        .bind(&tenant_id)
        .execute(&mut *tx)
        .await?;
    let row = sqlx::query(&format!(
        "SELECT {ALLOCATION_COLUMNS} FROM third_party_allocations \
         WHERE tenant_id = $1 AND id = $2"
    ))
    .bind(&tenant_id)
    .bind(&allocation_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "allocation not found"));
    };
    let mut allocation = allocation_from_row(&row)?;
    if allocation.released_at.is_some() {
        return Err(conflict_code(
            "lettrage_already_released",
            "lettrage_already_released: cette affectation est déjà délettrée".to_owned(),
            json!({ "allocation_id": allocation_id }),
        ));
    }
    let debit = load_candidate(&mut tx, &tenant_id, &allocation.debit_line_id)
        .await?
        .ok_or_else(ApiError::internal)?;
    let credit = load_candidate(&mut tx, &tenant_id, &allocation.credit_line_id)
        .await?
        .ok_or_else(ApiError::internal)?;
    ensure_both_periods_open(&mut tx, &tenant_id, &debit.entry_date, &credit.entry_date).await?;
    allocation.released_at = Some(ingestion::now_iso());
    allocation.released_by = Some(principal.actor_id.clone());
    allocation.release_note = Some(note.clone());
    let updated = sqlx::query(
        "UPDATE third_party_allocations \
         SET released_at = $1, released_by = $2, release_note = $3 \
         WHERE tenant_id = $4 AND id = $5 AND released_at IS NULL",
    )
    .bind(&allocation.released_at)
    .bind(&allocation.released_by)
    .bind(&allocation.release_note)
    .bind(&tenant_id)
    .bind(&allocation_id)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(conflict_code(
            "lettrage_already_released",
            "lettrage_already_released: cette affectation est déjà délettrée".to_owned(),
            json!({ "allocation_id": allocation_id }),
        ));
    }
    write_audit(
        &mut tx,
        &principal,
        "THIRD_PARTY_DEALLOCATED",
        "THIRD_PARTY_ALLOCATION",
        &allocation_id,
        json!({
            "debit_line_id": allocation.debit_line_id,
            "credit_line_id": allocation.credit_line_id,
            "amount_xof": allocation.amount_xof.to_string(),
            "note": note,
        }),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(allocation.to_json(&tenant_id)))
}

// ---------------------------------------------------------------------------
// Balance âgée + CSV (même calcul)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct AgedRow {
    pub third_party_id: Option<String>,
    pub third_party_name: Option<String>,
    pub third_party_kind: Option<String>,
    pub account_code: String,
    pub account_label: String,
    pub normal_balance: String,
    pub not_due_xof: i64,
    pub days_1_30_xof: i64,
    pub days_31_60_xof: i64,
    pub days_61_90_xof: i64,
    pub over_90_xof: i64,
    pub unallocated_payment_xof: i64,
    pub missing_due_date_count: i64,
    pub missing_due_date_xof: i64,
    /// Ligne de totaux seulement : somme des soldes signés des
    /// lignes (sens normaux mixtes possibles), jamais déduite du net.
    pub signed_total_xof: Option<i64>,
}

impl AgedRow {
    pub(crate) fn open_invoice_xof(&self) -> i64 {
        [
            self.not_due_xof,
            self.days_1_30_xof,
            self.days_31_60_xof,
            self.days_61_90_xof,
            self.over_90_xof,
        ]
        .into_iter()
        .fold(0i64, i64::saturating_add)
    }
    /// Solde net dans le sens normal du compte (factures ouvertes
    /// − règlements non lettrés) ; négatif = avance / trop-perçu.
    pub(crate) fn net_balance_xof(&self) -> i64 {
        self.open_invoice_xof()
            .saturating_sub(self.unallocated_payment_xof)
    }
    /// Même solde signé débit − crédit.
    pub(crate) fn signed_balance_xof(&self) -> i64 {
        if let Some(signed_total) = self.signed_total_xof {
            return signed_total;
        }
        if self.normal_balance == "CREDIT" {
            self.net_balance_xof().saturating_neg()
        } else {
            self.net_balance_xof()
        }
    }
    fn add_bucket(&mut self, bucket: &str, amount: i64) {
        let target = match bucket {
            "not_due" => &mut self.not_due_xof,
            "days_1_30" => &mut self.days_1_30_xof,
            "days_31_60" => &mut self.days_31_60_xof,
            "days_61_90" => &mut self.days_61_90_xof,
            _ => &mut self.over_90_xof,
        };
        *target = target.saturating_add(amount);
    }
    fn buckets_json(&self) -> Value {
        json!({
            "not_due_xof": self.not_due_xof.to_string(),
            "days_1_30_xof": self.days_1_30_xof.to_string(),
            "days_31_60_xof": self.days_31_60_xof.to_string(),
            "days_61_90_xof": self.days_61_90_xof.to_string(),
            "over_90_xof": self.over_90_xof.to_string(),
        })
    }
    fn to_json(&self) -> Value {
        json!({
            "third_party_id": self.third_party_id,
            "third_party_name": self.third_party_name,
            "third_party_kind": self.third_party_kind,
            "account_code": self.account_code,
            "account_label": self.account_label,
            "normal_balance": self.normal_balance,
            "buckets": self.buckets_json(),
            "open_invoice_xof": self.open_invoice_xof().to_string(),
            "unallocated_payment_xof": self.unallocated_payment_xof.to_string(),
            "net_balance_xof": self.net_balance_xof().to_string(),
            "signed_balance_xof": self.signed_balance_xof().to_string(),
            "missing_due_date_count": self.missing_due_date_count,
            "missing_due_date_xof": self.missing_due_date_xof.to_string(),
        })
    }
}

fn aged_totals(rows: &[AgedRow]) -> AgedRow {
    let mut totals = AgedRow::default();
    for row in rows {
        totals.not_due_xof = totals.not_due_xof.saturating_add(row.not_due_xof);
        totals.days_1_30_xof = totals.days_1_30_xof.saturating_add(row.days_1_30_xof);
        totals.days_31_60_xof = totals.days_31_60_xof.saturating_add(row.days_31_60_xof);
        totals.days_61_90_xof = totals.days_61_90_xof.saturating_add(row.days_61_90_xof);
        totals.over_90_xof = totals.over_90_xof.saturating_add(row.over_90_xof);
        totals.unallocated_payment_xof = totals
            .unallocated_payment_xof
            .saturating_add(row.unallocated_payment_xof);
        totals.missing_due_date_count += row.missing_due_date_count;
        totals.missing_due_date_xof = totals
            .missing_due_date_xof
            .saturating_add(row.missing_due_date_xof);
        totals.signed_total_xof = Some(
            totals
                .signed_total_xof
                .unwrap_or(0)
                .saturating_add(row.signed_balance_xof()),
        );
    }
    totals
}

fn aged_totals_json(rows: &[AgedRow]) -> Value {
    let totals = aged_totals(rows);
    json!({
        "buckets": totals.buckets_json(),
        "open_invoice_xof": totals.open_invoice_xof().to_string(),
        "unallocated_payment_xof": totals.unallocated_payment_xof.to_string(),
        "net_balance_xof": totals.net_balance_xof().to_string(),
        "missing_due_date_count": totals.missing_due_date_count,
        "missing_due_date_xof": totals.missing_due_date_xof.to_string(),
    })
}

/// Agrégation pure de la balance âgée à `as_of` : lignes avec tiers
/// (filtrées par `kind` si fourni) et section sans tiers séparée,
/// chacune par (tiers, compte). Une ligne au reste nul ne crée pas
/// de ligne d'état ; un règlement non lettré seul en crée une
/// (avance visible, tranches à zéro).
pub(crate) fn build_aged_balance(
    lines: &[ThirdPartyLine],
    as_of: &str,
    kind: Option<&str>,
) -> (Vec<AgedRow>, Vec<AgedRow>) {
    let mut with_party: BTreeMap<(String, String), AgedRow> = BTreeMap::new();
    let mut without_party: BTreeMap<String, AgedRow> = BTreeMap::new();
    for line in lines.iter().filter(|line| line.remaining_xof() > 0) {
        let row = match &line.third_party_id {
            Some(third_party_id) => {
                if kind.is_some_and(|kind| line.third_party_kind.as_deref() != Some(kind)) {
                    continue;
                }
                with_party
                    .entry((third_party_id.clone(), line.account_code.clone()))
                    .or_insert_with(|| AgedRow {
                        third_party_id: Some(third_party_id.clone()),
                        third_party_name: line.third_party_name.clone(),
                        third_party_kind: line.third_party_kind.clone(),
                        account_code: line.account_code.clone(),
                        account_label: line.account_label.clone(),
                        normal_balance: line.normal_balance.clone(),
                        ..AgedRow::default()
                    })
            }
            None => without_party
                .entry(line.account_code.clone())
                .or_insert_with(|| AgedRow {
                    account_code: line.account_code.clone(),
                    account_label: line.account_label.clone(),
                    normal_balance: line.normal_balance.clone(),
                    ..AgedRow::default()
                }),
        };
        if line.direction() == "INVOICE" {
            let overdue = days_between(line.effective_due_date(), as_of).unwrap_or(0);
            row.add_bucket(aged_bucket(overdue), line.remaining_xof());
            if line.missing_due_date() {
                row.missing_due_date_count += 1;
                row.missing_due_date_xof = row
                    .missing_due_date_xof
                    .saturating_add(line.remaining_xof());
            }
        } else {
            row.unallocated_payment_xof = row
                .unallocated_payment_xof
                .saturating_add(line.remaining_xof());
        }
    }
    let mut rows: Vec<AgedRow> = with_party.into_values().collect();
    rows.sort_by(|a, b| {
        a.third_party_name
            .cmp(&b.third_party_name)
            .then_with(|| a.third_party_id.cmp(&b.third_party_id))
            .then_with(|| a.account_code.cmp(&b.account_code))
    });
    (rows, without_party.into_values().collect())
}

#[derive(Deserialize)]
pub(crate) struct AgedBalanceQuery {
    as_of: Option<String>,
    kind: Option<String>,
}

async fn compute_aged_balance(
    state: &AppState,
    tenant_id: &str,
    query: &AgedBalanceQuery,
) -> Result<(String, Option<String>, Vec<AgedRow>, Vec<AgedRow>), ApiError> {
    let as_of = query.as_of.as_deref().unwrap_or_default();
    if !valid_report_date(as_of) {
        return Err(bad_request("invalid as_of: expected YYYY-MM-DD (required)"));
    }
    let kind = parse_kind(query.kind.as_deref())?;
    let lines = load_lines(state, tenant_id, None, None, Some(as_of), Some(as_of)).await?;
    let (rows, without) = build_aged_balance(&lines, as_of, kind);
    Ok((as_of.to_owned(), kind.map(str::to_owned), rows, without))
}

/// `GET /tenants/{id}/reports/aged-balance?as_of=&kind=` (read).
pub(crate) async fn aged_balance(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(tenant_id): Path<String>,
    Query(query): Query<AgedBalanceQuery>,
) -> Result<Json<Value>, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let (as_of, kind, rows, without) = compute_aged_balance(&state, &tenant_id, &query).await?;
    Ok(Json(json!({
        "tenant_id": tenant_id,
        "as_of": as_of,
        "kind": kind,
        "rows": rows.iter().map(|row| row.to_json()).collect::<Vec<_>>(),
        "totals": aged_totals_json(&rows),
        "without_third_party": {
            "rows": without.iter().map(|row| row.to_json()).collect::<Vec<_>>(),
            "totals": aged_totals_json(&without),
        },
    })))
}

fn csv_escape(value: &str) -> String {
    if value.contains([';', '"', '\n', '\r']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_owned()
    }
}

/// CSV de la balance âgée, mêmes chiffres que le JSON (même calcul,
/// lignes tiers, section sans tiers, totaux des deux sections).
pub(crate) fn aged_balance_csv(as_of: &str, rows: &[AgedRow], without: &[AgedRow]) -> String {
    let mut out = String::from(
        "section;as_of;tiers_id;tiers;type_tiers;compte;libelle_compte;sens_normal;\
         non_echu_xof;1_30_xof;31_60_xof;61_90_xof;plus_90_xof;\
         factures_ouvertes_xof;reglements_non_lettres_xof;solde_net_xof;\
         solde_signe_xof;sans_echeance_nb;sans_echeance_xof\n",
    );
    let mut push = |section: &str, row: &AgedRow| {
        out.push_str(&format!(
            "{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{}\n",
            section,
            as_of,
            csv_escape(row.third_party_id.as_deref().unwrap_or_default()),
            csv_escape(row.third_party_name.as_deref().unwrap_or_default()),
            csv_escape(row.third_party_kind.as_deref().unwrap_or_default()),
            csv_escape(&row.account_code),
            csv_escape(&row.account_label),
            row.normal_balance,
            row.not_due_xof,
            row.days_1_30_xof,
            row.days_31_60_xof,
            row.days_61_90_xof,
            row.over_90_xof,
            row.open_invoice_xof(),
            row.unallocated_payment_xof,
            row.net_balance_xof(),
            row.signed_balance_xof(),
            row.missing_due_date_count,
            row.missing_due_date_xof,
        ));
    };
    for row in rows {
        push("tiers", row);
    }
    push("total_tiers", &aged_totals(rows));
    for row in without {
        push("sans_tiers", row);
    }
    push("total_sans_tiers", &aged_totals(without));
    out
}

/// `GET /tenants/{id}/reports/aged-balance.csv?as_of=&kind=` (read).
pub(crate) async fn aged_balance_csv_route(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(tenant_id): Path<String>,
    Query(query): Query<AgedBalanceQuery>,
) -> Result<Response, ApiError> {
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    require_tenant_path(&principal, &tenant_id)?;
    let (as_of, _kind, rows, without) = compute_aged_balance(&state, &tenant_id, &query).await?;
    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8".to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"balance-agee-{as_of}.csv\""),
            ),
        ],
        aged_balance_csv(&as_of, &rows, &without),
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[allow(clippy::too_many_arguments)]
    fn line(
        id: &str,
        account: &str,
        normal: &str,
        debit: i64,
        credit: i64,
        entry_date: &str,
        due_date: Option<&str>,
        label: Option<&str>,
        third_party: Option<&str>,
    ) -> ThirdPartyLine {
        ThirdPartyLine {
            line_id: id.to_owned(),
            entry_id: format!("entry-{id}"),
            entry_date: entry_date.to_owned(),
            due_date: due_date.map(str::to_owned),
            description: format!("Piece {id}"),
            journal_code: "OD".to_owned(),
            account_code: account.to_owned(),
            account_label: format!("Compte {account}"),
            normal_balance: normal.to_owned(),
            debit,
            credit,
            label: label.map(str::to_owned),
            third_party_id: third_party.map(str::to_owned),
            third_party_name: third_party.map(|tp| format!("Tiers {tp}")),
            third_party_kind: third_party.map(|_| "SUPPLIER".to_owned()),
            allocated_xof: 0,
        }
    }

    #[test]
    fn direction_follows_normal_balance_not_account_number() {
        // 401 crédit = facture, débit = règlement ; 411 inverse.
        assert_eq!(line_direction("CREDIT", 0, 100), "INVOICE");
        assert_eq!(line_direction("CREDIT", 100, 0), "PAYMENT");
        assert_eq!(line_direction("DEBIT", 100, 0), "INVOICE");
        assert_eq!(line_direction("DEBIT", 0, 100), "PAYMENT");
        // Compte débiteur fournisseur (409) : même règle, aucun code en dur.
        assert_eq!(line_direction("DEBIT", 100, 0), "INVOICE");
    }

    #[test]
    fn aged_bucket_boundaries_are_exact() {
        assert_eq!(aged_bucket(-5), "not_due");
        assert_eq!(aged_bucket(0), "not_due");
        assert_eq!(aged_bucket(1), "days_1_30");
        assert_eq!(aged_bucket(30), "days_1_30");
        assert_eq!(aged_bucket(31), "days_31_60");
        assert_eq!(aged_bucket(60), "days_31_60");
        assert_eq!(aged_bucket(61), "days_61_90");
        assert_eq!(aged_bucket(90), "days_61_90");
        assert_eq!(aged_bucket(91), "over_90");
        // Écarts calendaires exacts, février bissextile compris.
        assert_eq!(days_between("2026-01-31", "2026-03-02"), Some(30));
        assert_eq!(days_between("2024-02-28", "2024-03-01"), Some(2));
        assert_eq!(days_between("2026-02-30", "2026-03-01"), None);
    }

    #[test]
    fn aged_balance_buckets_missing_due_and_without_third_party() {
        // as_of 2026-04-15. Factures fournisseur 401 (crédit) :
        // échéance future, retard 30, 31, 90, 91, sans échéance
        // (date pièce 2026-04-01, retard 14), règlement non lettré,
        // ligne sans tiers âgée à part.
        let lines = vec![
            line(
                "f-future",
                "401",
                "CREDIT",
                0,
                1000,
                "2026-04-01",
                Some("2026-05-01"),
                None,
                Some("tp-1"),
            ),
            line(
                "f-30",
                "401",
                "CREDIT",
                0,
                2000,
                "2026-02-15",
                Some("2026-03-16"),
                None,
                Some("tp-1"),
            ),
            line(
                "f-31",
                "401",
                "CREDIT",
                0,
                3000,
                "2026-02-15",
                Some("2026-03-15"),
                None,
                Some("tp-1"),
            ),
            line(
                "f-90",
                "401",
                "CREDIT",
                0,
                4000,
                "2025-12-15",
                Some("2026-01-15"),
                None,
                Some("tp-1"),
            ),
            line(
                "f-91",
                "401",
                "CREDIT",
                0,
                5000,
                "2025-12-15",
                Some("2026-01-14"),
                None,
                Some("tp-1"),
            ),
            line(
                "f-sans-ech",
                "401",
                "CREDIT",
                0,
                6000,
                "2026-04-01",
                None,
                None,
                Some("tp-1"),
            ),
            line(
                "p-avance",
                "401",
                "CREDIT",
                700,
                0,
                "2026-04-10",
                None,
                None,
                Some("tp-1"),
            ),
            line(
                "f-sans-tiers",
                "401",
                "CREDIT",
                0,
                8000,
                "2026-01-01",
                Some("2026-01-31"),
                None,
                None,
            ),
            // Client 411 (débit) : facture en retard de 45 jours.
            {
                let mut client = line(
                    "f-client",
                    "411",
                    "DEBIT",
                    9000,
                    0,
                    "2026-02-01",
                    Some("2026-03-01"),
                    None,
                    Some("tp-2"),
                );
                client.third_party_kind = Some("CUSTOMER".to_owned());
                client
            },
        ];
        let (rows, without) = build_aged_balance(&lines, "2026-04-15", None);
        assert_eq!(rows.len(), 2);
        let supplier = &rows[0];
        assert_eq!(supplier.not_due_xof, 1000);
        assert_eq!(supplier.days_1_30_xof, 2000 + 6000);
        assert_eq!(supplier.days_31_60_xof, 3000);
        assert_eq!(supplier.days_61_90_xof, 4000);
        assert_eq!(supplier.over_90_xof, 5000);
        assert_eq!(supplier.open_invoice_xof(), 21000);
        assert_eq!(supplier.unallocated_payment_xof, 700);
        assert_eq!(supplier.net_balance_xof(), 20300);
        assert_eq!(supplier.signed_balance_xof(), -20300);
        assert_eq!(supplier.missing_due_date_count, 1);
        assert_eq!(supplier.missing_due_date_xof, 6000);
        let client = &rows[1];
        assert_eq!(client.days_31_60_xof, 9000);
        assert_eq!(client.signed_balance_xof(), 9000);
        // Sans tiers : section séparée, jamais fusionnée.
        assert_eq!(without.len(), 1);
        assert_eq!(without[0].third_party_id, None);
        assert_eq!(without[0].days_61_90_xof, 8000);
        // Filtre kind : seuls les fournisseurs, sans-tiers toujours séparé.
        let (suppliers, without) = build_aged_balance(&lines, "2026-04-15", Some("SUPPLIER"));
        assert_eq!(suppliers.len(), 1);
        assert_eq!(without.len(), 1);
        // CSV : mêmes chiffres.
        let csv = aged_balance_csv("2026-04-15", &rows, &without);
        assert!(csv.contains("tiers;2026-04-15;tp-1;"), "{csv}");
        assert!(
            csv.contains(";1000;8000;3000;4000;5000;21000;700;20300;-20300;1;6000"),
            "{csv}"
        );
        assert!(csv.contains("sans_tiers;2026-04-15;;;"), "{csv}");
    }

    #[test]
    fn partial_allocation_remaining_and_released_ignored() {
        assert_eq!(remaining_xof(118_000, 50_000), 68_000);
        assert_eq!(remaining_xof(118_000, 118_000), 0);
        let active = Allocation {
            id: "a1".to_owned(),
            debit_line_id: "d".to_owned(),
            credit_line_id: "c".to_owned(),
            amount_xof: 50_000,
            source: "MANUAL".to_owned(),
            created_at: "2026-03-01T10:00:00Z".to_owned(),
            created_by: "alice".to_owned(),
            released_at: None,
            released_by: None,
            release_note: None,
        };
        let mut released = active.clone();
        released.id = "a2".to_owned();
        released.amount_xof = 68_000;
        released.released_at = Some("2026-03-10T10:00:00Z".to_owned());
        released.released_by = Some("alice".to_owned());
        released.release_note = Some("erreur de tiers".to_owned());
        let allocations = vec![active, released];
        // Courant : seule l'active compte (délettrage libère le reste).
        let current = allocated_by_line(&allocations, None);
        assert_eq!(current["c"], 50_000);
        // À date entre création et délettrage : les deux comptaient.
        let at = allocated_by_line(&allocations, Some("2026-03-05"));
        assert_eq!(at["c"], 118_000);
        // Avant création : rien.
        assert!(allocated_by_line(&allocations, Some("2026-02-28")).is_empty());
    }

    #[test]
    fn reference_tokens_need_a_digit_and_compact_separators() {
        assert_eq!(
            shared_reference(
                "Fournisseur Fictif — Réf. F-2026-001",
                "Paiement facture F2026001 merci"
            )
            .as_deref(),
            Some("F2026001")
        );
        // Nom sans chiffre : jamais une référence commune.
        assert_eq!(
            shared_reference("Fournisseur Fictif", "Paiement Fournisseur Fictif"),
            None
        );
        assert_eq!(shared_reference("Réf. A1", "A1"), None);
    }

    #[test]
    fn suggestions_reference_then_exact_then_oldest_partial_fifo() {
        // Fournisseur 401 : deux factures, deux règlements.
        // Règlement p-ref cite la référence de f-recente (montants
        // différents : partiel), p-exact égale f-ancienne.
        let lines = vec![
            line(
                "f-ancienne",
                "401",
                "CREDIT",
                0,
                50_000,
                "2026-01-05",
                Some("2026-02-04"),
                Some("Fournisseur Fictif"),
                Some("tp-1"),
            ),
            line(
                "f-recente",
                "401",
                "CREDIT",
                0,
                118_000,
                "2026-02-01",
                Some("2026-03-03"),
                Some("Fournisseur Fictif — Réf. F-2026-001"),
                Some("tp-1"),
            ),
            line(
                "p-ref",
                "401",
                "CREDIT",
                60_000,
                0,
                "2026-02-10",
                None,
                Some("Paiement F-2026-001"),
                Some("tp-1"),
            ),
            line(
                "p-exact",
                "401",
                "CREDIT",
                50_000,
                0,
                "2026-02-11",
                None,
                Some("Paiement fournisseur"),
                Some("tp-1"),
            ),
            // Autre tiers / sans tiers : jamais proposés ici.
            line(
                "f-autre",
                "401",
                "CREDIT",
                0,
                50_000,
                "2026-01-01",
                None,
                None,
                Some("tp-2"),
            ),
            line(
                "p-sans-tiers",
                "401",
                "CREDIT",
                50_000,
                0,
                "2026-02-12",
                None,
                None,
                None,
            ),
        ];
        let suggestions = build_suggestions(&lines, 50);
        // tp-2 sans règlement, ligne sans tiers ignorée, et la
        // simulation ne réutilise pas un règlement consommé :
        // le reste de f-recente (58 000) n'a plus de règlement.
        assert_eq!(suggestions.len(), 2, "{suggestions:?}");
        assert_eq!(suggestions[0].rule, "REFERENCE_MATCH");
        assert_eq!(suggestions[0].score, 9_500);
        assert_eq!(suggestions[0].invoice_line_id, "f-recente");
        assert_eq!(suggestions[0].payment_line_id, "p-ref");
        assert_eq!(suggestions[0].amount_xof, 60_000);
        assert_eq!(suggestions[0].debit_line_id, "p-ref");
        assert_eq!(suggestions[0].credit_line_id, "f-recente");
        assert_eq!(suggestions[1].rule, "EXACT_AMOUNT");
        assert_eq!(suggestions[1].invoice_line_id, "f-ancienne");
        assert_eq!(suggestions[1].amount_xof, 50_000);
    }

    #[test]
    fn suggestions_oldest_first_fifo_partial() {
        // Aucune référence, aucun montant égal : plus ancienne
        // facture d'abord, règlement réparti en partiels.
        let lines = vec![
            line(
                "f2",
                "411",
                "DEBIT",
                30_000,
                0,
                "2026-02-01",
                Some("2026-03-03"),
                None,
                Some("tp-1"),
            ),
            line(
                "f1",
                "411",
                "DEBIT",
                40_000,
                0,
                "2026-01-01",
                Some("2026-01-31"),
                None,
                Some("tp-1"),
            ),
            line(
                "p1",
                "411",
                "DEBIT",
                0,
                50_000,
                "2026-02-10",
                None,
                None,
                Some("tp-1"),
            ),
        ];
        let suggestions = build_suggestions(&lines, 50);
        assert_eq!(suggestions.len(), 2, "{suggestions:?}");
        assert_eq!(suggestions[0].invoice_line_id, "f1");
        assert_eq!(suggestions[0].amount_xof, 40_000);
        assert_eq!(suggestions[0].rule, "OLDEST_FIRST");
        assert_eq!(suggestions[0].debit_line_id, "f1");
        assert_eq!(suggestions[0].credit_line_id, "p1");
        assert_eq!(suggestions[1].invoice_line_id, "f2");
        assert_eq!(suggestions[1].amount_xof, 10_000);
    }
}
