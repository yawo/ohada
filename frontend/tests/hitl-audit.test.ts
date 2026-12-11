// Tests lecture d'audit HITL (issue #73, suivi de #63) : l'ecran affiche
// aujourd'hui un resume de resolution, pas l'entree d'audit enregistree.
// On teste le chargeur type GET /hitl/{task_id}/audit : entree lisible
// apres resolution (action, acteur, heure, identifiant), liste vide avant
// resolution, 403 inter-tenants et lecture en echec (le composant
// HitlDetail distingue alors le resume de l'entree indisponible).
// Les composants React ne sont pas rendus ici (pas de jsdom).

import assert from "node:assert/strict"
import test from "node:test"
import { ApiError, createApiClient } from "../src/api/client.ts"
import { setApiConfig } from "../src/api/config.ts"
import { loadHitlTaskAudit } from "../src/features/invoices/hitl.ts"

const AUDIT_AFTER_APPROVE = {
  task_id: "task-1",
  entries: [
    {
      id: "audit-1",
      action: "APPROVE",
      actor: "reviewer-a",
      entity: "HITL_TASK",
      entity_id: "task-1",
      detail: { entry_id: "entry-1", note: "verified" },
      at: "2026-12-11T09:00:00Z",
    },
  ],
}

test("audit : l'entree enregistree est lisible apres approbation", async () => {
  setApiConfig("ohada_test", "https://ledger.invalid")
  const seen: string[] = []
  const client = createApiClient(async (request) => {
    seen.push(`${request.method} ${new URL(request.url).pathname}`)
    if (request.method === "GET" && new URL(request.url).pathname === "/hitl/task-1/audit") {
      return Response.json(AUDIT_AFTER_APPROVE)
    }
    return new Response(JSON.stringify({ error: "not found" }), { status: 404 })
  })
  const audit = await loadHitlTaskAudit("task-1", undefined, client)
  assert.equal(audit.task_id, "task-1")
  assert.equal(audit.entries.length, 1)
  const entry = audit.entries[0]!
  assert.equal(entry.action, "APPROVE")
  assert.equal(entry.actor, "reviewer-a")
  assert.equal(entry.id, "audit-1")
  assert.equal(entry.at, "2026-12-11T09:00:00Z")
  assert.equal(entry.entity, "HITL_TASK")
  assert.equal(entry.entity_id, "task-1")
  assert.deepEqual(seen, ["GET /hitl/task-1/audit"])
})

test("audit : liste vide avant resolution", async () => {
  setApiConfig("ohada_test", "https://ledger.invalid")
  const client = createApiClient(async () =>
    Response.json({ task_id: "task-1", entries: [] }),
  )
  const audit = await loadHitlTaskAudit("task-1", undefined, client)
  assert.deepEqual(audit.entries, [])
})

test("audit : 403 inter-tenants remonte en ApiError forbidden", async () => {
  setApiConfig("ohada_test", "https://ledger.invalid")
  const forbidden = createApiClient(async () =>
    new Response(JSON.stringify({ error: "tenant different" }), { status: 403 }),
  )
  await assert.rejects(loadHitlTaskAudit("task-1", undefined, forbidden), (error: unknown) => {
    assert.ok(error instanceof ApiError)
    assert.equal(error.kind, "forbidden")
    return true
  })
})

test("audit : lecture en echec remonte en ApiError (repli resume)", async () => {
  setApiConfig("ohada_test", "https://ledger.invalid")
  const failing = createApiClient(async () =>
    new Response(JSON.stringify({ error: "internal server error" }), { status: 500 }),
  )
  await assert.rejects(loadHitlTaskAudit("task-1", undefined, failing), (error: unknown) => {
    assert.ok(error instanceof ApiError)
    assert.equal(error.kind, "http")
    assert.equal(error.status, 500)
    return true
  })
})

test("audit : 404 tache inconnue", async () => {
  setApiConfig("ohada_test", "https://ledger.invalid")
  const missing = createApiClient(async () =>
    new Response(JSON.stringify({ error: "task not found" }), { status: 404 }),
  )
  await assert.rejects(loadHitlTaskAudit("no-such-task", undefined, missing), (error: unknown) => {
    assert.ok(error instanceof ApiError)
    assert.equal(error.kind, "http")
    assert.equal(error.status, 404)
    return true
  })
})
