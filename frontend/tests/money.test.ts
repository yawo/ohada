import assert from "node:assert/strict"
import test from "node:test"
import Decimal from "decimal.js"
import { formatXof, parseXof, roundXof, serializeXof } from "../src/lib/money.ts"

test("XOF exact : lecture, affichage et sérialisation", () => {
  assert.equal(formatXof("54000"), "54 000 XOF")
  assert.equal(formatXof("-54000"), "-54 000 XOF")
  assert.equal(serializeXof(parseXof("9223372036854775807")), "9223372036854775807")
  assert.equal(serializeXof(parseXof("-9223372036854775808")), "-9223372036854775808")
  assert.equal(serializeXof(parseXof("9007199254740993").plus("1")), "9007199254740994")
})

test("XOF invalide : pas de conversion implicite", () => {
  for (const value of ["1e3", "5.0", "-1.5", "1\n", "NaN", "9223372036854775808"]) {
    assert.throws(() => parseXof(value))
  }
  assert.throws(() => serializeXof(new Decimal("1.5")))
  assert.equal(serializeXof(roundXof(new Decimal("-1.5"))), "-2")
})
