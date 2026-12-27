// Saisie d'écriture (FRONTEND.md §5.A, issue #64) : validation cliente
// miroir de `BalancedEntry`, montants à double valeur (littéral ou
// formule `=A1*1.18`, colonne A = montant de la ligne), totaux débit /
// crédit / écart en pied de grille, soumission du brouillon au backend
// qui décide POSTED ou PENDING_HITL. Le frontend ne comptabilise jamais
// directement (§0.2 #10).
//
// Formules : `A<n>` désigne le montant de la ligne n (ex. `=A1*1.18`
// pour la TVA de la ligne 1). Fonctions : SUM, ROUND, MIN, MAX, ABS, IF.

import { useEffect, useMemo, useState } from "react"
import Decimal from "decimal.js"
import { Button } from "@/components/ui/button.tsx"
import { DateField } from "@/components/DateField.tsx"
import { EditableCell } from "@/components/grid/EditableCell.tsx"
import { computeAmountColumn } from "@/components/grid/formulas.ts"
import { useGridKeyboard } from "@/components/grid/useGridKeyboard.ts"
import { isApiError } from "@/api/client.ts"
import { formatXof } from "@/lib/money.ts"
import { cn } from "@/lib/utils.ts"
import { activeJournals, postableAccounts, type AccountView, type JournalView, type TaxRuleView, type ThirdPartyView } from "./catalogues.ts"
import { submitJournalEntry, type SubmitJournalEntryResponse } from "./entries.ts"
import {
  toSubmitRequest,
  validateDraft,
  type DraftInput,
  type DraftLineInput,
} from "./validation.ts"

const LINE_ROLES: DraftLineInput["line_role"][] = [
  "PRINCIPAL",
  "VAT_INPUT",
  "VAT_OUTPUT",
  "WITHHOLDING",
  "MOBILE_MONEY_FEE",
  "THIRD_PARTY",
  "OTHER",
]

type FormLine = DraftLineInput & { key: string }

let lineKeyCounter = 0
function newLineKey(): string {
  lineKeyCounter += 1
  return `line-${lineKeyCounter}-${Date.now()}`
}

function emptyLine(): FormLine {
  return {
    key: newLineKey(),
    account_code: "",
    side: "DEBIT",
    amountRaw: "",
    amount: null,
    line_role: "PRINCIPAL",
    third_party_id: null,
    label: null,
    tax_rule_id: null,
  }
}

function todayIso(): string {
  return new Date().toISOString().slice(0, 10)
}

function draftToFormLines(draft: DraftInput): FormLine[] {
  return draft.lines.map((line) => ({ ...line, key: newLineKey() }))
}

export type EntryFormProps = {
  tenantId: string
  accounts: AccountView[]
  journals: JournalView[]
  thirdParties: ThirdPartyView[]
  /** Catalogue fiscal du pays du tenant (GET /tenants/{id}/tax-rules). */
  taxRules: TaxRuleView[]
  /** Brouillon pré-rempli (écriture de remplacement après extourne). */
  initialDraft?: DraftInput | null
  onSubmitted: (response: SubmitJournalEntryResponse) => void
}

export function EntryForm({
  tenantId,
  accounts,
  journals,
  thirdParties,
  taxRules,
  initialDraft = null,
  onSubmitted,
}: EntryFormProps) {
  const [journalCode, setJournalCode] = useState(initialDraft?.journal_code ?? "")
  const [entryDate, setEntryDate] = useState(initialDraft?.entry_date ?? todayIso())
  const [description, setDescription] = useState(initialDraft?.description ?? "")
  const [lines, setLines] = useState<FormLine[]>(() =>
    initialDraft !== null ? draftToFormLines(initialDraft) : [emptyLine(), emptyLine()],
  )
  const [dateInvalid, setDateInvalid] = useState(false)
  const [submitErrors, setSubmitErrors] = useState<string[]>([])
  const [submitting, setSubmitting] = useState(false)
  const [decision, setDecision] = useState<SubmitJournalEntryResponse | null>(null)
  const [submitFailure, setSubmitFailure] = useState<string | null>(null)

  const postable = useMemo(() => postableAccounts(accounts), [accounts])
  const active = useMemo(() => activeJournals(journals), [journals])

  // Montants calculés (formules résolues entre lignes, colonne A).
  const computedCells = useMemo(
    () => computeAmountColumn(lines.map((line) => line.amountRaw)),
    [lines],
  )
  const linesWithAmounts: DraftLineInput[] = useMemo(
    () =>
      lines.map((line, index) => ({
        ...line,
        amount: computedCells[index]?.computedValue ?? null,
        amountError: computedCells[index]?.error,
      })),
    [lines, computedCells],
  )

  const draft: DraftInput = useMemo(
    () => ({
      journal_code: journalCode,
      entry_date: entryDate,
      description,
      lines: linesWithAmounts,
    }),
    [journalCode, entryDate, description, linesWithAmounts],
  )
  const validation = useMemo(
    () => validateDraft(draft, { accounts, journals, thirdParties, taxRules }),
    [draft, accounts, journals, thirdParties, taxRules],
  )

  const keyboard = useGridKeyboard(lines.length, 1, {
    onEnter: () => undefined,
    onEscape: () => undefined,
    onTab: () => undefined,
  })

  // Remet le focus DOM sur la cellule montant ciblée après un déplacement
  // clavier (l'input édité est démonté à la validation).
  useEffect(() => {
    if (keyboard.focused !== null && keyboard.editing === null) {
      const cell = document.querySelector<HTMLButtonElement>(
        `#ledger-amount-${keyboard.focused.row} button`,
      )
      cell?.focus()
    }
  }, [keyboard.focused, keyboard.editing])

  const updateLine = (key: string, patch: Partial<FormLine>) => {
    setLines((current) => current.map((line) => (line.key === key ? { ...line, ...patch } : line)))
  }

  const handleSubmit = async () => {
    setSubmitErrors([])
    setSubmitFailure(null)
    setDecision(null)
    if (dateInvalid) {
      setSubmitErrors(["Date invalide : saisissez une date réelle au format jj/mm/aaaa."])
      return
    }
    if (!validation.ok) {
      setSubmitErrors(validation.errors)
      return
    }
    setSubmitting(true)
    try {
      const response = await submitJournalEntry(tenantId, toSubmitRequest(draft))
      setDecision(response)
      onSubmitted(response)
      if (response.status === "POSTED") {
        setJournalCode("")
        setEntryDate(todayIso())
        setDescription("")
        setLines([emptyLine(), emptyLine()])
      }
    } catch (error) {
      // Rejet backend affiché tel quel (message d'erreur du serveur).
      setSubmitFailure(
        isApiError(error) ? error.message : error instanceof Error ? error.message : "Erreur inconnue",
      )
    } finally {
      setSubmitting(false)
    }
  }

  const delta = validation.debitTotal.minus(validation.creditTotal)

  return (
    <section aria-label="Saisie d'écriture" className="space-y-3 rounded-md border p-4">
      <h2 className="text-lg font-semibold">Nouvelle écriture</h2>

      <div className="flex flex-wrap gap-3">
        <label className="flex flex-col gap-1 text-sm">
          Journal
          <select
            value={journalCode}
            onChange={(event) => setJournalCode(event.target.value)}
            className="rounded border bg-background px-2 py-1"
          >
            <option value="">— Choisir —</option>
            {active.map((journal) => (
              <option key={journal.code} value={journal.code}>
                {journal.code} — {journal.label}
              </option>
            ))}
          </select>
        </label>
        <DateField
          label="Date"
          value={entryDate}
          required
          onChange={setEntryDate}
          onInvalidChange={setDateInvalid}
          labelClassName="flex flex-col gap-1 text-sm"
          inputClassName="rounded border bg-background px-2 py-1"
        />
        <label className="flex grow flex-col gap-1 text-sm">
          Libellé
          <input
            type="text"
            value={description}
            onChange={(event) => setDescription(event.target.value)}
            placeholder="Ex. Facture fournisseur…"
            className="rounded border bg-background px-2 py-1"
          />
        </label>
      </div>

      <div className="relative overflow-x-auto">
        <table className="w-full border-collapse text-sm">
          <thead>
            <tr className="border-b text-left text-muted-foreground">
              <th scope="col" className="px-1 py-1 font-medium">Ligne</th>
              <th scope="col" className="px-1 py-1 font-medium">Compte *</th>
              <th scope="col" className="px-1 py-1 font-medium">Sens</th>
              <th scope="col" className="px-1 py-1 text-right font-medium">Montant XOF *</th>
              <th scope="col" className="px-1 py-1 font-medium">Rôle</th>
              <th scope="col" className="px-1 py-1 font-medium">Tiers</th>
              <th scope="col" className="px-1 py-1 font-medium">Règle fiscale</th>
              <th scope="col" className="px-1 py-1 font-medium">Libellé ligne</th>
              <th scope="col" className="px-1 py-1 font-medium">
                <span className="sr-only">Supprimer</span>
              </th>
            </tr>
          </thead>
          <tbody>
            {lines.map((line, index) => {
              const cell = computedCells[index]
              const isFocused =
                keyboard.focused !== null && keyboard.focused.row === index
              const isEditing =
                keyboard.editing !== null && keyboard.editing.row === index
              return (
                <tr key={line.key} className="border-b align-top">
                  <td className="px-1 py-1 text-muted-foreground">A{index + 1}</td>
                  <td className="px-1 py-1">
                    <select
                      aria-label={`Compte de la ligne ${index + 1}`}
                      value={line.account_code}
                      onChange={(event) => updateLine(line.key, { account_code: event.target.value })}
                      className="w-36 rounded border bg-background px-1 py-0.5"
                    >
                      <option value="">— Choisir —</option>
                      {postable.map((account) => (
                        <option key={account.code} value={account.code}>
                          {account.code} — {account.label}
                        </option>
                      ))}
                    </select>
                  </td>
                  <td className="px-1 py-1">
                    <select
                      aria-label={`Sens de la ligne ${index + 1}`}
                      value={line.side}
                      onChange={(event) =>
                        updateLine(line.key, { side: event.target.value as "DEBIT" | "CREDIT" })
                      }
                      className="rounded border bg-background px-1 py-0.5"
                    >
                      <option value="DEBIT">Débit</option>
                      <option value="CREDIT">Crédit</option>
                    </select>
                  </td>
                  <td className="px-1 py-1">
                    <div id={`ledger-amount-${index}`}>
                      <EditableCell
                        rawInput={line.amountRaw}
                        computedValue={cell?.computedValue ?? null}
                        error={cell?.error}
                        editing={isEditing}
                        focused={isFocused}
                        onCommit={(rawInput) => updateLine(line.key, { amountRaw: rawInput })}
                        onCancel={() => keyboard.stopEditing()}
                        onFocusCell={() => keyboard.moveTo({ row: index, column: 0 })}
                        onKeyDown={(event) => keyboard.onKeyDown(event, { row: index, column: 0 })}
                      />
                    </div>
                    {cell?.error !== undefined && (
                      <p className="text-xs text-destructive">{cell.error}</p>
                    )}
                    {cell?.computedValue !== null &&
                      cell.computedValue !== undefined &&
                      !cell.computedValue.isInteger() && (
                        <p className="text-xs text-destructive">
                          Résultat fractionnaire : invalide pour la comptabilisation.
                        </p>
                      )}
                  </td>
                  <td className="px-1 py-1">
                    <select
                      aria-label={`Rôle de la ligne ${index + 1}`}
                      value={line.line_role}
                      onChange={(event) =>
                        updateLine(line.key, { line_role: event.target.value as DraftLineInput["line_role"] })
                      }
                      className="rounded border bg-background px-1 py-0.5"
                    >
                      {LINE_ROLES.map((role) => (
                        <option key={role} value={role}>
                          {role}
                        </option>
                      ))}
                    </select>
                  </td>
                  <td className="px-1 py-1">
                    <select
                      aria-label={`Tiers de la ligne ${index + 1}`}
                      value={line.third_party_id ?? ""}
                      onChange={(event) =>
                        updateLine(line.key, { third_party_id: event.target.value === "" ? null : event.target.value })
                      }
                      className="w-32 rounded border bg-background px-1 py-0.5"
                    >
                      <option value="">— Aucun —</option>
                      {thirdParties.map((thirdParty) => (
                        <option key={thirdParty.id} value={thirdParty.id}>
                          {thirdParty.name}
                        </option>
                      ))}
                    </select>
                  </td>
                  <td className="px-1 py-1">
                    <select
                      aria-label={`Règle fiscale de la ligne ${index + 1}`}
                      value={line.tax_rule_id ?? ""}
                      onChange={(event) =>
                        updateLine(line.key, { tax_rule_id: event.target.value === "" ? null : event.target.value })
                      }
                      className="w-36 rounded border bg-background px-1 py-0.5"
                    >
                      <option value="">— Aucune —</option>
                      {taxRules.map((rule) => (
                        <option key={rule.id} value={rule.id}>
                          {rule.id}
                          {rule.verified ? "" : " (non vérifiée — HITL)"}
                        </option>
                      ))}
                    </select>
                    {taxRules.length === 0 && (
                      <span className="mt-0.5 block text-xs text-muted-foreground">
                        Catalogue indisponible
                      </span>
                    )}
                  </td>
                  <td className="px-1 py-1">
                    <input
                      type="text"
                      aria-label={`Libellé de la ligne ${index + 1}`}
                      value={line.label ?? ""}
                      onChange={(event) =>
                        updateLine(line.key, { label: event.target.value === "" ? null : event.target.value })
                      }
                      className="w-28 rounded border bg-background px-1 py-0.5"
                    />
                  </td>
                  <td className="px-1 py-1">
                    <Button
                      type="button"
                      variant="ghost"
                      size="sm"
                      disabled={lines.length <= 2}
                      onClick={() => setLines((current) => current.filter((l) => l.key !== line.key))}
                    >
                      Retirer
                    </Button>
                  </td>
                </tr>
              )
            })}
          </tbody>
          <tfoot>
            <tr className="font-medium">
              <td colSpan={3} className="px-1 py-1 text-right">Totaux</td>
              <td className="px-1 py-1 text-right">
                <span className="block text-xs text-muted-foreground">
                  Débit {formatXof(validation.debitTotal)}
                </span>
                <span className="block text-xs text-muted-foreground">
                  Crédit {formatXof(validation.creditTotal)}
                </span>
                <span className={cn("block text-sm", !delta.equals(new Decimal(0)) && "text-destructive")}>
                  Écart {formatXof(delta)}
                </span>
              </td>
              <td colSpan={5} />
            </tr>
          </tfoot>
        </table>
      </div>

      <p className="text-xs text-muted-foreground">
        Montant : entier XOF ou formule (`=A1*1.18`, `=SUM(A1:A2)`, `=ROUND(A1*0.18)`).
        `A1` = montant de la ligne 1. Un résultat fractionnaire est invalide pour la
        comptabilisation. Flèches : naviguer · Entrée : valider et descendre · Échap : annuler.
      </p>

      <div className="flex flex-wrap items-center gap-2">
        <Button type="button" variant="outline" onClick={() => setLines((current) => [...current, emptyLine()])}>
          Ajouter une ligne
        </Button>
        <Button type="button" onClick={() => void handleSubmit()} disabled={submitting || !validation.ok}>
          {submitting ? "Soumission…" : "Soumettre le brouillon"}
        </Button>
        {!validation.ok && (
          <span className="text-xs text-muted-foreground">
            Complétez le brouillon (≥ 2 lignes, débit = crédit) pour soumettre.
          </span>
        )}
      </div>

      {submitErrors.length > 0 && (
        <ul role="alert" className="space-y-0.5 rounded border border-destructive/40 bg-destructive/10 p-2 text-sm text-destructive">
          {submitErrors.map((error) => (
            <li key={error}>{error}</li>
          ))}
        </ul>
      )}
      {submitFailure !== null && (
        <p role="alert" className="rounded border border-destructive/40 bg-destructive/10 p-2 text-sm text-destructive">
          Rejet du backend : {submitFailure}
        </p>
      )}
      {decision !== null && (
        <div
          role="status"
          className={cn(
            "rounded border p-2 text-sm",
            decision.status === "POSTED"
              ? "border-green-600/40 bg-green-600/10"
              : "border-amber-600/40 bg-amber-600/10",
          )}
        >
          <p className="font-medium">
            {decision.status === "POSTED"
              ? `Écriture comptabilisée (POSTED) — ${decision.id}`
              : `En attente de validation humaine (PENDING_HITL) — ${decision.id}`}
          </p>
          <p>Total : {formatXof(decision.total_xof)} · Journal {decision.journal_code} · {decision.entry_date}</p>
          {decision.hitl_task_id !== null && <p>Tâche HITL : {decision.hitl_task_id}</p>}
          {decision.reasons.length > 0 && (
            <ul className="mt-1 space-y-0.5">
              {decision.reasons.map((reason, index) => (
                <li key={`${reason.code}-${index}`}>
                  {reason.code} ({reason.severity})
                  {reason.detail !== null && reason.detail !== "" ? ` — ${reason.detail}` : ""}
                </li>
              ))}
            </ul>
          )}
        </div>
      )}
    </section>
  )
}
