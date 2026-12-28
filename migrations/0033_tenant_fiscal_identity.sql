-- 0033_tenant_fiscal_identity.sql : identité fiscale du dossier
-- et attestation de régularité sur la fiche tiers (#197).
--
-- Additif, nullable, aucun UPDATE d'historique, aucun backfill :
-- un dossier existant reste « situation TVA non déclarée »
-- (vat_liable NULL, jamais déduit ni supposé non assujetti).
-- Déclaré par le cabinet via PATCH settings (scope settings,
-- audité) ; ne change aucun montant, seulement les
-- avertissements et motifs de revue. Même SQL SQLite/PostgreSQL
-- (un ADD COLUMN par ALTER, syntaxe commune).
ALTER TABLE tenants
  ADD COLUMN vat_liable INTEGER CHECK (vat_liable IN (0, 1));
ALTER TABLE tenants
  ADD COLUMN vat_liable_since TEXT;
ALTER TABLE tenants
  ADD COLUMN tax_id TEXT;
ALTER TABLE tenants
  ADD COLUMN legal_address TEXT;
ALTER TABLE tenants
  ADD COLUMN vat_liable_note TEXT;
ALTER TABLE third_parties
  ADD COLUMN attestation_ref TEXT;
ALTER TABLE third_parties
  ADD COLUMN attestation_expiry TEXT;
