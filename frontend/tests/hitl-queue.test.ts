// File de revue (#153) : chargeur typé avec filtre serveur et
// helpers d'affichage (XOF insécable, date de facture).
import assert from "node:assert/strict"
import test from "node:test"
import { createApiClient } from "../src/api/client.ts"
import { setApiConfig } from "../src/api/config.ts"
import {
  formatInvoiceDate,
  formatQueueXof,
  loadHitlTasks,
} from "../src/features/invoices/hitl.ts"

test("GET /hitl : filtre et pagination transmis, compteurs reçus", async () => {
  setApiConfig("ohada_test", "https://ledger.invalid")
  const seen: string[] = []
  const client = createApiClient(async (input) => {
    const request = input instanceof Request ? input : new Request(input)
    seen.push(new URL(request.url).pathname + new URL(request.url).search)
    return Response.json({
      tasks: [],
      counts: { total: 4, open: 3, blocked: 1 },
    })
  })
  const page = await loadHitlTasks(undefined, client, {
    status: "BLOCKED",
    limit: 50,
    offset: 0,
  })
  assert.deepEqual(page.counts, { total: 4, open: 3, blocked: 1 })
  assert.equal(seen.length, 1)
  const url = new URL(seen[0]!, "https://ledger.invalid")
  assert.equal(url.pathname, "/hitl")
  assert.equal(url.searchParams.get("status"), "BLOCKED")
  assert.equal(url.searchParams.get("limit"), "50")
  assert.equal(url.searchParams.get("offset"), "0")
  // Appel historique sans options : aucun paramètre ajouté.
  await loadHitlTasks(undefined, client)
  assert.equal(seen[1], "/hitl")
})

test("TTC file : espaces insécables, 9 chiffres entiers", () => {
  assert.equal(formatQueueXof("141600"), "141\u00a0600")
  assert.equal(formatQueueXof("145679011"), "145\u00a0679\u00a0011")
  assert.equal(formatQueueXof("0"), "0")
})

test("date de facture : format fr sans décalage", () => {
  assert.match(formatInvoiceDate("2026-12-24"), /24 déc\. 2026/)
})
