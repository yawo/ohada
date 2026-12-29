// Écran « Caisse » (#210) : caisses et soldes théoriques,
// création et réglages d'une caisse, cahier importé en CSV
// (aperçu serveur ligne à ligne, puis import), rapprochement
// des lignes du cahier (suggestions, match, ignore existants),
// arrêtés de caisse avec justificatifs et régularisation
// d'écart en deux gestes (brouillon, puis comptabilisation).
// Le serveur décide (solde, écart, refus 409 nommés) ; l'écran
// affiche et ne relance jamais une action refusée. Une réponse
// tardive ne vole ni la sélection ni la saisie faite depuis
// (génération de navigation + jeton d'aperçu) ; le verrou par
// action bloque tout double envoi, même après changement de
// caisse ou de ligne pendant l'action.

import { useMemo, useRef, useState } from "react"
import { useQuery, useQueryClient } from "@tanstack/react-query"
import { Button } from "@/components/ui/button.tsx"
import { DateField } from "@/components/DateField.tsx"
import { isApiError } from "@/api/client.ts"
import { useTenant } from "@/api/tenant.ts"
import { cn } from "@/lib/utils.ts"
import { formatXof } from "@/lib/money.ts"
import {
  STATUS_LABELS,
  groupLines,
  signedXof,
  valueDateLabel,
  type StatementLine,
} from "../reconciliation/presentation.ts"
import { ruleLabel, scoreToPercent } from "../reconciliation/rules.ts"
import {
  createCashCount,
  createCashRegister,
  createCashVarianceDraft,
  downloadCashCountsCsv,
  ignoreCashLine,
  importCashBook,
  isZeroXof,
  loadCashBookLines,
  loadCashCounts,
  loadCashRegisters,
  loadLineSuggestions,
  matchCashLine,
  parseDocumentIds,
  patchCashRegister,
  postCashVariance,
  previewCashBook,
  todayIso,
  varianceStatusLabel,
  warningLabel,
  type CashBookPreview,
  type CashCount,
  type CashRegister,
} from "./cash.ts"

function errorMessage(error: unknown): string {
  if (isApiError(error)) return error.message
  if (error instanceof Error) return error.message
  return "Erreur inattendue"
}

const inputClass =
  "mt-1 w-full min-w-0 rounded-lg border border-[var(--review-rule)] px-3 py-2 font-normal"
const sectionClass = "min-w-0 rounded-lg bg-white p-4 shadow-sm"
const sectionTitleClass =
  "text-sm font-bold uppercase tracking-wide text-[var(--review-dim)]"

function Amount({ value }: { value: string }) {
  return (
    <span className="whitespace-nowrap tabular-nums">{formatXof(value)}</span>
  )
}

function SignedAmount({ value }: { value: string }) {
  let text: string
  try {
    text = signedXof(value)
  } catch {
    text = `${value} XOF`
  }
  return <span className="whitespace-nowrap tabular-nums">{text}</span>
}

type RunOptions<T> = {
  /** Message affiché en cas de succès (si encore sur le même écran). */
  notice?: string
  /** Effet visuel de succès, seulement si rien n'a changé depuis. */
  onSuccess?: (result: T) => void
  /** Suggestion à ne jamais réactiver après un refus 409. */
  refuseSuggestionId?: string
}

export default function CashPage() {
  const tenant = useTenant()
  if (tenant.tenantId === null) {
    return (
      <div className="space-y-3">
        <h1 className="font-serif text-3xl tracking-tight text-[var(--review-ink)]">
          Caisse
        </h1>
        <p role="status" className="text-sm text-[var(--review-dim)]">
          {tenant.isLoading
            ? "Vérification de la connexion…"
            : (tenant.error?.message ??
              "Connectez l'API pour afficher les caisses.")}
        </p>
      </div>
    )
  }
  return (
    <Cash
      key={tenant.tenantId}
      tenantId={tenant.tenantId}
      canWrite={
        tenant.scopes.includes("hitl") || tenant.scopes.includes("admin")
      }
    />
  )
}

function Cash({
  tenantId,
  canWrite,
}: {
  tenantId: string
  canWrite: boolean
}) {
  const queryClient = useQueryClient()
  const [selectedId, setSelectedId] = useState<string | null>(null)
  const [selectedLineId, setSelectedLineId] = useState<string | null>(null)
  const [notice, setNotice] = useState<string | null>(null)
  const [actionError, setActionError] = useState<string | null>(null)
  const [refusedSuggestionIds, setRefusedSuggestionIds] =
    useState<ReadonlySet<string>>(new Set())

  // Verrou par action, porté par l'écran : survit aux changements
  // de caisse/ligne pendant l'action, bloque le double envoi.
  const pendingRef = useRef<ReadonlySet<string>>(new Set())
  const [pendingKeys, setPendingKeys] = useState<ReadonlySet<string>>(
    new Set(),
  )
  const isPending = (key: string) => pendingKeys.has(key)

  // Génération de navigation : incrémentée à chaque sélection.
  // Les effets visuels d'une réponse tardive (bannière, sélection,
  // vidage de formulaire) ne s'appliquent que si elle est
  // inchangée ; invalidation et refus 409 ont toujours lieu.
  const generationRef = useRef(0)
  const navigate = () => {
    generationRef.current += 1
    setNotice(null)
    setActionError(null)
  }

  const invalidate = () => {
    for (const prefix of [
      "cash-registers",
      "cash-book-lines",
      "cash-counts",
      "cash-suggestions",
    ]) {
      void queryClient.invalidateQueries({ queryKey: [prefix, tenantId] })
    }
  }

  async function run<T>(
    key: string,
    action: () => Promise<T>,
    options: RunOptions<T> = {},
  ): Promise<T | null> {
    if (pendingRef.current.has(key)) return null
    pendingRef.current = new Set(pendingRef.current).add(key)
    setPendingKeys(pendingRef.current)
    const startedAt = generationRef.current
    const stillCurrent = () => generationRef.current === startedAt
    try {
      const result = await action()
      invalidate()
      if (stillCurrent()) {
        setActionError(null)
        if (options.notice) setNotice(options.notice)
        options.onSuccess?.(result)
      }
      return result
    } catch (error) {
      if (isApiError(error) && error.status === 409) {
        if (options.refuseSuggestionId) {
          const refused = options.refuseSuggestionId
          setRefusedSuggestionIds((current) => new Set(current).add(refused))
        }
        invalidate()
        if (stillCurrent()) {
          setNotice(null)
          setActionError(
            `Conflit (409) : le serveur a refusé cette action (${error.message}). Les données ont été actualisées ; aucune action n'a été relancée.`,
          )
        }
      } else if (stillCurrent()) {
        setNotice(null)
        setActionError(errorMessage(error))
      }
      return null
    } finally {
      const next = new Set(pendingRef.current)
      next.delete(key)
      pendingRef.current = next
      setPendingKeys(next)
    }
  }

  const registers = useQuery({
    queryKey: ["cash-registers", tenantId],
    retry: false,
    queryFn: ({ signal }) => loadCashRegisters(tenantId, signal),
  })
  const registerList = useMemo(
    () => registers.data?.cash_registers ?? [],
    [registers.data],
  )
  const selected =
    registerList.find((register) => register.id === selectedId) ??
    registerList[0] ??
    null

  const lines = useQuery({
    queryKey: ["cash-book-lines", tenantId, selected?.id],
    enabled: selected !== null,
    retry: false,
    queryFn: ({ signal }) =>
      loadCashBookLines(tenantId, selected?.id ?? "", signal),
  })
  const counts = useQuery({
    queryKey: ["cash-counts", tenantId, selected?.id],
    enabled: selected !== null,
    retry: false,
    queryFn: ({ signal }) =>
      loadCashCounts(tenantId, selected?.id ?? "", signal),
  })

  const lineGroups = useMemo(
    () => groupLines(lines.data?.lines ?? []),
    [lines.data],
  )
  const activeLine =
    lines.data?.lines.find((line) => line.id === selectedLineId) ?? null
  const lineOpen =
    activeLine !== null &&
    (activeLine.match_status === "UNMATCHED" ||
      activeLine.match_status === "SUGGESTED")
  const suggestions = useQuery({
    queryKey: ["cash-suggestions", tenantId, activeLine?.id],
    enabled: lineOpen,
    retry: false,
    queryFn: ({ signal }) =>
      loadLineSuggestions(tenantId, activeLine?.id ?? "", signal),
  })

  const totalTheoretical = useMemo(() => {
    try {
      return registerList
        .reduce((sum, register) => sum + BigInt(register.theoretical_balance_xof), 0n)
        .toString()
    } catch {
      return null
    }
  }, [registerList])

  // --- Création de caisse ---------------------------------------
  const [newLabel, setNewLabel] = useState("")
  const [newLedger, setNewLedger] = useState("")
  const [newJournal, setNewJournal] = useState("")
  const [newShortage, setNewShortage] = useState("")
  const [newOverage, setNewOverage] = useState("")
  const canCreate =
    newLabel.trim() !== "" && newLedger.trim() !== "" && newJournal.trim() !== ""

  // --- Cahier CSV -----------------------------------------------
  const [csv, setCsv] = useState("")
  const csvRef = useRef("")
  const [previewState, setPreviewState] = useState<{
    registerId: string
    csv: string
    preview: CashBookPreview
  } | null>(null)
  // Jeton d'aperçu : toute modification du CSV ou de caisse
  // invalide l'aperçu en vol comme l'aperçu affiché.
  const previewTokenRef = useRef(0)
  const updateCsv = (value: string) => {
    previewTokenRef.current += 1
    csvRef.current = value
    setCsv(value)
    setPreviewState(null)
  }
  const previewCurrent =
    selected !== null &&
    previewState !== null &&
    previewState.registerId === selected.id &&
    previewState.csv === csv
      ? previewState.preview
      : null

  // --- Arrêté -----------------------------------------------------
  const [countDate, setCountDate] = useState(todayIso())
  const [countDateInvalid, setCountDateInvalid] = useState(false)
  const [counted, setCounted] = useState("")
  const [countNote, setCountNote] = useState("")
  const [countDocuments, setCountDocuments] = useState("")
  const [acknowledgeUnmatched, setAcknowledgeUnmatched] = useState(false)
  const canCount =
    countDate !== "" &&
    !countDateInvalid &&
    /^\d+$/.test(counted.trim())

  const selectRegister = (registerId: string) => {
    if (registerId === selected?.id) return
    navigate()
    previewTokenRef.current += 1
    setSelectedId(registerId)
    setSelectedLineId(null)
    setPreviewState(null)
    setAcknowledgeUnmatched(false)
  }

  const renderLineRow = (line: StatementLine) => (
    <li key={line.id}>
      <button
        type="button"
        aria-pressed={line.id === activeLine?.id}
        onClick={() => {
          navigate()
          setSelectedLineId(line.id)
        }}
        className={cn(
          "grid w-full min-w-0 grid-cols-[minmax(0,1fr)_auto] items-center gap-x-3 gap-y-0.5 px-3 py-2.5 text-left hover:bg-[#f8faf8] focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-[#a77823]",
          line.id === activeLine?.id && "bg-[#edf4ef]",
        )}
      >
        <span className="min-w-0">
          <span className="block text-[11px] text-[var(--review-dim)]">
            {valueDateLabel(line.value_date)}
            {line.bank_ref ? ` · Réf. ${line.bank_ref}` : ""}
          </span>
          <span className="block break-words text-[13px] font-bold leading-snug">
            {line.label}
          </span>
          <span className="block text-[11px] font-semibold text-[var(--review-dim)]">
            {STATUS_LABELS[line.match_status]}
          </span>
        </span>
        <span className="text-[13px] font-bold">
          <SignedAmount value={line.amount_xof} />
        </span>
      </button>
    </li>
  )

  return (
    <div className="min-w-0 space-y-6">
      <div>
        <h1 className="font-serif text-3xl tracking-tight text-[var(--review-ink)]">
          Caisse
        </h1>
        <p className="mt-1 max-w-3xl text-sm text-[var(--review-dim)]">
          Caisses déclarées, cahier importé en CSV, rapprochement des
          lignes et arrêtés avec écart. Rien n'est comptabilisé sans
          votre geste : aperçu du cahier, puis import ; brouillon de
          régularisation, puis comptabilisation.
        </p>
        {!canWrite ? (
          <p className="mt-2 text-sm text-[var(--review-dim)]">
            Lecture seule : les actions demandent le scope hitl.
          </p>
        ) : null}
      </div>

      {notice ? (
        <p
          role="status"
          className="rounded-lg bg-[#e6f1e9] px-4 py-3 text-sm font-semibold text-[var(--review-green-ink)]"
        >
          {notice}
        </p>
      ) : null}
      {actionError ? (
        <p
          role="alert"
          className="rounded-lg bg-[#f7e3e0] px-4 py-3 text-sm font-semibold text-[#8c2b1d]"
        >
          {actionError}
        </p>
      ) : null}

      <section aria-label="Caisses" className={sectionClass}>
        <div className="flex flex-wrap items-baseline gap-x-4 gap-y-1">
          <h2 className={sectionTitleClass}>Caisses</h2>
          {totalTheoretical !== null && registerList.length > 0 ? (
            <p className="text-sm text-[var(--review-dim)]">
              Solde théorique total (toutes caisses) :{" "}
              <strong className="text-[var(--review-ink)]">
                <Amount value={totalTheoretical} />
              </strong>
            </p>
          ) : null}
        </div>
        {registers.isPending ? (
          <p role="status" className="mt-4 text-sm">
            Chargement des caisses…
          </p>
        ) : registers.isError ? (
          <div role="alert" className="mt-4 space-y-2 text-sm text-[#8c2b1d]">
            <p>{errorMessage(registers.error)}</p>
            <Button
              type="button"
              size="sm"
              variant="outline"
              onClick={() => void registers.refetch()}
            >
              Réessayer
            </Button>
          </div>
        ) : registerList.length === 0 ? (
          <p className="mt-4 text-sm text-[var(--review-dim)]">
            Aucune caisse déclarée pour ce dossier.
          </p>
        ) : (
          <ul className="mt-4 grid min-w-0 gap-3 sm:grid-cols-2 lg:grid-cols-3">
            {registerList.map((register) => (
              <li
                key={register.id}
                className={cn(
                  "min-w-0 rounded-lg border border-[var(--review-rule)] p-3",
                  register.id === selected?.id && "bg-[#edf4ef]",
                )}
              >
                <button
                  type="button"
                  aria-pressed={register.id === selected?.id}
                  onClick={() => selectRegister(register.id)}
                  className="w-full min-w-0 text-left focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#a77823]"
                >
                  <span className="block break-words font-bold">
                    {register.label}
                  </span>
                  <span className="mt-0.5 block text-xs text-[var(--review-dim)]">
                    Compte {register.ledger_account_code} · Journal{" "}
                    {register.journal_code} ·{" "}
                    {register.is_active ? "Active" : "Inactive"}
                  </span>
                  <span className="mt-2 block text-xs text-[var(--review-dim)]">
                    Solde théorique
                  </span>
                  <span className="block text-lg font-bold">
                    <Amount value={register.theoretical_balance_xof} />
                  </span>
                </button>
                <div className="mt-2 flex flex-wrap gap-x-4 gap-y-1 text-xs">
                  <a
                    href="#cahier-caisse"
                    className="font-semibold text-[#1d5c43] underline underline-offset-2"
                    onClick={() => selectRegister(register.id)}
                  >
                    {register.unmatched_line_count} ligne
                    {register.unmatched_line_count > 1 ? "s" : ""} non
                    rapprochée{register.unmatched_line_count > 1 ? "s" : ""}
                  </a>
                  {register.last_count ? (
                    <a
                      href="#arretes-caisse"
                      className="font-semibold text-[#1d5c43] underline underline-offset-2"
                      onClick={() => selectRegister(register.id)}
                    >
                      Dernier arrêté {valueDateLabel(register.last_count.count_date)}
                      {" · écart "}
                      <SignedAmount value={register.last_count.variance_xof} />
                    </a>
                  ) : (
                    <span className="text-[var(--review-dim)]">
                      Aucun arrêté
                    </span>
                  )}
                </div>
              </li>
            ))}
          </ul>
        )}
      </section>

      {canWrite ? (
        <section aria-label="Nouvelle caisse" className={sectionClass}>
          <h2 className={sectionTitleClass}>Nouvelle caisse</h2>
          <form
            className="mt-3 grid min-w-0 gap-3 sm:grid-cols-2 lg:grid-cols-3"
            onSubmit={(event) => {
              event.preventDefault()
              if (!canCreate) return
              void run(
                "create-register",
                () =>
                  createCashRegister(tenantId, {
                    label: newLabel,
                    ledgerAccountCode: newLedger,
                    journalCode: newJournal,
                    cashShortageAccountCode: newShortage,
                    cashOverageAccountCode: newOverage,
                  }),
                {
                  notice: "Caisse créée.",
                  onSuccess: (result) => {
                    setNewLabel("")
                    setNewLedger("")
                    setNewJournal("")
                    setNewShortage("")
                    setNewOverage("")
                    setSelectedId(result.cash_register.id)
                    setSelectedLineId(null)
                    setPreviewState(null)
                  },
                },
              )
            }}
          >
            <label className="block min-w-0 text-sm font-semibold">
              Libellé de la caisse
              <input
                className={inputClass}
                value={newLabel}
                onChange={(event) => setNewLabel(event.target.value)}
                required
              />
            </label>
            <label className="block min-w-0 text-sm font-semibold">
              Compte de caisse
              <input
                className={inputClass}
                value={newLedger}
                placeholder="Ex. 571"
                onChange={(event) => setNewLedger(event.target.value)}
                required
              />
            </label>
            <label className="block min-w-0 text-sm font-semibold">
              Journal
              <input
                className={inputClass}
                value={newJournal}
                placeholder="Ex. CA"
                onChange={(event) => setNewJournal(event.target.value)}
                required
              />
            </label>
            <label className="block min-w-0 text-sm font-semibold">
              Compte de manquant (facultatif)
              <input
                className={inputClass}
                value={newShortage}
                onChange={(event) => setNewShortage(event.target.value)}
              />
            </label>
            <label className="block min-w-0 text-sm font-semibold">
              Compte d'excédent (facultatif)
              <input
                className={inputClass}
                value={newOverage}
                onChange={(event) => setNewOverage(event.target.value)}
              />
            </label>
            <div className="flex items-end">
              <Button
                type="submit"
                disabled={!canCreate || isPending("create-register")}
              >
                Créer la caisse
              </Button>
            </div>
          </form>
        </section>
      ) : null}

      {selected ? (
        <>
          {canWrite ? (
            <RegisterSettings
              key={[
                selected.id,
                selected.label,
                selected.ledger_account_code,
                selected.cash_shortage_account_code ?? "",
                selected.cash_overage_account_code ?? "",
                String(selected.is_active),
              ].join(":")}
              register={selected}
              pending={isPending(`patch:${selected.id}`)}
              onPatch={(patch, noticeText) =>
                void run(
                  `patch:${selected.id}`,
                  () => patchCashRegister(tenantId, selected.id, patch),
                  { notice: noticeText },
                )
              }
            />
          ) : null}

          <section
            id="cahier-caisse"
            aria-label="Cahier de caisse"
            className={sectionClass}
          >
            <h2 className={sectionTitleClass}>
              Cahier — {selected.label}
            </h2>

            {canWrite ? (
              <div className="mt-3 min-w-0 space-y-3">
                <label className="block min-w-0 text-sm font-semibold">
                  Cahier CSV (coller le contenu)
                  <textarea
                    className={cn(inputClass, "min-h-28 font-mono text-xs")}
                    value={csv}
                    onChange={(event) => updateCsv(event.target.value)}
                    placeholder="Une ligne par mouvement du cahier"
                  />
                </label>
                <label className="block min-w-0 text-sm font-semibold">
                  Fichier CSV du cahier
                  <input
                    type="file"
                    accept=".csv,text/csv,text/plain"
                    className={inputClass}
                    onChange={(event) => {
                      const file = event.target.files?.[0]
                      if (!file) return
                      void file
                        .text()
                        .then((text) => updateCsv(text))
                        .catch(() =>
                          setActionError("Fichier illisible."),
                        )
                    }}
                  />
                </label>
                <div className="flex flex-wrap gap-2">
                  <Button
                    type="button"
                    variant="outline"
                    disabled={
                      csv.trim() === "" ||
                      isPending(`preview:${selected.id}`)
                    }
                    onClick={() => {
                      const registerId = selected.id
                      const csvSnapshot = csv
                      const token = previewTokenRef.current
                      void run(`preview:${registerId}`, () =>
                        previewCashBook(tenantId, registerId, csvSnapshot),
                      ).then((preview) => {
                        // Aperçu tardif : CSV ou caisse changé
                        // depuis, il ne s'affiche pas.
                        if (
                          preview &&
                          previewTokenRef.current === token &&
                          csvRef.current === csvSnapshot
                        ) {
                          setPreviewState({
                            registerId,
                            csv: csvSnapshot,
                            preview,
                          })
                        }
                      })
                    }}
                  >
                    Aperçu du cahier
                  </Button>
                  <Button
                    type="button"
                    disabled={
                      previewCurrent === null ||
                      !previewCurrent.valid ||
                      isPending(`import:${selected.id}`)
                    }
                    onClick={() => {
                      const registerId = selected.id
                      const csvSnapshot = csv
                      void run(
                        `import:${registerId}`,
                        () => importCashBook(tenantId, registerId, csvSnapshot),
                        {
                          onSuccess: (result) => {
                            if (csvRef.current === csvSnapshot) {
                              updateCsv("")
                            }
                            setNotice(
                              `Cahier importé : ${result.line_count} ligne${result.line_count > 1 ? "s" : ""}, total ${formatXof(result.total_xof)}, ${result.suggestions_generated} suggestion${result.suggestions_generated > 1 ? "s" : ""} de rapprochement. Document ${result.document_id}.`,
                            )
                          },
                        },
                      )
                    }}
                  >
                    Importer le cahier
                  </Button>
                </div>
                <p className="text-xs text-[var(--review-dim)]">
                  L'aperçu serveur valide chaque ligne sans rien écrire ;
                  l'import n'est possible que sur un aperçu valide et
                  inchangé.
                </p>
                {previewCurrent ? (
                  <div
                    aria-label="Aperçu du cahier"
                    className="min-w-0 rounded-lg border border-[var(--review-rule)] p-3"
                  >
                    <p className="text-sm font-semibold">
                      {previewCurrent.valid
                        ? "Aperçu valide"
                        : "Aperçu refusé"}{" "}
                      · {previewCurrent.line_count} ligne
                      {previewCurrent.line_count > 1 ? "s" : ""} · Total{" "}
                      <SignedAmount value={previewCurrent.total_xof} />
                    </p>
                    {previewCurrent.errors.length > 0 ? (
                      <ul className="mt-2 space-y-1 text-sm text-[#8c2b1d]">
                        {previewCurrent.errors.map((error, index) => (
                          <li key={`${error.line}-${index}`} className="break-words">
                            Ligne {error.line} · {error.code} : {error.message}
                          </li>
                        ))}
                      </ul>
                    ) : null}
                    {previewCurrent.lines.length > 0 ? (
                      <ul className="mt-2 divide-y divide-[var(--review-rule)]">
                        {previewCurrent.lines.map((line) => (
                          <li
                            key={line.line}
                            className="grid min-w-0 grid-cols-[minmax(0,1fr)_auto] gap-x-3 py-2 text-sm"
                          >
                            <span className="min-w-0">
                              <span className="block text-[11px] text-[var(--review-dim)]">
                                Ligne {line.line} ·{" "}
                                {valueDateLabel(line.value_date)}
                                {line.reference
                                  ? ` · Réf. ${line.reference}`
                                  : ""}
                                {line.duplicate_reference
                                  ? " · Référence déjà présente"
                                  : ""}
                              </span>
                              <span className="block break-words font-semibold">
                                {line.label}
                              </span>
                            </span>
                            <SignedAmount value={line.amount_xof} />
                          </li>
                        ))}
                      </ul>
                    ) : null}
                  </div>
                ) : null}
              </div>
            ) : null}

            <h3 className="mt-5 text-sm font-bold">
              Lignes du cahier ({lines.data?.lines.length ?? 0})
            </h3>
            {lines.isPending ? (
              <p role="status" className="mt-2 text-sm">
                Chargement du cahier…
              </p>
            ) : lines.isError ? (
              <div role="alert" className="mt-2 space-y-2 text-sm text-[#8c2b1d]">
                <p>{errorMessage(lines.error)}</p>
                <Button
                  type="button"
                  size="sm"
                  variant="outline"
                  onClick={() => void lines.refetch()}
                >
                  Réessayer
                </Button>
              </div>
            ) : (lines.data?.lines.length ?? 0) === 0 ? (
              <p className="mt-2 text-sm text-[var(--review-dim)]">
                Aucune ligne de cahier pour cette caisse.
              </p>
            ) : (
              <div className="mt-2 min-w-0">
                {lineGroups.pending.length > 0 ? (
                  <>
                    <p className="text-xs font-bold text-[var(--review-dim)]">
                      À traiter ({lineGroups.pending.length})
                    </p>
                    <ul className="divide-y divide-[var(--review-rule)]">
                      {lineGroups.pending.map(renderLineRow)}
                    </ul>
                  </>
                ) : null}
                {lineGroups.processed.length > 0 ? (
                  <>
                    <p className="mt-3 text-xs font-bold text-[var(--review-dim)]">
                      Traitées ({lineGroups.processed.length})
                    </p>
                    <ul className="divide-y divide-[var(--review-rule)]">
                      {lineGroups.processed.map(renderLineRow)}
                    </ul>
                  </>
                ) : null}
              </div>
            )}

            {activeLine ? (
              <div
                aria-label="Détail de la ligne sélectionnée"
                className="mt-4 min-w-0 rounded-lg border border-[var(--review-rule)] p-3"
              >
                <div className="flex flex-wrap items-baseline justify-between gap-x-3 gap-y-1">
                  <h3 className="min-w-0 break-words font-serif text-xl">
                    {activeLine.label}
                  </h3>
                  <span className="font-bold">
                    <SignedAmount value={activeLine.amount_xof} />
                  </span>
                </div>
                <p className="mt-1 text-xs text-[var(--review-dim)]">
                  {valueDateLabel(activeLine.value_date)}
                  {activeLine.bank_ref
                    ? ` · Réf. ${activeLine.bank_ref}`
                    : ""}{" "}
                  · {STATUS_LABELS[activeLine.match_status]}
                </p>
                {lineOpen ? (
                  <>
                    {suggestions.isPending ? (
                      <p role="status" className="mt-3 text-sm">
                        Chargement des suggestions…
                      </p>
                    ) : suggestions.isError ? (
                      <div
                        role="alert"
                        className="mt-3 space-y-2 text-sm text-[#8c2b1d]"
                      >
                        <p>{errorMessage(suggestions.error)}</p>
                        <Button
                          type="button"
                          size="sm"
                          variant="outline"
                          onClick={() => void suggestions.refetch()}
                        >
                          Réessayer
                        </Button>
                      </div>
                    ) : (suggestions.data?.suggestions.length ?? 0) === 0 ? (
                      <p className="mt-3 text-sm text-[var(--review-dim)]">
                        Aucune écriture comptabilisée proposée pour cette
                        ligne.
                      </p>
                    ) : (
                      <ul className="mt-3 space-y-2">
                        {suggestions.data?.suggestions.map((suggestion) => {
                          const refused = refusedSuggestionIds.has(
                            suggestion.id,
                          )
                          return (
                            <li
                              key={suggestion.id}
                              className="min-w-0 rounded-lg border border-[var(--review-rule)] p-3"
                            >
                              <p className="break-words text-sm font-semibold">
                                {ruleLabel(suggestion.rule_applied)} · score
                                de règle {scoreToPercent(suggestion.score)}
                              </p>
                              <p className="mt-0.5 break-all text-xs text-[var(--review-dim)]">
                                Écriture {suggestion.candidate_entry_id}
                              </p>
                              {refused ? (
                                <p
                                  role="alert"
                                  className="mt-1 text-xs font-semibold text-[#8c2b1d]"
                                >
                                  Le serveur vient de refuser cette
                                  suggestion : sa confirmation reste
                                  désactivée.
                                </p>
                              ) : null}
                              {canWrite ? (
                                <Button
                                  type="button"
                                  size="sm"
                                  className="mt-2"
                                  disabled={
                                    refused ||
                                    isPending(`line:${activeLine.id}`)
                                  }
                                  onClick={() =>
                                    void run(
                                      `line:${activeLine.id}`,
                                      () =>
                                        matchCashLine(
                                          tenantId,
                                          activeLine.id,
                                          suggestion.id,
                                        ),
                                      {
                                        notice: "Ligne rapprochée.",
                                        refuseSuggestionId: suggestion.id,
                                      },
                                    )
                                  }
                                >
                                  Rapprocher
                                </Button>
                              ) : null}
                            </li>
                          )
                        })}
                      </ul>
                    )}
                    {canWrite ? (
                      <Button
                        type="button"
                        size="sm"
                        variant="outline"
                        className="mt-3"
                        disabled={isPending(`line:${activeLine.id}`)}
                        onClick={() =>
                          void run(
                            `line:${activeLine.id}`,
                            () => ignoreCashLine(tenantId, activeLine.id),
                            { notice: "Ligne ignorée." },
                          )
                        }
                      >
                        Ignorer cette ligne
                      </Button>
                    ) : null}
                  </>
                ) : activeLine.match_status === "MATCHED" ? (
                  <p className="mt-3 break-all text-sm text-[var(--review-dim)]">
                    Écriture liée {activeLine.matched_entry_id ?? "—"}.
                  </p>
                ) : (
                  <p className="mt-3 text-sm text-[var(--review-dim)]">
                    Cette ligne a été ignorée ; aucune écriture ne lui est
                    associée.
                  </p>
                )}
              </div>
            ) : (
              <p className="mt-4 text-sm text-[var(--review-dim)]">
                Choisissez une ligne du cahier pour voir les écritures
                proposées.
              </p>
            )}
          </section>

          <section
            id="arretes-caisse"
            aria-label="Arrêtés de caisse"
            className={sectionClass}
          >
            <div className="flex flex-wrap items-center gap-3">
              <h2 className={sectionTitleClass}>
                Arrêtés — {selected.label}
              </h2>
              <Button
                type="button"
                size="sm"
                variant="outline"
                className="ml-auto"
                disabled={isPending(`counts-csv:${selected.id}`)}
                onClick={() =>
                  void run(`counts-csv:${selected.id}`, () =>
                    downloadCashCountsCsv(tenantId, selected.id),
                  )
                }
              >
                Exporter les arrêtés en CSV
              </Button>
            </div>
            <p className="mt-2 text-sm text-[var(--review-dim)]">
              Solde théorique actuel :{" "}
              <strong className="text-[var(--review-ink)]">
                <Amount value={selected.theoretical_balance_xof} />
              </strong>{" "}
              · {selected.unmatched_line_count} ligne
              {selected.unmatched_line_count > 1 ? "s" : ""} non
              rapprochée{selected.unmatched_line_count > 1 ? "s" : ""}
            </p>

            {canWrite ? (
              <form
                className="mt-4 grid min-w-0 gap-3 sm:grid-cols-2"
                onSubmit={(event) => {
                  event.preventDefault()
                  if (!canCount) return
                  const registerId = selected.id
                  void run(
                    `count:${registerId}`,
                    () =>
                      createCashCount(tenantId, registerId, {
                        countDate,
                        countedXof: counted,
                        note: countNote,
                        documentIds: parseDocumentIds(countDocuments),
                        acknowledgeUnmatched,
                      }),
                    {
                      notice: "Arrêté de caisse enregistré.",
                      onSuccess: () => {
                        setCounted("")
                        setCountNote("")
                        setCountDocuments("")
                        setAcknowledgeUnmatched(false)
                      },
                    },
                  )
                }}
              >
                <DateField
                  label="Date d'arrêté"
                  value={countDate}
                  required
                  onChange={setCountDate}
                  onInvalidChange={setCountDateInvalid}
                  inputClassName={inputClass}
                />
                <label className="block min-w-0 text-sm font-semibold">
                  Espèces comptées (XOF)
                  <input
                    className={inputClass}
                    inputMode="numeric"
                    value={counted}
                    onChange={(event) => setCounted(event.target.value)}
                    required
                  />
                </label>
                <label className="block min-w-0 text-sm font-semibold">
                  Note (facultative)
                  <input
                    className={inputClass}
                    value={countNote}
                    onChange={(event) => setCountNote(event.target.value)}
                  />
                </label>
                <label className="block min-w-0 text-sm font-semibold">
                  Justificatifs (identifiants de documents, un par ligne)
                  <textarea
                    className={cn(inputClass, "min-h-16 font-mono text-xs")}
                    value={countDocuments}
                    onChange={(event) =>
                      setCountDocuments(event.target.value)
                    }
                  />
                </label>
                {selected.unmatched_line_count > 0 ? (
                  <label className="flex min-w-0 items-start gap-2 text-sm font-semibold sm:col-span-2">
                    <input
                      type="checkbox"
                      className="mt-1 size-4 shrink-0"
                      checked={acknowledgeUnmatched}
                      onChange={(event) =>
                        setAcknowledgeUnmatched(event.target.checked)
                      }
                    />
                    <span className="min-w-0 break-words">
                      J'arrête la caisse malgré{" "}
                      {selected.unmatched_line_count} ligne
                      {selected.unmatched_line_count > 1 ? "s" : ""} non
                      rapprochée
                      {selected.unmatched_line_count > 1 ? "s" : ""}
                    </span>
                  </label>
                ) : null}
                <div className="sm:col-span-2">
                  <Button
                    type="submit"
                    disabled={
                      !canCount || isPending(`count:${selected.id}`)
                    }
                  >
                    Enregistrer l'arrêté
                  </Button>
                </div>
              </form>
            ) : null}

            {counts.isPending ? (
              <p role="status" className="mt-4 text-sm">
                Chargement des arrêtés…
              </p>
            ) : counts.isError ? (
              <div role="alert" className="mt-4 space-y-2 text-sm text-[#8c2b1d]">
                <p>{errorMessage(counts.error)}</p>
                <Button
                  type="button"
                  size="sm"
                  variant="outline"
                  onClick={() => void counts.refetch()}
                >
                  Réessayer
                </Button>
              </div>
            ) : (counts.data?.counts.length ?? 0) === 0 ? (
              <p className="mt-4 text-sm text-[var(--review-dim)]">
                Aucun arrêté pour cette caisse.
              </p>
            ) : (
              <ul className="mt-4 space-y-3">
                {counts.data?.counts.map((count) => (
                  <CountCard
                    key={count.id}
                    count={count}
                    canWrite={canWrite}
                    pending={isPending(`variance:${count.id}`)}
                    onDraft={() =>
                      void run(
                        `variance:${count.id}`,
                        () =>
                          createCashVarianceDraft(
                            tenantId,
                            selected.id,
                            count.id,
                          ),
                        {
                          notice:
                            "Brouillon de régularisation créé ; rien n'est encore comptabilisé.",
                        },
                      )
                    }
                    onPost={() =>
                      void run(
                        `variance:${count.id}`,
                        () =>
                          postCashVariance(tenantId, selected.id, count.id),
                        { notice: "Régularisation comptabilisée." },
                      )
                    }
                  />
                ))}
              </ul>
            )}
          </section>
        </>
      ) : null}
    </div>
  )
}

function RegisterSettings({
  register,
  pending,
  onPatch,
}: {
  register: CashRegister
  pending: boolean
  onPatch: (
    patch: Parameters<typeof patchCashRegister>[2],
    notice: string,
  ) => void
}) {
  const [label, setLabel] = useState(register.label)
  const [ledger, setLedger] = useState(register.ledger_account_code)
  const [shortage, setShortage] = useState(
    register.cash_shortage_account_code ?? "",
  )
  const [overage, setOverage] = useState(
    register.cash_overage_account_code ?? "",
  )
  return (
    <section aria-label="Réglages de la caisse" className={sectionClass}>
      <h2 className={sectionTitleClass}>Réglages — {register.label}</h2>
      <form
        className="mt-3 grid min-w-0 gap-3 sm:grid-cols-2 lg:grid-cols-4"
        onSubmit={(event) => {
          event.preventDefault()
          onPatch(
            {
              label: label.trim(),
              ledger_account_code: ledger.trim(),
              cash_shortage_account_code:
                shortage.trim() === "" ? null : shortage.trim(),
              cash_overage_account_code:
                overage.trim() === "" ? null : overage.trim(),
            },
            "Réglages de la caisse enregistrés.",
          )
        }}
      >
        <label className="block min-w-0 text-sm font-semibold">
          Libellé
          <input
            className={inputClass}
            value={label}
            onChange={(event) => setLabel(event.target.value)}
            required
          />
        </label>
        <label className="block min-w-0 text-sm font-semibold">
          Compte de caisse
          <input
            className={inputClass}
            value={ledger}
            onChange={(event) => setLedger(event.target.value)}
            required
          />
        </label>
        <label className="block min-w-0 text-sm font-semibold">
          Compte de manquant
          <input
            className={inputClass}
            value={shortage}
            placeholder="Non renseigné"
            onChange={(event) => setShortage(event.target.value)}
          />
        </label>
        <label className="block min-w-0 text-sm font-semibold">
          Compte d'excédent
          <input
            className={inputClass}
            value={overage}
            placeholder="Non renseigné"
            onChange={(event) => setOverage(event.target.value)}
          />
        </label>
        <div className="flex flex-wrap gap-2 sm:col-span-2 lg:col-span-4">
          <Button
            type="submit"
            size="sm"
            disabled={pending || label.trim() === "" || ledger.trim() === ""}
          >
            Enregistrer les réglages
          </Button>
          <Button
            type="button"
            size="sm"
            variant="outline"
            disabled={pending}
            onClick={() =>
              onPatch(
                { is_active: !register.is_active },
                register.is_active
                  ? "Caisse désactivée."
                  : "Caisse réactivée.",
              )
            }
          >
            {register.is_active ? "Désactiver la caisse" : "Réactiver la caisse"}
          </Button>
        </div>
      </form>
    </section>
  )
}

function CountCard({
  count,
  canWrite,
  pending,
  onDraft,
  onPost,
}: {
  count: CashCount
  canWrite: boolean
  pending: boolean
  onDraft: () => void
  onPost: () => void
}) {
  const hasVariance = !isZeroXof(count.variance_xof)
  return (
    <li className="min-w-0 rounded-lg border border-[var(--review-rule)] p-3">
      <div className="flex flex-wrap items-baseline justify-between gap-x-3 gap-y-1">
        <h3 className="font-serif text-lg">
          Arrêté du {valueDateLabel(count.count_date)}
        </h3>
        <span className="text-xs font-bold text-[var(--review-dim)]">
          {varianceStatusLabel(count.variance_entry_status)}
        </span>
      </div>
      <dl className="mt-2 grid min-w-0 grid-cols-1 gap-2 text-sm min-[420px]:grid-cols-3">
        <div className="flex min-w-0 items-baseline justify-between gap-3 min-[420px]:block">
          <dt className="text-xs text-[var(--review-dim)]">Compté</dt>
          <dd className="font-bold">
            <Amount value={count.counted_xof} />
          </dd>
        </div>
        <div className="flex min-w-0 items-baseline justify-between gap-3 min-[420px]:block">
          <dt className="text-xs text-[var(--review-dim)]">Théorique</dt>
          <dd className="font-bold">
            <Amount value={count.theoretical_xof} />
          </dd>
        </div>
        <div className="flex min-w-0 items-baseline justify-between gap-3 min-[420px]:block">
          <dt className="text-xs text-[var(--review-dim)]">Écart</dt>
          <dd
            className={cn(
              "font-bold",
              hasVariance && "text-[#8c2b1d]",
            )}
          >
            <SignedAmount value={count.variance_xof} />
          </dd>
        </div>
      </dl>
      {count.note ? (
        <p className="mt-2 break-words text-sm">{count.note}</p>
      ) : null}
      {count.warnings.length > 0 ? (
        <ul className="mt-2 space-y-1 text-sm font-semibold text-[#674b24]">
          {count.warnings.map((warning, index) => (
            <li key={index} className="break-words">
              Avertissement : {warningLabel(warning)}
            </li>
          ))}
        </ul>
      ) : null}
      {count.document_ids.length > 0 ? (
        <p className="mt-2 break-all text-xs text-[var(--review-dim)]">
          Justificatifs : {count.document_ids.join(", ")}
        </p>
      ) : null}
      <p className="mt-2 break-all text-xs text-[var(--review-dim)]">
        Enregistré par {count.created_by}
        {count.variance_entry_id
          ? ` · Écriture de régularisation ${count.variance_entry_id}`
          : ""}
        {count.variance_posted_at
          ? ` · Comptabilisée le ${valueDateLabel(count.variance_posted_at.slice(0, 10))}`
          : ""}
      </p>
      {canWrite && hasVariance && !count.variance_entry_id ? (
        <Button
          type="button"
          size="sm"
          className="mt-3"
          disabled={pending}
          onClick={onDraft}
        >
          Créer le brouillon de régularisation
        </Button>
      ) : null}
      {canWrite && count.variance_entry_status === "DRAFT" ? (
        <Button
          type="button"
          size="sm"
          className="mt-3"
          disabled={pending}
          onClick={onPost}
        >
          Comptabiliser la régularisation
        </Button>
      ) : null}
      {!hasVariance ? (
        <p className="mt-2 text-sm text-[var(--review-dim)]">
          Écart nul : aucune régularisation à créer.
        </p>
      ) : null}
    </li>
  )
}
