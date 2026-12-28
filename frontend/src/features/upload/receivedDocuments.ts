// Pièces reçues (#176) : libellés et règles d'affichage de la
// liste GET /tenants/{tenant_id}/documents (import manuel et
// canal WhatsApp). Aucune donnée inventée : un code inconnu
// s'affiche tel quel.

import type { components } from "@/api/schema.d.ts"
import { isoToFrenchDate } from "@/lib/dateField"

export type ReceivedDocument = components["schemas"]["ReceivedDocument"]

export function channelLabel(channel: ReceivedDocument["channel"]): string {
  switch (channel) {
    case "WHATSAPP":
      return "WhatsApp"
    case "UPLOAD":
      return "Import"
    case "EMAIL":
      return "Courriel"
    case "BANK_STATEMENT":
      return "Relevé bancaire"
    case "MOBILE_MONEY_STATEMENT":
      return "Relevé Mobile Money"
    default:
      return channel
  }
}

export function documentTypeLabel(docType: ReceivedDocument["doc_type"]): string {
  switch (docType) {
    case "PURCHASE_INVOICE":
      return "Facture d'achat"
    case "SALES_INVOICE":
      return "Facture de vente"
    case "BANK_STATEMENT":
      return "Relevé bancaire"
    case "MOBILE_MONEY_STATEMENT":
      return "Relevé Mobile Money"
    case null:
    case undefined:
      return "Type en cours de détermination"
    default:
      return docType
  }
}

export function receivedStatusLabel(status: ReceivedDocument["status"]): string {
  switch (status) {
    case "RECEIVED":
      return "Reçue, traitement en cours"
    case "ACCEPTED":
      return "Acceptée, traitement en cours"
    case "IGNORED":
      return "Ignorée (non comptable)"
    case "EXTRACTED":
      return "Extraction terminée"
    case "PENDING_HITL":
      return "En validation humaine"
    case "BLOCKED":
      return "Bloquée, à traiter"
    case "POSTED":
      return "Comptabilisée"
    case "REJECTED":
      return "Rejetée"
    case "ERROR":
      return "Erreur de traitement"
    default:
      return status
  }
}

/** Relevé sans compte : à rattacher à la main via resume (#176). */
export function isStatementToAttach(document: ReceivedDocument): boolean {
  return (
    (document.doc_type === "BANK_STATEMENT" ||
      document.doc_type === "MOBILE_MONEY_STATEMENT") &&
    !document.financial_account_id
  )
}

/** Horodatage ISO UTC -> « jj/mm/aaaa à hh:mm » (heure UTC relue). */
export function formatReceivedAt(receivedAt: string): string {
  const date = isoToFrenchDate(receivedAt.slice(0, 10))
  const time = receivedAt.slice(11, 16)
  if (!date) return receivedAt
  return /^\d{2}:\d{2}$/.test(time) ? `${date} à ${time}` : date
}
