// Connexion Google #163 rendue : bouton accessible, états annulation /
// non autorisé / expirée / désactivée, tenant affiché d'après /me,
// déconnexion (CSRF, caches effacés), garde d'accès sans session.
// App entière, fetch mocké au contrat, fixtures fictives.
import { QueryClient, QueryClientProvider } from "@tanstack/react-query"
import { cleanup, render, screen, waitFor } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { MemoryRouter } from "react-router-dom"
import { afterEach, expect, test, vi } from "vitest"
import { resetApiClient } from "../src/api/client.ts"
import { setApiConfig, setAuthMode } from "../src/api/config.ts"
import App from "../src/App.tsx"

type Options = {
  googleEnabled?: boolean
  meStatus?: number
  path?: string
}

function mockApp(options: Options = {}) {
  setApiConfig(null, "")
  setAuthMode("google")
  resetApiClient()
  const seen: Array<{ method: string; path: string; csrf: string | null; auth: string | null; credentials: string }> = []
  let loggedIn = options.meStatus !== 401
  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const request = input instanceof Request ? input : new Request(input, init)
      const url = new URL(request.url, "https://preprod.example.test")
      seen.push({
        method: request.method,
        path: url.pathname,
        csrf: request.headers.get("x-ohada-csrf"),
        auth: request.headers.get("authorization"),
        credentials: request.credentials,
      })
      if (url.pathname === "/auth/config") {
        return Response.json({ google_enabled: options.googleEnabled ?? true })
      }
      if (url.pathname === "/me") {
        if (!loggedIn) return Response.json({ error: "unauthorized" }, { status: 401 })
        return Response.json({
          actor: "acteur-test",
          tenant_id: "cabinet-fictif",
          tenants: ["cabinet-fictif"],
          scopes: ["read", "hitl"],
          auth_mode: "google_session",
          email: "personne@example.test",
          csrf_token: "c".repeat(64),
        })
      }
      if (url.pathname === "/auth/logout" && request.method === "POST") {
        loggedIn = false
        return new Response(null, { status: 204 })
      }
      return Response.json({ error: "not found" }, { status: 404 })
    }),
  )
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  render(
    <QueryClientProvider client={client}>
      <MemoryRouter initialEntries={[options.path ?? "/connexion"]}>
        <App />
      </MemoryRouter>
    </QueryClientProvider>,
  )
  return { seen }
}

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
  resetApiClient()
  setApiConfig("ohada_test", "https://ledger.invalid")
})

test("bouton Google accessible au clavier, lien de démarrage exact", async () => {
  mockApp({ meStatus: 401 })
  const button = await screen.findByRole("link", { name: /Se connecter avec Google/ })
  expect(button.getAttribute("href")).toBe("/auth/google/start")
  button.focus()
  expect(document.activeElement).toBe(button)
  expect(screen.getByRole("link", { name: /jeton API manuel/ })).toBeTruthy()
})

test.each([
  ["annule", "Connexion annulée"],
  ["non-autorise", "Compte non autorisé"],
  ["expiree", "Session expirée"],
  ["connexion", "La connexion a échoué"],
])("état d'erreur %s affiché", async (code, title) => {
  mockApp({ meStatus: 401, path: `/connexion?erreur=${code}` })
  expect(await screen.findByText(title)).toBeTruthy()
  expect(
    await screen.findByRole("link", { name: /Se connecter avec Google/ }),
  ).toBeTruthy()
})

test("Google désactivé : pas de bouton, mode manuel proposé", async () => {
  mockApp({ meStatus: 401, googleEnabled: false })
  expect(
    await screen.findByText(/n'est pas activée sur cet environnement/),
  ).toBeTruthy()
  expect(screen.queryByRole("link", { name: /Se connecter avec Google/ })).toBeNull()
})

test("connecté : tenant d'après /me, déconnexion CSRF puis écran connexion", async () => {
  const { seen } = mockApp()
  expect(await screen.findByText("Vous êtes connecté")).toBeTruthy()
  expect(screen.getAllByText(/cabinet-fictif/).length).toBeGreaterThan(0)
  const user = userEvent.setup()
  await user.click(screen.getByRole("button", { name: "Se déconnecter" }))
  await waitFor(() => {
    expect(
      screen.getByRole("link", { name: /Se connecter avec Google/ }),
    ).toBeTruthy()
  })
  const logout = seen.find((call) => call.path === "/auth/logout")
  expect(logout?.csrf).toBe("c".repeat(64))
  expect(logout?.auth).toBeNull()
  expect(logout?.credentials).toBe("same-origin")
  expect(screen.queryByText(/cabinet-fictif/)).toBeNull()
})

test("sans session, l'accueil redirige vers /connexion expirée", async () => {
  mockApp({ meStatus: 401, path: "/" })
  expect(await screen.findByText("Session expirée")).toBeTruthy()
  expect(
    await screen.findByRole("link", { name: /Se connecter avec Google/ }),
  ).toBeTruthy()
})
