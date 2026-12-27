import type { InlineVisualsMode } from "../../renderer/shared/appearance.js";
import type { ChatGenerationOwner } from "./chat-generation-owner.js";
import type {
  ChatStartParams,
  ScheduledMcpServerBinding,
  ScheduledTaskPermission,
} from "./types.js";

export interface ScheduledGenerationSurfaceInput {
  chatId: string;
  streamId: string;
  ownerId: string;
  workspaceId?: string;
  providerId: string;
  model: string;
  mode: ChatStartParams["mode"];
  prompt: string;
  permission: ScheduledTaskPermission;
  excludeToolNames: ReadonlySet<string>;
  allowMcpTools: boolean;
  mcpServerIds?: readonly string[];
  mcpServerBindings?: readonly ScheduledMcpServerBinding[];
  providerFingerprint?: string;
  /** The run answers in a chat that keeps its own model (a task posting into the chat it was made in). */
  keepChatModel?: boolean;
}

export function scheduledGenerationSurface(input: ScheduledGenerationSurfaceInput) {
  return {
    chatId: input.chatId,
    turnId: input.streamId,
    ownerId: input.ownerId,
    streamId: input.streamId,
    params: {
      chatId: input.chatId,
      workspaceId: input.workspaceId,
      providerId: input.providerId,
      model: input.model,
      mode: input.mode,
      messages: [{ role: "user" as const, content: input.prompt }],
    } satisfies ChatStartParams,
    options: {
      permission: input.permission,
      excludeToolNames: input.excludeToolNames,
      allowComputerUse: false as const,
      allowMcpTools: input.allowMcpTools,
      mcpServerIds: input.mcpServerIds,
      mcpServerBindings: input.mcpServerBindings,
      providerFingerprint: input.providerFingerprint,
      allowSubagents: false as const,
      usageSource: "scheduled" as const,
      // On its schedule, from a trigger or from Run now, Aiden started this turn, not the person.
      scheduledRun: true as const,
      turnId: input.streamId,
      ...(input.keepChatModel ? { keepChatModel: true as const } : {}),
    },
  };
}

export interface RemoteGenerationSurfaceInput {
  chatId: string;
  turnId: string;
  streamId: string;
  ownerId: string;
  workspaceId: string;
  providerId: string;
  model: string;
  thinkingLevel?: ChatStartParams["thinkingLevel"];
  botAudienceId?: string;
  excludeToolNames?: ReadonlySet<string>;
  /**
   * The device cannot answer a question prompt. The question tool stays
   * declared, so the chat's tool list matches its other turns, and the client
   * refuses its call (chat-turn-tool-policy.ts).
   */
  questionPromptsUnavailable?: boolean;
  /**
   * The surface has no approval channel of its own (an outside MCP app): the
   * turn gets recall-only memory instead of offering write tools it could
   * never approve.
   */
  approvalsUnavailable?: boolean;
  /**
   * The turn was sent by the lead chat that started this chat (Phase 5): its
   * approval cards and questions stay open 30 minutes, not 5.
   */
  leadChatTurn?: boolean;
  /** The Mac's Settings → Appearance choice; automatic when absent. */
  inlineVisuals?: InlineVisualsMode;
  onTurnAccepted(): void;
}

export function remoteGenerationSurface(input: RemoteGenerationSurfaceInput) {
  return {
    chatId: input.chatId,
    turnId: input.turnId,
    ownerId: input.ownerId,
    streamId: input.streamId,
    params: {
      chatId: input.chatId,
      workspaceId: input.workspaceId,
      providerId: input.providerId,
      model: input.model,
      ...(input.thinkingLevel ? { thinkingLevel: input.thinkingLevel } : {}),
      // Paired devices see each visual as its snapshot image.
      ...(input.inlineVisuals ? { inlineVisuals: input.inlineVisuals } : {}),
      messages: [],
    } satisfies ChatStartParams,
    options: {
      allowSubagents: true as const,
      // Computer Use stays declared so the chat's tool list matches its
      // desktop turns; the client refuses the call (chat-turn-tool-policy.ts).
      usageSource: "chat" as const,
      turnId: input.turnId,
      visualAudience: "remote" as const,
      ...(input.botAudienceId ? { botAudienceId: input.botAudienceId } : {}),
      ...(input.excludeToolNames ? { excludeToolNames: input.excludeToolNames } : {}),
      ...(input.questionPromptsUnavailable === true
        ? { questionPromptsUnavailable: true as const }
        : {}),
      ...(input.approvalsUnavailable === true ? { approvalsUnavailable: true as const } : {}),
      ...(input.leadChatTurn === true ? { leadChatTurn: true as const } : {}),
      onTurnAccepted: input.onTurnAccepted,
    },
  };
}

export function beginSurfaceGeneration<TLease>(
  beginChatTurn: (chatId: string, turnId: string, ownerId: string) => TLease | null,
  entry: { chatId: string; turnId: string; ownerId: string },
): TLease | null {
  return beginChatTurn(entry.chatId, entry.turnId, entry.ownerId);
}

export function startSurfaceGeneration<TOptions>(
  start: (
    streamId: string,
    params: ChatStartParams,
    owner: ChatGenerationOwner,
    options: TOptions,
  ) => Promise<boolean>,
  entry: { streamId: string; params: ChatStartParams; options: TOptions },
  owner: ChatGenerationOwner,
): Promise<boolean> {
  return start(entry.streamId, entry.params, owner, entry.options);
}
