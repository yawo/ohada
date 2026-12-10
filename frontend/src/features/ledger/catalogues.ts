// Catalogues du ledger (FRONTEND.md §7.2) : comptes SYSCOHADA, journaux,
// tiers — tous chargés depuis l'API, jamais en dur.
//
// Même contournement que #65 (`loadFinancialAccounts`) : la spec
// `specs/openapi.json` liste les chemins mais omet le paramètre de chemin
// `tenant_id` dans les types générés ; on le substitue dans l'URL.

import { api, callApi, type ApiClient } from "../../api/client.ts"
import type { components } from "../../api/schema.d.ts"

export type AccountView = components["schemas"]["AccountView"]
export type JournalView = components["schemas"]["JournalView"]
export type ThirdPartyView = components["schemas"]["ThirdPartyView"]
export type TaxRuleView = components["schemas"]["TaxRuleView"]

function tenantPath(tenantId: string) {
  return {
    params: { path: { tenant_id: tenantId } as never },
    pathSerializer: (url: string) => url.replace("{tenant_id}", () => encodeURIComponent(tenantId)),
  }
}

export function loadAccounts(tenantId: string, signal?: AbortSignal, client: ApiClient = api()) {
  return callApi(
    client.GET("/tenants/{tenant_id}/accounts", { ...tenantPath(tenantId), signal }),
  )
}

export function loadJournals(tenantId: string, signal?: AbortSignal, client: ApiClient = api()) {
  return callApi(
    client.GET("/tenants/{tenant_id}/journals", { ...tenantPath(tenantId), signal }),
  )
}

export function loadThirdParties(tenantId: string, signal?: AbortSignal, client: ApiClient = api()) {
  return callApi(
    client.GET("/tenants/{tenant_id}/third-parties", { ...tenantPath(tenantId), signal }),
  )
}

/** Catalogue fiscal du pays du tenant (issue #72) : règles + état de vérification. */
export function loadTaxRules(tenantId: string, signal?: AbortSignal, client: ApiClient = api()) {
  return callApi(
    client.GET("/tenants/{tenant_id}/tax-rules", { ...tenantPath(tenantId), signal }),
  )
}

/** Comptes comptabilisables uniquement (saisie d'écriture, §5.A). */
export function postableAccounts(accounts: AccountView[]): AccountView[] {
  return accounts.filter((account) => account.is_postable)
}

/** Journaux actifs uniquement. */
export function activeJournals(journals: JournalView[]): JournalView[] {
  return journals.filter((journal) => journal.is_active)
}
