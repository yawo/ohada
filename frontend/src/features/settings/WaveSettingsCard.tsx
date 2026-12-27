// Carte « Wave » des Réglages (#174), à côté de « Connexion API » :
// lecture seule — état du flag serveur, comptes Wave reliés,
// dernière synchronisation réussie, rappel go/no-go. Aucune saisie
// de clé, aucun PATCH : la clé vit dans l'environnement du serveur
// (OHADA_WAVE_API_KEY), l'activation réelle attend le feu vert
// séparé de docs/wave-sync.md.

import { useQueries, useQuery } from "@tanstack/react-query"
import { Lock, Waves } from "lucide-react"
import { useTenant } from "@/api/tenant"
import { loadFinancialAccounts } from "../reconciliation/accounts"
import { valueDateLabel } from "../reconciliation/presentation"
import {
  isWaveAccount,
  loadWaveBatches,
  waveApiErrorMessage,
  WAVE_BATCH_STATUS_LABELS,
} from "../reconciliation/waveSync"
import { loadTenantSettings, tenantSettingsKey } from "./settingsQuery"

const cardClass =
  "min-w-0 overflow-hidden rounded-[13px] border border-[var(--review-rule)] bg-[var(--review-panel)] shadow-[0_1px_2px_rgba(77,53,51,0.04)]"

export function WaveSettingsCard() {
  const tenant = useTenant()
  const tenantId = tenant.tenantId ?? ""
  const settings = useQuery({
    queryKey: tenantSettingsKey(tenantId),
    enabled: tenant.tenantId !== null,
    retry: false,
    queryFn: ({ signal }) => loadTenantSettings(tenantId, signal),
  })
  const accounts = useQuery({
    queryKey: ["tenant", tenantId, "reconciliation", "accounts"],
    enabled: tenant.tenantId !== null,
    retry: false,
    queryFn: ({ signal }) => loadFinancialAccounts(tenantId, signal),
  })
  const waveAccounts = (accounts.data?.financial_accounts ?? []).filter(isWaveAccount)
  const batchQueries = useQueries({
    queries: waveAccounts.map((account) => ({
      queryKey: ["tenant", tenantId, "reconciliation", "wave-batches", account.id] as const,
      retry: false,
      queryFn: ({ signal }: { signal: AbortSignal }) =>
        loadWaveBatches(tenantId, account.id, signal),
    })),
  })

  // Dernière synchronisation réussie : lot terminé sans erreur
  // (COMPLETED, ou TO_VERIFY dont la lecture est terminée mais qui
  // attend un arbitrage), tous comptes Wave confondus.
  type LastSuccess = { accountLabel: string; date: string; status: string }
  const lastSuccess = waveAccounts.reduce<LastSuccess | null>((best, account, index) => {
    for (const batch of batchQueries[index]?.data?.batches ?? []) {
      if (batch.status !== "COMPLETED" && batch.status !== "TO_VERIFY") continue
      if (best === null || batch.operator_date > best.date) {
        best = { accountLabel: account.label, date: batch.operator_date, status: batch.status }
      }
    }
    return best
  }, null)
  const batchesError = batchQueries.find((query) => query.isError)?.error

  return (
    <section aria-labelledby="wave-settings-heading" className={cardClass}>
      <div className="flex flex-wrap items-start gap-3 px-5 pt-5 sm:px-6 sm:pt-6">
        <span className="grid size-10 flex-none place-items-center rounded-[10px] bg-[#e7f0ea] text-[var(--review-pine)]">
          <Waves className="size-5" aria-hidden />
        </span>
        <div className="min-w-[180px] flex-1">
          <h2 id="wave-settings-heading" className="review-title text-[26px] leading-tight">
            Wave
          </h2>
          <p className="mt-0.5 text-[13px] text-[var(--review-dim)]">
            Synchronisation en lecture seule vers le rapprochement
          </p>
        </div>
        <span className="inline-flex flex-none items-center gap-1.5 rounded-full bg-[#f3eee9] px-2.5 py-1 text-[11px] font-bold text-[var(--review-dim)]">
          <Lock className="size-3" aria-hidden />
          Sans saisie de clé
        </span>
      </div>
      <div className="space-y-3 px-5 py-5 text-sm sm:px-6">
        {tenant.tenantId === null ? (
          <p role="status" className="text-[var(--review-dim)]">
            {tenant.isConfigured
              ? "État Wave en attente de la connexion…"
              : "Aucune connexion : connectez-vous pour afficher l'état Wave."}
          </p>
        ) : settings.isPending || accounts.isPending ? (
          <p role="status" className="text-[var(--review-dim)]">
            Chargement de l'état Wave…
          </p>
        ) : settings.isError || accounts.isError ? (
          <p role="alert" className="text-[var(--review-red)]">
            État Wave illisible :{" "}
            {waveApiErrorMessage(settings.error ?? accounts.error)}
          </p>
        ) : (
          <>
            <p role="status">
              {settings.data?.wave_enabled !== true ? (
                <>
                  <strong>Synchronisation désactivée</strong> sur ce serveur : aucun appel
                  Wave n'est possible.
                </>
              ) : settings.data?.wave_configured !== true ? (
                <>
                  <strong>Synchronisation activée mais non configurée</strong> côté serveur
                  (clé ou adresse absente) : aucune clé ne se saisit ici.
                </>
              ) : (
                <>
                  <strong>Synchronisation activée et configurée</strong> côté serveur,
                  déclenchée manuellement depuis le rapprochement.
                </>
              )}
            </p>
            <div>
              <h3 className="text-[13px] font-bold">Comptes Wave reliés</h3>
              {waveAccounts.length === 0 ? (
                <p className="mt-1 text-[var(--review-dim)]">
                  Aucun compte Wave pour ce tenant.
                </p>
              ) : (
                <ul className="mt-1 space-y-1">
                  {waveAccounts.map((account) => (
                    <li key={account.id} className="flex flex-wrap gap-x-2">
                      <span className="font-semibold">{account.label}</span>
                      <span className="text-[var(--review-dim)]">
                        ({account.ledger_account_code})
                      </span>
                      <span className="text-[var(--review-dim)]">
                        {account.is_active ? "Actif" : "Inactif"}
                      </span>
                    </li>
                  ))}
                </ul>
              )}
            </div>
            <p>
              <strong>Dernière synchronisation réussie :</strong>{" "}
              {batchesError ? (
                <span role="alert" className="text-[var(--review-red)]">
                  illisible ({waveApiErrorMessage(batchesError)})
                </span>
              ) : lastSuccess === null ? (
                "aucune pour le moment."
              ) : (
                <>
                  {valueDateLabel(lastSuccess.date)} · {lastSuccess.accountLabel}
                  {lastSuccess.status === "TO_VERIFY" &&
                    ` (${WAVE_BATCH_STATUS_LABELS.TO_VERIFY.toLowerCase()})`}
                </>
              )}
            </p>
          </>
        )}
        <p className="rounded-lg bg-[#faf6f2] px-3 py-2 text-[13px] text-[var(--review-dim)]">
          L'accès réel à Wave attend le go/no-go documenté : aucune activation, aucune clé
          réelle et aucun compte marchand ne sont branchés par cet écran.
        </p>
      </div>
    </section>
  )
}
