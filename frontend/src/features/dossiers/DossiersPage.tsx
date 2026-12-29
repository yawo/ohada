// Écran « Dossiers » (#204) : liste des adhésions, bascule,
// création par un opérateur cabinet, membres et rôles du dossier
// sélectionné. Le serveur décide ; les refus sont affichés tels
// quels. Aucune auto-inscription : un membre est une identité
// déjà préautorisée, retrouvée par son courriel d'affichage.

import { useState } from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import {
  createDossier,
  isApiError,
  listDossierMembers,
  removeDossierMember,
  switchDossier,
  upsertDossierMember,
} from "@/api/client.ts"
import { useTenant } from "@/api/tenant.ts"
import { cn } from "@/lib/utils.ts"

function errorMessage(error: unknown): string {
  if (isApiError(error)) {
    if (error.status === 404)
      return "Identité non préautorisée, voir l'opérateur."
    if (error.status === 409)
      return "Refusé : le dernier propriétaire ne peut pas être retiré, ou courriel ambigu."
    if (error.status === 403)
      return "Refusé : droit insuffisant pour cette action sur ce dossier."
    return error.message
  }
  return error instanceof Error ? error.message : "Erreur inattendue"
}

const inputClass =
  "w-full rounded-lg border border-[#cbbfae] bg-white px-3 py-2 text-sm focus-visible:outline-2 focus-visible:outline-[#a77823]"
const buttonClass =
  "rounded-lg bg-[#123a33] px-4 py-2 text-sm font-bold text-[#f8f5ef] disabled:opacity-50"

export default function DossiersPage() {
  const tenant = useTenant()
  const queryClient = useQueryClient()
  const [selected, setSelected] = useState<string | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [notice, setNotice] = useState<string | null>(null)
  const [name, setName] = useState("")
  const [country, setCountry] = useState<"CI" | "TG" | "SN">("TG")
  const [regime, setRegime] = useState<"NORMAL" | "SMT">("NORMAL")
  const [email, setEmail] = useState("")
  const [memberIdentity, setMemberIdentity] = useState<string | null>(null)
  const [hitl, setHitl] = useState(false)
  const [settings, setSettings] = useState(false)
  const [owner, setOwner] = useState(false)

  const activeId = tenant.tenantId
  const selectedDossier =
    tenant.dossiers.find((dossier) => dossier.id === selected) ??
    tenant.dossiers.find((dossier) => dossier.id === activeId) ??
    tenant.dossiers[0]
  const canManage =
    tenant.cabinetOperator || (selectedDossier?.is_owner ?? false)

  const members = useQuery({
    queryKey: ["dossier-members", selectedDossier?.id ?? ""],
    enabled: Boolean(selectedDossier) && canManage,
    retry: false,
    queryFn: () => listDossierMembers(selectedDossier?.id ?? ""),
  })

  const invalidate = () =>
    queryClient.invalidateQueries({
      queryKey: ["dossier-members", selectedDossier?.id ?? ""],
    })

  const create = useMutation({
    mutationFn: () =>
      createDossier({
        name: name.trim(),
        country_code: country,
        accounting_regime: regime,
      }),
    onSuccess: async (result) => {
      setError(null)
      setNotice(
        `Dossier « ${result.dossier.name} » créé. Basculez dessus depuis la liste après rechargement.`,
      )
      setName("")
      tenant.refetch()
    },
    onError: (mutationError) => setError(errorMessage(mutationError)),
  })

  const upsert = useMutation({
    mutationFn: () => {
      const scopes: Array<"read" | "hitl" | "settings"> = ["read"]
      if (hitl) scopes.push("hitl")
      if (settings) scopes.push("settings")
      return upsertDossierMember(
        selectedDossier?.id ?? "",
        memberIdentity ?? "nouveau-membre",
        { scopes, is_owner: owner, email: email.trim() || null },
      )
    },
    onSuccess: async () => {
      setError(null)
      setNotice("Adhésion enregistrée.")
      setEmail("")
      setMemberIdentity(null)
      await invalidate()
    },
    onError: (mutationError) => setError(errorMessage(mutationError)),
  })

  const remove = useMutation({
    mutationFn: (identityId: string) =>
      removeDossierMember(selectedDossier?.id ?? "", identityId),
    onSuccess: async () => {
      setError(null)
      setNotice("Adhésion retirée.")
      await invalidate()
    },
    onError: (mutationError) => setError(errorMessage(mutationError)),
  })

  async function switchTo(tenantId: string) {
    setError(null)
    try {
      await switchDossier(tenantId)
    } catch (switchError) {
      setError(errorMessage(switchError))
    }
  }

  return (
    <div className="mx-auto max-w-4xl">
      <h1 className="font-serif text-3xl">Dossiers</h1>
      <p className="mt-1 text-sm text-muted-foreground">
        Un cabinet, plusieurs dossiers : vos adhésions, vos rôles par
        dossier, bascule sans perdre la session.
      </p>
      {tenant.activeDossierRemoved ? (
        <p role="alert" className="mt-4 rounded-lg bg-[#f7e3e0] px-4 py-3 text-sm font-semibold text-[#8c2b1d]">
          Votre adhésion au dossier actif a été retirée. Choisissez un
          autre dossier ci-dessous ; aucune bascule silencieuse n'a eu lieu.
        </p>
      ) : null}
      {error ? (
        <p role="alert" className="mt-4 rounded-lg bg-[#f7e3e0] px-4 py-3 text-sm text-[#8c2b1d]">
          {error}
        </p>
      ) : null}
      {notice ? (
        <p role="status" className="mt-4 rounded-lg bg-[#e7efe9] px-4 py-3 text-sm text-[#1d5c43]">
          {notice}
        </p>
      ) : null}

      <section aria-label="Vos dossiers" className="mt-6">
        <h2 className="text-lg font-bold">Vos dossiers</h2>
        {tenant.dossiers.length === 0 ? (
          <p className="mt-2 text-sm text-muted-foreground">
            Aucune adhésion active. Demandez à l'opérateur de vérifier
            votre préautorisation.
          </p>
        ) : (
          <ul className="mt-3 divide-y divide-[#e2d9cb] rounded-xl border border-[#e2d9cb] bg-white">
            {tenant.dossiers.map((dossier) => (
              <li
                key={dossier.id}
                className="flex flex-wrap items-center gap-x-3 gap-y-2 px-4 py-3"
              >
                <button
                  type="button"
                  onClick={() => setSelected(dossier.id)}
                  className="min-w-0 text-left font-semibold underline-offset-2 hover:underline"
                  aria-current={selectedDossier?.id === dossier.id}
                >
                  {dossier.name}
                </button>
                <span className="rounded border border-[#cbbfae] px-1.5 py-0.5 text-[11px] font-bold">
                  {dossier.country_code}
                </span>
                <span className="text-xs text-muted-foreground">
                  {dossier.scopes.join(", ")}
                  {dossier.is_owner ? " · propriétaire" : ""}
                </span>
                {dossier.id === activeId ? (
                  <span className="ml-auto text-xs font-bold text-[#1d5c43]">
                    Dossier actif
                  </span>
                ) : (
                  <button
                    type="button"
                    onClick={() => void switchTo(dossier.id)}
                    className={cn(buttonClass, "ml-auto")}
                  >
                    Basculer sur {dossier.name}
                  </button>
                )}
              </li>
            ))}
          </ul>
        )}
      </section>

      {tenant.cabinetOperator ? (
        <section aria-label="Créer un dossier" className="mt-8 rounded-xl border border-[#e2d9cb] bg-white p-4">
          <h2 className="text-lg font-bold">Créer un dossier</h2>
          <p className="mt-1 text-sm text-muted-foreground">
            Identifiant généré par le serveur, journaux semés, vous en
            devenez propriétaire. Aucun compte financier à la création :
            pas de rapprochement bancaire tant que l'écran correspondant
            n'existe pas.
          </p>
          <div className="mt-3 grid gap-3 sm:grid-cols-3">
            <label className="text-sm font-semibold">
              Nom du dossier
              <input
                className={inputClass}
                value={name}
                onChange={(event) => setName(event.target.value)}
                placeholder="Client fictif SARL"
              />
            </label>
            <label className="text-sm font-semibold">
              Pays
              <select
                className={inputClass}
                value={country}
                onChange={(event) =>
                  setCountry(event.target.value as "CI" | "TG" | "SN")
                }
              >
                <option value="TG">Togo (TG)</option>
                <option value="CI">Côte d'Ivoire (CI)</option>
                <option value="SN">Sénégal (SN)</option>
              </select>
            </label>
            <label className="text-sm font-semibold">
              Régime
              <select
                className={inputClass}
                value={regime}
                onChange={(event) =>
                  setRegime(event.target.value as "NORMAL" | "SMT")
                }
              >
                <option value="NORMAL">Normal</option>
                <option value="SMT">SMT</option>
              </select>
            </label>
          </div>
          <button
            type="button"
            className={cn(buttonClass, "mt-4")}
            disabled={name.trim() === "" || create.isPending}
            onClick={() => create.mutate()}
          >
            {create.isPending ? "Création…" : "Créer le dossier"}
          </button>
        </section>
      ) : (
        <p className="mt-8 text-sm text-muted-foreground">
          La création de dossier exige le droit opérateur cabinet,
          attribué par l'opérateur. Vos adhésions actuelles restent
          utilisables.
        </p>
      )}

      {selectedDossier ? (
        <section aria-label="Membres du dossier" className="mt-8">
          <h2 className="text-lg font-bold">
            Membres — {selectedDossier.name}
          </h2>
          {!canManage ? (
            <p className="mt-2 text-sm text-muted-foreground">
              Seul un propriétaire du dossier ou un opérateur cabinet
              peut voir et gérer les membres.
            </p>
          ) : members.isPending ? (
            <p role="status" className="mt-2 text-sm">Chargement des membres…</p>
          ) : members.isError ? (
            <p role="alert" className="mt-2 text-sm text-[#8c2b1d]">
              {errorMessage(members.error)}
            </p>
          ) : (
            <>
              <ul className="mt-3 divide-y divide-[#e2d9cb] rounded-xl border border-[#e2d9cb] bg-white">
                {(members.data?.members ?? []).map((member) => (
                  <li
                    key={member.identity_id}
                    className="flex flex-wrap items-center gap-x-3 gap-y-2 px-4 py-3 text-sm"
                  >
                    <span className="min-w-0 break-all font-semibold">
                      {member.email ?? member.actor}
                    </span>
                    <span className="text-xs text-muted-foreground">
                      {member.scopes.join(", ")}
                      {member.is_owner ? " · propriétaire" : ""}
                      {member.identity_disabled ? " · identité désactivée" : ""}
                    </span>
                    <span className="ml-auto flex gap-2">
                      <button
                        type="button"
                        className="rounded-lg border border-[#cbbfae] px-3 py-1.5 font-semibold"
                        onClick={() => {
                          setMemberIdentity(member.identity_id)
                          setEmail(member.email ?? "")
                          setHitl(member.scopes.includes("hitl"))
                          setSettings(member.scopes.includes("settings"))
                          setOwner(member.is_owner)
                        }}
                      >
                        Modifier {member.email ?? member.actor}
                      </button>
                      <button
                        type="button"
                        className="rounded-lg border border-[#cbbfae] px-3 py-1.5 font-semibold text-[#8c2b1d]"
                        disabled={remove.isPending}
                        onClick={() => remove.mutate(member.identity_id)}
                      >
                        Retirer {member.email ?? member.actor}
                      </button>
                    </span>
                  </li>
                ))}
              </ul>
              <div className="mt-4 rounded-xl border border-[#e2d9cb] bg-white p-4">
                <h3 className="font-bold">Ajouter ou modifier une adhésion</h3>
                <p className="mt-1 text-sm text-muted-foreground">
                  Le collègue doit déjà avoir une identité préautorisée ;
                  un courriel inconnu est refusé. Aucune invitation par
                  courriel, aucune auto-inscription.
                </p>
                <label className="mt-3 block text-sm font-semibold">
                  Courriel du collègue préautorisé
                  <input
                    className={inputClass}
                    type="email"
                    value={email}
                    onChange={(event) => {
                      setEmail(event.target.value)
                      setMemberIdentity(null)
                    }}
                    placeholder="collegue@cabinet.example"
                  />
                </label>
                <div className="mt-3 flex flex-wrap gap-4 text-sm">
                  <label className="flex items-center gap-2">
                    <input type="checkbox" checked disabled /> Lecture (read)
                  </label>
                  <label className="flex items-center gap-2">
                    <input
                      type="checkbox"
                      checked={hitl}
                      onChange={(event) => setHitl(event.target.checked)}
                    />
                    Validation HITL (hitl)
                  </label>
                  <label className="flex items-center gap-2">
                    <input
                      type="checkbox"
                      checked={settings}
                      onChange={(event) => setSettings(event.target.checked)}
                    />
                    Réglages (settings)
                  </label>
                  <label className="flex items-center gap-2">
                    <input
                      type="checkbox"
                      checked={owner}
                      onChange={(event) => setOwner(event.target.checked)}
                    />
                    Propriétaire
                  </label>
                </div>
                <button
                  type="button"
                  className={cn(buttonClass, "mt-4")}
                  disabled={
                    (email.trim() === "" && memberIdentity === null) ||
                    upsert.isPending
                  }
                  onClick={() => upsert.mutate()}
                >
                  {upsert.isPending ? "Enregistrement…" : "Enregistrer l'adhésion"}
                </button>
              </div>
            </>
          )}
        </section>
      ) : null}
    </div>
  )
}
