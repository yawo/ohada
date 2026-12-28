// Navigateur #170 : Importer en démo lecture seule (message,
// sortie vers connexion Google après déconnexion), lecture seule
// hors démo sans CTA, formulaire avec droit hitl. API mockée au
// contrat /me (auth_method), interface réelle (Vite dev).
// Rejeu : npx playwright test tests/upload-170.spec.ts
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

type Me = { auth_method: string; scopes: string[] }

async function mockApi(page: Page, me: Me, logoutStatus = 200) {
  const state = { loggedOut: false, documentPosts: 0, logouts: 0 }
  await page.addInitScript(() => {
    localStorage.setItem(
      "ohada.apiConfig",
      JSON.stringify({ token: "ohada_test", baseUrl: "http://127.0.0.1:3000" }),
    )
  })
  await page.route(`${API}/**`, async (route) => {
    const url = new URL(route.request().url())
    const json = (body: unknown, status = 200) =>
      route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) })
    if (url.pathname === "/me") {
      if (state.loggedOut) return json({ error: "session fermée" }, 401)
      return json({
        tenant_id: "t",
        actor: "demo",
        scopes: me.scopes,
        auth_method: me.auth_method,
        csrf_token: "csrf-fictif",
      })
    }
    if (url.pathname === "/auth/logout") {
      state.logouts += 1
      if (logoutStatus !== 200) return json({ error: "échec fictif" }, logoutStatus)
      state.loggedOut = true
      return json({ ok: true })
    }
    if (url.pathname === "/auth/session-config")
      return json({ google_enabled: true })
    if (url.pathname === "/tenants/t/settings")
      return json({ country_code: "TG", hitl_confidence_threshold_bp: 8500 })
    if (url.pathname === "/tenants/t/financial-accounts")
      return json({ financial_accounts: [] })
    if (url.pathname === "/documents" && route.request().method() === "POST") {
      state.documentPosts += 1
      return json({ error: "ne doit pas arriver" }, 403)
    }
    return json({ error: "not found" }, 404)
  })
  return state
}

for (const width of [1440, 320]) {
  test(`démo ${width} px : lecture seule expliquée, aucun formulaire, sortie connexion`, async ({ page }) => {
    await page.setViewportSize({ width, height: 900 })
    const state = await mockApi(page, { auth_method: "demo_session", scopes: ["read"] })
    await page.goto(`${FRONTEND}/upload`)
    await expect(
      page.getByText(
        "La démo est en lecture seule. Pour importer un document, connectez-vous avec un compte Google autorisé à importer.",
      ),
    ).toBeVisible()
    await expect(page.getByLabel(/Pièce à importer/)).toHaveCount(0)
    await expect(page.locator("form")).toHaveCount(0)
    await page.screenshot({
      path: `../docs/correctifs-170/import-demo-${width}.png`,
      fullPage: true,
    })
    const widths = await page.evaluate(() => ({
      doc: document.documentElement.scrollWidth,
      body: document.body.scrollWidth,
    }))
    expect(widths.doc).toBeLessThanOrEqual(width)
    expect(widths.body).toBeLessThanOrEqual(width)
    await page
      .getByRole("button", { name: "Quitter la démo et accéder à la connexion Google" })
      .click()
    await expect(page.getByRole("heading", { name: "Connexion à OHADA" })).toBeVisible()
    expect(page.url()).toContain("/connexion")
    expect(state.logouts).toBe(1)
    expect(state.documentPosts).toBe(0)
  })
}

test("démo : échec de déconnexion signalé, on reste sur place", async ({ page }) => {
  const state = await mockApi(
    page,
    { auth_method: "demo_session", scopes: ["read"] },
    500,
  )
  await page.goto(`${FRONTEND}/upload`)
  const button = page.getByRole("button", {
    name: "Quitter la démo et accéder à la connexion Google",
  })
  await button.click()
  await expect(page.getByText(/Impossible de quitter la démo/)).toBeVisible()
  expect(page.url()).toContain("/upload")
  await expect(button).toBeEnabled()
  await expect(page.getByText(/La démo est en lecture seule/)).toBeVisible()
  expect(state.documentPosts).toBe(0)
})

test("lecture seule hors démo : refus sans CTA démo", async ({ page }) => {
  await mockApi(page, { auth_method: "browser_session", scopes: ["read"] })
  await page.goto(`${FRONTEND}/upload`)
  await expect(
    page.getByText("Vous n'avez pas l'autorisation d'importer des documents"),
  ).toBeVisible()
  await expect(
    page.getByRole("button", { name: /Quitter la démo/ }),
  ).toHaveCount(0)
  await expect(page.getByLabel(/Pièce à importer/)).toHaveCount(0)
})

test("droit hitl : formulaire d'import disponible", async ({ page }) => {
  await mockApi(page, { auth_method: "browser_session", scopes: ["read", "hitl"] })
  await page.goto(`${FRONTEND}/upload`)
  // #190 : titre rendu cohérent avec la navigation « Importer ».
  await expect(
    page.getByRole("heading", { level: 1, name: "Importer des pièces" }),
  ).toBeVisible()
  await expect(page.getByLabel(/Pièce à importer/)).toBeVisible()
  await expect(
    page.getByRole("button", { name: "Importer la pièce" }),
  ).toBeVisible()
})
