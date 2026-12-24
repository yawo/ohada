//! Model outputs are observations about an extraction, never ledger mutations.

use ai_pipeline::{
    decisions::GeminiDecisions,
    imputation::{
        AccountEmbeddingRecord, AccountEmbeddingRepository, CatalogEmbeddingIndexer,
        ImputationEngine, ImputationError, ImputationRepository, ImputationRequest,
        ImputationRunRecord, PersistedExtraction, SupplierAccountUsage,
    },
    vertex::VertexGemini,
};
use core_accounting::{
    validate_embedding, AccountSearch, AccountSearchError, Candidate, EmbeddingModel,
    EmbeddingProvider, JsonAccountCatalog,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::AnyPool;
use std::{path::Path, sync::Arc};

#[derive(Serialize, Deserialize)]
struct CatalogSnapshot {
    schema_version: u8,
    catalog_sha256: String,
    embedding_model: String,
    embedding_version: String,
    rows: Vec<SnapshotRow>,
}

#[derive(Serialize, Deserialize)]
struct SnapshotRow {
    account_code: String,
    embedding: Vec<f32>,
}

struct CollectCatalog<'a> {
    digest: String,
    snapshot: &'a std::sync::Mutex<Option<CatalogSnapshot>>,
}

impl AccountEmbeddingRepository for CollectCatalog<'_> {
    fn replace_catalog_embeddings(
        &self,
        rows: &[AccountEmbeddingRecord],
    ) -> Result<(), ImputationError> {
        let model = &rows.first().ok_or(ImputationError::EmptyCatalog)?.model;
        *self
            .snapshot
            .lock()
            .map_err(|_| ImputationError::Persistence)? = Some(CatalogSnapshot {
            schema_version: 1,
            catalog_sha256: self.digest.clone(),
            embedding_model: model.name.clone(),
            embedding_version: model.version.clone(),
            rows: rows
                .iter()
                .map(|r| SnapshotRow {
                    account_code: r.account_code.clone(),
                    embedding: r.embedding.clone(),
                })
                .collect(),
        });
        Ok(())
    }
}

fn catalog_from_path(
    path: &Path,
) -> Result<(JsonAccountCatalog, String), ai_pipeline::PipelineError> {
    const ERROR: ai_pipeline::PipelineError =
        ai_pipeline::PipelineError::VertexConfig("OHADA_VERTEX_CATALOG_PATH");
    let text = std::fs::read_to_string(path).map_err(|_| ERROR)?;
    let catalog = JsonAccountCatalog::from_json(&text).map_err(|_| ERROR)?;
    if !catalog.is_verified() || catalog.accounts().is_empty() {
        return Err(ai_pipeline::PipelineError::VertexConfig(
            "catalog must be marked verified and non-empty",
        ));
    }
    Ok((catalog, format!("{:x}", Sha256::digest(text))))
}

/// Explicit one-off operation; makes billable Vertex calls using the canonical catalog only.
pub fn build_vertex_catalog_snapshot(catalog_path: &Path) -> anyhow::Result<String> {
    let (catalog, digest) = catalog_from_path(catalog_path)?;
    let vertex = VertexGemini::from_env()?;
    let slot = std::sync::Mutex::new(None);
    CatalogEmbeddingIndexer::new(
        Provider(&vertex),
        CollectCatalog {
            digest,
            snapshot: &slot,
        },
    )
    .index(&catalog)?;
    let snapshot = slot
        .into_inner()
        .ok()
        .flatten()
        .ok_or(ImputationError::Persistence)?;
    Ok(serde_json::to_string(&snapshot)?)
}

fn snapshot_records(
    catalog: &JsonAccountCatalog,
    digest: &str,
    model: &EmbeddingModel,
    snapshot: CatalogSnapshot,
) -> Result<Vec<AccountEmbeddingRecord>, ImputationError> {
    if snapshot.schema_version != 1
        || snapshot.catalog_sha256 != digest
        || snapshot.embedding_model != model.name
        || snapshot.embedding_version != model.version
        || snapshot.rows.len() != catalog.accounts().len()
    {
        return Err(ImputationError::InvalidEmbeddingModel);
    }
    let mut rows: std::collections::HashMap<_, _> = snapshot
        .rows
        .into_iter()
        .map(|r| (r.account_code, r.embedding))
        .collect();
    catalog
        .accounts()
        .iter()
        .map(|account| {
            let vector = rows
                .remove(account.code.as_str())
                .ok_or(ImputationError::InvalidEmbeddingModel)?;
            validate_embedding(&vector)?;
            if !vector.iter().any(|x| *x != 0.0) {
                return Err(AccountSearchError::ZeroNorm.into());
            }
            Ok(AccountEmbeddingRecord {
                account_code: account.code.as_str().into(),
                embedding: vector,
                model: model.clone(),
            })
        })
        .collect()
}

struct Search<'a> {
    model: &'a EmbeddingModel,
    records: &'a [AccountEmbeddingRecord],
    catalog: &'a JsonAccountCatalog,
    invoice_type: &'a str,
}

impl AccountSearch for Search<'_> {
    fn model(&self) -> &EmbeddingModel {
        self.model
    }

    fn top_k(&self, query: &[f32], k: usize) -> Result<Vec<Candidate>, AccountSearchError> {
        validate_embedding(query)?;
        let norm = |vector: &[f32]| {
            vector
                .iter()
                .map(|v| f64::from(*v).powi(2))
                .sum::<f64>()
                .sqrt()
        };
        let query_norm = norm(query);
        if query_norm == 0.0 {
            return Err(AccountSearchError::ZeroNorm);
        }
        let eligible = |class| match self.invoice_type {
            "PURCHASE_INVOICE" => matches!(class, 2 | 3 | 6),
            "SALES_INVOICE" => class == 7,
            _ => false,
        };
        let mut candidates = Vec::new();
        for record in self.records {
            let Some(account) = self.catalog.accounts().iter().find(|a| {
                a.code.as_str() == record.account_code && a.is_postable && eligible(a.class)
            }) else {
                continue;
            };
            let vector_norm = norm(&record.embedding);
            if vector_norm == 0.0 {
                return Err(AccountSearchError::ZeroNorm);
            }
            let dot: f64 = query
                .iter()
                .zip(&record.embedding)
                .map(|(a, b)| f64::from(*a) * f64::from(*b))
                .sum();
            candidates.push(Candidate {
                code: record.account_code.clone(),
                label: account.label.clone(),
                score: (dot / (query_norm * vector_norm)).clamp(-1.0, 1.0) as f32,
            });
        }
        candidates.sort_by(|a, b| {
            b.score
                .total_cmp(&a.score)
                .then_with(|| a.code.cmp(&b.code))
        });
        candidates.truncate(k);
        Ok(candidates)
    }
}

struct Extraction<'a> {
    tenant: &'a str,
    id: &'a str,
    payload: String,
}

impl ImputationRepository for Extraction<'_> {
    fn load_extraction(
        &self,
        tenant_id: &str,
        extraction_id: &str,
    ) -> Result<PersistedExtraction, ImputationError> {
        if tenant_id != self.tenant || extraction_id != self.id {
            return Err(ImputationError::InvalidExtraction);
        }
        Ok(PersistedExtraction {
            payload_json: self.payload.clone(),
        })
    }

    fn supplier_history(
        &self,
        _: &str,
        _: Option<&str>,
    ) -> Result<Vec<SupplierAccountUsage>, ImputationError> {
        // No verified supplier identity or authorization to include tenant history in this preview.
        Ok(Vec::new())
    }

    fn insert_imputation_runs(&self, _: &[ImputationRunRecord]) -> Result<(), ImputationError> {
        Err(ImputationError::Persistence)
    }
}

impl<T: EmbeddingProvider + ?Sized> EmbeddingProvider for Provider<'_, T> {
    fn model(&self) -> &EmbeddingModel {
        self.0.model()
    }
    fn embed(&self, text: &str) -> Result<Vec<f32>, core_accounting::EmbeddingError> {
        self.0.embed(text)
    }
    fn embed_catalog(&self, text: &str) -> Result<Vec<f32>, core_accounting::EmbeddingError> {
        self.0.embed_catalog(text)
    }
}

struct Provider<'a, T: ?Sized>(&'a T);

pub(crate) struct SuggestionStage<P = VertexGemini, D = GeminiDecisions> {
    provider: Arc<P>,
    decisions: Arc<D>,
    catalog: Arc<JsonAccountCatalog>,
    index: Arc<[AccountEmbeddingRecord]>,
    /// Registre de packs injecté (#111, tests) ; `None` = embarqués.
    pack_resolver: Option<Arc<core_accounting::country_pack::CountryPackResolver>>,
}

struct Suggestion {
    model: String,
    embedding: EmbeddingModel,
    prompt: String,
    output: String,
    candidates: String,
}

impl<P: EmbeddingProvider, D: ai_pipeline::imputation::JevImputationClient> SuggestionStage<P, D> {
    pub(crate) fn new(
        provider: Arc<P>,
        decisions: Arc<D>,
        catalog: JsonAccountCatalog,
        index: Vec<AccountEmbeddingRecord>,
    ) -> Self {
        Self {
            provider,
            decisions,
            catalog: Arc::new(catalog),
            index: index.into(),
            pack_resolver: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_pack_resolver(
        mut self,
        resolver: Arc<core_accounting::country_pack::CountryPackResolver>,
    ) -> Self {
        self.pack_resolver = Some(resolver);
        self
    }

    fn suggest(
        &self,
        request: &ImputationRequest,
        mut payload: Value,
        country: &str,
        threshold: u16,
    ) -> Result<Suggestion, ImputationError> {
        // v2 (#113) : vue d'imputation explicite depuis le
        // normalisé, étiquetée v2, jamais déguisée en brut v1.
        if payload["extraction_schema_version"] == "2" {
            let extraction = &payload["normalized"]["extraction"];
            let flags: Vec<Value> = payload["normalized"]["validation"]["flags"]
                .as_array()
                .map(|flags| flags.iter().map(|flag| flag["code"].clone()).collect())
                .unwrap_or_default();
            payload = json!({
                "extraction_schema_version": "2",
                "document_type": extraction["document_type"],
                "currency": extraction["currency"],
                "supplier": {},
                "lines": extraction["lines"],
                "totals": {"arithmetic_consistent": matches!(
                    payload["normalized"]["validation"]["totals_check"].as_str(),
                    Some("CONSISTENT" | "WITHIN_TOLERANCE")
                )},
                "quality": {"flags": flags},
            });
        }
        // Minimize sensitive context outside the document extraction step.
        if let Some(supplier) = payload["supplier"].as_object_mut() {
            supplier.remove("name");
        }
        payload["tenant_country"] = json!(country);
        let invoice_type = payload["document_type"]
            .as_str()
            .ok_or(ImputationError::InvalidExtraction)?;
        // Keep synchronous provider fan-out bounded. Multi-line batches need a worker.
        const MAX_PREVIEW_LINES: usize = 20;
        if payload["lines"]
            .as_array()
            .map_or(true, |lines| lines.len() > MAX_PREVIEW_LINES)
        {
            return Err(ImputationError::InvalidExtraction);
        }
        let records = &self.index;
        let model = self.provider.model();
        if records.iter().any(|record| &record.model != model) {
            return Err(ImputationError::InvalidEmbeddingModel);
        }
        let unsafe_amounts = payload["currency"] != "XOF"
            || payload["totals"]["arithmetic_consistent"] != true
            || payload["quality"]["flags"]
                .as_array()
                .is_some_and(|flags| !flags.is_empty());
        let repo = Extraction {
            tenant: &request.tenant_id,
            id: &request.extraction_id,
            payload: payload.to_string(),
        };
        let search = Search {
            model,
            records,
            catalog: &self.catalog,
            invoice_type,
        };
        let result = ImputationEngine::new(
            Provider(self.provider.as_ref()),
            search,
            self.decisions.clone(),
            repo,
        )
        .with_confidence_threshold(threshold)
        .suggest_with_review(request, unsafe_amounts)?;
        let first = result
            .records
            .first()
            .ok_or(ImputationError::InvalidExtraction)?;
        let mut candidates = Vec::with_capacity(result.records.len());
        for row in &result.records {
            let choices: Value = serde_json::from_str(&row.candidates_json)
                .map_err(|_| ImputationError::Serialization)?;
            candidates.push(json!({"line_ref":row.line_ref, "candidates":choices}));
        }
        Ok(Suggestion {
            model: first.model.clone(),
            embedding: model.clone(),
            prompt: first.prompt_version.clone(),
            output: first.output_json.clone(),
            candidates: json!(candidates).to_string(),
        })
    }
}

impl SuggestionStage<VertexGemini, GeminiDecisions> {
    pub(crate) fn from_env(
        provider: Arc<VertexGemini>,
        decisions: Arc<GeminiDecisions>,
    ) -> Result<Self, ai_pipeline::PipelineError> {
        use ai_pipeline::PipelineError;
        let path = std::env::var("OHADA_VERTEX_CATALOG_PATH")
            .map_err(|_| PipelineError::MissingCredential("OHADA_VERTEX_CATALOG_PATH"))?;
        let (catalog, digest) = catalog_from_path(Path::new(&path))?;
        let path = std::env::var("OHADA_VERTEX_INDEX_PATH")
            .map_err(|_| PipelineError::MissingCredential("OHADA_VERTEX_INDEX_PATH"))?;
        let text = std::fs::read_to_string(path)
            .map_err(|_| PipelineError::VertexConfig("OHADA_VERTEX_INDEX_PATH"))?;
        let snapshot = serde_json::from_str(&text)
            .map_err(|_| PipelineError::VertexConfig("OHADA_VERTEX_INDEX_PATH"))?;
        let index =
            snapshot_records(&catalog, &digest, provider.model(), snapshot).map_err(|_| {
                PipelineError::VertexConfig(
                    "catalog index is incomplete, invalid, or from a different catalog/model",
                )
            })?;
        Ok(Self::new(provider, decisions, catalog, index))
    }
}

impl<
        P: EmbeddingProvider + Send + Sync + 'static,
        D: ai_pipeline::imputation::JevImputationClient + Send + Sync + 'static,
    > crate::ingestion::EntryStage for SuggestionStage<P, D>
{
    #[allow(clippy::too_many_arguments)]
    fn process<'a>(
        &'a self,
        pool: &'a AnyPool,
        tenant_id: &'a str,
        document_id: &'a str,
        extraction_id: &'a str,
        payload: &'a Value,
        confidence_bp: u16,
        country: core_accounting::CountryCode,
        settings: core_accounting::TenantHitlSettings,
        now: &'a str,
    ) -> crate::ingestion::EntryStageFuture<'a> {
        Box::pin(async move {
            // Collection indispensable v2 illisible/absente
            // (lignes vides au normalisé) : l'imputation ne peut
            // rien suggérer et échouerait avant l'évaluation.
            // Évaluation directe sans suggestion : refus dur
            // chemin + motif, tri BLOCKED, aucune écriture.
            if crate::ingestion::v2_indispensable_collection_block(payload) {
                return crate::ingestion::send_proposal_to_hitl_with_resolver(
                    pool,
                    tenant_id,
                    document_id,
                    extraction_id,
                    payload,
                    &json!({ "output": { "decisions": [] } }),
                    country,
                    confidence_bp,
                    now,
                    self.pack_resolver.as_deref(),
                )
                .await;
            }
            let request = ImputationRequest {
                tenant_id: tenant_id.into(),
                extraction_id: extraction_id.into(),
                entry_id: String::new(),
                run_id: extraction_id.into(),
                created_at: now.into(),
            };
            let stage = Self {
                provider: self.provider.clone(),
                decisions: self.decisions.clone(),
                catalog: self.catalog.clone(),
                index: self.index.clone(),
                pack_resolver: self.pack_resolver.clone(),
            };
            let payload_for_suggest = payload.clone();
            let country_code = match country {
                core_accounting::CountryCode::Ci => "CI",
                core_accounting::CountryCode::Tg => "TG",
                core_accounting::CountryCode::Sn => "SN",
            };
            let suggestion = tokio::task::spawn_blocking(move || {
                stage.suggest(
                    &request,
                    payload_for_suggest,
                    country_code,
                    settings.confidence_threshold_bp,
                )
            })
            .await
            .map_err(|_| crate::ApiError::internal())?
            .map_err(|_| crate::ApiError::internal())?;
            let inserted = sqlx::query("INSERT INTO document_imputation_suggestions (extraction_id, tenant_id, decision_model, \
                embedding_model, embedding_version, prompt_version, output_json, candidates_json, created_at) \
                VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9)")
                .bind(extraction_id).bind(tenant_id).bind(&suggestion.model).bind(&suggestion.embedding.name)
                .bind(&suggestion.embedding.version).bind(&suggestion.prompt).bind(&suggestion.output)
                .bind(&suggestion.candidates).bind(now).execute(pool).await;
            // Double soumission de la même extraction : la suggestion
            // persistée fait foi, l'envoi HITL ci-dessous est idempotent.
            let suggestion_value = match inserted {
                Ok(_) => {
                    let output: Value = serde_json::from_str(&suggestion.output)
                        .map_err(|_| crate::ApiError::internal())?;
                    json!({ "output": output })
                }
                Err(error) if crate::is_unique_violation(&error) => {
                    load(pool, tenant_id, extraction_id)
                        .await?
                        .ok_or_else(crate::ApiError::internal)?
                }
                Err(error) => return Err(error.into()),
            };
            if payload["document_type"] != "PURCHASE_INVOICE" {
                return Ok(None);
            }
            crate::ingestion::send_proposal_to_hitl_with_resolver(
                pool,
                tenant_id,
                document_id,
                extraction_id,
                payload,
                &suggestion_value,
                country,
                confidence_bp,
                now,
                self.pack_resolver.as_deref(),
            )
            .await
        })
    }
}

pub(crate) async fn load(
    pool: &AnyPool,
    tenant_id: &str,
    extraction_id: &str,
) -> Result<Option<Value>, crate::ApiError> {
    use sqlx::Row;
    let row = sqlx::query(
        "SELECT decision_model, embedding_model, embedding_version, prompt_version, \
        output_json, candidates_json, created_at FROM document_imputation_suggestions \
        WHERE tenant_id = $1 AND extraction_id = $2",
    )
    .bind(tenant_id)
    .bind(extraction_id)
    .fetch_optional(pool)
    .await?;
    row.map(|row| {
        let output: Value = serde_json::from_str(row.try_get::<&str, _>("output_json")?)
            .map_err(|_| crate::ApiError::internal())?;
        let candidates: Value = serde_json::from_str(row.try_get::<&str, _>("candidates_json")?)
            .map_err(|_| crate::ApiError::internal())?;
        Ok(json!({"decision_model":row.try_get::<String,_>("decision_model")?,
            "embedding_model":row.try_get::<String,_>("embedding_model")?, "embedding_version":row.try_get::<String,_>("embedding_version")?,
            "prompt_version":row.try_get::<String,_>("prompt_version")?, "output":output, "candidates_by_line":candidates,
            "created_at":row.try_get::<String,_>("created_at")?}))
    }).transpose()
}

#[cfg(test)]
mod tests {
    use super::*;

    const CATALOG: &str = r#"{"schema_version":1,"verified":true,"verification_note":"test fixture","accounts":[
        {"code":"601","label":"Achats fictifs","class":6,"normal_balance":"DEBIT","system":"NORMAL","is_postable":true,"source":{"page":"1"}},
        {"code":"602","label":"Achats fictifs bis","class":6,"normal_balance":"DEBIT","system":"NORMAL","is_postable":true,"source":{"page":"1"}}
    ]}"#;

    fn snapshot(model: &EmbeddingModel) -> CatalogSnapshot {
        CatalogSnapshot {
            schema_version: 1,
            catalog_sha256: "test-digest".into(),
            embedding_model: model.name.clone(),
            embedding_version: model.version.clone(),
            rows: ["601", "602"]
                .into_iter()
                .map(|account_code| SnapshotRow {
                    account_code: account_code.into(),
                    embedding: vec![0.2; 1024],
                })
                .collect(),
        }
    }

    #[test]
    fn snapshot_requires_exact_catalog_model_version_and_every_valid_vector() {
        let catalog = JsonAccountCatalog::from_json(CATALOG).unwrap();
        let model = EmbeddingModel {
            name: core_accounting::GEMINI_EMBEDDING_MODEL.into(),
            version: "test-version".into(),
        };
        assert_eq!(
            snapshot_records(&catalog, "test-digest", &model, snapshot(&model))
                .unwrap()
                .len(),
            2
        );
        assert!(snapshot_records(&catalog, "other-digest", &model, snapshot(&model)).is_err());
        assert!(snapshot_records(
            &catalog,
            "test-digest",
            &model,
            snapshot(&EmbeddingModel::bge_m3("test-version"))
        )
        .is_err());
        let mut bad = snapshot(&model);
        bad.embedding_version = "other-version".into();
        assert!(snapshot_records(&catalog, "test-digest", &model, bad).is_err());
        let mut bad = snapshot(&model);
        bad.rows[0].account_code = "602".into();
        assert!(snapshot_records(&catalog, "test-digest", &model, bad).is_err());
        let mut bad = snapshot(&model);
        bad.rows[0].embedding.pop();
        assert!(snapshot_records(&catalog, "test-digest", &model, bad).is_err());
        let mut bad = snapshot(&model);
        bad.rows[0].embedding.fill(0.0);
        assert!(snapshot_records(&catalog, "test-digest", &model, bad).is_err());
    }
}
