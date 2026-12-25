import assert from "node:assert/strict"
import test from "node:test"
import { createApiClient } from "../src/api/client.ts"
import { setApiConfig } from "../src/api/config.ts"
import { loadFinancialAccounts } from "../src/features/reconciliation/accounts.ts"
import { scoreToPercent } from "../src/features/reconciliation/rules.ts"
import { validateFeeAmount } from "../src/features/reconciliation/split.ts"
import { validateSettingsForm } from "../src/features/settings/tenantSettings.ts"
import { isTerminalDocumentStatus, MAX_UPLOAD_BYTES, validateUploadFile } from "../src/features/upload/uploadDocument.ts"

test("fenêtre du tenant et seuils entiers, sans perdre la précision XOF", () => {
  const form = { hitlAmountThresholdXof: "9223372036854775807", hitlConfidenceThresholdBp: "0", reconciliationDateWindowDays: "365" }
  assert.deepEqual(validateSettingsForm(form), { ok: true, body: { hitl_amount_threshold_xof: "9223372036854775807", hitl_confidence_threshold_bp: 0, reconciliation_date_window_days: 365 } })
  assert.equal(validateSettingsForm({ ...form, hitlAmountThresholdXof: "0" }).ok, true)
  assert.equal(validateSettingsForm({ ...form, hitlAmountThresholdXof: "1 2" }).ok, false)
  assert.equal(validateSettingsForm({ ...form, reconciliationDateWindowDays: "366" }).ok, false)
  assert.equal(validateSettingsForm({ ...form, hitlConfidenceThresholdBp: "1.5" }).ok, false)
})

test("réglages #161 : bornes, saisie groupée stricte, sérialisation sans séparateur", () => {
  const base = { hitlAmountThresholdXof: "1000000", hitlConfidenceThresholdBp: "8500", reconciliationDateWindowDays: "3" }
  // Bornes incluses : fenêtre 0/365, confiance 0/10000, montant 0 et max i64.
  for (const days of ["0", "365"])
    assert.equal(validateSettingsForm({ ...base, reconciliationDateWindowDays: days }).ok, true)
  for (const bp of ["0", "10000", "10 000"])
    assert.equal(validateSettingsForm({ ...base, hitlConfidenceThresholdBp: bp }).ok, true)
  assert.deepEqual(
    validateSettingsForm({ hitlAmountThresholdXof: "0", hitlConfidenceThresholdBp: "0", reconciliationDateWindowDays: "0" }),
    { ok: true, body: { hitl_amount_threshold_xof: "0", hitl_confidence_threshold_bp: 0, reconciliation_date_window_days: 0 } },
  )
  assert.equal(validateSettingsForm({ ...base, hitlAmountThresholdXof: "9223372036854775808" }).ok, false)
  // Groupes de 3 : espace ordinaire, fine, insécable, fine insécable.
  for (const grouped of ["1 000 000", "1\u2009000\u2009000", "1\u00a0000\u00a0000", "1\u202f000\u202f000"]) {
    const result = validateSettingsForm({ ...base, hitlAmountThresholdXof: grouped, hitlConfidenceThresholdBp: "8 500" })
    assert.deepEqual(result, { ok: true, body: { hitl_amount_threshold_xof: "1000000", hitl_confidence_threshold_bp: 8500, reconciliation_date_window_days: 3 } })
  }
  // Refus : groupe incomplet, décimales, négatif, hors bornes, vide.
  for (const patch of [
    { hitlAmountThresholdXof: "1 2" },
    { hitlAmountThresholdXof: "1 00 000" },
    { hitlAmountThresholdXof: "1000.5" },
    { hitlAmountThresholdXof: "1000,5" },
    { hitlAmountThresholdXof: "-1" },
    { hitlAmountThresholdXof: "" },
    { hitlConfidenceThresholdBp: "10001" },
    { hitlConfidenceThresholdBp: "10 001" },
    { hitlConfidenceThresholdBp: "-1" },
    { hitlConfidenceThresholdBp: "85.5" },
    { reconciliationDateWindowDays: "366" },
    { reconciliationDateWindowDays: "-1" },
    { reconciliationDateWindowDays: "3.5" },
  ]) assert.equal(validateSettingsForm({ ...base, ...patch }).ok, false, JSON.stringify(patch))
})

test("scores de règles et validation des frais sur une ligne signée", () => {
  assert.deepEqual([10000, 9000, 8000, 8999].map(scoreToPercent), ["100 %", "90 %", "80 %", "89,99 %"])
  assert.deepEqual(validateFeeAmount("-9223372036854775808", "9223372036854775807"), { ok: true, feeAmount: "9223372036854775807" })
  for (const invalid of ["-10", "0", "1.5", "2 5", "500", "501"]) assert.equal(validateFeeAmount("-500", invalid).ok, false)
})

test("types et limite de taille de l’upload, états terminaux du triage", () => {
  assert.equal(validateUploadFile({ type: "application/pdf", size: MAX_UPLOAD_BYTES }).ok, true)
  assert.equal(validateUploadFile({ type: "application/pdf", size: MAX_UPLOAD_BYTES + 1 }).ok, false)
  assert.equal(validateUploadFile({ type: "image/png", size: 0 }).ok, false)
  assert.equal(validateUploadFile({ type: "text/plain", size: 10 }).ok, false)
  assert.equal(isTerminalDocumentStatus("RECEIVED", "RECEIVED"), false)
  assert.equal(isTerminalDocumentStatus("RECEIVED", "ERROR"), true)
  assert.equal(isTerminalDocumentStatus("ACCEPTED", "ACCEPTED"), true)
  assert.equal(isTerminalDocumentStatus("IGNORED", "IGNORED"), true)
})

test("le chemin des comptes inclut le tenant échappé malgré l’omission de la spec", async () => {
  setApiConfig("ohada_test", "https://ledger.invalid")
  const client = createApiClient(async (request) => {
    assert.equal(request.url, "https://ledger.invalid/tenants/tenant%2Fid/financial-accounts")
    return Response.json({ financial_accounts: [] })
  })
  assert.deepEqual(await loadFinancialAccounts("tenant/id", undefined, client), { financial_accounts: [] })
})
