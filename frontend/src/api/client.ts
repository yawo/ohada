// Client API type (issue #62) : openapi-fetch genere a partir de
// specs/openapi.json (27 chemins). Aucun type API ecrit a la main ici :
// les types viennent de ./schema.d.ts, les miroirs zod de ./schemas.ts.
//
// Auth : jeton porteur (Authorization: Bearer, issue #35) injecte par
// middleware a chaque requete, lu dans ./config.ts. Toutes les requetes
// sont tenant-scopees : le tenant vient de GET /me (voir ./tenant.ts).
// Une 401 (jeton absent/invalide) ou une 403 (scope insuffisant ou
// tenant different) remonte en ApiError, jamais en page blanche.

import createClient, { type Middleware } from "openapi-fetch"
import type { paths } from "./schema.d.ts"
import { getBaseUrl, getToken } from "./config.ts"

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

const authMiddleware: Middleware = {
  onRequest({ request }) {
    const token = getToken()
    if (token !== null && token !== "") {
      request.headers.set("Authorization", `Bearer ${token}`)
    }
    return request
  },
}

export type ApiClient = ReturnType<typeof createClient<paths>>

/**
 * Client typé. Le fetch sous-jacent est injectable (tests) ; par defaut
 * celui du navigateur. La base URL et le jeton sont lus a chaque creation :
 * apres un changement de configuration, appeler resetApiClient().
 */
export function createApiClient(
  fetchImpl?: (input: Request) => Promise<Response>,
): ApiClient {
  const client = createClient<paths>({
    baseUrl: getBaseUrl(),
    ...(fetchImpl !== undefined ? { fetch: fetchImpl } : {}),
  })
  client.use(authMiddleware)
  return client
}

let singleton: ApiClient | undefined

/** Client partage par l'application (recree apres changement de config). */
export function api(): ApiClient {
  singleton ??= createApiClient()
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
    throw new ApiError(
      "network",
      error instanceof Error ? error.message : "Erreur reseau",
    )
  }
  if (result.error !== undefined) {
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

/** GET /me : acteur courant + tenant(s) resolus depuis le jeton. */
export async function fetchMe(fetchImpl?: (input: Request) => Promise<Response>) {
  const client = fetchImpl !== undefined ? createApiClient(fetchImpl) : api()
  return callApi(client.GET("/me", {}))
}
