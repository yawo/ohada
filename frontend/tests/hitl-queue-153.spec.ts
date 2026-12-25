// Navigateur #153 : file de revue aux formats 1440 / 390 / 320 px,
// montant 9 chiffres entier, aucun scroll horizontal, captures
// docs/file-153/. API mockée au contrat GET /hitl (#153), interface
// réelle (Vite dev), Chromium réel.
// Rejeu : npx playwright test tests/hitl-queue-153.spec.ts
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

const TASKS = [
  {
    id: "open-vieux", entry_id: "e1", created_at: "2026-12-18T10:00:00Z",
    entry_date: "2026-12-17", description: "Facture TEST-AIRSI",
    confidence_bp: 9999, status: "OPEN",
    summary: {
      supplier_name: "Atelier Factice Azur CI", invoice_reference: "TEST-AIRSI",
      invoice_date: "2026-12-17", total_ttc_xof: "145679011", country: "CI",
      primary_reason: {
        code: "HUMAN_VALIDATION_REQUIRED", label: "Validation humaine requise",
        message: "Proposition IA à valider par un humain.",
      },
      expert_note: {
        code: "UNVERIFIED_TAX_RULE", label: "AIRSI 2 %",
        message: "Taux réduit AIRSI visible : pas de retenue côté acheteur (validation expert 24/12).",
      },
    },
  },
  {
    id: "open-faible", entry_id: "e2", created_at: "2026-12-20T10:00:00Z",
    entry_date: "2026-12-19", description: "Facture TEST-TG",
    confidence_bp: 7200, status: "OPEN",
    summary: {
      supplier_name: "Négoce Factice Lomé", invoice_reference: "TEST-TG",
      invoice_date: "2026-12-19", total_ttc_xof: "118000", country: "TG",
      primary_reason: {
        code: "LOW_CONFIDENCE", label: "Confiance faible",
        message: "Confiance sous le seuil du tenant.",
      },
      expert_note: null,
    },
  },
  {
    id: "bloque-qualite", entry_id: null, created_at: "2026-12-17T10:00:00Z",
    entry_date: null, description: "Facture TEST-QUALITE",
    confidence_bp: null, status: "BLOCKED",
    summary: {
      supplier_name: "Imprimerie Factice Dakar",
      invoice_reference: "TEST-QUALITE", invoice_date: "2026-12-16",
      total_ttc_xof: null, country: "SN",
      primary_reason: {
        code: "QUALITY_FLAGS_PRESENT",
        label: "Qualité d’extraction insuffisante",
        message: "Qualité d'extraction insuffisante (TEXT_INSTRUCTIONS_IN_DOCUMENT) : montants non validables.",
      },
      expert_note: null,
    },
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
    const pathname = url.pathname
    const json = (body: unknown) =>
      route.fulfill({ contentType: "application/json", body: JSON.stringify(body) })
    if (pathname === "/me")
      return json({ tenant_id: "t", actor: "admin", scopes: ["admin"] })
    if (pathname === "/tenants/t/settings")
      return json({ hitl_confidence_threshold_bp: 8500 })
    if (pathname === "/hitl") {
      const status = url.searchParams.get("status")
      return json({
        tasks: status ? TASKS.filter((task) => task.status === status) : TASKS,
        counts: { open: 2, blocked: 1, total: 3 },
      })
    }
    if (pathname === "/hitl/open-vieux")
      return json({
        task: {
          id: "open-vieux", entry_id: "e1", document_id: "d1", status: "OPEN",
          created_at: "2026-12-18T10:00:00Z", resolved_by: null,
          resolved_at: null, resolution_note: null,
        },
        entry: {
          status: "PENDING_HITL", entry_date: "2026-12-17",
          description: "Facture TEST-AIRSI", confidence_bp: 9999,
          tax_context: null,
        },
        extraction: null,
        extraction_state: { kind: "NONE", approvable: true, error: null },
        imputation: [], imputation_suggestion: null, entry_proposal: null,
        reasons: [{
          reason_code: "HUMAN_VALIDATION_REQUIRED", severity: "BLOCKING",
          policy_id: "AI_PROPOSAL_HUMAN_VALIDATION", detail: {},
        }],
        lines: [
          { line_no: 1, account_code: "608", debit: "145679011", credit: "0", line_role: "PRINCIPAL", third_party_id: null, label: "Cartons", tax_rule_id: null },
          { line_no: 2, account_code: "401", debit: "0", credit: "145679011", line_role: "THIRD_PARTY", third_party_id: null, label: "Atelier Factice Azur CI", tax_rule_id: null },
        ],
      })
    if (pathname === "/documents/d1")
      return json({ document: { id: "d1", mime_type: "application/pdf" } })
    if (pathname.endsWith("/documents/d1/file"))
      return route.fulfill({ contentType: "application/pdf", body: "%PDF" })
    return route.fulfill({ status: 404, body: "{}" })
  })
}

async function assertNoOverflow(page: Page, width: number) {
  const report = await page.evaluate(() => {
    const amounts = [...document.querySelectorAll(".review-amount")].map(
      (el) => {
        const r = el.getBoundingClientRect()
        return {
          text: (el.textContent ?? "").trim(),
          left: r.left, right: r.right,
          scrollWidth: el.scrollWidth, clientWidth: el.clientWidth,
        }
      },
    )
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
  // Montant 9 chiffres présent en entier, espaces insécables.
  expect(report.amounts.map((a) => a.text)).toContain(
    "145\u00a0679\u00a0011\u00a0XOF",
  )
}

for (const width of [1440, 390, 320]) {
  test(`file ${width} px : groupes, montant 9 chiffres, aucun scroll horizontal`, async ({ page }) => {
    await page.setViewportSize({ width, height: width === 1440 ? 1000 : 900 })
    await mockApi(page)
    await page.goto(`${FRONTEND}/invoices`)
    await expect(page.getByRole("heading", { name: "File de revue" })).toBeVisible()
    await expect(page.getByText("Atelier Factice Azur CI")).toBeVisible()
    await expect(page.getByRole("tab", { name: /Tous 3/ })).toBeVisible()
    await expect(page.getByRole("tab", { name: /À valider 2/ })).toBeVisible()
    await expect(page.getByRole("tab", { name: /Bloqués 1/ })).toBeVisible()
    await expect(page.getByText(/Aucune validation depuis la file/)).toBeVisible()
    await expect(page.getByText("Non validé")).toBeVisible()
    await expect(page.getByText(/Note experte · AIRSI 2 %/)).toBeVisible()
    await expect(
      page.getByRole("button", { name: /Revoir le dossier/ }).first(),
    ).toBeVisible()
    await expect(page.getByRole("button", { name: /Approuver/ })).toHaveCount(0)
    await assertNoOverflow(page, width)
    await page.screenshot({
      path: `../docs/file-153/file-${width}.png`,
      fullPage: true,
    })
  })
}

test("390 px : filtre Bloqués puis aller-retour détail au clavier", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 900 })
  await mockApi(page)
  await page.goto(`${FRONTEND}/invoices`)
  await expect(page.getByText("Atelier Factice Azur CI")).toBeVisible()
  await page.getByRole("tab", { name: /Bloqués 1/ }).click()
  await expect(page.getByText("Imprimerie Factice Dakar")).toBeVisible()
  await expect(page.getByText("Atelier Factice Azur CI")).toHaveCount(0)
  await page.getByRole("tab", { name: /À valider 2/ }).click()
  const review = page.getByRole("button", {
    name: "Revoir le dossier Atelier Factice Azur CI",
  })
  await expect(review).toBeVisible()
  await review.focus()
  await page.keyboard.press("Enter")
  await expect(page.getByText("Décision comptable")).toBeVisible()
  await page.getByRole("button", { name: /File de revue/ }).click()
  await expect(page.getByText("Atelier Factice Azur CI")).toBeVisible()
  await expect(page.getByRole("tab", { name: /À valider 2/ })).toHaveAttribute(
    "aria-selected",
    "true",
  )
  await expect(review).toBeFocused()
  await assertNoOverflow(page, 390)
})
