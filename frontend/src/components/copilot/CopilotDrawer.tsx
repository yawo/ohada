import { Sparkles } from "lucide-react"

import { Button } from "@/components/ui/button"

// Copilot drawer : Phase 3 (FRONTEND.md sections 0.2 #6 et 5.D). Aucun
// endpoint chat n'existe cote backend : ce composant est un shell desactive
// volontairement, sans client de chat ni Vercel AI SDK.
export function CopilotDrawer({ className }: { className?: string } = {}) {
  return (
    <Button
      variant="outline"
      size="sm"
      disabled
      className={className}
      title="Copilot IA : disponible en Phase 3, quand l'endpoint existera"
    >
      <Sparkles className="h-4 w-4" />
      Copilot (Phase 3)
    </Button>
  )
}
