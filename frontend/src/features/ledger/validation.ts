// Validation cliente miroir de `BalancedEntry` (FRONTEND.md §5.A, §0.2 #10).
// Le backend reste l'autorité : cette validation est de l'UX, elle cite
// les mêmes noms de règles que le serveur. Aucun montant n'est calculé
// en `number` : tout passe par `Decimal` échelle 0.
//
// Règles fiscales (#72) : le sélecteur liste le catalogue du pays du
// tenant (GET /tenants/{id}/tax-rules) ; un identifiant hors catalogue
// est refusé côté client, et le serveur décide seul du HITL — le client
// n'envoie plus aucun indicateur « non vérifiée ».

import Decimal from "decimal.js"
import type { components } from "../../api/schema.d.ts"
import { LineRoleSchema, SideSchema } from "../../api/schemas.ts"
import { parseXof, serializeXof } from "../../lib/money.ts"

export type AccountView = components["schemas"]["AccountView"]
export type JournalView = components["schemas"]["JournalView"]
export type ThirdPartyView = components["schemas"]["ThirdPartyView"]
export type TaxRuleView = components["schemas"]["TaxRuleView"]
export type EntryStatus = components["schemas"]["EntryStatus"]
export type JournalEntryView = components["schemas"]["JournalEntryView"]
export type SubmitJournalEntryRequest = components["schemas"]["SubmitJournalEntryRequest"]

/** Ligne de brouillon telle que saisie (montant à double valeur). */
export type DraftLineInput = {
  account_code: string
  side: "DEBIT" | "CREDIT"
  /** Saisie brute (littéral ou formule `=…`). */
  amountRaw: string
  /** Montant calculé, null si vide ou en erreur. */
  amount: Decimal | null
  /** Erreur d'évaluation de la formule, le cas échéant. */
  amountError?: string
  line_role: components["schemas"]["LineRole"]
  third_party_id?: string | null
  label?: string | null
  tax_rule_id?: string | null
}

export type DraftInput = {
  journal_code: string
  entry_date: string
  description: string
  lines: DraftLineInput[]
}

export type Catalogue = {
  accounts: AccountView[]
  journals: JournalView[]
  thirdParties: ThirdPartyView[]
  taxRules: TaxRuleView[]
}

export type DraftValidation = {
  ok: boolean
  errors: string[]
  debitTotal: Decimal
  creditTotal: Decimal
}

const ZERO = new Decimal(0)

export function validateDraftLines(
  lines: DraftLineInput[],
  catalogue: Pick<Catalogue, "accounts" | "thirdParties" | "taxRules">,
): DraftValidation {
  const errors: string[] = []
  let debitTotal = new Decimal(0)
  let creditTotal = new Decimal(0)

  if (lines.length < 2) {
    errors.push("BalancedEntry : au moins 2 lignes sont requises")
  }
  const accountByCode = new Map(catalogue.accounts.map((a) => [a.code, a]))
  const thirdPartyIds = new Set(catalogue.thirdParties.map((t) => t.id))
  const taxRuleIds = new Set(catalogue.taxRules.map((r) => r.id))

  lines.forEach((line, index) => {
    const label = `Ligne ${index + 1}`
    if (line.account_code.trim() === "") {
      errors.push(`${label} : compte manquant`)
    } else {
      const account = accountByCode.get(line.account_code)
      if (account === undefined) {
        errors.push(`${label} : compte « ${line.account_code} » inconnu du catalogue`)
      } else if (!account.is_postable) {
        errors.push(`${label} : compte « ${line.account_code} » non comptabilisable (is_postable = false)`)
      }
    }
    if (SideSchema.safeParse(line.side).success === false) {
      errors.push(`${label} : sens invalide (DEBIT ou CREDIT)`)
    }
    if (LineRoleSchema.safeParse(line.line_role).success === false) {
      errors.push(`${label} : rôle invalide`)
    }
    if (line.amountError !== undefined) {
      errors.push(`${label} : ${line.amountError}`)
    } else if (line.amount === null) {
      errors.push(`${label} : montant manquant`)
    } else {
      if (!line.amount.isInteger()) {
        errors.push(`${label} : montant fractionnaire, invalide pour la comptabilisation (XOF, 0 décimale)`)
      } else if (line.amount.lte(ZERO)) {
        errors.push(`${label} : le montant doit être > 0 XOF`)
      } else if (line.side === "DEBIT") {
        debitTotal = debitTotal.plus(line.amount)
      } else {
        creditTotal = creditTotal.plus(line.amount)
      }
    }
    if (line.third_party_id !== undefined && line.third_party_id !== null && line.third_party_id !== "") {
      if (!thirdPartyIds.has(line.third_party_id)) {
        errors.push(`${label} : tiers inconnu du catalogue`)
      }
    }
    if (line.tax_rule_id !== undefined && line.tax_rule_id !== null && line.tax_rule_id.trim() === "") {
      errors.push(`${label} : identifiant de règle fiscale vide`)
    } else if (
      line.tax_rule_id !== undefined &&
      line.tax_rule_id !== null &&
      line.tax_rule_id.trim() !== "" &&
      !taxRuleIds.has(line.tax_rule_id)
    ) {
      errors.push(`${label} : règle fiscale « ${line.tax_rule_id} » inconnue du catalogue`)
    }
  })

  if (lines.length >= 2 && errors.length === 0 && !debitTotal.equals(creditTotal)) {
    errors.push(
      `BalancedEntry : débit (${debitTotal.toFixed(0)} XOF) ≠ crédit (${creditTotal.toFixed(0)} XOF)`,
    )
  }

  return { ok: errors.length === 0, errors, debitTotal, creditTotal }
}

export function validateDraft(draft: DraftInput, catalogue: Catalogue): DraftValidation {
  const errors: string[] = []
  if (draft.journal_code.trim() === "") {
    errors.push("Journal manquant")
  } else {
    const journal = catalogue.journals.find((j) => j.code === draft.journal_code)
    if (journal === undefined) {
      errors.push(`Journal « ${draft.journal_code} » inconnu du catalogue`)
    } else if (!journal.is_active) {
      errors.push(`Journal « ${draft.journal_code} » inactif`)
    }
  }
  if (!/^\d{4}-\d{2}-\d{2}$/.test(draft.entry_date)) {
    errors.push("La date d'écriture doit être au format YYYY-MM-DD")
  }
  if (draft.description.trim() === "") {
    errors.push("Libellé manquant")
  }
  const lines = validateDraftLines(draft.lines, catalogue)
  return {
    ok: errors.length === 0 && lines.ok,
    errors: [...errors, ...lines.errors],
    debitTotal: lines.debitTotal,
    creditTotal: lines.creditTotal,
  }
}

/**
 * Construit la requête de soumission. À appeler uniquement après une
 * validation OK : `serializeXof` lève une erreur sur un montant non
 * entier, ce qui ne doit plus arriver ici. Aucun indicateur « non
 * vérifiée » n'est envoyé : le serveur décide seul du HITL (#72).
 */
export function toSubmitRequest(draft: DraftInput): SubmitJournalEntryRequest {
  return {
    journal_code: draft.journal_code,
    entry_date: draft.entry_date,
    description: draft.description,
    lines: draft.lines.map((line) => {
      if (line.amount === null) {
        throw new Error("toSubmitRequest exige une validation OK (montant manquant)")
      }
      return {
        account_code: line.account_code,
        side: line.side,
        amount_xof: serializeXof(line.amount),
        line_role: line.line_role,
        ...(line.third_party_id ? { third_party_id: line.third_party_id } : {}),
        ...(line.label ? { label: line.label } : {}),
        ...(line.tax_rule_id ? { tax_rule_id: line.tax_rule_id } : {}),
      }
    }),
  }
}

// --- Immuabilité (FRONTEND.md §6.5) ----------------------------------------

/**
 * Aucune écriture n'est modifiable depuis l'écran ledger : il n'existe
 * pas d'endpoint de modification. Une PENDING_HITL se corrige via la
 * tâche HITL (écran #63), une POSTED via extourne + remplacement.
 */
export function canEditEntry(_status: EntryStatus): boolean {
  return false
}

/** Aucune suppression n'existe côté UI, quel que soit le statut. */
export function canDeleteEntry(_status: EntryStatus): boolean {
  return false
}

/** Seule une écriture POSTED peut être extournée (POST /entries/{id}/reverse). */
export function canReverseEntry(status: EntryStatus): boolean {
  return status === "POSTED"
}

// --- Filtres côté client ------------------------------------------------------
// L'API liste par statut / journal / dates ; compte, tiers et montant ne
// sont pas des paramètres de l'endpoint : ils filtrent la page chargée.

export type EntryFilters = {
  accountCode?: string
  thirdPartyId?: string
  /** Total XOF minimum (inclus). */
  minTotalXof?: Decimal
  /** Total XOF maximum (inclus). */
  maxTotalXof?: Decimal
}

export function applyEntryFilters(
  entries: JournalEntryView[],
  filters: EntryFilters,
): JournalEntryView[] {
  return entries.filter((entry) => {
    if (filters.accountCode !== undefined && filters.accountCode !== "") {
      if (!entry.lines.some((line) => line.account_code === filters.accountCode)) return false
    }
    if (filters.thirdPartyId !== undefined && filters.thirdPartyId !== "") {
      if (!entry.lines.some((line) => line.third_party_id === filters.thirdPartyId)) return false
    }
    if (filters.minTotalXof !== undefined || filters.maxTotalXof !== undefined) {
      const total = parseXof(entry.total_xof)
      if (filters.minTotalXof !== undefined && total.lt(filters.minTotalXof)) return false
      if (filters.maxTotalXof !== undefined && total.gt(filters.maxTotalXof)) return false
    }
    return true
  })
}
