-- 0038_third_party_tax_id_unique.sql : unicité du NIF par dossier
-- sur les fiches tiers (audit #197). Même SQL SQLite/PostgreSQL :
-- index unique partiel sur (tenant_id, trim(tax_id)), les fiches
-- sans NIF (NULL ou vide, ex. créées par ingestion nom seul)
-- restent libres, homonymes compris.
--
-- Historique en doublon : si un dossier porte déjà deux fiches
-- avec le même NIF (créées avant cet index, ex. par des
-- ingestions concurrentes), la création de l'index échoue et la
-- migration entière est refusée (transaction du lanceur) :
-- aucun doublon n'est fusionné ni supprimé en silence, le
-- cabinet arbitre les fiches en conflit puis relance.
CREATE UNIQUE INDEX uq_third_parties_tenant_tax_id
  ON third_parties (tenant_id, trim(tax_id))
  WHERE tax_id IS NOT NULL AND trim(tax_id) <> '';
