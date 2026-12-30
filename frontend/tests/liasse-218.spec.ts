// Navigateur #218 : bloc Liasse, téléchargement zip, captures
// 1440/390, aucun débordement. API mockée au contrat manifeste.
import { spawn, type ChildProcess } from "node:child_process"
import { mkdirSync } from "node:fs"
import { createServer } from "node:net"
import path from "node:path"
import { expect, test, type Page } from "@playwright/test"
const API = "http://127.0.0.1:3000"
const TENANT = "tenant-b"
const FY = "fy-2026-fictif"
let vite: ChildProcess
let FRONTEND = ""
async function freePort(): Promise<number> {
  return new Promise((resolve, reject) => {
    const server = createServer()
    server.once("error", reject)
    server.listen(0, "127.0.0.1", () => {
      const address = server.address()
      server.close(() => resolve(typeof address === "object" && address ? address.port : 0))
    })
  })
}
test.beforeAll(async () => {
  const port = await freePort()
  FRONTEND = `http://127.0.0.1:${port}`
  vite = spawn("npx", ["vite", "--host", "127.0.0.1", "--port", String(port), "--strictPort"], {
    cwd: path.resolve(import.meta.dirname, ".."),
    env: { ...process.env, VITE_API_URL: API }, stdio: "ignore", detached: true,
  })
  const deadline = Date.now() + 60_000
  for (;;) {
    try { if ((await fetch(FRONTEND)).ok) break } catch { /* attente */ }
    if (Date.now() > deadline) throw new Error("vite ne répond pas")
    await new Promise((r) => setTimeout(r, 300))
  }
  mkdirSync(path.resolve(import.meta.dirname, "../../docs/exercice"), { recursive: true })
})
test.afterAll(() => { if (vite?.pid) process.kill(-vite.pid, "SIGTERM") })
const hash = "a".repeat(64)
const year = { id: FY, label: "Exercice 2026", start_date: "2026-01-01", end_date: "2026-12-31", status: "OPEN", opening_present: false, opening_entry: null, closed_at: null, closed_by: null, closed_note: null, reopened_at: null, reopened_by: null, reopen_note: null, created_at: "2026-01-01T09:00:00Z" }
const documents = [
  ["balance_sheet", "Bilan", "documents/bilan.csv"],
  ["income_statement", "Compte de résultat", "documents/compte-de-resultat.csv"],
  ["notes_annexes", "Notes annexes", "documents/notes-annexes.csv"],
  ["cash_flow", "Tableau des flux de trésorerie", "documents/flux-de-tresorerie.csv"],
  ["trial_balance", "Balance générale", "documents/balance-generale.csv"],
  ["vat", "État TVA", "documents/etat-tva.csv"],
  ["withholdings", "Récapitulatif des retenues", "documents/retenues.csv"],
].map(([kind, label, filename], index) => ({ kind, label, filename, media_type: "text/csv; charset=utf-8", sha256: String(index).repeat(64), byte_size: 100 + index }))
async function mockApi(page: Page) {
  await page.addInitScript((api) => {
    localStorage.setItem("ohada.apiConfig", JSON.stringify({ token: "ohada_test", baseUrl: api }))
  }, API)
  await page.route(`${API}/**`, async (route) => {
    const pathname = new URL(route.request().url()).pathname
    const json = (body: unknown, status = 200) => route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) })
    if (pathname === "/me") return json({ tenant_id: TENANT, actor: "settings-b", scopes: ["read", "settings", "hitl"] })
    if (pathname.endsWith("/settings")) return json({ tenant_id: TENANT, country_code: "TG", country_pack_id: "tg-2026-v2-2", accounting_regime: "NORMAL", country_pack_effective_from: "2026-01-01", expert_confirmation_status: "CONFIRMED", hitl_amount_threshold_xof: "1000000", hitl_confidence_threshold_bp: 8500, reconciliation_date_window_days: 3 })
    if (pathname.endsWith("/fiscal-years")) return json({ tenant_id: TENANT, fiscal_years: [year], open_fiscal_year: year })
    if (pathname.endsWith("/controls")) return json({ tenant_id: TENANT, fiscal_year: year, can_close: false, controls: [{ code: "OPEN_MONTHS", severity: "BLOCKING", count: 12, screen: "cloture", items: [], requires_acknowledgement: false }] })
    if (pathname.endsWith("/closing")) return json({ tenant_id: TENANT, source_fiscal_year: FY, target_fiscal_year: null, result: { net_xof: "0", profit_account: "131", loss_account: "139" }, lines: [], excluded: [], total_debit_xof: "0", total_credit_xof: "0", balanced: true, existing_opening_entry: null, controls: [], warnings: [], can_draft: false })
    if (pathname.endsWith("/package.zip")) return route.fulfill({ status: 200, contentType: "application/zip", body: "PK fictif" })
    if (pathname.endsWith("/package")) return json({
      tenant_id: TENANT, tenant_name: "Dossier fictif", country_code: "TG", accounting_regime: "NORMAL",
      fiscal_year: { id: FY, label: year.label, start_date: year.start_date, end_date: year.end_date, status: "OPEN", closed_at: null, closed_by: null },
      period: { from: year.start_date, to: year.end_date },
      pack: { pack_id: "tg-2026-v2-2", pack_version: "2.2.0", content_hash: hash },
      thresholds: { hitl_amount_threshold_xof: "1000000", hitl_confidence_threshold_bp: 8500, reconciliation_date_window_days: 3 },
      actor: { actor_id: "settings-b", authentication_type: "bearer", scopes: ["read"] },
      generated_at: "2026-12-31T10:00:00Z", documents, documents_sha256: hash,
      controls: [{ code: "OPEN_MONTHS", severity: "BLOCKING", count: 12 }],
      warnings: [{ code: "FISCAL_YEAR_OPEN", message: "Liasse produite sur un exercice ouvert : les chiffres peuvent encore bouger." }],
      disclaimer: "Structure à valider par l'expert-comptable.",
    })
    return json({ error: "not found" }, 404)
  })
}
for (const width of [1440, 390]) {
  test(`Liasse ${width} px : manifeste, zip, capture`, async ({ page }) => {
    await page.setViewportSize({ width, height: 1000 })
    await mockApi(page)
    await page.goto(`${FRONTEND}/exercice`)
    const block = page.getByLabel("Liasse de fin d'exercice")
    await expect(block.getByText("Bilan", { exact: true })).toBeVisible()
    await expect(block.getByText(/exercice ouvert/)).toBeVisible()
    const downloadPromise = page.waitForEvent("download")
    await block.getByRole("button", { name: "Télécharger la liasse (.zip)" }).click()
    const download = await downloadPromise
    expect(download.suggestedFilename()).toBe("liasse-2026-01-01-2026-12-31.zip")
    const docWidth = await page.evaluate(() => document.documentElement.scrollWidth)
    expect(docWidth).toBeLessThanOrEqual(width)
    await block.scrollIntoViewIfNeeded()
    await page.screenshot({ path: path.resolve(import.meta.dirname, `../../docs/exercice/liasse-${width}.png`) })
  })
}
