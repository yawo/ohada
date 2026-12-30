// Écran « Compte de résultat » (#213) : les 42 postes du modèle
// SYSCOHADA révisé dans l'ordre, colonnes N et N-1, soldes mis en
// évidence, panneau de contrôles cliquables, export CSV serveur,
// mention expert. Sélecteur d'exercice (défaut : exercice ouvert,
// sinon le plus récent) et bascule période libre. Le serveur
// calcule tout (écritures POSTED, à-nouveaux exclus, seau non
// affecté dans le résultat net) ; l'écran affiche la valeur
// absolue avec le signe imprimé du modèle.

import { useEffect, useMemo, useRef, useState } from "react"
import { useQuery } from "@tanstack/react-query"
import { Link } from "react-router-dom"
import { Download } from "lucide-react"
import { Button } from "@/components/ui/button.tsx"
import { DateField } from "@/components/DateField.tsx"
import { isApiError } from "@/api/client.ts"
import { getSessionVersion } from "@/api/config.ts"
import { useTenant } from "@/api/tenant.ts"
import { cn } from "@/lib/utils.ts"
import { formatXof } from "@/lib/money.ts"
import {
  clearCopilotPeriod,
  publishCopilotPeriod,
  screenPeriodValue,
} from "@/components/copilot/copilotContext.ts"
import { loadFiscalYears, type FiscalYear } from "../fiscal-year/fiscalYear.ts"
import { currentMonthPeriod, type ReportPeriod } from "./reports.ts"
import {
  downloadIncomeStatementCsv,
  formatPrintedAmount,
  loadIncomeStatement,
  type IncomeStatementReport,
  type IncomeStatementSelection,
} from "./incomeStatement.ts"

const dateFormatter = new Intl.DateTimeFormat("fr-FR", {
  day: "2-digit",
  month: "long",
  year: "numeric",
  timeZone: "UTC",
})

function formatDate(date: string): string {
  const parsed = new Date(`${date}T00:00:00Z`)
  return Number.isNaN(parsed.getTime()) ? date : dateFormatter.format(parsed)
}

function periodLabel(period: { from: string; to: string }): string {
  return `du ${formatDate(period.from)} au ${formatDate(period.to)}`
}

/** Exercice par défaut : l'ouvert, sinon le plus récent. */
function defaultFiscalYear(years: FiscalYear[]): FiscalYear | null {
  const sorted = [...years].sort((a, b) =>
    b.start_date.localeCompare(a.start_date),
  )
  return sorted.find((year) => year.status === "OPEN") ?? sorted[0] ?? null
}

function ControlsPanel({ report }: { report: IncomeStatementReport }) {
  if (report.controls.length === 0) return null
  return (
    <div className="grid gap-2" aria-label="Contrôles du compte de résultat">
      {report.controls.map((control, index) => {
        const warning = control.severity === "warning"
        const content = (
          <>
            <span className="font-bold">
              {warning ? "À vérifier" : "Information"}
              {control.amount_xof !== null
                ? ` — ${formatXof(control.amount_xof)}`
                : ""}
            </span>
            <span className="mt-0.5 block">{control.message}</span>
            {control.target_screen ? (
              <span className="mt-1 block font-bold underline">
                Ouvrir l'écran concerné
              </span>
            ) : null}
          </>
        )
        const className = cn(
          "rounded-lg px-4 py-3 text-left text-sm",
          warning
            ? "bg-[var(--review-amber-bg)] text-[var(--review-gold-ink)]"
            : "bg-[var(--review-sand)] text-[var(--review-dim)]",
        )
        return control.target_screen ? (
          <Link
            key={`${control.code}-${index}`}
            to={control.target_screen}
            className={className}
          >
            {content}
          </Link>
        ) : (
          <div key={`${control.code}-${index}`} className={className}>
            {content}
          </div>
        )
      })}
    </div>
  )
}

function StatementTable({ report }: { report: IncomeStatementReport }) {
  const comparativeLabel =
    report.comparative === null
      ? "N-1"
      : report.comparative.fiscal_year
        ? `N-1 — ${report.comparative.fiscal_year.label}`
        : `N-1 — ${periodLabel(report.comparative.period)}`
  return (
    <div className="overflow-x-auto">
      <table className="w-full min-w-[300px] border-collapse text-[13px] sm:text-sm">
        <thead>
          <tr className="border-b-2 border-[var(--review-rule)] text-left text-[11px] font-bold uppercase tracking-wide text-[var(--review-dim)]">
            <th className="py-2 pr-2 sm:pr-3">Réf</th>
            <th className="py-2 pr-2 sm:pr-3">Poste</th>
            <th className="py-2 pr-2 text-right sm:pr-3">Net N (XOF)</th>
            <th className="py-2 text-right">{comparativeLabel} (XOF)</th>
          </tr>
        </thead>
        <tbody>
          {report.lines.map((line) => {
            const subtotal = line.kind === "SUBTOTAL"
            return (
              <tr
                key={line.ref}
                data-ref={line.ref}
                className={cn(
                  "border-b border-[var(--review-rule)] text-[var(--review-ink)]",
                  subtotal &&
                    "bg-[var(--review-sand)] font-bold [&_td]:border-t-2 [&_td]:border-[var(--review-rule)]",
                )}
              >
                <td className="py-2 pr-2 font-bold tabular-nums sm:pr-3">
                  {line.ref}
                </td>
                <td className="py-2 pr-2 sm:pr-3">
                  {line.label}
                  {line.note ? (
                    <span className="block text-xs font-normal text-[var(--review-dim)]">
                      {line.note}
                    </span>
                  ) : null}
                </td>
                <td className="whitespace-nowrap py-2 pr-2 text-right tabular-nums sm:pr-3">
                  {formatPrintedAmount(line, line.net_xof)}
                </td>
                <td className="whitespace-nowrap py-2 text-right tabular-nums">
                  {formatPrintedAmount(line, line.net_n1_xof)}
                </td>
              </tr>
            )
          })}
        </tbody>
      </table>
      {report.comparative === null ? (
        <p className="mt-2 text-xs text-[var(--review-dim)]">
          Aucun exercice précédent déclaré : colonne N-1 vide, sans zéro
          trompeur.
        </p>
      ) : null}
      {report.unassigned.accounts.length > 0 ? (
        <p className="mt-2 text-xs text-[var(--review-dim)]">
          Comptes non affectés inclus dans le résultat net :{" "}
          {report.unassigned.accounts
            .map(
              (account) =>
                `${account.account_code} (${formatXof(account.amount_xof)})`,
            )
            .join(", ")}
          .
        </p>
      ) : null}
    </div>
  )
}

export default function IncomeStatementPage() {
  const tenant = useTenant()
  const tenantId = tenant.tenantId ?? ""
  const sessionVersion = getSessionVersion()
  const [mode, setMode] = useState<"fiscal_year" | "period">("fiscal_year")
  const [selectedYearId, setSelectedYearId] = useState<string | null>(null)
  const [period, setPeriod] = useState<ReportPeriod>(() => currentMonthPeriod())
  const [csvPending, setCsvPending] = useState(false)
  const [csvError, setCsvError] = useState<string | null>(null)
  const csvPendingRef = useRef(false)

  const fiscalYears = useQuery({
    queryKey: ["fiscal-years", tenantId, sessionVersion],
    enabled: tenantId !== "",
    retry: false,
    queryFn: ({ signal }) => loadFiscalYears(tenantId, signal),
  })
  const years = useMemo(
    () => fiscalYears.data?.fiscal_years ?? [],
    [fiscalYears.data],
  )
  const selectedYear =
    years.find((year) => year.id === selectedYearId) ??
    defaultFiscalYear(years)
  const periodValid =
    /^\d{4}-\d{2}-\d{2}$/.test(period.from) &&
    /^\d{4}-\d{2}-\d{2}$/.test(period.to) &&
    period.from <= period.to
  // Contexte Copilot (#231) : en période libre, le mois complet
  // affiché est publié au tiroir ; en mode exercice, aucune
  // période mensuelle n'est inventée. Purgé au démontage.
  useEffect(() => {
    publishCopilotPeriod(
      mode === "period" && periodValid
        ? screenPeriodValue(period.from, period.to)
        : null,
    )
    return () => clearCopilotPeriod()
  }, [mode, period, periodValid])

  const selection: IncomeStatementSelection | null =
    mode === "fiscal_year"
      ? selectedYear
        ? { mode: "fiscal_year", fiscalYearId: selectedYear.id }
        : null
      : periodValid
        ? { mode: "period", from: period.from, to: period.to }
        : null

  const report = useQuery({
    queryKey: [
      "reports",
      "income-statement",
      tenantId,
      sessionVersion,
      selection?.mode ?? "none",
      selection?.mode === "fiscal_year" ? selection.fiscalYearId : "",
      selection?.mode === "period" ? selection.from : "",
      selection?.mode === "period" ? selection.to : "",
    ],
    enabled: tenantId !== "" && selection !== null,
    retry: false,
    queryFn: ({ signal }) => {
      if (selection === null) throw new Error("Sélection absente")
      return loadIncomeStatement(tenantId, selection, signal)
    },
  })

  async function exportCsv() {
    if (csvPendingRef.current || selection === null) return
    csvPendingRef.current = true
    setCsvPending(true)
    setCsvError(null)
    try {
      await downloadIncomeStatementCsv(tenantId, selection)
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
    <section className="grid min-w-0 gap-4">
      <div>
        <h1 className="font-serif text-3xl text-[var(--review-ink)]">
          Compte de résultat
        </h1>
        <p className="mt-1 text-sm text-[var(--review-dim)]">
          Soldes intermédiaires SYSCOHADA révisé (système normal), calculés
          depuis les écritures comptabilisées, à-nouveaux exclus, avec
          comparatif N-1 quand il existe.
        </p>
        <p className="mt-1 text-sm font-bold text-[var(--review-gold-ink)]">
          Structure à valider par l'expert-comptable : correspondance
          postes/comptes non vérifiée.
        </p>
      </div>

      <div className="flex flex-wrap items-start gap-3">
        <div
          role="group"
          aria-label="Mode de période"
          className="flex rounded-lg border border-[var(--review-rule)] bg-[var(--review-panel)] p-1"
        >
          {(
            [
              { value: "fiscal_year", label: "Exercice" },
              { value: "period", label: "Période libre" },
            ] as const
          ).map((item) => (
            <button
              key={item.value}
              type="button"
              aria-pressed={mode === item.value}
              onClick={() => setMode(item.value)}
              className={cn(
                "rounded-md px-4 py-2 text-sm font-bold text-[#585254]",
                mode === item.value && "bg-[#123a33] text-white",
              )}
            >
              {item.label}
            </button>
          ))}
        </div>
        {mode === "fiscal_year" ? (
          <label className="grid min-w-0 max-w-full gap-1 text-[11px] font-bold text-[var(--review-dim)]">
            Exercice
            <select
              aria-label="Exercice"
              className="min-h-[35px] w-full min-w-0 max-w-full truncate rounded-md border border-[var(--review-rule)] bg-white px-2.5 py-1 text-sm font-medium text-[var(--review-ink)]"
              value={selectedYear?.id ?? ""}
              disabled={years.length === 0}
              onChange={(event) => setSelectedYearId(event.target.value)}
            >
              {years.length === 0 ? (
                <option value="">Aucun exercice déclaré</option>
              ) : null}
              {years.map((year) => (
                <option key={year.id} value={year.id}>
                  {year.label} ({formatDate(year.start_date)} –{" "}
                  {formatDate(year.end_date)})
                  {year.status === "OPEN" ? " — ouvert" : " — clos"}
                </option>
              ))}
            </select>
          </label>
        ) : (
          <>
            <DateField
              label="Début de période"
              required
              labelClassName="text-[11px] font-bold text-[var(--review-dim)]"
              inputClassName="min-h-[35px] w-[145px] rounded-md border border-[var(--review-rule)] bg-white px-2.5 py-1 text-xs font-medium text-[var(--review-ink)]"
              value={period.from}
              onChange={(from) =>
                setPeriod((current) => ({ ...current, from }))
              }
            />
            <DateField
              label="Fin de période"
              required
              labelClassName="text-[11px] font-bold text-[var(--review-dim)]"
              inputClassName="min-h-[35px] w-[145px] rounded-md border border-[var(--review-rule)] bg-white px-2.5 py-1 text-xs font-medium text-[var(--review-ink)]"
              value={period.to}
              onChange={(to) => setPeriod((current) => ({ ...current, to }))}
            />
          </>
        )}
        <Button
          type="button"
          variant="outline"
          disabled={csvPending || report.data === undefined}
          onClick={() => void exportCsv()}
        >
          <Download aria-hidden className="size-4" />
          {csvPending ? "Export…" : "Exporter en CSV"}
        </Button>
      </div>

      {csvError ? (
        <p
          role="alert"
          className="rounded-lg bg-[var(--review-red-bg)] px-4 py-3 text-sm font-bold text-[var(--review-red)]"
        >
          {csvError}
        </p>
      ) : null}
      {mode === "fiscal_year" && fiscalYears.isSuccess && years.length === 0 ? (
        <div className="rounded-lg bg-[var(--review-sand)] px-4 py-6 text-center">
          <p className="font-bold text-[var(--review-ink)]">
            Aucun exercice déclaré dans ce dossier
          </p>
          <p className="mt-1 text-sm text-[var(--review-dim)]">
            Déclarez un exercice dans l'écran Exercice, ou basculez en
            période libre pour un compte de résultat intermédiaire.
          </p>
        </div>
      ) : mode === "period" && !periodValid ? (
        <p
          role="alert"
          className="rounded-lg bg-[var(--review-red-bg)] px-4 py-3 text-sm font-bold text-[var(--review-red)]"
        >
          Période invalide : la date de début doit précéder la date de fin.
        </p>
      ) : fiscalYears.isLoading || report.isLoading ? (
        <p role="status" className="text-sm text-[var(--review-dim)]">
          Chargement du compte de résultat…
        </p>
      ) : fiscalYears.isError || report.isError ? (
        <div
          role="alert"
          className="rounded-lg bg-[var(--review-red-bg)] px-4 py-3 text-sm text-[var(--review-red)]"
        >
          <p className="font-bold">Compte de résultat indisponible</p>
          <p className="mt-0.5">
            {isApiError(report.error ?? fiscalYears.error)
              ? (report.error ?? fiscalYears.error)?.message
              : "Le service n'a pas répondu."}
          </p>
          <Button
            type="button"
            variant="outline"
            className="mt-3"
            onClick={() => {
              void fiscalYears.refetch()
              void report.refetch()
            }}
          >
            Réessayer
          </Button>
        </div>
      ) : report.data ? (
        <>
          <p className="text-sm text-[var(--review-dim)]">
            {report.data.fiscal_year
              ? `${report.data.fiscal_year.label}, ${periodLabel(report.data.period)}`
              : `Période libre, ${periodLabel(report.data.period)}`}
            {report.data.comparative
              ? ` — comparatif ${periodLabel(report.data.comparative.period)}`
              : ""}
            . Montants en XOF, valeur absolue avec le signe imprimé du
            modèle (+ produit, − charge).
          </p>
          <ControlsPanel report={report.data} />
          <div className="min-w-0 rounded-xl bg-[var(--review-panel)] p-3 shadow-sm sm:p-4">
            <StatementTable report={report.data} />
            <p className="mt-3 text-xs text-[var(--review-dim)]">
              {report.data.disclaimer} Modèle : {report.data.model.framework}.
            </p>
          </div>
        </>
      ) : null}
    </section>
  )
}
