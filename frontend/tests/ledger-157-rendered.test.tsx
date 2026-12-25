// Grand livre #157 rendu : 4 statuts, filtres/tri serveur,
// pagination sur taille brute + filtres sur la page, sélection par
// id sans détail périmé, totaux réels équilibrés/déséquilibrés,
// montants 9 chiffres, vide/sans résultat/erreur, pays du tenant
// sans repli CI, lecture seule vs hitl/admin, extourne POSTED
// (succès, refus, remplacement), aucune mutation en sélection.
// Fixtures fictives fidèles au contrat journal-entries.
import { QueryClient, QueryClientProvider } from "@tanstack/react-query"
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { MemoryRouter } from "react-router-dom"
import { afterEach, expect, test, vi } from "vitest"
import { resetApiClient } from "../src/api/client.ts"
import { clearToken, setApiConfig } from "../src/api/config.ts"
import App from "../src/App.tsx"

const NBSP = "\u00a0"

type Line = {
  line_no: number
  account_code: string
  debit: string
  credit: string
  line_role: string
  third_party_id: string | null
  label: string | null
  tax_rule_id: string | null
}
type Entry = {
  id: string
  tenant_id: string
  journal_code: string
  entry_date: string
  description: string
  status: string
  total_xof: string
  created_at: string
  lines: Line[]
  [key: string]: unknown
}

const line = (
  line_no: number,
  account_code: string,
  debit: string,
  credit: string,
  label: string,
): Line => ({
  line_no,
  account_code,
  debit,
  credit,
  line_role: "PRINCIPAL",
  third_party_id: null,
  label,
  tax_rule_id: null,
})

function entry(patch: Partial<Entry> & { id: string }): Entry {
  return {
    tenant_id: "t",
    journal_code: "HA",
    entry_date: "2026-12-20",
    description: `Écriture ${patch.id}`,
    status: "POSTED",
    total_xof: "118000",
    created_at: "2026-12-20T10:00:00Z",
    lines: [
      line(1, "604", "100000", "0", "Fournitures fictives"),
      line(2, "4452", "18000", "0", "TVA fictive"),
      line(3, "401", "0", "118000", "Fournisseur fictif"),
    ],
    ...patch,
  }
}

const ENTRIES: Entry[] = [
  entry({
    id: "9b72e1c4-0001",
    entry_date: "2026-12-24",
    description: "Maintenance très longue description fictive qui doit rester lisible sans déborder",
    total_xof: "145679011",
    lines: [
      line(1, "624", "123456789", "0", "Maintenance fictive"),
      line(2, "4454", "22222222", "0", "TVA fictive"),
      line(3, "401", "0", "145679011", "Atelier fictif"),
    ],
  }),
  entry({
    id: "1c3fa290-0002",
    entry_date: "2026-12-23",
    journal_code: "BQ",
    description: "Règlement fictif à valider",
    status: "PENDING_HITL",
  }),
  entry({
    id: "e0a541cb-0003",
    entry_date: "2026-12-22",
    journal_code: "CA",
    description: "Retrait fictif brouillon",
    status: "DRAFT",
    total_xof: "50000",
    lines: [line(1, "571", "50000", "0", "Caisse"), line(2, "521", "0", "50000", "Banque")],
  }),
  entry({
    id: "735c2a8d-0004",
    entry_date: "2026-12-21",
    description: "Impression fictive rejetée",
    status: "REJECTED",
  }),
]

type MockOptions = {
  entries?: Entry[]
  scopes?: string[]
  country?: string
  settingsFail?: boolean
  listFail?: boolean
  detailFailIds?: string[]
  holdDetailId?: string
  holdDetail?: Promise<void>
  reverseFail?: boolean
  reverseInsertsHead?: boolean
  reversePushesOriginalOut?: boolean
  holdReverse?: Promise<void>
  tenantId?: string
}

function mockApi(options: MockOptions = {}) {
  const tenantId = options.tenantId ?? "t"
  const entries = options.entries ?? ENTRIES
  let listEntries = [...entries]
  const detailEntries = [...entries]
  setApiConfig("ohada_test", "https://ledger.invalid")
  resetApiClient()
  const seen: string[] = []
  const methods: string[] = []
  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const request = input instanceof Request ? input : new Request(input, init)
      const url = new URL(request.url)
      const path = url.pathname
      seen.push(`${request.method} ${path}${url.search}`)
      methods.push(request.method)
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
          country_code: options.country ?? "TG",
          hitl_confidence_threshold_bp: 8500,
        })
      }
      if (path === `/tenants/${tenantId}/journal-entries` && request.method === "GET") {
        if (options.listFail)
          return Response.json({ error: "grand livre en panne" }, { status: 500 })
        const q = url.searchParams
        let rows = listEntries.filter(
          (row) =>
            (!q.get("status") || row.status === q.get("status")) &&
            (!q.get("journal_code") || row.journal_code === q.get("journal_code")) &&
            (!q.get("from") || row.entry_date >= (q.get("from") as string)) &&
            (!q.get("to") || row.entry_date <= (q.get("to") as string)),
        )
        const byDate = (a: Entry, b: Entry) =>
          a.entry_date.localeCompare(b.entry_date) ||
          a.created_at.localeCompare(b.created_at) ||
          a.id.localeCompare(b.id)
        rows = [...rows].sort(byDate)
        if (q.get("sort") === "entry_date_desc") rows.reverse()
        const limit = Number(q.get("limit") ?? "50")
        const offset = Number(q.get("offset") ?? "0")
        return Response.json({ entries: rows.slice(offset, offset + limit) })
      }
      const detailMatch = path.match(
        new RegExp(`^/tenants/${tenantId}/journal-entries/(.+)$`),
      )
      if (detailMatch && request.method === "GET") {
        const id = decodeURIComponent(detailMatch[1] as string)
        if (options.holdDetailId === id && options.holdDetail)
          await options.holdDetail
        if (options.detailFailIds?.includes(id))
          return Response.json({ error: "détail en panne" }, { status: 500 })
        const found = detailEntries.find((row) => row.id === id)
        if (!found) return Response.json({ error: "introuvable" }, { status: 404 })
        return Response.json({ entry: found })
      }
      if (path === `/tenants/${tenantId}/accounts`)
        return Response.json({
          accounts: [
            { code: "401", label: "Fournisseurs", class: 4, normal_balance: "CREDIT", is_postable: true },
            { code: "604", label: "Fournitures", class: 6, normal_balance: "DEBIT", is_postable: true },
            { code: "624", label: "Maintenance", class: 6, normal_balance: "DEBIT", is_postable: true },
          ],
        })
      if (path === `/tenants/${tenantId}/journals`)
        return Response.json({
          journals: [
            { code: "HA", label: "Journal des achats", kind: "PURCHASES", is_active: true },
            { code: "BQ", label: "Journal de banque", kind: "BANK", is_active: true },
            { code: "CA", label: "Journal de caisse", kind: "CASH", is_active: true },
          ],
        })
      if (path === `/tenants/${tenantId}/third-parties`)
        return Response.json({
          third_parties: [
            { id: "tp-1", kind: "SUPPLIER", name: "Fournisseur fictif", tax_id: null, is_resident: true },
          ],
        })
      if (path === `/tenants/${tenantId}/tax-rules`)
        return Response.json({ tax_rules: [] })
      if (path.startsWith("/entries/") && path.endsWith("/reverse")) {
        if (options.holdReverse) await options.holdReverse
        if (options.reverseFail)
          return Response.json({ error: "extourne impossible" }, { status: 409 })
        if (options.reverseInsertsHead || options.reversePushesOriginalOut) {
          const originalId = decodeURIComponent(path.split("/")[2] as string)
          const original = detailEntries.find((row) => row.id === originalId) as Entry
          const reversalEntry = entry({
            id: "extourne-9999",
            entry_date: "2026-12-25",
            description: `EXT-${original.description}`,
            total_xof: original.total_xof,
            reverses_entry_id: originalId,
          })
          detailEntries.unshift(reversalEntry)
          listEntries = options.reversePushesOriginalOut
            ? [reversalEntry, ...listEntries.filter((row) => row.id !== originalId)]
            : [reversalEntry, ...listEntries]
        }
        return Response.json({
          reversal_entry_id: "extourne-9999",
          total_xof: "145679011",
          entry_date: "2026-12-25",
        })
      }
      return Response.json({ error: "not found" }, { status: 404 })
    }),
  )
  const view = render(
    <QueryClientProvider
      client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}
    >
      <MemoryRouter initialEntries={["/ledger"]}>
        <App />
      </MemoryRouter>
    </QueryClientProvider>,
  )
  return { seen, methods, view }
}

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
  resetApiClient()
  clearToken()
})

const listCalls = (seen: string[]) =>
  seen.filter((call) => call.includes("/journal-entries?"))

test("statuts, tri descendant par défaut, Toutes sans status, pays TG, aucune mutation", async () => {
  const { seen, methods } = mockApi()
  expect(await screen.findByRole("heading", { name: "Grand livre" })).toBeTruthy()
  // En-tête accueil : Grand livre actif, pays du tenant (TG).
  const nav = screen.getByRole("navigation", { name: "Navigation principale" })
  expect(within(nav).getByRole("link", { name: "Grand livre" }).getAttribute("aria-current")).toBe("page")
  expect(await screen.findByText("Togo")).toBeTruthy()
  expect(screen.queryByText("Côte d’Ivoire")).toBeNull()
  // 4 badges libellés, date comptable, journal, montant 9 chiffres NBSP.
  expect(await screen.findByText(/Maintenance très longue/)).toBeTruthy()
  for (const label of ["Comptabilisée", "À valider", "Brouillon", "Rejetée"])
    expect(screen.getAllByText(label).length).toBeGreaterThan(0)
  expect(document.body.textContent).toContain(
    `145${NBSP}679${NBSP}011${NBSP}XOF`,
  )
  const first = listCalls(seen)[0] as string
  expect(first).toContain("sort=entry_date_desc")
  expect(first).not.toContain("status=")
  expect(first).toContain("limit=100")
  expect(first).toContain("offset=0")
  // Sélection d'une autre écriture : détail par id, zéro mutation.
  await userEvent.click(screen.getByRole("button", { name: /Règlement fictif à valider/ }))
  const detail = screen.getByLabelText("Détail de l'écriture")
  expect(await within(detail).findByRole("heading", { name: "Règlement fictif à valider" })).toBeTruthy()
  expect(seen.some((call) => call.includes("/journal-entries/1c3fa290-0002"))).toBe(true)
  expect(methods.every((method) => method === "GET")).toBe(true)
})

test("filtres serveur journal/dates/statut et tri croissant sans sort, retour offset 0", async () => {
  const { seen } = mockApi()
  expect(await screen.findByText(/Maintenance très longue/)).toBeTruthy()
  await userEvent.click(screen.getByRole("button", { name: "À valider", exact: true }))
  await waitFor(() =>
    expect(listCalls(seen).at(-1)).toContain("status=PENDING_HITL"),
  )
  expect(listCalls(seen).at(-1)).toContain("offset=0")
  await userEvent.click(screen.getByRole("button", { name: "Toutes" }))
  await waitFor(() => expect(listCalls(seen).at(-1)).not.toContain("status="))
  await userEvent.selectOptions(screen.getByLabelText("Journal"), "HA")
  await waitFor(() =>
    expect(listCalls(seen).at(-1)).toContain("journal_code=HA"),
  )
  fireEvent.change(screen.getByLabelText("Du"), { target: { value: "2026-12-22" } })
  await waitFor(() => expect(listCalls(seen).at(-1)).toContain("from=2026-12-22"))
  fireEvent.change(screen.getByLabelText("Au"), { target: { value: "2026-12-23" } })
  await waitFor(() => expect(listCalls(seen).at(-1)).toContain("to=2026-12-23"))
  await userEvent.selectOptions(screen.getByLabelText("Tri des écritures"), "asc")
  await waitFor(() => expect(listCalls(seen).at(-1)).not.toContain("sort="))
  expect(listCalls(seen).at(-1)).toContain("offset=0")
})

test("pagination taille brute : filtre local à 0 résultat ne bloque pas la page suivante", async () => {
  const many = Array.from({ length: 101 }, (_, index) =>
    entry({
      id: `bulk-${String(index).padStart(4, "0")}`,
      entry_date: "2026-12-20",
      description: `Écriture fictive ${index}`,
      created_at: `2026-12-20T10:${String(index % 60).padStart(2, "0")}:00Z`,
    }),
  )
  const { seen } = mockApi({ entries: many })
  expect(await screen.findByText("100 écritures sur cette page")).toBeTruthy()
  await userEvent.click(screen.getByText("Filtres sur la page"))
  expect(
    screen.getByText(
      "Compte, tiers et montant filtrent uniquement les écritures de cette page.",
    ),
  ).toBeTruthy()
  await userEvent.type(screen.getByLabelText("Total min. (XOF)"), "999999999")
  expect(
    await screen.findByText(
      "Aucune écriture de cette page ne correspond aux filtres sur la page.",
    ),
  ).toBeTruthy()
  expect(screen.getByText("0 écriture sur cette page")).toBeTruthy()
  // Page suivante jugée sur les 100 brutes, pas sur les 0 visibles ;
  // les paramètres serveur ne portent aucun filtre local.
  const next = screen.getByRole("button", { name: "Page suivante" }) as HTMLButtonElement
  expect(next.disabled).toBe(false)
  await userEvent.click(next)
  await waitFor(() => expect(listCalls(seen).at(-1)).toContain("offset=100"))
  expect(listCalls(seen).at(-1)).not.toContain("999999999")
  // Valeur locale conservée après changement de page.
  expect((screen.getByLabelText("Total min. (XOF)") as HTMLInputElement).value).toBe("999999999")
  // Changement de tri : retour offset 0.
  await userEvent.selectOptions(screen.getByLabelText("Tri des écritures"), "asc")
  await waitFor(() => expect(listCalls(seen).at(-1)).toContain("offset=0"))
})

test("page pleine puis page suivante vide : retour possible", async () => {
  const hundred = Array.from({ length: 100 }, (_, index) =>
    entry({ id: `full-${index}`, description: `Écriture pleine ${index}` }),
  )
  mockApi({ entries: hundred })
  expect(await screen.findByText("100 écritures sur cette page")).toBeTruthy()
  await userEvent.click(screen.getByRole("button", { name: "Page suivante" }))
  expect(await screen.findByText("Aucune écriture sur cette page.")).toBeTruthy()
  const prev = screen.getByRole("button", { name: "Page précédente" }) as HTMLButtonElement
  expect(prev.disabled).toBe(false)
  await userEvent.click(prev)
  expect(await screen.findByText("100 écritures sur cette page")).toBeTruthy()
})

test("détail : totaux réels équilibrés, puis déséquilibre avec écart, pas de détail périmé", async () => {
  let release = () => {}
  const hold = new Promise<void>((resolve) => {
    release = resolve
  })
  const unbalanced = entry({
    id: "d278b6a3-0005",
    entry_date: "2026-12-25",
    description: "Écriture fictive déséquilibrée",
    total_xof: "100000",
    lines: [
      line(1, "604", "100000", "0", "Charge fictive"),
      line(2, "401", "0", "90000", "Fournisseur fictif"),
    ],
  })
  mockApi({
    entries: [unbalanced, ...ENTRIES],
    holdDetailId: "d278b6a3-0005",
    holdDetail: hold,
  })
  // Première visible = déséquilibrée (date la plus récente), détail retenu.
  expect(await screen.findByText("Chargement du détail…")).toBeTruthy()
  release()
  const detail = screen.getByLabelText("Détail de l'écriture")
  expect(
    await within(detail).findByText(/Débit et crédit non équilibrés/),
  ).toBeTruthy()
  expect(detail.textContent).toContain(`10${NBSP}000${NBSP}XOF`)
  expect(within(detail).queryByText("Débit et crédit équilibrés")).toBeNull()
  // Sélection POSTED 9 chiffres : totaux égaux, badge équilibré.
  await userEvent.click(screen.getByRole("button", { name: /Maintenance très longue/ }))
  expect(
    await within(detail).findByText("Débit et crédit équilibrés"),
  ).toBeTruthy()
  expect(detail.textContent).toContain(`145${NBSP}679${NBSP}011`)
  expect(detail.textContent).toContain(`123${NBSP}456${NBSP}789`)
  expect(within(detail).queryByText(/déséquilibrée/)).toBeNull()
})

test("détail indisponible distinct, avec relance et réglages", async () => {
  mockApi({ detailFailIds: ["9b72e1c4-0001"] })
  const detail = await screen.findByLabelText("Détail de l'écriture")
  expect(await within(detail).findByText("Détail indisponible")).toBeTruthy()
  expect(within(detail).getByRole("button", { name: "Réessayer" })).toBeTruthy()
  expect(
    within(detail).getByRole("link", { name: "Ouvrir les réglages" }).getAttribute("href"),
  ).toBe("/settings")
  // La liste reste affichée.
  expect(screen.getByText(/Règlement fictif à valider/)).toBeTruthy()
})

test("vide TG, sans résultat, erreur liste, pays absent sans repli CI", async () => {
  mockApi({ entries: [], country: "TG" })
  expect(
    await screen.findByText("Le grand livre est vide : aucune écriture pour le moment."),
  ).toBeTruthy()
  expect(await screen.findByText("Togo")).toBeTruthy()
  cleanup()
  mockApi({ settingsFail: true })
  expect(await screen.findByText(/Maintenance très longue/)).toBeTruthy()
  expect(screen.queryByText("Côte d’Ivoire")).toBeNull()
  expect(screen.queryByText("Togo")).toBeNull()
  expect(screen.queryByText("Sénégal")).toBeNull()
  cleanup()
  mockApi({ listFail: true })
  expect(await screen.findByText("Écritures indisponibles")).toBeTruthy()
  expect(screen.getByRole("button", { name: "Réessayer" })).toBeTruthy()
  expect(screen.queryByText(/grand livre est vide/)).toBeNull()
})

test("lecture seule : ni saisie ni extourne ; hitl : saisie et extourne POSTED seulement", async () => {
  mockApi({ scopes: ["read"] })
  expect(await screen.findByText(/Maintenance très longue/)).toBeTruthy()
  expect(screen.queryByRole("button", { name: /Nouvelle écriture/ })).toBeNull()
  const detail = screen.getByLabelText("Détail de l'écriture")
  expect(await within(detail).findByText("Débit et crédit équilibrés")).toBeTruthy()
  expect(within(detail).queryByRole("button", { name: /Extourner/ })).toBeNull()
  cleanup()
  mockApi({ scopes: ["hitl"] })
  expect(await screen.findByText(/Maintenance très longue/)).toBeTruthy()
  await userEvent.click(screen.getByRole("button", { name: /Nouvelle écriture/ }))
  expect(await screen.findByLabelText("Saisie d'écriture")).toBeTruthy()
  await userEvent.click(screen.getByRole("button", { name: /Masquer la saisie/ }))
  // PENDING_HITL : pas d'extourne.
  await userEvent.click(screen.getByRole("button", { name: /Règlement fictif à valider/ }))
  const detail2 = screen.getByLabelText("Détail de l'écriture")
  expect(
    await within(detail2).findByRole("heading", { name: "Règlement fictif à valider" }),
  ).toBeTruthy()
  expect(within(detail2).queryByRole("button", { name: /Extourner/ })).toBeNull()
})

test("extourne : succès, remplacement prérempli, refus affiché", async () => {
  mockApi({ scopes: ["admin"] })
  const detail = await screen.findByLabelText("Détail de l'écriture")
  const reverse = await within(detail).findByRole("button", { name: /Extourner/ })
  await userEvent.click(reverse)
  expect(await screen.findByText(/Extourne créée \(POSTED\)/)).toBeTruthy()
  await userEvent.click(
    screen.getByRole("button", { name: "Saisir l'écriture de remplacement" }),
  )
  const form = await screen.findByLabelText("Saisie d'écriture")
  expect(
    (within(form).getByLabelText("Libellé", { exact: true }) as HTMLInputElement).value,
  ).toContain("Remplacement de l'écriture 9b72e1c4")
  cleanup()
  mockApi({ scopes: ["admin"], reverseFail: true })
  const detail2 = await screen.findByLabelText("Détail de l'écriture")
  await userEvent.click(await within(detail2).findByRole("button", { name: /Extourner/ }))
  expect(await within(detail2).findByText(/Extourne refusée/)).toBeTruthy()
})

test("changement de tenant : aucune donnée du précédent", async () => {
  const first = mockApi({ tenantId: "t" })
  expect(await screen.findByText(/Maintenance très longue/)).toBeTruthy()
  first.view.unmount()
  setApiConfig("ohada_autre", "https://autre.invalid")
  mockApi({
    tenantId: "u",
    entries: [entry({ id: "u-0001", tenant_id: "u", description: "Écriture fictive tenant U" })],
  })
  expect(await screen.findByText("Écriture fictive tenant U")).toBeTruthy()
  expect(screen.queryByText(/Maintenance très longue/)).toBeNull()
})

test("extourne #158 : GET après POST renvoie l'extourne en tête, détail et confirmation stables", async () => {
  mockApi({ scopes: ["admin"], reverseInsertsHead: true })
  const detail = await screen.findByLabelText("Détail de l'écriture")
  // Sélection automatique de la première écriture (tri décroissant).
  expect(
    await within(detail).findByRole("heading", { name: /Maintenance très longue/ }),
  ).toBeTruthy()
  await userEvent.click(within(detail).getByRole("button", { name: /Extourner/ }))
  // La liste rechargée met l'extourne datée du jour en tête…
  const reversalRow = await screen.findByRole("button", { name: /EXT-Maintenance/ })
  const rows = within(screen.getByLabelText("Écritures de la page")).getAllByRole("button")
  expect(rows[0]).toBe(reversalRow)
  // …mais le détail reste l'originale, confirmation + remplacement visibles.
  expect(
    within(detail).getByRole("heading", { name: /Maintenance très longue/ }),
  ).toBeTruthy()
  expect(screen.getByText(/Extourne créée \(POSTED\)/)).toBeTruthy()
  expect(
    screen.getByRole("button", { name: "Saisir l'écriture de remplacement" }),
  ).toBeTruthy()
  const originalRow = rows[1] as HTMLElement
  expect(originalRow.getAttribute("aria-pressed")).toBe("true")
  expect(reversalRow.getAttribute("aria-pressed")).toBe("false")
  // Navigation explicite : l'épinglage se lève, la confirmation part.
  await userEvent.click(reversalRow)
  expect(
    await within(detail).findByRole("heading", { name: /EXT-Maintenance/ }),
  ).toBeTruthy()
  expect(screen.queryByText(/Extourne créée \(POSTED\)/)).toBeNull()
})

test("extourne #158 : originale poussée hors page, confirmation et détail conservés", async () => {
  mockApi({ scopes: ["admin"], reversePushesOriginalOut: true })
  const detail = await screen.findByLabelText("Détail de l'écriture")
  await userEvent.click(
    await within(detail).findByRole("button", { name: /Extourner/ }),
  )
  expect(await screen.findByRole("button", { name: /EXT-Maintenance/ })).toBeTruthy()
  // L'originale n'est plus dans la liste, mais détail relu par id,
  // confirmation et remplacement restent liés à elle.
  expect(screen.queryByRole("button", { name: /^Maintenance très longue/ })).toBeNull()
  expect(
    within(detail).getByRole("heading", { name: /Maintenance très longue/ }),
  ).toBeTruthy()
  expect(screen.getByText(/Extourne créée \(POSTED\)/)).toBeTruthy()
  await userEvent.click(
    screen.getByRole("button", { name: "Saisir l'écriture de remplacement" }),
  )
  const form = await screen.findByLabelText("Saisie d'écriture")
  expect(
    (within(form).getByLabelText("Libellé", { exact: true }) as HTMLInputElement).value,
  ).toContain("Remplacement de l'écriture 9b72e1c4")
})

test("extourne #158 : réponse suspendue, changement de filtre pendant le POST ne vole pas le détail", async () => {
  let release = () => {}
  const hold = new Promise<void>((resolve) => {
    release = resolve
  })
  mockApi({ scopes: ["admin"], reverseInsertsHead: true, holdReverse: hold })
  const detail = await screen.findByLabelText("Détail de l'écriture")
  expect(
    await within(detail).findByRole("heading", { name: /Maintenance très longue/ }),
  ).toBeTruthy()
  await userEvent.click(within(detail).getByRole("button", { name: /Extourner/ }))
  expect(await within(detail).findByRole("button", { name: /Extourne…/ })).toBeTruthy()
  // Navigation pendant le POST : filtre « À valider », détail PENDING_HITL.
  await userEvent.click(screen.getByRole("button", { name: "À valider", exact: true }))
  expect(
    await within(detail).findByRole("heading", { name: "Règlement fictif à valider" }),
  ).toBeTruthy()
  // Réponse tardive : confirmation liée à l'originale, sélection intacte.
  release()
  expect(await screen.findByText(/Extourne créée \(POSTED\)/)).toBeTruthy()
  expect(
    screen.getByRole("button", { name: "Saisir l'écriture de remplacement" }),
  ).toBeTruthy()
  expect(
    within(detail).getByRole("heading", { name: "Règlement fictif à valider" }),
  ).toBeTruthy()
  expect(
    screen.getByRole("button", { name: "À valider", exact: true }).getAttribute("aria-pressed"),
  ).toBe("true")
  expect(screen.queryByRole("button", { name: /Maintenance très longue/ })).toBeNull()
})

test("extourne #158 : clic explicite sur l'originale déjà sélectionnée pendant le POST, détail conservé", async () => {
  let release = () => {}
  const hold = new Promise<void>((resolve) => {
    release = resolve
  })
  mockApi({ scopes: ["admin"], reverseInsertsHead: true, holdReverse: hold })
  const detail = await screen.findByLabelText("Détail de l'écriture")
  const originalTitle =
    "Maintenance très longue description fictive qui doit rester lisible sans déborder"
  expect(
    await within(detail).findByRole("heading", { name: originalTitle }),
  ).toBeTruthy()
  await userEvent.click(within(detail).getByRole("button", { name: /Extourner/ }))
  expect(await within(detail).findByRole("button", { name: /Extourne…/ })).toBeTruthy()
  // Pendant le POST : filtre « Comptabilisées », puis clic explicite
  // sur l'originale, toujours visible et déjà surlignée.
  await userEvent.click(screen.getByRole("button", { name: "Comptabilisées", exact: true }))
  const list = screen.getByLabelText("Écritures de la page")
  const originalRow = await within(list).findByRole("button", { name: /Maintenance très longue/ })
  expect(originalRow.getAttribute("aria-pressed")).toBe("true")
  await userEvent.click(originalRow)
  // Réponse tardive : l'extourne passe en tête, mais le détail reste
  // l'originale explicitement choisie, confirmation conservée.
  release()
  expect(await screen.findByText(/Extourne créée \(POSTED\)/)).toBeTruthy()
  const reversalRow = await within(list).findByRole("button", { name: /EXT-Maintenance/ })
  const rows = within(list).getAllByRole("button")
  expect(rows[0]).toBe(reversalRow)
  expect(
    within(detail).getByRole("heading", { name: originalTitle }),
  ).toBeTruthy()
  expect(
    screen.getByRole("button", { name: "Saisir l'écriture de remplacement" }),
  ).toBeTruthy()
  expect((rows[1] as HTMLElement).getAttribute("aria-pressed")).toBe("true")
  expect(reversalRow.getAttribute("aria-pressed")).toBe("false")
  expect(
    screen.getByRole("button", { name: "Comptabilisées", exact: true }).getAttribute("aria-pressed"),
  ).toBe("true")
})
