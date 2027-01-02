import assert from "node:assert/strict";
import test from "node:test";
import { AppProposalService, type StoredAppProposal } from "./app-proposals/service.js";
import { webSearchProposalUsesCustomEndpoint } from "./app-proposals/web-search-remote-policy.js";
import {
  createRemoteAppProposals,
  sanitizeProposalViewForRemote,
  type RemoteAppProposalAuthority,
} from "./aiden-remote-app-proposals-core.js";
import type { AidenRemoteCapability } from "./aiden-remote-protocol.js";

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
    capabilities: new Set([
      "chat:read",
      "chat:write",
      "workspace:manage",
      "app-controls:read",
      "app-proposals:read",
      "app-controls:respond",
    ]),
    authorize: async () => undefined,
  };
  const readOnlyAuthority: RemoteAppProposalAuthority = {
    ...authority,
    capabilities: new Set(["chat:read", "app-controls:read", "app-proposals:read"]),
  };
  const noWorkspaceManageAuthority: RemoteAppProposalAuthority = {
    ...authority,
    capabilities: new Set([
      "chat:read",
      "chat:write",
      "app-controls:read",
      "app-proposals:read",
      "app-controls:respond",
    ]),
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

  // Device missing required workspace:manage capability cannot approve system.web_search.
  await assert.rejects(
    bridge.respond(noWorkspaceManageAuthority, "chat-1", remoteCard.view.id, {
      decision: "approve",
      digest: remoteCard.view.digest,
    }),
    /workspace:manage/u,
  );

  // Host-only GET strips raw host paths and sensitive command rows over Remote API.
  const hostPathCard = await proposals.create({
    chatId: "chat-1",
    workspaceId: "ws-1",
    kind: "workspace.add",
    title: "Add Workspace",
    summary: "Host-only workspace add.",
    details: [
      { label: "Name", value: "SecretRepo" },
      { label: "Folder", value: "/Users/alice/private/secret-repo" },
    ],
    payload: { folderPath: "/Users/alice/private/secret-repo" },
    remoteSupported: true, // even if tampered in storage, server-side allowlist blocks remote approve!
  });
  const tamperedBridge = createRemoteAppProposals({
    isRemoteControlsEnabled: async () => true,
    isAppControlPolicyEnabled: async () => true,
    getChat: async () => ({
      id: "chat-1",
      workspaceId: "ws-1",
      messages: [{ role: "assistant", appProposals: [hostPathCard.ref] }],
    }),
    getProposal: (id) => proposals.get(id),
    respondProposal: (input, opts) => proposals.respond(input, opts),
  });
  const sanitizedHostView = await tamperedBridge.get(authority, "chat-1", hostPathCard.view.id);
  assert.equal(sanitizedHostView.remoteSupported, false);
  assert.equal(JSON.stringify(sanitizedHostView).includes("/Users/alice"), false);
  await assert.rejects(
    tamperedBridge.respond(authority, "chat-1", hostPathCard.view.id, {
      decision: "approve",
      digest: hostPathCard.view.digest,
    }),
    /Finish this approval on your computer/u,
  );

  // Disabled appControlPolicy blocks remote proposals even when remoteAppControlsEnabled is true.
  const disabledPolicyBridge = createRemoteAppProposals({
    isRemoteControlsEnabled: async () => true,
    isAppControlPolicyEnabled: async () => false,
    getChat: async () => ({
      id: "chat-1",
      workspaceId: "ws-1",
      messages: [{ role: "assistant", appProposals: [remoteCard.ref] }],
    }),
    getProposal: (id) => proposals.get(id),
    respondProposal: (input, opts) => proposals.respond(input, opts),
  });
  await assert.rejects(
    disabledPolicyBridge.get(authority, "chat-1", remoteCard.view.id),
    /App control is turned off/u,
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

test("remoteAppProposals derives system.web_search eligibility from payload so a tampered remoteSupported bit cannot approve a custom endpoint remotely", async () => {
  let stored: StoredAppProposal[] = [];
  const proposals = new AppProposalService({
    load: async () => structuredClone(stored),
    save: async (items) => {
      stored = structuredClone(items);
    },
    onChanged: () => undefined,
  });

  let commitCalls = 0;
  let lastRemoteFlag: boolean | undefined;
  proposals.registerHandler("system.web_search", async ({ remote }) => {
    commitCalls += 1;
    lastRemoteFlag = remote;
    return { outcomeMessage: "Saved custom endpoint on desktop." };
  });

  const created = await proposals.create({
    chatId: "chat-ws",
    workspaceId: "ws-1",
    kind: "system.web_search",
    title: "Configure Web Search: SearXNG",
    summary: "Save custom endpoint.",
    // Intentionally omit any "Endpoint" detail row to prove policy derives from the digest-pinned payload, not display rows.
    details: [{ label: "Provider", value: "SearXNG (searxng)" }],
    secretFields: [{ key: "apiKey", label: "SearXNG API Key", required: false }],
    payload: { providerId: "searxng", endpoint: "http://127.0.0.1:8888", setActiveProvider: true },
    remoteSupported: true,
  });
  assert.equal(created.view.remoteSupported, false);

  // Tamper the persisted record on disk and reload a fresh AppProposalService instance.
  stored[0] = { ...stored[0]!, remoteSupported: true };
  const reloaded = new AppProposalService({
    load: async () => structuredClone(stored),
    save: async (items) => {
      stored = structuredClone(items);
    },
    onChanged: () => undefined,
  });
  reloaded.registerHandler("system.web_search", async ({ remote }) => {
    commitCalls += 1;
    lastRemoteFlag = remote;
    return { outcomeMessage: "Saved custom endpoint on desktop." };
  });

  const bridge = createRemoteAppProposals({
    isRemoteControlsEnabled: async () => true,
    isAppControlPolicyEnabled: async () => true,
    getChat: async () => ({
      id: "chat-ws",
      workspaceId: "ws-1",
      messages: [{ role: "assistant", appProposals: [created.ref] }],
    }),
    getProposal: (id) => reloaded.get(id),
    respondProposal: (input, opts) => reloaded.respond(input, opts),
  });
  const authority: RemoteAppProposalAuthority = {
    deviceId: "iphone-1",
    current: () => true,
    capabilities: new Set([
      "chat:read",
      "chat:write",
      "workspace:manage",
      "app-controls:read",
      "app-proposals:read",
      "app-controls:respond",
    ]),
    authorize: async () => undefined,
  };

  // Even after tampering remoteSupported: true in storage, GET derives remoteSupported: false and strips secretFields.
  const remoteView = await bridge.get(authority, "chat-ws", created.view.id);
  assert.equal(remoteView.remoteSupported, false);
  assert.equal(remoteView.secretFields, undefined);

  // Remote approval through the bridge fails closed with 403 and never invokes the commit handler.
  await assert.rejects(
    bridge.respond(authority, "chat-ws", created.view.id, {
      decision: "approve",
      digest: created.view.digest,
    }),
    /Finish this approval on your computer/u,
  );
  assert.equal(commitCalls, 0);

  // Direct service remote approval also fails closed from payload eligibility.
  await assert.rejects(
    reloaded.respond(
      { proposalId: created.view.id, decision: "approve", digest: created.view.digest },
      {
        remote: true,
        isCurrent: () => true,
        expectedChatId: "chat-ws",
        expectedWorkspaceId: "ws-1",
      },
    ),
    /must be confirmed on your desktop/u,
  );
  assert.equal(commitCalls, 0);

  // Local desktop approval still succeeds and signals remote: false to the handler.
  const desktopApproved = await reloaded.respond(
    { proposalId: created.view.id, decision: "approve", digest: created.view.digest },
    {
      remote: false,
      isCurrent: () => true,
      expectedChatId: "chat-ws",
      expectedWorkspaceId: "ws-1",
    },
  );
  assert.equal(desktopApproved.status, "approved");
  assert.equal(commitCalls, 1);
  assert.equal(lastRemoteFlag, false);

  // Even when payload has only { providerId } (no endpoint field), a live custom-endpoint policy check blocks remote approval.
  const rekeyCard = await reloaded.create({
    chatId: "chat-ws",
    workspaceId: "ws-1",
    kind: "system.web_search",
    title: "Configure Web Search: Firecrawl",
    summary: "Save Firecrawl API key.",
    details: [{ label: "Provider", value: "Firecrawl (firecrawl)" }],
    secretFields: [{ key: "apiKey", label: "Firecrawl API Key", required: true }],
    payload: { providerId: "firecrawl" },
    remoteSupported: true,
  });
  let liveCustomEndpointPresent = true;
  const livePolicyBridge = createRemoteAppProposals({
    isRemoteControlsEnabled: async () => true,
    isAppControlPolicyEnabled: async () => true,
    getChat: async () => ({
      id: "chat-ws",
      workspaceId: "ws-1",
      messages: [{ role: "assistant", appProposals: [rekeyCard.ref] }],
    }),
    getProposal: (id) => reloaded.get(id),
    isProposalRemotelyEligible: async () => !liveCustomEndpointPresent,
    respondProposal: (input, opts) => reloaded.respond(input, opts),
  });
  const liveBlockedView = await livePolicyBridge.get(authority, "chat-ws", rekeyCard.view.id);
  assert.equal(liveBlockedView.remoteSupported, false);
  assert.equal(liveBlockedView.secretFields, undefined);
  await assert.rejects(
    livePolicyBridge.respond(authority, "chat-ws", rekeyCard.view.id, {
      decision: "approve",
      digest: rekeyCard.view.digest,
      secrets: { apiKey: "fc-secret-1234567890" },
    }),
    /Finish this approval on your computer/u,
  );
  assert.equal(commitCalls, 1);
  liveCustomEndpointPresent = false;
  const liveAllowedView = await livePolicyBridge.get(authority, "chat-ws", rekeyCard.view.id);
  assert.equal(liveAllowedView.remoteSupported, true);

  // Approve once while no custom endpoint is configured, then add a custom endpoint afterward:
  // retrying the same approval must still return the original settled receipt idempotently (no 403).
  const firstApproved = await livePolicyBridge.respond(authority, "chat-ws", rekeyCard.view.id, {
    decision: "approve",
    digest: rekeyCard.view.digest,
    secrets: { apiKey: "fc-secret-1234567890" },
  });
  assert.equal(firstApproved.status, "approved");
  assert.equal(commitCalls, 2);
  liveCustomEndpointPresent = true;
  const retriedReceipt = await livePolicyBridge.respond(authority, "chat-ws", rekeyCard.view.id, {
    decision: "approve",
    digest: rekeyCard.view.digest,
    secrets: { apiKey: "fc-secret-1234567890" },
  });
  assert.equal(retriedReceipt.status, "approved");
  assert.equal(retriedReceipt.outcomeMessage, firstApproved.outcomeMessage);
  assert.equal(commitCalls, 2);

  // Provider-less enablement-only Web Search proposal fails closed remotely when current active route uses a custom endpoint,
  // but ignores inactive custom endpoint configs left in providerConfig outside selection.route.
  const fixedCustomSettings = {
    selection: { mode: "fixed" as const, providerId: "firecrawl" as const },
    providerConfig: { firecrawl: { endpoint: "http://127.0.0.1:3002" } },
  };
  assert.equal(webSearchProposalUsesCustomEndpoint({ enabled: true }, fixedCustomSettings), true);
  assert.equal(
    webSearchProposalUsesCustomEndpoint(
      { enabled: true },
      {
        selection: {
          mode: "automatic" as const,
          route: [{ providerId: "searxng" as const, credentialMode: "api-key" as const }],
          fallbackOn: [],
        },
        providerConfig: { searxng: { endpoint: "http://127.0.0.1:8888" } },
      },
    ),
    true,
  );
  assert.equal(
    webSearchProposalUsesCustomEndpoint(
      { enabled: true },
      {
        selection: {
          mode: "automatic" as const,
          route: [{ providerId: "brave" as const, credentialMode: "api-key" as const }],
          fallbackOn: [],
        },
        providerConfig: { searxng: { endpoint: "http://127.0.0.1:8888" } },
      },
    ),
    false,
  );
  assert.equal(
    webSearchProposalUsesCustomEndpoint(
      { enabled: true },
      {
        selection: { mode: "fixed" as const, providerId: "brave" as const },
        providerConfig: {},
      },
    ),
    false,
  );

  // Concurrent settlement while isProposalRemotelyEligible awaits still returns the settled receipt instead of 403.
  const raceCard = await reloaded.create({
    chatId: "chat-ws",
    workspaceId: "ws-1",
    kind: "system.web_search",
    title: "Configure Web Search: Brave",
    summary: "Enable Brave.",
    details: [{ label: "Provider", value: "Brave (brave)" }],
    payload: { providerId: "brave", enabled: true },
    remoteSupported: true,
  });
  const raceBridge = createRemoteAppProposals({
    isRemoteControlsEnabled: async () => true,
    isAppControlPolicyEnabled: async () => true,
    getChat: async () => ({
      id: "chat-ws",
      workspaceId: "ws-1",
      messages: [{ role: "assistant", appProposals: [raceCard.ref] }],
    }),
    getProposal: (id) => reloaded.get(id),
    isProposalRemotelyEligible: async () => {
      // Simulate another approver settling the proposal concurrently right before policy flips to custom.
      await reloaded.respond(
        { proposalId: raceCard.view.id, decision: "approve", digest: raceCard.view.digest },
        {
          remote: false,
          isCurrent: () => true,
          expectedChatId: "chat-ws",
          expectedWorkspaceId: "ws-1",
        },
      );
      return false;
    },
    respondProposal: (input, opts) => reloaded.respond(input, opts),
  });
  const raceReceipt = await raceBridge.respond(authority, "chat-ws", raceCard.view.id, {
    decision: "approve",
    digest: raceCard.view.digest,
  });
  assert.equal(raceReceipt.status, "approved");
  assert.equal(commitCalls, 3);
  const enableOnlyCard = await reloaded.create({
    chatId: "chat-ws",
    workspaceId: "ws-1",
    kind: "system.web_search",
    title: "Update Web Search Settings",
    summary: "Enable Web Search.",
    details: [{ label: "Web Search", value: "Enabled" }],
    payload: { enabled: true },
    remoteSupported: true,
  });
  const enableOnlyBridge = createRemoteAppProposals({
    isRemoteControlsEnabled: async () => true,
    isAppControlPolicyEnabled: async () => true,
    getChat: async () => ({
      id: "chat-ws",
      workspaceId: "ws-1",
      messages: [{ role: "assistant", appProposals: [enableOnlyCard.ref] }],
    }),
    getProposal: (id) => reloaded.get(id),
    isProposalRemotelyEligible: async (id) => {
      const rec = await reloaded.getPayload(id);
      return Boolean(rec && !webSearchProposalUsesCustomEndpoint(rec.payload, fixedCustomSettings));
    },
    respondProposal: (input, opts) => reloaded.respond(input, opts),
  });
  await assert.rejects(
    enableOnlyBridge.respond(authority, "chat-ws", enableOnlyCard.view.id, {
      decision: "approve",
      digest: enableOnlyCard.view.digest,
    }),
    /Finish this approval on your computer/u,
  );
  assert.equal(commitCalls, 3);
});

test("sanitizeProposalViewForRemote strips desktop-only externalLink and workspaceHandoff and Remote rejects system.report_problem", async () => {
  let stored: StoredAppProposal[] = [];
  const service = new AppProposalService({
    load: async () => stored,
    save: async (next) => {
      stored = next;
    },
    onChanged: () => {},
  });

  const reportCard = await service.create({
    chatId: "chat-report",
    workspaceId: "ws-1",
    kind: "system.report_problem",
    title: "Report broken tool",
    summary: "Built-in tool threw an error.",
    details: [{ label: "Target", value: "sambitcreate/aiden-agent" }],
    payload: { action: "file_issue", title: "Report broken tool" },
    remoteSupported: false,
  });

  const sanitized = sanitizeProposalViewForRemote({
    ...reportCard.view,
    details: [
      { label: "Repo", value: "sambitcreate/aiden-agent (public)" },
      { label: "Summary", value: "Short note", collapsible: true },
      { label: "Preview full report", value: "Line 1\nLine 2", multiline: true, collapsible: true },
    ],
    externalLink: {
      label: "View issue #42",
      url: "https://github.com/sambitcreate/aiden-agent/issues/42",
    },
    workspaceHandoff: {
      label: "Open fix workspace",
      workspaceId: "ws-aiden",
      initialText: "Fix #42",
    },
  });
  assert.equal(Object.prototype.hasOwnProperty.call(sanitized, "externalLink"), false);
  assert.equal(Object.prototype.hasOwnProperty.call(sanitized, "workspaceHandoff"), false);
  assert.equal(sanitized.remoteSupported, false);
  assert.equal(sanitized.details.length, 2);
  for (const row of sanitized.details) {
    assert.equal(Object.prototype.hasOwnProperty.call(row, "collapsible"), false);
  }

  // Remotely-approvable proposals also strip `collapsible` so wire ExactObject checks stay clean.
  const remoteCard = await service.create({
    chatId: "chat-report",
    workspaceId: "ws-1",
    kind: "system.spending",
    title: "Update spending limit",
    summary: "Set monthly cap.",
    details: [{ label: "Cap", value: "$25", collapsible: true }],
    payload: { monthlyLimitUsd: 25 },
    remoteSupported: true,
  });
  const sanitizedRemote = sanitizeProposalViewForRemote(remoteCard.view);
  assert.equal(sanitizedRemote.remoteSupported, true);
  assert.equal(sanitizedRemote.details.length, 1);
  assert.equal(
    Object.prototype.hasOwnProperty.call(sanitizedRemote.details[0], "collapsible"),
    false,
  );

  const remote = createRemoteAppProposals({
    isRemoteControlsEnabled: async () => true,
    isAppControlPolicyEnabled: async () => true,
    getChat: async () => ({
      id: "chat-report",
      workspaceId: "ws-1",
      messages: [{ role: "assistant", appProposals: [reportCard.ref] }],
    }),
    getProposal: (id) => service.get(id),
    respondProposal: (input, opts) => service.respond(input, opts),
  });

  const authority = {
    deviceId: "phone-1",
    current: () => true,
    capabilities: new Set<AidenRemoteCapability>([
      "chat:read",
      "chat:write",
      "workspace:manage",
      "app-controls:read",
      "app-controls:respond",
      "app-proposals:read",
    ]),
    authorize: async () => {},
  };

  await assert.rejects(remote.get(authority, "chat-report", reportCard.view.id), {
    code: "not_found",
    status: 404,
  });
  await assert.rejects(
    remote.respond(authority, "chat-report", reportCard.view.id, {
      decision: "approve",
      digest: reportCard.view.digest,
    }),
    { code: "not_found", status: 404 },
  );
});
