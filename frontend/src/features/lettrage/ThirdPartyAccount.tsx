// Fiche tiers enrichie (#202) : solde et relevé, factures
// ouvertes, règlements non affectés, suggestions de lettrage
// (la première pré-sélectionnée), lettrage partiel, allocations
// et délettrage avec motif. Monté avec key=tiers : changer de
// fiche repart d'un état neuf, une réponse tardive de l'ancienne
// fiche ne touche ni la sélection ni le message de la nouvelle.

import { useEffect, useMemo, useRef, useState } from "react"
import { useQuery, useQueryClient } from "@tanstack/react-query"
import { Check, TriangleAlert } from "lucide-react"
import { getSessionVersion } from "@/api/config"
import { DateField } from "@/components/DateField"
import { cn } from "@/lib/utils"
import { parseXof } from "@/lib/money"
import type { ThirdParty } from "../third-parties/thirdParties"
import {
  allocationSourceLabel,
  checkAllocationAmount,
  createAllocation,
  debitCreditPair,
  frDate,
  loadOpenItems,
  loadStatement,
  loadSuggestions,
  pickTotal,
  releaseAllocation,
  suggestionRuleLabel,
  xof,
  type LettrageAllocation,
  type LettrageSuggestion,
  type OpenItem,
} from "./lettrage"

const NBSP = "\u00a0"

function balanceSide(value: string): string {
  try {
    const amount = parseXof(value)
    if (amount.isZero()) return "Soldé"
    return amount.gt(0) ? "Solde débiteur" : "Solde créditeur"
  } catch {
    return ""
  }
}

const inputClass =
  "w-full min-w-0 rounded-lg border border-[#ddd3ca] bg-white px-3.5 py-2.5 text-[15px] outline-none focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#a77823]"

function ItemRow({
  item,
  selected,
  selectable,
  onSelect,
  name,
}: {
  item: OpenItem
  selected: boolean
  selectable: boolean
  onSelect: () => void
  name: string
}) {
  const content = (
    <span className="min-w-0 flex-1">
      <span className="flex flex-wrap items-baseline justify-between gap-x-3 gap-y-0.5">
        <span className="min-w-[140px] flex-1 font-bold [overflow-wrap:anywhere]">
          {item.label ?? (item.kind === "INVOICE" ? "Facture" : "Règlement")}
          {item.reference ? ` · ${item.reference}` : ""}
        </span>
        <span className="flex-none text-right">
          <span className="block font-bold tabular-nums">{xof(item.remaining_xof)}</span>
          <span className="block text-[12.5px] text-[var(--review-dim)] tabular-nums">
            sur {xof(item.amount_xof)}
            {!parseXof(item.allocated_xof || "0").isZero()
              ? ` · lettré ${xof(item.allocated_xof)}`
              : ""}
          </span>
        </span>
      </span>
      <span className="mt-0.5 block text-[13px] text-[var(--review-dim)]">
        {frDate(item.entry_date)} · compte {item.account_code}
        {item.due_date ? ` · échéance ${frDate(item.due_date)}` : ""}
        {item.age_days !== null && item.age_days !== undefined
          ? ` · ${item.age_days} j${item.age_basis_date ? ` (base ${frDate(item.age_basis_date)})` : ""}`
          : ""}
      </span>
      {item.missing_due_date ? (
        <span className="mt-1 inline-block rounded-full bg-[var(--review-amber-bg)] px-2.5 py-0.5 text-[11.5px] font-bold text-[var(--review-gold-ink)]">
          Échéance manquante
        </span>
      ) : null}
    </span>
  )
  if (!selectable) {
    return (
      <li className="flex flex-wrap items-start gap-3 px-2 py-3">{content}</li>
    )
  }
  return (
    <li>
      <label
        className={cn(
          "flex cursor-pointer flex-wrap items-start gap-3 rounded-lg px-2 py-3 focus-within:outline-2 focus-within:outline-[#a77823]",
          selected && "bg-[#faf6f2] outline-1 outline-[#ddd3ca]",
        )}
      >
        <input
          type="radio"
          name={name}
          className="mt-1 size-4 flex-none accent-[#123a33]"
          checked={selected}
          onChange={onSelect}
          aria-label={`${item.kind === "INVOICE" ? "Facture" : "Règlement"} ${item.reference ?? item.label ?? item.line_id}, restant ${xof(item.remaining_xof)}`}
        />
        {content}
      </label>
    </li>
  )
}

export default function ThirdPartyAccount({
  tenantId,
  party,
  canWrite,
}: {
  tenantId: string
  party: ThirdParty
  canWrite: boolean
}) {
  const queryClient = useQueryClient()
  const sessionVersion = getSessionVersion()
  const [from, setFrom] = useState("")
  const [to, setTo] = useState("")
  const [invoiceId, setInvoiceId] = useState<string | null>(null)
  const [settlementId, setSettlementId] = useState<string | null>(null)
  const [amount, setAmount] = useState<string | null>(null)
  const [fromSuggestion, setFromSuggestion] = useState(false)
  const [pending, setPending] = useState(false)
  const [releasePendingId, setReleasePendingId] = useState<string | null>(null)
  const [releaseNotes, setReleaseNotes] = useState<Record<string, string>>({})
  const [message, setMessage] = useState<
    { kind: "saved" | "error"; text: string } | null
  >(null)
  // Sélection manuelle : la pré-sélection automatique (dérivée
  // ci-dessous) ne doit plus écraser un choix de l'utilisateur.
  const [touched, setTouched] = useState(false)
  const pendingRef = useRef(false)
  const mountedRef = useRef(true)
  useEffect(() => {
    mountedRef.current = true
    return () => {
      mountedRef.current = false
    }
  }, [])

  const rootKey = ["lettrage", tenantId, sessionVersion, party.id]
  const openItems = useQuery({
    queryKey: [...rootKey, "open-items"],
    retry: false,
    queryFn: ({ signal }) => loadOpenItems(tenantId, party.id, signal),
  })
  const statement = useQuery({
    queryKey: [...rootKey, "statement", from, to],
    retry: false,
    queryFn: ({ signal }) =>
      loadStatement(
        tenantId,
        party.id,
        { ...(from ? { from } : {}), ...(to ? { to } : {}) },
        signal,
      ),
  })
  const suggestions = useQuery({
    queryKey: [...rootKey, "suggestions"],
    retry: false,
    queryFn: ({ signal }) => loadSuggestions(tenantId, party.id, 20, signal),
  })

  const items = useMemo(
    () => openItems.data?.items ?? [],
    [openItems.data],
  )
  const invoices = items.filter((item) => item.kind === "INVOICE")
  const settlements = items.filter((item) => item.kind === "SETTLEMENT")
  const partySuggestions = useMemo(
    () =>
      (suggestions.data?.suggestions ?? []).filter(
        (suggestion) => suggestion.third_party_id === party.id,
      ),
    [suggestions.data, party.id],
  )
  // Pré-sélection dérivée : première suggestion dont les deux
  // lignes sont ouvertes, tant qu'aucun choix manuel n'a eu lieu.
  const autoSuggestion =
    !touched && invoiceId === null && settlementId === null
      ? (partySuggestions.find(
          (suggestion) =>
            items.some((item) => item.line_id === suggestion.invoice_line_id) &&
            items.some(
              (item) => item.line_id === suggestion.settlement_line_id,
            ),
        ) ?? null)
      : null
  const effectiveInvoiceId = invoiceId ?? autoSuggestion?.invoice_line_id ?? null
  const effectiveSettlementId =
    settlementId ?? autoSuggestion?.settlement_line_id ?? null
  const amountValue = amount ?? autoSuggestion?.amount_xof ?? ""
  const invoice =
    invoices.find((item) => item.line_id === effectiveInvoiceId) ?? null
  const settlement =
    settlements.find((item) => item.line_id === effectiveSettlementId) ?? null

  function applySuggestion(suggestion: LettrageSuggestion) {
    setInvoiceId(suggestion.invoice_line_id)
    setSettlementId(suggestion.settlement_line_id)
    setAmount(suggestion.amount_xof)
    setFromSuggestion(true)
  }

  // Figer la paire pré-sélectionnée avant tout choix manuel,
  // sinon l'autre côté disparaîtrait avec la dérivation.
  function materializeAuto() {
    if (autoSuggestion) {
      setInvoiceId(autoSuggestion.invoice_line_id)
      setSettlementId(autoSuggestion.settlement_line_id)
      setFromSuggestion(true)
    }
  }

  function manualSelect(kind: "invoice" | "settlement", lineId: string) {
    materializeAuto()
    setTouched(true)
    setFromSuggestion(false)
    setMessage(null)
    if (kind === "invoice") setInvoiceId(lineId)
    else setSettlementId(lineId)
    // Montant proposé = plus petit restant de la paire choisie.
    const nextInvoice =
      kind === "invoice"
        ? invoices.find((item) => item.line_id === lineId)
        : invoice
    const nextSettlement =
      kind === "settlement"
        ? settlements.find((item) => item.line_id === lineId)
        : settlement
    if (nextInvoice && nextSettlement) {
      const cap = parseXof(nextInvoice.remaining_xof).lt(
        parseXof(nextSettlement.remaining_xof),
      )
        ? nextInvoice.remaining_xof
        : nextSettlement.remaining_xof
      setAmount(cap)
    }
  }

  async function invalidate() {
    await queryClient.invalidateQueries({ queryKey: rootKey })
    await queryClient.invalidateQueries({
      queryKey: ["reports", "aged-balance", tenantId],
    })
  }

  async function lettrer() {
    if (pendingRef.current) return
    if (!invoice || !settlement) {
      setMessage({
        kind: "error",
        text: "Choisissez une facture ouverte et un règlement non affecté.",
      })
      return
    }
    const check = checkAllocationAmount(
      amountValue,
      invoice.remaining_xof,
      settlement.remaining_xof,
    )
    if (!check.ok) {
      setMessage({ kind: "error", text: check.error })
      return
    }
    const suggestion = partySuggestions.find(
      (candidate) =>
        candidate.invoice_line_id === invoice.line_id &&
        candidate.settlement_line_id === settlement.line_id,
    )
    const pair = suggestion
      ? {
          debitLineId: suggestion.debit_line_id,
          creditLineId: suggestion.credit_line_id,
        }
      : debitCreditPair(invoice, settlement)
    if (!pair) {
      setMessage({
        kind: "error",
        text: "Ces deux lignes sont du même sens (débit/crédit) : lettrage impossible.",
      })
      return
    }
    pendingRef.current = true
    setPending(true)
    setMessage(null)
    try {
      await createAllocation(tenantId, {
        ...pair,
        amountXof: check.amountXof,
        source:
          (fromSuggestion || autoSuggestion !== null) && suggestion
            ? "AUTO"
            : "MANUAL",
      })
      await invalidate()
      if (mountedRef.current) {
        setTouched(false)
        setInvoiceId(null)
        setSettlementId(null)
        setAmount(null)
        setFromSuggestion(false)
        setMessage({
          kind: "saved",
          text: `Lettrage de ${xof(check.amountXof)} enregistré.`,
        })
      }
    } catch (error) {
      if (mountedRef.current) {
        setMessage({
          kind: "error",
          text: error instanceof Error ? error.message : "Lettrage impossible",
        })
      }
    } finally {
      pendingRef.current = false
      if (mountedRef.current) setPending(false)
    }
  }

  async function delettrer(allocation: LettrageAllocation) {
    const note = (releaseNotes[allocation.id] ?? "").trim()
    if (note === "") {
      setMessage({
        kind: "error",
        text: "Motif de délettrage requis.",
      })
      return
    }
    if (releasePendingId !== null) return
    setReleasePendingId(allocation.id)
    setMessage(null)
    try {
      await releaseAllocation(tenantId, allocation.id, note)
      await invalidate()
      if (mountedRef.current) {
        setMessage({
          kind: "saved",
          text: `Délettrage de ${xof(allocation.amount_xof)} enregistré.`,
        })
      }
    } catch (error) {
      if (mountedRef.current) {
        setMessage({
          kind: "error",
          text: error instanceof Error ? error.message : "Délettrage impossible",
        })
      }
    } finally {
      if (mountedRef.current) setReleasePendingId(null)
    }
  }

  const totals = openItems.data?.totals
  const invoiceTotal = pickTotal(totals, [
    "invoice_remaining_xof",
    "invoices_remaining_xof",
    "open_invoices_xof",
  ])
  const settlementTotal = pickTotal(totals, [
    "settlement_remaining_xof",
    "settlements_remaining_xof",
    "unallocated_settlements_xof",
  ])
  const allocations = statement.data?.allocations ?? []
  const activeAllocations = allocations.filter(
    (allocation) => !allocation.released_at,
  )
  const releasedAllocations = allocations.filter(
    (allocation) => allocation.released_at,
  )
  const lineLabel = (lineId: string) => {
    const item = items.find((candidate) => candidate.line_id === lineId)
    const line = statement.data?.lines.find(
      (candidate) => candidate.line_id === lineId,
    )
    const label = item?.label ?? line?.label
    const reference = item?.reference
    return label || reference
      ? `${label ?? ""}${reference ? ` · ${reference}` : ""}`.trim()
      : `Ligne ${lineId}`
  }

  return (
    <div className="space-y-6 border-t border-[var(--review-rule)] pt-5">
      <div className="flex flex-wrap items-start gap-4">
        <div className="min-w-[200px] flex-1">
          <h3 className="review-title text-[21px]">
            Compte du tiers : {party.name}
          </h3>
          {statement.data ? (
            <p className="mt-1 text-sm text-[var(--review-dim)]">
              Relevé {frDate(statement.data.from)} → {frDate(statement.data.to)}
              {" · "}solde d'ouverture {xof(statement.data.opening_balance_xof)}
            </p>
          ) : null}
        </div>
        {statement.data ? (
          <div className="rounded-lg bg-[#faf6f2] px-4 py-3 text-right">
            <p className="text-[11px] font-extrabold uppercase tracking-[0.12em] text-[var(--review-dim)]">
              Solde
            </p>
            <p className="text-xl font-extrabold tabular-nums">
              {xof(statement.data.closing_balance_xof)}
            </p>
            <p className="text-[12.5px] text-[var(--review-dim)]">
              {balanceSide(statement.data.closing_balance_xof)}
            </p>
          </div>
        ) : null}
      </div>

      {message ? (
        <p
          role={message.kind === "error" ? "alert" : "status"}
          className={cn(
            "flex items-start gap-2 rounded-lg px-3.5 py-3 text-sm font-semibold",
            message.kind === "error"
              ? "bg-[var(--review-red-bg)] text-[var(--review-red)]"
              : "bg-[var(--review-green-bg)] text-[var(--review-green-ink)]",
          )}
        >
          {message.kind === "error" ? (
            <TriangleAlert className="mt-0.5 size-4 flex-none" aria-hidden />
          ) : (
            <Check className="mt-0.5 size-4 flex-none" aria-hidden />
          )}
          {message.text}
        </p>
      ) : null}

      {/* Suggestions */}
      <section aria-labelledby={`suggestions-${party.id}`}>
        <h4 id={`suggestions-${party.id}`} className="font-bold">
          Suggestions de lettrage
        </h4>
        {suggestions.isPending ? (
          <p role="status" className="mt-1 text-sm text-[var(--review-dim)]">
            Recherche de suggestions…
          </p>
        ) : suggestions.isError ? (
          <p role="alert" className="mt-1 text-sm font-semibold text-[var(--review-red)]">
            Suggestions indisponibles : {suggestions.error.message}
          </p>
        ) : partySuggestions.length === 0 ? (
          <p className="mt-1 text-sm text-[var(--review-dim)]">
            Aucune suggestion pour ce tiers : sélectionnez manuellement une
            facture et un règlement ci-dessous.
          </p>
        ) : (
          <ul className="mt-2 divide-y divide-[var(--review-rule)]">
            {partySuggestions.map((suggestion, index) => {
              const selected =
                effectiveInvoiceId === suggestion.invoice_line_id &&
                effectiveSettlementId === suggestion.settlement_line_id
              return (
                <li key={`${suggestion.debit_line_id}-${suggestion.credit_line_id}`}>
                  <button
                    type="button"
                    aria-pressed={selected}
                    onClick={() => {
                      setTouched(true)
                      setMessage(null)
                      applySuggestion(suggestion)
                    }}
                    className={cn(
                      "flex w-full min-w-0 flex-wrap items-baseline gap-x-3 gap-y-1 rounded-lg px-2 py-3 text-left focus-visible:outline-2 focus-visible:outline-[#a77823]",
                      selected && "bg-[#faf6f2] outline-1 outline-[#ddd3ca]",
                    )}
                  >
                    <span className="font-bold tabular-nums">
                      {xof(suggestion.amount_xof)}
                    </span>
                    <span className="min-w-0 flex-1 text-[13px] text-[var(--review-dim)]">
                      Facture du {frDate(suggestion.invoice_date)}
                      {suggestion.due_date
                        ? ` (échéance ${frDate(suggestion.due_date)})`
                        : " (échéance manquante)"}
                      {` · règlement du ${frDate(suggestion.settlement_date)}`}
                      {suggestion.reference ? ` · ${suggestion.reference}` : ""}
                      {` · compte ${suggestion.account_code}`}
                    </span>
                    <span className="rounded-full bg-[#e7f0ea] px-2.5 py-0.5 text-[11.5px] font-bold text-[var(--review-pine)]">
                      {suggestionRuleLabel(suggestion.rule)} · score {suggestion.score}
                      {index === 0 ? " · pré-sélectionnée" : ""}
                    </span>
                  </button>
                </li>
              )
            })}
          </ul>
        )}
      </section>

      {/* Postes ouverts */}
      {openItems.isPending ? (
        <p role="status" className="text-sm text-[var(--review-dim)]">
          Chargement des postes ouverts…
        </p>
      ) : openItems.isError ? (
        <p role="alert" className="text-sm font-semibold text-[var(--review-red)]">
          Postes ouverts indisponibles : {openItems.error.message}
        </p>
      ) : (
        <div className="grid gap-6 lg:grid-cols-2">
          <section aria-labelledby={`invoices-${party.id}`} className="min-w-0">
            <h4 id={`invoices-${party.id}`} className="font-bold">
              Factures ouvertes ({invoices.length})
              {invoiceTotal ? (
                <span className="ml-2 tabular-nums text-[var(--review-dim)]">
                  {xof(invoiceTotal)}
                </span>
              ) : null}
            </h4>
            {invoices.length === 0 ? (
              <p className="mt-1 text-sm text-[var(--review-dim)]">
                Aucune facture ouverte pour ce tiers.
              </p>
            ) : (
              <ul className="mt-1 divide-y divide-[var(--review-rule)]">
                {invoices.map((item) => (
                  <ItemRow
                    key={item.line_id}
                    item={item}
                    name={`invoice-${party.id}`}
                    selectable={canWrite}
                    selected={effectiveInvoiceId === item.line_id}
                    onSelect={() => manualSelect("invoice", item.line_id)}
                  />
                ))}
              </ul>
            )}
          </section>
          <section aria-labelledby={`settlements-${party.id}`} className="min-w-0">
            <h4 id={`settlements-${party.id}`} className="font-bold">
              Règlements non affectés ({settlements.length})
              {settlementTotal ? (
                <span className="ml-2 tabular-nums text-[var(--review-dim)]">
                  {xof(settlementTotal)}
                </span>
              ) : null}
            </h4>
            {settlements.length === 0 ? (
              <p className="mt-1 text-sm text-[var(--review-dim)]">
                Aucun règlement en attente d'affectation.
              </p>
            ) : (
              <ul className="mt-1 divide-y divide-[var(--review-rule)]">
                {settlements.map((item) => (
                  <ItemRow
                    key={item.line_id}
                    item={item}
                    name={`settlement-${party.id}`}
                    selectable={canWrite}
                    selected={effectiveSettlementId === item.line_id}
                    onSelect={() => manualSelect("settlement", item.line_id)}
                  />
                ))}
              </ul>
            )}
          </section>
        </div>
      )}

      {/* Lettrage */}
      {canWrite ? (
        <form
          className="flex flex-wrap items-end gap-3 rounded-lg bg-[#faf6f2] px-4 py-4"
          onSubmit={(event) => {
            event.preventDefault()
            void lettrer()
          }}
        >
          <div className="min-w-[180px] flex-1">
            <label htmlFor={`amount-${party.id}`} className="text-[13px] font-bold">
              Montant à lettrer (XOF, partiel admis)
            </label>
            <input
              id={`amount-${party.id}`}
              inputMode="numeric"
              className={cn(inputClass, "mt-1.5 tabular-nums")}
              value={amountValue}
              onChange={(event) => {
                materializeAuto()
                setTouched(true)
                setAmount(event.target.value)
              }}
              placeholder="Ex. 50 000"
            />
            <p className="mt-1 text-[12.5px] text-[var(--review-dim)]">
              {invoice && settlement
                ? `Facture restant ${xof(invoice.remaining_xof)} · règlement restant ${xof(settlement.remaining_xof)}`
                : "Sélectionnez une facture et un règlement, ou une suggestion."}
            </p>
          </div>
          <button
            type="submit"
            disabled={pending || !invoice || !settlement}
            className="rounded-lg bg-[var(--review-pine)] px-5 py-2.5 text-sm font-bold text-white focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#a77823] disabled:bg-[#efe9e3] disabled:text-[var(--review-soft)]"
          >
            {pending ? "Lettrage…" : "Lettrer"}
          </button>
        </form>
      ) : (
        <p className="text-[13px] text-[var(--review-dim)]">
          Lecture seule : seul le droit hitl (ou un jeton admin) peut lettrer
          et délettrer.
        </p>
      )}

      {/* Allocations */}
      <section aria-labelledby={`allocations-${party.id}`}>
        <h4 id={`allocations-${party.id}`} className="font-bold">
          Lettrages en cours ({activeAllocations.length})
        </h4>
        {statement.isPending ? (
          <p role="status" className="mt-1 text-sm text-[var(--review-dim)]">
            Chargement du relevé…
          </p>
        ) : activeAllocations.length === 0 ? (
          <p className="mt-1 text-sm text-[var(--review-dim)]">
            Aucun lettrage en cours pour ce tiers.
          </p>
        ) : (
          <ul className="mt-2 space-y-3">
            {activeAllocations.map((allocation) => (
              <li
                key={allocation.id}
                className="rounded-lg border border-[var(--review-rule)] px-3.5 py-3"
              >
                <div className="flex flex-wrap items-baseline gap-x-3 gap-y-1">
                  <span className="font-bold tabular-nums">
                    {xof(allocation.amount_xof)}
                  </span>
                  <span className="min-w-0 flex-1 text-[13px] text-[var(--review-dim)] [overflow-wrap:anywhere]">
                    {lineLabel(allocation.debit_line_id)} ↔{" "}
                    {lineLabel(allocation.credit_line_id)} ·{" "}
                    {allocationSourceLabel(allocation.source)}
                    {allocation.created_by ? ` · par ${allocation.created_by}` : ""}
                    {allocation.created_at
                      ? ` · le ${frDate(allocation.created_at)}`
                      : ""}
                  </span>
                </div>
                {canWrite ? (
                  <div className="mt-2.5 flex flex-wrap items-end gap-2.5">
                    <div className="min-w-[200px] flex-1">
                      <label
                        htmlFor={`release-note-${allocation.id}`}
                        className="text-[13px] font-bold"
                      >
                        Motif de délettrage
                      </label>
                      <input
                        id={`release-note-${allocation.id}`}
                        className={cn(inputClass, "mt-1")}
                        value={releaseNotes[allocation.id] ?? ""}
                        onChange={(event) =>
                          setReleaseNotes((current) => ({
                            ...current,
                            [allocation.id]: event.target.value,
                          }))
                        }
                        placeholder="Ex. règlement affecté à la mauvaise facture"
                      />
                    </div>
                    <button
                      type="button"
                      disabled={releasePendingId !== null}
                      onClick={() => void delettrer(allocation)}
                      className="rounded-lg border border-[#cbbfae] bg-white px-4 py-2.5 text-sm font-bold focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#a77823] disabled:opacity-50"
                    >
                      {releasePendingId === allocation.id
                        ? "Délettrage…"
                        : "Délettrer"}
                    </button>
                  </div>
                ) : null}
              </li>
            ))}
          </ul>
        )}
        {releasedAllocations.length > 0 ? (
          <div className="mt-3">
            <h5 className="text-sm font-bold text-[var(--review-dim)]">
              Délettrages passés ({releasedAllocations.length})
            </h5>
            <ul className="mt-1 space-y-1 text-[13px] text-[var(--review-dim)]">
              {releasedAllocations.map((allocation) => (
                <li key={allocation.id} className="[overflow-wrap:anywhere]">
                  {xof(allocation.amount_xof)} · délettré le{" "}
                  {frDate(allocation.released_at)}
                  {allocation.released_by ? ` par ${allocation.released_by}` : ""}
                  {allocation.release_note
                    ? ` · motif : ${allocation.release_note}`
                    : ""}
                </li>
              ))}
            </ul>
          </div>
        ) : null}
      </section>

      {/* Relevé */}
      <section aria-labelledby={`statement-${party.id}`}>
        <div className="flex flex-wrap items-end gap-3">
          <h4 id={`statement-${party.id}`} className="w-full font-bold sm:w-auto sm:min-w-[140px] sm:flex-1">
            Relevé du tiers
          </h4>
          <DateField
            label="Relevé du"
            labelClassName="text-[11px] font-bold text-[var(--review-dim)]"
            inputClassName="min-h-[35px] w-[145px] rounded-md border border-[var(--review-rule)] bg-white px-2.5 py-1 text-xs font-medium"
            value={from}
            onChange={setFrom}
          />
          <DateField
            label="Relevé au"
            labelClassName="text-[11px] font-bold text-[var(--review-dim)]"
            inputClassName="min-h-[35px] w-[145px] rounded-md border border-[var(--review-rule)] bg-white px-2.5 py-1 text-xs font-medium"
            value={to}
            onChange={setTo}
          />
        </div>
        {from && to && from > to ? (
          <p role="alert" className="mt-2 text-sm font-semibold text-[var(--review-red)]">
            Période du relevé invalide : le début doit précéder la fin.
          </p>
        ) : statement.isPending ? (
          <p role="status" className="mt-2 text-sm text-[var(--review-dim)]">
            Chargement du relevé…
          </p>
        ) : statement.isError ? (
          <p role="alert" className="mt-2 text-sm font-semibold text-[var(--review-red)]">
            Relevé indisponible : {statement.error.message}
          </p>
        ) : statement.data && statement.data.lines.length === 0 ? (
          <p className="mt-2 text-sm text-[var(--review-dim)]">
            Aucune ligne comptabilisée pour ce tiers sur la période.
          </p>
        ) : statement.data ? (
          <>
          <ul className="mt-2 divide-y divide-[var(--review-rule)] md:hidden">
            {statement.data.lines.map((line) => (
              <li key={line.line_id} className="py-2.5">
                <div className="flex flex-wrap items-baseline justify-between gap-x-3">
                  <span className="min-w-[140px] flex-1 font-bold [overflow-wrap:anywhere]">
                    {line.label ?? "—"}
                  </span>
                  <span className="flex-none font-bold tabular-nums">
                    Solde {xof(line.running_balance_xof)}
                  </span>
                </div>
                <p className="mt-0.5 text-[13px] text-[var(--review-dim)]">
                  {frDate(line.entry_date)} · compte {line.account_code}
                  {line.due_date ? ` · échéance ${frDate(line.due_date)}` : ""}
                  {!parseXof(line.debit_xof || "0").isZero()
                    ? ` · débit ${xof(line.debit_xof)}`
                    : ""}
                  {!parseXof(line.credit_xof || "0").isZero()
                    ? ` · crédit ${xof(line.credit_xof)}`
                    : ""}
                  {line.remaining_xof !== null &&
                  line.remaining_xof !== undefined &&
                  !parseXof(line.remaining_xof || "0").isZero()
                    ? ` · restant ${xof(line.remaining_xof)}`
                    : ""}
                </p>
              </li>
            ))}
            <li className="flex items-baseline justify-between gap-3 py-2.5 font-bold">
              <span>Solde de clôture</span>
              <span className="tabular-nums">
                {xof(statement.data.closing_balance_xof)}
              </span>
            </li>
          </ul>
          <div className="mt-2 hidden overflow-x-auto md:block">
            <table className="w-full min-w-[560px] border-collapse text-[13px] sm:text-sm">
              <thead>
                <tr className="border-b-2 border-[var(--review-rule)] text-left text-[11px] font-bold uppercase tracking-wide text-[var(--review-dim)]">
                  <th className="py-2 pr-3">Date</th>
                  <th className="py-2 pr-3">Libellé</th>
                  <th className="hidden py-2 pr-3 md:table-cell">Compte</th>
                  <th className="py-2 pr-3 text-right">Débit (XOF)</th>
                  <th className="py-2 pr-3 text-right">Crédit (XOF)</th>
                  <th className="py-2 text-right">Solde (XOF)</th>
                </tr>
              </thead>
              <tbody>
                {statement.data.lines.map((line) => (
                  <tr
                    key={line.line_id}
                    className="border-b border-[var(--review-rule)]"
                  >
                    <td className="whitespace-nowrap py-2 pr-3">{frDate(line.entry_date)}</td>
                    <td className="py-2 pr-3 [overflow-wrap:anywhere]">
                      {line.label ?? "—"}
                      {line.due_date ? (
                        <span className="block text-[12px] text-[var(--review-dim)]">
                          échéance {frDate(line.due_date)}
                        </span>
                      ) : null}
                      {line.remaining_xof !== null &&
                      line.remaining_xof !== undefined &&
                      !parseXof(line.remaining_xof || "0").isZero() ? (
                        <span className="block text-[12px] text-[var(--review-dim)]">
                          restant {xof(line.remaining_xof)}
                        </span>
                      ) : null}
                    </td>
                    <td className="hidden py-2 pr-3 tabular-nums md:table-cell">
                      {line.account_code}
                    </td>
                    <td className="whitespace-nowrap py-2 pr-3 text-right tabular-nums">
                      {parseXof(line.debit_xof || "0").isZero()
                        ? "—"
                        : xof(line.debit_xof).replace(`${NBSP}XOF`, "")}
                    </td>
                    <td className="whitespace-nowrap py-2 pr-3 text-right tabular-nums">
                      {parseXof(line.credit_xof || "0").isZero()
                        ? "—"
                        : xof(line.credit_xof).replace(`${NBSP}XOF`, "")}
                    </td>
                    <td className="whitespace-nowrap py-2 text-right font-bold tabular-nums">
                      {xof(line.running_balance_xof).replace(`${NBSP}XOF`, "")}
                    </td>
                  </tr>
                ))}
              </tbody>
              <tfoot>
                <tr className="border-t-2 border-[var(--review-rule)] font-bold">
                  <td className="py-2 pr-3" colSpan={5}>
                    Solde de clôture
                  </td>
                  <td className="whitespace-nowrap py-2 text-right tabular-nums">
                    {xof(statement.data.closing_balance_xof).replace(
                      `${NBSP}XOF`,
                      "",
                    )}
                  </td>
                </tr>
              </tfoot>
            </table>
          </div>
          </>
        ) : null}
      </section>
    </div>
  )
}
