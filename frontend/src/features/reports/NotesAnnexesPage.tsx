// Écran « Notes annexes » (#217) : les 36 notes du système
// normal dans l'ordre officiel, chaque note dépliable, tableau
// pour les notes calculées, badge « Néant » en toutes lettres
// pour les notes à zéro, bandeau « À compléter par le cabinet »
// pour les notes dont le contenu n'est pas porté par
// l'application (aucun texte inventé), panneau de contrôles
// cliquables, export CSV serveur, mention expert. Sélecteur
// d'exercice (défaut : exercice ouvert, sinon le plus récent) et
// bascule période libre. Le serveur calcule tout.

import { useQuery } from "@tanstack/react-query"
import { Button } from "@/components/ui/button.tsx"
import { isApiError } from "@/api/client.ts"
import { cn } from "@/lib/utils.ts"
import {
  downloadNotesAnnexesCsv,
  loadNotesAnnexes,
  type NotesAnnexesNote,
  type NotesAnnexesReport,
} from "./notesAnnexes.ts"
import { ControlsPanel, ReportPeriodSelector } from "./reportShared.tsx"
import {
  periodLabel,
  useReportSelection,
  xofAmount,
} from "./reportSharedHook.ts"

function NoteCard({ note }: { note: NotesAnnexesNote }) {
  return (
    <details
      className="min-w-0 rounded-xl bg-[var(--review-panel)] p-3 shadow-sm sm:p-4"
      data-note={note.numero}
      open={note.statut === "CALCULE"}
    >
      <summary className="cursor-pointer text-sm font-bold text-[var(--review-ink)]">
        <span className="tabular-nums">Note {note.numero}</span>
        <span className="mx-2 text-[var(--review-dim)]">—</span>
        {note.titre}
        {note.statut === "NEANT" ? (
          <span className="ml-2 rounded-full bg-[var(--review-sand)] px-2 py-0.5 text-[11px] font-bold text-[var(--review-dim)]">
            Néant
          </span>
        ) : note.statut === "A_COMPLETER" ? (
          <span className="ml-2 rounded-full bg-[var(--review-amber-bg)] px-2 py-0.5 text-[11px] font-bold text-[var(--review-gold-ink)]">
            À compléter par le cabinet
          </span>
        ) : null}
      </summary>
      {note.statut === "NEANT" ? (
        <p className="mt-2 text-sm text-[var(--review-dim)]">
          Néant : aucun montant sur l'exercice pour cette note.
        </p>
      ) : note.statut === "A_COMPLETER" ? (
        <p className="mt-2 rounded-lg bg-[var(--review-amber-bg)] px-3 py-2 text-sm text-[var(--review-gold-ink)]">
          À compléter par le cabinet : ce contenu n'est pas porté par
          l'application, aucun texte n'est inventé.
        </p>
      ) : (
        <div className="mt-2 overflow-x-auto">
          <table className="w-full min-w-[280px] border-collapse text-[13px] sm:text-sm">
            <thead>
              <tr className="border-b-2 border-[var(--review-rule)] text-left text-[11px] font-bold uppercase tracking-wide text-[var(--review-dim)]">
                <th className="py-2 pr-2 sm:pr-3">Réf</th>
                <th className="py-2 pr-2 sm:pr-3">Ligne</th>
                <th className="py-2 text-right">Montant (XOF)</th>
              </tr>
            </thead>
            <tbody>
              {note.rows.map((row) => (
                <tr
                  key={row.ref}
                  data-ref={row.ref}
                  className="border-b border-[var(--review-rule)] text-[var(--review-ink)]"
                >
                  <td className="py-2 pr-2 font-bold tabular-nums sm:pr-3">
                    {row.ref}
                  </td>
                  <td className="py-2 pr-2 sm:pr-3">
                    {row.label}
                    {row.restates ? (
                      <span className="block text-xs font-normal text-[var(--review-dim)]">
                        Recoupé avec{" "}
                        {row.restates.statement === "balance_sheet"
                          ? "le bilan"
                          : "le compte de résultat"}{" "}
                        ({row.restates.ref})
                      </span>
                    ) : null}
                    {row.note ? (
                      <span className="block text-xs font-normal text-[var(--review-dim)]">
                        {row.note}
                      </span>
                    ) : null}
                  </td>
                  <td className="whitespace-nowrap py-2 text-right tabular-nums">
                    {xofAmount(row.montant_xof)}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
      {note.note ? (
        <p className="mt-2 text-xs text-[var(--review-dim)]">{note.note}</p>
      ) : null}
    </details>
  )
}

export default function NotesAnnexesPage() {
  const selectionState = useReportSelection(downloadNotesAnnexesCsv)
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
  } = selectionState

  const report = useQuery({
    queryKey: [
      "reports",
      "notes-annexes",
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
      return loadNotesAnnexes(tenantId, selection, signal)
    },
  })
  const data: NotesAnnexesReport | undefined = report.data

  return (
    <section className="grid min-w-0 gap-4">
      <div>
        <h1 className="font-serif text-3xl text-[var(--review-ink)]">
          Notes annexes
        </h1>
        <p className="mt-1 text-sm text-[var(--review-dim)]">
          Notes du SYSCOHADA révisé (système normal) dans l'ordre officiel,
          calculées depuis les écritures comptabilisées. Une note à zéro
          affiche « Néant », une note non portée par l'application est à
          compléter par le cabinet.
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
          Chargement des notes annexes…
        </p>
      ) : fiscalYears.isError || report.isError ? (
        <div
          role="alert"
          className="rounded-lg bg-[var(--review-red-bg)] px-4 py-3 text-sm text-[var(--review-red)]"
        >
          <p className="font-bold">Notes annexes indisponibles</p>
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
            . Montants en XOF.
          </p>
          <ControlsPanel
            controls={data.controls}
            label="Contrôles des notes annexes"
          />
          <div className={cn("grid min-w-0 gap-3")}>
            {data.notes.map((note) => (
              <NoteCard key={note.numero} note={note} />
            ))}
          </div>
          <p className="text-xs text-[var(--review-dim)]">
            {data.disclaimer} Modèle : {data.model.framework}.
          </p>
        </>
      ) : null}
    </section>
  )
}
