// #163 modes exclusifs : navigateur = cookie + CSRF, jamais Bearer ;
// manuel = Bearer + credentials omis, jamais le cookie de session.
import assert from "node:assert/strict"
import test from "node:test"
import { authFetchInit } from "../src/api/client.ts"
import {
  activateBrowserMode,
  activateBrowserModeIfUnchanged,
  hasManualConfig,
  snapshotStoredConfig,
  getAuthMode,
  getBaseUrl,
  getToken,
  setApiConfig,
  setCsrfToken,
} from "../src/api/config.ts"

test("mode navigateur : aucun Bearer, cookie inclus, CSRF sur écriture", () => {
  setApiConfig("ohada_manuel", "https://api.example.test")
  activateBrowserMode()
  assert.equal(getAuthMode(), "browser")
  assert.equal(getToken(), null)
  assert.equal(getBaseUrl(), "http://127.0.0.1:3000") // hors navigateur (Node) : défaut local
  setCsrfToken("csrf-test")
  const init = authFetchInit()
  assert.equal(init.credentials, "include")
  assert.deepEqual(init.headers, {})
  assert.deepEqual(authFetchInit("POST").headers, { "X-OHADA-CSRF": "csrf-test" })
})

test("mode manuel : Bearer, credentials omis, aucun CSRF", () => {
  setApiConfig("ohada_manuel", "https://api.example.test")
  assert.equal(getAuthMode(), "manual")
  setCsrfToken("csrf-reste")
  const init = authFetchInit("POST")
  assert.equal(init.credentials, "omit")
  assert.deepEqual(init.headers, { Authorization: "Bearer ohada_manuel" })
})

test("démo après Google : URL vide navigateur n'est pas une config manuelle", () => {
  setApiConfig("ohada_manuel", "https://api.example.test")
  assert.equal(hasManualConfig(), true)
  activateBrowserMode()
  // baseUrl "" interne au mode navigateur : démo accessible
  // après déconnexion, sans fenêtre privée.
  assert.equal(hasManualConfig(), false)
  setApiConfig(null, "")
  assert.equal(hasManualConfig(), false)
  setApiConfig(null, "https://api.example.test")
  assert.equal(hasManualConfig(), true)
})

test("garde multi-onglets : config enregistrée pendant l'échange conservée", () => {
  activateBrowserMode()
  const snapshot = snapshotStoredConfig()
  // Autre onglet : jeton + URL manuels pendant l'échange async.
  setApiConfig("ohada_autre_onglet", "https://api.example.test")
  assert.equal(activateBrowserModeIfUnchanged(snapshot), false)
  assert.equal(getAuthMode(), "manual")
  assert.equal(getToken(), "ohada_autre_onglet")
  assert.equal(hasManualConfig(), true)
  // Instantané à jour mais config manuelle présente : refus aussi.
  assert.equal(activateBrowserModeIfUnchanged(snapshotStoredConfig()), false)
  assert.equal(getToken(), "ohada_autre_onglet")
  // Sans changement ni config manuelle : bascule normale.
  activateBrowserMode()
  assert.equal(activateBrowserModeIfUnchanged(snapshotStoredConfig()), true)
  assert.equal(getAuthMode(), "browser")
})
