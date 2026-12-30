// Navigateur #221 : Copilot en lecture depuis /etats/bilan sur
// dossier fictif (API mockée au contrat #221, interface réelle
// Vite dev) : ouverture Cmd/Ctrl+K, question, réponse sourcée,
// clic pastille de citation, captures 1440 + 390 dans
// docs/copilot/, aucun débordement horizontal à 390 px. Rejeu :
// npx playwright test tests/copilot-221.spec.ts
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

const FY_2026 = {
  id: "fy-2026", label: "Exercice 2026", start_date: "2026-01-01",
  end_date: "2026-12-31", status: "OPEN", opening_present: false,
  opening_entry: null, closed_at: null, closed_by: null,
  closed_note: null, reopened_at: null, reopened_by: null,
  reopen_note: null, created_at: "now",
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
    if (pathname === `/tenants/${TENANT}/fiscal-years`)
      return json({
        tenant_id: TENANT,
        fiscal_years: [FY_2026],
        open_fiscal_year: FY_2026,
      })
    if (pathname === `/tenants/${TENANT}/reports/balance-sheet`)
      return json({
        tenant_id: TENANT, as_of: "2026-12-31", fiscal_year: FY_2026,
        comparative: null,
        actif: {
          lines: [
            {
              ref: "BZ", label: "TOTAL GÉNÉRAL", kind: "SUBTOTAL",
              gross_xof: "568000", depreciation_xof: "0",
              net_xof: "568000", net_n1_xof: null, accounts: [],
              note: null,
            },
          ],
        },
        passif: {
          lines: [
            {
              ref: "DZ", label: "TOTAL GÉNÉRAL", kind: "SUBTOTAL",
              gross_xof: null, depreciation_xof: null,
              net_xof: "568000", net_n1_xof: null, accounts: [],
              note: null,
            },
          ],
        },
        result: { net_xof: "10000", profit_account: "131", loss_account: "139" },
        unmapped: {
          actif: { amount_xof: "0", accounts: [] },
          passif: { amount_xof: "0", accounts: [] },
        },
        totals: {
          actif_xof: "568000", passif_xof: "568000",
          gap_xof: "0", balanced: true,
        },
        controls: [],
        disclaimer:
          "Bilan calculé — structure à valider par l'expert-comptable.",
        model: {
          framework: "SYSCOHADA révisé (AUDCIF 2017), système normal",
          source: "Journal officiel de l'OHADA", verified: false,
          validation: "expert-comptable",
        },
      })
    if (pathname === `/tenants/${TENANT}/copilot/query`) {
      queryBody = route.request().postDataJSON()
      return json({
        query_id: "q-1",
        answer: {
          answer_markdown:
            "Le bilan est équilibré ; le total général est dans les figures, sourcé par la balance.",
          figures: [
            {
              label: "Total général du bilan",
              value_xof: "568000",
              source_id: "src-1",
            },
          ],
          citations: [
            {
              source_id: "src-1",
              label: "Balance générale",
              reader: "balance",
              route: "/etats",
            },
          ],
          unverified_citations: false,
          unverified_figures: false,
        },
        refusal: null,
        sources: [
          {
            source_id: "src-1",
            reader: "balance",
            params: { from: "2026-01-01", to: "2026-12-31" },
            row_count: 4,
            truncated: false,
            route: "/etats",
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

async function askFromBilan(page: Page) {
  await page.goto(`${FRONTEND}/etats/bilan`)
  await expect(page.getByRole("heading", { name: "Bilan" })).toBeVisible()
  const button = page.getByRole("button", { name: "Copilot", exact: true })
  await expect(button).toBeEnabled()
  await page.keyboard.press("Control+k")
  const field = page.getByLabel("Question au Copilot")
  await expect(field).toBeVisible()
  await expect(page.getByText(/partent chez Gemini/)).toBeVisible()
  await field.fill("Le bilan est-il équilibré ?")
  await page.getByRole("button", { name: "Demander" }).click()
  await expect(page.getByText(/Le bilan est équilibré/)).toBeVisible()
  await expect(page.getByRole("dialog").getByText(/568.000 XOF/)).toBeVisible()
  await expect(page.getByText("1 / 100 questions aujourd'hui")).toBeVisible()
  expect(queryBody).toMatchObject({
    question: "Le bilan est-il équilibré ?",
    context: { route: "/etats/bilan" },
  })
}

test("Copilot 1440 px : question sourcée depuis le bilan, pastille, capture", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1440, height: 1000 })
  await mockApi(page)
  await askFromBilan(page)
  await page.screenshot({
    path: path.resolve(
      import.meta.dirname,
      "../../docs/copilot/copilot-1440.png",
    ),
  })
  await page
    .getByRole("button", { name: "Balance générale", exact: true })
    .click()
  await expect(page).toHaveURL(`${FRONTEND}/etats`)
})

test("Copilot 390 px : tiroir plein écran, aucun débordement, capture", async ({
  page,
}) => {
  await page.setViewportSize({ width: 390, height: 844 })
  await mockApi(page)
  await askFromBilan(page)
  const docWidth = await page.evaluate(
    () => document.documentElement.scrollWidth,
  )
  expect(docWidth).toBeLessThanOrEqual(390)
  await page.screenshot({
    path: path.resolve(
      import.meta.dirname,
      "../../docs/copilot/copilot-390.png",
    ),
  })
  await page.keyboard.press("Escape")
  await expect(page.getByLabel("Question au Copilot")).toBeHidden()
})
