// Navigateur #185 : même barre vert pin sur les routes
// authentifiées (1440 px, captures docs/navigation-185/), entrées
// françaises même ordre, logo/pays/dossier/Copilot visibles, entrée
// active correcte ; mobile 320/390 px sans débordement ni
// chevauchement des entrées. API mockée au contrat, interface réelle
// (Vite dev), Chromium réel, fixtures fictives.
// Rejeu : npx playwright test tests/navigation-185.spec.ts
import { spawn, type ChildProcess } from "node:child_process"
import { mkdirSync } from "node:fs"
import { createServer } from "node:net"
import path from "node:path"
import { expect, test, type Page } from "@playwright/test"

const API = "http://127.0.0.1:3000"
const TENANT = "ohada-tg-demo-pilote"
const ROUTES = [
  { path: "/", label: "Accueil", shot: "accueil" },
  { path: "/invoices", label: "Factures / HITL", shot: "factures" },
  { path: "/ledger", label: "Grand livre", shot: "grand-livre" },
  { path: "/etats", label: "États", shot: "etats" },
  { path: "/reconciliation", label: "Rapprochement", shot: "rapprochement" },
  { path: "/withholdings", label: "Retenues TG", shot: "retenues-tg" },
  { path: "/cloture", label: "Clôture", shot: "cloture" },
  { path: "/upload", label: "Importer", shot: "importer" },
  { path: "/settings", label: "Réglages", shot: "reglages" },
]
const LABELS = ROUTES.map((route) => route.label)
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
  mkdirSync(path.resolve(import.meta.dirname, "../../docs/navigation-185"), { recursive: true })
})

test.afterAll(() => {
  if (vite?.pid) process.kill(-vite.pid, "SIGTERM")
})

async function mockApi(page: Page) {
  await page.addInitScript((api) => {
    localStorage.setItem(
      "ohada.apiConfig",
      JSON.stringify({ token: "ohada_test", baseUrl: api }),
    )
  }, API)
  await page.route(`${API}/**`, async (route) => {
    const pathname = new URL(route.request().url()).pathname
    const json = (body: unknown, status = 200) =>
      route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) })
    if (pathname === "/me")
      return json({ tenant_id: TENANT, actor: "admin", scopes: ["read", "hitl", "settings"] })
    if (pathname === `/tenants/${TENANT}/settings`)
      return json({
        tenant_id: TENANT,
        country_code: "TG",
        country_pack_id: "tg-2026-v2-1",
        accounting_regime: "NORMAL",
        country_pack_effective_from: "2026-01-01",
        expert_confirmation_status: "CONFIRMED",
        hitl_amount_threshold_xof: "1000000",
        hitl_confidence_threshold_bp: 8500,
        reconciliation_date_window_days: 3,
      })
    if (pathname === "/hitl")
      return json({ tasks: [], counts: { open: 0, blocked: 0, total: 0 } })
    if (pathname === `/tenants/${TENANT}/financial-accounts`)
      return json({ financial_accounts: [] })
    if (pathname === `/tenants/${TENANT}/journal-entries`)
      return json({ entries: [] })
    if (pathname === `/tenants/${TENANT}/reports/trial-balance`)
      return json({
        tenant_id: TENANT, country_code: "TG", from: "2026-12-01", to: "2026-12-31",
        accounts: [], total_debit_xof: "0", total_credit_xof: "0", has_opening_entry: false,
      })
    if (pathname === `/tenants/${TENANT}/journals`)
      return json({ journals: [] })
    if (pathname === `/tenants/${TENANT}/withholdings`)
      return json({ from: "2026-06-01", to: "2026-06-30", months: [], suppliers: [], total_xof: "0" })
    if (pathname === `/tenants/${TENANT}/third-parties`)
      return json({ third_parties: [] })
    if (pathname === `/tenants/${TENANT}/periods`)
      return json({ tenant_id: TENANT, from: "2026-12", to: "2026-12", periods: [{ period: "2026-12", period_start: "2026-12-01", period_end: "2026-12-31", status: "OPEN", pending_hitl_count: 0, draft_count: 0, unposted_count: 0, closed_at: null, closed_by: null, closed_note: null, reopened_at: null, reopened_by: null, reopen_note: null }] })
    if (pathname.endsWith("/controls"))
      return json({ tenant_id: TENANT, period: "2026-12", period_start: "2026-12-01", period_end: "2026-12-31", status: "OPEN", can_close: true, controls: [] })
    if (pathname.endsWith("/package"))
      return json({ tenant_id: TENANT, country_code: "TG", period: "2026-12", period_start: "2026-12-01", period_end: "2026-12-31", status: "OPEN", pack_id: "tg-2026-v2-2", pack_version: "2.2.0", pack_content_hash: "sha256:fictif", thresholds: { hitl_amount_threshold_xof: "1000000", hitl_confidence_threshold_bp: 8500, reconciliation_date_window_days: 3 }, entry_count: 0, trial_balance: { total_debit_xof: "0", total_credit_xof: "0" }, vat_net_xof: "0", withholdings: [], withholding_total_xof: "0", closed_by: null, closed_at: null, exports: [] })
    return json({ error: "not found" }, 404)
  })
}

async function assertBar(page: Page, activeLabel: string, width: number) {
  const nav = page.getByRole("navigation", { name: "Navigation principale" })
  await expect(nav).toBeVisible()
  const links = nav.getByRole("link")
  await expect(links).toHaveCount(LABELS.length)
  expect(await links.allTextContents()).toEqual(LABELS)
  await expect(nav.getByText("Ledger")).toHaveCount(0)
  await expect(nav.getByText("Upload")).toHaveCount(0)
  const active = nav.locator('a[aria-current="page"]')
  await expect(active).toHaveCount(1)
  await expect(active).toHaveText(activeLabel)
  const header = page.getByRole("banner")
  await expect(header.getByText("Ohada", { exact: true })).toBeVisible()
  await expect(header.getByText("Togo")).toBeVisible()
  await expect(header.getByText(TENANT)).toBeVisible()
  await expect(header.getByRole("button", { name: /Copilot \(Phase 3\)/ })).toBeVisible()
  const report = await page.evaluate(() => {
    const boxes = [...document.querySelectorAll("header nav a, header button")]
      .map((el) => {
        const box = el.getBoundingClientRect()
        return { left: box.left, right: box.right, top: box.top, bottom: box.bottom, text: el.textContent }
      })
    return {
      docWidth: document.documentElement.scrollWidth,
      headerBg: getComputedStyle(document.querySelector("header") as HTMLElement).backgroundColor,
      boxes,
    }
  })
  expect(report.headerBg).toBe("rgb(18, 58, 51)")
  expect(report.docWidth).toBeLessThanOrEqual(width)
  for (const box of report.boxes) {
    expect(box.left, box.text ?? "").toBeGreaterThanOrEqual(0)
    expect(box.right, box.text ?? "").toBeLessThanOrEqual(width + 1)
  }
  for (let i = 0; i < report.boxes.length; i++)
    for (let j = i + 1; j < report.boxes.length; j++) {
      const a = report.boxes[i]
      const b = report.boxes[j]
      const overlap = a.left < b.right - 1 && b.left < a.right - 1 && a.top < b.bottom - 1 && b.top < a.bottom - 1
      expect(overlap, `${a.text} / ${b.text}`).toBe(false)
    }
}

test("six routes 1440 px : même barre, captures côte à côte", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 })
  await mockApi(page)
  for (const route of ROUTES) {
    await page.goto(`${FRONTEND}${route.path}`)
    await assertBar(page, route.label, 1440)
    await page.getByRole("banner").screenshot({
      path: path.resolve(import.meta.dirname, `../../docs/navigation-185/${route.shot}-1440.png`),
    })
  }
})

for (const width of [390, 320]) {
  test(`mobile ${width} px : Factures et Importer, barre repliée sans chevauchement`, async ({ page }) => {
    await page.setViewportSize({ width, height: 844 })
    await mockApi(page)
    for (const route of [ROUTES[0], ROUTES[1], ROUTES[4]]) {
      await page.goto(`${FRONTEND}${route.path}`)
      await assertBar(page, route.label, width)
    }
    await page.getByRole("banner").screenshot({
      path: path.resolve(import.meta.dirname, `../../docs/navigation-185/importer-${width}.png`),
    })
  })
}
