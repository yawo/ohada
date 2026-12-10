# src/api — placeholder (issue #62)

Aucun type API écrit à la main ici. L'issue #62 génère `schema.d.ts` avec
`openapi-typescript` depuis `specs/openapi.json` (27 chemins) et ajoute le
client `openapi-fetch` (auth token, contexte tenant via `GET /me`), plus le
gate CI type-sync (FRONTEND.md section 6.2).
