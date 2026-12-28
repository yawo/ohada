// Navigateur #192 : écran Retenues TG fictif complet — récap
// mensuel art. 99/98 avec échéances, détail fournisseur, annexe
// nominative, attestation imprimable, marquage cabinet. API mockée
// au contrat, interface réelle (Vite dev), Chromium réel.
// Captures docs/retenues-tg/ (1440 px + 320 px sans débordement).
// Rejeu : npx playwright test tests/retenues-192.spec.ts
import { spawn, type ChildProcess } from "node:child_process"
import { mkdirSync } from "node:fs"
import { createServer } from "node:net"
import path from "node:path"
import { expect, test, type Page } from "@playwright/test"

const API = "http://127.0.0.1:3000"
const TENANT = "cabinet-fictif-tg"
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
  mkdirSync(path.resolve(import.meta.dirname, "../../docs/retenues-tg"), {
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
      return json({
        tenant_id: TENANT,
        actor: "admin",
        scopes: ["read", "hitl", "settings"],
      })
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
    if (pathname === `/tenants/${TENANT}/withholdings`)
      return json({
        from: "2026-06-01",
        to: "2026-06-30",
        months: [
          {
            month: "2026-06",
            nature: "ART99",
            article: "99",
            base_xof: "100000",
            total_xof: "20000",
            deadline: "2026-07-15",
          },
          {
            month: "2026-06",
            nature: "ART98",
            article: "98",
            base_xof: "50000",
            total_xof: "10000",
            deadline: "2026-07-31",
          },
        ],
        suppliers: [
          {
            month: "2026-06",
            nature: "ART99",
            rule_id: "TG_WITHHOLDING_ART99_20",
            article: "99",
            third_party_id: "tp-fictif",
            supplier_name: "Prestataire Fictif",
            rate_bp: 2000,
            base_xof: "100000",
            amount_xof: "20000",
            deadline: "2026-07-15",
            annexe_nominative_required: true,
          },
          {
            month: "2026-06",
            nature: "ART98",
            rule_id: "TG_WITHHOLDING_ART98_NON_RESIDENT",
            article: "98",
            third_party_id: "tp-non-resident",
            supplier_name: "Non Résident Fictif",
            rate_bp: 2000,
            base_xof: "50000",
            amount_xof: "10000",
            deadline: "2026-07-31",
            annexe_nominative_required: false,
          },
        ],
        total_xof: "30000",
      })
    if (pathname === `/tenants/${TENANT}/third-parties`)
      return json({
        third_parties: [
          {
            id: "tp-fictif",
            kind: "SUPPLIER",
            name: "Prestataire Fictif",
            tax_id: null,
            is_resident: true,
            withholding_subject: true,
          },
          {
            id: "tp-non-resident",
            kind: "SUPPLIER",
            name: "Non Résident Fictif",
            tax_id: null,
            is_resident: false,
            withholding_subject: true,
          },
        ],
      })
    if (pathname === `/tenants/${TENANT}/withholdings/attestation`)
      return json({
        cabinet_name: "Cabinet Fictif",
        supplier: { id: "tp-fictif", name: "Prestataire Fictif", tax_id: null },
        from: "2026-06-01",
        to: "2026-06-30",
        lines: [
          {
            month: "2026-06",
            nature: "ART99",
            rule_id: "TG_WITHHOLDING_ART99_20",
            article: "99",
            article_reference:
              "Article 99 du Livre des procédures fiscales (Togo)",
            rate_bp: 2000,
            base_xof: "100000",
            amount_xof: "20000",
            remittance_deadline: "2026-07-15",
            annexe_nominative_required: true,
          },
        ],
        total_base_xof: "100000",
        total_amount_xof: "20000",
        annexe_nominative: [
          {
            entry_id: "entry-fictive",
            entry_date: "2026-06-15",
            supplier_name: "Prestataire Fictif",
            base_xof: "100000",
            rate_bp: 2000,
            amount_xof: "20000",
            deadline: "2026-07-15",
          },
        ],
      })
    return json({ error: "not found" }, 404)
  })
}

test("récap + attestation + annexe, captures 1440/320", async ({ page }) => {
  await mockApi(page)
  await page.setViewportSize({ width: 1440, height: 1000 })
  await page.goto(`${FRONTEND}/withholdings`)
  await expect(
    page.getByRole("heading", { name: /Retenues à la source/ }),
  ).toBeVisible()
  await expect(page.getByText(/Art\. 99 LPF \(résidents\)/)).toBeVisible()
  await expect(page.getByText(/Art\. 98 LPF \(non-résidents\)/)).toBeVisible()
  await expect(page.getByText("2026-07-15").first()).toBeVisible()
  await expect(page.getByText("2026-07-31").first()).toBeVisible()
  await expect(page.getByText(/Annexe nominative obligatoire/)).toBeVisible()
  const shots = path.resolve(import.meta.dirname, "../../docs/retenues-tg")
  await page.screenshot({ path: path.join(shots, "recap-1440.png"), fullPage: true })
  await page.getByLabel("Fournisseur").selectOption("tp-fictif")
  await expect(
    page.getByRole("heading", { name: "Attestation de retenue à la source" }),
  ).toBeVisible()
  await expect(
    page.getByRole("heading", { name: /Annexe nominative/ }),
  ).toBeVisible()
  await page.screenshot({
    path: path.join(shots, "attestation-1440.png"),
    fullPage: true,
  })
  await page.setViewportSize({ width: 320, height: 800 })
  await page.reload()
  await expect(
    page.getByRole("heading", { name: /Retenues à la source/ }),
  ).toBeVisible()
  const overflow = await page.evaluate(
    () => document.documentElement.scrollWidth - document.documentElement.clientWidth,
  )
  expect(overflow).toBeLessThanOrEqual(0)
  await page.screenshot({ path: path.join(shots, "recap-320.png"), fullPage: true })
})
