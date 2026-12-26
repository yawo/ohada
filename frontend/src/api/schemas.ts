// Miroirs zod des types du domaine (FRONTEND.md 0.3). Ces schemas sont
// les SEULS types API ecrits a la main : tout le reste vient de
// ./schema.d.ts (genere depuis specs/openapi.json).
//
// Regles : XOF en string entiere -> Decimal echelle 0 (jamais number,
// jamais float) ; ConfidenceBp entier 0..=10000 ; enums exactes
// SCREAMING_SNAKE_CASE de la spec ; dates YYYY-MM-DD.

import { z } from "zod"
import { parseXof } from "../lib/money.ts"

/** Montant XOF : string entiere signee (i64) -> Decimal echelle 0. */
export const XofSchema = z
  .string()
  .regex(/^-?[0-9]+$/, "Le montant XOF doit etre une chaine entiere")
  .refine(
    (value) => {
      try {
        parseXof(value)
        return true
      } catch {
        return false
      }
    },
    { message: "Montant XOF hors limites i64" },
  )
  .transform((value) => parseXof(value))

/** Confiance en points de base : entier 0..=10000 (8500 = 0.85). */
export const ConfidenceBpSchema = z.number().int().min(0).max(10000)

/** Date d'ecriture / de valeur : YYYY-MM-DD, jamais un timestamp. */
export const DateSchema = z
  .string()
  .regex(/^\d{4}-\d{2}-\d{2}$/, "La date doit etre au format YYYY-MM-DD")

/** Statut d'une ecriture (spec : EntryStatus). */
export const EntryStatusSchema = z.enum([
  "DRAFT",
  "PENDING_HITL",
  "POSTED",
  "REJECTED",
])

/** Role d'une ligne d'ecriture (spec : LineRole). */
export const LineRoleSchema = z.enum([
  "PRINCIPAL",
  "VAT_INPUT",
  "VAT_OUTPUT",
  "WITHHOLDING",
  "MOBILE_MONEY_FEE",
  "THIRD_PARTY",
  "OTHER",
])

/** Sens d'une ligne d'ecriture. */
export const SideSchema = z.enum(["DEBIT", "CREDIT"])

/** Code de raison HITL (spec : HitlReasonCode, FRONTEND.md 0.3). */
export const HitlReasonCodeSchema = z.enum([
  "LOW_CONFIDENCE",
  "MISSING_E_INVOICE",
  "SUPPLIER_UNKNOWN_NO_TAX_ID",
  "TAX_ATTESTATION_EXPIRED",
  "AMOUNT_OVER_THRESHOLD",
  "UNVERIFIED_TAX_RULE",
  "ACCOUNT_NOT_IN_CANDIDATES",
  "PROPOSAL_UNBALANCED",
  "MOBILE_MONEY_SPLIT_UNCERTAIN",
  "EXTRACTION_INCONSISTENT",
  "HUMAN_VALIDATION_REQUIRED",
])

/** Severite d'une raison HITL. */
export const SeveritySchema = z.enum(["BLOCKING", "WARNING"])

/** Pays du tenant (spec : CountryCode). */
export const CountryCodeSchema = z.enum(["CI", "TG", "SN"])

/** Scope d'un jeton (spec : MeResponse.scopes, minuscules). */
export const ScopeSchema = z.enum(["read", "hitl", "settings", "admin"])

/** Statut de rapprochement d'une ligne de releve. */
export const MatchStatusSchema = z.enum([
  "UNMATCHED",
  "SUGGESTED",
  "MATCHED",
  "IGNORED",
])

/** Regle deterministe de rapprochement (score en bp, pas une confiance IA). */
export const MatchRuleSchema = z.enum([
  "SAME_REFERENCE",
  "AMOUNT_DATE",
  "MOBILE_MONEY_SPLIT",
])

/** Nature d'un compte financier. */
export const FinancialAccountKindSchema = z.enum(["BANK", "MOBILE_MONEY"])

/** Operateur Mobile Money. */
export const MmOperatorSchema = z.enum([
  "WAVE",
  "ORANGE_MONEY",
  "MTN_MOMO",
  "MIXX_BY_YAS",
  "FLOOZ",
  "MOOV_MONEY",
  "OTHER",
])

/** Nature d'un tiers. */
export const ThirdPartyKindSchema = z.enum(["SUPPLIER", "CUSTOMER", "OTHER"])

/** Nature d'un journal. */
export const JournalKindSchema = z.enum([
  "PURCHASES",
  "SALES",
  "BANK",
  "CASH",
  "MOBILE_MONEY",
  "MISC",
  "OPENING",
])

/** Canal d'entree d'un document source. */
export const DocumentChannelSchema = z.enum([
  "WHATSAPP",
  "EMAIL",
  "UPLOAD",
  "BANK_STATEMENT",
  "MOBILE_MONEY_STATEMENT",
])

/** Ligne de brouillon d'ecriture (FRONTEND.md 0.3 : JournalLine). */
export const JournalLineSchema = z.object({
  account_code: z.string().min(1),
  side: SideSchema,
  amount_xof: XofSchema,
  line_role: LineRoleSchema.default("PRINCIPAL"),
  third_party_id: z.string().nullable().optional(),
  label: z.string().nullable().optional(),
  tax_rule_id: z.string().nullable().optional(),
})

/** Brouillon d'ecriture a soumettre (FRONTEND.md 0.3 : JournalEntryDraft). */
export const JournalEntryDraftSchema = z.object({
  journal_code: z.string().min(1),
  entry_date: DateSchema,
  description: z.string().min(1),
  document_id: z.string().nullable().optional(),
  confidence_bp: ConfidenceBpSchema.nullable().optional(),
  lines: z.array(JournalLineSchema).min(2),
})

/** Nature d'une règle fiscale (spec : TaxRuleView.kind). */
export const TaxRuleKindSchema = z.enum(["VAT", "WITHHOLDING", "E_INVOICE", "AIRSI"])

/** Règle fiscale du catalogue (spec : TaxRuleView, issue #72). */
export const TaxRuleViewSchema = z.object({
  id: z.string().min(1),
  country: CountryCodeSchema,
  kind: TaxRuleKindSchema,
  rate_bp: z.number().int().min(0).max(10000).nullable().optional(),
  amount_xof: XofSchema.nullable().optional(),
  effective_from: DateSchema.nullable().optional(),
  effective_to: DateSchema.nullable().optional(),
  source_url: z.string().nullable().optional(),
  verified: z.boolean(),
  verification_note: z.string().nullable().optional(),
  scope: z.string().nullable().optional(),
})
