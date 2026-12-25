// Client API type (issue #62) : openapi-fetch genere a partir de
// specs/openapi.json (27 chemins). Aucun type API ecrit a la main ici :
// les types viennent de ./schema.d.ts, les miroirs zod de ./schemas.ts.
//
// Auth (#163) : deux modes mutuellement exclusifs, capturés à la
// création du client. Google : cookie de session même-origine
// (credentials same-origin), en-tête CSRF sur les écritures, jamais
// de Bearer. Manuel : Bearer (issue #35), cookie jamais envoyé
// (credentials omit). Le tenant vient de GET /me (voir ./tenant.ts).
// Une 401/403 remonte en ApiError, jamais en page blanche.

import createClient from "openapi-fetch"
import type { paths } from "./schema.d.ts"
import {
  getAuthMode,
  getBaseUrl,
  getCsrfToken,
  getSameOriginBaseUrl,
  getSessionVersion,
  getToken,
  setCsrfToken,
} from "./config.ts"

export type ApiErrorKind = "unauthorized" | "forbidden" | "http" | "network"

/** Erreur API normalisee : le code HTTP decide du traitement cote UI. */
export class ApiError extends Error {
  readonly kind: ApiErrorKind
  readonly status: number | undefined

  constructor(kind: ApiErrorKind, message: string, status?: number) {
    super(message)
    this.name = "ApiError"
    this.kind = kind
    this.status = status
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
      "Jeton absent, invalide, limite ou verrouille",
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
export function createApiClient(
  fetchImpl?: (input: Request) => Promise<Response>,
): ApiClient {
  const mode = getAuthMode()
  const token = mode === "manual" ? getToken() : null
  const version = getSessionVersion()
  const baseFetch =
    fetchImpl ?? ((input: Request) => globalThis.fetch(input))
  const client = createClient<paths>({
    // Session cookie : même origine uniquement, jamais l'URL manuelle.
    baseUrl: mode === "google" ? getSameOriginBaseUrl() : getBaseUrl(),
    fetch: (input: Request) =>
      baseFetch(
        new Request(input, {
          credentials: mode === "google" ? "same-origin" : "omit",
        }),
      ),
  })
  client.use({
    onRequest({ request }) {
      if (version !== getSessionVersion()) {
        throw new ApiError("unauthorized", "La session API a changé", 401)
      }
      if (mode === "manual") {
        if (token) request.headers.set("Authorization", `Bearer ${token}`)
      } else {
        request.headers.delete("Authorization")
        if (!["GET", "HEAD", "OPTIONS"].includes(request.method)) {
          const csrf = getCsrfToken()
          if (csrf) request.headers.set("X-Ohada-CSRF", csrf)
        }
      }
      return request
    },
  })
  return client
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

/**
 * GET /me : acteur + tenant résolus depuis le Bearer ou la session
 * Google. En mode session, le jeton CSRF reçu reste en mémoire vive.
 */
export async function fetchMe(fetchImpl?: (input: Request) => Promise<Response>) {
  const client = fetchImpl !== undefined ? createApiClient(fetchImpl) : api()
  const me = await callApi(client.GET("/me", {}))
  if (getAuthMode() === "google") {
    setCsrfToken(me.csrf_token ?? null)
  }
  return me
}

/** GET /auth/config : la connexion Google est-elle activée côté API ? */
export async function fetchAuthConfig(
  fetchImpl?: (input: Request) => Promise<Response>,
): Promise<{ google_enabled: boolean }> {
  const client = fetchImpl !== undefined ? createApiClient(fetchImpl) : api()
  return callApi(client.GET("/auth/config", {}))
}

/** POST /auth/logout : invalide la session navigateur côté serveur. */
export async function logoutSession(
  fetchImpl?: (input: Request) => Promise<Response>,
): Promise<void> {
  const client = fetchImpl !== undefined ? createApiClient(fetchImpl) : api()
  const result = await client.POST("/auth/logout", {})
  if (!result.response.ok) {
    throw toApiError(result.response.status, result.error)
  }
}
