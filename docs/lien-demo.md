# Liens de démo jetables et durables (#164, #167)

Permettre à un invité d'ouvrir une démo OHADA sans compte Google ni
saisie de jeton : accès **lecture seule** à un tenant fictif approuvé,
pour une courte durée. **Désactivé par défaut** : rien ne se met en
service sans les étapes opérateur ci-dessous et un feu vert explicite
séparé (aucun déploiement, aucun changement IAM/IAP dans cette PR).

> **Ni jetable ni durable ne sont nominatifs.** Toute personne qui
> reçoit un jetable peut le consommer en premier ; toute personne qui
> reçoit un durable peut ouvrir une session jusqu'à sa révocation.
> N'envoyer un lien
> qu'à des destinataires validés, pour une démonstration fictive.
> Pour un collaborateur, un expert ou des données réelles, passer par
> la [connexion Google](connexion-google.md) avec une association
> approuvée.

## Principe

- Lien `<origine>/connexion/demo#code=…` : le code d'invitation est
  dans le **fragment**, jamais envoyé en HTTP ni en `Referer`, jamais
  un jeton API `ohada_…`, jamais une URL d'API contrôlée par le lien.
  La messagerie, le presse-papiers, une extension ou une capture
  peuvent néanmoins conserver le lien complet : le traiter comme un
  secret éphémère.
- Page d'atterrissage minimale, sans tiers ni télémétrie : le
  fragment est lu une fois et retiré immédiatement via
  `history.replaceState`, **avant** tout rendu et toute requête ;
  le code ne vit qu'en mémoire jusqu'à « Ouvrir la démo ». Aucun
  stockage navigateur, aucun écho du code (DOM, console, traces,
  journaux, erreurs, captures). Rechargement avant confirmation :
  rouvrir le lien. Un `GET` (aperçu de messagerie) ne consomme rien.
  Réponse d'atterrissage `Referrer-Policy: no-referrer`, échange en
  `Cache-Control: no-store`.
- À la confirmation, `POST /auth/demo/exchange` même origine, code
  dans le corps, aucune redirection suivie. Consommation **atomique
  en base** (`UPDATE … WHERE consumed_at IS NULL`) et création de la
  session dans la même transaction : deux POST concurrents, deux
  instances, un seul gagne. **Aucun cookie n'est déposé à
  l'échange** (jetable consommé atomiquement ; durable jamais
  consommé, chaque échange crée une identité et une invitation
  enfant à usage unique qui porte claim et session, le parcours
  claim/abort restant identique) : la réponse rend un claim court (2 min, mémoire
  navigateur uniquement, stocké haché). La page revalide son état
  multi-onglets (génération/configuration inchangées, `/me` sans
  session) puis présente le claim à `POST /auth/demo/claim` ; le
  serveur revérifie au moment du dépôt qu'aucune session n'est
  active, fait tourner l'identifiant de session et dépose alors
  seulement le cookie. Changement détecté : `POST
  /auth/demo/abort` brûle le claim, session démo révoquée, cookies
  Google/démo intacts. Code absent, invalide, expiré, révoqué ou déjà
  utilisé : refus générique, aucun détail.
- La session réutilise le socle #163 : cookie démo distinct
  protégé `__Host-ohada_demo_session` (jamais le cookie Google
  `__Host-ohada_session`, jamais un Bearer lisible par le JS),
  `/me` (`auth_method: "demo_session"`), gardes de tenant, audit,
  politique CSRF, logout. Scope **`read` seul**, tenant fictif de la
  liste explicite vérifié à l'échange **et à chaque requête** ;
  téléchargements, admin, HITL et mise à jour de Réglages refusés.
- Une session Google ou manuelle active n'est jamais remplacée
  silencieusement, y compris ouverte dans un autre onglet pendant
  l'échange : la garde intervient **avant** le dépôt du cookie
  (claim ci-dessus), le serveur refuse l'échange (409, code non
  consommé) comme le claim (409, claim brûlé, aucun `Set-Cookie`)
  si une session navigateur est active. Si les deux connexions
  finissent en parallèle et que les deux cookies coexistent,
  **Google a priorité côté serveur** : `/me` rend l'identité
  Google dans les deux onglets. Surtout, une **liaison
  navigateur** opaque signée côté serveur
  (`__Secure-ohada_browser_binding`, posée dès la page de
  connexion/démo, stockée hachée, jamais une authentification ;
  une valeur forgée ou altérée est non reconnue, remplacée, et
  n'alloue aucune ligne de verrou) relie les deux parcours du même navigateur :
  le callback Google révoque définitivement, dans sa transaction
  et erreurs propagées, les sessions démo de cette liaison —
  cookie démo présenté ou non, claim pas encore déposé compris,
  sans attendre une requête commune — et efface le cookie démo.
  La déconnexion fait de même pour toutes les sessions de la
  liaison, même cookies de session tombés (Origin exact exigé).
  Les démos d'autres navigateurs ne sont pas touchées.
  Ces transitions sont **sérialisées par liaison** (migration
  0026, ligne de verrou `browser_binding_locks` mise à jour en
  tête de transaction : verrou de ligne PostgreSQL, verrou
  d'écriture SQLite) : échange/claim démo, callback Google et
  déconnexion du même navigateur ne s'entrelacent jamais, y
  compris entre instances. Le callback et la déconnexion
  incrémentent la génération de la liaison ; un échange ou un
  claim commencé avant la bascule et débloqué après la voit
  changer et refuse (409, code non consommé / claim brûlé) au
  lieu de laisser une démo concurrente active.
  Expiration Google (cookie présent mais invalide = 401, aucun
  repli) et déconnexion ne font jamais réapparaître l'identité
  démo concurrente. La page
  invite à se
  déconnecter ou à utiliser une fenêtre privée, sans modifier
  l'URL API ni le jeton gardé par Réglages.
- TTL : **15 min** pour le code jetable ; le lien durable n'a pas
  d'expiration courte et reste réutilisable jusqu'à révocation
  manuelle (liste et révocation dans Réglages, cascade sur enfants,
  identités et sessions ouvertes par ce lien). Dans les deux cas,
  **60 min maximum** pour la session démo, toujours `read`. Quota d'échange **par source** : 30 échecs / 5 min
  verrouillent cette source seule 5 min (compteur en base, partagé
  entre instances, clé hachée préfixée). Par défaut, la source est
  l'adresse du pair TCP et `X-Forwarded-For` est entièrement
  ignoré. L'opérateur ne pose `OHADA_DEMO_TRUST_X_FORWARDED_FOR`
  que si la chaîne de confiance est établie (ex. Cloud Run direct
  `run.app`, aucun load balancer devant, front-end Google qui
  ajoute l'adresse du client en dernière entrée) : toutes les
  occurrences de l'en-tête sont alors lues dans l'ordre, bornées
  (8 occurrences, 1 Kio, 32 entrées), seule la dernière entrée
  compte, les entrées à gauche fournies par le client sont
  ignorées ; en-tête inexploitable ou hors bornes, repli pair TCP.
  IPv6 regroupée par /64. L'origine est validée avant tout accès
  base : une origine étrangère n'alimente aucun quota. Aucun
  secret journalisé ; audit émission/échange/claim/révocation des
  deux types par identifiant d'invitation non secret (type et
  parent le cas échéant, jamais code ni lien). Un parent durable
  actif n'est jamais purgé pour ancienneté ; enfants terminaux
  d'abord, parent révoqué seulement après rétention et sans enfant
  restant, audit conservé. Enregistrements terminaux,
  claims expirés et compteurs de quota démo purgés après 24 h de
  rétention, hors chemin public : tâche de fond du serveur
  (démarrage puis chaque heure) ou `purge` ci-dessous, jamais à
  l'échange. Les lignes de verrou de liaison sont purgées après
  48 h sans transition, y compris flag démo fermé (le callback
  Google et la déconnexion les alimentent), sauf liaison encore
  active (session, transaction OIDC ou claim non expirés).
  L'allocation elle-même est bornée : seule une liaison signée
  émise par le serveur est reconnue, et une liaison signée sans
  session associée présentée à la déconnexion sans session active
  (allocation « pure », émission non authentifiée répétée) ne
  crée sa ligne que dans un quota par source de 30 allocations /
  5 min (compteur en base partagé, clé hachée, même source que le
  quota d'échange ; au-delà, 429 sans allocation). Une liaison
  adossée à une session — Google authentifiée ou démo sur
  invitation à usage unique — ou déjà pourvue d'une ligne n'est
  pas soumise à ce quota, sa création étant bornée en amont ;
  une transaction OIDC seule ne rend pas la liaison connue.
  L'exemption est décidée **dans la transaction** de
  déconnexion, à l'allocation effective : si la purge a supprimé
  la ligne entre-temps et que la transaction la recrée sans
  session associée, le quota s'applique, y compris flag démo
  fermé. Le compteur n'est incrémenté que dans la transaction
  qui valide effectivement l'allocation ; un refus annule tout
  (compteur inchangé, aucune ligne) et rend 429 sans session
  active. Avec session active, la déconnexion rejoue : la
  transaction finale revalide la liaison présentée sous verrou
  — devenue connue entre-temps (ligne créée ou session
  associée), elle est révoquée sans quota ni comptage ;
  toujours pure, elle est écartée sans ligne ni comptage. La
  révocation d'une session active n'est jamais bloquée par ce
  quota.

## Cycle de vie de la liaison signée et rotation de la clé

- Émission : valeur aléatoire signée HMAC par le serveur
  (`liaison.signature`, domaine `browser-binding-signature`,
  clé `API_TOKEN_HASH_KEY`), posée dès la page de connexion/démo,
  au départ Google et à l'échange démo ; stockée uniquement
  hachée (domaine `browser-binding`). Une valeur forgée, altérée
  ou d'un format antérieur est non reconnue et remplacée.
- Le `Max-Age` de 24 h du cookie est une **consigne au
  navigateur, pas une échéance vérifiée par le serveur** : la
  valeur signée ne porte aucune date, le serveur reconnaît donc
  une liaison signée présentée après 24 h tant que la clé n'a
  pas changé. C'est assumé parce que la liaison n'est **jamais
  une authentification** : elle ne sert qu'à corréler les
  parcours Google/démo d'un même navigateur pour la révocation
  définitive et la sérialisation. Sa ligne de verrou est purgée
  après 48 h sans transition si aucune session, transaction
  OIDC ou claim actif ne s'y rattache (génération alors
  réinitialisée à la recréation, quota d'allocation applicable
  si aucune session n'y est associée).
- `API_TOKEN_HASH_KEY` est une clé **partagée** : signature et
  hash de liaison, hash des sessions navigateur (Google et
  démo), jetons CSRF, hash des jetons API tenant, codes et
  claims démo, clés de quota. Il n'y a **pas de double clé** :
  changer la clé invalide d'un coup sessions navigateur,
  jetons API (à réémettre), invitations/claims démo en cours
  (à réémettre) et liaisons signées (non reconnues, remplacées) ;
  les compteurs de quota deviennent orphelins et sont purgés.
- Rotation = événement cassant planifié, jamais un réglage
  par instance : ne **jamais** changer la clé indépendamment
  sur plusieurs instances ni en déploiement progressif à clés
  mixtes (échecs d'authentification intermittents selon
  l'instance qui répond). Procédure : fenêtre de maintenance,
  nouvelle valeur dans le gestionnaire de secrets, redéploiement
  de **toutes** les instances sur la même version, vérification
  `/health` + reconnexion Google, réémission des jetons API et
  des liens démo, puis seulement révocation de l'ancienne
  version du secret.

## Configuration serveur

| Variable | Rôle |
|---|---|
| `OHADA_DEMO_LINK_ENABLED` | `true`/`1` pour activer ; absent/`false`/`0` = désactivé (défaut). Autre valeur = démarrage bloqué. |
| `OHADA_PUBLIC_ORIGIN` | Origine HTTPS exacte de préprod (même variable que Google). |
| `OHADA_DEMO_TENANT_IDS` | Liste explicite, séparée par des virgules, des tenants **fictifs** autorisés. Le navigateur ne choisit jamais tenant ni scopes. |
| `OHADA_DEMO_TRUST_X_FORWARDED_FOR` | `true`/`1` seulement si la chaîne de confiance proxy est établie (voir quota ci-dessus) ; absent/`false`/`0` = pair TCP seul (défaut). Autre valeur = démarrage bloqué. |

Flag ouvert avec origine ou liste invalide/absente = démarrage
bloqué avant toute opération DB. Flag fermé = échange arrêté et
sessions démo refusées, Google et Bearer inchangés (rollback).

## Émission et révocation

### Depuis Réglages (#167)

Un opérateur connecté par Google avec un **droit dédié en base**,
distinct de `read`/`hitl`/`settings` (jamais `admin`), voit la carte
« Liens de démo » dans Réglages après confirmation serveur
(`GET /settings/demo-links`). Bearer, session démo et scopes
ordinaires seuls sont refusés ; flag fermé = 404, carte absente.
Il choisit uniquement parmi les tenants fictifs **accordés à son
identité** et présents dans `OHADA_DEMO_TENANT_IDS` (intersection
relue à chaque requête : retrait du droit ou d'une cible effectif à
la requête suivante), puis le type. Retirer un tenant de
`OHADA_DEMO_TENANT_IDS` bloque émission et échange, mais les liens
durables des cibles accordées restent listés et révocables depuis
Réglages : réactiver l'env ne ressuscite pas un lien révoqué.

- **jetable** : code 15 min, usage unique à la confirmation ;
- **durable** : réutilisable sans expiration courte, listé dans
  Réglages (identifiant non secret, tenant, dates, émetteur — jamais
  code ni lien) et révocable manuellement, cascade comprise.
  Échanges réussis bornés à **60 par heure et par lien** (compteur
  en base partagé entre instances, 429 au-delà sans enfant, session
  ni audit) : un lien fuité ne floode ni sessions ni écritures.

`POST /settings/demo-links` (même origine exacte, CSRF de session)
génère le code côté serveur, le stocke en HMAC, construit le lien
depuis `OHADA_PUBLIC_ORIGIN` uniquement et écrit invitation + audit
sans secret dans la même transaction. Quota d'émission **20 liens
par opérateur et par heure** (jetables + durables, compteur en base
partagé entre instances, 429 sans création au-delà), sans effet sur
le quota d'échange invité. Générer ne change ni le tenant actif ni
la session opérateur. Le lien complet n'existe que dans la réponse
`private, no-store` et en mémoire de l'onglet : copie explicite
(repli manuel si refusée), aucune ouverture automatique, aucun
stockage navigateur/log/télémétrie/capture, effacé à la fermeture,
à l'expiration du jetable ou au changement de session. Le suivi
d'une génération/révocation survit au départ/retour dans Réglages
au sein de la même session (aucun double POST, résultat retrouvé).
`POST /settings/demo-links/{invitation_id}/revoke` révoque durable
(ou jetable par identifiant) de façon idempotente, avec audit
seulement si quelque chose se ferme effectivement.

Attribution/retrait du droit (opérateur base, identifiants fictifs ;
aucune habilitation réelle n'est faite par la PR) :

```sql
-- Accorder le droit et une cible fictive à une identité Google
-- déjà associée (browser_identities, tenant = son tenant actif).
INSERT INTO demo_link_operators (identity_id, disabled_at, created_at, updated_at)
VALUES ('<identity_id>', NULL, <epoch>, <epoch>)
ON CONFLICT (identity_id) DO UPDATE
  SET disabled_at = NULL, updated_at = <epoch>;
INSERT INTO demo_link_operator_targets (identity_id, tenant_id, created_at)
VALUES ('<identity_id>', '<tenant-fictif>', <epoch>)
ON CONFLICT DO NOTHING;

-- Retirer une cible, puis le droit (effet à la requête suivante ;
-- les liens déjà émis restent révocables par un autre opérateur
-- accordé, ou par le script ci-dessous).
DELETE FROM demo_link_operator_targets
 WHERE identity_id = '<identity_id>' AND tenant_id = '<tenant-fictif>';
UPDATE demo_link_operators SET disabled_at = <epoch>, updated_at = <epoch>
 WHERE identity_id = '<identity_id>';
-- ou suppression complète : DELETE FROM demo_link_operators
--  WHERE identity_id = '<identity_id>'; (cibles en cascade)
```

Le tenant accordé doit aussi figurer dans `OHADA_DEMO_TENANT_IDS`
pour émettre ; hors liste, ses liens durables restent listés et
révocables, mais ni émissibles ni échangeables. Supprimer le droit
supprime ses cibles en cascade : réaccorder le seul droit ne
ressuscite aucune cible. Ne jamais accorder un tenant
réel : la session invitée est `read`, mais sur tout l'espace choisi.

### Script opérateur (secours)

Procédure reproductible : `scripts/demo_link.py`
(CSPRNG `secrets`, stockage HMAC uniquement, même clé que le
serveur). Environnement requis, hors dépôt : `DATABASE_URL`,
`API_TOKEN_HASH_KEY` (≥ 32 octets), `OHADA_PUBLIC_ORIGIN`,
`OHADA_DEMO_TENANT_IDS`. Le DSN PostgreSQL, potentiellement
secret, n'est jamais passé en argument de `psql` ni réémis dans
une erreur : connexion par variables d'environnement libpq
dérivées du seul DSN (hôte, base et utilisateur explicites
exigés), erreurs de parsing et d'exécution masquées. Aucun
réglage libpq ambiant ne survit (`PGSERVICE`, `PGHOSTADDR`,
`PGPASSFILE`, `PGOPTIONS`, certificats…) : la destination ne
peut pas être redirigée par l'environnement de l'opérateur.
L'origine opérateur est validée comme côté serveur : hôte
obligatoire, aucun identifiant intégré, séparateurs
query/fragment rejetés même vides, port par défaut normalisé.

```bash
# Émettre un jetable (défaut) ou un durable ; lien imprimé une fois
python3 scripts/demo_link.py issue --tenant <tenant-fictif>
python3 scripts/demo_link.py issue --tenant <tenant-fictif> --kind durable

# Révoquer (cascade enfants/sessions pour un durable), sans toucher
# aux autres invitations, sessions Google ni jetons du tenant
python3 scripts/demo_link.py revoke --invitation <id>

# Purger les enregistrements terminaux au-delà de la rétention
python3 scripts/demo_link.py purge
```

Ne jamais mettre un lien réel dans le dépôt, une issue, la CI ou un
journal partagé. Ne pas utiliser `/auth/rotate` pour fabriquer ou
révoquer une invitation.

## Rollback

Fermer `OHADA_DEMO_LINK_ENABLED` et redéployer : l'échange répond
« désactivé », les sessions démo existantes sont refusées à la
requête suivante, Google et le Bearer manuel sont inchangés. Les
invitations en base deviennent inertes (purge possible ensuite).

## Captures

Atterrissage avec fixture, URL déjà nettoyée :
`docs/demo-164/atterrissage-{1440,390,320}.png` (générées par
`frontend/tests/demo-164.spec.ts`). Aucune capture, trace ou vidéo
avec un lien valide : le spec #167 les désactive.
