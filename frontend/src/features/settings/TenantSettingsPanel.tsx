// Écran Réglages (#161, maquette validée : vert pin, sable, or,
// titres serif, chiffres tabulaires) : carte « Tenant et pays » en
// lecture seule, carte « Paramètres du tenant » (brouillon distingué
// de la dernière valeur confirmée par l'API, PATCH limité aux champs
// réellement modifiés, scope admin seul) et rappel HITL toujours
// visible. La carte « Connexion API » vit dans SettingsPage.
//
// Races : la session (jeton/URL) et le tenant sont capturés au départ
// du PATCH. Après changement de session, la réponse est ignorée en
// entier. Dans la même session, la mise à jour du cache est séparée
// de la confirmation locale : même si l'éditeur a été démonté
// (aller-retour de route pendant un PATCH différé), le cache reçoit
// la réponse (lecture en vol annulée pour qu'un GET périmé ne
// l'écrase pas), et la relecture aligne la référence « enregistrée »
// et les champs non modifiés sans écraser un nouveau brouillon ni
// réafficher l'ancien message de succès. Une saisie plus récente
// pendant l'attente n'est jamais écrasée par la réponse. Un seul
// PATCH en vol par tenant et session, y compris après remontage de
// l'éditeur (état partagé hors composant) : le brouillon peut être
// préparé, mais aucun second envoi ne part avant la fin du premier,
// dont la réponse tardive ne peut donc pas écraser une valeur plus
// récente déjà confirmée par le serveur.

import { useEffect, useRef, useState, useSyncExternalStore } from "react"
import { useQuery, useQueryClient } from "@tanstack/react-query"
import {
  Building2,
  Check,
  Clock3,
  Info,
  Lock,
  SlidersHorizontal,
  TriangleAlert,
} from "lucide-react"
import { api, callApi } from "@/api/client"
import { getSessionVersion } from "@/api/config"
import type { components } from "@/api/schema.d.ts"
import { useTenant, type TenantContext } from "@/api/tenant"
import { activeCountryCode, countryName } from "@/features/dashboard/dashboard"
import { cn } from "@/lib/utils"
import { loadTenantSettings, tenantSettingsKey } from "./settingsQuery"
import {
  formatGroupedInteger,
  normalizeGroupedInteger,
  validateSettingsForm,
  type SettingsPatchBody,
  type TenantSettingsForm,
} from "./tenantSettings"

type Settings = components["schemas"]["TenantSettings"]
type FieldName = keyof TenantSettingsForm

const HITL_REMINDER =
  "Les propositions d'achat de l'IA restent soumises à validation humaine, quels que soient les seuils."

const FIELD_ORDER: FieldName[] = [
  "reconciliationDateWindowDays",
  "hitlAmountThresholdXof",
  "hitlConfidenceThresholdBp",
]

const PATCH_KEYS: Record<FieldName, keyof SettingsPatchBody> = {
  reconciliationDateWindowDays: "reconciliation_date_window_days",
  hitlAmountThresholdXof: "hitl_amount_threshold_xof",
  hitlConfidenceThresholdBp: "hitl_confidence_threshold_bp",
}

function canonicalValues(settings: Settings): Record<FieldName, string> {
  return {
    reconciliationDateWindowDays: String(settings.reconciliation_date_window_days),
    hitlAmountThresholdXof:
      normalizeGroupedInteger(settings.hitl_amount_threshold_xof) ??
      settings.hitl_amount_threshold_xof,
    hitlConfidenceThresholdBp: String(settings.hitl_confidence_threshold_bp),
  }
}

function groupedForm(settings: Settings): TenantSettingsForm {
  const canonical = canonicalValues(settings)
  return {
    reconciliationDateWindowDays: formatGroupedInteger(canonical.reconciliationDateWindowDays),
    hitlAmountThresholdXof: formatGroupedInteger(canonical.hitlAmountThresholdXof),
    hitlConfidenceThresholdBp: formatGroupedInteger(canonical.hitlConfidenceThresholdBp),
  }
}

function savedValueLabel(field: FieldName, settings: Settings): string {
  const grouped = formatGroupedInteger(canonicalValues(settings)[field])
  if (field === "reconciliationDateWindowDays")
    return `${grouped} ${settings.reconciliation_date_window_days === 1 ? "jour" : "jours"}`
  if (field === "hitlAmountThresholdXof") return `${grouped} XOF`
  return `${grouped} bp`
}

function confidenceHelp(raw: string): string {
  const canonical = normalizeGroupedInteger(raw)
  if (canonical !== null) {
    const bp = Number(canonical)
    if (Number.isSafeInteger(bp) && bp <= 10000) {
      const percent = (bp / 100).toFixed(2).replace(/0+$/, "").replace(/\.$/, "").replace(".", ",")
      return `${formatGroupedInteger(bp)} bp = ${percent} %. De 0 à 10 000 bp.`
    }
  }
  return "8 500 bp = 85 %. De 0 à 10 000 bp."
}

const cardClass =
  "min-w-0 overflow-hidden rounded-[13px] border border-[var(--review-rule)] bg-[var(--review-panel)] shadow-[0_1px_2px_rgba(77,53,51,0.04)]"

function CardHeader({
  icon,
  title,
  subtitle,
  chip,
  headingId,
}: {
  icon: React.ReactNode
  title: string
  subtitle: string
  chip?: React.ReactNode
  headingId: string
}) {
  return (
    <div className="flex flex-wrap items-start gap-3 px-5 pt-5 sm:px-6 sm:pt-6">
      <span className="grid size-10 flex-none place-items-center rounded-[10px] bg-[#e7f0ea] text-[var(--review-pine)]">
        {icon}
      </span>
      <div className="min-w-[180px] flex-1">
        <h2 id={headingId} className="review-title text-[26px] leading-tight">
          {title}
        </h2>
        <p className="mt-0.5 text-[13px] text-[var(--review-dim)]">{subtitle}</p>
      </div>
      {chip}
    </div>
  )
}

function NeutralChip({ children }: { children: React.ReactNode }) {
  return (
    <span className="inline-flex flex-none items-center gap-1.5 rounded-full bg-[#f3eee9] px-2.5 py-1 text-[11px] font-bold text-[var(--review-dim)]">
      <Lock className="size-3" aria-hidden />
      {children}
    </span>
  )
}

type SettingsState = {
  tenant: TenantContext
  data: Settings | null
  phase: "no-connection" | "me-loading" | "me-error" | "loading" | "error" | "ready"
  errorMessage: string | null
  retry: () => void
}

function useSettingsState(): SettingsState {
  const tenant = useTenant()
  const tenantId = tenant.tenantId ?? ""
  const query = useQuery({
    queryKey: tenantSettingsKey(tenantId),
    enabled: tenant.tenantId !== null,
    retry: false,
    queryFn: ({ signal }) => loadTenantSettings(tenantId, signal),
  })
  // Jamais les réglages d'un autre tenant, même en cache.
  const data =
    query.data && tenant.tenantId !== null && query.data.tenant_id === tenant.tenantId
      ? query.data
      : null
  let phase: SettingsState["phase"]
  if (!tenant.isConfigured) phase = "no-connection"
  else if (tenant.tenantId === null && tenant.error !== null) phase = "me-error"
  else if (tenant.tenantId === null) phase = "me-loading"
  else if (data !== null) phase = "ready"
  else if (query.isError) phase = "error"
  else phase = "loading"
  return {
    tenant,
    data,
    phase,
    errorMessage: query.isError ? query.error.message : null,
    retry: () => void query.refetch(),
  }
}

function StateMessage({ state, subject }: { state: SettingsState; subject: string }) {
  if (state.phase === "no-connection")
    return (
      <p role="status" className="text-sm text-[var(--review-dim)]">
        Aucune connexion : connectez-vous avec Google ou enregistrez un
        jeton manuel pour afficher {subject}.
      </p>
    )
  if (state.phase === "me-loading" || state.phase === "loading")
    return (
      <p role="status" aria-live="polite" className="text-sm text-[var(--review-dim)]">
        Chargement de {subject}…
      </p>
    )
  if (state.phase === "me-error")
    return (
      <p role="alert" className="text-sm text-[var(--review-red)]">
        Connexion non vérifiée : {subject} indisponible. Reconnectez-vous
        ou vérifiez le jeton manuel.
      </p>
    )
  return (
    <div className="flex flex-wrap items-center gap-3">
      <p role="alert" className="text-sm text-[var(--review-red)]">
        Lecture impossible : {state.errorMessage ?? "erreur inconnue"}
      </p>
      <button
        type="button"
        onClick={state.retry}
        className="rounded-lg border border-[#ddd3ca] px-3 py-1.5 text-sm font-semibold text-[var(--review-pine)] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#a77823]"
      >
        Réessayer
      </button>
    </div>
  )
}

const MONTHS = [
  "janv.", "févr.", "mars", "avr.", "mai", "juin",
  "juil.", "août", "sept.", "oct.", "nov.", "déc.",
]

function effectiveDateLabel(value: string | null): string {
  if (value === null) return "Non renseigné"
  const match = /^([0-9]{4})-([0-9]{2})-([0-9]{2})$/.exec(value)
  if (!match) return "Indisponible"
  const month = MONTHS[Number(match[2]) - 1]
  if (month === undefined) return "Indisponible"
  return `${Number(match[3])} ${month} ${match[1]}`
}

function regimeLabel(value: string): string {
  if (value === "NORMAL") return "Système normal"
  if (value === "SMT") return "Système minimal de trésorerie (SMT)"
  return "Indisponible"
}

export function TenantCountryCard() {
  const state = useSettingsState()
  const data = state.data
  const country = data ? activeCountryCode(data.country_code) : null
  const facts: Array<{ label: string; value: React.ReactNode }> = data
    ? [
        {
          label: "Pays",
          value: country ? (
            <>
              {countryName(country)} <span className="font-medium text-[var(--review-dim)]">· {country}</span>
            </>
          ) : (
            "Indisponible"
          ),
        },
        { label: "Identifiant du tenant", value: data.tenant_id },
        { label: "Pack pays", value: data.country_pack_id ?? "Non renseigné" },
        { label: "Régime", value: regimeLabel(data.accounting_regime) },
        {
          label: "Prise d'effet du pack",
          value: effectiveDateLabel(data.country_pack_effective_from),
        },
        {
          label: "Confirmation expert",
          value:
            data.expert_confirmation_status === "CONFIRMED" ? (
              <span className="inline-flex items-center gap-1 rounded-full bg-[var(--review-green-bg)] px-2.5 py-0.5 text-xs font-bold text-[var(--review-green-ink)]">
                <Check className="size-3.5" aria-hidden />
                Confirmée
              </span>
            ) : data.expert_confirmation_status === "PENDING" ? (
              <span className="inline-flex items-center gap-1 rounded-full bg-[var(--review-amber-bg)] px-2.5 py-0.5 text-xs font-bold text-[var(--review-gold-ink)]">
                <Clock3 className="size-3.5" aria-hidden />
                En attente
              </span>
            ) : (
              "Indisponible"
            ),
        },
      ]
    : []
  return (
    <section aria-labelledby="tenant-country-heading" className={cardClass}>
      <CardHeader
        headingId="tenant-country-heading"
        icon={<Building2 className="size-5" aria-hidden />}
        title="Tenant et pays"
        subtitle="Périmètre comptable associé au jeton de connexion"
        chip={<NeutralChip>Lecture seule</NeutralChip>}
      />
      {data ? (
        <dl className="mt-4 grid grid-cols-1 gap-x-6 gap-y-4 border-t border-[var(--review-rule)] px-5 py-4 min-[360px]:grid-cols-2 sm:px-6 lg:grid-cols-6">
          {facts.map((fact) => (
            <div key={fact.label} className="min-w-0">
              <dt className="text-xs text-[var(--review-dim)]">{fact.label}</dt>
              <dd className="mt-1 text-sm font-bold [overflow-wrap:anywhere]">{fact.value}</dd>
            </div>
          ))}
        </dl>
      ) : (
        <div className="px-5 py-4 sm:px-6">
          <StateMessage state={state} subject="le périmètre du tenant" />
        </div>
      )}
    </section>
  )
}

function HitlReminder() {
  return (
    <p className="flex items-start gap-2 rounded-lg bg-[#faf6f2] px-3.5 py-3 text-[13px] text-[var(--review-dim)]">
      <Info className="mt-0.5 size-4 flex-none" aria-hidden />
      <span>{HITL_REMINDER}</span>
    </p>
  )
}

function ReadOnlyValues({ settings }: { settings: Settings }) {
  const values: Array<{ label: string; value: string }> = [
    { label: "Fenêtre de rapprochement", value: savedValueLabel("reconciliationDateWindowDays", settings) },
    {
      label: "Seuil de montant TTC",
      value:
        settings.hitl_amount_threshold_xof === "0"
          ? "0 XOF (seuil désactivé)"
          : savedValueLabel("hitlAmountThresholdXof", settings),
    },
    { label: "Seuil de confiance", value: savedValueLabel("hitlConfidenceThresholdBp", settings) },
  ]
  return (
    <div className="space-y-5">
      <div>
        <h3 className="review-title text-[21px]">Rapprochement</h3>
        <p className="mt-1 text-[13px] text-[var(--review-dim)]">
          Écart de dates maximal pour chercher une écriture correspondante.
        </p>
      </div>
      <div>
        <h3 className="review-title text-[21px]">Validation humaine (HITL)</h3>
        <p className="mt-1 text-[13px] text-[var(--review-dim)]">
          Seuils de montant et de confiance pour la revue des propositions.
        </p>
      </div>
      <dl className="grid grid-cols-1 gap-4 min-[360px]:grid-cols-2 sm:grid-cols-3">
        {values.map((item) => (
          <div key={item.label} className="min-w-0">
            <dt className="text-xs font-bold text-[var(--review-dim)]">{item.label}</dt>
            <dd className="mt-1 text-[15px] font-bold tabular-nums [overflow-wrap:anywhere]">
              {item.value}
            </dd>
          </div>
        ))}
      </dl>
      <HitlReminder />
      <p className="text-[13px] text-[var(--review-dim)]">
        Lecture seule : seul le droit settings (ou un jeton admin) peut
        modifier ces paramètres.
      </p>
    </div>
  )
}

type SaveStatus =
  | { kind: "saved" }
  | { kind: "saved-dirty" }
  | { kind: "error"; message: string }
  | null


// PATCH en vol, partagé entre instances de l'éditeur : clé tenant +
// version de session. Un remontage (aller-retour de route) retrouve
// l'envoi en cours et ne peut pas en lancer un second ; un changement
// de session a sa propre clé et n'est pas bloqué par l'ancien envoi.
const pendingPatches = new Set<string>()
const pendingListeners = new Set<() => void>()

function patchKey(tenantId: string, sessionVersion: number): string {
  return `${tenantId}:${sessionVersion}`
}

function subscribePending(listener: () => void): () => void {
  pendingListeners.add(listener)
  return () => pendingListeners.delete(listener)
}

function notifyPending() {
  for (const listener of pendingListeners) listener()
}

function acquirePatch(key: string): boolean {
  if (pendingPatches.has(key)) return false
  pendingPatches.add(key)
  notifyPending()
  return true
}

function releasePatch(key: string) {
  if (pendingPatches.delete(key)) notifyPending()
}

function usePatchPending(tenantId: string): boolean {
  const sessionVersion = getSessionVersion()
  return useSyncExternalStore(subscribePending, () =>
    pendingPatches.has(patchKey(tenantId, sessionVersion)),
  )
}

function SettingsEditor({ settings, tenantId }: { settings: Settings; tenantId: string }) {
  const queryClient = useQueryClient()
  // Dernière valeur confirmée par l'API, distincte du brouillon.
  const [confirmed, setConfirmed] = useState<Settings>(settings)
  const [draft, setDraft] = useState<TenantSettingsForm>(() => groupedForm(settings))
  const [attempted, setAttempted] = useState(false)
  const pending = usePatchPending(tenantId)
  const [status, setStatus] = useState<SaveStatus>(null)
  // Dernières valeurs serveur déjà intégrées au formulaire : une
  // relecture (GET ultérieur, réponse PATCH reçue après remontage)
  // qui les change resynchronise la référence enregistrée.
  const settingsKey = JSON.stringify(canonicalValues(settings))
  const [seenSettingsKey, setSeenSettingsKey] = useState(settingsKey)
  // Réponse de notre propre PATCH : quand le cache la propage en
  // prop, ce n'est pas une relecture externe — ne pas effacer la
  // confirmation locale ni refusionner le brouillon (déjà fait).
  const [ownPatchKey, setOwnPatchKey] = useState<string | null>(null)
  if (settingsKey !== seenSettingsKey) {
    setSeenSettingsKey(settingsKey)
    if (settingsKey === ownPatchKey) {
      setConfirmed(settings)
    } else {
      const previousCanonical = canonicalValues(confirmed)
      const nextCanonical = canonicalValues(settings)
      setConfirmed(settings)
      // Champs non modifiés (égaux à l'ancienne référence) : adoptent la
      // relecture. Brouillon en cours : conservé tel quel.
      setDraft((current) => {
        const merged = { ...current }
        for (const field of FIELD_ORDER) {
          if (normalizeGroupedInteger(current[field]) === previousCanonical[field])
            merged[field] = formatGroupedInteger(nextCanonical[field])
        }
        return merged
      })
      // Une relecture n'est pas un nouvel enregistrement local.
      if (status?.kind === "saved" || status?.kind === "saved-dirty") setStatus(null)
    }
  }
  const mountedRef = useRef(true)
  const draftRef = useRef(draft)
  const tenantRef = useRef(tenantId)
  useEffect(() => {
    draftRef.current = draft
    tenantRef.current = tenantId
  })

  useEffect(() => {
    mountedRef.current = true
    return () => {
      mountedRef.current = false
    }
  }, [])

  const validation = validateSettingsForm(draft)
  const confirmedCanonical = canonicalValues(confirmed)
  const dirtyFields = FIELD_ORDER.filter(
    (field) => normalizeGroupedInteger(draft[field]) !== confirmedCanonical[field],
  )
  const dirtyCount = dirtyFields.length

  function edit(field: FieldName, value: string) {
    setDraft((current) => ({ ...current, [field]: value }))
    if (!pending && status?.kind === "error") setStatus(null)
    if (!pending && status?.kind === "saved") setStatus(null)
  }

  function cancel() {
    setDraft(groupedForm(confirmed))
    setAttempted(false)
    setStatus(null)
  }

  async function submit(event: React.FormEvent) {
    event.preventDefault()
    // Garde synchrone partagée : un second envoi (clic ou clavier),
    // y compris depuis une instance remontée, ne part jamais pendant
    // qu'un PATCH du même tenant/session est en vol ; la saisie du
    // brouillon reste possible.
    if (pendingPatches.has(patchKey(tenantId, getSessionVersion()))) return
    setAttempted(true)
    if (!validation.ok) {
      const firstInvalid = FIELD_ORDER.find(
        (field) => !validation.ok && validation.errors[field] !== undefined,
      )
      if (firstInvalid)
        document.getElementById(`settings-${firstInvalid}`)?.focus()
      return
    }
    const changed = FIELD_ORDER.filter(
      (field) =>
        normalizeGroupedInteger(draft[field]) !== confirmedCanonical[field],
    )
    if (changed.length === 0) return
    const body: SettingsPatchBody = {}
    for (const field of changed) {
      const key = PATCH_KEYS[field]
      ;(body as Record<string, unknown>)[key] = validation.body[key]
    }
    const submittedCanonical = Object.fromEntries(
      FIELD_ORDER.map((field) => [field, normalizeGroupedInteger(draft[field])]),
    ) as Record<FieldName, string | null>
    const sessionVersion = getSessionVersion()
    const submittedTenant = tenantId
    const key = patchKey(submittedTenant, sessionVersion)
    if (!acquirePatch(key)) return
    setStatus(null)
    const stillCurrent = () =>
      mountedRef.current &&
      getSessionVersion() === sessionVersion &&
      tenantRef.current === submittedTenant
    try {
      const next = await callApi(
        api().PATCH("/tenants/{tenant_id}/settings", {
          params: { path: { tenant_id: submittedTenant } },
          body,
        }),
      )
      // Garde stricte de session : après changement de jeton/URL, la
      // réponse ancienne ne touche ni cache ni formulaire.
      if (getSessionVersion() !== sessionVersion || next.tenant_id !== submittedTenant)
        return
      // Annuler une lecture en vol partie avant le PATCH : son
      // résultat périmé ne doit pas écraser la réponse dans le cache.
      await queryClient.cancelQueries({
        queryKey: tenantSettingsKey(submittedTenant, sessionVersion),
      })
      if (getSessionVersion() !== sessionVersion) return
      // Cache d'abord, même éditeur démonté (aller-retour de route) :
      // la relecture alignera la nouvelle instance.
      setOwnPatchKey(JSON.stringify(canonicalValues(next)))
      queryClient.setQueryData(tenantSettingsKey(submittedTenant, sessionVersion), next)
      void queryClient.invalidateQueries({
        queryKey: ["tenant", submittedTenant, "reconciliation"],
      })
      // Confirmation locale seulement si cet éditeur est toujours là.
      if (!stillCurrent()) return
      setConfirmed(next)
      const nextCanonical = canonicalValues(next)
      const currentDraft = draftRef.current
      const stillDirty = FIELD_ORDER.some(
        (field) => normalizeGroupedInteger(currentDraft[field]) !== nextCanonical[field],
      )
      // Les champs non retouchés pendant l'attente adoptent la
      // réponse serveur ; une saisie plus récente est conservée.
      setDraft((current) => {
        const merged = { ...current }
        for (const field of FIELD_ORDER) {
          if (normalizeGroupedInteger(current[field]) === submittedCanonical[field])
            merged[field] = formatGroupedInteger(nextCanonical[field])
        }
        return merged
      })
      setAttempted(false)
      setStatus(stillDirty ? { kind: "saved-dirty" } : { kind: "saved" })
    } catch (error) {
      if (!stillCurrent()) return
      setStatus({
        kind: "error",
        message: `Enregistrement impossible : ${
          error instanceof Error ? error.message : "erreur inconnue"
        }. Vos modifications sont conservées.`,
      })
    } finally {
      releasePatch(key)
    }
  }

  function renderField(field: FieldName) {
    const config = {
      reconciliationDateWindowDays: {
        label: "Fenêtre de rapprochement",
        unit: "jours",
        help: "Entier de 0 à 365 jours.",
        align: "text-right",
      },
      hitlAmountThresholdXof: {
        label: "Seuil de montant TTC",
        unit: "XOF",
        help: "Saisissez 0 pour désactiver uniquement ce seuil.",
        align: "text-left",
      },
      hitlConfidenceThresholdBp: {
        label: "Seuil de confiance",
        unit: "bp",
        help: confidenceHelp(draft.hitlConfidenceThresholdBp),
        align: "text-left",
      },
    }[field]
    const error = attempted && !validation.ok ? validation.errors[field] : undefined
    const modified = dirtyFields.includes(field)
    const inputId = `settings-${field}`
    const helpId = `${inputId}-help`
    const errorId = `${inputId}-error`
    const savedId = `${inputId}-saved`
    const describedBy = [helpId, modified ? savedId : null, error ? errorId : null]
      .filter(Boolean)
      .join(" ")
    return (
      <div key={field} className="min-w-0">
        <div className="flex flex-wrap items-center gap-x-2.5 gap-y-1">
          <label htmlFor={inputId} className="text-[13px] font-bold">
            {config.label}
          </label>
          {modified ? (
            <span
              id={savedId}
              className="rounded-full bg-[var(--review-amber-bg)] px-2.5 py-0.5 text-[11.5px] font-bold text-[var(--review-gold-ink)]"
            >
              Valeur enregistrée : {savedValueLabel(field, confirmed)}
            </span>
          ) : null}
        </div>
        <div
          className={cn(
            "mt-1.5 flex min-w-0 overflow-hidden rounded-lg border bg-white focus-within:outline-2 focus-within:outline-offset-2 focus-within:outline-[#a77823]",
            error
              ? "border-[var(--review-red)]"
              : modified
                ? "border-[#c9a24b] bg-[#fffaf0]"
                : "border-[#ddd3ca]",
          )}
        >
          <input
            id={inputId}
            type="text"
            inputMode="numeric"
            autoComplete="off"
            value={draft[field]}
            aria-invalid={Boolean(error)}
            aria-describedby={describedBy}
            onChange={(event) => edit(field, event.target.value)}
            className={cn(
              "min-w-0 flex-1 bg-transparent px-3.5 py-2.5 font-semibold tabular-nums outline-none",
              config.align,
              draft[field].length > 22
                ? "text-[12px]"
                : draft[field].length > 18
                  ? "text-[13px]"
                  : "text-[15px]",
            )}
          />
          <span
            aria-hidden
            className="grid flex-none place-items-center border-l border-[#e7ded4] bg-[#faf6f2] px-3 text-[13px] text-[var(--review-dim)]"
          >
            {config.unit}
          </span>
        </div>
        <p id={helpId} className="mt-1.5 text-xs text-[var(--review-dim)]">
          {config.help}
        </p>
        {error ? (
          <p id={errorId} role="alert" className="mt-1 text-xs font-semibold text-[var(--review-red)]">
            {error}
          </p>
        ) : null}
      </div>
    )
  }

  const footerMessage = pending ? (
    <span className="inline-flex items-center gap-2 font-semibold">
      <Clock3 className="size-4 flex-none" aria-hidden />
      Enregistrement…
    </span>
  ) : status?.kind === "error" ? (
    <span role="alert" className="inline-flex items-start gap-2 font-semibold text-[var(--review-red)]">
      <TriangleAlert className="mt-0.5 size-4 flex-none" aria-hidden />
      {status.message}
    </span>
  ) : dirtyCount > 0 ? (
    <span className="inline-flex items-start gap-2 font-semibold">
      <Clock3 className="mt-0.5 size-4 flex-none" aria-hidden />
      {status?.kind === "saved-dirty"
        ? "Réglages enregistrés. Vos modifications plus récentes ne sont pas encore enregistrées."
        : `${dirtyCount} modification${dirtyCount > 1 ? "s" : ""} non enregistrée${dirtyCount > 1 ? "s" : ""}`}
    </span>
  ) : status !== null ? (
    <span className="inline-flex items-center gap-2 font-semibold text-[var(--review-green-ink)]">
      <Check className="size-4 flex-none" aria-hidden />
      Réglages enregistrés.
    </span>
  ) : null

  return (
    <form onSubmit={(event) => void submit(event)} noValidate className="flex flex-1 flex-col">
      <div className="space-y-5">
        <section aria-labelledby="settings-reconciliation-heading">
          <h3 id="settings-reconciliation-heading" className="review-title text-[21px]">
            Rapprochement
          </h3>
          <p className="mt-1 text-[13px] text-[var(--review-dim)]">
            Écart de dates maximal pour chercher une écriture correspondante.
          </p>
          <div className="mt-3.5 sm:max-w-[260px]">
            {renderField("reconciliationDateWindowDays")}
          </div>
        </section>
        <section
          aria-labelledby="settings-hitl-heading"
          className="border-t border-[var(--review-rule)] pt-5"
        >
          <h3 id="settings-hitl-heading" className="review-title text-[21px]">
            Validation humaine (HITL)
          </h3>
          <p className="mt-1 text-[13px] text-[var(--review-dim)]">
            Seuils de montant et de confiance pour la revue des propositions.
          </p>
          <div className="mt-3.5 grid grid-cols-1 gap-5 sm:grid-cols-2">
            {renderField("hitlAmountThresholdXof")}
            {renderField("hitlConfidenceThresholdBp")}
          </div>
        </section>
        <HitlReminder />
      </div>
      <div className="mt-5 flex flex-col gap-3 border-t border-[var(--review-rule)] pt-4 sm:flex-row sm:flex-wrap sm:items-center sm:gap-x-4">
        <p role="status" aria-live="polite" className="min-w-0 text-[13px] sm:flex-1">
          {footerMessage}
        </p>
        <div className="flex flex-wrap items-center justify-end gap-x-2 gap-y-2">
        {dirtyCount > 0 ? (
          <button
            type="button"
            onClick={cancel}
            className="rounded-lg px-3 py-2.5 text-sm font-semibold text-[var(--review-pine)] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#a77823]"
          >
            Annuler
          </button>
        ) : null}
        <button
          type="submit"
          disabled={dirtyCount === 0 || pending}
          className="rounded-lg bg-[var(--review-pine)] px-5 py-2.5 text-sm font-bold text-white focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#a77823] disabled:bg-[#efe9e3] disabled:text-[var(--review-soft)]"
        >
          {pending ? "Enregistrement…" : "Enregistrer les réglages"}
        </button>
        </div>
      </div>
    </form>
  )
}

export function TenantSettingsCard() {
  const state = useSettingsState()
  const canEdit = state.tenant.scopes.includes("admin") || state.tenant.scopes.includes("settings")
  return (
    <section aria-labelledby="tenant-settings-heading" className={cn(cardClass, "flex flex-col")}>
      <CardHeader
        headingId="tenant-settings-heading"
        icon={<SlidersHorizontal className="size-5" aria-hidden />}
        title="Paramètres du tenant"
        subtitle="Réglages appliqués à l'ensemble du tenant"
        chip={
          state.data ? (
            <NeutralChip>{canEdit ? "Modification autorisée" : "Lecture seule"}</NeutralChip>
          ) : undefined
        }
      />
      <div className="flex flex-1 flex-col px-5 py-5 sm:px-6">
        {state.data && state.tenant.tenantId !== null ? (
          canEdit ? (
            <SettingsEditor
              key={`${state.tenant.tenantId}:${getSessionVersion()}`}
              settings={state.data}
              tenantId={state.tenant.tenantId}
            />
          ) : (
            <ReadOnlyValues settings={state.data} />
          )
        ) : (
          <div className="space-y-5">
            <StateMessage state={state} subject="les paramètres du tenant" />
            <HitlReminder />
          </div>
        )}
      </div>
    </section>
  )
}

export default function TenantSettingsPanel() {
  return (
    <div className="space-y-[18px]">
      <TenantCountryCard />
      <TenantSettingsCard />
    </div>
  )
}
