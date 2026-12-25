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

export type StatementLineFilters = {
  /** Bornes inclusives sur value_date (YYYY-MM-DD), facultatives. */
  from?: string
  to?: string
  /** Au plus un statut ; absent = tous les statuts (#159). */
  match_status?: "UNMATCHED" | "SUGGESTED" | "MATCHED" | "IGNORED"
}

/** Lignes du relevé d'un compte financier (rapprochement, tableau de bord #155). */
export function loadStatementLines(
  tenantId: string,
  financialAccountId: string,
  signal?: AbortSignal,
  client: ApiClient = api(),
  filters: StatementLineFilters = {},
) {
  return callApi(
    client.GET(
      "/tenants/{tenant_id}/financial-accounts/{financial_account_id}/statement-lines",
      {
        params: {
          path: { tenant_id: tenantId, financial_account_id: financialAccountId },
          query: { ...filters },
        },
        signal,
      },
    ),
  )
}
