import path from "path"
import react from "@vitejs/plugin-react"
import { defineConfig } from "vitest/config"

// Tests d'interface rendue (#114) : jsdom + Testing Library, séparés
// des tests Node chargeurs/actions (tests/*.test.ts). Aucun impact sur
// le build produit (vite.config.ts inchangé).
export default defineConfig({
  plugins: [react()],
  resolve: {
    alias: {
      "@": path.resolve(import.meta.dirname, "./src"),
    },
  },
  test: {
    environment: "jsdom",
    include: ["tests/**/*.test.tsx"],
  },
})
