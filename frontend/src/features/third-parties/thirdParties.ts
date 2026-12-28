// Fiche tiers (#197) : référence cabinet. L'ingestion réutilise
// une fiche existante (NIF exact, puis nom normalisé) sans jamais
// écraser un champ saisi ici ; un NIF nouveau est proposé en
// revue. L'attestation au dossier est un contrôle de revue, elle
// ne change pas le taux de retenue.

import { api, callApi } from "../../api/client.ts"
import type { components } from "../../api/schema.d.ts"

export type ThirdParty = components["schemas"]["ThirdPartyView"]
export type ThirdPartyCreate = components["schemas"]["ThirdPartyCreate"]
export type ThirdPartyPatch = components["schemas"]["ThirdPartyPatch"]
export type ThirdPartyKind = "SUPPLIER" | "CUSTOMER" | "OTHER"

export const KIND_LABELS: Record<ThirdPartyKind, string> = {
  SUPPLIER: "Fournisseur",
  CUSTOMER: "Client",
  OTHER: "Autre",
}

export function kindLabel(kind: string): string {
  return KIND_LABELS[kind as ThirdPartyKind] ?? kind
}

/** Nom normalisé (casse, accents, espaces) — même règle serveur. */
export function normalizeName(value: string): string {
  return value
    .normalize("NFD")
    .replace(/[̀-ͯ]/g, "")
    .replace(/œ/g, "oe")
    .replace(/æ/g, "ae")
    .toLowerCase()
    .split(/\s+/)
    .filter(Boolean)
    .join(" ")
}

/**
 * Doublons probables signalés, jamais fusionnés : même NIF ou
 * même nom normalisé dans la liste affichée. Le cabinet tranche.
 */
export function probableDuplicateIds(parties: ThirdParty[]): Set<string> {
  const byTaxId = new Map<string, string[]>()
  const byName = new Map<string, string[]>()
  for (const party of parties) {
    if (party.tax_id) {
      const ids = byTaxId.get(party.tax_id) ?? []
      ids.push(party.id)
      byTaxId.set(party.tax_id, ids)
    }
    const name = normalizeName(party.name)
    const ids = byName.get(name) ?? []
    ids.push(party.id)
    byName.set(name, ids)
  }
  const duplicates = new Set<string>()
  for (const ids of [...byTaxId.values(), ...byName.values()]) {
    if (ids.length > 1) for (const id of ids) duplicates.add(id)
  }
  return duplicates
}

export async function loadThirdParties(
  tenantId: string,
  kind: string,
  q: string,
  signal?: AbortSignal,
): Promise<{ third_parties: ThirdParty[]; limit: number; total: number }> {
  return callApi(
    api().GET("/tenants/{tenant_id}/third-parties", {
      params: {
        path: { tenant_id: tenantId },
        query: {
          ...(kind ? { kind: kind as ThirdPartyKind } : {}),
          ...(q.trim() ? { q: q.trim() } : {}),
          limit: 200,
        },
      },
      signal,
    }),
  )
}

export async function createThirdParty(
  tenantId: string,
  body: ThirdPartyCreate,
): Promise<ThirdParty> {
  return callApi(
    api().POST("/tenants/{tenant_id}/third-parties", {
      params: { path: { tenant_id: tenantId } },
      body,
    }),
  )
}

export async function patchThirdParty(
  tenantId: string,
  thirdPartyId: string,
  body: ThirdPartyPatch,
): Promise<ThirdParty> {
  return callApi(
    api().PATCH("/tenants/{tenant_id}/third-parties/{third_party_id}", {
      params: { path: { tenant_id: tenantId, third_party_id: thirdPartyId } },
      body,
    }),
  )
}
