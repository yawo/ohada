// Contexte Copilot (#231) : période de travail publiée par
// l'écran, portée par buildCopilotContext, purgée ensuite ;
// intervalle partiel jamais arrondi au mois.
import assert from "node:assert/strict"
import { test } from "node:test"

import {
  buildCopilotContext,
  clearCopilotPeriod,
  publishCopilotPeriod,
  screenPeriodValue,
} from "../src/components/copilot/copilotContext.ts"

test("période publiée par l'écran portée par le contexte", () => {
  clearCopilotPeriod()
  assert.deepEqual(buildCopilotContext("/etats", new URLSearchParams()), {
    route: "/etats",
    selected_ids: [],
  })
  publishCopilotPeriod("2026-12")
  assert.deepEqual(buildCopilotContext("/etats", new URLSearchParams()), {
    route: "/etats",
    selected_ids: [],
    period: "2026-12",
  })
  // Changer la période à l'écran change le contexte envoyé.
  publishCopilotPeriod("2026-11")
  assert.equal(
    buildCopilotContext("/etats", new URLSearchParams()).period,
    "2026-11",
  )
  // ?period= de l'URL prime sur la période publiée.
  assert.equal(
    buildCopilotContext("/etats/tva", new URLSearchParams("period=2026-10"))
      .period,
    "2026-10",
  )
  clearCopilotPeriod()
  assert.deepEqual(buildCopilotContext("/etats", new URLSearchParams()), {
    route: "/etats",
    selected_ids: [],
  })
})

test("screenPeriodValue : mois complet ou date, jamais arrondi", () => {
  assert.equal(screenPeriodValue("2026-12-01", "2026-12-31"), "2026-12")
  assert.equal(screenPeriodValue("2024-02-01", "2024-02-29"), "2024-02")
  assert.equal(screenPeriodValue("2026-12-15", "2026-12-15"), "2026-12-15")
  // Partiel, à cheval, inversé, invalide : rien n'est publié.
  assert.equal(screenPeriodValue("2026-12-01", "2026-12-15"), null)
  assert.equal(screenPeriodValue("2026-12-15", "2026-12-31"), null)
  assert.equal(screenPeriodValue("2026-12-01", "2027-01-31"), null)
  assert.equal(screenPeriodValue("2026-12-31", "2026-12-01"), null)
  assert.equal(screenPeriodValue("", ""), null)
  assert.equal(screenPeriodValue("2026-13-01", "2026-13-31"), null)
})
