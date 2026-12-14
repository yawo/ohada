// Revue OCR côte à côte, valeurs-seules (issue #63, FRONTEND.md 5.C).
//
// À gauche le document (GET /documents/{id}/file, proxy same-origin,
// jeton porteur), à droite les champs extraits du schéma v1. Aucun
// overlay de bounding boxes et aucune coordonnée simulée : le schéma
// v1 ne porte aucune position (décision #42, reporté au schéma v2).
// Les champs sous le seuil du tenant (défaut 8500 bp) sont en ambre.

import { useEffect, useState } from "react"
import { getToken } from "@/api/config"
import { documentFileUrl, formatConfidenceBp, isBelowThreshold } from "@/features/invoices/hitl"
import type { Extraction } from "@/features/invoices/extraction"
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

function DocumentViewer({
  tenantId,
  documentId,
  mimeType,
}: {
  tenantId: string
  documentId: string
  mimeType: string
}) {
  const [objectUrl, setObjectUrl] = useState<string | null>(null)
  const [error, setError] = useState<string | null>(null)
  useEffect(() => {
    const controller = new AbortController()
    let cancelled = false
    let url: string | null = null
    const token = getToken()
    fetch(documentFileUrl(tenantId, documentId), {
      signal: controller.signal,
      headers: token ? { Authorization: `Bearer ${token}` } : {},
    })
      .then(async (response) => {
        if (!response.ok) {
          throw new Error(`Fichier indisponible (${response.status})`)
        }
        const blob = await response.blob()
        url = URL.createObjectURL(blob)
        if (!cancelled) setObjectUrl(url)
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
  }, [tenantId, documentId])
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
        className="max-h-[24rem] w-full rounded-md border object-contain sm:max-h-[32rem]"
      />
    )
  }
  if (mimeType === "application/pdf") {
    return (
      <embed
        src={objectUrl}
        type="application/pdf"
        className="h-[24rem] w-full rounded-md border sm:h-[32rem]"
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

const TG_ATTESTATION_LABELS: Record<
  Extraction["tg_tax_attestation"]["status"],
  string
> = {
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
}: {
  tenantId: string
  documentId: string
  mimeType: string
  extraction: Extraction | null
  thresholdBp: number
}) {
  return (
    <div className="grid gap-4 lg:grid-cols-2">
      <section className="min-w-0 space-y-2" aria-labelledby="ocr-document-title">
        <h3 id="ocr-document-title" className="font-semibold">
          Pièce
        </h3>
        <DocumentViewer tenantId={tenantId} documentId={documentId} mimeType={mimeType} />
        <p className="text-xs text-muted-foreground">
          Viewer valeurs-seules : aucune zone surlignée, le schéma
          d'extraction v1 ne porte pas de coordonnées.
        </p>
      </section>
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
                value={extraction.supplier.name ?? "—"}
                confidenceBp={extraction.supplier.confidence_bp}
                thresholdBp={thresholdBp}
              />
              <Field
                label="NIF / NCC"
                value={
                  extraction.supplier.tax_id
                    ? `${extraction.supplier.tax_id} (${extraction.supplier.tax_id_kind})`
                    : `Absent (${extraction.supplier.tax_id_kind})`
                }
                confidenceBp={extraction.supplier.confidence_bp}
                thresholdBp={thresholdBp}
              />
              <Field
                label="N° de pièce"
                value={extraction.document.number ?? "—"}
                confidenceBp={extraction.document.confidence_bp}
                thresholdBp={thresholdBp}
              />
              <Field
                label="Date de pièce"
                value={extraction.document.issue_date ?? "—"}
                confidenceBp={extraction.document.confidence_bp}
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
                      key={line.line_ref}
                      className={cn(
                        "rounded-md border p-2 text-sm",
                        isBelowThreshold(line.confidence_bp, thresholdBp) &&
                          "border-amber-500 bg-amber-50 dark:bg-amber-950/40",
                      )}
                    >
                      <p className="flex flex-wrap items-center justify-between gap-2">
                        <span className="font-medium">
                          {line.line_ref} · {line.description}
                        </span>
                        <ConfidenceBadge
                          confidenceBp={line.confidence_bp}
                          thresholdBp={thresholdBp}
                        />
                      </p>
                      <p className="mt-1 text-muted-foreground">
                        HT {formatAmount(line.amount_ht)} · TVA{" "}
                        {formatAmount(line.vat_amount)} · TTC{" "}
                        {formatAmount(line.amount_ttc)}
                        {line.vat_rate_printed_pct !== null &&
                          ` · TVA imprimée ${line.vat_rate_printed_pct} %`}
                      </p>
                    </li>
                  ))}
                </ul>
              )}
            </div>
            <div className="rounded-md border p-2 text-sm">
              <p className="flex flex-wrap items-center justify-between gap-2">
                <span className="font-medium">Totaux</span>
                {extraction.totals.arithmetic_consistent === false ? (
                  <span role="alert" className="font-medium text-destructive">
                    HT + TVA ≠ TTC
                  </span>
                ) : extraction.totals.arithmetic_consistent === true ? (
                  <span>HT + TVA = TTC</span>
                ) : (
                  <span className="text-muted-foreground">
                    Cohérence arithmétique inconnue
                  </span>
                )}
              </p>
              <p className="mt-1 text-muted-foreground">
                HT {formatAmount(extraction.totals.total_ht)} · TVA{" "}
                {formatAmount(extraction.totals.total_vat)} · TTC{" "}
                {formatAmount(extraction.totals.total_ttc)}
              </p>
            </div>
            <div className="space-y-2 rounded-md border p-2 text-sm">
              <p>
                <span className="font-medium">Facture électronique : </span>
                {extraction.e_invoice.kind}
                {extraction.e_invoice.qr_code_present ? " · QR présent" : " · sans QR"}
                {" — "}
                {extraction.e_invoice.evidence}
              </p>
              <p>
                <span className="font-medium">Attestation fiscale TG : </span>
                {TG_ATTESTATION_LABELS[extraction.tg_tax_attestation.status]}
                {extraction.tg_tax_attestation.expiry_date
                  ? ` (expire le ${extraction.tg_tax_attestation.expiry_date})`
                  : ""}
              </p>
              {extraction.mobile_money.is_mobile_money && (
                <p>
                  <span className="font-medium">Mobile Money : </span>
                  principal {formatAmount(extraction.mobile_money.principal_amount)}
                  {" · frais "}
                  {formatAmount(extraction.mobile_money.operator_fee_amount)}
                  {" (séparés du principal)"}
                </p>
              )}
              <p>
                <span className="font-medium">Qualité : </span>
                {formatConfidenceBp(extraction.quality.overall_confidence_bp)}
                {extraction.quality.flags.length > 0
                  ? ` · ${extraction.quality.flags.join(", ")}`
                  : " · aucun signalement"}
              </p>
            </div>
          </>
        )}
      </section>
    </div>
  )
}
