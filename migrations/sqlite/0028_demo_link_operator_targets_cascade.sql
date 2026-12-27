-- #167 audit : supprimer le droit opérateur doit supprimer ses
-- cibles en cascade. En 0027, la cible référençait l'identité
-- navigateur : supprimer `demo_link_operators` laissait les
-- cibles, et réaccorder le seul droit les ressuscitait.
-- Rebuild SQLite : la cible référence désormais l'opérateur
-- (ON DELETE CASCADE). Les cibles orphelines déjà présentes
-- (sans opérateur) sont supprimées, jamais ressuscitées ; les
-- cibles d'un opérateur existant sont copiées à l'identique.
CREATE TABLE demo_link_operator_targets_new (
  identity_id TEXT NOT NULL
    REFERENCES demo_link_operators(identity_id) ON DELETE CASCADE,
  tenant_id   TEXT NOT NULL REFERENCES tenants(id),
  created_at  BIGINT NOT NULL,
  PRIMARY KEY (identity_id, tenant_id)
);
INSERT INTO demo_link_operator_targets_new (identity_id, tenant_id, created_at)
SELECT t.identity_id, t.tenant_id, t.created_at
FROM demo_link_operator_targets t
JOIN demo_link_operators o ON o.identity_id = t.identity_id;
DROP TABLE demo_link_operator_targets;
ALTER TABLE demo_link_operator_targets_new
  RENAME TO demo_link_operator_targets;
CREATE INDEX idx_demo_link_operator_targets_tenant
  ON demo_link_operator_targets (tenant_id);
