-- #164 tour 2 : échange démo en deux temps. L'échange consomme
-- l'invitation et crée la session, mais ne dépose aucun cookie :
-- il rend un claim court (haché ici) que le navigateur ne présente
-- qu'après revalidation multi-onglets (génération/configuration et
-- /me). Le claim fait tourner l'identifiant de session et dépose
-- alors seulement le cookie, en refusant si une session (Google
-- notamment) est devenue active entre-temps.
ALTER TABLE demo_invitations ADD COLUMN claim_hash TEXT;
ALTER TABLE demo_invitations ADD COLUMN claim_expires_at BIGINT;
CREATE UNIQUE INDEX idx_demo_invitations_claim_hash
  ON demo_invitations (claim_hash);
