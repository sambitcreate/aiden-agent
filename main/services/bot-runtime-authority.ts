import type { BotDefinition } from "../../renderer/shared/bots.js";
import {
  BotCapabilityValidationError,
  type BotAccessView,
  type BotChatAccessView,
} from "../../renderer/shared/bot-capabilities.js";
import {
  BotCapabilityBindingDriftError,
  bindBotCustomSelection,
  type BoundBotConnection,
  type BoundBotCustomSelection,
  type BoundBotFileScope,
  type BoundBotOrdinaryCapability,
  type BoundBotProviderModel,
  type BoundBotSkill,
} from "./bot-capability-bindings.js";
import type { BotCapabilityCatalogMainService } from "./bot-capability-catalog-main.js";
import {
  retainedBotProviderForChat,
  type BotRetainedProvider,
} from "./bot-capability-retained-provider.js";
import type {
  BotCapabilityCatalogSnapshot,
  BotCatalogConnectionResource,
  BotCatalogFileScopeResource,
  BotCatalogOrdinaryCapabilityResource,
  BotCatalogSkillResource,
  BotOrdinaryCapabilityKind,
} from "./bot-capability-catalog-core.js";
import type { BotCapabilityAuthorityLease } from "./bot-capability-lease.js";
import {
  botRuntimeInventoryLeases,
  type BotRuntimeInventoryLease,
  type BotRuntimeInventoryLeaseRegistry,
} from "./bot-runtime-inventory-lease.js";
import type { BotCapabilityAdmission, BotCapabilityStore } from "./bot-capability-store.js";
import type {
  BotManagedWorkspaceCore,
  BotManagedWorkspaceIncarnation,
  BotManagedWorkspaceResolution,
} from "./bot-managed-workspace-core.js";
import type { ChatStore } from "./chat-store-core.js";
import type { ChatMeta } from "./types.js";
import type { BotStore } from "./bot-store-core.js";
import { inspectBotRoutineModelGrant, type BotRoutineModelGrant } from "./bot-routine-models.js";

/** Fixed, renderer-safe classifications. Causes and private inventory never cross this boundary. */
export const BOT_RUNTIME_AUTHORITY_FAILURE_MESSAGES = Object.freeze({
  bot_unavailable: "This Bot is not available to act.",
  chat_unavailable: "This Bot chat is not available to act.",
  access_unavailable: "This Bot's access is not available. Review its access settings.",
  provider_mismatch: "This Bot chat's AI connection no longer matches its access settings.",
  capability_changed:
    "This Bot's available capabilities changed. Start again after reviewing access.",
  model_changed:
    "This Bot's AI model or its connection changed. Choose the Bot's model again in its settings.",
  managed_home_changed: "This Bot's managed folder changed. Restart Aiden to verify it safely.",
} as const);

export type BotRuntimeAuthorityFailure = keyof typeof BOT_RUNTIME_AUTHORITY_FAILURE_MESSAGES;

/**
 * The fixed, host-neutral text of an `access_unavailable` refusal whose cause
 * is the Bot access notice: nobody accepted it for this audience, or it was
 * accepted to customize first while the Bot (or chat) still has Full Access.
 * The classification stays `access_unavailable`, which clients and routine
 * failures already decode; only the text says what to do. A host whose fix
 * differs passes `noticeRequiredMessage` (the CLI adds its commands).
 */
export const BOT_RUNTIME_NOTICE_REQUIRED_MESSAGE =
  "This Bot can't act until its Full Access notice is acknowledged on the computer it runs on. Accept it with Full Access there, or give the Bot Custom access.";

export class BotRuntimeAuthorityError extends Error {
  readonly name = "BotRuntimeAuthorityError";

  /**
   * True when the cause is the Bot access notice, not drift: the wire still
   * says `access_unavailable`, but health checks and file routes must not
   * read it as a changed grant.
   */
  readonly noticeRequired: boolean;

  constructor(
    readonly classification: BotRuntimeAuthorityFailure,
    message?: string,
    options: { noticeRequired?: boolean } = {},
  ) {
    super(message ?? BOT_RUNTIME_AUTHORITY_FAILURE_MESSAGES[classification]);
    this.noticeRequired = options.noticeRequired === true;
  }
}

export interface BotRuntimeProviderAuthority {
  readonly sourceProviderId: string;
  readonly sourceModelId: string;
  readonly connectionFingerprint: string;
  readonly providerExactFingerprint: string;
  readonly modelFingerprint: string;
  readonly modelExactFingerprint: string;
}

export function assertBotRuntimeProviderSelection(
  authority: Pick<BotRuntimeProviderAuthority, "sourceProviderId" | "sourceModelId">,
  selection: { providerId: string; model: string },
): void {
  if (
    authority.sourceProviderId !== selection.providerId ||
    authority.sourceModelId !== selection.model
  ) {
    throw new BotRuntimeAuthorityError("provider_mismatch");
  }
}

export interface BotRuntimeFileScopeAuthority {
  readonly sourceId: string;
  readonly scopeFingerprint: string;
  readonly exactFingerprint: string;
}

export interface BotRuntimeFileAuthority {
  readonly mode: "full_mac" | "scoped" | "off";
  readonly botHome: boolean;
  readonly fullMac?: BotRuntimeFileScopeAuthority;
  readonly approvedLocations: readonly BotRuntimeFileScopeAuthority[];
}

export interface BotRuntimeMcpToolAuthority {
  /** Exact main-owned tool identity; display names are never treated as grant ids. */
  readonly toolId: string;
  readonly name: string;
  readonly effect: "read" | "mutating";
  readonly inputSchemaFingerprint: string;
  readonly outputSchemaFingerprint: string;
  readonly effectFingerprint: string;
  readonly exactFingerprint: string;
}

export interface BotRuntimeConnectionAuthority {
  readonly sourceId: string;
  readonly connectionFingerprint: string;
  readonly toolsetFingerprint: string;
  readonly exactFingerprint: string;
  readonly tools: readonly BotRuntimeMcpToolAuthority[];
}

export interface BotRuntimeSkillAuthority {
  readonly sourceId: string;
  readonly identityFingerprint: string;
  readonly contentFingerprint: string;
  readonly exactFingerprint: string;
}

export interface BotRuntimeOtherAuthority {
  readonly kind: BotOrdinaryCapabilityKind;
  readonly capabilityFingerprint: string;
  readonly exactFingerprint: string;
}

export interface BotRuntimeManagedHomeAuthority {
  readonly botId: string;
  readonly workspaceId: string;
  readonly createdAt: number;
  readonly incarnation: Readonly<BotManagedWorkspaceIncarnation>;
}

/**
 * Exact main-only authority. It deliberately has no public/IPC projection and
 * never contains catalog labels, notices, credentials, or raw stored bindings.
 */
export interface BotRuntimeEffectiveAuthority {
  readonly audienceId: string;
  readonly botId: string;
  readonly chatId: string;
  readonly accessMode: "full" | "custom";
  readonly botPolicy: Readonly<{ revision: string; epoch: string }>;
  readonly chatPolicy: Readonly<{
    mode: "inherit" | "custom";
    revision: string;
    epoch: string;
  }>;
  readonly catalogRevision: string;
  readonly provider: Readonly<BotRuntimeProviderAuthority>;
  readonly visionProvider?: Readonly<BotRuntimeProviderAuthority>;
  readonly files: Readonly<BotRuntimeFileAuthority>;
  readonly shell: Readonly<{
    enabled: boolean;
    shellFingerprint?: string;
    exactFingerprint?: string;
  }>;
  readonly connections: readonly Readonly<BotRuntimeConnectionAuthority>[];
  readonly skills: readonly Readonly<BotRuntimeSkillAuthority>[];
  readonly otherCapabilities: readonly Readonly<BotRuntimeOtherAuthority>[];
  readonly managedHome: Readonly<BotRuntimeManagedHomeAuthority>;
  /** Main-only cwd/default artifact destination. Never send this object over IPC. */
  readonly workingDirectory: string;
}

export interface BotRuntimeAuthorityAdmission {
  readonly authority: Readonly<BotRuntimeEffectiveAuthority>;
  readonly signal: AbortSignal;
  /** Async fence that runtime/tool callers must await immediately before every effect. */
  revalidateBeforeEffect(): Promise<void>;
  release(): void;
}

type BotStorePort = Pick<BotStore, "get">;
type ChatStorePort = Pick<ChatStore, "get"> & Partial<Pick<ChatStore, "getMeta">>;
type CapabilityStorePort = Pick<
  BotCapabilityStore,
  "admit" | "getBotBinding" | "getBotPolicy" | "getChatPolicy" | "assertAuthorityBindingsCurrent"
> & {
  getBotVisionModelAuthority?(
    botId: string,
  ): ReturnType<BotCapabilityStore["getBotVisionModelAuthority"]>;
};
type CatalogPort = Pick<BotCapabilityCatalogMainService, "snapshotForRuntime">;
type ManagedWorkspacePort = Pick<BotManagedWorkspaceCore, "resolve" | "revalidate">;

export interface BotRuntimeAuthorityDependencies {
  botStore: BotStorePort;
  chatStore: ChatStorePort;
  capabilityStore: CapabilityStorePort;
  catalog: CatalogPort;
  managedWorkspace: ManagedWorkspacePort;
  inventoryLeases?: Pick<BotRuntimeInventoryLeaseRegistry, "acquire">;
  skillsEnabled?(): Promise<boolean>;
  /** Replaces `BOT_RUNTIME_NOTICE_REQUIRED_MESSAGE` with this host's own fix. */
  noticeRequiredMessage?: string;
}

function fail(classification: BotRuntimeAuthorityFailure): never {
  throw new BotRuntimeAuthorityError(classification);
}

/** Drift of the Bot-owned provider/model gets its own, actionable classification. */
function bindingDriftClassification(error: unknown): BotRuntimeAuthorityFailure {
  return error instanceof BotCapabilityBindingDriftError &&
    error.issues.some(({ group }) => group === "provider" || group === "model")
    ? "model_changed"
    : "capability_changed";
}

function freezeDeep<T>(value: T): T {
  if (!value || typeof value !== "object" || Object.isFrozen(value)) return value;
  for (const child of Object.values(value as Record<string, unknown>)) freezeDeep(child);
  return Object.freeze(value);
}

function providerAuthority(provider: BoundBotProviderModel): BotRuntimeProviderAuthority {
  return {
    sourceProviderId: provider.sourceProviderId,
    sourceModelId: provider.sourceModelId,
    connectionFingerprint: provider.connectionFingerprint,
    providerExactFingerprint: provider.providerExactFingerprint,
    modelFingerprint: provider.modelFingerprint,
    modelExactFingerprint: provider.modelExactFingerprint,
  };
}

function scopeAuthority(
  scope: BotCatalogFileScopeResource | BoundBotFileScope,
): BotRuntimeFileScopeAuthority {
  return {
    sourceId: scope.sourceId,
    scopeFingerprint: scope.scopeFingerprint,
    exactFingerprint: scope.exactFingerprint,
  };
}

function fileAuthority(
  scopes: readonly (BotCatalogFileScopeResource | BoundBotFileScope)[],
): BotRuntimeFileAuthority {
  const available = scopes.filter((scope) => scope.option.available);
  const fullMac = available.find((scope) => scope.option.kind === "full_mac");
  // Full Mac includes the Bot's managed home, but the home remains the normal
  // working/default location. The Full Mac selector is an authority ceiling,
  // not a request to replace the Bot's cwd with the filesystem root.
  const botHome = Boolean(fullMac) || available.some((scope) => scope.option.kind === "bot_home");
  const approvedLocations = available
    .filter((scope) => scope.option.kind === "approved_location")
    .map(scopeAuthority);
  return {
    mode: fullMac ? "full_mac" : botHome || approvedLocations.length > 0 ? "scoped" : "off",
    botHome,
    ...(fullMac ? { fullMac: scopeAuthority(fullMac) } : {}),
    approvedLocations,
  };
}

function toolAuthority(
  tool: BotCatalogConnectionResource["tools"][number] | BoundBotConnection["tools"][number],
): BotRuntimeMcpToolAuthority {
  return {
    toolId: tool.exactFingerprint,
    name: tool.name,
    effect: tool.effect,
    inputSchemaFingerprint: tool.inputSchemaFingerprint,
    outputSchemaFingerprint: tool.outputSchemaFingerprint,
    effectFingerprint: tool.effectFingerprint,
    exactFingerprint: tool.exactFingerprint,
  };
}

function connectionAuthority(
  connection: BotCatalogConnectionResource | BoundBotConnection,
): BotRuntimeConnectionAuthority {
  return {
    sourceId: connection.sourceId,
    connectionFingerprint: connection.connectionFingerprint,
    toolsetFingerprint: connection.toolsetFingerprint,
    exactFingerprint: connection.exactFingerprint,
    tools: connection.tools.map(toolAuthority),
  };
}

function skillAuthority(skill: BotCatalogSkillResource | BoundBotSkill): BotRuntimeSkillAuthority {
  return {
    sourceId: skill.sourceId,
    identityFingerprint: skill.identityFingerprint,
    contentFingerprint: skill.contentFingerprint,
    exactFingerprint: skill.exactFingerprint,
  };
}

function otherAuthority(
  capability: BotCatalogOrdinaryCapabilityResource | BoundBotOrdinaryCapability,
): BotRuntimeOtherAuthority {
  return {
    kind: capability.kind,
    capabilityFingerprint: capability.capabilityFingerprint,
    exactFingerprint: capability.exactFingerprint,
  };
}

function customBinding(
  admission: BotCapabilityAdmission,
  snapshot: BotCapabilityCatalogSnapshot,
  skillsEnabled: boolean,
  routineModelGrant?: BotRoutineModelGrant,
): BoundBotCustomSelection {
  if (!admission.effectiveCustom) fail("access_unavailable");
  try {
    return bindBotCustomSelection({
      selection: {
        ...admission.effectiveCustom,
        ...(!skillsEnabled ? { skillIds: [] } : {}),
        ...(routineModelGrant
          ? {
              providerId: inspectBotRoutineModelGrant(routineModelGrant).binding.providerOption.id,
              modelId: inspectBotRoutineModelGrant(routineModelGrant).binding.modelOption.id,
            }
          : {}),
      },
      catalogRevision: snapshot.catalog.revision,
      snapshot,
    });
  } catch {
    return fail("capability_changed");
  }
}

function assertProviderMatchesChat(chat: ChatMeta, provider: BotRuntimeProviderAuthority): void {
  if (chat.providerId !== provider.sourceProviderId || chat.model !== provider.sourceModelId) {
    fail("provider_mismatch");
  }
}

function managedHomeAuthority(
  workspace: BotManagedWorkspaceResolution,
): BotRuntimeManagedHomeAuthority {
  return {
    botId: workspace.botId,
    workspaceId: workspace.workspaceId,
    createdAt: workspace.createdAt,
    incarnation: { ...workspace.incarnation },
  };
}

function buildAuthority(input: {
  audienceId: string;
  bot: BotDefinition;
  chat: ChatMeta;
  workspace: BotManagedWorkspaceResolution;
  admission: BotCapabilityAdmission;
  snapshot: BotCapabilityCatalogSnapshot;
  skillsEnabled: boolean;
  routineModelGrant?: BotRoutineModelGrant;
}): BotRuntimeEffectiveAuthority {
  const { admission, snapshot, chat } = input;
  if (!admission.chat) fail("access_unavailable");
  const custom = admission.effectiveCustom !== undefined;
  if (!admission.modelAuthority) fail("access_unavailable");
  // Provider/model authority is Bot-owned for both Full and Custom access.
  // The Chat fields are a durable execution mirror and must agree exactly;
  // they must never become an authority fallback when the Bot binding is absent.
  const provider = providerAuthority(admission.modelAuthority.binding);
  if (!input.routineModelGrant) assertProviderMatchesChat(chat, provider);

  // Effective Custom access may come from either the Bot or its canonical
  // Chat reduction. Keep accessMode and all non-model grants based on that
  // effective ceiling, independently of the Bot-owned model authority above.
  let files: BotRuntimeFileAuthority;
  let shell: BotRuntimeEffectiveAuthority["shell"];
  let connections: BotRuntimeConnectionAuthority[];
  let skills: BotRuntimeSkillAuthority[];
  let otherCapabilities: BotRuntimeOtherAuthority[];
  if (!custom) {
    files = fileAuthority(snapshot.resources.fileScopes.filter(({ option }) => option.available));
    shell = snapshot.resources.shell.available
      ? {
          enabled: true,
          shellFingerprint: snapshot.resources.shell.shellFingerprint,
          exactFingerprint: snapshot.resources.shell.exactFingerprint,
        }
      : { enabled: false };
    connections = snapshot.resources.connections
      .filter(({ option }) => option.available)
      .map(connectionAuthority);
    skills = input.skillsEnabled
      ? snapshot.resources.skills.filter(({ option }) => option.available).map(skillAuthority)
      : [];
    otherCapabilities = snapshot.resources.otherCapabilities
      .filter(
        ({ kind, option }) =>
          option.available &&
          (kind !== "web" ||
            (admission.policy.accessMode === "full" && admission.policy.webSearchEnabled === true)),
      )
      .map(otherAuthority);
  } else {
    const binding = customBinding(
      admission,
      snapshot,
      input.skillsEnabled,
      input.routineModelGrant,
    );
    files = fileAuthority(binding.fileScopes);
    shell = binding.shell
      ? {
          enabled: true,
          shellFingerprint: binding.shell.shellFingerprint,
          exactFingerprint: binding.shell.exactFingerprint,
        }
      : { enabled: false };
    connections = binding.connections.map(connectionAuthority);
    skills = binding.skills.map(skillAuthority);
    otherCapabilities = binding.otherCapabilities
      .filter(
        ({ kind }) =>
          kind !== "web" ||
          admission.policy.accessMode !== "full" ||
          admission.policy.webSearchEnabled === true,
      )
      .map(otherAuthority);
  }
  return freezeDeep({
    audienceId: input.audienceId,
    botId: input.bot.id,
    chatId: chat.id,
    accessMode: custom ? "custom" : "full",
    botPolicy: {
      revision: admission.policy.revision,
      epoch: `epoch:${admission.policy.policyEpoch}`,
    },
    chatPolicy: {
      mode: admission.chat.mode,
      revision: admission.chat.revision,
      epoch: `epoch:${admission.chat.policyEpoch}`,
    },
    catalogRevision: snapshot.catalog.revision,
    provider,
    ...(admission.visionModelAuthority
      ? { visionProvider: providerAuthority(admission.visionModelAuthority.binding) }
      : {}),
    files,
    shell,
    connections,
    skills,
    otherCapabilities,
    managedHome: managedHomeAuthority(input.workspace),
    workingDirectory: input.workspace.homePath,
  });
}

function sameIdentity(
  bot: BotDefinition | null,
  chat: ChatMeta | null,
  expected: BotRuntimeEffectiveAuthority,
): boolean {
  return Boolean(
    bot &&
    bot.id === expected.botId &&
    chat &&
    chat.id === expected.chatId &&
    chat.botId === expected.botId &&
    chat.providerId === expected.provider.sourceProviderId &&
    chat.model === expected.provider.sourceModelId,
  );
}

function samePolicy(
  botPolicy: BotAccessView,
  chatPolicy: BotChatAccessView,
  expected: BotRuntimeEffectiveAuthority,
): boolean {
  return (
    botPolicy.botId === expected.botId &&
    botPolicy.revision === expected.botPolicy.revision &&
    botPolicy.policyEpoch === expected.botPolicy.epoch &&
    chatPolicy.botId === expected.botId &&
    chatPolicy.chatId === expected.chatId &&
    chatPolicy.revision === expected.chatPolicy.revision
  );
}

async function resolveIdentities(
  deps: BotRuntimeAuthorityDependencies,
  botId: string,
  chatId: string,
): Promise<{ bot: BotDefinition; chat: ChatMeta }> {
  const [bot, chat] = await Promise.all([
    deps.botStore.get(botId),
    deps.chatStore.getMeta ? deps.chatStore.getMeta(chatId) : deps.chatStore.get(chatId),
  ]);
  if (!bot) fail("bot_unavailable");
  if (!chat || chat.botId !== botId) fail("chat_unavailable");
  return { bot, chat };
}

async function retainedBinding(
  deps: BotRuntimeAuthorityDependencies,
  botId: string,
): Promise<readonly BoundBotCustomSelection[] | undefined> {
  const binding = await deps.capabilityStore.getBotBinding(botId);
  return binding ? [binding] : undefined;
}

async function retainedProviders(
  deps: BotRuntimeAuthorityDependencies,
  botId: string,
  chat: ChatMeta,
): Promise<readonly BotRetainedProvider[]> {
  const vision = await deps.capabilityStore.getBotVisionModelAuthority?.(botId);
  return [
    ...retainedBotProviderForChat(chat),
    ...(vision
      ? [
          {
            sourceProviderId: vision.binding.sourceProviderId,
            sourceModelId: vision.binding.sourceModelId,
          },
        ]
      : []),
  ];
}

/**
 * Attempts per admission. A legitimate global inventory mutation (credential
 * login, settings save, skill edit) can land while the fresh catalog snapshot
 * is being taken; the admission is retried under a fresh lease rather than
 * failing a turn that nothing about this Bot invalidated.
 */
const ADMISSION_ATTEMPTS = 3;

/** Internal: the inventory lease was fenced while this admission was assembled. */
class InventoryFencedDuringAdmission extends Error {}

/** Main-owned turn/effect admission resolver. This service must never be exposed over IPC. */
export class BotRuntimeAuthorityResolver {
  constructor(private readonly deps: BotRuntimeAuthorityDependencies) {}

  async admit(input: {
    audienceId: string;
    botId: string;
    chatId: string;
    routineModelGrant?: BotRoutineModelGrant;
  }): Promise<BotRuntimeAuthorityAdmission> {
    for (let attempt = 1; ; attempt += 1) {
      try {
        return await this.admitOnce(input, attempt < ADMISSION_ATTEMPTS);
      } catch (error) {
        if (!(error instanceof InventoryFencedDuringAdmission)) throw error;
      }
    }
  }

  private async admitOnce(
    input: {
      audienceId: string;
      botId: string;
      chatId: string;
      routineModelGrant?: BotRoutineModelGrant;
    },
    canRetry: boolean,
  ): Promise<BotRuntimeAuthorityAdmission> {
    let lease: BotCapabilityAuthorityLease | undefined;
    let inventoryLease: BotRuntimeInventoryLease | undefined;
    try {
      inventoryLease = (this.deps.inventoryLeases ?? botRuntimeInventoryLeases).acquire();
      const skillsEnabled = await (this.deps.skillsEnabled?.() ?? Promise.resolve(true));
      inventoryLease.assertCurrent();
      const { bot, chat } = await resolveIdentities(this.deps, input.botId, input.chatId);
      const routine = input.routineModelGrant
        ? inspectBotRoutineModelGrant(input.routineModelGrant)
        : undefined;
      if (routine) {
        if (routine.claim.botId !== input.botId) fail("provider_mismatch");
        await routine.assertCurrent();
      }
      let workspace: BotManagedWorkspaceResolution;
      try {
        workspace = await this.deps.managedWorkspace.resolve(input.botId);
      } catch {
        fail("managed_home_changed");
      }
      // Legacy Bot chats intentionally retain their visible historical
      // workspace identity. Authority is bound by Bot/chat/policy identity;
      // execution is always projected into the independently verified home.
      let snapshot: BotCapabilityCatalogSnapshot;
      try {
        snapshot = await this.deps.catalog.snapshotForRuntime({
          botId: input.botId,
          retainedBindings: await retainedBinding(this.deps, input.botId),
          retainedProviders: [
            ...(await retainedProviders(this.deps, input.botId, chat)),
            ...(routine
              ? [
                  {
                    sourceProviderId: routine.binding.sourceProviderId,
                    sourceModelId: routine.binding.sourceModelId,
                  },
                ]
              : []),
          ],
        });
      } catch {
        fail("capability_changed");
      }
      inventoryLease.assertCurrent();
      let capabilityAdmission: BotCapabilityAdmission;
      try {
        capabilityAdmission = await this.deps.capabilityStore.admit({
          audienceId: input.audienceId,
          botId: input.botId,
          chatId: input.chatId,
          snapshot,
          skillsEnabled,
          routineModelGrant: input.routineModelGrant,
        });
      } catch (error) {
        if (
          error instanceof BotCapabilityBindingDriftError ||
          error instanceof BotCapabilityValidationError
        ) {
          fail(bindingDriftClassification(error));
        }
        // By name: the store may come from another module instance.
        if (error instanceof Error && error.name === "BotCapabilityNoticeRequiredError") {
          throw new BotRuntimeAuthorityError(
            "access_unavailable",
            this.deps.noticeRequiredMessage ?? BOT_RUNTIME_NOTICE_REQUIRED_MESSAGE,
            { noticeRequired: true },
          );
        }
        throw error;
      }
      lease = capabilityAdmission.lease;
      inventoryLease.assertCurrent();
      const authority = buildAuthority({
        audienceId: input.audienceId,
        bot,
        chat,
        workspace,
        admission: capabilityAdmission,
        snapshot,
        skillsEnabled,
        routineModelGrant: input.routineModelGrant,
      });
      let released = false;
      const signal = AbortSignal.any([lease.signal, inventoryLease.signal]);
      const release = () => {
        if (released) return;
        released = true;
        lease!.release();
        inventoryLease!.release();
      };
      return Object.freeze({
        authority,
        signal,
        revalidateBeforeEffect: async () => {
          try {
            if (released) fail("capability_changed");
            try {
              lease!.assertCurrent();
              inventoryLease!.assertCurrent();
            } catch {
              fail("capability_changed");
            }
            const current = await resolveIdentities(this.deps, input.botId, input.chatId);
            if (routine) {
              await routine.assertCurrent();
              if (
                current.bot.id !== bot.id ||
                current.chat.id !== chat.id ||
                current.chat.botId !== bot.id ||
                current.chat.providerId !== chat.providerId ||
                current.chat.model !== chat.model
              )
                fail("capability_changed");
            } else if (!sameIdentity(current.bot, current.chat, authority))
              fail("capability_changed");
            const [botPolicy, chatPolicy] = await Promise.all([
              this.deps.capabilityStore.getBotPolicy(input.botId),
              this.deps.capabilityStore.getChatPolicy(input.chatId),
            ]);
            if (!samePolicy(botPolicy, chatPolicy, authority)) fail("capability_changed");
            try {
              await this.deps.managedWorkspace.revalidate(workspace);
            } catch {
              fail("managed_home_changed");
            }
            const currentSnapshot = await this.deps.catalog.snapshotForRuntime({
              botId: input.botId,
              retainedBindings: await retainedBinding(this.deps, input.botId),
              retainedProviders: [
                ...(await retainedProviders(this.deps, input.botId, current.chat)),
                ...(routine
                  ? [
                      {
                        sourceProviderId: routine.binding.sourceProviderId,
                        sourceModelId: routine.binding.sourceModelId,
                      },
                    ]
                  : []),
              ],
            });
            if (currentSnapshot.catalog.revision !== authority.catalogRevision) {
              fail("capability_changed");
            }
            try {
              await this.deps.capabilityStore.assertAuthorityBindingsCurrent({
                botId: input.botId,
                chatId: input.chatId,
                snapshot: currentSnapshot,
                skillsEnabled,
                routineModelGrant: input.routineModelGrant,
              });
            } catch (error) {
              fail(bindingDriftClassification(error));
            }
            try {
              lease!.assertCurrent();
              inventoryLease!.assertCurrent();
            } catch {
              fail("capability_changed");
            }
          } catch (error) {
            release();
            if (error instanceof BotRuntimeAuthorityError) throw error;
            fail("capability_changed");
          }
        },
        release,
      });
    } catch (error) {
      lease?.release();
      inventoryLease?.release();
      if (canRetry && inventoryLease?.signal.aborted) throw new InventoryFencedDuringAdmission();
      if (error instanceof BotRuntimeAuthorityError) throw error;
      fail("access_unavailable");
    }
  }
}

export function createBotRuntimeAuthorityResolver(
  dependencies: BotRuntimeAuthorityDependencies,
): BotRuntimeAuthorityResolver {
  return new BotRuntimeAuthorityResolver(dependencies);
}
