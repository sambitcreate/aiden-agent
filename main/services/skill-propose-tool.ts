// Wave 5.1: On-demand Chat Skill Authoring tool (`aiden_propose_skill`).
//
// Lets ordinary desktop chats propose creating or updating an Agent Skill (`SKILL.md`)
// via a digest-pinned 1-click approval card with scope narrowing (This workspace vs Global).
// Validates YAML frontmatter, size cap (16 KiB), slug format, and prompt-injection safety
// via Aiden's existing `botSkillFile` / `scanMemoryText` / `parseSkillMd`. On approval,
// Aiden writes the file atomically and invalidates `skillRegistry` + broadcasts
// `skills:changed` for instant live reload.

import type { AgentTool } from "@earendil-works/pi-agent-core";
import { Type } from "typebox";
import { declarePiRuntimeReplay } from "./pi-runtime-tool.js";
import { declareOnDemandSummary } from "./on-demand-tools.js";
import { botSkillFile } from "./bot-skills/validate.js";
import { scanMemoryText } from "./bot-memory/scan.js";
import { parseSkillMd } from "./skills-discovery.js";
import type {
  AppProposalDetailRow,
  AppProposalRef,
  AppProposalView,
} from "../../renderer/shared/app-proposals.js";
import type { CreateAppProposalInput } from "./app-proposals/service.js";

export const AIDEN_PROPOSE_SKILL_TOOL_NAME = "aiden_propose_skill";

const SKILL_SLUG_PATTERN = /^[a-z0-9](?:[a-z0-9-]{0,46}[a-z0-9])?$/u;
const MAX_DESCRIPTION_CHARS = 240;
const MAX_INSTRUCTIONS_BYTES = 16 * 1024;

const PROPOSE_SKILL_PARAMETERS = Type.Object(
  {
    name: Type.String({ minLength: 1, maxLength: 64 }),
    description: Type.String({ minLength: 1, maxLength: 300 }),
    instructions: Type.String({ minLength: 1, maxLength: 20000 }),
    scope: Type.Optional(Type.Union([Type.Literal("workspace"), Type.Literal("global")])),
  },
  { additionalProperties: false },
);

export function validateSkillProposalDraft(input: {
  name: string;
  description: string;
  instructions: string;
}): { name: string; description: string; instructions: string; content: string } {
  const name = input.name.trim().toLowerCase();
  const description = input.description.trim();
  const instructions = input.instructions.trim();
  if (!SKILL_SLUG_PATTERN.test(name)) {
    throw new Error(
      `Skill name must be 1–48 lowercase letters, digits, or dashes (got "${input.name}").`,
    );
  }
  if (!description || [...description].length > MAX_DESCRIPTION_CHARS) {
    throw new Error(`Skill description must be 1–${MAX_DESCRIPTION_CHARS} characters.`);
  }
  if (!instructions) throw new Error("Skill instructions cannot be empty.");
  const bytes = Buffer.byteLength(instructions, "utf8");
  if (bytes > MAX_INSTRUCTIONS_BYTES) {
    throw new Error(`Skill instructions exceed the 16 KiB limit (${Math.ceil(bytes / 1024)} KiB).`);
  }
  for (const text of [description, instructions]) {
    const scan = scanMemoryText(text);
    if (!scan.ok) {
      throw new Error(`Skill text was blocked by safety scan: ${scan.threat}.`);
    }
  }
  const content = botSkillFile({ name, description, instructions });
  const parsed = parseSkillMd(content);
  if (
    !parsed ||
    parsed.frontmatter.name !== name ||
    (parsed.frontmatter.description ?? "") !== description.replace(/\s+/gu, " ") ||
    parsed.body !== instructions
  ) {
    throw new Error(
      "Skill frontmatter did not round-trip cleanly. Remove unusual characters from name or description.",
    );
  }
  return { name, description, instructions, content };
}

export function createAidenProposeSkillTool(options: {
  chatId: string;
  workspaceId?: string;
  workspaceName?: string;
  hasWorkspaceFolder: boolean;
  /** Whether a file this card would write already exists, so the card can say it is replaced. */
  fileExists?(scope: "workspace" | "global", name: string): Promise<boolean>;
  createProposal(
    input: CreateAppProposalInput,
  ): Promise<{ view: AppProposalView; ref: AppProposalRef }>;
  canPresent?(): void;
  present(ref: AppProposalRef): void;
}): AgentTool {
  const tool: AgentTool = {
    name: AIDEN_PROPOSE_SKILL_TOOL_NAME,
    label: "Propose Agent Skill",
    description:
      "Propose creating or updating an Agent Skill (`SKILL.md`) in this workspace or globally (`~/.aiden/skills/`) via a 1-click approval card. Hot-reloads immediately into Aiden's skill registry on approval.",
    parameters: PROPOSE_SKILL_PARAMETERS,
    execute: async (_id, rawArgs, signal) => {
      if (signal?.aborted) throw new Error("Skill proposal was cancelled.");
      options.canPresent?.();
      const args = rawArgs as {
        name: string;
        description: string;
        instructions: string;
        scope?: "workspace" | "global";
      };
      const draft = validateSkillProposalDraft(args);

      const globalPayload = {
        scope: "global" as const,
        name: draft.name,
        content: draft.content,
      };
      const workspacePayload =
        options.hasWorkspaceFolder && options.workspaceId
          ? {
              scope: "workspace" as const,
              workspaceId: options.workspaceId,
              name: draft.name,
              content: draft.content,
            }
          : undefined;

      if (args.scope === "workspace" && !workspacePayload) {
        throw new Error("Workspace-scoped skills require an active folder workspace.");
      }

      const defaultScopeId = args.scope === "global" || !workspacePayload ? "global" : "workspace";

      const scopeOptions = workspacePayload
        ? [
            {
              id: "workspace",
              label: options.workspaceName
                ? `Only ${options.workspaceName}`
                : "This workspace (.aiden/skills)",
              description: `Saves to <workspace>/.aiden/skills/${draft.name}/SKILL.md`,
              payload: workspacePayload,
            },
            {
              id: "global",
              label: "Global (~/.aiden/skills)",
              description: `Available in all workspaces (~/.aiden/skills/${draft.name}/SKILL.md).`,
              payload: globalPayload,
            },
          ]
        : undefined;

      const details: AppProposalDetailRow[] = [
        { label: "Skill name", value: draft.name, monospace: true },
        { label: "Description", value: draft.description },
        ...(!scopeOptions
          ? [
              {
                label: "Target",
                value: `~/.aiden/skills/${draft.name}/SKILL.md`,
                monospace: true,
              },
            ]
          : []),
        {
          label: "Instructions",
          value: draft.instructions,
          monospace: true,
          multiline: true,
        },
      ];

      const warnings: string[] = [];
      for (const scope of scopeOptions
        ? (["workspace", "global"] as const)
        : (["global"] as const)) {
        if (await options.fileExists?.(scope, draft.name)) {
          warnings.push(
            scope === "workspace"
              ? `Replaces the skill "${draft.name}" already in this workspace.`
              : `Replaces the global skill "${draft.name}" already saved.`,
          );
        }
      }
      if (signal?.aborted) throw new Error("Skill proposal was cancelled.");

      const { view, ref } = await options.createProposal({
        chatId: options.chatId,
        workspaceId: options.workspaceId,
        kind: "skill.propose",
        title: `Save Skill: ${draft.name}`,
        summary: `Save "${draft.name}" and reload Aiden's skill catalog immediately.`,
        details,
        ...(warnings.length ? { warnings } : {}),
        payload:
          defaultScopeId === "workspace" && workspacePayload ? workspacePayload : globalPayload,
        ...(scopeOptions ? { scopeOptions, defaultScopeId } : {}),
        approveLabel: "Save Skill",
        remoteSupported: false,
      });
      if (signal?.aborted) throw new Error("Skill proposal was cancelled.");
      options.present(ref);
      return {
        content: [
          {
            type: "text",
            text: JSON.stringify({
              status: "proposal_shown",
              proposalId: view.id,
              name: draft.name,
              defaultScope: defaultScopeId,
            }),
          },
        ],
        details: null,
      };
    },
  };

  return declareOnDemandSummary(
    declarePiRuntimeReplay(tool, "never"),
    "Propose creating or updating a workspace or global Agent Skill (SKILL.md) with 1-click live reload.",
  );
}
