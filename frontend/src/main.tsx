/* oxlint-disable react/only-export-components -- Point d’entrée, non importé. */
import { StrictMode, useState, useSyncExternalStore } from "react"
import { createRoot } from "react-dom/client"
import { BrowserRouter } from "react-router-dom"
import { QueryClient, QueryClientProvider } from "@tanstack/react-query"
import "./index.css"
import App from "./App.tsx"

import { getSessionVersion, subscribeToSession } from "./api/config.ts"

function SessionRoot() {
  const version = useSyncExternalStore(subscribeToSession, getSessionVersion)
  return <SessionApp key={version} />
}

function SessionApp() {
  const [queryClient] = useState(() => new QueryClient())
  // A fresh provider keeps every feature cache and local UI state session-scoped.
  return (
    <QueryClientProvider client={queryClient}>
      <BrowserRouter>
        <App />
      </BrowserRouter>
    </QueryClientProvider>
  )
}

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <SessionRoot />
  </StrictMode>,
)
