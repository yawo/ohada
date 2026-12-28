// Déclaration TVA #201 rendue : onglet/écran TVA sous États,
// provisoire/arrêtée, totaux et ventilation (règle inconnue),
// registre filtrable, formulaire de dépôt (un seul envoi),
// écart après correction, non-assujetti, erreurs. Fixtures =
// réponses du test backend vat_declaration_full_cycle (février
// 2026 fictif, tenant-b TG). API mockée au contrat, App réelle.
import { QueryClient, QueryClientProvider } from "@tanstack/react-query"
import { cleanup, render, screen, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { MemoryRouter } from "react-router-dom"
import { afterEach, expect, test, vi } from "vitest"
import { resetApiClient } from "../src/api/client.ts"
import { clearToken, setApiConfig } from "../src/api/config.ts"
import App from "../src/App.tsx"

const TENANT = "tenant-b"

function declaration(options: {
  final?: boolean
  filed?: boolean
  drift?: boolean
  nonLiable?: boolean
} = {}) {
  const filing = options.filed
    ? {
        id: "filing-1",
        filed_at: "2026-03-12",
        filed_by: "hitl-b",
        reference: "OTR-FICTIF-2",
        note: null,
        totals: {
          collected_xof: "36000",
          recoverable_total_xof: "10800",
          prior_credit_xof: "9000",
          net_due_xof: "16200",
          credit_to_carry_xof: "0",
        },
        created_at: "2026-03-12T10:00:00Z",
        revoked_at: null,
        revoked_by: null,
        revoke_note: null,
        drift: options.drift
          ? {
              has_drift: true,
              differences: [
                {
                  field: "net_due_xof",
                  filed_xof: "16200",
                  current_xof: "25200",
                  gap_xof: "9000",
                },
              ],
            }
          : { has_drift: false, differences: [] },
      }
    : null
  return {
    tenant_id: TENANT,
    tenant_name: "Cabinet fictif TG",
    period: "2026-02",
    period_start: "2026-02-01",
    period_end: "2026-02-28",
    status: options.final ? "FINAL" : "PROVISIONAL",
    period_status: options.final ? "CLOSED" : "OPEN",
    country_code: "TG",
    pack_id: "tg-2026-v2-2",
    pack_version: "2.2.0",
    pack_content_hash: "sha256:fictif",
    vat_liable: options.nonLiable ? false : true,
    vat_liable_label: options.nonLiable ? "non assujetti" : "assujetti",
    totals: {
      collected_xof: options.drift ? "45000" : "36000",
      collected_role: {
        role: "VAT_COLLECTED",
        account_code: "4431",
        label: "TVA facturée sur ventes",
        verified: true,
        amount_xof: options.drift ? "45000" : "36000",
        base_xof: "200000",
        base_complete: true,
      },
      recoverable_total_xof: "10800",
      recoverable_by_nature: [
        {
          role: "VAT_RECOVERABLE_PURCHASES",
          account_code: "4452",
          label: "TVA récupérable sur achats",
          verified: true,
          amount_xof: "10800",
          base_xof: "60000",
          base_complete: true,
        },
      ],
      prior_credit_xof: "9000",
      prior_credit_account_code: "4449",
      prior_credit_account_label: "État, crédit de TVA à reporter",
      prior_credit_origin: {
        kind: "CREDIT_ACCOUNT_BALANCE",
        as_of: "2026-01-31",
        previous_period: "2026-01",
        previous_period_credit_to_carry_xof: "9000",
        booked: true,
        unbooked_credit_xof: "0",
        excess_credit_xof: "0",
      },
      net_before_prior_credit_xof: "25200",
      net_due_xof: options.drift ? "25200" : "16200",
      credit_to_carry_xof: "0",
      side: "DUE",
      net_account_code: "4441",
      net_account_label: "État, TVA due",
    },
    rate_split: [
      {
        direction: "COLLECTED",
        role: "VAT_COLLECTED",
        account_code: "4431",
        account_label: "TVA facturée sur ventes",
        tax_rule_id: "TG_VAT_STANDARD",
        rate_bp: 1800,
        rule_verified: true,
        unknown_rule: false,
        base_xof: "200000",
        base_complete: true,
        amount_xof: "36000",
        line_count: 1,
      },
      {
        direction: "DEDUCTIBLE",
        role: "VAT_RECOVERABLE_PURCHASES",
        account_code: "4452",
        account_label: "TVA récupérable sur achats",
        tax_rule_id: null,
        rate_bp: null,
        rule_verified: null,
        unknown_rule: true,
        base_xof: "10000",
        base_complete: true,
        amount_xof: "1800",
        line_count: 1,
      },
    ],
    register_line_count: 3,
    controls: [
      {
        code: "UNKNOWN_TAX_RULE",
        severity: "WARNING",
        count: 1,
        screen: "ledger",
        items: ["v201-feb-unknown"],
      },
    ],
    proposed_carry_entry: null,
    latest_filing: filing,
    filings: filing ? [filing] : [],
  }
}

const REGISTER_ROWS = [
  {
    id: "v201-feb-sale:3",
    entry_id: "v201-feb-sale",
    entry_date: "2026-02-05",
    description: "Vente fictive",
    document_id: null,
    invoice_reference: "FACT-FICTIVE-1",
    third_party_id: "tp-supplier-tenant-b",
    third_party_name: "Client Fictif",
    base_xof: "200000",
    rate_bp: 1800,
    tax_rule_id: "TG_VAT_STANDARD",
    rule_verified: true,
    unknown_rule: false,
    amount_xof: "36000",
    direction: "COLLECTED",
    role: "VAT_COLLECTED",
    account_code: "4431",
    account_label: "TVA facturée sur ventes",
    mapping_verified: true,
    verified: true,
    reverses_entry_id: null,
  },
  {
    id: "v201-feb-unknown:2",
    entry_id: "v201-feb-unknown",
    entry_date: "2026-02-12",
    description: "Achat fictif",
    document_id: null,
    invoice_reference: null,
    third_party_id: "tp-supplier-tenant-b",
    third_party_name: "Fournisseur test",
    base_xof: "10000",
    rate_bp: null,
    tax_rule_id: "REGLE_INCONNUE",
    rule_verified: null,
    unknown_rule: true,
    amount_xof: "1800",
    direction: "DEDUCTIBLE",
    role: "VAT_RECOVERABLE_PURCHASES",
    account_code: "4452",
    account_label: "TVA récupérable sur achats",
    mapping_verified: true,
    verified: false,
    reverses_entry_id: null,
  },
]

function mockApi(options: Parameters<typeof declaration>[0] & { fail?: boolean } = {}) {
  setApiConfig("ohada_test", "https://vat.invalid")
  resetApiClient()
  let filed = options.filed ?? false
  const requests: { method: string; path: string; body: string }[] = []
  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const request = input instanceof Request ? input : new Request(input, init)
      const url = new URL(request.url)
      const path = url.pathname
      const body =
        request.method === "POST" || request.method === "DELETE"
          ? await request.clone().text()
          : ""
      requests.push({ method: request.method, path, body })
      if (path === "/me")
        return Response.json({
          tenant_id: TENANT,
          actor: "hitl-b",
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
      if (options.fail && path.includes("/vat/declarations/"))
        return Response.json({ error: "panne fictive" }, { status: 500 })
      if (path.endsWith("/register")) {
        const direction = url.searchParams.get("direction")
        const rows = direction
          ? REGISTER_ROWS.filter((row) => row.direction === direction)
          : REGISTER_ROWS
        return Response.json({
          tenant_id: TENANT,
          period: "2026-02",
          rows,
          total_count: rows.length,
          next_cursor: null,
        })
      }
      if (path.endsWith("/filing") && request.method === "POST") {
        filed = true
        return Response.json(declaration({ ...options, filed: true }))
      }
      if (path.includes("/vat/declarations/"))
        return Response.json(declaration({ ...options, filed }))
      return Response.json({ error: "not found" }, { status: 404 })
    }),
  )
  render(
    <QueryClientProvider
      client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}
    >
      <MemoryRouter initialEntries={["/etats/tva?period=2026-02"]}>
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

test("arrêtée : totaux, ventilation, registre filtrable, dépôt en un seul envoi", async () => {
  const requests = mockApi({ final: true })
  expect(
    await screen.findByText(/Déclaration arrêtée — mois clôturé/),
  ).toBeTruthy()
  const printable = screen.getByLabelText("Déclaration imprimable")
  expect(within(printable).getByText(/TVA nette due/)).toBeTruthy()
  expect(within(printable).getByText(/16 200 XOF/)).toBeTruthy()
  expect(within(printable).getByText(/Crédit antérieur reporté/)).toBeTruthy()
  expect(within(printable).getByText("règle inconnue")).toBeTruthy()
  // Registre : lignes puis filtre déductible.
  expect(await screen.findByText("Client Fictif")).toBeTruthy()
  await userEvent.selectOptions(
    screen.getByLabelText("Filtrer le registre par sens"),
    "DEDUCTIBLE",
  )
  expect(await screen.findByText("Fournisseur test")).toBeTruthy()
  expect(screen.queryByText("Client Fictif")).toBeNull()
  // Dépôt : double clic, un seul POST.
  await userEvent.type(
    screen.getByLabelText("Référence du dépôt"),
    "OTR-FICTIF-2",
  )
  const submit = screen.getByRole("button", { name: "Enregistrer le dépôt" })
  await userEvent.dblClick(submit)
  expect(await screen.findByText(/Déposée le/)).toBeTruthy()
  const posts = requests.filter(
    (request) => request.method === "POST" && request.path.endsWith("/filing"),
  )
  expect(posts).toHaveLength(1)
  expect(posts[0].body).toContain("OTR-FICTIF-2")
  expect(screen.getByText(/Aucun écart/)).toBeTruthy()
})

test("provisoire : bandeau, dépôt désactivé tant que le mois est ouvert", async () => {
  mockApi({ final: false })
  expect(
    await screen.findByText(/Déclaration provisoire — mois non clôturé/),
  ).toBeTruthy()
  const submit = await screen.findByRole("button", {
    name: "Enregistrer le dépôt",
  })
  expect((submit as HTMLButtonElement).disabled).toBe(true)
  expect(screen.getByText(/clôturez d'abord le mois/)).toBeTruthy()
})

test("écart de dépôt et non-assujetti : bandeaux explicites, chiffres inchangés", async () => {
  mockApi({ final: false, filed: true, drift: true, nonLiable: true })
  expect(
    await screen.findByText(/Dossier déclaré non assujetti à la TVA/),
  ).toBeTruthy()
  expect(await screen.findByText(/Écart depuis le dépôt du 2026-03-12/)).toBeTruthy()
  expect(document.body.textContent).toContain("déposé 16 200 XOF")
  expect(document.body.textContent).toContain("recalculé 25 200 XOF")
})

test("erreur API : message et reprise", async () => {
  mockApi({ fail: true })
  expect(await screen.findByText("Déclaration indisponible")).toBeTruthy()
  expect(screen.getByRole("button", { name: "Réessayer" })).toBeTruthy()
})
