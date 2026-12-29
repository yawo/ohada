# Connexion Google en préprod (#163)

Google confirme l'identité, OHADA décide seul du tenant et des droits.
Aucune auto-inscription, aucun jeton Google dans le navigateur, le
jeton API manuel reste disponible pour les scripts et le dépannage.
**Désactivé par défaut** : rien ne se met en service sans les étapes
opérateur ci-dessous et un feu vert explicite.

## Principe

- Flux OIDC Web serveur `authorization_code` + PKCE S256,
  `state`/`nonce` aléatoires à usage unique liés au navigateur,
  retour Google `form_post`, scope `openid email` uniquement.
  Échange du code côté Rust (`openidconnect`) : signature et clés,
  émetteur, destinataire, expiration et nonce vérifiés. Pas
  d'accès aux API Google, pas de jeton de rafraîchissement.
  Découverte/JWKS en cache borné (1 h) ; un échec de vérification
  (rotation de clé Google) déclenche au plus une redécouverte
  forcée par minute puis une revérification complète, sans
  redémarrage ni assouplissement.
- Identité préautorisée indexée par `(issuer, sub)`, porteuse de
  plusieurs adhésions (`tenant_memberships`, #204) : une ligne par
  dossier, avec ses scopes et un drapeau propriétaire. Les droits
  sont lus sur l'adhésion au dossier actif, plus jamais sur
  l'identité. Le courriel vérifié ne sert qu'à l'enrôlement et à
  l'affichage ; jamais d'autorisation par courriel ou domaine.
- Session OHADA opaque, aléatoire, stockée hachée en base (SQLite
  et PostgreSQL, partagée entre instances), cookie
  `__Host-ohada_session` `Path=/; Secure; HttpOnly; SameSite=Lax`,
  expiration absolue 4 h par défaut, nouvel identifiant à chaque
  connexion, révocation en base à la déconnexion. La session démo
  (#164) a son propre cookie `__Host-ohada_demo_session` : si les
  deux coexistent (fins parallèles), Google décide seul côté
  serveur, la session démo présentée est révoquée, et
  expiration/déconnexion Google ne la font pas réapparaître
  (logout révoque et efface les deux cookies).
- Écritures sous cookie protégées CSRF : `Origin` exact +
  en-tête `X-OHADA-CSRF` propre à la session (reçu de `GET /me`,
  mémoire vive uniquement), formulaires multipart et déconnexion
  compris. Pas de CORS avec credentials : même origine uniquement.
- Modes mutuellement exclusifs : un en-tête `Authorization` fait
  décider le Bearer seul ; en mode manuel le navigateur n'envoie
  pas le cookie de session.
- Réponses API privées en `Cache-Control: private, no-store`
  (`/me`, données tenant, pièces, erreurs) ; à
  `session_expires_at`, l'onglet ouvert vide identité, caches et
  aperçus sans attendre une requête. Les réponses d'une ancienne
  génération de session (bascule, déconnexion) sont ignorées.
- Une session navigateur ne peut jamais appeler `POST /tenants`
  ni `POST /auth/rotate`. Droits de départ par dossier : `read`,
  plus `hitl` et/ou `settings` seulement si explicitement
  attribués sur l'adhésion (le droit de modifier les réglages est
  isolé du provisionnement et doit être approuvé avant activation).
- Le dossier actif est porté par la session
  (`browser_sessions.active_tenant_id`) : toutes les routes
  métier exigent le dossier du chemin égal au dossier actif,
  sinon 403, même avec une adhésion sur l'autre dossier. Changer
  de dossier est une action serveur (`POST /auth/session/dossier`,
  CSRF, adhésion exigée, audit `DOSSIER_SWITCHED`) qui renouvelle
  l'identifiant de session et incrémente la génération de liaison ;
  le front purge son cache et recharge. Si l'adhésion au dossier
  actif est retirée pendant la session, la requête métier suivante
  est refusée explicitement et l'écran revient au sélecteur :
  jamais de bascule silencieuse vers un autre dossier.
- Créer un dossier depuis l'écran exige le droit dédié
  `cabinet_operators` (distinct de `read`/`hitl`/`settings`,
  jamais implicite, jamais `admin`) ; l'identifiant est généré
  par le serveur, le créateur devient propriétaire, aucun jeton
  n'est émis. Un propriétaire gère les adhésions de son dossier ;
  le dernier propriétaire ne peut pas être retiré ; personne
  n'attribue un droit qu'il n'a pas sur le dossier.
- `browser_identities.tenant_id` et `browser_identities.scopes`
  restent en place (aucune reconstruction de table) : ils servent
  de dossier et de droits par défaut au backfill de la migration
  0040 et à l'enrôlement initial (identité sans aucune adhésion).
  Après migration, ils ne décident plus rien : un opérateur qui
  les modifierait ne changerait aucun droit. La désactivation
  d'une identité, elle, neutralise toutes ses adhésions.
- Jetons API, sessions démo et intake WhatsApp restent
  mono-dossier ; une session démo ne peut jamais basculer.

## Configuration serveur

| Variable | Rôle |
|---|---|
| `OHADA_GOOGLE_AUTH_ENABLED` | `true`/`1` pour activer ; absent/`false`/`0` = désactivé (défaut). Autre valeur = démarrage bloqué. |
| `GOOGLE_OIDC_ISSUER` | Autorité, ex. `https://accounts.google.com`. |
| `GOOGLE_OIDC_CLIENT_ID` | Client OAuth Web dédié à la préprod (côté serveur). |
| `GOOGLE_OIDC_CLIENT_SECRET` | Secret via Secret Manager, hors GitHub, jamais journalisé. |
| `OHADA_PUBLIC_ORIGIN` | Origine HTTPS exacte de préprod, ex. `https://…run.app`. L'URI de retour est `<origine>/auth/google/callback`. |
| `OHADA_BROWSER_SESSION_TTL_SECONDS` | Optionnel, 300 à 86400, défaut 14400 (4 h). |

Flag ouvert avec configuration incomplète ou invalide = démarrage
bloqué avant toute opération DB.

## Étapes opérateur (hors dépôt, canal privé)

1. Confirmer l'origine HTTPS de préprod et le mode d'audience
   Google Auth Platform (ex. External en test pour des comptes
   hors organisation, si disponible).
2. Créer un client OAuth Web dédié à la préprod avec l'URI de
   retour exacte `<origine>/auth/google/callback`.
3. Mettre le secret en Secret Manager, configurer les variables
   ci-dessus, garder `OHADA_GOOGLE_AUTH_ENABLED` fermé.
4. Préautoriser chaque identité (ci-dessous), vérifier la liste
   comptes/tenants/droits par canal privé.
5. Ouvrir le flag, déployer, puis smoke réel séparé (ci-dessous).

Ne jamais mettre identifiants, secrets, adresses ou données de
dossiers réels dans le dépôt, les fixtures ou les captures.

## Enrôlement d'une identité

L'association au `sub` est confirmée par l'opérateur, jamais liée
côté navigateur. Procédure contrôlée :

1. L'opérateur confirme hors bande le compte Google de la personne
   et le tenant/droits à attribuer (`read` par défaut).
2. Le `sub` vient d'un canal privé approuvé : fournisseur
   d'identité de l'organisation, ou ID token vérifié par
   l'opérateur hors application pour ce compte confirmé. Une
   tentative refusée ne révèle pas le `sub` (audit en HMAC) et ne
   lie aucun compte. Ne pas deviner un `sub`, ne pas utiliser le
   courriel comme clé.
3. Insertion administrée en base (exemple fictif) :

```sql
INSERT INTO browser_identities
  (id, issuer, subject, tenant_id, actor_id, display_email, scopes,
   disabled_at, created_at, updated_at)
VALUES
  ('identite-exemple', 'https://accounts.google.com', '<sub confirmé>',
   '<tenant>', '<acteur>', NULL, 'read', NULL,
   CAST(strftime('%s','now') AS INTEGER), CAST(strftime('%s','now') AS INTEGER));
```

Sur PostgreSQL, remplacer les deux `CAST(strftime(...))` par
`CAST(EXTRACT(EPOCH FROM now()) AS BIGINT)`.

Droits possibles : `read`, `read,hitl`, `read,settings`,
`read,hitl,settings`. Jamais `admin`.

À la première connexion, une identité sans aucune adhésion reçoit
l'adhésion propriétaire de son dossier par défaut avec ces droits
(enrôlement initial) ; ensuite, les adhésions se gèrent depuis
l'écran « Dossiers » par un propriétaire ou un opérateur cabinet,
ou par insertion administrée dans `tenant_memberships`. Ajouter un
collègue suppose qu'il ait déjà une identité préautorisée : l'écran
le retrouve par son courriel d'affichage mais le lie par son
identifiant d'identité ; un courriel inconnu est refusé
(« identité non préautorisée, voir l'opérateur »). Aucune
auto-inscription, aucune invitation par courriel. Le droit de
création de dossier s'attribue par insertion administrée dans
`cabinet_operators(identity_id, disabled_at, created_at, updated_at)`.

## Révocation et désactivation

Retirer une adhésion (écran « Dossiers » ou
`tenant_memberships.disabled_at`) prend effet à la requête
suivante, session en cours comprise. Désactiver une identité rend
ses sessions inutilisables immédiatement et neutralise toutes ses
adhésions ; révoquer aussi les lignes de session :

```sql
UPDATE browser_identities SET disabled_at = <epoch> WHERE id = '<id>';
UPDATE browser_sessions SET revoked_at = <epoch>
 WHERE identity_id = '<id>' AND revoked_at IS NULL;
```

La déconnexion utilisateur révoque sa session en base. L'expiration
absolue borne toute session oubliée.

## Rollback

Fermer `OHADA_GOOGLE_AUTH_ENABLED` et redéployer : le bouton
disparaît, le démarrage OIDC refuse, le cookie de session
n'authentifie plus, le Bearer manuel continue de fonctionner.
Les tables `browser_identities`, `oidc_transactions` et
`browser_sessions` (migration 0022, additive) peuvent rester en
place ; aucune migration destructive.

## Exploitabilité

- Aucun identifiant de session, code OAuth, jeton Google, secret
  ni courriel en clair dans les erreurs, traces et journaux
  applicatifs : les audits portent des HMAC et des codes bornés.
  Le retour `form_post` évite le code en query string ; la
  redirection finale est une URL propre, sans cache ni referrer.
- Vérifier en préprod que les journaux Cloud Run ne contiennent
  ni code ni cookie : le callback est un POST, l'URL journalisée
  ne porte pas le corps.

## Smoke Google réel (séparé, après feu vert)

Un seul compte autorisé, données fictives :

1. `GET /health` répond 200.
2. Ouvrir `/connexion`, « Se connecter avec Google », compte
   autorisé : arrivée sur l'accueil, bon tenant affiché, bouton
   « Se déconnecter » présent.
3. Actualiser : session toujours valide. Se déconnecter :
   retour `/connexion`, écrans métier fermés, bouton retour du
   navigateur sans données de l'ancienne session.
4. Compte Google non préautorisé : « Compte non autorisé »,
   aucune écriture, aucun tenant affiché.
5. Annuler chez Google : « Connexion annulée ».
6. Contrôler les journaux : aucun code, cookie, jeton ni courriel.
