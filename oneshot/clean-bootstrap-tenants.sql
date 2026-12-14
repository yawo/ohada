-- clean-bootstrap-tenants.sql — suppression complète bootstrap, bootstrap2, togo-test
-- Connexion : gcloud sql connect ohada-pg --user=ohada --database=ohada --project=crmhotep-482020
-- Puis : \i clean-bootstrap-tenants.sql   (ou coller le contenu)
-- Aucune FK n'a de ON DELETE CASCADE : ordre enfants -> parents obligatoire.
-- Tables append-only (trigger forbid_change) : audit_log, extractions,
-- imputation_runs, exemption_traces, hitl_reasons, statement_line_match_events,
-- statement_line_unmatch_audits, match_suggestions + guards DELETE sur
-- journal_entries/journal_lines/hitl_tasks/statement_lines.
-- => désactivation temporaire des triggers dans la transaction (droits owner requis).
-- Si une commande échoue : ROLLBACK; rien n'est supprimé.
-- lancement: gcloud sql connect ohada-pg --user=ohada --database=ohada --project=crmhotep-482020
--           \i clean-bootstrap-tenants.sql
-- ===== 0. Vérification AVANT (lecture seule) =====
SELECT id, name, country_code FROM tenants ORDER BY id;
SELECT 'api_tokens' t, tenant_id, COUNT(*) FROM api_tokens
  WHERE tenant_id IN ('bootstrap','bootstrap2','togo-test') GROUP BY tenant_id
UNION ALL SELECT 'journal_codes', tenant_id, COUNT(*) FROM journal_codes
  WHERE tenant_id IN ('bootstrap','bootstrap2','togo-test') GROUP BY tenant_id
UNION ALL SELECT 'audit_log', tenant_id, COUNT(*) FROM audit_log
  WHERE tenant_id IN ('bootstrap','bootstrap2','togo-test') GROUP BY tenant_id
UNION ALL SELECT 'journal_entries', tenant_id, COUNT(*) FROM journal_entries
  WHERE tenant_id IN ('bootstrap','bootstrap2','togo-test') GROUP BY tenant_id
UNION ALL SELECT 'source_documents', tenant_id, COUNT(*) FROM source_documents
  WHERE tenant_id IN ('bootstrap','bootstrap2','togo-test') GROUP BY tenant_id
ORDER BY 1, 2;
-- Attendu approx. : api_tokens 1/tenant, journal_codes 7 pour togo-test (0 bootstrap*),
-- audit_log quelques lignes, entries/documents 0. Si entries/documents > 0 : STOP, revoir.

-- ===== 1. Suppression (transaction) =====
BEGIN;

ALTER TABLE audit_log DISABLE TRIGGER trg_ro_audit;
ALTER TABLE extractions DISABLE TRIGGER trg_ro_extractions;
ALTER TABLE imputation_runs DISABLE TRIGGER trg_ro_imputation;
ALTER TABLE exemption_traces DISABLE TRIGGER trg_ro_exemptions;
ALTER TABLE hitl_reasons DISABLE TRIGGER trg_ro_reasons;
ALTER TABLE statement_line_match_events DISABLE TRIGGER trg_statement_line_match_events;
ALTER TABLE statement_line_unmatch_audits DISABLE TRIGGER trg_statement_line_unmatch_audits;
ALTER TABLE match_suggestions DISABLE TRIGGER trg_match_suggestions_update_delete;
ALTER TABLE journal_entries DISABLE TRIGGER trg_entry_delete;
ALTER TABLE journal_lines DISABLE TRIGGER trg_lines_guard;
ALTER TABLE hitl_tasks DISABLE TRIGGER trg_hitl_tasks_guard;
ALTER TABLE statement_lines DISABLE TRIGGER trg_statement_lines_guard;

-- Enfants sans tenant_id (via jointure) d'abord
DELETE FROM statement_line_unmatch_audits WHERE audit_log_id IN
  (SELECT id FROM audit_log WHERE tenant_id IN ('bootstrap','bootstrap2','togo-test'));
DELETE FROM statement_line_match_events WHERE statement_line_id IN
  (SELECT id FROM statement_lines WHERE tenant_id IN ('bootstrap','bootstrap2','togo-test'));

-- Tables tenant-scoped, enfants -> parents
DELETE FROM document_imputation_suggestions WHERE tenant_id IN ('bootstrap','bootstrap2','togo-test');
DELETE FROM statement_line_allocations    WHERE tenant_id IN ('bootstrap','bootstrap2','togo-test');
DELETE FROM match_suggestions             WHERE tenant_id IN ('bootstrap','bootstrap2','togo-test');
DELETE FROM hitl_reasons                  WHERE tenant_id IN ('bootstrap','bootstrap2','togo-test');
DELETE FROM hitl_tasks                    WHERE tenant_id IN ('bootstrap','bootstrap2','togo-test');
DELETE FROM exemption_traces              WHERE tenant_id IN ('bootstrap','bootstrap2','togo-test');
DELETE FROM imputation_runs               WHERE tenant_id IN ('bootstrap','bootstrap2','togo-test');
DELETE FROM journal_lines                 WHERE tenant_id IN ('bootstrap','bootstrap2','togo-test');
DELETE FROM statement_lines               WHERE tenant_id IN ('bootstrap','bootstrap2','togo-test');
DELETE FROM journal_entries               WHERE tenant_id IN ('bootstrap','bootstrap2','togo-test');
DELETE FROM extractions                   WHERE tenant_id IN ('bootstrap','bootstrap2','togo-test');
DELETE FROM source_documents              WHERE tenant_id IN ('bootstrap','bootstrap2','togo-test');
DELETE FROM financial_accounts            WHERE tenant_id IN ('bootstrap','bootstrap2','togo-test');
DELETE FROM third_parties                 WHERE tenant_id IN ('bootstrap','bootstrap2','togo-test');
DELETE FROM journal_codes                 WHERE tenant_id IN ('bootstrap','bootstrap2','togo-test');
DELETE FROM audit_log                     WHERE tenant_id IN ('bootstrap','bootstrap2','togo-test');
DELETE FROM api_tokens                    WHERE tenant_id IN ('bootstrap','bootstrap2','togo-test');
DELETE FROM tenants                       WHERE id        IN ('bootstrap','bootstrap2','togo-test');
-- api_auth_state : clé token_hash, pas de FK tenant ; lignes orphelines inertes, laisser.
-- accounts / account_embeddings : catalogue global, ne pas toucher.

ALTER TABLE audit_log ENABLE TRIGGER trg_ro_audit;
ALTER TABLE extractions ENABLE TRIGGER trg_ro_extractions;
ALTER TABLE imputation_runs ENABLE TRIGGER trg_ro_imputation;
ALTER TABLE exemption_traces ENABLE TRIGGER trg_ro_exemptions;
ALTER TABLE hitl_reasons ENABLE TRIGGER trg_ro_reasons;
ALTER TABLE statement_line_match_events ENABLE TRIGGER trg_statement_line_match_events;
ALTER TABLE statement_line_unmatch_audits ENABLE TRIGGER trg_statement_line_unmatch_audits;
ALTER TABLE match_suggestions ENABLE TRIGGER trg_match_suggestions_update_delete;
ALTER TABLE journal_entries ENABLE TRIGGER trg_entry_delete;
ALTER TABLE journal_lines ENABLE TRIGGER trg_lines_guard;
ALTER TABLE hitl_tasks ENABLE TRIGGER trg_hitl_tasks_guard;
ALTER TABLE statement_lines ENABLE TRIGGER trg_statement_lines_guard;

-- ===== 2. Vérification AVANT COMMIT (doit retourner 0 ligne / tenants vide) =====
SELECT id FROM tenants WHERE id IN ('bootstrap','bootstrap2','togo-test');
SELECT COUNT(*) AS tokens_restants FROM api_tokens
  WHERE tenant_id IN ('bootstrap','bootstrap2','togo-test');
SELECT id, name, country_code FROM tenants ORDER BY id;

COMMIT;
-- Après COMMIT : re-bootstrap propre possible, y compris réutiliser l'id
-- "bootstrap" (provisioning si COUNT(api_tokens)=0, tenant absent recréé par #94).
-- Penser à retirer API_TENANT_TOKENS de l'env Cloud Run si encore présent.
