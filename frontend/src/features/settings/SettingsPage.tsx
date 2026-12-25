// Écran Réglages (#161) : périmètre tenant/pays en lecture seule,
// paramètres du tenant et connexion API de ce navigateur. La
// configuration locale (jeton + URL) ne se confond pas avec les
// paramètres du tenant : « Enregistrer et vérifier » enregistre la
// configuration dans ce navigateur puis vérifie GET /me, même si les
// valeurs sont inchangées. Après effacement ou changement de
// configuration, l'identité de l'ancienne session n'est jamais
// réaffichée (clé /me versionnée par session, champs resynchronisés).

import { useEffect, useRef, useState, useSyncExternalStore } from "react"
import { useQueryClient } from "@tanstack/react-query"
import { Check, Lock, PlugZap, TriangleAlert } from "lucide-react"
import {
  clearToken,
  getAuthMode,
  getBaseUrl,
  getSessionVersion,
  getToken,
  setApiConfig,
  setAuthMode,
  subscribeToSession,
} from "@/api/config"
import { useTenant } from "@/api/tenant"
import { cn } from "@/lib/utils"
import { TenantCountryCard, TenantSettingsCard } from "./TenantSettingsPanel"

const inputClassName =
  "w-full min-w-0 rounded-lg border border-[#ddd3ca] bg-white px-3.5 py-2.5 text-[15px] outline-none focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#a77823]"

function ConnectionStatus() {
  const tenant = useTenant()

  if (tenant.authMode === "google") {
    if (tenant.isLoading) {
      return (
        <div role="status" aria-live="polite" className="rounded-lg bg-[#faf6f2] px-4 py-3.5 text-sm">
          <p className="font-bold">Vérification de la session…</p>
        </div>
      )
    }
    if (tenant.tenantId !== null) {
      return (
        <div role="status" className="rounded-lg bg-[var(--review-green-bg)] px-4 py-3.5 text-sm">
          <p className="flex items-center gap-2 font-bold text-[var(--review-green-ink)]">
            <Check className="size-4 flex-none" aria-hidden />
            Connecté avec Google
          </p>
          <p className="mt-0.5 text-[13px] text-[var(--review-dim)]">
            Espace : <strong className="text-[var(--review-ink)]">{tenant.tenantId}</strong>
            {tenant.email !== null ? <> · {tenant.email}</> : null}
            {" · Droits : "}
            <strong className="text-[var(--review-ink)]">
              {tenant.scopes.length > 0 ? tenant.scopes.join(", ") : "aucun"}
            </strong>
          </p>
        </div>
      )
    }
    return (
      <div role="alert" className="rounded-lg bg-[var(--review-red-bg)] px-4 py-3.5 text-sm">
        <p className="flex items-center gap-2 font-bold text-[var(--review-red)]">
          <TriangleAlert className="size-4 flex-none" aria-hidden />
          Session Google expirée ou absente
        </p>
        <p className="mt-0.5 text-[13px] text-[var(--review-dim)]">
          Reconnectez-vous depuis l'écran de connexion.
        </p>
      </div>
    )
  }

  if (!tenant.isConfigured) {
    return (
      <div role="status" className="rounded-lg bg-[#faf6f2] px-4 py-3.5 text-sm">
        <p className="font-bold">Aucun jeton enregistré</p>
        <p className="mt-0.5 text-[13px] text-[var(--review-dim)]">
          Enregistrez le jeton du tenant pour vérifier la connexion.
        </p>
      </div>
    )
  }
  if (tenant.isLoading) {
    return (
      <div role="status" aria-live="polite" className="rounded-lg bg-[#faf6f2] px-4 py-3.5 text-sm">
        <p className="font-bold">Vérification de la connexion…</p>
        <p className="mt-0.5 text-[13px] text-[var(--review-dim)]">
          Appel à l'API avec le jeton enregistré dans ce navigateur.
        </p>
      </div>
    )
  }
  if (tenant.error !== null) {
    const title =
      tenant.error.kind === "unauthorized"
        ? "Jeton invalide (401)"
        : tenant.error.kind === "forbidden"
          ? "Accès refusé (403)"
          : "API injoignable"
    const detail =
      tenant.error.kind === "unauthorized"
        ? "Vérifiez le jeton du tenant, puis enregistrez à nouveau."
        : tenant.error.kind === "forbidden"
          ? "Droit insuffisant ou tenant différent pour ce jeton."
          : tenant.error.message
    return (
      <div role="alert" className="rounded-lg bg-[var(--review-red-bg)] px-4 py-3.5 text-sm">
        <p className="flex items-center gap-2 font-bold text-[var(--review-red)]">
          <TriangleAlert className="size-4 flex-none" aria-hidden />
          {title}
        </p>
        <p className="mt-0.5 text-[13px] text-[var(--review-dim)]">{detail}</p>
      </div>
    )
  }
  return (
    <div role="status" className="rounded-lg bg-[var(--review-green-bg)] px-4 py-3.5 text-sm">
      <p className="flex items-center gap-2 font-bold text-[var(--review-green-ink)]">
        <Check className="size-4 flex-none" aria-hidden />
        API connectée
      </p>
      <p className="mt-0.5 text-[13px] text-[var(--review-dim)]">
        Acteur : <strong className="text-[var(--review-ink)]">{tenant.actor ?? "Indisponible"}</strong>
        {" · Droits : "}
        <strong className="text-[var(--review-ink)]">
          {tenant.scopes.length > 0 ? tenant.scopes.join(", ") : "aucun"}
        </strong>
      </p>
    </div>
  )
}

// Confirmation locale « configuration enregistrée », portée par la
// version de session qu'elle a produite : changer jeton/URL remonte
// tout l'écran (SessionRoot) avant même la fin du clic, donc la
// confirmation est publiée dans ce petit store externe et la
// nouvelle instance la reçoit par notification, sans hériter de
// l'ancienne identité (acteur/droits viennent du nouveau /me).
// Toute édition ou effacement la retire.
let savedConfigSessionVersion: number | null = null
const savedConfigListeners = new Set<() => void>()
function setSavedConfigSessionVersion(version: number | null) {
  savedConfigSessionVersion = version
  for (const listener of savedConfigListeners) listener()
}
function subscribeSavedConfig(listener: () => void): () => void {
  savedConfigListeners.add(listener)
  return () => {
    savedConfigListeners.delete(listener)
  }
}

function ConnectionCard() {
  const queryClient = useQueryClient()
  const sessionVersion = useSyncExternalStore(subscribeToSession, getSessionVersion)
  const [token, setTokenInput] = useState(() => getToken() ?? "")
  const [baseUrl, setBaseUrlInput] = useState(() => getBaseUrl())
  const saved = useSyncExternalStore(
    subscribeSavedConfig,
    () => savedConfigSessionVersion === getSessionVersion(),
  )
  // Version produite par notre propre enregistrement/effacement : la
  // resynchronisation des champs ne doit pas effacer son message.
  const ownVersionRef = useRef<number | null>(null)
  const syncedVersionRef = useRef(sessionVersion)

  useEffect(() => {
    // Même version (montage, double effet StrictMode) : rien à
    // resynchroniser, et surtout ne pas effacer la confirmation
    // publiée pour cette session.
    if (syncedVersionRef.current === sessionVersion) return
    syncedVersionRef.current = sessionVersion
    setTokenInput(getToken() ?? "")
    setBaseUrlInput(getBaseUrl())
    if (ownVersionRef.current !== sessionVersion) setSavedConfigSessionVersion(null)
  }, [sessionVersion])

  function saveAndVerify() {
    const before = getSessionVersion()
    setApiConfig(token.trim() || null, baseUrl.trim())
    const after = getSessionVersion()
    ownVersionRef.current = after
    setSavedConfigSessionVersion(after)
    if (after === before) {
      // Valeurs inchangées : revérifier GET /me quand même.
      void queryClient.invalidateQueries({ queryKey: ["api", "me"] })
    }
    // Session changée : la clé /me versionnée relance la vérification.
  }

  function eraseToken() {
    setSavedConfigSessionVersion(null)
    clearToken()
    ownVersionRef.current = getSessionVersion()
    setTokenInput("")
  }

  return (
    <section
      aria-labelledby="api-connection-heading"
      className="min-w-0 overflow-hidden rounded-[13px] border border-[var(--review-rule)] bg-[var(--review-panel)] shadow-[0_1px_2px_rgba(77,53,51,0.04)]"
    >
      <div className="flex flex-wrap items-start gap-3 px-5 pt-5 sm:px-6 sm:pt-6">
        <span className="grid size-10 flex-none place-items-center rounded-[10px] bg-[#e7f0ea] text-[var(--review-pine)]">
          <PlugZap className="size-5" aria-hidden />
        </span>
        <div className="min-w-[180px] flex-1">
          <h2 id="api-connection-heading" className="review-title text-[26px] leading-tight">
            Connexion API
          </h2>
          <p className="mt-0.5 text-[13px] text-[var(--review-dim)]">
            Configuration enregistrée dans ce navigateur
          </p>
        </div>
      </div>
      <div className="space-y-4 px-5 py-5 sm:px-6">
        <ConnectionStatus />
        {getAuthMode() === "google" ? (
          <div className="space-y-3">
            <p className="text-[13px] leading-relaxed text-[var(--review-dim)]">
              Session navigateur par cookie, même origine. Aucun jeton
              n'est stocké dans ce navigateur dans ce mode.
            </p>
            <div className="flex flex-wrap gap-2">
              <a
                href="/connexion"
                className="rounded-lg border border-[#cbbfae] bg-white px-4 py-2.5 text-sm font-bold text-[var(--review-ink)] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#a77823]"
              >
                Écran de connexion
              </a>
              <button
                type="button"
                onClick={() => setAuthMode("manual")}
                className="rounded-lg px-3 py-2.5 text-sm font-semibold text-[var(--review-dim)] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#a77823]"
              >
                Utiliser le jeton API manuel
              </button>
            </div>
          </div>
        ) : (
          <>
        <div className="min-w-0">
          <label htmlFor="api-token" className="text-[13px] font-bold">
            Jeton API du tenant
          </label>
          <input
            id="api-token"
            type="password"
            autoComplete="off"
            aria-describedby="api-token-help"
            className={cn(inputClassName, "mt-1.5")}
            value={token}
            onChange={(event) => {
              setTokenInput(event.target.value)
              setSavedConfigSessionVersion(null)
            }}
          />
          <p id="api-token-help" className="mt-1.5 text-xs text-[var(--review-dim)]">
            Stocké dans ce navigateur uniquement.
          </p>
        </div>
        <div className="min-w-0">
          <label htmlFor="api-base-url" className="text-[13px] font-bold">
            URL de l'API
          </label>
          <input
            id="api-base-url"
            type="url"
            inputMode="url"
            autoComplete="off"
            aria-describedby="api-base-url-help"
            className={cn(inputClassName, "mt-1.5")}
            value={baseUrl}
            placeholder="Même origine (par défaut)"
            onChange={(event) => {
              setBaseUrlInput(event.target.value)
              setSavedConfigSessionVersion(null)
            }}
          />
          <p id="api-base-url-help" className="mt-1.5 text-xs text-[var(--review-dim)]">
            Laissez ce champ vide pour utiliser l'adresse de l'application.
          </p>
        </div>
        <div className="flex flex-wrap items-center gap-x-3 gap-y-2">
          <button
            type="button"
            onClick={saveAndVerify}
            className="rounded-lg border border-[#cbbfae] bg-white px-4 py-2.5 text-sm font-bold text-[var(--review-ink)] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#a77823]"
          >
            Enregistrer et vérifier
          </button>
          <button
            type="button"
            onClick={eraseToken}
            className="rounded-lg px-3 py-2.5 text-sm font-semibold text-[var(--review-red)] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#a77823]"
          >
            Effacer le jeton
          </button>
        </div>
        {saved ? (
          <p role="status" aria-live="polite" className="flex items-center gap-2 text-[13px] font-semibold text-[var(--review-green-ink)]">
            <Check className="size-4 flex-none" aria-hidden />
            Configuration enregistrée dans ce navigateur.
          </p>
        ) : null}
        <button
          type="button"
          onClick={() => setAuthMode("google")}
          className="rounded-lg px-1 py-1 text-sm font-semibold text-[var(--review-dim)] underline underline-offset-2 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#a77823]"
        >
          Passer à la connexion Google (efface le jeton de ce navigateur)
        </button>
          </>
        )}
      </div>
    </section>
  )
}

export default function SettingsPage() {
  return (
    <div className="hitl-review space-y-[18px] !rounded-none !bg-transparent !p-0">
      <section>
        <p className="text-[10.5px] font-extrabold uppercase tracking-[0.14em] text-[var(--review-gold-ink)]">
          Espace comptable
        </p>
        <h1 className="review-title mt-1 text-[44px] leading-[1.03] tracking-tight sm:text-[55px]">
          Réglages
        </h1>
        <p className="mt-2 max-w-2xl text-[15px] text-[var(--review-dim)]">
          Consultez le périmètre du tenant et configurez vos seuils et votre
          connexion API.
        </p>
      </section>

      <TenantCountryCard />

      <div className="grid grid-cols-1 items-start gap-[18px] lg:grid-cols-[minmax(0,1.48fr)_minmax(0,1fr)]">
        <TenantSettingsCard />
        <ConnectionCard />
      </div>

      <p className="flex items-center gap-2 text-[13px] text-[var(--review-dim)]">
        <Lock className="size-3.5 flex-none" aria-hidden />
        Les changements apportés aux réglages du tenant sont journalisés.
      </p>
    </div>
  )
}
