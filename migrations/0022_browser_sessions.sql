-- #163 : connexion Google (OIDC serveur) et sessions navigateur.
--
-- Identités préautorisées par un opérateur : exactement un tenant par
-- identité en V1, indexée par (issuer, subject). Le courriel vérifié
-- n'est qu'une donnée d'enrôlement/affichage (display_email), jamais
-- une clé d'autorisation. Aucune auto-inscription : sans ligne ici,
-- le callback refuse. Scopes navigateur bornés : read obligatoire,
-- hitl et settings seulement si explicitement attribués ; jamais
-- admin (POST /tenants et POST /auth/rotate restent Bearer admin).
CREATE TABLE browser_identities (
  id            TEXT PRIMARY KEY,
  issuer        TEXT NOT NULL,
  subject       TEXT NOT NULL,
  tenant_id     TEXT NOT NULL REFERENCES tenants(id),
  actor_id      TEXT NOT NULL,
  display_email TEXT,
  scopes        TEXT NOT NULL CHECK (scopes IN (
                  'read',
                  'read,hitl',
                  'read,settings',
                  'read,hitl,settings'
                )),
  disabled_at   BIGINT,
  created_at    BIGINT NOT NULL,
  updated_at    BIGINT NOT NULL,
  UNIQUE (issuer, subject)
);
CREATE INDEX idx_browser_identities_tenant ON browser_identities (tenant_id);

-- Transactions OIDC en cours (state/nonce/PKCE), durée courte, à
-- usage unique : la ligne est supprimée atomiquement au callback,
-- succès, annulation ou échec. id_hash/state_hash sont des HMAC du
-- cookie de transaction et du state ; nonce et PKCE verifier sont
-- les valeurs éphémères nécessaires à l'échange, jamais journalisées
-- et purgées à l'expiration. L'accès base reste donc sensible.
CREATE TABLE oidc_transactions (
  id_hash        TEXT PRIMARY KEY,
  state_hash     TEXT NOT NULL UNIQUE,
  nonce          TEXT NOT NULL,
  pkce_verifier  TEXT NOT NULL,
  created_at     BIGINT NOT NULL,
  expires_at     BIGINT NOT NULL
);
CREATE INDEX idx_oidc_transactions_expires ON oidc_transactions (expires_at);

-- Sessions navigateur : identifiant opaque aléatoire côté cookie,
-- seul son HMAC est stocké. Partagées entre instances via la base
-- (SQLite et PostgreSQL), expiration absolue, révocation en base à
-- la déconnexion ; une identité désactivée rend ses sessions
-- inutilisables immédiatement (contrôle à chaque requête).
CREATE TABLE browser_sessions (
  id_hash      TEXT PRIMARY KEY,
  identity_id  TEXT NOT NULL REFERENCES browser_identities(id),
  created_at   BIGINT NOT NULL,
  expires_at   BIGINT NOT NULL,
  revoked_at   BIGINT,
  last_seen_at BIGINT NOT NULL
);
CREATE INDEX idx_browser_sessions_identity ON browser_sessions (identity_id);
CREATE INDEX idx_browser_sessions_expires ON browser_sessions (expires_at);
