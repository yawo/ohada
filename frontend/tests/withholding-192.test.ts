// Retenues TG (#192), logique pure : lecture du snapshot
// tax_context (revue HITL), motif sans retenue, format des taux.
import assert from "node:assert/strict"
import test from "node:test"
import {
  formatRateBp,
  withholdingFromTaxContext,
  withholdingMotiveFromTaxContext,
} from "../src/features/withholding/withholding.ts"

const CONTEXT = {
  country: "TG",
  withholding: {
    nature: "ART99",
    rule_id: "TG_WITHHOLDING_ART99_3",
    rate_bp: 300,
    base_xof: "100000",
    amount_xof: "3000",
    account_code: "447",
    account_label: "Retenues art. 99 LPF, prestataires résidents",
    third_party_id: "tp-fictif",
    supplier_name: "Prestataire Fictif",
    annexe_nominative_required: false,
    deadline: "2026-07-15",
    motive: {
      code: "RESIDENT_VALID_ATTESTATION",
      message: "Attestation valable.",
      rule_id: "TG_WITHHOLDING_ART99_3",
      rate_bp: 300,
      base_xof: 100000,
      attestation_status: "PRESENT_VALID_DATE",
      attestation_expiry: "2026-12-31",
      has_nif: true,
      is_resident: true,
      subject: true,
      confidence_bp: 9500,
    },
  },
  withholding_motive: null,
}

test("snapshot retenue lu tel quel, jamais recalculé", () => {
  const view = withholdingFromTaxContext(CONTEXT)
  assert.equal(view?.account_code, "447")
  assert.equal(view?.amount_xof, "3000")
  assert.equal(view?.deadline, "2026-07-15")
  assert.equal(view?.motive?.code, "RESIDENT_VALID_ATTESTATION")
  assert.equal(withholdingFromTaxContext(null), null)
  assert.equal(withholdingFromTaxContext({ withholding: null }), null)
  assert.equal(withholdingFromTaxContext({}), null)
})

test("motif explicite sans retenue (inconnu/dispense)", () => {
  const motive = withholdingMotiveFromTaxContext({
    withholding: null,
    withholding_motive: {
      code: "SUBJECT_UNKNOWN",
      message: "Assujettissement inconnu.",
      rule_id: null,
      rate_bp: null,
      base_xof: 100000,
      attestation_status: "ABSENT",
      attestation_expiry: null,
      has_nif: false,
      is_resident: null,
      subject: null,
      confidence_bp: null,
    },
  })
  assert.equal(motive?.code, "SUBJECT_UNKNOWN")
  assert.equal(withholdingMotiveFromTaxContext(CONTEXT), null)
})

test("taux bp formatés en français", () => {
  assert.equal(formatRateBp(300), "3 %")
  assert.equal(formatRateBp(500), "5 %")
  assert.equal(formatRateBp(2000), "20 %")
})
