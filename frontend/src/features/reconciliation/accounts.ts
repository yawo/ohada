import { api, callApi, type ApiClient } from "../../api/client.ts"

export function loadFinancialAccounts(tenantId: string, signal?: AbortSignal, client: ApiClient = api()) {
  // OpenAPI lists the path but omits its required parameter. Rust's
  // list_financial_accounts expects tenant_id. Keep the workaround local.
  return callApi(client.GET("/tenants/{tenant_id}/financial-accounts", {
    params: { path: { tenant_id: tenantId } as never },
    pathSerializer: (url) => url.replace("{tenant_id}", () => encodeURIComponent(tenantId)),
    signal,
  }))
}
