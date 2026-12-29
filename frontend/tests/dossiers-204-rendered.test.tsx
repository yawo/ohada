// Dossiers #204 rendu : sélecteur en-tête, bascule avec purge,
// écran Dossiers (liste, création opérateur, membres/rôles,
// refus expliqués), adhésion active retirée. API mockée au
// contrat #204, données fictives.
import { QueryClient, QueryClientProvider } from "@tanstack/react-query"
import { cleanup, render, screen, waitFor } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { MemoryRouter } from "react-router-dom"
import { afterEach, expect, test, vi } from "vitest"
import { resetApiClient } from "../src/api/client.ts"
import { activateBrowserMode } from "../src/api/config.ts"
import App from "../src/App.tsx"

const DOSSIERS = [
  { id: "dossier-a", name: "Alpha Fictif", country_code: "TG", scopes: ["read", "hitl"], is_owner: true },
  { id: "dossier-b", name: "Bêta Fictif", country_code: "CI", scopes: ["read"], is_owner: false },
]

function mockApi(options: { removed?: boolean; operator?: boolean } = {}) {
  let active = options.removed ? "dossier-a" : "dossier-a"
  const calls: Array<{ method: string; path: string; body: unknown }> = []
  const members = [
    { identity_id: "alice", actor: "alice", email: "alice@cabinet.example", scopes: ["read", "hitl"], is_owner: true, identity_disabled: false },
  ]
  vi.stubGlobal("fetch", async (input: RequestInfo | URL, init?: RequestInit) => {
    const request = input instanceof Request ? input : new Request(input, init)
    const url = new URL(request.url)
    const path = url.pathname
    const method = request.method
    const body = method === "GET" ? null : await request.clone().json().catch(() => null)
    calls.push({ method, path, body })
    if (path === "/me")
      return Response.json({
        actor: "alice",
        tenant_id: active,
        tenants: DOSSIERS.map((dossier) => dossier.id),
        dossiers: options.removed
          ? DOSSIERS.filter((dossier) => dossier.id !== "dossier-a")
          : DOSSIERS,
        cabinet_operator: options.operator ?? true,
        active_dossier_removed: options.removed ?? false,
        scopes: active === "dossier-a" ? ["read", "hitl"] : ["read"],
        auth_method: "browser_session",
        csrf_token: "csrf-test",
        session_expires_at: Math.floor(Date.now() / 1000) + 3600,
        vat_liable: null,
        vat_liable_label: "non déclarée",
        tax_id: null,
      })
    if (path.endsWith("/settings"))
      return Response.json({
        tenant_id: active, country_code: active === "dossier-a" ? "TG" : "CI",
        country_pack_id: null, accounting_regime: "NORMAL",
        country_pack_effective_from: null, expert_confirmation_status: "CONFIRMED",
        hitl_amount_threshold_xof: "1000000", hitl_confidence_threshold_bp: 8500,
        reconciliation_date_window_days: 3,
      })
    if (path === "/auth/session/dossier" && method === "POST") {
      active = (body as { tenant_id: string }).tenant_id
      return Response.json({ tenant_id: active, dossiers: DOSSIERS, session_generation: 1 })
    }
    if (path === "/cabinet/dossiers" && method === "POST") {
      if ((body as { country_code: string }).country_code === "SN")
        return Response.json(
          { error: "SN tenant creation is disabled" },
          { status: 400 },
        )
      return Response.json(
        {
          dossier: { id: "uuid-genere", name: (body as { name: string }).name, country_code: "TG", scopes: ["read", "hitl", "settings"], is_owner: true },
          created: { id: "uuid-genere" },
        },
        { status: 201 },
      )
    }
    if (path === "/tenants/dossier-a/members" && method === "GET")
      return Response.json({ tenant_id: "dossier-a", members })
    if (path.startsWith("/tenants/dossier-a/members/") && method === "PUT") {
      const email = (body as { email?: string }).email
      if (email === "inconnu@cabinet.example")
        return Response.json(
          { error: "identité non préautorisée, voir l'opérateur" },
          { status: 404 },
        )
      members.push({
        identity_id: "bob", actor: "bob", email: email ?? "bob@cabinet.example",
        scopes: (body as { scopes: string[] }).scopes,
        is_owner: (body as { is_owner: boolean }).is_owner,
        identity_disabled: false,
      })
      return Response.json({ tenant_id: "dossier-a", identity_id: "bob" })
    }
    if (path.startsWith("/tenants/dossier-a/members/") && method === "DELETE")
      return Response.json(
        { error: "le dernier propriétaire ne peut pas être retiré" },
        { status: 409 },
      )
    return Response.json({ error: "not found" }, { status: 404 })
  })
  const renderRoute = (route: string) => {
    activateBrowserMode()
    resetApiClient()
    const queryClient = new QueryClient({
      defaultOptions: { queries: { retry: false } },
    })
    return render(
      <QueryClientProvider client={queryClient}>
        <MemoryRouter initialEntries={[route]}>
          <App />
        </MemoryRouter>
      </QueryClientProvider>,
    )
  }
  return { calls, renderRoute }
}

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
  resetApiClient()
})

test("sélecteur : bascule serveur, cache purgé, nouveau dossier actif", async () => {
  const user = userEvent.setup()
  const { calls, renderRoute } = mockApi()
  renderRoute("/dossiers")
  const selector = (await screen.findByLabelText(
    "Dossier actif",
  )) as HTMLSelectElement
  expect(selector.value).toBe("dossier-a")
  expect(await screen.findByText("alice@cabinet.example")).toBeTruthy()
  await user.selectOptions(selector, "dossier-b")
  await waitFor(() =>
    expect(
      calls.some(
        (call) =>
          call.method === "POST" && call.path === "/auth/session/dossier",
      ),
    ).toBe(true),
  )
  // Après rotation, /me relu : sélecteur sur B, membres de A partis.
  await waitFor(() =>
    expect(
      (screen.getByLabelText("Dossier actif") as HTMLSelectElement).value,
    ).toBe("dossier-b"),
  )
  await waitFor(() =>
    expect(screen.queryByText("alice@cabinet.example")).toBeNull(),
  )
})

test("écran Dossiers : création, refus SN, membre inconnu puis ajouté, dernier propriétaire", async () => {
  const user = userEvent.setup()
  const { renderRoute } = mockApi()
  renderRoute("/dossiers")
  expect(
    await screen.findByRole("heading", { name: "Dossiers" }),
  ).toBeTruthy()
  expect(await screen.findByText("alice@cabinet.example")).toBeTruthy()

  await user.type(screen.getByLabelText(/Nom du dossier/), "Gamma Fictif")
  await user.click(screen.getByRole("button", { name: "Créer le dossier" }))
  expect(await screen.findByText(/Gamma Fictif.*créé/)).toBeTruthy()

  await user.type(screen.getByLabelText(/Nom du dossier/), "Delta SN")
  await user.selectOptions(screen.getByLabelText(/Pays/), "SN")
  await user.click(screen.getByRole("button", { name: "Créer le dossier" }))
  expect(await screen.findByText(/SN tenant creation is disabled/)).toBeTruthy()

  const email = screen.getByLabelText(/Courriel du collègue/)
  await user.type(email, "inconnu@cabinet.example")
  await user.click(
    screen.getByRole("button", { name: "Enregistrer l'adhésion" }),
  )
  expect(
    await screen.findByText(/Identité non préautorisée, voir l'opérateur/),
  ).toBeTruthy()

  await user.clear(email)
  await user.type(email, "bob@cabinet.example")
  await user.click(screen.getByLabelText(/Validation HITL/))
  await user.click(
    screen.getByRole("button", { name: "Enregistrer l'adhésion" }),
  )
  expect(await screen.findByText("bob@cabinet.example")).toBeTruthy()

  await user.click(
    screen.getByRole("button", { name: /Retirer alice@cabinet.example/ }),
  )
  expect(
    await screen.findByText(/dernier propriétaire ne peut pas être retiré/),
  ).toBeTruthy()
})

test("adhésion active retirée : retour au sélecteur, aucune bascule silencieuse", async () => {
  const { renderRoute } = mockApi({ removed: true })
  renderRoute("/dossiers")
  expect(
    await screen.findByText(/adhésion au dossier actif a été retirée/),
  ).toBeTruthy()
  expect(
    screen.getByRole("button", { name: /Basculer sur Bêta Fictif/ }),
  ).toBeTruthy()
  expect(
    (screen.getByLabelText("Dossier actif") as HTMLSelectElement).value,
  ).toBe("")
})

test("sans droit opérateur : création expliquée, pas de formulaire", async () => {
  const { renderRoute } = mockApi({ operator: false })
  renderRoute("/dossiers")
  expect(
    await screen.findByText(/création de dossier exige le droit opérateur/),
  ).toBeTruthy()
  expect(screen.queryByLabelText(/Nom du dossier/)).toBeNull()
})
