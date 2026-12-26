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
const LOGIN_PENDING_KEY = "ohada.authLoginPending"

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
// explicite (reconnexion Google, jeton manuel, action explicite
// dans un autre onglet — pas sa notice d'expiration, tour 3).
let sessionExpiredLocally = false
// Dernier changement d'authentification appliqué localement
// (epoch ms, même horloge pour tous les onglets) : une notice
// inter-onglets plus ancienne est périmée et ignorée, pour
// qu'une expiration retardée ne vide pas une reconnexion
// explicite plus récente (#165 tour 3).
let lastAuthChangeAt = 0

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
  // rotateAuthSession pose le verrou avant la rotation : le
  // remontage ne relit pas /me.
  rotateAuthSession("expiree")
}

/**
 * Ping inter-onglets sans secret, typé (#165 tour 3) : le type
 * distingue l'expiration d'une action explicite (reconnexion,
 * déconnexion, changement de mode). Sans lui, la notice
 * d'expiration d'un onglet levait le verrou de l'autre, qui
 * relisait /me, réexpirait et republiait : boucle mutuelle de
 * relectures /me entre onglets.
 */
function publishAuthEpoch(kind: "expiree" | "explicite"): void {
  lastAuthChangeAt = Date.now()
  try {
    storage().setItem(
      AUTH_EPOCH_KEY,
      `${kind}:${lastAuthChangeAt}-${Math.random()}`,
    )
  } catch {
    // Stockage refusé : la rotation locale reste effective.
  }
}

/**
 * Rotation explicite (login, logout, expiration, changement de
 * mode) + ping inter-onglets typé sans secret, sans partager ni
 * jeton ni cookie. Une expiration vide les autres onglets sans
 * lever leur verrou ni être republiée ; toute autre rotation
 * lève le verrou d'expiration locale : c'est une action
 * explicite de reconnexion ou de déconnexion, /me peut être
 * relu une fois. Une expiration déjà traitée ne republie rien.
 */
export function rotateAuthSession(notice?: string): void {
  if (notice === "expiree" && sessionExpiredLocally) return
  sessionExpiredLocally = notice === "expiree"
  publishAuthEpoch(notice === "expiree" ? "expiree" : "explicite")
  try {
    if (notice && typeof sessionStorage !== "undefined") {
      sessionStorage.setItem("ohada.authNotice", notice)
    }
  } catch {
    // Stockage refusé : la rotation locale reste effective.
  }
  rotateSession()
}

/**
 * Départ vers le fournisseur (#165 tour 4) : marqueur propre à
 * cet onglet (sessionStorage, survit à l'aller-retour chez le
 * fournisseur, aucun secret). La notice explicite du clic fait
 * relire /me aux autres onglets avant que la nouvelle session
 * existe : ils retrouvent l'ancienne échéance passée et se
 * reverrouillent. Il faut donc une seconde notice, après
 * confirmation de la nouvelle session au retour.
 */
export function markBrowserLoginPending(): void {
  try {
    if (typeof sessionStorage !== "undefined") {
      sessionStorage.setItem(LOGIN_PENDING_KEY, "1")
    }
  } catch {
    // Stockage refusé : la reconnexion locale reste effective.
  }
}

/**
 * Nouvelle session navigateur confirmée par /me après retour du
 * fournisseur (#165 tour 4) : si cet onglet avait marqué son
 * départ, publier la notice explicite (sans secret, sans
 * rotation locale : cet onglet a déjà son identité) pour que
 * les autres onglets reverrouillés relisent /me une fois et
 * retrouvent le tenant sans rechargement manuel. Le marqueur
 * est consommé : l'onglet réveillé, qui n'a pas de marqueur, ne
 * republie rien à sa propre confirmation, donc pas de boucle
 * inter-onglets. Une notice d'expiration retardée, plus
 * ancienne que cette publication, reste ignorée par la garde
 * d'horodatage de réception.
 */
export function announceConfirmedBrowserSession(): void {
  try {
    if (typeof sessionStorage === "undefined") return
    if (sessionStorage.getItem(LOGIN_PENDING_KEY) === null) return
    sessionStorage.removeItem(LOGIN_PENDING_KEY)
  } catch {
    return
  }
  publishAuthEpoch("explicite")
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
    if (event.storageArea !== storage()) return
    if (event.key === AUTH_EPOCH_KEY) {
      // Notice typée d'un autre onglet (#165 tour 3). Ancien
      // format sans type (onglet d'une version précédente) :
      // traité comme action explicite, comportement historique.
      const match = /^(expiree|explicite):(\d+)-/.exec(event.newValue ?? "")
      const kind = match?.[1] ?? "explicite"
      const noticeAt = match ? Number(match[2]) : lastAuthChangeAt
      // Notice plus ancienne que le dernier changement appliqué
      // ici (ex. expiration retardée après une reconnexion
      // explicite) : périmée, aucun effet.
      if (noticeAt < lastAuthChangeAt) return
      if (kind === "expiree") {
        // Expiration là-bas : vider cet onglet sans lever le
        // verrou et sans republier l'événement, sinon les deux
        // onglets se relancent mutuellement en relectures /me.
        // Déjà expiré ici, ou mode manuel (pas de session
        // navigateur) : rien à vider, aucun effet.
        if (sessionExpiredLocally || getAuthMode() !== "browser") return
        sessionExpiredLocally = true
        lastAuthChangeAt = noticeAt
        try {
          sessionStorage.setItem("ohada.authNotice", "expiree")
        } catch {
          // Notice best-effort, le vidage reste effectif.
        }
        rotateSession()
        return
      }
      // Action explicite là-bas (reconnexion, déconnexion) :
      // lever le verrou et revalider /me une fois ; si
      // l'échéance relue est encore passée, le verrou se
      // repose sans boucle.
      sessionExpiredLocally = false
      lastAuthChangeAt = noticeAt
      rotateSession()
      return
    }
    if (event.key === CONFIG_KEY || event.key === TOKEN_KEY ||
        event.key === BASE_URL_KEY || event.key === null) {
      // Configuration explicite dans un autre onglet : lever le
      // verrou et revalider /me une fois.
      sessionExpiredLocally = false
      lastAuthChangeAt = Date.now()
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
  lastAuthChangeAt = Date.now()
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
 * Configuration manuelle gardée par Réglages (jeton ou URL API
 * personnalisée). Le lien de démo (#164) ne doit jamais la
 * modifier ni la remplacer silencieusement.
 */
export function hasManualConfig(): boolean {
  const config = readConfig()
  // L'URL vide interne au mode navigateur (même origine, posée
  // par activateBrowserMode) n'est pas une configuration
  // manuelle : après retour de Google puis déconnexion, la démo
  // reste accessible sans fenêtre privée. Vraie config manuelle :
  // un jeton, ou une URL non vide.
  return config.token !== null || (config.baseUrl !== null && config.baseUrl !== "")
}

/** Instantané opaque de la configuration stockée (aucun secret exposé). */
export type StoredConfigSnapshot = string

export function snapshotStoredConfig(): StoredConfigSnapshot {
  const config = readConfig()
  return JSON.stringify([config.token, config.baseUrl, config.mode])
}

/**
 * Bascule navigateur gardée multi-onglets (#166) : n'écrase la
 * configuration que si elle est toujours celle de l'instantané
 * pris avant l'échange asynchrone. Un jeton ou une URL enregistré
 * entre-temps dans un autre onglet est conservé ; retourne false
 * sans rien modifier dans ce cas.
 */
export function activateBrowserModeIfUnchanged(
  snapshot: StoredConfigSnapshot,
): boolean {
  if (snapshotStoredConfig() !== snapshot) return false
  if (hasManualConfig()) return false
  activateBrowserMode()
  return true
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
  publishAuthEpoch("explicite")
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
