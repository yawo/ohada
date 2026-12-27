// Navigateur #157 : grand livre 1440 / 390 / 320 px, filtrer,
// paginer, ouvrir le bon détail, retour mobile sans perdre le
// contexte, focus clavier, libellés longs, montants 9 chiffres
// entiers, totaux lisibles, aucun débordement, captures
// docs/grand-livre-157/. API mockée au contrat journal-entries,
// interface réelle (Vite dev), Chromium réel, fixtures fictives.
// Rejeu : npx playwright test tests/ledger-157.spec.ts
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

const line = (
  line_no: number,
  account_code: string,
  debit: string,
  credit: string,
  label: string,
) => ({
  line_no, account_code, debit, credit,
  line_role: "PRINCIPAL", third_party_id: null, label, tax_rule_id: null,
})

const entry = (patch: Record<string, unknown>) => ({
  tenant_id: "t", journal_code: "HA", entry_date: "2026-12-20",
  description: "Écriture fictive", status: "POSTED", total_xof: "118000",
  created_at: "2026-12-20T10:00:00Z",
  lines: [
    line(1, "604", "100000", "0", "Fournitures fictives"),
    line(2, "4452", "18000", "0", "TVA fictive"),
    line(3, "401", "0", "118000", "Fournisseur fictif"),
  ],
  ...patch,
})

const ENTRIES = [
  entry({
    id: "9b72e1c4-0001", entry_date: "2026-12-24",
    description: "Maintenance · Atelier fictif avec un libellé volontairement très long",
    total_xof: "145679011",
    lines: [
      line(1, "624", "123456789", "0", "Maintenance du matériel fictif"),
      line(2, "4454", "22222222", "0", "TVA récupérable fictive"),
      line(3, "401", "0", "145679011", "Atelier fictif"),
    ],
  }),
  entry({
    id: "1c3fa290-0002", entry_date: "2026-12-23", journal_code: "BQ",
    description: "Règlement fictif à valider", status: "PENDING_HITL",
  }),
  entry({
    id: "e0a541cb-0003", entry_date: "2026-12-22", journal_code: "CA",
    description: "Retrait fictif brouillon", status: "DRAFT", total_xof: "50000",
    lines: [line(1, "571", "50000", "0", "Caisse"), line(2, "521", "0", "50000", "Banque")],
  }),
  entry({
    id: "735c2a8d-0004", entry_date: "2026-12-21",
    description: "Impression fictive rejetée", status: "REJECTED",
  }),
]

async function mockApi(page: Page, many = false) {
  let reversed = false
  const reversalEntry = entry({
    id: "extourne-9999", entry_date: "2026-12-25",
    description: "EXT-Maintenance · Atelier fictif avec un libellé volontairement très long",
    total_xof: "145679011", reverses_entry_id: "9b72e1c4-0001",
  })
  const entries = many
    ? Array.from({ length: 101 }, (_, index) =>
        entry({
          id: `bulk-${String(index).padStart(4, "0")}`,
          description: `Écriture fictive ${index}`,
          created_at: `2026-12-20T10:${String(index % 60).padStart(2, "0")}:00Z`,
        }),
      )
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
    const json = (body: unknown) =>
      route.fulfill({ contentType: "application/json", body: JSON.stringify(body) })
    if (pathname === "/me")
      return json({ tenant_id: "t", actor: "admin", scopes: ["admin"] })
    if (pathname === "/tenants/t/settings")
      return json({ country_code: "TG", hitl_confidence_threshold_bp: 8500 })
    if (pathname.startsWith("/entries/") && pathname.endsWith("/reverse")) {
      reversed = true
      return json({
        reversal_entry_id: "extourne-9999",
        total_xof: "145679011",
        entry_date: "2026-12-25",
      })
    }
    if (pathname === "/tenants/t/journal-entries") {
      const q = url.searchParams
      const current = reversed ? [reversalEntry, ...entries] : entries
      let rows = (current as Record<string, string>[]).filter(
        (row) =>
          (!q.get("status") || row.status === q.get("status")) &&
          (!q.get("journal_code") || row.journal_code === q.get("journal_code")) &&
          (!q.get("from") || row.entry_date >= (q.get("from") as string)) &&
          (!q.get("to") || row.entry_date <= (q.get("to") as string)),
      )
      rows = [...rows].sort(
        (a, b) =>
          a.entry_date.localeCompare(b.entry_date) ||
          a.created_at.localeCompare(b.created_at) ||
          a.id.localeCompare(b.id),
      )
      if (q.get("sort") === "entry_date_desc") rows.reverse()
      const limit = Number(q.get("limit") ?? "50")
      const offset = Number(q.get("offset") ?? "0")
      return json({ entries: rows.slice(offset, offset + limit) })
    }
    const detail = pathname.match(/^\/tenants\/t\/journal-entries\/(.+)$/)
    if (detail) {
      const found = [reversalEntry, ...entries].find(
        (row) => (row as Record<string, string>).id === decodeURIComponent(detail[1] as string),
      )
      return found ? json({ entry: found }) : route.fulfill({ status: 404, body: "{}" })
    }
    if (pathname === "/tenants/t/accounts")
      return json({
        accounts: [
          { code: "401", label: "Fournisseurs", class: 4, normal_balance: "CREDIT", is_postable: true },
          { code: "604", label: "Fournitures", class: 6, normal_balance: "DEBIT", is_postable: true },
          { code: "624", label: "Maintenance", class: 6, normal_balance: "DEBIT", is_postable: true },
        ],
      })
    if (pathname === "/tenants/t/journals")
      return json({
        journals: [
          { code: "HA", label: "Journal des achats", kind: "PURCHASES", is_active: true },
          { code: "BQ", label: "Journal de banque", kind: "BANK", is_active: true },
          { code: "CA", label: "Journal de caisse", kind: "CASH", is_active: true },
        ],
      })
    if (pathname === "/tenants/t/third-parties")
      return json({ third_parties: [] })
    if (pathname === "/tenants/t/tax-rules") return json({ tax_rules: [] })
    return route.fulfill({ status: 404, body: "{}" })
  })
}

async function assertNoOverflow(page: Page, width: number) {
  const report = await page.evaluate(() => {
    const amounts = [...document.querySelectorAll(".review-amount")]
      .filter((el) => (el as HTMLElement).offsetParent !== null)
      .map((el) => {
        const r = el.getBoundingClientRect()
        return {
          text: (el.textContent ?? "").trim(),
          left: r.left, right: r.right,
          scrollWidth: el.scrollWidth, clientWidth: el.clientWidth,
        }
      })
    return {
      amounts,
      docWidth: document.documentElement.scrollWidth,
      bodyWidth: document.body.scrollWidth,
    }
  })
  expect(report.docWidth).toBeLessThanOrEqual(width)
  expect(report.bodyWidth).toBeLessThanOrEqual(width)
  expect(report.amounts.length).toBeGreaterThan(0)
  for (const amount of report.amounts) {
    expect(amount.scrollWidth, amount.text).toBeLessThanOrEqual(amount.clientWidth + 1)
    expect(amount.right, amount.text).toBeLessThanOrEqual(width + 1)
    expect(amount.left, amount.text).toBeGreaterThanOrEqual(-1)
  }
  const texts = report.amounts.map((a) => a.text)
  expect(
    texts.includes("145\u00a0679\u00a0011\u00a0XOF") ||
      texts.includes("145\u00a0679\u00a0011"),
  ).toBeTruthy()
}

for (const width of [1440, 390, 320]) {
  test(`grand livre ${width} px : détail, totaux, aucun débordement, capture`, async ({ page }) => {
    await page.setViewportSize({ width, height: width === 1440 ? 1000 : 900 })
    await mockApi(page)
    await page.goto(`${FRONTEND}/ledger`)
    await expect(page.getByRole("heading", { name: "Grand livre" })).toBeVisible()
    await expect(page.getByText("Togo")).toBeVisible()
    const copilot = page.getByRole("button", { name: /Copilot/ })
    await expect(copilot).toBeVisible()
    const copilotBox = await copilot.boundingBox()
    expect(copilotBox).not.toBeNull()
    expect((copilotBox?.x ?? -1)).toBeGreaterThanOrEqual(0)
    expect((copilotBox?.x ?? 0) + (copilotBox?.width ?? 0)).toBeLessThanOrEqual(width)
    const row = page.getByRole("button", { name: /Maintenance · Atelier fictif/ })
    await expect(row).toBeVisible()
    if (width === 1440) {
      // Liste à gauche, détail à droite, sans clic.
      const detail = page.getByLabel("Détail de l'écriture")
      await expect(detail.getByText("Débit et crédit équilibrés")).toBeVisible()
      const listBox = await page.getByLabel("Écritures de la page").boundingBox()
      const detailBox = await detail.boundingBox()
      expect(listBox && detailBox && detailBox.x > listBox.x).toBeTruthy()
      await assertNoOverflow(page, width)
      await page.screenshot({
        path: `../docs/grand-livre-157/grand-livre-${width}.png`,
        fullPage: true,
      })
    } else {
      await page.screenshot({
        path: `../docs/grand-livre-157/grand-livre-${width}.png`,
        fullPage: true,
      })
      // Filtre journal conservé au retour du détail mobile.
      await page.getByLabel("Journal").selectOption("HA")
      await expect(row).toBeVisible()
      await row.focus()
      await page.keyboard.press("Enter")
      const detail = page.getByLabel("Détail de l'écriture")
      await expect(detail.getByText("Débit et crédit équilibrés")).toBeVisible()
      await expect(detail.getByText("123\u00a0456\u00a0789")).toBeVisible()
      await assertNoOverflow(page, width)
      await page.screenshot({
        path: `../docs/grand-livre-157/grand-livre-${width}-detail.png`,
        fullPage: true,
      })
      await page.getByRole("button", { name: "Retour à la liste" }).click()
      await expect(row).toBeVisible()
      await expect(row).toHaveAttribute("aria-pressed", "true")
      await expect(page.getByLabel("Journal")).toHaveValue("HA")
    }
  })
}

test("filtrer par statut et paginer (101 écritures)", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 1000 })
  await mockApi(page, true)
  await page.goto(`${FRONTEND}/ledger`)
  await expect(page.getByText("100 écritures sur cette page")).toBeVisible()
  await page.getByRole("button", { name: "Page suivante" }).click()
  await expect(page.getByText("1 écriture sur cette page")).toBeVisible()
  await page.getByRole("button", { name: "Page précédente" }).click()
  await expect(page.getByText("100 écritures sur cette page")).toBeVisible()
  await page.getByRole("button", { name: "À valider", exact: true }).click()
  await expect(
    page.getByText("Aucune écriture pour ces filtres."),
  ).toBeVisible()
})

for (const width of [390, 320]) {
  test(`extourne ${width} px : extourne en tête après POST, détail/confirmation stables, Copilot visible`, async ({ page }) => {
    await page.setViewportSize({ width, height: 900 })
    await mockApi(page)
    await page.goto(`${FRONTEND}/ledger`)
    await expect(page.getByRole("button", { name: /Copilot/ })).toBeVisible()
    const row = page.getByRole("button", { name: /Maintenance · Atelier fictif/ })
    await row.click()
    const detail = page.getByLabel("Détail de l'écriture")
    await expect(detail.getByRole("heading", { name: /Maintenance · Atelier/ })).toBeVisible()
    await detail.getByRole("button", { name: /Extourner/ }).click()
    // Confirmation + remplacement visibles, détail toujours l'originale.
    await expect(page.getByText(/Extourne créée \(POSTED\)/)).toBeVisible()
    await expect(
      page.getByRole("button", { name: "Saisir l'écriture de remplacement" }),
    ).toBeVisible()
    await expect(detail.getByRole("heading", { name: /Maintenance · Atelier/ })).toBeVisible()
    await expect(detail.getByRole("heading", { name: /EXT-/ })).toHaveCount(0)
    if (width === 390) {
      await page.screenshot({
        path: "../docs/grand-livre-157/grand-livre-390-extourne.png",
        fullPage: true,
      })
    }
    // Retour liste : l'extourne est en tête, l'originale reste sélectionnée.
    await page.getByRole("button", { name: "Retour à la liste" }).click()
    const rows = page.getByLabel("Écritures de la page").getByRole("button")
    await expect(rows.first()).toContainText("EXT-Maintenance")
    await expect(rows.nth(1)).toHaveAttribute("aria-pressed", "true")
    await expect(page.getByText(/Extourne créée \(POSTED\)/)).toBeVisible()
    const report = await page.evaluate(() => ({
      docWidth: document.documentElement.scrollWidth,
      bodyWidth: document.body.scrollWidth,
    }))
    expect(report.docWidth).toBeLessThanOrEqual(width)
    expect(report.bodyWidth).toBeLessThanOrEqual(width)
  })
}

test("dates jj/mm/aaaa en navigateur en-US, ISO envoyé, invalide sans requête (#170)", async ({ browser }) => {
  const context = await browser.newContext({ locale: "en-US", viewport: { width: 1440, height: 1000 } })
  const page = await context.newPage()
  const listUrls: string[] = []
  const posts: string[] = []
  page.on("request", (request) => {
    if (request.url().includes("/journal-entries?")) listUrls.push(request.url())
    if (request.method() === "POST") posts.push(request.url())
  })
  await mockApi(page)
  await page.goto(`${FRONTEND}/ledger`)
  await expect(page.getByRole("heading", { name: "Grand livre" })).toBeVisible()
  const from = page.getByLabel("Du", { exact: true })
  const to = page.getByLabel("Au", { exact: true })
  await expect(from).toHaveAttribute("placeholder", "jj/mm/aaaa")
  // Saisie clavier chiffres seuls : masque jj/mm/aaaa, ISO à l'API.
  await from.click()
  await from.pressSequentially("22122026")
  await expect(from).toHaveValue("22/12/2026")
  await expect.poll(() => listUrls.some((url) => url.includes("from=2026-12-22"))).toBe(true)
  // Date impossible : erreur accessible, aucune requête sur cette valeur.
  const beforeInvalid = listUrls.length
  await to.fill("31/02/2026")
  await to.blur()
  await expect(page.getByText(/Date invalide/)).toBeVisible()
  await expect(to).toHaveAttribute("aria-invalid", "true")
  expect(listUrls.slice(beforeInvalid).some((url) => url.includes("to="))).toBe(false)
  // Date valide puis effacement de la borne Du.
  await to.fill("24/12/2026")
  await expect.poll(() => listUrls.some((url) => url.includes("to=2026-12-24"))).toBe(true)
  await from.fill("")
  await expect.poll(() => {
    const last = listUrls.at(-1) ?? ""
    return last.includes("to=2026-12-24") && !last.includes("from=")
  }).toBe(true)
  await page.screenshot({ path: "../docs/correctifs-170/grand-livre-filtres-1440.png", fullPage: true })
  // Date de saisie : même format, invalide refusée sans POST.
  await page.getByRole("button", { name: /Nouvelle écriture/ }).click()
  const entryDate = page.getByLabel("Date", { exact: true })
  await expect(entryDate).toHaveValue(/^\d{2}\/\d{2}\/\d{4}$/)
  await entryDate.fill("31/02/2026")
  await entryDate.blur()
  await expect(page.getByText(/Date invalide/).last()).toBeVisible()
  expect(posts).toEqual([])
  await entryDate.fill("")
  await entryDate.blur()
  await expect(page.getByText(/Date obligatoire/)).toBeVisible()
  expect(posts).toEqual([])
  await page.setViewportSize({ width: 320, height: 900 })
  await page.screenshot({ path: "../docs/correctifs-170/grand-livre-filtres-320.png", fullPage: true })
  const widths = await page.evaluate(() => ({
    doc: document.documentElement.scrollWidth,
    body: document.body.scrollWidth,
  }))
  expect(widths.doc).toBeLessThanOrEqual(320)
  expect(widths.body).toBeLessThanOrEqual(320)
  await context.close()
})

test("montants détail alignés à droite à 320 px, 9 chiffres (#170)", async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 900 })
  await mockApi(page)
  await page.goto(`${FRONTEND}/ledger`)
  const row = page.getByRole("button", { name: /Maintenance · Atelier fictif/ })
  await row.click()
  const detail = page.getByLabel("Détail de l'écriture")
  await expect(detail.getByText("123\u00a0456\u00a0789")).toBeVisible()
  const report = await page.evaluate(() => {
    const cells = [...document.querySelectorAll(".ledger-lines td.review-amount")]
    return cells.map((cell) => {
      const rect = cell.getBoundingClientRect()
      return {
        text: (cell.textContent ?? "").trim(),
        align: getComputedStyle(cell).textAlign,
        label: cell.getAttribute("data-label"),
        inFoot: cell.closest("tfoot") !== null,
        left: rect.left,
        right: rect.right,
        scrollWidth: cell.scrollWidth,
        clientWidth: cell.clientWidth,
      }
    })
  })
  expect(report.length).toBeGreaterThanOrEqual(8)
  for (const cell of report) {
    expect(cell.align, `${cell.label} ${cell.text}`).toBe("right")
    expect(cell.scrollWidth, cell.text).toBeLessThanOrEqual(cell.clientWidth + 1)
    expect(cell.right, cell.text).toBeLessThanOrEqual(321)
  }
  // Totaux présents et alignés, débit à gauche du crédit.
  const footDebit = report.find((cell) => cell.inFoot && cell.label === "Débit")
  const footCredit = report.find((cell) => cell.inFoot && cell.label === "Crédit")
  expect(footDebit?.text).toContain("145")
  expect(footCredit?.text).toContain("145")
  expect((footDebit?.right ?? 0)).toBeLessThan(footCredit?.right ?? 0)
  await assertNoOverflow(page, 320)
  await page.screenshot({ path: "../docs/correctifs-170/grand-livre-detail-320.png", fullPage: true })
  await page.getByRole("button", { name: "Retour à la liste" }).click()
  await expect(row).toBeVisible()
})
