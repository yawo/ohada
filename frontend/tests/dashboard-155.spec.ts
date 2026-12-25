// Navigateur #155 : tableau de bord aux formats 1440 / 390 / 320 px,
// CTA visible et accessible, état et motif lisibles, grands
// montants entiers, aucun débordement horizontal, captures
// docs/tableau-de-bord-155/. API mockée aux contrats réels
// (GET /hitl #153, financial-accounts, statement-lines,
// journal-entries sort=entry_date_desc, journals, settings),
// interface réelle (Vite dev), Chromium réel, fixtures fictives.
// Rejeu : npx playwright test tests/dashboard-155.spec.ts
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
    id: "open-airsi", entry_id: "e1", created_at: "2026-12-18T10:00:00Z",
    entry_date: "2026-12-17", description: "Facture TEST-AIRSI",
    confidence_bp: 9999, status: "OPEN",
    summary: {
      supplier_name: "Atelier Factice Azur CI",
      invoice_reference: "TEST-261225-CI-AIRSI",
      invoice_date: "2026-12-17", total_ttc_xof: "145679011", country: "CI",
      primary_reason: {
        code: "HUMAN_VALIDATION_REQUIRED",
        label: "Validation humaine requise",
        message: "Proposition en attente de validation humaine.",
      },
      expert_note: {
        code: "CI_AIRSI_REDUCED_2",
        label: "Note experte non bloquante",
        message: "taux réduit AIRSI visible : pas de retenue côté acheteur",
      },
    },
  },
  {
    id: "open-faible", entry_id: "e2", created_at: "2026-12-20T10:00:00Z",
    entry_date: "2026-12-19", description: "Facture TEST-CI-2",
    confidence_bp: 7200, status: "OPEN",
    summary: {
      supplier_name: "Négoce Factice Abidjan",
      invoice_reference: "TEST-CI-2",
      invoice_date: "2026-12-19", total_ttc_xof: "118000", country: "CI",
      primary_reason: {
        code: "LOW_CONFIDENCE", label: "Confiance insuffisante",
        message: "Confiance insuffisante.",
      },
      expert_note: null,
    },
  },
  {
    id: "bloque-qualite", entry_id: null, created_at: "2026-12-17T10:00:00Z",
    entry_date: null, description: "Facture TEST-QUALITE",
    confidence_bp: null, status: "BLOCKED",
    summary: {
      supplier_name: "Imprimerie Factice Abidjan",
      invoice_reference: "TEST-QUALITE",
      invoice_date: "2026-12-16", total_ttc_xof: null, country: "CI",
      primary_reason: {
        code: "QUALITY_FLAGS_PRESENT",
        label: "Consignes détectées dans la pièce",
        message: "Qualité insuffisante (TEXT_INSTRUCTIONS_IN_DOCUMENT).",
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
      route.fulfill({
        contentType: "application/json",
        body: JSON.stringify(body),
      })
    if (pathname === "/me")
      return json({ tenant_id: "t", actor: "admin", scopes: ["read"] })
    if (pathname === "/tenants/t/settings")
      return json({ country_code: "CI", hitl_confidence_threshold_bp: 8500 })
    if (pathname === "/hitl")
      return json({
        tasks: TASKS,
        counts: { open: 2, blocked: 1, total: 3 },
      })
    if (pathname.startsWith("/hitl/"))
      return json({
        task: {
          id: pathname.slice("/hitl/".length), entry_id: "e1",
          document_id: null, status: "OPEN",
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
        reasons: [],
        lines: [
          { line_no: 1, account_code: "604", debit: "100000", credit: "0", line_role: "PRINCIPAL", third_party_id: null, label: "Achats fictifs", tax_rule_id: null },
          { line_no: 2, account_code: "401", debit: "0", credit: "100000", line_role: "THIRD_PARTY", third_party_id: null, label: "Atelier Factice Azur CI", tax_rule_id: null },
        ],
      })
    if (pathname === "/tenants/t/financial-accounts")
      return json({
        financial_accounts: [
          {
            id: "acc-1", kind: "BANK", label: "Compte bancaire de démo",
            mm_operator: null, external_ref: null,
            ledger_account_code: "521", journal_code: "BQ",
            is_active: true, created_at: "2026-12-01T00:00:00Z",
          },
        ],
      })
    if (pathname === "/tenants/t/financial-accounts/acc-1/statement-lines")
      return json({
        lines: [
          "SUGGESTED", "SUGGESTED",
          "UNMATCHED", "UNMATCHED", "UNMATCHED", "UNMATCHED",
          "MATCHED", "IGNORED",
        ].map((match_status, index) => ({
          id: `line-${index}`, match_status,
        })),
      })
    if (pathname === "/tenants/t/journal-entries") {
      // Le tableau de bord demande les dernières POSTED, triées
      // côté serveur avant pagination.
      expect(url.searchParams.get("status")).toBe("POSTED")
      expect(url.searchParams.get("limit")).toBe("2")
      expect(url.searchParams.get("sort")).toBe("entry_date_desc")
      return json({
        entries: [
          {
            id: "entry-new", tenant_id: "t", journal_code: "HA",
            entry_date: "2026-12-23", description: "Fournitures de bureau",
            status: "POSTED", total_xof: "68500",
            created_at: "2026-12-23T10:00:00Z", lines: [],
          },
          {
            id: "entry-old", tenant_id: "t", journal_code: "BQ",
            entry_date: "2026-12-22", description: "Règlement fournisseur",
            status: "POSTED", total_xof: "245000",
            created_at: "2026-12-22T10:00:00Z", lines: [],
          },
        ],
      })
    }
    if (pathname === "/tenants/t/journals")
      return json({
        journals: [
          { code: "HA", label: "Achats", kind: "PURCHASES", is_active: true },
          { code: "BQ", label: "Banque", kind: "BANK", is_active: true },
        ],
      })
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
    expect(amount.scrollWidth, amount.text).toBeLessThanOrEqual(
      amount.clientWidth + 1,
    )
    expect(amount.right, amount.text).toBeLessThanOrEqual(width + 1)
    expect(amount.left, amount.text).toBeGreaterThanOrEqual(-1)
  }
  // Montant 9 chiffres présent en entier, espaces insécables.
  expect(report.amounts.map((a) => a.text)).toContain(
    "145\u00a0679\u00a0011\u00a0XOF",
  )
}

for (const width of [1440, 390, 320]) {
  test(`tableau de bord ${width} px : CTA, motifs, montants, aucun débordement`, async ({
    page,
  }) => {
    await page.setViewportSize({
      width,
      height: width === 1440 ? 1000 : 900,
    })
    await mockApi(page)
    await page.goto(`${FRONTEND}/`)
    await expect(
      page.getByRole("heading", { name: "Tableau de bord" }),
    ).toBeVisible()
    await expect(
      page.getByRole("heading", { name: /3 dossiers à traiter/ }),
    ).toBeVisible()
    const cta = page.getByRole("link", { name: /Ouvrir la file de revue/ })
    await expect(cta).toBeVisible()
    await expect(cta).toHaveAttribute("href", "/invoices")
    await expect(page.getByText("Atelier Factice Azur CI")).toBeVisible()
    await expect(page.getByText(/taux réduit AIRSI visible/)).toBeVisible()
    await expect(
      page.getByText("Consignes détectées dans la pièce"),
    ).toBeVisible()
    await expect(page.getByText("Non validé")).toBeVisible()
    await expect(page.getByText(/TEXT_INSTRUCTIONS/)).toHaveCount(0)
    await expect(page.getByText(/Données de démonstration/)).toHaveCount(0)
    await expect(page.getByText("Compte bancaire de démo")).toBeVisible()
    await expect(page.getByText("Dossier actif", { exact: true })).toBeVisible()
    await expect(page.getByText("Fournitures de bureau")).toBeVisible()
    await expect(page.getByText("Comptabilisée").first()).toBeVisible()
    await assertNoOverflow(page, width)
    await page.screenshot({
      path: `../docs/tableau-de-bord-155/tableau-de-bord-${width}.png`,
      fullPage: true,
    })
  })
}

test("Revoir ouvre le bon dossier par lien profond, retour file", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1440, height: 1000 })
  await mockApi(page)
  await page.goto(`${FRONTEND}/`)
  const review = page.getByRole("link", {
    name: "Revoir le dossier Atelier Factice Azur CI",
  })
  await expect(review).toBeVisible()
  await review.focus()
  await page.keyboard.press("Enter")
  await expect(page).toHaveURL(/\/invoices\?task=open-airsi$/)
  await expect(
    page.getByRole("heading", { name: "Facture TEST-AIRSI" }),
  ).toBeVisible()
  // Jeton read : lecture seule dans le détail.
  await expect(page.getByText(/Lecture seule/)).toBeVisible()
  await page.getByRole("button", { name: /File de revue/ }).click()
  await expect(
    page.getByRole("heading", { name: "File de revue" }),
  ).toBeVisible()
})
