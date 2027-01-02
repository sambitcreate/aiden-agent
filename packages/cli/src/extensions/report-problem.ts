/**
 * Headless `aiden_report_problem` extension for Aiden CLI (`aiden serve`, `aiden run`,
 * and CLI durable Bots).
 *
 * Reuses the shared Electron-free `createAidenReportProblemTool` core in strict
 * `mode: "draft_only"` so CLI surfaces produce redacted bug reports, bounded
 * pre-filled GitHub issue URLs, and copy-paste `gh issue create` hints with zero
 * unapproved network, browser, or subprocess side effects.
 */

import { readFileSync } from "node:fs";
import { homedir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import type { AgentTool } from "@earendil-works/pi-agent-core";
import type { InlineExtension } from "@earendil-works/pi-coding-agent";
import {
  AIDEN_REPORT_PROBLEM_TOOL_NAME,
  type ProblemReportSurface,
} from "../../../../main/services/report-problem-core.js";
import { createAidenReportProblemTool } from "../../../../main/services/report-problem-tool.js";
import { aidenExtensionToInlineFactory } from "../pi-bridge/adapt-aiden-extension.ts";

function formatCliReportProblemGuidance(
  options: { onDemand?: boolean; bot?: boolean } = {},
): string {
  const onDemand = options.onDemand ?? true;
  const bot = options.bot ?? false;
  const invoke = onDemand
    ? "proactively load and call aiden_report_problem"
    : "proactively call aiden_report_problem";
  const delivery = bot
    ? "It never sends network requests on its own: on person-started and routine turns it returns a redacted report draft and pre-filled GitHub issue link you can share with the user, and on peer, bridged, Bot-message, or self-introduction turns it is unavailable."
    : "It never sends network requests on its own; it returns a redacted report draft and pre-filled GitHub issue link you can share with the user.";
  return `When you try to do something in Aiden and hit a genuine Aiden defect—a broken built-in tool, an Aiden crash or error, a missing bundled file, or a missing Aiden capability blocking the user's request—${invoke} right away without waiting for the user to ask. ${delivery} Never use it for bugs in the user's own project or unpatched security vulnerabilities.`;
}

/** Prompt guidance for CLI durable Bots (direct tool declaration, draft-only on person/routine turns). */
export const CLI_BOT_REPORT_PROBLEM_GUIDANCE = formatCliReportProblemGuidance({
  onDemand: false,
  bot: true,
});

let cachedCliVersion: string | undefined;

/** Reads the CLI version from the nearest package.json (dist/app/package.json or packages/cli/package.json). */
export function resolveCliPackageVersion(): string {
  if (cachedCliVersion !== undefined) return cachedCliVersion;
  const candidates: string[] = [];
  if (process.env.AIDEN_CLI_ENTRY) {
    candidates.push(join(dirname(process.env.AIDEN_CLI_ENTRY), "package.json"));
  }
  try {
    const here = dirname(fileURLToPath(import.meta.url));
    candidates.push(
      join(here, "package.json"),
      join(here, "..", "package.json"),
      join(here, "..", "..", "package.json"),
    );
  } catch {
    // ignore
  }
  for (const candidate of candidates) {
    try {
      const parsed = JSON.parse(readFileSync(candidate, "utf8")) as { version?: unknown };
      if (typeof parsed.version === "string" && parsed.version.trim()) {
        cachedCliVersion = parsed.version.trim();
        return cachedCliVersion;
      }
    } catch {
      // try next candidate
    }
  }
  cachedCliVersion = "0.0.0";
  return cachedCliVersion;
}

export interface CliReportProblemOptions {
  surface: Extract<ProblemReportSurface, "cli-run" | "cli-serve" | "cli-bot">;
  workspacePath?: string;
  extraRedactPaths?: readonly string[];
  providerId?: string;
  modelId?: string;
  isTainted?: () => boolean;
  onDemand?: boolean;
  bot?: boolean;
}

export function createCliReportProblemTool(options: CliReportProblemOptions): AgentTool {
  return createAidenReportProblemTool({
    mode: "draft_only",
    context: {
      appVersion: resolveCliPackageVersion(),
      buildMode: process.env.NODE_ENV === "development" ? "development" : "production",
      surface: options.surface,
      homeDir: homedir(),
      ...(options.workspacePath ? { workspacePath: options.workspacePath } : {}),
      ...(options.extraRedactPaths?.length ? { extraRedactPaths: options.extraRedactPaths } : {}),
      ...(options.providerId ? { providerId: options.providerId } : {}),
      ...(options.modelId ? { modelId: options.modelId } : {}),
      ...(options.isTainted ? { isTainted: options.isTainted } : {}),
    },
  });
}

export function createReportProblemInlineExtension(
  options: CliReportProblemOptions,
): InlineExtension {
  const tool = createCliReportProblemTool(options);
  return aidenExtensionToInlineFactory("aiden-report-problem", {
    id: `aiden.${AIDEN_REPORT_PROBLEM_TOOL_NAME}`,
    systemPrompt: formatCliReportProblemGuidance({
      onDemand: options.onDemand,
      bot: options.bot ?? options.surface === "cli-bot",
    }),
    tools: [tool],
  });
}
