// Lettrage et balance âgée (#202) : types locaux de la feature
// (le contrat backend n'est pas encore dans schema.d.ts, qui
// n'est pas touché) et appels via le client API existant — même
// auth (cookie/CSRF ou Bearer), même normalisation d'erreur.
// Le serveur calcule soldes, restants, âges, suggestions et
// tranches ; l'écran ne recalcule aucun total. Montants XOF en
// chaînes entières, jamais en flottant.

import { api, authFetchInit, callApi, type ApiClient } from "../../api/client.ts"
import { getBaseUrl } from "../../api/config.ts"
import { formatXof, parseXof, serializeXof } from "../../lib/money.ts"
import type { ThirdParty } from "../third-parties/thirdParties.ts"

export type OpenItemKind = "INVOICE" | "SETTLEMENT"

export interface OpenItem {
  line_id: string
  entry_id: string
  entry_date: string
  due_date: string | null
  age_basis_date: string | null
  age_days: number | null
  kind: OpenItemKind
  account_code: string
  label: string | null
  reference: string | null
  debit_xof: string
  credit_xof: string
  amount_xof: string
  allocated_xof: string
  remaining_xof: string
  missing_due_date: boolean
}

/**
 * Totaux serveur des postes ouverts. Les clés connues sont
 * affichées ; toute autre clé montant est ignorée plutôt
 * qu'inventée (le solde fait foi via le relevé).
 */
export interface OpenItemsTotals {
  invoice_remaining_xof?: string
  invoices_remaining_xof?: string
  open_invoices_xof?: string
  settlement_remaining_xof?: string
  settlements_remaining_xof?: string
  unallocated_settlements_xof?: string
  balance_xof?: string
  net_xof?: string
  [key: string]: string | number | undefined
}

export interface OpenItems {
  third_party: ThirdParty
  items: OpenItem[]
  totals: OpenItemsTotals
}

export interface StatementLine {
  line_id: string
  entry_id: string
  entry_date: string
  due_date: string | null
  label: string | null
  account_code: string
  debit_xof: string
  credit_xof: string
  running_balance_xof: string
  remaining_xof: string | null
  kind: OpenItemKind | string | null
}

export interface LettrageAllocation {
  id: string
  debit_line_id: string
  credit_line_id: string
  amount_xof: string
  source: string
  created_at: string
  created_by: string | null
  released_at: string | null
  released_by: string | null
  release_note: string | null
}

export interface ThirdPartyStatement {
  third_party: ThirdParty
  from: string | null
  to: string | null
  opening_balance_xof: string
  closing_balance_xof: string
  lines: StatementLine[]
  allocations: LettrageAllocation[]
}

export interface LettrageSuggestion {
  debit_line_id: string
  credit_line_id: string
  invoice_line_id: string
  settlement_line_id: string
  third_party_id: string
  third_party_name: string
  account_code: string
  amount_xof: string
  rule: string
  score: number
  invoice_date: string
  due_date: string | null
  settlement_date: string
  invoice_remaining_xof: string
  settlement_remaining_xof: string
  reference: string | null
}

export type AgedKind = "CUSTOMER" | "SUPPLIER"

export interface AgedTranches {
  not_due_xof: string
  days_1_30_xof: string
  days_31_60_xof: string
  days_61_90_xof: string
  over_90_xof: string
}

export interface AgedRow extends AgedTranches {
  third_party_id: string
  third_party_name: string
  kind: AgedKind | string
  account_code: string
  total_xof: string
  missing_due_date_count: number
  missing_due_date_xof: string
}

export interface AgedWithoutThirdParty extends AgedTranches {
  kind: AgedKind | string
  account_code: string
  total_xof: string
  missing_due_date_count: number
  missing_due_date_xof: string
}

export interface AgedBalance {
  as_of: string
  kind: AgedKind | string
  rows: AgedRow[]
  without_third_party: AgedWithoutThirdParty[]
  // Deux totaux serveur, comme le CSV (total_tiers /
  // total_sans_tiers) : jamais un total général partiel.
  totals: { tranches: AgedTranches; total_xof: string }
  without_totals: { tranches: AgedTranches; total_xof: string }
  unallocated_settlements_xof: string
}

// Le client typé ne connaît pas encore ces routes : on passe par
// sa mécanique (middleware auth/CSRF/session) avec des chemins
// bruts, sans toucher au schéma généré.
type RawResult = {
  data?: unknown
  error?: { error?: string }
  response: Response
}
type RawClient = {
  GET: (path: string, init: unknown) => Promise<RawResult>
  POST: (path: string, init: unknown) => Promise<RawResult>
  DELETE: (path: string, init: unknown) => Promise<RawResult>
}

function raw(client: ApiClient): RawClient {
  return client as unknown as RawClient
}

async function call<T>(promise: Promise<RawResult>): Promise<T> {
  return callApi(promise) as Promise<T>
}


type RawRecord = Record<string, unknown>
const rec = (v: unknown): RawRecord => (v && typeof v === "object" ? v as RawRecord : {})
const str = (v: unknown): string => typeof v === "string" ? v : ""
const strOrNull = (v: unknown): string | null => typeof v === "string" ? v : null
const num = (v: unknown): number => typeof v === "number" ? v : 0
function ageDays(basis: string | null): number | null {
  if (!basis) return null
  const then = Date.parse(`${basis}T00:00:00Z`)
  if (Number.isNaN(then)) return null
  const now = new Date(); const today = Date.UTC(now.getFullYear(), now.getMonth(), now.getDate())
  return Math.round((today - then) / 86400000)
}
function normalizeItem(raw: unknown): OpenItem {
  const r = rec(raw); const basis = strOrNull(r.effective_due_date) ?? strOrNull(r.age_basis_date) ?? strOrNull(r.due_date) ?? strOrNull(r.entry_date)
  return { line_id:str(r.line_id), entry_id:str(r.entry_id), entry_date:str(r.entry_date), due_date:strOrNull(r.due_date), age_basis_date:basis, age_days: typeof r.age_days === "number" ? r.age_days : ageDays(basis), kind: (r.direction === "PAYMENT" || r.kind === "SETTLEMENT") ? "SETTLEMENT" : "INVOICE", account_code:str(r.account_code), label:strOrNull(r.label), reference:strOrNull(r.reference), debit_xof:str(r.debit_xof)||"0", credit_xof:str(r.credit_xof)||"0", amount_xof:str(r.amount_xof)||"0", allocated_xof:str(r.allocated_xof)||"0", remaining_xof:str(r.remaining_xof)||"0", missing_due_date: r.missing_due_date === true }
}
function normalizeOpenItems(raw: unknown): OpenItems {
  const r=rec(raw); const totals=rec(r.totals)
  return { third_party: rec(r.third_party) as unknown as ThirdParty, items: Array.isArray(r.items)?r.items.map(normalizeItem):[], totals:{ invoice_remaining_xof:strOrNull(totals.invoice_remaining_xof)??undefined, settlement_remaining_xof:(strOrNull(totals.payment_remaining_xof)??strOrNull(totals.settlement_remaining_xof))??undefined } }
}
function normalizeStatement(raw: unknown): ThirdPartyStatement {
  const r=rec(raw); const accounts=Array.isArray(r.accounts)?r.accounts:[]
  const lines = accounts.flatMap((a)=>{ const acct=rec(a); return (Array.isArray(acct.lines)?acct.lines:[]).map((l)=>{ const item=normalizeItem(l); const lr=rec(l); return {...item, running_balance_xof:str(lr.running_balance_xof)||"0"} }) })
  const direct = Array.isArray(r.lines)?r.lines.map((l)=>{const item=normalizeItem(l); return {...item, running_balance_xof:str(rec(l).running_balance_xof)||"0"}}):[]
  return { third_party: rec(r.third_party) as unknown as ThirdParty, from:strOrNull(r.from), to:strOrNull(r.to), opening_balance_xof:str(r.opening_balance_xof)||"0", closing_balance_xof:str(r.closing_balance_xof)||"0", lines: lines.length?lines:direct, allocations: Array.isArray(r.allocations)?r.allocations as LettrageAllocation[]:[] }
}
function normalizeSuggestions(raw: unknown): {suggestions:LettrageSuggestion[]} {
  const r=rec(raw); const list=Array.isArray(r.suggestions)?r.suggestions:[]
  return { suggestions:list.map((s)=>{const x=rec(s); return { debit_line_id:str(x.debit_line_id), credit_line_id:str(x.credit_line_id), invoice_line_id:str(x.invoice_line_id), settlement_line_id:str(x.payment_line_id)||str(x.settlement_line_id), third_party_id:str(x.third_party_id), third_party_name:str(x.third_party_name), account_code:str(x.account_code), amount_xof:str(x.amount_xof), rule:str(x.rule), score:num(x.score), invoice_date:str(x.invoice_entry_date)||str(x.invoice_date), due_date:strOrNull(x.invoice_due_date)??strOrNull(x.due_date), settlement_date:str(x.payment_entry_date)||str(x.settlement_date), invoice_remaining_xof:str(x.invoice_remaining_xof), settlement_remaining_xof:str(x.payment_remaining_xof)||str(x.settlement_remaining_xof), reference:strOrNull(x.reference) }}) }
}
function tranches(r:RawRecord): AgedTranches { const b=rec(r.buckets); const pick=(k:string)=>str(b[k])||str(r[k])||"0"; return {not_due_xof:pick("not_due_xof"),days_1_30_xof:pick("days_1_30_xof"),days_31_60_xof:pick("days_31_60_xof"),days_61_90_xof:pick("days_61_90_xof"),over_90_xof:pick("over_90_xof")} }
function normalizeAged(raw: unknown): AgedBalance {
  const r=rec(raw); const row=(v:unknown):AgedRow=>{const x=rec(v); return {...tranches(x),third_party_id:str(x.third_party_id),third_party_name:str(x.third_party_name),kind:str(x.third_party_kind)||str(x.kind),account_code:str(x.account_code),total_xof:str(x.open_invoice_xof)||str(x.total_xof)||"0",missing_due_date_count:num(x.missing_due_date_count),missing_due_date_xof:str(x.missing_due_date_xof)||"0"}}
  const withoutRaw=rec(r.without_third_party); const withoutList=Array.isArray(r.without_third_party)?r.without_third_party:(Array.isArray(withoutRaw.rows)?withoutRaw.rows:[])
  const totals=rec(r.totals); const withoutTotals=rec(withoutRaw.totals)
  return { as_of:str(r.as_of), kind:str(r.kind), rows:Array.isArray(r.rows)?r.rows.map(row):[], without_third_party:withoutList.map(row), totals:{tranches:tranches(totals),total_xof:str(totals.open_invoice_xof)||str(totals.total_xof)||"0"}, without_totals:{tranches:tranches(withoutTotals),total_xof:str(withoutTotals.open_invoice_xof)||str(withoutTotals.total_xof)||"0"}, unallocated_settlements_xof:str(totals.unallocated_payment_xof)||str(r.unallocated_settlements_xof)||"0" }
}

export function loadOpenItems(
  tenantId: string,
  thirdPartyId: string,
  signal?: AbortSignal,
  client: ApiClient = api(),
): Promise<OpenItems> {
  return call<unknown>(
    raw(client).GET(
      "/tenants/{tenant_id}/third-parties/{third_party_id}/open-items",
      {
        params: { path: { tenant_id: tenantId, third_party_id: thirdPartyId } },
        signal,
      },
    ),
  ).then(normalizeOpenItems)
}

export function loadStatement(
  tenantId: string,
  thirdPartyId: string,
  period: { from?: string; to?: string } = {},
  signal?: AbortSignal,
  client: ApiClient = api(),
): Promise<ThirdPartyStatement> {
  return call<unknown>(
    raw(client).GET(
      "/tenants/{tenant_id}/third-parties/{third_party_id}/statement",
      {
        params: {
          path: { tenant_id: tenantId, third_party_id: thirdPartyId },
          query: {
            ...(period.from ? { from: period.from } : {}),
            ...(period.to ? { to: period.to } : {}),
          },
        },
        signal,
      },
    ),
  ).then(normalizeStatement)
}

export function loadSuggestions(
  tenantId: string,
  thirdPartyId: string,
  limit = 20,
  signal?: AbortSignal,
  client: ApiClient = api(),
): Promise<{ suggestions: LettrageSuggestion[] }> {
  return call<unknown>(
    raw(client).GET("/tenants/{tenant_id}/lettrage/suggestions", {
      params: {
        path: { tenant_id: tenantId },
        query: { third_party_id: thirdPartyId, limit },
      },
      signal,
    }),
  ).then(normalizeSuggestions)
}

// Envois en vol suivis hors composant : quitter la fiche et
// revenir (ou double-clic) ne relance pas un second lettrage /
// délettrage ; la promesse en cours est partagée.
const pendingCreates = new Map<string, Promise<LettrageAllocation>>()
const pendingReleases = new Map<string, Promise<unknown>>()

export function isCreatePending(key: string): boolean {
  return pendingCreates.has(key)
}

export function allocationKey(
  tenantId: string,
  debitLineId: string,
  creditLineId: string,
  amountXof: string,
): string {
  return `${tenantId}:${debitLineId}:${creditLineId}:${amountXof}`
}

export function createAllocation(
  tenantId: string,
  input: {
    debitLineId: string
    creditLineId: string
    amountXof: string
    source: "MANUAL" | "AUTO"
  },
  client: ApiClient = api(),
): Promise<LettrageAllocation> {
  const key = allocationKey(
    tenantId,
    input.debitLineId,
    input.creditLineId,
    input.amountXof,
  )
  const pending = pendingCreates.get(key)
  if (pending) return pending
  const promise = call<LettrageAllocation>(
    raw(client).POST("/tenants/{tenant_id}/lettrage/allocations", {
      params: { path: { tenant_id: tenantId } },
      body: {
        debit_line_id: input.debitLineId,
        credit_line_id: input.creditLineId,
        amount_xof: input.amountXof,
        source: input.source,
      },
    }),
  ).finally(() => {
    pendingCreates.delete(key)
  })
  pendingCreates.set(key, promise)
  return promise
}

export function releaseAllocation(
  tenantId: string,
  allocationId: string,
  note: string,
  client: ApiClient = api(),
): Promise<unknown> {
  const pending = pendingReleases.get(allocationId)
  if (pending) return pending
  const promise = call(
    raw(client).DELETE(
      "/tenants/{tenant_id}/lettrage/allocations/{allocation_id}",
      {
        params: { path: { tenant_id: tenantId, allocation_id: allocationId } },
        body: { note: note.trim() },
      },
    ),
  ).finally(() => {
    pendingReleases.delete(allocationId)
  })
  pendingReleases.set(allocationId, promise)
  return promise
}

export function loadAgedBalance(
  tenantId: string,
  asOf: string,
  kind: AgedKind,
  signal?: AbortSignal,
  client: ApiClient = api(),
): Promise<AgedBalance> {
  return call<unknown>(
    raw(client).GET("/tenants/{tenant_id}/reports/aged-balance", {
      params: {
        path: { tenant_id: tenantId },
        query: { as_of: asOf, kind },
      },
      signal,
    }),
  ).then(normalizeAged)
}

/** URL du CSV serveur de la balance âgée (mêmes chiffres). */
export function agedBalanceCsvUrl(
  tenantId: string,
  asOf: string,
  kind: AgedKind,
  baseUrl: string = getBaseUrl(),
): string {
  const query = new URLSearchParams({ as_of: asOf, kind })
  return (
    `${baseUrl}/tenants/${encodeURIComponent(tenantId)}` +
    `/reports/aged-balance.csv?${query.toString()}`
  )
}

/** Télécharge le CSV serveur (auth du client existant). */
export async function downloadAgedBalanceCsv(
  tenantId: string,
  asOf: string,
  kind: AgedKind,
): Promise<void> {
  const response = await fetch(
    agedBalanceCsvUrl(tenantId, asOf, kind),
    authFetchInit("GET"),
  )
  if (!response.ok) {
    throw new Error(`Export CSV impossible (${response.status})`)
  }
  const blob = await response.blob()
  const objectUrl = URL.createObjectURL(blob)
  const link = document.createElement("a")
  link.href = objectUrl
  link.download = `balance-agee-${kind === "CUSTOMER" ? "clients" : "fournisseurs"}-${asOf}.csv`
  link.click()
  URL.revokeObjectURL(objectUrl)
}

/** Date du jour ISO locale (arrêté par défaut). */
export function todayIso(now: Date = new Date()): string {
  const pad = (value: number) => String(value).padStart(2, "0")
  return `${now.getFullYear()}-${pad(now.getMonth() + 1)}-${pad(now.getDate())}`
}

/**
 * Sens débit/crédit d'une paire facture + règlement : la ligne
 * au débit d'un côté, au crédit de l'autre. Deux lignes du même
 * sens ne se lettrent pas (le serveur trancherait, l'écran
 * refuse avant envoi plutôt que d'inventer un sens).
 */
export function debitCreditPair(
  invoice: OpenItem,
  settlement: OpenItem,
): { debitLineId: string; creditLineId: string } | null {
  const side = (item: OpenItem) =>
    !parseXof(item.debit_xof).isZero()
      ? "DEBIT"
      : !parseXof(item.credit_xof).isZero()
        ? "CREDIT"
        : null
  const invoiceSide = side(invoice)
  const settlementSide = side(settlement)
  if (!invoiceSide || !settlementSide || invoiceSide === settlementSide) {
    return null
  }
  return invoiceSide === "DEBIT"
    ? { debitLineId: invoice.line_id, creditLineId: settlement.line_id }
    : { debitLineId: settlement.line_id, creditLineId: invoice.line_id }
}

export type AmountCheck =
  | { ok: true; amountXof: string }
  | { ok: false; error: string }

/**
 * Montant de lettrage (partiel admis) : entier XOF strictement
 * positif, au plus le plus petit des deux restants serveur.
 */
export function checkAllocationAmount(
  rawAmount: string,
  invoiceRemainingXof: string,
  settlementRemainingXof: string,
): AmountCheck {
  const cleaned = rawAmount.replace(/[\s\u00a0\u202f]/g, "")
  if (cleaned === "") return { ok: false, error: "Montant requis." }
  let amount
  try {
    amount = parseXof(cleaned)
  } catch {
    return { ok: false, error: "Montant entier en XOF attendu." }
  }
  if (amount.lte(0)) {
    return { ok: false, error: "Le montant doit être positif." }
  }
  const cap = parseXof(invoiceRemainingXof).lt(parseXof(settlementRemainingXof))
    ? parseXof(invoiceRemainingXof)
    : parseXof(settlementRemainingXof)
  if (amount.gt(cap)) {
    return {
      ok: false,
      error: `Montant supérieur au restant lettrable (${serializeXof(cap)} XOF).`,
    }
  }
  return { ok: true, amountXof: serializeXof(amount) }
}

/** Total serveur connu sous l'une de ses clés, sinon null. */
export function pickTotal(
  totals: OpenItemsTotals | undefined,
  keys: string[],
): string | null {
  if (!totals) return null
  for (const key of keys) {
    const value = totals[key]
    if (typeof value === "string" && /^-?\d+$/.test(value)) return value
  }
  return null
}

const RULE_LABELS: Record<string, string> = {
  EXACT_AMOUNT: "Montant exact",
  EXACT_AMOUNT_AND_REFERENCE: "Montant et référence exacts",
  REFERENCE_MATCH: "Référence commune",
  AMOUNT: "Montant commun",
  FIFO: "Plus ancienne facture d'abord",
  OLDEST_FIRST: "Plus ancienne facture d'abord",
}

/** Libellé français d'une règle de suggestion (repli : la règle). */
export function suggestionRuleLabel(rule: string): string {
  return RULE_LABELS[rule] ?? rule
}

const SOURCE_LABELS: Record<string, string> = {
  MANUAL: "Manuelle",
  AUTO: "Suggestion acceptée",
  AUTOMATIC: "Automatique",
}

export function allocationSourceLabel(source: string): string {
  return SOURCE_LABELS[source] ?? source
}

const NBSP = "\u00a0"

/** Montant XOF formaté français (espace insécable). */
export function xof(value: string): string {
  try {
    return formatXof(value).replace(/ /g, NBSP)
  } catch {
    return `${value}${NBSP}XOF`
  }
}

const dateFormatter = new Intl.DateTimeFormat("fr-FR", {
  day: "2-digit",
  month: "short",
  year: "numeric",
  timeZone: "UTC",
})

/** Date ISO en français court ; « — » si absente. */
export function frDate(iso: string | null | undefined): string {
  if (!iso) return "—"
  const date = new Date(`${iso.slice(0, 10)}T00:00:00Z`)
  return Number.isNaN(date.getTime()) ? iso : dateFormatter.format(date)
}
