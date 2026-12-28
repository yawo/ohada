// Écran Retenues TG (#192) rendu : récap mensuel art. 99/98,
// détail fournisseur, attestation + annexe nominative, marquage
// cabinet des tiers. API mockée au contrat, données fictives.
import { QueryClient, QueryClientProvider } from "@tanstack/react-query"
import { cleanup, render, screen } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { MemoryRouter } from "react-router-dom"
import { afterEach, expect, test, vi } from "vitest"
import { resetApiClient } from "../src/api/client.ts"
import { clearToken, setApiConfig } from "../src/api/config.ts"
import App from "../src/App.tsx"

const TENANT = "cabinet-fictif-tg"

function mockApi() {
  setApiConfig("ohada_test", "https://retenues.invalid")
  resetApiClient()
  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const request = input instanceof Request ? input : new Request(input, init)
      const path = new URL(request.url).pathname
      if (path === "/me")
        return Response.json({
          tenant_id: TENANT,
          actor: "admin",
          scopes: ["read", "hitl", "settings"],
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
      if (path === `/tenants/${TENANT}/withholdings`)
        return Response.json({
          from: "2026-06-01",
          to: "2026-06-30",
          months: [
            {
              month: "2026-06",
              nature: "ART99",
              article: "99",
              base_xof: "100000",
              total_xof: "20000",
              deadline: "2026-07-15",
            },
            {
              month: "2026-06",
              nature: "ART98",
              article: "98",
              base_xof: "50000",
              total_xof: "10000",
              deadline: "2026-07-31",
            },
          ],
          suppliers: [
            {
              month: "2026-06",
              nature: "ART99",
              rule_id: "TG_WITHHOLDING_ART99_20",
              article: "99",
              third_party_id: "tp-fictif",
              supplier_name: "Prestataire Fictif",
              rate_bp: 2000,
              base_xof: "100000",
              amount_xof: "20000",
              deadline: "2026-07-15",
              annexe_nominative_required: true,
            },
          ],
          total_xof: "30000",
        })
      if (path === `/tenants/${TENANT}/third-parties`)
        return Response.json({
          third_parties: [
            {
              id: "tp-fictif",
              kind: "SUPPLIER",
              name: "Prestataire Fictif",
              tax_id: null,
              is_resident: true,
              withholding_subject: true,
            },
          ],
        })
      if (path === `/tenants/${TENANT}/withholdings/attestation`)
        return Response.json({
          cabinet_name: "Cabinet Fictif",
          supplier: { id: "tp-fictif", name: "Prestataire Fictif", tax_id: null },
          from: "2026-06-01",
          to: "2026-06-30",
          lines: [
            {
              month: "2026-06",
              nature: "ART99",
              rule_id: "TG_WITHHOLDING_ART99_20",
              article: "99",
              article_reference:
                "Article 99 du Livre des procédures fiscales (Togo)",
              rate_bp: 2000,
              base_xof: "100000",
              amount_xof: "20000",
              remittance_deadline: "2026-07-15",
              annexe_nominative_required: true,
            },
          ],
          total_base_xof: "100000",
          total_amount_xof: "20000",
          annexe_nominative: [
            {
              entry_id: "entry-fictive",
              entry_date: "2026-06-15",
              supplier_name: "Prestataire Fictif",
              base_xof: "100000",
              rate_bp: 2000,
              amount_xof: "20000",
              deadline: "2026-07-15",
            },
          ],
        })
      return Response.json({ error: "not found" }, { status: 404 })
    }),
  )
}

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
  resetApiClient()
  clearToken()
})

test("récap, attestation, annexe et marquage cabinet", async () => {
  mockApi()
  render(
    <QueryClientProvider
      client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}
    >
      <MemoryRouter initialEntries={["/withholdings"]}>
        <App />
      </MemoryRouter>
    </QueryClientProvider>,
  )
  expect(
    await screen.findByRole("heading", { name: /Retenues à la source/ }),
  ).toBeTruthy()
  expect(await screen.findByText(/Art\. 99 LPF \(résidents\)/)).toBeTruthy()
  expect(screen.getByText(/Art\. 98 LPF \(non-résidents\)/)).toBeTruthy()
  expect(screen.getAllByText("2026-07-15").length).toBeGreaterThan(0)
  expect(screen.getByText("2026-07-31")).toBeTruthy()
  expect(screen.getByText(/Annexe nominative obligatoire/)).toBeTruthy()
  expect(screen.getByRole("button", { name: "Exporter le CSV" })).toBeTruthy()
  // Marquage cabinet visible.
  expect(screen.getByText(/Assujetti à la retenue/)).toBeTruthy()
  // Attestation après choix du fournisseur.
  const user = userEvent.setup()
  await user.selectOptions(
    screen.getByLabelText("Fournisseur"),
    "tp-fictif",
  )
  expect(
    await screen.findByRole("heading", {
      name: "Attestation de retenue à la source",
    }),
  ).toBeTruthy()
  expect(
    screen.getByText(/Article 99 du Livre des procédures fiscales/),
  ).toBeTruthy()
  expect(
    screen.getByRole("heading", { name: /Annexe nominative/ }),
  ).toBeTruthy()
})
