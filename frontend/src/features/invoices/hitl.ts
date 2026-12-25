// File HITL (issue #63) : chargeurs typés des endpoints HITL (PR #33),
// helpers de confiance et validation des lignes corrigées.
//
// Les chemins réels sont ceux de specs/openapi.json (tenant porté par le
// jeton, pas dans le chemin) : GET /hitl, GET /hitl/count, GET
// /hitl/{task_id}, POST /hitl/{task_id}/approve|correct|reject.
// FRONTEND.md §7.4 listait des chemins /tenants/{id}/hitl/... : la spec
// OpenAPI fait foi, pas le tableau de la spec.
// Le frontend ne décide jamais : il affiche la décision du backend et
// les raisons reçues. Aucune coordonnée bbox ici ni ailleurs (#42 : le
// schéma d'extraction v1 n'en porte aucune).

import { api, callApi, type ApiClient } from "../../api/client.ts"
import { getBaseUrl } from "../../api/config.ts"
import type { components } from "../../api/schema.d.ts"
import { formatXof, parseXof, serializeXof } from "../../lib/money.ts"
import { XofSchema } from "../../api/schemas.ts"

export type TaskSummary = components["schemas"]["TaskSummary"]
export type TaskCounts = components["schemas"]["TaskCounts"]
export type TaskPrimaryReason = components["schemas"]["TaskPrimaryReason"]
export type HitlQueueStatus = TaskSummary["status"]
export type TaskDetail = components["schemas"]["TaskDetail"]
export type TaskInfo = components["schemas"]["TaskInfo"]
export type JournalLineView = components["schemas"]["JournalLineView"]
export type CorrectionRequest = components["schemas"]["CorrectionRequest"]
export type CorrectionLineInput = components["schemas"]["CorrectionLineInput"]
export type CorrectionResponse = components["schemas"]["CorrectionResponse"]
export type ResolutionResponse = components["schemas"]["ResolutionResponse"]
export type ReplayResponse = components["schemas"]["ReplayResponse"]
export type SourceCorrectionRequest =
  components["schemas"]["SourceCorrectionRequest"]
export type SourceCorrectionResponse =
  components["schemas"]["SourceCorrectionResponse"]
export type AuditEntry = components["schemas"]["AuditEntry"]
export type TaskAuditResponse = components["schemas"]["TaskAuditResponse"]
export type EntryProposal = components["schemas"]["EntryProposal"]

/** Seuil de confiance du tenant par défaut (FRONTEND.md 5.C : 8500 bp). */
export const DEFAULT_CONFIDENCE_THRESHOLD_BP = 8500

export const hitlCountKey = ["hitl", "count"] as const
export const hitlTasksKey = ["hitl", "tasks"] as const
export const hitlTaskKey = (taskId: string) =>
  ["hitl", "tasks", taskId] as const
export const hitlTaskAuditKey = (taskId: string) =>
  ["hitl", "tasks", taskId, "audit"] as const

/** GET /hitl/count : point de comptage pour le polling de la file. */
export function loadHitlCount(
  signal?: AbortSignal,
  client: ApiClient = api(),
) {
  return callApi(client.GET("/hitl/count", { signal }))
}

export type HitlQueueOptions = {
  /** Filtre serveur (#153), appliqué avant pagination. */
  status?: HitlQueueStatus
  limit?: number
  offset?: number
}

/**
 * GET /hitl : file du tenant (paginée, 50 par défaut), résumé par
 * ligne et compteurs sur toute la file (#153). Tri serveur : à
 * valider avant bloqués, plus anciens d'abord dans chaque groupe.
 */
export function loadHitlTasks(
  signal?: AbortSignal,
  client: ApiClient = api(),
  options: HitlQueueOptions = {},
) {
  const query: { status?: HitlQueueStatus; limit?: number; offset?: number } = {}
  if (options.status !== undefined) query.status = options.status
  if (options.limit !== undefined) query.limit = options.limit
  if (options.offset !== undefined) query.offset = options.offset
  return callApi(
    client.GET("/hitl", {
      params: Object.keys(query).length > 0 ? { query } : undefined,
      signal,
    }),
  )
}

/**
 * TTC XOF entier de la file (#153) : groupes de milliers séparés
 * par des espaces insécables, sans suffixe (l'en-tête porte
 * « TTC · XOF »). Jamais appelé sur une donnée absente.
 */
export function formatQueueXof(totalTtcXof: string): string {
  return formatXof(totalTtcXof).replace(/ XOF$/, "").replace(/ /g, "\u00a0")
}

/** Date de facture `YYYY-MM-DD` -> « 24 déc. 2026 » (UTC, sans décalage). */
export function formatInvoiceDate(invoiceDate: string): string {
  const parsed = new Date(`${invoiceDate}T00:00:00Z`)
  if (Number.isNaN(parsed.getTime())) return invoiceDate
  return new Intl.DateTimeFormat("fr-FR", {
    day: "numeric",
    month: "short",
    year: "numeric",
    timeZone: "UTC",
  }).format(parsed)
}

/** Nom lisible du pays du tenant pour le marqueur de file (#153). */
export function countryLabel(countryCode: TaskSummary["country_code"]): string {
  return { CI: "Côte d’Ivoire", TG: "Togo", SN: "Sénégal" }[countryCode]
}

/** GET /hitl/{task_id} : tâche + écriture + extraction + imputation. */
export function loadHitlTask(
  taskId: string,
  signal?: AbortSignal,
  client: ApiClient = api(),
) {
  return callApi(
    client.GET("/hitl/{task_id}", { params: { path: { task_id: taskId } }, signal }),
  )
}

/**
 * GET /hitl/{task_id}/audit (issue #73) : entrees audit_log enregistrees
 * pour la tache (approbation, correction, rejet, correction d'ecriture
 * deja postee). Vide avant resolution ; 404 si la tache n'appartient pas
 * au tenant du jeton.
 */
export function loadHitlTaskAudit(
  taskId: string,
  signal?: AbortSignal,
  client: ApiClient = api(),
) {
  return callApi(
    client.GET("/hitl/{task_id}/audit", {
      params: { path: { task_id: taskId } },
      signal,
    }),
  )
}

/** POST /hitl/{task_id}/approve : l'écriture passe à POSTED. */
export function approveHitlTask(
  taskId: string,
  note?: string,
  client: ApiClient = api(),
) {
  return callApi(
    client.POST("/hitl/{task_id}/approve", {
      params: { path: { task_id: taskId } },
      body: { note: note ?? null },
    }),
  )
}

/** POST /hitl/{task_id}/reject : l'écriture passe à REJECTED. */
export function rejectHitlTask(
  taskId: string,
  note?: string,
  client: ApiClient = api(),
) {
  return callApi(
    client.POST("/hitl/{task_id}/reject", {
      params: { path: { task_id: taskId } },
      body: { note: note ?? null },
    }),
  )
}

/**
 * POST /hitl/{task_id}/replay (#105) : rejeu explicite d'un dossier
 * BLOCKED après correction à la source. Cause levée : proposition
 * liée PENDING_HITL unique (created=true une seule fois) ; rejeu
 * répété : statut réel de l'écriture liée, created=false ; cause
 * présente : statut réel du dossier (BLOCKED ou REJECTED).
 */
export function replayHitlTask(taskId: string, client: ApiClient = api()) {
  return callApi(
    client.POST("/hitl/{task_id}/replay", {
      params: { path: { task_id: taskId } },
    }),
  )
}

/**
 * POST /hitl/{task_id}/correct-source (#105) : correction autorisée
 * à la source — compte d'une ligne dans la suggestion persistée,
 * sans toucher au brut OCR ni créer d'écriture. Le rejeu explicite
 * réévalue ensuite.
 */
export function correctBlockedSource(
  taskId: string,
  body: SourceCorrectionRequest,
  client: ApiClient = api(),
) {
  return callApi(
    client.POST("/hitl/{task_id}/correct-source", {
      params: { path: { task_id: taskId } },
      body,
    }),
  )
}

/** POST /hitl/{task_id}/correct : lignes corrigées puis écriture POSTED. */
export function correctHitlTask(
  taskId: string,
  body: CorrectionRequest,
  client: ApiClient = api(),
) {
  return callApi(
    client.POST("/hitl/{task_id}/correct", {
      params: { path: { task_id: taskId } },
      body,
    }),
  )
}

/**
 * URL same-origin du fichier d'un document (GET
 * /tenants/{tenant_id}/documents/{doc_id}/file, proxy STORAGE_DIR, pas
 * d'URL présignée). Segments échappés : un tenant ou un doc_id contenant
 * "/" ne sort jamais de son préfixe.
 */
export function documentFileUrl(tenantId: string, docId: string): string {
  return `${getBaseUrl()}/tenants/${encodeURIComponent(tenantId)}/documents/${encodeURIComponent(docId)}/file`
}

/** Confiance bp -> "85 %" (format fr-FR, comme les scores de règles). */
export function formatConfidenceBp(confidenceBp: number): string {
  if (!Number.isInteger(confidenceBp) || confidenceBp < 0 || confidenceBp > 10000) {
    throw new Error("La confiance doit être un entier entre 0 et 10000 bp")
  }
  return `${new Intl.NumberFormat("fr-FR", { maximumFractionDigits: 2 }).format(confidenceBp / 100)} %`
}

/**
 * Un champ est "à vérifier" (ambre, FRONTEND.md 5.C) quand sa confiance
 * est sous le seuil du tenant. Une confiance absente (null) est aussi à
 * vérifier : on ne suppose pas qu'un champ non noté est sûr.
 */
export function isBelowThreshold(
  confidenceBp: number | null | undefined,
  thresholdBp: number,
): boolean {
  if (confidenceBp === null || confidenceBp === undefined) return true
  return confidenceBp < thresholdBp
}

export type CorrectionLineForm = {
  account_code: string
  debit: string
  credit: string
  line_role: CorrectionLineInput["line_role"]
  label: string
  third_party_id?: CorrectionLineInput["third_party_id"]
  tax_rule_id?: CorrectionLineInput["tax_rule_id"]
}

export type CorrectionValidation =
  | { ok: true; body: CorrectionRequest }
  | { ok: false; errors: string[] }

/**
 * Validation client miroir de la règle backend (CorrectionRequest) :
 * au moins 2 lignes, comptes renseignés, montants XOF entiers (string,
 * Decimal échelle 0), un seul côté non nul par ligne, total débit =
 * total crédit. Le serveur reste l'autorité ; ses erreurs sont affichées
 * telles quelles.
 */
export function validateCorrectionLines(
  lines: CorrectionLineForm[],
  note?: string,
): CorrectionValidation {
  const errors: string[] = []
  if (lines.length < 2) {
    errors.push("Au moins deux lignes sont requises.")
  }
  const bodyLines: CorrectionLineInput[] = []
  let totalDebit = parseXof("0")
  let totalCredit = parseXof("0")
  lines.forEach((line, index) => {
    const label = `Ligne ${index + 1}`
    if (line.account_code.trim() === "") {
      errors.push(`${label} : compte manquant.`)
      return
    }
    let debit = parseXof("0")
    let credit = parseXof("0")
    try {
      debit = XofSchema.parse(line.debit.trim())
    } catch {
      errors.push(`${label} : débit XOF entier attendu.`)
    }
    try {
      credit = XofSchema.parse(line.credit.trim())
    } catch {
      errors.push(`${label} : crédit XOF entier attendu.`)
    }
    if (debit.isNegative() || credit.isNegative()) {
      errors.push(`${label} : montant négatif interdit.`)
    }
    if (!debit.isZero() && !credit.isZero()) {
      errors.push(`${label} : un seul côté non nul par ligne.`)
    }
    if (debit.isZero() && credit.isZero()) {
      errors.push(`${label} : débit ou crédit requis.`)
    }
    totalDebit = totalDebit.plus(debit)
    totalCredit = totalCredit.plus(credit)
    bodyLines.push({
      account_code: line.account_code.trim(),
      debit: serializeXof(debit),
      credit: serializeXof(credit),
      line_role: line.line_role,
      third_party_id: line.third_party_id ?? null,
      tax_rule_id: line.tax_rule_id ?? null,
      label: line.label.trim() === "" ? null : line.label.trim(),
    })
  })
  if (lines.length >= 2 && !totalDebit.equals(totalCredit)) {
    errors.push(
      `Écriture déséquilibrée : débit ${totalDebit.toFixed(0)} ≠ crédit ${totalCredit.toFixed(0)} XOF.`,
    )
  }
  if (totalDebit.gt("9223372036854775807") || totalCredit.gt("9223372036854775807")) {
    errors.push("Total des lignes hors limites XOF.")
  }
  if (errors.length > 0) return { ok: false, errors }
  return {
    ok: true,
    body: { note: note?.trim() ? note.trim() : null, lines: bodyLines },
  }
}

export type JournalLinesSummary = {
  totalDebit: string
  totalCredit: string
  balanced: boolean
}

/** Totaux exacts (Decimal, jamais float) des lignes affichées. */
export function summarizeJournalLines(
  lines: Pick<JournalLineView, "debit" | "credit">[],
): JournalLinesSummary {
  let totalDebit = parseXof("0")
  let totalCredit = parseXof("0")
  for (const line of lines) {
    totalDebit = totalDebit.plus(parseXof(line.debit))
    totalCredit = totalCredit.plus(parseXof(line.credit))
  }
  return {
    totalDebit: serializeXof(totalDebit),
    totalCredit: serializeXof(totalCredit),
    balanced: totalDebit.equals(totalCredit),
  }
}

export type CorrectionLinesSummary = JournalLinesSummary & {
  /** Faux dès qu'un montant saisi n'est pas un XOF entier >= 0. */
  amountsValid: boolean
}

/**
 * Totaux en direct du formulaire de correction : le bouton de soumission
 * reste bloqué tant que les lignes ne sont pas équilibrées. Les montants
 * invalides comptent pour 0 dans l'affichage et marquent amountsValid
 * faux ; validateCorrectionLines reste l'autorité des messages d'erreur.
 */
export function summarizeCorrectionLines(
  lines: CorrectionLineForm[],
): CorrectionLinesSummary {
  let totalDebit = parseXof("0")
  let totalCredit = parseXof("0")
  let amountsValid = true
  for (const line of lines) {
    for (const [value, side] of [
      [line.debit, "debit"],
      [line.credit, "credit"],
    ] as const) {
      try {
        const amount = XofSchema.parse(value.trim())
        if (amount.isNegative()) amountsValid = false
        else if (side === "debit") totalDebit = totalDebit.plus(amount)
        else totalCredit = totalCredit.plus(amount)
      } catch {
        amountsValid = false
      }
    }
  }
  return {
    totalDebit: serializeXof(totalDebit),
    totalCredit: serializeXof(totalCredit),
    balanced: amountsValid && totalDebit.equals(totalCredit) && !totalDebit.isZero(),
    amountsValid,
  }
}

/**
 * Badge IA d'une ligne d'écriture, seulement si elle est encore exactement
 * la ligne proposée (même numéro, compte, rôle et montant) : après une
 * correction, une ligne modifiée ne doit pas hériter de la confiance du
 * compte suggéré d'origine.
 */
export function proposalBadgeForLine(
  proposal: EntryProposal | null | undefined,
  line: JournalLineView,
): { confidenceBp: number; candidateRank: number | null } | null {
  if (!proposal || proposal.status !== "PROPOSED") return null
  const proposed = proposal.lines.find(
    (candidate) => candidate.line_no === line.line_no,
  )
  if (
    !proposed ||
    proposed.account_code !== line.account_code ||
    proposed.role !== line.line_role ||
    proposed.confidence_bp === null ||
    proposed.confidence_bp === undefined
  ) {
    return null
  }
  const amount = proposed.side === "DEBIT" ? line.debit : line.credit
  const other = proposed.side === "DEBIT" ? line.credit : line.debit
  if (amount !== proposed.amount_xof || other !== "0") return null
  return {
    confidenceBp: proposed.confidence_bp,
    candidateRank: proposed.candidate_rank ?? null,
  }
}
