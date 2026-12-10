// Réglages tenant (issue #65) : validation du formulaire des 3 seuils
// (FRONTEND.md 7.1). Entiers uniquement ; 0 désactive le seuil de montant.
// Le PATCH est réservé au scope admin (vérifié côté backend, reflété ici).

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

function parseInteger(raw: string): number | null {
  const trimmed = raw.trim()
  if (!/^[0-9]+$/.test(trimmed)) return null
  const value = Number(trimmed)
  return Number.isSafeInteger(value) ? value : null
}

/** Valide le formulaire et construit le corps du PATCH settings. */
export function validateSettingsForm(
  form: TenantSettingsForm,
): SettingsValidation {
  const errors: Partial<Record<keyof TenantSettingsForm, string>> = {}

  let amount = ""
  try {
    amount = parseXof(form.hitlAmountThresholdXof.trim()).toFixed(0)
    if (parseXof(amount).lt(0)) {
      errors.hitlAmountThresholdXof = "Le seuil doit être positif (0 = désactivé)"
    }
  } catch {
    errors.hitlAmountThresholdXof =
      "Seuil entier XOF attendu (0 = désactivé)"
  }

  const confidence = parseInteger(form.hitlConfidenceThresholdBp)
  if (confidence === null || confidence > 10000) {
    errors.hitlConfidenceThresholdBp =
      "Entier entre 0 et 10000 bp (8500 = 85 %)"
  }

  const windowDays = parseInteger(form.reconciliationDateWindowDays)
  if (windowDays === null || windowDays > 365) {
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
