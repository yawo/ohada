// Résumé des lectures Copilot (#224, paramètres #228) : sources
// et refus nommés avec paramètres demandés, rien quand les deux
// listes sont vides.
import assert from "node:assert/strict"
import { test } from "node:test"

import {
  formatRefusedParams,
  readsSummary,
} from "../src/components/copilot/copilotContext.ts"

test("résumé vide quand aucune lecture ni refus", () => {
  assert.equal(readsSummary([], []), null)
})

test("résumé sources et lectures refusées avec motif", () => {
  assert.equal(
    readsSummary(
      [{ reader: "balance", row_count: 3 }],
      [{ reader: "balance", reason: "invalid_params" }],
    ),
    "1 lecture : balance (3 lignes) · 1 lecture refusée : balance (invalid_params)",
  )
  assert.equal(
    readsSummary(
      [
        { reader: "balance", row_count: 1 },
        { reader: "hitl", row_count: 0 },
      ],
      [],
    ),
    "2 lectures : balance (1 ligne), hitl (0 lignes)",
  )
  assert.equal(
    readsSummary([], [{ reader: "sql", reason: "unknown_reader" }]),
    "1 lecture refusée : sql (unknown_reader)",
  )
})

test("résumé refus avec paramètres demandés (#228)", () => {
  assert.equal(
    readsSummary(
      [{ reader: "balance", row_count: 3 }],
      [
        {
          reader: "balance",
          reason: "invalid_params",
          params: { period: "2026-12" },
        },
      ],
    ),
    "1 lecture : balance (3 lignes) · 1 lecture refusée : balance (invalid_params) : period=2026-12",
  )
  assert.equal(
    readsSummary(
      [],
      [
        {
          reader: "balance",
          reason: "invalid_params",
          params: { account_code: "401", period: "décembre 2026" },
        },
      ],
    ),
    "1 lecture refusée : balance (invalid_params) : account_code=401, period=décembre 2026",
  )
  // Sans paramètres (ou vides) : motif seul, comme avant #228.
  assert.equal(formatRefusedParams(undefined), "")
  assert.equal(formatRefusedParams({}), "")
  assert.equal(
    readsSummary([], [{ reader: "balance", reason: "invalid_params", params: {} }]),
    "1 lecture refusée : balance (invalid_params)",
  )
})
