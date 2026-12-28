// Clôture du mois (#196) : mois, contrôles, clôture/réouverture
// et paquet, lus depuis les endpoints périodes. Le serveur décide
// (sévérités, refus, totaux du manifeste) ; l'écran affiche,
// fait acquitter les avertissements et télécharge les exports
// existants. Aucun montant en flottant.

import { api, authFetchInit, callApi, type ApiClient } from "../../api/client.ts"
import { getBaseUrl } from "../../api/config.ts"
import type { components } from "../../api/schema.d.ts"
import {
  loadTrialBalance,
  loadVatReport,
  trialBalanceCsv,
  vatReportCsv,
} from "../reports/reports.ts"
import { downloadWithholdingsCsv } from "../withholding/withholding.ts"

export type AccountingPeriod = components["schemas"]["AccountingPeriod"]
export type PeriodList = components["schemas"]["PeriodList"]
export type PeriodControl = components["schemas"]["PeriodControl"]
export type PeriodControls = components["schemas"]["PeriodControls"]
export type PeriodPackage = components["schemas"]["PeriodPackage"]
export type PeriodPackageExport = components["schemas"]["PeriodPackageExport"]

export function loadPeriods(
  tenantId: string,
  signal?: AbortSignal,
  client: ApiClient = api(),
) {
  return callApi(
    client.GET("/tenants/{tenant_id}/periods", {
      params: { path: { tenant_id: tenantId } as never, query: {} },
      signal,
    }),
  )
}

export function loadPeriodControls(
  tenantId: string,
  period: string,
  signal?: AbortSignal,
  client: ApiClient = api(),
) {
  return callApi(
    client.GET("/tenants/{tenant_id}/periods/{period}/controls", {
      params: { path: { tenant_id: tenantId, period } as never },
      signal,
    }),
  )
}

export function loadPeriodPackage(
  tenantId: string,
  period: string,
  signal?: AbortSignal,
  client: ApiClient = api(),
) {
  return callApi(
    client.GET("/tenants/{tenant_id}/periods/{period}/package", {
      params: { path: { tenant_id: tenantId, period } as never },
      signal,
    }),
  )
}

export function closePeriod(
  tenantId: string,
  period: string,
  acknowledgedWarnings: string[],
  note: string,
  client: ApiClient = api(),
) {
  return callApi(
    client.POST("/tenants/{tenant_id}/periods/{period}/close", {
      params: { path: { tenant_id: tenantId, period } as never },
      body: {
        acknowledged_warnings: acknowledgedWarnings,
        note: note.trim() === "" ? null : note.trim(),
      },
    }),
  )
}

export function reopenPeriod(
  tenantId: string,
  period: string,
  note: string,
  client: ApiClient = api(),
) {
  return callApi(
    client.POST("/tenants/{tenant_id}/periods/{period}/reopen", {
      params: { path: { tenant_id: tenantId, period } as never },
      body: { note: note.trim() },
    }),
  )
}

const CONTROL_LABELS: Record<PeriodControl["code"], string> = {
  HITL_OPEN: "Pièces HITL ouvertes datées dans le mois",
  UNPOSTED_ENTRIES: "Écritures non comptabilisées (brouillons, en attente)",
  UNMATCHED_STATEMENT_LINES: "Lignes de relevé non rapprochées",
  NO_OPENING_ENTRY: "Aucune écriture d'ouverture (à-nouveaux)",
  UNVERIFIED_VAT_MAPPINGS: "Mappings TVA du pack non vérifiés",
  VAT_SITUATION_UNDECLARED: "Situation TVA du dossier non déclarée",
}

export function controlLabel(code: PeriodControl["code"]): string {
  return CONTROL_LABELS[code]
}

/** Écran cible d'un contrôle (route de l'application). */
export function controlScreenPath(screen: PeriodControl["screen"]): string {
  switch (screen) {
    case "hitl":
      return "/invoices"
    case "ledger":
      return "/ledger"
    case "reconciliation":
      return "/reconciliation"
    case "reports":
      return "/etats"
    case "settings":
      return "/settings"
  }
}

export function controlScreenLabel(screen: PeriodControl["screen"]): string {
  switch (screen) {
    case "hitl":
      return "Factures / HITL"
    case "ledger":
      return "Grand livre"
    case "reconciliation":
      return "Rapprochement"
    case "reports":
      return "États"
    case "settings":
      return "Réglages"
  }
}

/** Avertissements présents exigeant un acquittement explicite. */
export function presentWarnings(controls: PeriodControl[]): PeriodControl[] {
  return controls.filter(
    (control) => control.severity === "WARNING" && control.count > 0,
  )
}

/** Contrôles bloquants présents (bouton de clôture désactivé). */
export function presentBlocking(controls: PeriodControl[]): PeriodControl[] {
  return controls.filter(
    (control) => control.severity === "BLOCKING" && control.count > 0,
  )
}

/** « janvier 2026 » pour un mois YYYY-MM. */
export function periodLabel(period: string): string {
  const date = new Date(`${period}-01T00:00:00Z`)
  if (Number.isNaN(date.getTime())) return period
  return new Intl.DateTimeFormat("fr-FR", {
    month: "long",
    year: "numeric",
    timeZone: "UTC",
  }).format(date)
}

function downloadText(filename: string, content: string, type: string) {
  const blob = new Blob(["\uFEFF" + content], { type })
  const url = URL.createObjectURL(blob)
  const link = document.createElement("a")
  link.href = url
  link.download = filename
  link.click()
  URL.revokeObjectURL(url)
}

/**
 * Télécharge un export du paquet : balance et TVA via les CSV
 * identiques aux écrans États, récap retenues via le CSV serveur,
 * attestation via son endpoint JSON. Mêmes chiffres que le
 * manifeste, avant et après clôture.
 */
export async function downloadPackageExport(
  tenantId: string,
  pkg: PeriodPackage,
  item: PeriodPackageExport,
): Promise<void> {
  const range = { from: pkg.period_start, to: pkg.period_end }
  if (item.kind === "trial_balance_csv") {
    const report = await loadTrialBalance(tenantId, range)
    downloadText(
      `balance-${pkg.period}.csv`,
      trialBalanceCsv(report),
      "text/csv;charset=utf-8",
    )
    return
  }
  if (item.kind === "vat_csv") {
    const report = await loadVatReport(tenantId, range)
    downloadText(`tva-${pkg.period}.csv`, vatReportCsv(report), "text/csv;charset=utf-8")
    return
  }
  if (item.kind === "withholdings_csv") {
    await downloadWithholdingsCsv(tenantId, range.from, range.to)
    return
  }
  const response = await fetch(`${getBaseUrl()}${item.url}`, authFetchInit("GET"))
  if (!response.ok) throw new Error(`Export impossible (${response.status})`)
  const content = await response.text()
  downloadText(
    `attestation-retenue-${pkg.period}.json`,
    content,
    "application/json;charset=utf-8",
  )
}
