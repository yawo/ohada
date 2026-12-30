// Navigateur #231 : depuis /etats, période 01/12→31/12/2026
// saisie à l'écran, question compte 401 ; le contexte envoyé
// porte period=2026-12 (période publiée par l'écran), réponse
// simulée sourcée sans relance (balance complétée côté
// serveur) : figure, pastille, résumé dépliable, captures
// 1440 + 390 dans docs/copilot/. API mockée au contrat,
// interface réelle ; le parcours serveur complet est prouvé
// par les tests Rust e2e.
// Rejeu : npx playwright test tests/copilot-231.spec.ts
import { spawn, type ChildProcess } from "node:child_process"
import { mkdirSync } from "node:fs"
import { createServer } from "node:net"
import path from "node:path"
import { expect, test, type Page } from "@playwright/test"

const API = "http://127.0.0.1:3000"
const TENANT = "tenant-a"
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
        actor: "reader",
        scopes: ["read"],
        auth_method: "bearer",
        dossiers: [
          {
            id: TENANT,
            name: "Dossier fictif",
            country_code: "TG",
            scopes: ["read"],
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
    if (pathname === `/tenants/${TENANT}/reports/trial-balance`)
      return json({
        tenant_id: TENANT, country_code: "TG",
        from: "2026-12-01", to: "2026-12-31",
        accounts: [
          { account_code: "411", label: "Clients", total_debit_xof: "59000", total_credit_xof: "0", balance_xof: "59000", balance_side: "DEBIT" },
          { account_code: "4431", label: "TVA facturée", total_debit_xof: "0", total_credit_xof: "9000", balance_xof: "-9000", balance_side: "CREDIT" },
          { account_code: "702", label: "Ventes", total_debit_xof: "0", total_credit_xof: "50000", balance_xof: "-50000", balance_side: "CREDIT" },
        ],
        total_debit_xof: "59000", total_credit_xof: "59000",
        has_opening_entry: false,
      })
    if (pathname === `/tenants/${TENANT}/reports/vat`)
      return json({ error: "not found" }, 404)
    if (pathname === `/tenants/${TENANT}/copilot/query`) {
      queryBody = route.request().postDataJSON()
      // Réponse simulée #231 : le modèle demandait balance avec
      // params {} ; le serveur a complété depuis la période de
      // l'écran, exécuté sans relance et répondu sourcé.
      return json({
        query_id: "q-231",
        answer: {
          answer_markdown:
            "Le total débit du compte 401 est dans les figures.",
          figures: [
            { label: "Compte 401 — débit", value_xof: "88500", source_id: "src-1" },
          ],
          citations: [
            { source_id: "src-1", label: "Balance générale", reader: "balance", route: "/etats" },
          ],
          unverified_citations: false,
          unverified_figures: false,
        },
        refusal: null,
        sources: [
          {
            source_id: "src-1", reader: "balance",
            params: { from: "2026-12-01", to: "2026-12-31" },
            row_count: 6, truncated: false, route: "/etats",
          },
        ],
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

async function askBalance(page: Page) {
  await page.goto(`${FRONTEND}/etats`)
  await expect(page.getByRole("heading", { name: "États" })).toBeVisible()
  await page.getByLabel("Début de période").fill("01/12/2026")
  await page.getByLabel("Fin de période").fill("31/12/2026")
  const button = page.getByRole("button", { name: "Copilot", exact: true })
  await expect(button).toBeEnabled()
  await page.keyboard.press("Control+k")
  const field = page.getByLabel("Question au Copilot")
  await expect(field).toBeVisible()
  await field.fill("Quel est le total débit du compte 401 dans la balance de décembre 2026 ?")
  await page.getByRole("button", { name: "Demander" }).click()
  await expect(page.getByText(/Le total débit du compte 401/)).toBeVisible()
  await expect(
    page.getByRole("dialog").getByText(/88.500 XOF/).first(),
  ).toBeVisible()
  await expect(
    page.getByRole("button", { name: "Balance générale", exact: true }),
  ).toBeVisible()
  const summary = page.getByText("1 lecture : balance (6 lignes)")
  await expect(summary).toBeVisible()
  await summary.click()
  await expect(
    page.getByText("balance — 6 lignes : from=2026-12-01, to=2026-12-31"),
  ).toBeVisible()
  expect(queryBody).toMatchObject({
    question: "Quel est le total débit du compte 401 dans la balance de décembre 2026 ?",
    context: { route: "/etats", period: "2026-12" },
  })
}

test("Copilot #231 1440 px : période d'écran publiée, balance complétée sourcée, capture", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1440, height: 1000 })
  await mockApi(page)
  await askBalance(page)
  await page.screenshot({
    path: path.resolve(
      import.meta.dirname,
      "../../docs/copilot/copilot-231-1440.png",
    ),
  })
})

test("Copilot #231 390 px : tiroir plein écran, aucun débordement, capture", async ({
  page,
}) => {
  await page.setViewportSize({ width: 390, height: 844 })
  await mockApi(page)
  await askBalance(page)
  const docWidth = await page.evaluate(
    () => document.documentElement.scrollWidth,
  )
  expect(docWidth).toBeLessThanOrEqual(390)
  await page.screenshot({
    path: path.resolve(
      import.meta.dirname,
      "../../docs/copilot/copilot-231-390.png",
    ),
  })
})
