// Connexion #163 rendue : états bornés, bouton Google accessible,
// garde 401 vers /connexion sans ancien tenant, déconnexion.
// Fetch mocké au contrat, fixtures fictives.
import { QueryClient, QueryClientProvider } from "@tanstack/react-query"
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react"
import { MemoryRouter } from "react-router-dom"
import { afterEach, expect, test, vi } from "vitest"
import { resetApiClient } from "../src/api/client.ts"
import { activateBrowserMode, clearToken } from "../src/api/config.ts"
import App from "../src/App.tsx"

type Options = {
  googleEnabled?: boolean
  me?: "ok" | 401 | 403 | "network"
}

function mockApi(options: Options = {}) {
  activateBrowserMode()
  resetApiClient()
  const seen: string[] = []
  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const request = input instanceof Request ? input : new Request(input, init)
      const url = new URL(request.url, "https://app.example.test")
      seen.push(`${request.method} ${url.pathname}`)
      if (url.pathname === "/auth/session-config")
        return Response.json({ google_enabled: options.googleEnabled ?? true })
      if (url.pathname === "/me") {
        if (options.me === "network") throw new TypeError("réseau coupé")
        if (options.me === 401 || options.me === 403)
          return Response.json({ error: "refusé" }, { status: options.me })
        return Response.json({
          actor: "alice",
          tenant_id: "tenant-a",
          tenants: ["tenant-a"],
          scopes: ["read"],
          auth_method: "browser_session",
          csrf_token: "csrf-test",
          session_expires_at: 9999999999,
        })
      }
      if (url.pathname === "/auth/logout")
        return Response.json({ ok: true })
      return Response.json({ error: "not found" }, { status: 404 })
    }),
  )
  return seen
}

function renderApp(route: string) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  render(
    <QueryClientProvider client={client}>
      <MemoryRouter initialEntries={[route]}>
        <App />
      </MemoryRouter>
    </QueryClientProvider>,
  )
}

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
  resetApiClient()
  clearToken()
})

test("connexion : bouton Google actif, jeton manuel en repli", async () => {
  mockApi({ me: 401 })
  renderApp("/connexion")
  const button = await screen.findByRole("button", { name: /Se connecter avec Google/ })
  await waitFor(() => expect((button as HTMLButtonElement).disabled).toBe(false))
  expect(screen.getByRole("link", { name: /jeton manuel/ })).toBeTruthy()
  expect(screen.queryByText("tenant-a")).toBeNull()
})

test.each([
  ["annulee", "Connexion annulée"],
  ["non-autorise", "Compte non autorisé"],
  ["expiree", "Session expirée"],
  ["erreur", "La connexion a échoué"],
  ["relancer", "Connexion Google à relancer"],
])("connexion : état %s affiché", async (etat, title) => {
  mockApi({ me: 401 })
  renderApp(`/connexion?etat=${etat}`)
  expect(await screen.findByText(title)).toBeTruthy()
})

test("connexion : Google désactivé, bouton inactif", async () => {
  mockApi({ me: 401, googleEnabled: false })
  renderApp("/connexion")
  expect(await screen.findByText("Connexion Google indisponible")).toBeTruthy()
  const button = screen.getByRole("button", { name: /Se connecter avec Google/ })
  expect((button as HTMLButtonElement).disabled).toBe(true)
})

test("route protégée sans session : redirection connexion, aucun tenant", async () => {
  mockApi({ me: 401 })
  renderApp("/")
  expect(
    await screen.findByRole("heading", { name: "Connexion à OHADA" }),
  ).toBeTruthy()
  expect(screen.queryByText("tenant-a")).toBeNull()
})

test("session valide : tenant /me et déconnexion", async () => {
  const seen = mockApi({ me: "ok" })
  renderApp("/settings")
  expect((await screen.findAllByText("tenant-a")).length).toBeGreaterThan(0)
  const logout = await screen.findByRole("button", { name: "Se déconnecter" })
  fireEvent.click(logout)
  await waitFor(() =>
    expect(seen).toContain("POST /auth/logout"),
  )
})

test("403 : accès refusé sans boucle Google", async () => {
  mockApi({ me: 403 })
  renderApp("/")
  expect(await screen.findByText(/Accès refusé/)).toBeTruthy()
  expect(screen.queryByRole("button", { name: /Se connecter avec Google/ })).toBeNull()
})

test("connexion à relancer (#170) : détail, pas « Session expirée »", async () => {
  mockApi({ me: 401 })
  renderApp("/connexion?etat=relancer")
  expect(await screen.findByText("Connexion Google à relancer")).toBeTruthy()
  expect(
    screen.getByText("Recommencez avec le bouton Se connecter avec Google."),
  ).toBeTruthy()
  expect(screen.queryByText("Session expirée")).toBeNull()
  expect(screen.queryByText("Compte non autorisé")).toBeNull()
})
