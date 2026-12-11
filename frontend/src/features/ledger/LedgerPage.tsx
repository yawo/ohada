// Écran ledger (FRONTEND.md §5.A, issue #64) : grille virtualisée des
// écritures, filtres (serveur : statut / journal / dates ; page chargée :
// compte / tiers / montant), détail d'une écriture, saisie d'écriture et
// extourne. Immuabilité : aucune écriture n'est modifiable ou
// supprimable ici — une POSTED se corrige par extourne + remplacement
// (§6.5). Le frontend ne comptabilise jamais directement (§0.2 #10).

import { useMemo, useState } from "react"
import { useQuery, useQueryClient } from "@tanstack/react-query"
import Decimal from "decimal.js"
import { Link } from "react-router-dom"
import { Button } from "@/components/ui/button.tsx"
import { LedgerGrid } from "@/components/grid/LedgerGrid.tsx"
import { isApiError } from "@/api/client.ts"
import { useTenant } from "@/api/tenant.ts"
import { formatXof, parseXof } from "@/lib/money.ts"
import { loadAccounts, loadJournals, loadTaxRules, loadThirdParties } from "./catalogues.ts"
import { getJournalEntry, listJournalEntries, reverseEntry, type JournalEntryView, type ReversalResponse } from "./entries.ts"
import { EntryForm } from "./EntryForm.tsx"
import {
  applyEntryFilters,
  canReverseEntry,
  type DraftInput,
  type EntryStatus,
} from "./validation.ts"

const PAGE_SIZE = 100 // Plafond du serveur, la taille gouverne aussi les offsets.

function todayIso(): string {
  return new Date().toISOString().slice(0, 10)
}

function reversalReplacementDraft(entry: JournalEntryView): DraftInput {
  return {
    journal_code: entry.journal_code,
    entry_date: todayIso(),
    description: `Remplacement de l'écriture ${entry.id.slice(0, 8)} (extournée)`,
    lines: entry.lines.map((line) => ({
      account_code: line.account_code,
      side: line.debit !== "0" ? "DEBIT" : "CREDIT",
      amountRaw: line.debit !== "0" ? line.debit : line.credit,
      amount: parseXof(line.debit !== "0" ? line.debit : line.credit),
      line_role: line.line_role,
      third_party_id: line.third_party_id,
      label: line.label,
      tax_rule_id: line.tax_rule_id,
    })),
  }
}

function Ledger({ tenantId, canWrite }: { tenantId: string; canWrite: boolean }) {
  const queryClient = useQueryClient()

  const [statusFilter, setStatusFilter] = useState<EntryStatus | "">("")
  const [journalFilter, setJournalFilter] = useState("")
  const [fromFilter, setFromFilter] = useState("")
  const [toFilter, setToFilter] = useState("")
  const [accountFilter, setAccountFilter] = useState("")
  const [thirdPartyFilter, setThirdPartyFilter] = useState("")
  const [minTotal, setMinTotal] = useState("")
  const [maxTotal, setMaxTotal] = useState("")
  const [offset, setOffset] = useState(0)
  const [selectedId, setSelectedId] = useState<string | null>(null)
  const [reversal, setReversal] = useState<{ original: JournalEntryView; result: ReversalResponse } | null>(null)
  const [reversing, setReversing] = useState(false)
  const [reversalError, setReversalError] = useState<string | null>(null)
  const [replacementDraft, setReplacementDraft] = useState<DraftInput | null>(null)
  const [formKey, setFormKey] = useState(0)
  const [showForm, setShowForm] = useState(false)

  const serverFilters = useMemo(
    () => ({
      ...(statusFilter !== "" ? { status: statusFilter } : {}),
      ...(journalFilter !== "" ? { journal_code: journalFilter } : {}),
      ...(fromFilter !== "" ? { from: fromFilter } : {}),
      ...(toFilter !== "" ? { to: toFilter } : {}),
      limit: PAGE_SIZE,
      offset,
    }),
    [statusFilter, journalFilter, fromFilter, toFilter, offset],
  )

  const entriesQuery = useQuery({
    queryKey: ["ledger", tenantId, serverFilters],
    queryFn: ({ signal }) => listJournalEntries(tenantId, serverFilters, signal),
    retry: false,
  })

  const accountsQuery = useQuery({
    queryKey: ["ledger", tenantId, "accounts"],
    queryFn: ({ signal }) => loadAccounts(tenantId, signal),
    retry: false,
  })

  const journalsQuery = useQuery({
    queryKey: ["ledger", tenantId, "journals"],
    queryFn: ({ signal }) => loadJournals(tenantId, signal),
    retry: false,
  })

  const thirdPartiesQuery = useQuery({
    queryKey: ["ledger", tenantId, "third-parties"],
    queryFn: ({ signal }) => loadThirdParties(tenantId, signal),
    retry: false,
  })

  const taxRulesQuery = useQuery({
    queryKey: ["ledger", tenantId, "tax-rules"],
    queryFn: ({ signal }) => loadTaxRules(tenantId, signal),
    retry: false,
  })

  const detailQuery = useQuery({
    queryKey: ["ledger", tenantId, "entry", selectedId],
    queryFn: ({ signal }) =>
      selectedId === null
        ? Promise.reject(new Error("Aucune écriture sélectionnée"))
        : getJournalEntry(tenantId, selectedId, signal),
    enabled: selectedId !== null,
    retry: false,
  })

  const loadedEntries = useMemo(() => entriesQuery.data?.entries ?? [], [entriesQuery.data])
  const clientFilters = useMemo(
    () => ({
      ...(accountFilter !== "" ? { accountCode: accountFilter } : {}),
      ...(thirdPartyFilter !== "" ? { thirdPartyId: thirdPartyFilter } : {}),
      ...(minTotal !== "" ? { minTotalXof: new Decimal(minTotal) } : {}),
      ...(maxTotal !== "" ? { maxTotalXof: new Decimal(maxTotal) } : {}),
    }),
    [accountFilter, thirdPartyFilter, minTotal, maxTotal],
  )
  const visibleEntries = useMemo(
    () => applyEntryFilters(loadedEntries, clientFilters),
    [loadedEntries, clientFilters],
  )

  const selectedEntry = detailQuery.data?.entry ?? null

  const handleSubmitted = () => {
    void queryClient.invalidateQueries({ queryKey: ["ledger", tenantId] })
  }

  const handleReverse = async (entry: JournalEntryView) => {
    if (!canWrite || reversing) return
    setReversalError(null)
    setReversal(null)
    setReversing(true)
    try {
      const response = await reverseEntry(entry.id)
      setReversal({ original: entry, result: response })
      void queryClient.invalidateQueries({ queryKey: ["ledger", tenantId] })
    } catch (error) {
      setReversalError(
        isApiError(error) ? error.message : error instanceof Error ? error.message : "Erreur inconnue",
      )
    } finally {
      setReversing(false)
    }
  }

  const startReplacement = (entry: JournalEntryView) => {
    setReplacementDraft(reversalReplacementDraft(entry))
    setFormKey((key) => key + 1)
    setShowForm(true)
  }

  const accounts = accountsQuery.data?.accounts ?? []
  const journals = journalsQuery.data?.journals ?? []
  const thirdParties = thirdPartiesQuery.data?.third_parties ?? []
  const taxRules = taxRulesQuery.data?.tax_rules ?? []

  return (
    <section className="space-y-4">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h1 className="text-2xl font-semibold">Ledger</h1>
        {canWrite && <Button type="button" onClick={() => setShowForm((value) => !value)}>
          {showForm ? "Masquer la saisie" : "Nouvelle écriture"}
        </Button>}
      </div>

      <div className="flex flex-wrap gap-3 rounded-md border p-3">
        <label className="flex min-w-0 max-w-full flex-col gap-1 text-sm">
          Statut
          <select
            value={statusFilter}
            onChange={(event) => {
              setStatusFilter(event.target.value as EntryStatus | "")
              setOffset(0)
            }}
            className="min-w-0 max-w-full rounded border bg-background px-2 py-1"
          >
            <option value="">Tous</option>
            <option value="DRAFT">Brouillon</option>
            <option value="PENDING_HITL">En attente HITL</option>
            <option value="POSTED">Comptabilisée</option>
            <option value="REJECTED">Rejetée</option>
          </select>
        </label>
        <label className="flex min-w-0 max-w-full flex-col gap-1 text-sm">
          Journal
          <select
            value={journalFilter}
            onChange={(event) => {
              setJournalFilter(event.target.value)
              setOffset(0)
            }}
            className="min-w-0 max-w-full rounded border bg-background px-2 py-1"
          >
            <option value="">Tous</option>
            {journals.map((journal) => (
              <option key={journal.code} value={journal.code}>
                {journal.code} — {journal.label}
              </option>
            ))}
          </select>
        </label>
        <label className="flex min-w-0 max-w-full flex-col gap-1 text-sm">
          Du
          <input
            type="date"
            value={fromFilter}
            onChange={(event) => {
              setFromFilter(event.target.value)
              setOffset(0)
            }}
            className="min-w-0 max-w-full rounded border bg-background px-2 py-1"
          />
        </label>
        <label className="flex min-w-0 max-w-full flex-col gap-1 text-sm">
          Au
          <input
            type="date"
            value={toFilter}
            onChange={(event) => {
              setToFilter(event.target.value)
              setOffset(0)
            }}
            className="min-w-0 max-w-full rounded border bg-background px-2 py-1"
          />
        </label>
        <label className="flex min-w-0 max-w-full flex-col gap-1 text-sm">
          Compte (ligne)
          <select
            value={accountFilter}
            onChange={(event) => setAccountFilter(event.target.value)}
            className="min-w-0 max-w-full rounded border bg-background px-2 py-1"
          >
            <option value="">Tous</option>
            {accounts.map((account) => (
              <option key={account.code} value={account.code}>
                {account.code} — {account.label}
              </option>
            ))}
          </select>
        </label>
        <label className="flex min-w-0 max-w-full flex-col gap-1 text-sm">
          Tiers (ligne)
          <select
            value={thirdPartyFilter}
            onChange={(event) => setThirdPartyFilter(event.target.value)}
            className="min-w-0 max-w-full rounded border bg-background px-2 py-1"
          >
            <option value="">Tous</option>
            {thirdParties.map((thirdParty) => (
              <option key={thirdParty.id} value={thirdParty.id}>
                {thirdParty.name}
              </option>
            ))}
          </select>
        </label>
        <label className="flex min-w-0 max-w-full flex-col gap-1 text-sm">
          Total min. (XOF)
          <input
            type="text"
            inputMode="numeric"
            value={minTotal}
            placeholder="ex. 10000"
            onChange={(event) => setMinTotal(event.target.value.replace(/[^0-9]/g, ""))}
            className="w-28 rounded border bg-background px-2 py-1"
          />
        </label>
        <label className="flex min-w-0 max-w-full flex-col gap-1 text-sm">
          Total max. (XOF)
          <input
            type="text"
            inputMode="numeric"
            value={maxTotal}
            placeholder="ex. 100000"
            onChange={(event) => setMaxTotal(event.target.value.replace(/[^0-9]/g, ""))}
            className="w-28 rounded border bg-background px-2 py-1"
          />
        </label>
      </div>

      {entriesQuery.isError ? (
        <p role="alert" className="rounded border border-destructive/40 bg-destructive/10 p-2 text-sm text-destructive">
          {isApiError(entriesQuery.error) ? entriesQuery.error.message : "Impossible de charger le journal."}
        </p>
      ) : (
        <>
          <LedgerGrid
            entries={visibleEntries}
            loading={entriesQuery.isPending}
            selectedId={selectedId}
            onSelect={(entry) => {
              setSelectedId(entry?.id ?? null)
              setReversal(null)
              setReversalError(null)
            }}
          />
          <div className="flex gap-2">
            <Button
              type="button"
              variant="outline"
              disabled={offset === 0 || entriesQuery.isPending}
              onClick={() => setOffset((value) => Math.max(0, value - PAGE_SIZE))}
            >
              Page précédente
            </Button>
            <Button
              type="button"
              variant="outline"
              disabled={loadedEntries.length < PAGE_SIZE || entriesQuery.isPending}
              onClick={() => setOffset((value) => value + PAGE_SIZE)}
            >
              Page suivante
            </Button>
          </div>
        </>
      )}

      {selectedEntry !== null && (
        <section aria-label="Détail de l'écriture" className="space-y-2 rounded-md border p-4">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <h2 className="text-lg font-semibold">
              Écriture {selectedEntry.id.slice(0, 8)} — {selectedEntry.journal_code} · {selectedEntry.entry_date}
            </h2>
            <span className="text-sm text-muted-foreground">{selectedEntry.status}</span>
          </div>
          <p className="text-sm">{selectedEntry.description}</p>
          <p className="break-words text-sm text-muted-foreground">
            Total {formatXof(selectedEntry.total_xof)}
            {selectedEntry.confidence_bp !== null && selectedEntry.confidence_bp !== undefined
              ? ` · Confiance ${selectedEntry.confidence_bp} bp`
              : ""}
            {selectedEntry.reverses_entry_id !== null && selectedEntry.reverses_entry_id !== undefined
              ? ` · Extourne de ${selectedEntry.reverses_entry_id.slice(0, 8)}`
              : ""}
            {selectedEntry.posted_at !== null && selectedEntry.posted_at !== undefined
              ? ` · Comptabilisée le ${selectedEntry.posted_at}`
              : ""}
          </p>
          <div className="overflow-x-auto">
            <table className="w-full border-collapse text-sm">
            <thead>
              <tr className="border-b text-left text-muted-foreground">
                <th scope="col" className="px-1 py-1 font-medium">Ligne</th>
                <th scope="col" className="px-1 py-1 font-medium">Compte</th>
                <th scope="col" className="px-1 py-1 font-medium">Débit</th>
                <th scope="col" className="px-1 py-1 font-medium">Crédit</th>
                <th scope="col" className="px-1 py-1 font-medium">Rôle</th>
                <th scope="col" className="px-1 py-1 font-medium">Règle fiscale</th>
                <th scope="col" className="px-1 py-1 font-medium">Libellé</th>
              </tr>
            </thead>
            <tbody>
              {selectedEntry.lines.map((line) => (
                <tr key={line.line_no} className="border-b">
                  <td className="px-1 py-1">{line.line_no}</td>
                  <td className="px-1 py-1">{line.account_code}</td>
                  <td className="px-1 py-1 text-right">{formatXof(line.debit)}</td>
                  <td className="px-1 py-1 text-right">{formatXof(line.credit)}</td>
                  <td className="px-1 py-1">{line.line_role}</td>
                  <td className="px-1 py-1">{line.tax_rule_id ?? "—"}</td>
                  <td className="px-1 py-1">{line.label ?? "—"}</td>
                </tr>
              ))}
            </tbody>
            </table>
          </div>
          {selectedEntry.tax_context !== null && selectedEntry.tax_context !== undefined && (
            <details className="text-xs text-muted-foreground">
              <summary>Contexte fiscal (tax_context)</summary>
              <pre className="overflow-auto rounded bg-muted p-2">
                {JSON.stringify(selectedEntry.tax_context, null, 2)}
              </pre>
            </details>
          )}
          {canWrite && canReverseEntry(selectedEntry.status) && reversal?.original.id !== selectedEntry.id ? (
            <div className="flex flex-wrap items-center gap-2">
              <Button
                type="button"
                variant="outline"
                disabled={reversing}
                onClick={() => void handleReverse(selectedEntry)}
              >
                {reversing ? "Extourne…" : "Extourner (correction)"}
              </Button>
              <span className="text-xs text-muted-foreground">
                L'originale n'est jamais modifiée : l'extourne crée une écriture inverse, née POSTED.
              </span>
            </div>
          ) : (
            <p className="text-xs text-muted-foreground">
              Écriture {selectedEntry.status === "POSTED" ? "comptabilisée" : "non comptabilisée"} : ni modification,
              ni suppression depuis cet écran.
            </p>
          )}
          {reversalError !== null && (
            <p role="alert" className="rounded border border-destructive/40 bg-destructive/10 p-2 text-sm text-destructive">
              Extourne refusée : {reversalError}
            </p>
          )}
          {reversal?.original.id === selectedEntry.id && (
            <div role="status" className="space-y-2 rounded border border-green-600/40 bg-green-600/10 p-2 text-sm">
              <p>
                Extourne créée (POSTED) — {reversal.result.reversal_entry_id} · {formatXof(reversal.result.total_xof)} ·{" "}
                {reversal.result.entry_date}
              </p>
              <Button type="button" variant="outline" onClick={() => startReplacement(reversal.original)}>
                Saisir l'écriture de remplacement
              </Button>
            </div>
          )}
        </section>
      )}

      {canWrite && showForm && (
        <EntryForm
          key={formKey}
          tenantId={tenantId}
          accounts={accounts}
          journals={journals}
          thirdParties={thirdParties}
          taxRules={taxRules}
          initialDraft={replacementDraft}
          onSubmitted={handleSubmitted}
        />
      )}
    </section>
  )
}

export default function LedgerPage() {
  const tenant = useTenant()
  if (tenant.tenantId !== null) {
    return <Ledger tenantId={tenant.tenantId} canWrite={tenant.scopes.includes("hitl") || tenant.scopes.includes("admin")} />
  }
  return (
    <section className="space-y-2">
      <h1 className="text-2xl font-semibold">Ledger</h1>
      {tenant.isConfigured && tenant.isLoading ? (
        <p className="text-muted-foreground">Résolution du tenant…</p>
      ) : tenant.error !== null ? (
        <p role="alert" className="rounded border border-destructive/40 bg-destructive/10 p-2 text-sm text-destructive">
          {tenant.error.kind === "unauthorized"
            ? "Jeton absent ou invalide — vérifiez la configuration dans Réglages."
            : tenant.error.kind === "forbidden"
              ? "Accès refusé (scope insuffisant ou tenant différent)."
              : tenant.error.message}
        </p>
      ) : (
        <p className="text-muted-foreground">
          Configurez d'abord le jeton API dans <Link className="underline" to="/settings">Réglages</Link> pour
          afficher le journal.
        </p>
      )}
    </section>
  )
}
