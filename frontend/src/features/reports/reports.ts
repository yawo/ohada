// États (#193) : balance générale et état TVA du mois, lus depuis
// les endpoints rapports (scope read). Le frontend n'agrège rien :
// totaux, soldes, ventilation TVA et net viennent du serveur, par
// rôle du pack résolu pour le dossier. Aucun montant en flottant.

import { api, authFetchInit, callApi, type ApiClient } from "../../api/client.ts"
import { getBaseUrl } from "../../api/config.ts"
import type { components } from "../../api/schema.d.ts"

export type TrialBalanceReport = components["schemas"]["TrialBalanceReport"]
export type TrialBalanceAccount = components["schemas"]["TrialBalanceAccount"]
export type VatReport = components["schemas"]["VatReport"]
export type VatReportRole = components["schemas"]["VatReportRole"]

export type ReportPeriod = { from: string; to: string }

/** Mois courant (défaut de l'écran) : premier et dernier jour. */
export function currentMonthPeriod(now: Date = new Date()): ReportPeriod {
  const year = now.getFullYear()
  const month = now.getMonth()
  const pad = (value: number) => String(value).padStart(2, "0")
  const lastDay = new Date(year, month + 1, 0).getDate()
  return {
    from: `${year}-${pad(month + 1)}-01`,
    to: `${year}-${pad(month + 1)}-${pad(lastDay)}`,
  }
}

function tenantPath(tenantId: string) {
  return {
    pathSerializer: (url: string) =>
      url.replace("{tenant_id}", () => encodeURIComponent(tenantId)),
  }
}

export function loadTrialBalance(
  tenantId: string,
  period: ReportPeriod,
  signal?: AbortSignal,
  client: ApiClient = api(),
) {
  return callApi(
    client.GET("/tenants/{tenant_id}/reports/trial-balance", {
      ...tenantPath(tenantId),
      params: {
        path: { tenant_id: tenantId } as never,
        query: { from: period.from, to: period.to },
      },
      signal,
    }),
  )
}

export function loadVatReport(
  tenantId: string,
  period: ReportPeriod,
  signal?: AbortSignal,
  client: ApiClient = api(),
) {
  return callApi(
    client.GET("/tenants/{tenant_id}/reports/vat", {
      ...tenantPath(tenantId),
      params: {
        path: { tenant_id: tenantId } as never,
        query: { from: period.from, to: period.to },
      },
      signal,
    }),
  )
}

const ROLE_LABELS: Record<VatReportRole["role"], string> = {
  VAT_COLLECTED: "TVA collectée",
  VAT_RECOVERABLE_FIXED_ASSETS: "TVA récupérable sur immobilisations",
  VAT_RECOVERABLE_PURCHASES: "TVA récupérable sur achats",
  VAT_RECOVERABLE_OTHER_1: "TVA récupérable sur transport",
  VAT_RECOVERABLE_OTHER_2: "TVA récupérable sur services extérieurs",
}

/** Libellé français d'une nature TVA (le libellé du pack reste affiché). */
export function vatRoleLabel(role: VatReportRole["role"]): string {
  return ROLE_LABELS[role]
}

async function downloadServerCsv(tenantId: string, path: string, period: ReportPeriod, filename: string) {
  const query = new URLSearchParams({ from: period.from, to: period.to })
  const response = await fetch(
    `${getBaseUrl()}/tenants/${encodeURIComponent(tenantId)}/reports/${path}?${query}`,
    authFetchInit("GET"),
  )
  if (!response.ok) throw new Error(`Export CSV impossible (${response.status})`)
  const url = URL.createObjectURL(await response.blob())
  const link = document.createElement("a")
  link.href = url
  link.download = filename
  link.click()
  URL.revokeObjectURL(url)
}

export function trialBalanceCsvUrl(tenantId: string, period: ReportPeriod, baseUrl: string = getBaseUrl()) {
  return `${baseUrl}/tenants/${encodeURIComponent(tenantId)}/reports/trial-balance.csv?${new URLSearchParams(period)}`
}
export function vatReportCsvUrl(tenantId: string, period: ReportPeriod, baseUrl: string = getBaseUrl()) {
  return `${baseUrl}/tenants/${encodeURIComponent(tenantId)}/reports/vat.csv?${new URLSearchParams(period)}`
}

/** CSV balance produit par le serveur (#218), même fichier que la liasse. */
export function downloadTrialBalanceCsv(tenantId: string, period: ReportPeriod) {
  return downloadServerCsv(tenantId, "trial-balance.csv", period, `balance-${period.from}-${period.to}.csv`)
}

/** CSV TVA produit par le serveur (#218), même fichier que la liasse. */
export function downloadVatReportCsv(tenantId: string, period: ReportPeriod) {
  return downloadServerCsv(tenantId, "vat.csv", period, `tva-${period.from}-${period.to}.csv`)
}
