// Champ date jj/mm/aaaa (#170) : remplace les champs natifs
// dont l'ordre jour/mois dépend de la langue du navigateur.
// La valeur échangée avec le parent reste ISO AAAA-MM-JJ (ou ""
// pour un filtre vidé) ; une saisie incomplète ou impossible
// n'est jamais transmise — le parent garde sa dernière valeur
// valide et aucun appel ne part sur la valeur refusée. Pour une
// date obligatoire, `onInvalidChange` permet de bloquer l'envoi
// tant que le texte affiché n'est pas une date réelle.

import { useEffect, useId, useRef, useState } from "react"
import { frenchDateToIso, isoToFrenchDate, maskFrenchDateInput } from "@/lib/dateField.ts"
import { cn } from "@/lib/utils.ts"

export type DateFieldProps = {
  label: string
  /** Valeur ISO AAAA-MM-JJ, ou "" (aucune borne). */
  value: string
  onChange: (iso: string) => void
  required?: boolean
  /** Texte affiché invalide (incomplet, impossible, ou vide si requis). */
  onInvalidChange?: (invalid: boolean) => void
  /** Invalidité externe (ex. période inversée), en plus du format. */
  ariaInvalid?: boolean
  labelClassName?: string
  inputClassName?: string
}

export function DateField({
  label,
  value,
  onChange,
  required = false,
  onInvalidChange,
  ariaInvalid = false,
  labelClassName,
  inputClassName,
}: DateFieldProps) {
  const rawId = useId().replace(/[^a-zA-Z0-9_-]/g, "")
  const inputId = `date-${rawId}`
  const helpId = `${inputId}-aide`
  const errorId = `${inputId}-erreur`
  const [text, setText] = useState(() => isoToFrenchDate(value))
  const [blurred, setBlurred] = useState(false)
  const lastValue = useRef(value)

  // Synchronisation externe (réinitialisation, brouillon
  // pré-rempli) : ne jamais écraser une saisie en cours, le
  // parent ne change que sur valeur valide ou vidage.
  useEffect(() => {
    if (value !== lastValue.current) {
      lastValue.current = value
      setText(isoToFrenchDate(value))
      setBlurred(false)
    }
  }, [value])

  const iso = text === "" ? null : frenchDateToIso(text)
  const invalid = text === "" ? required : iso === null
  // Erreur visible : date complète mais impossible tout de suite,
  // saisie incomplète/vide requise au départ du champ.
  const showError = invalid && (blurred || text.length >= 10)

  useEffect(() => {
    onInvalidChange?.(invalid)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [invalid])

  function handleChange(raw: string) {
    const masked = maskFrenchDateInput(raw)
    setText(masked)
    if (masked === "") {
      if (!required) {
        lastValue.current = ""
        onChange("")
      }
      return
    }
    const parsed = frenchDateToIso(masked)
    if (parsed !== null) {
      lastValue.current = parsed
      onChange(parsed)
    }
    // Incomplet/impossible : rien n'est transmis.
  }

  return (
    <div className={cn("grid gap-1", labelClassName)}>
      <label htmlFor={inputId}>{label}</label>
      <input
        id={inputId}
        type="text"
        inputMode="numeric"
        autoComplete="off"
        placeholder="jj/mm/aaaa"
        value={text}
        required={required}
        aria-invalid={ariaInvalid || showError}
        aria-describedby={showError ? `${helpId} ${errorId}` : helpId}
        onChange={(event) => handleChange(event.target.value)}
        onBlur={() => {
          setBlurred(true)
          if (iso !== null) setText(isoToFrenchDate(iso))
        }}
        className={inputClassName}
      />
      <span id={helpId} className="text-[11px] font-normal text-[var(--review-dim,#666)]">
        Format jj/mm/aaaa
      </span>
      {showError ? (
        <span id={errorId} role="alert" className="text-[11px] font-semibold text-[var(--review-red,#b91c1c)]">
          {text === ""
            ? "Date obligatoire : saisissez jj/mm/aaaa."
            : "Date invalide : saisissez une date réelle au format jj/mm/aaaa."}
        </span>
      ) : null}
    </div>
  )
}
