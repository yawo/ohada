import assert from "node:assert/strict"
import test from "node:test"
import { QueryClient } from "@tanstack/react-query"
import { ApiError, callApi, createApiClient } from "../src/api/client.ts"
import { clearToken, getSessionVersion, isAuthenticated, setApiConfig, subscribeToSession } from "../src/api/config.ts"
import { meQueryKey } from "../src/api/tenant.ts"

test("le cache ne réutilise pas l’identite quand le jeton ou l’URL change", async () => {
  const cache = new QueryClient()
  try {
    setApiConfig("ohada_first", "https://first.invalid")
    const first = meQueryKey(getSessionVersion())
    let finish: (value: string) => void = () => { throw new Error("Donnée pas encore chargée") }
    const oldQuery = cache.fetchQuery({ queryKey: first, queryFn: () => new Promise<string>((resolve) => { finish = resolve }) })
    let rotations = 0
    const stop = subscribeToSession(() => { rotations++ })
    setApiConfig("ohada_second", "https://second.invalid")
    const second = meQueryKey(getSessionVersion())
    finish("tenant-first")
    await oldQuery
    assert.equal(cache.getQueryData(second), undefined)
    assert.deepEqual(second.slice(0, 2), ["api", "me"])
    setApiConfig("ohada_second", "https://second.invalid")
    assert.equal(rotations, 1)
    setApiConfig("ohada_second", "https://third.invalid")
    assert.notDeepEqual(meQueryKey(getSessionVersion()), second)
    clearToken()
    assert.equal(rotations, 3)
    stop()
  } finally {
    cache.clear()
  }
})

test("un client d’une ancienne session ne peut plus envoyer de requête", async () => {
  setApiConfig("ohada_first", "https://first.invalid")
  let requests = 0
  const oldClient = createApiClient(async () => {
    requests++
    return new Response(null, { status: 401 })
  })
  setApiConfig("ohada_second", "https://second.invalid")
  await assert.rejects(callApi(oldClient.GET("/me", {})), (error) => error instanceof ApiError && error.kind === "unauthorized")
  assert.equal(requests, 0)
})

test("réponse /me retardée après bascule : aucun effet sur la nouvelle session", async () => {
  const { fetchMe } = await import("../src/api/client.ts")
  const { activateBrowserMode, getCsrfToken, setCsrfToken } =
    await import("../src/api/config.ts")
  activateBrowserMode()
  let finish: (response: Response) => void = () => { throw new Error("pas prêt") }
  const pending = fetchMe(() => new Promise<Response>((resolve) => { finish = resolve }))
  await new Promise((resolve) => setTimeout(resolve, 10))
  // Bascule pendant l'appel, puis nouvelle identité locale.
  setApiConfig("ohada_nouveau", "https://nouveau.invalid")
  setCsrfToken("csrf-nouveau")
  const versionAfterSwitch = getSessionVersion()
  finish(new Response(JSON.stringify({
    actor: "alice", tenant_id: "tenant-ancien", tenants: ["tenant-ancien"],
    scopes: ["read"], auth_method: "browser_session",
    csrf_token: "csrf-ancien", session_expires_at: 9999999999,
  }), { status: 200, headers: { "Content-Type": "application/json" } }))
  await assert.rejects(pending, (error) => error instanceof ApiError && error.kind === "unauthorized")
  assert.equal(getSessionVersion(), versionAfterSwitch)
  assert.equal(getCsrfToken(), "csrf-nouveau")
  assert.equal(isAuthenticated(), false)
})

test("401 retardé après déconnexion/reconnexion : ne ferme pas la nouvelle session", async () => {
  const { activateBrowserMode, rotateAuthSession, setAuthenticated } =
    await import("../src/api/config.ts")
  activateBrowserMode()
  setAuthenticated(true)
  let finish: (response: Response) => void = () => { throw new Error("pas prêt") }
  const oldClient = createApiClient(() => new Promise<Response>((resolve) => { finish = resolve }))
  const pending = callApi(oldClient.GET("/me", {}))
  await new Promise((resolve) => setTimeout(resolve, 10))
  rotateAuthSession() // déconnexion
  activateBrowserMode() // reconnexion : nouvelle génération
  setAuthenticated(true)
  const versionAfterRelogin = getSessionVersion()
  finish(new Response(JSON.stringify({ error: "expired" }), {
    status: 401, headers: { "Content-Type": "application/json" },
  }))
  await assert.rejects(pending, (error) => error instanceof ApiError && error.kind === "unauthorized")
  assert.equal(getSessionVersion(), versionAfterRelogin)
})

