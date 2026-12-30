// Écran « TVA » (#201), sous États : déclaration du mois calculée
// par le serveur (provisoire/arrêtée), totaux et ventilation par
// taux, registre filtrable, contrôles, brouillon de report du
// crédit, page imprimable et enregistrement du dépôt manuel.
// L'écran ne recalcule rien et ne transmet rien au portail.

import { useEffect, useState } from "react"
import { Link, useSearchParams } from "react-router-dom"
import {
  useInfiniteQuery,
  useMutation,
  useQuery,
  useQueryClient,
} from "@tanstack/react-query"
import { Download, Printer } from "lucide-react"
import { Button } from "@/components/ui/button.tsx"
import { DateField } from "@/components/DateField.tsx"
import { isApiError } from "@/api/client.ts"
import { useTenant } from "@/api/tenant.ts"
import { cn } from "@/lib/utils.ts"
import { formatXof } from "@/lib/money.ts"
import {
  clearCopilotPeriod,
  publishCopilotPeriod,
} from "@/components/copilot/copilotContext.ts"
import { periodLabel } from "@/features/periods/periods.ts"
import {
  currentPeriod,
  downloadVatCsv,
  driftFieldLabel,
  fileVatDeclaration,
  formatRateBp,
  isFilingPending,
  isRevokePending,
  loadVatDeclaration,
  loadVatRegister,
  revokeVatFiling,
  shiftPeriod,
  vatControlLabel,
  vatControlScreenLabel,
  vatControlScreenPath,
  vatRoleLabel,
  type VatDeclaration,
} from "./vatDeclaration.ts"

function errorMessage(error: unknown): string {
  if (isApiError(error)) return error.message
  if (error instanceof Error) return error.message
  return "Erreur inattendue"
}

function Amount({ value }: { value: string }) {
  return (
    <span className="whitespace-nowrap tabular-nums">{formatXof(value)}</span>
  )
}

function TotalsTable({ declaration }: { declaration: VatDeclaration }) {
  const totals = declaration.totals
  const origin = totals.prior_credit_origin
  return (
    <div className="overflow-x-auto">
      <table className="w-full min-w-[300px] border-collapse text-sm">
        <tbody>
          <tr className="border-b border-[var(--review-rule)]">
            <td className="py-2 pr-3 font-bold">
              TVA collectée ({totals.collected_role.account_code} —{" "}
              {totals.collected_role.label})
            </td>
            <td className="py-2 text-right font-bold">
              <Amount value={totals.collected_xof} />
            </td>
          </tr>
          {totals.recoverable_by_nature.map((nature) => (
            <tr
              key={nature.role}
              className="border-b border-[var(--review-rule)]"
            >
              <td className="py-2 pr-3">
                {vatRoleLabel(nature.role)} ({nature.account_code} —{" "}
                {nature.label})
                {!nature.verified ? (
                  <span className="ml-2 rounded-full bg-[var(--review-amber-bg)] px-2 py-0.5 text-[10.5px] font-bold text-[var(--review-gold-ink)]">
                    non vérifié
                  </span>
                ) : null}
              </td>
              <td className="py-2 text-right">
                <Amount value={nature.amount_xof} />
              </td>
            </tr>
          ))}
          <tr className="border-b border-[var(--review-rule)]">
            <td className="py-2 pr-3 font-bold">TVA récupérable totale</td>
            <td className="py-2 text-right font-bold">
              <Amount value={totals.recoverable_total_xof} />
            </td>
          </tr>
          <tr className="border-b border-[var(--review-rule)]">
            <td className="py-2 pr-3">
              Crédit antérieur reporté ({totals.prior_credit_account_code} —{" "}
              {totals.prior_credit_account_label})
              <span className="block text-xs text-[var(--review-dim)]">
                Solde du compte de crédit au {origin.as_of} (veille du mois),
                jamais une mémoire de déclaration.
              </span>
            </td>
            <td className="py-2 text-right">
              <Amount value={totals.prior_credit_xof} />
            </td>
          </tr>
          <tr className="border-t-2 border-[var(--review-rule)] text-base font-bold">
            <td className="py-2.5 pr-3">
              {totals.side === "CREDIT_CARRY_FORWARD"
                ? `Crédit de TVA à reporter (${totals.net_account_code} — ${totals.net_account_label})`
                : totals.side === "DUE"
                  ? `TVA nette due (${totals.net_account_code} — ${totals.net_account_label})`
                  : "TVA nette nulle"}
            </td>
            <td className="py-2.5 text-right">
              <Amount
                value={
                  totals.side === "CREDIT_CARRY_FORWARD"
                    ? totals.credit_to_carry_xof
                    : totals.net_due_xof
                }
              />
            </td>
          </tr>
        </tbody>
      </table>
    </div>
  )
}

function RateSplitTable({ declaration }: { declaration: VatDeclaration }) {
  if (declaration.rate_split.length === 0) {
    return (
      <p className="text-sm text-[var(--review-dim)]">
        Aucune opération TVA comptabilisée ce mois : ventilation vide,
        déclaration à zéro.
      </p>
    )
  }
  return (
    <div className="overflow-x-auto">
      <table className="w-full min-w-[340px] border-collapse text-[13px] sm:text-sm">
        <thead>
          <tr className="border-b-2 border-[var(--review-rule)] text-left text-[11px] font-bold uppercase tracking-wide text-[var(--review-dim)]">
            <th className="py-2 pr-3">Sens</th>
            <th className="py-2 pr-3">Nature</th>
            <th className="py-2 pr-3">Taux (pack)</th>
            <th className="py-2 pr-3 text-right">Base HT</th>
            <th className="py-2 text-right">TVA</th>
          </tr>
        </thead>
        <tbody>
          {declaration.rate_split.map((bucket, index) => (
            <tr
              key={`${bucket.direction}-${bucket.role}-${bucket.tax_rule_id ?? "inconnue"}-${index}`}
              className="border-b border-[var(--review-rule)]"
            >
              <td className="py-2 pr-3">
                {bucket.direction === "COLLECTED" ? "Collectée" : "Déductible"}
              </td>
              <td className="py-2 pr-3">
                {vatRoleLabel(bucket.role)} ({bucket.account_code})
              </td>
              <td className="py-2 pr-3">
                {bucket.unknown_rule ? (
                  <span className="font-bold text-[var(--review-red)]">
                    règle inconnue
                  </span>
                ) : (
                  <>
                    {formatRateBp(bucket.rate_bp)}
                    <span className="block text-xs text-[var(--review-dim)]">
                      {bucket.tax_rule_id}
                      {bucket.rule_verified === false ? " · non vérifiée" : ""}
                    </span>
                  </>
                )}
              </td>
              <td className="py-2 pr-3 text-right">
                {bucket.base_xof === null ? (
                  "—"
                ) : (
                  <Amount value={bucket.base_xof} />
                )}
                {!bucket.base_complete && bucket.base_xof !== null ? (
                  <span className="block text-xs text-[var(--review-dim)]">
                    base partielle
                  </span>
                ) : null}
              </td>
              <td className="py-2 text-right font-bold">
                <Amount value={bucket.amount_xof} />
              </td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  )
}

export default function VatDeclarationPage() {
  const tenant = useTenant()
  const tenantId = tenant.tenantId ?? ""
  const queryClient = useQueryClient()
  const [searchParams, setSearchParams] = useSearchParams()
  const periodParam = searchParams.get("period")
  const period =
    periodParam && /^\d{4}-\d{2}$/.test(periodParam)
      ? periodParam
      : currentPeriod()
  // Contexte Copilot (#231) : le mois de la déclaration est
  // publié au tiroir, purgé au démontage.
  useEffect(() => {
    publishCopilotPeriod(period)
    return () => clearCopilotPeriod()
  }, [period])
  const [direction, setDirection] = useState<"" | "COLLECTED" | "DEDUCTIBLE">("")
  const [search, setSearch] = useState("")
  const [filedAt, setFiledAt] = useState(() =>
    new Date().toISOString().slice(0, 10),
  )
  const [filedAtInvalid, setFiledAtInvalid] = useState(false)
  const [reference, setReference] = useState("")
  const [filingNote, setFilingNote] = useState("")
  const [revokeNote, setRevokeNote] = useState("")
  const [actionError, setActionError] = useState<string | null>(null)
  const [csvError, setCsvError] = useState<string | null>(null)
  const canHitl =
    tenant.scopes.includes("admin") || tenant.scopes.includes("hitl")
  const canSettings =
    tenant.scopes.includes("admin") || tenant.scopes.includes("settings")

  const declaration = useQuery({
    queryKey: ["vat-declaration", tenantId, period],
    enabled: tenantId !== "",
    retry: false,
    queryFn: ({ signal }) => loadVatDeclaration(tenantId, period, signal),
  })
  const register = useInfiniteQuery({
    queryKey: ["vat-register", tenantId, period, direction, search],
    enabled: tenantId !== "",
    retry: false,
    initialPageParam: undefined as string | undefined,
    queryFn: ({ pageParam, signal }) =>
      loadVatRegister(
        tenantId,
        period,
        {
          limit: 100,
          cursor: pageParam,
          direction: direction === "" ? undefined : direction,
          q: search.trim() === "" ? undefined : search.trim(),
        },
        signal,
      ),
    getNextPageParam: (lastPage) => lastPage.next_cursor ?? undefined,
  })
  const registerRows = register.data?.pages.flatMap((page) => page.rows) ?? []
  const registerTotal = register.data?.pages[0]?.total_count ?? 0

  const applyDeclaration = (data: VatDeclaration) => {
    queryClient.setQueryData(["vat-declaration", tenantId, period], data)
    void queryClient.invalidateQueries({
      queryKey: ["vat-register", tenantId, period],
    })
    setActionError(null)
  }
  const filing = useMutation({
    mutationFn: () =>
      fileVatDeclaration(tenantId, period, {
        filedAt,
        reference,
        note: filingNote,
      }),
    onSuccess: (data) => {
      setReference("")
      setFilingNote("")
      applyDeclaration(data)
    },
    onError: (error) => setActionError(errorMessage(error)),
  })
  const revoke = useMutation({
    mutationFn: (filingId: string) =>
      revokeVatFiling(tenantId, period, filingId, revokeNote),
    onSuccess: (data) => {
      setRevokeNote("")
      applyDeclaration(data)
    },
    onError: (error) => setActionError(errorMessage(error)),
  })
  const filingBusy = filing.isPending || isFilingPending(tenantId, period)

  const data = declaration.data
  const isFinal = data?.status === "FINAL"
  const latestFiling = data?.latest_filing ?? null

  return (
    <section className="grid min-w-0 gap-4 [&>*]:min-w-0">
      <div className="print:hidden">
        <h1 className="font-serif text-3xl text-[var(--review-ink)]">
          Déclaration TVA
        </h1>
        <p className="mt-1 max-w-3xl text-sm text-[var(--review-dim)]">
          Registre du mois, report du crédit et trace du dépôt manuel.
          La déclaration est calculée depuis les écritures comptabilisées ;
          rien n'est transmis au portail, le dépôt reste manuel.
        </p>
      </div>

      <div className="flex flex-wrap items-end gap-3 print:hidden">
        <button
          type="button"
          className="rounded-lg border border-[var(--review-rule)] bg-white px-3 py-2 text-sm font-bold"
          onClick={() =>
            setSearchParams({ period: shiftPeriod(period, -1) })
          }
        >
          ← Mois précédent
        </button>
        <label className="grid gap-1 text-[11px] font-bold text-[var(--review-dim)]">
          Mois de déclaration
          <span className="flex gap-1">
            <select
              aria-label="Mois de déclaration"
              className="min-h-[38px] rounded-md border border-[var(--review-rule)] bg-white px-2 py-1 text-sm font-medium capitalize text-[var(--review-ink)]"
              value={period.slice(5, 7)}
              onChange={(event) =>
                setSearchParams({
                  period: `${period.slice(0, 4)}-${event.target.value}`,
                })
              }
            >
              {[
                "janvier", "février", "mars", "avril", "mai", "juin",
                "juillet", "août", "septembre", "octobre", "novembre",
                "décembre",
              ].map((name, index) => (
                <option
                  key={name}
                  value={String(index + 1).padStart(2, "0")}
                >
                  {name}
                </option>
              ))}
            </select>
            <input
              type="number"
              aria-label="Année de déclaration"
              className="min-h-[38px] w-[84px] rounded-md border border-[var(--review-rule)] bg-white px-2 py-1 text-sm font-medium text-[var(--review-ink)]"
              value={period.slice(0, 4)}
              min={2000}
              max={2100}
              onChange={(event) => {
                if (/^\d{4}$/.test(event.target.value)) {
                  setSearchParams({
                    period: `${event.target.value}-${period.slice(5, 7)}`,
                  })
                }
              }}
            />
          </span>
        </label>
        <button
          type="button"
          className="rounded-lg border border-[var(--review-rule)] bg-white px-3 py-2 text-sm font-bold"
          onClick={() => setSearchParams({ period: shiftPeriod(period, 1) })}
        >
          Mois suivant →
        </button>
        <span className="pb-2 text-sm font-bold capitalize text-[var(--review-ink)]">
          {periodLabel(period)}
        </span>
        <span className="ml-auto flex flex-wrap gap-2">
          <Button
            type="button"
            variant="outline"
            disabled={!data}
            onClick={() => {
              setCsvError(null)
              downloadVatCsv(tenantId, period, "declaration").catch((error) =>
                setCsvError(errorMessage(error)),
              )
            }}
          >
            <Download aria-hidden className="size-4" />
            Déclaration CSV
          </Button>
          <Button
            type="button"
            variant="outline"
            disabled={!data}
            onClick={() => {
              setCsvError(null)
              downloadVatCsv(tenantId, period, "register").catch((error) =>
                setCsvError(errorMessage(error)),
              )
            }}
          >
            <Download aria-hidden className="size-4" />
            Registre CSV
          </Button>
          <Button
            type="button"
            variant="outline"
            disabled={!data}
            onClick={() => window.print()}
          >
            <Printer aria-hidden className="size-4" />
            Imprimer la déclaration
          </Button>
        </span>
      </div>
      {csvError ? (
        <p role="alert" className="text-sm font-bold text-[var(--review-red)] print:hidden">
          {csvError}
        </p>
      ) : null}

      {declaration.isLoading ? (
        <p role="status" className="text-sm text-[var(--review-dim)]">
          Chargement de la déclaration…
        </p>
      ) : declaration.isError ? (
        <div
          role="alert"
          className="rounded-lg bg-[var(--review-red-bg)] px-4 py-3 text-sm text-[var(--review-red)]"
        >
          <p className="font-bold">Déclaration indisponible</p>
          <p className="mt-0.5">{errorMessage(declaration.error)}</p>
          <Button
            type="button"
            variant="outline"
            className="mt-3"
            onClick={() => void declaration.refetch()}
          >
            Réessayer
          </Button>
        </div>
      ) : data ? (
        <>
          <div
            role="status"
            className={cn(
              "rounded-lg px-4 py-3 text-sm print:hidden",
              isFinal
                ? "bg-[#e7efe9] text-[#1d5c43]"
                : "bg-[var(--review-amber-bg)] text-[var(--review-gold-ink)]",
            )}
          >
            <p className="font-bold">
              {isFinal
                ? "Déclaration arrêtée — mois clôturé"
                : "Déclaration provisoire — mois non clôturé"}
            </p>
            <p className="mt-0.5">
              {isFinal
                ? "Les chiffres sont ceux du mois clos ; le dépôt manuel peut être enregistré ci-dessous."
                : "Les chiffres bougent avec les écritures du mois. Clôturez le mois dans Clôture pour arrêter la déclaration ; elle ne clôture jamais le mois elle-même."}
            </p>
          </div>
          {data.vat_liable === false ? (
            <div
              role="alert"
              className="rounded-lg bg-[var(--review-red-bg)] px-4 py-3 text-sm text-[var(--review-red)] print:hidden"
            >
              <p className="font-bold">Dossier déclaré non assujetti à la TVA</p>
              <p className="mt-0.5">
                La déclaration est calculée normalement, chiffres inchangés :
                à relire avec le cabinet avant tout dépôt. Situation déclarée
                dans Réglages, identité fiscale.
              </p>
            </div>
          ) : data.vat_liable === null ? (
            <div className="rounded-lg bg-[var(--review-amber-bg)] px-4 py-3 text-sm text-[var(--review-gold-ink)] print:hidden">
              <p className="font-bold">Situation TVA non déclarée</p>
              <p className="mt-0.5">
                Déclarez l'assujettissement du dossier dans Réglages,
                identité fiscale. Les chiffres restent ceux des pièces.
              </p>
            </div>
          ) : null}
          {data.register_line_count === 0 ? (
            <div className="rounded-lg bg-[var(--review-sand)] px-4 py-4 text-center print:hidden">
              <p className="font-bold text-[var(--review-ink)]">
                Aucune TVA ce mois : déclaration à zéro
              </p>
              <p className="mt-1 text-sm text-[var(--review-dim)]">
                Aucune écriture comptabilisée avec TVA en{" "}
                {periodLabel(period)} : collectée et récupérable sont à zéro,
                seul un éventuel crédit antérieur se reporte.
              </p>
            </div>
          ) : null}

          <article
            aria-label="Déclaration imprimable"
            className="grid min-w-0 gap-4 rounded-xl bg-[var(--review-panel)] p-4 shadow-sm print:border print:shadow-none sm:p-5 [&>*]:min-w-0"
          >
            <div>
              <h2 className="font-serif text-2xl text-[var(--review-ink)]">
                Déclaration de TVA —{" "}
                <span className="capitalize">{periodLabel(period)}</span>
              </h2>
              <p className="mt-1 text-sm text-[var(--review-dim)]">
                {data.tenant_name ?? tenantId} ·{" "}
                {isFinal ? "arrêtée (mois clôturé)" : "provisoire"} · pack{" "}
                {data.pack_id} {data.pack_version} · situation TVA :{" "}
                {data.vat_liable_label}
              </p>
            </div>
            <TotalsTable declaration={data} />
            <div>
              <h3 className="mb-1 text-sm font-bold uppercase tracking-wide text-[var(--review-dim)]">
                Ventilation par taux
              </h3>
              <RateSplitTable declaration={data} />
            </div>
            {latestFiling ? (
              <p className="text-sm text-[var(--review-dim)]">
                Dépôt enregistré le {latestFiling.filed_at} par{" "}
                {latestFiling.filed_by}
                {latestFiling.reference
                  ? ` · référence ${latestFiling.reference}`
                  : ""}
                .
              </p>
            ) : null}
          </article>

          {data.controls.length > 0 ? (
            <section
              aria-label="Contrôles"
              className="rounded-xl bg-[var(--review-panel)] p-4 shadow-sm print:hidden"
            >
              <h2 className="text-sm font-bold uppercase tracking-wide text-[var(--review-dim)]">
                Contrôles
              </h2>
              <ul className="mt-1">
                {data.controls.map((control) => (
                  <li
                    key={control.code}
                    className="flex flex-wrap items-center gap-x-3 gap-y-1 border-b border-[var(--review-rule)] py-2.5 text-sm last:border-b-0"
                  >
                    <span className="rounded bg-[#f6ecd4] px-1.5 py-0.5 text-[11px] font-bold uppercase tracking-wide text-[#674b24]">
                      Avertissement
                    </span>
                    <span className="font-semibold text-[var(--review-ink)]">
                      {vatControlLabel(control.code)}
                    </span>
                    <span className="tabular-nums text-[var(--review-dim)]">
                      {control.count} concerné{control.count > 1 ? "s" : ""}
                    </span>
                    <Link
                      to={vatControlScreenPath(control.screen)}
                      className="font-semibold text-[#1d5c43] underline underline-offset-2"
                    >
                      Ouvrir {vatControlScreenLabel(control.screen)}
                    </Link>
                    {control.items.length > 0 ? (
                      <span className="w-full break-all text-xs text-[var(--review-dim)]">
                        {control.items.join(", ")}
                      </span>
                    ) : null}
                  </li>
                ))}
              </ul>
            </section>
          ) : null}

          {data.proposed_carry_entry ? (
            <section
              aria-label="Brouillon de report du crédit"
              className="rounded-xl bg-[var(--review-panel)] p-4 shadow-sm print:hidden"
            >
              <h2 className="text-sm font-bold uppercase tracking-wide text-[var(--review-dim)]">
                Report du crédit du mois précédent — brouillon proposé
              </h2>
              <p className="mt-1 text-sm text-[var(--review-dim)]">
                Le crédit de{" "}
                <Amount value={data.proposed_carry_entry.amount_xof} /> du mois
                précédent n'est pas comptabilisé sur le compte de crédit du
                pack : il ne se reporte donc pas encore. Écriture de
                liquidation proposée en brouillon (journal{" "}
                {data.proposed_carry_entry.journal_code}, datée du{" "}
                {data.proposed_carry_entry.entry_date}) — rien n'est créé ni
                comptabilisé automatiquement, à saisir manuellement dans le
                Grand livre après relecture.
              </p>
              <div className="mt-2 overflow-x-auto">
                <table className="w-full min-w-[420px] border-collapse text-sm">
                  <thead>
                    <tr className="border-b-2 border-[var(--review-rule)] text-left text-[11px] font-bold uppercase tracking-wide text-[var(--review-dim)]">
                      <th className="py-2 pr-3">Compte</th>
                      <th className="py-2 pr-3">Libellé</th>
                      <th className="py-2 pr-3 text-right">Débit</th>
                      <th className="py-2 text-right">Crédit</th>
                    </tr>
                  </thead>
                  <tbody>
                    {data.proposed_carry_entry.lines.map((line, index) => (
                      <tr
                        key={`${line.account_code}-${index}`}
                        className="border-b border-[var(--review-rule)]"
                      >
                        <td className="py-2 pr-3 font-bold tabular-nums">
                          {line.account_code}
                        </td>
                        <td className="py-2 pr-3">{line.label}</td>
                        <td className="py-2 pr-3 text-right">
                          <Amount value={line.debit_xof} />
                        </td>
                        <td className="py-2 text-right">
                          <Amount value={line.credit_xof} />
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            </section>
          ) : null}

          <section
            aria-label="Registre TVA"
            className="rounded-xl bg-[var(--review-panel)] p-4 shadow-sm print:hidden"
          >
            <div className="flex flex-wrap items-end gap-3">
              <h2 className="text-sm font-bold uppercase tracking-wide text-[var(--review-dim)]">
                Registre du mois ({registerTotal} ligne
                {registerTotal > 1 ? "s" : ""})
              </h2>
              <label className="grid gap-1 text-[11px] font-bold text-[var(--review-dim)]">
                Sens
                <select
                  aria-label="Filtrer le registre par sens"
                  className="min-h-[36px] rounded-md border border-[var(--review-rule)] bg-white px-2 py-1 text-sm font-medium text-[var(--review-ink)]"
                  value={direction}
                  onChange={(event) =>
                    setDirection(
                      event.target.value as "" | "COLLECTED" | "DEDUCTIBLE",
                    )
                  }
                >
                  <option value="">Tous</option>
                  <option value="COLLECTED">Collectée</option>
                  <option value="DEDUCTIBLE">Déductible</option>
                </select>
              </label>
              <label className="grid gap-1 text-[11px] font-bold text-[var(--review-dim)]">
                Recherche (tiers, référence, écriture)
                <input
                  type="search"
                  aria-label="Rechercher dans le registre"
                  className="min-h-[36px] w-[220px] max-w-full rounded-md border border-[var(--review-rule)] bg-white px-2.5 py-1 text-sm font-medium text-[var(--review-ink)]"
                  value={search}
                  onChange={(event) => setSearch(event.target.value)}
                />
              </label>
            </div>
            {register.isLoading ? (
              <p role="status" className="mt-3 text-sm text-[var(--review-dim)]">
                Chargement du registre…
              </p>
            ) : register.isError ? (
              <p role="alert" className="mt-3 text-sm font-bold text-[var(--review-red)]">
                Registre indisponible : {errorMessage(register.error)}
              </p>
            ) : registerRows.length === 0 ? (
              <p className="mt-3 text-sm text-[var(--review-dim)]">
                Aucune ligne au registre pour ce filtre.
              </p>
            ) : (
              <>
                <div className="mt-2 overflow-x-auto">
                  <table className="w-full min-w-[760px] border-collapse text-sm">
                    <thead>
                      <tr className="border-b-2 border-[var(--review-rule)] text-left text-[11px] font-bold uppercase tracking-wide text-[var(--review-dim)]">
                        <th className="py-2 pr-3">Date</th>
                        <th className="py-2 pr-3">Tiers / référence</th>
                        <th className="py-2 pr-3 text-right">Base HT</th>
                        <th className="py-2 pr-3">Taux</th>
                        <th className="py-2 pr-3 text-right">TVA</th>
                        <th className="py-2 pr-3">Sens</th>
                        <th className="py-2">Compte / vérifié</th>
                      </tr>
                    </thead>
                    <tbody>
                      {registerRows.map((row) => (
                        <tr
                          key={row.id}
                          className="border-b border-[var(--review-rule)]"
                        >
                          <td className="whitespace-nowrap py-2 pr-3 tabular-nums">
                            {row.entry_date}
                          </td>
                          <td className="py-2 pr-3">
                            {row.third_party_name ?? "—"}
                            <span className="block text-xs text-[var(--review-dim)]">
                              {row.invoice_reference ?? row.description}
                            </span>
                          </td>
                          <td className="py-2 pr-3 text-right">
                            {row.base_xof === null ? (
                              "—"
                            ) : (
                              <Amount value={row.base_xof} />
                            )}
                          </td>
                          <td className="py-2 pr-3">
                            {row.unknown_rule ? (
                              <span className="font-bold text-[var(--review-red)]">
                                règle inconnue
                              </span>
                            ) : (
                              formatRateBp(row.rate_bp)
                            )}
                          </td>
                          <td className="py-2 pr-3 text-right font-bold">
                            <Amount value={row.amount_xof} />
                          </td>
                          <td className="py-2 pr-3">
                            {row.direction === "COLLECTED"
                              ? "Collectée"
                              : "Déductible"}
                          </td>
                          <td className="py-2">
                            {row.account_code}
                            <span className="block text-xs text-[var(--review-dim)]">
                              {row.verified ? "vérifié" : "à vérifier"}
                            </span>
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
                {register.hasNextPage ? (
                  <Button
                    type="button"
                    variant="outline"
                    className="mt-3"
                    disabled={register.isFetchingNextPage}
                    onClick={() => void register.fetchNextPage()}
                  >
                    {register.isFetchingNextPage
                      ? "Chargement…"
                      : "Charger la suite du registre"}
                  </Button>
                ) : null}
              </>
            )}
          </section>

          <section
            aria-label="Dépôt de la déclaration"
            className="rounded-xl bg-[var(--review-panel)] p-4 shadow-sm print:hidden"
          >
            <h2 className="text-sm font-bold uppercase tracking-wide text-[var(--review-dim)]">
              Dépôt (manuel, portail OTR)
            </h2>
            {actionError ? (
              <p
                role="alert"
                className="mt-2 rounded-lg bg-[var(--review-red-bg)] px-3 py-2 text-sm font-bold text-[var(--review-red)]"
              >
                {actionError}
              </p>
            ) : null}
            {latestFiling ? (
              <div className="mt-2 grid gap-3 text-sm">
                <p>
                  Déposée le <strong>{latestFiling.filed_at}</strong> par{" "}
                  <strong>{latestFiling.filed_by}</strong>
                  {latestFiling.reference
                    ? ` · référence ${latestFiling.reference}`
                    : ""}
                  {latestFiling.note ? ` · ${latestFiling.note}` : ""}. Totaux
                  déposés : nette due{" "}
                  <Amount value={latestFiling.totals.net_due_xof} />, crédit à
                  reporter{" "}
                  <Amount value={latestFiling.totals.credit_to_carry_xof} />.
                </p>
                {latestFiling.drift.has_drift ? (
                  <div
                    role="alert"
                    className="rounded-lg bg-[var(--review-red-bg)] px-3 py-2 text-[var(--review-red)]"
                  >
                    <p className="font-bold">
                      Écart depuis le dépôt du {latestFiling.filed_at} : les
                      chiffres du mois ont changé (réouverture puis
                      correction).
                    </p>
                    <ul className="mt-1 list-disc pl-5">
                      {latestFiling.drift.differences.map((difference) => (
                        <li key={difference.field}>
                          {driftFieldLabel(difference.field)} : déposé{" "}
                          <Amount value={difference.filed_xof} />, recalculé{" "}
                          <Amount value={difference.current_xof} /> (écart{" "}
                          {difference.gap_xof === null ? (
                            "—"
                          ) : (
                            <Amount value={difference.gap_xof} />
                          )}
                          )
                        </li>
                      ))}
                    </ul>
                  </div>
                ) : (
                  <p className="text-[var(--review-dim)]">
                    Aucun écart : les totaux recalculés sont ceux déposés.
                  </p>
                )}
                {canSettings ? (
                  <div className="flex flex-wrap items-end gap-3">
                    <label className="grid gap-1 text-[11px] font-bold text-[var(--review-dim)]">
                      Motif de révocation
                      <input
                        type="text"
                        aria-label="Motif de révocation du dépôt"
                        className="min-h-[38px] w-[280px] max-w-full rounded-md border border-[var(--review-rule)] bg-white px-2.5 py-1 text-sm font-medium text-[var(--review-ink)]"
                        value={revokeNote}
                        onChange={(event) => setRevokeNote(event.target.value)}
                      />
                    </label>
                    <Button
                      type="button"
                      variant="outline"
                      disabled={
                        revokeNote.trim() === "" ||
                        revoke.isPending ||
                        isRevokePending(latestFiling.id)
                      }
                      onClick={() => revoke.mutate(latestFiling.id)}
                    >
                      {revoke.isPending
                        ? "Révocation…"
                        : "Révoquer le dépôt"}
                    </Button>
                  </div>
                ) : (
                  <p className="text-[var(--review-dim)]">
                    Révocation réservée au droit Réglages (settings).
                  </p>
                )}
              </div>
            ) : (
              <div className="mt-2 grid gap-3 text-sm">
                <p className="text-[var(--review-dim)]">
                  {isFinal
                    ? "Déposez la déclaration sur le portail, puis enregistrez ici la date et la référence du dépôt. Rien n'est transmis par l'application."
                    : "Le dépôt ne s'enregistre que sur un mois clôturé : clôturez d'abord le mois dans Clôture."}
                </p>
                <div className="flex flex-wrap items-end gap-3">
                  <DateField
                    label="Date du dépôt"
                    required
                    labelClassName="text-[11px] font-bold text-[var(--review-dim)]"
                    inputClassName="min-h-[38px] w-[145px] rounded-md border border-[var(--review-rule)] bg-white px-2.5 py-1 text-sm font-medium text-[var(--review-ink)]"
                    value={filedAt}
                    onChange={setFiledAt}
                    onInvalidChange={setFiledAtInvalid}
                  />
                  <label className="grid gap-1 text-[11px] font-bold text-[var(--review-dim)]">
                    Référence du dépôt
                    <input
                      type="text"
                      aria-label="Référence du dépôt"
                      className="min-h-[38px] w-[220px] max-w-full rounded-md border border-[var(--review-rule)] bg-white px-2.5 py-1 text-sm font-medium text-[var(--review-ink)]"
                      value={reference}
                      onChange={(event) => setReference(event.target.value)}
                    />
                  </label>
                  <label className="grid gap-1 text-[11px] font-bold text-[var(--review-dim)]">
                    Note
                    <input
                      type="text"
                      aria-label="Note du dépôt"
                      className="min-h-[38px] w-[220px] max-w-full rounded-md border border-[var(--review-rule)] bg-white px-2.5 py-1 text-sm font-medium text-[var(--review-ink)]"
                      value={filingNote}
                      onChange={(event) => setFilingNote(event.target.value)}
                    />
                  </label>
                  <Button
                    type="button"
                    disabled={!isFinal || !canHitl || filedAtInvalid || filingBusy}
                    onClick={() => filing.mutate()}
                  >
                    {filingBusy
                      ? "Enregistrement…"
                      : "Enregistrer le dépôt"}
                  </Button>
                </div>
                {!canHitl ? (
                  <p className="text-[var(--review-dim)]">
                    Enregistrement réservé au droit Validation (hitl).
                  </p>
                ) : null}
              </div>
            )}
            {data.filings.length > 1 ? (
              <div className="mt-4 text-sm">
                <h3 className="font-bold text-[var(--review-ink)]">
                  Historique des dépôts
                </h3>
                <ul className="mt-1 grid gap-1 text-[var(--review-dim)]">
                  {data.filings.map((filingRow) => (
                    <li key={filingRow.id}>
                      {filingRow.filed_at} · {filingRow.filed_by}
                      {filingRow.reference
                        ? ` · ${filingRow.reference}`
                        : ""}
                      {filingRow.revoked_at
                        ? ` · révoqué par ${filingRow.revoked_by ?? ""} (${filingRow.revoke_note ?? ""})`
                        : " · actif"}
                    </li>
                  ))}
                </ul>
              </div>
            ) : null}
          </section>
        </>
      ) : null}
    </section>
  )
}
