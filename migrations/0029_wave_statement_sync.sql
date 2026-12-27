-- 0029_wave_statement_sync.sql : synchronisation lecture seule Wave
-- (#169) vers le rapprochement existant.
--
-- Un lot (`statement_sync_batches`) = un jour opérateur pour un
-- compte financier Mobile Money WAVE d'un tenant. Le document source
-- interne du lot porte les lignes importées (`statement_lines`,
-- inchangées dans leur structure) ; aucun second rapprochement.
-- `cursor` est le checkpoint de reprise : il n'avance que dans la
-- même transaction que les lignes de la page qu'il dépasse.
-- `last_balance_xof` est le solde portefeuille attendu après le
-- dernier mouvement traité quand il est connu (chaîne de soldes
-- vérifiable à la reprise) ; NULL si l'opérateur n'a fourni aucun
-- solde. Les compteurs décrivent la dernière exécution.
--
-- `statement_line_provenance` trace chaque ligne importée par l'API :
-- compte, source, date et horodatage opérateur, identifiant
-- d'opération, distinction mouvement/extourne et composante
-- principal/frais. La clé d'événement
-- `transaction_id|MOVEMENT|REVERSAL|PRINCIPAL|FEE` est unique par
-- tenant+compte : un paiement et son extourne partagent le même
-- `transaction_id` sans collision, et un rejeu ne crée aucun
-- doublon. Limite documentée (docs/wave-sync.md) : deux extournes
-- indiscernables (même identifiant, même clé) ne peuvent pas être
-- distinguées ; la seconde devient un candidat à vérifier.
-- Équation vérifiée par contrainte : effet portefeuille =
-- principal + composante frais (signée).
--
-- `statement_sync_candidates` : événements signalés à vérifier
-- (conflit fichier/API, référence non prouvée, extourne
-- indiscernable...). Un lot porteur de candidats reste hors des
-- lignes proposées (aucune suggestion générée) jusqu'à arbitrage
-- humain ; rien n'est fusionné ni corrigé en silence.
--
-- Aucun backfill : les relevés fichier historiques ne sont ni
-- réécrits ni dotés d'une provenance inventée.

CREATE TABLE statement_sync_batches (
  id                    TEXT PRIMARY KEY,
  tenant_id             TEXT NOT NULL REFERENCES tenants(id),
  financial_account_id  TEXT NOT NULL,
  source_mode           TEXT NOT NULL CHECK (source_mode IN ('API')),
  operator              TEXT NOT NULL CHECK (operator IN ('WAVE')),
  operator_date         TEXT NOT NULL,
  document_id           TEXT NOT NULL,
  status                TEXT NOT NULL
                        CHECK (status IN ('IN_PROGRESS', 'COMPLETED', 'TO_VERIFY', 'ERROR')),
  cursor                TEXT,
  last_balance_xof      BIGINT,
  imported_count        BIGINT NOT NULL DEFAULT 0 CHECK (imported_count >= 0),
  already_present_count BIGINT NOT NULL DEFAULT 0 CHECK (already_present_count >= 0),
  to_verify_count       BIGINT NOT NULL DEFAULT 0 CHECK (to_verify_count >= 0),
  last_error_code       TEXT,
  created_at            TEXT NOT NULL,
  updated_at            TEXT NOT NULL,
  UNIQUE (tenant_id, financial_account_id, operator, operator_date),
  UNIQUE (tenant_id, id),
  FOREIGN KEY (tenant_id, financial_account_id)
    REFERENCES financial_accounts(tenant_id, id),
  FOREIGN KEY (tenant_id, document_id)
    REFERENCES source_documents(tenant_id, id)
);

CREATE TABLE statement_line_provenance (
  statement_line_id   TEXT PRIMARY KEY,
  tenant_id           TEXT NOT NULL REFERENCES tenants(id),
  financial_account_id TEXT NOT NULL,
  sync_batch_id       TEXT NOT NULL,
  source_mode         TEXT NOT NULL CHECK (source_mode IN ('API')),
  operator            TEXT NOT NULL CHECK (operator IN ('WAVE')),
  operator_date       TEXT NOT NULL,
  operator_timestamp  TEXT NOT NULL,
  transaction_id      TEXT NOT NULL,
  event_kind          TEXT NOT NULL CHECK (event_kind IN ('MOVEMENT', 'REVERSAL')),
  component           TEXT NOT NULL CHECK (component IN ('PRINCIPAL', 'FEE')),
  event_key           TEXT NOT NULL,
  wallet_amount_xof   BIGINT NOT NULL CHECK (wallet_amount_xof <> 0),
  fee_component_xof   BIGINT NOT NULL,
  principal_amount_xof BIGINT NOT NULL CHECK (principal_amount_xof <> 0),
  created_at          TEXT NOT NULL,
  UNIQUE (tenant_id, financial_account_id, event_key),
  CHECK (wallet_amount_xof = principal_amount_xof + fee_component_xof),
  FOREIGN KEY (tenant_id, statement_line_id)
    REFERENCES statement_lines(tenant_id, id),
  FOREIGN KEY (tenant_id, financial_account_id)
    REFERENCES financial_accounts(tenant_id, id),
  FOREIGN KEY (tenant_id, sync_batch_id)
    REFERENCES statement_sync_batches(tenant_id, id)
);
CREATE INDEX idx_stmt_provenance_account_date
  ON statement_line_provenance (tenant_id, financial_account_id, operator_date);

CREATE TABLE statement_sync_candidates (
  id                      TEXT PRIMARY KEY,
  sync_batch_id           TEXT NOT NULL,
  tenant_id               TEXT NOT NULL REFERENCES tenants(id),
  financial_account_id    TEXT NOT NULL,
  event_key               TEXT NOT NULL,
  transaction_id          TEXT NOT NULL,
  event_kind              TEXT NOT NULL CHECK (event_kind IN ('MOVEMENT', 'REVERSAL')),
  wallet_amount_xof       BIGINT NOT NULL CHECK (wallet_amount_xof <> 0),
  fee_component_xof       BIGINT NOT NULL,
  principal_amount_xof    BIGINT NOT NULL CHECK (principal_amount_xof <> 0),
  reason_code             TEXT NOT NULL CHECK (reason_code IN (
                            'INDISTINGUISHABLE_REVERSAL',
                            'EVENT_CONFLICT',
                            'AMBIGUOUS_FILE_REF',
                            'AMOUNT_MISMATCH_REF',
                            'FEE_NOT_IN_FILE',
                            'FEE_MISMATCH',
                            'FEE_WITHOUT_PRINCIPAL',
                            'UNPROVEN_FILE_CANDIDATE'
                          )),
  existing_statement_line_id TEXT,
  status                  TEXT NOT NULL DEFAULT 'TO_VERIFY'
                          CHECK (status IN ('TO_VERIFY')),
  created_at              TEXT NOT NULL,
  updated_at              TEXT NOT NULL,
  UNIQUE (sync_batch_id, event_key, reason_code),
  CHECK (wallet_amount_xof = principal_amount_xof + fee_component_xof),
  FOREIGN KEY (tenant_id, sync_batch_id)
    REFERENCES statement_sync_batches(tenant_id, id),
  FOREIGN KEY (tenant_id, financial_account_id)
    REFERENCES financial_accounts(tenant_id, id),
  FOREIGN KEY (tenant_id, existing_statement_line_id)
    REFERENCES statement_lines(tenant_id, id)
);
CREATE INDEX idx_stmt_candidates_account_status
  ON statement_sync_candidates (tenant_id, financial_account_id, status);
