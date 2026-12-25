// Régression navigateur #152 : revue HITL à 320 px avec de gros
// montants XOF (9 chiffres) et code long. API mockée au format réel
// backend, interface réelle (Vite dev), Chromium réel.
// Rejeu : npx playwright test tests/hitl-review-320.spec.ts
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

function extraction(blocked: boolean) {
  return {
    extraction_schema_version: "2",
    document_type: "PURCHASE_INVOICE",
    document_subtype: "invoice",
    normalized: {
      record_schema_version: "2",
      source_schema_version: "2",
      pack_provenance: {
        pack_id: "ci-2026-v2-1",
        pack_version: "2.1.0",
        content_hash: "sha256:abc",
      },
      extraction: {
        schema_version: "2",
        parties: {
          supplier: {
            legal_name: "Atelier Factice Azur CI",
            tax_identifiers: [],
            confidence_bp: 9999,
          },
        },
        document: { number: "TEST-GROS", issue_date: "2026-12-24", confidence_bp: 9999 },
        lines: [{
          line_ref: "L1", description: "Cartons destinés à la revente",
          amount_ht: 123456789, vat_rate_printed_bp: 1800,
          airsi_rate_printed_bp: 200, vat_amount: 22222222,
          amount_ttc: 145679011, confidence_bp: 9999,
        }],
        totals: { total_ht: 123456789, total_vat: 22222222, total_ttc: 145679011 },
        certification: { kind: "NONE", qr_code_present: null, evidence: null },
        tax_evidence: { attestation: { status: "NOT_APPLICABLE", expiry_date: null } },
        mobile_money: { is_mobile_money: false },
        quality: {
          overall_confidence_bp: 9999,
          flags: blocked ? ["TEXT_INSTRUCTIONS_IN_DOCUMENT"] : [],
        },
      },
      validation: { status: "VALID", totals_check: "CONSISTENT", flags: [] },
    },
  }
}

async function mockApi(page: Page, blocked: boolean) {
  await page.addInitScript(() => {
    localStorage.setItem(
      "ohada.apiConfig",
      JSON.stringify({ token: "ohada_test", baseUrl: "http://127.0.0.1:3000" }),
    )
  })
  await page.route(`${API}/**`, async (route) => {
    const pathname = new URL(route.request().url()).pathname
    const json = (body: unknown) =>
      route.fulfill({ contentType: "application/json", body: JSON.stringify(body) })
    if (pathname === "/me")
      return json({ tenant_id: "t", actor: "admin", scopes: ["admin"] })
    if (pathname === "/tenants/t/settings")
      return json({ hitl_confidence_threshold_bp: 8500 })
    if (pathname === "/hitl")
      return json({
        tasks: [{
          id: "t1", entry_id: blocked ? null : "e1",
          description: "Facture TEST-GROS",
          status: blocked ? "BLOCKED" : "OPEN",
          entry_date: "2026-12-24", created_at: "2026-12-24T10:00:00Z",
          confidence_bp: 9999,
          summary: {
            supplier_name: "Atelier Factice Azur CI",
            invoice_reference: "TEST-GROS", invoice_date: "2026-12-24",
            total_ttc_xof: blocked ? null : "145679011", country: "CI",
            primary_reason: blocked
              ? {
                  code: "QUALITY_FLAGS_PRESENT",
                  label: "Qualité d’extraction insuffisante",
                  message: "Qualité d'extraction insuffisante (TEXT_INSTRUCTIONS_IN_DOCUMENT) : montants non validables.",
                }
              : {
                  code: "HUMAN_VALIDATION_REQUIRED",
                  label: "Validation humaine requise",
                  message: "Proposition IA à valider par un humain.",
                },
            expert_note: null,
          },
        }],
        counts: blocked
          ? { open: 0, blocked: 1, total: 1 }
          : { open: 1, blocked: 0, total: 1 },
      })
    if (pathname === "/hitl/t1")
      return json({
        task: {
          id: "t1", entry_id: blocked ? null : "e1", document_id: "d1",
          status: blocked ? "BLOCKED" : "OPEN",
          created_at: "2026-12-24T10:00:00Z",
          resolved_by: null, resolved_at: null, resolution_note: null,
        },
        entry: blocked ? null : {
          status: "PENDING_HITL", entry_date: "2026-12-24",
          description: "Facture TEST-GROS", confidence_bp: 9999,
          tax_context: null,
        },
        extraction: extraction(blocked),
        extraction_state: { kind: "V2", approvable: true, error: null },
        imputation: [], imputation_suggestion: null,
        entry_proposal: blocked
          ? {
              status: "REFUSED", lines: [],
              refusals: [{
                code: "QUALITY_FLAGS_PRESENT",
                message: "Qualité d'extraction insuffisante (TEXT_INSTRUCTIONS_IN_DOCUMENT) : montants non validables.",
                line_ref: null,
              }],
            }
          : {
              status: "PROPOSED", total_ht_xof: "123456789",
              total_vat_xof: "22222222", total_ttc_xof: "145679011",
              total_airsi_xof: "0", hitl_warnings: [], refusals: [], lines: [],
            },
        reasons: blocked
          ? [{
              reason_code: "QUALITY_FLAGS_PRESENT", severity: "BLOCKING",
              policy_id: "ADR_001_BLOCKED",
              detail: {
                message: "Qualité d'extraction insuffisante (TEXT_INSTRUCTIONS_IN_DOCUMENT) : montants non validables.",
                line_ref: null,
              },
            }]
          : [{
              reason_code: "HUMAN_VALIDATION_REQUIRED", severity: "BLOCKING",
              policy_id: "AI_PROPOSAL_HUMAN_VALIDATION", detail: {},
            }],
        lines: blocked ? [] : [
          { line_no: 1, account_code: "608", debit: "123456789", credit: "0", line_role: "PRINCIPAL", third_party_id: null, label: "Cartons destinés à la revente", tax_rule_id: null },
          { line_no: 2, account_code: "4452", debit: "22222222", credit: "0", line_role: "VAT_INPUT", third_party_id: null, label: "TVA récupérable sur achats", tax_rule_id: null },
          { line_no: 3, account_code: "401", debit: "0", credit: "145679011", line_role: "THIRD_PARTY", third_party_id: null, label: "Atelier Factice Azur CI", tax_rule_id: null },
        ],
      })
    if (pathname === "/documents/d1")
      return json({ document: { id: "d1", mime_type: "application/pdf" } })
    if (pathname.endsWith("/documents/d1/file"))
      return route.fulfill({ contentType: "application/pdf", body: "%PDF" })
    return route.fulfill({ status: 404, body: "{}" })
  })
}

async function openReview(page: Page, blocked: boolean) {
  await page.setViewportSize({ width: 320, height: 900 })
  await mockApi(page, blocked)
  await page.goto(`${FRONTEND}/invoices`)
  await page.getByRole("button", { name: "Revoir" }).click()
  await expect(page.getByText("Décision comptable")).toBeVisible()
}

// Lisibilité mesurée : aucun débordement interne, aucun élément
// coupé au bord droit, aucun chevauchement entre montants voisins.
async function assertReadable(page: Page, selector: string) {
  const report = await page.evaluate((sel) => {
    const els = [...document.querySelectorAll(sel)]
    return els.map((el) => {
      const r = el.getBoundingClientRect()
      return {
        text: (el.textContent ?? "").trim().slice(0, 60),
        left: r.left, right: r.right, top: r.top, bottom: r.bottom,
        scrollWidth: el.scrollWidth, clientWidth: el.clientWidth,
      }
    })
  }, selector)
  expect(report.length).toBeGreaterThan(0)
  for (const item of report) {
    expect(item.scrollWidth, item.text).toBeLessThanOrEqual(item.clientWidth + 1)
    expect(item.right, item.text).toBeLessThanOrEqual(320 + 1)
    expect(item.left, item.text).toBeGreaterThanOrEqual(-1)
  }
  for (let i = 0; i < report.length; i++) {
    for (let j = i + 1; j < report.length; j++) {
      const a = report[i], b = report[j]
      const overlap =
        a.left < b.right - 1 && b.left < a.right - 1 &&
        a.top < b.bottom - 1 && b.top < a.bottom - 1
      expect(overlap, `${a.text} / ${b.text}`).toBe(false)
    }
  }
  const docOverflow = await page.evaluate(
    () => document.documentElement.scrollWidth,
  )
  expect(docOverflow).toBeLessThanOrEqual(320)
}

test("320 px gros montants : tuiles, crédit et totaux lisibles", async ({ page }) => {
  await openReview(page, false)
  await expect(page.getByText("Écriture proposée")).toBeVisible()
  await assertReadable(page, ".review-fact-value")
  await assertReadable(page, ".review-lines td.review-amount")
  await page.screenshot({
    path: "../docs/revue-151/a-valider-320-gros-montants.png",
    fullPage: true,
  })
})

test("320 px bloqué : code long en retour à la ligne", async ({ page }) => {
  await openReview(page, true)
  await expect(page.getByText(/TEXT_INSTRUCTIONS_IN_DOCUMENT/).first()).toBeVisible()
  await assertReadable(page, "[role='alert'] p")
  await page.screenshot({
    path: "../docs/revue-151/bloque-320.png",
    fullPage: true,
  })
})
