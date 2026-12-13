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
  country_code_detected: z.enum(["CI", "TG", "OTHER", "UNKNOWN"]).optional(),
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

export type ExtractionParse =
  | { ok: true; data: Extraction }
  | { ok: false; errors: string[] }

/** Valide le payload d'extraction brut ; un payload absent ou invalide n'est jamais affiché comme des valeurs sûres. */
export function parseExtraction(payload: unknown): ExtractionParse {
  if (payload === null || payload === undefined) {
    return { ok: false, errors: ["Aucune extraction disponible."] }
  }
  const parsed = ExtractionSchema.safeParse(payload)
  if (!parsed.success) {
    return {
      ok: false,
      errors: parsed.error.issues.map(
        (issue) => `${issue.path.join(".") || "extraction"} : ${issue.message}`,
      ),
    }
  }
  return { ok: true, data: parsed.data }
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
