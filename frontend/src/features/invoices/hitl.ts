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

/**
 * Contrat file de revue (#153) : GET /hitl enrichit chaque tâche d'un
 * résumé d'identité et renvoie les compteurs globaux ; le filtre
 * `status` vaut OPEN ou BLOCKED. Le backend trie OPEN puis BLOCKED,
 * les plus anciens d'abord dans chaque groupe — la file préserve cet
 * ordre, elle ne retrie jamais. Types générés depuis OpenAPI.
 */
export type HitlQueueStatus = "OPEN" | "BLOCKED"

export type HitlQueueReason = components["schemas"]["HitlQueueReason"]
export type HitlQueueSummary = components["schemas"]["HitlTaskQueueSummary"]
export type HitlQueueTask = TaskSummary
export type HitlQueueCounts = components["schemas"]["HitlQueueCounts"]

export type HitlQueueResponse = {
  tasks: HitlQueueTask[]
  counts: HitlQueueCounts
}

const EMPTY_SUMMARY: HitlQueueSummary = {
  supplier_name: null,
  invoice_reference: null,
  invoice_date: null,
  total_ttc_xof: null,
  country: "",
  primary_reason: null,
  expert_note: null,
}

function asRecord(value: unknown): Record<string, unknown> {
  return value !== null && typeof value === "object"
    ? (value as Record<string, unknown>)
    : {}
}

function asNullableString(value: unknown): string | null {
  return typeof value === "string" && value.trim() !== "" ? value : null
}

function normalizeQueueReason(value: unknown): HitlQueueReason | null {
  const reason = asRecord(value)
  const code = asNullableString(reason.code)
  const label = asNullableString(reason.label)
  const message = asNullableString(reason.message)
  if (code === null && label === null && message === null) return null
  return { code: code ?? "", label: label ?? code ?? "", message: message ?? "" }
}

function normalizeQueueSummary(value: unknown): HitlQueueSummary {
  const summary = asRecord(value)
  return {
    supplier_name: asNullableString(summary.supplier_name),
    invoice_reference: asNullableString(summary.invoice_reference),
    invoice_date: asNullableString(summary.invoice_date),
    // Chaîne XOF entière uniquement : tout le reste vaut « absent »,
    // jamais un 0 inventé.
    total_ttc_xof:
      typeof summary.total_ttc_xof === "string" &&
      /^-?[0-9]+$/.test(summary.total_ttc_xof)
        ? summary.total_ttc_xof
        : null,
    country: asNullableString(summary.country) ?? "",
    primary_reason: normalizeQueueReason(summary.primary_reason),
    expert_note: normalizeQueueReason(summary.expert_note),
  }
}

/**
 * Normalise la réponse GET /hitl du contrat #153. Défensif pendant
 * l'intégration : résumé ou compteurs absents (ancien backend)
 * deviennent des absences explicites / des compteurs dérivés des
 * tâches reçues, jamais des valeurs inventées.
 */
export function normalizeHitlQueue(value: unknown): HitlQueueResponse {
  const body = asRecord(value)
  const rawTasks = Array.isArray(body.tasks) ? body.tasks : []
  const tasks = rawTasks.map((raw) => {
    const task = asRecord(raw)
    return {
      ...(task as unknown as TaskSummary),
      summary:
        task.summary === undefined
          ? { ...EMPTY_SUMMARY }
          : normalizeQueueSummary(task.summary),
    }
  })
  const rawCounts = asRecord(body.counts)
  const count = (candidate: unknown, fallback: number) =>
    typeof candidate === "number" && Number.isFinite(candidate) && candidate >= 0
      ? Math.trunc(candidate)
      : fallback
  const open = count(
    rawCounts.open,
    tasks.filter((task) => task.status === "OPEN").length,
  )
  const blocked = count(
    rawCounts.blocked,
    tasks.filter((task) => task.status === "BLOCKED").length,
  )
  return {
    tasks,
    counts: { open, blocked, total: count(rawCounts.total, open + blocked) },
  }
}

/** Groupes de l'onglet Tous, ordre backend préservé (anciens d'abord). */
export function groupQueueTasks(tasks: HitlQueueTask[]): {
  open: HitlQueueTask[]
  blocked: HitlQueueTask[]
} {
  return {
    open: tasks.filter((task) => task.status === "OPEN"),
    blocked: tasks.filter((task) => task.status === "BLOCKED"),
  }
}

/**
 * Libellé TTC de la file : montant XOF groupé en espaces insécables,
 * « Non validé » pour un bloqué sans TTC, « Non disponible » sinon.
 * Un montant absent ne s'affiche jamais 0.
 */
export function queueTtcLabel(task: HitlQueueTask): string {
  const total = task.summary.total_ttc_xof
  if (total === null) {
    return task.status === "BLOCKED" ? "Non validé" : "Non disponible"
  }
  return formatXof(total).replace(/ /g, "\u00a0")
}

export type QueueReasonTone = "red" | "green" | "neutral"

/**
 * Teinte d'un motif de file : vert réservé à la note experte non
 * bloquante (kind expert), qualité et blocage en rouge — un refus
 * AIRSI_NOT_VALIDATED n'est jamais vert — le reste neutre, une
 * validation humaine requise n'est pas une alerte.
 */
export function queueReasonTone(
  reason: HitlQueueReason,
  status: HitlQueueStatus,
  kind: "primary" | "expert",
): QueueReasonTone {
  if (kind === "expert") return "green"
  if (reason.code.startsWith("QUALITY")) return "red"
  return status === "BLOCKED" ? "red" : "neutral"
}

/**
 * Motifs à afficher pour un dossier : la note experte est unique —
 * si le motif principal la répète (même code ou même message), il
 * est masqué pour ne jamais montrer deux fois la même note (#153,
 * repris par le tableau de bord #155).
 */
export function visibleQueueReasons(task: HitlQueueTask): {
  primary: HitlQueueReason | null
  expert: HitlQueueReason | null
} {
  const expert = task.summary.expert_note
  const primary = task.summary.primary_reason
  const duplicated =
    primary !== null &&
    expert !== null &&
    (primary.code === expert.code ||
      (primary.message !== "" && primary.message === expert.message))
  return { primary: duplicated ? null : primary, expert }
}

/** Date de facture YYYY-MM-DD -> « 24 déc. 2026 » ; absent/illisible -> null. */
export function formatInvoiceDate(value: string | null): string | null {
  if (value === null) return null
  const match = /^(\d{4})-(\d{2})-(\d{2})$/.exec(value)
  if (!match) return null
  const date = new Date(Date.UTC(+match[1]!, +match[2]! - 1, +match[3]!))
  if (Number.isNaN(date.getTime())) return null
  return new Intl.DateTimeFormat("fr-FR", {
    day: "numeric",
    month: "short",
    year: "numeric",
    timeZone: "UTC",
  }).format(date)
}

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

/**
 * GET /hitl (#153) : file de revue du tenant — tâches OPEN puis
 * BLOCKED, anciens d'abord, résumé d'identité et compteurs globaux.
 * `status` restreint à un groupe (onglets À valider / Bloqués) ; les
 * compteurs restent globaux. Pagination serveur explicite
 * (limit/offset, filtre avant pagination côté backend) : au-delà de
 * 50 dossiers, la page suivante les rend visibles dans chaque onglet.
 */
export const HITL_QUEUE_PAGE_SIZE = 50

export async function loadHitlTasks(
  signal?: AbortSignal,
  client: ApiClient = api(),
  status?: HitlQueueStatus,
  page = 0,
): Promise<HitlQueueResponse> {
  const data = await callApi(
    client.GET("/hitl", {
      signal,
      params: {
        query: {
          ...(status === undefined ? {} : { status }),
          limit: HITL_QUEUE_PAGE_SIZE,
          offset: page * HITL_QUEUE_PAGE_SIZE,
        },
      },
    }),
  )
  return normalizeHitlQueue(data)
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

/**
 * POST /hitl/{task_id}/third-party (audit #197) : rattache la
 * fiche tiers choisie par le cabinet à une tâche ouverte ambiguë ;
 * le serveur recalcule la proposition et la retenue. Approbation
 * et correction restent bloquées tant que ce n'est pas fait.
 */
export function attachThirdPartyToTask(
  taskId: string,
  thirdPartyId: string,
  client: ApiClient = api(),
) {
  return callApi(
    client.POST("/hitl/{task_id}/third-party", {
      params: { path: { task_id: taskId } },
      body: { third_party_id: thirdPartyId },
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
  withholding?: { rate_bp: number; base_xof: string } | null,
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
    body: {
      note: note?.trim() ? note.trim() : null,
      lines: bodyLines,
      // Correction explicite de la retenue TG (#192), auditée
      // côté serveur avec trace de l'original.
      ...(withholding ? { withholding } : {}),
    },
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
