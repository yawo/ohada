//! Synchronisation lecture seule Wave vers le rapprochement
//! existant (#169).
//!
//! Périmètre strict : aucun compte marchand réel, aucune clé réelle,
//! aucune activation — la route (#174) reste derrière le flag fermé
//! `OHADA_WAVE_ENABLED`, sans planification ni autre opérateur, ni
//! TG, ni pack pays. Ce module fournit l'entrée interne testable
//! [`sync_wave`] (un jour ou une courte plage bornée, à la demande),
//! l'interface étroite [`StatementSource`] et l'adaptateur
//! [`WaveHttpSource`] reproduisant le contrat documenté
//! `GET /v1/transactions?date=YYYY-MM-DD&after=cursor`
//! (docs.wave.com/balance-api, vérifié le 2026-12-27). Il n'est
//! construit par la route que flag ouvert et clé d'environnement
//! présente (`OHADA_WAVE_API_KEY` / `OHADA_WAVE_BASE_URL`).
//!
//! Équation des montants (XOF, `i64` vérifié, aucun flottant) :
//! le montant Wave est l'effet portefeuille, importé tel quel comme
//! `statement_lines.amount_xof`. La composante frais signée vaut
//! `-|fee|` hors extourne et `+|fee|` en extourne (frais rendus) ;
//! le principal vaut `montant - composante frais`, donc
//! `principal + frais = effet portefeuille`, sans jamais soustraire
//! les frais deux fois. Exemples documentés : crédit `99` frais `1`
//! -> principal `100`, frais `-1` ; son extourne `-99` frais `-1`
//! -> principal `-100`, frais `+1` ; débit `-101` frais `1` ->
//! principal `-100`, frais `-1` ; son extourne `121` frais `1` ->
//! principal `120`, frais `+1`. La ligne de frais séparée
//! (`is_fee = 1`, `fee_source_line_id`) porte la composante signée,
//! si bien que la cible de rapprochement existante
//! `montant - frais séparés` égale le principal brut.
//!
//! Clé d'événement : `transaction_id|MOVEMENT|REVERSAL|PRINCIPAL|FEE`,
//! unique par tenant+compte. Un paiement et son extourne partagent le
//! même `transaction_id` sans être confondus. Limite : deux
//! extournes indiscernables (même identifiant, donc même clé) ne
//! peuvent pas être distinguées ; la seconde, si elle diffère, est
//! signalée `INDISTINGUISHABLE_REVERSAL` et n'est pas importée.
//! Voir `docs/wave-sync.md` pour le détail et les contrôles avant
//! tout accès marchand réel.
//!
//! Aucune donnée personnelle n'est conservée : nom et mobile de la
//! contrepartie sont abandonnés à l'analyse, `counterparty` reste
//! `NULL`, et ni les erreurs ni le résumé ne contiennent de corps de
//! réponse, de clé ou de contrepartie. La synchronisation ne crée
//! aucune écriture et ne rapproche rien : au plus des suggestions
//! 1:1 du moteur existant, et seulement si le lot ne porte aucun
//! candidat à vérifier.

use serde::Serialize;
use sha2::{Digest, Sha256};
use sqlx::{Any, AnyPool, Row, Transaction};
use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;

/// Plage maximale d'une synchronisation, en jours inclus.
pub const MAX_SYNC_DAYS: i64 = 7;
/// Pages maximales lues par jour et par exécution (reprise ensuite).
pub const MAX_PAGES_PER_DAY: usize = 100;

/// Erreur de synchronisation : seul un code stable, sans donnée
/// personnelle ni corps de réponse, est exposé.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SyncError {
    code: &'static str,
}

impl SyncError {
    /// Crée une erreur à code stable (implémentations de
    /// [`StatementSource`] fictives ou futures). Le code ne doit
    /// contenir aucune donnée personnelle.
    pub fn new(code: &'static str) -> Self {
        Self { code }
    }

    /// Code stable de l'erreur (résumé, `last_error_code`).
    pub fn code(&self) -> &'static str {
        self.code
    }
}

impl std::fmt::Display for SyncError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.code)
    }
}

impl std::error::Error for SyncError {}

fn invalid_movement() -> SyncError {
    SyncError::new("INVALID_MOVEMENT")
}

fn invalid_response() -> SyncError {
    SyncError::new("INVALID_RESPONSE")
}

fn persistence_error() -> SyncError {
    SyncError::new("PERSISTENCE_ERROR")
}

/// Mouvement normalisé d'une source de relevé. `amount_xof` est
/// l'effet portefeuille signé ; `fee_xof` est le frais tel que
/// rapporté par l'opérateur (signe brut, interprété par le moteur).
/// Aucun champ de contrepartie n'existe ici : il est abandonné par
/// l'adaptateur.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NormalizedMovement {
    pub timestamp: String,
    pub transaction_id: String,
    pub amount_xof: i64,
    pub fee_xof: i64,
    pub currency: String,
    pub balance_after_xof: Option<i64>,
    pub is_reversal: bool,
    pub transaction_type: Option<String>,
}

/// Une page de mouvements d'un jour opérateur.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StatementPage {
    pub movements: Vec<NormalizedMovement>,
    pub has_next_page: bool,
    pub end_cursor: Option<String>,
}

/// Source de relevé étroite : un jour, un curseur, des mouvements
/// normalisés. C'est la seule surface qu'un opérateur doit fournir ;
/// l'import, la déduplication et le rapprochement restent communs.
pub trait StatementSource: Send + Sync {
    fn fetch_page<'a>(
        &'a self,
        day: &'a str,
        cursor: Option<&'a str>,
    ) -> Pin<Box<dyn Future<Output = Result<StatementPage, SyncError>> + Send + 'a>>;
}

/// Adaptateur Wave (`GET /v1/transactions`). Construit par la route
/// uniquement flag `OHADA_WAVE_ENABLED` ouvert et clé présente ;
/// l'activation réelle reste un feu vert séparé (go/no-go
/// `docs/wave-sync.md`). La clé n'est ni journalisée ni exposée
/// (`Debug` manuel expurgé).
pub struct WaveHttpSource {
    client: reqwest::Client,
    base_url: String,
    api_key: String,
}

impl std::fmt::Debug for WaveHttpSource {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("WaveHttpSource")
            .field("base_url", &self.base_url)
            .field("api_key", &"<redacted>")
            .finish()
    }
}

impl WaveHttpSource {
    pub fn new(base_url: &str, api_key: &str) -> Result<Self, SyncError> {
        let base_url = base_url.trim_end_matches('/');
        if base_url.is_empty() || api_key.is_empty() {
            return Err(SyncError::new("SOURCE_NOT_CONFIGURED"));
        }
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .map_err(|_| SyncError::new("SOURCE_UNAVAILABLE"))?;
        Ok(Self {
            client,
            base_url: base_url.to_owned(),
            api_key: api_key.to_owned(),
        })
    }
}

impl StatementSource for WaveHttpSource {
    fn fetch_page<'a>(
        &'a self,
        day: &'a str,
        cursor: Option<&'a str>,
    ) -> Pin<Box<dyn Future<Output = Result<StatementPage, SyncError>> + Send + 'a>> {
        Box::pin(async move {
            let mut url = format!(
                "{}/v1/transactions?date={}",
                self.base_url,
                percent_encode(day)
            );
            if let Some(cursor) = cursor {
                url.push_str("&after=");
                url.push_str(&percent_encode(cursor));
            }
            let response = self
                .client
                .get(&url)
                .bearer_auth(&self.api_key)
                .send()
                .await
                .map_err(|_| SyncError::new("SOURCE_UNAVAILABLE"))?;
            if !response.status().is_success() {
                // Ni corps ni en-têtes dans l'erreur : ils peuvent
                // contenir des données personnelles.
                return Err(SyncError::new("SOURCE_HTTP_ERROR"));
            }
            let mut response = response;
            let mut body: Vec<u8> = Vec::new();
            while let Some(chunk) = response
                .chunk()
                .await
                .map_err(|_| SyncError::new("SOURCE_UNAVAILABLE"))?
            {
                if body.len() + chunk.len() > 5_000_000 {
                    return Err(invalid_response());
                }
                body.extend_from_slice(&chunk);
            }
            let value: serde_json::Value =
                serde_json::from_slice(&body).map_err(|_| invalid_response())?;
            parse_wave_page(&value)
        })
    }
}

fn percent_encode(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                encoded.push(byte as char);
            }
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}

/// Analyse stricte d'une page Wave. Les montants doivent être des
/// chaînes d'entiers : un nombre JSON ou un décimal est rejeté,
/// jamais converti via un flottant. `counterparty_name` /
/// `counterparty_mobile` sont ignorés (abandonnés).
pub fn parse_wave_page(value: &serde_json::Value) -> Result<StatementPage, SyncError> {
    let root = value.as_object().ok_or_else(invalid_response)?;
    let items = root
        .get("items")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(invalid_response)?;
    let page_info = root
        .get("page_info")
        .and_then(serde_json::Value::as_object)
        .ok_or_else(invalid_response)?;
    let has_next_page = page_info
        .get("has_next_page")
        .and_then(serde_json::Value::as_bool)
        .ok_or_else(invalid_response)?;
    let end_cursor = match page_info.get("end_cursor") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(cursor)) => Some(cursor.clone()),
        Some(_) => return Err(invalid_response()),
    };
    if items.len() > 10_000 {
        return Err(invalid_response());
    }
    let mut movements = Vec::with_capacity(items.len());
    for item in items {
        let item = item.as_object().ok_or_else(invalid_response)?;
        let text = |key: &str| -> Result<String, SyncError> {
            item.get(key)
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
                .ok_or_else(invalid_response)
        };
        let balance_after_xof = match item.get("balance") {
            None | Some(serde_json::Value::Null) => None,
            Some(balance) => Some(parse_integer_string(balance)?),
        };
        let is_reversal = match item.get("is_reversal") {
            None | Some(serde_json::Value::Null) => false,
            Some(serde_json::Value::Bool(flag)) => *flag,
            Some(_) => return Err(invalid_response()),
        };
        let transaction_type = match item.get("transaction_type") {
            None | Some(serde_json::Value::Null) => None,
            Some(serde_json::Value::String(kind)) => Some(kind.clone()),
            Some(_) => return Err(invalid_response()),
        };
        movements.push(NormalizedMovement {
            timestamp: text("timestamp")?,
            transaction_id: text("transaction_id")?,
            amount_xof: parse_integer_string(item.get("amount").ok_or_else(invalid_response)?)?,
            fee_xof: parse_integer_string(item.get("fee").ok_or_else(invalid_response)?)?,
            currency: text("currency")?,
            balance_after_xof,
            is_reversal,
            transaction_type,
        });
    }
    Ok(StatementPage {
        movements,
        has_next_page,
        end_cursor,
    })
}

/// Entier XOF en chaîne (`-?[0-9]+`), borné `i64`. Tout le reste
/// (nombre JSON, décimal, signe `+`, espaces) est rejeté.
fn parse_integer_string(value: &serde_json::Value) -> Result<i64, SyncError> {
    let text = value.as_str().ok_or_else(invalid_response)?;
    let digits = text.strip_prefix('-').unwrap_or(text);
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(invalid_response());
    }
    text.parse::<i64>().map_err(|_| invalid_response())
}

/// Demande de synchronisation interne : connexion identifiée par
/// tenant + compte financier ; le pays vient du tenant, jamais d'un
/// défaut CI/SN. Pas de sous-comptes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WaveSyncRequest {
    pub tenant_id: String,
    pub financial_account_id: String,
    pub from_date: String,
    pub to_date: String,
}

/// Résumé d'un jour : importés, déjà présents, à vérifier, erreur et
/// curseur de reprise éventuels. Aucune donnée personnelle.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct WaveSyncDaySummary {
    pub date: String,
    pub status: String,
    pub imported: i64,
    pub already_present: i64,
    pub to_verify: i64,
    pub error: Option<String>,
    pub resume_cursor: Option<String>,
}

/// Résumé d'une synchronisation (jours traités + totaux). En cas
/// d'erreur sur un jour, les jours suivants ne sont pas traités : la
/// reprise repart du curseur signalé, sans trou silencieux.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct WaveSyncSummary {
    pub days: Vec<WaveSyncDaySummary>,
    pub imported: i64,
    pub already_present: i64,
    pub to_verify: i64,
}

/// Événement validé : équation principal/frais vérifiée.
struct ValidatedEvent {
    movement: NormalizedMovement,
    kind: &'static str,
    fee_component_xof: i64,
    principal_amount_xof: i64,
}

impl ValidatedEvent {
    fn principal_key(&self) -> String {
        format!("{}|{}|PRINCIPAL", self.movement.transaction_id, self.kind)
    }

    fn fee_key(&self) -> String {
        format!("{}|{}|FEE", self.movement.transaction_id, self.kind)
    }

    fn bank_ref(&self) -> String {
        format!("WAVE:{}:{}", self.movement.transaction_id, self.kind)
    }
}

/// Valide une page entière avant tout import : si un mouvement est
/// irréconciliable, rien de la page n'est importé et le checkpoint
/// n'avance pas. La chaîne de soldes est vérifiée quand les soldes
/// sont présents (`solde attendu + montant = solde rapporté`), y
/// compris à travers les pages via `expected_balance`.
fn validate_page(
    movements: Vec<NormalizedMovement>,
    mut expected_balance: Option<i64>,
) -> Result<(Vec<ValidatedEvent>, Option<i64>), SyncError> {
    let mut events = Vec::with_capacity(movements.len());
    for movement in movements {
        if movement.transaction_id.is_empty()
            || movement.transaction_id.len() > 128
            || movement
                .transaction_id
                .chars()
                .any(|c| c == '|' || c.is_control() || c.is_whitespace())
            || movement.timestamp.is_empty()
            || movement.timestamp.len() > 64
            || movement.timestamp.chars().any(|c| {
                !(c.is_ascii_digit() || matches!(c, '-' | ':' | 'T' | 'Z' | '+' | '.' | ' '))
            })
        {
            return Err(invalid_movement());
        }
        if movement.currency != "XOF" || movement.amount_xof == 0 {
            return Err(invalid_movement());
        }
        // Anomalie de signe : hors extourne, un frais négatif n'a pas
        // de sens dans le contrat documenté ; on signale, on ne
        // corrige pas en silence.
        if !movement.is_reversal && movement.fee_xof < 0 {
            return Err(invalid_movement());
        }
        let fee_magnitude = movement
            .fee_xof
            .checked_abs()
            .ok_or_else(invalid_movement)?;
        let fee_component_xof = if movement.is_reversal {
            fee_magnitude
        } else {
            fee_magnitude.checked_neg().ok_or_else(invalid_movement)?
        };
        let principal_amount_xof = movement
            .amount_xof
            .checked_sub(fee_component_xof)
            .ok_or_else(invalid_movement)?;
        if principal_amount_xof == 0
            || principal_amount_xof.signum() != movement.amount_xof.signum()
        {
            return Err(invalid_movement());
        }
        if let Some(expected) = expected_balance {
            let next = expected
                .checked_add(movement.amount_xof)
                .ok_or_else(|| SyncError::new("BALANCE_MISMATCH"))?;
            if let Some(reported) = movement.balance_after_xof {
                if reported != next {
                    return Err(SyncError::new("BALANCE_MISMATCH"));
                }
            }
            expected_balance = Some(next);
        } else if let Some(reported) = movement.balance_after_xof {
            expected_balance = Some(reported);
        }
        events.push(ValidatedEvent {
            kind: if movement.is_reversal {
                "REVERSAL"
            } else {
                "MOVEMENT"
            },
            movement,
            fee_component_xof,
            principal_amount_xof,
        });
    }
    Ok((events, expected_balance))
}

/// Date civile `YYYY-MM-DD` stricte -> jours depuis 1970-01-01
/// (algorithme civil, sans dépendance). Rejette les dates
/// inexistantes (30 février...).
fn parse_date_days(value: &str) -> Result<i64, SyncError> {
    let invalid = || SyncError::new("INVALID_DATE");
    let bytes = value.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return Err(invalid());
    }
    let number = |range: std::ops::Range<usize>| -> Result<i64, SyncError> {
        let part = value.get(range).ok_or_else(invalid)?;
        if !part.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(invalid());
        }
        part.parse::<i64>().map_err(|_| invalid())
    };
    let year = number(0..4)?;
    let month = number(5..7)?;
    let day = number(8..10)?;
    if !(1..=12).contains(&month) {
        return Err(invalid());
    }
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let month_days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ if leap => 29,
        _ => 28,
    };
    if day < 1 || day > month_days {
        return Err(invalid());
    }
    let adjusted_year = if month <= 2 { year - 1 } else { year };
    let era = if adjusted_year >= 0 {
        adjusted_year
    } else {
        adjusted_year - 399
    } / 400;
    let year_of_era = adjusted_year - era * 400;
    let shifted_month = if month > 2 { month - 3 } else { month + 9 };
    let day_of_year = (153 * shifted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    Ok(era * 146_097 + day_of_era - 719_468)
}

/// Inverse de [`parse_date_days`].
fn format_date_days(days: i64) -> String {
    let shifted = days + 719_468;
    let era = if shifted >= 0 {
        shifted
    } else {
        shifted - 146_096
    } / 146_097;
    let day_of_era = shifted - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

fn deterministic_id(prefix: &str, parts: &[&str]) -> String {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part.as_bytes());
        hasher.update([0]);
    }
    format!("{prefix}-{:x}", hasher.finalize())
}

fn sha256_hex(parts: &[&str]) -> String {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part.as_bytes());
        hasher.update([0]);
    }
    format!("{:x}", hasher.finalize())
}

/// Contexte d'un lot journalier.
struct BatchContext {
    batch_id: String,
    document_id: String,
    tenant_id: String,
    financial_account_id: String,
    date: String,
}

#[derive(Default)]
struct RunCounts {
    imported: i64,
    already_present: i64,
    to_verify: i64,
}

/// Erreur interne d'une transaction de page : `Retry` rejoue la page
/// entière (course perdue sur un garde d'unicité ou verrou SQLite),
/// la classification repart alors de l'état persisté.
enum PageTxError {
    Retry,
    Fatal(SyncError),
}

impl From<sqlx::Error> for PageTxError {
    fn from(error: sqlx::Error) -> Self {
        if is_retryable(&error) {
            PageTxError::Retry
        } else {
            PageTxError::Fatal(persistence_error())
        }
    }
}

/// Rejeu de page réservé aux gardes prévues par la conception
/// (#174, revue #173) : verrou SQLite / deadlock / sérialisation, et
/// violations d'unicité des gardes déterministes du moteur
/// (provenance, références de lignes, candidats, lots, documents).
/// Toute autre violation d'unicité est une erreur explicite
/// (`PERSISTENCE_ERROR` immédiat), jamais dix essais en silence.
fn is_retryable(error: &sqlx::Error) -> bool {
    let Some(database_error) = error.as_database_error() else {
        return false;
    };
    let message = database_error.message().to_ascii_lowercase();
    if message.contains("locked")
        || message.contains("busy")
        || message.contains("deadlock")
        || message.contains("serialization")
    {
        return true;
    }
    if database_error.kind() != sqlx::error::ErrorKind::UniqueViolation {
        return false;
    }
    // Le message porte la table/contrainte fautive sur SQLite
    // (« UNIQUE constraint failed: statement_lines.bank_ref ») comme
    // sur PostgreSQL (« duplicate key ... "statement_lines_..." »).
    [
        "statement_line_provenance",
        "statement_lines",
        "statement_sync_candidates",
        "statement_sync_batches",
        "source_documents",
        "match_suggestions",
        "match_entry_claims",
    ]
    .iter()
    .any(|guard| message.contains(guard))
}

/// Jours opérateur d'une plage valide (bornes incluses, 7 jours
/// maximum) : source unique de la validation de plage, partagée par
/// le moteur et la revendication de la route (#174).
pub(crate) fn sync_range_dates(from_date: &str, to_date: &str) -> Result<Vec<String>, SyncError> {
    let from_days = parse_date_days(from_date)?;
    let to_days = parse_date_days(to_date)?;
    if to_days < from_days {
        return Err(SyncError::new("INVALID_DATE_RANGE"));
    }
    if to_days - from_days + 1 > MAX_SYNC_DAYS {
        return Err(SyncError::new("RANGE_TOO_LARGE"));
    }
    Ok((0..=(to_days - from_days))
        .map(|offset| format_date_days(from_days + offset))
        .collect())
}

/// Valide une demande avant tout appel sortant : plage, pays du
/// tenant (CI/SN), propriété/type/activité du compte. Rend les jours
/// à synchroniser. La route l'appelle avant de revendiquer les
/// jours, le moteur la rejoue (défense en profondeur, même codes).
pub(crate) async fn validate_sync_request(
    pool: &AnyPool,
    request: &WaveSyncRequest,
) -> Result<Vec<String>, SyncError> {
    let dates = sync_range_dates(&request.from_date, &request.to_date)?;
    // Pays depuis le tenant, jamais un défaut : TG et tout autre pays
    // sont refusés dans ce périmètre (Wave CI/SN uniquement).
    let country: Option<String> =
        sqlx::query_scalar("SELECT country_code FROM tenants WHERE id = $1")
            .bind(&request.tenant_id)
            .fetch_optional(pool)
            .await
            .map_err(|_| persistence_error())?;
    let country = country.ok_or_else(|| SyncError::new("TENANT_NOT_FOUND"))?;
    if country != "CI" && country != "SN" {
        return Err(SyncError::new("COUNTRY_NOT_SUPPORTED"));
    }
    // Propriété et type vérifiés côté serveur : le compte doit
    // appartenir au tenant, être Mobile Money WAVE et actif.
    let account = sqlx::query(
        "SELECT kind, mm_operator, is_active FROM financial_accounts \
         WHERE id = $1 AND tenant_id = $2",
    )
    .bind(&request.financial_account_id)
    .bind(&request.tenant_id)
    .fetch_optional(pool)
    .await
    .map_err(|_| persistence_error())?;
    let account = account.ok_or_else(|| SyncError::new("ACCOUNT_NOT_FOUND"))?;
    let kind: String = account.try_get("kind").map_err(|_| persistence_error())?;
    let operator: Option<String> = account
        .try_get("mm_operator")
        .map_err(|_| persistence_error())?;
    let is_active: i32 = account
        .try_get("is_active")
        .map_err(|_| persistence_error())?;
    if kind == "CASH" {
        // #210 : une caisse n'a pas d'API bancaire, refus nommé 409.
        return Err(SyncError::new("CASH_REGISTER_WAVE_SYNC_REFUSED"));
    }
    if kind != "MOBILE_MONEY" || operator.as_deref() != Some("WAVE") {
        return Err(SyncError::new("ACCOUNT_NOT_WAVE"));
    }
    if is_active == 0 {
        return Err(SyncError::new("ACCOUNT_INACTIVE"));
    }
    Ok(dates)
}

/// Synchronise un jour ou une courte plage bornée (7 jours max) pour
/// un compte Wave CI/SN, à la demande. `now` est l'horodatage ISO
/// fourni par l'appelant (traçabilité, déterminisme des tests).
///
/// Les erreurs de demande (pays, compte, plage) sont rendues en
/// `Err` ; les erreurs de source/page sont portées par le résumé du
/// jour concerné, avec le curseur de reprise, et arrêtent la plage.
pub async fn sync_wave(
    pool: &AnyPool,
    source: &dyn StatementSource,
    request: &WaveSyncRequest,
    now: &str,
) -> Result<WaveSyncSummary, SyncError> {
    let dates = validate_sync_request(pool, request).await?;

    let mut summary = WaveSyncSummary {
        days: Vec::new(),
        imported: 0,
        already_present: 0,
        to_verify: 0,
    };
    for date in &dates {
        let day = sync_day(pool, source, request, date, now).await?;
        summary.imported += day.imported;
        summary.already_present += day.already_present;
        summary.to_verify += day.to_verify;
        let failed = day.error.is_some();
        summary.days.push(day);
        if failed {
            break;
        }
    }
    Ok(summary)
}

async fn sync_day(
    pool: &AnyPool,
    source: &dyn StatementSource,
    request: &WaveSyncRequest,
    date: &str,
    now: &str,
) -> Result<WaveSyncDaySummary, SyncError> {
    let batch = BatchContext {
        batch_id: deterministic_id(
            "wsb",
            &[
                &request.tenant_id,
                &request.financial_account_id,
                "WAVE",
                date,
            ],
        ),
        document_id: deterministic_id(
            "wsd",
            &[
                &request.tenant_id,
                &request.financial_account_id,
                "WAVE",
                date,
                "document",
            ],
        ),
        tenant_id: request.tenant_id.clone(),
        financial_account_id: request.financial_account_id.clone(),
        date: date.to_owned(),
    };
    let (mut cursor, mut expected_balance) = ensure_batch(pool, &batch, now).await?;
    let mut counts = RunCounts::default();
    let mut seen_cursors: HashSet<String> = HashSet::new();
    if let Some(start) = &cursor {
        seen_cursors.insert(start.clone());
    }

    for page_index in 0..MAX_PAGES_PER_DAY {
        let page = match source.fetch_page(date, cursor.as_deref()).await {
            Ok(page) => page,
            Err(error) => {
                return Ok(mark_error(pool, &batch, &counts, cursor, error, now).await);
            }
        };
        let (events, next_balance) = match validate_page(page.movements, expected_balance) {
            Ok(validated) => validated,
            Err(error) => {
                // Page invalide : rien n'est importé, le checkpoint
                // reste sur le curseur qui a produit cette page.
                return Ok(mark_error(pool, &batch, &counts, cursor, error, now).await);
            }
        };
        // Curseur figé : page valide importée, mais le checkpoint ne
        // dépasse pas cette page (reprise = relecture dédupliquée),
        // et l'exécution s'arrête sans boucler.
        let frozen = page.has_next_page
            && match &page.end_cursor {
                None => true,
                Some(end) => {
                    end.is_empty()
                        || cursor.as_deref() == Some(end.as_str())
                        || seen_cursors.contains(end)
                }
            };
        let next_cursor = if page.has_next_page && !frozen {
            page.end_cursor.clone()
        } else if frozen {
            cursor.clone()
        } else {
            None
        };
        // Solde du checkpoint : apparié au curseur stocké. En cas de
        // curseur figé, le checkpoint reste avant la page, donc le
        // solde aussi, sinon la relecture à la reprise romprait la
        // chaîne de soldes.
        let checkpoint_balance = if frozen {
            expected_balance
        } else {
            next_balance
        };
        match persist_page(
            pool,
            &batch,
            &events,
            next_cursor.as_deref(),
            checkpoint_balance,
            &counts,
            now,
        )
        .await
        {
            Ok(page_counts) => {
                counts.imported += page_counts.imported;
                counts.already_present += page_counts.already_present;
                counts.to_verify += page_counts.to_verify;
            }
            Err(error) => {
                return Ok(mark_error(pool, &batch, &counts, cursor, error, now).await);
            }
        }
        expected_balance = next_balance;
        if frozen {
            return Ok(mark_error(
                pool,
                &batch,
                &counts,
                cursor,
                SyncError::new("FROZEN_CURSOR"),
                now,
            )
            .await);
        }
        if !page.has_next_page {
            return finalize_day(pool, &batch, &counts, now).await;
        }
        if let Some(end) = &page.end_cursor {
            seen_cursors.insert(end.clone());
        }
        cursor = page.end_cursor;
        if page_index + 1 == MAX_PAGES_PER_DAY {
            // Borne atteinte : checkpoint sur la page suivante, la
            // reprise continue au-delà sans relire le début.
            return Ok(mark_error(
                pool,
                &batch,
                &counts,
                cursor,
                SyncError::new("TOO_MANY_PAGES"),
                now,
            )
            .await);
        }
    }
    // Inatteignable : la boucle rend toujours la main à la dernière
    // page (fin, erreur ou borne).
    Err(persistence_error())
}

/// Crée (ou retrouve) le document interne et le lot du jour, puis
/// décide de la reprise : curseur conservé seulement si le lot est
/// `IN_PROGRESS`/`ERROR`/`TO_VERIFY` avec un curseur ; un lot
/// `COMPLETED` (ou `TO_VERIFY` sans curseur) repart du début et la
/// déduplication tranche. Rend `(curseur de départ, solde attendu)`.
async fn ensure_batch(
    pool: &AnyPool,
    batch: &BatchContext,
    now: &str,
) -> Result<(Option<String>, Option<i64>), SyncError> {
    for attempt in 0..8 {
        match ensure_batch_once(pool, batch, now).await {
            Ok(start) => return Ok(start),
            Err(PageTxError::Retry) => {
                tokio::time::sleep(std::time::Duration::from_millis(15 * (attempt + 1))).await;
            }
            Err(PageTxError::Fatal(error)) => return Err(error),
        }
    }
    Err(persistence_error())
}

async fn ensure_batch_once(
    pool: &AnyPool,
    batch: &BatchContext,
    now: &str,
) -> Result<(Option<String>, Option<i64>), PageTxError> {
    let mut tx = pool.begin().await?;
    let document_sha = sha256_hex(&[
        "wave-api",
        &batch.tenant_id,
        &batch.financial_account_id,
        &batch.date,
    ]);
    // Document source interne du lot : aucun PDF inventé, aucune
    // pièce externe. L'URI ne porte que l'empreinte.
    sqlx::query(
        "INSERT INTO source_documents \
         (id, tenant_id, channel, storage_uri, sha256, mime_type, received_at, \
          doc_type, triage_status, mm_operator, financial_account_id) \
         VALUES ($1, $2, 'MOBILE_MONEY_STATEMENT', $3, $4, 'application/json', $5, \
                 'MOBILE_MONEY_STATEMENT', 'ACCEPTED', 'WAVE', $6) \
         ON CONFLICT DO NOTHING",
    )
    .bind(&batch.document_id)
    .bind(&batch.tenant_id)
    .bind(format!("internal://wave-api/{document_sha}"))
    .bind(&document_sha)
    .bind(now)
    .bind(&batch.financial_account_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO statement_sync_batches \
         (id, tenant_id, financial_account_id, source_mode, operator, operator_date, \
          document_id, status, cursor, created_at, updated_at) \
         VALUES ($1, $2, $3, 'API', 'WAVE', $4, $5, 'IN_PROGRESS', NULL, $6, $6) \
         ON CONFLICT DO NOTHING",
    )
    .bind(&batch.batch_id)
    .bind(&batch.tenant_id)
    .bind(&batch.financial_account_id)
    .bind(&batch.date)
    .bind(&batch.document_id)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    let row = sqlx::query(
        "SELECT status, cursor, last_balance_xof FROM statement_sync_batches WHERE id = $1",
    )
    .bind(&batch.batch_id)
    .fetch_one(&mut *tx)
    .await?;
    let status: String = row
        .try_get("status")
        .map_err(|_| PageTxError::Fatal(persistence_error()))?;
    let stored_cursor: Option<String> = row
        .try_get("cursor")
        .map_err(|_| PageTxError::Fatal(persistence_error()))?;
    let stored_balance: Option<i64> = row
        .try_get("last_balance_xof")
        .map_err(|_| PageTxError::Fatal(persistence_error()))?;
    let resume = matches!(status.as_str(), "IN_PROGRESS" | "ERROR" | "TO_VERIFY")
        && stored_cursor.as_deref().is_some_and(|c| !c.is_empty());
    let (cursor, balance) = if resume {
        (stored_cursor, stored_balance)
    } else {
        (None, None)
    };
    sqlx::query(
        "UPDATE statement_sync_batches \
         SET status = 'IN_PROGRESS', cursor = $2, last_balance_xof = $3, \
             imported_count = 0, already_present_count = 0, to_verify_count = 0, \
             last_error_code = NULL, updated_at = $4 \
         WHERE id = $1",
    )
    .bind(&batch.batch_id)
    .bind(&cursor)
    .bind(balance)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok((cursor, balance))
}

/// Marque le lot en erreur avec le checkpoint de reprise (dernier
/// curseur valide) et rend le résumé du jour. Best effort : si
/// l'écriture échoue, le résumé porte quand même l'erreur.
async fn mark_error(
    pool: &AnyPool,
    batch: &BatchContext,
    counts: &RunCounts,
    resume_cursor: Option<String>,
    error: SyncError,
    now: &str,
) -> WaveSyncDaySummary {
    // Même règle qu'en finalisation : le compteur égale les lignes
    // candidates présentes, y compris celles d'une exécution
    // précédente du même jour.
    let candidate_rows: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM statement_sync_candidates WHERE sync_batch_id = $1",
    )
    .bind(&batch.batch_id)
    .fetch_one(pool)
    .await
    .unwrap_or(counts.to_verify);
    for attempt in 0..8 {
        let result = sqlx::query(
            "UPDATE statement_sync_batches \
             SET status = 'ERROR', cursor = $2, imported_count = $3, \
                 already_present_count = $4, to_verify_count = $5, \
                 last_error_code = $6, updated_at = $7 \
             WHERE id = $1",
        )
        .bind(&batch.batch_id)
        .bind(&resume_cursor)
        .bind(counts.imported)
        .bind(counts.already_present)
        .bind(candidate_rows)
        .bind(error.code())
        .bind(now)
        .execute(pool)
        .await;
        match result {
            Ok(_) => break,
            Err(sqlx_error) if is_retryable(&sqlx_error) => {
                tokio::time::sleep(std::time::Duration::from_millis(15 * (attempt + 1))).await;
            }
            Err(_) => break,
        }
    }
    WaveSyncDaySummary {
        date: batch.date.clone(),
        status: "ERROR".to_owned(),
        imported: counts.imported,
        already_present: counts.already_present,
        to_verify: candidate_rows,
        error: Some(error.code().to_owned()),
        resume_cursor,
    }
}

/// Fin de jour : suggestions 1:1 du moteur existant seulement si le
/// lot ne porte aucun candidat (lot suspect hors lignes proposées),
/// puis statut `COMPLETED`/`TO_VERIFY`, curseur effacé — dans la
/// même transaction.
async fn finalize_day(
    pool: &AnyPool,
    batch: &BatchContext,
    counts: &RunCounts,
    now: &str,
) -> Result<WaveSyncDaySummary, SyncError> {
    for attempt in 0..8 {
        match finalize_day_once(pool, batch, counts, now).await {
            Ok(summary) => return Ok(summary),
            Err(PageTxError::Retry) => {
                tokio::time::sleep(std::time::Duration::from_millis(15 * (attempt + 1))).await;
            }
            Err(PageTxError::Fatal(error)) => {
                return Ok(mark_error(pool, batch, counts, None, error, now).await);
            }
        }
    }
    Ok(mark_error(pool, batch, counts, None, persistence_error(), now).await)
}

async fn finalize_day_once(
    pool: &AnyPool,
    batch: &BatchContext,
    counts: &RunCounts,
    now: &str,
) -> Result<WaveSyncDaySummary, PageTxError> {
    let mut tx = pool.begin().await?;
    sqlx::query("UPDATE statement_sync_batches SET updated_at = $2 WHERE id = $1")
        .bind(&batch.batch_id)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    let candidates: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM statement_sync_candidates WHERE sync_batch_id = $1",
    )
    .bind(&batch.batch_id)
    .fetch_one(&mut *tx)
    .await?;
    if candidates == 0 {
        crate::reconciliation::generate_for_document_tx(
            &mut tx,
            &batch.tenant_id,
            &batch.document_id,
            now,
        )
        .await
        .map_err(|_| PageTxError::Fatal(persistence_error()))?;
    }
    let status = if candidates > 0 {
        "TO_VERIFY"
    } else {
        "COMPLETED"
    };
    // Compteur `to_verify` du lot = lignes candidates présentes
    // (#174) : au rejeu, aucun candidat n'est réinséré
    // (`ON CONFLICT DO NOTHING`) et le compteur reste égal aux
    // lignes, jamais remis à zéro sous un lot TO_VERIFY. Le résumé
    // porte le même nombre : l'écran ne peut pas annoncer « 0 à
    // vérifier » sur un lot qui en porte.
    sqlx::query(
        "UPDATE statement_sync_batches \
         SET status = $2, cursor = NULL, imported_count = $3, \
             already_present_count = $4, to_verify_count = $5, \
             last_error_code = NULL, updated_at = $6 \
         WHERE id = $1",
    )
    .bind(&batch.batch_id)
    .bind(status)
    .bind(counts.imported)
    .bind(counts.already_present)
    .bind(candidates)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(WaveSyncDaySummary {
        date: batch.date.clone(),
        status: status.to_owned(),
        imported: counts.imported,
        already_present: counts.already_present,
        to_verify: candidates,
        error: None,
        resume_cursor: None,
    })
}

/// Persiste une page validée et avance le checkpoint dans la même
/// transaction : lignes, provenance, candidats et curseur sont
/// atomiques. Une course perdue rejoue la page entière (les gardes
/// d'unicité déterministes tranchent, aucun doublon).
async fn persist_page(
    pool: &AnyPool,
    batch: &BatchContext,
    events: &[ValidatedEvent],
    next_cursor: Option<&str>,
    next_balance: Option<i64>,
    counts_before: &RunCounts,
    now: &str,
) -> Result<RunCounts, SyncError> {
    for attempt in 0..10 {
        match persist_page_once(
            pool,
            batch,
            events,
            next_cursor,
            next_balance,
            counts_before,
            now,
        )
        .await
        {
            Ok(counts) => return Ok(counts),
            Err(PageTxError::Retry) => {
                tokio::time::sleep(std::time::Duration::from_millis(15 * (attempt + 1))).await;
            }
            Err(PageTxError::Fatal(error)) => return Err(error),
        }
    }
    Err(persistence_error())
}

async fn persist_page_once(
    pool: &AnyPool,
    batch: &BatchContext,
    events: &[ValidatedEvent],
    next_cursor: Option<&str>,
    next_balance: Option<i64>,
    counts_before: &RunCounts,
    now: &str,
) -> Result<RunCounts, PageTxError> {
    let mut tx = pool.begin().await?;
    // Verrou du lot en premier : sérialise persistance de page et
    // finalisation du même jour, pour qu'un candidat concurrent ne
    // puisse pas apparaître après la génération des suggestions.
    sqlx::query("UPDATE statement_sync_batches SET updated_at = $2 WHERE id = $1")
        .bind(&batch.batch_id)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    let mut counts = RunCounts::default();
    for event in events {
        classify_event(&mut tx, batch, event, &mut counts, now).await?;
    }
    sqlx::query(
        "UPDATE statement_sync_batches \
         SET status = 'IN_PROGRESS', cursor = $2, last_balance_xof = $3, \
             imported_count = $4, already_present_count = $5, \
             to_verify_count = $6, updated_at = $7 \
         WHERE id = $1",
    )
    .bind(&batch.batch_id)
    .bind(next_cursor)
    .bind(next_balance)
    .bind(counts_before.imported + counts.imported)
    .bind(counts_before.already_present + counts.already_present)
    .bind(counts_before.to_verify + counts.to_verify)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(counts)
}

struct ProvenanceRow {
    statement_line_id: String,
    operator_timestamp: String,
    wallet_amount_xof: i64,
    fee_component_xof: i64,
    principal_amount_xof: i64,
}

async fn provenance_for(
    tx: &mut Transaction<'_, Any>,
    batch: &BatchContext,
    event_key: &str,
) -> Result<Option<ProvenanceRow>, PageTxError> {
    let row = sqlx::query(
        "SELECT statement_line_id, operator_timestamp, wallet_amount_xof, \
                fee_component_xof, principal_amount_xof \
         FROM statement_line_provenance \
         WHERE tenant_id = $1 AND financial_account_id = $2 AND event_key = $3",
    )
    .bind(&batch.tenant_id)
    .bind(&batch.financial_account_id)
    .bind(event_key)
    .fetch_optional(&mut **tx)
    .await?;
    match row {
        None => Ok(None),
        Some(row) => Ok(Some(ProvenanceRow {
            statement_line_id: row
                .try_get("statement_line_id")
                .map_err(|_| PageTxError::Fatal(persistence_error()))?,
            operator_timestamp: row
                .try_get("operator_timestamp")
                .map_err(|_| PageTxError::Fatal(persistence_error()))?,
            wallet_amount_xof: row
                .try_get("wallet_amount_xof")
                .map_err(|_| PageTxError::Fatal(persistence_error()))?,
            fee_component_xof: row
                .try_get("fee_component_xof")
                .map_err(|_| PageTxError::Fatal(persistence_error()))?,
            principal_amount_xof: row
                .try_get("principal_amount_xof")
                .map_err(|_| PageTxError::Fatal(persistence_error()))?,
        })),
    }
}

fn provenance_matches(row: &ProvenanceRow, event: &ValidatedEvent) -> bool {
    row.operator_timestamp == event.movement.timestamp
        && row.wallet_amount_xof == event.movement.amount_xof
        && row.fee_component_xof == event.fee_component_xof
        && row.principal_amount_xof == event.principal_amount_xof
}

struct ExistingLine {
    id: String,
    amount_xof: i64,
    match_status: String,
    fee_source_line_id: Option<String>,
}

async fn lines_by_refs(
    tx: &mut Transaction<'_, Any>,
    batch: &BatchContext,
    refs: &[String],
    is_fee: i32,
) -> Result<Vec<ExistingLine>, PageTxError> {
    let mut lines = Vec::new();
    for bank_ref in refs {
        let rows = sqlx::query(
            "SELECT id, amount_xof, match_status, fee_source_line_id \
             FROM statement_lines \
             WHERE tenant_id = $1 AND financial_account_id = $2 \
               AND bank_ref = $3 AND is_fee = $4 ORDER BY id",
        )
        .bind(&batch.tenant_id)
        .bind(&batch.financial_account_id)
        .bind(bank_ref)
        .bind(is_fee)
        .fetch_all(&mut **tx)
        .await?;
        for row in rows {
            lines.push(ExistingLine {
                id: row
                    .try_get("id")
                    .map_err(|_| PageTxError::Fatal(persistence_error()))?,
                amount_xof: row
                    .try_get("amount_xof")
                    .map_err(|_| PageTxError::Fatal(persistence_error()))?,
                match_status: row
                    .try_get("match_status")
                    .map_err(|_| PageTxError::Fatal(persistence_error()))?,
                fee_source_line_id: row
                    .try_get("fee_source_line_id")
                    .map_err(|_| PageTxError::Fatal(persistence_error()))?,
            });
        }
    }
    Ok(lines)
}

async fn insert_candidate(
    tx: &mut Transaction<'_, Any>,
    batch: &BatchContext,
    event: &ValidatedEvent,
    reason_code: &str,
    existing_line_id: Option<&str>,
    counts: &mut RunCounts,
    now: &str,
) -> Result<(), PageTxError> {
    let candidate_id = deterministic_id(
        "wsc",
        &[&batch.batch_id, &event.principal_key(), reason_code],
    );
    let inserted = sqlx::query(
        "INSERT INTO statement_sync_candidates \
         (id, sync_batch_id, tenant_id, financial_account_id, event_key, \
          transaction_id, event_kind, wallet_amount_xof, fee_component_xof, \
          principal_amount_xof, reason_code, existing_statement_line_id, \
          status, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, \
                 'TO_VERIFY', $13, $13) \
         ON CONFLICT DO NOTHING",
    )
    .bind(&candidate_id)
    .bind(&batch.batch_id)
    .bind(&batch.tenant_id)
    .bind(&batch.financial_account_id)
    .bind(event.principal_key())
    .bind(&event.movement.transaction_id)
    .bind(event.kind)
    .bind(event.movement.amount_xof)
    .bind(event.fee_component_xof)
    .bind(event.principal_amount_xof)
    .bind(reason_code)
    .bind(existing_line_id)
    .bind(now)
    .execute(&mut **tx)
    .await?;
    // Compteur exact (#174) : seuls les candidats réellement insérés
    // comptent. Au rejeu ou en concurrence, `ON CONFLICT DO NOTHING`
    // n'insère rien et le compteur du lot égale les lignes présentes.
    if inserted.rows_affected() > 0 {
        counts.to_verify += 1;
    }
    Ok(())
}

fn sanitized_transaction_type(event: &ValidatedEvent) -> Option<String> {
    let kind = event.movement.transaction_type.as_ref()?;
    let cleaned: String = kind
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .take(40)
        .collect();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

fn principal_label(event: &ValidatedEvent) -> String {
    let base = if event.movement.is_reversal {
        "Wave extourne"
    } else {
        "Wave mouvement"
    };
    match sanitized_transaction_type(event) {
        Some(kind) => format!("{base} {kind}"),
        None => base.to_owned(),
    }
}

async fn next_line_no(
    tx: &mut Transaction<'_, Any>,
    batch: &BatchContext,
) -> Result<i32, PageTxError> {
    let line_no: i32 = sqlx::query_scalar(
        "SELECT CAST(COALESCE(MAX(line_no), 0) + 1 AS INTEGER) \
         FROM statement_lines WHERE document_id = $1",
    )
    .bind(&batch.document_id)
    .fetch_one(&mut **tx)
    .await?;
    Ok(line_no)
}

#[allow(clippy::too_many_arguments)]
async fn insert_statement_line(
    tx: &mut Transaction<'_, Any>,
    batch: &BatchContext,
    line_id: &str,
    label: &str,
    amount_xof: i64,
    balance_after_xof: Option<i64>,
    bank_ref: &str,
    is_fee: i32,
    fee_source_line_id: Option<&str>,
    now: &str,
) -> Result<(), PageTxError> {
    let line_no = next_line_no(tx, batch).await?;
    let inserted = sqlx::query(
        "INSERT INTO statement_lines \
         (id, tenant_id, financial_account_id, document_id, line_no, value_date, \
          label, amount_xof, balance_after_xof, counterparty, bank_ref, is_fee, \
          fee_source_line_id, match_status, created_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, NULL, $10, $11, $12, \
                 'UNMATCHED', $13) \
         ON CONFLICT DO NOTHING",
    )
    .bind(line_id)
    .bind(&batch.tenant_id)
    .bind(&batch.financial_account_id)
    .bind(&batch.document_id)
    .bind(line_no)
    .bind(&batch.date)
    .bind(label)
    .bind(amount_xof)
    .bind(balance_after_xof)
    .bind(bank_ref)
    .bind(is_fee)
    .bind(fee_source_line_id)
    .bind(now)
    .execute(&mut **tx)
    .await?;
    if inserted.rows_affected() == 0 {
        // Course perdue (identifiant déterministe, référence ou
        // numéro de ligne) : rejouer la page sur l'état persisté.
        return Err(PageTxError::Retry);
    }
    Ok(())
}

async fn insert_provenance(
    tx: &mut Transaction<'_, Any>,
    batch: &BatchContext,
    event: &ValidatedEvent,
    statement_line_id: &str,
    component: &str,
    event_key: &str,
    now: &str,
) -> Result<(), PageTxError> {
    sqlx::query(
        "INSERT INTO statement_line_provenance \
         (statement_line_id, tenant_id, financial_account_id, sync_batch_id, \
          source_mode, operator, operator_date, operator_timestamp, \
          transaction_id, event_kind, component, event_key, wallet_amount_xof, \
          fee_component_xof, principal_amount_xof, created_at) \
         VALUES ($1, $2, $3, $4, 'API', 'WAVE', $5, $6, $7, $8, $9, $10, \
                 $11, $12, $13, $14)",
    )
    .bind(statement_line_id)
    .bind(&batch.tenant_id)
    .bind(&batch.financial_account_id)
    .bind(&batch.batch_id)
    .bind(&batch.date)
    .bind(&event.movement.timestamp)
    .bind(&event.movement.transaction_id)
    .bind(event.kind)
    .bind(component)
    .bind(event_key)
    .bind(event.movement.amount_xof)
    .bind(event.fee_component_xof)
    .bind(event.principal_amount_xof)
    .bind(now)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Importe la ligne de frais séparée liée à `principal_line_id`
/// (ligne API ou ligne fichier prouvée), avec sa provenance.
async fn import_fee_line(
    tx: &mut Transaction<'_, Any>,
    batch: &BatchContext,
    event: &ValidatedEvent,
    principal_line_id: &str,
    now: &str,
) -> Result<(), PageTxError> {
    let fee_line_id = deterministic_id(
        "wsl",
        &[
            &batch.tenant_id,
            &batch.financial_account_id,
            &event.fee_key(),
        ],
    );
    insert_statement_line(
        tx,
        batch,
        &fee_line_id,
        "Wave frais",
        event.fee_component_xof,
        None,
        &format!("{}:FEE", event.bank_ref()),
        1,
        Some(principal_line_id),
        now,
    )
    .await?;
    insert_provenance(tx, batch, event, &fee_line_id, "FEE", &event.fee_key(), now).await
}

/// Classe un événement : déjà présent (rejeu API ou fichier prouvé
/// par référence+type), candidat à vérifier, ou import. Jamais de
/// fusion automatique sur montant/date, jamais de réécriture d'une
/// ligne existante (montant, statut, rapprochement intacts).
async fn classify_event(
    tx: &mut Transaction<'_, Any>,
    batch: &BatchContext,
    event: &ValidatedEvent,
    counts: &mut RunCounts,
    now: &str,
) -> Result<(), PageTxError> {
    let wallet = event.movement.amount_xof;
    let principal = event.principal_amount_xof;
    let fee_component = event.fee_component_xof;
    let conflict_reason = if event.movement.is_reversal {
        "INDISTINGUISHABLE_REVERSAL"
    } else {
        "EVENT_CONFLICT"
    };

    // 1. Rejeu API : la provenance tranche.
    if let Some(existing) = provenance_for(tx, batch, &event.principal_key()).await? {
        if provenance_matches(&existing, event) {
            counts.already_present += 1;
        } else {
            insert_candidate(
                tx,
                batch,
                event,
                conflict_reason,
                Some(&existing.statement_line_id),
                counts,
                now,
            )
            .await?;
        }
        return Ok(());
    }
    let mut fee_already_imported = false;
    if fee_component != 0 {
        if let Some(existing) = provenance_for(tx, batch, &event.fee_key()).await? {
            if provenance_matches(&existing, event) {
                fee_already_imported = true;
            } else {
                insert_candidate(
                    tx,
                    batch,
                    event,
                    conflict_reason,
                    Some(&existing.statement_line_id),
                    counts,
                    now,
                )
                .await?;
                return Ok(());
            }
        }
    }

    // 2. Fichier prouvé : même compte, référence opérateur reconnue
    //    et type principal/frais concordant. Une référence fichier
    //    brute (identifiant seul, ou `<id>-FEE`) ne vaut que pour le
    //    mouvement : une extourne ne se compare qu'à la référence
    //    explicite `WAVE:<id>:REVERSAL` (#174, revue #173), sinon un
    //    relevé fichier ne contenant que le paiement faisait
    //    ressortir l'extourne API en faux `AMOUNT_MISMATCH_REF`.
    let transaction_id = &event.movement.transaction_id;
    let principal_refs = if event.movement.is_reversal {
        vec![event.bank_ref()]
    } else {
        vec![transaction_id.clone(), event.bank_ref()]
    };
    let fee_refs = if event.movement.is_reversal {
        vec![format!("{}:FEE", event.bank_ref())]
    } else {
        vec![
            format!("{transaction_id}-FEE"),
            format!("{}:FEE", event.bank_ref()),
        ]
    };
    let principal_lines = lines_by_refs(tx, batch, &principal_refs, 0).await?;
    let fee_lines = lines_by_refs(tx, batch, &fee_refs, 1).await?;

    if principal_lines.len() > 1 {
        insert_candidate(
            tx,
            batch,
            event,
            "AMBIGUOUS_FILE_REF",
            Some(&principal_lines[0].id),
            counts,
            now,
        )
        .await?;
        return Ok(());
    }

    if let Some(file_principal) = principal_lines.first() {
        if file_principal.amount_xof == principal {
            // Représentation fichier en principal brut : les frais
            // doivent exister en ligne séparée concordante, sinon
            // signaler sans rien importer (lier une ligne de frais
            // changerait la cible de rapprochement).
            if (fee_component == 0 && fee_lines.is_empty())
                || (fee_component != 0
                    && fee_lines
                        .iter()
                        .any(|line| line.amount_xof == fee_component))
            {
                counts.already_present += 1;
            } else if fee_lines.is_empty() {
                insert_candidate(
                    tx,
                    batch,
                    event,
                    "FEE_NOT_IN_FILE",
                    Some(&file_principal.id),
                    counts,
                    now,
                )
                .await?;
            } else {
                insert_candidate(
                    tx,
                    batch,
                    event,
                    "FEE_MISMATCH",
                    Some(&fee_lines[0].id),
                    counts,
                    now,
                )
                .await?;
            }
            return Ok(());
        }
        if file_principal.amount_xof == wallet && fee_component != 0 {
            // Représentation fichier en effet portefeuille : la cible
            // de rapprochement ne devient le principal qu'une fois
            // les frais séparés et liés.
            if fee_already_imported {
                counts.already_present += 1;
                return Ok(());
            }
            if let Some(file_fee) = fee_lines
                .iter()
                .find(|line| line.amount_xof == fee_component)
            {
                if file_fee.fee_source_line_id.as_deref() == Some(file_principal.id.as_str()) {
                    counts.already_present += 1;
                } else if file_fee.fee_source_line_id.is_none()
                    && file_principal.match_status == "UNMATCHED"
                    && !has_allocations(tx, batch, &file_principal.id).await?
                {
                    // Liaison seule : aucun montant ni statut modifié.
                    sqlx::query(
                        "UPDATE statement_lines SET fee_source_line_id = $3 \
                         WHERE tenant_id = $1 AND id = $2 \
                           AND fee_source_line_id IS NULL",
                    )
                    .bind(&batch.tenant_id)
                    .bind(&file_fee.id)
                    .bind(&file_principal.id)
                    .execute(&mut **tx)
                    .await?;
                    counts.already_present += 1;
                } else {
                    insert_candidate(
                        tx,
                        batch,
                        event,
                        "FEE_MISMATCH",
                        Some(&file_fee.id),
                        counts,
                        now,
                    )
                    .await?;
                }
                return Ok(());
            }
            if !fee_lines.is_empty() {
                insert_candidate(
                    tx,
                    batch,
                    event,
                    "FEE_MISMATCH",
                    Some(&fee_lines[0].id),
                    counts,
                    now,
                )
                .await?;
                return Ok(());
            }
            if file_principal.match_status != "UNMATCHED"
                || has_allocations(tx, batch, &file_principal.id).await?
            {
                // Séparer les frais changerait la cible d'une ligne
                // déjà proposée/rapprochée/ventilée : arbitrage.
                insert_candidate(
                    tx,
                    batch,
                    event,
                    "FEE_NOT_IN_FILE",
                    Some(&file_principal.id),
                    counts,
                    now,
                )
                .await?;
                return Ok(());
            }
            import_fee_line(tx, batch, event, &file_principal.id, now).await?;
            counts.imported += 1;
            return Ok(());
        }
        insert_candidate(
            tx,
            batch,
            event,
            "AMOUNT_MISMATCH_REF",
            Some(&file_principal.id),
            counts,
            now,
        )
        .await?;
        return Ok(());
    }

    if fee_already_imported || !fee_lines.is_empty() {
        let existing = fee_lines.first().map(|line| line.id.as_str());
        insert_candidate(
            tx,
            batch,
            event,
            "FEE_WITHOUT_PRINCIPAL",
            existing,
            counts,
            now,
        )
        .await?;
        return Ok(());
    }

    // 3. Aucune référence fiable : une ligne fichier du même compte,
    //    même date et montant compatible, sans provenance API, peut
    //    être le même argent. On signale, on n'importe pas, et on ne
    //    fusionne jamais sur montant/date. Faux positifs possibles :
    //    c'est le prix de ne pas doubler un relevé fichier.
    let unproven: Option<String> = sqlx::query_scalar(
        "SELECT l.id FROM statement_lines l \
         WHERE l.tenant_id = $1 AND l.financial_account_id = $2 \
           AND l.value_date = $3 AND l.is_fee = 0 \
           AND (l.amount_xof = $4 OR l.amount_xof = $5) \
           AND l.document_id <> $6 \
           AND (l.bank_ref IS NULL OR l.bank_ref NOT IN ($7, $8, $9, $10)) \
           AND NOT EXISTS (SELECT 1 FROM statement_line_provenance p \
                           WHERE p.tenant_id = l.tenant_id \
                             AND p.statement_line_id = l.id) \
         ORDER BY l.id LIMIT 1",
    )
    .bind(&batch.tenant_id)
    .bind(&batch.financial_account_id)
    .bind(&batch.date)
    .bind(wallet)
    .bind(principal)
    .bind(&batch.document_id)
    .bind(transaction_id)
    .bind(event.bank_ref())
    .bind(format!("WAVE:{transaction_id}:MOVEMENT"))
    .bind(format!("WAVE:{transaction_id}:REVERSAL"))
    .fetch_optional(&mut **tx)
    .await?;
    if let Some(existing_line_id) = unproven {
        insert_candidate(
            tx,
            batch,
            event,
            "UNPROVEN_FILE_CANDIDATE",
            Some(&existing_line_id),
            counts,
            now,
        )
        .await?;
        return Ok(());
    }

    // 4. Import : principal = effet portefeuille inchangé, frais
    //    séparés une seule fois, extourne = mouvement distinct.
    let principal_line_id = deterministic_id(
        "wsl",
        &[
            &batch.tenant_id,
            &batch.financial_account_id,
            &event.principal_key(),
        ],
    );
    insert_statement_line(
        tx,
        batch,
        &principal_line_id,
        &principal_label(event),
        wallet,
        event.movement.balance_after_xof,
        &event.bank_ref(),
        0,
        None,
        now,
    )
    .await?;
    insert_provenance(
        tx,
        batch,
        event,
        &principal_line_id,
        "PRINCIPAL",
        &event.principal_key(),
        now,
    )
    .await?;
    if fee_component != 0 {
        import_fee_line(tx, batch, event, &principal_line_id, now).await?;
    }
    counts.imported += 1;
    Ok(())
}

async fn has_allocations(
    tx: &mut Transaction<'_, Any>,
    batch: &BatchContext,
    statement_line_id: &str,
) -> Result<bool, PageTxError> {
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM statement_line_allocations \
         WHERE tenant_id = $1 AND statement_line_id = $2",
    )
    .bind(&batch.tenant_id)
    .bind(statement_line_id)
    .fetch_one(&mut **tx)
    .await?;
    Ok(count > 0)
}

// ---------------------------------------------------------------------
// Routes HTTP (#174) : déclenchement manuel et lecture des lots.
// Flag fermé ou clé absente = 503 à code stable, aucun appel
// sortant. Le tenant vient du principal, jamais du corps. Aucune
// réponse, erreur ou journal ne porte la clé, un corps Wave, un nom
// ou un numéro de contrepartie, ni un identifiant d'opération.
// ---------------------------------------------------------------------

use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};

/// Durée de vie d'une revendication de jour (migration 0030),
/// renouvelée pendant la synchronisation : un processus interrompu
/// ne bloque le compte que jusqu'à cette échéance.
const CLAIM_TTL_SECONDS: i64 = 180;
const CLAIM_RENEW_SECONDS: u64 = 60;
/// Borne du renouvellement : 240 × 60 s = 4 h, pour une exécution
/// réellement vivante seulement (voir `SyncClaimGuard`).
const CLAIM_MAX_RENEWALS: usize = 240;

#[derive(Deserialize)]
pub(crate) struct WaveSyncBody {
    from_date: String,
    to_date: String,
}

#[derive(Deserialize)]
pub(crate) struct WaveBatchesQuery {
    batch_id: Option<String>,
}

/// Erreur de demande du moteur -> statut HTTP, code stable conservé
/// comme message (le frontend le traduit, aucun détail sensible).
fn sync_request_error(error: SyncError) -> crate::ApiError {
    let status = match error.code() {
        "ACCOUNT_NOT_FOUND" | "TENANT_NOT_FOUND" => StatusCode::NOT_FOUND,
        "ACCOUNT_INACTIVE" | "CASH_REGISTER_WAVE_SYNC_REFUSED" => StatusCode::CONFLICT,
        "COUNTRY_NOT_SUPPORTED" | "ACCOUNT_NOT_WAVE" => StatusCode::UNPROCESSABLE_ENTITY,
        "PERSISTENCE_ERROR" => StatusCode::INTERNAL_SERVER_ERROR,
        _ => StatusCode::BAD_REQUEST,
    };
    crate::ApiError::new(status, error.code())
}

/// Revendique atomiquement tous les jours de la plage pour ce
/// compte (migration 0030) : insertion ou reprise d'une
/// revendication expirée, en une transaction — tout ou rien, donc
/// aucun import partiel avant un 409. `false` = un autre lot est en
/// vol sur au moins un jour (même instance ou autre instance).
async fn acquire_sync_claims(
    pool: &AnyPool,
    tenant_id: &str,
    financial_account_id: &str,
    dates: &[String],
    claim_token: &str,
    now_unix: i64,
) -> Result<bool, SyncError> {
    let mut tx = pool.begin().await.map_err(|_| persistence_error())?;
    for date in dates {
        let claimed: Option<String> = sqlx::query_scalar(
            "INSERT INTO statement_sync_claims \
             (tenant_id, financial_account_id, operator, operator_date, \
              claim_token, claimed_at, expires_at) \
             VALUES ($1, $2, 'WAVE', $3, $4, $5, $6) \
             ON CONFLICT (tenant_id, financial_account_id, operator, operator_date) \
             DO UPDATE SET claim_token = excluded.claim_token, \
                           claimed_at = excluded.claimed_at, \
                           expires_at = excluded.expires_at \
             WHERE statement_sync_claims.expires_at <= $5 \
             RETURNING claim_token",
        )
        .bind(tenant_id)
        .bind(financial_account_id)
        .bind(date)
        .bind(claim_token)
        .bind(now_unix)
        .bind(now_unix + CLAIM_TTL_SECONDS)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|_| persistence_error())?;
        if claimed.as_deref() != Some(claim_token) {
            // Rollback par abandon de la transaction : aucun jour
            // de cette plage ne reste revendiqué.
            return Ok(false);
        }
    }
    tx.commit().await.map_err(|_| persistence_error())?;
    Ok(true)
}

/// Renouvelle l'échéance des lignes encore détenues par ce jeton.
/// `false` si plus aucune ligne ne lui appartient (libérée ou
/// reprise après expiration par une autre exécution) : le
/// renouvellement s'arrête au lieu de prolonger la ligne d'autrui.
async fn renew_sync_claims(pool: &AnyPool, claim_token: &str, now_unix: i64) -> bool {
    match sqlx::query("UPDATE statement_sync_claims SET expires_at = $2 WHERE claim_token = $1")
        .bind(claim_token)
        .bind(now_unix + CLAIM_TTL_SECONDS)
        .execute(pool)
        .await
    {
        Ok(result) => result.rows_affected() > 0,
        // Erreur transitoire : l'exécution est vivante, on réessaiera
        // à la fenêtre suivante ; l'échéance de 180 s couvre 3 essais.
        Err(_) => true,
    }
}

async fn release_sync_claims(pool: &AnyPool, claim_token: &str) {
    // Libération bornée au jeton de cette exécution : jamais la
    // revendication d'un autre lot, même expirée puis reprise.
    let _ = sqlx::query("DELETE FROM statement_sync_claims WHERE claim_token = $1")
        .bind(claim_token)
        .execute(pool)
        .await;
}

/// Garde RAII de la revendication (#178) : possède la tâche de
/// renouvellement et le jeton. Quelle que soit la fin du handler —
/// succès, erreur, retour anticipé, panique, annulation du futur
/// quand le client coupe la requête — le `Drop` annule le
/// renouvellement puis libère la revendication, bornée au jeton.
/// Sans elle, le `JoinHandle` détaché prolongeait une exécution
/// morte jusqu'à la borne de 4 h au lieu des 180 s documentées.
/// Si le runtime s'arrête et que la libération détachée ne part
/// pas, l'expiration à 180 s reste le filet accepté.
struct SyncClaimGuard {
    renewal: Option<tokio::task::JoinHandle<()>>,
    pool: AnyPool,
    claim_token: Option<String>,
}

impl SyncClaimGuard {
    fn new(pool: AnyPool, claim_token: String) -> Self {
        Self::with_renewal(
            pool,
            claim_token,
            std::time::Duration::from_secs(CLAIM_RENEW_SECONDS),
            CLAIM_MAX_RENEWALS,
        )
    }

    fn with_renewal(
        pool: AnyPool,
        claim_token: String,
        renew_every: std::time::Duration,
        max_renewals: usize,
    ) -> Self {
        let renewal = {
            let pool = pool.clone();
            let claim_token = claim_token.clone();
            tokio::spawn(async move {
                for _ in 0..max_renewals {
                    tokio::time::sleep(renew_every).await;
                    if let Ok(now) = crate::unix_timestamp() {
                        if !renew_sync_claims(&pool, &claim_token, now).await {
                            return;
                        }
                    }
                }
            })
        };
        Self {
            renewal: Some(renewal),
            pool,
            claim_token: Some(claim_token),
        }
    }

    /// Fin normale : annule le renouvellement et libère en ligne,
    /// avant la réponse. Idempotent : le `Drop` suivant ne refait
    /// rien (jeton consommé), même si la revendication a été
    /// reprise entre-temps par un autre jeton.
    async fn release(&mut self) {
        if let Some(renewal) = self.renewal.take() {
            renewal.abort();
        }
        if let Some(claim_token) = self.claim_token.take() {
            release_sync_claims(&self.pool, &claim_token).await;
        }
    }
}

impl Drop for SyncClaimGuard {
    fn drop(&mut self) {
        if let Some(renewal) = self.renewal.take() {
            renewal.abort();
        }
        if let Some(claim_token) = self.claim_token.take() {
            // Un Drop ne peut pas attendre : libération détachée,
            // bornée au jeton, sans jamais bloquer. Runtime déjà
            // arrêté = pas de tâche, l'expiration à 180 s tranche.
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                let pool = self.pool.clone();
                handle.spawn(async move {
                    release_sync_claims(&pool, &claim_token).await;
                });
            }
        }
    }
}

/// `POST /tenants/{tenant_id}/financial-accounts/{id}/wave-sync` :
/// scope Hitl, plage de 7 jours maximum, résumé `WaveSyncSummary`.
/// Un seul lot en vol par compte et par jour : second appel
/// concurrent = 409 `SYNC_IN_PROGRESS`, sans appel sortant.
pub(crate) async fn post_wave_sync(
    State(state): State<crate::AppState>,
    headers: HeaderMap,
    Path((tenant_id, financial_account_id)): Path<(String, String)>,
    Json(body): Json<WaveSyncBody>,
) -> Result<Json<Value>, crate::ApiError> {
    let principal = crate::authenticate(&headers, &state, crate::ApiScope::Hitl).await?;
    crate::require_tenant_path(&principal, &tenant_id)?;
    // #210 : synchronisation Wave sur une caisse refusée en 409 nommé,
    // avant tout contrôle de flag/configuration, aucune ligne créée.
    let account_kind: Option<String> =
        sqlx::query_scalar("SELECT kind FROM financial_accounts WHERE tenant_id = $1 AND id = $2")
            .bind(&tenant_id)
            .bind(&financial_account_id)
            .fetch_optional(&state.pool)
            .await?;
    if account_kind.as_deref() == Some("CASH") {
        return Err(crate::ApiError::new(
            StatusCode::CONFLICT,
            "CASH_REGISTER_WAVE_SYNC_REFUSED: une caisse n'a pas d'API bancaire, synchronisation Wave refusée",
        )
        .with_detail(serde_json::json!({ "code": "cash_register_wave_sync_refused" })));
    }
    let config = state.wave_config();
    if !config.enabled {
        return Err(crate::ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "WAVE_SYNC_DISABLED",
        ));
    }
    let (Some(api_key), Some(base_url)) = (config.api_key(), config.base_url()) else {
        return Err(crate::ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "WAVE_SYNC_NOT_CONFIGURED",
        ));
    };
    let request = WaveSyncRequest {
        tenant_id: tenant_id.clone(),
        financial_account_id: financial_account_id.clone(),
        from_date: body.from_date,
        to_date: body.to_date,
    };
    // Validation complète avant revendication et avant tout appel
    // sortant : pays, compte, plage.
    let dates = validate_sync_request(&state.pool, &request)
        .await
        .map_err(sync_request_error)?;
    let claim_token = uuid::Uuid::new_v4().to_string();
    let now_unix = crate::unix_timestamp()?;
    let claimed = acquire_sync_claims(
        &state.pool,
        &tenant_id,
        &financial_account_id,
        &dates,
        &claim_token,
        now_unix,
    )
    .await
    .map_err(sync_request_error)?;
    if !claimed {
        return Err(crate::ApiError::new(
            StatusCode::CONFLICT,
            "SYNC_IN_PROGRESS",
        ));
    }
    // Garde RAII (#178) : renouvellement pendant l'exécution, et
    // libération sur tous les chemins de sortie, annulation du
    // futur comprise (client coupé, proxy, fermeture d'onglet).
    let mut guard = SyncClaimGuard::new(state.pool.clone(), claim_token);
    let source = WaveHttpSource::new(base_url, api_key);
    let result = match source {
        Ok(source) => sync_wave(&state.pool, &source, &request, &crate::ingestion::now_iso()).await,
        Err(error) => Err(error),
    };
    guard.release().await;
    let summary = result.map_err(sync_request_error)?;
    Ok(Json(
        serde_json::to_value(&summary).map_err(|_| crate::ApiError::internal())?,
    ))
}

/// `GET .../wave-sync/batches` : lots du compte du plus récent au
/// plus ancien (31 derniers), candidats à vérifier embarqués par
/// lot, ou un seul lot via `?batch_id=`. Lecture seule, scope Read,
/// disponible flag fermé (historique et arbitrage). Aucun
/// identifiant d'opération ni contrepartie.
pub(crate) async fn list_wave_sync_batches(
    State(state): State<crate::AppState>,
    headers: HeaderMap,
    Path((tenant_id, financial_account_id)): Path<(String, String)>,
    Query(query): Query<WaveBatchesQuery>,
) -> Result<Json<Value>, crate::ApiError> {
    let principal = crate::authenticate(&headers, &state, crate::ApiScope::Read).await?;
    crate::require_tenant_path(&principal, &tenant_id)?;
    let account_exists: Option<String> =
        sqlx::query_scalar("SELECT id FROM financial_accounts WHERE tenant_id = $1 AND id = $2")
            .bind(&tenant_id)
            .bind(&financial_account_id)
            .fetch_optional(&state.pool)
            .await?;
    if account_exists.is_none() {
        return Err(crate::ApiError::new(
            StatusCode::NOT_FOUND,
            "ACCOUNT_NOT_FOUND",
        ));
    }
    let rows = sqlx::query(
        "SELECT id, operator_date, status, imported_count, already_present_count, \
                to_verify_count, last_error_code, cursor, updated_at \
         FROM statement_sync_batches \
         WHERE tenant_id = $1 AND financial_account_id = $2 AND operator = 'WAVE' \
           AND ($3 IS NULL OR id = $3) \
         ORDER BY operator_date DESC, id DESC LIMIT 31",
    )
    .bind(&tenant_id)
    .bind(&financial_account_id)
    .bind(query.batch_id.as_deref())
    .fetch_all(&state.pool)
    .await?;
    if query.batch_id.is_some() && rows.is_empty() {
        return Err(crate::ApiError::new(
            StatusCode::NOT_FOUND,
            "BATCH_NOT_FOUND",
        ));
    }
    let mut batches = Vec::with_capacity(rows.len());
    for row in &rows {
        let batch_id: String = row.try_get("id")?;
        let operator_date: String = row.try_get("operator_date")?;
        let candidates = sqlx::query(
            "SELECT id, event_kind, reason_code, wallet_amount_xof, \
                    fee_component_xof, principal_amount_xof, status \
             FROM statement_sync_candidates \
             WHERE tenant_id = $1 AND financial_account_id = $2 AND sync_batch_id = $3 \
             ORDER BY created_at, id",
        )
        .bind(&tenant_id)
        .bind(&financial_account_id)
        .bind(&batch_id)
        .fetch_all(&state.pool)
        .await?;
        let candidates = candidates
            .iter()
            .map(|candidate| {
                Ok(json!({
                    "id": candidate.try_get::<String, _>("id")?,
                    "operator_date": operator_date,
                    "event_kind": candidate.try_get::<String, _>("event_kind")?,
                    "reason_code": candidate.try_get::<String, _>("reason_code")?,
                    "wallet_amount_xof": candidate.try_get::<i64, _>("wallet_amount_xof")?.to_string(),
                    "fee_component_xof": candidate.try_get::<i64, _>("fee_component_xof")?.to_string(),
                    "principal_amount_xof": candidate.try_get::<i64, _>("principal_amount_xof")?.to_string(),
                    "status": candidate.try_get::<String, _>("status")?,
                }))
            })
            .collect::<Result<Vec<_>, sqlx::Error>>()?;
        batches.push(json!({
            "id": batch_id,
            "operator_date": operator_date,
            "status": row.try_get::<String, _>("status")?,
            "imported": row.try_get::<i64, _>("imported_count")?,
            "already_present": row.try_get::<i64, _>("already_present_count")?,
            "to_verify": row.try_get::<i64, _>("to_verify_count")?,
            "last_error_code": row.try_get::<Option<String>, _>("last_error_code")?,
            "resume_cursor": row.try_get::<Option<String>, _>("cursor")?,
            "updated_at": row.try_get::<String, _>("updated_at")?,
            "candidates": candidates,
        }));
    }
    Ok(Json(json!({ "batches": batches })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Result;
    use std::collections::HashMap;
    use std::sync::Mutex;

    const NOW: &str = "2026-01-15T00:00:00Z";
    const DAY: &str = "2026-01-15";

    fn movement(
        transaction_id: &str,
        amount_xof: i64,
        fee_xof: i64,
        balance_after_xof: Option<i64>,
        is_reversal: bool,
    ) -> NormalizedMovement {
        NormalizedMovement {
            timestamp: format!("{DAY}T10:00:00Z"),
            transaction_id: transaction_id.to_owned(),
            amount_xof,
            fee_xof,
            currency: "XOF".to_owned(),
            balance_after_xof,
            is_reversal,
            transaction_type: None,
        }
    }

    fn page(movements: Vec<NormalizedMovement>, end_cursor: Option<&str>) -> StatementPage {
        StatementPage {
            movements,
            has_next_page: end_cursor.is_some(),
            end_cursor: end_cursor.map(str::to_owned),
        }
    }

    /// Source fictive scriptée par (jour, curseur) : rejoue les
    /// réponses Wave fictives, enregistre les appels. Aucune clé,
    /// aucun nom, aucun numéro réel.
    type FakePages = HashMap<(String, Option<String>), Result<StatementPage, SyncError>>;
    type FakeEntries<'a> = Vec<((&'a str, Option<&'a str>), Result<StatementPage, SyncError>)>;

    struct FakeSource {
        pages: Mutex<FakePages>,
        calls: Mutex<Vec<(String, Option<String>)>>,
    }

    impl FakeSource {
        fn new(entries: FakeEntries<'_>) -> Self {
            Self {
                pages: Mutex::new(
                    entries
                        .into_iter()
                        .map(|((day, cursor), result)| {
                            ((day.to_owned(), cursor.map(str::to_owned)), result)
                        })
                        .collect(),
                ),
                calls: Mutex::new(Vec::new()),
            }
        }
    }

    impl StatementSource for FakeSource {
        fn fetch_page<'a>(
            &'a self,
            day: &'a str,
            cursor: Option<&'a str>,
        ) -> Pin<Box<dyn Future<Output = Result<StatementPage, SyncError>> + Send + 'a>> {
            Box::pin(async move {
                self.calls
                    .lock()
                    .expect("calls lock")
                    .push((day.to_owned(), cursor.map(str::to_owned)));
                let key = (day.to_owned(), cursor.map(str::to_owned));
                match self.pages.lock().expect("pages lock").get(&key) {
                    Some(Ok(page)) => Ok(page.clone()),
                    Some(Err(error)) => Err(*error),
                    None => Err(SyncError::new("SOURCE_UNAVAILABLE")),
                }
            })
        }
    }

    async fn test_pool(name: &str) -> Result<(AnyPool, std::path::PathBuf)> {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let unique = COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "ohada-wave-{name}-{}-{unique}.db",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        let url = format!("sqlite:{}", path.display());
        crate::run_migrations(&url).await?;
        let pool = crate::connect_database(&url).await?;
        crate::seed_accounts(&pool).await?;
        Ok((pool, path))
    }

    async fn seed_tenant(pool: &AnyPool, tenant_id: &str, country: &str) -> Result<()> {
        sqlx::query(
            "INSERT INTO tenants (id, name, country_code, created_at) \
             VALUES ($1, 'Tenant fictif Wave', $2, 'now')",
        )
        .bind(tenant_id)
        .bind(country)
        .execute(pool)
        .await?;
        sqlx::query(
            "INSERT INTO journal_codes (tenant_id, code, label, kind) \
             VALUES ($1, 'MM', 'Journal Mobile Money', 'MOBILE_MONEY')",
        )
        .bind(tenant_id)
        .execute(pool)
        .await?;
        Ok(())
    }

    async fn seed_wave_account(pool: &AnyPool, tenant_id: &str, account_id: &str) -> Result<()> {
        sqlx::query(
            "INSERT INTO financial_accounts \
             (id, tenant_id, kind, label, mm_operator, ledger_account_code, \
              journal_code, is_active, created_at) \
             VALUES ($1, $2, 'MOBILE_MONEY', 'Wave fictif', 'WAVE', '552', 'MM', 1, 'now')",
        )
        .bind(account_id)
        .bind(tenant_id)
        .execute(pool)
        .await?;
        Ok(())
    }

    /// Écriture POSTED fictive : mouvement trésorerie 552 signé
    /// `movement_xof` (débit - crédit), contrepartie 702/401.
    async fn seed_posted_entry(
        pool: &AnyPool,
        tenant_id: &str,
        entry_id: &str,
        date: &str,
        movement_xof: i64,
    ) -> Result<()> {
        sqlx::query(
            "INSERT INTO journal_entries \
             (id, tenant_id, journal_code, entry_date, description, status, created_at) \
             VALUES ($1, $2, 'MM', $3, 'écriture fictive Wave', 'PENDING_HITL', 'now')",
        )
        .bind(entry_id)
        .bind(tenant_id)
        .bind(date)
        .execute(pool)
        .await?;
        let amount = movement_xof.abs();
        let (treasury_debit, treasury_credit, other_account) = if movement_xof > 0 {
            (amount, 0, "702")
        } else {
            (0, amount, "401")
        };
        sqlx::query(
            "INSERT INTO journal_lines \
             (id, tenant_id, entry_id, line_no, account_code, debit, credit, line_role) \
             VALUES ($1, $2, $3, 1, '552', $4, $5, 'PRINCIPAL')",
        )
        .bind(format!("{entry_id}-l1"))
        .bind(tenant_id)
        .bind(entry_id)
        .bind(treasury_debit)
        .bind(treasury_credit)
        .execute(pool)
        .await?;
        sqlx::query(
            "INSERT INTO journal_lines \
             (id, tenant_id, entry_id, line_no, account_code, debit, credit, line_role) \
             VALUES ($1, $2, $3, 2, $4, $5, $6, 'OTHER')",
        )
        .bind(format!("{entry_id}-l2"))
        .bind(tenant_id)
        .bind(entry_id)
        .bind(other_account)
        .bind(treasury_credit)
        .bind(treasury_debit)
        .execute(pool)
        .await?;
        sqlx::query(
            "UPDATE journal_entries SET status = 'POSTED', posted_at = 'now' WHERE id = $1",
        )
        .bind(entry_id)
        .execute(pool)
        .await?;
        Ok(())
    }

    fn request(tenant_id: &str, account_id: &str, from: &str, to: &str) -> WaveSyncRequest {
        WaveSyncRequest {
            tenant_id: tenant_id.to_owned(),
            financial_account_id: account_id.to_owned(),
            from_date: from.to_owned(),
            to_date: to.to_owned(),
        }
    }

    async fn scalar_i64(pool: &AnyPool, sql: &str) -> Result<i64> {
        Ok(sqlx::query_scalar(sql).fetch_one(pool).await?)
    }

    #[test]
    fn equation_examples_from_wave_documentation() {
        // Crédit 99 frais 1 ; extourne -99 frais -1 ; débit -101
        // frais 1 ; extourne 121 frais 1 (docs.wave.com).
        let cases = [
            (99, 1, false, 100, -1),
            (-99, -1, true, -100, 1),
            (-101, 1, false, -100, -1),
            (121, 1, true, 120, 1),
        ];
        for (amount, fee, reversal, principal, fee_component) in cases {
            let (events, _) = validate_page(
                vec![movement("tx-fictif", amount, fee, None, reversal)],
                None,
            )
            .expect("valid movement");
            assert_eq!(events[0].principal_amount_xof, principal);
            assert_eq!(events[0].fee_component_xof, fee_component);
            assert_eq!(
                events[0].principal_amount_xof + events[0].fee_component_xof,
                amount,
                "principal + frais = effet portefeuille"
            );
        }
    }

    #[test]
    fn invalid_movements_are_rejected_not_corrected() {
        let invalid = [
            movement("tx-fictif", 0, 0, None, false),
            // Frais négatif hors extourne : anomalie de signe.
            movement("tx-fictif", 9900, -100, None, false),
            // Principal de signe opposé au portefeuille.
            movement("tx-fictif", -50, 100, None, false),
            // Principal nul.
            movement("tx-fictif", 100, 100, None, true),
            movement("tx|fictif", 9900, 100, None, false),
            movement("", 9900, 100, None, false),
        ];
        for movement in invalid {
            assert_eq!(
                validate_page(vec![movement], None)
                    .map(|_| ())
                    .unwrap_err()
                    .code(),
                "INVALID_MOVEMENT"
            );
        }
        let mut wrong_currency = movement("tx-fictif", 9900, 100, None, false);
        wrong_currency.currency = "EUR".to_owned();
        assert_eq!(
            validate_page(vec![wrong_currency], None)
                .map(|_| ())
                .unwrap_err()
                .code(),
            "INVALID_MOVEMENT"
        );
        // Chaîne de soldes rompue.
        let broken = vec![
            movement("tx-a", 9900, 100, Some(19900), false),
            movement("tx-b", -5100, 100, Some(99999), false),
        ];
        assert_eq!(
            validate_page(broken, None).map(|_| ()).unwrap_err().code(),
            "BALANCE_MISMATCH"
        );
    }

    #[test]
    fn wave_page_parsing_is_strict_and_drops_counterparty() {
        let value = serde_json::json!({
            "items": [{
                "timestamp": "2026-01-15T10:00:00Z",
                "transaction_id": "tx-fictif-1",
                "amount": "9900",
                "fee": "100",
                "currency": "XOF",
                "balance": "19900",
                "counterparty_name": "Nom Fictif",
                "counterparty_mobile": "+000000000",
                "transaction_type": "merchant_payment"
            }],
            "page_info": {"has_next_page": true, "end_cursor": "cursor-1"}
        });
        let parsed = parse_wave_page(&value).expect("valid page");
        assert_eq!(parsed.movements.len(), 1);
        assert_eq!(parsed.movements[0].amount_xof, 9900);
        assert_eq!(parsed.end_cursor.as_deref(), Some("cursor-1"));
        assert!(!format!("{parsed:?}").contains("Nom Fictif"));

        for bad_amount in [
            serde_json::json!(9900),
            serde_json::json!("9900.5"),
            serde_json::json!("+9900"),
            serde_json::json!(""),
        ] {
            let mut bad = value.clone();
            bad["items"][0]["amount"] = bad_amount;
            assert_eq!(
                parse_wave_page(&bad).unwrap_err().code(),
                "INVALID_RESPONSE"
            );
        }
        let mut missing_id = value.clone();
        missing_id["items"][0]
            .as_object_mut()
            .expect("item object")
            .remove("transaction_id");
        assert_eq!(
            parse_wave_page(&missing_id).unwrap_err().code(),
            "INVALID_RESPONSE"
        );
    }

    #[test]
    fn date_validation_and_round_trip() {
        assert_eq!(
            parse_date_days("2026-02-30").unwrap_err().code(),
            "INVALID_DATE"
        );
        assert_eq!(
            parse_date_days("2026-13-01").unwrap_err().code(),
            "INVALID_DATE"
        );
        assert_eq!(
            parse_date_days("15/01/2026").unwrap_err().code(),
            "INVALID_DATE"
        );
        for date in ["2026-01-15", "2024-02-29", "2026-12-31", "2027-01-01"] {
            assert_eq!(format_date_days(parse_date_days(date).expect("date")), date);
        }
        assert_eq!(
            format_date_days(parse_date_days("2026-01-31").expect("date") + 1),
            "2026-02-01"
        );
    }

    /// Scénario CI complet : 2 pages, crédit, débit, frais,
    /// extourne même identifiant avec frais rendus, mouvement sans
    /// frais ; soldes, ventilation des frais et suggestions
    /// vérifiés, pas seulement le nombre de lignes.
    #[tokio::test]
    async fn ci_sync_two_pages_balances_fees_reversal_and_suggestions() -> Result<()> {
        let (pool, path) = test_pool("ci").await?;
        seed_tenant(&pool, "tenant-ci", "CI").await?;
        seed_wave_account(&pool, "tenant-ci", "fa-wave-ci").await?;
        seed_posted_entry(&pool, "tenant-ci", "entry-credit", DAY, 10000).await?;
        seed_posted_entry(&pool, "tenant-ci", "entry-debit", DAY, -5000).await?;
        let entries_before = scalar_i64(&pool, "SELECT COUNT(*) FROM journal_entries").await?;

        let source = FakeSource::new(vec![
            (
                (DAY, None),
                Ok(page(
                    vec![
                        movement("tx-credit", 9900, 100, Some(19900), false),
                        movement("tx-debit", -5100, 100, Some(14800), false),
                    ],
                    Some("cursor-1"),
                )),
            ),
            (
                (DAY, Some("cursor-1")),
                Ok(page(
                    vec![
                        movement("tx-credit", -9900, -100, Some(4900), true),
                        movement("tx-sans-frais", 2000, 0, Some(6900), false),
                    ],
                    None,
                )),
            ),
        ]);
        let summary = sync_wave(
            &pool,
            &source,
            &request("tenant-ci", "fa-wave-ci", DAY, DAY),
            NOW,
        )
        .await
        .expect("sync");
        assert_eq!(summary.imported, 4);
        assert_eq!(summary.already_present, 0);
        assert_eq!(summary.to_verify, 0);
        assert_eq!(summary.days[0].status, "COMPLETED");
        assert_eq!(summary.days[0].error, None);

        // Lignes principales = effet portefeuille inchangé, solde
        // opérateur, contrepartie abandonnée, références distinctes
        // mouvement/extourne malgré le même transaction_id.
        type PrincipalRow = (String, i64, Option<i64>, Option<String>, String);
        let principals: Vec<PrincipalRow> = sqlx::query_as(
            "SELECT bank_ref, amount_xof, balance_after_xof, counterparty, match_status \
                 FROM statement_lines WHERE is_fee = 0 ORDER BY bank_ref",
        )
        .fetch_all(&pool)
        .await?;
        assert_eq!(
            principals,
            vec![
                (
                    "WAVE:tx-credit:MOVEMENT".to_owned(),
                    9900,
                    Some(19900),
                    None,
                    "SUGGESTED".to_owned()
                ),
                (
                    "WAVE:tx-credit:REVERSAL".to_owned(),
                    -9900,
                    Some(4900),
                    None,
                    "UNMATCHED".to_owned()
                ),
                (
                    "WAVE:tx-debit:MOVEMENT".to_owned(),
                    -5100,
                    Some(14800),
                    None,
                    "SUGGESTED".to_owned()
                ),
                (
                    "WAVE:tx-sans-frais:MOVEMENT".to_owned(),
                    2000,
                    Some(6900),
                    None,
                    "UNMATCHED".to_owned()
                ),
            ]
        );
        // Frais séparés une fois, signés, liés à leur source ; frais
        // rendus positifs sur l'extourne.
        let fees: Vec<(String, i64, String)> = sqlx::query_as(
            "SELECT f.bank_ref, f.amount_xof, s.bank_ref FROM statement_lines f \
             JOIN statement_lines s ON s.id = f.fee_source_line_id \
             WHERE f.is_fee = 1 ORDER BY f.bank_ref",
        )
        .fetch_all(&pool)
        .await?;
        assert_eq!(
            fees,
            vec![
                (
                    "WAVE:tx-credit:MOVEMENT:FEE".to_owned(),
                    -100,
                    "WAVE:tx-credit:MOVEMENT".to_owned()
                ),
                (
                    "WAVE:tx-credit:REVERSAL:FEE".to_owned(),
                    100,
                    "WAVE:tx-credit:REVERSAL".to_owned()
                ),
                (
                    "WAVE:tx-debit:MOVEMENT:FEE".to_owned(),
                    -100,
                    "WAVE:tx-debit:MOVEMENT".to_owned()
                ),
            ]
        );
        // Cible de rapprochement = principal brut (montant - frais
        // séparés), vérifiée par les suggestions générées.
        let suggestions: Vec<(String, String)> = sqlx::query_as(
            "SELECT l.bank_ref, s.candidate_entry_id FROM match_suggestions s \
             JOIN statement_lines l ON l.id = s.statement_line_id ORDER BY l.bank_ref",
        )
        .fetch_all(&pool)
        .await?;
        assert_eq!(
            suggestions,
            vec![
                (
                    "WAVE:tx-credit:MOVEMENT".to_owned(),
                    "entry-credit".to_owned()
                ),
                (
                    "WAVE:tx-debit:MOVEMENT".to_owned(),
                    "entry-debit".to_owned()
                ),
            ]
        );
        // Provenance complète, équation en base, lot terminé.
        assert_eq!(
            scalar_i64(&pool, "SELECT COUNT(*) FROM statement_line_provenance").await?,
            7
        );
        assert_eq!(
            scalar_i64(
                &pool,
                "SELECT COUNT(*) FROM statement_line_provenance \
                 WHERE wallet_amount_xof <> principal_amount_xof + fee_component_xof"
            )
            .await?,
            0
        );
        let batch: (String, Option<String>, Option<i64>) =
            sqlx::query_as("SELECT status, cursor, last_balance_xof FROM statement_sync_batches")
                .fetch_one(&pool)
                .await?;
        assert_eq!(batch, ("COMPLETED".to_owned(), None, Some(6900)));
        // Aucune écriture créée, rien de rapproché par la sync.
        assert_eq!(
            scalar_i64(&pool, "SELECT COUNT(*) FROM journal_entries").await?,
            entries_before
        );
        assert_eq!(
            scalar_i64(
                &pool,
                "SELECT COUNT(*) FROM statement_lines WHERE match_status = 'MATCHED'"
            )
            .await?,
            0
        );

        // Confirmation humaine via le vrai routeur : le contrôle du
        // principal net des frais séparés accepte l'écriture brute.
        let state = crate::AppState::new(pool.clone(), vec![7u8; 32])?;
        state
            .bootstrap_tokens(vec![crate::TenantCredential {
                tenant_id: "tenant-ci".to_owned(),
                actor_id: "acteur-fictif".to_owned(),
                token: "jeton-fictif-wave".to_owned(),
                scopes: vec![crate::ApiScope::Hitl],
                country_code: None,
            }])
            .await?;
        let app = crate::router(state);
        let (line_id, suggestion_id): (String, String) = sqlx::query_as(
            "SELECT l.id, s.id FROM match_suggestions s \
             JOIN statement_lines l ON l.id = s.statement_line_id \
             WHERE l.bank_ref = 'WAVE:tx-credit:MOVEMENT'",
        )
        .fetch_one(&pool)
        .await?;
        let (status, body) = http_json(
            app.clone(),
            "POST",
            &format!("/tenants/tenant-ci/statement-lines/{line_id}/match"),
            &format!(r#"{{"suggestion_id":"{suggestion_id}"}}"#),
        )
        .await?;
        assert_eq!(status, axum::http::StatusCode::OK, "{body}");

        // Ventilation du débit sur deux écritures : somme = principal
        // brut -5000, pas l'effet portefeuille -5100.
        seed_posted_entry(&pool, "tenant-ci", "entry-part-1", DAY, -3000).await?;
        seed_posted_entry(&pool, "tenant-ci", "entry-part-2", DAY, -2000).await?;
        let debit_line_id: String = sqlx::query_scalar(
            "SELECT id FROM statement_lines WHERE bank_ref = 'WAVE:tx-debit:MOVEMENT'",
        )
        .fetch_one(&pool)
        .await?;
        let (status, body) = http_json(
            app,
            "POST",
            &format!("/tenants/tenant-ci/statement-lines/{debit_line_id}/allocations"),
            r#"{"allocations":[{"entry_id":"entry-part-1","amount_xof":"-3000"},{"entry_id":"entry-part-2","amount_xof":"-2000"}]}"#,
        )
        .await?;
        assert_eq!(status, axum::http::StatusCode::OK, "{body}");
        assert_eq!(
            scalar_i64(
                &pool,
                "SELECT CAST(SUM(amount_xof) AS BIGINT) FROM statement_line_allocations"
            )
            .await?,
            -5000
        );
        pool.close().await;
        let _ = std::fs::remove_file(&path);
        Ok(())
    }

    async fn http_json(
        app: axum::Router,
        method: &str,
        uri: &str,
        body: &str,
    ) -> Result<(axum::http::StatusCode, serde_json::Value)> {
        use tower::ServiceExt;
        let response = app
            .oneshot(
                axum::http::Request::builder()
                    .method(method)
                    .uri(uri)
                    .header(
                        axum::http::header::AUTHORIZATION,
                        "Bearer jeton-fictif-wave",
                    )
                    .header(axum::http::header::CONTENT_TYPE, "application/json")
                    .body(axum::body::Body::from(body.to_owned()))?,
            )
            .await
            .map_err(anyhow::Error::msg)?;
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await?;
        Ok((
            status,
            serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
        ))
    }

    #[tokio::test]
    async fn sn_sync_empty_day_and_request_validation() -> Result<()> {
        let (pool, path) = test_pool("sn").await?;
        seed_tenant(&pool, "tenant-sn", "SN").await?;
        seed_wave_account(&pool, "tenant-sn", "fa-wave-sn").await?;
        seed_tenant(&pool, "tenant-tg", "TG").await?;
        seed_wave_account(&pool, "tenant-tg", "fa-wave-tg").await?;
        // Compte bancaire et compte Wave inactif du tenant SN.
        sqlx::query(
            "INSERT INTO journal_codes (tenant_id, code, label, kind) \
             VALUES ('tenant-sn', 'BQ', 'Banque', 'BANK')",
        )
        .execute(&pool)
        .await?;
        sqlx::query(
            "INSERT INTO financial_accounts \
             (id, tenant_id, kind, label, ledger_account_code, journal_code, is_active, created_at) \
             VALUES ('fa-bank-sn', 'tenant-sn', 'BANK', 'Banque fictive', '521', 'BQ', 1, 'now')",
        )
        .execute(&pool)
        .await?;
        sqlx::query(
            "INSERT INTO financial_accounts \
             (id, tenant_id, kind, label, mm_operator, ledger_account_code, journal_code, is_active, created_at) \
             VALUES ('fa-wave-inactif', 'tenant-sn', 'MOBILE_MONEY', 'Wave inactif', 'WAVE', '552', 'MM', 0, 'now')",
        )
        .execute(&pool)
        .await?;

        let source = FakeSource::new(vec![
            (
                (DAY, None),
                Ok(page(
                    vec![movement("tx-sn", 4900, 100, Some(4900), false)],
                    None,
                )),
            ),
            (("2026-01-16", None), Ok(page(vec![], None))),
        ]);
        // Plage bornée de 2 jours, second jour sans mouvement.
        let summary = sync_wave(
            &pool,
            &source,
            &request("tenant-sn", "fa-wave-sn", DAY, "2026-01-16"),
            NOW,
        )
        .await
        .expect("sync SN");
        assert_eq!(summary.imported, 1);
        assert_eq!(summary.days.len(), 2);
        assert_eq!(summary.days[1].status, "COMPLETED");
        assert_eq!(summary.days[1].imported, 0);

        // TG refusé : le pays vient du tenant, jamais un défaut.
        let error = sync_wave(
            &pool,
            &source,
            &request("tenant-tg", "fa-wave-tg", DAY, DAY),
            NOW,
        )
        .await
        .unwrap_err();
        assert_eq!(error.code(), "COUNTRY_NOT_SUPPORTED");
        // Compte d'un autre tenant, compte bancaire, compte inactif.
        for (account, code) in [
            ("fa-wave-tg", "ACCOUNT_NOT_FOUND"),
            ("fa-bank-sn", "ACCOUNT_NOT_WAVE"),
            ("fa-wave-inactif", "ACCOUNT_INACTIVE"),
        ] {
            let error = sync_wave(
                &pool,
                &source,
                &request("tenant-sn", account, DAY, DAY),
                NOW,
            )
            .await
            .unwrap_err();
            assert_eq!(error.code(), code, "{account}");
        }
        // Plage trop large et date inexistante.
        assert_eq!(
            sync_wave(
                &pool,
                &source,
                &request("tenant-sn", "fa-wave-sn", "2026-01-01", "2026-01-08"),
                NOW
            )
            .await
            .unwrap_err()
            .code(),
            "RANGE_TOO_LARGE"
        );
        assert_eq!(
            sync_wave(
                &pool,
                &source,
                &request("tenant-sn", "fa-wave-sn", "2026-02-30", "2026-02-30"),
                NOW
            )
            .await
            .unwrap_err()
            .code(),
            "INVALID_DATE"
        );
        pool.close().await;
        let _ = std::fs::remove_file(&path);
        Ok(())
    }

    fn two_page_source() -> FakeSource {
        FakeSource::new(vec![
            (
                (DAY, None),
                Ok(page(
                    vec![movement("tx-a", 9900, 100, Some(19900), false)],
                    Some("cursor-1"),
                )),
            ),
            (
                (DAY, Some("cursor-1")),
                Ok(page(
                    vec![movement("tx-b", -5100, 100, Some(14800), false)],
                    None,
                )),
            ),
        ])
    }

    async fn line_snapshot(pool: &AnyPool) -> Result<Vec<(String, i64, i64, Option<String>)>> {
        Ok(sqlx::query_as(
            "SELECT bank_ref, amount_xof, is_fee, fee_source_line_id \
             FROM statement_lines ORDER BY bank_ref",
        )
        .fetch_all(pool)
        .await?)
    }

    #[tokio::test]
    async fn interruption_after_first_page_then_resume_and_replay() -> Result<()> {
        // Référence sans interruption.
        let (reference_pool, reference_path) = test_pool("reference").await?;
        seed_tenant(&reference_pool, "tenant-ci", "CI").await?;
        seed_wave_account(&reference_pool, "tenant-ci", "fa-wave-ci").await?;
        seed_posted_entry(&reference_pool, "tenant-ci", "entry-a", DAY, 10000).await?;
        sync_wave(
            &reference_pool,
            &two_page_source(),
            &request("tenant-ci", "fa-wave-ci", DAY, DAY),
            NOW,
        )
        .await
        .expect("reference sync");
        let reference_lines = line_snapshot(&reference_pool).await?;

        let (pool, path) = test_pool("interruption").await?;
        seed_tenant(&pool, "tenant-ci", "CI").await?;
        seed_wave_account(&pool, "tenant-ci", "fa-wave-ci").await?;
        seed_posted_entry(&pool, "tenant-ci", "entry-a", DAY, 10000).await?;

        // Interruption après la première page : checkpoint persisté,
        // aucune suggestion tant que le jour n'est pas terminé.
        let failing = FakeSource::new(vec![
            (
                (DAY, None),
                Ok(page(
                    vec![movement("tx-a", 9900, 100, Some(19900), false)],
                    Some("cursor-1"),
                )),
            ),
            (
                (DAY, Some("cursor-1")),
                Err(SyncError::new("SOURCE_UNAVAILABLE")),
            ),
        ]);
        let summary = sync_wave(
            &pool,
            &failing,
            &request("tenant-ci", "fa-wave-ci", DAY, DAY),
            NOW,
        )
        .await
        .expect("sync interrompue");
        assert_eq!(summary.imported, 1);
        assert_eq!(summary.days[0].error.as_deref(), Some("SOURCE_UNAVAILABLE"));
        assert_eq!(summary.days[0].resume_cursor.as_deref(), Some("cursor-1"));
        let batch: (String, Option<String>) =
            sqlx::query_as("SELECT status, cursor FROM statement_sync_batches")
                .fetch_one(&pool)
                .await?;
        assert_eq!(batch, ("ERROR".to_owned(), Some("cursor-1".to_owned())));
        assert_eq!(
            scalar_i64(&pool, "SELECT COUNT(*) FROM match_suggestions").await?,
            0,
            "pas de suggestion avant la fin du jour"
        );

        // Reprise : repart du curseur, état final identique à la
        // référence sans interruption (ids déterministes compris).
        let resumed_source = two_page_source();
        let summary = sync_wave(
            &pool,
            &resumed_source,
            &request("tenant-ci", "fa-wave-ci", DAY, DAY),
            NOW,
        )
        .await
        .expect("reprise");
        assert_eq!(summary.imported, 1);
        assert_eq!(summary.days[0].status, "COMPLETED");
        assert_eq!(
            resumed_source.calls.lock().expect("calls")[0].1.as_deref(),
            Some("cursor-1"),
            "reprise au checkpoint, pas de relecture de la page 1"
        );
        assert_eq!(line_snapshot(&pool).await?, reference_lines);
        assert_eq!(
            scalar_i64(&pool, "SELECT COUNT(*) FROM match_suggestions").await?,
            1
        );

        // Rejeu complet du jour terminé : tout déjà présent, aucun
        // doublon de ligne ni de suggestion.
        let summary = sync_wave(
            &pool,
            &two_page_source(),
            &request("tenant-ci", "fa-wave-ci", DAY, DAY),
            NOW,
        )
        .await
        .expect("rejeu");
        assert_eq!(summary.imported, 0);
        assert_eq!(summary.already_present, 2);
        assert_eq!(line_snapshot(&pool).await?, reference_lines);
        assert_eq!(
            scalar_i64(&pool, "SELECT COUNT(*) FROM match_suggestions").await?,
            1
        );
        pool.close().await;
        reference_pool.close().await;
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(&reference_path);
        Ok(())
    }

    #[tokio::test]
    async fn concurrent_syncs_same_account_no_duplicate() -> Result<()> {
        let (pool, path) = test_pool("concurrency").await?;
        seed_tenant(&pool, "tenant-ci", "CI").await?;
        seed_wave_account(&pool, "tenant-ci", "fa-wave-ci").await?;
        let source = two_page_source();
        let sync_request = request("tenant-ci", "fa-wave-ci", DAY, DAY);
        let (first, second) = tokio::join!(
            sync_wave(&pool, &source, &sync_request, NOW),
            sync_wave(&pool, &source, &sync_request, NOW)
        );
        let first = first.expect("premier lancement");
        let second = second.expect("second lancement");
        assert_eq!(
            first.imported + second.imported,
            2,
            "chaque événement importé exactement une fois"
        );
        assert_eq!(
            scalar_i64(&pool, "SELECT COUNT(*) FROM statement_lines").await?,
            4
        );
        assert_eq!(
            scalar_i64(&pool, "SELECT COUNT(*) FROM statement_line_provenance").await?,
            4
        );
        pool.close().await;
        let _ = std::fs::remove_file(&path);
        Ok(())
    }

    #[tokio::test]
    async fn same_operator_id_two_tenants_no_leak_no_false_dedup() -> Result<()> {
        let (pool, path) = test_pool("isolation").await?;
        seed_tenant(&pool, "tenant-ci", "CI").await?;
        seed_wave_account(&pool, "tenant-ci", "fa-wave-ci").await?;
        seed_tenant(&pool, "tenant-sn", "SN").await?;
        seed_wave_account(&pool, "tenant-sn", "fa-wave-sn").await?;
        let source = FakeSource::new(vec![(
            (DAY, None),
            Ok(page(
                vec![movement("tx-partage", 9900, 100, Some(9900), false)],
                None,
            )),
        )]);
        let ci = sync_wave(
            &pool,
            &source,
            &request("tenant-ci", "fa-wave-ci", DAY, DAY),
            NOW,
        )
        .await
        .expect("sync CI");
        let sn = sync_wave(
            &pool,
            &source,
            &request("tenant-sn", "fa-wave-sn", DAY, DAY),
            NOW,
        )
        .await
        .expect("sync SN");
        assert_eq!(ci.imported, 1);
        assert_eq!(sn.imported, 1, "pas de fausse déduplication inter-tenant");
        assert_eq!(
            scalar_i64(
                &pool,
                "SELECT COUNT(*) FROM statement_lines WHERE tenant_id = 'tenant-ci'"
            )
            .await?,
            2
        );
        assert_eq!(
            scalar_i64(
                &pool,
                "SELECT COUNT(*) FROM statement_lines WHERE tenant_id = 'tenant-sn'"
            )
            .await?,
            2
        );
        pool.close().await;
        let _ = std::fs::remove_file(&path);
        Ok(())
    }

    #[tokio::test]
    async fn frozen_cursor_and_invalid_page_stop_without_checkpoint_loss() -> Result<()> {
        let (pool, path) = test_pool("frozen").await?;
        seed_tenant(&pool, "tenant-ci", "CI").await?;
        seed_wave_account(&pool, "tenant-ci", "fa-wave-ci").await?;

        // Curseur figé : la page 2 renvoie son propre curseur.
        let frozen = FakeSource::new(vec![
            (
                (DAY, None),
                Ok(page(
                    vec![movement("tx-a", 9900, 100, Some(19900), false)],
                    Some("cursor-1"),
                )),
            ),
            (
                (DAY, Some("cursor-1")),
                Ok(page(
                    vec![movement("tx-b", -5100, 100, Some(14800), false)],
                    Some("cursor-1"),
                )),
            ),
        ]);
        let summary = sync_wave(
            &pool,
            &frozen,
            &request("tenant-ci", "fa-wave-ci", DAY, DAY),
            NOW,
        )
        .await
        .expect("sync curseur figé");
        assert_eq!(summary.days[0].error.as_deref(), Some("FROZEN_CURSOR"));
        assert_eq!(summary.days[0].resume_cursor.as_deref(), Some("cursor-1"));
        assert_eq!(
            summary.imported, 2,
            "pages valides importées, pas de boucle"
        );

        // Reprise avec pagination réparée : relecture dédupliquée.
        let summary = sync_wave(
            &pool,
            &two_page_source(),
            &request("tenant-ci", "fa-wave-ci", DAY, DAY),
            NOW,
        )
        .await
        .expect("reprise");
        assert_eq!(summary.imported, 0);
        assert_eq!(summary.already_present, 1);
        assert_eq!(summary.days[0].status, "COMPLETED");
        assert_eq!(
            scalar_i64(&pool, "SELECT COUNT(*) FROM statement_lines").await?,
            4
        );

        // Page invalide le lendemain : rien de la page importé,
        // checkpoint conservé, reprise corrigée ensuite.
        let day2 = "2026-01-16";
        let invalid = FakeSource::new(vec![
            (
                (day2, None),
                Ok(page(
                    vec![movement("tx-c", 4900, 100, Some(19700), false)],
                    Some("cursor-2"),
                )),
            ),
            (
                (day2, Some("cursor-2")),
                Ok(page(vec![movement("tx-d", 0, 0, None, false)], None)),
            ),
        ]);
        let summary = sync_wave(
            &pool,
            &invalid,
            &request("tenant-ci", "fa-wave-ci", day2, day2),
            NOW,
        )
        .await
        .expect("sync page invalide");
        assert_eq!(summary.days[0].error.as_deref(), Some("INVALID_MOVEMENT"));
        assert_eq!(summary.days[0].resume_cursor.as_deref(), Some("cursor-2"));
        assert_eq!(
            scalar_i64(
                &pool,
                "SELECT COUNT(*) FROM statement_lines WHERE bank_ref LIKE 'WAVE:tx-d%'"
            )
            .await?,
            0
        );
        let fixed = FakeSource::new(vec![(
            (day2, Some("cursor-2")),
            Ok(page(
                vec![movement("tx-d", 1900, 100, Some(21600), false)],
                None,
            )),
        )]);
        let summary = sync_wave(
            &pool,
            &fixed,
            &request("tenant-ci", "fa-wave-ci", day2, day2),
            NOW,
        )
        .await
        .expect("reprise corrigée");
        assert_eq!(summary.imported, 1);
        assert_eq!(summary.days[0].status, "COMPLETED");
        pool.close().await;
        let _ = std::fs::remove_file(&path);
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn seed_file_line(
        pool: &AnyPool,
        document_id: &str,
        line_id: &str,
        line_no: i32,
        date: &str,
        amount_xof: i64,
        bank_ref: Option<&str>,
        is_fee: i32,
    ) -> Result<()> {
        sqlx::query(
            "INSERT INTO source_documents \
             (id, tenant_id, channel, storage_uri, sha256, mime_type, received_at, \
              doc_type, triage_status, mm_operator, financial_account_id) \
             VALUES ($1, 'tenant-ci', 'MOBILE_MONEY_STATEMENT', 'internal://fichier-fictif', \
                     $2, 'application/pdf', 'now', 'MOBILE_MONEY_STATEMENT', 'ACCEPTED', \
                     'WAVE', 'fa-wave-ci') \
             ON CONFLICT DO NOTHING",
        )
        .bind(document_id)
        .bind(format!("sha-{document_id}"))
        .execute(pool)
        .await?;
        sqlx::query(
            "INSERT INTO statement_lines \
             (id, tenant_id, financial_account_id, document_id, line_no, value_date, \
              label, amount_xof, bank_ref, is_fee, match_status, created_at) \
             VALUES ($1, 'tenant-ci', 'fa-wave-ci', $2, $3, $4, 'Ligne fichier fictive', \
                     $5, $6, $7, 'UNMATCHED', 'now')",
        )
        .bind(line_id)
        .bind(document_id)
        .bind(line_no)
        .bind(date)
        .bind(amount_xof)
        .bind(bank_ref)
        .bind(is_fee)
        .execute(pool)
        .await?;
        Ok(())
    }

    #[tokio::test]
    async fn file_dedup_proven_candidates_and_matched_line_untouched() -> Result<()> {
        let (pool, path) = test_pool("file-dedup").await?;
        seed_tenant(&pool, "tenant-ci", "CI").await?;
        seed_wave_account(&pool, "tenant-ci", "fa-wave-ci").await?;

        // (a) Fichier prouvé en principal brut + frais séparés :
        // déjà présent, historique inchangé, aucun import.
        seed_file_line(
            &pool,
            "doc-fichier-a",
            "sl-a-principal",
            1,
            DAY,
            10000,
            Some("tx-a"),
            0,
        )
        .await?;
        seed_file_line(
            &pool,
            "doc-fichier-a",
            "sl-a-frais",
            2,
            DAY,
            -100,
            Some("tx-a-FEE"),
            1,
        )
        .await?;
        let source = FakeSource::new(vec![(
            (DAY, None),
            Ok(page(
                vec![movement("tx-a", 9900, 100, Some(9900), false)],
                None,
            )),
        )]);
        let summary = sync_wave(
            &pool,
            &source,
            &request("tenant-ci", "fa-wave-ci", DAY, DAY),
            NOW,
        )
        .await
        .expect("sync a");
        assert_eq!((summary.imported, summary.already_present), (0, 1));
        assert_eq!(
            scalar_i64(&pool, "SELECT COUNT(*) FROM statement_lines").await?,
            2
        );
        let historical_fee: i64 =
            sqlx::query_scalar("SELECT amount_xof FROM statement_lines WHERE id = 'sl-a-frais'")
                .fetch_one(&pool)
                .await?;
        assert_eq!(historical_fee, -100, "frais historiques inchangés");

        // (b) Fichier prouvé en effet portefeuille sans frais :
        // seuls les frais sont importés et liés, la cible devient le
        // principal brut.
        let day_b = "2026-01-16";
        seed_file_line(
            &pool,
            "doc-fichier-b",
            "sl-b-principal",
            1,
            day_b,
            9900,
            Some("tx-b"),
            0,
        )
        .await?;
        let source = FakeSource::new(vec![(
            (day_b, None),
            Ok(page(
                vec![movement("tx-b", 9900, 100, Some(19800), false)],
                None,
            )),
        )]);
        let summary = sync_wave(
            &pool,
            &source,
            &request("tenant-ci", "fa-wave-ci", day_b, day_b),
            NOW,
        )
        .await
        .expect("sync b");
        assert_eq!(summary.imported, 1);
        let fee_link: (i64, Option<String>) = sqlx::query_as(
            "SELECT amount_xof, fee_source_line_id FROM statement_lines \
             WHERE bank_ref = 'WAVE:tx-b:MOVEMENT:FEE'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(fee_link, (-100, Some("sl-b-principal".to_owned())));
        // Rejeu : déjà présent via la provenance des frais.
        let summary = sync_wave(
            &pool,
            &source,
            &request("tenant-ci", "fa-wave-ci", day_b, day_b),
            NOW,
        )
        .await
        .expect("rejeu b");
        assert_eq!((summary.imported, summary.already_present), (0, 1));

        // (c) Principal brut fichier sans ligne de frais : candidat,
        // rien importé pour cet événement, et le lot suspect reste
        // hors lignes proposées (l'événement propre du même jour
        // n'obtient aucune suggestion).
        let day_c = "2026-01-17";
        seed_file_line(
            &pool,
            "doc-fichier-c",
            "sl-c-principal",
            1,
            day_c,
            10000,
            Some("tx-c"),
            0,
        )
        .await?;
        seed_posted_entry(&pool, "tenant-ci", "entry-propre", day_c, 5000).await?;
        let source = FakeSource::new(vec![(
            (day_c, None),
            Ok(page(
                vec![
                    movement("tx-c", 9900, 100, Some(9900), false),
                    movement("tx-propre", 4900, 100, Some(14800), false),
                ],
                None,
            )),
        )]);
        let summary = sync_wave(
            &pool,
            &source,
            &request("tenant-ci", "fa-wave-ci", day_c, day_c),
            NOW,
        )
        .await
        .expect("sync c");
        assert_eq!((summary.imported, summary.to_verify), (1, 1));
        assert_eq!(summary.days[0].status, "TO_VERIFY");
        let reason: String = sqlx::query_scalar(
            "SELECT reason_code FROM statement_sync_candidates WHERE transaction_id = 'tx-c'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(reason, "FEE_NOT_IN_FILE");
        assert_eq!(
            scalar_i64(&pool, "SELECT COUNT(*) FROM match_suggestions").await?,
            0,
            "lot suspect hors lignes proposées"
        );
        let clean_status: String = sqlx::query_scalar(
            "SELECT match_status FROM statement_lines \
             WHERE bank_ref = 'WAVE:tx-propre:MOVEMENT'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(clean_status, "UNMATCHED");

        // (d) Aucune référence fiable : ligne fichier même date et
        // montant compatible sans référence -> candidat, pas
        // d'import, pas de fusion sur montant/date.
        let day_d = "2026-01-18";
        seed_file_line(
            &pool,
            "doc-fichier-d",
            "sl-d-sans-ref",
            1,
            day_d,
            9900,
            None,
            0,
        )
        .await?;
        let source = FakeSource::new(vec![(
            (day_d, None),
            Ok(page(
                vec![movement("tx-d", 9900, 100, Some(9900), false)],
                None,
            )),
        )]);
        let summary = sync_wave(
            &pool,
            &source,
            &request("tenant-ci", "fa-wave-ci", day_d, day_d),
            NOW,
        )
        .await
        .expect("sync d");
        assert_eq!((summary.imported, summary.to_verify), (0, 1));
        let reason: String = sqlx::query_scalar(
            "SELECT reason_code FROM statement_sync_candidates WHERE transaction_id = 'tx-d'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(reason, "UNPROVEN_FILE_CANDIDATE");

        // (e) Ligne fichier déjà rapprochée, montant discordant :
        // candidat, ligne jamais réécrite, aucun MATCHED/POSTED
        // automatique.
        let day_e = "2026-01-19";
        seed_posted_entry(&pool, "tenant-ci", "entry-rapprochee", day_e, 12345).await?;
        seed_file_line(
            &pool,
            "doc-fichier-e",
            "sl-e-principal",
            1,
            day_e,
            12345,
            Some("tx-e"),
            0,
        )
        .await?;
        sqlx::query(
            "UPDATE statement_lines SET match_status = 'SUGGESTED' WHERE id = 'sl-e-principal'",
        )
        .execute(&pool)
        .await?;
        sqlx::query(
            "UPDATE statement_lines SET match_status = 'MATCHED', \
             matched_entry_id = 'entry-rapprochee' WHERE id = 'sl-e-principal'",
        )
        .execute(&pool)
        .await?;
        let source = FakeSource::new(vec![(
            (day_e, None),
            Ok(page(
                vec![movement("tx-e", 9900, 100, Some(9900), false)],
                None,
            )),
        )]);
        let summary = sync_wave(
            &pool,
            &source,
            &request("tenant-ci", "fa-wave-ci", day_e, day_e),
            NOW,
        )
        .await
        .expect("sync e");
        assert_eq!((summary.imported, summary.to_verify), (0, 1));
        let matched_line: (i64, String, Option<String>) = sqlx::query_as(
            "SELECT amount_xof, match_status, matched_entry_id \
             FROM statement_lines WHERE id = 'sl-e-principal'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(
            matched_line,
            (
                12345,
                "MATCHED".to_owned(),
                Some("entry-rapprochee".to_owned())
            )
        );
        pool.close().await;
        let _ = std::fs::remove_file(&path);
        Ok(())
    }

    #[tokio::test]
    async fn indistinguishable_second_reversal_becomes_candidate() -> Result<()> {
        let (pool, path) = test_pool("reversal").await?;
        seed_tenant(&pool, "tenant-ci", "CI").await?;
        seed_wave_account(&pool, "tenant-ci", "fa-wave-ci").await?;
        let source = FakeSource::new(vec![(
            (DAY, None),
            Ok(page(
                vec![
                    movement("tx-a", 9900, 100, Some(19900), false),
                    movement("tx-a", -9900, -100, Some(10000), true),
                ],
                None,
            )),
        )]);
        let summary = sync_wave(
            &pool,
            &source,
            &request("tenant-ci", "fa-wave-ci", DAY, DAY),
            NOW,
        )
        .await
        .expect("sync");
        assert_eq!(summary.imported, 2);

        // Seconde extourne indiscernable (même identifiant, autre
        // horodatage et montant) : signalée, pas importée.
        let mut second = movement("tx-a", -4950, -50, Some(5050), true);
        second.timestamp = format!("{DAY}T11:00:00Z");
        let source = FakeSource::new(vec![((DAY, None), Ok(page(vec![second], None)))]);
        let summary = sync_wave(
            &pool,
            &source,
            &request("tenant-ci", "fa-wave-ci", DAY, DAY),
            NOW,
        )
        .await
        .expect("sync seconde extourne");
        assert_eq!((summary.imported, summary.to_verify), (0, 1));
        assert_eq!(summary.days[0].status, "TO_VERIFY");
        let reason: String =
            sqlx::query_scalar("SELECT reason_code FROM statement_sync_candidates")
                .fetch_one(&pool)
                .await?;
        assert_eq!(reason, "INDISTINGUISHABLE_REVERSAL");
        assert_eq!(
            scalar_i64(&pool, "SELECT COUNT(*) FROM statement_lines").await?,
            4
        );
        pool.close().await;
        let _ = std::fs::remove_file(&path);
        Ok(())
    }

    /// Adaptateur Wave contre un serveur HTTP local fictif : chemin,
    /// pagination et en-tête d'autorisation vérifiés ; contrepartie
    /// abandonnée ; erreur HTTP sans corps dans le résumé.
    #[tokio::test]
    async fn wave_http_adapter_against_local_server() -> Result<()> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let requests = std::sync::Arc::new(Mutex::new(Vec::<String>::new()));
        let recorded = requests.clone();
        let server = tokio::spawn(async move {
            let bodies = [
                (
                    "200 OK",
                    r#"{"items":[{"timestamp":"2026-01-15T10:00:00Z","transaction_id":"tx-http-a","amount":"9900","fee":"100","currency":"XOF","balance":"19900","counterparty_name":"Nom Fictif","counterparty_mobile":"+000000000"}],"page_info":{"has_next_page":true,"end_cursor":"cursor-http"}}"#,
                ),
                (
                    "200 OK",
                    r#"{"items":[{"timestamp":"2026-01-15T11:00:00Z","transaction_id":"tx-http-a","amount":"-9900","fee":"-100","currency":"XOF","balance":"10000","is_reversal":true}],"page_info":{"has_next_page":false,"end_cursor":null}}"#,
                ),
                ("500 Internal Server Error", "corps fictif a ne pas exposer"),
            ];
            for (status, body) in bodies {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let mut buffer = vec![0u8; 4096];
                let read = socket.read(&mut buffer).await.unwrap_or(0);
                recorded
                    .lock()
                    .expect("requests lock")
                    .push(String::from_utf8_lossy(&buffer[..read]).into_owned());
                let response = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
            }
        });

        let (pool, path) = test_pool("http").await?;
        seed_tenant(&pool, "tenant-ci", "CI").await?;
        seed_wave_account(&pool, "tenant-ci", "fa-wave-ci").await?;
        let source =
            WaveHttpSource::new(&format!("http://{address}"), "cle-fictive-wave").expect("source");
        let summary = sync_wave(
            &pool,
            &source,
            &request("tenant-ci", "fa-wave-ci", DAY, DAY),
            NOW,
        )
        .await
        .expect("sync http");
        assert_eq!(summary.imported, 2);
        let labels: Vec<String> =
            sqlx::query_scalar("SELECT label FROM statement_lines ORDER BY bank_ref")
                .fetch_all(&pool)
                .await?;
        assert!(
            labels.iter().all(|label| !label.contains("Nom Fictif")),
            "contrepartie abandonnée : {labels:?}"
        );
        assert_eq!(
            scalar_i64(
                &pool,
                "SELECT COUNT(*) FROM statement_lines WHERE counterparty IS NOT NULL"
            )
            .await?,
            0
        );

        // Erreur HTTP le lendemain : code seul, aucun corps exposé.
        let summary = sync_wave(
            &pool,
            &source,
            &request("tenant-ci", "fa-wave-ci", "2026-01-16", "2026-01-16"),
            NOW,
        )
        .await
        .expect("sync http erreur");
        assert_eq!(summary.days[0].error.as_deref(), Some("SOURCE_HTTP_ERROR"));
        let serialized = serde_json::to_string(&summary).expect("summary json");
        assert!(!serialized.contains("corps fictif"));
        assert!(!serialized.contains("cle-fictive"));

        server.await.expect("server task");
        let requests = requests.lock().expect("requests lock").clone();
        assert_eq!(requests.len(), 3);
        assert!(
            requests[0].starts_with("GET /v1/transactions?date=2026-01-15 HTTP/1.1"),
            "{}",
            requests[0]
        );
        assert!(
            requests[1]
                .starts_with("GET /v1/transactions?date=2026-01-15&after=cursor-http HTTP/1.1"),
            "{}",
            requests[1]
        );
        for request_text in requests.iter() {
            assert!(
                request_text
                    .to_ascii_lowercase()
                    .contains("authorization: bearer cle-fictive-wave"),
                "en-tête Bearer absent"
            );
        }
        pool.close().await;
        let _ = std::fs::remove_file(&path);
        Ok(())
    }

    /// #174 (revue #173) : relevé fichier ne contenant que le
    /// paiement (références brutes), puis synchro API du paiement et
    /// de son extourne même identifiant. L'extourne est importée,
    /// aucun faux `AMOUNT_MISMATCH_REF` : une référence brute ne vaut
    /// que pour `MOVEMENT`.
    #[tokio::test]
    async fn file_payment_only_then_api_reversal_imported_no_false_candidate() -> Result<()> {
        let (pool, path) = test_pool("file-reversal").await?;
        seed_tenant(&pool, "tenant-ci", "CI").await?;
        seed_wave_account(&pool, "tenant-ci", "fa-wave-ci").await?;
        // Fichier : principal brut + frais séparés, références brutes.
        seed_file_line(
            &pool,
            "doc-fichier-r",
            "sl-r-principal",
            1,
            DAY,
            10000,
            Some("tx-r"),
            0,
        )
        .await?;
        seed_file_line(
            &pool,
            "doc-fichier-r",
            "sl-r-frais",
            2,
            DAY,
            -100,
            Some("tx-r-FEE"),
            1,
        )
        .await?;

        let source = FakeSource::new(vec![(
            (DAY, None),
            Ok(page(
                vec![
                    movement("tx-r", 9900, 100, Some(9900), false),
                    movement("tx-r", -9900, -100, Some(0), true),
                ],
                None,
            )),
        )]);
        let summary = sync_wave(
            &pool,
            &source,
            &request("tenant-ci", "fa-wave-ci", DAY, DAY),
            NOW,
        )
        .await
        .expect("sync fichier + extourne");
        assert_eq!(
            (summary.imported, summary.already_present, summary.to_verify),
            (1, 1, 0),
            "paiement déjà présent (fichier), extourne importée, aucun candidat"
        );
        assert_eq!(summary.days[0].status, "COMPLETED");
        assert_eq!(
            scalar_i64(&pool, "SELECT COUNT(*) FROM statement_sync_candidates").await?,
            0,
            "aucun faux AMOUNT_MISMATCH_REF"
        );
        let reversal: (i64, String) = sqlx::query_as(
            "SELECT amount_xof, match_status FROM statement_lines \
             WHERE bank_ref = 'WAVE:tx-r:REVERSAL'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(reversal, (-9900, "UNMATCHED".to_owned()));
        let reversal_fee: i64 = sqlx::query_scalar(
            "SELECT amount_xof FROM statement_lines WHERE bank_ref = 'WAVE:tx-r:REVERSAL:FEE'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(reversal_fee, 100, "frais retournés conservés");
        // Historique fichier intact.
        let file_amounts: Vec<i64> = sqlx::query_scalar(
            "SELECT amount_xof FROM statement_lines WHERE id IN ('sl-r-principal', 'sl-r-frais') ORDER BY id",
        )
        .fetch_all(&pool)
        .await?;
        assert_eq!(file_amounts, vec![-100, 10000]);

        // Rejeu du même jour : zéro doublon, compteurs exacts.
        let lines_before = scalar_i64(&pool, "SELECT COUNT(*) FROM statement_lines").await?;
        let summary = sync_wave(
            &pool,
            &source,
            &request("tenant-ci", "fa-wave-ci", DAY, DAY),
            NOW,
        )
        .await
        .expect("rejeu");
        assert_eq!(
            (summary.imported, summary.already_present, summary.to_verify),
            (0, 2, 0)
        );
        assert_eq!(
            scalar_i64(&pool, "SELECT COUNT(*) FROM statement_lines").await?,
            lines_before
        );
        pool.close().await;
        let _ = std::fs::remove_file(&path);
        Ok(())
    }

    /// #174 : au rejeu d'un lot à candidat, le compteur `to_verify`
    /// (résumé et lot) égale les lignes candidates présentes ; le
    /// candidat n'est pas réinséré ni compté deux fois.
    #[tokio::test]
    async fn candidate_replay_to_verify_counter_equals_rows() -> Result<()> {
        let (pool, path) = test_pool("candidate-replay").await?;
        seed_tenant(&pool, "tenant-ci", "CI").await?;
        seed_wave_account(&pool, "tenant-ci", "fa-wave-ci").await?;
        seed_file_line(
            &pool,
            "doc-fichier-v",
            "sl-v-sans-ref",
            1,
            DAY,
            9900,
            None,
            0,
        )
        .await?;
        let source = FakeSource::new(vec![(
            (DAY, None),
            Ok(page(
                vec![movement("tx-v", 9900, 100, Some(9900), false)],
                None,
            )),
        )]);
        for run in 0..3 {
            let summary = sync_wave(
                &pool,
                &source,
                &request("tenant-ci", "fa-wave-ci", DAY, DAY),
                NOW,
            )
            .await
            .expect("sync candidat");
            assert_eq!(summary.days[0].status, "TO_VERIFY", "run {run}");
            assert_eq!(summary.to_verify, 1, "run {run} : résumé = lignes");
            assert_eq!(summary.imported, 0, "run {run}");
            let (rows, counter): (i64, i64) = sqlx::query_as(
                "SELECT (SELECT COUNT(*) FROM statement_sync_candidates), \
                        (SELECT to_verify_count FROM statement_sync_batches)",
            )
            .fetch_one(&pool)
            .await?;
            assert_eq!(
                (rows, counter),
                (1, 1),
                "run {run} : compteur du lot = lignes"
            );
        }
        pool.close().await;
        let _ = std::fs::remove_file(&path);
        Ok(())
    }

    /// #174 (revue #173) : `is_retryable` ne rejoue que les gardes
    /// prévues ; une violation d'unicité étrangère au moteur est une
    /// erreur explicite immédiate, pas dix essais.
    #[tokio::test]
    async fn retryable_only_for_designed_guards() -> Result<()> {
        let (pool, path) = test_pool("retryable").await?;
        seed_tenant(&pool, "tenant-ci", "CI").await?;
        let foreign = sqlx::query(
            "INSERT INTO tenants (id, name, country_code, created_at) \
             VALUES ('tenant-ci', 'Doublon', 'CI', 'now')",
        )
        .execute(&pool)
        .await
        .expect_err("unicité tenants");
        assert!(
            !is_retryable(&foreign),
            "garde étrangère non rejouée : {foreign}"
        );

        seed_wave_account(&pool, "tenant-ci", "fa-wave-ci").await?;
        seed_file_line(
            &pool,
            "doc-fichier-g",
            "sl-g",
            1,
            DAY,
            9900,
            Some("tx-g"),
            0,
        )
        .await?;
        let guard = sqlx::query(
            "INSERT INTO statement_lines \
             (id, tenant_id, financial_account_id, document_id, line_no, value_date, \
              label, amount_xof, bank_ref, is_fee, match_status, created_at) \
             VALUES ('sl-g', 'tenant-ci', 'fa-wave-ci', 'doc-fichier-g', 2, $1, \
                     'Doublon', 9900, 'tx-g2', 0, 'UNMATCHED', 'now')",
        )
        .bind(DAY)
        .execute(&pool)
        .await
        .expect_err("unicité statement_lines");
        assert!(is_retryable(&guard), "garde du moteur rejouée : {guard}");
        pool.close().await;
        let _ = std::fs::remove_file(&path);
        Ok(())
    }

    async fn claim_tokens(pool: &AnyPool) -> Result<Vec<String>> {
        Ok(sqlx::query_scalar(
            "SELECT claim_token FROM statement_sync_claims ORDER BY operator_date",
        )
        .fetch_all(pool)
        .await?)
    }

    async fn wait_claim_tokens(pool: &AnyPool, expected: &[&str]) -> Result<Vec<String>> {
        let mut tokens = Vec::new();
        for _ in 0..200 {
            tokens = claim_tokens(pool).await?;
            if tokens.iter().map(String::as_str).collect::<Vec<_>>() == expected {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        Ok(tokens)
    }

    /// #178, garde unitaire : drop sans fin normale = libération ;
    /// fin normale puis drop = pas de double libération (la ligne
    /// reprise par un autre jeton reste) ; revendication reprise
    /// avant le drop = ligne de l'autre jeton intacte ; panique =
    /// libération au déroulement.
    #[tokio::test]
    async fn sync_claim_guard_drop_release_takeover_and_panic() -> Result<()> {
        let (pool, path) = test_pool("claim-guard").await?;
        seed_tenant(&pool, "tenant-ci", "CI").await?;
        seed_wave_account(&pool, "tenant-ci", "fa-wave-ci").await?;
        let now = crate::unix_timestamp().expect("horloge");
        for (date, token) in [
            (DAY, "jeton-drop"),
            ("2026-01-16", "jeton-autre"),
            ("2026-01-17", "jeton-normal"),
            ("2026-01-18", "jeton-repris"),
            ("2026-01-19", "jeton-panique"),
        ] {
            assert!(
                acquire_sync_claims(
                    &pool,
                    "tenant-ci",
                    "fa-wave-ci",
                    &[date.to_owned()],
                    token,
                    now,
                )
                .await?
            );
        }

        // Drop sans fin normale : seule sa ligne part.
        drop(SyncClaimGuard::new(pool.clone(), "jeton-drop".to_owned()));
        assert_eq!(
            wait_claim_tokens(
                &pool,
                &[
                    "jeton-autre",
                    "jeton-normal",
                    "jeton-repris",
                    "jeton-panique"
                ]
            )
            .await?,
            [
                "jeton-autre",
                "jeton-normal",
                "jeton-repris",
                "jeton-panique"
            ]
        );

        // Fin normale puis drop : idempotent, et la ligne reprise
        // entre-temps par un autre jeton n'est pas supprimée.
        let mut guard = SyncClaimGuard::new(pool.clone(), "jeton-normal".to_owned());
        guard.release().await;
        sqlx::query(
            "INSERT INTO statement_sync_claims \
             (tenant_id, financial_account_id, operator, operator_date, \
              claim_token, claimed_at, expires_at) \
             VALUES ('tenant-ci', 'fa-wave-ci', 'WAVE', '2026-01-17', \
                     'jeton-successeur', $1, $2)",
        )
        .bind(now)
        .bind(now + CLAIM_TTL_SECONDS)
        .execute(&pool)
        .await?;
        drop(guard);
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert_eq!(
            claim_tokens(&pool).await?,
            [
                "jeton-autre",
                "jeton-successeur",
                "jeton-repris",
                "jeton-panique"
            ]
        );

        // Reprise par un autre jeton avant le drop : intacte.
        sqlx::query(
            "UPDATE statement_sync_claims SET claim_token = 'jeton-repreneur' \
             WHERE claim_token = 'jeton-repris'",
        )
        .execute(&pool)
        .await?;
        drop(SyncClaimGuard::new(pool.clone(), "jeton-repris".to_owned()));
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert_eq!(
            claim_tokens(&pool).await?,
            [
                "jeton-autre",
                "jeton-successeur",
                "jeton-repreneur",
                "jeton-panique"
            ]
        );

        // Panique pendant l'exécution : Drop au déroulement.
        let panicking = {
            let pool = pool.clone();
            tokio::spawn(async move {
                let _guard = SyncClaimGuard::new(pool, "jeton-panique".to_owned());
                panic!("panique fictive pendant la synchro");
            })
        };
        assert!(panicking.await.expect_err("panique").is_panic());
        assert_eq!(
            wait_claim_tokens(
                &pool,
                &["jeton-autre", "jeton-successeur", "jeton-repreneur"]
            )
            .await?,
            ["jeton-autre", "jeton-successeur", "jeton-repreneur"]
        );
        pool.close().await;
        let _ = std::fs::remove_file(&path);
        Ok(())
    }

    /// #178 : le renouvellement vit avec l'exécution et meurt avec
    /// elle. Horloge simulée : échéance prolongée après 60 s tant
    /// que la garde vit ; après le drop, plus aucune prolongation
    /// au-delà de 180 s et de plusieurs fenêtres de 60 s (ligne
    /// sentinelle au même jeton, jamais touchée).
    #[tokio::test]
    async fn sync_claim_guard_renewal_stops_on_drop() -> Result<()> {
        let (pool, path) = test_pool("claim-renewal").await?;
        seed_tenant(&pool, "tenant-ci", "CI").await?;
        seed_wave_account(&pool, "tenant-ci", "fa-wave-ci").await?;
        let now = crate::unix_timestamp().expect("horloge");
        assert!(
            acquire_sync_claims(
                &pool,
                "tenant-ci",
                "fa-wave-ci",
                &[DAY.to_owned()],
                "jeton-renouvellement",
                now,
            )
            .await?
        );
        sqlx::query("UPDATE statement_sync_claims SET expires_at = 1")
            .execute(&pool)
            .await?;
        // Horloge simulée seulement après les migrations et la
        // revendication : le pool sqlx a ses propres délais.
        tokio::time::pause();
        let guard = SyncClaimGuard::new(pool.clone(), "jeton-renouvellement".to_owned());
        // Laisser la tâche enregistrer son échéance de 60 s avant
        // d'avancer l'horloge simulée.
        tokio::task::yield_now().await;
        tokio::time::advance(std::time::Duration::from_secs(61)).await;
        // Relecture en horloge réelle : l'auto-avance de l'horloge
        // simulée ferait expirer les délais du pool sqlx.
        tokio::time::resume();
        let mut expires_at = 1;
        for _ in 0..1000 {
            expires_at = scalar_i64(&pool, "SELECT expires_at FROM statement_sync_claims").await?;
            if expires_at > 1 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(expires_at > 1, "échéance prolongée pendant l'exécution");

        tokio::time::pause();
        drop(guard);
        tokio::time::resume();
        let mut claims = -1;
        for _ in 0..1000 {
            claims = scalar_i64(&pool, "SELECT COUNT(*) FROM statement_sync_claims").await?;
            if claims == 0 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(claims, 0, "libérée au drop");
        // Sentinelle au même jeton : si le renouvellement survivait,
        // il prolongerait cette échéance.
        sqlx::query(
            "INSERT INTO statement_sync_claims \
             (tenant_id, financial_account_id, operator, operator_date, \
              claim_token, claimed_at, expires_at) \
             VALUES ('tenant-ci', 'fa-wave-ci', 'WAVE', $1, \
                     'jeton-renouvellement', $2, 2)",
        )
        .bind(DAY)
        .bind(now)
        .execute(&pool)
        .await?;
        tokio::time::pause();
        tokio::time::advance(std::time::Duration::from_secs(300)).await;
        tokio::time::resume();
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert_eq!(
            scalar_i64(&pool, "SELECT expires_at FROM statement_sync_claims").await?,
            2,
            "aucune prolongation après la mort de l'exécution"
        );
        pool.close().await;
        let _ = std::fs::remove_file(&path);
        Ok(())
    }

    /// #178 : requête coupée pendant l'appel Wave lent. La
    /// revendication doit être libérée par la garde d'annulation,
    /// pas prolongée par le renouvellement détaché : un second POST
    /// concurrent reçoit 409, puis le même POST passe après abandon.
    #[tokio::test]
    async fn wave_route_cancelled_request_releases_claim() -> Result<()> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let requests = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let recorded = requests.clone();
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let recorded = recorded.clone();
                tokio::spawn(async move {
                    let mut buffer = vec![0u8; 4096];
                    let _ = socket.read(&mut buffer).await;
                    let call = recorded.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    if call == 0 {
                        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                    }
                    let body =
                        r#"{"items":[],"page_info":{"has_next_page":false,"end_cursor":null}}"#;
                    let response = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                });
            }
        });

        let (pool, path) = test_pool("cancel-route").await?;
        seed_tenant(&pool, "tenant-ci", "CI").await?;
        seed_wave_account(&pool, "tenant-ci", "fa-wave-ci").await?;
        let state = crate::AppState::new(pool.clone(), vec![7u8; 32])?.with_wave_config(
            crate::WaveConfig::new(
                true,
                Some("cle-fictive-wave"),
                Some(&format!("http://{address}")),
            ),
        );
        state
            .bootstrap_tokens(vec![crate::TenantCredential {
                tenant_id: "tenant-ci".to_owned(),
                actor_id: "acteur-fictif".to_owned(),
                token: "jeton-fictif-wave".to_owned(),
                scopes: vec![crate::ApiScope::Hitl],
                country_code: None,
            }])
            .await?;
        let app = crate::router(state);
        let uri = "/tenants/tenant-ci/financial-accounts/fa-wave-ci/wave-sync";
        let body = r#"{"from_date":"2026-01-15","to_date":"2026-01-15"}"#;
        let first = {
            let app = app.clone();
            tokio::spawn(async move { http_json(app, "POST", uri, body).await })
        };
        for _ in 0..100 {
            if requests.load(std::sync::atomic::Ordering::SeqCst) > 0 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(requests.load(std::sync::atomic::Ordering::SeqCst), 1);
        let (status, value) = http_json(app.clone(), "POST", uri, body).await?;
        assert_eq!(status, axum::http::StatusCode::CONFLICT, "{value}");
        assert_eq!(value["error"], "SYNC_IN_PROGRESS");

        first.abort();
        assert!(first.await.expect_err("requête annulée").is_cancelled());
        let mut claims = -1;
        for _ in 0..100 {
            claims = scalar_i64(&pool, "SELECT COUNT(*) FROM statement_sync_claims").await?;
            if claims == 0 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(claims, 0, "revendication libérée après annulation");
        let (status, value) = http_json(app, "POST", uri, body).await?;
        assert_eq!(status, axum::http::StatusCode::OK, "{value}");
        assert_eq!(value["imported"], 0);
        server.abort();
        pool.close().await;
        let _ = std::fs::remove_file(&path);
        Ok(())
    }
}
