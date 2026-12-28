// Navigateur #197 : parcours Réglages (identité fiscale) → Tiers
// → revue d'une pièce d'un fournisseur sans NIF sur la fiche
// (NIF proposé, motifs fiscaux). API mockée au contrat, interface
// réelle (Vite dev), Chromium réel. Captures 1440/390/320 dans
// docs/identite-fiscale/ et docs/tiers/, sans débordement.
// Rejeu : npx playwright test tests/fiscal-197.spec.ts
import { spawn, type ChildProcess } from "node:child_process"
import { mkdirSync } from "node:fs"
import { createServer } from "node:net"
import path from "node:path"
import { expect, test, type Page } from "@playwright/test"

const API = "http://127.0.0.1:3000"
const TENANT = "cabinet-fictif-tg"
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
  for (const dir of ["identite-fiscale", "tiers"]) {
    mkdirSync(path.resolve(import.meta.dirname, `../../docs/${dir}`), {
      recursive: true,
    })
  }
})

test.afterAll(() => {
  if (vite?.pid) process.kill(-vite.pid, "SIGTERM")
})

async function mockApi(page: Page) {
  const settings: Record<string, unknown> = {
    tenant_id: TENANT,
    country_code: "TG",
    country_pack_id: "tg-2026-v2-2",
    accounting_regime: "NORMAL",
    country_pack_effective_from: "2026-01-01",
    expert_confirmation_status: "CONFIRMED",
    hitl_amount_threshold_xof: "1000000",
    hitl_confidence_threshold_bp: 8500,
    reconciliation_date_window_days: 3,
    wave_enabled: false,
    wave_configured: false,
    vat_liable: null,
    vat_liable_label: "non déclarée",
    vat_liable_since: null,
    tax_id: null,
    legal_address: null,
    vat_liable_note: null,
  }
  const parties = [
    {
      id: "tp-1",
      kind: "SUPPLIER",
      name: "Société Nouvelle Fictive",
      tax_id: null,
      is_resident: true,
      withholding_subject: true,
      attestation_ref: "ATT-197",
      attestation_expiry: "2026-01-31",
    },
  ]
  await page.addInitScript((api) => {
    localStorage.setItem(
      "ohada.apiConfig",
      JSON.stringify({ token: "ohada_test", baseUrl: api }),
    )
  }, API)
  await page.route(`${API}/**`, async (route) => {
    const url = new URL(route.request().url())
    const pathname = url.pathname
    const method = route.request().method()
    const json = (body: unknown, status = 200) =>
      route.fulfill({
        status,
        contentType: "application/json",
        body: JSON.stringify(body),
      })
    if (pathname === "/me")
      return json({
        tenant_id: TENANT,
        actor: "cabinet",
        scopes: ["read", "hitl", "settings"],
        vat_liable: settings.vat_liable,
        tax_id: settings.tax_id,
      })
    if (pathname === `/tenants/${TENANT}/settings`) {
      if (method === "PATCH") {
        Object.assign(settings, route.request().postDataJSON())
        settings.vat_liable_label =
          settings.vat_liable === null
            ? "non déclarée"
            : settings.vat_liable
              ? "assujetti"
              : "non assujetti"
      }
      return json({ ...settings })
    }
    if (pathname === `/tenants/${TENANT}/third-parties`) {
      if (method === "POST") {
        const body = route.request().postDataJSON()
        const created = { id: `tp-${parties.length + 1}`, ...body }
        parties.push(created)
        return json(created, 201)
      }
      return json({ third_parties: parties, limit: 200, total: parties.length })
    }
    if (pathname.startsWith(`/tenants/${TENANT}/third-parties/`)) {
      const id = pathname.split("/").pop()
      const party = parties.find((candidate) => candidate.id === id)
      if (party && method === "PATCH")
        Object.assign(party, route.request().postDataJSON())
      return json(party ?? { error: "not found" }, party ? 200 : 404)
    }
    if (pathname === "/hitl")
      return json({
        tasks: [
          {
            id: "t1",
            entry_id: "e1",
            description: "Facture Société Nouvelle Fictive",
            status: "OPEN",
            entry_date: "2026-06-15",
            created_at: "2026-06-15T10:00:00Z",
            confidence_bp: 9800,
            summary: {
              supplier_name: "Société Nouvelle Fictive",
              invoice_reference: "FACT-197",
              invoice_date: "2026-06-15",
              total_ttc_xof: "118000",
              country: "TG",
              primary_reason: {
                code: "VAT_ON_NON_LIABLE_TENANT",
                label: "TVA sur un dossier déclaré non assujetti",
                message: "Pièce portant de la TVA sur un dossier déclaré non assujetti.",
              },
              expert_note: null,
            },
          },
        ],
        counts: { open: 1, blocked: 0, total: 1 },
      })
    if (pathname === "/hitl/t1")
      return json({
        task: {
          id: "t1",
          entry_id: "e1",
          document_id: null,
          status: "OPEN",
          created_at: "2026-06-15T10:00:00Z",
          resolved_by: null,
          resolved_at: null,
          resolution_note: null,
        },
        entry: {
          status: "PENDING_HITL",
          entry_date: "2026-06-15",
          description: "Facture Société Nouvelle Fictive",
          confidence_bp: 9800,
          tax_context: null,
        },
        extraction: null,
        extraction_state: { kind: "NONE", approvable: true, error: null },
        imputation: [],
        imputation_suggestion: null,
        entry_proposal: null,
        reasons: [
          {
            reason_code: "HUMAN_VALIDATION_REQUIRED",
            severity: "BLOCKING",
            policy_id: "AI_PROPOSAL_HUMAN_VALIDATION",
            detail: {},
          },
          {
            reason_code: "VAT_ON_NON_LIABLE_TENANT",
            severity: "BLOCKING",
            policy_id: "TENANT_FISCAL_IDENTITY",
            detail: {
              message:
                "Pièce portant de la TVA sur un dossier déclaré non assujetti : montants inchangés, à relire.",
            },
          },
          {
            reason_code: "THIRD_PARTY_FILE_MISMATCH",
            severity: "WARNING",
            policy_id: "THIRD_PARTY_FILE",
            detail: { proposed_tax_id: "NIF-NOUVEAU-197" },
          },
        ],
        lines: [
          { line_no: 1, account_code: "622", debit: "100000", credit: "0", line_role: "PRINCIPAL", third_party_id: null, label: "Honoraires fictifs", tax_rule_id: null },
          { line_no: 2, account_code: "4454", debit: "18000", credit: "0", line_role: "VAT_INPUT", third_party_id: null, label: "TVA services", tax_rule_id: null },
          { line_no: 3, account_code: "401", debit: "0", credit: "118000", line_role: "THIRD_PARTY", third_party_id: "tp-1", label: "Société Nouvelle Fictive", tax_rule_id: null },
        ],
        fiscal_identity: {
          tenant_name: "Cabinet Fictif",
          tenant_vat_liable: false,
          tenant_vat_liable_since: "2026-01-01",
          tenant_vat_liable_label: "non assujetti",
          tenant_tax_id: "NIF-DOSSIER-197",
          tenant_legal_address: "Adresse fictive, Lomé",
          third_party_file: parties[0],
          proposed_tax_id: parties[0].tax_id ? null : "NIF-NOUVEAU-197",
          ambiguous_third_party_ids: [],
          ambiguous_third_parties: [],
          document_tax_ids: ["NIF-NOUVEAU-197"],
          document_supplier_name: "Société Nouvelle Fictive",
        },
      })
    if (pathname === "/hitl/t1/audit") return json({ entries: [] })
    return json({ error: "not found" }, 404)
  })
}

async function assertNoOverflow(page: Page, width: number) {
  const overflow = await page.evaluate(
    () => document.documentElement.scrollWidth,
  )
  expect(overflow).toBeLessThanOrEqual(width + 1)
}

for (const width of [1440, 390, 320]) {
  test(`parcours identité fiscale → tiers → revue ${width}px`, async ({
    page,
  }) => {
    await page.setViewportSize({ width, height: 1000 })
    await mockApi(page)

    // Réglages : déclarer non assujetti + NIF du dossier.
    await page.goto(`${FRONTEND}/settings`)
    const card = page.getByRole("region", { name: "Identité fiscale" })
    await expect(card.getByText(/Situation enregistrée : Non déclarée/)).toBeVisible()
    await card.getByLabel("Situation TVA").selectOption("false")
    await card.getByLabel("NIF du dossier").fill("NIF-DOSSIER-197")
    await card.getByLabel("Adresse légale").fill("Adresse fictive, Lomé")
    await expect(card.getByText("Valeur enregistrée : Non déclarée")).toBeVisible()
    await card
      .getByRole("button", { name: "Enregistrer l'identité fiscale" })
      .click()
    await expect(card.getByText("Identité fiscale enregistrée.")).toBeVisible()
    await assertNoOverflow(page, width)
    await page.screenshot({
      path: `../docs/identite-fiscale/identite-fiscale-${width}.png`,
      fullPage: true,
    })

    // Tiers : fiche fournisseur sans NIF, attestation au dossier.
    await page.getByRole("link", { name: "Tiers", exact: true }).click()
    await expect(page.getByRole("heading", { name: "Tiers", exact: true })).toBeVisible()
    await page
      .getByRole("button", { name: /Société Nouvelle Fictive/ })
      .first()
      .click()
    await expect(
      page.getByRole("heading", { name: "Fiche : Société Nouvelle Fictive" }),
    ).toBeVisible()
    await assertNoOverflow(page, width)
    await page.screenshot({
      path: `../docs/tiers/tiers-${width}.png`,
      fullPage: true,
    })

    // Revue : fiche à côté des faits, NIF proposé, motifs fiscaux.
    await page.getByRole("link", { name: "Factures / HITL" }).click()
    await page.getByRole("button", { name: "Revoir" }).click()
    await expect(page.getByText("Décision comptable")).toBeVisible()
    await expect(
      page.getByText("TVA sur un dossier déclaré non assujetti").first(),
    ).toBeVisible()
    await expect(
      page.getByText("Fiche tiers différente de la pièce"),
    ).toBeVisible()
    await expect(page.getByText(/NIF proposé par la pièce/)).toBeVisible()
    await expect(page.getByText(/Situation TVA du dossier/)).toBeVisible()
    await assertNoOverflow(page, width)
    await page.screenshot({
      path: `../docs/tiers/revue-fiche-tiers-${width}.png`,
      fullPage: true,
    })
  })
}
