# Ohada — frontend

Espace comptable, revue OCR et copilote IA pour entrepreneurs et experts-comptables (SYSCOHADA, CI/TG, XOF entier 0 décimale).

Spécification : [`FRONTEND.md`](./FRONTEND.md) (sections 2, 3 et 8 pour ce scaffold). Le frontend ne parle qu'au contrat de l'api-server (`specs/openapi.json`), jamais aux crates ni à la base.

## Stack (FRONTEND.md section 2)

- React 19 + TypeScript strict + Vite
- Tailwind CSS + shadcn/ui (Radix)
- TanStack Query / Table / Virtual
- `@sheetxl/formulas` + `@sheetxl/primitives` + `@sheetxl/io` (MIT uniquement, jamais `@sheetxl/sdk`)
- decimal.js (XOF échelle 0, `src/lib/money.ts`)
- react-hook-form + zod, react-pdf

## Commandes

```bash
npm ci
npm run dev        # développement
npm run typecheck  # tsc -b (gate CI)
npm test           # tests du contrat XOF + gate type-sync (schema.d.ts)
npm run build      # tsc -b && vite build (gate CI)
npm run generate:api  # régénère src/api/schema.d.ts depuis specs/openapi.json
```

## État

Scaffold (issue #61) : routes placeholder dans `src/App.tsx`, pages par dossier `src/features/*`. Le client API typé arrive dans l'issue #62, les écrans dans #63 (HITL/OCR), #64 (ledger) et #65 (rapprochement, réglages, upload). Le copilote reste un shell désactivé tant que l'endpoint n'existe pas (Phase 3).
