import assert from "node:assert/strict"
import test from "node:test"
import {
  frenchDateToIso,
  isoToFrenchDate,
  maskFrenchDateInput,
} from "../src/lib/dateField.ts"

test("jj/mm/aaaa <-> AAAA-MM-JJ sans fuseau (#170)", () => {
  assert.equal(frenchDateToIso("31/12/2026"), "2026-12-31")
  assert.equal(frenchDateToIso("01/02/2026"), "2026-02-01")
  assert.equal(frenchDateToIso("1/2/2026"), "2026-02-01")
  assert.equal(isoToFrenchDate("2026-02-01"), "01/02/2026")
  assert.equal(frenchDateToIso("29/02/2028"), "2028-02-29")
  assert.equal(frenchDateToIso("2026-12-31"), "2026-12-31")
})

test("dates impossibles ou incomplètes refusées (#170)", () => {
  for (const value of [
    "31/02/2026",
    "29/02/2026",
    "31/04/2026",
    "00/01/2026",
    "01/00/2026",
    "01/13/2026",
    "32/01/2026",
    "31/12/26",
    "31/12",
    "31",
    "",
    "abc",
    "2026-02-31",
  ]) {
    assert.equal(frenchDateToIso(value), null, value)
  }
  assert.equal(isoToFrenchDate(""), "")
  assert.equal(isoToFrenchDate("2026-13-01"), "")
})

test("masque de saisie chiffres -> jj/mm/aaaa (#170)", () => {
  assert.equal(maskFrenchDateInput("3"), "3")
  assert.equal(maskFrenchDateInput("311"), "31/1")
  assert.equal(maskFrenchDateInput("31122026"), "31/12/2026")
  assert.equal(maskFrenchDateInput("31/12/2026"), "31/12/2026")
  assert.equal(maskFrenchDateInput("2026-12-31"), "31/12/2026")
  assert.equal(maskFrenchDateInput(""), "")
})
