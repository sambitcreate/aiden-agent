import { aidenAppGuidance, formatAidenReportProblemGuidance } from "./aiden-app-knowledge.js";
// System prompt assembly for chat generations and for ambient context
// estimates (context meter). Kept free of llm-client so services that only
// need the static prompt do not import the generation pipeline.

import { BROWSER_AGENT_GUIDANCE } from "./browser-tools.js";
import { COMPUTER_USE_AGENT_GUIDANCE } from "./computer-use/tool.js";
import { DEVICE_AGENT_GUIDANCE } from "./devices/device-tools.js";
import { PI_CHAT_SYSTEM_PROMPT } from "./response-format-guidance.js";
import { formatAvailableSkills, type SkillRegistrySnapshot } from "./skill-registry.js";
import { SUBAGENT_PARENT_SECURITY_GUIDANCE } from "./subagents/role-catalog.js";
import type { WorkspacePermission } from "./types.js";

export type ChatSystemPromptPermission = WorkspacePermission | "read-only";

/** When the agent should follow a pull request on its own, without the person typing /follow. */
export const FOLLOW_PULL_REQUEST_GUIDANCE =
  " When the user asks you to finish, see through or merge work that lives in a pull request, load and call follow_pull_request after you open or push to it, then end your answer: Aiden tells you about failed checks, conflicts, review comments and passing checks, so do not poll GitHub or wait in a loop.";

export async function buildSystemPrompt(
  ...args: Parameters<typeof buildSystemPromptWithSections>
): Promise<string> {
  return (await buildSystemPromptWithSections(...args)).systemPrompt;
}

/** The chat prompt plus the parts of it the context breakdown reports separately. */
export interface ChatSystemPromptWithSections {
  systemPrompt: string;
  /** The skills listing exactly as appended, when present. */
  sections: { skills?: string };
}

export async function buildSystemPromptWithSections(
  folderPath: string | undefined,
  branch: string | undefined,
  permission: ChatSystemPromptPermission,
  subagentsAvailable: boolean,
  skillsAvailable = true,
  skillSnapshot?: SkillRegistrySnapshot,
  availableToolNames?: ReadonlySet<string>,
  /** The folder is the hidden one behind a "No workspace" chat, not a user project. */
  noWorkspace = false,
  options?: { bot?: boolean },
): Promise<ChatSystemPromptWithSections> {
  const bot = options?.bot === true;
  const reportProblemOnDemand = !bot && permission !== "none" && Boolean(folderPath);
  const base =
    PI_CHAT_SYSTEM_PROMPT +
    (availableToolNames?.has("aiden_help")
      ? `\n\n${aidenAppGuidance(availableToolNames, { reportProblemOnDemand, bot })}`
      : availableToolNames?.has("aiden_report_problem")
        ? `\n\n${formatAidenReportProblemGuidance({ onDemand: reportProblemOnDemand, bot })}`
        : "");
  const skillsText =
    skillsAvailable && skillSnapshot
      ? formatAvailableSkills(skillSnapshot, availableToolNames, permission !== "none")
      : undefined;
  const skillsSuffix = skillsText ? `\n\n${skillsText}` : "";
  const browserSuffix = availableToolNames?.has("browser_open")
    ? `\n\n${BROWSER_AGENT_GUIDANCE}`
    : "";
  const deviceSuffix = availableToolNames?.has("device_open") ? `\n\n${DEVICE_AGENT_GUIDANCE}` : "";
  const computerUseSuffix = availableToolNames?.has("computer_use")
    ? `\n\n${COMPUTER_USE_AGENT_GUIDANCE}`
    : "";
  const sections = skillsSuffix ? { skills: skillsSuffix } : {};
  if (!folderPath || permission === "none") {
    return {
      systemPrompt: `${base} Call the available tools when they help answer the user's request.${skillsSuffix}${browserSuffix}${deviceSuffix}${computerUseSuffix}`,
      sections,
    };
  }
  const git = branch ? ` It is a git repository on branch \`${branch}\`.` : "";
  const capability =
    permission === "read-only"
      ? "You have tools to read, search, and list files in this folder. You cannot edit files or run commands. "
      : "You have tools to read, search, list, and edit files and to run shell commands in this folder. ";
  const workflow =
    permission === "read-only"
      ? "All file paths are relative to this folder. If the request requires a mutation, explain that this scheduled run is read-only."
      : "All file paths are relative to this folder. Prefer editing existing files over creating new ones, read a file before editing it, and keep changes surgical. ";
  const followThrough =
    permission !== "read-only" && availableToolNames?.has("follow_pull_request")
      ? FOLLOW_PULL_REQUEST_GUIDANCE
      : "";
  const delegation = subagentsAvailable
    ? ` Use the subagent tool for independent bounded investigation, comparison, planning, or fresh review—not trivial work—and always reconcile its ordered results yourself. ${SUBAGENT_PARENT_SECURITY_GUIDANCE}`
    : "";
  const permissionText =
    permission === "ask"
      ? "The user must approve each file write and shell command before it runs."
      : permission === "full"
        ? "You may make changes and run commands directly."
        : "";
  const workspaceContext =
    `You are working inside the folder: ${folderPath}.${git}` +
    (noWorkspace
      ? " This chat has no project: the folder is a private one Aiden made for this chat alone, so use it freely for downloads, clones and scratch files."
      : "");
  // Keep global static guidance ahead of workspace-specific folder/branch/skills
  // so chats across different workspaces share the longest possible KV-cached prefix.
  const systemPrompt =
    `${base}\n\n` +
    capability +
    workflow +
    permissionText +
    followThrough +
    delegation +
    browserSuffix +
    deviceSuffix +
    computerUseSuffix +
    `\n\n${workspaceContext}` +
    skillsSuffix;
  return { systemPrompt, sections };
}
