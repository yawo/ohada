-- 0030_wave_sync_claims.sql : un seul lot Wave en vol par compte et
-- par jour (#174), garde robuste multi-instance.
--
-- La route de synchronisation revendique atomiquement tous les
-- jours de la plage demandée avant tout appel sortant : l'insertion
-- (ou la reprise d'une revendication expirée) tranche en base, donc
-- deux instances du serveur ne peuvent pas synchroniser le même
-- compte le même jour ; le second appel reçoit 409
-- SYNC_IN_PROGRESS. La revendication porte un jeton aléatoire
-- propre à l'exécution (jamais la clé Wave, jamais exposé) et une
-- échéance renouvelée pendant la synchronisation : un processus
-- interrompu ne bloque le compte que jusqu'à l'échéance, après quoi
-- la reprise du lot (curseur 0029) reste possible. La libération ne
-- supprime que les lignes du jeton de l'exécution.
--
-- Aucune donnée existante n'est migrée : les lots 0029 (historique,
-- curseurs, candidats) sont inchangés, la table naît vide.

CREATE TABLE statement_sync_claims (
  tenant_id             TEXT NOT NULL REFERENCES tenants(id),
  financial_account_id  TEXT NOT NULL,
  operator              TEXT NOT NULL CHECK (operator IN ('WAVE')),
  operator_date         TEXT NOT NULL,
  claim_token           TEXT NOT NULL,
  claimed_at            BIGINT NOT NULL,
  expires_at            BIGINT NOT NULL,
  PRIMARY KEY (tenant_id, financial_account_id, operator, operator_date),
  FOREIGN KEY (tenant_id, financial_account_id)
    REFERENCES financial_accounts(tenant_id, id)
);
