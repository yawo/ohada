import { useRef, useState } from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { Link, useNavigate } from "react-router-dom"
import { api, callApi, logoutBrowserSession } from "@/api/client"
import { useTenant } from "@/api/tenant"
import type { components, operations } from "@/api/schema.d.ts"
import { Button } from "@/components/ui/button"
import { ConfidenceBadge } from "@/components/ocr/ConfidenceBadge"
import { formatXof } from "@/lib/money"
import { loadFinancialAccounts } from "../reconciliation/accounts"
import { ACCEPTED_MIME_TYPES, isTerminalDocumentStatus, validateUploadFile } from "./uploadDocument"

type Document = components["schemas"]["Document"]
type EntryProposal = components["schemas"]["EntryProposal"]
type UploadBody = operations["uploadDocument"]["requestBody"]["content"]["multipart/form-data"]
const statuses: Record<Document["triage_status"], string> = {
  RECEIVED: "Reçue, triage en cours", ACCEPTED: "Acceptée", IGNORED: "Ignorée",
}

function UploadTracker({ initial, fileName, tenantId }: { initial: Document; fileName: string; tenantId: string }) {
  const queryClient = useQueryClient()
  const status = useQuery({
    queryKey: ["tenant", tenantId, "documents", initial.id], initialData: { document: initial },
    retry: false, refetchOnWindowFocus: false, refetchOnReconnect: false,
    staleTime: (query) => {
      const doc = query.state.data?.document
      return doc && isTerminalDocumentStatus(doc.triage_status, doc.status) ? Infinity : 0
    },
    refetchInterval: (query) => {
      const doc = query.state.data?.document
      return query.state.error || (doc && isTerminalDocumentStatus(doc.triage_status, doc.status)) ? false : 2500
    },
    queryFn: ({ signal }) => callApi(api().GET("/documents/{id}", { params: { path: { id: initial.id } }, signal })),
  })
  const document = status.data.document
  return <section className="space-y-2 rounded-lg border p-4" aria-labelledby="tracking-title">
    <h2 id="tracking-title" className="text-lg font-semibold">Suivi du document</h2>
    <p className="break-all font-medium">{fileName}</p>
    <p className="break-all text-xs text-muted-foreground">Identifiant : {document.id}</p>
    <p role="status" className="text-sm">Triage : {statuses[document.triage_status]}</p>
    {document.status === "ERROR" && <p role="alert" className="text-sm text-destructive">Le traitement du document a échoué. Le fichier reste enregistré.</p>}
    {document.status === "EXTRACTED" && <p className="text-sm">Extraction terminée.</p>}
    {document.status === "PENDING_HITL" && <p className="text-sm">Proposition envoyée en validation humaine. <Link className="underline" to="/invoices">Ouvrir la file HITL</Link></p>}
    {document.status === "POSTED" && <p className="text-sm">Écriture comptabilisée après validation.</p>}
    {document.status === "REJECTED" && <p className="text-sm">Proposition rejetée en validation : rien n'a été comptabilisé.</p>}
    {document.entry_proposal && <EntryProposalView proposal={document.entry_proposal} />}
    {document.entry_deferred_reason === "IMPUTATION_UNAVAILABLE" && <p className="text-sm text-muted-foreground">Imputation indisponible : aucune écriture ni tâche de validation n'a été créée.</p>}
    {document.statement_lines_count > 0 && <Link className="text-sm underline" to="/reconciliation" onClick={() => void queryClient.invalidateQueries({ queryKey: ["tenant", tenantId, "reconciliation"] })}>Voir les lignes de relevé ({document.statement_lines_count})</Link>}
    {status.isError && <p role="alert" className="text-sm text-destructive">Suivi interrompu : {status.error.message}</p>}
    {status.isError && <Button type="button" variant="outline" size="sm" disabled={status.isFetching} onClick={() => void status.refetch()}>Reprendre le suivi</Button>}
  </section>
}

// Proposition d'écriture équilibrée (#91) : comptes suggérés par le modèle
// (badge IA + confiance), montants extraits et revalidés côté serveur.
// REFUSED affiche le motif et aucune tâche n'est créée ; PROPOSED est
// envoyée en validation humaine (#92), comptabilisée seulement après
// approbation ou correction (écran de validation : #93).
function EntryProposalView({ proposal }: { proposal: EntryProposal }) {
  if (proposal.status === "REFUSED") {
    return <div className="space-y-1 rounded-md border border-amber-500 p-3" role="alert">
      <p className="text-sm font-medium">Aucune écriture proposée</p>
      {proposal.refusals.map((refusal, index) => <p key={index} className="text-sm text-muted-foreground">{refusal.line_ref ? `${refusal.line_ref} : ` : ""}{refusal.message}</p>)}
    </div>
  }
  return <div className="space-y-2 rounded-md border p-3">
    <p className="text-sm font-medium">Écriture proposée (à valider, non comptabilisée)</p>
    <table className="w-full text-sm">
      <thead><tr className="text-left text-muted-foreground"><th className="py-1 pr-2 font-medium">Compte</th><th className="py-1 pr-2 font-medium">Libellé</th><th className="py-1 pr-2 text-right font-medium">Débit</th><th className="py-1 text-right font-medium">Crédit</th></tr></thead>
      <tbody>
        {proposal.lines.map((line) => <tr key={line.line_no} className="border-t">
          <td className="py-1 pr-2">{line.account_code}</td>
          <td className="py-1 pr-2">{line.label ?? ""} {line.confidence_bp != null && <ConfidenceBadge confidenceBp={line.confidence_bp} rank={line.candidate_rank} thresholdBp={8500} />}</td>
          <td className="py-1 pr-2 text-right">{line.side === "DEBIT" ? formatXof(line.amount_xof) : ""}</td>
          <td className="py-1 text-right">{line.side === "CREDIT" ? formatXof(line.amount_xof) : ""}</td>
        </tr>)}
      </tbody>
      <tfoot><tr className="border-t font-medium">
        <td className="py-1 pr-2" colSpan={2}>Totaux HT {proposal.total_ht_xof ? formatXof(proposal.total_ht_xof) : ""} · TVA {proposal.total_vat_xof ? formatXof(proposal.total_vat_xof) : ""} · TTC {proposal.total_ttc_xof ? formatXof(proposal.total_ttc_xof) : ""}</td>
        <td className="py-1 pr-2 text-right">{proposal.total_debit_xof ? formatXof(proposal.total_debit_xof) : ""}</td>
        <td className="py-1 text-right">{proposal.total_credit_xof ? formatXof(proposal.total_credit_xof) : ""}</td>
      </tr></tfoot>
    </table>
  </div>
}

function UploadForm({ tenantId }: { tenantId: string }) {
  const [file, setFile] = useState<File | null>(null)
  const [accountId, setAccountId] = useState("")
  const [fileError, setFileError] = useState<string | null>(null)
  const input = useRef<HTMLInputElement>(null)
  const accounts = useQuery({ queryKey: ["tenant", tenantId, "reconciliation", "accounts"], retry: false, queryFn: ({ signal }) => loadFinancialAccounts(tenantId, signal) })
  const upload = useMutation({
    mutationFn: async ({ selected, financialAccountId }: { selected: File; financialAccountId: string }) => {
      const body: UploadBody = { file: selected.name, ...(financialAccountId ? { financial_account_id: financialAccountId } : {}) }
      return callApi(api().POST("/documents", { body, bodySerializer: () => {
        const form = new FormData()
        form.append("file", selected, body.file)
        if (body.financial_account_id) form.append("financial_account_id", body.financial_account_id)
        return form
      } }))
    },
    onSuccess: () => {
      setFile(null)
      if (input.current) input.current.value = ""
    },
  })
  return <>
    <form className="space-y-4 rounded-lg border p-4" onSubmit={(event) => {
      event.preventDefault()
      if (upload.isPending || !file) return
      const result = validateUploadFile(file)
      if (!result.ok) { setFileError(result.error); return }
      upload.mutate({ selected: file, financialAccountId: accountId })
    }}>
      <label className="grid gap-1 text-sm">
        <span className="font-medium">Pièce à envoyer</span>
        <input ref={input} type="file" accept={ACCEPTED_MIME_TYPES.join(",")} disabled={upload.isPending} aria-describedby="file-help" aria-invalid={Boolean(fileError)} className="w-full min-w-0 rounded-md border p-2 text-sm file:mr-3 file:rounded file:border-0 file:bg-muted file:px-3 file:py-1.5" onChange={(event) => {
          const next = event.target.files?.[0] ?? null
          const result = next ? validateUploadFile(next) : null
          setFile(next)
          setFileError(result && !result.ok ? result.error : null)
        }} />
        <span id="file-help" className="text-muted-foreground">PDF, PNG, JPEG ou WebP, 20 Mio maximum.</span>
      </label>
      <label className="grid gap-1 text-sm">
        <span className="font-medium">Compte financier du relevé</span>
        <select className="rounded-md border bg-background px-3 py-2" value={accountId} disabled={upload.isPending} onChange={(event) => setAccountId(event.target.value)}>
          <option value="">Aucun (pour les autres pièces)</option>
          {accounts.data?.financial_accounts.filter((account) => account.is_active).map((account) => <option key={account.id} value={account.id}>{account.label}</option>)}
        </select>
        <span className="text-muted-foreground">Choisissez un compte si vous envoyez un relevé bancaire ou Mobile Money.</span>
      </label>
      {accounts.isError && <p className="text-sm text-destructive" role="alert">Comptes indisponibles : {accounts.error.message}</p>}
      {fileError && <p className="text-sm text-destructive" role="alert">{fileError}</p>}
      <Button type="submit" disabled={!file || Boolean(fileError) || upload.isPending}>{upload.isPending ? "Envoi et traitement…" : "Envoyer la pièce"}</Button>
      {upload.isError && <p role="alert" className="text-sm text-destructive">{upload.error.message}</p>}
    </form>
    {upload.isSuccess && <UploadTracker key={upload.data.document.id} initial={upload.data.document} fileName={upload.variables.selected.name} tenantId={tenantId} />}
  </>
}

// Démo en lecture seule (#170) : reconnue par auth_method
// confirmé par /me, jamais par le nom du tenant ni le seul
// droit read. Quitter la démo = déconnexion serveur d'abord
// (même parcours que l'en-tête, App.tsx), puis /connexion ;
// un lien direct renverrait à l'accueil démo encore active.
function DemoReadOnlyNotice() {
  const navigate = useNavigate()
  const [leaving, setLeaving] = useState(false)
  const [error, setError] = useState<string | null>(null)
  async function leaveDemo() {
    if (leaving) return
    setLeaving(true)
    setError(null)
    try {
      await logoutBrowserSession()
      navigate("/connexion", { replace: true })
    } catch {
      setError("Impossible de quitter la démo : la session démo est toujours active. Réessayez.")
      setLeaving(false)
    }
  }
  return <div className="space-y-3 rounded-lg border p-4">
    <p>La démo est en lecture seule. Pour importer un document, connectez-vous avec un compte Google autorisé à importer.</p>
    <Button type="button" disabled={leaving} onClick={() => void leaveDemo()} className="h-auto max-w-full whitespace-normal text-left">
      {leaving ? "Sortie de la démo…" : "Quitter la démo et accéder à la connexion Google"}
    </Button>
    {error ? <p role="alert" className="text-sm text-destructive">{error}</p> : null}
  </div>
}

export default function UploadPage() {
  const tenant = useTenant()
  const canImport = tenant.scopes.some((scope) => scope === "hitl" || scope === "admin")
  return <section className="max-w-2xl space-y-4">
    <h1 className="text-2xl font-semibold">Upload de pièces</h1>
    {!tenant.tenantId ? <p className="text-sm">{tenant.isConfigured && tenant.isLoading ? "Vérification de la connexion…" : tenant.error?.message ?? "Connectez l’API pour envoyer une pièce."} <Link to="/settings" className="underline">Ouvrir les réglages</Link></p>
      : tenant.authMethod === "demo_session" ? <DemoReadOnlyNotice />
      : !canImport ? <p>Vous n'avez pas l'autorisation d'importer des documents</p> : <UploadForm key={tenant.tenantId} tenantId={tenant.tenantId} />}
  </section>
}
