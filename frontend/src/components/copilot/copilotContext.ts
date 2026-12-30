// Contexte d'écran du Copilot (#221) : route courante, entité et
// période quand l'écran en a une, sélection seulement quand
// l'écran en publie une. Aucun identifiant inventé : le serveur
// revérifie chaque identifiant dans le dossier du principal.

export type CopilotEntityType =
  | "journal_entry"
  | "hitl_task"
  | "third_party"
  | "fiscal_year"
  | "document"
  | "financial_account"

export type CopilotScreenContext = {
  route: string
  entity_type?: CopilotEntityType | null
  entity_id?: string | null
  period?: string | null
  selected_ids: string[]
}

/** Routes SPA de l'application, miroir de `App.tsx` et du serveur. */
export const APP_ROUTES = [
  "/",
  "/invoices",
  "/ledger",
  "/etats",
  "/etats/tva",
  "/etats/compte-de-resultat",
  "/etats/bilan",
  "/etats/notes-annexes",
  "/etats/flux-de-tresorerie",
  "/reconciliation",
  "/caisse",
  "/withholdings",
  "/tiers",
  "/cloture",
  "/exercice",
  "/immobilisations",
  "/upload",
  "/dossiers",
  "/settings",
] as const

type PublishedSelection = {
  entityType: CopilotEntityType
  entityId: string
  selectedIds: string[]
}

// Sélection publiée par l'écran courant (ex. écriture du grand
// livre) : mémoire du navigateur uniquement, purgée au démontage
// de l'écran et à la bascule de dossier.
let published: PublishedSelection | null = null

export function publishCopilotSelection(
  selection: PublishedSelection | null,
): void {
  published = selection
}

export function clearCopilotSelection(): void {
  published = null
}

/**
 * Contexte envoyé avec chaque question. L'entité vient de l'URL
 * quand l'écran la porte (`?task=` HITL, `?tiers=` tiers), sinon
 * de la sélection publiée par l'écran ; la période vient de
 * `?period=` quand l'écran en a une.
 */
export function buildCopilotContext(
  pathname: string,
  searchParams: URLSearchParams,
): CopilotScreenContext {
  const route = (APP_ROUTES as readonly string[]).includes(pathname)
    ? pathname
    : "/"
  const task = searchParams.get("task")
  const tiers = searchParams.get("tiers")
  const period = searchParams.get("period")
  const context: CopilotScreenContext = { route, selected_ids: [] }
  if (task) {
    context.entity_type = "hitl_task"
    context.entity_id = task
  } else if (tiers) {
    context.entity_type = "third_party"
    context.entity_id = tiers
  } else if (published !== null) {
    context.entity_type = published.entityType
    context.entity_id = published.entityId
    context.selected_ids = published.selectedIds.slice(0, 50)
  }
  if (period) context.period = period
  return context
}

/** Historique renvoyé : 3 tours au plus, 500 caractères chacun. */
export function boundedHistory(
  turns: Array<{ role: "user" | "assistant"; content: string }>,
): Array<{ role: "user" | "assistant"; content: string }> {
  return turns.slice(-3).map((turn) => ({
    role: turn.role,
    content: turn.content.slice(0, 500),
  }))
}

export type CopilotSourceSummary = { reader: string; row_count: number }
export type CopilotRefusedRead = {
  reader: string
  reason: string
  /** Paramètres demandés, bornés côté serveur (#228). */
  params?: Record<string, unknown>
}

/**
 * Paramètres demandés d'une lecture refusée (#228), en
 * `clé=valeur` joints par des virgules, par exemple
 * `period=2026-12`. Chaîne vide sans paramètre (réponse
 * d'avant #228 comprise) : rien n'est affiché alors.
 */
export function formatRefusedParams(
  params: Record<string, unknown> | undefined,
): string {
  if (!params) return ""
  const entries = Object.entries(params).slice(0, 10)
  if (entries.length === 0) return ""
  const formatValue = (value: unknown): string => {
    const text =
      typeof value === "string"
        ? value
        : value === null || value === undefined
          ? "null"
          : typeof value === "object"
            ? JSON.stringify(value)
            : String(value)
    return text.length > 80 ? `${text.slice(0, 80)}…` : text
  }
  return entries
    .map(([key, value]) => `${key}=${formatValue(value)}`)
    .join(", ")
}

/**
 * Résumé discret des lectures (#224, paramètres #228) : sources
 * lues et lectures refusées avec motif et paramètres demandés,
 * par exemple « 1 lecture : balance (3 lignes) · 1 lecture
 * refusée : balance (invalid_params) : period=2026-12 ». Rien
 * (`null`) quand les deux listes sont vides.
 */
export function readsSummary(
  sources: CopilotSourceSummary[],
  readsRefused: CopilotRefusedRead[],
): string | null {
  const parts: string[] = []
  if (sources.length > 0) {
    const list = sources
      .map(
        (source) =>
          `${source.reader} (${source.row_count} ligne${source.row_count === 1 ? "" : "s"})`,
      )
      .join(", ")
    parts.push(
      `${sources.length} lecture${sources.length === 1 ? "" : "s"} : ${list}`,
    )
  }
  if (readsRefused.length > 0) {
    const list = readsRefused
      .map((refused) => {
        const params = formatRefusedParams(refused.params)
        return params
          ? `${refused.reader} (${refused.reason}) : ${params}`
          : `${refused.reader} (${refused.reason})`
      })
      .join(", ")
    parts.push(
      `${readsRefused.length} lecture${readsRefused.length === 1 ? "" : "s"} refusée${readsRefused.length === 1 ? "" : "s"} : ${list}`,
    )
  }
  return parts.length > 0 ? parts.join(" · ") : null
}
