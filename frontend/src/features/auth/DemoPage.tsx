// Atterrissage du lien de démo à usage unique (#164).
// Le fragment a été lu et retiré de l'URL avant le premier rendu
// (main.tsx / demoCode.ts) : le code ne vit qu'en mémoire jusqu'à
// la confirmation, n'est jamais affiché ni stocké. Un simple
// chargement (aperçu de messagerie) ne consomme rien.

import { useEffect, useRef, useState } from "react"
import { Link } from "react-router-dom"
import { useQuery } from "@tanstack/react-query"
import { Landmark, TriangleAlert } from "lucide-react"
import {
  activateBrowserModeIfUnchanged,
  getSessionVersion,
  hasManualConfig,
  isCurrentSession,
  snapshotStoredConfig,
} from "@/api/config"
import { exchangeDemoCode, fetchSessionConfig } from "@/api/client"
import { useTenant } from "@/api/tenant"
import { hasDemoCode, takeDemoCode } from "./demoCode"

export default function DemoPage() {
  const tenant = useTenant()
  const [codePresent, setCodePresent] = useState(() => hasDemoCode())
  const [exchanging, setExchanging] = useState(false)
  const [failed, setFailed] = useState(false)
  const [configPreserved, setConfigPreserved] = useState(false)
  const started = useRef(false)
  useEffect(() => {
    const onCode = () => {
      started.current = false
      setFailed(false)
      setCodePresent(hasDemoCode())
    }
    window.addEventListener("ohada-demo-code", onCode)
    return () => window.removeEventListener("ohada-demo-code", onCode)
  }, [])
  const config = useQuery({
    queryKey: ["auth", "session-config"],
    queryFn: fetchSessionConfig,
    retry: false,
    staleTime: 60_000,
  })

  const sessionActive = tenant.tenantId !== null
  const manualConfig = hasManualConfig()
  const blockedBySession = sessionActive || manualConfig
  const demoEnabled = config.data?.demo_enabled === true

  async function openDemo() {
    if (started.current) return
    started.current = true
    const code = takeDemoCode()
    if (code === null) {
      setFailed(true)
      return
    }
    setExchanging(true)
    // Garde multi-onglets : instantané de la configuration et
    // génération de session avant l'échange asynchrone. Une
    // config manuelle enregistrée entre-temps dans un autre
    // onglet (ou une rotation de session) ne doit pas être
    // effacée par le basculement qui suit l'échange.
    const configSnapshot = snapshotStoredConfig()
    const sessionVersion = getSessionVersion()
    try {
      await exchangeDemoCode(code)
    } catch {
      // Générique : invalide, expiré, révoqué, déjà utilisé ou
      // réseau, sans révéler lequel. Le code est consommé côté
      // mémoire dans tous les cas.
      setExchanging(false)
      setFailed(true)
      return
    }
    // Session démo posée en cookie : bascule navigateur gardée
    // (configuration inchangée depuis l'instantané, même
    // génération de session) puis accueil, /me confirmera
    // l'identité démo. Si un autre onglet a enregistré une
    // configuration manuelle ou fait tourner la session pendant
    // l'échange, elle est conservée telle quelle : pas de
    // basculement, pas de redirection, message explicite.
    if (
      !isCurrentSession(sessionVersion) ||
      !activateBrowserModeIfUnchanged(configSnapshot)
    ) {
      setExchanging(false)
      setConfigPreserved(true)
      return
    }
    window.location.replace("/")
  }

  return (
    <div className="mx-auto w-full max-w-md py-10">
      <section
        aria-labelledby="demo-heading"
        className="rounded-[13px] border border-[#ddd3ca] bg-white p-6 shadow-[0_1px_2px_rgba(77,53,51,0.04)] sm:p-8"
      >
        <span className="grid size-11 place-items-center rounded-[10px] bg-[#123a33] text-[#e0bd75]">
          <Landmark className="size-6" aria-hidden />
        </span>
        <h1 id="demo-heading" className="mt-4 font-serif text-3xl tracking-tight">
          Démonstration OHADA
        </h1>
        <p className="mt-2 text-sm text-muted-foreground">
          Accès en lecture seule à un espace de démonstration fictif,
          pour une courte durée. Aucune donnée réelle, aucune écriture.
        </p>

        {!codePresent && !failed ? (
          <div role="alert" className="mt-5 rounded-lg bg-[#faf6f2] px-4 py-3.5 text-sm">
            <p className="flex items-center gap-2 font-bold">
              <TriangleAlert className="size-4 flex-none" aria-hidden />
              Lien incomplet ou déjà ouvert
            </p>
            <p className="mt-0.5 text-[13px] text-muted-foreground">
              Rouvrez le lien de démonstration reçu, sans le modifier.
              Si la page a été rechargée, le lien doit être rouvert.
            </p>
          </div>
        ) : null}

        {configPreserved ? (
          <div role="alert" className="mt-5 rounded-lg bg-[#faf6f2] px-4 py-3.5 text-sm">
            <p className="flex items-center gap-2 font-bold">
              <TriangleAlert className="size-4 flex-none" aria-hidden />
              Configuration conservée
            </p>
            <p className="mt-0.5 text-[13px] text-muted-foreground">
              Une configuration a été enregistrée dans un autre
              onglet pendant l'ouverture de la démo. Elle n'a pas
              été modifiée. Demandez un nouveau lien si besoin.
            </p>
          </div>
        ) : null}

        {failed ? (
          <div role="alert" className="mt-5 rounded-lg bg-[#faf6f2] px-4 py-3.5 text-sm">
            <p className="flex items-center gap-2 font-bold">
              <TriangleAlert className="size-4 flex-none" aria-hidden />
              Ce lien ne peut plus ouvrir la démo
            </p>
            <p className="mt-0.5 text-[13px] text-muted-foreground">
              Il a peut-être expiré ou déjà été utilisé. Demandez un
              nouveau lien à la personne qui vous l'a envoyé.
            </p>
          </div>
        ) : null}

        {codePresent && !failed && tenant.isLoading ? (
          <p role="status" aria-live="polite" className="mt-5 text-sm">
            Vérification de la session…
          </p>
        ) : null}

        {codePresent && !failed && !tenant.isLoading && blockedBySession ? (
          <div role="alert" className="mt-5 rounded-lg bg-[#faf6f2] px-4 py-3.5 text-sm">
            <p className="flex items-center gap-2 font-bold">
              <TriangleAlert className="size-4 flex-none" aria-hidden />
              Une session est déjà active
            </p>
            <p className="mt-0.5 text-[13px] text-muted-foreground">
              La démo ne remplace pas votre session actuelle.
              Déconnectez-vous d'abord, ou rouvrez ce lien dans une
              fenêtre privée. Votre configuration n'a pas été modifiée.
            </p>
          </div>
        ) : null}

        {codePresent && !failed && !blockedBySession && config.isSuccess && !demoEnabled ? (
          <div role="alert" className="mt-5 rounded-lg bg-[#faf6f2] px-4 py-3.5 text-sm">
            <p className="flex items-center gap-2 font-bold">
              <TriangleAlert className="size-4 flex-none" aria-hidden />
              Démonstration indisponible
            </p>
            <p className="mt-0.5 text-[13px] text-muted-foreground">
              Le lien de démo n'est pas activé sur ce service.
            </p>
          </div>
        ) : null}

        {codePresent && !failed ? (
          <button
            type="button"
            onClick={() => void openDemo()}
            disabled={
              exchanging || tenant.isLoading || blockedBySession || !demoEnabled
            }
            className="mt-6 w-full rounded-lg bg-[#123a33] px-4 py-3 text-sm font-bold text-[#f8f5ef] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#a77823] disabled:opacity-50"
          >
            {exchanging ? "Ouverture de la démo…" : "Ouvrir la démo"}
          </button>
        ) : null}

        <p className="mt-4 text-[13px] text-muted-foreground">
          Vous avez un compte ?{" "}
          <Link to="/connexion" className="font-bold underline">
            Se connecter
          </Link>
        </p>
      </section>
    </div>
  )
}
