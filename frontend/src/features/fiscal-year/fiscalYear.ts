// Exercice comptable (#203) : ouverture déclarée, contrôles,
// clôture/réouverture et import des à-nouveaux, lus depuis les
// endpoints fiscal-years. Le serveur décide (chevauchements,
// verrou de date, équilibre exact, lignes refusées) ; l'écran
// affiche et fait acquitter. Aucun montant en flottant.

import { api, authFetchInit, callApi, type ApiClient } from "../../api/client.ts"
import { getBaseUrl } from "../../api/config.ts"
import type { components } from "../../api/schema.d.ts"

export type FiscalYear = components["schemas"]["FiscalYear"]
export type FiscalYearList = components["schemas"]["FiscalYearList"]
export type FiscalYearControl = components["schemas"]["FiscalYearControl"]
export type FiscalYearControls = components["schemas"]["FiscalYearControls"]
export type FiscalYearPackage = components["schemas"]["FiscalYearPackage"]
export type OpeningImportPreview =
  components["schemas"]["OpeningImportPreview"]

export function loadFiscalYears(
  tenantId: string,
  signal?: AbortSignal,
  client: ApiClient = api(),
) {
  return callApi(
    client.GET("/tenants/{tenant_id}/fiscal-years", {
      params: { path: { tenant_id: tenantId } as never },
      signal,
    }),
  )
}

export function openFiscalYear(
  tenantId: string,
  label: string,
  startDate: string,
  endDate: string,
  client: ApiClient = api(),
) {
  return callApi(
    client.POST("/tenants/{tenant_id}/fiscal-years", {
      params: { path: { tenant_id: tenantId } as never },
      body: { label: label.trim(), start_date: startDate, end_date: endDate },
    }),
  )
}

export function loadFiscalYearControls(
  tenantId: string,
  fiscalYearId: string,
  signal?: AbortSignal,
  client: ApiClient = api(),
) {
  return callApi(
    client.GET("/tenants/{tenant_id}/fiscal-years/{fiscal_year_id}/controls", {
      params: {
        path: { tenant_id: tenantId, fiscal_year_id: fiscalYearId } as never,
      },
      signal,
    }),
  )
}

export function closeFiscalYear(
  tenantId: string,
  fiscalYearId: string,
  acknowledgedWarnings: string[],
  note: string,
  client: ApiClient = api(),
) {
  return callApi(
    client.POST("/tenants/{tenant_id}/fiscal-years/{fiscal_year_id}/close", {
      params: {
        path: { tenant_id: tenantId, fiscal_year_id: fiscalYearId } as never,
      },
      body: {
        acknowledged_warnings: acknowledgedWarnings,
        note: note.trim() === "" ? null : note.trim(),
      },
    }),
  )
}

export function reopenFiscalYear(
  tenantId: string,
  fiscalYearId: string,
  note: string,
  client: ApiClient = api(),
) {
  return callApi(
    client.POST("/tenants/{tenant_id}/fiscal-years/{fiscal_year_id}/reopen", {
      params: {
        path: { tenant_id: tenantId, fiscal_year_id: fiscalYearId } as never,
      },
      body: { note: note.trim() },
    }),
  )
}

export function previewOpeningImport(
  tenantId: string,
  fiscalYearId: string,
  csv: string,
  client: ApiClient = api(),
) {
  return callApi(
    client.POST(
      "/tenants/{tenant_id}/fiscal-years/{fiscal_year_id}/opening/preview",
      {
        params: {
          path: { tenant_id: tenantId, fiscal_year_id: fiscalYearId } as never,
        },
        body: { csv },
      },
    ),
  )
}

export function createOpeningImport(
  tenantId: string,
  fiscalYearId: string,
  csv: string,
  client: ApiClient = api(),
) {
  return callApi(
    client.POST("/tenants/{tenant_id}/fiscal-years/{fiscal_year_id}/opening", {
      params: {
        path: { tenant_id: tenantId, fiscal_year_id: fiscalYearId } as never,
      },
      body: { csv },
    }),
  )
}

export function postOpeningImport(
  tenantId: string,
  fiscalYearId: string,
  entryId: string,
  client: ApiClient = api(),
) {
  return callApi(
    client.POST(
      "/tenants/{tenant_id}/fiscal-years/{fiscal_year_id}/opening/post",
      {
        params: {
          path: { tenant_id: tenantId, fiscal_year_id: fiscalYearId } as never,
        },
        body: { entry_id: entryId },
      },
    ),
  )
}

const CONTROL_LABELS: Record<FiscalYearControl["code"], string> = {
  OPEN_MONTHS: "Mois encore ouverts dans l'exercice",
  NO_OPENING_ENTRY: "Aucun à-nouveau comptabilisé pour cet exercice",
  UNPOSTED_ENTRIES: "Écritures non comptabilisées (brouillons, en attente)",
  UNMATCHED_STATEMENT_LINES: "Lignes de relevé non rapprochées",
}

export function fiscalControlLabel(code: FiscalYearControl["code"]): string {
  return CONTROL_LABELS[code]
}

/** Écran cible d'un contrôle (route de l'application). */
export function fiscalControlScreenPath(
  screen: FiscalYearControl["screen"],
): string {
  switch (screen) {
    case "cloture":
      return "/cloture"
    case "exercice":
      return "/exercice"
    case "ledger":
      return "/ledger"
    case "reconciliation":
      return "/reconciliation"
  }
}

export function fiscalControlScreenLabel(
  screen: FiscalYearControl["screen"],
): string {
  switch (screen) {
    case "cloture":
      return "Clôture"
    case "exercice":
      return "Exercice"
    case "ledger":
      return "Grand livre"
    case "reconciliation":
      return "Rapprochement"
  }
}

/** Proposition d'ouverture : 1er janvier–31 décembre de l'année
 * courante, simple proposition modifiable (exercice long ou
 * décalé accepté par le serveur). */
export function proposedFiscalYear(now: Date = new Date()): {
  label: string
  startDate: string
  endDate: string
} {
  const year = now.getFullYear()
  return {
    label: `Exercice ${year}`,
    startDate: `${year}-01-01`,
    endDate: `${year}-12-31`,
  }
}

export function loadFiscalYearPackage(
  tenantId: string,
  fiscalYearId: string,
  signal?: AbortSignal,
  client: ApiClient = api(),
) {
  return callApi(
    client.GET("/tenants/{tenant_id}/fiscal-years/{fiscal_year_id}/package", {
      params: { path: { tenant_id: tenantId, fiscal_year_id: fiscalYearId } as never },
      signal,
    }),
  )
}

export function fiscalYearPackageZipUrl(
  tenantId: string,
  fiscalYearId: string,
  baseUrl: string = getBaseUrl(),
) {
  return `${baseUrl}/tenants/${encodeURIComponent(tenantId)}/fiscal-years/${encodeURIComponent(fiscalYearId)}/package.zip`
}

export async function downloadFiscalYearPackage(
  tenantId: string,
  fiscalYearId: string,
  filename: string,
): Promise<void> {
  const response = await fetch(
    fiscalYearPackageZipUrl(tenantId, fiscalYearId),
    authFetchInit("GET"),
  )
  if (!response.ok) throw new Error(`Téléchargement de la liasse impossible (${response.status})`)
  const url = URL.createObjectURL(await response.blob())
  const link = document.createElement("a")
  link.href = url
  link.download = filename
  link.click()
  URL.revokeObjectURL(url)
}
