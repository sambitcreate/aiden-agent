/**
 * Lock-free probe for legacy `azure-openai-responses` entries in CLI config
 * files. Loaded during CLI startup so commands with no legacy Azure config
 * never evaluate `proper-lockfile` or `state.ts`.
 */

import { existsSync, readFileSync } from "node:fs";
import { join } from "node:path";

export const LEGACY_AZURE_PROVIDER = "azure-openai-responses";

export function azureConfigFiles(
  agentDir: string,
  cwd = process.cwd(),
): Array<[string, "settings" | "models" | "cache"]> {
  return [
    [join(agentDir, "models.json"), "models"],
    [join(agentDir, "models-store.json"), "cache"],
    [join(agentDir, "settings.json"), "settings"],
    // Project settings are intentionally fixed at legacy Aiden's `.aiden/`
    // directory; this repairs old configs regardless of a piConfig rebrand.
    [join(cwd, ".aiden", "settings.json"), "settings"],
  ];
}

export function hasLegacyAzureConfig(agentDir: string, cwd = process.cwd()): boolean {
  return azureConfigFiles(agentDir, cwd).some(
    ([file]) => existsSync(file) && readFileSync(file, "utf8").includes(LEGACY_AZURE_PROVIDER),
  );
}
