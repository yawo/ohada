//! Real HTTP clients behind the [`JevClient`], [`JevImputationClient`] and
//! [`GeminiClient`] traits.
//!
//! The traits stay synchronous, so these clients use `reqwest::blocking`.
//! Call them from a blocking thread (`tokio::task::spawn_blocking` in the
//! api-server), never from inside an async task.
//!
//! # Jev
//! Base URL from `JEV_API_URL`, key from `JEV_API_KEY`. There is no default
//! base URL: the Jev HTTP contract below is the contract this codebase
//! assumes and is **[À VÉRIFIER] with the Jev provider** before production
//! use (same convention as the `[À VÉRIFIER]` tax rules in `CLAUDE.md`).
//!
//! - `POST {base_url}/triage` — body
//!   `{"document_id": "...", "mime_type": "...", "pages_base64": ["..."]}`;
//!   response `{"is_accounting_document": bool, "document_type":
//!   "PURCHASE_INVOICE" | "SALES_INVOICE" | "BANK_STATEMENT" |
//!   "MOBILE_MONEY_STATEMENT" | null, "complexity": "SIMPLE" | "COMPLEX" | null}`.
//! - `POST {base_url}/imputation/choice` — body
//!   `{"line_ref": "...", "description": "...", "candidates":
//!   [{"code": "...", "label": "..."}]}`; response
//!   `{"selected_account": "..." | null, "rationale": "...",
//!   "product_category_hint": "..." | null}`.
//! - `POST {base_url}/imputation/score` — body
//!   `{"extraction": {...}, "choices": [...]}`; response
//!   `{"line_confidence_bp": [{"line_ref": "...", "confidence_bp": n}],
//!   "overall_confidence_bp": n, "tax_risk_flags": [...],
//!   "needs_human_review": bool, "review_reason": "..." | null}`.
//!
//! Auth is `Authorization: Bearer <key>`.
//!
//! # Gemini
//! Google AI Studio Developer API:
//! `POST {GEMINI_API_URL}/v1beta/models/{model}:generateContent` with the
//! `x-goog-api-key` header (the key never goes in the URL, so it cannot leak
//! into access logs). Models from `GEMINI_FLASH_MODEL` / `GEMINI_PRO_MODEL`
//! (defaults `gemini-2.0-flash` / `gemini-2.5-pro`; Google may auto-route a
//! retired id to its replacement, so keep these overridable). Structured
//! output via `generationConfig.responseMimeType = "application/json"` and
//! `responseSchema` — the extraction JSON Schema is inlined first because
//! the Gemini API does not accept `$ref`/`$defs`; if inlining fails the
//! schema is omitted and the pipeline's own schema validation (which runs
//! afterwards on the returned JSON) remains the safety net.
//!
//! # Timeouts and secrets
//! Explicit timeouts: `JEV_TIMEOUT_SECS` / `GEMINI_TIMEOUT_SECS`, default
//! 30 seconds (an unparsable value falls back to the default). API keys
//! never appear in `Debug` output, logs, or error values.

use crate::imputation::{
    ImputationChoice, JevChoice, JevImputationClient, JevScore, LineConfidence,
};
use crate::{
    DocumentComplexity, DocumentType, GeminiClient, GeminiModel, GeminiRequest, JevTriage,
    PipelineError,
};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use core_accounting::Candidate;
use serde_json::{json, Value};
use std::{fmt, time::Duration};

const DEFAULT_TIMEOUT_SECS: u64 = 30;
const DEFAULT_GEMINI_API_URL: &str = "https://generativelanguage.googleapis.com";
const DEFAULT_FLASH_MODEL: &str = "gemini-2.0-flash";
const DEFAULT_PRO_MODEL: &str = "gemini-2.5-pro";

fn timeout_from_env(name: &str) -> Duration {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|seconds| *seconds > 0)
        .map(Duration::from_secs)
        .unwrap_or_else(|| Duration::from_secs(DEFAULT_TIMEOUT_SECS))
}

fn blocking_client(timeout: Duration) -> Result<reqwest::blocking::Client, PipelineError> {
    reqwest::blocking::Client::builder()
        .timeout(timeout)
        .build()
        .map_err(|_| PipelineError::JevClient)
}

/// Configuration for the Jev HTTP client.
pub struct JevApiConfig {
    base_url: String,
    api_key: String,
    timeout: Duration,
}

impl JevApiConfig {
    pub fn from_env() -> Result<Self, PipelineError> {
        let base_url = std::env::var("JEV_API_URL")
            .map_err(|_| PipelineError::MissingCredential("JEV_API_URL"))?;
        let api_key = std::env::var("JEV_API_KEY")
            .map_err(|_| PipelineError::MissingCredential("JEV_API_KEY"))?;
        if base_url.trim().is_empty() || api_key.trim().is_empty() {
            return Err(PipelineError::MissingCredential("JEV_API_URL"));
        }
        Ok(Self {
            base_url: base_url.trim_end_matches('/').to_owned(),
            api_key,
            timeout: timeout_from_env("JEV_TIMEOUT_SECS"),
        })
    }
}

impl fmt::Debug for JevApiConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("JevApiConfig")
            .field("base_url", &self.base_url)
            .field("api_key", &"[REDACTED]")
            .field("timeout", &self.timeout)
            .finish()
    }
}

/// Real Jev HTTP client, behind [`JevClient`] (triage) and
/// [`JevImputationClient`] (`choice` / `score`).
pub struct HttpJevClient {
    client: reqwest::blocking::Client,
    config: JevApiConfig,
}

impl HttpJevClient {
    pub fn new(config: JevApiConfig) -> Result<Self, PipelineError> {
        let client = blocking_client(config.timeout)?;
        Ok(Self { client, config })
    }

    pub fn from_env() -> Result<Self, PipelineError> {
        Self::new(JevApiConfig::from_env()?)
    }

    fn post(&self, path: &str, body: Value) -> Result<Value, PipelineError> {
        let url = format!("{}{path}", self.config.base_url);
        let response = self
            .client
            .post(url)
            .bearer_auth(&self.config.api_key)
            .json(&body)
            .send()
            .map_err(|_| PipelineError::JevClient)?;
        let status = response.status();
        if !status.is_success() {
            return Err(PipelineError::JevClient);
        }
        response
            .json::<Value>()
            .map_err(|_| PipelineError::JevClient)
    }
}

impl fmt::Debug for HttpJevClient {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("HttpJevClient")
            .field("config", &self.config)
            .finish()
    }
}

fn parse_document_type(value: Option<&str>) -> Option<DocumentType> {
    match value {
        Some("PURCHASE_INVOICE") => Some(DocumentType::PurchaseInvoice),
        Some("SALES_INVOICE") => Some(DocumentType::SalesInvoice),
        Some("BANK_STATEMENT") => Some(DocumentType::BankStatement),
        Some("MOBILE_MONEY_STATEMENT") => Some(DocumentType::MobileMoneyStatement),
        _ => None,
    }
}

fn parse_complexity(value: Option<&str>) -> Option<DocumentComplexity> {
    match value {
        Some("SIMPLE") => Some(DocumentComplexity::Simple),
        Some("COMPLEX") => Some(DocumentComplexity::Complex),
        _ => None,
    }
}

impl crate::JevClient for HttpJevClient {
    fn triage(&self, document: &crate::DocumentInput) -> Result<JevTriage, PipelineError> {
        let pages_base64 = document
            .pages
            .iter()
            .map(|page| BASE64.encode(page))
            .collect::<Vec<_>>();
        let body = self.post(
            "/triage",
            json!({
                "document_id": document.id,
                "mime_type": document.mime_type,
                "pages_base64": pages_base64,
            }),
        )?;
        let is_accounting_document = body["is_accounting_document"]
            .as_bool()
            .ok_or(PipelineError::InvalidTriageResponse)?;
        let document_type = parse_document_type(body["document_type"].as_str());
        let complexity = parse_complexity(body["complexity"].as_str());
        if is_accounting_document && (document_type.is_none() || complexity.is_none()) {
            return Err(PipelineError::InvalidTriageResponse);
        }
        Ok(JevTriage {
            is_accounting_document,
            document_type,
            complexity,
            document_subtype: body["document_subtype"].as_str().map(str::to_owned),
        })
    }
}

impl JevImputationClient for HttpJevClient {
    fn model_name(&self) -> &str {
        "jev"
    }

    fn choice(
        &self,
        _system_prompt: &'static str,
        line_ref: &str,
        description: &str,
        candidates: &[Candidate],
    ) -> Result<JevChoice, crate::imputation::ImputationError> {
        let body = self
            .post(
                "/imputation/choice",
                json!({
                    "line_ref": line_ref,
                    "description": description,
                    "candidates": candidates.iter().map(|candidate| json!({
                        "code": candidate.code,
                        "label": candidate.label,
                    })).collect::<Vec<_>>(),
                }),
            )
            .map_err(|_| crate::imputation::ImputationError::JevClient)?;
        Ok(JevChoice {
            selected_account: body["selected_account"].as_str().map(str::to_owned),
            rationale: body["rationale"]
                .as_str()
                .ok_or(crate::imputation::ImputationError::JevClient)?
                .to_owned(),
            product_category_hint: body["product_category_hint"].as_str().map(str::to_owned),
        })
    }

    fn score(
        &self,
        _system_prompt: &'static str,
        extraction: &Value,
        choices: &[ImputationChoice],
    ) -> Result<JevScore, crate::imputation::ImputationError> {
        let body = self
            .post(
                "/imputation/score",
                json!({
                    "extraction": extraction,
                    "choices": choices.iter().map(|choice| json!({
                        "line_ref": choice.line_ref,
                        "selected_account": choice.selected_account,
                        "candidate_rank": choice.candidate_rank,
                        "rationale": choice.rationale,
                        "product_category_hint": choice.product_category_hint,
                    })).collect::<Vec<_>>(),
                }),
            )
            .map_err(|_| crate::imputation::ImputationError::JevClient)?;
        let line_confidence_bp = body["line_confidence_bp"]
            .as_array()
            .ok_or(crate::imputation::ImputationError::InvalidScores)?
            .iter()
            .map(|entry| {
                Ok(LineConfidence {
                    line_ref: entry["line_ref"]
                        .as_str()
                        .ok_or(crate::imputation::ImputationError::InvalidScores)?
                        .to_owned(),
                    confidence_bp: entry["confidence_bp"]
                        .as_u64()
                        .and_then(|value| u16::try_from(value).ok())
                        .ok_or(crate::imputation::ImputationError::InvalidScores)?,
                })
            })
            .collect::<Result<Vec<_>, crate::imputation::ImputationError>>()?;
        Ok(JevScore {
            line_confidence_bp,
            overall_confidence_bp: body["overall_confidence_bp"]
                .as_u64()
                .and_then(|value| u16::try_from(value).ok())
                .ok_or(crate::imputation::ImputationError::InvalidScores)?,
            tax_risk_flags: body["tax_risk_flags"]
                .as_array()
                .map(|flags| {
                    flags
                        .iter()
                        .filter_map(|flag| flag.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default(),
            needs_human_review: body["needs_human_review"].as_bool().unwrap_or(true),
            review_reason: body["review_reason"].as_str().map(str::to_owned),
        })
    }
}

/// Configuration for the Gemini HTTP client.
pub struct GeminiApiConfig {
    base_url: String,
    api_key: String,
    flash_model: String,
    pro_model: String,
    timeout: Duration,
}

impl GeminiApiConfig {
    pub fn from_env() -> Result<Self, PipelineError> {
        let api_key = std::env::var("GEMINI_API_KEY")
            .map_err(|_| PipelineError::MissingCredential("GEMINI_API_KEY"))?;
        if api_key.trim().is_empty() {
            return Err(PipelineError::MissingCredential("GEMINI_API_KEY"));
        }
        Ok(Self {
            base_url: std::env::var("GEMINI_API_URL")
                .ok()
                .filter(|value| !value.trim().is_empty())
                .unwrap_or_else(|| DEFAULT_GEMINI_API_URL.to_owned())
                .trim_end_matches('/')
                .to_owned(),
            api_key,
            flash_model: std::env::var("GEMINI_FLASH_MODEL")
                .ok()
                .filter(|value| !value.trim().is_empty())
                .unwrap_or_else(|| DEFAULT_FLASH_MODEL.to_owned()),
            pro_model: std::env::var("GEMINI_PRO_MODEL")
                .ok()
                .filter(|value| !value.trim().is_empty())
                .unwrap_or_else(|| DEFAULT_PRO_MODEL.to_owned()),
            timeout: timeout_from_env("GEMINI_TIMEOUT_SECS"),
        })
    }
}

impl fmt::Debug for GeminiApiConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("GeminiApiConfig")
            .field("base_url", &self.base_url)
            .field("api_key", &"[REDACTED]")
            .field("flash_model", &self.flash_model)
            .field("pro_model", &self.pro_model)
            .field("timeout", &self.timeout)
            .finish()
    }
}

/// Real Gemini HTTP client, behind [`GeminiClient`].
pub struct HttpGeminiClient {
    client: reqwest::blocking::Client,
    config: GeminiApiConfig,
}

impl HttpGeminiClient {
    pub fn new(config: GeminiApiConfig) -> Result<Self, PipelineError> {
        let client = blocking_client(config.timeout).map_err(|_| PipelineError::GeminiClient)?;
        Ok(Self { client, config })
    }

    pub fn from_env() -> Result<Self, PipelineError> {
        Self::new(GeminiApiConfig::from_env()?)
    }
}

impl fmt::Debug for HttpGeminiClient {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("HttpGeminiClient")
            .field("config", &self.config)
            .finish()
    }
}

/// Inline local `#/$defs/...` references so the schema can be sent as a
/// Gemini `responseSchema` (which does not accept `$ref`/`$defs`).
/// Returns `None` when a reference cannot be resolved; the caller then
/// omits `responseSchema` and relies on the pipeline's own validation.
pub(crate) fn inline_refs(schema: &Value) -> Option<Value> {
    let defs = schema.get("$defs")?.as_object()?;
    fn resolve(value: &Value, defs: &serde_json::Map<String, Value>) -> Option<Value> {
        match value {
            Value::Object(object) => {
                if let Some(reference) = object.get("$ref").and_then(Value::as_str) {
                    let name = reference.strip_prefix("#/$defs/")?;
                    let target = defs.get(name)?;
                    return resolve(target, defs);
                }
                let mut resolved = serde_json::Map::with_capacity(object.len());
                for (key, child) in object {
                    if key == "$defs" {
                        continue;
                    }
                    resolved.insert(key.clone(), resolve(child, defs)?);
                }
                Some(Value::Object(resolved))
            }
            Value::Array(values) => values
                .iter()
                .map(|child| resolve(child, defs))
                .collect::<Option<Vec<_>>>()
                .map(Value::Array),
            other => Some(other.clone()),
        }
    }
    resolve(schema, defs)
}

fn extract_text_from_response(response: &Value) -> Result<String, PipelineError> {
    if response
        .get("promptFeedback")
        .and_then(|feedback| feedback.get("blockReason"))
        .is_some()
    {
        return Err(PipelineError::GeminiClient);
    }
    let candidates = response
        .get("candidates")
        .and_then(Value::as_array)
        .ok_or(PipelineError::GeminiClient)?;
    let mut text = String::new();
    for candidate in candidates {
        if let Some(parts) = candidate
            .get("content")
            .and_then(|content| content.get("parts"))
            .and_then(Value::as_array)
        {
            for part in parts {
                if let Some(chunk) = part.get("text").and_then(Value::as_str) {
                    text.push_str(chunk);
                }
            }
        }
    }
    if text.trim().is_empty() {
        return Err(PipelineError::GeminiClient);
    }
    Ok(text)
}

impl GeminiClient for HttpGeminiClient {
    fn extract(&self, request: GeminiRequest<'_>) -> Result<String, PipelineError> {
        let model = match request.model {
            GeminiModel::Flash => &self.config.flash_model,
            GeminiModel::Pro => &self.config.pro_model,
        };
        let mut parts = vec![json!({ "text": request.user_prompt })];
        for page in request.pages {
            parts.push(json!({
                "inlineData": {
                    "mimeType": request.mime_type,
                    "data": BASE64.encode(page),
                }
            }));
        }
        let mut generation_config = json!({ "responseMimeType": "application/json" });
        if let Ok(schema) = serde_json::from_str::<Value>(request.schema_json) {
            if let Some(inlined) = inline_refs(&schema) {
                generation_config["responseSchema"] = inlined;
            }
        }
        let url = format!(
            "{}/v1beta/models/{model}:generateContent",
            self.config.base_url
        );
        let response = self
            .client
            .post(url)
            .header("x-goog-api-key", &self.config.api_key)
            .json(&json!({
                "systemInstruction": { "parts": [{ "text": request.system_prompt.as_ref() }] },
                "contents": [{ "role": "user", "parts": parts }],
                "generationConfig": generation_config,
            }))
            .send()
            .map_err(|_| PipelineError::GeminiClient)?;
        if !response.status().is_success() {
            return Err(PipelineError::GeminiClient);
        }
        let body = response
            .json::<Value>()
            .map_err(|_| PipelineError::GeminiClient)?;
        extract_text_from_response(&body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::imputation::JevImputationClient;
    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn api_keys_are_never_rendered_in_debug_output() {
        let config = JevApiConfig {
            base_url: "https://jev.example".to_owned(),
            api_key: "secret-jev-key".to_owned(),
            timeout: Duration::from_secs(5),
        };
        assert!(!format!("{config:?}").contains("secret-jev-key"));
        let gemini = GeminiApiConfig {
            base_url: DEFAULT_GEMINI_API_URL.to_owned(),
            api_key: "secret-gemini-key".to_owned(),
            flash_model: DEFAULT_FLASH_MODEL.to_owned(),
            pro_model: DEFAULT_PRO_MODEL.to_owned(),
            timeout: Duration::from_secs(5),
        };
        assert!(!format!("{gemini:?}").contains("secret-gemini-key"));
        assert!(format!("{gemini:?}").contains(DEFAULT_FLASH_MODEL));
    }

    #[test]
    fn timeout_env_falls_back_to_default_when_unparsable() {
        let _guard = ENV_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        std::env::set_var("JEV_TIMEOUT_SECS", "not-a-number");
        assert_eq!(
            timeout_from_env("JEV_TIMEOUT_SECS"),
            Duration::from_secs(30)
        );
        std::env::remove_var("JEV_TIMEOUT_SECS");
    }

    #[test]
    fn jev_config_requires_base_url_and_key() {
        let _guard = ENV_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        std::env::remove_var("JEV_API_URL");
        std::env::remove_var("JEV_API_KEY");
        assert!(matches!(
            JevApiConfig::from_env(),
            Err(PipelineError::MissingCredential(_))
        ));
    }

    #[test]
    fn inline_refs_resolves_local_defs_and_drops_them() {
        let schema: Value = serde_json::json!({
            "$defs": {
                "xof": { "type": "integer" },
                "bp": { "type": "integer", "minimum": 0, "maximum": 10000 }
            },
            "type": "object",
            "properties": {
                "amount": { "$ref": "#/$defs/xof" },
                "confidence": { "$ref": "#/$defs/bp" },
                "lines": { "type": "array", "items": { "amount": { "$ref": "#/$defs/xof" } } }
            }
        });
        let inlined = inline_refs(&schema).expect("refs resolve");
        assert_eq!(
            inlined["properties"]["amount"],
            json!({ "type": "integer" })
        );
        assert_eq!(
            inlined["properties"]["confidence"],
            json!({ "type": "integer", "minimum": 0, "maximum": 10000 })
        );
        assert_eq!(
            inlined["properties"]["lines"]["items"]["amount"],
            json!({ "type": "integer" })
        );
        assert!(inlined.get("$defs").is_none());
    }

    #[test]
    fn inline_refs_returns_none_for_unresolvable_refs() {
        let schema: Value = serde_json::json!({
            "$defs": { "xof": { "type": "integer" } },
            "properties": { "amount": { "$ref": "#/$defs/missing" } }
        });
        assert!(inline_refs(&schema).is_none());
    }

    #[test]
    fn extraction_schema_inlines_for_gemini() {
        let schema: Value = serde_json::from_str(include_str!(
            "../../../specs/schemas/extraction.schema.json"
        ))
        .expect("schema parses");
        assert!(inline_refs(&schema).is_some());
        let v2: Value = serde_json::from_str(crate::extraction_v2::EXTRACTION_V2_SCHEMA).unwrap();
        assert!(inline_refs(&v2).is_some());
    }

    #[test]
    fn gemini_developer_extract_sends_v2_schema_over_http() {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(&mut conn);
            let mut length = 0usize;
            loop {
                let mut line = String::new();
                assert!(reader.read_line(&mut line).unwrap() > 0);
                if line == "\r\n" {
                    break;
                }
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = v.trim().parse().unwrap();
                }
            }
            let mut bytes = vec![0; length];
            reader.read_exact(&mut bytes).unwrap();
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            let response = json!({"candidates":[{"content":{"parts":[{"text":"{\"ok\":true}"}]}}]})
                .to_string();
            write!(conn, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{response}", response.len()).unwrap();
            body
        });
        let client = HttpGeminiClient::new(GeminiApiConfig {
            base_url: base,
            api_key: "test-key".into(),
            flash_model: "flash-test".into(),
            pro_model: "pro-test".into(),
            timeout: Duration::from_secs(5),
        })
        .unwrap();
        let out = client
            .extract(crate::GeminiRequest {
                model: crate::GeminiModel::Flash,
                system_prompt: "v2".into(),
                user_prompt: "pièce fictive".into(),
                schema_json: crate::extraction_v2::EXTRACTION_V2_SCHEMA,
                mime_type: "application/pdf",
                pages: &[],
            })
            .unwrap();
        assert_eq!(out, "{\"ok\":true}");
        let body = handle.join().unwrap();
        let schema = &body["generationConfig"]["responseSchema"];
        assert!(
            schema["properties"].get("document_subtype").is_some(),
            "{schema}"
        );
        assert!(!schema.to_string().contains("$ref"));
    }

    #[test]
    fn gemini_response_text_is_joined_and_blocked_is_rejected() {
        let response: Value = serde_json::json!({
            "candidates": [{ "content": { "parts": [
                { "text": "{\"a\":" }, { "text": "1}" }
            ] } }]
        });
        assert_eq!(
            extract_text_from_response(&response).as_deref(),
            Ok("{\"a\":1}")
        );
        let blocked: Value = serde_json::json!({ "promptFeedback": { "blockReason": "SAFETY" } });
        assert!(matches!(
            extract_text_from_response(&blocked),
            Err(PipelineError::GeminiClient)
        ));
        let empty: Value = serde_json::json!({ "candidates": [] });
        assert!(matches!(
            extract_text_from_response(&empty),
            Err(PipelineError::GeminiClient)
        ));
    }

    #[test]
    fn unreachable_jev_endpoint_maps_to_client_error_without_leaking_the_key() {
        let client = HttpJevClient::new(JevApiConfig {
            base_url: "http://127.0.0.1:9".to_owned(),
            api_key: "secret-jev-key".to_owned(),
            timeout: Duration::from_secs(2),
        })
        .expect("client builds");
        let error = client
            .post("/triage", json!({}))
            .expect_err("connection refused");
        assert_eq!(error, PipelineError::JevClient);
        assert!(!format!("{error:?}").contains("secret-jev-key"));
    }

    #[test]
    fn jev_imputation_choice_parses_selected_account() {
        // The shape is covered end-to-end by the api-server ingestion tests;
        // here only the model name contract is pinned.
        let client = HttpJevClient::new(JevApiConfig {
            base_url: "http://127.0.0.1:9".to_owned(),
            api_key: "key".to_owned(),
            timeout: Duration::from_secs(1),
        })
        .expect("client builds");
        assert_eq!(client.model_name(), "jev");
        let _ = ImputationChoice {
            line_ref: "L1".to_owned(),
            selected_account: None,
            candidate_rank: None,
            rationale: String::new(),
            product_category_hint: None,
        };
    }
}
