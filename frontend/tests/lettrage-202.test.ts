// Lettrage #202, logique pure et gardes anti-double-envoi :
// montant partiel borné par les restants serveur, sens
// débit/crédit de la paire, URL CSV serveur, promesses partagées
// (quitter/revenir ne relance pas un lettrage/délettrage).
import assert from "node:assert/strict"
import test from "node:test"
import {
  agedBalanceCsvUrl,
  allocationSourceLabel,
  checkAllocationAmount,
  createAllocation,
  debitCreditPair,
  pickTotal,
  releaseAllocation,
  suggestionRuleLabel,
  todayIso,
  type OpenItem,
} from "../src/features/lettrage/lettrage.ts"

function item(partial: Partial<OpenItem>): OpenItem {
  return {
    line_id: "l1",
    entry_id: "e1",
    entry_date: "2026-12-01",
    due_date: null,
    age_basis_date: "2026-12-01",
    age_days: 27,
    kind: "INVOICE",
    account_code: "411",
    label: "Facture fictive",
    reference: "FACT-202",
    debit_xof: "118000",
    credit_xof: "0",
    amount_xof: "118000",
    allocated_xof: "0",
    remaining_xof: "118000",
    missing_due_date: true,
    ...partial,
  }
}

test("montant partiel : espaces admis, borné par le plus petit restant", () => {
  assert.deepEqual(checkAllocationAmount("40 000", "100000", "60000"), {
    ok: true,
    amountXof: "40000",
  })
  assert.equal(checkAllocationAmount("60000", "100000", "60000").ok, true)
  const over = checkAllocationAmount("60001", "100000", "60000")
  assert.equal(over.ok, false)
  if (!over.ok) assert.match(over.error, /60000 XOF/)
  assert.equal(checkAllocationAmount("0", "100000", "60000").ok, false)
  assert.equal(checkAllocationAmount("-5", "100000", "60000").ok, false)
  assert.equal(checkAllocationAmount("12.5", "100000", "60000").ok, false)
  assert.equal(checkAllocationAmount("", "100000", "60000").ok, false)
  // Grand montant exact, sans flottant.
  assert.deepEqual(
    checkAllocationAmount("9007199254740993", "9007199254740993", "9007199254740993"),
    { ok: true, amountXof: "9007199254740993" },
  )
})

test("sens débit/crédit : client, fournisseur, même sens refusé", () => {
  const customerInvoice = item({ line_id: "inv-c" })
  const customerSettlement = item({
    line_id: "reg-c",
    kind: "SETTLEMENT",
    debit_xof: "0",
    credit_xof: "100000",
  })
  assert.deepEqual(debitCreditPair(customerInvoice, customerSettlement), {
    debitLineId: "inv-c",
    creditLineId: "reg-c",
  })
  const supplierInvoice = item({
    line_id: "inv-f",
    account_code: "401",
    debit_xof: "0",
    credit_xof: "236000",
  })
  const supplierSettlement = item({
    line_id: "reg-f",
    kind: "SETTLEMENT",
    account_code: "401",
    debit_xof: "100000",
    credit_xof: "0",
  })
  assert.deepEqual(debitCreditPair(supplierInvoice, supplierSettlement), {
    debitLineId: "reg-f",
    creditLineId: "inv-f",
  })
  assert.equal(debitCreditPair(customerInvoice, supplierSettlement), null)
})

test("totaux serveur : clé connue seulement, rien d'inventé", () => {
  assert.equal(
    pickTotal({ invoice_remaining_xof: "159000" }, ["invoice_remaining_xof"]),
    "159000",
  )
  assert.equal(pickTotal({ autre: "1" }, ["invoice_remaining_xof"]), null)
  assert.equal(pickTotal(undefined, ["invoice_remaining_xof"]), null)
})

test("libellés français, repli sur la valeur serveur", () => {
  assert.match(suggestionRuleLabel("EXACT_AMOUNT_AND_REFERENCE"), /référence/)
  assert.equal(suggestionRuleLabel("REGLE_X"), "REGLE_X")
  assert.equal(allocationSourceLabel("MANUAL"), "Manuelle")
  assert.equal(todayIso(new Date(2026, 11, 28)), "2026-12-28")
})

test("URL CSV serveur : arrêté et type encodés", () => {
  assert.equal(
    agedBalanceCsvUrl("tenant a", "2026-12-28", "SUPPLIER", "https://api.invalid"),
    "https://api.invalid/tenants/tenant%20a/reports/aged-balance.csv?as_of=2026-12-28&kind=SUPPLIER",
  )
})

test("lettrage en vol : un seul envoi partagé, corps exact", async () => {
  let calls = 0
  let seen: { path: string; init: { body: unknown } } | undefined
  let release: ((value: unknown) => void) | undefined
  const fakeClient = {
    POST: (path: string, init: { body: unknown }) => {
      calls += 1
      seen = { path, init }
      return new Promise((resolve) => {
        release = resolve
      })
    },
  }
  const input = {
    debitLineId: "inv-c",
    creditLineId: "reg-c",
    amountXof: "40000",
    source: "AUTO" as const,
  }
  const first = createAllocation("tenant-b", input, fakeClient as never)
  const second = createAllocation("tenant-b", input, fakeClient as never)
  assert.equal(first, second)
  assert.equal(calls, 1)
  assert.equal(seen?.path, "/tenants/{tenant_id}/lettrage/allocations")
  assert.deepEqual(seen?.init.body, {
    debit_line_id: "inv-c",
    credit_line_id: "reg-c",
    amount_xof: "40000",
    source: "AUTO",
  })
  release?.({
    data: { id: "alloc-202" },
    error: undefined,
    response: new Response(null, { status: 201 }),
  })
  await first
})

test("délettrage en vol : un seul envoi, motif trimé", async () => {
  let calls = 0
  let seenBody: unknown
  let release: ((value: unknown) => void) | undefined
  const fakeClient = {
    DELETE: (_path: string, init: { body: unknown }) => {
      calls += 1
      seenBody = init.body
      return new Promise((resolve) => {
        release = resolve
      })
    },
  }
  const first = releaseAllocation(
    "tenant-b",
    "alloc-202",
    "  mauvaise facture  ",
    fakeClient as never,
  )
  const second = releaseAllocation(
    "tenant-b",
    "alloc-202",
    "autre motif",
    fakeClient as never,
  )
  assert.equal(first, second)
  assert.equal(calls, 1)
  assert.deepEqual(seenBody, { note: "mauvaise facture" })
  release?.({
    data: { id: "alloc-202", released_at: "2026-12-28T10:00:00Z" },
    error: undefined,
    response: new Response(null, { status: 200 }),
  })
  await first
})

test("contrat backend réel : direction, comptes relevé, buckets âgée", async () => {
  const { loadOpenItems, loadStatement, loadSuggestions, loadAgedBalance } =
    await import("../src/features/lettrage/lettrage.ts")
  const payloads: Record<string, unknown> = {
    "/open-items": { items: [{ line_id: "l1", entry_id: "e1", entry_date: "2026-12-01", due_date: null, effective_due_date: "2026-12-01", missing_due_date: true, direction: "PAYMENT", account_code: "401", debit_xof: "1000", credit_xof: "0", amount_xof: "1000", allocated_xof: "0", remaining_xof: "1000" }], totals: { invoice_remaining_xof: "0", payment_remaining_xof: "1000" } },
    "/statement": { from: null, to: null, opening_balance_xof: "0", closing_balance_xof: "1000", accounts: [{ account_code: "401", lines: [{ line_id: "l1", entry_id: "e1", entry_date: "2026-12-01", direction: "PAYMENT", account_code: "401", debit_xof: "1000", credit_xof: "0", amount_xof: "1000", allocated_xof: "0", remaining_xof: "1000", running_balance_xof: "1000" }] }], allocations: [] },
    "/suggestions": { suggestions: [{ debit_line_id: "l1", credit_line_id: "l2", invoice_line_id: "l2", payment_line_id: "l1", third_party_id: "tp", third_party_name: "Tiers fictif", account_code: "401", amount_xof: "1000", rule: "REFERENCE_MATCH", score: 10000, invoice_entry_date: "2026-11-01", invoice_due_date: "2026-12-01", payment_entry_date: "2026-12-02", invoice_remaining_xof: "1000", payment_remaining_xof: "1000", reference: "FACT-202" }] },
    "/aged-balance": { as_of: "2026-12-28", kind: "SUPPLIER", rows: [{ third_party_id: "tp", third_party_name: "Tiers fictif", third_party_kind: "SUPPLIER", account_code: "401", buckets: { not_due_xof: "0", days_1_30_xof: "1000", days_31_60_xof: "0", days_61_90_xof: "0", over_90_xof: "0" }, open_invoice_xof: "1000", missing_due_date_count: 1, missing_due_date_xof: "1000" }], totals: { buckets: { not_due_xof: "0", days_1_30_xof: "1000", days_31_60_xof: "0", days_61_90_xof: "0", over_90_xof: "0" }, open_invoice_xof: "1000", unallocated_payment_xof: "500" }, without_third_party: { rows: [{ third_party_id: null, third_party_name: null, third_party_kind: null, account_code: "401", buckets: { not_due_xof: "0", days_1_30_xof: "0", days_31_60_xof: "0", days_61_90_xof: "0", over_90_xof: "250" }, open_invoice_xof: "250", missing_due_date_count: 1, missing_due_date_xof: "250" }], totals: { buckets: { not_due_xof: "0", days_1_30_xof: "0", days_31_60_xof: "0", days_61_90_xof: "0", over_90_xof: "250" }, open_invoice_xof: "250", unallocated_payment_xof: "0" } } },
  }
  const fake = { GET: async (path: string) => ({ data: payloads[Object.keys(payloads).find((k) => path.endsWith(k)) ?? ""], error: undefined, response: new Response(null, { status: 200 }) }) }
  const open = await loadOpenItems("t", "tp", undefined, fake as never)
  assert.equal(open.items[0].kind, "SETTLEMENT")
  assert.equal(open.totals.settlement_remaining_xof, "1000")
  const statement = await loadStatement("t", "tp", {}, undefined, fake as never)
  assert.equal(statement.lines[0].running_balance_xof, "1000")
  const suggestions = await loadSuggestions("t", "tp", 20, undefined, fake as never)
  assert.equal(suggestions.suggestions[0].settlement_line_id, "l1")
  const aged = await loadAgedBalance("t", "2026-12-28", "SUPPLIER", undefined, fake as never)
  assert.equal(aged.rows[0].days_1_30_xof, "1000")
  assert.equal(aged.unallocated_settlements_xof, "500")
  // Deux totaux distincts, comme le CSV : tiers et sans tiers.
  assert.equal(aged.totals.total_xof, "1000")
  assert.equal(aged.totals.tranches.days_1_30_xof, "1000")
  assert.equal(aged.without_totals.total_xof, "250")
  assert.equal(aged.without_totals.tranches.over_90_xof, "250")
})
