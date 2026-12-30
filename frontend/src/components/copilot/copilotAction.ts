// Contrat d'action Copilot (#222) : types locaux alignés sur la
// réponse backend `answer.action_proposal` / `answer.action_refusal`
// (schema.d.ts pas encore régénéré dans ce clone, OpenAPI modifié
// côté parent), lecture défensive et invalidation des caches après
// résolution. La carte (CopilotActionCard.tsx) ré-exporte ces types.

import type { QueryClient } from "@tanstack/react-query"

import { hitlCountKey, hitlTasksKey } from "@/features/invoices/hitl.ts"

export type CopilotActionKind =
  | "approve_hitl_task"
  | "correct_hitl_task"
  | "reject_hitl_task"

export type CopilotActionBlocker = {
  code: string
  message_fr: string
}

export type CopilotActionLine = {
  line_no: number
  account_code: string
  /** Montant XOF entier, chaîne (jamais un float). */
  debit: string
  /** Montant XOF entier, chaîne (jamais un float). */
  credit: string
  label: string | null
  third_party_id: string | null
  line_role: string
  tax_rule_id: string | null
}

export type CopilotActionReason = {
  reason_code: string
  severity: string
  policy_id: string | null
}

export type CopilotActionProposal = {
  task_id: string
  action: CopilotActionKind
  /** Justification du modèle : une suggestion, pas une décision. */
  rationale: string
  eligible: boolean
  executable: boolean
  ineligibility: CopilotActionBlocker | null
  execution_blocker: CopilotActionBlocker | null
  task: {
    status: string
    entry_id: string | null
    description: string
    entry_date: string | null
    document_id: string | null
  }
  third_party: { id: string; name: string } | null
  lines: CopilotActionLine[]
  reasons: CopilotActionReason[]
  policy_ids: string[]
  thresholds: {
    amount_threshold_xof: string
    confidence_threshold_bp: number
  }
}

export type CopilotActionRefusal = {
  code: string
  message_fr: string
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === "object" && !Array.isArray(value)
}

function isBlocker(value: unknown): value is CopilotActionBlocker | null {
  return (
    value === null ||
    (isRecord(value) &&
      typeof value.code === "string" &&
      typeof value.message_fr === "string")
  )
}

/**
 * Lecture défensive de `answer.action_proposal` /
 * `answer.action_refusal` tant que schema.d.ts ne les porte pas :
 * un backend #221 (champs absents) ou une forme inattendue donne
 * null/null, jamais un crash du tiroir ni une carte inventée.
 */
export function extractCopilotAction(answer: unknown): {
  proposal: CopilotActionProposal | null
  refusal: CopilotActionRefusal | null
} {
  if (!isRecord(answer)) return { proposal: null, refusal: null }
  const rawRefusal = answer.action_refusal
  const refusal: CopilotActionRefusal | null =
    isRecord(rawRefusal) &&
    typeof rawRefusal.code === "string" &&
    typeof rawRefusal.message_fr === "string"
      ? { code: rawRefusal.code, message_fr: rawRefusal.message_fr }
      : null
  const raw = answer.action_proposal
  if (
    !isRecord(raw) ||
    typeof raw.task_id !== "string" ||
    raw.task_id === "" ||
    (raw.action !== "approve_hitl_task" &&
      raw.action !== "correct_hitl_task" &&
      raw.action !== "reject_hitl_task") ||
    typeof raw.rationale !== "string" ||
    typeof raw.eligible !== "boolean" ||
    typeof raw.executable !== "boolean" ||
    !isBlocker(raw.ineligibility ?? null) ||
    !isBlocker(raw.execution_blocker ?? null) ||
    !isRecord(raw.task) ||
    typeof raw.task.status !== "string" ||
    typeof raw.task.description !== "string" ||
    !Array.isArray(raw.lines) ||
    !Array.isArray(raw.reasons) ||
    !Array.isArray(raw.policy_ids) ||
    !isRecord(raw.thresholds) ||
    typeof raw.thresholds.amount_threshold_xof !== "string" ||
    typeof raw.thresholds.confidence_threshold_bp !== "number"
  ) {
    return { proposal: null, refusal }
  }
  return { proposal: raw as unknown as CopilotActionProposal, refusal }
}

/**
 * Invalidation après résolution réussie uniquement : file HITL et
 * compteur, grand livre, états/balance/TVA (préfixe réel
 * ["reports", <état>, tenantId, …]), déclaration/registre TVA,
 * lettrage, retenues, tableau de bord/réconciliation du tenant.
 * Préfixes tenant-scopés quand le tenant est connu.
 */
export async function invalidateCopilotActionQueries(
  queryClient: QueryClient,
  tenantId: string | null,
): Promise<void> {
  const scoped = (prefix: string): unknown[] =>
    tenantId === null ? [prefix] : [prefix, tenantId]
  const prefixes: unknown[][] = [
    [...hitlTasksKey],
    [...hitlCountKey],
    scoped("ledger"),
    scoped("vat-declaration"),
    scoped("vat-register"),
    scoped("lettrage"),
    scoped("withholdings"),
    scoped("withholding-attestation"),
    scoped("third-parties"),
    scoped("tenant"),
    scoped("fiscal-years"),
    scoped("periods"),
  ]
  await Promise.all([
    ...prefixes.map((queryKey) =>
      queryClient.invalidateQueries({ queryKey }),
    ),
    // États : ["reports", "trial-balance"|"vat"|"aged-balance"|
    // "balance-sheet"|"income-statement"|"cash-flow"|
    // "notes-annexes", tenantId, …]
    queryClient.invalidateQueries({
      predicate: (query) =>
        query.queryKey[0] === "reports" &&
        (tenantId === null || query.queryKey[2] === tenantId),
    }),
  ])
}
