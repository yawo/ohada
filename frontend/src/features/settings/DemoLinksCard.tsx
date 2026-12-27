// Carte « Liens de démo » (#167) : émission par un opérateur
// habilité (droit dédié confirmé par le serveur), liens jetables
// (15 min, usage unique) et durables réutilisables listés et
// révocables manuellement. Le lien généré ne vit qu'en mémoire
// de l'onglet (store module ci-dessous) : aucun stockage
// navigateur, aucune ouverture automatique, copie explicite
// (repli manuel si refusée), fermeture/expiration/changement de
// session l'effacent. Le suivi des mutations (génération,
// révocation, résultat, erreur) survit au départ/retour dans
// Réglages au sein de la même session : aucun double POST au
// retour avant réponse, aucun résultat perdu si la réponse
// arrive hors écran. La génération ne change ni le tenant actif
// ni la session ; toute réponse tardive d'une ancienne
// génération de session est ignorée (client versionné + garde
// explicite + store borné à la génération).

import { useEffect, useRef, useSyncExternalStore } from "react"
import { useQuery, useQueryClient } from "@tanstack/react-query"
import { Check, Copy, Link2, TriangleAlert, X } from "lucide-react"
import { api, callApi, isApiError } from "@/api/client"
import {
  getSessionVersion,
  isCurrentSession,
  subscribeToSession,
} from "@/api/config"
import type { components } from "@/api/schema.d.ts"
import { useTenant } from "@/api/tenant"
import { cn } from "@/lib/utils"

type DemoLinkKind = components["schemas"]["DemoLinkKind"]
type IssuedLink = components["schemas"]["DemoLinkIssueResponse"]
type DurableLink = components["schemas"]["DurableDemoLink"]

const cardClass =
  "min-w-0 overflow-hidden rounded-[13px] border border-[var(--review-rule)] bg-[var(--review-panel)] shadow-[0_1px_2px_rgba(77,53,51,0.04)]"
const inputClassName =
  "w-full min-w-0 rounded-lg border border-[#ddd3ca] bg-white px-3.5 py-2.5 text-[15px] outline-none focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#a77823]"

function formatDateTime(epochSeconds: number): string {
  return new Intl.DateTimeFormat("fr-FR", {
    dateStyle: "medium",
    timeStyle: "short",
  }).format(new Date(epochSeconds * 1000))
}

function errorMessage(error: unknown): string {
  if (isApiError(error)) {
    if (error.status === 429)
      return "Quota d'émission atteint (20 liens par heure). Réessayez plus tard."
    if (error.status === 403)
      return "Droit ou cible retiré : génération refusée par le serveur."
    if (error.status === 401)
      return "Session expirée ou fermée : reconnectez-vous."
    if (error.kind === "network")
      return "Réseau injoignable : aucun lien n'a été confirmé. Vérifiez avant de réessayer."
  }
  return "Émission impossible : aucun lien n'a été confirmé."
}

// Suivi de mutation hors composant, borné à la génération de
// session : quitter Réglages pendant une génération/révocation
// puis revenir retrouve l'état en cours ou le résultat, sans
// second POST. Changement de session = store réinitialisé, le
// lien affiché ne survit jamais à l'ancienne session.
type DemoLinksState = {
  sessionVersion: number
  chosenTenant: string | null
  kind: DemoLinkKind
  issued: IssuedLink | null
  expiredNotice: boolean
  copyState: "idle" | "copied" | "manual"
  issuing: boolean
  issueError: string | null
  unavailable: boolean
  confirmRevokeId: string | null
  revokingId: string | null
  revokeError: string | null
}

function initialDemoLinksState(sessionVersion: number): DemoLinksState {
  return {
    sessionVersion,
    chosenTenant: null,
    kind: "disposable",
    issued: null,
    expiredNotice: false,
    copyState: "idle",
    issuing: false,
    issueError: null,
    unavailable: false,
    confirmRevokeId: null,
    revokingId: null,
    revokeError: null,
  }
}

let demoLinksState = initialDemoLinksState(getSessionVersion())
const demoLinksListeners = new Set<() => void>()

function demoLinksSnapshot(): DemoLinksState {
  const version = getSessionVersion()
  if (demoLinksState.sessionVersion !== version) {
    demoLinksState = initialDemoLinksState(version)
  }
  // Jetable expiré pendant l'absence de l'écran : effacé au
  // retour, jamais réaffiché.
  const issued = demoLinksState.issued
  if (
    issued?.kind === "disposable" &&
    issued.expires_at !== null &&
    issued.expires_at * 1000 <= Date.now()
  ) {
    demoLinksState = {
      ...demoLinksState,
      issued: null,
      copyState: "idle",
      expiredNotice: true,
    }
  }
  return demoLinksState
}

function updateDemoLinks(
  patch: Partial<DemoLinksState>,
  sessionVersion: number = getSessionVersion(),
) {
  // Réponse tardive d'une ancienne génération : aucun effet sur
  // l'état de la session courante.
  if (demoLinksSnapshot().sessionVersion !== sessionVersion) return
  demoLinksState = { ...demoLinksState, ...patch }
  for (const listener of demoLinksListeners) listener()
}

function subscribeDemoLinks(listener: () => void): () => void {
  demoLinksListeners.add(listener)
  return () => {
    demoLinksListeners.delete(listener)
  }
}

export function DemoLinksCard() {
  const tenant = useTenant()
  const queryClient = useQueryClient()
  const sessionVersion = useSyncExternalStore(subscribeToSession, getSessionVersion)
  // Confirmation serveur indispensable : session Google confirmée
  // par /me, puis réponse 200 de la liste. Manuel/Bearer/démo/
  // anonyme : aucun appel, aucune carte.
  const eligible =
    tenant.authMode === "browser" &&
    tenant.authMethod === "browser_session" &&
    tenant.tenantId !== null
  const queryKey = ["settings", "demo-links", sessionVersion] as const
  const query = useQuery({
    queryKey,
    queryFn: () => callApi(api().GET("/settings/demo-links", {})),
    enabled: eligible,
    retry: false,
    staleTime: 10_000,
    refetchOnWindowFocus: "always",
  })

  const state = useSyncExternalStore(subscribeDemoLinks, demoLinksSnapshot)
  const {
    chosenTenant,
    kind,
    issued,
    expiredNotice,
    copyState,
    issuing,
    issueError,
    unavailable,
    confirmRevokeId,
    revokingId,
    revokeError,
  } = state
  const manualInputRef = useRef<HTMLInputElement | null>(null)

  // Expiration du jetable affiché : le lien disparaît de l'écran
  // à l'échéance, sans attendre une action.
  useEffect(() => {
    if (issued?.kind !== "disposable" || issued.expires_at === null) return
    const delay = Math.max(0, issued.expires_at * 1000 - Date.now())
    const version = getSessionVersion()
    const timer = setTimeout(() => {
      updateDemoLinks(
        { issued: null, copyState: "idle", expiredNotice: true },
        version,
      )
    }, delay)
    return () => clearTimeout(timer)
  }, [issued])

  useEffect(() => {
    if (copyState === "manual") manualInputRef.current?.select()
  }, [copyState])

  if (!eligible || unavailable || !query.isSuccess) return null

  const targets = query.data.tenant_ids
  const selectedTenant =
    chosenTenant !== null && targets.includes(chosenTenant)
      ? chosenTenant
      : (targets[0] ?? null)
  const durableLinks = query.data.durable_links

  async function generate() {
    if (demoLinksSnapshot().issuing || selectedTenant === null) return
    const version = getSessionVersion()
    updateDemoLinks(
      { issuing: true, issueError: null, expiredNotice: false },
      version,
    )
    try {
      const result = await callApi(
        api().POST("/settings/demo-links", {
          body: { tenant_id: selectedTenant, kind },
        }),
      )
      // Réponse tardive après déconnexion/changement
      // d'identité/de mode : aucun lien de l'ancienne session.
      if (!isCurrentSession(version)) return
      updateDemoLinks({ issued: result, copyState: "idle" }, version)
      if (result.kind === "durable") {
        // Aligner la liste sans perdre le lien affiché si la
        // relecture échoue.
        await queryClient
          .invalidateQueries({ queryKey })
          .catch(() => undefined)
      }
    } catch (error) {
      if (!isCurrentSession(version)) return
      if (isApiError(error) && (error.status === 403 || error.status === 404)) {
        updateDemoLinks({ issued: null, unavailable: true }, version)
        return
      }
      updateDemoLinks({ issueError: errorMessage(error) }, version)
    } finally {
      updateDemoLinks({ issuing: false }, version)
    }
  }

  async function copyLink() {
    if (issued === null) return
    try {
      if (!navigator.clipboard?.writeText) throw new Error("clipboard unavailable")
      await navigator.clipboard.writeText(issued.link)
      updateDemoLinks({ copyState: "copied" })
    } catch {
      // Copie refusée : copie manuelle depuis le champ affiché.
      updateDemoLinks({ copyState: "manual" })
    }
  }

  function closeIssued() {
    updateDemoLinks({ issued: null, copyState: "idle", expiredNotice: false })
  }

  async function revoke(link: DurableLink) {
    if (demoLinksSnapshot().revokingId !== null) return
    const version = getSessionVersion()
    updateDemoLinks(
      { revokingId: link.invitation_id, revokeError: null },
      version,
    )
    try {
      await callApi(
        api().POST("/settings/demo-links/{invitation_id}/revoke", {
          params: { path: { invitation_id: link.invitation_id } },
          body: {},
        }),
      )
      if (!isCurrentSession(version)) return
      updateDemoLinks({ confirmRevokeId: null }, version)
      if (demoLinksSnapshot().issued?.invitation_id === link.invitation_id)
        closeIssued()
      await queryClient.invalidateQueries({ queryKey }).catch(() => undefined)
    } catch (error) {
      if (!isCurrentSession(version)) return
      if (isApiError(error) && (error.status === 403 || error.status === 404)) {
        updateDemoLinks({ issued: null, unavailable: true }, version)
        return
      }
      updateDemoLinks(
        {
          revokeError:
            "Révocation non confirmée : le lien peut encore être actif. Réessayez.",
        },
        version,
      )
    } finally {
      updateDemoLinks({ revokingId: null }, version)
    }
  }

  return (
    <section aria-labelledby="demo-links-heading" className={cardClass}>
      <div className="flex flex-wrap items-start gap-3 px-5 pt-5 sm:px-6 sm:pt-6">
        <span className="grid size-10 flex-none place-items-center rounded-[10px] bg-[#e7f0ea] text-[var(--review-pine)]">
          <Link2 className="size-5" aria-hidden />
        </span>
        <div className="min-w-[180px] flex-1">
          <h2 id="demo-links-heading" className="review-title text-[26px] leading-tight">
            Liens de démo
          </h2>
          <p className="mt-0.5 text-[13px] text-[var(--review-dim)]">
            Accès invité en lecture seule à un espace fictif, sans changer
            votre tenant actif ({tenant.tenantId}).
          </p>
        </div>
      </div>

      <div className="space-y-5 px-5 py-5 sm:px-6">
        {targets.length === 0 ? (
          <p role="status" className="rounded-lg bg-[#faf6f2] px-4 py-3.5 text-sm">
            Aucun tenant de démo ne vous est accordé actuellement. Un
            opérateur doit vous accorder une cible fictive avant toute
            émission.
          </p>
        ) : (
          <>
            <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
              <div className="min-w-0">
                <label htmlFor="demo-link-tenant" className="text-[13px] font-bold">
                  Tenant de démo
                </label>
                <select
                  id="demo-link-tenant"
                  className={cn(inputClassName, "mt-1.5")}
                  value={selectedTenant ?? ""}
                  disabled={issuing}
                  onChange={(event) => updateDemoLinks({ chosenTenant: event.target.value })}
                >
                  {targets.map((tenantId) => (
                    <option key={tenantId} value={tenantId}>
                      {tenantId}
                    </option>
                  ))}
                </select>
              </div>
              <fieldset className="min-w-0">
                <legend className="text-[13px] font-bold">Type de lien</legend>
                <div className="mt-1.5 grid grid-cols-1 gap-2">
                  <label className="flex min-w-0 items-start gap-2 rounded-lg border border-[#ddd3ca] bg-white px-3 py-2.5 text-sm">
                    <input
                      type="radio"
                      name="demo-link-kind"
                      value="disposable"
                      checked={kind === "disposable"}
                      disabled={issuing}
                      onChange={() => updateDemoLinks({ kind: "disposable" })}
                      className="mt-0.5 flex-none"
                    />
                    <span className="min-w-0">
                      <strong>Lien jetable</strong>
                      <span className="block text-[13px] text-[var(--review-dim)]">
                        Code valable 15 min, usage unique à la confirmation.
                      </span>
                    </span>
                  </label>
                  <label className="flex min-w-0 items-start gap-2 rounded-lg border border-[#ddd3ca] bg-white px-3 py-2.5 text-sm">
                    <input
                      type="radio"
                      name="demo-link-kind"
                      value="durable"
                      checked={kind === "durable"}
                      disabled={issuing}
                      onChange={() => updateDemoLinks({ kind: "durable" })}
                      className="mt-0.5 flex-none"
                    />
                    <span className="min-w-0">
                      <strong>Lien durable</strong>
                      <span className="block text-[13px] text-[var(--review-dim)]">
                        Réutilisable, sans expiration courte, révocable
                        ci-dessous.
                      </span>
                    </span>
                  </label>
                </div>
              </fieldset>
            </div>

            <p className="text-[13px] text-[var(--review-dim)]">
              Lien non nominatif, à partager en privé : toute personne qui
              le reçoit peut ouvrir une session <strong>lecture seule de
              60 min maximum</strong> sur le tenant choisi
              {kind === "disposable"
                ? ", et la première confirmation consomme le lien jetable."
                : ", jusqu'à révocation manuelle du lien durable."}
            </p>

            <div className="flex flex-wrap items-center gap-3">
              <button
                type="button"
                onClick={() => void generate()}
                disabled={issuing || selectedTenant === null}
                className="rounded-lg bg-[#123a33] px-4 py-2.5 text-sm font-bold text-[#f8f5ef] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#a77823] disabled:opacity-50"
              >
                {issuing ? "Génération…" : "Générer un lien"}
              </button>
              {query.isFetching && !issuing ? (
                <span role="status" aria-live="polite" className="text-[13px] text-[var(--review-dim)]">
                  Actualisation de la liste…
                </span>
              ) : null}
            </div>
          </>
        )}

        {issueError !== null ? (
          <p role="alert" className="flex items-start gap-2 rounded-lg bg-[var(--review-red-bg)] px-4 py-3.5 text-sm text-[var(--review-red)]">
            <TriangleAlert className="mt-0.5 size-4 flex-none" aria-hidden />
            {issueError}
          </p>
        ) : null}
        {expiredNotice && issued === null ? (
          <p role="status" className="rounded-lg bg-[#faf6f2] px-4 py-3.5 text-sm">
            Le lien jetable affiché a expiré et a été retiré de l'écran.
            Générez-en un nouveau si besoin.
          </p>
        ) : null}

        {issued !== null ? (
          <div className="min-w-0 rounded-lg border border-[#cbbfae] bg-[#faf6f2] px-4 py-4">
            <div className="flex flex-wrap items-start gap-3">
              <div className="min-w-[180px] flex-1">
                <p className="text-sm font-bold">
                  {issued.kind === "disposable"
                    ? "Lien jetable prêt à copier"
                    : "Lien durable prêt à copier"}
                </p>
                <p className="mt-0.5 break-all text-[13px] text-[var(--review-dim)]">
                  Tenant : <strong>{issued.tenant_id}</strong>
                  {issued.kind === "disposable" && issued.expires_at !== null
                    ? ` · expire le ${formatDateTime(issued.expires_at)}`
                    : " · sans expiration courte, révocable ci-dessous"}
                  {" · session lecture seule 60 min maximum"}
                </p>
              </div>
              <button
                type="button"
                onClick={closeIssued}
                aria-label="Fermer le lien affiché"
                className="rounded-lg p-2 text-[var(--review-dim)] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#a77823]"
              >
                <X className="size-4" aria-hidden />
              </button>
            </div>
            <div className="mt-3 flex flex-wrap items-center gap-3">
              <button
                type="button"
                onClick={() => void copyLink()}
                className="inline-flex items-center gap-2 rounded-lg border border-[#cbbfae] bg-white px-4 py-2.5 text-sm font-bold text-[var(--review-ink)] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#a77823]"
              >
                <Copy className="size-4" aria-hidden />
                Copier le lien
              </button>
              {copyState === "copied" ? (
                <span role="status" aria-live="polite" className="inline-flex items-center gap-1.5 text-[13px] font-semibold text-[var(--review-green-ink)]">
                  <Check className="size-4" aria-hidden />
                  Lien copié. Partagez-le en privé.
                </span>
              ) : null}
            </div>
            {copyState === "manual" ? (
              <div className="mt-3 min-w-0">
                <label htmlFor="demo-link-manual-copy" className="text-[13px] font-bold">
                  Copie automatique refusée : copiez manuellement
                </label>
                <input
                  id="demo-link-manual-copy"
                  ref={manualInputRef}
                  type="text"
                  readOnly
                  value={issued.link}
                  onFocus={(event) => event.currentTarget.select()}
                  className={cn(inputClassName, "mt-1.5 font-mono text-[13px]")}
                />
              </div>
            ) : null}
            <p className="mt-3 text-[13px] text-[var(--review-dim)]">
              Le lien n'est conservé qu'en mémoire dans cet onglet : il
              disparaît à la fermeture, à l'expiration ou au changement de
              session. Ne le mettez ni dans une issue, ni dans une capture.
            </p>
          </div>
        ) : null}

        <div className="min-w-0">
          <h3 className="text-[15px] font-bold">Liens durables actifs</h3>
          {revokeError !== null ? (
            <p role="alert" className="mt-2 flex items-start gap-2 rounded-lg bg-[var(--review-red-bg)] px-4 py-3 text-sm text-[var(--review-red)]">
              <TriangleAlert className="mt-0.5 size-4 flex-none" aria-hidden />
              {revokeError}
            </p>
          ) : null}
          {durableLinks.length === 0 ? (
            <p className="mt-2 text-sm text-[var(--review-dim)]">
              Aucun lien durable actif pour vos cibles accordées.
            </p>
          ) : (
            <ul className="mt-3 space-y-3">
              {durableLinks.map((link) => (
                <li
                  key={link.invitation_id}
                  className="min-w-0 rounded-lg border border-[#ddd3ca] bg-white px-4 py-3.5"
                >
                  <div className="flex flex-wrap items-start gap-3">
                    <div className="min-w-[200px] flex-1">
                      <p className="break-all text-sm font-bold">{link.tenant_id}</p>
                      <p className="mt-0.5 break-all text-[13px] text-[var(--review-dim)]">
                        Identifiant : {link.invitation_id}
                        <br />
                        Créé le {formatDateTime(link.created_at)}
                        {link.issued_by_actor
                          ? ` par ${link.issued_by_actor}`
                          : " par l'opérateur"}
                        <br />
                        {link.last_used_at !== null
                          ? `Dernière ouverture le ${formatDateTime(link.last_used_at)}`
                          : "Jamais ouvert"}
                      </p>
                    </div>
                    {confirmRevokeId === link.invitation_id ? (
                      <div className="flex flex-wrap items-center gap-2">
                        <span className="text-[13px] font-semibold">
                          Révoquer et fermer ses sessions ?
                        </span>
                        <button
                          type="button"
                          onClick={() => void revoke(link)}
                          disabled={revokingId !== null}
                          className="rounded-lg bg-[var(--review-red)] px-3 py-2 text-sm font-bold text-white focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#a77823] disabled:opacity-50"
                        >
                          {revokingId === link.invitation_id
                            ? "Révocation…"
                            : "Confirmer la révocation"}
                        </button>
                        <button
                          type="button"
                          onClick={() => updateDemoLinks({ confirmRevokeId: null })}
                          disabled={revokingId !== null}
                          className="rounded-lg px-3 py-2 text-sm font-semibold focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#a77823] disabled:opacity-50"
                        >
                          Annuler
                        </button>
                      </div>
                    ) : (
                      <button
                        type="button"
                        onClick={() => updateDemoLinks({ confirmRevokeId: link.invitation_id })}
                        disabled={revokingId !== null}
                        aria-label={`Révoquer le lien durable ${link.invitation_id}`}
                        className="rounded-lg border border-[#cbbfae] bg-white px-3 py-2 text-sm font-bold text-[var(--review-red)] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#a77823] disabled:opacity-50"
                      >
                        Révoquer
                      </button>
                    )}
                  </div>
                </li>
              ))}
            </ul>
          )}
        </div>
      </div>
    </section>
  )
}
