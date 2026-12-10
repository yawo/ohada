import { useState } from "react"
import { useQueryClient } from "@tanstack/react-query"
import { Button } from "@/components/ui/button"
import { fetchMe, resetApiClient } from "@/api/client"
import {
  clearToken,
  getBaseUrl,
  getToken,
  setBaseUrl,
  setToken,
} from "@/api/config"
import { useTenant } from "@/api/tenant"

const inputClassName =
  "w-full rounded-md border border-input bg-background px-3 py-2 text-sm outline-none focus-visible:ring-2 focus-visible:ring-ring"

function ConnectionStatus() {
  const tenant = useTenant()

  if (!tenant.isConfigured) {
    return (
      <p className="text-sm text-muted-foreground">
        Aucun jeton configure : les appels API ne sont pas authentifies.
      </p>
    )
  }
  if (tenant.isLoading) {
    return <p className="text-sm text-muted-foreground">Verification…</p>
  }
  if (tenant.error !== null) {
    if (tenant.error.kind === "unauthorized") {
      return (
        <p className="text-sm text-destructive">
          Jeton invalide (401) : verifiez le jeton, puis enregistrez a nouveau.
        </p>
      )
    }
    if (tenant.error.kind === "forbidden") {
      return (
        <p className="text-sm text-destructive">
          Acces refuse (403) : scope insuffisant ou tenant different.
        </p>
      )
    }
    return (
      <p className="text-sm text-destructive">
        API injoignable : {tenant.error.message}
      </p>
    )
  }
  return (
    <p className="text-sm">
      Connecte : {tenant.actor ?? "—"} — tenant{" "}
      <code>{tenant.tenantId ?? "—"}</code> — scopes{" "}
      {tenant.scopes.length > 0 ? tenant.scopes.join(", ") : "—"}
    </p>
  )
}

export default function SettingsPage() {
  const queryClient = useQueryClient()
  const [token, setTokenInput] = useState(() => getToken() ?? "")
  const [baseUrl, setBaseUrlInput] = useState(() => getBaseUrl())
  const [saved, setSaved] = useState(false)

  function save() {
    const trimmed = token.trim()
    if (trimmed === "") {
      clearToken()
    } else {
      setToken(trimmed)
    }
    setBaseUrl(baseUrl.trim() === "" ? "http://127.0.0.1:3000" : baseUrl.trim())
    resetApiClient()
    void queryClient.invalidateQueries({ queryKey: ["api", "me"] })
    setSaved(true)
  }

  async function testConnection() {
    save()
    try {
      await fetchMe()
    } catch {
      // L'etat est affiche par ConnectionStatus (401/403/reseau).
    }
    void queryClient.invalidateQueries({ queryKey: ["api", "me"] })
  }

  return (
    <section className="space-y-6">
      <div className="space-y-2">
        <h1 className="text-2xl font-semibold">Réglages du tenant</h1>
        <p className="text-muted-foreground">
          Seuils HITL et fenêtre de rapprochement (GET/PATCH
          /tenants/{"{id}"}/settings). Prévu dans l'issue #65.
        </p>
      </div>

      <div className="space-y-3 rounded-lg border p-4">
        <h2 className="text-lg font-semibold">Configuration API</h2>
        <p className="text-sm text-muted-foreground">
          Pas un écran de connexion : il n'y a pas de table users. Collez
          ici le jeton du tenant (émis par POST /tenants ou
          POST /auth/rotate, préfixe <code>ohada_</code>) ; il est stocké
          dans ce navigateur uniquement. Le tenant est résolu depuis le
          jeton via GET /me.
        </p>
        <label className="block space-y-1 text-sm">
          <span className="font-medium">Jeton API</span>
          <input
            type="password"
            autoComplete="off"
            className={inputClassName}
            value={token}
            placeholder="ohada_…"
            onChange={(event) => {
              setTokenInput(event.target.value)
              setSaved(false)
            }}
          />
        </label>
        <label className="block space-y-1 text-sm">
          <span className="font-medium">URL de l'API</span>
          <input
            type="url"
            className={inputClassName}
            value={baseUrl}
            placeholder="http://127.0.0.1:3000"
            onChange={(event) => {
              setBaseUrlInput(event.target.value)
              setSaved(false)
            }}
          />
        </label>
        <div className="flex flex-wrap gap-2">
          <Button type="button" onClick={save}>
            Enregistrer
          </Button>
          <Button type="button" variant="outline" onClick={() => void testConnection()}>
            Tester la connexion
          </Button>
          <Button
            type="button"
            variant="ghost"
            onClick={() => {
              clearToken()
              setTokenInput("")
              resetApiClient()
              void queryClient.invalidateQueries({ queryKey: ["api", "me"] })
              setSaved(false)
            }}
          >
            Effacer le jeton
          </Button>
        </div>
        {saved ? (
          <p className="text-sm text-muted-foreground">Configuration enregistrée.</p>
        ) : null}
        <ConnectionStatus />
      </div>
    </section>
  )
}
