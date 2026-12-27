// Écran Rapprochement bancaire (#159, maquette validée : vert pin,
// sable, or, titres serif, chiffres tabulaires — tokens --review-*
// de #152, en-tête du Grand livre #157/#158) : voir ce qui reste à
// traiter, comparer une ligne de relevé avec l'écriture proposée et
// décider sans quitter l'écran. Frontend uniquement : filtres
// serveur (compte, bornes inclusives, un statut), groupes et tri
// côté front, comparaison sur le mouvement du compte financier
// (débit − crédit, jamais total_xof), actions match / ignore /
// allocations existantes (jamais l'ancienne route /split), frais
// Mobile Money préservés. Le libellé et le montant importés ne sont
// jamais modifiés ; le serveur fixe le nouveau statut. Une réponse
// tardive ne remplace jamais la sélection faite depuis (génération
// de navigation, comme #158) ; un 409 explique le conflit, relit les
// données et ne réactive pas la suggestion refusée. La mutation est
// portée par l'écran, pas par le détail : invalidation, refus 409 et
// verrou par tenant/ligne survivent au démontage du panneau quand on
// change de ligne pendant l'action, la génération ne gardant que les
// effets visuels (bannière, sélection).

import { useMemo, useRef, useState } from "react"
import { useQueries, useQuery, useQueryClient } from "@tanstack/react-query"
import { Link } from "react-router-dom"
import Decimal from "decimal.js"
import {
  BookOpen,
  Check,
  ChevronDown,
  ChevronRight,
  Clock,
  Link2,
  ListChecks,
  SkipForward,
  Split,
} from "lucide-react"
import { api, callApi, isApiError } from "@/api/client"
import { useTenant } from "@/api/tenant"
import type { components } from "@/api/schema.d.ts"
import { Button } from "@/components/ui/button"
import { DateField } from "@/components/DateField.tsx"
import { cn } from "@/lib/utils"
import { formatXof, parseXof } from "@/lib/money"
import { loadTenantSettings, tenantSettingsKey } from "../settings/settingsQuery"
import { getJournalEntry, type JournalEntryView } from "../ledger/entries.ts"
import { loadFinancialAccounts, loadStatementLines, type StatementLineFilters } from "./accounts"
import { WaveSyncPanel } from "./WaveSyncPanel"
import { isActiveWaveAccount } from "./waveSync"
import {
  allocateStatementLine,
  loadPostedEntries,
  loadStatementLineAllocations,
  validateAllocations,
} from "./allocations"
import { ruleLabel, scoreToPercent } from "./rules"
import {
  STATUS_LABELS,
  dateGapDays,
  financialMovement,
  groupLines,
  signedXof,
  valueDateLabel,
  type MatchStatus,
  type StatementLine,
} from "./presentation"

type Account = components["schemas"]["FinancialAccountView"]
type Suggestion = components["schemas"]["MatchSuggestionView"]
type Action =
  | { kind: "match"; suggestionId: string }
  | { kind: "ignore" }
  | {
      kind: "allocate"
      allocations: Array<{ entry_id: string; amount_xof: string }>
      feeAmount?: string
    }

const OPERATOR_LABELS: Record<string, string> = {
  WAVE: "Wave",
  ORANGE_MONEY: "Orange Money",
  MTN_MOMO: "MTN MoMo",
  MIXX_BY_YAS: "Mixx by Yas",
  FLOOZ: "Flooz",
  MOOV_MONEY: "Moov Money",
  OTHER: "Mobile Money",
}

const ENTRY_STATUS_LABELS: Record<JournalEntryView["status"], string> = {
  POSTED: "Comptabilisée",
  PENDING_HITL: "À valider",
  DRAFT: "Brouillon",
  REJECTED: "Rejetée",
}

const BADGE_CLASSES: Record<MatchStatus, string> = {
  SUGGESTED: "bg-[var(--review-amber-bg)] text-[var(--review-gold-ink)]",
  UNMATCHED: "bg-[#f6f0e8] text-[#5c4a36]",
  MATCHED: "bg-[#e6f1e9] text-[var(--review-green-ink)]",
  IGNORED: "bg-[var(--review-tone-24)] text-[var(--review-tone-5)]",
}

function StatusBadge({ status }: { status: MatchStatus }) {
  return (
    <span
      className={cn(
        "inline-flex w-max max-w-full items-center gap-1.5 whitespace-nowrap rounded-full px-2 py-0.5 text-[10.5px] font-bold leading-snug",
        BADGE_CLASSES[status],
      )}
    >
      <span aria-hidden className="size-[5px] flex-none rounded-full bg-current" />
      {STATUS_LABELS[status]}
    </span>
  )
}

const fieldLabelClass = "grid min-w-0 gap-1 text-[11px] font-bold text-[var(--review-dim)]"
const fieldControlClass =
  "h-[37px] min-w-0 max-w-full rounded-md border border-[#e2dbd6] bg-[var(--review-panel)] px-2.5 text-[13px] font-medium text-[var(--review-ink)] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#a77823]"
const panelClass =
  "min-w-0 overflow-hidden rounded-[13px] border border-[var(--review-rule)] bg-[var(--review-panel)] shadow-[0_1px_2px_rgba(77,53,51,0.04)]"

type DetailProps = {
  tenantId: string
  line: StatementLine
  account: Account
  canWrite: boolean
  refusedSuggestionIds: ReadonlySet<string>
  busy: boolean
  onApply: (change: Action) => Promise<boolean>
}

function CandidateCard({
  line,
  account,
  suggestion,
  entry,
  entryState,
  canWrite,
  refused,
  busy,
  onMatch,
}: {
  line: StatementLine
  account: Account
  suggestion: Suggestion
  entry: JournalEntryView | undefined
  entryState: "pending" | "error" | "success"
  canWrite: boolean
  refused: boolean
  busy: boolean
  onMatch: () => void
}) {
  const movement = entry ? financialMovement(entry, account.ledger_account_code) : null
  let gap: Decimal | null = null
  try {
    gap = movement === null ? null : parseXof(line.amount_xof).minus(movement)
  } catch {
    gap = null
  }
  const days = entry ? dateGapDays(line.value_date, entry.entry_date) : null
  return (
    <article className="@container overflow-hidden rounded-[9px] border border-[var(--review-rule)]">
      <div className="flex flex-wrap items-start gap-2.5 p-3">
        <span className="grid size-[30px] flex-none place-items-center rounded-lg bg-[var(--review-green-bg)] text-[var(--review-pine)]">
          <BookOpen className="size-4" aria-hidden />
        </span>
        <div className="min-w-[150px] flex-1">
          <strong className="block break-words text-[13px] font-bold">
            {entryState === "pending"
              ? "Chargement de l'écriture candidate…"
              : entry
                ? entry.description
                : "Écriture candidate indisponible"}
          </strong>
          <p className="mt-0.5 break-all text-[11px] text-[var(--review-dim)]">
            {entry
              ? `${valueDateLabel(entry.entry_date)} · Journal ${entry.journal_code} · Écriture ${entry.id}`
              : `Écriture ${suggestion.candidate_entry_id}`}
          </p>
        </div>
        {entry && (
          <span
            className={cn(
              "inline-flex w-max items-center gap-1.5 whitespace-nowrap rounded-full px-2 py-0.5 text-[10.5px] font-bold",
              entry.status === "POSTED"
                ? "bg-[#e6f1e9] text-[var(--review-green-ink)]"
                : "bg-[var(--review-tone-24)] text-[var(--review-tone-5)]",
            )}
          >
            <span aria-hidden className="size-[5px] rounded-full bg-current" />
            {ENTRY_STATUS_LABELS[entry.status]}
          </span>
        )}
      </div>
      {/* Colonnes selon la largeur réelle de la carte : chaque cellule
          garde la place d'un montant de 12 chiffres, sinon empilement. */}
      <dl className="grid grid-cols-[repeat(auto-fit,minmax(min(100%,11rem),1fr))] gap-px border-t border-[var(--review-rule)] bg-[#f8f6f4]">
        <div className="flex min-w-0 items-baseline justify-between gap-3 bg-[#f8f6f4] px-3 py-2 shadow-[0_0_0_1px_var(--review-rule)] @min-[22rem]:block">
          <dt className="text-[10px] leading-tight text-[var(--review-dim)]">Montant du relevé</dt>
          <dd className="mt-0.5 whitespace-nowrap text-right text-sm font-bold tabular-nums">
            {signedXof(line.amount_xof)}
          </dd>
        </div>
        <div className="flex min-w-0 items-baseline justify-between gap-3 bg-[#f8f6f4] px-3 py-2 shadow-[0_0_0_1px_var(--review-rule)] @min-[22rem]:block">
          <dt className="text-[10px] leading-tight text-[var(--review-dim)]">
            Mouvement du {account.ledger_account_code}
          </dt>
          <dd className="mt-0.5 whitespace-nowrap text-right text-sm font-bold tabular-nums">
            {entryState === "pending"
              ? "…"
              : movement === null
                ? "Indisponible"
                : signedXof(movement)}
          </dd>
        </div>
        <div className="flex min-w-0 items-baseline justify-between gap-3 bg-[#f8f6f4] px-3 py-2 shadow-[0_0_0_1px_var(--review-rule)] @min-[22rem]:block">
          <dt className="text-[10px] leading-tight text-[var(--review-dim)]">Écart de montant</dt>
          <dd
            className={cn(
              "mt-0.5 whitespace-nowrap text-right text-sm font-bold tabular-nums",
              gap !== null && gap.isZero() && "text-[var(--review-green-ink)]",
            )}
          >
            {entryState === "pending" ? (
              "…"
            ) : gap === null ? (
              "Indisponible"
            ) : gap.isZero() ? (
              <>
                <Check className="mr-1 inline size-3.5" aria-hidden />
                {signedXof(gap)}
              </>
            ) : (
              signedXof(gap)
            )}
          </dd>
        </div>
      </dl>
      <div className="space-y-2.5 p-3">
        <p className="flex flex-wrap items-center gap-x-1.5 gap-y-1 rounded-md bg-[var(--review-green-bg)] px-2.5 py-1.5 text-[11px] font-semibold text-[var(--review-green-ink)]">
          <Check className="size-3.5 flex-none" aria-hidden />
          {ruleLabel(suggestion.rule_applied)} · score de règle {scoreToPercent(suggestion.score)}
          {days !== null &&
            (days === 0 ? " · même date" : ` · écart de date : ${days} jour${days > 1 ? "s" : ""}`)}
        </p>
        {entryState === "error" && (
          <p role="alert" className="text-xs text-[var(--review-red)]">
            Le détail de l'écriture candidate n'a pas pu être lu : comparaison indisponible.
          </p>
        )}
        {refused && (
          <p role="alert" className="text-xs font-semibold text-[var(--review-red)]">
            Le serveur vient de refuser cette suggestion : sa confirmation reste désactivée.
          </p>
        )}
        {canWrite && (
          <Button
            type="button"
            size="sm"
            className="bg-[var(--review-pine)] text-white hover:bg-[var(--review-pine-dark)]"
            disabled={busy || refused}
            onClick={onMatch}
          >
            <Link2 className="size-4 text-[var(--review-gold)]" aria-hidden />
            Rapprocher
          </Button>
        )}
      </div>
    </article>
  )
}

function LineDetail(props: DetailProps) {
  const { tenantId, line, account, canWrite, busy } = props
  const [amounts, setAmounts] = useState<Record<string, string>>({})
  const [fee, setFee] = useState("")
  const [allocError, setAllocError] = useState<string | null>(null)
  const [extraRows, setExtraRows] = useState<Array<{ key: string; entryId: string; amount: string }>>([])
  const [newEntryId, setNewEntryId] = useState("")
  const [rowCounter, setRowCounter] = useState(0)
  const rootKey = ["tenant", tenantId, "reconciliation"] as const
  const open = line.match_status === "UNMATCHED" || line.match_status === "SUGGESTED"
  const isMobileMoney = account.kind === "MOBILE_MONEY" && !line.is_fee
  const feeLabel = `Frais ${OPERATOR_LABELS[account.mm_operator ?? ""] ?? "Mobile Money"} (XOF)`

  const suggestions = useQuery({
    queryKey: [...rootKey, "suggestions", line.id],
    enabled: open,
    retry: false,
    queryFn: ({ signal }) =>
      callApi(
        api().GET("/tenants/{tenant_id}/match-suggestions", {
          params: { path: { tenant_id: tenantId }, query: { statement_line_id: line.id } },
          signal,
        }),
      ),
  })
  const allocations = useQuery({
    queryKey: [...rootKey, "allocations", line.id],
    retry: false,
    queryFn: ({ signal }) => loadStatementLineAllocations(tenantId, line.id, signal),
  })
  const postedEntries = useQuery({
    queryKey: [...rootKey, "posted-entries"],
    enabled: open && canWrite,
    retry: false,
    queryFn: ({ signal }) => loadPostedEntries(tenantId, signal),
  })
  // Détail des candidates à la sélection de la ligne uniquement,
  // cache par tenant et ID ; jamais pour toutes les lignes du relevé.
  const candidateIds = open
    ? (suggestions.data?.suggestions.map((suggestion) => suggestion.candidate_entry_id) ?? [])
    : line.matched_entry_id
      ? [line.matched_entry_id]
      : []
  const candidateQueries = useQueries({
    queries: candidateIds.map((entryId) => ({
      queryKey: ["tenant", tenantId, "journal-entry", entryId] as const,
      retry: false,
      queryFn: ({ signal }: { signal: AbortSignal }) => getJournalEntry(tenantId, entryId, signal),
    })),
  })
  const entryById = new Map<string, { entry?: JournalEntryView; state: "pending" | "error" | "success" }>()
  candidateIds.forEach((entryId, index) => {
    const query = candidateQueries[index]
    entryById.set(entryId, {
      entry: query?.data?.entry,
      state: query?.isPending ? "pending" : query?.isError ? "error" : "success",
    })
  })
  const matchedEntry = line.matched_entry_id ? entryById.get(line.matched_entry_id) : undefined

  // Totaux saisis (principal / frais / total) : après des frais déjà
  // séparés, le principal attendu est le montant de la ligne moins
  // ces frais, pas le montant complet.
  let enteredTotal: string | null = null
  let enteredFee: string | null = null
  let principalTarget: string | null = null
  let enteredGrandTotal: string | null = null
  let separatedFeesFormatted: string | null = null
  try {
    const lineAmount = parseXof(line.amount_xof)
    const separated = parseXof(allocations.data?.fees_xof ?? "0")
    const netLine = lineAmount.minus(separated)
    if (!separated.isZero()) separatedFeesFormatted = formatXof(separated)
    const total = [...Object.values(amounts), ...extraRows.map((row) => row.amount)].reduce(
      (sum, value) => {
        const trimmed = value.trim()
        return trimmed === "" ? sum : sum.plus(parseXof(trimmed))
      },
      new Decimal(0),
    )
    enteredTotal = formatXof(total)
    const trimmedFee = fee.trim()
    if (trimmedFee !== "") {
      const feeAmount = parseXof(trimmedFee)
      enteredFee = formatXof(feeAmount)
      const signedFee = lineAmount.isNegative() ? feeAmount.negated() : feeAmount
      principalTarget = formatXof(netLine.minus(signedFee))
      enteredGrandTotal = formatXof(total.plus(signedFee).plus(separated))
    } else {
      principalTarget = formatXof(netLine)
      enteredGrandTotal = formatXof(total.plus(separated))
    }
  } catch {
    enteredTotal = null
    enteredFee = null
    principalTarget = null
    enteredGrandTotal = null
    separatedFeesFormatted = null
  }
  let feePart: string | null = null
  if (allocations.data && allocations.data.allocations.length > 0) {
    try {
      const sum = allocations.data.allocations.reduce(
        (acc, item) => acc.plus(parseXof(item.amount_xof)),
        new Decimal(0),
      )
      const diff = parseXof(line.amount_xof).minus(sum)
      if (!diff.isZero()) feePart = formatXof(diff)
    } catch {
      feePart = null
    }
  }
  const usedEntryIds = new Set([
    ...(suggestions.data?.suggestions.map((suggestion) => suggestion.candidate_entry_id) ?? []),
    ...extraRows.map((row) => row.entryId),
  ])
  const entryLabel = (entry: JournalEntryView) =>
    `${entry.entry_date} · ${entry.description} · ${formatXof(entry.total_xof)}`

  async function apply(change: Action) {
    if (busy) return
    const ok = await props.onApply(change)
    if (ok && change.kind === "allocate") {
      setAmounts({})
      setFee("")
      setAllocError(null)
      setExtraRows([])
      setNewEntryId("")
    }
  }

  return (
    <section className={panelClass} aria-label="Détail de la ligne sélectionnée">
      <div className="border-t-2 border-[var(--review-gold)] bg-[var(--review-pine)] px-[18px] py-4 text-[#f8f5ef]">
        <div className="mb-2.5 flex flex-wrap items-center justify-between gap-2">
          <span className="text-[10.5px] font-extrabold uppercase tracking-[0.14em] text-[#f0d195]">
            Ligne du relevé{line.bank_ref ? ` · ${line.bank_ref}` : ""}
          </span>
          <StatusBadge status={line.match_status} />
        </div>
        <div className="flex flex-col items-start justify-between gap-x-3 gap-y-1 min-[480px]:flex-row">
          <h2 className="min-w-0 flex-1 break-words font-serif text-[27px] leading-[1.08] tracking-tight">
            {line.label}
          </h2>
          <span className="whitespace-nowrap text-xl font-bold tabular-nums">
            {signedXof(line.amount_xof)}
          </span>
        </div>
        <p className="mt-1.5 text-[11px] text-[#d9e5dc]">
          <time dateTime={line.value_date}>Valeur au {valueDateLabel(line.value_date)}</time>
          {" · "}
          {account.label} ({account.ledger_account_code})
          {line.is_fee ? " · Frais Mobile Money" : ""}
        </p>
      </div>

      <div className="space-y-3 p-4 sm:p-[18px]">
        {open ? (
          <>
            <div className="flex flex-wrap items-baseline justify-between gap-2">
              <h3 className="font-serif text-[25px] leading-[1.1] tracking-tight">
                {(suggestions.data?.suggestions.length ?? 0) > 1
                  ? "Écritures proposées"
                  : "Écriture proposée"}
              </h3>
              {suggestions.data && (
                <span className="text-[11px] text-[var(--review-soft)]">
                  {suggestions.data.suggestions.length} suggestion
                  {suggestions.data.suggestions.length > 1 ? "s" : ""}
                </span>
              )}
            </div>
            {suggestions.isPending ? (
              <p role="status" className="text-sm text-[var(--review-dim)]">
                Chargement des suggestions…
              </p>
            ) : suggestions.isError ? (
              <div role="alert" className="space-y-2 text-sm text-[var(--review-red)]">
                <p>{suggestions.error.message}</p>
                <Button type="button" size="sm" variant="outline" onClick={() => void suggestions.refetch()}>
                  Réessayer
                </Button>
              </div>
            ) : suggestions.data.suggestions.length === 0 ? (
              <p className="text-sm text-[var(--review-dim)]">
                Aucune écriture comptabilisée proposée pour cette ligne.
              </p>
            ) : (
              <div className="space-y-3">
                {suggestions.data.suggestions.map((suggestion) => {
                  const candidate = entryById.get(suggestion.candidate_entry_id)
                  return (
                    <CandidateCard
                      key={suggestion.id}
                      line={line}
                      account={account}
                      suggestion={suggestion}
                      entry={candidate?.entry}
                      entryState={candidate?.state ?? "pending"}
                      canWrite={canWrite}
                      refused={props.refusedSuggestionIds.has(suggestion.id)}
                      busy={busy}
                      onMatch={() => apply({ kind: "match", suggestionId: suggestion.id })}
                    />
                  )
                })}
              </div>
            )}
            {canWrite ? (
              <>
                <div className="flex flex-wrap gap-2">
                  <Button
                    type="button"
                    size="sm"
                    variant="outline"
                    disabled={busy}
                    onClick={() => apply({ kind: "ignore" })}
                  >
                    <SkipForward className="size-4" aria-hidden />
                    Ignorer cette ligne
                  </Button>
                </div>
                <p className="text-[11px] text-[var(--review-soft)]">
                  Le rapprochement associe la ligne à l'écriture sans modifier le montant importé.
                </p>
              </>
            ) : (
              <p className="text-sm text-[var(--review-dim)]">
                Lecture seule : les actions demandent le scope hitl.
              </p>
            )}
          </>
        ) : (
          <div className="space-y-3">
            <div className="flex flex-wrap items-baseline justify-between gap-2">
              <h3 className="font-serif text-[25px] leading-[1.1] tracking-tight">
                {line.match_status === "MATCHED" ? "Écriture liée" : "Ligne ignorée"}
              </h3>
              <span className="text-[11px] text-[var(--review-soft)]">Consultation uniquement</span>
            </div>
            {line.match_status === "MATCHED" && line.matched_entry_id && (
              matchedEntry?.state === "pending" ? (
                <p role="status" className="text-sm text-[var(--review-dim)]">
                  Chargement de l'écriture liée…
                </p>
              ) : matchedEntry?.entry ? (
                <article className="overflow-hidden rounded-[9px] border border-[var(--review-rule)]">
                  <div className="flex flex-wrap items-start gap-2.5 p-3">
                    <span className="grid size-[30px] flex-none place-items-center rounded-lg bg-[var(--review-green-bg)] text-[var(--review-pine)]">
                      <BookOpen className="size-4" aria-hidden />
                    </span>
                    <div className="min-w-0 flex-1">
                      <strong className="block break-words text-[13px] font-bold">
                        {matchedEntry.entry.description}
                      </strong>
                      <p className="mt-0.5 break-all text-[11px] text-[var(--review-dim)]">
                        {valueDateLabel(matchedEntry.entry.entry_date)} · Journal{" "}
                        {matchedEntry.entry.journal_code} · Écriture {matchedEntry.entry.id}
                      </p>
                    </div>
                    <span className="inline-flex w-max items-center gap-1.5 whitespace-nowrap rounded-full bg-[#e6f1e9] px-2 py-0.5 text-[10.5px] font-bold text-[var(--review-green-ink)]">
                      <span aria-hidden className="size-[5px] rounded-full bg-current" />
                      {ENTRY_STATUS_LABELS[matchedEntry.entry.status]}
                    </span>
                  </div>
                </article>
              ) : (
                <p className="break-all text-sm text-[var(--review-dim)]">
                  Écriture liée {line.matched_entry_id} (détail indisponible).
                </p>
              )
            )}
            {allocations.isPending ? (
              <p role="status" className="text-sm text-[var(--review-dim)]">
                Chargement de la ventilation…
              </p>
            ) : allocations.isError ? (
              <p role="alert" className="text-sm text-[var(--review-red)]">
                {allocations.error.message}
              </p>
            ) : allocations.data.allocations.length > 0 ? (
              <div className="space-y-1.5">
                <p className="text-sm font-semibold">
                  Répartie sur {allocations.data.allocations.length} écriture
                  {allocations.data.allocations.length > 1 ? "s" : ""}
                  {feePart ? " + frais" : ""} :
                </p>
                <ul className="space-y-1 text-sm">
                  {allocations.data.allocations.map((allocation) => (
                    <li key={allocation.entry_id} className="flex justify-between gap-3">
                      <span className="min-w-0 break-all text-[var(--review-dim)]">
                        Écriture {allocation.entry_id}
                      </span>
                      <span className="whitespace-nowrap font-semibold tabular-nums">
                        {signedXof(allocation.amount_xof)}
                      </span>
                    </li>
                  ))}
                </ul>
                {feePart && (
                  <p className="text-sm">
                    dont frais Mobile Money :{" "}
                    <span className="font-semibold tabular-nums">{feePart}</span> (ligne de frais
                    à rapprocher séparément).
                  </p>
                )}
                <p className="text-xs text-[var(--review-soft)]">
                  Ligne importée : {signedXof(line.amount_xof)} (inchangée).
                </p>
              </div>
            ) : (
              line.match_status === "IGNORED" && (
                <p className="text-sm text-[var(--review-dim)]">
                  Cette ligne a été ignorée ; aucune écriture ne lui est associée.
                </p>
              )
            )}
          </div>
        )}
      </div>

      {open && canWrite && suggestions.data && (
        <details className="group border-t border-[var(--review-rule)] bg-[#f8f6f4]">
          <summary className="flex cursor-pointer list-none items-center justify-between gap-2 px-[18px] py-3 text-xs font-bold text-[var(--review-pine)] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#a77823] [&::-webkit-details-marker]:hidden">
            <span className="flex items-center gap-2">
              <Split className="size-4" aria-hidden />
              Répartir le montant
            </span>
            <ChevronDown className="size-4 transition-transform group-open:rotate-180" aria-hidden />
          </summary>
          <form
            className="space-y-3 px-[18px] pb-4"
            onSubmit={(event) => {
              event.preventDefault()
              if (busy) return
              const inputs = [
                ...suggestions.data.suggestions.map((suggestion) => ({
                  entryId: suggestion.candidate_entry_id,
                  amount: amounts[suggestion.id] ?? "",
                })),
                ...extraRows.map((row) => ({ entryId: row.entryId, amount: row.amount })),
              ]
              const result = validateAllocations(
                line.amount_xof,
                inputs,
                isMobileMoney ? fee : "",
                allocations.data?.fees_xof ?? "0",
              )
              setAllocError(result.ok ? null : result.error)
              if (result.ok)
                apply({ kind: "allocate", allocations: result.allocations, feeAmount: result.fee_amount })
            }}
          >
            <p className="text-xs text-[var(--review-dim)]">
              Ventilez {signedXof(line.amount_xof)} sur plusieurs écritures comptabilisées. La
              ligne importée reste inchangée ; la somme doit correspondre exactement au montant de
              la ligne{isMobileMoney ? " (principal + frais)" : ""}.
            </p>
            {suggestions.data.suggestions.length === 0 && (
              <p className="text-xs text-[var(--review-dim)]">
                Aucune suggestion pour cette ligne : choisissez les écritures à ventiler.
              </p>
            )}
            {suggestions.data.suggestions.map((suggestion) => {
              const candidate = entryById.get(suggestion.candidate_entry_id)?.entry
              return (
                <label key={suggestion.id} className="grid gap-1 text-sm">
                  <span>
                    {candidate ? candidate.description : `${ruleLabel(suggestion.rule_applied)} · ${scoreToPercent(suggestion.score)}`}
                    <span className="block break-all text-xs text-[var(--review-dim)]">
                      Écriture {suggestion.candidate_entry_id}
                    </span>
                  </span>
                  <input
                    className={fieldControlClass}
                    inputMode="numeric"
                    value={amounts[suggestion.id] ?? ""}
                    aria-invalid={Boolean(allocError)}
                    onChange={(event) => {
                      setAmounts((current) => ({ ...current, [suggestion.id]: event.target.value }))
                      setAllocError(null)
                    }}
                  />
                </label>
              )
            })}
            {extraRows.map((row) => {
              const entry = postedEntries.data?.entries.find((item) => item.id === row.entryId)
              return (
                <label key={row.key} className="grid gap-1 text-sm">
                  <span>
                    Écriture choisie
                    <span className="block break-all text-xs text-[var(--review-dim)]">
                      {entry ? entryLabel(entry) : `Écriture ${row.entryId}`}
                    </span>
                  </span>
                  <span className="flex gap-2">
                    <input
                      className={cn(fieldControlClass, "w-full")}
                      inputMode="numeric"
                      value={row.amount}
                      aria-invalid={Boolean(allocError)}
                      onChange={(event) => {
                        setExtraRows((current) =>
                          current.map((item) =>
                            item.key === row.key ? { ...item, amount: event.target.value } : item,
                          ),
                        )
                        setAllocError(null)
                      }}
                    />
                    <Button
                      type="button"
                      size="sm"
                      variant="ghost"
                      onClick={() =>
                        setExtraRows((current) => current.filter((item) => item.key !== row.key))
                      }
                    >
                      Retirer
                    </Button>
                  </span>
                </label>
              )
            })}
            <label className="grid gap-1 text-sm">
              <span>Ajouter une écriture comptabilisée</span>
              <span className="flex gap-2">
                <select
                  className={cn(fieldControlClass, "w-full")}
                  value={newEntryId}
                  disabled={postedEntries.isPending}
                  onChange={(event) => setNewEntryId(event.target.value)}
                >
                  <option value="">
                    {postedEntries.isPending ? "Chargement des écritures…" : "Choisir une écriture"}
                  </option>
                  {postedEntries.data?.entries
                    .filter((entry) => !usedEntryIds.has(entry.id))
                    .map((entry) => (
                      <option key={entry.id} value={entry.id}>
                        {entryLabel(entry)}
                      </option>
                    ))}
                </select>
                <Button
                  type="button"
                  size="sm"
                  variant="outline"
                  disabled={newEntryId === "" || busy}
                  onClick={() => {
                    setExtraRows((current) => [
                      ...current,
                      { key: `row-${rowCounter}`, entryId: newEntryId, amount: "" },
                    ])
                    setRowCounter((current) => current + 1)
                    setNewEntryId("")
                  }}
                >
                  Ajouter
                </Button>
              </span>
            </label>
            <p className="text-xs text-[var(--review-soft)]">
              Au plus 50 écritures comptabilisées sont proposées dans ce sélecteur ; cette liste
              n'est pas exhaustive.
            </p>
            {postedEntries.isError && (
              <p role="alert" className="text-sm text-[var(--review-red)]">
                {postedEntries.error.message}
              </p>
            )}
            {isMobileMoney && separatedFeesFormatted !== null && (
              <p className="text-xs text-[var(--review-dim)]">
                Frais déjà séparés : {separatedFeesFormatted} — le principal restant est de{" "}
                {principalTarget ?? "—"} ; une seconde séparation des frais est refusée.
              </p>
            )}
            {isMobileMoney && separatedFeesFormatted === null && (
              <>
                <label className="grid gap-1 text-sm">
                  <span>{feeLabel}</span>
                  <input
                    className={fieldControlClass}
                    inputMode="numeric"
                    value={fee}
                    aria-invalid={Boolean(allocError)}
                    onChange={(event) => {
                      setFee(event.target.value)
                      setAllocError(null)
                    }}
                  />
                </label>
                <p className="text-xs text-[var(--review-dim)]">
                  Le principal (55x) et les frais (6317) restent séparés : les frais créent une
                  ligne à rapprocher. Principal + frais = montant importé.
                </p>
              </>
            )}
            <p className="text-xs text-[var(--review-dim)]">
              Principal saisi : {enteredTotal ?? "—"} / {principalTarget ?? "—"}
              {isMobileMoney && (
                <>
                  {" "}
                  · Frais : {enteredFee ?? "—"}
                  {separatedFeesFormatted !== null && <> · Déjà séparés : {separatedFeesFormatted}</>}
                  {" "}
                  · Total : {enteredGrandTotal ?? "—"} / {formatXof(line.amount_xof)}
                </>
              )}
            </p>
            {allocError && (
              <p role="alert" className="text-sm text-[var(--review-red)]">
                {allocError}
              </p>
            )}
            <Button type="submit" size="sm" variant="outline" disabled={busy}>
              Répartir
            </Button>
          </form>
        </details>
      )}
    </section>
  )
}

function Reconciliation({ tenantId, canWrite }: { tenantId: string; canWrite: boolean }) {
  const [accountId, setAccountId] = useState("")
  const [from, setFrom] = useState("")
  const [to, setTo] = useState("")
  const [status, setStatus] = useState<MatchStatus | "">("")
  const [selectedLineId, setSelectedLineId] = useState<string | null>(null)
  const [notice, setNotice] = useState<string | null>(null)
  const [conflict, setConflict] = useState<string | null>(null)
  const [refusedSuggestionIds, setRefusedSuggestionIds] = useState<ReadonlySet<string>>(new Set())
  // Verrou par tenant/ligne porté par l'écran : il survit au
  // démontage/remontage du détail (changement de ligne pendant
  // l'action, retour sur la ligne avant la réponse) et bloque tout
  // second POST sur la même ligne jusqu'à la fin de la mutation.
  const queryClient = useQueryClient()
  const pendingRef = useRef<ReadonlySet<string>>(new Set())
  const [pendingLineKeys, setPendingLineKeys] = useState<ReadonlySet<string>>(new Set())
  // Génération de navigation : incrémentée à chaque geste (compte,
  // filtre, sélection). Une réponse tardive ne réaffiche ni
  // confirmation ni conflit d'un ancien compte/tenant et ne vole
  // jamais la sélection faite depuis.
  const navigationGeneration = useRef(0)
  const navigate = () => {
    navigationGeneration.current += 1
    setNotice(null)
    setConflict(null)
    return navigationGeneration.current
  }

  const rootKey = ["tenant", tenantId, "reconciliation"] as const

  // Mutation portée par l'écran, jamais par le détail démontable :
  // invalidation et refus 409 ont lieu même si l'utilisateur a
  // changé de ligne entre-temps. La génération de navigation ne
  // garde que les effets visuels : aucune bannière ni aucun vol de
  // sélection sur la ligne affichée depuis.
  async function applyAction(line: StatementLine, change: Action): Promise<boolean> {
    const key = `${tenantId}:${line.id}`
    if (pendingRef.current.has(key)) return false
    pendingRef.current = new Set(pendingRef.current).add(key)
    setPendingLineKeys(pendingRef.current)
    const startedAt = navigationGeneration.current
    const stillCurrent = () => navigationGeneration.current === startedAt
    try {
      const client = api()
      const params = { path: { tenant_id: tenantId, line_id: line.id } }
      if (change.kind === "match") {
        await callApi(
          client.POST("/tenants/{tenant_id}/statement-lines/{line_id}/match", {
            params,
            body: { suggestion_id: change.suggestionId },
          }),
        )
      } else if (change.kind === "ignore") {
        await callApi(
          client.POST("/tenants/{tenant_id}/statement-lines/{line_id}/ignore", {
            params,
            body: {},
          }),
        )
      } else {
        await allocateStatementLine(tenantId, line.id, change.allocations, change.feeAmount)
      }
      await queryClient.invalidateQueries({ queryKey: rootKey })
      if (stillCurrent()) {
        setConflict(null)
        setNotice(
          change.kind === "match"
            ? "Ligne rapprochée."
            : change.kind === "ignore"
              ? "Ligne ignorée."
              : change.allocations.length === 0 && change.feeAmount
                ? `Frais séparés (${formatXof(change.feeAmount)}). Le principal reste à rapprocher. Ligne importée inchangée.`
                : `Montant réparti sur ${change.allocations.length} écriture${change.allocations.length > 1 ? "s" : ""}${change.feeAmount ? ` + ${formatXof(change.feeAmount)} de frais` : ""}. Ligne importée inchangée.`,
        )
      }
      return true
    } catch (error) {
      if (isApiError(error) && error.status === 409) {
        // Conflit : expliquer, relire lignes/suggestions/détail,
        // ne pas relancer la mutation ni réactiver la suggestion
        // que le serveur vient de refuser — même si le détail a été
        // démonté entre-temps.
        if (change.kind === "match")
          setRefusedSuggestionIds((current) => new Set(current).add(change.suggestionId))
        await queryClient.invalidateQueries({ queryKey: rootKey })
        await queryClient.invalidateQueries({
          queryKey: ["tenant", tenantId, "journal-entry"],
        })
        if (stillCurrent()) {
          setNotice(null)
          setConflict(
            `Conflit : le serveur a refusé cette action (${error.message}). Les lignes, suggestions et le détail ont été actualisés ; aucune action n'a été relancée.`,
          )
        }
        return false
      }
      if (stillCurrent()) {
        setNotice(null)
        setConflict(error instanceof Error ? error.message : "Action refusée.")
      }
      return false
    } finally {
      const next = new Set(pendingRef.current)
      next.delete(key)
      pendingRef.current = next
      setPendingLineKeys(next)
    }
  }

  const settings = useQuery({
    queryKey: tenantSettingsKey(tenantId),
    retry: false,
    queryFn: ({ signal }) => loadTenantSettings(tenantId, signal),
  })
  const accounts = useQuery({
    queryKey: [...rootKey, "accounts"],
    retry: false,
    queryFn: ({ signal }) => loadFinancialAccounts(tenantId, signal),
  })
  const account =
    accounts.data?.financial_accounts.find((item) => item.id === accountId) ??
    accounts.data?.financial_accounts[0]
  const invalidPeriod = from !== "" && to !== "" && from > to
  const filters: StatementLineFilters = useMemo(
    () => ({
      ...(from !== "" ? { from } : {}),
      ...(to !== "" ? { to } : {}),
      ...(status !== "" ? { match_status: status } : {}),
    }),
    [from, to, status],
  )
  const lines = useQuery({
    queryKey: [...rootKey, "lines", account?.id, filters],
    enabled: Boolean(account) && !invalidPeriod,
    retry: false,
    queryFn: ({ signal }) => {
      if (!account) throw new Error("Sélectionnez un compte financier.")
      return loadStatementLines(tenantId, account.id, signal, undefined, filters)
    },
  })
  const groups = useMemo(() => groupLines(lines.data?.lines ?? []), [lines.data])
  const total = (lines.data?.lines.length ?? 0)
  const activeLine = invalidPeriod
    ? undefined
    : lines.data?.lines.find((line) => line.id === selectedLineId)
  const days = settings.data?.reconciliation_date_window_days
  const filtersActive = from !== "" || to !== "" || status !== ""

  const renderGroup = (title: string, rows: StatementLine[], pending: boolean) =>
    rows.length === 0 ? null : (
      <section key={title} aria-label={title}>
        <div
          className={cn(
            "flex items-center justify-between gap-3 border-b border-[var(--review-rule)] px-4 py-2 text-[11px] font-bold",
            pending
              ? "bg-[#fbf8f2] text-[var(--review-gold-ink)]"
              : "text-[var(--review-dim)]",
          )}
        >
          <span>{title}</span>
          <small className="font-medium">
            {rows.length} ligne{rows.length > 1 ? "s" : ""}
          </small>
        </div>
        <ul className="divide-y divide-[var(--review-rule)]">
          {rows.map((line) => (
            <li key={line.id}>
              <button
                type="button"
                aria-pressed={line.id === activeLine?.id}
                onClick={() => {
                  navigate()
                  setSelectedLineId(line.id)
                }}
                className={cn(
                  "relative grid w-full grid-cols-[minmax(0,1fr)_auto_14px] items-center gap-x-2.5 px-4 py-3 text-left hover:bg-[#f8faf8] focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-[#a77823] lg:grid-cols-[103px_minmax(0,1fr)_auto_auto_14px]",
                  line.id === activeLine?.id &&
                    "bg-[#edf4ef] before:absolute before:inset-y-0 before:left-0 before:w-[3px] before:bg-[#b79148]",
                )}
              >
                <time
                  dateTime={line.value_date}
                  className="hidden whitespace-nowrap text-xs text-[var(--review-dim)] lg:block"
                >
                  {valueDateLabel(line.value_date)}
                </time>
                <span className="min-w-0">
                  <time
                    dateTime={line.value_date}
                    aria-hidden
                    className="block whitespace-nowrap text-[11px] text-[var(--review-dim)] lg:hidden"
                  >
                    {valueDateLabel(line.value_date)}
                  </time>
                  <span className="block break-words text-[13px] font-bold leading-snug">
                    {line.label}
                  </span>
                  {(line.bank_ref || line.is_fee) && (
                    <span className="mt-0.5 block break-all text-[11px] text-[var(--review-soft)]">
                      {line.bank_ref ? `Réf. ${line.bank_ref}` : ""}
                      {line.bank_ref && line.is_fee ? " · " : ""}
                      {line.is_fee ? "Frais Mobile Money" : ""}
                    </span>
                  )}
                </span>
                <span className="whitespace-nowrap text-right text-[13px] font-bold tabular-nums">
                  {signedXof(line.amount_xof)}
                </span>
                <span className="col-start-2 justify-self-end lg:col-start-auto">
                  <StatusBadge status={line.match_status} />
                </span>
                <ChevronRight
                  className="row-span-2 size-3.5 text-[var(--review-green-ink)] lg:row-span-1"
                  aria-hidden
                />
              </button>
            </li>
          ))}
        </ul>
      </section>
    )

  return (
    <div className="hitl-review space-y-[18px] !rounded-none !bg-transparent !p-0">
      <section className="flex flex-wrap items-end justify-between gap-5">
        <div>
          <p className="text-[10.5px] font-extrabold uppercase tracking-[0.14em] text-[var(--review-gold-ink)]">
            Espace comptable
          </p>
          <h1 className="review-title mt-1 text-[44px] leading-[1.03] tracking-tight sm:text-[55px]">
            Rapprochement bancaire
          </h1>
          <p className="mt-2 max-w-xl text-[15px] text-[var(--review-dim)]">
            Comparez le relevé aux écritures comptabilisées. Les lignes à traiter s'affichent en
            premier.
          </p>
        </div>
      </section>

      <section className={cn(panelClass, "flex flex-wrap items-end gap-3 px-4 py-3.5")} aria-label="Filtres du relevé">
        <label className={cn(fieldLabelClass, "min-w-[200px] flex-1 sm:max-w-[280px]")}>
          Compte financier
          <select
            className={fieldControlClass}
            value={account?.id ?? ""}
            disabled={!account}
            onChange={(event) => {
              navigate()
              setAccountId(event.target.value)
              setSelectedLineId(null)
            }}
          >
            {!account && <option value="">Aucun compte disponible</option>}
            {accounts.data?.financial_accounts.map((item) => (
              <option key={item.id} value={item.id}>
                {item.label} ({item.ledger_account_code})
              </option>
            ))}
          </select>
        </label>
        <DateField
          label="Du"
          value={from}
          ariaInvalid={invalidPeriod}
          onChange={(iso) => {
            navigate()
            setFrom(iso)
            setSelectedLineId(null)
          }}
          labelClassName={fieldLabelClass}
          inputClassName={fieldControlClass}
        />
        <DateField
          label="Au"
          value={to}
          ariaInvalid={invalidPeriod}
          onChange={(iso) => {
            navigate()
            setTo(iso)
            setSelectedLineId(null)
          }}
          labelClassName={fieldLabelClass}
          inputClassName={fieldControlClass}
        />
        <label className={cn(fieldLabelClass, "min-w-[150px]")}>
          Statut
          <select
            className={fieldControlClass}
            value={status}
            onChange={(event) => {
              navigate()
              setStatus(event.target.value as MatchStatus | "")
              setSelectedLineId(null)
            }}
          >
            <option value="">Tous les statuts</option>
            <option value="SUGGESTED">Suggestion</option>
            <option value="UNMATCHED">À rapprocher</option>
            <option value="MATCHED">Rapprochée</option>
            <option value="IGNORED">Ignorée</option>
          </select>
        </label>
        <p className="mb-1 flex flex-wrap items-center gap-x-2 gap-y-1 text-xs text-[var(--review-dim)] sm:ml-auto sm:border-l sm:border-[var(--review-rule)] sm:pl-4">
          <Clock className="size-4 text-[var(--review-green-ink)]" aria-hidden />
          Fenêtre de rapprochement :{" "}
          <strong>
            {days === undefined
              ? settings.isError
                ? "indisponible"
                : "chargement…"
              : `${days} jour${days > 1 ? "s" : ""}`}
          </strong>
          <span aria-hidden>·</span>
          <Link
            className="font-bold text-[var(--review-green-ink)] underline-offset-2 hover:underline"
            to="/settings"
          >
            Réglages
          </Link>
        </p>
        {invalidPeriod && (
          <p role="alert" className="w-full text-sm font-semibold text-[var(--review-red)]">
            Période inversée : la date « Du » est après la date « Au ». Aucune requête n'a été
            envoyée.
          </p>
        )}
      </section>

      {account && isActiveWaveAccount(account) && (
        <WaveSyncPanel
          key={`${tenantId}:${account.id}`}
          tenantId={tenantId}
          account={account}
          canWrite={canWrite}
          waveEnabled={settings.data?.wave_enabled}
          waveConfigured={settings.data?.wave_configured}
          onSettled={(outcome) => {
            // Succès (même partiel avec erreur de jour) : relire
            // lignes et lots, même si le compte affiché a changé.
            // Erreur 503/409/4xx : la liste affichée reste intacte,
            // seuls les lots sont relus.
            if (outcome.summary !== null) {
              void queryClient.invalidateQueries({ queryKey: rootKey })
            } else {
              void queryClient.invalidateQueries({
                queryKey: [...rootKey, "wave-batches"],
              })
            }
          }}
        />
      )}

      {notice && (
        <p
          role="status"
          className="rounded-lg border border-[#cfe0d4] bg-[var(--review-green-bg)] px-4 py-3 text-sm font-semibold text-[var(--review-green-ink)]"
        >
          {notice}
        </p>
      )}
      {conflict && (
        <p
          role="alert"
          className="rounded-lg border border-[var(--review-tone-22)] bg-[var(--review-red-bg)] px-4 py-3 text-sm font-semibold text-[var(--review-tone-8)]"
        >
          {conflict}
        </p>
      )}

      {accounts.isPending ? (
        <p role="status" className="text-sm text-[var(--review-dim)]">
          Chargement des comptes…
        </p>
      ) : accounts.isError ? (
        <div role="alert" className="space-y-2 text-sm text-[var(--review-red)]">
          <p>{accounts.error.message}</p>
          <Button type="button" size="sm" variant="outline" onClick={() => void accounts.refetch()}>
            Réessayer
          </Button>
        </div>
      ) : !account ? (
        <p className="text-sm text-[var(--review-dim)]">Aucun compte financier pour ce tenant.</p>
      ) : (
        <div className="grid items-start gap-[18px] lg:grid-cols-[minmax(0,1.37fr)_minmax(0,1fr)]">
          <section className={panelClass} aria-labelledby="statement-title">
            <div className="flex items-center gap-2.5 border-b border-[var(--review-rule)] px-4 py-3.5">
              <span className="grid size-[34px] flex-none place-items-center rounded-lg bg-[var(--review-green-bg)] text-[var(--review-pine)]">
                <ListChecks className="size-[18px]" aria-hidden />
              </span>
              <h2 id="statement-title" className="font-serif text-[22px] sm:text-[26px] leading-[1.1] tracking-tight">
                Lignes du relevé
              </h2>
              {!invalidPeriod && lines.data && (
                <span className="ml-auto whitespace-nowrap text-xs text-[var(--review-dim)]">
                  {total} ligne{total > 1 ? "s" : ""} sur la période
                </span>
              )}
            </div>
            <div
              aria-hidden
              className="hidden min-h-[33px] grid-cols-[103px_minmax(0,1fr)_auto_auto_14px] items-center gap-x-2.5 bg-[#f8f6f4] px-4 text-[10px] font-extrabold uppercase tracking-[0.065em] text-[var(--review-dim)] lg:grid"
            >
              <span>Date de valeur</span>
              <span>Libellé bancaire</span>
              <span className="text-right">Montant · XOF</span>
              <span>Statut</span>
              <span />
            </div>
            {invalidPeriod ? (
              <p className="px-4 py-6 text-sm text-[var(--review-dim)]">
                Corrigez la période pour afficher les lignes du relevé.
              </p>
            ) : lines.isPending ? (
              <p role="status" className="px-4 py-6 text-sm text-[var(--review-dim)]">
                Chargement du relevé…
              </p>
            ) : lines.isError ? (
              <div role="alert" className="space-y-2 px-4 py-6 text-sm text-[var(--review-red)]">
                <p>{lines.error.message}</p>
                <Button type="button" size="sm" variant="outline" onClick={() => void lines.refetch()}>
                  Réessayer
                </Button>
              </div>
            ) : total === 0 ? (
              <p className="px-4 py-6 text-sm text-[var(--review-dim)]">
                {filtersActive
                  ? "Aucune ligne ne correspond aux filtres."
                  : "Aucune ligne pour ce compte."}
              </p>
            ) : (
              <>
                {renderGroup("À traiter", groups.pending, true)}
                {renderGroup("Traitées", groups.processed, false)}
                <div className="flex flex-wrap justify-between gap-2 border-t border-[var(--review-rule)] px-4 py-2.5 text-[11px] text-[var(--review-soft)]">
                  <span>Lignes à traiter en premier</span>
                  <span>Date de valeur décroissante dans chaque groupe</span>
                </div>
              </>
            )}
          </section>

          {activeLine ? (
            <LineDetail
              key={`${tenantId}:${account.id}:${activeLine.id}`}
              tenantId={tenantId}
              line={activeLine}
              account={account}
              canWrite={canWrite}
              refusedSuggestionIds={refusedSuggestionIds}
              busy={pendingLineKeys.has(`${tenantId}:${activeLine.id}`)}
              onApply={(change) => applyAction(activeLine, change)}
            />
          ) : (
            <section className={panelClass} aria-label="Détail de la ligne sélectionnée">
              <div className="border-t-2 border-[var(--review-gold)] bg-[var(--review-pine)] px-[18px] py-4 text-[#f8f5ef]">
                <span className="text-[10.5px] font-extrabold uppercase tracking-[0.14em] text-[#f0d195]">
                  Ligne du relevé
                </span>
                <h2 className="mt-2 font-serif text-[27px] leading-[1.08] tracking-tight">
                  Aucune ligne sélectionnée
                </h2>
              </div>
              <p className="p-[18px] text-sm text-[var(--review-dim)]">
                Choisissez une ligne du relevé pour comparer l'écriture proposée et décider.
              </p>
            </section>
          )}
        </div>
      )}
    </div>
  )
}

export default function ReconciliationPage() {
  const tenant = useTenant()
  if (tenant.tenantId !== null) {
    return (
      <Reconciliation
        key={tenant.tenantId}
        tenantId={tenant.tenantId}
        canWrite={tenant.scopes.includes("hitl") || tenant.scopes.includes("admin")}
      />
    )
  }
  return (
    <div className="hitl-review !rounded-none !bg-transparent !p-0">
      <p className="text-[10.5px] font-extrabold uppercase tracking-[0.14em] text-[var(--review-gold-ink)]">
        Espace comptable
      </p>
      <h1 className="review-title mt-1 text-[44px] leading-[1.05] sm:text-[55px]">
        Rapprochement bancaire
      </h1>
      {tenant.isConfigured && tenant.isLoading ? (
        <p role="status" className="mt-3 text-[var(--review-dim)]">
          Vérification de la connexion…
        </p>
      ) : (
        <p className="mt-3 text-sm text-[var(--review-dim)]">
          {tenant.error?.message ?? "Connectez l'API pour afficher les relevés."}{" "}
          <Link className="font-semibold underline" to="/settings">
            Ouvrir les réglages
          </Link>
        </p>
      )}
    </div>
  )
}
