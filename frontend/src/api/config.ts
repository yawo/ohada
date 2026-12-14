// Configuration API locale (issue #62) : jeton + URL de base de l'api-server.
//
// Pas un ecran de connexion : il n'y a pas de table users (FRONTEND.md
// 0.2 #5). Le jeton est celui du tenant, emis par POST /tenants ou
// POST /auth/rotate (issue #35, prefixe ohada_, HMAC-SHA256) ; il est
// stocke dans le navigateur, jamais dans le depot, jamais dans le code.

const CONFIG_KEY = "ohada.apiConfig"
const TOKEN_KEY = "ohada.apiToken"
const BASE_URL_KEY = "ohada.apiBaseUrl"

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

function rotateSession(): void {
  sessionVersion++
  for (const listener of listeners) listener()
}

if (typeof window !== "undefined") {
  window.addEventListener("storage", (event) => {
    if (event.storageArea === storage() &&
        (event.key === CONFIG_KEY || event.key === TOKEN_KEY || event.key === BASE_URL_KEY || event.key === null)) {
      rotateSession()
    }
  })
}

type StoredConfig = { token: string | null; baseUrl: string | null }

function readConfig(): StoredConfig {
  const stored = storage().getItem(CONFIG_KEY)
  if (stored !== null) {
    try {
      const parsed = JSON.parse(stored) as Partial<StoredConfig> | null
      return {
        token: typeof parsed?.token === "string" ? parsed.token : null,
        baseUrl: typeof parsed?.baseUrl === "string" ? parsed.baseUrl : null,
      }
    } catch {
      return { token: null, baseUrl: null }
    }
  }
  return { token: storage().getItem(TOKEN_KEY), baseUrl: storage().getItem(BASE_URL_KEY) }
}

function updateConfig(next: StoredConfig): void {
  const current = readConfig()
  if (current.token === next.token && current.baseUrl === next.baseUrl) return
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

export function setApiConfig(token: string | null, baseUrl: string): void {
  updateConfig({ token, baseUrl })
}

export function setToken(token: string): void {
  updateConfig({ ...readConfig(), token })
}

export function clearToken(): void {
  updateConfig({ ...readConfig(), token: null })
}

export function hasToken(): boolean {
  return Boolean(getToken())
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
