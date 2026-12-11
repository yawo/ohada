// Tests rework #81 sur PR #83 : le bouton Split de Wave appelait
// l'ancienne route POST .../split (frais Mobile Money), qui modifie le
// montant de la ligne importee. Le parcours appelle maintenant
// POST .../allocations et la ligne importee reste intacte.
// On teste le validateur de repartition et le flux chargeur avec fetch
// moque (meme patron que hitl-audit.test.ts) : l'appel part vers
// .../allocations, jamais vers .../split, et la relecture ensuite
// renvoie le montant importe inchange. Les composants React ne sont
// pas rendus ici (pas de jsdom).

import assert from "node:assert/strict"
import test from "node:test"
import { createApiClient } from "../src/api/client.ts"
import { setApiConfig } from "../src/api/config.ts"
import {
  allocateStatementLine,
  loadStatementLineAllocations,
  validateAllocations,
} from "../src/features/reconciliation/allocations.ts"

const LINE_AMOUNT = "54000"

test("split : repartition valide, somme exacte du montant de la ligne", () => {
  assert.deepEqual(
    validateAllocations(LINE_AMOUNT, [
      { entryId: "posted-1", amount: "30000" },
      { entryId: "posted-2", amount: "24000" },
    ]),
    {
      ok: true,
      allocations: [
        { entry_id: "posted-1", amount_xof: "30000" },
        { entry_id: "posted-2", amount_xof: "24000" },
      ],
    },
  )
  // Ligne negative : les ventilations gardent le sens de la ligne.
  assert.equal(
    validateAllocations("-54000", [
      { entryId: "posted-1", amount: "-30000" },
      { entryId: "posted-2", amount: "-24000" },
    ]).ok,
    true,
  )
  // Les saisies vides sont ignorees : seules les lignes renseignees comptent.
  assert.equal(
    validateAllocations(LINE_AMOUNT, [
      { entryId: "posted-1", amount: "30000" },
      { entryId: "posted-2", amount: "" },
      { entryId: "posted-3", amount: "24000" },
    ]).ok,
    true,
  )
})

test("split : somme, nombre, doublon, sens et format rejetes", () => {
  const two = [
    { entryId: "posted-1", amount: "30000" },
    { entryId: "posted-2", amount: "23000" },
  ]
  assert.equal(validateAllocations(LINE_AMOUNT, two).ok, false)
  assert.equal(
    validateAllocations(LINE_AMOUNT, [{ entryId: "posted-1", amount: "54000" }]).ok,
    false,
  )
  assert.equal(
    validateAllocations(LINE_AMOUNT, [
      { entryId: "posted-1", amount: "30000" },
      { entryId: "posted-1", amount: "24000" },
    ]).ok,
    false,
  )
  assert.equal(
    validateAllocations(LINE_AMOUNT, [
      { entryId: "posted-1", amount: "60000" },
      { entryId: "posted-2", amount: "-6000" },
    ]).ok,
    false,
  )
  assert.equal(
    validateAllocations(LINE_AMOUNT, [
      { entryId: "posted-1", amount: "54000" },
      { entryId: "posted-2", amount: "0" },
    ]).ok,
    false,
  )
  assert.equal(
    validateAllocations(LINE_AMOUNT, [
      { entryId: "posted-1", amount: "30000.5" },
      { entryId: "posted-2", amount: "23999.5" },
    ]).ok,
    false,
  )
  assert.equal(validateAllocations("montant", two).ok, false)
  assert.equal(
    validateAllocations(LINE_AMOUNT, [
      { entryId: "posted-1", amount: "9223372036854775807" },
      { entryId: "posted-2", amount: "1" },
    ]).ok,
    false,
  )
})

test("split : le flux appelle .../allocations, jamais .../split, ligne intacte", async () => {
  setApiConfig("ohada_test", "https://ledger.invalid")
  const seen: string[] = []
  const bodies: string[] = []
  const client = createApiClient(async (request) => {
    const url = new URL(request.url)
    seen.push(`${request.method} ${url.pathname}`)
    if (request.method === "POST") bodies.push(await request.text())
    if (
      request.method === "POST" &&
      url.pathname === "/tenants/tenant-a/statement-lines/line-1/allocations"
    ) {
      return Response.json({
        id: "line-1",
        match_status: "MATCHED",
        matched_entry_id: "posted-1",
        allocations: [
          { entry_id: "posted-1", amount_xof: "30000", position: 1 },
          { entry_id: "posted-2", amount_xof: "24000", position: 2 },
        ],
      })
    }
    if (
      request.method === "GET" &&
      url.pathname === "/tenants/tenant-a/statement-lines/line-1/allocations"
    ) {
      return Response.json({
        line_id: "line-1",
        amount_xof: LINE_AMOUNT,
        match_status: "MATCHED",
        allocations: [
          { entry_id: "posted-1", amount_xof: "30000", position: 1 },
          { entry_id: "posted-2", amount_xof: "24000", position: 2 },
        ],
      })
    }
    return new Response(JSON.stringify({ error: "not found" }), { status: 404 })
  })

  // Parcours du bouton : validation cote client puis appel API.
  const validated = validateAllocations(LINE_AMOUNT, [
    { entryId: "posted-1", amount: "30000" },
    { entryId: "posted-2", amount: "24000" },
  ])
  assert.equal(validated.ok, true)
  if (!validated.ok) return
  const allocated = await allocateStatementLine(
    "tenant-a",
    "line-1",
    validated.allocations,
    undefined,
    client,
  )
  assert.equal(allocated.match_status, "MATCHED")
  assert.equal(allocated.allocations.length, 2)

  // Relecture : la ligne importee affiche toujours son montant d'origine.
  const reloaded = await loadStatementLineAllocations("tenant-a", "line-1", undefined, client)
  assert.equal(reloaded.amount_xof, LINE_AMOUNT)
  assert.equal(
    reloaded.allocations.reduce((sum, item) => sum + Number(item.amount_xof), 0),
    Number(LINE_AMOUNT),
  )

  // L'ancienne route .../split n'a jamais ete appelee.
  assert.deepEqual(seen, [
    "POST /tenants/tenant-a/statement-lines/line-1/allocations",
    "GET /tenants/tenant-a/statement-lines/line-1/allocations",
  ])
  assert.equal(bodies.length, 1)
  assert.deepEqual(JSON.parse(bodies[0]!), {
    allocations: [
      { entry_id: "posted-1", amount_xof: "30000" },
      { entry_id: "posted-2", amount_xof: "24000" },
    ],
  })
})
