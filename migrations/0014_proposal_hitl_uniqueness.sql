-- #92 : une proposition = une ecriture = une tache HITL, garde-fou base
-- contre les doubles soumissions concurrentes (pas un test applicatif).
CREATE UNIQUE INDEX uq_journal_entries_tenant_extraction
  ON journal_entries (tenant_id, extraction_id)
  WHERE extraction_id IS NOT NULL;
CREATE UNIQUE INDEX uq_hitl_tasks_tenant_entry
  ON hitl_tasks (tenant_id, entry_id);
