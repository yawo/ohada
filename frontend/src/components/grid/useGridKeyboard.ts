// Navigation clavier type Excel pour les grilles (FRONTEND.md §5.A) :
// flèches entre cellules, Entrée pour valider et descendre, Échap pour
// annuler, Tab pour aller à droite. La cellule ciblée est identifiée par
// `{ row, column }` ; le composant propriétaire rend l'éditeur quand la
// cellule ciblée est en édition.

import { useCallback, useState } from "react"

export type GridPosition = { row: number; column: number }

export type GridKeyboardHandlers = {
  /** Entrée : valider la cellule courante puis descendre d'une ligne. */
  onEnter: (position: GridPosition) => void
  /** Échap : annuler l'édition courante. */
  onEscape: (position: GridPosition) => void
  /** Tab : valider puis aller à droite (ou à la ligne suivante). */
  onTab: (position: GridPosition) => void
  /** Flèche ou déplacement : la cellule ciblée change. */
  onMove?: (position: GridPosition) => void
}

export function useGridKeyboard(
  rowCount: number,
  columnCount: number,
  handlers: GridKeyboardHandlers,
) {
  const [focused, setFocused] = useState<GridPosition | null>(null)
  const [editing, setEditing] = useState<GridPosition | null>(null)

  const clamp = useCallback(
    (position: GridPosition): GridPosition => ({
      row: Math.min(Math.max(position.row, 0), Math.max(rowCount - 1, 0)),
      column: Math.min(Math.max(position.column, 0), Math.max(columnCount - 1, 0)),
    }),
    [rowCount, columnCount],
  )

  const moveTo = useCallback(
    (position: GridPosition) => {
      const next = clamp(position)
      setFocused(next)
      setEditing(null)
      handlers.onMove?.(next)
    },
    [clamp, handlers],
  )

  const startEditing = useCallback(
    (position: GridPosition) => {
      const next = clamp(position)
      setFocused(next)
      setEditing(next)
    },
    [clamp],
  )

  const stopEditing = useCallback(() => setEditing(null), [])

  const onKeyDown = useCallback(
    (event: React.KeyboardEvent, position: GridPosition) => {
      const isEditing = editing !== null && editing.row === position.row && editing.column === position.column
      if (event.key === "Escape") {
        event.preventDefault()
        setEditing(null)
        handlers.onEscape(position)
        return
      }
      if (isEditing) {
        // En édition, Entrée/Tab valident (le composant appelle onEnter /
        // onTab à la validation) ; les flèches restent dans l'input.
        if (event.key === "Enter") {
          event.preventDefault()
          setEditing(null)
          handlers.onEnter(position)
          moveTo({ row: position.row + 1, column: position.column })
        } else if (event.key === "Tab") {
          event.preventDefault()
          setEditing(null)
          handlers.onTab(position)
          const nextColumn = position.column + 1
          moveTo(
            nextColumn < columnCount
              ? { row: position.row, column: nextColumn }
              : { row: position.row + 1, column: 0 },
          )
        }
        return
      }
      if (event.key === "ArrowDown") {
        event.preventDefault()
        moveTo({ row: position.row + 1, column: position.column })
      } else if (event.key === "ArrowUp") {
        event.preventDefault()
        moveTo({ row: position.row - 1, column: position.column })
      } else if (event.key === "ArrowRight") {
        event.preventDefault()
        moveTo({ row: position.row, column: position.column + 1 })
      } else if (event.key === "ArrowLeft") {
        event.preventDefault()
        moveTo({ row: position.row, column: position.column - 1 })
      } else if (event.key === "Enter") {
        event.preventDefault()
        startEditing(position)
      }
    },
    [columnCount, editing, handlers, moveTo, startEditing],
  )

  return { focused, editing, moveTo, startEditing, stopEditing, onKeyDown }
}
