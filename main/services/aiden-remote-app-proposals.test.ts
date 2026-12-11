import assert from "node:assert/strict";
import test from "node:test";
import { AppProposalService, type StoredAppProposal } from "./app-proposals/service.js";
import {
  createRemoteAppProposals,
  type RemoteAppProposalAuthority,
} from "./aiden-remote-app-proposals-core.js";

test("remoteAppProposals enforces auth, IDOR, workspace, host-only gate, secret scrubbing, and digest-pinned approval", async () => {
  let stored: StoredAppProposal[] = [];
  const proposals = new AppProposalService({
    load: async () => structuredClone(stored),
    save: async (items) => {
      stored = structuredClone(items);
    },
    onChanged: () => undefined,
  });

  let committedSecret: string | undefined;
  let shouldThrowSecret = false;
  proposals.registerHandler("system.web_search", async ({ secrets }) => {
    if (shouldThrowSecret) {
      throw new Error(`Upstream rejected ${secrets?.apiKey} at /Users/alice/secret.json`);
    }
    committedSecret = secrets?.apiKey;
    return { outcomeMessage: "Saved Web Search key." };
  });
  proposals.registerHandler("hook.propose", async () => ({
    outcomeMessage: "Should never run remotely.",
  }));

  const remoteCard = await proposals.create({
    chatId: "chat-1",
    workspaceId: "ws-1",
    kind: "system.web_search",
    title: "Configure Web Search",
    summary: "Save Brave Search API key.",
    details: [{ label: "Provider", value: "Brave" }],
    secretFields: [{ key: "apiKey", label: "Brave API Key", required: true }],
    payload: { providerId: "brave" },
    remoteSupported: true,
  });

  const hostOnlyCard = await proposals.create({
    chatId: "chat-1",
    workspaceId: "ws-1",
    kind: "hook.propose",
    title: "Add Global Hook",
    summary: "Host-only.",
    details: [{ label: "Command", value: "echo hi" }],
    payload: { command: "echo hi" },
    remoteSupported: false,
  });

  let enabled = true;
  let chatWorkspaceId: string | undefined = "ws-1";
  const bridge = createRemoteAppProposals({
    isRemoteControlsEnabled: async () => enabled,
    getChat: async (chatId) => {
      if (chatId === "chat-1") {
        return {
          id: "chat-1",
          workspaceId: chatWorkspaceId,
          messages: [{ role: "assistant", appProposals: [remoteCard.ref, hostOnlyCard.ref] }],
        };
      }
      if (chatId === "bot-chat") {
        return {
          id: "bot-chat",
          botId: "bot-1",
          workspaceId: "ws-1",
          messages: [{ role: "assistant", appProposals: [remoteCard.ref] }],
        };
      }
      return { id: chatId, workspaceId: "ws-1", messages: [] };
    },
    getProposal: (id) => proposals.get(id),
    respondProposal: (input, opts) => proposals.respond(input, opts),
  });

  const authority: RemoteAppProposalAuthority = {
    deviceId: "iphone-1",
    current: () => true,
    capabilities: new Set(["chat:read", "app-controls:read", "app-controls:respond"]),
    authorize: async () => undefined,
  };
  const readOnlyAuthority: RemoteAppProposalAuthority = {
    ...authority,
    capabilities: new Set(["chat:read", "app-controls:read"]),
  };

  // Cross-chat IDOR & Bot chats are rejected with 404.
  await assert.rejects(bridge.get(authority, "chat-other", remoteCard.view.id), /unavailable/u);
  await assert.rejects(bridge.get(authority, "bot-chat", remoteCard.view.id), /unavailable/u);

  // Strict workspace mismatch (even ws-1 vs undefined) is rejected.
  chatWorkspaceId = undefined;
  await assert.rejects(bridge.get(authority, "chat-1", remoteCard.view.id), /unavailable/u);
  chatWorkspaceId = "ws-1";

  // Read-only paired device cannot respond.
  await assert.rejects(
    bridge.respond(readOnlyAuthority, "chat-1", remoteCard.view.id, {
      decision: "approve",
      digest: remoteCard.view.digest,
    }),
    /permission to respond/u,
  );

  // Prototype-pollution secret key and unknown fields are rejected.
  await assert.rejects(
    bridge.respond(authority, "chat-1", remoteCard.view.id, {
      decision: "approve",
      digest: remoteCard.view.digest,
      secrets: JSON.parse('{"__proto__":"evil"}'),
    }),
    /Invalid secret field/u,
  );
  await assert.rejects(
    bridge.respond(authority, "chat-1", remoteCard.view.id, {
      decision: "approve",
      digest: remoteCard.view.digest,
      extra: true,
    }),
    /Unsupported decision field/u,
  );

  // Host-only proposal refuses remote approve with 403, but allows remote decline.
  await assert.rejects(
    bridge.respond(authority, "chat-1", hostOnlyCard.view.id, {
      decision: "approve",
      digest: hostOnlyCard.view.digest,
    }),
    /Finish this approval on your computer/u,
  );
  const declined = await bridge.respond(authority, "chat-1", hostOnlyCard.view.id, {
    decision: "decline",
    digest: hostOnlyCard.view.digest,
  });
  assert.equal(declined.status, "declined");

  // Handler error scrubs submitted secrets AND host paths.
  shouldThrowSecret = true;
  await assert.rejects(
    bridge.respond(authority, "chat-1", remoteCard.view.id, {
      decision: "approve",
      digest: remoteCard.view.digest,
      secrets: { apiKey: "bsa_live_secret_1234567890" },
    }),
    (err: unknown) => {
      const msg = err instanceof Error ? err.message : "";
      assert.equal(msg.includes("bsa_live_secret"), false);
      assert.equal(msg.includes("/Users/alice"), false);
      return true;
    },
  );
  shouldThrowSecret = false;

  // Remote-supported proposal approves cleanly with write-only secret.
  const approved = await bridge.respond(authority, "chat-1", remoteCard.view.id, {
    decision: "approve",
    digest: remoteCard.view.digest,
    secrets: { apiKey: "bsa_live_secret_1234567890" },
  });
  assert.equal(approved.status, "approved");
  assert.equal(committedSecret, "bsa_live_secret_1234567890");
  assert.equal(JSON.stringify(stored).includes("bsa_live_secret"), false);

  // Disabled paired controls refuses read with 403.
  enabled = false;
  await assert.rejects(bridge.get(authority, "chat-1", remoteCard.view.id), /Allow paired-device/u);
});
