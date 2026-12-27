// Wave 4.1 & 4.2: Chat ↔ Bot Bridge & Bot Creation tool (`aiden_bots`).
//
// Lets attended desktop chats list, inspect, pause (narrowing), resume (explicit-only),
// message (explicit-only + RunTaint + non-owner chat-bridge prefix), propose creating a
// new Bot via a digest-pinned 1-click card (defaulting to Custom minimal access, only
// offering Full access when the Full Access notice was already accepted), and propose
// granting an eligible MCP server to a Custom-access Bot (with destination pinning).

import type { AgentTool } from "@earendil-works/pi-agent-core";
import { Type } from "typebox";
import { declarePiRuntimeReplay } from "./pi-runtime-tool.js";
import { declareOnDemandSummary } from "./on-demand-tools.js";
import {
  BOT_AVATAR_COLORS,
  BOT_AVATAR_SHAPES,
  type BotAvatarColor,
  type BotAvatarShape,
} from "../../renderer/shared/bots.js";
import {
  botAccessSummaries,
  botFullComputerLabel,
} from "../../renderer/shared/bot-capabilities.js";
import type { ChatWorkspacePrivilege } from "./chat-manage-tool.js";
import type {
  AppProposalDetailRow,
  AppProposalRef,
  AppProposalView,
} from "../../renderer/shared/app-proposals.js";
import { computeProposalDigest, type CreateAppProposalInput } from "./app-proposals/service.js";

export const AIDEN_BOTS_TOOL_NAME = "aiden_bots";

export type BotBridgeApprovalClass = false | "explicit";

export function botBridgeRequiresApproval(args: unknown): BotBridgeApprovalClass {
  if (!args || typeof args !== "object" || Array.isArray(args)) return false;
  const action = (args as { action?: unknown }).action;
  if (action === "message" || action === "resume") return "explicit";
  return false;
}

export interface BotBridgeSummary {
  id: string;
  name: string;
  description?: string;
  paused: boolean;
  accessSummary?: string;
}

export interface BotBridgeDetail extends BotBridgeSummary {
  instructionsExcerpt: string;
  routineCount: number;
  accessMode: "full" | "custom";
}

export interface BotMcpGrantCandidate {
  id: string;
  name: string;
  transport: "http" | "stdio";
  url?: string;
  command?: string;
  args?: string[];
  env?: Record<string, string>;
  headers?: Record<string, string>;
}

export interface BotBridgePort {
  listBots(signal?: AbortSignal): Promise<BotBridgeSummary[]>;
  inspectBot(
    botId: string,
    options?: { includeRoutines?: boolean; signal?: AbortSignal },
  ): Promise<BotBridgeDetail | undefined>;
  sendMessage(
    botId: string,
    text: string,
    signal?: AbortSignal,
  ): Promise<{ botId: string; submissionId: string; queued: boolean }>;
  pauseBot(botId: string, signal?: AbortSignal): Promise<{ botId: string; paused: true }>;
  resumeBot(botId: string, signal?: AbortSignal): Promise<{ botId: string; paused: false }>;
  canOfferFullAccess?(signal?: AbortSignal): Promise<boolean>;
  getEligibleMcpServer(
    serverId: string,
    signal?: AbortSignal,
  ): Promise<BotMcpGrantCandidate | undefined>;
}

const VALID_SHAPES = new Set<string>(BOT_AVATAR_SHAPES);
const VALID_COLORS = new Set<string>(BOT_AVATAR_COLORS);

const AIDEN_BOTS_PARAMETERS = Type.Object(
  {
    action: Type.Union([
      Type.Literal("list"),
      Type.Literal("inspect"),
      Type.Literal("message"),
      Type.Literal("pause"),
      Type.Literal("resume"),
      Type.Literal("propose_create"),
      Type.Literal("propose_mcp_grant"),
    ]),
    botId: Type.Optional(Type.String({ minLength: 1, maxLength: 128 })),
    text: Type.Optional(Type.String({ minLength: 1, maxLength: 4000 })),
    name: Type.Optional(Type.String({ minLength: 1, maxLength: 80 })),
    description: Type.Optional(Type.String({ maxLength: 240 })),
    instructions: Type.Optional(Type.String({ minLength: 1, maxLength: 8000 })),
    avatarShape: Type.Optional(Type.String({ minLength: 1, maxLength: 32 })),
    avatarColor: Type.Optional(Type.String({ minLength: 1, maxLength: 32 })),
    enableWebSearch: Type.Optional(Type.Boolean()),
    enableShell: Type.Optional(Type.Boolean()),
    mcpServerId: Type.Optional(Type.String({ minLength: 1, maxLength: 128 })),
  },
  { additionalProperties: false },
);

function jsonResult(value: unknown, outside = false) {
  return {
    content: [{ type: "text" as const, text: JSON.stringify(value) }],
    details: outside ? ({ outside: true } as const) : null,
  };
}

export function createAidenBotsTool(options: {
  chatId: string;
  workspaceId?: string;
  callerPrivilege?: ChatWorkspacePrivilege;
  port: BotBridgePort;
  createProposal(
    input: CreateAppProposalInput,
  ): Promise<{ view: AppProposalView; ref: AppProposalRef }>;
  canPresent?(): void;
  present(ref: AppProposalRef): void;
}): AgentTool {
  const callerPrivilege: ChatWorkspacePrivilege = options.callerPrivilege ?? "ask";

  const requireInteractiveControl = (action: string) => {
    if (callerPrivilege === "none") {
      throw new Error(
        `Action "${action}" on Bots is unavailable from a read-only or no-access chat.`,
      );
    }
  };

  const tool: AgentTool = {
    name: AIDEN_BOTS_TOOL_NAME,
    label: "Manage Aiden Bots",
    description:
      "List, inspect, pause, resume (explicit approval), or send a message to Aiden Bots (explicit approval); or propose creating a new Bot (defaults to safe Custom minimal access via a 1-click card) or granting an MCP connection to a Custom-access Bot.",
    parameters: AIDEN_BOTS_PARAMETERS,
    execute: async (_id, rawArgs, signal) => {
      if (signal?.aborted) throw new Error("Bot management request was cancelled.");
      const args = rawArgs as {
        action: string;
        botId?: string;
        text?: string;
        name?: string;
        description?: string;
        instructions?: string;
        avatarShape?: string;
        avatarColor?: string;
        enableWebSearch?: boolean;
        enableShell?: boolean;
        mcpServerId?: string;
      };

      switch (args.action) {
        case "list": {
          return jsonResult({ bots: await options.port.listBots(signal) });
        }
        case "inspect": {
          if (!args.botId) throw new Error("Provide botId to inspect a Bot.");
          const detail = await options.port.inspectBot(args.botId, {
            includeRoutines: true,
            signal,
          });
          if (!detail) throw new Error(`Bot "${args.botId}" was not found.`);
          return jsonResult({ bot: detail });
        }
        case "message": {
          requireInteractiveControl("message");
          if (!args.botId) throw new Error("Provide botId to message a Bot.");
          const text = args.text?.trim();
          if (!text) throw new Error("Provide a non-empty message text.");
          const sent = await options.port.sendMessage(args.botId, text, signal);
          return jsonResult(sent, true);
        }
        case "pause": {
          requireInteractiveControl("pause");
          if (!args.botId) throw new Error("Provide botId to pause a Bot.");
          return jsonResult(await options.port.pauseBot(args.botId, signal));
        }
        case "resume": {
          requireInteractiveControl("resume");
          if (!args.botId) throw new Error("Provide botId to resume a Bot.");
          return jsonResult(await options.port.resumeBot(args.botId, signal));
        }
        case "propose_create": {
          options.canPresent?.();
          const name = args.name?.trim();
          const instructions = args.instructions?.trim();
          if (!name) throw new Error("Provide a name for the new Bot.");
          if (!instructions) throw new Error("Provide instructions for the new Bot.");

          const shape: BotAvatarShape =
            args.avatarShape && VALID_SHAPES.has(args.avatarShape)
              ? (args.avatarShape as BotAvatarShape)
              : "orb";
          const color: BotAvatarColor =
            args.avatarColor && VALID_COLORS.has(args.avatarColor)
              ? (args.avatarColor as BotAvatarColor)
              : "sky";

          const basePayload = {
            name,
            ...(args.description?.trim() ? { description: args.description.trim() } : {}),
            instructions,
            avatar: { version: 1 as const, shape, color },
            enableWebSearch: args.enableWebSearch === true,
            enableShell: args.enableShell === true,
          };

          const customPayload = { ...basePayload, accessMode: "custom" as const };
          const fullPayload = { ...basePayload, accessMode: "full" as const };
          const allowFullOption = options.port.canOfferFullAccess
            ? await options.port.canOfferFullAccess(signal)
            : false;
          if (signal?.aborted) throw new Error("Bot management request was cancelled.");

          const capabilitiesLabel = [
            "Bot home folder",
            ...(basePayload.enableWebSearch ? ["Web search"] : []),
            ...(basePayload.enableShell ? ["Shell"] : []),
          ].join(", ");

          const details: AppProposalDetailRow[] = [
            { label: "Name", value: name },
            ...(basePayload.description
              ? [{ label: "Description", value: basePayload.description }]
              : []),
            { label: "Requested access", value: capabilitiesLabel },
            {
              label: "Instructions",
              value: instructions,
              multiline: instructions.includes("\n") || instructions.length > 60,
            },
          ];

          const summaries = botAccessSummaries(process.platform);
          const scopeOptions = allowFullOption
            ? [
                {
                  id: "custom",
                  label: "Minimal custom access",
                  description: `Only ${capabilitiesLabel}.`,
                  payload: customPayload,
                },
                {
                  id: "full",
                  label: botFullComputerLabel(process.platform),
                  description: summaries.full,
                  payload: fullPayload,
                },
              ]
            : undefined;

          const { view, ref } = await options.createProposal({
            chatId: options.chatId,
            workspaceId: options.workspaceId,
            kind: "bot.create",
            title: `Create Bot: ${name}`,
            summary: `Create a new durable Bot "${name}" with the selected access scope.`,
            details,
            payload: customPayload,
            ...(scopeOptions ? { scopeOptions, defaultScopeId: "custom" } : {}),
            approveLabel: "Create Bot",
            remoteSupported: false,
          });
          if (signal?.aborted) throw new Error("Bot management request was cancelled.");
          options.present(ref);
          return jsonResult({ status: "proposal_shown", proposalId: view.id, name });
        }
        case "propose_mcp_grant": {
          if (!args.botId) throw new Error("Provide botId.");
          if (!args.mcpServerId) throw new Error("Provide mcpServerId to grant to the Bot.");
          options.canPresent?.();
          const [bot, server] = await Promise.all([
            options.port.inspectBot(args.botId, { includeRoutines: false, signal }),
            options.port.getEligibleMcpServer(args.mcpServerId, signal),
          ]);
          if (signal?.aborted) throw new Error("Bot management request was cancelled.");
          if (!bot) throw new Error(`Bot "${args.botId}" was not found.`);
          if (!server) {
            throw new Error(
              `MCP server "${args.mcpServerId}" was not found or is not eligible/enabled for Bots.`,
            );
          }
          if (bot.accessMode === "full") {
            return jsonResult({
              status: "already_covered",
              message: `"${bot.name}" already has Full access and can use all enabled MCP servers.`,
            });
          }
          const { view, ref } = await options.createProposal({
            chatId: options.chatId,
            workspaceId: options.workspaceId,
            kind: "bot.mcp_grant",
            title: `Grant ${server.name} to ${bot.name}`,
            summary: `Allow Bot "${bot.name}" to use MCP server "${server.name}".`,
            details: [
              { label: "Bot", value: bot.name },
              { label: "MCP server", value: server.name },
              { label: "Server ID", value: server.id, monospace: true },
              { label: "Transport", value: server.transport },
            ],
            payload: {
              botId: bot.id,
              mcpServerId: server.id,
              expectedTransport: server.transport,
              ...(server.url ? { expectedUrl: server.url } : {}),
              ...(server.command ? { expectedCommand: server.command } : {}),
              ...(server.args ? { expectedArgs: server.args } : {}),
              expectedEnvDigest: computeProposalDigest("bot.mcp_grant", server.env ?? {}),
              expectedHeadersDigest: computeProposalDigest("bot.mcp_grant", server.headers ?? {}),
            },
            approveLabel: "Grant Access",
            remoteSupported: false,
          });
          if (signal?.aborted) throw new Error("Bot management request was cancelled.");
          options.present(ref);
          return jsonResult({ status: "proposal_shown", proposalId: view.id });
        }
        default:
          throw new Error("Unsupported aiden_bots action.");
      }
    },
  };

  return declareOnDemandSummary(
    declarePiRuntimeReplay(tool, "never"),
    "List, inspect, pause, resume, message, or propose creating Aiden Bots and granting MCP access.",
  );
}
