// Navigateur #217 : notes annexes et flux de trésorerie sur
// dossier fictif (API mockée au contrat #217, interface réelle
// Vite dev) : 36 notes, « Néant », à compléter, blocs de flux,
// CSV téléchargés et vérifiés, captures 1440 + 390 dans
// docs/etats/, aucun débordement horizontal à 390 px. Rejeu :
// npx playwright test tests/notes-cash-flow-217.spec.ts
import { spawn, type ChildProcess } from "node:child_process"
import { mkdirSync, readFileSync } from "node:fs"
import { createServer } from "node:net"
import path from "node:path"
import { expect, test, type Page } from "@playwright/test"

const API = "http://127.0.0.1:3000"
const TENANT = "tenant-a"
let vite: ChildProcess
let FRONTEND = ""

async function freePort(): Promise<number> {
  return new Promise((resolve, reject) => {
    const server = createServer()
    server.once("error", reject)
    server.listen(0, "127.0.0.1", () => {
      const address = server.address()
      server.close(() =>
        resolve(typeof address === "object" && address ? address.port : 0),
      )
    })
  })
}

test.beforeAll(async () => {
  const port = await freePort()
  FRONTEND = `http://127.0.0.1:${port}`
  vite = spawn(
    "npx",
    ["vite", "--host", "127.0.0.1", "--port", String(port), "--strictPort"],
    {
      cwd: path.resolve(import.meta.dirname, ".."),
      env: { ...process.env, VITE_API_URL: API },
      stdio: "ignore",
      detached: true,
    },
  )
  const deadline = Date.now() + 60_000
  for (;;) {
    try {
      if ((await fetch(FRONTEND)).ok) break
    } catch { /* pas encore prêt */ }
    if (Date.now() > deadline) throw new Error("vite ne répond pas")
    await new Promise((r) => setTimeout(r, 300))
  }
  mkdirSync(path.resolve(import.meta.dirname, "../../docs/etats"), {
    recursive: true,
  })
})

test.afterAll(() => {
  if (vite?.pid) process.kill(-vite.pid, "SIGTERM")
})

const NOTES: Array<[number, string, string]> = [[1, "Dettes garanties par des sûretés réelles", "TEXTE"], [2, "Informations obligatoires", "TEXTE"], [3, "Immobilisations (brut, location-acquisition, amortissements, plus-values et moins-values de cession, réévaluations)", "TABLE"], [4, "Immobilisations financières", "TABLE"], [5, "Actif circulant et dettes circulantes HAO", "TABLE"], [6, "Stocks et en-cours", "TABLE"], [7, "Clients, produits à recevoir", "TABLE"], [8, "Autres créances et tableau d'étalement des charges immobilisées", "TABLE"], [9, "Titres de placement", "TABLE"], [10, "Valeurs à encaisser", "TABLE"], [11, "Disponibilités", "TABLE"], [12, "Écarts de conversion et transferts de charges", "TABLE"], [13, "Capital : valeur nominale des actions ou parts", "TABLE"], [14, "Primes et réserves", "TABLE"], [15, "Subventions et provisions réglementées, autres fonds propres", "TABLE"], [16, "Dettes financières et ressources assimilées, engagements de retraite, actifs et passifs éventuels", "TABLE"], [17, "Fournisseurs d'exploitation", "TABLE"], [18, "Dettes fiscales et sociales", "TABLE"], [19, "Autres dettes et provisions pour risques à court terme", "TABLE"], [20, "Banques, crédits d'escompte et de trésorerie", "TABLE"], [21, "Chiffre d'affaires et autres produits", "TABLE"], [22, "Achats", "TABLE"], [23, "Transports", "TABLE"], [24, "Services extérieurs", "TABLE"], [25, "Impôts et taxes", "TABLE"], [26, "Autres charges", "TABLE"], [27, "Charges de personnel, effectifs, masse salariale et personnel extérieur", "TABLE"], [28, "Provisions et dépréciations inscrites au bilan", "TABLE"], [29, "Charges et revenus financiers", "TABLE"], [30, "Autres charges et produits HAO", "TABLE"], [31, "Répartition du résultat et autres éléments caractéristiques des cinq derniers exercices", "TEXTE"], [32, "Production de l'exercice", "TABLE"], [33, "Achats destinés à la production", "TABLE"], [34, "Fiche de synthèse des principaux indicateurs financiers", "TEXTE"], [35, "Liste des informations sociales, environnementales et sociétales à fournir", "TEXTE"], [36, "Tables des codes", "TEXTE"]]
const CASH_LINES: Array<[string, string, string]> = [["TREO", "Trésorerie nette à l'ouverture", "OPENING_BALANCE"], ["RES", "Résultat net de l'exercice (débit - crédit)", "LINE"], ["VAR_HAO", "Variation de l'actif et des dettes circulantes HAO", "LINE"], ["VAR_STOCKS", "Variation des stocks", "LINE"], ["VAR_CREANCES", "Variation des créances", "LINE"], ["VAR_PASSIF", "Variation du passif circulant", "LINE"], ["VAR_AUTRES_OP", "Autres variations opérationnelles", "LINE"], ["ZA", "Flux de trésorerie provenant des activités opérationnelles", "SUBTOTAL"], ["ACQ_INCORP", "Immobilisations incorporelles, avances et amortissements (variation nette)", "LINE"], ["ACQ_CORP", "Immobilisations corporelles et amortissements (variation nette)", "LINE"], ["ACQ_FIN", "Immobilisations financières et dépréciations (variation nette)", "LINE"], ["ZB", "Flux de trésorerie provenant des activités d'investissement", "SUBTOTAL"], ["CAP", "Capitaux propres et ressources assimilées (variation nette)", "LINE"], ["EMP", "Dettes financières, location-acquisition et provisions pour risques (variation nette)", "LINE"], ["ZC", "Flux de trésorerie provenant des activités de financement", "SUBTOTAL"], ["ZD", "Variation de la trésorerie nette", "SUBTOTAL"], ["TREC", "Trésorerie nette à la clôture", "CLOSING_BALANCE"]]
const CASH_AMOUNTS: Record<string, string> = {
  TREO: "500000", RES: "-30000", VAR_PASSIF: "-18000", ZA: "48000",
  ACQ_CORP: "70000", ZB: "-70000", EMP: "-75000", ZC: "75000",
  ZD: "53000", TREC: "553000",
}
const FY = {
  id: "fy-2026", label: "Exercice 2026", start_date: "2026-01-01",
  end_date: "2026-12-31", status: "OPEN", opening_present: true,
  opening_entry: null, closed_at: null, closed_by: null,
  closed_note: null, reopened_at: null, reopened_by: null,
  reopen_note: null, created_at: "now",
}
const MODEL = {
  framework: "SYSCOHADA révisé (AUDCIF 2017), système normal",
  source: "Tableau officiel, transcription publique", verified: false,
  validation: "expert-comptable",
}
const DISCLAIMER =
  "État calculé à partir des écritures comptabilisées — structure à valider par l'expert-comptable (correspondance postes/comptes non vérifiée)."

function notesReport() {
  return {
    tenant_id: TENANT, mode: "fiscal_year",
    period: { from: "2026-01-01", to: "2026-12-31" }, fiscal_year: FY,
    notes: NOTES.map(([numero, titre, kind]) => {
      if (kind === "TEXTE")
        return { numero, titre, statut: "A_COMPLETER", rows: [], note: null }
      if (numero === 3)
        return {
          numero, titre, statut: "CALCULE", note: null,
          rows: [
            { ref: "OUV", label: "Valeur brute à l'ouverture", montant_xof: "200000", accounts: ["241"], restates: null, note: null },
            { ref: "AUG", label: "Augmentations de l'exercice", montant_xof: "100000", accounts: ["241"], restates: null, note: null },
            { ref: "CLOT", label: "Valeur brute à la clôture", montant_xof: "300000", accounts: ["241"], restates: null, note: null },
            { ref: "AMORT", label: "Amortissements et dépréciations cumulés", montant_xof: "80000", accounts: ["2841"], restates: null, note: null },
            { ref: "NET", label: "Valeur nette à la clôture", montant_xof: "220000", accounts: [], restates: { statement: "balance_sheet", ref: "AZ" }, note: null },
          ],
        }
      if (numero === 11)
        return {
          numero, titre, statut: "CALCULE", note: null,
          rows: [
            { ref: "NET", label: "Disponibilités nettes à la clôture", montant_xof: "553000", accounts: [], restates: { statement: "balance_sheet", ref: "BS" }, note: null },
          ],
        }
      return { numero, titre, statut: "NEANT", rows: [], note: null }
    }),
    controls: [{
      code: "NOTES_A_COMPLETER", severity: "info", count: 6,
      amount_xof: null, accounts: [], refs: ["1", "2", "31", "34", "35", "36"],
      target_screen: "/etats/notes-annexes",
      message: "Notes à compléter par le cabinet, contenu non porté par l'application et aucun texte inventé : 1, 2, 31, 34, 35, 36.",
    }],
    disclaimer: DISCLAIMER, model: MODEL,
  }
}

function cashReport() {
  return {
    tenant_id: TENANT, mode: "fiscal_year",
    period: { from: "2026-01-01", to: "2026-12-31" }, fiscal_year: FY,
    treasury: { opening_xof: "500000", closing_xof: "553000", variation_xof: "53000" },
    lines: CASH_LINES.map(([ref, label, kind]) => ({
      ref, label, kind, montant_xof: CASH_AMOUNTS[ref] ?? "0",
      accounts: [], note: null,
    })),
    controls: [], disclaimer: DISCLAIMER, model: MODEL,
  }
}

async function mockApi(page: Page) {
  await page.addInitScript((api) => {
    localStorage.setItem(
      "ohada.apiConfig",
      JSON.stringify({ token: "ohada_test", baseUrl: api }),
    )
  }, API)
  await page.route(`${API}/**`, async (route) => {
    const pathname = new URL(route.request().url()).pathname
    const json = (body: unknown, status = 200) =>
      route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) })
    if (pathname === "/me")
      return json({ tenant_id: TENANT, actor: "admin", scopes: ["read"] })
    if (pathname === `/tenants/${TENANT}/settings`)
      return json({
        tenant_id: TENANT, country_code: "TG", country_pack_id: "tg-2026-v2-2",
        accounting_regime: "NORMAL", country_pack_effective_from: "2026-01-01",
        expert_confirmation_status: "CONFIRMED",
        hitl_amount_threshold_xof: "1000000",
        hitl_confidence_threshold_bp: 8500, reconciliation_date_window_days: 3,
      })
    if (pathname === `/tenants/${TENANT}/fiscal-years`)
      return json({ tenant_id: TENANT, fiscal_years: [FY], open_fiscal_year: FY })
    if (pathname === `/tenants/${TENANT}/reports/notes-annexes`)
      return json(notesReport())
    if (pathname === `/tenants/${TENANT}/reports/notes-annexes.csv`)
      return route.fulfill({
        status: 200, contentType: "text/csv; charset=utf-8",
        body: "note;titre;ref;libelle;montant_xof;statut\n1;Dettes garanties par des sûretés réelles;;À compléter par le cabinet;;A_COMPLETER\n3;Immobilisations;NET;Valeur nette à la clôture;220000;CALCULE\n7;Clients, produits à recevoir;;Néant;Néant;NEANT\n",
      })
    if (pathname === `/tenants/${TENANT}/reports/cash-flow`)
      return json(cashReport())
    if (pathname === `/tenants/${TENANT}/reports/cash-flow.csv`)
      return route.fulfill({
        status: 200, contentType: "text/csv; charset=utf-8",
        body: "ref;libelle;montant_xof\nTREO;Trésorerie nette à l'ouverture;500000\nZA;Flux de trésorerie provenant des activités opérationnelles;48000\nZB;Flux de trésorerie provenant des activités d'investissement;-70000\nZC;Flux de trésorerie provenant des activités de financement;75000\nZD;Variation de la trésorerie nette;53000\nTREC;Trésorerie nette à la clôture;553000\n",
      })
    return json({ error: "not found" }, 404)
  })
}

async function assertNoOverflow(page: Page, width: number) {
  const docWidth = await page.evaluate(() => document.documentElement.scrollWidth)
  expect(docWidth).toBeLessThanOrEqual(width)
}

async function downloadCsv(page: Page, filename: string, needle: string) {
  const downloadPromise = page.waitForEvent("download")
  await page.getByRole("button", { name: "Exporter en CSV" }).click()
  const download = await downloadPromise
  expect(download.suggestedFilename()).toBe(filename)
  const file = await download.path()
  expect(file).toBeTruthy()
  const body = readFileSync(file as string, "utf8")
  expect(body).toContain(needle)
}

test("Notes annexes 1440 px : ordre, Néant, CSV, capture", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 1000 })
  await mockApi(page)
  await page.goto(`${FRONTEND}/etats/notes-annexes`)
  await expect(page.getByRole("heading", { name: "Notes annexes" })).toBeVisible()
  await expect(page.locator("[data-note]")).toHaveCount(36)
  await expect(page.getByText("Néant").first()).toBeVisible()
  await expect(page.getByText(/À compléter par le cabinet/).first()).toBeVisible()
  await expect(page.getByText(/220\s000/)).toBeVisible()
  await expect(
    page.getByText(/structure à valider par l'expert-comptable/i).first(),
  ).toBeVisible()
  await downloadCsv(page, "notes-annexes.csv", ";Néant;NEANT")
  await assertNoOverflow(page, 1440)
  await page.screenshot({
    path: path.resolve(import.meta.dirname, "../../docs/etats/notes-annexes-1440.png"),
    fullPage: true,
  })
})

test("Notes annexes mobile 390 px : lisible, capture", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 })
  await mockApi(page)
  await page.goto(`${FRONTEND}/etats/notes-annexes`)
  await expect(page.getByRole("heading", { name: "Notes annexes" })).toBeVisible()
  await expect(page.locator("[data-note]")).toHaveCount(36)
  await assertNoOverflow(page, 390)
  await page.screenshot({
    path: path.resolve(import.meta.dirname, "../../docs/etats/notes-annexes-390.png"),
    fullPage: true,
  })
})

test("Flux de trésorerie 1440 px : blocs, CSV, capture", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 1000 })
  await mockApi(page)
  await page.goto(`${FRONTEND}/etats/flux-de-tresorerie`)
  await expect(page.getByRole("heading", { name: "Flux de trésorerie" })).toBeVisible()
  await expect(page.getByText(/activités opérationnelles/)).toBeVisible()
  await expect(page.getByText(/activités d'investissement/)).toBeVisible()
  await expect(page.getByText(/activités de financement/)).toBeVisible()
  await expect(page.getByText(/553\s000/).first()).toBeVisible()
  await expect(
    page.getByText(/structure à valider par l'expert-comptable/i).first(),
  ).toBeVisible()
  await downloadCsv(page, "flux-de-tresorerie.csv", "TREC;")
  await assertNoOverflow(page, 1440)
  await page.screenshot({
    path: path.resolve(import.meta.dirname, "../../docs/etats/flux-de-tresorerie-1440.png"),
    fullPage: true,
  })
})

test("Flux de trésorerie mobile 390 px : lisible, capture", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 })
  await mockApi(page)
  await page.goto(`${FRONTEND}/etats/flux-de-tresorerie`)
  await expect(page.getByRole("heading", { name: "Flux de trésorerie" })).toBeVisible()
  await expect(page.getByText(/activités opérationnelles/)).toBeVisible()
  await assertNoOverflow(page, 390)
  await page.screenshot({
    path: path.resolve(import.meta.dirname, "../../docs/etats/flux-de-tresorerie-390.png"),
    fullPage: true,
  })
})
