-- 0041_assets.sql : immobilisations (#209).
--
-- Registre déclaré par le cabinet, jamais déduit des pièces :
-- aucune immobilisation n'est créée pour les dossiers existants
-- et aucune écriture historique n'est invalidée (migration
-- additive, aucun UPDATE d'historique). Amortissement linéaire
-- uniquement, durée déclarée en mois par immobilisation, prorata
-- au jour du mois de mise en service (incluse) et du mois de
-- cession (exclue) : convention d'ingénierie documentée dans
-- docs/expert-comptable.md, à faire valider par l'expert-comptable
-- avant un pilote réel.
--
-- depreciation_runs : un seul jeu de dotations par mois et par
-- dossier (UNIQUE tenant_id/period_key). Le run pointe l'écriture
-- OD courante (brouillon ou POSTED) ; après extourne de
-- l'écriture comptabilisée, une nouvelle génération remplace le
-- pointeur et le détail asset_depreciations dans la même
-- transaction (l'ancienne écriture et son extourne restent au
-- grand livre), comme l'à-nouveau de #203.
-- asset_depreciations : détail par immobilisation du run courant,
-- traçabilité et idempotence sans multiplier les écritures.
--
-- Même SQL SQLite et PostgreSQL.
CREATE TABLE assets (
  id                                TEXT PRIMARY KEY,
  tenant_id                         TEXT NOT NULL REFERENCES tenants(id),
  label                             TEXT NOT NULL,
  category                          TEXT NOT NULL DEFAULT '',
  asset_account_code                TEXT NOT NULL REFERENCES accounts(code),
  depreciation_account_code         TEXT NOT NULL REFERENCES accounts(code),
  service_start_date                TEXT NOT NULL,  -- YYYY-MM-DD, jour inclus
  gross_xof                         BIGINT NOT NULL CHECK (gross_xof > 0),
  residual_xof                      BIGINT NOT NULL DEFAULT 0
                                    CHECK (residual_xof >= 0 AND residual_xof < gross_xof),
  duration_months                   INTEGER NOT NULL
                                    CHECK (duration_months BETWEEN 1 AND 600),
  document_id                       TEXT REFERENCES source_documents(id),
  status                            TEXT NOT NULL DEFAULT 'IN_SERVICE'
                                    CHECK (status IN ('IN_SERVICE', 'DISPOSED')),
  disposed_on                       TEXT,           -- YYYY-MM-DD, jour exclu des dotations
  disposal_price_xof                BIGINT CHECK (disposal_price_xof IS NULL OR disposal_price_xof >= 0),
  disposal_settlement_account_code  TEXT REFERENCES accounts(code),
  disposal_entry_id                 TEXT REFERENCES journal_entries(id),
  created_at                        TEXT NOT NULL,
  updated_at                        TEXT NOT NULL,
  created_by                        TEXT NOT NULL,
  CHECK ((status = 'DISPOSED') = (disposed_on IS NOT NULL)),
  CHECK (asset_account_code <> depreciation_account_code)
);
CREATE INDEX idx_assets_tenant_status
  ON assets (tenant_id, status, service_start_date, id);
CREATE INDEX idx_assets_tenant_account
  ON assets (tenant_id, asset_account_code, service_start_date, id);

CREATE TABLE depreciation_runs (
  id          TEXT PRIMARY KEY,
  tenant_id   TEXT NOT NULL REFERENCES tenants(id),
  period_key  TEXT NOT NULL,  -- YYYY-MM
  entry_id    TEXT NOT NULL REFERENCES journal_entries(id),
  total_xof   BIGINT NOT NULL CHECK (total_xof > 0),
  created_at  TEXT NOT NULL,
  created_by  TEXT NOT NULL,
  UNIQUE (tenant_id, period_key)
);
CREATE INDEX idx_depreciation_runs_tenant_period
  ON depreciation_runs (tenant_id, period_key);

CREATE TABLE asset_depreciations (
  id          TEXT PRIMARY KEY,
  tenant_id   TEXT NOT NULL REFERENCES tenants(id),
  run_id      TEXT NOT NULL REFERENCES depreciation_runs(id),
  asset_id    TEXT NOT NULL REFERENCES assets(id),
  amount_xof  BIGINT NOT NULL CHECK (amount_xof >= 0),
  created_at  TEXT NOT NULL,
  UNIQUE (run_id, asset_id)
);
CREATE INDEX idx_asset_depreciations_tenant_asset
  ON asset_depreciations (tenant_id, asset_id);
