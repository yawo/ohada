// Tableau de bord comptable (#155) : helpers purs de l'accueil en
// lecture seule. Aucune décision ici : les compteurs viennent du
// serveur, l'ordre de la file est l'ordre serveur (OPEN puis
// BLOCKED, anciens d'abord), les montants ne sont jamais recalculés.

import type { components } from "../../api/schema.d.ts"
import type { HitlQueueTask } from "../invoices/hitl.ts"

export type StatementLineView = components["schemas"]["StatementLineView"]

/** Aperçu de file : 3 dossiers maximum, ordre serveur préservé. */
export const DASHBOARD_QUEUE_PREVIEW = 3

export function queuePreview(tasks: HitlQueueTask[]): HitlQueueTask[] {
  return tasks.slice(0, DASHBOARD_QUEUE_PREVIEW)
}

/**
 * Comptes de rapprochement du compte affiché : lignes SUGGESTED
 * (« avec suggestion ») et UNMATCHED (« sans suggestion »).
 * MATCHED et IGNORED sont exclues ; ce ne sont ni des totaux
 * tenant ni un nombre de suggestions.
 */
export function statementLineCounts(
  lines: Pick<StatementLineView, "match_status">[],
): { suggested: number; unmatched: number } {
  let suggested = 0
  let unmatched = 0
  for (const line of lines) {
    if (line.match_status === "SUGGESTED") suggested += 1
    else if (line.match_status === "UNMATCHED") unmatched += 1
  }
  return { suggested, unmatched }
}

export type DashboardCountry = {
  code: "CI" | "TG" | "SN"
  name: string
}

/** Périmètre pays affiché, ordre fixe de la maquette validée. */
export const DASHBOARD_COUNTRIES: DashboardCountry[] = [
  { code: "CI", name: "Côte d’Ivoire" },
  { code: "TG", name: "Togo" },
  { code: "SN", name: "Sénégal" },
]

/**
 * Pays actif du tenant, lu dans les réglages (country_code).
 * Inconnu (réglages absents, en erreur ou code hors périmètre) :
 * null — aucun pays marqué actif, jamais CI par défaut.
 */
export function activeCountryCode(
  countryCode: string | null | undefined,
): DashboardCountry["code"] | null {
  return DASHBOARD_COUNTRIES.some((country) => country.code === countryCode)
    ? (countryCode as DashboardCountry["code"])
    : null
}

export function countryName(code: string): string {
  return (
    DASHBOARD_COUNTRIES.find((country) => country.code === code)?.name ?? code
  )
}
