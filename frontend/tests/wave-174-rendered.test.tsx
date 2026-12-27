// Wave #174 rendu : bloc de synchronisation sur compte Wave actif
// uniquement, flag fermé / non configuré sans synchro active,
// résumé + candidats TO_VERIFY explicites en lecture seule, erreur
// 409 sans vider la liste ni réessayer, réponse tardive après
// changement de compte sans vol de sélection ni double POST au
// retour, carte Réglages en lecture seule. Fixtures fictives.
import { QueryClient, QueryClientProvider } from "@tanstack/react-query"
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { MemoryRouter } from "react-router-dom"
import { afterEach, expect, test, vi } from "vitest"
import { resetApiClient } from "../src/api/client.ts"
import { clearToken, setApiConfig } from "../src/api/config.ts"
import { resetWaveSyncStoreForTests } from "../src/features/reconciliation/waveSync.ts"
import App from "../src/App.tsx"

const account = (patch: Record<string, unknown>) => ({
  id: "acc-wave",
  kind: "MOBILE_MONEY",
  label: "Wave entreprise",
  mm_operator: "WAVE",
  external_ref: null,
  ledger_account_code: "5521",
  journal_code: "MM",
  is_active: true,
  created_at: "2026-01-01T00:00:00Z",
  ...patch,
})

const ACCOUNTS = [
  account({ id: "acc-bank", kind: "BANK", label: "Banque Lagune", mm_operator: null, ledger_account_code: "5211", journal_code: "BQ" }),
  account({}),
  account({ id: "acc-wave-off", label: "Wave inactif", is_active: false }),
]

const line = (patch: Record<string, unknown>) => ({
  id: "l-wave-1",
  financial_account_id: "acc-wave",
  document_id: "doc-wave",
  line_no: 1,
  value_date: "2026-01-15",
  label: "Wave mouvement",
  amount_xof: "9900",
  balance_after_xof: "19900",
  counterparty: null,
  bank_ref: "WAVE:tx-fictif:MOVEMENT",
  is_fee: false,
  match_status: "UNMATCHED",
  matched_entry_id: null,
  ...patch,
})

type Options = {
  waveEnabled?: boolean
  waveConfigured?: boolean
  scopes?: string[]
  syncStatus?: number
  syncBody?: unknown
  holdSync?: Promise<void>
  route?: string
}

function mockApi(options: Options = {}) {
  setApiConfig("ohada_test", "https://wave.invalid")
  resetApiClient()
  resetWaveSyncStoreForTests()
  const posts: Array<{ path: string; body: unknown }> = []
  const state = { synced: false }
  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const request = input instanceof Request ? input : new Request(input, init)
      const url = new URL(request.url)
      const path = url.pathname
      if (path === "/me")
        return Response.json({
          tenant_id: "t",
          actor: "admin",
          scopes: options.scopes ?? ["read", "hitl"],
        })
      if (path === "/tenants/t/settings")
        return Response.json({
          tenant_id: "t",
          country_code: "CI",
          country_pack_id: "ci-2026-v2-1",
          accounting_regime: "NORMAL",
          country_pack_effective_from: "2026-01-01",
          expert_confirmation_status: "CONFIRMED",
          hitl_amount_threshold_xof: "1000000",
          hitl_confidence_threshold_bp: 8500,
          reconciliation_date_window_days: 3,
          wave_enabled: options.waveEnabled ?? true,
          wave_configured: options.waveConfigured ?? true,
        })
      if (path === "/tenants/t/financial-accounts")
        return Response.json({ financial_accounts: ACCOUNTS })
      const linesMatch = path.match(/^\/tenants\/t\/financial-accounts\/(.+)\/statement-lines$/)
      if (linesMatch && request.method === "GET") {
        const id = decodeURIComponent(linesMatch[1] as string)
        const rows =
          id === "acc-wave" && state.synced
            ? [line({}), line({ id: "l-wave-fee", line_no: 2, label: "Wave frais", amount_xof: "-100", balance_after_xof: null, bank_ref: "WAVE:tx-fictif:MOVEMENT:FEE", is_fee: true })]
            : id === "acc-bank"
              ? [line({ id: "l-bank", financial_account_id: "acc-bank", label: "Virement client", amount_xof: "54000", bank_ref: "VIR-1" })]
              : []
        return Response.json({ lines: rows })
      }
      if (path.endsWith("/wave-sync/batches") && request.method === "GET") {
        return Response.json({
          batches: state.synced
            ? [
                {
                  id: "batch-1",
                  operator_date: "2026-01-15",
                  status: "TO_VERIFY",
                  imported: 1,
                  already_present: 0,
                  to_verify: 1,
                  last_error_code: null,
                  resume_cursor: null,
                  updated_at: "2026-01-15T12:00:00Z",
                  candidates: [
                    {
                      id: "cand-1",
                      operator_date: "2026-01-15",
                      event_kind: "REVERSAL",
                      reason_code: "AMOUNT_MISMATCH_REF",
                      wallet_amount_xof: "-123456789012",
                      fee_component_xof: "100",
                      principal_amount_xof: "-123456789112",
                      status: "TO_VERIFY",
                    },
                  ],
                },
              ]
            : [],
        })
      }
      if (path.endsWith("/wave-sync") && request.method === "POST") {
        posts.push({ path, body: await request.json().catch(() => ({})) })
        if (options.holdSync) await options.holdSync
        if ((options.syncStatus ?? 200) !== 200)
          return Response.json(options.syncBody ?? { error: "SYNC_IN_PROGRESS" }, {
            status: options.syncStatus,
          })
        state.synced = true
        return Response.json(
          options.syncBody ?? {
            days: [
              {
                date: "2026-01-15",
                status: "TO_VERIFY",
                imported: 1,
                already_present: 0,
                to_verify: 1,
                error: null,
                resume_cursor: null,
              },
            ],
            imported: 1,
            already_present: 0,
            to_verify: 1,
          },
        )
      }
      if (path === "/tenants/t/match-suggestions") return Response.json({ suggestions: [] })
      if (path === "/tenants/t/journal-entries") return Response.json({ entries: [] })
      const allocMatch = path.match(/^\/tenants\/t\/statement-lines\/(.+)\/allocations$/)
      if (allocMatch && request.method === "GET")
        return Response.json({
          statement_line_id: decodeURIComponent(allocMatch[1] as string),
          amount_xof: "9900",
          allocations: [],
          fees_xof: "0",
          fee_lines: [],
          principal_xof: "9900",
        })
      return Response.json({ error: "not found" }, { status: 404 })
    }),
  )
  render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <MemoryRouter initialEntries={[options.route ?? "/reconciliation"]}>
        <App />
      </MemoryRouter>
    </QueryClientProvider>,
  )
  return { posts, state }
}

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
  resetApiClient()
  resetWaveSyncStoreForTests()
  clearToken()
})

async function selectAccount(id: string) {
  const select = (await screen.findByLabelText("Compte financier")) as HTMLSelectElement
  await waitFor(() =>
    expect([...select.options].some((option) => option.value === id)).toBe(true),
  )
  await userEvent.selectOptions(select, id)
}

test("compte Wave actif : bloc, résumé, candidats TO_VERIFY, lignes relues", async () => {
  const { posts } = mockApi()
  expect(await screen.findByRole("heading", { name: "Rapprochement bancaire" })).toBeTruthy()
  expect(screen.queryByRole("heading", { name: "Synchroniser Wave" })).toBeNull()
  await selectAccount("acc-wave")
  const panel = await screen.findByRole("region", { name: "Synchroniser Wave" })
  const to = within(panel).getByLabelText("Au") as HTMLInputElement
  const from = within(panel).getByLabelText("Du") as HTMLInputElement
  expect(to.value).toMatch(/^\d{2}\/\d{2}\/\d{4}$/)
  expect(from.value).toMatch(/^\d{2}\/\d{2}\/\d{4}$/)
  expect(from.value).not.toBe(to.value)
  // Dates du lot fictif.
  fireEvent.change(from, { target: { value: "15/01/2026" } })
  fireEvent.change(to, { target: { value: "15/01/2026" } })
  await userEvent.click(within(panel).getByRole("button", { name: "Synchroniser" }))
  await waitFor(() =>
    expect(panel.textContent).toMatch(/1 importé, 0 déjà présent, 1 à vérifier/),
  )
  expect(posts).toHaveLength(1)
  expect(posts[0]?.body).toEqual({ from_date: "2026-01-15", to_date: "2026-01-15" })
  // TO_VERIFY explicite, motif lisible, montants tabulaires, aucune résolution.
  expect(await within(panel).findByText(/n'ajoute aucune ligne proposée/)).toBeTruthy()
  expect(within(panel).getByText(/Montant différent de la ligne fichier/)).toBeTruthy()
  expect(within(panel).getByText("Extourne")).toBeTruthy()
  expect(panel.textContent).toContain("123")
  expect(within(panel).queryByRole("button", { name: /résoudre|ignorer|rapprocher/i })).toBeNull()
  // Lignes relues après succès.
  expect(await screen.findByRole("button", { name: /Wave mouvement/ })).toBeTruthy()
  expect(screen.getByRole("button", { name: /Wave frais/ })).toBeTruthy()
})

test("flag fermé et non configuré : aucune synchro active, explication", async () => {
  mockApi({ waveEnabled: false, waveConfigured: false })
  await selectAccount("acc-wave")
  const panel = await screen.findByRole("region", { name: "Synchroniser Wave" })
  expect(await within(panel).findByText(/désactivée sur ce serveur/)).toBeTruthy()
  expect(within(panel).queryByRole("button", { name: "Synchroniser" })).toBeNull()
  cleanup()
  vi.unstubAllGlobals()
  mockApi({ waveEnabled: true, waveConfigured: false })
  await selectAccount("acc-wave")
  const panel2 = await screen.findByRole("region", { name: "Synchroniser Wave" })
  expect(await within(panel2).findByText(/non configurée côté serveur/)).toBeTruthy()
  expect(within(panel2).queryByRole("button", { name: "Synchroniser" })).toBeNull()
  expect(within(panel2).queryByLabelText(/clé/i)).toBeNull()
})

test("compte non Wave et Wave inactif : bloc absent", async () => {
  mockApi()
  expect(await screen.findByLabelText("Compte financier")).toBeTruthy()
  expect(screen.queryByRole("heading", { name: "Synchroniser Wave" })).toBeNull()
  await selectAccount("acc-wave-off")
  await waitFor(() =>
    expect((screen.getByLabelText("Compte financier") as HTMLSelectElement).value).toBe("acc-wave-off"),
  )
  expect(screen.queryByRole("heading", { name: "Synchroniser Wave" })).toBeNull()
})

test("erreur 409 : liste intacte, message français, aucun réessai", async () => {
  const { posts } = mockApi({ syncStatus: 409 })
  await selectAccount("acc-wave")
  const panel = await screen.findByRole("region", { name: "Synchroniser Wave" })
  await userEvent.click(await within(panel).findByRole("button", { name: "Synchroniser" }))
  expect(await within(panel).findByText(/déjà en cours pour ce compte/)).toBeTruthy()
  expect(within(panel).getByText(/liste affichée n'a pas été modifiée/)).toBeTruthy()
  expect(posts).toHaveLength(1)
  await waitFor(() =>
    expect(
      (within(panel).getByRole("button", { name: "Synchroniser" }) as HTMLButtonElement).disabled,
    ).toBe(false),
  )
  expect(posts).toHaveLength(1)
})

test("réponse tardive : pas de vol de sélection, pas de double POST au retour", async () => {
  let release: (() => void) | undefined
  const hold = new Promise<void>((resolve) => {
    release = resolve
  })
  const { posts } = mockApi({ holdSync: hold })
  await selectAccount("acc-wave")
  const panel = await screen.findByRole("region", { name: "Synchroniser Wave" })
  await userEvent.click(within(panel).getByRole("button", { name: "Synchroniser" }))
  expect(await within(panel).findByText(/Synchronisation Wave en cours/)).toBeTruthy()
  // Changement de compte pendant le vol, puis retour avant réponse :
  // bouton toujours verrouillé, aucun second POST.
  await selectAccount("acc-bank")
  expect(await screen.findByRole("button", { name: /Virement client/ })).toBeTruthy()
  expect(screen.queryByRole("heading", { name: "Synchroniser Wave" })).toBeNull()
  await selectAccount("acc-wave")
  const panelBack = await screen.findByRole("region", { name: "Synchroniser Wave" })
  const button = within(panelBack).getByRole("button", {
    name: "Synchronisation en cours…",
  }) as HTMLButtonElement
  expect(button.disabled).toBe(true)
  await userEvent.click(button)
  expect(posts).toHaveLength(1)
  // Réponse pendant l'affichage d'un autre compte : sélection intacte.
  await selectAccount("acc-bank")
  release?.()
  await waitFor(() => expect(posts).toHaveLength(1))
  expect((screen.getByLabelText("Compte financier") as HTMLSelectElement).value).toBe("acc-bank")
  expect(screen.getByRole("button", { name: /Virement client/ })).toBeTruthy()
  // Retour sur Wave : le résumé du compte est là, bouton libre.
  await selectAccount("acc-wave")
  const panelFinal = await screen.findByRole("region", { name: "Synchroniser Wave" })
  expect(await within(panelFinal).findByText(/1 importé/)).toBeTruthy()
  expect(
    (within(panelFinal).getByRole("button", { name: "Synchroniser" }) as HTMLButtonElement)
      .disabled,
  ).toBe(false)
})

test("lecture seule : bouton désactivé, droit hitl expliqué", async () => {
  mockApi({ scopes: ["read"] })
  await selectAccount("acc-wave")
  const panel = await screen.findByRole("region", { name: "Synchroniser Wave" })
  const button = (await within(panel).findByRole("button", {
    name: "Synchroniser",
  })) as HTMLButtonElement
  expect(button.disabled).toBe(true)
  expect(within(panel).getByText(/Droit de validation \(hitl\) requis/)).toBeTruthy()
})

test("réglages : carte Wave lecture seule, comptes, dernière synchro, go/no-go", async () => {
  const { state } = mockApi({ route: "/settings" })
  state.synced = true
  const card = await screen.findByRole("region", { name: "Wave" })
  expect(await within(card).findByText(/activée et configurée/)).toBeTruthy()
  expect(within(card).getByText("Wave entreprise")).toBeTruthy()
  expect(within(card).getByText("Wave inactif")).toBeTruthy()
  expect(await within(card).findByText(/Dernière synchronisation réussie/)).toBeTruthy()
  expect(within(card).getByText(/15 janv\. 2026/)).toBeTruthy()
  expect(within(card).getByText(/go\/no-go/)).toBeTruthy()
  expect(within(card).queryByLabelText(/clé/i)).toBeNull()
  expect(within(card).queryByRole("button")).toBeNull()
})
