// File de revue #153 rendue : groupes/compteurs/filtres, absences,
// raisons et notes, seuil tenant, aller-retour file -> détail -> file.
// Fixtures fidèles à une vraie réponse GET /hitl (tenant CI unique,
// code CI_AIRSI_REDUCED_2, libellé générique), données fictives.
import { QueryClient, QueryClientProvider } from "@tanstack/react-query"
import { cleanup, render, screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { MemoryRouter } from "react-router-dom"
import { afterEach, expect, test, vi } from "vitest"
import { resetApiClient } from "../src/api/client.ts"
import { setApiConfig } from "../src/api/config.ts"
import InvoicesPage from "../src/features/invoices/InvoicesPage.tsx"

const NBSP = "\u00a0"

const TASKS = [
  {
    id: "open-vieux", entry_id: "e1", created_at: "2026-12-18T10:00:00Z",
    entry_date: "2026-12-17", description: "Facture TEST-AIRSI",
    confidence_bp: 9999, status: "OPEN",
    summary: {
      supplier_name: "Atelier Factice Azur CI", invoice_reference: "TEST-AIRSI",
      invoice_date: "2026-12-17", total_ttc_xof: "145679011", country: "CI",
      primary_reason: {
        code: "HUMAN_VALIDATION_REQUIRED", label: "Validation humaine requise",
        message: "Proposition en attente de validation humaine : étape normale, pas un blocage.",
      },
      expert_note: {
        code: "CI_AIRSI_REDUCED_2", label: "Note experte non bloquante",
        message: "taux réduit AIRSI visible : pas de retenue côté acheteur (validation expert 24/12), la retenue AIRSI ventes est du côté du vendeur formel",
      },
    },
  },
  {
    id: "open-faible", entry_id: "e2", created_at: "2026-12-20T10:00:00Z",
    entry_date: "2026-12-19", description: "Facture TEST-CI-2",
    confidence_bp: 7200, status: "OPEN",
    summary: {
      supplier_name: "Négoce Factice Abidjan", invoice_reference: "TEST-CI-2",
      invoice_date: "2026-12-19", total_ttc_xof: "118000", country: "CI",
      primary_reason: {
        code: "LOW_CONFIDENCE", label: "Confiance insuffisante",
        message: "Confiance insuffisante.",
      },
      expert_note: null,
    },
  },
  {
    id: "open-absent", entry_id: "e3", created_at: "2026-12-21T10:00:00Z",
    entry_date: null, description: "Dossier sans résumé",
    confidence_bp: null, status: "OPEN",
    summary: {
      supplier_name: null, invoice_reference: null, invoice_date: null,
      total_ttc_xof: null, country: "CI", primary_reason: null,
      expert_note: null,
    },
  },
  {
    id: "bloque-qualite", entry_id: null, created_at: "2026-12-17T10:00:00Z",
    entry_date: null, description: "Facture TEST-QUALITE",
    confidence_bp: null, status: "BLOCKED",
    summary: {
      supplier_name: "Imprimerie Factice Abidjan",
      invoice_reference: "TEST-QUALITE", invoice_date: "2026-12-16",
      total_ttc_xof: null, country: "CI",
      primary_reason: {
        code: "QUALITY_FLAGS_PRESENT",
        label: "Consignes détectées dans la pièce",
        message: "Qualité d'extraction insuffisante (TEXT_INSTRUCTIONS_IN_DOCUMENT) : montants non validables.",
      },
      expert_note: null,
    },
  },
  {
    id: "bloque-compte", entry_id: null, created_at: "2026-12-22T10:00:00Z",
    entry_date: null, description: "Facture TEST-COMPTE",
    confidence_bp: 9100, status: "BLOCKED",
    summary: {
      supplier_name: "Quincaillerie Factice Abidjan",
      invoice_reference: "TEST-COMPTE", invoice_date: "2026-12-21",
      total_ttc_xof: null, country: "CI",
      primary_reason: {
        code: "ACCOUNT_SUGGESTION_MISSING", label: "Suggestion de compte manquante",
        message: "Suggestion de compte manquante.",
      },
      expert_note: null,
    },
  },
  {
    id: "bloque-airsi", entry_id: null, created_at: "2026-12-23T10:00:00Z",
    entry_date: null, description: "Facture TEST-AIRSI-REFUS",
    confidence_bp: 9800, status: "BLOCKED",
    summary: {
      supplier_name: "Transport Factice Abidjan",
      invoice_reference: "TEST-AIRSI-REFUS", invoice_date: "2026-12-22",
      total_ttc_xof: null, country: "CI",
      primary_reason: {
        code: "AIRSI_NOT_VALIDATED", label: "AIRSI non validé",
        message: "AIRSI non validé.",
      },
      expert_note: null,
    },
  },
]
const COUNTS = { open: 3, blocked: 3, total: 6 }

function detailFixture() {
  return {
    task: {
      id: "open-vieux", entry_id: "e1", document_id: "d1", status: "OPEN",
      created_at: "2026-12-18T10:00:00Z", resolved_by: null,
      resolved_at: null, resolution_note: null,
    },
    entry: {
      status: "PENDING_HITL", entry_date: "2026-12-17",
      description: "Facture TEST-AIRSI", confidence_bp: 9999, tax_context: null,
    },
    extraction: {
      extraction_schema_version: "2", document_type: "PURCHASE_INVOICE",
      document_subtype: "invoice",
      normalized: {
        record_schema_version: "2", source_schema_version: "2",
        pack_provenance: { pack_id: "ci-2026-v2-1", pack_version: "2.1.0", content_hash: "sha256:abc" },
        extraction: {
          schema_version: "2",
          parties: { supplier: { legal_name: "Atelier Factice Azur CI", tax_identifiers: [], confidence_bp: 9999 } },
          document: { number: "TEST-AIRSI", issue_date: "2026-12-17", confidence_bp: 9999 },
          lines: [{ line_ref: "L1", description: "Cartons", amount_ht: 123456789, vat_rate_printed_bp: 1800, airsi_rate_printed_bp: 200, vat_amount: 22222222, amount_ttc: 145679011, confidence_bp: 9999 }],
          totals: { total_ht: 123456789, total_vat: 22222222, total_ttc: 145679011 },
          certification: { kind: "NONE", qr_code_present: null, evidence: null },
          tax_evidence: { attestation: { status: "NOT_APPLICABLE", expiry_date: null } },
          mobile_money: { is_mobile_money: false },
          quality: { overall_confidence_bp: 9999, flags: [] },
        },
        validation: { status: "VALID", totals_check: "CONSISTENT", flags: [] },
      },
    },
    extraction_state: { kind: "V2", approvable: true, error: null },
    imputation: [], imputation_suggestion: null,
    entry_proposal: {
      status: "PROPOSED", total_ht_xof: "123456789", total_vat_xof: "22222222",
      total_ttc_xof: "145679011", total_airsi_xof: "0",
      hitl_warnings: ["taux réduit AIRSI visible : pas de retenue côté acheteur (validation expert 24/12), la retenue AIRSI ventes est du côté du vendeur formel"],
      refusals: [], lines: [],
    },
    reasons: [
      { reason_code: "HUMAN_VALIDATION_REQUIRED", severity: "BLOCKING", policy_id: "AI_PROPOSAL_HUMAN_VALIDATION", detail: {} },
    ],
    lines: [
      { line_no: 1, account_code: "608", debit: "123456789", credit: "0", line_role: "PRINCIPAL", third_party_id: null, label: "Cartons", tax_rule_id: null },
      { line_no: 2, account_code: "401", debit: "0", credit: "145679011", line_role: "THIRD_PARTY", third_party_id: null, label: "Atelier Factice Azur CI", tax_rule_id: null },
    ],
  }
}

type MockOptions = {
  tasks?: typeof TASKS
  counts?: typeof COUNTS
  failFirstQueue?: boolean
  holdQueue?: Promise<void>
}

function mockApi(options: MockOptions = {}) {
  setApiConfig("ohada_test", "https://ledger.invalid")
  resetApiClient()
  URL.createObjectURL = vi.fn(() => "blob:fictif")
  URL.revokeObjectURL = vi.fn()
  const seen: string[] = []
  let queueCalls = 0
  vi.stubGlobal("fetch", vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const request = input instanceof Request ? input : new Request(input, init)
    const url = new URL(request.url)
    const path = url.pathname
    if (path === "/me")
      return Response.json({ tenant_id: "t", actor: "admin", scopes: ["admin"] })
    if (path === "/tenants/t/settings")
      return Response.json({ hitl_confidence_threshold_bp: 8500 })
    if (path === "/hitl") {
      seen.push(`/hitl${url.search}`)
      queueCalls += 1
      if (options.holdQueue) await options.holdQueue
      if (options.failFirstQueue && queueCalls === 1)
        return Response.json({ error: "panne fictive" }, { status: 500 })
      const status = url.searchParams.get("status")
      const all = options.tasks ?? TASKS
      const filtered = status ? all.filter((task) => task.status === status) : all
      const limit = Number(url.searchParams.get("limit") ?? 50)
      const offset = Number(url.searchParams.get("offset") ?? 0)
      return Response.json({
        tasks: filtered.slice(offset, offset + limit),
        counts: options.counts ?? COUNTS,
      })
    }
    if (path === "/hitl/open-vieux") return Response.json(detailFixture())
    if (path === "/documents/d1")
      return Response.json({ document: { id: "d1", mime_type: "application/pdf" } })
    if (path.endsWith("/documents/d1/file"))
      return new Response(new Blob(["%PDF"], { type: "application/pdf" }), { status: 200 })
    return Response.json({ error: "not found" }, { status: 404 })
  }))
  render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <MemoryRouter initialEntries={["/invoices"]}>
        <InvoicesPage />
      </MemoryRouter>
    </QueryClientProvider>,
  )
  return { seen }
}

afterEach(() => { cleanup(); vi.unstubAllGlobals(); resetApiClient() })

function rowOf(text: string): HTMLElement {
  const element = screen.getByText(text)
  const row = element.closest("li")
  if (!row) throw new Error(`ligne introuvable pour ${text}`)
  return row
}

test("Tous : groupes séparés anciens d'abord, compteurs, identité/TTC/motifs", async () => {
  mockApi()
  expect(await screen.findByText("Atelier Factice Azur CI")).toBeTruthy()
  // Onglets + compteurs globaux.
  expect(screen.getByRole("tab", { name: /Tous 6/ })).toBeTruthy()
  expect(screen.getByRole("tab", { name: /À valider 3/ })).toBeTruthy()
  expect(screen.getByRole("tab", { name: /Bloqués 3/ })).toBeTruthy()
  // Groupes séparés, ordre backend préservé dans chaque groupe.
  const body = document.body.textContent ?? ""
  const order = [
    "Atelier Factice Azur CI", "Négoce Factice Abidjan",
    "Fournisseur non disponible", "Imprimerie Factice Abidjan",
    "Quincaillerie Factice Abidjan", "Transport Factice Abidjan",
  ].map((name) => body.indexOf(name))
  expect(order).toEqual([...order].sort((a, b) => a - b))
  expect(screen.getByRole("heading", { name: /À valider/ })).toBeTruthy()
  expect(screen.getByRole("heading", { name: /Bloqués/ })).toBeTruthy()
  // TTC NBSP (textContent exact : le normaliseur TL écrase les NBSP),
  // jamais 0 manquant.
  const amounts = [...document.querySelectorAll(".review-amount")].map(
    (element) => element.textContent,
  )
  expect(amounts).toContain(`145${NBSP}679${NBSP}011${NBSP}XOF`)
  expect(amounts).toContain(`118${NBSP}000${NBSP}XOF`)
  expect(screen.getAllByText("Non validé")).toHaveLength(3)
  expect(amounts).not.toContain(`0${NBSP}XOF`)
  // Absences explicites.
  const absent = rowOf("Fournisseur non disponible")
  expect(within(absent).getByText("Réf. non disponible")).toBeTruthy()
  expect(within(absent).getByText("Date non disponible")).toBeTruthy()
  expect(within(absent).getAllByText("Non disponible").length).toBeGreaterThanOrEqual(1)
  expect(within(absent).getByText(/Non notée/)).toBeTruthy()
  expect(within(absent).getByText("Motif non disponible")).toBeTruthy()
  // Motif sous l'état, note AIRSI verte, qualité rouge.
  const airsiRow = rowOf("Atelier Factice Azur CI")
  const airsiText = airsiRow.textContent ?? ""
  expect(airsiText.indexOf("À valider")).toBeLessThan(
    airsiText.indexOf("Validation humaine requise"),
  )
  // Note experte : libellé serveur générique, une seule fois, sans
  // doublon de préfixe ni taux inventé, en vert.
  const note = within(airsiRow).getByText("Note experte non bloquante")
  expect(within(airsiRow).getAllByText("Note experte non bloquante")).toHaveLength(1)
  expect(airsiText).not.toContain("AIRSI 2 %")
  expect(note.closest("div")?.className).toContain("review-green-bg")
  // Refus AIRSI : rouge, jamais vert.
  const airsiRefusal = screen.getByText("AIRSI non validé")
  expect(airsiRefusal.className).toContain("review-red")
  expect(airsiRefusal.className).not.toContain("review-green")
  // Libellé court fidèle au flag (consignes ≠ OCR générique), rouge.
  const quality = screen.getByText("Consignes détectées dans la pièce")
  expect(quality.className).toContain("review-red")
  expect(screen.queryByText("Qualité d'extraction insuffisante")).toBeNull()
  expect(screen.getByText(/TEXT_INSTRUCTIONS_IN_DOCUMENT/)).toBeTruthy()
  // Seuil tenant : faible signalé, haut discret.
  const lowRow = rowOf("Négoce Factice Abidjan")
  expect(within(lowRow).getByText(/Sous le seuil de 85 %/)).toBeTruthy()
  expect(within(airsiRow).queryByText(/Sous le seuil/)).toBeNull()
  // Aucune décision depuis la file.
  expect(screen.getByText(/Aucune validation depuis la file/)).toBeTruthy()
  expect(screen.queryByRole("button", { name: /Approuver/ })).toBeNull()
  expect(screen.queryByRole("button", { name: /Corriger/ })).toBeNull()
  expect(screen.queryByRole("button", { name: /Rejeter/ })).toBeNull()
  expect(screen.getAllByRole("button", { name: /Revoir le dossier/ })).toHaveLength(6)
})

test("filtres : status en query, compteurs globaux, flèches clavier", async () => {
  const user = userEvent.setup()
  const { seen } = mockApi()
  await screen.findByText("Atelier Factice Azur CI")
  await user.click(screen.getByRole("tab", { name: /Bloqués 3/ }))
  expect(await screen.findByText("Imprimerie Factice Abidjan")).toBeTruthy()
  await waitFor(() => expect(screen.queryByText("Atelier Factice Azur CI")).toBeNull())
  expect(screen.getByRole("tab", { name: /Tous 6/ })).toBeTruthy()
  expect(seen).toContain("/hitl?status=BLOCKED&limit=50&offset=0")
  // Flèche droite depuis Bloqués -> Tous (boucle), focus suit.
  await user.keyboard("{ArrowRight}")
  expect(await screen.findByText("Atelier Factice Azur CI")).toBeTruthy()
  expect(document.activeElement?.textContent).toContain("Tous")
  await user.keyboard("{ArrowRight}")
  await waitFor(() => expect(screen.queryByText("Imprimerie Factice Abidjan")).toBeNull())
  expect(seen).toContain("/hitl?status=OPEN&limit=50&offset=0")
  expect(screen.getByRole("tab", { name: /À valider 3/ }).getAttribute("aria-selected")).toBe("true")
})

test("aller-retour file -> détail -> file : onglet et focus restaurés", async () => {
  const user = userEvent.setup()
  mockApi()
  await screen.findByText("Atelier Factice Azur CI")
  await user.click(screen.getByRole("tab", { name: /À valider 3/ }))
  await waitFor(() => expect(screen.queryByText("Imprimerie Factice Abidjan")).toBeNull())
  const review = screen.getByRole("button", {
    name: "Revoir le dossier Atelier Factice Azur CI",
  })
  review.focus()
  await user.keyboard("{Enter}")
  expect(await screen.findByText("Décision comptable")).toBeTruthy()
  await user.click(screen.getByRole("button", { name: /File de revue/ }))
  expect(await screen.findByText("Atelier Factice Azur CI")).toBeTruthy()
  expect(screen.getByRole("tab", { name: /À valider 3/ }).getAttribute("aria-selected")).toBe("true")
  await waitFor(() =>
    expect(document.activeElement?.getAttribute("aria-label")).toBe(
      "Revoir le dossier Atelier Factice Azur CI",
    ),
  )
})

test("chargement puis vide : états explicites, compteurs à zéro", async () => {
  let release!: () => void
  const hold = new Promise<void>((resolve) => { release = resolve })
  mockApi({ tasks: [], counts: { open: 0, blocked: 0, total: 0 }, holdQueue: hold })
  expect(await screen.findByText("Chargement de la file…")).toBeTruthy()
  release()
  expect(await screen.findByText("Aucun dossier en attente")).toBeTruthy()
  expect(screen.getByRole("tab", { name: /Tous 0/ })).toBeTruthy()
  expect(screen.getByText(/Aucune validation depuis la file/)).toBeTruthy()
})

test("erreur : alerte et Réessayer recharge la file", async () => {
  const user = userEvent.setup()
  mockApi({ failFirstQueue: true })
  expect(await screen.findByText("File de revue indisponible")).toBeTruthy()
  expect(screen.getByRole("alert")).toBeTruthy()
  await user.click(screen.getByRole("button", { name: "Réessayer" }))
  expect(await screen.findByText("Atelier Factice Azur CI")).toBeTruthy()
})
