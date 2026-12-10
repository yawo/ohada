import Decimal from "decimal.js"

// XOF est transmis sous forme de chaîne décimale entière signée (i64 côté API).
const XofDecimal = Decimal.clone({ precision: 40, rounding: Decimal.ROUND_HALF_UP })
const MIN_XOF = new XofDecimal("-9223372036854775808")
const MAX_XOF = new XofDecimal("9223372036854775807")
export const XOF_SCALE = 0

export function parseXof(value: string): Decimal {
  if (!/^-?[0-9]+$/.test(value) || value.trim() !== value) {
    throw new Error("Le montant XOF doit être une chaîne entière")
  }
  const amount = new XofDecimal(value)
  if (amount.lt(MIN_XOF) || amount.gt(MAX_XOF)) {
    throw new Error("Montant XOF hors limites")
  }
  return amount
}

// Utilitaire explicite de calcul. La sérialisation n'arrondit jamais en silence.
export function roundXof(value: Decimal): Decimal {
  return value.toDecimalPlaces(XOF_SCALE, Decimal.ROUND_HALF_UP)
}

export function serializeXof(value: Decimal): string {
  if (!value.isInteger() || value.lt(MIN_XOF) || value.gt(MAX_XOF)) {
    throw new Error("Montant XOF non entier ou hors limites")
  }
  return value.isZero() ? "0" : value.toFixed(XOF_SCALE)
}

export function formatXof(value: Decimal | string): string {
  const amount = serializeXof(typeof value === "string" ? parseXof(value) : value)
  return `${amount.replace(/\B(?=(\d{3})+(?!\d))/g, " ")} XOF`
}
