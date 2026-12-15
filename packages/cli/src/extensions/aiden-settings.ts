/**
 * Device-local CLI settings for Aiden-specific features, persisted at
 * <agentDir>/aiden.json. Shapes mirror the desktop's AppSettings subsets
 * (main/services/types.ts) so Phase 3 desktop interop reads the same fields.
 */

import { atomicJson, readJson, readJsonAsync, acquireLease } from "../state.ts";
import { join } from "node:path";

export interface AidenCliSettings {
  memoryEnabled?: boolean;
  skillsEnabled?: boolean;
  appControlPolicy?: "disabled" | "ask" | "safe";
}

export function aidenSettingsPath(agentDir: string): string {
  return join(agentDir, "aiden.json");
}

export function normalizeAidenSettings(value: unknown): AidenCliSettings {
  if (typeof value !== "object" || value === null) return {};
  const source = value as Record<string, unknown>;
  const settings: AidenCliSettings = {};
  // Strict-shape normalization, mirroring the desktop's portable config
  // handling: wrong-typed values are ignored rather than half-applied.
  if (typeof source.memoryEnabled === "boolean") {
    settings.memoryEnabled = source.memoryEnabled;
  }
  if (typeof source.skillsEnabled === "boolean") settings.skillsEnabled = source.skillsEnabled;
  if (source.appControlPolicy !== undefined)
    settings.appControlPolicy = ["disabled", "ask", "safe"].includes(
      String(source.appControlPolicy),
    )
      ? (source.appControlPolicy as AidenCliSettings["appControlPolicy"])
      : "disabled";
  return settings;
}

export function readAidenSettings(agentDir: string): AidenCliSettings {
  return normalizeAidenSettings(readJson(aidenSettingsPath(agentDir), {}));
}

export async function readAidenSettingsAsync(agentDir: string): Promise<AidenCliSettings> {
  return normalizeAidenSettings(await readJsonAsync(aidenSettingsPath(agentDir), {}));
}

export function writeAidenSettings(agentDir: string, settings: AidenCliSettings): void {
  const file = aidenSettingsPath(agentDir),
    release = acquireLease(file);
  try {
    atomicJson(file, {
      ...readJson<Record<string, unknown>>(file, {}),
      ...normalizeAidenSettings(settings),
    });
  } finally {
    release();
  }
}
