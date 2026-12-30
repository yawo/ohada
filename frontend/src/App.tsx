import { useState, type ReactNode } from "react"
import { Link, Navigate, NavLink, Route, Routes, useLocation, useNavigate } from "react-router-dom"
import { useQuery } from "@tanstack/react-query"
import { Landmark } from "lucide-react"
import LedgerPage from "@/features/ledger/LedgerPage"
import ReportsPage from "@/features/reports/ReportsPage"
import IncomeStatementPage from "@/features/reports/IncomeStatementPage"
import BalanceSheetPage from "@/features/reports/BalanceSheetPage"
import NotesAnnexesPage from "@/features/reports/NotesAnnexesPage"
import CashFlowPage from "@/features/reports/CashFlowPage"
import ReconciliationPage from "@/features/reconciliation/ReconciliationPage"
import InvoicesPage from "@/features/invoices/InvoicesPage"
import SettingsPage from "@/features/settings/SettingsPage"
import UploadPage from "@/features/upload/UploadPage"
import DashboardPage from "@/features/dashboard/DashboardPage"
import WithholdingsPage from "@/features/withholding/WithholdingsPage"
import ThirdPartiesPage from "@/features/third-parties/ThirdPartiesPage"
import PeriodsPage from "@/features/periods/PeriodsPage"
import FiscalYearPage from "@/features/fiscal-year/FiscalYearPage"
import VatDeclarationPage from "@/features/vat-declaration/VatDeclarationPage"
import AssetsPage from "@/features/assets/AssetsPage"
import CashPage from "@/features/cash/CashPage"
import DossiersPage from "@/features/dossiers/DossiersPage"
import ConnexionPage from "@/features/auth/ConnexionPage"
import DemoPage from "@/features/auth/DemoPage"
import { logoutBrowserSession, switchDossier } from "@/api/client"
import { activeCountryCode, countryName } from "@/features/dashboard/dashboard"
import { loadTenantSettings, tenantSettingsKey } from "@/features/settings/settingsQuery"
import { useTenant } from "@/api/tenant"
import { CopilotDrawer } from "@/components/copilot/CopilotDrawer"
import { cn } from "@/lib/utils"

// Navigation unique (#185) : une seule définition, un seul en-tête
// vert pin (maquette #155) sur toutes les routes authentifiées,
// libellés français, même ordre, entrée active marquée pareil.
// Routes et comportement des écrans inchangés.
const navItems = [
  { to: "/", label: "Accueil", end: true },
  { to: "/invoices", label: "Factures / HITL", end: false },
  { to: "/ledger", label: "Grand livre", end: false },
  { to: "/etats", label: "États", end: true },
  { to: "/etats/tva", label: "TVA", end: false },
  { to: "/etats/compte-de-resultat", label: "Compte de résultat", end: false },
  { to: "/etats/bilan", label: "Bilan", end: false },
  { to: "/etats/notes-annexes", label: "Notes annexes", end: false },
  { to: "/etats/flux-de-tresorerie", label: "Flux de trésorerie", end: false },
  { to: "/reconciliation", label: "Rapprochement", end: false },
  { to: "/caisse", label: "Caisse", end: false },
  { to: "/withholdings", label: "Retenues TG", end: false },
  { to: "/tiers", label: "Tiers", end: false },
  { to: "/cloture", label: "Clôture", end: false },
  { to: "/exercice", label: "Exercice", end: false },
  { to: "/immobilisations", label: "Immobilisations", end: false },
  { to: "/upload", label: "Importer", end: false },
  { to: "/dossiers", label: "Dossiers", end: false },
  { to: "/settings", label: "Réglages", end: false },
]

/**
 * Indicateur de pays de l'en-tête : même provenance que la
 * carte périmètre (réglages du tenant, country_code). Pays inconnu :
 * aucun indicateur, jamais CI par défaut.
 */
function CountryIndicator() {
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
    <span className="ml-auto inline-flex items-center gap-2 text-[13px] text-[#edf3ef]">
      <span className="grid h-[25px] w-[27px] place-items-center rounded-[5px] border border-[#7e9a8f] text-[11px] font-bold tracking-wide text-[#f0d195]">
        {active}
      </span>
      {countryName(active)}
    </span>
  )
}

/**
 * Sélecteur de dossier (#204) : nom et pays du dossier actif,
 * liste des adhésions ; bascule serveur + purge du cache et
 * rechargement complet (switchDossier). Visible aussi quand
 * l'adhésion active a été retirée (retour au sélecteur).
 */
function DossierSelector() {
  const tenant = useTenant()
  const [error, setError] = useState<string | null>(null)
  if (tenant.authMethod !== "browser_session" || tenant.dossiers.length === 0)
    return null
  const active = tenant.dossiers.find((dossier) => dossier.id === tenant.tenantId)
  return (
    <span className="flex min-w-0 flex-wrap items-center gap-2 text-[13px]">
      <label className="flex min-w-0 items-center gap-2">
        <span className="sr-only">Dossier actif</span>
        <select
          aria-label="Dossier actif"
          className="max-w-[220px] truncate rounded-lg border border-[#7e9a8f] bg-[#123a33] px-2 py-2 text-sm font-semibold text-[#f8f5ef]"
          value={active?.id ?? ""}
          onChange={(event) => {
            const target = event.target.value
            if (target && target !== active?.id) {
              setError(null)
              switchDossier(target).catch(() =>
                setError("Bascule refusée, dossier inchangé."),
              )
            }
          }}
        >
          {active ? null : <option value="">Choisir un dossier</option>}
          {tenant.dossiers.map((dossier) => (
            <option key={dossier.id} value={dossier.id}>
              {dossier.name} ({dossier.country_code})
            </option>
          ))}
        </select>
      </label>
      {error ? <span role="alert">{error}</span> : null}
    </span>
  )
}

/**
 * Compte courant (#163) : tenant confirmé par /me et déconnexion
 * en mode navigateur. En mode manuel, le jeton se gère dans
 * Réglages. Aucune identité affichée avant /me.
 */
function AccountControl() {
  const tenant = useTenant()
  const navigate = useNavigate()
  const [loggingOut, setLoggingOut] = useState(false)
  const [error, setError] = useState<string | null>(null)
  if (tenant.tenantId === null && !tenant.activeDossierRemoved) {
    return (
      <Link
        to="/connexion"
        className={cn(
          "shrink-0 rounded-lg px-3 py-2 text-sm font-semibold text-[#f8f5ef] hover:bg-[#31554a] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#a77823]",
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
      <span
        aria-label={`Espace ${tenant.dossiers.find((dossier) => dossier.id === tenant.tenantId)?.name ?? tenant.tenantId}`}
        className="max-w-[180px] truncate text-[#edf3ef]"
      >
        {tenant.dossiers.find((dossier) => dossier.id === tenant.tenantId)
          ?.name ?? tenant.tenantId}
      </span>
      {tenant.authMode === "browser" ? (
        <button
          type="button"
          onClick={() => void logout()}
          disabled={loggingOut}
          className={cn(
            "rounded-lg px-3 py-2 text-sm font-semibold text-[#f8f5ef] hover:bg-[#31554a] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#a77823] disabled:opacity-50",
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
function Protected({
  children,
  allowRemovedActive = false,
}: {
  children: ReactNode
  allowRemovedActive?: boolean
}) {
  const tenant = useTenant()
  if (tenant.tenantId !== null) return <>{children}</>
  if (allowRemovedActive && tenant.activeDossierRemoved)
    return <>{children}</>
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

function AppHeader() {
  const tenant = useTenant()
  const authenticated =
    tenant.tenantId !== null || tenant.activeDossierRemoved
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
          {navItems.map((item) => (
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
        {authenticated ? <DossierSelector /> : null}
        {authenticated ? <CountryIndicator /> : null}
        <AccountControl />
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
  const location = useLocation()
  // Largeur/fond de page inchangés par écran (#185 ne touche que la
  // barre) : Factures et Importer gardent leur colonne historique.
  const wideLayout = !["/invoices", "/upload"].includes(location.pathname)
  return (
    <div
      className={cn(
        "min-h-screen text-foreground",
        wideLayout ? "bg-[#f4efec]" : "bg-background",
      )}
    >
      <AppHeader />
      <main
        className={cn(
          "mx-auto w-full px-4 py-6",
          wideLayout ? "max-w-[1280px] sm:px-6 sm:py-8" : "max-w-6xl",
        )}
      >
        <Routes>
          <Route path="/connexion" element={<ConnexionPage />} />
          <Route path="/connexion/demo" element={<DemoPage />} />
          <Route path="/" element={<Protected><DashboardPage /></Protected>} />
          <Route path="/ledger" element={<Protected><LedgerPage /></Protected>} />
          <Route path="/etats" element={<Protected><ReportsPage /></Protected>} />
          <Route path="/etats/tva" element={<Protected><VatDeclarationPage /></Protected>} />
          <Route path="/etats/compte-de-resultat" element={<Protected><IncomeStatementPage /></Protected>} />
          <Route path="/etats/bilan" element={<Protected><BalanceSheetPage /></Protected>} />
          <Route path="/etats/notes-annexes" element={<Protected><NotesAnnexesPage /></Protected>} />
          <Route path="/etats/flux-de-tresorerie" element={<Protected><CashFlowPage /></Protected>} />
          <Route path="/reconciliation" element={<Protected><ReconciliationPage /></Protected>} />
          <Route path="/caisse" element={<Protected><CashPage /></Protected>} />
          <Route path="/withholdings" element={<Protected><WithholdingsPage /></Protected>} />
          <Route path="/tiers" element={<Protected><ThirdPartiesPage /></Protected>} />
          <Route path="/cloture" element={<Protected><PeriodsPage /></Protected>} />
          <Route path="/exercice" element={<Protected><FiscalYearPage /></Protected>} />
          <Route path="/immobilisations" element={<Protected><AssetsPage /></Protected>} />
          <Route path="/invoices" element={<Protected><InvoicesPage /></Protected>} />
          <Route path="/upload" element={<Protected><UploadPage /></Protected>} />
          <Route path="/dossiers" element={<Protected allowRemovedActive><DossiersPage /></Protected>} />
          <Route path="/settings" element={<SettingsPage />} />
          <Route path="*" element={<Navigate to="/" replace />} />
        </Routes>
      </main>
    </div>
  )
}
