// Écran « Tiers » (#197) : liste, recherche, création et fiche.
// La fiche est la référence cabinet : l'ingestion la réutilise
// sans l'écraser. Doublons probables signalés, jamais fusionnés.
// Mutation suivie au niveau écran : une réponse tardive rafraîchit
// la liste sans voler la sélection ni permettre un double envoi.

import { useRef, useState } from "react"
import { useQuery, useQueryClient } from "@tanstack/react-query"
import { useSearchParams } from "react-router-dom"
import ThirdPartyAccount from "../lettrage/ThirdPartyAccount"
import { Check, TriangleAlert, Users } from "lucide-react"
import { getSessionVersion } from "@/api/config"
import { useTenant } from "@/api/tenant"
import { cn } from "@/lib/utils"
import {
  createThirdParty,
  kindLabel,
  loadThirdParties,
  patchThirdParty,
  probableDuplicateIds,
  type ThirdParty,
  type ThirdPartyKind,
} from "./thirdParties"

const inputClass =
  "w-full min-w-0 rounded-lg border border-[#ddd3ca] bg-white px-3.5 py-2.5 text-[15px] outline-none focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#a77823]"

type Draft = {
  name: string
  kind: ThirdPartyKind
  taxId: string
  isResident: "" | "true" | "false"
  withholdingSubject: "" | "true" | "false"
  attestationRef: string
  attestationExpiry: string
}

const EMPTY_DRAFT: Draft = {
  name: "",
  kind: "SUPPLIER",
  taxId: "",
  isResident: "",
  withholdingSubject: "",
  attestationRef: "",
  attestationExpiry: "",
}

function draftFrom(party: ThirdParty): Draft {
  return {
    name: party.name,
    kind: (party.kind as ThirdPartyKind) ?? "SUPPLIER",
    taxId: party.tax_id ?? "",
    isResident: party.is_resident === null ? "" : party.is_resident ? "true" : "false",
    withholdingSubject:
      party.withholding_subject === null
        ? ""
        : party.withholding_subject
          ? "true"
          : "false",
    attestationRef: party.attestation_ref ?? "",
    attestationExpiry: party.attestation_expiry ?? "",
  }
}

function triState(value: boolean | null, yes: string, no: string): string {
  if (value === null) return "Inconnu"
  return value ? yes : no
}

function DraftForm({
  draft,
  onChange,
  idPrefix,
}: {
  draft: Draft
  onChange: (draft: Draft) => void
  idPrefix: string
}) {
  const edit = (field: keyof Draft, value: string) =>
    onChange({ ...draft, [field]: value })
  const field = (name: keyof Draft, label: string, control: React.ReactNode) => (
    <div className="min-w-0">
      <label htmlFor={`${idPrefix}-${name}`} className="text-[13px] font-bold">
        {label}
      </label>
      {control}
    </div>
  )
  return (
    <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
      {field(
        "name",
        "Nom",
        <input
          id={`${idPrefix}-name`}
          className={cn(inputClass, "mt-1.5")}
          value={draft.name}
          onChange={(event) => edit("name", event.target.value)}
        />,
      )}
      {field(
        "kind",
        "Type",
        <select
          id={`${idPrefix}-kind`}
          className={cn(inputClass, "mt-1.5")}
          value={draft.kind}
          onChange={(event) => edit("kind", event.target.value)}
        >
          <option value="SUPPLIER">Fournisseur</option>
          <option value="CUSTOMER">Client</option>
          <option value="OTHER">Autre</option>
        </select>,
      )}
      {field(
        "taxId",
        "NIF",
        <input
          id={`${idPrefix}-taxId`}
          className={cn(inputClass, "mt-1.5")}
          value={draft.taxId}
          onChange={(event) => edit("taxId", event.target.value)}
        />,
      )}
      {field(
        "isResident",
        "Résidence",
        <select
          id={`${idPrefix}-isResident`}
          className={cn(inputClass, "mt-1.5")}
          value={draft.isResident}
          onChange={(event) => edit("isResident", event.target.value)}
        >
          <option value="">Inconnue</option>
          <option value="true">Résident</option>
          <option value="false">Non-résident</option>
        </select>,
      )}
      {field(
        "withholdingSubject",
        "Assujetti à la retenue à la source",
        <select
          id={`${idPrefix}-withholdingSubject`}
          className={cn(inputClass, "mt-1.5")}
          value={draft.withholdingSubject}
          onChange={(event) => edit("withholdingSubject", event.target.value)}
        >
          <option value="">Inconnu</option>
          <option value="true">Assujetti</option>
          <option value="false">Non assujetti</option>
        </select>,
      )}
      {field(
        "attestationRef",
        "Attestation de régularité — référence",
        <input
          id={`${idPrefix}-attestationRef`}
          className={cn(inputClass, "mt-1.5")}
          value={draft.attestationRef}
          onChange={(event) => edit("attestationRef", event.target.value)}
        />,
      )}
      {field(
        "attestationExpiry",
        "Attestation — expiration",
        <input
          id={`${idPrefix}-attestationExpiry`}
          type="date"
          className={cn(inputClass, "mt-1.5")}
          value={draft.attestationExpiry}
          onChange={(event) => edit("attestationExpiry", event.target.value)}
        />,
      )}
    </div>
  )
}

function draftBody(draft: Draft) {
  return {
    name: draft.name.trim(),
    kind: draft.kind,
    tax_id: draft.taxId.trim() || null,
    is_resident: draft.isResident === "" ? null : draft.isResident === "true",
    withholding_subject:
      draft.withholdingSubject === "" ? null : draft.withholdingSubject === "true",
    attestation_ref: draft.attestationRef.trim() || null,
    attestation_expiry: draft.attestationExpiry.trim() || null,
  }
}

export default function ThirdPartiesPage() {
  const tenant = useTenant()
  const tenantId = tenant.tenantId ?? ""
  const canWrite =
    tenant.scopes.includes("admin") || tenant.scopes.includes("hitl")
  const queryClient = useQueryClient()
  const [kind, setKind] = useState("")
  const [q, setQ] = useState("")
  const [selectedId, setSelectedId] = useState<string | null>(null)
  const [editDraftState, setEditDraft] = useState<Draft | null>(null)
  const [createDraft, setCreateDraft] = useState<Draft>(EMPTY_DRAFT)
  const [showCreate, setShowCreate] = useState(false)
  const [pending, setPending] = useState(false)
  const [message, setMessage] = useState<
    { kind: "saved" | "error"; text: string } | null
  >(null)
  // Génération de navigation/sélection : une réponse tardive ne
  // re-sélectionne jamais un tiers quitté entre-temps.
  const generationRef = useRef(0)
  const pendingRef = useRef(false)
  const sessionVersion = getSessionVersion()

  const list = useQuery({
    queryKey: ["third-parties", tenantId, sessionVersion, kind, q],
    enabled: tenant.tenantId !== null,
    retry: false,
    queryFn: ({ signal }) => loadThirdParties(tenantId, kind, q, signal),
  })
  const parties = list.data?.third_parties ?? []
  const duplicates = probableDuplicateIds(parties)
  // Drill-down balance âgée (#202) : /tiers?tiers=<id> ouvre la
  // fiche demandée dès que la liste la contient (sélection
  // dérivée) ; un choix manuel ensuite prend le dessus.
  const [searchParams] = useSearchParams()
  const drillDownId = searchParams.get("tiers")
  const selected =
    parties.find((party) => party.id === selectedId) ??
    parties.find((party) => party.id === drillDownId) ??
    null
  const editDraft =
    editDraftState ?? (selected ? draftFrom(selected) : EMPTY_DRAFT)

  function select(party: ThirdParty) {
    generationRef.current += 1
    setSelectedId(party.id)
    setEditDraft(draftFrom(party))
    setMessage(null)
  }

  async function mutate(
    action: () => Promise<ThirdParty>,
    successText: string,
    selectCreated: boolean,
  ) {
    if (pendingRef.current) return
    pendingRef.current = true
    setPending(true)
    setMessage(null)
    const generation = generationRef.current
    try {
      const saved = await action()
      await queryClient.invalidateQueries({
        queryKey: ["third-parties", tenantId, sessionVersion],
      })
      // Sélection seulement si l'utilisateur n'a pas changé de
      // fiche/filtre pendant l'envoi ; le rafraîchissement, lui,
      // a toujours lieu.
      if (selectCreated && generationRef.current === generation) {
        setSelectedId(saved.id)
        setEditDraft(draftFrom(saved))
        setShowCreate(false)
        setCreateDraft(EMPTY_DRAFT)
      }
      if (generationRef.current === generation) {
        setMessage({ kind: "saved", text: successText })
      }
    } catch (error) {
      if (generationRef.current === generation) {
        setMessage({
          kind: "error",
          text:
            error instanceof Error ? error.message : "Enregistrement impossible",
        })
      }
    } finally {
      pendingRef.current = false
      setPending(false)
    }
  }

  return (
    <div className="hitl-review space-y-[18px] !rounded-none !bg-transparent !p-0">
      <section>
        <p className="text-[10.5px] font-extrabold uppercase tracking-[0.14em] text-[var(--review-gold-ink)]">
          Espace comptable
        </p>
        <h1 className="review-title mt-1 text-[44px] leading-[1.03] tracking-tight sm:text-[55px]">
          Tiers
        </h1>
        <p className="mt-2 max-w-2xl text-[15px] text-[var(--review-dim)]">
          Fiches fournisseurs et clients du dossier : NIF, résidence,
          assujettissement à la retenue et attestation de régularité. La fiche
          est la référence : l'import d'une pièce la réutilise sans l'écraser.
          Sélectionnez un tiers pour son solde, son relevé et le lettrage de
          ses factures ouvertes.
        </p>
      </section>

      <section
        aria-labelledby="third-parties-heading"
        className="min-w-0 overflow-hidden rounded-[13px] border border-[var(--review-rule)] bg-[var(--review-panel)] shadow-[0_1px_2px_rgba(77,53,51,0.04)]"
      >
        <div className="flex flex-wrap items-start gap-3 px-5 pt-5 sm:px-6 sm:pt-6">
          <span className="grid size-10 flex-none place-items-center rounded-[10px] bg-[#e7f0ea] text-[var(--review-pine)]">
            <Users className="size-5" aria-hidden />
          </span>
          <div className="min-w-[180px] flex-1">
            <h2 id="third-parties-heading" className="review-title text-[26px] leading-tight">
              Fiches tiers
            </h2>
            <p className="mt-0.5 text-[13px] text-[var(--review-dim)]">
              {list.data
                ? `${list.data.total} tiers · limite ${list.data.limit}`
                : "Chargement…"}
            </p>
          </div>
          {canWrite ? (
            <button
              type="button"
              onClick={() => {
                generationRef.current += 1
                setShowCreate((value) => !value)
              }}
              className="rounded-lg bg-[var(--review-pine)] px-4 py-2.5 text-sm font-bold text-white focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#a77823]"
            >
              Nouveau tiers
            </button>
          ) : null}
        </div>

        <div className="space-y-5 px-5 py-5 sm:px-6">
          <div className="grid grid-cols-1 gap-4 sm:grid-cols-[minmax(0,1fr)_220px]">
            <div className="min-w-0">
              <label htmlFor="third-parties-search" className="text-[13px] font-bold">
                Recherche (nom ou NIF)
              </label>
              <input
                id="third-parties-search"
                className={cn(inputClass, "mt-1.5")}
                value={q}
                onChange={(event) => {
                  generationRef.current += 1
                  setQ(event.target.value)
                }}
                placeholder="Société, NIF…"
              />
            </div>
            <div className="min-w-0">
              <label htmlFor="third-parties-kind" className="text-[13px] font-bold">
                Type
              </label>
              <select
                id="third-parties-kind"
                className={cn(inputClass, "mt-1.5")}
                value={kind}
                onChange={(event) => {
                  generationRef.current += 1
                  setKind(event.target.value)
                }}
              >
                <option value="">Tous</option>
                <option value="SUPPLIER">Fournisseurs</option>
                <option value="CUSTOMER">Clients</option>
                <option value="OTHER">Autres</option>
              </select>
            </div>
          </div>

          {message ? (
            <p
              role={message.kind === "error" ? "alert" : "status"}
              className={cn(
                "flex items-start gap-2 rounded-lg px-3.5 py-3 text-sm font-semibold",
                message.kind === "error"
                  ? "bg-[var(--review-red-bg)] text-[var(--review-red)]"
                  : "bg-[var(--review-green-bg)] text-[var(--review-green-ink)]",
              )}
            >
              {message.kind === "error" ? (
                <TriangleAlert className="mt-0.5 size-4 flex-none" aria-hidden />
              ) : (
                <Check className="mt-0.5 size-4 flex-none" aria-hidden />
              )}
              {message.text}
            </p>
          ) : null}

          {list.isPending ? (
            <p role="status" className="text-sm text-[var(--review-dim)]">
              Chargement des tiers…
            </p>
          ) : list.isError ? (
            <p role="alert" className="text-sm font-semibold text-[var(--review-red)]">
              Lecture impossible : {list.error.message}
            </p>
          ) : parties.length === 0 ? (
            <div className="rounded-lg bg-[#faf6f2] px-4 py-6 text-center">
              <p className="font-bold">Aucun tiers</p>
              <p className="mt-1 text-sm text-[var(--review-dim)]">
                {q || kind
                  ? "Aucune fiche ne correspond à la recherche."
                  : "Créez une première fiche, ou importez une pièce : le fournisseur sera créé puis réutilisé."}
              </p>
            </div>
          ) : (
            <ul className="divide-y divide-[var(--review-rule)]">
              {parties.map((party) => (
                <li key={party.id}>
                  <button
                    type="button"
                    onClick={() => select(party)}
                    aria-current={party.id === selected?.id || undefined}
                    className={cn(
                      "flex w-full min-w-0 flex-wrap items-baseline gap-x-3 gap-y-1 px-2 py-3 text-left focus-visible:outline-2 focus-visible:outline-[#a77823]",
                      party.id === selected?.id && "bg-[#faf6f2]",
                    )}
                  >
                    <span className="min-w-0 font-bold [overflow-wrap:anywhere]">
                      {party.name}
                    </span>
                    <span className="text-[13px] text-[var(--review-dim)]">
                      {kindLabel(party.kind)}
                      {party.tax_id ? ` · NIF ${party.tax_id}` : " · sans NIF"}
                      {` · ${triState(party.is_resident, "Résident", "Non-résident")}`}
                      {party.attestation_expiry
                        ? ` · attestation jusqu'au ${party.attestation_expiry}`
                        : ""}
                    </span>
                    {duplicates.has(party.id) ? (
                      <span className="rounded-full bg-[var(--review-amber-bg)] px-2.5 py-0.5 text-[11.5px] font-bold text-[var(--review-gold-ink)]">
                        Doublon probable — à trancher
                      </span>
                    ) : null}
                  </button>
                </li>
              ))}
            </ul>
          )}

          {showCreate && canWrite ? (
            <form
              className="space-y-4 border-t border-[var(--review-rule)] pt-5"
              onSubmit={(event) => {
                event.preventDefault()
                void mutate(
                  () => createThirdParty(tenantId, draftBody(createDraft)),
                  "Tiers créé.",
                  true,
                )
              }}
            >
              <h3 className="review-title text-[21px]">Nouveau tiers</h3>
              <DraftForm draft={createDraft} onChange={setCreateDraft} idPrefix="create" />
              <button
                type="submit"
                disabled={pending || createDraft.name.trim() === ""}
                className="rounded-lg bg-[var(--review-pine)] px-5 py-2.5 text-sm font-bold text-white focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#a77823] disabled:bg-[#efe9e3] disabled:text-[var(--review-soft)]"
              >
                {pending ? "Création…" : "Créer le tiers"}
              </button>
            </form>
          ) : null}

          {selected ? (
            <form
              className="space-y-4 border-t border-[var(--review-rule)] pt-5"
              onSubmit={(event) => {
                event.preventDefault()
                void mutate(
                  () => patchThirdParty(tenantId, selected.id, draftBody(editDraft)),
                  "Fiche tiers enregistrée.",
                  false,
                )
              }}
            >
              <h3 className="review-title text-[21px]">Fiche : {selected.name}</h3>
              <p className="text-[13px] text-[var(--review-dim)]">
                Résidence : {triState(selected.is_resident, "Résident", "Non-résident")}
                {" · "}Retenue :{" "}
                {triState(selected.withholding_subject, "Assujetti", "Non assujetti")}
                {" · "}Attestation :{" "}
                {selected.attestation_ref
                  ? `${selected.attestation_ref}${selected.attestation_expiry ? ` jusqu'au ${selected.attestation_expiry}` : ""}`
                  : "non renseignée"}
                . L'attestation au dossier est un contrôle de revue : elle ne
                change pas le taux de retenue.
              </p>
              {canWrite ? (
                <>
                  <DraftForm draft={editDraft} onChange={setEditDraft} idPrefix="edit" />
                  <button
                    type="submit"
                    disabled={pending || editDraft.name.trim() === ""}
                    className="rounded-lg bg-[var(--review-pine)] px-5 py-2.5 text-sm font-bold text-white focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#a77823] disabled:bg-[#efe9e3] disabled:text-[var(--review-soft)]"
                  >
                    {pending ? "Enregistrement…" : "Enregistrer la fiche"}
                  </button>
                </>
              ) : (
                <p className="text-[13px] text-[var(--review-dim)]">
                  Lecture seule : seul le droit hitl (ou un jeton admin) peut
                  modifier les fiches tiers.
                </p>
              )}
            </form>
          ) : null}

          {selected ? (
            <ThirdPartyAccount
              key={selected.id}
              tenantId={tenantId}
              party={selected}
              canWrite={canWrite}
            />
          ) : null}
        </div>
      </section>
    </div>
  )
}
