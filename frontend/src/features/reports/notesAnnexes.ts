// Notes annexes (#217) : les 36 notes du système normal dans
// l'ordre, statuts CALCULE / NEANT / A_COMPLETER, contrôles de
// cohérence et de couverture, lus depuis l'endpoint
// reports/notes-annexes (scope read). Le frontend n'agrège rien
// et n'invente aucun texte : notes, lignes, montants et statuts
// viennent du serveur. Aucun montant en flottant.

import { api, authFetchInit, callApi, type ApiClient } from "../../api/client.ts"
import { getBaseUrl } from "../../api/config.ts"
import type { components } from "../../api/schema.d.ts"
import type { IncomeStatementSelection } from "./incomeStatement.ts"

export type NotesAnnexesReport = components["schemas"]["NotesAnnexesReport"]
export type NotesAnnexesNote = components["schemas"]["NotesAnnexesNote"]
export type ReportSelection = IncomeStatementSelection

function selectionQuery(
  selection: ReportSelection,
): { fiscal_year_id: string } | { from: string; to: string } {
  return selection.mode === "fiscal_year"
    ? { fiscal_year_id: selection.fiscalYearId }
    : { from: selection.from, to: selection.to }
}

export function loadNotesAnnexes(
  tenantId: string,
  selection: ReportSelection,
  signal?: AbortSignal,
  client: ApiClient = api(),
) {
  return callApi(
    client.GET("/tenants/{tenant_id}/reports/notes-annexes", {
      params: {
        path: { tenant_id: tenantId } as never,
        query: selectionQuery(selection),
      },
      signal,
    }),
  )
}

export function notesAnnexesCsvUrl(
  tenantId: string,
  selection: ReportSelection,
  baseUrl: string = getBaseUrl(),
): string {
  const query = new URLSearchParams(
    selection.mode === "fiscal_year"
      ? { fiscal_year_id: selection.fiscalYearId }
      : { from: selection.from, to: selection.to },
  )
  return (
    `${baseUrl}/tenants/${encodeURIComponent(tenantId)}` +
    `/reports/notes-annexes.csv?${query.toString()}`
  )
}

export async function downloadNotesAnnexesCsv(
  tenantId: string,
  selection: ReportSelection,
): Promise<void> {
  const response = await fetch(
    notesAnnexesCsvUrl(tenantId, selection),
    authFetchInit("GET"),
  )
  if (!response.ok) {
    throw new Error(`Export CSV impossible (${response.status})`)
  }
  const blob = await response.blob()
  const objectUrl = URL.createObjectURL(blob)
  const link = document.createElement("a")
  link.href = objectUrl
  link.download =
    selection.mode === "fiscal_year"
      ? "notes-annexes.csv"
      : `notes-annexes-${selection.from}-${selection.to}.csv`
  link.click()
  URL.revokeObjectURL(objectUrl)
}
