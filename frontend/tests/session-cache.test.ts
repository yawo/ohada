import assert from "node:assert/strict"
import test from "node:test"
import { QueryClient } from "@tanstack/react-query"
import { ApiError, callApi, createApiClient } from "../src/api/client.ts"
import { clearToken, getSessionVersion, setApiConfig, subscribeToSession } from "../src/api/config.ts"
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
