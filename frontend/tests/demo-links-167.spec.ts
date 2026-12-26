// Liens de démo #167 dans un vrai navigateur : frontend construit
// même origine, vrai api-server (migrations réelles, SQLite
// temporaire), opérateur Google fictif habilité en base, tenant
// actif distinct de la cible fictive. Aucune trace/capture/vidéo :
// un lien valide ne doit jamais y figurer, ni dans les logs.
import { execFileSync, spawn, type ChildProcess } from "node:child_process"
import { createHmac, randomUUID } from "node:crypto"
import { mkdtempSync, rmSync } from "node:fs"
import { createServer as createNetServer } from "node:net"
import { tmpdir } from "node:os"
import path from "node:path"
import { DatabaseSync } from "node:sqlite"
import { expect, test, type BrowserContext, type Page } from "@playwright/test"

test.use({ trace: "off", screenshot: "off", video: "off" })

const repoRoot = path.resolve(import.meta.dirname, "..", "..")
const OPERATOR_TENANT = "tenant-operateur-167"
const DEMO_TENANT = "tenant-demo-fictif-avec-un-identifiant-tres-long-167"
const HASH_KEY = "cle-fictive-167-0123456789abcdef"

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

function seedOperator(actor: string): string {
  const db = new DatabaseSync(dbPath)
  db.exec("PRAGMA busy_timeout = 5000")
  try {
    const now = Math.floor(Date.now() / 1000)
    const identityId = randomUUID()
    const sessionId = `session-operateur-fictive-${randomUUID()}`
    const sessionHash = createHmac("sha256", HASH_KEY)
      .update(`browser-session:${sessionId}`)
      .digest("hex")
    db.prepare(
      `INSERT INTO browser_identities
       (id, issuer, subject, tenant_id, actor_id, display_email, scopes,
        disabled_at, created_at, updated_at)
       VALUES (?, 'https://accounts.example.test', ?, ?, ?, NULL,
               'read,settings', NULL, ?, ?)`,
    ).run(identityId, `sub-${actor}-${identityId}`, OPERATOR_TENANT, actor, now, now)
    db.prepare(
      `INSERT INTO browser_sessions
       (id_hash, identity_id, created_at, expires_at, revoked_at, last_seen_at)
       VALUES (?, ?, ?, ?, NULL, ?)`,
    ).run(sessionHash, identityId, now, now + 3600, now)
    db.prepare(
      `INSERT INTO demo_link_operators
       (identity_id, disabled_at, created_at, updated_at)
       VALUES (?, NULL, ?, ?)`,
    ).run(identityId, now, now)
    db.prepare(
      `INSERT INTO demo_link_operator_targets
       (identity_id, tenant_id, created_at) VALUES (?, ?, ?)`,
    ).run(identityId, DEMO_TENANT, now)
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

async function openSettings(page: Page) {
  await page.goto(`${APP}/settings`)
  await expect(page.getByRole("heading", { name: "Liens de démo" })).toBeVisible()
}

async function meOf(page: Page) {
  return page.evaluate(async () => {
    const response = await fetch("/me", { credentials: "include" })
    return { status: response.status, body: await response.json().catch(() => null) }
  })
}

/** Retient la réponse d'émission après traitement serveur. */
async function holdIssue(page: Page) {
  let release!: () => void
  const held = new Promise<void>((resolve) => { release = resolve })
  let started!: () => void
  const startedPromise = new Promise<void>((resolve) => { started = resolve })
  let capturedLink = ""
  await page.route("**/settings/demo-links", async (route) => {
    if (route.request().method() !== "POST") return route.continue()
    const response = await route.fetch()
    capturedLink = ((await response.json()) as { link: string }).link
    started()
    await held
    await route.fulfill({
      status: response.status(),
      headers: response.headers(),
      body: JSON.stringify({
        invitation_id: "retenue",
        tenant_id: DEMO_TENANT,
        kind: "disposable",
        link: capturedLink,
        expires_at: Math.floor(Date.now() / 1000) + 900,
        session_ttl_seconds: 3600,
      }),
    })
  })
  return {
    started: startedPromise,
    release: () => release(),
    link: () => capturedLink,
  }
}

async function expectNoLateLink(page: Page, link: string) {
  await page.waitForTimeout(800)
  await expect(page.getByText("Lien jetable prêt à copier")).toHaveCount(0)
  const content = await page.content()
  expect(content.includes(link)).toBe(false)
  const storage = await page.evaluate(() =>
    JSON.stringify({ ...localStorage, ...sessionStorage }),
  )
  expect(storage.includes(link)).toBe(false)
}

test.beforeAll(async () => {
  const apiPort = await freePort()
  APP = `http://localhost:${apiPort}`
  workDir = mkdtempSync(path.join(tmpdir(), "ohada-demo167-"))
  dbPath = path.join(workDir, "demo.db")
  execFileSync("npm", ["run", "build"], {
    cwd: path.join(repoRoot, "frontend"),
    stdio: "inherit",
  })
  execFileSync("cargo", ["build", "-p", "api-server"], {
    cwd: repoRoot,
    stdio: "inherit",
    env: { ...process.env, PATH: `${process.env.HOME}/.cargo/bin:${process.env.PATH}` },
  })
  apiServer = spawn(path.join(repoRoot, "target", "debug", "api-server"), [], {
    cwd: repoRoot,
    env: {
      ...process.env,
      DATABASE_URL: `sqlite:${dbPath}?mode=rwc`,
      API_BIND_ADDR: `127.0.0.1:${apiPort}`,
      API_TOKEN_HASH_KEY: HASH_KEY,
      API_TENANT_TOKENS:
        `${OPERATOR_TENANT}@TG:admin:admin:jeton-fictif-167;` +
        `${DEMO_TENANT}@TG:admin:admin:jeton-demo-fictif-167`,
      FRONTEND_DIST_DIR: path.join(repoRoot, "frontend", "dist"),
      STORAGE_DIR: path.join(workDir, "storage"),
      OHADA_DEMO_LINK_ENABLED: "true",
      OHADA_GOOGLE_AUTH_ENABLED: "true",
      GOOGLE_OIDC_ISSUER: "https://accounts.example.test",
      GOOGLE_OIDC_CLIENT_ID: "client-fictif-167",
      GOOGLE_OIDC_CLIENT_SECRET: "secret-fictif-167",
      OHADA_DEMO_TENANT_IDS: DEMO_TENANT,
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

test("jetable puis durable : copie, invités lecture seule, révocation, layout", async ({
  page,
  context,
}) => {
  await context.grantPermissions(["clipboard-read", "clipboard-write"], { origin: APP })
  await setOperatorCookie(context, seedOperator("operatrice-167"))
  await page.setViewportSize({ width: 1440, height: 1000 })
  await openSettings(page)
  await expect(page.getByText(`tenant actif (${OPERATOR_TENANT})`)).toBeVisible()
  await expect(page.getByLabel("Tenant de démo")).toHaveValue(DEMO_TENANT)

  // Jetable : lien capturé au réseau (jamais affiché dans les logs).
  const disposableResponse = page.waitForResponse(
    (response) =>
      response.url().endsWith("/settings/demo-links") &&
      response.request().method() === "POST",
  )
  await page.getByRole("button", { name: "Générer un lien" }).click()
  const disposable = (await (await disposableResponse).json()) as { link: string }
  await expect(page.getByText("Lien jetable prêt à copier")).toBeVisible()
  await page.getByRole("button", { name: "Copier le lien" }).click()
  await expect(page.getByText(/Lien copié/)).toBeVisible()
  const clipboard = await page.evaluate(() => navigator.clipboard.readText())
  expect(clipboard === disposable.link).toBe(true)
  expect((await meOf(page)).body.tenant_id).toBe(OPERATOR_TENANT)
  expect((await meOf(page)).body.auth_method).toBe("browser_session")

  const guest = await context.browser()!.newContext()
  const guestPage = await guest.newPage()
  await guestPage.goto(disposable.link)
  await guestPage.getByRole("button", { name: "Ouvrir la démo" }).click()
  await expect(guestPage.getByText(DEMO_TENANT).first()).toBeVisible()
  expect((await meOf(guestPage)).body.scopes).toEqual(["read"])
  expect((await meOf(guestPage)).body.auth_method).toBe("demo_session")
  await guest.close()

  const reuse = await context.browser()!.newContext()
  const reusePage = await reuse.newPage()
  await reusePage.goto(disposable.link)
  await reusePage.getByRole("button", { name: "Ouvrir la démo" }).click()
  await expect(reusePage.getByText("Ce lien ne peut plus ouvrir la démo")).toBeVisible()
  await reuse.close()

  // Durable : listé, réutilisé par deux invités, puis révoqué.
  await page.getByLabel(/Lien durable/).check()
  const durableResponse = page.waitForResponse(
    (response) =>
      response.url().endsWith("/settings/demo-links") &&
      response.request().method() === "POST",
  )
  await page.getByRole("button", { name: "Générer un lien" }).click()
  const durable = (await (await durableResponse).json()) as {
    link: string
    invitation_id: string
  }
  await expect(page.getByText("Lien durable prêt à copier")).toBeVisible()
  await expect(page.getByText(durable.invitation_id, { exact: false })).toBeVisible()

  const guests: BrowserContext[] = []
  for (let index = 0; index < 2; index++) {
    const guestContext = await context.browser()!.newContext()
    guests.push(guestContext)
    const guestTab = await guestContext.newPage()
    await guestTab.goto(durable.link)
    await guestTab.getByRole("button", { name: "Ouvrir la démo" }).click()
    await expect(guestTab.getByText(DEMO_TENANT).first()).toBeVisible()
    expect((await meOf(guestTab)).body.scopes).toEqual(["read"])
  }

  for (const width of [1440, 390, 320]) {
    await page.setViewportSize({ width, height: 1000 })
    const overflow = await page.evaluate(
      () => document.documentElement.scrollWidth > window.innerWidth,
    )
    expect(overflow).toBe(false)
  }
  await page.setViewportSize({ width: 1440, height: 1000 })

  await page.getByRole("button", { name: /Révoquer le lien durable/ }).click()
  await page.getByRole("button", { name: "Confirmer la révocation" }).click()
  await expect(page.getByText(/Aucun lien durable actif/)).toBeVisible()
  await expect(page.getByText("Lien durable prêt à copier")).toHaveCount(0)
  for (const guestContext of guests) {
    const guestTab = guestContext.pages()[0] as Page
    expect((await meOf(guestTab)).status).toBe(401)
    await guestContext.close()
  }
  const afterRevoke = await context.browser()!.newContext()
  const afterPage = await afterRevoke.newPage()
  await afterPage.goto(durable.link)
  await afterPage.getByRole("button", { name: "Ouvrir la démo" }).click()
  await expect(afterPage.getByText("Ce lien ne peut plus ouvrir la démo")).toBeVisible()
  await afterRevoke.close()
  expect((await meOf(page)).body.tenant_id).toBe(OPERATOR_TENANT)
})

test("réponse retenue puis déconnexion second onglet : aucun lien tardif", async ({
  page,
  context,
}) => {
  await setOperatorCookie(context, seedOperator("operatrice-logout"))
  await openSettings(page)
  const held = await holdIssue(page)
  await page.getByRole("button", { name: "Générer un lien" }).click()
  await held.started
  const second = await context.newPage()
  await second.goto(`${APP}/settings`)
  await second.getByRole("button", { name: "Se déconnecter" }).click()
  await expect(second.getByText("Aucune session navigateur")).toBeVisible()
  held.release()
  await expectNoLateLink(page, held.link())
  expect((await meOf(page)).status).toBe(401)
  expect((await meOf(second)).status).toBe(401)
})

test("réponse retenue puis changement d'identité : aucun lien tardif, /me cohérent", async ({
  page,
  context,
}) => {
  await setOperatorCookie(context, seedOperator("operatrice-avant"))
  await openSettings(page)
  const held = await holdIssue(page)
  await page.getByRole("button", { name: "Générer un lien" }).click()
  await held.started
  const second = await context.newPage()
  await second.goto(`${APP}/settings`)
  await second.getByRole("button", { name: "Se déconnecter" }).click()
  await expect(second.getByText("Aucune session navigateur")).toBeVisible()
  await setOperatorCookie(context, seedOperator("operatrice-apres"))
  await second.goto(`${APP}/settings`)
  await expect(second.getByRole("heading", { name: "Liens de démo" })).toBeVisible()
  held.release()
  await expectNoLateLink(page, held.link())
  expect((await meOf(page)).body.actor).toBe("operatrice-apres")
  expect((await meOf(second)).body.actor).toBe("operatrice-apres")
})

test("réponse retenue puis mode manuel second onglet : aucun lien tardif", async ({
  page,
  context,
}) => {
  await setOperatorCookie(context, seedOperator("operatrice-manuel"))
  await openSettings(page)
  const held = await holdIssue(page)
  await page.getByRole("button", { name: "Générer un lien" }).click()
  await held.started
  const second = await context.newPage()
  await second.goto(`${APP}/settings`)
  await second.getByLabel("Jeton API du tenant").fill("jeton-fictif-167")
  await second.getByLabel("URL de l'API").fill(APP)
  await second.getByRole("button", { name: /Enregistrer et vérifier/ }).click()
  await expect(second.getByText("API connectée")).toBeVisible()
  held.release()
  await expectNoLateLink(page, held.link())
  await expect(page.getByRole("heading", { name: "Liens de démo" })).toHaveCount(0)
})
