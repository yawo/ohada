// Tableau de bord comptable (#155) : accueil en lecture seule,
// maquette validée (vert pin, sable, or, titres serif, chiffres
// tabulaires — tokens --review-* de #152). Première décision :
// les dossiers à traiter et leur revue ; rapprochement, périmètre
// pays et dernières écritures comptabilisées ensuite.
//
// Garde-fous : aucune mutation, aucun polling, aucune requête
// métier avant résolution du tenant (useTenant). Chaque carte
// distingue chargement / vrai zéro / indisponible, avec relance ;
// une erreur sur une carte ne masque pas les autres ni n'affiche
// de faux zéros. Les compteurs de file sont ceux du serveur pour
// tout le tenant, jamais calculés sur l'aperçu. Aucune donnée de
// démonstration codée en dur : tout vient de l'API du tenant.

import { useQuery } from "@tanstack/react-query"
import { Link } from "react-router-dom"
import {
  ArrowLeftRight,
  ArrowRight,
  BookOpen,
  ChevronRight,
  Info,
  Landmark,
  Lock,
  MapPin,
} from "lucide-react"
import { useTenant } from "@/api/tenant"
import { Button } from "@/components/ui/button"
import { cn } from "@/lib/utils"
import { formatXof } from "@/lib/money"
import {
  formatInvoiceDate,
  hitlTasksKey,
  loadHitlTasks,
  queueReasonTone,
  queueTtcLabel,
  visibleQueueReasons,
  type HitlQueueTask,
} from "../invoices/hitl"
import {
  loadFinancialAccounts,
  loadStatementLines,
} from "../reconciliation/accounts"
import { loadJournals } from "../ledger/catalogues"
import { listJournalEntries } from "../ledger/entries"
import { loadTenantSettings, tenantSettingsKey } from "../settings/settingsQuery"
import {
  activeCountryCode,
  DASHBOARD_COUNTRIES,
  queuePreview,
  statementLineCounts,
} from "./dashboard"

const NBSP = "\u00a0"

function CardError({
  title,
  message,
  onRetry,
}: {
  title: string
  message: string
  onRetry: () => void
}) {
  return (
    <div
      role="alert"
      className="rounded-lg border border-[var(--review-tone-22)] bg-[var(--review-red-bg)] px-4 py-3 text-[var(--review-tone-8)]"
    >
      <p className="text-sm font-semibold">{title}</p>
      <p className="mt-0.5 text-sm [overflow-wrap:anywhere]">{message}</p>
      <Button
        type="button"
        size="sm"
        variant="outline"
        className="mt-2 h-8 bg-[var(--review-panel)] px-3"
        onClick={onRetry}
      >
        Réessayer
      </Button>
    </div>
  )
}

function CardLoading({ label }: { label: string }) {
  return (
    <div aria-busy="true">
      <p role="status" className="text-sm text-[var(--review-dim)]">
        {label}
      </p>
      <div aria-hidden className="mt-3 space-y-2">
        {[0, 1].map((row) => (
          <div
            key={row}
            className="h-10 animate-pulse rounded-lg bg-[var(--review-sand)]"
          />
        ))}
      </div>
    </div>
  )
}

function QueuePreviewRow({ task }: { task: HitlQueueTask }) {
  const { summary } = task
  const blocked = task.status === "BLOCKED"
  const { primary, expert } = visibleQueueReasons(task)
  const primaryTone = primary
    ? queueReasonTone(primary, task.status, "primary")
    : "neutral"
  const supplier = summary.supplier_name ?? "Fournisseur non disponible"
  return (
    <li className="grid grid-cols-[minmax(0,1fr)_auto] items-start gap-x-3 gap-y-1 px-4 py-3 sm:px-5">
      <div className="min-w-0">
        <p
          className={cn(
            "text-sm font-bold leading-snug [overflow-wrap:anywhere]",
            summary.supplier_name === null &&
              "font-normal italic text-[var(--review-soft)]",
          )}
        >
          {supplier}
        </p>
        <p
          className={cn(
            "mt-0.5 text-[11px] [overflow-wrap:anywhere]",
            summary.invoice_reference
              ? "text-[var(--review-soft)]"
              : "italic text-[var(--review-soft)]",
          )}
        >
          {summary.invoice_reference ?? "Référence non disponible"}
        </p>
      </div>
      <p
        className={cn(
          "review-amount text-[15px]",
          summary.total_ttc_xof !== null
            ? "font-bold"
            : blocked
              ? "font-bold text-[var(--review-red)]"
              : "italic text-[var(--review-soft)]",
        )}
      >
        {summary.total_ttc_xof !== null
          ? queueTtcLabel(task).replace(/\u00a0XOF$/, "")
          : queueTtcLabel(task)}
        {summary.total_ttc_xof !== null && (
          <span className="text-[11px] font-bold text-[var(--review-soft)]">
            {"\u00a0XOF"}
          </span>
        )}
      </p>
      <div className="col-span-2 flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1">
        <span
          className={cn(
            "inline-flex items-center gap-1.5 rounded-full px-2 py-0.5 text-[11px] font-bold",
            blocked
              ? "bg-[var(--review-red-bg)] text-[var(--review-red)]"
              : "bg-[var(--review-amber-bg)] text-[var(--review-gold-ink)]",
          )}
        >
          {blocked ? (
            <Lock className="size-3" aria-hidden />
          ) : (
            <span className="size-1.5 rounded-full bg-current" aria-hidden />
          )}
          {blocked ? "Bloqué" : "À valider"}
        </span>
        <div className="min-w-0 flex-1 basis-48">
          {primary ? (
            <p
              className={cn(
                "text-[11px] leading-snug [overflow-wrap:anywhere]",
                primaryTone === "red"
                  ? "font-bold text-[var(--review-red)]"
                  : "text-[var(--review-dim)]",
              )}
            >
              {primary.label || "Motif non disponible"}
            </p>
          ) : expert === null ? (
            <p className="text-[11px] italic text-[var(--review-soft)]">
              Motif non disponible
            </p>
          ) : null}
          {expert && (
            <p className="mt-0.5 flex items-start gap-1 text-[11px] font-bold leading-snug text-[var(--review-green-ink)] [overflow-wrap:anywhere]">
              <Info className="mt-px size-3 shrink-0" aria-hidden />
              <span>
                {expert.label && expert.label !== "Note experte non bloquante"
                  ? expert.label
                  : "Note experte"}
                {expert.message && expert.message !== expert.label
                  ? ` · ${expert.message}`
                  : ""}
              </span>
            </p>
          )}
        </div>
        <Link
          to={`/invoices?task=${encodeURIComponent(task.id)}`}
          aria-label={`Revoir le dossier ${supplier}`}
          className="inline-flex items-center gap-1 rounded-md border border-[var(--review-tone-14)] px-2 py-1 text-xs font-bold text-[var(--review-pine)] hover:bg-[var(--review-green-bg)]"
        >
          Revoir
          <ChevronRight className="size-3" aria-hidden />
        </Link>
      </div>
    </li>
  )
}

function QueueCard() {
  // Même clé que la file « Tous » page 1 (#153) : cache partagé,
  // compteurs globaux serveur, aucun polling propre à l'accueil.
  const queue = useQuery({
    queryKey: [...hitlTasksKey, "ALL", 0],
    retry: false,
    queryFn: ({ signal }) => loadHitlTasks(signal, undefined, undefined, 0),
  })
  const counts = queue.data?.counts
  const preview = queuePreview(queue.data?.tasks ?? [])
  return (
    <section
      aria-labelledby="dashboard-review"
      className="review-panel min-w-0 overflow-hidden"
    >
      <div className="relative overflow-hidden bg-[var(--review-pine)] px-5 py-5 text-[#fffdf7] sm:px-6">
        <div
          aria-hidden
          className="pointer-events-none absolute -right-14 -top-60 size-[420px] rounded-full border border-white/10 shadow-[0_0_0_21px_rgb(255_255_255/0.03),0_0_0_46px_rgb(255_255_255/0.03)]"
        />
        <div className="relative flex flex-wrap items-center justify-between gap-4">
          <div className="min-w-0">
            <p className="text-[10px] font-bold uppercase tracking-[0.16em] text-[#f2d28e]">
              Revue comptable
            </p>
            <h2
              id="dashboard-review"
              className="review-title mt-1 text-3xl leading-tight sm:text-4xl"
            >
              {counts === undefined ? (
                "Dossiers à traiter"
              ) : (
                <>
                  <span className="font-sans font-bold text-[#f3d391]">
                    {counts.total}
                  </span>{" "}
                  {counts.total > 1
                    ? "dossiers à traiter"
                    : "dossier à traiter"}
                </>
              )}
            </h2>
            {counts !== undefined && (
              <p className="mt-2 flex flex-wrap items-center gap-x-2 text-[13px] text-[#e3eae6]">
                <span>
                  <strong className="text-[#f7f7f3]">{counts.open}</strong> à
                  valider
                </span>
                <span aria-hidden className="text-[#a2baae]">
                  ·
                </span>
                <span>
                  <strong className="text-[#f7f7f3]">{counts.blocked}</strong>{" "}
                  {counts.blocked > 1 ? "bloqués" : "bloqué"}
                </span>
              </p>
            )}
          </div>
          <Link
            to="/invoices"
            className="inline-flex h-11 items-center gap-2 rounded-lg bg-[var(--review-gold)] px-4 text-[13px] font-bold text-[#2d2519] hover:bg-[#efd49c] focus-visible:outline-2 focus-visible:outline-offset-3 focus-visible:outline-[#f2d28e]"
          >
            Ouvrir la file de revue
            <ArrowRight className="size-4" aria-hidden />
          </Link>
        </div>
      </div>
      <div className="flex flex-wrap items-baseline justify-between gap-2 px-4 pb-1 pt-3.5 sm:px-5">
        <h3 className="review-title text-[23px]">Dossiers en attente</h3>
        <p className="text-xs text-[var(--review-soft)]">
          À valider, puis bloqués
        </p>
      </div>
      {queue.isPending ? (
        <div className="px-4 pb-4 sm:px-5">
          <CardLoading label="Chargement de la file de revue…" />
        </div>
      ) : queue.isError ? (
        <div className="px-4 pb-4 sm:px-5">
          <CardError
            title="File de revue indisponible"
            message={queue.error.message}
            onRetry={() => void queue.refetch()}
          />
        </div>
      ) : preview.length === 0 ? (
        <p className="px-4 pb-5 pt-2 text-sm text-[var(--review-dim)] sm:px-5">
          Aucun dossier en attente. Les pièces routées en revue HITL
          apparaîtront ici.
        </p>
      ) : (
        <ul className="divide-y divide-[var(--review-rule)]">
          {preview.map((task) => (
            <QueuePreviewRow key={task.id} task={task} />
          ))}
        </ul>
      )}
      <p className="flex items-center gap-2 border-t border-[var(--review-rule)] bg-[var(--review-tone-36)] px-4 py-2.5 text-xs text-[var(--review-dim)] sm:px-5">
        <Info
          className="size-3.5 shrink-0 text-[var(--review-gold-ink)]"
          aria-hidden
        />
        Les décisions se prennent dans la revue du dossier.
      </p>
    </section>
  )
}

function ReconciliationCard({ tenantId }: { tenantId: string }) {
  // Mêmes clés que l'écran de rapprochement : compte par défaut =
  // premier compte renvoyé, seules ses lignes sont chargées.
  const rootKey = ["tenant", tenantId, "reconciliation"] as const
  const accounts = useQuery({
    queryKey: [...rootKey, "accounts"],
    retry: false,
    queryFn: ({ signal }) => loadFinancialAccounts(tenantId, signal),
  })
  const account = accounts.data?.financial_accounts[0]
  const lines = useQuery({
    queryKey: [...rootKey, "lines", account?.id],
    enabled: account !== undefined,
    retry: false,
    queryFn: ({ signal }) => {
      if (!account) throw new Error("Aucun compte financier.")
      return loadStatementLines(tenantId, account.id, signal)
    },
  })
  const counts =
    lines.data === undefined ? null : statementLineCounts(lines.data.lines)
  return (
    <section
      aria-labelledby="dashboard-reconciliation"
      className="review-panel min-w-0 px-5 py-4"
    >
      <div className="flex items-center gap-2.5">
        <span className="grid size-[34px] shrink-0 place-items-center rounded-lg bg-[var(--review-green-bg)] text-[var(--review-pine)]">
          <ArrowLeftRight className="size-[17px]" aria-hidden />
        </span>
        <h2 id="dashboard-reconciliation" className="review-title text-2xl">
          Rapprochement
        </h2>
      </div>
      {accounts.isPending ? (
        <div className="mt-3">
          <CardLoading label="Chargement des comptes…" />
        </div>
      ) : accounts.isError ? (
        <div className="mt-3">
          <CardError
            title="Comptes indisponibles"
            message={accounts.error.message}
            onRetry={() => void accounts.refetch()}
          />
        </div>
      ) : account === undefined ? (
        <p className="mt-3 text-sm text-[var(--review-dim)]">
          Aucun compte financier pour ce tenant. Importez un relevé pour
          commencer le rapprochement.
        </p>
      ) : (
        <>
          <p className="mt-2 text-xs text-[var(--review-soft)]">
            Lignes du relevé ·{" "}
            <span className="[overflow-wrap:anywhere]">{account.label}</span>
          </p>
          {lines.isPending ? (
            <div className="mt-3">
              <CardLoading label="Chargement du relevé…" />
            </div>
          ) : lines.isError ? (
            <div className="mt-3">
              <CardError
                title="Relevé indisponible"
                message={lines.error.message}
                onRetry={() => void lines.refetch()}
              />
            </div>
          ) : (
            counts !== null && (
              <div className="my-2.5 grid grid-cols-2 border-y border-[var(--review-rule)] py-2">
                <div>
                  <strong className="block text-[25px] leading-tight text-[var(--review-pine)]">
                    {counts.suggested}
                  </strong>
                  <span className="text-xs text-[var(--review-dim)]">
                    avec suggestion
                  </span>
                </div>
                <div className="border-l border-[var(--review-rule)] pl-3.5">
                  <strong className="block text-[25px] leading-tight text-[var(--review-pine)]">
                    {counts.unmatched}
                  </strong>
                  <span className="text-xs text-[var(--review-dim)]">
                    sans suggestion
                  </span>
                </div>
              </div>
            )
          )}
        </>
      )}
      <Link
        to="/reconciliation"
        className="mt-1 inline-flex items-center gap-1.5 text-[13px] font-bold text-[var(--review-pine)] hover:underline"
      >
        Ouvrir le rapprochement
        <ArrowRight className="size-3.5" aria-hidden />
      </Link>
    </section>
  )
}

function CountryCard({ tenantId }: { tenantId: string }) {
  const settings = useQuery({
    queryKey: tenantSettingsKey(tenantId),
    retry: false,
    queryFn: ({ signal }) => loadTenantSettings(tenantId, signal),
  })
  const active = activeCountryCode(settings.data?.country_code)
  return (
    <section
      aria-labelledby="dashboard-scope"
      className="review-panel min-w-0 px-5 py-4"
    >
      <div className="flex items-center gap-2.5">
        <span className="grid size-[34px] shrink-0 place-items-center rounded-lg bg-[var(--review-sand)] text-[var(--review-gold-ink)]">
          <MapPin className="size-[17px]" aria-hidden />
        </span>
        <h2 id="dashboard-scope" className="review-title text-2xl">
          Dossiers par pays
        </h2>
      </div>
      {settings.isPending ? (
        <div className="mt-3">
          <CardLoading label="Chargement du périmètre pays…" />
        </div>
      ) : settings.isError ? (
        <div className="mt-3">
          <CardError
            title="Périmètre pays indisponible"
            message={settings.error.message}
            onRetry={() => void settings.refetch()}
          />
        </div>
      ) : null}
      <ul className="mt-2">
        {DASHBOARD_COUNTRIES.map((country) => {
          const isActive = active === country.code
          return (
            <li
              key={country.code}
              className={cn(
                "grid grid-cols-[26px_minmax(0,1fr)_auto] items-center gap-2 border-t border-[var(--review-rule)] py-1.5 text-[13px]",
                isActive && "font-bold text-[var(--review-pine)]",
              )}
            >
              <span
                className={cn(
                  "rounded border text-center text-[10px] font-bold leading-[17px]",
                  isActive
                    ? "border-[var(--review-tone-14)] bg-[var(--review-green-bg)] text-[var(--review-green-ink)]"
                    : "border-[var(--review-rule)] bg-[var(--review-sand)] text-[var(--review-soft)]",
                )}
              >
                {country.code}
              </span>
              <span className="min-w-0 [overflow-wrap:anywhere]">
                {country.name}
              </span>
              <span
                className={cn(
                  "text-[11px]",
                  isActive
                    ? "text-[var(--review-green-ink)]"
                    : "text-[var(--review-soft)]",
                )}
              >
                {isActive
                  ? "Dossier actif"
                  : active === null
                    ? "Non confirmé"
                    : "Hors périmètre"}
              </span>
            </li>
          )
        })}
      </ul>
      <p className="mt-2 text-xs text-[var(--review-soft)]">
        {active === null
          ? "Pays du dossier non confirmé."
          : "Les chiffres concernent le dossier actif."}
      </p>
    </section>
  )
}

function LedgerCard({ tenantId }: { tenantId: string }) {
  const entries = useQuery({
    queryKey: ["tenant", tenantId, "dashboard", "posted-entries"],
    retry: false,
    queryFn: ({ signal }) =>
      listJournalEntries(
        tenantId,
        { status: "POSTED", limit: 2, sort: "entry_date_desc" },
        signal,
      ),
  })
  // Nom du journal si le catalogue répond, code sinon : un échec du
  // catalogue ne masque jamais les écritures.
  const journals = useQuery({
    queryKey: ["ledger", tenantId, "journals"],
    retry: false,
    queryFn: ({ signal }) => loadJournals(tenantId, signal),
  })
  const journalLabel = (code: string) =>
    journals.data?.journals.find((journal) => journal.code === code)
      ?.label ?? code
  return (
    <section
      aria-labelledby="dashboard-ledger"
      className="review-panel min-w-0 overflow-hidden"
    >
      <div className="flex flex-wrap items-center justify-between gap-3 px-4 py-3.5 sm:px-5">
        <div className="flex min-w-0 items-center gap-2.5">
          <span className="grid size-[34px] shrink-0 place-items-center rounded-lg bg-[var(--review-green-bg)] text-[var(--review-pine)]">
            <BookOpen className="size-[17px]" aria-hidden />
          </span>
          <div className="min-w-0">
            <h2 id="dashboard-ledger" className="review-title text-2xl">
              Dernières écritures comptabilisées
            </h2>
            <p className="mt-0.5 text-xs text-[var(--review-soft)]">
              Hors propositions en attente de validation
            </p>
          </div>
        </div>
        <Link
          to="/ledger"
          className="inline-flex items-center gap-1.5 text-[13px] font-bold text-[var(--review-pine)] hover:underline"
        >
          Ouvrir le grand livre
          <ArrowRight className="size-3.5" aria-hidden />
        </Link>
      </div>
      {entries.isPending ? (
        <div className="px-4 pb-4 sm:px-5">
          <CardLoading label="Chargement des écritures…" />
        </div>
      ) : entries.isError ? (
        <div className="px-4 pb-4 sm:px-5">
          <CardError
            title="Écritures indisponibles"
            message={entries.error.message}
            onRetry={() => void entries.refetch()}
          />
        </div>
      ) : entries.data.entries.length === 0 ? (
        <p className="px-4 pb-5 text-sm text-[var(--review-dim)] sm:px-5">
          Aucune écriture comptabilisée pour le moment.
        </p>
      ) : (
        <ul className="divide-y divide-[var(--review-rule)] border-t border-[var(--review-rule)]">
          {entries.data.entries.map((entry) => (
            <li
              key={entry.id}
              className="grid grid-cols-[minmax(0,1fr)_auto] items-start gap-x-3 gap-y-1 px-4 py-2.5 text-[13px] sm:grid-cols-[130px_minmax(0,1fr)_140px_auto_auto] sm:items-center sm:px-5"
            >
              <span className="order-2 text-[var(--review-dim)] sm:order-none">
                {formatInvoiceDate(entry.entry_date) ?? entry.entry_date}
              </span>
              <span className="order-1 min-w-0 font-bold [overflow-wrap:anywhere] sm:order-none">
                {entry.description.trim() !== ""
                  ? entry.description
                  : "Écriture sans libellé"}
              </span>
              <span className="order-3 min-w-0 text-[var(--review-dim)] [overflow-wrap:anywhere] sm:order-none">
                {journalLabel(entry.journal_code)}
              </span>
              <span className="review-amount order-1 text-[15px] font-bold sm:order-none">
                {formatXof(entry.total_xof)
                  .replace(/ XOF$/, "")
                  .replace(/ /g, NBSP)}
                <span className="text-[11px] font-bold text-[var(--review-soft)]">
                  {"\u00a0XOF"}
                </span>
              </span>
              <span className="order-4 col-span-2 justify-self-end sm:order-none sm:col-span-1">
                <span className="inline-flex items-center gap-1.5 rounded-full bg-[var(--review-green-bg)] px-2 py-0.5 text-[11px] font-bold text-[var(--review-green-ink)]">
                  <span
                    className="size-1.5 rounded-full bg-current"
                    aria-hidden
                  />
                  Comptabilisée
                </span>
              </span>
            </li>
          ))}
        </ul>
      )}
    </section>
  )
}

export default function DashboardPage() {
  const tenant = useTenant()
  return (
    <div className="hitl-review !rounded-none !p-0">
      <div className="mb-6 flex flex-wrap items-end justify-between gap-4">
        <div className="min-w-0">
          <p className="text-[10px] font-bold uppercase tracking-[0.16em] text-[var(--review-gold-ink)]">
            Espace comptable
          </p>
          <h1 className="review-title mt-1 text-[41px] leading-none sm:text-[54px]">
            Tableau de bord
          </h1>
          <p className="mt-2 text-[15px] text-[var(--review-dim)]">
            Traitez les dossiers en attente, puis suivez les écritures et
            les relevés.
          </p>
        </div>
      </div>
      {tenant.tenantId ? (
        <>
          <div className="grid items-start gap-[18px] lg:grid-cols-[minmax(0,1fr)_390px]">
            <QueueCard />
            <div className="grid gap-3.5 sm:grid-cols-2 lg:grid-cols-1">
              <ReconciliationCard tenantId={tenant.tenantId} />
              <CountryCard tenantId={tenant.tenantId} />
            </div>
          </div>
          <div className="mt-[18px]">
            <LedgerCard tenantId={tenant.tenantId} />
          </div>
        </>
      ) : (
        <section className="review-panel px-5 py-8">
          <p className="flex items-start gap-2 text-sm text-[var(--review-dim)]">
            <Landmark
              className="mt-0.5 size-4 shrink-0 text-[var(--review-pine)]"
              aria-hidden
            />
            <span>
              {tenant.isConfigured && tenant.isLoading
                ? "Vérification de la connexion…"
                : (tenant.error?.message ??
                  "Connectez l’API pour voir le tableau de bord.")}{" "}
              <Link
                to="/settings"
                className="font-bold text-[var(--review-pine)] underline"
              >
                Ouvrir les réglages
              </Link>
            </span>
          </p>
        </section>
      )}
      <footer className="mt-3.5 flex flex-wrap items-center justify-between gap-4 text-[11px] text-[var(--review-soft)]">
        <p>
          <span className="font-bold text-[var(--review-gold-ink)]">
            OHADA
          </span>{" "}
          · SYSCOHADA · Montants en XOF
        </p>
        <p>Vue d’ensemble en lecture seule</p>
      </footer>
    </div>
  )
}
