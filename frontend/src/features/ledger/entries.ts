// Appels ledger (FRONTEND.md §7.2) : liste / détail / soumission /
// extourne. Le frontend ne décide jamais à la place du backend : il
// soumet un brouillon et affiche la décision reçue (POSTED ou
// PENDING_HITL + raisons) ; un rejet backend remonte tel quel (ApiError).
//
// Extourne : `POST /entries/{id}/reverse` existe sur main (issue #37,
// PR #54 mergée) et est typée dans `schema.d.ts` (`reverseEntry`, avec
// son paramètre de chemin `id`). L'originale n'est jamais modifiée.

import { api, callApi, type ApiClient } from "../../api/client.ts"
import type { components } from "../../api/schema.d.ts"

export type JournalEntryView = components["schemas"]["JournalEntryView"]
export type SubmitJournalEntryRequest = components["schemas"]["SubmitJournalEntryRequest"]
export type SubmitJournalEntryResponse = components["schemas"]["SubmitJournalEntryResponse"]
export type ReversalResponse = components["schemas"]["ReversalResponse"]
export type EntryStatus = components["schemas"]["EntryStatus"]

export type ListEntriesFilters = {
  status?: EntryStatus
  journal_code?: string
  from?: string
  to?: string
  limit?: number
  offset?: number
  /** Tri opt-in (#155) : dernières écritures d'abord, avant pagination. */
  sort?: "entry_date_desc"
}

function tenantPath(tenantId: string) {
  return {
    params: { path: { tenant_id: tenantId } as never },
    pathSerializer: (url: string) => url.replace("{tenant_id}", () => encodeURIComponent(tenantId)),
  }
}

export function listJournalEntries(
  tenantId: string,
  filters: ListEntriesFilters = {},
  signal?: AbortSignal,
  client: ApiClient = api(),
) {
  return callApi(
    client.GET("/tenants/{tenant_id}/journal-entries", {
      ...tenantPath(tenantId),
      params: { path: { tenant_id: tenantId } as never, query: { ...filters } },
      signal,
    }),
  )
}

export function getJournalEntry(
  tenantId: string,
  entryId: string,
  signal?: AbortSignal,
  client: ApiClient = api(),
) {
  return callApi(
    client.GET("/tenants/{tenant_id}/journal-entries/{entry_id}", {
      ...tenantPath(tenantId),
      params: { path: { tenant_id: tenantId, entry_id: entryId } as never },
      pathSerializer: (url: string) =>
        url
          .replace("{tenant_id}", () => encodeURIComponent(tenantId))
          .replace("{entry_id}", () => encodeURIComponent(entryId)),
      signal,
    }),
  )
}

export function submitJournalEntry(
  tenantId: string,
  body: SubmitJournalEntryRequest,
  client: ApiClient = api(),
) {
  return callApi(
    client.POST("/tenants/{tenant_id}/journal-entries", {
      ...tenantPath(tenantId),
      body,
    }),
  )
}

/** Extourne une écriture POSTED : crée l'écriture inverse, née POSTED. */
export function reverseEntry(entryId: string, client: ApiClient = api()) {
  return callApi(
    client.POST("/entries/{id}/reverse", {
      params: { path: { id: entryId } },
    }),
  )
}
