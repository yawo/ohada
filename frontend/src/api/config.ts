// Configuration d'authentification locale (#62, #163).
//
// Deux modes mutuellement exclusifs :
// - `browser` : connexion Google OIDC serveur, session cookie
//   HttpOnly même origine. Aucun jeton Google ni secret dans le JS
//   ou localStorage ; le jeton CSRF de session vit en mémoire vive
//   seulement, reçu de GET /me.
// - `manual` : jeton API du tenant (scripts/dépannage), stocké dans
//   ce navigateur, envoyé en Bearer avec credentials omis pour ne
//   jamais envoyer le cookie de session.
// Le mode stocké n'est pas un secret ; il synchronise les onglets.

const CONFIG_KEY = "ohada.apiConfig"
const TOKEN_KEY = "ohada.apiToken"
const BASE_URL_KEY = "ohada.apiBaseUrl"
const AUTH_EPOCH_KEY = "ohada.authEpoch"

export type AuthMode = "browser" | "manual"

/** URL par defaut : celle publiee par specs/openapi.json (servers). */
export const DEFAULT_API_BASE_URL = "http://127.0.0.1:3000"

/**
 * Base API par defaut : VITE_API_URL si defini ; en dev Vite, l'API
 * locale ; en production, chaine vide = meme origine (le service API
 * sert dist/, aucun CORS). Tests Node sans env : URL par defaut.
 * En mode navigateur, seule la même origine est utilisée.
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
// Toute rotation remonte l'application (SessionRoot) avec un nouveau
// QueryClient : aucune identité, cache ou aperçu de l'ancienne
// session ne survit.
let sessionVersion = 0
const listeners = new Set<() => void>()
let csrfToken: string | null = null
let authenticated = false
let expiryTimer: ReturnType<typeof setTimeout> | undefined
// Verrou d'expiration locale (#165 tour 2) : une échéance déjà
// passée côté navigateur est traitée une seule fois. Sans lui,
// chaque remontage relisait /me, recevait 200 avec la même
// échéance passée (horloge navigateur en avance sur le serveur,
// qui juge encore la session valide) et relançait une rotation :
// boucle de lectures /me et écran de connexion instable. Le
// verrou supprime toute relecture /me jusqu'à une action
// explicite (reconnexion Google, jeton manuel, autre onglet).
let sessionExpiredLocally = false

/** Vrai si l'expiration a déjà été traitée localement (verrou). */
export function isSessionExpiredLocally(): boolean {
  return sessionExpiredLocally
}

export function getSessionVersion(): number {
  return sessionVersion
}

export function subscribeToSession(listener: () => void): () => void {
  listeners.add(listener)
  return () => { listeners.delete(listener) }
}

function rotateSession(): void {
  csrfToken = null
  authenticated = false
  if (expiryTimer !== undefined) clearTimeout(expiryTimer)
  expiryTimer = undefined
  sessionVersion++
  for (const listener of listeners) listener()
}

/** Vrai si `version` est toujours la génération de session courante. */
export function isCurrentSession(version: number): boolean {
  return version === sessionVersion
}

/**
 * Expiration absolue (session_expires_at de /me, epoch secondes) :
 * à l'échéance, rotation même onglet ouvert sans requête ni
 * rechargement — identité, caches et aperçus de l'ancien espace
 * sont vidés par le remontage SessionRoot. Bornée à la génération
 * qui l'a programmée : une réponse périmée ne programme rien.
 */
export function scheduleSessionExpiry(
  expiresAtEpochSeconds: number | null | undefined,
  version: number,
): void {
  if (!isCurrentSession(version)) return
  if (expiryTimer !== undefined) clearTimeout(expiryTimer)
  expiryTimer = undefined
  if (expiresAtEpochSeconds === null || expiresAtEpochSeconds === undefined) return
  const delayMs = expiresAtEpochSeconds * 1000 - Date.now()
  if (delayMs <= 0) {
    // Échéance déjà passée à la lecture de /me : écart d'horloge
    // navigateur/serveur possible (le serveur vient de répondre
    // 200). On tranche localement, une fois : session expirée,
    // écran de connexion stable, aucune relecture en boucle.
    expireSessionLocally()
    return
  }
  // setTimeout déborde au-delà de ~24,8 jours ; le TTL serveur est
  // borné à 24 h, mais on reprogramme par tranches par prudence.
  const chunk = Math.min(delayMs, 2_147_483_647)
  expiryTimer = setTimeout(() => {
    if (!isCurrentSession(version)) return
    if (chunk < delayMs) scheduleSessionExpiry(expiresAtEpochSeconds, version)
    else expireSessionLocally()
  }, chunk)
}

/**
 * Expiration traitée localement, une seule fois : pose le verrou
 * avant la rotation pour que le remontage ne relise pas /me.
 * Un second appel (même échéance passée relue, minuteur tardif)
 * ne relance ni rotation ni lecture.
 */
export function expireSessionLocally(): void {
  if (sessionExpiredLocally) return
  sessionExpiredLocally = true
  rotateAuthSession("expiree")
}

/**
 * Rotation explicite (login, logout, expiration, changement de
 * mode) + ping inter-onglets sans secret : les autres onglets
 * rotatent et revalident /me, sans partager ni jeton ni cookie.
 * Toute rotation autre qu'une expiration lève le verrou
 * d'expiration locale : c'est une action explicite de reconnexion
 * ou de déconnexion, /me peut être relu une fois.
 */
export function rotateAuthSession(notice?: string): void {
  sessionExpiredLocally = notice === "expiree"
  try {
    storage().setItem(AUTH_EPOCH_KEY, `${Date.now()}-${Math.random()}`)
    if (notice && typeof sessionStorage !== "undefined") {
      sessionStorage.setItem("ohada.authNotice", notice)
    }
  } catch {
    // Stockage refusé : la rotation locale reste effective.
  }
  rotateSession()
}

/** Notice d'authentification à afficher une fois (expiration). */
export function takeAuthNotice(): string | null {
  try {
    if (typeof sessionStorage === "undefined") return null
    const notice = sessionStorage.getItem("ohada.authNotice")
    sessionStorage.removeItem("ohada.authNotice")
    return notice
  } catch {
    return null
  }
}

if (typeof window !== "undefined") {
  window.addEventListener("storage", (event) => {
    if (event.storageArea === storage() &&
        (event.key === CONFIG_KEY || event.key === TOKEN_KEY ||
         event.key === BASE_URL_KEY || event.key === AUTH_EPOCH_KEY ||
         event.key === null)) {
      // Autre onglet : reconnexion, déconnexion ou expiration là-bas.
      // Lever le verrou et revalider /me une fois ; si l'échéance
      // relue est encore passée, le verrou se repose sans boucle.
      sessionExpiredLocally = false
      rotateSession()
    }
  })
}

type StoredConfig = {
  token: string | null
  baseUrl: string | null
  mode: AuthMode | null
}

function readConfig(): StoredConfig {
  const stored = storage().getItem(CONFIG_KEY)
  if (stored !== null) {
    try {
      const parsed = JSON.parse(stored) as Partial<StoredConfig> | null
      return {
        token: typeof parsed?.token === "string" ? parsed.token : null,
        baseUrl: typeof parsed?.baseUrl === "string" ? parsed.baseUrl : null,
        mode: parsed?.mode === "browser" || parsed?.mode === "manual"
          ? parsed.mode
          : null,
      }
    } catch {
      return { token: null, baseUrl: null, mode: null }
    }
  }
  return {
    token: storage().getItem(TOKEN_KEY),
    baseUrl: storage().getItem(BASE_URL_KEY),
    mode: null,
  }
}

function updateConfig(next: StoredConfig): void {
  const current = readConfig()
  if (current.token === next.token && current.baseUrl === next.baseUrl &&
      current.mode === next.mode) return
  // Stocker mode, URL et jeton ensemble pour que les autres onglets
  // lisent le même triplet.
  const target = storage()
  target.setItem(CONFIG_KEY, JSON.stringify(next))
  target.removeItem(TOKEN_KEY)
  target.removeItem(BASE_URL_KEY)
  // Changement explicite de configuration (jeton manuel, mode) :
  // lever le verrou d'expiration locale avant le remontage.
  sessionExpiredLocally = false
  rotateSession()
}

/**
 * Mode effectif : explicite si stocké, sinon manuel si un jeton
 * historique existe, sinon navigateur (connexion Google).
 */
export function getAuthMode(): AuthMode {
  const config = readConfig()
  if (config.mode !== null) return config.mode
  return config.token ? "manual" : "browser"
}

export function getToken(): string | null {
  return getAuthMode() === "manual" ? readConfig().token : null
}

/** Enregistre la configuration manuelle (jeton + URL) : mode manuel. */
export function setApiConfig(token: string | null, baseUrl: string): void {
  updateConfig({ token, baseUrl, mode: "manual" })
}

export function setToken(token: string): void {
  updateConfig({ ...readConfig(), token, mode: "manual" })
}

export function clearToken(): void {
  updateConfig({ ...readConfig(), token: null, mode: "manual" })
}

export function hasToken(): boolean {
  return Boolean(getToken())
}

/**
 * Bascule en mode navigateur : efface le jeton manuel de ce
 * navigateur, même origine imposée, caches invalidés.
 */
export function activateBrowserMode(): void {
  const current = readConfig()
  if (getAuthMode() === "browser" && current.token === null) {
    rotateAuthSession()
    return
  }
  updateConfig({ token: null, baseUrl: "", mode: "browser" })
  try {
    storage().setItem(AUTH_EPOCH_KEY, `${Date.now()}-${Math.random()}`)
  } catch {
    // Voir rotateAuthSession.
  }
}

export function getBaseUrl(): string {
  if (getAuthMode() === "browser") {
    // Même origine explicite : le cookie de session ne part que là.
    return typeof window !== "undefined" ? window.location.origin : DEFAULT_API_BASE_URL
  }
  return readConfig().baseUrl ?? defaultBaseUrl()
}

export function setBaseUrl(baseUrl: string): void {
  updateConfig({ ...readConfig(), baseUrl, mode: "manual" })
}

export function resetBaseUrl(): void {
  updateConfig({ ...readConfig(), baseUrl: null, mode: "manual" })
}

/** Jeton CSRF de session, mémoire vive uniquement. */
export function getCsrfToken(): string | null {
  return csrfToken
}

export function setCsrfToken(token: string | null, version?: number): void {
  if (version !== undefined && !isCurrentSession(version)) return
  csrfToken = token
}

/** Vrai après un /me réussi dans cette session locale. */
export function isAuthenticated(): boolean {
  return authenticated
}

export function setAuthenticated(value: boolean, version?: number): void {
  if (version !== undefined && !isCurrentSession(version)) return
  authenticated = value
}
