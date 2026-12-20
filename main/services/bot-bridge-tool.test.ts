import assert from "node:assert/strict";
import test from "node:test";
import { AppProposalService, type StoredAppProposal } from "./app-proposals/service.js";
import { botBridgeRequiresApproval, createAidenBotsTool } from "./bot-bridge-tool.js";
import { botRunStartedByOwner } from "./bot-runtime/bot-owner-request.js";
import {
  botIngressAllowsTool,
  botRunUnattended,
  botTurnAttended,
  botTurnOf,
} from "./bot-runtime/bot-tool-policy.js";
import { botMemoryAllowed } from "./bot-memory/tool.js";
import { BOT_PEER_TOOL } from "./bot-peers/tool.js";
import { botMessageChainOf, botMessageTurnOf } from "../../renderer/shared/bot-messages.js";
import type { AppProposalRef } from "../../renderer/shared/app-proposals.js";

test("aiden_bots enforces explicit approval, privilege guard, non-owner bridge prefix, and notice-gated full access", async () => {
  assert.equal(botBridgeRequiresApproval({ action: "list" }), false);
  assert.equal(botBridgeRequiresApproval({ action: "pause" }), false);
  assert.equal(botBridgeRequiresApproval({ action: "message" }), "explicit");
  assert.equal(botBridgeRequiresApproval({ action: "resume" }), "explicit");
  // Bridged chat messages execute strictly as unattended non-owner turns with full withholding and hop limits.
  const bridgeId = "chat-bridge:chat-1:00112233-4455-4677-8899-aabbccddeeff";
  assert.equal(botRunStartedByOwner([bridgeId]), false);
  assert.equal(botTurnOf(bridgeId).chatBridge, true);
  assert.equal(botRunUnattended([bridgeId]), true);
  assert.equal(botTurnAttended([bridgeId]), false);
  assert.deepEqual(botMessageTurnOf(bridgeId), { kind: "unattended" });
  assert.equal(botMessageChainOf([bridgeId]).canSend, false);
  assert.equal(botMemoryAllowed([bridgeId]), false);
  for (const withheld of [
    "ask_user_question",
    "propose_skill",
    "propose_plan",
    "plan_step",
    "bot_list_rules",
    "aiden_usage",
    "wake_up",
    "message_bot",
    BOT_PEER_TOOL,
  ]) {
    assert.equal(botIngressAllowsTool(withheld, [bridgeId]), false, `${withheld} must be withheld`);
  }

  let stored: StoredAppProposal[] = [];
  const proposals = new AppProposalService({
    load: async () => structuredClone(stored),
    save: async (items) => {
      stored = structuredClone(items);
    },
    onChanged: () => undefined,
  });
  const presented: AppProposalRef[] = [];
  const paused: string[] = [];

  const port = {
    listBots: async () => [{ id: "bot-1", name: "Researcher", paused: false }],
    inspectBot: async (id: string) =>
      id === "bot-1"
        ? {
            id: "bot-1",
            name: "Researcher",
            paused: false,
            instructionsExcerpt: "Summarize papers",
            routineCount: 1,
            accessMode: "custom" as const,
          }
        : undefined,
    sendMessage: async (botId: string) => ({ botId, submissionId: "sub-1", queued: true }),
    pauseBot: async (botId: string) => {
      paused.push(botId);
      return { botId, paused: true as const };
    },
    resumeBot: async (botId: string) => ({ botId, paused: false as const }),
    canOfferFullAccess: async () => false,
    getEligibleMcpServer: async (id: string) =>
      id === "mcp-linear"
        ? {
            id: "mcp-linear",
            name: "Linear",
            transport: "http" as const,
            url: "https://mcp.linear.app/mcp",
          }
        : undefined,
  };

  // No-access / read-only chat cannot pause, resume, or message Bots.
  const noAccessTool = createAidenBotsTool({
    chatId: "chat-1",
    workspaceId: "ws-1",
    callerPrivilege: "none",
    createProposal: (input) => proposals.create(input),
    present: (ref) => presented.push(ref),
    port,
  });
  await assert.rejects(
    noAccessTool.execute(
      "b-ro",
      { action: "message", botId: "bot-1", text: "hi" },
      undefined,
      undefined,
    ),
    /unavailable from a read-only/u,
  );

  const tool = createAidenBotsTool({
    chatId: "chat-1",
    workspaceId: "ws-1",
    callerPrivilege: "ask",
    createProposal: (input) => proposals.create(input),
    present: (ref) => presented.push(ref),
    port,
  });

  // Pause runs directly (narrowing).
  await tool.execute("b1", { action: "pause", botId: "bot-1" }, undefined, undefined);
  assert.deepEqual(paused, ["bot-1"]);

  // Message returns details.outside === true for RunTaint propagation.
  const msgRes = await tool.execute(
    "b2",
    { action: "message", botId: "bot-1", text: "Check latest arXiv" },
    undefined,
    undefined,
  );
  assert.deepEqual(msgRes.details, { outside: true });

  // When Full Access notice is not accepted, propose_create offers only custom minimal access (no Full scope).
  const createOut = JSON.parse(
    (
      (
        await tool.execute(
          "b3",
          {
            action: "propose_create",
            name: "Triage Helper",
            instructions: "Watch incoming issues.",
            enableWebSearch: true,
          },
          undefined,
          undefined,
        )
      ).content[0] as { text: string }
    ).text,
  );
  const view = await proposals.get(createOut.proposalId);
  assert.equal(view?.kind, "bot.create");
  assert.equal(view?.scopeOptions, undefined);
  assert.equal(view?.remoteSupported, false);

  // Granting an MCP to a custom Bot creates a destination-pinned bot.mcp_grant proposal card.
  const grantOut = JSON.parse(
    (
      (
        await tool.execute(
          "b4",
          { action: "propose_mcp_grant", botId: "bot-1", mcpServerId: "mcp-linear" },
          undefined,
          undefined,
        )
      ).content[0] as { text: string }
    ).text,
  );
  const grantView = await proposals.get(grantOut.proposalId);
  assert.equal(grantView?.kind, "bot.mcp_grant");
  assert.equal(grantView?.remoteSupported, false);
  assert.equal(presented.length, 2);
});
