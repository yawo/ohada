// Déclaration TVA #201, logique pure et garde anti-double-envoi :
// navigation de mois (déc./janv., février bissextile via les
// bornes serveur), libellés de contrôles/écrans, taux du pack, et
// dépôt en vol partagé (quitter/revenir ne relance pas un envoi).
import assert from "node:assert/strict"
import test from "node:test"
import {
  currentPeriod,
  driftFieldLabel,
  fileVatDeclaration,
  formatRateBp,
  isFilingPending,
  shiftPeriod,
  vatControlLabel,
  vatControlScreenPath,
} from "../src/features/vat-declaration/vatDeclaration.ts"

test("navigation de mois aux bornes d'année", () => {
  assert.equal(shiftPeriod("2026-12", 1), "2027-01")
  assert.equal(shiftPeriod("2026-01", -1), "2025-12")
  assert.equal(shiftPeriod("2026-02", 1), "2026-03")
  assert.equal(currentPeriod(new Date(2026, 0, 15)), "2026-01")
  assert.equal(currentPeriod(new Date(2026, 11, 31)), "2026-12")
})

test("taux du pack et règle inconnue, jamais un taux libre", () => {
  assert.equal(formatRateBp(1800), "18 %")
  assert.equal(formatRateBp(900), "9 %")
  assert.equal(formatRateBp(null), "règle inconnue")
})

test("contrôles : libellés français et écrans cibles", () => {
  assert.match(vatControlLabel("PRIOR_CREDIT_NOT_BOOKED"), /non comptabilisé/)
  assert.match(vatControlLabel("UNKNOWN_TAX_RULE"), /règle inconnue/)
  assert.match(vatControlLabel("FILING_DRIFT"), /Écart/)
  assert.equal(vatControlScreenPath("hitl"), "/invoices")
  assert.equal(vatControlScreenPath("ledger"), "/ledger")
  assert.equal(vatControlScreenPath("vat"), "/etats/tva")
  assert.equal(driftFieldLabel("net_due_xof"), "TVA nette due")
})

test("dépôt en vol : un seul envoi partagé, libéré après réponse", async () => {
  let calls = 0
  let release: ((value: unknown) => void) | undefined
  const fakeClient = {
    POST: () => {
      calls += 1
      return new Promise((resolve) => {
        release = resolve
      })
    },
  }
  const input = { filedAt: "2026-03-10", reference: "OTR-FICTIF", note: "" }
  const first = fileVatDeclaration(
    "tenant-b",
    "2026-02",
    input,
    fakeClient as never,
  )
  const second = fileVatDeclaration(
    "tenant-b",
    "2026-02",
    input,
    fakeClient as never,
  )
  assert.equal(first, second, "même promesse partagée")
  assert.equal(calls, 1, "un seul appel réseau")
  assert.equal(isFilingPending("tenant-b", "2026-02"), true)
  release?.({
    data: { period: "2026-02" },
    error: undefined,
    response: new Response(null, { status: 200 }),
  })
  await first
  assert.equal(isFilingPending("tenant-b", "2026-02"), false)
})
