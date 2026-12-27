// Dates de saisie jj/mm/aaaa (#170) : conversion purement
// textuelle, aucun objet Date donc aucun fuseau horaire. L'API
// continue à recevoir AAAA-MM-JJ.

const ISO_RE = /^(\d{4})-(\d{2})-(\d{2})$/
const FR_RE = /^(\d{1,2})\/(\d{1,2})\/(\d{4})$/

function daysInMonth(year: number, month: number): number {
  if (month === 2) {
    const leap = year % 4 === 0 && (year % 100 !== 0 || year % 400 === 0)
    return leap ? 29 : 28
  }
  return [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31][month - 1] ?? 0
}

function isRealDate(year: number, month: number, day: number): boolean {
  return month >= 1 && month <= 12 && day >= 1 && day <= daysInMonth(year, month)
}

/** AAAA-MM-JJ -> jj/mm/aaaa, chaîne vide si absent/invalide. */
export function isoToFrenchDate(iso: string): string {
  const match = ISO_RE.exec(iso)
  if (!match) return ""
  const [, year, month, day] = match
  if (!isRealDate(Number(year), Number(month), Number(day))) return ""
  return `${day}/${month}/${year}`
}

/**
 * jj/mm/aaaa (jour/mois 1 ou 2 chiffres) -> AAAA-MM-JJ.
 * `null` si incomplet ou date impossible (31/02, 29/02 hors
 * année bissextile…). Un collage AAAA-MM-JJ est aussi accepté
 * et réaffiché en jj/mm/aaaa par le champ.
 */
export function frenchDateToIso(text: string): string | null {
  const trimmed = text.trim()
  const iso = ISO_RE.exec(trimmed)
  if (iso) {
    const [, year, month, day] = iso
    return isRealDate(Number(year), Number(month), Number(day)) ? trimmed : null
  }
  const match = FR_RE.exec(trimmed)
  if (!match) return null
  const [, dayRaw, monthRaw, year] = match
  const day = Number(dayRaw)
  const month = Number(monthRaw)
  if (!isRealDate(Number(year), month, day)) return null
  return `${year}-${String(month).padStart(2, "0")}-${String(day).padStart(2, "0")}`
}

/**
 * Masque de saisie : ne garde que les chiffres (8 max) et insère
 * les « / » — taper 31122026 affiche 31/12/2026. Un collage ISO
 * complet est converti en affichage français.
 */
export function maskFrenchDateInput(raw: string): string {
  const trimmed = raw.trim()
  if (ISO_RE.test(trimmed)) return isoToFrenchDate(trimmed) || trimmed
  const digits = raw.replace(/\D/g, "").slice(0, 8)
  if (digits.length <= 2) return digits
  if (digits.length <= 4) return `${digits.slice(0, 2)}/${digits.slice(2)}`
  return `${digits.slice(0, 2)}/${digits.slice(2, 4)}/${digits.slice(4)}`
}
