// Navigateur #176 : bloc « Pièces reçues » (liste vide, WhatsApp
// + import, relevé à rattacher, après rattachement) à 320 et
// 1 440 px, captures fictives dans docs/whatsapp-176/. API mockée
// au contrat réel, interface réelle (Vite dev).
// Rejeu : npx playwright test tests/whatsapp-176.spec.ts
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

type Received = Record<string, unknown>

const base = {
  mime_type: "application/pdf",
  complexity: "SIMPLE",
  financial_account_id: null,
  statement_lines_count: 0,
  error_message: null,
}
const statement: Received = {
  ...base,
  id: "doc-whatsapp-releve",
  received_at: "2026-12-27T17:00:00Z",
  channel: "WHATSAPP",
  sender: "+22890000001",
  doc_type: "BANK_STATEMENT",
  status: "EXTRACTED",
  complexity: "COMPLEX",
}
const invoice: Received = {
  ...base,
  id: "doc-whatsapp-facture",
  received_at: "2026-12-27T16:54:45Z",
  channel: "WHATSAPP",
  sender: "+22890000000",
  doc_type: "PURCHASE_INVOICE",
  status: "PENDING_HITL",
}
const imported: Received = {
  ...base,
  id: "doc-import",
  received_at: "2026-12-27T15:00:00Z",
  channel: "UPLOAD",
  sender: null,
  doc_type: "PURCHASE_INVOICE",
  status: "EXTRACTED",
}

async function mockApi(page: Page) {
  const state = { documents: [] as Received[], resumeCalls: [] as string[] }
  await page.addInitScript(() => {
    localStorage.setItem(
      "ohada.apiConfig",
      JSON.stringify({ token: "ohada_test", baseUrl: "http://127.0.0.1:3000" }),
    )
  })
  await page.route(`${API}/**`, async (route) => {
    const url = new URL(route.request().url())
    const json = (body: unknown, status = 200) =>
      route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) })
    if (url.pathname === "/me")
      return json({ tenant_id: "t", actor: "cabinet-fictif", scopes: ["read", "hitl"], auth_method: "bearer" })
    if (url.pathname === "/auth/session-config")
      return json({ google_enabled: false, demo_enabled: false })
    if (url.pathname === "/tenants/t/settings")
      return json({ country_code: "TG", hitl_confidence_threshold_bp: 8500 })
    if (url.pathname === "/tenants/t/documents")
      return json({ documents: state.documents })
    if (url.pathname === "/tenants/t/financial-accounts")
      return json({
        financial_accounts: [
          {
            id: "fa-banque",
            tenant_id: "t",
            kind: "BANK",
            label: "Banque fictive",
            mm_operator: null,
            external_ref: null,
            ledger_account_code: "521",
            journal_code: "BQ",
            is_active: true,
          },
        ],
      })
    if (/^\/documents\/[^/]+\/resume$/.test(url.pathname)) {
      state.resumeCalls.push(`${url.pathname}?${url.searchParams.toString()}`)
      const id = url.pathname.split("/")[2]
      state.documents = state.documents.map((doc) =>
        doc.id === id
          ? { ...doc, financial_account_id: url.searchParams.get("financial_account_id"), statement_lines_count: 1 }
          : doc,
      )
      return json({ document: { id, statement_lines_count: 1 } })
    }
    return json({ error: "not found" }, 404)
  })
  return state
}

for (const width of [1440, 320]) {
  test(`pièces reçues ${width} px : vide, liste, à rattacher, rattaché`, async ({ page }) => {
    await page.setViewportSize({ width, height: 1000 })
    const state = await mockApi(page)
    await page.goto(`${FRONTEND}/upload`)
    await expect(page.getByRole("heading", { name: "Pièces reçues" })).toBeVisible()
    await expect(page.getByText(/Aucune pièce reçue pour le moment/)).toBeVisible()
    await page.screenshot({ path: `../docs/whatsapp-176/liste-vide-${width}.png`, fullPage: true })

    // WhatsApp + import, relevé à rattacher en tête.
    state.documents = [statement, invoice, imported]
    await page.reload()
    await expect(page.getByText("Relevé à rattacher à un compte financier")).toBeVisible()
    await expect(page.getByText("WhatsApp").first()).toBeVisible()
    await expect(page.getByText("Import", { exact: true })).toBeVisible()
    await expect(page.getByText(/\+22890000000/)).toBeVisible()
    await page.screenshot({ path: `../docs/whatsapp-176/liste-whatsapp-import-${width}.png`, fullPage: true })
    await page
      .getByText("Relevé à rattacher à un compte financier")
      .scrollIntoViewIfNeeded()
    await page.screenshot({ path: `../docs/whatsapp-176/releve-a-rattacher-${width}.png`, fullPage: true })

    // Clavier : sélecteur puis bouton, focus visible.
    const select = page.locator('section[aria-labelledby="received-title"] select')
    await select.focus()
    await expect(select).toBeFocused()
    await select.selectOption("fa-banque")
    const button = page.getByRole("button", { name: "Rattacher" })
    await button.focus()
    await expect(button).toBeFocused()
    await button.press("Enter")
    await expect(page.getByText("1 ligne de relevé")).toBeVisible()
    await expect(page.getByRole("button", { name: "Rattacher" })).toHaveCount(0)
    expect(state.resumeCalls).toEqual([
      "/documents/doc-whatsapp-releve/resume?financial_account_id=fa-banque",
    ])
    await page.screenshot({ path: `../docs/whatsapp-176/apres-rattachement-${width}.png`, fullPage: true })

    const widths = await page.evaluate(() => ({
      doc: document.documentElement.scrollWidth,
      body: document.body.scrollWidth,
    }))
    expect(widths.doc).toBeLessThanOrEqual(width)
    expect(widths.body).toBeLessThanOrEqual(width)
  })
}
