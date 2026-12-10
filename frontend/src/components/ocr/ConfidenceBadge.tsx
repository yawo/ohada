// Badge de confiance (FRONTEND.md 6.4) : distingue visuellement une
// suggestion IA (badge + confiance bp + rang Top-5) d'une valeur
// confirmée par un humain. Aucune coordonnée, aucune position : le
// schéma d'extraction v1 ne porte pas de bbox (décision #42).

import { formatConfidenceBp, isBelowThreshold } from "@/features/invoices/hitl"
import { cn } from "@/lib/utils"

export function ConfidenceBadge({
  confidenceBp,
  rank,
  thresholdBp,
  confirmed,
}: {
  /** Confiance en points de base (null = inconnue, donc à vérifier). */
  confidenceBp: number | null | undefined
  /** Rang 1..5 dans le Top-5, pour une suggestion IA. */
  rank?: number | null
  /** Seuil du tenant (défaut 8500 bp) : en dessous, ambre. */
  thresholdBp: number
  /** Vrai quand la valeur a été confirmée par un humain. */
  confirmed?: boolean
}) {
  if (confirmed === true) {
    return (
      <span className="inline-flex items-center rounded-full border px-2 py-0.5 text-xs font-medium">
        Confirmé
      </span>
    )
  }
  const below = isBelowThreshold(confidenceBp, thresholdBp)
  const label =
    confidenceBp === null || confidenceBp === undefined
      ? "IA · confiance inconnue"
      : `IA · ${formatConfidenceBp(confidenceBp)}`
  return (
    <span
      className={cn(
        "inline-flex items-center gap-1 rounded-full border px-2 py-0.5 text-xs font-medium",
        below
          ? "border-amber-500 bg-amber-50 text-amber-800 dark:bg-amber-950/40 dark:text-amber-200"
          : "border-muted bg-muted/50 text-muted-foreground",
      )}
      title={
        below
          ? "Sous le seuil du tenant : à vérifier"
          : "Suggestion IA au-dessus du seuil du tenant"
      }
    >
      {label}
      {rank !== null && rank !== undefined ? ` · rang ${rank}/5` : ""}
      {below ? " · à vérifier" : ""}
    </span>
  )
}
