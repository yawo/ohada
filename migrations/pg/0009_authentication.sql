ALTER TABLE audit_log ALTER COLUMN tenant_id DROP NOT NULL;

CREATE TABLE api_tokens (
  id          TEXT PRIMARY KEY,
  tenant_id   TEXT NOT NULL REFERENCES tenants(id),
  actor       TEXT NOT NULL,
  token_hash  TEXT NOT NULL UNIQUE,
  scopes      TEXT NOT NULL CHECK (scopes <> ''),
  created_at  TEXT NOT NULL,
  revoked_at  TEXT
);
CREATE INDEX idx_api_tokens_tenant ON api_tokens (tenant_id);

CREATE TABLE api_auth_state (
  token_hash             TEXT PRIMARY KEY,
  failures               BIGINT NOT NULL,
  failure_window_start   BIGINT NOT NULL,
  locked_until           BIGINT,
  rate_window_start      BIGINT NOT NULL,
  request_count          BIGINT NOT NULL,
  updated_at             BIGINT NOT NULL
);
CREATE INDEX idx_api_auth_state_updated ON api_auth_state (updated_at);
