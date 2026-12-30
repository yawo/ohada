// WhatsApp #234 dans un vrai navigateur : frontend construit même
// origine, vrai api-server (migrations réelles, SQLite temporaire),
// session navigateur fictive scope settings, adhésions sur deux
// dossiers, connecteur Meta activé en fictif (dossier par défaut =
// dossier A). Ajout d'un numéro rattaché au dossier B, captures
// docs/whatsapp-234/ 1440/390, puis retrait confirmé.
// Rejeu (backend #234 requis) :
//   npx playwright test tests/whatsapp-234.spec.ts
import { execFileSync, spawn, type ChildProcess } from "node:child_process"
import { createHmac, randomUUID } from "node:crypto"
import { mkdirSync, mkdtempSync, rmSync } from "node:fs"
import { createServer as createNetServer } from "node:net"
import { tmpdir } from "node:os"
import path from "node:path"
import { DatabaseSync } from "node:sqlite"
import { expect, test, type BrowserContext } from "@playwright/test"

const repoRoot = path.resolve(import.meta.dirname, "..", "..")
const TENANT_A = "dossier-whatsapp-a-234"
const TENANT_B = "dossier-whatsapp-b-234"
const PHONE = "+22890123456"
const HASH_KEY = "cle-fictive-234-0123456789abcdef"

let apiServer: ChildProcess
let workDir: string
let dbPath: string
let APP = ""

function freePort(): Promise<number> {
  return new Promise((resolve, reject) => {
    const server = createNetServer()
    server.listen(0, "127.0.0.1", () => {
      const address = server.address()
      server.close(() =>
        resolve(typeof address === "object" && address ? address.port : 0),
      )
    })
    server.on("error", reject)
  })
}

async function waitFor(url: string) {
  for (let attempt = 0; attempt < 150; attempt++) {
    try {
      if ((await fetch(url)).ok) return
    } catch { /* pas encore prêt */ }
    await new Promise((resolve) => setTimeout(resolve, 200))
  }
  throw new Error(`serveur injoignable: ${url}`)
}

/** Session navigateur settings + adhésions A (actif) et B. */
function seedOperator(): string {
  const db = new DatabaseSync(dbPath)
  db.exec("PRAGMA busy_timeout = 5000")
  try {
    const now = Math.floor(Date.now() / 1000)
    const identityId = randomUUID()
    const sessionId = `session-whatsapp-fictive-${randomUUID()}`
    const sessionHash = createHmac("sha256", HASH_KEY)
      .update(`browser-session:${sessionId}`)
      .digest("hex")
    db.prepare(
      `INSERT INTO browser_identities
       (id, issuer, subject, tenant_id, actor_id, display_email, scopes,
        disabled_at, created_at, updated_at)
       VALUES (?, 'https://accounts.example.test', ?, ?, 'operatrice-234',
               NULL, 'read,settings', NULL, ?, ?)`,
    ).run(identityId, `sub-234-${identityId}`, TENANT_A, now, now)
    for (const tenantId of [TENANT_A, TENANT_B]) {
      db.prepare(
        `INSERT INTO tenant_memberships
         (identity_id, tenant_id, scopes, is_owner, created_at, disabled_at)
         VALUES (?, ?, 'read,settings', 1, ?, NULL)`,
      ).run(identityId, tenantId, now)
    }
    db.prepare(
      `INSERT INTO browser_sessions
       (id_hash, identity_id, created_at, expires_at, revoked_at,
        last_seen_at, active_tenant_id)
       VALUES (?, ?, ?, ?, NULL, ?, ?)`,
    ).run(sessionHash, identityId, now, now + 3600, now, TENANT_A)
    return sessionId
  } finally {
    db.close()
  }
}

async function setOperatorCookie(context: BrowserContext, sessionId: string) {
  await context.addCookies([{
    name: "__Host-ohada_session",
    value: sessionId,
    domain: "localhost",
    path: "/",
    secure: true,
    httpOnly: true,
    sameSite: "Lax",
  }])
}

test.beforeAll(async () => {
  const apiPort = await freePort()
  APP = `http://localhost:${apiPort}`
  workDir = mkdtempSync(path.join(tmpdir(), "ohada-whatsapp234-"))
  dbPath = path.join(workDir, "whatsapp.db")
  execFileSync("npm", ["run", "build"], {
    cwd: path.join(repoRoot, "frontend"),
    stdio: "inherit",
  })
  execFileSync("cargo", ["build", "-p", "api-server"], {
    cwd: repoRoot,
    stdio: "inherit",
    env: { ...process.env, PATH: `${process.env.HOME}/.cargo/bin:${process.env.PATH}` },
  })
  mkdirSync(path.join(repoRoot, "docs", "whatsapp-234"), { recursive: true })
  apiServer = spawn(path.join(repoRoot, "target", "debug", "api-server"), [], {
    cwd: repoRoot,
    env: {
      ...process.env,
      DATABASE_URL: `sqlite:${dbPath}?mode=rwc`,
      API_BIND_ADDR: `127.0.0.1:${apiPort}`,
      API_TOKEN_HASH_KEY: HASH_KEY,
      API_TENANT_TOKENS:
        `${TENANT_A}@TG:admin:admin:jeton-fictif-234-a;` +
        `${TENANT_B}@TG:admin:admin:jeton-fictif-234-b`,
      FRONTEND_DIST_DIR: path.join(repoRoot, "frontend", "dist"),
      STORAGE_DIR: path.join(workDir, "storage"),
      OHADA_GOOGLE_AUTH_ENABLED: "true",
      GOOGLE_OIDC_ISSUER: "https://accounts.example.test",
      GOOGLE_OIDC_CLIENT_ID: "client-fictif-234",
      GOOGLE_OIDC_CLIENT_SECRET: "secret-fictif-234",
      // Connecteur Meta fictif : dossier par défaut = dossier A,
      // aucun appel sortant dans ce test.
      OHADA_WHATSAPP_META_ENABLED: "true",
      OHADA_WHATSAPP_META_APP_SECRET: "app-secret-fictif-234",
      OHADA_WHATSAPP_META_VERIFY_TOKEN: "verify-token-fictif-234-0123456789",
      OHADA_WHATSAPP_META_ACCESS_TOKEN: "access-token-fictif-234",
      OHADA_WHATSAPP_META_TENANT_ID: TENANT_A,
      OHADA_WHATSAPP_INTAKE_SECRET: "secret-intake-fictif-234-0123456789",
      OHADA_PUBLIC_ORIGIN: APP,
    },
    stdio: "inherit",
    detached: true,
  })
  await waitFor(`${APP}/health`)
})

test.afterAll(async () => {
  if (apiServer?.pid) {
    try { process.kill(-apiServer.pid, "SIGTERM") } catch { apiServer.kill("SIGTERM") }
  }
  rmSync(workDir, { recursive: true, force: true })
})

test("réglages WhatsApp : ajout rattaché au dossier B, captures, retrait", async ({
  page,
  context,
}) => {
  await setOperatorCookie(context, seedOperator())
  await page.setViewportSize({ width: 1440, height: 1000 })
  await page.goto(`${APP}/settings`)
  const heading = page.getByRole("heading", { name: "WhatsApp", exact: true })
  await expect(heading).toBeVisible()
  await expect(page.getByText(/Numéro non enregistré = pièce refusée/)).toBeVisible()
  await expect(page.getByText(/Aucun numéro enregistré/)).toBeVisible()

  // Ajout : numéro E.164 fictif, libellé, dossier B choisi.
  await page.getByLabel("Numéro WhatsApp").fill(PHONE)
  await page.getByLabel("Libellé").fill("Awa fictive")
  await page.getByLabel("Dossier (facultatif)").selectOption(TENANT_B)
  const created = page.waitForResponse(
    (response) =>
      response.url().endsWith("/settings/whatsapp-senders") &&
      response.request().method() === "POST",
  )
  await page.getByRole("button", { name: "Ajouter le numéro" }).click()
  expect((await created).status()).toBe(201)
  await expect(page.getByText(`Numéro ${PHONE} enregistré.`)).toBeVisible()
  await expect(page.getByLabel(`Dossier de ${PHONE}`)).toHaveValue(TENANT_B)

  // Captures 1440 puis 390, carte visible, aucun débordement.
  for (const [width, height] of [[1440, 1000], [390, 900]] as const) {
    await page.setViewportSize({ width, height })
    await page.getByLabel(`Dossier de ${PHONE}`).scrollIntoViewIfNeeded()
    const overflow = await page.evaluate(
      () => document.documentElement.scrollWidth > window.innerWidth,
    )
    expect(overflow).toBe(false)
    await page.screenshot({
      path: path.join(
        repoRoot,
        "docs",
        "whatsapp-234",
        `reglages-whatsapp-${width}.png`,
      ),
    })
  }

  // Retrait avec confirmation inline, liste vide ensuite.
  await page.setViewportSize({ width: 1440, height: 1000 })
  await page.getByRole("button", { name: `Retirer le numéro ${PHONE}` }).click()
  await expect(page.getByText(/Retirer ce numéro \?/)).toBeVisible()
  const removed = page.waitForResponse(
    (response) =>
      response.url().includes("/settings/whatsapp-senders/") &&
      response.request().method() === "DELETE",
  )
  await page
    .getByRole("button", { name: `Confirmer le retrait du numéro ${PHONE}` })
    .click()
  expect((await removed).ok()).toBe(true)
  await expect(page.getByText(/Aucun numéro enregistré/)).toBeVisible()
  await expect(page.getByLabel(`Dossier de ${PHONE}`)).toHaveCount(0)
})
