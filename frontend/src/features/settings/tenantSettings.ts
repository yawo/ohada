// Réglages tenant (issues #65, #161) : validation du formulaire des
// 3 seuils. Entiers uniquement ; 0 désactive uniquement le seuil de
// montant. Le PATCH est réservé au scope admin (vérifié côté
// backend, reflété ici).
//
// Saisie groupée (#161) : les milliers peuvent être séparés par une
// espace ordinaire, fine (U+2009), insécable (U+00A0) ou fine
// insécable (U+202F), en groupes de 3 stricts (« 1 000 000 »,
// « 8 500 »). « 1 2 », les décimales et les négatifs sont refusés.
// La sérialisation ne contient jamais de séparateur et le montant
// XOF passe par parseXof (chaîne i64, jamais Number).

import { parseXof } from "../../lib/money.ts"
import type { components } from "../../api/schema.d.ts"

export type TenantSettingsForm = {
  hitlAmountThresholdXof: string
  hitlConfidenceThresholdBp: string
  reconciliationDateWindowDays: string
}

export type SettingsPatchBody = components["schemas"]["TenantSettingsPatch"]

export type SettingsValidation =
  | { ok: true; body: SettingsPatchBody }
  | { ok: false; errors: Partial<Record<keyof TenantSettingsForm, string>> }

const GROUP_SEPARATOR = "[ \\u2009\\u00a0\\u202f]"
const GROUPED_INTEGER = new RegExp(
  `^(?:[0-9]+|[0-9]{1,3}(?:${GROUP_SEPARATOR}[0-9]{3})+)$`,
)
const OUTER_SPACES = new RegExp(`^${GROUP_SEPARATOR}+|${GROUP_SEPARATOR}+$`, "g")
const ALL_SEPARATORS = new RegExp(GROUP_SEPARATOR, "g")

/**
 * Normalise une saisie entière groupée en chaîne canonique sans
 * séparateur ni zéro de tête (« 1 000 000 » → « 1000000 »).
 * Null si le format n'est pas un entier groupé strict.
 */
export function normalizeGroupedInteger(raw: string): string | null {
  const trimmed = raw.replace(OUTER_SPACES, "")
  if (!GROUPED_INTEGER.test(trimmed)) return null
  return trimmed.replace(ALL_SEPARATORS, "").replace(/^0+(?=[0-9])/, "")
}

/** Affichage groupé par milliers (« 1000000 » → « 1 000 000 »). */
export function formatGroupedInteger(value: string | number): string {
  const canonical = normalizeGroupedInteger(String(value))
  if (canonical === null) return String(value)
  return canonical.replace(/\B(?=([0-9]{3})+(?![0-9]))/g, " ")
}

function parseBoundedInteger(raw: string, max: number): number | null {
  const canonical = normalizeGroupedInteger(raw)
  if (canonical === null) return null
  const value = Number(canonical)
  return Number.isSafeInteger(value) && value <= max ? value : null
}

/** Valide le formulaire et construit le corps complet du PATCH. */
export function validateSettingsForm(
  form: TenantSettingsForm,
): SettingsValidation {
  const errors: Partial<Record<keyof TenantSettingsForm, string>> = {}

  let amount = ""
  const canonicalAmount = normalizeGroupedInteger(form.hitlAmountThresholdXof)
  if (canonicalAmount === null) {
    errors.hitlAmountThresholdXof =
      "Seuil entier XOF attendu, positif ou nul (0 désactive uniquement ce seuil)"
  } else {
    try {
      // parseXof borne à l'intervalle i64 sans passer par Number.
      amount = parseXof(canonicalAmount).toFixed(0)
    } catch {
      errors.hitlAmountThresholdXof =
        "Seuil XOF hors limites (entier i64 attendu, 0 désactive uniquement ce seuil)"
    }
  }

  const confidence = parseBoundedInteger(form.hitlConfidenceThresholdBp, 10000)
  if (confidence === null) {
    errors.hitlConfidenceThresholdBp =
      "Entier entre 0 et 10 000 bp (8 500 bp = 85 %)"
  }

  const windowDays = parseBoundedInteger(form.reconciliationDateWindowDays, 365)
  if (windowDays === null) {
    errors.reconciliationDateWindowDays = "Entier entre 0 et 365 jours"
  }

  if (Object.keys(errors).length > 0) {
    return { ok: false, errors }
  }
  return {
    ok: true,
    body: {
      hitl_amount_threshold_xof: amount,
      hitl_confidence_threshold_bp: confidence as number,
      reconciliation_date_window_days: windowDays as number,
    },
  }
}
