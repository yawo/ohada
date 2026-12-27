// Navigateur #174 : synchronisation Wave de bout en bout — vrai
// navigateur, vraie API locale (binaire api-server, migrations
// réelles, SQLite temporaire, flag ouvert), seul Wave est simulé
// par un faux serveur 127.0.0.1 (clé fictive). Deux pages, crédit,
// débit, extourne même identifiant avec frais retournés, candidat
// à vérifier 12 chiffres, résumé et carte Réglages, captures
// docs/wave-174/ en 1440 et 320 px, aucun débordement horizontal.
// Rejeu : npx playwright test tests/wave-174.spec.ts
// (prérequis : cargo dans le PATH, npx playwright install chromium).
import { spawn, type ChildProcess } from "node:child_process"
import { randomUUID } from "node:crypto"
import { existsSync, mkdtempSync, rmSync } from "node:fs"
import { createServer, type Server } from "node:http"
import { tmpdir } from "node:os"
import path from "node:path"
import { DatabaseSync } from "node:sqlite"
import { expect, test, type Page } from "@playwright/test"

const NONCE = randomUUID()
const TENANT = "wave-fictif"
const TOKEN = `wave-browser-token-fictif-${NONCE}`
const WAVE_KEY = "cle-fictive-wave-browser"
const repoRoot = path.resolve(import.meta.dirname, "..", "..")
const screenshots = path.join(repoRoot, "docs", "wave-174")

let apiServer: ChildProcess
let vite: ChildProcess
let fakeWave: Server
let workDir: string
let API = ""
let FRONTEND = ""
const waveRequests: string[] = []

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

async function waitFor(url: string, label: string): Promise<void> {
  const deadline = Date.now() + 240_000
  for (;;) {
    try {
      if ((await fetch(url)).ok) return
    } catch {
      // pas encore prêt
    }
    if (Date.now() > deadline) throw new Error(`${label} ne répond pas : ${url}`)
    await new Promise((resolve) => setTimeout(resolve, 400))
  }
}

test.beforeAll(async () => {
  const apiPort = await freePort()
  const frontendPort = await freePort()
  const wavePort = await freePort()
  API = `http://127.0.0.1:${apiPort}`
  FRONTEND = `http://127.0.0.1:${frontendPort}`
  workDir = mkdtempSync(path.join(tmpdir(), "ohada-wave-browser-"))
  const dbPath = path.join(workDir, "wave.db")

  // Faux serveur Wave : contrat documenté, données fictives.
  fakeWave = createServer((request, response) => {
    waveRequests.push(`${request.method} ${request.url} ${request.headers.authorization ?? ""}`)
    const url = new URL(request.url ?? "/", "http://127.0.0.1")
    const page = (items: unknown[], hasNext: boolean, cursor: string | null) =>
      JSON.stringify({ items, page_info: { has_next_page: hasNext, end_cursor: cursor } })
    const movement = (patch: Record<string, unknown>) => ({
      timestamp: "2026-01-15T09:00:00Z",
      currency: "XOF",
      ...patch,
    })
    let body: string
    if (!url.searchParams.has("after")) {
      body = page(
        [
          movement({ transaction_id: "tx-credit", amount: "9900", fee: "100", balance: "19900", counterparty_name: "Nom Fictif" }),
          movement({ timestamp: "2026-01-15T10:00:00Z", transaction_id: "tx-debit", amount: "-5100", fee: "100", balance: "14800" }),
        ],
        true,
        "curseur-browser",
      )
    } else {
      body = page(
        [
          movement({ timestamp: "2026-01-15T11:00:00Z", transaction_id: "tx-credit", amount: "-9900", fee: "-100", balance: "4900", is_reversal: true }),
          movement({ timestamp: "2026-01-15T12:00:00Z", transaction_id: "tx-candidat", amount: "123456789012", fee: "100", balance: "123456793912" }),
        ],
        false,
        null,
      )
    }
    response.writeHead(200, { "content-type": "application/json" })
    response.end(body)
  })
  await new Promise<void>((resolve) => fakeWave.listen(wavePort, "127.0.0.1", resolve))

  apiServer = spawn("cargo", ["run", "-p", "api-server", "--quiet"], {
    cwd: repoRoot,
    env: {
      ...process.env,
      DATABASE_URL: `sqlite:${dbPath}`,
      API_BIND_ADDR: `127.0.0.1:${apiPort}`,
      API_TOKEN_HASH_KEY: `wave-browser-hash-${NONCE}`,
      API_TENANT_TOKENS: `${TENANT}@CI:browser:read,hitl,settings:${TOKEN}`,
      CORS_ALLOWED_ORIGINS: FRONTEND,
      STORAGE_DIR: path.join(workDir, "storage"),
      OHADA_WAVE_ENABLED: "true",
      OHADA_WAVE_API_KEY: WAVE_KEY,
      OHADA_WAVE_BASE_URL: `http://127.0.0.1:${wavePort}`,
    },
    stdio: "ignore",
    detached: true,
  })
  vite = spawn(
    "npx",
    ["vite", "--host", "127.0.0.1", "--port", String(frontendPort), "--strictPort"],
    {
      cwd: path.join(repoRoot, "frontend"),
      env: { ...process.env, VITE_API_URL: API },
      stdio: "ignore",
      detached: true,
    },
  )
  await waitFor(`${API}/healthz`, "api-server")
  await waitFor(FRONTEND, "frontend")

  // Identité du processus lancé : seul notre serveur connaît le
  // jeton nonce de cette exécution.
  const identity = await fetch(`${API}/me`, {
    headers: { authorization: `Bearer ${TOKEN}` },
  })
  expect(identity.status).toBe(200)
  const foreign = await fetch(`${API}/me`, {
    headers: { authorization: "Bearer jeton-etranger" },
  })
  expect(foreign.status).toBe(401)

  // Fixtures fictives : compte Wave + ligne fichier sans référence
  // (candidate non prouvée du mouvement 12 chiffres).
  const db = new DatabaseSync(dbPath)
  try {
    db.exec(
      `INSERT INTO journal_codes (tenant_id, code, label, kind)
       VALUES ('${TENANT}', 'MM', 'Journal Mobile Money', 'MOBILE_MONEY');
       INSERT INTO financial_accounts
       (id, tenant_id, kind, label, mm_operator, ledger_account_code, journal_code, is_active, created_at)
       VALUES ('fa-wave', '${TENANT}', 'MOBILE_MONEY', 'Wave entreprise', 'WAVE', '552', 'MM', 1, 'now');
       INSERT INTO source_documents
       (id, tenant_id, channel, storage_uri, sha256, mime_type, received_at, doc_type, triage_status, mm_operator, financial_account_id)
       VALUES ('doc-fichier', '${TENANT}', 'MOBILE_MONEY_STATEMENT', 'internal://fichier-fictif', 'sha-fichier-fictif', 'application/pdf', 'now', 'MOBILE_MONEY_STATEMENT', 'ACCEPTED', 'WAVE', 'fa-wave');
       INSERT INTO statement_lines
       (id, tenant_id, financial_account_id, document_id, line_no, value_date, label, amount_xof, bank_ref, is_fee, match_status, created_at)
       VALUES ('sl-fichier', '${TENANT}', 'fa-wave', 'doc-fichier', 1, '2026-01-15', 'Ligne fichier fictive', 123456789012, NULL, 0, 'UNMATCHED', 'now');`,
    )
  } finally {
    db.close()
  }
})

test.afterAll(async () => {
  for (const child of [apiServer, vite]) {
    if (child?.pid) process.kill(-child.pid, "SIGTERM")
  }
  await new Promise<void>((resolve) => fakeWave.close(() => resolve()))
  rmSync(workDir, { recursive: true, force: true })
  expect(existsSync(workDir)).toBe(false)
})

async function openApp(page: Page, route: string) {
  await page.addInitScript(
    ({ token, baseUrl }) => {
      localStorage.setItem("ohada.apiConfig", JSON.stringify({ token, baseUrl }))
    },
    { token: TOKEN, baseUrl: API },
  )
  await page.goto(`${FRONTEND}${route}`)
}

async function expectNoHorizontalOverflow(page: Page) {
  const overflow = await page.evaluate(() => {
    const root = document.scrollingElement
    return root ? root.scrollWidth - root.clientWidth : 0
  })
  expect(overflow).toBeLessThanOrEqual(0)
}

test("synchronisation Wave réelle locale, résumé, candidats, captures 1440/320", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 1000 })
  await openApp(page, "/reconciliation")
  await expect(page.getByRole("heading", { name: "Rapprochement bancaire" })).toBeVisible()
  await page.getByLabel("Compte financier").selectOption("fa-wave")
  const panel = page.getByRole("region", { name: "Synchroniser Wave" })
  await expect(panel).toBeVisible()
  await panel.getByLabel("Du").fill("15/01/2026")
  await panel.getByLabel("Au").fill("15/01/2026")
  await panel.getByRole("button", { name: "Synchroniser" }).click()
  await expect(panel.getByText(/3 importés, 0 déjà présent, 1 à vérifier/)).toBeVisible()
  await expect(panel.getByText(/n'ajoute aucune ligne proposée/)).toBeVisible()
  await expect(panel.getByText(/Ligne fichier possible sans référence prouvée/)).toBeVisible()
  // Lignes importées dans le rapprochement existant, frais séparés.
  await expect(page.getByRole("button", { name: /Wave extourne/ })).toBeVisible()
  await expect(page.getByRole("button", { name: /Wave frais/ }).first()).toBeVisible()
  // Aucune clé, aucune contrepartie à l'écran ; le faux Wave a bien
  // reçu les deux pages avec la clé fictive en Bearer.
  const content = await page.content()
  expect(content).not.toContain(WAVE_KEY)
  expect(content).not.toContain("Nom Fictif")
  expect(waveRequests).toHaveLength(2)
  expect(waveRequests[0]).toContain("GET /v1/transactions?date=2026-01-15")
  expect(waveRequests[1]).toContain("after=curseur-browser")
  expect(waveRequests.every((request) => request.endsWith(`Bearer ${WAVE_KEY}`))).toBe(true)

  await panel.scrollIntoViewIfNeeded()
  await expectNoHorizontalOverflow(page)
  await page.screenshot({ path: path.join(screenshots, "rapprochement-wave-1440.png") })
  await page.setViewportSize({ width: 320, height: 800 })
  await panel.scrollIntoViewIfNeeded()
  await expectNoHorizontalOverflow(page)
  await page.screenshot({ path: path.join(screenshots, "rapprochement-wave-320.png") })

  // Carte Réglages : flag, compte relié, dernière synchro, go/no-go.
  await page.setViewportSize({ width: 1440, height: 1000 })
  await openApp(page, "/settings")
  const card = page.getByRole("region", { name: "Wave" })
  await expect(card.getByText(/activée et configurée/)).toBeVisible()
  await expect(card.getByText("Wave entreprise", { exact: true })).toBeVisible()
  await expect(card.getByText(/Dernière synchronisation réussie/)).toBeVisible()
  await expect(card.getByText(/go\/no-go/)).toBeVisible()
  await card.scrollIntoViewIfNeeded()
  await expectNoHorizontalOverflow(page)
  await page.screenshot({ path: path.join(screenshots, "reglages-wave-1440.png") })
  await page.setViewportSize({ width: 320, height: 800 })
  await card.scrollIntoViewIfNeeded()
  await expectNoHorizontalOverflow(page)
  await page.screenshot({ path: path.join(screenshots, "reglages-wave-320.png") })
})
