# Connexion Google en préproduction (#163)

Google confirme l'identité, OHADA décide seul du tenant et des droits.
Aucune auto-inscription, aucune autorisation par domaine ou suffixe
d'adresse, aucun lien de compte côté navigateur. Le jeton API Bearer
reste disponible pour les scripts et le dépannage, inchangé.

## Principe

- Flux OIDC Web serveur `authorization_code` avec PKCE S256, `state`
  et `nonce` aléatoires à usage unique (10 minutes), liés au
  navigateur par un cookie de transaction temporaire distinct du
  cookie de session.
- Retour Google en `form_post` uniquement. Si la découverte Google
  n'annonce pas `form_post`, la connexion refuse de démarrer plutôt
  que d'exposer le code en query string.
- Scope `openid email` uniquement. Aucun jeton Google ni secret
  client dans le JavaScript, `localStorage`, les logs ou les réponses
  applicatives. Aucun accès aux API Google, aucun jeton de
  rafraîchissement.
- L'identité est indexée par `(issuer Google, sub)`. Le courriel
  vérifié sert à l'enrôlement contrôlé ou à l'affichage, jamais de
  clé d'autorisation permanente : même courriel avec un autre `sub`
  = refus ; courriel modifié avec le même `sub` = même tenant.
- Chaque identité préautorisée est associée à exactement un tenant.
  Refus par défaut : identité inconnue, désactivée ou ambiguë.
- Scopes définis côté API depuis l'association : `read`, plus `hitl`
  seulement si explicitement attribué. Jamais `admin` en session
  navigateur. Une session ne peut jamais appeler `POST /tenants` ni
  `POST /auth/rotate`, même si une future association donnait un
  droit de réglages (autorisation à isoler et approuver avant
  activation si le test préprod l'exige).
- Session OHADA opaque, aléatoire, révocable, stockée hachée en base
  (SQLite et PostgreSQL, partagée entre instances Cloud Run).
  Cookie hôte seul `__Host-ohada_session`, `Path=/`, `Secure`,
  `HttpOnly`, `SameSite=Lax`, durée absolue courte configurable
  (4 h par défaut), identifiant renouvelé à chaque connexion,
  invalidé en base à la déconnexion, à la désactivation de
  l'association et à l'expiration. Les droits en vigueur sont relus
  à chaque requête.
- Session cookie même-origine uniquement. Toutes les écritures sous
  cookie (multipart et déconnexion compris) exigent l'`Origin` exact
  configuré et l'en-tête `X-Ohada-CSRF` propre à la session. Pas de
  CORS avec credentials.
- Modes navigateur et manuel mutuellement exclusifs : pas de Bearer
  en mode session, pas de cookie authentifiant en repli une requête
  Bearer, pas de cookie envoyé en mode manuel.

## Activation (opérateur autorisé, hors de cette PR)

Aucune ressource Cloud n'est créée ni modifiée par le code. Étapes
opérateur, dans l'ordre :

1. Confirmer l'origine HTTPS de préproduction à retenir et le mode
   d'audience Google Auth Platform (par exemple External en test
   pour des comptes hors organisation, si disponible).
2. Créer un client OAuth Web dédié à la préproduction, avec l'URI de
   retour exacte : `https://<origine-preprod>/auth/google/callback`.
3. Vérifier l'autorisation de configurer le projet et établir la
   liste comptes / tenants / scopes par canal privé. Aucun
   identifiant, secret, adresse ou donnée de dossier réel dans le
   dépôt, les fixtures ou les captures.
4. Configurer le service (secret via Secret Manager, hors GitHub) :

   | Variable | Valeur |
   |---|---|
   | `OHADA_GOOGLE_AUTH_ENABLED` | `true` (désactivé par défaut) |
   | `GOOGLE_OIDC_CLIENT_ID` | client ID du client OAuth Web préprod |
   | `GOOGLE_OIDC_CLIENT_SECRET` | secret client, via Secret Manager |
   | `OHADA_PUBLIC_ORIGIN` | origine HTTPS exacte, sans chemin |
   | `GOOGLE_OIDC_REDIRECT_URI` | optionnel ; si présent, exactement `<origine>/auth/google/callback` |
   | `OHADA_SESSION_TTL_SECONDS` | optionnel, 300 à 86400, défaut 14400 |

   Configuration incomplète ou incohérente avec le flag ouvert =
   démarrage bloqué, jamais de repli silencieux. L'autorité est
   fixée dans le code à `https://accounts.google.com` ; découverte,
   URL de retour et audience (client ID) sont fixées par la
   configuration. Signature et clés Google, émetteur, destinataire,
   expiration et nonce sont vérifiés à chaque connexion.
5. Enrôler chaque identité (voir ci-dessous), puis déployer.
6. Smoke réel séparé, après feu vert : un seul compte autorisé,
   vérifier `/health`, la connexion, le bon tenant d'après `/me`, la
   déconnexion, et qu'aucun identifiant de session, code OAuth ni
   jeton ne remonte dans les erreurs, traces et journaux Cloud Run.

## Enrôlement et révocation

Le `sub` est confirmé par l'opérateur hors navigateur (par exemple
depuis la console Google ou un premier refus journalisé sans
courriel), jamais lié côté navigateur :

```bash
DATABASE_URL=... api-server google-identity enroll \
  --subject <sub-google-confirme> \
  --tenant <tenant-id> \
  --actor <acteur> \
  --scopes read,hitl \
  --email-hint <courriel-affiche-optionnel>

DATABASE_URL=... api-server google-identity disable \
  --subject <sub-google>
```

- `enroll` refuse un tenant inconnu, des scopes hors `read`/`hitl`,
  et toute réassociation d'une identité déjà associée (désactiver
  d'abord, jamais de réassociation implicite).
- `disable` désactive l'association et révoque immédiatement toutes
  ses sessions, sur toutes les instances.
- Le courriel d'indice n'est qu'un affichage ; il ne donne aucun
  droit.

## Rollback

Mettre `OHADA_GOOGLE_AUTH_ENABLED=false` (ou retirer la variable) et
redéployer : l'écran de connexion n'affiche plus le bouton Google,
aucun cookie n'authentifie, le Bearer et les six écrans sont
inchangés. Les tables `google_identity_associations`,
`browser_sessions` et `oidc_transactions` (migration 0022, additive)
peuvent rester en place ; les sessions existantes deviennent
inutilisables dès le flag fermé.

## Journaux

Les événements `GOOGLE_LOGIN_SUCCESS`, `GOOGLE_LOGIN_FAILURE`
(motif codé : annulation, state, rejeu, identité inconnue ou
désactivée…) et `GOOGLE_LOGOUT` sont journalisés sans courriel, sans
`sub` en clair (haché), sans code OAuth ni jeton. Ne jamais
journaliser courriels ni secrets en clair.
