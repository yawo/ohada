-- #114 (reprise apres revue) : une ecriture ne peut etre proposee
-- qu'a une seule ligne du releve, et rapprochee (MATCHED) qu'une
-- seule fois, y compris en concurrence (deux imports simultanes, ou
-- un import pendant une confirmation).
--
-- Les suggestions sont append-only (0007 : ni UPDATE ni DELETE) :
-- un index unique sur match_suggestions(tenant_id, candidate_entry_id)
-- bloquerait a vie une ecriture dont la ligne a ete ignoree ou
-- desapprochee. L'unicite vit donc, comme le marqueur 0014, dans
-- cette table de reservation ACTIVE : une ligne par ecriture
-- actuellement proposee (SUGGESTED) ou rapprochee (MATCHED).
-- La reservation est liberee quand la ligne sort de ces statuts
-- (ignore) ; l'extourne d'un paiement propose/rapproche et une
-- nouvelle ecriture de paiement (nouvel id) restent possibles.
-- suggestion_id n'a pas de cle etrangere : la reservation est
-- inseree avant la suggestion (ON CONFLICT DO NOTHING tranche la
-- course entre imports sans avorter la transaction d'import), la
-- suggestion suit immediatement dans la meme transaction.
CREATE TABLE match_entry_claims (
  tenant_id          TEXT NOT NULL REFERENCES tenants(id),
  candidate_entry_id TEXT NOT NULL,
  statement_line_id  TEXT NOT NULL,
  suggestion_id      TEXT,
  created_at         TEXT NOT NULL,
  PRIMARY KEY (tenant_id, candidate_entry_id),
  UNIQUE (tenant_id, suggestion_id),
  FOREIGN KEY (tenant_id, candidate_entry_id)
    REFERENCES journal_entries(tenant_id, id),
  FOREIGN KEY (tenant_id, statement_line_id)
    REFERENCES statement_lines(tenant_id, id)
);

-- Historique existant : reservations pour les lignes deja MATCHED
-- (ecriture rapprochee) et pour les suggestions des lignes encore
-- SUGGESTED. Les suggestions de lignes UNMATCHED/IGNORED sont de
-- l'historique inactif : aucune reservation, l'ecriture est libre.
-- Si l'historique viole deja l'unicite (meme ecriture proposee a
-- deux lignes SUGGESTED, ou rapprochee et proposee ailleurs), la
-- cle primaire fait echouer la migration entiere (transaction) :
-- rien n'est modifie ni detruit en silence, l'arbitrage humain
-- doit trancher avant de relancer la migration.
INSERT INTO match_entry_claims
  (tenant_id, candidate_entry_id, statement_line_id, suggestion_id, created_at)
SELECT l.tenant_id, l.matched_entry_id, l.id,
       (SELECT s.id FROM match_suggestions s
        WHERE s.tenant_id = l.tenant_id
          AND s.statement_line_id = l.id
          AND s.candidate_entry_id = l.matched_entry_id
        ORDER BY s.created_at, s.id
        LIMIT 1),
       l.created_at
FROM statement_lines l
WHERE l.match_status = 'MATCHED' AND l.matched_entry_id IS NOT NULL;

INSERT INTO match_entry_claims
  (tenant_id, candidate_entry_id, statement_line_id, suggestion_id, created_at)
SELECT s.tenant_id, s.candidate_entry_id, s.statement_line_id, s.id, s.created_at
FROM match_suggestions s
JOIN statement_lines l
  ON l.tenant_id = s.tenant_id AND l.id = s.statement_line_id
WHERE l.match_status = 'SUGGESTED';

-- Garde dure du rapprochement lui-meme : au plus une ligne MATCHED
-- par ecriture et par tenant. Partiel : le desapprochement
-- (MATCHED -> UNMATCHED) libere l'ecriture. Meme politique
-- d'historique que ci-dessus : une violation preexistante fait
-- echouer la creation de l'index, donc la migration, sans rien
-- modifier.
CREATE UNIQUE INDEX uq_statement_lines_matched_entry
  ON statement_lines (tenant_id, matched_entry_id)
  WHERE match_status = 'MATCHED' AND matched_entry_id IS NOT NULL;
