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
import { allocateStatementLine, loadPostedEntries, loadStatementLineAllocations, validateAllocations } from "./allocations"
import { ruleLabel, scoreToPercent } from "./rules"
import type { JournalEntryView } from "../ledger/entries.ts"

type Line = components["schemas"]["StatementLineView"]
type Account = { kind: string; mm_operator?: string | null }
type Action = { kind: "match"; suggestionId: string } | { kind: "ignore" } | { kind: "allocate"; allocations: Array<{ entry_id: string; amount_xof: string }>; feeAmount?: string }
const statusLabels: Record<Line["match_status"], string> = {
  UNMATCHED: "À rapprocher", SUGGESTED: "Suggestion", MATCHED: "Rapprochée", IGNORED: "Ignorée",
}

// Libellé de l'opérateur Mobile Money pour le champ des frais.
const OPERATOR_LABELS: Record<string, string> = {
  WAVE: "Wave", ORANGE_MONEY: "Orange Money", MTN_MOMO: "MTN MoMo", MIXX_BY_YAS: "Mixx by Yas", FLOOZ: "Flooz", MOOV_MONEY: "Moov Money", OTHER: "Mobile Money",
}

function LineActions({ tenantId, line, account, canWrite }: { tenantId: string; line: Line; account?: Account; canWrite: boolean }) {
  const queryClient = useQueryClient()
  const [amounts, setAmounts] = useState<Record<string, string>>({})
  const [fee, setFee] = useState("")
  const [allocError, setAllocError] = useState<string | null>(null)
  const [notice, setNotice] = useState<string | null>(null)
  // Lignes ajoutees a la main (sans suggestion) : ecriture choisie dans la
  // liste des POSTED + montant saisi. `key` stable par ligne ajoutee.
  const [extraRows, setExtraRows] = useState<Array<{ key: string; entryId: string; amount: string }>>([])
  const [newEntryId, setNewEntryId] = useState("")
  const [rowCounter, setRowCounter] = useState(0)
  const rootKey = ["tenant", tenantId, "reconciliation"] as const
  const open = line.match_status === "UNMATCHED" || line.match_status === "SUGGESTED"
  // Saisie des frais : lignes Mobile Money uniquement, jamais sur une ligne
  // de frais elle-même (même porte que l'ancien bouton « Séparer les frais »).
  const isMobileMoney = account?.kind === "MOBILE_MONEY" && !line.is_fee
  const feeLabel = `Frais ${OPERATOR_LABELS[account?.mm_operator ?? ""] ?? "Mobile Money"} (XOF)`
  const suggestions = useQuery({
    queryKey: [...rootKey, "suggestions", line.id], enabled: open, retry: false,
    queryFn: ({ signal }) => callApi(api().GET("/tenants/{tenant_id}/match-suggestions", {
      params: { path: { tenant_id: tenantId }, query: { statement_line_id: line.id } }, signal,
    })),
  })
  const allocations = useQuery({
    queryKey: [...rootKey, "allocations", line.id], retry: false,
    queryFn: ({ signal }) => loadStatementLineAllocations(tenantId, line.id, signal),
  })
  // Ecritures POSTED choisies a la main : la repartition ne depend plus des
  // suggestions — une ligne Wave sans suggestion se repartit quand meme.
  const postedEntries = useQuery({
    queryKey: [...rootKey, "posted-entries"], enabled: open && canWrite, retry: false,
    queryFn: ({ signal }) => loadPostedEntries(tenantId, signal),
  })
  // Totaux saisis, pour guider la saisie vers la somme exacte : principal
  // saisi / principal attendu, frais, et principal + frais / montant
  // importe. Apres des frais deja separes (GET .../allocations, `fees_xof`),
  // le principal attendu est le montant de la ligne moins ces frais, pas le
  // montant complet. Les lignes ajoutees a la main comptent comme les
  // lignes suggerees.
  let enteredTotal: string | null = null
  let enteredFee: string | null = null
  let principalTarget: string | null = null
  let enteredGrandTotal: string | null = null
  let separatedFeesFormatted: string | null = null
  try {
    const lineAmount = parseXof(line.amount_xof)
    const separated = parseXof(allocations.data?.fees_xof ?? "0")
    const netLine = lineAmount.minus(separated)
    if (!separated.isZero()) separatedFeesFormatted = formatXof(separated)
    const total = [...Object.values(amounts), ...extraRows.map((row) => row.amount)].reduce((sum, value) => {
      const trimmed = value.trim()
      return trimmed === "" ? sum : sum.plus(parseXof(trimmed))
    }, new Decimal(0))
    enteredTotal = formatXof(total)
    const trimmedFee = fee.trim()
    if (trimmedFee !== "") {
      const feeAmount = parseXof(trimmedFee)
      enteredFee = formatXof(feeAmount)
      const signedFee = lineAmount.isNegative() ? feeAmount.negated() : feeAmount
      principalTarget = formatXof(netLine.minus(signedFee))
      enteredGrandTotal = formatXof(total.plus(signedFee).plus(separated))
    } else {
      principalTarget = formatXof(netLine)
      enteredGrandTotal = formatXof(total.plus(separated))
    }
  } catch {
    enteredTotal = null
    enteredFee = null
    principalTarget = null
    enteredGrandTotal = null
    separatedFeesFormatted = null
  }
  // Ecart entre le montant importe et la somme ventilee sur une ligne
  // rapprochee : par construction, c'est les frais Wave separes.
  let feePart: string | null = null
  if (allocations.data && allocations.data.allocations.length > 0) {
    try {
      const sum = allocations.data.allocations.reduce((acc, item) => acc.plus(parseXof(item.amount_xof)), new Decimal(0))
      const diff = parseXof(line.amount_xof).minus(sum)
      if (!diff.isZero()) feePart = formatXof(diff)
    } catch {
      feePart = null
    }
  }
  // Ecritures deja ventilees (suggerees ou ajoutees a la main) : le selecteur
  // d'ajout ne propose que les autres POSTED.
  const usedEntryIds = new Set([
    ...(suggestions.data?.suggestions.map((suggestion) => suggestion.candidate_entry_id) ?? []),
    ...extraRows.map((row) => row.entryId),
  ])
  const entryLabel = (entry: JournalEntryView) => `${entry.entry_date} · ${entry.description} · ${formatXof(entry.total_xof)}`
  const action = useMutation({
    mutationFn: async (change: Action) => {
      const client = api()
      const params = { path: { tenant_id: tenantId, line_id: line.id } }
      if (change.kind === "match") {
        await callApi(client.POST("/tenants/{tenant_id}/statement-lines/{line_id}/match", { params, body: { suggestion_id: change.suggestionId } }))
      } else if (change.kind === "ignore") {
        await callApi(client.POST("/tenants/{tenant_id}/statement-lines/{line_id}/ignore", { params, body: {} }))
      } else {
        await allocateStatementLine(tenantId, line.id, change.allocations, change.feeAmount)
      }
    },
    onSuccess: async (_, change) => {
      await queryClient.invalidateQueries({ queryKey: rootKey })
      setNotice(change.kind === "match" ? "Ligne rapprochée." : change.kind === "ignore" ? "Ligne ignorée." : change.allocations.length === 0 && change.feeAmount ? `Frais séparés (${formatXof(change.feeAmount)}). Le principal reste à rapprocher. Ligne importée inchangée.` : `Montant réparti sur ${change.allocations.length} écriture${change.allocations.length > 1 ? "s" : ""}${change.feeAmount ? ` + ${formatXof(change.feeAmount)} de frais` : ""}. Ligne importée inchangée.`)
      if (change.kind === "allocate") { setAmounts({}); setFee(""); setAllocError(null); setExtraRows([]); setNewEntryId("") }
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
        {suggestions.data ? <form className="space-y-2" onSubmit={(event) => {
          event.preventDefault()
          if (action.isPending) return
          const inputs = [
            ...suggestions.data.suggestions.map((suggestion) => ({ entryId: suggestion.candidate_entry_id, amount: amounts[suggestion.id] ?? "" })),
            ...extraRows.map((row) => ({ entryId: row.entryId, amount: row.amount })),
          ]
          const result = validateAllocations(line.amount_xof, inputs, isMobileMoney ? fee : "", allocations.data?.fees_xof ?? "0")
          setAllocError(result.ok ? null : result.error)
          if (result.ok) apply({ kind: "allocate", allocations: result.allocations, feeAmount: result.fee_amount })
        }}>
          <p className="text-sm font-medium">Répartir le montant (Split)</p>
          <p className="text-xs text-muted-foreground">Ventilez {formatXof(line.amount_xof)} sur plusieurs écritures. La ligne importée reste inchangée.</p>
          {suggestions.data.suggestions.length === 0 && <p className="text-xs text-muted-foreground">Aucune suggestion pour cette ligne : choisissez les écritures à ventiler.</p>}
          {suggestions.data.suggestions.map((suggestion) => <label key={suggestion.id} className="grid gap-1 text-sm">
            <span>{ruleLabel(suggestion.rule_applied)} · {scoreToPercent(suggestion.score)} <span className="block break-all text-xs text-muted-foreground">Écriture {suggestion.candidate_entry_id}</span></span>
            <input className="w-full rounded-md border px-3 py-2" inputMode="numeric" value={amounts[suggestion.id] ?? ""} aria-invalid={Boolean(allocError)} onChange={(event) => { setAmounts((current) => ({ ...current, [suggestion.id]: event.target.value })); setAllocError(null) }} />
          </label>)}
          {extraRows.map((row) => {
            const entry = postedEntries.data?.entries.find((item) => item.id === row.entryId)
            return <label key={row.key} className="grid gap-1 text-sm">
              <span>Écriture choisie <span className="block break-all text-xs text-muted-foreground">{entry ? entryLabel(entry) : `Écriture ${row.entryId}`}</span></span>
              <span className="flex gap-2">
                <input className="w-full rounded-md border px-3 py-2" inputMode="numeric" value={row.amount} aria-invalid={Boolean(allocError)} onChange={(event) => { setExtraRows((current) => current.map((item) => item.key === row.key ? { ...item, amount: event.target.value } : item)); setAllocError(null) }} />
                <Button type="button" size="sm" variant="ghost" onClick={() => setExtraRows((current) => current.filter((item) => item.key !== row.key))}>Retirer</Button>
              </span>
            </label>
          })}
          <label className="grid gap-1 text-sm">
            <span>Ajouter une écriture POSTED</span>
            <span className="flex gap-2">
              <select className="w-full rounded-md border bg-background px-3 py-2" value={newEntryId} disabled={postedEntries.isPending} onChange={(event) => setNewEntryId(event.target.value)}>
                <option value="">{postedEntries.isPending ? "Chargement des écritures…" : "Choisir une écriture"}</option>
                {postedEntries.data?.entries.filter((entry) => !usedEntryIds.has(entry.id)).map((entry) => <option key={entry.id} value={entry.id}>{entryLabel(entry)}</option>)}
              </select>
              <Button type="button" size="sm" variant="outline" disabled={newEntryId === "" || action.isPending} onClick={() => { setExtraRows((current) => [...current, { key: `row-${rowCounter}`, entryId: newEntryId, amount: "" }]); setRowCounter((current) => current + 1); setNewEntryId("") }}>Ajouter</Button>
            </span>
          </label>
          {postedEntries.isError && <p role="alert" className="text-sm text-destructive">{postedEntries.error.message}</p>}
          {isMobileMoney && separatedFeesFormatted !== null && <p className="text-xs text-muted-foreground">Frais déjà séparés : {separatedFeesFormatted} — le principal restant est de {principalTarget ?? "—"} ; une seconde séparation des frais est refusée.</p>}
          {isMobileMoney && separatedFeesFormatted === null && <><label className="grid gap-1 text-sm">
            <span>{feeLabel}</span>
            <input className="w-full rounded-md border px-3 py-2" inputMode="numeric" value={fee} aria-invalid={Boolean(allocError)} onChange={(event) => { setFee(event.target.value); setAllocError(null) }} />
          </label>
          <p className="text-xs text-muted-foreground">Le principal (55x) et les frais (6317) restent séparés : les frais créent une ligne à rapprocher. Principal + frais = montant importé.</p></>}
          <p className="text-xs text-muted-foreground">Principal saisi : {enteredTotal ?? "—"} / {principalTarget ?? "—"}{isMobileMoney && <> · Frais : {enteredFee ?? "—"}{separatedFeesFormatted !== null && <> · Déjà séparés : {separatedFeesFormatted}</>} · Total : {enteredGrandTotal ?? "—"} / {formatXof(line.amount_xof)}</>}</p>
          {allocError && <p role="alert" className="text-sm text-destructive">{allocError}</p>}
          <Button type="submit" size="sm" variant="outline" disabled={action.isPending}>Répartir</Button>
        </form> : null}
        <Button type="button" size="sm" variant="ghost" disabled={action.isPending} onClick={() => apply({ kind: "ignore" })}>Ignorer cette ligne</Button>
      </div> : <p className="text-sm text-muted-foreground">Lecture seule : les actions demandent le scope hitl.</p>}
    </> : <div className="space-y-2">
      <p className="text-sm">{statusLabels[line.match_status]}{line.matched_entry_id && <span className="block break-all text-muted-foreground">Écriture {line.matched_entry_id}</span>}</p>
      {allocations.data && allocations.data.allocations.length > 0 && <div className="space-y-1">
        <p className="text-sm font-medium">Répartie sur {allocations.data.allocations.length} écriture{allocations.data.allocations.length > 1 ? "s" : ""}{feePart ? " + frais" : ""} :</p>
        <ul className="space-y-1 text-sm">
          {allocations.data.allocations.map((allocation) => <li key={allocation.entry_id} className="flex justify-between gap-2"><span className="break-all text-muted-foreground">Écriture {allocation.entry_id}</span><span className="tabular-nums">{formatXof(allocation.amount_xof)}</span></li>)}
        </ul>
        {feePart && <p className="text-sm">dont frais Mobile Money : <span className="tabular-nums">{feePart}</span> (ligne de frais à rapprocher séparément).</p>}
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
