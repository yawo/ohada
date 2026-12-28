// États #193 rendu : onglets Balance/TVA, sélecteur de période
// (mois courant par défaut), états vides explicites, export CSV
// identique à l'écran, mapping non vérifié signalé, absence
// d'à-nouveaux indiquée. Fixtures = réponses réelles des endpoints
// rapports sur le dossier TG fictif du test backend
// (reports_trial_balance_and_vat_tg_ci), pas de valeurs inventées.
import { QueryClient, QueryClientProvider } from "@tanstack/react-query"
import { cleanup, render, screen, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { MemoryRouter } from "react-router-dom"
import { afterEach, expect, test, vi } from "vitest"
import { resetApiClient } from "../src/api/client.ts"
import { clearToken, setApiConfig } from "../src/api/config.ts"
import App from "../src/App.tsx"
import {
  currentMonthPeriod,
  trialBalanceCsv,
  vatReportCsv,
  type TrialBalanceReport,
  type VatReport,
} from "../src/features/reports/reports.ts"

const TENANT = "tenant-b"

const BALANCE: TrialBalanceReport = {
  tenant_id: TENANT,
  country_code: "TG",
  from: "2026-12-01",
  to: "2026-12-31",
  accounts: [
    { account_code: "401", label: "Fournisseurs", total_debit_xof: "0", total_credit_xof: "330400", balance_xof: "-330400", balance_side: "CREDIT", opening_balance_xof: null, final_balance_xof: null },
    { account_code: "411", label: "Clients", total_debit_xof: "129800", total_credit_xof: "11800", balance_xof: "118000", balance_side: "DEBIT", opening_balance_xof: null, final_balance_xof: null },
    { account_code: "4431", label: "TVA facturée", total_debit_xof: "1800", total_credit_xof: "19800", balance_xof: "-18000", balance_side: "CREDIT", opening_balance_xof: null, final_balance_xof: null },
  ],
  total_debit_xof: "472000",
  total_credit_xof: "472000",
  has_opening_entry: true,
  opening_entry_id: null,
  opening_fiscal_year_id: null,
  opening_fiscal_year_label: null,
  opening_total_debit_xof: null,
  opening_total_credit_xof: null,
}

const VAT: VatReport = {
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
}

function mockApi(options: { empty?: boolean; unverified?: boolean; opening?: boolean } = {}) {
  setApiConfig("ohada_test", "https://reports.invalid")
  resetApiClient()
  const requests: string[] = []
  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const request = input instanceof Request ? input : new Request(input, init)
      const url = new URL(request.url)
      requests.push(url.pathname + url.search)
      if (url.pathname === "/me")
        return Response.json({ tenant_id: TENANT, actor: "admin", scopes: ["read"] })
      if (url.pathname === `/tenants/${TENANT}/settings`)
        return Response.json({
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
      if (url.pathname === `/tenants/${TENANT}/reports/trial-balance`) {
        if (options.empty)
          return Response.json({
            ...BALANCE,
            accounts: [],
            total_debit_xof: "0",
            total_credit_xof: "0",
            has_opening_entry: false,
          })
        if (options.opening)
          return Response.json({
            ...BALANCE,
            accounts: BALANCE.accounts.map((account) => ({
              ...account,
              opening_balance_xof: account.account_code === "411" ? "50000" : "0",
              final_balance_xof:
                account.account_code === "411" ? "168000" : account.balance_xof,
            })),
            opening_entry_id: "entry-an-fictive",
            opening_fiscal_year_id: "fy-2026-fictif",
            opening_fiscal_year_label: "Exercice 2026",
            opening_total_debit_xof: "100000",
            opening_total_credit_xof: "100000",
          })
        return Response.json(BALANCE)
      }
      if (url.pathname === `/tenants/${TENANT}/reports/vat`) {
        if (options.empty)
          return Response.json({
            ...VAT,
            roles: VAT.roles.map((role) => ({ ...role, amount_xof: "0", base_xof: null })),
            collected_xof: "0",
            recoverable_total_xof: "0",
            net: { ...VAT.net, amount_xof: "0", signed_amount_xof: "0", side: "ZERO" },
          })
        if (options.unverified)
          return Response.json({
            ...VAT,
            roles: VAT.roles.map((role) =>
              role.role === "VAT_COLLECTED" ? { ...role, verified: false } : role,
            ),
            unverified_mappings: [
              { role: "VAT_COLLECTED", account_code: "4431", label: "TVA facturée sur ventes", verified: false },
            ],
          })
        return Response.json(VAT)
      }
      return Response.json({ error: "not found" }, { status: 404 })
    }),
  )
  render(
    <QueryClientProvider
      client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}
    >
      <MemoryRouter initialEntries={["/etats"]}>
        <App />
      </MemoryRouter>
    </QueryClientProvider>,
  )
  return requests
}

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
  resetApiClient()
  clearToken()
})

test("mois courant par défaut", () => {
  expect(currentMonthPeriod(new Date(2026, 11, 28))).toEqual({
    from: "2026-12-01",
    to: "2026-12-31",
  })
  expect(currentMonthPeriod(new Date(2027, 1, 3))).toEqual({
    from: "2027-02-01",
    to: "2027-02-28",
  })
})

test("balance : comptes, totaux, sens ; période du mois courant demandée", async () => {
  const requests = mockApi()
  expect(await screen.findByRole("heading", { name: "États" })).toBeTruthy()
  const table = await screen.findByRole("table")
  expect(within(table).getByText("4431")).toBeTruthy()
  expect(within(table).getByText("Totaux généraux")).toBeTruthy()
  expect(within(table).getAllByText(/472\s000/).length).toBeGreaterThanOrEqual(2)
  expect(within(table).getAllByText("Crédit").length).toBeGreaterThanOrEqual(2)
  const period = currentMonthPeriod()
  expect(
    requests.some((request) =>
      request.includes(
        `/reports/trial-balance?from=${period.from}&to=${period.to}`,
      ),
    ),
  ).toBe(true)
  // Entrée de navigation unique, active.
  const nav = screen.getByRole("navigation", { name: "Navigation principale" })
  const etats = within(nav).getByRole("link", { name: "États" })
  expect(etats.getAttribute("href")).toBe("/etats")
  expect(etats.getAttribute("aria-current")).toBe("page")
})

test("onglet TVA : ventilation par nature, bases, net crédit reporté", async () => {
  mockApi()
  await screen.findByRole("table")
  await userEvent.click(screen.getByRole("tab", { name: "TVA" }))
  const table = await screen.findByRole("table")
  expect(within(table).getByText("TVA collectée")).toBeTruthy()
  expect(within(table).getAllByText("TVA récupérable sur transport").length).toBeGreaterThanOrEqual(1)
  expect(
    within(table).getByText("TVA récupérable sur services extérieurs"),
  ).toBeTruthy()
  expect(within(table).getByText(/Crédit de TVA à reporter \(4449/)).toBeTruthy()
  expect(within(table).getByText(/32\s400/)).toBeTruthy()
  expect(within(table).getByText(/100\s000/)).toBeTruthy()
})

test("période vide : états vides explicites, absence d'à-nouveaux indiquée", async () => {
  mockApi({ empty: true })
  expect(
    await screen.findByText("Aucune écriture comptabilisée sur la période"),
  ).toBeTruthy()
  expect(screen.getByText(/Aucune écriture d'ouverture/)).toBeTruthy()
  await userEvent.click(screen.getByRole("tab", { name: "TVA" }))
  expect(await screen.findByText("Aucune TVA sur la période")).toBeTruthy()
})

test("mapping non vérifié signalé à l'écran TVA", async () => {
  mockApi({ unverified: true })
  await screen.findByRole("table")
  await userEvent.click(screen.getByRole("tab", { name: "TVA" }))
  expect(
    await screen.findByText("Mapping TVA non vérifié dans le pack du dossier"),
  ).toBeTruthy()
  expect(screen.getByText(/la balance reste disponible/)).toBeTruthy()
})

test("CSV identique à l'écran, montants XOF entiers", () => {
  const balanceCsv = trialBalanceCsv(BALANCE)
  expect(balanceCsv).toContain("4431;TVA facturée;1800;19800;-18000;Crédit")
  expect(balanceCsv).toContain(";Totaux généraux;472000;472000;;")
  const vatCsv = vatReportCsv(VAT)
  expect(vatCsv).toContain("TVA collectée;4431;TVA facturée sur ventes;100000;18000")
  expect(vatCsv).toContain("TVA récupérable totale;;;;50400")
  expect(vatCsv).toContain("Crédit de TVA à reporter;4449;")
  expect(vatCsv).toContain(";32400")
})

test("balance #203 : colonnes Ouverture et Solde final, totaux de période inchangés", async () => {
  mockApi({ opening: true })
  const table = await screen.findByRole("table")
  expect(within(table).getByText("Ouverture (XOF)")).toBeTruthy()
  expect(within(table).getByText("Solde final (XOF)")).toBeTruthy()
  expect(await screen.findByText(/À-nouveaux de l'exercice Exercice 2026/)).toBeTruthy()
  expect(within(table).getByText(/168\s?000/)).toBeTruthy()
  const csv = trialBalanceCsv({
    ...BALANCE,
    accounts: BALANCE.accounts.map((account) => ({
      ...account,
      opening_balance_xof: "0",
      final_balance_xof: account.balance_xof,
    })),
    opening_entry_id: "entry-an-fictive",
    opening_fiscal_year_id: "fy-2026-fictif",
    opening_fiscal_year_label: "Exercice 2026",
    opening_total_debit_xof: "100000",
    opening_total_credit_xof: "100000",
  })
  expect(csv).toContain("Solde d'ouverture (XOF)")
  expect(csv).toContain("Solde final (XOF)")
})
