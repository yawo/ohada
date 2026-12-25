// File de revue navigateur (#153) : montants longs (9 chiffres) et
// cartes 390/320 px sans coupure ni défilement horizontal, captures
// 1440/390 données fictives. API mockée au format réel backend
// (résumé + counts), interface réelle (Vite dev), Chromium réel.
// Rejeu : npx playwright test tests/hitl-queue-320.spec.ts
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

const NOTE =
  "taux réduit AIRSI visible : pas de retenue côté acheteur (validation expert 24/12), la retenue AIRSI ventes est du côté du vendeur formel"
const TASKS = [
  {
    id: "q-gros", entry_id: "e-gros", description: "Facture fictive gros montant",
    status: "OPEN", entry_date: "2026-12-18", created_at: "2026-12-18T10:00:00Z",
    confidence_bp: 9400, supplier_name: "Bâtiscope Démo",
    invoice_reference: "DEMO-TG-261218-08", invoice_date: "2026-12-18",
    total_ttc_xof: "128450000", country_code: "TG",
    primary_reason: { code: "AMOUNT_OVER_THRESHOLD", label: "Montant à vérifier", message: null },
    expert_note: null,
  },
  {
    id: "q-airsi", entry_id: "e-airsi", description: "Facture fictive AIRSI",
    status: "OPEN", entry_date: "2026-12-24", created_at: "2026-12-24T10:00:00Z",
    confidence_bp: 9700, supplier_name: "Atelier Factice Azur CI",
    invoice_reference: "TEST-261224-CI-AIRSI-2-V2", invoice_date: "2026-12-24",
    total_ttc_xof: "141600", country_code: "CI",
    primary_reason: { code: "HUMAN_VALIDATION_REQUIRED", label: "Validation humaine requise", message: null },
    expert_note: NOTE,
  },
  {
    id: "q-qual", entry_id: null, description: "Facture fictive bloquée",
    status: "BLOCKED", entry_date: "2026-12-24", created_at: "2026-12-19T10:00:00Z",
    confidence_bp: null, supplier_name: "Atelier Factice Azur CI",
    invoice_reference: "DEMO-CI-261224-QUAL", invoice_date: "2026-12-24",
    total_ttc_xof: null, country_code: "CI",
    primary_reason: {
      code: "QUALITY_FLAGS_PRESENT",
      label: "Consignes détectées dans la pièce",
      message: "Qualité d'extraction insuffisante (TEXT_INSTRUCTIONS_IN_DOCUMENT) : montants non validables.",
    },
    expert_note: null,
  },
]

async function mockApi(page: Page) {
  await page.addInitScript(() => {
    localStorage.setItem(
      "ohada.apiConfig",
      JSON.stringify({ token: "ohada_test", baseUrl: "http://127.0.0.1:3000" }),
    )
  })
  await page.route(`${API}/**`, async (route) => {
    const url = new URL(route.request().url())
    const json = (body: unknown) =>
      route.fulfill({ contentType: "application/json", body: JSON.stringify(body) })
    if (url.pathname === "/me")
      return json({ tenant_id: "t", actor: "admin", scopes: ["admin"] })
    if (url.pathname === "/tenants/t/settings")
      return json({ hitl_confidence_threshold_bp: 8500 })
    if (url.pathname === "/hitl") {
      const status = url.searchParams.get("status")
      return json({
        tasks: status ? TASKS.filter((task) => task.status === status) : TASKS,
        counts: { total: 3, open: 2, blocked: 1 },
      })
    }
    return route.fulfill({ status: 404, body: "{}" })
  })
}

async function assertNoHorizontalOverflow(page: Page, width: number) {
  const report = await page.evaluate(() => ({
    doc: document.documentElement.scrollWidth,
    body: document.body.scrollWidth,
  }))
  expect(report.doc).toBeLessThanOrEqual(width)
  expect(report.body).toBeLessThanOrEqual(width)
}

test("file 1440 : groupes, compteurs, capture", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 956 })
  await mockApi(page)
  await page.goto(`${FRONTEND}/invoices`)
  await expect(page.getByRole("heading", { name: "File de revue" })).toBeVisible()
  await expect(page.locator(".queue-group-mark", { hasText: "Dossiers à valider" })).toBeVisible()
  await expect(page.locator(".queue-group-mark", { hasText: "Dossiers bloqués" })).toBeVisible()
  await expect(page.locator(".queue-amount", { hasText: "128" })).toBeVisible()
  await expect(page.getByText("Non validé")).toBeVisible()
  await expect(page.getByText("Aucune validation depuis la file")).toBeVisible()
  await assertNoHorizontalOverflow(page, 1440)
  await page.screenshot({ path: "../docs/file-revue-153/file-1440.png", fullPage: true })
})

for (const width of [390, 320]) {
  test(`file ${width} px : cartes, montant 9 chiffres entier`, async ({ page }) => {
    await page.setViewportSize({ width, height: 1000 })
    await mockApi(page)
    await page.goto(`${FRONTEND}/invoices`)
    const amount = page.locator(".queue-amount", { hasText: "128" })
    await expect(amount).toBeVisible()
    await expect(page.getByText(/TEXT_INSTRUCTIONS_IN_DOCUMENT/)).toBeVisible()
    await expect(
      page.getByRole("button", { name: "Revoir DEMO-TG-261218-08" }),
    ).toBeVisible()
    const box = await amount.boundingBox()
    expect(box).not.toBeNull()
    expect(box!.x).toBeGreaterThanOrEqual(0)
    expect(box!.x + box!.width).toBeLessThanOrEqual(width)
    const clipped = await amount.evaluate(
      (el) => el.scrollWidth > el.clientWidth + 1,
    )
    expect(clipped).toBe(false)
    await assertNoHorizontalOverflow(page, width)
    if (width === 390) {
      await page.screenshot({
        path: "../docs/file-revue-153/file-390.png",
        fullPage: true,
      })
    }
  })
}
