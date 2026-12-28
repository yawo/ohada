-- 0036_vat_filings.sql : trace de dépôt de la déclaration TVA (#201).
--
-- Le dépôt reste manuel (portail OTR ou équivalent) : l'application
-- ne transmet rien, elle enregistre qui a déposé, quand, avec quelle
-- référence, et les totaux tels que déposés (`totals_json`, montants
-- XOF en chaînes) pour signaler ensuite tout écart si le mois est
-- rouvert puis corrigé. La déclaration elle-même n'est jamais figée :
-- elle se recalcule depuis les écritures POSTED du mois et le solde
-- du compte de crédit du pack à la veille du mois.
-- Une seule déclaration active (non révoquée) par dossier et par mois :
-- un second dépôt exige d'abord la révocation motivée du premier
-- (scope settings, auditée), ce qui rend le double envoi impossible
-- en base, SQLite comme PostgreSQL. Même SQL sur les deux moteurs.
CREATE TABLE vat_filings (
  id           TEXT PRIMARY KEY,
  tenant_id    TEXT NOT NULL REFERENCES tenants(id),
  period_key   TEXT NOT NULL CHECK (LENGTH(period_key) = 7),  -- YYYY-MM
  filed_at     TEXT NOT NULL,  -- YYYY-MM-DD, date du dépôt manuel
  filed_by     TEXT NOT NULL,  -- acteur authentifié ayant enregistré le dépôt
  reference    TEXT,           -- référence du dépôt (récépissé portail), si fournie
  note         TEXT,
  totals_json  TEXT NOT NULL,  -- totaux tels que déposés (XOF en chaînes)
  created_at   TEXT NOT NULL,
  revoked_at   TEXT,
  revoked_by   TEXT,
  revoke_note  TEXT,
  CHECK ((revoked_at IS NULL) = (revoked_by IS NULL))
);
CREATE INDEX idx_vat_filings_tenant_period
  ON vat_filings (tenant_id, period_key);
CREATE UNIQUE INDEX uq_vat_filings_active
  ON vat_filings (tenant_id, period_key)
  WHERE revoked_at IS NULL;
