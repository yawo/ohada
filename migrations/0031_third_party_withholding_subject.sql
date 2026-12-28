-- 0031_third_party_withholding_subject.sql : marquage cabinet
-- « assujetti à la retenue à la source » sur les tiers (#192).
--
-- Additif et nullable : les tiers existants restent inchangés
-- (NULL = inconnu, aucune retenue proposée tant que le cabinet
-- n'a pas marqué le tiers et sa résidence). Saisi par le cabinet
-- via PATCH /tenants/{id}/third-parties/{id} (scope hitl, audité),
-- jamais déduit par l'IA. Même SQL SQLite et PostgreSQL.
ALTER TABLE third_parties
  ADD COLUMN withholding_subject INTEGER
  CHECK (withholding_subject IN (0, 1));

-- #192 : les tenants TG affectés à tg-2026-v2-1 passent à
-- tg-2026-v2-2 (même contenu + mappings retenue 447) pour les
-- NOUVEAUX traitements. La provenance des dossiers existants
-- (triplet v2-1 tamponné sur extractions/propositions) n'est pas
-- touchée : v2-1 reste résoluble en relecture seule par triplet
-- exact, jamais réinterprété vers v2-2.
UPDATE tenants
SET country_pack_id = 'tg-2026-v2-2'
WHERE country_code = 'TG' AND country_pack_id = 'tg-2026-v2-1';
