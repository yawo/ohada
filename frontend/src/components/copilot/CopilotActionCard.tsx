// Carte d'action Copilot (#222) : proposition d'action HITL
// renvoyée dans `answer.action_proposal`, exécutée uniquement sur
// clic humain via les endpoints HITL existants (approve / correct /
// reject). Le modèle suggère, le serveur décide de l'éligibilité,
// l'humain clique, le serveur tranche (403/409 affichés tels quels,
// jamais de succès supposé). Types du contrat : copilotAction.ts,
// ré-exportés ici.

import { useId, useRef, useState } from "react"
import { useMutation, useQueryClient } from "@tanstack/react-query"
import { CheckCircle2, TriangleAlert } from "lucide-react"

import { isApiError } from "@/api/client.ts"
import { Button } from "@/components/ui/button"
import { CorrectionForm } from "@/features/invoices/HitlDetail.tsx"
import {
  approveHitlTask,
  formatConfidenceBp,
  rejectHitlTask,
  summarizeJournalLines,
  type JournalLineView,
} from "@/features/invoices/hitl.ts"
import { formatXof } from "@/lib/money.ts"
import { cn } from "@/lib/utils"
import {
  invalidateCopilotActionQueries,
  type CopilotActionKind,
  type CopilotActionProposal,
  type CopilotActionRefusal,
} from "./copilotAction.ts"

export type {
  CopilotActionBlocker,
  CopilotActionKind,
  CopilotActionLine,
  CopilotActionProposal,
  CopilotActionReason,
  CopilotActionRefusal,
} from "./copilotAction.ts"

/** Alerte `answer.action_refusal`, sous la réponse. */
export function CopilotActionRefusalNotice({
  refusal,
}: {
  refusal: CopilotActionRefusal
}) {
  return (
    <p
      role="alert"
      className="rounded-lg bg-[#f7e8e4] px-3 py-2 text-sm text-[#7a2e1d]"
    >
      <span className="font-semibold">Action refusée : </span>
      {refusal.message_fr}{" "}
      <span className="font-mono text-[11px] [overflow-wrap:anywhere]">
        {refusal.code}
      </span>
    </p>
  )
}

const ACTION_LABELS: Record<CopilotActionKind, string> = {
  approve_hitl_task: "Approuver la tâche",
  correct_hitl_task: "Corriger la tâche",
  reject_hitl_task: "Rejeter la tâche",
}

type DoneKind = "approve" | "correct" | "reject"

const DONE_LABELS: Record<DoneKind, string> = {
  approve: "Tâche approuvée et écriture comptabilisée.",
  correct: "Tâche corrigée et écriture comptabilisée.",
  reject: "Tâche rejetée.",
}

function safeFormatXof(value: string): string {
  try {
    return formatXof(value)
  } catch {
    return `${value} XOF`
  }
}

function safeConfidence(bp: number): string {
  try {
    return formatConfidenceBp(bp)
  } catch {
    return `${bp} bp`
  }
}

export function CopilotActionCard({
  proposal,
  tenantId = null,
}: {
  proposal: CopilotActionProposal
  tenantId?: string | null
}) {
  const queryClient = useQueryClient()
  const noteId = useId()
  const [note, setNote] = useState("")
  const [showCorrection, setShowCorrection] = useState(false)
  const [correcting, setCorrecting] = useState(false)
  const [done, setDone] = useState<DoneKind | null>(null)
  const [localError, setLocalError] = useState<string | null>(null)
  const [actionError, setActionError] = useState<string | null>(null)
  const submitting = useRef(false)

  const resolve = useMutation({
    mutationFn: (action: "approve" | "reject") =>
      action === "approve"
        ? approveHitlTask(proposal.task_id, note.trim() || undefined)
        : rejectHitlTask(proposal.task_id, note.trim() || undefined),
    onMutate: () => {
      setLocalError(null)
      setActionError(null)
    },
    onSuccess: async (_response, action) => {
      await invalidateCopilotActionQueries(queryClient, tenantId)
      setShowCorrection(false)
      setDone(action)
    },
    onError: (error) => {
      // Message serveur tel quel (403 normalisé par le client API
      // en « Scope insuffisant… », 409 conservé), statut affiché.
      setActionError(
        isApiError(error) && error.status !== undefined
          ? `Erreur ${error.status} : ${error.message}`
          : error.message,
      )
    },
    onSettled: () => {
      submitting.current = false
    },
  })

  const pending = resolve.isPending || correcting
  const buttonsDisabled = !proposal.eligible || pending || done !== null
  const blocked = proposal.task.status === "BLOCKED"

  function submit(action: "approve" | "reject") {
    if (buttonsDisabled || submitting.current) return
    if (action === "reject" && blocked && note.trim() === "") {
      setLocalError(
        "Note requise pour rejeter une tâche bloquée (BLOCKED) : indiquez le motif du rejet dans le champ Note ci-dessus.",
      )
      return
    }
    submitting.current = true
    resolve.mutate(action)
  }

  async function correctionDone() {
    await invalidateCopilotActionQueries(queryClient, tenantId)
    setShowCorrection(false)
    setDone("correct")
  }

  let totals: { totalDebit: string; totalCredit: string; balanced: boolean } | null =
    null
  try {
    totals = summarizeJournalLines(proposal.lines)
  } catch {
    totals = null
  }

  const proposedButton = (kind: CopilotActionKind) =>
    proposal.action === kind ? (
      <span aria-hidden className="text-[11px] font-semibold opacity-80">
        · proposée
      </span>
    ) : null

  return (
    <section
      aria-label="Action proposée par le Copilot"
      className="space-y-3 rounded-xl border border-[#b9c8bf] bg-white p-3 text-sm text-[#1d2b26]"
    >
      <div className="flex flex-wrap items-center gap-2">
        <h3 className="font-semibold">
          Action proposée : {ACTION_LABELS[proposal.action]}
        </h3>
        <span
          className={cn(
            "rounded-full px-2 py-0.5 text-xs font-semibold",
            proposal.eligible
              ? "bg-[#e3efe6] text-[#1e5631]"
              : "bg-[#f7e8e4] text-[#7a2e1d]",
          )}
        >
          {proposal.eligible ? "Éligible" : "Non éligible"}
        </span>
        {!proposal.executable ? (
          <span className="rounded-full bg-[#f7ecd2] px-2 py-0.5 text-xs font-semibold text-[#7a5a1d]">
            Non exécutable
          </span>
        ) : null}
      </div>

      {done !== null ? (
        <p
          role="status"
          className="flex items-start gap-2 rounded-lg bg-[#e3efe6] px-3 py-2 font-semibold text-[#1e5631]"
        >
          <CheckCircle2 className="mt-0.5 h-4 w-4 shrink-0" aria-hidden />
          <span>Fait — {DONE_LABELS[done]}</span>
        </p>
      ) : null}

      <div className="rounded-lg bg-[#faf6f2] px-3 py-2">
        <p className="text-xs font-semibold tracking-wide text-[#5c6b64] uppercase">
          Justification du modèle — suggestion, pas une décision
        </p>
        <p className="mt-1 leading-relaxed [overflow-wrap:anywhere]">
          {proposal.rationale}
        </p>
      </div>

      <dl className="grid grid-cols-1 gap-x-4 gap-y-2 min-[420px]:grid-cols-2">
        <div className="min-w-0">
          <dt className="text-xs text-[#5c6b64]">Tâche</dt>
          <dd className="font-semibold [overflow-wrap:anywhere]">
            <span className="font-mono text-xs">{proposal.task_id}</span>
            {" · "}
            {proposal.task.status}
          </dd>
        </div>
        <div className="min-w-0">
          <dt className="text-xs text-[#5c6b64]">Tiers</dt>
          <dd className="font-semibold [overflow-wrap:anywhere]">
            {proposal.third_party
              ? proposal.third_party.name
              : "Aucun tiers lié"}
          </dd>
        </div>
        <div className="min-w-0">
          <dt className="text-xs text-[#5c6b64]">Description</dt>
          <dd className="font-semibold [overflow-wrap:anywhere]">
            {proposal.task.description}
          </dd>
        </div>
        <div className="min-w-0">
          <dt className="text-xs text-[#5c6b64]">Date d'écriture</dt>
          <dd className="font-semibold">
            {proposal.task.entry_date ?? "Non renseignée"}
          </dd>
        </div>
        <div className="min-w-0">
          <dt className="text-xs text-[#5c6b64]">Pièce</dt>
          <dd className="font-mono text-xs font-semibold [overflow-wrap:anywhere]">
            {proposal.task.document_id ?? "Aucune pièce liée"}
          </dd>
        </div>
        {proposal.task.entry_id ? (
          <div className="min-w-0">
            <dt className="text-xs text-[#5c6b64]">Écriture</dt>
            <dd className="font-mono text-xs font-semibold [overflow-wrap:anywhere]">
              {proposal.task.entry_id}
            </dd>
          </div>
        ) : null}
      </dl>

      <div>
        <h4 className="font-semibold">Lignes de l'écriture</h4>
        {proposal.lines.length === 0 ? (
          <p className="mt-1 text-[#5c6b64]">Aucune ligne proposée.</p>
        ) : (
          <ul className="mt-1 divide-y divide-[#e2d8c8]">
            {proposal.lines.map((line) => (
              <li
                key={line.line_no}
                className="grid grid-cols-[minmax(0,1fr)_auto] gap-x-3 gap-y-0.5 py-1.5"
              >
                <span className="min-w-0 [overflow-wrap:anywhere]">
                  <span className="rounded bg-[#efe7da] px-1.5 py-0.5 font-mono text-xs font-semibold">
                    {line.account_code}
                  </span>{" "}
                  {line.label ?? line.line_role}
                  <span className="block text-xs text-[#5c6b64]">
                    {line.line_role}
                    {line.tax_rule_id ? ` · ${line.tax_rule_id}` : ""}
                  </span>
                </span>
                <span className="text-right whitespace-nowrap tabular-nums">
                  {line.debit !== "0" ? (
                    <span className="block">
                      Débit {safeFormatXof(line.debit)}
                    </span>
                  ) : null}
                  {line.credit !== "0" ? (
                    <span className="block">
                      Crédit {safeFormatXof(line.credit)}
                    </span>
                  ) : null}
                  {line.debit === "0" && line.credit === "0" ? (
                    <span className="block">{safeFormatXof("0")}</span>
                  ) : null}
                </span>
              </li>
            ))}
          </ul>
        )}
        {totals ? (
          <p className="mt-1 text-xs text-[#5c6b64] tabular-nums">
            Totaux : débit {safeFormatXof(totals.totalDebit)} · crédit{" "}
            {safeFormatXof(totals.totalCredit)} ·{" "}
            {totals.balanced ? "équilibrée" : "déséquilibrée"}
          </p>
        ) : null}
      </div>

      <div>
        <h4 className="font-semibold">Motifs de revue</h4>
        {proposal.reasons.length === 0 ? (
          <p className="mt-1 text-[#5c6b64]">Aucun motif enregistré.</p>
        ) : (
          <ul className="mt-1 space-y-1">
            {proposal.reasons.map((reason, index) => (
              <li
                key={`${reason.reason_code}-${index}`}
                className="[overflow-wrap:anywhere]"
              >
                <span className="font-mono text-xs font-semibold">
                  {reason.reason_code}
                </span>{" "}
                · sévérité {reason.severity}
                {reason.policy_id ? ` · politique ${reason.policy_id}` : ""}
              </li>
            ))}
          </ul>
        )}
        <p className="mt-1 text-xs text-[#5c6b64] [overflow-wrap:anywhere]">
          Politiques :{" "}
          {proposal.policy_ids.length > 0
            ? proposal.policy_ids.join(", ")
            : "aucune"}
        </p>
        <p className="text-xs text-[#5c6b64] tabular-nums">
          Seuils : montant {safeFormatXof(proposal.thresholds.amount_threshold_xof)}{" "}
          · confiance {safeConfidence(proposal.thresholds.confidence_threshold_bp)}
        </p>
      </div>

      {!proposal.eligible ? (
        <p
          role="alert"
          className="flex items-start gap-2 rounded-lg bg-[#f7e8e4] px-3 py-2 text-[#7a2e1d]"
        >
          <TriangleAlert className="mt-0.5 h-4 w-4 shrink-0" aria-hidden />
          <span>
            <span className="font-semibold">Non éligible : </span>
            {proposal.ineligibility
              ? `${proposal.ineligibility.message_fr} `
              : "cette action ne peut pas être exécutée depuis la carte. "}
            {proposal.ineligibility ? (
              <span className="font-mono text-[11px] [overflow-wrap:anywhere]">
                {proposal.ineligibility.code}
              </span>
            ) : null}
          </span>
        </p>
      ) : null}

      {proposal.execution_blocker ? (
        <p
          role="alert"
          className="flex items-start gap-2 rounded-lg bg-[#f7ecd2] px-3 py-2 text-[#7a5a1d]"
        >
          <TriangleAlert className="mt-0.5 h-4 w-4 shrink-0" aria-hidden />
          <span>
            <span className="font-semibold">Non exécutable : </span>
            {proposal.execution_blocker.message_fr}{" "}
            <span className="font-mono text-[11px] [overflow-wrap:anywhere]">
              {proposal.execution_blocker.code}
            </span>
            <span className="mt-1 block">
              Les boutons restent actifs : le serveur répondra et son refus
              s'affichera ici.
            </span>
          </span>
        </p>
      ) : !proposal.executable && proposal.eligible ? (
        <p role="alert" className="rounded-lg bg-[#f7ecd2] px-3 py-2 text-[#7a5a1d]">
          <span className="font-semibold">Non exécutable</span> avec vos
          droits actuels ; le serveur tranchera si vous cliquez.
        </p>
      ) : null}

      {done === null ? (
        <>
          <div>
            <label htmlFor={noteId} className="text-xs font-semibold">
              Note{blocked ? " (requise pour rejeter une tâche bloquée)" : " (optionnelle)"}
            </label>
            <textarea
              id={noteId}
              value={note}
              rows={2}
              disabled={buttonsDisabled}
              onChange={(event) => {
                setNote(event.target.value)
                setLocalError(null)
              }}
              placeholder="Motif ou commentaire joint à la décision…"
              className="mt-1 w-full resize-none rounded-lg border border-[#cbbfae] bg-white px-3 py-2 text-sm focus-visible:outline-2 focus-visible:outline-[#a77823] disabled:opacity-50"
            />
          </div>

          {localError ? (
            <p role="alert" className="rounded-lg bg-[#f7e8e4] px-3 py-2 text-[#7a2e1d]">
              {localError}
            </p>
          ) : null}
          {actionError ? (
            <p role="alert" className="rounded-lg bg-[#f7e8e4] px-3 py-2 text-[#7a2e1d] [overflow-wrap:anywhere]">
              {actionError}
            </p>
          ) : null}
          {pending ? (
            <p role="status" className="text-[#5c6b64]">
              Décision en cours d'envoi…
            </p>
          ) : null}

          <div className="flex flex-wrap gap-2">
            <Button
              type="button"
              size="sm"
              aria-label="Approuver"
              disabled={buttonsDisabled}
              onClick={() => submit("approve")}
              className="bg-[#123a33] text-[#f8f5ef] hover:bg-[#1b4a41]"
            >
              {resolve.isPending && resolve.variables === "approve"
                ? "Approbation…"
                : "Approuver"}
              {proposedButton("approve_hitl_task")}
            </Button>
            <Button
              type="button"
              size="sm"
              variant="outline"
              aria-label="Corriger"
              aria-expanded={showCorrection}
              disabled={buttonsDisabled}
              onClick={() => {
                setLocalError(null)
                setActionError(null)
                setShowCorrection((value) => !value)
              }}
            >
              Corriger
              {proposedButton("correct_hitl_task")}
            </Button>
            <Button
              type="button"
              size="sm"
              variant="outline"
              aria-label="Rejeter"
              disabled={buttonsDisabled}
              onClick={() => submit("reject")}
              className="border-[#d8a79b] text-[#7a2e1d] hover:bg-[#f7e8e4]"
            >
              {resolve.isPending && resolve.variables === "reject"
                ? "Rejet…"
                : "Rejeter"}
              {proposedButton("reject_hitl_task")}
            </Button>
          </div>

          {showCorrection && proposal.eligible ? (
            <CorrectionForm
              taskId={proposal.task_id}
              initialLines={proposal.lines.map(
                (line): JournalLineView => ({
                  line_no: line.line_no,
                  account_code: line.account_code,
                  debit: line.debit,
                  credit: line.credit,
                  line_role: line.line_role as JournalLineView["line_role"],
                  third_party_id: line.third_party_id,
                  label: line.label,
                  tax_rule_id: line.tax_rule_id,
                }),
              )}
              withholding={null}
              note={note}
              disabled={pending}
              onPendingChange={setCorrecting}
              onDone={() => void correctionDone()}
            />
          ) : null}
          {showCorrection && proposal.eligible ? (
            <p className="text-xs text-[#5c6b64]">
              La retenue à la source n'est pas modifiable depuis cette carte
              (withholding non transmis) ; la note ci-dessus accompagne la
              correction.
            </p>
          ) : null}
        </>
      ) : null}
    </section>
  )
}
