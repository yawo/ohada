import { api, callApi } from "@/api/client"
import { getSessionVersion } from "@/api/config"

// La version de session fait partie de la clé (#161) : après un
// changement de jeton ou d'URL, même pour le même tenant_id sur une
// autre origine, le cache de l'ancienne session n'est jamais réaffiché.
// Tous les écrans partagent cette clé dans une même session.
export const tenantSettingsKey = (
  id: string,
  sessionVersion: number = getSessionVersion(),
) => ["tenant", id, "settings", sessionVersion] as const

export function loadTenantSettings(tenantId: string, signal?: AbortSignal) {
  return callApi(api().GET("/tenants/{tenant_id}/settings", { params: { path: { tenant_id: tenantId } }, signal }))
}
