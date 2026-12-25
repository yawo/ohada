// Tests écran de validation facture (issue #93) : pièce/suggestions/
// écriture proposée/totaux viennent du détail HITL réel ; les composants
// React ne sont pas rendus ici (pas de jsdom), on couvre le parsing de la
// suggestion persistée, les totaux exacts, le badge IA et les chargeurs.

import assert from "node:assert/strict"
import test from "node:test"
import { createApiClient } from "../src/api/client.ts"
import { setApiConfig } from "../src/api/config.ts"
import { parseImputationSuggestion } from "../src/features/invoices/extraction.ts"
import {
  loadHitlTask,
  loadHitlTasks,
  proposalBadgeForLine,
  summarizeCorrectionLines,
  summarizeJournalLines,
  type EntryProposal,
  type JournalLineView,
} from "../src/features/invoices/hitl.ts"

const SUGGESTION = {
  decision_model: "mock-gemini",
  output: {
    schema_version: "1",
    decisions: [
      {
        line_ref: "L1",
        selected_account: "604",
        candidate_rank: 2,
        confidence_bp: 9999,
        rationale: "Achat de marchandises",
      },
    ],
    overall_confidence_bp: 9999,
    tax_risk_flags: ["NONE"],
    needs_human_review: true,
  },
  candidates_by_line: [
    {
      line_ref: "L1",
      candidates: [
        { code: "601", label: "Achats de marchandises", score_bp: 9100 },
        { code: "604", label: "Achats stockés", score_bp: 9000 },
      ],
    },
  ],
}

const PROPOSAL: EntryProposal = {
  status: "PROPOSED",
  lines: [
    {
      line_no: 1,
      line_ref: "L1",
      account_code: "604",
      side: "DEBIT",
      amount_xof: "1000",
      role: "PRINCIPAL",
      label: "Marchandises",
      tax_rule_id: null,
      confidence_bp: 9999,
      candidate_rank: 2,
    },
    {
      line_no: 2,
      line_ref: null,
      account_code: "4452",
      side: "DEBIT",
      amount_xof: "180",
      role: "VAT_INPUT",
      label: "TVA récupérable",
      tax_rule_id: "CI_VAT_STANDARD",
      confidence_bp: null,
      candidate_rank: null,
    },
    {
      line_no: 3,
      line_ref: null,
      account_code: "401",
      side: "CREDIT",
      amount_xof: "1180",
      role: "THIRD_PARTY",
      label: "Fournisseur",
      tax_rule_id: null,
      confidence_bp: null,
      candidate_rank: null,
    },
  ],
  total_ht_xof: "1000",
  total_vat_xof: "180",
  total_ttc_xof: "1180",
  total_debit_xof: "1180",
  total_credit_xof: "1180",
  refusals: [],
}

const LINES: JournalLineView[] = [
  {
    line_no: 1,
    account_code: "604",
    debit: "1000",
    credit: "0",
    line_role: "PRINCIPAL",
    third_party_id: null,
    label: "Marchandises",
    tax_rule_id: null,
  },
  {
    line_no: 2,
    account_code: "4452",
    debit: "180",
    credit: "0",
    line_role: "VAT_INPUT",
    third_party_id: null,
    label: "TVA récupérable",
    tax_rule_id: "CI_VAT_STANDARD",
  },
  {
    line_no: 3,
    account_code: "401",
    debit: "0",
    credit: "1180",
    line_role: "THIRD_PARTY",
    third_party_id: null,
    label: "Fournisseur",
    tax_rule_id: null,
  },
]

test("suggestion persistée : candidats Top-5, sélection, rang et justification", () => {
  const parsed = parseImputationSuggestion(SUGGESTION)
  assert.equal(parsed.ok, true)
  if (!parsed.ok) return
  assert.equal(parsed.data.model, "mock-gemini")
  assert.equal(parsed.data.overallConfidenceBp, 9999)
  assert.deepEqual(parsed.data.lines[0]?.candidates, [
    {
      rank: 1,
      accountCode: "601",
      label: "Achats de marchandises",
      scoreBp: 9100,
      selected: false,
    },
    {
      rank: 2,
      accountCode: "604",
      label: "Achats stockés",
      scoreBp: 9000,
      selected: true,
    },
  ])
  assert.equal(parsed.data.lines[0]?.rationale, "Achat de marchandises")
  assert.equal(parseImputationSuggestion(null).ok, false)
  assert.equal(
    parseImputationSuggestion({ ...SUGGESTION, candidates_by_line: "non" }).ok,
    false,
  )
})

test("totaux écriture et correction : exacts, déséquilibre et invalides bloqués", () => {
  assert.deepEqual(summarizeJournalLines(LINES), {
    totalDebit: "1180",
    totalCredit: "1180",
    balanced: true,
  })
  const form = LINES.map((line) => ({
    account_code: line.account_code,
    debit: line.debit,
    credit: line.credit,
    line_role: line.line_role,
    label: line.label ?? "",
  }))
  assert.equal(summarizeCorrectionLines(form).balanced, true)
  const unbalanced = summarizeCorrectionLines([
    form[0]!,
    form[1]!,
    { ...form[2]!, credit: "1179" },
  ])
  assert.equal(unbalanced.balanced, false)
  assert.equal(unbalanced.amountsValid, true)
  const invalid = summarizeCorrectionLines([
    { ...form[0]!, debit: "10.5" },
    form[2]!,
  ])
  assert.equal(invalid.balanced, false)
  assert.equal(invalid.amountsValid, false)
  assert.equal(
    summarizeCorrectionLines([
      { ...form[0]!, debit: "0" },
      { ...form[2]!, credit: "0" },
    ]).balanced,
    false,
  )
})

test("badge IA : seulement sur la ligne proposée inchangée", () => {
  assert.deepEqual(proposalBadgeForLine(PROPOSAL, LINES[0]!), {
    confidenceBp: 9999,
    candidateRank: 2,
  })
  assert.equal(
    proposalBadgeForLine(PROPOSAL, { ...LINES[0]!, account_code: "601" }),
    null,
  )
  assert.equal(
    proposalBadgeForLine(PROPOSAL, { ...LINES[0]!, debit: "999" }),
    null,
  )
  assert.equal(proposalBadgeForLine(PROPOSAL, LINES[1]!), null)
  assert.equal(proposalBadgeForLine(null, LINES[0]!), null)
})

test("détail HITL réel : proposition et suggestion exposées, file vide distincte", async () => {
  setApiConfig("ohada_test", "https://ledger.invalid")
  const detail = {
    task: {
      id: "task-93",
      entry_id: "entry-93",
      document_id: "doc-93",
      status: "OPEN",
      created_at: "2026-12-14T00:00:00Z",
      resolved_by: null,
      resolved_at: null,
      resolution_note: null,
    },
    entry: {
      status: "PENDING_HITL",
      entry_date: "2026-12-13",
      description: "Facture fournisseur Test F-93",
      confidence_bp: 9999,
      tax_context: { source: "AI_PROPOSAL", country: "CI" },
    },
    extraction: { document_type: "PURCHASE_INVOICE" },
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
  }
  const seen: string[] = []
  const client = createApiClient(async (request) => {
    const path = new URL(request.url).pathname
    seen.push(`${request.method} ${path}`)
    if (path === "/hitl") return Response.json({ tasks: [], counts: { open: 0, blocked: 0, total: 0 } })
    if (path === "/hitl/task-93") return Response.json(detail)
    return new Response(JSON.stringify({ error: "not found" }), { status: 404 })
  })
  assert.deepEqual(await loadHitlTasks(undefined, client), {
    tasks: [],
    counts: { open: 0, blocked: 0, total: 0 },
  })
  const loaded = await loadHitlTask("task-93", undefined, client)
  assert.equal(loaded.entry_proposal?.total_ttc_xof, "1180")
  assert.equal(parseImputationSuggestion(loaded.imputation_suggestion).ok, true)
  assert.deepEqual(seen, ["GET /hitl", "GET /hitl/task-93"])
})
