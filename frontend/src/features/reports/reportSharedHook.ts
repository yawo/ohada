// Sélection et formatage partagés des écrans d'états #217 :
// exercice ouvert par défaut sinon le plus récent, export CSV
// protégé contre le double clic, montants et dates formatés sans
// flottant. Le serveur calcule tout.

import { useEffect, useMemo, useRef, useState } from "react"
import { useQuery } from "@tanstack/react-query"
import { getSessionVersion } from "@/api/config.ts"
import { useTenant } from "@/api/tenant.ts"
import { formatXof } from "@/lib/money.ts"
import {
  clearCopilotPeriod,
  publishCopilotPeriod,
  screenPeriodValue,
} from "@/components/copilot/copilotContext.ts"
import { loadFiscalYears, type FiscalYear } from "../fiscal-year/fiscalYear.ts"
import { currentMonthPeriod, type ReportPeriod } from "./reports.ts"
import type { ReportSelection } from "./notesAnnexes.ts"
import type { ReportMode } from "./reportShared.tsx"

const NBSP = "\u00a0"

export function xofAmount(value: string): string {
  return formatXof(value).replace(/ /g, NBSP).replace(`${NBSP}XOF`, "")
}

const dateFormatter = new Intl.DateTimeFormat("fr-FR", {
  day: "2-digit",
  month: "long",
  year: "numeric",
  timeZone: "UTC",
})

export function formatReportDate(date: string): string {
  const parsed = new Date(`${date}T00:00:00Z`)
  return Number.isNaN(parsed.getTime()) ? date : dateFormatter.format(parsed)
}

export function periodLabel(period: { from: string; to: string }): string {
  return `du ${formatReportDate(period.from)} au ${formatReportDate(period.to)}`
}

/** Exercice par défaut : l'ouvert, sinon le plus récent. */
export function defaultFiscalYear(years: FiscalYear[]): FiscalYear | null {
  const sorted = [...years].sort((a, b) =>
    b.start_date.localeCompare(a.start_date),
  )
  return sorted.find((year) => year.status === "OPEN") ?? sorted[0] ?? null
}

/** Sélection exercice/période libre commune aux écrans #217 :
 * exercice ouvert par défaut, sinon le plus récent ; export CSV
 * protégé contre le double clic, erreur nommée. */
export function useReportSelection(
  downloadCsv: (tenantId: string, selection: ReportSelection) => Promise<void>,
) {
  const tenant = useTenant()
  const tenantId = tenant.tenantId ?? ""
  const sessionVersion = getSessionVersion()
  const [mode, setMode] = useState<ReportMode>("fiscal_year")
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
    years.find((year) => year.id === selectedYearId) ?? defaultFiscalYear(years)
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

  const selection: ReportSelection | null =
    mode === "fiscal_year"
      ? selectedYear
        ? { mode: "fiscal_year", fiscalYearId: selectedYear.id }
        : null
      : periodValid
        ? { mode: "period", from: period.from, to: period.to }
        : null

  async function exportCsv() {
    if (csvPendingRef.current || selection === null) return
    csvPendingRef.current = true
    setCsvPending(true)
    setCsvError(null)
    try {
      await downloadCsv(tenantId, selection)
    } catch (error) {
      setCsvError(
        error instanceof Error ? error.message : "Export CSV impossible",
      )
    } finally {
      csvPendingRef.current = false
      setCsvPending(false)
    }
  }

  return {
    tenantId,
    sessionVersion,
    mode,
    setMode,
    years,
    selectedYear,
    setSelectedYearId,
    period,
    setPeriod,
    periodValid,
    selection,
    fiscalYears,
    csvPending,
    csvError,
    exportCsv,
  }
}
