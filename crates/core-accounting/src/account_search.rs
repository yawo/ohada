use thiserror::Error;

pub const ACCOUNT_EMBEDDING_DIMENSION: usize = 1024;
pub const BGE_M3_MODEL: &str = "BAAI/bge-m3";
pub const GEMINI_EMBEDDING_MODEL: &str = "gemini-embedding-001";
pub const BGE_M3_MAX_TOKENS: usize = 8192;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmbeddingModel {
    pub name: String,
    pub version: String,
}

impl EmbeddingModel {
    pub fn bge_m3(version: impl Into<String>) -> Self {
        Self {
            name: BGE_M3_MODEL.to_owned(),
            version: version.into(),
        }
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum EmbeddingError {
    #[error("embedding provider failed")]
    Provider,
    #[error("embedding model must be {expected}, got {actual}")]
    InvalidModel {
        expected: &'static str,
        actual: String,
    },
    #[error("embedding model version must not be empty")]
    EmptyModelVersion,
    #[error(transparent)]
    InvalidEmbedding(#[from] AccountSearchError),
}

/// Produces fixed-dimension vectors. Query and catalog vectors must share a model identity.
pub trait EmbeddingProvider {
    fn model(&self) -> &EmbeddingModel;

    fn embed(&self, text: &str) -> Result<Vec<f32>, EmbeddingError>;

    fn embed_catalog(&self, text: &str) -> Result<Vec<f32>, EmbeddingError> {
        self.embed(text)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub code: String,
    pub label: String,
    pub score: f32,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum AccountSearchError {
    #[error("account embedding must have {expected} dimensions, got {actual}")]
    InvalidDimension { expected: usize, actual: usize },
    #[error("account embedding contains a non-finite value")]
    NonFiniteValue,
    #[error("account embedding has zero norm")]
    ZeroNorm,
}

/// Searches the account catalog using fixed-size model embeddings.
pub trait AccountSearch {
    fn model(&self) -> &EmbeddingModel;

    fn top_k(
        &self,
        query_embedding: &[f32],
        k: usize,
    ) -> Result<Vec<Candidate>, AccountSearchError>;
}

pub fn validate_embedding(embedding: &[f32]) -> Result<(), AccountSearchError> {
    if embedding.len() != ACCOUNT_EMBEDDING_DIMENSION {
        return Err(AccountSearchError::InvalidDimension {
            expected: ACCOUNT_EMBEDDING_DIMENSION,
            actual: embedding.len(),
        });
    }
    if embedding.iter().any(|value| !value.is_finite()) {
        return Err(AccountSearchError::NonFiniteValue);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct InMemoryAccountSearch {
        entries: Vec<(Candidate, Vec<f32>)>,
    }

    impl InMemoryAccountSearch {
        fn fake_fixture() -> Self {
            let mut first = vec![0.0; ACCOUNT_EMBEDDING_DIMENSION];
            first[0] = 1.0;
            let mut second = vec![0.0; ACCOUNT_EMBEDDING_DIMENSION];
            second[0] = 0.8;
            second[1] = 0.6;
            let mut third = vec![0.0; ACCOUNT_EMBEDDING_DIMENSION];
            third[1] = 1.0;

            Self {
                entries: vec![
                    (
                        Candidate {
                            code: "FAKE-001".into(),
                            label: "Fake fixture: first account".into(),
                            score: 0.0,
                        },
                        first,
                    ),
                    (
                        Candidate {
                            code: "FAKE-002".into(),
                            label: "Fake fixture: second account".into(),
                            score: 0.0,
                        },
                        second,
                    ),
                    (
                        Candidate {
                            code: "FAKE-003".into(),
                            label: "Fake fixture: third account".into(),
                            score: 0.0,
                        },
                        third,
                    ),
                ],
            }
        }
    }

    impl AccountSearch for InMemoryAccountSearch {
        fn model(&self) -> &EmbeddingModel {
            static MODEL: std::sync::OnceLock<EmbeddingModel> = std::sync::OnceLock::new();
            MODEL.get_or_init(|| EmbeddingModel::bge_m3("test"))
        }

        fn top_k(
            &self,
            query_embedding: &[f32],
            k: usize,
        ) -> Result<Vec<Candidate>, AccountSearchError> {
            validate_embedding(query_embedding)?;
            let query_norm = query_embedding
                .iter()
                .map(|value| value * value)
                .sum::<f32>()
                .sqrt();
            let mut candidates = self
                .entries
                .iter()
                .map(|(candidate, embedding)| {
                    let dot = query_embedding
                        .iter()
                        .zip(embedding)
                        .map(|(query, value)| query * value)
                        .sum::<f32>();
                    let norm = embedding
                        .iter()
                        .map(|value| value * value)
                        .sum::<f32>()
                        .sqrt();
                    let mut candidate = candidate.clone();
                    candidate.score = if query_norm == 0.0 || norm == 0.0 {
                        0.0
                    } else {
                        dot / (query_norm * norm)
                    };
                    candidate
                })
                .collect::<Vec<_>>();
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

    #[test]
    fn in_memory_search_returns_the_expected_top_two_fake_accounts() {
        let search = InMemoryAccountSearch::fake_fixture();
        let mut query = vec![0.0; ACCOUNT_EMBEDDING_DIMENSION];
        query[0] = 1.0;

        let results = search.top_k(&query, 2).expect("valid fake embedding");

        assert_eq!(
            results
                .iter()
                .map(|candidate| candidate.code.as_str())
                .collect::<Vec<_>>(),
            ["FAKE-001", "FAKE-002"]
        );
        assert!((results[1].score - 0.8).abs() < f32::EPSILON);
    }

    #[test]
    fn rejects_embeddings_with_the_wrong_dimension() {
        let search = InMemoryAccountSearch::fake_fixture();

        assert_eq!(
            search.top_k(&[0.0; 3], 2),
            Err(AccountSearchError::InvalidDimension {
                expected: ACCOUNT_EMBEDDING_DIMENSION,
                actual: 3,
            })
        );
    }
}
