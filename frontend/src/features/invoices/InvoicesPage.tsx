// File HITL (issue #63) : liste des tâches OPEN, polling du compteur
// (GET /hitl/count), détail avec revue OCR et actions approve /
// correct / reject. Le seuil de confiance ambre vient des réglages du
// tenant (défaut 8500 bp) ; la file ne décide rien, elle affiche.

import { useState } from "react"
import { useQuery } from "@tanstack/react-query"
import { Link } from "react-router-dom"
import { useTenant } from "@/api/tenant"
import { Button } from "@/components/ui/button"
import {
  DEFAULT_CONFIDENCE_THRESHOLD_BP,
  formatConfidenceBp,
  loadHitlCount,
  loadHitlTasks,
} from "./hitl"
import { loadTenantSettings } from "../settings/settingsQuery"
import { HitlDetail } from "./HitlDetail"

function HitlQueue({ tenantId, canWrite }: { tenantId: string; canWrite: boolean }) {
  const [selectedTaskId, setSelectedTaskId] = useState<string | null>(null)
  const settings = useQuery({
    queryKey: ["tenant", tenantId, "settings"],
    retry: false,
    queryFn: ({ signal }) => loadTenantSettings(tenantId, signal),
  })
  const thresholdBp =
    settings.data?.hitl_confidence_threshold_bp ?? DEFAULT_CONFIDENCE_THRESHOLD_BP
  const count = useQuery({
    queryKey: ["hitl", "count"],
    retry: false,
    refetchInterval: 15_000,
    queryFn: ({ signal }) => loadHitlCount(signal),
  })
  const tasks = useQuery({
    queryKey: ["hitl", "tasks"],
    retry: false,
    refetchInterval: 15_000,
    queryFn: ({ signal }) => loadHitlTasks(signal),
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
  return (
    <div className="hitl-review space-y-4">
      <p className="text-sm text-[var(--review-dim)]">
        {count.isPending
          ? "Comptage des tâches ouvertes…"
          : count.isError
            ? `Compteur indisponible : ${count.error.message}`
            : `${count.data.count} tâche(s) ouverte(s) / dossier(s) bloqué(s)`}
        {" · "}
        seuil de confiance : {thresholdBp} bp
        {" ("}
        <Link className="underline" to="/settings">
          réglages
        </Link>
        {")"}
      </p>
      {tasks.isPending ? (
        <p role="status">Chargement de la file…</p>
      ) : tasks.isError ? (
        <p role="alert" className="text-sm text-destructive">
          {tasks.error.message}
        </p>
      ) : tasks.data.tasks.length === 0 ? (
        <p className="text-sm text-muted-foreground">
          Aucune tâche ouverte. Les pièces uploadées apparaissent ici quand
          le backend les route en HITL.
        </p>
      ) : (
        <ul className="space-y-2">
          {tasks.data.tasks.map((task) => (
            <li
              key={task.id}
              className="review-panel flex flex-wrap items-center justify-between gap-2 p-4"
            >
              <div className="min-w-0">
                <p className="font-medium">
                  {task.description}
                  {task.status === "BLOCKED" ? <span className="ml-2 rounded-full border border-[var(--review-tone-35)] bg-[var(--review-tone-36)] px-2 py-0.5 text-xs font-semibold text-[var(--review-red)]">Bloqué</span> : <span className="ml-2 rounded-full border border-[var(--review-tone-19)] bg-[var(--review-amber-bg)] px-2 py-0.5 text-xs font-semibold text-[var(--review-gold-ink)]">À valider</span>}
                </p>
                <p className="text-xs text-muted-foreground">
                  {task.status === "BLOCKED"
                    ? "Proposition bloquée, en tri : ni approuvable ni corrigeable"
                    : `Écriture du ${task.entry_date ?? "—"}`}{" "}
                  · créée le {task.created_at}
                </p>
              </div>
              <div className="flex w-full flex-wrap items-center justify-between gap-2 sm:w-auto sm:justify-end">
                <span className="text-sm">
                  {task.confidence_bp === null
                    ? "Confiance inconnue"
                    : `IA · ${formatConfidenceBp(task.confidence_bp)}`}
                </span>
                <Button
                  type="button"
                  size="sm"
                  onClick={() => setSelectedTaskId(task.id)}
                >
                  Revoir
                </Button>
              </div>
            </li>
          ))}
        </ul>
      )}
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
      <h1 className="text-2xl font-semibold">Factures / File HITL</h1>
      {!tenant.tenantId ? (
        <p className="text-sm">
          {tenant.isConfigured && tenant.isLoading
            ? "Vérification de la connexion…"
            : (tenant.error?.message ?? "Connectez l’API pour voir la file HITL.")}{" "}
          <Link to="/settings" className="underline">
            Ouvrir les réglages
          </Link>
        </p>
      ) : (
        <HitlQueue tenantId={tenant.tenantId} canWrite={canWrite} />
      )}
    </section>
  )
}
