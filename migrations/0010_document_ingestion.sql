-- 0010_document_ingestion.sql : erreur de traitement persistee avec le document (#36).
-- `POST /documents` persiste ici le message d'erreur du pipeline ; le statut
-- derive `ERROR` quand cette colonne est non nulle (cf. `crates/api-server/src/ingestion.rs`).
-- Pas de statut `ERROR` dans le CHECK de `triage_status` : l'erreur n'est pas un
-- etat de triage, c'est un diagnostic attache au document.
ALTER TABLE source_documents ADD COLUMN error_message TEXT;
