-- 0012_statement_line_fee_source.sql : lier chaque ligne de frais a sa
-- ligne source (#81).
-- POST .../allocations cree la ligne de frais (is_fee = 1) sans modifier la
-- ligne importee ; sans lien vers la source, une double soumission recreait
-- une seconde ligne de frais pour la meme operation. `fee_source_line_id`
-- designe la ligne dont les frais ont ete separes ; l'index unique partiel
-- garantit au plus une ligne de frais par ligne source — la contrainte est
-- le garde-fou anti-doublon, pas un test applicatif (course entre deux
-- soumissions concurrentes).
-- Les lignes de frais creees par l'ancien POST .../split gardent
-- fee_source_line_id NULL : leur montant a deja ete deduit de la ligne
-- source (UPDATE amount_xof), elles ne comptent donc pas dans les frais
-- separes par .../allocations.
ALTER TABLE statement_lines
  ADD COLUMN fee_source_line_id TEXT REFERENCES statement_lines(id);
CREATE UNIQUE INDEX uq_statement_lines_fee_source
  ON statement_lines (tenant_id, fee_source_line_id)
  WHERE fee_source_line_id IS NOT NULL;
