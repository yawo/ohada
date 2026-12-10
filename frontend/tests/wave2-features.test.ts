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
