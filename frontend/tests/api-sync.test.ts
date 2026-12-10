// Gate CI type-sync (FRONTEND.md 6.2) : le client genere doit etre
// regenere apres chaque modification de specs/openapi.json. Ce test
// regenere schema.d.ts dans un dossier temporaire (via le script
// generate:api de package.json) et echoue si le fichier commite differe.
// Il tourne dans l'etape `npm test` du workflow frontend : aucune
// modification de .github/workflows/ n'est necessaire.

import assert from "node:assert/strict"
import test from "node:test"
import { execFileSync } from "node:child_process"
import { mkdtempSync, readFileSync, rmSync } from "node:fs"
import { tmpdir } from "node:os"
import { dirname, join } from "node:path"
import { fileURLToPath } from "node:url"

const frontendDir = join(dirname(fileURLToPath(import.meta.url)), "..")
const packageJson = JSON.parse(
  readFileSync(join(frontendDir, "package.json"), "utf-8"),
) as { scripts?: Record<string, string> }
const generateScript = packageJson.scripts?.["generate:api"] ?? ""

test("type-sync : schema.d.ts regenere est identique au commit", () => {
  assert.notEqual(
    generateScript,
    "",
    "package.json doit definir le script generate:api",
  )
  assert.ok(
    generateScript.includes("src/api/schema.d.ts"),
    "le script generate:api doit cibler src/api/schema.d.ts",
  )
  const tmp = mkdtempSync(join(tmpdir(), "ohada-api-sync-"))
  try {
    const out = join(tmp, "schema.d.ts")
    const command = generateScript.replace("src/api/schema.d.ts", out)
    execFileSync(command, {
      cwd: frontendDir,
      shell: "/bin/sh",
      stdio: "pipe",
      timeout: 180_000,
    })
    const committed = readFileSync(
      join(frontendDir, "src/api/schema.d.ts"),
      "utf-8",
    )
    const regenerated = readFileSync(out, "utf-8")
    assert.equal(
      regenerated,
      committed,
      "schema.d.ts n'est pas a jour : lancez `npm run generate:api` apres " +
        "toute modification de specs/openapi.json, puis commitez le fichier regenere",
    )
  } finally {
    rmSync(tmp, { recursive: true, force: true })
  }
})
