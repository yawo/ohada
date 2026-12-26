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
import {
  abortDemoClaim,
  claimDemoSession,
  exchangeDemoCode,
  fetchSessionConfig,
  hasActiveBrowserSession,
} from "@/api/client"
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
    // Garde multi-onglets AVANT dépôt du cookie (#166 tour 2) :
    // instantané de la configuration et génération de session
    // avant l'échange. L'échange ne dépose aucun cookie, il rend
    // un claim court en mémoire. Les cookies Google/démo
    // distincts — session Google ouverte entre-temps dans un
    // autre onglet comprise — restent intacts tant que la
    // revalidation ci-dessous n'a pas
    // confirmé l'état inchangé et /me sans session.
    const configSnapshot = snapshotStoredConfig()
    const sessionVersion = getSessionVersion()
    let claim: string
    try {
      claim = await exchangeDemoCode(code)
    } catch {
      // Générique : invalide, expiré, révoqué, déjà utilisé ou
      // réseau, sans révéler lequel. Le code est consommé côté
      // mémoire dans tous les cas.
      setExchanging(false)
      setFailed(true)
      return
    }
    const unchanged = () =>
      isCurrentSession(sessionVersion) &&
      snapshotStoredConfig() === configSnapshot &&
      !hasManualConfig()
    if (!unchanged() || (await hasActiveBrowserSession()) || !unchanged()) {
      // Changement pendant l'échange : brûler le claim côté
      // serveur, ne rien déposer, conserver session/configuration
      // de l'autre onglet telles quelles.
      await abortDemoClaim(claim).catch(() => undefined)
      setExchanging(false)
      setConfigPreserved(true)
      return
    }
    try {
      // Dépôt du cookie démo distinct seulement ici ; le serveur
      // revérifie qu'aucune session n'est active au moment du
      // claim (409 sinon, claim brûlé, cookies intacts). Même en
      // fin parallèle, Google garde priorité côté serveur.
      await claimDemoSession(claim)
    } catch {
      setExchanging(false)
      setConfigPreserved(true)
      return
    }
    if (!activateBrowserModeIfUnchanged(configSnapshot)) {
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
