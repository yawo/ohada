// Rejeu du dossier fictif pilote Togo (#114, PR #124) dans
// l'interface RENDUE : le composant réel HitlDetail est monté en
// jsdom (Testing Library), la facture en attente s'affiche, on clique
// le bouton « Approuver », puis la même écriture s'affiche
// comptabilisée (POSTED) et l'audit rendu enregistre la décision.
//
// Niveau prouvé : composants React réels + react-query + client API
// réel, contre un backend fictif à état servi par fetch mocké (mêmes
// formes que l'API ; le parcours moteur réel est rejoué côté Rust
// dans pilot_togo_supplier_invoice_end_to_end). Données 100 %
// fictives, aucun moteur modifié. Preuve jointe :
// fixtures/pilot-togo/evidence-human-validation.md.

import { QueryClient, QueryClientProvider } from "@tanstack/react-query"
import { cleanup, render, screen, waitFor } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { afterEach, expect, test, vi } from "vitest"
import { resetApiClient } from "../src/api/client.ts"
import { setApiConfig } from "../src/api/config.ts"
import { HitlDetail } from "../src/features/invoices/HitlDetail.tsx"

const TASK_ID = "task-pilot-togo-114"
const ENTRY_ID = "entry-pilot-togo-114"
const DOC_ID = "doc-pilot-togo-114"

// Extraction v1 fictive complète, telle que l'écran la consomme.
const EXTRACTION = {
  schema_version: "1",
  document_type: "PURCHASE_INVOICE",
  currency: "XOF",
  country_code_detected: "TG",
  supplier: {
    name: "Fournisseur Fictif Pilote Togo",
    tax_id: null,
    tax_id_kind: "ABSENT",
    confidence_bp: 9999,
  },
  document: {
    number: "FACT-FICTIVE-TG-114-001",
    issue_date: "2026-01-05",
    confidence_bp: 9999,
  },
  lines: [
    {
      line_ref: "L1",
      description: "Prestations fictives du scénario pilote Togo",
      amount_ht: 100000,
      vat_rate_printed_pct: 18,
      vat_amount: 18000,
      amount_ttc: 118000,
      confidence_bp: 9999,
    },
  ],
  totals: {
    total_ht: 100000,
    total_vat: 18000,
    total_ttc: 118000,
    arithmetic_consistent: true,
  },
  e_invoice: { kind: "NONE", qr_code_present: false, evidence: "fictif" },
  tg_tax_attestation: { status: "NOT_APPLICABLE" },
  mobile_money: { is_mobile_money: false },
  quality: { overall_confidence_bp: 9999, flags: [] },
}

const EXTRACTION_V2 = {
  extraction_schema_version: "2",
  document_type: "PURCHASE_INVOICE",
  document_subtype: "invoice",
  normalized: {
    record_schema_version: "2",
    source_schema_version: "2",
    extraction: {
      schema_version: "2",
      parties: { supplier: {
        legal_name: "Fournisseur Fictif Pilote Togo",
        tax_identifiers: [{ kind: "IFU", value: null, confidence_bp: 9999 }],
        confidence_bp: 9999,
      } },
      document: { number: "FACT-FICTIVE-TG-114-001", issue_date: "2026-01-05", confidence_bp: 9999 },
      lines: [{ line_ref: "L1", description: "Prestations fictives du scénario pilote Togo",
        amount_ht: 100000, vat_rate_printed_bp: 1800, vat_amount: 18000,
        amount_ttc: 118000, confidence_bp: 9999 }],
      totals: { total_ht: 100000, total_vat: 18000, total_ttc: 118000 },
      certification: { kind: "NONE", qr_code_present: null, evidence: null },
      tax_evidence: { attestation: { status: "NOT_APPLICABLE", expiry_date: null } },
      mobile_money: { is_mobile_money: false },
      quality: { overall_confidence_bp: 9999, flags: [] },
    },
    validation: { status: "VALID", totals_check: "CONSISTENT", flags: [] },
  },
}

const SUGGESTION = {
  decision_model: "mock-gemini",
  output: {
    schema_version: "1",
    decisions: [
      {
        line_ref: "L1",
        selected_account: "604",
        candidate_rank: 1,
        confidence_bp: 9999,
        rationale: "Prestations fictives du scénario pilote Togo",
      },
    ],
    overall_confidence_bp: 9999,
    tax_risk_flags: ["NONE"],
    needs_human_review: true,
  },
  candidates_by_line: [
    {
      line_ref: "L1",
      candidates: [{ code: "604", label: "Achats stockés", score_bp: 9999 }],
    },
  ],
}

const PROPOSAL = {
  status: "PROPOSED",
  lines: [
    {
      line_no: 1,
      line_ref: "L1",
      account_code: "604",
      side: "DEBIT",
      amount_xof: "100000",
      role: "PRINCIPAL",
      label: "Prestations fictives du scénario pilote Togo",
      tax_rule_id: null,
      confidence_bp: 9999,
      candidate_rank: 1,
    },
    {
      line_no: 2,
      line_ref: null,
      account_code: "4452",
      side: "DEBIT",
      amount_xof: "18000",
      role: "VAT_INPUT",
      label: "TVA récupérable",
      tax_rule_id: "TG_VAT_STANDARD",
      confidence_bp: null,
      candidate_rank: null,
    },
    {
      line_no: 3,
      line_ref: null,
      account_code: "401",
      side: "CREDIT",
      amount_xof: "118000",
      role: "THIRD_PARTY",
      label: "Fournisseur Fictif Pilote Togo",
      tax_rule_id: null,
      confidence_bp: null,
      candidate_rank: null,
    },
  ],
  total_ht_xof: "100000",
  total_vat_xof: "18000",
  total_ttc_xof: "118000",
  total_debit_xof: "118000",
  total_credit_xof: "118000",
  refusals: [],
}

const LINES = [
  {
    line_no: 1,
    account_code: "604",
    debit: "100000",
    credit: "0",
    line_role: "PRINCIPAL",
    third_party_id: null,
    label: "Prestations fictives du scénario pilote Togo",
    tax_rule_id: null,
  },
  {
    line_no: 2,
    account_code: "4452",
    debit: "18000",
    credit: "0",
    line_role: "VAT_INPUT",
    third_party_id: null,
    label: "TVA récupérable",
    tax_rule_id: "TG_VAT_STANDARD",
  },
  {
    line_no: 3,
    account_code: "401",
    debit: "0",
    credit: "118000",
    line_role: "THIRD_PARTY",
    third_party_id: null,
    label: "Fournisseur Fictif Pilote Togo",
    tax_rule_id: null,
  },
]

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
  resetApiClient()
})

test.each([{ label: "v1", extraction: EXTRACTION }, { label: "v2", extraction: EXTRACTION_V2 }])(
  "pilote Togo rendu $label : facture en attente, clic Approuver, POSTED + audit",
  async ({ extraction }) => {
  setApiConfig("ohada_test", "https://ledger.invalid")
  resetApiClient()
  // jsdom ne fournit pas les object URLs du viewer document.
  URL.createObjectURL = vi.fn(() => "blob:pilot-togo-fictif")
  URL.revokeObjectURL = vi.fn()

  // Backend fictif à état : POSTED uniquement après le POST approve,
  // comme le moteur 100 % HITL.
  let entryStatus = "PENDING_HITL"
  const auditEntries: unknown[] = [
    {
      id: "audit-send-114",
      action: "SEND_TO_HITL",
      actor: "system",
      entity: "HITL_TASK",
      entity_id: TASK_ID,
      detail: { reason_code: "HUMAN_VALIDATION_REQUIRED" },
      at: "2026-01-05T10:00:00Z",
    },
  ]
  const seen: string[] = []
  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const request =
        input instanceof Request ? input : new Request(input, init)
      const path = new URL(request.url).pathname
      seen.push(`${request.method} ${path}`)
      if (path === "/me") {
        return Response.json({
          tenant_id: "tenant-pilot-togo-114",
          actor: "reviewer-fictif",
          scopes: ["read", "hitl"],
        })
      }
      if (path === `/hitl/${TASK_ID}`) {
        return Response.json({
          task: {
            id: TASK_ID,
            entry_id: ENTRY_ID,
            document_id: DOC_ID,
            status: entryStatus === "PENDING_HITL" ? "OPEN" : "RESOLVED",
            created_at: "2026-01-05T10:00:00Z",
            resolved_by: entryStatus === "PENDING_HITL" ? null : "reviewer-fictif",
            resolved_at:
              entryStatus === "PENDING_HITL" ? null : "2026-01-05T10:05:00Z",
            resolution_note: null,
          },
          entry: {
            status: entryStatus,
            entry_date: "2026-01-05",
            description: "Facture fournisseur FACT-FICTIVE-TG-114-001",
            confidence_bp: 9999,
            tax_context: { source: "AI_PROPOSAL", country: "TG" },
          },
          extraction,
          extraction_state: {
            kind: extraction === EXTRACTION_V2 ? "V2" : "V1",
            approvable: true,
            error: null,
          },
          imputation: [],
          imputation_suggestion: SUGGESTION,
          entry_proposal: PROPOSAL,
          reasons: [
            {
              reason_code: "HUMAN_VALIDATION_REQUIRED",
              severity: "BLOCKING",
              policy_id: "AI_PROPOSAL_HUMAN_VALIDATION",
              detail: { confidence_bp: 9999 },
            },
          ],
          lines: LINES,
        })
      }
      if (path === `/documents/${DOC_ID}`) {
        return Response.json({
          document: { id: DOC_ID, mime_type: "image/png" },
          extraction,
          entry_proposal: PROPOSAL,
        })
      }
      if (path.endsWith(`/documents/${DOC_ID}/file`)) {
        return new Response(new Blob(["fictif"], { type: "image/png" }), {
          status: 200,
          headers: { "Content-Type": "image/png" },
        })
      }
      if (path === `/hitl/${TASK_ID}/approve` && request.method === "POST") {
        entryStatus = "POSTED"
        auditEntries.push({
          id: "audit-approve-114",
          action: "APPROVE",
          actor: "reviewer-fictif",
          entity: "HITL_TASK",
          entity_id: TASK_ID,
          detail: { entry_id: ENTRY_ID },
          at: "2026-01-05T10:05:00Z",
        })
        return Response.json({
          task_id: TASK_ID,
          entry_id: ENTRY_ID,
          status: "POSTED",
        })
      }
      if (path === `/hitl/${TASK_ID}/audit`) {
        return Response.json({ task_id: TASK_ID, entries: auditEntries })
      }
      return new Response(JSON.stringify({ error: "not found" }), {
        status: 404,
      })
    }),
  )

  const queryClient = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  })
  render(
    <QueryClientProvider client={queryClient}>
      <HitlDetail
        taskId={TASK_ID}
        tenantId="tenant-pilot-togo-114"
        thresholdBp={8500}
        canWrite
        onBack={() => {}}
      />
    </QueryClientProvider>,
  )

  // 1. Facture en attente affichée : fournisseur, montants, statut
  //    PENDING_HITL, motif de validation humaine, badge IA 9999.
  expect(
    await screen.findByRole("heading", {
      name: /Fournisseur Fictif Pilote Togo/,
    }),
  ).toBeTruthy()
  expect(screen.getByText(/PENDING_HITL/)).toBeTruthy()
  expect(screen.getByText("Validation humaine obligatoire")).toBeTruthy()
  expect(screen.queryByText(/HUMAN_VALIDATION_REQUIRED/)).toBeNull()
  expect(
    screen.getAllByText("Fournisseur Fictif Pilote Togo").length,
  ).toBeGreaterThan(0)
  expect(screen.getAllByText(/118\s000/).length).toBeGreaterThan(0)
  expect(screen.getAllByText(/100\s000/).length).toBeGreaterThan(0)
  expect(screen.getAllByText(/IA · 99,99 %/).length).toBeGreaterThan(0)
  // Zéro comptabilisation avant le clic, malgré la confiance 9999.
  expect(screen.queryByText(/Extraction invalide/)).toBeNull()
  expect(screen.queryByText(/POSTED/)).toBeNull()
  expect(screen.queryByText(/Écriture comptabilisée/)).toBeNull()
  expect(seen).not.toContain(`POST /hitl/${TASK_ID}/approve`)

  // 2. Clic humain sur le bouton de validation rendu.
  const approveButton = screen.getByRole("button", { name: "Approuver" })
  expect((approveButton as HTMLButtonElement).disabled).toBe(false)
  await userEvent.click(approveButton)

  // 3. Même écriture comptabilisée : résumé de résolution avec le
  //    même entry_id, statut POSTED rendu, actions fermées.
  expect(
    await screen.findByText(
      new RegExp(`écriture ${ENTRY_ID} → POSTED`),
    ),
  ).toBeTruthy()
  await waitFor(() =>
    expect(screen.getAllByText(/POSTED/).length).toBeGreaterThan(0),
  )
  expect(screen.getByText(/Écriture comptabilisée/)).toBeTruthy()
  expect(screen.queryByRole("button", { name: "Approuver" })).toBeNull()

  // 4. Audit rendu : SEND_TO_HITL puis APPROVE, acteur humain, ordre
  //    dans le DOM.
  const sendEntry = await screen.findByText(/SEND_TO_HITL · system/)
  const approveEntry = await screen.findByText(/APPROVE · reviewer-fictif/)
  expect(
    sendEntry.compareDocumentPosition(approveEntry) &
      Node.DOCUMENT_POSITION_FOLLOWING,
  ).toBeTruthy()
  expect(screen.getByText(/Entrée d.audit enregistrée/)).toBeTruthy()

  // 5. Le POST approve n'a eu lieu qu'une fois, après l'affichage.
  expect(
    seen.filter((call) => call === `POST /hitl/${TASK_ID}/approve`),
  ).toHaveLength(1)
  },
)

// #138 (2e revue) : écran aligné sur extraction_state backend.
async function renderTaskWithState(state: unknown, extraction: unknown, documentId: string | null) {
  setApiConfig("ohada_test", "https://ledger.invalid")
  resetApiClient()
  URL.createObjectURL = vi.fn(() => "blob:fictif")
  URL.revokeObjectURL = vi.fn()
  const seen: string[] = []
  vi.stubGlobal("fetch", vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const request = input instanceof Request ? input : new Request(input, init)
    const path = new URL(request.url).pathname
    seen.push(`${request.method} ${path}`)
    if (path === "/me") return Response.json({ tenant_id: "t", actor: "rev", scopes: ["read", "hitl"] })
    if (path === `/hitl/${TASK_ID}`) return Response.json({
      task: { id: TASK_ID, entry_id: ENTRY_ID, document_id: documentId, status: "OPEN",
        created_at: "2026-01-05T10:00:00Z", resolved_by: null, resolved_at: null, resolution_note: null },
      entry: { status: "PENDING_HITL", entry_date: "2026-01-05", description: "Écriture fictive",
        confidence_bp: null, tax_context: null },
      extraction, extraction_state: state, imputation: [], imputation_suggestion: null,
      entry_proposal: null, reasons: [], lines: LINES,
    })
    if (path === `/documents/${DOC_ID}`) return Response.json({ document: { id: DOC_ID, mime_type: "image/png" } })
    if (path.endsWith(`/documents/${DOC_ID}/file`))
      return new Response(new Blob(["fictif"], { type: "image/png" }), { status: 200, headers: { "Content-Type": "image/png" } })
    if (path === `/hitl/${TASK_ID}/approve`) return Response.json({ task_id: TASK_ID, entry_id: ENTRY_ID, status: "POSTED" })
    if (path === `/hitl/${TASK_ID}/reject`) return Response.json({ task_id: TASK_ID, entry_id: ENTRY_ID, status: "REJECTED" })
    if (path === `/hitl/${TASK_ID}/audit`) return Response.json({ task_id: TASK_ID, entries: [] })
    return new Response(JSON.stringify({ error: "not found" }), { status: 404 })
  }))
  const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  render(<QueryClientProvider client={queryClient}>
    <HitlDetail taskId={TASK_ID} tenantId="t" thresholdBp={8500} canWrite onBack={() => {}} />
  </QueryClientProvider>)
  return seen
}

test("tâche manuelle sans OCR : approbation possible à l'écran", async () => {
  const seen = await renderTaskWithState(
    { kind: "NONE", approvable: true, error: null }, null, null)
  expect(await screen.findByText(/Tâche manuelle sans OCR/)).toBeTruthy()
  const approve = screen.getByRole("button", { name: "Approuver" }) as HTMLButtonElement
  expect(approve.disabled).toBe(false)
  expect((screen.getByRole("button", { name: "Corriger" }) as HTMLButtonElement).disabled).toBe(false)
  await userEvent.click(approve)
  await waitFor(() => expect(seen).toContain(`POST /hitl/${TASK_ID}/approve`))
})

test("v2 incomplet : approuver/corriger bloqués, rejet libre", async () => {
  const seen = await renderTaskWithState(
    { kind: "V2", approvable: false, error: "extraction v2 invalide : normalisé mal formé" },
    { ...EXTRACTION_V2, normalized: null }, DOC_ID)
  expect(await screen.findByText(/Extraction invalide : extraction v2 invalide/)).toBeTruthy()
  expect((screen.getByRole("button", { name: "Approuver" }) as HTMLButtonElement).disabled).toBe(true)
  expect((screen.getByRole("button", { name: "Corriger" }) as HTMLButtonElement).disabled).toBe(true)
  const reject = screen.getByRole("button", { name: "Rejeter" }) as HTMLButtonElement
  expect(reject.disabled).toBe(false)
  await userEvent.click(reject)
  await waitFor(() => expect(seen).toContain(`POST /hitl/${TASK_ID}/reject`))
  expect(seen).not.toContain(`POST /hitl/${TASK_ID}/approve`)
})

test("v1 illisible à l'écran : alerte de lecture, décisions inchangées", async () => {
  const seen = await renderTaskWithState(
    { kind: "V1", approvable: true, error: null },
    { document: { issue_date: 42 } }, DOC_ID)
  expect(await screen.findByText(/Lecture OCR v1 impossible à afficher/)).toBeTruthy()
  expect(screen.queryByText(/Extraction invalide/)).toBeNull()
  const approve = screen.getByRole("button", { name: "Approuver" }) as HTMLButtonElement
  expect(approve.disabled).toBe(false)
  await userEvent.click(approve)
  await waitFor(() => expect(seen).toContain(`POST /hitl/${TASK_ID}/approve`))
})
