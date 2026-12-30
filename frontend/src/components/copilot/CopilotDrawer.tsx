// Copilot (#221 lecture, #222 action HITL sur clic humain) :
// tiroir Cmd/Ctrl+K ou Cmd/Ctrl+I, une question, une réponse
// sourcée, aucun streaming. Une proposition d'action HITL
// (`answer.action_proposal`) s'affiche en carte sous la réponse et
// ne s'exécute que sur clic (endpoints HITL existants). Le fil vit
// dans le navigateur (3 tours renvoyés au
// plus), le tenant vient de /me, le tiroir se ferme et le fil est
// purgé sur bascule de dossier. Bouton grisé tant que
// `copilot_enabled` est faux ou que /me n'a pas répondu.

import { useEffect, useRef, useState, type ReactNode } from "react"
import { useLocation, useNavigate } from "react-router-dom"
import { Dialog } from "radix-ui"
import { Sparkles, X } from "lucide-react"

import { Button } from "@/components/ui/button"
import { isApiError, queryCopilot } from "@/api/client.ts"
import { useTenant } from "@/api/tenant.ts"
import { formatXof } from "@/lib/money.ts"
import { cn } from "@/lib/utils"
import {
  boundedHistory,
  buildCopilotContext,
  clearCopilotPeriod,
  clearCopilotSelection,
  formatRefusedParams,
  readsSummary,
} from "./copilotContext.ts"
import {
  CopilotActionCard,
  CopilotActionRefusalNotice,
} from "./CopilotActionCard.tsx"
import { extractCopilotAction } from "./copilotAction.ts"

type CopilotResponse = Awaited<ReturnType<typeof queryCopilot>>

type Turn =
  | { role: "user"; content: string }
  | { role: "assistant"; content: string; response: CopilotResponse }
  | { role: "error"; content: string }

/** Erreurs nommées du serveur, affichées en clair. */
function errorMessage(error: unknown): string {
  if (isApiError(error)) {
    switch (error.message) {
      case "copilot_daily_cap":
        return error.quota
          ? `Plafond quotidien atteint : ${error.quota.used_today} / ${error.quota.limit_today} questions aujourd'hui pour ce dossier. Réessayez demain.`
          : "Plafond quotidien atteint pour ce dossier. Réessayez demain."
      case "copilot_not_configured":
        return "Le Copilot est désactivé sur ce déploiement."
      case "copilot_demo_session":
        return "Le Copilot n'est pas disponible en session démo."
      case "copilot_tenant_mismatch":
        return "Dossier refusé : la question ne correspond pas au dossier actif."
      case "copilot_invalid_context":
        return "Contexte d'écran invalide : rechargez l'écran puis réessayez."
      case "copilot_model_failed":
        return "Le modèle est indisponible pour le moment. Réessayez dans un instant."
      default:
        break
    }
    if (error.kind === "unauthorized")
      return "Session expirée : reconnectez-vous pour utiliser le Copilot."
    if (error.kind === "network")
      return "Service injoignable : vérifiez la connexion puis réessayez."
  }
  return "Le Copilot n'a pas pu répondre. Réessayez."
}

/** Markdown simple et sûr : paragraphes, listes, gras, code. */
function renderInline(text: string): ReactNode[] {
  const parts = text.split(/(\*\*[^*]+\*\*|`[^`]+`)/g)
  return parts.map((part, index) => {
    if (part.startsWith("**") && part.endsWith("**"))
      return <strong key={index}>{part.slice(2, -2)}</strong>
    if (part.startsWith("`") && part.endsWith("`"))
      return <code key={index}>{part.slice(1, -1)}</code>
    return <span key={index}>{part}</span>
  })
}

function Markdown({ text }: { text: string }) {
  const blocks = text.split(/\n{2,}/).filter((block) => block.trim() !== "")
  return (
    <div className="space-y-2 text-sm leading-relaxed">
      {blocks.map((block, index) => {
        const lines = block.split("\n").filter((line) => line.trim() !== "")
        if (lines.every((line) => line.trimStart().startsWith("- "))) {
          return (
            <ul key={index} className="list-disc space-y-1 pl-5">
              {lines.map((line, lineIndex) => (
                <li key={lineIndex}>
                  {renderInline(line.trimStart().slice(2))}
                </li>
              ))}
            </ul>
          )
        }
        return <p key={index}>{renderInline(lines.join(" "))}</p>
      })}
    </div>
  )
}

export function CopilotDrawer({ className }: { className?: string } = {}) {
  const tenant = useTenant()
  const location = useLocation()
  const navigate = useNavigate()
  const [open, setOpen] = useState(false)
  const [turns, setTurns] = useState<Turn[]>([])
  const [question, setQuestion] = useState("")
  const [pending, setPending] = useState(false)
  const [quota, setQuota] = useState<{
    used_today: number
    limit_today: number
  } | null>(null)
  const abortRef = useRef<AbortController | null>(null)
  const pendingRef = useRef(false)
  const tenantIdRef = useRef<string | null>(null)

  const demo = tenant.authMethod === "demo_session"
  const enabled = tenant.copilotEnabled && tenant.tenantId !== null && !demo

  // Bascule de dossier ou déconnexion : fermer, purger le fil et
  // annuler l'appel en vol. Une réponse tardive de l'ancien
  // dossier ne doit jamais s'afficher dans le nouveau.
  useEffect(() => {
    if (tenantIdRef.current !== tenant.tenantId) {
      tenantIdRef.current = tenant.tenantId
      abortRef.current?.abort()
      abortRef.current = null
      pendingRef.current = false
      setPending(false)
      setTurns([])
      setQuota(null)
      setOpen(false)
      clearCopilotSelection()
      clearCopilotPeriod()
    }
  }, [tenant.tenantId])

  useEffect(() => {
    if (!enabled) return
    const onKeyDown = (event: KeyboardEvent) => {
      if (
        (event.metaKey || event.ctrlKey) &&
        !event.altKey &&
        (event.key.toLowerCase() === "k" || event.key.toLowerCase() === "i")
      ) {
        event.preventDefault()
        setOpen((value) => !value)
      }
    }
    window.addEventListener("keydown", onKeyDown)
    return () => window.removeEventListener("keydown", onKeyDown)
  }, [enabled])

  async function submit() {
    const trimmed = question.trim()
    if (!enabled || tenant.tenantId === null || trimmed === "") return
    if (pendingRef.current) return
    pendingRef.current = true
    setPending(true)
    setQuestion("")
    const history = boundedHistory(
      turns.flatMap((turn) =>
        turn.role === "error"
          ? []
          : [{ role: turn.role, content: turn.content }],
      ),
    )
    setTurns((value) => [...value, { role: "user", content: trimmed }])
    const controller = new AbortController()
    abortRef.current = controller
    const tenantId = tenant.tenantId
    try {
      const response = await queryCopilot(
        tenantId,
        {
          question: trimmed,
          history,
          context: buildCopilotContext(
            location.pathname,
            new URLSearchParams(location.search),
          ),
        },
        controller.signal,
      )
      // Réponse tardive après bascule : ignorée.
      if (tenantIdRef.current !== tenantId) return
      setQuota(response.quota)
      const content =
        response.answer?.answer_markdown ??
        response.refusal?.message_fr ??
        ""
      setTurns((value) => [...value, { role: "assistant", content, response }])
    } catch (error) {
      if (tenantIdRef.current !== tenantId) return
      if (error instanceof Error && error.name === "AbortError") {
        setTurns((value) => [
          ...value,
          { role: "error", content: "Question annulée." },
        ])
      } else {
        if (isApiError(error) && error.quota) setQuota(error.quota)
        setTurns((value) => [
          ...value,
          { role: "error", content: errorMessage(error) },
        ])
      }
    } finally {
      if (abortRef.current === controller) abortRef.current = null
      pendingRef.current = false
      setPending(false)
    }
  }

  function goTo(route: string) {
    if (!route.startsWith("/") || route.startsWith("//")) return
    setOpen(false)
    navigate(route)
  }

  return (
    <Dialog.Root open={open && enabled} onOpenChange={setOpen}>
      <Dialog.Trigger asChild>
        <Button
          variant="outline"
          size="sm"
          disabled={!enabled}
          className={className}
          title={
            demo
              ? "Copilot : non disponible en session démo"
              : enabled
                ? "Copilot (Cmd/Ctrl+K)"
                : "Copilot : désactivé sur ce déploiement"
          }
        >
          <Sparkles className="h-4 w-4" />
          Copilot
        </Button>
      </Dialog.Trigger>
      <Dialog.Portal>
        <Dialog.Overlay className="fixed inset-0 z-40 bg-black/40" />
        <Dialog.Content
          aria-describedby={undefined}
          className="fixed inset-y-0 right-0 z-50 flex h-full w-[min(440px,100vw)] flex-col bg-[#faf6f2] text-[#1d2b26] shadow-xl outline-none"
        >
          <div className="flex items-center justify-between border-b border-[#e2d8c8] px-4 py-3">
            <Dialog.Title className="flex items-center gap-2 font-serif text-lg font-bold">
              <Sparkles className="h-5 w-5" aria-hidden />
              Copilot
            </Dialog.Title>
            <Dialog.Close asChild>
              <button
                type="button"
                aria-label="Fermer le Copilot"
                className="rounded-lg p-2 hover:bg-[#efe7da] focus-visible:outline-2 focus-visible:outline-[#a77823]"
              >
                <X className="h-5 w-5" aria-hidden />
              </button>
            </Dialog.Close>
          </div>

          <div className="flex-1 space-y-4 overflow-y-auto px-4 py-4">
            {turns.length === 0 ? (
              <p className="text-sm text-[#5c6b64]">
                Posez une question sur le dossier actif : balance, états,
                TVA, écritures, validations en attente, tiers, exercices.
                Chaque réponse cite ses sources ; aucun montant n'est
                produit par le modèle.
              </p>
            ) : null}
            {turns.map((turn, index) => {
              if (turn.role === "user") {
                return (
                  <div key={index} className="flex justify-end">
                    <p className="max-w-[85%] rounded-2xl bg-[#123a33] px-3 py-2 text-sm text-[#f8f5ef]">
                      {turn.content}
                    </p>
                  </div>
                )
              }
              if (turn.role === "error") {
                return (
                  <p
                    key={index}
                    role="alert"
                    className="rounded-lg bg-[#f7e8e4] px-3 py-2 text-sm text-[#7a2e1d]"
                  >
                    {turn.content}
                  </p>
                )
              }
              const { response } = turn
              const action = response.answer
                ? extractCopilotAction(response.answer)
                : { proposal: null, refusal: null }
              return (
                <div key={index} className="space-y-3">
                  {response.answer ? (
                    <>
                      <Markdown text={response.answer.answer_markdown} />
                      {response.answer.figures.length > 0 ? (
                        <table className="w-full text-sm">
                          <tbody>
                            {response.answer.figures.map((figure, i) => (
                              <tr
                                key={i}
                                className="border-b border-[#e2d8c8] last:border-0"
                              >
                                <td className="py-1 pr-2">{figure.label}</td>
                                <td className="py-1 text-right font-semibold whitespace-nowrap tabular-nums">
                                  {formatXof(figure.value_xof)}
                                </td>
                              </tr>
                            ))}
                          </tbody>
                        </table>
                      ) : null}
                      {response.answer.unverified_citations ||
                      response.answer.unverified_figures ? (
                        <p className="text-xs text-[#7a5a1d]">
                          Une citation ou un montant non vérifié a été retiré
                          de cette réponse.
                        </p>
                      ) : null}
                      <div className="flex flex-wrap gap-1.5">
                        {response.answer.citations.map((citation) => (
                          <button
                            key={citation.source_id}
                            type="button"
                            onClick={() => goTo(citation.route)}
                            className="rounded-full border border-[#b9c8bf] bg-white px-2.5 py-1 text-xs font-semibold text-[#123a33] hover:bg-[#eef3f0] focus-visible:outline-2 focus-visible:outline-[#a77823]"
                          >
                            {citation.label}
                          </button>
                        ))}
                      </div>
                      {action.refusal ? (
                        <CopilotActionRefusalNotice refusal={action.refusal} />
                      ) : null}
                      {action.proposal ? (
                        <CopilotActionCard
                          proposal={action.proposal}
                          tenantId={tenant.tenantId}
                        />
                      ) : null}
                    </>
                  ) : response.refusal ? (
                    <div className="space-y-2">
                      <p
                        role="alert"
                        className="rounded-lg bg-[#f7e8e4] px-3 py-2 text-sm text-[#7a2e1d]"
                      >
                        {response.refusal.message_fr}
                      </p>
                      <button
                        type="button"
                        onClick={() =>
                          goTo(response.refusal?.suggested_route ?? "/")
                        }
                        className="rounded-lg border border-[#b9c8bf] bg-white px-3 py-1.5 text-sm font-semibold text-[#123a33] hover:bg-[#eef3f0] focus-visible:outline-2 focus-visible:outline-[#a77823]"
                      >
                        Ouvrir l'écran concerné
                      </button>
                    </div>
                  ) : null}
                  {(() => {
                    const summary = readsSummary(
                      response.sources,
                      response.reads_refused,
                    )
                    if (summary === null) return null
                    return (
                      <details className="text-xs text-[#5c6b64]">
                        <summary className="cursor-pointer">{summary}</summary>
                        <ul className="mt-1 space-y-0.5 pl-4">
                          {response.sources.map((source) => {
                            const params = formatRefusedParams(
                              source.params as Record<string, unknown>,
                            )
                            return (
                              <li key={source.source_id} className="break-words">
                                {source.reader} — {source.row_count} ligne
                                {source.row_count === 1 ? "" : "s"}
                                {params ? ` : ${params}` : ""}
                                {source.truncated ? " (tronqué)" : ""}
                              </li>
                            )
                          })}
                          {response.reads_refused.map((refused, i) => {
                            const params = formatRefusedParams(refused.params)
                            return (
                              <li
                                key={`refused-${i}`}
                                className="break-words"
                              >
                                {refused.reader} refusée : {refused.reason}
                                {params ? ` : ${params}` : ""}
                              </li>
                            )
                          })}
                        </ul>
                      </details>
                    )
                  })()}
                </div>
              )
            })}
            {pending ? (
              <p role="status" className="text-sm text-[#5c6b64]">
                Lecture du dossier…
              </p>
            ) : null}
          </div>

          <div className="border-t border-[#e2d8c8] px-4 py-3">
            <label className="sr-only" htmlFor="copilot-question">
              Question au Copilot
            </label>
            <textarea
              id="copilot-question"
              value={question}
              maxLength={500}
              rows={3}
              placeholder="Ex. : quel est le solde TVA du mois ?"
              onChange={(event) => setQuestion(event.target.value)}
              onKeyDown={(event) => {
                if (event.key === "Enter" && !event.shiftKey) {
                  event.preventDefault()
                  void submit()
                }
              }}
              className="w-full resize-none rounded-lg border border-[#cbbfae] bg-white px-3 py-2 text-sm focus-visible:outline-2 focus-visible:outline-[#a77823]"
            />
            <p className="mt-1 text-xs text-[#5c6b64]">
              Les extraits du dossier lus pour répondre partent chez Gemini,
              comme les pièces aujourd'hui.
            </p>
            <div className="mt-2 flex items-center justify-between gap-2">
              <span className="text-xs text-[#5c6b64] tabular-nums">
                {quota
                  ? `${quota.used_today} / ${quota.limit_today} questions aujourd'hui`
                  : ""}
              </span>
              <span className="flex gap-2">
                {pending ? (
                  <Button
                    variant="outline"
                    size="sm"
                    onClick={() => abortRef.current?.abort()}
                  >
                    Annuler
                  </Button>
                ) : null}
                <Button
                  size="sm"
                  disabled={pending || question.trim() === ""}
                  onClick={() => void submit()}
                  className={cn(
                    "bg-[#123a33] text-[#f8f5ef] hover:bg-[#1b4a41]",
                  )}
                >
                  Demander
                </Button>
              </span>
            </div>
          </div>
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  )
}
