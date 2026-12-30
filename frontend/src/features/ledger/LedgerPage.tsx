// Écran Grand livre (#157, maquette validée : vert pin, sable, or,
// titres serif, chiffres tabulaires — tokens --review-* de #152) :
// liste à gauche, détail à droite (empilé + retour explicite sur
// mobile), filtres serveur (statut / journal / dates / tri) et
// filtres sur la page (compte / tiers / montant), saisie et
// extourne inchangées. Immuabilité : aucune écriture n'est
// modifiable ou supprimable ici — une POSTED se corrige par
// extourne + remplacement. Le frontend ne comptabilise jamais
// directement ; aucun montant n'est converti en flottant.

import { useEffect, useMemo, useRef, useState } from "react"
import { useQuery, useQueryClient } from "@tanstack/react-query"
import Decimal from "decimal.js"
import { Link } from "react-router-dom"
import {
  ArrowLeft,
  BookOpen,
  CheckCircle2,
  ChevronLeft,
  ChevronRight,
  Plus,
  RotateCcw,
  SlidersHorizontal,
} from "lucide-react"
import { Button } from "@/components/ui/button.tsx"
import { DateField } from "@/components/DateField.tsx"
import { isApiError } from "@/api/client.ts"
import { useTenant } from "@/api/tenant.ts"
import { cn } from "@/lib/utils.ts"
import { formatXof, parseXof } from "@/lib/money.ts"
import { loadAccounts, loadJournals, loadTaxRules, loadThirdParties } from "./catalogues.ts"
import {
  getJournalEntry,
  listJournalEntries,
  reverseEntry,
  type EntryStatus,
  type JournalEntryView,
  type ReversalResponse,
} from "./entries.ts"
import { EntryForm } from "./EntryForm.tsx"
import {
  clearCopilotSelection,
  publishCopilotSelection,
} from "@/components/copilot/copilotContext.ts"
import { applyEntryFilters, canReverseEntry, type DraftInput } from "./validation.ts"

const PAGE_SIZE = 100 // Plafond du serveur, la taille gouverne aussi les offsets.
const NBSP = "\u00a0"

const STATUS_LABELS: Record<EntryStatus, string> = {
  POSTED: "Comptabilisée",
  PENDING_HITL: "À valider",
  DRAFT: "Brouillon",
  REJECTED: "Rejetée",
}

const STATUS_TABS: { value: EntryStatus | ""; label: string }[] = [
  { value: "", label: "Toutes" },
  { value: "POSTED", label: "Comptabilisées" },
  { value: "PENDING_HITL", label: "À valider" },
  { value: "DRAFT", label: "Brouillons" },
  { value: "REJECTED", label: "Rejetées" },
]

const BADGE_CLASSES: Record<EntryStatus, string> = {
  POSTED: "bg-[#e5f0e9] text-[var(--review-green-ink)]",
  PENDING_HITL: "bg-[var(--review-amber-bg)] text-[var(--review-gold-ink)]",
  DRAFT: "bg-[var(--review-tone-24)] text-[var(--review-tone-5)]",
  REJECTED: "bg-[var(--review-red-bg)] text-[var(--review-red)]",
}

/** Montant XOF groupé en espaces insécables, suffixe inclus. */
function xof(value: Decimal | string): string {
  return formatXof(value).replace(/ /g, NBSP)
}

/** Montant XOF sans suffixe (en-tête de colonne déjà en XOF). */
function xofAmount(value: Decimal | string): string {
  return xof(value).replace(`${NBSP}XOF`, "")
}

const dateFormatter = new Intl.DateTimeFormat("fr-FR", {
  day: "2-digit",
  month: "short",
  year: "numeric",
  timeZone: "UTC",
})

function entryDateLabel(raw: string): string {
  const parsed = new Date(`${raw}T00:00:00Z`)
  return Number.isNaN(parsed.getTime()) ? raw : dateFormatter.format(parsed)
}

function StatusBadge({ status }: { status: EntryStatus }) {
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

function todayIso(): string {
  return new Date().toISOString().slice(0, 10)
}

function reversalReplacementDraft(entry: JournalEntryView): DraftInput {
  return {
    journal_code: entry.journal_code,
    entry_date: todayIso(),
    description: `Remplacement de l'écriture ${entry.id.slice(0, 8)} (extournée)`,
    lines: entry.lines.map((line) => ({
      account_code: line.account_code,
      side: line.debit !== "0" ? "DEBIT" : "CREDIT",
      amountRaw: line.debit !== "0" ? line.debit : line.credit,
      amount: parseXof(line.debit !== "0" ? line.debit : line.credit),
      line_role: line.line_role,
      third_party_id: line.third_party_id,
      label: line.label,
      tax_rule_id: line.tax_rule_id,
    })),
  }
}

const fieldLabelClass = "grid gap-1 text-[11px] font-bold text-[var(--review-dim)]"
const fieldControlClass =
  "min-h-[35px] min-w-0 max-w-full rounded-md border border-[var(--review-tone-19)] bg-[var(--review-panel)] px-2.5 py-1 text-xs font-medium text-[var(--review-ink)]"

function Ledger({ tenantId, canWrite }: { tenantId: string; canWrite: boolean }) {
  const queryClient = useQueryClient()

  const [statusFilter, setStatusFilter] = useState<EntryStatus | "">("")
  const [journalFilter, setJournalFilter] = useState("")
  const [fromFilter, setFromFilter] = useState("")
  const [toFilter, setToFilter] = useState("")
  const [sortOrder, setSortOrder] = useState<"desc" | "asc">("desc")
  const [accountFilter, setAccountFilter] = useState("")
  const [thirdPartyFilter, setThirdPartyFilter] = useState("")
  const [minTotal, setMinTotal] = useState("")
  const [maxTotal, setMaxTotal] = useState("")
  const [pageFiltersOpen, setPageFiltersOpen] = useState(false)
  const [offset, setOffset] = useState(0)
  const [requestedSelectedId, setRequestedSelectedId] = useState<string | null>(null)
  const [mobileDetailOpen, setMobileDetailOpen] = useState(false)
  const [reversal, setReversal] = useState<{
    original: JournalEntryView
    result: ReversalResponse
    pinned: boolean
  } | null>(null)
  // Génération de navigation (#158) : incrémentée à chaque geste
  // (sélection, filtre, tri, page). Une réponse d'extourne tardive
  // ne réépingle l'originale que si elle n'a pas bougé depuis le
  // départ du POST ; sinon confirmation/remplacement restent liés
  // à l'originale sans voler la sélection courante.
  const navigationGeneration = useRef(0)
  // Dernier clic explicite sur une ligne, avec la génération de
  // navigation au moment du clic (#158) : un clic sur la ligne déjà
  // sélectionnée par défaut vaut choix explicite, même si l'id ne
  // change pas. Toute navigation ultérieure périme ce clic.
  const lastExplicitSelection = useRef<{ id: string; generation: number } | null>(null)
  const [reversing, setReversing] = useState(false)
  const [reversalError, setReversalError] = useState<{ entryId: string; message: string } | null>(null)
  const [replacementDraft, setReplacementDraft] = useState<DraftInput | null>(null)
  const [formKey, setFormKey] = useState(0)
  const [showForm, setShowForm] = useState(false)
  const formRef = useRef<HTMLDivElement>(null)

  // Filtres serveur : « Toutes » omet status, « Date croissante »
  // omet sort (tri serveur par défaut, avant limit/offset).
  const serverFilters = useMemo(
    () => ({
      ...(statusFilter !== "" ? { status: statusFilter } : {}),
      ...(journalFilter !== "" ? { journal_code: journalFilter } : {}),
      ...(fromFilter !== "" ? { from: fromFilter } : {}),
      ...(toFilter !== "" ? { to: toFilter } : {}),
      ...(sortOrder === "desc" ? { sort: "entry_date_desc" as const } : {}),
      limit: PAGE_SIZE,
      offset,
    }),
    [statusFilter, journalFilter, fromFilter, toFilter, sortOrder, offset],
  )

  const entriesQuery = useQuery({
    queryKey: ["ledger", tenantId, serverFilters],
    queryFn: ({ signal }) => listJournalEntries(tenantId, serverFilters, signal),
    retry: false,
  })

  const accountsQuery = useQuery({
    queryKey: ["ledger", tenantId, "accounts"],
    queryFn: ({ signal }) => loadAccounts(tenantId, signal),
    retry: false,
  })

  const journalsQuery = useQuery({
    queryKey: ["ledger", tenantId, "journals"],
    queryFn: ({ signal }) => loadJournals(tenantId, signal),
    retry: false,
  })

  const thirdPartiesQuery = useQuery({
    queryKey: ["ledger", tenantId, "third-parties"],
    queryFn: ({ signal }) => loadThirdParties(tenantId, signal),
    retry: false,
  })

  const taxRulesQuery = useQuery({
    queryKey: ["ledger", tenantId, "tax-rules"],
    queryFn: ({ signal }) => loadTaxRules(tenantId, signal),
    retry: false,
  })

  const loadedEntries = useMemo(() => entriesQuery.data?.entries ?? [], [entriesQuery.data])
  const clientFilters = useMemo(
    () => ({
      ...(accountFilter !== "" ? { accountCode: accountFilter } : {}),
      ...(thirdPartyFilter !== "" ? { thirdPartyId: thirdPartyFilter } : {}),
      ...(minTotal !== "" ? { minTotalXof: new Decimal(minTotal) } : {}),
      ...(maxTotal !== "" ? { maxTotalXof: new Decimal(maxTotal) } : {}),
    }),
    [accountFilter, thirdPartyFilter, minTotal, maxTotal],
  )
  const visibleEntries = useMemo(
    () => applyEntryFilters(loadedEntries, clientFilters),
    [loadedEntries, clientFilters],
  )

  // Règle stable, dérivée au rendu : si la sélection demandée sort
  // des résultats visibles (page, filtre serveur ou filtre sur la
  // page), la première écriture visible est sélectionnée, ou
  // aucune. Jamais d'ancien détail sous une nouvelle sélection.
  // Exception extourne (#158) : après le POST, la liste rechargée
  // peut mettre l'extourne (datée du jour) en tête, voire pousser
  // l'originale hors page. La sélection reste épinglée sur
  // l'originale — détail relu par id, donc jamais périmé — pour
  // que confirmation et remplacement ne disparaissent pas. Tout
  // geste de navigation (autre écriture, filtre, tri, page)
  // lève l'épinglage via noteNavigation.
  const selectedId =
    reversal !== null && reversal.pinned
      ? reversal.original.id
      : requestedSelectedId !== null &&
          visibleEntries.some((entry) => entry.id === requestedSelectedId)
        ? requestedSelectedId
        : (visibleEntries[0]?.id ?? null)

  // Contexte Copilot (#221) : l'écriture sélectionnée est publiée
  // comme entité de l'écran, purgée au démontage.
  useEffect(() => {
    publishCopilotSelection(
      selectedId === null
        ? null
        : {
            entityType: "journal_entry",
            entityId: selectedId,
            selectedIds: [selectedId],
          },
    )
    return () => clearCopilotSelection()
  }, [selectedId])

  const detailQuery = useQuery({
    queryKey: ["ledger", tenantId, "entry", selectedId],
    queryFn: ({ signal }) =>
      selectedId === null
        ? Promise.reject(new Error("Aucune écriture sélectionnée"))
        : getJournalEntry(tenantId, selectedId, signal),
    enabled: selectedId !== null,
    retry: false,
  })


  const detailEntry =
    selectedId !== null && detailQuery.data?.entry.id === selectedId
      ? detailQuery.data.entry
      : null

  const handleSubmitted = () => {
    void queryClient.invalidateQueries({ queryKey: ["ledger", tenantId] })
  }

  const clearReversal = () => {
    setReversal(null)
    setReversalError(null)
  }

  const noteNavigation = () => {
    navigationGeneration.current += 1
    clearReversal()
  }

  const handleReverse = async (entry: JournalEntryView) => {
    if (!canWrite || reversing) return
    setReversalError(null)
    setReversal(null)
    setReversing(true)
    const generationAtStart = navigationGeneration.current
    try {
      const response = await reverseEntry(entry.id)
      // Épingler avant l'invalidation seulement si aucune
      // navigation n'a eu lieu pendant le POST (#158), ou si le
      // dernier geste est un clic explicite sur l'originale
      // elle-même (déjà surlignée par défaut) sans navigation
      // depuis : le GET suivant peut renvoyer l'extourne en tête
      // de liste, mais une réponse tardive ne doit ni réépingler
      // l'originale ni écraser le détail choisi entre-temps.
      // Confirmation et remplacement restent affichés, liés à
      // l'originale.
      const explicit = lastExplicitSelection.current
      const pinned =
        navigationGeneration.current === generationAtStart ||
        (explicit !== null &&
          explicit.id === entry.id &&
          explicit.generation === navigationGeneration.current)
      if (pinned) setRequestedSelectedId(entry.id)
      setReversal({ original: entry, result: response, pinned })
      void queryClient.invalidateQueries({ queryKey: ["ledger", tenantId] })
    } catch (error) {
      setReversalError({
        entryId: entry.id,
        message:
          isApiError(error) ? error.message : error instanceof Error ? error.message : "Erreur inconnue",
      })
    } finally {
      setReversing(false)
    }
  }

  const startReplacement = (entry: JournalEntryView) => {
    setReplacementDraft(reversalReplacementDraft(entry))
    setFormKey((key) => key + 1)
    setShowForm(true)
    requestAnimationFrame(() =>
      formRef.current?.scrollIntoView?.({ behavior: "smooth", block: "start" }),
    )
  }

  const selectEntry = (entry: JournalEntryView) => {
    // Toujours mémoriser le clic, même sur la ligne déjà
    // sélectionnée par défaut (#158) : sans cela, une réponse
    // d'extourne tardive remplaçait le détail par l'extourne en
    // tête de liste. Le clic sur la même ligne ne lève pas
    // l'épinglage : confirmation et remplacement sont conservés.
    setRequestedSelectedId(entry.id)
    if (entry.id !== selectedId) noteNavigation()
    lastExplicitSelection.current = {
      id: entry.id,
      generation: navigationGeneration.current,
    }
    setMobileDetailOpen(true)
  }

  const accounts = accountsQuery.data?.accounts ?? []
  const journals = journalsQuery.data?.journals ?? []
  const thirdParties = thirdPartiesQuery.data?.third_parties ?? []
  const taxRules = taxRulesQuery.data?.tax_rules ?? []
  const journalLabel = (code: string) =>
    journals.find((journal) => journal.code === code)?.label ?? null
  const thirdPartyName = (id: string) =>
    thirdParties.find((party) => party.id === id)?.name ?? id

  const serverFiltersActive =
    statusFilter !== "" || journalFilter !== "" || fromFilter !== "" || toFilter !== ""
  const pageFiltersActive =
    accountFilter !== "" || thirdPartyFilter !== "" || minTotal !== "" || maxTotal !== ""

  const debitTotal = detailEntry
    ? detailEntry.lines.reduce((sum, line) => sum.plus(parseXof(line.debit)), new Decimal(0))
    : null
  const creditTotal = detailEntry
    ? detailEntry.lines.reduce((sum, line) => sum.plus(parseXof(line.credit)), new Decimal(0))
    : null
  const balanced =
    detailEntry !== null &&
    detailEntry.lines.length > 0 &&
    debitTotal !== null &&
    creditTotal !== null &&
    debitTotal.equals(creditTotal)

  return (
    <div className="hitl-review !rounded-none !bg-transparent !p-0">
      <div className="mb-6 flex flex-wrap items-end justify-between gap-4">
        <div className="min-w-0">
          <p className="text-[10.5px] font-extrabold uppercase tracking-[0.15em] text-[var(--review-gold-ink)]">
            Espace comptable
          </p>
          <h1 className="review-title mt-1 text-[44px] leading-[1.05] sm:text-[55px]">
            Grand livre
          </h1>
          <p className="mt-1.5 text-[15px] text-[var(--review-dim)]">
            Consultez les écritures par journal et vérifiez le détail des mouvements.
          </p>
        </div>
        {canWrite && (
          <Button
            type="button"
            className="review-primary min-h-[42px] px-3.5 text-[13px] font-bold"
            onClick={() => setShowForm((value) => !value)}
          >
            <Plus aria-hidden className="size-4 text-[var(--review-gold)]" />
            {showForm ? "Masquer la saisie" : "Nouvelle écriture"}
          </Button>
        )}
      </div>

      <section aria-label="Filtres des écritures" className="review-panel mb-[18px]">
        <div className="flex flex-wrap items-end gap-3 px-4 py-3.5">
          <label className={fieldLabelClass}>
            Journal
            <select
              value={journalFilter}
              onChange={(event) => {
                setJournalFilter(event.target.value)
                setOffset(0)
                noteNavigation()
              }}
              className={cn(fieldControlClass, "min-w-[153px]")}
            >
              <option value="">Tous les journaux</option>
              {journals.map((journal) => (
                <option key={journal.code} value={journal.code}>
                  {journal.code} · {journal.label}
                </option>
              ))}
            </select>
          </label>
          <DateField
            label="Du"
            value={fromFilter}
            onChange={(iso) => {
              setFromFilter(iso)
              setOffset(0)
              noteNavigation()
            }}
            labelClassName={fieldLabelClass}
            inputClassName={cn(fieldControlClass, "w-[145px]")}
          />
          <DateField
            label="Au"
            value={toFilter}
            onChange={(iso) => {
              setToFilter(iso)
              setOffset(0)
              noteNavigation()
            }}
            labelClassName={fieldLabelClass}
            inputClassName={cn(fieldControlClass, "w-[145px]")}
          />
          <details
            className="sm:ml-auto"
            open={pageFiltersOpen}
            onToggle={(event) => setPageFiltersOpen(event.currentTarget.open)}
          >
            <summary className="inline-flex min-h-9 cursor-pointer list-none items-center gap-1.5 rounded-lg border border-[var(--review-tone-19)] bg-[var(--review-panel)] px-2.5 text-xs font-bold [&::-webkit-details-marker]:hidden">
              <SlidersHorizontal aria-hidden className="size-[15px]" />
              Filtres sur la page
            </summary>
          </details>
        </div>
        {pageFiltersOpen && (
          <div className="flex flex-wrap items-end gap-3 border-t border-[var(--review-rule)] bg-[var(--review-tone-35)] px-4 py-3">
            <p className="w-full text-xs text-[var(--review-dim)]">
              Compte, tiers et montant filtrent uniquement les écritures de cette page.
            </p>
            <label className={fieldLabelClass}>
              Compte (ligne)
              <select
                value={accountFilter}
                onChange={(event) => { setAccountFilter(event.target.value); noteNavigation() }}
                className={cn(fieldControlClass, "min-w-[153px]")}
              >
                <option value="">Tous les comptes</option>
                {accounts.map((account) => (
                  <option key={account.code} value={account.code}>
                    {account.code} — {account.label}
                  </option>
                ))}
              </select>
            </label>
            <label className={fieldLabelClass}>
              Tiers (ligne)
              <select
                value={thirdPartyFilter}
                onChange={(event) => { setThirdPartyFilter(event.target.value); noteNavigation() }}
                className={cn(fieldControlClass, "min-w-[153px]")}
              >
                <option value="">Tous les tiers</option>
                {thirdParties.map((thirdParty) => (
                  <option key={thirdParty.id} value={thirdParty.id}>
                    {thirdParty.name}
                  </option>
                ))}
              </select>
            </label>
            <label className={fieldLabelClass}>
              Total min. (XOF)
              <input
                type="text"
                inputMode="numeric"
                value={minTotal}
                placeholder="Ex. 50000"
                onChange={(event) => { setMinTotal(event.target.value.replace(/[^0-9]/g, "")); noteNavigation() }}
                className={cn(fieldControlClass, "w-[125px]")}
              />
            </label>
            <label className={fieldLabelClass}>
              Total max. (XOF)
              <input
                type="text"
                inputMode="numeric"
                value={maxTotal}
                placeholder="Ex. 500000"
                onChange={(event) => { setMaxTotal(event.target.value.replace(/[^0-9]/g, "")); noteNavigation() }}
                className={cn(fieldControlClass, "w-[125px]")}
              />
            </label>
          </div>
        )}
      </section>

      {reversal !== null && (
        <div role="status" className="mb-[18px] flex flex-wrap items-center justify-between gap-2.5 rounded-lg border border-[var(--review-tone-14)] bg-[var(--review-green-bg)] px-4 py-3 text-sm">
          <p className="[overflow-wrap:anywhere]">
            Extourne créée (POSTED) — {reversal.result.reversal_entry_id} ·{" "}
            {xof(reversal.result.total_xof)} · {reversal.result.entry_date}
            {" · "}originale {reversal.original.id.slice(0, 8)} inchangée
          </p>
          <Button type="button" variant="outline" onClick={() => startReplacement(reversal.original)}>
            Saisir l'écriture de remplacement
          </Button>
        </div>
      )}

      <div className="grid items-start gap-[18px] lg:grid-cols-[minmax(0,1.48fr)_minmax(0,1fr)]">
        <section
          aria-labelledby="ledger-entries-title"
          className={cn("review-panel min-w-0 overflow-hidden", mobileDetailOpen && "max-lg:hidden")}
        >
          <div className="flex items-center justify-between gap-2.5 px-4 pb-3 pt-3.5">
            <div className="flex items-center gap-2.5">
              <span className="grid size-[34px] flex-none place-items-center rounded-[9px] bg-[var(--review-green-bg)] text-[var(--review-pine)]">
                <BookOpen aria-hidden className="size-[18px]" />
              </span>
              <h2 id="ledger-entries-title" className="review-title text-[25px] leading-tight">
                Écritures
              </h2>
            </div>
            <label className="flex items-center gap-1 text-xs text-[var(--review-dim)]">
              <span className="sr-only">Tri des écritures</span>
              <select
                aria-label="Tri des écritures"
                value={sortOrder}
                onChange={(event) => {
                  setSortOrder(event.target.value as "desc" | "asc")
                  setOffset(0)
                  noteNavigation()
                }}
                className="max-w-[155px] bg-transparent p-1 text-xs font-medium text-[var(--review-ink)]"
              >
                <option value="desc">Date décroissante</option>
                <option value="asc">Date croissante</option>
              </select>
            </label>
          </div>

          <div
            role="group"
            aria-label="Filtrer par statut"
            className="flex flex-wrap items-center gap-1 border-b border-[var(--review-rule)] px-3 pb-2.5 sm:px-4"
          >
            {STATUS_TABS.map((tab) => (
              <button
                key={tab.label}
                type="button"
                aria-pressed={statusFilter === tab.value}
                onClick={() => {
                  setStatusFilter(tab.value)
                  setOffset(0)
                  noteNavigation()
                }}
                className={cn(
                  "min-h-[30px] whitespace-nowrap rounded-md border border-transparent px-2 py-1 text-xs font-semibold text-[var(--review-dim)] hover:bg-[var(--review-tone-35)]",
                  statusFilter === tab.value &&
                    "border-[var(--review-tone-14)] bg-[var(--review-green-bg)] text-[var(--review-pine)]",
                )}
              >
                {tab.label}
              </button>
            ))}
          </div>

          <div
            aria-hidden
            className="hidden min-h-[34px] grid-cols-[103px_minmax(0,1fr)_64px_138px_136px_16px] items-center gap-x-[9px] bg-[var(--review-tone-35)] px-[15px] text-[10px] font-bold uppercase tracking-[0.075em] text-[var(--review-dim)] lg:grid"
          >
            <span>Date</span>
            <span>Libellé</span>
            <span>Journal</span>
            <span className="text-right">Total · XOF</span>
            <span>Statut</span>
            <span />
          </div>

          {entriesQuery.isPending ? (
            <p role="status" className="px-4 py-8 text-sm text-[var(--review-dim)]">
              Chargement des écritures…
            </p>
          ) : entriesQuery.isError ? (
            <div role="alert" className="m-4 rounded-lg border border-[var(--review-tone-22)] bg-[var(--review-red-bg)] px-4 py-3 text-sm text-[var(--review-tone-8)]">
              <p className="font-semibold">Écritures indisponibles</p>
              <p className="mt-0.5 [overflow-wrap:anywhere]">
                {isApiError(entriesQuery.error)
                  ? entriesQuery.error.message
                  : "Impossible de charger le grand livre."}
              </p>
              <div className="mt-2 flex flex-wrap gap-2">
                <Button type="button" size="sm" variant="outline" className="h-8 bg-[var(--review-panel)] px-3" onClick={() => void entriesQuery.refetch()}>
                  Réessayer
                </Button>
                <Link className="inline-flex h-8 items-center rounded-md border border-[var(--review-tone-19)] bg-[var(--review-panel)] px-3 text-xs font-bold" to="/settings">
                  Ouvrir les réglages
                </Link>
              </div>
            </div>
          ) : visibleEntries.length === 0 ? (
            <p className="px-4 py-8 text-sm text-[var(--review-dim)]">
              {loadedEntries.length > 0
                ? "Aucune écriture de cette page ne correspond aux filtres sur la page."
                : offset > 0
                  ? "Aucune écriture sur cette page."
                  : serverFiltersActive || pageFiltersActive
                    ? "Aucune écriture pour ces filtres."
                    : "Le grand livre est vide : aucune écriture pour le moment."}
            </p>
          ) : (
            <div role="group" aria-label="Écritures de la page">
              {visibleEntries.map((entry) => {
                const label = journalLabel(entry.journal_code)
                return (
                  <button
                    key={entry.id}
                    type="button"
                    aria-pressed={selectedId === entry.id}
                    aria-controls="ledger-entry-detail"
                    onClick={() => selectEntry(entry)}
                    className={cn(
                      "relative grid min-h-[58px] w-full grid-cols-[minmax(0,1fr)_auto_14px] items-center gap-x-[9px] gap-y-1 border-t border-[var(--review-rule)] bg-[var(--review-panel)] px-3 py-2.5 text-left first:border-t-0 hover:bg-[var(--review-tone-30)] focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-[var(--review-pine)] sm:px-[15px] lg:grid-cols-[103px_minmax(0,1fr)_64px_138px_136px_16px]",
                      selectedId === entry.id &&
                        "bg-[var(--review-tone-26)] before:absolute before:inset-y-0 before:left-0 before:w-[3px] before:bg-[#b48a46]",
                    )}
                  >
                    <span className="text-[11px] text-[var(--review-dim)] max-lg:col-start-1 max-lg:row-start-2">
                      {entryDateLabel(entry.entry_date)}
                    </span>
                    <span className="min-w-0 max-lg:col-start-1 max-lg:row-start-1">
                      <span className="block truncate text-sm font-bold leading-snug" title={entry.description}>
                        {entry.description}
                      </span>
                      <span className="mt-0.5 block text-[10.5px] text-[var(--review-dim)]">
                        {entry.id.slice(0, 8)}
                      </span>
                    </span>
                    <span className="max-lg:col-start-1 max-lg:row-start-3">
                      <span
                        className="inline-block whitespace-nowrap rounded border border-[var(--review-tone-19)] bg-[var(--review-tone-32)] px-1.5 py-px text-[10px] font-bold text-[var(--review-tone-5)]"
                        title={label ?? entry.journal_code}
                      >
                        {entry.journal_code}
                      </span>
                      {label !== null && (
                        <span className="ml-1.5 hidden text-[11px] text-[var(--review-dim)] sm:inline lg:hidden">
                          {label}
                        </span>
                      )}
                    </span>
                    <span className="review-amount text-sm font-bold max-lg:col-start-2 max-lg:row-start-1">
                      {xof(entry.total_xof)}
                    </span>
                    <span className="max-lg:col-start-2 max-lg:row-start-2 max-lg:justify-self-end">
                      <StatusBadge status={entry.status} />
                    </span>
                    <ChevronRight aria-hidden className="size-[15px] text-[var(--review-tone-4)] max-lg:col-start-3 max-lg:row-start-1" />
                  </button>
                )
              })}
            </div>
          )}

          <div className="flex min-h-12 items-center justify-between gap-2.5 border-t border-[var(--review-rule)] px-[15px] py-2 text-[11px] text-[var(--review-dim)]">
            <span aria-live="polite">
              {entriesQuery.isPending || entriesQuery.isError
                ? ""
                : `${visibleEntries.length} écriture${visibleEntries.length > 1 ? "s" : ""} sur cette page`}
            </span>
            <div className="flex gap-1.5" aria-label="Pagination">
              <button
                type="button"
                aria-label="Page précédente"
                disabled={offset === 0 || entriesQuery.isPending}
                onClick={() => { setOffset((value) => Math.max(0, value - PAGE_SIZE)); noteNavigation() }}
                className="grid min-h-[27px] w-[29px] place-items-center rounded-md border border-[var(--review-tone-19)] bg-[var(--review-panel)] disabled:cursor-default disabled:opacity-45"
              >
                <ChevronLeft aria-hidden className="size-3.5" />
              </button>
              <button
                type="button"
                aria-label="Page suivante"
                disabled={loadedEntries.length < PAGE_SIZE || entriesQuery.isPending}
                onClick={() => { setOffset((value) => value + PAGE_SIZE); noteNavigation() }}
                className="grid min-h-[27px] w-[29px] place-items-center rounded-md border border-[var(--review-tone-19)] bg-[var(--review-panel)] disabled:cursor-default disabled:opacity-45"
              >
                <ChevronRight aria-hidden className="size-3.5" />
              </button>
            </div>
          </div>
        </section>

        <section
          id="ledger-entry-detail"
          aria-label="Détail de l'écriture"
          className={cn("review-panel min-w-0 overflow-hidden", !mobileDetailOpen && "max-lg:hidden")}
        >
          <button
            type="button"
            onClick={() => setMobileDetailOpen(false)}
            className="m-3 inline-flex min-h-9 items-center gap-1.5 rounded-lg border border-[var(--review-tone-19)] bg-[var(--review-panel)] px-2.5 text-xs font-bold lg:hidden"
          >
            <ArrowLeft aria-hidden className="size-4" />
            Retour à la liste
          </button>
          {selectedId === null ? (
            <p className="px-5 py-8 text-sm text-[var(--review-dim)]">
              Sélectionnez une écriture pour voir ses lignes.
            </p>
          ) : detailQuery.isPending || (detailEntry === null && !detailQuery.isError) ? (
            <p role="status" className="px-5 py-8 text-sm text-[var(--review-dim)]">
              Chargement du détail…
            </p>
          ) : detailQuery.isError || detailEntry === null ? (
            <div role="alert" className="m-4 rounded-lg border border-[var(--review-tone-22)] bg-[var(--review-red-bg)] px-4 py-3 text-sm text-[var(--review-tone-8)]">
              <p className="font-semibold">Détail indisponible</p>
              <p className="mt-0.5 [overflow-wrap:anywhere]">
                {detailQuery.isError && isApiError(detailQuery.error)
                  ? detailQuery.error.message
                  : "Impossible de charger cette écriture."}
              </p>
              <div className="mt-2 flex flex-wrap gap-2">
                <Button type="button" size="sm" variant="outline" className="h-8 bg-[var(--review-panel)] px-3" onClick={() => void detailQuery.refetch()}>
                  Réessayer
                </Button>
                <Link className="inline-flex h-8 items-center rounded-md border border-[var(--review-tone-19)] bg-[var(--review-panel)] px-3 text-xs font-bold" to="/settings">
                  Ouvrir les réglages
                </Link>
              </div>
            </div>
          ) : (
            <>
              <header className="border-t-2 border-[var(--review-gold)] bg-[var(--review-pine)] px-5 pb-4 pt-4 text-[#f8f5ef]">
                <div className="mb-2 flex items-center justify-between gap-2">
                  <span className="text-[10.5px] font-extrabold uppercase tracking-[0.15em] text-[#f1d396]">
                    Écriture · {detailEntry.id.slice(0, 8)}
                  </span>
                  <StatusBadge status={detailEntry.status} />
                </div>
                <h2 className="review-title text-[28px] leading-[1.08] [overflow-wrap:anywhere] sm:text-[32px]">
                  {detailEntry.description}
                </h2>
                <p className="mt-1.5 text-xs text-[#e1e9e3]">
                  {entryDateLabel(detailEntry.entry_date)} · {detailEntry.journal_code}
                  {journalLabel(detailEntry.journal_code) !== null
                    ? ` · ${journalLabel(detailEntry.journal_code)}`
                    : ""}
                  {` · Total ${xof(detailEntry.total_xof)}`}
                </p>
                {(detailEntry.confidence_bp !== null && detailEntry.confidence_bp !== undefined) ||
                (detailEntry.reverses_entry_id !== null && detailEntry.reverses_entry_id !== undefined) ||
                (detailEntry.posted_at !== null && detailEntry.posted_at !== undefined) ? (
                  <p className="mt-1 text-[11px] text-[#c9d8cf] [overflow-wrap:anywhere]">
                    {[
                      detailEntry.confidence_bp !== null && detailEntry.confidence_bp !== undefined
                        ? `Confiance ${detailEntry.confidence_bp} bp`
                        : null,
                      detailEntry.reverses_entry_id
                        ? `Extourne de ${detailEntry.reverses_entry_id.slice(0, 8)}`
                        : null,
                      detailEntry.posted_at
                        ? `Comptabilisée le ${detailEntry.posted_at}`
                        : null,
                    ]
                      .filter(Boolean)
                      .join(" · ")}
                  </p>
                ) : null}
              </header>

              <div className="px-4 pb-3 pt-4 sm:px-5">
                <div className="mb-1.5 flex items-center justify-between gap-2">
                  <h3 className="review-title text-[23px] leading-tight">Lignes comptables</h3>
                  <span className="text-[11px] text-[var(--review-dim)]">
                    {detailEntry.lines.length} ligne{detailEntry.lines.length > 1 ? "s" : ""} · XOF
                  </span>
                </div>
                {detailEntry.lines.length === 0 ? (
                  <p className="py-4 text-sm text-[var(--review-dim)]">
                    Aucune ligne : totaux indisponibles.
                  </p>
                ) : (
                  <table className="ledger-lines w-full border-collapse text-left text-xs sm:table-fixed" aria-label="Mouvements de l'écriture, en XOF">
                    <colgroup className="max-sm:hidden">
                      <col className="w-[55%]" />
                      <col />
                      <col />
                    </colgroup>
                    <thead>
                      <tr className="bg-[var(--review-tone-35)] text-[10px] uppercase tracking-[0.075em] text-[var(--review-dim)]">
                        <th scope="col" className="px-2 py-2 font-bold">Compte / Libellé</th>
                        <th scope="col" className="px-2 py-2 text-right font-bold">Débit</th>
                        <th scope="col" className="px-2 py-2 text-right font-bold">Crédit</th>
                      </tr>
                    </thead>
                    <tbody>
                      {detailEntry.lines.map((line) => (
                        <tr key={line.line_no} className="border-b border-[var(--review-rule)] align-top">
                          <td className="px-2 py-2">
                            <strong>{line.account_code}</strong>
                            <span className="mt-0.5 block text-[11px] leading-snug text-[var(--review-dim)] [overflow-wrap:anywhere]">
                              {line.label ?? "—"}
                            </span>
                            <span className="mt-0.5 block text-[10px] leading-snug text-[var(--review-soft)] [overflow-wrap:anywhere]">
                              {[
                                `Ligne ${line.line_no}`,
                                line.line_role,
                                line.tax_rule_id ? `Règle ${line.tax_rule_id}` : null,
                                line.third_party_id ? `Tiers ${thirdPartyName(line.third_party_id)}` : null,
                              ]
                                .filter(Boolean)
                                .join(" · ")}
                            </span>
                          </td>
                          <td data-label="Débit" className="review-amount px-2 py-2 font-bold">
                            {line.debit === "0" ? (
                              <span className="font-normal text-[var(--review-soft)]" aria-label="0">–</span>
                            ) : (
                              xofAmount(line.debit)
                            )}
                          </td>
                          <td data-label="Crédit" className="review-amount px-2 py-2 font-bold">
                            {line.credit === "0" ? (
                              <span className="font-normal text-[var(--review-soft)]" aria-label="0">–</span>
                            ) : (
                              xofAmount(line.credit)
                            )}
                          </td>
                        </tr>
                      ))}
                    </tbody>
                    <tfoot>
                      <tr className="bg-[var(--review-tone-35)] font-extrabold">
                        <th scope="row" className="px-2 py-2.5">Total</th>
                        <td data-label="Débit" className="review-amount px-2 py-2.5">
                          {debitTotal !== null ? xofAmount(debitTotal) : "—"}
                        </td>
                        <td data-label="Crédit" className="review-amount px-2 py-2.5">
                          {creditTotal !== null ? xofAmount(creditTotal) : "—"}
                        </td>
                      </tr>
                    </tfoot>
                  </table>
                )}

                {detailEntry.lines.length > 0 &&
                  (balanced ? (
                    <p className="mt-2.5 flex items-center gap-1.5 rounded-md bg-[var(--review-green-bg)] px-2.5 py-2 text-[11.5px] font-bold text-[var(--review-green-ink)]">
                      <CheckCircle2 aria-hidden className="size-[15px] flex-none" />
                      Débit et crédit équilibrés
                    </p>
                  ) : (
                    <p role="alert" className="mt-2.5 rounded-md bg-[var(--review-red-bg)] px-2.5 py-2 text-[11.5px] font-bold text-[var(--review-red)]">
                      Débit et crédit non équilibrés — écart de{" "}
                      {debitTotal !== null && creditTotal !== null
                        ? xof(debitTotal.minus(creditTotal).abs())
                        : "montant indisponible"}
                      .
                    </p>
                  ))}

                {detailEntry.tax_context !== null && detailEntry.tax_context !== undefined && (
                  <details className="mt-3 text-xs text-[var(--review-dim)]">
                    <summary className="cursor-pointer font-semibold">Contexte fiscal (tax_context)</summary>
                    <pre className="mt-1 overflow-auto rounded bg-[var(--review-sand)] p-2">
                      {JSON.stringify(detailEntry.tax_context, null, 2)}
                    </pre>
                  </details>
                )}
              </div>

              <div className="flex flex-wrap items-center justify-between gap-2.5 border-t border-[var(--review-rule)] bg-[var(--review-tone-36)] px-4 py-3 sm:px-5">
                <span className="text-[11px] leading-snug text-[var(--review-dim)]">
                  {detailEntry.status === "POSTED"
                    ? "L'originale reste inchangée."
                    : "Écriture non comptabilisée."}{" "}
                  Ni modification, ni suppression depuis cet écran.
                </span>
                {canWrite &&
                  canReverseEntry(detailEntry.status) &&
                  reversal?.original.id !== detailEntry.id && (
                    <Button
                      type="button"
                      variant="outline"
                      disabled={reversing}
                      onClick={() => void handleReverse(detailEntry)}
                      className="min-h-[31px] px-2.5 text-xs font-bold text-[var(--review-pine)]"
                    >
                      <RotateCcw aria-hidden className="size-3.5" />
                      {reversing ? "Extourne…" : "Extourner"}
                    </Button>
                  )}
              </div>

              {reversalError !== null && reversalError.entryId === detailEntry.id && (
                <p role="alert" className="m-4 rounded-lg border border-[var(--review-tone-22)] bg-[var(--review-red-bg)] px-4 py-3 text-sm text-[var(--review-tone-8)]">
                  Extourne refusée : {reversalError.message}
                </p>
              )}
            </>
          )}
        </section>
      </div>

      <footer className="flex flex-wrap justify-between gap-3.5 px-0 pb-2 pt-3.5 text-[11px] text-[var(--review-dim)]">
        <span>
          <strong className="text-[var(--review-gold-ink)]">OHADA</strong> · SYSCOHADA · Montants en XOF
        </span>
        <span>Les écritures comptabilisées ne sont pas modifiables.</span>
      </footer>

      {canWrite && showForm && (
        <div ref={formRef} className="review-panel mt-4 p-4">
          <EntryForm
            key={formKey}
            tenantId={tenantId}
            accounts={accounts}
            journals={journals}
            thirdParties={thirdParties}
            taxRules={taxRules}
            initialDraft={replacementDraft}
            onSubmitted={handleSubmitted}
          />
        </div>
      )}
    </div>
  )
}

export default function LedgerPage() {
  const tenant = useTenant()
  if (tenant.tenantId !== null) {
    return (
      <Ledger
        key={tenant.tenantId}
        tenantId={tenant.tenantId}
        canWrite={tenant.scopes.includes("hitl") || tenant.scopes.includes("admin")}
      />
    )
  }
  return (
    <div className="hitl-review !rounded-none !bg-transparent !p-0">
      <p className="text-[10.5px] font-extrabold uppercase tracking-[0.15em] text-[var(--review-gold-ink)]">
        Espace comptable
      </p>
      <h1 className="review-title mt-1 text-[44px] leading-[1.05] sm:text-[55px]">Grand livre</h1>
      {tenant.isConfigured && tenant.isLoading ? (
        <p role="status" className="mt-3 text-[var(--review-dim)]">
          Résolution du tenant…
        </p>
      ) : tenant.error !== null ? (
        <div role="alert" className="mt-4 rounded-lg border border-[var(--review-tone-22)] bg-[var(--review-red-bg)] px-4 py-3 text-sm text-[var(--review-tone-8)]">
          <p>
            {tenant.error.kind === "unauthorized"
              ? "Jeton absent ou invalide — vérifiez la configuration dans Réglages."
              : tenant.error.kind === "forbidden"
                ? "Accès refusé (scope insuffisant ou tenant différent)."
                : tenant.error.message}
          </p>
          <Link className="mt-2 inline-flex h-8 items-center rounded-md border border-[var(--review-tone-19)] bg-[var(--review-panel)] px-3 text-xs font-bold" to="/settings">
            Ouvrir les réglages
          </Link>
        </div>
      ) : (
        <p className="mt-3 text-[var(--review-dim)]">
          Configurez d'abord le jeton API dans{" "}
          <Link className="font-semibold underline" to="/settings">
            Réglages
          </Link>{" "}
          pour afficher le grand livre.
        </p>
      )}
    </div>
  )
}
