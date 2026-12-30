// Résumé des lectures Copilot (#224) : sources et refus nommés,
// rien quand les deux listes sont vides.
import assert from "node:assert/strict"
import { test } from "node:test"

import { readsSummary } from "../src/components/copilot/copilotContext.ts"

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
