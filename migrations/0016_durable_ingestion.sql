-- #107 : ingestion durable. Chaque etape du pipeline (triage,
-- extraction, lignes de releve, etape d'ecriture/proposition) est
-- persistee avec son statut, son nombre de tentatives, son erreur et
-- son prochain retry (backoff) : une interruption (kill, redemarrage,
-- erreur fournisseur) se reprend depuis le fichier stocke, sans
-- re-upload et sans doublon.
--
-- Portable SQLite / PostgreSQL (memes regles que 0001/0010/0013/0014).
-- Une seule ligne par (tenant, document, etape) : la revendication
-- d'une etape est un UPDATE conditionnel sur cette ligne, ce qui rend
-- les transitions idempotentes entre processus concurrents.
CREATE TABLE ingestion_steps (
  tenant_id     TEXT NOT NULL REFERENCES tenants(id),
  document_id   TEXT NOT NULL,
  step          TEXT NOT NULL CHECK (step IN ('TRIAGE', 'EXTRACTION', 'STATEMENT_LINES', 'ENTRY')),
  status        TEXT NOT NULL DEFAULT 'PENDING'
                CHECK (status IN ('PENDING', 'RUNNING', 'SUCCEEDED', 'FAILED', 'SKIPPED')),
  attempt       INTEGER NOT NULL DEFAULT 0 CHECK (attempt >= 0),
  error_message TEXT,
  next_retry_at TEXT,
  started_at    TEXT,
  finished_at   TEXT,
  created_at    TEXT NOT NULL,
  updated_at    TEXT NOT NULL,
  PRIMARY KEY (tenant_id, document_id, step),
  FOREIGN KEY (tenant_id, document_id) REFERENCES source_documents(tenant_id, id)
);
-- Scan de reprise (demarrage + boucle periodique) : etapes dues.
CREATE INDEX idx_ingestion_steps_due
  ON ingestion_steps (status, next_retry_at, updated_at);

-- Compte financier d'un releve, persiste avec le document : la reprise
-- d'un releve interrompu n'a plus besoin qu'on le re-fournisse.
-- (NULL pour les documents anterieurs a cette migration ; la reprise
-- peut alors le recevoir une fois via ?financial_account_id=.)
ALTER TABLE source_documents ADD COLUMN financial_account_id TEXT;

-- Une seule extraction par document : filet de securite derriere la
-- revendication d'etape, pour qu'une reprise concurrente ne cree
-- jamais une seconde extraction. (L'anti-doublon proposition/HITL
-- reste celui de 0014, inchange.)
CREATE UNIQUE INDEX uq_extractions_tenant_document
  ON extractions (tenant_id, document_id);

-- Une seule fois chaque ligne de releve d'un document (reprise apres
-- interruption pendant l'insertion des lignes).
CREATE UNIQUE INDEX uq_statement_lines_tenant_document_line
  ON statement_lines (tenant_id, document_id, line_no);
