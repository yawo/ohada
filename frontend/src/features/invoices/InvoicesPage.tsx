// File de revue HITL (#153) : dossiers OPEN (à valider) et BLOCKED
// (bloqués) du contrat GET /hitl — résumé d'identité, compteurs
// globaux, filtre status. Le backend trie OPEN puis BLOCKED, anciens
// d'abord ; l'écran préserve cet ordre et ne décide rien : aucune
// validation depuis la file, Revoir ouvre le détail existant où se
// prennent approve / correct / reject. Tokens pin/sable/or de #152.

import { useEffect, useRef, useState } from "react"
import { keepPreviousData, useQuery } from "@tanstack/react-query"
import { Link } from "react-router-dom"
import { Info, Lock, TriangleAlert } from "lucide-react"
import { useTenant } from "@/api/tenant"
import { Button } from "@/components/ui/button"
import { cn } from "@/lib/utils"
import {
  DEFAULT_CONFIDENCE_THRESHOLD_BP,
  formatConfidenceBp,
  formatInvoiceDate,
  groupQueueTasks,
  hitlTasksKey,
  loadHitlTasks,
  queueReasonTone,
  queueTtcLabel,
  type HitlQueueReason,
  type HitlQueueStatus,
  type HitlQueueTask,
} from "./hitl"
import { loadTenantSettings } from "../settings/settingsQuery"
import { HitlDetail } from "./HitlDetail"

type QueueTab = "ALL" | HitlQueueStatus

const TABS: { id: QueueTab; label: string }[] = [
  { id: "ALL", label: "Tous" },
  { id: "OPEN", label: "À valider" },
  { id: "BLOCKED", label: "Bloqués" },
]

const COUNTRY_NAMES: Record<string, string> = {
  TG: "Togo",
  CI: "Côte d’Ivoire",
  SN: "Sénégal",
}

const ROW_GRID =
  "grid grid-cols-[minmax(0,1fr)_auto] gap-x-3 gap-y-2 " +
  "lg:grid-cols-[minmax(0,1.4fr)_minmax(0,0.9fr)_64px_minmax(148px,auto)_minmax(0,1.5fr)_118px_auto] lg:items-start lg:gap-x-4"
const DESKTOP_CELL = "lg:col-span-1 lg:col-start-auto lg:row-start-auto"

function QueueHeader({ thresholdBp, settingsError }: {
  thresholdBp: number
  settingsError: boolean
}) {
  return (
    <header className="flex flex-wrap items-end justify-between gap-3">
      <div className="min-w-0">
        <p className="text-xs font-bold tracking-[0.18em] text-[var(--review-gold-ink)]">
          REVUE COMPTABLE
        </p>
        <h1 className="review-title mt-1 text-4xl leading-tight sm:text-5xl">
          File de revue
        </h1>
        <p className="mt-2 text-sm text-[var(--review-dim)]">
          Factures en attente de décision, les plus anciens dossiers
          d’abord.
        </p>
      </div>
      <p className="text-[13px] text-[var(--review-soft)]">
        Seuil de confiance du tenant :{" "}
        <span className="font-semibold text-[var(--review-dim)]">
          {formatConfidenceBp(thresholdBp)}
        </span>
        {settingsError ? " (défaut, réglages indisponibles)" : ""} ·{" "}
        <Link className="font-semibold text-[var(--review-pine)] underline" to="/settings">
          réglages
        </Link>
      </p>
    </header>
  )
}

function ReasonBlock({ reason, status, kind }: {
  reason: HitlQueueReason
  status: HitlQueueStatus
  kind: "primary" | "expert"
}) {
  const tone = queueReasonTone(reason, status, kind)
  if (kind === "expert") {
    return (
      <div className="mt-2 rounded-lg border border-[var(--review-tone-14)] border-l-[3px] border-l-[var(--review-tone-6)] bg-[var(--review-green-bg)] px-2.5 py-2 text-[var(--review-green-ink)]">
        <p className="flex items-center gap-1.5 text-[13px] font-semibold">
          <Info className="size-3.5 shrink-0" aria-hidden />
          Note experte{reason.label ? ` · ${reason.label}` : ""}
        </p>
        {reason.message && (
          <p className="mt-0.5 text-[13px] leading-snug [overflow-wrap:anywhere]">
            {reason.message}
          </p>
        )}
      </div>
    )
  }
  return (
    <div className="mt-1.5 min-w-0">
      <p
        className={cn(
          "text-sm font-semibold leading-snug [overflow-wrap:anywhere]",
          tone === "red" && "text-[var(--review-red)]",
          tone === "green" && "text-[var(--review-green-ink)]",
          tone === "neutral" && "text-[var(--review-ink)]",
        )}
      >
        {reason.label}
      </p>
      {reason.message && reason.message !== reason.label && (
        <p className="mt-0.5 text-[13px] leading-snug text-[var(--review-dim)] [overflow-wrap:anywhere]">
          {reason.message}
        </p>
      )}
      {reason.code && (
        <p className="mt-0.5 font-mono text-[11px] text-[var(--review-soft)] [overflow-wrap:anywhere]">
          {reason.code}
        </p>
      )}
    </div>
  )
}

function QueueRow({ task, thresholdBp, onReview, reviewRef }: {
  task: HitlQueueTask
  thresholdBp: number
  onReview: (taskId: string) => void
  reviewRef: (taskId: string, element: HTMLButtonElement | null) => void
}) {
  const { summary } = task
  const blocked = task.status === "BLOCKED"
  const invoiceDate = formatInvoiceDate(summary.invoice_date)
  const enteredDate = formatInvoiceDate(task.created_at.slice(0, 10))
  const expertNote = summary.expert_note
  const primaryReason =
    summary.primary_reason !== null &&
    expertNote !== null &&
    summary.primary_reason.code === expertNote.code &&
    summary.primary_reason.message === expertNote.message
      ? null
      : summary.primary_reason
  const belowThreshold =
    task.confidence_bp !== null && task.confidence_bp < thresholdBp
  const reviewLabel = `Revoir le dossier ${
    summary.supplier_name ?? summary.invoice_reference ?? task.id
  }`
  return (
    <li className={cn(ROW_GRID, "px-4 py-3.5 hover:bg-[var(--review-sand)] sm:px-5")}>
      <div className={cn("col-start-1 row-start-1 min-w-0", DESKTOP_CELL)}>
        {summary.supplier_name ? (
          <p className="review-title text-lg leading-snug [overflow-wrap:anywhere]">
            {summary.supplier_name}
          </p>
        ) : (
          <p className="text-base italic text-[var(--review-soft)]">
            Fournisseur non disponible
          </p>
        )}
      </div>
      <div className={cn("col-span-2 row-start-2 min-w-0", DESKTOP_CELL)}>
        {summary.invoice_reference ? (
          <p className="text-sm font-medium [overflow-wrap:anywhere]">
            Réf. {summary.invoice_reference}
          </p>
        ) : (
          <p className="text-sm italic text-[var(--review-soft)]">
            Réf. non disponible
          </p>
        )}
        <p className="mt-0.5 text-[13px] text-[var(--review-dim)]">
          {invoiceDate ?? (
            <span className="italic text-[var(--review-soft)]">
              Date non disponible
            </span>
          )}
        </p>
        {enteredDate && (
          <p className="mt-0.5 text-xs text-[var(--review-soft)]">
            Depuis le {enteredDate}
          </p>
        )}
      </div>
      <div
        className={cn(
          "col-start-2 row-start-1 justify-self-end lg:justify-self-start",
          DESKTOP_CELL,
        )}
      >
        {summary.country ? (
          <span
            className="inline-block rounded-md border border-[var(--review-rule)] bg-[var(--review-sand)] px-2 py-0.5 text-xs font-bold tracking-wide text-[var(--review-dim)]"
            aria-label={`Pays : ${COUNTRY_NAMES[summary.country] ?? summary.country} (${summary.country})`}
            title={COUNTRY_NAMES[summary.country] ?? summary.country}
          >
            {summary.country}
          </span>
        ) : (
          <span className="text-[13px] italic text-[var(--review-soft)]">
            Non disponible
          </span>
        )}
      </div>
      <div
        className={cn(
          "col-span-2 row-start-3 flex items-baseline justify-between gap-3 lg:block",
          DESKTOP_CELL,
        )}
      >
        <span className="whitespace-nowrap text-[11px] font-semibold uppercase tracking-wide text-[var(--review-soft)] lg:hidden">
          Total TTC
        </span>
        {summary.total_ttc_xof !== null ? (
          <p className="review-amount text-lg font-semibold lg:text-base">
            {queueTtcLabel(task)}
          </p>
        ) : (
          <p
            className={cn(
              "review-amount text-base",
              blocked
                ? "font-semibold text-[var(--review-red)]"
                : "italic text-[var(--review-soft)]",
            )}
          >
            {queueTtcLabel(task)}
          </p>
        )}
      </div>
      <div className={cn("col-span-2 row-start-4 min-w-0", DESKTOP_CELL)}>
        <span
          className={cn(
            "inline-flex items-center gap-1.5 rounded-full border px-2.5 py-1 text-[13px] font-semibold",
            blocked
              ? "border-[var(--review-tone-21)] bg-[var(--review-tone-34)] text-[var(--review-red)]"
              : "border-[var(--review-tone-18)] bg-[var(--review-amber-bg)] text-[var(--review-gold-ink)]",
          )}
        >
          {blocked ? (
            <Lock className="size-3.5" aria-hidden />
          ) : (
            <span className="size-1.5 rounded-full bg-current" aria-hidden />
          )}
          {blocked ? "Bloqué" : "À valider"}
        </span>
        {primaryReason ? (
          <ReasonBlock reason={primaryReason} status={task.status} kind="primary" />
        ) : expertNote === null ? (
          <p className="mt-1.5 text-[13px] italic text-[var(--review-soft)]">
            Motif non disponible
          </p>
        ) : null}
        {expertNote && (
          <ReasonBlock reason={expertNote} status={task.status} kind="expert" />
        )}
      </div>
      <div
        className={cn(
          "col-start-1 row-start-5 min-w-0 self-center lg:self-start",
          DESKTOP_CELL,
        )}
      >
        {task.confidence_bp === null ? (
          <p className="text-sm italic text-[var(--review-soft)]">
            <span className="lg:hidden">Confiance · </span>Non notée
          </p>
        ) : belowThreshold ? (
          <>
            <p className="flex items-center gap-1.5 text-sm font-semibold text-[var(--review-gold-ink)]">
              <TriangleAlert className="size-3.5 shrink-0" aria-hidden />
              <span className="lg:hidden">Confiance · </span>
              {formatConfidenceBp(task.confidence_bp)}
            </p>
            <p className="mt-0.5 text-xs text-[var(--review-gold-ink)]">
              Sous le seuil de {formatConfidenceBp(thresholdBp)}
            </p>
          </>
        ) : (
          <p className="text-sm text-[var(--review-soft)]">
            <span className="lg:hidden">Confiance · </span>
            {formatConfidenceBp(task.confidence_bp)}
          </p>
        )}
      </div>
      <div
        className={cn(
          "col-start-2 row-start-5 self-center justify-self-end lg:self-start",
          DESKTOP_CELL,
        )}
      >
        <Button
          type="button"
          size="sm"
          className="review-primary h-9 px-4"
          aria-label={reviewLabel}
          ref={(element) => reviewRef(task.id, element)}
          onClick={() => onReview(task.id)}
        >
          Revoir
        </Button>
      </div>
    </li>
  )
}

function ColumnHeader() {
  return (
    <div
      aria-hidden
      className={cn(
        ROW_GRID,
        "hidden border-b border-[var(--review-rule)] bg-[var(--review-sand)] px-5 py-2.5 text-xs font-semibold uppercase tracking-wide text-[var(--review-soft)] lg:grid",
      )}
    >
      <span>Fournisseur</span>
      <span>Référence / date</span>
      <span>Pays</span>
      <span className="text-right">Total TTC</span>
      <span>État et motif</span>
      <span>Confiance</span>
      <span className="sr-only">Action</span>
    </div>
  )
}

function QueueGroup({ title, tasks, thresholdBp, onReview, reviewRef }: {
  title: string | null
  tasks: HitlQueueTask[]
  thresholdBp: number
  onReview: (taskId: string) => void
  reviewRef: (taskId: string, element: HTMLButtonElement | null) => void
}) {
  if (tasks.length === 0) return null
  const blocked = tasks[0]?.status === "BLOCKED"
  return (
    <section
      className="review-panel overflow-hidden"
      aria-label={title ?? undefined}
    >
      {title && (
        <header className="flex flex-wrap items-baseline justify-between gap-2 border-b border-[var(--review-rule)] px-4 py-3 sm:px-5">
          <h2
            className={cn(
              "flex items-center gap-2 text-lg font-semibold",
              blocked && "text-[var(--review-red)]",
            )}
          >
            {blocked && <Lock className="size-4" aria-hidden />}
            {title}
            <span className="rounded-full bg-[var(--review-sand)] px-2 py-0.5 text-[13px] font-semibold text-[var(--review-dim)]">
              {tasks.length}
            </span>
          </h2>
          <p className="text-xs text-[var(--review-soft)]">
            Les plus anciens d’abord
          </p>
        </header>
      )}
      <ColumnHeader />
      <ul className="divide-y divide-[var(--review-rule)]">
        {tasks.map((task) => (
          <QueueRow
            key={task.id}
            task={task}
            thresholdBp={thresholdBp}
            onReview={onReview}
            reviewRef={reviewRef}
          />
        ))}
      </ul>
    </section>
  )
}

const EMPTY_MESSAGES: Record<QueueTab, { title: string; text: string }> = {
  ALL: {
    title: "Aucun dossier en attente",
    text: "Les pièces uploadées apparaissent ici quand le backend les route en revue HITL.",
  },
  OPEN: {
    title: "Aucun dossier à valider",
    text: "Rien n’attend de décision comptable pour le moment.",
  },
  BLOCKED: {
    title: "Aucun dossier bloqué",
    text: "Aucune proposition n’est en tri pour le moment.",
  },
}

function HitlQueue({ tenantId, canWrite }: { tenantId: string; canWrite: boolean }) {
  const [tab, setTab] = useState<QueueTab>("ALL")
  const [selectedTaskId, setSelectedTaskId] = useState<string | null>(null)
  const reviewButtons = useRef(new Map<string, HTMLButtonElement>())
  const lastReviewedId = useRef<string | null>(null)
  const tabButtons = useRef(new Map<QueueTab, HTMLButtonElement>())
  const settings = useQuery({
    queryKey: ["tenant", tenantId, "settings"],
    retry: false,
    queryFn: ({ signal }) => loadTenantSettings(tenantId, signal),
  })
  const thresholdBp =
    settings.data?.hitl_confidence_threshold_bp ?? DEFAULT_CONFIDENCE_THRESHOLD_BP
  const tasks = useQuery({
    queryKey: [...hitlTasksKey, tab],
    retry: false,
    refetchInterval: 15_000,
    placeholderData: keepPreviousData,
    queryFn: ({ signal }) =>
      loadHitlTasks(signal, undefined, tab === "ALL" ? undefined : tab),
  })

  // Retour du détail : focus rendu au bouton Revoir du dossier quitté.
  useEffect(() => {
    if (selectedTaskId === null && lastReviewedId.current !== null) {
      reviewButtons.current.get(lastReviewedId.current)?.focus()
      lastReviewedId.current = null
    }
  }, [selectedTaskId, tasks.data])

  if (selectedTaskId) {
    return (
      <HitlDetail
        taskId={selectedTaskId}
        tenantId={tenantId}
        thresholdBp={thresholdBp}
        canWrite={canWrite}
        onBack={() => setSelectedTaskId(null)}
      />
    )
  }

  const counts = tasks.data?.counts
  const countFor = (id: QueueTab) =>
    counts === undefined
      ? "–"
      : id === "ALL"
        ? counts.total
        : id === "OPEN"
          ? counts.open
          : counts.blocked
  const showLoading = tasks.isPending || tasks.isPlaceholderData
  const groups = groupQueueTasks(tasks.data?.tasks ?? [])
  const onReview = (taskId: string) => {
    lastReviewedId.current = taskId
    setSelectedTaskId(taskId)
  }
  const reviewRef = (taskId: string, element: HTMLButtonElement | null) => {
    if (element) reviewButtons.current.set(taskId, element)
    else reviewButtons.current.delete(taskId)
  }
  const onTabKeyDown = (event: React.KeyboardEvent) => {
    const index = TABS.findIndex((candidate) => candidate.id === tab)
    const next =
      event.key === "ArrowRight"
        ? TABS[(index + 1) % TABS.length]
        : event.key === "ArrowLeft"
          ? TABS[(index - 1 + TABS.length) % TABS.length]
          : event.key === "Home"
            ? TABS[0]
            : event.key === "End"
              ? TABS[TABS.length - 1]
              : undefined
    if (!next) return
    event.preventDefault()
    setTab(next.id)
    tabButtons.current.get(next.id)?.focus()
  }

  return (
    <div className="hitl-review space-y-4">
      <QueueHeader thresholdBp={thresholdBp} settingsError={settings.isError} />
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div
          role="tablist"
          aria-label="Filtrer la file de revue"
          className="flex max-w-full flex-wrap gap-1 rounded-2xl border border-[var(--review-rule)] bg-[var(--review-panel)] p-1 sm:rounded-full"
          onKeyDown={onTabKeyDown}
        >
          {TABS.map((candidate) => (
            <button
              key={candidate.id}
              type="button"
              role="tab"
              aria-selected={tab === candidate.id}
              tabIndex={tab === candidate.id ? 0 : -1}
              ref={(element) => {
                if (element) tabButtons.current.set(candidate.id, element)
                else tabButtons.current.delete(candidate.id)
              }}
              onClick={() => setTab(candidate.id)}
              className={cn(
                "rounded-full px-2.5 py-1.5 text-[13px] font-semibold text-[var(--review-dim)] sm:px-3.5 sm:text-sm",
                tab === candidate.id &&
                  "bg-[var(--review-pine)] text-[var(--review-panel)]",
              )}
            >
              {candidate.label}{" "}
              <span
                className={cn(
                  "ml-0.5 rounded-full px-1.5 py-0.5 text-xs",
                  tab === candidate.id
                    ? "bg-white/20 text-[var(--review-panel)]"
                    : "bg-[var(--review-sand)] text-[var(--review-soft)]",
                )}
              >
                {countFor(candidate.id)}
              </span>
            </button>
          ))}
        </div>
        {tasks.isFetching && !showLoading && (
          <p role="status" className="text-xs text-[var(--review-soft)]">
            Actualisation…
          </p>
        )}
      </div>
      <p className="flex items-start gap-2 rounded-lg border border-[var(--review-tone-18)] border-l-[3px] border-l-[var(--review-gold)] bg-[var(--review-tone-35)] px-3 py-2.5 text-sm text-[var(--review-dim)]">
        <Info className="mt-0.5 size-4 shrink-0 text-[var(--review-gold-ink)]" aria-hidden />
        <span>
          <strong className="text-[var(--review-ink)]">
            Aucune validation depuis la file.
          </strong>{" "}
          Ouvrez un dossier avec Revoir pour approuver, corriger ou
          rejeter dans sa revue.
        </span>
      </p>
      {showLoading ? (
        <section className="review-panel px-5 py-8" aria-busy="true">
          <p role="status" className="text-sm text-[var(--review-dim)]">
            Chargement de la file…
          </p>
          <div aria-hidden className="mt-4 space-y-3">
            {[0, 1, 2].map((row) => (
              <div
                key={row}
                className="h-14 animate-pulse rounded-lg bg-[var(--review-sand)]"
              />
            ))}
          </div>
        </section>
      ) : tasks.isError ? (
        <section
          role="alert"
          className="rounded-[13px] border border-[var(--review-tone-22)] bg-[var(--review-red-bg)] px-5 py-6 text-[var(--review-tone-8)]"
        >
          <h2 className="font-semibold">File de revue indisponible</h2>
          <p className="mt-1 text-sm [overflow-wrap:anywhere]">
            {tasks.error.message}
          </p>
          <Button
            type="button"
            size="sm"
            variant="outline"
            className="mt-3 h-9 bg-[var(--review-panel)] px-4"
            onClick={() => void tasks.refetch()}
          >
            Réessayer
          </Button>
        </section>
      ) : (tasks.data?.tasks.length ?? 0) === 0 ? (
        <section className="review-panel px-5 py-10 text-center">
          <h2 className="review-title text-2xl">{EMPTY_MESSAGES[tab].title}</h2>
          <p className="mx-auto mt-2 max-w-md text-sm text-[var(--review-dim)]">
            {EMPTY_MESSAGES[tab].text}
          </p>
        </section>
      ) : tab === "ALL" ? (
        <>
          <QueueGroup
            title="À valider"
            tasks={groups.open}
            thresholdBp={thresholdBp}
            onReview={onReview}
            reviewRef={reviewRef}
          />
          <QueueGroup
            title="Bloqués"
            tasks={groups.blocked}
            thresholdBp={thresholdBp}
            onReview={onReview}
            reviewRef={reviewRef}
          />
        </>
      ) : (
        <QueueGroup
          title={null}
          tasks={tasks.data?.tasks ?? []}
          thresholdBp={thresholdBp}
          onReview={onReview}
          reviewRef={reviewRef}
        />
      )}
    </div>
  )
}

export default function InvoicesPage() {
  const tenant = useTenant()
  const canWrite = tenant.scopes.some(
    (scope) => scope === "hitl" || scope === "admin",
  )
  if (tenant.tenantId) {
    return <HitlQueue tenantId={tenant.tenantId} canWrite={canWrite} />
  }
  return (
    <div className="hitl-review space-y-4">
      <QueueHeader
        thresholdBp={DEFAULT_CONFIDENCE_THRESHOLD_BP}
        settingsError={false}
      />
      <section className="review-panel px-5 py-8">
        <p className="text-sm text-[var(--review-dim)]">
          {tenant.isConfigured && tenant.isLoading
            ? "Vérification de la connexion…"
            : (tenant.error?.message ?? "Connectez l’API pour voir la file de revue.")}{" "}
          <Link
            to="/settings"
            className="font-semibold text-[var(--review-pine)] underline"
          >
            Ouvrir les réglages
          </Link>
        </p>
      </section>
    </div>
  )
}
