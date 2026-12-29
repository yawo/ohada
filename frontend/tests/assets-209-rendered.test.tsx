// Immobilisations #209 rendu : registre et totaux du parc,
// contrôle registre/grand livre en avertissement, fiche et
// échéancier, dotation du mois (aperçu, brouillon,
// comptabilisation), refus 409 affiché, cession avec VNC et
// résultat montrés avant le geste. Fixtures = réponses du test
// backend assets_depreciation_disposal_full_cycle (dossier
// fictif), API mockée au contrat, interface réelle.
import { QueryClient, QueryClientProvider } from "@tanstack/react-query"
import { cleanup, fireEvent, render, screen } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { MemoryRouter } from "react-router-dom"
import { afterEach, expect, test, vi } from "vitest"
import { resetApiClient } from "../src/api/client.ts"
import { clearToken, setApiConfig } from "../src/api/config.ts"
import App from "../src/App.tsx"
import { disposalPreview, type Asset } from "../src/features/assets/assets.ts"

const TENANT = "tenant-b"
const ASSET_ID = "asset-machine-fictive"

function asset(disposed: "none" | "draft" | "posted"): Asset {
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
    status: disposed === "posted" ? "DISPOSED" : "IN_SERVICE",
    disposed_on: disposed === "none" ? null : "2026-04-16",
    disposal_price_xof: disposed === "none" ? null : "900000",
    disposal_settlement_account_code: disposed === "none" ? null : "521",
    disposal_entry_id: disposed === "none" ? null : "entry-cession-fictive",
    disposal_entry_status:
      disposed === "none" ? null : disposed === "draft" ? "DRAFT" : "POSTED",
    disposal_accumulated_xof: disposed === "none" ? null : "304839",
    disposal_net_book_value_xof: disposed === "none" ? null : "895161",
    disposal_result_xof: disposed === "none" ? null : "4839",
    accumulated_depreciation_xof: "54839",
    net_book_value_xof: disposed === "posted" ? "0" : "1145161",
    created_at: "2026-01-15T09:00:00Z",
    updated_at: "2026-01-15T09:00:00Z",
    created_by: "hitl-b",
  }
}

function schedule() {
  return [
    {
      period: "2026-01",
      entry_date: "2026-01-31",
      days_in_service: 17,
      days_in_month: 31,
      amount_xof: "54839",
      cumulative_xof: "54839",
      net_book_value_xof: "1145161",
      generation_status: "POSTED",
      entry_id: "entry-dotation-fictive",
      generated_amount_xof: "54839",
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
  ]
}

function mockApi(options: { generateConflict?: boolean } = {}) {
  setApiConfig("ohada_test", "https://assets.invalid")
  resetApiClient()
  let monthStatus: "PREVIEW" | "DRAFT" | "POSTED" = "PREVIEW"
  let disposed: "none" | "draft" | "posted" = "none"
  const requests: { method: string; path: string }[] = []
  const month = () => ({
    tenant_id: TENANT,
    period: "2026-01",
    entry_date: "2026-01-31",
    status: monthStatus,
    entry_id: monthStatus === "PREVIEW" ? null : "entry-dotation-fictive",
    journal_code: monthStatus === "PREVIEW" ? null : "OD",
    reversed_entry_id: null,
    total_xof: "54839",
    lines: [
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
    ],
    excluded: [],
    by_depreciation_account: [{ account_code: "284", total_xof: "54839" }],
  })
  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const request =
        input instanceof Request ? input : new Request(input, init)
      const path = new URL(request.url).pathname
      requests.push({ method: request.method, path })
      if (path === "/me")
        return Response.json({
          tenant_id: TENANT,
          actor: "hitl-b",
          scopes: ["read", "hitl"],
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
      if (path === `/tenants/${TENANT}/assets` && request.method === "GET")
        return Response.json({
          tenant_id: TENANT,
          assets: [asset(disposed)],
          total_count: 1,
          next_cursor: null,
          totals: {
            in_service_count: disposed === "posted" ? 0 : 1,
            gross_xof: disposed === "posted" ? "0" : "1200000",
            accumulated_depreciation_xof:
              disposed === "posted" ? "0" : "54839",
            net_book_value_xof: disposed === "posted" ? "0" : "1145161",
          },
        })
      if (path === `/tenants/${TENANT}/assets/controls`)
        return Response.json({
          tenant_id: TENANT,
          controls: [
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
          ],
        })
      if (path === `/tenants/${TENANT}/assets/${ASSET_ID}`)
        return Response.json({
          tenant_id: TENANT,
          asset: asset(disposed),
          schedule: schedule(),
        })
      if (path === `/tenants/${TENANT}/depreciations/2026-01`) {
        if (request.method === "GET") return Response.json(month())
        if (options.generateConflict)
          return Response.json(
            {
              error:
                "depreciation_already_generated: dotations de 2026-01 déjà générées par l'écriture entry-dotation-fictive (DRAFT)",
              code: "depreciation_already_generated",
            },
            { status: 409 },
          )
        monthStatus = "DRAFT"
        return Response.json(month(), { status: 201 })
      }
      if (path === `/tenants/${TENANT}/depreciations/2026-01/post`) {
        monthStatus = "POSTED"
        return Response.json(month())
      }
      if (path === `/tenants/${TENANT}/assets/${ASSET_ID}/disposal`) {
        disposed = "draft"
        return Response.json(
          {
            tenant_id: TENANT,
            asset: asset(disposed),
            entry_id: "entry-cession-fictive",
            entry_status: "DRAFT",
            journal_code: "OD",
            entry_date: "2026-04-16",
            lines: [],
          },
          { status: 201 },
        )
      }
      if (path === `/tenants/${TENANT}/assets/${ASSET_ID}/disposal/post`) {
        disposed = "posted"
        return Response.json({
          tenant_id: TENANT,
          asset: asset(disposed),
          entry_id: "entry-cession-fictive",
          entry_status: "POSTED",
          lines: [],
        })
      }
      return Response.json({ error: `route non mockée ${path}` }, { status: 404 })
    }),
  )
  return requests
}

function renderApp() {
  const queryClient = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  })
  return render(
    <QueryClientProvider client={queryClient}>
      <MemoryRouter initialEntries={["/immobilisations"]}>
        <App />
      </MemoryRouter>
    </QueryClientProvider>,
  )
}

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
  clearToken()
})

test("disposalPreview miroir exact du prorata serveur", () => {
  expect(disposalPreview(asset("none"), "2026-04-16", "900000")).toEqual({
    accumulated: "304839",
    netBookValue: "895161",
    result: "4839",
  })
  expect(disposalPreview(asset("none"), "2026-01-15", "0")).toEqual({
    accumulated: "0",
    netBookValue: "1200000",
    result: "-1200000",
  })
})

test("registre, fiche, dotation et cession rendus", async () => {
  const user = userEvent.setup()
  mockApi()
  renderApp()

  // Registre, totaux et avertissement de contrôle.
  expect(await screen.findByText("Parc en service")).toBeTruthy()
  expect(screen.getByText("Avertissement")).toBeTruthy()
  expect(screen.getByText(/Écart registre \/ grand livre/)).toBeTruthy()
  expect(screen.getAllByText("1 200 000 XOF").length).toBeGreaterThan(0)

  // Fiche et échéancier.
  await user.click(screen.getByRole("button", { name: "Machine fictive" }))
  expect(await screen.findByText("Fiche immobilisation")).toBeTruthy()
  expect(screen.getByText("17/31")).toBeTruthy()
  expect(screen.getAllByText("54 839 XOF").length).toBeGreaterThan(0)

  // Dotation du mois : aperçu, brouillon, comptabilisation.
  const periodInput = screen.getByLabelText(/Mois \(AAAA-MM\)/)
  fireEvent.change(periodInput, { target: { value: "2026-01" } })
  expect(await screen.findByText(/Aperçu \(rien n'est écrit\)/)).toBeTruthy()
  await user.click(
    screen.getByRole("button", { name: "Générer le brouillon" }),
  )
  expect(await screen.findByText(/Brouillon OD du 31\/01\/2026/)).toBeTruthy()
  await user.click(
    screen.getByRole("button", { name: "Comptabiliser la dotation" }),
  )
  expect(await screen.findByText(/Comptabilisée le 31\/01\/2026/)).toBeTruthy()

  // Cession : VNC et résultat avant le geste, brouillon, poste.
  fireEvent.change(screen.getByLabelText(/Date de cession/), {
    target: { value: "16/04/2026" },
  })
  await user.type(screen.getByLabelText(/Prix de cession/), "900000")
  await user.type(screen.getByLabelText(/Compte de règlement/), "521")
  expect(await screen.findByText("895 161 XOF")).toBeTruthy()
  expect(screen.getByText("4 839 XOF")).toBeTruthy()
  expect(screen.getByText(/À cette date : cumul/)).toBeTruthy()
  await user.click(
    screen.getByRole("button", { name: "Créer le brouillon de cession" }),
  )
  expect(await screen.findByText(/Cession en brouillon/)).toBeTruthy()
  await user.click(
    screen.getByRole("button", { name: "Comptabiliser la cession" }),
  )
  expect(await screen.findByText(/Cession comptabilisée/)).toBeTruthy()
})

test("refus 409 de génération affiché nommé", async () => {
  const user = userEvent.setup()
  mockApi({ generateConflict: true })
  renderApp()
  const periodInput = await screen.findByLabelText(/Mois \(AAAA-MM\)/)
  fireEvent.change(periodInput, { target: { value: "2026-01" } })
  expect(await screen.findByText(/Aperçu \(rien n'est écrit\)/)).toBeTruthy()
  await user.click(
    screen.getByRole("button", { name: "Générer le brouillon" }),
  )
  expect(
    await screen.findByText(/depreciation_already_generated/),
  ).toBeTruthy()
})
