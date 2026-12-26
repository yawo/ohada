-- #166 tour 4 : liaison navigateur opaque (cookie distinct, stockée
-- hachée) partagée par le parcours Google et le parcours démo du
-- même navigateur. Le callback Google et la déconnexion révoquent
-- définitivement, côté serveur et dans leur transaction, les
-- sessions démo de cette liaison — même si le cookie démo n'est
-- pas présenté avec la requête et sans attendre une requête
-- commune portant les deux cookies. Les démos d'autres
-- navigateurs (autre liaison) ne sont pas touchées.
ALTER TABLE browser_sessions ADD COLUMN browser_binding_hash TEXT;
ALTER TABLE oidc_transactions ADD COLUMN browser_binding_hash TEXT;
CREATE INDEX idx_browser_sessions_binding
  ON browser_sessions (browser_binding_hash);
