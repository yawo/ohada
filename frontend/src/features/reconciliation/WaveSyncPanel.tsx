// Bloc « Synchroniser Wave » (#174) du rapprochement : compte
// MOBILE_MONEY/WAVE actif uniquement (le parent ne le monte que
// dans ce cas). Flag fermé ou clé absente : aucune synchro active,
// explication en français, aucune saisie de clé. Résumé du lot,
// candidats à vérifier en lecture seule (aucun bouton de
// résolution), lot TO_VERIFY explicite. La mutation vit dans le
// store partagé de waveSync.ts : changement de compte/dates/
// sélection ou aller-retour de route ne la perd pas et ne crée pas
// de second POST ; une erreur ne vide jamais la liste affichée et
// ne relance rien toute seule.

import { useState } from "react"
import { useQuery } from "@tanstack/react-query"
import { RefreshCw, TriangleAlert } from "lucide-react"
import { Button } from "@/components/ui/button"
import { DateField } from "@/components/DateField.tsx"
import { cn } from "@/lib/utils"
import { signedXof, valueDateLabel } from "./presentation"
import {
  addDaysIso,
  loadWaveBatches,
  runWaveSync,
  todayLocalIso,
  useWaveSyncState,
  waveApiErrorMessage,
  waveCandidateReasonLabel,
  waveErrorMessage,
  waveRangeError,
  WAVE_BATCH_STATUS_LABELS,
  type FinancialAccount,
  type WaveSyncBatch,
} from "./waveSync"

const fieldLabelClass = "grid min-w-0 gap-1 text-[11px] font-bold text-[var(--review-dim)]"
const fieldControlClass =
  "h-[37px] min-w-0 max-w-full rounded-md border border-[#e2dbd6] bg-[var(--review-panel)] px-2.5 text-[13px] font-medium text-[var(--review-ink)] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#a77823] disabled:opacity-60"
const panelClass =
  "min-w-0 overflow-hidden rounded-[13px] border border-[var(--review-rule)] bg-[var(--review-panel)] shadow-[0_1px_2px_rgba(77,53,51,0.04)]"

function CandidateList({ batch }: { batch: WaveSyncBatch }) {
  if (batch.candidates.length === 0) return null
  return (
    <div className="space-y-2">
      <h3 className="text-[13px] font-bold">
        Mouvements à vérifier du {valueDateLabel(batch.operator_date)} (
        {batch.candidates.length})
      </h3>
      <ul className="space-y-2">
        {batch.candidates.map((candidate) => (
          <li
            key={candidate.id}
            className="@container overflow-hidden rounded-[9px] border border-[var(--review-rule)]"
          >
            <p className="flex flex-wrap items-baseline gap-x-2 gap-y-1 px-3 py-2 text-[12.5px]">
              <strong>{candidate.event_kind === "REVERSAL" ? "Extourne" : "Mouvement"}</strong>
              <span className="text-[var(--review-dim)]">
                {waveCandidateReasonLabel(candidate.reason_code)}
              </span>
            </p>
            {/* Cellules selon la largeur réelle : un montant de 12
                chiffres tient sans chevauchement, sinon empilement. */}
            <dl className="grid grid-cols-[repeat(auto-fit,minmax(min(100%,11rem),1fr))] gap-px border-t border-[var(--review-rule)] bg-[#f8f6f4]">
              {(
                [
                  ["Effet portefeuille", candidate.wallet_amount_xof],
                  ["Frais", candidate.fee_component_xof],
                  ["Principal", candidate.principal_amount_xof],
                ] as const
              ).map(([label, amount]) => (
                <div
                  key={label}
                  className="flex min-w-0 items-baseline justify-between gap-3 bg-[#f8f6f4] px-3 py-2 shadow-[0_0_0_1px_var(--review-rule)] @min-[22rem]:block"
                >
                  <dt className="text-[10px] leading-tight text-[var(--review-dim)]">{label}</dt>
                  <dd className="mt-0.5 whitespace-nowrap text-right text-sm font-bold tabular-nums">
                    {signedXof(amount)}
                  </dd>
                </div>
              ))}
            </dl>
          </li>
        ))}
      </ul>
    </div>
  )
}

export function WaveSyncPanel({
  tenantId,
  account,
  canWrite,
  waveEnabled,
  waveConfigured,
  onSettled,
}: {
  tenantId: string
  account: FinancialAccount
  canWrite: boolean
  /** État du flag serveur, undefined tant que les réglages chargent. */
  waveEnabled: boolean | undefined
  waveConfigured: boolean | undefined
  /** Relire lignes et lots après la réponse, sélection inchangée. */
  onSettled: (outcome: { summary: unknown }) => void
}) {
  const [toDate, setToDate] = useState(() => todayLocalIso())
  const [fromDate, setFromDate] = useState(() => addDaysIso(todayLocalIso(), -6))
  const { pending, outcome } = useWaveSyncState(tenantId, account.id)
  const [fromInvalid, setFromInvalid] = useState(false)
  const [toInvalid, setToInvalid] = useState(false)
  const rangeError = waveRangeError(fromDate, toDate)
  const datesInvalid = fromInvalid || toInvalid
  const batches = useQuery({
    queryKey: ["tenant", tenantId, "reconciliation", "wave-batches", account.id],
    retry: false,
    queryFn: ({ signal }) => loadWaveBatches(tenantId, account.id, signal),
  })

  const active = waveEnabled === true && waveConfigured === true
  const summary = outcome?.summary ?? null
  // Candidats affichés : ceux des lots de la plage du dernier
  // résultat, sinon le dernier lot s'il est à vérifier.
  const allBatches = batches.data?.batches ?? []
  const shownBatches = outcome
    ? allBatches.filter(
        (batch) => batch.operator_date >= outcome.fromDate && batch.operator_date <= outcome.toDate,
      )
    : allBatches.slice(0, 1).filter((batch) => batch.status === "TO_VERIFY")
  const hasToVerify =
    shownBatches.some((batch) => batch.status === "TO_VERIFY") ||
    (summary?.days.some((day) => day.status === "TO_VERIFY") ?? false)

  async function start() {
    if (pending || rangeError !== null || datesInvalid || !active || !canWrite) return
    await runWaveSync({
      tenantId,
      accountId: account.id,
      fromDate,
      toDate,
      onSettled: (settled) => onSettled(settled),
    })
  }

  return (
    <section className={cn(panelClass, "px-4 py-3.5")} aria-labelledby="wave-sync-title">
      <div className="flex flex-wrap items-baseline justify-between gap-2">
        <h2 id="wave-sync-title" className="font-serif text-[22px] leading-[1.1] tracking-tight">
          Synchroniser Wave
        </h2>
        <span className="text-[11px] text-[var(--review-dim)]">
          Lecture seule · 7 jours maximum · aucune écriture comptable
        </span>
      </div>

      {waveEnabled === undefined ? (
        <p role="status" className="mt-2 text-sm text-[var(--review-dim)]">
          Vérification de l'état de la synchronisation Wave…
        </p>
      ) : waveEnabled === false ? (
        <p role="status" className="mt-2 text-sm text-[var(--review-dim)]">
          Synchronisation Wave désactivée sur ce serveur : aucune synchronisation n'est
          possible pour ce compte.
        </p>
      ) : waveConfigured !== true ? (
        <p role="status" className="mt-2 text-sm text-[var(--review-dim)]">
          Synchronisation Wave non configurée côté serveur (clé ou adresse absente) :
          demandez à l'administrateur, aucune clé ne se saisit ici.
        </p>
      ) : (
        <div className="mt-3 flex flex-wrap items-end gap-3">
          <DateField
            label="Du"
            value={fromDate}
            required
            ariaInvalid={rangeError !== null}
            onChange={setFromDate}
            onInvalidChange={setFromInvalid}
            labelClassName={fieldLabelClass}
            inputClassName={fieldControlClass}
          />
          <DateField
            label="Au"
            value={toDate}
            required
            ariaInvalid={rangeError !== null}
            onChange={setToDate}
            onInvalidChange={setToInvalid}
            labelClassName={fieldLabelClass}
            inputClassName={fieldControlClass}
          />
          <Button
            type="button"
            size="sm"
            className="bg-[var(--review-pine)] text-white hover:bg-[var(--review-pine-dark)]"
            disabled={pending || !canWrite || rangeError !== null || datesInvalid}
            onClick={() => void start()}
          >
            <RefreshCw className="size-4 text-[var(--review-gold)]" aria-hidden />
            {pending ? "Synchronisation en cours…" : "Synchroniser"}
          </Button>
          {!canWrite && (
            <p className="w-full text-xs text-[var(--review-dim)]">
              Droit de validation (hitl) requis pour déclencher la synchronisation.
            </p>
          )}
          {rangeError !== null && (
            <p role="alert" className="w-full text-sm font-semibold text-[var(--review-red)]">
              {rangeError}
            </p>
          )}
        </div>
      )}

      {pending && (
        <p role="status" aria-live="polite" className="mt-3 text-sm text-[var(--review-dim)]">
          Synchronisation Wave en cours pour ce compte…
        </p>
      )}

      {outcome?.errorMessage && (
        <p
          role="alert"
          className="mt-3 flex items-start gap-2 rounded-lg border border-[var(--review-tone-22)] bg-[var(--review-red-bg)] px-3 py-2 text-sm font-semibold text-[var(--review-tone-8)]"
        >
          <TriangleAlert className="mt-0.5 size-4 flex-none" aria-hidden />
          <span>
            {outcome.errorMessage} La liste affichée n'a pas été modifiée.
          </span>
        </p>
      )}

      {summary && outcome && (
        <div role="status" className="mt-3 space-y-2 text-sm">
          <p className="font-semibold">
            Lot du {valueDateLabel(outcome.fromDate)} au {valueDateLabel(outcome.toDate)} :{" "}
            <span className="tabular-nums">{summary.imported}</span> importé
            {summary.imported > 1 ? "s" : ""},{" "}
            <span className="tabular-nums">{summary.already_present}</span> déjà présent
            {summary.already_present > 1 ? "s" : ""},{" "}
            <span className="tabular-nums">{summary.to_verify}</span> à vérifier.
          </p>
          <ul className="space-y-1 text-[13px] text-[var(--review-dim)]">
            {summary.days.map((day) => (
              <li key={day.date} className="flex flex-wrap gap-x-2">
                <time dateTime={day.date}>{valueDateLabel(day.date)}</time>
                <span>
                  {WAVE_BATCH_STATUS_LABELS[day.status as keyof typeof WAVE_BATCH_STATUS_LABELS] ??
                    day.status}
                </span>
                <span className="tabular-nums">
                  {day.imported} importé{day.imported > 1 ? "s" : ""} · {day.already_present}{" "}
                  déjà présent{day.already_present > 1 ? "s" : ""} · {day.to_verify} à vérifier
                </span>
                {day.error && (
                  <span className="font-semibold text-[var(--review-red)]">
                    {waveErrorMessage(day.error)}
                  </span>
                )}
                {day.resume_cursor && (
                  <span>
                    Curseur de reprise : <code className="break-all">{day.resume_cursor}</code>
                  </span>
                )}
              </li>
            ))}
          </ul>
        </div>
      )}

      {hasToVerify && (
        <p
          role="alert"
          className="mt-3 rounded-lg border border-[#e8d9ae] bg-[#fbf6e3] px-3 py-2 text-sm font-semibold text-[#6b5410]"
        >
          Lot à vérifier : il n'ajoute aucune ligne proposée. Les mouvements ci-dessous ne
          sont pas importés et attendent un arbitrage ; rien n'a été importé en silence pour
          eux.
        </p>
      )}

      {batches.isError ? (
        <p role="alert" className="mt-3 text-sm text-[var(--review-red)]">
          Lots Wave illisibles : {waveApiErrorMessage(batches.error)}
        </p>
      ) : (
        <div className="mt-3 space-y-3">
          {shownBatches.map((batch) => (
            <CandidateList key={batch.id} batch={batch} />
          ))}
        </div>
      )}
    </section>
  )
}
