-- #92 (repris apres revue) : anti-doublon limite a la proposition
-- initiale. Une extraction donne lieu a exactement une proposition
-- initiale envoyee en validation humaine ; en revanche l'extourne
-- (reverses_entry_id) et l'ecriture de remplacement d'une correction
-- reprennent le meme extraction_id et doivent rester possibles, y
-- compris en cycles repetes. Un index unique sur
-- journal_entries(tenant_id, extraction_id) bloquerait ces ecritures
-- legitimes : l'unicite vit donc dans cette table, alimentee
-- uniquement par l'envoi initial (send_proposal_to_hitl), jamais par
-- l'extourne ni par la correction.
CREATE TABLE proposal_hitl_entries (
  tenant_id     TEXT NOT NULL REFERENCES tenants(id),
  extraction_id TEXT NOT NULL,
  entry_id      TEXT NOT NULL,
  created_at    TEXT NOT NULL,
  PRIMARY KEY (tenant_id, extraction_id),
  UNIQUE (tenant_id, entry_id),
  FOREIGN KEY (tenant_id, entry_id) REFERENCES journal_entries(tenant_id, id),
  FOREIGN KEY (tenant_id, extraction_id) REFERENCES extractions(tenant_id, id)
);
-- Historique existant : la proposition initiale d'une extraction est la
-- plus ancienne ecriture non-extourne portant une tache HITL (l'envoi
-- initial cree toujours la tache ; extourne et remplacement n'en ont
-- pas). INSERT...SELECT, aucun UPDATE : les garde-fous interdisent de
-- modifier une ecriture POSTED, et rien n'est detruit.
INSERT INTO proposal_hitl_entries (tenant_id, extraction_id, entry_id, created_at)
SELECT tenant_id, extraction_id, id, created_at
FROM (
  SELECT e.tenant_id AS tenant_id, e.extraction_id AS extraction_id,
         e.id AS id, e.created_at AS created_at,
         ROW_NUMBER() OVER (
           PARTITION BY e.tenant_id, e.extraction_id
           ORDER BY e.created_at, e.id
         ) AS rn
  FROM journal_entries e
  WHERE e.extraction_id IS NOT NULL
    AND e.reverses_entry_id IS NULL
    AND EXISTS (
      SELECT 1 FROM hitl_tasks t
      WHERE t.tenant_id = e.tenant_id AND t.entry_id = e.id
    )
) ranked
WHERE rn = 1;
-- Une seule tache HITL par ecriture (double soumission concurrente).
CREATE UNIQUE INDEX uq_hitl_tasks_tenant_entry
  ON hitl_tasks (tenant_id, entry_id);
