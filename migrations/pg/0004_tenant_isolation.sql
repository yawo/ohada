-- Add tenant-aware references without changing the already-applied base migrations.

ALTER TABLE source_documents
  ADD CONSTRAINT uq_source_documents_tenant_id UNIQUE (tenant_id, id);
ALTER TABLE third_parties
  ADD CONSTRAINT uq_third_parties_tenant_id UNIQUE (tenant_id, id);
ALTER TABLE journal_entries
  ADD CONSTRAINT uq_journal_entries_tenant_id UNIQUE (tenant_id, id);
ALTER TABLE financial_accounts
  ADD CONSTRAINT uq_financial_accounts_tenant_id UNIQUE (tenant_id, id);

DROP TRIGGER trg_ro_extractions ON extractions;
DROP TRIGGER trg_lines_guard ON journal_lines;
DROP TRIGGER trg_ro_imputation ON imputation_runs;
DROP TRIGGER trg_ro_reasons ON hitl_reasons;
DROP TRIGGER trg_ro_exemptions ON exemption_traces;

ALTER TABLE extractions ADD COLUMN tenant_id TEXT;
UPDATE extractions e
SET tenant_id = d.tenant_id
FROM source_documents d
WHERE d.id = e.document_id;
ALTER TABLE extractions ALTER COLUMN tenant_id SET NOT NULL;
ALTER TABLE extractions DROP CONSTRAINT extractions_document_id_fkey;
ALTER TABLE extractions
  ADD CONSTRAINT uq_extractions_tenant_id UNIQUE (tenant_id, id),
  ADD CONSTRAINT fk_extractions_tenant FOREIGN KEY (tenant_id) REFERENCES tenants(id),
  ADD CONSTRAINT fk_extractions_document_tenant
    FOREIGN KEY (tenant_id, document_id) REFERENCES source_documents(tenant_id, id);

ALTER TABLE journal_entries
  DROP CONSTRAINT journal_entries_document_id_fkey,
  DROP CONSTRAINT journal_entries_extraction_id_fkey,
  DROP CONSTRAINT journal_entries_reverses_entry_id_fkey,
  ADD CONSTRAINT fk_entries_document_tenant
    FOREIGN KEY (tenant_id, document_id) REFERENCES source_documents(tenant_id, id),
  ADD CONSTRAINT fk_entries_extraction_tenant
    FOREIGN KEY (tenant_id, extraction_id) REFERENCES extractions(tenant_id, id),
  ADD CONSTRAINT fk_entries_reversal_tenant
    FOREIGN KEY (tenant_id, reverses_entry_id) REFERENCES journal_entries(tenant_id, id);

ALTER TABLE journal_lines ADD COLUMN tenant_id TEXT;
UPDATE journal_lines l
SET tenant_id = e.tenant_id
FROM journal_entries e
WHERE e.id = l.entry_id;
ALTER TABLE journal_lines ALTER COLUMN tenant_id SET NOT NULL;
ALTER TABLE journal_lines
  DROP CONSTRAINT journal_lines_entry_id_fkey,
  DROP CONSTRAINT journal_lines_third_party_id_fkey,
  ADD CONSTRAINT fk_journal_lines_tenant FOREIGN KEY (tenant_id) REFERENCES tenants(id),
  ADD CONSTRAINT fk_journal_lines_entry_tenant
    FOREIGN KEY (tenant_id, entry_id) REFERENCES journal_entries(tenant_id, id),
  ADD CONSTRAINT fk_journal_lines_third_party_tenant
    FOREIGN KEY (tenant_id, third_party_id) REFERENCES third_parties(tenant_id, id);

ALTER TABLE imputation_runs ADD COLUMN tenant_id TEXT;
UPDATE imputation_runs r
SET tenant_id = e.tenant_id
FROM journal_entries e
WHERE e.id = r.entry_id;
ALTER TABLE imputation_runs ALTER COLUMN tenant_id SET NOT NULL;
ALTER TABLE imputation_runs
  DROP CONSTRAINT imputation_runs_entry_id_fkey,
  ADD CONSTRAINT fk_imputation_runs_tenant FOREIGN KEY (tenant_id) REFERENCES tenants(id),
  ADD CONSTRAINT fk_imputation_runs_entry_tenant
    FOREIGN KEY (tenant_id, entry_id) REFERENCES journal_entries(tenant_id, id);

ALTER TABLE hitl_tasks
  ADD CONSTRAINT uq_hitl_tasks_tenant_id UNIQUE (tenant_id, id),
  DROP CONSTRAINT hitl_tasks_entry_id_fkey,
  DROP CONSTRAINT hitl_tasks_document_id_fkey,
  ADD CONSTRAINT fk_hitl_tasks_entry_tenant
    FOREIGN KEY (tenant_id, entry_id) REFERENCES journal_entries(tenant_id, id),
  ADD CONSTRAINT fk_hitl_tasks_document_tenant
    FOREIGN KEY (tenant_id, document_id) REFERENCES source_documents(tenant_id, id);

ALTER TABLE hitl_reasons ADD COLUMN tenant_id TEXT;
UPDATE hitl_reasons r
SET tenant_id = t.tenant_id
FROM hitl_tasks t
WHERE t.id = r.task_id;
ALTER TABLE hitl_reasons ALTER COLUMN tenant_id SET NOT NULL;
ALTER TABLE hitl_reasons
  DROP CONSTRAINT hitl_reasons_task_id_fkey,
  ADD CONSTRAINT fk_hitl_reasons_tenant FOREIGN KEY (tenant_id) REFERENCES tenants(id),
  ADD CONSTRAINT fk_hitl_reasons_task_tenant
    FOREIGN KEY (tenant_id, task_id) REFERENCES hitl_tasks(tenant_id, id);

ALTER TABLE exemption_traces ADD COLUMN tenant_id TEXT;
UPDATE exemption_traces x
SET tenant_id = e.tenant_id
FROM journal_entries e
WHERE e.id = x.entry_id;
ALTER TABLE exemption_traces ALTER COLUMN tenant_id SET NOT NULL;
ALTER TABLE exemption_traces
  DROP CONSTRAINT exemption_traces_entry_id_fkey,
  ADD CONSTRAINT fk_exemption_traces_tenant FOREIGN KEY (tenant_id) REFERENCES tenants(id),
  ADD CONSTRAINT fk_exemption_traces_entry_tenant
    FOREIGN KEY (tenant_id, entry_id) REFERENCES journal_entries(tenant_id, id);

ALTER TABLE statement_lines
  DROP CONSTRAINT statement_lines_financial_account_id_fkey,
  DROP CONSTRAINT statement_lines_document_id_fkey,
  DROP CONSTRAINT statement_lines_matched_entry_id_fkey,
  ADD CONSTRAINT fk_statement_lines_account_tenant
    FOREIGN KEY (tenant_id, financial_account_id) REFERENCES financial_accounts(tenant_id, id),
  ADD CONSTRAINT fk_statement_lines_document_tenant
    FOREIGN KEY (tenant_id, document_id) REFERENCES source_documents(tenant_id, id),
  ADD CONSTRAINT fk_statement_lines_entry_tenant
    FOREIGN KEY (tenant_id, matched_entry_id) REFERENCES journal_entries(tenant_id, id);

CREATE TRIGGER trg_ro_extractions BEFORE UPDATE OR DELETE ON extractions
  FOR EACH ROW EXECUTE FUNCTION forbid_change();
CREATE TRIGGER trg_lines_guard BEFORE INSERT OR UPDATE OR DELETE ON journal_lines
  FOR EACH ROW EXECUTE FUNCTION guard_lines();
CREATE TRIGGER trg_ro_imputation BEFORE UPDATE OR DELETE ON imputation_runs
  FOR EACH ROW EXECUTE FUNCTION forbid_change();
CREATE TRIGGER trg_ro_reasons BEFORE UPDATE OR DELETE ON hitl_reasons
  FOR EACH ROW EXECUTE FUNCTION forbid_change();
CREATE TRIGGER trg_ro_exemptions BEFORE UPDATE OR DELETE ON exemption_traces
  FOR EACH ROW EXECUTE FUNCTION forbid_change();
