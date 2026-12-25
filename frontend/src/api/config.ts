// Configuration API locale (issue #62) et mode d'authentification
// (#163). Deux modes mutuellement exclusifs :
// - "google" : session navigateur par cookie HttpOnly même-origine,
//   aucun jeton dans le JS, aucun Bearer envoyé ;
// - "manual" : jeton API du tenant (POST /tenants, POST /auth/rotate)
//   stocké dans ce navigateur, cookie de session jamais envoyé.
// Le mode par défaut suit l'existant : jeton présent = manuel,
// sinon Google. Aucun secret Google ne transite ici.

const CONFIG_KEY = "ohada.apiConfig"
const TOKEN_KEY = "ohada.apiToken"
const BASE_URL_KEY = "ohada.apiBaseUrl"
const AUTH_EVENT_KEY = "ohada.authEvent"

/** URL par defaut : celle publiee par specs/openapi.json (servers). */
export const DEFAULT_API_BASE_URL = "http://127.0.0.1:3000"

/**
 * Base API par defaut : VITE_API_URL si defini ; en dev Vite, l'API
 * locale ; en production, chaine vide = meme origine (le service API
 * sert dist/, aucun CORS). Tests Node sans env : URL par defaut.
 */
function defaultBaseUrl(): string {
  const env = (
    import.meta as unknown as {
      env?: Record<string, string | boolean | undefined>
    }
  ).env
  const fromEnv = env?.VITE_API_URL
  if (typeof fromEnv === "string" && fromEnv !== "") return fromEnv
  if (env?.DEV === true) return DEFAULT_API_BASE_URL
  if (env?.PROD === true) return ""
  return DEFAULT_API_BASE_URL
}

// Stockage : localStorage dans le navigateur, memoire vive sinon (tests
// Node, SSR). Les deux exposent la meme interface minimale.
type StorageLike = {
  getItem(key: string): string | null
  setItem(key: string, value: string): void
  removeItem(key: string): void
}

const memoryStorage = new Map<string, string>()

const memoryLike: StorageLike = {
  getItem: (key) => memoryStorage.get(key) ?? null,
  setItem: (key, value) => {
    memoryStorage.set(key, value)
  },
  removeItem: (key) => {
    memoryStorage.delete(key)
  },
}

function storage(): StorageLike {
  try {
    if (typeof localStorage !== "undefined") return localStorage
  } catch {
    // Acces au stockage refuse (navigation privee, etc.) : repli memoire.
  }
  return memoryLike
}

// Identifiant local de session, jamais le jeton ni l’URL en clé de cache.
let sessionVersion = 0
const listeners = new Set<() => void>()

export function getSessionVersion(): number {
  return sessionVersion
}

export function subscribeToSession(listener: () => void): () => void {
  listeners.add(listener)
  return () => { listeners.delete(listener) }
}

// Jeton CSRF propre à la session Google : mémoire vive uniquement,
// reçu de GET /me, effacé à chaque rotation de session.
let csrfToken: string | null = null

export function getCsrfToken(): string | null {
  return csrfToken
}

export function setCsrfToken(token: string | null): void {
  csrfToken = token
}

function rotateSession(): void {
  csrfToken = null
  sessionVersion++
  for (const listener of listeners) listener()
}

/**
 * Signale aux autres onglets une connexion/déconnexion Google sans
 * partager de secret : seule une empreinte tenant/acteur circule.
 * L'onglet émetteur gère sa propre rotation.
 */
/** Invalide identité et caches locaux (déconnexion, expiration). */
export function invalidateSession(): void {
  rotateSession()
}

export function notifyAuthEvent(fingerprint: string | null): void {
  try {
    if (fingerprint === null) storage().removeItem(AUTH_EVENT_KEY)
    else if (storage().getItem(AUTH_EVENT_KEY) !== fingerprint) {
      storage().setItem(AUTH_EVENT_KEY, fingerprint)
    }
  } catch {
    // Stockage refusé : les autres onglets revérifieront /me seuls.
  }
}

if (typeof window !== "undefined") {
  window.addEventListener("storage", (event) => {
    if (event.storageArea === storage() &&
        (event.key === CONFIG_KEY || event.key === TOKEN_KEY || event.key === BASE_URL_KEY || event.key === AUTH_EVENT_KEY || event.key === null)) {
      rotateSession()
    }
  })
}

export type AuthMode = "google" | "manual"

type StoredConfig = {
  token: string | null
  baseUrl: string | null
  mode: AuthMode
}

function readConfig(): StoredConfig {
  const stored = storage().getItem(CONFIG_KEY)
  if (stored !== null) {
    try {
      const parsed = JSON.parse(stored) as Partial<StoredConfig> | null
      const token = typeof parsed?.token === "string" ? parsed.token : null
      return {
        token,
        baseUrl: typeof parsed?.baseUrl === "string" ? parsed.baseUrl : null,
        mode:
          parsed?.mode === "google" || parsed?.mode === "manual"
            ? parsed.mode
            : token
              ? "manual"
              : "google",
      }
    } catch {
      return { token: null, baseUrl: null, mode: "google" }
    }
  }
  const token = storage().getItem(TOKEN_KEY)
  return {
    token,
    baseUrl: storage().getItem(BASE_URL_KEY),
    mode: token ? "manual" : "google",
  }
}

function updateConfig(next: StoredConfig): void {
  const current = readConfig()
  if (
    current.token === next.token &&
    current.baseUrl === next.baseUrl &&
    current.mode === next.mode
  )
    return
  // Stocker URL et jeton ensemble pour que les autres onglets lisent la même paire.
  const target = storage()
  target.setItem(CONFIG_KEY, JSON.stringify(next))
  target.removeItem(TOKEN_KEY)
  target.removeItem(BASE_URL_KEY)
  rotateSession()
}

export function getToken(): string | null {
  return readConfig().token
}

export function getAuthMode(): AuthMode {
  return readConfig().mode
}

/**
 * Bascule de mode : passer à Google efface le jeton manuel de ce
 * navigateur (jamais de Bearer en mode session) ; passer en manuel
 * ne réactive aucun cookie (les requêtes manuelles l'omettent).
 */
export function setAuthMode(mode: AuthMode): void {
  const current = readConfig()
  updateConfig({
    ...current,
    mode,
    token: mode === "google" ? null : current.token,
  })
}

export function setApiConfig(token: string | null, baseUrl: string): void {
  const current = readConfig()
  updateConfig({
    token,
    baseUrl,
    mode: token ? "manual" : current.mode,
  })
}

export function setToken(token: string): void {
  updateConfig({ ...readConfig(), token, mode: "manual" })
}

export function clearToken(): void {
  updateConfig({ ...readConfig(), token: null })
}

export function hasToken(): boolean {
  return Boolean(getToken())
}

/**
 * Base même-origine du mode Google : l'origine de la page (le cookie
 * de session ne voyage que là). Hors navigateur (tests Node), repli
 * sur l'API locale par défaut.
 */
export function getSameOriginBaseUrl(): string {
  if (typeof window !== "undefined" && window.location?.origin?.startsWith("http")) {
    return window.location.origin
  }
  return DEFAULT_API_BASE_URL
}

export function getBaseUrl(): string {
  return readConfig().baseUrl ?? defaultBaseUrl()
}

export function setBaseUrl(baseUrl: string): void {
  updateConfig({ ...readConfig(), baseUrl })
}

export function resetBaseUrl(): void {
  updateConfig({ ...readConfig(), baseUrl: null })
}
