-- 0035_accounting_periods.sql : clôture du mois (#196).
--
-- Une ligne par mois (YYYY-MM) et par dossier, créée à la première
-- clôture (ou réouverture après clôture) : un mois sans ligne est
-- ouvert. Le verrou est applicatif (refus 409 period_closed dans
-- periods.rs), aucun déclencheur base. Aucune figure figée : les
-- états du mois clos se recalculent à l'identique, les écritures
-- datées dans le mois étant refusées. Même SQL SQLite et PostgreSQL.
CREATE TABLE accounting_periods (
  id                   TEXT PRIMARY KEY,
  tenant_id            TEXT NOT NULL REFERENCES tenants(id),
  period_key           TEXT NOT NULL CHECK (LENGTH(period_key) = 7),
  period_start         TEXT NOT NULL,  -- YYYY-MM-DD, premier jour inclus
  period_end           TEXT NOT NULL,  -- YYYY-MM-DD, dernier jour inclus
  status               TEXT NOT NULL DEFAULT 'OPEN'
                       CHECK (status IN ('OPEN', 'CLOSED')),
  closed_at            TEXT,
  closed_by            TEXT,
  closed_note          TEXT,
  closed_warnings_json TEXT,           -- codes d'avertissement acquittés
  reopened_at          TEXT,
  reopened_by          TEXT,
  reopen_note          TEXT,
  UNIQUE (tenant_id, period_key),
  CHECK (period_start <= period_end)
);
CREATE INDEX idx_accounting_periods_tenant
  ON accounting_periods (tenant_id, period_key);
