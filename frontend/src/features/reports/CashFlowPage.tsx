// Écran « Flux de trésorerie » (#217) : trésorerie d'ouverture,
// variation et trésorerie de clôture en en-tête, tableau du
// modèle par blocs (opérationnel, investissement, financement),
// contrôles de bouclage cliquables, export CSV serveur, mention
// expert. Sélecteur d'exercice (défaut : exercice ouvert, sinon
// le plus récent) et bascule période libre. Convention débit -
// crédit du serveur : encaissement positif, décaissement
// négatif. Le serveur calcule tout, l'écran n'agrège rien.

import { useQuery } from "@tanstack/react-query"
import { Button } from "@/components/ui/button.tsx"
import { isApiError } from "@/api/client.ts"
import { cn } from "@/lib/utils.ts"
import {
  downloadCashFlowCsv,
  loadCashFlow,
  type CashFlowReport,
} from "./cashFlow.ts"
import { ControlsPanel, ReportPeriodSelector } from "./reportShared.tsx"
import {
  periodLabel,
  useReportSelection,
  xofAmount,
} from "./reportSharedHook.ts"

function TreasuryHeader({ report }: { report: CashFlowReport }) {
  const cards = [
    { label: "Trésorerie nette à l'ouverture", value: report.treasury.opening_xof },
    { label: "Variation de trésorerie", value: report.treasury.variation_xof },
    { label: "Trésorerie nette à la clôture", value: report.treasury.closing_xof },
  ]
  return (
    <div className="grid min-w-0 gap-3 sm:grid-cols-3">
      {cards.map((card) => (
        <div
          key={card.label}
          className="min-w-0 rounded-xl bg-[var(--review-panel)] p-4 shadow-sm"
        >
          <p className="text-[11px] font-bold uppercase tracking-wide text-[var(--review-dim)]">
            {card.label}
          </p>
          <p className="mt-1 break-words text-xl font-bold tabular-nums text-[var(--review-ink)]">
            {xofAmount(card.value)}{" "}
            <span className="text-sm font-medium text-[var(--review-dim)]">
              XOF
            </span>
          </p>
        </div>
      ))}
    </div>
  )
}

function CashFlowTable({ report }: { report: CashFlowReport }) {
  return (
    <div className="overflow-x-auto">
      <table className="w-full min-w-[280px] border-collapse text-[13px] sm:text-sm">
        <thead>
          <tr className="border-b-2 border-[var(--review-rule)] text-left text-[11px] font-bold uppercase tracking-wide text-[var(--review-dim)]">
            <th className="py-2 pr-2 sm:pr-3">Réf</th>
            <th className="py-2 pr-2 sm:pr-3">Poste</th>
            <th className="py-2 text-right">Montant (XOF)</th>
          </tr>
        </thead>
        <tbody>
          {report.lines.map((line) => {
            const emphasis =
              line.kind === "SUBTOTAL" ||
              line.kind === "OPENING_BALANCE" ||
              line.kind === "CLOSING_BALANCE"
            return (
              <tr
                key={line.ref}
                data-ref={line.ref}
                className={cn(
                  "border-b border-[var(--review-rule)] text-[var(--review-ink)]",
                  emphasis &&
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
                <td className="whitespace-nowrap py-2 text-right tabular-nums">
                  {xofAmount(line.montant_xof)}
                </td>
              </tr>
            )
          })}
        </tbody>
      </table>
    </div>
  )
}

export default function CashFlowPage() {
  const {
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
  } = useReportSelection(downloadCashFlowCsv)

  const report = useQuery({
    queryKey: [
      "reports",
      "cash-flow",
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
      return loadCashFlow(tenantId, selection, signal)
    },
  })
  const data: CashFlowReport | undefined = report.data

  return (
    <section className="grid min-w-0 gap-4">
      <div>
        <h1 className="font-serif text-3xl text-[var(--review-ink)]">
          Flux de trésorerie
        </h1>
        <p className="mt-1 text-sm text-[var(--review-dim)]">
          Tableau des flux SYSCOHADA révisé (système normal), calculé depuis
          les écritures comptabilisées, à-nouveaux repris dans la trésorerie
          d'ouverture. Encaissement positif, décaissement négatif.
        </p>
        <p className="mt-1 text-sm font-bold text-[var(--review-gold-ink)]">
          Structure à valider par l'expert-comptable : correspondance
          postes/comptes non vérifiée.
        </p>
      </div>

      <ReportPeriodSelector
        mode={mode}
        setMode={setMode}
        years={years}
        selectedYear={selectedYear}
        setSelectedYearId={setSelectedYearId}
        period={period}
        setPeriod={setPeriod}
        csvPending={csvPending}
        csvDisabled={data === undefined}
        onExportCsv={() => void exportCsv()}
      />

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
            période libre.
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
          Chargement du tableau des flux…
        </p>
      ) : fiscalYears.isError || report.isError ? (
        <div
          role="alert"
          className="rounded-lg bg-[var(--review-red-bg)] px-4 py-3 text-sm text-[var(--review-red)]"
        >
          <p className="font-bold">Tableau des flux indisponible</p>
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
      ) : data ? (
        <>
          <p className="text-sm text-[var(--review-dim)]">
            {data.fiscal_year
              ? `${data.fiscal_year.label}, ${periodLabel(data.period)}`
              : `Période libre, ${periodLabel(data.period)}`}
            . Montants en XOF, encaissement positif.
          </p>
          <TreasuryHeader report={data} />
          <ControlsPanel
            controls={data.controls}
            label="Contrôles du tableau des flux"
          />
          <div className="min-w-0 rounded-xl bg-[var(--review-panel)] p-3 shadow-sm sm:p-4">
            <CashFlowTable report={data} />
            <p className="mt-3 text-xs text-[var(--review-dim)]">
              {data.disclaimer} Modèle : {data.model.framework}.
            </p>
          </div>
        </>
      ) : null}
    </section>
  )
}
