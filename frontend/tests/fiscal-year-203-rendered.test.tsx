// Exercice #203 rendu : aucun exercice puis ouverture proposée,
// contrôles cliquables, import d'à-nouveaux (aperçu déséquilibré
// écart exact, lignes refusées, brouillon puis comptabilisation),
// clôture désactivée mois ouverts, acquittement sans à-nouveaux,
// réouverture motivée. Fixtures = réponses du test backend
// fiscal_year_opening_full_cycle (exercice 2026 fictif, tenant-b),
// API mockée au contrat, interface réelle.
import { QueryClient, QueryClientProvider } from "@tanstack/react-query"
import { cleanup, fireEvent, render, screen } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { MemoryRouter } from "react-router-dom"
import { afterEach, expect, test, vi } from "vitest"
import { resetApiClient } from "../src/api/client.ts"
import { clearToken, setApiConfig } from "../src/api/config.ts"
import App from "../src/App.tsx"
import {
  fiscalControlScreenPath,
  proposedFiscalYear,
} from "../src/features/fiscal-year/fiscalYear.ts"

const TENANT = "tenant-b"
const FY_ID = "fy-2026-fictif"

type OpeningState = { status: "DRAFT" | "POSTED" } | null

function fiscalYear(status: "OPEN" | "CLOSED", opening: OpeningState) {
  return {
    id: FY_ID,
    label: "Exercice 2026",
    start_date: "2026-01-01",
    end_date: "2026-12-31",
    status,
    opening_present: opening?.status === "POSTED",
    opening_entry: opening
      ? {
          id: "entry-an-fictive",
          status: opening.status,
          entry_date: "2026-01-01",
          journal_code: "AN",
          total_xof: "100000",
        }
      : null,
    closed_at: status === "CLOSED" ? "2027-01-15T10:00:00Z" : null,
    closed_by: status === "CLOSED" ? "settings-b" : null,
    closed_note: null,
    reopened_at: null,
    reopened_by: null,
    reopen_note: null,
    created_at: "2026-01-01T09:00:00Z",
  }
}

function mockApi(
  options: {
    declared?: boolean
    closed?: boolean
    openMonths?: number
    opening?: OpeningState
  } = {},
) {
  setApiConfig("ohada_test", "https://fiscal-year.invalid")
  resetApiClient()
  let declared = options.declared ?? false
  let status: "OPEN" | "CLOSED" = options.closed ? "CLOSED" : "OPEN"
  let opening: OpeningState = options.opening ?? null
  const openMonths = options.openMonths ?? 12
  const requests: { method: string; path: string; body: string }[] = []
  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const request = input instanceof Request ? input : new Request(input, init)
      const url = new URL(request.url)
      const path = url.pathname
      const body = request.method === "POST" ? await request.clone().text() : ""
      requests.push({ method: request.method, path, body })
      if (path === "/me")
        return Response.json({
          tenant_id: TENANT,
          actor: "settings-b",
          scopes: ["read", "settings", "hitl"],
        })
      if (path === `/tenants/${TENANT}/settings`)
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
      if (path === `/tenants/${TENANT}/fiscal-years` && request.method === "GET")
        return Response.json({
          tenant_id: TENANT,
          fiscal_years: declared ? [fiscalYear(status, opening)] : [],
          open_fiscal_year:
            declared && status === "OPEN" ? fiscalYear(status, opening) : null,
        })
      if (path === `/tenants/${TENANT}/fiscal-years` && request.method === "POST") {
        declared = true
        return Response.json(
          { tenant_id: TENANT, fiscal_year: fiscalYear("OPEN", null) },
          { status: 201 },
        )
      }
      if (path === `/tenants/${TENANT}/fiscal-years/${FY_ID}/controls`)
        return Response.json({
          tenant_id: TENANT,
          fiscal_year: fiscalYear(status, opening),
          can_close: status === "OPEN" && openMonths === 0,
          controls: [
            {
              code: "OPEN_MONTHS",
              severity: "BLOCKING",
              count: openMonths,
              screen: "cloture",
              items: openMonths > 0 ? ["2026-01", "2026-02"] : [],
              requires_acknowledgement: false,
            },
            {
              code: "NO_OPENING_ENTRY",
              severity: "WARNING",
              count: opening?.status === "POSTED" ? 0 : 1,
              screen: "exercice",
              items: [],
              requires_acknowledgement: true,
            },
            {
              code: "UNPOSTED_ENTRIES",
              severity: "WARNING",
              count: 1,
              screen: "ledger",
              items: ["entry-tenant-b"],
              requires_acknowledgement: false,
            },
            {
              code: "UNMATCHED_STATEMENT_LINES",
              severity: "WARNING",
              count: 2,
              screen: "reconciliation",
              items: ["sl-1-tenant-b"],
              requires_acknowledgement: false,
            },
          ],
        })
      if (path.endsWith("/opening/preview")) {
        const csv = JSON.parse(body).csv as string
        const unbalanced = csv.includes("100001")
        const unknown = csv.includes("999")
        return Response.json({
          tenant_id: TENANT,
          fiscal_year: fiscalYear(status, opening),
          existing_opening_entry: null,
          valid: !unbalanced && !unknown,
          balanced: !unbalanced,
          lines: unknown
            ? []
            : [
                {
                  line: 2,
                  account_code: "521",
                  account_label: "Banques",
                  label: "Banque",
                  debit_xof: unbalanced ? "100001" : "100000",
                  credit_xof: "0",
                },
                {
                  line: 3,
                  account_code: "401",
                  account_label: "Fournisseurs",
                  label: "Fournisseurs",
                  debit_xof: "0",
                  credit_xof: "100000",
                },
              ],
          errors: unknown
            ? [
                {
                  line: 2,
                  code: "unknown_account",
                  message: "ligne 2 : compte 999 inconnu",
                },
              ]
            : [],
          total_debit_xof: unbalanced ? "100001" : "100000",
          total_credit_xof: "100000",
          gap_xof: unbalanced ? "1" : "0",
          gap_abs_xof: unbalanced ? "1" : "0",
        })
      }
      if (path.endsWith("/opening") && request.method === "POST") {
        opening = { status: "DRAFT" }
        return Response.json(
          {
            tenant_id: TENANT,
            fiscal_year_id: FY_ID,
            entry_id: "entry-an-fictive",
            status: "DRAFT",
            journal_code: "AN",
            entry_date: "2026-01-01",
            total_debit_xof: "100000",
            total_credit_xof: "100000",
            line_count: 2,
          },
          { status: 201 },
        )
      }
      if (path.endsWith("/opening/post")) {
        opening = { status: "POSTED" }
        return Response.json({
          tenant_id: TENANT,
          fiscal_year_id: FY_ID,
          entry_id: "entry-an-fictive",
          status: "POSTED",
          journal_code: "AN",
          entry_date: "2026-01-01",
          total_xof: "100000",
        })
      }
      if (path.endsWith("/close")) {
        status = "CLOSED"
        return Response.json({
          tenant_id: TENANT,
          fiscal_year: fiscalYear("CLOSED", opening),
          acknowledged_warnings: JSON.parse(body).acknowledged_warnings,
        })
      }
      if (path.endsWith("/reopen")) {
        status = "OPEN"
        return Response.json({
          tenant_id: TENANT,
          fiscal_year: fiscalYear("OPEN", opening),
        })
      }
      return Response.json({ error: "not found" }, { status: 404 })
    }),
  )
  render(
    <QueryClientProvider
      client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}
    >
      <MemoryRouter initialEntries={["/exercice"]}>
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

test("helpers : proposition d'année courante, écrans cibles", () => {
  expect(proposedFiscalYear(new Date(2026, 5, 15))).toEqual({
    label: "Exercice 2026",
    startDate: "2026-01-01",
    endDate: "2026-12-31",
  })
  expect(fiscalControlScreenPath("cloture")).toBe("/cloture")
  expect(fiscalControlScreenPath("ledger")).toBe("/ledger")
  expect(fiscalControlScreenPath("reconciliation")).toBe("/reconciliation")
})

test("aucun exercice : proposition modifiable, ouverture, contrôles cliquables", async () => {
  const requests = mockApi()
  expect(await screen.findByText("Aucun exercice déclaré pour ce dossier.")).toBeTruthy()
  const year = new Date().getFullYear()
  expect(
    (screen.getByLabelText("Libellé") as HTMLInputElement).value,
  ).toBe(`Exercice ${year}`)
  await userEvent.click(
    screen.getByRole("button", { name: "Ouvrir l'exercice" }),
  )
  expect(await screen.findByText(/Mois encore ouverts/)).toBeTruthy()
  expect(
    requests.some(
      (request) =>
        request.method === "POST" && request.path.endsWith("/fiscal-years"),
    ),
  ).toBe(true)
  expect(
    screen.getByRole("link", { name: /Ouvrir Clôture/ }).getAttribute("href"),
  ).toBe("/cloture")
  expect(
    screen.getByRole("link", { name: /Ouvrir Grand livre/ }).getAttribute("href"),
  ).toBe("/ledger")
  expect(
    screen
      .getByRole("link", { name: /Ouvrir Rapprochement/ })
      .getAttribute("href"),
  ).toBe("/reconciliation")
  // Mois ouverts : clôture désactivée.
  const close = screen.getByRole("button", { name: "Clôturer l'exercice" })
  expect((close as HTMLButtonElement).disabled).toBe(true)
})

test("import : écart exact, ligne refusée, brouillon puis comptabilisation", async () => {
  const requests = mockApi({ declared: true })
  expect(await screen.findByText(/À-nouveaux — Exercice 2026/)).toBeTruthy()
  const textarea = screen.getByLabelText(/Ou collez le CSV/)
  fireEvent.change(textarea, { target: { value:     "compte;libelle;debit;credit\n521;Banque;100001;\n401;Fournisseurs;;100000" } })
  await userEvent.click(
    screen.getByRole("button", { name: "Aperçu de l'import" }),
  )
  expect(await screen.findByText(/écart exact de/)).toBeTruthy()
  expect(screen.getAllByText(/1 XOF/).length).toBeGreaterThan(0)
  const create = screen.getByRole("button", {
    name: "Créer le brouillon d'à-nouveaux",
  })
  expect((create as HTMLButtonElement).disabled).toBe(true)
  // Ligne refusée numérotée.
  fireEvent.change(textarea, { target: { value:     "compte;libelle;debit;credit\n999;Inconnu;100;\n401;Fournisseurs;;100" } })
  await userEvent.click(
    screen.getByRole("button", { name: "Aperçu de l'import" }),
  )
  expect(await screen.findByText("ligne 2 : compte 999 inconnu")).toBeTruthy()
  expect((create as HTMLButtonElement).disabled).toBe(true)
  // Équilibré : aperçu valide, brouillon, comptabilisation explicite.
  fireEvent.change(textarea, { target: { value:     "compte;libelle;debit;credit\n521;Banque;100000;\n401;Fournisseurs;;100000" } })
  await userEvent.click(
    screen.getByRole("button", { name: "Aperçu de l'import" }),
  )
  expect(await screen.findByText(/Aperçu équilibré/)).toBeTruthy()
  expect((create as HTMLButtonElement).disabled).toBe(false)
  await userEvent.click(create)
  const post = await screen.findByRole("button", {
    name: "Comptabiliser les à-nouveaux",
  })
  expect(screen.getByText(/en brouillon, pas encore comptabilisés/)).toBeTruthy()
  await userEvent.click(post)
  expect(await screen.findByText(/À-nouveaux comptabilisés/)).toBeTruthy()
  expect(
    requests.filter((request) => request.path.endsWith("/opening")).length,
  ).toBe(1)
  expect(
    requests.filter((request) => request.path.endsWith("/opening/post")).length,
  ).toBe(1)
})

test("clôture sans à-nouveaux : acquittement explicite, puis réouverture motivée", async () => {
  const requests = mockApi({ declared: true, openMonths: 0 })
  expect((await screen.findAllByText(/Aucun à-nouveau comptabilisé/)).length).toBeGreaterThan(0)
  const close = screen.getByRole("button", { name: "Clôturer l'exercice" })
  expect((close as HTMLButtonElement).disabled).toBe(true)
  await userEvent.click(screen.getByRole("checkbox"))
  expect((close as HTMLButtonElement).disabled).toBe(false)
  await userEvent.click(close)
  expect((await screen.findAllByText(/Exercice clôturé/)).length).toBeGreaterThan(0)
  const closeRequest = requests.find((request) => request.path.endsWith("/close"))
  expect(JSON.parse(closeRequest?.body ?? "{}").acknowledged_warnings).toEqual([
    "NO_OPENING_ENTRY",
  ])
  const reopen = screen.getByRole("button", { name: "Rouvrir l'exercice" })
  expect((reopen as HTMLButtonElement).disabled).toBe(true)
  await userEvent.type(
    screen.getByLabelText(/Motif de réouverture/),
    "à-nouveau à corriger",
  )
  expect((reopen as HTMLButtonElement).disabled).toBe(false)
  await userEvent.click(reopen)
  await vi.waitFor(() =>
    expect(requests.some((request) => request.path.endsWith("/reopen"))).toBe(
      true,
    ),
  )
})
