// Connexion Google #163 dans un vrai navigateur : Chromium réel,
// frontend construit servi même origine par le vrai api-server
// (migrations réelles, SQLite temporaire), fournisseur OIDC simulé
// en local (découverte, JWKS, form_post, PKCE S256, ID token
// RS256) à la seule frontière Google. Identité fictive
// préautorisée en base. Rejeu : `npm run test:browser` depuis
// frontend/ (prérequis : `npx playwright install chromium`).

import { execFileSync, spawn, type ChildProcess } from "node:child_process"
import {
  createHash,
  createHmac,
  createSign,
  generateKeyPairSync,
  randomUUID,
  type KeyObject,
} from "node:crypto"
import { mkdtempSync, rmSync } from "node:fs"
import { createServer, type Server } from "node:http"
import { createServer as createNetServer } from "node:net"
import { tmpdir } from "node:os"
import path from "node:path"
import { DatabaseSync } from "node:sqlite"
import { expect, test } from "@playwright/test"

const repoRoot = path.resolve(import.meta.dirname, "..", "..")
const TENANT = "tenant-auth-163"
const SUBJECT = "sub-fictif-163"
const CLIENT_ID = "client-fictif-163"
const CLIENT_SECRET = "secret-fictif-163"
const MANUAL_TOKEN = `jeton-manuel-fictif-${randomUUID()}`

let apiServer: ChildProcess
let oidcServer: Server
let workDir: string
let dbPath: string
let APP = ""
let ISSUER = ""

// Clé du fournisseur fictif, rotatable en cours de test (#165) :
// le serveur doit redécouvrir le JWKS sans redémarrage.
let currentKid = "cle-fictive-163"
let currentKeyPair = generateKeyPairSync("rsa", { modulusLength: 2048 })
let discoveryCount = 0
function currentJwk(): Record<string, string> {
  return (currentKeyPair.publicKey as KeyObject).export({
    format: "jwk",
  }) as Record<string, string>
}

type Pending = { nonce: string; challenge: string; redirectUri: string }
const pending = new Map<string, Pending>()

function base64url(input: Buffer | string): string {
  return Buffer.from(input).toString("base64url")
}

function signIdToken(subject: string, nonce: string): string {
  const now = Math.floor(Date.now() / 1000)
  const header = base64url(
    JSON.stringify({ alg: "RS256", kid: currentKid, typ: "JWT" }),
  )
  const payload = base64url(
    JSON.stringify({
      iss: ISSUER,
      sub: subject,
      aud: CLIENT_ID,
      exp: now + 300,
      iat: now,
      nonce,
      email: "alice@exemple.test",
      email_verified: true,
    }),
  )
  const signer = createSign("RSA-SHA256")
  signer.update(`${header}.${payload}`)
  const signature = signer.sign(currentKeyPair.privateKey).toString("base64url")
  return `${header}.${payload}.${signature}`
}

function formPostPage(
  redirectUri: string,
  fields: Record<string, string>,
): string {
  const inputs = Object.entries(fields)
    .map(([name, value]) => `<input type="hidden" name="${name}" value="${value}">`)
    .join("")
  return `<!doctype html><html><body>
    <form method="post" action="${redirectUri}">${inputs}
    <button type="submit">Continuer</button></form>
    <script>document.forms[0].submit()</script></body></html>`
}

async function freePort(): Promise<number> {
  return new Promise((resolve, reject) => {
    const server = createNetServer()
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
      const response = await fetch(url)
      if (response.ok) return
    } catch {
      // pas encore prêt
    }
    if (Date.now() > deadline) throw new Error(`${label} ne répond pas : ${url}`)
    await new Promise((resolve) => setTimeout(resolve, 500))
  }
}

test.beforeAll(async () => {
  const apiPort = await freePort()
  const oidcPort = await freePort()
  APP = `http://localhost:${apiPort}`
  ISSUER = `http://127.0.0.1:${oidcPort}`
  workDir = mkdtempSync(path.join(tmpdir(), "ohada-auth163-"))
  dbPath = path.join(workDir, "auth.db")

  oidcServer = createServer((request, response) => {
    const url = new URL(request.url ?? "/", ISSUER)
    const json = (value: unknown) => {
      response.writeHead(200, { "content-type": "application/json" })
      response.end(JSON.stringify(value))
    }
    if (url.pathname === "/.well-known/openid-configuration") {
      discoveryCount++
      json({
        issuer: ISSUER,
        authorization_endpoint: `${ISSUER}/authorize`,
        token_endpoint: `${ISSUER}/token`,
        jwks_uri: `${ISSUER}/jwks`,
        response_types_supported: ["code"],
        response_modes_supported: ["form_post", "query"],
        grant_types_supported: ["authorization_code"],
        subject_types_supported: ["public"],
        id_token_signing_alg_values_supported: ["RS256"],
        scopes_supported: ["openid", "email"],
        token_endpoint_auth_methods_supported: ["client_secret_basic"],
        claims_supported: ["sub", "email", "email_verified", "nonce"],
      })
      return
    }
    if (url.pathname === "/jwks") {
      json({ keys: [{ ...currentJwk(), kid: currentKid, use: "sig", alg: "RS256" }] })
      return
    }
    if (url.pathname === "/authorize") {
      const state = url.searchParams.get("state") ?? ""
      pending.set(state, {
        nonce: url.searchParams.get("nonce") ?? "",
        challenge: url.searchParams.get("code_challenge") ?? "",
        redirectUri: url.searchParams.get("redirect_uri") ?? "",
      })
      response.writeHead(200, { "content-type": "text/html; charset=utf-8" })
      response.end(`<!doctype html><html lang="fr"><body>
        <h1>Fournisseur fictif</h1>
        <a href="/decision?state=${state}&choix=approuver">Approuver</a>
        <a href="/decision?state=${state}&choix=annuler">Annuler</a>
        <a href="/decision?state=${state}&choix=inconnu">Compte inconnu</a>
        <a href="/decision?state=${state}&choix=erreur">Erreur fournisseur</a>
      </body></html>`)
      return
    }
    if (url.pathname === "/decision") {
      const state = url.searchParams.get("state") ?? ""
      const choix = url.searchParams.get("choix")
      const entry = pending.get(state)
      if (!entry) {
        response.writeHead(400).end()
        return
      }
      response.writeHead(200, { "content-type": "text/html; charset=utf-8" })
      if (choix === "annuler") {
        response.end(formPostPage(entry.redirectUri, { error: "access_denied", state }))
      } else if (choix === "erreur") {
        response.end(formPostPage(entry.redirectUri, { error: "server_error", state }))
      } else {
        const code = choix === "inconnu" ? `inconnu:${state}` : `bon:${state}`
        response.end(formPostPage(entry.redirectUri, { code, state }))
      }
      return
    }
    if (url.pathname === "/token" && request.method === "POST") {
      let body = ""
      request.on("data", (chunk) => (body += chunk))
      request.on("end", () => {
        const form = new URLSearchParams(body)
        const code = form.get("code") ?? ""
        const state = code.split(":")[1] ?? ""
        const entry = pending.get(state)
        const verifier = form.get("code_verifier") ?? ""
        const challenge = createHash("sha256").update(verifier).digest("base64url")
        const basic = Buffer.from(
          `${CLIENT_ID}:${CLIENT_SECRET}`,
        ).toString("base64")
        if (
          !entry ||
          challenge !== entry.challenge ||
          request.headers.authorization !== `Basic ${basic}` ||
          form.get("grant_type") !== "authorization_code"
        ) {
          response.writeHead(400, { "content-type": "application/json" })
          response.end(JSON.stringify({ error: "invalid_grant" }))
          return
        }
        pending.delete(state)
        json({
          access_token: "acces-fictif-ne-doit-pas-sortir",
          token_type: "Bearer",
          expires_in: 300,
          id_token: signIdToken(
            code.startsWith("inconnu:") ? "sub-inconnu" : SUBJECT,
            entry.nonce,
          ),
        })
      })
      return
    }
    response.writeHead(404).end()
  })
  await new Promise<void>((resolve) => oidcServer.listen(oidcPort, "127.0.0.1", resolve))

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
      API_TOKEN_HASH_KEY: "cle-fictive-163-0123456789abcdef",
      API_TENANT_TOKENS: `${TENANT}@CI:admin:admin:${MANUAL_TOKEN}`,
      FRONTEND_DIST_DIR: path.join(repoRoot, "frontend", "dist"),
      STORAGE_DIR: path.join(workDir, "storage"),
      OHADA_GOOGLE_AUTH_ENABLED: "true",
      OHADA_DEMO_LINK_ENABLED: "true",
      OHADA_DEMO_TENANT_IDS: TENANT,
      GOOGLE_OIDC_ISSUER: ISSUER,
      GOOGLE_OIDC_CLIENT_ID: CLIENT_ID,
      GOOGLE_OIDC_CLIENT_SECRET: CLIENT_SECRET,
      OHADA_PUBLIC_ORIGIN: APP,
    },
    stdio: "inherit",
    detached: true,
  })
  await waitFor(`${APP}/healthz`, "api-server")
  // Préautorisation opérateur : (issuer, sub) -> tenant, read.
  const db = new DatabaseSync(dbPath)
  try {
    const now = Math.floor(Date.now() / 1000)
    db.prepare(
      `INSERT INTO browser_identities
       (id, issuer, subject, tenant_id, actor_id, display_email, scopes,
        disabled_at, created_at, updated_at)
       VALUES (?, ?, ?, ?, 'alice', NULL, 'read', NULL, ?, ?)`,
    ).run("id-fictive-163", ISSUER, SUBJECT, TENANT, now, now)
  } finally {
    db.close()
  }
})

test.afterAll(async () => {
  if (apiServer?.pid) {
    try {
      process.kill(-apiServer.pid, "SIGTERM")
    } catch {
      apiServer.kill("SIGTERM")
    }
  }
  await new Promise<void>((resolve) => oidcServer.close(() => resolve()))
  rmSync(workDir, { recursive: true, force: true })
})

async function login(page: import("@playwright/test").Page) {
  await page.goto(`${APP}/connexion`)
  await page.getByRole("button", { name: /Se connecter avec Google/ }).click()
  await page.getByRole("link", { name: "Approuver" }).click()
  await expect(page.getByText(TENANT).first()).toBeVisible()
  await expect(
    page.getByRole("button", { name: "Se déconnecter" }),
  ).toBeVisible()
}

test("connexion, rafraîchissement, second onglet, déconnexion", async ({
  page,
  context,
}) => {
  // Deux sites distincts : app sur localhost, fournisseur sur
  // 127.0.0.1 — pas seulement deux ports du même hôte. Le retour
  // form_post est donc intersite ; le cookie de session reste Lax.
  expect(new URL(APP).hostname).toBe("localhost")
  expect(new URL(ISSUER).hostname).toBe("127.0.0.1")
  await login(page)
  expect(page.url()).toBe(`${APP}/`)
  const meCacheControl = await page.evaluate(async () => {
    const response = await fetch("/me", { credentials: "include" })
    return response.headers.get("cache-control")
  })
  expect(meCacheControl).toBe("private, no-store")
  const cookies = await context.cookies(APP)
  const session = cookies.find((cookie) => cookie.name === "__Host-ohada_session")
  expect(session?.httpOnly).toBe(true)
  expect(session?.secure).toBe(true)
  expect(session?.sameSite).toBe("Lax")
  expect(
    cookies.some((cookie) => cookie.name === "__Secure-ohada_oidc_tx"),
  ).toBe(false)
  await page.screenshot({ path: "test-results/auth-163/accueil.png" })
  await page.reload()
  await expect(page.getByText(TENANT).first()).toBeVisible()
  const second = await context.newPage()
  await second.goto(`${APP}/`)
  await expect(second.getByText(TENANT).first()).toBeVisible()
  await page.getByRole("button", { name: "Se déconnecter" }).click()
  await expect(
    page.getByRole("heading", { name: "Connexion à OHADA" }),
  ).toBeVisible()
  // L'autre onglet suit sans partager de secret.
  await expect(
    second.getByRole("heading", { name: "Connexion à OHADA" }),
  ).toBeVisible({ timeout: 15_000 })
  await expect(second.getByText(TENANT)).toHaveCount(0)
})

test("annulation, compte non autorisé, erreur générique, retour à relancer (#170)", async ({ page, context }) => {
  await page.goto(`${APP}/connexion`)
  await page.screenshot({ path: "test-results/auth-163/connexion.png" })
  await page.getByRole("button", { name: /Se connecter avec Google/ }).click()
  await page.getByRole("link", { name: "Annuler" }).click()
  await expect(page.getByText("Connexion annulée")).toBeVisible()
  await page.getByRole("button", { name: /Se connecter avec Google/ }).click()
  await page.getByRole("link", { name: "Compte inconnu" }).click()
  await expect(page.getByText("Compte non autorisé")).toBeVisible()
  await expect(page.getByText(TENANT)).toHaveCount(0)
  // Erreur fournisseur après transaction valide : générique.
  await page.getByRole("button", { name: /Se connecter avec Google/ }).click()
  await page.getByRole("link", { name: "Erreur fournisseur" }).click()
  await expect(page.getByText("La connexion a échoué")).toBeVisible()
  await expect(page.getByText("Connexion Google à relancer")).toHaveCount(0)
  // Retour sans transaction utilisable (absente/rejouée) : état
  // neutre « à relancer », aucun cookie de session déposé.
  await page.evaluate(() => {
    const form = document.createElement("form")
    form.method = "post"
    form.action = "/auth/google/callback"
    for (const [name, value] of [["code", "fictif"], ["state", "fictif"]]) {
      const input = document.createElement("input")
      input.type = "hidden"
      input.name = name
      input.value = value
      form.append(input)
    }
    document.body.append(form)
    form.submit()
  })
  await expect(page.getByText("Connexion Google à relancer")).toBeVisible()
  await expect(
    page.getByText("Recommencez avec le bouton Se connecter avec Google."),
  ).toBeVisible()
  await expect(page.getByText("Session expirée")).toHaveCount(0)
  await expect(page.getByText("Compte non autorisé")).toHaveCount(0)
  const cookies = await context.cookies(APP)
  expect(cookies.some((cookie) => cookie.name === "__Host-ohada_session")).toBe(false)
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.screenshot({ path: "../docs/correctifs-170/retour-google-relancer-1440.png" })
  await page.setViewportSize({ width: 320, height: 800 })
  await page.screenshot({ path: "../docs/correctifs-170/retour-google-relancer-320.png" })
  const widths = await page.evaluate(() => ({
    doc: document.documentElement.scrollWidth,
    body: document.body.scrollWidth,
  }))
  expect(widths.doc).toBeLessThanOrEqual(320)
  expect(widths.body).toBeLessThanOrEqual(320)
  // Nouvelle connexion après relance : succès.
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.getByRole("button", { name: /Se connecter avec Google/ }).click()
  await page.getByRole("link", { name: "Approuver" }).click()
  await expect(page.getByText(TENANT).first()).toBeVisible()
})

test("expiration de session : retour connexion sans ancien tenant", async ({
  page,
}) => {
  await login(page)
  const db = new DatabaseSync(dbPath)
  try {
    db.prepare("UPDATE browser_sessions SET expires_at = 1").run()
  } finally {
    db.close()
  }
  await page.reload()
  await expect(
    page.getByRole("heading", { name: "Connexion à OHADA" }),
  ).toBeVisible()
  await expect(page.getByText(TENANT)).toHaveCount(0)
})

test("démo puis vrai callback Google : révocation définitive sans requête commune", async ({
  page,
  context,
}) => {
  // Invitation démo fictive, comme scripts/demo_link.py.
  const code = "code-demo-callback-fictif-166-0123456789"
  const invitationId = randomUUID()
  const identityId = randomUUID()
  const db = new DatabaseSync(dbPath)
  try {
    const now = Math.floor(Date.now() / 1000)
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
    ).run(
      invitationId,
      createHmac("sha256", "cle-fictive-163-0123456789abcdef")
        .update(`demo-code:${code}`)
        .digest("hex"),
      TENANT,
      identityId,
      now,
      now + 900,
    )
  } finally {
    db.close()
  }
  await page.goto(`${APP}/connexion/demo#code=${code}`)
  await page.getByRole("button", { name: "Ouvrir la démo" }).click()
  await expect(page.getByText(TENANT).first()).toBeVisible()
  let jar = await context.cookies(APP)
  expect(jar.some((c) => c.name === "__Host-ohada_demo_session")).toBe(true)
  expect(jar.some((c) => c.name === "__Secure-ohada_browser_binding")).toBe(true)
  // Autre onglet, même navigateur : vrai parcours Google
  // (start -> fournisseur fictif -> form_post callback).
  const other = await context.newPage()
  // Session démo active : /connexion redirige, on démarre le
  // parcours Google par sa vraie route de départ.
  await other.goto(`${APP}/auth/google/start`)
  await other.getByRole("link", { name: "Approuver" }).click()
  await expect(other.getByText(TENANT).first()).toBeVisible()
  // Dès le callback, avant tout /me portant les deux cookies :
  // cookie démo effacé et session démo révoquée en base.
  jar = await context.cookies(APP)
  expect(jar.some((c) => c.name === "__Host-ohada_demo_session")).toBe(false)
  expect(jar.some((c) => c.name === "__Host-ohada_session")).toBe(true)
  const check = new DatabaseSync(dbPath)
  try {
    const row = check
      .prepare(
        "SELECT revoked_at FROM browser_sessions WHERE identity_id = ?",
      )
      .get(identityId) as { revoked_at: unknown }
    expect(row.revoked_at).not.toBeNull()
  } finally {
    check.close()
  }
  for (const tab of [page, other]) {
    const me = await tab.evaluate(async () => {
      const response = await fetch("/me", { credentials: "include" })
      return { status: response.status, body: await response.json() }
    })
    expect(me.status).toBe(200)
    expect(me.body.auth_method).toBe("browser_session")
    expect(me.body.actor).toBe("alice")
  }
  // Expiration Google puis chute de son cookie : aucune
  // résurrection démo.
  const expire = new DatabaseSync(dbPath)
  try {
    expire
      .prepare(
        `UPDATE browser_sessions SET expires_at = 1
         WHERE identity_id IN
           (SELECT id FROM browser_identities WHERE issuer != 'ohada-demo')`,
      )
      .run()
  } finally {
    expire.close()
  }
  const meExpired = await page.evaluate(async () => {
    const response = await fetch("/me", { credentials: "include" })
    return response.status
  })
  expect(meExpired).toBe(401)
  await context.clearCookies({ name: "__Host-ohada_session" })
  const meAfterDrop = await page.evaluate(async () => {
    const response = await fetch("/me", { credentials: "include" })
    return response.status
  })
  expect(meAfterDrop).toBe(401)
  await other.close()
})

test("jeton manuel dans Réglages, sans cookie de session", async ({
  page,
  context,
}) => {
  await page.goto(`${APP}/settings`)
  await page.getByLabel("Jeton API du tenant").fill(MANUAL_TOKEN)
  await page.getByLabel("URL de l'API").fill(APP)
  await page.getByRole("button", { name: /Enregistrer et vérifier/ }).click()
  await expect(page.getByText("API connectée")).toBeVisible()
  const cookies = await context.cookies(APP)
  expect(
    cookies.some((cookie) => cookie.name === "__Host-ohada_session"),
  ).toBe(false)
})

for (const width of [1440, 390, 320]) {
  test(`clavier et largeur ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 800 })
    await page.goto(`${APP}/connexion`)
    const button = page.getByRole("button", {
      name: /Se connecter avec Google/,
    })
    await expect(button).toBeEnabled()
    await page.screenshot({
      path: `../docs/connexion-163/connexion-${width}.png`,
    })
    await button.focus()
    await expect(button).toBeFocused()
    await page.keyboard.press("Enter")
    await expect(
      page.getByRole("link", { name: "Approuver" }),
    ).toBeVisible()
    const overflow = await page.evaluate(
      () => document.documentElement.scrollWidth > window.innerWidth,
    )
    expect(overflow).toBe(false)
  })
}

test("rotation de clé fournisseur : redécouverte bornée sans redémarrage", async ({
  page,
}) => {
  await login(page)
  await page.getByRole("button", { name: "Se déconnecter" }).click()
  await expect(
    page.getByRole("heading", { name: "Connexion à OHADA" }),
  ).toBeVisible()
  const discoveriesBefore = discoveryCount
  // Rotation : nouvelle paire, nouveau kid, JWKS mis à jour.
  currentKeyPair = generateKeyPairSync("rsa", { modulusLength: 2048 })
  currentKid = "cle-fictive-163-rotation"
  await login(page)
  // Une seule redécouverte forcée a suffi.
  expect(discoveryCount).toBe(discoveriesBefore + 1)
  await page.getByRole("button", { name: "Se déconnecter" }).click()
  await expect(
    page.getByRole("heading", { name: "Connexion à OHADA" }),
  ).toBeVisible()
  await login(page)
  // Cache frais : aucune redécouverte supplémentaire.
  expect(discoveryCount).toBe(discoveriesBefore + 1)
})

test("expiration onglet ouvert : ancien espace vidé sans rechargement", async ({
  page,
}) => {
  const expiresAt = Math.floor(Date.now() / 1000) + 4
  let meCalls = 0
  await page.route(`${APP}/me`, async (route) => {
    meCalls++
    const response = await route.fetch()
    const body = (await response.json()) as Record<string, unknown>
    body.session_expires_at = expiresAt
    await route.fulfill({ response, json: body })
  })
  await login(page)
  await expect(page.getByText(TENANT).first()).toBeVisible()
  const meCallsBeforeExpiry = meCalls
  // Aucun reload, aucune requête déclenchée par le test : le
  // minuteur session_expires_at vide l'identité à l'échéance.
  // Le serveur répond toujours 200 avec la même échéance, passée
  // côté navigateur après l'échéance (écart d'horloge simulé) :
  // l'expiration est traitée une fois, sans boucle de lectures
  // /me ni rotations enchaînées à chaque remontage (#165 tour 2).
  await expect(
    page.getByRole("heading", { name: "Connexion à OHADA" }),
  ).toBeVisible({ timeout: 15_000 })
  await expect(page.getByText(TENANT)).toHaveCount(0)
  await page.waitForTimeout(2_500)
  expect(meCalls).toBeLessThanOrEqual(meCallsBeforeExpiry + 1)
  // Écran stable : toujours la connexion, notice d'expiration
  // toujours affichée, aucun retour de l'ancien tenant.
  await expect(
    page.getByRole("heading", { name: "Connexion à OHADA" }),
  ).toBeVisible()
  await expect(page.getByText("Session expirée")).toBeVisible()
  await expect(page.getByText(TENANT)).toHaveCount(0)
  expect(meCalls).toBeLessThanOrEqual(meCallsBeforeExpiry + 1)
})

test("expiration deux onglets : pas de boucle inter-onglets, reconnexion explicite", async ({
  page,
  context,
}) => {
  // Même session, deux onglets, échéance passée côté navigateur
  // avec /me encore à 200 (écart d'horloge simulé) : la notice
  // d'expiration d'un onglet vide l'autre sans lever son verrou
  // ni republier l'événement (#165 tour 3 : 119 relectures /me
  // par onglet en 3 s avant correction).
  let expiresAt = Math.floor(Date.now() / 1000) + 8
  const meCalls = [0, 0]
  // Nouvelle échéance installée seulement au retour réussi
  // (#165 tour 4) : le premier /me portant un nouveau jeton CSRF
  // est celui de la nouvelle session confirmée par le serveur.
  // Pendant tout le parcours fournisseur, l'ancien /me (échéance
  // passée) reste inchangé, donc le second onglet se reverrouille
  // sur la notice du clic et ne doit se réveiller qu'après
  // confirmation de la nouvelle session.
  let knownCsrf: string | null = null
  let reconnected = false
  const countMe = (index: number) => async (
    route: import("@playwright/test").Route,
  ) => {
    meCalls[index]++
    const response = await route.fetch()
    const body = (await response.json()) as Record<string, unknown>
    if (typeof body.csrf_token === "string") {
      if (knownCsrf === null) knownCsrf = body.csrf_token
      else if (body.csrf_token !== knownCsrf && !reconnected) {
        reconnected = true
        expiresAt = Math.floor(Date.now() / 1000) + 3600
      }
    }
    body.session_expires_at = expiresAt
    await route.fulfill({ response, json: body })
  }
  await page.route(`${APP}/me`, countMe(0))
  await login(page)
  const second = await context.newPage()
  await second.route(`${APP}/me`, countMe(1))
  await second.goto(`${APP}/`)
  await expect(second.getByText(TENANT).first()).toBeVisible()
  const meCallsBeforeExpiry = [...meCalls]
  for (const tab of [page, second]) {
    await expect(
      tab.getByRole("heading", { name: "Connexion à OHADA" }),
    ).toBeVisible({ timeout: 20_000 })
    await expect(tab.getByText("Session expirée")).toBeVisible()
    await expect(tab.getByText(TENANT)).toHaveCount(0)
  }
  await page.waitForTimeout(3_000)
  // Lectures /me bornées dans chaque onglet, écran et notice
  // stables, ancien tenant absent des deux côtés.
  expect(meCalls[0]).toBeLessThanOrEqual(meCallsBeforeExpiry[0] + 1)
  expect(meCalls[1]).toBeLessThanOrEqual(meCallsBeforeExpiry[1] + 1)
  for (const tab of [page, second]) {
    await expect(
      tab.getByRole("heading", { name: "Connexion à OHADA" }),
    ).toBeVisible()
    await expect(tab.getByText("Session expirée")).toBeVisible()
    await expect(tab.getByText(TENANT)).toHaveCount(0)
  }
  // Reconnexion explicite depuis l'écran déjà ouvert (sans
  // rechargement, qui perdrait le verrou en mémoire), ancien /me
  // inchangé pendant le parcours fournisseur : la notice du clic
  // fait relire /me une fois au second onglet, qui retrouve
  // l'échéance passée et se reverrouille. Après le retour réussi
  // (nouvelle échéance installée à la confirmation, voir countMe),
  // les deux onglets retrouvent le tenant sans rechargement
  // manuel (#165 tour 4).
  const meCallsBeforeReconnect = [...meCalls]
  await page.getByRole("button", { name: /Se connecter avec Google/ }).click()
  await expect(page.getByRole("link", { name: "Approuver" })).toBeVisible()
  await expect
    .poll(() => meCalls[1], { timeout: 15_000 })
    .toBeGreaterThan(meCallsBeforeReconnect[1])
  await expect(second.getByText("Session expirée")).toBeVisible()
  await expect(second.getByText(TENANT)).toHaveCount(0)
  expect(reconnected).toBe(false)
  await page.getByRole("link", { name: "Approuver" }).click()
  await expect(page.getByText(TENANT).first()).toBeVisible()
  await expect(second.getByText(TENANT).first()).toBeVisible({
    timeout: 15_000,
  })
  expect(reconnected).toBe(true)
  // Pas de boucle après réveil : lectures /me bornées dans
  // chaque onglet, tenant stable des deux côtés.
  const meCallsAfterReconnect = [...meCalls]
  await page.waitForTimeout(3_000)
  expect(meCalls[0]).toBeLessThanOrEqual(meCallsAfterReconnect[0] + 1)
  expect(meCalls[1]).toBeLessThanOrEqual(meCallsAfterReconnect[1] + 1)
  for (const tab of [page, second]) {
    await expect(tab.getByText(TENANT).first()).toBeVisible()
    await expect(tab.getByText("Session expirée")).toHaveCount(0)
  }
})
