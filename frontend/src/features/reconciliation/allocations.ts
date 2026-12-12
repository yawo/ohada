// Repartition d'une ligne (#81) : le montant importe est ventile sur
// plusieurs ecritures POSTED via POST .../allocations. La ligne importee
// n'est jamais modifiee : ni son montant, ni son libelle — la repartition
// vit dans statement_line_allocations, la ligne passe a MATCHED.
// Frais seuls : sans ventilation, les frais sont saisis seuls, le principal
// reste a rapprocher et la ligne garde son statut (UNMATCHED).
// Frais deja separes : au plus une ligne de frais par ligne source (409 cote
// serveur) ; le principal a rapprocher est alors le montant de la ligne moins
// les frais separes, pas le montant complet.
// Ne pas confondre avec POST .../split (frais Mobile Money, #65, voir
// split.ts), qui lui modifie le montant importe : le bouton Split de
// l'ecran de rapprochement n'appelle plus cette ancienne route.

import Decimal from "decimal.js"
import { api, callApi, type ApiClient } from "../../api/client.ts"
import { parseXof } from "../../lib/money.ts"
import { listJournalEntries } from "../ledger/entries.ts"
import { validateFeeAmount } from "./split.ts"

export type AllocationInput = { entryId: string; amount: string }

export type AllocationsValidation =
  | { ok: true; allocations: Array<{ entry_id: string; amount_xof: string }>; fee_amount?: string }
  | { ok: false; error: string }

/**
 * Valide la saisie de repartition pour POST .../allocations.
 * `lineAmountXof` est le montant signe de la ligne de releve.
 * `separatedFeesXof` est le total signe des frais deja separes pour cette
 * ligne (GET .../allocations, `fees_xof`, "0" si aucun) : le principal a
 * rapprocher est alors le montant de la ligne moins ces frais, et de
 * nouveaux frais sont refuses.
 * Au moins deux parties au total (ventilations et/ou frais Wave) : sans frais,
 * au moins deux ventilations non nulles qui somment exactement au montant de
 * la ligne ; avec frais, les ventilations somment au principal (ligne moins
 * frais), chaque ventilation gardant le sens de la ligne (i64, 0 decimales).
 * Frais seuls : sans ventilation, `feeInput` suffit — le principal reste a
 * rapprocher, la ligne garde son statut. `feeInput` est le montant brut des
 * frais saisi ("" = pas de frais) ; sa validation reprend le contrat de
 * POST .../split (voir split.ts).
 */
export function validateAllocations(
  lineAmountXof: string,
  inputs: AllocationInput[],
  feeInput = "",
  separatedFeesXof = "0",
): AllocationsValidation {
  let line: Decimal
  try {
    line = parseXof(lineAmountXof)
  } catch {
    return { ok: false, error: "Montant de ligne invalide" }
  }
  let feeAmount: string | undefined
  let separated: Decimal
  try {
    separated = parseXof(separatedFeesXof)
  } catch {
    return { ok: false, error: "Frais déjà séparés invalides" }
  }
  if (!separated.isZero() && separated.isNegative() !== line.isNegative()) {
    return { ok: false, error: "Frais déjà séparés invalides" }
  }
  let principal = line.minus(separated)
  const trimmedFee = feeInput.trim()
  if (trimmedFee !== "") {
    if (!separated.isZero()) {
      return { ok: false, error: "Frais déjà séparés pour cette ligne" }
    }
    const feeResult = validateFeeAmount(lineAmountXof, trimmedFee)
    if (!feeResult.ok) return feeResult
    feeAmount = feeResult.feeAmount
    const feeSigned = line.isNegative()
      ? new Decimal(feeAmount).negated()
      : new Decimal(feeAmount)
    principal = principal.minus(feeSigned)
  }
  const seen = new Set<string>()
  const allocations: Array<{ entry_id: string; amount_xof: string }> = []
  let total = new Decimal(0)
  for (const input of inputs) {
    const trimmed = input.amount.trim()
    if (trimmed === "") continue
    if (seen.has(input.entryId)) {
      return { ok: false, error: "Une écriture ne peut pas être ventilée deux fois" }
    }
    seen.add(input.entryId)
    let amount: Decimal
    try {
      amount = parseXof(trimmed)
    } catch {
      return { ok: false, error: "Les montants doivent être des entiers XOF" }
    }
    if (amount.isZero()) {
      return { ok: false, error: "Les ventilations doivent être non nulles" }
    }
    if (amount.isNegative() !== line.isNegative()) {
      return { ok: false, error: "Les ventilations doivent garder le sens de la ligne" }
    }
    total = total.plus(amount)
    allocations.push({ entry_id: input.entryId, amount_xof: amount.toFixed(0) })
  }
  // Frais seuls : sans ventilation, les frais suffisent — le principal
  // reste a rapprocher ensuite, la ligne garde son statut.
  const feeOnly = allocations.length === 0 && feeAmount !== undefined
  // Des frais deja separes comptent comme une partie : une seule ventilation
  // du principal net suffit alors.
  const parts = allocations.length + (feeAmount === undefined ? 0 : 1) + (separated.isZero() ? 0 : 1)
  if (!feeOnly && parts < 2) {
    return { ok: false, error: "Au moins deux écritures sont nécessaires pour répartir" }
  }
  if (!feeOnly && !total.equals(principal)) {
    return {
      ok: false,
      error:
        !separated.isZero()
          ? "La somme des ventilations doit égaler exactement le principal net des frais déjà séparés"
          : feeAmount === undefined
            ? "La somme des ventilations doit égaler exactement le montant de la ligne"
            : "La somme des ventilations + les frais doit égaler exactement le montant de la ligne",
    }
  }
  return { ok: true, allocations, ...(feeAmount === undefined ? {} : { fee_amount: feeAmount }) }
}

/** POST .../allocations : ventile le montant de la ligne (scope hitl). */
export function allocateStatementLine(
  tenantId: string,
  lineId: string,
  allocations: Array<{ entry_id: string; amount_xof: string }>,
  feeAmount?: string,
  signal?: AbortSignal,
  client: ApiClient = api(),
) {
  return callApi(
    client.POST("/tenants/{tenant_id}/statement-lines/{line_id}/allocations", {
      params: { path: { tenant_id: tenantId, line_id: lineId } },
      body: { allocations, ...(feeAmount === undefined ? {} : { fee_amount: feeAmount }) },
      signal,
    }),
  )
}

/** GET /tenants/{tenant_id}/journal-entries?status=POSTED : ecritures
 * choisies a la main quand la ligne n'a pas de suggestion (#81) — le
 * chargeur ledger existe deja, on ne fait que le nommer ici. */
export function loadPostedEntries(
  tenantId: string,
  signal?: AbortSignal,
  client: ApiClient = api(),
) {
  return listJournalEntries(tenantId, { status: "POSTED", limit: 50 }, signal, client)
}

/** GET .../allocations : ventilations enregistrees + montant de la ligne. */
export function loadStatementLineAllocations(
  tenantId: string,
  lineId: string,
  signal?: AbortSignal,
  client: ApiClient = api(),
) {
  return callApi(
    client.GET("/tenants/{tenant_id}/statement-lines/{line_id}/allocations", {
      params: { path: { tenant_id: tenantId, line_id: lineId } },
      signal,
    }),
  )
}
