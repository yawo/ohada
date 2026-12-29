-- #204 : cabinet multi-dossiers. Une identité préautorisée porte
-- plusieurs adhésions (une par dossier) ; les droits sont lus sur
-- l'adhésion au dossier actif de la session, plus jamais sur
-- browser_identities.tenant_id/scopes (conservés pour le backfill
-- et l'enrôlement initial, sans effet après migration).
CREATE TABLE tenant_memberships (
  identity_id TEXT NOT NULL REFERENCES browser_identities(id),
  tenant_id   TEXT NOT NULL REFERENCES tenants(id),
  scopes      TEXT NOT NULL CHECK (scopes IN (
                'read',
                'read,hitl',
                'read,settings',
                'read,hitl,settings'
              )),
  is_owner    INTEGER NOT NULL DEFAULT 0 CHECK (is_owner IN (0, 1)),
  created_at  BIGINT NOT NULL,
  disabled_at BIGINT,
  PRIMARY KEY (identity_id, tenant_id)
);
CREATE INDEX idx_tenant_memberships_tenant
  ON tenant_memberships (tenant_id);

-- Droit dédié de création de dossier depuis l'écran, distinct des
-- scopes métier, jamais implicite (modèle demo_link_operators).
CREATE TABLE cabinet_operators (
  identity_id TEXT PRIMARY KEY REFERENCES browser_identities(id),
  disabled_at BIGINT,
  created_at  BIGINT NOT NULL,
  updated_at  BIGINT NOT NULL
);

-- Dossier actif porté par la session (nullable : sessions démo et
-- sessions antérieures ; backfill ci-dessous depuis l'identité).
ALTER TABLE browser_sessions ADD COLUMN active_tenant_id TEXT
  REFERENCES tenants(id);

-- Backfill idempotent : une adhésion propriétaire par identité
-- existante, avec son dossier et ses scopes. Aucune ligne
-- d'historique modifiée ; une seconde exécution ne crée rien.
INSERT INTO tenant_memberships
  (identity_id, tenant_id, scopes, is_owner, created_at, disabled_at)
SELECT i.id, i.tenant_id, i.scopes, 1, i.created_at, NULL
FROM browser_identities i
WHERE NOT EXISTS (
  SELECT 1 FROM tenant_memberships m
  WHERE m.identity_id = i.id AND m.tenant_id = i.tenant_id
);

UPDATE browser_sessions
SET active_tenant_id = (
  SELECT i.tenant_id FROM browser_identities i
  WHERE i.id = browser_sessions.identity_id
)
WHERE active_tenant_id IS NULL;
