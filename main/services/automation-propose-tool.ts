// Wave 5.2: Host-mediated Automation Proposals tool (`aiden_propose_automation`).
//
// Keeps `write_file`'s fence in `protected-agent-config-paths.ts` 100% intact while
// letting desktop chats propose:
// - Global or workspace Hooks (`hook.propose`, host-only): commits via `hookService.saveHook`
//   (sealing `hooks-trust.json` SHA-256 atomically) or enables an existing hook by pinned digest.
// - Custom Subagents (`.aiden/agents/<slug>.md`, sealed in `subagent-agents-trust.json`),
//   workspace `WATCHDOG.md` (`.aiden/WATCHDOG.md`, <=16 KiB, sealed in `watchdog-guidance-trust.json`),
//   or workspace Workflows (`.aiden/workflows/<slug>.mjs`, validated via AST gate).

import type { AgentTool } from "@earendil-works/pi-agent-core";
import { Type } from "typebox";
import { declarePiRuntimeReplay } from "./pi-runtime-tool.js";
import { declareOnDemandSummary } from "./on-demand-tools.js";
import {
  MAX_AGENT_HOOK_TIMEOUT_SECONDS,
  hookEventScopeProblem,
  isHookEvent,
  validateHookHandler,
} from "./hooks/hook-config.js";
import { compileHookMatcher } from "./hooks/hook-matcher.js";
import { scanMemoryText } from "./bot-memory/scan.js";
import { parseCustomSubagentMarkdown } from "./subagents/agent-definition-core.js";
import { MAX_WATCHDOG_GUIDANCE_BYTES } from "./subagents/watchdog/subagent-watchdog-trust.js";
import { isValidWorkflowResourceName } from "./subagents/workflow-resources.js";
import { validateWorkflowScriptAst } from "./subagents/workflow-script-ast.js";
import type {
  AppProposalDetailRow,
  AppProposalRef,
  AppProposalView,
} from "../../renderer/shared/app-proposals.js";
import type { CreateAppProposalInput } from "./app-proposals/service.js";

export const AIDEN_PROPOSE_AUTOMATION_TOOL_NAME = "aiden_propose_automation";

const SLUG_PATTERN = /^[a-z0-9](?:[a-z0-9-]{0,46}[a-z0-9])?$/u;
const MAX_COMMAND_LENGTH = 2000;

/* eslint-disable no-control-regex -- matching control/bidi characters is the security check */
const DISALLOWED_WATCHDOG_CHARS =
  /[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f-\u009f\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]/u;
/* eslint-enable no-control-regex */
const WATCHDOG_ENVELOPE_PATTERN =
  /<\/?(?:aiden_|trusted_watchdog_guidance|child_task|changed_files|lsp_diagnostics|recent_work)\b/iu;

export function validateWatchdogGuidanceDraft(content: string): string {
  const normalized = `${content.trim()}\n`;
  if (!content.trim()) {
    throw new Error("WATCHDOG.md content cannot be empty.");
  }
  const bytes = Buffer.byteLength(normalized, "utf8");
  if (bytes > MAX_WATCHDOG_GUIDANCE_BYTES) {
    throw new Error(
      `WATCHDOG.md exceeds the ${Math.floor(MAX_WATCHDOG_GUIDANCE_BYTES / 1024)} KiB limit (${Math.ceil(bytes / 1024)} KiB).`,
    );
  }
  if (DISALLOWED_WATCHDOG_CHARS.test(normalized)) {
    throw new Error("WATCHDOG.md contains disallowed control or bidi characters.");
  }
  if (WATCHDOG_ENVELOPE_PATTERN.test(normalized)) {
    throw new Error("WATCHDOG.md cannot contain reserved envelope tags.");
  }
  const scan = scanMemoryText(normalized);
  if (!scan.ok) {
    throw new Error(`WATCHDOG.md was blocked by safety scan: ${scan.threat}.`);
  }
  return normalized;
}

export interface HookSummaryForProposal {
  id: string;
  name?: string;
  event: string;
  scope: string;
  matcher?: string;
  envAllow?: string[];
  command: string;
  digest: string;
  enabled: boolean;
  workspaceId?: string;
}

export interface PreparedHookProposalSummary {
  ok: true;
  proposalId: string;
  digest: string;
  warnings: string[];
  scriptFiles?: string[];
  scriptCoverage?: "partial";
}

export interface AutomationProposePort {
  getHookById?(hookId: string): Promise<HookSummaryForProposal | undefined>;
  prepareHookProposal?(input: {
    scope: "workspace";
    event: string;
    matcher?: string;
    command: string;
    timeoutSeconds: number;
    failClosed?: boolean;
    name?: string;
  }): Promise<PreparedHookProposalSummary | { ok: false; reason: string }>;
  /** Whether a file this card would write already exists, so the card can say it is replaced. */
  fileExists?(scope: "workspace" | "global", relativePath: string): Promise<boolean>;
}

const PROPOSE_AUTOMATION_PARAMETERS = Type.Object(
  {
    action: Type.Union([
      Type.Literal("propose_hook"),
      Type.Literal("propose_enable_hook"),
      Type.Literal("propose_custom_agent"),
    ]),
    // Hook fields
    scope: Type.Optional(Type.Union([Type.Literal("workspace"), Type.Literal("global")])),
    event: Type.Optional(Type.String({ minLength: 1, maxLength: 64 })),
    matcher: Type.Optional(Type.String({ maxLength: 200 })),
    command: Type.Optional(Type.String({ minLength: 1, maxLength: MAX_COMMAND_LENGTH })),
    timeoutSeconds: Type.Optional(
      Type.Integer({ minimum: 1, maximum: MAX_AGENT_HOOK_TIMEOUT_SECONDS }),
    ),
    failClosed: Type.Optional(Type.Boolean()),
    name: Type.Optional(Type.String({ minLength: 1, maxLength: 80 })),
    hookId: Type.Optional(Type.String({ minLength: 1, maxLength: 160 })),
    // Custom agent / watchdog / workflow fields
    artifactKind: Type.Optional(
      Type.Union([Type.Literal("agent"), Type.Literal("watchdog"), Type.Literal("workflow")]),
    ),
    slug: Type.Optional(Type.String({ minLength: 1, maxLength: 64 })),
    content: Type.Optional(Type.String({ minLength: 1, maxLength: 36000 })),
  },
  { additionalProperties: false },
);

function jsonResult(value: unknown) {
  return {
    content: [{ type: "text" as const, text: JSON.stringify(value) }],
    details: null,
  };
}

export function createAidenProposeAutomationTool(options: {
  chatId: string;
  workspaceId?: string;
  workspaceName?: string;
  hasWorkspaceFolder: boolean;
  canProposeHooks?: boolean;
  port?: AutomationProposePort;
  createProposal(
    input: CreateAppProposalInput,
  ): Promise<{ view: AppProposalView; ref: AppProposalRef }>;
  canPresent?(): void;
  present(ref: AppProposalRef): void;
}): AgentTool {
  const tool: AgentTool = {
    name: AIDEN_PROPOSE_AUTOMATION_TOOL_NAME,
    label: "Propose hook or custom agent",
    description:
      "Propose creating a workspace or global Hook (sealing hooks-trust.json on approval), enabling a paused Hook, or writing a custom Markdown subagent (.aiden/agents/*.md), workspace WATCHDOG.md (.aiden/WATCHDOG.md), or workspace workflow (.aiden/workflows/*.mjs) via a host-only 1-click card.",
    parameters: PROPOSE_AUTOMATION_PARAMETERS,
    execute: async (_id, rawArgs, signal) => {
      if (signal?.aborted) throw new Error("Automation proposal was cancelled.");
      options.canPresent?.();
      const args = rawArgs as {
        action: string;
        scope?: "workspace" | "global";
        event?: string;
        matcher?: string;
        command?: string;
        timeoutSeconds?: number;
        failClosed?: boolean;
        name?: string;
        hookId?: string;
        artifactKind?: "agent" | "watchdog" | "workflow";
        slug?: string;
        content?: string;
      };

      switch (args.action) {
        case "propose_hook": {
          if (options.canProposeHooks === false) {
            throw new Error("Hooks cannot be proposed from this chat surface.");
          }
          const event = args.event?.trim() ?? "";
          if (!isHookEvent(event)) {
            throw new Error(`Unknown hook event "${event}".`);
          }
          if (args.scope === "global") {
            throw new Error("Global hooks can only be added from Settings.");
          }
          const scope = "workspace" as const;
          if (!options.hasWorkspaceFolder || !options.workspaceId) {
            throw new Error("Workspace-scoped hooks require an active folder workspace.");
          }
          const scopeProblem = hookEventScopeProblem(event, { kind: scope });
          if (scopeProblem) {
            throw new Error(scopeProblem);
          }
          if (args.failClosed === true && event !== "PreToolUse") {
            throw new Error("failClosed is only supported on PreToolUse hooks.");
          }
          const matcher = args.matcher?.trim();
          if (matcher) {
            const compiled = compileHookMatcher(matcher);
            if (!compiled.ok) {
              throw new Error(compiled.reason);
            }
          }
          const command = args.command?.trim() ?? "";
          const timeoutSeconds = args.timeoutSeconds ?? 15;
          const validatedHandler = validateHookHandler(
            {
              type: "command",
              command,
              timeout: timeoutSeconds,
              ...(args.failClosed !== undefined ? { failClosed: args.failClosed } : {}),
            },
            { maxTimeoutSeconds: MAX_AGENT_HOOK_TIMEOUT_SECONDS },
          );
          if (!validatedHandler.ok) {
            throw new Error(validatedHandler.reason);
          }
          const prepared = options.port?.prepareHookProposal
            ? await options.port.prepareHookProposal({
                scope,
                event,
                ...(matcher ? { matcher } : {}),
                command,
                timeoutSeconds,
                ...(args.failClosed !== undefined ? { failClosed: args.failClosed } : {}),
                ...(args.name?.trim() ? { name: args.name.trim() } : {}),
              })
            : undefined;
          if (prepared && !prepared.ok) {
            throw new Error(prepared.reason);
          }
          if (signal?.aborted) throw new Error("Automation proposal was cancelled.");
          const warnings: string[] = [
            "Workspace hook: approving seals its SHA-256 digest in hooks-trust.json and runs this shell command automatically.",
            ...validatedHandler.warnings,
            ...(prepared?.warnings ?? []),
          ];
          const dedupedWarnings = [...new Set(warnings)];
          const details: AppProposalDetailRow[] = [
            {
              label: "Scope",
              value: options.workspaceName
                ? `Workspace: ${options.workspaceName}`
                : "Current workspace",
            },
            { label: "Event", value: event, monospace: true },
            ...(matcher ? [{ label: "Matcher", value: matcher, monospace: true }] : []),
            {
              label: "Command",
              value: command,
              monospace: true,
              multiline: command.includes("\n") || command.length > 60,
            },
            { label: "Timeout", value: `${timeoutSeconds}s` },
            ...(args.failClosed === true
              ? [{ label: "If it fails", value: "Blocks the tool call" }]
              : []),
            ...(prepared?.scriptFiles && prepared.scriptFiles.length > 0
              ? [
                  {
                    label: "Scripts covered",
                    value: prepared.scriptFiles.join(", "),
                    monospace: true,
                    multiline: prepared.scriptFiles.length > 2,
                  },
                ]
              : []),
            ...(prepared?.digest
              ? [{ label: "Digest", value: prepared.digest.slice(0, 16), monospace: true }]
              : []),
          ];

          const { view, ref } = await options.createProposal({
            chatId: options.chatId,
            workspaceId: options.workspaceId,
            kind: "hook.propose",
            title: args.name?.trim() ? `Add Hook: ${args.name.trim()}` : `Add Hook (${event})`,
            summary: `Review exact command before saving and trusting this hook.`,
            details,
            warnings: dedupedWarnings,
            payload: {
              operation: "save",
              origin: "agent",
              scope,
              workspaceId: options.workspaceId,
              event,
              ...(matcher ? { matcher } : {}),
              command,
              timeoutSeconds,
              ...(args.failClosed !== undefined ? { failClosed: args.failClosed } : {}),
              ...(args.name?.trim() ? { name: args.name.trim() } : {}),
              ...(prepared
                ? {
                    hookProposalId: prepared.proposalId,
                    expectedDigest: prepared.digest,
                  }
                : {}),
            },
            approveLabel: "Save & Trust Hook",
            remoteSupported: false,
          });
          if (signal?.aborted) throw new Error("Automation proposal was cancelled.");
          options.present(ref);
          return jsonResult({ status: "proposal_shown", proposalId: view.id });
        }

        case "propose_enable_hook": {
          if (options.canProposeHooks === false) {
            throw new Error("Hooks cannot be proposed from this chat surface.");
          }
          if (!args.hookId) throw new Error("Provide hookId to enable.");
          const hook = await options.port?.getHookById?.(args.hookId);
          if (!hook) throw new Error(`Hook "${args.hookId}" was not found.`);
          if (signal?.aborted) throw new Error("Automation proposal was cancelled.");
          const normalizedEnvAllow = hook.envAllow?.length
            ? [...new Set(hook.envAllow)].sort()
            : [];
          const normalizedMatcher = hook.matcher ?? "";
          const { view, ref } = await options.createProposal({
            chatId: options.chatId,
            workspaceId: options.workspaceId,
            kind: "hook.propose",
            title: `Enable Hook: ${hook.name ?? hook.event}`,
            summary: `Enable and trust this hook for its exact command digest.`,
            details: [
              { label: "Hook ID", value: hook.id, monospace: true },
              { label: "Scope", value: hook.scope },
              { label: "Event", value: hook.event, monospace: true },
              ...(normalizedMatcher
                ? [{ label: "Matcher", value: normalizedMatcher, monospace: true }]
                : []),
              ...(normalizedEnvAllow.length > 0
                ? [
                    {
                      label: "Env allowlist",
                      value: normalizedEnvAllow.join(", "),
                      monospace: true,
                    },
                  ]
                : []),
              {
                label: "Command",
                value: hook.command,
                monospace: true,
                multiline: hook.command.includes("\n") || hook.command.length > 60,
              },
              { label: "Digest", value: hook.digest.slice(0, 16), monospace: true },
            ],
            payload: {
              operation: "enable",
              hookId: hook.id,
              expectedDigest: hook.digest,
              expectedScope: hook.scope,
              expectedMatcher: normalizedMatcher,
              expectedEnvAllow: normalizedEnvAllow,
              ...(hook.workspaceId ? { workspaceId: hook.workspaceId } : {}),
            },
            approveLabel: "Enable Hook",
            remoteSupported: false,
          });
          if (signal?.aborted) throw new Error("Automation proposal was cancelled.");
          options.present(ref);
          return jsonResult({ status: "proposal_shown", proposalId: view.id });
        }

        case "propose_custom_agent": {
          const artifactKind = args.artifactKind ?? "agent";
          const rawContent = args.content?.trim() ?? "";
          if (!rawContent) throw new Error("Provide non-empty file content.");

          let slug: string | undefined;
          let scope: "workspace" | "global";
          let normalizedContent: string;
          let relTarget: string;

          if (artifactKind === "watchdog") {
            if (args.scope === "global") {
              throw new Error("WATCHDOG.md is workspace-scoped only and cannot be saved globally.");
            }
            if (!options.hasWorkspaceFolder || !options.workspaceId) {
              throw new Error("WATCHDOG.md requires an active folder workspace.");
            }
            scope = "workspace";
            normalizedContent = validateWatchdogGuidanceDraft(rawContent);
            relTarget = ".aiden/WATCHDOG.md";
          } else if (artifactKind === "workflow") {
            if (args.scope === "global") {
              throw new Error(
                "Workflow scripts (.aiden/workflows/*.mjs) are workspace-scoped only.",
              );
            }
            if (!options.hasWorkspaceFolder || !options.workspaceId) {
              throw new Error("Workflow scripts require an active folder workspace.");
            }
            scope = "workspace";
            slug = args.slug?.trim().toLowerCase() ?? "";
            if (!isValidWorkflowResourceName(slug)) {
              throw new Error(
                `Provide a valid lowercase workflow name (2–48 chars: a-z, 0-9, -, _) for workflow.`,
              );
            }
            validateWorkflowScriptAst(rawContent);
            normalizedContent = `${rawContent}\n`;
            relTarget = `.aiden/workflows/${slug}.mjs`;
          } else {
            slug = args.slug?.trim().toLowerCase() ?? "";
            if (!SLUG_PATTERN.test(slug)) {
              throw new Error(
                `Provide a valid lowercase slug (1–48 chars: a-z, 0-9, -) for agent.`,
              );
            }
            scope = args.scope ?? (options.hasWorkspaceFolder ? "workspace" : "global");
            if (scope === "workspace" && (!options.hasWorkspaceFolder || !options.workspaceId)) {
              throw new Error("Workspace-scoped agent files require an active folder workspace.");
            }
            normalizedContent = `${rawContent}\n`;
            const parsedAgent = parseCustomSubagentMarkdown(normalizedContent);
            if (!parsedAgent.ok) {
              throw new Error(`Invalid custom agent Markdown: ${parsedAgent.error}`);
            }
            const scan = scanMemoryText(normalizedContent);
            if (!scan.ok) {
              throw new Error(`Content was blocked by safety scan: ${scan.threat}.`);
            }
            relTarget = `.aiden/agents/${slug}.md`;
          }

          const replaces = (await options.port?.fileExists?.(scope, relTarget)) === true;
          if (signal?.aborted) throw new Error("Automation proposal was cancelled.");
          const displayPath = scope === "global" ? `~/${relTarget}` : relTarget;
          const details: AppProposalDetailRow[] = [
            { label: "Type", value: artifactKind },
            { label: "Path", value: displayPath, monospace: true },
            {
              label: "Content",
              value: normalizedContent.trimEnd(),
              monospace: true,
              multiline: true,
            },
          ];

          const { view, ref } = await options.createProposal({
            chatId: options.chatId,
            workspaceId: options.workspaceId,
            kind: "agent.propose",
            title:
              artifactKind === "watchdog"
                ? "Update WATCHDOG.md"
                : `Save ${artifactKind === "workflow" ? "Workflow" : "Custom Agent"}: ${slug}`,
            summary: `Write trusted configuration file "${displayPath}" after your review.`,
            details,
            warnings: [
              ...(replaces ? [`Replaces the existing file "${displayPath}".`] : []),
              "This writes into Aiden's protected agent configuration directory and seals its trust digest on approval. Review the full file carefully.",
            ],
            payload: {
              artifactKind,
              scope,
              ...(scope === "workspace" && options.workspaceId
                ? { workspaceId: options.workspaceId }
                : {}),
              ...(slug ? { slug } : {}),
              content: normalizedContent,
            },
            approveLabel: "Save & Trust File",
            remoteSupported: false,
          });
          if (signal?.aborted) throw new Error("Automation proposal was cancelled.");
          options.present(ref);
          return jsonResult({ status: "proposal_shown", proposalId: view.id, path: displayPath });
        }

        default:
          throw new Error("Unsupported aiden_propose_automation action.");
      }
    },
  };

  return declareOnDemandSummary(
    declarePiRuntimeReplay(tool, "never"),
    "Propose workspace/global Hooks, custom Markdown subagents, workspace WATCHDOG.md, or workspace workflows (.mjs) via host-only 1-click cards.",
  );
}
