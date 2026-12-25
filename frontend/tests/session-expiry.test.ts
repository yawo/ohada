// #163 : expiration absolue onglet ouvert, sans requête ni rechargement.
import assert from "node:assert/strict"
import test from "node:test"
import {
  activateBrowserMode,
  getSessionVersion,
  isAuthenticated,
  scheduleSessionExpiry,
  setAuthenticated,
} from "../src/api/config.ts"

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

test("expiration d'une génération périmée : aucun effet", async () => {
  activateBrowserMode()
  const stale = getSessionVersion()
  activateBrowserMode()
  const current = getSessionVersion()
  scheduleSessionExpiry(Date.now() / 1000 + 0.2, stale)
  await new Promise((resolve) => setTimeout(resolve, 500))
  assert.equal(getSessionVersion(), current)
})
