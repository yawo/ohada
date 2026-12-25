// File de revue rendue (#153) : groupes/filtres/compteurs, valeurs
// absentes, motif et note experte, seuil de confiance, aller-retour
// file -> détail -> file au clavier. Fixtures conformes à la
// réponse OpenAPI GET /hitl (résumé + counts), données fictives.
import { QueryClient, QueryClientProvider } from "@tanstack/react-query"
import { cleanup, render, screen, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { MemoryRouter } from "react-router-dom"
import { afterEach, expect, test, vi } from "vitest"
import { resetApiClient } from "../src/api/client.ts"
import { setApiConfig } from "../src/api/config.ts"
import InvoicesPage from "../src/features/invoices/InvoicesPage.tsx"

const NOTE =
  "taux réduit AIRSI visible : pas de retenue côté acheteur (validation expert 24/12), la retenue AIRSI ventes est du côté du vendeur formel"

const AIRSI = {
  id: "task-airsi-153",
  entry_id: "entry-airsi-153",
  created_at: "2026-12-24T10:00:00Z",
  entry_date: "2026-12-26",
  description: "Facture fournisseur Atelier Factice Azur CI TEST-261224-CI-AIRSI-2-V2",
  confidence_bp: 9700,
  status: "OPEN",
  supplier_name: "Atelier Factice Azur CI",
  invoice_reference: "TEST-261224-CI-AIRSI-2-V2",
  invoice_date: "2026-12-24",
  total_ttc_xof: "141600",
  country_code: "CI",
  primary_reason: {
    code: "HUMAN_VALIDATION_REQUIRED",
    label: "Validation humaine requise",
    message: null,
  },
  expert_note: NOTE,
}
const ABSENT = {
  id: "task-absent-153",
  entry_id: "entry-absent-153",
  created_at: "2026-12-20T10:00:00Z",
  entry_date: "2026-12-20",
  description: "Facture ancienne fictive",
  confidence_bp: 6100,
  status: "OPEN",
  supplier_name: null,
  invoice_reference: null,
  invoice_date: null,
  total_ttc_xof: null,
  country_code: "CI",
  primary_reason: {
    code: "LOW_CONFIDENCE",
    label: "Confiance insuffisante",
    message: "confidence score unavailable",
  },
  expert_note: null,
}
const BLOCKED = {
  id: "blocked-qual-153",
  entry_id: null,
  created_at: "2026-12-19T10:00:00Z",
  entry_date: "2026-12-24",
  description: "Facture fournisseur Atelier Factice Azur CI DEMO-CI-261224-QUAL",
  confidence_bp: null,
  status: "BLOCKED",
  supplier_name: "Atelier Factice Azur CI",
  invoice_reference: "DEMO-CI-261224-QUAL",
  invoice_date: "2026-12-24",
  total_ttc_xof: null,
  country_code: "CI",
  primary_reason: {
    code: "QUALITY_FLAGS_PRESENT",
    label: "Consignes détectées dans la pièce",
    message:
      "Qualité d'extraction insuffisante (TEXT_INSTRUCTIONS_IN_DOCUMENT) : montants non validables.",
  },
  expert_note: null,
}
const COUNTS = { total: 3, open: 2, blocked: 1 }

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
  resetApiClient()
})

test("file rendue : groupes, compteurs, absents, note, seuil, aller-retour", async () => {
  setApiConfig("ohada_test", "https://ledger.invalid")
  resetApiClient()
  const seen: string[] = []
  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const request = input instanceof Request ? input : new Request(input, init)
      const url = new URL(request.url)
      seen.push(`${request.method} ${url.pathname}${url.search}`)
      if (url.pathname === "/me") {
        return Response.json({
          tenant_id: "tenant-153",
          actor: "reviewer",
          scopes: ["read", "hitl"],
        })
      }
      if (url.pathname === "/tenants/tenant-153/settings") {
        return Response.json({ hitl_confidence_threshold_bp: 8500 })
      }
      if (url.pathname === "/hitl") {
        const status = url.searchParams.get("status")
        const tasks =
          status === "OPEN"
            ? [ABSENT, AIRSI]
            : status === "BLOCKED"
              ? [BLOCKED]
              : [ABSENT, AIRSI, BLOCKED]
        return Response.json({ tasks, counts: COUNTS })
      }
      if (url.pathname === `/hitl/${AIRSI.id}`) {
        return Response.json({
          task: {
            id: AIRSI.id,
            entry_id: AIRSI.entry_id,
            document_id: null,
            status: "OPEN",
            created_at: AIRSI.created_at,
            resolved_by: null,
            resolved_at: null,
            resolution_note: null,
          },
          entry: {
            status: "PENDING_HITL",
            entry_date: AIRSI.entry_date,
            description: AIRSI.description,
            confidence_bp: 9700,
            tax_context: null,
          },
          extraction: null,
          extraction_state: { kind: "NONE", approvable: true, error: null },
          imputation: [],
          imputation_suggestion: null,
          entry_proposal: null,
          reasons: [
            {
              reason_code: "HUMAN_VALIDATION_REQUIRED",
              severity: "BLOCKING",
              policy_id: "AI_PROPOSAL_HUMAN_VALIDATION",
              detail: {},
            },
          ],
          lines: [
            { line_no: 1, account_code: "604", debit: "141600", credit: "0", line_role: "PRINCIPAL", third_party_id: null, label: "Achats fictifs", tax_rule_id: null },
            { line_no: 2, account_code: "401", debit: "0", credit: "141600", line_role: "THIRD_PARTY", third_party_id: null, label: "Atelier Factice Azur CI", tax_rule_id: null },
          ],
        })
      }
      return new Response(JSON.stringify({ error: "not found" }), { status: 404 })
    }),
  )
  const user = userEvent.setup()
  render(
    <QueryClientProvider client={new QueryClient()}>
      <MemoryRouter>
        <InvoicesPage />
      </MemoryRouter>
    </QueryClientProvider>,
  )

  // Onglets + compteurs sur toute la file, groupes séparés.
  expect(await screen.findByRole("button", { name: /Tous\s*3/ })).toBeTruthy()
  expect(screen.getByRole("button", { name: /À valider\s*2/ })).toBeTruthy()
  expect(screen.getByRole("button", { name: /Bloqués\s*1/ })).toBeTruthy()
  expect(screen.getByText("Dossiers à valider")).toBeTruthy()
  expect(screen.getByText("Dossiers bloqués")).toBeTruthy()
  expect(screen.getByText("Aucune validation depuis la file")).toBeTruthy()
  expect(screen.queryByRole("button", { name: /Approuver/ })).toBeNull()

  // AIRSI : TTC insécable, note verte unique, motif générique non doublé.
  expect(screen.getByText((_, el) => el?.textContent === "141\u00a0600")).toBeTruthy()
  expect(screen.getByText(`Note experte · ${NOTE}`)).toBeTruthy()
  expect(screen.queryByText("Validation humaine requise")).toBeNull()
  expect(screen.getByText("TEST-261224-CI-AIRSI-2-V2")).toBeTruthy()
  expect(screen.getAllByText(/24 déc\. 2026/).length).toBeGreaterThan(0)

  // Absents : jamais 0, libellés explicites ; score sous seuil signalé.
  expect(screen.getAllByText("Non disponible").length).toBeGreaterThanOrEqual(3)
  expect(screen.getByText("Confiance insuffisante")).toBeTruthy()
  const lowScore = screen.getByText(/61\s*%/)
  expect(lowScore.className).toContain("queue-score-low")

  // Bloqué qualité : Non validé, motif rouge + flag conservé, Non notée.
  expect(screen.getByText("Non validé")).toBeTruthy()
  expect(screen.getByText("Consignes détectées dans la pièce")).toBeTruthy()
  expect(screen.getByText(/TEXT_INSTRUCTIONS_IN_DOCUMENT/)).toBeTruthy()
  expect(screen.getByText("Non notée")).toBeTruthy()

  // Filtre Bloqués : requête serveur, compteurs inchangés.
  await user.click(screen.getByRole("button", { name: /Bloqués\s*1/ }))
  expect(await screen.findByText("DEMO-CI-261224-QUAL")).toBeTruthy()
  expect(screen.queryByText("TEST-261224-CI-AIRSI-2-V2")).toBeNull()
  expect(screen.getByRole("button", { name: /Tous\s*3/ })).toBeTruthy()
  expect(seen.some((entry) => entry.includes("status=BLOCKED"))).toBe(true)

  // Retour Tous puis ouverture au clavier, retour à la file.
  await user.click(screen.getByRole("button", { name: /Tous\s*3/ }))
  const review = await screen.findByRole("button", {
    name: "Revoir TEST-261224-CI-AIRSI-2-V2",
  })
  review.focus()
  await user.keyboard("{Enter}")
  expect(await screen.findByText("Décision comptable")).toBeTruthy()
  await user.click(screen.getByRole("button", { name: "File de revue" }))
  expect(
    await screen.findByRole("button", { name: /Bloqués\s*1/ }),
  ).toBeTruthy()
  const table = screen.getByRole("table", { name: "File de revue des factures" })
  expect(within(table).getByText((_, el) => el?.textContent === "141\u00a0600")).toBeTruthy()
})
