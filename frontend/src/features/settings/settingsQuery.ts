import { api, callApi } from "@/api/client"

export const tenantSettingsKey = (id: string) => ["tenant", id, "settings"] as const

export function loadTenantSettings(tenantId: string, signal?: AbortSignal) {
  return callApi(api().GET("/tenants/{tenant_id}/settings", { params: { path: { tenant_id: tenantId } }, signal }))
}
