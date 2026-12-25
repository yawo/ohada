// Navigateur #163 : écran /connexion aux formats 1440 / 390 / 320 px,
// bouton Google au clavier, états annulation et session expirée,
// tenant affiché et déconnexion, aucun débordement horizontal,
// captures docs/connexion-163/. API mockée aux contrats réels
// (GET /auth/config, GET /me, POST /auth/logout), interface réelle
// (Vite dev), Chromium réel, fixtures fictives sans compte ni secret.
// Rejeu : npx playwright test tests/connexion-163.spec.ts
import { spawn, type ChildProcess } from "node:child_process"
import { createServer } from "node:net"
import path from "node:path"
import { expect, test, type Page } from "@playwright/test"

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
      env: { ...process.env },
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

async function mockApi(page: Page, loggedIn: boolean) {
  let session = loggedIn
  await page.addInitScript(() => {
    localStorage.setItem(
      "ohada.apiConfig",
      JSON.stringify({ token: null, baseUrl: "", mode: "google" }),
    )
  })
  await page.route("**/auth/config", (route) =>
    route.fulfill({
      contentType: "application/json",
      body: JSON.stringify({ google_enabled: true }),
    }),
  )
  await page.route("**/me", (route) =>
    session
      ? route.fulfill({
          contentType: "application/json",
          body: JSON.stringify({
            actor: "acteur-test",
            tenant_id: "cabinet-fictif",
            tenants: ["cabinet-fictif"],
            scopes: ["read", "hitl"],
            auth_mode: "google_session",
            email: "personne@example.test",
            csrf_token: "c".repeat(64),
          }),
        })
      : route.fulfill({
          status: 401,
          contentType: "application/json",
          body: JSON.stringify({ error: "unauthorized" }),
        }),
  )
  await page.route("**/auth/logout", (route) => {
    session = false
    return route.fulfill({ status: 204 })
  })
}

for (const width of [1440, 390, 320]) {
  test(`connexion ${width}px : bouton visible, aucun débordement, capture`, async ({
    page,
  }) => {
    await mockApi(page, false)
    await page.setViewportSize({ width, height: 900 })
    await page.goto(`${FRONTEND}/connexion`)
    const button = page.getByRole("link", { name: /Se connecter avec Google/ })
    await expect(button).toBeVisible()
    await expect(button).toHaveAttribute("href", "/auth/google/start")
    const overflow = await page.evaluate(
      () => document.documentElement.scrollWidth - document.documentElement.clientWidth,
    )
    expect(overflow).toBeLessThanOrEqual(0)
    await page.screenshot({
      path: path.resolve(
        import.meta.dirname,
        `../../docs/connexion-163/connexion-${width}.png`,
      ),
      fullPage: true,
    })
  })
}

test("clavier : Tab atteint le bouton Google", async ({ page }) => {
  await mockApi(page, false)
  await page.goto(`${FRONTEND}/connexion`)
  const button = page.getByRole("link", { name: /Se connecter avec Google/ })
  await expect(button).toBeVisible()
  for (let i = 0; i < 12; i++) {
    await page.keyboard.press("Tab")
    if (await button.evaluate((el) => el === document.activeElement)) break
  }
  await expect(button).toBeFocused()
})

test("annulation et expiration affichées", async ({ page }) => {
  await mockApi(page, false)
  await page.goto(`${FRONTEND}/connexion?erreur=annule`)
  await expect(page.getByText("Connexion annulée")).toBeVisible()
  await page.goto(`${FRONTEND}/connexion?erreur=expiree`)
  await expect(page.getByText("Session expirée")).toBeVisible()
})

test("connecté : tenant affiché, déconnexion vers /connexion", async ({ page }) => {
  await mockApi(page, true)
  await page.goto(`${FRONTEND}/connexion`)
  await expect(page.getByText("Vous êtes connecté")).toBeVisible()
  await expect(page.getByText(/cabinet-fictif/).first()).toBeVisible()
  await page.getByRole("button", { name: "Se déconnecter" }).click()
  await expect(
    page.getByRole("link", { name: /Se connecter avec Google/ }),
  ).toBeVisible()
  await expect(page.getByText(/cabinet-fictif/)).toHaveCount(0)
})
