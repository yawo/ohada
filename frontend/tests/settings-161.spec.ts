// Navigateur #161 : réglages 1440 / 390 / 320 px, brouillon →
// annulation → enregistrement confirmé, vérification de connexion,
// erreur PATCH et /me 401, URL vide même origine, clavier/focus,
// tenant TG (aucun repli CI), Copilot visible, aucun débordement,
// chevauchement ni troncature mesurés (montant XOF long inclus),
// captures docs/reglages-161/ (deux états de référence à 1440).
// API mockée au contrat, interface réelle (Vite dev), Chromium réel,
// fixtures fictives. Rejeu : npx playwright test tests/settings-161.spec.ts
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

type MockOptions = { patchFail?: boolean; meStatus?: number; baseUrl?: string }

async function mockApi(page: Page, options: MockOptions = {}) {
  const state = {
    settings: {
      tenant_id: "demo-lome",
      country_code: "TG",
      country_pack_id: "tg-2026-v2-1",
      accounting_regime: "NORMAL",
      country_pack_effective_from: "2026-01-01",
      expert_confirmation_status: "CONFIRMED",
      hitl_amount_threshold_xof: "123456789012",
      hitl_confidence_threshold_bp: 8500,
      reconciliation_date_window_days: 3,
    } as Record<string, unknown>,
    patches: [] as Array<Record<string, unknown>>,
    meCalls: 0,
    // Portes /me par jeton : réponse différée (et statut) pour prouver
    // l'état « en attente » après changement de configuration.
    meGates: new Map<string, { promise: Promise<void>; status?: number }>(),
  }
  await page.addInitScript((baseUrl) => {
    localStorage.setItem(
      "ohada.apiConfig",
      JSON.stringify({ token: "ohada_test", baseUrl }),
    )
  }, options.baseUrl ?? API)
  const handler = async (route: Parameters<Parameters<Page["route"]>[1]>[0]) => {
    const url = new URL(route.request().url())
    const pathname = url.pathname
    const json = (body: unknown, status = 200) =>
      route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) })
    if (pathname === "/me") {
      state.meCalls++
      const token = (route.request().headers()["authorization"] ?? "").replace("Bearer ", "")
      const gate = state.meGates.get(token)
      if (gate) await gate.promise
      if (gate?.status) return json({ error: "refusé" }, gate.status)
      if (options.meStatus) return json({ error: "refusé" }, options.meStatus)
      return json({
        tenant_id: "demo-lome",
        actor: token === "ohada_nouveau" ? "admin-nouveau" : "admin-demo",
        scopes: ["read", "hitl", "admin"],
      })
    }
    if (pathname === "/tenants/demo-lome/settings" && route.request().method() === "GET")
      return json({ ...state.settings })
    if (pathname === "/tenants/demo-lome/settings" && route.request().method() === "PATCH") {
      const body = route.request().postDataJSON() as Record<string, unknown>
      state.patches.push(body)
      if (options.patchFail) return json({ error: "écriture refusée" }, 500)
      Object.assign(state.settings, body)
      return json({ ...state.settings })
    }
    if (url.origin === API) return json({ error: "not found" }, 404)
    return route.continue()
  }
  await page.route(`${API}/**`, handler)
  // Même origine (URL vide) : intercepter uniquement les chemins API.
  await page.route(`${FRONTEND}/me`, handler)
  await page.route(`${FRONTEND}/tenants/**`, handler)
  return state
}

async function assertLayout(page: Page, width: number) {
  const report = await page.evaluate(() => {
    const rect = (el: Element) => {
      const box = el.getBoundingClientRect()
      return { left: box.left, right: box.right, top: box.top, bottom: box.bottom }
    }
    const cards = ["tenant-country-heading", "tenant-settings-heading", "api-connection-heading"]
      .map((id) => document.getElementById(id)?.closest("section"))
      .filter((el): el is HTMLElement => el !== null)
      .map(rect)
    const controls = [...document.querySelectorAll("main input, main button")]
      .filter((el) => (el as HTMLElement).offsetParent !== null)
      .map((el) => ({
        ...rect(el),
        scrollWidth: (el as HTMLElement).scrollWidth,
        clientWidth: (el as HTMLElement).clientWidth,
        label: (el as HTMLInputElement).value ?? el.textContent ?? "",
      }))
    const facts = [...document.querySelectorAll("main dd")].map((el) => ({
      scrollWidth: (el as HTMLElement).scrollWidth,
      clientWidth: (el as HTMLElement).clientWidth,
    }))
    return {
      docWidth: document.documentElement.scrollWidth,
      bodyWidth: document.body.scrollWidth,
      cards,
      controls,
      facts,
    }
  })
  expect(report.docWidth).toBeLessThanOrEqual(width)
  expect(report.bodyWidth).toBeLessThanOrEqual(width)
  for (let i = 0; i < report.cards.length; i++) {
    expect(report.cards[i]?.left ?? -1).toBeGreaterThanOrEqual(0)
    expect(report.cards[i]?.right ?? width + 1).toBeLessThanOrEqual(width + 1)
    for (let j = i + 1; j < report.cards.length; j++) {
      const a = report.cards[i] as NonNullable<(typeof report.cards)[number]>
      const b = report.cards[j] as NonNullable<(typeof report.cards)[number]>
      const overlap = a.left < b.right - 1 && b.left < a.right - 1 && a.top < b.bottom - 1 && b.top < a.bottom - 1
      expect(overlap).toBe(false)
    }
  }
  for (const control of report.controls) {
    expect(control.left).toBeGreaterThanOrEqual(0)
    expect(control.right).toBeLessThanOrEqual(width + 1)
    // Aucune troncature horizontale du contenu (montant long inclus).
    expect(control.scrollWidth).toBeLessThanOrEqual(control.clientWidth + 1)
  }
  for (const fact of report.facts)
    expect(fact.scrollWidth).toBeLessThanOrEqual(fact.clientWidth + 1)
}

for (const width of [1440, 390, 320]) {
  test(`réglages ${width} px : brouillon, annulation, confirmation, connexion, captures`, async ({ page }) => {
    await page.setViewportSize({ width, height: width === 1440 ? 1008 : 900 })
    const state = await mockApi(page)
    await page.goto(`${FRONTEND}/settings`)
    await expect(page.getByRole("heading", { name: "Réglages", exact: true })).toBeVisible()
    await expect(page.getByText("Togo").first()).toBeVisible()
    await expect(page.getByText(/Côte d’Ivoire/)).toHaveCount(0)
    await expect(page.getByText("tg-2026-v2-1")).toBeVisible()
    await expect(page.getByText("1 janv. 2026")).toBeVisible()
    await expect(page.getByText("API connectée")).toBeVisible()
    const copilot = page.getByRole("button", { name: /Copilot/ })
    await expect(copilot).toBeVisible()
    const copilotBox = await copilot.boundingBox()
    expect(copilotBox).not.toBeNull()
    expect(copilotBox?.x ?? -1).toBeGreaterThanOrEqual(0)
    expect((copilotBox?.x ?? 0) + (copilotBox?.width ?? 0)).toBeLessThanOrEqual(width)
    const days = page.getByLabel("Fenêtre de rapprochement")
    const amount = page.getByLabel("Seuil de montant TTC")
    await expect(days).toHaveValue("3")
    await expect(amount).toHaveValue("123 456 789 012")
    await expect(page.getByRole("button", { name: "Enregistrer les réglages" })).toBeDisabled()
    await assertLayout(page, width)

    // Brouillon au clavier : focus visible, 3 → 5.
    await days.click()
    await page.keyboard.press("Control+A")
    await page.keyboard.type("5")
    await expect(page.getByText("1 modification non enregistrée")).toBeVisible()
    await expect(page.getByText("Valeur enregistrée : 3 jours")).toBeVisible()
    let focusedSave = false
    for (let i = 0; i < 12 && !focusedSave; i++) {
      await page.keyboard.press("Tab")
      focusedSave = await page.evaluate(
        () => document.activeElement?.textContent?.includes("Enregistrer les réglages") ?? false,
      )
    }
    expect(focusedSave).toBe(true)
    const outline = await page.evaluate(() => {
      const style = getComputedStyle(document.activeElement as Element)
      return { width: style.outlineWidth, style: style.outlineStyle }
    })
    expect(outline.style).not.toBe("none")
    expect(outline.width).not.toBe("0px")
    await assertLayout(page, width)
    await page.screenshot({
      path: `../docs/reglages-161/reglages-${width}-brouillon.png`,
      fullPage: true,
    })

    // Annulation sans requête, puis enregistrement confirmé.
    await page.getByRole("button", { name: "Annuler" }).click()
    await expect(days).toHaveValue("3")
    expect(state.patches).toHaveLength(0)
    await days.fill("5")
    await page.getByRole("button", { name: "Enregistrer les réglages" }).click()
    await expect(page.getByText("Réglages enregistrés.")).toBeVisible()
    await expect(page.getByRole("button", { name: "Enregistrer les réglages" })).toBeDisabled()
    expect(state.patches).toEqual([{ reconciliation_date_window_days: 5 }])
    await assertLayout(page, width)
    await page.screenshot({
      path: `../docs/reglages-161/reglages-${width}-confirmation.png`,
      fullPage: true,
    })

    // Vérification de connexion, valeurs inchangées : nouveau /me.
    const meBefore = state.meCalls
    await page.getByRole("button", { name: "Enregistrer et vérifier" }).click()
    await expect(page.getByText("Configuration enregistrée dans ce navigateur.")).toBeVisible()
    await expect(page.getByText("API connectée")).toBeVisible()
    await expect.poll(() => state.meCalls).toBeGreaterThan(meBefore)
    const token = page.getByLabel("Jeton API du tenant")
    await expect(token).toHaveAttribute("type", "password")
    await assertLayout(page, width)
  })
}

test("PATCH 500 : brouillon conservé, erreur visible, bouton réactivé", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 1008 })
  const state = await mockApi(page, { patchFail: true })
  await page.goto(`${FRONTEND}/settings`)
  const days = page.getByLabel("Fenêtre de rapprochement")
  await days.fill("5")
  await page.getByRole("button", { name: "Enregistrer les réglages" }).click()
  await expect(page.getByText(/Enregistrement impossible : écriture refusée/)).toBeVisible()
  await expect(days).toHaveValue("5")
  await expect(page.getByRole("button", { name: "Enregistrer les réglages" })).toBeEnabled()
  await expect(page.getByText("Réglages enregistrés.")).toHaveCount(0)
  expect(state.patches).toHaveLength(1)
})

test("/me 401 : jeton invalide, aucune donnée tenant affichée", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 900 })
  await mockApi(page, { meStatus: 401 })
  await page.goto(`${FRONTEND}/settings`)
  await expect(page.getByText("Jeton invalide (401)")).toBeVisible()
  await expect(page.getByText("tg-2026-v2-1")).toHaveCount(0)
  await expect(page.getByText("Togo")).toHaveCount(0)
  await assertLayout(page, 390)
})

test("URL vide : même origine, enregistrer et vérifier relance /me", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 1008 })
  const state = await mockApi(page, { baseUrl: "" })
  await page.goto(`${FRONTEND}/settings`)
  await expect(page.getByText("API connectée")).toBeVisible()
  const url = page.getByLabel("URL de l'API")
  await expect(url).toHaveValue("")
  await expect(url).toHaveAttribute("placeholder", "Même origine (par défaut)")
  const meBefore = state.meCalls
  await page.getByRole("button", { name: "Enregistrer et vérifier" }).click()
  await expect(page.getByText("Configuration enregistrée dans ce navigateur.")).toBeVisible()
  await expect.poll(() => state.meCalls).toBeGreaterThan(meBefore)
})

test("changement jeton puis URL : confirmation locale conservée, /me distingué", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 1008 })
  const state = await mockApi(page)
  await page.goto(`${FRONTEND}/settings`)
  await expect(page.getByText("API connectée")).toBeVisible()
  await expect(page.getByText("admin-demo")).toBeVisible()

  // Nouveau jeton, /me différé : SessionRoot remonte tout l'écran,
  // la confirmation locale doit passer à la nouvelle instance sans
  // l'ancienne identité, pendant que la vérification est en attente.
  let releaseMe = () => {}
  state.meGates.set("ohada_nouveau", {
    promise: new Promise<void>((resolve) => { releaseMe = resolve }),
  })
  await page.getByLabel("Jeton API du tenant").fill("ohada_nouveau")
  await page.getByRole("button", { name: "Enregistrer et vérifier" }).click()
  await expect(page.getByText("Configuration enregistrée dans ce navigateur.")).toBeVisible()
  await expect(page.getByText("Vérification de la connexion…")).toBeVisible()
  await expect(page.getByText("admin-demo")).toHaveCount(0)
  await expect(page.getByText("API connectée")).toHaveCount(0)
  releaseMe()
  await expect(page.getByText("API connectée")).toBeVisible()
  await expect(page.getByText("admin-nouveau")).toBeVisible()
  await expect(page.getByText("Configuration enregistrée dans ce navigateur.")).toBeVisible()

  // Nouvelle URL (même origine) + jeton invalide, /me 401 différé :
  // même confirmation locale, identité précédente retirée, puis 401.
  let release401 = () => {}
  state.meGates.set("ohada_invalide", {
    promise: new Promise<void>((resolve) => { release401 = resolve }),
    status: 401,
  })
  await page.getByLabel("Jeton API du tenant").fill("ohada_invalide")
  await page.getByLabel("URL de l'API").fill(FRONTEND)
  await page.getByRole("button", { name: "Enregistrer et vérifier" }).click()
  await expect(page.getByText("Configuration enregistrée dans ce navigateur.")).toBeVisible()
  await expect(page.getByText("Vérification de la connexion…")).toBeVisible()
  await expect(page.getByText("admin-nouveau")).toHaveCount(0)
  release401()
  await expect(page.getByText("Jeton invalide (401)")).toBeVisible()
  await expect(page.getByText("Configuration enregistrée dans ce navigateur.")).toBeVisible()
  await expect(page.getByText("API connectée")).toHaveCount(0)
})
