// Navigateur #202 : fiche tiers enrichie (solde, relevé,
// postes ouverts, suggestion pré-sélectionnée, lettrage partiel)
// et balance âgée États (clients/fournisseurs, CSV serveur,
// drill-down), API mockée au contrat, données fictives.
// Captures 1440/390 dans docs/lettrage/, débordement vérifié
// aussi à 320 px. Rejeu : npx playwright test tests/lettrage-202.spec.ts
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
  mkdirSync(path.resolve(import.meta.dirname, "../../docs/lettrage"), {
    recursive: true,
  })
})

test.afterAll(() => {
  if (vite?.pid) process.kill(-vite.pid, "SIGTERM")
})

const PARTIES = [
  {
    id: "tp-client", kind: "CUSTOMER", name: "Client Fictif Lomé",
    tax_id: "NIF-CLIENT-202", is_resident: true,
    withholding_subject: false, attestation_ref: null,
    attestation_expiry: null,
  },
  {
    id: "tp-fournisseur", kind: "SUPPLIER", name: "Fournisseur Fictif",
    tax_id: null, is_resident: true, withholding_subject: true,
    attestation_ref: null, attestation_expiry: null,
  },
]

async function mockApi(page: Page) {
  const posts: Array<Record<string, unknown>> = []
  await page.addInitScript((api) => {
    localStorage.setItem(
      "ohada.apiConfig",
      JSON.stringify({ token: "ohada_test", baseUrl: api }),
    )
  }, API)
  await page.route(`${API}/**`, async (route) => {
    const url = new URL(route.request().url())
    const pathname = url.pathname
    const method = route.request().method()
    const json = (body: unknown, status = 200) =>
      route.fulfill({
        status,
        contentType: "application/json",
        body: JSON.stringify(body),
      })
    if (pathname === "/me")
      return json({ tenant_id: TENANT, actor: "cabinet", scopes: ["read", "hitl"] })
    if (pathname === `/tenants/${TENANT}/settings`)
      return json({
        tenant_id: TENANT, country_code: "TG",
        country_pack_id: "tg-2026-v2-1", accounting_regime: "NORMAL",
        country_pack_effective_from: "2026-01-01",
        expert_confirmation_status: "CONFIRMED",
        hitl_amount_threshold_xof: "1000000",
        hitl_confidence_threshold_bp: 8500,
        reconciliation_date_window_days: 3,
      })
    if (pathname === `/tenants/${TENANT}/third-parties`)
      return json({ third_parties: PARTIES, limit: 200, total: 2 })
    if (pathname === `/tenants/${TENANT}/third-parties/tp-client/open-items`)
      return json({
        third_party: PARTIES[0],
        items: [
          {
            line_id: "line-inv-1", entry_id: "e1", entry_date: "2026-10-16",
            due_date: "2026-11-15", age_basis_date: "2026-11-15", age_days: 43,
            direction: "INVOICE", account_code: "411",
            label: "Facture client fictive", reference: "FACT-2026-001",
            debit_xof: "118000", credit_xof: "0", amount_xof: "118000",
            allocated_xof: "18000",
            remaining_xof: posts.length ? "60000" : "100000",
            missing_due_date: false,
          },
          {
            line_id: "line-inv-2", entry_id: "e2", entry_date: "2026-12-01",
            due_date: null, age_basis_date: "2026-12-01", age_days: 27,
            direction: "INVOICE", account_code: "411",
            label: "Facture sans échéance", reference: "FACT-2026-002",
            debit_xof: "59000", credit_xof: "0", amount_xof: "59000",
            allocated_xof: "0", remaining_xof: "59000",
            missing_due_date: true,
          },
          {
            line_id: "line-set-1", entry_id: "e3", entry_date: "2026-12-10",
            due_date: null, age_basis_date: "2026-12-10", age_days: 18,
            direction: "PAYMENT", account_code: "411",
            label: "Règlement Wave fictif", reference: "REG-2026-001",
            debit_xof: "0", credit_xof: "100000", amount_xof: "100000",
            allocated_xof: posts.length ? "40000" : "0",
            remaining_xof: posts.length ? "60000" : "100000",
            missing_due_date: false,
          },
          {
            line_id: "line-set-2", entry_id: "e4", entry_date: "2026-12-18",
            due_date: null, age_basis_date: "2026-12-18", age_days: 10,
            direction: "PAYMENT", account_code: "411", label: "Acompte fictif",
            reference: "REG-2026-002", debit_xof: "0", credit_xof: "30000",
            amount_xof: "30000", allocated_xof: "0", remaining_xof: "30000",
            missing_due_date: false,
          },
        ],
        totals: {
          invoice_remaining_xof: "159000",
          payment_remaining_xof: "130000",
        },
      })
    if (pathname.endsWith("/statement"))
      return json({
        third_party: PARTIES[0], from: "2026-01-01", to: "2026-12-28",
        opening_balance_xof: "0", closing_balance_xof: "29000",
        lines: [
          {
            line_id: "line-inv-1", entry_id: "e1", entry_date: "2026-10-16",
            due_date: "2026-11-15", label: "Facture client fictive",
            account_code: "411", debit_xof: "118000", credit_xof: "0",
            running_balance_xof: "118000", remaining_xof: "100000",
            direction: "INVOICE",
          },
          {
            line_id: "line-set-0", entry_id: "e0", entry_date: "2026-11-02",
            due_date: null, label: "Règlement partiel fictif",
            account_code: "411", debit_xof: "0", credit_xof: "18000",
            running_balance_xof: "100000", remaining_xof: "0",
            direction: "PAYMENT",
          },
          {
            line_id: "line-inv-2", entry_id: "e2", entry_date: "2026-12-01",
            due_date: null, label: "Facture sans échéance",
            account_code: "411", debit_xof: "59000", credit_xof: "0",
            running_balance_xof: "159000", remaining_xof: "59000",
            direction: "INVOICE",
          },
          {
            line_id: "line-set-1", entry_id: "e3", entry_date: "2026-12-10",
            due_date: null, label: "Règlement Wave fictif",
            account_code: "411", debit_xof: "0", credit_xof: "100000",
            running_balance_xof: "59000", remaining_xof: "100000",
            direction: "PAYMENT",
          },
          {
            line_id: "line-set-2", entry_id: "e4", entry_date: "2026-12-18",
            due_date: null, label: "Acompte fictif", account_code: "411",
            debit_xof: "0", credit_xof: "30000",
            running_balance_xof: "29000", remaining_xof: "30000",
            direction: "PAYMENT",
          },
        ],
        allocations: [
          {
            id: "alloc-1", debit_line_id: "line-inv-1",
            credit_line_id: "line-set-0", amount_xof: "18000",
            source: "MANUAL", created_at: "2026-11-02T09:00:00Z",
            created_by: "cabinet", released_at: null, released_by: null,
            release_note: null,
          },
        ],
      })
    if (pathname === `/tenants/${TENANT}/lettrage/suggestions`)
      return json({
        suggestions: posts.length
          ? []
          : [{
              debit_line_id: "line-inv-1", credit_line_id: "line-set-1",
              invoice_line_id: "line-inv-1", payment_line_id: "line-set-1",
              third_party_id: "tp-client",
              third_party_name: "Client Fictif Lomé", account_code: "411",
              amount_xof: "100000", rule: "EXACT_AMOUNT_AND_REFERENCE",
              score: 95, invoice_entry_date: "2026-10-16", due_date: "2026-11-15",
              payment_entry_date: "2026-12-10",
              invoice_remaining_xof: "100000",
              payment_remaining_xof: "100000",
              reference: "FACT-2026-001",
            }],
      })
    if (
      pathname === `/tenants/${TENANT}/lettrage/allocations` &&
      method === "POST"
    ) {
      const body = route.request().postDataJSON()
      posts.push(body)
      return json(
        {
          id: "alloc-2", debit_line_id: body.debit_line_id,
          credit_line_id: body.credit_line_id, amount_xof: body.amount_xof,
          source: body.source, created_at: "2026-12-28T10:00:00Z",
          created_by: "cabinet", released_at: null, released_by: null,
          release_note: null,
        },
        201,
      )
    }
    if (pathname === `/tenants/${TENANT}/reports/aged-balance`) {
      const kind = url.searchParams.get("kind") ?? "CUSTOMER"
      const asOf = url.searchParams.get("as_of") ?? "2026-12-28"
      const buckets = (notDue: string, d30: string, d60: string, d90: string, over: string) => ({
        not_due_xof: notDue, days_1_30_xof: d30, days_31_60_xof: d60,
        days_61_90_xof: d90, over_90_xof: over,
      })
      if (kind === "SUPPLIER")
        return json({
          as_of: asOf, kind,
          rows: [{
            third_party_id: "tp-fournisseur",
            third_party_name: "Fournisseur Fictif", third_party_kind: kind,
            account_code: "401", buckets: buckets("0", "236000", "0", "0", "0"),
            open_invoice_xof: "236000",
            missing_due_date_count: 0, missing_due_date_xof: "0",
          }],
          totals: {
            buckets: buckets("0", "236000", "0", "0", "0"),
            open_invoice_xof: "236000", unallocated_payment_xof: "100000",
          },
          without_third_party: {
            rows: [],
            totals: {
              buckets: buckets("0", "0", "0", "0", "0"),
              open_invoice_xof: "0", unallocated_payment_xof: "0",
            },
          },
        })
      return json({
        as_of: asOf, kind,
        rows: [
          {
            third_party_id: "tp-client",
            third_party_name: "Client Fictif Lomé", third_party_kind: kind,
            account_code: "411", buckets: buckets("0", "0", "100000", "59000", "0"),
            open_invoice_xof: "159000",
            missing_due_date_count: 1, missing_due_date_xof: "59000",
          },
          {
            third_party_id: "tp-client-2",
            third_party_name: "Ancien Client Fictif", third_party_kind: kind,
            account_code: "411", buckets: buckets("0", "0", "0", "0", "45000"),
            open_invoice_xof: "45000",
            missing_due_date_count: 0, missing_due_date_xof: "0",
          },
        ],
        totals: {
          buckets: buckets("0", "0", "100000", "59000", "45000"),
          open_invoice_xof: "204000", unallocated_payment_xof: "130000",
        },
        without_third_party: {
          rows: [{
            third_party_id: null, third_party_name: null, third_party_kind: null,
            account_code: "411", buckets: buckets("0", "0", "0", "0", "12000"),
            open_invoice_xof: "12000",
            missing_due_date_count: 1, missing_due_date_xof: "12000",
          }],
          totals: {
            buckets: buckets("0", "0", "0", "0", "12000"),
            open_invoice_xof: "12000", unallocated_payment_xof: "0",
          },
        },
      })
    }
    if (pathname === `/tenants/${TENANT}/reports/aged-balance.csv`)
      return route.fulfill({
        status: 200,
        contentType: "text/csv",
        body: "tiers;total\nClient Fictif Lomé;159000\n",
      })
    return json({ error: "not found" }, 404)
  })
  return posts
}

async function assertNoOverflow(page: Page, width: number) {
  const docWidth = await page.evaluate(
    () => document.documentElement.scrollWidth,
  )
  expect(docWidth).toBeLessThanOrEqual(width + 1)
}

for (const width of [1440, 390, 320]) {
  test(`fiche tiers + balance âgée fictifs ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: width === 1440 ? 1100 : 900 })
    const posts = await mockApi(page)

    // Fiche tiers : suggestion pré-sélectionnée, lettrage partiel.
    await page.goto(`${FRONTEND}/tiers`)
    await page
      .getByRole("button", { name: /Client Fictif Lomé/ })
      .first()
      .click()
    await expect(
      page.getByRole("heading", { name: "Compte du tiers : Client Fictif Lomé" }),
    ).toBeVisible()
    await expect(page.getByText(/pré-sélectionnée/)).toBeVisible()
    await expect(page.getByText("Échéance manquante").first()).toBeVisible()
    const amount = page.getByLabel("Montant à lettrer (XOF, partiel admis)")
    await expect(amount).toHaveValue("100000")
    await assertNoOverflow(page, width)
    if (width !== 320) {
      await page.screenshot({
        path: path.resolve(
          import.meta.dirname,
          `../../docs/lettrage/fiche-tiers-${width}.png`,
        ),
        fullPage: true,
      })
    }
    await amount.fill("40000")
    await page.getByRole("button", { name: "Lettrer", exact: true }).click()
    await expect(page.getByRole("status").filter({ hasText: "enregistré" })).toBeVisible()
    expect(posts).toEqual([
      {
        debit_line_id: "line-inv-1",
        credit_line_id: "line-set-1",
        amount_xof: "40000",
        source: "AUTO",
      },
    ])

    // Balance âgée : clients, CSV serveur, fournisseurs, drill-down.
    await page.getByRole("link", { name: "États", exact: true }).click()
    await page.getByRole("tab", { name: "Balance âgée" }).click()
    await expect(page.getByText(/Postes ouverts clients arrêtés au/)).toBeVisible()
    // Deux totaux comme le CSV : tiers (204 000, tranches incluses)
    // et sans tiers (12 000), jamais un « Total général » partiel.
    await expect(page.locator("text=Total tiers >> visible=true").first()).toBeVisible()
    await expect(page.locator("text=/204.000/ >> visible=true").first()).toBeVisible()
    await expect(page.locator("text=Total sans tiers >> visible=true").first()).toBeVisible()
    await expect(page.locator("text=/12.000/ >> visible=true").first()).toBeVisible()
    await expect(page.locator("text=/216.000/ >> visible=true")).toHaveCount(0)
    await expect(page.locator("text=Sans tiers rattaché >> visible=true").first()).toBeVisible()
    await assertNoOverflow(page, width)
    if (width !== 320) {
      await page.screenshot({
        path: path.resolve(
          import.meta.dirname,
          `../../docs/lettrage/balance-agee-${width}.png`,
        ),
        fullPage: true,
      })
    }
    const downloadPromise = page.waitForEvent("download")
    await page.getByRole("button", { name: "Exporter en CSV" }).click()
    const download = await downloadPromise
    expect(download.suggestedFilename()).toMatch(/^balance-agee-clients-/)
    await page.getByRole("button", { name: "Fournisseurs" }).click()
    await expect(
      page.getByText(/Postes ouverts fournisseurs arrêtés au/),
    ).toBeVisible()
    await page.getByRole("button", { name: "Clients" }).click()
    await page
      .getByRole("link", { name: "Client Fictif Lomé" })
      .first()
      .click()
    await expect(
      page.getByRole("heading", { name: "Compte du tiers : Client Fictif Lomé" }),
    ).toBeVisible()
    await assertNoOverflow(page, width)
  })
}
