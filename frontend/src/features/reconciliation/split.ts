// Split Mobile Money (issue #65) : les frais (6317) sont séparés du
// principal (55x) en lignes distinctes, jamais fusionnés (FRONTEND.md
// 0.2 #8, 5.B). La validation côté client reflète le contrat : frais
// entier positif, strictement inférieur au montant de la ligne.

import { parseXof } from "../../lib/money.ts"

export type FeeValidation =
  | { ok: true; feeAmount: string }
  | { ok: false; error: string }

/**
 * Valide la saisie des frais MM pour POST .../split.
 * `lineAmountXof` est le montant signé de la ligne de relevé.
 */
export function validateFeeAmount(
  lineAmountXof: string,
  feeInput: string,
): FeeValidation {
  const trimmed = feeInput.trim()
  let fee
  try {
    fee = parseXof(trimmed)
  } catch {
    return { ok: false, error: "Les frais doivent être un entier XOF" }
  }
  if (fee.lte(0)) {
    return { ok: false, error: "Les frais doivent être strictement positifs" }
  }
  let line
  try {
    line = parseXof(lineAmountXof).abs()
  } catch {
    return { ok: false, error: "Montant de ligne invalide" }
  }
  if (fee.gte(line)) {
    return {
      ok: false,
      error: "Les frais doivent être inférieurs au montant de la ligne",
    }
  }
  return { ok: true, feeAmount: fee.toFixed(0) }
}
