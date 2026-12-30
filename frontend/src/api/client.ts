// Client API type (issue #62) : openapi-fetch genere a partir de
// specs/openapi.json. Aucun type API ecrit a la main ici : les types
// viennent de ./schema.d.ts, les miroirs zod de ./schemas.ts.
//
// Auth (#163), modes mutuellement exclusifs :
// - navigateur : cookie de session même origine (credentials
//   "include"), aucun Bearer, en-tête CSRF sur les écritures ;
// - manuel : Bearer injecté, credentials "omit" pour ne jamais
//   envoyer le cookie de session.
// Mode, URL et jeton sont capturés à la création du client. Toutes
// les requêtes sont tenant-scopees : le tenant vient de GET /me
// (voir ./tenant.ts). Une 401/403 remonte en ApiError typée.

import createClient from "openapi-fetch"
import type { paths } from "./schema.d.ts"
import {
  announceConfirmedBrowserSession,
  expireSessionLocally,
  getAuthMode,
  getBaseUrl,
  getCsrfToken,
  getSessionVersion,
  getToken,
  isAuthenticated,
  isCurrentSession,
  isSessionExpiredLocally,
  scheduleSessionExpiry,
  rotateAuthSession,
  setAuthenticated,
  setCsrfToken,
} from "./config.ts"

export type ApiErrorKind = "unauthorized" | "forbidden" | "http" | "network"

/** Erreur API normalisee : le code HTTP decide du traitement cote UI. */
export class ApiError extends Error {
  readonly kind: ApiErrorKind
  readonly status: number | undefined
  /** Compteur Copilot (#221) porté par une 429 `copilot_daily_cap`. */
  readonly quota: { used_today: number; limit_today: number } | undefined

  constructor(
    kind: ApiErrorKind,
    message: string,
    status?: number,
    quota?: { used_today: number; limit_today: number },
  ) {
    super(message)
    this.name = "ApiError"
    this.kind = kind
    this.status = status
    this.quota = quota
  }
}

export function isApiError(error: unknown): error is ApiError {
  return error instanceof ApiError
}

/** Mappe un statut HTTP + corps d'erreur ({ error: string }) en ApiError. */
export function toApiError(
  status: number,
  body: { error?: string } | undefined,
): ApiError {
  const message =
    body?.error !== undefined && body.error !== ""
      ? body.error
      : `Erreur API (${status})`
  if (status === 401) {
    return new ApiError(
      "unauthorized",
      "Session ou jeton absent, invalide, expiré ou verrouillé",
      401,
    )
  }
  if (status === 403) {
    return new ApiError("forbidden", "Scope insuffisant ou tenant different", 403)
  }
  return new ApiError("http", message, status)
}

export type ApiClient = ReturnType<typeof createClient<paths>>

/**
 * Client typé. Le fetch sous-jacent est injectable (tests) ; par defaut
 * celui du navigateur. URL et jeton appartiennent à la même session.
 */
const UNSAFE_METHODS = new Set(["POST", "PATCH", "PUT", "DELETE"])

export function createApiClient(
  fetchImpl?: (input: Request) => Promise<Response>,
): ApiClient {
  const mode = getAuthMode()
  const token = getToken()
  const version = getSessionVersion()
  const client = createClient<paths>({
    baseUrl: getBaseUrl(),
    ...(fetchImpl !== undefined ? { fetch: fetchImpl } : {}),
  })
  client.use({
    onRequest({ request }) {
      if (version !== getSessionVersion()) {
        throw new ApiError("unauthorized", "La session API a changé", 401)
      }
      if (mode === "browser") {
        request.headers.delete("Authorization")
        if (UNSAFE_METHODS.has(request.method)) {
          const csrf = getCsrfToken()
          if (csrf) request.headers.set("X-OHADA-CSRF", csrf)
        }
        return new Request(request, { credentials: "include", cache: "no-store" })
      }
      if (token) request.headers.set("Authorization", `Bearer ${token}`)
      return new Request(request, { credentials: "omit", cache: "no-store" })
    },
    onResponse({ response }) {
      // Réponse d'une génération périmée (bascule de mode,
      // déconnexion, expiration pendant l'appel) : aucun effet —
      // ni donnée, ni CSRF, ni 401 — ne doit toucher la session
      // courante. Elle est rejetée comme une session changée.
      if (!isCurrentSession(version)) {
        throw new ApiError("unauthorized", "La session API a changé", 401)
      }
      // Expiration/révocation en cours de session : invalider
      // identité et caches une seule fois, les autres onglets
      // suivent par le ping d'époque. Le /me initial non
      // authentifié (authenticated=false) ne boucle pas.
      if (response.status === 401 && mode === "browser" && isAuthenticated()) {
        rotateAuthSession("expiree")
      }
      return response
    },
  })
  return client
}

/**
 * Initialisation d'authentification pour un fetch direct hors
 * client typé (visualiseur de pièces) : mêmes règles de mode.
 */
export function authFetchInit(method = "GET"): RequestInit {
  if (getAuthMode() === "browser") {
    const csrf = getCsrfToken()
    return {
      credentials: "include",
      cache: "no-store",
      headers:
        UNSAFE_METHODS.has(method) && csrf
          ? { "X-OHADA-CSRF": csrf }
          : {},
    }
  }
  const token = getToken()
  return {
    credentials: "omit",
    cache: "no-store",
    headers: token ? { Authorization: `Bearer ${token}` } : {},
  }
}

let singleton: ApiClient | undefined
let singletonVersion = -1

/** Client partage par l'application (recree apres changement de config). */
export function api(): ApiClient {
  const version = getSessionVersion()
  if (singleton === undefined || version !== singletonVersion) {
    singleton = createApiClient()
    singletonVersion = version
  }
  return singleton
}

/** Oublie le client partage : le prochain appel a api() le recree. */
export function resetApiClient(): void {
  singleton = undefined
}

type ApiResult<Data, ErrorBody> = {
  data?: Data
  error?: ErrorBody
  response: Response
}

/**
 * Await un appel openapi-fetch : renvoie data, ou leve ApiError (401/403/
 * autre statut, erreur reseau). Le frontend ne decide jamais a la place
 * du backend : il affiche la decision et la raison recues.
 */
export async function callApi<Data, ErrorBody extends { error?: string }>(
  promise: Promise<ApiResult<Data, ErrorBody>>,
): Promise<Data> {
  let result: ApiResult<Data, ErrorBody>
  try {
    result = await promise
  } catch (error) {
    if (isApiError(error)) throw error
    throw new ApiError(
      "network",
      error instanceof Error ? error.message : "Erreur reseau",
    )
  }
  if (!result.response.ok || result.error !== undefined) {
    throw toApiError(result.response.status, result.error)
  }
  if (result.data === undefined) {
    throw new ApiError(
      "http",
      `Reponse API vide (${result.response.status})`,
      result.response.status,
    )
  }
  return result.data
}

/** GET /me : acteur, tenant et droits résolus côté serveur. */
export async function fetchMe(fetchImpl?: (input: Request) => Promise<Response>) {
  // Expiration déjà traitée localement : aucune relecture /me,
  // même sur refetch manuel, jusqu'à une action explicite de
  // reconnexion qui lève le verrou (voir config.ts).
  if (isSessionExpiredLocally()) {
    throw new ApiError(
      "unauthorized",
      "Session ou jeton absent, invalide, expiré ou verrouillé",
      401,
    )
  }
  const version = getSessionVersion()
  const client = fetchImpl !== undefined ? createApiClient(fetchImpl) : api()
  const me = await callApi(client.GET("/me", {}))
  // Effets bornés à la génération d'émission : un /me retardé
  // après bascule/déconnexion ne réinstalle ni CSRF ni identité.
  if (!isCurrentSession(version)) {
    throw new ApiError("unauthorized", "La session API a changé", 401)
  }
  // /me 200 mais échéance déjà passée côté navigateur : écart
  // d'horloge navigateur/serveur. Session traitée expirée
  // localement, une fois, sans installer identité ni CSRF et
  // sans enchaîner rotation ni relecture à chaque remontage.
  if (
    me.session_expires_at !== null &&
    me.session_expires_at !== undefined &&
    me.session_expires_at * 1000 <= Date.now()
  ) {
    expireSessionLocally()
    throw new ApiError(
      "unauthorized",
      "Session ou jeton absent, invalide, expiré ou verrouillé",
      401,
    )
  }
  setCsrfToken(me.csrf_token ?? null, version)
  setAuthenticated(true, version)
  scheduleSessionExpiry(me.session_expires_at, version)
  // Session navigateur confirmée après retour du fournisseur :
  // réveiller les autres onglets reverrouillés pendant
  // l'approbation (#165 tour 4). Sans marqueur de départ dans
  // cet onglet, aucun effet.
  if (me.auth_method === "browser_session" || me.auth_method === "demo_session") {
    announceConfirmedBrowserSession()
  }
  return me
}

/** GET /auth/session-config : Google / lien de démo proposés ou non. */
export async function fetchSessionConfig(): Promise<{
  google_enabled: boolean
  demo_enabled: boolean
}> {
  const client = api()
  return callApi(client.GET("/auth/session-config", {}))
}

/**
 * POST /auth/demo/exchange (#164) : le code ne part que dans le
 * corps, même origine, sans suivre de redirection. Aucun cookie
 * n'est déposé à l'échange : la réponse rend un claim court, en
 * mémoire vive uniquement, à présenter après revalidation
 * multi-onglets (voir claimDemoSession). Toute erreur générique.
 */
export async function exchangeDemoCode(code: string): Promise<string> {
  let response: Response
  try {
    response = await fetch(`${window.location.origin}/auth/demo/exchange`, {
      method: "POST",
      credentials: "include",
      cache: "no-store",
      redirect: "error",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ code }),
    })
  } catch {
    throw new ApiError("network", "Échange impossible, réessayez avec un nouveau lien")
  }
  if (!response.ok) {
    throw toApiError(response.status, undefined)
  }
  const body = (await response.json().catch(() => null)) as {
    claim?: unknown
  } | null
  if (typeof body?.claim !== "string" || body.claim === "") {
    throw new ApiError("network", "Échange impossible, réessayez avec un nouveau lien")
  }
  return body.claim
}

async function postDemoClaim(path: string, claim: string): Promise<void> {
  let response: Response
  try {
    response = await fetch(`${window.location.origin}${path}`, {
      method: "POST",
      credentials: "include",
      cache: "no-store",
      redirect: "error",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ claim }),
    })
  } catch {
    throw new ApiError("network", "Échange impossible, réessayez avec un nouveau lien")
  }
  if (!response.ok) {
    throw toApiError(response.status, undefined)
  }
}

/**
 * POST /auth/demo/claim (#164 tour 2) : second temps, après
 * revalidation multi-onglets. C'est ici seulement que le serveur
 * dépose le cookie de session démo ; il refuse (409) si une
 * session est devenue active entre-temps, sans l'écraser.
 */
export async function claimDemoSession(claim: string): Promise<void> {
  await postDemoClaim("/auth/demo/claim", claim)
}

/**
 * POST /auth/demo/abort : changement multi-onglets détecté après
 * l'échange, le claim est brûlé et la session démo jamais
 * déposée est révoquée, sans toucher au cookie partagé.
 */
export async function abortDemoClaim(claim: string): Promise<void> {
  await postDemoClaim("/auth/demo/abort", claim)
}

/**
 * Sonde /me sans effet de bord (ni CSRF ni identité installés) :
 * vrai si une session navigateur est active dans le cookie
 * partagé au moment de l'appel. Sert la revalidation avant claim.
 */
export async function hasActiveBrowserSession(): Promise<boolean> {
  try {
    const response = await fetch(`${window.location.origin}/me`, {
      credentials: "include",
      cache: "no-store",
      redirect: "error",
    })
    return response.ok
  } catch {
    // Réseau incertain : traiter comme session possible, le claim
    // ne doit pas déposer le cookie dans le doute.
    return true
  }
}

/**
 * POST /auth/logout : révocation serveur puis invalidation locale
 * et inter-onglets. Une 401 (déjà expirée) vaut déconnexion ; un
 * échec réseau remonte sans prétendre que la session est fermée.
 */
export async function logoutBrowserSession(): Promise<void> {
  const version = getSessionVersion()
  const csrf = getCsrfToken()
  let response: Response
  try {
    response = await fetch(`${getBaseUrl()}/auth/logout`, {
      method: "POST",
      credentials: "include",
      cache: "no-store",
      headers: csrf ? { "X-OHADA-CSRF": csrf } : {},
    })
  } catch (error) {
    throw new ApiError(
      "network",
      error instanceof Error ? error.message : "Erreur reseau",
    )
  }
  if (!response.ok && response.status !== 401) {
    throw toApiError(response.status, undefined)
  }
  // Réponse tardive après bascule/reconnexion : ne pas fermer la
  // nouvelle génération.
  if (isCurrentSession(version)) rotateAuthSession()
}

/** POST /auth/session/dossier (#204) : bascule serveur du dossier
 * actif, puis purge locale complète (rotation de génération :
 * nouveau QueryClient, réponses tardives de l'ancien dossier
 * rejetées) et rechargement complet. */
export async function switchDossier(tenantId: string): Promise<void> {
  const client = api()
  await callApi(
    client.POST("/auth/session/dossier", { body: { tenant_id: tenantId } }),
  )
  rotateAuthSession()
  if (typeof window !== "undefined") {
    try {
      window.location.reload()
    } catch {
      // Rechargement impossible (test) : la rotation a déjà purgé.
    }
  }
}

/** POST /cabinet/dossiers (#204) : création opérateur cabinet. */
export async function createDossier(body: {
  name: string
  country_code: "CI" | "TG" | "SN"
  country_pack_id?: string | null
  accounting_regime?: "NORMAL" | "SMT" | null
  hitl_amount_threshold_xof?: string | null
}) {
  const client = api()
  return callApi(client.POST("/cabinet/dossiers", { body }))
}

/** GET /tenants/{id}/members (#204). */
export async function listDossierMembers(tenantId: string) {
  const client = api()
  return callApi(
    client.GET("/tenants/{tenant_id}/members", {
      params: { path: { tenant_id: tenantId } },
    }),
  )
}

/** PUT /tenants/{id}/members/{identity_id} (#204). L'identité est
 * retrouvée par courriel d'affichage si l'identifiant est inconnu
 * à l'écran ; la liaison reste par identifiant côté serveur. */
export async function upsertDossierMember(
  tenantId: string,
  identityId: string,
  body: { scopes: Array<"read" | "hitl" | "settings">; is_owner: boolean; email?: string | null },
) {
  const client = api()
  return callApi(
    client.PUT("/tenants/{tenant_id}/members/{identity_id}", {
      params: { path: { tenant_id: tenantId, identity_id: identityId } },
      body,
    }),
  )
}

/** DELETE /tenants/{id}/members/{identity_id} (#204). */
export async function removeDossierMember(tenantId: string, identityId: string) {
  const client = api()
  return callApi(
    client.DELETE("/tenants/{tenant_id}/members/{identity_id}", {
      params: { path: { tenant_id: tenantId, identity_id: identityId } },
    }),
  )
}

/**
 * POST /tenants/{id}/copilot/query (#221) : question sourcée en
 * lecture. Contrairement à `callApi`, le code d'erreur nommé du
 * serveur (`copilot_daily_cap`, `copilot_demo_session`, …) est
 * conservé tel quel dans `ApiError.message` pour l'affichage en
 * clair du tiroir, avec le compteur sur une 429. Le CSRF de
 * session est posé par le client typé sur les POST.
 */
export async function queryCopilot(
  tenantId: string,
  body: {
    question: string
    history: Array<{ role: "user" | "assistant"; content: string }>
    context: {
      route: string
      entity_type?:
        | "journal_entry"
        | "hitl_task"
        | "third_party"
        | "fiscal_year"
        | "document"
        | "financial_account"
        | null
      entity_id?: string | null
      period?: string | null
      selected_ids: string[]
    }
  },
  signal?: AbortSignal,
) {
  const client = api()
  let result
  try {
    result = await client.POST("/tenants/{tenant_id}/copilot/query", {
      params: { path: { tenant_id: tenantId } },
      body,
      signal,
    })
  } catch (error) {
    if (isApiError(error)) throw error
    if (error instanceof Error && error.name === "AbortError") throw error
    throw new ApiError(
      "network",
      error instanceof Error ? error.message : "Erreur reseau",
    )
  }
  if (!result.response.ok || result.error !== undefined) {
    const status = result.response.status
    const code = result.error?.error
    const kind: ApiErrorKind =
      status === 401 ? "unauthorized" : status === 403 ? "forbidden" : "http"
    throw new ApiError(
      kind,
      code !== undefined && code !== "" ? code : `Erreur API (${status})`,
      status,
      result.error?.quota,
    )
  }
  if (result.data === undefined) {
    throw new ApiError(
      "http",
      `Reponse API vide (${result.response.status})`,
      result.response.status,
    )
  }
  return result.data
}
