import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import test from "node:test";
import type { BotDefinition } from "../../renderer/shared/bots.js";
import type { BotCustomSelection } from "../../renderer/shared/bot-capabilities.js";
import {
  bindBotCustomSelection,
  BotCapabilityBindingDriftError,
  withBotCapabilityTombstones,
  type BotCapabilityDriftGroup,
  type BoundBotCustomSelection,
} from "./bot-capability-bindings.js";
import {
  buildBotCapabilityCatalogSnapshot,
  type BotCapabilityCatalogSnapshot,
  type BotCapabilityInventory,
} from "./bot-capability-catalog-core.js";
import type { BotCapabilityAuthorityLease } from "./bot-capability-lease.js";
import { BotRuntimeInventoryLeaseRegistry } from "./bot-runtime-inventory-lease.js";
import type { BotCapabilityAdmission } from "./bot-capability-store.js";
import type {
  StoredBotCapabilityPolicy,
  StoredBotChatCapabilityPolicy,
  StoredBotModelAuthority,
} from "./bot-capability-store-core.js";
import { BotCapabilityNoticeRequiredError } from "./bot-capability-store-core.js";
import {
  BOT_RUNTIME_AUTHORITY_FAILURE_MESSAGES,
  BOT_RUNTIME_NOTICE_REQUIRED_MESSAGE,
  assertBotRuntimeProviderSelection,
  BotRuntimeAuthorityError,
  createBotRuntimeAuthorityResolver,
  type BotRuntimeAuthorityDependencies,
} from "./bot-runtime-authority.js";
import type { BotManagedWorkspaceResolution } from "./bot-managed-workspace-core.js";
import { modelBindingAfterAdmissionFailure, runBotHealthChecks } from "./bot-health/checks.js";
import { createChatImageStore } from "./chat-image-store.js";
import { createChatStore } from "./chat-store-core.js";
import type { Chat } from "./types.js";

const fp = (value: string) => createHash("sha256").update(value).digest("hex");
const mint = (namespace: string, source: string, exact: string) =>
  `bc_${namespace}_${fp(`${source}:${exact}`).slice(0, 32)}`;

test("provider selection must match the protected runtime pair exactly", () => {
  const authority = { sourceProviderId: "provider-a", sourceModelId: "model-a" };
  assert.doesNotThrow(() =>
    assertBotRuntimeProviderSelection(authority, {
      providerId: "provider-a",
      model: "model-a",
    }),
  );
  assert.throws(
    () =>
      assertBotRuntimeProviderSelection(authority, {
        providerId: "provider-b",
        model: "model-a",
      }),
    (error: unknown) =>
      error instanceof BotRuntimeAuthorityError && error.classification === "provider_mismatch",
  );
  assert.throws(
    () =>
      assertBotRuntimeProviderSelection(authority, {
        providerId: "provider-a",
        model: "model-b",
      }),
    (error: unknown) =>
      error instanceof BotRuntimeAuthorityError && error.classification === "provider_mismatch",
  );
});

function inventory(suffix = "v1"): BotCapabilityInventory {
  return {
    providers: [
      {
        sourceId: "provider-a",
        label: "Provider A",
        available: true,
        connectionFingerprint: fp(`provider:${suffix}`),
        models: [
          {
            sourceId: "model-a",
            label: "Model A",
            available: true,
            modelFingerprint: fp(`model:${suffix}`),
          },
        ],
      },
      {
        sourceId: "provider-off",
        label: "Provider Off",
        available: false,
        connectionFingerprint: fp("provider-off"),
        models: [
          {
            sourceId: "model-off",
            label: "Model Off",
            available: false,
            modelFingerprint: fp("model-off"),
          },
        ],
      },
    ],
    fileScopes: [
      {
        sourceId: "full-mac",
        label: "Full Mac",
        available: true,
        kind: "full_mac",
        scopeFingerprint: fp(`full:${suffix}`),
      },
      {
        sourceId: "bot-home",
        label: "Bot Home",
        available: true,
        kind: "bot_home",
        scopeFingerprint: fp(`home:${suffix}`),
      },
      {
        sourceId: "approved-a",
        label: "Approved A",
        available: true,
        kind: "approved_location",
        scopeFingerprint: fp(`approved:${suffix}`),
      },
    ],
    shell: { available: true, shellFingerprint: fp(`shell:${suffix}`) },
    connections: [
      {
        sourceId: "mcp-a",
        label: "MCP A",
        available: true,
        connectionFingerprint: fp(`mcp:${suffix}`),
        tools: [
          {
            name: "read_item",
            inputSchemaFingerprint: fp(`input:${suffix}`),
            outputSchemaFingerprint: fp(`output:${suffix}`),
            effect: "read",
            effectFingerprint: fp("read"),
          },
          {
            name: "write_item",
            inputSchemaFingerprint: fp(`input-write:${suffix}`),
            outputSchemaFingerprint: fp(`output-write:${suffix}`),
            effect: "mutating",
            effectFingerprint: fp("mutating"),
          },
        ],
      },
      {
        sourceId: "mcp-off",
        label: "MCP Off",
        available: false,
        connectionFingerprint: fp("mcp-off"),
        tools: [
          {
            name: "off_tool",
            inputSchemaFingerprint: fp("off-input"),
            outputSchemaFingerprint: fp("off-output"),
            effect: "mutating",
            effectFingerprint: fp("off-effect"),
          },
        ],
      },
    ],
    skills: [
      {
        sourceId: "skill-a",
        label: "Skill A",
        available: true,
        identityFingerprint: fp("skill-id"),
        contentFingerprint: fp(`skill-content:${suffix}`),
      },
      {
        sourceId: "skill-off",
        label: "Skill Off",
        available: false,
        identityFingerprint: fp("skill-off-id"),
        contentFingerprint: fp("skill-off-content"),
      },
    ],
    otherCapabilities: [
      {
        kind: "web",
        label: "Web",
        available: true,
        capabilityFingerprint: fp(`web:${suffix}`),
      },
      {
        kind: "browser",
        label: "Browser",
        available: false,
        capabilityFingerprint: fp("browser-off"),
      },
    ],
  };
}

function snapshot(suffix = "v1"): BotCapabilityCatalogSnapshot {
  return buildBotCapabilityCatalogSnapshot({
    inventory: inventory(suffix),
    notice: acceptedNotice(),
    mintOpaqueId: mint,
  });
}

function acceptedNotice() {
  return {
    version: "bot-full-access-v1" as const,
    requiresAcknowledgement: false as const,
    acceptedAt: "2026-08-23T00:00:00.000Z",
    acceptedDecision: "continue_full" as const,
  };
}

function selection(
  current: BotCapabilityCatalogSnapshot,
  input: {
    connection?: boolean;
    skill?: boolean;
    other?: boolean;
    shell?: boolean;
    approved?: boolean;
    fullMac?: boolean;
  } = {},
): BotCustomSelection {
  const provider = current.catalog.providers.find(({ available }) => available)!;
  const home = current.catalog.fileScopes.find(({ kind }) => kind === "bot_home")!;
  const approved = current.catalog.fileScopes.find(({ kind }) => kind === "approved_location")!;
  const fullMac = current.catalog.fileScopes.find(({ kind }) => kind === "full_mac")!;
  return {
    providerId: provider.id,
    modelId: provider.models.find(({ available }) => available)!.id,
    fileScopeIds: input.fullMac
      ? [fullMac.id]
      : [home.id, ...(input.approved ? [approved.id] : [])],
    shellEnabled: input.shell ?? false,
    connectionIds: input.connection
      ? [current.catalog.connections.find(({ available }) => available)!.id]
      : [],
    skillIds: input.skill ? [current.catalog.skills.find(({ available }) => available)!.id] : [],
    otherCapabilityIds: input.other
      ? [current.catalog.otherCapabilities.find(({ available }) => available)!.id]
      : [],
  };
}

function bot(archived = false): BotDefinition {
  return {
    id: "bot-a",
    revision: "bot-rev-1",
    name: "Bot A",
    instructions: "Help.",
    avatar: { version: 1, shape: "wisp", color: "lilac" },
    createdAt: 1,
    updatedAt: 1,
    ...(archived ? { archivedAt: 2 } : {}),
  };
}

function chat(providerId = "provider-a", model = "model-a"): Chat {
  return {
    id: "chat-a",
    title: "Chat",
    botId: "bot-a",
    workspaceId: "11111111-1111-4111-8111-111111111111",
    providerId,
    model,
    createdAt: 1,
    updatedAt: 1,
    messages: [],
  };
}

function policy(
  binding?: BoundBotCustomSelection,
  webSearchEnabled = false,
): StoredBotCapabilityPolicy {
  const base = {
    botId: "bot-a",
    authorityStatus: "active" as const,
    catalogRevision: binding?.catalogRevision ?? "full-catalog",
    policyEpoch: 1,
    revision: "bot-policy-1",
    revisionSequence: 1,
    createdAt: 1,
    updatedAt: 1,
  };
  return binding
    ? { ...base, accessMode: "custom", custom: binding.selection, binding }
    : { ...base, accessMode: "full", webSearchEnabled };
}

function chatPolicy(custom?: BotCustomSelection): StoredBotChatCapabilityPolicy {
  const base = {
    chatId: "chat-a",
    botId: "bot-a",
    catalogRevision: "chat-catalog",
    policyEpoch: 1,
    revision: "chat-policy-1",
    revisionSequence: 1,
    createdAt: 1,
    updatedAt: 1,
  };
  return custom ? { ...base, mode: "custom", custom } : { ...base, mode: "inherit" };
}

function workspace(): BotManagedWorkspaceResolution {
  return {
    botId: "bot-a",
    workspaceId: "11111111-1111-4111-8111-111111111111",
    createdAt: 1,
    homePath: "/private/aiden/bots/home-a",
    incarnation: { device: "1", inode: "2" },
  };
}

function fixture(
  input: {
    customBot?: boolean;
    customFullMac?: boolean;
    chatCustom?: BotCustomSelection;
    currentSnapshot?: BotCapabilityCatalogSnapshot;
    chatWorkspaceId?: string;
    omitModelAuthority?: boolean;
    fullWebSearchEnabled?: boolean;
    skillsEnabled?: boolean;
    noticeRequiredMessage?: string;
  } = {},
) {
  const inventoryLeases = new BotRuntimeInventoryLeaseRegistry();
  let currentSnapshot = input.currentSnapshot ?? snapshot();
  const botBinding = input.customBot
    ? bindBotCustomSelection({
        selection: selection(currentSnapshot, {
          connection: true,
          skill: true,
          other: true,
          shell: true,
          approved: true,
          fullMac: input.customFullMac,
        }),
        catalogRevision: currentSnapshot.catalog.revision,
        snapshot: currentSnapshot,
      })
    : undefined;
  const modelBinding =
    botBinding?.provider ??
    bindBotCustomSelection({
      selection: selection(currentSnapshot),
      catalogRevision: currentSnapshot.catalog.revision,
      snapshot: currentSnapshot,
    }).provider;
  const modelAuthority: StoredBotModelAuthority = {
    selection: {
      providerId: modelBinding.providerOption.id,
      modelId: modelBinding.modelOption.id,
    },
    binding: modelBinding,
  };
  if (input.skillsEnabled === false && botBinding) {
    currentSnapshot = withBotCapabilityTombstones(
      buildBotCapabilityCatalogSnapshot({
        inventory: { ...inventory(), skills: [] },
        notice: acceptedNotice(),
        mintOpaqueId: mint,
      }),
      [botBinding],
    );
  }
  let skillsEnabled = input.skillsEnabled ?? true;
  let currentBot = bot();
  let currentChat = {
    ...chat(),
    ...(input.chatWorkspaceId ? { workspaceId: input.chatWorkspaceId } : {}),
  };
  let currentPolicy = policy(botBinding, input.fullWebSearchEnabled);
  const currentChatPolicy = chatPolicy(input.chatCustom);
  let leaseValid = true;
  let revalidateHomeError: Error | undefined;
  let homeRevalidations = 0;
  let policyReadHook: (() => Promise<void>) | undefined;
  let admissionError: Error | undefined;
  let revalidationError: Error | undefined;
  let snapshotHook: (() => void) | undefined;
  const lease: BotCapabilityAuthorityLease = {
    audienceId: "device-a",
    botId: "bot-a",
    botPolicyEpoch: 1,
    chatId: "chat-a",
    chatPolicyEpoch: 1,
    signal: new AbortController().signal,
    assertCurrent() {
      if (!leaseValid) throw new Error("invalidated");
    },
    release() {
      leaseValid = false;
    },
  };
  const admission = (): BotCapabilityAdmission => ({
    policy: currentPolicy,
    chat: currentChatPolicy,
    ...(currentChatPolicy.mode === "custom"
      ? { effectiveCustom: currentChatPolicy.custom }
      : currentPolicy.accessMode === "custom"
        ? { effectiveCustom: currentPolicy.custom }
        : {}),
    ...(!input.omitModelAuthority ? { modelAuthority } : {}),
    lease,
  });
  const catalogInputs: Array<{
    retainedProviders?: readonly { sourceProviderId: string; sourceModelId: string }[];
  }> = [];
  const deps: BotRuntimeAuthorityDependencies = {
    botStore: {
      async get() {
        return currentBot;
      },
    },
    chatStore: {
      async get() {
        return currentChat;
      },
    },
    capabilityStore: {
      async getBotBinding() {
        return botBinding;
      },
      async admit() {
        if (admissionError) throw admissionError;
        return admission();
      },
      async getBotPolicy() {
        await policyReadHook?.();
        return {
          botId: currentPolicy.botId,
          revision: currentPolicy.revision,
          policyEpoch: `epoch:${currentPolicy.policyEpoch}`,
          summary: "summary",
          ...(currentPolicy.accessMode === "full"
            ? { accessMode: "full" as const }
            : { accessMode: "custom" as const, custom: currentPolicy.custom }),
        };
      },
      async getChatPolicy() {
        return {
          chatId: currentChatPolicy.chatId,
          botId: currentChatPolicy.botId,
          revision: currentChatPolicy.revision,
          botPolicyRevision: currentPolicy.revision,
          summary: "summary",
          ...(currentChatPolicy.mode === "inherit"
            ? { mode: "inherit" as const }
            : { mode: "custom" as const, custom: currentChatPolicy.custom }),
        };
      },
      async assertAuthorityBindingsCurrent() {
        if (revalidationError) throw revalidationError;
        return undefined;
      },
    },
    catalog: {
      async snapshotForRuntime(input) {
        catalogInputs.push(input ?? {});
        snapshotHook?.();
        return currentSnapshot;
      },
    },
    managedWorkspace: {
      async resolve() {
        return workspace();
      },
      async revalidate() {
        homeRevalidations += 1;
        if (revalidateHomeError) throw revalidateHomeError;
        return workspace();
      },
    },
    inventoryLeases,
    skillsEnabled: async () => skillsEnabled,
    ...(input.noticeRequiredMessage ? { noticeRequiredMessage: input.noticeRequiredMessage } : {}),
  };
  return {
    deps,
    resolver: createBotRuntimeAuthorityResolver(deps),
    setSnapshot(value: BotCapabilityCatalogSnapshot) {
      currentSnapshot = value;
    },
    setSkillsEnabled(value: boolean) {
      skillsEnabled = value;
    },
    invalidateLease() {
      leaseValid = false;
    },
    archive() {
      currentBot = bot(true);
    },
    replaceHome() {
      revalidateHomeError = new Error("home replaced");
    },
    mismatchProvider() {
      currentChat = chat("provider-other", "model-other");
    },
    narrowPolicy() {
      currentPolicy = { ...currentPolicy, revision: "bot-policy-2", policyEpoch: 2 };
      leaseValid = false;
    },
    setPolicyReadHook(value: () => Promise<void>) {
      policyReadHook = value;
    },
    requireNotice() {
      admissionError = new BotCapabilityNoticeRequiredError();
    },
    driftAtAdmission(group: BotCapabilityDriftGroup) {
      admissionError = new BotCapabilityBindingDriftError([
        { group, reason: "changed_or_removed" },
      ]);
    },
    driftBeforeEffect(group: BotCapabilityDriftGroup) {
      revalidationError = new BotCapabilityBindingDriftError([
        { group, reason: "changed_or_removed" },
      ]);
    },
    invalidateInventory() {
      inventoryLeases.invalidate("settings");
    },
    setSnapshotHook(value: () => void) {
      snapshotHook = value;
    },
    get activeInventoryLeases() {
      return inventoryLeases.activeCount();
    },
    get homeRevalidations() {
      return homeRevalidations;
    },
    get catalogInputs() {
      return catalogInputs;
    },
  };
}

async function expectFailure(
  operation: Promise<unknown>,
  classification: BotRuntimeAuthorityError["classification"],
  message: string = BOT_RUNTIME_AUTHORITY_FAILURE_MESSAGES[classification],
): Promise<void> {
  await assert.rejects(operation, (error: unknown) => {
    assert.ok(error instanceof BotRuntimeAuthorityError);
    assert.equal(error.classification, classification);
    assert.equal(error.message, message);
    return true;
  });
}

test("Full authority excludes available Web Search without an explicit grant", async () => {
  const app = fixture();
  const admitted = await app.resolver.admit({
    audienceId: "device-a",
    botId: "bot-a",
    chatId: "chat-a",
  });
  const { authority } = admitted;
  assert.equal(authority.accessMode, "full");
  assert.equal(authority.files.mode, "full_mac");
  assert.equal(authority.files.botHome, true);
  assert.equal(authority.shell.enabled, true);
  assert.deepEqual(
    authority.connections.map(({ sourceId }) => sourceId),
    ["mcp-a"],
  );
  assert.deepEqual(
    authority.connections[0]!.tools.map(({ effect }) => effect),
    ["read", "mutating"],
  );
  assert.deepEqual(
    authority.skills.map(({ sourceId }) => sourceId),
    ["skill-a"],
  );
  assert.deepEqual(
    authority.otherCapabilities.map(({ kind }) => kind),
    [],
  );
  assert.ok(Object.isFrozen(authority));
  assert.ok(Object.isFrozen(authority.connections));
  assert.ok(Object.isFrozen(authority.connections[0]!.tools));
  assert.deepEqual(app.catalogInputs[0]?.retainedProviders, [
    {
      sourceProviderId: "provider-a",
      sourceModelId: "model-a",
    },
  ]);
});

test("Full authority includes Web Search only after its explicit durable grant", async () => {
  const app = fixture({ fullWebSearchEnabled: true });
  const { authority } = await app.resolver.admit({
    audienceId: "device-a",
    botId: "bot-a",
    chatId: "chat-a",
  });
  assert.deepEqual(
    authority.otherCapabilities.map(({ kind }) => kind),
    ["web"],
  );
});

test("Full authority includes the Bot's own browser once agent browser access makes it available", async () => {
  const closed = fixture();
  const before = await closed.resolver.admit({
    audienceId: "device-a",
    botId: "bot-a",
    chatId: "chat-a",
  });
  assert.equal(
    before.authority.otherCapabilities.some(({ kind }) => kind === "browser"),
    false,
  );

  const base = inventory();
  const withBrowser = buildBotCapabilityCatalogSnapshot({
    inventory: {
      ...base,
      otherCapabilities: base.otherCapabilities.map((entry) =>
        entry.kind === "browser" ? { ...entry, available: true } : entry,
      ),
    },
    notice: acceptedNotice(),
    mintOpaqueId: mint,
  });
  const open = fixture({ currentSnapshot: withBrowser });
  const { authority } = await open.resolver.admit({
    audienceId: "device-a",
    botId: "bot-a",
    chatId: "chat-a",
  });
  // Web Search still needs its own grant; the browser follows its availability.
  assert.deepEqual(
    authority.otherCapabilities.map(({ kind }) => kind),
    ["browser"],
  );
});

test("legacy chats retain visible workspace identity but receive the managed home", async () => {
  const app = fixture({ chatWorkspaceId: "legacy-visible-workspace" });
  const admission = await app.resolver.admit({
    audienceId: "device-a",
    botId: "bot-a",
    chatId: "chat-a",
  });
  const { authority } = admission;
  assert.equal(authority.managedHome.workspaceId, workspace().workspaceId);
  assert.equal(authority.workingDirectory, workspace().homePath);
  await admission.revalidateBeforeEffect();
  assert.deepEqual(app.catalogInputs[1]?.retainedProviders, [
    {
      sourceProviderId: "provider-a",
      sourceModelId: "model-a",
    },
  ]);
});

test("a Custom chat reduction intersects the Bot ceiling and retains exact tool effects", async () => {
  const current = snapshot();
  const reduced = selection(current, { connection: true });
  const app = fixture({ customBot: true, chatCustom: reduced, currentSnapshot: current });
  const { authority } = await app.resolver.admit({
    audienceId: "device-a",
    botId: "bot-a",
    chatId: "chat-a",
  });
  assert.equal(authority.accessMode, "custom");
  assert.equal(authority.shell.enabled, false);
  assert.deepEqual(authority.skills, []);
  assert.deepEqual(authority.otherCapabilities, []);
  assert.equal(authority.connections.length, 1);
  assert.deepEqual(
    authority.connections[0]!.tools.map(({ effect }) => effect),
    ["read", "mutating"],
  );
  assert.equal(authority.files.mode, "scoped");
  assert.equal(authority.files.botHome, true);
});

test("global Skills off suppresses Custom Bot skills without mutating saved grants", async () => {
  const enabledSnapshot = snapshot();
  const app = fixture({ customBot: true, currentSnapshot: enabledSnapshot, skillsEnabled: false });
  const disabledAdmission = await app.resolver.admit({
    audienceId: "device-a",
    botId: "bot-a",
    chatId: "chat-a",
  });
  assert.deepEqual(disabledAdmission.authority.skills, []);
  await disabledAdmission.revalidateBeforeEffect();
  disabledAdmission.release();

  app.setSnapshot(enabledSnapshot);
  app.setSkillsEnabled(true);
  const enabledAdmission = await app.resolver.admit({
    audienceId: "device-a",
    botId: "bot-a",
    chatId: "chat-a",
  });
  assert.deepEqual(
    enabledAdmission.authority.skills.map(({ sourceId }) => sourceId),
    ["skill-a"],
  );
  enabledAdmission.release();
});

test("enabled Skills still fail closed when a saved Custom Bot skill is missing", async () => {
  const enabledSnapshot = snapshot();
  const app = fixture({ customBot: true, currentSnapshot: enabledSnapshot });
  const binding = bindBotCustomSelection({
    selection: selection(enabledSnapshot, { skill: true }),
    catalogRevision: enabledSnapshot.catalog.revision,
    snapshot: enabledSnapshot,
  });
  app.setSnapshot(
    withBotCapabilityTombstones(
      buildBotCapabilityCatalogSnapshot({
        inventory: { ...inventory(), skills: [] },
        notice: acceptedNotice(),
        mintOpaqueId: mint,
      }),
      [binding],
    ),
  );
  await expectFailure(
    app.resolver.admit({
      audienceId: "device-a",
      botId: "bot-a",
      chatId: "chat-a",
    }),
    "capability_changed",
  );
});

test("a Full Bot with a Custom chat reduction keeps Custom access while using Bot model authority", async () => {
  const current = snapshot();
  const app = fixture({
    chatCustom: selection(current, { connection: true }),
    currentSnapshot: current,
  });
  const { authority } = await app.resolver.admit({
    audienceId: "device-a",
    botId: "bot-a",
    chatId: "chat-a",
  });
  assert.equal(authority.accessMode, "custom");
  assert.equal(authority.provider.sourceProviderId, "provider-a");
  assert.equal(authority.provider.sourceModelId, "model-a");
  assert.equal(authority.shell.enabled, false);
  assert.deepEqual(authority.skills, []);
  assert.deepEqual(authority.otherCapabilities, []);
  assert.deepEqual(
    authority.connections.map(({ sourceId }) => sourceId),
    ["mcp-a"],
  );
});

test("a Custom chat cannot retain Web Search after its Full Bot ceiling is closed", async () => {
  const current = snapshot();
  const app = fixture({
    chatCustom: selection(current, { other: true }),
    currentSnapshot: current,
  });
  const { authority } = await app.resolver.admit({
    audienceId: "device-a",
    botId: "bot-a",
    chatId: "chat-a",
  });
  assert.deepEqual(authority.otherCapabilities, []);
});

test("Custom shell remains independently enabled when Files is narrower than Full Mac", async () => {
  const app = fixture({ customBot: true });
  const { authority } = await app.resolver.admit({
    audienceId: "device-a",
    botId: "bot-a",
    chatId: "chat-a",
  });
  assert.equal(authority.files.mode, "scoped");
  assert.equal(authority.shell.enabled, true);
  assert.equal("shellFingerprint" in authority.shell, true);
});

test("Custom Full Mac retains the managed home as its default file authority", async () => {
  const app = fixture({ customBot: true, customFullMac: true });
  const { authority } = await app.resolver.admit({
    audienceId: "device-a",
    botId: "bot-a",
    chatId: "chat-a",
  });
  assert.equal(authority.files.mode, "full_mac");
  assert.equal(authority.files.botHome, true);
  assert.equal(authority.workingDirectory, workspace().homePath);
});

test("provider/model binding never falls back", async () => {
  const app = fixture();
  app.mismatchProvider();
  await expectFailure(
    app.resolver.admit({ audienceId: "device-a", botId: "bot-a", chatId: "chat-a" }),
    "provider_mismatch",
  );
});

test("missing admitted Bot model authority fails closed for Full and Custom access", async () => {
  for (const customBot of [false, true]) {
    const app = fixture({ customBot, omitModelAuthority: true });
    await expectFailure(
      app.resolver.admit({ audienceId: "device-a", botId: "bot-a", chatId: "chat-a" }),
      "access_unavailable",
    );
  }
});

test("the sole store admission gate prevents Full authority before audience notice acceptance", async () => {
  const app = fixture();
  app.requireNotice();
  // The wire classification stays access_unavailable; the text says the notice is what is missing.
  await expectFailure(
    app.resolver.admit({ audienceId: "device-a", botId: "bot-a", chatId: "chat-a" }),
    "access_unavailable",
    BOT_RUNTIME_NOTICE_REQUIRED_MESSAGE,
  );
  // The default text names no host's commands: the desktop and phones show it as is.
  assert.doesNotMatch(BOT_RUNTIME_NOTICE_REQUIRED_MESSAGE, /aiden bots|`/u);
  // A host with its own fix replaces the text; the classification is unchanged.
  const cli = fixture({ noticeRequiredMessage: "Run `aiden bots acknowledge` on this server." });
  cli.requireNotice();
  await expectFailure(
    cli.resolver.admit({ audienceId: "device-a", botId: "bot-a", chatId: "chat-a" }),
    "access_unavailable",
    "Run `aiden bots acknowledge` on this server.",
  );
});

test("Bot health skips the Model check for a Bot waiting on its notice and asks only about real drift", async () => {
  // The desktop probes admission and reads the refusal; healthy everything else.
  const healthOf = async (app: ReturnType<typeof fixture>) =>
    runBotHealthChecks(
      "bot-a",
      {
        sessionState: async () => "idle",
        refreshModelBinding: async () => {
          try {
            await app.resolver.admit({ audienceId: "device-a", botId: "bot-a", chatId: "chat-a" });
            return "current";
          } catch (error) {
            return modelBindingAfterAdmissionFailure(error);
          }
        },
        providerAuth: async () => "ok",
        connections: async () => ({ degraded: [] }),
        computer: async () => "none",
      },
      { trigger: "manual", signal: new AbortController().signal, now: () => 1 },
    );
  const waiting = fixture();
  waiting.requireNotice();
  const pending = await healthOf(waiting);
  assert.equal(pending.results.find((result) => result.id === "model")?.status, "skipped");
  assert.equal(
    pending.results.some((result) => result.status === "needs_you"),
    false,
    JSON.stringify(pending.results),
  );
  const drifted = fixture();
  drifted.driftAtAdmission("model");
  const model = (await healthOf(drifted)).results.find((result) => result.id === "model");
  assert.equal(model?.status, "needs_you");
  assert.deepEqual(model?.failure, { kind: "access_changed", code: "model_changed" });
});

test("fresh inventory changes invalidate an admitted effect lease", async () => {
  const app = fixture();
  const admitted = await app.resolver.admit({
    audienceId: "device-a",
    botId: "bot-a",
    chatId: "chat-a",
  });
  app.setSnapshot(snapshot("v2"));
  await expectFailure(admitted.revalidateBeforeEffect(), "capability_changed");
});

test("a global capability mutation aborts an active admission and cleans up its inventory lease", async () => {
  const app = fixture();
  const admitted = await app.resolver.admit({
    audienceId: "device-a",
    botId: "bot-a",
    chatId: "chat-a",
  });
  assert.equal(app.activeInventoryLeases, 1);

  app.invalidateInventory();

  assert.equal(admitted.signal.aborted, true);
  assert.equal(app.activeInventoryLeases, 0);
  await expectFailure(admitted.revalidateBeforeEffect(), "capability_changed");
  admitted.release();
  assert.equal(app.activeInventoryLeases, 0);
});

test("a credential write that fences inventory during the admission snapshot is retried", async () => {
  const app = fixture();
  let fences = 0;
  // E.g. a provider login landing while the Bot's fresh catalog is taken.
  app.setSnapshotHook(() => {
    if (fences < 2) {
      fences += 1;
      app.invalidateInventory();
    }
  });
  const admitted = await app.resolver.admit({
    audienceId: "device-a",
    botId: "bot-a",
    chatId: "chat-a",
  });
  assert.equal(admitted.signal.aborted, false);
  assert.equal(app.activeInventoryLeases, 1);
  await admitted.revalidateBeforeEffect();
  admitted.release();
  assert.equal(app.activeInventoryLeases, 0);
});

test("inventory that keeps changing through every admission attempt fails closed without leaking leases", async () => {
  const app = fixture();
  app.setSnapshotHook(() => app.invalidateInventory());
  await expectFailure(
    app.resolver.admit({ audienceId: "device-a", botId: "bot-a", chatId: "chat-a" }),
    "access_unavailable",
  );
  assert.equal(app.catalogInputs.length, 3);
  assert.equal(app.activeInventoryLeases, 0);
});

test("failed runtime admission releases its inventory lease", async () => {
  const app = fixture();
  app.requireNotice();
  await expectFailure(
    app.resolver.admit({ audienceId: "device-a", botId: "bot-a", chatId: "chat-a" }),
    "access_unavailable",
    BOT_RUNTIME_NOTICE_REQUIRED_MESSAGE,
  );
  assert.equal(app.activeInventoryLeases, 0);
});

test("Custom binding drift fails closed before an authority can be assembled", async () => {
  const app = fixture({ customBot: true });
  app.setSnapshot(snapshot("v2"));
  await expectFailure(
    app.resolver.admit({ audienceId: "device-a", botId: "bot-a", chatId: "chat-a" }),
    "capability_changed",
  );
});

test("a changed Bot model or AI connection asks for the model to be chosen again", async () => {
  for (const group of ["model", "provider"] as const) {
    const app = fixture();
    app.driftAtAdmission(group);
    await expectFailure(
      app.resolver.admit({ audienceId: "device-a", botId: "bot-a", chatId: "chat-a" }),
      "model_changed",
    );
  }
  const app = fixture();
  app.driftAtAdmission("skill");
  await expectFailure(
    app.resolver.admit({ audienceId: "device-a", botId: "bot-a", chatId: "chat-a" }),
    "capability_changed",
  );
});

test("model drift found before an effect keeps its specific classification", async () => {
  const app = fixture();
  const admitted = await app.resolver.admit({
    audienceId: "device-a",
    botId: "bot-a",
    chatId: "chat-a",
  });
  app.driftBeforeEffect("model");
  await expectFailure(admitted.revalidateBeforeEffect(), "model_changed");
});

test("active narrowing and archive fail closed before the next effect", async () => {
  const narrowed = fixture();
  const narrowingAdmission = await narrowed.resolver.admit({
    audienceId: "device-a",
    botId: "bot-a",
    chatId: "chat-a",
  });
  narrowed.narrowPolicy();
  await expectFailure(narrowingAdmission.revalidateBeforeEffect(), "capability_changed");
});

test("a concurrent narrowing that races policy reads is caught by the final lease fence", async () => {
  const app = fixture();
  const admitted = await app.resolver.admit({
    audienceId: "device-a",
    botId: "bot-a",
    chatId: "chat-a",
  });
  let releaseRead!: () => void;
  const blocked = new Promise<void>((resolve) => {
    releaseRead = resolve;
  });
  let reachedRead!: () => void;
  const reached = new Promise<void>((resolve) => {
    reachedRead = resolve;
  });
  app.setPolicyReadHook(async () => {
    reachedRead();
    await blocked;
  });
  const revalidation = admitted.revalidateBeforeEffect();
  await reached;
  app.invalidateLease();
  releaseRead();
  await expectFailure(revalidation, "capability_changed");
});

test("managed-home replacement uses the immediate revalidation seam", async () => {
  const app = fixture();
  const admitted = await app.resolver.admit({
    audienceId: "device-a",
    botId: "bot-a",
    chatId: "chat-a",
  });
  app.replaceHome();
  await expectFailure(admitted.revalidateBeforeEffect(), "managed_home_changed");
  assert.equal(app.homeRevalidations, 1);
});

test("release is idempotent and permanently closes effect admission", async () => {
  const app = fixture();
  const admitted = await app.resolver.admit({
    audienceId: "device-a",
    botId: "bot-a",
    chatId: "chat-a",
  });
  admitted.release();
  admitted.release();
  await expectFailure(admitted.revalidateBeforeEffect(), "capability_changed");
});

test("the exact authority has no catalog, stored binding, notice, or display-label projection", async () => {
  const app = fixture({ customBot: true });
  const admitted = await app.resolver.admit({
    audienceId: "device-a",
    botId: "bot-a",
    chatId: "chat-a",
  });
  const serialized = JSON.stringify(admitted.authority);
  for (const forbidden of [
    "resources",
    "binding",
    "notice",
    "Provider A",
    "MCP A",
    "Skill A",
    "Full Mac",
  ]) {
    assert.equal(serialized.includes(forbidden), false, forbidden);
  }
});

test("Bot runtime authority admission and per-effect revalidation do not hydrate stored images from disk", async (t) => {
  const chatsDir = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-bot-auth-img-"));
  t.after(() => fs.rm(chatsDir, { recursive: true, force: true }));

  const baseImages = createChatImageStore(async () => chatsDir);
  let imageReads = 0;
  const countingImages: typeof baseImages = {
    ...baseImages,
    async read(sha256, size) {
      imageReads += 1;
      return baseImages.read(sha256, size);
    },
  };
  const realChatStore = createChatStore(async () => chatsDir, undefined, {
    images: countingImages,
  });
  await realChatStore.create({
    id: "chat-a",
    title: "Bot Chat With Screenshots",
    botId: "bot-a",
    workspaceId: workspace().workspaceId,
    providerId: "provider-a",
    model: "model-a",
  });
  for (let i = 0; i < 4; i += 1) {
    const raw = Buffer.alloc(1024, i + 10);
    raw.set([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a], 0);
    await realChatStore.appendMessage("chat-a", {
      role: "user",
      content: `Bot screenshot ${i}`,
      attachments: [
        {
          id: `bot-img-${i}`,
          name: `bot-${i}.png`,
          kind: "image",
          mimeType: "image/png",
          size: raw.byteLength,
          data: raw.toString("base64"),
        },
      ],
    });
  }

  // Control: chatStore.get() hydrates every stored image from disk.
  imageReads = 0;
  assert.ok(await realChatStore.get("chat-a"));
  assert.equal(imageReads, 4);

  const app = fixture();
  const resolver = createBotRuntimeAuthorityResolver({
    ...app.deps,
    chatStore: realChatStore,
  });

  // Admission and repeated effect revalidation must read metadata only, with zero image reads.
  imageReads = 0;
  const admitted = await resolver.admit({
    audienceId: "device-a",
    botId: "bot-a",
    chatId: "chat-a",
  });
  await admitted.revalidateBeforeEffect();
  await admitted.revalidateBeforeEffect();
  admitted.release();

  assert.equal(admitted.authority.botId, "bot-a");
  assert.equal(admitted.authority.chatId, "chat-a");
  assert.equal(imageReads, 0, "admit and revalidateBeforeEffect must not hydrate stored images");
});
