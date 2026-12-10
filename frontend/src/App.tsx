import { NavLink, Route, Routes } from "react-router-dom"
import LedgerPage from "@/features/ledger/LedgerPage"
import ReconciliationPage from "@/features/reconciliation/ReconciliationPage"
import InvoicesPage from "@/features/invoices/InvoicesPage"
import SettingsPage from "@/features/settings/SettingsPage"
import UploadPage from "@/features/upload/UploadPage"
import { CopilotDrawer } from "@/components/copilot/CopilotDrawer"
import { cn } from "@/lib/utils"

// Routes declarees dans le scaffold (issue #61). Les issues d'ecrans de la
// vague 2 (#63, #64, #65) remplissent leur dossier features/ sans toucher
// a ce fichier.
const navItems = [
  { to: "/", label: "Accueil", end: true },
  { to: "/ledger", label: "Ledger", end: false },
  { to: "/reconciliation", label: "Rapprochement", end: false },
  { to: "/invoices", label: "Factures / HITL", end: false },
  { to: "/upload", label: "Upload", end: false },
  { to: "/settings", label: "Réglages", end: false },
]

function HomePage() {
  return (
    <section className="space-y-2">
      <h1 className="text-2xl font-semibold">Ohada</h1>
      <p className="text-muted-foreground">
        Espace comptable, revue OCR et copilote IA (SYSCOHADA, XOF entier).
        Les écrans métier sont en préparation.
      </p>
    </section>
  )
}

export default function App() {
  return (
    <div className="min-h-screen bg-background text-foreground">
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
          <CopilotDrawer />
        </div>
      </header>
      <main className="mx-auto max-w-6xl px-4 py-6">
        <Routes>
          <Route path="/" element={<HomePage />} />
          <Route path="/ledger" element={<LedgerPage />} />
          <Route path="/reconciliation" element={<ReconciliationPage />} />
          <Route path="/invoices" element={<InvoicesPage />} />
          <Route path="/upload" element={<UploadPage />} />
          <Route path="/settings" element={<SettingsPage />} />
        </Routes>
      </main>
    </div>
  )
}
