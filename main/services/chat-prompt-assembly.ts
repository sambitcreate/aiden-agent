// The per-request system prompt and tool list of a desktop chat generation,
// from the chat's base prompt and admitted tools. llm-client builds every
// generation's head through these functions, and the prompt-prefix harness
// builds its requests through the same ones, so a change that moves a byte
// of the prefix between turns shows up in the harness the way it would on
// the wire.
//
// Everything here is synchronous and side-effect free apart from the base
// prompt, which reads the skill listing it is given.

import type { AgentMessage, AgentTool } from "@earendil-works/pi-agent-core";
import type { BotDefinition } from "../../renderer/shared/bots.js";
import {
  applyCustomModelToolPolicy,
  type CustomModelOptions,
} from "../../renderer/shared/custom-model-options.js";
import type { BotManagedWorkspaceResolution } from "./bot-managed-workspace-core.js";
import {
  withBotRuntimeInstructions,
  type BotWorkspacePromptAuthority,
} from "./bot-system-prompt.js";
import {
  buildSystemPromptWithSections,
  type ChatSystemPromptPermission,
} from "./chat-system-prompt.js";
import { MEMORY_EXTENSION_ID } from "./memory-context.js";
import {
  createOnDemandTools,
  hasOnDemandLoadNotes,
  type OnDemandTools,
} from "./on-demand-tools.js";
import {
  extensionSkillsPrompt,
  extensionVolatileSystemPrompt,
  resolvePiAgentRuntimeContributionSnapshot,
  type PiAgentRuntimeExtension,
  type PiRuntimeContributionSnapshot,
} from "./pi-agent-runtime-harness.js";
import type { AgentHarnessResources } from "./pi-legacy-harness.js";
import { isPiCodemodeCallable, partitionPiCodemodeTools } from "./pi-runtime-tool.js";
import { stableHeadOf } from "./prompt-cache-breakpoints.js";
import type { SkillRegistrySnapshot } from "./skill-registry.js";

export interface WorkspaceChatBasePromptInput {
  folderPath: string | undefined;
  branch: string | undefined;
  permission: ChatSystemPromptPermission;
  skillSnapshot?: SkillRegistrySnapshot;
  /** The chat's tools with runtime extension tools added, which decide the guidance sections. */
  tools: readonly Pick<AgentTool, "name">[];
  noWorkspace?: boolean;
}

/** The base prompt of an ordinary workspace chat, and the skills listing inside it. */
export async function buildWorkspaceChatBasePrompt(
  input: WorkspaceChatBasePromptInput,
): Promise<{ systemPrompt: string; skills?: string }> {
  const toolNames = new Set(input.tools.map((tool) => tool.name));
  const { systemPrompt, sections } = await buildSystemPromptWithSections(
    input.folderPath,
    input.branch,
    input.permission,
    toolNames.has("subagent"),
    true,
    input.skillSnapshot,
    toolNames,
    input.noWorkspace ?? false,
  );
  return { systemPrompt, ...(sections.skills ? { skills: sections.skills } : {}) };
}

/** What a Bot chat's runtime contract is built from. */
export interface ChatPromptBot {
  definition: BotDefinition;
  workspace: BotManagedWorkspaceResolution;
  fileAuthority: BotWorkspacePromptAuthority;
}

export interface ChatPromptAssemblyInput {
  /** The mode's base prompt: workspace, Assistant, or automation. */
  basePrompt: string;
  /** The skills listing inside `basePrompt`, for the context meter. */
  baseSkills?: string;
  /**
   * Set for a Bot chat: its runtime contract follows the base prompt, and its
   * tools are all declared up front, whatever `allowOnDemandTools` says.
   */
  bot?: ChatPromptBot;
  /** The chat's admitted tools, before extension contributions. */
  tools: readonly AgentTool[];
  resources: AgentHarnessResources;
  extensions: readonly PiAgentRuntimeExtension[];
  extensionRevision?: number;
  modelOptions?: CustomModelOptions;
  /** Workspace chats with codemode declare rarely used tools only once the model loads them. Ignored for a Bot chat. */
  allowOnDemandTools: boolean;
}

export interface ChatPromptAssembly {
  basePrompt: string;
  /** `basePrompt` plus the Bot contract, before extension contributions. */
  botPrompt: string;
  /** Extension contributions with the model's tool policy applied. */
  contributions: PiRuntimeContributionSnapshot;
  /** The prompt the transcript head carries. */
  systemPrompt: string;
  /**
   * `systemPrompt` before its frozen-state tail (memory and canvas), which
   * gets its own cache breakpoint; undefined when the prompt has no tail.
   */
  stableHead: string | undefined;
  /** What each prompt part adds, for the context meter's per-category breakdown. */
  promptSections: { skills: string; memory: string; "bot-instructions": string };
  /** Tools the provider sees declared, before on-demand tools are held back. */
  declared: AgentTool[];
  /** MCP tools a script reaches through codemode instead of a declaration. */
  deferredTools: AgentTool[];
  onDemandTools?: OnDemandTools;
  /** Held-back tools a script can still call. */
  onDemandCallable: AgentTool[];
  /** The tools a run over `history` (the chat so far) can execute. */
  toolsFor(
    history: readonly AgentMessage[],
    preload?: readonly string[],
    declaredBefore?: readonly string[],
  ): AgentTool[];
  /**
   * The tools the transcript head declares, fixed for the chat. Tools loaded
   * since are declared by the system messages the journal kept, after the head.
   */
  headTools: AgentTool[];
}

export function assembleChatPrompt(input: ChatPromptAssemblyInput): ChatPromptAssembly {
  const { bot } = input;
  const botPrompt = bot
    ? withBotRuntimeInstructions(input.basePrompt, bot.definition, bot.workspace, bot.fileAuthority)
    : input.basePrompt;
  const initialResolved = resolvePiAgentRuntimeContributionSnapshot(
    botPrompt,
    input.tools,
    input.resources,
    input.extensions,
    input.extensionRevision ?? 0,
  );
  const initialContributions = applyCustomModelToolPolicy(initialResolved, input.modelOptions);
  // Freeze only the already-admitted MCP inventory. The provider sees the
  // discovery/script tools; nested calls still use the ordinary host gates.
  const initialPartition = partitionPiCodemodeTools(initialContributions.tools);
  const initialOnDemand =
    !bot &&
    input.allowOnDemandTools &&
    initialPartition.declared.some((tool) => tool.name === "codemode")
      ? createOnDemandTools(initialPartition.declared)
      : undefined;
  // When on-demand loading actually activates (post-policy), omit eager
  // `extension.systemPrompt` for any extension whose tools are all deferred
  // behind `load_tools` and deliver their instructions via `onDemandLoadNotes`
  // (e.g. todo, advisor), keeping `volatileSystemPrompt` (e.g. memory) intact.
  const deferredNames = initialOnDemand
    ? new Set(initialOnDemand.onDemand.map((tool) => tool.name))
    : undefined;
  let strippedAnyExtensionPrompt = false;
  const effectiveExtensions = deferredNames
    ? input.extensions.map((extension) => {
        const extTools = extension.tools ?? [];
        if (
          extension.systemPrompt &&
          extTools.length > 0 &&
          extTools.every((tool) => deferredNames.has(tool.name) && hasOnDemandLoadNotes(tool))
        ) {
          strippedAnyExtensionPrompt = true;
          const { systemPrompt: _deferredGuidance, ...rest } = extension;
          return rest;
        }
        return extension;
      })
    : input.extensions;
  const resolved = strippedAnyExtensionPrompt
    ? resolvePiAgentRuntimeContributionSnapshot(
        botPrompt,
        input.tools,
        input.resources,
        effectiveExtensions,
        input.extensionRevision ?? 0,
      )
    : initialResolved;
  const contributions = strippedAnyExtensionPrompt
    ? applyCustomModelToolPolicy(resolved, input.modelOptions)
    : initialContributions;
  const promptSections = {
    skills: (input.baseSkills ?? "") + extensionSkillsPrompt(resolved.extensions),
    memory:
      resolved.extensions
        .find((extension) => extension.id === MEMORY_EXTENSION_ID)
        ?.volatileSystemPrompt?.trim() ?? "",
    "bot-instructions": botPrompt.slice(input.basePrompt.length),
  };
  const { declared, deferred: deferredTools } = strippedAnyExtensionPrompt
    ? partitionPiCodemodeTools(contributions.tools)
    : initialPartition;
  const onDemandTools = strippedAnyExtensionPrompt
    ? !bot && input.allowOnDemandTools && declared.some((tool) => tool.name === "codemode")
      ? createOnDemandTools(declared)
      : undefined
    : initialOnDemand;
  // Held-back tools a script can call join the callable inventory the way
  // late MCP tools do, so loading one later never collides with the frozen deferred set.
  const onDemandCallable =
    onDemandTools?.onDemand.filter((tool) => isPiCodemodeCallable(tool)) ?? [];
  return {
    basePrompt: input.basePrompt,
    botPrompt,
    contributions,
    systemPrompt: contributions.systemPrompt,
    stableHead: stableHeadOf(
      contributions.systemPrompt,
      extensionVolatileSystemPrompt(contributions.extensions),
    ),
    promptSections,
    declared,
    deferredTools,
    ...(onDemandTools ? { onDemandTools } : {}),
    onDemandCallable,
    // Tools this chat already loaded, called or was given stay callable from the start.
    toolsFor: (history, preload, declaredBefore) =>
      onDemandTools ? onDemandTools.initialTools(history, preload, declaredBefore) : declared,
    headTools: onDemandTools ? [...onDemandTools.headTools] : declared,
  };
}
