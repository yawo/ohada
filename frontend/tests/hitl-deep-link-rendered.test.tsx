// Lien profond HITL (#155) : /invoices?task=<id> ouvre le détail
// existant même hors première page et après rechargement, 404 =
// « Dossier indisponible » sans divulgation + retour file, retour
// depuis une ligne sans régression de pagination ni de focus,
// jeton read sans droit de décision. Fixtures fictives.
import { QueryClient, QueryClientProvider } from "@tanstack/react-query"
import { cleanup, render, screen, waitFor } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { MemoryRouter } from "react-router-dom"
import { afterEach, expect, test, vi } from "vitest"
import { resetApiClient } from "../src/api/client.ts"
import { clearToken, setApiConfig } from "../src/api/config.ts"
import InvoicesPage from "../src/features/invoices/InvoicesPage.tsx"

function queueTask(id: string, supplier: string) {
  return {
    id,
    entry_id: `entry-${id}`,
    created_at: "2026-12-18T10:00:00Z",
    entry_date: "2026-12-17",
    description: `Facture ${id}`,
    confidence_bp: 9999,
    status: "OPEN",
    summary: {
      supplier_name: supplier,
      invoice_reference: `TEST-${id}`,
      invoice_date: "2026-12-17",
      total_ttc_xof: "118000",
      country: "CI",
      primary_reason: {
        code: "LOW_CONFIDENCE",
        label: "Confiance insuffisante",
        message: "Confiance insuffisante.",
      },
      expert_note: null,
    },
  }
}

function detailFixture(id: string) {
  return {
    task: {
      id, entry_id: `entry-${id}`, document_id: null, status: "OPEN",
      created_at: "2026-12-18T10:00:00Z", resolved_by: null,
      resolved_at: null, resolution_note: null,
    },
    entry: {
      status: "PENDING_HITL", entry_date: "2026-12-17",
      description: `Facture fictive ${id}`, confidence_bp: 9999,
      tax_context: null,
    },
    extraction: null,
    extraction_state: { kind: "NONE", approvable: true, error: null },
    imputation: [], imputation_suggestion: null, entry_proposal: null,
    reasons: [],
    lines: [
      { line_no: 1, account_code: "604", debit: "100000", credit: "0", line_role: "PRINCIPAL", third_party_id: null, label: "Achats fictifs", tax_rule_id: null },
      { line_no: 2, account_code: "401", debit: "0", credit: "100000", line_role: "THIRD_PARTY", third_party_id: null, label: "Fournisseur fictif", tax_rule_id: null },
    ],
  }
}

type MockOptions = { scopes?: string[]; total?: number }

function mockApi(initialEntry: string, options: MockOptions = {}) {
  setApiConfig("ohada_test", "https://ledger.invalid")
  resetApiClient()
  const total = options.total ?? 1
  const seen: string[] = []
  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const request = input instanceof Request ? input : new Request(input, init)
      const url = new URL(request.url)
      const path = url.pathname
      seen.push(`${path}${url.search}`)
      if (path === "/me")
        return Response.json({
          tenant_id: "t",
          actor: "admin",
          scopes: options.scopes ?? ["admin"],
        })
      if (path === "/tenants/t/settings")
        return Response.json({ hitl_confidence_threshold_bp: 8500 })
      if (path === "/hitl") {
        const limit = Number(url.searchParams.get("limit") ?? 50)
        const offset = Number(url.searchParams.get("offset") ?? 0)
        const all = Array.from({ length: total }, (_, index) =>
          queueTask(
            `task-${index + 1}`,
            `Fournisseur Factice ${index + 1}`,
          ),
        )
        return Response.json({
          tasks: all.slice(offset, offset + limit),
          counts: { open: total, blocked: 0, total },
        })
      }
      if (path.startsWith("/hitl/")) {
        const id = decodeURIComponent(path.slice("/hitl/".length))
        if (id === "inconnu" || id === "autre-tenant")
          return Response.json(
            { error: "hitl task not found: secret-interne" },
            { status: 404 },
          )
        return Response.json(detailFixture(id))
      }
      return Response.json({ error: "not found" }, { status: 404 })
    }),
  )
  render(
    <QueryClientProvider
      client={
        new QueryClient({ defaultOptions: { queries: { retry: false } } })
      }
    >
      <MemoryRouter initialEntries={[initialEntry]}>
        <InvoicesPage />
      </MemoryRouter>
    </QueryClientProvider>,
  )
  return { seen }
}

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
  resetApiClient()
  clearToken()
})

test("lien profond : dossier hors première page ouvert directement, retour file", async () => {
  const { seen } = mockApi("/invoices?task=task-51", { total: 51 })
  expect(
    await screen.findByRole("heading", { name: "Facture fictive task-51" }),
  ).toBeTruthy()
  expect(seen).toContain("/hitl/task-51")
  await userEvent.click(screen.getByRole("button", { name: /File de revue/ }))
  expect(
    await screen.findByRole("heading", { name: "File de revue" }),
  ).toBeTruthy()
})

test("lien profond 404 : Dossier indisponible sans divulgation, retour file", async () => {
  mockApi("/invoices?task=inconnu")
  expect(
    await screen.findByRole("heading", { name: "Dossier indisponible" }),
  ).toBeTruthy()
  expect(document.body.textContent).not.toContain("secret-interne")
  expect(document.body.textContent).not.toContain("hitl task not found")
  await userEvent.click(
    screen.getByRole("button", { name: "Retour à la file" }),
  )
  expect(
    await screen.findByRole("heading", { name: "File de revue" }),
  ).toBeTruthy()
  expect(
    await screen.findByText("Fournisseur Factice 1"),
  ).toBeTruthy()
})

test("paramètre absent ou vide : file normale", async () => {
  mockApi("/invoices?task=")
  expect(
    await screen.findByRole("heading", { name: "File de revue" }),
  ).toBeTruthy()
  expect(await screen.findByText("Fournisseur Factice 1")).toBeTruthy()
})

test("retour depuis une ligne : pagination et focus préservés", async () => {
  mockApi("/invoices", { total: 51 })
  expect(await screen.findByText("Fournisseur Factice 1")).toBeTruthy()
  await userEvent.click(screen.getByRole("button", { name: "Suivant" }))
  const review = await screen.findByRole("button", {
    name: "Revoir le dossier Fournisseur Factice 51",
  })
  await userEvent.click(review)
  expect(
    await screen.findByRole("heading", { name: "Facture fictive task-51" }),
  ).toBeTruthy()
  await userEvent.click(screen.getByRole("button", { name: /File de revue/ }))
  // Toujours page 2, focus rendu au bouton Revoir du dossier quitté.
  expect(await screen.findByText(/Page 2 sur 2/)).toBeTruthy()
  await waitFor(() =>
    expect(document.activeElement?.getAttribute("aria-label")).toBe(
      "Revoir le dossier Fournisseur Factice 51",
    ),
  )
})

test("jeton read : détail en lecture seule, aucun droit de décision", async () => {
  mockApi("/invoices?task=task-1", { scopes: ["read"] })
  expect(
    await screen.findByText(/Lecture seule : les actions demandent le scope hitl/),
  ).toBeTruthy()
  expect(screen.queryByRole("button", { name: /Approuver/ })).toBeNull()
  expect(screen.queryByRole("button", { name: /Rejeter/ })).toBeNull()
})
