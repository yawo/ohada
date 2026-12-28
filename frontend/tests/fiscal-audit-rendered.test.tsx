// Audit #197 rendu : ambiguïté de fiche tiers — approbation
// bloquée, choix explicite de la fiche, retenue recalculée
// annoncée, approbation débloquée. Fetch mocké au contrat.
import { QueryClient, QueryClientProvider } from "@tanstack/react-query"
import { cleanup, render, screen, waitFor } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { afterEach, expect, test, vi } from "vitest"
import { resetApiClient } from "../src/api/client.ts"
import { setApiConfig } from "../src/api/config.ts"
import { HitlDetail } from "../src/features/invoices/HitlDetail.tsx"

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
  resetApiClient()
})

const candidates = [
  {
    id: "tp-a",
    kind: "SUPPLIER",
    name: "Prestataire Ambigu Fictif",
    tax_id: "NIF-A",
    is_resident: true,
    withholding_subject: true,
    attestation_ref: null,
    attestation_expiry: null,
  },
  {
    id: "tp-b",
    kind: "SUPPLIER",
    name: "PRESTATAIRE AMBIGU FICTIF",
    tax_id: null,
    is_resident: true,
    withholding_subject: false,
    attestation_ref: null,
    attestation_expiry: null,
  },
]

test("ambiguïté tiers : approuver bloqué, rattachement, retenue recalculée", async () => {
  setApiConfig("ohada_test", "https://fiscal.invalid")
  resetApiClient()
  let attached = false
  const attachBodies: Array<Record<string, unknown>> = []
  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const request = input instanceof Request ? input : new Request(input, init)
      const path = new URL(request.url).pathname
      if (path === "/hitl/t1/third-party" && request.method === "POST") {
        attachBodies.push((await request.json()) as Record<string, unknown>)
        attached = true
        return Response.json({
          task_id: "t1",
          entry_id: "e1",
          status: "PENDING_HITL",
          third_party_id: "tp-a",
          third_party_file: candidates[0],
          withholding_recomputed: true,
          total_withholding_xof: "3000",
          withholding: { third_party_id: "tp-a", amount_xof: "3000" },
        })
      }
      if (path === "/hitl/t1")
        return Response.json({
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
            description: "Facture Prestataire Ambigu Fictif",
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
              reason_code: "THIRD_PARTY_FILE_MISMATCH",
              severity: "BLOCKING",
              policy_id: "THIRD_PARTY_FILE",
              detail: {
                message:
                  "Plusieurs fiches tiers correspondent à la pièce : aucune proposée, le cabinet tranche.",
              },
            },
          ],
          lines: [
            { line_no: 1, account_code: "622", debit: "100000", credit: "0", line_role: "PRINCIPAL", third_party_id: null, label: "Honoraires fictifs", tax_rule_id: null },
            { line_no: 2, account_code: "401", debit: "0", credit: "100000", line_role: "THIRD_PARTY", third_party_id: attached ? "tp-a" : null, label: "Prestataire Ambigu Fictif", tax_rule_id: null },
          ],
          fiscal_identity: {
            tenant_name: "Cabinet Fictif",
            tenant_vat_liable: null,
            tenant_vat_liable_label: "non déclarée",
            tenant_vat_liable_since: null,
            tenant_tax_id: null,
            tenant_legal_address: null,
            third_party_file: attached ? candidates[0] : null,
            proposed_tax_id: null,
            ambiguous_third_party_ids: attached ? [] : ["tp-a", "tp-b"],
            ambiguous_third_parties: attached ? [] : candidates,
            document_tax_ids: [],
            document_supplier_name: "Prestataire Ambigu Fictif",
          },
        })
      return Response.json({ error: "not found" }, { status: 404 })
    }),
  )
  render(
    <QueryClientProvider
      client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}
    >
      <HitlDetail taskId="t1" tenantId="demo-lome" thresholdBp={8500} canWrite onBack={() => {}} />
    </QueryClientProvider>,
  )
  const user = userEvent.setup()
  expect(
    await screen.findByText("Quelle fiche correspond à cette pièce ?"),
  ).toBeTruthy()
  expect(
    (screen.getByRole("button", { name: /Approuver/ }) as HTMLButtonElement)
      .disabled,
  ).toBe(true)
  const attachButtons = screen.getAllByRole("button", {
    name: "Rattacher cette fiche",
  })
  expect(attachButtons).toHaveLength(2)
  await user.click(attachButtons[0])
  await waitFor(() =>
    expect(screen.getByText(/Fiche rattachée, retenue recalculée/)).toBeTruthy(),
  )
  expect(attachBodies).toEqual([{ third_party_id: "tp-a" }])
  await waitFor(() =>
    expect(
      (screen.getByRole("button", { name: /Approuver/ }) as HTMLButtonElement)
        .disabled,
    ).toBe(false),
  )
})
