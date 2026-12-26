# src/api — client API typé (issue #62)

Contrat : `specs/openapi.json`, consommé depuis `src/api/`. Aucun
type API écrit à la main ici, sauf les miroirs zod de `schemas.ts`.

## Fichiers

- `schema.d.ts` — **généré** par openapi-typescript depuis
  `specs/openapi.json`. Ne jamais éditer à la main.
  Régénérer : `npm run generate:api` (depuis `frontend/`).
- `client.ts` — client openapi-fetch typé ; auth selon le mode
  (cookie de session + CSRF, ou Bearer) ; `ApiError` (401
  unauthorized, 403 forbidden, http, network) ; `callApi()` ;
  `fetchMe()` ; `authFetchInit()` pour le fetch direct du
  visualiseur de pièces.
- `config.ts` — mode d'authentification explicite (`browser` /
  `manual`), jeton manuel + URL de base (localStorage, repli
  mémoire en Node/tests), jeton CSRF en mémoire vive uniquement,
  rotation de session locale et ping inter-onglets sans secret.
- `tenant.ts` — `useTenant()` : GET /me via TanStack Query
  (tenant_id, actor, scopes, mode), revalidation au retour sur
  l'onglet, retry désactivé sur 401/403.
- `schemas.ts` — miroirs zod (FRONTEND.md §0.3) : Xof string →
  Decimal échelle 0, ConfidenceBp entier 0..=10000, enums exactes
  SCREAMING_SNAKE_CASE, dates YYYY-MM-DD, brouillon d'écriture.

## Authentification (#163)

Deux modes mutuellement exclusifs :

- **Navigateur** : « Se connecter avec Google » sur `/connexion`,
  OIDC serveur (`authorization_code` + PKCE, retour `form_post`),
  session cookie HttpOnly même origine. Aucun jeton Google ni
  secret dans le JS ou localStorage. Écritures avec en-tête
  `X-OHADA-CSRF` reçu de `GET /me` (mémoire vive). Déconnexion
  révoquée côté serveur, propagée aux autres onglets.
- **Manuel** : jeton du tenant (émis par POST /tenants ou
  POST /auth/rotate, préfixe `ohada_`) collé dans Réglages,
  envoyé en Bearer avec `credentials: "omit"` pour ne jamais
  envoyer le cookie de session.

Le tenant est toujours résolu côté serveur via GET /me ; toutes
les requêtes sont tenant-scopées. Voir `docs/connexion-google.md`
pour l'exploitation (enrôlement, révocation, rollback).

## Gate type-sync (FRONTEND.md §6.2)

`tests/api-sync.test.ts` régénère `schema.d.ts` dans un dossier
temporaire (via le script `generate:api`) et échoue si le fichier
committé diffère. Il tourne dans l'étape `npm test` du workflow
frontend : aucune modification de `.github/workflows/` n'est requise.

## Génération

openapi-typescript 7.13.0 exige typescript ^5.x comme pair ; le projet
utilise typescript ~7. Le générateur n'est donc **pas** une devDependency
: `generate:api` l'exécute via `npx -p typescript@5.9.3 -p
openapi-typescript@7.13.0`. Ne pas rétrograder le TypeScript du projet.
