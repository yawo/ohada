-- 0039_fiscal_years.sql : exercice comptable (#203).
--
-- Exercice déclaré par le cabinet (libellé, bornes inclusives,
-- statut OPEN/CLOSED) : aucun exercice n'est créé pour les
-- dossiers existants et aucune écriture historique n'est
-- invalidée (migration additive, aucun UPDATE d'historique).
-- Un seul exercice OPEN par dossier et aucun chevauchement :
-- contrôles applicatifs sous verrou tenant (fiscal_years.rs),
-- pas de contrainte base de chevauchement. Le verrou d'écriture
-- est applicatif (409 entry_outside_fiscal_year /
-- fiscal_year_closed), en plus du verrou mensuel #196.
-- opening_entry_id pointe l'écriture d'à-nouveaux courante de
-- l'exercice (brouillon ou POSTED, non extournée) : après
-- extourne, un nouvel import remplace le pointeur, l'ancienne
-- écriture et son extourne restent au grand livre.
-- Même SQL SQLite et PostgreSQL.
CREATE TABLE fiscal_years (
  id                   TEXT PRIMARY KEY,
  tenant_id            TEXT NOT NULL REFERENCES tenants(id),
  label                TEXT NOT NULL,
  start_date           TEXT NOT NULL,  -- YYYY-MM-DD, premier jour inclus
  end_date             TEXT NOT NULL,  -- YYYY-MM-DD, dernier jour inclus
  status               TEXT NOT NULL DEFAULT 'OPEN'
                       CHECK (status IN ('OPEN', 'CLOSED')),
  opening_entry_id     TEXT REFERENCES journal_entries(id),
  closed_at            TEXT,
  closed_by            TEXT,
  closed_note          TEXT,
  closed_warnings_json TEXT,           -- codes d'avertissement acquittés
  reopened_at          TEXT,
  reopened_by          TEXT,
  reopen_note          TEXT,
  created_at           TEXT NOT NULL,
  UNIQUE (tenant_id, start_date),
  CHECK (start_date < end_date)
);
CREATE INDEX idx_fiscal_years_tenant_bounds
  ON fiscal_years (tenant_id, start_date, end_date);
CREATE INDEX idx_fiscal_years_tenant_status
  ON fiscal_years (tenant_id, status);
