// #197 rendu : carte Identité fiscale (brouillon vs confirmé,
// PATCH partiel, 403) et écran Tiers (liste, recherche, filtre,
// création, doublon NIF 409, fiche). App entière, fetch mocké au
// contrat, données fictives.
import { QueryClient, QueryClientProvider } from "@tanstack/react-query"
import { cleanup, render, screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { MemoryRouter } from "react-router-dom"
import { afterEach, expect, test, vi } from "vitest"
import { resetApiClient } from "../src/api/client.ts"
import { clearToken, setApiConfig } from "../src/api/config.ts"
import App from "../src/App.tsx"

const TENANT = "demo-lome"

type Party = {
  id: string
  kind: string
  name: string
  tax_id: string | null
  is_resident: boolean | null
  withholding_subject: boolean | null
  attestation_ref: string | null
  attestation_expiry: string | null
}

function mockApi(options: { scopes?: string[]; patchStatus?: number } = {}) {
  setApiConfig("ohada_test", "https://fiscal.invalid")
  resetApiClient()
  const settings: Record<string, unknown> = {
    tenant_id: TENANT,
    country_code: "TG",
    country_pack_id: "tg-2026-v2-2",
    accounting_regime: "NORMAL",
    country_pack_effective_from: "2026-01-01",
    expert_confirmation_status: "CONFIRMED",
    hitl_amount_threshold_xof: "1000000",
    hitl_confidence_threshold_bp: 8500,
    reconciliation_date_window_days: 3,
    wave_enabled: false,
    wave_configured: false,
    vat_liable: null,
    vat_liable_label: "non déclarée",
    vat_liable_since: null,
    tax_id: null,
    legal_address: null,
    vat_liable_note: null,
  }
  const parties: Party[] = [
    {
      id: "tp-1",
      kind: "SUPPLIER",
      name: "Société Fictive",
      tax_id: "NIF-197",
      is_resident: true,
      withholding_subject: true,
      attestation_ref: "ATT-197",
      attestation_expiry: "2026-12-31",
    },
    {
      id: "tp-2",
      kind: "CUSTOMER",
      name: "Client Fictif",
      tax_id: null,
      is_resident: null,
      withholding_subject: null,
      attestation_ref: null,
      attestation_expiry: null,
    },
  ]
  const patches: Array<Record<string, unknown>> = []
  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const request = input instanceof Request ? input : new Request(input, init)
      const url = new URL(request.url)
      if (url.pathname === "/me")
        return Response.json({
          tenant_id: TENANT,
          actor: "cabinet",
          scopes: options.scopes ?? ["read", "hitl", "settings"],
          vat_liable: settings.vat_liable,
          tax_id: settings.tax_id,
        })
      if (url.pathname === `/tenants/${TENANT}/settings`) {
        if (request.method === "PATCH") {
          const body = (await request.json()) as Record<string, unknown>
          patches.push(body)
          if (options.patchStatus)
            return Response.json(
              { error: "refusé" },
              { status: options.patchStatus },
            )
          Object.assign(settings, body)
          settings.vat_liable_label =
            settings.vat_liable === null
              ? "non déclarée"
              : settings.vat_liable
                ? "assujetti"
                : "non assujetti"
        }
        return Response.json({ ...settings })
      }
      if (url.pathname === `/tenants/${TENANT}/third-parties`) {
        if (request.method === "POST") {
          const body = (await request.json()) as Partial<Party>
          const conflict = parties.find(
            (party) => body.tax_id && party.tax_id === body.tax_id,
          )
          if (conflict)
            return Response.json(
              {
                error: `NIF ${body.tax_id} déjà porté par le tiers « ${conflict.name} » (${conflict.id}) de ce dossier`,
              },
              { status: 409 },
            )
          const created: Party = {
            id: `tp-${parties.length + 1}`,
            kind: body.kind ?? "SUPPLIER",
            name: body.name ?? "",
            tax_id: body.tax_id ?? null,
            is_resident: body.is_resident ?? null,
            withholding_subject: body.withholding_subject ?? null,
            attestation_ref: body.attestation_ref ?? null,
            attestation_expiry: body.attestation_expiry ?? null,
          }
          parties.push(created)
          return Response.json(created, { status: 201 })
        }
        const kind = url.searchParams.get("kind")
        const q = (url.searchParams.get("q") ?? "").toLowerCase()
        const filtered = parties.filter(
          (party) =>
            (!kind || party.kind === kind) &&
            (!q ||
              party.name
                .normalize("NFD")
                .replace(/[̀-ͯ]/g, "")
                .toLowerCase()
                .includes(q) ||
              (party.tax_id ?? "").toLowerCase().includes(q)),
        )
        return Response.json({
          third_parties: filtered,
          limit: 200,
          total: filtered.length,
        })
      }
      const patchMatch = new RegExp(
        `^/tenants/${TENANT}/third-parties/(.+)$`,
      ).exec(url.pathname)
      if (patchMatch && request.method === "PATCH") {
        const body = (await request.json()) as Partial<Party>
        const party = parties.find((candidate) => candidate.id === patchMatch[1])
        if (!party) return Response.json({ error: "not found" }, { status: 404 })
        Object.assign(party, body)
        return Response.json({ ...party })
      }
      return Response.json({ error: "not found" }, { status: 404 })
    }),
  )
  const renderRoute = (route: string) =>
    render(
      <QueryClientProvider
        client={
          new QueryClient({ defaultOptions: { queries: { retry: false } } })
        }
      >
        <MemoryRouter initialEntries={[route]}>
          <App />
        </MemoryRouter>
      </QueryClientProvider>,
    )
  return { patches, parties, renderRoute }
}

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
  resetApiClient()
  clearToken()
})

test("carte Identité fiscale : brouillon distingué, PATCH partiel, confirmé", async () => {
  const user = userEvent.setup()
  const { patches, renderRoute } = mockApi()
  renderRoute("/settings")
  const card = await screen.findByRole("region", { name: "Identité fiscale" })
  expect(await within(card).findByText(/Situation enregistrée : Non déclarée/)).toBeTruthy()
  await user.selectOptions(
    within(card).getByLabelText("Situation TVA"),
    "false",
  )
  await user.type(within(card).getByLabelText("NIF du dossier"), "NIF-DOSSIER-197")
  // Brouillon distingué de la valeur confirmée.
  expect(within(card).getByText("Valeur enregistrée : Non déclarée")).toBeTruthy()
  expect(within(card).getByText("Modification non enregistrée")).toBeTruthy()
  await user.click(
    within(card).getByRole("button", { name: "Enregistrer l'identité fiscale" }),
  )
  await waitFor(() =>
    expect(within(card).getByText("Identité fiscale enregistrée.")).toBeTruthy(),
  )
  expect(patches).toEqual([{ vat_liable: false, tax_id: "NIF-DOSSIER-197" }])
})

test("carte Identité fiscale : lecture seule sans scope settings, 403 conservant le brouillon", async () => {
  const user = userEvent.setup()
  const readOnly = mockApi({ scopes: ["read"] })
  readOnly.renderRoute("/settings")
  const card = await screen.findByRole("region", { name: "Identité fiscale" })
  expect(await within(card).findByText(/Lecture seule : le droit settings/)).toBeTruthy()
  expect(
    within(card).queryByRole("button", { name: "Enregistrer l'identité fiscale" }),
  ).toBeNull()
  cleanup()

  const forbidden = mockApi({ patchStatus: 403 })
  forbidden.renderRoute("/settings")
  const card2 = await screen.findByRole("region", { name: "Identité fiscale" })
  await within(card2).findByLabelText("Situation TVA")
  await user.selectOptions(within(card2).getByLabelText("Situation TVA"), "true")
  await user.click(
    within(card2).getByRole("button", { name: "Enregistrer l'identité fiscale" }),
  )
  await waitFor(() =>
    expect(within(card2).getByRole("alert").textContent).toContain(
      "Scope insuffisant",
    ),
  )
  expect(
    (within(card2).getByLabelText("Situation TVA") as HTMLSelectElement).value,
  ).toBe("true")
})

test("écran Tiers : liste, recherche, filtre, création, doublon 409, fiche", async () => {
  const user = userEvent.setup()
  const { renderRoute } = mockApi()
  renderRoute("/tiers")
  expect(await screen.findByText("Société Fictive")).toBeTruthy()
  expect(screen.getByText("Client Fictif")).toBeTruthy()
  expect(screen.getByText(/2 tiers · limite 200/)).toBeTruthy()

  // Recherche normalisée (sans accent) puis filtre type.
  await user.type(screen.getByLabelText("Recherche (nom ou NIF)"), "societe")
  await waitFor(() => expect(screen.queryByText("Client Fictif")).toBeNull())
  await user.clear(screen.getByLabelText("Recherche (nom ou NIF)"))
  await user.selectOptions(screen.getByLabelText("Type"), "CUSTOMER")
  await waitFor(() => expect(screen.queryByText("Société Fictive")).toBeNull())
  await user.selectOptions(screen.getByLabelText("Type"), "")

  // Création avec NIF déjà porté : 409 nommant le tiers.
  await user.click(screen.getByRole("button", { name: "Nouveau tiers" }))
  const createForm = screen
    .getByRole("heading", { name: "Nouveau tiers" })
    .closest("form") as HTMLElement
  await user.type(within(createForm).getByLabelText("Nom"), "Autre Société")
  await user.type(within(createForm).getByLabelText("NIF"), "NIF-197")
  await user.click(within(createForm).getByRole("button", { name: "Créer le tiers" }))
  await waitFor(() =>
    expect(screen.getByRole("alert").textContent).toContain("Société Fictive"),
  )

  // NIF corrigé : création, fiche sélectionnée, édition enregistrée.
  await user.clear(within(createForm).getByLabelText("NIF"))
  await user.type(within(createForm).getByLabelText("NIF"), "NIF-AUTRE-197")
  await user.click(within(createForm).getByRole("button", { name: "Créer le tiers" }))
  expect(await screen.findByRole("heading", { name: "Fiche : Autre Société" })).toBeTruthy()
  const editForm = screen
    .getByRole("heading", { name: "Fiche : Autre Société" })
    .closest("form") as HTMLElement
  await user.selectOptions(within(editForm).getByLabelText("Résidence"), "true")
  await user.click(
    within(editForm).getByRole("button", { name: "Enregistrer la fiche" }),
  )
  await waitFor(() =>
    expect(screen.getByText("Fiche tiers enregistrée.")).toBeTruthy(),
  )
})
