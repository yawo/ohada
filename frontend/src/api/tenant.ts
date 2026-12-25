// Contexte tenant (#62, #163) : résolu côté serveur via GET /me,
// en mode navigateur (session cookie) comme en mode manuel (jeton).
// Le tenant_id vient d'ici, jamais d'une saisie libre.

import { useSyncExternalStore } from "react"
import { useQuery } from "@tanstack/react-query"
import { fetchMe, isApiError, type ApiError } from "./client.ts"
import {
  getAuthMode,
  getSessionVersion,
  hasToken,
  subscribeToSession,
  type AuthMode,
} from "./config.ts"

export type TenantContext = {
  /** Tenant résolu côté serveur (null tant que /me n'a pas répondu). */
  tenantId: string | null
  /** Acteur résolu côté serveur. */
  actor: string | null
  /** Scopes effectifs (read, hitl, settings, admin Bearer). */
  scopes: string[]
  /** Mode d'authentification local effectif. */
  authMode: AuthMode
  /** Mode effectif confirmé par /me, null avant réponse. */
  authMethod: "bearer" | "browser_session" | null
  /** Vrai si /me peut être tenté (navigateur, ou jeton manuel). */
  isConfigured: boolean
  /** Vrai pendant l'appel GET /me initial. */
  isLoading: boolean
  /** Erreur API de GET /me (401/403/réseau), le cas échéant. */
  error: ApiError | null
  /** Revalide /me (erreur réseau, retour sur l'onglet). */
  refetch: () => void
}

export const meQueryKey = (version: number) => ["api", "me", version] as const

export function useTenant(): TenantContext {
  const version = useSyncExternalStore(subscribeToSession, getSessionVersion)
  const authMode = getAuthMode()
  const configured = authMode === "browser" || hasToken()
  const query = useQuery({
    queryKey: meQueryKey(version),
    queryFn: () => fetchMe(),
    enabled: configured,
    retry: false,
    // Revalidation au retour sur l'onglet : déconnexion ou
    // expiration dans un autre onglet ne laisse pas l'ancien tenant.
    staleTime: 10_000,
    refetchOnWindowFocus: "always",
  })

  const error =
    query.error !== null && isApiError(query.error) ? query.error : null

  const identity = configured && query.isSuccess ? query.data : undefined

  return {
    tenantId: identity?.tenant_id ?? null,
    actor: identity?.actor ?? null,
    scopes: identity?.scopes ?? [],
    authMode,
    authMethod: identity?.auth_method ?? null,
    isConfigured: configured,
    isLoading: configured && query.isPending,
    error,
    refetch: () => void query.refetch(),
  }
}
