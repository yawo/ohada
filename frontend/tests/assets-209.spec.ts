// Navigateur #209 : déclaration d'une immobilisation fictive,
// dotation du mois (aperçu, brouillon, comptabilisation),
// cession avec VNC/résultat avant le geste, captures desktop
// 1440 + mobile 390 dans docs/immobilisations/, aucun
// débordement horizontal. API mockée au contrat (réponses du
// test backend assets_depreciation_disposal_full_cycle),
// interface réelle (Vite dev). Rejeu :
// npx playwright test tests/assets-209.spec.ts
import { spawn, type ChildProcess } from "node:child_process"
import { mkdirSync } from "node:fs"
import { createServer } from "node:net"
import path from "node:path"
import { expect, test, type Page } from "@playwright/test"

const API = "http://127.0.0.1:3000"
const TENANT = "tenant-b"
const ASSET_ID = "asset-machine-fictive"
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
  mkdirSync(path.resolve(import.meta.dirname, "../../docs/immobilisations"), {
    recursive: true,
  })
})

test.afterAll(() => {
  if (vite?.pid) process.kill(-vite.pid, "SIGTERM")
})

type State = {
  declared: boolean
  monthStatus: "PREVIEW" | "DRAFT" | "POSTED"
  disposed: "none" | "draft" | "posted"
}

function asset(state: State) {
  return {
    id: ASSET_ID,
    label: "Machine fictive",
    category: "Matériel",
    asset_account_code: "241",
    asset_account_label: "Matériel industriel",
    depreciation_account_code: "284",
    depreciation_account_label: "Amortissements du matériel",
    service_start_date: "2026-01-15",
    gross_xof: "1200000",
    residual_xof: "0",
    base_xof: "1200000",
    duration_months: 12,
    document_id: null,
    status: state.disposed === "posted" ? "DISPOSED" : "IN_SERVICE",
    disposed_on: state.disposed === "none" ? null : "2026-04-16",
    disposal_price_xof: state.disposed === "none" ? null : "900000",
    disposal_settlement_account_code:
      state.disposed === "none" ? null : "521",
    disposal_entry_id:
      state.disposed === "none" ? null : "entry-cession-fictive",
    disposal_entry_status:
      state.disposed === "none"
        ? null
        : state.disposed === "draft"
          ? "DRAFT"
          : "POSTED",
    disposal_accumulated_xof: state.disposed === "none" ? null : "304839",
    disposal_net_book_value_xof: state.disposed === "none" ? null : "895161",
    disposal_result_xof: state.disposed === "none" ? null : "4839",
    accumulated_depreciation_xof:
      state.monthStatus === "POSTED" ? "54839" : "0",
    net_book_value_xof:
      state.disposed === "posted"
        ? "0"
        : state.monthStatus === "POSTED"
          ? "1145161"
          : "1200000",
    created_at: "2026-01-15T09:00:00Z",
    updated_at: "2026-01-15T09:00:00Z",
    created_by: "hitl-b",
  }
}

async function mockApi(page: Page, state: State) {
  await page.addInitScript((api) => {
    localStorage.setItem(
      "ohada.apiConfig",
      JSON.stringify({ token: "ohada_test", baseUrl: api }),
    )
  }, API)
  await page.route(`${API}/**`, async (route) => {
    const pathname = new URL(route.request().url()).pathname
    const method = route.request().method()
    const json = (body: unknown, status = 200) =>
      route.fulfill({
        status,
        contentType: "application/json",
        body: JSON.stringify(body),
      })
    if (pathname === "/me")
      return json({
        tenant_id: TENANT,
        actor: "hitl-b",
        scopes: ["read", "hitl"],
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
    if (pathname === `/tenants/${TENANT}/assets` && method === "GET")
      return json({
        tenant_id: TENANT,
        assets: state.declared ? [asset(state)] : [],
        total_count: state.declared ? 1 : 0,
        next_cursor: null,
        totals: {
          in_service_count:
            state.declared && state.disposed !== "posted" ? 1 : 0,
          gross_xof:
            state.declared && state.disposed !== "posted" ? "1200000" : "0",
          accumulated_depreciation_xof:
            state.monthStatus === "POSTED" && state.disposed !== "posted"
              ? "54839"
              : "0",
          net_book_value_xof:
            state.declared && state.disposed !== "posted"
              ? state.monthStatus === "POSTED"
                ? "1145161"
                : "1200000"
              : "0",
        },
      })
    if (pathname === `/tenants/${TENANT}/assets` && method === "POST") {
      state.declared = true
      return json({ tenant_id: TENANT, asset: asset(state) }, 201)
    }
    if (pathname === `/tenants/${TENANT}/assets/controls`)
      return json({
        tenant_id: TENANT,
        controls: state.declared
          ? [
              {
                code: "ASSET_REGISTER_LEDGER_GAP",
                severity: "WARNING",
                account_code: "241",
                register_gross_xof: "1200000",
                ledger_balance_xof: "0",
                gap_xof: "1200000",
                screen: "immobilisations",
                message:
                  "Écart registre / grand livre sur le compte 241 : registre 1200000 XOF, grand livre 0 XOF",
              },
            ]
          : [],
      })
    if (pathname === `/tenants/${TENANT}/assets/${ASSET_ID}`)
      return json({
        tenant_id: TENANT,
        asset: asset(state),
        schedule: [
          {
            period: "2026-01",
            entry_date: "2026-01-31",
            days_in_service: 17,
            days_in_month: 31,
            amount_xof: "54839",
            cumulative_xof: "54839",
            net_book_value_xof: "1145161",
            generation_status:
              state.monthStatus === "PREVIEW" ? "NOT_GENERATED" : state.monthStatus,
            entry_id:
              state.monthStatus === "PREVIEW" ? null : "entry-dotation-fictive",
            generated_amount_xof:
              state.monthStatus === "PREVIEW" ? null : "54839",
          },
          {
            period: "2026-02",
            entry_date: "2026-02-28",
            days_in_service: 28,
            days_in_month: 28,
            amount_xof: "100000",
            cumulative_xof: "154839",
            net_book_value_xof: "1045161",
            generation_status: "NOT_GENERATED",
            entry_id: null,
            generated_amount_xof: null,
          },
        ],
      })
    const month = () => ({
      tenant_id: TENANT,
      period: "2026-01",
      entry_date: "2026-01-31",
      status: state.monthStatus,
      entry_id:
        state.monthStatus === "PREVIEW" ? null : "entry-dotation-fictive",
      journal_code: state.monthStatus === "PREVIEW" ? null : "OD",
      reversed_entry_id: null,
      total_xof: state.declared ? "54839" : "0",
      lines: state.declared
        ? [
            {
              asset_id: ASSET_ID,
              label: "Machine fictive",
              asset_account_code: "241",
              depreciation_account_code: "284",
              amount_xof: "54839",
              cumulative_before_xof: "0",
              cumulative_after_xof: "54839",
              net_book_value_after_xof: "1145161",
            },
          ]
        : [],
      excluded: [],
      by_depreciation_account: state.declared
        ? [{ account_code: "284", total_xof: "54839" }]
        : [],
    })
    if (pathname === `/tenants/${TENANT}/depreciations/2026-01`) {
      if (method === "GET") return json(month())
      state.monthStatus = "DRAFT"
      return json(month(), 201)
    }
    if (pathname === `/tenants/${TENANT}/depreciations/2026-01/post`) {
      state.monthStatus = "POSTED"
      return json(month())
    }
    if (pathname === `/tenants/${TENANT}/assets/${ASSET_ID}/disposal`) {
      state.disposed = "draft"
      return json(
        {
          tenant_id: TENANT,
          asset: asset(state),
          entry_id: "entry-cession-fictive",
          entry_status: "DRAFT",
          journal_code: "OD",
          entry_date: "2026-04-16",
          lines: [],
        },
        201,
      )
    }
    if (pathname === `/tenants/${TENANT}/assets/${ASSET_ID}/disposal/post`) {
      state.disposed = "posted"
      return json({
        tenant_id: TENANT,
        asset: asset(state),
        entry_id: "entry-cession-fictive",
        entry_status: "POSTED",
        lines: [],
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

test("Immobilisations fictives 1440 px : déclaration, dotation, cession, capture", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1440, height: 1000 })
  const state: State = { declared: false, monthStatus: "PREVIEW", disposed: "none" }
  await mockApi(page, state)
  await page.goto(`${FRONTEND}/immobilisations`)
  await expect(
    page.getByRole("heading", { name: "Immobilisations", exact: true }),
  ).toBeVisible()
  await expect(
    page.getByText("Aucune immobilisation déclarée pour ce dossier."),
  ).toBeVisible()
  // Déclaration unitaire.
  await page.getByLabel("Libellé", { exact: true }).fill("Machine fictive")
  await page.getByLabel(/Catégorie \(libre\)/).fill("Matériel")
  await page.getByLabel("Mise en service", { exact: false }).last().fill("15/01/2026")
  await page.getByLabel(/Compte d'immobilisation \(2xx\)/).fill("241")
  await page.getByLabel(/Compte d'amortissement/).fill("284")
  await page.getByLabel(/Valeur brute/).fill("1200000")
  await page.getByLabel(/Durée \(mois\)/).fill("12")
  await page.getByRole("button", { name: "Déclarer" }).click()
  await expect(page.getByText(/Écart registre \/ grand livre/)).toBeVisible()
  await expect(page.getByText("Fiche immobilisation")).toBeVisible()
  await expect(page.getByText("17/31")).toBeVisible()
  // Dotation de janvier : aperçu, brouillon, comptabilisation.
  await page.getByLabel(/Mois \(AAAA-MM\)/).fill("2026-01")
  await expect(page.getByText(/Aperçu \(rien n'est écrit\)/)).toBeVisible()
  await page.getByRole("button", { name: "Générer le brouillon" }).click()
  await expect(page.getByText(/Brouillon OD du 31\/01\/2026/)).toBeVisible()
  await page
    .getByRole("button", { name: "Comptabiliser la dotation" })
    .click()
  await expect(page.getByText(/Comptabilisée le 31\/01\/2026/)).toBeVisible()
  // Cession : VNC et résultat avant le geste.
  await page.getByLabel(/Date de cession/).fill("16/04/2026")
  await page.getByLabel(/Prix de cession/).fill("900000")
  await page.getByLabel(/Compte de règlement/).fill("521")
  await expect(page.getByText("895 161 XOF", { exact: true })).toBeVisible()
  await expect(page.getByText("4 839 XOF", { exact: true })).toBeVisible()
  await page
    .getByRole("button", { name: "Créer le brouillon de cession" })
    .click()
  await expect(page.getByText(/Cession en brouillon/)).toBeVisible()
  await page
    .getByRole("button", { name: "Comptabiliser la cession" })
    .click()
  await expect(page.getByText(/Cession comptabilisée/)).toBeVisible()
  await assertNoOverflow(page, 1440)
  await page.screenshot({
    path: path.resolve(
      import.meta.dirname,
      "../../docs/immobilisations/immobilisations-1440.png",
    ),
    fullPage: true,
  })
})

test("Immobilisations fictives mobile 390 px : registre et fiche lisibles, capture", async ({
  page,
}) => {
  await page.setViewportSize({ width: 390, height: 844 })
  const state: State = { declared: true, monthStatus: "POSTED", disposed: "none" }
  await mockApi(page, state)
  await page.goto(`${FRONTEND}/immobilisations`)
  await expect(page.getByText("Parc en service")).toBeVisible()
  await page.getByLabel(/Mois \(AAAA-MM\)/).fill("2026-01")
  await expect(page.getByText(/Comptabilisée le 31\/01\/2026/)).toBeVisible()
  await page.getByRole("button", { name: "Machine fictive" }).click()
  await expect(page.getByText("Fiche immobilisation")).toBeVisible()
  await expect(page.getByText("2026-01")).toBeVisible()
  await assertNoOverflow(page, 390)
  await page.screenshot({
    path: path.resolve(
      import.meta.dirname,
      "../../docs/immobilisations/immobilisations-390.png",
    ),
    fullPage: true,
  })
})
