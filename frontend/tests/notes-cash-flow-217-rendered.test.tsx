// Notes annexes et flux de trésorerie #217 rendus : 36 notes dans
// l'ordre, badge « Néant », bandeau « À compléter par le
// cabinet », tableau des flux par blocs, en-tête de trésorerie,
// panneau de contrôles, mention expert, sélecteur d'exercice.
// Fixture = forme réelle des réponses backend sur dossier fictif
// (montants du scénario e2e notes_annexes_and_cash_flow_full_cycle).
import { QueryClient, QueryClientProvider } from "@tanstack/react-query"
import { cleanup, render, screen, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { MemoryRouter } from "react-router-dom"
import { afterEach, expect, test, vi } from "vitest"
import { resetApiClient } from "../src/api/client.ts"
import { clearToken, setApiConfig } from "../src/api/config.ts"
import App from "../src/App.tsx"
import type { NotesAnnexesReport } from "../src/features/reports/notesAnnexes.ts"
import type { CashFlowReport } from "../src/features/reports/cashFlow.ts"

const TENANT = "tenant-a"

const NOTES: Array<[number, string, "TABLE" | "TEXTE"]> = [
  [
    1,
    "Dettes garanties par des sûretés réelles",
    "TEXTE"
  ],
  [
    2,
    "Informations obligatoires",
    "TEXTE"
  ],
  [
    3,
    "Immobilisations (brut, location-acquisition, amortissements, plus-values et moins-values de cession, réévaluations)",
    "TABLE"
  ],
  [
    4,
    "Immobilisations financières",
    "TABLE"
  ],
  [
    5,
    "Actif circulant et dettes circulantes HAO",
    "TABLE"
  ],
  [
    6,
    "Stocks et en-cours",
    "TABLE"
  ],
  [
    7,
    "Clients, produits à recevoir",
    "TABLE"
  ],
  [
    8,
    "Autres créances et tableau d'étalement des charges immobilisées",
    "TABLE"
  ],
  [
    9,
    "Titres de placement",
    "TABLE"
  ],
  [
    10,
    "Valeurs à encaisser",
    "TABLE"
  ],
  [
    11,
    "Disponibilités",
    "TABLE"
  ],
  [
    12,
    "Écarts de conversion et transferts de charges",
    "TABLE"
  ],
  [
    13,
    "Capital : valeur nominale des actions ou parts",
    "TABLE"
  ],
  [
    14,
    "Primes et réserves",
    "TABLE"
  ],
  [
    15,
    "Subventions et provisions réglementées, autres fonds propres",
    "TABLE"
  ],
  [
    16,
    "Dettes financières et ressources assimilées, engagements de retraite, actifs et passifs éventuels",
    "TABLE"
  ],
  [
    17,
    "Fournisseurs d'exploitation",
    "TABLE"
  ],
  [
    18,
    "Dettes fiscales et sociales",
    "TABLE"
  ],
  [
    19,
    "Autres dettes et provisions pour risques à court terme",
    "TABLE"
  ],
  [
    20,
    "Banques, crédits d'escompte et de trésorerie",
    "TABLE"
  ],
  [
    21,
    "Chiffre d'affaires et autres produits",
    "TABLE"
  ],
  [
    22,
    "Achats",
    "TABLE"
  ],
  [
    23,
    "Transports",
    "TABLE"
  ],
  [
    24,
    "Services extérieurs",
    "TABLE"
  ],
  [
    25,
    "Impôts et taxes",
    "TABLE"
  ],
  [
    26,
    "Autres charges",
    "TABLE"
  ],
  [
    27,
    "Charges de personnel, effectifs, masse salariale et personnel extérieur",
    "TABLE"
  ],
  [
    28,
    "Provisions et dépréciations inscrites au bilan",
    "TABLE"
  ],
  [
    29,
    "Charges et revenus financiers",
    "TABLE"
  ],
  [
    30,
    "Autres charges et produits HAO",
    "TABLE"
  ],
  [
    31,
    "Répartition du résultat et autres éléments caractéristiques des cinq derniers exercices",
    "TEXTE"
  ],
  [
    32,
    "Production de l'exercice",
    "TABLE"
  ],
  [
    33,
    "Achats destinés à la production",
    "TABLE"
  ],
  [
    34,
    "Fiche de synthèse des principaux indicateurs financiers",
    "TEXTE"
  ],
  [
    35,
    "Liste des informations sociales, environnementales et sociétales à fournir",
    "TEXTE"
  ],
  [
    36,
    "Tables des codes",
    "TEXTE"
  ]
]

const CASH_LINES: Array<
  [string, string, "LINE" | "SUBTOTAL" | "OPENING_BALANCE" | "CLOSING_BALANCE"]
> = [
  [
    "TREO",
    "Trésorerie nette à l'ouverture",
    "OPENING_BALANCE"
  ],
  [
    "RES",
    "Résultat net de l'exercice (débit - crédit)",
    "LINE"
  ],
  [
    "VAR_HAO",
    "Variation de l'actif et des dettes circulantes HAO",
    "LINE"
  ],
  [
    "VAR_STOCKS",
    "Variation des stocks",
    "LINE"
  ],
  [
    "VAR_CREANCES",
    "Variation des créances",
    "LINE"
  ],
  [
    "VAR_PASSIF",
    "Variation du passif circulant",
    "LINE"
  ],
  [
    "VAR_AUTRES_OP",
    "Autres variations opérationnelles",
    "LINE"
  ],
  [
    "ZA",
    "Flux de trésorerie provenant des activités opérationnelles",
    "SUBTOTAL"
  ],
  [
    "ACQ_INCORP",
    "Immobilisations incorporelles, avances et amortissements (variation nette)",
    "LINE"
  ],
  [
    "ACQ_CORP",
    "Immobilisations corporelles et amortissements (variation nette)",
    "LINE"
  ],
  [
    "ACQ_FIN",
    "Immobilisations financières et dépréciations (variation nette)",
    "LINE"
  ],
  [
    "ZB",
    "Flux de trésorerie provenant des activités d'investissement",
    "SUBTOTAL"
  ],
  [
    "CAP",
    "Capitaux propres et ressources assimilées (variation nette)",
    "LINE"
  ],
  [
    "EMP",
    "Dettes financières, location-acquisition et provisions pour risques (variation nette)",
    "LINE"
  ],
  [
    "ZC",
    "Flux de trésorerie provenant des activités de financement",
    "SUBTOTAL"
  ],
  [
    "ZD",
    "Variation de la trésorerie nette",
    "SUBTOTAL"
  ],
  [
    "TREC",
    "Trésorerie nette à la clôture",
    "CLOSING_BALANCE"
  ]
]

const CASH_AMOUNTS: Record<string, string> = {
  TREO: "500000",
  RES: "-30000",
  VAR_PASSIF: "-18000",
  ZA: "48000",
  ACQ_CORP: "70000",
  ZB: "-70000",
  EMP: "-75000",
  ZC: "75000",
  ZD: "53000",
  TREC: "553000",
}

const FISCAL_YEAR = {
  id: "fy-2026",
  label: "Exercice 2026",
  start_date: "2026-01-01",
  end_date: "2026-12-31",
  status: "OPEN" as const,
  opening_present: true,
  opening_entry: null,
  closed_at: null,
  closed_by: null,
  closed_note: null,
  reopened_at: null,
  reopened_by: null,
  reopen_note: null,
  created_at: "now",
}

const MODEL = {
  framework: "SYSCOHADA révisé (AUDCIF 2017), système normal",
  source: "Tableau officiel, transcription publique",
  verified: false,
  validation: "expert-comptable",
}

const DISCLAIMER =
  "État calculé à partir des écritures comptabilisées — structure à valider par l'expert-comptable (correspondance postes/comptes non vérifiée)."

function notesReport(): NotesAnnexesReport {
  return {
    tenant_id: TENANT,
    mode: "fiscal_year",
    period: { from: "2026-01-01", to: "2026-12-31" },
    fiscal_year: FISCAL_YEAR,
    notes: NOTES.map(([numero, titre, kind]) => {
      if (kind === "TEXTE")
        return { numero, titre, statut: "A_COMPLETER" as const, rows: [], note: null }
      if (numero === 3)
        return {
          numero,
          titre,
          statut: "CALCULE" as const,
          note: null,
          rows: [
            { ref: "OUV", label: "Valeur brute à l'ouverture", montant_xof: "200000", accounts: ["241"], restates: null, note: null },
            { ref: "NET", label: "Valeur nette à la clôture", montant_xof: "220000", accounts: [], restates: { statement: "balance_sheet" as const, ref: "AZ" }, note: null },
          ],
        }
      return { numero, titre, statut: "NEANT" as const, rows: [], note: null }
    }),
    controls: [
      {
        code: "NOTES_A_COMPLETER",
        severity: "info",
        count: 6,
        amount_xof: null,
        accounts: [],
        refs: ["1", "2", "31", "34", "35", "36"],
        target_screen: "/etats/notes-annexes",
        message:
          "Notes à compléter par le cabinet, contenu non porté par l'application et aucun texte inventé : 1, 2, 31, 34, 35, 36.",
      },
    ],
    disclaimer: DISCLAIMER,
    model: MODEL,
  }
}

function cashReport(): CashFlowReport {
  return {
    tenant_id: TENANT,
    mode: "fiscal_year",
    period: { from: "2026-01-01", to: "2026-12-31" },
    fiscal_year: FISCAL_YEAR,
    treasury: {
      opening_xof: "500000",
      closing_xof: "553000",
      variation_xof: "53000",
    },
    lines: CASH_LINES.map(([ref, label, kind]) => ({
      ref,
      label,
      kind,
      montant_xof: CASH_AMOUNTS[ref] ?? "0",
      accounts: [],
      note: null,
    })),
    controls: [],
    disclaimer: DISCLAIMER,
    model: MODEL,
  }
}

function mockApi(initialEntry: string) {
  setApiConfig("ohada_test", "https://notes.invalid")
  resetApiClient()
  const requests: string[] = []
  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const request = input instanceof Request ? input : new Request(input, init)
      const url = new URL(request.url)
      requests.push(url.pathname + url.search)
      if (url.pathname === "/me")
        return Response.json({ tenant_id: TENANT, actor: "admin", scopes: ["read"] })
      if (url.pathname === `/tenants/${TENANT}/settings`)
        return Response.json({
          tenant_id: TENANT,
          country_code: "TG",
          country_pack_id: "tg-2026-v2-2",
          accounting_regime: "NORMAL",
          country_pack_effective_from: "2026-01-01",
          expert_confirmation_status: "CONFIRMED",
          hitl_amount_threshold_xof: "1000000",
          hitl_confidence_threshold_bp: 8500,
          reconciliation_date_window_days: 3,
        })
      if (url.pathname === `/tenants/${TENANT}/fiscal-years`)
        return Response.json({
          tenant_id: TENANT,
          fiscal_years: [FISCAL_YEAR],
          open_fiscal_year: FISCAL_YEAR,
        })
      if (url.pathname === `/tenants/${TENANT}/reports/notes-annexes`)
        return Response.json(notesReport())
      if (url.pathname === `/tenants/${TENANT}/reports/cash-flow`)
        return Response.json(cashReport())
      return Response.json({ error: "not found" }, { status: 404 })
    }),
  )
  render(
    <QueryClientProvider
      client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}
    >
      <MemoryRouter initialEntries={[initialEntry]}>
        <App />
      </MemoryRouter>
    </QueryClientProvider>,
  )
  return requests
}

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
  resetApiClient()
  clearToken()
})

test("notes : ordre, Néant, à compléter, contrôles, mention expert", async () => {
  const requests = mockApi("/etats/notes-annexes")
  expect(
    await screen.findByRole("heading", { name: "Notes annexes" }),
  ).toBeTruthy()
  expect(await screen.findByText(/Note 36/)).toBeTruthy()
  const cards = document.querySelectorAll("[data-note]")
  expect(cards).toHaveLength(36)
  expect(cards[0].getAttribute("data-note")).toBe("1")
  expect(cards[35].getAttribute("data-note")).toBe("36")
  // Badge Néant en toutes lettres, bandeau à compléter sans texte inventé.
  expect(screen.getAllByText("Néant").length).toBeGreaterThanOrEqual(20)
  expect(
    screen.getAllByText(/À compléter par le cabinet/).length,
  ).toBeGreaterThanOrEqual(6)
  // Note calculée dépliée avec son tableau et le recoupement bilan.
  const note3 = document.querySelector('[data-note="3"]') as HTMLElement
  expect(within(note3).getByText(/220\s000/)).toBeTruthy()
  expect(within(note3).getByText(/Recoupé avec le bilan \(AZ\)/)).toBeTruthy()
  expect(
    screen.getAllByText(/structure à valider par l'expert-comptable/i).length,
  ).toBeGreaterThanOrEqual(2)
  expect(screen.getByText(/aucun texte inventé/)).toBeTruthy()
  expect(
    requests.some((request) =>
      request.includes("/reports/notes-annexes?fiscal_year_id=fy-2026"),
    ),
  ).toBe(true)
  const selector = screen.getByLabelText("Exercice") as HTMLSelectElement
  expect(selector.value).toBe("fy-2026")
  const nav = screen.getByRole("navigation", { name: "Navigation principale" })
  const entry = within(nav).getByRole("link", { name: "Notes annexes" })
  expect(entry.getAttribute("href")).toBe("/etats/notes-annexes")
  expect(entry.getAttribute("aria-current")).toBe("page")
  // Bascule période libre.
  await userEvent.click(screen.getByRole("button", { name: "Période libre" }))
  expect(await screen.findByLabelText(/Début de période/)).toBeTruthy()
})

test("flux : en-tête trésorerie, blocs, mention expert, sélecteur", async () => {
  const requests = mockApi("/etats/flux-de-tresorerie")
  expect(
    await screen.findByRole("heading", { name: "Flux de trésorerie" }),
  ).toBeTruthy()
  const table = await screen.findByRole("table")
  const rows = within(table).getAllByRole("row")
  expect(rows).toHaveLength(CASH_LINES.length + 1)
  expect(rows[1].textContent).toContain("TREO")
  expect(rows[CASH_LINES.length].textContent).toContain("TREC")
  expect(
    within(table).getByText(
      "Flux de trésorerie provenant des activités opérationnelles",
    ),
  ).toBeTruthy()
  expect(
    within(table).getByText(
      "Flux de trésorerie provenant des activités d'investissement",
    ),
  ).toBeTruthy()
  expect(
    within(table).getByText(
      "Flux de trésorerie provenant des activités de financement",
    ),
  ).toBeTruthy()
  // En-tête : ouverture, variation, clôture.
  expect(screen.getAllByText("Trésorerie nette à l'ouverture").length).toBeGreaterThanOrEqual(2)
  expect(screen.getByText("Variation de trésorerie")).toBeTruthy()
  expect(screen.getAllByText("Trésorerie nette à la clôture").length).toBeGreaterThanOrEqual(2)
  expect(screen.getAllByText(/553\s000/).length).toBeGreaterThanOrEqual(2)
  expect(screen.getAllByText(/53\s000/).length).toBeGreaterThanOrEqual(2)
  expect(
    screen.getAllByText(/structure à valider par l'expert-comptable/i).length,
  ).toBeGreaterThanOrEqual(2)
  expect(
    requests.some((request) =>
      request.includes("/reports/cash-flow?fiscal_year_id=fy-2026"),
    ),
  ).toBe(true)
  const nav = screen.getByRole("navigation", { name: "Navigation principale" })
  const entry = within(nav).getByRole("link", { name: "Flux de trésorerie" })
  expect(entry.getAttribute("href")).toBe("/etats/flux-de-tresorerie")
  expect(entry.getAttribute("aria-current")).toBe("page")
})
