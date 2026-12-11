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
import { callApi, createApiClient, isApiError } from "../src/api/client.ts"
import { setApiConfig } from "../src/api/config.ts"
import {
  allocateStatementLine,
  loadPostedEntries,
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

const WAVE_LINE_AMOUNT = "-10000"

test("split Wave : frais valides, une ventilation + frais = repartition", () => {
  assert.deepEqual(
    validateAllocations(
      WAVE_LINE_AMOUNT,
      [
        { entryId: "posted-1", amount: "-6000" },
        { entryId: "posted-2", amount: "-3750" },
      ],
      "250",
    ),
    {
      ok: true,
      allocations: [
        { entry_id: "posted-1", amount_xof: "-6000" },
        { entry_id: "posted-2", amount_xof: "-3750" },
      ],
      fee_amount: "250",
    },
  )
  // Une seule ventilation + frais = deux parties, repartition valide.
  assert.equal(
    validateAllocations(WAVE_LINE_AMOUNT, [{ entryId: "posted-1", amount: "-9750" }], "250").ok,
    true,
  )
})

test("split Wave : frais invalides rejetes", () => {
  const two = [
    { entryId: "posted-1", amount: "-6000" },
    { entryId: "posted-2", amount: "-3750" },
  ]
  assert.equal(validateAllocations(WAVE_LINE_AMOUNT, two, "0").ok, false)
  assert.equal(validateAllocations(WAVE_LINE_AMOUNT, two, "-10").ok, false)
  assert.equal(validateAllocations(WAVE_LINE_AMOUNT, two, "10000").ok, false)
  assert.equal(validateAllocations(WAVE_LINE_AMOUNT, two, "abc").ok, false)
  // Une seule ventilation sans frais : pas une repartition.
  assert.equal(
    validateAllocations(WAVE_LINE_AMOUNT, [{ entryId: "posted-1", amount: "-10000" }]).ok,
    false,
  )
  // Ventilations qui somment au montant de la ligne au lieu du principal.
  assert.equal(
    validateAllocations(
      WAVE_LINE_AMOUNT,
      [
        { entryId: "posted-1", amount: "-6000" },
        { entryId: "posted-2", amount: "-4000" },
      ],
      "250",
    ).ok,
    false,
  )
})

test("split Wave : frais saisis, principal + frais = montant importe, ligne intacte", async () => {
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
          { entry_id: "posted-1", amount_xof: "-6000", position: 1 },
          { entry_id: "posted-2", amount_xof: "-3750", position: 2 },
        ],
        fee_line: { id: "fee-1", amount_xof: "-250", is_fee: true },
      })
    }
    if (
      request.method === "GET" &&
      url.pathname === "/tenants/tenant-a/statement-lines/line-1/allocations"
    ) {
      return Response.json({
        line_id: "line-1",
        amount_xof: WAVE_LINE_AMOUNT,
        match_status: "MATCHED",
        allocations: [
          { entry_id: "posted-1", amount_xof: "-6000", position: 1 },
          { entry_id: "posted-2", amount_xof: "-3750", position: 2 },
        ],
      })
    }
    return new Response(JSON.stringify({ error: "not found" }), { status: 404 })
  })

  // Parcours du bouton : frais saisis dans le formulaire « Répartir »,
  // validation cote client puis appel API.
  const validated = validateAllocations(
    WAVE_LINE_AMOUNT,
    [
      { entryId: "posted-1", amount: "-6000" },
      { entryId: "posted-2", amount: "-3750" },
    ],
    "250",
  )
  assert.equal(validated.ok, true)
  if (!validated.ok) return
  assert.equal(validated.fee_amount, "250")
  const allocated = await allocateStatementLine(
    "tenant-a",
    "line-1",
    validated.allocations,
    validated.fee_amount,
    undefined,
    client,
  )
  assert.equal(allocated.match_status, "MATCHED")
  assert.equal(allocated.fee_line?.amount_xof, "-250")
  assert.equal(allocated.fee_line?.is_fee, true)

  // Principal + frais = montant importe.
  const principal = allocated.allocations.reduce(
    (sum, item) => sum + Number(item.amount_xof),
    0,
  )
  assert.equal(principal, -9750)
  assert.equal(principal + Number(allocated.fee_line?.amount_xof), Number(WAVE_LINE_AMOUNT))

  // Relecture : la ligne importee affiche toujours son montant d'origine.
  const reloaded = await loadStatementLineAllocations("tenant-a", "line-1", undefined, client)
  assert.equal(reloaded.amount_xof, WAVE_LINE_AMOUNT)

  // L'ancienne route .../split n'a jamais ete appelee.
  assert.deepEqual(seen, [
    "POST /tenants/tenant-a/statement-lines/line-1/allocations",
    "GET /tenants/tenant-a/statement-lines/line-1/allocations",
  ])
  assert.equal(bodies.length, 1)
  assert.deepEqual(JSON.parse(bodies[0]!), {
    allocations: [
      { entry_id: "posted-1", amount_xof: "-6000" },
      { entry_id: "posted-2", amount_xof: "-3750" },
    ],
    fee_amount: "250",
  })
})

test("split Wave sans suggestion : écritures choisies à la main, frais saisis, principal + frais = montant importé, ligne intacte", async () => {
  setApiConfig("ohada_test", "https://ledger.invalid")
  const seen: string[] = []
  const bodies: string[] = []
  const client = createApiClient(async (request) => {
    const url = new URL(request.url)
    seen.push(`${request.method} ${url.pathname}`)
    if (request.method === "POST") bodies.push(await request.text())
    if (
      request.method === "GET" &&
      url.pathname === "/tenants/tenant-a/match-suggestions"
    ) {
      // La ligne Wave n'a AUCUNE suggestion de rapprochement.
      return Response.json({ suggestions: [] })
    }
    if (
      request.method === "GET" &&
      url.pathname === "/tenants/tenant-a/journal-entries"
    ) {
      assert.equal(url.searchParams.get("status"), "POSTED")
      return Response.json({
        entries: [
          { id: "posted-1", tenant_id: "tenant-a", journal_code: "OD", entry_date: "2026-01-01", description: "posted entry", status: "POSTED", total_xof: "10000", created_at: "now", lines: [] },
          { id: "posted-2", tenant_id: "tenant-a", journal_code: "OD", entry_date: "2026-01-02", description: "posted entry 2", status: "POSTED", total_xof: "5000", created_at: "now", lines: [] },
        ],
      })
    }
    if (
      request.method === "POST" &&
      url.pathname === "/tenants/tenant-a/statement-lines/line-1/allocations"
    ) {
      return Response.json({
        id: "line-1",
        match_status: "MATCHED",
        matched_entry_id: "posted-1",
        allocations: [
          { entry_id: "posted-1", amount_xof: "-9750", position: 1 },
        ],
        fee_line: { id: "fee-1", amount_xof: "-250", is_fee: true },
      })
    }
    if (
      request.method === "GET" &&
      url.pathname === "/tenants/tenant-a/statement-lines/line-1/allocations"
    ) {
      return Response.json({
        line_id: "line-1",
        amount_xof: WAVE_LINE_AMOUNT,
        match_status: "MATCHED",
        allocations: [
          { entry_id: "posted-1", amount_xof: "-9750", position: 1 },
        ],
      })
    }
    return new Response(JSON.stringify({ error: "not found" }), { status: 404 })
  })

  // Aucune suggestion pour la ligne Wave : le formulaire « Répartir » ne
  // doit pas disparaître pour autant.
  const suggestions = await callApi(
    client.GET("/tenants/{tenant_id}/match-suggestions", {
      params: { path: { tenant_id: "tenant-a" }, query: { statement_line_id: "line-1" } },
    }),
  )
  assert.equal(suggestions.suggestions.length, 0)

  // Les écritures POSTED se choisissent à la main dans le formulaire.
  const posted = await loadPostedEntries("tenant-a", undefined, client)
  assert.equal(posted.entries.length, 2)
  assert.deepEqual(
    posted.entries.map((entry) => entry.id),
    ["posted-1", "posted-2"],
  )

  // Une seule écriture choisie + frais = répartition valide.
  const validated = validateAllocations(
    WAVE_LINE_AMOUNT,
    [{ entryId: "posted-1", amount: "-9750" }],
    "250",
  )
  assert.equal(validated.ok, true)
  if (!validated.ok) return
  assert.equal(validated.fee_amount, "250")
  const allocated = await allocateStatementLine(
    "tenant-a",
    "line-1",
    validated.allocations,
    validated.fee_amount,
    undefined,
    client,
  )
  assert.equal(allocated.match_status, "MATCHED")
  assert.equal(allocated.fee_line?.amount_xof, "-250")
  assert.equal(allocated.fee_line?.is_fee, true)

  // Principal + frais = montant importé.
  const principal = allocated.allocations.reduce(
    (sum, item) => sum + Number(item.amount_xof),
    0,
  )
  assert.equal(principal, -9750)
  assert.equal(principal + Number(allocated.fee_line?.amount_xof), Number(WAVE_LINE_AMOUNT))

  // Relecture : la ligne importée affiche toujours son montant d'origine.
  const reloaded = await loadStatementLineAllocations("tenant-a", "line-1", undefined, client)
  assert.equal(reloaded.amount_xof, WAVE_LINE_AMOUNT)

  // L'ancienne route .../split n'a jamais été appelée.
  assert.deepEqual(seen, [
    "GET /tenants/tenant-a/match-suggestions",
    "GET /tenants/tenant-a/journal-entries",
    "POST /tenants/tenant-a/statement-lines/line-1/allocations",
    "GET /tenants/tenant-a/statement-lines/line-1/allocations",
  ])
  assert.equal(bodies.length, 1)
  assert.deepEqual(JSON.parse(bodies[0]!), {
    allocations: [{ entry_id: "posted-1", amount_xof: "-9750" }],
    fee_amount: "250",
  })
})

test("split Wave : frais seuls, sans écriture comptabilisée", () => {
  // Frais seuls : aucune ventilation, seul le montant des frais est saisi.
  assert.deepEqual(validateAllocations(WAVE_LINE_AMOUNT, [], "250"), {
    ok: true,
    allocations: [],
    fee_amount: "250",
  })
  // Sans frais et sans ventilation : toujours refusé.
  assert.equal(validateAllocations(WAVE_LINE_AMOUNT, []).ok, false)
  // Frais seuls invalides : refusés.
  assert.equal(validateAllocations(WAVE_LINE_AMOUNT, [], "0").ok, false)
  assert.equal(validateAllocations(WAVE_LINE_AMOUNT, [], "10000").ok, false)
  assert.equal(validateAllocations(WAVE_LINE_AMOUNT, [], "abc").ok, false)
})

test("split Wave : frais seuls, principal + frais = montant importé, ligne intacte", async () => {
  setApiConfig("ohada_test", "https://ledger.invalid")
  const seen: string[] = []
  const bodies: string[] = []
  const client = createApiClient(async (request) => {
    const url = new URL(request.url)
    seen.push(`${request.method} ${url.pathname}`)
    if (request.method === "POST") bodies.push(await request.text())
    if (
      request.method === "GET" &&
      url.pathname === "/tenants/tenant-a/match-suggestions"
    ) {
      // La ligne Wave n'a AUCUNE suggestion de rapprochement.
      return Response.json({ suggestions: [] })
    }
    if (
      request.method === "GET" &&
      url.pathname === "/tenants/tenant-a/journal-entries"
    ) {
      // AUCUNE écriture comptabilisée : le parcours ne doit dépendre
      // d'aucune écriture POSTED.
      return Response.json({ entries: [] })
    }
    if (
      request.method === "POST" &&
      url.pathname === "/tenants/tenant-a/statement-lines/line-1/allocations"
    ) {
      return Response.json({
        id: "line-1",
        match_status: "UNMATCHED",
        matched_entry_id: null,
        allocations: [],
        fee_line: { id: "fee-1", amount_xof: "-250", is_fee: true },
      })
    }
    if (
      request.method === "GET" &&
      url.pathname === "/tenants/tenant-a/statement-lines/line-1/allocations"
    ) {
      return Response.json({
        line_id: "line-1",
        amount_xof: WAVE_LINE_AMOUNT,
        match_status: "UNMATCHED",
        allocations: [],
      })
    }
    return new Response(JSON.stringify({ error: "not found" }), { status: 404 })
  })

  // Aucune suggestion pour la ligne Wave, aucune écriture POSTED.
  const suggestions = await callApi(
    client.GET("/tenants/{tenant_id}/match-suggestions", {
      params: { path: { tenant_id: "tenant-a" }, query: { statement_line_id: "line-1" } },
    }),
  )
  assert.equal(suggestions.suggestions.length, 0)
  const posted = await loadPostedEntries("tenant-a", undefined, client)
  assert.equal(posted.entries.length, 0)

  // Frais seuls dans le formulaire « Répartir » : aucune écriture choisie.
  const validated = validateAllocations(WAVE_LINE_AMOUNT, [], "250")
  assert.equal(validated.ok, true)
  if (!validated.ok) return
  assert.deepEqual(validated.allocations, [])
  assert.equal(validated.fee_amount, "250")
  const allocated = await allocateStatementLine(
    "tenant-a",
    "line-1",
    validated.allocations,
    validated.fee_amount,
    undefined,
    client,
  )
  // Le principal n'est rapproché d'aucune écriture : la ligne ne passe PAS
  // à MATCHED et matched_entry_id reste null.
  assert.equal(allocated.match_status, "UNMATCHED")
  assert.equal(allocated.matched_entry_id, null)
  assert.equal(allocated.fee_line?.amount_xof, "-250")
  assert.equal(allocated.fee_line?.is_fee, true)

  // Principal + frais = montant importé : -9750 + -250 = -10000.
  const principal = Number(WAVE_LINE_AMOUNT) - Number(allocated.fee_line?.amount_xof)
  assert.equal(principal, -9750)
  assert.equal(principal + Number(allocated.fee_line?.amount_xof), Number(WAVE_LINE_AMOUNT))

  // Relecture : la ligne importée affiche toujours son montant d'origine.
  const reloaded = await loadStatementLineAllocations("tenant-a", "line-1", undefined, client)
  assert.equal(reloaded.amount_xof, WAVE_LINE_AMOUNT)
  assert.equal(reloaded.match_status, "UNMATCHED")

  // L'ancienne route .../split n'a jamais été appelée.
  assert.deepEqual(seen, [
    "GET /tenants/tenant-a/match-suggestions",
    "GET /tenants/tenant-a/journal-entries",
    "POST /tenants/tenant-a/statement-lines/line-1/allocations",
    "GET /tenants/tenant-a/statement-lines/line-1/allocations",
  ])
  assert.equal(bodies.length, 1)
  assert.deepEqual(JSON.parse(bodies[0]!), {
    allocations: [],
    fee_amount: "250",
  })
})

test("split : après frais séparés, le principal visé est le net", () => {
  // Frais déjà séparés (-250) sur une ligne Wave de -10000 : le principal
  // net est -9750. Une seule ventilation suffit, les frais séparés comptant
  // comme la seconde partie.
  assert.deepEqual(
    validateAllocations(
      WAVE_LINE_AMOUNT,
      [{ entryId: "posted-1", amount: "-9750" }],
      "",
      "-250",
    ),
    {
      ok: true,
      allocations: [{ entry_id: "posted-1", amount_xof: "-9750" }],
    },
  )
  // Le montant complet (-10000) ne vise plus le principal net : refusé.
  assert.equal(
    validateAllocations(
      WAVE_LINE_AMOUNT,
      [{ entryId: "posted-1", amount: "-10000" }],
      "",
      "-250",
    ).ok,
    false,
  )
  // De nouveaux frais après des frais séparés : refusés.
  assert.equal(validateAllocations(WAVE_LINE_AMOUNT, [], "100", "-250").ok, false)
  assert.equal(
    validateAllocations(
      WAVE_LINE_AMOUNT,
      [{ entryId: "posted-1", amount: "-9750" }],
      "100",
      "-250",
    ).ok,
    false,
  )
  // Sans frais séparés, le comportement est inchangé : une seule ventilation
  // du montant complet reste refusée.
  assert.equal(
    validateAllocations(WAVE_LINE_AMOUNT, [{ entryId: "posted-1", amount: "-10000" }])
      .ok,
    false,
  )
})

test("split Wave : double soumission des frais seuls → 409, une seule ligne de frais", async () => {
  setApiConfig("ohada_test", "https://ledger.invalid")
  const seen: string[] = []
  const bodies: string[] = []
  let posts = 0
  const client = createApiClient(async (request) => {
    const url = new URL(request.url)
    seen.push(`${request.method} ${url.pathname}`)
    if (request.method === "POST") bodies.push(await request.text())
    if (
      request.method === "POST" &&
      url.pathname === "/tenants/tenant-a/statement-lines/line-1/allocations"
    ) {
      posts += 1
      if (posts === 1) {
        return Response.json({
          id: "line-1",
          match_status: "UNMATCHED",
          matched_entry_id: null,
          allocations: [],
          fees_xof: "-250",
          fee_line: { id: "fee-1", amount_xof: "-250", is_fee: true },
        })
      }
      // Double soumission : le serveur refuse, la ligne de frais existe déjà.
      return new Response(
        JSON.stringify({ error: "fees already separated for this line" }),
        { status: 409 },
      )
    }
    if (
      request.method === "GET" &&
      url.pathname === "/tenants/tenant-a/statement-lines/line-1/allocations"
    ) {
      return Response.json({
        line_id: "line-1",
        amount_xof: WAVE_LINE_AMOUNT,
        match_status: "UNMATCHED",
        allocations: [],
        fees_xof: "-250",
        fee_lines: [{ id: "fee-1", amount_xof: "-250", is_fee: true }],
      })
    }
    return new Response(JSON.stringify({ error: "not found" }), { status: 404 })
  })

  // Première soumission des frais seuls : 200, une ligne de frais.
  const first = await allocateStatementLine(
    "tenant-a",
    "line-1",
    [],
    "250",
    undefined,
    client,
  )
  assert.equal(first.fee_line?.id, "fee-1")
  assert.equal(first.fees_xof, "-250")
  // Seconde soumission identique : 409, pas de seconde ligne de frais.
  await assert.rejects(
    allocateStatementLine("tenant-a", "line-1", [], "250", undefined, client),
    (error: unknown) => isApiError(error) && error.status === 409,
  )
  // Relecture : une seule ligne de frais, montant importé inchangé.
  const reloaded = await loadStatementLineAllocations("tenant-a", "line-1", undefined, client)
  assert.equal(reloaded.fee_lines.length, 1)
  assert.equal(reloaded.fee_lines[0]?.id, "fee-1")
  assert.equal(reloaded.fees_xof, "-250")
  assert.equal(reloaded.amount_xof, WAVE_LINE_AMOUNT)
  // L'ancienne route .../split n'a jamais été appelée.
  assert.ok(!seen.some((entry) => entry.includes("/split")))
  assert.equal(posts, 2)
  assert.equal(bodies.length, 2)
  assert.deepEqual(JSON.parse(bodies[1]!), { allocations: [], fee_amount: "250" })
})

test("split Wave : après frais séparés, la répartition vise le principal net", async () => {
  setApiConfig("ohada_test", "https://ledger.invalid")
  const seen: string[] = []
  const client = createApiClient(async (request) => {
    const url = new URL(request.url)
    seen.push(`${request.method} ${url.pathname}`)
    if (
      request.method === "GET" &&
      url.pathname === "/tenants/tenant-a/statement-lines/line-1/allocations"
    ) {
      // Frais déjà séparés : -250, aucune ventilation pour l'instant.
      return Response.json({
        line_id: "line-1",
        amount_xof: WAVE_LINE_AMOUNT,
        match_status: "UNMATCHED",
        allocations: [],
        fees_xof: "-250",
        fee_lines: [{ id: "fee-1", amount_xof: "-250", is_fee: true }],
      })
    }
    if (
      request.method === "POST" &&
      url.pathname === "/tenants/tenant-a/statement-lines/line-1/allocations"
    ) {
      return Response.json({
        id: "line-1",
        match_status: "MATCHED",
        matched_entry_id: "posted-1",
        allocations: [{ entry_id: "posted-1", amount_xof: "-9750", position: 1 }],
        fees_xof: "-250",
      })
    }
    return new Response(JSON.stringify({ error: "not found" }), { status: 404 })
  })

  // La relecture expose les frais séparés : le formulaire vise le net.
  const reloaded = await loadStatementLineAllocations("tenant-a", "line-1", undefined, client)
  assert.equal(reloaded.fees_xof, "-250")
  const validated = validateAllocations(
    WAVE_LINE_AMOUNT,
    [{ entryId: "posted-1", amount: "-9750" }],
    "",
    reloaded.fees_xof,
  )
  assert.equal(validated.ok, true)
  if (!validated.ok) return
  const allocated = await allocateStatementLine(
    "tenant-a",
    "line-1",
    validated.allocations,
    validated.fee_amount,
    undefined,
    client,
  )
  assert.equal(allocated.match_status, "MATCHED")
  assert.equal(allocated.matched_entry_id, "posted-1")
  assert.equal(allocated.fees_xof, "-250")
  // Principal + frais = montant importé : -9750 + -250 = -10000.
  const principal = Number(allocated.allocations[0]?.amount_xof)
  assert.equal(principal + Number(reloaded.fees_xof), Number(WAVE_LINE_AMOUNT))
  // L'ancienne route .../split n'a jamais été appelée.
  assert.ok(!seen.some((entry) => entry.includes("/split")))
})
