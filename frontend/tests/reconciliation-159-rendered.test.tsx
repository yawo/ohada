// Rapprochement #159 rendu : filtres serveur (bornes inclusives,
// tous statuts, période inversée sans requête), groupes À traiter /
// Traitées triés date décroissante et compteurs du résultat filtré,
// montants signés NBSP, comparaison sur le mouvement du compte
// financier (total_xof différent), score de règle, états vides /
// sans suggestion / lecture seule, match et ignore (succès, sortie
// de filtre, double envoi, réponse tardive sans vol de sélection,
// changement de ligne pendant « Rapprocher » : succès invalidé,
// 409 refusé et verrou tenant/ligne survivant au démontage),
// 409 avec relecture sans retry ni réactivation, consultation
// MATCHED/IGNORED, ventilation bancaire avec écriture ajoutée à la
// main, sommes/signes invalides, frais Mobile Money préservés.
// Fixtures fictives fidèles au contrat API.
import { QueryClient, QueryClientProvider } from "@tanstack/react-query"
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { MemoryRouter } from "react-router-dom"
import { afterEach, expect, test, vi } from "vitest"
import { resetApiClient } from "../src/api/client.ts"
import { clearToken, setApiConfig } from "../src/api/config.ts"
import { signedXof } from "../src/features/reconciliation/presentation.ts"
import App from "../src/App.tsx"

const NBSP = "\u00a0"
const MINUS = "\u2212"

type Line = {
  id: string
  financial_account_id: string
  document_id: string
  line_no: number
  value_date: string
  label: string
  amount_xof: string
  balance_after_xof: string | null
  counterparty: string | null
  bank_ref: string | null
  is_fee: boolean
  match_status: string
  matched_entry_id: string | null
}

const line = (patch: Partial<Line> & { id: string }): Line => ({
  financial_account_id: "acc-bank",
  document_id: "doc-1",
  line_no: 1,
  value_date: "2026-12-23",
  label: `Ligne ${patch.id}`,
  amount_xof: "-1000",
  balance_after_xof: null,
  counterparty: null,
  bank_ref: null,
  is_fee: false,
  match_status: "UNMATCHED",
  matched_entry_id: null,
  ...patch,
})

const BANK_LINES: Line[] = [
  line({ id: "l-ign", value_date: "2026-12-19", label: "Avis de crédit doublon", amount_xof: "72000", bank_ref: "AV-0049", match_status: "IGNORED" }),
  line({ id: "l-unm", value_date: "2026-12-21", label: "Prélèvement Eau Atelier", amount_xof: "-34750", bank_ref: "PRL-1167" }),
  line({ id: "l-match", value_date: "2026-12-24", label: "Remise de chèques Marcory", amount_xof: "1245000", bank_ref: "REM-0314", match_status: "MATCHED", matched_entry_id: "e-match" }),
  line({ id: "l-sugg2", value_date: "2026-12-22", label: "Virement reçu Comptoir", amount_xof: "560000", bank_ref: "VIR-0818", match_status: "SUGGESTED" }),
  line({ id: "l-alloc", value_date: "2026-12-20", label: "Virement Atelier Palmeraie", amount_xof: "-118000", bank_ref: "VIR-0805", match_status: "MATCHED", matched_entry_id: "e-a" }),
  line({ id: "l-sugg", value_date: "2026-12-23", label: "Virement Coopérative Manguier", amount_xof: "-248500", bank_ref: "VIR-0826", match_status: "SUGGESTED" }),
]

const MM_LINES: Line[] = [
  line({ id: "l-wave", financial_account_id: "acc-mm", value_date: "2026-12-23", label: "Paiement Wave fournisseur", amount_xof: "-100000", bank_ref: "WAV-1" }),
  line({ id: "l-fee", financial_account_id: "acc-mm", value_date: "2026-12-23", label: "Frais Wave", amount_xof: "-1000", is_fee: true }),
]

const entryLine = (line_no: number, account_code: string, debit: string, credit: string) => ({
  line_no, account_code, debit, credit, line_role: "PRINCIPAL",
  third_party_id: null, label: null, tax_rule_id: null,
})

const entry = (patch: Record<string, unknown> & { id: string }) => ({
  tenant_id: "t", journal_code: "BQ", entry_date: "2026-12-22",
  description: `Écriture ${patch.id}`, status: "POSTED", total_xof: "118000",
  created_at: "2026-12-22T10:00:00Z",
  lines: [entryLine(1, "401", "118000", "0"), entryLine(2, "5211", "0", "118000")],
  ...patch,
})

const ENTRIES = [
  // total_xof volontairement différent du mouvement du 5211.
  entry({ id: "e1", description: "Règlement fournisseur Coopérative", total_xof: "999999",
    lines: [entryLine(1, "401", "248500", "0"), entryLine(2, "5211", "0", "248500")] }),
  entry({ id: "e2", description: "Encaissement client Comptoir", entry_date: "2026-12-22", total_xof: "560000",
    lines: [entryLine(1, "5211", "560000", "0"), entryLine(2, "411", "0", "560000")] }),
  entry({ id: "e-match", description: "Remise de chèques comptabilisée", entry_date: "2026-12-24", total_xof: "1245000",
    lines: [entryLine(1, "5211", "1245000", "0"), entryLine(2, "511", "0", "1245000")] }),
  entry({ id: "e-a", description: "Charge atelier A", entry_date: "2026-12-20", total_xof: "70000",
    lines: [entryLine(1, "624", "70000", "0"), entryLine(2, "5211", "0", "70000")] }),
  entry({ id: "e-b", description: "Charge atelier B", entry_date: "2026-12-20", total_xof: "48000",
    lines: [entryLine(1, "605", "48000", "0"), entryLine(2, "5211", "0", "48000")] }),
  entry({ id: "e-c", description: "Paiement Wave comptabilisé", entry_date: "2026-12-23", total_xof: "99000",
    lines: [entryLine(1, "401", "99000", "0"), entryLine(2, "5521", "0", "99000")] }),
]

const SUGGESTIONS: Record<string, Array<Record<string, unknown>>> = {
  "l-sugg": [{ id: "s1", statement_line_id: "l-sugg", candidate_entry_id: "e1", score: 9000, rule_applied: "AMOUNT_DATE", created_at: "2026-12-23T10:00:00Z" }],
  "l-sugg2": [{ id: "s2", statement_line_id: "l-sugg2", candidate_entry_id: "e2", score: 10000, rule_applied: "SAME_REFERENCE", created_at: "2026-12-22T10:00:00Z" }],
}

type Options = {
  scopes?: string[]
  country?: string
  accounts?: Array<Record<string, unknown>>
  bankLines?: Line[]
  linesFail?: boolean
  matchConflict?: boolean
  holdMatch?: Promise<void>
  holdEntryId?: string
  holdEntry?: Promise<void>
  entryFailIds?: string[]
  entries?: typeof ENTRIES
  suggestions?: typeof SUGGESTIONS
}

function mockApi(options: Options = {}) {
  setApiConfig("ohada_test", "https://recon.invalid")
  resetApiClient()
  const seen: string[] = []
  const posts: Array<{ path: string; body: unknown }> = []
  const state = {
    bank: (options.bankLines ?? BANK_LINES).map((row) => ({ ...row })),
    mm: MM_LINES.map((row) => ({ ...row })),
    allocations: {
      "l-alloc": [
        { entry_id: "e-a", amount_xof: "-70000" },
        { entry_id: "e-b", amount_xof: "-48000" },
      ],
    } as Record<string, Array<{ entry_id: string; amount_xof: string }>>,
  }
  const entries = options.entries ?? ENTRIES
  const suggestions = options.suggestions ?? SUGGESTIONS
  vi.stubGlobal("fetch", vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const request = input instanceof Request ? input : new Request(input, init)
    const url = new URL(request.url)
    const path = url.pathname
    seen.push(`${request.method} ${path}${url.search}`)
    if (path === "/me")
      return Response.json({ tenant_id: "t", actor: "admin", scopes: options.scopes ?? ["read", "hitl"] })
    if (path === "/tenants/t/settings")
      return Response.json({ country_code: options.country ?? "TG", reconciliation_date_window_days: 3, hitl_confidence_threshold_bp: 8500 })
    if (path === "/tenants/t/financial-accounts")
      return Response.json({ financial_accounts: options.accounts ?? [
        { id: "acc-bank", kind: "BANK", label: "Banque Lagune", mm_operator: null, external_ref: null, ledger_account_code: "5211", journal_code: "BQ", is_active: true, created_at: "2026-12-01T00:00:00Z" },
        { id: "acc-mm", kind: "MOBILE_MONEY", label: "Wave", mm_operator: "WAVE", external_ref: null, ledger_account_code: "5521", journal_code: "MM", is_active: true, created_at: "2026-12-01T00:00:00Z" },
      ] })
    const linesMatch = path.match(/^\/tenants\/t\/financial-accounts\/(.+)\/statement-lines$/)
    if (linesMatch && request.method === "GET") {
      if (options.linesFail) return Response.json({ error: "relevé en panne" }, { status: 500 })
      const rows = decodeURIComponent(linesMatch[1] as string) === "acc-mm" ? state.mm : state.bank
      const q = url.searchParams
      return Response.json({ lines: rows.filter((row) =>
        (!q.get("from") || row.value_date >= (q.get("from") as string)) &&
        (!q.get("to") || row.value_date <= (q.get("to") as string)) &&
        (!q.get("match_status") || row.match_status === q.get("match_status"))) })
    }
    if (path === "/tenants/t/match-suggestions")
      return Response.json({ suggestions: suggestions[url.searchParams.get("statement_line_id") ?? ""] ?? [] })
    if (path === "/tenants/t/journal-entries" && request.method === "GET")
      return Response.json({ entries: entries.filter((row) => row.status === "POSTED") })
    const detailMatch = path.match(/^\/tenants\/t\/journal-entries\/(.+)$/)
    if (detailMatch && request.method === "GET") {
      const id = decodeURIComponent(detailMatch[1] as string)
      if (options.holdEntryId === id && options.holdEntry) await options.holdEntry
      if (options.entryFailIds?.includes(id))
        return Response.json({ error: "détail en panne" }, { status: 500 })
      const found = entries.find((row) => row.id === id)
      if (!found) return Response.json({ error: "introuvable" }, { status: 404 })
      return Response.json({ entry: found })
    }
    const allocMatch = path.match(/^\/tenants\/t\/statement-lines\/(.+)\/allocations$/)
    if (allocMatch && request.method === "GET") {
      const id = decodeURIComponent(allocMatch[1] as string)
      const row = [...state.bank, ...state.mm].find((item) => item.id === id)
      return Response.json({
        statement_line_id: id, amount_xof: row?.amount_xof ?? "0",
        allocations: state.allocations[id] ?? [], fees_xof: "0", fee_lines: [],
        principal_xof: row?.amount_xof ?? "0",
      })
    }
    if (request.method === "POST") {
      const body = await request.json().catch(() => ({}))
      posts.push({ path, body })
      const actionMatch = path.match(/^\/tenants\/t\/statement-lines\/(.+)\/(match|ignore|allocations)$/)
      if (actionMatch) {
        const id = decodeURIComponent(actionMatch[1] as string)
        const kind = actionMatch[2] as string
        if (kind === "match" && options.holdMatch) await options.holdMatch
        if (kind === "match" && options.matchConflict)
          return Response.json({ error: "écriture candidate extournée" }, { status: 409 })
        const row = [...state.bank, ...state.mm].find((item) => item.id === id)
        if (row) {
          if (kind === "match") { row.match_status = "MATCHED"; row.matched_entry_id = "e1" }
          if (kind === "ignore") row.match_status = "IGNORED"
          if (kind === "allocations") {
            state.allocations[id] = body.allocations ?? []
            if ((body.allocations ?? []).length > 0) row.match_status = "MATCHED"
          }
        }
        return Response.json({ id, match_status: row?.match_status ?? "MATCHED", matched_entry_id: row?.matched_entry_id ?? null })
      }
    }
    return Response.json({ error: "not found" }, { status: 404 })
  }))
  render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <MemoryRouter initialEntries={["/reconciliation"]}>
        <App />
      </MemoryRouter>
    </QueryClientProvider>,
  )
  return { seen, posts, state }
}

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
  resetApiClient()
  clearToken()
})

const linesCalls = (seen: string[]) => seen.filter((call) => call.includes("/statement-lines"))

test("montants signés : +, −, zéro sans signe, NBSP, précision i64", () => {
  expect(signedXof("560000")).toBe(`+560${NBSP}000${NBSP}XOF`)
  expect(signedXof("-248500")).toBe(`${MINUS}248${NBSP}500${NBSP}XOF`)
  expect(signedXof("0")).toBe(`0${NBSP}XOF`)
  expect(signedXof("9223372036854775807")).toContain(`9${NBSP}223${NBSP}372`)
})

test("groupes, tri, compteurs filtrés, pays TG, aucune lecture de détail avant sélection", async () => {
  const { seen } = mockApi()
  expect(await screen.findByRole("heading", { name: "Rapprochement bancaire" })).toBeTruthy()
  const nav = screen.getByRole("navigation", { name: "Navigation principale" })
  expect(within(nav).getByRole("link", { name: "Rapprochement" }).getAttribute("aria-current")).toBe("page")
  expect(await screen.findByText("Togo")).toBeTruthy()
  expect(screen.queryByText("Côte d’Ivoire")).toBeNull()
  expect(screen.getByRole("button", { name: /Copilot \(Phase 3\)/ })).toBeTruthy()
  expect(document.body.textContent).not.toContain("Données fictives")
  expect(document.body.textContent).not.toContain("Maquette statique")
  expect(await screen.findByText("6 lignes sur la période")).toBeTruthy()
  expect(screen.getByText("Fenêtre de rapprochement :")).toBeTruthy()
  expect(screen.getByText("3 jours")).toBeTruthy()
  // Ordre À traiter : 23, 22, 21 ; Traitées : 24, 20, 19.
  const labels = ["Virement Coopérative Manguier", "Virement reçu Comptoir", "Prélèvement Eau Atelier",
    "Remise de chèques Marcory", "Virement Atelier Palmeraie", "Avis de crédit doublon"]
  const positions = labels.map((label) => document.body.textContent?.indexOf(label) ?? -1)
  expect(positions).toEqual([...positions].sort((a, b) => a - b))
  expect(screen.getByText("À traiter")).toBeTruthy()
  expect(screen.getByText("Traitées")).toBeTruthy()
  expect(screen.getAllByText("3 lignes")).toHaveLength(2)
  for (const label of ["Suggestion", "À rapprocher", "Rapprochée", "Ignorée"])
    expect(screen.getAllByText(label).length).toBeGreaterThan(0)
  expect(document.body.textContent).toContain(`${MINUS}248${NBSP}500${NBSP}XOF`)
  expect(document.body.textContent).toContain(`+560${NBSP}000${NBSP}XOF`)
  expect(document.body.textContent).toContain(`+1${NBSP}245${NBSP}000${NBSP}XOF`)
  // Sans sélection, aucune suggestion ni détail d'écriture lu.
  expect(screen.getByText("Aucune ligne sélectionnée")).toBeTruthy()
  expect(seen.some((call) => call.includes("match-suggestions"))).toBe(false)
  expect(seen.some((call) => /journal-entries\//.test(call))).toBe(false)
  const first = linesCalls(seen)[0] as string
  expect(first).not.toContain("match_status=")
  expect(first).not.toContain("from=")
})

test("filtres serveur bornes/statut, période inversée sans requête", async () => {
  const { seen } = mockApi()
  expect(await screen.findByText("6 lignes sur la période")).toBeTruthy()
  fireEvent.change(screen.getByLabelText("Du"), { target: { value: "2026-12-21" } })
  await waitFor(() => expect(linesCalls(seen).at(-1)).toContain("from=2026-12-21"))
  fireEvent.change(screen.getByLabelText("Au"), { target: { value: "2026-12-23" } })
  await waitFor(() => expect(linesCalls(seen).at(-1)).toContain("to=2026-12-23"))
  expect(await screen.findByText("3 lignes sur la période")).toBeTruthy()
  await userEvent.selectOptions(screen.getByLabelText("Statut"), "SUGGESTED")
  await waitFor(() => expect(linesCalls(seen).at(-1)).toContain("match_status=SUGGESTED"))
  expect(await screen.findByText("2 lignes sur la période")).toBeTruthy()
  await userEvent.selectOptions(screen.getByLabelText("Statut"), "")
  await waitFor(() => expect(linesCalls(seen).at(-1)).not.toContain("match_status="))
  const before = linesCalls(seen).length
  fireEvent.change(screen.getByLabelText("Du"), { target: { value: "2026-12-24" } })
  expect(await screen.findByText(/Période inversée/)).toBeTruthy()
  expect(linesCalls(seen)).toHaveLength(before)
})

test("comparaison mouvement du compte, écart, score de règle, match succès", async () => {
  const { posts } = mockApi()
  await userEvent.click(await screen.findByRole("button", { name: /Virement Coopérative Manguier/ }))
  const detail = screen.getByLabelText("Détail de la ligne sélectionnée")
  expect((await within(detail).findAllByText("Règlement fournisseur Coopérative")).length).toBeGreaterThan(0)
  expect(detail.textContent).toContain("Mouvement du 5211")
  expect(detail.textContent).toContain(`${MINUS}248${NBSP}500${NBSP}XOF`)
  expect(detail.textContent).not.toContain(`999${NBSP}999`)
  expect(detail.textContent).toContain(`0${NBSP}XOF`)
  expect(detail.textContent).toContain("Montant et date proches · score de règle 90 % · écart de date : 1 jour")
  expect(detail.textContent).not.toContain("confiance IA")
  expect(within(detail).getByText("Comptabilisée")).toBeTruthy()
  // Aucun champ de frais sur un compte bancaire.
  expect(within(detail).queryByLabelText(/Frais Wave/)).toBeNull()
  await userEvent.click(within(detail).getByRole("button", { name: "Rapprocher" }))
  expect(await screen.findByText("Ligne rapprochée.")).toBeTruthy()
  expect(posts).toEqual([{ path: "/tenants/t/statement-lines/l-sugg/match", body: { suggestion_id: "s1" } }])
  expect(await within(detail).findByText("Écriture liée")).toBeTruthy()
  expect(within(detail).queryByRole("button", { name: "Rapprocher" })).toBeNull()
  expect(within(detail).queryByRole("button", { name: "Ignorer cette ligne" })).toBeNull()
})

test("ignore sous filtre : la ligne sort du résultat, confirmation conservée", async () => {
  mockApi()
  expect(await screen.findByText("6 lignes sur la période")).toBeTruthy()
  await userEvent.selectOptions(screen.getByLabelText("Statut"), "SUGGESTED")
  expect(await screen.findByText("2 lignes sur la période")).toBeTruthy()
  await userEvent.click(screen.getByRole("button", { name: /Virement Coopérative Manguier/ }))
  const detail = screen.getByLabelText("Détail de la ligne sélectionnée")
  await userEvent.click(await within(detail).findByRole("button", { name: "Ignorer cette ligne" }))
  expect(await screen.findByText("Ligne ignorée.")).toBeTruthy()
  expect(await screen.findByText("1 ligne sur la période")).toBeTruthy()
  expect(screen.queryByRole("button", { name: /Virement Coopérative Manguier/ })).toBeNull()
  expect(screen.getByText("Aucune ligne sélectionnée")).toBeTruthy()
})

test("409 : conflit expliqué, relecture, aucun retry, suggestion non réactivée", async () => {
  const { seen, posts } = mockApi({ matchConflict: true })
  await userEvent.click(await screen.findByRole("button", { name: /Virement Coopérative Manguier/ }))
  const detail = screen.getByLabelText("Détail de la ligne sélectionnée")
  const before = linesCalls(seen).length
  await userEvent.click(await within(detail).findByRole("button", { name: "Rapprocher" }))
  expect(await screen.findByText(/Conflit : le serveur a refusé/)).toBeTruthy()
  expect(document.body.textContent).toContain("écriture candidate extournée")
  await waitFor(() => expect(linesCalls(seen).length).toBeGreaterThan(before))
  expect(posts).toHaveLength(1)
  const refused = await within(detail).findByRole("button", { name: "Rapprocher" }) as HTMLButtonElement
  expect(refused.disabled).toBe(true)
  expect(within(detail).getByText(/confirmation reste désactivée/)).toBeTruthy()
  const ignore = within(detail).getByRole("button", { name: "Ignorer cette ligne" }) as HTMLButtonElement
  expect(ignore.disabled).toBe(false)
  expect(screen.queryByText("Ligne rapprochée.")).toBeNull()
})

test("double envoi bloqué et réponse tardive sans vol après changement de compte", async () => {
  let release = () => {}
  const hold = new Promise<void>((resolve) => { release = resolve })
  const { posts } = mockApi({ holdMatch: hold })
  await userEvent.click(await screen.findByRole("button", { name: /Virement Coopérative Manguier/ }))
  const detail = screen.getByLabelText("Détail de la ligne sélectionnée")
  const match = await within(detail).findByRole("button", { name: "Rapprocher" })
  await userEvent.click(match)
  expect((match as HTMLButtonElement).disabled).toBe(true)
  await userEvent.click(match)
  expect(posts).toHaveLength(1)
  // Changement de compte pendant le POST, puis réponse tardive.
  await userEvent.selectOptions(screen.getByLabelText("Compte financier"), "acc-mm")
  expect(await screen.findByRole("button", { name: /Paiement Wave fournisseur/ })).toBeTruthy()
  release()
  await waitFor(() => expect(posts).toHaveLength(1))
  expect(screen.queryByText("Ligne rapprochée.")).toBeNull()
  expect(screen.getByText("Aucune ligne sélectionnée")).toBeTruthy()
  expect(screen.queryByText(/Coopérative Manguier/)).toBeNull()
})

test("changement de ligne pendant Rapprocher : succès invalidé, sélection B intacte", async () => {
  let release = () => {}
  const hold = new Promise<void>((resolve) => { release = resolve })
  const { posts } = mockApi({ holdMatch: hold })
  await userEvent.click(await screen.findByRole("button", { name: /Virement Coopérative Manguier/ }))
  const detailOf = () => screen.getByLabelText("Détail de la ligne sélectionnée")
  await userEvent.click(await within(detailOf()).findByRole("button", { name: "Rapprocher" }))
  await userEvent.click(screen.getByRole("button", { name: /Virement reçu Comptoir/ }))
  expect(await within(detailOf()).findByRole("heading", { name: "Virement reçu Comptoir" })).toBeTruthy()
  release()
  // L'invalidation survit au démontage : A passe « Rapprochée ».
  await waitFor(() =>
    expect(screen.getByRole("button", { name: /Virement Coopérative Manguier/ }).textContent)
      .toContain("Rapprochée"))
  expect(posts).toHaveLength(1)
  // Aucun effet visuel sur B : ni bannière ni vol de sélection.
  expect(screen.queryByText("Ligne rapprochée.")).toBeNull()
  expect(within(detailOf()).getByRole("heading", { name: "Virement reçu Comptoir" })).toBeTruthy()
})

test("changement de ligne pendant Rapprocher : 409 refusé, suggestion non réactivée au retour", async () => {
  let release = () => {}
  const hold = new Promise<void>((resolve) => { release = resolve })
  const { seen, posts } = mockApi({ holdMatch: hold, matchConflict: true })
  await userEvent.click(await screen.findByRole("button", { name: /Virement Coopérative Manguier/ }))
  const detailOf = () => screen.getByLabelText("Détail de la ligne sélectionnée")
  await userEvent.click(await within(detailOf()).findByRole("button", { name: "Rapprocher" }))
  await userEvent.click(screen.getByRole("button", { name: /Virement reçu Comptoir/ }))
  expect(await within(detailOf()).findByRole("heading", { name: "Virement reçu Comptoir" })).toBeTruthy()
  const before = linesCalls(seen).length
  release()
  // Relecture après 409 malgré le démontage, sans bannière sur B.
  await waitFor(() => expect(linesCalls(seen).length).toBeGreaterThan(before))
  expect(screen.queryByText(/Conflit : le serveur a refusé/)).toBeNull()
  expect(posts).toHaveLength(1)
  await userEvent.click(screen.getByRole("button", { name: /Virement Coopérative Manguier/ }))
  const refused = await within(detailOf()).findByRole("button", { name: "Rapprocher" }) as HTMLButtonElement
  expect(refused.disabled).toBe(true)
  expect(within(detailOf()).getByText(/confirmation reste désactivée/)).toBeTruthy()
  expect(posts).toHaveLength(1)
})

test("retour sur la ligne avant la réponse : verrou conservé, aucun second POST", async () => {
  let release = () => {}
  const hold = new Promise<void>((resolve) => { release = resolve })
  const { posts } = mockApi({ holdMatch: hold })
  await userEvent.click(await screen.findByRole("button", { name: /Virement Coopérative Manguier/ }))
  const detailOf = () => screen.getByLabelText("Détail de la ligne sélectionnée")
  await userEvent.click(await within(detailOf()).findByRole("button", { name: "Rapprocher" }))
  await userEvent.click(screen.getByRole("button", { name: /Virement reçu Comptoir/ }))
  await userEvent.click(screen.getByRole("button", { name: /Virement Coopérative Manguier/ }))
  const match = await within(detailOf()).findByRole("button", { name: "Rapprocher" }) as HTMLButtonElement
  expect(match.disabled).toBe(true)
  await userEvent.click(match)
  expect(posts).toHaveLength(1)
  release()
  await waitFor(() =>
    expect(screen.getByRole("button", { name: /Virement Coopérative Manguier/ }).textContent)
      .toContain("Rapprochée"))
  expect(posts).toHaveLength(1)
})

test("changement rapide de ligne : pas de détail périmé", async () => {
  let release = () => {}
  const hold = new Promise<void>((resolve) => { release = resolve })
  mockApi({ holdEntryId: "e1", holdEntry: hold })
  await userEvent.click(await screen.findByRole("button", { name: /Virement Coopérative Manguier/ }))
  await userEvent.click(screen.getByRole("button", { name: /Prélèvement Eau Atelier/ }))
  const detail = screen.getByLabelText("Détail de la ligne sélectionnée")
  expect(await within(detail).findByText(/Aucune écriture comptabilisée proposée/)).toBeTruthy()
  release()
  await waitFor(() => expect(within(detail).queryByText("Règlement fournisseur Coopérative")).toBeNull())
  expect(within(detail).getByRole("heading", { name: "Prélèvement Eau Atelier" })).toBeTruthy()
})

test("candidate indisponible ou sans ligne du compte : aucun montant inventé", async () => {
  mockApi({ entryFailIds: ["e1"] })
  await userEvent.click(await screen.findByRole("button", { name: /Virement Coopérative Manguier/ }))
  const detail = screen.getByLabelText("Détail de la ligne sélectionnée")
  expect(await within(detail).findByText(/comparaison indisponible/)).toBeTruthy()
  expect(within(detail).getAllByText("Indisponible")).toHaveLength(2)
})

test("lecture seule : détail visible, aucune action d'écriture", async () => {
  mockApi({ scopes: ["read"] })
  await userEvent.click(await screen.findByRole("button", { name: /Virement Coopérative Manguier/ }))
  const detail = screen.getByLabelText("Détail de la ligne sélectionnée")
  expect((await within(detail).findAllByText("Règlement fournisseur Coopérative")).length).toBeGreaterThan(0)
  expect(within(detail).getByText(/Lecture seule/)).toBeTruthy()
  expect(within(detail).queryByRole("button", { name: "Rapprocher" })).toBeNull()
  expect(within(detail).queryByRole("button", { name: "Ignorer cette ligne" })).toBeNull()
  expect(within(detail).queryByText("Répartir le montant")).toBeNull()
})

test("consultation MATCHED ventilée et IGNORED, sans bouton d'écriture", async () => {
  mockApi()
  await userEvent.click(await screen.findByRole("button", { name: /Virement Atelier Palmeraie/ }))
  const detail = screen.getByLabelText("Détail de la ligne sélectionnée")
  expect(await within(detail).findByText(/Répartie sur 2 écritures/)).toBeTruthy()
  expect(detail.textContent).toContain(`${MINUS}70${NBSP}000${NBSP}XOF`)
  expect(detail.textContent).toContain(`${MINUS}48${NBSP}000${NBSP}XOF`)
  expect(within(detail).queryByRole("button", { name: "Rapprocher" })).toBeNull()
  expect(within(detail).queryByText("Répartir le montant")).toBeNull()
  await userEvent.click(screen.getByRole("button", { name: /Avis de crédit doublon/ }))
  const ignoredDetail = screen.getByLabelText("Détail de la ligne sélectionnée")
  expect(await within(ignoredDetail).findByRole("heading", { name: "Ligne ignorée" })).toBeTruthy()
  expect(within(ignoredDetail).getByText(/aucune écriture ne lui est associée/)).toBeTruthy()
})

test("ventilation bancaire sans suggestion, écritures ajoutées à la main, somme invalide rejetée", async () => {
  const { posts, state } = mockApi()
  await userEvent.click(await screen.findByRole("button", { name: /Prélèvement Eau Atelier/ }))
  const detail = screen.getByLabelText("Détail de la ligne sélectionnée")
  expect(await within(detail).findByText(/Aucune écriture comptabilisée proposée/)).toBeTruthy()
  await userEvent.click(within(detail).getByText("Répartir le montant"))
  expect(within(detail).getByText(/Au plus 50 écritures comptabilisées/)).toBeTruthy()
  const selector = within(detail).getByLabelText(/Ajouter une écriture comptabilisée/)
  await userEvent.selectOptions(selector, "e-a")
  await userEvent.click(within(detail).getByRole("button", { name: "Ajouter" }))
  await userEvent.selectOptions(selector, "e-b")
  await userEvent.click(within(detail).getByRole("button", { name: "Ajouter" }))
  const amounts = within(detail).getAllByLabelText(/Écriture choisie/)
  await userEvent.type(amounts[0] as HTMLElement, "-20000")
  await userEvent.type(amounts[1] as HTMLElement, "-10000")
  await userEvent.click(within(detail).getByRole("button", { name: "Répartir" }))
  expect(await within(detail).findByText(/somme des ventilations doit égaler exactement/)).toBeTruthy()
  expect(posts).toHaveLength(0)
  await userEvent.clear(amounts[1] as HTMLElement)
  await userEvent.type(amounts[1] as HTMLElement, "-14750")
  await userEvent.click(within(detail).getByRole("button", { name: "Répartir" }))
  expect(await screen.findByText(/Montant réparti sur 2 écritures/)).toBeTruthy()
  expect(posts).toEqual([{
    path: "/tenants/t/statement-lines/l-unm/allocations",
    body: { allocations: [
      { entry_id: "e-a", amount_xof: "-20000" },
      { entry_id: "e-b", amount_xof: "-14750" },
    ] },
  }])
  // Libellé et montant importés inchangés côté serveur fictif.
  expect(state.bank.find((row) => row.id === "l-unm")?.amount_xof).toBe("-34750")
  expect(state.bank.find((row) => row.id === "l-unm")?.label).toBe("Prélèvement Eau Atelier")
})

test("Mobile Money : frais + principal, pas de champ frais sur la ligne de frais", async () => {
  const { posts } = mockApi()
  expect(await screen.findByText("6 lignes sur la période")).toBeTruthy()
  await userEvent.selectOptions(screen.getByLabelText("Compte financier"), "acc-mm")
  await userEvent.click(await screen.findByRole("button", { name: /Paiement Wave fournisseur/ }))
  const detail = screen.getByLabelText("Détail de la ligne sélectionnée")
  await userEvent.click(await within(detail).findByText("Répartir le montant"))
  const selector = within(detail).getByLabelText(/Ajouter une écriture comptabilisée/)
  await userEvent.selectOptions(selector, "e-c")
  await userEvent.click(within(detail).getByRole("button", { name: "Ajouter" }))
  await userEvent.type(within(detail).getByLabelText(/Écriture choisie/), "-99000")
  await userEvent.type(within(detail).getByLabelText("Frais Wave (XOF)"), "1000")
  await userEvent.click(within(detail).getByRole("button", { name: "Répartir" }))
  expect(await screen.findByText(/Montant réparti sur 1 écriture \+ 1 000 XOF de frais/)).toBeTruthy()
  expect(posts).toEqual([{
    path: "/tenants/t/statement-lines/l-wave/allocations",
    body: { allocations: [{ entry_id: "e-c", amount_xof: "-99000" }], fee_amount: "1000" },
  }])
  await userEvent.click(screen.getByRole("button", { name: /Frais Wave/ }))
  const feeDetail = screen.getByLabelText("Détail de la ligne sélectionnée")
  await userEvent.click(await within(feeDetail).findByText("Répartir le montant"))
  expect(within(feeDetail).queryByLabelText("Frais Wave (XOF)")).toBeNull()
})

test("états sans compte, sans résultat, erreur relevé", async () => {
  mockApi({ accounts: [] })
  expect(await screen.findByText("Aucun compte financier pour ce tenant.")).toBeTruthy()
  cleanup()
  mockApi({ bankLines: [] })
  expect(await screen.findByText("Aucune ligne pour ce compte.")).toBeTruthy()
  cleanup()
  mockApi({ linesFail: true })
  expect(await screen.findByText("relevé en panne")).toBeTruthy()
  expect(screen.getByRole("button", { name: "Réessayer" })).toBeTruthy()
})
