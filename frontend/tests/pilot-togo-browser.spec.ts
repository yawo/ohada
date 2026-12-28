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
import { randomUUID } from "node:crypto"
import { existsSync, mkdtempSync, readFileSync, readdirSync, rmSync } from "node:fs"
import { createServer } from "node:net"
import { tmpdir } from "node:os"
import path from "node:path"
import { DatabaseSync } from "node:sqlite"
import { expect, test } from "@playwright/test"

// Ports éphémères + nonce par exécution : les réponses de démarrage
// doivent venir des processus lancés par ce test, jamais d'un
// service déjà présent sur un port fixe.
const NONCE = randomUUID()
const TENANT = "pilote-togo"
const TOKEN = `pilote-togo-browser-token-fictif-${NONCE}`
let API = ""
let FRONTEND = ""

async function freePort(): Promise<number> {
  return new Promise((resolve, reject) => {
    const server = createServer()
    server.once("error", reject)
    server.listen(0, "127.0.0.1", () => {
      const address = server.address()
      const port = typeof address === "object" && address ? address.port : 0
      server.close(() => resolve(port))
    })
  })
}

async function assertPortSilent(url: string): Promise<void> {
  let answered = false
  try {
    await fetch(url, { signal: AbortSignal.timeout(1_000) })
    answered = true
  } catch {
    // connexion refusée attendue : rien n'écoute encore
  }
  if (answered) throw new Error(`service déjà présent sur ${url}`)
}
const ACCOUNT_ID = "fa-banque-pilote-togo"
const repoRoot = path.resolve(import.meta.dirname, "..", "..")
const fixtures = path.join(repoRoot, "fixtures", "pilot-togo")

let apiServer: ChildProcess
let vite: ChildProcess
let workDir: string
let dbPath: string
let storageDir: string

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
  const apiPort = await freePort()
  const frontendPort = await freePort()
  API = `http://127.0.0.1:${apiPort}`
  FRONTEND = `http://127.0.0.1:${frontendPort}`
  // Rien ne doit déjà répondre sur ces ports avant le lancement.
  await assertPortSilent(`${API}/healthz`)
  await assertPortSilent(FRONTEND)
  workDir = mkdtempSync(path.join(tmpdir(), "ohada-pilot-browser-"))
  dbPath = path.join(workDir, "pilot.db")
  // Stockage documents dans le même répertoire temporaire que la
  // base : nettoyé avec elle en afterAll.
  storageDir = path.join(workDir, "storage")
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
        PILOT_BROWSER_API_PORT: String(apiPort),
        PILOT_BROWSER_FRONTEND_ORIGIN: FRONTEND,
        PILOT_BROWSER_DB_PATH: dbPath,
        PILOT_BROWSER_STORAGE_DIR: storageDir,
        PILOT_BROWSER_TOKEN: TOKEN,
      },
      stdio: "inherit",
      detached: true,
    },
  )
  vite = spawn(
    "npx",
    ["vite", "--host", "127.0.0.1", "--port", String(frontendPort), "--strictPort"],
    {
      cwd: path.join(repoRoot, "frontend"),
      env: { ...process.env, VITE_API_URL: API },
      stdio: "inherit",
      detached: true,
    },
  )
  await waitFor(`${API}/healthz`, "api-server")
  await waitFor(FRONTEND, "frontend")
  // Identité des processus lancés : seul notre api-server connaît le
  // jeton nonce de cette exécution ; seul notre Vite sert le module
  // de config pointant sur notre origine API éphémère.
  const identity = await apiJson("GET", "/hitl")
  expect(identity.status).toBe(200)
  const foreign = await fetch(`${API}/hitl`, {
    headers: { authorization: "Bearer jeton-etranger" },
  })
  expect(foreign.status).toBe(401)
  const configModule = await (await fetch(`${FRONTEND}/src/api/config.ts`)).text()
  expect(configModule).toContain(API)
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
  // Base et stockage documents nettoyés ensemble, aucun résidu.
  expect(existsSync(workDir)).toBe(false)
  expect(existsSync(storageDir)).toBe(false)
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
  await page.goto(`${FRONTEND}/upload`)
  await page.locator('input[type="file"]').setInputFiles({
    name: "facture-fictive-tg-114.pdf",
    mimeType: "application/pdf",
    buffer: readFileSync(path.join(fixtures, "invoice.pdf.txt")),
  })
  await page.getByRole("button", { name: "Importer la pièce" }).click()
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
  await expect(page.getByText("À valider")).toBeVisible()
  await expect(page.getByText("PENDING_HITL")).toBeVisible()
  await expect(page.getByText("Validation humaine obligatoire")).toBeVisible()
  await expect(page.getByText("Écriture comptabilisée")).toHaveCount(0)
  const approve = page.getByRole("button", { name: "Approuver", exact: true })
  await expect(approve).toBeEnabled()
  await approve.click()

  // Même écriture comptabilisée, audit lié à la même tâche.
  await expect(page.getByText("Comptabilisée").first()).toBeVisible()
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
  await page.goto(`${FRONTEND}/upload`)
  await page.locator('input[type="file"]').setInputFiles({
    name: "releve-fictif-tg-114.pdf",
    mimeType: "application/pdf",
    buffer: readFileSync(path.join(fixtures, "statement.pdf.txt")),
  })
  await page
    .getByLabel(/Compte financier du relevé/)
    .selectOption(ACCOUNT_ID)
  const statementImport = page.waitForResponse(
    (response) =>
      response.request().method() === "POST" &&
      new URL(response.url()).pathname === "/documents",
  )
  await page.getByRole("button", { name: "Importer la pièce" }).click()
  const statementResponse = await statementImport
  expect(statementResponse.status()).toBe(201)
  const statementDocumentId: string = (await statementResponse.json()).document.id
  await expect(page.getByText("Extraction terminée.")).toBeVisible()
  // Le fichier importé est stocké sous le répertoire temporaire.
  const stored = readdirSync(path.join(storageDir, TENANT))
  expect(stored.length).toBeGreaterThan(0)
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
  await page.goto(`${FRONTEND}/upload`)
  await page.locator('input[type="file"]').setInputFiles({
    name: "releve-fictif-tg-114.pdf",
    mimeType: "application/pdf",
    buffer: readFileSync(path.join(fixtures, "statement.pdf.txt")),
  })
  await page
    .getByLabel(/Compte financier du relevé/)
    .selectOption(ACCOUNT_ID)
  const reimport = page.waitForResponse(
    (response) =>
      response.request().method() === "POST" &&
      new URL(response.url()).pathname === "/documents",
  )
  await page.getByRole("button", { name: "Importer la pièce" }).click()
  const reimportResponse = await reimport
  // Refus pour doublon précis : 409, code et document d'origine.
  expect(reimportResponse.status()).toBe(409)
  expect(await reimportResponse.json()).toEqual({
    error: "duplicate document",
    document_id: statementDocumentId,
  })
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
