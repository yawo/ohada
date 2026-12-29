// Compte de résultat (#213) : soldes intermédiaires SYSCOHADA,
// comparatif N-1 et contrôles de couverture, lus depuis
// l'endpoint reports/income-statement (scope read). Le frontend
// n'agrège rien : postes, montants signés (crédit - débit),
// comparatif et contrôles viennent du serveur. L'écran affiche la
// valeur absolue avec le signe imprimé du modèle, jamais un signe
// recalculé. Aucun montant en flottant.

import { api, authFetchInit, callApi, type ApiClient } from "../../api/client.ts"
import { getBaseUrl } from "../../api/config.ts"
import { formatXof } from "../../lib/money.ts"
import type { components } from "../../api/schema.d.ts"

export type IncomeStatementReport =
  components["schemas"]["IncomeStatementReport"]
export type IncomeStatementLine = components["schemas"]["IncomeStatementLine"]
export type IncomeStatementControl =
  components["schemas"]["IncomeStatementControl"]

export type IncomeStatementSelection =
  | { mode: "fiscal_year"; fiscalYearId: string }
  | { mode: "period"; from: string; to: string }

function selectionQuery(
  selection: IncomeStatementSelection,
): { fiscal_year_id: string } | { from: string; to: string } {
  return selection.mode === "fiscal_year"
    ? { fiscal_year_id: selection.fiscalYearId }
    : { from: selection.from, to: selection.to }
}

export function loadIncomeStatement(
  tenantId: string,
  selection: IncomeStatementSelection,
  signal?: AbortSignal,
  client: ApiClient = api(),
) {
  return callApi(
    client.GET("/tenants/{tenant_id}/reports/income-statement", {
      params: {
        path: { tenant_id: tenantId } as never,
        query: selectionQuery(selection),
      },
      signal,
    }),
  )
}

/** URL du CSV serveur (mêmes lignes, mêmes chiffres que le JSON). */
export function incomeStatementCsvUrl(
  tenantId: string,
  selection: IncomeStatementSelection,
  baseUrl: string = getBaseUrl(),
): string {
  const query = new URLSearchParams(
    selection.mode === "fiscal_year"
      ? { fiscal_year_id: selection.fiscalYearId }
      : { from: selection.from, to: selection.to },
  )
  return (
    `${baseUrl}/tenants/${encodeURIComponent(tenantId)}` +
    `/reports/income-statement.csv?${query.toString()}`
  )
}

/** Télécharge le CSV serveur (auth du client existant). */
export async function downloadIncomeStatementCsv(
  tenantId: string,
  selection: IncomeStatementSelection,
): Promise<void> {
  const response = await fetch(
    incomeStatementCsvUrl(tenantId, selection),
    authFetchInit("GET"),
  )
  if (!response.ok) {
    throw new Error(`Export CSV impossible (${response.status})`)
  }
  const blob = await response.blob()
  const objectUrl = URL.createObjectURL(blob)
  const link = document.createElement("a")
  link.href = objectUrl
  link.download =
    selection.mode === "fiscal_year"
      ? "compte-de-resultat.csv"
      : `compte-de-resultat-${selection.from}-${selection.to}.csv`
  link.click()
  URL.revokeObjectURL(objectUrl)
}

const NBSP = "\u00a0"

/**
 * Montant affiché : valeur absolue avec le signe imprimé du
 * modèle. Un poste produit (« + ») reste « + », un poste charge
 * (« - ») reste « - », même quand le montant algébrique change de
 * sens (rabais, déstockage) : le signe n'est jamais recalculé.
 * Les postes et soldes « +/- » portent leur sens réel. Zéro sans
 * signe. `null` (comparatif absent) reste vide, pas un zéro.
 */
export function formatPrintedAmount(
  line: Pick<IncomeStatementLine, "printed_sign">,
  value: string | null,
): string {
  if (value === null) return "—"
  const negative = value.startsWith("-")
  const absolute = negative ? value.slice(1) : value
  const formatted = formatXof(absolute)
    .replace(/ /g, NBSP)
    .replace(`${NBSP}XOF`, "")
  if (absolute === "0") return formatted
  const sign =
    line.printed_sign === "+"
      ? "+"
      : line.printed_sign === "-"
        ? "−"
        : negative
          ? "−"
          : "+"
  return `${sign}${NBSP}${formatted}`
}
