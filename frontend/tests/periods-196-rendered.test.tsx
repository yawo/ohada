// Clôture #196 rendu : liste des mois, contrôles cliquables,
// bouton désactivé si bloquant, acquittement explicite des
// avertissements, clôture, réouverture settings avec motif,
// téléchargements du paquet. Fixtures = réponses du test backend
// period_close_full_cycle (janvier 2026 fictif, tenant-b).
import { QueryClient, QueryClientProvider } from "@tanstack/react-query"
import { cleanup, render, screen, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { MemoryRouter } from "react-router-dom"
import { afterEach, expect, test, vi } from "vitest"
import { resetApiClient } from "../src/api/client.ts"
import { clearToken, setApiConfig } from "../src/api/config.ts"
import App from "../src/App.tsx"
import {
  controlScreenPath,
  periodLabel,
  presentBlocking,
  presentWarnings,
  type PeriodControl,
} from "../src/features/periods/periods.ts"

const TENANT = "tenant-b"

function period(status: "OPEN" | "CLOSED") {
  return {
    period: "2026-01",
    period_start: "2026-01-01",
    period_end: "2026-01-31",
    status,
    pending_hitl_count: 0,
    draft_count: 0,
    unposted_count: 0,
    closed_at: status === "CLOSED" ? "2026-02-02T10:00:00Z" : null,
    closed_by: status === "CLOSED" ? "settings-b" : null,
    closed_note: null,
    reopened_at: null,
    reopened_by: null,
    reopen_note: null,
  }
}

const CONTROLS_BLOCKED: PeriodControl[] = [
  { code: "HITL_OPEN", severity: "BLOCKING", count: 1, screen: "hitl", items: ["task-tenant-b"] },
  { code: "UNPOSTED_ENTRIES", severity: "BLOCKING", count: 1, screen: "ledger", items: ["entry-tenant-b"] },
  { code: "UNMATCHED_STATEMENT_LINES", severity: "WARNING", count: 2, screen: "reconciliation", items: ["sl-1-tenant-b", "sl-2-tenant-b"] },
  { code: "NO_OPENING_ENTRY", severity: "WARNING", count: 1, screen: "ledger", items: [] },
  { code: "UNVERIFIED_VAT_MAPPINGS", severity: "WARNING", count: 0, screen: "reports", items: [] },
  { code: "VAT_SITUATION_UNDECLARED", severity: "WARNING", count: 1, screen: "settings", items: [] },
]
const CONTROLS_CLEAR: PeriodControl[] = CONTROLS_BLOCKED.map((control) =>
  control.severity === "BLOCKING" ? { ...control, count: 0, items: [] } : control,
)

function mockApi(options: { blocked?: boolean; closed?: boolean } = {}) {
  setApiConfig("ohada_test", "https://periods.invalid")
  resetApiClient()
  let status: "OPEN" | "CLOSED" = options.closed ? "CLOSED" : "OPEN"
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
          scopes: ["read", "settings"],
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
      if (path === `/tenants/${TENANT}/periods`)
        return Response.json({
          tenant_id: TENANT,
          from: "2026-01",
          to: "2026-01",
          periods: [period(status)],
        })
      if (path === `/tenants/${TENANT}/periods/2026-01/controls`)
        return Response.json({
          tenant_id: TENANT,
          period: "2026-01",
          period_start: "2026-01-01",
          period_end: "2026-01-31",
          status,
          can_close: !options.blocked && status === "OPEN",
          controls: options.blocked ? CONTROLS_BLOCKED : CONTROLS_CLEAR,
        })
      if (path === `/tenants/${TENANT}/periods/2026-01/package`)
        return Response.json({
          tenant_id: TENANT,
          country_code: "TG",
          period: "2026-01",
          period_start: "2026-01-01",
          period_end: "2026-01-31",
          status,
          pack_id: "tg-2026-v2-2",
          pack_version: "2.2.0",
          pack_content_hash: "sha256:fictif",
          thresholds: {
            hitl_amount_threshold_xof: "1000000",
            hitl_confidence_threshold_bp: 8500,
            reconciliation_date_window_days: 3,
          },
          entry_count: 3,
          trial_balance: { total_debit_xof: "54100", total_credit_xof: "54100" },
          vat_net_xof: "0",
          withholdings: [],
          withholding_total_xof: "0",
          closed_by: status === "CLOSED" ? "settings-b" : null,
          closed_at: status === "CLOSED" ? "2026-02-02T10:00:00Z" : null,
          exports: [
            {
              kind: "trial_balance_csv",
              label: "Balance générale (CSV)",
              url: `/tenants/${TENANT}/reports/trial-balance?from=2026-01-01&to=2026-01-31`,
            },
            {
              kind: "vat_csv",
              label: "État TVA (CSV)",
              url: `/tenants/${TENANT}/reports/vat?from=2026-01-01&to=2026-01-31`,
            },
            {
              kind: "withholdings_csv",
              label: "Récap retenues (CSV)",
              url: `/tenants/${TENANT}/withholdings?from=2026-01-01&to=2026-01-31&format=csv`,
            },
          ],
        })
      if (path === `/tenants/${TENANT}/periods/2026-01/close`) {
        status = "CLOSED"
        return Response.json({
          tenant_id: TENANT,
          period: period("CLOSED"),
          acknowledged_warnings: JSON.parse(body).acknowledged_warnings,
        })
      }
      if (path === `/tenants/${TENANT}/periods/2026-01/reopen`) {
        status = "OPEN"
        return Response.json({ tenant_id: TENANT, period: period("OPEN") })
      }
      if (path === `/tenants/${TENANT}/reports/trial-balance`)
        return Response.json({
          tenant_id: TENANT,
          country_code: "TG",
          from: "2026-01-01",
          to: "2026-01-31",
          accounts: [],
          total_debit_xof: "54100",
          total_credit_xof: "54100",
          has_opening_entry: false,
        })
      return Response.json({ error: "not found" }, { status: 404 })
    }),
  )
  render(
    <QueryClientProvider
      client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}
    >
      <MemoryRouter initialEntries={["/cloture"]}>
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

test("helpers : libellés, écrans cibles, sévérités présentes", () => {
  expect(periodLabel("2026-01")).toContain("janvier")
  expect(controlScreenPath("hitl")).toBe("/invoices")
  expect(controlScreenPath("reconciliation")).toBe("/reconciliation")
  expect(presentBlocking(CONTROLS_BLOCKED)).toHaveLength(2)
  expect(presentWarnings(CONTROLS_BLOCKED).map((c) => c.code)).toEqual([
    "UNMATCHED_STATEMENT_LINES",
    "NO_OPENING_ENTRY",
    "VAT_SITUATION_UNDECLARED",
  ])
})

test("bloquant présent : bouton désactivé, contrôles cliquables", async () => {
  mockApi({ blocked: true })
  expect(await screen.findByText("Clôture du mois")).toBeTruthy()
  expect(await screen.findByText(/Pièces HITL ouvertes/)).toBeTruthy()
  expect(screen.getByText("task-tenant-b")).toBeTruthy()
  const hitlLink = screen.getByRole("link", { name: /Ouvrir Factures \/ HITL/ })
  expect(hitlLink.getAttribute("href")).toBe("/invoices")
  const button = screen.getByRole("button", { name: "Clôturer le mois" })
  expect((button as HTMLButtonElement).disabled).toBe(true)
  expect(screen.getByText(/contrôle bloquant/)).toBeTruthy()
})

test("acquittement explicite puis clôture, paquet et téléchargement", async () => {
  const requests = mockApi()
  const createObjectUrl = vi.fn(() => "blob:fictif")
  Object.defineProperty(URL, "createObjectURL", {
    value: createObjectUrl,
    configurable: true,
  })
  Object.defineProperty(URL, "revokeObjectURL", {
    value: vi.fn(),
    configurable: true,
  })
  expect(await screen.findByText(/Paquet du mois/)).toBeTruthy()
  expect(await screen.findByText(/54\s?100/)).toBeTruthy()
  const button = await screen.findByRole("button", { name: "Clôturer le mois" })
  // Avertissements non acquittés : bouton désactivé.
  expect((button as HTMLButtonElement).disabled).toBe(true)
  for (const checkbox of screen.getAllByRole("checkbox")) {
    await userEvent.click(checkbox)
  }
  expect((button as HTMLButtonElement).disabled).toBe(false)
  await userEvent.click(button)
  expect(await screen.findByText(/Mois clôturé/)).toBeTruthy()
  const close = requests.find((request) => request.path.endsWith("/close"))
  expect(JSON.parse(close?.body ?? "{}").acknowledged_warnings).toEqual([
    "UNMATCHED_STATEMENT_LINES",
    "NO_OPENING_ENTRY",
    "VAT_SITUATION_UNDECLARED",
  ])
  // Téléchargement balance du paquet : endpoint États relu.
  await userEvent.click(
    screen.getByRole("button", { name: /Balance générale \(CSV\)/ }),
  )
  await vi.waitFor(() =>
    expect(
      requests.some((request) => request.path.endsWith("/reports/trial-balance")),
    ).toBe(true),
  )
  expect(createObjectUrl).toHaveBeenCalled()
})

test("mois clôturé : réouverture settings avec motif obligatoire", async () => {
  const requests = mockApi({ closed: true })
  expect(await screen.findByText(/Mois clôturé/)).toBeTruthy()
  const button = screen.getByRole("button", { name: "Réouvrir le mois" })
  expect((button as HTMLButtonElement).disabled).toBe(true)
  const withinForm = within(document.body)
  await userEvent.type(
    withinForm.getByLabelText(/Motif de réouverture/),
    "pièce tardive",
  )
  expect((button as HTMLButtonElement).disabled).toBe(false)
  await userEvent.click(button)
  await vi.waitFor(() =>
    expect(requests.some((request) => request.path.endsWith("/reopen"))).toBe(true),
  )
  const reopen = requests.find((request) => request.path.endsWith("/reopen"))
  expect(JSON.parse(reopen?.body ?? "{}").note).toBe("pièce tardive")
})
