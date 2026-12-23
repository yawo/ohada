-- #113 : activation extraction v2, migration additive uniquement.
-- Le brut v2 vit dans extractions.payload_json (schema_version='2',
-- append-only comme v1) ; le normalisé versionné vit séparément
-- dans extraction_normalized_v2, avec le triplet du pack de
-- fragments, distinct du triplet Country Pack déjà porté par
-- extractions (0017). Aucun retraitement du stock, aucun UPDATE.
-- document_subtype persiste la sélection explicite du tri (#113)
-- pour la reprise sans re-tri. Portable SQLite / PostgreSQL.
ALTER TABLE source_documents ADD COLUMN document_subtype TEXT;
CREATE TABLE extraction_normalized_v2 (
  extraction_id TEXT PRIMARY KEY,
  tenant_id TEXT NOT NULL,
  record_schema_version TEXT NOT NULL,
  normalized_json TEXT NOT NULL,
  fragment_pack_id TEXT NOT NULL,
  fragment_pack_version TEXT NOT NULL,
  fragment_content_hash TEXT NOT NULL,
  created_at TEXT NOT NULL,
  FOREIGN KEY (tenant_id, extraction_id) REFERENCES extractions(tenant_id, id)
);
