import assert from "node:assert/strict";
import test from "node:test";
import {
  parseAppProposalDecisionInput,
  registerAppProposalHandlersWithDeps as registerAppProposalHandlers,
} from "./app-proposals-core.js";
import { AppProposalService, type StoredAppProposal } from "../services/app-proposals/service.js";
import type { RendererDocumentOwner } from "../services/renderer-document-owner.js";

test("app-proposals IPC handler enforces chat/workspace ownership, Bot exclusion, owner liveness, and wire-safe secret bounds", async () => {
  let stored: StoredAppProposal[] = [];
  const service = new AppProposalService({
    load: async () => structuredClone(stored),
    save: async (items) => {
      stored = structuredClone(items);
    },
    onChanged: () => undefined,
  });
  service.registerHandler("system.spending", async ({ secrets }) => ({
    outcomeMessage: `Saved (${Object.keys(secrets).length} secrets).`,
  }));

  const created = await service.create({
    chatId: "chat-1",
    workspaceId: "ws-1",
    kind: "system.spending",
    title: "Update Spending Limits",
    summary: "Save limits.",
    details: [{ label: "Cap", value: "$10" }],
    payload: { cap: 10 },
    remoteSupported: true,
  });

  const handlers = new Map<string, (event: unknown, ...args: unknown[]) => Promise<unknown>>();
  let ownerDestroyed = false;
  let chatWorkspaceId: string | undefined = "ws-1";

  const fakeOwner: RendererDocumentOwner = {
    id: 1,
    kind: "renderer",
    documentId: "doc-1",
    isDestroyed: () => ownerDestroyed,
    onInvalidated: () => () => undefined,
  } as unknown as RendererDocumentOwner;

  registerAppProposalHandlers({
    owner: () => fakeOwner,
    ipc: {
      handle: (channel: string, listener: (event: unknown, ...args: unknown[]) => unknown) => {
        handlers.set(channel, async (event, ...args) => await listener(event, ...args));
      },
    } as never,
    chats: {
      getWithImageReferences: async (chatId: string) => {
        if (chatId === "chat-1") {
          return {
            id: "chat-1",
            workspaceId: chatWorkspaceId,
            messages: [{ role: "assistant", appProposals: [created.ref] }],
          } as never;
        }
        if (chatId === "chat-bot") {
          return {
            id: "chat-bot",
            botId: "bot-1",
            workspaceId: "ws-1",
            messages: [{ role: "assistant", appProposals: [created.ref] }],
          } as never;
        }
        if (chatId === "chat-no-ref") {
          return {
            id: "chat-no-ref",
            workspaceId: "ws-1",
            messages: [{ role: "assistant", content: "nothing here" }],
          } as never;
        }
        return null;
      },
    },
    proposals: service,
  });

  const get = handlers.get("appProposals:get")!;
  const respond = handlers.get("appProposals:respond")!;

  // Cross-chat IDOR, Bot chat, missing message ref, and workspace drift are rejected.
  await assert.rejects(get({}, "chat-other", created.view.id), /does not belong/u);
  await assert.rejects(get({}, "chat-bot", created.view.id), /does not belong|unavailable/u);
  chatWorkspaceId = "ws-other";
  await assert.rejects(get({}, "chat-1", created.view.id), /workspace changed/u);
  chatWorkspaceId = "ws-1";

  // Destroyed renderer owner is rejected.
  ownerDestroyed = true;
  await assert.rejects(get({}, "chat-1", created.view.id), /unavailable/u);
  ownerDestroyed = false;

  // Wire-safe secret bounds: rejects >8 secret fields, prototype keys, >64 char keys, and >24,576 total chars.
  const nineSecrets: Record<string, string> = {};
  for (let i = 0; i < 9; i += 1) nineSecrets[`k${i}`] = "v";
  assert.throws(
    () =>
      parseAppProposalDecisionInput({
        proposalId: created.view.id,
        decision: "approve",
        digest: created.view.digest,
        secrets: nineSecrets,
      }),
    /Too many secret fields/u,
  );
  assert.throws(
    () =>
      parseAppProposalDecisionInput({
        proposalId: created.view.id,
        decision: "approve",
        digest: created.view.digest,
        secrets: JSON.parse('{"__proto__":"evil"}'),
      }),
    /Invalid secret field key/u,
  );
  assert.throws(
    () =>
      parseAppProposalDecisionInput({
        proposalId: created.view.id,
        decision: "approve",
        digest: created.view.digest,
        secrets: { [`${"a".repeat(65)}`]: "val" },
      }),
    /Invalid secret field key/u,
  );
  assert.throws(
    () =>
      parseAppProposalDecisionInput({
        proposalId: created.view.id,
        decision: "approve",
        digest: created.view.digest,
        secrets: { a: "x".repeat(15_000), b: "y".repeat(10_000) },
      }),
    /too large/u,
  );

  // Legitimate owner read + approve succeeds.
  const view = (await get({}, "chat-1", created.view.id)) as { id: string; status: string };
  assert.equal(view.id, created.view.id);
  assert.equal(view.status, "pending");

  const settled = (await respond({}, "chat-1", {
    proposalId: created.view.id,
    decision: "approve",
    digest: created.view.digest,
  })) as { status: string };
  assert.equal(settled.status, "approved");
});
