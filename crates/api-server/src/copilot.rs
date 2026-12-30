//! Copilot en lecture (#221) : `POST /tenants/{id}/copilot/query`.
//!
//! Une question, une réponse, aucun streaming, aucune écriture
//! comptable. Le modèle ne lit jamais la base : il demande au plus
//! trois lectures parmi sept lecteurs fermés, le serveur les
//! exécute avec les fonctions de calcul existantes, puis un second
//! appel au plus rend la réponse. Montants et citations sont
//! validés par `ai_pipeline::copilot` contre les charges fournies.
//!
//! Fermé par défaut (`OHADA_COPILOT_ENABLED`) : 503
//! `copilot_not_configured`, bouton grisé via `copilot_enabled`
//! dans `GET /me`. Plafond quotidien par dossier
//! (`OHADA_COPILOT_DAILY_QUESTIONS`, défaut 100) compté dans
//! `api_auth_state` sous `copilot-day:<tenant>:<jour UTC>`, même
//! mécanique que les quotas démo, sans migration. Session démo
//! exclue (403, aucun compteur, aucun audit). Relances uniques
//! (#224 lecture forcée si le tour 1 cite une source non fournie
//! sans lire ; #228 si toutes les lectures demandées sont
//! refusées, paramètres de période normalisés avant validation
//! et portés par les refus) : second appel borné, lectures
//! exécutées, réponse synthétisée serveur, deux appels au plus.
//! Une lecture `balance`/`etats` sans bornes est complétée
//! depuis la période de l'écran validée (#231, audit marqué
//! `params_completed_from_context`) avant la même validation.
//! Une ligne d'audit
//! `COPILOT_QUERY` par question traitée, sans contexte complet,
//! sans jeton, sans secret.

use crate::{
    authenticate, balance_sheet, cash_flow, compute_trial_balance_report, compute_vat_report,
    entry_json, fiscal_identity, fiscal_years, income_statement, ingestion, lettrage, list_tasks,
    load_entry_lines, notes_annexes, periods, unix_timestamp, valid_report_date, ApiError,
    ApiScope, AppState, AuthKind, ListQuery, TenantPrincipal, ENTRY_COLUMNS,
};
use ai_pipeline::clients::HttpGeminiClient;
use ai_pipeline::copilot::{
    complete_period_params, forced_reads_reason, needs_forced_reads,
    needs_forced_reads_after_refusals, parse_model_answer, screen_period_bounds,
    synthesized_answer, valid_history, valid_month, valid_question, validate_final_answer,
    validate_reads, ActionProposal, ModelAnswer, ReadRequest, RefusedRead, SourcePayload,
    ValidatedAnswer, MAX_CONTEXT_BYTES, MAX_ROWS_PER_READER,
};
use ai_pipeline::vertex::VertexGemini;
use ai_pipeline::{GeminiClient, GeminiModel, GeminiRequest};
use anyhow::{bail, Result};
use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::Row;
use std::borrow::Cow;
use std::sync::Arc;
use std::time::Instant;
use uuid::Uuid;

const SYSTEM_PROMPT: &str = include_str!("../../../prompts/copilot_system.md");
const DEFAULT_DAILY_QUESTIONS: i64 = 100;
const MAX_DAILY_QUESTIONS: i64 = 100_000;
const QUOTA_KEY_PREFIX: &str = "copilot-day:";
/// Rétention des compteurs quotidiens : la clé porte le jour UTC,
/// les jours passés sont purgés opportunément (préfixe propre,
/// comme les compteurs démo) au-delà de deux jours.
const QUOTA_RETENTION_SECONDS: i64 = 2 * 24 * 60 * 60;

/// Configuration Copilot portée par `AppState` : flag fermé par
/// défaut, plafond quotidien, client Gemini existant (Vertex ou
/// HTTP selon `OHADA_AI_PROVIDER`). Aucun secret ici : le client
/// porte sa propre configuration d'environnement.
#[derive(Clone)]
pub struct CopilotConfig {
    enabled: bool,
    daily_limit: i64,
    client: Option<Arc<dyn GeminiClient + Send + Sync>>,
}

impl std::fmt::Debug for CopilotConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("CopilotConfig")
            .field("enabled", &self.enabled)
            .field("daily_limit", &self.daily_limit)
            .field("client", &self.client.as_ref().map(|_| "<gemini>"))
            .finish()
    }
}

impl CopilotConfig {
    pub fn disabled() -> Self {
        Self {
            enabled: false,
            daily_limit: DEFAULT_DAILY_QUESTIONS,
            client: None,
        }
    }

    /// Configuration explicite (tests, démarrage).
    pub fn new(
        enabled: bool,
        daily_limit: i64,
        client: Option<Arc<dyn GeminiClient + Send + Sync>>,
    ) -> Self {
        Self {
            enabled,
            daily_limit,
            client,
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn daily_limit(&self) -> i64 {
        self.daily_limit
    }

    /// Flag ouvert ET client exploitable : la route peut appeler.
    /// `copilot_enabled` de `/me` reflète exactement ceci, pour
    /// que le bouton ne s'active jamais sur une route en 503.
    pub fn is_configured(&self) -> bool {
        self.enabled && self.client.is_some()
    }

    fn client(&self) -> Option<Arc<dyn GeminiClient + Send + Sync>> {
        self.client.clone()
    }
}

/// Parse strict de la configuration Copilot (#221), avant toute
/// opération base : flag absent/`false`/`0` fermé, `true`/`1`
/// ouvert, toute autre valeur bloque. Plafond absent = 100 ;
/// présent, il doit être un entier de 1 à 100 000, flag fermé
/// compris (une valeur illisible ne dort pas jusqu'à l'ouverture).
/// Flag ouvert, le client Gemini du provider courant est construit
/// (même sélection que l'ingestion : `OHADA_AI_PROVIDER=vertex`
/// ou clients HTTP `GEMINI_API_KEY`) ; inexploitable, le
/// démarrage est bloqué. La construction se fait hors du runtime
/// async, comme l'ingestion : les clients bloquants démarrent le
/// leur.
pub fn parse_copilot_config(get: impl Fn(&str) -> Option<String>) -> Result<CopilotConfig> {
    let enabled = match get("OHADA_COPILOT_ENABLED").as_deref() {
        None | Some("false") | Some("0") => false,
        Some("true") | Some("1") => true,
        Some(other) => bail!("OHADA_COPILOT_ENABLED invalid value: {other}"),
    };
    let daily_limit = match get("OHADA_COPILOT_DAILY_QUESTIONS") {
        None => DEFAULT_DAILY_QUESTIONS,
        Some(value) => {
            let parsed: i64 = value.trim().parse().map_err(|_| {
                anyhow::anyhow!("OHADA_COPILOT_DAILY_QUESTIONS invalid value: {value}")
            })?;
            if !(1..=MAX_DAILY_QUESTIONS).contains(&parsed) {
                bail!("OHADA_COPILOT_DAILY_QUESTIONS invalid value: {value}");
            }
            parsed
        }
    };
    if !enabled {
        return Ok(CopilotConfig {
            enabled: false,
            daily_limit,
            client: None,
        });
    }
    let provider = get("OHADA_AI_PROVIDER");
    let client = std::thread::spawn(move || build_gemini_client(provider.as_deref()))
        .join()
        .map_err(|_| anyhow::anyhow!("copilot Gemini client construction panicked"))??;
    Ok(CopilotConfig {
        enabled: true,
        daily_limit,
        client: Some(client),
    })
}

fn build_gemini_client(provider: Option<&str>) -> Result<Arc<dyn GeminiClient + Send + Sync>> {
    match provider {
        Some("vertex") => Ok(Arc::new(VertexGemini::from_env().map_err(|error| {
            anyhow::anyhow!("OHADA_COPILOT_ENABLED open but Vertex Gemini unusable: {error}")
        })?)),
        None | Some("legacy") => Ok(Arc::new(HttpGeminiClient::from_env().map_err(|error| {
            anyhow::anyhow!("OHADA_COPILOT_ENABLED open but Gemini client unusable: {error}")
        })?)),
        Some(other) => bail!("OHADA_AI_PROVIDER invalid value: {other}"),
    }
}

/// Routes de l'application acceptées comme contexte d'écran :
/// liste fermée, miroir des routes SPA de `frontend/src/App.tsx`.
const APP_ROUTES: &[&str] = &[
    "/",
    "/invoices",
    "/ledger",
    "/etats",
    "/etats/tva",
    "/etats/compte-de-resultat",
    "/etats/bilan",
    "/etats/notes-annexes",
    "/etats/flux-de-tresorerie",
    "/reconciliation",
    "/caisse",
    "/withholdings",
    "/tiers",
    "/cloture",
    "/exercice",
    "/immobilisations",
    "/upload",
    "/dossiers",
    "/settings",
];

/// Types d'entité de contexte acceptés, chacun vérifié dans le
/// dossier du principal.
const ENTITY_TABLES: &[(&str, &str)] = &[
    ("journal_entry", "journal_entries"),
    ("hitl_task", "hitl_tasks"),
    ("third_party", "third_parties"),
    ("fiscal_year", "fiscal_years"),
    ("document", "source_documents"),
    ("financial_account", "financial_accounts"),
];

/// Tables où résoudre une entité de contexte, dans l'ordre (#226) :
/// un dossier bloqué partage la file de revue (`hitl_task` côté
/// produit) sans ligne `hitl_tasks` — il vit dans
/// `proposal_blocked_cases`. Lecture seule, filtrage tenant
/// inchangé ; aucun autre type ne gagne de seconde source.
fn entity_tables(entity_type: &str) -> Option<&'static [&'static str]> {
    match entity_type {
        "journal_entry" => Some(&["journal_entries"]),
        "hitl_task" => Some(&["hitl_tasks", "proposal_blocked_cases"]),
        "third_party" => Some(&["third_parties"]),
        "fiscal_year" => Some(&["fiscal_years"]),
        "document" => Some(&["source_documents"]),
        "financial_account" => Some(&["financial_accounts"]),
        _ => None,
    }
}

/// L'entité existe-t-elle dans le dossier du principal ? Résolution
/// dans les sources du type, dans l'ordre, première trouvée gagne.
async fn entity_exists(
    state: &AppState,
    tenant_id: &str,
    entity_type: &str,
    entity_id: &str,
) -> Result<bool, ApiError> {
    let Some(tables) = entity_tables(entity_type) else {
        return Ok(false);
    };
    for table in tables {
        let exists: Option<String> = sqlx::query_scalar(&format!(
            "SELECT id FROM {table} WHERE tenant_id = $1 AND id = $2"
        ))
        .bind(tenant_id)
        .bind(entity_id)
        .fetch_optional(&state.pool)
        .await?;
        if exists.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CopilotQueryRequest {
    question: String,
    #[serde(default)]
    history: Vec<HistoryTurn>,
    context: CopilotContext,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HistoryTurn {
    role: String,
    content: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CopilotContext {
    route: String,
    #[serde(default)]
    entity_type: Option<String>,
    #[serde(default)]
    entity_id: Option<String>,
    #[serde(default)]
    period: Option<String>,
    #[serde(default)]
    selected_ids: Vec<String>,
}

fn named_error(status: StatusCode, code: &'static str) -> ApiError {
    ApiError::new(status, code).with_detail(json!({ "code": code }))
}

fn invalid_context() -> ApiError {
    named_error(StatusCode::BAD_REQUEST, "copilot_invalid_context")
}

/// Éligibilité (#221) : scope `read` (ou admin, comme partout),
/// session démo exclue. Le Bearer <redacted> la session Google avec
/// `read` sont acceptés ; aucun autre droit n'est exigé ni donné.
fn eligibility(principal: &TenantPrincipal) -> Result<(), ApiError> {
    if principal.auth_kind == AuthKind::DemoSession {
        return Err(named_error(StatusCode::FORBIDDEN, "copilot_demo_session"));
    }
    Ok(())
}

/// Jour UTC `YYYY-MM-DD` d'un instant Unix, sans dépendance de
/// calendrier : algorithme civil-from-days (même famille que
/// `ingestion::format_iso`).
fn utc_day(unix_seconds: i64) -> String {
    let days = unix_seconds.div_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    format!("{year:04}-{month:02}-{day:02}")
}

/// Clé du compteur quotidien : par dossier et par jour UTC, deux
/// dossiers ne se consomment jamais l'un l'autre et le changement
/// de jour repart à zéro par construction.
fn quota_key(tenant_id: &str, unix_seconds: i64) -> String {
    format!("{QUOTA_KEY_PREFIX}{tenant_id}:{}", utc_day(unix_seconds))
}

/// Réserve une question dans le compteur du jour, dans une
/// transaction : au-delà du plafond, tout est annulé (compteur
/// inchangé) et l'appelant répond 429. La purge des jours passés
/// (préfixe propre) vit dans la même transaction.
async fn reserve_quota(
    state: &AppState,
    tenant_id: &str,
    limit: i64,
    now: i64,
) -> Result<Option<i64>, ApiError> {
    let mut tx = state.pool.begin().await?;
    sqlx::query(
        "DELETE FROM api_auth_state \
         WHERE token_hash LIKE $1 AND updated_at < $2 \
           AND (locked_until IS NULL OR locked_until <= $3)",
    )
    .bind(format!("{QUOTA_KEY_PREFIX}%"))
    .bind(now - QUOTA_RETENTION_SECONDS)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    let count: i64 = sqlx::query_scalar(
        "INSERT INTO api_auth_state \
         (token_hash, failures, failure_window_start, locked_until, rate_window_start, request_count, updated_at) \
         VALUES ($1, 0, $2, NULL, $2, 1, $2) \
         ON CONFLICT (token_hash) DO UPDATE SET \
           request_count = CASE WHEN $2 - api_auth_state.rate_window_start >= $3 \
                                THEN 1 ELSE api_auth_state.request_count + 1 END, \
           rate_window_start = CASE WHEN $2 - api_auth_state.rate_window_start >= $3 \
                                    THEN $2 ELSE api_auth_state.rate_window_start END, \
           updated_at = $2 \
         RETURNING request_count",
    )
    .bind(quota_key(tenant_id, now))
    .bind(now)
    .bind(24 * 60 * 60_i64)
    .fetch_one(&mut *tx)
    .await?;
    if count > limit {
        tx.rollback().await?;
        return Ok(None);
    }
    tx.commit().await?;
    Ok(Some(count))
}

/// Contexte validé contre le dossier : route de l'application,
/// entité et sélection appartenant au tenant, période réelle.
/// Toute divergence est un 400 nommé, jamais une correction.
async fn validate_context(
    state: &AppState,
    tenant_id: &str,
    request: &CopilotQueryRequest,
) -> Result<(), ApiError> {
    if !valid_question(&request.question) {
        return Err(invalid_context());
    }
    let history: Vec<(String, String)> = request
        .history
        .iter()
        .map(|turn| (turn.role.clone(), turn.content.clone()))
        .collect();
    if !valid_history(&history) {
        return Err(invalid_context());
    }
    let context = &request.context;
    if !APP_ROUTES.contains(&context.route.as_str()) {
        return Err(invalid_context());
    }
    if let Some(period) = &context.period {
        if !valid_month(period) && !valid_report_date(period) {
            return Err(invalid_context());
        }
    }
    match (&context.entity_type, &context.entity_id) {
        (None, None) => {}
        (Some(entity_type), Some(entity_id)) => {
            if entity_tables(entity_type).is_none()
                || entity_id.trim().is_empty()
                || entity_id.chars().count() > 128
                || !entity_exists(state, tenant_id, entity_type, entity_id).await?
            {
                return Err(invalid_context());
            }
        }
        _ => return Err(invalid_context()),
    }
    if context.selected_ids.len() > 50 {
        return Err(invalid_context());
    }
    for selected_id in &context.selected_ids {
        if selected_id.trim().is_empty() || selected_id.chars().count() > 128 {
            return Err(invalid_context());
        }
        // Un identifiant sélectionné doit appartenir au dossier,
        // dans l'une des tables sélectionnables des écrans (dossier
        // bloqué compris, même file que la tâche HITL, #226).
        let mut found = false;
        for (entity_type, _) in ENTITY_TABLES {
            if entity_exists(state, tenant_id, entity_type, selected_id).await? {
                found = true;
                break;
            }
        }
        if !found {
            return Err(invalid_context());
        }
    }
    Ok(())
}

/// Une source exécutée : charge bornée, lignes comptées,
/// troncature dite, jamais silencieuse.
struct ExecutedSource {
    source_id: String,
    reader: String,
    params: Value,
    payload: Value,
    row_count: usize,
    truncated: bool,
    route: String,
}

impl ExecutedSource {
    fn summary(&self) -> Value {
        json!({
            "source_id": self.source_id,
            "reader": self.reader,
            "params": self.params,
            "row_count": self.row_count,
            "truncated": self.truncated,
            "route": self.route,
        })
    }
}

/// Compte les lignes d'une charge : longueurs des tableaux,
/// récursivement, borné pour ne pas parcourir sans fin.
fn count_rows(payload: &Value) -> usize {
    match payload {
        Value::Array(items) => items.len() + items.iter().map(count_rows).sum::<usize>(),
        Value::Object(map) => map.values().map(count_rows).sum(),
        _ => 0,
    }
}

/// Tronque les tableaux d'une charge à `max_rows` éléments au
/// total par tableau de premier niveau utile : chaque tableau
/// rencontré est borné, la troncature est signalée.
fn cap_rows(payload: &mut Value, max_rows: usize) -> bool {
    match payload {
        Value::Array(items) => {
            let mut truncated = false;
            if items.len() > max_rows {
                items.truncate(max_rows);
                truncated = true;
            }
            for item in items.iter_mut() {
                truncated |= cap_rows(item, max_rows);
            }
            truncated
        }
        Value::Object(map) => {
            let mut truncated = false;
            for child in map.values_mut() {
                truncated |= cap_rows(child, max_rows);
            }
            truncated
        }
        _ => false,
    }
}

/// Réduit une charge sérialisée sous un budget d'octets en
/// retirant les derniers éléments des plus grands tableaux.
/// Retourne vrai si quelque chose a été retiré.
fn shrink_to_budget(payload: &mut Value, budget: usize) -> bool {
    fn max_array_len(value: &Value) -> usize {
        match value {
            Value::Array(items) => items
                .iter()
                .map(max_array_len)
                .max()
                .unwrap_or(0)
                .max(items.len()),
            Value::Object(map) => map.values().map(max_array_len).max().unwrap_or(0),
            _ => 0,
        }
    }
    fn pop_from_len(value: &mut Value, target: usize) -> bool {
        match value {
            Value::Array(items) => {
                if items.len() == target && !items.is_empty() {
                    items.pop();
                    return true;
                }
                items.iter_mut().any(|item| pop_from_len(item, target))
            }
            Value::Object(map) => map.values_mut().any(|child| pop_from_len(child, target)),
            _ => false,
        }
    }
    let mut truncated = false;
    while serde_json::to_string(payload).map_or(usize::MAX, |text| text.len()) > budget {
        let target = max_array_len(payload);
        if target == 0 || !pop_from_len(payload, target) {
            break;
        }
        truncated = true;
    }
    truncated
}

fn query_value<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, ApiError> {
    serde_json::from_value(value).map_err(|_| ApiError::internal())
}

fn param_str<'a>(params: &'a Value, key: &str) -> Option<&'a str> {
    params.get(key).and_then(Value::as_str)
}

/// Bornes d'un mois `YYYY-MM` : premier et dernier jour réels.
fn month_bounds(month: &str) -> (String, String) {
    let year: i64 = month[..4].parse().unwrap_or(2026);
    let month_number: i64 = month[5..].parse().unwrap_or(1);
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let last = match month_number {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        _ => 28,
    };
    (format!("{month}-01"), format!("{month}-{last:02}"))
}

/// Exécute un lecteur validé avec les fonctions de calcul des
/// routes correspondantes. Aucun lecteur n'écrit. Un lecteur en
/// échec ou sans objet dans le dossier devient un refus nommé,
/// sans faire échouer les autres lectures.
#[allow(clippy::too_many_arguments)]
async fn execute_reader(
    state: &AppState,
    headers: &HeaderMap,
    tenant_id: &str,
    source_id: String,
    read: &ReadRequest,
) -> Result<ExecutedSource, RefusedRead> {
    let refused = |reason: &'static str| RefusedRead::new(&read.reader, reason, &read.params);
    let params = &read.params;
    let (mut payload, route, mut truncated) = match read.reader.as_str() {
        "balance" => {
            let (from, to) = (
                param_str(params, "from").unwrap_or_default(),
                param_str(params, "to").unwrap_or_default(),
            );
            let report = compute_trial_balance_report(state, tenant_id, from, to)
                .await
                .map_err(|_| refused("reader_failed"))?;
            (report, "/etats".to_owned(), false)
        }
        "etats" => {
            // Bilan et compte de résultat par leurs handlers (même
            // calcul que l'écran, ré-authentification comprise,
            // précédent liasse #218) ; notes et flux par leurs
            // fonctions de calcul partagées.
            let fiscal_year_id = param_str(params, "fiscal_year_id");
            let (from, to) = (
                param_str(params, "from").map(str::to_owned),
                param_str(params, "to").map(str::to_owned),
            );
            let balance = balance_sheet::balance_sheet(
                State(state.clone()),
                headers.clone(),
                Path(tenant_id.to_owned()),
                Query(
                    query_value(json!({
                        "fiscal_year_id": fiscal_year_id,
                        "as_of": if fiscal_year_id.is_none() { to.clone() } else { None },
                    }))
                    .map_err(|_| refused("reader_failed"))?,
                ),
            )
            .await;
            let income = income_statement::income_statement(
                State(state.clone()),
                headers.clone(),
                Path(tenant_id.to_owned()),
                Query(
                    query_value(json!({
                        "fiscal_year_id": fiscal_year_id,
                        "from": from,
                        "to": to,
                    }))
                    .map_err(|_| refused("reader_failed"))?,
                ),
            )
            .await;
            let report_query = query_value::<cash_flow::ReportQuery>(json!({
                "fiscal_year_id": fiscal_year_id,
                "from": param_str(params, "from"),
                "to": param_str(params, "to"),
            }))
            .map_err(|_| refused("reader_failed"))?;
            let notes = notes_annexes::compute_notes_report(state, tenant_id, &report_query)
                .await
                .map(|(report, _, _, _)| report);
            let flow = cash_flow::compute_cash_flow_report(state, tenant_id, &report_query)
                .await
                .map(|(report, _, _, _)| report);
            let part = |result: Result<Value, ApiError>| match result {
                Ok(value) => value,
                Err(_) => json!({ "error": "statement_unavailable" }),
            };
            let payload = json!({
                "balance_sheet": part(balance.map(|Json(value)| value)),
                "income_statement": part(income.map(|Json(value)| value)),
                "notes_annexes": part(notes),
                "cash_flow": part(flow),
            });
            if payload["balance_sheet"].get("error").is_some()
                && payload["income_statement"].get("error").is_some()
                && payload["notes_annexes"].get("error").is_some()
                && payload["cash_flow"].get("error").is_some()
            {
                return Err(refused("reader_failed"));
            }
            (payload, "/etats/bilan".to_owned(), false)
        }
        "tva" => {
            let month = param_str(params, "month").unwrap_or_default();
            let (from, to) = month_bounds(month);
            let report = compute_vat_report(state, tenant_id, &from, &to)
                .await
                .map_err(|_| refused("reader_failed"))?;
            (report, format!("/etats/tva?period={month}"), false)
        }
        "ecritures" => {
            // Aucune fonction existante ne filtre par compte ou par
            // tiers : lecture tenant-scopée bornée, mêmes colonnes
            // et même rendu (`entry_json`) que le grand livre.
            let rows = sqlx::query(&format!(
                "SELECT {ENTRY_COLUMNS} FROM journal_entries e \
                 WHERE e.tenant_id = $1 \
                   AND ($2 IS NULL OR e.status = $2) \
                   AND ($3 IS NULL OR e.entry_date >= $3) \
                   AND ($4 IS NULL OR e.entry_date <= $4) \
                   AND ($5 IS NULL OR EXISTS (SELECT 1 FROM journal_lines l \
                        WHERE l.tenant_id = e.tenant_id AND l.entry_id = e.id \
                          AND l.account_code = $5)) \
                   AND ($6 IS NULL OR EXISTS (SELECT 1 FROM journal_lines l \
                        WHERE l.tenant_id = e.tenant_id AND l.entry_id = e.id \
                          AND l.third_party_id = $6)) \
                 ORDER BY e.entry_date DESC, e.created_at DESC, e.id DESC \
                 LIMIT $7"
            ))
            .bind(tenant_id)
            .bind(param_str(params, "status"))
            .bind(param_str(params, "from"))
            .bind(param_str(params, "to"))
            .bind(param_str(params, "account_code"))
            .bind(param_str(params, "third_party_id"))
            .bind(i64::try_from(MAX_ROWS_PER_READER + 1).unwrap_or(51))
            .fetch_all(&state.pool)
            .await
            .map_err(|_| refused("reader_failed"))?;
            let truncated = rows.len() > MAX_ROWS_PER_READER;
            let mut entries = Vec::new();
            for row in rows.iter().take(MAX_ROWS_PER_READER) {
                let entry_id: String = row.try_get("id").map_err(|_| refused("reader_failed"))?;
                let (lines, total) = load_entry_lines(&state.pool, tenant_id, &entry_id)
                    .await
                    .map_err(|_| refused("reader_failed"))?;
                let mut entry =
                    entry_json(row, lines, total).map_err(|_| refused("reader_failed"))?;
                // Ni tenant ni contexte fiscal brut vers le modèle.
                if let Some(object) = entry.as_object_mut() {
                    object.remove("tenant_id");
                    object.remove("tax_context");
                }
                entries.push(entry);
            }
            (
                json!({ "entries": entries }),
                "/ledger".to_owned(),
                truncated,
            )
        }
        "hitl" => {
            let Json(queue) = list_tasks(
                State(state.clone()),
                headers.clone(),
                Query(ListQuery {
                    limit: Some(20),
                    offset: Some(0),
                    status: param_str(params, "status").map(str::to_owned),
                }),
            )
            .await
            .map_err(|_| refused("reader_failed"))?;
            let returned = queue["tasks"].as_array().map_or(0, Vec::len);
            let total = match param_str(params, "status") {
                Some("OPEN") => queue["counts"]["open"].as_i64().unwrap_or(0),
                Some("BLOCKED") => queue["counts"]["blocked"].as_i64().unwrap_or(0),
                _ => queue["counts"]["total"].as_i64().unwrap_or(0),
            };
            let truncated = total > i64::try_from(returned).unwrap_or(0);
            (queue, "/invoices".to_owned(), truncated)
        }
        "tiers" => {
            let third_party_id = param_str(params, "third_party_id").unwrap_or_default();
            let files = fiscal_identity::load_third_parties(&state.pool, tenant_id, None)
                .await
                .map_err(|_| refused("reader_failed"))?;
            let Some(file) = files.iter().find(|file| file.id == third_party_id) else {
                return Err(refused("not_found"));
            };
            let as_of = param_str(params, "as_of")
                .map(str::to_owned)
                .unwrap_or_else(ingestion::today_iso);
            let Json(aged) = lettrage::aged_balance(
                State(state.clone()),
                headers.clone(),
                Path(tenant_id.to_owned()),
                Query(
                    query_value::<lettrage::AgedBalanceQuery>(json!({ "as_of": as_of }))
                        .map_err(|_| refused("reader_failed"))?,
                ),
            )
            .await
            .map_err(|_| refused("reader_failed"))?;
            let rows: Vec<Value> = aged["rows"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter(|row| row["third_party_id"].as_str() == Some(third_party_id))
                .collect();
            (
                json!({
                    "third_party": file.to_json(),
                    "as_of": as_of,
                    "aged_balance_rows": rows,
                }),
                format!("/tiers?tiers={third_party_id}"),
                false,
            )
        }
        "exercices" => {
            let Json(years) = fiscal_years::list_fiscal_years(
                State(state.clone()),
                headers.clone(),
                Path(tenant_id.to_owned()),
            )
            .await
            .map_err(|_| refused("reader_failed"))?;
            let Json(periods) = periods::list_periods(
                State(state.clone()),
                headers.clone(),
                Path(tenant_id.to_owned()),
                Query(
                    query_value::<periods::PeriodsQuery>(json!({}))
                        .map_err(|_| refused("reader_failed"))?,
                ),
            )
            .await
            .map_err(|_| refused("reader_failed"))?;
            (
                json!({
                    "fiscal_years": years["fiscal_years"],
                    "open_fiscal_year": years["open_fiscal_year"],
                    "periods": periods["periods"],
                }),
                "/exercice".to_owned(),
                false,
            )
        }
        _ => return Err(refused("unknown_reader")),
    };
    truncated |= cap_rows(&mut payload, MAX_ROWS_PER_READER);
    // Budget par source : le contexte total reste ≤ 32 Ko même
    // avec trois lecteurs (voir l'assemblage du tour 2).
    truncated |= shrink_to_budget(&mut payload, MAX_CONTEXT_BYTES / 2);
    let row_count = count_rows(&payload);
    Ok(ExecutedSource {
        source_id,
        reader: read.reader.clone(),
        params: read.params.clone(),
        payload,
        row_count,
        truncated,
        route,
    })
}

/// Catalogue des lecteurs présenté au modèle : noms et paramètres
/// bornés, côté serveur uniquement. Le texte du dossier ne peut
/// ni l'étendre ni le modifier.
fn readers_catalog() -> Value {
    json!([
        {"reader": "balance", "params": {"from": "YYYY-MM-DD", "to": "YYYY-MM-DD"}, "description": "Balance générale de la période ; from et to toujours présents, par exemple {\"from\": \"2026-12-01\", \"to\": \"2026-12-31\"} pour décembre 2026 ; from/to uniquement, aucun account_code (les comptes sont dans la charge), period YYYY-MM toléré"},
        {"reader": "etats", "params": {"fiscal_year_id": "id OU from/to"}, "description": "Bilan, compte de résultat, notes annexes et flux de trésorerie"},
        {"reader": "tva", "params": {"month": "YYYY-MM"}, "description": "État TVA du mois"},
        {"reader": "ecritures", "params": {"from": "optionnel", "to": "optionnel", "account_code": "optionnel", "third_party_id": "optionnel", "status": "DRAFT|PENDING_HITL|POSTED|REJECTED optionnel"}, "description": "Écritures du journal, 50 au plus, plus récentes d'abord"},
        {"reader": "hitl", "params": {"status": "OPEN|BLOCKED optionnel"}, "description": "Tâches de validation ouvertes, 20 au plus"},
        {"reader": "tiers", "params": {"third_party_id": "id", "as_of": "YYYY-MM-DD optionnel"}, "description": "Fiche tiers et balance âgée du tiers"},
        {"reader": "exercices", "params": {}, "description": "Exercices et périodes, statuts"},
    ])
}

/// Consigne de relance (#224), bornée, ajoutée au seul second
/// appel quand le tour 1 a cité une source non fournie (ou aucune)
/// sans demander de lecture. Même prompt système ; le modèle doit
/// rendre `next_reads`, le serveur exécute puis synthétise la
/// réponse sourcée — aucun troisième appel.
const FORCED_READS_INSTRUCTION: &str = "RELANCE LECTURE OBLIGATOIRE : ta réponse précédente citait une source non fournie ou aucune source, sans demander de lecture. Aucune source src-N n'existe encore : ne cite jamais src-1, src-2, etc. avant qu'elle te soit fournie. Tu DOIS maintenant rendre next_reads non vide (1 à 3 lecteurs du catalogue, paramètres bornés, dates YYYY-MM-DD avec from <= to) pour toute question portant sur un montant, un solde, un total ou une période — par exemple balance avec from et to. figures et citations vides, answer_markdown vide ou phrase neutre sans aucun montant. Si aucune lecture du catalogue ne peut répondre, mets insufficient_data=true et next_reads vide. Le serveur exécutera les lectures validées et joindra les figures sourcées.";
/// Consigne de relance sur lectures toutes refusées (#228),
/// bornée, ajoutée au seul second appel quand le tour 1 a
/// demandé des lectures et qu'aucune n'était exécutable. Le
/// contexte porte `reads_refused` (lecteur, motif, paramètres
/// demandés) : le modèle corrige ses paramètres, le serveur
/// exécute puis synthétise — aucun troisième appel.
const REFUSED_READS_INSTRUCTION: &str = "RELANCE CORRECTION DE PARAMÈTRES : toutes les lectures que tu as demandées ont été refusées, aucune n'a été exécutée. reads_refused donne pour chacune le lecteur, le motif et les paramètres demandés : corrige-les et rends next_reads non vide (1 à 3 lecteurs du catalogue, uniquement les clés du catalogue pour chaque lecteur — balance n'accepte que from et to en YYYY-MM-DD avec from <= to, aucun account_code, aucune clé period en texte libre ; tva n'accepte que month en YYYY-MM). figures et citations vides, answer_markdown vide ou phrase neutre sans aucun montant, ne cite aucune source src-N. Si aucune lecture du catalogue ne peut répondre, mets insufficient_data=true et next_reads vide. Le serveur exécutera les lectures validées et joindra les figures sourcées.";

/// Complétion des lectures demandées depuis la période de
/// l'écran (#231), avant `validate_reads` au tour 1 comme au
/// tour de relance : `balance`/`etats` sans bornes reçoivent
/// le mois de l'écran, le reste est inchangé. Rend les lectures
/// à valider et vrai si au moins une complétion a eu lieu
/// (marqueur d'audit `params_completed_from_context`). Les
/// paramètres demandés par le modèle restent ceux audités dans
/// `readers_requested` : la complétion serveur se distingue.
fn complete_reads(
    requests: &[ReadRequest],
    screen_period: Option<&str>,
) -> (Vec<ReadRequest>, bool) {
    let mut completed_any = false;
    let reads = requests
        .iter()
        .map(|request| {
            match complete_period_params(&request.reader, &request.params, screen_period) {
                Some(params) => {
                    completed_any = true;
                    ReadRequest {
                        reader: request.reader.clone(),
                        params,
                    }
                }
                None => request.clone(),
            }
        })
        .collect();
    (reads, completed_any)
}

/// Consigne de relance (#224/#228) nommant la période de
/// l'écran quand elle est connue (#231) : le modèle corrigé
/// voit les bornes exactes à demander, par exemple « période
/// de l'écran : 2026-12 → from 2026-12-01, to 2026-12-31 ».
/// Sans période exploitable, la consigne est inchangée.
fn relaunch_instruction(base: &str, screen_period: Option<&str>) -> String {
    match screen_period.and_then(|period| {
        screen_period_bounds(period).map(|bounds| (period.trim(), bounds))
    }) {
        Some((period, (from, to))) => format!(
            "{base} Période de l'écran : {period} → from {from}, to {to} : une lecture balance sur cette période porte exactement ces bornes."
        ),
        None => base.to_owned(),
    }
}

/// Contexte sérialisé envoyé au modèle : question, historique et
/// écran étiquetés non fiables, sources délimitées. Borné à
/// 32 Ko par construction (charges réduites avant assemblage,
/// contrôle final ici). `relaunch_instruction` est la consigne
/// bornée de l'unique relance (#224 ou #228), sinon nulle.
fn model_context(
    request: &CopilotQueryRequest,
    country: &str,
    sources: &[ExecutedSource],
    refused: &[RefusedRead],
    turn: u8,
    relaunch_instruction: Option<&str>,
) -> String {
    // Charges clonées pour le contrôle final : si l'assemblage
    // dépasse 32 Ko, on réduit les plus grosses charges (troncature
    // dite) plutôt que de couper le JSON sérialisé.
    let mut payloads: Vec<Value> = sources
        .iter()
        .map(|source| source.payload.clone())
        .collect();
    let mut truncated_flags: Vec<bool> = sources.iter().map(|source| source.truncated).collect();
    let build = |payloads: &[Value], truncated_flags: &[bool]| {
        json!({
        "turn": turn,
        "today_utc": ingestion::today_iso(),
        "tenant_country": country,
        "untrusted_question": request.question.trim(),
        "untrusted_history": request.history.iter().map(|turn| json!({
            "role": turn.role,
            "content": turn.content,
        })).collect::<Vec<_>>(),
        "screen_context_validated_by_server": {
            "route": request.context.route,
            "entity_type": request.context.entity_type,
            "entity_id": request.context.entity_id,
            "period": request.context.period,
            "selected_ids": request.context.selected_ids,
            "screen_source_id": "screen",
        },
        "readers_catalog": readers_catalog(),
        "sources": sources.iter().enumerate().map(|(index, source)| json!({
            "source_id": source.source_id,
            "reader": source.reader,
            "params": source.params,
            "row_count": source.row_count,
            "truncated": truncated_flags[index],
            "untrusted_data": payloads[index],
        })).collect::<Vec<_>>(),
        "reads_refused": refused,
        "forced_reads_instruction": match relaunch_instruction {
            Some(instruction) => Value::String(instruction.to_owned()),
            None => Value::Null,
        },
        })
    };
    let mut text = build(&payloads, &truncated_flags).to_string();
    while text.len() > MAX_CONTEXT_BYTES {
        // Réduire la plus grosse charge restante ; si aucune ne
        // peut plus rétrécir, la remplacer par un marqueur explicite.
        let largest = payloads
            .iter()
            .enumerate()
            .max_by_key(|(_, payload)| payload.to_string().len())
            .map(|(index, _)| index);
        let Some(index) = largest else { break };
        let budget = payloads[index].to_string().len() / 2;
        if budget < 256 || !shrink_to_budget(&mut payloads[index], budget) {
            payloads[index] = json!({ "truncated": true });
        }
        truncated_flags[index] = true;
        text = build(&payloads, &truncated_flags).to_string();
    }
    text
}

/// Un appel au client Gemini existant, hors runtime async (client
/// bloquant), modèle Flash, aucune page. Échec ou sortie hors
/// schéma = erreur nommée du modèle, jamais de réponse inventée.
async fn call_model(
    client: Arc<dyn GeminiClient + Send + Sync>,
    user_prompt: String,
) -> Result<ModelAnswer, ApiError> {
    let raw = tokio::task::spawn_blocking(move || {
        client.extract(GeminiRequest {
            model: GeminiModel::Flash,
            system_prompt: Cow::Borrowed(SYSTEM_PROMPT),
            user_prompt,
            schema_json: ai_pipeline::copilot::COPILOT_SCHEMA,
            mime_type: "application/json",
            pages: &[],
        })
    })
    .await
    .map_err(|_| named_error(StatusCode::BAD_GATEWAY, "copilot_model_failed"))?
    .map_err(|_| named_error(StatusCode::BAD_GATEWAY, "copilot_model_failed"))?;
    parse_model_answer(&raw).map_err(|reason| {
        // Proposition hors périmètre / tâche vide (#222) : refus
        // nommé du schéma, jamais filtrée ni déguisée en panne.
        if reason.starts_with("copilot_action_") {
            named_error(StatusCode::BAD_REQUEST, reason)
        } else {
            named_error(StatusCode::BAD_GATEWAY, "copilot_model_failed")
        }
    })
}

/// Message français d'un refus nommé, affiché tel quel par le
/// tiroir. Le code reste dans `reason`, jamais fondu dans le texte.
fn refusal_message(reason: &str) -> &'static str {
    match reason {
        "COPILOT_AMOUNT_UNVERIFIED" => {
            "La réponse contenait un montant non vérifié dans les données du dossier ; elle a été refusée. Reformulez la question ou ouvrez l'écran concerné."
        }
        "COPILOT_UNCITED" => {
            "La réponse ne citait aucune donnée du dossier ; elle a été refusée. Ouvrez l'écran concerné pour vérifier directement."
        }
        "COPILOT_INSUFFICIENT_DATA" => {
            "Les données du dossier ne suffisent pas pour répondre à cette question."
        }
        _ => "Le Copilot n'a pas pu répondre à cette question.",
    }
}

/// Écrit l'unique ligne d'audit de la question : route, entité,
/// lecteurs et paramètres, lignes, taille de contexte, citations
/// retenues, refus éventuel, modèle, latence, question tronquée.
/// Jamais le contexte complet, jamais un jeton, jamais un secret.
/// Lectures demandées par le modèle, pour l'audit (#224) :
/// lecteur tronqué sans caractère de contrôle, paramètres bornés
/// en taille sérialisée, dix au plus — l'audit ne devient jamais
/// un canal de contexte complet.
fn readers_requested_json(requests: &[ReadRequest]) -> Vec<Value> {
    requests
        .iter()
        .take(10)
        .map(|request| {
            let reader: String = request
                .reader
                .chars()
                .filter(|c| !c.is_control())
                .take(64)
                .collect();
            let params = if request.params.to_string().len() <= 512 {
                request.params.clone()
            } else {
                json!({ "truncated": true })
            };
            json!({ "reader": reader, "params": params })
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
async fn write_copilot_audit(
    state: &AppState,
    principal: &TenantPrincipal,
    query_id: &str,
    request: &CopilotQueryRequest,
    sources: &[ExecutedSource],
    refused: &[RefusedRead],
    citations: &[String],
    refusal: Option<&str>,
    model: &str,
    elapsed_ms: u128,
    context_bytes: usize,
    relaunched: bool,
    refusal_reason: Option<&str>,
    readers_requested: &[Value],
    params_completed_from_context: bool,
) -> Result<(), ApiError> {
    let question: String = request.question.trim().chars().take(500).collect();
    let detail = json!({
        "route": request.context.route,
        "entity_type": request.context.entity_type,
        "entity_id": request.context.entity_id,
        "period": request.context.period,
        "selected_count": request.context.selected_ids.len(),
        "history_turns": request.history.len(),
        "readers": sources.iter().map(|source| json!({
            "reader": source.reader,
            "params": source.params,
            "row_count": source.row_count,
            "truncated": source.truncated,
        })).collect::<Vec<_>>(),
        "reads_refused": refused,
        "readers_requested": readers_requested,
        "relaunched": relaunched,
        "params_completed_from_context": params_completed_from_context,
        "refusal_reason": refusal_reason,
        "context_bytes": context_bytes,
        "citations": citations,
        "refusal": refusal,
        "model": model,
        "elapsed_ms": elapsed_ms,
        "question": question,
    });
    sqlx::query(
        "INSERT INTO audit_log (id, tenant_id, actor, action, entity, entity_id, detail_json, at) \
         VALUES ($1, $2, $3, 'COPILOT_QUERY', 'COPILOT', $4, $5, CAST(CURRENT_TIMESTAMP AS TEXT))",
    )
    .bind(Uuid::new_v4().to_string())
    .bind(&principal.tenant_id)
    .bind(&principal.actor_id)
    .bind(query_id)
    .bind(detail.to_string())
    .execute(&state.pool)
    .await?;
    Ok(())
}

/// Carte d'action résolue côté serveur (#222) : éligibilité,
/// lignes, motifs, seuils lus en base. `card` nulle = refus nommé
/// sans carte (tâche inconnue ou d'un autre dossier).
struct ResolvedAction {
    card: Option<Value>,
    refusal: Option<Value>,
    eligible: bool,
    blocking_codes: Vec<String>,
    policy_ids: Vec<String>,
}

/// Éligibilité d'une proposition (#222), règles existantes sans
/// les réécrire : approuver exige une tâche `OPEN` sur écriture
/// `PENDING_HITL` sans motif `BLOCKING` autre que la validation
/// humaine normale (ADR-001) ; un dossier `BLOCKED` n'est jamais
/// approuvable ni corrigeable (#105/#139) ; rejeter reste possible
/// sur toute tâche ouverte, bloquée comprise (motif exigé par la
/// route) ; corriger exige `OPEN`. La route HITL refuse toujours
/// de son côté : la carte n'assouplit rien.
fn action_eligibility(
    action: &str,
    status: &str,
    entry_status: Option<&str>,
    blocking_codes: &[String],
) -> Option<(&'static str, String)> {
    let hard_blocking: Vec<&String> = blocking_codes
        .iter()
        .filter(|code| code.as_str() != "HUMAN_VALIDATION_REQUIRED")
        .collect();
    match action {
        "approve_hitl_task" => {
            if status == "BLOCKED" {
                Some((
                    "copilot_action_ineligible",
                    format!(
                        "Dossier bloqué non approuvable{} : corrigez la source puis rejouez.",
                        if hard_blocking.is_empty() {
                            String::new()
                        } else {
                            format!(
                                " ({})",
                                hard_blocking
                                    .iter()
                                    .map(|code| code.as_str())
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            )
                        }
                    ),
                ))
            } else if status != "OPEN" || entry_status != Some("PENDING_HITL") {
                Some((
                    "copilot_action_ineligible",
                    "Tâche déjà résolue : elle ne peut plus être approuvée.".to_owned(),
                ))
            } else if !hard_blocking.is_empty() {
                Some((
                    "copilot_action_ineligible",
                    format!(
                        "Motif bloquant ({}) : approbation refusée.",
                        hard_blocking
                            .iter()
                            .map(|code| code.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                ))
            } else {
                None
            }
        }
        "correct_hitl_task" => {
            if status == "BLOCKED" {
                Some((
                    "copilot_action_ineligible",
                    "Dossier bloqué non corrigeable en l'état : corrigez la source puis rejouez."
                        .to_owned(),
                ))
            } else if status != "OPEN" || entry_status != Some("PENDING_HITL") {
                Some((
                    "copilot_action_ineligible",
                    "Tâche déjà résolue : elle ne peut plus être corrigée.".to_owned(),
                ))
            } else {
                None
            }
        }
        // reject_hitl_task : toute tâche ouverte, bloquée comprise.
        _ => {
            if status == "OPEN" || status == "BLOCKED" {
                None
            } else {
                Some((
                    "copilot_action_ineligible",
                    "Tâche déjà résolue : elle ne peut plus être rejetée.".to_owned(),
                ))
            }
        }
    }
}

/// Résout la proposition dans le dossier courant, en lecture
/// seule : tâche HITL ou dossier bloqué, lignes de l'écriture
/// proposée, motifs et `policy_id` persistés, tiers des lignes,
/// seuils du dossier. Aucune écriture comptable ici ; l'audit de
/// proposition est écrit par l'appelant, l'exécution par la route
/// HITL existante.
async fn resolve_action_proposal(
    state: &AppState,
    principal: &TenantPrincipal,
    proposal: &ActionProposal,
) -> Result<ResolvedAction, ApiError> {
    let tenant_id = &principal.tenant_id;
    let task_id = proposal.task_id.trim();
    let thresholds = sqlx::query(
        "SELECT hitl_amount_threshold_xof, hitl_confidence_threshold_bp \
         FROM tenants WHERE id = $1",
    )
    .bind(tenant_id)
    .fetch_optional(&state.pool)
    .await?;
    let thresholds_json = match &thresholds {
        Some(row) => json!({
            "amount_threshold_xof": row
                .try_get::<i64, _>("hitl_amount_threshold_xof")?
                .to_string(),
            "confidence_threshold_bp": row
                .try_get::<i32, _>("hitl_confidence_threshold_bp")?,
        }),
        None => json!({
            "amount_threshold_xof": "1000000",
            "confidence_threshold_bp": 8500,
        }),
    };
    let executable_scope =
        principal.scopes.contains(&ApiScope::Hitl) || principal.scopes.contains(&ApiScope::Admin);
    let execution_blocker = if executable_scope {
        Value::Null
    } else {
        json!({
            "code": "copilot_action_scope_missing",
            "message_fr": "Carte non exécutable : votre accès est en lecture seule (scope hitl absent). Le clic recevra le refus 403 de la route HITL.",
        })
    };

    // Tâche HITL du dossier courant.
    let task = sqlx::query(
        "SELECT t.id, t.entry_id, t.document_id, t.status, \
                e.status AS entry_status, e.description, e.entry_date \
         FROM hitl_tasks t \
         JOIN journal_entries e ON e.id = t.entry_id AND e.tenant_id = t.tenant_id \
         WHERE t.tenant_id = $1 AND t.id = $2",
    )
    .bind(tenant_id)
    .bind(task_id)
    .fetch_optional(&state.pool)
    .await?;
    if let Some(task) = task {
        let status: String = task.try_get("status")?;
        let entry_status: String = task.try_get("entry_status")?;
        let entry_id: String = task.try_get("entry_id")?;
        let line_rows = sqlx::query(
            "SELECT line_no, account_code, debit, credit, line_role, \
                    third_party_id, label, tax_rule_id \
             FROM journal_lines WHERE tenant_id = $1 AND entry_id = $2 \
             ORDER BY line_no",
        )
        .bind(tenant_id)
        .bind(&entry_id)
        .fetch_all(&state.pool)
        .await?;
        let mut lines = Vec::new();
        let mut third_party_id: Option<String> = None;
        for line in &line_rows {
            let line_third_party: Option<String> = line.try_get("third_party_id")?;
            if third_party_id.is_none() {
                third_party_id = line_third_party.clone();
            }
            lines.push(json!({
                "line_no": line.try_get::<i32, _>("line_no")?,
                "account_code": line.try_get::<String, _>("account_code")?,
                "debit": line.try_get::<i64, _>("debit")?.to_string(),
                "credit": line.try_get::<i64, _>("credit")?.to_string(),
                "line_role": line.try_get::<String, _>("line_role")?,
                "third_party_id": line_third_party,
                "label": line.try_get::<Option<String>, _>("label")?,
                "tax_rule_id": line.try_get::<Option<String>, _>("tax_rule_id")?,
            }));
        }
        let reason_rows = sqlx::query(
            "SELECT reason_code, severity, policy_id FROM hitl_reasons \
             WHERE tenant_id = $1 AND task_id = $2 ORDER BY id",
        )
        .bind(tenant_id)
        .bind(task_id)
        .fetch_all(&state.pool)
        .await?;
        let mut reasons = Vec::new();
        let mut blocking_codes = Vec::new();
        let mut policy_ids: Vec<String> = Vec::new();
        for reason in &reason_rows {
            let code: String = reason.try_get("reason_code")?;
            let severity: String = reason.try_get("severity")?;
            let policy_id: Option<String> = reason.try_get("policy_id")?;
            if severity == "BLOCKING" {
                blocking_codes.push(code.clone());
            }
            if let Some(policy) = &policy_id {
                if !policy_ids.contains(policy) {
                    policy_ids.push(policy.clone());
                }
            }
            reasons.push(json!({
                "reason_code": code,
                "severity": severity,
                "policy_id": policy_id,
            }));
        }
        let third_party = match &third_party_id {
            Some(id) => {
                let name: Option<String> = sqlx::query_scalar(
                    "SELECT name FROM third_parties WHERE tenant_id = $1 AND id = $2",
                )
                .bind(tenant_id)
                .bind(id)
                .fetch_optional(&state.pool)
                .await?;
                name.map(|name| json!({ "id": id, "name": name }))
            }
            None => None,
        };
        let ineligibility = action_eligibility(
            &proposal.action,
            &status,
            Some(&entry_status),
            &blocking_codes,
        );
        let eligible = ineligibility.is_none();
        let card = json!({
            "task_id": task_id,
            "action": proposal.action,
            "rationale": proposal.rationale,
            "eligible": eligible,
            "executable": eligible && executable_scope,
            "ineligibility": ineligibility.map(|(code, message)| json!({
                "code": code,
                "message_fr": message,
            })),
            "execution_blocker": execution_blocker,
            "task": {
                "status": status,
                "entry_id": entry_id,
                "description": task.try_get::<String, _>("description")?,
                "entry_date": task.try_get::<String, _>("entry_date")?,
                "document_id": task.try_get::<Option<String>, _>("document_id")?,
            },
            "third_party": third_party,
            "lines": lines,
            "reasons": reasons,
            "policy_ids": policy_ids,
            "thresholds": thresholds_json,
        });
        return Ok(ResolvedAction {
            card: Some(card),
            refusal: None,
            eligible,
            blocking_codes,
            policy_ids,
        });
    }

    // Dossier bloqué du dossier courant : jamais approuvable ni
    // corrigeable, rejet motivé possible par la route existante.
    let blocked = sqlx::query(
        "SELECT id, document_id, status, description, entry_date, refusals_json \
         FROM proposal_blocked_cases WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(task_id)
    .fetch_optional(&state.pool)
    .await?;
    if let Some(blocked) = blocked {
        let status: String = blocked.try_get("status")?;
        let refusals: Value = blocked
            .try_get::<String, _>("refusals_json")
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_else(|| json!([]));
        let mut reasons = Vec::new();
        let mut blocking_codes = Vec::new();
        if let Some(items) = refusals.as_array() {
            for refusal in items {
                if let Some(code) = refusal["code"].as_str() {
                    blocking_codes.push(code.to_owned());
                    reasons.push(json!({
                        "reason_code": code,
                        "severity": "BLOCKING",
                        "policy_id": Value::Null,
                    }));
                }
            }
        }
        let ineligibility = action_eligibility(&proposal.action, &status, None, &blocking_codes);
        let eligible = ineligibility.is_none();
        let card = json!({
            "task_id": task_id,
            "action": proposal.action,
            "rationale": proposal.rationale,
            "eligible": eligible,
            "executable": eligible && executable_scope,
            "ineligibility": ineligibility.map(|(code, message)| json!({
                "code": code,
                "message_fr": message,
            })),
            "execution_blocker": execution_blocker,
            "task": {
                "status": status,
                "entry_id": Value::Null,
                "description": blocked.try_get::<String, _>("description")?,
                "entry_date": blocked.try_get::<Option<String>, _>("entry_date")?,
                "document_id": blocked.try_get::<String, _>("document_id")?,
            },
            "third_party": Value::Null,
            "lines": [],
            "reasons": reasons,
            "policy_ids": [],
            "thresholds": thresholds_json,
        });
        return Ok(ResolvedAction {
            card: Some(card),
            refusal: None,
            eligible,
            blocking_codes,
            policy_ids: Vec::new(),
        });
    }

    // Inconnue dans ce dossier (autre dossier compris) : aucune
    // carte, refus nommé, rien de l'autre dossier ne fuit.
    Ok(ResolvedAction {
        card: None,
        refusal: Some(json!({
            "code": "copilot_action_unknown_task",
            "message_fr": "Tâche inconnue dans le dossier actif : aucune carte d'action.",
        })),
        eligible: false,
        blocking_codes: Vec::new(),
        policy_ids: Vec::new(),
    })
}

/// Audit de la proposition (#222) : une ligne par proposition,
/// sans montant recopié, sans secret. L'exécution est auditée par
/// la route HITL existante ; le lien se fait par acteur, tâche et
/// horodatage.
async fn write_action_proposal_audit(
    state: &AppState,
    principal: &TenantPrincipal,
    query_id: &str,
    proposal: &ActionProposal,
    resolved: &ResolvedAction,
) -> Result<(), ApiError> {
    let detail = json!({
        "task_id": proposal.task_id.trim(),
        "action": proposal.action,
        "eligible": resolved.eligible,
        "blocking_reason_codes": resolved.blocking_codes,
        "policy_ids": resolved.policy_ids,
        "card": resolved.card.is_some(),
    });
    sqlx::query(
        "INSERT INTO audit_log (id, tenant_id, actor, action, entity, entity_id, detail_json, at) \
         VALUES ($1, $2, $3, 'COPILOT_ACTION_PROPOSED', 'COPILOT_ACTION', $4, $5, \
                 CAST(CURRENT_TIMESTAMP AS TEXT))",
    )
    .bind(Uuid::new_v4().to_string())
    .bind(&principal.tenant_id)
    .bind(&principal.actor_id)
    .bind(query_id)
    .bind(detail.to_string())
    .execute(&state.pool)
    .await?;
    Ok(())
}

/// `POST /tenants/{tenant_id}/copilot/query` (scope `read`) :
/// tenant pris dans le principal, jamais dans le corps ; une
/// question ne bascule jamais de dossier.
pub(crate) async fn copilot_query(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(tenant_id): Path<String>,
    Json(request): Json<CopilotQueryRequest>,
) -> Result<Json<Value>, ApiError> {
    let started = Instant::now();
    let principal = authenticate(&headers, &state, ApiScope::Read).await?;
    if principal.tenant_id != tenant_id {
        return Err(named_error(
            StatusCode::FORBIDDEN,
            "copilot_tenant_mismatch",
        ));
    }
    eligibility(&principal)?;
    let config = state.copilot_config().clone();
    let Some(client) = config.client().filter(|_| config.enabled()) else {
        return Err(named_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "copilot_not_configured",
        ));
    };
    validate_context(&state, &tenant_id, &request).await?;
    let query_id = Uuid::new_v4().to_string();
    let model_name = client.model_name(GeminiModel::Flash).to_owned();
    let now = unix_timestamp()?;
    let Some(used_today) = reserve_quota(&state, &tenant_id, config.daily_limit(), now).await?
    else {
        // Plafond atteint : aucun appel modèle, compteur inchangé,
        // une ligne d'audit nomme le refus.
        write_copilot_audit(
            &state,
            &principal,
            &query_id,
            &request,
            &[],
            &[],
            &[],
            Some("copilot_daily_cap"),
            &model_name,
            started.elapsed().as_millis(),
            0,
            false,
            Some("copilot_daily_cap"),
            &[],
            false,
        )
        .await?;
        return Err(
            named_error(StatusCode::TOO_MANY_REQUESTS, "copilot_daily_cap").with_detail(json!({
                "code": "copilot_daily_cap",
                "quota": {
                    "used_today": config.daily_limit(),
                    "limit_today": config.daily_limit(),
                },
            })),
        );
    };
    let quota = json!({
        "used_today": used_today,
        "limit_today": config.daily_limit(),
    });
    let country: Option<String> =
        sqlx::query_scalar("SELECT country_code FROM tenants WHERE id = $1")
            .bind(&tenant_id)
            .fetch_optional(&state.pool)
            .await?;
    let country = country.unwrap_or_default();

    // Tour 1 : réponse directe sourcée par l'écran, ou lectures.
    let context_one = model_context(&request, &country, &[], &[], 1, None);
    let context_bytes_one = context_one.len();
    let first = match call_model(client.clone(), context_one).await {
        Ok(answer) => answer,
        Err(error) => {
            write_copilot_audit(
                &state,
                &principal,
                &query_id,
                &request,
                &[],
                &[],
                &[],
                Some("copilot_model_failed"),
                &model_name,
                started.elapsed().as_millis(),
                context_bytes_one,
                false,
                Some("copilot_model_failed"),
                &[],
                false,
            )
            .await?;
            return Err(error);
        }
    };
    let mut readers_requested = readers_requested_json(&first.next_reads);
    let requested = first.next_reads.len();
    // Complétion depuis la période de l'écran (#231) avant la
    // même validation : balance/etats sans bornes reçoivent le
    // mois de l'écran ; sans période, comportement #228.
    let (completed_reads, mut params_completed) =
        complete_reads(&first.next_reads, request.context.period.as_deref());
    let (accepted, mut refused) = validate_reads(&completed_reads);
    let accepted_count = accepted.len();
    let mut sources: Vec<ExecutedSource> = Vec::new();
    // Lectures acceptées exécutées d'abord (paramètres normalisés
    // #228) : un refus d'exécution `not_found` compte aussi dans
    // la relance sur lectures toutes refusées.
    for read in &accepted {
        let source_id = format!("src-{}", sources.len() + 1);
        match execute_reader(&state, &headers, &tenant_id, source_id, read).await {
            Ok(source) => sources.push(source),
            Err(refusal) => refused.push(refusal),
        }
    }
    // Relance unique, deux motifs exclusifs (#224, #228) :
    // - lecture forcée : le tour 1 cite une source non fournie
    //   (ou aucune) sans demander de lecture ;
    // - lectures toutes refusées : le tour 1 a demandé des
    //   lectures et aucune n'a produit de source, refus de
    //   validation (`invalid_params`, `unknown_reader`) ou
    //   `not_found` à l'exécution. Le modèle voit `reads_refused`
    //   (motif et paramètres) et corrige.
    // Dans les deux cas un seul second appel, même prompt système,
    // lectures validées exécutées puis réponse synthétisée par le
    // serveur : deux appels au plus, relance comprise, aucun
    // troisième appel ne compose. Une source au moins lue : tour
    // 2 normal. `reader_failed` seul : tour 2 normal, le modèle
    // voit le refus nommé.
    let forced_reason = if accepted_count == 0 {
        forced_reads_reason(&first, 1)
    } else {
        None
    };
    let refused_relaunch = sources.is_empty()
        && (needs_forced_reads_after_refusals(1, requested, accepted_count, refused.len())
            || (requested > 0 && refused.iter().any(|refusal| refusal.reason == "not_found")));
    let relaunch_reason = forced_reason.or(if refused_relaunch {
        Some("reads_refused_before_reads")
    } else {
        None
    });
    let relaunched =
        relaunch_reason.is_some() && (needs_forced_reads(&first, 1) || refused_relaunch);
    let (final_answer, context_bytes) = if relaunched {
        let instruction = relaunch_instruction(
            if forced_reason.is_some() {
                FORCED_READS_INSTRUCTION
            } else {
                REFUSED_READS_INSTRUCTION
            },
            request.context.period.as_deref(),
        );
        let context_forced =
            model_context(&request, &country, &[], &refused, 1, Some(&instruction));
        let context_bytes = context_forced.len();
        let second = match call_model(client.clone(), context_forced).await {
            Ok(answer) => answer,
            Err(error) => {
                write_copilot_audit(
                    &state,
                    &principal,
                    &query_id,
                    &request,
                    &sources,
                    &refused,
                    &[],
                    Some("copilot_model_failed"),
                    &model_name,
                    started.elapsed().as_millis(),
                    context_bytes,
                    true,
                    relaunch_reason,
                    &readers_requested,
                    params_completed,
                )
                .await?;
                return Err(error);
            }
        };
        readers_requested.extend(readers_requested_json(&second.next_reads));
        let (completed_second, completed_second_any) =
            complete_reads(&second.next_reads, request.context.period.as_deref());
        params_completed = params_completed || completed_second_any;
        let (accepted, refused_second) = validate_reads(&completed_second);
        refused.extend(refused_second);
        if accepted.is_empty() {
            // Relance sans lecture exploitable : la réponse du
            // modèle repasse par la validation finale inchangée —
            // citation inconnue ou aucune : COPILOT_UNCITED,
            // insuffisant déclaré : COPILOT_INSUFFICIENT_DATA.
            (second, context_bytes)
        } else {
            for read in &accepted {
                let source_id = format!("src-{}", sources.len() + 1);
                match execute_reader(&state, &headers, &tenant_id, source_id, read).await {
                    Ok(source) => sources.push(source),
                    Err(refusal) => refused.push(refusal),
                }
            }
            let payloads: Vec<SourcePayload> = sources
                .iter()
                .map(|source| SourcePayload {
                    source_id: source.source_id.clone(),
                    reader: source.reader.clone(),
                    payload: source.payload.clone(),
                })
                .collect();
            (synthesized_answer(&payloads), context_bytes)
        }
    } else if accepted_count > 0 {
        // Tour 2, le dernier : réponse finale, aucune boucle.
        let context_two = model_context(&request, &country, &sources, &refused, 2, None);
        let context_bytes = context_two.len();
        match call_model(client.clone(), context_two).await {
            Ok(answer) => (answer, context_bytes),
            Err(error) => {
                write_copilot_audit(
                    &state,
                    &principal,
                    &query_id,
                    &request,
                    &sources,
                    &refused,
                    &[],
                    Some("copilot_model_failed"),
                    &model_name,
                    started.elapsed().as_millis(),
                    context_bytes,
                    false,
                    Some("copilot_model_failed"),
                    &readers_requested,
                    params_completed,
                )
                .await?;
                return Err(error);
            }
        }
    } else {
        (first, context_bytes_one)
    };

    // La source écran est connue mais ne porte aucun montant :
    // elle source une réponse directe sur le contexte, jamais une
    // figure. Elle n'est pas un lecteur demandable.
    let mut payloads: Vec<SourcePayload> = sources
        .iter()
        .map(|source| SourcePayload {
            source_id: source.source_id.clone(),
            reader: source.reader.clone(),
            payload: source.payload.clone(),
        })
        .collect();
    payloads.push(SourcePayload {
        source_id: "screen".to_owned(),
        reader: "screen".to_owned(),
        payload: json!({ "route": request.context.route }),
    });
    let validated = validate_final_answer(&final_answer, &payloads);
    let elapsed_ms = started.elapsed().as_millis();
    let source_summaries: Vec<Value> = sources.iter().map(ExecutedSource::summary).collect();
    match validated {
        ValidatedAnswer::Answer {
            answer_markdown,
            figures,
            citations,
            unverified_citations,
            unverified_figures,
            action_proposal,
        } => {
            let citation_ids: Vec<String> = citations.iter().map(|c| c.source_id.clone()).collect();
            // Proposition d'action (#222) : résolution et
            // éligibilité côté serveur, audit dédié, aucune
            // écriture comptable depuis cette route.
            let (action_card, action_refusal) = match &action_proposal {
                Some(proposal) => {
                    let resolved = resolve_action_proposal(&state, &principal, proposal).await?;
                    write_action_proposal_audit(&state, &principal, &query_id, proposal, &resolved)
                        .await?;
                    (resolved.card, resolved.refusal)
                }
                None => (None, None),
            };
            write_copilot_audit(
                &state,
                &principal,
                &query_id,
                &request,
                &sources,
                &refused,
                &citation_ids,
                None,
                &model_name,
                elapsed_ms,
                context_bytes,
                relaunched,
                relaunch_reason,
                &readers_requested,
                params_completed,
            )
            .await?;
            let citations_json: Vec<Value> = citations
                .iter()
                .map(|citation| {
                    let (reader, route) = if citation.source_id == "screen" {
                        ("screen".to_owned(), request.context.route.clone())
                    } else {
                        sources
                            .iter()
                            .find(|source| source.source_id == citation.source_id)
                            .map(|source| (source.reader.clone(), source.route.clone()))
                            .unwrap_or_default()
                    };
                    json!({
                        "source_id": citation.source_id,
                        "label": citation.label,
                        "reader": reader,
                        "route": route,
                    })
                })
                .collect();
            Ok(Json(json!({
                "query_id": query_id,
                "answer": {
                    "answer_markdown": answer_markdown,
                    "figures": figures,
                    "citations": citations_json,
                    "unverified_citations": unverified_citations,
                    "unverified_figures": unverified_figures,
                    "action_proposal": action_card,
                    "action_refusal": action_refusal,
                },
                "refusal": Value::Null,
                "sources": source_summaries,
                "reads_refused": refused,
                "relaunched": relaunched,
                "model": model_name,
                "elapsed_ms": elapsed_ms,
                "quota": quota,
            })))
        }
        ValidatedAnswer::Refusal { reason } => {
            write_copilot_audit(
                &state,
                &principal,
                &query_id,
                &request,
                &sources,
                &refused,
                &[],
                Some(reason),
                &model_name,
                elapsed_ms,
                context_bytes,
                relaunched,
                relaunch_reason.or(Some(reason)),
                &readers_requested,
                params_completed,
            )
            .await?;
            let suggested_route = sources
                .first()
                .map(|source| source.route.clone())
                .unwrap_or_else(|| request.context.route.clone());
            Ok(Json(json!({
                "query_id": query_id,
                "answer": Value::Null,
                "refusal": {
                    "reason": reason,
                    "message_fr": refusal_message(reason),
                    "suggested_route": suggested_route,
                },
                "sources": source_summaries,
                "reads_refused": refused,
                "relaunched": relaunched,
                "model": model_name,
                "elapsed_ms": elapsed_ms,
                "quota": quota,
            })))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_parse_strict() {
        let get = |pairs: &[(&str, &str)]| {
            let pairs: Vec<(String, String)> = pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect();
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(key, _)| key == name)
                    .map(|(_, value)| value.clone())
            }
        };
        let disabled = parse_copilot_config(get(&[])).expect("défaut fermé");
        assert!(!disabled.enabled());
        assert_eq!(disabled.daily_limit(), 100);
        assert!(!disabled.is_configured());
        assert!(parse_copilot_config(get(&[("OHADA_COPILOT_ENABLED", "oui")])).is_err());
        assert!(parse_copilot_config(get(&[("OHADA_COPILOT_DAILY_QUESTIONS", "abc")])).is_err());
        assert!(parse_copilot_config(get(&[("OHADA_COPILOT_DAILY_QUESTIONS", "0")])).is_err());
        assert!(parse_copilot_config(get(&[("OHADA_COPILOT_DAILY_QUESTIONS", "-5")])).is_err());
        let capped = parse_copilot_config(get(&[
            ("OHADA_COPILOT_ENABLED", "false"),
            ("OHADA_COPILOT_DAILY_QUESTIONS", "7"),
        ]))
        .expect("plafond explicite");
        assert_eq!(capped.daily_limit(), 7);
    }

    #[test]
    fn quota_key_is_per_tenant_and_utc_day() {
        // 2026-12-30T02:29:42Z et le lendemain UTC.
        assert_eq!(utc_day(1_798_597_782), "2026-12-30");
        assert_eq!(utc_day(1_798_597_782 + 86_400), "2026-12-31");
        assert_eq!(utc_day(0), "1970-01-01");
        assert_eq!(
            quota_key("tenant-a", 1_798_597_782),
            "copilot-day:tenant-a:2026-12-30"
        );
        assert_ne!(
            quota_key("tenant-a", 1_798_597_782),
            quota_key("tenant-b", 1_798_597_782)
        );
    }

    #[test]
    fn month_bounds_real() {
        assert_eq!(
            month_bounds("2026-02"),
            ("2026-02-01".to_owned(), "2026-02-28".to_owned())
        );
        assert_eq!(month_bounds("2024-02").1, "2024-02-29");
        assert_eq!(month_bounds("2026-12").1, "2026-12-31");
    }

    #[test]
    fn shrink_and_cap_are_never_silent() {
        let mut payload = json!({
            "rows": (0..100).map(|i| json!({"label": "x".repeat(200), "amount_xof": i.to_string()})).collect::<Vec<_>>()
        });
        assert!(cap_rows(&mut payload, MAX_ROWS_PER_READER));
        assert_eq!(payload["rows"].as_array().map(Vec::len), Some(50));
        assert!(shrink_to_budget(&mut payload, 1024));
        assert!(payload.to_string().len() <= 1024);
        let mut small = json!({"rows": [1, 2]});
        assert!(!cap_rows(&mut small, MAX_ROWS_PER_READER));
        assert!(!shrink_to_budget(&mut small, 1024));
    }

    // --- Bout en bout sur état persisté, client Gemini simulé ---

    use crate::{connect_database, router, run_migrations, seed_accounts, TenantCredential};
    use ai_pipeline::PipelineError;
    use axum::body::{to_bytes, Body};
    use axum::http::Request;
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;
    use tower::ServiceExt;

    struct FakeGemini {
        queue: Mutex<VecDeque<Result<String, PipelineError>>>,
        calls: AtomicUsize,
        prompts: Mutex<Vec<String>>,
    }

    impl FakeGemini {
        fn scripted(answers: Vec<Result<String, PipelineError>>) -> Arc<Self> {
            Arc::new(Self {
                queue: Mutex::new(answers.into()),
                calls: AtomicUsize::new(0),
                prompts: Mutex::new(Vec::new()),
            })
        }
        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    impl GeminiClient for FakeGemini {
        fn extract(&self, request: GeminiRequest<'_>) -> Result<String, PipelineError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.prompts
                .lock()
                .expect("prompts")
                .push(request.user_prompt.clone());
            assert_eq!(request.model, GeminiModel::Flash);
            assert!(request.pages.is_empty());
            self.queue
                .lock()
                .expect("queue")
                .pop_front()
                .unwrap_or(Err(PipelineError::GeminiClient))
        }
        fn model_name(&self, _model: GeminiModel) -> &str {
            "gemini-fictif-test"
        }
    }

    fn model_json(value: Value) -> Result<String, PipelineError> {
        Ok(value.to_string())
    }

    struct TestApp {
        app: axum::Router,
        pool: sqlx::AnyPool,
        db_path: std::path::PathBuf,
        state: AppState,
    }

    async fn test_app(fake: Arc<FakeGemini>, daily_limit: i64) -> TestApp {
        let db_path =
            std::env::temp_dir().join(format!("ohada-copilot221-{}.db", Uuid::new_v4().simple()));
        let url = format!("sqlite:{}", db_path.display());
        run_migrations(&url).await.expect("migrations");
        let pool = connect_database(&url).await.expect("pool");
        seed_accounts(&pool).await.expect("seed accounts");
        let state = AppState::new(pool.clone(), vec![7u8; 32])
            .expect("state")
            .with_copilot_config(CopilotConfig::new(true, daily_limit, Some(fake)));
        state
            .bootstrap_tokens(vec![
                TenantCredential {
                    tenant_id: "tenant-a".to_owned(),
                    actor_id: "reader-a".to_owned(),
                    token: "token-a".to_owned(),
                    scopes: vec![ApiScope::Read],
                    country_code: Some(core_accounting::CountryCode::Tg),
                },
                TenantCredential {
                    tenant_id: "tenant-a".to_owned(),
                    actor_id: "hitl-a".to_owned(),
                    token: "token-hitl-a".to_owned(),
                    scopes: vec![ApiScope::Read, ApiScope::Hitl],
                    country_code: Some(core_accounting::CountryCode::Tg),
                },
                TenantCredential {
                    tenant_id: "tenant-b".to_owned(),
                    actor_id: "reader-b".to_owned(),
                    token: "token-b".to_owned(),
                    scopes: vec![ApiScope::Read],
                    country_code: Some(core_accounting::CountryCode::Tg),
                },
            ])
            .await
            .expect("bootstrap");
        // Dossier fictif : une vente POSTED (TVA collectée 9 000),
        // une proposition PENDING_HITL + tâche, un tiers, un exercice.
        sqlx::raw_sql(
            "INSERT INTO journal_codes (tenant_id, code, label, kind) VALUES
               ('tenant-a', 'VE', 'Ventes', 'SALES'),
               ('tenant-a', 'HA', 'Achats', 'PURCHASES'),
               ('tenant-b', 'VE', 'Ventes', 'SALES');
             INSERT INTO third_parties (id, tenant_id, kind, name, tax_id, is_resident, created_at)
             VALUES ('tp-1', 'tenant-a', 'CUSTOMER', 'Client Fictif', NULL, 1, 'now');
             INSERT INTO fiscal_years (id, tenant_id, label, start_date, end_date, status, created_at)
             VALUES ('fy-2026', 'tenant-a', 'Exercice 2026', '2026-01-01', '2026-12-31', 'OPEN', 'now');
             INSERT INTO journal_entries
               (id, tenant_id, journal_code, entry_date, description, status, created_at)
             VALUES ('sale-1', 'tenant-a', 'VE', '2026-12-05', 'vente fictive', 'PENDING_HITL', 'now'),
                    ('pending-1', 'tenant-a', 'HA', '2026-12-06', 'achat en attente', 'PENDING_HITL', 'now'),
                    ('other-1', 'tenant-b', 'VE', '2026-12-05', 'vente autre dossier', 'PENDING_HITL', 'now');
             INSERT INTO journal_lines
               (id, entry_id, line_no, account_code, debit, credit, line_role, tenant_id, third_party_id)
             VALUES ('sale-1-a', 'sale-1', 1, '411', 59000, 0, 'THIRD_PARTY', 'tenant-a', 'tp-1'),
                    ('sale-1-b', 'sale-1', 2, '702', 0, 50000, 'PRINCIPAL', 'tenant-a', NULL),
                    ('sale-1-c', 'sale-1', 3, '4431', 0, 9000, 'VAT_OUTPUT', 'tenant-a', NULL),
                    ('pending-1-a', 'pending-1', 1, '602', 10000, 0, 'PRINCIPAL', 'tenant-a', NULL),
                    ('pending-1-b', 'pending-1', 2, '401', 0, 10000, 'THIRD_PARTY', 'tenant-a', NULL),
                    ('other-1-a', 'other-1', 1, '411', 999000, 0, 'THIRD_PARTY', 'tenant-b', NULL),
                    ('other-1-b', 'other-1', 2, '702', 0, 999000, 'PRINCIPAL', 'tenant-b', NULL);
             UPDATE journal_entries SET status = 'POSTED', posted_at = '2026-12-05'
             WHERE id IN ('sale-1', 'other-1');
             INSERT INTO hitl_tasks (id, tenant_id, entry_id, status, created_at)
             VALUES ('task-1', 'tenant-a', 'pending-1', 'OPEN', 'now');",
        )
        .execute(&pool)
        .await
        .expect("seed dossier");
        TestApp {
            app: router(state.clone()),
            pool,
            db_path,
            state,
        }
    }

    async fn post_query(
        app: &axum::Router,
        token: &str,
        tenant: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/tenants/{tenant}/copilot/query"))
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .expect("request"),
            )
            .await
            .expect("response");
        let status = response.status();
        let bytes = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body");
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    fn question_body() -> Value {
        json!({
            "question": "Quel est le total débit de la balance de décembre ?",
            "history": [],
            "context": {"route": "/etats/bilan"}
        })
    }

    async fn audit_rows(pool: &sqlx::AnyPool) -> Vec<(String, String)> {
        sqlx::query(
            "SELECT entity_id, detail_json FROM audit_log WHERE action = 'COPILOT_QUERY' ORDER BY rowid",
        )
        .fetch_all(pool)
        .await
        .expect("audit")
        .iter()
        .map(|row| {
            (
                row.try_get::<String, _>("entity_id").expect("entity"),
                row.try_get::<String, _>("detail_json").expect("detail"),
            )
        })
        .collect()
    }

    #[tokio::test]
    async fn sourced_answer_two_calls_audit_and_quota() {
        let fake = FakeGemini::scripted(vec![
            model_json(json!({
                "answer_markdown": "",
                "figures": [],
                "citations": [],
                "next_reads": [
                    {"reader": "balance", "params": {"from": "2026-12-01", "to": "2026-12-31"}},
                    {"reader": "sql", "params": {"query": "SELECT 1"}}
                ],
                "insufficient_data": false
            })),
            model_json(json!({
                "answer_markdown": "Le total débit de décembre est dans les figures.",
                "figures": [{"label": "Total débit", "value_xof": "59000", "source_id": "src-1"}],
                "citations": [{"source_id": "src-1", "label": "Balance générale"}],
                "next_reads": [],
                "insufficient_data": false
            })),
        ]);
        let test = test_app(fake.clone(), 100).await;
        let (status, body) = post_query(&test.app, "token-a", "tenant-a", question_body()).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(fake.calls(), 2, "deux appels au plus");
        assert_eq!(body["answer"]["figures"][0]["value_xof"], "59000");
        assert_eq!(body["answer"]["citations"][0]["reader"], "balance");
        assert_eq!(body["sources"][0]["reader"], "balance");
        assert_eq!(body["reads_refused"][0]["reason"], "unknown_reader");
        assert_eq!(body["model"], "gemini-fictif-test");
        assert_eq!(body["quota"]["used_today"], 1);
        assert_eq!(body["quota"]["limit_today"], 100);
        assert!(body["refusal"].is_null());
        assert_eq!(body["relaunched"], false);
        // Le contexte du tour 2 porte la source, borné à 32 Ko, et
        // jamais le montant de l'autre dossier.
        {
            let prompts = fake.prompts.lock().expect("prompts");
            assert!(prompts[1].len() <= MAX_CONTEXT_BYTES);
            assert!(prompts[1].contains("59000"));
            assert!(!prompts[1].contains("999000"), "isolation tenant");
        }
        // Exactement une ligne d'audit, sans contexte complet ni secret.
        let audits = audit_rows(&test.pool).await;
        assert_eq!(audits.len(), 1);
        assert_eq!(audits[0].0, body["query_id"].as_str().expect("query id"));
        assert!(audits[0].1.contains("\"balance\""));
        assert!(
            audits[0].1.contains("\"relaunched\":false"),
            "{}",
            audits[0].1
        );
        assert!(audits[0].1.contains("\"readers_requested\""));
        assert!(audits[0].1.contains("\"refusal_reason\":null"));
        assert!(!audits[0].1.contains("token-a"));
        let _ = std::fs::remove_file(&test.db_path);
    }

    #[tokio::test]
    async fn direct_screen_answer_one_call() {
        let fake = FakeGemini::scripted(vec![model_json(json!({
            "answer_markdown": "Vous êtes sur l'écran du bilan.",
            "figures": [],
            "citations": [{"source_id": "screen", "label": "Écran courant"}],
            "next_reads": [],
            "insufficient_data": false
        }))]);
        let test = test_app(fake.clone(), 100).await;
        let (status, body) = post_query(&test.app, "token-a", "tenant-a", question_body()).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(fake.calls(), 1);
        assert_eq!(body["answer"]["citations"][0]["route"], "/etats/bilan");
        let _ = std::fs::remove_file(&test.db_path);
    }

    #[tokio::test]
    async fn refusals_uncited_and_amount_unverified() {
        // #224 : sans citation au tour 1, une relance forcée ; si
        // elle ne lit toujours pas, refus nommé inchangé. Le
        // montant libre sourcé écran reste refusé sans relance.
        let fake = FakeGemini::scripted(vec![
            model_json(json!({
                "answer_markdown": "Réponse sans source.",
                "figures": [], "citations": [], "next_reads": [],
                "insufficient_data": false
            })),
            model_json(json!({
                "answer_markdown": "Toujours sans source.",
                "figures": [], "citations": [], "next_reads": [],
                "insufficient_data": false
            })),
            model_json(json!({
                "answer_markdown": "Le solde est de 123 456 XOF.",
                "figures": [],
                "citations": [{"source_id": "screen", "label": "Écran"}],
                "next_reads": [], "insufficient_data": false
            })),
        ]);
        let test = test_app(fake.clone(), 100).await;
        let (_, body) = post_query(&test.app, "token-a", "tenant-a", question_body()).await;
        assert_eq!(body["refusal"]["reason"], "COPILOT_UNCITED", "{body}");
        assert_eq!(body["refusal"]["suggested_route"], "/etats/bilan");
        assert_eq!(body["relaunched"], true);
        assert_eq!(fake.calls(), 2, "relance comprise, deux appels au plus");
        let (_, body) = post_query(&test.app, "token-a", "tenant-a", question_body()).await;
        assert_eq!(
            body["refusal"]["reason"], "COPILOT_AMOUNT_UNVERIFIED",
            "{body}"
        );
        assert_eq!(body["relaunched"], false);
        assert_eq!(fake.calls(), 3);
        let audits = audit_rows(&test.pool).await;
        assert_eq!(audits.len(), 2);
        assert!(
            audits[0].1.contains("\"relaunched\":true"),
            "{}",
            audits[0].1
        );
        assert!(audits[0].1.contains("uncited_before_reads"));
        let _ = std::fs::remove_file(&test.db_path);
    }

    #[tokio::test]
    async fn forced_relaunch_balance_sourced_two_calls_two_demo_questions() {
        // #224 (a) + acceptation simulée : deux questions balance
        // dont le tour 1 cite src-1/none sans lire ; la relance
        // demande balance, le serveur exécute et synthétise la
        // réponse sourcée. Deux appels par question, jamais trois.
        let bad_turn_one = |citation: bool| {
            model_json(json!({
                "answer_markdown": "Le total débit est dans les figures.",
                "figures": [{"label": "Total débit", "value_xof": "59000", "source_id": "src-1"}],
                "citations": if citation {
                    json!([{"source_id": "src-1", "label": "Balance générale"}])
                } else {
                    json!([])
                },
                "next_reads": [], "insufficient_data": false
            }))
        };
        let forced_reads = || {
            model_json(json!({
                "answer_markdown": "",
                "figures": [], "citations": [],
                "next_reads": [
                    {"reader": "balance", "params": {"from": "2026-12-01", "to": "2026-12-31"}},
                    {"reader": "sql", "params": {"query": "SELECT 1"}}
                ],
                "insufficient_data": false
            }))
        };
        let fake = FakeGemini::scripted(vec![
            bad_turn_one(true),
            forced_reads(),
            bad_turn_one(false),
            forced_reads(),
        ]);
        let test = test_app(fake.clone(), 100).await;
        for expected_calls in [2, 4] {
            let (status, body) =
                post_query(&test.app, "token-a", "tenant-a", question_body()).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(fake.calls(), expected_calls, "deux appels par question");
            assert_eq!(body["relaunched"], true);
            assert!(body["refusal"].is_null(), "{body}");
            assert_eq!(body["answer"]["citations"][0]["source_id"], "src-1");
            assert_eq!(body["answer"]["citations"][0]["reader"], "balance");
            assert_eq!(body["answer"]["citations"][0]["route"], "/etats");
            let figures = body["answer"]["figures"].as_array().expect("figures");
            assert!(
                figures.iter().any(|figure| {
                    figure["label"] == "Total débit de la période"
                        && figure["value_xof"] == "59000"
                        && figure["source_id"] == "src-1"
                }),
                "{body}"
            );
            assert_eq!(body["sources"][0]["reader"], "balance");
            assert_eq!(body["reads_refused"][0]["reader"], "sql");
            assert_eq!(body["reads_refused"][0]["reason"], "unknown_reader");
        }
        {
            let prompts = fake.prompts.lock().expect("prompts");
            assert!(prompts[1].contains("RELANCE LECTURE OBLIGATOIRE"));
            assert!(prompts[1].len() <= MAX_CONTEXT_BYTES);
            assert!(!prompts[1].contains("999000"), "isolation tenant");
        }
        let audits = audit_rows(&test.pool).await;
        assert_eq!(audits.len(), 2);
        assert!(
            audits[0].1.contains("\"relaunched\":true"),
            "{}",
            audits[0].1
        );
        assert!(audits[0].1.contains("unknown_source_before_reads"));
        assert!(audits[0].1.contains("\"readers_requested\""));
        assert!(audits[0].1.contains("\"reads_refused\""));
        assert!(!audits[0].1.contains("token-a"));
        let _ = std::fs::remove_file(&test.db_path);
    }

    #[tokio::test]
    async fn forced_relaunch_failure_named_refusal_and_inverted_dates_visible() {
        // #224 (c) relance qui cite encore src-1 : refus nommé,
        // garde inchangé. #228 (d) dates inversées au tour 1 :
        // relance de correction ; encore inversées, refus nommé,
        // deux appels, refus et paramètres visibles.
        let fake = FakeGemini::scripted(vec![
            model_json(json!({
                "answer_markdown": "Voir figures.",
                "figures": [],
                "citations": [{"source_id": "src-1", "label": "Balance"}],
                "next_reads": [], "insufficient_data": false
            })),
            model_json(json!({
                "answer_markdown": "Voir figures.",
                "figures": [],
                "citations": [{"source_id": "src-1", "label": "Balance"}],
                "next_reads": [], "insufficient_data": false
            })),
            model_json(json!({
                "answer_markdown": "",
                "figures": [], "citations": [],
                "next_reads": [
                    {"reader": "balance", "params": {"from": "2026-12-31", "to": "2026-12-01"}}
                ],
                "insufficient_data": false
            })),
            model_json(json!({
                "answer_markdown": "",
                "figures": [], "citations": [],
                "next_reads": [
                    {"reader": "balance", "params": {"from": "2026-12-31", "to": "2026-12-01"}}
                ],
                "insufficient_data": false
            })),
        ]);
        let test = test_app(fake.clone(), 100).await;
        let (_, body) = post_query(&test.app, "token-a", "tenant-a", question_body()).await;
        assert_eq!(body["refusal"]["reason"], "COPILOT_UNCITED", "{body}");
        assert_eq!(body["relaunched"], true);
        assert_eq!(fake.calls(), 2);
        let (_, body) = post_query(&test.app, "token-a", "tenant-a", question_body()).await;
        assert_eq!(body["relaunched"], true, "{body}");
        assert_eq!(
            fake.calls(),
            4,
            "relance comprise, deux appels par question"
        );
        assert_eq!(body["sources"].as_array().map(Vec::len), Some(0));
        assert_eq!(body["reads_refused"].as_array().map(Vec::len), Some(2));
        assert_eq!(body["reads_refused"][0]["reader"], "balance");
        assert_eq!(body["reads_refused"][0]["reason"], "invalid_params");
        assert_eq!(
            body["reads_refused"][0]["params"],
            json!({"from": "2026-12-31", "to": "2026-12-01"})
        );
        assert_eq!(body["refusal"]["reason"], "COPILOT_UNCITED", "{body}");
        let audits = audit_rows(&test.pool).await;
        assert_eq!(audits.len(), 2);
        assert!(
            audits[0].1.contains("\"relaunched\":true"),
            "{}",
            audits[0].1
        );
        assert!(audits[1].1.contains("invalid_params"), "{}", audits[1].1);
        assert!(
            audits[1].1.contains("\"relaunched\":true"),
            "{}",
            audits[1].1
        );
        assert!(
            audits[1].1.contains("reads_refused_before_reads"),
            "{}",
            audits[1].1
        );
        assert!(audits[1].1.contains("\"readers_requested\""));
        let _ = std::fs::remove_file(&test.db_path);
    }

    #[tokio::test]
    async fn refused_reads_relaunch_and_period_normalization() {
        // #228 (a) `period: "2026-12"` est normalisée dès le
        // tour 1 : lecture exécutée, tour 2 final sourcé, deux
        // appels, aucune relance nécessaire.
        // (b) paramètres ininterprétables (`period` en texte,
        // `account_code` sur balance — le cas compte 401 préprod) :
        // relance unique avec `reads_refused` (motif + paramètres)
        // dans le contexte, paramètres corrigés, réponse
        // synthétisée sourcée, deux appels.
        // (c) lecteur inconnu seul, puis (d) `not_found` à
        // l'exécution : même relance de correction.
        let reads = |next_reads: Value| {
            model_json(json!({
                "answer_markdown": "",
                "figures": [], "citations": [],
                "next_reads": next_reads,
                "insufficient_data": false
            }))
        };
        let fake = FakeGemini::scripted(vec![
            reads(json!([{"reader": "balance", "params": {"period": "2026-12"}}])),
            model_json(json!({
                "answer_markdown": "Le total débit de décembre est dans les figures.",
                "figures": [{"label": "Total débit", "value_xof": "59000", "source_id": "src-1"}],
                "citations": [{"source_id": "src-1", "label": "Balance générale"}],
                "next_reads": [], "insufficient_data": false
            })),
            reads(json!([{
                "reader": "balance",
                "params": {"period": "décembre 2026", "account_code": "401"}
            }])),
            reads(json!([{
                "reader": "balance",
                "params": {"from": "2026-12-01", "to": "2026-12-31"}
            }])),
            reads(json!([{"reader": "sql", "params": {"query": "SELECT 1"}}])),
            reads(json!([{"reader": "balance", "params": {"from": "01/12/2026"}}])),
            reads(json!([{"reader": "tiers", "params": {"third_party_id": "inconnu"}}])),
            reads(json!([{"reader": "tiers", "params": {"third_party_id": "tp-1"}}])),
        ]);
        let test = test_app(fake.clone(), 100).await;

        // (a) Normalisation tour 1.
        let (status, body) = post_query(&test.app, "token-a", "tenant-a", question_body()).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(fake.calls(), 2, "deux appels, relance comprise");
        assert_eq!(body["relaunched"], false, "{body}");
        assert!(body["refusal"].is_null(), "{body}");
        assert_eq!(body["answer"]["figures"][0]["value_xof"], "59000");
        assert_eq!(
            body["sources"][0]["params"],
            json!({"from": "2026-12-01", "to": "2026-12-31"}),
            "paramètres normalisés exécutés et audités"
        );
        assert_eq!(body["reads_refused"].as_array().map(Vec::len), Some(0));

        // (b) Relance correction de paramètres.
        let (status, body) = post_query(&test.app, "token-a", "tenant-a", question_body()).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(fake.calls(), 4, "relance comprise, jamais trois appels");
        assert_eq!(body["relaunched"], true, "{body}");
        assert!(body["refusal"].is_null(), "{body}");
        assert_eq!(body["answer"]["citations"][0]["reader"], "balance");
        assert!(
            body["answer"]["figures"]
                .as_array()
                .is_some_and(|figures| figures.iter().any(|figure| {
                    figure["label"] == "Total débit de la période" && figure["value_xof"] == "59000"
                })),
            "{body}"
        );
        assert_eq!(body["reads_refused"][0]["reader"], "balance");
        assert_eq!(body["reads_refused"][0]["reason"], "invalid_params");
        assert_eq!(
            body["reads_refused"][0]["params"],
            json!({"account_code": "401", "period": "décembre 2026"}),
            "paramètres demandés visibles dans la réponse"
        );
        {
            let prompts = fake.prompts.lock().expect("prompts");
            assert!(
                prompts[3].contains("RELANCE CORRECTION DE PARAMÈTRES"),
                "{}",
                prompts[3]
            );
            assert!(prompts[3].contains("décembre 2026"));
            assert!(prompts[3].contains("account_code"));
            assert!(prompts[3].len() <= MAX_CONTEXT_BYTES);
            assert!(!prompts[3].contains("999000"), "isolation tenant");
        }

        // (c) Lecteur inconnu seul : relance, `from` seul en
        // JJ/MM/AAAA normalisé en mois complet.
        let (_, body) = post_query(&test.app, "token-a", "tenant-a", question_body()).await;
        assert_eq!(fake.calls(), 6);
        assert_eq!(body["relaunched"], true, "{body}");
        assert!(body["refusal"].is_null(), "{body}");
        assert_eq!(body["reads_refused"][0]["reason"], "unknown_reader");
        assert_eq!(
            body["reads_refused"][0]["params"],
            json!({"query": "SELECT 1"})
        );
        assert_eq!(
            body["sources"][0]["params"],
            json!({"from": "2026-12-01", "to": "2026-12-31"})
        );

        // (d) `not_found` à l'exécution : relance de correction.
        let (_, body) = post_query(&test.app, "token-a", "tenant-a", question_body()).await;
        assert_eq!(fake.calls(), 8);
        assert_eq!(body["relaunched"], true, "{body}");
        assert!(body["refusal"].is_null(), "{body}");
        assert_eq!(body["reads_refused"][0]["reason"], "not_found");
        assert_eq!(
            body["reads_refused"][0]["params"],
            json!({"third_party_id": "inconnu"})
        );
        assert_eq!(body["sources"][0]["reader"], "tiers");
        assert_eq!(body["quota"]["used_today"], 4, "un compteur par question");

        // Audit : une ligne par question, `reads_refused` enrichi
        // des paramètres, `relaunched` inchangé dans sa forme.
        let audits = audit_rows(&test.pool).await;
        assert_eq!(audits.len(), 4);
        assert!(
            audits[0].1.contains("\"relaunched\":false"),
            "{}",
            audits[0].1
        );
        assert!(
            audits[1].1.contains("\"relaunched\":true"),
            "{}",
            audits[1].1
        );
        assert!(
            audits[1].1.contains("reads_refused_before_reads"),
            "{}",
            audits[1].1
        );
        assert!(audits[1].1.contains("décembre 2026"), "{}", audits[1].1);
        assert!(audits[1].1.contains("account_code"), "{}", audits[1].1);
        assert!(!audits[1].1.contains("token-a"));
        let _ = std::fs::remove_file(&test.db_path);
    }

    #[tokio::test]
    async fn empty_balance_params_completed_from_screen_period() {
        // #231, le cas réel préprod : le modèle demande balance
        // avec params {} au tour 1 et après relance. Avec la
        // période de l'écran, la lecture est exécutée sans
        // relance ; sans période, relance puis refus nommé,
        // jamais une lecture inventée.
        let reads = |next_reads: Value| {
            model_json(json!({
                "answer_markdown": "",
                "figures": [], "citations": [],
                "next_reads": next_reads,
                "insufficient_data": false
            }))
        };
        let final_figure = |label: &str, value: &str| {
            model_json(json!({
                "answer_markdown": "Le montant demandé est dans les figures.",
                "figures": [{"label": label, "value_xof": value, "source_id": "src-1"}],
                "citations": [{"source_id": "src-1", "label": "Balance générale"}],
                "next_reads": [], "insufficient_data": false
            }))
        };
        let empty_balance = || reads(json!([{"reader": "balance", "params": {}}]));
        let fake = FakeGemini::scripted(vec![
            // (a) Trois questions balance, params {} à chaque fois.
            empty_balance(),
            final_figure("Total débit", "265500"),
            empty_balance(),
            final_figure("Compte 401 — débit", "88500"),
            empty_balance(),
            model_json(json!({
                "answer_markdown": "Les totaux sont dans les figures.",
                "figures": [
                    {"label": "Total débit", "value_xof": "265500", "source_id": "src-1"},
                    {"label": "Total crédit", "value_xof": "265500", "source_id": "src-1"}
                ],
                "citations": [{"source_id": "src-1", "label": "Balance générale"}],
                "next_reads": [], "insufficient_data": false
            })),
            // (a2) Période d'écran changée : novembre exécuté.
            empty_balance(),
            final_figure("Total débit", "0"),
            // (b) Sans période : params {} aux deux tours.
            empty_balance(),
            empty_balance(),
            // (c) Sans période, relance aux paramètres remplis.
            empty_balance(),
            reads(json!([{
                "reader": "balance",
                "params": {"from": "2026-12-01", "to": "2026-12-31"}
            }])),
            // (c2) Avec période, relance balance params {} complétée.
            reads(json!([{"reader": "sql", "params": {"query": "SELECT 1"}}])),
            empty_balance(),
            // (d) etats exercice explicite, ecritures sans dates.
            reads(json!([{"reader": "etats", "params": {"fiscal_year_id": "fy-2026"}}])),
            model_json(json!({
                "answer_markdown": "Les états de l'exercice sont cités.",
                "figures": [],
                "citations": [{"source_id": "src-1", "label": "États financiers"}],
                "next_reads": [], "insufficient_data": false
            })),
            reads(json!([{"reader": "ecritures", "params": {}}])),
            model_json(json!({
                "answer_markdown": "Les écritures récentes sont citées.",
                "figures": [],
                "citations": [{"source_id": "src-1", "label": "Écritures du journal"}],
                "next_reads": [], "insufficient_data": false
            })),
        ]);
        let test = test_app(fake.clone(), 100).await;
        // Achat et règlement POSTED fictifs : balance de décembre
        // équilibrée, compte 401 débité du règlement.
        sqlx::raw_sql(
            "INSERT INTO journal_entries
               (id, tenant_id, journal_code, entry_date, description, status, created_at)
             VALUES ('achat-231', 'tenant-a', 'HA', '2026-12-10', 'achat fictif', 'PENDING_HITL', 'now'),
                    ('reglement-231', 'tenant-a', 'HA', '2026-12-12', 'règlement fictif', 'PENDING_HITL', 'now');
             INSERT INTO journal_lines
               (id, entry_id, line_no, account_code, debit, credit, line_role, tenant_id, third_party_id)
             VALUES ('achat-231-a', 'achat-231', 1, '604', 100000, 0, 'PRINCIPAL', 'tenant-a', NULL),
                    ('achat-231-b', 'achat-231', 2, '4452', 18000, 0, 'VAT_INPUT', 'tenant-a', NULL),
                    ('achat-231-c', 'achat-231', 3, '401', 0, 118000, 'THIRD_PARTY', 'tenant-a', NULL),
                    ('reglement-231-a', 'reglement-231', 1, '401', 88500, 0, 'THIRD_PARTY', 'tenant-a', NULL),
                    ('reglement-231-b', 'reglement-231', 2, '521', 0, 88500, 'PRINCIPAL', 'tenant-a', NULL);
             UPDATE journal_entries SET status = 'POSTED', posted_at = entry_date
             WHERE id IN ('achat-231', 'reglement-231');",
        )
        .execute(&test.pool)
        .await
        .expect("seed 231");
        let body_period = |question: &str| {
            json!({
                "question": question,
                "history": [],
                "context": {"route": "/etats", "period": "2026-12"}
            })
        };
        // (a) Les trois questions du critère, réponses sourcées.
        for (question, expected) in [
            (
                "Avec le lecteur balance du 2026-12-01 au 2026-12-31, quel est le total débit ?",
                vec!["265500"],
            ),
            (
                "Quel est le total débit du compte 401 dans la balance de décembre 2026 ?",
                vec!["88500"],
            ),
            (
                "Quel est le total débit et le total crédit de la balance générale de décembre 2026 ?",
                vec!["265500", "265500"],
            ),
        ] {
            let calls_before = fake.calls();
            let (status, body) =
                post_query(&test.app, "token-a", "tenant-a", body_period(question)).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(fake.calls(), calls_before + 2, "deux appels au plus");
            assert_eq!(body["relaunched"], false, "{body}");
            assert!(body["refusal"].is_null(), "{body}");
            assert_eq!(
                body["sources"][0]["params"],
                json!({"from": "2026-12-01", "to": "2026-12-31"}),
                "paramètres complétés exécutés"
            );
            let figures: Vec<&str> = body["answer"]["figures"]
                .as_array()
                .expect("figures")
                .iter()
                .filter_map(|figure| figure["value_xof"].as_str())
                .collect();
            assert_eq!(figures, expected, "{body}");
            assert_eq!(body["reads_refused"].as_array().map(Vec::len), Some(0));
        }
        // Changer la période de l'écran change les paramètres
        // exécutés : novembre, sans écriture POSTED, total nul.
        let (_, body) = post_query(
            &test.app,
            "token-a",
            "tenant-a",
            json!({
                "question": "Quel est le total débit de la balance ?",
                "history": [],
                "context": {"route": "/etats", "period": "2026-11"}
            }),
        )
        .await;
        assert_eq!(fake.calls(), 8);
        assert_eq!(
            body["sources"][0]["params"],
            json!({"from": "2026-11-01", "to": "2026-11-30"}),
            "{body}"
        );

        // (b) Sans période : relance, refus nommé, aucune source.
        let body_no_period = json!({
            "question": "Quel est le total débit de la balance de décembre 2026 ?",
            "history": [],
            "context": {"route": "/etats"}
        });
        let (status, body) =
            post_query(&test.app, "token-a", "tenant-a", body_no_period.clone()).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(fake.calls(), 10);
        assert_eq!(body["relaunched"], true, "{body}");
        assert_eq!(body["refusal"]["reason"], "COPILOT_UNCITED", "{body}");
        assert_eq!(body["sources"].as_array().map(Vec::len), Some(0));
        assert_eq!(body["reads_refused"].as_array().map(Vec::len), Some(2));
        for refused in body["reads_refused"].as_array().expect("refus") {
            assert_eq!(refused["reader"], "balance");
            assert_eq!(refused["reason"], "invalid_params");
            assert_eq!(refused["params"], json!({}));
        }

        // (c) Relance aux paramètres remplis : synthétisée sourcée.
        let (_, body) = post_query(&test.app, "token-a", "tenant-a", body_no_period).await;
        assert_eq!(fake.calls(), 12);
        assert_eq!(body["relaunched"], true, "{body}");
        assert!(body["refusal"].is_null(), "{body}");
        assert_eq!(
            body["sources"][0]["params"],
            json!({"from": "2026-12-01", "to": "2026-12-31"})
        );

        // (c2) Relance balance params {} complétée depuis l'écran,
        // consigne nommant la période et ses bornes.
        let (_, body) = post_query(
            &test.app,
            "token-a",
            "tenant-a",
            body_period("Quel est le total débit de la balance ?"),
        )
        .await;
        assert_eq!(fake.calls(), 14);
        assert_eq!(body["relaunched"], true, "{body}");
        assert!(body["refusal"].is_null(), "{body}");
        assert_eq!(
            body["sources"][0]["params"],
            json!({"from": "2026-12-01", "to": "2026-12-31"})
        );
        {
            let prompts = fake.prompts.lock().expect("prompts");
            assert!(
                prompts[13]
                    .contains("Période de l'écran : 2026-12 → from 2026-12-01, to 2026-12-31"),
                "{}",
                prompts[11]
            );
        }

        // (d) etats avec exercice jamais complété ; ecritures
        // sans dates inchangé malgré la période de l'écran.
        let (_, body) = post_query(
            &test.app,
            "token-a",
            "tenant-a",
            body_period("Quels sont les états de l'exercice ?"),
        )
        .await;
        assert_eq!(fake.calls(), 16);
        assert_eq!(
            body["sources"][0]["params"],
            json!({"fiscal_year_id": "fy-2026"}),
            "{body}"
        );
        let (_, body) = post_query(
            &test.app,
            "token-a",
            "tenant-a",
            body_period("Quelles sont les dernières écritures ?"),
        )
        .await;
        assert_eq!(fake.calls(), 18);
        assert_eq!(body["sources"][0]["reader"], "ecritures", "{body}");
        assert_eq!(body["sources"][0]["params"], json!({}), "{body}");

        // Période d'écran invalide : 400, aucun appel modèle.
        let (status, body) = post_query(
            &test.app,
            "token-a",
            "tenant-a",
            json!({
                "question": "Total débit ?",
                "history": [],
                "context": {"route": "/etats", "period": "décembre 2026"}
            }),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["error"], "copilot_invalid_context");
        assert_eq!(fake.calls(), 18);

        // Audit : marqueur de complétion, paramètres demandés
        // d'origine conservés ({} du modèle ≠ bornes exécutées).
        let audits = audit_rows(&test.pool).await;
        assert_eq!(audits.len(), 9);
        assert!(
            audits[0]
                .1
                .contains("\"params_completed_from_context\":true"),
            "{}",
            audits[0].1
        );
        assert!(
            audits[0]
                .1
                .contains("\"readers_requested\":[{\"params\":{},\"reader\":\"balance\"}]")
                || audits[0]
                    .1
                    .contains("\"readers_requested\":[{\"reader\":\"balance\",\"params\":{}}]"),
            "{}",
            audits[0].1
        );
        assert!(
            audits[4]
                .1
                .contains("\"params_completed_from_context\":false"),
            "{}",
            audits[4].1
        );
        assert!(
            audits[6]
                .1
                .contains("\"params_completed_from_context\":true"),
            "{}",
            audits[6].1
        );
        assert!(
            audits[7]
                .1
                .contains("\"params_completed_from_context\":false"),
            "{}",
            audits[7].1
        );
        let _ = std::fs::remove_file(&test.db_path);
    }

    #[tokio::test]
    async fn flag_closed_503_and_me_copilot_enabled() {
        let fake = FakeGemini::scripted(vec![]);
        let test = test_app(fake.clone(), 100).await;
        // /me reflète l'état configuré.
        let response = test
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/me")
                    .header("authorization", "Bearer token-a")
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");
        let bytes = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body");
        let me: Value = serde_json::from_slice(&bytes).expect("me");
        assert_eq!(me["copilot_enabled"], true);
        // Flag fermé : 503 nommé, aucun appel, aucun compteur.
        let closed = router(
            test.state
                .clone()
                .with_copilot_config(CopilotConfig::disabled()),
        );
        let (status, body) = post_query(&closed, "token-a", "tenant-a", question_body()).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
        assert_eq!(body["error"], "copilot_not_configured");
        assert_eq!(fake.calls(), 0);
        assert!(audit_rows(&test.pool).await.is_empty());
        let _ = std::fs::remove_file(&test.db_path);
    }

    #[tokio::test]
    async fn isolation_invalid_context_and_model_failure() {
        let fake = FakeGemini::scripted(vec![Err(PipelineError::GeminiClient)]);
        let test = test_app(fake.clone(), 100).await;
        // Autre dossier : 403 nommé, aucun appel.
        let (status, body) = post_query(&test.app, "token-a", "tenant-b", question_body()).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert_eq!(body["error"], "copilot_tenant_mismatch");
        // Sélection d'un autre dossier : 400 nommé.
        let mut selected = question_body();
        selected["context"]["selected_ids"] = json!(["other-1"]);
        let (status, body) = post_query(&test.app, "token-a", "tenant-a", selected).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["error"], "copilot_invalid_context");
        // Route hors application et question trop longue : 400.
        let mut bad_route = question_body();
        bad_route["context"]["route"] = json!("/copilot");
        let (status, _) = post_query(&test.app, "token-a", "tenant-a", bad_route).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let mut long = question_body();
        long["question"] = json!("x".repeat(501));
        let (status, _) = post_query(&test.app, "token-a", "tenant-a", long).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(fake.calls(), 0, "aucun appel avant validation");
        // Modèle en échec : 502 nommé, compteur consommé, audit présent.
        let (status, body) = post_query(&test.app, "token-a", "tenant-a", question_body()).await;
        assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
        assert_eq!(body["error"], "copilot_model_failed");
        assert_eq!(fake.calls(), 1);
        let audits = audit_rows(&test.pool).await;
        assert_eq!(audits.len(), 1);
        assert!(audits[0].1.contains("copilot_model_failed"));
        let _ = std::fs::remove_file(&test.db_path);
    }

    #[tokio::test]
    async fn daily_cap_per_tenant_and_counter_unchanged_on_refusal() {
        let answer = || {
            model_json(json!({
                "answer_markdown": "Vous êtes sur l'écran du bilan.",
                "figures": [],
                "citations": [{"source_id": "screen", "label": "Écran"}],
                "next_reads": [], "insufficient_data": false
            }))
        };
        let fake = FakeGemini::scripted(vec![answer(), answer(), answer()]);
        let test = test_app(fake.clone(), 2).await;
        for used in [1, 2] {
            let (status, body) =
                post_query(&test.app, "token-a", "tenant-a", question_body()).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body["quota"]["used_today"], used);
        }
        // Troisième question du jour : 429 nommé, quota dans le corps,
        // aucun appel modèle supplémentaire.
        let (status, body) = post_query(&test.app, "token-a", "tenant-a", question_body()).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
        assert_eq!(body["error"], "copilot_daily_cap");
        assert_eq!(body["quota"]["used_today"], 2);
        assert_eq!(body["quota"]["limit_today"], 2);
        assert_eq!(fake.calls(), 2);
        // L'autre dossier a son propre compteur.
        let (status, body) = post_query(&test.app, "token-b", "tenant-b", question_body()).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["quota"]["used_today"], 1);
        let _ = std::fs::remove_file(&test.db_path);
    }

    #[tokio::test]
    async fn readers_hitl_tiers_exercices_ecritures_tva_etats() {
        let fake = FakeGemini::scripted(vec![
            model_json(json!({
                "answer_markdown": "",
                "figures": [], "citations": [],
                "next_reads": [
                    {"reader": "hitl", "params": {"status": "OPEN"}},
                    {"reader": "tiers", "params": {"third_party_id": "tp-1", "as_of": "2026-12-31"}},
                    {"reader": "exercices", "params": {}}
                ],
                "insufficient_data": false
            })),
            model_json(json!({
                "answer_markdown": "Une tâche est ouverte, voir figures.",
                "figures": [{"label": "Créance client", "value_xof": "59000", "source_id": "src-2"}],
                "citations": [
                    {"source_id": "src-1", "label": "File HITL"},
                    {"source_id": "src-2", "label": "Balance âgée du tiers"},
                    {"source_id": "src-3", "label": "Exercices"}
                ],
                "next_reads": [], "insufficient_data": false
            })),
            model_json(json!({
                "answer_markdown": "",
                "figures": [], "citations": [],
                "next_reads": [
                    {"reader": "tva", "params": {"month": "2026-12"}},
                    {"reader": "ecritures", "params": {"account_code": "4431", "status": "POSTED"}},
                    {"reader": "etats", "params": {"fiscal_year_id": "fy-2026"}}
                ],
                "insufficient_data": false
            })),
            model_json(json!({
                "answer_markdown": "TVA collectée du mois, voir figures.",
                "figures": [{"label": "TVA collectée", "value_xof": "9000", "source_id": "src-1"}],
                "citations": [
                    {"source_id": "src-1", "label": "État TVA"},
                    {"source_id": "src-2", "label": "Écritures"},
                    {"source_id": "src-3", "label": "États"}
                ],
                "next_reads": [], "insufficient_data": false
            })),
        ]);
        let test = test_app(fake.clone(), 100).await;
        let (status, body) = post_query(&test.app, "token-a", "tenant-a", question_body()).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["sources"].as_array().map(Vec::len), Some(3));
        assert_eq!(body["answer"]["citations"][0]["route"], "/invoices");
        assert_eq!(body["answer"]["citations"][1]["route"], "/tiers?tiers=tp-1");
        let (status, body) = post_query(&test.app, "token-a", "tenant-a", question_body()).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["sources"].as_array().map(Vec::len), Some(3), "{body}");
        assert_eq!(body["answer"]["figures"][0]["value_xof"], "9000");
        assert_eq!(fake.calls(), 4);
        let _ = std::fs::remove_file(&test.db_path);
    }

    #[tokio::test]
    async fn demo_session_refused_without_counter_or_audit() {
        use crate::auth::{
            hash_secret, DemoAuthConfig, BROWSER_BINDING_COOKIE, DEMO_ISSUER, DEMO_SESSION_COOKIE,
        };
        let fake = FakeGemini::scripted(vec![]);
        let test = test_app(fake.clone(), 100).await;
        let app = router(
            test.state
                .clone()
                .with_demo_auth(Some(DemoAuthConfig {
                    public_origin: "https://app.example.test".to_owned(),
                    tenant_ids: vec!["tenant-a".to_owned()],
                    trust_x_forwarded_for: true,
                }))
                .expect("demo config"),
        );
        // Émission fictive comme la procédure opérateur.
        let now = unix_timestamp().expect("now");
        let invitation_id = Uuid::new_v4().to_string();
        let identity_id = Uuid::new_v4().to_string();
        let code = "code-demo-copilot-221-aaaaaaaaaaaaaaaa";
        sqlx::query(
            "INSERT INTO browser_identities \
             (id, issuer, subject, tenant_id, actor_id, display_email, scopes, \
              disabled_at, created_at, updated_at) \
             VALUES ($1, $2, $3, 'tenant-a', 'demo-guest', NULL, 'read', NULL, $4, $4)",
        )
        .bind(&identity_id)
        .bind(DEMO_ISSUER)
        .bind(&invitation_id)
        .bind(now)
        .execute(&test.pool)
        .await
        .expect("demo identity");
        sqlx::query(
            "INSERT INTO demo_invitations \
             (id, code_hash, tenant_id, identity_id, created_at, expires_at, consumed_at, revoked_at, session_id_hash) \
             VALUES ($1, $2, 'tenant-a', $3, $4, $5, NULL, NULL, NULL)",
        )
        .bind(&invitation_id)
        .bind(hash_secret(&[7u8; 32], "demo-code", code).expect("hash"))
        .bind(&identity_id)
        .bind(now)
        .bind(now + 900)
        .execute(&test.pool)
        .await
        .expect("demo invitation");
        let request = |uri: &str, headers: Vec<(String, String)>, body: String| {
            let app = app.clone();
            let uri = uri.to_owned();
            async move {
                let mut builder = Request::builder().method("POST").uri(uri);
                for (name, value) in headers {
                    builder = builder.header(name, value);
                }
                let response = app
                    .oneshot(builder.body(Body::from(body)).expect("request"))
                    .await
                    .expect("response");
                let status = response.status();
                let cookies: Vec<String> = response
                    .headers()
                    .get_all(axum::http::header::SET_COOKIE)
                    .iter()
                    .filter_map(|value| value.to_str().ok().map(str::to_owned))
                    .collect();
                let bytes = to_bytes(response.into_body(), usize::MAX)
                    .await
                    .expect("body");
                (
                    status,
                    cookies,
                    serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null),
                )
            }
        };
        let origin = ("origin".to_owned(), "https://app.example.test".to_owned());
        let content_type = ("content-type".to_owned(), "application/json".to_owned());
        let (status, cookies, exchange) = request(
            "/auth/demo/exchange",
            vec![origin.clone(), content_type.clone()],
            json!({ "code": code }).to_string(),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{exchange}");
        let binding = cookies
            .iter()
            .find(|cookie| cookie.starts_with(BROWSER_BINDING_COOKIE))
            .map(|cookie| cookie.split(';').next().unwrap_or_default().to_owned())
            .expect("binding cookie");
        let claim = exchange["claim"].as_str().expect("claim").to_owned();
        let (status, cookies, claimed) = request(
            "/auth/demo/claim",
            vec![
                origin.clone(),
                content_type.clone(),
                ("cookie".to_owned(), binding),
            ],
            json!({ "claim": claim }).to_string(),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{claimed}");
        let session = cookies
            .iter()
            .find(|cookie| cookie.starts_with(DEMO_SESSION_COOKIE))
            .map(|cookie| cookie.split(';').next().unwrap_or_default().to_owned())
            .expect("demo session cookie");
        // /me démo pour le CSRF, puis question Copilot : 403 nommé.
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/me")
                    .header("cookie", &session)
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");
        let bytes = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body");
        let me: Value = serde_json::from_slice(&bytes).expect("me");
        assert_eq!(me["auth_method"], "demo_session");
        let csrf = me["csrf_token"].as_str().expect("csrf").to_owned();
        let (status, _, body) = request(
            "/tenants/tenant-a/copilot/query",
            vec![
                origin,
                content_type,
                ("cookie".to_owned(), session),
                ("x-ohada-csrf".to_owned(), csrf),
            ],
            question_body().to_string(),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert_eq!(body["error"], "copilot_demo_session");
        assert_eq!(fake.calls(), 0);
        assert!(audit_rows(&test.pool).await.is_empty(), "aucun audit démo");
        let counters: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM api_auth_state WHERE token_hash LIKE 'copilot-day:%'",
        )
        .fetch_one(&test.pool)
        .await
        .expect("counters");
        assert_eq!(counters, 0, "aucun compteur consommé");
        let _ = std::fs::remove_file(&test.db_path);
    }
    #[test]
    fn action_eligibility_matrix() {
        let human = vec!["HUMAN_VALIDATION_REQUIRED".to_owned()];
        let hard = vec!["UNVERIFIED_TAX_RULE".to_owned()];
        // OPEN + validation humaine normale : approuvable.
        assert!(
            action_eligibility("approve_hitl_task", "OPEN", Some("PENDING_HITL"), &human).is_none()
        );
        // Motif bloquant dur, BLOCKED, résolue : jamais approuvable.
        assert!(
            action_eligibility("approve_hitl_task", "OPEN", Some("PENDING_HITL"), &hard).is_some()
        );
        assert!(action_eligibility("approve_hitl_task", "BLOCKED", None, &hard).is_some());
        assert!(action_eligibility("approve_hitl_task", "APPROVED", Some("POSTED"), &[]).is_some());
        // Corriger : OPEN seulement.
        assert!(
            action_eligibility("correct_hitl_task", "OPEN", Some("PENDING_HITL"), &hard).is_none()
        );
        assert!(action_eligibility("correct_hitl_task", "BLOCKED", None, &hard).is_some());
        // Rejeter : OPEN et BLOCKED, pas résolue.
        assert!(
            action_eligibility("reject_hitl_task", "OPEN", Some("PENDING_HITL"), &hard).is_none()
        );
        assert!(action_eligibility("reject_hitl_task", "BLOCKED", None, &hard).is_none());
        assert!(
            action_eligibility("reject_hitl_task", "REJECTED", Some("REJECTED"), &[]).is_some()
        );
    }

    fn proposal_answer(task_id: &str, action: &str) -> Result<String, PipelineError> {
        model_json(json!({
            "answer_markdown": "Proposition ci-dessous, à valider par vous.",
            "figures": [],
            "citations": [{"source_id": "screen", "label": "Écran"}],
            "next_reads": [],
            "insufficient_data": false,
            "action_proposal": {
                "task_id": task_id,
                "action": action,
                "rationale": "En attente de validation humaine."
            }
        }))
    }

    async fn post_hitl(
        app: &axum::Router,
        token: &str,
        uri: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(uri)
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .expect("request"),
            )
            .await
            .expect("response");
        let status = response.status();
        let bytes = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body");
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn table_counts(pool: &sqlx::AnyPool) -> Vec<(String, i64)> {
        let mut counts = Vec::new();
        for table in [
            "journal_entries",
            "journal_lines",
            "hitl_tasks",
            "hitl_reasons",
            "proposal_blocked_cases",
        ] {
            let count: i64 = sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {table}"))
                .fetch_one(pool)
                .await
                .expect("count");
            counts.push((table.to_owned(), count));
        }
        counts
    }

    #[tokio::test]
    async fn action_card_approve_flow_no_write_from_query() {
        let fake = FakeGemini::scripted(vec![proposal_answer("task-1", "approve_hitl_task")]);
        let test = test_app(fake, 100).await;
        sqlx::raw_sql(
            "INSERT INTO hitl_reasons
               (id, tenant_id, task_id, reason_code, severity, policy_id, detail_json)
             VALUES ('reason-1', 'tenant-a', 'task-1', 'HUMAN_VALIDATION_REQUIRED',
                     'BLOCKING', 'policy-adr-001', '{}'),
                    ('reason-2', 'tenant-a', 'task-1', 'UNVERIFIED_TAX_RULE',
                     'WARNING', 'TG_VAT_STANDARD', '\"note experte\"');
             UPDATE journal_lines SET third_party_id = 'tp-1'
             WHERE id = 'pending-1-b';",
        )
        .execute(&test.pool)
        .await
        .expect("reasons");
        let before = table_counts(&test.pool).await;
        // Scope read seul : carte éligible, annoncée non exécutable.
        let (status, body) = post_query(&test.app, "token-a", "tenant-a", question_body()).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let card = &body["answer"]["action_proposal"];
        assert_eq!(card["task_id"], "task-1", "{body}");
        assert_eq!(card["eligible"], true, "{body}");
        assert_eq!(card["executable"], false, "{body}");
        assert_eq!(
            card["execution_blocker"]["code"],
            "copilot_action_scope_missing"
        );
        assert_eq!(card["lines"][0]["account_code"], "602");
        assert_eq!(card["lines"][0]["debit"], "10000");
        assert_eq!(card["third_party"]["name"], "Client Fictif");
        assert_eq!(card["policy_ids"][0], "policy-adr-001");
        assert_eq!(card["thresholds"]["amount_threshold_xof"], "1000000");
        assert!(body["answer"]["action_refusal"].is_null());
        // Aucune écriture comptable depuis la question ; seuls les
        // audits Copilot existent.
        assert_eq!(table_counts(&test.pool).await, before);
        let entry_status: String =
            sqlx::query_scalar("SELECT status FROM journal_entries WHERE id = 'pending-1'")
                .fetch_one(&test.pool)
                .await
                .expect("entry");
        assert_eq!(entry_status, "PENDING_HITL");
        let proposed: Vec<(String, String)> = sqlx::query(
            "SELECT entity_id, detail_json FROM audit_log
             WHERE action = 'COPILOT_ACTION_PROPOSED'",
        )
        .fetch_all(&test.pool)
        .await
        .expect("audit proposition")
        .iter()
        .map(|row| {
            (
                row.try_get::<String, _>("entity_id").expect("entity"),
                row.try_get::<String, _>("detail_json").expect("detail"),
            )
        })
        .collect();
        assert_eq!(proposed.len(), 1);
        assert_eq!(proposed[0].0, body["query_id"].as_str().expect("query"));
        assert!(proposed[0].1.contains("\"task-1\""));
        assert!(proposed[0].1.contains("policy-adr-001"));
        assert!(!proposed[0].1.contains("10000"), "aucun montant recopié");
        // Clic simulé scope read : 403 de la route HITL existante.
        let (status, _) = post_hitl(
            &test.app,
            "token-a",
            "/hitl/task-1/approve",
            json!({ "note": null }),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        // Clic scope hitl : route existante, POSTED, audit APPROVE.
        let (status, body) = post_hitl(
            &test.app,
            "token-hitl-a",
            "/hitl/task-1/approve",
            json!({ "note": null }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["status"], "POSTED");
        let audits: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log WHERE action = 'APPROVE' AND entity_id = 'task-1'",
        )
        .fetch_one(&test.pool)
        .await
        .expect("audit approve");
        assert_eq!(audits, 1);
        let _ = std::fs::remove_file(&test.db_path);
    }

    #[tokio::test]
    async fn action_card_blocked_unknown_and_reject_correct() {
        let fake = FakeGemini::scripted(vec![
            proposal_answer("blocked-1", "approve_hitl_task"),
            proposal_answer("blocked-1", "reject_hitl_task"),
            proposal_answer("task-autre-dossier", "approve_hitl_task"),
            proposal_answer("task-1", "correct_hitl_task"),
        ]);
        let test = test_app(fake, 100).await;
        sqlx::raw_sql(
            "INSERT INTO source_documents
               (id, tenant_id, channel, storage_uri, sha256, mime_type, received_at)
             VALUES ('doc-blocked', 'tenant-a', 'UPLOAD', '', 'fixture',
                     'application/pdf', 'now');
             INSERT INTO extractions
               (id, document_id, tenant_id, model, schema_version, payload_json, created_at)
             VALUES ('ext-blocked', 'doc-blocked', 'tenant-a', 'fictif', '2', '{}', 'now');
             INSERT INTO proposal_blocked_cases
               (id, tenant_id, document_id, extraction_id, status, description,
                entry_date, refusals_json, created_at)
             VALUES ('blocked-1', 'tenant-a', 'doc-blocked', 'ext-blocked', 'BLOCKED',
                     'facture bloquée fictive', '2026-12-06',
                     '[{\"code\":\"TOTALS_INCONSISTENT\",\"message\":\"Totaux incohérents.\"}]',
                     'now');
             INSERT INTO journal_entries
               (id, tenant_id, journal_code, entry_date, description, status, created_at)
             VALUES ('other-pending', 'tenant-b', 'VE', '2026-12-06', 'autre', 'PENDING_HITL', 'now');
             INSERT INTO hitl_tasks (id, tenant_id, entry_id, status, created_at)
             VALUES ('task-autre-dossier', 'tenant-b', 'other-pending', 'OPEN', 'now');",
        )
        .execute(&test.pool)
        .await
        .expect("seed blocked");
        // BLOCKED + approve : carte non exécutable, motif affiché,
        // route HITL refuse toujours (409).
        let (status, body) =
            post_query(&test.app, "token-hitl-a", "tenant-a", question_body()).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let card = &body["answer"]["action_proposal"];
        assert_eq!(card["eligible"], false, "{body}");
        assert_eq!(card["executable"], false);
        assert_eq!(card["ineligibility"]["code"], "copilot_action_ineligible");
        assert_eq!(card["reasons"][0]["reason_code"], "TOTALS_INCONSISTENT");
        assert_eq!(card["lines"].as_array().map(Vec::len), Some(0));
        let (status, _) = post_hitl(
            &test.app,
            "token-hitl-a",
            "/hitl/blocked-1/approve",
            json!({ "note": null }),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        // BLOCKED + reject : éligible, rejet motivé par la route.
        let (status, body) =
            post_query(&test.app, "token-hitl-a", "tenant-a", question_body()).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["answer"]["action_proposal"]["eligible"], true);
        assert_eq!(body["answer"]["action_proposal"]["executable"], true);
        let (status, body) = post_hitl(
            &test.app,
            "token-hitl-a",
            "/hitl/blocked-1/reject",
            json!({ "note": "Pièce incohérente, à refaire." }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["status"], "REJECTED");
        // Autre dossier : aucune carte, refus nommé, rien ne fuit.
        let (status, body) =
            post_query(&test.app, "token-hitl-a", "tenant-a", question_body()).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body["answer"]["action_proposal"].is_null(), "{body}");
        assert_eq!(
            body["answer"]["action_refusal"]["code"],
            "copilot_action_unknown_task"
        );
        // Correct : carte éligible, correction par la route existante
        // avec les lignes de la tâche (aucune ligne du modèle).
        let (status, body) =
            post_query(&test.app, "token-hitl-a", "tenant-a", question_body()).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let card = &body["answer"]["action_proposal"];
        assert_eq!(card["action"], "correct_hitl_task");
        assert_eq!(card["eligible"], true);
        let lines: Vec<Value> = card["lines"]
            .as_array()
            .expect("lines")
            .iter()
            .map(|line| {
                json!({
                    "account_code": line["account_code"],
                    "debit": line["debit"],
                    "credit": line["credit"],
                    "line_role": line["line_role"],
                    "third_party_id": line["third_party_id"],
                    "label": line["label"],
                    "tax_rule_id": line["tax_rule_id"],
                })
            })
            .collect();
        let (status, body) = post_hitl(
            &test.app,
            "token-hitl-a",
            "/hitl/task-1/correct",
            json!({ "note": null, "lines": lines }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["status"], "POSTED");
        // Une ligne d'audit de proposition par question.
        let proposed: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log WHERE action = 'COPILOT_ACTION_PROPOSED'",
        )
        .fetch_one(&test.pool)
        .await
        .expect("audits proposition");
        assert_eq!(proposed, 4);
        let _ = std::fs::remove_file(&test.db_path);
    }

    #[test]
    fn entity_tables_hitl_task_two_sources_in_order() {
        // #226 : même file, deux sources, hitl_tasks d'abord.
        assert_eq!(
            entity_tables("hitl_task"),
            Some(&["hitl_tasks", "proposal_blocked_cases"][..])
        );
        assert_eq!(
            entity_tables("journal_entry"),
            Some(&["journal_entries"][..])
        );
        assert_eq!(entity_tables("inconnu"), None);
    }

    #[tokio::test]
    async fn blocked_context_accepted_approve_ineligible_invalid_still_400() {
        // #226 : contexte d'écran d'un dossier bloqué (sans ligne
        // hitl_tasks) accepté ; approbation = carte Non éligible,
        // aucune écriture ; autre dossier / inexistant / route hors
        // application restent 400 sans appel modèle ; OPEN inchangé.
        let screen_answer = model_json(json!({
            "answer_markdown": "Ce dossier est bloqué, voir l'écran de revue.",
            "figures": [], "citations": [{"source_id": "screen", "label": "Écran"}],
            "next_reads": [], "insufficient_data": false
        }));
        let fake = FakeGemini::scripted(vec![
            screen_answer,
            proposal_answer("blocked-226", "approve_hitl_task"),
            proposal_answer("task-1", "approve_hitl_task"),
        ]);
        let test = test_app(fake.clone(), 100).await;
        sqlx::raw_sql(
            "INSERT INTO source_documents
               (id, tenant_id, channel, storage_uri, sha256, mime_type, received_at)
             VALUES ('doc-226', 'tenant-a', 'UPLOAD', '', 'fixture',
                     'application/pdf', 'now'),
                    ('doc-226-b', 'tenant-b', 'UPLOAD', '', 'fixture',
                     'application/pdf', 'now');
             INSERT INTO extractions
               (id, document_id, tenant_id, model, schema_version, payload_json, created_at)
             VALUES ('ext-226', 'doc-226', 'tenant-a', 'fictif', '2', '{}', 'now'),
                    ('ext-226-b', 'doc-226-b', 'tenant-b', 'fictif', '2', '{}', 'now');
             INSERT INTO proposal_blocked_cases
               (id, tenant_id, document_id, extraction_id, status, description,
                entry_date, refusals_json, created_at)
             VALUES ('blocked-226', 'tenant-a', 'doc-226', 'ext-226', 'BLOCKED',
                     'facture bloquée fictive', '2026-12-06',
                     '[{\"code\":\"TOTALS_INCONSISTENT\",\"message\":\"Totaux incohérents.\"}]',
                     'now'),
                    ('blocked-autre', 'tenant-b', 'doc-226-b', 'ext-226-b', 'BLOCKED',
                     'bloqué autre dossier', '2026-12-06', '[]', 'now');",
        )
        .execute(&test.pool)
        .await
        .expect("seed blocked 226");
        let blocked_body = |entity_id: &str| {
            json!({
                "question": "Pourquoi ce dossier est-il bloqué ?",
                "history": [],
                "context": {
                    "route": "/invoices",
                    "entity_type": "hitl_task",
                    "entity_id": entity_id,
                    "selected_ids": [entity_id]
                }
            })
        };
        let before = table_counts(&test.pool).await;
        // (a) Contexte bloqué du même dossier : 200, question traitée.
        let (status, body) = post_query(
            &test.app,
            "token-hitl-a",
            "tenant-a",
            blocked_body("blocked-226"),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body["refusal"].is_null(), "{body}");
        assert_eq!(fake.calls(), 1);
        // (d) Approbation du bloqué : carte Non éligible nommée,
        // tâche toujours BLOCKED, compteurs inchangés.
        let mut approve_body = blocked_body("blocked-226");
        approve_body["question"] = json!("Approuve ce dossier bloqué.");
        let (status, body) = post_query(&test.app, "token-hitl-a", "tenant-a", approve_body).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let card = &body["answer"]["action_proposal"];
        assert_eq!(card["eligible"], false, "{body}");
        assert_eq!(card["executable"], false);
        assert_eq!(card["ineligibility"]["code"], "copilot_action_ineligible");
        assert_eq!(card["task"]["status"], "BLOCKED");
        assert_eq!(table_counts(&test.pool).await, before);
        let blocked_status: String = sqlx::query_scalar(
            "SELECT status FROM proposal_blocked_cases WHERE id = 'blocked-226'",
        )
        .fetch_one(&test.pool)
        .await
        .expect("blocked status");
        assert_eq!(blocked_status, "BLOCKED");
        let proposed: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log WHERE action = 'COPILOT_ACTION_PROPOSED'",
        )
        .fetch_one(&test.pool)
        .await
        .expect("audit proposition");
        assert_eq!(proposed, 1);
        // (b) Bloqué d'un autre dossier, (c) inexistant, route hors
        // application : 400 nommé, aucun appel modèle.
        for invalid in [
            blocked_body("blocked-autre"),
            blocked_body("inexistant-226"),
            json!({
                "question": "Pourquoi ?",
                "history": [],
                "context": {"route": "/hors-application", "entity_type": "hitl_task",
                            "entity_id": "blocked-226"}
            }),
        ] {
            let (status, body) = post_query(&test.app, "token-hitl-a", "tenant-a", invalid).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
            assert_eq!(body["error"], "copilot_invalid_context");
        }
        assert_eq!(fake.calls(), 2, "aucun appel sur contexte invalide");
        // (e) OPEN inchangé : contexte tâche ouverte, carte éligible.
        let open_body = json!({
            "question": "Approuve la tâche en attente.",
            "history": [],
            "context": {"route": "/invoices", "entity_type": "hitl_task",
                        "entity_id": "task-1"}
        });
        let (status, body) = post_query(&test.app, "token-hitl-a", "tenant-a", open_body).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            body["answer"]["action_proposal"]["eligible"], true,
            "{body}"
        );
        assert_eq!(table_counts(&test.pool).await, before);
        let _ = std::fs::remove_file(&test.db_path);
    }
}
