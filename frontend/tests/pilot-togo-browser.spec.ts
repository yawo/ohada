// Pilote Togo (#114) dans un vrai navigateur, connecté au vrai
// serveur d'API local. Données 100 % fictives
// (fixtures/pilot-togo/). Seuls l'OCR et l'IA sont simulés, aux
// frontières providers du harnais Rust test-only
// `pilot_togo_browser_server` ; l'API OHADA n'est jamais simulée :
// vrai routeur, vrais handlers, migrations réelles, SQLite
// temporaire. Le binaire de production ne peut pas servir ce
// parcours en local (legacy : entry stage différé, aucune tâche
// HITL ; Vertex : endpoints Google codés en dur) — voir README du
// scénario. Rejeu : `npm run test:browser` depuis frontend/
// (prérequis une fois : `npx playwright install chromium`).

import { spawn, type ChildProcess } from "node:child_process"
import { mkdtempSync, readFileSync, rmSync } from "node:fs"
import { tmpdir } from "node:os"
import path from "node:path"
import { DatabaseSync } from "node:sqlite"
import { expect, test } from "@playwright/test"

const API = "http://127.0.0.1:3100"
const FRONTEND = "http://127.0.0.1:5173"
const TENANT = "pilote-togo"
const TOKEN = "pilote-togo-browser-token-fictif"
const ACCOUNT_ID = "fa-banque-pilote-togo"
const repoRoot = path.resolve(import.meta.dirname, "..", "..")
const fixtures = path.join(repoRoot, "fixtures", "pilot-togo")

let apiServer: ChildProcess
let vite: ChildProcess
let workDir: string
let dbPath: string

async function waitFor(url: string, label: string): Promise<void> {
  const deadline = Date.now() + 240_000
  for (;;) {
    try {
      const response = await fetch(url)
      if (response.ok) return
    } catch {
      // pas encore prêt
    }
    if (Date.now() > deadline) throw new Error(`${label} ne répond pas : ${url}`)
    await new Promise((resolve) => setTimeout(resolve, 500))
  }
}

async function apiJson(
  method: string,
  route: string,
  body?: unknown,
): Promise<{ status: number; json: any }> {
  const response = await fetch(`${API}${route}`, {
    method,
    headers: {
      authorization: `Bearer ${TOKEN}`,
      ...(body === undefined ? {} : { "content-type": "application/json" }),
    },
    body: body === undefined ? undefined : JSON.stringify(body),
  })
  const text = await response.text()
  return { status: response.status, json: text ? JSON.parse(text) : null }
}

function dbCount(sql: string, ...params: string[]): number {
  const db = new DatabaseSync(dbPath, { readOnly: true })
  try {
    const row = db.prepare(sql).get(...params) as { n: number }
    return row.n
  } finally {
    db.close()
  }
}

test.beforeAll(async () => {
  workDir = mkdtempSync(path.join(tmpdir(), "ohada-pilot-browser-"))
  dbPath = path.join(workDir, "pilot.db")
  apiServer = spawn(
    "cargo",
    [
      "test", "-p", "api-server", "--lib", "tests::pilot_togo_browser_server",
      "--", "--ignored", "--exact", "--nocapture",
    ],
    {
      cwd: repoRoot,
      env: {
        ...process.env,
        PILOT_BROWSER_API_PORT: "3100",
        PILOT_BROWSER_FRONTEND_ORIGIN: FRONTEND,
        PILOT_BROWSER_DB_PATH: dbPath,
      },
      stdio: "inherit",
      detached: true,
    },
  )
  vite = spawn(
    "npx",
    ["vite", "--host", "127.0.0.1", "--port", "5173", "--strictPort"],
    {
      cwd: path.join(repoRoot, "frontend"),
      env: { ...process.env, VITE_API_URL: API },
      stdio: "inherit",
      detached: true,
    },
  )
  await waitFor(`${API}/healthz`, "api-server")
  await waitFor(FRONTEND, "frontend")
})

test.afterAll(async () => {
  for (const child of [vite, apiServer]) {
    if (child?.pid) {
      try {
        process.kill(-child.pid, "SIGTERM")
      } catch {
        child.kill("SIGTERM")
      }
    }
  }
  rmSync(workDir, { recursive: true, force: true })
})

test("pilote Togo : facture approuvée puis relevé rapproché, sans doublon", async ({ page }) => {
  await page.addInitScript(
    ([token, api]) => {
      localStorage.setItem("ohada.apiToken", token)
      localStorage.setItem("ohada.apiBaseUrl", api)
    },
    [TOKEN, API],
  )

  // Paiement fictif de la #126, comptabilisé via la vraie API :
  // c'est lui que le relevé devra proposer, pas la facture.
  const paymentBody = JSON.parse(
    readFileSync(path.join(fixtures, "payment-entry.json"), "utf8"),
  )
  const payment = await apiJson(
    "POST",
    `/tenants/${TENANT}/journal-entries`,
    paymentBody,
  )
  expect(payment.status).toBe(201)
  expect(payment.json.status).toBe("POSTED")
  const paymentEntryId: string = payment.json.id

  // 1. Import de la facture depuis l'interface.
  await page.goto("/upload")
  await page.locator('input[type="file"]').setInputFiles({
    name: "facture-fictive-tg-114.pdf",
    mimeType: "application/pdf",
    buffer: readFileSync(path.join(fixtures, "invoice.pdf.txt")),
  })
  await page.getByRole("button", { name: "Envoyer la pièce" }).click()
  await expect(
    page.getByText("Proposition envoyée en validation humaine."),
  ).toBeVisible()
  await expect(
    page.getByText("Écriture proposée (à valider, non comptabilisée)"),
  ).toBeVisible()

  // Aucune écriture de facture comptabilisée avant « Approuver » :
  // seule l'écriture de paiement semée est POSTED.
  const entriesBefore = await apiJson(
    "GET",
    `/tenants/${TENANT}/journal-entries`,
  )
  const postedBefore = entriesBefore.json.entries.filter(
    (entry: any) => entry.status === "POSTED",
  )
  expect(postedBefore.map((entry: any) => entry.id)).toEqual([paymentEntryId])
  const pending = entriesBefore.json.entries.filter(
    (entry: any) => entry.status === "PENDING_HITL",
  )
  expect(pending).toHaveLength(1)
  const invoiceEntryId: string = pending[0].id

  // 2. Revue HITL dans l'interface, clic « Approuver ».
  await page.getByRole("link", { name: "Ouvrir la file HITL" }).click()
  await page.getByRole("button", { name: "Revoir" }).click()
  await expect(page.getByText("statut PENDING_HITL")).toBeVisible()
  await expect(page.getByText(/HUMAN_VALIDATION_REQUIRED/)).toBeVisible()
  await expect(page.getByText("Écriture comptabilisée")).toHaveCount(0)
  const approve = page.getByRole("button", { name: "Approuver", exact: true })
  await expect(approve).toBeEnabled()
  await approve.click()

  // Même écriture comptabilisée, audit lié à la même tâche.
  await expect(page.getByText("statut POSTED")).toBeVisible()
  await expect(
    page.getByText(`écriture ${invoiceEntryId} → POSTED`),
  ).toBeVisible()
  await expect(page.getByText(/SEND_TO_HITL ·/)).toBeVisible()
  await expect(page.getByText(/APPROVE ·/)).toBeVisible()

  const entriesAfter = await apiJson(
    "GET",
    `/tenants/${TENANT}/journal-entries`,
  )
  const postedAfter = entriesAfter.json.entries.filter(
    (entry: any) => entry.status === "POSTED",
  )
  expect(postedAfter.map((entry: any) => entry.id).sort()).toEqual(
    [invoiceEntryId, paymentEntryId].sort(),
  )
  const tasks = await apiJson("GET", "/hitl")
  expect(tasks.json.tasks).toHaveLength(0)

  // 3. Import du relevé depuis l'interface, compte financier choisi.
  await page.goto("/upload")
  await page.locator('input[type="file"]').setInputFiles({
    name: "releve-fictif-tg-114.pdf",
    mimeType: "application/pdf",
    buffer: readFileSync(path.join(fixtures, "statement.pdf.txt")),
  })
  await page
    .getByLabel(/Compte financier du relevé/)
    .selectOption(ACCOUNT_ID)
  await page.getByRole("button", { name: "Envoyer la pièce" }).click()
  await expect(page.getByText("Extraction terminée.")).toBeVisible()
  await page.getByRole("link", { name: /Voir les lignes de relevé/ }).click()

  // L'application propose le paiement, sans injection : suggestion
  // générée à l'import, ligne pas encore rapprochée.
  const linesBefore = await apiJson(
    "GET",
    `/tenants/${TENANT}/financial-accounts/${ACCOUNT_ID}/statement-lines`,
  )
  expect(linesBefore.json.lines).toHaveLength(1)
  const line = linesBefore.json.lines[0]
  expect(line.amount_xof).toBe("-118000")
  expect(line.match_status).toBe("SUGGESTED")
  expect(line.matched_entry_id).toBeNull()
  const suggestions = await apiJson(
    "GET",
    `/tenants/${TENANT}/match-suggestions?statement_line_id=${line.id}`,
  )
  expect(suggestions.json.suggestions).toHaveLength(1)
  expect(suggestions.json.suggestions[0].candidate_entry_id).toBe(
    paymentEntryId,
  )
  const suggestionId: string = suggestions.json.suggestions[0].id
  expect(
    dbCount(
      "SELECT COUNT(*) AS n FROM audit_log WHERE tenant_id = ? AND action = 'MATCH' AND entity_id = ?",
      TENANT,
      line.id,
    ),
  ).toBe(0)

  // Confirmation dans l'interface.
  await page
    .getByRole("button", { name: /Paiement facture fictive/ })
    .click()
  await expect(page.getByText(`Écriture ${paymentEntryId}`).first()).toBeVisible()
  await page.getByRole("button", { name: "Rapprocher", exact: true }).click()
  await expect(page.getByText("Rapprochée", { exact: true }).first()).toBeVisible()

  const linesAfter = await apiJson(
    "GET",
    `/tenants/${TENANT}/financial-accounts/${ACCOUNT_ID}/statement-lines`,
  )
  expect(linesAfter.json.lines).toHaveLength(1)
  expect(linesAfter.json.lines[0].match_status).toBe("MATCHED")
  expect(linesAfter.json.lines[0].matched_entry_id).toBe(paymentEntryId)
  expect(linesAfter.json.lines[0].amount_xof).toBe("-118000")
  expect(
    dbCount(
      "SELECT COUNT(*) AS n FROM audit_log WHERE tenant_id = ? AND action = 'MATCH' AND entity_id = ?",
      TENANT,
      line.id,
    ),
  ).toBe(1)

  // 4. Rejeu : réimport du relevé et re-confirmation, aucun doublon.
  await page.goto("/upload")
  await page.locator('input[type="file"]').setInputFiles({
    name: "releve-fictif-tg-114.pdf",
    mimeType: "application/pdf",
    buffer: readFileSync(path.join(fixtures, "statement.pdf.txt")),
  })
  await page
    .getByLabel(/Compte financier du relevé/)
    .selectOption(ACCOUNT_ID)
  await page.getByRole("button", { name: "Envoyer la pièce" }).click()
  await expect(page.getByRole("alert")).toBeVisible()

  const reconfirm = await apiJson(
    "POST",
    `/tenants/${TENANT}/statement-lines/${line.id}/match`,
    { suggestion_id: suggestionId },
  )
  expect(reconfirm.status).toBe(409)

  const linesFinal = await apiJson(
    "GET",
    `/tenants/${TENANT}/financial-accounts/${ACCOUNT_ID}/statement-lines`,
  )
  expect(linesFinal.json.lines).toHaveLength(1)
  expect(linesFinal.json.lines[0].match_status).toBe("MATCHED")
  expect(linesFinal.json.lines[0].amount_xof).toBe("-118000")
  const suggestionsFinal = await apiJson(
    "GET",
    `/tenants/${TENANT}/match-suggestions?statement_line_id=${line.id}`,
  )
  expect(suggestionsFinal.json.suggestions).toHaveLength(1)
  expect(
    dbCount(
      "SELECT COUNT(*) AS n FROM audit_log WHERE tenant_id = ? AND action = 'MATCH' AND entity_id = ?",
      TENANT,
      line.id,
    ),
  ).toBe(1)
  const entriesFinal = await apiJson(
    "GET",
    `/tenants/${TENANT}/journal-entries`,
  )
  expect(
    entriesFinal.json.entries.filter(
      (entry: any) => entry.status === "POSTED",
    ),
  ).toHaveLength(2)
})
