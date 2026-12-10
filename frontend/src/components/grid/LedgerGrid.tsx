// Grille du journal (FRONTEND.md §5.A, issue #64) : TanStack Table +
// TanStack Virtual (50 000+ lignes sans gonfler le DOM), tri, sélection
// multi-lignes, navigation clavier (flèches / Entrée pour ouvrir le
// détail). Lecture seule : aucune écriture n'est éditable ici
// (immutabilité POSTED, §6.5) — l'édition en ligne vit dans le
// formulaire de saisie (`EntryForm`), seul endroit où elle est légale.

import { useMemo, useRef, useState } from "react"
import {
  flexRender,
  type ColumnDef,
  type RowSelectionState,
  type SortingState,
} from "@tanstack/react-table"
import {
  getCoreRowModel,
  getSortedRowModel,
  legacyCreateColumnHelper,
  useLegacyTable,
  type LegacyFeatures,
} from "@tanstack/react-table/legacy"
import { useVirtualizer } from "@tanstack/react-virtual"
import Decimal from "decimal.js"
import { formatXof, parseXof } from "@/lib/money.ts"
import type { JournalEntryView } from "@/features/ledger/entries.ts"
import { cn } from "@/lib/utils.ts"

const columnHelper = legacyCreateColumnHelper<JournalEntryView>()

const STATUS_LABELS: Record<JournalEntryView["status"], string> = {
  DRAFT: "Brouillon",
  PENDING_HITL: "En attente HITL",
  POSTED: "Comptabilisée",
  REJECTED: "Rejetée",
}

export type LedgerGridProps = {
  entries: JournalEntryView[]
  loading: boolean
  /** Écriture sélectionnée (détail) — null si aucune. */
  selectedId: string | null
  onSelect: (entry: JournalEntryView | null) => void
  onSelectionChange?: (entries: JournalEntryView[]) => void
}

const ROW_HEIGHT = 36

export function LedgerGrid({ entries, loading, selectedId, onSelect, onSelectionChange }: LedgerGridProps) {
  const [sorting, setSorting] = useState<SortingState>([{ id: "entry_date", desc: true }])
  const [rowSelection, setRowSelection] = useState<RowSelectionState>({})
  const scrollRef = useRef<HTMLDivElement>(null)

  // `any` : les colonnes d'accès (valeur string) et d'affichage (valeur
  // unknown) forment une union que le type `ColumnDef<…, unknown>` de
  // TanStack Table v9 refuse par invariance des templates ; `any` est
  // le type attendu par l'API historique (`ColumnDef<TData, any>[]`).
  const columns: ColumnDef<LegacyFeatures, JournalEntryView, any>[] = useMemo(
    () => [
      columnHelper.display({
        id: "select",
        header: ({ table }) => (
          <input
            type="checkbox"
            aria-label="Tout sélectionner"
            checked={table.getIsAllRowsSelected()}
            onChange={table.getToggleAllRowsSelectedHandler()}
          />
        ),
        cell: ({ row }) => (
          <input
            type="checkbox"
            aria-label={`Sélectionner l'écriture ${row.original.id}`}
            checked={row.getIsSelected()}
            onChange={row.getToggleSelectedHandler()}
            onClick={(event) => event.stopPropagation()}
          />
        ),
      }),
      columnHelper.accessor("entry_date", {
        header: "Date",
        cell: (info) => info.getValue(),
      }),
      columnHelper.accessor("journal_code", {
        header: "Journal",
        cell: (info) => info.getValue(),
      }),
      columnHelper.accessor("description", {
        header: "Libellé",
        cell: (info) => <span className="block max-w-64 truncate">{info.getValue()}</span>,
      }),
      columnHelper.accessor("status", {
        header: "Statut",
        cell: (info) => STATUS_LABELS[info.getValue() as JournalEntryView["status"]],
      }),
      columnHelper.accessor("total_xof", {
        header: "Total",
        cell: (info) => formatXof(parseXof(info.getValue())),
      }),
      columnHelper.display({
        id: "lines",
        header: "Lignes",
        cell: ({ row }) => String(row.original.lines.length),
      }),
    ],
    [],
  )

  const table = useLegacyTable({
    data: entries,
    columns,
    state: { sorting, rowSelection },
    onSortingChange: setSorting,
    onRowSelectionChange: (updater) => {
      setRowSelection(updater)
      const next = typeof updater === "function" ? updater(rowSelection) : updater
      onSelectionChange?.(entries.filter((entry) => next[entry.id] === true))
    },
    getCoreRowModel: getCoreRowModel(),
    getSortedRowModel: getSortedRowModel(),
    getRowId: (row) => row.id,
  })

  const rows = table.getRowModel().rows
  // `useVirtualizer` renvoie des fonctions non mémorisables (React
  // Compiler saute l'optimisation de ce composant) : c'est le patron
  // documenté de TanStack Virtual, la grille ne dépend pas du compilateur.
  // eslint-disable-next-line react/incompatible-library
  const virtualizer = useVirtualizer({
    count: rows.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => ROW_HEIGHT,
    overscan: 10,
  })
  const virtualRows = virtualizer.getVirtualItems()

  const selectedTotal = useMemo(() => {
    const selected = entries.filter((entry) => rowSelection[entry.id] === true)
    return selected.reduce((total, entry) => total.plus(parseXof(entry.total_xof)), new Decimal(0))
  }, [entries, rowSelection])
  const selectedCount = Object.values(rowSelection).filter(Boolean).length

  return (
    <div className="space-y-1">
      <div
        ref={scrollRef}
        tabIndex={0}
        role="grid"
        aria-label="Journal des écritures"
        aria-rowcount={rows.length}
        className="max-h-[480px] overflow-auto rounded-md border"
      >
        <table className="w-full border-collapse text-sm">
          <thead className="sticky top-0 z-10 bg-muted">
            {table.getHeaderGroups().map((headerGroup) => (
              <tr key={headerGroup.id}>
                {headerGroup.headers.map((header) => (
                  <th
                    key={header.id}
                    scope="col"
                    className="border-b px-2 py-1.5 text-left font-medium"
                  >
                    {header.isPlaceholder ? null : (
                      <button
                        type="button"
                        disabled={!header.column.getCanSort()}
                        onClick={header.column.getToggleSortingHandler()}
                        className={cn("text-left", header.column.getCanSort() && "hover:underline")}
                      >
                        {flexRender(header.column.columnDef.header, header.getContext())}
                        {header.column.getIsSorted() === "asc"
                          ? " ↑"
                          : header.column.getIsSorted() === "desc"
                            ? " ↓"
                            : ""}
                      </button>
                    )}
                  </th>
                ))}
              </tr>
            ))}
          </thead>
          <tbody>
            {loading && rows.length === 0 ? (
              <tr>
                <td colSpan={columns.length} className="px-2 py-4 text-center text-muted-foreground">
                  Chargement des écritures…
                </td>
              </tr>
            ) : rows.length === 0 ? (
              <tr>
                <td colSpan={columns.length} className="px-2 py-4 text-center text-muted-foreground">
                  Aucune écriture pour ces filtres.
                </td>
              </tr>
            ) : (
              <>
                {virtualRows.length > 0 && virtualRows[0].start > 0 && (
                  <tr aria-hidden="true" style={{ height: `${virtualRows[0].start}px` }}>
                    <td colSpan={columns.length} />
                  </tr>
                )}
                {virtualRows.map((virtualRow) => {
                  const row = rows[virtualRow.index]
                  const isSelected = row.original.id === selectedId
                  return (
                    <tr
                      key={row.id}
                      onClick={() => onSelect(isSelected ? null : row.original)}
                      onKeyDown={(event) => {
                        if (event.key === "Enter") {
                          event.preventDefault()
                          onSelect(isSelected ? null : row.original)
                        }
                      }}
                      tabIndex={0}
                      aria-selected={isSelected}
                      className={cn(
                        "cursor-pointer border-b",
                        isSelected ? "bg-accent" : "hover:bg-muted/50",
                        row.getIsSelected() && "bg-accent/50",
                      )}
                      style={{ height: `${ROW_HEIGHT}px` }}
                    >
                      {row.getVisibleCells().map((cell) => (
                        <td key={cell.id} className="px-2 py-1.5">
                          {flexRender(cell.column.columnDef.cell, cell.getContext())}
                        </td>
                      ))}
                    </tr>
                  )
                })}
                {virtualRows.length > 0 && (
                  <tr
                    aria-hidden="true"
                    style={{
                      height: `${Math.max(virtualizer.getTotalSize() - (virtualRows[virtualRows.length - 1].end ?? 0), 0)}px`,
                    }}
                  >
                    <td colSpan={columns.length} />
                  </tr>
                )}
              </>
            )}
          </tbody>
        </table>
      </div>
      <p aria-live="polite" className="text-xs text-muted-foreground">
        {rows.length} écriture{rows.length > 1 ? "s" : ""} chargée{rows.length > 1 ? "s" : ""}
        {selectedCount > 0 &&
          ` · ${selectedCount} sélectionnée${selectedCount > 1 ? "s" : ""} : ${formatXof(selectedTotal)}`}
      </p>
    </div>
  )
}
