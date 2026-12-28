// Navigateur #196 : clôture d'un mois fictif avec un contrôle
// bloquant puis levé, acquittement des avertissements, paquet,
// captures desktop 1440 + mobile 390 dans docs/cloture/, aucun
// débordement horizontal. API mockée au contrat (réponses du test
// backend period_close_full_cycle), interface réelle (Vite dev).
// Rejeu : npx playwright test tests/periods-196.spec.ts
import { spawn, type ChildProcess } from "node:child_process"
import { mkdirSync } from "node:fs"
import { createServer } from "node:net"
import path from "node:path"
import { expect, test, type Page } from "@playwright/test"

const API = "http://127.0.0.1:3000"
const TENANT = "tenant-b"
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
  mkdirSync(path.resolve(import.meta.dirname, "../../docs/cloture"), {
    recursive: true,
  })
})

test.afterAll(() => {
  if (vite?.pid) process.kill(-vite.pid, "SIGTERM")
})

function period(status: string) {
  return {
    period: "2026-01",
    period_start: "2026-01-01",
    period_end: "2026-01-31",
    status,
    pending_hitl_count: 0,
    draft_count: 0,
    unposted_count: 0,
    closed_at: status === "CLOSED" ? "2026-02-02T10:00:00Z" : null,
    closed_by: status === "CLOSED" ? "settings-b" : null,
    closed_note: null,
    reopened_at: null,
    reopened_by: null,
    reopen_note: null,
  }
}

async function mockApi(page: Page, state: { blocked: boolean; status: string }) {
  await page.addInitScript((api) => {
    localStorage.setItem(
      "ohada.apiConfig",
      JSON.stringify({ token: "ohada_test", baseUrl: api }),
    )
  }, API)
  await page.route(`${API}/**`, async (route) => {
    const pathname = new URL(route.request().url()).pathname
    const json = (body: unknown, status = 200) =>
      route.fulfill({
        status,
        contentType: "application/json",
        body: JSON.stringify(body),
      })
    if (pathname === "/me")
      return json({ tenant_id: TENANT, actor: "settings-b", scopes: ["read", "settings"] })
    if (pathname === `/tenants/${TENANT}/settings`)
      return json({
        tenant_id: TENANT,
        country_code: "TG",
        country_pack_id: "tg-2026-v2-2",
        accounting_regime: "NORMAL",
        country_pack_effective_from: "2026-01-01",
        expert_confirmation_status: "CONFIRMED",
        hitl_amount_threshold_xof: "1000000",
        hitl_confidence_threshold_bp: 8500,
        reconciliation_date_window_days: 3,
      })
    if (pathname === `/tenants/${TENANT}/periods`)
      return json({
        tenant_id: TENANT,
        from: "2026-01",
        to: "2026-01",
        periods: [period(state.status)],
      })
    if (pathname === `/tenants/${TENANT}/periods/2026-01/controls`)
      return json({
        tenant_id: TENANT,
        period: "2026-01",
        period_start: "2026-01-01",
        period_end: "2026-01-31",
        status: state.status,
        can_close: !state.blocked && state.status === "OPEN",
        controls: [
          { code: "HITL_OPEN", severity: "BLOCKING", count: state.blocked ? 1 : 0, screen: "hitl", items: state.blocked ? ["task-tenant-b"] : [] },
          { code: "UNPOSTED_ENTRIES", severity: "BLOCKING", count: state.blocked ? 1 : 0, screen: "ledger", items: state.blocked ? ["entry-tenant-b"] : [] },
          { code: "UNMATCHED_STATEMENT_LINES", severity: "WARNING", count: 2, screen: "reconciliation", items: ["sl-1-tenant-b", "sl-2-tenant-b"] },
          { code: "NO_OPENING_ENTRY", severity: "WARNING", count: 1, screen: "ledger", items: [] },
          { code: "UNVERIFIED_VAT_MAPPINGS", severity: "WARNING", count: 0, screen: "reports", items: [] },
          { code: "VAT_SITUATION_UNDECLARED", severity: "WARNING", count: 1, screen: "settings", items: [] },
        ],
      })
    if (pathname === `/tenants/${TENANT}/periods/2026-01/package`)
      return json({
        tenant_id: TENANT,
        country_code: "TG",
        period: "2026-01",
        period_start: "2026-01-01",
        period_end: "2026-01-31",
        status: state.status,
        pack_id: "tg-2026-v2-2",
        pack_version: "2.2.0",
        pack_content_hash: "sha256:fictif",
        thresholds: {
          hitl_amount_threshold_xof: "1000000",
          hitl_confidence_threshold_bp: 8500,
          reconciliation_date_window_days: 3,
        },
        entry_count: 3,
        trial_balance: { total_debit_xof: "54100", total_credit_xof: "54100" },
        vat_net_xof: "0",
        withholdings: [],
        withholding_total_xof: "0",
        closed_by: state.status === "CLOSED" ? "settings-b" : null,
        closed_at: state.status === "CLOSED" ? "2026-02-02T10:00:00Z" : null,
        exports: [
          { kind: "trial_balance_csv", label: "Balance générale (CSV)", url: `/tenants/${TENANT}/reports/trial-balance?from=2026-01-01&to=2026-01-31` },
          { kind: "vat_csv", label: "État TVA (CSV)", url: `/tenants/${TENANT}/reports/vat?from=2026-01-01&to=2026-01-31` },
          { kind: "withholdings_csv", label: "Récap retenues (CSV)", url: `/tenants/${TENANT}/withholdings?from=2026-01-01&to=2026-01-31&format=csv` },
        ],
      })
    if (pathname === `/tenants/${TENANT}/periods/2026-01/close`) {
      state.status = "CLOSED"
      return json({
        tenant_id: TENANT,
        period: period("CLOSED"),
        acknowledged_warnings: [
          "UNMATCHED_STATEMENT_LINES",
          "NO_OPENING_ENTRY",
          "VAT_SITUATION_UNDECLARED",
        ],
      })
    }
    return json({ error: "not found" }, 404)
  })
}

async function assertNoOverflow(page: Page, width: number) {
  const docWidth = await page.evaluate(
    () => document.documentElement.scrollWidth,
  )
  expect(docWidth).toBeLessThanOrEqual(width)
}

test("Clôture fictive 1440 px : bloquant, levé, acquittement, clôture, capture", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1440, height: 1000 })
  const state = { blocked: true, status: "OPEN" }
  await mockApi(page, state)
  await page.goto(`${FRONTEND}/cloture`)
  await expect(page.getByRole("heading", { name: "Clôture du mois" })).toBeVisible()
  await expect(page.getByText(/Pièces HITL ouvertes/)).toBeVisible()
  await expect(
    page.getByRole("button", { name: "Clôturer le mois" }),
  ).toBeDisabled()
  await assertNoOverflow(page, 1440)
  // Bloquant levé (pièce approuvée côté serveur) : relecture.
  state.blocked = false
  await page.reload()
  const button = page.getByRole("button", { name: "Clôturer le mois" })
  await expect(button).toBeDisabled()
  for (const checkbox of await page.getByRole("checkbox").all()) {
    await checkbox.check()
  }
  await expect(button).toBeEnabled()
  await button.click()
  await expect(page.getByText(/Mois clôturé/)).toBeVisible()
  await expect(page.getByText("Paquet du mois")).toBeVisible()
  await assertNoOverflow(page, 1440)
  await page.screenshot({
    path: path.resolve(import.meta.dirname, "../../docs/cloture/cloture-1440.png"),
    fullPage: true,
  })
})

test("Clôture fictive mobile 390 px : contrôles lisibles, capture", async ({
  page,
}) => {
  await page.setViewportSize({ width: 390, height: 844 })
  const state = { blocked: false, status: "CLOSED" }
  await mockApi(page, state)
  await page.goto(`${FRONTEND}/cloture`)
  await expect(page.getByText(/Mois clôturé/)).toBeVisible()
  await expect(page.getByText("Paquet du mois")).toBeVisible()
  await assertNoOverflow(page, 390)
  await page.screenshot({
    path: path.resolve(import.meta.dirname, "../../docs/cloture/cloture-390.png"),
    fullPage: true,
  })
})
