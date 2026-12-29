// Tableau des flux de trésorerie (#217) : blocs opérationnel,
// investissement et financement, trésorerie d'ouverture,
// variation et clôture, contrôles de bouclage, lus depuis
// l'endpoint reports/cash-flow (scope read). Convention débit -
// crédit du serveur : encaissement positif, décaissement
// négatif. Le frontend n'agrège rien. Aucun montant en flottant.

import { api, authFetchInit, callApi, type ApiClient } from "../../api/client.ts"
import { getBaseUrl } from "../../api/config.ts"
import type { components } from "../../api/schema.d.ts"
import type { ReportSelection } from "./notesAnnexes.ts"

export type CashFlowReport = components["schemas"]["CashFlowReport"]
export type CashFlowLine = components["schemas"]["CashFlowLine"]

function selectionQuery(
  selection: ReportSelection,
): { fiscal_year_id: string } | { from: string; to: string } {
  return selection.mode === "fiscal_year"
    ? { fiscal_year_id: selection.fiscalYearId }
    : { from: selection.from, to: selection.to }
}

export function loadCashFlow(
  tenantId: string,
  selection: ReportSelection,
  signal?: AbortSignal,
  client: ApiClient = api(),
) {
  return callApi(
    client.GET("/tenants/{tenant_id}/reports/cash-flow", {
      params: {
        path: { tenant_id: tenantId } as never,
        query: selectionQuery(selection),
      },
      signal,
    }),
  )
}

export function cashFlowCsvUrl(
  tenantId: string,
  selection: ReportSelection,
  baseUrl: string = getBaseUrl(),
): string {
  const query = new URLSearchParams(
    selection.mode === "fiscal_year"
      ? { fiscal_year_id: selection.fiscalYearId }
      : { from: selection.from, to: selection.to },
  )
  return (
    `${baseUrl}/tenants/${encodeURIComponent(tenantId)}` +
    `/reports/cash-flow.csv?${query.toString()}`
  )
}

export async function downloadCashFlowCsv(
  tenantId: string,
  selection: ReportSelection,
): Promise<void> {
  const response = await fetch(
    cashFlowCsvUrl(tenantId, selection),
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
      ? "flux-de-tresorerie.csv"
      : `flux-de-tresorerie-${selection.from}-${selection.to}.csv`
  link.click()
  URL.revokeObjectURL(objectUrl)
}
