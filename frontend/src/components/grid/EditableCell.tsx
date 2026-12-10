// Cellule éditable à double valeur (FRONTEND.md §4) : en affichage elle
// montre le montant calculé formaté, en édition la saisie brute
// (`rawInput`, formule comprise). Un coin « fx » signale une formule ; un
// résultat fractionnaire est affiché en erreur (invalide pour la
// comptabilisation, jamais arrondi en silence).

import { useRef } from "react"
import Decimal from "decimal.js"
import { formatXof } from "@/lib/money.ts"
import { isFormula, isIntegerXof } from "./formulas.ts"
import { cn } from "@/lib/utils.ts"

export type EditableCellProps = {
  /** Saisie brute affichée en édition. */
  rawInput: string
  /** Montant calculé, null si vide ou en erreur. */
  computedValue: Decimal | null
  /** Erreur d'évaluation ou de validation, le cas échéant. */
  error?: string
  /** Vrai quand la cellule est en cours d'édition. */
  editing: boolean
  /** Vrai quand la cellule est ciblée au clavier. */
  focused: boolean
  disabled?: boolean
  /** Appelé à la validation (Entrée, Tab, blur). */
  onCommit: (rawInput: string) => void
  /** Appelé à l'annulation (Échap). */
  onCancel: () => void
  onFocusCell: () => void
  onKeyDown: (event: React.KeyboardEvent) => void
}

export function EditableCell({
  rawInput,
  computedValue,
  error,
  editing,
  focused,
  disabled = false,
  onCommit,
  onCancel,
  onFocusCell,
  onKeyDown,
}: EditableCellProps) {
  // Input non contrôlé : `defaultValue` + `key` réinitialisent la saisie
  // à chaque session d'édition, sans état synchronisé par effet.
  const inputRef = useRef<HTMLInputElement>(null)
  const readDraft = () => inputRef.current?.value ?? rawInput

  const fractional = computedValue !== null && !isIntegerXof(computedValue)
  const hasError = error !== undefined || fractional

  if (editing && !disabled) {
    return (
      <input
        ref={inputRef}
        key={rawInput}
        // eslint-disable-next-line jsx-a11y/no-autofocus
        autoFocus
        defaultValue={rawInput}
        aria-label="Montant (entier XOF ou formule)"
        aria-invalid={hasError}
        className="w-full rounded border border-ring bg-background px-1 py-0.5 text-right text-sm outline-none"
        onBlur={() => onCommit(readDraft())}
        onKeyDown={(event) => {
          if (event.key === "Escape") {
            event.preventDefault()
            onCancel()
          } else if (event.key === "Enter" || event.key === "Tab") {
            // Valider d'abord la saisie, puis laisser la grille déplacer
            // le focus (Entrée : ligne suivante, Tab : colonne suivante).
            onCommit(readDraft())
            onKeyDown(event)
          } else {
            onKeyDown(event)
          }
        }}
      />
    )
  }

  return (
    <button
      type="button"
      disabled={disabled}
      onClick={onFocusCell}
      onFocus={onFocusCell}
      onKeyDown={onKeyDown}
      aria-label={
        computedValue === null
          ? "Montant vide"
          : `Montant ${formatXof(computedValue)}${isFormula(rawInput) ? " (formule)" : ""}`
      }
      title={hasError ? (error ?? "Résultat fractionnaire : invalide pour la comptabilisation") : rawInput}
      className={cn(
        "relative block w-full rounded px-1 py-0.5 text-right text-sm outline-none",
        focused && "ring-2 ring-ring",
        hasError && "bg-destructive/10 text-destructive",
        disabled && "opacity-60",
      )}
    >
      {computedValue === null ? (
        <span className="text-muted-foreground">—</span>
      ) : (
        formatXof(computedValue)
      )}
      {isFormula(rawInput) && (
        <span aria-hidden="true" className="absolute left-0 top-0 text-[0.6rem] leading-none text-muted-foreground">
          fx
        </span>
      )}
    </button>
  )
}
