// Navigateur #222 : action HITL depuis le Copilot sur dossier
// fictif (API mockée au contrat #222, interface réelle Vite dev) :
// file HITL (1 dossier), question, carte d'action sous la réponse,
// approbation sur clic, carte « Fait », file et compteur mis à
// jour par invalidation, captures 1440 + 390 dans docs/copilot/,
// aucun débordement horizontal à 390 px. Rejeu :
// npx playwright test tests/copilot-222.spec.ts
import { spawn, type ChildProcess } from "node:child_process"
import { mkdirSync } from "node:fs"
import { createServer } from "node:net"
import path from "node:path"
import { expect, test, type Page } from "@playwright/test"

const API = "http://127.0.0.1:3000"
const TENANT = "tenant-a"
const TASK_ID = "task-222"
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

const PROPOSAL = {
  task_id: TASK_ID,
  action: "approve_hitl_task",
  rationale:
    "La pièce est équilibrée et le tiers est connu ; je propose d'approuver.",
  eligible: true,
  executable: true,
  ineligibility: null,
  execution_blocker: null,
  task: {
    status: "OPEN",
    entry_id: "entry-222",
    description: "Facture fournisseur F-222",
    entry_date: "2026-12-15",
    document_id: "doc-222",
  },
  third_party: { id: "tp-222", name: "Fournisseur Fictif SARL" },
  lines: [
    {
      line_no: 1, account_code: "604", debit: "100000", credit: "0",
      label: "Achats de services", third_party_id: null,
      line_role: "PRINCIPAL", tax_rule_id: null,
    },
    {
      line_no: 2, account_code: "4452", debit: "18000", credit: "0",
      label: "TVA déductible", third_party_id: null,
      line_role: "VAT_INPUT", tax_rule_id: "tg-vat-18",
    },
    {
      line_no: 3, account_code: "401", debit: "0", credit: "118000",
      label: "Fournisseur Fictif SARL", third_party_id: "tp-222",
      line_role: "THIRD_PARTY", tax_rule_id: null,
    },
  ],
  reasons: [
    {
      reason_code: "HUMAN_VALIDATION_REQUIRED",
      severity: "BLOCKING",
      policy_id: "HITL_ALWAYS",
    },
  ],
  policy_ids: ["HITL_ALWAYS"],
  thresholds: { amount_threshold_xof: "1000000", confidence_threshold_bp: 8500 },
}

const QUEUE_TASK = {
  id: TASK_ID,
  entry_id: "entry-222",
  created_at: "2026-12-15T10:00:00Z",
  entry_date: "2026-12-15",
  description: "Facture fournisseur F-222",
  confidence_bp: 9200,
  status: "OPEN",
  summary: {
    supplier_name: "Fournisseur Fictif SARL",
    invoice_reference: "F-222",
    invoice_date: "2026-12-15",
    total_ttc_xof: "118000",
    country: "TG",
    primary_reason: {
      code: "HUMAN_VALIDATION_REQUIRED",
      label: "Validation humaine requise",
      message: "Proposition en attente de validation humaine.",
    },
    expert_note: null,
  },
}

let approved = false
let approveBody: unknown = null
let queryBody: unknown = null

async function mockApi(page: Page) {
  approved = false
  approveBody = null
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
    if (pathname === "/hitl" && route.request().method() === "GET")
      return json({
        tasks: approved ? [] : [QUEUE_TASK],
        counts: approved
          ? { open: 0, blocked: 0, total: 0 }
          : { open: 1, blocked: 0, total: 1 },
      })
    if (pathname === "/hitl/count")
      return json({ count: approved ? 0 : 1 })
    if (
      pathname === `/hitl/${TASK_ID}/approve` &&
      route.request().method() === "POST"
    ) {
      approveBody = route.request().postDataJSON()
      approved = true
      return json({
        task_id: TASK_ID,
        status: "RESOLVED",
        entry_id: "entry-222",
        entry_status: "POSTED",
      })
    }
    if (pathname === `/tenants/${TENANT}/copilot/query`) {
      queryBody = route.request().postDataJSON()
      return json({
        query_id: "q-222",
        answer: {
          answer_markdown:
            "Une tâche attend votre décision ; voici l'action proposée, à confirmer par votre clic.",
          figures: [],
          citations: [
            {
              source_id: "src-hitl",
              label: "File de revue",
              reader: "hitl",
              route: "/invoices",
            },
          ],
          unverified_citations: false,
          unverified_figures: false,
          action_proposal: PROPOSAL,
          action_refusal: null,
        },
        refusal: null,
        sources: [
          {
            source_id: "src-hitl",
            reader: "hitl",
            params: {},
            row_count: 1,
            truncated: false,
            route: "/invoices",
          },
        ],
        reads_refused: [],
        model: "gemini-fictif",
        elapsed_ms: 42,
        quota: { used_today: 1, limit_today: 100 },
      })
    }
    return json({ error: "not found" }, 404)
  })
}

async function askApproveAndCheckQueue(
  page: Page,
  capture: string,
  maxWidth?: number,
) {
  await page.goto(`${FRONTEND}/invoices`)
  await expect(
    page.getByRole("heading", { name: "File de revue" }),
  ).toBeVisible()
  await expect(page.getByRole("tab", { name: /À valider/ })).toContainText("1")
  await expect(page.getByText("Fournisseur Fictif SARL").first()).toBeVisible()

  const button = page.getByRole("button", { name: "Copilot", exact: true })
  await expect(button).toBeEnabled()
  await page.keyboard.press("Control+k")
  const field = page.getByLabel("Question au Copilot")
  await expect(field).toBeVisible()
  await field.fill("Approuve la facture F-222")
  await page.getByRole("button", { name: "Demander" }).click()

  await expect(page.getByText(/Une tâche attend votre décision/)).toBeVisible()
  const card = page.getByRole("region", {
    name: "Action proposée par le Copilot",
  })
  await expect(card).toBeVisible()
  await expect(card.getByText(/Justification du modèle — suggestion/)).toBeVisible()
  await expect(card.getByText(/Crédit 118 000 XOF/)).toBeVisible()
  await expect(card.getByText(/HUMAN_VALIDATION_REQUIRED/)).toBeVisible()
  expect(queryBody).toMatchObject({
    question: "Approuve la facture F-222",
    context: { route: "/invoices" },
  })
  // Rien n'est exécuté avant le clic humain.
  expect(approveBody).toBeNull()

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

  await card.getByRole("button", { name: "Approuver", exact: true }).click()
  await expect(card.getByText(/Fait — Tâche approuvée/)).toBeVisible()
  expect(approveBody).toEqual({ note: null })

  await page.keyboard.press("Escape")
  await expect(page.getByLabel("Question au Copilot")).toBeHidden()
  // File et compteur rafraîchis par l'invalidation post-approbation.
  await expect(page.getByRole("tab", { name: /À valider/ })).toContainText("0")
  await expect(page.getByText("Aucun dossier en attente")).toBeVisible()
}

test("Copilot action 1440 px : question, carte, approbation, file à jour, capture", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1440, height: 1000 })
  await mockApi(page)
  await askApproveAndCheckQueue(page, "copilot-action-1440.png")
})

test("Copilot action 390 px : carte sans débordement, approbation, capture", async ({
  page,
}) => {
  await page.setViewportSize({ width: 390, height: 844 })
  await mockApi(page)
  // Débordement vérifié carte affichée, avant approbation (helper),
  // puis à nouveau file affichée après fermeture.
  await askApproveAndCheckQueue(page, "copilot-action-390.png", 390)
  const docWidth = await page.evaluate(
    () => document.documentElement.scrollWidth,
  )
  expect(docWidth).toBeLessThanOrEqual(390)
})
