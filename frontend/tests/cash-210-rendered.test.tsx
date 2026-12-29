// Caisse #210 rendu : caisses et soldes théoriques, contrôles
// cliquables, création et réglages (PATCH, désactivation),
// cahier CSV (aperçu invalide puis valide via fichier, import
// seulement sur aperçu inchangé), rapprochement (suggestion,
// match, ignore), arrêtés (409 sans reconnaissance des lignes
// non rapprochées, justificatifs, écart, brouillon puis
// comptabilisation, export CSV), refus 409 de match sans
// réactivation, races (double envoi bloqué, réponse tardive
// sans vol de sélection, aperçu tardif ignoré), lecture seule.
// Fixtures fictives fidèles au contrat API #210, interface réelle.
import { QueryClient, QueryClientProvider } from "@tanstack/react-query"
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { MemoryRouter } from "react-router-dom"
import { afterEach, expect, test, vi } from "vitest"
import { resetApiClient } from "../src/api/client.ts"
import { clearToken, setApiConfig } from "../src/api/config.ts"
import App from "../src/App.tsx"
import {
  isZeroXof,
  parseDocumentIds,
  varianceStatusLabel,
  warningLabel,
} from "../src/features/cash/cash.ts"

const TENANT = "t"

type Register = Record<string, unknown> & { id: string; label: string }
type Line = Record<string, unknown> & { id: string; match_status: string }
type Count = Record<string, unknown> & {
  id: string
  variance_entry_id: string | null
  variance_entry_status: string | null
}

const line = (patch: Partial<Line> & { id: string }): Line => ({
  financial_account_id: "caisse-a",
  document_id: "doc-cahier-0",
  line_no: 1,
  value_date: "2026-12-28",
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

function initialRegisters(): Register[] {
  return [
    {
      id: "caisse-a",
      label: "Caisse principale",
      kind: "CASH",
      ledger_account_code: "571",
      journal_code: "CA",
      is_active: true,
      cash_shortage_account_code: "658",
      cash_overage_account_code: "758",
      created_at: "2026-12-01T08:00:00Z",
      theoretical_balance_xof: "250000",
      last_count: {
        id: "count-1",
        count_date: "2026-12-20",
        counted_xof: "245000",
        theoretical_xof: "250000",
        variance_xof: "-5000",
      },
      unmatched_line_count: 2,
    },
    {
      id: "caisse-b",
      label: "Caisse secondaire",
      kind: "CASH",
      ledger_account_code: "572",
      journal_code: "CA",
      is_active: true,
      cash_shortage_account_code: null,
      cash_overage_account_code: null,
      created_at: "2026-12-01T08:00:00Z",
      theoretical_balance_xof: "80000",
      last_count: null,
      unmatched_line_count: 0,
    },
  ]
}

function initialCounts(): Count[] {
  return [
    {
      id: "count-1",
      count_date: "2026-12-20",
      counted_xof: "245000",
      theoretical_xof: "250000",
      variance_xof: "-5000",
      note: "Manquant constaté fictif",
      variance_entry_id: null,
      variance_entry_status: null,
      variance_posted_at: null,
      created_at: "2026-12-20T18:00:00Z",
      created_by: "hitl-fictif",
      warnings: [
        {
          code: "unmatched_cash_book_lines",
          count: 2,
          as_of: "2026-12-20",
          acknowledged: true,
        },
      ],
      document_ids: ["doc-justif-0"],
    },
    {
      id: "count-0",
      count_date: "2026-12-13",
      counted_xof: "240000",
      theoretical_xof: "240000",
      variance_xof: "0",
      note: null,
      variance_entry_id: null,
      variance_entry_status: null,
      variance_posted_at: null,
      created_at: "2026-12-13T18:00:00Z",
      created_by: "hitl-fictif",
      warnings: [],
      document_ids: [],
    },
  ]
}

type Options = {
  scopes?: string[]
  matchConflict?: boolean
  holdMatch?: Promise<void>
  holdPreview?: Promise<void>
}

function mockApi(options: Options = {}) {
  setApiConfig("ohada_test", "https://cash.invalid")
  resetApiClient()
  const registers = initialRegisters()
  const counts: Record<string, Count[]> = {
    "caisse-a": initialCounts(),
    "caisse-b": [],
  }
  const lines: Record<string, Line[]> = {
    "caisse-a": [
      line({
        id: "l1",
        label: "Achat fournitures fictif",
        amount_xof: "-30000",
        bank_ref: "CA-001",
        match_status: "SUGGESTED",
      }),
      line({
        id: "l2",
        label: "Encaissement client fictif",
        amount_xof: "50000",
        bank_ref: "CA-002",
      }),
      line({
        id: "l3",
        label: "Vente comptant fictive",
        amount_xof: "12000",
        match_status: "MATCHED",
        matched_entry_id: "e-vente",
      }),
    ],
    "caisse-b": [
      line({
        id: "lb1",
        financial_account_id: "caisse-b",
        label: "Petite dépense fictive",
        amount_xof: "-10000",
      }),
    ],
  }
  const posts: Array<{ method: string; path: string; body: unknown }> = []
  let createdCount = 0

  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const request =
        input instanceof Request ? input : new Request(input, init)
      const url = new URL(request.url)
      const path = url.pathname
      const body =
        request.method === "GET"
          ? null
          : await request.clone().json().catch(() => ({}))
      if (request.method !== "GET")
        posts.push({ method: request.method, path, body })

      if (path === "/me")
        return Response.json({
          tenant_id: TENANT,
          actor: "hitl-fictif",
          scopes: options.scopes ?? ["read", "hitl"],
        })
      if (path === `/tenants/${TENANT}/settings`)
        return Response.json({
          tenant_id: TENANT,
          country_code: "TG",
          reconciliation_date_window_days: 3,
        })
      if (path === `/tenants/${TENANT}/cash-registers`) {
        if (request.method === "GET")
          return Response.json({
            tenant_id: TENANT,
            cash_registers: registers,
          })
        const register: Register = {
          id: "caisse-c",
          label: body.label,
          kind: "CASH",
          ledger_account_code: body.ledger_account_code,
          journal_code: body.journal_code,
          is_active: true,
          cash_shortage_account_code:
            body.cash_shortage_account_code ?? null,
          cash_overage_account_code: body.cash_overage_account_code ?? null,
          theoretical_balance_xof: "0",
          last_count: null,
          unmatched_line_count: 0,
        }
        registers.push(register)
        counts["caisse-c"] = []
        lines["caisse-c"] = []
        return Response.json({ cash_register: register }, { status: 201 })
      }
      const registerMatch = path.match(
        new RegExp(`^/tenants/${TENANT}/cash-registers/([^/]+)(/.*)?$`),
      )
      if (registerMatch) {
        const registerId = decodeURIComponent(registerMatch[1] as string)
        const rest = registerMatch[2] ?? ""
        const register = registers.find((item) => item.id === registerId)
        if (!register)
          return Response.json({ error: "caisse introuvable" }, { status: 404 })
        if (rest === "" && request.method === "PATCH") {
          Object.assign(register, body)
          return Response.json({ cash_register: register })
        }
        if (rest === "/book/preview") {
          if (options.holdPreview) await options.holdPreview
          if (String(body.csv).includes("INVALIDE"))
            return Response.json({
              valid: false,
              lines: [],
              errors: [
                {
                  line: 2,
                  code: "AMOUNT_INVALID",
                  message: "Montant illisible",
                },
              ],
              total_xof: "0",
              line_count: 0,
            })
          return Response.json({
            valid: true,
            lines: [
              {
                line: 2,
                value_date: "2026-12-29",
                label: "Encaissement fictif",
                amount_xof: "50000",
                reference: "CA-100",
                duplicate_reference: false,
              },
              {
                line: 3,
                value_date: "2026-12-29",
                label: "Dépense fictive",
                amount_xof: "-30000",
                reference: "CA-001",
                duplicate_reference: true,
              },
            ],
            errors: [],
            total_xof: "20000",
            line_count: 2,
          })
        }
        if (rest === "/book")
          return Response.json(
            {
              document_id: "doc-cahier-1",
              line_count: 2,
              total_xof: "20000",
              suggestions_generated: 1,
            },
            { status: 201 },
          )
        if (rest === "/counts.csv")
          return new Response("count_date,counted_xof\n2026-12-20,245000\n", {
            headers: { "content-type": "text/csv" },
          })
        if (rest === "/counts") {
          if (request.method === "GET")
            return Response.json({ counts: counts[registerId] ?? [] })
          if (
            (register.unmatched_line_count as number) > 0 &&
            body.acknowledge_unmatched !== true
          )
            return Response.json(
              {
                error:
                  "unmatched_lines: lignes non rapprochées, reconnaissance requise",
              },
              { status: 409 },
            )
          createdCount += 1
          const theoretical = BigInt(
            register.theoretical_balance_xof as string,
          )
          const counted = BigInt(body.counted_xof)
          const count: Count = {
            id: `count-new-${createdCount}`,
            count_date: body.count_date,
            counted_xof: body.counted_xof,
            theoretical_xof: theoretical.toString(),
            variance_xof: (counted - theoretical).toString(),
            note: body.note ?? null,
            variance_entry_id: null,
            variance_entry_status: null,
            variance_posted_at: null,
            created_at: "2026-12-29T18:00:00Z",
            created_by: "hitl-fictif",
            warnings:
              (register.unmatched_line_count as number) > 0
                ? [
                    {
                      code: "unmatched_cash_book_lines",
                      count: register.unmatched_line_count,
                      as_of: body.count_date,
                      acknowledged: body.acknowledge_unmatched === true,
                    },
                  ]
                : [],
            document_ids: body.document_ids ?? [],
          }
          counts[registerId] = [count, ...(counts[registerId] ?? [])]
          register.last_count = {
            id: count.id,
            count_date: count.count_date,
            counted_xof: count.counted_xof,
            theoretical_xof: count.theoretical_xof,
            variance_xof: count.variance_xof,
          }
          return Response.json({ count }, { status: 201 })
        }
        const varianceMatch = rest.match(
          /^\/counts\/([^/]+)\/variance(\/post)?$/,
        )
        if (varianceMatch) {
          const count = (counts[registerId] ?? []).find(
            (item) => item.id === decodeURIComponent(varianceMatch[1] as string),
          )
          if (!count)
            return Response.json({ error: "arrêté introuvable" }, { status: 404 })
          if (varianceMatch[2]) {
            count.variance_entry_status = "POSTED"
            count.variance_posted_at = "2026-12-29T19:00:00Z"
            return Response.json({
              count,
              entry_id: count.variance_entry_id,
              status: "POSTED",
            })
          }
          count.variance_entry_id = `entry-variance-${count.id}`
          count.variance_entry_status = "DRAFT"
          return Response.json(
            { count, entry_id: count.variance_entry_id, status: "DRAFT" },
            { status: 201 },
          )
        }
      }
      const linesMatch = path.match(
        new RegExp(
          `^/tenants/${TENANT}/financial-accounts/([^/]+)/statement-lines$`,
        ),
      )
      if (linesMatch)
        return Response.json({
          lines: lines[decodeURIComponent(linesMatch[1] as string)] ?? [],
        })
      if (path === `/tenants/${TENANT}/match-suggestions`)
        return Response.json({
          suggestions:
            url.searchParams.get("statement_line_id") === "l1"
              ? [
                  {
                    id: "s1",
                    statement_line_id: "l1",
                    candidate_entry_id: "e1",
                    score: 9000,
                    rule_applied: "AMOUNT_DATE",
                    created_at: "2026-12-28T10:00:00Z",
                  },
                ]
              : [],
        })
      const actionMatch = path.match(
        new RegExp(
          `^/tenants/${TENANT}/statement-lines/([^/]+)/(match|ignore)$`,
        ),
      )
      if (actionMatch) {
        const lineId = decodeURIComponent(actionMatch[1] as string)
        if (actionMatch[2] === "match" && options.holdMatch)
          await options.holdMatch
        if (actionMatch[2] === "match" && options.matchConflict)
          return Response.json(
            { error: "écriture candidate extournée" },
            { status: 409 },
          )
        const row = Object.values(lines)
          .flat()
          .find((item) => item.id === lineId)
        if (row) {
          row.match_status =
            actionMatch[2] === "match" ? "MATCHED" : "IGNORED"
          if (actionMatch[2] === "match") row.matched_entry_id = "e1"
        }
        return Response.json({
          id: lineId,
          match_status: row?.match_status ?? "MATCHED",
          matched_entry_id: row?.matched_entry_id ?? null,
        })
      }
      return Response.json({ error: `route non mockée ${path}` }, { status: 404 })
    }),
  )
  render(
    <QueryClientProvider
      client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}
    >
      <MemoryRouter initialEntries={["/caisse"]}>
        <App />
      </MemoryRouter>
    </QueryClientProvider>,
  )
  return { posts, registers }
}

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
  resetApiClient()
  clearToken()
})

test("helpers : justificatifs dédupliqués, avertissements, statuts", () => {
  expect(parseDocumentIds("doc-1\ndoc-2, doc-1;doc-3")).toEqual([
    "doc-1",
    "doc-2",
    "doc-3",
  ])
  expect(warningLabel("texte")).toBe("texte")
  expect(warningLabel({ code: "X", message: "message" })).toBe("message")
  expect(warningLabel({ code: "X" })).toBe("X")
  expect(
    warningLabel({
      code: "unmatched_cash_book_lines",
      count: 2,
      as_of: "2026-12-20",
      acknowledged: true,
    }),
  ).toBe(
    "2 lignes du cahier non rapprochées à la date de l'arrêté (acquitté)",
  )
  expect(varianceStatusLabel("DRAFT")).toContain("Brouillon")
  expect(isZeroXof("-0")).toBe(true)
  expect(isZeroXof("-5000")).toBe(false)
})

test("caisses, soldes, contrôles cliquables, création et réglages", async () => {
  const user = userEvent.setup()
  const { posts } = mockApi()

  expect(
    await screen.findByRole("heading", { name: "Caisse", exact: true }),
  ).toBeTruthy()
  const nav = screen.getByRole("navigation", { name: "Navigation principale" })
  expect(
    within(nav).getByRole("link", { name: "Caisse" }).getAttribute("aria-current"),
  ).toBe("page")
  expect(await screen.findByText("330 000 XOF")).toBeTruthy()
  expect(screen.getAllByText("250 000 XOF").length).toBeGreaterThan(0)
  expect(screen.getByText("80 000 XOF")).toBeTruthy()

  // Bascule par carte, retour par le contrôle cliquable.
  await user.click(
    screen.getByRole("button", { name: /Caisse secondaire/ }),
  )
  expect(await screen.findByText("Cahier — Caisse secondaire")).toBeTruthy()
  await user.click(screen.getByRole("link", { name: /2 lignes non rapprochées/ }))
  expect(await screen.findByText("Cahier — Caisse principale")).toBeTruthy()

  // Création : compte d'excédent vide omis, caisse créée sélectionnée.
  const create = within(screen.getByRole("region", { name: "Nouvelle caisse" }))
  await user.type(create.getByLabelText(/Libellé de la caisse/), "Caisse annexe")
  await user.type(create.getByLabelText(/Compte de caisse/), "573")
  await user.type(create.getByLabelText(/^Journal/), "CA")
  await user.type(create.getByLabelText(/Compte de manquant/), "658")
  await user.click(create.getByRole("button", { name: "Créer la caisse" }))
  expect(await screen.findByText("Caisse créée.")).toBeTruthy()
  expect(await screen.findByText("Cahier — Caisse annexe")).toBeTruthy()
  const createPost = posts.find(
    (post) => post.path === `/tenants/${TENANT}/cash-registers`,
  )
  expect(createPost?.body).toEqual({
    label: "Caisse annexe",
    ledger_account_code: "573",
    journal_code: "CA",
    cash_shortage_account_code: "658",
  })

  // Réglages de la caisse principale : PATCH puis désactivation.
  await user.click(screen.getByRole("button", { name: /Caisse principale/ }))
  const settings = within(
    screen.getByRole("region", { name: "Réglages de la caisse" }),
  )
  fireEvent.change(settings.getByLabelText("Libellé", { exact: true }), {
    target: { value: "Caisse principale renommée" },
  })
  await user.click(
    settings.getByRole("button", { name: "Enregistrer les réglages" }),
  )
  expect(
    await screen.findByText("Réglages de la caisse enregistrés."),
  ).toBeTruthy()
  const patch = posts.find((post) => post.method === "PATCH")
  expect(patch?.path).toBe(`/tenants/${TENANT}/cash-registers/caisse-a`)
  expect(patch?.body).toMatchObject({
    label: "Caisse principale renommée",
    ledger_account_code: "571",
    cash_shortage_account_code: "658",
    cash_overage_account_code: "758",
  })
  await user.click(
    screen.getByRole("button", { name: "Désactiver la caisse" }),
  )
  expect(await screen.findByText("Caisse désactivée.")).toBeTruthy()
  expect(
    await screen.findByRole("button", { name: "Réactiver la caisse" }),
  ).toBeTruthy()
})

test("cahier : aperçu invalide, fichier valide, import, rapprochement", async () => {
  const user = userEvent.setup()
  const { posts } = mockApi()
  expect(await screen.findByText("Cahier — Caisse principale")).toBeTruthy()

  const textarea = screen.getByLabelText(/Cahier CSV/)
  await user.type(textarea, "INVALIDE")
  await user.click(screen.getByRole("button", { name: "Aperçu du cahier" }))
  expect(await screen.findByText("Aperçu refusé", { exact: false })).toBeTruthy()
  expect(screen.getByText(/AMOUNT_INVALID/)).toBeTruthy()
  expect(
    (screen.getByRole("button", { name: "Importer le cahier" }) as HTMLButtonElement)
      .disabled,
  ).toBe(true)

  // Fichier CSV : remplit le cahier, aperçu valide, doublon signalé.
  const file = new File(["date;libelle;montant\n2026-12-29;Fictif;20000"], "cahier.csv", {
    type: "text/csv",
  })
  await user.upload(screen.getByLabelText(/Fichier CSV du cahier/), file)
  await waitFor(() =>
    expect((textarea as HTMLTextAreaElement).value).toContain("Fictif"),
  )
  await user.click(screen.getByRole("button", { name: "Aperçu du cahier" }))
  expect(await screen.findByText(/Aperçu valide/)).toBeTruthy()
  expect(screen.getByText(/Référence déjà présente/)).toBeTruthy()
  expect(screen.getAllByText(/20\s000\sXOF/).length).toBeGreaterThan(0)

  // Édition après aperçu : import bloqué jusqu'au nouvel aperçu.
  fireEvent.change(textarea, {
    target: { value: `${(textarea as HTMLTextAreaElement).value}\n` },
  })
  expect(
    (screen.getByRole("button", { name: "Importer le cahier" }) as HTMLButtonElement)
      .disabled,
  ).toBe(true)
  await user.click(screen.getByRole("button", { name: "Aperçu du cahier" }))
  expect(await screen.findByText(/Aperçu valide/)).toBeTruthy()
  await user.click(screen.getByRole("button", { name: "Importer le cahier" }))
  expect(await screen.findByText(/Cahier importé : 2 lignes/)).toBeTruthy()
  expect(screen.getByText(/doc-cahier-1/)).toBeTruthy()
  expect(
    posts.filter((post) => post.path.endsWith("/book")).length,
  ).toBe(1)

  // Rapprochement : suggestion puis match, autre ligne ignorée.
  await user.click(
    screen.getByRole("button", { name: /Achat fournitures fictif/ }),
  )
  expect(await screen.findByText(/Montant et date proches/)).toBeTruthy()
  await user.click(screen.getByRole("button", { name: "Rapprocher" }))
  expect(await screen.findByText("Ligne rapprochée.")).toBeTruthy()
  expect(await screen.findByText(/Écriture liée e1/)).toBeTruthy()

  await user.click(
    screen.getByRole("button", { name: /Encaissement client fictif/ }),
  )
  expect(
    await screen.findByText("Aucune écriture comptabilisée proposée pour cette ligne."),
  ).toBeTruthy()
  await user.click(
    screen.getByRole("button", { name: "Ignorer cette ligne" }),
  )
  expect(await screen.findByText("Ligne ignorée.")).toBeTruthy()
})

test("arrêtés : régularisation en deux gestes, 409, justificatifs, CSV", async () => {
  const user = userEvent.setup()
  const { posts } = mockApi()
  URL.createObjectURL = vi.fn(() => "blob:arretes-fictif")
  URL.revokeObjectURL = vi.fn()
  expect(await screen.findByText("Arrêtés — Caisse principale")).toBeTruthy()
  expect(screen.getByText("Manquant constaté fictif")).toBeTruthy()
  expect(screen.getByText(/Justificatifs : doc-justif-0/)).toBeTruthy()
  expect(screen.getByText(/Écart nul/)).toBeTruthy()

  // Écart existant : brouillon, puis comptabilisation.
  await user.click(
    screen.getByRole("button", {
      name: "Créer le brouillon de régularisation",
    }),
  )
  expect(
    await screen.findByText(/Brouillon de régularisation créé/),
  ).toBeTruthy()
  await user.click(
    screen.getByRole("button", { name: "Comptabiliser la régularisation" }),
  )
  expect(
    await screen.findByText("Régularisation comptabilisée."),
  ).toBeTruthy()
  expect(
    await screen.findByText("Régularisation comptabilisée", { exact: true }),
  ).toBeTruthy()

  // Nouvel arrêté sans reconnaissance : 409 affiché, rien créé.
  fireEvent.change(screen.getByLabelText(/Date d'arrêté/), {
    target: { value: "29/12/2026" },
  })
  await user.type(screen.getByLabelText(/Espèces comptées/), "248000")
  await user.type(
    screen.getByLabelText(/Justificatifs/),
    "doc-justif-1\ndoc-justif-2, doc-justif-1",
  )
  await user.click(
    screen.getByRole("button", { name: "Enregistrer l'arrêté" }),
  )
  expect(await screen.findByText(/Conflit \(409\)/)).toBeTruthy()
  expect(screen.getByText(/unmatched_lines/)).toBeTruthy()

  // Avec reconnaissance : arrêté créé, écart et justificatifs lus.
  await user.click(screen.getByLabelText(/J'arrête la caisse malgré/))
  await user.click(
    screen.getByRole("button", { name: "Enregistrer l'arrêté" }),
  )
  expect(
    await screen.findByText("Arrêté de caisse enregistré."),
  ).toBeTruthy()
  expect(
    await screen.findByText(/Justificatifs : doc-justif-1, doc-justif-2/),
  ).toBeTruthy()
  expect(
    screen.getAllByText(
      /2 lignes du cahier non rapprochées à la date de l'arrêté \(acquitté\)/,
    ).length,
  ).toBeGreaterThanOrEqual(2)
  const countPosts = posts.filter((post) => post.path.endsWith("/counts"))
  expect(countPosts.at(-1)?.body).toMatchObject({
    count_date: "2026-12-29",
    counted_xof: "248000",
    document_ids: ["doc-justif-1", "doc-justif-2"],
    acknowledge_unmatched: true,
  })

  await user.click(
    screen.getByRole("button", { name: "Exporter les arrêtés en CSV" }),
  )
  await waitFor(() =>
    expect(URL.createObjectURL).toHaveBeenCalled(),
  )
})

test("refus 409 de match : affiché, suggestion non réactivée", async () => {
  const user = userEvent.setup()
  mockApi({ matchConflict: true })
  expect(await screen.findByText("Cahier — Caisse principale")).toBeTruthy()
  await user.click(
    screen.getByRole("button", { name: /Achat fournitures fictif/ }),
  )
  const matchButton = await screen.findByRole("button", {
    name: "Rapprocher",
  })
  await user.click(matchButton)
  expect(await screen.findByText(/Conflit \(409\)/)).toBeTruthy()
  expect(screen.getByText(/écriture candidate extournée/)).toBeTruthy()
  expect(
    await screen.findByText(/sa confirmation reste désactivée/),
  ).toBeTruthy()
  expect(
    (screen.getByRole("button", { name: "Rapprocher" }) as HTMLButtonElement)
      .disabled,
  ).toBe(true)
})

test("races : double envoi bloqué, réponse tardive sans vol de sélection", async () => {
  const user = userEvent.setup()
  let releaseMatch: () => void = () => {}
  const holdMatch = new Promise<void>((resolve) => {
    releaseMatch = resolve
  })
  const { posts } = mockApi({ holdMatch })
  expect(await screen.findByText("Cahier — Caisse principale")).toBeTruthy()
  await user.click(
    screen.getByRole("button", { name: /Achat fournitures fictif/ }),
  )
  const matchButton = await screen.findByRole("button", {
    name: "Rapprocher",
  })
  await user.click(matchButton)
  // Second envoi forcé pendant l'action : le verrou bloque.
  fireEvent.click(matchButton)
  fireEvent.click(
    screen.getByRole("button", { name: "Ignorer cette ligne" }),
  )
  expect(
    posts.filter((post) => post.path.endsWith("/match")).length,
  ).toBe(1)
  expect(
    posts.filter((post) => post.path.endsWith("/ignore")).length,
  ).toBe(0)

  // Changement de caisse pendant l'action, puis réponse tardive :
  // la sélection secondaire tient, aucune bannière volée.
  await user.click(screen.getByRole("button", { name: /Caisse secondaire/ }))
  expect(await screen.findByText("Cahier — Caisse secondaire")).toBeTruthy()
  releaseMatch()
  await waitFor(() =>
    expect(screen.getByText("Cahier — Caisse secondaire")).toBeTruthy(),
  )
  expect(screen.queryByText("Ligne rapprochée.")).toBeNull()
})

test("aperçu tardif après édition du CSV : ignoré", async () => {
  const user = userEvent.setup()
  let releasePreview: () => void = () => {}
  const holdPreview = new Promise<void>((resolve) => {
    releasePreview = resolve
  })
  mockApi({ holdPreview })
  expect(await screen.findByText("Cahier — Caisse principale")).toBeTruthy()
  const textarea = screen.getByLabelText(/Cahier CSV/)
  await user.type(textarea, "cahier fictif")
  await user.click(screen.getByRole("button", { name: "Aperçu du cahier" }))
  fireEvent.change(textarea, { target: { value: "cahier modifié" } })
  releasePreview()
  await waitFor(() =>
    expect(
      (screen.getByRole("button", { name: "Importer le cahier" }) as HTMLButtonElement)
        .disabled,
    ).toBe(true),
  )
  expect(screen.queryByText(/Aperçu valide/)).toBeNull()
})

test("lecture seule : soldes visibles, aucune action d'écriture", async () => {
  mockApi({ scopes: ["read"] })
  expect(await screen.findByText("330 000 XOF")).toBeTruthy()
  expect(screen.getByText(/Lecture seule/)).toBeTruthy()
  expect(screen.queryByRole("button", { name: "Créer la caisse" })).toBeNull()
  expect(screen.queryByRole("button", { name: "Importer le cahier" })).toBeNull()
  expect(
    screen.queryByRole("button", { name: "Enregistrer l'arrêté" }),
  ).toBeNull()
  expect(
    screen.queryByRole("button", {
      name: "Créer le brouillon de régularisation",
    }),
  ).toBeNull()
})
