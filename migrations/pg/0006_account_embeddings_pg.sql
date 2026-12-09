CREATE EXTENSION IF NOT EXISTS vector;

CREATE TABLE account_embeddings (
  account_code   TEXT PRIMARY KEY REFERENCES accounts(code),
  embedding      vector(1024) NOT NULL,
  model          TEXT NOT NULL,
  model_version  TEXT NOT NULL
);

-- HNSW needs no training and handles incremental catalog updates.
CREATE INDEX idx_account_embeddings_hnsw
  ON account_embeddings USING hnsw (embedding vector_cosine_ops);
