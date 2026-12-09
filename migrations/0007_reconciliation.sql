-- Fenetre de rapprochement configurable par tenant. Le defaut de 3 jours est provisoire.
ALTER TABLE tenants
  ADD COLUMN reconciliation_date_window_days INTEGER NOT NULL DEFAULT 3
  CHECK (reconciliation_date_window_days BETWEEN 0 AND 365);

-- Requis pour la cle etrangere tenant-scoped des suggestions.
CREATE UNIQUE INDEX uq_statement_lines_tenant_id
  ON statement_lines (tenant_id, id);

CREATE TABLE match_suggestions (
  id                 TEXT PRIMARY KEY,
  tenant_id          TEXT NOT NULL REFERENCES tenants(id),
  statement_line_id  TEXT NOT NULL,
  candidate_entry_id TEXT NOT NULL,
  score              INTEGER NOT NULL CHECK (score BETWEEN 0 AND 10000),
  rule_applied       TEXT NOT NULL
                     CHECK (rule_applied IN ('SAME_REFERENCE', 'AMOUNT_DATE', 'MOBILE_MONEY_SPLIT')),
  created_at         TEXT NOT NULL,
  FOREIGN KEY (tenant_id, statement_line_id) REFERENCES statement_lines(tenant_id, id),
  FOREIGN KEY (tenant_id, candidate_entry_id) REFERENCES journal_entries(tenant_id, id)
);
CREATE INDEX idx_match_suggestions_line ON match_suggestions (tenant_id, statement_line_id);
CREATE INDEX idx_match_suggestions_entry ON match_suggestions (tenant_id, candidate_entry_id);
