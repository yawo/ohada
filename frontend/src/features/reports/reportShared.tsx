// Éléments partagés des écrans d'états #217 (notes annexes et
// flux de trésorerie) : sélecteur exercice/période libre, panneau
// de contrôles cliquables, formatage des dates et montants. Le
// serveur calcule tout ; l'écran affiche, sans agréger aucun
// montant et sans flottant.

import { Link } from "react-router-dom"
import { Download } from "lucide-react"
import { Button } from "@/components/ui/button.tsx"
import { DateField } from "@/components/DateField.tsx"
import { cn } from "@/lib/utils.ts"
import { formatXof } from "@/lib/money.ts"
import type { FiscalYear } from "../fiscal-year/fiscalYear.ts"
import type { ReportPeriod } from "./reports.ts"
import { formatReportDate } from "./reportSharedHook.ts"
import type { IncomeStatementControl } from "./incomeStatement.ts"

export function ControlsPanel({
  controls,
  label,
}: {
  controls: IncomeStatementControl[]
  label: string
}) {
  if (controls.length === 0) return null
  return (
    <div className="grid gap-2" aria-label={label}>
      {controls.map((control, index) => {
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

export type ReportMode = "fiscal_year" | "period"

export function ReportPeriodSelector({
  mode,
  setMode,
  years,
  selectedYear,
  setSelectedYearId,
  period,
  setPeriod,
  csvPending,
  csvDisabled,
  onExportCsv,
}: {
  mode: ReportMode
  setMode: (mode: ReportMode) => void
  years: FiscalYear[]
  selectedYear: FiscalYear | null
  setSelectedYearId: (id: string) => void
  period: ReportPeriod
  setPeriod: (period: ReportPeriod) => void
  csvPending: boolean
  csvDisabled: boolean
  onExportCsv: () => void
}) {
  return (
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
                {year.label} ({formatReportDate(year.start_date)} –{" "}
                {formatReportDate(year.end_date)})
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
            onChange={(from) => setPeriod({ ...period, from })}
          />
          <DateField
            label="Fin de période"
            required
            labelClassName="text-[11px] font-bold text-[var(--review-dim)]"
            inputClassName="min-h-[35px] w-[145px] rounded-md border border-[var(--review-rule)] bg-white px-2.5 py-1 text-xs font-medium text-[var(--review-ink)]"
            value={period.to}
            onChange={(to) => setPeriod({ ...period, to })}
          />
        </>
      )}
      <Button
        type="button"
        variant="outline"
        disabled={csvPending || csvDisabled}
        onClick={onExportCsv}
      >
        <Download aria-hidden className="size-4" />
        {csvPending ? "Export…" : "Exporter en CSV"}
      </Button>
    </div>
  )
}
