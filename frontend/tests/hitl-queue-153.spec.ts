// Navigateur #153 : file de revue aux formats 1440 / 390 / 320 px,
// montant 9 chiffres entier, pagination serveur (51e dossier),
// aucun scroll horizontal, captures
// docs/file-153/. API mockée au contrat GET /hitl (#153), interface
// réelle (Vite dev), Chromium réel.
// Rejeu : npx playwright test tests/hitl-queue-153.spec.ts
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

const TASKS = [
  {
    id: "open-vieux", entry_id: "e1", created_at: "2026-12-18T10:00:00Z",
    entry_date: "2026-12-17", description: "Facture TEST-AIRSI",
    confidence_bp: 9999, status: "OPEN",
    summary: {
      supplier_name: "Atelier Factice Azur CI", invoice_reference: "TEST-AIRSI",
      invoice_date: "2026-12-17", total_ttc_xof: "145679011", country: "CI",
      primary_reason: {
        code: "HUMAN_VALIDATION_REQUIRED", label: "Validation humaine requise",
        message: "Proposition en attente de validation humaine : étape normale, pas un blocage.",
      },
      expert_note: {
        code: "CI_AIRSI_REDUCED_2", label: "Note experte non bloquante",
        message: "taux réduit AIRSI visible : pas de retenue côté acheteur (validation expert 24/12), la retenue AIRSI ventes est du côté du vendeur formel",
      },
    },
  },
  {
    id: "open-faible", entry_id: "e2", created_at: "2026-12-20T10:00:00Z",
    entry_date: "2026-12-19", description: "Facture TEST-CI-2",
    confidence_bp: 7200, status: "OPEN",
    summary: {
      supplier_name: "Négoce Factice Abidjan", invoice_reference: "TEST-CI-2",
      invoice_date: "2026-12-19", total_ttc_xof: "118000", country: "CI",
      primary_reason: {
        code: "LOW_CONFIDENCE", label: "Confiance insuffisante",
        message: "Confiance insuffisante.",
      },
      expert_note: null,
    },
  },
  {
    id: "bloque-qualite", entry_id: null, created_at: "2026-12-17T10:00:00Z",
    entry_date: null, description: "Facture TEST-QUALITE",
    confidence_bp: null, status: "BLOCKED",
    summary: {
      supplier_name: "Imprimerie Factice Abidjan",
      invoice_reference: "TEST-QUALITE", invoice_date: "2026-12-16",
      total_ttc_xof: null, country: "CI",
      primary_reason: {
        code: "QUALITY_FLAGS_PRESENT",
        label: "Consignes détectées dans la pièce",
        message: "Qualité d'extraction insuffisante (TEXT_INSTRUCTIONS_IN_DOCUMENT) : montants non validables.",
      },
      expert_note: null,
    },
  },
]

type QueueTaskFixture = (typeof TASKS)[number]

function paginatedTasks(): QueueTaskFixture[] {
  const open = Array.from({ length: 51 }, (_, index) => ({
    id: `dossier-${index + 1}`, entry_id: `e-${index + 1}`,
    created_at: "2026-12-18T10:00:00Z", entry_date: "2026-12-17",
    description: `Facture fictive ${index + 1}`, confidence_bp: 9999,
    status: "OPEN",
    summary: {
      supplier_name: `Fournisseur Factice ${index + 1}`,
      invoice_reference: `TEST-PAGE-${index + 1}`,
      invoice_date: "2026-12-17", total_ttc_xof: "118000", country: "CI",
      primary_reason: {
        code: "HUMAN_VALIDATION_REQUIRED", label: "Validation humaine requise",
        message: "Proposition en attente de validation humaine : étape normale, pas un blocage.",
      },
      expert_note: null,
    },
  }))
  const blocked = [1, 2].map((index) => ({
    id: `bloque-page-${index}`, entry_id: null,
    created_at: "2026-12-17T10:00:00Z", entry_date: null,
    description: `Facture bloquée ${index}`, confidence_bp: null,
    status: "BLOCKED",
    summary: {
      supplier_name: `Bloqué Factice ${index}`,
      invoice_reference: `TEST-BLOQUE-${index}`,
      invoice_date: "2026-12-16", total_ttc_xof: null, country: "CI",
      primary_reason: {
        code: "QUALITY_FLAGS_PRESENT",
        label: "Consignes détectées dans la pièce",
        message: "Qualité d'extraction insuffisante (TEXT_INSTRUCTIONS_IN_DOCUMENT) : montants non validables.",
      },
      expert_note: null,
    },
  }))
  return [...open, ...blocked] as QueueTaskFixture[]
}

async function mockApi(page: Page, tasks: QueueTaskFixture[] = TASKS) {
  await page.addInitScript(() => {
    localStorage.setItem(
      "ohada.apiConfig",
      JSON.stringify({ token: "ohada_test", baseUrl: "http://127.0.0.1:3000" }),
    )
  })
  await page.route(`${API}/**`, async (route) => {
    const url = new URL(route.request().url())
    const pathname = url.pathname
    const json = (body: unknown) =>
      route.fulfill({ contentType: "application/json", body: JSON.stringify(body) })
    if (pathname === "/me")
      return json({ tenant_id: "t", actor: "admin", scopes: ["admin"] })
    if (pathname === "/tenants/t/settings")
      return json({ hitl_confidence_threshold_bp: 8500 })
    if (pathname === "/hitl") {
      const status = url.searchParams.get("status")
      const filtered = status ? tasks.filter((task) => task.status === status) : tasks
      const limit = Number(url.searchParams.get("limit") ?? 50)
      const offset = Number(url.searchParams.get("offset") ?? 0)
      return json({
        tasks: filtered.slice(offset, offset + limit),
        counts: {
          open: tasks.filter((task) => task.status === "OPEN").length,
          blocked: tasks.filter((task) => task.status === "BLOCKED").length,
          total: tasks.length,
        },
      })
    }
    if (pathname.startsWith("/hitl/"))
      return json({
        task: {
          id: pathname.slice("/hitl/".length), entry_id: "e1", document_id: "d1", status: "OPEN",
          created_at: "2026-12-18T10:00:00Z", resolved_by: null,
          resolved_at: null, resolution_note: null,
        },
        entry: {
          status: "PENDING_HITL", entry_date: "2026-12-17",
          description: "Facture TEST-AIRSI", confidence_bp: 9999,
          tax_context: null,
        },
        extraction: null,
        extraction_state: { kind: "NONE", approvable: true, error: null },
        imputation: [], imputation_suggestion: null, entry_proposal: null,
        reasons: [{
          reason_code: "HUMAN_VALIDATION_REQUIRED", severity: "BLOCKING",
          policy_id: "AI_PROPOSAL_HUMAN_VALIDATION", detail: {},
        }],
        lines: [
          { line_no: 1, account_code: "608", debit: "145679011", credit: "0", line_role: "PRINCIPAL", third_party_id: null, label: "Cartons", tax_rule_id: null },
          { line_no: 2, account_code: "401", debit: "0", credit: "145679011", line_role: "THIRD_PARTY", third_party_id: null, label: "Atelier Factice Azur CI", tax_rule_id: null },
        ],
      })
    if (pathname === "/documents/d1")
      return json({ document: { id: "d1", mime_type: "application/pdf" } })
    if (pathname.endsWith("/documents/d1/file"))
      return route.fulfill({ contentType: "application/pdf", body: "%PDF" })
    return route.fulfill({ status: 404, body: "{}" })
  })
}

async function assertNoOverflow(page: Page, width: number) {
  const report = await page.evaluate(() => {
    const amounts = [...document.querySelectorAll(".review-amount")].map(
      (el) => {
        const r = el.getBoundingClientRect()
        return {
          text: (el.textContent ?? "").trim(),
          left: r.left, right: r.right,
          scrollWidth: el.scrollWidth, clientWidth: el.clientWidth,
        }
      },
    )
    return {
      amounts,
      docWidth: document.documentElement.scrollWidth,
      bodyWidth: document.body.scrollWidth,
    }
  })
  expect(report.docWidth).toBeLessThanOrEqual(width)
  expect(report.bodyWidth).toBeLessThanOrEqual(width)
  expect(report.amounts.length).toBeGreaterThan(0)
  for (const amount of report.amounts) {
    expect(amount.scrollWidth, amount.text).toBeLessThanOrEqual(amount.clientWidth + 1)
    expect(amount.right, amount.text).toBeLessThanOrEqual(width + 1)
    expect(amount.left, amount.text).toBeGreaterThanOrEqual(-1)
  }
  // Montant 9 chiffres présent en entier, espaces insécables.
  expect(report.amounts.map((a) => a.text)).toContain(
    "145\u00a0679\u00a0011\u00a0XOF",
  )
}

for (const width of [1440, 390, 320]) {
  test(`file ${width} px : groupes, montant 9 chiffres, aucun scroll horizontal`, async ({ page }) => {
    await page.setViewportSize({ width, height: width === 1440 ? 1000 : 900 })
    await mockApi(page)
    await page.goto(`${FRONTEND}/invoices`)
    await expect(page.getByRole("heading", { name: "File de revue" })).toBeVisible()
    await expect(page.getByText("Atelier Factice Azur CI")).toBeVisible()
    await expect(page.getByRole("tab", { name: /Tous 3/ })).toBeVisible()
    await expect(page.getByRole("tab", { name: /À valider 2/ })).toBeVisible()
    await expect(page.getByRole("tab", { name: /Bloqués 1/ })).toBeVisible()
    await expect(page.getByText(/Aucune validation depuis la file/)).toBeVisible()
    await expect(page.getByText("Non validé")).toBeVisible()
    // Motif qualité : libellé court fidèle au flag, rouge, visible
    // à 390/320 sans code technique ni message/texte de la pièce
    // (réservés desktop/détail).
    const qualityLabel = page.getByText("Consignes détectées dans la pièce", { exact: true })
    await expect(qualityLabel).toBeVisible()
    await expect(qualityLabel).toHaveClass(/review-red/)
    await expect(page.getByText("Qualité d'extraction insuffisante", { exact: true })).toHaveCount(0)
    if (width < 1440) {
      await expect(page.getByText(/TEXT_INSTRUCTIONS_IN_DOCUMENT/)).toBeHidden()
      await expect(page.getByText(/montants non validables/)).toBeHidden()
      await expect(page.getByText("QUALITY_FLAGS_PRESENT")).toBeHidden()
    }
    await expect(page.getByText("Note experte non bloquante", { exact: true })).toBeVisible()
    await expect(page.getByText(/AIRSI 2 %/)).toHaveCount(0)
    await expect(
      page.getByRole("button", { name: /Revoir le dossier/ }).first(),
    ).toBeVisible()
    await expect(page.getByRole("button", { name: /Approuver/ })).toHaveCount(0)
    await assertNoOverflow(page, width)
    await page.screenshot({
      path: `../docs/file-153/file-${width}.png`,
      fullPage: true,
    })
  })
}

test("390 px : filtre Bloqués puis aller-retour détail au clavier", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 900 })
  await mockApi(page)
  await page.goto(`${FRONTEND}/invoices`)
  await expect(page.getByText("Atelier Factice Azur CI")).toBeVisible()
  await page.getByRole("tab", { name: /Bloqués 1/ }).click()
  await expect(page.getByText("Imprimerie Factice Abidjan")).toBeVisible()
  await expect(page.getByText("Atelier Factice Azur CI")).toHaveCount(0)
  await page.getByRole("tab", { name: /À valider 2/ }).click()
  const review = page.getByRole("button", {
    name: "Revoir le dossier Atelier Factice Azur CI",
  })
  await expect(review).toBeVisible()
  await review.focus()
  await page.keyboard.press("Enter")
  await expect(page.getByText("Décision comptable")).toBeVisible()
  await page.getByRole("button", { name: /File de revue/ }).click()
  await expect(page.getByText("Atelier Factice Azur CI")).toBeVisible()
  await expect(page.getByRole("tab", { name: /À valider 2/ })).toHaveAttribute(
    "aria-selected",
    "true",
  )
  await expect(review).toBeFocused()
  await assertNoOverflow(page, 390)
})

test("1440 px : en-têtes alignés avec les cellules de la première ligne", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 1000 })
  await mockApi(page)
  await page.goto(`${FRONTEND}/invoices`)
  await expect(page.getByText("Atelier Factice Azur CI")).toBeVisible()
  const alignment = await page.evaluate(() => {
    const columns = ["supplier", "reference", "country", "amount", "state", "confidence"]
    return columns.map((column) => {
      const header = document.querySelector(`[data-queue-column="${column}"]`)
      const cell = document.querySelector(`[data-queue-cell="${column}"]`)
      const h = header?.getBoundingClientRect()
      const c = cell?.getBoundingClientRect()
      return {
        column,
        headerLeft: h?.left ?? -1, cellLeft: c?.left ?? -2,
        headerWidth: h?.width ?? -1, cellWidth: c?.width ?? -2,
      }
    })
  })
  for (const item of alignment) {
    expect(Math.abs(item.headerLeft - item.cellLeft), item.column).toBeLessThanOrEqual(1)
    expect(Math.abs(item.headerWidth - item.cellWidth), item.column).toBeLessThanOrEqual(1)
  }
})

test("390 px : cartes compactes, motif court, codes techniques masqués", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 900 })
  await mockApi(page)
  await page.goto(`${FRONTEND}/invoices`)
  const supplier = page.getByText("Atelier Factice Azur CI")
  await expect(supplier).toBeVisible()
  const card = supplier.locator("xpath=ancestor::li[1]")
  const box = await card.boundingBox()
  expect(box).not.toBeNull()
  expect(box!.height).toBeLessThanOrEqual(250)
  // Motif court sous le statut ; message long et code technique
  // réservés au détail/desktop.
  await expect(card.getByText("Validation humaine requise")).toBeVisible()
  await expect(card.getByText(/Proposition en attente de validation humaine/)).toBeHidden()
  await expect(card.getByText("HUMAN_VALIDATION_REQUIRED")).toBeHidden()
  await expect(card.getByText("Note experte non bloquante", { exact: true })).toBeVisible()
  await assertNoOverflow(page, 390)
})

test("pagination : 51e dossier visible Tous/À valider, passage OPEN→BLOCKED, retour détail page 2", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 1000 })
  await mockApi(page, paginatedTasks())
  await page.goto(`${FRONTEND}/invoices`)
  // Page 1 Tous : 50 OPEN, badge groupe = compteur global serveur (51).
  await expect(page.getByRole("tab", { name: /Tous 53/ })).toBeVisible()
  await expect(page.getByRole("heading", { name: /À valider 51/ })).toBeVisible()
  await expect(page.getByText("Fournisseur Factice 50", { exact: true })).toBeVisible()
  await expect(page.getByText("Fournisseur Factice 51", { exact: true })).toHaveCount(0)
  await expect(page.getByText(/Dossiers 1–50 sur 53 · Page 1 sur 2/)).toBeVisible()
  await expect(page.getByRole("button", { name: "Précédent" })).toBeDisabled()
  // Page 2 Tous : 51e OPEN puis les BLOCKED (passage de groupe).
  await page.getByRole("button", { name: "Suivant" }).click()
  await expect(page.getByText("Fournisseur Factice 51", { exact: true })).toBeVisible()
  await expect(page.getByText("Bloqué Factice 1", { exact: true })).toBeVisible()
  await expect(page.getByRole("heading", { name: /À valider 51/ })).toBeVisible()
  await expect(page.getByRole("heading", { name: /Bloqués 2/ })).toBeVisible()
  await expect(page.getByText(/Dossiers 51–53 sur 53 · Page 2 sur 2/)).toBeVisible()
  await expect(page.getByRole("button", { name: "Suivant" })).toBeDisabled()
  // Aller-retour détail depuis la page 2 : onglet et page restaurés.
  await page.getByRole("button", { name: "Revoir le dossier Fournisseur Factice 51" }).click()
  await expect(page.getByText("Décision comptable")).toBeVisible()
  await page.getByRole("button", { name: /File de revue/ }).click()
  await expect(page.getByText("Fournisseur Factice 51", { exact: true })).toBeVisible()
  await expect(page.getByText(/Page 2 sur 2/)).toBeVisible()
  // Onglet À valider : pagination propre, 51e en page 2.
  await page.getByRole("tab", { name: /À valider 51/ }).click()
  await expect(page.getByText(/Dossiers 1–50 sur 51 · Page 1 sur 2/)).toBeVisible()
  await page.getByRole("button", { name: "Suivant" }).click()
  await expect(page.getByText("Fournisseur Factice 51", { exact: true })).toBeVisible()
  await expect(page.getByText("Bloqué Factice 1", { exact: true })).toHaveCount(0)
  // Onglet Bloqués : une seule page, compteurs globaux inchangés.
  await page.getByRole("tab", { name: /Bloqués 2/ }).click()
  await expect(page.getByText("Bloqué Factice 2", { exact: true })).toBeVisible()
  await expect(page.getByText(/Dossiers 1–2 sur 2 · Page 1 sur 1/)).toBeVisible()
  await expect(page.getByRole("tab", { name: /Tous 53/ })).toBeVisible()
})
