-- 0043_whatsapp_senders.sql : appairage des expéditeurs WhatsApp
-- (#234). Même SQL SQLite et PostgreSQL.
--
-- Un numéro enregistré est soit une source connue (tenant_id
-- NULL : pièces acceptées dans le dossier par défaut
-- OHADA_WHATSAPP_META_TENANT_ID), soit appairé à un dossier
-- (pièces routées dans ce dossier). Un numéro absent des lignes
-- actives est refusé, table vide comprise : plus d'acceptation
-- aveugle. Unicité sur phone_e164 parmi les lignes actives
-- (index partiel) : un numéro = une seule entrée active, un
-- dossier peut porter N numéros. Le retrait pose revoked_at,
-- l'historique reste ; réenregistrer après retrait crée une
-- nouvelle ligne.
CREATE TABLE whatsapp_senders (
  id          TEXT PRIMARY KEY,
  tenant_id   TEXT REFERENCES tenants(id),
  phone_e164  TEXT NOT NULL,
  label       TEXT NOT NULL DEFAULT '',
  created_at  TEXT NOT NULL,
  created_by  TEXT NOT NULL,
  revoked_at  TEXT
);
CREATE UNIQUE INDEX uq_whatsapp_senders_phone_active
  ON whatsapp_senders (phone_e164)
  WHERE revoked_at IS NULL;
CREATE INDEX idx_whatsapp_senders_tenant
  ON whatsapp_senders (tenant_id)
  WHERE revoked_at IS NULL;
