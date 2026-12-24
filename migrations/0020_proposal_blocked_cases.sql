-- #105 phase 4 (ADR 001 §3) : tri BLOCKED des propositions d'achat IA.
-- Migration additive : un dossier de tri séparé, sans écriture ni
-- lignes comptables fictives. Un refus métier dur et motivé de
-- l'évaluation crée un dossier visible en file HITL ; il n'est jamais
-- approuvable ni corrigeable. Seuls le rejet motivé (terminal pour ce
-- dossier) et le rejeu explicite après correction à la source sont
-- possibles. Le rejeu lié est unique : linked_entry_id /
-- linked_task_id ne sont remplis qu'une fois, replay_claim tranche
-- les rejeux concurrents. Historique existant intact : aucune ligne
-- créée pour les refus passés, aucun UPDATE.
CREATE TABLE proposal_blocked_cases (
  id              TEXT PRIMARY KEY,
  tenant_id       TEXT NOT NULL REFERENCES tenants(id),
  document_id     TEXT NOT NULL,
  extraction_id   TEXT NOT NULL,
  status          TEXT NOT NULL DEFAULT 'BLOCKED'
                  CHECK (status IN ('BLOCKED', 'REJECTED', 'RESOLVED')),
  description     TEXT NOT NULL,
  entry_date      TEXT,
  refusals_json   TEXT NOT NULL,
  pack_id         TEXT,
  pack_version    TEXT,
  content_hash    TEXT,
  confidence_bp   INTEGER CHECK (confidence_bp BETWEEN 0 AND 10000),
  created_at      TEXT NOT NULL,
  resolved_by     TEXT,
  resolved_at     TEXT,
  resolution_note TEXT,
  linked_entry_id TEXT,
  linked_task_id  TEXT,
  replay_claim    TEXT,
  UNIQUE (tenant_id, id),
  UNIQUE (tenant_id, extraction_id),
  UNIQUE (tenant_id, linked_entry_id),
  UNIQUE (tenant_id, linked_task_id),
  FOREIGN KEY (tenant_id, document_id)
    REFERENCES source_documents(tenant_id, id),
  FOREIGN KEY (tenant_id, extraction_id)
    REFERENCES extractions(tenant_id, id),
  FOREIGN KEY (tenant_id, linked_entry_id)
    REFERENCES journal_entries(tenant_id, id),
  FOREIGN KEY (tenant_id, linked_task_id)
    REFERENCES hitl_tasks(tenant_id, id),
  CHECK ((status = 'BLOCKED') = (resolved_at IS NULL)),
  CHECK ((linked_entry_id IS NULL) = (linked_task_id IS NULL))
);
CREATE INDEX idx_proposal_blocked_open
  ON proposal_blocked_cases (tenant_id, status, created_at, id);
CREATE INDEX idx_proposal_blocked_document
  ON proposal_blocked_cases (tenant_id, document_id);
