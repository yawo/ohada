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
  downloadFiscalYearPackage,
  loadFiscalYearControls,
  loadFiscalYearPackage,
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
import {
  draftAnnualClosing,
  loadAnnualClosing,
} from "../reports/balanceSheet.ts"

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

function AnnualClosingBlock({
  tenantId,
  year,
  canHitl,
  onChanged,
}: {
  tenantId: string
  year: FiscalYear
  canHitl: boolean
  onChanged: () => void
}) {
  const queryClient = useQueryClient()
  const [acknowledged, setAcknowledged] = useState<string[]>([])
  const [error, setError] = useState<string | null>(null)
  const preview = useQuery({
    queryKey: ["annual-closing", tenantId, year.id],
    enabled: tenantId !== "",
    retry: false,
    queryFn: ({ signal }) => loadAnnualClosing(tenantId, year.id, signal),
  })
  const invalidate = () => {
    void queryClient.invalidateQueries({
      queryKey: ["annual-closing", tenantId, year.id],
    })
    onChanged()
  }
  const draft = useMutation({
    mutationKey: ["fiscal-year-mutation", tenantId, "closing-draft"],
    mutationFn: () => draftAnnualClosing(tenantId, year.id, acknowledged),
    onSuccess: () => {
      setError(null)
      invalidate()
    },
    onError: (mutationError: unknown) => setError(errorMessage(mutationError)),
  })
  const existing = preview.data?.existing_opening_entry as
    | { id?: string; status?: string }
    | null
    | undefined
  const targetId = preview.data?.target_fiscal_year?.id ?? ""
  const post = useMutation({
    mutationKey: ["fiscal-year-mutation", tenantId, "closing-post"],
    mutationFn: () => postOpeningImport(tenantId, targetId, existing?.id ?? ""),
    onSuccess: () => {
      setError(null)
      invalidate()
    },
    onError: (mutationError: unknown) => setError(errorMessage(mutationError)),
  })
  const data = preview.data
  const allAcknowledged =
    data !== undefined &&
    data.warnings.every((code) => acknowledged.includes(code))
  return (
    <section
      aria-label="Clôture annuelle"
      className="rounded-lg bg-white p-4 shadow-sm"
    >
      <h2 className="text-sm font-bold uppercase tracking-wide text-[var(--review-dim)]">
        Clôture annuelle — report du résultat et à-nouveaux N+1
      </h2>
      <p className="mt-1 text-sm text-[var(--review-dim)]">
        Le résultat de {year.label} est calculé (classes 6, 7 et 8) et porté
        une seule fois par l'à-nouveaux de l'exercice suivant, avec les soldes
        de bilan lus au grand livre. Aucune écriture ne solde les comptes de
        gestion dans cet exercice. Structure à valider par
        l'expert-comptable.
      </p>
      {error ? (
        <p
          role="alert"
          className="mt-3 rounded-lg bg-[#f7e3e0] px-3 py-2 text-sm font-semibold text-[#8c2b1d]"
        >
          {error}
        </p>
      ) : null}
      {preview.isPending ? (
        <p role="status" className="mt-2 text-sm">
          Chargement de l'aperçu de clôture…
        </p>
      ) : preview.isError ? (
        <p role="alert" className="mt-2 text-sm font-semibold text-[#8c2b1d]">
          {errorMessage(preview.error)}
        </p>
      ) : data ? (
        <div className="mt-3 space-y-3 text-sm">
          <p>
            Résultat de l'exercice :{" "}
            <strong className="tabular-nums">
              {formatXof(data.result.net_xof)}
            </strong>{" "}
            (report sur {data.result.profit_account} si bénéfice,{" "}
            {data.result.loss_account} si perte)
            {data.target_fiscal_year
              ? ` — cible : ${data.target_fiscal_year.label}`
              : " — aucun exercice suivant déclaré"}
            .
          </p>
          {data.controls.length > 0 ? (
            <ul className="space-y-1.5">
              {data.controls.map((control, index) => (
                <li
                  key={`${control.code}-${index}`}
                  className={cn(
                    "rounded-lg px-3 py-2",
                    control.severity === "error"
                      ? "bg-[#f7e3e0] text-[#8c2b1d]"
                      : "bg-[#f6ecd4] text-[#674b24]",
                  )}
                >
                  <strong>
                    {control.severity === "error" ? "Bloquant" : "À vérifier"}
                  </strong>{" "}
                  — {control.message}
                </li>
              ))}
            </ul>
          ) : null}
          {data.lines.length > 0 ? (
            <div className="overflow-x-auto">
              <table className="w-full min-w-[320px] border-collapse text-[13px] sm:text-sm">
                <thead>
                  <tr className="border-b-2 border-[var(--review-rule)] text-left text-[11px] font-bold uppercase tracking-wide text-[var(--review-dim)]">
                    <th className="py-2 pr-3">Compte</th>
                    <th className="hidden py-2 pr-3 sm:table-cell">Libellé</th>
                    <th className="py-2 pr-3 text-right">Débit (XOF)</th>
                    <th className="py-2 text-right">Crédit (XOF)</th>
                  </tr>
                </thead>
                <tbody>
                  {data.lines.map((line) => (
                    <tr
                      key={line.account_code}
                      className={cn(
                        "border-b border-[var(--review-rule)]",
                        line.source === "RESULT" && "font-bold",
                      )}
                    >
                      <td className="py-2 pr-3 font-bold tabular-nums">
                        {line.account_code}
                        {line.source === "RESULT" ? " (résultat)" : ""}
                      </td>
                      <td className="hidden py-2 pr-3 sm:table-cell">
                        {line.label}
                      </td>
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
                      Totaux {data.balanced ? "(équilibrés)" : "(déséquilibrés)"}
                    </td>
                    <td className="whitespace-nowrap py-2 pr-3 text-right tabular-nums">
                      {formatXof(data.total_debit_xof).replace(" XOF", "")}
                    </td>
                    <td className="whitespace-nowrap py-2 text-right tabular-nums">
                      {formatXof(data.total_credit_xof).replace(" XOF", "")}
                    </td>
                  </tr>
                </tfoot>
              </table>
            </div>
          ) : null}
          {data.excluded.length > 0 ? (
            <p className="text-xs text-[var(--review-dim)]">
              Comptes exclus du report :{" "}
              {data.excluded
                .map((row) => `${row.account_code} (${row.reason})`)
                .join(", ")}
              .
            </p>
          ) : null}
          {data.warnings.length > 0 ? (
            <fieldset>
              <legend className="font-bold">Acquitter les avertissements</legend>
              {data.warnings.map((code) => (
                <label key={code} className="mt-1.5 flex items-start gap-2">
                  <input
                    type="checkbox"
                    className="mt-0.5"
                    checked={acknowledged.includes(code)}
                    onChange={(event) =>
                      setAcknowledged((previous) =>
                        event.target.checked
                          ? [...previous, code]
                          : previous.filter((item) => item !== code),
                      )
                    }
                  />
                  <span>
                    {data.controls.find((control) => control.code === code)
                      ?.message ?? code}
                  </span>
                </label>
              ))}
            </fieldset>
          ) : null}
          <div className="flex flex-wrap gap-2">
            <Button
              type="button"
              disabled={
                !canHitl || !data.can_draft || !allAcknowledged || draft.isPending
              }
              onClick={() => draft.mutate()}
            >
              Générer l'à-nouveaux N+1 (brouillon)
            </Button>
            {existing?.status === "DRAFT" ? (
              <Button
                type="button"
                variant="outline"
                disabled={!canHitl || post.isPending}
                onClick={() => post.mutate()}
              >
                Comptabiliser l'à-nouveaux N+1
              </Button>
            ) : null}
            <Link
              to="/ledger"
              className="inline-flex items-center font-semibold text-[#1d5c43] underline underline-offset-2"
            >
              Voir au Grand livre
            </Link>
            <Link
              to="/etats/bilan"
              className="inline-flex items-center font-semibold text-[#1d5c43] underline underline-offset-2"
            >
              Voir le bilan
            </Link>
          </div>
          {!canHitl ? (
            <p className="text-[var(--review-dim)]">
              La génération exige le droit « hitl ».
            </p>
          ) : null}
          {existing ? (
            <p className="text-[var(--review-dim)]">
              À-nouveau N+1 existant : {existing.id} ({existing.status}).
              Correction par extourne puis nouveau report.
            </p>
          ) : null}
        </div>
      ) : null}
    </section>
  )
}


function LiasseBlock({ tenantId, year }: { tenantId: string; year: FiscalYear }) {
  const [error, setError] = useState<string | null>(null)
  const [downloading, setDownloading] = useState(false)
  const manifest = useQuery({
    queryKey: ["fiscal-year-package", tenantId, year.id],
    enabled: tenantId !== "",
    retry: false,
    queryFn: ({ signal }) => loadFiscalYearPackage(tenantId, year.id, signal),
  })
  const data = manifest.data
  return (
    <section aria-label="Liasse de fin d'exercice" className="rounded-lg bg-white p-4 shadow-sm">
      <h2 className="text-sm font-bold uppercase tracking-wide text-[var(--review-dim)]">
        Liasse de fin d'exercice — {year.label}
      </h2>
      <p className="mt-1 text-sm text-[var(--review-dim)]">
        Sept documents calculés par le serveur, identiques aux exports des
        écrans, plus les attestations de retenue par tiers. Structure à
        valider par l'expert-comptable ; ni DSF ni format de dépôt.
      </p>
      {error ? <p role="alert" className="mt-3 rounded-lg bg-[#f7e3e0] px-3 py-2 text-sm font-semibold text-[#8c2b1d]">{error}</p> : null}
      {manifest.isPending ? (
        <p role="status" className="mt-2 text-sm">Chargement du manifeste…</p>
      ) : manifest.isError ? (
        <p role="alert" className="mt-2 text-sm font-semibold text-[#8c2b1d]">{errorMessage(manifest.error)}</p>
      ) : data ? (
        <div className="mt-3 space-y-3 text-sm">
          <p>
            Période {data.period.from} au {data.period.to} · pack {data.pack.pack_id}{" "}
            {data.pack.pack_version} · seuils HITL {formatXof(data.thresholds.hitl_amount_threshold_xof)},
            confiance {data.thresholds.hitl_confidence_threshold_bp} bp, rapprochement{" "}
            {data.thresholds.reconciliation_date_window_days} jours.
          </p>
          <p className="text-[var(--review-dim)]">
            Produite par {data.actor.actor_id} ({data.actor.authentication_type}) le {data.generated_at}.
            Empreinte des documents :{" "}
            <span className="break-all font-mono text-xs" title={data.documents_sha256}>
              {data.documents_sha256.slice(0, 12)}…
            </span>
          </p>
          {data.warnings.map((warning) => (
            <p key={warning.code} className="rounded-lg bg-[#f6ecd4] px-3 py-2 font-semibold text-[#674b24]">
              {warning.message}
            </p>
          ))}
          {data.controls.filter((control) => control.count > 0).length > 0 ? (
            <ul className="space-y-1.5">
              {data.controls.filter((control) => control.count > 0).map((control, index) => {
                const target = (control as { target_screen?: string | null }).target_screen
                const message = (control as { message?: string }).message
                return (
                  <li key={`${control.code}-${index}`} className="rounded-lg bg-[#f6ecd4] px-3 py-2">
                    <strong>{control.code}</strong> — {control.count} concerné{control.count > 1 ? "s" : ""}
                    {message ? ` : ${message}` : ""}
                    {target ? <> <Link to={target} className="font-semibold underline underline-offset-2">Ouvrir</Link></> : null}
                  </li>
                )
              })}
            </ul>
          ) : null}
          <div className="overflow-x-auto">
            <table className="w-full min-w-[320px] border-collapse text-[13px] sm:text-sm">
              <thead>
                <tr className="border-b-2 border-[var(--review-rule)] text-left text-[11px] font-bold uppercase tracking-wide text-[var(--review-dim)]">
                  <th className="py-2 pr-3">Document</th>
                  <th className="hidden py-2 pr-3 sm:table-cell">Fichier</th>
                  <th className="py-2 pr-3 text-right">Taille</th>
                  <th className="py-2">Empreinte SHA-256</th>
                </tr>
              </thead>
              <tbody>
                {data.documents.map((document) => (
                  <tr key={document.filename} className="border-b border-[var(--review-rule)]">
                    <td className="py-2 pr-3 font-semibold">{document.label}</td>
                    <td className="hidden break-all py-2 pr-3 font-mono text-xs sm:table-cell">{document.filename}</td>
                    <td className="whitespace-nowrap py-2 pr-3 text-right tabular-nums">{document.byte_size} o</td>
                    <td className="py-2">
                      <button
                        type="button"
                        title={document.sha256}
                        className="font-mono text-xs underline-offset-2 hover:underline"
                        onClick={() => void navigator.clipboard?.writeText(document.sha256)}
                      >
                        {document.sha256.slice(0, 12)}…
                      </button>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
          <Button
            type="button"
            disabled={downloading}
            onClick={() => {
              setDownloading(true)
              setError(null)
              void downloadFiscalYearPackage(
                tenantId,
                year.id,
                `liasse-${data.period.from}-${data.period.to}.zip`,
              )
                .catch((downloadError: unknown) => setError(errorMessage(downloadError)))
                .finally(() => setDownloading(false))
            }}
          >
            {downloading ? "Téléchargement…" : "Télécharger la liasse (.zip)"}
          </Button>
        </div>
      ) : null}
    </section>
  )
}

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
              <AnnualClosingBlock
                key={selected.id}
                tenantId={tenantId}
                year={selected}
                canHitl={canHitl}
                onChanged={invalidate}
              />
              <LiasseBlock key={`liasse-${selected.id}`} tenantId={tenantId} year={selected} />
            </div>
          ) : null}
        </div>
      )}
    </div>
  )
}
