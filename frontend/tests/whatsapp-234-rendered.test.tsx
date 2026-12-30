// Carte « WhatsApp » #234 rendue : validation E.164, doublon 409
// affiché, ajout (dossier choisi, dossier par défaut, second
// numéro même dossier), changement de dossier par ligne, retrait
// avec confirmation, scope absent. Fetch mocké au contrat figé
// /settings/whatsapp-senders, numéros fictifs.
import { QueryClient, QueryClientProvider } from "@tanstack/react-query"
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react"
import { MemoryRouter } from "react-router-dom"
import { afterEach, expect, test, vi } from "vitest"
import { resetApiClient } from "../src/api/client.ts"
import { activateBrowserMode, clearToken } from "../src/api/config.ts"
import App from "../src/App.tsx"

type Sender = {
  id: string
  phone: string
  label: string
  tenant_id: string | null
  tenant_name: string | null
  created_at: string
  created_by: string
}

const DOSSIERS = [
  { id: "dossier-a", name: "Alpha Fictif", country_code: "TG", scopes: ["read", "settings"], is_owner: true },
  { id: "dossier-b", name: "Bêta Fictif", country_code: "CI", scopes: ["read", "settings"], is_owner: false },
]
const E164 = /^\+[1-9]\d{7,14}$/

function sender(partial: Partial<Sender> & { phone: string }): Sender {
  return {
    id: `sender-${partial.phone.replace(/\D/g, "")}`,
    label: "Expéditeur fictif",
    tenant_id: "dossier-a",
    tenant_name: "Alpha Fictif",
    created_at: "2026-12-30T10:00:00Z",
    created_by: "operatrice",
    ...partial,
  }
}

type Options = {
  scopes?: string[]
  senders?: Sender[]
  defaultTenantId?: string | null
  holdPost?: Promise<void>
}

function mockApi(options: Options = {}) {
  activateBrowserMode()
  resetApiClient()
  const seen: string[] = []
  const bodies: Array<{ method: string; path: string; body: Record<string, unknown> }> = []
  let senders = [...(options.senders ?? [])]
  let sequence = 0
  const dossierName = (tenantId: string | null) =>
    tenantId === null
      ? null
      : (DOSSIERS.find((dossier) => dossier.id === tenantId)?.name ?? null)
  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const request = input instanceof Request ? input : new Request(input, init)
      const url = new URL(request.url, "https://app.example.test")
      const path = url.pathname
      seen.push(`${request.method} ${path}`)
      if (path === "/auth/session-config")
        return Response.json({ google_enabled: true, demo_enabled: false })
      if (path === "/me")
        return Response.json({
          actor: "operatrice",
          tenant_id: "dossier-a",
          tenants: DOSSIERS.map((dossier) => dossier.id),
          dossiers: DOSSIERS,
          cabinet_operator: false,
          active_dossier_removed: false,
          scopes: options.scopes ?? ["read", "settings"],
          auth_method: "browser_session",
          csrf_token: "csrf-fictif",
          session_expires_at: Math.floor(Date.now() / 1000) + 3600,
          vat_liable: null,
          vat_liable_label: "non déclarée",
          tax_id: null,
        })
      if (path === "/tenants/dossier-a/settings")
        return Response.json({
          tenant_id: "dossier-a",
          country_code: "TG",
          country_pack_id: "tg-2026-v2-1",
          accounting_regime: "NORMAL",
          country_pack_effective_from: "2026-01-01",
          expert_confirmation_status: "CONFIRMED",
          hitl_amount_threshold_xof: "1000000",
          hitl_confidence_threshold_bp: 8500,
          reconciliation_date_window_days: 3,
        })
      if (path === "/settings/whatsapp-senders" && request.method === "GET")
        return Response.json({
          senders,
          default_tenant_id:
            options.defaultTenantId === undefined
              ? "dossier-a"
              : options.defaultTenantId,
        })
      if (path === "/settings/whatsapp-senders" && request.method === "POST") {
        const body = (await request.json()) as Record<string, unknown>
        bodies.push({ method: "POST", path, body })
        if (options.holdPost) await options.holdPost
        const phone = String(body.phone ?? "")
        const tenantId = (body.tenant_id ?? null) as string | null
        if (!E164.test(phone))
          return Response.json({ error: "format de numéro invalide" }, { status: 400 })
        if (tenantId !== null && dossierName(tenantId) === null)
          return Response.json({ error: "dossier introuvable" }, { status: 404 })
        if (senders.some((item) => item.phone === phone))
          return Response.json(
            { error: "Ce numéro est déjà enregistré." },
            { status: 409 },
          )
        sequence += 1
        const created = sender({
          id: `sender-cree-${sequence}`,
          phone,
          label: String(body.label ?? ""),
          tenant_id: tenantId,
          tenant_name: dossierName(tenantId),
        })
        senders = [...senders, created]
        return Response.json({ sender: created }, { status: 201 })
      }
      const item = /^\/settings\/whatsapp-senders\/([^/]+)$/.exec(path)
      if (item && request.method === "PATCH") {
        const body = (await request.json()) as Record<string, unknown>
        bodies.push({ method: "PATCH", path, body })
        const id = decodeURIComponent(item[1])
        const tenantId = (body.tenant_id ?? null) as string | null
        if (tenantId !== null && dossierName(tenantId) === null)
          return Response.json({ error: "dossier introuvable" }, { status: 404 })
        const existing = senders.find((entry) => entry.id === id)
        if (!existing)
          return Response.json({ error: "numéro introuvable" }, { status: 404 })
        const updated = {
          ...existing,
          tenant_id: tenantId,
          tenant_name: dossierName(tenantId),
        }
        senders = senders.map((entry) => (entry.id === id ? updated : entry))
        return Response.json({ sender: updated })
      }
      if (item && request.method === "DELETE") {
        const id = decodeURIComponent(item[1])
        bodies.push({ method: "DELETE", path, body: {} })
        if (!senders.some((entry) => entry.id === id))
          return Response.json({ error: "numéro introuvable" }, { status: 404 })
        senders = senders.filter((entry) => entry.id !== id)
        return Response.json({ status: "revoked", id })
      }
      return Response.json({ error: "not found" }, { status: 404 })
    }),
  )
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  })
  render(
    <QueryClientProvider client={client}>
      <MemoryRouter initialEntries={["/settings"]}>
        <App />
      </MemoryRouter>
    </QueryClientProvider>,
  )
  return { seen, bodies }
}

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
  resetApiClient()
  clearToken()
  localStorage.clear()
  sessionStorage.clear()
})

const addButton = () =>
  screen.getByRole("button", { name: /Ajouter le numéro|Ajout…/ }) as HTMLButtonElement

async function fillAndSubmit(phone: string, label: string, dossier?: string) {
  fireEvent.change(await screen.findByLabelText("Numéro WhatsApp"), {
    target: { value: phone },
  })
  fireEvent.change(screen.getByLabelText("Libellé"), { target: { value: label } })
  if (dossier !== undefined)
    fireEvent.change(screen.getByLabelText("Dossier (facultatif)"), {
      target: { value: dossier },
    })
  fireEvent.click(addButton())
}

test("état vide et avertissement pièce refusée", async () => {
  mockApi()
  expect(await screen.findByRole("heading", { name: "WhatsApp" })).toBeTruthy()
  expect(await screen.findByText(/Aucun numéro enregistré/)).toBeTruthy()
  expect(screen.getByText(/Numéro non enregistré = pièce refusée/)).toBeTruthy()
})

test("validation E.164 invalide : message français, aucun POST", async () => {
  const { seen } = mockApi()
  expect(await screen.findByRole("heading", { name: "WhatsApp" })).toBeTruthy()
  await fillAndSubmit("090123456", "Awa fictive")
  expect(await screen.findByText(/format international E\.164/)).toBeTruthy()
  await fillAndSubmit("+228 90 12 34 56", "Awa fictive")
  expect(await screen.findByText(/format international E\.164/)).toBeTruthy()
  expect(seen.filter((call) => call === "POST /settings/whatsapp-senders")).toHaveLength(0)
})

test("succès ajout sur dossier choisi, double submit bloqué", async () => {
  let release!: () => void
  const hold = new Promise<void>((resolve) => { release = resolve })
  const { seen, bodies } = mockApi({ holdPost: hold })
  expect(await screen.findByRole("heading", { name: "WhatsApp" })).toBeTruthy()
  await screen.findByText(/Aucun numéro enregistré/)
  await fillAndSubmit("+22890123456", "Awa fictive", "dossier-b")
  fireEvent.click(addButton())
  await waitFor(() => expect(bodies).toHaveLength(1))
  expect(bodies[0]?.body).toEqual({
    phone: "+22890123456",
    label: "Awa fictive",
    tenant_id: "dossier-b",
  })
  expect(addButton().disabled).toBe(true)
  release()
  expect(await screen.findByText(/Numéro \+22890123456 enregistré/)).toBeTruthy()
  expect(screen.getByText(/Dossier : Bêta Fictif/)).toBeTruthy()
  expect(seen.filter((call) => call === "POST /settings/whatsapp-senders")).toHaveLength(1)
  expect((screen.getByLabelText("Numéro WhatsApp") as HTMLInputElement).value).toBe("")
})

test("doublon 409 : erreur serveur affichée, liste inchangée", async () => {
  mockApi({
    senders: [sender({ phone: "+22890123456", label: "Awa fictive" })],
  })
  expect(await screen.findByLabelText("Dossier de +22890123456")).toBeTruthy()
  await fillAndSubmit("+22890123456", "Autre libellé", "dossier-b")
  expect(
    await screen.findByText(/Ce numéro est déjà enregistré\./),
  ).toBeTruthy()
  expect(screen.getAllByLabelText("Dossier de +22890123456")).toHaveLength(1)
})

test("second numéro même dossier accepté", async () => {
  const { bodies } = mockApi({
    senders: [sender({ phone: "+22890123456", label: "Awa fictive" })],
  })
  expect(await screen.findByLabelText("Dossier de +22890123456")).toBeTruthy()
  await fillAndSubmit("+22890765432", "Kossi fictif", "dossier-a")
  expect(await screen.findByText(/Numéro \+22890765432 enregistré/)).toBeTruthy()
  expect(bodies[0]?.body.tenant_id).toBe("dossier-a")
  expect(screen.getAllByText(/Dossier : Alpha Fictif/)).toHaveLength(2)
})

test("liste : numéro sans dossier rattaché au dossier par défaut", async () => {
  mockApi({
    senders: [
      sender({
        phone: "+22890123456",
        label: "Source connue fictive",
        tenant_id: null,
        tenant_name: null,
      }),
    ],
  })
  expect(await screen.findByLabelText("Dossier de +22890123456")).toBeTruthy()
  expect(screen.getByText(/Dossier : dossier par défaut \(Alpha Fictif\)/)).toBeTruthy()
  const select = screen.getByLabelText(
    "Dossier de +22890123456",
  ) as HTMLSelectElement
  expect(select.value).toBe("")
  expect(select.options[0]?.textContent).toContain("Dossier par défaut")
})

test("changement de dossier par ligne : PATCH puis liste alignée", async () => {
  const { bodies } = mockApi({
    senders: [sender({ phone: "+22890123456", label: "Awa fictive" })],
  })
  const select = (await screen.findByLabelText(
    "Dossier de +22890123456",
  )) as HTMLSelectElement
  fireEvent.change(select, { target: { value: "dossier-b" } })
  expect(
    await screen.findByText(/rattaché au dossier Bêta Fictif/),
  ).toBeTruthy()
  expect(bodies).toEqual([
    {
      method: "PATCH",
      path: "/settings/whatsapp-senders/sender-22890123456",
      body: { tenant_id: "dossier-b" },
    },
  ])
  expect(
    (screen.getByLabelText("Dossier de +22890123456") as HTMLSelectElement).value,
  ).toBe("dossier-b")
})

test("retrait : annulation sans DELETE, confirmation retire une fois", async () => {
  const { seen } = mockApi({
    senders: [sender({ phone: "+22890123456", label: "Awa fictive" })],
  })
  expect(await screen.findByLabelText("Dossier de +22890123456")).toBeTruthy()
  fireEvent.click(
    screen.getByRole("button", { name: "Retirer le numéro +22890123456" }),
  )
  expect(screen.getByText(/Retirer ce numéro \?/)).toBeTruthy()
  fireEvent.click(screen.getByRole("button", { name: "Annuler" }))
  expect(seen.filter((call) => call.startsWith("DELETE"))).toHaveLength(0)

  fireEvent.click(
    screen.getByRole("button", { name: "Retirer le numéro +22890123456" }),
  )
  const confirm = screen.getByRole("button", {
    name: "Confirmer le retrait du numéro +22890123456",
  })
  fireEvent.click(confirm)
  fireEvent.click(confirm)
  expect(await screen.findByText(/Aucun numéro enregistré/)).toBeTruthy()
  expect(seen.filter((call) => call.startsWith("DELETE"))).toHaveLength(1)
  expect(screen.queryByLabelText("Dossier de +22890123456")).toBeNull()
})

test("scope settings/admin absent : message explicite, aucun formulaire ni GET", async () => {
  const { seen } = mockApi({ scopes: ["read", "hitl"] })
  expect(await screen.findByRole("heading", { name: "WhatsApp" })).toBeTruthy()
  expect(
    await screen.findByText(/ne comprend pas le droit/),
  ).toBeTruthy()
  expect(screen.queryByLabelText("Numéro WhatsApp")).toBeNull()
  expect(screen.queryByRole("button", { name: "Ajouter le numéro" })).toBeNull()
  expect(seen).not.toContain("GET /settings/whatsapp-senders")
})
