// Navigateur #214 : bilan + clôture annuelle sur dossier fictif
// (API mockée au contrat #214, interface réelle Vite dev) :
// équilibre, actif/passif, CJ/CJ1, CSV, aperçu de clôture,
// acquittement, génération, comptabilisation, captures
// 1440 + 390 dans docs/etats/ et docs/exercice/, aucun
// débordement horizontal à 390 px. Rejeu :
// npx playwright test tests/balance-sheet-214.spec.ts
import { spawn, type ChildProcess } from "node:child_process"
import { mkdirSync } from "node:fs"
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
  for (const dir of ["etats", "exercice"]) {
    mkdirSync(path.resolve(import.meta.dirname, `../../docs/${dir}`), {
      recursive: true,
    })
  }
})

test.afterAll(() => {
  if (vite?.pid) process.kill(-vite.pid, "SIGTERM")
})

const REFS: Array<[string, string, string, string]> = [["AE", "Frais de développement et de prospection", "LINE", "ACTIF"], ["AF", "Brevets, licences, logiciels et droits similaires", "LINE", "ACTIF"], ["AG", "Fonds commercial et droit au bail", "LINE", "ACTIF"], ["AH", "Autres immobilisations incorporelles", "LINE", "ACTIF"], ["AD", "IMMOBILISATIONS INCORPORELLES", "SUBTOTAL", "ACTIF"], ["AJ", "Terrains", "LINE", "ACTIF"], ["AK", "Bâtiments", "LINE", "ACTIF"], ["AL", "Aménagements, agencements et installations", "LINE", "ACTIF"], ["AM", "Matériel, mobilier et actifs biologiques", "LINE", "ACTIF"], ["AN", "Matériel de transport", "LINE", "ACTIF"], ["AI", "IMMOBILISATIONS CORPORELLES", "SUBTOTAL", "ACTIF"], ["AP", "AVANCES ET ACOMPTES VERSÉS SUR IMMOBILISATIONS", "LINE", "ACTIF"], ["AR", "Titres de participation", "LINE", "ACTIF"], ["AS", "Autres immobilisations financières", "LINE", "ACTIF"], ["AQ", "IMMOBILISATIONS FINANCIÈRES", "SUBTOTAL", "ACTIF"], ["AZ", "TOTAL ACTIF IMMOBILISÉ", "SUBTOTAL", "ACTIF"], ["BA", "ACTIF CIRCULANT HAO", "LINE", "ACTIF"], ["BB", "STOCKS ET ENCOURS", "LINE", "ACTIF"], ["BH", "Fournisseurs, avances versées", "LINE", "ACTIF"], ["BI", "Clients", "LINE", "ACTIF"], ["BJ", "Autres créances", "LINE", "ACTIF"], ["BG", "CRÉANCES ET EMPLOIS ASSIMILÉS", "SUBTOTAL", "ACTIF"], ["BK", "TOTAL ACTIF CIRCULANT", "SUBTOTAL", "ACTIF"], ["BQ", "Titres de placement", "LINE", "ACTIF"], ["BR", "Valeurs à encaisser", "LINE", "ACTIF"], ["BS", "Banques, chèques postaux, caisse et assimilés", "LINE", "ACTIF"], ["BT", "TOTAL TRÉSORERIE-ACTIF", "SUBTOTAL", "ACTIF"], ["BU", "Écart de conversion (actif)", "LINE", "ACTIF"], ["BZ", "TOTAL GÉNÉRAL", "SUBTOTAL", "ACTIF"], ["CA", "Capital", "LINE", "PASSIF"], ["CB", "Apporteurs, capital non appelé (−)", "LINE", "PASSIF"], ["CD", "Primes liées au capital social", "LINE", "PASSIF"], ["CE", "Écarts de réévaluation", "LINE", "PASSIF"], ["CF", "Réserves indisponibles", "LINE", "PASSIF"], ["CG", "Réserves libres", "LINE", "PASSIF"], ["CH", "Report à nouveau (+ ou −)", "LINE", "PASSIF"], ["CJ", "Résultat net de l'exercice", "LINE", "PASSIF"], ["CJ1", "Résultat de l'exercice précédent en attente d'affectation", "LINE", "PASSIF"], ["CL", "Subventions d'investissement", "LINE", "PASSIF"], ["CM", "Provisions réglementées", "LINE", "PASSIF"], ["CP", "TOTAL CAPITAUX PROPRES ET RESSOURCES ASSIMILÉES", "SUBTOTAL", "PASSIF"], ["DA", "Emprunts et dettes financières diverses", "LINE", "PASSIF"], ["DB", "Dettes de location-acquisition", "LINE", "PASSIF"], ["DC", "Provisions pour risques et charges", "LINE", "PASSIF"], ["DD", "TOTAL DETTES FINANCIÈRES ET RESSOURCES ASSIMILÉES", "SUBTOTAL", "PASSIF"], ["DF", "TOTAL RESSOURCES STABLES", "SUBTOTAL", "PASSIF"], ["DH", "Dettes circulantes HAO", "LINE", "PASSIF"], ["DI", "Clients, avances reçues", "LINE", "PASSIF"], ["DJ", "Fournisseurs d'exploitation", "LINE", "PASSIF"], ["DK", "Dettes fiscales et sociales", "LINE", "PASSIF"], ["DM", "Autres dettes", "LINE", "PASSIF"], ["DN", "Provisions pour risques à court terme", "LINE", "PASSIF"], ["DP", "TOTAL PASSIF CIRCULANT", "SUBTOTAL", "PASSIF"], ["DQ", "Banques, crédits d'escompte", "LINE", "PASSIF"], ["DR", "Banques, établissements financiers et crédits de trésorerie", "LINE", "PASSIF"], ["DT", "TOTAL TRÉSORERIE-PASSIF", "SUBTOTAL", "PASSIF"], ["DV", "Écart de conversion (passif)", "LINE", "PASSIF"], ["DZ", "TOTAL GÉNÉRAL", "SUBTOTAL", "PASSIF"]]
const AMOUNTS: Record<string, [string, string, string]> = {
  AM: ["200000", "50000", "150000"], AI: ["200000", "50000", "150000"],
  AZ: ["200000", "50000", "150000"], BI: ["118000", "0", "118000"],
  BG: ["118000", "0", "118000"], BK: ["118000", "0", "118000"],
  BS: ["300000", "0", "300000"], BT: ["300000", "0", "300000"],
  BZ: ["618000", "50000", "568000"], CA: ["0", "0", "500000"],
  CJ: ["0", "0", "10000"], CP: ["0", "0", "510000"],
  DJ: ["0", "0", "40000"], DK: ["0", "0", "18000"],
  DP: ["0", "0", "58000"], DZ: ["0", "0", "568000"],
}
function sideLines(side: string) {
  return REFS.filter(([, , , lineSide]) => lineSide === side).map(
    ([ref, label, kind]) => ({
      ref, label, kind,
      gross_xof: side === "ACTIF" ? (AMOUNTS[ref]?.[0] ?? "0") : null,
      depreciation_xof: side === "ACTIF" ? (AMOUNTS[ref]?.[1] ?? "0") : null,
      net_xof: AMOUNTS[ref]?.[2] ?? "0",
      net_n1_xof: null, accounts: [], note: null,
    }),
  )
}
const FY_2026 = {
  id: "fy-2026", label: "Exercice 2026", start_date: "2026-01-01",
  end_date: "2026-12-31", status: "CLOSED", opening_present: true,
  opening_entry: null, closed_at: "now", closed_by: "admin",
  closed_note: null, reopened_at: null, reopened_by: null,
  reopen_note: null, created_at: "now",
}
const FY_2027 = {
  ...FY_2026, id: "fy-2027", label: "Exercice 2027",
  start_date: "2027-01-01", end_date: "2027-12-31", status: "OPEN",
  opening_present: false, closed_at: null, closed_by: null,
}
let drafted = false
let posted = false
async function mockApi(page: Page) {
  drafted = false
  posted = false
  await page.addInitScript((api) => {
    localStorage.setItem(
      "ohada.apiConfig",
      JSON.stringify({ token: "ohada_test", baseUrl: api }),
    )
  }, API)
  await page.route(`${API}/**`, async (route) => {
    const url = new URL(route.request().url())
    const pathname = url.pathname
    const method = route.request().method()
    const json = (body: unknown, status = 200) =>
      route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) })
    if (pathname === "/me")
      return json({ tenant_id: TENANT, actor: "admin", scopes: ["admin"] })
    if (pathname === `/tenants/${TENANT}/settings`)
      return json({
        tenant_id: TENANT, country_code: "TG", country_pack_id: "tg-2026-v2-2",
        accounting_regime: "NORMAL", country_pack_effective_from: "2026-01-01",
        expert_confirmation_status: "CONFIRMED",
        hitl_amount_threshold_xof: "1000000",
        hitl_confidence_threshold_bp: 8500, reconciliation_date_window_days: 3,
      })
    if (pathname === `/tenants/${TENANT}/fiscal-years`)
      return json({ tenant_id: TENANT, fiscal_years: [FY_2026, FY_2027], open_fiscal_year: FY_2027 })
    if (pathname.endsWith("/controls"))
      return json({ tenant_id: TENANT, fiscal_year: FY_2027, controls: [] })
    if (pathname === `/tenants/${TENANT}/reports/balance-sheet`)
      return json({
        tenant_id: TENANT, as_of: "2026-12-31", fiscal_year: FY_2026,
        comparative: null,
        actif: { lines: sideLines("ACTIF") },
        passif: { lines: sideLines("PASSIF") },
        result: { net_xof: "10000", profit_account: "131", loss_account: "139" },
        unmapped: {
          actif: { amount_xof: "0", accounts: [] },
          passif: { amount_xof: "0", accounts: [] },
        },
        totals: { actif_xof: "568000", passif_xof: "568000", gap_xof: "0", balanced: true },
        controls: [{
          code: "MODEL_NOT_VERIFIED", severity: "info", count: 1,
          amount_xof: null, accounts: [], refs: [], target_screen: null,
          message: "Correspondance postes/comptes non vérifiée par un expert-comptable.",
        }],
        disclaimer: "Bilan calculé — structure à valider par l'expert-comptable.",
        model: {
          framework: "SYSCOHADA révisé (AUDCIF 2017), système normal",
          source: "Journal officiel de l'OHADA", verified: false,
          validation: "expert-comptable",
        },
      })
    if (pathname === `/tenants/${TENANT}/reports/balance-sheet.csv`)
      return route.fulfill({
        status: 200, contentType: "text/csv; charset=utf-8",
        body: "ref;libelle;brut_xof;amortissements_xof;net_xof;net_n1_xof\nACTIF;;;;;\nBZ;TOTAL GÉNÉRAL;618000;50000;568000;\nPASSIF;;;;;\nDZ;TOTAL GÉNÉRAL;;;568000;\n",
      })
    if (pathname.endsWith("/closing") && method === "GET")
      return json({
        tenant_id: TENANT, source_fiscal_year: FY_2026, target_fiscal_year: FY_2027,
        result: { net_xof: "10000", profit_account: "131", loss_account: "139" },
        lines: [
          { account_code: "241", label: "Matériel et outillage", debit_xof: "200000", credit_xof: "0", source: "BALANCE" },
          { account_code: "411", label: "Clients", debit_xof: "118000", credit_xof: "0", source: "BALANCE" },
          { account_code: "521", label: "Banques locales", debit_xof: "300000", credit_xof: "0", source: "BALANCE" },
          { account_code: "2811", label: "Amortissements du matériel", debit_xof: "0", credit_xof: "50000", source: "BALANCE" },
          { account_code: "101", label: "Capital social", debit_xof: "0", credit_xof: "500000", source: "BALANCE" },
          { account_code: "131", label: "Résultat net : bénéfice", debit_xof: "0", credit_xof: "10000", source: "RESULT" },
          { account_code: "401", label: "Fournisseurs", debit_xof: "0", credit_xof: "40000", source: "BALANCE" },
          { account_code: "443", label: "TVA facturée", debit_xof: "0", credit_xof: "18000", source: "BALANCE" },
        ],
        excluded: [{ account_code: "701", amount_xof: "-100000", reason: "compte de gestion" }],
        total_debit_xof: "618000", total_credit_xof: "618000", balanced: true,
        existing_opening_entry: drafted
          ? { id: "entry-1", status: posted ? "POSTED" : "DRAFT" }
          : null,
        controls: [{
          code: "model_not_verified", severity: "warning", count: 1,
          amount_xof: null, accounts: [], refs: [], target_screen: null,
          message: "Correspondance non vérifiée par un expert-comptable.",
        }],
        warnings: ["model_not_verified"], can_draft: !drafted,
      })
    if (pathname.endsWith("/closing/draft")) {
      drafted = true
      return json({ entry_id: "entry-1", status: "DRAFT" }, 201)
    }
    if (pathname.endsWith("/opening/post")) {
      posted = true
      return json({ entry_id: "entry-1", status: "POSTED" })
    }
    if (pathname.endsWith("/package"))
      return json({
        tenant_id: TENANT, tenant_name: "Dossier fictif", country_code: "TG", accounting_regime: "NORMAL",
        fiscal_year: { id: FY_2027.id, label: "Exercice 2027", start_date: "2027-01-01", end_date: "2027-12-31", status: "OPEN", closed_at: null, closed_by: null },
        period: { from: "2027-01-01", to: "2027-12-31" },
        pack: { pack_id: "tg-2026-v2-2", pack_version: "2.2.0", content_hash: "a".repeat(64) },
        thresholds: { hitl_amount_threshold_xof: "1000000", hitl_confidence_threshold_bp: 8500, reconciliation_date_window_days: 3 },
        actor: { actor_id: "settings-a", authentication_type: "bearer", scopes: ["read"] },
        generated_at: "2027-12-31T10:00:00Z",
        documents: [["balance_sheet","Bilan","documents/bilan.csv"],["income_statement","Compte de résultat","documents/compte-de-resultat.csv"],["notes_annexes","Notes annexes","documents/notes-annexes.csv"],["cash_flow","Tableau des flux de trésorerie","documents/flux-de-tresorerie.csv"],["trial_balance","Balance générale","documents/balance-generale.csv"],["vat","État TVA","documents/etat-tva.csv"],["withholdings","Récapitulatif des retenues","documents/retenues.csv"]].map(([kind,label,filename],i)=>({kind,label,filename,media_type:"text/csv; charset=utf-8",sha256:String(i).repeat(64),byte_size:100+i})),
        documents_sha256: "a".repeat(64), controls: [],
        warnings: [{ code: "FISCAL_YEAR_OPEN", message: "Liasse produite sur un exercice ouvert : les chiffres peuvent encore bouger." }],
        disclaimer: "Structure à valider par l'expert-comptable.",
      })
    return json({ error: "not found" }, 404)
  })
}

async function assertNoOverflow(page: Page, width: number) {
  const docWidth = await page.evaluate(() => document.documentElement.scrollWidth)
  expect(docWidth).toBeLessThanOrEqual(width)
}

test("Bilan 1440 px : équilibre, actif/passif, CSV, capture", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 1000 })
  await mockApi(page)
  await page.goto(`${FRONTEND}/etats/bilan`)
  await expect(page.getByRole("heading", { name: "Bilan" })).toBeVisible()
  await expect(page.getByText(/Bilan équilibré/)).toBeVisible()
  await expect(page.getByRole("table")).toHaveCount(2)
  await expect(page.getByText(/Résultat net de l'exercice/)).toBeVisible()
  await expect(page.getByText(/en attente d'affectation/).first()).toBeVisible()
  const downloadPromise = page.waitForEvent("download")
  await page.getByRole("button", { name: "Exporter en CSV" }).click()
  const download = await downloadPromise
  expect(download.suggestedFilename()).toBe("bilan.csv")
  await assertNoOverflow(page, 1440)
  await page.screenshot({
    path: path.resolve(import.meta.dirname, "../../docs/etats/bilan-1440.png"),
    fullPage: true,
  })
})

test("Bilan mobile 390 px : lisible, capture", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 })
  await mockApi(page)
  await page.goto(`${FRONTEND}/etats/bilan`)
  await expect(page.getByRole("heading", { name: "Bilan" })).toBeVisible()
  await expect(page.getByText(/Bilan équilibré/)).toBeVisible()
  await assertNoOverflow(page, 390)
  await page.screenshot({
    path: path.resolve(import.meta.dirname, "../../docs/etats/bilan-390.png"),
    fullPage: true,
  })
})

test("Clôture annuelle : aperçu, génération, comptabilisation, captures", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 1000 })
  await mockApi(page)
  await page.goto(`${FRONTEND}/exercice`)
  await expect(page.getByText(/Clôture annuelle/)).toBeVisible()
  await expect(page.getByText(/Résultat de l'exercice/)).toBeVisible()
  const generate = page.getByRole("button", { name: /Générer l'à-nouveaux N\+1/ })
  await expect(generate).toBeDisabled()
  await page.getByRole("checkbox", { name: /Correspondance non vérifiée/ }).check()
  await expect(generate).toBeEnabled()
  await generate.click()
  await expect(page.getByRole("button", { name: /Comptabiliser l'à-nouveaux N\+1/ })).toBeVisible()
  await page.getByRole("button", { name: /Comptabiliser l'à-nouveaux N\+1/ }).click()
  await expect(page.getByText(/À-nouveau N\+1 existant : entry-1 \(POSTED\)/)).toBeVisible()
  await assertNoOverflow(page, 1440)
  await page.screenshot({
    path: path.resolve(import.meta.dirname, "../../docs/exercice/cloture-annuelle-1440.png"),
    fullPage: true,
  })
  await page.setViewportSize({ width: 390, height: 844 })
  await assertNoOverflow(page, 390)
  await page.screenshot({
    path: path.resolve(import.meta.dirname, "../../docs/exercice/cloture-annuelle-390.png"),
    fullPage: true,
  })
})
