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
import { api, callApi, isApiError } from "@/api/client"
import { useTenant } from "@/api/tenant"
import type { components } from "@/api/schema.d.ts"
import { Button } from "@/components/ui/button"
import { ConfidenceBadge } from "@/components/ocr/ConfidenceBadge"
import { DocumentViewer, OcrReview } from "@/components/ocr/OcrReview"
import { ArrowLeft, Check, ChevronRight, FileText, Info, Lock, PenLine, TriangleAlert } from "lucide-react"
import { formatXof } from "@/lib/money"
import {
  formatRateBp,
  withholdingFromTaxContext,
  withholdingMotiveFromTaxContext,
} from "@/features/withholding/withholding"
import { cn } from "@/lib/utils"
import { patchThirdParty } from "@/features/third-parties/thirdParties"
import {
  parseExtraction,
  parseImputationDecision,
  parseImputationSuggestion,
  topCandidates,
} from "./extraction"
import {
  approveHitlTask,
  attachThirdPartyToTask,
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



function formatReviewAmount(value: string): string {
  return formatXof(value).replace(/ XOF$/, "").replace(/ /g, "\u00a0")
}
// Tuiles OCR étroites : espaces ordinaires pour un retour à la ligne
// entre groupes de milliers (gros montants XOF à 320 px).
function formatReviewAmountWrap(value: string): string {
  return formatXof(value).replace(/ XOF$/, "")
}
function reasonMessage(reason: HitlReason): string | null {
  if (typeof reason.detail === "string" && reason.detail !== "") return reason.detail
  if (reason.detail !== null && typeof reason.detail === "object" && "message" in reason.detail && typeof reason.detail.message === "string") return reason.detail.message
  return null
}
function provenanceFromTaxContext(taxContext: unknown) {
  if (taxContext === null || typeof taxContext !== "object") return null
  const c = taxContext as Record<string, unknown>
  return typeof c.pack_id === "string" && typeof c.pack_version === "string" && typeof c.content_hash === "string"
    ? { packId: c.pack_id, packVersion: c.pack_version, contentHash: c.content_hash }
    : null
}

type Resolution =
  | { kind: "resolution"; response: ResolutionResponse; action: "Approuvée" | "Rejetée" }
  | { kind: "correction"; response: CorrectionResponse }

export function CorrectionForm({
  taskId,
  initialLines,
  withholding,
  note,
  disabled,
  onPendingChange,
  onDone,
}: {
  taskId: string
  initialLines: JournalLineView[]
  /** Retenue TG persistée (#192), corrigeable taux/assiette/montant. */
  withholding: { rateBp: number; baseXof: string } | null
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
  const [withholdingRateBp, setWithholdingRateBp] = useState(
    withholding?.rateBp ?? 0,
  )
  const [withholdingBase, setWithholdingBase] = useState(
    withholding?.baseXof ?? "0",
  )
  const withholdingChanged =
    withholding !== null &&
    (withholdingRateBp !== withholding.rateBp ||
      withholdingBase !== withholding.baseXof)
  const [errors, setErrors] = useState<string[]>([])
  const [dirty, setDirty] = useState(false)
  const submitting = useRef(false)
  const validation = validateCorrectionLines(
      lines,
      note,
      withholdingChanged
        ? { rate_bp: withholdingRateBp, base_xof: withholdingBase }
        : null,
    )
  const summary = summarizeCorrectionLines(lines)
  const correct = useMutation({
    mutationFn: () => {
      const validation = validateCorrectionLines(
      lines,
      note,
      withholdingChanged
        ? { rate_bp: withholdingRateBp, base_xof: withholdingBase }
        : null,
    )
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
  function applyWithholding(rateBp: number, base: string) {
    if (!/^\d+$/.test(base.trim())) return
    const amount = Number(
      (BigInt(base.trim()) * BigInt(rateBp) + 5000n) / 10000n,
    )
    setDirty(true)
    setErrors([])
    setLines((current) => {
      const withholdingIndex = current.findIndex(
        (line) => line.line_role === "WITHHOLDING",
      )
      const supplierIndex = current.findIndex(
        (line) => line.line_role === "THIRD_PARTY",
      )
      if (withholdingIndex < 0 || supplierIndex < 0) return current
      const oldAmount = Number(current[withholdingIndex].credit || "0")
      return current.map((line, index) => {
        if (index === withholdingIndex)
          return { ...line, debit: "0", credit: String(amount) }
        if (index === supplierIndex)
          return {
            ...line,
            credit: String(Number(line.credit || "0") + oldAmount - amount),
          }
        return line
      })
    })
  }
  const formDisabled = disabled || correct.isPending
  return (
    <form
      className="space-y-3 rounded-lg border p-4"
      onSubmit={(event) => {
        event.preventDefault()
        if (formDisabled || submitting.current) return
        const currentValidation = validateCorrectionLines(
      lines,
      note,
      withholdingChanged
        ? { rate_bp: withholdingRateBp, base_xof: withholdingBase }
        : null,
    )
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
      {withholding !== null && (
        <fieldset className="grid gap-2 rounded-md border p-3 sm:grid-cols-2">
          <legend className="px-1 text-sm font-semibold">
            Retenue à la source (TG)
          </legend>
          <label className="grid gap-1 text-xs">
            Taux corrigé (%)
            <input
              className="min-w-0 rounded-md border bg-background px-2 py-1.5 text-sm"
              disabled={formDisabled}
              inputMode="decimal"
              value={String(withholdingRateBp / 100)}
              onChange={(event) => {
                const pct = Number(event.target.value.replace(",", "."))
                if (!Number.isFinite(pct)) return
                const rateBp = Math.round(pct * 100)
                setWithholdingRateBp(rateBp)
                applyWithholding(rateBp, withholdingBase)
              }}
            />
          </label>
          <label className="grid gap-1 text-xs">
            Assiette HT corrigée (XOF, note requise si changée)
            <input
              className="min-w-0 rounded-md border bg-background px-2 py-1.5 text-sm"
              disabled={formDisabled}
              inputMode="numeric"
              value={withholdingBase}
              onChange={(event) => {
                setWithholdingBase(event.target.value)
                applyWithholding(withholdingRateBp, event.target.value)
              }}
            />
          </label>
          <p className="text-xs text-muted-foreground sm:col-span-2">
            Le montant de la ligne de retenue et la contrepartie fournisseur
            sont rééquilibrés exactement ; la correction est auditée avec
            l'original. Une écriture déséquilibrée est refusée.
          </p>
        </fieldset>
      )}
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


// Panneau identité fiscale (#197) : situation TVA déclarée du
// dossier, fiche tiers à côté des faits de la pièce, NIF proposé
// (jamais écrit en silence : le cabinet l'enregistre ici ou dans
// l'écran Tiers).
function FiscalReviewPanel({
  taskId,
  tenantId,
  canWrite,
  fiscal,
}: {
  taskId: string
  tenantId: string
  canWrite: boolean
  fiscal: components["schemas"]["FiscalReviewDetail"] | undefined
}) {
  const queryClient = useQueryClient()
  const [pending, setPending] = useState(false)
  const [message, setMessage] = useState<string | null>(null)
  const sending = useRef(false)
  if (!fiscal) return null
  const file = fiscal.third_party_file
  const tri = (value: boolean | null, yes: string, no: string) =>
    value === null ? "Inconnu" : value ? yes : no
  async function attachCandidate(thirdPartyId: string) {
    if (sending.current) return
    sending.current = true
    setPending(true)
    setMessage(null)
    try {
      const attached = await attachThirdPartyToTask(taskId, thirdPartyId)
      await queryClient.invalidateQueries({ queryKey: hitlTaskKey(taskId) })
      await queryClient.invalidateQueries({ queryKey: hitlTasksKey })
      setMessage(
        attached.withholding_recomputed
          ? `Fiche rattachée, retenue recalculée : ${formatXof(attached.total_withholding_xof)}. Vous pouvez approuver.`
          : "Fiche rattachée. Vous pouvez approuver.",
      )
    } catch (error) {
      setMessage(
        error instanceof Error ? error.message : "Rattachement impossible",
      )
    } finally {
      sending.current = false
      setPending(false)
    }
  }
  async function applyProposedTaxId() {
    if (!file || !fiscal?.proposed_tax_id || sending.current) return
    sending.current = true
    setPending(true)
    setMessage(null)
    try {
      await patchThirdParty(tenantId, file.id, { tax_id: fiscal.proposed_tax_id })
      await queryClient.invalidateQueries({ queryKey: hitlTaskKey(taskId) })
      setMessage("NIF enregistré sur la fiche tiers.")
    } catch (error) {
      setMessage(
        error instanceof Error ? error.message : "Enregistrement impossible",
      )
    } finally {
      sending.current = false
      setPending(false)
    }
  }
  return (
    <section
      aria-labelledby="fiscal-review-heading"
      className="rounded-lg border border-[var(--review-rule)] bg-[#faf6f2] p-3 text-sm"
    >
      <h4 id="fiscal-review-heading" className="font-semibold">
        Identité fiscale
      </h4>
      <dl className="mt-2 grid grid-cols-1 gap-x-4 gap-y-2 min-[420px]:grid-cols-2">
        <div className="min-w-0">
          <dt className="text-xs text-[var(--review-dim)]">Situation TVA du dossier</dt>
          <dd className="font-bold [overflow-wrap:anywhere]">
            {fiscal.tenant_vat_liable_label === "non déclarée"
              ? "Non déclarée"
              : fiscal.tenant_vat_liable_label === "assujetti"
                ? "Assujetti"
                : "Non assujetti"}
            {fiscal.tenant_tax_id ? ` · NIF ${fiscal.tenant_tax_id}` : ""}
          </dd>
        </div>
        <div className="min-w-0">
          <dt className="text-xs text-[var(--review-dim)]">Pièce</dt>
          <dd className="font-bold [overflow-wrap:anywhere]">
            {fiscal.document_supplier_name ?? "Fournisseur non lu"}
            {fiscal.document_tax_ids.length > 0
              ? ` · NIF ${fiscal.document_tax_ids.join(", ")}`
              : " · sans NIF"}
          </dd>
        </div>
        {file ? (
          <>
            <div className="min-w-0">
              <dt className="text-xs text-[var(--review-dim)]">Fiche tiers</dt>
              <dd className="font-bold [overflow-wrap:anywhere]">
                {file.name}
                {file.tax_id ? ` · NIF ${file.tax_id}` : " · sans NIF"}
              </dd>
            </div>
            <div className="min-w-0">
              <dt className="text-xs text-[var(--review-dim)]">
                Résidence · retenue · attestation
              </dt>
              <dd className="font-bold [overflow-wrap:anywhere]">
                {tri(file.is_resident, "Résident", "Non-résident")}
                {" · "}
                {tri(file.withholding_subject, "Assujetti retenue", "Non assujetti retenue")}
                {" · "}
                {file.attestation_ref
                  ? `${file.attestation_ref}${file.attestation_expiry ? ` jusqu'au ${file.attestation_expiry}` : ""}`
                  : "Attestation non renseignée"}
              </dd>
            </div>
          </>
        ) : (
          <div className="min-w-0">
            <dt className="text-xs text-[var(--review-dim)]">Fiche tiers</dt>
            <dd className="font-bold">
              {fiscal.ambiguous_third_party_ids.length > 1
                ? "Plusieurs fiches correspondent : choisissez ci-dessous, approbation bloquée avant"
                : "Aucune fiche liée"}
            </dd>
          </div>
        )}
      </dl>
      {fiscal.ambiguous_third_parties.length > 1 && !file ? (
        <div className="mt-3 space-y-2">
          <p className="font-semibold">
            Quelle fiche correspond à cette pièce ?
          </p>
          <ul className="space-y-2">
            {fiscal.ambiguous_third_parties.map((candidate) => (
              <li
                key={candidate.id}
                className="flex flex-wrap items-center gap-3 rounded-md border border-[#cbbfae] bg-white p-2"
              >
                <span className="min-w-0 flex-1 [overflow-wrap:anywhere]">
                  <strong>{candidate.name}</strong>
                  {candidate.tax_id ? ` · NIF ${candidate.tax_id}` : " · sans NIF"}
                  {" · "}
                  {tri(candidate.is_resident, "Résident", "Non-résident")}
                  {" · "}
                  {tri(
                    candidate.withholding_subject,
                    "Assujetti retenue",
                    "Non assujetti retenue",
                  )}
                  {candidate.attestation_ref
                    ? ` · ${candidate.attestation_ref}${candidate.attestation_expiry ? ` jusqu'au ${candidate.attestation_expiry}` : ""}`
                    : ""}
                </span>
                {canWrite ? (
                  <button
                    type="button"
                    disabled={pending}
                    onClick={() => void attachCandidate(candidate.id)}
                    className="rounded-lg border border-[#cbbfae] bg-[#faf6f2] px-3 py-2 text-sm font-bold focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#a77823] disabled:opacity-50"
                  >
                    {pending ? "Rattachement…" : "Rattacher cette fiche"}
                  </button>
                ) : null}
              </li>
            ))}
          </ul>
          <p className="text-xs text-[var(--review-dim)]">
            Le rattachement recalcule la retenue avec les marquages de la
            fiche choisie. Sans choix, approuver perdrait la retenue et
            l'attestation : c'est bloqué.
          </p>
        </div>
      ) : null}
      {fiscal.proposed_tax_id && file && !file.tax_id ? (
        <div className="mt-3 flex flex-wrap items-center gap-3">
          <p className="min-w-0">
            NIF proposé par la pièce :{" "}
            <strong className="[overflow-wrap:anywhere]">{fiscal.proposed_tax_id}</strong>
            {" "}(non enregistré sur la fiche)
          </p>
          {canWrite ? (
            <button
              type="button"
              disabled={pending}
              onClick={() => void applyProposedTaxId()}
              className="rounded-lg border border-[#cbbfae] bg-white px-3 py-2 text-sm font-bold focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#a77823] disabled:opacity-50"
            >
              {pending ? "Enregistrement…" : "Enregistrer ce NIF sur la fiche"}
            </button>
          ) : null}
        </div>
      ) : null}
      {message ? (
        <p role="status" className="mt-2 font-semibold">
          {message}
        </p>
      ) : null}
    </section>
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
    // Dossier absent ou hors tenant (#155) : même état, sans
    // divulgation — le message backend n'est pas affiché.
    const unavailable =
      isApiError(detail.error) && detail.error.status === 404
    return (
      <div className="hitl-review space-y-3">
        <Button type="button" variant="outline" size="sm" onClick={onBack}>
          Retour à la file
        </Button>
        {unavailable ? (
          <section className="review-panel px-5 py-8">
            <h2 className="review-title text-2xl">Dossier indisponible</h2>
            <p className="mt-2 text-sm text-[var(--review-dim)]">
              Ce dossier n’est pas accessible depuis ce tenant. Revenez à
              la file de revue pour choisir un dossier en attente.
            </p>
          </section>
        ) : (
          <p role="alert" className="text-sm text-destructive">
            {detail.error.message}
          </p>
        )}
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
  const ambiguousUnresolved =
    (data.fiscal_identity?.ambiguous_third_party_ids.length ?? 0) > 0 &&
    !data.fiscal_identity?.third_party_file
  const approveDisabled =
    actionsDisabled || !extractionState.approvable || ambiguousUnresolved
  function submitResolution(action: "approve" | "reject") {
    if (resolving.current) return
    if (action === "approve" && approveDisabled) return
    if (action === "reject" && !isOpen && !isBlocked) return
    if (!canWrite || busy) return
    resolving.current = true
    resolve.mutate(action)
  }
  const resolved = detail.data.task
  const extractionView = extraction.ok ? extraction.data : null
  const provenance =
    extractionView?.packProvenance ??
    provenanceFromTaxContext(data.entry?.tax_context)
  const withholdingView = withholdingFromTaxContext(data.entry?.tax_context)
  const withholdingMotive = withholdingMotiveFromTaxContext(
    data.entry?.tax_context,
  )
  const airsiRatePct =
    extractionView?.lines.find((line) => line.airsiRatePct !== null)
      ?.airsiRatePct ?? null
  const vatRatePct =
    extractionView?.lines.find((line) => line.vatRatePct !== null)
      ?.vatRatePct ?? null
  const title =
    extractionView?.supplierName ??
    data.entry?.description ??
    (isBlocked ? "Facture fournisseur" : "Revue comptable")
  const statusLabel = isBlocked
    ? "Bloqué"
    : isPosted
      ? "Comptabilisée"
      : isOpen
        ? "À valider"
        : data.task.status
  const statusCode = isBlocked
    ? "BLOCKED"
    : (data.entry?.status ?? data.task.status)
  const expertNotes = [...new Set(proposal?.hitl_warnings ?? [])]
  const expertNoteSet = new Set(expertNotes.map((note) => note.trim()))
  // Format réel backend : HUMAN_VALIDATION_REQUIRED arrive en
  // BLOCKING sur un dossier approuvable, et la note AIRSI est à la
  // fois hitl_warnings et motif UNVERIFIED_TAX_RULE WARNING.
  // Validation humaine affichée une fois, neutre (en-tête décision) ;
  // note experte seulement dans son bandeau vert. Les autres
  // avertissements restent visibles.
  const blockingReasons = data.reasons.filter(
    (reason) =>
      reason.severity === "BLOCKING" &&
      (isBlocked || reason.reason_code !== "HUMAN_VALIDATION_REQUIRED"),
  )
  const warningReasons = data.reasons.filter((reason) => {
    if (reason.severity === "BLOCKING") return false
    const message = reasonMessage(reason)?.trim()
    return !(message && expertNoteSet.has(message))
  })
  const facts = extractionView
    ? [
        {
          label: "Montant HT",
          value:
            extractionView.totals.totalHt === null
              ? "—"
              : formatReviewAmountWrap(String(extractionView.totals.totalHt)),
          unit: "XOF",
        },
        {
          label: vatRatePct === null ? "TVA" : `TVA à ${vatRatePct} %`,
          value:
            extractionView.totals.totalVat === null
              ? "—"
              : formatReviewAmountWrap(String(extractionView.totals.totalVat)),
          unit: "XOF",
        },
        {
          label: "Montant TTC",
          value:
            extractionView.totals.totalTtc === null
              ? "—"
              : formatReviewAmountWrap(String(extractionView.totals.totalTtc)),
          unit: "XOF",
        },
        ...(airsiRatePct === null
          ? []
          : [
              {
                label: "AIRSI imprimé",
                value: String(airsiRatePct),
                unit: "%",
              },
            ]),
      ]
    : []
  return (
    <div className="hitl-review space-y-4">
      <div className="flex flex-wrap items-center gap-2 text-sm text-[var(--review-soft)]">
        <button
          type="button"
          onClick={onBack}
          className="inline-flex items-center gap-2 font-semibold text-[var(--review-pine)]"
        >
          <ArrowLeft className="size-4" aria-hidden /> File de revue
        </button>
        <ChevronRight className="size-3.5" aria-hidden />
        <span>Revue d’une facture</span>
        <span className="ml-auto hidden sm:block">
          <ConfidenceBadge
            confidenceBp={data.entry?.confidence_bp}
            thresholdBp={thresholdBp}
            confirmed={isPosted}
          />
        </span>
      </div>
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="min-w-0">
          <h2 className="review-title text-4xl leading-tight sm:text-5xl">
            {title}
          </h2>
          <p className="mt-2 text-sm font-medium text-[var(--review-dim)]">
            {extractionView?.documentNumber
              ? `Facture n° ${extractionView.documentNumber}`
              : `Dossier ${data.task.id.slice(0, 8)}`}
            {" · "}
            {extractionView?.issueDate ?? data.entry?.entry_date ?? data.task.created_at.slice(0, 10)}
          </p>
        </div>
        <div className="grid justify-items-end gap-1.5">
          <span
            className={cn(
              "inline-flex items-center gap-2 rounded-full border px-3 py-1.5 text-sm font-semibold",
              isBlocked
                ? "border-[var(--review-tone-21)] bg-[var(--review-tone-34)] text-[var(--review-red)]"
                : isPosted
                  ? "border-[var(--review-tone-14)] bg-[var(--review-green-bg)] text-[var(--review-green-ink)]"
                  : "border-[var(--review-tone-18)] bg-[var(--review-amber-bg)] text-[var(--review-gold-ink)]",
            )}
          >
            {isBlocked ? (
              <Lock className="size-4" aria-hidden />
            ) : (
              <span className="size-2 rounded-full bg-current" aria-hidden />
            )}
            {statusLabel}
          </span>
          <span className="font-mono text-[11px] text-[var(--review-soft)]">
            {statusCode}
          </span>
        </div>
      </div>

      <div className="flex flex-col items-stretch gap-5 lg:grid lg:grid-cols-[minmax(0,0.865fr)_minmax(0,1fr)]">
        <section className="review-panel order-2 flex min-w-0 flex-col overflow-hidden lg:order-none" aria-labelledby="source-title">
          <header className="flex min-h-[71px] items-center justify-between gap-3 border-b border-[var(--review-rule)] px-5 py-3">
            <div className="flex items-center gap-3">
              <span className="grid size-9 place-items-center rounded-lg border border-[var(--review-tone-17)] bg-[var(--review-tone-26)] text-[var(--review-tone-3)]">
                <FileText className="size-5" aria-hidden />
              </span>
              <div>
                <h3 id="source-title" className="text-xl font-semibold">Pièce source</h3>
                <p className="text-[13px] text-[var(--review-soft)]">
                  Facture fournisseur · {document.data?.document.mime_type === "application/pdf" ? "PDF" : "pièce"}
                </p>
              </div>
            </div>
          </header>
          <div className="flex flex-1 items-center justify-center bg-[radial-gradient(ellipse_at_45%_33%,var(--review-tone-24),var(--review-tone-19))] p-3">
            {extractionState.kind === "NONE" ? (
              <p className="max-w-sm text-center text-sm text-[var(--review-dim)]">
                Tâche manuelle sans OCR : aucune extraction attendue,
                approbation et correction possibles.
              </p>
            ) : !data.task.document_id ? (
              <p className="text-sm text-[var(--review-dim)]">Aucune pièce liée à cette tâche.</p>
            ) : document.isPending ? (
              <p role="status" className="text-sm">Chargement du document…</p>
            ) : document.isError || !document.data ? (
              <p role="alert" className="text-sm text-destructive">
                Document indisponible : {document.error?.message ?? "erreur inconnue"}
              </p>
            ) : (
              <DocumentViewer
                tenantId={tenantId}
                documentId={data.task.document_id}
                mimeType={document.data.document.mime_type}
              />
            )}
          </div>
        </section>

        <section className="review-panel order-1 flex min-w-0 flex-col overflow-hidden lg:order-none" aria-labelledby="review-title">
          <header className="flex min-h-[71px] items-center border-b border-[var(--review-rule)] px-5 py-3">
            <div className="flex items-center gap-3">
              <span className="grid size-9 place-items-center rounded-lg border border-[var(--review-tone-17)] bg-[var(--review-tone-26)] text-[var(--review-tone-3)]">
                <PenLine className="size-5" aria-hidden />
              </span>
              <div>
                <h3 id="review-title" className="text-xl font-semibold">Décision comptable</h3>
                <p className="text-[13px] text-[var(--review-soft)]">
                  {isBlocked
                    ? "Validation impossible tant que le blocage persiste"
                    : isPosted
                      ? "Écriture comptabilisée, correction par extourne uniquement"
                      : "Validation humaine obligatoire"}
                </p>
              </div>
            </div>
          </header>
          <div className="flex flex-1 flex-col gap-4 px-3 pt-4 sm:px-[18px]">
            {expertNotes.map((note) => (
              <div key={note} className="flex gap-3 rounded-lg border border-[var(--review-tone-14)] border-l-[3px] border-l-[var(--review-tone-6)] bg-[var(--review-green-bg)] p-3 text-[var(--review-green-ink)]">
                <span className="grid size-8 shrink-0 place-items-center rounded-full bg-[var(--review-tone-15)] text-[var(--review-tone-4)]">
                  <Info className="size-4" aria-hidden />
                </span>
                <div className="min-w-0">
                  <h4 className="font-semibold">
                    Note experte{airsiRatePct === null ? "" : ` · AIRSI ${airsiRatePct} %`}
                  </h4>
                  <p className="mt-1 text-sm leading-relaxed">« {note} »</p>
                  <p className="mt-1 text-xs">Note non bloquante du serveur.</p>
                </div>
              </div>
            ))}
            {(isBlocked || blockingReasons.length > 0) &&
              blockingReasons.map((reason, index) => (
                <div key={`${reason.reason_code}-${index}`} role="alert" className="flex gap-3 rounded-lg border border-[var(--review-tone-22)] border-l-[3px] border-l-[var(--review-tone-12)] bg-[var(--review-red-bg)] p-3 text-[var(--review-tone-8)]">
                  <span className="grid size-8 shrink-0 place-items-center rounded-full bg-[var(--review-tone-31)] text-[var(--review-red)]">
                    <TriangleAlert className="size-4" aria-hidden />
                  </span>
                  <div className="min-w-0">
                    <h4 className="font-semibold">
                      {reason.reason_code === "VAT_ON_NON_LIABLE_TENANT"
                        ? "TVA sur un dossier déclaré non assujetti"
                        : reason.reason_code === "QUALITY_FLAGS_PRESENT"
                        ? "Qualité d’extraction insuffisante"
                        : reason.reason_code.startsWith("ACCOUNT_")
                          ? "Compte à corriger"
                          : isBlocked
                            ? "Motif de blocage"
                            : "Motif de revue bloquant"}
                    </h4>
                    {reasonMessage(reason) && (
                      <p className="mt-1 text-sm leading-relaxed [overflow-wrap:anywhere]">{reasonMessage(reason)}</p>
                    )}
                    <p className="mt-2 inline-block max-w-full rounded bg-[var(--review-tone-31)] px-1.5 py-1 font-mono text-[11px] text-[var(--review-tone-9)] [overflow-wrap:anywhere]">
                      {reason.reason_code}
                    </p>
                    {reason.policy_id && (
                      <p className="mt-1 text-xs">Politique : {reason.policy_id}</p>
                    )}
                  </div>
                </div>
              ))}
            {warningReasons.map((reason, index) => (
              <div key={`${reason.reason_code}-${index}`} className="rounded-lg border border-[var(--review-tone-18)] bg-[var(--review-amber-bg)] p-3 text-sm text-[var(--review-gold-ink)]">
                <p className="font-semibold [overflow-wrap:anywhere]">
                  {reason.reason_code === "THIRD_PARTY_FILE_MISMATCH"
                    ? "Fiche tiers différente de la pièce"
                    : reason.reason_code === "TAX_ATTESTATION_EXPIRED"
                      ? "Attestation au dossier expirée"
                      : reason.reason_code}{" "}
                  · Avertissement
                </p>
                {reasonMessage(reason) && <p className="mt-1 [overflow-wrap:anywhere]">{reasonMessage(reason)}</p>}
              </div>
            ))}
            {data.reasons.length === 0 && expertNotes.length === 0 && !isBlocked && (
              <p className="text-sm text-[var(--review-dim)]">Aucun motif enregistré.</p>
            )}
            <FiscalReviewPanel
              taskId={taskId}
              tenantId={tenantId}
              canWrite={canWrite && isOpen && !isPosted}
              fiscal={data.fiscal_identity}
            />
            {!extractionState.approvable && extractionState.kind !== "NONE" && (
              <p role="alert" className="rounded-lg border border-[var(--review-tone-22)] bg-[var(--review-red-bg)] p-3 text-sm text-[var(--review-tone-8)]">
                Extraction invalide : {extractionState.error}
              </p>
            )}
            {extractionState.kind === "V1" && !extraction.ok && (
              <p role="alert" className="text-sm text-amber-700">
                Lecture OCR v1 impossible à afficher
                {extraction.errors.length > 0 ? ` : ${extraction.errors.join(" ")}` : ""}.
                Les décisions autorisées en v1 restent inchangées.
              </p>
            )}

            {facts.length > 0 && !isBlocked && (
              <div>
                <div className="flex items-center justify-between gap-3">
                  <h4 className="text-sm font-semibold">Valeurs extraites</h4>
                  <span className="text-xs text-[var(--review-soft)]">
                    Extraction {extractionView?.version === "2" ? "V2" : "V1"}
                  </span>
                </div>
                <dl className={cn("mt-2 grid grid-cols-2 overflow-hidden rounded-lg border border-[var(--review-rule)] bg-[var(--review-tone-36)]", facts.length > 3 ? "sm:grid-cols-4" : "sm:grid-cols-3")}>
                  {facts.map((fact) => (
                    <div key={fact.label} className="min-w-0 border-[var(--review-rule)] p-3 odd:border-r sm:border-r sm:last:border-r-0">
                      <dt className="truncate text-xs text-[var(--review-dim)]">{fact.label}</dt>
                      <dd className="review-fact-value mt-1 text-base font-semibold leading-snug tracking-tight sm:text-lg">
                        {fact.value} <small className="text-[11px] font-medium text-[var(--review-soft)]">{fact.unit}</small>
                      </dd>
                    </div>
                  ))}
                </dl>
              </div>
            )}

            <div>
              <div className="flex min-h-8 flex-wrap items-center justify-between gap-2">
                <h4 className="text-lg font-semibold">
                  {proposal && !isOpen && !isBlocked ? "Écriture issue de la proposition" : "Écriture proposée"}
                </h4>
                {data.entry !== null && linesSummary.balanced && (
                  <span className="inline-flex items-center gap-1 rounded-full bg-[var(--review-tone-20)] px-2.5 py-1 text-xs font-semibold text-[var(--review-tone-1)]">
                    <Check className="size-3.5" aria-hidden />
                    {isPosted ? "Comptabilisée" : "Équilibrée"}
                  </span>
                )}
              </div>
              {proposal?.status === "REFUSED" && (
                <div className="mb-3 space-y-1 rounded-lg border border-dashed border-[var(--review-tone-13)] bg-[var(--review-tone-35)] p-4 text-sm">
                  <p className="flex items-center gap-2 font-semibold">
                    <Lock className="size-4" aria-hidden /> Aucune écriture générée
                  </p>
                  {proposal.refusals
                    .filter(
                      (refusal) =>
                        !data.reasons.some(
                          (reason) =>
                            reason.reason_code === refusal.code &&
                            reasonMessage(reason) === refusal.message,
                        ),
                    )
                    .map((refusal, index) => (
                      <p key={`${refusal.code}-${index}`} className="text-[var(--review-dim)]">
                        {refusal.line_ref ? `${refusal.line_ref} : ` : ""}{refusal.message}
                        <span className="ml-2 font-mono text-[11px] [overflow-wrap:anywhere]">{refusal.code}</span>
                      </p>
                    ))}
                </div>
              )}
              {data.entry === null ? (
                <>
                  {proposal?.status !== "REFUSED" && (
                    <div className="flex items-center gap-3 rounded-lg border border-dashed border-[var(--review-tone-13)] bg-[var(--review-tone-35)] p-4">
                      <span className="grid size-9 shrink-0 place-items-center rounded-lg bg-[var(--review-tone-27)] text-[var(--review-tone-10)]">
                        <Lock className="size-5" aria-hidden />
                      </span>
                      <div>
                        <p className="font-semibold">Aucune écriture générée</p>
                        <p className="mt-1 text-sm text-[var(--review-dim)]">
                          Aucune ligne comptable : le refus est motivé ci-dessus, aucune écriture fictive n’a été créée.
                        </p>
                      </div>
                    </div>
                  )}
                  <div className="mt-4 rounded-lg bg-[var(--review-sand)] p-4">
                    <h5 className="font-semibold">Que faire ?</h5>
                    <p className="mt-1 text-sm leading-relaxed text-[var(--review-dim)]">
                      Vérifiez la pièce source. Si elle doit être remplacée, déposez la pièce corrigée dans un nouveau dossier. Pour rejeter ce dossier, indiquez un motif.
                    </p>
                  </div>
                </>
              ) : (
                <>
                  <div className="overflow-x-auto rounded-lg border border-[var(--review-rule)]">
                    <table className="review-lines w-full table-fixed text-[11px] sm:text-sm">
                      <colgroup><col className="w-10 sm:w-20" /><col /><col className="w-[3.65rem] sm:w-28" /><col className="w-[3.65rem] sm:w-28" /></colgroup>
                      <thead>
                        <tr className="bg-[var(--review-tone-32)] text-left text-xs text-[var(--review-dim)]">
                          <th className="px-1.5 py-2 font-semibold sm:px-3"><span className="sm:hidden">Cpte</span><span className="hidden sm:inline">Compte</span></th>
                          <th className="px-1.5 py-2 font-semibold sm:px-3">Libellé</th>
                          <th className="px-1.5 py-2 text-right font-semibold sm:px-3">Débit <small>XOF</small></th>
                          <th className="px-1.5 py-2 text-right font-semibold sm:px-3">Crédit <small>XOF</small></th>
                        </tr>
                      </thead>
                      <tbody>
                        {data.lines.map((line) => {
                          const badge = proposalBadgeForLine(proposal, line)
                          return (
                            <tr key={line.line_no} className="border-t border-[var(--review-tone-23)] align-top">
                              <td className="px-1.5 py-2.5 sm:px-3">
                                <span className="rounded bg-[var(--review-tone-25)] px-1 py-1 font-mono text-[10px] sm:px-1.5 sm:text-xs font-semibold text-[var(--review-tone-5)]">{line.account_code}</span>
                              </td>
                              <td className="min-w-0 px-1.5 py-2.5 sm:px-3">
                                <span className="flex flex-wrap items-center gap-2">
                                  <span className="break-words">{line.label ?? line.line_role}</span>
                                  {badge && (
                                    <span className="hidden sm:inline-flex">
                                      <ConfidenceBadge confidenceBp={badge.confidenceBp} rank={badge.candidateRank} thresholdBp={thresholdBp} confirmed={isPosted} />
                                    </span>
                                  )}
                                </span>
                                <span className="block break-all text-[10px] text-[var(--review-soft)] sm:text-xs">{line.line_role}</span>
                              </td>
                              <td data-label="Débit" className="review-amount px-2 py-2.5 font-semibold sm:px-3">
                                {line.debit === "0" ? <span className="font-normal text-[var(--review-tone-11)]">–</span> : formatReviewAmount(line.debit)}
                              </td>
                              <td data-label="Crédit" className="review-amount px-2 py-2.5 font-semibold sm:px-3">
                                {line.credit === "0" ? <span className="font-normal text-[var(--review-tone-11)]">–</span> : formatReviewAmount(line.credit)}
                              </td>
                            </tr>
                          )
                        })}
                      </tbody>
                      <tfoot>
                        <tr className="border-t border-[var(--review-tone-16)] bg-[var(--review-tone-30)] font-semibold text-[var(--review-tone-2)]">
                          <th className="px-2 py-2.5 text-left sm:px-3" colSpan={2}>
                            Totaux{linesSummary.balanced ? "" : " · déséquilibrée"}
                          </th>
                          <td data-label="Débit" className="review-amount px-1.5 py-2.5 sm:px-3">{formatReviewAmount(linesSummary.totalDebit)}</td>
                          <td data-label="Crédit" className="review-amount px-1.5 py-2.5 sm:px-3">{formatReviewAmount(linesSummary.totalCredit)}</td>
                        </tr>
                      </tfoot>
                    </table>
                  </div>
                  {proposal?.total_airsi_xof != null && (
                    <p className="mt-2 text-[13px] text-[var(--review-dim)]">
                      Retenue AIRSI sur cet achat : <strong className="text-[var(--review-ink)]">{formatXof(proposal.total_airsi_xof).replace(/ /g, " ")}</strong>.
                    </p>
                  )}
                  {withholdingView !== null && (
                    <div
                      aria-label="Retenue à la source"
                      className="mt-3 rounded-lg border border-[var(--review-rule)] bg-[var(--review-sand)] p-4 text-sm"
                    >
                      <p className="font-semibold">
                        Retenue à la source — art.{" "}
                        {withholdingView.nature === "ART98" ? "98" : "99"} LPF
                        (Togo)
                      </p>
                      <dl className="mt-2 grid gap-1 sm:grid-cols-2">
                        <div>
                          <dt className="text-xs text-[var(--review-dim)]">Assiette HT</dt>
                          <dd className="font-semibold">{formatXof(withholdingView.base_xof)}</dd>
                        </div>
                        <div>
                          <dt className="text-xs text-[var(--review-dim)]">Taux</dt>
                          <dd className="font-semibold">{formatRateBp(withholdingView.rate_bp)}</dd>
                        </div>
                        <div>
                          <dt className="text-xs text-[var(--review-dim)]">
                            Montant retenu (compte {withholdingView.account_code})
                          </dt>
                          <dd className="font-semibold">{formatXof(withholdingView.amount_xof)}</dd>
                        </div>
                        <div>
                          <dt className="text-xs text-[var(--review-dim)]">Échéance de reversement</dt>
                          <dd className="font-semibold">{withholdingView.deadline}</dd>
                        </div>
                      </dl>
                      <p className="mt-2 text-[13px] text-[var(--review-dim)]">
                        Règle {withholdingView.rule_id} · {withholdingView.account_label}
                        {withholdingView.annexe_nominative_required
                          ? " · annexe nominative obligatoire au versement"
                          : ""}
                      </p>
                      {withholdingView.motive && (
                        <p className="mt-1 text-[13px]">{withholdingView.motive.message}</p>
                      )}
                    </div>
                  )}
                  {withholdingView === null && withholdingMotive !== null && (
                    <div
                      aria-label="Retenue à la source"
                      className="mt-3 rounded-lg border border-dashed border-[var(--review-rule)] p-4 text-sm"
                    >
                      <p className="font-semibold">Retenue à la source — aucune retenue proposée</p>
                      <p className="mt-1 text-[13px] text-[var(--review-dim)]">
                        {withholdingMotive.message}
                      </p>
                    </div>
                  )}
                  {proposal?.status === "PROPOSED" && !isOpen && data.task.status === "CORRECTED" && (
                    <p className="mt-2 text-sm text-[var(--review-dim)]">
                      Les lignes ci-dessus sont les lignes corrigées comptabilisées.
                    </p>
                  )}
                </>
              )}
            </div>

            {provenance && (
              <div className="mt-auto flex flex-wrap items-center justify-between gap-2 border-t border-[var(--review-rule)] py-3 text-xs text-[var(--review-soft)]">
                <span>
                  Pack fiscal{isBlocked ? " · extraction" : ""}{" "}
                  <strong className="text-[var(--review-dim)]">{provenance.packId}</strong>{" "}
                  <span className="rounded bg-[var(--review-tone-28)] px-1.5 py-1 font-mono text-[11px]">{provenance.packVersion}</span>
                </span>
                <details className="relative">
                  <summary className="cursor-pointer font-medium">Empreinte SHA-256</summary>
                  <code className="absolute bottom-6 right-0 z-10 max-w-[80vw] break-all rounded-lg border border-[var(--review-rule)] bg-white p-2.5 shadow">
                    {provenance.contentHash}
                  </code>
                </details>
              </div>
            )}
          </div>
        </section>
      </div>

      <section className="review-panel space-y-3 p-4" aria-labelledby="actions-title">
        <h3 id="actions-title" className="sr-only">Décision</h3>
        {!canWrite ? (
          <p className="text-sm text-[var(--review-dim)]">Lecture seule : les actions demandent le scope hitl.</p>
        ) : isBlocked ? (
          <>
            <p className="text-sm text-[var(--review-dim)]">
              Correction à la source : compte d’une ligne dans la suggestion persistée, sans modifier la pièce ni créer d’écriture. Rejouez ensuite l’évaluation.
            </p>
            <div className="flex flex-wrap gap-2">
              <label className="grid gap-1 text-sm">
                <span className="font-medium">Ligne à corriger</span>
                <input className="w-28 rounded-md border bg-background px-3 py-2" value={sourceLineRef ?? proposal?.refusals?.find((refusal) => refusal.line_ref)?.line_ref ?? "L1"} disabled={busy} onChange={(event) => setSourceLineRef(event.target.value)} />
              </label>
              <label className="grid gap-1 text-sm">
                <span className="font-medium">Compte d’achat corrigé</span>
                <input className="w-40 rounded-md border bg-background px-3 py-2" placeholder="ex. 604" value={sourceAccount} disabled={busy} onChange={(event) => setSourceAccount(event.target.value)} />
              </label>
              <Button type="button" variant="outline" className="self-end" disabled={busy || sourceAccount.trim() === ""} onClick={() => correctSource.mutate({ line_ref: sourceLineRef ?? proposal?.refusals?.find((refusal) => refusal.line_ref)?.line_ref ?? "L1", account_code: sourceAccount.trim() })}>
                {correctSource.isPending ? "Correction…" : "Corriger le compte à la source"}
              </Button>
              <Button type="button" variant="outline" className="self-end" disabled={busy} onClick={() => replay.mutate()}>
                {replay.isPending ? "Rejeu…" : "Rejouer après correction"}
              </Button>
            </div>
            {sourceCorrection && (
              <p role="status" className="text-sm">
                Compte corrigé à la source : ligne {sourceCorrection.line_ref}{" "}
                {sourceCorrection.previous_account_code ?? "non sélectionné"} → {sourceCorrection.account_code}. Rejouez l’évaluation.
              </p>
            )}
            <label className="grid gap-1 text-sm">
              <span className="font-medium">Motif de rejet (obligatoire)</span>
              <input className="rounded-md border bg-background px-3 py-2" value={note} disabled={busy} onChange={(event) => setNote(event.target.value)} />
            </label>
            <div className="flex flex-wrap items-center justify-between gap-3 border-t border-[var(--review-rule)] pt-3">
              <div className="flex items-center gap-3">
                <span className="grid size-8 place-items-center rounded-full bg-[var(--review-tone-33)] text-[var(--review-red)]"><Lock className="size-4" aria-hidden /></span>
                <div>
                  <p className="text-sm font-semibold">Approbation indisponible</p>
                  <p className="text-[13px] text-[var(--review-dim)]">Le blocage ne peut pas être levé par une approbation.</p>
                </div>
              </div>
              <div className="flex flex-wrap gap-2">
                <Button type="button" variant="ghost" className="text-[var(--review-red)]" disabled={busy || note.trim() === ""} onClick={() => submitResolution("reject")}>Rejeter</Button>
                <Button type="button" className="review-primary min-w-36" disabled>
                  <Lock className="size-4" aria-hidden /> Approuver
                </Button>
              </div>
            </div>
            {(resolve.isError || replay.isError || correctSource.isError) && (
              <p role="alert" className="text-sm text-destructive">{(resolve.error ?? replay.error ?? correctSource.error)?.message}</p>
            )}
          </>
        ) : !isOpen ? (
          <p className="text-sm text-[var(--review-dim)]">Tâche {data.task.status.toLowerCase()} : plus aucune action.</p>
        ) : (
          <>
            <label className="grid gap-1 text-sm">
              <span className="font-medium">Note de résolution (optionnel)</span>
              <input className="rounded-md border bg-background px-3 py-2" value={note} disabled={busy} onChange={(event) => setNote(event.target.value)} />
            </label>
            <div className="flex flex-wrap items-center justify-between gap-3 lg:flex-nowrap">
              <div className="flex max-w-xl items-center gap-3">
                <span className="grid size-8 place-items-center rounded-full bg-[var(--review-tone-29)] text-[var(--review-tone-7)]"><Lock className="size-4" aria-hidden /></span>
                <div>
                  <p className="text-sm font-semibold">{isPosted ? "Comptabilisée" : "Non comptabilisée"}</p>
                  <p className="text-[13px] text-[var(--review-dim)]">
                    Approuver inscrit la proposition au grand livre. Ouvrir la correction ne comptabilise pas ; soumettre une correction valide, oui.
                  </p>
                </div>
              </div>
              <div className="flex w-full flex-wrap gap-2 sm:w-auto">
                <Button type="button" variant="ghost" className="flex-1 text-[var(--review-red)] sm:flex-none" disabled={actionsDisabled} onClick={() => submitResolution("reject")}>Rejeter</Button>
                <Button type="button" variant="outline" className="flex-1 sm:flex-none" disabled={approveDisabled} onClick={() => setShowCorrect((current) => !current)}>
                  <PenLine className="size-4" aria-hidden />
                  {showCorrect ? "Masquer la correction" : "Corriger"}
                </Button>
                <Button type="button" className="review-primary min-w-36 flex-1 sm:flex-none" disabled={approveDisabled} onClick={() => submitResolution("approve")}>
                  <Check className="size-4" aria-hidden /> Approuver
                </Button>
              </div>
            </div>
            {resolve.isError && <p role="alert" className="text-sm text-destructive">{resolve.error.message}</p>}
            {showCorrect && (
              <CorrectionForm taskId={taskId} initialLines={data.lines} withholding={withholdingView ? { rateBp: withholdingView.rate_bp, baseXof: withholdingView.base_xof } : null} note={note} disabled={resolve.isPending} onPendingChange={setCorrecting} onDone={(response) => { setShowCorrect(false); setResolution({ kind: "correction", response }) }} />
            )}
          </>
        )}
      </section>

      <details className="review-panel p-4">
        <summary className="cursor-pointer font-semibold">Détail OCR et suggestions IA</summary>
        <div className="mt-4 space-y-4">
          {data.task.document_id && document.data ? (
            <OcrReview tenantId={tenantId} documentId={data.task.document_id} mimeType={document.data.document.mime_type} extraction={extractionView} thresholdBp={thresholdBp} showDocument={false} />
          ) : (
            <p className="text-sm text-[var(--review-dim)]">Aucune pièce détaillée disponible.</p>
          )}
          <section aria-labelledby="imputation-title">
            <h3 id="imputation-title" className="font-semibold">Suggestions IA</h3>
            {suggestion.ok ? (
              <div className="mt-2 space-y-3">
                <p className="flex flex-wrap items-center gap-2 text-sm">
                  <span>Modèle {suggestion.data.model ?? "non renseigné"} · confiance globale</span>
                  <ConfidenceBadge confidenceBp={suggestion.data.overallConfidenceBp} thresholdBp={thresholdBp} />
                </p>
                {suggestion.data.taxRiskFlags.some((flag) => flag !== "NONE") && (
                  <p className="text-sm text-[var(--review-dim)]">Risques fiscaux : {suggestion.data.taxRiskFlags.filter((flag) => flag !== "NONE").join(", ")}</p>
                )}
                <ul className="space-y-3">
                  {suggestion.data.lines.map((line) => (
                    <li key={line.lineRef} className="rounded-md border p-3 text-sm">
                      <p className="flex flex-wrap items-center gap-2 font-medium">
                        <span>Ligne {line.lineRef} · compte suggéré {line.selectedAccount ?? "aucun"}</span>
                        <ConfidenceBadge confidenceBp={line.confidenceBp} rank={line.candidateRank} thresholdBp={thresholdBp} />
                      </p>
                      {line.rationale && <p className="mt-1 text-[var(--review-dim)]">{line.rationale}</p>}
                      {line.candidates.length === 0 ? (
                        <p className="mt-2 text-[var(--review-dim)]">Aucun candidat Top-5 persisté pour cette ligne.</p>
                      ) : (
                        <ol className="mt-2 space-y-1">
                          {line.candidates.map((candidate) => (
                            <li key={`${line.lineRef}-${candidate.rank}-${candidate.accountCode}`} className={cn("flex flex-wrap items-baseline justify-between gap-x-3 gap-y-1 rounded-md px-2 py-1", candidate.selected && "bg-accent font-medium")}>
                              <span className="min-w-0 break-words">{candidate.rank}. {candidate.accountCode} — {candidate.label}{candidate.selected ? " (sélectionné)" : ""}</span>
                              <span className="text-xs text-[var(--review-soft)]">score recherche {formatConfidenceBp(candidate.scoreBp)}</span>
                            </li>
                          ))}
                        </ol>
                      )}
                    </li>
                  ))}
                </ul>
              </div>
            ) : data.imputation_suggestion !== null && data.imputation_suggestion !== undefined ? (
              <p role="alert" className="mt-2 text-sm text-destructive">Suggestion IA illisible : {suggestion.errors.join(" ")}</p>
            ) : null}
            {data.imputation.length > 0 && (
              <ul className="mt-3 space-y-3">
                {data.imputation.map((run) => {
                  const candidates = topCandidates(run)
                  const decision = parseImputationDecision(run.decision)
                  return (
                    <li key={`${run.line_ref}-${run.created_at}`} className="rounded-md border p-2 text-sm">
                      <p className="font-medium">Ligne {run.line_ref} · modèle {run.model} · <ConfidenceBadge confidenceBp={run.confidence_bp} thresholdBp={thresholdBp} /></p>
                      {decision.ok && decision.data.tax_risk_flags.length > 0 && (
                        <p className="text-[var(--review-dim)]">Risques fiscaux : {decision.data.tax_risk_flags.join(", ")}</p>
                      )}
                      {candidates.length === 0 ? <p className="text-[var(--review-dim)]">Aucun candidat.</p> : (
                        <ol className="mt-1 list-decimal space-y-1 pl-5">
                          {candidates.map((candidate, index) => (
                            <li key={`${candidate.accountCode ?? "none"}-${index}`}>
                              {candidate.accountCode ?? "Aucun compte convenable"}{candidate.selected ? " (sélectionné)" : ""}{" "}
                              <ConfidenceBadge confidenceBp={candidate.confidenceBp} rank={candidate.rank} thresholdBp={thresholdBp} />
                            </li>
                          ))}
                        </ol>
                      )}
                    </li>
                  )
                })}
              </ul>
            )}
            {!suggestion.ok && (data.imputation_suggestion === null || data.imputation_suggestion === undefined) && data.imputation.length === 0 && (
              <p className="mt-2 text-sm text-[var(--review-dim)]">Aucune suggestion IA pour cette tâche.</p>
            )}
          </section>
        </div>
      </details>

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
        <section className="review-panel space-y-2 p-4" aria-labelledby="audit-title">
          <h3 id="audit-title" className="font-semibold">Résumé de la résolution</h3>
          {resolution.kind === "resolution" ? (
            <p className="text-sm">Tâche {resolution.action.toLowerCase()} : écriture {resolution.response.entry_id} → {resolution.response.status}.</p>
          ) : (
            <div className="space-y-1 text-sm">
              <p>Écriture corrigée {resolution.response.entry_id} → {resolution.response.status}.</p>
              {resolution.response.reversal_entry_id && <p>Extourne créée : {resolution.response.reversal_entry_id} (l’originale n’a pas été modifiée).</p>}
              {resolution.response.replacement_entry_id && <p>Nouvelle écriture : {resolution.response.replacement_entry_id}.</p>}
            </div>
          )}
          <p className="text-sm text-[var(--review-dim)]">
            Résolu par {resolved.resolved_by ?? "—"} le {resolved.resolved_at ?? "—"}
            {resolved.resolution_note ? ` · note : ${resolved.resolution_note}` : ""}
            {tenant.actor ? ` · acteur du jeton : ${tenant.actor}` : ""}
          </p>
        </section>
      )}
      {!isOpen && (
        <section className="review-panel space-y-2 p-4" aria-labelledby="audit-entry-title">
          <h3 id="audit-entry-title" className="font-semibold">Entrée d’audit enregistrée</h3>
          {audit.isPending ? (
            <p role="status" className="text-sm">Chargement de l’entrée d’audit…</p>
          ) : audit.isError || !audit.data || audit.data.entries.length === 0 ? (
            <div className="space-y-1 text-sm">
              <p role="alert" className="font-medium">Entrée d’audit indisponible.</p>
              <p className="text-[var(--review-dim)]">La lecture de l’entrée enregistrée a échoué : ce qui suit est un résumé de la résolution, pas l’entrée d’audit.</p>
              <p className="text-[var(--review-dim)]">
                Résolu par {resolved.resolved_by ?? "—"} le {resolved.resolved_at ?? "—"}
                {resolved.resolution_note ? ` · note : ${resolved.resolution_note}` : ""}
              </p>
            </div>
          ) : (
            <ul className="space-y-2">
              {audit.data.entries.map((entry) => (
                <li key={entry.id} className="rounded-md border p-2 text-sm">
                  <p className="font-medium">{entry.action} · {entry.actor} · {entry.at}</p>
                  <p className="text-[var(--review-dim)]">Entrée {entry.id} · {entry.entity} {entry.entity_id}</p>
                </li>
              ))}
            </ul>
          )}
        </section>
      )}
    </div>
  )
}
