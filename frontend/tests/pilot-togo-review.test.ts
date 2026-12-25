// Rejeu de la revue dans l'interface avec le dossier fictif pilote
// Togo (#114, PR #124) : on exerce les chargeurs et actions réels de
// l'écran de validation facture (features/invoices/hitl.ts, ceux que
// HitlDetail consomme) contre un backend fictif à état. Les composants
// React ne sont pas rendus (pas de jsdom dans le frontend) : le niveau
// prouvé est le parcours interface chargeurs/actions + données écran,
// pas le rendu visuel. Preuve jointe :
// fixtures/pilot-togo/evidence-human-validation.md.
//
// Ordre prouvé : file HITL -> détail PENDING_HITL (zéro POSTED,
// confiance 9999, motif HUMAN_VALIDATION_REQUIRED) -> action humaine
// d'approbation -> POSTED -> audit SEND_TO_HITL puis APPROVE.

import assert from "node:assert/strict"
import test from "node:test"
import { createApiClient } from "../src/api/client.ts"
import { setApiConfig } from "../src/api/config.ts"
import { parseImputationSuggestion } from "../src/features/invoices/extraction.ts"
import {
  approveHitlTask,
  loadHitlTask,
  loadHitlTaskAudit,
  loadHitlTasks,
  proposalBadgeForLine,
  summarizeJournalLines,
} from "../src/features/invoices/hitl.ts"

const TASK_ID = "task-pilot-togo-114"
const ENTRY_ID = "entry-pilot-togo-114"

// Dossier fictif : facture fournisseur togolaise FACT-FICTIVE-TG-114-001
// (fixtures/pilot-togo/), HT 100 000, TVA 18 % 18 000, TTC 118 000 XOF,
// pack tg-2026-v1 1.0.0, confiance 9999.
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
      candidates: [
        { code: "604", label: "Achats stockés", score_bp: 9999 },
      ],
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

test("pilote Togo : revue interface, validation humaine avant POSTED", async () => {
  setApiConfig("ohada_test", "https://ledger.invalid")
  // Backend fictif à état : l'écriture ne passe POSTED qu'après
  // l'action d'approbation, comme le moteur 100 % HITL.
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
  const client = createApiClient(async (request) => {
    const path = new URL(request.url).pathname
    seen.push(`${request.method} ${path}`)
    if (path === "/hitl") {
      return Response.json({
        tasks:
          entryStatus === "PENDING_HITL"
            ? [
                {
                  id: TASK_ID,
                  entry_id: ENTRY_ID,
                  document_id: "doc-pilot-togo-114",
                  status: "OPEN",
                  created_at: "2026-01-05T10:00:00Z",
                  resolved_by: null,
                  resolved_at: null,
                  resolution_note: null,
                  summary: {
                    supplier_name: "Fournisseur Pilote Fictif",
                    invoice_reference: "PILOTE-114",
                    invoice_date: "2026-01-05",
                    total_ttc_xof: "118000",
                    country: "TG",
                    primary_reason: {
                      code: "HUMAN_VALIDATION_REQUIRED",
                      label: "Validation humaine requise",
                      message: "Proposition IA à valider par un humain.",
                    },
                    expert_note: null,
                  },
                },
              ]
            : [],
        counts:
          entryStatus === "PENDING_HITL"
            ? { open: 1, blocked: 0, total: 1 }
            : { open: 0, blocked: 0, total: 0 },
      })
    }
    if (path === `/hitl/${TASK_ID}`) {
      return Response.json({
        task: {
          id: TASK_ID,
          entry_id: ENTRY_ID,
          document_id: "doc-pilot-togo-114",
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
  })

  // 1. File de revue : la tâche du dossier fictif est ouverte.
  const queue = await loadHitlTasks(undefined, client)
  assert.equal(queue.tasks.length, 1)
  assert.equal(queue.tasks[0]?.id, TASK_ID)

  // 2. Détail écran avant décision : PENDING_HITL malgré confiance
  //    9999, zéro POSTED, proposition équilibrée aux montants fictifs.
  const detail = await loadHitlTask(TASK_ID, undefined, client)
  assert.equal(detail.entry?.status, "PENDING_HITL")
  assert.equal(detail.entry?.confidence_bp, 9999)
  assert.equal(detail.reasons[0]?.reason_code, "HUMAN_VALIDATION_REQUIRED")
  assert.equal(detail.entry_proposal?.total_ht_xof, "100000")
  assert.equal(detail.entry_proposal?.total_vat_xof, "18000")
  assert.equal(detail.entry_proposal?.total_ttc_xof, "118000")
  assert.deepEqual(summarizeJournalLines(detail.lines), {
    totalDebit: "118000",
    totalCredit: "118000",
    balanced: true,
  })
  assert.deepEqual(proposalBadgeForLine(detail.entry_proposal, detail.lines[0]!), {
    confidenceBp: 9999,
    candidateRank: 1,
  })
  assert.equal(parseImputationSuggestion(detail.imputation_suggestion).ok, true)

  // 3. Action humaine d'approbation depuis l'interface : seulement
  //    maintenant l'écriture devient POSTED.
  const approved = await approveHitlTask(
    TASK_ID,
    "Scénario pilote Togo fictif validé",
    client,
  )
  assert.equal(approved.status, "POSTED")
  assert.equal(approved.entry_id, ENTRY_ID)

  // 4. Audit relu par l'écran : SEND_TO_HITL puis APPROVE, dans
  //    l'ordre, la validation humaine précède la comptabilisation.
  const audit = await loadHitlTaskAudit(TASK_ID, undefined, client)
  assert.deepEqual(
    audit.entries.map((entry) => entry.action),
    ["SEND_TO_HITL", "APPROVE"],
  )
  assert.ok(audit.entries[0]!.at < audit.entries[1]!.at)

  // 5. Parcours interface exact, aucune comptabilisation avant
  //    l'approbation.
  assert.deepEqual(seen, [
    "GET /hitl",
    `GET /hitl/${TASK_ID}`,
    `POST /hitl/${TASK_ID}/approve`,
    `GET /hitl/${TASK_ID}/audit`,
  ])
})
