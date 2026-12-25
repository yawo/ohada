// Revue OCR côte à côte, valeurs-seules (issue #63, FRONTEND.md 5.C).
//
// À gauche le document (GET /documents/{id}/file, proxy same-origin,
// session navigateur ou jeton manuel selon le mode, #163), à droite
// les champs extraits du schéma v1. Aucun
// overlay de bounding boxes et aucune coordonnée simulée : le schéma
// v1 ne porte aucune position (décision #42, reporté au schéma v2).
// Les champs sous le seuil du tenant (défaut 8500 bp) sont en ambre.

import { useEffect, useState, useSyncExternalStore } from "react"
import { getAuthMode, getSessionVersion, isAuthenticated, isCurrentSession, rotateAuthSession, subscribeToSession } from "@/api/config"
import { authFetchInit } from "@/api/client"
import { documentFileUrl, formatConfidenceBp, isBelowThreshold } from "@/features/invoices/hitl"
import type { ExtractionView } from "@/features/invoices/extraction"
import { formatXof } from "@/lib/money"
import { cn } from "@/lib/utils"
import { ConfidenceBadge } from "./ConfidenceBadge"

function formatAmount(amount: number | null | undefined): string {
  return amount === null || amount === undefined
    ? "—"
    : formatXof(String(amount))
}

function Field({
  label,
  value,
  confidenceBp,
  thresholdBp,
}: {
  label: string
  value: string
  confidenceBp: number | null | undefined
  thresholdBp: number
}) {
  const below = isBelowThreshold(confidenceBp, thresholdBp)
  return (
    <div
      className={cn(
        "rounded-md border p-2",
        below && "border-amber-500 bg-amber-50 dark:bg-amber-950/40",
      )}
    >
      <p className="flex flex-wrap items-center justify-between gap-2 text-xs text-muted-foreground">
        <span>{label}</span>
        <ConfidenceBadge
          confidenceBp={confidenceBp}
          thresholdBp={thresholdBp}
        />
      </p>
      <p className="mt-1 break-words text-sm font-medium">{value}</p>
    </div>
  )
}

export function DocumentViewer({
  tenantId,
  documentId,
  mimeType,
}: {
  tenantId: string
  documentId: string
  mimeType: string
}) {
  const sessionVersion = useSyncExternalStore(subscribeToSession, getSessionVersion)
  const [objectUrl, setObjectUrl] = useState<string | null>(null)
  const [error, setError] = useState<string | null>(null)
  useEffect(() => {
    const controller = new AbortController()
    let cancelled = false
    let url: string | null = null
    fetch(documentFileUrl(tenantId, documentId), {
      signal: controller.signal,
      ...authFetchInit(),
    })
      .then(async (response) => {
        // Réponse d'une génération périmée : aucun aperçu, aucun
        // effet 401 sur la session courante.
        if (cancelled || !isCurrentSession(sessionVersion)) return
        if (response.status === 401 && getAuthMode() === "browser" && isAuthenticated()) {
          rotateAuthSession("expiree")
          return
        }
        if (!response.ok) {
          throw new Error(`Fichier indisponible (${response.status})`)
        }
        const blob = await response.blob()
        if (cancelled || !isCurrentSession(sessionVersion)) return
        url = URL.createObjectURL(blob)
        if (!cancelled && isCurrentSession(sessionVersion)) setObjectUrl(url)
        else URL.revokeObjectURL(url)
      })
      .catch((fetchError: unknown) => {
        if (!cancelled) {
          setError(
            fetchError instanceof Error ? fetchError.message : "Fichier indisponible",
          )
        }
      })
    return () => {
      cancelled = true
      controller.abort()
      if (url) URL.revokeObjectURL(url)
    }
  }, [tenantId, documentId, sessionVersion])
  if (error) {
    return (
      <p role="alert" className="text-sm text-destructive">
        {error}
      </p>
    )
  }
  if (!objectUrl) return <p role="status" className="text-sm">Chargement du document…</p>
  if (mimeType.startsWith("image/")) {
    return (
      <img
        src={objectUrl}
        alt="Pièce comptable"
        className="max-h-[34rem] w-full bg-white object-contain shadow-sm"
      />
    )
  }
  if (mimeType === "application/pdf") {
    return (
      <embed
        src={objectUrl}
        type="application/pdf"
        className="h-[28rem] w-full bg-white shadow-sm sm:h-[34rem]"
      />
    )
  }
  return (
    <p className="text-sm">
      Aperçu non disponible pour ce type de fichier.{" "}
      <a className="underline" href={objectUrl} download>
        Télécharger la pièce
      </a>
    </p>
  )
}

const TG_ATTESTATION_LABELS: Record<string, string> = {
  PRESENT_VALID_DATE: "Présente, date valide",
  PRESENT_EXPIRED: "Présente, expirée",
  PRESENT_DATE_UNREADABLE: "Présente, date illisible",
  ABSENT: "Absente",
  NOT_APPLICABLE: "Non applicable",
}

/**
 * Revue OCR : document + valeurs extraites. `extraction` null = pas
 * d'extraction validée pour cette tâche : on l'affiche tel quel, sans
 * inventer de valeurs.
 */
export function OcrReview({
  tenantId,
  documentId,
  mimeType,
  extraction,
  thresholdBp,
  showDocument = true,
}: {
  tenantId: string
  documentId: string
  mimeType: string
  extraction: ExtractionView | null
  thresholdBp: number
  showDocument?: boolean
}) {
  return (
    <div className={showDocument ? "grid gap-4 lg:grid-cols-2" : "grid gap-4"}>
      {showDocument && (
      <section className="min-w-0 space-y-2" aria-labelledby="ocr-document-title">
        <h3 id="ocr-document-title" className="font-semibold">
          Pièce
        </h3>
        <DocumentViewer tenantId={tenantId} documentId={documentId} mimeType={mimeType} />
        <p className="text-xs text-muted-foreground">
          Viewer valeurs-seules : aucune zone surlignée, le schéma
          d'extraction ne porte pas de coordonnées.
        </p>
      </section>
      )}
      <section className="min-w-0 space-y-3" aria-labelledby="ocr-values-title">
        <h3 id="ocr-values-title" className="font-semibold">
          Valeurs extraites
        </h3>
        {!extraction ? (
          <p className="text-sm text-muted-foreground">
            Aucune extraction validée pour cette pièce.
          </p>
        ) : (
          <>
            <div className="grid gap-2 sm:grid-cols-2">
              <Field
                label="Fournisseur"
                value={extraction.supplierName ?? "—"}
                confidenceBp={extraction.supplierConfidenceBp}
                thresholdBp={thresholdBp}
              />
              <Field
                label="NIF / NCC"
                value={
                  extraction.taxIds.length > 0
                    ? extraction.taxIds
                        .map((t) => (t.value ? `${t.value} (${t.kind})` : `Absent (${t.kind})`))
                        .join(" · ")
                    : "Absent"
                }
                confidenceBp={extraction.supplierConfidenceBp}
                thresholdBp={thresholdBp}
              />
              <Field
                label="N° de pièce"
                value={extraction.documentNumber ?? "—"}
                confidenceBp={extraction.documentConfidenceBp}
                thresholdBp={thresholdBp}
              />
              <Field
                label="Date de pièce"
                value={extraction.issueDate ?? "—"}
                confidenceBp={extraction.documentConfidenceBp}
                thresholdBp={thresholdBp}
              />
            </div>
            <div className="space-y-2">
              <h4 className="text-sm font-medium">Lignes</h4>
              {extraction.lines.length === 0 ? (
                <p className="text-sm text-muted-foreground">Aucune ligne extraite.</p>
              ) : (
                <ul className="space-y-2">
                  {extraction.lines.map((line) => (
                    <li
                      key={line.lineRef}
                      className={cn(
                        "rounded-md border p-2 text-sm",
                        isBelowThreshold(line.confidenceBp, thresholdBp) &&
                          "border-amber-500 bg-amber-50 dark:bg-amber-950/40",
                      )}
                    >
                      <p className="flex flex-wrap items-center justify-between gap-2">
                        <span className="font-medium">
                          {line.lineRef} · {line.description ?? "—"}
                        </span>
                        <ConfidenceBadge
                          confidenceBp={line.confidenceBp}
                          thresholdBp={thresholdBp}
                        />
                      </p>
                      <p className="mt-1 text-muted-foreground">
                        HT {formatAmount(line.amountHt)} · TVA{" "}
                        {formatAmount(line.vatAmount)} · TTC{" "}
                        {formatAmount(line.amountTtc)}
                        {line.vatRatePct !== null &&
                          ` · TVA imprimée ${line.vatRatePct} %`}
                      </p>
                    </li>
                  ))}
                </ul>
              )}
            </div>
            <div className="rounded-md border p-2 text-sm">
              <p className="flex flex-wrap items-center justify-between gap-2">
                <span className="font-medium">Totaux</span>
                {extraction.totals.coherence === "INCONSISTENT" ? (
                  <span role="alert" className="font-medium text-destructive">
                    HT + TVA ≠ TTC
                  </span>
                ) : extraction.totals.coherence === "CONSISTENT" ? (
                  <span>HT + TVA = TTC</span>
                ) : (
                  <span className="text-muted-foreground">
                    Cohérence arithmétique inconnue
                  </span>
                )}
              </p>
              <p className="mt-1 text-muted-foreground">
                HT {formatAmount(extraction.totals.totalHt)} · TVA{" "}
                {formatAmount(extraction.totals.totalVat)} · TTC{" "}
                {formatAmount(extraction.totals.totalTtc)}
              </p>
            </div>
            <div className="space-y-2 rounded-md border p-2 text-sm">
              <p>
                <span className="font-medium">Facture électronique : </span>
                {extraction.eInvoice.kind}
                {extraction.eInvoice.qrPresent === true
                  ? " · QR présent"
                  : extraction.eInvoice.qrPresent === false
                    ? " · sans QR"
                    : " · QR inconnu"}
                {extraction.eInvoice.evidence ? ` — ${extraction.eInvoice.evidence}` : ""}
              </p>
              <p>
                <span className="font-medium">Attestation fiscale TG : </span>
                {TG_ATTESTATION_LABELS[extraction.attestation.status] ?? extraction.attestation.status}
                {extraction.attestation.expiryDate
                  ? ` (expire le ${extraction.attestation.expiryDate})`
                  : ""}
              </p>
              {extraction.mobileMoney.isMobileMoney && (
                <p>
                  <span className="font-medium">Mobile Money : </span>
                  principal {formatAmount(extraction.mobileMoney.principalAmount)}
                  {" · frais "}
                  {formatAmount(extraction.mobileMoney.operatorFeeAmount)}
                  {" (séparés du principal)"}
                </p>
              )}
              <p>
                <span className="font-medium">Qualité : </span>
                {formatConfidenceBp(extraction.quality.overallConfidenceBp)}
                {extraction.quality.flags.length > 0
                  ? ` · ${extraction.quality.flags.join(", ")}`
                  : " · aucun signalement"}
              </p>
              {extraction.validationFlags.length > 0 && (
                <ul className="mt-1 space-y-1">
                  {extraction.validationFlags.map((flag, index) => (
                    <li key={`${flag.code}-${index}`}>
                      <span className="font-medium">{flag.code}</span> ·{" "}
                      {flag.fieldPath} — {flag.detail}
                    </li>
                  ))}
                </ul>
              )}
            </div>
          </>
        )}
      </section>
    </div>
  )
}
