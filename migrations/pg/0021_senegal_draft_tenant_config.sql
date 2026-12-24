-- #112 Sénégal draft : autorise SN et prépare la config pays/pack/
-- régime. Additive PostgreSQL, lignes CI/TG préservées, config
-- backfillée depuis l'affectation explicite courante ; historique
-- comptable intact, aucun tenant SN créé par cette migration.
ALTER TABLE tenants DROP CONSTRAINT tenants_country_code_check;
ALTER TABLE tenants
  ADD CONSTRAINT tenants_country_code_check
  CHECK (country_code IN ('CI', 'TG', 'SN'));
ALTER TABLE tenants ADD COLUMN country_pack_id TEXT;
ALTER TABLE tenants
  ADD COLUMN accounting_regime TEXT NOT NULL DEFAULT 'NORMAL'
  CHECK (accounting_regime IN ('SMT', 'NORMAL'));
ALTER TABLE tenants ADD COLUMN country_pack_effective_from TEXT;
ALTER TABLE tenants
  ADD COLUMN expert_confirmation_status TEXT NOT NULL DEFAULT 'PENDING'
  CHECK (expert_confirmation_status IN ('PENDING', 'CONFIRMED'));
UPDATE tenants SET
  country_pack_id = CASE country_code
    WHEN 'CI' THEN 'ci-2026-v1'
    WHEN 'TG' THEN 'tg-2026-v2-1'
    ELSE 'sn-2026-v1'
  END,
  country_pack_effective_from = '2026-01-01',
  expert_confirmation_status =
    CASE country_code WHEN 'TG' THEN 'CONFIRMED' ELSE 'PENDING' END;
