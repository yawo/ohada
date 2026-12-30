// Écran « Bilan » (#214) : actif brut/amortissements/net puis
// passif net, comparatif N-1, contrôle d'équilibre en tête,
// panneau de contrôles cliquables, CSV serveur, mention expert.
// Sélecteur d'exercice ou date d'arrêté. Le serveur calcule tout
// (routage par le sens du solde, CJ calculé, CJ1, seaux inclus
// dans les totaux) ; l'écran affiche sans agréger.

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
import {
  downloadBalanceSheetCsv,
  loadBalanceSheet,
  type BalanceSheetLine,
  type BalanceSheetReport,
  type BalanceSheetSelection,
} from "./balanceSheet.ts"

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

function defaultFiscalYear(years: FiscalYear[]): FiscalYear | null {
  const sorted = [...years].sort((a, b) =>
    b.start_date.localeCompare(a.start_date),
  )
  return sorted.find((year) => year.status === "OPEN") ?? sorted[0] ?? null
}

function amount(value: string | null): string {
  return value === null ? "—" : formatXof(value).replace(/ XOF$/, "")
}

function ControlsPanel({ report }: { report: BalanceSheetReport }) {
  if (report.controls.length === 0) return null
  return (
    <div className="grid gap-2" aria-label="Contrôles du bilan">
      {report.controls.map((control, index) => {
        const severity = control.severity
        const content = (
          <>
            <span className="font-bold">
              {severity === "error"
                ? "Bloquant"
                : severity === "warning"
                  ? "À vérifier"
                  : "Information"}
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
          severity === "error"
            ? "bg-[var(--review-red-bg)] text-[var(--review-red)]"
            : severity === "warning"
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

function SideTable({
  title,
  lines,
  withGross,
  comparativeLabel,
  unmapped,
}: {
  title: string
  lines: BalanceSheetLine[]
  withGross: boolean
  comparativeLabel: string
  unmapped: BalanceSheetReport["unmapped"]["actif"]
}) {
  return (
    <div className="min-w-0">
      <h2 className="mb-2 font-serif text-xl text-[var(--review-ink)]">
        {title}
      </h2>
      <div className="overflow-x-auto">
        <table className="w-full min-w-[320px] border-collapse text-[12px] sm:text-sm">
          <thead>
            <tr className="border-b-2 border-[var(--review-rule)] text-left text-[11px] font-bold uppercase tracking-wide text-[var(--review-dim)]">
              <th className="py-2 pr-2">Réf</th>
              <th className="py-2 pr-2">Poste</th>
              {withGross ? (
                <>
                  <th className="py-2 pr-2 text-right">Brut</th>
                  <th className="py-2 pr-2 text-right">Amort. et dépr.</th>
                </>
              ) : null}
              <th className="py-2 pr-2 text-right">Net N</th>
              <th className="py-2 text-right">{comparativeLabel}</th>
            </tr>
          </thead>
          <tbody>
            {lines.map((line) => {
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
                  <td className="py-2 pr-2 font-bold tabular-nums">
                    {line.ref}
                  </td>
                  <td className="py-2 pr-2">
                    {line.label}
                    {line.note ? (
                      <span className="block text-xs font-normal text-[var(--review-dim)]">
                        {line.note}
                      </span>
                    ) : null}
                  </td>
                  {withGross ? (
                    <>
                      <td className="whitespace-nowrap py-2 pr-2 text-right tabular-nums">
                        {amount(line.gross_xof)}
                      </td>
                      <td className="whitespace-nowrap py-2 pr-2 text-right tabular-nums">
                        {amount(line.depreciation_xof)}
                      </td>
                    </>
                  ) : null}
                  <td className="whitespace-nowrap py-2 pr-2 text-right tabular-nums">
                    {amount(line.net_xof)}
                  </td>
                  <td className="whitespace-nowrap py-2 text-right tabular-nums">
                    {amount(line.net_n1_xof)}
                  </td>
                </tr>
              )
            })}
            {unmapped.accounts.length > 0 ? (
              <tr className="border-b border-[var(--review-rule)] text-[var(--review-gold-ink)]">
                <td className="py-2 pr-2 font-bold">—</td>
                <td className="py-2 pr-2">
                  Comptes non affectés (inclus dans le total général) :{" "}
                  {unmapped.accounts
                    .map(
                      (account) =>
                        `${account.account_code} (${formatXof(account.amount_xof)})`,
                    )
                    .join(", ")}
                </td>
                {withGross ? (
                  <>
                    <td className="whitespace-nowrap py-2 pr-2 text-right tabular-nums">
                      {amount(unmapped.amount_xof)}
                    </td>
                    <td className="py-2 pr-2" />
                  </>
                ) : null}
                <td className="whitespace-nowrap py-2 pr-2 text-right tabular-nums">
                  {amount(unmapped.amount_xof)}
                </td>
                <td className="py-2" />
              </tr>
            ) : null}
          </tbody>
        </table>
      </div>
    </div>
  )
}

export default function BalanceSheetPage() {
  const tenant = useTenant()
  const tenantId = tenant.tenantId ?? ""
  const sessionVersion = getSessionVersion()
  const [mode, setMode] = useState<"fiscal_year" | "as_of">("fiscal_year")
  const [selectedYearId, setSelectedYearId] = useState<string | null>(null)
  const [asOf, setAsOf] = useState("")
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
  const asOfValid = /^\d{4}-\d{2}-\d{2}$/.test(asOf)
  // Contexte Copilot (#231) : la date d'arrêté est publiée au
  // tiroir ; en mode exercice, aucune période n'est inventée.
  // Purgé au démontage.
  useEffect(() => {
    publishCopilotPeriod(
      mode === "as_of" && asOfValid ? screenPeriodValue(asOf, asOf) : null,
    )
    return () => clearCopilotPeriod()
  }, [mode, asOf, asOfValid])

  const selection: BalanceSheetSelection | null =
    mode === "fiscal_year"
      ? selectedYear
        ? { mode: "fiscal_year", fiscalYearId: selectedYear.id }
        : null
      : asOfValid
        ? { mode: "as_of", asOf }
        : null

  const report = useQuery({
    queryKey: [
      "reports",
      "balance-sheet",
      tenantId,
      sessionVersion,
      selection?.mode ?? "none",
      selection?.mode === "fiscal_year" ? selection.fiscalYearId : "",
      selection?.mode === "as_of" ? selection.asOf : "",
    ],
    enabled: tenantId !== "" && selection !== null,
    retry: false,
    queryFn: ({ signal }) => {
      if (selection === null) throw new Error("Sélection absente")
      return loadBalanceSheet(tenantId, selection, signal)
    },
  })

  async function exportCsv() {
    if (csvPendingRef.current || selection === null) return
    csvPendingRef.current = true
    setCsvPending(true)
    setCsvError(null)
    try {
      await downloadBalanceSheetCsv(tenantId, selection)
    } catch (error) {
      setCsvError(
        error instanceof Error ? error.message : "Export CSV impossible",
      )
    } finally {
      csvPendingRef.current = false
      setCsvPending(false)
    }
  }

  const comparativeLabel =
    report.data?.comparative == null
      ? "Net N-1"
      : `Net N-1 — ${report.data.comparative.fiscal_year.label}`

  return (
    <section className="grid min-w-0 gap-4">
      <div>
        <h1 className="font-serif text-3xl text-[var(--review-ink)]">Bilan</h1>
        <p className="mt-1 text-sm text-[var(--review-dim)]">
          Actif et passif SYSCOHADA révisé (système normal), calculés depuis
          les écritures comptabilisées de l'exercice, routage par le sens du
          solde, résultat de l'exercice calculé (CJ) et résultat antérieur en
          attente d'affectation (CJ1).
        </p>
        <p className="mt-1 text-sm font-bold text-[var(--review-gold-ink)]">
          Structure à valider par l'expert-comptable : correspondance
          postes/comptes non vérifiée.
        </p>
      </div>

      <div className="flex flex-wrap items-start gap-3">
        <div
          role="group"
          aria-label="Mode d'arrêté"
          className="flex rounded-lg border border-[var(--review-rule)] bg-[var(--review-panel)] p-1"
        >
          {(
            [
              { value: "fiscal_year", label: "Exercice" },
              { value: "as_of", label: "Date d'arrêté" },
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
          <DateField
            label="Date d'arrêté"
            required
            labelClassName="text-[11px] font-bold text-[var(--review-dim)]"
            inputClassName="min-h-[35px] w-[145px] rounded-md border border-[var(--review-rule)] bg-white px-2.5 py-1 text-xs font-medium text-[var(--review-ink)]"
            value={asOf}
            onChange={setAsOf}
          />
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
            Déclarez un exercice dans l'écran Exercice : un bilan s'arrête à
            une date d'un exercice déclaré.
          </p>
        </div>
      ) : fiscalYears.isLoading || report.isLoading ? (
        <p role="status" className="text-sm text-[var(--review-dim)]">
          Chargement du bilan…
        </p>
      ) : fiscalYears.isError || report.isError ? (
        <div
          role="alert"
          className="rounded-lg bg-[var(--review-red-bg)] px-4 py-3 text-sm text-[var(--review-red)]"
        >
          <p className="font-bold">Bilan indisponible</p>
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
          <div
            role="status"
            className={cn(
              "rounded-lg px-4 py-3 text-sm font-bold",
              report.data.totals.balanced
                ? "bg-[var(--review-sand)] text-[var(--review-ink)]"
                : "bg-[var(--review-red-bg)] text-[var(--review-red)]",
            )}
          >
            {report.data.totals.balanced
              ? `Bilan équilibré au ${formatDate(report.data.as_of)} : actif net ${formatXof(report.data.totals.actif_xof)} = passif ${formatXof(report.data.totals.passif_xof)}.`
              : `Bilan déséquilibré au ${formatDate(report.data.as_of)} : actif net ${formatXof(report.data.totals.actif_xof)}, passif ${formatXof(report.data.totals.passif_xof)}, écart ${formatXof(report.data.totals.gap_xof)} nommé, jamais absorbé.`}
          </div>
          <ControlsPanel report={report.data} />
          <div className="grid min-w-0 gap-6 rounded-xl bg-[var(--review-panel)] p-3 shadow-sm sm:p-4">
            <SideTable
              title="Actif"
              lines={report.data.actif.lines}
              withGross
              comparativeLabel={comparativeLabel}
              unmapped={report.data.unmapped.actif}
            />
            <SideTable
              title="Passif"
              lines={report.data.passif.lines}
              withGross={false}
              comparativeLabel={comparativeLabel}
              unmapped={report.data.unmapped.passif}
            />
            <p className="text-xs text-[var(--review-dim)]">
              {report.data.disclaimer} Modèle : {report.data.model.framework}.
              {report.data.comparative === null
                ? " Aucun exercice précédent déclaré : colonne N-1 vide, sans zéro trompeur."
                : ""}
            </p>
          </div>
        </>
      ) : null}
    </section>
  )
}
