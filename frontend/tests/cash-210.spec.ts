// Navigateur #210 : caisse fictive, cahier CSV (aperçu puis
// import), rapprochement d'une ligne, arrêté avec écart et
// régularisation en deux gestes, captures desktop 1440 +
// mobile 390 dans docs/caisse/, aucun débordement horizontal
// à 390 ni 320 px. API mockée au contrat #210, interface
// réelle (Vite dev). Rejeu :
// npx playwright test tests/cash-210.spec.ts
import { spawn, type ChildProcess } from "node:child_process"
import { mkdirSync } from "node:fs"
import { createServer } from "node:net"
import path from "node:path"
import { expect, test, type Page } from "@playwright/test"

const API = "http://127.0.0.1:3000"
const TENANT = "t"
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
  mkdirSync(path.resolve(import.meta.dirname, "../../docs/caisse"), {
    recursive: true,
  })
})

test.afterAll(() => {
  if (vite?.pid) process.kill(-vite.pid, "SIGTERM")
})

type State = {
  matched: boolean
  countCreated: boolean
  varianceStatus: string | null
}

async function mockApi(page: Page, state: State) {
  await page.addInitScript((api) => {
    localStorage.setItem(
      "ohada.apiConfig",
      JSON.stringify({ token: "ohada_test", baseUrl: api }),
    )
  }, API)
  await page.route(`${API}/**`, async (route) => {
    const pathname = new URL(route.request().url()).pathname
    const method = route.request().method()
    const json = (body: unknown, status = 200) =>
      route.fulfill({
        status,
        contentType: "application/json",
        body: JSON.stringify(body),
      })
    if (pathname === "/me")
      return json({ tenant_id: TENANT, actor: "hitl-fictif", scopes: ["read", "hitl"] })
    if (pathname === `/tenants/${TENANT}/settings`)
      return json({
        tenant_id: TENANT,
        country_code: "TG",
        reconciliation_date_window_days: 3,
      })
    if (pathname === `/tenants/${TENANT}/cash-registers`)
      return json({
        tenant_id: TENANT,
        cash_registers: [
          {
            id: "caisse-a",
            label: "Caisse principale",
            kind: "CASH",
            ledger_account_code: "571",
            journal_code: "CA",
            is_active: true,
            cash_shortage_account_code: "658",
            cash_overage_account_code: "758",
            created_at: "2026-12-01T08:00:00Z",
            theoretical_balance_xof: "250000",
            last_count: {
              id: "count-1",
              count_date: "2026-12-20",
              counted_xof: "245000",
              theoretical_xof: "250000",
              variance_xof: "-5000",
            },
            unmatched_line_count: state.matched ? 0 : 1,
          },
          {
            id: "caisse-b",
            label: "Caisse secondaire",
            kind: "CASH",
            ledger_account_code: "572",
            journal_code: "CA",
            is_active: true,
            cash_shortage_account_code: null,
            cash_overage_account_code: null,
            created_at: "2026-12-01T08:00:00Z",
            theoretical_balance_xof: "80000",
            last_count: null,
            unmatched_line_count: 0,
          },
        ],
      })
    if (pathname === `/tenants/${TENANT}/cash-registers/caisse-a/book/preview`)
      return json({
        valid: true,
        lines: [
          {
            line: 2,
            value_date: "2026-12-29",
            label: "Encaissement fictif",
            amount_xof: "50000",
            reference: "CA-100",
            duplicate_reference: false,
          },
        ],
        errors: [],
        total_xof: "50000",
        line_count: 1,
      })
    if (pathname === `/tenants/${TENANT}/cash-registers/caisse-a/book`)
      return json(
        {
          document_id: "doc-cahier-1",
          line_count: 1,
          total_xof: "50000",
          suggestions_generated: 1,
        },
        201,
      )
    if (pathname === `/tenants/${TENANT}/cash-registers/caisse-a/counts`) {
      if (method === "GET")
        return json({
          counts: [
            ...(state.countCreated
              ? [
                  {
                    id: "count-new",
                    count_date: "2026-12-29",
                    counted_xof: "248000",
                    theoretical_xof: "250000",
                    variance_xof: "-2000",
                    note: null,
                    variance_entry_id:
                      state.varianceStatus === null
                        ? null
                        : "entry-variance-count-new",
                    variance_entry_status: state.varianceStatus,
                    variance_posted_at:
                      state.varianceStatus === "POSTED"
                        ? "2026-12-29T19:00:00Z"
                        : null,
                    created_at: "2026-12-29T18:00:00Z",
                    created_by: "hitl-fictif",
                    warnings: [],
                    document_ids: ["doc-justif-1"],
                  },
                ]
              : []),
            {
              id: "count-1",
              count_date: "2026-12-20",
              counted_xof: "245000",
              theoretical_xof: "250000",
              variance_xof: "-5000",
              note: "Manquant constaté fictif",
              variance_entry_id: null,
              variance_entry_status: null,
              variance_posted_at: null,
              created_at: "2026-12-20T18:00:00Z",
              created_by: "hitl-fictif",
              warnings: [],
              document_ids: [],
            },
          ],
        })
      state.countCreated = true
      return json(
        {
          count: {
            id: "count-new",
            count_date: "2026-12-29",
            counted_xof: "248000",
            theoretical_xof: "250000",
            variance_xof: "-2000",
            note: null,
            variance_entry_id: null,
            variance_entry_status: null,
            variance_posted_at: null,
            created_at: "2026-12-29T18:00:00Z",
            created_by: "hitl-fictif",
            warnings: [],
            document_ids: ["doc-justif-1"],
          },
        },
        201,
      )
    }
    if (
      pathname ===
      `/tenants/${TENANT}/cash-registers/caisse-a/counts/count-new/variance`
    ) {
      state.varianceStatus = "DRAFT"
      return json(
        { count: {}, entry_id: "entry-variance-count-new", status: "DRAFT" },
        201,
      )
    }
    if (
      pathname ===
      `/tenants/${TENANT}/cash-registers/caisse-a/counts/count-new/variance/post`
    ) {
      state.varianceStatus = "POSTED"
      return json({
        count: {},
        entry_id: "entry-variance-count-new",
        status: "POSTED",
      })
    }
    if (
      pathname ===
      `/tenants/${TENANT}/financial-accounts/caisse-a/statement-lines`
    )
      return json({
        lines: [
          {
            id: "l1",
            financial_account_id: "caisse-a",
            document_id: "doc-cahier-1",
            line_no: 1,
            value_date: "2026-12-28",
            label: "Achat fournitures fictif",
            amount_xof: "-30000",
            balance_after_xof: null,
            counterparty: null,
            bank_ref: "CA-001",
            is_fee: false,
            match_status: state.matched ? "MATCHED" : "SUGGESTED",
            matched_entry_id: state.matched ? "e1" : null,
          },
        ],
      })
    if (pathname === `/tenants/${TENANT}/match-suggestions`)
      return json({
        suggestions: [
          {
            id: "s1",
            statement_line_id: "l1",
            candidate_entry_id: "e1",
            score: 9000,
            rule_applied: "AMOUNT_DATE",
            created_at: "2026-12-28T10:00:00Z",
          },
        ],
      })
    if (pathname === `/tenants/${TENANT}/statement-lines/l1/match`) {
      state.matched = true
      return json({ id: "l1", match_status: "MATCHED", matched_entry_id: "e1" })
    }
    if (pathname.startsWith(`/tenants/${TENANT}/cash-registers/caisse-b/`))
      return json({ counts: [] })
    if (
      pathname ===
      `/tenants/${TENANT}/financial-accounts/caisse-b/statement-lines`
    )
      return json({ lines: [] })
    return json({ error: "not found" }, 404)
  })
}

async function assertNoOverflow(page: Page, width: number) {
  const docWidth = await page.evaluate(
    () => document.documentElement.scrollWidth,
  )
  expect(docWidth).toBeLessThanOrEqual(width)
}

test("Caisse fictive 1440 px : cahier, rapprochement, arrêté, capture", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1440, height: 1000 })
  const state: State = {
    matched: false,
    countCreated: false,
    varianceStatus: null,
  }
  await mockApi(page, state)
  await page.goto(`${FRONTEND}/caisse`)
  await expect(
    page.getByRole("heading", { name: "Caisse", exact: true }),
  ).toBeVisible()
  await expect(page.getByText("330 000 XOF")).toBeVisible()

  // Cahier : aperçu puis import.
  await page
    .getByLabel(/Cahier CSV/)
    .fill("date;libelle;montant\n2026-12-29;Encaissement fictif;50000")
  await page.getByRole("button", { name: "Aperçu du cahier" }).click()
  await expect(page.getByText(/Aperçu valide/)).toBeVisible()
  await page.getByRole("button", { name: "Importer le cahier" }).click()
  await expect(page.getByText(/Cahier importé : 1 ligne/)).toBeVisible()

  // Rapprochement de la ligne suggérée.
  await page.getByRole("button", { name: /Achat fournitures fictif/ }).click()
  await expect(page.getByText(/Montant et date proches/)).toBeVisible()
  await page.getByRole("button", { name: "Rapprocher" }).click()
  await expect(page.getByText("Ligne rapprochée.")).toBeVisible()

  // Arrêté avec justificatif, écart, régularisation en deux gestes.
  await page.getByLabel(/Date d'arrêté/).fill("29/12/2026")
  await page.getByLabel(/Espèces comptées/).fill("248000")
  await page.getByLabel(/Justificatifs/).fill("doc-justif-1")
  await page.getByRole("button", { name: "Enregistrer l'arrêté" }).click()
  await expect(page.getByText("Arrêté de caisse enregistré.")).toBeVisible()
  await expect(
    page.getByText(/Justificatifs : doc-justif-1/),
  ).toBeVisible()
  // Deux écarts ouverts (ancien + nouveau) : régulariser le nouveau,
  // premier bouton de la liste (arrêté le plus récent en tête).
  await page
    .getByRole("button", { name: "Créer le brouillon de régularisation" })
    .first()
    .click()
  await expect(
    page.getByText(/Brouillon de régularisation créé/),
  ).toBeVisible()
  await page
    .getByRole("button", { name: "Comptabiliser la régularisation" })
    .click()
  await expect(page.getByText("Régularisation comptabilisée.")).toBeVisible()
  await assertNoOverflow(page, 1440)
  await page.screenshot({
    path: path.resolve(import.meta.dirname, "../../docs/caisse/caisse-1440.png"),
    fullPage: true,
  })
})

test("Caisse fictive mobile 390 puis 320 px : soldes lisibles, capture", async ({
  page,
}) => {
  await page.setViewportSize({ width: 390, height: 844 })
  const state: State = {
    matched: false,
    countCreated: false,
    varianceStatus: null,
  }
  await mockApi(page, state)
  await page.goto(`${FRONTEND}/caisse`)
  await expect(page.getByText("330 000 XOF")).toBeVisible()
  await expect(page.getByText("Cahier — Caisse principale")).toBeVisible()
  await page.getByRole("button", { name: /Achat fournitures fictif/ }).click()
  await expect(page.getByText(/Montant et date proches/)).toBeVisible()
  await assertNoOverflow(page, 390)
  await page.screenshot({
    path: path.resolve(import.meta.dirname, "../../docs/caisse/caisse-390.png"),
    fullPage: true,
  })
  await page.setViewportSize({ width: 320, height: 700 })
  await expect(page.getByText("330 000 XOF")).toBeVisible()
  await assertNoOverflow(page, 320)
})
