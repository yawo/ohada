// Scores de rapprochement (issue #65) : regles deterministes du backend
// (reconciliation.rs), jamais une "confiance IA" (FRONTEND.md 0.2 #8).
// Le score est un entier en points de base (10000 = 100 %).

import type { components } from "../../api/schema.d.ts"

export type MatchRule = components["schemas"]["MatchSuggestionView"]["rule_applied"]

export const RULE_LABELS: Record<MatchRule, string> = {
  SAME_REFERENCE: "Même référence",
  AMOUNT_DATE: "Montant et date proches",
  MOBILE_MONEY_SPLIT: "Split Mobile Money",
}

/** Libellé lisible d'une règle ; repli sur le code brut si inconnu. */
export function ruleLabel(rule: string): string {
  return (RULE_LABELS as Record<string, string>)[rule] ?? rule
}

/** Score bp -> pourcentage affiché (9000 -> "90 %"). */
export function scoreToPercent(score: number): string {
  if (!Number.isInteger(score) || score < 0 || score > 10000) {
    throw new Error("Le score doit être un entier entre 0 et 10000 bp")
  }
  return `${new Intl.NumberFormat("fr-FR", { maximumFractionDigits: 2 }).format(score / 100)} %`
}
