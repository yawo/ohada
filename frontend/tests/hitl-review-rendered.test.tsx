// Revue #151 : note AIRSI serveur non bloquante vs blocage qualité.
// Données fictives du cas de référence, servies par l'API mockée :
// rien n'est codé en dur dans l'écran.
import { QueryClient, QueryClientProvider } from "@tanstack/react-query"
import { cleanup, render, screen } from "@testing-library/react"
import { afterEach, expect, test, vi } from "vitest"
import { resetApiClient } from "../src/api/client.ts"
import { setApiConfig } from "../src/api/config.ts"
import { HitlDetail } from "../src/features/invoices/HitlDetail.tsx"

afterEach(() => { cleanup(); vi.unstubAllGlobals(); resetApiClient() })

function extraction(flags: string[]) {
  return {
    extraction_schema_version: "2", document_type: "PURCHASE_INVOICE", document_subtype: "invoice",
    normalized: {
      record_schema_version: "2", source_schema_version: "2",
      pack_provenance: { pack_id: "ci-2026-v2-1", pack_version: "2.1.0", content_hash: "sha256:abc" },
      extraction: {
        schema_version: "2",
        parties: { supplier: { legal_name: "Atelier Factice Azur CI", tax_identifiers: [], confidence_bp: 9999 } },
        document: { number: "TEST-AIRSI", issue_date: "2026-12-24", confidence_bp: 9999 },
        lines: [{ line_ref: "L1", description: "Cartons destinés à la revente", amount_ht: 120000, vat_rate_printed_bp: 1800, airsi_rate_printed_bp: 200, vat_amount: 21600, amount_ttc: 141600, confidence_bp: 9999 }],
        totals: { total_ht: 120000, total_vat: 21600, total_ttc: 141600 },
        certification: { kind: "NONE", qr_code_present: null, evidence: null },
        tax_evidence: { attestation: { status: "NOT_APPLICABLE", expiry_date: null } },
        mobile_money: { is_mobile_money: false },
        quality: { overall_confidence_bp: 9999, flags },
      },
      validation: { status: "VALID", totals_check: "CONSISTENT", flags: [] },
    },
  }
}

function mock(blocked: boolean) {
  setApiConfig("ohada_test", "https://ledger.invalid"); resetApiClient()
  URL.createObjectURL = vi.fn(() => "blob:fictif"); URL.revokeObjectURL = vi.fn()
  vi.stubGlobal("fetch", vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const request = input instanceof Request ? input : new Request(input, init)
    const path = new URL(request.url).pathname
    if (path === "/hitl/t1") return Response.json({
      task: { id: "t1", entry_id: blocked ? null : "e1", document_id: "d1", status: blocked ? "BLOCKED" : "OPEN", created_at: "2026-12-24T10:00:00Z", resolved_by: null, resolved_at: null, resolution_note: null },
      entry: blocked ? null : { status: "PENDING_HITL", entry_date: "2026-12-24", description: "Facture TEST-AIRSI", confidence_bp: 9999, tax_context: null },
      extraction: extraction(blocked ? ["TEXT_INSTRUCTIONS_IN_DOCUMENT"] : []),
      extraction_state: { kind: "V2", approvable: !blocked, error: blocked ? "qualité" : null },
      imputation: [], imputation_suggestion: null,
      entry_proposal: blocked
        ? { status: "REFUSED", lines: [], refusals: [{ code: "QUALITY_FLAGS_PRESENT", message: "Le document contient du texte détecté comme une consigne. Les montants ne peuvent pas être validés.", line_ref: null }] }
        : { status: "PROPOSED", total_ht_xof: "120000", total_vat_xof: "21600", total_ttc_xof: "141600", total_airsi_xof: "0", hitl_warnings: ["taux réduit AIRSI visible : pas de retenue côté acheteur (validation expert 24/12), la retenue AIRSI ventes est du côté du vendeur formel"], refusals: [], lines: [] },
      reasons: blocked ? [{ reason_code: "TEXT_INSTRUCTIONS_IN_DOCUMENT", severity: "BLOCKING", policy_id: null, detail: "Le document contient du texte détecté comme une consigne. Les montants ne peuvent pas être validés." }] : [],
      lines: blocked ? [] : [
        { line_no: 1, account_code: "608", debit: "120000", credit: "0", line_role: "PRINCIPAL", third_party_id: null, label: "Cartons destinés à la revente", tax_rule_id: null },
        { line_no: 2, account_code: "4452", debit: "21600", credit: "0", line_role: "VAT_INPUT", third_party_id: null, label: "TVA récupérable sur achats", tax_rule_id: null },
        { line_no: 3, account_code: "401", debit: "0", credit: "141600", line_role: "THIRD_PARTY", third_party_id: null, label: "Atelier Factice Azur CI", tax_rule_id: null },
      ],
    })
    if (path === "/documents/d1") return Response.json({ document: { id: "d1", mime_type: "application/pdf" } })
    if (path.endsWith("/documents/d1/file")) return new Response(new Blob(["%PDF"], { type: "application/pdf" }), { status: 200 })
    return new Response("{}", { status: 404 })
  }))
  render(<QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
    <HitlDetail taskId="t1" tenantId="t" thresholdBp={8500} canWrite onBack={() => {}} />
  </QueryClientProvider>)
}

test("AIRSI à valider : note serveur non bloquante, écriture équilibrée, approuvable", async () => {
  mock(false)
  expect(await screen.findByText(/Note experte · AIRSI 2 %/)).toBeTruthy()
  expect(screen.getByText(/pas de retenue côté acheteur/)).toBeTruthy()
  expect(screen.getByText(/Note non bloquante/)).toBeTruthy()
  expect(screen.getByText("Équilibrée")).toBeTruthy()
  expect(screen.getByText(/Retenue AIRSI sur cet achat/)).toBeTruthy()
  expect(screen.queryByText("4478")).toBeNull()
  expect((screen.getByRole("button", { name: /Approuver/ }) as HTMLButtonElement).disabled).toBe(false)
  expect(screen.getByText("ci-2026-v2-1")).toBeTruthy()
})

test("bloqué qualité : motif + code, aucune ligne, approuver désactivé, pièce gardée", async () => {
  mock(true)
  expect(await screen.findByText("Bloqué")).toBeTruthy()
  expect(screen.getAllByText(/texte détecté comme une consigne/).length).toBeGreaterThan(0)
  expect(screen.getByText("TEXT_INSTRUCTIONS_IN_DOCUMENT")).toBeTruthy()
  expect(screen.getByText(/Aucune écriture générée/)).toBeTruthy()
  expect(screen.queryByText("608")).toBeNull()
  expect((screen.getByRole("button", { name: /Approuver/ }) as HTMLButtonElement).disabled).toBe(true)
  expect(screen.getByLabelText(/Motif de rejet/)).toBeTruthy()
})
