-- 0037_third_party_lettrage.sql : lettrage tiers + balance âgée (#202).
--
-- Additif, même SQL SQLite et PostgreSQL, appliqué en fin de tableau
-- (après 0036 ; 0038, déjà livrée, reste avant 0035 dans l'ordre
-- historique des lanceurs, aucun renumérotage) :
--
-- - `journal_entries.due_date` : échéance lue sur la pièce à
--   l'ingestion (payload normalisé `document.due_date`), conservée
--   de la proposition à l'approbation/correction. NULL = échéance
--   absente ou illisible, jamais fabriquée : la balance âgée retombe
--   alors sur la date de pièce et signale `missing_due_date`.
--   Les écritures existantes restent à NULL (aucun backfill deviné).
-- - `third_party_allocations` : affectations de lettrage entre une
--   ligne tiers au débit et une ligne tiers au crédit du même compte
--   et du même tiers (contrôles applicatifs dans lettrage.rs, 409
--   nommés). Montant strictement positif, affectation partielle
--   possible, jamais au-delà du reste de chaque ligne. `source`
--   AUTO = suggestion confirmée par un humain (aucune écriture sans
--   confirmation), MANUAL = affectation saisie. Le délettrage ne
--   supprime rien : `released_at/by/note` (motif obligatoire côté
--   API) et audit, la ligne reste lisible.
-- - Index unique (tenant_id, id) sur journal_lines pour les FK
--   composites tenant-scoped des deux lignes lettrées : une
--   affectation ne peut pas pointer la ligne d'un autre dossier.
ALTER TABLE journal_entries
  ADD COLUMN due_date TEXT
  CHECK (due_date IS NULL OR LENGTH(due_date) = 10);

CREATE UNIQUE INDEX uq_journal_lines_tenant_id
  ON journal_lines (tenant_id, id);

CREATE TABLE third_party_allocations (
  id             TEXT PRIMARY KEY,
  tenant_id      TEXT NOT NULL REFERENCES tenants(id),
  debit_line_id  TEXT NOT NULL,
  credit_line_id TEXT NOT NULL,
  amount_xof     BIGINT NOT NULL CHECK (amount_xof > 0),
  source         TEXT NOT NULL DEFAULT 'MANUAL'
                 CHECK (source IN ('AUTO', 'MANUAL')),
  created_at     TEXT NOT NULL,
  created_by     TEXT NOT NULL,
  released_at    TEXT,
  released_by    TEXT,
  release_note   TEXT,
  CHECK (debit_line_id <> credit_line_id),
  CHECK ((released_at IS NULL) = (released_by IS NULL)),
  FOREIGN KEY (tenant_id, debit_line_id)
    REFERENCES journal_lines (tenant_id, id),
  FOREIGN KEY (tenant_id, credit_line_id)
    REFERENCES journal_lines (tenant_id, id)
);
CREATE INDEX idx_third_party_allocations_tenant
  ON third_party_allocations (tenant_id, created_at);
CREATE INDEX idx_third_party_allocations_debit
  ON third_party_allocations (tenant_id, debit_line_id);
CREATE INDEX idx_third_party_allocations_credit
  ON third_party_allocations (tenant_id, credit_line_id);
