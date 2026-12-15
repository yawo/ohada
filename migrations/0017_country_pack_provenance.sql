-- #110 : provenance Country Pack sur les nouveaux enregistrements.
-- Migration additive uniquement : trois colonnes nullables sur les
-- extractions et sur la proposition initiale (marqueur 0014, non
-- modifié). L'historique garde NULL : aucun UPDATE, aucune
-- réinterprétation des documents déjà traités. Les nouvelles
-- extractions et propositions sont tamponnées à l'insertion avec le
-- pack explicitement résolu (pack_id, pack_version, content_hash).
-- Portable SQLite / PostgreSQL, comme 0013/0014/0016.
ALTER TABLE extractions ADD COLUMN pack_id TEXT;
ALTER TABLE extractions ADD COLUMN pack_version TEXT;
ALTER TABLE extractions ADD COLUMN content_hash TEXT;
ALTER TABLE proposal_hitl_entries ADD COLUMN pack_id TEXT;
ALTER TABLE proposal_hitl_entries ADD COLUMN pack_version TEXT;
ALTER TABLE proposal_hitl_entries ADD COLUMN content_hash TEXT;
