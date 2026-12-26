import { useState, type ReactNode } from "react"
import { Link, Navigate, NavLink, Route, Routes, useLocation, useNavigate } from "react-router-dom"
import { useQuery } from "@tanstack/react-query"
import { Landmark } from "lucide-react"
import LedgerPage from "@/features/ledger/LedgerPage"
import ReconciliationPage from "@/features/reconciliation/ReconciliationPage"
import InvoicesPage from "@/features/invoices/InvoicesPage"
import SettingsPage from "@/features/settings/SettingsPage"
import UploadPage from "@/features/upload/UploadPage"
import DashboardPage from "@/features/dashboard/DashboardPage"
import ConnexionPage from "@/features/auth/ConnexionPage"
import DemoPage from "@/features/auth/DemoPage"
import { logoutBrowserSession } from "@/api/client"
import { activeCountryCode, countryName } from "@/features/dashboard/dashboard"
import { loadTenantSettings, tenantSettingsKey } from "@/features/settings/settingsQuery"
import { useTenant } from "@/api/tenant"
import { CopilotDrawer } from "@/components/copilot/CopilotDrawer"
import { cn } from "@/lib/utils"

// Routes declarees dans le scaffold (issue #61). Les issues d'ecrans de la
// vague 2 (#63, #64, #65) remplissent leur dossier features/ sans toucher
// a ce fichier. Exception #155 : l'accueil (tableau de bord) a son
// habillage d'en-tête propre (vert pin, maquette validée) ; les autres
// écrans gardent l'en-tête historique, destinations inchangées.
// #157/#158 Grand livre, #159 Rapprochement et #161 Réglages
// réutilisent le même en-tête pin, limité à leur route.
const navItems = [
  { to: "/", label: "Accueil", end: true },
  { to: "/ledger", label: "Ledger", end: false },
  { to: "/reconciliation", label: "Rapprochement", end: false },
  { to: "/invoices", label: "Factures / HITL", end: false },
  { to: "/upload", label: "Upload", end: false },
  { to: "/settings", label: "Réglages", end: false },
]

// Libellés de la maquette d'accueil (#155), mêmes destinations.
const homeNavItems = [
  { to: "/", label: "Accueil", end: true },
  { to: "/invoices", label: "Factures / HITL", end: false },
  { to: "/ledger", label: "Grand livre", end: false },
  { to: "/reconciliation", label: "Rapprochement", end: false },
  { to: "/upload", label: "Importer", end: false },
  { to: "/settings", label: "Réglages", end: false },
]

/**
 * Indicateur de pays de l'en-tête d'accueil : même provenance que la
 * carte périmètre (réglages du tenant, country_code). Pays inconnu :
 * aucun indicateur, jamais CI par défaut.
 */
function HomeCountryIndicator({ alwaysVisible = false }: { alwaysVisible?: boolean }) {
  const tenant = useTenant()
  const settings = useQuery({
    queryKey: tenantSettingsKey(tenant.tenantId ?? ""),
    enabled: tenant.tenantId !== null,
    retry: false,
    queryFn: ({ signal }) => loadTenantSettings(tenant.tenantId ?? "", signal),
  })
  const active = activeCountryCode(settings.data?.country_code)
  if (active === null) return null
  return (
    <span className={cn("ml-auto items-center gap-2 text-[13px] text-[#edf3ef]", alwaysVisible ? "inline-flex" : "hidden sm:inline-flex")}>
      <span className="grid h-[25px] w-[27px] place-items-center rounded-[5px] border border-[#7e9a8f] text-[11px] font-bold tracking-wide text-[#f0d195]">
        {active}
      </span>
      {countryName(active)}
    </span>
  )
}

/**
 * Compte courant (#163) : tenant confirmé par /me et déconnexion
 * en mode navigateur. En mode manuel, le jeton se gère dans
 * Réglages. Aucune identité affichée avant /me.
 */
function AccountControl({ pine = false }: { pine?: boolean }) {
  const tenant = useTenant()
  const navigate = useNavigate()
  const [loggingOut, setLoggingOut] = useState(false)
  const [error, setError] = useState<string | null>(null)
  if (tenant.tenantId === null) {
    return (
      <Link
        to="/connexion"
        className={cn(
          "shrink-0 rounded-lg px-3 py-2 text-sm font-semibold focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#a77823]",
          pine ? "text-[#f8f5ef] hover:bg-[#31554a]" : "hover:bg-accent",
        )}
      >
        Se connecter
      </Link>
    )
  }
  async function logout() {
    setLoggingOut(true)
    setError(null)
    try {
      await logoutBrowserSession()
      navigate("/connexion?etat=deconnecte", { replace: true })
    } catch {
      setError("Déconnexion impossible, session toujours active.")
      setLoggingOut(false)
    }
  }
  return (
    <span className="flex shrink-0 flex-wrap items-center gap-2 text-[13px]">
      <span aria-label={`Espace ${tenant.tenantId}`} className={pine ? "text-[#edf3ef]" : undefined}>
        {tenant.tenantId}
      </span>
      {tenant.authMode === "browser" ? (
        <button
          type="button"
          onClick={() => void logout()}
          disabled={loggingOut}
          className={cn(
            "rounded-lg px-3 py-2 text-sm font-semibold focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#a77823] disabled:opacity-50",
            pine ? "text-[#f8f5ef] hover:bg-[#31554a]" : "hover:bg-accent",
          )}
        >
          {loggingOut ? "Déconnexion…" : "Se déconnecter"}
        </button>
      ) : null}
      {error ? <span role="alert">{error}</span> : null}
    </span>
  )
}

/**
 * Garde des écrans métier (#163) : chargement sans ancien tenant,
 * 401 vers /connexion, 403 sans boucle Google, réseau avec reprise.
 * Réglages reste accessible pour le jeton manuel.
 */
function Protected({ children }: { children: ReactNode }) {
  const tenant = useTenant()
  if (tenant.tenantId !== null) return <>{children}</>
  if (tenant.isLoading) {
    return <p role="status" aria-live="polite">Vérification de la session…</p>
  }
  if (tenant.error?.kind === "forbidden") {
    return (
      <div role="alert" className="mx-auto max-w-md rounded-lg bg-[#faf6f2] px-4 py-3.5 text-sm">
        <p className="font-bold">Accès refusé</p>
        <p className="mt-0.5 text-muted-foreground">
          Votre identité est reconnue mais sans droit sur cet espace.
          Demandez à l'opérateur de vérifier l'association tenant/droits.
        </p>
      </div>
    )
  }
  if (tenant.error?.kind === "network") {
    return (
      <div role="alert" className="mx-auto max-w-md rounded-lg bg-[#faf6f2] px-4 py-3.5 text-sm">
        <p className="font-bold">Service injoignable</p>
        <p className="mt-0.5 text-muted-foreground">{tenant.error.message}</p>
        <button
          type="button"
          onClick={tenant.refetch}
          className="mt-3 rounded-lg border border-[#cbbfae] bg-white px-4 py-2.5 text-sm font-bold focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#a77823]"
        >
          Réessayer
        </button>
      </div>
    )
  }
  return <Navigate to="/connexion" replace />
}

function HomeHeader({ alwaysShowCountry = false }: { alwaysShowCountry?: boolean }) {
  const tenant = useTenant()
  const authenticated = tenant.tenantId !== null
  return (
    <header className="border-b-2 border-[#d9b677] bg-[#123a33] text-[#f8f5ef]">
      <div className="mx-auto flex min-h-[69px] w-full max-w-[1280px] flex-wrap items-center gap-x-6 gap-y-2 px-4 py-2 sm:px-6">
        <span className="flex items-center gap-2.5 font-serif text-[28px] leading-none tracking-tight">
          <span className="grid size-[33px] place-items-center rounded-lg border border-[#ab9a6d] text-[#e0bd75]">
            <Landmark className="size-5" aria-hidden />
          </span>
          Ohada
        </span>
        {authenticated ? (
        <nav
          aria-label="Navigation principale"
          className="order-last flex w-full flex-wrap items-center gap-1 lg:order-none lg:w-auto"
        >
          {homeNavItems.map((item) => (
            <NavLink
              key={item.to}
              to={item.to}
              end={item.end}
              className={({ isActive }) =>
                cn(
                  "rounded-lg px-3 py-2 text-sm text-[#e1e8e3] hover:bg-[#31554a] hover:text-white focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#a77823]",
                  isActive && "bg-[#31554a] font-bold text-white",
                )
              }
            >
              {item.label}
            </NavLink>
          ))}
        </nav>
        ) : null}
        {authenticated ? <HomeCountryIndicator alwaysVisible={alwaysShowCountry} /> : null}
        <AccountControl pine />
        {/* Copilot accessible à toute largeur, Grand livre compris :
            l'en-tête se replie (flex-wrap) sans le masquer < 1024 px. */}
        {authenticated ? (
          <CopilotDrawer className="shrink-0 whitespace-nowrap border-[#7e9a8f] bg-transparent text-[#f8f5ef] disabled:opacity-100" />
        ) : null}
      </div>
    </header>
  )
}

export default function App() {
  const tenant = useTenant()
  const authenticated = tenant.tenantId !== null
  const location = useLocation()
  const isHome = location.pathname === "/"
  const isLedger = location.pathname === "/ledger"
  const isReconciliation = location.pathname === "/reconciliation"
  const isSettings = location.pathname === "/settings"
  const pineHeader = isHome || isLedger || isReconciliation || isSettings || location.pathname === "/connexion" || location.pathname === "/connexion/demo"
  return (
    <div
      className={cn(
        "min-h-screen text-foreground",
        pineHeader ? "bg-[#f4efec]" : "bg-background",
      )}
    >
      {pineHeader ? (
        <HomeHeader alwaysShowCountry={isLedger || isReconciliation || isSettings} />
      ) : (
        <header className="border-b">
          <div className="mx-auto flex max-w-6xl flex-wrap items-center gap-3 px-4 py-3">
            <span className="font-semibold">Ohada</span>
            {authenticated ? (
            <nav aria-label="Navigation principale" className="order-last flex w-full flex-wrap items-center gap-1 sm:order-none sm:w-auto sm:flex-1">
              {navItems.map((item) => (
                <NavLink
                  key={item.to}
                  to={item.to}
                  end={item.end}
                  className={({ isActive }) =>
                    cn(
                      "rounded-md px-3 py-1.5 text-sm text-muted-foreground hover:bg-accent hover:text-foreground",
                      isActive && "bg-accent text-foreground",
                    )
                  }
                >
                  {item.label}
                </NavLink>
              ))}
            </nav>
            ) : null}
            <AccountControl />
            {authenticated ? <CopilotDrawer /> : null}
          </div>
        </header>
      )}
      <main
        className={cn(
          "mx-auto w-full px-4 py-6",
          pineHeader ? "max-w-[1280px] sm:px-6 sm:py-8" : "max-w-6xl",
        )}
      >
        <Routes>
          <Route path="/connexion" element={<ConnexionPage />} />
          <Route path="/connexion/demo" element={<DemoPage />} />
          <Route path="/" element={<Protected><DashboardPage /></Protected>} />
          <Route path="/ledger" element={<Protected><LedgerPage /></Protected>} />
          <Route path="/reconciliation" element={<Protected><ReconciliationPage /></Protected>} />
          <Route path="/invoices" element={<Protected><InvoicesPage /></Protected>} />
          <Route path="/upload" element={<Protected><UploadPage /></Protected>} />
          <Route path="/settings" element={<SettingsPage />} />
          <Route path="*" element={<Navigate to="/" replace />} />
        </Routes>
      </main>
    </div>
  )
}
