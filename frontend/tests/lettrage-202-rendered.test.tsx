// Lettrage #202 rendu : fiche tiers enrichie (solde/relevé,
// factures ouvertes, règlements non affectés, suggestion
// pré-sélectionnée, lettrage partiel, délettrage avec motif),
// balance âgée États (clients/fournisseurs, arrêté, CSV serveur,
// drill-down fiche), races async et double envoi. API mockée au
// contrat #202, données fictives.
import { QueryClient, QueryClientProvider } from "@tanstack/react-query"
import {
  cleanup,
  render,
  screen,
  waitFor,
} from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { MemoryRouter } from "react-router-dom"
import { afterEach, expect, test, vi } from "vitest"
import { resetApiClient } from "../src/api/client.ts"
import { clearToken, setApiConfig } from "../src/api/config.ts"
import App from "../src/App.tsx"

const TENANT = "cabinet-fictif-tg"

const PARTIES = [
  {
    id: "tp-client",
    kind: "CUSTOMER",
    name: "Client Fictif Lomé",
    tax_id: "NIF-CLIENT-202",
    is_resident: true,
    withholding_subject: false,
    attestation_ref: null,
    attestation_expiry: null,
  },
  {
    id: "tp-fournisseur",
    kind: "SUPPLIER",
    name: "Fournisseur Fictif",
    tax_id: null,
    is_resident: true,
    withholding_subject: true,
    attestation_ref: null,
    attestation_expiry: null,
  },
]

function clientItems() {
  return [
    {
      line_id: "line-inv-1", entry_id: "e1", entry_date: "2026-10-16",
      due_date: "2026-11-15", age_basis_date: "2026-11-15", age_days: 43,
      direction: "INVOICE", account_code: "411", label: "Facture client fictive",
      reference: "FACT-2026-001", debit_xof: "118000", credit_xof: "0",
      amount_xof: "118000", allocated_xof: "18000", remaining_xof: "100000",
      missing_due_date: false,
    },
    {
      line_id: "line-inv-2", entry_id: "e2", entry_date: "2026-12-01",
      due_date: null, age_basis_date: "2026-12-01", age_days: 27,
      direction: "INVOICE", account_code: "411", label: "Facture sans échéance",
      reference: "FACT-2026-002", debit_xof: "59000", credit_xof: "0",
      amount_xof: "59000", allocated_xof: "0", remaining_xof: "59000",
      missing_due_date: true,
    },
    {
      line_id: "line-set-1", entry_id: "e3", entry_date: "2026-12-10",
      due_date: null, age_basis_date: "2026-12-10", age_days: 18,
      direction: "PAYMENT", account_code: "411", label: "Règlement Wave fictif",
      reference: "REG-2026-001", debit_xof: "0", credit_xof: "100000",
      amount_xof: "100000", allocated_xof: "0", remaining_xof: "100000",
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
  ]
}

function aged(kind: string, asOf: string) {
  const buckets = (notDue: string, d30: string, d60: string, d90: string, over: string) => ({
    not_due_xof: notDue, days_1_30_xof: d30, days_31_60_xof: d60,
    days_61_90_xof: d90, over_90_xof: over,
  })
  if (kind === "SUPPLIER") {
    return {
      as_of: asOf, kind,
      rows: [{
        third_party_id: "tp-fournisseur", third_party_name: "Fournisseur Fictif",
        third_party_kind: kind, account_code: "401",
        buckets: buckets("0", "236000", "0", "0", "0"),
        open_invoice_xof: "236000", missing_due_date_count: 0,
        missing_due_date_xof: "0",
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
    }
  }
  return {
    as_of: asOf, kind,
    rows: [
      {
        third_party_id: "tp-client", third_party_name: "Client Fictif Lomé",
        third_party_kind: kind, account_code: "411",
        buckets: buckets("0", "0", "100000", "59000", "0"),
        open_invoice_xof: "159000", missing_due_date_count: 1,
        missing_due_date_xof: "59000",
      },
      {
        third_party_id: "tp-client-2", third_party_name: "Ancien Client Fictif",
        third_party_kind: kind, account_code: "411",
        buckets: buckets("0", "0", "0", "0", "45000"),
        open_invoice_xof: "45000", missing_due_date_count: 0,
        missing_due_date_xof: "0",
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
        open_invoice_xof: "12000", missing_due_date_count: 1,
        missing_due_date_xof: "12000",
      }],
      totals: {
        buckets: buckets("0", "0", "0", "0", "12000"),
        open_invoice_xof: "12000", unallocated_payment_xof: "0",
      },
    },
  }
}

function mockApi(options: { holdPost?: boolean; delayClientItems?: boolean } = {}) {
  setApiConfig("ohada_test", "https://lettrage.invalid")
  resetApiClient()
  const posts: Array<Record<string, unknown>> = []
  const deletes: Array<{ id: string; body: Record<string, unknown> }> = []
  const requests: string[] = []
  let items = clientItems()
  let allocations = [
    {
      id: "alloc-1", debit_line_id: "line-inv-1",
      credit_line_id: "line-set-0", amount_xof: "18000", source: "MANUAL",
      created_at: "2026-11-02T09:00:00Z", created_by: "cabinet",
      released_at: null, released_by: null, release_note: null,
    },
    {
      id: "alloc-0", debit_line_id: "line-inv-1",
      credit_line_id: "line-set-0", amount_xof: "5000", source: "MANUAL",
      created_at: "2026-10-20T09:00:00Z", created_by: "cabinet",
      released_at: "2026-10-21T09:00:00Z", released_by: "cabinet",
      release_note: "Doublon fictif",
    },
  ]
  let releasePost: (() => void) | undefined
  let releaseItems: (() => void) | undefined

  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const request =
        input instanceof Request ? input : new Request(input, init)
      const url = new URL(request.url)
      const path = url.pathname
      requests.push(`${request.method} ${path}${url.search}`)
      if (path === "/me")
        return Response.json({
          tenant_id: TENANT, actor: "cabinet",
          scopes: ["read", "hitl"],
        })
      if (path === `/tenants/${TENANT}/settings`)
        return Response.json({
          tenant_id: TENANT, country_code: "TG",
          country_pack_id: "tg-2026-v2-1", accounting_regime: "NORMAL",
          country_pack_effective_from: "2026-01-01",
          expert_confirmation_status: "CONFIRMED",
          hitl_amount_threshold_xof: "1000000",
          hitl_confidence_threshold_bp: 8500,
          reconciliation_date_window_days: 3,
        })
      if (path === `/tenants/${TENANT}/third-parties`)
        return Response.json({
          third_parties: PARTIES, limit: 200, total: PARTIES.length,
        })
      if (path === `/tenants/${TENANT}/third-parties/tp-client/open-items`) {
        if (options.delayClientItems) {
          await new Promise<void>((resolve) => {
            releaseItems = resolve
          })
        }
        return Response.json({
          third_party: PARTIES[0], items,
          totals: {
            invoice_remaining_xof: "159000",
            payment_remaining_xof: "130000",
          },
        })
      }
      if (path === `/tenants/${TENANT}/third-parties/tp-fournisseur/open-items`)
        return Response.json({
          third_party: PARTIES[1],
          items: [
            {
              line_id: "line-inv-f", entry_id: "ef1", entry_date: "2026-12-05",
              due_date: "2027-01-04", age_basis_date: "2027-01-04", age_days: 0,
              direction: "INVOICE", account_code: "401",
              label: "Facture fournisseur fictive", reference: "FOURN-202",
              debit_xof: "0", credit_xof: "236000", amount_xof: "236000",
              allocated_xof: "0", remaining_xof: "236000",
              missing_due_date: false,
            },
            {
              line_id: "line-set-f", entry_id: "ef2", entry_date: "2026-12-20",
              due_date: null, age_basis_date: "2026-12-20", age_days: 8,
              direction: "PAYMENT", account_code: "401",
              label: "Virement fournisseur fictif", reference: "VIR-202",
              debit_xof: "100000", credit_xof: "0", amount_xof: "100000",
              allocated_xof: "0", remaining_xof: "100000",
              missing_due_date: false,
            },
          ],
          totals: {
            invoice_remaining_xof: "236000",
            payment_remaining_xof: "100000",
          },
        })
      if (path.endsWith("/statement")) {
        const supplier = path.includes("tp-fournisseur")
        return Response.json({
          third_party: supplier ? PARTIES[1] : PARTIES[0],
          from: url.searchParams.get("from") ?? "2026-01-01",
          to: url.searchParams.get("to") ?? "2026-12-28",
          opening_balance_xof: "0",
          closing_balance_xof: supplier ? "-136000" : "29000",
          lines: supplier
            ? [
                {
                  line_id: "line-inv-f", entry_id: "ef1",
                  entry_date: "2026-12-05", due_date: "2027-01-04",
                  label: "Facture fournisseur fictive", account_code: "401",
                  debit_xof: "0", credit_xof: "236000",
                  running_balance_xof: "-236000", remaining_xof: "236000",
                  direction: "INVOICE",
                },
                {
                  line_id: "line-set-f", entry_id: "ef2",
                  entry_date: "2026-12-20", due_date: null,
                  label: "Virement fournisseur fictif", account_code: "401",
                  debit_xof: "100000", credit_xof: "0",
                  running_balance_xof: "-136000", remaining_xof: "100000",
                  direction: "PAYMENT",
                },
              ]
            : [
                {
                  line_id: "line-inv-1", entry_id: "e1",
                  entry_date: "2026-10-16", due_date: "2026-11-15",
                  label: "Facture client fictive", account_code: "411",
                  debit_xof: "118000", credit_xof: "0",
                  running_balance_xof: "118000", remaining_xof: "100000",
                  direction: "INVOICE",
                },
                {
                  line_id: "line-set-0", entry_id: "e0",
                  entry_date: "2026-11-02", due_date: null,
                  label: "Règlement partiel fictif", account_code: "411",
                  debit_xof: "0", credit_xof: "18000",
                  running_balance_xof: "100000", remaining_xof: "0",
                  direction: "PAYMENT",
                },
                {
                  line_id: "line-inv-2", entry_id: "e2",
                  entry_date: "2026-12-01", due_date: null,
                  label: "Facture sans échéance", account_code: "411",
                  debit_xof: "59000", credit_xof: "0",
                  running_balance_xof: "159000", remaining_xof: "59000",
                  direction: "INVOICE",
                },
                {
                  line_id: "line-set-1", entry_id: "e3",
                  entry_date: "2026-12-10", due_date: null,
                  label: "Règlement Wave fictif", account_code: "411",
                  debit_xof: "0", credit_xof: "100000",
                  running_balance_xof: "59000", remaining_xof: "100000",
                  direction: "PAYMENT",
                },
                {
                  line_id: "line-set-2", entry_id: "e4",
                  entry_date: "2026-12-18", due_date: null,
                  label: "Acompte fictif", account_code: "411",
                  debit_xof: "0", credit_xof: "30000",
                  running_balance_xof: "29000", remaining_xof: "30000",
                  direction: "PAYMENT",
                },
              ],
          allocations: supplier ? [] : allocations,
        })
      }
      if (path === `/tenants/${TENANT}/lettrage/suggestions`) {
        const tp = url.searchParams.get("third_party_id")
        if (tp === "tp-fournisseur")
          return Response.json({
            suggestions: [{
              debit_line_id: "line-set-f", credit_line_id: "line-inv-f",
              invoice_line_id: "line-inv-f", payment_line_id: "line-set-f",
              third_party_id: "tp-fournisseur",
              third_party_name: "Fournisseur Fictif", account_code: "401",
              amount_xof: "100000", rule: "OLDEST_FIRST", score: 5000,
              invoice_entry_date: "2026-12-05", due_date: "2027-01-04",
              payment_entry_date: "2026-12-20",
              invoice_remaining_xof: "236000",
              payment_remaining_xof: "100000", reference: "FOURN-202",
            }],
          })
        return Response.json({
          suggestions:
            posts.length > 0
              ? []
              : [{
                  debit_line_id: "line-inv-1", credit_line_id: "line-set-1",
                  invoice_line_id: "line-inv-1",
                  payment_line_id: "line-set-1",
                  third_party_id: "tp-client",
                  third_party_name: "Client Fictif Lomé", account_code: "411",
                  amount_xof: "100000",
                  rule: "REFERENCE_MATCH", score: 10000,
                  invoice_entry_date: "2026-10-16", due_date: "2026-11-15",
                  payment_entry_date: "2026-12-10",
                  invoice_remaining_xof: "100000",
                  payment_remaining_xof: "100000",
                  reference: "FACT-2026-001",
                }],
        })
      }
      if (
        path === `/tenants/${TENANT}/lettrage/allocations` &&
        request.method === "POST"
      ) {
        const body = (await request.json()) as Record<string, unknown>
        posts.push(body)
        if (options.holdPost) {
          await new Promise<void>((resolve) => {
            releasePost = resolve
          })
        }
        const amount = Number(body.amount_xof)
        items = items.map((item) =>
          item.line_id === "line-inv-1" || item.line_id === "line-set-1"
            ? {
                ...item,
                allocated_xof: String(Number(item.allocated_xof) + amount),
                remaining_xof: String(Number(item.remaining_xof) - amount),
              }
            : item,
        )
        const created = {
          id: "alloc-2", debit_line_id: body.debit_line_id,
          credit_line_id: body.credit_line_id, amount_xof: body.amount_xof,
          source: body.source, created_at: "2026-12-28T10:00:00Z",
          created_by: "cabinet", released_at: null, released_by: null,
          release_note: null,
        }
        allocations = [created, ...allocations]
        return Response.json(created, { status: 201 })
      }
      const deleteMatch = path.match(
        new RegExp(`^/tenants/${TENANT}/lettrage/allocations/(.+)$`),
      )
      if (deleteMatch && request.method === "DELETE") {
        const body = (await request.json()) as Record<string, unknown>
        deletes.push({ id: deleteMatch[1], body })
        allocations = allocations.map((allocation) =>
          allocation.id === deleteMatch[1]
            ? {
                ...allocation,
                released_at: "2026-12-28T11:00:00Z",
                released_by: "cabinet",
                release_note: String(body.note),
              }
            : allocation,
        )
        return Response.json(
          allocations.find((a) => a.id === deleteMatch[1]),
        )
      }
      if (path === `/tenants/${TENANT}/reports/aged-balance`)
        return Response.json(
          aged(
            url.searchParams.get("kind") ?? "CUSTOMER",
            url.searchParams.get("as_of") ?? "2026-12-28",
          ),
        )
      if (path === `/tenants/${TENANT}/reports/aged-balance.csv`)
        return new Response("tiers;total\nClient Fictif Lomé;159000\n", {
          headers: { "content-type": "text/csv" },
        })
      return Response.json({ error: "not found" }, { status: 404 })
    }),
  )

  const renderRoute = (route: string) =>
    render(
      <QueryClientProvider
        client={
          new QueryClient({ defaultOptions: { queries: { retry: false } } })
        }
      >
        <MemoryRouter initialEntries={[route]}>
          <App />
        </MemoryRouter>
      </QueryClientProvider>,
    )
  return {
    posts,
    deletes,
    requests,
    renderRoute,
    releasePost: () => releasePost?.(),
    releaseItems: () => releaseItems?.(),
  }
}

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
  resetApiClient()
  clearToken()
})

test("fiche tiers : solde, relevé, postes ouverts, suggestion pré-sélectionnée, lettrage partiel", async () => {
  const user = userEvent.setup()
  const { posts, renderRoute } = mockApi()
  renderRoute("/tiers")
  await user.click(
    await screen.findByRole("button", { name: /Client Fictif Lomé/ }),
  )
  expect(
    await screen.findByRole("heading", {
      name: "Compte du tiers : Client Fictif Lomé",
    }),
  ).toBeTruthy()
  // Solde + relevé + échéance manquante signalée.
  expect((await screen.findAllByText(/29\s000 XOF/)).length).toBeGreaterThan(0)
  expect(screen.getByText("Solde débiteur")).toBeTruthy()
  expect(screen.getByText("Factures ouvertes (2)")).toBeTruthy()
  expect(screen.getByText("Règlements non affectés (2)")).toBeTruthy()
  expect(screen.getAllByText("Échéance manquante").length).toBeGreaterThan(0)
  expect(screen.getByText("Relevé du tiers")).toBeTruthy()
  expect(screen.getAllByText("Solde de clôture").length).toBeGreaterThan(0)
  // Suggestion pré-sélectionnée : paire + montant remplis.
  expect(await screen.findByText(/pré-sélectionnée/)).toBeTruthy()
  const amount = screen.getByLabelText(
    "Montant à lettrer (XOF, partiel admis)",
  ) as HTMLInputElement
  await waitFor(() => expect(amount.value).toBe("100000"))
  const invoiceRadio = screen.getByRole("radio", {
    name: /Facture FACT-2026-001/,
  }) as HTMLInputElement
  expect(invoiceRadio.checked).toBe(true)

  // Montant partiel puis lettrage.
  await user.clear(amount)
  await user.type(amount, "40 000")
  await user.click(screen.getByRole("button", { name: "Lettrer" }))
  expect(await screen.findByText(/Lettrage de 40\s000 XOF enregistré/)).toBeTruthy()
  expect(posts).toEqual([
    {
      debit_line_id: "line-inv-1",
      credit_line_id: "line-set-1",
      amount_xof: "40000",
      source: "AUTO",
    },
  ])
  // Restants rafraîchis depuis le serveur.
  expect((await screen.findAllByText(/60\s000 XOF/)).length).toBeGreaterThan(0)
})

test("lettrage : montant supérieur au restant refusé sans envoi, double clic = un envoi", async () => {
  const user = userEvent.setup()
  const { posts, renderRoute, releasePost } = mockApi({ holdPost: true })
  renderRoute("/tiers?tiers=tp-client")
  const amount = (await screen.findByLabelText(
    "Montant à lettrer (XOF, partiel admis)",
  )) as HTMLInputElement
  await waitFor(() => expect(amount.value).toBe("100000"))
  await user.clear(amount)
  await user.type(amount, "100001")
  await user.click(screen.getByRole("button", { name: "Lettrer" }))
  expect(
    await screen.findByText(/supérieur au restant lettrable \(100000 XOF\)/),
  ).toBeTruthy()
  expect(posts).toEqual([])

  await user.clear(amount)
  await user.type(amount, "100000")
  const button = screen.getByRole("button", { name: "Lettrer" })
  await user.click(button)
  await user.click(button)
  await waitFor(() => expect(posts.length).toBe(1))
  releasePost()
  expect(
    await screen.findByText(/Lettrage de 100\s000 XOF enregistré/),
  ).toBeTruthy()
  expect(posts.length).toBe(1)
})

test("délettrage : motif requis, DELETE avec motif, historique affiché", async () => {
  const user = userEvent.setup()
  const { deletes, renderRoute } = mockApi()
  renderRoute("/tiers?tiers=tp-client")
  expect(await screen.findByText("Lettrages en cours (1)")).toBeTruthy()
  expect(screen.getByText(/Délettrages passés \(1\)/)).toBeTruthy()
  expect(screen.getByText(/motif : Doublon fictif/)).toBeTruthy()

  await user.click(screen.getByRole("button", { name: "Délettrer" }))
  expect(await screen.findByText("Motif de délettrage requis.")).toBeTruthy()
  expect(deletes).toEqual([])

  await user.type(
    screen.getByLabelText("Motif de délettrage"),
    "Règlement affecté à la mauvaise facture",
  )
  await user.click(screen.getByRole("button", { name: "Délettrer" }))
  expect(
    await screen.findByText(/Délettrage de 18\s000 XOF enregistré/),
  ).toBeTruthy()
  expect(deletes).toEqual([
    {
      id: "alloc-1",
      body: { note: "Règlement affecté à la mauvaise facture" },
    },
  ])
})

test("race : réponse tardive de l'ancienne fiche ne vole pas la sélection", async () => {
  const user = userEvent.setup()
  const { renderRoute, releaseItems } = mockApi({ delayClientItems: true })
  renderRoute("/tiers")
  await user.click(
    await screen.findByRole("button", { name: /Client Fictif Lomé/ }),
  )
  expect(
    await screen.findByText("Chargement des postes ouverts…"),
  ).toBeTruthy()
  await user.click(screen.getByRole("button", { name: /Fournisseur Fictif/ }))
  expect(
    await screen.findByRole("heading", {
      name: "Compte du tiers : Fournisseur Fictif",
    }),
  ).toBeTruthy()
  expect((await screen.findAllByText(/236\s000 XOF/)).length).toBeGreaterThan(0)
  releaseItems()
  // Laisser la réponse tardive arriver : la fiche fournisseur reste.
  await waitFor(() =>
    expect(
      screen.getByRole("heading", {
        name: "Compte du tiers : Fournisseur Fictif",
      }),
    ).toBeTruthy(),
  )
  expect(screen.queryByText("Facture client fictive")).toBeNull()
})

test("balance âgée : clients, sans tiers, CSV serveur, fournisseurs, drill-down fiche", async () => {
  const user = userEvent.setup()
  const { requests, renderRoute } = mockApi()
  const createObjectURL = vi.fn(() => "blob:aged")
  Object.assign(URL, {
    createObjectURL,
    revokeObjectURL: vi.fn(),
  })
  renderRoute("/etats")
  await user.click(await screen.findByRole("tab", { name: "Balance âgée" }))
  expect(await screen.findByText(/Postes ouverts clients arrêtés au/)).toBeTruthy()
  expect(screen.getAllByText("Client Fictif Lomé").length).toBeGreaterThan(0)
  expect(screen.getAllByText("Sans tiers rattaché").length).toBeGreaterThan(0)
  expect(screen.getByText(/Règlements non affectés/)).toBeTruthy()
  // Deux totaux comme le CSV, tranches du total tiers incluses :
  // 159 000 + 45 000 = 204 000 (31-60 : 100 000, 61-90 : 59 000,
  // +90 : 45 000) et sans tiers 12 000. Aucun 216 000 trompeur.
  expect(screen.getAllByText("Total tiers").length).toBeGreaterThan(0)
  expect(screen.getAllByText(/204\s000/).length).toBeGreaterThan(0)
  expect(screen.getAllByText("Total sans tiers").length).toBeGreaterThan(0)
  expect(screen.queryByText(/216\s000/)).toBeNull()
  expect(
    requests.some((request) =>
      request.includes("/reports/aged-balance?as_of="),
    ),
  ).toBe(true)
  expect(
    requests.some((request) => request.includes("kind=CUSTOMER")),
  ).toBe(true)

  // CSV serveur (pas un CSV recalculé côté client).
  await user.click(screen.getByRole("button", { name: "Exporter en CSV" }))
  await waitFor(() =>
    expect(
      requests.some((request) =>
        request.includes("/reports/aged-balance.csv?as_of="),
      ),
    ).toBe(true),
  )
  expect(createObjectURL).toHaveBeenCalled()

  // Fournisseurs.
  await user.click(screen.getByRole("button", { name: "Fournisseurs" }))
  expect(
    await screen.findByText(/Postes ouverts fournisseurs arrêtés au/),
  ).toBeTruthy()
  expect(screen.getAllByText("Fournisseur Fictif").length).toBeGreaterThan(0)

  // Drill-down : retour clients puis clic sur le tiers.
  await user.click(screen.getByRole("button", { name: "Clients" }))
  const links = await screen.findAllByRole("link", {
    name: "Client Fictif Lomé",
  })
  await user.click(links[0])
  expect(
    await screen.findByRole("heading", {
      name: "Compte du tiers : Client Fictif Lomé",
    }),
  ).toBeTruthy()
  expect(
    await screen.findByRole("heading", { name: /Factures ouvertes \(2\)/ }),
  ).toBeTruthy()
})
