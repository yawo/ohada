// Écran « Exercice » (#203) : exercice courant ou aucun, ouverture
// déclarée (proposition 1er janvier–31 décembre modifiable),
// contrôles cliquables vers Clôture / Grand livre / Rapprochement,
// clôture (mois ouverts bloquants, absence d'à-nouveaux à
// acquitter), réouverture settings motivée, import des
// à-nouveaux avec aperçu (écart exact, lignes refusées), brouillon
// puis comptabilisation explicite. Le serveur décide ; l'écran
// affiche. Le suivi des mutations vit dans le cache React Query
// (mutationKey + useMutationState) : quitter et revenir pendant
// une mutation ne réactive pas le bouton ni ne double l'envoi.

import { useMemo, useState } from "react"
import { Link } from "react-router-dom"
import {
  useMutation,
  useMutationState,
  useQuery,
  useQueryClient,
} from "@tanstack/react-query"
import { Button } from "@/components/ui/button.tsx"
import { isApiError } from "@/api/client.ts"
import { useTenant } from "@/api/tenant.ts"
import { cn } from "@/lib/utils.ts"
import { formatXof } from "@/lib/money.ts"
import {
  closeFiscalYear,
  createOpeningImport,
  fiscalControlLabel,
  fiscalControlScreenLabel,
  fiscalControlScreenPath,
  loadFiscalYearControls,
  loadFiscalYears,
  openFiscalYear,
  postOpeningImport,
  previewOpeningImport,
  proposedFiscalYear,
  reopenFiscalYear,
  type FiscalYear,
  type FiscalYearControl,
  type OpeningImportPreview,
} from "./fiscalYear.ts"

function errorMessage(error: unknown): string {
  if (isApiError(error)) return error.message
  if (error instanceof Error) return error.message
  return "Erreur inattendue"
}

function ControlRow({ control }: { control: FiscalYearControl }) {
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
        {fiscalControlLabel(control.code)}
      </span>
      <span className="tabular-nums text-[var(--review-dim)]">
        {control.count} concerné{control.count > 1 ? "s" : ""}
      </span>
      {present ? (
        <Link
          to={fiscalControlScreenPath(control.screen)}
          className="font-semibold text-[#1d5c43] underline underline-offset-2"
        >
          Ouvrir {fiscalControlScreenLabel(control.screen)}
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

const inputClass =
  "mt-1 w-full rounded-lg border border-[var(--review-rule)] px-3 py-2 font-normal"

export default function FiscalYearPage() {
  const tenant = useTenant()
  const tenantId = tenant.tenantId ?? ""
  const queryClient = useQueryClient()
  const canSettings =
    tenant.scopes.includes("admin") || tenant.scopes.includes("settings")
  const canHitl =
    tenant.scopes.includes("admin") || tenant.scopes.includes("hitl")

  const [selectedId, setSelectedId] = useState<string | null>(null)
  const [actionError, setActionError] = useState<string | null>(null)
  const proposal = useMemo(() => proposedFiscalYear(), [])
  const [label, setLabel] = useState(proposal.label)
  const [startDate, setStartDate] = useState(proposal.startDate)
  const [endDate, setEndDate] = useState(proposal.endDate)
  const [acknowledged, setAcknowledged] = useState<string[]>([])
  const [closeNote, setCloseNote] = useState("")
  const [reopenNote, setReopenNote] = useState("")
  const [csv, setCsv] = useState("")
  const [preview, setPreview] = useState<OpeningImportPreview | null>(null)
  const [previewedCsv, setPreviewedCsv] = useState<string | null>(null)

  const years = useQuery({
    queryKey: ["fiscal-years", tenantId],
    enabled: tenantId !== "",
    retry: false,
    queryFn: ({ signal }) => loadFiscalYears(tenantId, signal),
  })
  const allYears: FiscalYear[] = years.data?.fiscal_years ?? []
  const openYear = years.data?.open_fiscal_year ?? null
  const selected =
    allYears.find((year) => year.id === selectedId) ??
    openYear ??
    allYears[allYears.length - 1] ??
    null

  const controls = useQuery({
    queryKey: ["fiscal-year-controls", tenantId, selected?.id],
    enabled: tenantId !== "" && selected !== null,
    retry: false,
    queryFn: ({ signal }) =>
      loadFiscalYearControls(tenantId, selected?.id ?? "", signal),
  })

  const invalidate = () => {
    void queryClient.invalidateQueries({ queryKey: ["fiscal-years", tenantId] })
    void queryClient.invalidateQueries({
      queryKey: ["fiscal-year-controls", tenantId],
    })
  }
  // Suivi au niveau du cache : une mutation en cours survit au
  // démontage de l'écran, le retour ne permet pas un double envoi.
  const pendingActions = useMutationState({
    filters: { mutationKey: ["fiscal-year-mutation", tenantId], status: "pending" },
    select: (mutation) => mutation.options.mutationKey?.[2] as string,
  })
  const isPending = (action: string) => pendingActions.includes(action)

  const mutationOptions = (action: string) => ({
    mutationKey: ["fiscal-year-mutation", tenantId, action],
    onSuccess: () => {
      setActionError(null)
      invalidate()
    },
    onError: (error: unknown) => setActionError(errorMessage(error)),
  })
  const open = useMutation({
    ...mutationOptions("open"),
    mutationFn: () => openFiscalYear(tenantId, label, startDate, endDate),
    onSuccess: (result) => {
      setActionError(null)
      setSelectedId(result.fiscal_year.id)
      invalidate()
    },
  })
  const close = useMutation({
    ...mutationOptions("close"),
    mutationFn: () =>
      closeFiscalYear(tenantId, selected?.id ?? "", acknowledged, closeNote),
    onSuccess: () => {
      setActionError(null)
      setAcknowledged([])
      setCloseNote("")
      invalidate()
    },
  })
  const reopen = useMutation({
    ...mutationOptions("reopen"),
    mutationFn: () => reopenFiscalYear(tenantId, selected?.id ?? "", reopenNote),
    onSuccess: () => {
      setActionError(null)
      setReopenNote("")
      invalidate()
    },
  })
  const previewImport = useMutation({
    ...mutationOptions("preview"),
    mutationFn: () => previewOpeningImport(tenantId, selected?.id ?? "", csv),
    onSuccess: (result) => {
      setActionError(null)
      setPreview(result)
      setPreviewedCsv(csv)
    },
  })
  const createImport = useMutation({
    ...mutationOptions("create-opening"),
    mutationFn: () => createOpeningImport(tenantId, selected?.id ?? "", csv),
    onSuccess: () => {
      setActionError(null)
      setPreview(null)
      setPreviewedCsv(null)
      setCsv("")
      invalidate()
    },
  })
  const postImport = useMutation({
    ...mutationOptions("post-opening"),
    mutationFn: () =>
      postOpeningImport(
        tenantId,
        selected?.id ?? "",
        selected?.opening_entry?.id ?? "",
      ),
  })

  const controlRows = controls.data?.controls ?? []
  const blocking = controlRows.filter(
    (control) => control.severity === "BLOCKING" && control.count > 0,
  )
  const ackRequired = controlRows.filter(
    (control) => control.requires_acknowledgement && control.count > 0,
  )
  const allAcknowledged = ackRequired.every((control) =>
    acknowledged.includes(control.code),
  )
  const opening = selected?.opening_entry ?? null
  const previewStale = preview !== null && previewedCsv !== csv

  async function readFile(file: File | undefined) {
    if (!file) return
    setCsv(await file.text())
    setPreview(null)
    setPreviewedCsv(null)
  }

  return (
    <div className="space-y-6">
      <div>
        <h1 className="font-serif text-3xl tracking-tight text-[var(--review-ink)]">
          Exercice
        </h1>
        <p className="mt-1 max-w-3xl text-sm text-[var(--review-dim)]">
          Exercice comptable déclaré, reprise des à-nouveaux importée et
          verrou d'exercice : quand un exercice est ouvert, toute écriture
          datée hors de ses bornes est refusée, en plus du verrou mensuel
          de la Clôture. Sans exercice déclaré, rien ne change.
        </p>
      </div>

      {actionError ? (
        <p role="alert" className="rounded-lg bg-[#f7e3e0] px-4 py-3 text-sm font-semibold text-[#8c2b1d]">
          {actionError}
        </p>
      ) : null}

      {years.isPending ? (
        <p role="status">Chargement des exercices…</p>
      ) : years.isError ? (
        <p role="alert" className="text-sm font-semibold text-[#8c2b1d]">
          {errorMessage(years.error)}
        </p>
      ) : (
        <div className="grid min-w-0 gap-6 lg:grid-cols-[minmax(0,22rem)_minmax(0,1fr)]">
          <div className="min-w-0 space-y-6">
            <section aria-label="Exercices" className="rounded-lg bg-white p-4 shadow-sm">
              <h2 className="text-sm font-bold uppercase tracking-wide text-[var(--review-dim)]">
                Exercices
              </h2>
              {allYears.length === 0 ? (
                <p className="mt-2 text-sm text-[var(--review-dim)]">
                  Aucun exercice déclaré pour ce dossier.
                </p>
              ) : (
                <ul className="mt-2 divide-y divide-[var(--review-rule)]">
                  {allYears.map((year) => (
                    <li key={year.id}>
                      <button
                        type="button"
                        onClick={() => {
                          setSelectedId(year.id)
                          setAcknowledged([])
                          setPreview(null)
                          setPreviewedCsv(null)
                          setActionError(null)
                        }}
                        aria-pressed={year.id === selected?.id}
                        className={cn(
                          "flex w-full flex-wrap items-center gap-x-2 gap-y-0.5 py-2.5 text-left text-sm",
                          year.id === selected?.id && "font-bold",
                        )}
                      >
                        <span>{year.label}</span>
                        <span
                          className={cn(
                            "rounded px-1.5 py-0.5 text-[11px] font-bold uppercase tracking-wide",
                            year.status === "CLOSED"
                              ? "bg-[#123a33] text-[#f8f5ef]"
                              : "bg-[#e7efe9] text-[#1d5c43]",
                          )}
                        >
                          {year.status === "CLOSED" ? "Clôturé" : "Ouvert"}
                        </span>
                        <span className="w-full text-xs font-normal text-[var(--review-dim)]">
                          {year.start_date} au {year.end_date} ·{" "}
                          {year.opening_present
                            ? "à-nouveaux comptabilisés"
                            : year.opening_entry
                              ? "à-nouveaux en brouillon"
                              : "sans à-nouveaux"}
                        </span>
                      </button>
                    </li>
                  ))}
                </ul>
              )}
            </section>

            {openYear === null ? (
              <section aria-label="Ouvrir un exercice" className="rounded-lg bg-white p-4 shadow-sm">
                <h2 className="text-sm font-bold uppercase tracking-wide text-[var(--review-dim)]">
                  Ouvrir un exercice
                </h2>
                <p className="mt-1 text-sm text-[var(--review-dim)]">
                  Bornes proposées pour l'année courante, modifiables :
                  exercice long ou décalé accepté. Un seul exercice ouvert
                  par dossier, aucun chevauchement.
                </p>
                <div className="mt-3 space-y-3">
                  <label className="block text-sm font-semibold">
                    Libellé
                    <input
                      type="text"
                      value={label}
                      onChange={(event) => setLabel(event.target.value)}
                      className={inputClass}
                    />
                  </label>
                  <label className="block text-sm font-semibold">
                    Début
                    <input
                      type="date"
                      value={startDate}
                      onChange={(event) => setStartDate(event.target.value)}
                      className={inputClass}
                    />
                  </label>
                  <label className="block text-sm font-semibold">
                    Fin
                    <input
                      type="date"
                      value={endDate}
                      onChange={(event) => setEndDate(event.target.value)}
                      className={inputClass}
                    />
                  </label>
                  <Button
                    type="button"
                    disabled={
                      !canSettings ||
                      label.trim() === "" ||
                      startDate === "" ||
                      endDate === "" ||
                      isPending("open")
                    }
                    onClick={() => open.mutate()}
                  >
                    Ouvrir l'exercice
                  </Button>
                  {!canSettings ? (
                    <p className="text-sm text-[var(--review-dim)]">
                      L'ouverture exige le droit « settings ».
                    </p>
                  ) : null}
                </div>
              </section>
            ) : null}
          </div>

          {selected ? (
            <div className="min-w-0 space-y-6">
              <section aria-label="Contrôles" className="rounded-lg bg-white p-4 shadow-sm">
                <h2 className="text-sm font-bold uppercase tracking-wide text-[var(--review-dim)]">
                  Contrôles — {selected.label} ({selected.start_date} au{" "}
                  {selected.end_date})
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

                {selected.status === "OPEN" ? (
                  <div className="mt-4 space-y-3">
                    {ackRequired.length > 0 ? (
                      <fieldset>
                        <legend className="text-sm font-bold">
                          Acquitter les avertissements
                        </legend>
                        {ackRequired.map((control) => (
                          <label
                            key={control.code}
                            className="mt-1.5 flex items-start gap-2 text-sm"
                          >
                            <input
                              type="checkbox"
                              className="mt-0.5"
                              checked={acknowledged.includes(control.code)}
                              onChange={(event) =>
                                setAcknowledged((previous) =>
                                  event.target.checked
                                    ? [...previous, control.code]
                                    : previous.filter(
                                        (code) => code !== control.code,
                                      ),
                                )
                              }
                            />
                            <span>
                              J'acquitte : {fiscalControlLabel(control.code)}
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
                        className={inputClass}
                      />
                    </label>
                    <Button
                      type="button"
                      disabled={
                        controls.isPending ||
                        blocking.length > 0 ||
                        !allAcknowledged ||
                        !canSettings ||
                        isPending("close")
                      }
                      onClick={() => close.mutate()}
                    >
                      Clôturer l'exercice
                    </Button>
                    {blocking.length > 0 ? (
                      <p className="text-sm text-[var(--review-dim)]">
                        Clôture impossible tant qu'un mois de l'exercice
                        reste ouvert : fermez les mois dans Clôture, sans
                        clôture en masse.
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
                      Exercice clôturé
                      {selected.closed_by ? ` par ${selected.closed_by}` : ""}
                      {selected.closed_at ? ` le ${selected.closed_at}` : ""}.
                      Toute écriture datée dans cet exercice est refusée.
                    </p>
                    <label className="block text-sm font-semibold">
                      Motif de réouverture (obligatoire)
                      <input
                        type="text"
                        value={reopenNote}
                        onChange={(event) => setReopenNote(event.target.value)}
                        className={inputClass}
                      />
                    </label>
                    <Button
                      type="button"
                      disabled={
                        reopenNote.trim() === "" ||
                        !canSettings ||
                        isPending("reopen")
                      }
                      onClick={() => reopen.mutate()}
                    >
                      Rouvrir l'exercice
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
                id="a-nouveaux"
                aria-label="À-nouveaux"
                className="rounded-lg bg-white p-4 shadow-sm"
              >
                <h2 className="text-sm font-bold uppercase tracking-wide text-[var(--review-dim)]">
                  À-nouveaux — {selected.label}
                </h2>
                {opening ? (
                  <div className="mt-2 space-y-3 text-sm">
                    <p>
                      {opening.status === "POSTED"
                        ? "À-nouveaux comptabilisés"
                        : "À-nouveaux en brouillon, pas encore comptabilisés"}{" "}
                      : écriture {opening.id}, journal {opening.journal_code},
                      datée du {opening.entry_date}, total{" "}
                      <span className="font-bold tabular-nums">
                        {formatXof(opening.total_xof)}
                      </span>
                      .
                    </p>
                    {opening.status === "DRAFT" ? (
                      <>
                        <Button
                          type="button"
                          disabled={!canHitl || isPending("post-opening")}
                          onClick={() => postImport.mutate()}
                        >
                          Comptabiliser les à-nouveaux
                        </Button>
                        {!canHitl ? (
                          <p className="text-[var(--review-dim)]">
                            La comptabilisation exige le droit « hitl ».
                          </p>
                        ) : null}
                      </>
                    ) : (
                      <p className="text-[var(--review-dim)]">
                        Un seul à-nouveau par exercice : pour corriger,
                        extournez cette écriture dans le{" "}
                        <Link
                          to="/ledger"
                          className="font-semibold text-[#1d5c43] underline underline-offset-2"
                        >
                          Grand livre
                        </Link>
                        , puis importez un nouvel à-nouveau.
                      </p>
                    )}
                  </div>
                ) : selected.status === "CLOSED" ? (
                  <p className="mt-2 text-sm text-[var(--review-dim)]">
                    Exercice clôturé : import des à-nouveaux refusé.
                    Rouvrez l'exercice pour importer.
                  </p>
                ) : (
                  <div className="mt-2 space-y-3 text-sm">
                    <p className="text-[var(--review-dim)]">
                      Soldes d'ouverture importés, jamais calculés : CSV
                      UTF-8, séparateur « ; » ou « , », en-tête
                      compte;libelle;debit;credit, montants entiers XOF
                      sans séparateur de milliers, une ligne par compte,
                      équilibre exact exigé. Aucun recalcul de TVA ni de
                      retenues : les soldes déclarés sont repris tels
                      quels, compte de TVA compris.
                    </p>
                    <label className="block font-semibold">
                      Fichier CSV
                      <input
                        type="file"
                        accept=".csv,text/csv"
                        className="mt-1 block w-full font-normal"
                        onChange={(event) =>
                          void readFile(event.target.files?.[0])
                        }
                      />
                    </label>
                    <label className="block font-semibold">
                      Ou collez le CSV
                      <textarea
                        value={csv}
                        onChange={(event) => setCsv(event.target.value)}
                        rows={6}
                        className={cn(inputClass, "font-mono text-xs")}
                        placeholder={
                          "compte;libelle;debit;credit\n521;Banque;100000;\n401;Fournisseurs;;100000"
                        }
                      />
                    </label>
                    <div className="flex flex-wrap gap-2">
                      <Button
                        type="button"
                        variant="outline"
                        disabled={
                          !canHitl || csv.trim() === "" || isPending("preview")
                        }
                        onClick={() => previewImport.mutate()}
                      >
                        Aperçu de l'import
                      </Button>
                      <Button
                        type="button"
                        disabled={
                          !canHitl ||
                          preview === null ||
                          !preview.valid ||
                          previewStale ||
                          isPending("create-opening")
                        }
                        onClick={() => createImport.mutate()}
                      >
                        Créer le brouillon d'à-nouveaux
                      </Button>
                    </div>
                    {!canHitl ? (
                      <p className="text-[var(--review-dim)]">
                        L'import exige le droit « hitl ».
                      </p>
                    ) : null}
                    {previewStale ? (
                      <p className="text-[var(--review-dim)]">
                        Le CSV a changé depuis l'aperçu : relancez
                        l'aperçu avant de créer le brouillon.
                      </p>
                    ) : null}
                    {preview ? (
                      <div className="space-y-3">
                        {!preview.balanced ? (
                          <p
                            role="alert"
                            className="rounded-lg bg-[#f7e3e0] px-3 py-2 font-semibold text-[#8c2b1d]"
                          >
                            À-nouveaux déséquilibrés : écart exact de{" "}
                            <span className="tabular-nums">
                              {formatXof(preview.gap_abs_xof)}
                            </span>{" "}
                            (débit − crédit ={" "}
                            <span className="tabular-nums">
                              {formatXof(preview.gap_xof)}
                            </span>
                            ). Aucune ligne d'équilibrage n'est ajoutée.
                          </p>
                        ) : null}
                        {preview.errors.length > 0 ? (
                          <div
                            role="alert"
                            className="rounded-lg bg-[#f7e3e0] px-3 py-2 text-[#8c2b1d]"
                          >
                            <p className="font-bold">
                              Lignes refusées, aucun import partiel :
                            </p>
                            <ul className="mt-1 list-disc pl-5">
                              {preview.errors.map((error) => (
                                <li key={`${error.line}-${error.code}`}>
                                  {error.message}
                                </li>
                              ))}
                            </ul>
                          </div>
                        ) : null}
                        {preview.lines.length > 0 ? (
                          <div className="overflow-x-auto">
                            <table className="w-full min-w-[320px] border-collapse text-[13px] sm:text-sm">
                              <thead>
                                <tr className="border-b-2 border-[var(--review-rule)] text-left text-[11px] font-bold uppercase tracking-wide text-[var(--review-dim)]">
                                  <th className="py-2 pr-3">Compte</th>
                                  <th className="hidden py-2 pr-3 sm:table-cell">Libellé</th>
                                  <th className="py-2 pr-3 text-right">
                                    Débit (XOF)
                                  </th>
                                  <th className="py-2 text-right">
                                    Crédit (XOF)
                                  </th>
                                </tr>
                              </thead>
                              <tbody>
                                {preview.lines.map((line) => (
                                  <tr
                                    key={line.line}
                                    className="border-b border-[var(--review-rule)]"
                                  >
                                    <td className="py-2 pr-3 font-bold tabular-nums">
                                      {line.account_code}
                                    </td>
                                    <td className="hidden py-2 pr-3 sm:table-cell">{line.label}</td>
                                    <td className="whitespace-nowrap py-2 pr-3 text-right tabular-nums">
                                      {line.debit_xof === "0"
                                        ? "—"
                                        : formatXof(line.debit_xof).replace(" XOF", "")}
                                    </td>
                                    <td className="whitespace-nowrap py-2 text-right tabular-nums">
                                      {line.credit_xof === "0"
                                        ? "—"
                                        : formatXof(line.credit_xof).replace(" XOF", "")}
                                    </td>
                                  </tr>
                                ))}
                              </tbody>
                              <tfoot>
                                <tr className="border-t-2 border-[var(--review-rule)] font-bold">
                                  <td className="py-2 pr-3" colSpan={2}>
                                    Totaux
                                  </td>
                                  <td className="whitespace-nowrap py-2 pr-3 text-right tabular-nums">
                                    {formatXof(preview.total_debit_xof).replace(" XOF", "")}
                                  </td>
                                  <td className="whitespace-nowrap py-2 text-right tabular-nums">
                                    {formatXof(preview.total_credit_xof).replace(" XOF", "")}
                                  </td>
                                </tr>
                              </tfoot>
                            </table>
                          </div>
                        ) : null}
                        {preview.valid ? (
                          <p className="font-semibold text-[#1d5c43]">
                            Aperçu équilibré : créez le brouillon, puis
                            comptabilisez-le explicitement. Rien n'est
                            comptabilisé sans votre validation.
                          </p>
                        ) : null}
                      </div>
                    ) : null}
                  </div>
                )}
              </section>
            </div>
          ) : null}
        </div>
      )}
    </div>
  )
}
