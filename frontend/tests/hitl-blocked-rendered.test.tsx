// Tri BLOCKED (#105) dans l'interface RENDUE : dossier bloqué sans
// écriture, ni Approuver ni Corriger les lignes, rejet bloqué sans
// motif, correction du compte à la source par l'API autorisée puis
// clic Rejouer -> proposition liée en validation humaine, rien
// comptabilisé.
// Backend fictif à état via fetch mocké, formes de l'API réelle.

import { QueryClient, QueryClientProvider } from "@tanstack/react-query"
import { cleanup, render, screen } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { afterEach, expect, test, vi } from "vitest"
import { resetApiClient } from "../src/api/client.ts"
import { setApiConfig } from "../src/api/config.ts"
import { HitlDetail } from "../src/features/invoices/HitlDetail.tsx"

const CASE_ID = "blocked-case-105"
const DOC_ID = "doc-blocked-105"

const EXTRACTION = {
  schema_version: "1",
  document_type: "PURCHASE_INVOICE",
  currency: "XOF",
  supplier: { name: "Fournisseur Fictif", tax_id: null, tax_id_kind: "ABSENT", confidence_bp: 9000 },
  document: { number: "F-BLOQUEE-105", issue_date: "2026-01-05", confidence_bp: 9000 },
  lines: [
    {
      line_ref: "L1",
      description: "Service fictif",
      amount_ht: 1000,
      vat_rate_printed_pct: 18,
      vat_amount: 180,
      amount_ttc: 1180,
      confidence_bp: 9000,
    },
  ],
  totals: { total_ht: 1000, total_vat: 180, total_ttc: 9999, arithmetic_consistent: false },
  e_invoice: { kind: "NONE", qr_code_present: false, evidence: "" },
  tg_tax_attestation: { status: "NOT_APPLICABLE" },
  mobile_money: { is_mobile_money: false },
  quality: { overall_confidence_bp: 9000, flags: [] },
}

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
  resetApiClient()
})

test("BLOCKED rendu : pas d'approbation, motif requis, correction à la source puis rejeu lié", async () => {
  setApiConfig("ohada_test", "https://ledger.invalid")
  resetApiClient()
  URL.createObjectURL = vi.fn(() => "blob:blocked-fictif")
  URL.revokeObjectURL = vi.fn()
  let replayed = false
  let corrected = false
  const seen: string[] = []
  const bodies: Record<string, unknown> = {}
  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const request = input instanceof Request ? input : new Request(input, init)
      const path = new URL(request.url).pathname
      seen.push(`${request.method} ${path}`)
      if (request.method === "POST") {
        const text = await request.clone().text()
        bodies[path] = text ? JSON.parse(text) : null
      }
      if (path === "/me") {
        return Response.json({ tenant_id: "tenant-105", actor: "reviewer", scopes: ["read", "hitl"] })
      }
      if (path === `/hitl/${CASE_ID}`) {
        return Response.json({
          task: {
            id: CASE_ID,
            entry_id: replayed ? "entry-linked-105" : null,
            document_id: DOC_ID,
            status: replayed ? "RESOLVED" : "BLOCKED",
            created_at: "2026-01-05T10:00:00Z",
            resolved_by: replayed ? "reviewer" : null,
            resolved_at: replayed ? "2026-01-05T10:05:00Z" : null,
            resolution_note: null,
            linked_task_id: replayed ? "task-linked-105" : null,
          },
          entry: replayed
            ? {
                status: "PENDING_HITL",
                entry_date: "2026-01-05",
                description: "Facture fournisseur F-BLOQUEE-105",
                confidence_bp: 9000,
                tax_context: null,
              }
            : null,
          extraction: EXTRACTION,
          extraction_state: { kind: "V1", approvable: true, error: null },
          imputation: [],
          imputation_suggestion: {
            output: {
              decisions: [
                {
                  line_ref: "L1",
                  selected_account: corrected ? "604" : "699999",
                  candidate_rank: 1,
                  confidence_bp: 9000,
                  rationale: "Choix fictif",
                },
              ],
              overall_confidence_bp: 9000,
            },
            candidates_by_line: [],
          },
          entry_proposal: {
            status: "REFUSED",
            lines: [],
            refusals: [
              { code: "ACCOUNT_UNKNOWN", message: "Compte suggéré absent du plan comptable : 699999.", line_ref: "L1" },
            ],
          },
          reasons: [
            {
              reason_code: "ACCOUNT_UNKNOWN",
              severity: "BLOCKING",
              policy_id: "ADR_001_BLOCKED",
              detail: {
                message: "Compte suggéré absent du plan comptable : 699999.",
                line_ref: "L1",
              },
            },
          ],
          lines: [],
        })
      }
      if (path === `/documents/${DOC_ID}`) {
        return Response.json({ document: { id: DOC_ID, mime_type: "image/png" } })
      }
      if (path.endsWith(`/documents/${DOC_ID}/file`)) {
        return new Response(new Blob(["fictif"], { type: "image/png" }), {
          status: 200,
          headers: { "Content-Type": "image/png" },
        })
      }
      if (path === `/hitl/${CASE_ID}/correct-source` && request.method === "POST") {
        corrected = true
        return Response.json({
          task_id: CASE_ID,
          blocked_case_id: CASE_ID,
          line_ref: "L1",
          previous_account_code: "699999",
          account_code: "604",
          status: "BLOCKED",
        })
      }
      if (path === `/hitl/${CASE_ID}/replay` && request.method === "POST") {
        replayed = true
        return Response.json({
          task_id: CASE_ID,
          blocked_case_id: CASE_ID,
          linked_task_id: "task-linked-105",
          entry_id: "entry-linked-105",
          status: "PENDING_HITL",
          created: true,
        })
      }
      if (path === `/hitl/${CASE_ID}/audit`) {
        return Response.json({
          task_id: CASE_ID,
          entries: [
            {
              id: "audit-blocked-105",
              action: "SEND_TO_BLOCKED",
              actor: "system:ai-proposal",
              entity: "HITL_TASK",
              entity_id: CASE_ID,
              detail: {},
              at: "2026-01-05T10:00:00Z",
            },
          ],
        })
      }
      return new Response(JSON.stringify({ error: "not found" }), { status: 404 })
    }),
  )
  const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  render(
    <QueryClientProvider client={queryClient}>
      <HitlDetail taskId={CASE_ID} tenantId="tenant-105" thresholdBp={8500} canWrite onBack={() => {}} />
    </QueryClientProvider>,
  )
  expect(await screen.findByRole("heading", { name: /Fournisseur Fictif/ })).toBeTruthy()
  expect(screen.getByText("Bloqué")).toBeTruthy()
  expect(screen.getByText(/Approbation indisponible/)).toBeTruthy()
  expect(screen.getByText(/Aucune écriture générée/)).toBeTruthy()
  expect(screen.getAllByText(/Compte suggéré absent/).length).toBeGreaterThan(0)
  expect((screen.getByRole("button", { name: /Approuver/ }) as HTMLButtonElement).disabled).toBe(true)
  expect(
    screen.queryByRole("button", { name: /Corriger les lignes/ }),
  ).toBeNull()
  expect(screen.queryByText(/POSTED/)).toBeNull()
  const reject = screen.getByRole("button", { name: "Rejeter" }) as HTMLButtonElement
  expect(reject.disabled).toBe(true)
  await userEvent.type(screen.getByLabelText(/Motif de rejet/), "à vérifier")
  expect(reject.disabled).toBe(false)
  // Correction à la source par le chemin produit : compte 604 pour
  // la ligne L1 (pré-remplie depuis le refus), aucun SQL, aucune
  // écriture créée par la correction elle-même.
  expect(
    (screen.getByLabelText(/Ligne à corriger/) as HTMLInputElement).value,
  ).toBe("L1")
  await userEvent.type(screen.getByLabelText(/Compte d.achat corrigé/), "604")
  await userEvent.click(
    screen.getByRole("button", { name: /Corriger le compte à la source/ }),
  )
  expect(await screen.findByText(/Compte corrigé à la source/)).toBeTruthy()
  expect(seen.filter((call) => call === `POST /hitl/${CASE_ID}/correct-source`)).toHaveLength(1)
  expect(bodies[`/hitl/${CASE_ID}/correct-source`]).toMatchObject({
    line_ref: "L1",
    account_code: "604",
  })
  await userEvent.click(screen.getByRole("button", { name: /Rejouer après correction/ }))
  expect(await screen.findByText(/proposition liée en validation humaine/)).toBeTruthy()
  expect(seen.filter((call) => call === `POST /hitl/${CASE_ID}/replay`)).toHaveLength(1)
  expect(seen).not.toContain(`POST /hitl/${CASE_ID}/approve`)
})
