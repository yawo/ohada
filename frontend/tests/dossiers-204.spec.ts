// Navigateur #204 : opérateur cabinet crée un dossier fictif,
// invite une seconde identité fictive, bascule entre deux
// dossiers et vérifie qu'aucune donnée ne traverse. API mockée
// au contrat, captures 1440/390/320 dans docs/dossiers/.
import { spawn, type ChildProcess } from "node:child_process"
import { mkdirSync } from "node:fs"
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
  mkdirSync(path.resolve(import.meta.dirname, "../../docs/dossiers"), {
    recursive: true,
  })
})

test.afterAll(() => {
  if (vite?.pid) process.kill(-vite.pid, "SIGTERM")
})

const DOSSIERS = [
  { id: "dossier-a", name: "Alpha Fictif", country_code: "TG", scopes: ["read", "hitl", "settings"], is_owner: true },
  { id: "dossier-b", name: "Bêta Fictif", country_code: "CI", scopes: ["read"], is_owner: false },
]

async function mockApi(page: Page) {
  let active = "dossier-a"
  let dossiers = [...DOSSIERS]
  const membersA = [
    { identity_id: "alice", actor: "alice", email: "alice@cabinet.example", scopes: ["read", "hitl", "settings"], is_owner: true, identity_disabled: false },
  ]
  await page.addInitScript((api) => {
    localStorage.setItem(
      "ohada.apiConfig",
      JSON.stringify({ token: "ohada_test", baseUrl: api, mode: "manual" }),
    )
  }, API)
  await page.route(`${API}/**`, async (route) => {
    const url = new URL(route.request().url())
    const pathname = url.pathname
    const method = route.request().method()
    const json = (body: unknown, status = 200) =>
      route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) })
    if (pathname === "/me")
      return json({
        actor: "alice", tenant_id: active,
        tenants: dossiers.map((dossier) => dossier.id), dossiers,
        cabinet_operator: true, active_dossier_removed: false,
        scopes: dossiers.find((dossier) => dossier.id === active)?.scopes ?? ["read"],
        auth_method: "browser_session", csrf_token: "csrf-test",
        session_expires_at: Math.floor(Date.now() / 1000) + 3600,
        vat_liable: null, vat_liable_label: "non déclarée", tax_id: null,
      })
    if (pathname.endsWith("/settings"))
      return json({
        tenant_id: active,
        country_code: dossiers.find((dossier) => dossier.id === active)?.country_code ?? "TG",
        country_pack_id: null, accounting_regime: "NORMAL",
        country_pack_effective_from: null, expert_confirmation_status: "CONFIRMED",
        hitl_amount_threshold_xof: "1000000", hitl_confidence_threshold_bp: 8500,
        reconciliation_date_window_days: 3,
      })
    if (pathname === "/auth/session/dossier" && method === "POST") {
      active = route.request().postDataJSON().tenant_id
      return json({ tenant_id: active, dossiers, session_generation: 1 })
    }
    if (pathname === "/cabinet/dossiers" && method === "POST") {
      const body = route.request().postDataJSON()
      const dossier = {
        id: "dossier-gamma", name: body.name, country_code: body.country_code,
        scopes: ["read", "hitl", "settings"], is_owner: true,
      }
      dossiers = [...dossiers, dossier]
      return json({ dossier, created: { id: dossier.id } }, 201)
    }
    if (pathname === "/tenants/dossier-a/members" && method === "GET")
      return json({ tenant_id: "dossier-a", members: membersA })
    if (pathname.startsWith("/tenants/dossier-a/members/") && method === "PUT") {
      const body = route.request().postDataJSON()
      membersA.push({
        identity_id: "bob", actor: "bob", email: body.email,
        scopes: body.scopes, is_owner: body.is_owner, identity_disabled: false,
      })
      return json({ tenant_id: "dossier-a", identity_id: "bob" })
    }
    if (pathname.endsWith("/members") && method === "GET")
      return json({ tenant_id: pathname.split("/")[2], members: [] })
    return json({ error: "not found" }, 404)
  })
}

async function noOverflow(page: Page) {
  const overflow = await page.evaluate(
    () => document.documentElement.scrollWidth - document.documentElement.clientWidth,
  )
  expect(overflow).toBeLessThanOrEqual(0)
}

test("cabinet : création, invitation, bascule sans traversée de données, captures", async ({ page }) => {
  await mockApi(page)
  await page.setViewportSize({ width: 1440, height: 1000 })
  await page.goto(`${FRONTEND}/dossiers`)
  await expect(page.getByRole("heading", { name: "Dossiers", exact: true })).toBeVisible()
  await expect(page.getByText("alice@cabinet.example", { exact: true })).toBeVisible()

  await page.getByLabel(/Nom du dossier/).fill("Gamma Fictif")
  await page.getByRole("button", { name: "Créer le dossier" }).click()
  await expect(page.getByText(/Gamma Fictif.*créé/)).toBeVisible()

  await page.getByLabel(/Courriel du collègue/).fill("bob@cabinet.example")
  await page.getByLabel(/Validation HITL/).check()
  await page.getByRole("button", { name: "Enregistrer l'adhésion" }).click()
  await expect(page.getByText("bob@cabinet.example", { exact: true })).toBeVisible()
  await noOverflow(page)
  await page.screenshot({
    path: path.resolve(import.meta.dirname, "../../docs/dossiers/dossiers-1440.png"),
    fullPage: true,
  })

  // Bascule sur Bêta : purge + rechargement, membres de A absents.
  await page.getByLabel("Dossier actif").selectOption("dossier-b")
  await expect(page.getByLabel("Dossier actif")).toHaveValue("dossier-b")
  await expect(page.getByText("alice@cabinet.example", { exact: true })).toHaveCount(0)
  await expect(page.getByText("bob@cabinet.example", { exact: true })).toHaveCount(0)

  await page.setViewportSize({ width: 390, height: 900 })
  await noOverflow(page)
  await page.screenshot({
    path: path.resolve(import.meta.dirname, "../../docs/dossiers/dossiers-390.png"),
    fullPage: true,
  })
  await page.setViewportSize({ width: 320, height: 800 })
  await noOverflow(page)
  await expect(page.getByLabel("Dossier actif")).toBeVisible()
  await page.screenshot({
    path: path.resolve(import.meta.dirname, "../../docs/dossiers/dossiers-320.png"),
    fullPage: true,
  })
})
