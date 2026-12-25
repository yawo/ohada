// Miroirs zod des payloads d'extraction et d'imputation (issue #63).
//
// Le détail HITL renvoie l'extraction en JSON libre (TaskDetail.extraction
// est `unknown` dans schema.d.ts) : on la valide ici contre
// specs/schemas/extraction.schema.json v1, sans jamais inventer de champ.
// L'imputation renvoie aussi du JSON libre (ImputationRunView.candidates
// et .decision) : on le parse contre specs/schemas/imputation.schema.json
// v1. Aucune coordonnée bbox n'existe dans ces schémas (décision #42) :
// rien ici ne porte de position dans le document.

import { z } from "zod"
import { ConfidenceBpSchema } from "../../api/schemas.ts"

const NullableString = z.string().nullable()
const XofOrNull = z.number().int().nullable()
const Bp = ConfidenceBpSchema

export const ExtractionSupplierSchema = z.object({
  name: NullableString,
  tax_id: NullableString,
  tax_id_kind: z.enum(["NIF", "NCC", "OTHER", "ABSENT"]),
  address: NullableString.optional(),
  confidence_bp: Bp,
})

export const ExtractionDocumentSchema = z.object({
  number: NullableString,
  issue_date: z.string().nullable(),
  due_date: z.string().nullable().optional(),
  confidence_bp: Bp,
})

export const ExtractionLineSchema = z.object({
  line_ref: z.string(),
  description: z.string(),
  quantity_text: NullableString.optional(),
  amount_ht: XofOrNull,
  vat_rate_printed_pct: z.number().nullable(),
  airsi_rate_printed_pct: z.number().nullable().optional(),
  vat_amount: XofOrNull,
  amount_ttc: XofOrNull,
  confidence_bp: Bp,
})

export const ExtractionTotalsSchema = z.object({
  total_ht: XofOrNull,
  total_vat: XofOrNull,
  total_ttc: XofOrNull,
  arithmetic_consistent: z.boolean().nullable(),
})

export const ExtractionEInvoiceSchema = z.object({
  kind: z.enum(["FNE", "RNE", "FEC", "NONE", "UNREADABLE"]),
  qr_code_present: z.boolean(),
  fne_visual_present: z.boolean().nullable().optional(),
  serial_number: NullableString.optional(),
  fingerprint_present: z.boolean().nullable().optional(),
  evidence: z.string(),
})

export const ExtractionTgAttestationSchema = z.object({
  status: z.enum([
    "PRESENT_VALID_DATE",
    "PRESENT_EXPIRED",
    "PRESENT_DATE_UNREADABLE",
    "ABSENT",
    "NOT_APPLICABLE",
  ]),
  expiry_date: z.string().nullable().optional(),
})

export const ExtractionMobileMoneySchema = z.object({
  is_mobile_money: z.boolean(),
  operator: z
    .enum([
      "WAVE",
      "ORANGE_MONEY",
      "MTN_MOMO",
      "MIXX_BY_YAS",
      "FLOOZ",
      "MOOV_MONEY",
      "OTHER",
    ])
    .nullable()
    .optional(),
  transaction_id: NullableString.optional(),
  direction: z.enum(["IN", "OUT", "UNKNOWN"]).nullable().optional(),
  principal_amount: XofOrNull.optional(),
  operator_fee_amount: XofOrNull.optional(),
})

export const ExtractionQualitySchema = z.object({
  overall_confidence_bp: Bp,
  flags: z.array(
    z.enum([
      "BLURRY",
      "CROPPED",
      "MULTI_PAGE_INCOMPLETE",
      "HANDWRITTEN",
      "LOW_RESOLUTION",
      "SUSPECTED_ALTERED",
      "TEXT_INSTRUCTIONS_IN_DOCUMENT",
      "NOT_AN_ACCOUNTING_DOCUMENT",
    ]),
  ),
})

/** ExtractionResult v1 (specs/schemas/extraction.schema.json). */
export const ExtractionSchema = z.object({
  schema_version: z.literal("1"),
  document_type: z.enum([
    "PURCHASE_INVOICE",
    "SALES_INVOICE",
    "BANK_STATEMENT",
    "MOBILE_MONEY_STATEMENT",
    "OTHER",
  ]),
  currency: z.enum(["XOF", "OTHER", "UNREADABLE"]),
  country_code_detected: z.enum(["CI", "TG", "SN", "OTHER", "UNKNOWN"]).optional(),
  supplier: ExtractionSupplierSchema,
  document: ExtractionDocumentSchema,
  lines: z.array(ExtractionLineSchema),
  totals: ExtractionTotalsSchema,
  e_invoice: ExtractionEInvoiceSchema,
  tg_tax_attestation: ExtractionTgAttestationSchema,
  mobile_money: ExtractionMobileMoneySchema,
  quality: ExtractionQualitySchema,
})

export type Extraction = z.infer<typeof ExtractionSchema>

/** Vue d'affichage commune v1/v2 (#138) : champs nullables, aucune
 * valeur inventée (QR inconnu ≠ absent, identifiants multiples
 * conservés, cohérence v2 lue de la validation, pas dérivée). */
export type ExtractionView = {
  version: "1" | "2"
  supplierName: string | null
  taxIds: { kind: string; value: string | null }[]
  supplierConfidenceBp: number
  documentNumber: string | null
  issueDate: string | null
  documentConfidenceBp: number
  lines: {
    lineRef: string
    description: string | null
    amountHt: number | null
    vatAmount: number | null
    amountTtc: number | null
    vatRatePct: number | null
    airsiRatePct: number | null
    confidenceBp: number
  }[]
  totals: {
    totalHt: number | null
    totalVat: number | null
    totalTtc: number | null
    coherence: string
  }
  eInvoice: { kind: string; qrPresent: boolean | null; evidence: string | null }
  attestation: { status: string; expiryDate: string | null }
  mobileMoney: {
    isMobileMoney: boolean
    principalAmount: number | null
    operatorFeeAmount: number | null
  }
  quality: { overallConfidenceBp: number; flags: string[] }
  validationFlags: { code: string; fieldPath: string; detail: string }[]
  packProvenance: { packId: string; packVersion: string; contentHash: string } | null
}

export type ExtractionParse =
  | { ok: true; data: ExtractionView }
  | { ok: false; errors: string[] }

const PartyV2 = z.object({
  legal_name: NullableString,
  tax_identifiers: z.array(
    z.object({ kind: z.string(), value: NullableString, confidence_bp: Bp }),
  ),
  confidence_bp: Bp,
})
const ExtractionV2EnvelopeSchema = z.object({
  extraction_schema_version: z.literal("2"),
  document_type: z.string(),
  document_subtype: z.string().nullable().optional(),
  normalized: z
    .object({
      record_schema_version: z.literal("2"),
      source_schema_version: z.literal("2"),
      extraction: z.object({
        schema_version: z.literal("2"),
        parties: z.object({ supplier: PartyV2 }),
        document: z.object({
          number: NullableString,
          issue_date: NullableString,
          confidence_bp: Bp,
        }),
        lines: z.array(
          z.object({
            line_ref: z.string(),
            description: NullableString,
            amount_ht: XofOrNull,
            vat_rate_printed_bp: z.number().int().nullable(),
            airsi_rate_printed_bp: z.number().int().nullable().optional(),
            vat_amount: XofOrNull,
            amount_ttc: XofOrNull,
            confidence_bp: Bp,
          }),
        ),
        totals: z.object({
          total_ht: XofOrNull,
          total_vat: XofOrNull,
          total_ttc: XofOrNull,
        }),
        certification: z.object({
          kind: z.string(),
          qr_code_present: z.boolean().nullable(),
          evidence: NullableString,
        }),
        tax_evidence: z.object({
          attestation: z.object({
            status: z.string(),
            expiry_date: NullableString.optional(),
          }),
        }),
        mobile_money: z.object({
          is_mobile_money: z.boolean(),
          principal_amount_xof: XofOrNull.optional(),
          operator_fee_amount_xof: XofOrNull.optional(),
        }),
        quality: z.object({
          overall_confidence_bp: Bp,
          flags: z.array(z.string()),
        }),
      }),
      pack_provenance: z
        .object({
          pack_id: z.string(),
          pack_version: z.string(),
          content_hash: z.string(),
        })
        .nullable()
        .optional(),
      validation: z.object({
        status: z.string(),
        totals_check: z.string(),
        flags: z.array(
          z.object({ code: z.string(), field_path: z.string(), detail: z.string() }),
        ),
      }),
    })
    .nullable(),
})

function zodErrors(error: z.ZodError): string[] {
  return error.issues.map(
    (issue) => `${issue.path.join(".") || "extraction"} : ${issue.message}`,
  )
}

/** Valide selon la version persistée (#138) : v1 brut ou enveloppe
 * v2 explicite, jamais v2 déguisée en v1. Invalide = erreurs, pas
 * de valeurs affichées comme sûres. */
export function parseExtraction(payload: unknown): ExtractionParse {
  if (payload === null || payload === undefined) {
    return { ok: false, errors: ["Aucune extraction disponible."] }
  }
  if (
    typeof payload === "object" &&
    (payload as { extraction_schema_version?: unknown }).extraction_schema_version === "2"
  ) {
    const parsed = ExtractionV2EnvelopeSchema.safeParse(payload)
    if (!parsed.success) return { ok: false, errors: zodErrors(parsed.error) }
    const normalized = parsed.data.normalized
    if (!normalized) {
      return { ok: false, errors: ["Extraction v2 sans enregistrement normalisé."] }
    }
    const e = normalized.extraction
    return {
      ok: true,
      data: {
        version: "2",
        supplierName: e.parties.supplier.legal_name,
        taxIds: e.parties.supplier.tax_identifiers.map((t) => ({
          kind: t.kind,
          value: t.value,
        })),
        supplierConfidenceBp: e.parties.supplier.confidence_bp,
        documentNumber: e.document.number,
        issueDate: e.document.issue_date,
        documentConfidenceBp: e.document.confidence_bp,
        lines: e.lines.map((line) => ({
          lineRef: line.line_ref,
          description: line.description,
          amountHt: line.amount_ht,
          vatAmount: line.vat_amount,
          amountTtc: line.amount_ttc,
          vatRatePct:
            line.vat_rate_printed_bp === null ? null : line.vat_rate_printed_bp / 100,
          airsiRatePct:
            line.airsi_rate_printed_bp == null
              ? null
              : line.airsi_rate_printed_bp / 100,
          confidenceBp: line.confidence_bp,
        })),
        totals: {
          totalHt: e.totals.total_ht,
          totalVat: e.totals.total_vat,
          totalTtc: e.totals.total_ttc,
          coherence: normalized.validation.totals_check,
        },
        eInvoice: {
          kind: e.certification.kind,
          qrPresent: e.certification.qr_code_present,
          evidence: e.certification.evidence,
        },
        attestation: {
          status: e.tax_evidence.attestation.status,
          expiryDate: e.tax_evidence.attestation.expiry_date ?? null,
        },
        mobileMoney: {
          isMobileMoney: e.mobile_money.is_mobile_money,
          principalAmount: e.mobile_money.principal_amount_xof ?? null,
          operatorFeeAmount: e.mobile_money.operator_fee_amount_xof ?? null,
        },
        quality: {
          overallConfidenceBp: e.quality.overall_confidence_bp,
          flags: e.quality.flags,
        },
        validationFlags: normalized.validation.flags.map((flag) => ({
          code: flag.code,
          fieldPath: flag.field_path,
          detail: flag.detail,
        })),
        packProvenance: normalized.pack_provenance
          ? {
              packId: normalized.pack_provenance.pack_id,
              packVersion: normalized.pack_provenance.pack_version,
              contentHash: normalized.pack_provenance.content_hash,
            }
          : null,
      },
    }
  }
  const parsed = ExtractionSchema.safeParse(payload)
  if (!parsed.success) return { ok: false, errors: zodErrors(parsed.error) }
  const e = parsed.data
  return {
    ok: true,
    data: {
      version: "1",
      supplierName: e.supplier.name,
      taxIds: [{ kind: e.supplier.tax_id_kind, value: e.supplier.tax_id }],
      supplierConfidenceBp: e.supplier.confidence_bp,
      documentNumber: e.document.number,
      issueDate: e.document.issue_date,
      documentConfidenceBp: e.document.confidence_bp,
      lines: e.lines.map((line) => ({
        lineRef: line.line_ref,
        description: line.description,
        amountHt: line.amount_ht,
        vatAmount: line.vat_amount,
        amountTtc: line.amount_ttc,
        vatRatePct: line.vat_rate_printed_pct,
        airsiRatePct: line.airsi_rate_printed_pct ?? null,
        confidenceBp: line.confidence_bp,
      })),
      totals: {
        totalHt: e.totals.total_ht,
        totalVat: e.totals.total_vat,
        totalTtc: e.totals.total_ttc,
        coherence:
          e.totals.arithmetic_consistent === true
            ? "CONSISTENT"
            : e.totals.arithmetic_consistent === false
              ? "INCONSISTENT"
              : "UNKNOWN",
      },
      eInvoice: {
        kind: e.e_invoice.kind,
        qrPresent: e.e_invoice.qr_code_present,
        evidence: e.e_invoice.evidence,
      },
      attestation: {
        status: e.tg_tax_attestation.status,
        expiryDate: e.tg_tax_attestation.expiry_date ?? null,
      },
      mobileMoney: {
        isMobileMoney: e.mobile_money.is_mobile_money,
        principalAmount: e.mobile_money.principal_amount ?? null,
        operatorFeeAmount: e.mobile_money.operator_fee_amount ?? null,
      },
      quality: {
        overallConfidenceBp: e.quality.overall_confidence_bp,
        flags: e.quality.flags,
      },
      validationFlags: [],
      packProvenance: null,
    },
  }
}

const ImputationDecisionLineSchema = z.object({
  line_ref: z.string(),
  selected_account: z.string().nullable(),
  candidate_rank: z.number().int().min(1).max(5).nullable(),
  confidence_bp: Bp,
  rationale: z.string(),
  product_category_hint: z.string().nullable().optional(),
})

/** ImputationDecision v1 (specs/schemas/imputation.schema.json). */
export const ImputationDecisionSchema = z.object({
  schema_version: z.literal("1"),
  decisions: z.array(ImputationDecisionLineSchema).min(1),
  overall_confidence_bp: Bp,
  tax_risk_flags: z.array(
    z.enum([
      "E_INVOICE_MISSING_OR_UNCERTAIN",
      "SUPPLIER_TAX_ID_MISSING",
      "ATTESTATION_EXPIRED_OR_UNCERTAIN",
      "WITHHOLDING_POSSIBLE",
      "REDUCED_VAT_POSSIBLE",
      "MOBILE_MONEY_FEE_SPLIT_UNCERTAIN",
      "AMOUNTS_INCONSISTENT",
      "NONE",
    ]),
  ),
  needs_human_review: z.boolean(),
  review_reason: z.string().nullable().optional(),
})

export type ImputationDecision = z.infer<typeof ImputationDecisionSchema>

export type ImputationDecisionParse =
  | { ok: true; data: ImputationDecision }
  | { ok: false; errors: string[] }

export function parseImputationDecision(payload: unknown): ImputationDecisionParse {
  if (payload === null || payload === undefined) {
    return { ok: false, errors: ["Aucune décision d'imputation disponible."] }
  }
  const parsed = ImputationDecisionSchema.safeParse(payload)
  if (!parsed.success) {
    return {
      ok: false,
      errors: parsed.error.issues.map(
        (issue) => `${issue.path.join(".") || "imputation"} : ${issue.message}`,
      ),
    }
  }
  return { ok: true, data: parsed.data }
}

export type TopCandidate = {
  /** Rang 1..5 dans le Top-5 (null si le rang n'est pas connu). */
  rank: number | null
  /** Code comptable candidat (null si aucun candidat ne convient). */
  accountCode: string | null
  confidenceBp: number | null
  /** Vrai pour le compte sélectionné par l'imputation. */
  selected: boolean
}

/**
 * Top-5 d'un run d'imputation (ImputationRunView). La décision détaillée
 * (.decision) porte le rang et la confiance par ligne ; sinon on classe
 * la liste brute des candidats (.candidates) et le compte sélectionné
 * (.selected_code) prend le rang de sa position. Un candidat sans rang
 * reste affiché, sans rang inventé.
 */
export function topCandidates(run: {
  candidates: unknown
  selected_code: string | null
  confidence_bp: number | null
  decision: unknown
}): TopCandidate[] {
  const decision = parseImputationDecision(run.decision)
  if (decision.ok) {
    return decision.data.decisions.map((line) => ({
      rank: line.candidate_rank,
      accountCode: line.selected_account,
      confidenceBp: line.confidence_bp,
      selected: true,
    }))
  }
  if (Array.isArray(run.candidates)) {
    const codes = run.candidates
      .map((candidate) =>
        typeof candidate === "string"
          ? candidate
          : typeof candidate === "object" && candidate !== null && "account_code" in candidate
            ? String((candidate as { account_code: unknown }).account_code)
            : null,
      )
      .filter((code): code is string => code !== null)
      .slice(0, 5)
    if (codes.length > 0) {
      return codes.map((code, index) => ({
        rank: index + 1,
        accountCode: code,
        confidenceBp: code === run.selected_code ? run.confidence_bp : null,
        selected: code === run.selected_code,
      }))
    }
  }
  if (run.selected_code !== null) {
    return [
      {
        rank: null,
        accountCode: run.selected_code,
        confidenceBp: run.confidence_bp,
        selected: true,
      },
    ]
  }
  return []
}

const SuggestionCandidateSchema = z.object({
  code: z.string(),
  label: z.string(),
  score_bp: Bp,
})

const ImputationSuggestionSchema = z.object({
  decision_model: z.string().optional(),
  output: ImputationDecisionSchema,
  candidates_by_line: z.array(
    z.object({
      line_ref: z.string(),
      candidates: z.array(SuggestionCandidateSchema).max(5),
    }),
  ),
})

export type ProposalSuggestionCandidate = {
  rank: number
  accountCode: string
  label: string
  scoreBp: number
  selected: boolean
}

export type ProposalSuggestionLine = {
  lineRef: string
  selectedAccount: string | null
  candidateRank: number | null
  confidenceBp: number
  rationale: string
  candidates: ProposalSuggestionCandidate[]
}

export type ProposalSuggestion = {
  model: string | null
  overallConfidenceBp: number
  taxRiskFlags: string[]
  lines: ProposalSuggestionLine[]
}

export type ProposalSuggestionParse =
  | { ok: true; data: ProposalSuggestion }
  | { ok: false; errors: string[] }

/**
 * Suggestion Vertex persistée (#92), exposée dans le détail HITL (#93).
 * Les candidats sont le Top-5 de recherche par ligne ; la décision porte
 * le compte retenu, son rang, sa confiance et sa justification. Un payload
 * absent ou invalide n'est jamais transformé en suggestion inventée.
 */
export function parseImputationSuggestion(
  payload: unknown,
): ProposalSuggestionParse {
  if (payload === null || payload === undefined) {
    return { ok: false, errors: ["Aucune suggestion d'imputation disponible."] }
  }
  const parsed = ImputationSuggestionSchema.safeParse(payload)
  if (!parsed.success) {
    return {
      ok: false,
      errors: parsed.error.issues.map(
        (issue) => `${issue.path.join(".") || "suggestion"} : ${issue.message}`,
      ),
    }
  }
  const candidatesByLine = new Map(
    parsed.data.candidates_by_line.map((line) => [line.line_ref, line.candidates]),
  )
  return {
    ok: true,
    data: {
      model: parsed.data.decision_model ?? null,
      overallConfidenceBp: parsed.data.output.overall_confidence_bp,
      taxRiskFlags: parsed.data.output.tax_risk_flags,
      lines: parsed.data.output.decisions.map((decision) => ({
        lineRef: decision.line_ref,
        selectedAccount: decision.selected_account,
        candidateRank: decision.candidate_rank,
        confidenceBp: decision.confidence_bp,
        rationale: decision.rationale,
        candidates: (candidatesByLine.get(decision.line_ref) ?? []).map(
          (candidate, index) => ({
            rank: index + 1,
            accountCode: candidate.code,
            label: candidate.label,
            scoreBp: candidate.score_bp,
            selected: candidate.code === decision.selected_account,
          }),
        ),
      })),
    },
  }
}
