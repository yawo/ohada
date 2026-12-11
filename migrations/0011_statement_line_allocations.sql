-- 0011_statement_line_allocations.sql : repartir le montant d'une ligne de releve
-- sur plusieurs ecritures POSTED sans modifier la ligne importee (#81).
-- La ligne elle-meme reste intacte (montant, libelle, dates, compte) : la
-- repartition vit dans cette table. La ligne passe a MATCHED avec
-- matched_entry_id = premiere ventilation (pointeur historique mono-ecriture,
-- exige non nul par le CHECK de statement_lines) ; cette table fait foi pour
-- le detail. `position` conserve l'ordre de saisie des ventilations.
CREATE TABLE statement_line_allocations (
  id                 TEXT PRIMARY KEY,
  tenant_id          TEXT NOT NULL REFERENCES tenants(id),
  statement_line_id  TEXT NOT NULL,
  journal_entry_id   TEXT NOT NULL,
  amount_xof         BIGINT NOT NULL CHECK (amount_xof <> 0),
  position           INTEGER NOT NULL CHECK (position >= 1),
  created_at         TEXT NOT NULL,
  FOREIGN KEY (tenant_id, statement_line_id) REFERENCES statement_lines(tenant_id, id),
  FOREIGN KEY (tenant_id, journal_entry_id) REFERENCES journal_entries(tenant_id, id),
  UNIQUE (tenant_id, statement_line_id, journal_entry_id),
  UNIQUE (tenant_id, statement_line_id, position)
);
CREATE INDEX idx_allocations_line ON statement_line_allocations (tenant_id, statement_line_id);
CREATE INDEX idx_allocations_entry ON statement_line_allocations (tenant_id, journal_entry_id);
