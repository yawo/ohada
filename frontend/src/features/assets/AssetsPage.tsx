// Écran « Immobilisations » (#209) : registre déclaré (jamais
// déduit d'une pièce), fiche avec échéancier mois par mois,
// dotation du mois en trois gestes (aperçu sans écriture,
// brouillon OD, comptabilisation), cession déclarée avec VNC et
// résultat montrés avant le geste, contrôle registre / grand
// livre en avertissement cliquable. Le serveur décide ; l'écran
// affiche les refus nommés. Suivi des mutations dans le cache
// React Query (mutationKey + useMutationState) : quitter et
// revenir pendant une mutation ne réactive pas le bouton ni ne
// double l'envoi.

import { useMemo, useState } from "react"
import {
  useMutation,
  useMutationState,
  useQuery,
  useQueryClient,
} from "@tanstack/react-query"
import { Button } from "@/components/ui/button.tsx"
import { DateField } from "@/components/DateField.tsx"
import { isApiError } from "@/api/client.ts"
import { useTenant } from "@/api/tenant.ts"
import { cn } from "@/lib/utils.ts"
import { formatXof } from "@/lib/money.ts"
import { isoToFrenchDate } from "@/lib/dateField.ts"
import {
  assetStatusLabel,
  createAsset,
  createDepreciationDraft,
  createDisposal,
  currentPeriod,
  deleteAsset,
  disposalPreview,
  downloadAssetsCsv,
  excludedReasonLabel,
  loadAsset,
  loadAssetControls,
  loadAssets,
  loadDepreciationMonth,
  patchAssetLabel,
  postDepreciation,
  postDisposal,
  type Asset,
} from "./assets.ts"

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
  return <span className="whitespace-nowrap tabular-nums">{formatXof(value)}</span>
}

export default function AssetsPage() {
  const tenant = useTenant()
  const tenantId = tenant.tenantId ?? ""
  const queryClient = useQueryClient()
  const canHitl =
    tenant.scopes.includes("admin") || tenant.scopes.includes("hitl")

  const [actionError, setActionError] = useState<string | null>(null)
  const [statusFilter, setStatusFilter] = useState("")
  const [accountFilter, setAccountFilter] = useState("")
  const [serviceFrom, setServiceFrom] = useState("")
  const [serviceTo, setServiceTo] = useState("")
  const [selectedId, setSelectedId] = useState<string | null>(null)
  const [period, setPeriod] = useState(currentPeriod())

  // Formulaire de déclaration.
  const [label, setLabel] = useState("")
  const [category, setCategory] = useState("")
  const [assetAccount, setAssetAccount] = useState("")
  const [depreciationAccount, setDepreciationAccount] = useState("")
  const [serviceStart, setServiceStart] = useState("")
  const [gross, setGross] = useState("")
  const [residual, setResidual] = useState("")
  const [duration, setDuration] = useState("")
  const [documentId, setDocumentId] = useState("")

  // Fiche : libellé/catégorie et cession.
  const [editLabel, setEditLabel] = useState<string | null>(null)
  const [editCategory, setEditCategory] = useState<string | null>(null)
  const [disposalDate, setDisposalDate] = useState("")
  const [disposalPrice, setDisposalPrice] = useState("")
  const [settlementAccount, setSettlementAccount] = useState("")

  const filters = useMemo(
    () => ({
      status: statusFilter || undefined,
      assetAccountCode: accountFilter.trim() || undefined,
      serviceFrom: serviceFrom || undefined,
      serviceTo: serviceTo || undefined,
    }),
    [statusFilter, accountFilter, serviceFrom, serviceTo],
  )

  const register = useQuery({
    queryKey: ["assets", tenantId, filters],
    enabled: tenantId !== "",
    retry: false,
    queryFn: ({ signal }) => loadAssets(tenantId, filters, signal),
  })
  const controls = useQuery({
    queryKey: ["asset-controls", tenantId],
    enabled: tenantId !== "",
    retry: false,
    queryFn: ({ signal }) => loadAssetControls(tenantId, signal),
  })
  const detail = useQuery({
    queryKey: ["asset", tenantId, selectedId],
    enabled: tenantId !== "" && selectedId !== null,
    retry: false,
    queryFn: ({ signal }) => loadAsset(tenantId, selectedId ?? "", signal),
  })
  const month = useQuery({
    queryKey: ["depreciation-month", tenantId, period],
    enabled: tenantId !== "" && /^\d{4}-\d{2}$/.test(period),
    retry: false,
    queryFn: ({ signal }) => loadDepreciationMonth(tenantId, period, signal),
  })

  const invalidate = () => {
    void queryClient.invalidateQueries({ queryKey: ["assets", tenantId] })
    void queryClient.invalidateQueries({ queryKey: ["asset-controls", tenantId] })
    void queryClient.invalidateQueries({ queryKey: ["asset", tenantId] })
    void queryClient.invalidateQueries({
      queryKey: ["depreciation-month", tenantId],
    })
  }
  const pendingActions = useMutationState({
    filters: { mutationKey: ["assets-mutation", tenantId], status: "pending" },
    select: (mutation) => mutation.options.mutationKey?.[2] as string,
  })
  const isPending = (action: string) => pendingActions.includes(action)
  const mutationOptions = (action: string) => ({
    mutationKey: ["assets-mutation", tenantId, action],
    onSuccess: () => {
      setActionError(null)
      invalidate()
    },
    onError: (error: unknown) => setActionError(errorMessage(error)),
  })

  const create = useMutation({
    ...mutationOptions("create"),
    mutationFn: () =>
      createAsset(tenantId, {
        label,
        category,
        assetAccountCode: assetAccount,
        depreciationAccountCode: depreciationAccount,
        serviceStartDate: serviceStart,
        grossXof: gross,
        residualXof: residual,
        durationMonths: Number(duration),
        documentId,
      }),
    onSuccess: (result) => {
      setActionError(null)
      setSelectedId(result.asset.id)
      setLabel("")
      setCategory("")
      setGross("")
      setResidual("")
      setDuration("")
      setDocumentId("")
      invalidate()
    },
  })
  const patch = useMutation({
    ...mutationOptions("patch"),
    mutationFn: (asset: Asset) =>
      patchAssetLabel(
        tenantId,
        asset.id,
        editLabel ?? asset.label,
        editCategory ?? asset.category,
      ),
    onSuccess: () => {
      setActionError(null)
      setEditLabel(null)
      setEditCategory(null)
      invalidate()
    },
  })
  const remove = useMutation({
    ...mutationOptions("delete"),
    mutationFn: (assetId: string) => deleteAsset(tenantId, assetId),
    onSuccess: () => {
      setActionError(null)
      setSelectedId(null)
      invalidate()
    },
  })
  const generate = useMutation({
    ...mutationOptions("generate"),
    mutationFn: () => createDepreciationDraft(tenantId, period),
  })
  const postMonth = useMutation({
    ...mutationOptions("post-month"),
    mutationFn: () => postDepreciation(tenantId, period),
  })
  const dispose = useMutation({
    ...mutationOptions("disposal"),
    mutationFn: (assetId: string) =>
      createDisposal(
        tenantId,
        assetId,
        disposalDate,
        disposalPrice,
        settlementAccount,
      ),
  })
  const postDispose = useMutation({
    ...mutationOptions("disposal-post"),
    mutationFn: (assetId: string) => postDisposal(tenantId, assetId),
  })
  const exportCsv = useMutation({
    ...mutationOptions("csv"),
    mutationFn: () => downloadAssetsCsv(tenantId),
  })

  const assets = register.data?.assets ?? []
  const totals = register.data?.totals
  const selected = detail.data?.asset ?? null
  const preview =
    selected !== null && disposalDate !== ""
      ? disposalPreview(selected, disposalDate, disposalPrice)
      : null

  return (
    <div className="space-y-6">
      <div>
        <h1 className="font-serif text-3xl tracking-tight text-[var(--review-ink)]">
          Immobilisations
        </h1>
        <p className="mt-1 max-w-3xl text-sm text-[var(--review-dim)]">
          Registre déclaré par le cabinet, amortissement linéaire sur la
          durée déclarée, au prorata des jours en service. Rien n'est
          comptabilisé sans votre geste : aperçu du mois, brouillon, puis
          comptabilisation. Une facture d'achat ne crée jamais
          d'immobilisation toute seule.
        </p>
      </div>

      {actionError ? (
        <p
          role="alert"
          className="rounded-lg bg-[#f7e3e0] px-4 py-3 text-sm font-semibold text-[#8c2b1d]"
        >
          {actionError}
        </p>
      ) : null}

      {totals ? (
        <section aria-label="Parc en service" className={sectionClass}>
          <h2 className={sectionTitleClass}>Parc en service</h2>
          <dl className="mt-3 grid grid-cols-2 gap-4 lg:grid-cols-4">
            <div className="min-w-0">
              <dt className="text-xs text-[var(--review-dim)]">
                Immobilisations en service
              </dt>
              <dd className="text-lg font-bold tabular-nums">
                {totals.in_service_count}
              </dd>
            </div>
            <div className="min-w-0">
              <dt className="text-xs text-[var(--review-dim)]">Valeur brute</dt>
              <dd className="text-lg font-bold">
                <Amount value={totals.gross_xof} />
              </dd>
            </div>
            <div className="min-w-0">
              <dt className="text-xs text-[var(--review-dim)]">
                Amortissements cumulés
              </dt>
              <dd className="text-lg font-bold">
                <Amount value={totals.accumulated_depreciation_xof} />
              </dd>
            </div>
            <div className="min-w-0">
              <dt className="text-xs text-[var(--review-dim)]">
                Valeur nette comptable
              </dt>
              <dd className="text-lg font-bold">
                <Amount value={totals.net_book_value_xof} />
              </dd>
            </div>
          </dl>
        </section>
      ) : null}

      {controls.data && controls.data.controls.length > 0 ? (
        <section aria-label="Contrôles du registre" className={sectionClass}>
          <h2 className={sectionTitleClass}>Contrôle registre / grand livre</h2>
          <ul className="mt-2 divide-y divide-[var(--review-rule)]">
            {controls.data.controls.map((control) => (
              <li
                key={control.account_code}
                className="flex flex-wrap items-center gap-x-3 gap-y-1 py-2.5 text-sm"
              >
                <span className="rounded bg-[#f6ecd4] px-1.5 py-0.5 text-[11px] font-bold uppercase tracking-wide text-[#674b24]">
                  Avertissement
                </span>
                <span>
                  Écart registre / grand livre sur le compte{" "}
                  {control.account_code} : registre{" "}
                  <Amount value={control.register_gross_xof} />, grand livre{" "}
                  <Amount value={control.ledger_balance_xof} />, écart{" "}
                  <Amount value={control.gap_xof} />
                </span>
                <a
                  href="#registre"
                  className="font-semibold text-[#1d5c43] underline underline-offset-2"
                >
                  Voir le registre
                </a>
              </li>
            ))}
          </ul>
          <p className="mt-2 text-xs text-[var(--review-dim)]">
            Un écart signale un parc non couvert par les écritures
            comptabilisées (reprise d'ouverture, acquisition non saisie) :
            il n'empêche ni la dotation ni la cession.
          </p>
        </section>
      ) : null}

      <section id="registre" aria-label="Registre" className={sectionClass}>
        <div className="flex flex-wrap items-center gap-3">
          <h2 className={sectionTitleClass}>Registre</h2>
          <Button
            type="button"
            variant="outline"
            className="ml-auto"
            disabled={isPending("csv")}
            onClick={() => exportCsv.mutate()}
          >
            Exporter en CSV
          </Button>
        </div>
        <div className="mt-3 grid gap-3 sm:grid-cols-2 lg:grid-cols-4">
          <label className="block text-sm font-semibold">
            Statut
            <select
              value={statusFilter}
              onChange={(event) => setStatusFilter(event.target.value)}
              className={inputClass}
            >
              <option value="">Tous</option>
              <option value="IN_SERVICE">En service</option>
              <option value="DISPOSED">Cédées</option>
            </select>
          </label>
          <label className="block text-sm font-semibold">
            Compte d'immobilisation
            <input
              type="text"
              inputMode="numeric"
              placeholder="241"
              value={accountFilter}
              onChange={(event) => setAccountFilter(event.target.value)}
              className={inputClass}
            />
          </label>
          <DateField
            label="Mise en service à partir du"
            value={serviceFrom}
            onChange={setServiceFrom}
          />
          <DateField
            label="Mise en service jusqu'au"
            value={serviceTo}
            onChange={setServiceTo}
          />
        </div>

        {register.isPending ? (
          <p role="status" className="mt-4">
            Chargement du registre…
          </p>
        ) : register.isError ? (
          <p role="alert" className="mt-4 text-sm font-semibold text-[#8c2b1d]">
            {errorMessage(register.error)}
          </p>
        ) : assets.length === 0 ? (
          <p className="mt-4 text-sm text-[var(--review-dim)]">
            Aucune immobilisation déclarée pour ce dossier.
          </p>
        ) : (
          <div className="mt-4 overflow-x-auto">
            <table className="w-full text-left text-[13px] sm:text-sm">
              <thead>
                <tr className="border-b border-[var(--review-rule)] text-xs uppercase tracking-wide text-[var(--review-dim)]">
                  <th className="py-2 pr-3 font-bold">Libellé</th>
                  <th className="hidden py-2 pr-3 font-bold md:table-cell">Comptes</th>
                  <th className="hidden py-2 pr-3 font-bold lg:table-cell">Mise en service</th>
                  <th className="py-2 pr-3 text-right font-bold">Valeur brute</th>
                  <th className="hidden py-2 pr-3 text-right font-bold sm:table-cell">Cumul</th>
                  <th className="py-2 pr-3 text-right font-bold">VNC</th>
                  <th className="hidden py-2 font-bold sm:table-cell">Statut</th>
                </tr>
              </thead>
              <tbody>
                {assets.map((asset) => (
                  <tr
                    key={asset.id}
                    className={cn(
                      "border-b border-[var(--review-rule)]",
                      asset.id === selectedId && "bg-[#e7efe9]",
                    )}
                  >
                    <td className="py-2 pr-3">
                      <button
                        type="button"
                        aria-pressed={asset.id === selectedId}
                        onClick={() => {
                          setSelectedId(asset.id)
                          setEditLabel(null)
                          setEditCategory(null)
                          setActionError(null)
                        }}
                        className="text-left font-semibold text-[#1d5c43] underline-offset-2 hover:underline"
                      >
                        {asset.label}
                      </button>
                      {asset.category ? (
                        <span className="block text-xs font-normal text-[var(--review-dim)]">
                          {asset.category}
                        </span>
                      ) : null}
                    </td>
                    <td className="hidden py-2 pr-3 tabular-nums md:table-cell">
                      {asset.asset_account_code} / {asset.depreciation_account_code}
                    </td>
                    <td className="hidden py-2 pr-3 tabular-nums lg:table-cell">
                      {isoToFrenchDate(asset.service_start_date)}
                    </td>
                    <td className="py-2 pr-3 text-right">
                      <Amount value={asset.gross_xof} />
                    </td>
                    <td className="hidden py-2 pr-3 text-right sm:table-cell">
                      <Amount value={asset.accumulated_depreciation_xof} />
                    </td>
                    <td className="py-2 pr-3 text-right">
                      <Amount value={asset.net_book_value_xof} />
                    </td>
                    <td className="hidden py-2 sm:table-cell">
                      <span
                        className={cn(
                          "whitespace-nowrap rounded px-1.5 py-0.5 text-[11px] font-bold uppercase tracking-wide",
                          asset.status === "DISPOSED"
                            ? "bg-[#123a33] text-[#f8f5ef]"
                            : "bg-[#e7efe9] text-[#1d5c43]",
                        )}
                      >
                        {assetStatusLabel(asset.status)}
                      </span>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </section>

      <div className="grid min-w-0 gap-6 lg:grid-cols-2">
        {canHitl ? (
          <section aria-label="Déclarer une immobilisation" className={sectionClass}>
            <h2 className={sectionTitleClass}>Déclarer une immobilisation</h2>
            <p className="mt-1 text-sm text-[var(--review-dim)]">
              Saisie déclarée, compte d'immobilisation 2xx et compte
              d'amortissement 28x choisis au plan comptable, durée en mois
              déclarée par immobilisation. Aucune écriture n'est créée.
            </p>
            <div className="mt-3 grid gap-3 sm:grid-cols-2">
              <label className="block text-sm font-semibold sm:col-span-2">
                Libellé
                <input
                  type="text"
                  value={label}
                  onChange={(event) => setLabel(event.target.value)}
                  className={inputClass}
                />
              </label>
              <label className="block text-sm font-semibold">
                Catégorie (libre)
                <input
                  type="text"
                  value={category}
                  onChange={(event) => setCategory(event.target.value)}
                  className={inputClass}
                />
              </label>
              <DateField
                label="Mise en service"
                required
                value={serviceStart}
                onChange={setServiceStart}
              />
              <label className="block text-sm font-semibold">
                Compte d'immobilisation (2xx)
                <input
                  type="text"
                  inputMode="numeric"
                  placeholder="241"
                  value={assetAccount}
                  onChange={(event) => setAssetAccount(event.target.value)}
                  className={inputClass}
                />
              </label>
              <label className="block text-sm font-semibold">
                Compte d'amortissement (28x)
                <input
                  type="text"
                  inputMode="numeric"
                  placeholder="284"
                  value={depreciationAccount}
                  onChange={(event) =>
                    setDepreciationAccount(event.target.value)
                  }
                  className={inputClass}
                />
              </label>
              <label className="block text-sm font-semibold">
                Valeur brute (XOF)
                <input
                  type="text"
                  inputMode="numeric"
                  value={gross}
                  onChange={(event) => setGross(event.target.value)}
                  className={inputClass}
                />
              </label>
              <label className="block text-sm font-semibold">
                Valeur résiduelle (XOF, défaut 0)
                <input
                  type="text"
                  inputMode="numeric"
                  value={residual}
                  onChange={(event) => setResidual(event.target.value)}
                  className={inputClass}
                />
              </label>
              <label className="block text-sm font-semibold">
                Durée (mois)
                <input
                  type="text"
                  inputMode="numeric"
                  placeholder="60"
                  value={duration}
                  onChange={(event) => setDuration(event.target.value)}
                  className={inputClass}
                />
              </label>
              <label className="block text-sm font-semibold">
                Justificatif du dossier (identifiant, facultatif)
                <input
                  type="text"
                  value={documentId}
                  onChange={(event) => setDocumentId(event.target.value)}
                  className={inputClass}
                />
              </label>
            </div>
            <Button
              type="button"
              className="mt-4"
              disabled={
                isPending("create") ||
                label.trim() === "" ||
                serviceStart === "" ||
                gross.trim() === "" ||
                duration.trim() === ""
              }
              onClick={() => create.mutate()}
            >
              Déclarer
            </Button>
          </section>
        ) : (
          <section aria-label="Déclarer une immobilisation" className={sectionClass}>
            <h2 className={sectionTitleClass}>Déclarer une immobilisation</h2>
            <p className="mt-1 text-sm text-[var(--review-dim)]">
              Votre accès est en lecture : la déclaration, la dotation et la
              cession demandent le droit de validation.
            </p>
          </section>
        )}

        <section aria-label="Dotation du mois" className={sectionClass}>
          <h2 className={sectionTitleClass}>Dotation du mois</h2>
          <p className="mt-1 text-sm text-[var(--review-dim)]">
            Aperçu sans écriture, puis brouillon OD daté du dernier jour du
            mois (débit 681, un crédit par compte 28x), puis
            comptabilisation. Un seul jeu par mois : correction par
            extourne puis nouvelle génération.
          </p>
          <label className="mt-3 block max-w-48 text-sm font-semibold">
            Mois (AAAA-MM)
            <input
              type="text"
              inputMode="numeric"
              placeholder="2026-01"
              value={period}
              onChange={(event) => setPeriod(event.target.value.trim())}
              className={inputClass}
            />
          </label>
          {month.isPending && /^\d{4}-\d{2}$/.test(period) ? (
            <p role="status" className="mt-3">
              Calcul de l'aperçu…
            </p>
          ) : month.isError ? (
            <p role="alert" className="mt-3 text-sm font-semibold text-[#8c2b1d]">
              {errorMessage(month.error)}
            </p>
          ) : month.data ? (
            <div className="mt-3 space-y-3">
              <p className="text-sm">
                {month.data.status === "PREVIEW"
                  ? "Aperçu (rien n'est écrit)"
                  : month.data.status === "DRAFT"
                    ? `Brouillon ${month.data.journal_code ?? "OD"} du ${isoToFrenchDate(month.data.entry_date)}`
                    : `Comptabilisée le ${isoToFrenchDate(month.data.entry_date)}`}
                {" · "}total <Amount value={month.data.total_xof} />
                {month.data.reversed_entry_id
                  ? " · jeu précédent extourné, nouvelle génération possible"
                  : ""}
              </p>
              {month.data.lines.length > 0 ? (
                <div className="overflow-x-auto">
                  <table className="w-full text-left text-[13px] sm:text-sm">
                    <thead>
                      <tr className="border-b border-[var(--review-rule)] text-xs uppercase tracking-wide text-[var(--review-dim)]">
                        <th className="py-1.5 pr-3 font-bold">Immobilisation</th>
                        <th className="hidden py-1.5 pr-3 font-bold sm:table-cell">28x</th>
                        <th className="py-1.5 text-right font-bold">Dotation</th>
                      </tr>
                    </thead>
                    <tbody>
                      {month.data.lines.map((line) => (
                        <tr
                          key={line.asset_id}
                          className="border-b border-[var(--review-rule)]"
                        >
                          <td className="py-1.5 pr-3">{line.label}</td>
                          <td className="hidden py-1.5 pr-3 tabular-nums sm:table-cell">
                            {line.depreciation_account_code}
                          </td>
                          <td className="py-1.5 text-right">
                            <Amount value={line.amount_xof} />
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              ) : (
                <p className="text-sm text-[var(--review-dim)]">
                  Aucune dotation pour ce mois.
                </p>
              )}
              {month.data.by_depreciation_account.length > 0 ? (
                <p className="text-sm text-[var(--review-dim)]">
                  Crédits :{" "}
                  {month.data.by_depreciation_account
                    .map(
                      (entry) =>
                        `${entry.account_code} ${formatXof(entry.total_xof)}`,
                    )
                    .join(" · ")}
                </p>
              ) : null}
              {month.data.excluded.length > 0 ? (
                <ul className="text-sm text-[var(--review-dim)]">
                  {month.data.excluded.map((excluded) => (
                    <li key={excluded.asset_id}>
                      {excluded.label} : {excludedReasonLabel(excluded.reason_code)}
                    </li>
                  ))}
                </ul>
              ) : null}
              {canHitl && month.data.status === "PREVIEW" ? (
                <Button
                  type="button"
                  disabled={isPending("generate") || month.data.total_xof === "0"}
                  onClick={() => generate.mutate()}
                >
                  Générer le brouillon
                </Button>
              ) : null}
              {canHitl && month.data.status === "DRAFT" ? (
                <Button
                  type="button"
                  disabled={isPending("post-month")}
                  onClick={() => postMonth.mutate()}
                >
                  Comptabiliser la dotation
                </Button>
              ) : null}
            </div>
          ) : null}
        </section>
      </div>

      {selectedId !== null ? (
        <section aria-label="Fiche immobilisation" className={sectionClass}>
          <h2 className={sectionTitleClass}>Fiche immobilisation</h2>
          {detail.isPending ? (
            <p role="status" className="mt-3">
              Chargement de la fiche…
            </p>
          ) : detail.isError ? (
            <p role="alert" className="mt-3 text-sm font-semibold text-[#8c2b1d]">
              {errorMessage(detail.error)}
            </p>
          ) : selected && detail.data ? (
            <div className="mt-3 space-y-5">
              <div className="flex flex-wrap items-baseline gap-x-3 gap-y-1">
                <h3 className="text-xl font-bold">{selected.label}</h3>
                <span className="text-sm text-[var(--review-dim)]">
                  {selected.asset_account_code} {selected.asset_account_label} ·{" "}
                  {selected.depreciation_account_code}{" "}
                  {selected.depreciation_account_label} · mise en service le{" "}
                  {isoToFrenchDate(selected.service_start_date)} ·{" "}
                  {selected.duration_months} mois
                </span>
              </div>
              <dl className="grid grid-cols-2 gap-4 lg:grid-cols-5">
                <div className="min-w-0">
                  <dt className="text-xs text-[var(--review-dim)]">Valeur brute</dt>
                  <dd className="font-bold">
                    <Amount value={selected.gross_xof} />
                  </dd>
                </div>
                <div className="min-w-0">
                  <dt className="text-xs text-[var(--review-dim)]">
                    Valeur résiduelle
                  </dt>
                  <dd className="font-bold">
                    <Amount value={selected.residual_xof} />
                  </dd>
                </div>
                <div className="min-w-0">
                  <dt className="text-xs text-[var(--review-dim)]">
                    Base amortissable
                  </dt>
                  <dd className="font-bold">
                    <Amount value={selected.base_xof} />
                  </dd>
                </div>
                <div className="min-w-0">
                  <dt className="text-xs text-[var(--review-dim)]">
                    Cumul comptabilisé
                  </dt>
                  <dd className="font-bold">
                    <Amount value={selected.accumulated_depreciation_xof} />
                  </dd>
                </div>
                <div className="min-w-0">
                  <dt className="text-xs text-[var(--review-dim)]">VNC</dt>
                  <dd className="font-bold">
                    <Amount value={selected.net_book_value_xof} />
                  </dd>
                </div>
              </dl>

              {canHitl ? (
                <div className="grid gap-3 sm:grid-cols-[1fr_1fr_auto] sm:items-end">
                  <label className="block text-sm font-semibold">
                    Libellé
                    <input
                      type="text"
                      value={editLabel ?? selected.label}
                      onChange={(event) => setEditLabel(event.target.value)}
                      className={inputClass}
                    />
                  </label>
                  <label className="block text-sm font-semibold">
                    Catégorie
                    <input
                      type="text"
                      value={editCategory ?? selected.category}
                      onChange={(event) => setEditCategory(event.target.value)}
                      className={inputClass}
                    />
                  </label>
                  <Button
                    type="button"
                    variant="outline"
                    disabled={
                      isPending("patch") ||
                      (editLabel === null && editCategory === null)
                    }
                    onClick={() => patch.mutate(selected)}
                  >
                    Enregistrer
                  </Button>
                </div>
              ) : null}

              <div className="overflow-x-auto">
                <table className="w-full text-left text-[13px] sm:text-sm">
                  <thead>
                    <tr className="border-b border-[var(--review-rule)] text-xs uppercase tracking-wide text-[var(--review-dim)]">
                      <th className="py-1.5 pr-3 font-bold">Mois</th>
                      <th className="hidden py-1.5 pr-3 font-bold sm:table-cell">Jours en service</th>
                      <th className="py-1.5 pr-3 text-right font-bold">Dotation</th>
                      <th className="hidden py-1.5 pr-3 text-right font-bold md:table-cell">Cumul</th>
                      <th className="py-1.5 pr-3 text-right font-bold">VNC</th>
                      <th className="hidden py-1.5 font-bold sm:table-cell">État</th>
                    </tr>
                  </thead>
                  <tbody>
                    {detail.data.schedule.map((line) => (
                      <tr
                        key={line.period}
                        className="border-b border-[var(--review-rule)]"
                      >
                        <td className="whitespace-nowrap py-1.5 pr-3 tabular-nums">{line.period}</td>
                        <td className="hidden py-1.5 pr-3 tabular-nums sm:table-cell">
                          {line.days_in_service}/{line.days_in_month}
                        </td>
                        <td className="py-1.5 pr-3 text-right">
                          <Amount value={line.amount_xof} />
                        </td>
                        <td className="hidden py-1.5 pr-3 text-right md:table-cell">
                          <Amount value={line.cumulative_xof} />
                        </td>
                        <td className="py-1.5 pr-3 text-right">
                          <Amount value={line.net_book_value_xof} />
                        </td>
                        <td className="hidden py-1.5 sm:table-cell">
                          {line.generation_status === "POSTED"
                            ? "Comptabilisée"
                            : line.generation_status === "DRAFT"
                              ? "Brouillon"
                              : "À générer"}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>

              {selected.disposal_entry_id ? (
                <div className="rounded-lg bg-[#e7efe9] px-4 py-3 text-sm">
                  <p>
                    Cession{" "}
                    {selected.disposal_entry_status === "POSTED"
                      ? "comptabilisée"
                      : "en brouillon"}{" "}
                    le{" "}
                    {selected.disposed_on
                      ? isoToFrenchDate(selected.disposed_on)
                      : "—"}{" "}
                    pour{" "}
                    {selected.disposal_price_xof ? (
                      <Amount value={selected.disposal_price_xof} />
                    ) : (
                      "—"
                    )}{" "}
                    (règlement {selected.disposal_settlement_account_code}) ·
                    VNC à la cession{" "}
                    {selected.disposal_net_book_value_xof ? (
                      <Amount value={selected.disposal_net_book_value_xof} />
                    ) : (
                      "—"
                    )}{" "}
                    · résultat{" "}
                    {selected.disposal_result_xof ? (
                      <Amount value={selected.disposal_result_xof} />
                    ) : (
                      "—"
                    )}
                  </p>
                  {canHitl && selected.disposal_entry_status === "DRAFT" ? (
                    <Button
                      type="button"
                      className="mt-3"
                      disabled={isPending("disposal-post")}
                      onClick={() => postDispose.mutate(selected.id)}
                    >
                      Comptabiliser la cession
                    </Button>
                  ) : null}
                </div>
              ) : canHitl ? (
                <div>
                  <h3 className="text-sm font-bold uppercase tracking-wide text-[var(--review-dim)]">
                    Déclarer une cession
                  </h3>
                  <p className="mt-1 text-sm text-[var(--review-dim)]">
                    Prix 0 = mise au rebut. Compte de règlement de classe 4
                    ou 5 choisi par le cabinet. La TVA sur cession n'est pas
                    traitée.
                  </p>
                  <div className="mt-3 grid gap-3 sm:grid-cols-3">
                    <DateField
                      label="Date de cession"
                      required
                      value={disposalDate}
                      onChange={setDisposalDate}
                    />
                    <label className="block text-sm font-semibold">
                      Prix de cession (XOF)
                      <input
                        type="text"
                        inputMode="numeric"
                        value={disposalPrice}
                        onChange={(event) =>
                          setDisposalPrice(event.target.value)
                        }
                        className={inputClass}
                      />
                    </label>
                    <label className="block text-sm font-semibold">
                      Compte de règlement (4xx/5xx)
                      <input
                        type="text"
                        inputMode="numeric"
                        placeholder="521"
                        value={settlementAccount}
                        onChange={(event) =>
                          setSettlementAccount(event.target.value)
                        }
                        className={inputClass}
                      />
                    </label>
                  </div>
                  {preview ? (
                    <p className="mt-3 text-sm" role="status">
                      À cette date : cumul <Amount value={preview.accumulated} />{" "}
                      · VNC <Amount value={preview.netBookValue} /> · résultat{" "}
                      <Amount value={preview.result} />
                    </p>
                  ) : null}
                  <div className="mt-4 flex flex-wrap gap-3">
                    <Button
                      type="button"
                      disabled={
                        isPending("disposal") ||
                        disposalDate === "" ||
                        disposalPrice.trim() === "" ||
                        settlementAccount.trim() === ""
                      }
                      onClick={() => dispose.mutate(selected.id)}
                    >
                      Créer le brouillon de cession
                    </Button>
                    <Button
                      type="button"
                      variant="outline"
                      disabled={isPending("delete")}
                      onClick={() => remove.mutate(selected.id)}
                    >
                      Supprimer la fiche
                    </Button>
                  </div>
                  <p className="mt-2 text-xs text-[var(--review-dim)]">
                    Suppression possible seulement sans dotation ni cession ;
                    sinon le refus nomme les écritures.
                  </p>
                </div>
              ) : null}
            </div>
          ) : null}
        </section>
      ) : null}
    </div>
  )
}
