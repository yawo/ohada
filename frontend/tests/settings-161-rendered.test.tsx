// Réglages #161 rendu : tenant/pays lecture seule (TG sans repli CI,
// métadonnées absentes, chargement, erreur), paramètres admin vs
// lecture seule, brouillon vs valeur enregistrée, PATCH limité aux
// champs modifiés, annulation sans requête, double envoi bloqué,
// saisie plus récente pendant l'attente, erreur conservant le
// brouillon, réponse ancienne ignorée après changement de session
// (même tenant, autre origine), invalidation rapprochement ciblée,
// connexion API (enregistrer et vérifier changé/inchangé, jeton
// masqué, URL vide, effacement, 401/403/réseau, /me tardif).
// App entière, fetch mocké au contrat, fixtures fictives.
import { QueryClient, QueryClientProvider } from "@tanstack/react-query"
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { MemoryRouter } from "react-router-dom"
import { afterEach, expect, test, vi } from "vitest"
import { resetApiClient } from "../src/api/client.ts"
import { clearToken, setApiConfig } from "../src/api/config.ts"
import { tenantSettingsKey } from "../src/features/settings/settingsQuery.ts"
import App from "../src/App.tsx"

const ORIGIN_A = "https://settings-a.invalid"
const ORIGIN_B = "https://settings-b.invalid"
const REMINDER =
  "Les propositions d'achat de l'IA restent soumises à validation humaine, quels que soient les seuils."

type Settings = {
  tenant_id: string
  country_code: string
  country_pack_id: string | null
  accounting_regime: string
  country_pack_effective_from: string | null
  expert_confirmation_status: string
  hitl_amount_threshold_xof: string
  hitl_confidence_threshold_bp: number
  reconciliation_date_window_days: number
}

const baseSettings = (patch: Partial<Settings> = {}): Settings => ({
  tenant_id: "demo-lome",
  country_code: "TG",
  country_pack_id: "tg-2026-v2-1",
  accounting_regime: "NORMAL",
  country_pack_effective_from: "2026-01-01",
  expert_confirmation_status: "CONFIRMED",
  hitl_amount_threshold_xof: "1000000",
  hitl_confidence_threshold_bp: 8500,
  reconciliation_date_window_days: 3,
  ...patch,
})

type Options = {
  configured?: boolean
  baseUrl?: string
  scopes?: string[]
  settings?: Partial<Settings>
  byOrigin?: Record<string, { actor?: string; scopes?: string[]; settings?: Partial<Settings> }>
  actorByToken?: Record<string, string>
  meError?: 401 | 403 | "network"
  settingsError?: boolean
  holdSettings?: Promise<void>
  holdPatch?: Promise<void>
  holdMeOrigin?: string
  holdMe?: Promise<void>
  failPatch?: { current: boolean }
  prefillReconciliation?: boolean
}

function mockApi(options: Options = {}) {
  if (options.configured === false) setApiConfig(null, "")
  else setApiConfig("ohada_test", options.baseUrl ?? ORIGIN_A)
  resetApiClient()
  const seen: string[] = []
  const patches: Array<{ origin: string; path: string; body: Record<string, unknown> }> = []
  const settingsByOrigin = new Map<string, Settings>()
  const settingsFor = (origin: string): Settings => {
    if (!settingsByOrigin.has(origin))
      settingsByOrigin.set(
        origin,
        baseSettings({ ...options.settings, ...options.byOrigin?.[origin]?.settings }),
      )
    return settingsByOrigin.get(origin) as Settings
  }
  vi.stubGlobal("fetch", vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const request = input instanceof Request ? input : new Request(input, init)
    const url = new URL(request.url)
    const origin = url.origin
    seen.push(`${origin} ${request.method} ${url.pathname}`)
    if (url.pathname === "/me") {
      if (options.holdMeOrigin === origin && options.holdMe) await options.holdMe
      if (options.meError === "network") throw new TypeError("réseau coupé")
      if (options.meError) return Response.json({ error: "refusé" }, { status: options.meError })
      const token = (request.headers.get("authorization") ?? "").replace("Bearer ", "")
      return Response.json({
        tenant_id: "demo-lome",
        actor: options.actorByToken?.[token] ?? options.byOrigin?.[origin]?.actor ?? "admin-demo",
        scopes: options.byOrigin?.[origin]?.scopes ?? options.scopes ?? ["read", "hitl", "admin"],
      })
    }
    if (url.pathname === "/tenants/demo-lome/settings" && request.method === "GET") {
      if (options.holdSettings) await options.holdSettings
      if (options.settingsError)
        return Response.json({ error: "réglages en panne" }, { status: 500 })
      return Response.json({ ...settingsFor(origin) })
    }
    if (url.pathname === "/tenants/demo-lome/settings" && request.method === "PATCH") {
      const body = (await request.json()) as Record<string, unknown>
      patches.push({ origin, path: url.pathname, body })
      if (options.holdPatch) await options.holdPatch
      if (options.failPatch?.current)
        return Response.json({ error: "écriture refusée" }, { status: 500 })
      Object.assign(settingsFor(origin), body)
      return Response.json({ ...settingsFor(origin) })
    }
    return Response.json({ error: "not found" }, { status: 404 })
  }))
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  if (options.prefillReconciliation) {
    client.setQueryData(["tenant", "demo-lome", "reconciliation", "accounts"], { ok: true })
    client.setQueryData(["tenant", "autre-tenant", "reconciliation", "accounts"], { ok: true })
  }
  render(
    <QueryClientProvider client={client}>
      <MemoryRouter initialEntries={["/settings"]}>
        <App />
      </MemoryRouter>
    </QueryClientProvider>,
  )
  return { seen, patches, client, settingsFor }
}

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
  resetApiClient()
  clearToken()
})

const meCalls = (seen: string[]) => seen.filter((call) => call.endsWith(" GET /me"))
const daysInput = () => screen.getByLabelText("Fenêtre de rapprochement") as HTMLInputElement
const amountInput = () => screen.getByLabelText("Seuil de montant TTC") as HTMLInputElement
const bpInput = () => screen.getByLabelText("Seuil de confiance") as HTMLInputElement
const saveButton = () =>
  screen.getByRole("button", { name: /Enregistrer les réglages|Enregistrement…/ }) as HTMLButtonElement

test("TG en-tête et cartes, métadonnées, valeurs groupées, connexion vérifiée", async () => {
  mockApi()
  expect(await screen.findByRole("heading", { name: "Réglages" })).toBeTruthy()
  const nav = await screen.findByRole("navigation", { name: "Navigation principale" })
  expect(within(nav).getByRole("link", { name: "Réglages" }).getAttribute("aria-current")).toBe("page")
  expect(screen.getByRole("button", { name: /Copilot \(Phase 3\)/ })).toBeTruthy()
  // Pastille pays de l'en-tête + carte : Togo, jamais repli CI.
  expect((await screen.findAllByText("Togo")).length).toBeGreaterThanOrEqual(2)
  expect(screen.getByText("TG", { exact: true })).toBeTruthy()
  expect(screen.queryByText(/Côte d’Ivoire/)).toBeNull()
  expect(screen.getAllByText("demo-lome").length).toBeGreaterThan(0)
  expect(screen.getByText("tg-2026-v2-1")).toBeTruthy()
  expect(screen.getByText("Système normal")).toBeTruthy()
  expect(screen.getByText("1 janv. 2026")).toBeTruthy()
  expect(screen.getByText("Confirmée")).toBeTruthy()
  expect(screen.getByText("Lecture seule")).toBeTruthy()
  expect(screen.getByText("Modification autorisée")).toBeTruthy()
  // Affichage initial groupé comme la maquette, unités en suffixe.
  expect(daysInput().value).toBe("3")
  expect(amountInput().value).toBe("1 000 000")
  expect(bpInput().value).toBe("8 500")
  expect(screen.getByText("8 500 bp = 85 %. De 0 à 10 000 bp.")).toBeTruthy()
  expect(saveButton().disabled).toBe(true)
  expect(screen.getByText(REMINDER)).toBeTruthy()
  expect(screen.getByText(/sont journalisés/)).toBeTruthy()
  expect(document.body.textContent).not.toContain("Maquette")
  expect(document.body.textContent).not.toContain("Données fictives")
  // Connexion : jeton masqué, acteur et droits du /me réussi.
  const token = screen.getByLabelText("Jeton API du tenant") as HTMLInputElement
  expect(token.type).toBe("password")
  expect(await screen.findByText("API connectée")).toBeTruthy()
  expect(screen.getByText(/Acteur :/)).toBeTruthy()
  expect(screen.getByText("admin-demo")).toBeTruthy()
  expect(screen.getByText("read, hitl, admin")).toBeTruthy()
})

test("métadonnées absentes : Non renseigné, En attente, régime SMT explicite", async () => {
  mockApi({
    settings: {
      country_pack_id: null,
      country_pack_effective_from: null,
      expert_confirmation_status: "PENDING",
      accounting_regime: "SMT",
    },
  })
  expect(await screen.findByText("En attente")).toBeTruthy()
  expect(screen.getAllByText("Non renseigné")).toHaveLength(2)
  expect(screen.getByText("Système minimal de trésorerie (SMT)")).toBeTruthy()
})

test("chargement puis données ; sans connexion, aucune donnée fictive", async () => {
  let release = () => {}
  const hold = new Promise<void>((resolve) => { release = resolve })
  mockApi({ holdSettings: hold })
  expect((await screen.findAllByText(/Chargement de/)).length).toBeGreaterThanOrEqual(1)
  expect(screen.queryByText("tg-2026-v2-1")).toBeNull()
  expect(screen.queryByLabelText("Fenêtre de rapprochement")).toBeNull()
  expect(screen.getByText(REMINDER)).toBeTruthy()
  release()
  expect(await screen.findByText("tg-2026-v2-1")).toBeTruthy()
  cleanup()
  mockApi({ configured: false })
  expect(await screen.findByText("Aucun jeton enregistré")).toBeTruthy()
  expect(screen.queryByText("Togo")).toBeNull()
  expect(screen.queryByLabelText("Fenêtre de rapprochement")).toBeNull()
  expect(screen.getByText(REMINDER)).toBeTruthy()
})

test("erreur de lecture des réglages, réessayer proposé", async () => {
  mockApi({ settingsError: true })
  expect((await screen.findAllByText(/Lecture impossible : réglages en panne/)).length).toBeGreaterThanOrEqual(1)
  expect(screen.getAllByRole("button", { name: "Réessayer" }).length).toBeGreaterThanOrEqual(1)
  expect(screen.queryByText("tg-2026-v2-1")).toBeNull()
})

test("non-admin (read + hitl) : lecture seule, rappel HITL, aucun PATCH", async () => {
  const { patches } = mockApi({ scopes: ["read", "hitl"] })
  expect(await screen.findByText("1 000 000 XOF")).toBeTruthy()
  expect(screen.getByText("3 jours")).toBeTruthy()
  expect(screen.getByText("8 500 bp")).toBeTruthy()
  expect(screen.queryByLabelText("Fenêtre de rapprochement")).toBeNull()
  expect(screen.queryByRole("button", { name: "Enregistrer les réglages" })).toBeNull()
  expect(screen.getByText(REMINDER)).toBeTruthy()
  expect(screen.getByText(/seul le droit settings/)).toBeTruthy()
  expect(patches).toHaveLength(0)
})

test("PATCH limité aux champs modifiés, mise en forme seule non sale, cache à jour", async () => {
  const { patches, client } = mockApi()
  expect(await screen.findByText("tg-2026-v2-1")).toBeTruthy()
  // Même valeur sans séparateurs : pas une modification.
  fireEvent.change(amountInput(), { target: { value: "1000000" } })
  expect(saveButton().disabled).toBe(true)
  expect(screen.queryByText(/modification/)).toBeNull()
  fireEvent.change(daysInput(), { target: { value: "5" } })
  expect(screen.getByText("1 modification non enregistrée")).toBeTruthy()
  expect(screen.getByText("Valeur enregistrée : 3 jours")).toBeTruthy()
  await userEvent.click(saveButton())
  expect(await screen.findByText("Réglages enregistrés.")).toBeTruthy()
  expect(patches).toEqual([
    { origin: ORIGIN_A, path: "/tenants/demo-lome/settings", body: { reconciliation_date_window_days: 5 } },
  ])
  expect(saveButton().disabled).toBe(true)
  expect(daysInput().value).toBe("5")
  const cached = client.getQueryData(tenantSettingsKey("demo-lome")) as Settings
  expect(cached.reconciliation_date_window_days).toBe(5)
})

test("brouillon 3 → 5, annuler sans requête, puis enregistrer confirmé", async () => {
  const { patches } = mockApi()
  expect(await screen.findByText("tg-2026-v2-1")).toBeTruthy()
  fireEvent.change(daysInput(), { target: { value: "5" } })
  expect(screen.getByText("1 modification non enregistrée")).toBeTruthy()
  await userEvent.click(screen.getByRole("button", { name: "Annuler" }))
  expect(daysInput().value).toBe("3")
  expect(screen.queryByText(/modification/)).toBeNull()
  expect(patches).toHaveLength(0)
  fireEvent.change(daysInput(), { target: { value: "5" } })
  await userEvent.click(saveButton())
  expect(await screen.findByText("Réglages enregistrés.")).toBeTruthy()
  expect(patches).toHaveLength(1)
})

test("double envoi bloqué, saisie plus récente conservée à la réponse", async () => {
  let release = () => {}
  const hold = new Promise<void>((resolve) => { release = resolve })
  const { patches } = mockApi({ holdPatch: hold })
  expect(await screen.findByText("tg-2026-v2-1")).toBeTruthy()
  fireEvent.change(daysInput(), { target: { value: "5" } })
  await userEvent.click(saveButton())
  expect(saveButton().disabled).toBe(true)
  expect(saveButton().textContent).toContain("Enregistrement…")
  await userEvent.click(saveButton())
  const form = daysInput().closest("form") as HTMLFormElement
  fireEvent.submit(form)
  expect(patches).toHaveLength(1)
  // Saisie plus récente pendant l'attente.
  fireEvent.change(amountInput(), { target: { value: "2 000 000" } })
  release()
  expect(
    await screen.findByText(
      "Réglages enregistrés. Vos modifications plus récentes ne sont pas encore enregistrées.",
    ),
  ).toBeTruthy()
  expect(daysInput().value).toBe("5")
  expect(amountInput().value).toBe("2 000 000")
  expect(screen.getByText("Valeur enregistrée : 1 000 000 XOF")).toBeTruthy()
  expect(saveButton().disabled).toBe(false)
  await userEvent.click(saveButton())
  expect(await screen.findByText("Réglages enregistrés.")).toBeTruthy()
  expect(patches[1]?.body).toEqual({ hitl_amount_threshold_xof: "2000000" })
})

test("erreur PATCH : brouillon conservé, commandes réactivées, pas de renvoi auto", async () => {
  const failPatch = { current: true }
  const { patches } = mockApi({ failPatch })
  expect(await screen.findByText("tg-2026-v2-1")).toBeTruthy()
  fireEvent.change(daysInput(), { target: { value: "5" } })
  await userEvent.click(saveButton())
  expect(await screen.findByText(/Enregistrement impossible : écriture refusée/)).toBeTruthy()
  expect(daysInput().value).toBe("5")
  expect(saveButton().disabled).toBe(false)
  expect(screen.queryByText("Réglages enregistrés.")).toBeNull()
  expect(patches).toHaveLength(1)
  failPatch.current = false
  await userEvent.click(saveButton())
  expect(await screen.findByText("Réglages enregistrés.")).toBeTruthy()
  expect(patches).toHaveLength(2)
})

test("changement de session pendant PATCH, même tenant autre origine : réponse ancienne ignorée", async () => {
  let release = () => {}
  const hold = new Promise<void>((resolve) => { release = resolve })
  const { patches } = mockApi({
    holdPatch: hold,
    byOrigin: {
      [ORIGIN_B]: {
        actor: "admin-b",
        settings: { reconciliation_date_window_days: 7, hitl_amount_threshold_xof: "2000000" },
      },
    },
  })
  expect(await screen.findByText("tg-2026-v2-1")).toBeTruthy()
  fireEvent.change(daysInput(), { target: { value: "5" } })
  await userEvent.click(saveButton())
  expect(patches).toHaveLength(1)
  act(() => setApiConfig("ohada_autre", ORIGIN_B))
  expect(await screen.findByText("admin-b")).toBeTruthy()
  await waitFor(() => expect(daysInput().value).toBe("7"))
  expect(amountInput().value).toBe("2 000 000")
  release()
  await act(async () => { await Promise.resolve() })
  expect(daysInput().value).toBe("7")
  expect(screen.queryByText(/Réglages enregistrés/)).toBeNull()
  expect(screen.getByText("admin-b")).toBeTruthy()
})

test("PATCH différé, aller-retour de route : relecture alignée, reprise de saisie conservée", async () => {
  let release = () => {}
  const hold = new Promise<void>((resolve) => { release = resolve })
  const { client, patches, settingsFor } = mockApi({ holdPatch: hold })
  expect(await screen.findByText("tg-2026-v2-1")).toBeTruthy()
  fireEvent.change(daysInput(), { target: { value: "5" } })
  await userEvent.click(saveButton())
  expect(saveButton().disabled).toBe(true)
  expect(patches).toHaveLength(1)

  // Quitter puis revenir pendant que le PATCH est en vol : le GET du
  // remontage lit encore 3 j côté serveur.
  await userEvent.click(screen.getByRole("link", { name: "Accueil" }))
  await userEvent.click(screen.getByRole("link", { name: "Réglages" }))
  await waitFor(() => expect(daysInput().value).toBe("3"))
  // Reprise de saisie sur la nouvelle instance avant la réponse, mais
  // un seul PATCH en vol par tenant/session : le second envoi est
  // bloqué (bouton désactivé et garde à la soumission du formulaire),
  // aucun second PATCH ne part avant la fin du premier.
  fireEvent.change(daysInput(), { target: { value: "7" } })
  expect(screen.getByText("Valeur enregistrée : 3 jours")).toBeTruthy()
  expect(saveButton().disabled).toBe(true)
  expect(screen.getAllByText("Enregistrement…").length).toBeGreaterThanOrEqual(1)
  const form = daysInput().closest("form")
  if (form) fireEvent.submit(form)
  await act(async () => { await Promise.resolve() })
  expect(patches).toHaveLength(1)

  release()
  // La référence enregistrée suit le serveur (5 j), le brouillon 7 est
  // conservé, et l'ancien succès ne réapparaît pas.
  expect(await screen.findByText("Valeur enregistrée : 5 jours")).toBeTruthy()
  expect(daysInput().value).toBe("7")
  expect(screen.getByText("1 modification non enregistrée")).toBeTruthy()
  expect(screen.queryByText(/Réglages enregistrés/)).toBeNull()
  // Le premier PATCH terminé, l'envoi du brouillon redevient possible
  // et le serveur comme l'écran confirment 7 j.
  expect(saveButton().disabled).toBe(false)
  await userEvent.click(saveButton())
  expect(await screen.findByText("Réglages enregistrés.")).toBeTruthy()
  expect(patches).toHaveLength(2)
  expect(patches[1].body).toEqual({ reconciliation_date_window_days: 7 })
  expect(daysInput().value).toBe("7")
  expect(settingsFor(ORIGIN_A).reconciliation_date_window_days).toBe(7)

  // Relecture ultérieure (autre changement serveur) : les champs non
  // modifiés adoptent la nouvelle référence, le brouillon en cours est
  // conservé avec sa valeur enregistrée à jour, sans message de succès.
  fireEvent.change(amountInput(), { target: { value: "3 000 000" } })
  Object.assign(settingsFor(ORIGIN_A), {
    reconciliation_date_window_days: 9,
    hitl_amount_threshold_xof: "2000000",
  })
  await act(async () => {
    await client.invalidateQueries({ queryKey: tenantSettingsKey("demo-lome") })
  })
  await waitFor(() => expect(daysInput().value).toBe("9"))
  expect(amountInput().value).toBe("3 000 000")
  expect(screen.getByText("Valeur enregistrée : 2 000 000 XOF")).toBeTruthy()
  expect(screen.queryByText(/Réglages enregistrés/)).toBeNull()
})

test("invalidation rapprochement du seul tenant concerné", async () => {
  const { client } = mockApi({ prefillReconciliation: true })
  expect(await screen.findByText("tg-2026-v2-1")).toBeTruthy()
  fireEvent.change(daysInput(), { target: { value: "5" } })
  await userEvent.click(saveButton())
  expect(await screen.findByText("Réglages enregistrés.")).toBeTruthy()
  await waitFor(() =>
    expect(
      client.getQueryState(["tenant", "demo-lome", "reconciliation", "accounts"])?.isInvalidated,
    ).toBe(true),
  )
  expect(
    client.getQueryState(["tenant", "autre-tenant", "reconciliation", "accounts"])?.isInvalidated,
  ).toBe(false)
})

test("saisie invalide refusée sans PATCH, aide bp dynamique", async () => {
  const { patches } = mockApi()
  expect(await screen.findByText("tg-2026-v2-1")).toBeTruthy()
  fireEvent.change(bpInput(), { target: { value: "9000" } })
  expect(screen.getByText("9 000 bp = 90 %. De 0 à 10 000 bp.")).toBeTruthy()
  fireEvent.change(bpInput(), { target: { value: "8 500" } })
  fireEvent.change(amountInput(), { target: { value: "1 2" } })
  await userEvent.click(saveButton())
  expect(await screen.findByText(/Seuil entier XOF attendu/)).toBeTruthy()
  expect(amountInput().getAttribute("aria-invalid")).toBe("true")
  expect(patches).toHaveLength(0)
})

test("connexion : enregistrer et vérifier, config changée puis inchangée", async () => {
  const { seen } = mockApi({ actorByToken: { ohada_test: "admin-demo", ohada_nouveau: "admin-nouveau" } })
  expect(await screen.findByText("API connectée")).toBeTruthy()
  await waitFor(() => expect(meCalls(seen)).toHaveLength(1))
  const token = screen.getByLabelText("Jeton API du tenant") as HTMLInputElement
  fireEvent.change(token, { target: { value: "ohada_nouveau" } })
  await userEvent.click(screen.getByRole("button", { name: "Enregistrer et vérifier" }))
  expect(await screen.findByText("Configuration enregistrée dans ce navigateur.")).toBeTruthy()
  expect(await screen.findByText("admin-nouveau")).toBeTruthy()
  await waitFor(() => expect(meCalls(seen)).toHaveLength(2))
  // Inchangée : un nouveau GET /me quand même.
  await userEvent.click(screen.getByRole("button", { name: "Enregistrer et vérifier" }))
  await waitFor(() => expect(meCalls(seen)).toHaveLength(3))
  expect(screen.getByText("Configuration enregistrée dans ce navigateur.")).toBeTruthy()
  expect(screen.getByText("API connectée")).toBeTruthy()
})

test("URL vide même origine ; effacer le jeton garde l'URL, identité retirée", async () => {
  // URL vide = même origine : le champ reste vide avec son placeholder
  // (la requête relative elle-même est prouvée en navigateur réel).
  mockApi({ baseUrl: "" })
  expect(await screen.findByRole("heading", { name: "Connexion API" })).toBeTruthy()
  const url = screen.getByLabelText("URL de l'API") as HTMLInputElement
  expect(url.value).toBe("")
  expect(url.placeholder).toBe("Même origine (par défaut)")
  cleanup()
  mockApi()
  expect(await screen.findByText("API connectée")).toBeTruthy()
  await userEvent.click(screen.getByRole("button", { name: "Effacer le jeton" }))
  expect(await screen.findByText("Aucun jeton enregistré")).toBeTruthy()
  expect((screen.getByLabelText("Jeton API du tenant") as HTMLInputElement).value).toBe("")
  expect((screen.getByLabelText("URL de l'API") as HTMLInputElement).value).toBe(ORIGIN_A)
  expect(screen.queryByText("admin-demo")).toBeNull()
  expect(screen.queryByText("tg-2026-v2-1")).toBeNull()
})

test("connexion 401, 403 et erreur réseau distingués", async () => {
  mockApi({ meError: 401 })
  expect(await screen.findByText("Jeton invalide (401)")).toBeTruthy()
  expect(screen.queryByText("API connectée")).toBeNull()
  cleanup()
  mockApi({ meError: 403 })
  expect(await screen.findByText("Accès refusé (403)")).toBeTruthy()
  cleanup()
  mockApi({ meError: "network" })
  expect(await screen.findByText("API injoignable")).toBeTruthy()
})

test("/me tardif après changement de session jamais réaffiché", async () => {
  let release = () => {}
  const hold = new Promise<void>((resolve) => { release = resolve })
  mockApi({
    holdMeOrigin: ORIGIN_A,
    holdMe: hold,
    byOrigin: {
      [ORIGIN_A]: { actor: "ancien-acteur" },
      [ORIGIN_B]: { actor: "nouvel-acteur", settings: { reconciliation_date_window_days: 7 } },
    },
  })
  expect(await screen.findByText("Vérification de la connexion…")).toBeTruthy()
  act(() => setApiConfig("ohada_autre", ORIGIN_B))
  expect(await screen.findByText("nouvel-acteur")).toBeTruthy()
  await waitFor(() => expect(daysInput().value).toBe("7"))
  release()
  await act(async () => { await Promise.resolve() })
  expect(screen.queryByText("ancien-acteur")).toBeNull()
  expect(screen.getByText("nouvel-acteur")).toBeTruthy()
  // Les champs de connexion suivent la session externe.
  expect((screen.getByLabelText("URL de l'API") as HTMLInputElement).value).toBe(ORIGIN_B)
})
