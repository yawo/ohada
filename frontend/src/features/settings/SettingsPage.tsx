export default function SettingsPage() {
  return (
    <section className="space-y-2">
      <h1 className="text-2xl font-semibold">Réglages du tenant</h1>
      <p className="text-muted-foreground">
        Seuils HITL et fenêtre de rapprochement (GET/PATCH
        /tenants/{"{id}"}/settings). Prévu dans l'issue #65.
      </p>
    </section>
  )
}
