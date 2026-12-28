// Navigateur #201 : déclaration TVA d'un mois fictif clôturé,
// dépôt manuel enregistré, captures desktop 1440 + mobile 390
// dans docs/tva-declaration/, aucun débordement horizontal
// (montants à 12 chiffres compris, 320 px). API mockée au contrat
// (réponses du test backend vat_declaration_full_cycle), interface
// réelle (Vite dev). Rejeu :
// npx playwright test tests/vat-declaration-201.spec.ts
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
  mkdirSync(path.resolve(import.meta.dirname, "../../docs/tva-declaration"), {
    recursive: true,
  })
})

test.afterAll(() => {
  if (vite?.pid) process.kill(-vite.pid, "SIGTERM")
})

function declaration(filed: boolean, big = false) {
  const collected = big ? "123456789012" : "36000"
  const filing = filed
    ? {
        id: "filing-1",
        filed_at: "2026-03-12",
        filed_by: "hitl-b",
        reference: "OTR-FICTIF-2",
        note: null,
        totals: {
          collected_xof: collected,
          recoverable_total_xof: "10800",
          prior_credit_xof: "9000",
          net_due_xof: big ? "123456769212" : "16200",
          credit_to_carry_xof: "0",
        },
        created_at: "2026-03-12T10:00:00Z",
        revoked_at: null,
        revoked_by: null,
        revoke_note: null,
        drift: { has_drift: false, differences: [] },
      }
    : null
  return {
    tenant_id: TENANT,
    tenant_name: "Cabinet fictif TG",
    period: "2026-02",
    period_start: "2026-02-01",
    period_end: "2026-02-28",
    status: "FINAL",
    period_status: "CLOSED",
    country_code: "TG",
    pack_id: "tg-2026-v2-2",
    pack_version: "2.2.0",
    pack_content_hash: "sha256:fictif",
    vat_liable: true,
    vat_liable_label: "assujetti",
    totals: {
      collected_xof: collected,
      collected_role: {
        role: "VAT_COLLECTED",
        account_code: "4431",
        label: "TVA facturée sur ventes",
        verified: true,
        amount_xof: collected,
        base_xof: big ? "685871605622" : "200000",
        base_complete: true,
      },
      recoverable_total_xof: "10800",
      recoverable_by_nature: [
        {
          role: "VAT_RECOVERABLE_PURCHASES",
          account_code: "4452",
          label: "TVA récupérable sur achats",
          verified: true,
          amount_xof: "10800",
          base_xof: "60000",
          base_complete: true,
        },
      ],
      prior_credit_xof: "9000",
      prior_credit_account_code: "4449",
      prior_credit_account_label: "État, crédit de TVA à reporter",
      prior_credit_origin: {
        kind: "CREDIT_ACCOUNT_BALANCE",
        as_of: "2026-01-31",
        previous_period: "2026-01",
        previous_period_credit_to_carry_xof: "9000",
        booked: true,
        unbooked_credit_xof: "0",
        excess_credit_xof: "0",
      },
      net_before_prior_credit_xof: big ? "123456778212" : "25200",
      net_due_xof: big ? "123456769212" : "16200",
      credit_to_carry_xof: "0",
      side: "DUE",
      net_account_code: "4441",
      net_account_label: "État, TVA due",
    },
    rate_split: [
      {
        direction: "COLLECTED",
        role: "VAT_COLLECTED",
        account_code: "4431",
        account_label: "TVA facturée sur ventes",
        tax_rule_id: "TG_VAT_STANDARD",
        rate_bp: 1800,
        rule_verified: true,
        unknown_rule: false,
        base_xof: big ? "685871605622" : "200000",
        base_complete: true,
        amount_xof: collected,
        line_count: 1,
      },
      {
        direction: "DEDUCTIBLE",
        role: "VAT_RECOVERABLE_PURCHASES",
        account_code: "4452",
        account_label: "TVA récupérable sur achats",
        tax_rule_id: null,
        rate_bp: null,
        rule_verified: null,
        unknown_rule: true,
        base_xof: "10000",
        base_complete: true,
        amount_xof: "1800",
        line_count: 1,
      },
    ],
    register_line_count: 2,
    controls: [
      {
        code: "UNKNOWN_TAX_RULE",
        severity: "WARNING",
        count: 1,
        screen: "ledger",
        items: ["v201-feb-unknown"],
      },
    ],
    proposed_carry_entry: null,
    latest_filing: filing,
    filings: filing ? [filing] : [],
  }
}

const REGISTER = {
  tenant_id: TENANT,
  period: "2026-02",
  rows: [
    {
      id: "v201-feb-sale:3",
      entry_id: "v201-feb-sale",
      entry_date: "2026-02-05",
      description: "Vente fictive",
      document_id: null,
      invoice_reference: "FACT-FICTIVE-1",
      third_party_id: "tp-1",
      third_party_name: "Client Fictif",
      base_xof: "200000",
      rate_bp: 1800,
      tax_rule_id: "TG_VAT_STANDARD",
      rule_verified: true,
      unknown_rule: false,
      amount_xof: "36000",
      direction: "COLLECTED",
      role: "VAT_COLLECTED",
      account_code: "4431",
      account_label: "TVA facturée sur ventes",
      mapping_verified: true,
      verified: true,
      reverses_entry_id: null,
    },
    {
      id: "v201-feb-unknown:2",
      entry_id: "v201-feb-unknown",
      entry_date: "2026-02-12",
      description: "Achat fictif",
      document_id: null,
      invoice_reference: null,
      third_party_id: "tp-2",
      third_party_name: "Fournisseur test",
      base_xof: "10000",
      rate_bp: null,
      tax_rule_id: "REGLE_INCONNUE",
      rule_verified: null,
      unknown_rule: true,
      amount_xof: "1800",
      direction: "DEDUCTIBLE",
      role: "VAT_RECOVERABLE_PURCHASES",
      account_code: "4452",
      account_label: "TVA récupérable sur achats",
      mapping_verified: true,
      verified: false,
      reverses_entry_id: null,
    },
  ],
  total_count: 2,
  next_cursor: null,
}

async function mockApi(page: Page, state: { filed: boolean; big?: boolean }) {
  await page.addInitScript((api) => {
    localStorage.setItem(
      "ohada.apiConfig",
      JSON.stringify({ token: "ohada_test", baseUrl: api }),
    )
  }, API)
  await page.route(`${API}/**`, async (route) => {
    const pathname = new URL(route.request().url()).pathname
    const json = (body: unknown, status = 200) =>
      route.fulfill({
        status,
        contentType: "application/json",
        body: JSON.stringify(body),
      })
    if (pathname === "/me")
      return json({
        tenant_id: TENANT,
        actor: "hitl-b",
        scopes: ["read", "hitl", "settings"],
      })
    if (pathname === `/tenants/${TENANT}/settings`)
      return json({
        tenant_id: TENANT,
        country_code: "TG",
        country_pack_id: "tg-2026-v2-2",
        accounting_regime: "NORMAL",
        country_pack_effective_from: "2026-01-01",
        expert_confirmation_status: "CONFIRMED",
        hitl_amount_threshold_xof: "1000000",
        hitl_confidence_threshold_bp: 8500,
        reconciliation_date_window_days: 3,
      })
    if (pathname.endsWith("/register")) return json(REGISTER)
    if (pathname.endsWith("/filing") && route.request().method() === "POST") {
      state.filed = true
      return json(declaration(true, state.big))
    }
    if (pathname.includes("/vat/declarations/"))
      return json(declaration(state.filed, state.big))
    return json({ error: "not found" }, 404)
  })
}

async function assertNoOverflow(page: Page, width: number) {
  const docWidth = await page.evaluate(
    () => document.documentElement.scrollWidth,
  )
  expect(docWidth).toBeLessThanOrEqual(width)
}

test("Déclaration TVA fictive 1440 px : arrêtée, dépôt, capture", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1440, height: 1000 })
  const state = { filed: false }
  await mockApi(page, state)
  await page.goto(`${FRONTEND}/etats/tva?period=2026-02`)
  await expect(
    page.getByRole("heading", { name: "Déclaration TVA" }),
  ).toBeVisible()
  await expect(page.getByText(/Déclaration arrêtée/)).toBeVisible()
  await expect(page.getByText(/TVA nette due/)).toBeVisible()
  await expect(page.getByText(/16 200 XOF/).first()).toBeVisible()
  await expect(page.getByText("Client Fictif")).toBeVisible()
  await assertNoOverflow(page, 1440)
  await page.getByLabel("Référence du dépôt").fill("OTR-FICTIF-2")
  await page.getByRole("button", { name: "Enregistrer le dépôt" }).click()
  await expect(page.getByText(/Déposée le 2026-03-12/)).toBeVisible()
  await expect(page.getByText(/Aucun écart/)).toBeVisible()
  await assertNoOverflow(page, 1440)
  await page.screenshot({
    path: path.resolve(
      import.meta.dirname,
      "../../docs/tva-declaration/declaration-tva-1440.png",
    ),
    fullPage: true,
  })
})

test("Déclaration TVA mobile 390 px : lisible, capture ; 12 chiffres à 320 px sans débordement", async ({
  page,
}) => {
  await page.setViewportSize({ width: 390, height: 844 })
  const state = { filed: true }
  await mockApi(page, state)
  await page.goto(`${FRONTEND}/etats/tva?period=2026-02`)
  await expect(page.getByText(/Déclaration arrêtée/)).toBeVisible()
  await expect(page.getByText(/TVA nette due/)).toBeVisible()
  await assertNoOverflow(page, 390)
  await page.screenshot({
    path: path.resolve(
      import.meta.dirname,
      "../../docs/tva-declaration/declaration-tva-390.png",
    ),
    fullPage: true,
  })
  // Montants à 12 chiffres : aucun débordement de page à 320 px,
  // le montant reste lisible (tableau défilant en interne).
  const bigState = { filed: true, big: true }
  await mockApi(page, bigState)
  await page.setViewportSize({ width: 320, height: 700 })
  await page.reload()
  await expect(page.getByText(/123 456 769 212 XOF/).first()).toBeVisible()
  await assertNoOverflow(page, 320)
})
