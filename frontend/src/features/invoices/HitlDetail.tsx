// Détail d'une tâche HITL (issue #63, FRONTEND.md 5.C et 7.4) :
// écriture + lignes + raisons + extraction + imputation Top-5, revue
// OCR valeurs-seules, actions approve / correct / reject.
//
// Le backend décide et audite : chaque résolution affiche sa trace
// (statut, acteur, date, note, extourne éventuelle). Depuis l'issue #73,
// l'entrée audit_log enregistrée est lue via GET /hitl/{task_id}/audit
// et affichée ; si cette lecture échoue, le résumé de la résolution
// reste affiché mais il est distingué de l'entrée d'audit indisponible.
// Jamais d'edit/delete sur une écriture POSTED : les actions sont
// désactivées quand l'écriture est comptabilisée.

import { useState } from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { api, callApi } from "@/api/client"
import { useTenant } from "@/api/tenant"
import type { components } from "@/api/schema.d.ts"
import { Button } from "@/components/ui/button"
import { ConfidenceBadge } from "@/components/ocr/ConfidenceBadge"
import { OcrReview } from "@/components/ocr/OcrReview"
import { formatXof } from "@/lib/money"
import { cn } from "@/lib/utils"
import { parseExtraction, parseImputationDecision, topCandidates } from "./extraction"
import {
  approveHitlTask,
  correctHitlTask,
  hitlTaskAuditKey,
  hitlTaskKey,
  hitlTasksKey,
  loadHitlTask,
  loadHitlTaskAudit,
  rejectHitlTask,
  validateCorrectionLines,
  type CorrectionLineForm,
  type CorrectionResponse,
  type JournalLineView,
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
  onDone,
}: {
  taskId: string
  initialLines: JournalLineView[]
  note: string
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
  const correct = useMutation({
    mutationFn: () => {
      const validation = validateCorrectionLines(lines, note)
      if (!validation.ok) throw new Error(validation.errors.join(" "))
      return correctHitlTask(taskId, validation.body)
    },
    onSuccess: async (response) => {
      await queryClient.invalidateQueries({ queryKey: hitlTasksKey })
      await queryClient.invalidateQueries({ queryKey: hitlTaskKey(taskId) })
      onDone(response)
    },
  })
  function setLine(index: number, patch: Partial<CorrectionLineForm>) {
    setLines((current) =>
      current.map((line, i) => (i === index ? { ...line, ...patch } : line)),
    )
  }
  return (
    <form
      className="space-y-3 rounded-lg border p-4"
      onSubmit={(event) => {
        event.preventDefault()
        setErrors([])
        const validation = validateCorrectionLines(lines, note)
        if (!validation.ok) {
          setErrors(validation.errors)
          return
        }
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
                className="rounded-md border bg-background px-2 py-1.5 text-sm"
                value={line.account_code}
                onChange={(event) => setLine(index, { account_code: event.target.value })}
              />
            </label>
            <label className="grid gap-1 text-xs">
              Débit (XOF)
              <input
                className="rounded-md border bg-background px-2 py-1.5 text-sm"
                inputMode="numeric"
                value={line.debit}
                onChange={(event) => setLine(index, { debit: event.target.value })}
              />
            </label>
            <label className="grid gap-1 text-xs">
              Crédit (XOF)
              <input
                className="rounded-md border bg-background px-2 py-1.5 text-sm"
                inputMode="numeric"
                value={line.credit}
                onChange={(event) => setLine(index, { credit: event.target.value })}
              />
            </label>
            <label className="grid gap-1 text-xs">
              Rôle
              <select
                className="rounded-md border bg-background px-2 py-1.5 text-sm"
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
      <Button type="submit" disabled={correct.isPending}>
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
  const isPosted = data.entry.status === "POSTED"
  const isOpen = data.task.status === "OPEN"
  const actionsDisabled = !canWrite || !isOpen || isPosted || resolve.isPending
  const resolved = detail.data.task
  return (
    <div className="space-y-4">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <Button type="button" variant="outline" size="sm" onClick={onBack}>
          Retour à la file
        </Button>
        <ConfidenceBadge
          confidenceBp={data.entry.confidence_bp}
          thresholdBp={thresholdBp}
          confirmed={isPosted}
        />
      </div>
      <section className="space-y-2 rounded-lg border p-4" aria-labelledby="entry-title">
        <h2 id="entry-title" className="text-lg font-semibold">
          {data.entry.description}
        </h2>
        <p className="text-sm text-muted-foreground">
          Écriture du {data.entry.entry_date} · statut {data.entry.status} ·
          tâche {data.task.status} · créée le {data.task.created_at}
        </p>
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
              </li>
            ))}
          </ul>
        )}
      </section>
      <section className="space-y-2 rounded-lg border p-4" aria-labelledby="lines-title">
        <h2 id="lines-title" className="font-semibold">
          Lignes d'écriture
        </h2>
        <table className="w-full text-sm">
          <thead>
            <tr className="text-left text-muted-foreground">
              <th className="py-1 pr-2">Compte</th>
              <th className="py-1 pr-2">Rôle</th>
              <th className="py-1 pr-2 text-right">Débit</th>
              <th className="py-1 text-right">Crédit</th>
            </tr>
          </thead>
          <tbody>
            {data.lines.map((line) => (
              <tr key={line.line_no} className="border-t">
                <td className="py-1 pr-2">
                  {line.account_code}
                  {line.label ? <span className="block text-xs text-muted-foreground">{line.label}</span> : null}
                </td>
                <td className="py-1 pr-2">{line.line_role}</td>
                <td className="py-1 pr-2 text-right">{formatXof(line.debit)}</td>
                <td className="py-1 text-right">{formatXof(line.credit)}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </section>
      <section className="space-y-2 rounded-lg border p-4" aria-labelledby="imputation-title">
        <h2 id="imputation-title" className="font-semibold">
          Imputation (suggestions IA)
        </h2>
        {data.imputation.length === 0 ? (
          <p className="text-sm text-muted-foreground">
            Aucune décision d'imputation pour cette tâche.
          </p>
        ) : (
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
      </section>
      {data.task.document_id && (
        <section className="space-y-2 rounded-lg border p-4" aria-labelledby="ocr-title">
          <h2 id="ocr-title" className="font-semibold">
            Revue OCR
          </h2>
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
          {!extraction.ok && (
            <p role="alert" className="text-sm text-destructive">
              Extraction invalide : {extraction.errors.join(" ")}
            </p>
          )}
        </section>
      )}
      <section className="space-y-3 rounded-lg border p-4" aria-labelledby="actions-title">
        <h2 id="actions-title" className="font-semibold">
          Décision
        </h2>
        {!canWrite ? (
          <p className="text-sm text-muted-foreground">
            Lecture seule : les actions demandent le scope hitl.
          </p>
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
                disabled={resolve.isPending}
                onChange={(event) => setNote(event.target.value)}
              />
            </label>
            <div className="flex flex-wrap gap-2">
              <Button
                type="button"
                disabled={actionsDisabled}
                onClick={() => resolve.mutate("approve")}
              >
                Approuver
              </Button>
              <Button
                type="button"
                variant="outline"
                disabled={actionsDisabled}
                onClick={() => setShowCorrect((current) => !current)}
              >
                {showCorrect ? "Masquer la correction" : "Corriger les lignes"}
              </Button>
              <Button
                type="button"
                variant="destructive"
                disabled={actionsDisabled}
                onClick={() => resolve.mutate("reject")}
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
                onDone={(response) => {
                  setShowCorrect(false)
                  setResolution({ kind: "correction", response })
                }}
              />
            )}
          </>
        )}
      </section>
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
