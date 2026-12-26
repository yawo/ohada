-- #164 : lien de démo à usage unique, sans jeton API dans l'URL.
--
-- Une invitation = un code aléatoire (CSPRNG côté opérateur) dont
-- seul le HMAC est stocké, associé à exactement un tenant fictif
-- approuvé (liste explicite OHADA_DEMO_TENANT_IDS vérifiée à
-- l'échange et à chaque requête de la session) et à une identité
-- navigateur dédiée (browser_identities, issuer 'ohada-demo',
-- scopes 'read' uniquement). La consommation est atomique
-- (UPDATE ... WHERE consumed_at IS NULL) et la session navigateur
-- est créée dans la même transaction. Révocation ciblée :
-- revoked_at ici + identité désactivée + sessions révoquées, sans
-- toucher aux autres invitations, sessions Google ou jetons tenant.
-- Expiration courte (15 min) ; nettoyage des enregistrements
-- terminaux après rétention (voir docs/lien-demo.md).
CREATE TABLE demo_invitations (
  id              TEXT PRIMARY KEY,
  code_hash       TEXT NOT NULL UNIQUE,
  tenant_id       TEXT NOT NULL REFERENCES tenants(id),
  identity_id     TEXT NOT NULL REFERENCES browser_identities(id),
  created_at      BIGINT NOT NULL,
  expires_at      BIGINT NOT NULL,
  consumed_at     BIGINT,
  revoked_at      BIGINT,
  session_id_hash TEXT
);
CREATE INDEX idx_demo_invitations_expires ON demo_invitations (expires_at);
CREATE INDEX idx_demo_invitations_identity ON demo_invitations (identity_id);
