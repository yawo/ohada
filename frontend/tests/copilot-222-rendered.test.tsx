// @vitest-environment jsdom
// Carte d'action Copilot rendue (#222) : proposition HITL sous la
// réponse, éligibilité serveur, blocage d'exécution (scope read
// seul -> 403 affiché), approbation/correction/rejet via les
// endpoints HITL existants, invalidation des caches, jamais de
// succès supposé. API simulée au contrat #222, interface réelle.
import {
  cleanup,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { QueryClient, QueryClientProvider } from "@tanstack/react-query"
import { MemoryRouter } from "react-router-dom"
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"

import {
  CopilotActionCard,
  type CopilotActionProposal,
} from "@/components/copilot/CopilotActionCard.tsx"
import { extractCopilotAction } from "@/components/copilot/copilotAction.ts"
import { CopilotDrawer } from "@/components/copilot/CopilotDrawer.tsx"
import { resetApiClient } from "@/api/client.ts"
import { activateBrowserMode, setApiConfig } from "@/api/config.ts"

const TENANT = "tenant-a"
const TASK_ID = "task-222"

function proposal(
  overrides: Partial<CopilotActionProposal> = {},
): CopilotActionProposal {
  return {
    task_id: TASK_ID,
    action: "approve_hitl_task",
    rationale:
      "La pièce est équilibrée et le tiers est connu ; je propose d'approuver.",
    eligible: true,
    executable: true,
    ineligibility: null,
    execution_blocker: null,
    task: {
      status: "OPEN",
      entry_id: "entry-222",
      description: "Facture fournisseur F-222",
      entry_date: "2026-12-15",
      document_id: "doc-222",
    },
    third_party: { id: "tp-222", name: "Fournisseur Fictif SARL" },
    lines: [
      {
        line_no: 1,
        account_code: "604",
        debit: "100000",
        credit: "0",
        label: "Achats de services",
        third_party_id: null,
        line_role: "PRINCIPAL",
        tax_rule_id: null,
      },
      {
        line_no: 2,
        account_code: "4452",
        debit: "18000",
        credit: "0",
        label: "TVA déductible",
        third_party_id: null,
        line_role: "VAT_INPUT",
        tax_rule_id: "tg-vat-18",
      },
      {
        line_no: 3,
        account_code: "401",
        debit: "0",
        credit: "118000",
        label: "Fournisseur Fictif SARL",
        third_party_id: "tp-222",
        line_role: "THIRD_PARTY",
        tax_rule_id: null,
      },
    ],
    reasons: [
      {
        reason_code: "HUMAN_VALIDATION_REQUIRED",
        severity: "BLOCKING",
        policy_id: "HITL_ALWAYS",
      },
      {
        reason_code: "AMOUNT_ABOVE_THRESHOLD",
        severity: "WARNING",
        policy_id: "HITL_AMOUNT",
      },
    ],
    policy_ids: ["HITL_ALWAYS", "HITL_AMOUNT"],
    thresholds: {
      amount_threshold_xof: "1000000",
      confidence_threshold_bp: 8500,
    },
    ...overrides,
  }
}

type Call = { method: string; path: string; body: unknown }
let calls: Call[] = []

function mockHitlApi(
  handler: (path: string) => Response | Promise<Response>,
) {
  calls = []
  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const request =
        input instanceof Request ? input : new Request(input, init)
      const path = new URL(request.url).pathname
      const text = request.method === "POST" ? await request.clone().text() : ""
      calls.push({
        method: request.method,
        path,
        body: text ? JSON.parse(text) : null,
      })
      return handler(path)
    }),
  )
}

function json(body: unknown, status = 200) {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json" },
  })
}

function renderCard(
  value: CopilotActionProposal,
  queryClient = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  }),
) {
  const view = render(
    <QueryClientProvider client={queryClient}>
      <CopilotActionCard proposal={value} tenantId={TENANT} />
    </QueryClientProvider>,
  )
  return { ...view, queryClient }
}

beforeEach(() => {
  localStorage.clear()
  setApiConfig("ohada_test", "https://ledger.invalid")
  resetApiClient()
  calls = []
})

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
  resetApiClient()
})

describe("CopilotActionCard #222", () => {
  it("rend tâche, tiers, pièce, lignes XOF, motifs, politiques et seuils", () => {
    mockHitlApi(() => json({}))
    renderCard(proposal())
    const card = screen.getByRole("region", {
      name: "Action proposée par le Copilot",
    })
    within(card).getByText(/Action proposée : Approuver la tâche/)
    within(card).getByText(/Justification du modèle — suggestion/)
    within(card).getByText(/je propose d'approuver/)
    within(card).getByText(/task-222/)
    within(card).getByText("Fournisseur Fictif SARL", { selector: "dd" })
    within(card).getByText("Facture fournisseur F-222")
    within(card).getByText("2026-12-15")
    within(card).getByText("doc-222")
    within(card).getByText("604")
    within(card).getByText(/Débit 100 000 XOF/)
    within(card).getByText(/Débit 18 000 XOF/)
    within(card).getByText(/Crédit 118 000 XOF/)
    within(card).getByText(/Totaux : débit 118 000 XOF/)
    within(card).getByText(/HUMAN_VALIDATION_REQUIRED/)
    within(card).getByText(/AMOUNT_ABOVE_THRESHOLD/)
    within(card).getByText(/sévérité WARNING/)
    within(card).getByText(/Politiques : HITL_ALWAYS, HITL_AMOUNT/)
    within(card).getByText(/montant 1 000 000 XOF/)
    within(card).getByText(/confiance 85 %/)
    for (const name of ["Approuver", "Corriger", "Rejeter"]) {
      expect(
        (within(card).getByRole("button", { name }) as HTMLButtonElement)
          .disabled,
      ).toBe(false)
    }
    expect(calls).toHaveLength(0)
  })

  it("non éligible : boutons désactivés et raison affichée", async () => {
    const user = userEvent.setup()
    mockHitlApi(() => json({}))
    renderCard(
      proposal({
        eligible: false,
        executable: false,
        ineligibility: {
          code: "TASK_ALREADY_RESOLVED",
          message_fr: "Cette tâche a déjà été résolue.",
        },
      }),
    )
    screen.getByText(/Non éligible :/)
    screen.getByText(/Cette tâche a déjà été résolue/)
    screen.getByText("TASK_ALREADY_RESOLVED")
    for (const name of ["Approuver", "Corriger", "Rejeter"]) {
      const button = screen.getByRole("button", { name })
      expect((button as HTMLButtonElement).disabled).toBe(true)
      await user.click(button)
    }
    expect(calls).toHaveLength(0)
    expect(screen.queryByText(/Fait —/)).toBeNull()
  })

  it("execution_blocker : annoncé non exécutable, clic -> 403 affiché, pas de Fait", async () => {
    const user = userEvent.setup()
    mockHitlApi(() => json({ error: "forbidden_scope" }, 403))
    renderCard(
      proposal({
        executable: false,
        execution_blocker: {
          code: "HITL_SCOPE_REQUIRED",
          message_fr:
            "Votre accès est en lecture seule : le droit hitl est requis pour décider.",
        },
      }),
    )
    screen.getByText(/Non exécutable :/)
    screen.getByText(/lecture seule/)
    const approve = screen.getByRole("button", { name: "Approuver" })
    expect((approve as HTMLButtonElement).disabled).toBe(false)
    await user.click(approve)
    await screen.findByText(/Erreur 403 : Scope insuffisant/)
    expect(calls).toEqual([
      {
        method: "POST",
        path: `/hitl/${TASK_ID}/approve`,
        body: { note: null },
      },
    ])
    expect(screen.queryByText(/Fait —/)).toBeNull()
    expect(
      (screen.getByRole("button", { name: "Approuver" }) as HTMLButtonElement)
        .disabled,
    ).toBe(false)
  })

  it("approbation : note transmise, carte Fait, invalidation HITL/ledger/états/TVA", async () => {
    const user = userEvent.setup()
    mockHitlApi(() =>
      json({ task_id: TASK_ID, status: "RESOLVED", entry_status: "POSTED" }),
    )
    const queryClient = new QueryClient({
      defaultOptions: { queries: { retry: false } },
    })
    const seeded: unknown[][] = [
      ["hitl", "tasks", "ALL", 0],
      ["hitl", "tasks", TASK_ID],
      ["hitl", "count"],
      ["ledger", TENANT, { period: "2026-12" }],
      ["reports", "trial-balance", TENANT, "2026-12-01", "2026-12-31"],
      ["reports", "vat", TENANT, "2026-12-01", "2026-12-31"],
      ["reports", "balance-sheet", TENANT, "v1", "as_of", "", "2026-12-31"],
      ["vat-declaration", TENANT, "2026-12"],
      ["vat-register", TENANT, "2026-12"],
      ["lettrage", TENANT, "v1", "tp-222", "open-items"],
      ["tenant", TENANT, "dashboard", "posted-entries"],
    ]
    for (const key of seeded) queryClient.setQueryData(key, { ok: true })
    const untouched = ["reports", "trial-balance", "autre-tenant", "2026-12-01"]
    queryClient.setQueryData(untouched, { ok: true })

    renderCard(proposal(), queryClient)
    await user.type(screen.getByLabelText(/Note/), "Vu, conforme.")
    await user.click(screen.getByRole("button", { name: "Approuver" }))
    await screen.findByText(/Fait — Tâche approuvée/)
    expect(calls).toEqual([
      {
        method: "POST",
        path: `/hitl/${TASK_ID}/approve`,
        body: { note: "Vu, conforme." },
      },
    ])
    for (const key of seeded) {
      expect(
        queryClient.getQueryState(key)?.isInvalidated,
        `clé invalidée ${JSON.stringify(key)}`,
      ).toBe(true)
    }
    expect(queryClient.getQueryState(untouched)?.isInvalidated).toBe(false)
    // Carte faite : plus aucun bouton d'action.
    expect(screen.queryByRole("button", { name: "Approuver" })).toBeNull()
    expect(screen.queryByRole("button", { name: "Rejeter" })).toBeNull()
  })

  it("pending : double clic, un seul POST", async () => {
    const user = userEvent.setup()
    let resolveApprove: (response: Response) => void = () => {}
    mockHitlApi(
      () =>
        new Promise<Response>((resolve) => {
          resolveApprove = resolve
        }),
    )
    renderCard(proposal())
    const approve = screen.getByRole("button", { name: "Approuver" })
    await user.click(approve)
    await screen.findByText("Décision en cours d'envoi…")
    expect((approve as HTMLButtonElement).disabled).toBe(true)
    await user.click(approve)
    await user.click(screen.getByRole("button", { name: "Rejeter" }))
    expect(calls.filter((call) => call.method === "POST")).toHaveLength(1)
    resolveApprove(json({ task_id: TASK_ID, status: "RESOLVED" }))
    await screen.findByText(/Fait — Tâche approuvée/)
  })

  it("409 : message serveur tel quel, pas de Fait, boutons réactivés", async () => {
    const user = userEvent.setup()
    mockHitlApi(() =>
      json(
        { error: "Tâche déjà résolue par un autre utilisateur." },
        409,
      ),
    )
    renderCard(proposal({ action: "reject_hitl_task" }))
    await user.click(screen.getByRole("button", { name: "Rejeter" }))
    await screen.findByText(
      "Erreur 409 : Tâche déjà résolue par un autre utilisateur.",
    )
    expect(screen.queryByText(/Fait —/)).toBeNull()
    expect(
      (screen.getByRole("button", { name: "Rejeter" }) as HTMLButtonElement)
        .disabled,
    ).toBe(false)
  })

  it("rejet BLOCKED : note requise avant tout appel, puis Fait avec note", async () => {
    const user = userEvent.setup()
    mockHitlApi(() => json({ task_id: TASK_ID, status: "REJECTED" }))
    renderCard(
      proposal({
        action: "reject_hitl_task",
        task: {
          status: "BLOCKED",
          entry_id: null,
          description: "Facture bloquée F-222",
          entry_date: null,
          document_id: "doc-222",
        },
        lines: [],
      }),
    )
    await user.click(screen.getByRole("button", { name: "Rejeter" }))
    await screen.findByText(/Note requise pour rejeter une tâche bloquée/)
    expect(calls).toHaveLength(0)
    await user.type(
      screen.getByLabelText(/Note \(requise/),
      "Pièce illisible, à redéposer.",
    )
    await user.click(screen.getByRole("button", { name: "Rejeter" }))
    await screen.findByText(/Fait — Tâche rejetée/)
    expect(calls).toEqual([
      {
        method: "POST",
        path: `/hitl/${TASK_ID}/reject`,
        body: { note: "Pièce illisible, à redéposer." },
      },
    ])
  })

  it("correction : formulaire prérempli des lignes, note carte, Fait corrigée", async () => {
    const user = userEvent.setup()
    mockHitlApi(() =>
      json({ task_id: TASK_ID, status: "RESOLVED", entry_status: "POSTED" }),
    )
    renderCard(proposal({ action: "correct_hitl_task" }))
    await user.type(screen.getByLabelText(/Note/), "Compte corrigé.")
    await user.click(screen.getByRole("button", { name: "Corriger" }))
    await screen.findByText("Corriger les lignes")
    expect(
      screen.getAllByLabelText("Compte").map((input) => (input as HTMLInputElement).value),
    ).toEqual(["604", "4452", "401"])
    expect(
      screen
        .getAllByLabelText("Débit (XOF)")
        .map((input) => (input as HTMLInputElement).value),
    ).toEqual(["100000", "18000", "0"])
    expect(
      screen
        .getAllByLabelText("Crédit (XOF)")
        .map((input) => (input as HTMLInputElement).value),
    ).toEqual(["0", "0", "118000"])
    screen.getByText(/retenue à la source n'est pas modifiable/)
    await user.click(
      screen.getByRole("button", { name: "Corriger et comptabiliser" }),
    )
    await screen.findByText(/Fait — Tâche corrigée/)
    expect(calls).toHaveLength(1)
    expect(calls[0]?.path).toBe(`/hitl/${TASK_ID}/correct`)
    const body = calls[0]?.body as {
      note: string
      lines: Array<Record<string, unknown>>
      withholding?: unknown
    }
    expect(body.note).toBe("Compte corrigé.")
    expect(body.withholding).toBeUndefined()
    expect(body.lines).toHaveLength(3)
    expect(body.lines[0]).toMatchObject({
      account_code: "604",
      debit: "100000",
      credit: "0",
      line_role: "PRINCIPAL",
    })
    expect(body.lines[2]).toMatchObject({
      account_code: "401",
      debit: "0",
      credit: "118000",
      third_party_id: "tp-222",
    })
  })

  it("extractCopilotAction : backend #221 sans champs -> null, refus lu", () => {
    expect(extractCopilotAction({ answer_markdown: "x" })).toEqual({
      proposal: null,
      refusal: null,
    })
    expect(
      extractCopilotAction({
        action_proposal: null,
        action_refusal: { code: "X", message_fr: "Refusé." },
      }),
    ).toEqual({
      proposal: null,
      refusal: { code: "X", message_fr: "Refusé." },
    })
    expect(
      extractCopilotAction({ action_proposal: { task_id: 42 } }).proposal,
    ).toBeNull()
  })
})

describe("CopilotDrawer #222", () => {
  it("carte et action_refusal sous la réponse", async () => {
    const user = userEvent.setup()
    activateBrowserMode()
    resetApiClient()
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: RequestInfo | URL) => {
        const url = input instanceof Request ? input.url : String(input)
        if (url.endsWith("/me")) {
          return json({
            tenant_id: TENANT,
            actor: "reviewer",
            scopes: ["read", "hitl"],
            auth_method: "browser_session",
            csrf_token: "csrf-test",
            session_expires_at: Math.floor(Date.now() / 1000) + 3600,
            dossiers: [
              {
                id: TENANT,
                name: "Dossier fictif",
                country_code: "TG",
                scopes: ["read", "hitl"],
                is_owner: true,
              },
            ],
            cabinet_operator: false,
            active_dossier_removed: false,
            copilot_enabled: true,
          })
        }
        if (url.includes("/copilot/query")) {
          return json({
            query_id: "q-222",
            answer: {
              answer_markdown: "Une tâche attend votre décision.",
              figures: [],
              citations: [],
              unverified_citations: false,
              unverified_figures: false,
              action_proposal: proposal(),
              action_refusal: {
                code: "SECOND_ACTION_REFUSED",
                message_fr: "Une seule action par réponse.",
              },
            },
            refusal: null,
            sources: [],
            reads_refused: [],
            model: "gemini-fictif",
            elapsed_ms: 12,
            quota: { used_today: 1, limit_today: 100 },
          })
        }
        return json({ error: "not_found" }, 404)
      }),
    )
    const queryClient = new QueryClient({
      defaultOptions: { queries: { retry: false } },
    })
    render(
      <QueryClientProvider client={queryClient}>
        <MemoryRouter initialEntries={["/invoices"]}>
          <CopilotDrawer />
        </MemoryRouter>
      </QueryClientProvider>,
    )
    const button = await screen.findByRole("button", { name: /Copilot/ })
    await waitFor(() =>
      expect((button as HTMLButtonElement).disabled).toBe(false),
    )
    await user.click(button)
    const field = await screen.findByLabelText("Question au Copilot")
    await user.type(field, "Approuve la facture F-222")
    await user.click(screen.getByRole("button", { name: "Demander" }))
    await screen.findByText("Une tâche attend votre décision.")
    await screen.findByRole("region", {
      name: "Action proposée par le Copilot",
    })
    screen.getByText(/Action refusée :/)
    screen.getByText(/Une seule action par réponse/)
    screen.getByRole("button", { name: "Approuver" })
  })
})
