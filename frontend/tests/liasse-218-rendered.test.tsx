// Liasse #218 rendu : manifeste, documents, empreintes, contrôles,
// téléchargement .zip. Fixture au contrat FiscalYearPackage.
import { QueryClient, QueryClientProvider } from "@tanstack/react-query"
import { cleanup, render, screen } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { MemoryRouter } from "react-router-dom"
import { afterEach, expect, test, vi } from "vitest"
import { resetApiClient } from "../src/api/client.ts"
import { clearToken, setApiConfig } from "../src/api/config.ts"
import App from "../src/App.tsx"
import { fiscalYearPackageZipUrl } from "../src/features/fiscal-year/fiscalYear.ts"

const TENANT = "tenant-b"
const FY = "fy-2026-fictif"
const hash = "a".repeat(64)
const documents = [
  ["balance_sheet", "Bilan", "documents/bilan.csv"],
  ["income_statement", "Compte de résultat", "documents/compte-de-resultat.csv"],
  ["notes_annexes", "Notes annexes", "documents/notes-annexes.csv"],
  ["cash_flow", "Tableau des flux de trésorerie", "documents/flux-de-tresorerie.csv"],
  ["trial_balance", "Balance générale", "documents/balance-generale.csv"],
  ["vat", "État TVA", "documents/etat-tva.csv"],
  ["withholdings", "Récapitulatif des retenues", "documents/retenues.csv"],
].map(([kind, label, filename], index) => ({
  kind, label, filename, media_type: "text/csv; charset=utf-8",
  sha256: String(index).repeat(64), byte_size: 100 + index,
}))
const manifest = {
  tenant_id: TENANT, tenant_name: "Dossier fictif", country_code: "TG",
  accounting_regime: "NORMAL",
  fiscal_year: { id: FY, label: "Exercice 2026", start_date: "2026-01-01", end_date: "2026-12-31", status: "OPEN", closed_at: null, closed_by: null },
  period: { from: "2026-01-01", to: "2026-12-31" },
  pack: { pack_id: "tg-2026-v2-2", pack_version: "2.2.0", content_hash: hash },
  thresholds: { hitl_amount_threshold_xof: "1000000", hitl_confidence_threshold_bp: 8500, reconciliation_date_window_days: 3 },
  actor: { actor_id: "settings-b", authentication_type: "bearer", scopes: ["read"] },
  generated_at: "2026-12-31T10:00:00Z", documents, documents_sha256: hash,
  controls: [{ code: "OPEN_MONTHS", severity: "BLOCKING", count: 12, screen: "cloture", items: [], requires_acknowledgement: false }],
  warnings: [{ code: "FISCAL_YEAR_OPEN", message: "Liasse produite sur un exercice ouvert : les chiffres peuvent encore bouger." }],
  disclaimer: "Structure à valider par l'expert-comptable.",
}
afterEach(() => { cleanup(); clearToken(); vi.unstubAllGlobals() })

test("bloc Liasse : métadonnées, documents, empreintes, contrôles, zip", async () => {
  setApiConfig("ohada_test", "https://liasse.invalid")
  resetApiClient()
  const requests: string[] = []
  vi.stubGlobal("fetch", vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const request = input instanceof Request ? input : new Request(input, init)
    const path = new URL(request.url).pathname
    requests.push(path)
    if (path === "/me") return Response.json({ tenant_id: TENANT, actor: "settings-b", scopes: ["read", "settings", "hitl"] })
    if (path.endsWith("/settings")) return Response.json({ tenant_id: TENANT, country_code: "TG", country_pack_id: "tg-2026-v2-2", accounting_regime: "NORMAL", country_pack_effective_from: "2026-01-01", expert_confirmation_status: "CONFIRMED", hitl_amount_threshold_xof: "1000000", hitl_confidence_threshold_bp: 8500, reconciliation_date_window_days: 3 })
    if (path.endsWith("/fiscal-years")) return Response.json({ tenant_id: TENANT, fiscal_years: [{ ...manifest.fiscal_year, opening_present: false, opening_entry: null, closed_note: null, reopened_at: null, reopened_by: null, reopen_note: null, created_at: "2026-01-01T09:00:00Z" }], open_fiscal_year: null })
    if (path.endsWith("/controls")) return Response.json({ tenant_id: TENANT, fiscal_year: manifest.fiscal_year, can_close: false, controls: manifest.controls })
    if (path.endsWith("/package")) return Response.json(manifest)
    if (path.endsWith("/package.zip")) return new Response(new Blob(["zip"]), { headers: { "content-type": "application/zip" } })
    return Response.json({ error: "not found" }, { status: 404 })
  }))
  Object.assign(URL, { createObjectURL: () => "blob:liasse", revokeObjectURL: () => undefined })
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  render(
    <QueryClientProvider client={client}>
      <MemoryRouter initialEntries={["/exercice"]}><App /></MemoryRouter>
    </QueryClientProvider>,
  )
  expect(await screen.findByText(/Liasse de fin d'exercice/)).toBeTruthy()
  expect(await screen.findByText(/exercice ouvert/)).toBeTruthy()
  for (const doc of documents) expect(screen.getAllByText(doc.label).length).toBeGreaterThan(0)
  expect(screen.getByText("aaaaaaaaaaaa…")).toBeTruthy()
  expect(screen.getByText(/OPEN_MONTHS/)).toBeTruthy()
  await userEvent.click(screen.getByRole("button", { name: "Télécharger la liasse (.zip)" }))
  expect(requests.some((path) => path.endsWith("/package.zip"))).toBe(true)
  expect(fiscalYearPackageZipUrl(TENANT, FY, "")).toBe(`/tenants/${TENANT}/fiscal-years/${FY}/package.zip`)
})
