-- 0003_money_routing.sql : comptes financiers (banque classique ET mobile money) + lignes de releve, meme modele de rapprochement.
-- Portable SQLite / PostgreSQL, memes regles que 0001 (BIGINT XOF entier, TEXT ids/dates, pas de flottants).
-- Choix du journal, configurable par tenant (decision utilisateur 2026-12-08 : toutes les options) :
--   * mobile money -> journal dedie (ex. MM), eventuellement un journal par operateur (MM-WAVE, MM-OM...) ; ou -> journal de banque (BQ)
--   * releve bancaire classique -> journal de banque (BQ)
-- Le journal est porte par le compte financier : changer d'option = changer financial_accounts.journal_code, sans migration.
-- Plusieurs journaux de kind MOBILE_MONEY par tenant sont possibles (cle journal_codes = tenant_id + code).

CREATE TABLE financial_accounts (
  id                  TEXT PRIMARY KEY,
  tenant_id           TEXT NOT NULL REFERENCES tenants(id),
  kind                TEXT NOT NULL CHECK (kind IN ('BANK', 'MOBILE_MONEY')),
  label               TEXT NOT NULL,                    -- ex. "SGBCI compte courant", "Wave entreprise"
  mm_operator         TEXT CHECK (mm_operator IN ('WAVE', 'ORANGE_MONEY', 'MTN_MOMO', 'MIXX_BY_YAS', 'FLOOZ', 'MOOV_MONEY', 'OTHER')),
  external_ref        TEXT,                             -- IBAN / numero de compte / numero MM
  ledger_account_code TEXT NOT NULL REFERENCES accounts(code),  -- 52x banque ; 55x mobile money (CLAUDE.md section 3.4)
  journal_code        TEXT NOT NULL,                    -- journal d'imputation, choisi par le tenant
  is_active           INTEGER NOT NULL DEFAULT 1 CHECK (is_active IN (0, 1)),
  created_at          TEXT NOT NULL,
  CHECK ((kind = 'MOBILE_MONEY') = (mm_operator IS NOT NULL)),
  CHECK ((kind = 'BANK'         AND SUBSTR(ledger_account_code, 1, 2) = '52')
      OR (kind = 'MOBILE_MONEY' AND SUBSTR(ledger_account_code, 1, 2) = '55')),
  FOREIGN KEY (tenant_id, journal_code) REFERENCES journal_codes(tenant_id, code)
);
CREATE INDEX idx_fin_accounts_tenant ON financial_accounts (tenant_id, kind);

-- Une ligne de releve (bancaire ou mobile money) = meme structure. Montant signe : > 0 encaissement, < 0 decaissement.
-- Les frais MM sont des lignes a part (is_fee = 1), imputees en 631/6317 (CLAUDE.md), jamais fusionnees au principal.
CREATE TABLE statement_lines (
  id                   TEXT PRIMARY KEY,
  tenant_id            TEXT NOT NULL REFERENCES tenants(id),
  financial_account_id TEXT NOT NULL REFERENCES financial_accounts(id),
  document_id          TEXT NOT NULL REFERENCES source_documents(id),
  line_no              INTEGER NOT NULL CHECK (line_no >= 1),
  value_date           TEXT NOT NULL,                   -- YYYY-MM-DD
  label                TEXT NOT NULL,
  amount_xof           BIGINT NOT NULL CHECK (amount_xof <> 0),
  balance_after_xof    BIGINT,
  counterparty         TEXT,
  bank_ref             TEXT,                            -- reference banque / id de transaction operateur
  is_fee               INTEGER NOT NULL DEFAULT 0 CHECK (is_fee IN (0, 1)),
  match_status         TEXT NOT NULL DEFAULT 'UNMATCHED'
                       CHECK (match_status IN ('UNMATCHED', 'SUGGESTED', 'MATCHED', 'IGNORED')),
  matched_entry_id     TEXT REFERENCES journal_entries(id),
  created_at           TEXT NOT NULL,
  UNIQUE (document_id, line_no),
  CHECK ((match_status = 'MATCHED') = (matched_entry_id IS NOT NULL) OR match_status = 'SUGGESTED')
);
CREATE INDEX idx_stmt_account_date ON statement_lines (financial_account_id, value_date);
CREATE INDEX idx_stmt_status ON statement_lines (tenant_id, match_status);
-- Anti-doublon d'import : meme reference sur le meme compte une seule fois.
CREATE UNIQUE INDEX idx_stmt_bank_ref ON statement_lines (financial_account_id, bank_ref);
