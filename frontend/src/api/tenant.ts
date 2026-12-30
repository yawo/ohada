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
  isSessionExpiredLocally,
  subscribeToSession,
  type AuthMode,
} from "./config.ts"

export type DossierAccess = {
  id: string
  name: string
  country_code: string
  scopes: string[]
  is_owner: boolean
}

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
  authMethod: "bearer" | "browser_session" | "demo_session" | null
  /** Vrai si /me peut être tenté (navigateur, ou jeton manuel). */
  isConfigured: boolean
  /** Vrai pendant l'appel GET /me initial. */
  isLoading: boolean
  /** Erreur API de GET /me (401/403/réseau), le cas échéant. */
  error: ApiError | null
  /** Revalide /me (erreur réseau, retour sur l'onglet). */
  refetch: () => void
  /** Adhésions actives (#204), provenance /me uniquement. */
  dossiers: DossierAccess[]
  /** Droit dédié de création de dossier (#204). */
  cabinetOperator: boolean
  /** Adhésion au dossier actif retirée : retour au sélecteur. */
  activeDossierRemoved: boolean
  /** Copilot en lecture actif (#221), provenance /me ; faux avant réponse. */
  copilotEnabled: boolean
}

export const meQueryKey = (version: number) => ["api", "me", version] as const

export function useTenant(): TenantContext {
  const version = useSyncExternalStore(subscribeToSession, getSessionVersion)
  const authMode = getAuthMode()
  const configured = authMode === "browser" || hasToken()
  // Expiration traitée localement : ne pas relire /me au remontage
  // (boucle si le serveur répond encore 200, écart d'horloge).
  // L'écran de connexion reste stable jusqu'à reconnexion explicite.
  const expiredLocally = isSessionExpiredLocally()
  const query = useQuery({
    queryKey: meQueryKey(version),
    queryFn: () => fetchMe(),
    enabled: configured && !expiredLocally,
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
    tenantId:
      identity && !identity.active_dossier_removed ? identity.tenant_id : null,
    actor: identity?.actor ?? null,
    scopes: identity?.scopes ?? [],
    authMode,
    authMethod: identity?.auth_method ?? null,
    isConfigured: configured,
    isLoading: configured && !expiredLocally && query.isPending,
    error,
    refetch: () => void query.refetch(),
    dossiers: identity?.dossiers ?? [],
    cabinetOperator: identity?.cabinet_operator ?? false,
    activeDossierRemoved: identity?.active_dossier_removed ?? false,
    copilotEnabled: identity?.copilot_enabled ?? false,
  }
}
