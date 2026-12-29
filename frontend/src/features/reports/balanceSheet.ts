// Bilan (#214) : actif brut/amortissements/net, passif, comparatif
// N-1, équilibre et contrôles, lus depuis reports/balance-sheet
// (scope read). Le frontend n'agrège rien : postes, totaux, écart
// et seaux viennent du serveur. Aucun montant en flottant.

import { api, authFetchInit, callApi, type ApiClient } from "../../api/client.ts"
import { getBaseUrl } from "../../api/config.ts"
import type { components } from "../../api/schema.d.ts"

export type BalanceSheetReport = components["schemas"]["BalanceSheetReport"]
export type BalanceSheetLine = components["schemas"]["BalanceSheetLine"]
export type BalanceSheetControl = components["schemas"]["BalanceSheetControl"]
export type AnnualClosingPreview =
  components["schemas"]["AnnualClosingPreview"]

export type BalanceSheetSelection =
  | { mode: "fiscal_year"; fiscalYearId: string }
  | { mode: "as_of"; asOf: string }

function selectionQuery(
  selection: BalanceSheetSelection,
): { fiscal_year_id: string } | { as_of: string } {
  return selection.mode === "fiscal_year"
    ? { fiscal_year_id: selection.fiscalYearId }
    : { as_of: selection.asOf }
}

export function loadBalanceSheet(
  tenantId: string,
  selection: BalanceSheetSelection,
  signal?: AbortSignal,
  client: ApiClient = api(),
) {
  return callApi(
    client.GET("/tenants/{tenant_id}/reports/balance-sheet", {
      params: {
        path: { tenant_id: tenantId } as never,
        query: selectionQuery(selection),
      },
      signal,
    }),
  )
}

export function balanceSheetCsvUrl(
  tenantId: string,
  selection: BalanceSheetSelection,
  baseUrl: string = getBaseUrl(),
): string {
  const query = new URLSearchParams(selectionQuery(selection))
  return (
    `${baseUrl}/tenants/${encodeURIComponent(tenantId)}` +
    `/reports/balance-sheet.csv?${query.toString()}`
  )
}

export async function downloadBalanceSheetCsv(
  tenantId: string,
  selection: BalanceSheetSelection,
): Promise<void> {
  const response = await fetch(
    balanceSheetCsvUrl(tenantId, selection),
    authFetchInit("GET"),
  )
  if (!response.ok) {
    throw new Error(`Export CSV impossible (${response.status})`)
  }
  const blob = await response.blob()
  const objectUrl = URL.createObjectURL(blob)
  const link = document.createElement("a")
  link.href = objectUrl
  link.download = "bilan.csv"
  link.click()
  URL.revokeObjectURL(objectUrl)
}

export function loadAnnualClosing(
  tenantId: string,
  fiscalYearId: string,
  signal?: AbortSignal,
  client: ApiClient = api(),
) {
  return callApi(
    client.GET("/tenants/{tenant_id}/fiscal-years/{fiscal_year_id}/closing", {
      params: {
        path: { tenant_id: tenantId, fiscal_year_id: fiscalYearId } as never,
      },
      signal,
    }),
  )
}

export function draftAnnualClosing(
  tenantId: string,
  fiscalYearId: string,
  acknowledgedWarnings: string[],
  client: ApiClient = api(),
) {
  return callApi(
    client.POST(
      "/tenants/{tenant_id}/fiscal-years/{fiscal_year_id}/closing/draft",
      {
        params: {
          path: { tenant_id: tenantId, fiscal_year_id: fiscalYearId } as never,
        },
        body: { acknowledged_warnings: acknowledgedWarnings },
      },
    ),
  )
}
