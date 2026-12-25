// Écran de connexion (#163) : « Se connecter avec Google » ouvre
// OHADA sans passer par Réglages ni copier un jeton. Google confirme
// l'identité, OHADA décide seul du tenant et des droits : pas
// d'auto-inscription, pas de retour vers une URL arbitraire. Le
// jeton API manuel reste disponible pour scripts et dépannage.

import { useState } from "react"
import { Link, useSearchParams } from "react-router-dom"
import { useQuery } from "@tanstack/react-query"
import { Landmark, TriangleAlert } from "lucide-react"
import { fetchAuthConfig } from "@/api/client"
import { setAuthMode } from "@/api/config"
import { useTenant } from "@/api/tenant"

const ERROR_MESSAGES: Record<string, { title: string; detail: string }> = {
  annule: {
    title: "Connexion annulée",
    detail: "Vous avez interrompu la connexion Google. Vous pouvez réessayer.",
  },
  "non-autorise": {
    title: "Compte non autorisé",
    detail:
      "Ce compte Google n'est pas préautorisé pour un espace OHADA. Demandez à l'opérateur de l'enrôler, ou utilisez le jeton API manuel.",
  },
  expiree: {
    title: "Session expirée",
    detail: "Votre session a expiré ou a été révoquée. Reconnectez-vous.",
  },
  desactivee: {
    title: "Connexion Google désactivée",
    detail:
      "La connexion Google n'est pas activée sur cet environnement. Utilisez le jeton API manuel dans Réglages.",
  },
  connexion: {
    title: "La connexion a échoué",
    detail: "La vérification Google n'a pas abouti. Réessayez dans un instant.",
  },
}

export default function ConnexionPage() {
  const [params] = useSearchParams()
  const tenant = useTenant()
  const [starting, setStarting] = useState(false)
  const config = useQuery({
    queryKey: ["api", "auth-config"],
    queryFn: () => fetchAuthConfig(),
    retry: false,
    staleTime: 60_000,
  })
  const errorKey = params.get("erreur")
  const error =
    errorKey !== null ? (ERROR_MESSAGES[errorKey] ?? ERROR_MESSAGES.connexion) : null
  const googleEnabled = config.data?.google_enabled === true
  const alreadyConnected =
    tenant.authMode === "google" && tenant.tenantId !== null

  return (
    <div className="mx-auto w-full max-w-md px-1 py-8 sm:py-14">
      <section
        aria-labelledby="connexion-heading"
        className="rounded-[13px] border border-[#ddd3ca] bg-white p-6 shadow-[0_1px_2px_rgba(77,53,51,0.04)] sm:p-8"
      >
        <span className="grid size-11 place-items-center rounded-[10px] bg-[#123a33] text-[#e0bd75]">
          <Landmark className="size-6" aria-hidden />
        </span>
        <h1
          id="connexion-heading"
          className="mt-4 font-serif text-[32px] leading-tight tracking-tight text-[#123a33]"
        >
          Connexion à OHADA
        </h1>
        <p className="mt-2 text-[15px] leading-relaxed text-[#5c554e]">
          Connectez-vous avec le compte Google préautorisé pour votre
          espace comptable. Aucun jeton à copier.
        </p>

        {error !== null && !alreadyConnected ? (
          <div
            role="alert"
            className="mt-5 flex gap-3 rounded-lg bg-[#fbeae8] px-4 py-3.5 text-sm"
          >
            <TriangleAlert className="mt-0.5 size-4 flex-none text-[#a33b32]" aria-hidden />
            <div>
              <p className="font-bold text-[#a33b32]">{error.title}</p>
              <p className="mt-0.5 text-[13px] leading-relaxed text-[#5c554e]">
                {error.detail}
              </p>
            </div>
          </div>
        ) : null}

        {alreadyConnected ? (
          <div role="status" className="mt-5 rounded-lg bg-[#e7f0ea] px-4 py-3.5 text-sm">
            <p className="font-bold text-[#123a33]">Vous êtes connecté</p>
            <p className="mt-0.5 text-[13px] text-[#5c554e]">
              Espace : <strong>{tenant.tenantId}</strong>
              {tenant.email !== null ? (
                <>
                  {" · "}
                  <strong>{tenant.email}</strong>
                </>
              ) : null}
            </p>
            <Link
              to="/"
              className="mt-3 inline-block rounded-lg bg-[#123a33] px-4 py-2.5 text-sm font-bold text-white focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#a77823]"
            >
              Ouvrir l'accueil
            </Link>
          </div>
        ) : config.isPending ? (
          <p role="status" aria-live="polite" className="mt-6 text-sm text-[#5c554e]">
            Vérification des moyens de connexion…
          </p>
        ) : googleEnabled ? (
          <a
            href="/auth/google/start"
            aria-disabled={starting}
            onClick={() => setStarting(true)}
            className="mt-6 flex w-full items-center justify-center gap-3 rounded-lg border border-[#cbbfae] bg-white px-4 py-3 text-[15px] font-bold text-[#123a33] shadow-sm transition hover:bg-[#faf6f2] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#a77823]"
          >
            <svg aria-hidden viewBox="0 0 24 24" className="size-5 flex-none">
              <path
                fill="#4285F4"
                d="M23.5 12.3c0-.9-.1-1.5-.3-2.2H12v4.3h6.5c-.1 1.1-.8 2.7-2.4 3.8l3.7 2.9c2.2-2.1 3.7-5.1 3.7-8.8z"
              />
              <path
                fill="#34A853"
                d="M12 24c3.2 0 5.9-1.1 7.9-2.9l-3.7-2.9c-1 .7-2.4 1.2-4.2 1.2-3.2 0-5.9-2.1-6.8-5l-3.9 3C3.3 21.3 7.3 24 12 24z"
              />
              <path
                fill="#FBBC05"
                d="M5.2 14.4c-.2-.7-.4-1.5-.4-2.4s.1-1.7.4-2.4l-3.9-3C.5 8.2 0 10 0 12s.5 3.8 1.3 5.4l3.9-3z"
              />
              <path
                fill="#EA4335"
                d="M12 4.7c1.8 0 3 .8 3.7 1.4l3.3-3.2C17.9 1.1 15.2 0 12 0 7.3 0 3.3 2.7 1.3 6.6l3.9 3c.9-2.8 3.6-4.9 6.8-4.9z"
              />
            </svg>
            {starting ? "Redirection vers Google…" : "Se connecter avec Google"}
          </a>
        ) : (
          <p role="status" className="mt-6 text-sm leading-relaxed text-[#5c554e]">
            La connexion Google n'est pas activée sur cet environnement.
          </p>
        )}

        <p className="mt-6 border-t border-[#eee5da] pt-4 text-[13px] leading-relaxed text-[#5c554e]">
          Scripts et dépannage :{" "}
          <Link
            to="/settings"
            onClick={() => setAuthMode("manual")}
            className="font-bold text-[#123a33] underline underline-offset-2 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#a77823]"
          >
            utiliser le jeton API manuel
          </Link>
          .
        </p>
      </section>
    </div>
  )
}
