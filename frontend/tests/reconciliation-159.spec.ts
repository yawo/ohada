// Navigateur #159 : rapprochement 1440 / 390 / 320 px, filtres et
// sélection, succès d'un rapprochement, 409 avec actualisation,
// ventilation sur écritures POSTED sans altération du relevé,
// comparaison 320 px sans débordement dans chaque cellule,
// tenant TG (aucun repli CI), Copilot visible, aucun débordement,
// captures docs/rapprochement-159/. API mockée au contrat,
// interface réelle (Vite dev), Chromium réel, fixtures fictives.
// Rejeu : npx playwright test tests/reconciliation-159.spec.ts
import { spawn, type ChildProcess } from "node:child_process"
import { createServer } from "node:net"
import path from "node:path"
import { expect, test, type Page } from "@playwright/test"

const API = "http://127.0.0.1:3000"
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
})

test.afterAll(() => {
  if (vite?.pid) process.kill(-vite.pid, "SIGTERM")
})

const line = (patch: Record<string, unknown>) => ({
  id: "l", financial_account_id: "acc-bank", document_id: "doc-1", line_no: 1,
  value_date: "2026-12-23", label: "Ligne fictive", amount_xof: "-1000",
  balance_after_xof: null, counterparty: null, bank_ref: null, is_fee: false,
  match_status: "UNMATCHED", matched_entry_id: null, ...patch,
})

const entryLine = (line_no: number, account_code: string, debit: string, credit: string) => ({
  line_no, account_code, debit, credit, line_role: "PRINCIPAL",
  third_party_id: null, label: null, tax_rule_id: null,
})

const entry = (patch: Record<string, unknown>) => ({
  tenant_id: "t", journal_code: "BQ", entry_date: "2026-12-22",
  description: "Écriture fictive", status: "POSTED", total_xof: "118000",
  created_at: "2026-12-22T10:00:00Z",
  lines: [entryLine(1, "401", "118000", "0"), entryLine(2, "5211", "0", "118000")],
  ...patch,
})

const ENTRIES = [
  entry({ id: "e1", description: "Règlement fournisseur · Coopérative Manguier", total_xof: "999999",
    lines: [entryLine(1, "401", "248500", "0"), entryLine(2, "5211", "0", "248500")] }),
  entry({ id: "e2", description: "Encaissement client · Comptoir du Banco", total_xof: "560000",
    lines: [entryLine(1, "5211", "560000", "0"), entryLine(2, "411", "0", "560000")] }),
  entry({ id: "e-a", description: "Charge atelier A", total_xof: "20000",
    lines: [entryLine(1, "624", "20000", "0"), entryLine(2, "5211", "0", "20000")] }),
  entry({ id: "e-b", description: "Charge atelier B", total_xof: "14750",
    lines: [entryLine(1, "605", "14750", "0"), entryLine(2, "5211", "0", "14750")] }),
]

async function mockApi(page: Page, conflict = false, longAmount = false) {
  const rows = [
    line({ id: "l-sugg", label: "Virement · Coopérative Manguier", amount_xof: longAmount ? "-12345678901" : "-248500", bank_ref: "VIR-0826", match_status: "SUGGESTED" }),
    line({ id: "l-sugg2", value_date: "2026-12-22", label: "Virement reçu · Comptoir du Banco", amount_xof: "560000", bank_ref: "VIR-0818", match_status: "SUGGESTED" }),
    line({ id: "l-unm", value_date: "2026-12-21", label: "Prélèvement · Eau Atelier", amount_xof: "-34750", bank_ref: "PRL-1167" }),
    line({ id: "l-match", value_date: "2026-12-24", label: "Remise de chèques · Marcory", amount_xof: "1245000", bank_ref: "REM-0314", match_status: "MATCHED", matched_entry_id: "e2" }),
    line({ id: "l-ign", value_date: "2026-12-19", label: "Avis de crédit · doublon importé", amount_xof: "72000", bank_ref: "AV-0049", match_status: "IGNORED" }),
  ] as Array<Record<string, unknown>>
  const allocations: Record<string, unknown[]> = {}
  const entries = longAmount
    ? ENTRIES.map((row) => row.id === "e1"
        ? { ...row, total_xof: "12345678901",
            lines: [entryLine(1, "401", "12345678901", "0"), entryLine(2, "5211", "0", "12345678901")] }
        : row)
    : ENTRIES
  await page.addInitScript(() => {
    localStorage.setItem(
      "ohada.apiConfig",
      JSON.stringify({ token: "ohada_test", baseUrl: "http://127.0.0.1:3000" }),
    )
  })
  await page.route(`${API}/**`, async (route) => {
    const url = new URL(route.request().url())
    const pathname = url.pathname
    const json = (body: unknown, status = 200) =>
      route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) })
    if (pathname === "/me")
      return json({ tenant_id: "t", actor: "admin", scopes: ["read", "hitl"] })
    if (pathname === "/tenants/t/settings")
      return json({ country_code: "TG", reconciliation_date_window_days: 3, hitl_confidence_threshold_bp: 8500 })
    if (pathname === "/tenants/t/financial-accounts")
      return json({ financial_accounts: [
        { id: "acc-bank", kind: "BANK", label: "Banque Lagune", mm_operator: null, external_ref: null, ledger_account_code: "5211", journal_code: "BQ", is_active: true, created_at: "2026-12-01T00:00:00Z" },
      ] })
    if (pathname === "/tenants/t/financial-accounts/acc-bank/statement-lines") {
      const q = url.searchParams
      return json({ lines: rows.filter((row) =>
        (!q.get("from") || (row.value_date as string) >= (q.get("from") as string)) &&
        (!q.get("to") || (row.value_date as string) <= (q.get("to") as string)) &&
        (!q.get("match_status") || row.match_status === q.get("match_status"))) })
    }
    if (pathname === "/tenants/t/match-suggestions") {
      const id = url.searchParams.get("statement_line_id")
      const map: Record<string, unknown[]> = {
        "l-sugg": [{ id: "s1", statement_line_id: "l-sugg", candidate_entry_id: "e1", score: 9000, rule_applied: "AMOUNT_DATE", created_at: "2026-12-23T10:00:00Z" }],
        "l-sugg2": [{ id: "s2", statement_line_id: "l-sugg2", candidate_entry_id: "e2", score: 10000, rule_applied: "SAME_REFERENCE", created_at: "2026-12-22T10:00:00Z" }],
      }
      return json({ suggestions: map[id ?? ""] ?? [] })
    }
    if (pathname === "/tenants/t/journal-entries")
      return json({ entries })
    const detail = pathname.match(/^\/tenants\/t\/journal-entries\/(.+)$/)
    if (detail) {
      const found = entries.find((row) => row.id === decodeURIComponent(detail[1] as string))
      return found ? json({ entry: found }) : json({ error: "introuvable" }, 404)
    }
    const action = pathname.match(/^\/tenants\/t\/statement-lines\/(.+)\/(match|ignore|allocations)$/)
    if (action) {
      const id = decodeURIComponent(action[1] as string)
      const kind = action[2] as string
      const row = rows.find((item) => item.id === id)
      if (route.request().method() === "GET")
        return json({ statement_line_id: id, amount_xof: row?.amount_xof ?? "0",
          allocations: allocations[id] ?? [], fees_xof: "0", fee_lines: [], principal_xof: row?.amount_xof ?? "0" })
      if (kind === "match" && conflict)
        return json({ error: "écriture candidate extournée" }, 409)
      const body = route.request().postDataJSON() as Record<string, unknown>
      if (row && kind === "match") { row.match_status = "MATCHED"; row.matched_entry_id = "e1" }
      if (row && kind === "ignore") row.match_status = "IGNORED"
      if (row && kind === "allocations") {
        allocations[id] = (body.allocations as unknown[]) ?? []
        row.match_status = "MATCHED"
      }
      return json({ id, match_status: row?.match_status, matched_entry_id: row?.matched_entry_id ?? null })
    }
    return json({ error: "not found" }, 404)
  })
  return rows
}

async function assertNoOverflow(page: Page, width: number) {
  const report = await page.evaluate(() => ({
    docWidth: document.documentElement.scrollWidth,
    bodyWidth: document.body.scrollWidth,
  }))
  expect(report.docWidth).toBeLessThanOrEqual(width)
  expect(report.bodyWidth).toBeLessThanOrEqual(width)
}

for (const width of [1440, 390, 320]) {
  test(`rapprochement ${width} px : filtres, sélection, match, capture`, async ({ page }) => {
    await page.setViewportSize({ width, height: width === 1440 ? 1008 : 900 })
    await mockApi(page)
    await page.goto(`${FRONTEND}/reconciliation`)
    await expect(page.getByRole("heading", { name: "Rapprochement bancaire" })).toBeVisible()
    await expect(page.getByText("Togo")).toBeVisible()
    await expect(page.getByText("Côte d’Ivoire")).toHaveCount(0)
    const copilot = page.getByRole("button", { name: /Copilot/ })
    await expect(copilot).toBeVisible()
    const copilotBox = await copilot.boundingBox()
    expect(copilotBox).not.toBeNull()
    expect(copilotBox?.x ?? -1).toBeGreaterThanOrEqual(0)
    expect((copilotBox?.x ?? 0) + (copilotBox?.width ?? 0)).toBeLessThanOrEqual(width)
    await expect(page.getByText("5 lignes sur la période")).toBeVisible()
    await page.getByRole("button", { name: /Virement · Coopérative Manguier/ }).click()
    const detail = page.getByLabel("Détail de la ligne sélectionnée")
    await expect(detail.getByText("Règlement fournisseur · Coopérative Manguier").first()).toBeVisible()
    await expect(detail.getByText(/Montant et date proches · score de règle 90 %/)).toBeVisible()
    await assertNoOverflow(page, width)
    await page.screenshot({
      path: `../docs/rapprochement-159/rapprochement-${width}.png`,
      fullPage: true,
    })
    // Filtre statut puis rapprochement réussi.
    await page.getByLabel("Statut").selectOption("SUGGESTED")
    await expect(page.getByText("2 lignes sur la période")).toBeVisible()
    await page.getByRole("button", { name: /Virement · Coopérative Manguier/ }).click()
    await detail.getByRole("button", { name: "Rapprocher" }).click()
    await expect(page.getByText("Ligne rapprochée.")).toBeVisible()
    await expect(page.getByText("1 ligne sur la période")).toBeVisible()
    await assertNoOverflow(page, width)
  })
}

test("409 avec actualisation, puis ventilation POSTED sans altération du relevé", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 1008 })
  const rows = await mockApi(page, true)
  await page.goto(`${FRONTEND}/reconciliation`)
  await page.getByRole("button", { name: /Virement · Coopérative Manguier/ }).click()
  const detail = page.getByLabel("Détail de la ligne sélectionnée")
  await detail.getByRole("button", { name: "Rapprocher" }).click()
  await expect(page.getByText(/Conflit : le serveur a refusé/)).toBeVisible()
  await expect(detail.getByRole("button", { name: "Rapprocher" })).toBeDisabled()
  await expect(detail.getByRole("button", { name: "Ignorer cette ligne" })).toBeEnabled()
  // Ventilation de la ligne sans suggestion sur deux POSTED ajoutées.
  await page.getByRole("button", { name: /Prélèvement · Eau Atelier/ }).click()
  await detail.getByText("Répartir le montant").click()
  const selector = detail.getByLabel(/Ajouter une écriture comptabilisée/)
  await selector.selectOption("e-a")
  await detail.getByRole("button", { name: "Ajouter" }).click()
  await selector.selectOption("e-b")
  await detail.getByRole("button", { name: "Ajouter" }).click()
  const amounts = detail.getByLabel(/Écriture choisie/)
  await amounts.nth(0).fill("-20000")
  await amounts.nth(1).fill("-14750")
  await detail.getByRole("button", { name: "Répartir" }).click()
  await expect(page.getByText(/Montant réparti sur 2 écritures/)).toBeVisible()
  const row = rows.find((item) => item.id === "l-unm")
  expect(row?.amount_xof).toBe("-34750")
  expect(row?.label).toBe("Prélèvement · Eau Atelier")
  await assertNoOverflow(page, 1440)
})

for (const width of [320, 390, 480, 1440]) {
  test(`${width} px : comparaison adaptée à la carte, montant long sans chevauchement`, async ({ page }) => {
    await page.setViewportSize({ width, height: 900 })
    await mockApi(page, false, true)
    await page.goto(`${FRONTEND}/reconciliation`)
    await page.getByRole("button", { name: /Virement · Coopérative Manguier/ }).click()
    const detail = page.getByLabel("Détail de la ligne sélectionnée")
    await expect(detail.getByText("Montant du relevé")).toBeVisible()
    await expect(detail.getByText(/12\u00a0345\u00a0678\u00a0901/).first()).toBeVisible()
    const cells = detail.locator("dl > div")
    await expect(cells).toHaveCount(3)
    const report = await cells.evaluateAll((els) => els.map((el) => {
      const cell = el.getBoundingClientRect()
      const dd = el.querySelector("dd")
      const range = document.createRange()
      if (dd) range.selectNodeContents(dd)
      const text = range.getBoundingClientRect()
      return {
        scrollWidth: el.scrollWidth,
        clientWidth: el.clientWidth,
        cell: { left: cell.left, right: cell.right, top: cell.top, bottom: cell.bottom },
        text: { left: text.left, right: text.right, top: text.top, bottom: text.bottom },
        valueText: dd?.textContent ?? "",
      }
    }))
    for (const cell of report) {
      expect(cell.scrollWidth).toBeLessThanOrEqual(cell.clientWidth + 1)
      // Bord du texte lui-même (Range) contenu dans la cellule, aligné à droite.
      expect(cell.text.left).toBeGreaterThanOrEqual(cell.cell.left - 1)
      expect(cell.text.right).toBeLessThanOrEqual(cell.cell.right - 11)
      expect(cell.text.right).toBeGreaterThanOrEqual(cell.cell.right - 13)
      expect(cell.valueText.length).toBeGreaterThan(0)
    }
    for (let i = 0; i < report.length; i++) {
      for (let j = i + 1; j < report.length; j++) {
        const a = report[i].text
        const b = report[j].text
        const overlap =
          a.left < b.right - 1 && b.left < a.right - 1 &&
          a.top < b.bottom - 1 && b.top < a.bottom - 1
        expect(overlap).toBe(false)
      }
    }
    await assertNoOverflow(page, width)
  })
}

test("dates jj/mm/aaaa en navigateur en-US, période inversée sans requête (#170)", async ({ browser }) => {
  const context = await browser.newContext({ locale: "en-US", viewport: { width: 1440, height: 1000 } })
  const page = await context.newPage()
  const lineUrls: string[] = []
  page.on("request", (request) => {
    if (request.url().includes("/statement-lines?")) lineUrls.push(request.url())
  })
  await mockApi(page)
  await page.goto(`${FRONTEND}/reconciliation`)
  await expect(page.getByRole("heading", { name: "Rapprochement bancaire" })).toBeVisible()
  const from = page.getByLabel("Du", { exact: true })
  const to = page.getByLabel("Au", { exact: true })
  await from.click()
  await from.pressSequentially("21122026")
  await expect(from).toHaveValue("21/12/2026")
  await expect.poll(() => lineUrls.some((url) => url.includes("from=2026-12-21"))).toBe(true)
  await to.fill("23/12/2026")
  await expect.poll(() => lineUrls.some((url) => url.includes("to=2026-12-23"))).toBe(true)
  // Impossible : aucune requête sur la valeur refusée.
  const beforeInvalid = lineUrls.length
  await to.fill("31/02/2026")
  await to.blur()
  await expect(page.getByText(/Date invalide/)).toBeVisible()
  expect(lineUrls.slice(beforeInvalid).some((url) => url.includes("2026-02"))).toBe(false)
  // Période inversée : contrôle conservé, aucune requête.
  await to.fill("23/12/2026")
  await expect.poll(() => lineUrls.at(-1)?.includes("to=2026-12-23")).toBe(true)
  const beforeInverted = lineUrls.length
  await from.fill("24/12/2026")
  await expect(page.getByText(/Période inversée/)).toBeVisible()
  expect(lineUrls.length).toBe(beforeInverted)
  // Effacer Du retire la borne et relance.
  await from.fill("")
  await expect.poll(() => {
    const last = lineUrls.at(-1) ?? ""
    return last.includes("to=2026-12-23") && !last.includes("from=")
  }).toBe(true)
  await page.setViewportSize({ width: 320, height: 900 })
  const widths = await page.evaluate(() => ({
    doc: document.documentElement.scrollWidth,
    body: document.body.scrollWidth,
  }))
  expect(widths.doc).toBeLessThanOrEqual(320)
  expect(widths.body).toBeLessThanOrEqual(320)
  await context.close()
})
