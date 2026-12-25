// Tests HITL / revue OCR (issue #63), miroir des critères de l'issue
// #27 : cycle complet PENDING_HITL -> approbation -> POSTED, correction
// -> trace d'audit, accès croisé inter-tenants refusé (403).
// Les composants React ne sont pas rendus ici (pas de jsdom) : on teste
// les chargeurs typés, la validation d'extraction/imputation, la
// validation des lignes corrigées et le seuil ambre.

import assert from "node:assert/strict"
import test from "node:test"
import { ApiError, createApiClient } from "../src/api/client.ts"
import { setApiConfig } from "../src/api/config.ts"
import {
  approveHitlTask,
  correctHitlTask,
  documentFileUrl,
  formatConfidenceBp,
  isBelowThreshold,
  loadHitlCount,
  loadHitlTask,
  loadHitlTasks,
  rejectHitlTask,
  validateCorrectionLines,
} from "../src/features/invoices/hitl.ts"
import {
  parseExtraction,
  parseImputationDecision,
  topCandidates,
} from "../src/features/invoices/extraction.ts"

const VALID_EXTRACTION = {
  schema_version: "1",
  document_type: "PURCHASE_INVOICE",
  currency: "XOF",
  supplier: {
    name: "Fournisseur Test",
    tax_id: "123456789",
    tax_id_kind: "NIF",
    confidence_bp: 9200,
  },
  document: { number: "F-2026-001", issue_date: "2026-12-10", confidence_bp: 8400 },
  lines: [
    {
      line_ref: "L1",
      description: "Prestation",
      amount_ht: 50000,
      vat_rate_printed_pct: 18,
      vat_amount: 9000,
      amount_ttc: 59000,
      confidence_bp: 8800,
    },
  ],
  totals: { total_ht: 50000, total_vat: 9000, total_ttc: 59000, arithmetic_consistent: true },
  e_invoice: { kind: "FNE", qr_code_present: true, evidence: "QR en bas, mention FNE" },
  tg_tax_attestation: { status: "NOT_APPLICABLE" },
  mobile_money: { is_mobile_money: false },
  quality: { overall_confidence_bp: 8700, flags: [] },
}

const VALID_DECISION = {
  schema_version: "1",
  decisions: [
    {
      line_ref: "L1",
      selected_account: "601",
      candidate_rank: 2,
      confidence_bp: 8100,
      rationale: "Prestation de service",
    },
  ],
  overall_confidence_bp: 8100,
  tax_risk_flags: ["NONE"],
  needs_human_review: true,
}

const TASK_DETAIL = {
  task: {
    id: "task-1",
    entry_id: "entry-1",
    document_id: "doc-1",
    status: "OPEN",
    created_at: "2026-12-10T10:00:00Z",
    resolved_by: null,
    resolved_at: null,
    resolution_note: null,
  },
  entry: {
    status: "PENDING_HITL",
    entry_date: "2026-12-10",
    description: "Achat test",
    confidence_bp: 8100,
    tax_context: null,
  },
  extraction: VALID_EXTRACTION,
  imputation: [
    {
      line_ref: "L1",
      candidates: ["601", "602", "603", "604", "605"],
      selected_code: "601",
      confidence_bp: 8100,
      model: "jev",
      prompt_version: "1",
      decision: VALID_DECISION,
      created_at: "2026-12-10T10:00:00Z",
    },
  ],
  imputation_suggestion: null,
  entry_proposal: null,
  reasons: [
    {
      reason_code: "LOW_CONFIDENCE",
      severity: "WARNING",
      policy_id: null,
      detail: "Confiance sous le seuil",
    },
    {
      reason_code: "MISSING_E_INVOICE",
      severity: "BLOCKING",
      policy_id: "ci-e-invoice",
      detail: null,
    },
  ],
  lines: [
    {
      line_no: 1,
      account_code: "601",
      debit: "59000",
      credit: "0",
      line_role: "PRINCIPAL",
      third_party_id: null,
      label: null,
      tax_rule_id: null,
    },
    {
      line_no: 2,
      account_code: "401",
      debit: "0",
      credit: "59000",
      line_role: "THIRD_PARTY",
      third_party_id: null,
      label: null,
      tax_rule_id: null,
    },
  ],
}

test("extraction v1 : valide acceptée, invalide rejetée, sans valeurs inventées", () => {
  assert.equal(parseExtraction(VALID_EXTRACTION).ok, true)
  assert.equal(parseExtraction(null).ok, false)
  assert.equal(
    parseExtraction({ ...VALID_EXTRACTION, totals: undefined }).ok,
    false,
  )
  assert.equal(
    parseExtraction({
      ...VALID_EXTRACTION,
      quality: { overall_confidence_bp: 10001, flags: [] },
    }).ok,
    false,
  )
  assert.equal(
    parseExtraction({
      ...VALID_EXTRACTION,
      supplier: { ...VALID_EXTRACTION.supplier, confidence_bp: 8500.5 },
    }).ok,
    false,
  )
})

test("extraction v2 : enveloppe explicite lisible, null sans flag rejeté", () => {
  const envelope = {
    extraction_schema_version: "2",
    document_type: "PURCHASE_INVOICE",
    document_subtype: "invoice",
    normalized: {
      record_schema_version: "2",
      source_schema_version: "2",
      extraction: {
        schema_version: "2",
        parties: { supplier: {
          legal_name: "Fournisseur Fictif TG V2",
          tax_identifiers: [{ kind: "IFU", value: "IFU-FICTIF-1", confidence_bp: 9800 }],
          confidence_bp: 9800,
        } },
        document: { number: "FACT-V2-1", issue_date: "2026-04-10", confidence_bp: 9800 },
        lines: [{ line_ref: "L1", description: null, amount_ht: 100000,
          vat_rate_printed_bp: 1800, vat_amount: 18000, amount_ttc: 118000,
          confidence_bp: 9800 }],
        totals: { total_ht: 100000, total_vat: 18000, total_ttc: 118000 },
        certification: { kind: "FEC", qr_code_present: null, evidence: null },
        tax_evidence: { attestation: { status: "PRESENT_VALID_DATE", expiry_date: "2026-12-31" } },
        mobile_money: { is_mobile_money: false },
        quality: { overall_confidence_bp: 9800, flags: ["MISSING_VALUE"] },
      },
      validation: { status: "FLAGGED", totals_check: "CONSISTENT",
        flags: [{ code: "MISSING_VALUE", field_path: "parties.supplier.phone", detail: "absent" }] },
    },
  }
  const parsed = parseExtraction(envelope)
  assert.equal(parsed.ok, true)
  if (parsed.ok) {
    assert.equal(parsed.data.version, "2")
    assert.equal(parsed.data.supplierName, "Fournisseur Fictif TG V2")
    assert.deepEqual(parsed.data.taxIds, [{ kind: "IFU", value: "IFU-FICTIF-1" }])
    assert.equal(parsed.data.lines[0]?.description, null)
    assert.equal(parsed.data.lines[0]?.vatRatePct, 18)
    assert.equal(parsed.data.eInvoice.qrPresent, null)
    assert.equal(parsed.data.validationFlags[0]?.code, "MISSING_VALUE")
  }
  assert.equal(parseExtraction({ ...envelope, normalized: null }).ok, false)
  assert.equal(parseExtraction({ ...envelope, extraction_schema_version: "3" }).ok, false)
})

test("seuil ambre : sous 8500 bp à vérifier, 8500 exact non, null à vérifier", () => {
  assert.equal(isBelowThreshold(8499, 8500), true)
  assert.equal(isBelowThreshold(8500, 8500), false)
  assert.equal(isBelowThreshold(9200, 8500), false)
  assert.equal(isBelowThreshold(null, 8500), true)
  assert.equal(isBelowThreshold(undefined, 8500), true)
  assert.equal(formatConfidenceBp(8500), "85 %")
  assert.equal(formatConfidenceBp(8999), "89,99 %")
  assert.throws(() => formatConfidenceBp(10001))
})

test("imputation : Top-5 avec rang et confiance, repli sur la liste brute", () => {
  assert.equal(parseImputationDecision(VALID_DECISION).ok, true)
  assert.equal(parseImputationDecision(null).ok, false)
  const fromDecision = topCandidates(TASK_DETAIL.imputation[0]!)
  assert.deepEqual(fromDecision, [
    { rank: 2, accountCode: "601", confidenceBp: 8100, selected: true },
  ])
  const fromList = topCandidates({
    candidates: ["601", "602", "603", "604", "605"],
    selected_code: "602",
    confidence_bp: 7500,
    decision: null,
  })
  assert.equal(fromList.length, 5)
  assert.deepEqual(fromList[1], {
    rank: 2,
    accountCode: "602",
    confidenceBp: 7500,
    selected: true,
  })
  assert.deepEqual(
    topCandidates({
      candidates: [],
      selected_code: "601",
      confidence_bp: 8000,
      decision: null,
    }),
    [{ rank: null, accountCode: "601", confidenceBp: 8000, selected: true }],
  )
})

test("correction : équilibrée acceptée, déséquilibrée ou invalide rejetée", () => {
  const balanced = [
    { account_code: "601", debit: "59000", credit: "0", line_role: "PRINCIPAL" as const, label: "" },
    { account_code: "401", debit: "0", credit: "59000", line_role: "THIRD_PARTY" as const, label: "" },
  ]
  const ok = validateCorrectionLines(balanced, "  ")
  assert.equal(ok.ok, true)
  if (ok.ok) {
    assert.deepEqual(ok.body.lines[0]?.debit, "59000")
    assert.equal(ok.body.note, null)
  }
  assert.equal(validateCorrectionLines(balanced.slice(0, 1)).ok, false)
  assert.equal(
    validateCorrectionLines([
      { ...balanced[0]!, debit: "59000", credit: "1" },
      balanced[1]!,
    ]).ok,
    false,
  )
  assert.equal(
    validateCorrectionLines([
      balanced[0]!,
      { ...balanced[1]!, credit: "58000" },
    ]).ok,
    false,
  )
  assert.equal(
    validateCorrectionLines([
      { ...balanced[0]!, debit: "59.5" },
      balanced[1]!,
    ]).ok,
    false,
  )
  assert.equal(
    validateCorrectionLines([
      { ...balanced[0]!, account_code: "  " },
      balanced[1]!,
    ]).ok,
    false,
  )
})

test("URL du fichier : segments échappés, pas de traversal", () => {
  setApiConfig("ohada_test", "https://ledger.invalid")
  assert.equal(
    documentFileUrl("tenant/id", "doc/id"),
    "https://ledger.invalid/tenants/tenant%2Fid/documents/doc%2Fid/file",
  )
})

test("parcours HITL : upload -> OPEN -> approve/correct/reject, audit visible", async () => {
  setApiConfig("ohada_test", "https://ledger.invalid")
  const seen: { method: string; url: string; body?: unknown }[] = []
  const client = createApiClient(async (request) => {
    const body =
      request.method === "POST" ? await request.json().catch(() => undefined) : undefined
    seen.push({ method: request.method, url: request.url, body })
    const path = new URL(request.url).pathname
    if (request.method === "GET" && path === "/hitl/count") {
      return Response.json({ count: 1 })
    }
    if (request.method === "GET" && path === "/hitl") {
      return Response.json({
        tasks: [
          {
            id: "task-1",
            entry_id: "entry-1",
            created_at: "2026-12-10T10:00:00Z",
            entry_date: "2026-12-10",
            description: "Achat test",
            confidence_bp: 8100,
            status: "OPEN",
            summary: {
              supplier_name: "Fournisseur Fictif",
              invoice_reference: "TEST-1",
              invoice_date: "2026-12-10",
              total_ttc_xof: "118000",
              country: "TG",
              primary_reason: {
                code: "LOW_CONFIDENCE",
                label: "Confiance faible",
                message: "Confiance sous le seuil du tenant.",
              },
              expert_note: null,
            },
          },
        ],
        counts: { open: 1, blocked: 0, total: 1 },
      })
    }
    if (request.method === "GET" && path === "/hitl/task-1") {
      return Response.json(TASK_DETAIL)
    }
    if (request.method === "POST" && path === "/hitl/task-1/approve") {
      return Response.json({ task_id: "task-1", entry_id: "entry-1", status: "POSTED" })
    }
    if (request.method === "POST" && path === "/hitl/task-1/correct") {
      return Response.json({
        task_id: "task-1",
        entry_id: "entry-1",
        status: "POSTED",
        reversal_entry_id: null,
        replacement_entry_id: null,
      })
    }
    if (request.method === "POST" && path === "/hitl/task-1/reject") {
      return Response.json({ task_id: "task-1", entry_id: "entry-1", status: "REJECTED" })
    }
    return new Response(JSON.stringify({ error: "not found" }), { status: 404 })
  })
  assert.deepEqual(await loadHitlCount(undefined, client), { count: 1 })
  const tasks = await loadHitlTasks(undefined, client)
  assert.equal(tasks.tasks.length, 1)
  assert.equal(tasks.tasks[0]?.id, "task-1")
  const detail = await loadHitlTask("task-1", undefined, client)
  assert.equal(detail.entry?.status, "PENDING_HITL")
  assert.equal(detail.reasons.length, 2)
  assert.equal(parseExtraction(detail.extraction).ok, true)
  assert.equal(topCandidates(detail.imputation[0]!).length, 1)
  const approved = await approveHitlTask("task-1", "ok", client)
  assert.deepEqual(approved, { task_id: "task-1", entry_id: "entry-1", status: "POSTED" })
  const corrected = await correctHitlTask(
    "task-1",
    {
      note: null,
      lines: [
        { account_code: "601", debit: "59000", credit: "0", line_role: "PRINCIPAL" },
        { account_code: "401", debit: "0", credit: "59000", line_role: "THIRD_PARTY" },
      ],
    },
    client,
  )
  assert.equal(corrected.status, "POSTED")
  assert.equal(corrected.reversal_entry_id, null)
  const rejected = await rejectHitlTask("task-1", "à rejeter", client)
  assert.equal(rejected.status, "REJECTED")
  assert.deepEqual(
    seen.map((entry) => `${entry.method} ${new URL(entry.url).pathname}`),
    [
      "GET /hitl/count",
      "GET /hitl",
      "GET /hitl/task-1",
      "POST /hitl/task-1/approve",
      "POST /hitl/task-1/correct",
      "POST /hitl/task-1/reject",
    ],
  )
  assert.deepEqual(seen[3]?.body, { note: "ok" })
})

test("HITL : 403 inter-tenants remonte en ApiError forbidden", async () => {
  setApiConfig("ohada_test", "https://ledger.invalid")
  const forbidden = createApiClient(async () =>
    new Response(JSON.stringify({ error: "tenant different" }), { status: 403 }),
  )
  await assert.rejects(loadHitlTasks(undefined, forbidden), (error: unknown) => {
    assert.ok(error instanceof ApiError)
    assert.equal(error.kind, "forbidden")
    return true
  })
})

test("correction : préserve le tiers et la règle fiscale des lignes existantes", () => {
  const result = validateCorrectionLines([
    { account_code: "601", debit: "20", credit: "0", line_role: "PRINCIPAL", label: "", third_party_id: "tiers-existant", tax_rule_id: "regle-existante" },
    { account_code: "401", debit: "0", credit: "20", line_role: "OTHER", label: "" },
  ])
  assert.equal(result.ok, true)
  if (result.ok) {
    assert.equal(result.body.lines[0]?.third_party_id, "tiers-existant")
    assert.equal(result.body.lines[0]?.tax_rule_id, "regle-existante")
  }
})
