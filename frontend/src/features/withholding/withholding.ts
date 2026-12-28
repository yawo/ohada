// Retenues TG art. 98/99 (#192) : types et appels de l'écran
// récap/attestation et du panneau de revue HITL. Le backend
// décide (règle, taux, compte du pack) ; l'écran affiche le motif
// structuré persisté et ne recalcule jamais une retenue.

import { api, authFetchInit, callApi } from "../../api/client.ts"
import { getBaseUrl } from "../../api/config.ts"

export interface WithholdingMotive {
  code: string
  message: string
  rule_id: string | null
  rate_bp: number | null
  base_xof: number
  attestation_status: string
  attestation_expiry: string | null
  has_nif: boolean
  is_resident: boolean | null
  subject: boolean | null
  confidence_bp: number | null
}

export interface WithholdingView {
  nature: string
  rule_id: string
  rate_bp: number
  base_xof: string
  amount_xof: string
  account_code: string
  account_label: string
  third_party_id: string | null
  supplier_name: string | null
  annexe_nominative_required: boolean
  deadline: string
  motive: WithholdingMotive | null
}

/** Retenue persistée dans tax_context, ou null si absente. */
export function withholdingFromTaxContext(
  taxContext: unknown,
): WithholdingView | null {
  if (taxContext === null || typeof taxContext !== "object") return null
  const withholding = (taxContext as Record<string, unknown>).withholding
  if (withholding === null || typeof withholding !== "object") return null
  const w = withholding as Record<string, unknown>
  if (typeof w.rule_id !== "string" || typeof w.amount_xof !== "string") {
    return null
  }
  return {
    nature: String(w.nature ?? ""),
    rule_id: w.rule_id,
    rate_bp: Number(w.rate_bp ?? 0),
    base_xof: String(w.base_xof ?? "0"),
    amount_xof: w.amount_xof,
    account_code: String(w.account_code ?? ""),
    account_label: String(w.account_label ?? ""),
    third_party_id:
      typeof w.third_party_id === "string" ? w.third_party_id : null,
    supplier_name:
      typeof w.supplier_name === "string" ? w.supplier_name : null,
    annexe_nominative_required: w.annexe_nominative_required === true,
    deadline: String(w.deadline ?? ""),
    motive:
      w.motive !== null && typeof w.motive === "object"
        ? (w.motive as WithholdingMotive)
        : null,
  }
}

/** Motif explicite sans retenue (inconnu, dispense…), ou null. */
export function withholdingMotiveFromTaxContext(
  taxContext: unknown,
): WithholdingMotive | null {
  if (taxContext === null || typeof taxContext !== "object") return null
  const motive = (taxContext as Record<string, unknown>).withholding_motive
  if (motive === null || typeof motive !== "object") return null
  const m = motive as Record<string, unknown>
  if (typeof m.code !== "string" || typeof m.message !== "string") return null
  return motive as WithholdingMotive
}

/** 300 bp -> « 3 % », 150 bp -> « 1,5 % ». */
export function formatRateBp(rateBp: number): string {
  const pct = rateBp / 100
  return `${new Intl.NumberFormat("fr-FR", {
    maximumFractionDigits: 2,
  }).format(pct)} %`
}

export interface RecapMonth {
  month: string
  nature: string
  article: string
  base_xof: string
  total_xof: string
  deadline: string
}

export interface RecapSupplier {
  month: string
  nature: string
  rule_id: string
  article: string
  third_party_id: string | null
  supplier_name: string
  rate_bp: number
  base_xof: string
  amount_xof: string
  deadline: string
  annexe_nominative_required: boolean
}

export interface WithholdingsRecap {
  from: string
  to: string
  months: RecapMonth[]
  suppliers: RecapSupplier[]
  total_xof: string
}

export async function loadWithholdings(
  tenantId: string,
  from: string,
  to: string,
  signal?: AbortSignal,
): Promise<WithholdingsRecap> {
  const data = await callApi(
    api().GET("/tenants/{tenant_id}/withholdings", {
      params: {
        path: { tenant_id: tenantId },
        query: { from, to, format: "json" },
      },
      signal,
    }),
  )
  return data as unknown as WithholdingsRecap
}

/** CSV du même récap (mêmes lignes agrégées que l'écran). */
export async function downloadWithholdingsCsv(
  tenantId: string,
  from: string,
  to: string,
): Promise<void> {
  const url =
    `${getBaseUrl()}/tenants/${encodeURIComponent(tenantId)}/withholdings` +
    `?from=${encodeURIComponent(from)}&to=${encodeURIComponent(to)}&format=csv`
  const response = await fetch(url, authFetchInit("GET"))
  if (!response.ok) throw new Error(`Export CSV impossible (${response.status})`)
  const blob = await response.blob()
  const objectUrl = URL.createObjectURL(blob)
  const link = document.createElement("a")
  link.href = objectUrl
  link.download = "retenues-tg.csv"
  link.click()
  URL.revokeObjectURL(objectUrl)
}

export interface AttestationLine {
  month: string
  nature: string
  rule_id: string
  article: string
  article_reference: string
  rate_bp: number
  base_xof: string
  amount_xof: string
  remittance_deadline: string
  annexe_nominative_required: boolean
}

export interface AnnexeRow {
  entry_id: string
  entry_date: string
  supplier_name: string
  base_xof: string
  rate_bp: number
  amount_xof: string
  deadline: string
}

export interface WithholdingAttestation {
  cabinet_name: string | null
  cabinet_tax_id: string | null
  cabinet_legal_address: string | null
  supplier: { id: string; name: string; tax_id: string | null }
  from: string
  to: string
  lines: AttestationLine[]
  total_base_xof: string
  total_amount_xof: string
  annexe_nominative: AnnexeRow[]
}

export async function loadAttestation(
  tenantId: string,
  thirdPartyId: string,
  from: string,
  to: string,
  signal?: AbortSignal,
): Promise<WithholdingAttestation> {
  const data = await callApi(
    api().GET("/tenants/{tenant_id}/withholdings/attestation", {
      params: {
        path: { tenant_id: tenantId },
        query: { third_party_id: thirdPartyId, from, to },
      },
      signal,
    }),
  )
  return data as unknown as WithholdingAttestation
}

export interface ThirdPartyMarking {
  id: string
  kind: string
  name: string
  tax_id: string | null
  is_resident: boolean | null
  withholding_subject: boolean | null
}

export async function loadThirdParties(
  tenantId: string,
  signal?: AbortSignal,
): Promise<ThirdPartyMarking[]> {
  const data = await callApi(
    api().GET("/tenants/{tenant_id}/third-parties", {
      params: { path: { tenant_id: tenantId } },
      signal,
    }),
  )
  return data.third_parties as ThirdPartyMarking[]
}

/** Marquage cabinet (scope hitl, audité côté serveur). */
export async function patchThirdPartyMarking(
  tenantId: string,
  thirdPartyId: string,
  patch: {
    is_resident?: boolean | null
    withholding_subject?: boolean | null
  },
): Promise<ThirdPartyMarking> {
  const data = await callApi(
    api().PATCH("/tenants/{tenant_id}/third-parties/{third_party_id}", {
      params: {
        path: { tenant_id: tenantId, third_party_id: thirdPartyId },
      },
      body: patch,
    }),
  )
  return data as ThirdPartyMarking
}
