// Tableau de bord #155 rendu : compteurs globaux serveur vs aperçu
// de 3, ordre OPEN puis BLOCKED, TTC absent sans faux zéro, montant
// 9 chiffres, note AIRSI unique, consignes vs OCR illisible sans
// code technique, rapprochement d'un seul compte, pays actif depuis
// les réglages, POSTED seuls triés descendant, états chargement /
// vide / erreur partielle + relance, changement de session.
// Fixtures fictives fidèles aux contrats GET /hitl (#153),
// financial-accounts, statement-lines, journal-entries, journals.
import { QueryClient, QueryClientProvider } from "@tanstack/react-query"
import { cleanup, render, screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { MemoryRouter } from "react-router-dom"
import { afterEach, expect, test, vi } from "vitest"
import { resetApiClient } from "../src/api/client.ts"
import { clearToken, setApiConfig } from "../src/api/config.ts"
import DashboardPage from "../src/features/dashboard/DashboardPage.tsx"

const NBSP = "\u00a0"

function task(
  id: string,
  status: "OPEN" | "BLOCKED",
  summary: Record<string, unknown>,
) {
  return {
    id,
    entry_id: status === "OPEN" ? `entry-${id}` : null,
    created_at: "2026-12-18T10:00:00Z",
    entry_date: "2026-12-17",
    description: `Facture ${id}`,
    confidence_bp: 9999,
    status,
    summary: {
      supplier_name: null,
      invoice_reference: null,
      invoice_date: null,
      total_ttc_xof: null,
      country: "CI",
      primary_reason: null,
      expert_note: null,
      ...summary,
    },
  }
}

const TASKS = [
  task("open-airsi", "OPEN", {
    supplier_name: "Atelier Factice Azur CI",
    invoice_reference: "TEST-261225-CI-AIRSI",
    total_ttc_xof: "145679011",
    primary_reason: {
      code: "HUMAN_VALIDATION_REQUIRED",
      label: "Validation humaine requise",
      message: "Proposition en attente de validation humaine.",
    },
    expert_note: {
      code: "CI_AIRSI_REDUCED_2",
      label: "Note experte non bloquante",
      message: "taux réduit AIRSI visible : pas de retenue côté acheteur",
    },
  }),
  task("open-faible", "OPEN", {
    supplier_name: "Négoce Factice Abidjan",
    invoice_reference: "TEST-CI-2",
    total_ttc_xof: "118000",
    primary_reason: {
      code: "LOW_CONFIDENCE",
      label: "Confiance insuffisante",
      message: "Confiance insuffisante.",
    },
  }),
  task("bloque-consignes", "BLOCKED", {
    supplier_name: "Imprimerie Factice Abidjan",
    invoice_reference: "TEST-QUALITE",
    primary_reason: {
      code: "QUALITY_FLAGS_PRESENT",
      label: "Consignes détectées dans la pièce",
      message: "Qualité insuffisante (TEXT_INSTRUCTIONS_IN_DOCUMENT).",
    },
  }),
  task("bloque-ocr", "BLOCKED", {
    supplier_name: "Transport Factice Abidjan",
    invoice_reference: "TEST-OCR",
    primary_reason: {
      code: "QUALITY_FLAGS_PRESENT",
      label: "Pièce floue",
      message: "Qualité insuffisante (BLURRY).",
    },
  }),
  task("open-absent", "OPEN", {}),
]

const ENTRIES = [
  {
    id: "entry-new", tenant_id: "t", journal_code: "HA",
    entry_date: "2026-12-23", description: "Fournitures de bureau",
    status: "POSTED", total_xof: "68500",
    created_at: "2026-12-23T10:00:00Z", lines: [],
  },
  {
    id: "entry-old", tenant_id: "t", journal_code: "BQ",
    entry_date: "2026-12-22", description: "Règlement fournisseur",
    status: "POSTED", total_xof: "245000",
    created_at: "2026-12-22T10:00:00Z", lines: [],
  },
]

type MockOptions = {
  tasks?: typeof TASKS
  counts?: { open: number; blocked: number; total: number }
  country?: string
  settingsFail?: boolean
  queueFailFirst?: boolean
  accounts?: unknown[]
  lines?: { match_status: string }[]
  entries?: typeof ENTRIES
  journalsFail?: boolean
  tenantId?: string
  scopes?: string[]
  holdQueue?: Promise<void>
}

function mockApi(options: MockOptions = {}) {
  const tenantId = options.tenantId ?? "t"
  setApiConfig("ohada_test", "https://ledger.invalid")
  resetApiClient()
  const seen: string[] = []
  let queueCalls = 0
  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const request = input instanceof Request ? input : new Request(input, init)
      const url = new URL(request.url)
      const path = url.pathname
      seen.push(`${path}${url.search}`)
      if (path === "/me")
        return Response.json({
          tenant_id: tenantId,
          actor: "admin",
          scopes: options.scopes ?? ["read"],
        })
      if (path === `/tenants/${tenantId}/settings`) {
        if (options.settingsFail)
          return Response.json({ error: "réglages en panne" }, { status: 500 })
        return Response.json({
          country_code: options.country ?? "CI",
          hitl_confidence_threshold_bp: 8500,
        })
      }
      if (path === "/hitl") {
        queueCalls += 1
        if (options.holdQueue) await options.holdQueue
        if (options.queueFailFirst && queueCalls === 1)
          return Response.json({ error: "file en panne" }, { status: 500 })
        return Response.json({
          tasks: options.tasks ?? TASKS,
          counts: options.counts ?? { open: 4, blocked: 3, total: 7 },
        })
      }
      if (path === `/tenants/${tenantId}/financial-accounts`)
        return Response.json({
          financial_accounts: options.accounts ?? [
            {
              id: "acc-1", kind: "BANK", label: "Compte bancaire de démo",
              mm_operator: null, external_ref: null,
              ledger_account_code: "521", journal_code: "BQ",
              is_active: true, created_at: "2026-12-01T00:00:00Z",
            },
            {
              id: "acc-2", kind: "MOBILE_MONEY", label: "Wave démo",
              mm_operator: "WAVE", external_ref: null,
              ledger_account_code: "552", journal_code: "MM",
              is_active: true, created_at: "2026-12-01T00:00:00Z",
            },
          ],
        })
      if (
        path ===
        `/tenants/${tenantId}/financial-accounts/acc-1/statement-lines`
      )
        return Response.json({
          lines: (options.lines ?? [
            { match_status: "SUGGESTED" },
            { match_status: "SUGGESTED" },
            { match_status: "UNMATCHED" },
            { match_status: "UNMATCHED" },
            { match_status: "UNMATCHED" },
            { match_status: "UNMATCHED" },
            { match_status: "MATCHED" },
            { match_status: "IGNORED" },
          ]).map((line, index) => ({ id: `line-${index}`, ...line })),
        })
      if (path === `/tenants/${tenantId}/journal-entries`)
        return Response.json({ entries: options.entries ?? ENTRIES })
      if (path === `/tenants/${tenantId}/journals`) {
        if (options.journalsFail)
          return Response.json({ error: "journaux en panne" }, { status: 500 })
        return Response.json({
          journals: [
            { code: "HA", label: "Achats", kind: "PURCHASES", is_active: true },
            { code: "BQ", label: "Banque", kind: "BANK", is_active: true },
          ],
        })
      }
      return Response.json({ error: "not found" }, { status: 404 })
    }),
  )
  const view = render(
    <QueryClientProvider
      client={
        new QueryClient({ defaultOptions: { queries: { retry: false } } })
      }
    >
      <MemoryRouter initialEntries={["/"]}>
        <DashboardPage />
      </MemoryRouter>
    </QueryClientProvider>,
  )
  return { seen, view }
}

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
  resetApiClient()
  clearToken()
})

test("file : compteurs globaux serveur, aperçu de 3 dans l'ordre, CTA et Revoir", async () => {
  const { seen } = mockApi()
  // Compteurs du serveur (7/4/3), jamais recalculés sur l'aperçu (3).
  const hero = await screen.findByRole("heading", {
    name: /dossiers à traiter/,
  })
  expect(hero.textContent).toContain("7")
  // GET /hitl sans filtre de statut : compteurs de tout le tenant.
  expect(
    seen.some((path) => path.startsWith("/hitl?") && !path.includes("status=")),
  ).toBe(true)
  const heroSection = hero.parentElement as HTMLElement
  expect(within(heroSection).getByText(/à valider/).textContent).toContain("4")
  expect(within(heroSection).getByText(/bloqués/).textContent).toContain("3")
  const cta = screen.getByRole("link", { name: /Ouvrir la file de revue/ })
  expect(cta.getAttribute("href")).toBe("/invoices")
  // Aperçu : 3 dossiers maximum, ordre serveur OPEN, OPEN, BLOCKED.
  const rows = screen.getAllByRole("link", { name: /^Revoir le dossier/ })
  expect(rows).toHaveLength(3)
  expect(rows[0]?.getAttribute("href")).toBe("/invoices?task=open-airsi")
  expect(rows[1]?.getAttribute("href")).toBe("/invoices?task=open-faible")
  expect(rows[2]?.getAttribute("href")).toBe("/invoices?task=bloque-consignes")
  expect(screen.queryByText("Transport Factice Abidjan")).toBeNull()
  // Montant 9 chiffres entier, groupé en espaces insécables, un
  // seul suffixe XOF.
  const airsiRow = rows[0]?.closest("li") as HTMLElement
  expect(airsiRow.textContent).toContain(`145${NBSP}679${NBSP}011${NBSP}XOF`)
  expect(airsiRow.textContent).not.toContain("XOFXOF")
  // Note AIRSI unique, verte, sans code technique.
  const airsi = screen.getAllByText(/taux réduit AIRSI visible/)
  expect(airsi).toHaveLength(1)
  expect(document.body.textContent).not.toContain("CI_AIRSI_REDUCED_2")
  expect(document.body.textContent).not.toContain("HUMAN_VALIDATION_REQUIRED")
  // Consignes détectées : libellé humain, aucun code brut de pièce.
  expect(screen.getByText("Consignes détectées dans la pièce")).toBeTruthy()
  expect(document.body.textContent).not.toContain("TEXT_INSTRUCTIONS")
  expect(document.body.textContent).not.toContain("QUALITY_FLAGS_PRESENT")
  // Aucune donnée de démonstration codée en dur.
  expect(document.body.textContent).not.toContain("Données de démonstration")
  expect(document.body.textContent).not.toContain("Maquette d’accueil")
})

test("TTC absent : Non validé si bloqué, Non disponible sinon, jamais zéro", async () => {
  mockApi({
    tasks: [
      task("bloque-ocr", "BLOCKED", {
        supplier_name: "Transport Factice Abidjan",
        invoice_reference: "TEST-OCR",
        primary_reason: {
          code: "QUALITY_FLAGS_PRESENT",
          label: "Pièce floue",
          message: "Qualité insuffisante (BLURRY).",
        },
      }),
      task("open-absent", "OPEN", {}),
    ],
    counts: { open: 1, blocked: 1, total: 2 },
  })
  expect(await screen.findByText("Non validé")).toBeTruthy()
  expect(screen.getByText("Non disponible")).toBeTruthy()
  // OCR illisible distinct des consignes détectées.
  expect(screen.getByText("Pièce floue")).toBeTruthy()
  expect(document.body.textContent).not.toContain("BLURRY")
  expect(screen.queryByText("Consignes détectées dans la pièce")).toBeNull()
  // Fournisseur/référence manquants : libellés neutres, rien d'inventé.
  expect(screen.getByText("Fournisseur non disponible")).toBeTruthy()
  expect(screen.getByText("Référence non disponible")).toBeTruthy()
})

test("rapprochement : un seul compte, SUGGESTED/UNMATCHED comptés, MATCHED/IGNORED exclus", async () => {
  const { seen } = mockApi()
  expect(await screen.findByText(/Compte bancaire de démo/)).toBeTruthy()
  const card = screen
    .getByRole("heading", { name: "Rapprochement" })
    .closest("section") as HTMLElement
  expect(await within(card).findByText("2")).toBeTruthy()
  expect(within(card).getByText("avec suggestion")).toBeTruthy()
  expect(within(card).getByText("4")).toBeTruthy()
  expect(within(card).getByText("sans suggestion")).toBeTruthy()
  // Seules les lignes du compte par défaut sont chargées.
  expect(seen.some((path) => path.includes("acc-1/statement-lines"))).toBe(true)
  expect(seen.some((path) => path.includes("acc-2"))).toBe(false)
  expect(
    within(card)
      .getByRole("link", { name: /Ouvrir le rapprochement/ })
      .getAttribute("href"),
  ).toBe("/reconciliation")
})

test("rapprochement : aucun compte, puis compte chargé sans ligne = zéros explicites", async () => {
  mockApi({ accounts: [] })
  expect(
    await screen.findByText(/Aucun compte financier pour ce tenant/),
  ).toBeTruthy()
  cleanup()
  mockApi({ lines: [] })
  const card = (await screen.findByRole("heading", { name: "Rapprochement" }))
    .closest("section") as HTMLElement
  await waitFor(() => expect(within(card).getAllByText("0")).toHaveLength(2))
})

test("pays : actif dérivé des réglages même file vide, TG sans CI par défaut", async () => {
  mockApi({ country: "TG", tasks: [], counts: { open: 0, blocked: 0, total: 0 } })
  expect(await screen.findByText(/Aucun dossier en attente/)).toBeTruthy()
  const card = screen
    .getByRole("heading", { name: "Dossiers par pays" })
    .closest("section") as HTMLElement
  const tg = within(card).getByText("Togo").closest("li") as HTMLElement
  const ci = within(card).getByText("Côte d’Ivoire").closest("li") as HTMLElement
  expect(within(tg).getByText("Dossier actif")).toBeTruthy()
  expect(within(ci).getByText("Hors périmètre")).toBeTruthy()
})

test("pays inconnu : aucun actif marqué, autres cartes intactes", async () => {
  mockApi({ settingsFail: true })
  expect(await screen.findByText("Périmètre pays indisponible")).toBeTruthy()
  expect(screen.queryByText("Dossier actif")).toBeNull()
  expect(screen.getAllByText("Non confirmé")).toHaveLength(3)
  // Erreur partielle : la file reste affichée.
  expect(screen.getByText("Atelier Factice Azur CI")).toBeTruthy()
})

test("écritures : POSTED limit=2 tri descendant demandé, badge, journal nommé", async () => {
  const { seen } = mockApi()
  expect(await screen.findByText("Fournitures de bureau")).toBeTruthy()
  expect(screen.getByText("Règlement fournisseur")).toBeTruthy()
  expect(screen.getAllByText("Comptabilisée")).toHaveLength(2)
  expect(screen.getByText("Achats")).toBeTruthy()
  expect(screen.getByText("Banque")).toBeTruthy()
  expect(document.body.textContent).toContain(`68${NBSP}500${NBSP}XOF`)
  const entriesCall = seen.find((path) => path.includes("journal-entries"))
  expect(entriesCall).toContain("status=POSTED")
  expect(entriesCall).toContain("limit=2")
  expect(entriesCall).toContain("sort=entry_date_desc")
  expect(
    screen
      .getByRole("link", { name: /Ouvrir le grand livre/ })
      .getAttribute("href"),
  ).toBe("/ledger")
})

test("écritures : catalogue journaux en échec = code affiché, écritures intactes ; vide explicite", async () => {
  mockApi({ journalsFail: true })
  expect(await screen.findByText("Fournitures de bureau")).toBeTruthy()
  expect(screen.getByText("HA")).toBeTruthy()
  cleanup()
  mockApi({ entries: [] })
  expect(
    await screen.findByText("Aucune écriture comptabilisée pour le moment."),
  ).toBeTruthy()
})

test("erreur partielle file : relance récupère, autres cartes en succès", async () => {
  mockApi({ queueFailFirst: true })
  expect(await screen.findByText("File de revue indisponible")).toBeTruthy()
  // Pas de faux zéro pendant l'erreur, autres cartes affichées.
  expect(screen.queryByText("dossier à traiter")).toBeNull()
  expect(screen.getByText("Fournitures de bureau")).toBeTruthy()
  await userEvent.click(screen.getByRole("button", { name: "Réessayer" }))
  expect(await screen.findByText("Atelier Factice Azur CI")).toBeTruthy()
})

test("chargement : état explicite, pas de faux zéro", async () => {
  let release = () => {}
  const hold = new Promise<void>((resolve) => {
    release = resolve
  })
  mockApi({ holdQueue: hold })
  expect(
    await screen.findByText("Chargement de la file de revue…"),
  ).toBeTruthy()
  expect(screen.queryByText(/dossiers? à traiter/)).toBeNull()
  release()
  expect(await screen.findByText("Atelier Factice Azur CI")).toBeTruthy()
})

test("sans connexion : réglages proposés, aucune requête métier", async () => {
  clearToken()
  resetApiClient()
  const seen: string[] = []
  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const request = input instanceof Request ? input : new Request(input, init)
      seen.push(new URL(request.url).pathname)
      return Response.json({ error: "not found" }, { status: 404 })
    }),
  )
  render(
    <QueryClientProvider
      client={
        new QueryClient({ defaultOptions: { queries: { retry: false } } })
      }
    >
      <MemoryRouter initialEntries={["/"]}>
        <DashboardPage />
      </MemoryRouter>
    </QueryClientProvider>,
  )
  const link = await screen.findByRole("link", { name: "Ouvrir les réglages" })
  expect(link.getAttribute("href")).toBe("/settings")
  expect(seen).toEqual([])
})

test("changement de session : aucune donnée de l'ancien tenant", async () => {
  const first = mockApi({ tenantId: "t" })
  expect(await screen.findByText("Atelier Factice Azur CI")).toBeTruthy()
  first.view.unmount()
  // Nouvelle session (jeton + URL) : comme SessionRoot, nouveau
  // QueryClient — l'ancien cache ne doit rien resservir.
  setApiConfig("ohada_autre", "https://autre.invalid")
  mockApi({
    tenantId: "u",
    tasks: [
      task("open-u", "OPEN", {
        supplier_name: "Fournisseur Factice Tenant U",
        invoice_reference: "TEST-U",
        total_ttc_xof: "1000",
        primary_reason: {
          code: "LOW_CONFIDENCE",
          label: "Confiance insuffisante",
          message: "Confiance insuffisante.",
        },
      }),
    ],
    counts: { open: 1, blocked: 0, total: 1 },
    entries: [],
    accounts: [],
  })
  expect(
    await screen.findByText("Fournisseur Factice Tenant U"),
  ).toBeTruthy()
  expect(screen.queryByText("Atelier Factice Azur CI")).toBeNull()
  expect(screen.queryByText("Fournitures de bureau")).toBeNull()
})
