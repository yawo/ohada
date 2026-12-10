// Upload de pièces (issue #65) : constantes et règles du contrat
// POST /documents (FRONTEND.md 7.4). Le suivi poll GET /documents/{id}
// jusqu'à un statut terminal (triage tranché ou erreur pipeline).

export const ACCEPTED_MIME_TYPES = [
  "application/pdf",
  "image/png",
  "image/jpeg",
  "image/webp",
] as const

export const MAX_UPLOAD_BYTES = 20 * 1024 * 1024

export type UploadValidation = { ok: true } | { ok: false; error: string }

/** Validation locale avant envoi : type MIME et taille (20 Mio max). */
export function validateUploadFile(file: {
  type: string
  size: number
}): UploadValidation {
  if (!(ACCEPTED_MIME_TYPES as readonly string[]).includes(file.type)) {
    return {
      ok: false,
      error: "Format accepté : PDF, PNG, JPEG ou WebP",
    }
  }
  if (file.size <= 0) {
    return { ok: false, error: "Le fichier est vide" }
  }
  if (file.size > MAX_UPLOAD_BYTES) {
    return { ok: false, error: "Le fichier dépasse 20 Mio" }
  }
  return { ok: true }
}

/**
 * Statut terminal pour le suivi : le triage est tranché (ACCEPTED/IGNORED)
 * ou le pipeline a produit un résultat / une erreur. Tant que le document
 * est RECEIVED sans erreur, on continue de poller.
 */
export function isTerminalDocumentStatus(
  triageStatus: string,
  derivedStatus: string,
): boolean {
  if (derivedStatus === "ERROR") return true
  return triageStatus !== "RECEIVED"
}
