// Contexte tenant (issue #62, #163) : résolu via GET /me, depuis le
// Bearer en mode manuel ou le cookie de session en mode Google
// (chargement indépendant de tout jeton JS). Le tenant_id vient
// d'ici, jamais d'une saisie libre.

import { useSyncExternalStore } from "react"
import { useQuery } from "@tanstack/react-query"
import { fetchMe, isApiError, type ApiError } from "./client.ts"
import {
  getAuthMode,
  getSessionVersion,
  hasToken,
  notifyAuthEvent,
  subscribeToSession,
  type AuthMode,
} from "./config.ts"

export type TenantContext = {
  /** Tenant resolu depuis le jeton (null tant que /me n'a pas repondu). */
  tenantId: string | null
  /** Acteur porte par le jeton. */
  actor: string | null
  /** Scopes du jeton (read, hitl, admin). */
  scopes: string[]
  /** Vrai quand le mode courant peut tenter GET /me. */
  isConfigured: boolean
  /** Mode d'authentification courant. */
  authMode: AuthMode
  /** Courriel vérifié affiché (session Google), sinon null. */
  email: string | null
  /** Vrai pendant l'appel GET /me. */
  isLoading: boolean
  /** Erreur API de GET /me (401/403/reseau), le cas echeant. */
  error: ApiError | null
}

export const meQueryKey = (version: number) => ["api", "me", version] as const

export function useTenant(): TenantContext {
  const version = useSyncExternalStore(subscribeToSession, getSessionVersion)
  const authMode = getAuthMode()
  const configured = authMode === "google" || hasToken()
  const query = useQuery({
    queryKey: meQueryKey(version),
    queryFn: () => fetchMe(),
    enabled: configured,
    retry: false,
    staleTime: 60_000,
  })

  const error =
    query.error !== null && isApiError(query.error) ? query.error : null

  const identity = configured && query.isSuccess ? query.data : undefined

  // Propagation inter-onglets sans secret : empreinte tenant/acteur.
  if (authMode === "google" && identity !== undefined) {
    notifyAuthEvent(`${identity.tenant_id}/${identity.actor}`)
  }

  return {
    tenantId: identity?.tenant_id ?? null,
    actor: identity?.actor ?? null,
    scopes: identity?.scopes ?? [],
    isConfigured: configured,
    authMode,
    email: identity?.email ?? null,
    isLoading: configured && query.isPending,
    error,
  }
}
