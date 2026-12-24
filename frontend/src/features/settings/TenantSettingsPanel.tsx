import { useState } from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { api, callApi } from "@/api/client"
import type { components } from "@/api/schema.d.ts"
import { useTenant } from "@/api/tenant"
import { Button } from "@/components/ui/button"
import { loadTenantSettings, tenantSettingsKey } from "./settingsQuery"
import { formatXof } from "@/lib/money"
import { validateSettingsForm, type TenantSettingsForm } from "./tenantSettings"

type Settings = components["schemas"]["TenantSettings"]
const fields: { name: keyof TenantSettingsForm; label: string; help: string }[] = [
  { name: "hitlAmountThresholdXof", label: "Seuil de montant TTC (XOF)", help: "0 désactive le seuil de montant." },
  { name: "hitlConfidenceThresholdBp", label: "Seuil de confiance (bp)", help: "Entier de 0 à 10 000. 8 500 bp = 85 %." },
  { name: "reconciliationDateWindowDays", label: "Fenêtre de rapprochement (jours)", help: "Entier de 0 à 365." },
]

function SettingsEditor({ settings }: { settings: Settings }) {
  const queryClient = useQueryClient()
  const [draft, setDraft] = useState<TenantSettingsForm | null>(null)
  const [submitted, setSubmitted] = useState(false)
  const values = draft ?? {
    hitlAmountThresholdXof: settings.hitl_amount_threshold_xof,
    hitlConfidenceThresholdBp: String(settings.hitl_confidence_threshold_bp),
    reconciliationDateWindowDays: String(settings.reconciliation_date_window_days),
  }
  const validation = validateSettingsForm(values)
  const save = useMutation({
    mutationFn: (body: components["schemas"]["TenantSettingsPatch"]) => callApi(api().PATCH("/tenants/{tenant_id}/settings", { params: { path: { tenant_id: settings.tenant_id } }, body })),
    onSuccess: (next) => {
      queryClient.setQueryData(tenantSettingsKey(settings.tenant_id), next)
      void queryClient.invalidateQueries({ queryKey: ["tenant", settings.tenant_id, "reconciliation"] })
      setDraft(null)
      setSubmitted(false)
    },
  })
  return <form className="space-y-4" onSubmit={(event) => {
    event.preventDefault()
    setSubmitted(true)
    if (validation.ok && draft && !save.isPending) save.mutate(validation.body)
  }}>
    <div className="grid gap-4 sm:grid-cols-3">
      {fields.map(({ name, label, help }) => {
        const error = submitted && !validation.ok ? validation.errors[name] : undefined
        return <label key={name} className="grid content-start gap-1.5 text-sm">
          <span className="font-medium">{label}</span>
          <input className="w-full rounded-md border bg-background px-3 py-2" inputMode="numeric" value={values[name]} disabled={save.isPending} aria-invalid={Boolean(error)} aria-describedby={`${name}-help`} onChange={(event) => {
            if (save.isSuccess || save.isError) save.reset()
            setDraft({ ...values, [name]: event.target.value })
          }} />
          <span id={`${name}-help`} className={error ? "text-destructive" : "text-muted-foreground"}>{error ?? help}</span>
        </label>
      })}
    </div>
    <Button type="submit" disabled={!draft || save.isPending}>{save.isPending ? "Enregistrement…" : "Enregistrer les seuils"}</Button>
    {save.isError && <p role="alert" className="text-sm text-destructive">{save.error.message}</p>}
    {save.isSuccess && <p role="status" className="text-sm">Seuils enregistrés.</p>}
  </form>
}

export default function TenantSettingsPanel() {
  const tenant = useTenant()
  const tenantId = tenant.tenantId ?? ""
  const settings = useQuery({ queryKey: tenantSettingsKey(tenantId), enabled: Boolean(tenant.tenantId), retry: false, queryFn: ({ signal }) => loadTenantSettings(tenantId, signal) })
  return <section aria-labelledby="tenant-settings-heading" className="space-y-3 rounded-lg border p-4">
    <h2 id="tenant-settings-heading" className="text-lg font-semibold">Seuils et rapprochement</h2>
    {!tenant.tenantId ? <p className="text-sm text-muted-foreground">Connectez l’API pour charger les réglages du tenant.</p>
      : settings.isPending ? <p role="status">Chargement des réglages…</p>
      : settings.isError ? <p role="alert" className="text-destructive">{settings.error.message}</p>
      : <>
        <p className="text-sm">Pays : <strong>{{ CI: "Côte d’Ivoire", TG: "Togo", SN: "Sénégal (brouillon, hors production)" }[settings.data.country_code]}</strong>
          {" · Pack : "}<strong>{settings.data.country_pack_id ?? "—"}</strong>
          {" · Régime : "}<strong>{settings.data.accounting_regime}</strong>
          {" · Effet : "}<strong>{settings.data.country_pack_effective_from ?? "—"}</strong>
          {" · Confirmation expert : "}<strong>{settings.data.expert_confirmation_status === "CONFIRMED" ? "confirmée" : "en attente"}</strong>
        </p>
        {tenant.scopes.includes("admin") ? <SettingsEditor key={tenantId} settings={settings.data} /> : <>
          <dl className="grid gap-3 text-sm sm:grid-cols-3">
            <div><dt>{fields[0].label}</dt><dd className="font-semibold">{settings.data.hitl_amount_threshold_xof === "0" ? "Désactivé" : formatXof(settings.data.hitl_amount_threshold_xof)}</dd></div>
            <div><dt>{fields[1].label}</dt><dd className="font-semibold">{settings.data.hitl_confidence_threshold_bp} bp</dd></div>
            <div><dt>{fields[2].label}</dt><dd className="font-semibold">{settings.data.reconciliation_date_window_days} j</dd></div>
          </dl>
          <p className="text-sm text-muted-foreground">Seul le rôle admin peut modifier les seuils.</p>
        </>}
      </>}
  </section>
}
