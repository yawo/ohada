// Navigation #185 rendue : une seule barre (vert pin) sur les six
// routes authentifiées, mêmes entrées françaises dans le même ordre,
// logo, pays, nom du dossier et badge Copilot partout, une seule
// entrée active, la bonne. App entière, fetch mocké au contrat.
import { QueryClient, QueryClientProvider } from "@tanstack/react-query"
import { cleanup, render, screen, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { MemoryRouter } from "react-router-dom"
import { afterEach, expect, test, vi } from "vitest"
import { resetApiClient } from "../src/api/client.ts"
import { clearToken, setApiConfig } from "../src/api/config.ts"
import App from "../src/App.tsx"

const TENANT = "ohada-tg-demo-pilote"
const EXPECTED = [
  { label: "Accueil", href: "/" },
  { label: "Factures / HITL", href: "/invoices" },
  { label: "Grand livre", href: "/ledger" },
  { label: "États", href: "/etats" },
  { label: "TVA", href: "/etats/tva" },
  { label: "Compte de résultat", href: "/etats/compte-de-resultat" },
  { label: "Bilan", href: "/etats/bilan" },
  { label: "Notes annexes", href: "/etats/notes-annexes" },
  { label: "Flux de trésorerie", href: "/etats/flux-de-tresorerie" },
  { label: "Rapprochement", href: "/reconciliation" },
  { label: "Caisse", href: "/caisse" },
  { label: "Retenues TG", href: "/withholdings" },
  { label: "Tiers", href: "/tiers" },
  { label: "Clôture", href: "/cloture" },
  { label: "Exercice", href: "/exercice" },
  { label: "Immobilisations", href: "/immobilisations" },
  { label: "Importer", href: "/upload" },
  { label: "Dossiers", href: "/dossiers" },
  { label: "Réglages", href: "/settings" },
]

function mockApi(route: string) {
  setApiConfig("ohada_test", "https://navigation.invalid")
  resetApiClient()
  vi.stubGlobal("fetch", vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const request = input instanceof Request ? input : new Request(input, init)
    const path = new URL(request.url).pathname
    if (path === "/me")
      return Response.json({ tenant_id: TENANT, actor: "admin", scopes: ["read", "hitl", "settings"] })
    if (path === `/tenants/${TENANT}/settings`)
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
    if (path === "/hitl")
      return Response.json({ tasks: [], counts: { open: 0, blocked: 0, total: 0 } })
    if (path === `/tenants/${TENANT}/financial-accounts`)
      return Response.json({ financial_accounts: [] })
    if (path === `/tenants/${TENANT}/cash-registers`)
      return Response.json({ tenant_id: TENANT, cash_registers: [] })
    if (path === `/tenants/${TENANT}/journal-entries`)
      return Response.json({ entries: [] })
    if (path === `/tenants/${TENANT}/reports/trial-balance`)
      return Response.json({
        tenant_id: TENANT, country_code: "TG", from: "2026-12-01", to: "2026-12-31",
        accounts: [], total_debit_xof: "0", total_credit_xof: "0", has_opening_entry: false,
      })
    if (path.includes("/vat/declarations/") && path.endsWith("/register"))
      return Response.json({ tenant_id: TENANT, period: "2026-12", rows: [], total_count: 0, next_cursor: null })
    if (path.includes("/vat/declarations/"))
      return Response.json({
        tenant_id: TENANT, tenant_name: "Cabinet fictif", period: "2026-12",
        period_start: "2026-12-01", period_end: "2026-12-31", status: "PROVISIONAL",
        period_status: "OPEN", country_code: "TG", pack_id: "tg-2026-v2-2",
        pack_version: "2.2.0", pack_content_hash: "sha256:fictif",
        vat_liable: true, vat_liable_label: "assujetti",
        totals: {
          collected_xof: "0",
          collected_role: { role: "VAT_COLLECTED", account_code: "4431", label: "TVA facturée", verified: true, amount_xof: "0", base_xof: null, base_complete: false },
          recoverable_total_xof: "0", recoverable_by_nature: [],
          prior_credit_xof: "0", prior_credit_account_code: "4449",
          prior_credit_account_label: "Crédit de TVA à reporter",
          prior_credit_origin: { kind: "CREDIT_ACCOUNT_BALANCE", as_of: "2026-11-30", previous_period: "2026-11", previous_period_credit_to_carry_xof: "0", booked: true, unbooked_credit_xof: "0", excess_credit_xof: "0" },
          net_before_prior_credit_xof: "0", net_due_xof: "0", credit_to_carry_xof: "0",
          side: "ZERO", net_account_code: "4441", net_account_label: "TVA due",
        },
        rate_split: [], register_line_count: 0, controls: [],
        proposed_carry_entry: null, latest_filing: null, filings: [],
      })
    if (path === `/tenants/${TENANT}/journals`)
      return Response.json({ journals: [] })
    if (path === `/tenants/${TENANT}/withholdings`)
      return Response.json({ from: "2026-06-01", to: "2026-06-30", months: [], suppliers: [], total_xof: "0" })
    if (path === `/tenants/${TENANT}/third-parties`)
      return Response.json({ third_parties: [] })
    if (path === `/tenants/${TENANT}/periods`)
      return Response.json({ tenant_id: TENANT, from: "2026-12", to: "2026-12", periods: [{ period: "2026-12", period_start: "2026-12-01", period_end: "2026-12-31", status: "OPEN", pending_hitl_count: 0, draft_count: 0, unposted_count: 0, closed_at: null, closed_by: null, closed_note: null, reopened_at: null, reopened_by: null, reopen_note: null }] })
    if (path.endsWith("/controls"))
      return Response.json({ tenant_id: TENANT, period: "2026-12", period_start: "2026-12-01", period_end: "2026-12-31", status: "OPEN", can_close: true, controls: [] })
    if (path.endsWith("/package"))
      return Response.json({ tenant_id: TENANT, country_code: "TG", period: "2026-12", period_start: "2026-12-01", period_end: "2026-12-31", status: "OPEN", pack_id: "tg-2026-v2-2", pack_version: "2.2.0", pack_content_hash: "sha256:fictif", thresholds: { hitl_amount_threshold_xof: "1000000", hitl_confidence_threshold_bp: 8500, reconciliation_date_window_days: 3 }, entry_count: 0, trial_balance: { total_debit_xof: "0", total_credit_xof: "0" }, vat_net_xof: "0", withholdings: [], withholding_total_xof: "0", closed_by: null, closed_at: null, exports: [] })
    return Response.json({ error: "not found" }, { status: 404 })
  }))
  render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <MemoryRouter initialEntries={[route]}>
        <App />
      </MemoryRouter>
    </QueryClientProvider>,
  )
}

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
  resetApiClient()
  clearToken()
})

async function expectUnifiedBar(activeLabel: string) {
  const nav = await screen.findByRole("navigation", { name: "Navigation principale" })
  const links = within(nav).getAllByRole("link")
  expect(links.map((link) => link.textContent)).toEqual(EXPECTED.map((item) => item.label))
  expect(links.map((link) => link.getAttribute("href"))).toEqual(EXPECTED.map((item) => item.href))
  expect(nav.textContent).not.toContain("Ledger")
  expect(nav.textContent).not.toContain("Upload")
  const active = links.filter((link) => link.getAttribute("aria-current") === "page")
  expect(active).toHaveLength(1)
  expect(active[0].textContent).toBe(activeLabel)
  // Même barre vert pin, logo, pays (jamais masqué), dossier, Copilot.
  const header = nav.closest("header") as HTMLElement
  expect(header.className).toContain("bg-[#123a33]")
  expect(within(header).getByText("Ohada")).toBeTruthy()
  const country = await within(header).findByText("Togo")
  expect(country.closest("span")?.className).not.toContain("hidden")
  expect(within(header).getByText("TG", { exact: true })).toBeTruthy()
  expect(within(header).getByText(TENANT)).toBeTruthy()
  // #221 : bouton Copilot réel, grisé tant que copilot_enabled est faux.
  const copilot = within(header).getByRole("button", { name: "Copilot" })
  expect((copilot as HTMLButtonElement).disabled).toBe(true)
  return nav
}

test.each(EXPECTED)("route $href : barre unifiée, entrée active $label", async ({ label, href }) => {
  mockApi(href)
  await expectUnifiedBar(label)
})

test("Grand livre → Importer → Factures : la barre ne change ni d'ordre ni de repères", async () => {
  mockApi("/ledger")
  let nav = await expectUnifiedBar("Grand livre")
  await userEvent.click(within(nav).getByRole("link", { name: "Importer" }))
  nav = await expectUnifiedBar("Importer")
  await userEvent.click(within(nav).getByRole("link", { name: "Factures / HITL" }))
  await expectUnifiedBar("Factures / HITL")
})
