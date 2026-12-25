-- Connexion Google (#163) : associations identité -> tenant préautorisées,
-- sessions navigateur opaques (hachées) et transactions OIDC éphémères.
-- SQL commun SQLite/PostgreSQL. Aucun jeton Google, aucun secret client,
-- aucun identifiant de session en clair n'est stocké. Le courriel n'est
-- jamais une clé d'autorisation : l'identité est (issuer, subject).

CREATE TABLE google_identity_associations (
  issuer       TEXT NOT NULL,
  subject      TEXT NOT NULL,
  tenant_id    TEXT NOT NULL REFERENCES tenants(id),
  actor        TEXT NOT NULL,
  scopes       TEXT NOT NULL CHECK (scopes <> ''),
  email_hint   TEXT,
  enabled      BIGINT NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
  created_at   BIGINT NOT NULL,
  updated_at   BIGINT NOT NULL,
  PRIMARY KEY (issuer, subject)
);
CREATE INDEX idx_google_identity_tenant
  ON google_identity_associations (tenant_id);

CREATE TABLE browser_sessions (
  id_hash      TEXT PRIMARY KEY,
  issuer       TEXT NOT NULL,
  subject      TEXT NOT NULL,
  tenant_id    TEXT NOT NULL REFERENCES tenants(id),
  actor        TEXT NOT NULL,
  email        TEXT,
  csrf_hash    TEXT NOT NULL,
  created_at   BIGINT NOT NULL,
  expires_at   BIGINT NOT NULL,
  revoked_at   BIGINT
);
CREATE INDEX idx_browser_sessions_identity
  ON browser_sessions (issuer, subject);
CREATE INDEX idx_browser_sessions_expires
  ON browser_sessions (expires_at);

CREATE TABLE oidc_transactions (
  id_hash      TEXT PRIMARY KEY,
  created_at   BIGINT NOT NULL,
  expires_at   BIGINT NOT NULL
);
CREATE INDEX idx_oidc_transactions_expires
  ON oidc_transactions (expires_at);
