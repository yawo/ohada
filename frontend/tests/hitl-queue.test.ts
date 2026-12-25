// File de revue #153 : contrat GET /hitl (résumé, compteurs, filtre
// status), groupes anciens d'abord, absences jamais rendues en 0,
// tons de motif (qualité rouge, AIRSI vert). Données fictives.
import assert from "node:assert/strict"
import test from "node:test"
import { createApiClient } from "../src/api/client.ts"
import { setApiConfig } from "../src/api/config.ts"
import {
  formatInvoiceDate,
  groupQueueTasks,
  loadHitlTasks,
  normalizeHitlQueue,
  queueReasonTone,
  queueTtcLabel,
  type HitlQueueTask,
} from "../src/features/invoices/hitl.ts"

const NBSP = "\u00a0"

function task(overrides: Record<string, unknown> = {}): HitlQueueTask {
  return normalizeHitlQueue({
    tasks: [
      {
        id: "t-open",
        entry_id: "e1",
        created_at: "2026-12-20T10:00:00Z",
        entry_date: "2026-12-19",
        description: "Facture fictive",
        confidence_bp: 9999,
        status: "OPEN",
        summary: {
          supplier_name: "Atelier Factice Azur",
          invoice_reference: "TEST-153",
          invoice_date: "2026-12-19",
          total_ttc_xof: "145679011",
          country: "CI",
          primary_reason: {
            code: "HUMAN_VALIDATION_REQUIRED",
            label: "Validation humaine requise",
            message: "Proposition IA à valider par un humain.",
          },
          expert_note: {
            code: "UNVERIFIED_TAX_RULE",
            label: "AIRSI 2 %",
            message: "Taux réduit AIRSI visible : pas de retenue côté acheteur.",
          },
        },
        ...overrides,
      },
    ],
    counts: { open: 1, blocked: 0, total: 1 },
  }).tasks[0]!
}

test("chargeur : filtre status en query, compteurs globaux préservés", async () => {
  setApiConfig("ohada_test", "https://ledger.invalid")
  const seen: string[] = []
  const client = createApiClient(async (request) => {
    const url = new URL(request.url)
    seen.push(`${url.pathname}${url.search}`)
    return Response.json({
      tasks: [],
      counts: { open: 3, blocked: 2, total: 5 },
    })
  })
  assert.deepEqual((await loadHitlTasks(undefined, client)).counts, {
    open: 3,
    blocked: 2,
    total: 5,
  })
  await loadHitlTasks(undefined, client, "OPEN")
  await loadHitlTasks(undefined, client, "BLOCKED")
  assert.deepEqual(seen, ["/hitl", "/hitl?status=OPEN", "/hitl?status=BLOCKED"])
})

test("normalisation : résumé/compteurs absents = absences, jamais de 0 inventé", () => {
  const queue = normalizeHitlQueue({
    tasks: [
      {
        id: "ancien",
        entry_id: null,
        created_at: "2026-12-18T10:00:00Z",
        entry_date: null,
        description: "Ancien format",
        confidence_bp: null,
        status: "BLOCKED",
      },
    ],
  })
  assert.deepEqual(queue.counts, { open: 0, blocked: 1, total: 1 })
  assert.equal(queue.tasks[0]?.summary.supplier_name, null)
  assert.equal(queue.tasks[0]?.summary.total_ttc_xof, null)
  assert.equal(queue.tasks[0]?.summary.primary_reason, null)
  // TTC illisible (nombre, chaîne non entière) : absent, pas converti.
  const broken = task({
    summary: { total_ttc_xof: 145679011 },
  })
  assert.equal(broken.summary.total_ttc_xof, null)
})

test("groupes Tous : OPEN puis BLOCKED, ordre backend (anciens d'abord) préservé", () => {
  const openOld = task({ id: "open-vieux", created_at: "2026-12-18T10:00:00Z" })
  const openNew = task({ id: "open-recent", created_at: "2026-12-22T10:00:00Z" })
  const blockedOld = task({
    id: "bloque-vieux",
    status: "BLOCKED",
    created_at: "2026-12-17T10:00:00Z",
  })
  const blockedNew = task({
    id: "bloque-recent",
    status: "BLOCKED",
    created_at: "2026-12-23T10:00:00Z",
  })
  const groups = groupQueueTasks([openOld, openNew, blockedOld, blockedNew])
  assert.deepEqual(groups.open.map((t) => t.id), ["open-vieux", "open-recent"])
  assert.deepEqual(groups.blocked.map((t) => t.id), [
    "bloque-vieux",
    "bloque-recent",
  ])
})

test("TTC : NBSP, bloqué null = Non validé, ouvert null = Non disponible, vrai 0 gardé", () => {
  assert.equal(
    queueTtcLabel(task()),
    `145${NBSP}679${NBSP}011${NBSP}XOF`,
  )
  const blockedNull = task({
    status: "BLOCKED",
    summary: { total_ttc_xof: null },
  })
  assert.equal(queueTtcLabel(blockedNull), "Non validé")
  const openNull = task({ summary: { total_ttc_xof: null } })
  assert.equal(queueTtcLabel(openNull), "Non disponible")
  const realZero = task({ summary: { total_ttc_xof: "0" } })
  assert.equal(queueTtcLabel(realZero), `0${NBSP}XOF`)
})

test("tons : qualité rouge, AIRSI/note experte vert, validation humaine neutre", () => {
  const reason = (code: string) => ({ code, label: code, message: "" })
  assert.equal(queueReasonTone(reason("QUALITY_FLAGS_PRESENT"), "BLOCKED", "primary"), "red")
  assert.equal(queueReasonTone(reason("AIRSI_NOT_VALIDATED"), "OPEN", "primary"), "green")
  assert.equal(queueReasonTone(reason("UNVERIFIED_TAX_RULE"), "OPEN", "expert"), "green")
  assert.equal(queueReasonTone(reason("HUMAN_VALIDATION_REQUIRED"), "OPEN", "primary"), "neutral")
  assert.equal(queueReasonTone(reason("LOW_CONFIDENCE"), "OPEN", "primary"), "neutral")
  assert.equal(queueReasonTone(reason("ACCOUNT_UNKNOWN"), "BLOCKED", "primary"), "red")
})

test("date facture : fr-FR, absente ou illisible = null", () => {
  assert.match(formatInvoiceDate("2026-12-19") ?? "", /19 déc\. 2026/)
  assert.equal(formatInvoiceDate(null), null)
  assert.equal(formatInvoiceDate("19/12/2026"), null)
})
