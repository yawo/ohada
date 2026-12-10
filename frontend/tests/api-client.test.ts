import assert from "node:assert/strict"
import test from "node:test"
import Decimal from "decimal.js"
import {
  ApiError,
  callApi,
  createApiClient,
  fetchMe,
  toApiError,
} from "../src/api/client.ts"
import { setBaseUrl, setToken } from "../src/api/config.ts"
import {
  ConfidenceBpSchema,
  EntryStatusSchema,
  JournalEntryDraftSchema,
  LineRoleSchema,
  XofSchema,
} from "../src/api/schemas.ts"

test("zod XOF : string entiere -> Decimal echelle 0", () => {
  assert.equal(XofSchema.parse("54000").toString(), "54000")
  assert.ok(XofSchema.parse("-54000").equals(new Decimal("-54000")))
  assert.equal(
    XofSchema.parse("9223372036854775807").toString(),
    "9223372036854775807",
  )
  for (const invalid of [
    "1e3",
    "5.0",
    "-1.5",
    "1\n",
    "NaN",
    "9223372036854775808",
    "",
  ]) {
    assert.throws(() => XofSchema.parse(invalid), undefined, invalid)
  }
})

test("zod ConfidenceBp : entier 0..=10000", () => {
  assert.equal(ConfidenceBpSchema.parse(0), 0)
  assert.equal(ConfidenceBpSchema.parse(8500), 8500)
  assert.equal(ConfidenceBpSchema.parse(10000), 10000)
  for (const invalid of [-1, 10001, 8500.5, "8500"]) {
    assert.throws(() => ConfidenceBpSchema.parse(invalid))
  }
})

test("zod enums : exactes, SCREAMING_SNAKE_CASE", () => {
  assert.equal(EntryStatusSchema.parse("POSTED"), "POSTED")
  assert.equal(EntryStatusSchema.parse("PENDING_HITL"), "PENDING_HITL")
  assert.throws(() => EntryStatusSchema.parse("posted"))
  assert.throws(() => EntryStatusSchema.parse("PosteD"))
  assert.equal(LineRoleSchema.parse("MOBILE_MONEY_FEE"), "MOBILE_MONEY_FEE")
  assert.throws(() => LineRoleSchema.parse("FEE"))
})

test("zod brouillon : 2 lignes minimum, montants XOF string", () => {
  const draft = {
    journal_code: "HA",
    entry_date: "2026-12-10",
    description: "Achat test",
    lines: [
      { account_code: "601", side: "DEBIT", amount_xof: "54000" },
      { account_code: "401", side: "CREDIT", amount_xof: "54000" },
    ],
  }
  const parsed = JournalEntryDraftSchema.parse(draft)
  assert.equal(parsed.lines[0]?.amount_xof.toString(), "54000")
  assert.equal(parsed.lines[0]?.line_role, "PRINCIPAL")
  assert.throws(() =>
    JournalEntryDraftSchema.parse({ ...draft, lines: draft.lines.slice(0, 1) }),
  )
  assert.throws(() =>
    JournalEntryDraftSchema.parse({
      ...draft,
      entry_date: "10/12/2026",
    }),
  )
})

test("client : jeton injecte en Authorization Bearer, base URL respectee", async () => {
  setToken("ohada_test-token")
  setBaseUrl("http://test.local")
  let seen: { url: string; authorization: string | null } | undefined
  const stub = async (input: Request) => {
    seen = {
      url: input.url,
      authorization: input.headers.get("Authorization"),
    }
    return new Response(
      JSON.stringify({
        actor: "tenant:test",
        tenant_id: "tenant-test",
        tenants: ["tenant-test"],
        scopes: ["read"],
      }),
      { status: 200, headers: { "Content-Type": "application/json" } },
    )
  }
  const me = await fetchMe(stub)
  assert.equal(me.tenant_id, "tenant-test")
  assert.equal(seen?.url, "http://test.local/me")
  assert.equal(seen?.authorization, "Bearer ohada_test-token")
})

test("client : 401 et 403 remontent en ApiError typée", async () => {
  setToken("ohada_bad-token")
  setBaseUrl("http://test.local")
  const unauthorized = async () =>
    new Response(JSON.stringify({ error: "bad token" }), {
      status: 401,
      headers: { "Content-Type": "application/json" },
    })
  await assert.rejects(fetchMe(unauthorized), (error: unknown) => {
    assert.ok(error instanceof ApiError)
    assert.equal(error.kind, "unauthorized")
    assert.equal(error.status, 401)
    return true
  })
  const forbidden = async () =>
    new Response(JSON.stringify({ error: "nope" }), {
      status: 403,
      headers: { "Content-Type": "application/json" },
    })
  await assert.rejects(fetchMe(forbidden), (error: unknown) => {
    assert.ok(error instanceof ApiError)
    assert.equal(error.kind, "forbidden")
    assert.equal(error.status, 403)
    return true
  })
})

test("client : toApiError mappe les statuts", () => {
  assert.equal(toApiError(401, { error: "x" }).kind, "unauthorized")
  assert.equal(toApiError(403, { error: "x" }).kind, "forbidden")
  assert.equal(toApiError(400, { error: "bad" }).kind, "http")
  assert.equal(toApiError(400, { error: "bad" }).message, "bad")
  assert.equal(toApiError(500, undefined).kind, "http")
})

test("client : erreur reseau -> ApiError network", async () => {
  const failing = async (): Promise<Response> => {
    throw new Error("connexion refusee")
  }
  const client = createApiClient(failing)
  await assert.rejects(callApi(client.GET("/me", {})), (error: unknown) => {
    assert.ok(error instanceof ApiError)
    assert.equal(error.kind, "network")
    return true
  })
})
