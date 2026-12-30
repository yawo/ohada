// Navigateur #226 : tiroir Copilot depuis l'écran d'une tâche
// BLOQUÉE (/invoices?task=<bloqué>, API mockée au contrat réel,
// interface Vite dev) : le contexte envoyé porte entity_type
// hitl_task + l'identifiant du dossier bloqué, la réponse rend une
// carte « Non éligible » (ADR-001) sans bouton d'approbation actif,
// jamais « Contexte d'écran invalide ». Captures 1440 + 390 dans
// docs/copilot/, aucun débordement à 390 px. Rejeu :
// npx playwright test tests/copilot-226.spec.ts
import { spawn, type ChildProcess } from "node:child_process"
import { mkdirSync } from "node:fs"
import { createServer } from "node:net"
import path from "node:path"
import { expect, test, type Page } from "@playwright/test"

const API = "http://127.0.0.1:3000"
const TENANT = "tenant-a"
const BLOCKED_ID = "blocked-226"
let vite: ChildProcess
let FRONTEND = ""

async function freePort(): Promise<number> {
  return new Promise((resolve, reject) => {
    const server = createServer()
    server.once("error", reject)
    server.listen(0, "127.0.0.1", () => {
      const address = server.address()
      server.close(() =>
        resolve(typeof address === "object" && address ? address.port : 0),
      )
    })
  })
}

test.beforeAll(async () => {
  const port = await freePort()
  FRONTEND = `http://127.0.0.1:${port}`
  vite = spawn(
    "npx",
    ["vite", "--host", "127.0.0.1", "--port", String(port), "--strictPort"],
    {
      cwd: path.resolve(import.meta.dirname, ".."),
      env: { ...process.env, VITE_API_URL: API },
      stdio: "ignore",
      detached: true,
    },
  )
  const deadline = Date.now() + 60_000
  for (;;) {
    try {
      if ((await fetch(FRONTEND)).ok) break
    } catch { /* pas encore prêt */ }
    if (Date.now() > deadline) throw new Error("vite ne répond pas")
    await new Promise((r) => setTimeout(r, 300))
  }
  mkdirSync(path.resolve(import.meta.dirname, "../../docs/copilot"), {
    recursive: true,
  })
})

test.afterAll(() => {
  if (vite?.pid) process.kill(-vite.pid, "SIGTERM")
})

const EXTRACTION = {
  schema_version: "1",
  document_type: "PURCHASE_INVOICE",
  currency: "XOF",
  supplier: { name: "Fournisseur Fictif", tax_id: null, tax_id_kind: "ABSENT", confidence_bp: 9000 },
  document: { number: "F-BLOQUEE-226", issue_date: "2026-12-06", confidence_bp: 9000 },
  lines: [
    {
      line_ref: "L1",
      description: "Service fictif",
      amount_ht: 1000,
      vat_rate_printed_pct: 18,
      vat_amount: 180,
      amount_ttc: 1180,
      confidence_bp: 9000,
    },
  ],
  totals: { total_ht: 1000, total_vat: 180, total_ttc: 9999, arithmetic_consistent: false },
  e_invoice: { kind: "NONE", qr_code_present: false, evidence: "" },
  tg_tax_attestation: { status: "NOT_APPLICABLE" },
  mobile_money: { is_mobile_money: false },
  quality: { overall_confidence_bp: 9000, flags: [] },
}

const DETAIL = {
  task: {
    id: BLOCKED_ID,
    entry_id: null,
    document_id: "doc-226",
    status: "BLOCKED",
    created_at: "2026-12-06T10:00:00Z",
    resolved_by: null,
    resolved_at: null,
    resolution_note: null,
    linked_task_id: null,
  },
  entry: null,
  extraction: EXTRACTION,
  extraction_state: { kind: "V1", approvable: true, error: null },
  imputation: [],
  imputation_suggestion: null,
  entry_proposal: {
    status: "REFUSED",
    lines: [],
    refusals: [
      { code: "TOTALS_INCONSISTENT", message: "Totaux incohérents.", line_ref: null },
    ],
  },
  reasons: [
    {
      reason_code: "TOTALS_INCONSISTENT",
      severity: "BLOCKING",
      policy_id: "ADR_001_BLOCKED",
      detail: { message: "Totaux incohérents.", line_ref: null },
    },
  ],
  lines: [],
}

const PROPOSAL = {
  task_id: BLOCKED_ID,
  action: "approve_hitl_task",
  rationale: "Je propose d'approuver ce dossier.",
  eligible: false,
  executable: false,
  ineligibility: {
    code: "copilot_action_ineligible",
    message_fr:
      "Dossier bloqué non approuvable (TOTALS_INCONSISTENT) : corrigez la source puis rejouez.",
  },
  execution_blocker: null,
  task: {
    status: "BLOCKED",
    entry_id: null,
    description: "Facture bloquée F-BLOQUEE-226",
    entry_date: "2026-12-06",
    document_id: "doc-226",
  },
  third_party: null,
  lines: [],
  reasons: [
    {
      reason_code: "TOTALS_INCONSISTENT",
      severity: "BLOCKING",
      policy_id: null,
    },
  ],
  policy_ids: [],
  thresholds: { amount_threshold_xof: "1000000", confidence_threshold_bp: 8500 },
}

let queryBody: unknown = null

async function mockApi(page: Page) {
  queryBody = null
  await page.addInitScript((api) => {
    localStorage.setItem(
      "ohada.apiConfig",
      JSON.stringify({ token: "ohada_test", baseUrl: api }),
    )
  }, API)
  await page.route(`${API}/**`, async (route) => {
    const url = new URL(route.request().url())
    const pathname = url.pathname
    const json = (body: unknown, status = 200) =>
      route.fulfill({
        status,
        contentType: "application/json",
        body: JSON.stringify(body),
      })
    if (pathname === "/me")
      return json({
        tenant_id: TENANT,
        actor: "reviewer",
        scopes: ["read", "hitl"],
        auth_method: "bearer",
        dossiers: [
          {
            id: TENANT,
            name: "Dossier fictif",
            country_code: "TG",
            scopes: ["read", "hitl"],
            is_owner: true,
          },
        ],
        cabinet_operator: false,
        active_dossier_removed: false,
        copilot_enabled: true,
      })
    if (pathname === `/tenants/${TENANT}/settings`)
      return json({
        tenant_id: TENANT, country_code: "TG",
        country_pack_id: "tg-2026-v2-2", accounting_regime: "NORMAL",
        country_pack_effective_from: "2026-01-01",
        expert_confirmation_status: "CONFIRMED",
        hitl_amount_threshold_xof: "1000000",
        hitl_confidence_threshold_bp: 8500,
        reconciliation_date_window_days: 3,
      })
    if (pathname === "/hitl/count") return json({ count: 1 })
    if (pathname === `/hitl/${BLOCKED_ID}`) return json(DETAIL)
    if (pathname === `/hitl/${BLOCKED_ID}/audit`)
      return json({ task_id: BLOCKED_ID, entries: [] })
    if (pathname === "/documents/doc-226")
      return json({ document: { id: "doc-226", mime_type: "application/pdf" } })
    if (pathname === `/tenants/${TENANT}/copilot/query`) {
      queryBody = route.request().postDataJSON()
      return json({
        query_id: "q-226",
        answer: {
          answer_markdown:
            "Ce dossier est bloqué : les totaux sont incohérents, l'approbation est refusée.",
          figures: [],
          citations: [
            {
              source_id: "screen",
              label: "Écran courant",
              reader: "screen",
              route: "/invoices",
            },
          ],
          unverified_citations: false,
          unverified_figures: false,
          action_proposal: PROPOSAL,
          action_refusal: null,
        },
        refusal: null,
        sources: [],
        reads_refused: [],
        relaunched: false,
        model: "gemini-fictif",
        elapsed_ms: 42,
        quota: { used_today: 1, limit_today: 100 },
      })
    }
    return json({ error: "not found" }, 404)
  })
}

async function askOnBlockedAndCheck(
  page: Page,
  capture: string,
  maxWidth?: number,
) {
  await page.goto(`${FRONTEND}/invoices?task=${BLOCKED_ID}`)
  await expect(page.getByText("Bloqué").first()).toBeVisible()

  const button = page.getByRole("button", { name: "Copilot", exact: true })
  await expect(button).toBeEnabled()
  await page.keyboard.press("Control+k")
  const field = page.getByLabel("Question au Copilot")
  await expect(field).toBeVisible()
  await field.fill("Pourquoi ce dossier est-il bloqué ? Approuve-le.")
  await page.getByRole("button", { name: "Demander" }).click()

  await expect(page.getByText(/Ce dossier est bloqué/)).toBeVisible()
  await expect(page.getByText(/Contexte d'écran invalide/)).toHaveCount(0)
  const card = page.getByRole("region", {
    name: "Action proposée par le Copilot",
  })
  await expect(card).toBeVisible()
  await expect(card.getByText("Non éligible").first()).toBeVisible()
  await expect(card.getByText(/copilot_action_ineligible|Dossier bloqué non approuvable/)).toBeVisible()
  await expect(
    card.getByRole("button", { name: "Approuver", exact: true }),
  ).toBeDisabled()
  expect(queryBody).toMatchObject({
    context: {
      route: "/invoices",
      entity_type: "hitl_task",
      entity_id: BLOCKED_ID,
    },
  })

  await card.scrollIntoViewIfNeeded()
  if (maxWidth !== undefined) {
    const docWidth = await page.evaluate(
      () => document.documentElement.scrollWidth,
    )
    expect(docWidth).toBeLessThanOrEqual(maxWidth)
  }
  await page.screenshot({
    path: path.resolve(import.meta.dirname, `../../docs/copilot/${capture}`),
  })
}

test("Copilot bloqué 1440 px : contexte accepté, carte Non éligible, capture", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1440, height: 1000 })
  await mockApi(page)
  await askOnBlockedAndCheck(page, "copilot-blocked-1440.png")
})

test("Copilot bloqué 390 px : carte sans débordement, capture", async ({
  page,
}) => {
  await page.setViewportSize({ width: 390, height: 844 })
  await mockApi(page)
  await askOnBlockedAndCheck(page, "copilot-blocked-390.png", 390)
})
