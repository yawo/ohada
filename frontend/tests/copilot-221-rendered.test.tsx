// @vitest-environment jsdom
// Tiroir Copilot rendu (#221) : bouton grisé, raccourcis,
// question sourcée, pastille de citation, refus, plafond,
// double soumission. API simulée au contrat, interface réelle.
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react"
import { QueryClient, QueryClientProvider } from "@tanstack/react-query"
import { MemoryRouter, Route, Routes, useLocation } from "react-router-dom"
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"

import { CopilotDrawer } from "@/components/copilot/CopilotDrawer.tsx"
import { resetApiClient } from "@/api/client.ts"
import { activateBrowserMode } from "@/api/config.ts"

const TENANT = "tenant-a"

function me(copilotEnabled: boolean) {
  return {
    tenant_id: TENANT,
    actor: "reader",
    scopes: ["read"],
    auth_method: "browser_session",
    csrf_token: "csrf-test",
    session_expires_at: Math.floor(Date.now() / 1000) + 3600,
    dossiers: [
      {
        id: TENANT,
        name: "Dossier fictif",
        country_code: "TG",
        scopes: ["read"],
        is_owner: true,
      },
    ],
    cabinet_operator: false,
    active_dossier_removed: false,
    copilot_enabled: copilotEnabled,
  }
}

function answerBody() {
  return {
    query_id: "q-1",
    answer: {
      answer_markdown: "Le total débit est dans les figures.",
      figures: [
        { label: "Total débit", value_xof: "123456789012", source_id: "src-1" },
      ],
      citations: [
        {
          source_id: "src-1",
          label: "Balance générale",
          reader: "balance",
          route: "/etats",
        },
      ],
      unverified_citations: false,
      unverified_figures: false,
    },
    refusal: null,
    sources: [
      {
        source_id: "src-1",
        reader: "balance",
        params: { from: "2026-12-01", to: "2026-12-31" },
        row_count: 3,
        truncated: false,
        route: "/etats",
      },
    ],
    reads_refused: [],
    relaunched: false,
    model: "gemini-fictif",
    elapsed_ms: 12,
    quota: { used_today: 1, limit_today: 100 },
  }
}

let fetchMock: ReturnType<typeof vi.fn>

function mockFetch(copilotEnabled: boolean, queryResponse: () => Response) {
  fetchMock = vi.fn(async (input: RequestInfo | URL) => {
    const url = input instanceof Request ? input.url : String(input)
    if (url.endsWith("/me"))
      return new Response(JSON.stringify(me(copilotEnabled)), {
        status: 200,
        headers: { "content-type": "application/json" },
      })
    if (url.includes("/copilot/query")) return queryResponse()
    return new Response(JSON.stringify({ error: "not_found" }), {
      status: 404,
      headers: { "content-type": "application/json" },
    })
  })
  vi.stubGlobal("fetch", fetchMock)
}

function LocationProbe() {
  const location = useLocation()
  return <div data-testid="location">{location.pathname}</div>
}

function renderDrawer() {
  activateBrowserMode()
  resetApiClient()
  const queryClient = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  })
  return render(
    <QueryClientProvider client={queryClient}>
      <MemoryRouter initialEntries={["/etats/bilan"]}>
        <CopilotDrawer />
        <Routes>
          <Route path="*" element={<LocationProbe />} />
        </Routes>
      </MemoryRouter>
    </QueryClientProvider>,
  )
}

beforeEach(() => {
  localStorage.clear()
})

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
  resetApiClient()
})

describe("CopilotDrawer #221", () => {
  it("bouton grisé quand le Copilot est désactivé", async () => {
    mockFetch(false, () => new Response("{}", { status: 200 }))
    renderDrawer()
    const button = await screen.findByRole("button", { name: /Copilot/ })
    await waitFor(() => expect((button as HTMLButtonElement).disabled).toBe(true))
    expect(screen.queryByText("Copilot (Phase 3)")).toBeNull()
  })

  it("question sourcée, figure formatée, pastille navigable, quota", async () => {
    mockFetch(
      true,
      () =>
        new Response(JSON.stringify(answerBody()), {
          status: 200,
          headers: { "content-type": "application/json" },
        }),
    )
    renderDrawer()
    const button = await screen.findByRole("button", { name: /Copilot/ })
    await waitFor(() => expect((button as HTMLButtonElement).disabled).toBe(false))
    fireEvent.click(button)
    const field = await screen.findByLabelText("Question au Copilot")
    screen.getByText(/partent chez Gemini/)
    fireEvent.change(field, {
      target: { value: "Quel est le total débit ?" },
    })
    fireEvent.click(screen.getByRole("button", { name: "Demander" }))
    await screen.findByText("Le total débit est dans les figures.")
    // 12 chiffres formatés Decimal échelle 0, jamais recalculés.
    screen.getByText(/123.456.789.012 XOF/)
    screen.getByText("1 / 100 questions aujourd'hui")
    // #224 : résumé discret des lectures, dépliable.
    screen.getByText("1 lecture : balance (3 lignes)")
    fireEvent.click(
      screen.getByRole("button", { name: "Balance générale" }),
    )
    await waitFor(() =>
      expect(screen.getByTestId("location").textContent).toBe("/etats"),
    )
    // Charge utile : route de l'écran, aucun tenant dans le corps.
    const call = fetchMock.mock.calls.find((args) =>
      String(args[0] instanceof Request ? args[0].url : args[0]).includes(
        "/copilot/query",
      ),
    )
    const body = JSON.parse(
      call?.[0] instanceof Request
        ? await call[0].clone().text()
        : String(call?.[1]?.body),
    )
    expect(body.context.route).toBe("/etats/bilan")
    expect(body).not.toHaveProperty("tenant_id")
  })

  it("Cmd/Ctrl+K ouvre, Échap ferme et rend le focus", async () => {
    mockFetch(true, () => new Response("{}", { status: 200 }))
    renderDrawer()
    const button = await screen.findByRole("button", { name: /Copilot/ })
    await waitFor(() => expect((button as HTMLButtonElement).disabled).toBe(false))
    fireEvent.keyDown(window, { key: "k", ctrlKey: true })
    await screen.findByLabelText("Question au Copilot")
    fireEvent.keyDown(document, { key: "Escape" })
    await waitFor(() =>
      expect(screen.queryByLabelText("Question au Copilot")).toBeNull(),
    )
    fireEvent.keyDown(window, { key: "i", metaKey: true })
    await screen.findByLabelText("Question au Copilot")
  })

  it("refus nommé et plafond 429 affichés en clair", async () => {
    let calls = 0
    mockFetch(true, () => {
      calls += 1
      if (calls === 1) {
        return new Response(
          JSON.stringify({
            ...answerBody(),
            answer: null,
            sources: [],
            reads_refused: [
              {
                reader: "balance",
                reason: "invalid_params",
                params: { period: "2026-12" },
              },
            ],
            relaunched: true,
            refusal: {
              reason: "COPILOT_UNCITED",
              message_fr:
                "Réponse refusée : aucune source du dossier ne la justifie. Ouvrez l'écran concerné pour vérifier.",
              suggested_route: "/etats/bilan",
            },
          }),
          { status: 200, headers: { "content-type": "application/json" } },
        )
      }
      return new Response(
        JSON.stringify({
          error: "copilot_daily_cap",
          code: "copilot_daily_cap",
          quota: { used_today: 100, limit_today: 100 },
        }),
        { status: 429, headers: { "content-type": "application/json" } },
      )
    })
    renderDrawer()
    const button = await screen.findByRole("button", { name: /Copilot/ })
    await waitFor(() => expect((button as HTMLButtonElement).disabled).toBe(false))
    fireEvent.click(button)
    const field = await screen.findByLabelText("Question au Copilot")
    fireEvent.change(field, { target: { value: "Question ?" } })
    fireEvent.click(screen.getByRole("button", { name: "Demander" }))
    await screen.findByText(/aucune source du dossier/)
    screen.getByRole("button", { name: "Ouvrir l'écran concerné" })
    // #224/#228 : la lecture refusée, son motif et les
    // paramètres demandés sont visibles, texte exact.
    screen.getByText(
      "1 lecture refusée : balance (invalid_params) : period=2026-12",
    )
    fireEvent.change(field, { target: { value: "Encore ?" } })
    fireEvent.click(screen.getByRole("button", { name: "Demander" }))
    await screen.findByText(/Plafond quotidien atteint : 100 \/ 100/)
  })

  it("aucun résumé quand sources et refus sont vides (#224)", async () => {
    mockFetch(
      true,
      () =>
        new Response(
          JSON.stringify({
            ...answerBody(),
            answer: {
              answer_markdown: "Vous êtes sur l'écran du bilan.",
              figures: [],
              citations: [
                {
                  source_id: "screen",
                  label: "Écran courant",
                  reader: "screen",
                  route: "/etats/bilan",
                },
              ],
              unverified_citations: false,
              unverified_figures: false,
            },
            sources: [],
            reads_refused: [],
          }),
          { status: 200, headers: { "content-type": "application/json" } },
        ),
    )
    renderDrawer()
    const button = await screen.findByRole("button", { name: /Copilot/ })
    await waitFor(() => expect((button as HTMLButtonElement).disabled).toBe(false))
    fireEvent.click(button)
    const field = await screen.findByLabelText("Question au Copilot")
    fireEvent.change(field, { target: { value: "Où suis-je ?" } })
    fireEvent.click(screen.getByRole("button", { name: "Demander" }))
    await screen.findByText("Vous êtes sur l'écran du bilan.")
    expect(screen.queryByText(/lecture/)).toBeNull()
  })

  it("double soumission : un seul POST", async () => {
    let resolveQuery: (response: Response) => void = () => {}
    mockFetch(
      true,
      () =>
        new Promise<Response>((resolve) => {
          resolveQuery = resolve
        }) as unknown as Response,
    )
    renderDrawer()
    const button = await screen.findByRole("button", { name: /Copilot/ })
    await waitFor(() => expect((button as HTMLButtonElement).disabled).toBe(false))
    fireEvent.click(button)
    const field = await screen.findByLabelText("Question au Copilot")
    fireEvent.change(field, { target: { value: "Question ?" } })
    const ask = screen.getByRole("button", { name: "Demander" })
    fireEvent.click(ask)
    fireEvent.click(ask)
    screen.getByText("Lecture du dossier…")
    expect(
      (screen.getByRole("button", { name: "Annuler" }) as HTMLButtonElement)
        .disabled,
    ).toBe(false)
    const posts = fetchMock.mock.calls.filter((args) =>
      String(args[0] instanceof Request ? args[0].url : args[0]).includes(
        "/copilot/query",
      ),
    )
    await waitFor(() =>
      expect(
        fetchMock.mock.calls.filter((args) =>
          String(
            args[0] instanceof Request ? args[0].url : args[0],
          ).includes("/copilot/query"),
        ),
      ).toHaveLength(1),
    )
    expect(posts.length).toBeLessThanOrEqual(1)
    resolveQuery(
      new Response(JSON.stringify(answerBody()), {
        status: 200,
        headers: { "content-type": "application/json" },
      }),
    )
    await screen.findByText("Le total débit est dans les figures.")
  })
})
