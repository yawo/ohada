// Code d'invitation démo (#164) : lu une seule fois depuis le
// fragment, retiré immédiatement de l'URL via history.replaceState
// avant tout rendu/requête, gardé en mémoire vive uniquement.
// Jamais de stockage navigateur, jamais d'écho dans le DOM.

let captured: string | null = null
let capturedOnce = false

/**
 * À appeler avant le premier rendu (main.tsx). Sur
 * /connexion/demo, extrait #code=… puis nettoie l'entrée
 * d'historique : le fragment ne part ni en HTTP ni en Referer.
 * Un rechargement ultérieur ne retrouve rien (code en mémoire).
 */
export function captureDemoCode(force = false): void {
  if ((capturedOnce && !force) || typeof window === "undefined") return
  capturedOnce = true
  if (window.location.pathname !== "/connexion/demo") return
  const hash = window.location.hash
  window.history.replaceState(null, "", "/connexion/demo")
  const match = /^#code=([A-Za-z0-9_-]{16,256})$/.exec(hash)
  captured = match ? match[1] : null
  // Lien rouvert dans le même onglet (hashchange) : prévenir la
  // page déjà montée, sans rechargement qui perdrait le code.
  window.dispatchEvent(new Event("ohada-demo-code"))
}

/** Consomme le code en mémoire (une seule lecture possible). */
export function takeDemoCode(): string | null {
  const code = captured
  captured = null
  return code
}

/** Vrai si un code valide attend encore la confirmation. */
export function hasDemoCode(): boolean {
  return captured !== null
}
