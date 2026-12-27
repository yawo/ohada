// Écran de connexion (#163) : Google OIDC serveur en mode
// navigateur, jeton manuel en repli explicite. Aucun secret, aucun
// jeton Google dans le navigateur ; le retour après succès est
// toujours l'accueil, jamais une URL arbitraire.

import { useState } from "react"
import { Link, Navigate, useSearchParams } from "react-router-dom"
import { useQuery } from "@tanstack/react-query"
import { Landmark, TriangleAlert } from "lucide-react"
import {
  activateBrowserMode,
  markBrowserLoginPending,
  takeAuthNotice,
} from "@/api/config"
import { fetchSessionConfig } from "@/api/client"
import { useTenant } from "@/api/tenant"

const STATE_MESSAGES: Record<string, { title: string; detail: string }> = {
  annulee: {
    title: "Connexion annulée",
    detail: "Vous avez interrompu la connexion Google. Rien n'a été ouvert.",
  },
  "non-autorise": {
    title: "Compte non autorisé",
    detail:
      "Ce compte Google n'est pas associé à un espace OHADA. Demandez à l'opérateur de préautoriser votre identité, puis réessayez.",
  },
  relancer: {
    title: "Connexion Google à relancer",
    detail: "Recommencez avec le bouton Se connecter avec Google.",
  },
  expiree: {
    title: "Session expirée",
    detail: "Votre session a expiré ou a été révoquée. Reconnectez-vous pour continuer.",
  },
  deconnecte: {
    title: "Vous êtes déconnecté",
    detail: "La session navigateur a été fermée côté serveur.",
  },
  indisponible: {
    title: "Connexion Google indisponible",
    detail:
      "La connexion Google n'est pas activée sur ce service. Utilisez le jeton manuel ou contactez l'opérateur.",
  },
  erreur: {
    title: "La connexion a échoué",
    detail: "La réponse du fournisseur d'identité n'a pas pu être vérifiée. Réessayez.",
  },
}

export default function ConnexionPage() {
  const tenant = useTenant()
  const [searchParams] = useSearchParams()
  const [starting, setStarting] = useState(false)
  const [notice] = useState(() => takeAuthNotice())
  const config = useQuery({
    queryKey: ["auth", "session-config"],
    queryFn: fetchSessionConfig,
    retry: false,
    staleTime: 60_000,
  })

  if (tenant.tenantId !== null) return <Navigate to="/" replace />

  const etat = searchParams.get("etat") ?? notice
  const message = etat !== null ? STATE_MESSAGES[etat] : undefined
  const googleEnabled = config.data?.google_enabled === true

  function startGoogle() {
    setStarting(true)
    activateBrowserMode()
    // Marquer le départ : au retour, la confirmation /me publiera
    // la notice qui réveille les autres onglets (#165 tour 4).
    markBrowserLoginPending()
    window.location.assign("/auth/google/start")
  }

  return (
    <div className="mx-auto w-full max-w-md py-10">
      <section
        aria-labelledby="connexion-heading"
        className="rounded-[13px] border border-[#ddd3ca] bg-white p-6 shadow-[0_1px_2px_rgba(77,53,51,0.04)] sm:p-8"
      >
        <span className="grid size-11 place-items-center rounded-[10px] bg-[#123a33] text-[#e0bd75]">
          <Landmark className="size-6" aria-hidden />
        </span>
        <h1 id="connexion-heading" className="mt-4 font-serif text-3xl tracking-tight">
          Connexion à OHADA
        </h1>
        <p className="mt-2 text-sm text-muted-foreground">
          Google confirme votre identité ; OHADA décide seul de votre espace
          et de vos droits. Aucune inscription automatique.
        </p>

        {message ? (
          <div
            role={etat === "deconnecte" ? "status" : "alert"}
            className="mt-5 rounded-lg bg-[#faf6f2] px-4 py-3.5 text-sm"
          >
            <p className="flex items-center gap-2 font-bold">
              {etat !== "deconnecte" ? (
                <TriangleAlert className="size-4 flex-none" aria-hidden />
              ) : null}
              {message.title}
            </p>
            <p className="mt-0.5 text-[13px] text-muted-foreground">{message.detail}</p>
          </div>
        ) : null}

        {tenant.isLoading || config.isPending ? (
          <p role="status" aria-live="polite" className="mt-5 text-sm">
            Vérification de la session…
          </p>
        ) : null}

        {config.isError ? (
          <div role="alert" className="mt-5 rounded-lg bg-[#faf6f2] px-4 py-3.5 text-sm">
            <p className="font-bold">Service injoignable</p>
            <p className="mt-0.5 text-[13px] text-muted-foreground">
              Impossible de vérifier si la connexion Google est activée.
            </p>
            <button
              type="button"
              onClick={() => void config.refetch()}
              className="mt-3 rounded-lg border border-[#cbbfae] bg-white px-4 py-2.5 text-sm font-bold focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#a77823]"
            >
              Réessayer
            </button>
          </div>
        ) : null}

        {config.isSuccess && !googleEnabled && etat !== "indisponible" ? (
          <div role="status" className="mt-5 rounded-lg bg-[#faf6f2] px-4 py-3.5 text-sm">
            <p className="font-bold">Connexion Google indisponible</p>
            <p className="mt-0.5 text-[13px] text-muted-foreground">
              Elle n'est pas activée sur ce service. Le jeton manuel reste disponible.
            </p>
          </div>
        ) : null}

        <button
          type="button"
          onClick={startGoogle}
          disabled={!googleEnabled || starting}
          className="mt-6 flex w-full items-center justify-center gap-3 rounded-lg bg-[#123a33] px-4 py-3 text-[15px] font-bold text-white hover:bg-[#1b4a41] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#a77823] disabled:cursor-not-allowed disabled:opacity-50"
        >
          <span
            aria-hidden
            className="grid size-6 place-items-center rounded-full bg-white font-serif text-base font-bold text-[#123a33]"
          >
            G
          </span>
          {starting ? "Redirection vers Google…" : "Se connecter avec Google"}
        </button>

        <p className="mt-5 text-center text-sm text-muted-foreground">
          Scripts ou dépannage :{" "}
          <Link
            to="/settings"
            className="font-semibold underline underline-offset-2 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#a77823]"
          >
            utiliser un jeton manuel
          </Link>
        </p>
      </section>
    </div>
  )
}
