-- #112 Sénégal draft : autorise SN et prépare la config pays/pack/
-- régime. Rebuild SQLite de tenants (contrainte country_code),
-- lignes CI/TG copiées à l'identique, config backfillée depuis
-- l'affectation explicite courante ; historique comptable intact.
CREATE TABLE tenants_new (
  id            TEXT PRIMARY KEY,
  name          TEXT NOT NULL,
  country_code  TEXT NOT NULL CHECK (country_code IN ('CI', 'TG', 'SN')),
  currency      TEXT NOT NULL DEFAULT 'XOF' CHECK (currency = 'XOF'),
  hitl_amount_threshold_xof  BIGINT  NOT NULL DEFAULT 1000000 CHECK (hitl_amount_threshold_xof >= 0),
  hitl_confidence_threshold_bp INTEGER NOT NULL DEFAULT 8500 CHECK (hitl_confidence_threshold_bp BETWEEN 0 AND 10000),
  created_at    TEXT NOT NULL,
  reconciliation_date_window_days INTEGER NOT NULL DEFAULT 3
    CHECK (reconciliation_date_window_days BETWEEN 0 AND 365),
  country_pack_id TEXT,
  accounting_regime TEXT NOT NULL DEFAULT 'NORMAL'
    CHECK (accounting_regime IN ('SMT', 'NORMAL')),
  country_pack_effective_from TEXT,
  expert_confirmation_status TEXT NOT NULL DEFAULT 'PENDING'
    CHECK (expert_confirmation_status IN ('PENDING', 'CONFIRMED'))
);
INSERT INTO tenants_new
  (id, name, country_code, currency, hitl_amount_threshold_xof,
   hitl_confidence_threshold_bp, created_at,
   reconciliation_date_window_days, country_pack_id,
   accounting_regime, country_pack_effective_from,
   expert_confirmation_status)
SELECT id, name, country_code, currency, hitl_amount_threshold_xof,
       hitl_confidence_threshold_bp, created_at,
       reconciliation_date_window_days,
       CASE country_code
         WHEN 'CI' THEN 'ci-2026-v1'
         WHEN 'TG' THEN 'tg-2026-v2-1'
         ELSE 'sn-2026-v1'
       END,
       'NORMAL', '2026-01-01',
       CASE country_code WHEN 'TG' THEN 'CONFIRMED' ELSE 'PENDING' END
FROM tenants;
DROP TABLE tenants;
ALTER TABLE tenants_new RENAME TO tenants;
