// Navigateur #213 : compte de résultat sur dossier fictif (API
// mockée au contrat #213, interface réelle Vite dev) : choix de
// l'exercice, lecture du tableau 42 postes N/N-1, contrôles,
// mention expert, téléchargement du CSV serveur, captures
// desktop 1440 + mobile 390 dans docs/etats/, aucun débordement
// horizontal à 390 px. Rejeu :
// npx playwright test tests/income-statement-213.spec.ts
import { spawn, type ChildProcess } from "node:child_process"
import { mkdirSync } from "node:fs"
import { createServer } from "node:net"
import path from "node:path"
import { expect, test, type Page } from "@playwright/test"

const API = "http://127.0.0.1:3000"
const TENANT = "tenant-b"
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

const LINES = [
  { ref: "TA", label: "Ventes de marchandises", kind: "LINE", printed_sign: "+", net_xof: "-5000", net_n1_xof: "0", accounts: [], note: null },
  { ref: "RA", label: "Achats de marchandises", kind: "LINE", printed_sign: "-", net_xof: "0", net_n1_xof: "0", accounts: [], note: null },
  { ref: "RB", label: "Variation de stocks de marchandises", kind: "LINE", printed_sign: "+/-", net_xof: "0", net_n1_xof: "0", accounts: [], note: null },
  { ref: "XA", label: "MARGE COMMERCIALE", kind: "SUBTOTAL", printed_sign: "+/-", net_xof: "0", net_n1_xof: "0", accounts: [], note: null },
  { ref: "TB", label: "Ventes de produits fabriqués", kind: "LINE", printed_sign: "+", net_xof: "100000", net_n1_xof: "80000", accounts: [], note: null },
  { ref: "TC", label: "Travaux, services vendus", kind: "LINE", printed_sign: "+", net_xof: "0", net_n1_xof: "0", accounts: [], note: null },
  { ref: "TD", label: "Produits accessoires", kind: "LINE", printed_sign: "+", net_xof: "0", net_n1_xof: "0", accounts: [], note: null },
  { ref: "XB", label: "CHIFFRE D'AFFAIRES", kind: "SUBTOTAL", printed_sign: "+/-", net_xof: "95000", net_n1_xof: "80000", accounts: [], note: null },
  { ref: "TE", label: "Production stockée (ou déstockage)", kind: "LINE", printed_sign: "+/-", net_xof: "0", net_n1_xof: "0", accounts: [], note: null },
  { ref: "TF", label: "Production immobilisée", kind: "LINE", printed_sign: "+", net_xof: "0", net_n1_xof: "0", accounts: [], note: null },
  { ref: "TG", label: "Subventions d'exploitation", kind: "LINE", printed_sign: "+", net_xof: "0", net_n1_xof: "0", accounts: [], note: null },
  { ref: "TH", label: "Autres produits", kind: "LINE", printed_sign: "+", net_xof: "0", net_n1_xof: "0", accounts: [], note: null },
  { ref: "TI", label: "Transferts de charges d'exploitation", kind: "LINE", printed_sign: "+", net_xof: "0", net_n1_xof: "0", accounts: [], note: null },
  { ref: "RC", label: "Achats de matières premières et fournitures liées", kind: "LINE", printed_sign: "-", net_xof: "0", net_n1_xof: "0", accounts: [], note: null },
  { ref: "RD", label: "Variation de stocks de matières premières et fournitures liées", kind: "LINE", printed_sign: "+/-", net_xof: "0", net_n1_xof: "0", accounts: [], note: null },
  { ref: "RE", label: "Autres achats", kind: "LINE", printed_sign: "-", net_xof: "-40000", net_n1_xof: "-30000", accounts: [], note: null },
  { ref: "RF", label: "Variation de stocks d'autres approvisionnements", kind: "LINE", printed_sign: "+/-", net_xof: "0", net_n1_xof: "0", accounts: [], note: null },
  { ref: "RG", label: "Transports", kind: "LINE", printed_sign: "-", net_xof: "0", net_n1_xof: "0", accounts: [], note: null },
  { ref: "RH", label: "Services extérieurs", kind: "LINE", printed_sign: "-", net_xof: "-100", net_n1_xof: "0", accounts: [], note: null },
  { ref: "RI", label: "Impôts et taxes", kind: "LINE", printed_sign: "-", net_xof: "0", net_n1_xof: "0", accounts: [], note: null },
  { ref: "RJ", label: "Autres charges", kind: "LINE", printed_sign: "-", net_xof: "0", net_n1_xof: "0", accounts: [], note: null },
  { ref: "XC", label: "VALEUR AJOUTÉE", kind: "SUBTOTAL", printed_sign: "+/-", net_xof: "54900", net_n1_xof: "50000", accounts: [], note: null },
  { ref: "RK", label: "Charges de personnel", kind: "LINE", printed_sign: "-", net_xof: "0", net_n1_xof: "0", accounts: [], note: null },
  { ref: "XD", label: "EXCÉDENT BRUT D'EXPLOITATION", kind: "SUBTOTAL", printed_sign: "+/-", net_xof: "54900", net_n1_xof: "50000", accounts: [], note: null },
  { ref: "TJ", label: "Reprises d'amortissements, de provisions et dépréciations", kind: "LINE", printed_sign: "+", net_xof: "0", net_n1_xof: "0", accounts: [], note: null },
  { ref: "RL", label: "Dotations aux amortissements, aux provisions et dépréciations", kind: "LINE", printed_sign: "-", net_xof: "0", net_n1_xof: "0", accounts: [], note: null },
  { ref: "XE", label: "RÉSULTAT D'EXPLOITATION", kind: "SUBTOTAL", printed_sign: "+/-", net_xof: "54900", net_n1_xof: "50000", accounts: [], note: null },
  { ref: "TK", label: "Revenus financiers et assimilés", kind: "LINE", printed_sign: "+", net_xof: "0", net_n1_xof: "0", accounts: [], note: null },
  { ref: "TL", label: "Reprises de provisions et dépréciations financières", kind: "LINE", printed_sign: "+", net_xof: "0", net_n1_xof: "0", accounts: [], note: null },
  { ref: "TM", label: "Transferts de charges financières", kind: "LINE", printed_sign: "+", net_xof: "0", net_n1_xof: "0", accounts: [], note: null },
  { ref: "RM", label: "Frais financiers et charges assimilées", kind: "LINE", printed_sign: "-", net_xof: "0", net_n1_xof: "0", accounts: [], note: null },
  { ref: "RN", label: "Dotations aux provisions et aux dépréciations financières", kind: "LINE", printed_sign: "-", net_xof: "0", net_n1_xof: "0", accounts: [], note: null },
  { ref: "XF", label: "RÉSULTAT FINANCIER", kind: "SUBTOTAL", printed_sign: "+/-", net_xof: "0", net_n1_xof: "0", accounts: [], note: null },
  { ref: "XG", label: "RÉSULTAT DES ACTIVITÉS ORDINAIRES", kind: "SUBTOTAL", printed_sign: "+/-", net_xof: "54900", net_n1_xof: "50000", accounts: [], note: null },
  { ref: "TN", label: "Produits des cessions d'immobilisations", kind: "LINE", printed_sign: "+", net_xof: "0", net_n1_xof: "0", accounts: [], note: null },
  { ref: "TO", label: "Autres produits HAO", kind: "LINE", printed_sign: "+", net_xof: "0", net_n1_xof: "0", accounts: [], note: null },
  { ref: "RO", label: "Valeurs comptables des cessions d'immobilisations", kind: "LINE", printed_sign: "-", net_xof: "0", net_n1_xof: "0", accounts: [], note: null },
  { ref: "RP", label: "Autres charges HAO", kind: "LINE", printed_sign: "-", net_xof: "0", net_n1_xof: "0", accounts: [], note: null },
  { ref: "XH", label: "RÉSULTAT HORS ACTIVITÉS ORDINAIRES", kind: "SUBTOTAL", printed_sign: "+/-", net_xof: "0", net_n1_xof: "0", accounts: [], note: null },
  { ref: "RQ", label: "Participation des travailleurs", kind: "LINE", printed_sign: "-", net_xof: "0", net_n1_xof: "0", accounts: [], note: null },
  { ref: "RS", label: "Impôts sur le résultat", kind: "LINE", printed_sign: "-", net_xof: "0", net_n1_xof: "0", accounts: [], note: null },
  { ref: "XI", label: "RÉSULTAT NET", kind: "SUBTOTAL", printed_sign: "+/-", net_xof: "54900", net_n1_xof: "50000", accounts: [], note: null },
]

const FISCAL_YEAR_2026 = {
  id: "fy-2026", label: "Exercice 2026", start_date: "2026-01-01",
  end_date: "2026-12-31", status: "OPEN", opening_present: false,
  opening_entry: null, closed_at: null, closed_by: null, closed_note: null,
  reopened_at: null, reopened_by: null, reopen_note: null, created_at: "now",
}
const FISCAL_YEAR_2025 = {
  ...FISCAL_YEAR_2026, id: "fy-2025", label: "Exercice 2025",
  start_date: "2025-01-01", end_date: "2025-12-31", status: "CLOSED",
}

function report(fiscalYearId: string) {
  const current = fiscalYearId === "fy-2025" ? FISCAL_YEAR_2025 : FISCAL_YEAR_2026
  return {
    tenant_id: TENANT,
    mode: "fiscal_year",
    period: { from: current.start_date, to: current.end_date },
    fiscal_year: current,
    comparative: fiscalYearId === "fy-2025" ? null : {
      period: { from: "2025-01-01", to: "2025-12-31" },
      fiscal_year: FISCAL_YEAR_2025,
      mode: "fiscal_year",
    },
    lines: LINES.map((line) => fiscalYearId === "fy-2025"
      ? { ...line, net_xof: line.net_n1_xof, net_n1_xof: null }
      : line),
    unassigned: { amount_xof: "0", accounts: [] },
    unassigned_n1: { amount_xof: "0", accounts: [] },
    controls: [
      {
        code: "LINES_WITHOUT_POSTABLE_ACCOUNT", severity: "info", count: 3,
        amount_xof: null, accounts: [], refs: ["RD", "RF", "TM"],
        target_screen: null,
        message: "Postes qu'aucun compte postable du plan ne couvre aujourd'hui : RD, RF, TM. Une ligne à zéro peut donc signifier « compte absent du plan », pas « aucun mouvement ».",
      },
      {
        code: "OPENING_RESULT_ACCOUNTS", severity: "warning", count: 1,
        amount_xof: "20000", accounts: ["701"], refs: [],
        target_screen: "/exercice",
        message: "Les à-nouveaux portent des comptes de résultat : 701. Ils sont exclus des mouvements de l'état.",
      },
    ],
    disclaimer: "État calculé à partir des écritures comptabilisées — structure à valider par l'expert-comptable (correspondance postes/comptes non vérifiée).",
    model: {
      framework: "SYSCOHADA révisé (AUDCIF 2017), système normal",
      source: "Tableau de correspondance du Journal officiel de l'OHADA",
      verified: false, validation: "expert-comptable",
    },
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
    const url = new URL(route.request().url())
    const pathname = url.pathname
    const json = (body: unknown, status = 200) =>
      route.fulfill({
        status,
        contentType: "application/json",
        body: JSON.stringify(body),
      })
    if (pathname === "/me")
      return json({ tenant_id: TENANT, actor: "admin", scopes: ["read"] })
    if (pathname === `/tenants/${TENANT}/settings`)
      return json({
        tenant_id: TENANT, country_code: "TG",
        country_pack_id: "tg-2026-v2-2", accounting_regime: "NORMAL",
        country_pack_effective_from: "2026-01-01",
        expert_confirmation_status: "CONFIRMED",
        hitl_amount_threshold_xof: "1000000",
        hitl_confidence_threshold_bp: 8500,
        reconciliation_date_window_days: 3,
      })
    if (pathname === `/tenants/${TENANT}/fiscal-years`)
      return json({
        tenant_id: TENANT,
        fiscal_years: [FISCAL_YEAR_2025, FISCAL_YEAR_2026],
        open_fiscal_year: FISCAL_YEAR_2026,
      })
    if (pathname === `/tenants/${TENANT}/reports/income-statement`)
      return json(report(url.searchParams.get("fiscal_year_id") ?? "fy-2026"))
    if (pathname === `/tenants/${TENANT}/reports/income-statement.csv`) {
      const rows = LINES.map(
        (line) => `${line.ref};${line.label};${line.net_xof};${line.net_n1_xof}`,
      )
      return route.fulfill({
        status: 200,
        contentType: "text/csv; charset=utf-8",
        body: ["ref;libelle;net_xof;net_n1_xof", ...rows].join("\n") + "\n",
      })
    }
    return json({ error: "not found" }, 404)
  })
}

async function assertNoOverflow(page: Page, width: number) {
  const docWidth = await page.evaluate(
    () => document.documentElement.scrollWidth,
  )
  expect(docWidth).toBeLessThanOrEqual(width)
  const tableScroll = await page.evaluate(() => {
    const table = document.querySelector("table")
    const wrapper = table?.parentElement
    return wrapper
      ? { scrollWidth: wrapper.scrollWidth, clientWidth: wrapper.clientWidth }
      : null
  })
  expect(tableScroll).not.toBeNull()
  expect(tableScroll!.scrollWidth).toBeLessThanOrEqual(tableScroll!.clientWidth + 1)
}

test("Compte de résultat 1440 px : exercice, tableau, CSV, capture", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 1000 })
  await mockApi(page)
  await page.goto(`${FRONTEND}/etats/compte-de-resultat`)
  await expect(page.getByRole("heading", { name: "Compte de résultat" })).toBeVisible()
  await expect(page.getByText(/Structure à valider par l'expert-comptable/)).toBeVisible()
  const table = page.getByRole("table")
  await expect(table.getByText("RÉSULTAT NET")).toBeVisible()
  await expect(table.getByText("MARGE COMMERCIALE")).toBeVisible()
  await expect(table.locator("tbody tr")).toHaveCount(42)
  await expect(page.getByText(/RD, RF, TM/)).toBeVisible()
  // Exercice ouvert par défaut, puis choix de l'exercice précédent.
  const selector = page.getByLabel("Exercice")
  await expect(selector).toHaveValue("fy-2026")
  await selector.selectOption("fy-2025")
  await expect(page.getByText(/Aucun exercice précédent déclaré/)).toBeVisible()
  await selector.selectOption("fy-2026")
  await expect(table.getByText(/N-1 — Exercice 2025/)).toBeVisible()
  // Téléchargement du CSV serveur, mêmes chiffres.
  const downloadPromise = page.waitForEvent("download")
  await page.getByRole("button", { name: "Exporter en CSV" }).click()
  const download = await downloadPromise
  expect(download.suggestedFilename()).toBe("compte-de-resultat.csv")
  const stream = await download.createReadStream()
  const chunks: Buffer[] = []
  for await (const chunk of stream) chunks.push(chunk as Buffer)
  const csv = Buffer.concat(chunks).toString("utf-8")
  expect(csv.split("\n")[0]).toBe("ref;libelle;net_xof;net_n1_xof")
  expect(csv).toContain("XI;RÉSULTAT NET;54900;50000")
  await assertNoOverflow(page, 1440)
  await page.screenshot({
    path: path.resolve(import.meta.dirname, "../../docs/etats/compte-de-resultat-1440.png"),
    fullPage: true,
  })
})

test("Compte de résultat mobile 390 px : tableau lisible, capture", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 })
  await mockApi(page)
  await page.goto(`${FRONTEND}/etats/compte-de-resultat`)
  await expect(page.getByRole("heading", { name: "Compte de résultat" })).toBeVisible()
  await expect(page.getByRole("table").getByText("RÉSULTAT NET")).toBeVisible()
  await assertNoOverflow(page, 390)
  await page.screenshot({
    path: path.resolve(import.meta.dirname, "../../docs/etats/compte-de-resultat-390.png"),
    fullPage: true,
  })
})
