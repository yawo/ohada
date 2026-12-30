// Contexte Copilot (#221) : charge utile par écran, aucun
// identifiant inventé, historique borné.
import assert from "node:assert/strict"
import { test } from "node:test"

import {
  boundedHistory,
  buildCopilotContext,
  clearCopilotSelection,
  publishCopilotSelection,
} from "../src/components/copilot/copilotContext.ts"

test("contexte par écran : route, entité URL, période", () => {
  clearCopilotSelection()
  assert.deepEqual(
    buildCopilotContext("/etats/bilan", new URLSearchParams()),
    { route: "/etats/bilan", selected_ids: [] },
  )
  assert.deepEqual(
    buildCopilotContext("/invoices", new URLSearchParams("task=task-1")),
    {
      route: "/invoices",
      selected_ids: [],
      entity_type: "hitl_task",
      entity_id: "task-1",
    },
  )
  assert.deepEqual(
    buildCopilotContext(
      "/tiers",
      new URLSearchParams("tiers=tp-1&period=2026-12"),
    ),
    {
      route: "/tiers",
      selected_ids: [],
      entity_type: "third_party",
      entity_id: "tp-1",
      period: "2026-12",
    },
  )
  // Route inconnue : repli sur l'accueil, jamais une route inventée.
  assert.equal(
    buildCopilotContext("/copilot", new URLSearchParams()).route,
    "/",
  )
})

test("sélection publiée par l'écran, purgée ensuite", () => {
  publishCopilotSelection({
    entityType: "journal_entry",
    entityId: "entry-1",
    selectedIds: ["entry-1"],
  })
  assert.deepEqual(buildCopilotContext("/ledger", new URLSearchParams()), {
    route: "/ledger",
    selected_ids: ["entry-1"],
    entity_type: "journal_entry",
    entity_id: "entry-1",
  })
  clearCopilotSelection()
  assert.deepEqual(buildCopilotContext("/ledger", new URLSearchParams()), {
    route: "/ledger",
    selected_ids: [],
  })
})

test("historique borné à 3 tours de 500 caractères", () => {
  const turns = Array.from({ length: 5 }, (_, i) => ({
    role: (i % 2 === 0 ? "user" : "assistant") as "user" | "assistant",
    content: "x".repeat(600),
  }))
  const bounded = boundedHistory(turns)
  assert.equal(bounded.length, 3)
  assert.ok(bounded.every((turn) => turn.content.length === 500))
})
