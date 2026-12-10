// Configuration API locale (issue #62) : jeton + URL de base de l'api-server.
//
// Pas un ecran de connexion : il n'y a pas de table users (FRONTEND.md
// 0.2 #5). Le jeton est celui du tenant, emis par POST /tenants ou
// POST /auth/rotate (issue #35, prefixe ohada_, HMAC-SHA256) ; il est
// stocke dans le navigateur, jamais dans le depot, jamais dans le code.

const TOKEN_KEY = "ohada.apiToken"
const BASE_URL_KEY = "ohada.apiBaseUrl"

/** URL par defaut : celle publiee par specs/openapi.json (servers). */
export const DEFAULT_API_BASE_URL = "http://127.0.0.1:3000"

/** Jeton d'environnement (Vite) eventuel, sinon l'URL par defaut. */
function defaultBaseUrl(): string {
  const env = (
    import.meta as unknown as { env?: Record<string, string | undefined> }
  ).env
  const fromEnv = env?.VITE_API_URL
  return fromEnv !== undefined && fromEnv !== "" ? fromEnv : DEFAULT_API_BASE_URL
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

export function getToken(): string | null {
  return storage().getItem(TOKEN_KEY)
}

export function setToken(token: string): void {
  storage().setItem(TOKEN_KEY, token)
}

export function clearToken(): void {
  storage().removeItem(TOKEN_KEY)
}

export function hasToken(): boolean {
  const token = getToken()
  return token !== null && token !== ""
}

export function getBaseUrl(): string {
  return storage().getItem(BASE_URL_KEY) ?? defaultBaseUrl()
}

export function setBaseUrl(url: string): void {
  storage().setItem(BASE_URL_KEY, url)
}

/** Remet l'URL de base sur sa valeur par defaut. */
export function resetBaseUrl(): void {
  storage().removeItem(BASE_URL_KEY)
}
