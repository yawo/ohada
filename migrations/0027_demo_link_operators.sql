-- #167 : émission de liens de démo depuis Réglages par un opérateur
-- habilité, liens jetables (15 min, usage unique, #164) et liens
-- durables réutilisables révocables manuellement.
--
-- Droit dédié, distinct des scopes ordinaires (`read`/`hitl`/
-- `settings`, jamais `admin`) : une ligne `demo_link_operators`
-- par identité navigateur Google habilitée, et une ligne
-- `demo_link_operator_targets` par tenant fictif accordé à cet
-- opérateur. La liste globale `OHADA_DEMO_TENANT_IDS` reste
-- nécessaire mais ne vaut pas délégation : l'API revérifie droit
-- et cible à chaque émission/révocation, donc un retrait
-- (suppression de ligne ou `disabled_at`) prend effet à la
-- requête suivante, sans redéploiement.
--
-- `demo_invitations.kind` distingue les deux types. Les lignes
-- #164 préexistantes deviennent `disposable` par défaut, sans
-- réécriture de leur code, de leur expiration ni de leur
-- historique : elles restent échangeables/révocables comme avant.
-- Un lien durable est une invitation parente (`kind='durable'`,
-- `expires_at` sentinelle lointaine, jamais consommée) ; chaque
-- échange crée une invitation enfant jetable déjà consommée
-- (`parent_invitation_id`, code interne inconnu) portant le claim
-- et la session du parcours #166 inchangé. Révoquer le parent
-- révoque enfants, identités et sessions en cascade.
ALTER TABLE demo_invitations ADD COLUMN kind TEXT NOT NULL DEFAULT 'disposable'
  CHECK (kind IN ('disposable', 'durable'));
ALTER TABLE demo_invitations ADD COLUMN parent_invitation_id TEXT
  REFERENCES demo_invitations(id);
ALTER TABLE demo_invitations ADD COLUMN issued_by_identity_id TEXT
  REFERENCES browser_identities(id);
ALTER TABLE demo_invitations ADD COLUMN issued_by_actor TEXT;
ALTER TABLE demo_invitations ADD COLUMN last_used_at BIGINT;
CREATE INDEX idx_demo_invitations_kind_tenant
  ON demo_invitations (kind, tenant_id, revoked_at);
CREATE INDEX idx_demo_invitations_parent
  ON demo_invitations (parent_invitation_id);

CREATE TABLE demo_link_operators (
  identity_id TEXT PRIMARY KEY REFERENCES browser_identities(id),
  disabled_at BIGINT,
  created_at  BIGINT NOT NULL,
  updated_at  BIGINT NOT NULL
);

CREATE TABLE demo_link_operator_targets (
  identity_id TEXT NOT NULL REFERENCES browser_identities(id),
  tenant_id   TEXT NOT NULL REFERENCES tenants(id),
  created_at  BIGINT NOT NULL,
  PRIMARY KEY (identity_id, tenant_id)
);
CREATE INDEX idx_demo_link_operator_targets_tenant
  ON demo_link_operator_targets (tenant_id);
