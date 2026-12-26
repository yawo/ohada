import path from "path"
import react from "@vitejs/plugin-react"
import tailwindcss from "@tailwindcss/vite"
import { defineConfig } from "vite"

// https://vite.dev/config/
export default defineConfig({
  plugins: [react(), tailwindcss()],
  // Dev : la session Google est même-origine (#163) ; les préfixes
  // API sont proxifiés vers l'api-server local, cookie compris.
  server: {
    proxy: Object.fromEntries(
      ["/auth", "/me", "/documents", "/hitl", "/entries", "/tenants", "/health", "/openapi.json"].map(
        (prefix) => [prefix, "http://127.0.0.1:3000"],
      ),
    ),
  },
  resolve: {
    alias: {
      "@": path.resolve(import.meta.dirname, "./src"),
    },
  },
})
