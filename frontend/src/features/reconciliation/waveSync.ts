// Synchronisation Wave (#174) : appels typés, libellés français,
// bornes de dates et suivi de mutation partagé.
//
// La mutation est portée par ce store hors composant, clé
// tenant+compte : elle survit au changement de compte, de dates, de
// sélection et à l'aller-retour de route. Un second POST pour le
// même compte ne part jamais tant que le premier n'a pas répondu
// (retour sur le compte compris) ; le résultat (résumé ou erreur)
// reste attaché à son compte et à sa plage, une réponse tardive ne
// remplace ni la sélection ni les dates affichées pour un autre
// compte. Le serveur reste l'autorité : flag, clé, revendication
// 409 et compteurs viennent de lui, rien n'est décidé ici.

import { useSyncExternalStore } from "react"
import { api, callApi, isApiError, type ApiClient } from "../../api/client.ts"
import type { components } from "../../api/schema.d.ts"

export type WaveSyncSummary = components["schemas"]["WaveSyncSummary"]
export type WaveSyncBatch = components["schemas"]["WaveSyncBatch"]
export type WaveSyncCandidate = components["schemas"]["WaveSyncCandidate"]
export type FinancialAccount = components["schemas"]["FinancialAccountView"]

export const WAVE_MAX_DAYS = 7

export function isWaveAccount(account: FinancialAccount | undefined): boolean {
  return account?.kind === "MOBILE_MONEY" && account.mm_operator === "WAVE"
}

export function isActiveWaveAccount(account: FinancialAccount | undefined): boolean {
  return isWaveAccount(account) && account?.is_active === true
}

/** Date locale du navigateur en YYYY-MM-DD (défaut de fin de plage). */
export function todayLocalIso(now: Date = new Date()): string {
  const pad = (value: number) => String(value).padStart(2, "0")
  return `${now.getFullYear()}-${pad(now.getMonth() + 1)}-${pad(now.getDate())}`
}

function parseIsoDay(value: string): number | null {
  const match = /^([0-9]{4})-([0-9]{2})-([0-9]{2})$/.exec(value)
  if (!match) return null
  const days = Date.UTC(Number(match[1]), Number(match[2]) - 1, Number(match[3])) / 86_400_000
  return Number.isInteger(days) ? days : null
}

export function addDaysIso(value: string, delta: number): string {
  const days = parseIsoDay(value)
  if (days === null) return value
  return new Date((days + delta) * 86_400_000).toISOString().slice(0, 10)
}

/** Plage valide côté écran : dates présentes, début <= fin, 7 jours max. */
export function waveRangeError(from: string, to: string): string | null {
  const fromDays = parseIsoDay(from)
  const toDays = parseIsoDay(to)
  if (fromDays === null || toDays === null) return "Choisissez une date de début et une date de fin."
  if (fromDays > toDays) return "La date de début est après la date de fin."
  if (toDays - fromDays + 1 > WAVE_MAX_DAYS)
    return `Plage trop longue : ${WAVE_MAX_DAYS} jours maximum par synchronisation.`
  return null
}

/** Motifs candidats lisibles (#174) : les 8 codes du serveur. */
export const WAVE_CANDIDATE_REASONS: Record<WaveSyncCandidate["reason_code"], string> = {
  INDISTINGUISHABLE_REVERSAL: "Extourne indiscernable d'une extourne déjà importée",
  EVENT_CONFLICT: "Mouvement en conflit avec l'événement déjà importé",
  AMBIGUOUS_FILE_REF: "Référence fichier ambiguë (plusieurs lignes)",
  AMOUNT_MISMATCH_REF: "Montant différent de la ligne fichier référencée",
  FEE_NOT_IN_FILE: "Frais absents du relevé fichier",
  FEE_MISMATCH: "Frais différents du relevé fichier",
  FEE_WITHOUT_PRINCIPAL: "Frais sans ligne principale correspondante",
  UNPROVEN_FILE_CANDIDATE: "Ligne fichier possible sans référence prouvée",
}

export function waveCandidateReasonLabel(code: string): string {
  return (
    WAVE_CANDIDATE_REASONS[code as WaveSyncCandidate["reason_code"]] ??
    `Motif à vérifier (${code})`
  )
}

export const WAVE_BATCH_STATUS_LABELS: Record<WaveSyncBatch["status"], string> = {
  IN_PROGRESS: "En cours",
  COMPLETED: "Terminée",
  TO_VERIFY: "À vérifier",
  ERROR: "En erreur",
}

/** Codes stables du serveur -> message français court. */
const WAVE_ERROR_MESSAGES: Record<string, string> = {
  WAVE_SYNC_DISABLED:
    "Synchronisation Wave désactivée sur ce serveur : aucune synchronisation n'est possible.",
  WAVE_SYNC_NOT_CONFIGURED:
    "Synchronisation Wave non configurée côté serveur (clé ou adresse absente) : demandez à l'administrateur, aucune clé ne se saisit ici.",
  SYNC_IN_PROGRESS:
    "Une synchronisation Wave est déjà en cours pour ce compte sur cette période : attendez sa fin, rien n'a été relancé.",
  COUNTRY_NOT_SUPPORTED: "Wave n'est pas pris en charge pour le pays de ce tenant.",
  ACCOUNT_NOT_WAVE: "Ce compte n'est pas un compte Wave.",
  ACCOUNT_INACTIVE: "Ce compte Wave est inactif.",
  ACCOUNT_NOT_FOUND: "Compte financier introuvable pour ce tenant.",
  TENANT_NOT_FOUND: "Tenant introuvable.",
  BATCH_NOT_FOUND: "Lot de synchronisation introuvable.",
  RANGE_TOO_LARGE: `Plage trop longue : ${WAVE_MAX_DAYS} jours maximum par synchronisation.`,
  INVALID_DATE_RANGE: "La date de début est après la date de fin.",
  INVALID_DATE: "Date invalide : choisissez des dates réelles.",
  SOURCE_UNAVAILABLE: "Wave est injoignable pour le moment : réessayez plus tard, la reprise repartira du curseur.",
  SOURCE_HTTP_ERROR: "Wave a refusé la lecture : réessayez plus tard, la reprise repartira du curseur.",
  SOURCE_NOT_CONFIGURED:
    "Synchronisation Wave non configurée côté serveur (clé ou adresse absente).",
  INVALID_RESPONSE: "Réponse Wave illisible : rien n'a été importé pour ce jour.",
  INVALID_MOVEMENT: "Mouvement Wave irréconciliable : rien n'a été importé pour ce jour.",
  BALANCE_MISMATCH: "Chaîne de soldes Wave rompue : rien n'a été importé pour ce jour.",
  FROZEN_CURSOR: "Pagination Wave figée : la reprise relira ce jour sans doublon.",
  TOO_MANY_PAGES: "Trop de pages Wave pour un jour : relancez pour continuer la reprise.",
  PERSISTENCE_ERROR: "Erreur d'enregistrement de la synchronisation : réessayez plus tard.",
}

export function waveErrorMessage(codeOrMessage: string): string {
  return WAVE_ERROR_MESSAGES[codeOrMessage] ?? codeOrMessage
}

/** Message français d'une erreur API Wave (code stable ou repli). */
export function waveApiErrorMessage(error: unknown): string {
  if (isApiError(error)) {
    if (error.status === 403)
      return "Droit insuffisant : la synchronisation Wave exige le droit de validation (hitl)."
    return waveErrorMessage(error.message)
  }
  return error instanceof Error ? error.message : "Synchronisation impossible."
}

export function postWaveSync(
  tenantId: string,
  financialAccountId: string,
  fromDate: string,
  toDate: string,
  client: ApiClient = api(),
) {
  return callApi(
    client.POST(
      "/tenants/{tenant_id}/financial-accounts/{financial_account_id}/wave-sync",
      {
        params: {
          path: { tenant_id: tenantId, financial_account_id: financialAccountId },
        },
        body: { from_date: fromDate, to_date: toDate },
      },
    ),
  )
}

export function loadWaveBatches(
  tenantId: string,
  financialAccountId: string,
  signal?: AbortSignal,
  client: ApiClient = api(),
) {
  return callApi(
    client.GET(
      "/tenants/{tenant_id}/financial-accounts/{financial_account_id}/wave-sync/batches",
      {
        params: {
          path: { tenant_id: tenantId, financial_account_id: financialAccountId },
        },
        signal,
      },
    ),
  )
}

export type WaveSyncOutcome = {
  fromDate: string
  toDate: string
  summary: WaveSyncSummary | null
  errorMessage: string | null
}

const pendingKeys = new Set<string>()
const outcomes = new Map<string, WaveSyncOutcome>()
const listeners = new Set<() => void>()
let version = 0

function notify() {
  version += 1
  for (const listener of listeners) listener()
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener)
  return () => {
    listeners.delete(listener)
  }
}

export const waveSyncKey = (tenantId: string, accountId: string) =>
  `${tenantId}:${accountId}`

/** État partagé d'un compte : en cours + dernier résultat. */
export function useWaveSyncState(
  tenantId: string,
  accountId: string,
): { pending: boolean; outcome: WaveSyncOutcome | null } {
  useSyncExternalStore(subscribe, () => version)
  const key = waveSyncKey(tenantId, accountId)
  return { pending: pendingKeys.has(key), outcome: outcomes.get(key) ?? null }
}

/**
 * Lance la synchronisation d'un compte, une seule en vol par
 * tenant+compte. `onSettled` (succès comme erreur) sert à relire
 * lignes et lots même si l'utilisateur a changé de compte ou de
 * dates entre-temps ; il ne doit porter aucun effet visuel lié à la
 * sélection courante. Rend false si un lot est déjà en vol.
 */
export async function runWaveSync(options: {
  tenantId: string
  accountId: string
  fromDate: string
  toDate: string
  onSettled?: (outcome: WaveSyncOutcome) => void
  client?: ApiClient
}): Promise<boolean> {
  const key = waveSyncKey(options.tenantId, options.accountId)
  if (pendingKeys.has(key)) return false
  pendingKeys.add(key)
  notify()
  let outcome: WaveSyncOutcome
  try {
    const summary = await postWaveSync(
      options.tenantId,
      options.accountId,
      options.fromDate,
      options.toDate,
      options.client,
    )
    outcome = {
      fromDate: options.fromDate,
      toDate: options.toDate,
      summary,
      errorMessage: null,
    }
  } catch (error) {
    // Erreur 503/409/4xx : aucun réessai automatique, la liste
    // affichée n'est pas touchée par ce store.
    outcome = {
      fromDate: options.fromDate,
      toDate: options.toDate,
      summary: null,
      errorMessage: waveApiErrorMessage(error),
    }
  } finally {
    pendingKeys.delete(key)
  }
  outcomes.set(key, outcome)
  notify()
  options.onSettled?.(outcome)
  return true
}

/** Réinitialise le store (tests uniquement). */
export function resetWaveSyncStoreForTests() {
  pendingKeys.clear()
  outcomes.clear()
  notify()
}
