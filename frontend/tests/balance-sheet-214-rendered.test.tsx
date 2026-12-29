// Bilan + clôture annuelle #214 rendus : actif brut/amort/net,
// passif, équilibre en tête, CJ/CJ1, contrôles, mention expert,
// bloc clôture avec acquittements et génération. Fixture = forme
// réelle des réponses backend (scénario e2e
// balance_sheet_and_annual_closing_full_cycle).
import { QueryClient, QueryClientProvider } from "@tanstack/react-query"
import { cleanup, render, screen, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { MemoryRouter } from "react-router-dom"
import { afterEach, expect, test, vi } from "vitest"
import { resetApiClient } from "../src/api/client.ts"
import { clearToken, setApiConfig } from "../src/api/config.ts"
import App from "../src/App.tsx"
import type {
  AnnualClosingPreview,
  BalanceSheetLine,
  BalanceSheetReport,
} from "../src/features/reports/balanceSheet.ts"

const TENANT = "tenant-a"
const REFS: Array<[string, string, "LINE" | "SUBTOTAL", string]> = [["AE", "Frais de développement et de prospection", "LINE", "ACTIF"], ["AF", "Brevets, licences, logiciels et droits similaires", "LINE", "ACTIF"], ["AG", "Fonds commercial et droit au bail", "LINE", "ACTIF"], ["AH", "Autres immobilisations incorporelles", "LINE", "ACTIF"], ["AD", "IMMOBILISATIONS INCORPORELLES", "SUBTOTAL", "ACTIF"], ["AJ", "Terrains", "LINE", "ACTIF"], ["AK", "Bâtiments", "LINE", "ACTIF"], ["AL", "Aménagements, agencements et installations", "LINE", "ACTIF"], ["AM", "Matériel, mobilier et actifs biologiques", "LINE", "ACTIF"], ["AN", "Matériel de transport", "LINE", "ACTIF"], ["AI", "IMMOBILISATIONS CORPORELLES", "SUBTOTAL", "ACTIF"], ["AP", "AVANCES ET ACOMPTES VERSÉS SUR IMMOBILISATIONS", "LINE", "ACTIF"], ["AR", "Titres de participation", "LINE", "ACTIF"], ["AS", "Autres immobilisations financières", "LINE", "ACTIF"], ["AQ", "IMMOBILISATIONS FINANCIÈRES", "SUBTOTAL", "ACTIF"], ["AZ", "TOTAL ACTIF IMMOBILISÉ", "SUBTOTAL", "ACTIF"], ["BA", "ACTIF CIRCULANT HAO", "LINE", "ACTIF"], ["BB", "STOCKS ET ENCOURS", "LINE", "ACTIF"], ["BH", "Fournisseurs, avances versées", "LINE", "ACTIF"], ["BI", "Clients", "LINE", "ACTIF"], ["BJ", "Autres créances", "LINE", "ACTIF"], ["BG", "CRÉANCES ET EMPLOIS ASSIMILÉS", "SUBTOTAL", "ACTIF"], ["BK", "TOTAL ACTIF CIRCULANT", "SUBTOTAL", "ACTIF"], ["BQ", "Titres de placement", "LINE", "ACTIF"], ["BR", "Valeurs à encaisser", "LINE", "ACTIF"], ["BS", "Banques, chèques postaux, caisse et assimilés", "LINE", "ACTIF"], ["BT", "TOTAL TRÉSORERIE-ACTIF", "SUBTOTAL", "ACTIF"], ["BU", "Écart de conversion (actif)", "LINE", "ACTIF"], ["BZ", "TOTAL GÉNÉRAL", "SUBTOTAL", "ACTIF"], ["CA", "Capital", "LINE", "PASSIF"], ["CB", "Apporteurs, capital non appelé (−)", "LINE", "PASSIF"], ["CD", "Primes liées au capital social", "LINE", "PASSIF"], ["CE", "Écarts de réévaluation", "LINE", "PASSIF"], ["CF", "Réserves indisponibles", "LINE", "PASSIF"], ["CG", "Réserves libres", "LINE", "PASSIF"], ["CH", "Report à nouveau (+ ou −)", "LINE", "PASSIF"], ["CJ", "Résultat net de l'exercice", "LINE", "PASSIF"], ["CJ1", "Résultat de l'exercice précédent en attente d'affectation", "LINE", "PASSIF"], ["CL", "Subventions d'investissement", "LINE", "PASSIF"], ["CM", "Provisions réglementées", "LINE", "PASSIF"], ["CP", "TOTAL CAPITAUX PROPRES ET RESSOURCES ASSIMILÉES", "SUBTOTAL", "PASSIF"], ["DA", "Emprunts et dettes financières diverses", "LINE", "PASSIF"], ["DB", "Dettes de location-acquisition", "LINE", "PASSIF"], ["DC", "Provisions pour risques et charges", "LINE", "PASSIF"], ["DD", "TOTAL DETTES FINANCIÈRES ET RESSOURCES ASSIMILÉES", "SUBTOTAL", "PASSIF"], ["DF", "TOTAL RESSOURCES STABLES", "SUBTOTAL", "PASSIF"], ["DH", "Dettes circulantes HAO", "LINE", "PASSIF"], ["DI", "Clients, avances reçues", "LINE", "PASSIF"], ["DJ", "Fournisseurs d'exploitation", "LINE", "PASSIF"], ["DK", "Dettes fiscales et sociales", "LINE", "PASSIF"], ["DM", "Autres dettes", "LINE", "PASSIF"], ["DN", "Provisions pour risques à court terme", "LINE", "PASSIF"], ["DP", "TOTAL PASSIF CIRCULANT", "SUBTOTAL", "PASSIF"], ["DQ", "Banques, crédits d'escompte", "LINE", "PASSIF"], ["DR", "Banques, établissements financiers et crédits de trésorerie", "LINE", "PASSIF"], ["DT", "TOTAL TRÉSORERIE-PASSIF", "SUBTOTAL", "PASSIF"], ["DV", "Écart de conversion (passif)", "LINE", "PASSIF"], ["DZ", "TOTAL GÉNÉRAL", "SUBTOTAL", "PASSIF"]]
const AMOUNTS: Record<string, [string, string, string]> = {
  // brut, amortissements, net (actif) ; passif : net en 3e position
  AM: ["200000", "50000", "150000"],
  AI: ["200000", "50000", "150000"],
  AZ: ["200000", "50000", "150000"],
  BI: ["118000", "0", "118000"],
  BG: ["118000", "0", "118000"],
  BK: ["118000", "0", "118000"],
  BS: ["300000", "0", "300000"],
  BT: ["300000", "0", "300000"],
  BZ: ["618000", "50000", "568000"],
  CA: ["0", "0", "500000"],
  CJ: ["0", "0", "10000"],
  CP: ["0", "0", "510000"],
  DJ: ["0", "0", "40000"],
  DK: ["0", "0", "18000"],
  DP: ["0", "0", "58000"],
  DZ: ["0", "0", "568000"],
}
function sideLines(side: string): BalanceSheetLine[] {
  return REFS.filter(([, , , lineSide]) => lineSide === side).map(
    ([ref, label, kind]) => ({
      ref,
      label,
      kind,
      gross_xof: side === "ACTIF" ? (AMOUNTS[ref]?.[0] ?? "0") : null,
      depreciation_xof: side === "ACTIF" ? (AMOUNTS[ref]?.[1] ?? "0") : null,
      net_xof: AMOUNTS[ref]?.[2] ?? "0",
      net_n1_xof: null,
      accounts: [],
      note: ref === "CJ1" ? "Ligne ajoutée au tableau officiel." : null,
    }),
  )
}
const FY_2026 = {
  id: "fy-2026", label: "Exercice 2026", start_date: "2026-01-01",
  end_date: "2026-12-31", status: "CLOSED" as const, opening_present: true,
  opening_entry: null, closed_at: "now", closed_by: "admin", closed_note: null,
  reopened_at: null, reopened_by: null, reopen_note: null, created_at: "now",
}
const FY_2027 = {
  ...FY_2026, id: "fy-2027", label: "Exercice 2027",
  start_date: "2027-01-01", end_date: "2027-12-31", status: "OPEN" as const,
  opening_present: false, closed_at: null, closed_by: null,
}
function report(): BalanceSheetReport {
  return {
    tenant_id: TENANT, as_of: "2026-12-31", fiscal_year: FY_2026,
    comparative: null,
    actif: { lines: sideLines("ACTIF") },
    passif: { lines: sideLines("PASSIF") },
    result: { net_xof: "10000", profit_account: "131", loss_account: "139" },
    unmapped: {
      actif: { amount_xof: "0", accounts: [] },
      passif: { amount_xof: "0", accounts: [] },
    },
    totals: { actif_xof: "568000", passif_xof: "568000", gap_xof: "0", balanced: true },
    controls: [{
      code: "MODEL_NOT_VERIFIED", severity: "info", count: 1,
      amount_xof: null, accounts: [], refs: [], target_screen: null,
      message: "Correspondance postes/comptes non vérifiée par un expert-comptable.",
    }],
    disclaimer: "Bilan calculé — structure à valider par l'expert-comptable.",
    model: {
      framework: "SYSCOHADA révisé (AUDCIF 2017), système normal",
      source: "Journal officiel de l'OHADA", verified: false,
      validation: "expert-comptable",
    },
  }
}
function closingPreview(): AnnualClosingPreview {
  return {
    tenant_id: TENANT, source_fiscal_year: FY_2026, target_fiscal_year: FY_2027,
    result: { net_xof: "10000", profit_account: "131", loss_account: "139" },
    lines: [
      { account_code: "521", label: "Banques locales", debit_xof: "300000", credit_xof: "0", source: "BALANCE" },
      { account_code: "131", label: "Résultat net : bénéfice", debit_xof: "0", credit_xof: "10000", source: "RESULT" },
    ],
    excluded: [{ account_code: "701", amount_xof: "-100000", reason: "compte de gestion" }],
    total_debit_xof: "618000", total_credit_xof: "618000", balanced: true,
    existing_opening_entry: null,
    controls: [{
      code: "model_not_verified", severity: "warning", count: 1,
      amount_xof: null, accounts: [], refs: [], target_screen: null,
      message: "Correspondance non vérifiée par un expert-comptable.",
    }],
    warnings: ["model_not_verified"], can_draft: true,
  }
}
function mockApi(route: string) {
  setApiConfig("ohada_test", "https://balance.invalid")
  resetApiClient()
  const requests: string[] = []
  vi.stubGlobal("fetch", vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const request = input instanceof Request ? input : new Request(input, init)
    const url = new URL(request.url)
    requests.push(`${request.method} ${url.pathname}${url.search}`)
    if (url.pathname === "/me")
      return Response.json({ tenant_id: TENANT, actor: "admin", scopes: ["admin"] })
    if (url.pathname === `/tenants/${TENANT}/settings`)
      return Response.json({
        tenant_id: TENANT, country_code: "TG", country_pack_id: "tg-2026-v2-2",
        accounting_regime: "NORMAL", country_pack_effective_from: "2026-01-01",
        expert_confirmation_status: "CONFIRMED", hitl_amount_threshold_xof: "1000000",
        hitl_confidence_threshold_bp: 8500, reconciliation_date_window_days: 3,
      })
    if (url.pathname === `/tenants/${TENANT}/fiscal-years`)
      return Response.json({ tenant_id: TENANT, fiscal_years: [FY_2026, FY_2027], open_fiscal_year: FY_2027 })
    if (url.pathname.endsWith("/controls"))
      return Response.json({ tenant_id: TENANT, fiscal_year: FY_2027, controls: [] })
    if (url.pathname === `/tenants/${TENANT}/reports/balance-sheet`)
      return Response.json(report())
    if (url.pathname.endsWith("/closing") && request.method === "GET")
      return Response.json(closingPreview())
    if (url.pathname.endsWith("/closing/draft"))
      return Response.json({ entry_id: "entry-1", status: "DRAFT" }, { status: 201 })
    return Response.json({ error: "not found" }, { status: 404 })
  }))
  render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <MemoryRouter initialEntries={[route]}><App /></MemoryRouter>
    </QueryClientProvider>,
  )
  return requests
}
afterEach(() => { cleanup(); vi.unstubAllGlobals(); resetApiClient(); clearToken() })

test("bilan : actif/passif, équilibre, CJ/CJ1, mention expert, nav", async () => {
  const requests = mockApi("/etats/bilan")
  expect(await screen.findByRole("heading", { name: "Bilan" })).toBeTruthy()
  expect(await screen.findByText(/Bilan équilibré/)).toBeTruthy()
  const tables = await screen.findAllByRole("table")
  expect(tables).toHaveLength(2)
  expect(within(tables[0]).getAllByRole("row")).toHaveLength(30)
  expect(within(tables[1]).getAllByRole("row")).toHaveLength(30)
  expect(within(tables[0]).getByText(/Matériel, mobilier/)).toBeTruthy()
  expect(within(tables[0]).getAllByText(/568\s000/).length).toBeGreaterThanOrEqual(1)
  expect(within(tables[1]).getByText(/Résultat net de l'exercice/)).toBeTruthy()
  expect(within(tables[1]).getByText(/en attente d'affectation/)).toBeTruthy()
  expect(screen.getAllByText(/valider par l'expert-comptable/i).length).toBeGreaterThanOrEqual(2)
  expect(requests.some((r) => r.includes("/reports/balance-sheet?fiscal_year_id=fy-2027"))).toBe(true)
  const nav = screen.getByRole("navigation", { name: "Navigation principale" })
  const entry = within(nav).getByRole("link", { name: "Bilan" })
  expect(entry.getAttribute("href")).toBe("/etats/bilan")
  expect(entry.getAttribute("aria-current")).toBe("page")
})

test("clôture annuelle : aperçu, acquittement, génération", async () => {
  const requests = mockApi("/exercice")
  expect(await screen.findByText(/Clôture annuelle/)).toBeTruthy()
  expect(await screen.findByText(/Résultat de l'exercice/)).toBeTruthy()
  const generate = screen.getByRole("button", { name: /Générer l'à-nouveaux N\+1/ })
  expect((generate as HTMLButtonElement).disabled).toBe(true)
  const checkbox = screen.getByRole("checkbox", { name: /Correspondance non vérifiée/ })
  await userEvent.click(checkbox)
  expect((generate as HTMLButtonElement).disabled).toBe(false)
  await userEvent.click(generate)
  expect(requests.some((r) => r.startsWith("POST") && r.includes("/closing/draft"))).toBe(true)
  expect(screen.getByText(/Comptes exclus du report/)).toBeTruthy()
})
