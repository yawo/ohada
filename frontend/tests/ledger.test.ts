import assert from "node:assert/strict"
import test from "node:test"
import Decimal from "decimal.js"
import { createApiClient } from "../src/api/client.ts"
import { setApiConfig } from "../src/api/config.ts"
import { TaxRuleViewSchema } from "../src/api/schemas.ts"
import {
  computeAmountColumn,
  evaluateCell,
  evaluateFormula,
  isFormula,
  isIntegerXof,
  roundToIntegerXof,
  type FormulaGrid,
} from "../src/components/grid/formulas.ts"
import { loadTaxRules } from "../src/features/ledger/catalogues.ts"
import { listJournalEntries, reverseEntry, submitJournalEntry } from "../src/features/ledger/entries.ts"
import {
  applyEntryFilters,
  canDeleteEntry,
  canEditEntry,
  canReverseEntry,
  toSubmitRequest,
  validateDraft,
  type AccountView,
  type DraftLineInput,
  type JournalEntryView,
  type JournalView,
  type TaxRuleView,
  type ThirdPartyView,
} from "../src/features/ledger/validation.ts"

setApiConfig("ohada_test", "https://ledger.invalid")

const ACCOUNTS: AccountView[] = [
  { code: "601", label: "Achats", class: 6, normal_balance: "DEBIT", is_postable: true },
  { code: "445", label: "TVA", class: 4, normal_balance: "DEBIT", is_postable: true },
  { code: "401", label: "Fournisseurs", class: 4, normal_balance: "CREDIT", is_postable: true },
  { code: "101", label: "Capital", class: 1, normal_balance: "CREDIT", is_postable: false },
]
const JOURNALS: JournalView[] = [
  { code: "HA", label: "Achats", kind: "PURCHASES", is_active: true },
  { code: "OD", label: "Divers", kind: "MISC", is_active: false },
]
const THIRD_PARTIES: ThirdPartyView[] = [
  { id: "tp-1", kind: "SUPPLIER", name: "Fournisseur A", tax_id: "CI-123", is_resident: true },
]
const TAX_RULES: TaxRuleView[] = [
  { id: "CI_VAT_STANDARD", country: "CI", kind: "VAT", rate_bp: 1800, verified: true },
  { id: "CI_VAT_REDUCED_9", country: "CI", kind: "VAT", rate_bp: 900, effective_from: "2026-01-17", verified: false, verification_note: "Liste DGI à vérifier." },
]

function line(patch: Partial<DraftLineInput> = {}): DraftLineInput {
  return {
    account_code: "601",
    side: "DEBIT",
    amountRaw: "54000",
    amount: new Decimal("54000"),
    line_role: "PRINCIPAL",
    third_party_id: null,
    label: null,
    tax_rule_id: null,
    ...patch,
  }
}

function balancedDraft() {
  return {
    journal_code: "HA",
    entry_date: "2026-12-10",
    description: "Facture test",
    lines: [
      line({ account_code: "601", side: "DEBIT", amount: new Decimal("54000"), amountRaw: "54000" }),
      line({ account_code: "401", side: "CREDIT", amount: new Decimal("54000"), amountRaw: "54000" }),
    ],
  }
}

const catalogue = { accounts: ACCOUNTS, journals: JOURNALS, thirdParties: THIRD_PARTIES, taxRules: TAX_RULES }

// --- Formules ---------------------------------------------------------------

test("formules : littéraux, références, SUM, ROUND, IF — Decimal, jamais number", () => {
  const grid: FormulaGrid = {
    getValueAt: (_column, row) => [new Decimal("45000"), new Decimal("100"), new Decimal("50")][row] ?? null,
    rowCount: 3,
    columnCount: 1,
  }
  assert.equal(isFormula("=A1*1.18"), true)
  assert.equal(isFormula("54000"), false)
  assert.equal(evaluateFormula("=A1*1.18", grid).ok, true)
  const taxed = evaluateFormula("=A1*1.18", grid)
  assert.equal(taxed.ok && taxed.value.toString(), "53100")
  assert.equal(evaluateFormula("=SUM(A1:A3)", grid).ok, true)
  const sum = evaluateFormula("=SUM(A1:A3)", grid)
  assert.equal(sum.ok && sum.value.toString(), "45150")
  const rounded = evaluateFormula("=ROUND(A1*0.18)", grid)
  assert.equal(rounded.ok && rounded.value.toString(), "8100")
  const branch = evaluateFormula("=IF(A2>50,10,20)", grid)
  assert.equal(branch.ok && branch.value.toString(), "10")
  assert.equal(evaluateFormula("=A9", grid).ok, false)
  assert.equal(evaluateFormula("=FOO(1)", grid).ok, false)
  assert.equal(evaluateFormula("=A1/0", grid).ok, false)
  assert.equal(evaluateFormula("=A1", grid, { column: 0, row: 0 }).ok, false)
})

test("formules : résultat fractionnaire détecté, jamais arrondi en silence", () => {
  const grid: FormulaGrid = {
    getValueAt: () => new Decimal("100"),
    rowCount: 1,
    columnCount: 1,
  }
  const cell = evaluateCell("=A1*1.005", grid, { column: 0, row: 0 })
  // A1 désigne ici la cellule elle-même : référence circulaire attendue.
  assert.equal(cell.computedValue, null)
  const other = evaluateCell("=A1*1.005", {
    getValueAt: (_column, row) => (row === 0 ? new Decimal("100") : null),
    rowCount: 2,
    columnCount: 1,
  }, { column: 0, row: 1 })
  assert.equal(other.computedValue?.toString(), "100.5")
  assert.equal(other.computedValue !== null && isIntegerXof(other.computedValue), false)
  assert.equal(roundToIntegerXof(new Decimal("100.5")).toString(), "101")
  assert.equal(roundToIntegerXof(new Decimal("100.4")).toString(), "100")
})

test("formules : colonne de montants résolue en plusieurs passes, circulaire signalée", () => {
  const cells = computeAmountColumn(["=A2*2", "100", "=SUM(A1:A2)"])
  assert.equal(cells[0]?.computedValue?.toString(), "200")
  assert.equal(cells[1]?.computedValue?.toString(), "100")
  assert.equal(cells[2]?.computedValue?.toString(), "300")
  const circular = computeAmountColumn(["=A2", "=A1"])
  assert.equal(circular[0]?.computedValue, null)
  assert.equal(circular[0]?.error?.includes("circulaire"), true)
  const literal = computeAmountColumn(["54000", ""])
  assert.equal(literal[0]?.computedValue?.toString(), "54000")
  assert.equal(literal[1]?.computedValue, null)
  assert.equal(computeAmountColumn(["1.5"])[0]?.error?.includes("entier XOF"), true)
})

// --- Validation BalancedEntry ----------------------------------------------

test("validation : brouillon équilibré OK, totaux Decimal exacts (grands montants)", () => {
  const draft = balancedDraft()
  draft.lines[0] = line({
    account_code: "601",
    side: "DEBIT",
    amount: new Decimal("9223372036854775807"),
    amountRaw: "9223372036854775807",
  })
  draft.lines[1] = line({
    account_code: "401",
    side: "CREDIT",
    amount: new Decimal("9223372036854775807"),
    amountRaw: "9223372036854775807",
  })
  const result = validateDraft(draft, catalogue)
  assert.equal(result.ok, true)
  assert.equal(result.debitTotal.toString(), "9223372036854775807")
  assert.equal(result.creditTotal.toString(), "9223372036854775807")
})

test("validation : déséquilibre, 1 ligne, montant nul, compte non comptabilisable ou inconnu", () => {
  const draft = balancedDraft()
  assert.equal(validateDraft(draft, catalogue).ok, true)

  const unbalanced = balancedDraft()
  unbalanced.lines[1] = line({ account_code: "401", side: "CREDIT", amount: new Decimal("1"), amountRaw: "1" })
  const unbalancedResult = validateDraft(unbalanced, catalogue)
  assert.equal(unbalancedResult.ok, false)
  assert.equal(unbalancedResult.errors.some((e) => e.includes("débit") && e.includes("crédit")), true)

  const oneLine = balancedDraft()
  oneLine.lines = [oneLine.lines[0]]
  assert.equal(validateDraft(oneLine, catalogue).errors.some((e) => e.includes("2 lignes")), true)

  const zero = balancedDraft()
  zero.lines[0] = line({ amount: new Decimal("0"), amountRaw: "0" })
  assert.equal(validateDraft(zero, catalogue).errors.some((e) => e.includes("> 0")), true)

  const notPostable = balancedDraft()
  notPostable.lines[0] = line({ account_code: "101" })
  assert.equal(
    validateDraft(notPostable, catalogue).errors.some((e) => e.includes("non comptabilisable")),
    true,
  )

  const unknown = balancedDraft()
  unknown.lines[0] = line({ account_code: "999" })
  assert.equal(validateDraft(unknown, catalogue).errors.some((e) => e.includes("inconnu")), true)

  const badJournal = balancedDraft()
  badJournal.journal_code = "OD"
  assert.equal(validateDraft(badJournal, catalogue).errors.some((e) => e.includes("inactif")), true)

  const badDate = balancedDraft()
  badDate.entry_date = "10/12/2026"
  assert.equal(validateDraft(badDate, catalogue).errors.some((e) => e.includes("YYYY-MM-DD")), true)
})

test("validation : tiers inconnu refusé, règle fiscale hors catalogue refusée", () => {
  const draft = balancedDraft()
  draft.lines[0] = line({
    third_party_id: "tp-zzz",
    tax_rule_id: "CI_VAT_STANDARD",
  })
  draft.lines[1] = line({
    account_code: "401",
    side: "CREDIT",
    tax_rule_id: "CI_NOPE",
  })
  const result = validateDraft(draft, catalogue)
  assert.equal(result.errors.some((e) => e.includes("tiers inconnu")), true)
  assert.equal(
    result.errors.some((e) => e.includes("CI_NOPE") && e.includes("inconnue du catalogue")),
    true,
  )
  // Règle du catalogue (vérifiée ou non) : acceptée côté client, le
  // serveur décide seul du HITL.
  const known = balancedDraft()
  known.lines[0] = line({ tax_rule_id: "CI_VAT_REDUCED_9" })
  assert.equal(validateDraft(known, catalogue).ok, true)
})

test("soumission : montants sérialisés en string XOF, aucun indicateur client non vérifiée", () => {
  const draft = balancedDraft()
  draft.lines[0] = line({ tax_rule_id: "CI_VAT_REDUCED_9" })
  const request = toSubmitRequest(draft)
  assert.equal(request.lines[0]?.amount_xof, "54000")
  assert.equal(typeof request.lines[0]?.amount_xof, "string")
  assert.equal("unverified_tax_rule_ids" in request, false)
  assert.throws(() => toSubmitRequest({ ...draft, lines: [line({ amount: null, amountRaw: "" })] }))
})

// --- Immuabilité ------------------------------------------------------------

test("immuabilité : aucune écriture modifiable ou supprimable, seule POSTED s'extourne", () => {
  for (const status of ["DRAFT", "PENDING_HITL", "POSTED", "REJECTED"] as const) {
    assert.equal(canEditEntry(status), false, status)
    assert.equal(canDeleteEntry(status), false, status)
  }
  assert.equal(canReverseEntry("POSTED"), true)
  assert.equal(canReverseEntry("PENDING_HITL"), false)
  assert.equal(canReverseEntry("DRAFT"), false)
  assert.equal(canReverseEntry("REJECTED"), false)
})

// --- Filtres côté client ----------------------------------------------------

function entryView(patch: Partial<JournalEntryView>): JournalEntryView {
  return {
    id: "e-1",
    tenant_id: "tenant-1",
    journal_code: "HA",
    entry_date: "2026-12-10",
    description: "Test",
    status: "POSTED",
    total_xof: "54000",
    created_at: "2026-12-10T00:00:00Z",
    lines: [],
    ...patch,
  }
}

test("filtres : compte, tiers et montant filtrent la page chargée", () => {
  const entries = [
    entryView({
      id: "e-1",
      total_xof: "54000",
      lines: [
        {
          line_no: 1,
          account_code: "601",
          debit: "54000",
          credit: "0",
          line_role: "PRINCIPAL",
          third_party_id: "tp-1",
          label: null,
          tax_rule_id: null,
        },
      ],
    }),
    entryView({
      id: "e-2",
      total_xof: "1000",
      lines: [
        {
          line_no: 1,
          account_code: "401",
          debit: "0",
          credit: "1000",
          line_role: "PRINCIPAL",
          third_party_id: null,
          label: null,
          tax_rule_id: null,
        },
      ],
    }),
  ]
  assert.deepEqual(applyEntryFilters(entries, { accountCode: "601" }).map((e) => e.id), ["e-1"])
  assert.deepEqual(applyEntryFilters(entries, { thirdPartyId: "tp-1" }).map((e) => e.id), ["e-1"])
  assert.deepEqual(
    applyEntryFilters(entries, { minTotalXof: new Decimal("10000") }).map((e) => e.id),
    ["e-1"],
  )
  assert.deepEqual(
    applyEntryFilters(entries, { maxTotalXof: new Decimal("10000") }).map((e) => e.id),
    ["e-2"],
  )
  assert.deepEqual(applyEntryFilters(entries, {}).map((e) => e.id), ["e-1", "e-2"])
})

// --- Câblage API (fetch mocké) ----------------------------------------------

test("câblage : liste avec filtres serveur, jeton Bearer, tenant échappé", async () => {
  const client = createApiClient(async (request) => {
    assert.equal(request.method, "GET")
    assert.equal(request.headers.get("Authorization"), "Bearer ohada_test")
    assert.equal(
      request.url,
      "https://ledger.invalid/tenants/tenant%2Fid/journal-entries?status=POSTED&journal_code=HA&limit=200&offset=0",
    )
    return Response.json({ entries: [] })
  })
  assert.deepEqual(
    await listJournalEntries("tenant/id", { status: "POSTED", journal_code: "HA", limit: 200, offset: 0 }, undefined, client),
    { entries: [] },
  )
})

test("câblage : soumission en string XOF, extourne en POST /entries/{id}/reverse", async () => {
  const submitClient = createApiClient(async (request) => {
    assert.equal(request.method, "POST")
    assert.equal(request.url, "https://ledger.invalid/tenants/tenant%2Fid/journal-entries")
    const body = (await request.json()) as { lines: { amount_xof: unknown }[] }
    assert.equal(body.lines[0]?.amount_xof, "54000")
    return new Response(
      JSON.stringify({
        id: "e-9",
        status: "PENDING_HITL",
        total_xof: "54000",
        journal_code: "HA",
        entry_date: "2026-12-10",
        hitl_task_id: "t-1",
        reasons: [{ code: "AMOUNT_OVER_THRESHOLD", severity: "BLOCKING", policy_id: null, detail: "Seuil dépassé" }],
      }),
      { status: 201, headers: { "content-type": "application/json" } },
    )
  })
  const response = await submitJournalEntry("tenant/id", toSubmitRequest(balancedDraft()), submitClient)
  assert.equal(response.status, "PENDING_HITL")
  assert.equal(response.reasons[0]?.code, "AMOUNT_OVER_THRESHOLD")

  const reverseClient = createApiClient(async (request) => {
    assert.equal(request.method, "POST")
    assert.equal(request.url, "https://ledger.invalid/entries/entry-1/reverse")
    return Response.json({
      entry_id: "entry-1",
      reversal_entry_id: "entry-2",
      status: "POSTED",
      entry_date: "2026-12-10",
      total_xof: "54000",
    })
  })
  const reversal = await reverseEntry("entry-1", reverseClient)
  assert.equal(reversal.reversal_entry_id, "entry-2")
  assert.equal(reversal.status, "POSTED")
})

// --- Catalogue fiscal (#72) --------------------------------------------------

test("catalogue fiscal : liste par pays, jeton Bearer, tenant échappé", async () => {
  const client = createApiClient(async (request) => {
    assert.equal(request.method, "GET")
    assert.equal(request.headers.get("Authorization"), "Bearer ohada_test")
    assert.equal(
      request.url,
      "https://ledger.invalid/tenants/tenant%2Fid/tax-rules",
    )
    return Response.json({
      country: "CI",
      tax_rules: [
        { id: "CI_VAT_STANDARD", country: "CI", kind: "VAT", rate_bp: 1800, verified: true },
        { id: "CI_VAT_REDUCED_9", country: "CI", kind: "VAT", rate_bp: 900, effective_from: "2026-01-17", verified: false },
      ],
    })
  })
  const response = await loadTaxRules("tenant/id", undefined, client)
  assert.equal(response.country, "CI")
  assert.equal(response.tax_rules.length, 2)
  assert.equal(response.tax_rules.find((rule) => rule.id === "CI_VAT_REDUCED_9")?.verified, false)
  assert.equal(response.tax_rules.find((rule) => rule.id === "CI_VAT_STANDARD")?.verified, true)
})

test("catalogue fiscal : schéma zod — enums exactes, bornes, vérification exposée", () => {
  const parsed = TaxRuleViewSchema.safeParse({
    id: "CI_VAT_REDUCED_9",
    country: "CI",
    kind: "VAT",
    rate_bp: 900,
    effective_from: "2026-01-17",
    verified: false,
    verification_note: "Liste DGI à vérifier.",
  })
  assert.equal(parsed.success, true)
  const badKind = TaxRuleViewSchema.safeParse({
    id: "X",
    country: "CI",
    kind: "TVA",
    verified: true,
  })
  assert.equal(badKind.success, false)
  const badCountry = TaxRuleViewSchema.safeParse({
    id: "X",
    country: "FR",
    kind: "VAT",
    verified: true,
  })
  assert.equal(badCountry.success, false)
  const badRate = TaxRuleViewSchema.safeParse({
    id: "X",
    country: "CI",
    kind: "VAT",
    rate_bp: 10001,
    verified: true,
  })
  assert.equal(badRate.success, false)
  const badDate = TaxRuleViewSchema.safeParse({
    id: "X",
    country: "CI",
    kind: "VAT",
    effective_from: "17/01/2026",
    verified: true,
  })
  assert.equal(badDate.success, false)
})
