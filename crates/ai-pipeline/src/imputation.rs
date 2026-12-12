use core_accounting::{
    validate_embedding, AccountSearch, AccountSearchError, Candidate, EmbeddingError,
    EmbeddingModel, EmbeddingProvider, JsonAccountCatalog, BGE_M3_MODEL, GEMINI_EMBEDDING_MODEL,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

const IMPUTATION_SCHEMA: &str = include_str!("../../../specs/schemas/imputation.schema.json");
pub const IMPUTATION_PROMPT: &str = include_str!("../../../prompts/imputation_system.md");
pub const IMPUTATION_PROMPT_VERSION: &str = "imputation-v1";

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ImputationError {
    #[error("embedding operation failed")]
    Embedding(#[from] EmbeddingError),
    #[error("account search failed")]
    Search(#[from] AccountSearchError),
    #[error("invalid persisted extraction")]
    InvalidExtraction,
    #[error("extraction contains duplicate or missing line references")]
    InvalidLineReferences,
    #[error("account search returned more than five candidates")]
    TooManyCandidates,
    #[error("account search returned duplicate candidate codes")]
    DuplicateCandidate,
    #[error("selected account is not among the candidates for its line")]
    SelectedAccountNotCandidate,
    #[error("Jev imputation request failed")]
    JevClient,
    #[error("Gemini imputation request failed")]
    GeminiClient,
    #[error("provider returned invalid imputation scores")]
    InvalidScores,
    #[error("imputation schema validation failed at {0}")]
    SchemaValidation(String),
    #[error("imputation serialization failed")]
    Serialization,
    #[error("imputation persistence failed")]
    Persistence,
    #[error("embedding provider model does not match the configured catalog")]
    InvalidEmbeddingModel,
    #[error("embedding model version must not be empty")]
    EmptyEmbeddingModelVersion,
    #[error("embedding catalog cannot be empty")]
    EmptyCatalog,
}

#[derive(Debug, Clone)]
pub struct AccountEmbeddingRecord {
    pub account_code: String,
    pub embedding: Vec<f32>,
    pub model: EmbeddingModel,
}

pub trait AccountEmbeddingRepository {
    /// Atomically replaces the complete catalog index. Implementations must not expose
    /// partial updates or retain vectors from another model version.
    fn replace_catalog_embeddings(
        &self,
        embeddings: &[AccountEmbeddingRecord],
    ) -> Result<(), ImputationError>;
}

pub struct CatalogEmbeddingIndexer<E, R> {
    provider: E,
    repository: R,
}

impl<E: EmbeddingProvider, R: AccountEmbeddingRepository> CatalogEmbeddingIndexer<E, R> {
    pub fn new(provider: E, repository: R) -> Self {
        Self {
            provider,
            repository,
        }
    }

    pub fn index(&self, catalog: &JsonAccountCatalog) -> Result<usize, ImputationError> {
        let model = self.provider.model().clone();
        validate_model(&model)?;
        if catalog.accounts().is_empty() {
            return Err(ImputationError::EmptyCatalog);
        }

        let mut embeddings = Vec::with_capacity(catalog.accounts().len());
        for account in catalog.accounts() {
            let text = format!("{} {}", account.code.as_str(), account.label);
            let vector = self.provider.embed_catalog(&text)?;
            if self.provider.model() != &model {
                return Err(ImputationError::InvalidEmbeddingModel);
            }
            validate_embedding(&vector)?;
            embeddings.push(AccountEmbeddingRecord {
                account_code: account.code.as_str().to_owned(),
                embedding: vector,
                model: model.clone(),
            });
        }
        self.repository.replace_catalog_embeddings(&embeddings)?;
        Ok(embeddings.len())
    }
}

fn validate_model(model: &EmbeddingModel) -> Result<(), ImputationError> {
    if !matches!(model.name.as_str(), BGE_M3_MODEL | GEMINI_EMBEDDING_MODEL) {
        return Err(ImputationError::InvalidEmbeddingModel);
    }
    if model.version.trim().is_empty() {
        return Err(ImputationError::EmptyEmbeddingModelVersion);
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct ImputationRequest {
    pub tenant_id: String,
    pub entry_id: String,
    pub extraction_id: String,
    pub run_id: String,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersistedExtraction {
    pub payload_json: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupplierAccountUsage {
    pub account_code: String,
    pub account_label: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImputationRunRecord {
    pub id: String,
    pub tenant_id: String,
    pub entry_id: String,
    pub line_ref: String,
    pub candidates_json: String,
    pub selected_code: Option<String>,
    pub confidence_bp: u16,
    pub model: String,
    pub prompt_version: String,
    pub output_json: String,
    pub created_at: String,
}

pub trait ImputationRepository {
    /// Load only an extraction owned by `tenant_id`.
    fn load_extraction(
        &self,
        tenant_id: &str,
        extraction_id: &str,
    ) -> Result<PersistedExtraction, ImputationError>;

    /// Return account usage for this supplier, scoped to `tenant_id`.
    fn supplier_history(
        &self,
        tenant_id: &str,
        supplier_name: Option<&str>,
    ) -> Result<Vec<SupplierAccountUsage>, ImputationError>;

    /// Persist all per-line audit rows atomically and with their tenant id.
    fn insert_imputation_runs(
        &self,
        records: &[ImputationRunRecord],
    ) -> Result<(), ImputationError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JevChoice {
    pub selected_account: Option<String>,
    pub rationale: String,
    pub product_category_hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineConfidence {
    pub line_ref: String,
    pub confidence_bp: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JevScore {
    pub line_confidence_bp: Vec<LineConfidence>,
    pub overall_confidence_bp: u16,
    pub tax_risk_flags: Vec<String>,
    pub needs_human_review: bool,
    pub review_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImputationChoice {
    pub line_ref: String,
    pub selected_account: Option<String>,
    pub candidate_rank: Option<u8>,
    pub rationale: String,
    pub product_category_hint: Option<String>,
}

impl<T: JevImputationClient + ?Sized> JevImputationClient for std::sync::Arc<T> {
    fn model_name(&self) -> &str {
        (**self).model_name()
    }

    fn prompt_version(&self) -> &str {
        (**self).prompt_version()
    }

    fn choice(
        &self,
        system_prompt: &'static str,
        line_ref: &str,
        description: &str,
        candidates: &[Candidate],
    ) -> Result<JevChoice, ImputationError> {
        (**self).choice(system_prompt, line_ref, description, candidates)
    }

    fn score(
        &self,
        system_prompt: &'static str,
        extraction: &Value,
        choices: &[ImputationChoice],
    ) -> Result<JevScore, ImputationError> {
        (**self).score(system_prompt, extraction, choices)
    }
}

pub trait JevImputationClient {
    fn model_name(&self) -> &str;

    fn prompt_version(&self) -> &str {
        IMPUTATION_PROMPT_VERSION
    }

    fn choice(
        &self,
        system_prompt: &'static str,
        line_ref: &str,
        description: &str,
        candidates: &[Candidate],
    ) -> Result<JevChoice, ImputationError>;

    fn score(
        &self,
        system_prompt: &'static str,
        extraction: &Value,
        choices: &[ImputationChoice],
    ) -> Result<JevScore, ImputationError>;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImputationDecision {
    pub line_ref: String,
    pub selected_account: Option<String>,
    pub candidate_rank: Option<u8>,
    pub confidence_bp: u16,
    pub rationale: String,
    pub product_category_hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImputationOutput {
    pub schema_version: String,
    pub decisions: Vec<ImputationDecision>,
    pub overall_confidence_bp: u16,
    pub tax_risk_flags: Vec<String>,
    pub needs_human_review: bool,
    pub review_reason: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ImputationResult {
    pub output: ImputationOutput,
    pub records: Vec<ImputationRunRecord>,
}

pub struct ImputationEngine<E, S, J, R> {
    embeddings: E,
    search: S,
    jev: J,
    repository: R,
    confidence_threshold_bp: u16,
}

impl<E, S, J, R> ImputationEngine<E, S, J, R>
where
    E: EmbeddingProvider,
    S: AccountSearch,
    J: JevImputationClient,
    R: ImputationRepository,
{
    pub fn new(embeddings: E, search: S, jev: J, repository: R) -> Self {
        Self {
            embeddings,
            search,
            jev,
            repository,
            confidence_threshold_bp: 8_500,
        }
    }

    pub fn with_confidence_threshold(mut self, threshold_bp: u16) -> Self {
        self.confidence_threshold_bp = threshold_bp.min(10_000);
        self
    }

    pub fn impute(&self, request: &ImputationRequest) -> Result<ImputationResult, ImputationError> {
        let result = self.suggest(request)?;
        self.repository
            .insert_imputation_runs(&result.records)
            .map_err(|_| ImputationError::Persistence)?;
        Ok(result)
    }

    /// Validates and returns suggestions without writing to the ledger.
    pub fn suggest(
        &self,
        request: &ImputationRequest,
    ) -> Result<ImputationResult, ImputationError> {
        self.suggest_with_review(request, false)
    }

    pub fn suggest_with_review(
        &self,
        request: &ImputationRequest,
        force_review: bool,
    ) -> Result<ImputationResult, ImputationError> {
        let model = self.embeddings.model().clone();
        validate_model(&model)?;
        if self.search.model() != &model {
            return Err(ImputationError::InvalidEmbeddingModel);
        }

        let extraction = self
            .repository
            .load_extraction(&request.tenant_id, &request.extraction_id)?;
        let extraction: Value = serde_json::from_str(&extraction.payload_json)
            .map_err(|_| ImputationError::InvalidExtraction)?;
        let lines = extraction["lines"]
            .as_array()
            .ok_or(ImputationError::InvalidExtraction)?;
        if lines.is_empty() {
            return Err(ImputationError::InvalidExtraction);
        }

        let supplier_name = extraction["supplier"]["name"].as_str();
        let history = self
            .repository
            .supplier_history(&request.tenant_id, supplier_name)?;
        let history_text = history
            .iter()
            .map(|usage| format!("{} {}", usage.account_code, usage.account_label))
            .collect::<Vec<_>>()
            .join("; ");

        let mut line_refs = Vec::with_capacity(lines.len());
        let mut candidates_by_line = Vec::with_capacity(lines.len());
        let mut choices = Vec::with_capacity(lines.len());
        for line in lines {
            let line_ref = line_ref(line)?;
            if line_refs.contains(&line_ref) {
                return Err(ImputationError::InvalidLineReferences);
            }
            line_refs.push(line_ref.clone());
            let description = line["description"]
                .as_str()
                .or_else(|| line["label"].as_str())
                .ok_or(ImputationError::InvalidExtraction)?;
            let search_text = format!(
                "Fournisseur: {}. Ligne: {}. Historique fournisseur: {}",
                supplier_name.unwrap_or(""),
                description,
                history_text
            );
            let vector = self.embeddings.embed(&search_text)?;
            if self.embeddings.model() != &model || self.search.model() != &model {
                return Err(ImputationError::InvalidEmbeddingModel);
            }
            validate_embedding(&vector)?;
            let candidates = self.search.top_k(&vector, 5)?;
            validate_candidates(&candidates)?;
            let choice = self
                .jev
                .choice(IMPUTATION_PROMPT, &line_ref, description, &candidates)?;
            let candidate_rank = match choice.selected_account.as_deref() {
                Some(code) => Some(
                    candidates
                        .iter()
                        .position(|candidate| candidate.code == code)
                        .ok_or(ImputationError::SelectedAccountNotCandidate)?
                        as u8
                        + 1,
                ),
                None => None,
            };
            choices.push(ImputationChoice {
                line_ref,
                selected_account: choice.selected_account,
                candidate_rank,
                rationale: choice.rationale,
                product_category_hint: choice.product_category_hint,
            });
            candidates_by_line.push(candidates);
        }

        let score = self.jev.score(IMPUTATION_PROMPT, &extraction, &choices)?;
        if score.overall_confidence_bp > 10_000
            || score
                .line_confidence_bp
                .iter()
                .any(|confidence| confidence.confidence_bp > 10_000)
            || score.line_confidence_bp.len() != choices.len()
        {
            return Err(ImputationError::InvalidScores);
        }
        let mut scored_lines = std::collections::HashSet::with_capacity(choices.len());
        for confidence in &score.line_confidence_bp {
            if !scored_lines.insert(confidence.line_ref.as_str()) {
                return Err(ImputationError::InvalidScores);
            }
            if !choices
                .iter()
                .any(|choice| choice.line_ref == confidence.line_ref)
            {
                return Err(ImputationError::InvalidScores);
            }
        }
        if choices.iter().any(|choice| {
            !score
                .line_confidence_bp
                .iter()
                .any(|confidence| confidence.line_ref == choice.line_ref)
        }) {
            return Err(ImputationError::InvalidScores);
        }

        let decisions = choices
            .iter()
            .map(|choice| {
                let confidence_bp = score
                    .line_confidence_bp
                    .iter()
                    .find(|confidence| confidence.line_ref == choice.line_ref)
                    .map(|confidence| confidence.confidence_bp)
                    .ok_or(ImputationError::InvalidScores)?;
                Ok(ImputationDecision {
                    line_ref: choice.line_ref.clone(),
                    selected_account: choice.selected_account.clone(),
                    candidate_rank: choice.candidate_rank,
                    confidence_bp,
                    rationale: choice.rationale.clone(),
                    product_category_hint: choice.product_category_hint.clone(),
                })
            })
            .collect::<Result<Vec<_>, ImputationError>>()?;

        let forced_review = force_review
            || decisions.iter().any(|decision| {
                decision.selected_account.is_none()
                    || decision.confidence_bp < self.confidence_threshold_bp
            })
            || score.overall_confidence_bp < self.confidence_threshold_bp;
        let output = ImputationOutput {
            schema_version: "1".to_owned(),
            decisions,
            overall_confidence_bp: score.overall_confidence_bp,
            tax_risk_flags: score.tax_risk_flags,
            needs_human_review: score.needs_human_review || forced_review,
            review_reason: if force_review {
                Some(
                    "Vérification de l’extraction nécessaire : devise, montants ou qualité."
                        .to_owned(),
                )
            } else if forced_review && score.review_reason.is_none() {
                Some("Compte non sélectionné ou confiance sous le seuil.".to_owned())
            } else {
                score.review_reason
            },
        };
        let output_value =
            serde_json::to_value(&output).map_err(|_| ImputationError::Serialization)?;
        validate_imputation_schema(&output_value)?;
        validate_candidate_membership(&output, &candidates_by_line)?;
        let output_json =
            serde_json::to_string(&output).map_err(|_| ImputationError::Serialization)?;

        let records = output
            .decisions
            .iter()
            .zip(candidates_by_line.iter())
            .enumerate()
            .map(|(index, (decision, candidates))| {
                let candidates_json = candidates
                    .iter()
                    .map(|candidate| PersistedCandidate {
                        code: &candidate.code,
                        label: &candidate.label,
                        score_bp: score_to_basis_points(candidate.score),
                    })
                    .collect::<Vec<_>>();
                let candidates_json = serde_json::to_string(&candidates_json)
                    .map_err(|_| ImputationError::Serialization)?;
                Ok(ImputationRunRecord {
                    id: format!("{}-{index}", request.run_id),
                    tenant_id: request.tenant_id.clone(),
                    entry_id: request.entry_id.clone(),
                    line_ref: decision.line_ref.clone(),
                    candidates_json,
                    selected_code: decision.selected_account.clone(),
                    confidence_bp: decision.confidence_bp,
                    model: self.jev.model_name().to_owned(),
                    prompt_version: self.jev.prompt_version().to_owned(),
                    output_json: output_json.clone(),
                    created_at: request.created_at.clone(),
                })
            })
            .collect::<Result<Vec<_>, ImputationError>>()?;
        Ok(ImputationResult { output, records })
    }
}

fn line_ref(line: &Value) -> Result<String, ImputationError> {
    if let Some(value) = line["line_ref"].as_str() {
        return Ok(value.to_owned());
    }
    if let Some(value) = line["line_no"].as_u64() {
        return Ok(format!("L{value}"));
    }
    Err(ImputationError::InvalidExtraction)
}

fn validate_candidates(candidates: &[Candidate]) -> Result<(), ImputationError> {
    if candidates.len() > 5 {
        return Err(ImputationError::TooManyCandidates);
    }
    for (index, candidate) in candidates.iter().enumerate() {
        if !candidate.score.is_finite() {
            return Err(ImputationError::Search(AccountSearchError::NonFiniteValue));
        }
        if candidates[..index]
            .iter()
            .any(|previous| previous.code == candidate.code)
        {
            return Err(ImputationError::DuplicateCandidate);
        }
    }
    Ok(())
}

fn validate_candidate_membership(
    output: &ImputationOutput,
    candidates_by_line: &[Vec<Candidate>],
) -> Result<(), ImputationError> {
    for (decision, candidates) in output.decisions.iter().zip(candidates_by_line) {
        match decision.selected_account.as_deref() {
            Some(code) if candidates.iter().any(|candidate| candidate.code == code) => {}
            Some(_) => return Err(ImputationError::SelectedAccountNotCandidate),
            None if decision.candidate_rank.is_none() && output.needs_human_review => {}
            None => {
                return Err(ImputationError::SchemaValidation(
                    "null selected_account requires human review".to_owned(),
                ))
            }
        }
    }
    Ok(())
}

fn validate_imputation_schema(value: &Value) -> Result<(), ImputationError> {
    let schema: Value =
        serde_json::from_str(IMPUTATION_SCHEMA).map_err(|_| ImputationError::Serialization)?;
    let validator =
        jsonschema::validator_for(&schema).map_err(|_| ImputationError::Serialization)?;
    let errors = validator
        .iter_errors(value)
        .map(|error| error.instance_path().to_string())
        .collect::<Vec<_>>();
    if errors.is_empty() {
        Ok(())
    } else {
        Err(ImputationError::SchemaValidation(errors.join(", ")))
    }
}

fn score_to_basis_points(score: f32) -> u16 {
    (score.clamp(0.0, 1.0) * 10_000.0).round() as u16
}

#[derive(Serialize)]
struct PersistedCandidate<'a> {
    code: &'a str,
    label: &'a str,
    score_bp: u16,
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_accounting::{ACCOUNT_EMBEDDING_DIMENSION, BGE_M3_MODEL};
    use std::{cell::RefCell, rc::Rc};

    fn vector() -> Vec<f32> {
        vec![0.1; ACCOUNT_EMBEDDING_DIMENSION]
    }

    #[derive(Clone)]
    struct MockEmbeddings {
        model: EmbeddingModel,
        calls: Rc<RefCell<Vec<String>>>,
    }

    impl EmbeddingProvider for MockEmbeddings {
        fn model(&self) -> &EmbeddingModel {
            &self.model
        }

        fn embed(&self, text: &str) -> Result<Vec<f32>, EmbeddingError> {
            self.calls.borrow_mut().push(text.to_owned());
            Ok(vector())
        }
    }

    #[derive(Clone)]
    struct MockSearch {
        model: EmbeddingModel,
        results: Vec<Candidate>,
    }

    impl AccountSearch for MockSearch {
        fn model(&self) -> &EmbeddingModel {
            &self.model
        }

        fn top_k(
            &self,
            query_embedding: &[f32],
            k: usize,
        ) -> Result<Vec<Candidate>, AccountSearchError> {
            validate_embedding(query_embedding)?;
            let mut candidates = self.results.clone();
            candidates.sort_by(|left, right| {
                right
                    .score
                    .total_cmp(&left.score)
                    .then_with(|| left.code.cmp(&right.code))
            });
            candidates.truncate(k);
            Ok(candidates)
        }
    }

    #[derive(Clone)]
    struct MockJev {
        selected: Option<String>,
        score: u16,
    }

    impl JevImputationClient for MockJev {
        fn model_name(&self) -> &str {
            "jev-test"
        }

        fn choice(
            &self,
            _system_prompt: &'static str,
            _line_ref: &str,
            _description: &str,
            _candidates: &[Candidate],
        ) -> Result<JevChoice, ImputationError> {
            Ok(JevChoice {
                selected_account: self.selected.clone(),
                rationale: "Description de la ligne concordante.".to_owned(),
                product_category_hint: None,
            })
        }

        fn score(
            &self,
            _system_prompt: &'static str,
            _extraction: &Value,
            choices: &[ImputationChoice],
        ) -> Result<JevScore, ImputationError> {
            Ok(JevScore {
                line_confidence_bp: choices
                    .iter()
                    .map(|choice| LineConfidence {
                        line_ref: choice.line_ref.clone(),
                        confidence_bp: self.score,
                    })
                    .collect(),
                overall_confidence_bp: self.score,
                tax_risk_flags: vec!["NONE".to_owned()],
                needs_human_review: false,
                review_reason: None,
            })
        }
    }

    #[derive(Clone, Default)]
    struct MockRepository {
        records: Rc<RefCell<Vec<ImputationRunRecord>>>,
    }

    impl ImputationRepository for MockRepository {
        fn load_extraction(
            &self,
            _tenant_id: &str,
            _extraction_id: &str,
        ) -> Result<PersistedExtraction, ImputationError> {
            Ok(PersistedExtraction {
                payload_json: r#"{"supplier":{"name":"Fournisseur"},"lines":[{"line_ref":"L1","description":"Achat de riz"}]}"#.to_owned(),
            })
        }

        fn supplier_history(
            &self,
            _tenant_id: &str,
            _supplier_name: Option<&str>,
        ) -> Result<Vec<SupplierAccountUsage>, ImputationError> {
            Ok(vec![SupplierAccountUsage {
                account_code: "6011".to_owned(),
                account_label: "Achats de marchandises".to_owned(),
            }])
        }

        fn insert_imputation_runs(
            &self,
            records: &[ImputationRunRecord],
        ) -> Result<(), ImputationError> {
            self.records.borrow_mut().extend_from_slice(records);
            Ok(())
        }
    }

    fn candidates() -> Vec<Candidate> {
        (0..6)
            .map(|index| Candidate {
                code: format!("60{}", index + 1),
                label: format!("Compte {index}"),
                score: 1.0 - index as f32 * 0.1,
            })
            .collect()
    }

    fn engine(
        selected: Option<&str>,
        jev_score: u16,
        repository: MockRepository,
        embedding_calls: Rc<RefCell<Vec<String>>>,
    ) -> ImputationEngine<MockEmbeddings, MockSearch, MockJev, MockRepository> {
        let model = EmbeddingModel::bge_m3("fastembed-4.9.1-model-revision");
        ImputationEngine::new(
            MockEmbeddings {
                model: model.clone(),
                calls: embedding_calls,
            },
            MockSearch {
                model,
                results: candidates(),
            },
            MockJev {
                selected: selected.map(str::to_owned),
                score: jev_score,
            },
            repository,
        )
    }

    fn request() -> ImputationRequest {
        ImputationRequest {
            tenant_id: "tenant-1".to_owned(),
            entry_id: "entry-1".to_owned(),
            extraction_id: "extraction-1".to_owned(),
            run_id: "run-1".to_owned(),
            created_at: "2026-01-01T00:00:00Z".to_owned(),
        }
    }

    #[test]
    fn top_five_are_ordered_and_persisted_with_integer_scores() {
        let repository = MockRepository::default();
        let observer = repository.clone();
        let calls = Rc::new(RefCell::new(Vec::new()));
        let result = engine(Some("601"), 9_000, repository, calls.clone())
            .impute(&request())
            .expect("valid mock imputation");

        assert_eq!(
            calls.borrow().as_slice(),
            ["Fournisseur: Fournisseur. Ligne: Achat de riz. Historique fournisseur: 6011 Achats de marchandises"]
        );
        assert_eq!(
            result.records[0].candidates_json,
            r#"[{"code":"601","label":"Compte 0","score_bp":10000},{"code":"602","label":"Compte 1","score_bp":9000},{"code":"603","label":"Compte 2","score_bp":8000},{"code":"604","label":"Compte 3","score_bp":7000},{"code":"605","label":"Compte 4","score_bp":6000}]"#
        );
        assert_eq!(result.records[0].tenant_id, "tenant-1");
        assert_eq!(result.records[0].confidence_bp, 9_000);
        assert_eq!(observer.records.borrow().len(), 1);
        assert_eq!(result.output.decisions[0].candidate_rank, Some(1));
        assert!(!result.output.needs_human_review);
    }

    #[test]
    fn rejects_a_choice_outside_the_top_five() {
        let calls = Rc::new(RefCell::new(Vec::new()));
        assert_eq!(
            engine(Some("606"), 9_000, MockRepository::default(), calls)
                .impute(&request())
                .err(),
            Some(ImputationError::SelectedAccountNotCandidate)
        );
    }

    #[test]
    fn null_choice_always_requires_human_review() {
        let calls = Rc::new(RefCell::new(Vec::new()));
        let result = engine(None, 9_500, MockRepository::default(), calls)
            .impute(&request())
            .expect("null account is a valid review outcome");

        assert_eq!(result.output.decisions[0].selected_account, None);
        assert_eq!(result.output.decisions[0].candidate_rank, None);
        assert!(result.output.needs_human_review);
    }

    #[test]
    fn indexing_replaces_the_catalog_once_with_one_model_version() {
        #[derive(Default)]
        struct IndexRepository(Rc<RefCell<Vec<AccountEmbeddingRecord>>>);

        impl AccountEmbeddingRepository for IndexRepository {
            fn replace_catalog_embeddings(
                &self,
                embeddings: &[AccountEmbeddingRecord],
            ) -> Result<(), ImputationError> {
                self.0.borrow_mut().extend_from_slice(embeddings);
                Ok(())
            }
        }

        let catalog =
            JsonAccountCatalog::from_json(include_str!("../../../specs/syscohada_accounts.json"))
                .expect("valid repository catalog");
        let records = IndexRepository::default();
        let observer = records.0.clone();
        let provider = MockEmbeddings {
            model: EmbeddingModel {
                name: BGE_M3_MODEL.to_owned(),
                version: "fastembed-4.9.1-model-revision".to_owned(),
            },
            calls: Rc::new(RefCell::new(Vec::new())),
        };
        let count = CatalogEmbeddingIndexer::new(provider, records)
            .index(&catalog)
            .expect("catalog indexing succeeds");

        assert_eq!(count, catalog.accounts().len());
        assert!(observer.borrow().iter().all(|record| {
            record.model == EmbeddingModel::bge_m3("fastembed-4.9.1-model-revision")
                && record.embedding.len() == ACCOUNT_EMBEDDING_DIMENSION
        }));
    }
}
