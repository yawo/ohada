// Onglet « Balance âgée » des États (#202) : clients ou
// fournisseurs, date d'arrêté, tranches serveur, échéances
// manquantes signalées, lignes sans tiers, règlements non
// affectés, CSV serveur et drill-down vers la fiche tiers.
// Table desktop, cartes mobile (totaux jamais rognés à 320 px).

import { Link } from "react-router-dom"
import {
  frDate,
  xof,
  type AgedBalance,
  type AgedKind,
  type AgedRow,
  type AgedTranches,
  type AgedWithoutThirdParty,
} from "./lettrage"

const NBSP = "\u00a0"

function amount(value: string): string {
  return xof(value).replace(`${NBSP}XOF`, "")
}

const TRANCHES: Array<{ key: keyof AgedTranches; label: string }> = [
  { key: "not_due_xof", label: "Non échu" },
  { key: "days_1_30_xof", label: "1–30 j" },
  { key: "days_31_60_xof", label: "31–60 j" },
  { key: "days_61_90_xof", label: "61–90 j" },
  { key: "over_90_xof", label: "+90 j" },
]

function MissingDue({
  count,
  amountXof,
}: {
  count: number
  amountXof: string
}) {
  if (!count) return null
  return (
    <span className="mt-1 inline-block rounded-full bg-[var(--review-amber-bg)] px-2.5 py-0.5 text-[11.5px] font-bold text-[var(--review-gold-ink)]">
      {count} échéance{count > 1 ? "s" : ""} manquante{count > 1 ? "s" : ""} ·{" "}
      {xof(amountXof)}
    </span>
  )
}

function RowCard({ row }: { row: AgedRow }) {
  return (
    <li className="rounded-lg border border-[var(--review-rule)] px-3.5 py-3">
      <div className="flex flex-wrap items-baseline gap-x-3 gap-y-1">
        <Link
          to={`/tiers?tiers=${encodeURIComponent(row.third_party_id)}`}
          className="min-w-0 flex-1 font-bold text-[var(--review-pine)] underline-offset-2 [overflow-wrap:anywhere] hover:underline focus-visible:outline-2 focus-visible:outline-[#a77823]"
        >
          {row.third_party_name}
        </Link>
        <span className="text-[12.5px] text-[var(--review-dim)]">
          compte {row.account_code}
        </span>
        <span className="font-extrabold tabular-nums">{xof(row.total_xof)}</span>
      </div>
      <MissingDue
        count={row.missing_due_date_count}
        amountXof={row.missing_due_date_xof}
      />
      <dl className="mt-2 grid grid-cols-2 gap-x-4 gap-y-1 text-[13px] min-[420px]:grid-cols-3">
        {TRANCHES.map((tranche) => (
          <div key={tranche.key} className="flex items-baseline justify-between gap-2">
            <dt className="text-[var(--review-dim)]">{tranche.label}</dt>
            <dd className="font-semibold tabular-nums">{amount(row[tranche.key])}</dd>
          </div>
        ))}
      </dl>
    </li>
  )
}

function WithoutCard({ row }: { row: AgedWithoutThirdParty }) {
  return (
    <li className="rounded-lg border border-dashed border-[var(--review-rule)] px-3.5 py-3">
      <div className="flex flex-wrap items-baseline gap-x-3 gap-y-1">
        <span className="min-w-0 flex-1 font-bold">Sans tiers rattaché</span>
        <span className="text-[12.5px] text-[var(--review-dim)]">
          compte {row.account_code}
        </span>
        <span className="font-extrabold tabular-nums">{xof(row.total_xof)}</span>
      </div>
      <MissingDue
        count={row.missing_due_date_count}
        amountXof={row.missing_due_date_xof}
      />
      <dl className="mt-2 grid grid-cols-2 gap-x-4 gap-y-1 text-[13px] min-[420px]:grid-cols-3">
        {TRANCHES.map((tranche) => (
          <div key={tranche.key} className="flex items-baseline justify-between gap-2">
            <dt className="text-[var(--review-dim)]">{tranche.label}</dt>
            <dd className="font-semibold tabular-nums">{amount(row[tranche.key])}</dd>
          </div>
        ))}
      </dl>
    </li>
  )
}


type AgedTotals = { tranches: AgedTranches; total_xof: string }

function TotalCard({ label, totals }: { label: string; totals: AgedTotals }) {
  return (
    <li className="rounded-lg bg-[#faf6f2] px-3.5 py-3">
      <div className="flex items-baseline justify-between gap-3">
        <span className="font-extrabold">{label}</span>
        <span className="font-extrabold tabular-nums">{xof(totals.total_xof)}</span>
      </div>
      <dl className="mt-2 grid grid-cols-2 gap-x-4 gap-y-1 text-[13px] min-[420px]:grid-cols-3">
        {TRANCHES.map((tranche) => (
          <div
            key={tranche.key}
            className="flex items-baseline justify-between gap-2"
          >
            <dt className="text-[var(--review-dim)]">{tranche.label}</dt>
            <dd className="font-semibold tabular-nums">
              {amount(totals.tranches[tranche.key])}
            </dd>
          </div>
        ))}
      </dl>
    </li>
  )
}

function TotalRow({ label, totals }: { label: string; totals: AgedTotals }) {
  return (
    <tr className="border-t-2 border-[var(--review-rule)] font-bold">
      <td className="py-2 pr-3" colSpan={2}>
        {label}
      </td>
      {TRANCHES.map((tranche) => (
        <td
          key={tranche.key}
          className="whitespace-nowrap py-2 pr-3 text-right tabular-nums"
        >
          {amount(totals.tranches[tranche.key])}
        </td>
      ))}
      <td className="whitespace-nowrap py-2 text-right tabular-nums">
        {amount(totals.total_xof)}
      </td>
    </tr>
  )
}

function SectionTitle({ children }: { children: string }) {
  return (
    <li className="pt-1 text-[11px] font-bold uppercase tracking-wide text-[var(--review-dim)]">
      {children}
    </li>
  )
}

export default function AgedBalanceTab({
  report,
  kind,
}: {
  report: AgedBalance
  kind: AgedKind
}) {
  const kindLabel = kind === "CUSTOMER" ? "clients" : "fournisseurs"
  const empty =
    report.rows.length === 0 && report.without_third_party.length === 0
  return (
    <div className="grid gap-4">
      <p className="text-sm text-[var(--review-dim)]">
        Postes ouverts {kindLabel} arrêtés au {frDate(report.as_of)} : tranches
        d'ancienneté calculées par le serveur depuis l'échéance (à défaut,
        échéance manquante signalée, jamais inventée). Cliquez un tiers pour
        ouvrir sa fiche et lettrer.
      </p>
      {report.unallocated_settlements_xof &&
      report.unallocated_settlements_xof !== "0" ? (
        <p className="rounded-lg bg-[var(--review-sand)] px-3.5 py-3 text-sm">
          <span className="font-bold">Règlements non affectés : </span>
          <span className="tabular-nums">
            {xof(report.unallocated_settlements_xof)}
          </span>{" "}
          en attente de lettrage sur les fiches tiers.
        </p>
      ) : null}
      {empty ? (
        <div className="rounded-lg bg-[var(--review-sand)] px-4 py-6 text-center">
          <p className="font-bold">Aucun poste ouvert {kindLabel}</p>
          <p className="mt-1 text-sm text-[var(--review-dim)]">
            Rien à recouvrer ni à payer à cette date d'arrêté : toutes les
            factures sont lettrées ou aucune n'est comptabilisée.
          </p>
        </div>
      ) : (
        <>
          {/* Mobile : cartes, aucun total rogné. */}
          <ul className="grid gap-3 md:hidden">
            <SectionTitle>
              {kind === "CUSTOMER" ? "Clients" : "Fournisseurs"}
            </SectionTitle>
            {report.rows.map((row) => (
              <RowCard key={`${row.third_party_id}-${row.account_code}`} row={row} />
            ))}
            <TotalCard label="Total tiers" totals={report.totals} />
            {report.without_third_party.length > 0 ? (
              <>
                <SectionTitle>Lignes sans tiers</SectionTitle>
                {report.without_third_party.length > 0 ? (
                  <tr className="border-b border-[var(--review-rule)]">
                    <td
                      colSpan={8}
                      className="pb-1 pt-4 text-[11px] font-bold uppercase tracking-wide text-[var(--review-dim)]"
                    >
                      Lignes sans tiers
                    </td>
                  </tr>
                ) : null}
                {report.without_third_party.map((row, index) => (
                  <WithoutCard key={`${row.account_code}-${index}`} row={row} />
                ))}
                <TotalCard label="Total sans tiers" totals={report.without_totals} />
              </>
            ) : null}
          </ul>

          {/* Desktop : table complète. */}
          <div className="hidden overflow-x-auto md:block">
            <table className="w-full min-w-[820px] border-collapse text-sm">
              <thead>
                <tr className="border-b-2 border-[var(--review-rule)] text-left text-[11px] font-bold uppercase tracking-wide text-[var(--review-dim)]">
                  <th className="py-2 pr-3">
                    {kind === "CUSTOMER" ? "Client" : "Fournisseur"}
                  </th>
                  <th className="py-2 pr-3">Compte</th>
                  {TRANCHES.map((tranche) => (
                    <th key={tranche.key} className="py-2 pr-3 text-right">
                      {tranche.label} (XOF)
                    </th>
                  ))}
                  <th className="py-2 text-right">Total (XOF)</th>
                </tr>
              </thead>
              <tbody>
                {report.rows.map((row) => (
                  <tr
                    key={`${row.third_party_id}-${row.account_code}`}
                    className="border-b border-[var(--review-rule)]"
                  >
                    <td className="py-2 pr-3">
                      <Link
                        to={`/tiers?tiers=${encodeURIComponent(row.third_party_id)}`}
                        className="font-bold text-[var(--review-pine)] underline-offset-2 [overflow-wrap:anywhere] hover:underline focus-visible:outline-2 focus-visible:outline-[#a77823]"
                      >
                        {row.third_party_name}
                      </Link>
                      <span className="block">
                        <MissingDue
                          count={row.missing_due_date_count}
                          amountXof={row.missing_due_date_xof}
                        />
                      </span>
                    </td>
                    <td className="py-2 pr-3 tabular-nums">{row.account_code}</td>
                    {TRANCHES.map((tranche) => (
                      <td
                        key={tranche.key}
                        className="whitespace-nowrap py-2 pr-3 text-right tabular-nums"
                      >
                        {amount(row[tranche.key])}
                      </td>
                    ))}
                    <td className="whitespace-nowrap py-2 text-right font-bold tabular-nums">
                      {amount(row.total_xof)}
                    </td>
                  </tr>
                ))}
                {report.without_third_party.length > 0 ? (
                  <tr className="border-b border-[var(--review-rule)]">
                    <td
                      colSpan={8}
                      className="pb-1 pt-4 text-[11px] font-bold uppercase tracking-wide text-[var(--review-dim)]"
                    >
                      Lignes sans tiers
                    </td>
                  </tr>
                ) : null}
                {report.without_third_party.map((row, index) => (
                  <tr
                    key={`sans-tiers-${row.account_code}-${index}`}
                    className="border-b border-dashed border-[var(--review-rule)] text-[var(--review-dim)]"
                  >
                    <td className="py-2 pr-3">
                      <span className="font-bold">Sans tiers rattaché</span>
                      <span className="block">
                        <MissingDue
                          count={row.missing_due_date_count}
                          amountXof={row.missing_due_date_xof}
                        />
                      </span>
                    </td>
                    <td className="py-2 pr-3 tabular-nums">{row.account_code}</td>
                    {TRANCHES.map((tranche) => (
                      <td
                        key={tranche.key}
                        className="whitespace-nowrap py-2 pr-3 text-right tabular-nums"
                      >
                        {amount(row[tranche.key])}
                      </td>
                    ))}
                    <td className="whitespace-nowrap py-2 text-right font-bold tabular-nums">
                      {amount(row.total_xof)}
                    </td>
                  </tr>
                ))}
              </tbody>
              <tfoot>
                <TotalRow label="Total tiers" totals={report.totals} />
                {report.without_third_party.length > 0 ? (
                  <TotalRow label="Total sans tiers" totals={report.without_totals} />
                ) : null}
              </tfoot>
            </table>
          </div>
        </>
      )}
    </div>
  )
}
