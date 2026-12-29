// Immobilisations (#209) : registre déclaré, échéancier linéaire,
// dotation mensuelle en trois gestes (aperçu, brouillon OD,
// comptabilisation), cession déclarée. Le serveur décide
// (prorata, verrous, refus nommés) ; l'écran affiche. Aucun
// montant en flottant : XOF en chaînes, calculs d'affichage en
// BigInt exact, miroir de l'algorithme serveur.

import { api, authFetchInit, callApi, type ApiClient } from "../../api/client.ts"
import { getBaseUrl } from "../../api/config.ts"
import type { components } from "../../api/schema.d.ts"

export type Asset = components["schemas"]["Asset"]
export type AssetList = components["schemas"]["AssetList"]
export type AssetDetail = components["schemas"]["AssetDetail"]
export type AssetControl = components["schemas"]["AssetControl"]
export type DepreciationMonth = components["schemas"]["DepreciationMonth"]

export interface AssetFilters {
  status?: string
  assetAccountCode?: string
  serviceFrom?: string
  serviceTo?: string
}

export function loadAssets(
  tenantId: string,
  filters: AssetFilters,
  signal?: AbortSignal,
  client: ApiClient = api(),
) {
  return callApi(
    client.GET("/tenants/{tenant_id}/assets", {
      params: {
        path: { tenant_id: tenantId } as never,
        query: {
          ...(filters.status ? { status: filters.status } : {}),
          ...(filters.assetAccountCode
            ? { asset_account_code: filters.assetAccountCode }
            : {}),
          ...(filters.serviceFrom
            ? { service_from: filters.serviceFrom }
            : {}),
          ...(filters.serviceTo ? { service_to: filters.serviceTo } : {}),
          limit: 200,
        } as never,
      },
      signal,
    }),
  )
}

export function loadAssetControls(
  tenantId: string,
  signal?: AbortSignal,
  client: ApiClient = api(),
) {
  return callApi(
    client.GET("/tenants/{tenant_id}/assets/controls", {
      params: { path: { tenant_id: tenantId } as never },
      signal,
    }),
  )
}

export function loadAsset(
  tenantId: string,
  assetId: string,
  signal?: AbortSignal,
  client: ApiClient = api(),
) {
  return callApi(
    client.GET("/tenants/{tenant_id}/assets/{asset_id}", {
      params: { path: { tenant_id: tenantId, asset_id: assetId } as never },
      signal,
    }),
  )
}

export interface CreateAssetInput {
  label: string
  category: string
  assetAccountCode: string
  depreciationAccountCode: string
  serviceStartDate: string
  grossXof: string
  residualXof: string
  durationMonths: number
  documentId: string
}

export function createAsset(
  tenantId: string,
  input: CreateAssetInput,
  client: ApiClient = api(),
) {
  return callApi(
    client.POST("/tenants/{tenant_id}/assets", {
      params: { path: { tenant_id: tenantId } as never },
      body: {
        label: input.label.trim(),
        category: input.category.trim() === "" ? null : input.category.trim(),
        asset_account_code: input.assetAccountCode.trim(),
        depreciation_account_code: input.depreciationAccountCode.trim(),
        service_start_date: input.serviceStartDate,
        gross_xof: input.grossXof.trim(),
        residual_xof:
          input.residualXof.trim() === "" ? null : input.residualXof.trim(),
        duration_months: input.durationMonths,
        document_id:
          input.documentId.trim() === "" ? null : input.documentId.trim(),
      },
    }),
  )
}

export function patchAssetLabel(
  tenantId: string,
  assetId: string,
  label: string,
  category: string,
  client: ApiClient = api(),
) {
  return callApi(
    client.PATCH("/tenants/{tenant_id}/assets/{asset_id}", {
      params: { path: { tenant_id: tenantId, asset_id: assetId } as never },
      body: { label: label.trim(), category: category.trim() },
    }),
  )
}

export function deleteAsset(
  tenantId: string,
  assetId: string,
  client: ApiClient = api(),
) {
  return callApi(
    client.DELETE("/tenants/{tenant_id}/assets/{asset_id}", {
      params: { path: { tenant_id: tenantId, asset_id: assetId } as never },
    }),
  )
}

export function loadDepreciationMonth(
  tenantId: string,
  period: string,
  signal?: AbortSignal,
  client: ApiClient = api(),
) {
  return callApi(
    client.GET("/tenants/{tenant_id}/depreciations/{period}", {
      params: { path: { tenant_id: tenantId, period } as never },
      signal,
    }),
  )
}

export function createDepreciationDraft(
  tenantId: string,
  period: string,
  client: ApiClient = api(),
) {
  return callApi(
    client.POST("/tenants/{tenant_id}/depreciations/{period}", {
      params: { path: { tenant_id: tenantId, period } as never },
    }),
  )
}

export function postDepreciation(
  tenantId: string,
  period: string,
  client: ApiClient = api(),
) {
  return callApi(
    client.POST("/tenants/{tenant_id}/depreciations/{period}/post", {
      params: { path: { tenant_id: tenantId, period } as never },
    }),
  )
}

export function createDisposal(
  tenantId: string,
  assetId: string,
  disposedOn: string,
  priceXof: string,
  settlementAccountCode: string,
  client: ApiClient = api(),
) {
  return callApi(
    client.POST("/tenants/{tenant_id}/assets/{asset_id}/disposal", {
      params: { path: { tenant_id: tenantId, asset_id: assetId } as never },
      body: {
        disposed_on: disposedOn,
        price_xof: priceXof.trim(),
        settlement_account_code: settlementAccountCode.trim(),
      },
    }),
  )
}

export function postDisposal(
  tenantId: string,
  assetId: string,
  client: ApiClient = api(),
) {
  return callApi(
    client.POST("/tenants/{tenant_id}/assets/{asset_id}/disposal/post", {
      params: { path: { tenant_id: tenantId, asset_id: assetId } as never },
    }),
  )
}

/** Mois courant YYYY-MM (proposition modifiable). */
export function currentPeriod(now: Date = new Date()): string {
  return `${now.getFullYear()}-${String(now.getMonth() + 1).padStart(2, "0")}`
}

export function assetStatusLabel(status: Asset["status"]): string {
  return status === "DISPOSED" ? "Cédée" : "En service"
}

export function excludedReasonLabel(
  code: DepreciationMonth["excluded"][number]["reason_code"],
): string {
  switch (code) {
    case "NOT_YET_IN_SERVICE":
      return "Pas encore en service"
    case "DISPOSED":
      return "Cédée"
    case "FULLY_DEPRECIATED":
      return "Entièrement amortie"
  }
}

// --- VNC à la date de cession, avant le geste --------------------
// Miroir exact (BigInt) de l'échéancier serveur : prorata des
// jours en service (mise en service incluse, cession exclue),
// cumul cible arrondi au franc le plus proche, borné à la base,
// dernier mois naturel absorbant le reste. Le serveur reste
// l'autorité : le brouillon relit et refuse si besoin.

function daysInMonth(year: number, month: number): number {
  if (month === 2) {
    const leap = year % 4 === 0 && (year % 100 !== 0 || year % 400 === 0)
    return leap ? 29 : 28
  }
  return [31, 30, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31][month - 1] ?? 0
}

function dateParts(iso: string): [number, number, number] | null {
  const match = /^(\d{4})-(\d{2})-(\d{2})$/.exec(iso)
  if (!match) return null
  const year = Number(match[1])
  const month = Number(match[2])
  const day = Number(match[3])
  if (month < 1 || month > 12 || day < 1 || day > daysInMonth(year, month)) {
    return null
  }
  return [year, month, day]
}

function daysFromCivil(year: number, month: number, day: number): number {
  const y = month <= 2 ? year - 1 : year
  const era = Math.floor(y / 400)
  const yearOfEra = y - era * 400
  const monthPrime = month > 2 ? month - 3 : month + 9
  const dayOfYear = Math.floor((153 * monthPrime + 2) / 5) + day - 1
  const dayOfEra =
    yearOfEra * 365 +
    Math.floor(yearOfEra / 4) -
    Math.floor(yearOfEra / 100) +
    dayOfYear
  return era * 146097 + dayOfEra - 719468
}

function addMonthsIso(iso: string, months: number): string | null {
  const parts = dateParts(iso)
  if (!parts) return null
  const [year, month, day] = parts
  const total = year * 12 + (month - 1) + months
  const targetYear = Math.floor(total / 12)
  const targetMonth = (total % 12) + 1
  const targetDay = Math.min(day, daysInMonth(targetYear, targetMonth))
  return `${String(targetYear).padStart(4, "0")}-${String(targetMonth).padStart(2, "0")}-${String(targetDay).padStart(2, "0")}`
}

/** Amortissements cumulés à une date exclue, en XOF (chaîne). */
export function accumulatedAtDate(
  asset: Pick<
    Asset,
    "gross_xof" | "residual_xof" | "duration_months" | "service_start_date"
  >,
  atExclusiveIso: string,
): string | null {
  const start = dateParts(asset.service_start_date)
  const at = dateParts(atExclusiveIso)
  if (!start || !at) return null
  const base = BigInt(asset.gross_xof) - BigInt(asset.residual_xof)
  if (base <= 0n || asset.duration_months <= 0) return "0"
  const naturalEnd = addMonthsIso(asset.service_start_date, asset.duration_months)
  if (naturalEnd === null) return null
  const natural = atExclusiveIso >= naturalEnd
  const endIso = natural ? naturalEnd : atExclusiveIso
  const end = dateParts(endIso)
  if (!end) return null
  const startDays = daysFromCivil(...start)
  const endDays = daysFromCivil(...end)
  if (endDays <= startDays) return "0"
  const DENOMINATOR = 377580n // ppcm(28, 29, 30, 31)
  let elapsedScaled = 0n
  let cumulative = 0n
  let [year, month] = start
  for (let guard = 0; guard < 700; guard += 1) {
    const firstDays = daysFromCivil(year, month, 1)
    if (firstDays >= endDays) break
    const monthDays = daysInMonth(year, month)
    const nextDays = firstDays + monthDays
    const serviceDays = Math.min(endDays, nextDays) - Math.max(startDays, firstDays)
    if (serviceDays > 0) {
      elapsedScaled += BigInt(serviceDays) * (DENOMINATOR / BigInt(monthDays))
      const numerator = base * elapsedScaled
      const denominator = BigInt(asset.duration_months) * DENOMINATOR
      let target = (2n * numerator + denominator) / (2n * denominator)
      if (target > base) target = base
      if (target < cumulative) target = cumulative
      cumulative = target
    }
    month += 1
    if (month > 12) {
      month = 1
      year += 1
    }
  }
  if (natural) cumulative = base
  return cumulative.toString()
}

/** VNC et résultat de cession affichés avant le geste. */
export function disposalPreview(
  asset: Asset,
  disposedOnIso: string,
  priceXof: string,
): { accumulated: string; netBookValue: string; result: string } | null {
  if (!/^\d+$/.test(priceXof.trim())) return null
  const accumulated = accumulatedAtDate(asset, disposedOnIso)
  if (accumulated === null) return null
  const netBookValue = (BigInt(asset.gross_xof) - BigInt(accumulated)).toString()
  const result = (BigInt(priceXof.trim()) - BigInt(netBookValue)).toString()
  return { accumulated, netBookValue, result }
}

/** Export CSV du registre (mêmes chiffres que l'écran). */
export async function downloadAssetsCsv(tenantId: string): Promise<void> {
  const response = await fetch(
    `${getBaseUrl()}/tenants/${encodeURIComponent(tenantId)}/assets.csv`,
    authFetchInit(),
  )
  if (!response.ok) {
    throw new Error(`Export CSV refusé (${response.status})`)
  }
  const blob = await response.blob()
  const url = URL.createObjectURL(blob)
  const link = document.createElement("a")
  link.href = url
  link.download = "immobilisations.csv"
  link.click()
  URL.revokeObjectURL(url)
}
