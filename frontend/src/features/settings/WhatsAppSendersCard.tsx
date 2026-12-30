// Carte « WhatsApp » (#234) : numéros expéditeurs autorisés à
// envoyer des pièces. Chaque numéro est rattaché à un dossier, ou
// au dossier par défaut (tenant_id null, source connue du serveur)
// quand aucun dossier n'est choisi. Un numéro non enregistré voit
// sa pièce refusée : l'avertissement est affiché en permanence.
// Écritures réservées au scope settings/admin (confirmé par /me,
// le serveur reste juge : 403/404/409 affichés tels quels).

import { useRef, useState, useSyncExternalStore } from "react"
import { useQuery, useQueryClient } from "@tanstack/react-query"
import { MessageCircle, TriangleAlert } from "lucide-react"
import { api, callApi, isApiError } from "@/api/client"
import { getSessionVersion, subscribeToSession } from "@/api/config"
import type { components } from "@/api/schema.d.ts"
import { useTenant } from "@/api/tenant"
import { cn } from "@/lib/utils"

type WhatsAppSender = components["schemas"]["WhatsAppSender"]
type WhatsAppSenderList = components["schemas"]["WhatsAppSenderListResponse"]
type WhatsAppSenderCreate = components["schemas"]["WhatsAppSenderCreateRequest"]
type WhatsAppSenderPatch = components["schemas"]["WhatsAppSenderPatchRequest"]
type WhatsAppSenderResponse = components["schemas"]["WhatsAppSenderResponse"]

const cardClass =
  "min-w-0 overflow-hidden rounded-[13px] border border-[var(--review-rule)] bg-[var(--review-panel)] shadow-[0_1px_2px_rgba(77,53,51,0.04)]"
const inputClassName =
  "w-full min-w-0 rounded-lg border border-[#ddd3ca] bg-white px-3.5 py-2.5 text-[15px] outline-none focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#a77823] disabled:opacity-50"

// Format international E.164 : « + », indicatif pays non nul,
// 8 à 15 chiffres au total, aucun espace ni séparateur.
const E164_PATTERN = /^\+[1-9]\d{7,14}$/

function formatDate(value: string): string {
  const date = new Date(value)
  if (Number.isNaN(date.getTime())) return value
  return new Intl.DateTimeFormat("fr-FR", {
    dateStyle: "medium",
    timeStyle: "short",
  }).format(date)
}

function mutationErrorMessage(error: unknown, action: string): string {
  if (isApiError(error)) {
    if (error.status === 403)
      return `${action} refusé par le serveur : droit settings/admin insuffisant ou dossier hors de votre périmètre.`
    if (error.status === 401)
      return "Session expirée ou fermée : reconnectez-vous."
    if (error.kind === "network")
      return `${action} non confirmé : réseau injoignable. Vérifiez la liste avant de réessayer.`
    // 400 format, 404 dossier, 409 doublon : message serveur tel quel.
    return `${action} refusé : ${error.message}`
  }
  return `${action} impossible : aucun changement confirmé.`
}

export function WhatsAppSendersCard() {
  const tenant = useTenant()
  const queryClient = useQueryClient()
  const sessionVersion = useSyncExternalStore(subscribeToSession, getSessionVersion)
  const canManage =
    tenant.scopes.includes("settings") || tenant.scopes.includes("admin")
  const queryKey = ["settings", "whatsapp-senders", sessionVersion] as const
  const query = useQuery({
    queryKey,
    queryFn: () => callApi(api().GET("/settings/whatsapp-senders", {})),
    enabled: tenant.tenantId !== null && canManage,
    retry: false,
    staleTime: 10_000,
    refetchOnWindowFocus: "always",
  })

  const [phone, setPhone] = useState("")
  const [label, setLabel] = useState("")
  // "" = dossier par défaut (source connue), jamais un tenant deviné.
  const [chosenDossier, setChosenDossier] = useState("")
  const [formError, setFormError] = useState<string | null>(null)
  const [notice, setNotice] = useState<string | null>(null)
  const [rowError, setRowError] = useState<string | null>(null)
  const [confirmRemoveId, setConfirmRemoveId] = useState<string | null>(null)
  const [busy, setBusy] = useState<string | null>(null)
  // Garde synchrone anti double submit : l'état React seul laisse
  // passer un double clic dans le même tick.
  const busyRef = useRef<string | null>(null)

  // Options du sélecteur : adhésions /me, sinon le dossier actif
  // (jeton manuel sans adhésions listées).
  const dossierOptions =
    tenant.dossiers.length > 0
      ? tenant.dossiers.map((dossier) => ({ id: dossier.id, name: dossier.name }))
      : tenant.tenantId !== null
        ? [{ id: tenant.tenantId, name: tenant.tenantId }]
        : []
  const dossierName = (tenantId: string | null): string | null => {
    if (tenantId === null) return null
    return dossierOptions.find((option) => option.id === tenantId)?.name ?? tenantId
  }
  const defaultTenantId = query.data?.default_tenant_id ?? null
  const defaultLabel =
    defaultTenantId !== null
      ? `Dossier par défaut (${dossierName(defaultTenantId)})`
      : "Dossier par défaut"
  const senders = query.data?.senders ?? []
  const mutationInFlight = busy !== null

  function beginMutation(key: string): boolean {
    if (busyRef.current !== null) return false
    busyRef.current = key
    setBusy(key)
    return true
  }

  function endMutation(key: string) {
    if (busyRef.current === key) busyRef.current = null
    setBusy((current) => (current === key ? null : current))
  }

  function upsertSender(sender: WhatsAppSender) {
    queryClient.setQueryData<WhatsAppSenderList>(queryKey, (current) =>
      current === undefined
        ? current
        : {
            ...current,
            senders: current.senders.some((item) => item.id === sender.id)
              ? current.senders.map((item) => (item.id === sender.id ? sender : item))
              : [...current.senders, sender],
          },
    )
  }

  async function refreshList() {
    await queryClient.invalidateQueries({ queryKey }).catch(() => undefined)
  }

  async function addSender() {
    const trimmedPhone = phone.trim()
    const trimmedLabel = label.trim()
    if (!E164_PATTERN.test(trimmedPhone)) {
      setFormError(
        "Numéro invalide : saisissez le format international E.164, par exemple +22890123456 (indicatif pays, sans espaces).",
      )
      return
    }
    if (trimmedLabel === "") {
      setFormError("Libellé requis : indiquez à qui appartient ce numéro.")
      return
    }
    if (!beginMutation("add")) return
    setFormError(null)
    setNotice(null)
    try {
      const body: WhatsAppSenderCreate = {
        phone: trimmedPhone,
        label: trimmedLabel,
        tenant_id: chosenDossier === "" ? null : chosenDossier,
      }
      const result: WhatsAppSenderResponse = await callApi(
        api().POST("/settings/whatsapp-senders", { body }),
      )
      upsertSender(result.sender)
      setPhone("")
      setLabel("")
      setChosenDossier("")
      setNotice(`Numéro ${result.sender.phone} enregistré.`)
      await refreshList()
    } catch (error) {
      setFormError(mutationErrorMessage(error, "Ajout"))
    } finally {
      endMutation("add")
    }
  }

  async function changeDossier(sender: WhatsAppSender, tenantId: string) {
    const key = `patch:${sender.id}`
    if (!beginMutation(key)) return
    setRowError(null)
    setNotice(null)
    const previous = queryClient.getQueryData<WhatsAppSenderList>(queryKey)
    // Optimiste : le sélecteur reflète le choix, retour arrière
    // complet si le serveur refuse (403/404…).
    upsertSender({
      ...sender,
      tenant_id: tenantId === "" ? null : tenantId,
      tenant_name: tenantId === "" ? null : dossierName(tenantId),
    })
    try {
      const body: WhatsAppSenderPatch = {
        tenant_id: tenantId === "" ? null : tenantId,
      }
      const result: WhatsAppSenderResponse = await callApi(
        api().PATCH("/settings/whatsapp-senders/{id}", {
          params: { path: { id: sender.id } },
          body,
        }),
      )
      upsertSender(result.sender)
      setNotice(
        result.sender.tenant_id === null
          ? `Numéro ${result.sender.phone} rattaché au dossier par défaut.`
          : `Numéro ${result.sender.phone} rattaché au dossier ${result.sender.tenant_name ?? result.sender.tenant_id}.`,
      )
      await refreshList()
    } catch (error) {
      if (previous !== undefined)
        queryClient.setQueryData<WhatsAppSenderList>(queryKey, previous)
      setRowError(mutationErrorMessage(error, "Changement de dossier"))
    } finally {
      endMutation(key)
    }
  }

  async function removeSender(sender: WhatsAppSender) {
    const key = `remove:${sender.id}`
    if (!beginMutation(key)) return
    setRowError(null)
    setNotice(null)
    try {
      await callApi(
        api().DELETE("/settings/whatsapp-senders/{id}", {
          params: { path: { id: sender.id } },
        }),
      )
      queryClient.setQueryData<WhatsAppSenderList>(queryKey, (current) =>
        current === undefined
          ? current
          : {
              ...current,
              senders: current.senders.filter((item) => item.id !== sender.id),
            },
      )
      setConfirmRemoveId(null)
      setNotice(`Numéro ${sender.phone} retiré : ses pièces seront refusées.`)
      await refreshList()
    } catch (error) {
      setRowError(mutationErrorMessage(error, "Retrait"))
    } finally {
      endMutation(key)
    }
  }

  return (
    <section aria-labelledby="whatsapp-senders-heading" className={cardClass}>
      <div className="flex flex-wrap items-start gap-3 px-5 pt-5 sm:px-6 sm:pt-6">
        <span className="grid size-10 flex-none place-items-center rounded-[10px] bg-[#e7f0ea] text-[var(--review-pine)]">
          <MessageCircle className="size-5" aria-hidden />
        </span>
        <div className="min-w-[180px] flex-1">
          <h2 id="whatsapp-senders-heading" className="review-title text-[26px] leading-tight">
            WhatsApp
          </h2>
          <p className="mt-0.5 text-[13px] text-[var(--review-dim)]">
            Numéros autorisés à envoyer des pièces, et le dossier qui les reçoit.
          </p>
        </div>
      </div>

      <div className="space-y-5 px-5 py-5 sm:px-6">
        <p className="flex items-start gap-2 rounded-lg bg-[#faf6f2] px-4 py-3.5 text-sm">
          <TriangleAlert className="mt-0.5 size-4 flex-none" aria-hidden />
          <span>
            <strong>Numéro non enregistré = pièce refusée.</strong> Seuls les
            numéros listés ici peuvent envoyer des pièces par WhatsApp ; tout
            autre expéditeur est rejeté.
          </span>
        </p>

        {tenant.tenantId === null ? (
          <p role="status" className="text-sm text-[var(--review-dim)]">
            {tenant.isLoading
              ? "Vérification de la session…"
              : "Connectez-vous pour gérer les numéros WhatsApp."}
          </p>
        ) : !canManage ? (
          <p role="status" className="rounded-lg bg-[#faf6f2] px-4 py-3.5 text-sm">
            Votre accès ne comprend pas le droit <strong>settings</strong> (ni{" "}
            <strong>admin</strong>) : la gestion des numéros WhatsApp vous est
            fermée. Demandez ce droit au responsable du dossier.
          </p>
        ) : query.isPending ? (
          <p role="status" aria-live="polite" className="text-sm text-[var(--review-dim)]">
            Chargement des numéros WhatsApp…
          </p>
        ) : query.isError ? (
          <div className="space-y-3">
            <p role="alert" className="flex items-start gap-2 rounded-lg bg-[var(--review-red-bg)] px-4 py-3.5 text-sm text-[var(--review-red)]">
              <TriangleAlert className="mt-0.5 size-4 flex-none" aria-hidden />
              {isApiError(query.error) && query.error.status === 403
                ? "Liste refusée par le serveur : droit settings/admin insuffisant."
                : "Liste des numéros WhatsApp illisible pour le moment."}
            </p>
            <button
              type="button"
              onClick={() => void query.refetch()}
              disabled={query.isFetching}
              className="rounded-lg border border-[#cbbfae] bg-white px-4 py-2.5 text-sm font-bold text-[var(--review-ink)] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#a77823] disabled:opacity-50"
            >
              Réessayer
            </button>
          </div>
        ) : (
          <>
            <form
              noValidate
              onSubmit={(event) => {
                event.preventDefault()
                void addSender()
              }}
              className="space-y-4"
            >
              <div className="grid grid-cols-1 gap-4 sm:grid-cols-3">
                <div className="min-w-0">
                  <label htmlFor="whatsapp-sender-phone" className="text-[13px] font-bold">
                    Numéro WhatsApp
                  </label>
                  <input
                    id="whatsapp-sender-phone"
                    type="tel"
                    inputMode="tel"
                    autoComplete="off"
                    placeholder="+22890123456"
                    aria-describedby="whatsapp-sender-phone-help"
                    className={cn(inputClassName, "mt-1.5")}
                    value={phone}
                    disabled={mutationInFlight}
                    onChange={(event) => setPhone(event.target.value)}
                  />
                  <p id="whatsapp-sender-phone-help" className="mt-1.5 text-xs text-[var(--review-dim)]">
                    Format international E.164, sans espaces.
                  </p>
                </div>
                <div className="min-w-0">
                  <label htmlFor="whatsapp-sender-label" className="text-[13px] font-bold">
                    Libellé
                  </label>
                  <input
                    id="whatsapp-sender-label"
                    type="text"
                    autoComplete="off"
                    placeholder="Ex. : Awa, comptabilité"
                    className={cn(inputClassName, "mt-1.5")}
                    value={label}
                    disabled={mutationInFlight}
                    onChange={(event) => setLabel(event.target.value)}
                  />
                </div>
                <div className="min-w-0">
                  <label htmlFor="whatsapp-sender-dossier" className="text-[13px] font-bold">
                    Dossier (facultatif)
                  </label>
                  <select
                    id="whatsapp-sender-dossier"
                    className={cn(inputClassName, "mt-1.5")}
                    value={chosenDossier}
                    disabled={mutationInFlight}
                    onChange={(event) => setChosenDossier(event.target.value)}
                  >
                    <option value="">{defaultLabel}</option>
                    {dossierOptions.map((option) => (
                      <option key={option.id} value={option.id}>
                        {option.name}
                      </option>
                    ))}
                  </select>
                  <p className="mt-1.5 text-xs text-[var(--review-dim)]">
                    Sans choix, les pièces vont au dossier par défaut.
                  </p>
                </div>
              </div>
              {formError !== null ? (
                <p role="alert" className="flex items-start gap-2 rounded-lg bg-[var(--review-red-bg)] px-4 py-3.5 text-sm text-[var(--review-red)]">
                  <TriangleAlert className="mt-0.5 size-4 flex-none" aria-hidden />
                  {formError}
                </p>
              ) : null}
              <button
                type="submit"
                disabled={mutationInFlight}
                className="rounded-lg bg-[#123a33] px-4 py-2.5 text-sm font-bold text-[#f8f5ef] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#a77823] disabled:opacity-50"
              >
                {busy === "add" ? "Ajout…" : "Ajouter le numéro"}
              </button>
            </form>

            {notice !== null ? (
              <p role="status" aria-live="polite" className="rounded-lg bg-[var(--review-green-bg)] px-4 py-3 text-sm font-semibold text-[var(--review-green-ink)]">
                {notice}
              </p>
            ) : null}
            {rowError !== null ? (
              <p role="alert" className="flex items-start gap-2 rounded-lg bg-[var(--review-red-bg)] px-4 py-3.5 text-sm text-[var(--review-red)]">
                <TriangleAlert className="mt-0.5 size-4 flex-none" aria-hidden />
                {rowError}
              </p>
            ) : null}

            <div className="min-w-0">
              <h3 className="text-[15px] font-bold">Numéros enregistrés</h3>
              {senders.length === 0 ? (
                <p className="mt-2 text-sm text-[var(--review-dim)]">
                  Aucun numéro enregistré : toute pièce WhatsApp sera refusée
                  tant qu'un numéro n'est pas ajouté ci-dessus.
                </p>
              ) : (
                <ul className="mt-3 space-y-3">
                  {senders.map((sender) => (
                    <li
                      key={sender.id}
                      className="min-w-0 rounded-lg border border-[#ddd3ca] bg-white px-4 py-3.5"
                    >
                      <div className="flex flex-wrap items-start gap-3">
                        <div className="min-w-[200px] flex-1">
                          <p className="break-all text-sm font-bold">
                            {sender.phone}
                            <span className="font-semibold text-[var(--review-dim)]">
                              {" · "}
                              {sender.label}
                            </span>
                          </p>
                          <p className="mt-0.5 break-all text-[13px] text-[var(--review-dim)]">
                            Dossier :{" "}
                            {sender.tenant_id === null
                              ? defaultTenantId !== null
                                ? `dossier par défaut (${dossierName(defaultTenantId)})`
                                : "dossier par défaut"
                              : (sender.tenant_name ?? sender.tenant_id)}
                            <br />
                            Ajouté le {formatDate(sender.created_at)} par{" "}
                            {sender.created_by}
                          </p>
                        </div>
                        {confirmRemoveId === sender.id ? (
                          <div className="flex flex-wrap items-center gap-2">
                            <span className="text-[13px] font-semibold">
                              Retirer ce numéro ? Ses pièces seront refusées.
                            </span>
                            <button
                              type="button"
                              onClick={() => void removeSender(sender)}
                              disabled={mutationInFlight}
                              aria-label={`Confirmer le retrait du numéro ${sender.phone}`}
                              className="rounded-lg bg-[var(--review-red)] px-3 py-2 text-sm font-bold text-white focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#a77823] disabled:opacity-50"
                            >
                              {busy === `remove:${sender.id}`
                                ? "Retrait…"
                                : "Confirmer le retrait"}
                            </button>
                            <button
                              type="button"
                              onClick={() => setConfirmRemoveId(null)}
                              disabled={mutationInFlight}
                              className="rounded-lg px-3 py-2 text-sm font-semibold focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#a77823] disabled:opacity-50"
                            >
                              Annuler
                            </button>
                          </div>
                        ) : (
                          <button
                            type="button"
                            onClick={() => setConfirmRemoveId(sender.id)}
                            disabled={mutationInFlight}
                            aria-label={`Retirer le numéro ${sender.phone}`}
                            className="rounded-lg border border-[#cbbfae] bg-white px-3 py-2 text-sm font-bold text-[var(--review-red)] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#a77823] disabled:opacity-50"
                          >
                            Retirer
                          </button>
                        )}
                      </div>
                      <div className="mt-3 min-w-0 sm:max-w-sm">
                        <label
                          htmlFor={`whatsapp-sender-dossier-${sender.id}`}
                          className="text-[13px] font-bold"
                        >
                          Dossier de {sender.phone}
                        </label>
                        <select
                          id={`whatsapp-sender-dossier-${sender.id}`}
                          className={cn(inputClassName, "mt-1.5")}
                          value={sender.tenant_id ?? ""}
                          disabled={mutationInFlight}
                          onChange={(event) =>
                            void changeDossier(sender, event.target.value)
                          }
                        >
                          <option value="">{defaultLabel}</option>
                          {dossierOptions.map((option) => (
                            <option key={option.id} value={option.id}>
                              {option.name}
                            </option>
                          ))}
                          {sender.tenant_id !== null &&
                          !dossierOptions.some(
                            (option) => option.id === sender.tenant_id,
                          ) ? (
                            <option value={sender.tenant_id}>
                              {sender.tenant_name ?? sender.tenant_id}
                            </option>
                          ) : null}
                        </select>
                        {busy === `patch:${sender.id}` ? (
                          <p role="status" aria-live="polite" className="mt-1.5 text-xs text-[var(--review-dim)]">
                            Changement de dossier…
                          </p>
                        ) : null}
                      </div>
                    </li>
                  ))}
                </ul>
              )}
            </div>
          </>
        )}
      </div>
    </section>
  )
}
