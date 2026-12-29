// Caisse (#210) : caisses déclarées, cahier de caisse importé en
// CSV (aperçu puis import), rapprochement des lignes du cahier,
// arrêtés de caisse et régularisation d'écart en deux gestes
// (brouillon puis comptabilisation). Le serveur décide (solde
// théorique, écart, refus nommés, 409) ; l'écran affiche.
// Montants XOF en chaînes, jamais en flottant.
//
// Contrat : routes caisse dans specs/openapi.json, client typé
// openapi-fetch (schema.d.ts régénéré). Seul l'export CSV passe
// par un fetch authentifié direct (réponse text/csv à télécharger),
// avec les mêmes gardes de session. Le cahier réutilise les routes
// existantes : lignes du compte financier
// (financial-accounts/{register_id}/statement-lines, via
// loadStatementLines), match-suggestions, match, ignore.

import {
  api,
  authFetchInit,
  callApi,
  ApiError,
  toApiError,
} from "../../api/client.ts"
import {
  getBaseUrl,
  getSessionVersion,
  isCurrentSession,
} from "../../api/config.ts"
import type { components } from "../../api/schema.d.ts"
import { loadStatementLines } from "../reconciliation/accounts.ts"

type Schemas = components["schemas"]

export type CashCountSummary = Required<
  NonNullable<Schemas["CashRegister"]["last_count"]>
>

/**
 * Caisse telle que la liste la renvoie : théorique, lignes non
 * rapprochées et dernier arrêté toujours présents (le schéma les
 * déclare optionnels car création/modification renvoient la caisse
 * seule ; la liste, elle, les calcule).
 */
export type CashRegister = Omit<
  Schemas["CashRegister"],
  "theoretical_balance_xof" | "unmatched_line_count" | "last_count"
> & {
  theoretical_balance_xof: string
  unmatched_line_count: number
  last_count: CashCountSummary | null
}

export interface CashRegisterList {
  tenant_id: string
  cash_registers: CashRegister[]
}

export type CashBookPreviewLine = Schemas["CashBookLine"]
export type CashBookPreviewError = Schemas["CashBookError"]
export type CashBookPreview = Schemas["CashBookPreview"]
export type CashBookImport = Schemas["CashBookImported"]
export type CashCount = Schemas["CashCount"]
export type CashCountList = Schemas["CashCountList"]
export type CashVarianceResult = Schemas["CashVarianceResult"]

export async function loadCashRegisters(
  tenantId: string,
  signal?: AbortSignal,
): Promise<CashRegisterList> {
  const list = await callApi(
    api().GET("/tenants/{tenant_id}/cash-registers", {
      params: { path: { tenant_id: tenantId } },
      signal,
    }),
  )
  return {
    tenant_id: list.tenant_id,
    cash_registers: list.cash_registers.map((register) => ({
      ...register,
      theoretical_balance_xof: register.theoretical_balance_xof ?? "0",
      unmatched_line_count: register.unmatched_line_count ?? 0,
      last_count:
        register.last_count &&
        register.last_count.id !== undefined &&
        register.last_count.count_date !== undefined &&
        register.last_count.counted_xof !== undefined &&
        register.last_count.theoretical_xof !== undefined &&
        register.last_count.variance_xof !== undefined
          ? {
              id: register.last_count.id,
              count_date: register.last_count.count_date,
              counted_xof: register.last_count.counted_xof,
              theoretical_xof: register.last_count.theoretical_xof,
              variance_xof: register.last_count.variance_xof,
            }
          : null,
    })),
  }
}

export interface CreateCashRegisterInput {
  label: string
  ledgerAccountCode: string
  journalCode: string
  cashShortageAccountCode: string
  cashOverageAccountCode: string
}

export function createCashRegister(
  tenantId: string,
  input: CreateCashRegisterInput,
) {
  const shortage = input.cashShortageAccountCode.trim()
  const overage = input.cashOverageAccountCode.trim()
  return callApi(
    api().POST("/tenants/{tenant_id}/cash-registers", {
      params: { path: { tenant_id: tenantId } },
      body: {
        label: input.label.trim(),
        ledger_account_code: input.ledgerAccountCode.trim(),
        journal_code: input.journalCode.trim(),
        ...(shortage !== "" ? { cash_shortage_account_code: shortage } : {}),
        ...(overage !== "" ? { cash_overage_account_code: overage } : {}),
      },
    }),
  )
}

export type PatchCashRegisterInput = Schemas["PatchCashRegisterRequest"]

export function patchCashRegister(
  tenantId: string,
  registerId: string,
  patch: PatchCashRegisterInput,
) {
  return callApi(
    api().PATCH("/tenants/{tenant_id}/cash-registers/{register_id}", {
      params: { path: { tenant_id: tenantId, register_id: registerId } },
      body: patch,
    }),
  )
}

export function previewCashBook(
  tenantId: string,
  registerId: string,
  csv: string,
) {
  return callApi(
    api().POST(
      "/tenants/{tenant_id}/cash-registers/{register_id}/book/preview",
      {
        params: { path: { tenant_id: tenantId, register_id: registerId } },
        body: { csv },
      },
    ),
  )
}

export function importCashBook(
  tenantId: string,
  registerId: string,
  csv: string,
) {
  return callApi(
    api().POST("/tenants/{tenant_id}/cash-registers/{register_id}/book", {
      params: { path: { tenant_id: tenantId, register_id: registerId } },
      body: { csv },
    }),
  )
}

export function loadCashCounts(
  tenantId: string,
  registerId: string,
  signal?: AbortSignal,
) {
  return callApi(
    api().GET("/tenants/{tenant_id}/cash-registers/{register_id}/counts", {
      params: { path: { tenant_id: tenantId, register_id: registerId } },
      signal,
    }),
  )
}

export interface CreateCashCountInput {
  countDate: string
  countedXof: string
  note: string
  documentIds: string[]
  acknowledgeUnmatched: boolean
}

export function createCashCount(
  tenantId: string,
  registerId: string,
  input: CreateCashCountInput,
) {
  const note = input.note.trim()
  return callApi(
    api().POST("/tenants/{tenant_id}/cash-registers/{register_id}/counts", {
      params: { path: { tenant_id: tenantId, register_id: registerId } },
      body: {
        count_date: input.countDate,
        counted_xof: input.countedXof.trim(),
        ...(note !== "" ? { note } : {}),
        ...(input.documentIds.length > 0
          ? { document_ids: input.documentIds }
          : {}),
        ...(input.acknowledgeUnmatched
          ? { acknowledge_unmatched: true }
          : {}),
      },
    }),
  )
}

export function createCashVarianceDraft(
  tenantId: string,
  registerId: string,
  countId: string,
) {
  return callApi(
    api().POST(
      "/tenants/{tenant_id}/cash-registers/{register_id}/counts/{count_id}/variance",
      {
        params: {
          path: {
            tenant_id: tenantId,
            register_id: registerId,
            count_id: countId,
          },
        },
      },
    ),
  )
}

export function postCashVariance(
  tenantId: string,
  registerId: string,
  countId: string,
) {
  return callApi(
    api().POST(
      "/tenants/{tenant_id}/cash-registers/{register_id}/counts/{count_id}/variance/post",
      {
        params: {
          path: {
            tenant_id: tenantId,
            register_id: registerId,
            count_id: countId,
          },
        },
      },
    ),
  )
}

/** Export CSV des arrêtés (mêmes chiffres que l'écran). */
export async function downloadCashCountsCsv(
  tenantId: string,
  registerId: string,
): Promise<void> {
  const version = getSessionVersion()
  const response = await fetch(
    `${getBaseUrl()}/tenants/${encodeURIComponent(tenantId)}/cash-registers/${encodeURIComponent(registerId)}/counts.csv`,
    authFetchInit("GET"),
  )
  if (!isCurrentSession(version)) {
    throw new ApiError("unauthorized", "La session API a changé", 401)
  }
  if (!response.ok) {
    const body = (await response.json().catch(() => null)) as
      | { error?: string }
      | null
    throw toApiError(response.status, body ?? undefined)
  }
  const blob = await response.blob()
  const url = URL.createObjectURL(blob)
  const link = document.createElement("a")
  link.href = url
  link.download = "arretes-caisse.csv"
  link.click()
  URL.revokeObjectURL(url)
}

// --- Cahier : routes existantes du rapprochement ----------------
// La caisse est le compte financier du cahier : ses lignes sont
// les statement-lines de ce compte, rapprochées par les mêmes
// suggestions / match / ignore que l'écran Rapprochement.

export function loadCashBookLines(
  tenantId: string,
  registerId: string,
  signal?: AbortSignal,
) {
  return loadStatementLines(tenantId, registerId, signal)
}

export function loadLineSuggestions(
  tenantId: string,
  lineId: string,
  signal?: AbortSignal,
) {
  return callApi(
    api().GET("/tenants/{tenant_id}/match-suggestions", {
      params: {
        path: { tenant_id: tenantId },
        query: { statement_line_id: lineId },
      },
      signal,
    }),
  )
}

export function matchCashLine(
  tenantId: string,
  lineId: string,
  suggestionId: string,
) {
  return callApi(
    api().POST("/tenants/{tenant_id}/statement-lines/{line_id}/match", {
      params: { path: { tenant_id: tenantId, line_id: lineId } },
      body: { suggestion_id: suggestionId },
    }),
  )
}

export function ignoreCashLine(tenantId: string, lineId: string) {
  return callApi(
    api().POST("/tenants/{tenant_id}/statement-lines/{line_id}/ignore", {
      params: { path: { tenant_id: tenantId, line_id: lineId } },
      body: {},
    }),
  )
}

// --- Présentation ------------------------------------------------

/** Identifiants de justificatifs saisis (un par ligne ou virgules). */
export function parseDocumentIds(raw: string): string[] {
  const seen = new Set<string>()
  const ids: string[] = []
  for (const part of raw.split(/[\s,;]+/)) {
    const id = part.trim()
    if (id !== "" && !seen.has(id)) {
      seen.add(id)
      ids.push(id)
    }
  }
  return ids
}

/** Avertissement d'arrêté, quelle que soit sa forme serveur. */
export function warningLabel(warning: unknown): string {
  if (typeof warning === "string") return warning
  if (warning !== null && typeof warning === "object") {
    const record = warning as Record<string, unknown>
    if (typeof record.message === "string" && record.message !== "")
      return record.message
    if (record.code === "unmatched_cash_book_lines") {
      const count = typeof record.count === "number" ? record.count : null
      const acknowledged = record.acknowledged === true
      const lines =
        count === null
          ? "Lignes du cahier non rapprochées à la date de l'arrêté"
          : `${count} ligne${count > 1 ? "s" : ""} du cahier non rapprochée${count > 1 ? "s" : ""} à la date de l'arrêté`
      return acknowledged ? `${lines} (acquitté)` : lines
    }
    if (typeof record.code === "string" && record.code !== "")
      return record.code
  }
  return "Avertissement du serveur"
}

export function varianceStatusLabel(status: string | null): string {
  switch (status) {
    case null:
    case "":
      return "Aucune régularisation"
    case "DRAFT":
      return "Brouillon de régularisation"
    case "POSTED":
      return "Régularisation comptabilisée"
    case "PENDING_HITL":
      return "Régularisation à valider"
    case "REJECTED":
      return "Régularisation rejetée"
    default:
      return status
  }
}

/** Écart nul (chaîne XOF) : aucune régularisation à créer. */
export function isZeroXof(value: string): boolean {
  return /^-?0+$/.test(value.trim())
}

/** Date du jour ISO locale (arrêté par défaut). */
export function todayIso(now: Date = new Date()): string {
  const pad = (value: number) => String(value).padStart(2, "0")
  return `${now.getFullYear()}-${pad(now.getMonth() + 1)}-${pad(now.getDate())}`
}
