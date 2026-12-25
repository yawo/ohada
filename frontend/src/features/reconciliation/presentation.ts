// Présentation de l'écran Rapprochement (#159) : montants signés
// groupés en espaces insécables, groupes À traiter / Traitées triés
// par date de valeur décroissante, comparaison relevé / mouvement du
// compte financier. Aucun montant ne passe par Number : Decimal via
// parseXof / formatXof, présentation adaptée localement (formatXof
// seul utilise des espaces ordinaires et n'ajoute pas le « + »).

import Decimal from "decimal.js"
import { formatXof, parseXof } from "../../lib/money.ts"
import type { components } from "../../api/schema.d.ts"

export type StatementLine = components["schemas"]["StatementLineView"]
export type MatchStatus = StatementLine["match_status"]

export const STATUS_LABELS: Record<MatchStatus, string> = {
  SUGGESTED: "Suggestion",
  UNMATCHED: "À rapprocher",
  MATCHED: "Rapprochée",
  IGNORED: "Ignorée",
}

const NBSP = "\u00a0"
const MINUS = "\u2212"

/**
 * Montant XOF signé : « + » pour un crédit du relevé, « − » pour un
 * débit, zéro sans signe. Groupé par espaces insécables, suffixe XOF.
 */
export function signedXof(value: Decimal | string): string {
  const amount = typeof value === "string" ? parseXof(value) : value
  const formatted = formatXof(amount.abs()).replace(/ /g, NBSP)
  if (amount.isZero()) return formatted
  return `${amount.isNegative() ? MINUS : "+"}${formatted}`
}

export type LineGroups = { pending: StatementLine[]; processed: StatementLine[] }

/**
 * À traiter (SUGGESTED, UNMATCHED) puis Traitées (MATCHED, IGNORED),
 * date de valeur décroissante dans chaque groupe, ordre stable à
 * date égale (l'ordre reçu du serveur est conservé).
 */
export function groupLines(lines: StatementLine[]): LineGroups {
  const byValueDateDesc = (rows: StatementLine[]) =>
    rows
      .map((line, index) => ({ line, index }))
      .sort(
        (a, b) =>
          b.line.value_date.localeCompare(a.line.value_date) || a.index - b.index,
      )
      .map(({ line }) => line)
  return {
    pending: byValueDateDesc(
      lines.filter(
        (line) => line.match_status === "SUGGESTED" || line.match_status === "UNMATCHED",
      ),
    ),
    processed: byValueDateDesc(
      lines.filter(
        (line) => line.match_status === "MATCHED" || line.match_status === "IGNORED",
      ),
    ),
  }
}

type JournalEntry = components["schemas"]["JournalEntryView"]

/**
 * Mouvement signé du compte financier dans l'écriture : débit moins
 * crédit sur les lignes portant son code comptable (jamais total_xof).
 * null si aucune ligne ne porte ce compte : mouvement indéterminable,
 * on affiche l'indisponibilité au lieu d'inventer un montant.
 */
export function financialMovement(
  entry: JournalEntry,
  ledgerAccountCode: string,
): Decimal | null {
  const rows = entry.lines.filter((line) => line.account_code === ledgerAccountCode)
  if (rows.length === 0) return null
  try {
    return rows.reduce(
      (sum, line) => sum.plus(parseXof(line.debit)).minus(parseXof(line.credit)),
      new Decimal(0),
    )
  } catch {
    return null
  }
}

/** Écart de dates en jours calendaires (valeur absolue), null si illisible. */
export function dateGapDays(valueDate: string, entryDate: string): number | null {
  const a = Date.parse(`${valueDate}T00:00:00Z`)
  const b = Date.parse(`${entryDate}T00:00:00Z`)
  if (Number.isNaN(a) || Number.isNaN(b)) return null
  return Math.abs(Math.round((a - b) / 86_400_000))
}

const dateFormatter = new Intl.DateTimeFormat("fr-FR", {
  day: "numeric",
  month: "short",
  year: "numeric",
  timeZone: "UTC",
})

export function valueDateLabel(raw: string): string {
  const parsed = new Date(`${raw}T00:00:00Z`)
  return Number.isNaN(parsed.getTime()) ? raw : dateFormatter.format(parsed)
}
