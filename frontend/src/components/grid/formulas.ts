// Adaptateur formules (FRONTEND.md §4, issue #64) : cellules à double
// valeur rawInput / computedValue, résultats arrondis à l'entier XOF.
//
// Écart documenté avec FRONTEND.md §4 : `@sheetxl/formulas` 1.0.7 ne
// publie que le registre de fonctions (`initialize`) et les interfaces de
// contexte (`@sheetxl/primitives`) — il n'expose aucun point d'entrée
// public « évaluer cette formule sur cette grille ». Le moteur de calcul
// (classeur) vit dans `@sheetxl/sdk`, licence commerciale, que FRONTEND.md
// §4 interdit d'importer. L'adaptateur implémente donc le sous-ensemble
// documenté ci-dessous avec `decimal.js` (échelle 0, jamais `number`),
// derrière la même interface : si le SDK est acquis un jour, seul
// `evaluateFormula` change. Aucun import `@sheetxl/*` n'est fait ici —
// un import inutilisé casserait le lint et un appel à `initialize` avec
// des arguments devinés casserait à l'exécution.
//
// Sous-ensemble supporté :
// - littéraux entiers/décimaux, `+ - * / % ^`, parenthèses, `-` unaire
// - références de cellules `A1` (colonne A = montant de la ligne, ligne
//   1 = première ligne) et plages `A1:A3` (dans SUM/MIN/MAX)
// - fonctions `SUM`, `ROUND(x[, n])`, `MIN`, `MAX`, `ABS`, `IF(cond, a, b)`
// - comparaisons `> < >= <= = <>` (pour IF uniquement)
// Tout le reste (chaînes, autres fonctions, références hors grille) est
// une erreur explicite, jamais une valeur silencieuse.

import Decimal from "decimal.js"

const FormulaDecimal = Decimal.clone({
  precision: 40,
  rounding: Decimal.ROUND_HALF_UP,
})

/** Grille de valeurs calculées (indices 0-based, comme TanStack). */
export type FormulaGrid = {
  /** Valeur calculée de la cellule, ou null si absente/non calculée. */
  getValueAt: (column: number, row: number) => Decimal | null
  rowCount: number
  columnCount: number
}

/** Cellule à double valeur (FRONTEND.md §4). */
export type DualValueCell = {
  /** Ce que l'utilisateur a tapé (`"=A1*1.18"` ou `"45000"`). */
  rawInput: string
  /** Montant calculé, null si vide ou en erreur. */
  computedValue: Decimal | null
  /** Erreur d'évaluation, le cas échéant. */
  error?: string
}

export type FormulaResult =
  | { ok: true; value: Decimal }
  | { ok: false; error: string }

/** Vrai si la saisie est une formule (commence par `=`). */
export function isFormula(rawInput: string): boolean {
  return rawInput.trimStart().startsWith("=")
}

/** `A` -> 0, `Z` -> 25, `AA` -> 26. */
export function columnLettersToIndex(letters: string): number {
  let index = 0
  for (const char of letters.toUpperCase()) {
    index = index * 26 + (char.charCodeAt(0) - 64)
  }
  return index - 1
}

/** `A1` -> `{ column: 0, row: 0 }`, null si la forme est invalide. */
export function cellRefToCoords(ref: string): {
  column: number
  row: number
} | null {
  const match = /^([A-Za-z]+)([0-9]+)$/.exec(ref)
  if (match === null) return null
  const row = Number(match[2]) - 1
  if (!Number.isInteger(row) || row < 0) return null
  return { column: columnLettersToIndex(match[1]), row }
}

function coordsToRef(column: number, row: number): string {
  let letters = ""
  let index = column + 1
  while (index > 0) {
    const remainder = (index - 1) % 26
    letters = String.fromCharCode(65 + remainder) + letters
    index = Math.floor((index - 1) / 26)
  }
  return `${letters}${row + 1}`
}

/** Vrai si le montant est un entier XOF valide pour la comptabilisation. */
export function isIntegerXof(value: Decimal): boolean {
  return value.isInteger()
}

/** Arrondit à l'entier XOF (ROUND_HALF_UP, échelle 0). */
export function roundToIntegerXof(value: Decimal): Decimal {
  return value.toDecimalPlaces(0, Decimal.ROUND_HALF_UP)
}

type Token =
  | { kind: "number"; value: string }
  | { kind: "ident"; value: string }
  | { kind: "op"; value: string }
  | { kind: "lparen" }
  | { kind: "rparen" }
  | { kind: "comma" }
  | { kind: "colon" }

const TOKEN_PATTERN =
  /\s*(?:(\d+(?:\.\d+)?)|([A-Za-z_][A-Za-z0-9_]*)|(>=|<=|<>|[+\-*/%^(),:=<>]))/y

function tokenize(source: string): Token[] {
  const tokens: Token[] = []
  let position = 0
  while (position < source.length) {
    TOKEN_PATTERN.lastIndex = position
    const match = TOKEN_PATTERN.exec(source)
    if (match === null || match.index !== position) {
      throw new Error(`Caractère invalide dans la formule à la position ${position + 1}`)
    }
    position = TOKEN_PATTERN.lastIndex
    const [number, ident, op] = [match[1], match[2], match[3]]
    if (number !== undefined) tokens.push({ kind: "number", value: number })
    else if (ident !== undefined) tokens.push({ kind: "ident", value: ident })
    else if (op !== undefined) {
      if (op === "(") tokens.push({ kind: "lparen" })
      else if (op === ")") tokens.push({ kind: "rparen" })
      else if (op === ",") tokens.push({ kind: "comma" })
      else if (op === ":") tokens.push({ kind: "colon" })
      else tokens.push({ kind: "op", value: op })
    }
  }
  return tokens
}

type Value = Decimal | boolean | { range: Decimal[] }

function isDecimal(value: Value): value is Decimal {
  return value instanceof Decimal
}

function asDecimal(value: Value, what: string): Decimal {
  if (!isDecimal(value)) throw new Error(`${what} attend un nombre`)
  return value
}

function flattenArgs(args: Value[]): Decimal[] {
  const out: Decimal[] = []
  for (const arg of args) {
    if (isDecimal(arg)) out.push(arg)
    else if (typeof arg === "object") out.push(...arg.range)
    else throw new Error("Une plage n'est utilisable que dans SUM, MIN ou MAX")
  }
  return out
}

class Parser {
  private position = 0
  private readonly tokens: Token[]
  private readonly grid: FormulaGrid
  private readonly self: { column: number; row: number } | null

  constructor(
    tokens: Token[],
    grid: FormulaGrid,
    self: { column: number; row: number } | null,
  ) {
    this.tokens = tokens
    this.grid = grid
    this.self = self
  }

  parse(): Decimal {
    const value = this.parseComparison()
    if (this.position < this.tokens.length) {
      throw new Error("Fin de formule inattendue")
    }
    return asDecimal(value, "La formule")
  }

  private peek(): Token | undefined {
    return this.tokens[this.position]
  }

  private next(): Token | undefined {
    return this.tokens[this.position++]
  }

  private expect(kind: Token["kind"], what: string): Token {
    const token = this.next()
    if (token === undefined || token.kind !== kind) {
      throw new Error(`« ${what} » attendu dans la formule`)
    }
    return token
  }

  private parseComparison(): Value {
    let left = this.parseAdditive()
    const token = this.peek()
    if (token !== undefined && token.kind === "op") {
      const op = token.value
      if (op === ">" || op === "<" || op === ">=" || op === "<=" || op === "=" || op === "<>") {
        this.next()
        const right = this.parseAdditive()
        const a = asDecimal(left, "La comparaison")
        const b = asDecimal(right, "La comparaison")
        const cmp = a.comparedTo(b)
        if (op === ">") return cmp > 0
        if (op === "<") return cmp < 0
        if (op === ">=") return cmp >= 0
        if (op === "<=") return cmp <= 0
        if (op === "=") return cmp === 0
        return cmp !== 0
      }
    }
    return left
  }

  private parseAdditive(): Value {
    let left = this.parseMultiplicative()
    for (;;) {
      const token = this.peek()
      if (token === undefined || token.kind !== "op" || (token.value !== "+" && token.value !== "-")) break
      this.next()
      const right = this.parseMultiplicative()
      const a = asDecimal(left, "L'addition")
      const b = asDecimal(right, "L'addition")
      left = token.value === "+" ? a.plus(b) : a.minus(b)
    }
    return left
  }

  private parseMultiplicative(): Value {
    let left = this.parsePower()
    for (;;) {
      const token = this.peek()
      if (
        token === undefined ||
        token.kind !== "op" ||
        (token.value !== "*" && token.value !== "/" && token.value !== "%")
      ) {
        break
      }
      this.next()
      const right = this.parsePower()
      const a = asDecimal(left, "L'opération")
      const b = asDecimal(right, "L'opération")
      if (token.value === "*") left = a.times(b)
      else if (token.value === "/") {
        if (b.isZero()) throw new Error("Division par zéro")
        left = a.dividedBy(b)
      } else {
        if (b.isZero()) throw new Error("Modulo par zéro")
        left = a.modulo(b)
      }
    }
    return left
  }

  private parsePower(): Value {
    const left = this.parseUnary()
    const token = this.peek()
    if (token !== undefined && token.kind === "op" && token.value === "^") {
      this.next()
      const right = this.parsePower()
      return asDecimal(left, "La puissance").pow(asDecimal(right, "La puissance"))
    }
    return left
  }

  private parseUnary(): Value {
    const token = this.peek()
    if (token !== undefined && token.kind === "op" && token.value === "-") {
      this.next()
      return asDecimal(this.parseUnary(), "Le signe").negated()
    }
    if (token !== undefined && token.kind === "op" && token.value === "+") {
      this.next()
      return this.parseUnary()
    }
    return this.parsePrimary()
  }

  private parsePrimary(): Value {
    const token = this.next()
    if (token === undefined) throw new Error("Formule incomplète")
    if (token.kind === "number") return new FormulaDecimal(token.value)
    if (token.kind === "lparen") {
      const value = this.parseComparison()
      this.expect("rparen", ")")
      return value
    }
    if (token.kind !== "ident") {
      throw new Error("Nombre, référence ou fonction attendu dans la formule")
    }
    const name = token.value.toUpperCase()
    // Appel de fonction : ident suivi de `(`.
    if (this.peek()?.kind === "lparen") {
      this.next()
      return this.parseFunctionCall(name)
    }
    // Référence de cellule, éventuellement début de plage `A1:A3`.
    const coords = cellRefToCoords(name)
    if (coords === null) throw new Error(`Référence inconnue « ${token.value} »`)
    if (this.peek()?.kind === "colon") {
      this.next()
      const endToken = this.next()
      if (endToken === undefined || endToken.kind !== "ident") {
        throw new Error("Référence de fin de plage attendue après « : »")
      }
      const end = cellRefToCoords(endToken.value.toUpperCase())
      if (end === null) throw new Error(`Référence inconnue « ${endToken.value} »`)
      return { range: this.readRange(coords, end) }
    }
    return this.readCell(coords)
  }

  private parseFunctionCall(name: string): Value {
    const args: Value[] = []
    if (this.peek()?.kind !== "rparen") {
      for (;;) {
        args.push(this.parseComparison())
        const token = this.peek()
        if (token !== undefined && token.kind === "comma") {
          this.next()
          continue
        }
        break
      }
    }
    this.expect("rparen", ")")
    switch (name) {
      case "SUM": {
        return flattenArgs(args).reduce(
          (total, value) => total.plus(value),
          new FormulaDecimal(0),
        )
      }
      case "MIN": {
        const values = flattenArgs(args)
        if (values.length === 0) throw new Error("MIN attend au moins un nombre")
        return Decimal.min(...values)
      }
      case "MAX": {
        const values = flattenArgs(args)
        if (values.length === 0) throw new Error("MAX attend au moins un nombre")
        return Decimal.max(...values)
      }
      case "ABS": {
        if (args.length !== 1) throw new Error("ABS attend exactement un nombre")
        return asDecimal(args[0], "ABS").abs()
      }
      case "ROUND": {
        if (args.length < 1 || args.length > 2) {
          throw new Error("ROUND attend 1 ou 2 arguments")
        }
        const value = asDecimal(args[0], "ROUND")
        const places = args.length === 2 ? asDecimal(args[1], "ROUND") : new FormulaDecimal(0)
        if (!places.isInteger() || places.lt(0) || places.gt(10)) {
          throw new Error("ROUND : le nombre de décimales doit être un entier entre 0 et 10")
        }
        return value.toDecimalPlaces(places.toNumber(), Decimal.ROUND_HALF_UP)
      }
      case "IF": {
        if (args.length !== 3) throw new Error("IF attend exactement 3 arguments")
        const condition = args[0]
        if (typeof condition !== "boolean") {
          throw new Error("IF attend une comparaison en premier argument")
        }
        return condition ? args[1] : args[2]
      }
      default:
        throw new Error(`Fonction inconnue « ${name} » (supportées : SUM, ROUND, MIN, MAX, ABS, IF)`)
    }
  }

  private readCell(coords: { column: number; row: number }): Decimal {
    if (this.self !== null && coords.column === this.self.column && coords.row === this.self.row) {
      throw new Error(`Référence circulaire sur ${coordsToRef(coords.column, coords.row)}`)
    }
    if (
      coords.column < 0 ||
      coords.column >= this.grid.columnCount ||
      coords.row < 0 ||
      coords.row >= this.grid.rowCount
    ) {
      throw new Error(`Cellule ${coordsToRef(coords.column, coords.row)} hors grille`)
    }
    const value = this.grid.getValueAt(coords.column, coords.row)
    if (value === null) {
      throw new Error(`Cellule ${coordsToRef(coords.column, coords.row)} sans valeur calculée`)
    }
    return value
  }

  private readRange(
    start: { column: number; row: number },
    end: { column: number; row: number },
  ): Decimal[] {
    if (start.column !== end.column && start.row !== end.row) {
      throw new Error("Seules les plages d'une ligne ou d'une colonne sont supportées")
    }
    const values: Decimal[] = []
    const columnStep = Math.sign(end.column - start.column)
    const rowStep = Math.sign(end.row - start.row)
    let column = start.column
    let row = start.row
    for (;;) {
      values.push(this.readCell({ column, row }))
      if (column === end.column && row === end.row) break
      column += columnStep
      row += rowStep
    }
    return values
  }
}

/**
 * Évalue une formule (`"=A1*1.18"`, `=` inclus ou non). `self` désigne la
 * cellule en cours d'évaluation (référence circulaire détectée).
 */
export function evaluateFormula(
  formula: string,
  grid: FormulaGrid,
  self: { column: number; row: number } | null = null,
): FormulaResult {
  const source = formula.trimStart().startsWith("=") ? formula.trimStart().slice(1) : formula
  if (source.trim() === "") return { ok: false, error: "Formule vide" }
  try {
    const parser = new Parser(tokenize(source), grid, self)
    return { ok: true, value: parser.parse() }
  } catch (error) {
    return {
      ok: false,
      error: error instanceof Error ? error.message : "Formule invalide",
    }
  }
}

/**
 * Calcule la double valeur d'une cellule : littéral entier, formule, ou
 * vide. Un résultat fractionnaire n'est pas une erreur ici : il est
 * signalé par `isIntegerXof(value) === false` et l'appelant (saisie
 * d'écriture) le refuse pour la comptabilisation (FRONTEND.md §4).
 */
export function evaluateCell(
  rawInput: string,
  grid: FormulaGrid,
  self: { column: number; row: number } | null = null,
): DualValueCell {
  const trimmed = rawInput.trim()
  if (trimmed === "") return { rawInput, computedValue: null }
  if (!isFormula(trimmed)) {
    if (!/^-?[0-9]+$/.test(trimmed)) {
      return {
        rawInput,
        computedValue: null,
        error: "Le montant doit être un entier XOF ou une formule (« =… »)",
      }
    }
    try {
      return { rawInput, computedValue: new FormulaDecimal(trimmed) }
    } catch {
      return { rawInput, computedValue: null, error: "Montant XOF hors limites" }
    }
  }
  const result = evaluateFormula(trimmed, grid, self)
  if (!result.ok) return { rawInput, computedValue: null, error: result.error }
  return { rawInput, computedValue: result.value }
}

/**
 * Calcule une colonne de montants (colonne A, une cellule par ligne) en
 * plusieurs passes : une formule peut référencer une autre ligne, dans
 * les deux sens. Une formule toujours non résolue après `n + 1` passes
 * est une référence circulaire (ou vers une ligne sans valeur).
 */
export function computeAmountColumn(rawInputs: string[]): DualValueCell[] {
  const emptyGrid: FormulaGrid = {
    getValueAt: () => null,
    rowCount: rawInputs.length,
    columnCount: 1,
  }
  let cells = rawInputs.map((rawInput) => evaluateCell(rawInput, emptyGrid, null))
  for (let pass = 0; pass < rawInputs.length; pass++) {
    const grid: FormulaGrid = {
      getValueAt: (_column, row) => cells[row]?.computedValue ?? null,
      rowCount: rawInputs.length,
      columnCount: 1,
    }
    const next = rawInputs.map((rawInput, row) =>
      evaluateCell(rawInput, grid, { column: 0, row }),
    )
    const stable = next.every((cell, index) => {
      const previous = cells[index]
      const sameValue =
        cell.computedValue === null
          ? previous?.computedValue === null
          : previous?.computedValue?.equals(cell.computedValue) === true
      return sameValue && cell.error === previous?.error
    })
    cells = next
    if (stable) break
  }
  return cells.map((cell) => {
    if (cell.computedValue === null && isFormula(cell.rawInput)) {
      return {
        ...cell,
        error: cell.error?.includes("circulaire")
          ? cell.error
          : "Formule non résolue (référence circulaire ou ligne sans valeur)",
      }
    }
    return cell
  })
}
