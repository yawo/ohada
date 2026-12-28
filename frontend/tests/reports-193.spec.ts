// Navigateur #193 : parcours États sur dossier TG fictif (API
// mockée au contrat, réponses du test backend TG), onglets
// Balance/TVA, captures desktop 1440 + mobile 390/320 dans
// docs/etats/, aucun débordement horizontal.
// Rejeu : npx playwright test tests/reports-193.spec.ts
import { spawn, type ChildProcess } from "node:child_process"
import { mkdirSync } from "node:fs"
import { createServer } from "node:net"
import path from "node:path"
import { expect, test, type Page } from "@playwright/test"

const API = "http://127.0.0.1:3000"
const TENANT = "ohada-tg-demo-pilote"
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
  mkdirSync(path.resolve(import.meta.dirname, "../../docs/etats"), {
    recursive: true,
  })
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
      route.fulfill({
        status,
        contentType: "application/json",
        body: JSON.stringify(body),
      })
    if (pathname === "/me")
      return json({ tenant_id: TENANT, actor: "admin", scopes: ["read"] })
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
    if (pathname === `/tenants/${TENANT}/reports/trial-balance`)
      return json({
        tenant_id: TENANT,
        country_code: "TG",
        from: "2026-12-01",
        to: "2026-12-31",
        accounts: [
          { account_code: "241", label: "Matériel fictif", total_debit_xof: "200000", total_credit_xof: "0", balance_xof: "200000", balance_side: "DEBIT" },
          { account_code: "401", label: "Fournisseurs", total_debit_xof: "0", total_credit_xof: "330400", balance_xof: "-330400", balance_side: "CREDIT" },
          { account_code: "411", label: "Clients", total_debit_xof: "129800", total_credit_xof: "11800", balance_xof: "118000", balance_side: "DEBIT" },
          { account_code: "4431", label: "TVA facturée", total_debit_xof: "1800", total_credit_xof: "19800", balance_xof: "-18000", balance_side: "CREDIT" },
          { account_code: "4451", label: "TVA récupérable sur immobilisations", total_debit_xof: "36000", total_credit_xof: "0", balance_xof: "36000", balance_side: "DEBIT" },
          { account_code: "4452", label: "TVA récupérable sur achats", total_debit_xof: "9000", total_credit_xof: "0", balance_xof: "9000", balance_side: "DEBIT" },
          { account_code: "4453", label: "TVA récupérable sur transport", total_debit_xof: "1800", total_credit_xof: "0", balance_xof: "1800", balance_side: "DEBIT" },
          { account_code: "4454", label: "TVA récupérable sur services extérieurs et autres charges", total_debit_xof: "3600", total_credit_xof: "0", balance_xof: "3600", balance_side: "DEBIT" },
          { account_code: "604", label: "Achats fictifs", total_debit_xof: "50000", total_credit_xof: "0", balance_xof: "50000", balance_side: "DEBIT" },
          { account_code: "611", label: "Transports sur achats", total_debit_xof: "10000", total_credit_xof: "0", balance_xof: "10000", balance_side: "DEBIT" },
          { account_code: "622", label: "Locations et charges locatives", total_debit_xof: "20000", total_credit_xof: "0", balance_xof: "20000", balance_side: "DEBIT" },
          { account_code: "701", label: "Ventes de marchandises", total_debit_xof: "10000", total_credit_xof: "110000", balance_xof: "-100000", balance_side: "CREDIT" },
        ],
        total_debit_xof: "472000",
        total_credit_xof: "472000",
        has_opening_entry: true,
      })
    if (pathname === `/tenants/${TENANT}/reports/vat`)
      return json({
        tenant_id: TENANT,
        country_code: "TG",
        pack_id: "tg-2026-v2-1",
        pack_version: "2.1.0",
        from: "2026-12-01",
        to: "2026-12-31",
        roles: [
          { role: "VAT_COLLECTED", account_code: "4431", label: "TVA facturée sur ventes", verified: true, amount_xof: "18000", base_xof: "100000" },
          { role: "VAT_RECOVERABLE_FIXED_ASSETS", account_code: "4451", label: "TVA récupérable sur immobilisations", verified: true, amount_xof: "36000", base_xof: "200000" },
          { role: "VAT_RECOVERABLE_PURCHASES", account_code: "4452", label: "TVA récupérable sur achats", verified: true, amount_xof: "9000", base_xof: "50000" },
          { role: "VAT_RECOVERABLE_OTHER_1", account_code: "4453", label: "TVA récupérable sur transport", verified: true, amount_xof: "1800", base_xof: "10000" },
          { role: "VAT_RECOVERABLE_OTHER_2", account_code: "4454", label: "TVA récupérable sur services extérieurs et autres charges", verified: true, amount_xof: "3600", base_xof: "20000" },
        ],
        collected_xof: "18000",
        recoverable_total_xof: "50400",
        net: {
          role: "VAT_CREDIT_CARRY_FORWARD",
          account_code: "4449",
          label: "État, crédit de TVA à reporter",
          verified: true,
          amount_xof: "32400",
          signed_amount_xof: "-32400",
          side: "CREDIT_CARRY_FORWARD",
        },
        unverified_mappings: [],
      })
    return json({ error: "not found" }, 404)
  })
}

async function assertNoOverflow(page: Page, width: number) {
  const docWidth = await page.evaluate(
    () => document.documentElement.scrollWidth,
  )
  expect(docWidth).toBeLessThanOrEqual(width)
}

async function assertVatTotalsFullyVisible(page: Page, width: number) {
  // Régression revue #195 : les totaux du tfoot (50 400 / 32 400)
  // étaient rognés à 390 px (« 50 4 »). Géométrie mesurée, pas
  // seulement absence de défilement du document.
  for (const total of [/50\s400/, /32\s400/]) {
    const cell = page.locator("tfoot td").filter({ hasText: total })
    await expect(cell).toBeVisible()
    const box = await cell.boundingBox()
    expect(box).not.toBeNull()
    expect(box!.x).toBeGreaterThanOrEqual(0)
    expect(box!.x + box!.width).toBeLessThanOrEqual(width)
  }
  const tableScroll = await page.evaluate(() => {
    const table = document.querySelector("table")
    const wrapper = table?.parentElement
    return wrapper
      ? { scrollWidth: wrapper.scrollWidth, clientWidth: wrapper.clientWidth }
      : null
  })
  expect(tableScroll).not.toBeNull()
  expect(tableScroll!.scrollWidth).toBeLessThanOrEqual(tableScroll!.clientWidth + 1)
}

test("États TG fictif 1440 px : balance, TVA, captures", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 1000 })
  await mockApi(page)
  await page.goto(`${FRONTEND}/etats`)
  await expect(page.getByRole("heading", { name: "États" })).toBeVisible()
  await expect(page.getByText("Totaux généraux")).toBeVisible()
  await expect(page.getByText("4431")).toBeVisible()
  await assertNoOverflow(page, 1440)
  await page.screenshot({
    path: path.resolve(import.meta.dirname, "../../docs/etats/balance-1440.png"),
    fullPage: true,
  })
  await page.getByRole("tab", { name: "TVA" }).click()
  await expect(page.getByText(/Crédit de TVA à reporter \(4449/)).toBeVisible()
  await expect(page.getByText("TVA récupérable sur transport").first()).toBeVisible()
  await assertNoOverflow(page, 1440)
  await page.screenshot({
    path: path.resolve(import.meta.dirname, "../../docs/etats/tva-1440.png"),
    fullPage: true,
  })
})

test("États TG fictif mobile 390 px : balance et TVA lisibles, captures", async ({
  page,
}) => {
  await page.setViewportSize({ width: 390, height: 844 })
  await mockApi(page)
  await page.goto(`${FRONTEND}/etats`)
  await expect(page.getByText("Totaux généraux")).toBeVisible()
  await assertNoOverflow(page, 390)
  await page.screenshot({
    path: path.resolve(import.meta.dirname, "../../docs/etats/balance-390.png"),
    fullPage: true,
  })
  await page.getByRole("tab", { name: "TVA" }).click()
  await expect(page.getByText(/Crédit de TVA à reporter \(4449/)).toBeVisible()
  await assertNoOverflow(page, 390)
  await assertVatTotalsFullyVisible(page, 390)
  await page.screenshot({
    path: path.resolve(import.meta.dirname, "../../docs/etats/tva-390.png"),
    fullPage: true,
  })
})

test("États TG fictif mobile 320 px : totaux TVA entièrement lisibles, capture", async ({
  page,
}) => {
  await page.setViewportSize({ width: 320, height: 720 })
  await mockApi(page)
  await page.goto(`${FRONTEND}/etats`)
  await page.getByRole("tab", { name: "TVA" }).click()
  await expect(page.getByText(/Crédit de TVA à reporter \(4449/)).toBeVisible()
  await assertNoOverflow(page, 320)
  await assertVatTotalsFullyVisible(page, 320)
  await page.screenshot({
    path: path.resolve(import.meta.dirname, "../../docs/etats/tva-320.png"),
    fullPage: true,
  })
})
