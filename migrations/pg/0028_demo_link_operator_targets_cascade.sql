-- #167 audit : supprimer le droit opérateur doit supprimer ses
-- cibles en cascade. En 0027, la cible référençait l'identité
-- navigateur : supprimer `demo_link_operators` laissait les
-- cibles, et réaccorder le seul droit les ressuscitait.
-- Les cibles orphelines déjà présentes (sans opérateur) sont
-- supprimées, jamais ressuscitées ; la clé étrangère référence
-- désormais l'opérateur (ON DELETE CASCADE).
DELETE FROM demo_link_operator_targets t
WHERE NOT EXISTS (
  SELECT 1 FROM demo_link_operators o
  WHERE o.identity_id = t.identity_id
);
ALTER TABLE demo_link_operator_targets
  DROP CONSTRAINT IF EXISTS demo_link_operator_targets_identity_id_fkey;
ALTER TABLE demo_link_operator_targets
  ADD CONSTRAINT demo_link_operator_targets_identity_id_fkey
  FOREIGN KEY (identity_id)
  REFERENCES demo_link_operators(identity_id) ON DELETE CASCADE;
