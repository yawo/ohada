// Navigateur #203 : ouverture d'un exercice fictif, import
// d'à-nouveaux déséquilibré (écart exact) puis équilibré à
// 12 chiffres, brouillon, comptabilisation, captures desktop
// 1440 + mobile 390 dans docs/exercice/, aucun débordement
// horizontal. API mockée au contrat (réponses du test backend
// fiscal_year_opening_full_cycle), interface réelle (Vite dev) ;
// le refus d'écriture hors exercice est rejoué au contrat mocké,
// sa preuve réelle est le test backend. Rejeu :
// npx playwright test tests/fiscal-year-203.spec.ts
import { spawn, type ChildProcess } from "node:child_process"
import { mkdirSync } from "node:fs"
import { createServer } from "node:net"
import path from "node:path"
import { expect, test, type Page } from "@playwright/test"

const API = "http://127.0.0.1:3000"
const TENANT = "tenant-b"
const FY_ID = "fy-2026-fictif"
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
  mkdirSync(path.resolve(import.meta.dirname, "../../docs/exercice"), {
    recursive: true,
  })
})

test.afterAll(() => {
  if (vite?.pid) process.kill(-vite.pid, "SIGTERM")
})

type State = {
  declared: boolean
  opening: { status: "DRAFT" | "POSTED" } | null
}

function fiscalYear(state: State) {
  return {
    id: FY_ID,
    label: "Exercice 2026",
    start_date: "2026-01-01",
    end_date: "2026-12-31",
    status: "OPEN",
    opening_present: state.opening?.status === "POSTED",
    opening_entry: state.opening
      ? {
          id: "entry-an-fictive",
          status: state.opening.status,
          entry_date: "2026-01-01",
          journal_code: "AN",
          total_xof: "123456789012",
        }
      : null,
    closed_at: null,
    closed_by: null,
    closed_note: null,
    reopened_at: null,
    reopened_by: null,
    reopen_note: null,
    created_at: "2026-01-01T09:00:00Z",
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
        actor: "settings-b",
        scopes: ["read", "settings", "hitl"],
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
    if (pathname === `/tenants/${TENANT}/fiscal-years` && method === "GET")
      return json({
        tenant_id: TENANT,
        fiscal_years: state.declared ? [fiscalYear(state)] : [],
        open_fiscal_year: state.declared ? fiscalYear(state) : null,
      })
    if (pathname === `/tenants/${TENANT}/fiscal-years` && method === "POST") {
      state.declared = true
      return json({ tenant_id: TENANT, fiscal_year: fiscalYear(state) }, 201)
    }
    if (pathname === `/tenants/${TENANT}/fiscal-years/${FY_ID}/controls`)
      return json({
        tenant_id: TENANT,
        fiscal_year: fiscalYear(state),
        can_close: false,
        controls: [
          { code: "OPEN_MONTHS", severity: "BLOCKING", count: 12, screen: "cloture", items: ["2026-01", "2026-02"], requires_acknowledgement: false },
          { code: "NO_OPENING_ENTRY", severity: "WARNING", count: state.opening?.status === "POSTED" ? 0 : 1, screen: "exercice", items: [], requires_acknowledgement: true },
          { code: "UNPOSTED_ENTRIES", severity: "WARNING", count: 1, screen: "ledger", items: ["entry-tenant-b"], requires_acknowledgement: false },
          { code: "UNMATCHED_STATEMENT_LINES", severity: "WARNING", count: 2, screen: "reconciliation", items: ["sl-1-tenant-b"], requires_acknowledgement: false },
        ],
      })
    if (pathname.endsWith("/opening/preview")) {
      const csv = JSON.parse(route.request().postData() ?? "{}").csv as string
      const unbalanced = csv.includes("123456789013")
      return json({
        tenant_id: TENANT,
        fiscal_year: fiscalYear(state),
        existing_opening_entry: null,
        valid: !unbalanced,
        balanced: !unbalanced,
        lines: [
          { line: 2, account_code: "521", account_label: "Banques", label: "Banque", debit_xof: unbalanced ? "123456789013" : "123456789012", credit_xof: "0" },
          { line: 3, account_code: "401", account_label: "Fournisseurs", label: "Fournisseurs", debit_xof: "0", credit_xof: "123456789012" },
        ],
        errors: [],
        total_debit_xof: unbalanced ? "123456789013" : "123456789012",
        total_credit_xof: "123456789012",
        gap_xof: unbalanced ? "1" : "0",
        gap_abs_xof: unbalanced ? "1" : "0",
      })
    }
    if (pathname.endsWith("/opening") && method === "POST") {
      state.opening = { status: "DRAFT" }
      return json(
        {
          tenant_id: TENANT,
          fiscal_year_id: FY_ID,
          entry_id: "entry-an-fictive",
          status: "DRAFT",
          journal_code: "AN",
          entry_date: "2026-01-01",
          total_debit_xof: "123456789012",
          total_credit_xof: "123456789012",
          line_count: 2,
        },
        201,
      )
    }
    if (pathname.endsWith("/opening/post")) {
      state.opening = { status: "POSTED" }
      return json({
        tenant_id: TENANT,
        fiscal_year_id: FY_ID,
        entry_id: "entry-an-fictive",
        status: "POSTED",
        journal_code: "AN",
        entry_date: "2026-01-01",
        total_xof: "123456789012",
      })
    }
    if (pathname === `/tenants/${TENANT}/journal-entries` && method === "POST")
      return json(
        {
          error:
            "entry_outside_fiscal_year: écriture datée du 2025-12-31 hors de l'exercice ouvert Exercice 2026 (2026-01-01 au 2026-12-31)",
          code: "entry_outside_fiscal_year",
          entry_date: "2025-12-31",
          fiscal_year: {
            id: FY_ID,
            label: "Exercice 2026",
            start_date: "2026-01-01",
            end_date: "2026-12-31",
            status: "OPEN",
          },
        },
        409,
      )
    return json({ error: "not found" }, 404)
  })
}

async function assertNoOverflow(page: Page, width: number) {
  const docWidth = await page.evaluate(
    () => document.documentElement.scrollWidth,
  )
  expect(docWidth).toBeLessThanOrEqual(width)
}

test("Exercice fictif 1440 px : ouverture, import, comptabilisation, capture", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1440, height: 1000 })
  const state: State = { declared: false, opening: null }
  await mockApi(page, state)
  await page.goto(`${FRONTEND}/exercice`)
  await expect(
    page.getByRole("heading", { name: "Exercice", exact: true }),
  ).toBeVisible()
  await expect(
    page.getByText("Aucun exercice déclaré pour ce dossier."),
  ).toBeVisible()
  await page.getByRole("button", { name: "Ouvrir l'exercice" }).click()
  await expect(page.getByText(/Mois encore ouverts/)).toBeVisible()
  await expect(
    page.getByRole("button", { name: "Clôturer l'exercice" }),
  ).toBeDisabled()
  // Écriture hors exercice refusée (contrat mocké, preuve backend).
  const refusal = await page.evaluate(async (api) => {
    const response = await fetch(`${api}/tenants/tenant-b/journal-entries`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ entry_date: "2025-12-31" }),
    })
    return { status: response.status, body: await response.json() }
  }, API)
  expect(refusal.status).toBe(409)
  expect(refusal.body.code).toBe("entry_outside_fiscal_year")
  // Import déséquilibré : écart exact affiché, création désactivée.
  const textarea = page.getByLabel(/Ou collez le CSV/)
  await textarea.fill(
    "compte;libelle;debit;credit\n521;Banque;123456789013;\n401;Fournisseurs;;123456789012",
  )
  await page.getByRole("button", { name: "Aperçu de l'import" }).click()
  await expect(page.getByText(/écart exact de/)).toBeVisible()
  await expect(
    page.getByRole("button", { name: "Créer le brouillon d'à-nouveaux" }),
  ).toBeDisabled()
  // Équilibré à 12 chiffres : brouillon puis comptabilisation.
  await textarea.fill(
    "compte;libelle;debit;credit\n521;Banque;123456789012;\n401;Fournisseurs;;123456789012",
  )
  await page.getByRole("button", { name: "Aperçu de l'import" }).click()
  await expect(page.getByText(/Aperçu équilibré/)).toBeVisible()
  await page
    .getByRole("button", { name: "Créer le brouillon d'à-nouveaux" })
    .click()
  await expect(page.getByText(/en brouillon, pas encore comptabilisés/)).toBeVisible()
  await page
    .getByRole("button", { name: "Comptabiliser les à-nouveaux" })
    .click()
  await expect(page.getByText(/À-nouveaux comptabilisés/)).toBeVisible()
  await assertNoOverflow(page, 1440)
  await page.screenshot({
    path: path.resolve(import.meta.dirname, "../../docs/exercice/exercice-1440.png"),
    fullPage: true,
  })
})

test("Exercice fictif mobile 390 px : écart exact lisible, capture", async ({
  page,
}) => {
  await page.setViewportSize({ width: 390, height: 844 })
  const state: State = { declared: true, opening: null }
  await mockApi(page, state)
  await page.goto(`${FRONTEND}/exercice`)
  await expect(page.getByText(/À-nouveaux — Exercice 2026/)).toBeVisible()
  await page
    .getByLabel(/Ou collez le CSV/)
    .fill(
      "compte;libelle;debit;credit\n521;Banque;123456789013;\n401;Fournisseurs;;123456789012",
    )
  await page.getByRole("button", { name: "Aperçu de l'import" }).click()
  await expect(page.getByText(/écart exact de/)).toBeVisible()
  await assertNoOverflow(page, 390)
  await page.screenshot({
    path: path.resolve(import.meta.dirname, "../../docs/exercice/exercice-390.png"),
    fullPage: true,
  })
})
