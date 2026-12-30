import { defineConfig } from "@playwright/test"

// Test navigateur réel du pilote Togo (#114) : Chromium réel,
// interface réelle (Vite dev), vrai routeur api-server local
// (migrations réelles, SQLite temporaire), OCR/IA simulés aux
// frontières providers. Séparé de `npm test` et des workflows CI
// (inchangés) : rejeu manuel, voir fixtures/pilot-togo/README.md.
export default defineConfig({
  testDir: "./tests",
  testMatch: ["pilot-togo-browser.spec.ts", "hitl-review-320.spec.ts", "hitl-queue-153.spec.ts", "dashboard-155.spec.ts", "ledger-157.spec.ts", "reconciliation-159.spec.ts", "settings-161.spec.ts", "auth-163.spec.ts", "demo-164.spec.ts", "demo-links-167.spec.ts", "upload-170.spec.ts", "wave-174.spec.ts", "whatsapp-176.spec.ts", "navigation-185.spec.ts", "reports-193.spec.ts", "retenues-192.spec.ts", "fiscal-197.spec.ts", "periods-196.spec.ts", "vat-declaration-201.spec.ts", "lettrage-202.spec.ts", "fiscal-year-203.spec.ts", "dossiers-204.spec.ts", "assets-209.spec.ts", "cash-210.spec.ts", "income-statement-213.spec.ts", "balance-sheet-214.spec.ts", "notes-cash-flow-217.spec.ts", "liasse-218.spec.ts", "copilot-221.spec.ts", "copilot-222.spec.ts", "copilot-224.spec.ts", "copilot-226.spec.ts", "copilot-228.spec.ts", "copilot-231.spec.ts", "whatsapp-234.spec.ts"],
  timeout: 180_000,
  workers: 1,
  reporter: "list",
  use: {
    baseURL: "http://127.0.0.1:5173",
    trace: "retain-on-failure",
  },
})
