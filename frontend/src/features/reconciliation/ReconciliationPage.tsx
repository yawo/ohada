import { useState } from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { Link } from "react-router-dom"
import { api, callApi } from "@/api/client"
import { useTenant } from "@/api/tenant"
import type { components } from "@/api/schema.d.ts"
import { Button } from "@/components/ui/button"
import { formatXof } from "@/lib/money"
import { loadTenantSettings, tenantSettingsKey } from "../settings/settingsQuery"
import { loadFinancialAccounts } from "./accounts"
import { ruleLabel, scoreToPercent } from "./rules"
import { validateFeeAmount } from "./split"

type Line = components["schemas"]["StatementLineView"]
type Account = components["schemas"]["FinancialAccountView"]
type Action = { kind: "match"; suggestionId: string } | { kind: "ignore" } | { kind: "split"; feeAmount: string }
const statusLabels: Record<Line["match_status"], string> = {
  UNMATCHED: "À rapprocher", SUGGESTED: "Suggestion", MATCHED: "Rapprochée", IGNORED: "Ignorée",
}

function LineActions({ tenantId, line, account, canWrite }: { tenantId: string; line: Line; account: Account; canWrite: boolean }) {
  const queryClient = useQueryClient()
  const [fee, setFee] = useState("")
  const [feeError, setFeeError] = useState<string | null>(null)
  const [notice, setNotice] = useState<string | null>(null)
  const rootKey = ["tenant", tenantId, "reconciliation"] as const
  const open = line.match_status === "UNMATCHED" || line.match_status === "SUGGESTED"
  const suggestions = useQuery({
    queryKey: [...rootKey, "suggestions", line.id], enabled: open, retry: false,
    queryFn: ({ signal }) => callApi(api().GET("/tenants/{tenant_id}/match-suggestions", {
      params: { path: { tenant_id: tenantId }, query: { statement_line_id: line.id } }, signal,
    })),
  })
  const action = useMutation({
    mutationFn: async (change: Action) => {
      const client = api()
      const params = { path: { tenant_id: tenantId, line_id: line.id } }
      if (change.kind === "match") {
        await callApi(client.POST("/tenants/{tenant_id}/statement-lines/{line_id}/match", { params, body: { suggestion_id: change.suggestionId } }))
      } else if (change.kind === "ignore") {
        await callApi(client.POST("/tenants/{tenant_id}/statement-lines/{line_id}/ignore", { params, body: {} }))
      } else {
        await callApi(client.POST("/tenants/{tenant_id}/statement-lines/{line_id}/split", { params, body: { fee_amount: change.feeAmount } }))
      }
    },
    onSuccess: async (_, change) => {
      await queryClient.invalidateQueries({ queryKey: rootKey })
      setNotice(change.kind === "match" ? "Ligne rapprochée." : change.kind === "ignore" ? "Ligne ignorée." : "Frais séparés du principal.")
      if (change.kind === "split") setFee("")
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
        {account.kind === "MOBILE_MONEY" && !line.is_fee && <form className="space-y-2" onSubmit={(event) => {
          event.preventDefault()
          if (action.isPending) return
          const result = validateFeeAmount(line.amount_xof, fee)
          setFeeError(result.ok ? null : result.error)
          if (result.ok) apply({ kind: "split", feeAmount: result.feeAmount })
        }}>
          <label className="grid gap-1 text-sm"><span>Frais Mobile Money (XOF)</span>
            <input className="w-full rounded-md border px-3 py-2" inputMode="numeric" value={fee} aria-invalid={Boolean(feeError)} onChange={(event) => { setFee(event.target.value); setFeeError(null) }} />
          </label>
          <p className="text-xs text-muted-foreground">Le principal (55x) et les frais (6317) restent en deux lignes.</p>
          {feeError && <p role="alert" className="text-sm text-destructive">{feeError}</p>}
          <Button type="submit" size="sm" variant="outline" disabled={action.isPending || !fee.trim()}>Séparer les frais</Button>
        </form>}
        <Button type="button" size="sm" variant="ghost" disabled={action.isPending} onClick={() => apply({ kind: "ignore" })}>Ignorer cette ligne</Button>
      </div> : <p className="text-sm text-muted-foreground">Lecture seule : les actions demandent le scope hitl.</p>}
    </> : <p className="text-sm">{statusLabels[line.match_status]}{line.matched_entry_id && <span className="block break-all text-muted-foreground">Écriture {line.matched_entry_id}</span>}</p>}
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
          {activeLine ? <LineActions key={activeLine.id} tenantId={tenantId} line={activeLine} account={account} canWrite={canWrite} /> : <p className="text-sm text-muted-foreground">Choisissez une ligne du relevé.</p>}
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
