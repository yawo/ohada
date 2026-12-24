// Détail d'une tâche HITL (issues #63 et #93, FRONTEND.md 5.C et 7.4) :
// pièce (revue OCR valeurs-seules), suggestions IA Top-5, écriture
// proposée et ses totaux, actions approve / correct / reject, audit.
//
// Le backend décide et audite : chaque résolution affiche sa trace
// (statut, acteur, date, note, extourne éventuelle). Depuis l'issue #73,
// l'entrée audit_log enregistrée est lue via GET /hitl/{task_id}/audit
// et affichée ; si cette lecture échoue, le résumé de la résolution
// reste affiché mais il est distingué de l'entrée d'audit indisponible.
// Jamais d'edit/delete sur une écriture POSTED : les actions sont
// désactivées quand l'écriture est comptabilisée.

import { useRef, useState } from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { api, callApi } from "@/api/client"
import { useTenant } from "@/api/tenant"
import type { components } from "@/api/schema.d.ts"
import { Button } from "@/components/ui/button"
import { ConfidenceBadge } from "@/components/ocr/ConfidenceBadge"
import { OcrReview } from "@/components/ocr/OcrReview"
import { formatXof } from "@/lib/money"
import { cn } from "@/lib/utils"
import {
  parseExtraction,
  parseImputationDecision,
  parseImputationSuggestion,
  topCandidates,
} from "./extraction"
import {
  approveHitlTask,
  correctBlockedSource,
  correctHitlTask,
  formatConfidenceBp,
  hitlTaskAuditKey,
  hitlTaskKey,
  hitlTasksKey,
  loadHitlTask,
  loadHitlTaskAudit,
  proposalBadgeForLine,
  rejectHitlTask,
  replayHitlTask,
  summarizeCorrectionLines,
  summarizeJournalLines,
  validateCorrectionLines,
  type CorrectionLineForm,
  type CorrectionResponse,
  type JournalLineView,
  type ReplayResponse,
  type SourceCorrectionResponse,
  type ResolutionResponse,
} from "./hitl"

type HitlReason = components["schemas"]["HitlReasonView"]

const SEVERITY_LABELS: Record<string, string> = {
  BLOCKING: "Bloquant",
  WARNING: "Avertissement",
}

type Resolution =
  | { kind: "resolution"; response: ResolutionResponse; action: "Approuvée" | "Rejetée" }
  | { kind: "correction"; response: CorrectionResponse }

function CorrectionForm({
  taskId,
  initialLines,
  note,
  disabled,
  onPendingChange,
  onDone,
}: {
  taskId: string
  initialLines: JournalLineView[]
  note: string
  /** Une autre résolution est en cours : aucune double soumission. */
  disabled: boolean
  onPendingChange: (pending: boolean) => void
  onDone: (response: CorrectionResponse) => void
}) {
  const queryClient = useQueryClient()
  const [lines, setLines] = useState<CorrectionLineForm[]>(() =>
    initialLines.map((line) => ({
      account_code: line.account_code,
      debit: line.debit,
      credit: line.credit,
      line_role: line.line_role,
      label: line.label ?? "",
      third_party_id: line.third_party_id,
      tax_rule_id: line.tax_rule_id,
    })),
  )
  const [errors, setErrors] = useState<string[]>([])
  const [dirty, setDirty] = useState(false)
  const submitting = useRef(false)
  const validation = validateCorrectionLines(lines, note)
  const summary = summarizeCorrectionLines(lines)
  const correct = useMutation({
    mutationFn: () => {
      const validation = validateCorrectionLines(lines, note)
      if (!validation.ok) throw new Error(validation.errors.join(" "))
      return correctHitlTask(taskId, validation.body)
    },
    onMutate: () => onPendingChange(true),
    onSettled: () => {
      submitting.current = false
      onPendingChange(false)
    },
    onSuccess: async (response) => {
      await queryClient.invalidateQueries({ queryKey: hitlTasksKey })
      await queryClient.invalidateQueries({ queryKey: hitlTaskKey(taskId) })
      onDone(response)
    },
  })
  function setLine(index: number, patch: Partial<CorrectionLineForm>) {
    setDirty(true)
    setErrors([])
    setLines((current) =>
      current.map((line, i) => (i === index ? { ...line, ...patch } : line)),
    )
  }
  const formDisabled = disabled || correct.isPending
  return (
    <form
      className="space-y-3 rounded-lg border p-4"
      onSubmit={(event) => {
        event.preventDefault()
        if (formDisabled || submitting.current) return
        const currentValidation = validateCorrectionLines(lines, note)
        if (!currentValidation.ok) {
          setErrors(currentValidation.errors)
          return
        }
        submitting.current = true
        correct.mutate()
      }}
    >
      <h3 className="font-semibold">Corriger les lignes</h3>
      <p className="text-sm text-muted-foreground">
        Au moins deux lignes, équilibrées (débit = crédit), un seul côté non
        nul par ligne. Le serveur reste l'autorité.
      </p>
      <ul className="space-y-2">
        {lines.map((line, index) => (
          <li key={index} className="grid gap-2 rounded-md border p-2 sm:grid-cols-[1fr_1fr_1fr_1fr]">
            <label className="grid gap-1 text-xs">
              Compte
              <input
                className="min-w-0 rounded-md border bg-background px-2 py-1.5 text-sm"
                disabled={formDisabled}
                value={line.account_code}
                onChange={(event) => setLine(index, { account_code: event.target.value })}
              />
            </label>
            <label className="grid gap-1 text-xs">
              Débit (XOF)
              <input
                className="min-w-0 rounded-md border bg-background px-2 py-1.5 text-sm"
                disabled={formDisabled}
                inputMode="numeric"
                value={line.debit}
                onChange={(event) => setLine(index, { debit: event.target.value })}
              />
            </label>
            <label className="grid gap-1 text-xs">
              Crédit (XOF)
              <input
                className="min-w-0 rounded-md border bg-background px-2 py-1.5 text-sm"
                disabled={formDisabled}
                inputMode="numeric"
                value={line.credit}
                onChange={(event) => setLine(index, { credit: event.target.value })}
              />
            </label>
            <label className="grid gap-1 text-xs">
              Rôle
              <select
                className="min-w-0 rounded-md border bg-background px-2 py-1.5 text-sm"
                disabled={formDisabled}
                value={line.line_role}
                onChange={(event) =>
                  setLine(index, {
                    line_role: event.target.value as CorrectionLineForm["line_role"],
                  })
                }
              >
                {(
                  [
                    "PRINCIPAL",
                    "VAT_INPUT",
                    "VAT_OUTPUT",
                    "WITHHOLDING",
                    "MOBILE_MONEY_FEE",
                    "THIRD_PARTY",
                    "OTHER",
                  ] as const
                ).map((role) => (
                  <option key={role} value={role}>
                    {role}
                  </option>
                ))}
              </select>
            </label>
          </li>
        ))}
      </ul>
      <p role="status" className="text-sm">
        Totaux : débit {formatXof(summary.totalDebit)} · crédit{" "}
        {formatXof(summary.totalCredit)} ·{" "}
        {summary.balanced ? (
          <span className="font-medium">équilibrée</span>
        ) : (
          <span className="font-medium text-destructive">
            déséquilibrée, soumission bloquée
          </span>
        )}
      </p>
      {dirty && !validation.ok && (
        <ul role="alert" className="space-y-1 text-sm text-destructive">
          {validation.errors.map((error) => (
            <li key={error}>{error}</li>
          ))}
        </ul>
      )}
      {errors.length > 0 && (
        <ul role="alert" className="space-y-1 text-sm text-destructive">
          {errors.map((error) => (
            <li key={error}>{error}</li>
          ))}
        </ul>
      )}
      {correct.isError && (
        <p role="alert" className="text-sm text-destructive">
          {correct.error.message}
        </p>
      )}
      <Button
        type="submit"
        className="w-full sm:w-auto"
        disabled={formDisabled || !validation.ok}
      >
        {correct.isPending ? "Correction…" : "Corriger et comptabiliser"}
      </Button>
    </form>
  )
}

export function HitlDetail({
  taskId,
  tenantId,
  thresholdBp,
  canWrite,
  onBack,
}: {
  taskId: string
  tenantId: string
  thresholdBp: number
  canWrite: boolean
  onBack: () => void
}) {
  const tenant = useTenant()
  const queryClient = useQueryClient()
  const [note, setNote] = useState("")
  const [showCorrect, setShowCorrect] = useState(false)
  const [correcting, setCorrecting] = useState(false)
  const resolving = useRef(false)
  const [resolution, setResolution] = useState<Resolution | null>(null)
  const detail = useQuery({
    queryKey: hitlTaskKey(taskId),
    retry: false,
    queryFn: ({ signal }) => loadHitlTask(taskId, signal),
  })
  const document = useQuery({
    queryKey: ["documents", detail.data?.task.document_id],
    enabled: Boolean(detail.data?.task.document_id),
    retry: false,
    queryFn: ({ signal }) => {
      const docId = detail.data?.task.document_id
      if (!docId) throw new Error("Aucun document pour cette tâche.")
      return callApi(api().GET("/documents/{id}", { params: { path: { id: docId } }, signal }))
    },
  })
  // Entrée d'audit enregistrée (issue #73) : lue seulement une fois la
  // tâche résolue, pour ne pas interroger une tâche encore ouverte.
  const audit = useQuery({
    queryKey: hitlTaskAuditKey(taskId),
    enabled: detail.data !== undefined && detail.data.task.status !== "OPEN",
    retry: false,
    queryFn: ({ signal }) => loadHitlTaskAudit(taskId, signal),
  })
  const resolve = useMutation({
    mutationFn: (action: "approve" | "reject") =>
      action === "approve"
        ? approveHitlTask(taskId, note)
        : rejectHitlTask(taskId, note),
    onSettled: () => {
      resolving.current = false
    },
    onSuccess: async (response, action) => {
      await queryClient.invalidateQueries({ queryKey: hitlTasksKey })
      await queryClient.invalidateQueries({ queryKey: hitlTaskKey(taskId) })
      setResolution({
        kind: "resolution",
        response,
        action: action === "approve" ? "Approuvée" : "Rejetée",
      })
    },
  })
  const [sourceLineRef, setSourceLineRef] = useState<string | null>(null)
  const [sourceAccount, setSourceAccount] = useState("")
  const [sourceCorrection, setSourceCorrection] =
    useState<SourceCorrectionResponse | null>(null)
  const correctSource = useMutation({
    mutationFn: (body: { line_ref: string; account_code: string }) =>
      correctBlockedSource(taskId, { ...body, note: note || null }),
    onSuccess: async (response) => {
      setSourceCorrection(response)
      await queryClient.invalidateQueries({ queryKey: hitlTaskKey(taskId) })
      await queryClient.invalidateQueries({ queryKey: hitlTaskAuditKey(taskId) })
    },
  })
  const [replayResult, setReplayResult] = useState<ReplayResponse | null>(null)
  const replay = useMutation({
    mutationFn: () => replayHitlTask(taskId),
    onSuccess: async (response) => {
      setReplayResult(response)
      await queryClient.invalidateQueries({ queryKey: hitlTasksKey })
      await queryClient.invalidateQueries({ queryKey: hitlTaskKey(taskId) })
      await queryClient.invalidateQueries({ queryKey: hitlTaskAuditKey(taskId) })
    },
  })
  if (detail.isPending) return <p role="status">Chargement de la tâche…</p>
  if (detail.isError) {
    return (
      <div className="space-y-3">
        <Button type="button" variant="outline" size="sm" onClick={onBack}>
          Retour à la file
        </Button>
        <p role="alert" className="text-sm text-destructive">
          {detail.error.message}
        </p>
      </div>
    )
  }
  const data = detail.data
  const extraction = parseExtraction(data.extraction)
  const suggestion = parseImputationSuggestion(data.imputation_suggestion)
  const proposal = data.entry_proposal
  const linesSummary = summarizeJournalLines(data.lines)
  const isPosted = data.entry?.status === "POSTED"
  const isOpen = data.task.status === "OPEN"
  const isBlocked = data.task.status === "BLOCKED"
  const busy =
    resolve.isPending || correcting || replay.isPending || correctSource.isPending
  const actionsDisabled = !canWrite || !isOpen || isPosted || busy
  // État décidé par le backend (#138), source unique écran/API :
  // manuel sans OCR (NONE) et v1/v2 complets approuvables, v2
  // incomplet bloqué, rejet toujours possible.
  const extractionState = data.extraction_state
  const approveDisabled = actionsDisabled || !extractionState.approvable
  function submitResolution(action: "approve" | "reject") {
    if (resolving.current) return
    if (action === "approve" && (actionsDisabled || !extractionState.approvable)) return
    if (action === "reject" && !isOpen && !isBlocked) return
    if (!canWrite || busy) return
    resolving.current = true
    resolve.mutate(action)
  }
  const resolved = detail.data.task
  return (
    <div className="space-y-4">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <Button type="button" variant="outline" size="sm" onClick={onBack}>
          Retour à la file
        </Button>
        <ConfidenceBadge
          confidenceBp={data.entry?.confidence_bp}
          thresholdBp={thresholdBp}
          confirmed={isPosted}
        />
      </div>
      <section className="space-y-2 rounded-lg border p-4" aria-labelledby="entry-title">
        <h2 id="entry-title" className="text-lg font-semibold">
          {data.entry?.description ?? "Proposition bloquée"}
        </h2>
        <p className="text-sm text-muted-foreground">
          {data.entry
            ? `Écriture du ${data.entry.entry_date} · statut ${data.entry.status} · `
            : "Aucune écriture : refus dur en tri, rien de comptabilisé · "}
          tâche {data.task.status} · créée le {data.task.created_at}
        </p>
        {isBlocked && (
          <p className="text-sm font-medium">
            Dossier bloqué : ni approuvable ni corrigeable. Corrigez la
            source puis rejouez l'évaluation, ou rejetez avec motif.
          </p>
        )}
        {isPosted && (
          <p className="text-sm font-medium">
            Écriture comptabilisée : aucune modification ici, correction par
            extourne uniquement.
          </p>
        )}
      </section>
      <section className="space-y-2 rounded-lg border p-4" aria-labelledby="reasons-title">
        <h2 id="reasons-title" className="font-semibold">
          Motifs HITL ({data.reasons.length})
        </h2>
        {data.reasons.length === 0 ? (
          <p className="text-sm text-muted-foreground">Aucun motif enregistré.</p>
        ) : (
          <ul className="space-y-2">
            {data.reasons.map((reason: HitlReason, index: number) => (
              <li
                key={`${reason.reason_code}-${index}`}
                className={cn(
                  "rounded-md border p-2 text-sm",
                  reason.severity === "BLOCKING" && "border-destructive",
                  reason.severity === "WARNING" && "border-amber-500",
                )}
              >
                <p className="font-medium">
                  {reason.reason_code} ·{" "}
                  {SEVERITY_LABELS[reason.severity] ?? reason.severity}
                </p>
                {reason.policy_id && (
                  <p className="text-xs text-muted-foreground">
                    Politique : {reason.policy_id}
                  </p>
                )}
                {typeof reason.detail === "string" && reason.detail !== "" && (
                  <p className="text-muted-foreground">{reason.detail}</p>
                )}
                {reason.detail !== null &&
                  typeof reason.detail === "object" &&
                  "message" in reason.detail &&
                  typeof reason.detail.message === "string" && (
                    <p className="text-muted-foreground">{reason.detail.message}</p>
                  )}
              </li>
            ))}
          </ul>
        )}
      </section>
      <section className="min-w-0 space-y-2 rounded-lg border p-4" aria-labelledby="ocr-title">
        <h2 id="ocr-title" className="font-semibold">
          Pièce et valeurs extraites
        </h2>
        {extractionState.kind === "NONE" ? (
          <p className="text-sm text-muted-foreground">
            Tâche manuelle sans OCR : aucune extraction attendue,
            approbation et correction possibles.
          </p>
        ) : !data.task.document_id ? (
          <p className="text-sm text-muted-foreground">
            Aucune pièce liée à cette tâche.
          </p>
        ) : (
          <>
          {document.isPending ? (
            <p role="status" className="text-sm">Chargement du document…</p>
          ) : document.isError || !document.data ? (
            <p role="alert" className="text-sm text-destructive">
              Document indisponible : {document.error?.message ?? "erreur inconnue"}
            </p>
          ) : (
            <OcrReview
              tenantId={tenantId}
              documentId={data.task.document_id}
              mimeType={document.data.document.mime_type}
              extraction={extraction.ok ? extraction.data : null}
              thresholdBp={thresholdBp}
            />
          )}
          {!extractionState.approvable && (
            <p role="alert" className="text-sm text-destructive">
              Extraction invalide : {extractionState.error}
            </p>
          )}
          {extractionState.kind === "V1" && !extraction.ok && (
            <p role="alert" className="text-sm text-amber-600">
              Lecture OCR v1 impossible à afficher
              {extraction.errors.length > 0
                ? ` : ${extraction.errors.join(" ")}`
                : ""}
              . Les décisions autorisées en v1 restent inchangées.
            </p>
          )}
        </>
        )}
      </section>
      <section className="min-w-0 space-y-2 rounded-lg border p-4" aria-labelledby="imputation-title">
        <h2 id="imputation-title" className="font-semibold">
          Suggestions IA
        </h2>
        {suggestion.ok ? (
          <div className="space-y-3">
            <p className="flex flex-wrap items-center gap-2 text-sm">
              <span>
                Modèle {suggestion.data.model ?? "non renseigné"} · confiance
                globale
              </span>
              <ConfidenceBadge
                confidenceBp={suggestion.data.overallConfidenceBp}
                thresholdBp={thresholdBp}
              />
            </p>
            {suggestion.data.taxRiskFlags.some((flag) => flag !== "NONE") && (
              <p className="text-sm text-muted-foreground">
                Risques fiscaux :{" "}
                {suggestion.data.taxRiskFlags
                  .filter((flag) => flag !== "NONE")
                  .join(", ")}
              </p>
            )}
            <ul className="space-y-3">
              {suggestion.data.lines.map((line) => (
                <li key={line.lineRef} className="rounded-md border p-3 text-sm">
                  <p className="flex flex-wrap items-center gap-2 font-medium">
                    <span>
                      Ligne {line.lineRef} · compte suggéré{" "}
                      {line.selectedAccount ?? "aucun"}
                    </span>
                    <ConfidenceBadge
                      confidenceBp={line.confidenceBp}
                      rank={line.candidateRank}
                      thresholdBp={thresholdBp}
                    />
                  </p>
                  {line.rationale && (
                    <p className="mt-1 text-muted-foreground">{line.rationale}</p>
                  )}
                  {line.candidates.length === 0 ? (
                    <p className="mt-2 text-muted-foreground">
                      Aucun candidat Top-5 persisté pour cette ligne.
                    </p>
                  ) : (
                    <ol className="mt-2 space-y-1">
                      {line.candidates.map((candidate) => (
                        <li
                          key={`${line.lineRef}-${candidate.rank}-${candidate.accountCode}`}
                          className={cn(
                            "flex flex-wrap items-baseline justify-between gap-x-3 gap-y-1 rounded-md px-2 py-1",
                            candidate.selected && "bg-accent font-medium",
                          )}
                        >
                          <span className="min-w-0 break-words">
                            {candidate.rank}. {candidate.accountCode} —{" "}
                            {candidate.label}
                            {candidate.selected ? " (sélectionné)" : ""}
                          </span>
                          <span className="text-xs text-muted-foreground">
                            score recherche {formatConfidenceBp(candidate.scoreBp)}
                          </span>
                        </li>
                      ))}
                    </ol>
                  )}
                </li>
              ))}
            </ul>
          </div>
        ) : data.imputation_suggestion !== null &&
          data.imputation_suggestion !== undefined ? (
          <p role="alert" className="text-sm text-destructive">
            Suggestion IA illisible : {suggestion.errors.join(" ")}
          </p>
        ) : null}
        {data.imputation.length > 0 && (
          <ul className="space-y-3">
            {data.imputation.map((run) => {
              const candidates = topCandidates(run)
              const decision = parseImputationDecision(run.decision)
              return (
                <li key={`${run.line_ref}-${run.created_at}`} className="rounded-md border p-2 text-sm">
                  <p className="font-medium">
                    Ligne {run.line_ref} · modèle {run.model} ·{" "}
                    <ConfidenceBadge
                      confidenceBp={run.confidence_bp}
                      thresholdBp={thresholdBp}
                    />
                  </p>
                  {decision.ok && decision.data.tax_risk_flags.length > 0 && (
                    <p className="text-muted-foreground">
                      Risques fiscaux : {decision.data.tax_risk_flags.join(", ")}
                    </p>
                  )}
                  {candidates.length === 0 ? (
                    <p className="text-muted-foreground">Aucun candidat.</p>
                  ) : (
                    <ol className="mt-1 list-decimal space-y-1 pl-5">
                      {candidates.map((candidate, index) => (
                        <li key={`${candidate.accountCode ?? "none"}-${index}`}>
                          {candidate.accountCode ?? "Aucun compte convenable"}
                          {candidate.selected ? " (sélectionné)" : ""}{" "}
                          <ConfidenceBadge
                            confidenceBp={candidate.confidenceBp}
                            rank={candidate.rank}
                            thresholdBp={thresholdBp}
                          />
                        </li>
                      ))}
                    </ol>
                  )}
                </li>
              )
            })}
          </ul>
        )}
        {!suggestion.ok &&
          (data.imputation_suggestion === null ||
            data.imputation_suggestion === undefined) &&
          data.imputation.length === 0 && (
            <p className="text-sm text-muted-foreground">
              Aucune suggestion IA pour cette tâche.
            </p>
          )}
      </section>
      <section className="min-w-0 space-y-2 rounded-lg border p-4" aria-labelledby="lines-title">
        <h2 id="lines-title" className="font-semibold">
          {proposal
            ? isOpen
              ? "Écriture proposée"
              : "Écriture issue de la proposition"
            : "Lignes d'écriture"}
        </h2>
        {proposal?.status === "REFUSED" && (
          <div role="alert" className="space-y-1 rounded-md border border-amber-500 p-3 text-sm">
            <p className="font-medium">Proposition recalculée refusée</p>
            {proposal.refusals.map((refusal, index) => (
              <p key={`${refusal.code}-${index}`} className="text-muted-foreground">
                {refusal.line_ref ? `${refusal.line_ref} : ` : ""}
                {refusal.message}
              </p>
            ))}
          </div>
        )}
        {proposal?.status === "PROPOSED" && (
          <p className="text-sm text-muted-foreground">
            Totaux de la proposition : HT{" "}
            {proposal.total_ht_xof ? formatXof(proposal.total_ht_xof) : "—"} ·
            TVA {proposal.total_vat_xof ? formatXof(proposal.total_vat_xof) : "—"}{" "}
            · TTC {proposal.total_ttc_xof ? formatXof(proposal.total_ttc_xof) : "—"}
            {!isOpen && data.task.status === "CORRECTED"
              ? " · les lignes ci-dessous sont les lignes corrigées comptabilisées."
              : ""}
          </p>
        )}
        {data.entry === null ? (
          <p className="text-sm text-muted-foreground">
            Aucune ligne comptable : le refus est motivé ci-dessus, aucune
            écriture fictive n'a été créée.
          </p>
        ) : (
        <div className="overflow-x-auto">
          <table className="w-full min-w-[34rem] text-sm">
            <thead>
              <tr className="text-left text-muted-foreground">
                <th className="py-1 pr-2">Compte</th>
                <th className="py-1 pr-2">Rôle</th>
                <th className="py-1 pr-2 text-right">Débit</th>
                <th className="py-1 text-right">Crédit</th>
              </tr>
            </thead>
            <tbody>
              {data.lines.map((line) => {
                const badge = proposalBadgeForLine(proposal, line)
                return (
                  <tr key={line.line_no} className="border-t align-top">
                    <td className="py-1 pr-2">
                      <span className="flex flex-wrap items-center gap-2">
                        <span className="font-medium">{line.account_code}</span>
                        {badge && (
                          <ConfidenceBadge
                            confidenceBp={badge.confidenceBp}
                            rank={badge.candidateRank}
                            thresholdBp={thresholdBp}
                            confirmed={isPosted}
                          />
                        )}
                      </span>
                      {line.label ? (
                        <span className="block text-xs text-muted-foreground">
                          {line.label}
                        </span>
                      ) : null}
                    </td>
                    <td className="py-1 pr-2">{line.line_role}</td>
                    <td className="py-1 pr-2 text-right">{formatXof(line.debit)}</td>
                    <td className="py-1 text-right">{formatXof(line.credit)}</td>
                  </tr>
                )
              })}
            </tbody>
            <tfoot>
              <tr className="border-t font-medium">
                <td className="py-1 pr-2" colSpan={2}>
                  Totaux {linesSummary.balanced ? "· équilibrée" : "· déséquilibrée"}
                </td>
                <td className="py-1 pr-2 text-right">
                  {formatXof(linesSummary.totalDebit)}
                </td>
                <td className="py-1 text-right">
                  {formatXof(linesSummary.totalCredit)}
                </td>
              </tr>
            </tfoot>
          </table>
        </div>
        )}
      </section>
      <section className="space-y-3 rounded-lg border p-4" aria-labelledby="actions-title">
        <h2 id="actions-title" className="font-semibold">
          Décision
        </h2>
        {!canWrite ? (
          <p className="text-sm text-muted-foreground">
            Lecture seule : les actions demandent le scope hitl.
          </p>
        ) : isBlocked ? (
          <>
            <p className="text-sm text-muted-foreground">
              Correction à la source : compte d'une ligne dans la
              suggestion persistée, sans modifier la pièce ni créer
              d'écriture. Rejouez ensuite l'évaluation.
            </p>
            <div className="flex flex-wrap gap-2">
              <label className="grid gap-1 text-sm">
                <span className="font-medium">Ligne à corriger</span>
                <input
                  className="w-28 rounded-md border bg-background px-3 py-2"
                  value={
                    sourceLineRef ??
                    proposal?.refusals?.find((refusal) => refusal.line_ref)
                      ?.line_ref ??
                    "L1"
                  }
                  disabled={busy}
                  onChange={(event) => setSourceLineRef(event.target.value)}
                />
              </label>
              <label className="grid gap-1 text-sm">
                <span className="font-medium">Compte d'achat corrigé</span>
                <input
                  className="w-40 rounded-md border bg-background px-3 py-2"
                  placeholder="ex. 604"
                  value={sourceAccount}
                  disabled={busy}
                  onChange={(event) => setSourceAccount(event.target.value)}
                />
              </label>
              <Button
                type="button"
                variant="outline"
                className="self-end"
                disabled={busy || sourceAccount.trim() === ""}
                onClick={() =>
                  correctSource.mutate({
                    line_ref:
                      sourceLineRef ??
                      proposal?.refusals?.find((refusal) => refusal.line_ref)
                        ?.line_ref ??
                      "L1",
                    account_code: sourceAccount.trim(),
                  })
                }
              >
                {correctSource.isPending
                  ? "Correction…"
                  : "Corriger le compte à la source"}
              </Button>
            </div>
            {sourceCorrection && (
              <p role="status" className="text-sm">
                Compte corrigé à la source : ligne {sourceCorrection.line_ref}{" "}
                {sourceCorrection.previous_account_code ?? "non sélectionné"} →{" "}
                {sourceCorrection.account_code}. Rejouez l'évaluation.
              </p>
            )}
            <label className="grid gap-1 text-sm">
              <span className="font-medium">Motif de rejet (obligatoire)</span>
              <input
                className="rounded-md border bg-background px-3 py-2"
                value={note}
                disabled={busy}
                onChange={(event) => setNote(event.target.value)}
              />
            </label>
            <div className="flex flex-wrap gap-2">
              <Button
                type="button"
                className="flex-1 sm:flex-none"
                disabled={busy}
                onClick={() => replay.mutate()}
              >
                {replay.isPending ? "Rejeu…" : "Rejouer après correction"}
              </Button>
              <Button
                type="button"
                variant="destructive"
                className="flex-1 sm:flex-none"
                disabled={busy || note.trim() === ""}
                onClick={() => submitResolution("reject")}
              >
                Rejeter
              </Button>
            </div>
            {(resolve.isError || replay.isError || correctSource.isError) && (
              <p role="alert" className="text-sm text-destructive">
                {
                  (resolve.error ?? replay.error ?? correctSource.error)
                    ?.message
                }
              </p>
            )}
          </>
        ) : !isOpen ? (
          <p className="text-sm text-muted-foreground">
            Tâche {data.task.status.toLowerCase()} : plus aucune action.
          </p>
        ) : (
          <>
            <label className="grid gap-1 text-sm">
              <span className="font-medium">Note de résolution (optionnel)</span>
              <input
                className="rounded-md border bg-background px-3 py-2"
                value={note}
                disabled={busy}
                onChange={(event) => setNote(event.target.value)}
              />
            </label>
            <div className="flex flex-wrap gap-2">
              <Button
                type="button"
                className="flex-1 sm:flex-none"
                disabled={approveDisabled}
                onClick={() => submitResolution("approve")}
              >
                Approuver
              </Button>
              <Button
                type="button"
                variant="outline"
                className="flex-1 sm:flex-none"
                disabled={approveDisabled}
                onClick={() => setShowCorrect((current) => !current)}
              >
                {showCorrect ? "Masquer la correction" : "Corriger les lignes"}
              </Button>
              <Button
                type="button"
                variant="destructive"
                className="flex-1 sm:flex-none"
                disabled={actionsDisabled}
                onClick={() => submitResolution("reject")}
              >
                Rejeter
              </Button>
            </div>
            {resolve.isError && (
              <p role="alert" className="text-sm text-destructive">
                {resolve.error.message}
              </p>
            )}
            {showCorrect && (
              <CorrectionForm
                taskId={taskId}
                initialLines={data.lines}
                note={note}
                disabled={resolve.isPending}
                onPendingChange={setCorrecting}
                onDone={(response) => {
                  setShowCorrect(false)
                  setResolution({ kind: "correction", response })
                }}
              />
            )}
          </>
        )}
      </section>
      {replayResult && (
        <p role="status" className="text-sm">
          {replayResult.abstention_only
            ? `Rejeu : abstention seule (aucun compte sélectionné), dossier toujours ${replayResult.status === "BLOCKED" ? "bloqué" : "rejeté"}, motifs d'origine conservés, aucune écriture créée.`
            : replayResult.status === "BLOCKED" || replayResult.status === "REJECTED"
            ? replayResult.linked_task_id
              ? `Rejeu : écriture liée ${replayResult.status.toLowerCase()}, aucune renotification.`
              : `Rejeu : toujours ${replayResult.status === "BLOCKED" ? "bloqué" : "rejeté"}, raisons mises à jour.`
            : replayResult.status === "POSTED"
              ? "Rejeu : écriture liée déjà comptabilisée, aucune renotification."
              : `Rejeu : proposition liée en validation humaine (${replayResult.linked_task_id ?? ""}), rien de comptabilisé.`}
        </p>
      )}
      {resolution && (
        <section className="space-y-2 rounded-lg border p-4" aria-labelledby="audit-title">
          <h2 id="audit-title" className="font-semibold">
            Résumé de la résolution
          </h2>
          {resolution.kind === "resolution" ? (
            <p className="text-sm">
              Tâche {resolution.action.toLowerCase()} : écriture{" "}
              {resolution.response.entry_id} → {resolution.response.status}.
            </p>
          ) : (
            <div className="space-y-1 text-sm">
              <p>
                Écriture corrigée {resolution.response.entry_id} →{" "}
                {resolution.response.status}.
              </p>
              {resolution.response.reversal_entry_id && (
                <p>
                  Extourne créée : {resolution.response.reversal_entry_id}{" "}
                  (l'originale n'a pas été modifiée).
                </p>
              )}
              {resolution.response.replacement_entry_id && (
                <p>
                  Nouvelle écriture : {resolution.response.replacement_entry_id}.
                </p>
              )}
            </div>
          )}
          <p className="text-sm text-muted-foreground">
            Résolu par {resolved.resolved_by ?? "—"} le{" "}
            {resolved.resolved_at ?? "—"}
            {resolved.resolution_note ? ` · note : ${resolved.resolution_note}` : ""}
            {tenant.actor ? ` · acteur du jeton : ${tenant.actor}` : ""}
          </p>
        </section>
      )}
      {!isOpen && (
        <section className="space-y-2 rounded-lg border p-4" aria-labelledby="audit-entry-title">
          <h2 id="audit-entry-title" className="font-semibold">
            Entrée d'audit enregistrée
          </h2>
          {audit.isPending ? (
            <p role="status" className="text-sm">
              Chargement de l'entrée d'audit…
            </p>
          ) : audit.isError || !audit.data || audit.data.entries.length === 0 ? (
            <div className="space-y-1 text-sm">
              <p role="alert" className="font-medium">
                Entrée d'audit indisponible.
              </p>
              <p className="text-muted-foreground">
                La lecture de l'entrée enregistrée a échoué : ce qui suit est
                un résumé de la résolution, pas l'entrée d'audit.
              </p>
              <p className="text-muted-foreground">
                Résolu par {resolved.resolved_by ?? "—"} le{" "}
                {resolved.resolved_at ?? "—"}
                {resolved.resolution_note
                  ? ` · note : ${resolved.resolution_note}`
                  : ""}
              </p>
            </div>
          ) : (
            <ul className="space-y-2">
              {audit.data.entries.map((entry) => (
                <li key={entry.id} className="rounded-md border p-2 text-sm">
                  <p className="font-medium">
                    {entry.action} · {entry.actor} · {entry.at}
                  </p>
                  <p className="text-muted-foreground">
                    Entrée {entry.id} · {entry.entity} {entry.entity_id}
                  </p>
                </li>
              ))}
            </ul>
          )}
        </section>
      )}
    </div>
  )
}
