-- Suggested accounts are evidence attached to an extraction, not ledger entries.
CREATE TABLE document_imputation_suggestions (
  extraction_id TEXT PRIMARY KEY,
  tenant_id TEXT NOT NULL,
  decision_model TEXT NOT NULL,
  embedding_model TEXT NOT NULL,
  embedding_version TEXT NOT NULL,
  prompt_version TEXT NOT NULL,
  output_json TEXT NOT NULL,
  candidates_json TEXT NOT NULL,
  created_at TEXT NOT NULL,
  FOREIGN KEY (tenant_id, extraction_id) REFERENCES extractions(tenant_id, id)
);
