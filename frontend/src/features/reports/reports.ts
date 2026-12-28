// États (#193) : balance générale et état TVA du mois, lus depuis
// les endpoints rapports (scope read). Le frontend n'agrège rien :
// totaux, soldes, ventilation TVA et net viennent du serveur, par
// rôle du pack résolu pour le dossier. Aucun montant en flottant.

import { api, callApi, type ApiClient } from "../../api/client.ts"
import type { components } from "../../api/schema.d.ts"

export type TrialBalanceReport = components["schemas"]["TrialBalanceReport"]
export type TrialBalanceAccount = components["schemas"]["TrialBalanceAccount"]
export type VatReport = components["schemas"]["VatReport"]
export type VatReportRole = components["schemas"]["VatReportRole"]

export type ReportPeriod = { from: string; to: string }

/** Mois courant (défaut de l'écran) : premier et dernier jour. */
export function currentMonthPeriod(now: Date = new Date()): ReportPeriod {
  const year = now.getFullYear()
  const month = now.getMonth()
  const pad = (value: number) => String(value).padStart(2, "0")
  const lastDay = new Date(year, month + 1, 0).getDate()
  return {
    from: `${year}-${pad(month + 1)}-01`,
    to: `${year}-${pad(month + 1)}-${pad(lastDay)}`,
  }
}

function tenantPath(tenantId: string) {
  return {
    pathSerializer: (url: string) =>
      url.replace("{tenant_id}", () => encodeURIComponent(tenantId)),
  }
}

export function loadTrialBalance(
  tenantId: string,
  period: ReportPeriod,
  signal?: AbortSignal,
  client: ApiClient = api(),
) {
  return callApi(
    client.GET("/tenants/{tenant_id}/reports/trial-balance", {
      ...tenantPath(tenantId),
      params: {
        path: { tenant_id: tenantId } as never,
        query: { from: period.from, to: period.to },
      },
      signal,
    }),
  )
}

export function loadVatReport(
  tenantId: string,
  period: ReportPeriod,
  signal?: AbortSignal,
  client: ApiClient = api(),
) {
  return callApi(
    client.GET("/tenants/{tenant_id}/reports/vat", {
      ...tenantPath(tenantId),
      params: {
        path: { tenant_id: tenantId } as never,
        query: { from: period.from, to: period.to },
      },
      signal,
    }),
  )
}

const ROLE_LABELS: Record<VatReportRole["role"], string> = {
  VAT_COLLECTED: "TVA collectée",
  VAT_RECOVERABLE_FIXED_ASSETS: "TVA récupérable sur immobilisations",
  VAT_RECOVERABLE_PURCHASES: "TVA récupérable sur achats",
  VAT_RECOVERABLE_OTHER_1: "TVA récupérable sur transport",
  VAT_RECOVERABLE_OTHER_2: "TVA récupérable sur services extérieurs",
}

/** Libellé français d'une nature TVA (le libellé du pack reste affiché). */
export function vatRoleLabel(role: VatReportRole["role"]): string {
  return ROLE_LABELS[role]
}

function csvCell(value: string): string {
  return /[";\n]/.test(value) ? `"${value.replace(/"/g, '""')}"` : value
}

function csv(rows: string[][]): string {
  return rows.map((row) => row.map(csvCell).join(";")).join("\n") + "\n"
}

const SIDE_LABELS: Record<TrialBalanceAccount["balance_side"], string> = {
  DEBIT: "Débit",
  CREDIT: "Crédit",
  ZERO: "Soldé",
}

/** CSV balance identique à l'écran : mêmes lignes, montants XOF entiers. */
export function trialBalanceCsv(report: TrialBalanceReport): string {
  // #203 : colonnes d'à-nouveaux seulement quand un à-nouveau
  // courant comptabilisé existe ; totaux de période inchangés.
  const hasOpening = report.opening_entry_id != null
  return csv([
    hasOpening
      ? [
          "Compte",
          "Libellé",
          "Solde d'ouverture (XOF)",
          "Total débit (XOF)",
          "Total crédit (XOF)",
          "Solde (XOF)",
          "Solde final (XOF)",
          "Sens",
        ]
      : ["Compte", "Libellé", "Total débit (XOF)", "Total crédit (XOF)", "Solde (XOF)", "Sens"],
    ...report.accounts.map((account) =>
      hasOpening
        ? [
            account.account_code,
            account.label ?? "",
            account.opening_balance_xof ?? "",
            account.total_debit_xof,
            account.total_credit_xof,
            account.balance_xof,
            account.final_balance_xof ?? "",
            SIDE_LABELS[account.balance_side],
          ]
        : [
            account.account_code,
            account.label ?? "",
            account.total_debit_xof,
            account.total_credit_xof,
            account.balance_xof,
            SIDE_LABELS[account.balance_side],
          ],
    ),
    hasOpening
      ? [
          "",
          "Totaux généraux",
          "",
          report.total_debit_xof,
          report.total_credit_xof,
          "",
          "",
          "",
        ]
      : ["", "Totaux généraux", report.total_debit_xof, report.total_credit_xof, "", ""],
  ])
}

/** CSV TVA identique à l'écran : natures, bases, net. */
export function vatReportCsv(report: VatReport): string {
  return csv([
    ["Nature", "Compte", "Libellé du pack", "Base HT (XOF)", "Montant (XOF)"],
    ...report.roles.map((role) => [
      vatRoleLabel(role.role),
      role.account_code,
      role.label,
      role.base_xof ?? "",
      role.amount_xof,
    ]),
    ["TVA récupérable totale", "", "", "", report.recoverable_total_xof],
    [
      report.net.side === "CREDIT_CARRY_FORWARD"
        ? "Crédit de TVA à reporter"
        : "TVA nette due",
      report.net.account_code,
      report.net.label,
      "",
      report.net.amount_xof,
    ],
  ])
}
