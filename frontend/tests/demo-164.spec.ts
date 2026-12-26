// Lien de démo à usage unique #164 dans un vrai navigateur :
// Chromium réel, frontend construit servi même origine par le vrai
// api-server (migrations réelles, SQLite temporaire), invitation
// fictive insérée en base (HMAC, comme scripts/demo_link.py).
// Rejeu : `npm run test:browser` depuis frontend/.

import { execFileSync, spawn, type ChildProcess } from "node:child_process"
import { createHmac, randomUUID } from "node:crypto"
import { mkdtempSync, rmSync } from "node:fs"
import { createServer as createNetServer } from "node:net"
import { tmpdir } from "node:os"
import path from "node:path"
import { DatabaseSync } from "node:sqlite"
import { expect, test } from "@playwright/test"

const repoRoot = path.resolve(import.meta.dirname, "..", "..")
const TENANT = "tenant-demo-164"
const HASH_KEY = "cle-fictive-164-0123456789abcdef"
const CODE = "code-demo-fictif-164-0123456789abcdef"

let apiServer: ChildProcess
let workDir: string
let dbPath: string
let APP = ""

function freePort(): Promise<number> {
  return new Promise((resolve, reject) => {
    const server = createNetServer()
    server.listen(0, "127.0.0.1", () => {
      const address = server.address()
      const port = typeof address === "object" && address ? address.port : 0
      server.close(() => resolve(port))
    })
    server.on("error", reject)
  })
}

async function waitFor(url: string) {
  for (let attempt = 0; attempt < 100; attempt++) {
    try {
      const response = await fetch(url)
      if (response.ok) return
    } catch {
      // pas encore prêt
    }
    await new Promise((resolve) => setTimeout(resolve, 200))
  }
  throw new Error(`serveur injoignable: ${url}`)
}

function issueInvitation(code: string): string {
  const db = new DatabaseSync(dbPath)
  try {
    const now = Math.floor(Date.now() / 1000)
    const invitationId = randomUUID()
    const identityId = randomUUID()
    const codeHash = createHmac("sha256", HASH_KEY)
      .update(`demo-code:${code}`)
      .digest("hex")
    db.prepare(
      `INSERT INTO browser_identities
       (id, issuer, subject, tenant_id, actor_id, display_email, scopes,
        disabled_at, created_at, updated_at)
       VALUES (?, 'ohada-demo', ?, ?, 'demo', NULL, 'read', NULL, ?, ?)`,
    ).run(identityId, invitationId, TENANT, now, now)
    db.prepare(
      `INSERT INTO demo_invitations
       (id, code_hash, tenant_id, identity_id, created_at, expires_at,
        consumed_at, revoked_at, session_id_hash)
       VALUES (?, ?, ?, ?, ?, ?, NULL, NULL, NULL)`,
    ).run(invitationId, codeHash, TENANT, identityId, now, now + 900)
    return invitationId
  } finally {
    db.close()
  }
}

function consumedAt(invitationId: string): unknown {
  const db = new DatabaseSync(dbPath)
  try {
    const row = db
      .prepare("SELECT consumed_at FROM demo_invitations WHERE id = ?")
      .get(invitationId) as { consumed_at: unknown }
    return row.consumed_at
  } finally {
    db.close()
  }
}

test.beforeAll(async () => {
  const apiPort = await freePort()
  APP = `http://localhost:${apiPort}`
  workDir = mkdtempSync(path.join(tmpdir(), "ohada-demo164-"))
  dbPath = path.join(workDir, "demo.db")
  execFileSync("npm", ["run", "build"], {
    cwd: path.join(repoRoot, "frontend"),
    stdio: "inherit",
  })
  execFileSync("cargo", ["build", "-p", "api-server"], {
    cwd: repoRoot,
    stdio: "inherit",
    env: {
      ...process.env,
      PATH: `${process.env.HOME}/.cargo/bin:${process.env.PATH}`,
    },
  })
  apiServer = spawn(path.join(repoRoot, "target", "debug", "api-server"), [], {
    cwd: repoRoot,
    env: {
      ...process.env,
      DATABASE_URL: `sqlite:${dbPath}?mode=rwc`,
      API_BIND_ADDR: `127.0.0.1:${apiPort}`,
      API_TOKEN_HASH_KEY: HASH_KEY,
      API_TENANT_TOKENS: `${TENANT}@TG:admin:admin:jeton-fictif-164`,
      FRONTEND_DIST_DIR: path.join(repoRoot, "frontend", "dist"),
      STORAGE_DIR: path.join(workDir, "storage"),
      OHADA_DEMO_LINK_ENABLED: "true",
      OHADA_DEMO_TENANT_IDS: TENANT,
      OHADA_PUBLIC_ORIGIN: APP,
    },
    stdio: "inherit",
    detached: true,
  })
  await waitFor(`${APP}/health`)
})

test.afterAll(async () => {
  if (apiServer?.pid) {
    try {
      process.kill(-apiServer.pid, "SIGTERM")
    } catch {
      apiServer.kill("SIGTERM")
    }
  }
  rmSync(workDir, { recursive: true, force: true })
})

test("atterrissage nettoie l'URL, GET ne consomme pas, POST ouvre en lecture", async ({
  page,
  context,
}) => {
  const invitationId = issueInvitation(CODE)
  const requestUrls: string[] = []
  page.on("request", (request) => requestUrls.push(request.url()))
  const consoleTexts: string[] = []
  page.on("console", (message) => consoleTexts.push(message.text()))

  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto(`${APP}/connexion/demo#code=${CODE}`)
  await expect(
    page.getByRole("heading", { name: "Démonstration OHADA" }),
  ).toBeVisible()
  // Fragment retiré immédiatement, code absent du DOM/stockage.
  expect(page.url()).toBe(`${APP}/connexion/demo`)
  expect(await page.content()).not.toContain(CODE)
  const storage = await page.evaluate(() =>
    JSON.stringify({ ...localStorage, ...sessionStorage }),
  )
  expect(storage).not.toContain(CODE)
  expect(requestUrls.some((url) => url.includes(CODE))).toBe(false)
  expect(consoleTexts.join("\n")).not.toContain(CODE)
  // Chargement seul : rien consommé.
  expect(consumedAt(invitationId)).toBeNull()
  await page.screenshot({ path: "../docs/demo-164/atterrissage-1440.png" })
  await page.setViewportSize({ width: 390, height: 844 })
  await page.screenshot({ path: "../docs/demo-164/atterrissage-390.png" })
  await page.setViewportSize({ width: 320, height: 700 })
  await page.screenshot({ path: "../docs/demo-164/atterrissage-320.png" })
  await page.setViewportSize({ width: 1440, height: 900 })

  await page.getByRole("button", { name: "Ouvrir la démo" }).click()
  await expect(page.getByText(TENANT).first()).toBeVisible()
  expect(page.url()).toBe(`${APP}/`)
  expect(consumedAt(invitationId)).not.toBeNull()
  const me = await page.evaluate(async () => {
    const response = await fetch("/me", { credentials: "include" })
    return response.json()
  })
  expect(me.tenant_id).toBe(TENANT)
  expect(me.scopes).toEqual(["read"])
  expect(me.auth_method).toBe("demo_session")
  // Écriture refusée en session démo.
  const writeStatus = await page.evaluate(async () => {
    const meResponse = await fetch("/me", { credentials: "include" })
    const meBody = await meResponse.json()
    const response = await fetch(`/tenants/${meBody.tenant_id}/settings`, {
      method: "PATCH",
      credentials: "include",
      headers: {
        "content-type": "application/json",
        "x-ohada-csrf": meBody.csrf_token,
      },
      body: JSON.stringify({ hitl_threshold_xof: "1" }),
    })
    return response.status
  })
  expect(writeStatus).toBe(403)

  // Session active : un second lien ne remplace rien, non consommé.
  const secondId = issueInvitation(`${CODE}-bis`)
  await page.goto(`${APP}/connexion/demo#code=${CODE}-bis`)
  await expect(page.getByText("Une session est déjà active")).toBeVisible()
  expect(consumedAt(secondId)).toBeNull()

  // Même lien déjà consommé, contexte neuf : refus générique.
  const fresh = await context.browser()!.newContext()
  const freshPage = await fresh.newPage()
  await freshPage.goto(`${APP}/connexion/demo#code=${CODE}`)
  await freshPage.getByRole("button", { name: "Ouvrir la démo" }).click()
  await expect(
    freshPage.getByText("Ce lien ne peut plus ouvrir la démo"),
  ).toBeVisible()
  expect(await freshPage.content()).not.toContain(CODE)
  await fresh.close()
})

test("lien mal formé et rechargement avant confirmation", async ({ page }) => {
  await page.goto(`${APP}/connexion/demo#code=???`)
  await expect(page.getByText("Lien incomplet ou déjà ouvert")).toBeVisible()
  const invitationId = issueInvitation(`${CODE}-reload`)
  await page.goto(`${APP}/connexion/demo#code=${CODE}-reload`)
  await expect(
    page.getByRole("button", { name: "Ouvrir la démo" }),
  ).toBeVisible()
  await page.reload()
  await expect(page.getByText("Lien incomplet ou déjà ouvert")).toBeVisible()
  expect(consumedAt(invitationId)).toBeNull()
})

test("retour Google déconnecté : URL vide navigateur ne bloque pas la démo", async ({
  page,
}) => {
  const invitationId = issueInvitation(`${CODE}-google`)
  await page.goto(`${APP}/connexion`)
  // État laissé par activateBrowserMode + déconnexion : mode
  // navigateur, URL vide interne, aucun jeton, aucune session.
  await page.evaluate(() =>
    localStorage.setItem(
      "ohada.apiConfig",
      JSON.stringify({ token: null, baseUrl: "", mode: "browser" }),
    ),
  )
  await page.goto(`${APP}/connexion/demo#code=${CODE}-google`)
  const button = page.getByRole("button", { name: "Ouvrir la démo" })
  await expect(button).toBeEnabled()
  await button.click()
  await expect(page.getByText(TENANT).first()).toBeVisible()
  expect(consumedAt(invitationId)).not.toBeNull()
})

test("deux onglets : config manuelle pendant l'échange jamais effacée", async ({
  page,
  context,
}) => {
  const invitationId = issueInvitation(`${CODE}-onglets`)
  let releaseExchange!: () => void
  const exchangeHeld = new Promise<void>((resolve) => {
    releaseExchange = resolve
  })
  let exchangeStarted!: () => void
  const started = new Promise<void>((resolve) => {
    exchangeStarted = resolve
  })
  await page.route("**/auth/demo/exchange", async (route) => {
    exchangeStarted()
    await exchangeHeld
    await route.continue()
  })
  await page.goto(`${APP}/connexion/demo#code=${CODE}-onglets`)
  await page.getByRole("button", { name: "Ouvrir la démo" }).click()
  await started
  // Autre onglet, même contexte : enregistrement manuel pendant
  // que l'échange est en vol.
  const other = await context.newPage()
  await other.goto(`${APP}/connexion`)
  await other.evaluate(() =>
    localStorage.setItem(
      "ohada.apiConfig",
      JSON.stringify({
        token: "jeton-manuel-autre-onglet",
        baseUrl: "https://api.example.test",
        mode: "manual",
      }),
    ),
  )
  releaseExchange()
  // Laisser la réponse revenir et le basculement gardé décider.
  await page.waitForTimeout(1500)
  const stored = await page.evaluate(() =>
    localStorage.getItem("ohada.apiConfig"),
  )
  expect(stored).toContain("jeton-manuel-autre-onglet")
  expect(stored).toContain("https://api.example.test")
  // Pas de redirection accueil sous identité démo, pas de cache
  // de l'ancienne identité : l'onglet reste sur la démo bloquée
  // par la session/configuration conservée.
  expect(page.url()).toBe(`${APP}/connexion/demo`)
  expect(consumedAt(invitationId)).not.toBeNull()
  await other.close()
})
