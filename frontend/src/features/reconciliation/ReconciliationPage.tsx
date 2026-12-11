import { useState } from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { Link } from "react-router-dom"
import Decimal from "decimal.js"
import { api, callApi } from "@/api/client"
import { useTenant } from "@/api/tenant"
import type { components } from "@/api/schema.d.ts"
import { Button } from "@/components/ui/button"
import { formatXof, parseXof } from "@/lib/money"
import { loadTenantSettings, tenantSettingsKey } from "../settings/settingsQuery"
import { loadFinancialAccounts } from "./accounts"
import { allocateStatementLine, loadStatementLineAllocations, validateAllocations } from "./allocations"
import { ruleLabel, scoreToPercent } from "./rules"

type Line = components["schemas"]["StatementLineView"]
type Action = { kind: "match"; suggestionId: string } | { kind: "ignore" } | { kind: "allocate"; allocations: Array<{ entry_id: string; amount_xof: string }> }
const statusLabels: Record<Line["match_status"], string> = {
  UNMATCHED: "À rapprocher", SUGGESTED: "Suggestion", MATCHED: "Rapprochée", IGNORED: "Ignorée",
}

function LineActions({ tenantId, line, canWrite }: { tenantId: string; line: Line; canWrite: boolean }) {
  const queryClient = useQueryClient()
  const [amounts, setAmounts] = useState<Record<string, string>>({})
  const [allocError, setAllocError] = useState<string | null>(null)
  const [notice, setNotice] = useState<string | null>(null)
  const rootKey = ["tenant", tenantId, "reconciliation"] as const
  const open = line.match_status === "UNMATCHED" || line.match_status === "SUGGESTED"
  const suggestions = useQuery({
    queryKey: [...rootKey, "suggestions", line.id], enabled: open, retry: false,
    queryFn: ({ signal }) => callApi(api().GET("/tenants/{tenant_id}/match-suggestions", {
      params: { path: { tenant_id: tenantId }, query: { statement_line_id: line.id } }, signal,
    })),
  })
  const allocations = useQuery({
    queryKey: [...rootKey, "allocations", line.id], enabled: line.match_status === "MATCHED", retry: false,
    queryFn: ({ signal }) => loadStatementLineAllocations(tenantId, line.id, signal),
  })
  // Total saisi, pour guider la saisie vers la somme exacte de la ligne.
  let enteredTotal: string | null = null
  try {
    const total = Object.values(amounts).reduce((sum, value) => {
      const trimmed = value.trim()
      return trimmed === "" ? sum : sum.plus(parseXof(trimmed))
    }, new Decimal(0))
    enteredTotal = formatXof(total)
  } catch {
    enteredTotal = null
  }
  const action = useMutation({
    mutationFn: async (change: Action) => {
      const client = api()
      const params = { path: { tenant_id: tenantId, line_id: line.id } }
      if (change.kind === "match") {
        await callApi(client.POST("/tenants/{tenant_id}/statement-lines/{line_id}/match", { params, body: { suggestion_id: change.suggestionId } }))
      } else if (change.kind === "ignore") {
        await callApi(client.POST("/tenants/{tenant_id}/statement-lines/{line_id}/ignore", { params, body: {} }))
      } else {
        await allocateStatementLine(tenantId, line.id, change.allocations)
      }
    },
    onSuccess: async (_, change) => {
      await queryClient.invalidateQueries({ queryKey: rootKey })
      setNotice(change.kind === "match" ? "Ligne rapprochée." : change.kind === "ignore" ? "Ligne ignorée." : `Montant réparti sur ${change.allocations.length} écritures. Ligne importée inchangée.`)
      if (change.kind === "allocate") { setAmounts({}); setAllocError(null) }
    },
  })
  function apply(change: Action) {
    setNotice(null)
    action.mutate(change)
  }
  return <>
    <p className="break-words text-sm font-medium">{line.label} · {formatXof(line.amount_xof)}</p>
    {open ? <>
      {suggestions.isPending ? <p role="status">Chargement des suggestions…</p>
        : suggestions.isError ? <p role="alert" className="text-sm text-destructive">{suggestions.error.message}</p>
        : suggestions.data.suggestions.length === 0 ? <p className="text-sm text-muted-foreground">Aucune écriture comptabilisée proposée pour cette ligne.</p>
        : <ul className="space-y-2">
          {suggestions.data.suggestions.map((suggestion) => <li key={suggestion.id} className="flex flex-wrap items-center justify-between gap-2 rounded-md border p-3 text-sm">
            <div className="min-w-0"><p className="font-medium">{ruleLabel(suggestion.rule_applied)} · {scoreToPercent(suggestion.score)}</p>
              <p className="break-all text-xs text-muted-foreground">Écriture {suggestion.candidate_entry_id}</p></div>
            {canWrite && <Button type="button" size="sm" disabled={action.isPending} onClick={() => apply({ kind: "match", suggestionId: suggestion.id })}>Rapprocher</Button>}
          </li>)}
        </ul>}
      {canWrite ? <div className="space-y-3 border-t pt-3">
        {suggestions.data ? suggestions.data.suggestions.length < 2 ? <p className="text-sm text-muted-foreground">Répartir demande au moins deux écritures candidates.</p> : <form className="space-y-2" onSubmit={(event) => {
          event.preventDefault()
          if (action.isPending) return
          const inputs = suggestions.data.suggestions.map((suggestion) => ({ entryId: suggestion.candidate_entry_id, amount: amounts[suggestion.id] ?? "" }))
          const result = validateAllocations(line.amount_xof, inputs)
          setAllocError(result.ok ? null : result.error)
          if (result.ok) apply({ kind: "allocate", allocations: result.allocations })
        }}>
          <p className="text-sm font-medium">Répartir le montant (Split)</p>
          <p className="text-xs text-muted-foreground">Ventilez {formatXof(line.amount_xof)} sur plusieurs écritures. La ligne importée reste inchangée.</p>
          {suggestions.data.suggestions.map((suggestion) => <label key={suggestion.id} className="grid gap-1 text-sm">
            <span>{ruleLabel(suggestion.rule_applied)} · {scoreToPercent(suggestion.score)} <span className="block break-all text-xs text-muted-foreground">Écriture {suggestion.candidate_entry_id}</span></span>
            <input className="w-full rounded-md border px-3 py-2" inputMode="numeric" value={amounts[suggestion.id] ?? ""} aria-invalid={Boolean(allocError)} onChange={(event) => { setAmounts((current) => ({ ...current, [suggestion.id]: event.target.value })); setAllocError(null) }} />
          </label>)}
          <p className="text-xs text-muted-foreground">Total saisi : {enteredTotal ?? "—"} / {formatXof(line.amount_xof)}</p>
          {allocError && <p role="alert" className="text-sm text-destructive">{allocError}</p>}
          <Button type="submit" size="sm" variant="outline" disabled={action.isPending}>Répartir</Button>
        </form> : null}
        <Button type="button" size="sm" variant="ghost" disabled={action.isPending} onClick={() => apply({ kind: "ignore" })}>Ignorer cette ligne</Button>
      </div> : <p className="text-sm text-muted-foreground">Lecture seule : les actions demandent le scope hitl.</p>}
    </> : <div className="space-y-2">
      <p className="text-sm">{statusLabels[line.match_status]}{line.matched_entry_id && <span className="block break-all text-muted-foreground">Écriture {line.matched_entry_id}</span>}</p>
      {allocations.data && allocations.data.allocations.length > 1 && <div className="space-y-1">
        <p className="text-sm font-medium">Répartie sur {allocations.data.allocations.length} écritures :</p>
        <ul className="space-y-1 text-sm">
          {allocations.data.allocations.map((allocation) => <li key={allocation.entry_id} className="flex justify-between gap-2"><span className="break-all text-muted-foreground">Écriture {allocation.entry_id}</span><span className="tabular-nums">{formatXof(allocation.amount_xof)}</span></li>)}
        </ul>
        <p className="text-xs text-muted-foreground">Ligne importée : {formatXof(line.amount_xof)} (inchangée).</p>
      </div>}
    </div>}
    {action.isError && <p role="alert" className="text-sm text-destructive">{action.error.message}</p>}
    {notice && <p role="status" className="text-sm">{notice}</p>}
  </>
}

function Reconciliation({ tenantId, canWrite }: { tenantId: string; canWrite: boolean }) {
  const [accountId, setAccountId] = useState("")
  const [lineId, setLineId] = useState("")
  const rootKey = ["tenant", tenantId, "reconciliation"] as const
  const settings = useQuery({ queryKey: tenantSettingsKey(tenantId), retry: false, queryFn: ({ signal }) => loadTenantSettings(tenantId, signal) })
  const accounts = useQuery({ queryKey: [...rootKey, "accounts"], retry: false, queryFn: ({ signal }) => loadFinancialAccounts(tenantId, signal) })
  const account = accounts.data?.financial_accounts.find((item) => item.id === accountId) ?? accounts.data?.financial_accounts[0]
  const lines = useQuery({
    queryKey: [...rootKey, "lines", account?.id], enabled: Boolean(account), retry: false,
    queryFn: ({ signal }) => {
      if (!account) throw new Error("Sélectionnez un compte financier.")
      return callApi(api().GET("/tenants/{tenant_id}/financial-accounts/{financial_account_id}/statement-lines", { params: { path: { tenant_id: tenantId, financial_account_id: account.id } }, signal }))
    },
  })
  const activeLine = lines.data?.lines.find((line) => line.id === lineId)
  const days = settings.data?.reconciliation_date_window_days
  return <>
    <div className="flex flex-wrap items-end justify-between gap-3">
      <label className="grid gap-1 text-sm font-medium">Compte financier
        <select className="rounded-md border bg-background px-3 py-2" value={account?.id ?? ""} disabled={!account} onChange={(event) => { setAccountId(event.target.value); setLineId("") }}>
          {!account && <option value="">Aucun compte disponible</option>}
          {accounts.data?.financial_accounts.map((item) => <option key={item.id} value={item.id}>{item.label} ({item.ledger_account_code})</option>)}
        </select>
      </label>
      <p className="text-sm text-muted-foreground">Fenêtre du tenant : {days === undefined ? (settings.isError ? "indisponible" : "chargement…") : `${days} j`} · <Link className="underline" to="/settings">Réglages</Link></p>
    </div>
    {accounts.isPending ? <p role="status">Chargement des comptes…</p> : accounts.isError ? <p role="alert" className="text-destructive">{accounts.error.message}</p> : !account ? <p>Aucun compte financier pour ce tenant.</p> :
      <div className="grid gap-4 lg:grid-cols-[minmax(0,1.35fr)_minmax(0,1fr)]">
        <section className="min-w-0 rounded-lg border p-4 space-y-3" aria-labelledby="feed-title">
          <h2 id="feed-title" className="text-lg font-semibold">Lignes du relevé</h2>
          {lines.isPending ? <p role="status">Chargement du relevé…</p> : lines.isError ? <p role="alert" className="text-destructive">{lines.error.message}</p> : lines.data.lines.length === 0 ? <p>Aucune ligne pour ce compte.</p> :
            <ul className="max-h-[34rem] overflow-y-auto divide-y">
              {lines.data.lines.map((line) => <li key={line.id}><button type="button" aria-pressed={line.id === activeLine?.id} className="grid w-full gap-1 rounded px-2 py-3 text-left text-sm hover:bg-accent focus-visible:ring-2 aria-pressed:bg-accent sm:grid-cols-[6rem_minmax(0,1fr)_auto]" onClick={() => setLineId(line.id)}>
                <span className="tabular-nums text-muted-foreground">{line.value_date}</span><span className="min-w-0 break-words"><strong>{line.label}</strong><span className="block text-xs text-muted-foreground">{statusLabels[line.match_status]}{line.is_fee ? " · Frais Mobile Money" : ""}</span></span><span className="tabular-nums font-medium">{formatXof(line.amount_xof)}</span>
              </button></li>)}
            </ul>}
        </section>
        <section className="min-w-0 rounded-lg border p-4 space-y-3" aria-labelledby="suggestions-title">
          <h2 id="suggestions-title" className="text-lg font-semibold">Suggestions</h2>
          <p className="text-sm text-muted-foreground">Scores des règles de rapprochement.</p>
          {activeLine ? <LineActions key={activeLine.id} tenantId={tenantId} line={activeLine} canWrite={canWrite} /> : <p className="text-sm text-muted-foreground">Choisissez une ligne du relevé.</p>}
        </section>
      </div>}
  </>
}

export default function ReconciliationPage() {
  const tenant = useTenant()
  return <section className="space-y-4">
    <h1 className="text-2xl font-semibold">Rapprochement bancaire</h1>
    {tenant.tenantId ? <Reconciliation key={tenant.tenantId} tenantId={tenant.tenantId} canWrite={tenant.scopes.includes("hitl") || tenant.scopes.includes("admin")} />
      : tenant.isConfigured && tenant.isLoading ? <p role="status">Vérification de la connexion…</p>
      : <p className="text-sm">{tenant.error?.message ?? "Connectez l’API pour afficher les relevés."} <Link className="underline" to="/settings">Ouvrir les réglages</Link></p>}
  </section>
}
