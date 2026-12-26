// #163 : expiration absolue onglet ouvert, sans requête ni rechargement.
import assert from "node:assert/strict"
import test from "node:test"
import {
  activateBrowserMode,
  getSessionVersion,
  isAuthenticated,
  isSessionExpiredLocally,
  scheduleSessionExpiry,
  setAuthenticated,
} from "../src/api/config.ts"
import { fetchMe } from "../src/api/client.ts"

test("expiration programmée : rotation à session_expires_at", async () => {
  activateBrowserMode()
  setAuthenticated(true)
  const before = getSessionVersion()
  scheduleSessionExpiry(Date.now() / 1000 + 0.3, before)
  assert.equal(getSessionVersion(), before)
  await new Promise((resolve) => setTimeout(resolve, 700))
  assert.equal(getSessionVersion(), before + 1)
  assert.equal(isAuthenticated(), false)
})

test("échéance déjà passée : traitée une fois, /me borné, pas de boucle", async () => {
  activateBrowserMode()
  // /me répond 200 avec une échéance passée côté navigateur
  // (écart d'horloge) : une seule rotation, identité non installée.
  let meCalls = 0
  const pastExpiry = Math.floor(Date.now() / 1000) - 60
  const stubPast = async () => {
    meCalls++
    return new Response(
      JSON.stringify({
        actor: "alice",
        tenant_id: "tenant-test",
        scopes: ["read"],
        csrf_token: "csrf-test",
        session_expires_at: pastExpiry,
      }),
      { status: 200, headers: { "Content-Type": "application/json" } },
    )
  }
  const before = getSessionVersion()
  await assert.rejects(fetchMe(stubPast), /expiré/)
  assert.equal(meCalls, 1)
  assert.equal(getSessionVersion(), before + 1)
  assert.equal(isAuthenticated(), false)
  assert.equal(isSessionExpiredLocally(), true)
  // Remontages/refetch suivants : aucune relecture /me, aucune
  // rotation supplémentaire, même échéance passée reprogrammée.
  await assert.rejects(fetchMe(stubPast), /expiré/)
  scheduleSessionExpiry(pastExpiry, getSessionVersion())
  assert.equal(meCalls, 1)
  assert.equal(getSessionVersion(), before + 1)
  // Reconnexion explicite : verrou levé, /me relu une fois et
  // échéance future acceptée.
  activateBrowserMode()
  assert.equal(isSessionExpiredLocally(), false)
  const stubFuture = async () => {
    meCalls++
    return new Response(
      JSON.stringify({
        actor: "alice",
        tenant_id: "tenant-test",
        scopes: ["read"],
        csrf_token: "csrf-test",
        session_expires_at: Math.floor(Date.now() / 1000) + 3600,
      }),
      { status: 200, headers: { "Content-Type": "application/json" } },
    )
  }
  const me = await fetchMe(stubFuture)
  assert.equal(me.tenant_id, "tenant-test")
  assert.equal(meCalls, 2)
  assert.equal(isAuthenticated(), true)
  activateBrowserMode() // annule le minuteur d'expiration du test
})

test("expiration d'une génération périmée : aucun effet", async () => {
  activateBrowserMode()
  const stale = getSessionVersion()
  activateBrowserMode()
  const current = getSessionVersion()
  scheduleSessionExpiry(Date.now() / 1000 + 0.2, stale)
  await new Promise((resolve) => setTimeout(resolve, 500))
  assert.equal(getSessionVersion(), current)
})
