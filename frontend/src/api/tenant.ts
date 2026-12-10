// Contexte tenant (issue #62) : resolu depuis le jeton via GET /me.
// Toutes les requetes sont tenant-scopees ; le tenant_id vient d'ici,
// jamais d'une saisie libre. Une 401 (jeton invalide) ou une 403 (scope
// insuffisant) est exposee telle quelle pour l'ecran de configuration.

import { useQuery } from "@tanstack/react-query"
import { fetchMe, isApiError, type ApiError } from "./client.ts"
import { hasToken } from "./config.ts"

export type TenantContext = {
  /** Tenant resolu depuis le jeton (null tant que /me n'a pas repondu). */
  tenantId: string | null
  /** Acteur porte par le jeton. */
  actor: string | null
  /** Scopes du jeton (read, hitl, admin). */
  scopes: string[]
  /** Vrai quand un jeton est configure (meme invalide). */
  isConfigured: boolean
  /** Vrai pendant l'appel GET /me. */
  isLoading: boolean
  /** Erreur API de GET /me (401/403/reseau), le cas echeant. */
  error: ApiError | null
}

export function useTenant(): TenantContext {
  const query = useQuery({
    queryKey: ["api", "me"],
    queryFn: () => fetchMe(),
    enabled: hasToken(),
    retry: false,
    staleTime: 60_000,
  })

  const error =
    query.error !== null && isApiError(query.error) ? query.error : null

  return {
    tenantId: query.data?.tenant_id ?? null,
    actor: query.data?.actor ?? null,
    scopes: query.data?.scopes ?? [],
    isConfigured: hasToken(),
    isLoading: query.isPending,
    error,
  }
}
