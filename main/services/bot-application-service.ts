import { newChatUuid } from "../../renderer/shared/chat-identity.js";
import { createHash, randomUUID } from "node:crypto";
import path from "node:path";
import type { BotAllowedEntry } from "../../renderer/shared/tool-approval-scope.js";
import { withoutBotHandoffControls } from "../../renderer/shared/bot-handoffs.js";
import { nextBotFileScopeIds } from "../../renderer/shared/bot-capabilities.js";
import type { BotRoutineThinkingLevel } from "../../renderer/shared/bot-routine-models.js";
import {
  botAccessRootInventoryRevision,
  resolveBotAccessTarget,
  type BotAccessTargetDeps,
} from "./bot-runtime/bot-access-target.js";
import type { AidenRemoteApprovedRoot } from "./aiden-remote-state.js";
import type {
  BotFolderApprovalReceipt,
  BotFolderGrantInput,
  BotFolderGrantJournal,
  BotFolderGrantRecord,
} from "./bot-folder-grant-journal.js";
import { BotFolderGrantReplayStaleError } from "./bot-folder-grant-journal.js";
import { BotAccessRequestStaleError } from "./bot-runtime/bot-access-requests.js";
import { analyticsBotPresetId } from "./analytics/analytics-ids.js";
import { captureAnalyticsReporter } from "./analytics/analytics-report.js";
import { countBucket } from "./analytics/analytics-sanitize.js";
import { BotRuntimeInventoryLeaseInvalidError } from "./bot-runtime-inventory-lease.js";
import type {
  BotAccessUpdate,
  BotChatAccessUpdate,
  BotNoticeAcknowledgement,
} from "../../renderer/shared/bot-capabilities.js";
import type { BotCreateInput, BotDefinition, BotUpdateInput } from "../../renderer/shared/bots.js";
import { finalizeBotCapabilityCatalog } from "./bot-capability-catalog-core.js";
import type { BotCapabilityCatalogMainService } from "./bot-capability-catalog-main.js";
import {
  retainedBotProviderForChat,
  type BotRetainedProvider,
} from "./bot-capability-retained-provider.js";
import type { BotCapabilityStore } from "./bot-capability-store.js";
import { BotCapabilityUnavailableError } from "./bot-capability-store-core.js";
import type {
  BotLifecycleJournalCore,
  BotLifecycleOperation,
  BotLifecycleStage,
} from "./bot-lifecycle-journal-core.js";
import { mintBotLifecycleOperationId } from "./bot-lifecycle-journal.js";
import type {
  BotManagedWorkspaceCore,
  BotManagedWorkspaceReservation,
  BotManagedWorkspaceResolution,
} from "./bot-managed-workspace-core.js";
import type { BotMutationGate } from "./bot-mutation-gate.js";
import type { BotStore } from "./bot-store-core.js";
import type { ChatStore } from "./chat-store-core.js";
import type { Chat, ChatMeta } from "./types.js";
import { selectCanonicalBotChat } from "./bot-canonical-chat.js";

const STAGES = {
  create_bot: ["prepared", "workspace_provisioned", "policy_committed", "identity_committed"],
  create_chat: ["prepared", "policy_committed", "chat_committed"],
  copy_chat: ["prepared", "policy_committed", "chat_committed"],
  delete_chat: ["prepared", "authority_fenced", "chat_deleted", "policy_removed"],
  delete_bot: ["prepared", "identity_deleted"],
  update_model: ["prepared", "policy_committed", "chat_committed"],
} as const satisfies Partial<Record<BotLifecycleOperation["kind"], readonly BotLifecycleStage[]>>;

/** Stages of the retired archive/restore operations, for closing legacy entries. */
const STAGES_LEGACY = {
  archive_bot: ["prepared", "authority_archived", "identity_archived"],
  restore_bot: ["prepared", "identity_restored", "authority_restored"],
} as const satisfies Partial<Record<BotLifecycleOperation["kind"], readonly BotLifecycleStage[]>>;

const INVENTORY_SAVE_ATTEMPTS = 3;

type BotStorePort = Pick<
  BotStore,
  "list" | "get" | "createWithId" | "update" | "delete" | "storedIds" | "legacyArchivedIds"
>;

type ChatStorePort = Pick<
  ChatStore,
  | "list"
  | "get"
  | "create"
  | "copyVisibleHistory"
  | "remove"
  | "clearMessages"
  | "listByBot"
  | "setBotModelSelection"
> &
  Partial<Pick<ChatStore, "getMeta" | "getWithImageReferences">>;

type CapabilityStorePort = Pick<
  BotCapabilityStore,
  | "initialize"
  | "noticeStatus"
  | "acknowledgeNotice"
  | "revokeNoticeAudience"
  | "auditBotInventory"
  | "migrateLegacyBotsToFull"
  | "getBotPolicy"
  | "getBotWebSearchEnabled"
  | "getBotAuthorityStatus"
  | "assertBotAuthorityMatchesIdentity"
  | "deleteBotAuthority"
  | "getBotBinding"
  | "getBotModelAuthority"
  | "assertAuthorityBindingsCurrent"
  | "admit"
  | "createBotPolicy"
  | "updateBotPolicy"
  | "getChatPolicy"
  | "createChatPolicy"
  | "updateChatPolicy"
  | "copyChatPolicy"
  | "deleteChatPolicy"
  | "rollbackUncommittedBotPolicy"
  | "invalidateBotAuthority"
  | "invalidateChatAuthority"
> &
  Partial<Pick<BotCapabilityStore, "getBotVisionModelAuthority" | "isLegacyMigrationSealed">>;

type ManagedWorkspacePort = Pick<
  BotManagedWorkspaceCore,
  | "reserve"
  | "provision"
  | "reconcileProvision"
  | "resolve"
  | "listBindings"
  | "audit"
  | "rollbackProvision"
  | "deleteHome"
>;

type LifecycleJournalPort = Pick<
  BotLifecycleJournalCore,
  "begin" | "checkpoint" | "complete" | "rollback" | "listPending"
>;

type CatalogPort = Pick<
  BotCapabilityCatalogMainService,
  "snapshot" | "snapshotForRuntime" | "bindCustom" | "reconcile"
> &
  Partial<Pick<BotCapabilityCatalogMainService, "bindProviderModel">>;

export interface BotApplicationDependencies {
  /**
   * Root ownership is durable before policy publication. The lock also covers
   * ordinary access saves and phone approvals, so compensation cannot race a
   * second Bot selecting the root. removeOwned must compare the operation id
   * and botsOnly marker atomically and must never delete the filesystem folder.
   */
  approvedFolders?: {
    list(): Promise<readonly AidenRemoteApprovedRoot[]>;
    add(
      folderPath: string,
      input: {
        operationId: string;
        rootId: string;
        expectedIdentity: { device: string; inode: string };
        assertCurrent(): void;
      },
    ): Promise<{ id: string }>;
    removeOwned(rootId: string, operationId: string): Promise<boolean>;
    withInventoryLock<T>(action: () => Promise<T>): Promise<T>;
    target: Pick<BotAccessTargetDeps, "homeDirectory" | "privateRoots">;
    journal: BotFolderGrantJournal;
  };
  botStore: BotStorePort;
  chatStore: ChatStorePort;
  capabilityStore: CapabilityStorePort;
  catalog: CatalogPort;
  /** The thinking levels a provider model can run; throws when its metadata is unavailable. */
  modelThinkingLevels?(
    sourceProviderId: string,
    sourceModelId: string,
  ): Promise<BotRoutineThinkingLevel[]>;
  managedWorkspace: ManagedWorkspacePort;
  lifecycleJournal: LifecycleJournalPort;
  migrationSeal: {
    isSealed(): Promise<boolean>;
    seal(): Promise<void>;
  };
  mutationGate: Pick<BotMutationGate, "run">;
  inventoryLeases?: {
    acquire(): { assertCurrent(): void; release(): void };
  };
  /**
   * Production deletion owns active-run cancellation and private runtime-effect
   * cleanup. Tests may omit it and exercise the underlying ChatStore directly.
   */
  deleteChatWithEffects?: (
    chatId: string,
    assertCurrent: (chat: Chat | null) => void | Promise<void>,
    onDeletionRollForward?: () => void,
  ) => Promise<void>;
  /** Bot delete: erase the Bot's canonical photo (every revision). Idempotent. */
  deleteBotPhoto?: (botId: string) => Promise<void>;
  /**
   * The Bot's own rules on the rules page go with it. A failure (an unreadable
   * rules file) never stops the deletion; the page then lists them to remove.
   */
  forgetBotApprovalRules?: (botId: string) => Promise<void>;
  /** Bot delete: close the Bot's browser tabs and clear its browser profile (cookies, storage, cache). Idempotent. */
  deleteBotBrowserProfile?(botId: string): Promise<void>;
  /**
   * One-time startup wipe of transcripts written by the retired Bot run path.
   * Production persists `isDone` in a marker file so it never repeats.
   */
  legacyTranscriptWipe?: {
    isDone(): Promise<boolean>;
    markDone(): Promise<void>;
    /** Remove the chat's private Pi JSONL journal. */
    clearChatJournal(chatId: string): Promise<void>;
  };
  onBotCreated?: (bot: BotDefinition) => void;
  mintBotId?(): string;
  mintChatId?(): string;
  mintOperationId?(): string;
}

interface UpdateBotAccessInput {
  audienceId: string;
  botId: string;
  expectedRevision: string;
  access: BotAccessUpdate;
  refuseDriftedGrants?: boolean | { message: string };
  /**
   * A paired device's change (Aiden Remote): moving a Full Bot to Custom never
   * adds Web search that Full did not grant. The wire carries no capability
   * kind, so the host drops the web grant itself rather than trust a label.
   */
  noWiderThanFull?: true;
}
export const BOT_FOLDER_GRANT_DRIFT_MESSAGE =
  "Some of this Bot's access changed since you last saved it. Review it in the Bot's settings first.";

export interface CreateBotApplicationInput {
  audienceId: string;
  /** A pre-minted id (Start Chat saves it under its key first); omitted mints one. */
  botId?: string;
  bot: BotCreateInput;
  /** The template this was made from, for usage data only. */
  presetId?: string;
  /** Where on the desktop it was made, for usage data only: New bot, a Template or onboarding's first Bot. */
  source?: "new" | "template" | "onboarding";
  /** Omitted means the foreground Full Access default. */
  access?: BotAccessUpdate;
  /**
   * Grants Web Search to a Full Access Bot whose access names no Web choice.
   * Only surfaces that disclose Web Search (desktop starters) set this.
   */
  grantFullWebSearch?: boolean;
}

export interface CreateBotChatApplicationInput {
  audienceId: string;
  botId: string;
  providerId?: string;
  model?: string;
  /** Main-only fixed identity used by durable external-surface bindings. */
  chatId?: string;
  /** Main-owned owner/transport lease check, repeated at ChatStore's atomic commit. */
  assertCurrent?: () => void;
}

export interface CopyBotChatApplicationInput {
  botId: string;
  sourceChatId: string;
  throughAssistantMessageId?: string;
  /** Main-owned owner/transport lease check, repeated at ChatStore's atomic commit. */
  assertCurrent?: () => void;
}

export class BotApplicationUnavailableError extends Error {
  readonly name = "BotApplicationUnavailableError";

  constructor(readonly reason: "missing") {
    super("This Bot is no longer available.");
  }
}

export class BotHistoricalChatReadOnlyError extends Error {
  readonly name = "BotHistoricalChatReadOnlyError";

  constructor() {
    super("Historical Bot chats are read-only.");
  }
}

export class BotPersistentChatDeletionError extends Error {
  readonly name = "BotPersistentChatDeletionError";

  constructor() {
    super("A Bot's persistent chat cannot be deleted independently. Delete the Bot instead.");
  }
}

function withCurrentCatalogRevision<T extends { catalogRevision: string }>(
  access: T,
  catalogRevision: string,
): T {
  return access.catalogRevision === catalogRevision ? access : { ...access, catalogRevision };
}

function createReservation(operation: BotLifecycleOperation): BotManagedWorkspaceReservation {
  if (
    operation.kind !== "create_bot" ||
    !("workspaceId" in operation.subject) ||
    !("workspaceCreatedAt" in operation.subject)
  ) {
    throw new Error("Bot create recovery is missing its managed-home reservation.");
  }
  return {
    botId: operation.botId,
    workspaceId: operation.subject.workspaceId,
    createdAt: operation.subject.workspaceCreatedAt,
  };
}

function lifecycleChatId(operation: BotLifecycleOperation): string {
  if (!("chatId" in operation.subject)) {
    throw new Error("Bot chat recovery is missing its chat identity.");
  }
  return operation.subject.chatId;
}

function lifecycleCreateChatWorkspaceId(operation: BotLifecycleOperation): string {
  if (
    operation.kind !== "create_chat" ||
    !("workspaceId" in operation.subject) ||
    typeof operation.subject.workspaceId !== "string"
  ) {
    throw new Error("Bot chat recovery is missing its workspace identity.");
  }
  return operation.subject.workspaceId;
}

function copiedChatIds(operation: BotLifecycleOperation): {
  sourceChatId: string;
  targetChatId: string;
} {
  if (!("sourceChatId" in operation.subject) || !("targetChatId" in operation.subject)) {
    throw new Error("Bot copy recovery is missing its chat identities.");
  }
  return {
    sourceChatId: operation.subject.sourceChatId,
    targetChatId: operation.subject.targetChatId,
  };
}

/** A fresh Bot id. */
export function newBotId(): string {
  return `bot:${randomUUID()}`;
}

export function createBotApplicationService(deps: BotApplicationDependencies) {
  const accessListeners = new Set<(botId: string) => void>();
  const mintBotId = deps.mintBotId ?? newBotId;
  const mintChatId = deps.mintChatId ?? (() => newChatUuid(randomUUID));
  const mintOperationId = deps.mintOperationId ?? mintBotLifecycleOperationId;
  let initializePromise: Promise<void> | undefined;
  let recoveryFailure: unknown;

  // Counted in the background, so a slow store cannot hold the new Bot back.
  const reportBotCreated = (
    presetId: string | undefined,
    source: CreateBotApplicationInput["source"],
  ): void => {
    const report = captureAnalyticsReporter();
    void deps.botStore.list().then(
      (bots) =>
        report("bot_created", {
          preset_id: analyticsBotPresetId(presetId),
          bot_count: countBucket(bots.length),
          ...(source === undefined ? {} : { source }),
        }),
      () => undefined,
    );
  };

  const removeChat = (
    chatId: string,
    assertCurrent: (chat: Chat | null) => void | Promise<void>,
    onDeletionRollForward?: () => void,
  ): Promise<void> =>
    deps.deleteChatWithEffects
      ? deps.deleteChatWithEffects(chatId, assertCurrent, onDeletionRollForward)
      : deps.chatStore.remove(chatId, assertCurrent);

  const advance = async (
    operation: BotLifecycleOperation,
    target: BotLifecycleStage,
  ): Promise<BotLifecycleOperation> => {
    const stages: readonly BotLifecycleStage[] =
      operation.kind in STAGES ? STAGES[operation.kind as keyof typeof STAGES] : [];
    let current: BotLifecycleOperation = operation;
    let index = stages.indexOf(current.stage as never);
    const targetIndex = stages.indexOf(target as never);
    if (index < 0 || targetIndex < 0) {
      throw new Error("Bot lifecycle journal contains an invalid checkpoint.");
    }
    if (index > targetIndex) return current;
    while (index < targetIndex) {
      const next = stages[index + 1]!;
      current = await deps.lifecycleJournal.checkpoint(current.operationId, current.stage, next);
      index += 1;
    }
    return current;
  };

  const snapshotForAudience = (
    audienceId: string,
    botId?: string,
    retainedProviders?: readonly BotRetainedProvider[],
  ) => deps.catalog.snapshot({ audienceId, botId, retainedProviders });

  const retainedVisionProvider = async (botId: string): Promise<BotRetainedProvider[]> => {
    const vision = await deps.capabilityStore.getBotVisionModelAuthority?.(botId);
    return vision
      ? [
          {
            sourceProviderId: vision.binding.sourceProviderId,
            sourceModelId: vision.binding.sourceModelId,
          },
        ]
      : [];
  };

  const bindVisionModel = async (
    input: Parameters<BotCapabilityCatalogMainService["bindProviderModel"]>[0],
  ) => {
    if (!deps.catalog.bindProviderModel) {
      throw new Error("The companion vision model binder is unavailable.");
    }
    return deps.catalog.bindProviderModel(input);
  };

  const withInventoryLease = async <Result>(
    action: (assertCurrent: () => void) => Promise<Result>,
  ): Promise<Result> => {
    const lease = deps.inventoryLeases?.acquire();
    try {
      return await action(() => lease?.assertCurrent());
    } finally {
      lease?.release();
    }
  };

  /**
   * Configuration saves may race a legitimate provider, credential, MCP, or
   * skill inventory mutation. Never publish against the stale snapshot: retry
   * the complete read/bind/write transaction under a fresh lease instead.
   */
  const withFreshInventoryLease = async <Result>(
    action: (assertCurrent: () => void) => Promise<Result>,
  ): Promise<Result> => {
    for (let attempt = 1; ; attempt += 1) {
      try {
        return await withInventoryLease(action);
      } catch (error) {
        if (
          !(error instanceof BotRuntimeInventoryLeaseInvalidError) ||
          attempt >= INVENTORY_SAVE_ATTEMPTS
        ) {
          throw error;
        }
      }
    }
  };

  const beginPending = async (
    input: Parameters<LifecycleJournalPort["begin"]>[0],
  ): Promise<BotLifecycleOperation> => {
    const lookup = await deps.lifecycleJournal.begin(input);
    if (lookup.status !== "pending") {
      throw new Error("A newly minted Bot lifecycle operation was already completed.");
    }
    return lookup.operation;
  };

  const accessForCreate = async (
    audienceId: string,
    requested: BotAccessUpdate | undefined,
    grantFullWebSearch = false,
  ) => {
    const snapshot = await snapshotForAudience(audienceId);
    // Audience-safe IDs are revalidated against this exact fresh snapshot.
    // A stale wizard revision can therefore be rebased without accepting a
    // removed or changed provider, model, connection, skill, or file scope.
    let access: BotAccessUpdate = requested
      ? withCurrentCatalogRevision(requested, snapshot.catalog.revision)
      : {
          accessMode: "full",
          catalogRevision: snapshot.catalog.revision,
          confirmedForeground: true,
        };
    if (
      grantFullWebSearch &&
      access.accessMode === "full" &&
      access.webSearchEnabled === undefined
    ) {
      access = { ...access, webSearchEnabled: true };
    }
    if (
      access.accessMode === "full" &&
      access.providerId === undefined &&
      access.modelId === undefined
    ) {
      const provider = snapshot.catalog.providers.find(
        (candidate) => candidate.available && candidate.models.some((model) => model.available),
      );
      const model = provider?.models.find((candidate) => candidate.available);
      if (!provider || !model) {
        throw new BotCapabilityUnavailableError(
          "A new Bot requires an available provider and model.",
        );
      }
      access = {
        ...access,
        providerId: provider.id,
        modelId: model.id,
      };
    }
    const binding =
      access.accessMode === "custom"
        ? await deps.catalog.bindCustom({
            audienceId,
            selection: access.custom,
            catalogRevision: access.catalogRevision,
            snapshot,
          })
        : undefined;
    const modelBinding =
      access.accessMode === "full" && access.providerId && access.modelId
        ? (
            await deps.catalog.bindCustom({
              audienceId,
              selection: {
                providerId: access.providerId,
                modelId: access.modelId,
                fileScopeIds: [],
                shellEnabled: false,
                connectionIds: [],
                skillIds: [],
                otherCapabilityIds: [],
              },
              catalogRevision: access.catalogRevision,
              snapshot,
            })
          ).provider
        : undefined;
    const visionModelBinding = access.visionModel
      ? await bindVisionModel({
          audienceId,
          providerId: access.visionModel.providerId,
          modelId: access.visionModel.modelId,
          catalogRevision: access.catalogRevision,
          requireImages: true,
          snapshot,
        })
      : undefined;
    return { snapshot, access, binding, modelBinding, visionModelBinding };
  };

  const createPolicy = async (
    botId: string,
    audienceId: string,
    requested?: BotAccessUpdate,
    grantFullWebSearch?: boolean,
  ) => {
    return withFreshInventoryLease(async (assertCurrent) => {
      const { snapshot, access, binding, modelBinding, visionModelBinding } = await accessForCreate(
        audienceId,
        requested,
        grantFullWebSearch,
      );
      assertCurrent();
      return deps.capabilityStore.createBotPolicy({
        botId,
        catalog: snapshot.catalog,
        access,
        ...(binding ? { binding } : {}),
        ...(modelBinding ? { modelBinding } : {}),
        ...(visionModelBinding ? { visionModelBinding } : {}),
        assertCurrent,
      });
    });
  };

  // Once an identity is visible, missing access state is corruption and must
  // fail closed. Only the sealed startup legacy migration below may mint an
  // explicit Full policy for a pre-policy Bot.
  const requirePolicyForVisibleBot = (botId: string) => deps.capabilityStore.getBotPolicy(botId);

  const finishCreateBot = async (operation: BotLifecycleOperation): Promise<void> => {
    const bot = await deps.botStore.get(operation.botId);
    if (!bot) {
      if (operation.stage === "identity_committed") {
        throw new Error("A committed Bot identity is missing; recovery stopped safely.");
      }
      const reservation = createReservation(operation);
      await deps.capabilityStore.rollbackUncommittedBotPolicy({
        botId: operation.botId,
        identityCommitted: false,
      });
      await deps.managedWorkspace.rollbackProvision({
        ...reservation,
        identityCommitted: false,
      });
      await deps.lifecycleJournal.rollback(operation.operationId, operation.stage);
      return;
    }

    const reservation = createReservation(operation);
    let current = operation;
    await deps.managedWorkspace.reconcileProvision(reservation);
    current = await advance(current, "workspace_provisioned");
    await requirePolicyForVisibleBot(operation.botId);
    current = await advance(current, "policy_committed");
    current = await advance(current, "identity_committed");
    await deps.lifecycleJournal.complete(current.operationId, "identity_committed");
  };

  const rollbackChatPolicy = async (
    operation: BotLifecycleOperation,
    chatId: string,
  ): Promise<void> => {
    await deps.capabilityStore.deleteChatPolicy({ chatId, botId: operation.botId });
    await deps.lifecycleJournal.rollback(operation.operationId, operation.stage);
  };

  const currentChatPolicy = async (chatId: string) => {
    try {
      return await deps.capabilityStore.getChatPolicy(chatId);
    } catch (error) {
      if (error instanceof BotCapabilityUnavailableError) return null;
      throw error;
    }
  };

  const readChatMeta = (chatId: string): Promise<ChatMeta | null> =>
    deps.chatStore.getMeta ? deps.chatStore.getMeta(chatId) : deps.chatStore.get(chatId);

  const readChatWithImageReferences = (chatId: string): Promise<Chat | null> =>
    deps.chatStore.getWithImageReferences
      ? deps.chatStore.getWithImageReferences(chatId)
      : deps.chatStore.get(chatId);

  const finishCreateChat = async (operation: BotLifecycleOperation): Promise<void> => {
    const chatId = lifecycleChatId(operation);
    const chat = await readChatMeta(chatId);
    if (!chat) {
      if (operation.stage === "chat_committed") {
        throw new Error("A committed Bot chat is missing; recovery stopped safely.");
      }
      await rollbackChatPolicy(operation, chatId);
      return;
    }
    const workspaceId = lifecycleCreateChatWorkspaceId(operation);
    if (chat.botId !== operation.botId || chat.workspaceId !== workspaceId) {
      throw new Error("Recovered Bot chat does not match its journaled workspace.");
    }
    const policy = await requirePolicyForVisibleBot(operation.botId);
    let current = operation;
    const chatPolicy = await currentChatPolicy(chatId);
    if (chatPolicy && (chatPolicy.botId !== operation.botId || chatPolicy.chatId !== chatId)) {
      throw new Error("Recovered Bot chat policy has the wrong identity.");
    }
    if (!chatPolicy) {
      await deps.capabilityStore.createChatPolicy({
        chatId,
        botId: operation.botId,
        expectedBotPolicyRevision: policy.revision,
        catalog: (await deps.catalog.snapshotForRuntime({ botId: operation.botId })).catalog,
      });
    }
    current = await advance(current, "policy_committed");
    current = await advance(current, "chat_committed");
    await deps.lifecycleJournal.complete(current.operationId, "chat_committed");
  };

  const finishCopyChat = async (operation: BotLifecycleOperation): Promise<void> => {
    const { sourceChatId, targetChatId } = copiedChatIds(operation);
    const target = await readChatMeta(targetChatId);
    if (!target) {
      if (operation.stage === "chat_committed") {
        throw new Error("A committed Bot chat copy is missing; recovery stopped safely.");
      }
      await rollbackChatPolicy(operation, targetChatId);
      return;
    }
    const home = await deps.managedWorkspace.resolve(operation.botId);
    if (target.botId !== operation.botId || target.workspaceId !== home.workspaceId) {
      throw new Error("Recovered Bot chat copy does not match its private Bot home.");
    }
    let current = operation;
    const targetPolicy = await currentChatPolicy(targetChatId);
    if (
      targetPolicy &&
      (targetPolicy.botId !== operation.botId || targetPolicy.chatId !== targetChatId)
    ) {
      throw new Error("Recovered Bot chat-copy policy has the wrong identity.");
    }
    if (!targetPolicy) {
      await deps.capabilityStore.copyChatPolicy({
        sourceChatId,
        targetChatId,
        botId: operation.botId,
      });
    }
    current = await advance(current, "policy_committed");
    current = await advance(current, "chat_committed");
    await deps.lifecycleJournal.complete(current.operationId, "chat_committed");
  };

  const finishDeleteChat = async (operation: BotLifecycleOperation): Promise<void> => {
    // A Bot deleted after this chat delete began erased the chat with it; the
    // steps below then find nothing left and only close the operation.
    const chatId = lifecycleChatId(operation);
    let current = operation;
    const chat = await readChatMeta(chatId);
    if (chat && chat.botId !== operation.botId) {
      throw new Error("Recovered Bot chat deletion has the wrong owner.");
    }
    const policy = await currentChatPolicy(chatId);
    if (policy && policy.botId !== operation.botId) {
      throw new Error("Recovered Bot chat deletion policy has the wrong owner.");
    }
    if (current.stage === "policy_removed" && policy) {
      throw new Error("A removed Bot chat policy reappeared during recovery.");
    }
    if ((current.stage === "chat_deleted" || current.stage === "policy_removed") && chat) {
      throw new Error("A deleted Bot chat reappeared during recovery.");
    }

    deps.capabilityStore.invalidateChatAuthority(operation.botId, chatId);
    current = await advance(current, "authority_fenced");
    if (chat) {
      await removeChat(chatId, (currentChat) => {
        if (!currentChat || currentChat.botId !== operation.botId) {
          throw new Error("The Bot chat changed owner before deletion.");
        }
      });
    }
    current = await advance(current, "chat_deleted");
    if (current.stage !== "policy_removed") {
      await deps.capabilityStore.deleteChatPolicy({ chatId, botId: operation.botId });
    }
    current = await advance(current, "policy_removed");
    await deps.lifecycleJournal.complete(current.operationId, "policy_removed");
  };

  /**
   * Bot delete, after the runtime has destroyed the Bot's session and removed
   * its routines and bindings. Order: photo, browser profile, managed home,
   * access, chat rows, then the Bot record last, so a crash leaves the Bot
   * listed and the pending operation rolls the delete forward on the next
   * start. Every step is idempotent.
   */
  const finishDeleteBot = async (operation: BotLifecycleOperation): Promise<void> => {
    const { botId } = operation;
    deps.capabilityStore.invalidateBotAuthority(botId);
    await deps.deleteBotPhoto?.(botId);
    await deps.forgetBotApprovalRules?.(botId).catch(() => undefined);
    await deps.deleteBotBrowserProfile?.(botId);
    await deps.managedWorkspace.deleteHome(botId);
    await deps.capabilityStore.deleteBotAuthority(botId);
    for (const chat of await deps.chatStore.listByBot(botId)) {
      await removeChat(chat.id, (current) => {
        if (current && current.botId !== botId) {
          throw new Error("The Bot chat changed owner before deletion.");
        }
      });
    }
    await deps.botStore.delete(botId);
    deps.capabilityStore.invalidateBotAuthority(botId);
    const current = await advance(operation, "identity_deleted");
    await deps.lifecycleJournal.complete(current.operationId, "identity_deleted");
  };

  const beginOrResumeDelete = async (botId: string): Promise<BotLifecycleOperation> =>
    (await deps.lifecycleJournal.listPending()).find(
      (operation) => operation.kind === "delete_bot" && operation.botId === botId,
    ) ?? beginPending({ operationId: mintOperationId(), kind: "delete_bot", botId, subject: {} });

  /**
   * Archive and restore were removed. An archived Bot is a deleted Bot, so an
   * operation a previous release left pending erases the Bot and is closed.
   */
  const finishLegacyArchiveOperation = async (operation: BotLifecycleOperation): Promise<void> => {
    await finishDeleteBot(await beginOrResumeDelete(operation.botId));
    const stages = STAGES_LEGACY[operation.kind as keyof typeof STAGES_LEGACY];
    if (operation.stage === stages[stages.length - 1]) {
      await deps.lifecycleJournal.complete(operation.operationId, operation.stage);
    } else {
      await deps.lifecycleJournal.rollback(operation.operationId, operation.stage);
    }
  };

  const finishUpdateModel = async (operation: BotLifecycleOperation): Promise<void> => {
    const chatId = lifecycleChatId(operation);
    const authority = await deps.capabilityStore.getBotModelAuthority(operation.botId);
    if (!authority) {
      throw new Error("A committed Bot model update has no durable model authority.");
    }
    const chat = await readChatMeta(chatId);
    if (!chat || chat.botId !== operation.botId) {
      throw new Error("The Bot model-update chat identity could not be recovered.");
    }
    const canonical = selectCanonicalBotChat(await deps.chatStore.listByBot(operation.botId));
    if (canonical?.id !== chatId) {
      throw new Error("A Bot model update cannot retarget a historical chat.");
    }
    const chatPolicy = await deps.capabilityStore.getChatPolicy(chatId);
    if (chatPolicy.botId !== operation.botId) {
      throw new Error("The Bot model-update policy has the wrong owner.");
    }
    if (
      chatPolicy.mode === "custom" &&
      (chatPolicy.custom.providerId !== authority.selection.providerId ||
        chatPolicy.custom.modelId !== authority.selection.modelId)
    ) {
      throw new Error("The Bot chat reduction was not rebased to its saved model.");
    }
    let current = operation;
    current = await advance(current, "policy_committed");
    await deps.chatStore.setBotModelSelection(
      chatId,
      authority.binding.sourceProviderId,
      authority.binding.sourceModelId,
      (currentChat) => {
        if (currentChat.botId !== operation.botId) {
          throw new Error("The Bot model-update chat changed owner.");
        }
      },
    );
    current = await advance(current, "chat_committed");
    await deps.lifecycleJournal.complete(current.operationId, "chat_committed");
  };

  const reconcileOperation = (operation: BotLifecycleOperation): Promise<void> => {
    switch (operation.kind) {
      case "create_bot":
        return finishCreateBot(operation);
      case "create_chat":
        return finishCreateChat(operation);
      case "copy_chat":
        return finishCopyChat(operation);
      case "delete_chat":
        return finishDeleteChat(operation);
      case "delete_bot":
        return finishDeleteBot(operation);
      case "archive_bot":
      case "restore_bot":
        return finishLegacyArchiveOperation(operation);
      case "update_model":
        return finishUpdateModel(operation);
      default:
        throw new Error(`Unsupported pending Bot lifecycle: ${operation.kind}.`);
    }
  };

  const reconcileVisibleCommit = async (
    expected: BotLifecycleOperation,
    verify: () => Promise<void>,
  ): Promise<void> => {
    try {
      const pending = (await deps.lifecycleJournal.listPending()).find(
        ({ operationId }) => operationId === expected.operationId,
      );
      if (pending) {
        if (pending.kind !== expected.kind || pending.botId !== expected.botId) {
          throw new Error("Bot lifecycle recovery found a mismatched operation.");
        }
        await reconcileOperation(pending);
      }
      await verify();
    } catch (error) {
      deps.capabilityStore.invalidateBotAuthority(expected.botId);
      recoveryFailure = error;
      throw new Error(
        "A Bot change committed but its recovery record could not be finalized. Restart Aiden to repair it safely.",
      );
    }
  };

  const initialize = async (): Promise<void> => {
    await deps.capabilityStore.initialize();
    await recoverFolderGrants(true);
    for (const operation of await deps.lifecycleJournal.listPending()) {
      await deps.mutationGate.run(operation.botId, () => reconcileOperation(operation));
    }
    // Releases before hard delete archived Bots. An archived Bot is deleted.
    for (const botId of await deps.botStore.legacyArchivedIds()) {
      await deps.mutationGate.run(botId, async () =>
        finishDeleteBot(await beginOrResumeDelete(botId)),
      );
    }

    const bots = await deps.botStore.list();
    const botIds = bots.map(({ id }) => id);
    const botChats = (await deps.chatStore.list()).filter(
      (chat): chat is typeof chat & { botId: string } => chat.botId !== undefined,
    );
    let runtimeCatalogPromise: ReturnType<CatalogPort["snapshotForRuntime"]> | undefined;
    const getRuntimeCatalog = () => (runtimeCatalogPromise ??= deps.catalog.snapshotForRuntime());
    const externallySealed = await deps.migrationSeal.isSealed();
    const audit = await deps.capabilityStore.auditBotInventory(botIds);
    if (audit.orphanedBotIds.length > 0) {
      throw new Error("Bot access storage contains policy without a Bot identity.");
    }
    if (externallySealed && audit.missingBotIds.length > 0) {
      throw new Error("Bot access storage is missing after its migration was sealed.");
    }
    if (externallySealed) {
      for (const chat of botChats) {
        const existing = await currentChatPolicy(chat.id);
        if (!existing || existing.botId !== chat.botId) {
          throw new Error("Bot chat access storage is missing after migration was sealed.");
        }
      }
    }
    const legacyMigrationSealed = (await deps.capabilityStore.isLegacyMigrationSealed?.()) ?? false;
    const migrateInput = {
      botIds,
      chats: botChats.map(({ id: chatId, botId }) => ({ chatId, botId })),
      confirmedExplicitFull: true as const,
    };
    if (legacyMigrationSealed) {
      await deps.capabilityStore.migrateLegacyBotsToFull(migrateInput);
    } else {
      const runtimeCatalog = await getRuntimeCatalog();
      await deps.capabilityStore.migrateLegacyBotsToFull({
        ...migrateInput,
        catalogRevision: runtimeCatalog.catalog.revision,
      });
    }

    // Provider/model belongs to the Bot. Older Full policies predate that
    // invariant, so adopt their canonical chat selection (or the first
    // available configured model when no chat exists) before runtime opens.
    // Chat metadata is repaired below as a one-way execution mirror.
    for (const bot of bots) {
      const chats = botChats.filter(({ botId }) => botId === bot.id);
      const canonical = selectCanonicalBotChat(chats);
      let authority = await deps.capabilityStore.getBotModelAuthority(bot.id);
      if (!authority) {
        const retained = canonical ? retainedBotProviderForChat(canonical) : undefined;
        const snapshot = await deps.catalog.snapshotForRuntime({
          botId: bot.id,
          ...(retained && retained.length > 0 ? { retainedProviders: retained } : {}),
        });
        const sourceProvider = canonical?.providerId;
        const sourceModel = canonical?.model;
        const provider = sourceProvider
          ? snapshot.resources.providers.find(({ sourceId }) => sourceId === sourceProvider)
          : snapshot.resources.providers.find(
              ({ option, models }) =>
                option.available && models.some((model) => model.option.available),
            );
        const model = sourceModel
          ? provider?.models.find(({ sourceId }) => sourceId === sourceModel)
          : provider?.models.find(({ option }) => option.available);
        if (!provider || !model) {
          throw new BotCapabilityUnavailableError(
            "A Bot's saved provider and model could not be recovered.",
          );
        }
        const policy = await deps.capabilityStore.getBotPolicy(bot.id);
        if (policy.accessMode !== "full") {
          throw new BotCapabilityUnavailableError(
            "A Custom Bot is missing its saved provider and model authority.",
          );
        }
        const selection = {
          providerId: provider.option.id,
          modelId: model.option.id,
          fileScopeIds: [],
          shellEnabled: false,
          connectionIds: [],
          skillIds: [],
          otherCapabilityIds: [],
        };
        const binding = await deps.catalog.bindCustom({
          audienceId: "desktop:local",
          botId: bot.id,
          selection,
          catalogRevision: snapshot.catalog.revision,
          snapshot,
        });
        await deps.capabilityStore.updateBotPolicy({
          botId: bot.id,
          expectedRevision: policy.revision,
          catalog: snapshot.catalog,
          access: {
            accessMode: "full",
            catalogRevision: snapshot.catalog.revision,
            confirmedForeground: true,
            providerId: selection.providerId,
            modelId: selection.modelId,
          },
          modelBinding: binding.provider,
          ...(canonical ? { canonicalChatId: canonical.id } : {}),
        });
        authority = await deps.capabilityStore.getBotModelAuthority(bot.id);
      }
      if (!authority) {
        throw new BotCapabilityUnavailableError(
          "A Bot's saved provider and model authority is unavailable.",
        );
      }
      if (canonical) {
        const chatPolicy = await deps.capabilityStore.getChatPolicy(canonical.id);
        if (
          chatPolicy.mode === "custom" &&
          (chatPolicy.custom.providerId !== authority.selection.providerId ||
            chatPolicy.custom.modelId !== authority.selection.modelId)
        ) {
          const runtimeCatalog = await getRuntimeCatalog();
          await deps.capabilityStore.updateChatPolicy({
            chatId: canonical.id,
            expectedRevision: chatPolicy.revision,
            catalog: runtimeCatalog.catalog,
            access: {
              mode: "custom",
              catalogRevision: runtimeCatalog.catalog.revision,
              expectedBotPolicyRevision: (await deps.capabilityStore.getBotPolicy(bot.id)).revision,
              custom: {
                ...chatPolicy.custom,
                providerId: authority.selection.providerId,
                modelId: authority.selection.modelId,
              },
            },
          });
        }
        await deps.chatStore.setBotModelSelection(
          canonical.id,
          authority.binding.sourceProviderId,
          authority.binding.sourceModelId,
          (chat) => {
            if (chat.botId !== bot.id) {
              throw new Error("The Bot model mirror changed owner during recovery.");
            }
          },
        );
      }
    }
    for (const bot of bots) {
      await deps.capabilityStore.assertBotAuthorityMatchesIdentity({
        botId: bot.id,
        archived: false,
      });
    }

    const bindings = await deps.managedWorkspace.listBindings();
    const authoritative = new Set(botIds);
    if (bindings.some(({ botId }) => !authoritative.has(botId))) {
      throw new Error("Bot managed-home storage contains a home without a Bot identity.");
    }
    const bound = new Set(bindings.map(({ botId }) => botId));
    if (externallySealed && bots.some((bot) => !bound.has(bot.id))) {
      throw new Error("Bot managed-home storage is missing after migration was sealed.");
    }
    for (const bot of bots) {
      if (bound.has(bot.id)) continue;
      await deps.mutationGate.run(bot.id, async () => {
        const reservation = deps.managedWorkspace.reserve(bot.id);
        const operation = await beginPending({
          operationId: mintOperationId(),
          kind: "create_bot",
          botId: bot.id,
          subject: {
            workspaceId: reservation.workspaceId,
            workspaceCreatedAt: reservation.createdAt,
          },
        });
        await finishCreateBot(operation);
      });
    }
    await deps.managedWorkspace.audit();
    if (!externallySealed) await deps.migrationSeal.seal();

    // Historical Bot chats may still point at an old visible workspace. Keep
    // their history in place; the one-time atomic migration above published
    // inherited policies and sealed the inventory before the app became ready.
    for (const chat of botChats) {
      if (!authoritative.has(chat.botId)) {
        throw new Error("Bot chat storage contains a chat without a Bot identity.");
      }
      const existing = await currentChatPolicy(chat.id);
      if (!existing || existing.botId !== chat.botId || existing.chatId !== chat.id) {
        throw new Error("Bot chat access storage has the wrong identity.");
      }
    }

    await wipeLegacyBotTranscripts(bots);
  };

  /**
   * Durable Bot sessions replaced the ChatStore/Pi JSONL Bot run path. Once,
   * empty every Bot transcript it wrote: each Bot keeps only its canonical
   * chat row (the identity its authority admits against) with no messages,
   * and its historical chats are deleted.
   */
  const wipeLegacyBotTranscripts = async (bots: readonly BotDefinition[]): Promise<void> => {
    const wipe = deps.legacyTranscriptWipe;
    if (!wipe || (await wipe.isDone())) return;
    for (const bot of bots) {
      await deps.mutationGate.run(bot.id, async () => {
        const chats = await deps.chatStore.listByBot(bot.id);
        const canonicalId = selectCanonicalBotChat(chats)?.id;
        for (const chat of chats) {
          if (chat.id !== canonicalId) {
            await finishDeleteChat(
              await beginPending({
                operationId: mintOperationId(),
                kind: "delete_chat",
                botId: bot.id,
                subject: { chatId: chat.id },
              }),
            );
            continue;
          }
          await deps.chatStore.clearMessages(chat.id, (current) => {
            if (current.botId !== bot.id) {
              throw new Error("The Bot chat changed owner before its transcript was cleared.");
            }
          });
          await wipe.clearChatJournal(chat.id);
        }
      });
    }
    await wipe.markDone();
  };

  const ensureInitialized = (): Promise<void> => {
    initializePromise ??= initialize().catch((error) => {
      initializePromise = undefined;
      throw error;
    });
    return initializePromise;
  };

  const assertOperational = (): void => {
    if (recoveryFailure) {
      throw new Error(
        "Bot changes are paused until Aiden restarts and repairs an incomplete operation.",
      );
    }
  };

  const ensureOperational = async (): Promise<void> => {
    await ensureInitialized();
    assertOperational();
  };

  const runBotMutation = <Result>(botId: string, action: () => Promise<Result>): Promise<Result> =>
    deps.mutationGate.run(botId, async () => {
      // A same-Bot caller may have passed the outer check before another queued
      // mutation poisoned live recovery. Recheck after acquiring the gate.
      assertOperational();
      return action();
    });

  const activeBot = async (botId: string): Promise<BotDefinition> => {
    const bot = await deps.botStore.get(botId);
    if (!bot) throw new BotApplicationUnavailableError("missing");
    await deps.capabilityStore.assertBotAuthorityMatchesIdentity({ botId, archived: false });
    return bot;
  };

  const canonicalChatMetaForBot = async (botId: string): Promise<ChatMeta | null> => {
    const selected = selectCanonicalBotChat(await deps.chatStore.listByBot(botId));
    if (!selected) return null;
    const chat = await readChatMeta(selected.id);
    if (!chat || chat.botId !== botId) {
      throw new BotCapabilityUnavailableError("The canonical Bot chat could not be verified.");
    }
    const policy = await deps.capabilityStore.getChatPolicy(chat.id);
    if (policy.botId !== botId || policy.chatId !== chat.id) {
      throw new BotCapabilityUnavailableError(
        "The canonical Bot chat access policy could not be verified.",
      );
    }
    return chat;
  };

  const canonicalChatForBot = async (botId: string): Promise<Chat | null> => {
    const selected = selectCanonicalBotChat(await deps.chatStore.listByBot(botId));
    if (!selected) return null;
    const chat = await readChatWithImageReferences(selected.id);
    if (!chat || chat.botId !== botId) {
      throw new BotCapabilityUnavailableError("The canonical Bot chat could not be verified.");
    }
    const policy = await deps.capabilityStore.getChatPolicy(chat.id);
    if (policy.botId !== botId || policy.chatId !== chat.id) {
      throw new BotCapabilityUnavailableError(
        "The canonical Bot chat access policy could not be verified.",
      );
    }
    return chat;
  };

  /** The catalog snapshot the model and tool pickers read, retaining the Bot's saved choices. */
  const capabilityCatalogSnapshot = async (audienceId: string, botId?: string) => {
    const binding =
      botId === undefined
        ? undefined
        : await (async () => {
            if (!(await deps.botStore.get(botId))) {
              throw new Error("This Bot is no longer available.");
            }
            return deps.capabilityStore.getBotBinding(botId);
          })();
    const chat = botId === undefined ? undefined : await canonicalChatMetaForBot(botId);
    return deps.catalog.snapshot({
      audienceId,
      botId,
      ...(binding ? { retainedBindings: [binding] } : {}),
      ...(botId === undefined
        ? {}
        : {
            retainedProviders: [
              ...(chat ? retainedBotProviderForChat(chat) : []),
              ...(await retainedVisionProvider(botId)),
            ],
          }),
    });
  };

  const createChatUnderMutation = async (input: CreateBotChatApplicationInput): Promise<Chat> => {
    const bot = await activeBot(input.botId);
    const home = await deps.managedWorkspace.resolve(input.botId);
    const existing = await canonicalChatForBot(input.botId);
    if (existing) {
      return existing;
    }
    const botPolicy = await deps.capabilityStore.getBotPolicy(input.botId);
    const binding =
      botPolicy.accessMode === "custom"
        ? await deps.capabilityStore.getBotBinding(input.botId)
        : undefined;
    const modelAuthority = await deps.capabilityStore.getBotModelAuthority(input.botId);
    if (botPolicy.accessMode === "custom" && !binding) {
      throw new BotCapabilityUnavailableError(
        "This Custom Bot's provider and model selection is unavailable.",
      );
    }
    const inventoryLease = deps.inventoryLeases?.acquire();
    const assertCurrent = () => {
      inventoryLease?.assertCurrent();
      input.assertCurrent?.();
    };
    try {
      const snapshot = await deps.catalog.snapshot({
        audienceId: input.audienceId,
        botId: input.botId,
        ...(binding ? { retainedBindings: [binding] } : {}),
      });
      if (binding) {
        await deps.capabilityStore.assertAuthorityBindingsCurrent({
          botId: input.botId,
          snapshot,
        });
      }
      if (!modelAuthority) {
        throw new BotCapabilityUnavailableError(
          "This Bot's saved provider and model selection is unavailable.",
        );
      }
      const providerId = modelAuthority.binding.sourceProviderId;
      const model = modelAuthority.binding.sourceModelId;
      if (
        modelAuthority &&
        ((input.providerId !== undefined && input.providerId !== providerId) ||
          (input.model !== undefined && input.model !== model))
      ) {
        throw new BotCapabilityUnavailableError(
          "This Bot must use the provider and model saved in Bot settings.",
        );
      }
      const chatId = input.chatId ?? mintChatId();
      const workspaceId = home.workspaceId;
      const operationId = mintOperationId();
      let operation = await beginPending({
        operationId,
        kind: "create_chat",
        botId: input.botId,
        subject: { chatId, workspaceId },
      });
      try {
        await deps.capabilityStore.createChatPolicy({
          chatId,
          botId: input.botId,
          expectedBotPolicyRevision: botPolicy.revision,
          catalog: snapshot.catalog,
          assertCurrent,
        });
        operation = await advance(operation, "policy_committed");
        const chat = await deps.chatStore.create({
          id: chatId,
          title: bot.name,
          workspaceId,
          botId: input.botId,
          providerId,
          model,
          assertCurrent,
        });
        operation = await advance(operation, "chat_committed");
        await deps.lifecycleJournal.complete(operationId, "chat_committed");
        return chat;
      } catch (error) {
        const visible = await readChatMeta(chatId);
        if (visible) {
          await reconcileVisibleCommit(operation, async () => {
            const committed = await readChatMeta(chatId);
            if (
              !committed ||
              committed.botId !== input.botId ||
              committed.workspaceId !== workspaceId ||
              committed.providerId !== providerId ||
              committed.model !== model
            ) {
              throw new Error("The visible Bot chat does not match its committed operation.");
            }
            const policy = await deps.capabilityStore.getChatPolicy(chatId);
            if (policy.botId !== input.botId) {
              throw new Error("The visible Bot chat has the wrong access policy.");
            }
          });
          return (await readChatWithImageReferences(chatId))!;
        }
        try {
          await rollbackChatPolicy(operation, chatId);
        } catch {
          // Preserve the original error and pending journal for startup repair.
        }
        throw error;
      }
    } finally {
      inventoryLease?.release();
    }
  };

  const withFolderInventoryLock = <T>(action: () => Promise<T>): Promise<T> =>
    deps.approvedFolders ? deps.approvedFolders.withInventoryLock(action) : action();

  const saveBotAccess = async (
    input: UpdateBotAccessInput,
    guard?: { assertCurrent(): void; validate(): Promise<void> },
  ) => {
    await ensureOperational();
    return withFolderInventoryLock(() =>
      runBotMutation(input.botId, async () => {
        await activeBot(input.botId);
        return withFreshInventoryLease(async (leaseAssert) => {
          const assertCurrent = () => {
            leaseAssert();
            guard?.assertCurrent();
          };
          const currentChat = await canonicalChatMetaForBot(input.botId);
          const snapshot = await snapshotForAudience(input.audienceId, input.botId, [
            ...(currentChat ? retainedBotProviderForChat(currentChat) : []),
            ...(await retainedVisionProvider(input.botId)),
          ]);
          // Audience-safe IDs are revalidated against this exact fresh snapshot.
          // A stale client revision can therefore be rebased without accepting a
          // removed or changed provider, model, connection, skill, or file scope.
          let access: BotAccessUpdate = withCurrentCatalogRevision(
            input.access,
            snapshot.catalog.revision,
          );
          if (input.noWiderThanFull && access.accessMode === "custom") {
            const current = await deps.capabilityStore.getBotPolicy(input.botId);
            if (
              current.accessMode === "full" &&
              !(await deps.capabilityStore.getBotWebSearchEnabled(input.botId))
            ) {
              const web = new Set(
                snapshot.resources.otherCapabilities
                  .filter(({ kind }) => kind === "web")
                  .map(({ option }) => option.id),
              );
              access = {
                ...access,
                custom: {
                  ...access.custom,
                  otherCapabilityIds: access.custom.otherCapabilityIds.filter((id) => !web.has(id)),
                },
              };
            }
          }
          await guard?.validate();
          if (guard) assertCurrent();
          const savedBinding = await deps.capabilityStore.getBotBinding(input.botId);
          if (
            input.refuseDriftedGrants &&
            savedBinding &&
            (
              await deps.catalog.reconcile(savedBinding, {
                audienceId: input.audienceId,
                botId: input.botId,
                snapshot,
              })
            ).state !== "ready"
          ) {
            throw new Error(
              typeof input.refuseDriftedGrants === "object"
                ? input.refuseDriftedGrants.message
                : "Some of this Bot's access changed since you last saved it. Review it in the Bot's settings, then add this app there.",
            );
          }
          const binding =
            access.accessMode === "custom"
              ? await deps.catalog.bindCustom({
                  audienceId: input.audienceId,
                  botId: input.botId,
                  selection: access.custom,
                  catalogRevision: access.catalogRevision,
                  retainedBindings: savedBinding ? [savedBinding] : [],
                  snapshot,
                })
              : undefined;
          const modelBinding =
            access.accessMode === "full" && access.providerId && access.modelId
              ? (
                  await deps.catalog.bindCustom({
                    audienceId: input.audienceId,
                    botId: input.botId,
                    selection: {
                      providerId: access.providerId,
                      modelId: access.modelId,
                      fileScopeIds: [],
                      shellEnabled: false,
                      connectionIds: [],
                      skillIds: [],
                      otherCapabilityIds: [],
                    },
                    catalogRevision: access.catalogRevision,
                    snapshot,
                  })
                ).provider
              : undefined;
          const visionModelBinding = access.visionModel
            ? await bindVisionModel({
                audienceId: input.audienceId,
                botId: input.botId,
                providerId: access.visionModel.providerId,
                modelId: access.visionModel.modelId,
                catalogRevision: access.catalogRevision,
                requireImages: true,
                snapshot,
              })
            : undefined;
          const currentModel = await deps.capabilityStore.getBotModelAuthority(input.botId);
          const selectedProvider = binding?.provider ?? modelBinding ?? currentModel?.binding;
          const needsMirror = Boolean(
            currentChat &&
            selectedProvider &&
            (currentChat.providerId !== selectedProvider.sourceProviderId ||
              currentChat.model !== selectedProvider.sourceModelId),
          );
          const operation =
            needsMirror && currentChat
              ? await beginPending({
                  operationId: mintOperationId(),
                  kind: "update_model",
                  botId: input.botId,
                  subject: {
                    chatId: currentChat.id,
                    expectedRevision: input.expectedRevision,
                  },
                })
              : undefined;
          let result;
          try {
            await guard?.validate();
            assertCurrent();
            result = await deps.capabilityStore.updateBotPolicy({
              botId: input.botId,
              expectedRevision: input.expectedRevision,
              catalog: snapshot.catalog,
              access,
              ...(binding ? { binding } : {}),
              ...(modelBinding ? { modelBinding } : {}),
              ...(visionModelBinding ? { visionModelBinding } : {}),
              ...(currentChat ? { canonicalChatId: currentChat.id } : {}),
              assertCurrent,
            });
          } catch (error) {
            if (operation) {
              await deps.lifecycleJournal.rollback(operation.operationId, operation.stage);
            }
            throw error;
          }
          if (operation) {
            try {
              await finishUpdateModel(operation);
            } catch {
              await reconcileVisibleCommit(operation, async () => {
                const authority = await deps.capabilityStore.getBotModelAuthority(input.botId);
                const chat = await readChatMeta(currentChat!.id);
                if (
                  !authority ||
                  !chat ||
                  chat.botId !== input.botId ||
                  chat.providerId !== authority.binding.sourceProviderId ||
                  chat.model !== authority.binding.sourceModelId
                ) {
                  throw new Error("The Bot model mirror could not be verified after recovery.");
                }
              });
            }
          }
          for (const listener of accessListeners) {
            try {
              listener(input.botId);
            } catch {
              /* A closed reader cannot turn a saved policy into a failed mutation. */
            }
          }
          return result;
        });
      }),
    );
  };

  const folderRootSelected = async (botId: string, rootId: string): Promise<boolean> => {
    if (!(await deps.botStore.get(botId))) return false;
    try {
      const policy = await deps.capabilityStore.getBotPolicy(botId);
      if (policy.accessMode !== "custom") return false;
      const binding = await deps.capabilityStore.getBotBinding(botId);
      return (binding?.fileScopes ?? []).some(
        (scope) =>
          scope.sourceId === rootId &&
          scope.option.kind === "approved_location" &&
          policy.custom.fileScopeIds.includes(scope.option.id),
      );
    } catch (error) {
      // Unavailable also covers uncertain commits. Only a fresh, readable
      // inventory audit can prove deletion removed this policy.
      if (error instanceof BotCapabilityUnavailableError) {
        const audit = await deps.capabilityStore.auditBotInventory([botId]);
        if (audit.missingBotIds.includes(botId)) return false;
      }
      throw error;
    }
  };

  const recoverFolderRecord = async (record: BotFolderGrantRecord): Promise<void> => {
    const folders = deps.approvedFolders!;
    if (record.state !== "pending") return;
    if (await folderRootSelected(record.input.botId, record.rootId)) {
      const policy = await deps.capabilityStore.getBotPolicy(record.input.botId);
      const binding = await deps.capabilityStore.getBotBinding(record.input.botId);
      const optionId = binding!.fileScopes.find((scope) => scope.sourceId === record.rootId)!.option
        .id;
      await folders.journal.put({
        ...record,
        state: "committed",
        optionId,
        resultRevision: policy.revision,
      });
      return;
    }
    if (record.ownsRoot) {
      let shared = false;
      for (const bot of await deps.botStore.list())
        if (await folderRootSelected(bot.id, record.rootId)) {
          shared = true;
          break;
        }
      if (!shared) await folders.removeOwned(record.rootId, record.input.operationId);
    }
    await folders.journal.put({ ...record, state: "rolled_back" });
  };

  const recoverFolderGrants = async (isolateInitialReadFailure = false): Promise<void> => {
    const folders = deps.approvedFolders;
    if (!folders) return;
    await folders.withInventoryLock(async () => {
      let records: BotFolderGrantRecord[];
      try {
        records = await folders.journal.list();
      } catch (error) {
        // No recovery mutation has begun. A broken or unreadable journal is
        // not authority and fences grants on their next recovery check only.
        if (isolateInitialReadFailure) return;
        throw error;
      }
      // Once recovery begins mutating, failures keep the ordinary lifecycle fence.
      for (const record of records) await recoverFolderRecord(record);
    });
  };

  const validateFolder = async (input: BotFolderGrantInput, allowedRootId?: string) => {
    const folders = deps.approvedFolders!;
    const target = await resolveBotAccessTarget(input.folderPath, {
      ...folders.target,
      approvedRoots: folders.list,
    });
    const inventory = (await folders.list()).filter(
      (root) => input.rootId !== undefined || root.id !== allowedRootId,
    );
    if (
      input.expectedInventoryRevision &&
      botAccessRootInventoryRevision(inventory, input.folderPath) !==
        input.expectedInventoryRevision
    )
      throw new BotAccessRequestStaleError("The approved folders changed. Ask for access again.");
    if (
      target.kind !== "folder" ||
      target.root !== input.folderPath ||
      target.device !== input.expectedIdentity.device ||
      target.inode !== input.expectedIdentity.inode
    )
      throw new BotAccessRequestStaleError("That folder changed. Ask for access again.");
    if (
      target.always.kind === "none" ||
      (target.always.kind === "existing" && target.always.rootId !== allowedRootId) ||
      (allowedRootId && target.always.kind !== "existing")
    )
      throw new BotAccessRequestStaleError("The approved folders changed. Ask for access again.");
    if (allowedRootId) {
      const root = (await folders.list()).find((entry) => entry.id === allowedRootId);
      if (
        !root ||
        root.folderPath !== target.root ||
        root.device !== target.device ||
        root.inode !== target.inode
      )
        throw new BotAccessRequestStaleError("That folder changed. Ask for access again.");
    }
    return target;
  };

  const grantBotFolder = async (
    input: BotFolderGrantInput,
    owner?: { assertCurrent(): void },
  ): Promise<"added" | "already_allowed"> => {
    // Freeze the original decision context before even initialization can await.
    input = structuredClone(input);
    await ensureOperational();
    const folders = deps.approvedFolders;
    if (!folders) throw new Error("That folder can't be added right now.");
    return folders.withInventoryLock(async () => {
      await recoverFolderGrants();
      const prior = (await folders.journal.list()).find(
        (entry) => entry.input.operationId === input.operationId,
      );
      if (prior && JSON.stringify(prior.input) !== JSON.stringify(input))
        throw new Error("That folder approval belongs to another request.");
      if (prior?.state === "committed") {
        const policy = await deps.capabilityStore.getBotPolicy(input.botId);
        if (
          policy.revision !== prior.resultRevision ||
          !(await folderRootSelected(input.botId, prior.rootId))
        )
          throw new BotFolderGrantReplayStaleError(
            "This Bot's access changed. The earlier folder approval is recorded; ask for access again.",
          );
        try {
          await validateFolder(input, prior.rootId);
        } catch (error) {
          // This operation already published authority. A replay refusal must
          // not claim that the original decision had no durable effect.
          if (error instanceof BotAccessRequestStaleError)
            throw new BotFolderGrantReplayStaleError(error.message);
          throw error;
        }
        return "already_allowed";
      }
      return withFreshInventoryLease(async (leaseAssert) => {
        const assertCurrent = () => {
          leaseAssert();
          owner?.assertCurrent();
        };
        await activeBot(input.botId);
        const policy = await deps.capabilityStore.getBotPolicy(input.botId);
        const requirePolicy = async () => {
          const current = await deps.capabilityStore.getBotPolicy(input.botId);
          if (
            current.revision !== input.expectedRevision ||
            current.accessMode !== "custom" ||
            !current.custom.fileScopeIds.length
          )
            throw new BotAccessRequestStaleError(
              "This Bot's access changed. Ask for access again.",
            );
        };
        await requirePolicy();
        if (policy.accessMode !== "custom")
          throw new BotAccessRequestStaleError("This Bot's access changed. Ask for access again.");
        await validateFolder(input, input.rootId);
        const chat = await canonicalChatMetaForBot(input.botId);
        const snapshot = await snapshotForAudience(input.audienceId, input.botId, [
          ...(chat ? retainedBotProviderForChat(chat) : []),
          ...(await retainedVisionProvider(input.botId)),
        ]);
        if (
          snapshot.catalog.fileScopes.some(
            (option) =>
              option.kind === "full_mac" && policy.custom.fileScopeIds.includes(option.id),
          )
        )
          throw new BotAccessRequestStaleError("This Bot's access changed. Ask for access again.");
        const savedBinding = await deps.capabilityStore.getBotBinding(input.botId);
        if (
          !savedBinding ||
          (
            await deps.catalog.reconcile(savedBinding, {
              audienceId: input.audienceId,
              botId: input.botId,
              snapshot,
            })
          ).state !== "ready"
        )
          throw new Error(BOT_FOLDER_GRANT_DRIFT_MESSAGE);
        assertCurrent();
        const rootId =
          input.rootId ??
          `root_${createHash("sha256").update(input.operationId).digest("base64url")}`;
        let record: BotFolderGrantRecord = {
          input,
          rootId,
          ownsRoot: !input.rootId,
          state: "pending",
        };
        await folders.journal.put(record);
        try {
          await requirePolicy();
          await validateFolder(input, input.rootId);
          assertCurrent();
          if (!input.rootId) {
            const root = await folders.add(input.folderPath, {
              operationId: input.operationId,
              rootId,
              expectedIdentity: input.expectedIdentity,
              assertCurrent,
            });
            if (root.id !== rootId)
              throw new BotAccessRequestStaleError(
                "The approved folders changed. Ask for access again.",
              );
          }
          await requirePolicy();
          await validateFolder(input, rootId);
          assertCurrent();
          const fresh = await snapshotForAudience(input.audienceId, input.botId, [
            ...(chat ? retainedBotProviderForChat(chat) : []),
            ...(await retainedVisionProvider(input.botId)),
          ]);
          const option = fresh.resources.fileScopes.find(
            (scope) => scope.sourceId === rootId && scope.option.kind === "approved_location",
          )?.option;
          if (!option?.available) throw new Error("That folder can't be added right now.");
          record = { ...record, optionId: option.id };
          await folders.journal.put(record);
          if (policy.custom.fileScopeIds.includes(option.id)) {
            await folders.journal.put({
              ...record,
              state: "committed",
              resultRevision: policy.revision,
            });
            return "already_allowed";
          }
          const updated = await saveBotAccess(
            {
              audienceId: input.audienceId,
              botId: input.botId,
              expectedRevision: input.expectedRevision,
              refuseDriftedGrants: { message: BOT_FOLDER_GRANT_DRIFT_MESSAGE },
              access: {
                accessMode: "custom",
                catalogRevision: fresh.catalog.revision,
                custom: {
                  ...policy.custom,
                  fileScopeIds: nextBotFileScopeIds(
                    policy.custom.fileScopeIds,
                    fresh.catalog.fileScopes,
                    option.id,
                    true,
                  ),
                },
              },
            },
            {
              assertCurrent,
              validate: async () => {
                await requirePolicy();
                await validateFolder(input, rootId);
              },
            },
          );
          await folders.journal.put({
            ...record,
            state: "committed",
            resultRevision: updated.revision,
          });
          return "added";
        } catch (error) {
          // Also handles save() throwing after publication. Recovery observes the
          // actual bound root before deciding to retain or compensate it.
          try {
            await recoverFolderRecord(record);
          } catch (recoveryError) {
            // A pending owned root must not become selectable through another
            // Bot mutation while compensation cannot finish. Startup repairs
            // the journal before this service accepts any further changes.
            recoveryFailure = recoveryError;
            throw recoveryError;
          }
          const recovered = (await folders.journal.list()).find(
            (entry) => entry.input.operationId === input.operationId,
          );
          if (recovered?.state === "committed") {
            const current = await deps.capabilityStore.getBotPolicy(input.botId);
            if (
              current.revision === recovered.resultRevision &&
              (await folderRootSelected(input.botId, recovered.rootId))
            )
              return "added";
          }
          throw error;
        }
      });
    });
  };

  const service = {
    grantBotFolder,
    /** Historical D bookkeeping only. This never grants or restores access. */
    async botFolderApprovalReceipts(
      filter: { botId?: string; decisionId?: string } = {},
    ): Promise<BotFolderApprovalReceipt[]> {
      const captured = { ...filter };
      await ensureOperational();
      const records = (await deps.approvedFolders?.journal.list()) ?? [];
      const active = new Set((await deps.botStore.list()).map((bot) => bot.id));
      const deleting = new Set(
        (await deps.lifecycleJournal.listPending())
          .filter((operation) => operation.kind === "delete_bot")
          .map((operation) => operation.botId),
      );
      return records.flatMap((record) => {
        const { input } = record,
          tally = input.approvalTally;
        if (
          record.state !== "committed" ||
          input.audienceId !== "desktop:local" ||
          !tally ||
          !active.has(input.botId) ||
          deleting.has(input.botId) ||
          (captured.botId !== undefined && input.botId !== captured.botId) ||
          (captured.decisionId !== undefined && input.operationId !== captured.decisionId)
        )
          return [];
        return [
          {
            botId: input.botId,
            decisionId: input.operationId,
            path: input.folderPath,
            authorizationFingerprint: tally.authorizationFingerprint,
            offered: tally.offered,
            decidedAt: tally.decidedAt,
            answer: "always" as const,
            source: "person" as const,
          },
        ];
      });
    },
    async botFolderEntries(botId?: string): Promise<BotAllowedEntry[]> {
      await ensureOperational();
      const folders = deps.approvedFolders;
      if (!folders) return [];
      return folders.withInventoryLock(async () => {
        const roots = await folders.list();
        const deleting = new Set(
          (await deps.lifecycleJournal.listPending())
            .filter((operation) => operation.kind === "delete_bot")
            .map((operation) => operation.botId),
        );
        const result: BotAllowedEntry[] = [];
        for (const bot of await deps.botStore.list()) {
          if ((botId !== undefined && bot.id !== botId) || deleting.has(bot.id)) continue;
          const policy = await deps.capabilityStore.getBotPolicy(bot.id);
          if (policy.accessMode !== "custom" || !policy.custom) continue;
          const binding = await deps.capabilityStore.getBotBinding(bot.id);
          for (const scope of binding?.fileScopes ?? []) {
            if (
              scope.option.kind !== "approved_location" ||
              !policy.custom.fileScopeIds.includes(scope.option.id)
            )
              continue;
            const root = roots.find((entry) => entry.id === scope.sourceId);
            if (!root) continue;
            const relative = path.relative(folders.target.homeDirectory(), root.folderPath);
            const place =
              relative === ""
                ? "~"
                : !path.isAbsolute(relative) &&
                    relative !== ".." &&
                    !relative.startsWith(`..${path.sep}`)
                  ? `~/${relative.split(path.sep).join("/")}`
                  : root.folderPath;
            result.push({
              kind: "folder",
              id: `folder_${root.id}`,
              botId: bot.id,
              what: `Folder · ${withoutBotHandoffControls(place).replace(/\s+/gu, " ").trim()}`,
              createdAt: new Date(root.createdAt).toISOString(),
            });
          }
        }
        return result.sort((a, b) => b.createdAt.localeCompare(a.createdAt));
      });
    },
    async revokeBotFolder(input: {
      audienceId: string;
      botId: string;
      sourceId: string;
    }): Promise<boolean> {
      const captured = { ...input };
      await ensureOperational();
      if (!deps.approvedFolders) return false;
      // Keep the existing folder-lock-before-Bot-mutation order. saveBotAccess
      // re-enters the inventory lock, then owns the policy compare-and-save.
      return withFolderInventoryLock(async () => {
        await activeBot(captured.botId);
        const policy = await deps.capabilityStore.getBotPolicy(captured.botId);
        if (policy.accessMode !== "custom" || !policy.custom) return false;
        const binding = await deps.capabilityStore.getBotBinding(captured.botId);
        const scope = binding?.fileScopes.find(
          (entry) =>
            entry.sourceId === captured.sourceId &&
            entry.option.kind === "approved_location" &&
            policy.custom!.fileScopeIds.includes(entry.option.id),
        );
        if (!scope) return false;
        const chat = await canonicalChatMetaForBot(captured.botId);
        const snapshot = await snapshotForAudience(captured.audienceId, captured.botId, [
          ...(chat ? retainedBotProviderForChat(chat) : []),
          ...(await retainedVisionProvider(captured.botId)),
        ]);
        await saveBotAccess({
          audienceId: captured.audienceId,
          botId: captured.botId,
          expectedRevision: policy.revision,
          refuseDriftedGrants: { message: BOT_FOLDER_GRANT_DRIFT_MESSAGE },
          access: {
            accessMode: "custom",
            catalogRevision: snapshot.catalog.revision,
            custom: {
              ...policy.custom,
              fileScopeIds: nextBotFileScopeIds(
                policy.custom.fileScopeIds,
                snapshot.catalog.fileScopes,
                scope.option.id,
                false,
              ),
            },
          },
        });
        return true;
      });
    },
    /** A receipt acknowledges a past durable effect; it never authorizes a tool call. */
    async botFolderGrantCommitted(botId: string, operationId: string): Promise<boolean> {
      return (
        (await deps.approvedFolders?.journal.list())?.some(
          (entry) =>
            entry.input.operationId === operationId &&
            entry.input.botId === botId &&
            entry.input.audienceId === "desktop:local" &&
            entry.state === "committed",
        ) ?? false
      );
    },
    /** The exact publication receipt; answer handlers never adopt a fresh revision. */
    async botFolderGrantPolicyRevision(botId: string, operationId: string): Promise<string> {
      const record = (await deps.approvedFolders?.journal.list())?.find(
        (entry) =>
          entry.input.operationId === operationId &&
          entry.input.botId === botId &&
          entry.state === "committed",
      );
      const policy = await deps.capabilityStore.getBotPolicy(botId);
      if (
        !record?.resultRevision ||
        record.resultRevision !== policy.revision ||
        !(await folderRootSelected(botId, record.rootId))
      )
        throw new Error("This Bot's access changed. Ask for access again.");
      return record.resultRevision;
    },
    initialize: ensureOperational,

    async list() {
      await ensureOperational();
      return deps.botStore.list();
    },

    async get(botId: string) {
      await ensureOperational();
      return deps.botStore.get(botId);
    },

    async createBot(input: CreateBotApplicationInput): Promise<BotDefinition> {
      await ensureOperational();
      const botId = input.botId ?? mintBotId();
      return runBotMutation(botId, async () => {
        if (input.botId !== undefined && (await deps.botStore.storedIds()).includes(botId)) {
          throw new Error("A bot with this identity already exists.");
        }
        const reservation = deps.managedWorkspace.reserve(botId);
        const operationId = mintOperationId();
        let operation = await beginPending({
          operationId,
          kind: "create_bot",
          botId,
          subject: {
            workspaceId: reservation.workspaceId,
            workspaceCreatedAt: reservation.createdAt,
          },
        });
        try {
          await deps.managedWorkspace.provision(botId, reservation);
          operation = await advance(operation, "workspace_provisioned");
          await createPolicy(botId, input.audienceId, input.access, input.grantFullWebSearch);
          operation = await advance(operation, "policy_committed");
          const bot = await deps.botStore.createWithId(botId, input.bot);
          operation = await advance(operation, "identity_committed");
          await deps.lifecycleJournal.complete(operationId, "identity_committed");
          reportBotCreated(input.presetId, input.source);
          deps.onBotCreated?.(bot);
          return bot;
        } catch (error) {
          const visible = await deps.botStore.get(botId);
          if (visible) {
            await reconcileVisibleCommit(operation, async () => {
              const committed = await deps.botStore.get(botId);
              if (!committed) throw new Error("The committed Bot identity disappeared.");
              await deps.managedWorkspace.resolve(botId);
              await requirePolicyForVisibleBot(botId);
            });
            reportBotCreated(input.presetId, input.source);
            deps.onBotCreated?.(visible);
            return (await deps.botStore.get(botId))!;
          }
          try {
            await deps.capabilityStore.rollbackUncommittedBotPolicy({
              botId,
              identityCommitted: false,
            });
            await deps.managedWorkspace.rollbackProvision({
              ...reservation,
              identityCommitted: false,
            });
            await deps.lifecycleJournal.rollback(operationId, operation.stage);
          } catch {
            // Preserve the original error and pending journal for startup repair.
          }
          throw error;
        }
      });
    },

    async updateBot(input: BotUpdateInput): Promise<BotDefinition> {
      await ensureOperational();
      return runBotMutation(input.id, async () => {
        await activeBot(input.id);
        await deps.managedWorkspace.resolve(input.id);
        await requirePolicyForVisibleBot(input.id);
        return deps.botStore.update(input);
      });
    },

    updateBotAccess: (input: UpdateBotAccessInput) => saveBotAccess(input),
    onAccessChange(listener: (botId: string) => void): () => void {
      accessListeners.add(listener);
      return () => {
        accessListeners.delete(listener);
      };
    },

    /**
     * Hard-delete the Bot's photo, managed home, access, chat rows and record
     * (record last). The durable runtime calls this after it has aborted the
     * Bot's run, destroyed its session and removed its routines and bindings.
     * Idempotent: deleting a missing Bot is a no-op, and an interrupted delete
     * resumes its pending operation.
     */
    async deleteBot(input: { botId: string }): Promise<void> {
      await ensureOperational();
      return runBotMutation(input.botId, async () => {
        const pending = (await deps.lifecycleJournal.listPending()).some(
          (operation) => operation.kind === "delete_bot" && operation.botId === input.botId,
        );
        if (!pending && !(await deps.botStore.storedIds()).includes(input.botId)) return;
        await finishDeleteBot(await beginOrResumeDelete(input.botId));
      });
    },

    async createChat(input: CreateBotChatApplicationInput): Promise<Chat> {
      await ensureOperational();
      return runBotMutation(input.botId, () => createChatUnderMutation(input));
    },

    async getCanonicalChat(botId: string): Promise<Chat | null> {
      await ensureOperational();
      await activeBot(botId);
      await deps.managedWorkspace.resolve(botId);
      return canonicalChatForBot(botId);
    },

    async withBotMutation<Result>(
      botId: string,
      action: (operations: {
        createChat(input: Omit<CreateBotChatApplicationInput, "botId">): Promise<Chat>;
        managedWorkspace: BotManagedWorkspaceResolution;
      }) => Promise<Result>,
    ): Promise<Result> {
      await ensureOperational();
      return runBotMutation(botId, async () => {
        await activeBot(botId);
        const managedWorkspace = await deps.managedWorkspace.resolve(botId);
        return action({
          createChat: (input) => createChatUnderMutation({ ...input, botId }),
          managedWorkspace,
        });
      });
    },

    async copyChat(input: CopyBotChatApplicationInput): Promise<Chat> {
      await ensureOperational();
      return runBotMutation(input.botId, async () => {
        await activeBot(input.botId);
        await deps.managedWorkspace.resolve(input.botId);
        const source = await readChatMeta(input.sourceChatId);
        if (!source || source.botId !== input.botId) {
          throw new Error("This Bot chat is no longer available.");
        }
        const canonical = await canonicalChatForBot(input.botId);
        if (!canonical) throw new Error("This Bot chat is no longer available.");
        return canonical;
      });
    },

    async deleteChat(input: {
      botId: string;
      chatId: string;
      assertCurrent?: (chat: Chat) => void | Promise<void>;
    }): Promise<void> {
      await ensureOperational();
      return runBotMutation(input.botId, async () => {
        await activeBot(input.botId);
        const chat = await readChatMeta(input.chatId);
        if (!chat || chat.botId !== input.botId) {
          throw new Error("This Bot chat is no longer available.");
        }
        if ((await canonicalChatMetaForBot(input.botId))?.id !== chat.id) {
          throw new BotHistoricalChatReadOnlyError();
        }
        throw new BotPersistentChatDeletionError();
      });
    },

    async getBotAccess(botId: string) {
      await ensureOperational();
      return deps.capabilityStore.getBotPolicy(botId);
    },

    async botWebSearchEnabled(botId: string) {
      await ensureOperational();
      return deps.capabilityStore.getBotWebSearchEnabled(botId);
    },

    async capabilityCatalog(audienceId: string, botId?: string) {
      await ensureOperational();
      const snapshot = await capabilityCatalogSnapshot(audienceId, botId);
      if (botId !== undefined && snapshot.catalog.skillsEnabled === false) {
        // Full Bots have no exact Custom binding, but their existing chat
        // reductions still own saved skill IDs. Retain safe presentation-only
        // tombstones so native readers/editors can preserve those reductions.
        // Never turn these IDs into runtime resources or new positive grants.
        const chats = await deps.chatStore.listByBot(botId);
        const policies = await Promise.all(
          chats.map(({ id }) => deps.capabilityStore.getChatPolicy(id)),
        );
        const skills = new Map(snapshot.catalog.skills.map((option) => [option.id, option]));
        for (const policy of policies) {
          if (policy.botId !== botId || policy.mode !== "custom") continue;
          for (const id of policy.custom.skillIds) {
            if (!skills.has(id)) skills.set(id, { id, label: "Saved skill", available: false });
          }
        }
        return finalizeBotCapabilityCatalog({
          ...snapshot.catalog,
          skills: [...skills.values()].sort((left, right) => left.id.localeCompare(right.id)),
        });
      }
      return snapshot.catalog;
    },

    /**
     * The thinking levels one catalog model supports, named by the opaque ids
     * the model picker shows. Null when the catalog has no such model or its
     * record can't be read. Only that one model is resolved.
     */
    async modelThinkingLevels(
      audienceId: string,
      botId: string | undefined,
      providerId: string,
      modelId: string,
    ): Promise<BotRoutineThinkingLevel[] | null> {
      await ensureOperational();
      const levelsFor = deps.modelThinkingLevels;
      if (!levelsFor) return null;
      const snapshot = await capabilityCatalogSnapshot(audienceId, botId);
      const provider = snapshot.resources.providers.find((row) => row.option.id === providerId);
      const model = provider?.models.find((row) => row.option.id === modelId);
      if (!provider || !model) return null;
      try {
        return await levelsFor(provider.sourceId, model.sourceId);
      } catch {
        return null;
      }
    },

    async modelSelection(audienceId: string, botId: string) {
      await ensureOperational();
      const bot = await deps.botStore.get(botId);
      if (!bot) throw new Error("This Bot is no longer available.");
      const authority = await deps.capabilityStore.getBotModelAuthority(botId);
      if (!authority) return undefined;
      const chat = await canonicalChatMetaForBot(botId);
      if (
        chat &&
        (chat.providerId !== authority.binding.sourceProviderId ||
          chat.model !== authority.binding.sourceModelId)
      ) {
        return undefined;
      }
      void audienceId;
      return { ...authority.selection };
    },

    async visionModelSelection(audienceId: string, botId: string) {
      await ensureOperational();
      if (!(await deps.botStore.get(botId))) throw new Error("This Bot is no longer available.");
      const authority = await deps.capabilityStore.getBotVisionModelAuthority?.(botId);
      void audienceId;
      return authority ? { ...authority.selection } : undefined;
    },

    async updateChatAccess(input: {
      audienceId: string;
      botId: string;
      chatId: string;
      expectedRevision: string;
      access: BotChatAccessUpdate;
    }) {
      await ensureOperational();
      return runBotMutation(input.botId, async () => {
        await activeBot(input.botId);
        const chat = await readChatMeta(input.chatId);
        if (!chat || chat.botId !== input.botId) {
          throw new Error("This Bot chat is no longer available.");
        }
        if ((await canonicalChatMetaForBot(input.botId))?.id !== chat.id) {
          throw new BotHistoricalChatReadOnlyError();
        }
        return withFreshInventoryLease(async (assertCurrent) => {
          const snapshot = await snapshotForAudience(
            input.audienceId,
            input.botId,
            retainedBotProviderForChat(chat),
          );
          const access: BotChatAccessUpdate = withCurrentCatalogRevision(
            input.access,
            snapshot.catalog.revision,
          );
          assertCurrent();
          return deps.capabilityStore.updateChatPolicy({
            chatId: input.chatId,
            expectedRevision: input.expectedRevision,
            catalog: snapshot.catalog,
            access,
            assertCurrent,
          });
        });
      });
    },

    async noticeStatus(audienceId: string) {
      await ensureOperational();
      return deps.capabilityStore.noticeStatus(audienceId);
    },

    async acknowledgeNotice(
      audienceId: string,
      acknowledgement: BotNoticeAcknowledgement,
      assertCurrent?: () => void,
      options?: { keepReviewFirst?: boolean },
    ) {
      await ensureOperational();
      return deps.capabilityStore.acknowledgeNotice(
        audienceId,
        acknowledgement,
        assertCurrent,
        options,
      );
    },

    async revokeNoticeAudience(audienceId: string) {
      await ensureOperational();
      return deps.capabilityStore.revokeNoticeAudience(audienceId);
    },

    async resolveManagedWorkspace(botId: string) {
      await ensureOperational();
      await activeBot(botId);
      return deps.managedWorkspace.resolve(botId);
    },

    async listChats(botId: string) {
      await ensureOperational();
      if (!(await deps.botStore.get(botId))) {
        throw new Error("This Bot is no longer available.");
      }
      return deps.chatStore.listByBot(botId);
    },

    /**
     * Authorize a retained external chat handle without exposing whether
     * policy, notice, or exact Custom bindings caused a denial. Historical
     * reads remain available; every write requires current active runtime
     * authority and the caller's one-time notice decision.
     */
    async authorizeRetainedChat(input: {
      audienceId: string;
      botId: string;
      chatId: string;
      access: "read" | "write";
    }): Promise<boolean> {
      try {
        await ensureOperational();
        const [bot, chat] = await Promise.all([
          deps.botStore.get(input.botId),
          readChatMeta(input.chatId),
        ]);
        if (!bot || !chat || chat.botId !== input.botId) return false;
        await deps.capabilityStore.assertBotAuthorityMatchesIdentity({
          botId: input.botId,
          archived: false,
        });
        const [botPolicy, chatPolicy] = await Promise.all([
          deps.capabilityStore.getBotPolicy(input.botId),
          deps.capabilityStore.getChatPolicy(input.chatId),
        ]);
        if (
          botPolicy.botId !== input.botId ||
          chatPolicy.botId !== input.botId ||
          chatPolicy.chatId !== input.chatId
        ) {
          return false;
        }
        if (input.access === "read") return true;
        if ((await canonicalChatMetaForBot(input.botId))?.id !== input.chatId) {
          return false;
        }

        const binding =
          botPolicy.accessMode === "custom"
            ? await deps.capabilityStore.getBotBinding(input.botId)
            : undefined;
        if (botPolicy.accessMode === "custom" && !binding) return false;
        const snapshot = await deps.catalog.snapshotForRuntime({
          botId: input.botId,
          ...(binding ? { retainedBindings: [binding] } : {}),
          retainedProviders: retainedBotProviderForChat(chat),
        });
        const admission = await deps.capabilityStore.admit({
          audienceId: input.audienceId,
          botId: input.botId,
          chatId: input.chatId,
          snapshot,
        });
        admission.lease.release();
        return true;
      } catch {
        return false;
      }
    },

    /**
     * Whether a Custom-access Bot lacks a connection (by its server id). Full
     * access uses every enabled connection, so it never lacks one.
     */
    async botLacksConnection(botId: string, sourceId: string): Promise<boolean> {
      await ensureOperational();
      if ((await deps.capabilityStore.getBotPolicy(botId)).accessMode !== "custom") return false;
      const binding = await deps.capabilityStore.getBotBinding(botId);
      return !binding?.connections.some((connection) => connection.sourceId === sourceId);
    },

    /**
     * "Add to this Bot" on a connect card: add one connection, already set up
     * in Aiden, to a Custom-access Bot's own selection. Only the person's tap
     * calls this; nothing grants a connection on its own. Everything else in
     * the Bot's access stays as it was.
     */
    async grantBotConnection(input: {
      audienceId: string;
      botId: string;
      sourceId: string;
    }): Promise<"added" | "already_allowed"> {
      await ensureOperational();
      const policy = await deps.capabilityStore.getBotPolicy(input.botId);
      if (policy.accessMode !== "custom") return "already_allowed";
      const chat = await canonicalChatMetaForBot(input.botId);
      const snapshot = await snapshotForAudience(input.audienceId, input.botId, [
        ...(chat ? retainedBotProviderForChat(chat) : []),
        ...(await retainedVisionProvider(input.botId)),
      ]);
      const option = snapshot.resources.connections.find(
        (connection) => connection.sourceId === input.sourceId,
      )?.option;
      if (!option?.available) {
        throw new Error("Connect this app in Aiden first.");
      }
      if (policy.custom.connectionIds.includes(option.id)) return "already_allowed";
      // The policy revision fences a change made on another surface meanwhile.
      // Saving re-binds the whole selection to current facts, so one app's tap
      // must not quietly re-approve anything else that changed since the
      // person last saved this Bot's access: the save refuses then, under the
      // same inventory lease it binds with.
      await service.updateBotAccess({
        audienceId: input.audienceId,
        botId: input.botId,
        expectedRevision: policy.revision,
        refuseDriftedGrants: true,
        access: {
          accessMode: "custom",
          catalogRevision: snapshot.catalog.revision,
          custom: { ...policy.custom, connectionIds: [...policy.custom.connectionIds, option.id] },
        },
      });
      return "added";
    },
  };
  return service;
}

export type BotApplicationService = ReturnType<typeof createBotApplicationService>;
