// Pièces reçues #176 rendu : liste vide explicite, badges
// WhatsApp/Import avec expéditeur/type/statut, relevé à rattacher
// (sélecteur + Rattacher via resume puis relecture), erreur de
// relecture qui ne vide pas la liste. App entière, fetch mocké au
// contrat réel de GET /tenants/{id}/documents, données fictives.
import { QueryClient, QueryClientProvider } from "@tanstack/react-query"
import { cleanup, render, screen, waitFor } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { MemoryRouter } from "react-router-dom"
import { afterEach, expect, test, vi } from "vitest"
import { resetApiClient } from "../src/api/client.ts"
import { setApiConfig } from "../src/api/config.ts"
import App from "../src/App.tsx"

const ORIGIN = "https://whatsapp-176.invalid"

type Received = {
  id: string
  received_at: string
  channel: string
  sender: string | null
  mime_type: string
  doc_type: string | null
  status: string
  complexity: string | null
  financial_account_id: string | null
  statement_lines_count: number
  error_message: string | null
}

const whatsappInvoice: Received = {
  id: "doc-whatsapp-facture",
  received_at: "2026-12-27T16:54:45Z",
  channel: "WHATSAPP",
  sender: "+22890000000",
  mime_type: "application/pdf",
  doc_type: "PURCHASE_INVOICE",
  status: "PENDING_HITL",
  complexity: "SIMPLE",
  financial_account_id: null,
  statement_lines_count: 0,
  error_message: null,
}
const imported: Received = {
  ...whatsappInvoice,
  id: "doc-import",
  received_at: "2026-12-27T15:00:00Z",
  channel: "UPLOAD",
  sender: null,
  status: "EXTRACTED",
}
const statement: Received = {
  ...whatsappInvoice,
  id: "doc-whatsapp-releve",
  received_at: "2026-12-27T17:00:00Z",
  sender: "+22890000001",
  doc_type: "BANK_STATEMENT",
  status: "EXTRACTED",
  complexity: "COMPLEX",
}

function mockApi(initial: Received[]) {
  setApiConfig("ohada_test", ORIGIN)
  resetApiClient()
  const state = {
    documents: initial.map((doc) => ({ ...doc })),
    resumeCalls: [] as string[],
    listCalls: 0,
    failList: false,
    failResume: false,
  }
  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const request = input instanceof Request ? input : new Request(input, init)
      const url = new URL(request.url)
      if (url.pathname === "/me")
        return Response.json({
          tenant_id: "t",
          actor: "cabinet-fictif",
          scopes: ["read", "hitl"],
          auth_method: "bearer",
        })
      if (url.pathname === "/auth/session-config")
        return Response.json({ google_enabled: false, demo_enabled: false })
      if (url.pathname === "/tenants/t/documents") {
        state.listCalls += 1
        if (state.failList)
          return Response.json({ error: "liste en panne" }, { status: 500 })
        expect(url.searchParams.get("limit")).toBe("50")
        return Response.json({ documents: state.documents })
      }
      if (url.pathname === "/tenants/t/financial-accounts")
        return Response.json({
          financial_accounts: [
            {
              id: "fa-banque",
              tenant_id: "t",
              kind: "BANK",
              label: "Banque fictive",
              mm_operator: null,
              external_ref: null,
              ledger_account_code: "521",
              journal_code: "BQ",
              is_active: true,
            },
          ],
        })
      if (url.pathname === "/tenants/t/settings")
        return Response.json({ country_code: "TG", hitl_confidence_threshold_bp: 8500 })
      if (/^\/documents\/[^/]+\/resume$/.test(url.pathname)) {
        state.resumeCalls.push(`${url.pathname}?${url.searchParams.toString()}`)
        if (state.failResume)
          return Response.json({ error: "rattachement refusé" }, { status: 409 })
        const id = url.pathname.split("/")[2]
        state.documents = state.documents.map((doc) =>
          doc.id === id
            ? {
                ...doc,
                financial_account_id: url.searchParams.get("financial_account_id"),
                statement_lines_count: 1,
              }
            : doc,
        )
        return Response.json({ document: { id, statement_lines_count: 1 } })
      }
      return Response.json({ error: "not found" }, { status: 404 })
    }),
  )
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  render(
    <QueryClientProvider client={client}>
      <MemoryRouter initialEntries={["/upload"]}>
        <App />
      </MemoryRouter>
    </QueryClientProvider>,
  )
  return { state, client }
}

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

test("liste vide explicite", async () => {
  mockApi([])
  // #190 : H1 et libellés en français, cohérents avec « Importer ».
  expect(
    await screen.findByRole("heading", { level: 1, name: "Importer des pièces" }),
  ).toBeTruthy()
  expect(screen.getByLabelText(/Pièce à importer/)).toBeTruthy()
  expect(
    screen.getByText(/Choisissez un compte si vous importez un relevé/),
  ).toBeTruthy()
  expect(screen.getByRole("button", { name: "Importer la pièce" })).toBeTruthy()
  expect(screen.queryByText(/Upload|Envoyer|envoi/i)).toBeNull()
  expect(await screen.findByRole("heading", { name: "Pièces reçues" })).toBeTruthy()
  expect(
    await screen.findByText(/Aucune pièce reçue pour le moment/),
  ).toBeTruthy()
})

test("WhatsApp et import : badge, expéditeur, type, statut", async () => {
  mockApi([whatsappInvoice, imported])
  expect(await screen.findByText("WhatsApp")).toBeTruthy()
  expect(screen.getByText("Import")).toBeTruthy()
  expect(screen.getByText(/\+22890000000/)).toBeTruthy()
  expect(screen.getAllByText("Facture d'achat")).toHaveLength(2)
  expect(screen.getByText("En validation humaine")).toBeTruthy()
  expect(screen.getByText("Extraction terminée")).toBeTruthy()
  expect(screen.getByText(/27\/12\/2026 à 16:54/)).toBeTruthy()
})

test("relevé à rattacher : sélecteur, Rattacher, relecture", async () => {
  const user = userEvent.setup()
  const { state } = mockApi([statement])
  expect(await screen.findByText("Relevé à rattacher à un compte financier")).toBeTruthy()
  const button = screen.getByRole("button", { name: "Rattacher" }) as HTMLButtonElement
  expect(button.disabled).toBe(true)
  await user.selectOptions(screen.getByLabelText("Compte financier"), "fa-banque")
  expect(button.disabled).toBe(false)
  await user.click(button)
  expect(await screen.findByText("1 ligne de relevé")).toBeTruthy()
  expect(screen.queryByRole("button", { name: "Rattacher" })).toBeNull()
  expect(state.resumeCalls).toEqual([
    "/documents/doc-whatsapp-releve/resume?financial_account_id=fa-banque",
  ])
  expect(state.listCalls).toBeGreaterThanOrEqual(2)
})

test("erreur de relecture : la liste affichée reste, pas de relance auto", async () => {
  const { state, client } = mockApi([whatsappInvoice])
  expect(await screen.findByText("WhatsApp")).toBeTruthy()
  const callsBefore = state.listCalls
  state.failList = true
  await client.invalidateQueries({ queryKey: ["tenant", "t", "documents", "received"] })
  expect(await screen.findByText(/Pièces reçues indisponibles/)).toBeTruthy()
  // La pièce déjà affichée n'a pas disparu.
  expect(screen.getByText("WhatsApp")).toBeTruthy()
  expect(screen.getByText(/\+22890000000/)).toBeTruthy()
  // Une seule relecture (celle demandée), aucune relance automatique.
  await waitFor(() => expect(state.listCalls).toBe(callsBefore + 1))
  await new Promise((resolve) => setTimeout(resolve, 300))
  expect(state.listCalls).toBe(callsBefore + 1)
})

test("échec de rattachement : erreur visible, relevé toujours à rattacher", async () => {
  const user = userEvent.setup()
  const { state } = mockApi([statement])
  state.failResume = true
  expect(await screen.findByText("Relevé à rattacher à un compte financier")).toBeTruthy()
  await user.selectOptions(screen.getByLabelText("Compte financier"), "fa-banque")
  await user.click(screen.getByRole("button", { name: "Rattacher" }))
  expect(await screen.findByText(/Rattachement impossible/)).toBeTruthy()
  expect(screen.getByText("Relevé à rattacher à un compte financier")).toBeTruthy()
  expect(state.resumeCalls).toHaveLength(1)
})
