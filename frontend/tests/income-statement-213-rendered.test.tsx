// Compte de résultat #213 rendu : 42 postes dans l'ordre du
// modèle, colonnes N/N-1, soldes mis en évidence, signe imprimé
// (valeur absolue), colonne N-1 vide sans précédent, panneau de
// contrôles cliquables, mention expert, bascule exercice/période
// libre. Fixture = forme réelle de la réponse backend sur dossier
// fictif (montants du scénario e2e income_statement_full_cycle).
import { QueryClient, QueryClientProvider } from "@tanstack/react-query"
import { cleanup, render, screen, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { MemoryRouter } from "react-router-dom"
import { afterEach, expect, test, vi } from "vitest"
import { resetApiClient } from "../src/api/client.ts"
import { clearToken, setApiConfig } from "../src/api/config.ts"
import App from "../src/App.tsx"
import {
  formatPrintedAmount,
  type IncomeStatementLine,
  type IncomeStatementReport,
} from "../src/features/reports/incomeStatement.ts"

const TENANT = "tenant-b"

const REFS: Array<[string, string, "LINE" | "SUBTOTAL", "+" | "-" | "+/-"]> = [
  ["TA", "Ventes de marchandises", "LINE", "+"],
  ["RA", "Achats de marchandises", "LINE", "-"],
  ["RB", "Variation de stocks de marchandises", "LINE", "+/-"],
  ["XA", "MARGE COMMERCIALE", "SUBTOTAL", "+/-"],
  ["TB", "Ventes de produits fabriqués", "LINE", "+"],
  ["TC", "Travaux, services vendus", "LINE", "+"],
  ["TD", "Produits accessoires", "LINE", "+"],
  ["XB", "CHIFFRE D'AFFAIRES", "SUBTOTAL", "+/-"],
  ["TE", "Production stockée (ou déstockage)", "LINE", "+/-"],
  ["TF", "Production immobilisée", "LINE", "+"],
  ["TG", "Subventions d'exploitation", "LINE", "+"],
  ["TH", "Autres produits", "LINE", "+"],
  ["TI", "Transferts de charges d'exploitation", "LINE", "+"],
  ["RC", "Achats de matières premières et fournitures liées", "LINE", "-"],
  ["RD", "Variation de stocks de matières premières et fournitures liées", "LINE", "+/-"],
  ["RE", "Autres achats", "LINE", "-"],
  ["RF", "Variation de stocks d'autres approvisionnements", "LINE", "+/-"],
  ["RG", "Transports", "LINE", "-"],
  ["RH", "Services extérieurs", "LINE", "-"],
  ["RI", "Impôts et taxes", "LINE", "-"],
  ["RJ", "Autres charges", "LINE", "-"],
  ["XC", "VALEUR AJOUTÉE", "SUBTOTAL", "+/-"],
  ["RK", "Charges de personnel", "LINE", "-"],
  ["XD", "EXCÉDENT BRUT D'EXPLOITATION", "SUBTOTAL", "+/-"],
  ["TJ", "Reprises d'amortissements, de provisions et dépréciations", "LINE", "+"],
  ["RL", "Dotations aux amortissements, aux provisions et dépréciations", "LINE", "-"],
  ["XE", "RÉSULTAT D'EXPLOITATION", "SUBTOTAL", "+/-"],
  ["TK", "Revenus financiers et assimilés", "LINE", "+"],
  ["TL", "Reprises de provisions et dépréciations financières", "LINE", "+"],
  ["TM", "Transferts de charges financières", "LINE", "+"],
  ["RM", "Frais financiers et charges assimilées", "LINE", "-"],
  ["RN", "Dotations aux provisions et aux dépréciations financières", "LINE", "-"],
  ["XF", "RÉSULTAT FINANCIER", "SUBTOTAL", "+/-"],
  ["XG", "RÉSULTAT DES ACTIVITÉS ORDINAIRES", "SUBTOTAL", "+/-"],
  ["TN", "Produits des cessions d'immobilisations", "LINE", "+"],
  ["TO", "Autres produits HAO", "LINE", "+"],
  ["RO", "Valeurs comptables des cessions d'immobilisations", "LINE", "-"],
  ["RP", "Autres charges HAO", "LINE", "-"],
  ["XH", "RÉSULTAT HORS ACTIVITÉS ORDINAIRES", "SUBTOTAL", "+/-"],
  ["RQ", "Participation des travailleurs", "LINE", "-"],
  ["RS", "Impôts sur le résultat", "LINE", "-"],
  ["XI", "RÉSULTAT NET", "SUBTOTAL", "+/-"],
]

const AMOUNTS: Record<string, [string, string]> = {
  TA: ["-5000", "0"],
  TB: ["100000", "80000"],
  XB: ["95000", "80000"],
  RE: ["-40000", "-30000"],
  RH: ["-100", "0"],
  XC: ["54900", "50000"],
  XD: ["54900", "50000"],
  XE: ["54900", "50000"],
  XG: ["54900", "50000"],
  XI: ["54900", "50000"],
}

function lines(withComparative: boolean): IncomeStatementLine[] {
  return REFS.map(([ref, label, kind, printed_sign]) => ({
    ref,
    label,
    kind,
    printed_sign,
    net_xof: AMOUNTS[ref]?.[0] ?? "0",
    net_n1_xof: withComparative ? (AMOUNTS[ref]?.[1] ?? "0") : null,
    accounts: ref === "TA" ? ["701", "7019"] : [],
    note:
      ref === "RB"
        ? "Le plan du dépôt porte un seul compte 603 ; il est rattaché à RB."
        : null,
  }))
}

const FISCAL_YEAR = {
  id: "fy-2026",
  label: "Exercice 2026",
  start_date: "2026-01-01",
  end_date: "2026-12-31",
  status: "OPEN" as const,
  opening_present: false,
  opening_entry: null,
  closed_at: null,
  closed_by: null,
  closed_note: null,
  reopened_at: null,
  reopened_by: null,
  reopen_note: null,
  created_at: "now",
}

function report(withComparative: boolean): IncomeStatementReport {
  return {
    tenant_id: TENANT,
    mode: "fiscal_year",
    period: { from: "2026-01-01", to: "2026-12-31" },
    fiscal_year: FISCAL_YEAR,
    comparative: withComparative
      ? {
          period: { from: "2025-01-01", to: "2025-12-31" },
          fiscal_year: {
            ...FISCAL_YEAR,
            id: "fy-2025",
            label: "Exercice 2025",
            start_date: "2025-01-01",
            end_date: "2025-12-31",
            status: "CLOSED" as const,
          },
          mode: "fiscal_year",
        }
      : null,
    lines: lines(withComparative),
    unassigned: { amount_xof: "0", accounts: [] },
    unassigned_n1: withComparative ? { amount_xof: "0", accounts: [] } : null,
    controls: [
      {
        code: "LINES_WITHOUT_POSTABLE_ACCOUNT",
        severity: "info",
        count: 3,
        amount_xof: null,
        accounts: [],
        refs: ["RD", "RF", "TM"],
        target_screen: null,
        message:
          "Postes qu'aucun compte postable du plan ne couvre aujourd'hui : RD, RF, TM.",
      },
      {
        code: "OPENING_RESULT_ACCOUNTS",
        severity: "warning",
        count: 1,
        amount_xof: "20000",
        accounts: ["701"],
        refs: [],
        target_screen: "/exercice",
        message: "Les à-nouveaux portent des comptes de résultat : 701.",
      },
    ],
    disclaimer:
      "État calculé à partir des écritures comptabilisées — structure à valider par l'expert-comptable (correspondance postes/comptes non vérifiée).",
    model: {
      framework: "SYSCOHADA révisé (AUDCIF 2017), système normal",
      source: "Tableau de correspondance du Journal officiel de l'OHADA",
      verified: false,
      validation: "expert-comptable",
    },
  }
}

function mockApi(options: { withComparative?: boolean } = {}) {
  setApiConfig("ohada_test", "https://income.invalid")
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
          country_pack_id: "tg-2026-v2-2",
          accounting_regime: "NORMAL",
          country_pack_effective_from: "2026-01-01",
          expert_confirmation_status: "CONFIRMED",
          hitl_amount_threshold_xof: "1000000",
          hitl_confidence_threshold_bp: 8500,
          reconciliation_date_window_days: 3,
        })
      if (url.pathname === `/tenants/${TENANT}/fiscal-years`)
        return Response.json({
          tenant_id: TENANT,
          fiscal_years: [
            {
              ...FISCAL_YEAR,
              id: "fy-2025",
              label: "Exercice 2025",
              start_date: "2025-01-01",
              end_date: "2025-12-31",
              status: "CLOSED",
            },
            FISCAL_YEAR,
          ],
          open_fiscal_year: FISCAL_YEAR,
        })
      if (url.pathname === `/tenants/${TENANT}/reports/income-statement`) {
        if (url.searchParams.has("from")) {
          const periodReport = report(true)
          return Response.json({
            ...periodReport,
            mode: "period",
            fiscal_year: null,
            period: {
              from: url.searchParams.get("from"),
              to: url.searchParams.get("to"),
            },
            comparative: {
              period: { from: "2025-06-01", to: "2025-06-30" },
              fiscal_year: null,
              mode: "period",
            },
          })
        }
        return Response.json(report(options.withComparative ?? true))
      }
      return Response.json({ error: "not found" }, { status: 404 })
    }),
  )
  render(
    <QueryClientProvider
      client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}
    >
      <MemoryRouter initialEntries={["/etats/compte-de-resultat"]}>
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

test("signe imprimé : valeur absolue, jamais recalculé", () => {
  expect(formatPrintedAmount({ printed_sign: "+" }, "100000")).toMatch(
    /^\+\u00a0100\u00a0000$/,
  )
  // Rabais accordé : montant algébrique négatif, signe imprimé + conservé.
  expect(formatPrintedAmount({ printed_sign: "+" }, "-5000")).toMatch(
    /^\+\u00a05\u00a0000$/,
  )
  expect(formatPrintedAmount({ printed_sign: "-" }, "-40000")).toMatch(
    /^−\u00a040\u00a0000$/,
  )
  // Rabais obtenu : charge réduite, signe imprimé − conservé.
  expect(formatPrintedAmount({ printed_sign: "-" }, "3000")).toMatch(
    /^−\u00a03\u00a0000$/,
  )
  expect(formatPrintedAmount({ printed_sign: "+/-" }, "-8000")).toMatch(
    /^−\u00a08\u00a0000$/,
  )
  expect(formatPrintedAmount({ printed_sign: "+/-" }, "54900")).toMatch(
    /^\+\u00a054\u00a0900$/,
  )
  expect(formatPrintedAmount({ printed_sign: "+" }, "0")).toBe("0")
  expect(formatPrintedAmount({ printed_sign: "+" }, null)).toBe("—")
})

test("42 postes, N/N-1, soldes, contrôles, mention expert", async () => {
  const requests = mockApi()
  expect(
    await screen.findByRole("heading", { name: "Compte de résultat" }),
  ).toBeTruthy()
  const table = await screen.findByRole("table")
  const rows = within(table).getAllByRole("row")
  // En-tête + 42 postes, dans l'ordre du modèle.
  expect(rows).toHaveLength(43)
  expect(rows[1].textContent).toContain("TA")
  expect(rows[42].textContent).toContain("XI")
  expect(within(table).getByText("MARGE COMMERCIALE")).toBeTruthy()
  expect(within(table).getByText("RÉSULTAT NET")).toBeTruthy()
  expect(within(table).getByText(/N-1 — Exercice 2025/)).toBeTruthy()
  // Signe imprimé à l'écran : TA négatif algébrique affiché + 5 000.
  expect(within(table).getByText(/\+\s5\s000/)).toBeTruthy()
  expect(within(table).getAllByText(/54\s900/).length).toBeGreaterThanOrEqual(1)
  expect(within(table).getAllByText(/50\s000/).length).toBeGreaterThanOrEqual(1)
  // Mention expert, en-tête et pied d'état.
  expect(
    screen.getAllByText(/structure à valider par l'expert-comptable/i).length,
  ).toBeGreaterThanOrEqual(2)
  // Contrôles : couverture du plan + à-nouveau cliquable vers Exercice.
  expect(screen.getByText(/RD, RF, TM/)).toBeTruthy()
  const opening = screen.getByRole("link", { name: /à-nouveaux portent/ })
  expect(opening.getAttribute("href")).toBe("/exercice")
  // Exercice ouvert par défaut, demandé au serveur.
  expect(
    requests.some((request) =>
      request.includes("/reports/income-statement?fiscal_year_id=fy-2026"),
    ),
  ).toBe(true)
  const selector = screen.getByLabelText("Exercice") as HTMLSelectElement
  expect(selector.value).toBe("fy-2026")
  // Entrée de navigation active.
  const nav = screen.getByRole("navigation", { name: "Navigation principale" })
  const entry = within(nav).getByRole("link", { name: "Compte de résultat" })
  expect(entry.getAttribute("href")).toBe("/etats/compte-de-resultat")
  expect(entry.getAttribute("aria-current")).toBe("page")
})

test("sans exercice précédent : colonne N-1 vide, pas de zéro trompeur", async () => {
  mockApi({ withComparative: false })
  const table = await screen.findByRole("table")
  expect(
    await screen.findByText(/Aucun exercice précédent déclaré/),
  ).toBeTruthy()
  const xi = within(table).getByText("RÉSULTAT NET").closest("tr")
  expect(xi?.textContent).toContain("—")
})

test("bascule période libre : dates demandées au serveur", async () => {
  const requests = mockApi()
  await screen.findByRole("table")
  await userEvent.click(screen.getByRole("button", { name: "Période libre" }))
  expect(await screen.findByLabelText(/Début de période/)).toBeTruthy()
  expect(await screen.findByText(/Période libre,/)).toBeTruthy()
  expect(
    requests.some((request) =>
      /\/reports\/income-statement\?from=\d{4}-\d{2}-01&to=\d{4}-\d{2}-\d{2}/.test(
        request,
      ),
    ),
  ).toBe(true)
  await userEvent.click(screen.getByRole("button", { name: "Exercice" }))
  expect(await screen.findByLabelText("Exercice")).toBeTruthy()
})
