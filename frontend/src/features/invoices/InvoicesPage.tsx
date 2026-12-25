// File de revue comptable (#153, continuité #152) : onglets
// Tous / À valider / Bloqués avec compteurs sur toute la file,
// groupes séparés en vue Tous, résumé par ligne servi par
// GET /hitl (fournisseur, référence/date de facture, pays, TTC
// validé, motif principal, note experte, confiance). Filtre et
// tri sont serveur, avant pagination. La file ne décide rien :
// « Revoir » ouvre le HitlDetail existant, aucune validation
// depuis la file. Valeurs absentes affichées telles quelles
// (« Non validé » / « Non disponible » / « Non notée »), jamais 0.

import { useState } from "react"
import { useQuery } from "@tanstack/react-query"
import { Link } from "react-router-dom"
import { useTenant } from "@/api/tenant"
import {
  DEFAULT_CONFIDENCE_THRESHOLD_BP,
  countryLabel,
  formatConfidenceBp,
  formatInvoiceDate,
  formatQueueXof,
  loadHitlTasks,
  type HitlQueueStatus,
  type TaskSummary,
} from "./hitl"
import { loadTenantSettings } from "../settings/settingsQuery"
import { HitlDetail } from "./HitlDetail"

type QueueFilter = "ALL" | HitlQueueStatus

const PAGE_SIZE = 50

const FILTERS: { value: QueueFilter; label: string }[] = [
  { value: "ALL", label: "Tous" },
  { value: "OPEN", label: "À valider" },
  { value: "BLOCKED", label: "Bloqués" },
]

function StateCell({ task }: { task: TaskSummary }) {
  const blocked = task.status === "BLOCKED"
  const reason = task.primary_reason
  // Validation humaine normale + note experte : la note verte porte
  // l'information, le motif générique ne la double pas (#152).
  const showReason =
    reason !== null &&
    !(task.expert_note !== null && reason.code === "HUMAN_VALIDATION_REQUIRED")
  return (
    <>
      <span className={blocked ? "queue-pill queue-pill-blocked" : "queue-pill"}>
        {blocked ? "Bloqué" : "À valider"}
      </span>
      {showReason && (
        <span
          className={
            blocked
              ? "queue-reason queue-reason-blocked"
              : reason.code === "HUMAN_VALIDATION_REQUIRED"
                ? "queue-reason"
                : "queue-reason queue-reason-flagged"
          }
        >
          {reason.label}
          {(blocked || reason.code === "UNVERIFIED_TAX_RULE") &&
            reason.message !== null && (
              <span className="queue-reason-message">{reason.message}</span>
            )}
        </span>
      )}
      {task.expert_note !== null && (
        <span className="queue-reason queue-reason-expert">
          Note experte · {task.expert_note}
        </span>
      )}
      {!showReason && task.expert_note === null && (
        <span className="queue-reason">
          {blocked ? "Approbation indisponible" : "Validation humaine requise"}
        </span>
      )}
    </>
  )
}

function QueueRow({
  task,
  thresholdBp,
  onReview,
}: {
  task: TaskSummary
  thresholdBp: number
  onReview: (taskId: string) => void
}) {
  const blocked = task.status === "BLOCKED"
  const lowConfidence =
    task.confidence_bp !== null && task.confidence_bp < thresholdBp
  const reviewLabel = task.invoice_reference ?? task.supplier_name ?? task.id
  return (
    <tr className={blocked ? "queue-item queue-item-blocked" : "queue-item"}>
      <td className="queue-cell-supplier">
        <span className="queue-supplier">
          <span className="queue-doc" aria-hidden="true">
            <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.65" strokeLinecap="round" strokeLinejoin="round">
              <path d="M14 3H6a1 1 0 0 0-1 1v16a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1V8Zm0 0v5h5M8.5 13h7m-7 4h7" />
            </svg>
          </span>
          <span className="queue-supplier-text">
            <strong>{task.supplier_name ?? "Non disponible"}</strong>
            {task.supplier_name === null && (
              <span className="queue-description">{task.description}</span>
            )}
          </span>
        </span>
      </td>
      <td className="queue-cell-ref">
        <span className="queue-reference">
          {task.invoice_reference ?? "Non disponible"}
        </span>
        <span className="queue-date">
          {task.invoice_date === null
            ? "Non disponible"
            : formatInvoiceDate(task.invoice_date)}
        </span>
      </td>
      <td className="queue-cell-country">
        <span
          className="queue-country"
          title={countryLabel(task.country_code)}
          aria-label={countryLabel(task.country_code)}
        >
          <i
            aria-hidden="true"
            className={`queue-flag queue-flag-${task.country_code.toLowerCase()}`}
          />
          {task.country_code}
        </span>
      </td>
      <td className="queue-cell-amount">
        <span className="queue-mobile-label">TTC · XOF</span>
        {task.total_ttc_xof !== null ? (
          <span className="queue-amount">{formatQueueXof(task.total_ttc_xof)}</span>
        ) : (
          <span className="queue-missing">
            {blocked ? "Non validé" : "Non disponible"}
          </span>
        )}
      </td>
      <td className="queue-cell-state">
        <StateCell task={task} />
      </td>
      <td className="queue-cell-confidence">
        <span className="queue-mobile-label queue-mobile-score">Confiance IA</span>
        {task.confidence_bp === null ? (
          <span className="queue-score queue-score-empty">Non notée</span>
        ) : (
          <span
            className={lowConfidence ? "queue-score queue-score-low" : "queue-score"}
            title={
              lowConfidence
                ? `Sous le seuil de confiance du tenant (${thresholdBp} bp) ; le score seul n'autorise ni n'interdit une décision`
                : undefined
            }
          >
            {formatConfidenceBp(task.confidence_bp)}
          </span>
        )}
      </td>
      <td className="queue-cell-action">
        <button
          type="button"
          className="queue-review"
          aria-label={`Revoir ${reviewLabel}`}
          onClick={() => onReview(task.id)}
        >
          Revoir
          <svg aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.65" strokeLinecap="round" strokeLinejoin="round">
            <path d="m9 6 6 6-6 6" />
          </svg>
        </button>
      </td>
    </tr>
  )
}

function GroupRow({
  blocked,
  count,
}: {
  blocked: boolean
  count: number
}) {
  return (
    <tr className={blocked ? "queue-group queue-group-blocked" : "queue-group"}>
      <th colSpan={7} scope="colgroup">
        <span className="queue-group-mark">
          {blocked ? "Dossiers bloqués" : "Dossiers à valider"}
          <span className="queue-group-count">{count}</span>
        </span>
        <span className="queue-group-note">
          {blocked ? "Approbation indisponible" : "Décision comptable attendue"}
        </span>
      </th>
    </tr>
  )
}

function HitlQueue({ tenantId, canWrite }: { tenantId: string; canWrite: boolean }) {
  const [selectedTaskId, setSelectedTaskId] = useState<string | null>(null)
  const [filter, setFilter] = useState<QueueFilter>("ALL")
  const [offset, setOffset] = useState(0)
  const settings = useQuery({
    queryKey: ["tenant", tenantId, "settings"],
    retry: false,
    queryFn: ({ signal }) => loadTenantSettings(tenantId, signal),
  })
  const thresholdBp =
    settings.data?.hitl_confidence_threshold_bp ?? DEFAULT_CONFIDENCE_THRESHOLD_BP
  const tasks = useQuery({
    queryKey: ["hitl", "tasks", filter, offset],
    retry: false,
    refetchInterval: 15_000,
    queryFn: ({ signal }) =>
      loadHitlTasks(signal, undefined, {
        status: filter === "ALL" ? undefined : filter,
        limit: PAGE_SIZE,
        offset,
      }),
  })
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
  const rows = tasks.data?.tasks ?? []
  // Compteurs serveur sur toute la file ; repli défensif sur la page
  // si un backend antérieur ne les sert pas encore.
  const counts = tasks.data?.counts ?? {
    total: rows.length,
    open: rows.filter((task) => task.status === "OPEN").length,
    blocked: rows.filter((task) => task.status === "BLOCKED").length,
  }
  const countFor = (value: QueueFilter) =>
    value === "ALL" ? counts.total : value === "OPEN" ? counts.open : counts.blocked
  const filteredTotal = countFor(filter)
  const openRows = rows.filter((task) => task.status === "OPEN")
  const blockedRows = rows.filter((task) => task.status === "BLOCKED")
  const showGroups = filter === "ALL"
  return (
    <div className="hitl-review hitl-queue">
      <div className="queue-intro">
        <h1 className="review-title queue-title">File de revue</h1>
        <p>Validez les propositions prêtes et examinez les dossiers bloqués.</p>
      </div>
      <section className="queue-panel" aria-label="Dossiers à revoir">
        <div className="queue-tools">
          <div className="queue-tabs" role="group" aria-label="Filtrer par état">
            {FILTERS.map(({ value, label }) => (
              <button
                key={value}
                type="button"
                className="queue-tab"
                aria-pressed={filter === value}
                onClick={() => {
                  setFilter(value)
                  setOffset(0)
                }}
              >
                {label}
                <span className="queue-tab-count">{countFor(value)}</span>
              </button>
            ))}
          </div>
          <span className="queue-sort" aria-label="Tri : plus anciens d’abord">
            Plus anciens d’abord
          </span>
        </div>
        {tasks.isPending ? (
          <p role="status" className="queue-state-message">
            Chargement de la file…
          </p>
        ) : tasks.isError ? (
          <p role="alert" className="queue-state-message queue-error">
            {tasks.error.message}
          </p>
        ) : rows.length === 0 ? (
          <p className="queue-state-message">
            {counts.total === 0
              ? "Aucune tâche ouverte. Les pièces uploadées apparaissent ici quand le backend les route en HITL."
              : filter === "BLOCKED"
                ? "Aucun dossier bloqué."
                : filter === "OPEN"
                  ? "Aucun dossier à valider."
                  : "Aucun dossier sur cette page."}
          </p>
        ) : (
          <table className="queue-table" aria-label="File de revue des factures">
            <colgroup>
              <col className="queue-col-supplier" />
              <col className="queue-col-ref" />
              <col className="queue-col-country" />
              <col className="queue-col-amount" />
              <col className="queue-col-state" />
              <col className="queue-col-confidence" />
              <col className="queue-col-action" />
            </colgroup>
            <thead>
              <tr>
                <th scope="col">Fournisseur</th>
                <th scope="col">Facture</th>
                <th scope="col">Pays</th>
                <th scope="col" className="queue-th-amount">
                  TTC <span className="queue-th-unit">· XOF</span>
                </th>
                <th scope="col">État et motif</th>
                <th scope="col" className="queue-th-confidence">
                  Confiance IA
                </th>
                <th scope="col" className="queue-th-action" aria-label="Action" />
              </tr>
            </thead>
            <tbody>
              {showGroups && openRows.length > 0 && (
                <GroupRow blocked={false} count={counts.open} />
              )}
              {openRows.map((task) => (
                <QueueRow
                  key={task.id}
                  task={task}
                  thresholdBp={thresholdBp}
                  onReview={setSelectedTaskId}
                />
              ))}
              {showGroups && blockedRows.length > 0 && (
                <GroupRow blocked count={counts.blocked} />
              )}
              {blockedRows.map((task) => (
                <QueueRow
                  key={task.id}
                  task={task}
                  thresholdBp={thresholdBp}
                  onReview={setSelectedTaskId}
                />
              ))}
            </tbody>
          </table>
        )}
        <div className="queue-foot">
          <span>
            {rows.length} dossier{rows.length > 1 ? "s" : ""} affiché
            {rows.length > 1 ? "s" : ""}
            {filteredTotal > rows.length ? ` sur ${filteredTotal}` : ""}
          </span>
          <span className="queue-foot-actions">
            {offset > 0 && (
              <button
                type="button"
                className="queue-page-button"
                onClick={() => setOffset(Math.max(0, offset - PAGE_SIZE))}
              >
                Précédent
              </button>
            )}
            {offset + rows.length < filteredTotal && (
              <button
                type="button"
                className="queue-page-button"
                onClick={() => setOffset(offset + PAGE_SIZE)}
              >
                Suivant
              </button>
            )}
            <span className="queue-no-validation">
              Aucune validation depuis la file
            </span>
          </span>
        </div>
      </section>
      <p className="queue-caption">
        <strong>À propos du tri :</strong> dossiers à valider en premier, puis
        par date d’arrivée dans chaque groupe.
      </p>
    </div>
  )
}

export default function InvoicesPage() {
  const tenant = useTenant()
  const canWrite = tenant.scopes.some(
    (scope) => scope === "hitl" || scope === "admin",
  )
  return (
    <section className="space-y-4">
      {!tenant.tenantId ? (
        <>
          <h1 className="text-2xl font-semibold">Factures / File HITL</h1>
          <p className="text-sm">
            {tenant.isConfigured && tenant.isLoading
              ? "Vérification de la connexion…"
              : (tenant.error?.message ?? "Connectez l’API pour voir la file HITL.")}{" "}
            <Link to="/settings" className="underline">
              Ouvrir les réglages
            </Link>
          </p>
        </>
      ) : (
        <HitlQueue tenantId={tenant.tenantId} canWrite={canWrite} />
      )}
    </section>
  )
}
