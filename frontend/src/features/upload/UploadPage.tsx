export default function UploadPage() {
  return (
    <section className="space-y-2">
      <h1 className="text-2xl font-semibold">Upload de pièces</h1>
      <p className="text-muted-foreground">
        Envoi de documents (POST /tenants/{"{id}"}/documents) et suivi du
        triage. Prévu dans l'issue #65.
      </p>
    </section>
  )
}
