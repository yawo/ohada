// Déclaration TVA du mois (#201) : types et appels de l'écran
// TVA. Le serveur calcule (registre, report du crédit, contrôles,
// écart de dépôt) ; l'écran affiche, filtre le registre, télécharge
// les CSV serveur (mêmes chiffres) et enregistre le dépôt manuel.
// Aucun montant en flottant, aucun total recalculé côté client.

import { api, authFetchInit, callApi, type ApiClient } from "../../api/client.ts"
import { getBaseUrl } from "../../api/config.ts"
import type { components } from "../../api/schema.d.ts"

export type VatDeclaration = components["schemas"]["VatDeclaration"]
export type VatDeclarationControl =
  components["schemas"]["VatDeclarationControl"]
export type VatRateSplitBucket = components["schemas"]["VatRateSplitBucket"]
export type VatRegisterRow = components["schemas"]["VatRegisterRow"]
export type VatRegisterPage = components["schemas"]["VatRegisterPage"]
export type VatFiling = components["schemas"]["VatFiling"]

/** Mois courant au format YYYY-MM (défaut de l'écran). */
export function currentPeriod(now: Date = new Date()): string {
  const pad = (value: number) => String(value).padStart(2, "0")
  return `${now.getFullYear()}-${pad(now.getMonth() + 1)}`
}

/** Mois décalé de `delta` mois (navigation précédent/suivant). */
export function shiftPeriod(period: string, delta: number): string {
  const year = Number(period.slice(0, 4))
  const month = Number(period.slice(5, 7))
  const total = year * 12 + (month - 1) + delta
  const nextYear = Math.floor(total / 12)
  const nextMonth = (total % 12) + 1
  return `${nextYear}-${String(nextMonth).padStart(2, "0")}`
}

export function loadVatDeclaration(
  tenantId: string,
  period: string,
  signal?: AbortSignal,
  client: ApiClient = api(),
) {
  return callApi(
    client.GET("/tenants/{tenant_id}/vat/declarations/{period}", {
      params: { path: { tenant_id: tenantId, period } as never },
      signal,
    }),
  )
}

export interface RegisterFilter {
  direction?: "COLLECTED" | "DEDUCTIBLE"
  q?: string
  cursor?: string
  limit?: number
}

export function loadVatRegister(
  tenantId: string,
  period: string,
  filter: RegisterFilter = {},
  signal?: AbortSignal,
  client: ApiClient = api(),
) {
  return callApi(
    client.GET("/tenants/{tenant_id}/vat/declarations/{period}/register", {
      params: {
        path: { tenant_id: tenantId, period } as never,
        query: {
          limit: filter.limit ?? 100,
          ...(filter.cursor ? { cursor: filter.cursor } : {}),
          ...(filter.direction ? { direction: filter.direction } : {}),
          ...(filter.q ? { q: filter.q } : {}),
        },
      },
      signal,
    }),
  )
}

// Dépôt/révocation en vol, suivis hors composant : quitter
// l'écran et revenir pendant l'appel ne réactive pas le formulaire
// et ne relance pas un second envoi ; la promesse en cours est
// partagée (le serveur refuse en outre tout double dépôt actif).
const pendingFilings = new Map<string, Promise<VatDeclaration>>()
const pendingRevokes = new Map<string, Promise<VatDeclaration>>()

export function isFilingPending(tenantId: string, period: string): boolean {
  return pendingFilings.has(`${tenantId}:${period}`)
}

export function isRevokePending(filingId: string): boolean {
  return pendingRevokes.has(filingId)
}

export function fileVatDeclaration(
  tenantId: string,
  period: string,
  input: { filedAt: string; reference: string; note: string },
  client: ApiClient = api(),
): Promise<VatDeclaration> {
  const key = `${tenantId}:${period}`
  const pending = pendingFilings.get(key)
  if (pending) return pending
  const promise = callApi(
    client.POST("/tenants/{tenant_id}/vat/declarations/{period}/filing", {
      params: { path: { tenant_id: tenantId, period } as never },
      body: {
        filed_at: input.filedAt,
        reference: input.reference.trim() === "" ? null : input.reference.trim(),
        note: input.note.trim() === "" ? null : input.note.trim(),
      },
    }),
  ).finally(() => {
    pendingFilings.delete(key)
  })
  pendingFilings.set(key, promise)
  return promise
}

export function revokeVatFiling(
  tenantId: string,
  period: string,
  filingId: string,
  note: string,
  client: ApiClient = api(),
): Promise<VatDeclaration> {
  const pending = pendingRevokes.get(filingId)
  if (pending) return pending
  const promise = callApi(
    client.DELETE(
      "/tenants/{tenant_id}/vat/declarations/{period}/filing/{filing_id}",
      {
        params: {
          path: { tenant_id: tenantId, period, filing_id: filingId } as never,
        },
        body: { note: note.trim() },
      },
    ),
  ).finally(() => {
    pendingRevokes.delete(filingId)
  })
  pendingRevokes.set(filingId, promise)
  return promise
}

/** CSV serveur (déclaration ou registre) : mêmes chiffres que l'écran. */
export async function downloadVatCsv(
  tenantId: string,
  period: string,
  kind: "declaration" | "register",
): Promise<void> {
  const url =
    `${getBaseUrl()}/tenants/${encodeURIComponent(tenantId)}` +
    `/vat/declarations/${encodeURIComponent(period)}/${kind}.csv`
  const response = await fetch(url, authFetchInit("GET"))
  if (!response.ok) throw new Error(`Export CSV impossible (${response.status})`)
  const blob = await response.blob()
  const objectUrl = URL.createObjectURL(blob)
  const link = document.createElement("a")
  link.href = objectUrl
  link.download =
    kind === "declaration"
      ? `declaration-tva-${period}.csv`
      : `registre-tva-${period}.csv`
  link.click()
  URL.revokeObjectURL(objectUrl)
}

const CONTROL_LABELS: Record<VatDeclarationControl["code"], string> = {
  PENDING_HITL_PIECES:
    "Pièces en attente de validation datées dans le mois (exclues du calcul)",
  UNPOSTED_ENTRIES:
    "Écritures non comptabilisées datées dans le mois (exclues du calcul)",
  BLOCKED_PIECES: "Dossiers bloqués datés dans le mois (exclus du calcul)",
  UNKNOWN_TAX_RULE: "Lignes TVA sans règle connue du pack (seau « règle inconnue »)",
  UNVERIFIED_TAX_RULE: "Lignes TVA sous règle du pack non vérifiée",
  BASE_NOT_ALLOCATED: "Bases HT non ventilables ligne à ligne (affichées « — »)",
  UNVERIFIED_VAT_MAPPINGS: "Mappings TVA du pack non vérifiés",
  VAT_NOT_LIABLE: "Dossier déclaré non assujetti à la TVA",
  VAT_SITUATION_UNDECLARED: "Situation TVA du dossier non déclarée",
  PRIOR_CREDIT_NOT_BOOKED:
    "Crédit du mois précédent non comptabilisé sur le compte de crédit du pack",
  PRIOR_CREDIT_EXCESS:
    "Solde du compte de crédit supérieur au crédit attendu du mois précédent",
  CREDIT_ACCOUNT_CREDIT_BALANCE: "Compte de crédit de TVA en solde créditeur",
  FILING_DRIFT: "Écart entre les totaux déposés et les totaux recalculés",
}

export function vatControlLabel(code: VatDeclarationControl["code"]): string {
  return CONTROL_LABELS[code]
}

/** Écran cible d'un contrôle (route de l'application). */
export function vatControlScreenPath(
  screen: VatDeclarationControl["screen"],
): string {
  switch (screen) {
    case "hitl":
      return "/invoices"
    case "ledger":
      return "/ledger"
    case "reports":
      return "/etats"
    case "settings":
      return "/settings"
    case "vat":
      return "/etats/tva"
  }
}

export function vatControlScreenLabel(
  screen: VatDeclarationControl["screen"],
): string {
  switch (screen) {
    case "hitl":
      return "Factures / HITL"
    case "ledger":
      return "Grand livre"
    case "reports":
      return "États"
    case "settings":
      return "Réglages"
    case "vat":
      return "TVA"
  }
}

const ROLE_LABELS: Record<VatRegisterRow["role"], string> = {
  VAT_COLLECTED: "TVA collectée",
  VAT_RECOVERABLE_FIXED_ASSETS: "TVA récupérable sur immobilisations",
  VAT_RECOVERABLE_PURCHASES: "TVA récupérable sur achats",
  VAT_RECOVERABLE_OTHER_1: "TVA récupérable sur transport",
  VAT_RECOVERABLE_OTHER_2: "TVA récupérable sur services extérieurs",
}

export function vatRoleLabel(role: VatRegisterRow["role"]): string {
  return ROLE_LABELS[role]
}

/** 1800 bp -> « 18 % », 900 bp -> « 9 % », null -> « règle inconnue ». */
export function formatRateBp(rateBp: number | null): string {
  if (rateBp === null) return "règle inconnue"
  return `${new Intl.NumberFormat("fr-FR", {
    maximumFractionDigits: 2,
  }).format(rateBp / 100)} %`
}

/** Champ d'écart de dépôt en français. */
export function driftFieldLabel(field: string): string {
  switch (field) {
    case "collected_xof":
      return "TVA collectée"
    case "recoverable_total_xof":
      return "TVA récupérable totale"
    case "prior_credit_xof":
      return "Crédit antérieur"
    case "net_due_xof":
      return "TVA nette due"
    case "credit_to_carry_xof":
      return "Crédit à reporter"
    default:
      return field
  }
}
