// Carte « Liens de démo » #167 rendue : confirmation serveur,
// cibles accordées, jetable/durable, copie et repli manuel,
// double clic, quota, droit retiré, expiration, révocation,
// réponse tardive après rotation de session, aucun stockage.
// Fetch mocké au contrat, liens fictifs.
import { QueryClient, QueryClientProvider } from "@tanstack/react-query"
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react"
import { MemoryRouter } from "react-router-dom"
import { afterEach, expect, test, vi } from "vitest"
import { resetApiClient } from "../src/api/client.ts"
import {
  activateBrowserMode,
  clearToken,
  setApiConfig,
} from "../src/api/config.ts"
import App from "../src/App.tsx"

type Durable = {
  invitation_id: string
  tenant_id: string
  created_at: number
  last_used_at: number | null
  issued_by_actor: string | null
}
type Options = {
  authMethod?: string
  manual?: boolean
  listStatus?: number
  targets?: string[]
  durable?: Durable[]
  issueStatus?: number
  holdIssue?: Promise<void>
  expiresInSeconds?: number
  revokeStatus?: number
  holdRevoke?: Promise<void>
}

const now = () => Math.floor(Date.now() / 1000)
const fakeLink = (kind: string) =>
  `https://demo.example.test/demo?code=fictif-${kind}-167`

function mockApi(options: Options = {}) {
  if (options.manual) setApiConfig("ohada_test", "https://api.example.test")
  else activateBrowserMode()
  resetApiClient()
  const seen: string[] = []
  const issueBodies: Array<Record<string, unknown>> = []
  let durable = [...(options.durable ?? [])]
  let sequence = 0
  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const request = input instanceof Request ? input : new Request(input, init)
      const url = new URL(request.url, "https://app.example.test")
      seen.push(`${request.method} ${url.pathname}`)
      if (url.pathname === "/auth/session-config")
        return Response.json({ google_enabled: true })
      if (url.pathname === "/me")
        return Response.json({
          actor: "operatrice",
          tenant_id: "tenant-reel",
          tenants: ["tenant-reel"],
          scopes: ["read", "settings"],
          auth_method: options.authMethod ?? "browser_session",
          csrf_token: "csrf-fictif",
          session_expires_at: now() + 3600,
        })
      if (url.pathname === "/tenants/tenant-reel/settings")
        return Response.json({
          tenant_id: "tenant-reel",
          country_code: "TG",
          country_pack_id: "tg-2026-v2-1",
          accounting_regime: "NORMAL",
          country_pack_effective_from: "2026-01-01",
          expert_confirmation_status: "CONFIRMED",
          hitl_amount_threshold_xof: "1000000",
          hitl_confidence_threshold_bp: 8500,
          reconciliation_date_window_days: 3,
        })
      if (url.pathname === "/settings/demo-links" && request.method === "GET") {
        if (options.listStatus)
          return Response.json({ error: "refusé" }, { status: options.listStatus })
        return Response.json({
          tenant_ids: options.targets ?? ["demo-lome", "demo-abidjan"],
          durable_links: durable,
        })
      }
      if (url.pathname === "/settings/demo-links" && request.method === "POST") {
        const body = (await request.json()) as Record<string, unknown>
        issueBodies.push(body)
        if (options.holdIssue) await options.holdIssue
        if (options.issueStatus)
          return Response.json({ error: "refusé" }, { status: options.issueStatus })
        sequence += 1
        const kind = String(body.kind)
        const invitationId = `invitation-${kind}-${sequence}`
        if (kind === "durable")
          durable = [
            {
              invitation_id: invitationId,
              tenant_id: String(body.tenant_id),
              created_at: now(),
              last_used_at: null,
              issued_by_actor: "operatrice",
            },
            ...durable,
          ]
        return Response.json(
          {
            invitation_id: invitationId,
            tenant_id: body.tenant_id,
            kind,
            link: fakeLink(kind),
            expires_at:
              kind === "durable" ? null : now() + (options.expiresInSeconds ?? 900),
            session_ttl_seconds: 3600,
          },
          { status: 201 },
        )
      }
      const revoke = /^\/settings\/demo-links\/([^/]+)\/revoke$/.exec(url.pathname)
      if (revoke && request.method === "POST") {
        if (options.holdRevoke) await options.holdRevoke
        if (options.revokeStatus)
          return Response.json({ error: "refusé" }, { status: options.revokeStatus })
        const id = decodeURIComponent(revoke[1])
        const link = durable.find((item) => item.invitation_id === id)
        durable = durable.filter((item) => item.invitation_id !== id)
        return Response.json({
          status: "revoked",
          invitation_id: id,
          tenant_id: link?.tenant_id ?? "demo-lome",
          kind: "durable",
        })
      }
      return Response.json({ error: "not found" }, { status: 404 })
    }),
  )
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  })
  render(
    <QueryClientProvider client={client}>
      <MemoryRouter initialEntries={["/settings"]}>
        <App />
      </MemoryRouter>
    </QueryClientProvider>,
  )
  return { seen, issueBodies }
}

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
  resetApiClient()
  clearToken()
  localStorage.clear()
  sessionStorage.clear()
})

const generateButton = () =>
  screen.getByRole("button", { name: /Générer un lien|Génération…/ }) as HTMLButtonElement

test("sans droit confirmé, session démo ou mode manuel : carte masquée", async () => {
  const first = mockApi({ listStatus: 403 })
  expect(await screen.findByRole("heading", { name: "Réglages" })).toBeTruthy()
  await waitFor(() => expect(first.seen).toContain("GET /settings/demo-links"))
  expect(screen.queryByRole("heading", { name: "Liens de démo" })).toBeNull()
  cleanup()

  const demo = mockApi({ authMethod: "demo_session" })
  expect(await screen.findByRole("heading", { name: "Réglages" })).toBeTruthy()
  expect(screen.queryByRole("heading", { name: "Liens de démo" })).toBeNull()
  expect(demo.seen).not.toContain("GET /settings/demo-links")
  cleanup()

  const manual = mockApi({ manual: true })
  expect(await screen.findByRole("heading", { name: "Réglages" })).toBeTruthy()
  expect(screen.queryByRole("heading", { name: "Liens de démo" })).toBeNull()
  expect(manual.seen).not.toContain("GET /settings/demo-links")
})

test("aucune cible accordée et aucun durable : états vides explicites", async () => {
  mockApi({ targets: [] })
  expect(await screen.findByRole("heading", { name: "Liens de démo" })).toBeTruthy()
  expect(screen.getByText(/Aucun tenant de démo ne vous est accordé/)).toBeTruthy()
  expect(screen.getByText(/Aucun lien durable actif/)).toBeTruthy()
  expect(screen.queryByRole("button", { name: "Générer un lien" })).toBeNull()
})

test("jetable : choix cible, double clic bloqué, copie, aucun stockage", async () => {
  let release!: () => void
  const hold = new Promise<void>((resolve) => { release = resolve })
  const { seen, issueBodies } = mockApi({ holdIssue: hold })
  const writeText = vi.fn(async () => undefined)
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: { writeText },
  })
  expect(await screen.findByRole("heading", { name: "Liens de démo" })).toBeTruthy()
  fireEvent.change(screen.getByLabelText("Tenant de démo"), {
    target: { value: "demo-abidjan" },
  })
  fireEvent.click(generateButton())
  fireEvent.click(generateButton())
  await waitFor(() => expect(issueBodies).toHaveLength(1))
  expect(issueBodies[0]).toEqual({ tenant_id: "demo-abidjan", kind: "disposable" })
  release()
  expect(await screen.findByText("Lien jetable prêt à copier")).toBeTruthy()
  expect(screen.getByText(/expire le/)).toBeTruthy()
  expect(screen.getByText(/tenant actif \(tenant-reel\)/)).toBeTruthy()
  fireEvent.click(screen.getByRole("button", { name: "Copier le lien" }))
  expect(await screen.findByText(/Lien copié/)).toBeTruthy()
  expect(writeText).toHaveBeenCalledWith(fakeLink("disposable"))
  expect(seen.filter((call) => call === "POST /settings/demo-links")).toHaveLength(1)
  expect(JSON.stringify(localStorage)).not.toContain(fakeLink("disposable"))
  expect(JSON.stringify(sessionStorage)).not.toContain(fakeLink("disposable"))
  expect(document.querySelector(`a[href="${fakeLink("disposable")}"]`)).toBeNull()
})

test("clipboard refusé : copie manuelle depuis un champ readonly", async () => {
  mockApi()
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: { writeText: vi.fn(async () => { throw new Error("refusé") }) },
  })
  expect(await screen.findByRole("heading", { name: "Liens de démo" })).toBeTruthy()
  fireEvent.click(generateButton())
  expect(await screen.findByText("Lien jetable prêt à copier")).toBeTruthy()
  fireEvent.click(screen.getByRole("button", { name: "Copier le lien" }))
  const input = await screen.findByLabelText(/copiez manuellement/) as HTMLInputElement
  expect(input.readOnly).toBe(true)
  expect(input.value).toBe(fakeLink("disposable"))
})

test("durable : liste rafraîchie, révocation annulée puis confirmée une fois", async () => {
  let release!: () => void
  const hold = new Promise<void>((resolve) => { release = resolve })
  const { seen } = mockApi({ holdRevoke: hold })
  expect(await screen.findByRole("heading", { name: "Liens de démo" })).toBeTruthy()
  fireEvent.click(screen.getByLabelText(/Lien durable/))
  fireEvent.click(generateButton())
  expect(await screen.findByText("Lien durable prêt à copier")).toBeTruthy()
  expect(screen.getAllByText(/sans expiration courte/).length).toBeGreaterThan(0)
  expect(await screen.findByText("invitation-durable-1", { exact: false })).toBeTruthy()

  fireEvent.click(screen.getByRole("button", { name: /Révoquer le lien durable/ }))
  fireEvent.click(screen.getByRole("button", { name: "Annuler" }))
  expect(seen.filter((call) => call.includes("/revoke"))).toHaveLength(0)

  fireEvent.click(screen.getByRole("button", { name: /Révoquer le lien durable/ }))
  const confirm = screen.getByRole("button", { name: "Confirmer la révocation" })
  fireEvent.click(confirm)
  fireEvent.click(confirm)
  await waitFor(() =>
    expect(seen.filter((call) => call.includes("/revoke"))).toHaveLength(1),
  )
  release()
  expect(await screen.findByText(/Aucun lien durable actif/)).toBeTruthy()
  expect(screen.queryByText("Lien durable prêt à copier")).toBeNull()
})

test("quota et erreur de révocation affichés sans perdre la liste", async () => {
  mockApi({
    issueStatus: 429,
    revokeStatus: 500,
    durable: [{
      invitation_id: "invitation-durable-existante-tres-longue-167",
      tenant_id: "demo-lome",
      created_at: now() - 86400,
      last_used_at: now() - 3600,
      issued_by_actor: "operatrice",
    }],
  })
  expect(await screen.findByRole("heading", { name: "Liens de démo" })).toBeTruthy()
  fireEvent.click(generateButton())
  expect(await screen.findByText(/Quota d'émission atteint/)).toBeTruthy()
  fireEvent.click(screen.getByRole("button", { name: /Révoquer le lien durable/ }))
  fireEvent.click(screen.getByRole("button", { name: "Confirmer la révocation" }))
  expect(await screen.findByText(/Révocation non confirmée/)).toBeTruthy()
  expect(screen.getByText(/invitation-durable-existante/)).toBeTruthy()
})

test("droit retiré pendant l'émission : carte et lien effacés", async () => {
  mockApi({ issueStatus: 403 })
  expect(await screen.findByRole("heading", { name: "Liens de démo" })).toBeTruthy()
  fireEvent.click(generateButton())
  await waitFor(() =>
    expect(screen.queryByRole("heading", { name: "Liens de démo" })).toBeNull(),
  )
})

test("jetable expiré : retiré de l'écran avec message", async () => {
  mockApi({ expiresInSeconds: 1 })
  expect(await screen.findByRole("heading", { name: "Liens de démo" })).toBeTruthy()
  fireEvent.click(generateButton())
  expect(await screen.findByText("Lien jetable prêt à copier")).toBeTruthy()
  expect(
    await screen.findByText(/a expiré et a été retiré/, {}, { timeout: 3000 }),
  ).toBeTruthy()
  expect(screen.queryByText("Lien jetable prêt à copier")).toBeNull()
})

test("réponse tardive après changement de mode : aucun lien ancien", async () => {
  let release!: () => void
  const hold = new Promise<void>((resolve) => { release = resolve })
  mockApi({ holdIssue: hold })
  expect(await screen.findByRole("heading", { name: "Liens de démo" })).toBeTruthy()
  fireEvent.click(generateButton())
  await waitFor(() => expect(generateButton().disabled).toBe(true))
  act(() => setApiConfig("ohada_autre", "https://api.example.test"))
  release()
  await waitFor(() =>
    expect(screen.queryByText("Lien jetable prêt à copier")).toBeNull(),
  )
  expect(document.body.textContent).not.toContain(fakeLink("disposable"))
})

test("génération en cours : quitter/revenir Réglages ne perd ni ne double la mutation", async () => {
  let release!: () => void
  const hold = new Promise<void>((resolve) => { release = resolve })
  const { seen } = mockApi({ holdIssue: hold })
  expect(await screen.findByRole("heading", { name: "Liens de démo" })).toBeTruthy()
  fireEvent.click(generateButton())
  await waitFor(() =>
    expect(seen.filter((call) => call === "POST /settings/demo-links")).toHaveLength(1),
  )
  fireEvent.click(screen.getAllByRole("link", { name: "Accueil" })[0])
  expect(await screen.findByRole("heading", { name: /Tableau de bord|Accueil/ })).toBeTruthy()
  fireEvent.click(screen.getAllByRole("link", { name: "Réglages" })[0])
  expect(await screen.findByRole("heading", { name: "Liens de démo" })).toBeTruthy()
  expect(generateButton().disabled).toBe(true)
  fireEvent.click(generateButton())
  expect(seen.filter((call) => call === "POST /settings/demo-links")).toHaveLength(1)
  fireEvent.click(screen.getAllByRole("link", { name: "Accueil" })[0])
  release()
  fireEvent.click(screen.getAllByRole("link", { name: "Réglages" })[0])
  expect(await screen.findByText("Lien jetable prêt à copier")).toBeTruthy()
  expect(seen.filter((call) => call === "POST /settings/demo-links")).toHaveLength(1)
})

test("révocation en cours : quitter/revenir Réglages ne perd ni ne double la mutation", async () => {
  let release!: () => void
  const hold = new Promise<void>((resolve) => { release = resolve })
  const { seen } = mockApi({
    holdRevoke: hold,
    durable: [{
      invitation_id: "invitation-durable-navigation-167",
      tenant_id: "demo-lome",
      created_at: now() - 86400,
      last_used_at: null,
      issued_by_actor: "operatrice",
    }],
  })
  expect(await screen.findByRole("heading", { name: "Liens de démo" })).toBeTruthy()
  fireEvent.click(screen.getByRole("button", { name: /Révoquer le lien durable/ }))
  fireEvent.click(screen.getByRole("button", { name: "Confirmer la révocation" }))
  await waitFor(() =>
    expect(seen.filter((call) => call.includes("/revoke"))).toHaveLength(1),
  )
  fireEvent.click(screen.getAllByRole("link", { name: "Accueil" })[0])
  fireEvent.click(screen.getAllByRole("link", { name: "Réglages" })[0])
  expect(await screen.findByRole("heading", { name: "Liens de démo" })).toBeTruthy()
  const confirm = await screen.findByRole("button", { name: /Révocation…|Confirmer la révocation/ }) as HTMLButtonElement
  expect(confirm.disabled).toBe(true)
  fireEvent.click(confirm)
  expect(seen.filter((call) => call.includes("/revoke"))).toHaveLength(1)
  fireEvent.click(screen.getAllByRole("link", { name: "Accueil" })[0])
  release()
  fireEvent.click(screen.getAllByRole("link", { name: "Réglages" })[0])
  expect(await screen.findByText(/Aucun lien durable actif/)).toBeTruthy()
  expect(seen.filter((call) => call.includes("/revoke"))).toHaveLength(1)
})
