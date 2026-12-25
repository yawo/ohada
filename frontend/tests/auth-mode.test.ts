// Modes d'authentification #163 côté client : Google = cookie
// même-origine + CSRF, jamais de Bearer ; manuel = Bearer, cookie
// jamais envoyé. Bascule de mode efface le jeton manuel.
import assert from "node:assert/strict"
import test from "node:test"
import { createApiClient, fetchMe } from "../src/api/client.ts"
import {
  getAuthMode,
  getCsrfToken,
  getToken,
  setApiConfig,
  setAuthMode,
} from "../src/api/config.ts"

function capture() {
  const seen: Request[] = []
  const fetchImpl = async (input: Request) => {
    seen.push(input)
    const url = new URL(input.url, "https://preprod.example.test")
    if (url.pathname === "/me") {
      return Response.json({
        actor: "acteur-test",
        tenant_id: "cabinet-fictif",
        tenants: ["cabinet-fictif"],
        scopes: ["read"],
        auth_mode: "google_session",
        email: "personne@example.test",
        csrf_token: "c".repeat(64),
      })
    }
    return Response.json({ ok: true })
  }
  return { seen, fetchImpl }
}

test("mode Google : /me sans jeton JS, écriture avec CSRF, aucun Bearer", async () => {
  setApiConfig("ohada_manuel", "https://api.example.test")
  setAuthMode("google")
  assert.equal(getAuthMode(), "google")
  assert.equal(getToken(), null, "bascule Google efface le jeton manuel")

  const { seen, fetchImpl } = capture()
  const me = await fetchMe(fetchImpl)
  assert.equal(me.tenant_id, "cabinet-fictif")
  assert.equal(getCsrfToken(), "c".repeat(64))
  assert.equal(seen[0]?.headers.get("authorization"), null)
  assert.equal(seen[0]?.credentials, "same-origin")

  const client = createApiClient(fetchImpl)
  await client.POST("/auth/logout", {})
  const write = seen[1]
  assert.equal(write?.headers.get("authorization"), null)
  assert.equal(write?.headers.get("x-ohada-csrf"), "c".repeat(64))
  assert.equal(write?.credentials, "same-origin")
})

test("mode manuel : Bearer envoyé, cookie omis, pas de CSRF", async () => {
  setApiConfig("ohada_manuel", "https://api.example.test")
  assert.equal(getAuthMode(), "manual")
  const { seen, fetchImpl } = capture()
  const client = createApiClient(fetchImpl)
  await client.POST("/auth/logout", {})
  assert.equal(seen[0]?.headers.get("authorization"), "Bearer ohada_manuel")
  assert.equal(seen[0]?.headers.get("x-ohada-csrf"), null)
  assert.equal(seen[0]?.credentials, "omit")
})
