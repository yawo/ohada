// Écran « Clôture » (#196) : liste des mois et statut, contrôles
// cliquables vers l'écran cible, bouton de clôture désactivé tant
// qu'un contrôle bloquant subsiste, acquittement explicite des
// avertissements, réouverture settings avec motif, paquet du mois
// et téléchargements. Le serveur décide ; l'écran affiche.

import { useMemo, useState } from "react"
import { Link } from "react-router-dom"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { Download } from "lucide-react"
import { Button } from "@/components/ui/button.tsx"
import { isApiError } from "@/api/client.ts"
import { useTenant } from "@/api/tenant.ts"
import { cn } from "@/lib/utils.ts"
import { formatXof } from "@/lib/money.ts"
import {
  closePeriod,
  controlLabel,
  controlScreenLabel,
  controlScreenPath,
  downloadPackageExport,
  loadPeriodControls,
  loadPeriodPackage,
  loadPeriods,
  periodLabel,
  presentBlocking,
  presentWarnings,
  reopenPeriod,
  type PeriodControl,
} from "./periods.ts"

function errorMessage(error: unknown): string {
  if (isApiError(error)) return error.message
  if (error instanceof Error) return error.message
  return "Erreur inattendue"
}

function ControlRow({ control }: { control: PeriodControl }) {
  const blocking = control.severity === "BLOCKING"
  const present = control.count > 0
  return (
    <li className="flex flex-wrap items-center gap-x-3 gap-y-1 border-b border-[var(--review-rule)] py-2.5 text-sm">
      <span
        className={cn(
          "rounded px-1.5 py-0.5 text-[11px] font-bold uppercase tracking-wide",
          !present && "bg-[#e7efe9] text-[#1d5c43]",
          present && blocking && "bg-[#f7e3e0] text-[#8c2b1d]",
          present && !blocking && "bg-[#f6ecd4] text-[#674b24]",
        )}
      >
        {blocking ? "Bloquant" : "Avertissement"}
      </span>
      <span className="font-semibold text-[var(--review-ink)]">
        {controlLabel(control.code)}
      </span>
      <span className="tabular-nums text-[var(--review-dim)]">
        {control.count} concerné{control.count > 1 ? "s" : ""}
      </span>
      {present ? (
        <Link
          to={controlScreenPath(control.screen)}
          className="font-semibold text-[#1d5c43] underline underline-offset-2"
        >
          Ouvrir {controlScreenLabel(control.screen)}
        </Link>
      ) : null}
      {present && control.items.length > 0 ? (
        <span className="w-full break-all text-xs text-[var(--review-dim)]">
          {control.items.join(", ")}
        </span>
      ) : null}
    </li>
  )
}

export default function PeriodsPage() {
  const tenant = useTenant()
  const tenantId = tenant.tenantId ?? ""
  const queryClient = useQueryClient()
  const [selected, setSelected] = useState<string | null>(null)
  const [acknowledged, setAcknowledged] = useState<string[]>([])
  const [closeNote, setCloseNote] = useState("")
  const [reopenNote, setReopenNote] = useState("")
  const [actionError, setActionError] = useState<string | null>(null)
  const canSettings =
    tenant.scopes.includes("admin") || tenant.scopes.includes("settings")

  const periods = useQuery({
    queryKey: ["periods", tenantId],
    enabled: tenantId !== "",
    retry: false,
    queryFn: ({ signal }) => loadPeriods(tenantId, signal),
  })
  const months = useMemo(
    () => [...(periods.data?.periods ?? [])].reverse(),
    [periods.data],
  )
  const period = selected ?? months[0]?.period ?? null
  const current = months.find((month) => month.period === period) ?? null

  const controls = useQuery({
    queryKey: ["period-controls", tenantId, period],
    enabled: tenantId !== "" && period !== null,
    retry: false,
    queryFn: ({ signal }) => loadPeriodControls(tenantId, period ?? "", signal),
  })
  const pkg = useQuery({
    queryKey: ["period-package", tenantId, period],
    enabled: tenantId !== "" && period !== null,
    retry: false,
    queryFn: ({ signal }) => loadPeriodPackage(tenantId, period ?? "", signal),
  })

  const invalidate = () => {
    void queryClient.invalidateQueries({ queryKey: ["periods", tenantId] })
    void queryClient.invalidateQueries({
      queryKey: ["period-controls", tenantId, period],
    })
    void queryClient.invalidateQueries({
      queryKey: ["period-package", tenantId, period],
    })
  }
  const close = useMutation({
    mutationFn: () =>
      closePeriod(tenantId, period ?? "", acknowledged, closeNote),
    onSuccess: () => {
      setAcknowledged([])
      setCloseNote("")
      setActionError(null)
      invalidate()
    },
    onError: (error) => setActionError(errorMessage(error)),
  })
  const reopen = useMutation({
    mutationFn: () => reopenPeriod(tenantId, period ?? "", reopenNote),
    onSuccess: () => {
      setReopenNote("")
      setActionError(null)
      invalidate()
    },
    onError: (error) => setActionError(errorMessage(error)),
  })

  const controlRows = controls.data?.controls ?? []
  const blocking = presentBlocking(controlRows)
  const warnings = presentWarnings(controlRows)
  const allAcknowledged = warnings.every((warning) =>
    acknowledged.includes(warning.code),
  )
  const isClosed = current?.status === "CLOSED"

  return (
    <div className="space-y-6">
      <div>
        <h1 className="font-serif text-3xl tracking-tight text-[var(--review-ink)]">
          Clôture du mois
        </h1>
        <p className="mt-1 max-w-3xl text-sm text-[var(--review-dim)]">
          Boucler un mois : contrôles, verrouillage des écritures datées
          dans le mois et paquet de sortie. L'extourne d'une écriture d'un
          mois clos reste possible, datée du jour.
        </p>
      </div>

      {periods.isPending ? (
        <p role="status">Chargement des mois…</p>
      ) : periods.isError ? (
        <p role="alert" className="text-sm font-semibold text-[#8c2b1d]">
          {errorMessage(periods.error)}
        </p>
      ) : (
        <div className="grid gap-6 lg:grid-cols-[minmax(0,22rem)_minmax(0,1fr)]">
          <section aria-label="Mois" className="rounded-lg bg-white p-4 shadow-sm">
            <h2 className="text-sm font-bold uppercase tracking-wide text-[var(--review-dim)]">
              Mois
            </h2>
            <ul className="mt-2 divide-y divide-[var(--review-rule)]">
              {months.map((month) => (
                <li key={month.period}>
                  <button
                    type="button"
                    onClick={() => {
                      setSelected(month.period)
                      setAcknowledged([])
                      setActionError(null)
                    }}
                    aria-pressed={month.period === period}
                    className={cn(
                      "flex w-full flex-wrap items-center gap-x-2 gap-y-0.5 py-2.5 text-left text-sm",
                      month.period === period && "font-bold",
                    )}
                  >
                    <span className="capitalize">{periodLabel(month.period)}</span>
                    <span
                      className={cn(
                        "rounded px-1.5 py-0.5 text-[11px] font-bold uppercase tracking-wide",
                        month.status === "CLOSED"
                          ? "bg-[#123a33] text-[#f8f5ef]"
                          : "bg-[#e7efe9] text-[#1d5c43]",
                      )}
                    >
                      {month.status === "CLOSED" ? "Clôturé" : "Ouvert"}
                    </span>
                    <span className="w-full text-xs font-normal text-[var(--review-dim)]">
                      {month.pending_hitl_count} pièce(s) en attente ·{" "}
                      {month.unposted_count} non comptabilisée(s)
                      {month.status === "CLOSED" && month.closed_by
                        ? ` · clôturé par ${month.closed_by}`
                        : ""}
                    </span>
                  </button>
                </li>
              ))}
            </ul>
          </section>

          <div className="space-y-6">
            <section
              aria-label="Contrôles"
              className="rounded-lg bg-white p-4 shadow-sm"
            >
              <h2 className="text-sm font-bold uppercase tracking-wide text-[var(--review-dim)]">
                Contrôles —{" "}
                <span className="capitalize">
                  {period ? periodLabel(period) : ""}
                </span>
              </h2>
              {controls.isPending ? (
                <p role="status" className="mt-2 text-sm">
                  Chargement des contrôles…
                </p>
              ) : controls.isError ? (
                <p role="alert" className="mt-2 text-sm font-semibold text-[#8c2b1d]">
                  {errorMessage(controls.error)}
                </p>
              ) : (
                <ul className="mt-1">
                  {controlRows.map((control) => (
                    <ControlRow key={control.code} control={control} />
                  ))}
                </ul>
              )}

              {actionError ? (
                <p role="alert" className="mt-3 text-sm font-semibold text-[#8c2b1d]">
                  {actionError}
                </p>
              ) : null}

              {!isClosed ? (
                <div className="mt-4 space-y-3">
                  {warnings.length > 0 ? (
                    <fieldset>
                      <legend className="text-sm font-bold">
                        Acquitter les avertissements
                      </legend>
                      {warnings.map((warning) => (
                        <label
                          key={warning.code}
                          className="mt-1.5 flex items-start gap-2 text-sm"
                        >
                          <input
                            type="checkbox"
                            className="mt-0.5"
                            checked={acknowledged.includes(warning.code)}
                            onChange={(event) =>
                              setAcknowledged((previous) =>
                                event.target.checked
                                  ? [...previous, warning.code]
                                  : previous.filter((code) => code !== warning.code),
                              )
                            }
                          />
                          <span>
                            J'acquitte : {controlLabel(warning.code)} (
                            {warning.count})
                          </span>
                        </label>
                      ))}
                    </fieldset>
                  ) : null}
                  <label className="block text-sm font-semibold">
                    Note de clôture (optionnel)
                    <input
                      type="text"
                      value={closeNote}
                      onChange={(event) => setCloseNote(event.target.value)}
                      className="mt-1 w-full rounded-lg border border-[var(--review-rule)] px-3 py-2 font-normal"
                    />
                  </label>
                  <Button
                    type="button"
                    disabled={
                      controls.isPending ||
                      blocking.length > 0 ||
                      !allAcknowledged ||
                      !canSettings ||
                      close.isPending
                    }
                    onClick={() => close.mutate()}
                  >
                    Clôturer le mois
                  </Button>
                  {blocking.length > 0 ? (
                    <p className="text-sm text-[var(--review-dim)]">
                      Clôture impossible tant qu'un contrôle bloquant
                      subsiste.
                    </p>
                  ) : !canSettings ? (
                    <p className="text-sm text-[var(--review-dim)]">
                      La clôture exige le droit « settings ».
                    </p>
                  ) : null}
                </div>
              ) : (
                <div className="mt-4 space-y-3">
                  <p className="text-sm text-[var(--review-dim)]">
                    Mois clôturé
                    {current?.closed_by ? ` par ${current.closed_by}` : ""}
                    {current?.closed_at ? ` le ${current.closed_at}` : ""}.
                    Toute écriture datée dans ce mois est refusée.
                  </p>
                  <label className="block text-sm font-semibold">
                    Motif de réouverture (obligatoire)
                    <input
                      type="text"
                      value={reopenNote}
                      onChange={(event) => setReopenNote(event.target.value)}
                      className="mt-1 w-full rounded-lg border border-[var(--review-rule)] px-3 py-2 font-normal"
                    />
                  </label>
                  <Button
                    type="button"
                    disabled={
                      reopenNote.trim() === "" || !canSettings || reopen.isPending
                    }
                    onClick={() => reopen.mutate()}
                  >
                    Réouvrir le mois
                  </Button>
                  {!canSettings ? (
                    <p className="text-sm text-[var(--review-dim)]">
                      La réouverture exige le droit « settings ».
                    </p>
                  ) : null}
                </div>
              )}
            </section>

            <section
              aria-label="Paquet du mois"
              className="rounded-lg bg-white p-4 shadow-sm"
            >
              <h2 className="text-sm font-bold uppercase tracking-wide text-[var(--review-dim)]">
                Paquet du mois
              </h2>
              {pkg.isPending ? (
                <p role="status" className="mt-2 text-sm">
                  Chargement du paquet…
                </p>
              ) : pkg.isError ? (
                <p role="alert" className="mt-2 text-sm font-semibold text-[#8c2b1d]">
                  {errorMessage(pkg.error)}
                </p>
              ) : pkg.data ? (
                <div className="mt-2 space-y-3 text-sm">
                  <dl className="grid grid-cols-2 gap-x-4 gap-y-1.5 sm:grid-cols-3">
                    <div>
                      <dt className="text-[var(--review-dim)]">Écritures comptabilisées</dt>
                      <dd className="font-bold tabular-nums">{pkg.data.entry_count}</dd>
                    </div>
                    <div>
                      <dt className="text-[var(--review-dim)]">Balance (débit = crédit)</dt>
                      <dd className="font-bold tabular-nums">
                        {formatXof(pkg.data.trial_balance.total_debit_xof)}
                      </dd>
                    </div>
                    <div>
                      <dt className="text-[var(--review-dim)]">Net TVA signé</dt>
                      <dd className="font-bold tabular-nums">
                        {formatXof(pkg.data.vat_net_xof)}
                      </dd>
                    </div>
                    <div>
                      <dt className="text-[var(--review-dim)]">Retenues du mois</dt>
                      <dd className="font-bold tabular-nums">
                        {formatXof(pkg.data.withholding_total_xof)}
                      </dd>
                    </div>
                    <div>
                      <dt className="text-[var(--review-dim)]">Pack pays</dt>
                      <dd className="font-bold">
                        {pkg.data.pack_id} {pkg.data.pack_version}
                      </dd>
                    </div>
                    <div>
                      <dt className="text-[var(--review-dim)]">Empreinte du pack</dt>
                      <dd className="break-all font-mono text-xs">
                        {pkg.data.pack_content_hash}
                      </dd>
                    </div>
                  </dl>
                  {pkg.data.withholdings.length > 0 ? (
                    <ul className="text-[var(--review-dim)]">
                      {pkg.data.withholdings.map((row) => (
                        <li key={row.nature}>
                          Retenues art. {row.article} : {formatXof(row.total_xof)}
                        </li>
                      ))}
                    </ul>
                  ) : null}
                  <div className="flex flex-wrap gap-2">
                    {pkg.data.exports.map((item) => (
                      <Button
                        key={`${item.kind}-${item.third_party_id ?? ""}`}
                        type="button"
                        variant="outline"
                        onClick={() => {
                          void downloadPackageExport(tenantId, pkg.data, item).catch(
                            (error: unknown) => setActionError(errorMessage(error)),
                          )
                        }}
                      >
                        <Download aria-hidden className="size-4" />
                        {item.label}
                      </Button>
                    ))}
                  </div>
                </div>
              ) : null}
            </section>
          </div>
        </div>
      )}
    </div>
  )
}
