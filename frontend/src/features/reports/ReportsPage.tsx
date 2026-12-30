// Écran « États » (#193) : balance générale et état TVA du mois,
// deux onglets, sélecteur de période (mois courant par défaut),
// états vides explicites, export CSV par onglet identique à
// l'écran. Le serveur agrège (écritures POSTED, rôles du pack du
// dossier) ; l'écran affiche, signale les mappings non vérifiés et
// l'absence d'écriture d'ouverture, sans inventer de valeur.

import { useEffect, useRef, useState } from "react"
import { Link } from "react-router-dom"
import { useQuery } from "@tanstack/react-query"
import { Download } from "lucide-react"
import { Button } from "@/components/ui/button.tsx"
import { DateField } from "@/components/DateField.tsx"
import { isApiError } from "@/api/client.ts"
import { useTenant } from "@/api/tenant.ts"
import { cn } from "@/lib/utils.ts"
import { formatXof } from "@/lib/money.ts"
import {
  currentMonthPeriod,
  loadTrialBalance,
  loadVatReport,
  downloadTrialBalanceCsv,
  downloadVatReportCsv,
  vatRoleLabel,
  type ReportPeriod,
  type TrialBalanceReport,
  type VatReport,
} from "./reports.ts"
import {
  clearCopilotPeriod,
  publishCopilotPeriod,
  screenPeriodValue,
} from "@/components/copilot/copilotContext.ts"
import AgedBalanceTab from "../lettrage/AgedBalanceTab.tsx"
import {
  downloadAgedBalanceCsv,
  loadAgedBalance,
  todayIso,
  type AgedKind,
} from "../lettrage/lettrage.ts"
import { getSessionVersion } from "@/api/config.ts"

const NBSP = "\u00a0"

function xof(value: string): string {
  return formatXof(value).replace(/ /g, NBSP)
}

function xofAmount(value: string): string {
  return xof(value).replace(`${NBSP}XOF`, "")
}

const dateFormatter = new Intl.DateTimeFormat("fr-FR", {
  day: "2-digit",
  month: "long",
  year: "numeric",
  timeZone: "UTC",
})

function periodLabel(period: ReportPeriod): string {
  const from = new Date(`${period.from}T00:00:00Z`)
  const to = new Date(`${period.to}T00:00:00Z`)
  if (Number.isNaN(from.getTime()) || Number.isNaN(to.getTime())) {
    return `du ${period.from} au ${period.to}`
  }
  return `du ${dateFormatter.format(from)} au ${dateFormatter.format(to)}`
}

const SIDE_LABELS = { DEBIT: "Débit", CREDIT: "Crédit", ZERO: "Soldé" } as const

function BalanceTab({
  report,
  period,
}: {
  report: TrialBalanceReport
  period: ReportPeriod
}) {
  if (report.accounts.length === 0) {
    return (
      <div className="rounded-lg bg-[var(--review-sand)] px-4 py-6 text-center">
        <p className="font-bold text-[var(--review-ink)]">
          Aucune écriture comptabilisée sur la période
        </p>
        <p className="mt-1 text-sm text-[var(--review-dim)]">
          La balance {periodLabel(period)} est vide : aucun compte mouvementé.
          Choisissez une autre période ou comptabilisez des écritures.
        </p>
      </div>
    )
  }
  const hasOpening = report.opening_entry_id != null
  return (
    <div className="overflow-x-auto">
      <table
        className={
          hasOpening
            ? "w-full min-w-[560px] border-collapse text-[13px] sm:text-sm"
            : "w-full min-w-[340px] border-collapse text-[13px] sm:text-sm"
        }
      >
        <thead>
          <tr className="border-b-2 border-[var(--review-rule)] text-left text-[11px] font-bold uppercase tracking-wide text-[var(--review-dim)]">
            <th className="py-2 pr-3">Compte</th>
            <th className="hidden py-2 pr-3 md:table-cell">Libellé</th>
            {hasOpening ? (
              <th className="py-2 pr-3 text-right">Ouverture (XOF)</th>
            ) : null}
            <th className="py-2 pr-3 text-right">Total débit (XOF)</th>
            <th className="py-2 pr-3 text-right">Total crédit (XOF)</th>
            <th className="py-2 pr-3 text-right">Solde (XOF)</th>
            {hasOpening ? (
              <th className="py-2 pr-3 text-right">Solde final (XOF)</th>
            ) : null}
            <th className="hidden py-2 sm:table-cell">Sens</th>
          </tr>
        </thead>
        <tbody>
          {report.accounts.map((account) => (
            <tr
              key={account.account_code}
              className="border-b border-[var(--review-rule)] text-[var(--review-ink)]"
            >
              <td className="py-2 pr-3 font-bold tabular-nums">{account.account_code}</td>
              <td className="hidden py-2 pr-3 md:table-cell">{account.label ?? "—"}</td>
              {hasOpening ? (
                <td className="py-2 pr-3 text-right tabular-nums">
                  {account.opening_balance_xof === null
                    ? "—"
                    : xofAmount(account.opening_balance_xof)}
                </td>
              ) : null}
              <td className="py-2 pr-3 text-right tabular-nums">
                {xofAmount(account.total_debit_xof)}
              </td>
              <td className="py-2 pr-3 text-right tabular-nums">
                {xofAmount(account.total_credit_xof)}
              </td>
              <td className="py-2 pr-3 text-right font-bold tabular-nums">
                {xofAmount(account.balance_xof)}
              </td>
              {hasOpening ? (
                <td className="py-2 pr-3 text-right font-bold tabular-nums">
                  {account.final_balance_xof === null
                    ? "—"
                    : xofAmount(account.final_balance_xof)}
                </td>
              ) : null}
              <td className="hidden py-2 sm:table-cell">{SIDE_LABELS[account.balance_side]}</td>
            </tr>
          ))}
        </tbody>
        <tfoot>
          <tr className="border-t-2 border-[var(--review-rule)] font-bold text-[var(--review-ink)]">
            <td className="py-2 pr-3" colSpan={hasOpening ? 3 : 2}>
              Totaux généraux
            </td>
            <td className="py-2 pr-3 text-right tabular-nums">
              {xofAmount(report.total_debit_xof)}
            </td>
            <td className="py-2 pr-3 text-right tabular-nums">
              {xofAmount(report.total_credit_xof)}
            </td>
            <td className="py-2 pr-3" />
            {hasOpening ? <td className="py-2 pr-3" /> : null}
            <td className="hidden py-2 sm:table-cell" />
          </tr>
        </tfoot>
      </table>
    </div>
  )
}

function VatTab({ report, period }: { report: VatReport; period: ReportPeriod }) {
  const isEmpty =
    report.collected_xof === "0" && report.recoverable_total_xof === "0"
  return (
    <div className="grid gap-4">
      {report.vat_liable === false ? (
        <div
          role="alert"
          className="rounded-lg bg-[var(--review-red-bg)] px-4 py-3 text-sm text-[var(--review-red)]"
        >
          <p className="font-bold">
            Dossier déclaré non assujetti à la TVA
          </p>
          <p className="mt-0.5">
            Des pièces portant de la TVA figurent dans cet état : les chiffres
            restent ceux des pièces, à relire avec le cabinet. Situation
            déclarée dans Réglages, identité fiscale.
          </p>
        </div>
      ) : report.vat_liable === null ? (
        <div className="rounded-lg bg-[var(--review-amber-bg)] px-4 py-3 text-sm text-[var(--review-gold-ink)]">
          <p className="font-bold">Situation TVA non déclarée</p>
          <p className="mt-0.5">
            Déclarez l'assujettissement du dossier dans Réglages, identité
            fiscale. Les chiffres restent ceux des pièces.
          </p>
        </div>
      ) : null}
      {report.unverified_mappings.length > 0 ? (
        <div
          role="alert"
          className="rounded-lg bg-[var(--review-amber-bg)] px-4 py-3 text-sm text-[var(--review-gold-ink)]"
        >
          <p className="font-bold">Mapping TVA non vérifié dans le pack du dossier</p>
          <p className="mt-0.5">
            {report.unverified_mappings
              .map((mapping) => `${mapping.account_code} (${mapping.label})`)
              .join(", ")}
            . L'état TVA est affiché à titre indicatif ; la balance reste
            disponible.
          </p>
        </div>
      ) : null}
      {isEmpty ? (
        <div className="rounded-lg bg-[var(--review-sand)] px-4 py-6 text-center">
          <p className="font-bold text-[var(--review-ink)]">
            Aucune TVA sur la période
          </p>
          <p className="mt-1 text-sm text-[var(--review-dim)]">
            Aucune écriture comptabilisée avec TVA {periodLabel(period)} :
            collectée et récupérable sont à zéro.
          </p>
        </div>
      ) : null}
      <div className="overflow-x-auto">
        <table className="w-full border-collapse text-xs sm:text-sm">
          <thead>
            <tr className="border-b-2 border-[var(--review-rule)] text-left text-[11px] font-bold uppercase tracking-wide text-[var(--review-dim)]">
              <th className="py-2 pr-3">Nature</th>
              <th className="hidden py-2 pr-3 sm:table-cell">Compte</th>
              <th className="hidden py-2 pr-3 md:table-cell">Libellé du pack</th>
              <th className="py-2 pr-2 text-right sm:pr-3">Base HT (XOF)</th>
              <th className="py-2 text-right">Montant (XOF)</th>
            </tr>
          </thead>
          <tbody>
            {report.roles.map((role) => (
              <tr
                key={role.role}
                className="border-b border-[var(--review-rule)] text-[var(--review-ink)]"
              >
                <td className="break-words py-2 pr-2 font-bold sm:pr-3">{vatRoleLabel(role.role)}</td>
                <td className="hidden py-2 pr-3 tabular-nums sm:table-cell">{role.account_code}</td>
                <td className="hidden py-2 pr-3 md:table-cell">
                  {role.label}
                  {!role.verified ? (
                    <span className="ml-2 rounded-full bg-[var(--review-amber-bg)] px-2 py-0.5 text-[10.5px] font-bold text-[var(--review-gold-ink)]">
                      non vérifié
                    </span>
                  ) : null}
                </td>
                <td className="whitespace-nowrap py-2 pr-2 text-right tabular-nums sm:pr-3">
                  {role.base_xof === null ? "—" : xofAmount(role.base_xof)}
                </td>
                <td className="whitespace-nowrap py-2 text-right font-bold tabular-nums">
                  {xofAmount(role.amount_xof)}
                </td>
              </tr>
            ))}
          </tbody>
          <tfoot>
            <tr className="border-t-2 border-[var(--review-rule)] text-[var(--review-ink)]">
              <td className="break-words py-2 pr-2 font-bold sm:pr-3" colSpan={4}>
                TVA récupérable totale
              </td>
              <td className="whitespace-nowrap py-2 text-right font-bold tabular-nums">
                {xofAmount(report.recoverable_total_xof)}
              </td>
            </tr>
            <tr className="font-bold text-[var(--review-ink)]">
              <td className="break-words py-2 pr-2 sm:pr-3" colSpan={4}>
                {report.net.side === "CREDIT_CARRY_FORWARD"
                  ? `Crédit de TVA à reporter (${report.net.account_code} — ${report.net.label})`
                  : report.net.side === "DUE"
                    ? `TVA nette due (${report.net.account_code} — ${report.net.label})`
                    : "TVA nette nulle"}
              </td>
              <td className="whitespace-nowrap py-2 text-right tabular-nums">
                {xofAmount(report.net.amount_xof)}
              </td>
            </tr>
          </tfoot>
        </table>
      </div>
      <p className="text-xs text-[var(--review-dim)]">
        Base HT reprise des lignes principales des écritures quand elle
        existe (jamais recalculée depuis la TVA) ; « — » quand elle est
        absente ou non ventilable. Pack {report.pack_id} {report.pack_version}.
      </p>
    </div>
  )
}

export default function ReportsPage() {
  const tenant = useTenant()
  const tenantId = tenant.tenantId ?? ""
  const [tab, setTab] = useState<"balance" | "vat" | "aged">("balance")
  const [agedKind, setAgedKind] = useState<AgedKind>("CUSTOMER")
  const [asOf, setAsOf] = useState(() => todayIso())
  const [csvPending, setCsvPending] = useState(false)
  const [csvError, setCsvError] = useState<string | null>(null)
  const csvPendingRef = useRef(false)
  const sessionVersion = getSessionVersion()
  const [period, setPeriod] = useState<ReportPeriod>(() => currentMonthPeriod())
  const periodValid =
    /^\d{4}-\d{2}-\d{2}$/.test(period.from) &&
    /^\d{4}-\d{2}-\d{2}$/.test(period.to) &&
    period.from <= period.to

  // Contexte Copilot (#231) : la période de travail de l'écran
  // est publiée au tiroir (mois complet ou date d'arrêté de la
  // balance âgée), purgée au démontage. Un intervalle partiel
  // n'est pas arrondi au mois : rien n'est publié alors.
  useEffect(() => {
    publishCopilotPeriod(
      tab === "aged"
        ? screenPeriodValue(asOf, asOf)
        : periodValid
          ? screenPeriodValue(period.from, period.to)
          : null,
    )
    return () => clearCopilotPeriod()
  }, [tab, asOf, period, periodValid])

  const balance = useQuery({
    queryKey: ["reports", "trial-balance", tenantId, period.from, period.to],
    enabled: tenantId !== "" && periodValid && tab === "balance",
    retry: false,
    queryFn: ({ signal }) => loadTrialBalance(tenantId, period, signal),
  })
  const vat = useQuery({
    queryKey: ["reports", "vat", tenantId, period.from, period.to],
    enabled: tenantId !== "" && periodValid && tab === "vat",
    retry: false,
    queryFn: ({ signal }) => loadVatReport(tenantId, period, signal),
  })
  const aged = useQuery({
    queryKey: ["reports", "aged-balance", tenantId, sessionVersion, asOf, agedKind],
    enabled: tenantId !== "" && tab === "aged" && /^\d{4}-\d{2}-\d{2}$/.test(asOf),
    retry: false,
    queryFn: ({ signal }) => loadAgedBalance(tenantId, asOf, agedKind, signal),
  })
  const active = tab === "balance" ? balance : tab === "vat" ? vat : aged

  async function exportAgedCsv() {
    if (csvPendingRef.current) return
    csvPendingRef.current = true
    setCsvPending(true)
    setCsvError(null)
    const snapshot = { asOf, agedKind }
    try {
      await downloadAgedBalanceCsv(tenantId, snapshot.asOf, snapshot.agedKind)
    } catch (error) {
      setCsvError(
        error instanceof Error ? error.message : "Export CSV impossible",
      )
    } finally {
      csvPendingRef.current = false
      setCsvPending(false)
    }
  }

  return (
    <section className="grid gap-4">
      <div>
        <h1 className="font-serif text-3xl text-[var(--review-ink)]">États</h1>
        <p className="mt-1 text-sm text-[var(--review-dim)]">
          Balance générale, état TVA et balance âgée des postes ouverts
          clients et fournisseurs, sur les écritures comptabilisées.
        </p>
      </div>

      <div className="grid gap-3 sm:grid-cols-2">
        <Link
          to="/etats/notes-annexes"
          className="rounded-xl bg-[var(--review-panel)] p-4 shadow-sm"
        >
          <span className="font-bold text-[var(--review-ink)]">
            Notes annexes
          </span>
          <span className="mt-1 block text-sm text-[var(--review-dim)]">
            Les notes du système normal dans l'ordre, « Néant » explicites
            et notes à compléter par le cabinet.
          </span>
        </Link>
        <Link
          to="/etats/flux-de-tresorerie"
          className="rounded-xl bg-[var(--review-panel)] p-4 shadow-sm"
        >
          <span className="font-bold text-[var(--review-ink)]">
            Flux de trésorerie
          </span>
          <span className="mt-1 block text-sm text-[var(--review-dim)]">
            Blocs opérationnel, investissement et financement, bouclés sur
            la trésorerie du bilan.
          </span>
        </Link>
      </div>

      <div className="flex flex-wrap items-start gap-3">
        <div
          role="tablist"
          aria-label="Type d'état"
          className="flex rounded-lg border border-[var(--review-rule)] bg-[var(--review-panel)] p-1"
        >
          {(
            [
              { value: "balance", label: "Balance" },
              { value: "vat", label: "TVA" },
              { value: "aged", label: "Balance âgée" },
            ] as const
          ).map((item) => (
            <button
              key={item.value}
              type="button"
              role="tab"
              aria-selected={tab === item.value}
              onClick={() => setTab(item.value)}
              className={cn(
                "rounded-md px-4 py-2 text-sm font-bold text-[#585254]",
                tab === item.value && "bg-[#123a33] text-white",
              )}
            >
              {item.label}
            </button>
          ))}
        </div>
        {tab === "aged" ? (
          <>
            <div
              role="group"
              aria-label="Type de tiers"
              className="flex rounded-lg border border-[var(--review-rule)] bg-[var(--review-panel)] p-1"
            >
              {(
                [
                  { value: "CUSTOMER", label: "Clients" },
                  { value: "SUPPLIER", label: "Fournisseurs" },
                ] as const
              ).map((item) => (
                <button
                  key={item.value}
                  type="button"
                  aria-pressed={agedKind === item.value}
                  onClick={() => setAgedKind(item.value)}
                  className={cn(
                    "rounded-md px-3.5 py-2 text-sm font-bold text-[#585254]",
                    agedKind === item.value && "bg-[#123a33] text-white",
                  )}
                >
                  {item.label}
                </button>
              ))}
            </div>
            <DateField
              label="Date d'arrêté"
              required
              labelClassName="text-[11px] font-bold text-[var(--review-dim)]"
              inputClassName="min-h-[35px] w-[145px] rounded-md border border-[var(--review-rule)] bg-white px-2.5 py-1 text-xs font-medium text-[var(--review-ink)]"
              value={asOf}
              onChange={setAsOf}
            />
            <Button
              type="button"
              variant="outline"
              disabled={csvPending || aged.data === undefined}
              onClick={() => void exportAgedCsv()}
            >
              <Download aria-hidden className="size-4" />
              {csvPending ? "Export…" : "Exporter en CSV"}
            </Button>
          </>
        ) : (
          <>
            <DateField
              label="Début de période"
              required
              labelClassName="text-[11px] font-bold text-[var(--review-dim)]"
              inputClassName="min-h-[35px] w-[145px] rounded-md border border-[var(--review-rule)] bg-white px-2.5 py-1 text-xs font-medium text-[var(--review-ink)]"
              value={period.from}
              onChange={(from) => setPeriod((current) => ({ ...current, from }))}
            />
            <DateField
              label="Fin de période"
              required
              labelClassName="text-[11px] font-bold text-[var(--review-dim)]"
              inputClassName="min-h-[35px] w-[145px] rounded-md border border-[var(--review-rule)] bg-white px-2.5 py-1 text-xs font-medium text-[var(--review-ink)]"
              value={period.to}
              onChange={(to) => setPeriod((current) => ({ ...current, to }))}
            />
            <Button
              type="button"
              variant="outline"
              disabled={
                tab === "balance"
                  ? balance.data === undefined
                  : vat.data === undefined
              }
              onClick={() => {
                const snapshot = { ...period }
                const run =
                  tab === "balance"
                    ? downloadTrialBalanceCsv(tenantId, snapshot)
                    : downloadVatReportCsv(tenantId, snapshot)
                void run.catch((error: unknown) =>
                  setCsvError(
                    error instanceof Error
                      ? error.message
                      : "Export CSV impossible",
                  ),
                )
              }}
            >
              <Download aria-hidden className="size-4" />
              Exporter en CSV
            </Button>
          </>
        )}
      </div>

      {csvError ? (
        <p role="alert" className="rounded-lg bg-[var(--review-red-bg)] px-4 py-3 text-sm font-bold text-[var(--review-red)]">
          {csvError}
        </p>
      ) : null}
      {tab !== "aged" && !periodValid ? (
        <p role="alert" className="rounded-lg bg-[var(--review-red-bg)] px-4 py-3 text-sm font-bold text-[var(--review-red)]">
          Période invalide : la date de début doit précéder la date de fin.
        </p>
      ) : active.isLoading ? (
        <p role="status" className="text-sm text-[var(--review-dim)]">
          Chargement de l'état…
        </p>
      ) : active.isError ? (
        <div role="alert" className="rounded-lg bg-[var(--review-red-bg)] px-4 py-3 text-sm text-[var(--review-red)]">
          <p className="font-bold">État indisponible</p>
          <p className="mt-0.5">
            {isApiError(active.error)
              ? active.error.message
              : "Le service n'a pas répondu."}
          </p>
          <Button
            type="button"
            variant="outline"
            className="mt-3"
            onClick={() => void active.refetch()}
          >
            Réessayer
          </Button>
        </div>
      ) : tab === "balance" && balance.data ? (
        <div className="grid gap-3 rounded-xl bg-[var(--review-panel)] p-4 shadow-sm">
          {!balance.data.has_opening_entry ? (
            <p className="rounded-lg bg-[var(--review-sand)] px-3 py-2 text-sm text-[var(--review-dim)]">
              Aucune écriture d'ouverture (à-nouveaux) dans ce dossier : la
              balance ne porte que sur les écritures de la période, sans
              reprise inventée.
            </p>
          ) : balance.data.opening_entry_id != null ? (
            <p className="rounded-lg bg-[var(--review-sand)] px-3 py-2 text-sm text-[var(--review-dim)]">
              À-nouveaux de l'exercice {balance.data.opening_fiscal_year_label}{" "}
              repris en colonne Ouverture (total débit{" "}
              {balance.data.opening_total_debit_xof === null
                ? "—"
                : xofAmount(balance.data.opening_total_debit_xof)}{" "}
              XOF) ; les totaux de période restent ceux des mouvements.
            </p>
          ) : (
            <p className="rounded-lg bg-[var(--review-sand)] px-3 py-2 text-sm text-[var(--review-dim)]">
              Un à-nouveau historique existe mais aucun à-nouveau courant
              comptabilisé (extourné sans remplacement) : pas de colonne
              d'ouverture.
            </p>
          )}
          <BalanceTab report={balance.data} period={period} />
        </div>
      ) : tab === "vat" && vat.data ? (
        <div className="rounded-xl bg-[var(--review-panel)] p-3 shadow-sm sm:p-4">
          <VatTab report={vat.data} period={period} />
        </div>
      ) : tab === "aged" && aged.data ? (
        <div className="rounded-xl bg-[var(--review-panel)] p-3 shadow-sm sm:p-4">
          <AgedBalanceTab report={aged.data} kind={agedKind} />
        </div>
      ) : null}
    </section>
  )
}
