// Écran Retenues TG (#192) : récapitulatif mensuel art. 98/99,
// export CSV identique à l'écran, attestation de retenue
// imprimable par fournisseur/période, annexe nominative 20 %
// art. 99, et marquage cabinet des tiers (résidence/assujetti).
// Navigation unique #185 : cette page vit dans l'en-tête commun.

import { useMemo, useState } from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { useTenant } from "@/api/tenant"
import { formatXof } from "@/lib/money"
import {
  downloadWithholdingsCsv,
  formatRateBp,
  loadAttestation,
  loadThirdParties,
  loadWithholdings,
  patchThirdPartyMarking,
  type ThirdPartyMarking,
} from "./withholding"

function currentMonth(): string {
  const now = new Date()
  return `${now.getFullYear()}-${String(now.getMonth() + 1).padStart(2, "0")}`
}

function monthBounds(month: string): { from: string; to: string } {
  const [year, m] = month.split("-").map(Number)
  const last = new Date(year, m, 0).getDate()
  return {
    from: `${month}-01`,
    to: `${month}-${String(last).padStart(2, "0")}`,
  }
}

function triStateLabel(value: boolean | null, yes: string, no: string) {
  return value === null ? "Inconnu" : value ? yes : no
}

function MarkingRow({
  tenantId,
  thirdParty,
}: {
  tenantId: string
  thirdParty: ThirdPartyMarking
}) {
  const queryClient = useQueryClient()
  const patch = useMutation({
    mutationFn: (body: {
      is_resident?: boolean | null
      withholding_subject?: boolean | null
    }) => patchThirdPartyMarking(tenantId, thirdParty.id, body),
    onSuccess: () =>
      queryClient.invalidateQueries({ queryKey: ["third-parties", tenantId] }),
  })
  const select = (
    label: string,
    value: boolean | null,
    yes: string,
    no: string,
    onChange: (value: boolean | null) => void,
  ) => (
    <label className="grid gap-1 text-xs">
      {label}
      <select
        className="rounded-md border bg-background px-2 py-1.5 text-sm"
        disabled={patch.isPending}
        value={value === null ? "" : String(value)}
        onChange={(event) =>
          onChange(
            event.target.value === "" ? null : event.target.value === "true",
          )
        }
      >
        <option value="">Inconnu</option>
        <option value="true">{yes}</option>
        <option value="false">{no}</option>
      </select>
    </label>
  )
  return (
    <li className="grid items-end gap-2 rounded-md border p-3 sm:grid-cols-[1fr_auto_auto]">
      <span className="text-sm">
        <span className="font-semibold">{thirdParty.name}</span>
        {thirdParty.tax_id ? (
          <span className="text-muted-foreground"> · NIF {thirdParty.tax_id}</span>
        ) : (
          <span className="text-muted-foreground"> · sans NIF</span>
        )}
        <span className="block text-xs text-muted-foreground">
          {triStateLabel(thirdParty.is_resident, "Résident", "Non-résident")} ·{" "}
          {triStateLabel(
            thirdParty.withholding_subject,
            "Assujetti à la retenue",
            "Non assujetti",
          )}
        </span>
        {patch.isError ? (
          <span role="alert" className="text-xs text-destructive">
            Marquage impossible (droit hitl requis ?).
          </span>
        ) : null}
      </span>
      {select("Résidence", thirdParty.is_resident, "Résident", "Non-résident", (v) =>
        patch.mutate({ is_resident: v }),
      )}
      {select(
        "Retenue à la source",
        thirdParty.withholding_subject,
        "Assujetti",
        "Non assujetti",
        (v) => patch.mutate({ withholding_subject: v }),
      )}
    </li>
  )
}

export default function WithholdingsPage() {
  const tenant = useTenant()
  const tenantId = tenant.tenantId ?? ""
  const [month, setMonth] = useState(currentMonth())
  const { from, to } = useMemo(() => monthBounds(month), [month])
  const [supplierId, setSupplierId] = useState("")
  const [csvError, setCsvError] = useState<string | null>(null)

  const recap = useQuery({
    queryKey: ["withholdings", tenantId, from, to],
    enabled: tenantId !== "",
    queryFn: ({ signal }) => loadWithholdings(tenantId, from, to, signal),
  })
  const thirdParties = useQuery({
    queryKey: ["third-parties", tenantId],
    enabled: tenantId !== "",
    queryFn: ({ signal }) => loadThirdParties(tenantId, signal),
  })
  const suppliers = (thirdParties.data ?? []).filter(
    (thirdParty) => thirdParty.kind === "SUPPLIER",
  )
  const attestation = useQuery({
    queryKey: ["withholding-attestation", tenantId, supplierId, from, to],
    enabled: tenantId !== "" && supplierId !== "",
    queryFn: ({ signal }) =>
      loadAttestation(tenantId, supplierId, from, to, signal),
  })

  return (
    <div className="space-y-6">
      <div className="flex flex-wrap items-end gap-3">
        <div>
          <h1 className="font-serif text-3xl">Retenues à la source — Togo</h1>
          <p className="mt-1 text-sm text-muted-foreground">
            Art. 99 LPF (prestataires résidents, reversement au plus tard le
            15 du mois suivant) et art. 98 LPF (non-résidents, versement
            dans le mois suivant). Compte collectif 447, règles du pack
            pays. Seules les retenues comptabilisées (POSTED) paraissent,
            extournes déduites.
          </p>
        </div>
        <label className="ml-auto grid gap-1 text-xs">
          Mois
          <input
            type="month"
            className="rounded-md border bg-background px-2 py-1.5 text-sm"
            value={month}
            onChange={(event) => setMonth(event.target.value || currentMonth())}
          />
        </label>
        <button
          type="button"
          className="rounded-lg border px-4 py-2 text-sm font-semibold"
          onClick={() => {
            setCsvError(null)
            downloadWithholdingsCsv(tenantId, from, to).catch(() =>
              setCsvError("Export CSV impossible."),
            )
          }}
        >
          Exporter le CSV
        </button>
      </div>
      {csvError ? (
        <p role="alert" className="text-sm text-destructive">
          {csvError}
        </p>
      ) : null}

      <section aria-label="Récapitulatif mensuel" className="rounded-lg border bg-white p-4">
        <h2 className="font-semibold">Récapitulatif du mois</h2>
        {recap.isLoading ? <p role="status">Chargement…</p> : null}
        {recap.isError ? (
          <p role="alert" className="text-sm text-destructive">
            Récapitulatif indisponible.
          </p>
        ) : null}
        {recap.data && recap.data.months.length === 0 ? (
          <p className="mt-2 text-sm text-muted-foreground">
            Aucune retenue comptabilisée sur ce mois.
          </p>
        ) : null}
        {recap.data && recap.data.months.length > 0 ? (
          <>
            <div className="overflow-x-auto"><table className="mt-3 w-full text-left text-sm [&_td]:whitespace-nowrap [&_th]:whitespace-nowrap">
              <thead>
                <tr className="border-b text-xs text-muted-foreground">
                  <th className="py-1 pr-2">Nature</th>
                  <th className="py-1 pr-2">Assiette HT</th>
                  <th className="py-1 pr-2">Total retenu</th>
                  <th className="py-1">Échéance de reversement</th>
                </tr>
              </thead>
              <tbody>
                {recap.data.months.map((row) => (
                  <tr key={`${row.month}-${row.nature}`} className="border-b">
                    <td className="py-1.5 pr-2">
                      Art. {row.article} LPF
                      {row.nature === "ART98" ? " (non-résidents)" : " (résidents)"}
                    </td>
                    <td className="py-1.5 pr-2">{formatXof(row.base_xof)}</td>
                    <td className="py-1.5 pr-2 font-semibold">
                      {formatXof(row.total_xof)}
                    </td>
                    <td className="py-1.5">{row.deadline}</td>
                  </tr>
                ))}
              </tbody>
            </table></div>
            <h3 className="mt-4 font-semibold">Détail par fournisseur</h3>
            <div className="overflow-x-auto"><table className="mt-2 w-full text-left text-sm [&_td]:whitespace-nowrap [&_th]:whitespace-nowrap">
              <thead>
                <tr className="border-b text-xs text-muted-foreground">
                  <th className="py-1 pr-2">Fournisseur</th>
                  <th className="py-1 pr-2">Article</th>
                  <th className="py-1 pr-2">Taux</th>
                  <th className="py-1 pr-2">Assiette HT</th>
                  <th className="py-1 pr-2">Retenue</th>
                  <th className="py-1">Échéance</th>
                </tr>
              </thead>
              <tbody>
                {recap.data.suppliers.map((row, index) => (
                  <tr key={index} className="border-b">
                    <td className="py-1.5 pr-2">
                      {row.supplier_name}
                      {row.annexe_nominative_required ? (
                        <span className="block text-xs text-muted-foreground">
                          Annexe nominative obligatoire
                        </span>
                      ) : null}
                    </td>
                    <td className="py-1.5 pr-2">Art. {row.article}</td>
                    <td className="py-1.5 pr-2">{formatRateBp(row.rate_bp)}</td>
                    <td className="py-1.5 pr-2">{formatXof(row.base_xof)}</td>
                    <td className="py-1.5 pr-2 font-semibold">
                      {formatXof(row.amount_xof)}
                    </td>
                    <td className="py-1.5">{row.deadline}</td>
                  </tr>
                ))}
              </tbody>
            </table></div>
            <p className="mt-3 text-sm">
              Total du mois :{" "}
              <span className="font-bold">{formatXof(recap.data.total_xof)}</span>
            </p>
          </>
        ) : null}
      </section>

      <section aria-label="Attestation de retenue" className="rounded-lg border bg-white p-4">
        <h2 className="font-semibold">Attestation de retenue</h2>
        <label className="mt-2 grid max-w-md gap-1 text-xs">
          Fournisseur
          <select
            className="rounded-md border bg-background px-2 py-1.5 text-sm"
            value={supplierId}
            onChange={(event) => setSupplierId(event.target.value)}
          >
            <option value="">Choisir un fournisseur…</option>
            {suppliers.map((supplier) => (
              <option key={supplier.id} value={supplier.id}>
                {supplier.name}
              </option>
            ))}
          </select>
        </label>
        {attestation.data ? (
          <div className="mt-4 space-y-3">
            <article
              aria-label="Document imprimable"
              className="rounded-md border p-5 print:border-0"
            >
              <h3 className="font-serif text-xl">Attestation de retenue à la source</h3>
              <p className="mt-2 text-sm">
                Cabinet : {attestation.data.cabinet_name ?? tenantId}
                {attestation.data.cabinet_tax_id
                  ? ` (NIF ${attestation.data.cabinet_tax_id})`
                  : ""}
                {attestation.data.cabinet_legal_address ? (
                  <>
                    <br />
                    Adresse : {attestation.data.cabinet_legal_address}
                  </>
                ) : null}
                <br />
                Prestataire : {attestation.data.supplier.name}
                {attestation.data.supplier.tax_id
                  ? ` (NIF ${attestation.data.supplier.tax_id})`
                  : ""}
                <br />
                Période : du {attestation.data.from} au {attestation.data.to}
              </p>
              {attestation.data.lines.length === 0 ? (
                <p className="mt-2 text-sm text-muted-foreground">
                  Aucune retenue comptabilisée pour ce fournisseur sur la
                  période.
                </p>
              ) : (
                <div className="overflow-x-auto"><table className="mt-3 w-full text-left text-sm [&_td]:whitespace-nowrap [&_th]:whitespace-nowrap">
                  <thead>
                    <tr className="border-b text-xs text-muted-foreground">
                      <th className="py-1 pr-2">Référence</th>
                      <th className="py-1 pr-2">Taux</th>
                      <th className="py-1 pr-2">Assiette HT</th>
                      <th className="py-1 pr-2">Retenue</th>
                      <th className="py-1">Reversement au plus tard le</th>
                    </tr>
                  </thead>
                  <tbody>
                    {attestation.data.lines.map((line, index) => (
                      <tr key={index} className="border-b">
                        <td className="py-1.5 pr-2">{line.article_reference}</td>
                        <td className="py-1.5 pr-2">{formatRateBp(line.rate_bp)}</td>
                        <td className="py-1.5 pr-2">{formatXof(line.base_xof)}</td>
                        <td className="py-1.5 pr-2 font-semibold">
                          {formatXof(line.amount_xof)}
                        </td>
                        <td className="py-1.5">{line.remittance_deadline}</td>
                      </tr>
                    ))}
                  </tbody>
                </table></div>
              )}
              <p className="mt-3 text-sm">
                Total retenu :{" "}
                <span className="font-bold">
                  {formatXof(attestation.data.total_amount_xof)}
                </span>{" "}
                sur une assiette de {formatXof(attestation.data.total_base_xof)}.
              </p>
            </article>
            {attestation.data.annexe_nominative.length > 0 ? (
              <div>
                <h3 className="font-semibold">
                  Annexe nominative (20 % art. 99, sans NIF ni attestation)
                </h3>
                <div className="overflow-x-auto"><table className="mt-2 w-full text-left text-sm [&_td]:whitespace-nowrap [&_th]:whitespace-nowrap">
                  <thead>
                    <tr className="border-b text-xs text-muted-foreground">
                      <th className="py-1 pr-2">Date</th>
                      <th className="py-1 pr-2">Prestataire</th>
                      <th className="py-1 pr-2">Assiette HT</th>
                      <th className="py-1 pr-2">Taux</th>
                      <th className="py-1">Retenue</th>
                    </tr>
                  </thead>
                  <tbody>
                    {attestation.data.annexe_nominative.map((row) => (
                      <tr key={row.entry_id} className="border-b">
                        <td className="py-1.5 pr-2">{row.entry_date}</td>
                        <td className="py-1.5 pr-2">{row.supplier_name}</td>
                        <td className="py-1.5 pr-2">{formatXof(row.base_xof)}</td>
                        <td className="py-1.5 pr-2">{formatRateBp(row.rate_bp)}</td>
                        <td className="py-1.5 font-semibold">
                          {formatXof(row.amount_xof)}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table></div>
              </div>
            ) : null}
            <button
              type="button"
              className="rounded-lg border px-4 py-2 text-sm font-semibold print:hidden"
              onClick={() => window.print()}
            >
              Imprimer l'attestation
            </button>
          </div>
        ) : null}
      </section>

      <section aria-label="Marquage des tiers" className="rounded-lg border bg-white p-4">
        <h2 className="font-semibold">Prestataires : résidence et assujettissement</h2>
        <p className="mt-1 text-sm text-muted-foreground">
          Saisis par le cabinet, jamais déduits par l'IA. Inconnu = aucune
          retenue proposée, motif explicite en revue.
        </p>
        {thirdParties.isLoading ? <p role="status">Chargement…</p> : null}
        <ul className="mt-3 space-y-2">
          {suppliers.map((supplier) => (
            <MarkingRow key={supplier.id} tenantId={tenantId} thirdParty={supplier} />
          ))}
        </ul>
      </section>
    </div>
  )
}
