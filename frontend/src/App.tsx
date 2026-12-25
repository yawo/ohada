import { useState } from "react"
import { Navigate, NavLink, Route, Routes, useLocation, useNavigate } from "react-router-dom"
import { useQuery } from "@tanstack/react-query"
import { Landmark } from "lucide-react"
import LedgerPage from "@/features/ledger/LedgerPage"
import ReconciliationPage from "@/features/reconciliation/ReconciliationPage"
import InvoicesPage from "@/features/invoices/InvoicesPage"
import SettingsPage from "@/features/settings/SettingsPage"
import UploadPage from "@/features/upload/UploadPage"
import DashboardPage from "@/features/dashboard/DashboardPage"
import ConnexionPage from "@/features/connexion/ConnexionPage"
import { logoutSession } from "@/api/client"
import { invalidateSession, notifyAuthEvent } from "@/api/config"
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
 * Session Google : tenant courant d'après /me et déconnexion.
 * La déconnexion invalide la session côté serveur, efface les
 * caches (rotation de session) et prévient les autres onglets.
 */
function SessionControls({ pine = false }: { pine?: boolean }) {
  const tenant = useTenant()
  const navigate = useNavigate()
  const [leaving, setLeaving] = useState(false)
  if (tenant.authMode !== "google" || tenant.tenantId === null) return null
  async function logout() {
    setLeaving(true)
    try {
      await logoutSession()
    } catch {
      // Session déjà expirée/révoquée : la déconnexion locale suit.
    }
    notifyAuthEvent(null)
    // Rotation : identité, caches et aperçu de pièce de l'ancienne
    // session disparaissent avant l'écran de connexion.
    invalidateSession()
    navigate("/connexion", { replace: true })
  }
  return (
    <span
      className={cn(
        "inline-flex flex-wrap items-center gap-x-3 gap-y-1 text-[13px]",
        pine ? "text-[#edf3ef]" : "text-muted-foreground",
      )}
    >
      <span>
        Espace <strong>{tenant.tenantId}</strong>
        {tenant.email !== null ? <> · {tenant.email}</> : null}
      </span>
      <button
        type="button"
        disabled={leaving}
        onClick={() => void logout()}
        className={cn(
          "rounded-lg px-3 py-2 text-sm font-bold focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#a77823]",
          pine
            ? "border border-[#7e9a8f] text-[#f8f5ef] hover:bg-[#31554a]"
            : "border hover:bg-accent",
        )}
      >
        {leaving ? "Déconnexion…" : "Se déconnecter"}
      </button>
    </span>
  )
}

function HomeHeader({ alwaysShowCountry = false }: { alwaysShowCountry?: boolean }) {
  return (
    <header className="border-b-2 border-[#d9b677] bg-[#123a33] text-[#f8f5ef]">
      <div className="mx-auto flex min-h-[69px] w-full max-w-[1280px] flex-wrap items-center gap-x-6 gap-y-2 px-4 py-2 sm:px-6">
        <span className="flex items-center gap-2.5 font-serif text-[28px] leading-none tracking-tight">
          <span className="grid size-[33px] place-items-center rounded-lg border border-[#ab9a6d] text-[#e0bd75]">
            <Landmark className="size-5" aria-hidden />
          </span>
          Ohada
        </span>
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
        <HomeCountryIndicator alwaysVisible={alwaysShowCountry} />
        <SessionControls pine />
        {/* Copilot accessible à toute largeur, Grand livre compris :
            l'en-tête se replie (flex-wrap) sans le masquer < 1024 px. */}
        <CopilotDrawer className="shrink-0 whitespace-nowrap border-[#7e9a8f] bg-transparent text-[#f8f5ef] disabled:opacity-100" />
      </div>
    </header>
  )
}

export default function App() {
  const location = useLocation()
  const tenant = useTenant()
  const isConnexion = location.pathname === "/connexion"
  // Mode Google sans session valide : direction /connexion, sans
  // jamais afficher l'ancien tenant pendant la transition. Le mode
  // manuel garde son comportement historique (Réglages).
  const needsLogin =
    tenant.authMode === "google" &&
    !isConnexion &&
    !tenant.isLoading &&
    tenant.tenantId === null &&
    tenant.error?.kind === "unauthorized"
  const isHome = location.pathname === "/"
  const isLedger = location.pathname === "/ledger"
  const isReconciliation = location.pathname === "/reconciliation"
  const isSettings = location.pathname === "/settings"
  const pineHeader = isHome || isLedger || isReconciliation || isSettings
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
            <SessionControls />
            <CopilotDrawer />
          </div>
        </header>
      )}
      <main
        className={cn(
          "mx-auto w-full px-4 py-6",
          pineHeader ? "max-w-[1280px] sm:px-6 sm:py-8" : "max-w-6xl",
        )}
      >
        {needsLogin ? (
          <Navigate to="/connexion?erreur=expiree" replace />
        ) : (
        <Routes>
          <Route path="/connexion" element={<ConnexionPage />} />
          <Route path="/" element={<DashboardPage />} />
          <Route path="/ledger" element={<LedgerPage />} />
          <Route path="/reconciliation" element={<ReconciliationPage />} />
          <Route path="/invoices" element={<InvoicesPage />} />
          <Route path="/upload" element={<UploadPage />} />
          <Route path="/settings" element={<SettingsPage />} />
        </Routes>
        )}
      </main>
    </div>
  )
}
