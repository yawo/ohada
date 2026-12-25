// #163 modes exclusifs : navigateur = cookie + CSRF, jamais Bearer ;
// manuel = Bearer + credentials omis, jamais le cookie de session.
import assert from "node:assert/strict"
import test from "node:test"
import { authFetchInit } from "../src/api/client.ts"
import {
  activateBrowserMode,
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
