// Wave #174 (chargeurs/store) : bornes de plage 7 jours, libellés
// des 8 motifs candidats, messages français des codes serveur,
// mutation unique par compte (pas de second POST en vol, erreur
// sans réessai automatique, résultat attaché au compte).
import assert from "node:assert/strict"
import test from "node:test"
import { createApiClient } from "../src/api/client.ts"
import { setApiConfig } from "../src/api/config.ts"
import {
  addDaysIso,
  resetWaveSyncStoreForTests,
  runWaveSync,
  todayLocalIso,
  waveCandidateReasonLabel,
  waveErrorMessage,
  waveRangeError,
  WAVE_CANDIDATE_REASONS,
} from "../src/features/reconciliation/waveSync.ts"

test("plage Wave : 7 jours inclus maximum, début <= fin, dates réelles", () => {
  assert.equal(waveRangeError("2026-01-15", "2026-01-15"), null)
  assert.equal(waveRangeError("2026-01-09", "2026-01-15"), null, "7 jours inclus")
  assert.match(waveRangeError("2026-01-08", "2026-01-15") ?? "", /7 jours maximum/)
  assert.match(waveRangeError("2026-01-16", "2026-01-15") ?? "", /après la date de fin/)
  assert.match(waveRangeError("", "2026-01-15") ?? "", /Choisissez/)
  assert.equal(addDaysIso("2026-01-31", 1), "2026-02-01")
  assert.equal(addDaysIso("2026-03-01", -6), "2026-02-23")
  assert.match(todayLocalIso(new Date(2026, 0, 5)), /^2026-01-05$/)
})

test("motifs candidats : les 8 codes ont un libellé français", () => {
  const codes = [
    "INDISTINGUISHABLE_REVERSAL",
    "EVENT_CONFLICT",
    "AMBIGUOUS_FILE_REF",
    "AMOUNT_MISMATCH_REF",
    "FEE_NOT_IN_FILE",
    "FEE_MISMATCH",
    "FEE_WITHOUT_PRINCIPAL",
    "UNPROVEN_FILE_CANDIDATE",
  ] as const
  assert.deepEqual(Object.keys(WAVE_CANDIDATE_REASONS).sort(), [...codes].sort())
  for (const code of codes) {
    const label = waveCandidateReasonLabel(code)
    assert.ok(label.length > 10 && !label.includes(code), `${code} : ${label}`)
  }
})

test("codes serveur : messages français, jamais le code brut seul", () => {
  for (const code of [
    "WAVE_SYNC_DISABLED",
    "WAVE_SYNC_NOT_CONFIGURED",
    "SYNC_IN_PROGRESS",
    "COUNTRY_NOT_SUPPORTED",
    "ACCOUNT_NOT_WAVE",
    "ACCOUNT_INACTIVE",
    "ACCOUNT_NOT_FOUND",
    "TENANT_NOT_FOUND",
    "RANGE_TOO_LARGE",
    "INVALID_DATE_RANGE",
    "INVALID_DATE",
  ]) {
    const message = waveErrorMessage(code)
    assert.notEqual(message, code, code)
    assert.ok(message.length > 15, `${code} : ${message}`)
  }
  assert.match(waveErrorMessage("SYNC_IN_PROGRESS"), /déjà en cours/)
  assert.match(waveErrorMessage("WAVE_SYNC_NOT_CONFIGURED"), /aucune clé ne se saisit/)
})

test("mutation Wave : un seul POST en vol par compte, erreur sans retry", async () => {
  resetWaveSyncStoreForTests()
  setApiConfig("ohada_test", "https://wave.invalid")
  let posts = 0
  let release: (() => void) | undefined
  const gate = new Promise<void>((resolve) => {
    release = resolve
  })
  const client = createApiClient(async (request) => {
    const url = new URL(request.url)
    assert.equal(
      url.pathname,
      "/tenants/t/financial-accounts/fa-wave/wave-sync",
    )
    posts += 1
    await gate
    return Response.json({ error: "SYNC_IN_PROGRESS" }, { status: 409 })
  })
  const settled: string[] = []
  const first = runWaveSync({
    tenantId: "t",
    accountId: "fa-wave",
    fromDate: "2026-01-15",
    toDate: "2026-01-15",
    client,
    onSettled: (outcome) => settled.push(outcome.errorMessage ?? "ok"),
  })
  // Second lancement pendant le vol : refusé localement, aucun POST.
  const second = await runWaveSync({
    tenantId: "t",
    accountId: "fa-wave",
    fromDate: "2026-01-15",
    toDate: "2026-01-15",
    client,
  })
  assert.equal(second, false)
  release?.()
  assert.equal(await first, true)
  assert.equal(posts, 1, "un seul POST, aucun réessai automatique après 409")
  assert.equal(settled.length, 1)
  assert.match(settled[0] ?? "", /déjà en cours/)
  resetWaveSyncStoreForTests()
})

test("mutation Wave : succès résumé transmis tel quel", async () => {
  resetWaveSyncStoreForTests()
  setApiConfig("ohada_test", "https://wave.invalid")
  const bodies: string[] = []
  const client = createApiClient(async (request) => {
    bodies.push(await request.text())
    return Response.json({
      days: [
        {
          date: "2026-01-15",
          status: "TO_VERIFY",
          imported: 2,
          already_present: 1,
          to_verify: 1,
          error: null,
          resume_cursor: null,
        },
      ],
      imported: 2,
      already_present: 1,
      to_verify: 1,
    })
  })
  let summary: unknown = null
  const started = await runWaveSync({
    tenantId: "t",
    accountId: "fa-wave",
    fromDate: "2026-01-09",
    toDate: "2026-01-15",
    client,
    onSettled: (outcome) => {
      summary = outcome.summary
    },
  })
  assert.equal(started, true)
  assert.deepEqual(JSON.parse(bodies[0] ?? "{}"), {
    from_date: "2026-01-09",
    to_date: "2026-01-15",
  })
  assert.equal((summary as { to_verify: number }).to_verify, 1)
  resetWaveSyncStoreForTests()
})
