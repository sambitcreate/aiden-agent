import {
  BOT_ISSUE_LIMITS,
  botIssueActionOf,
  BOT_ISSUE_ID_PATTERN,
  botIssueKindOf,
} from "../../../renderer/shared/bot-issues.js";
import { isRecord } from "../../shared/guards.js";
import { BOT_STARTER_INSTRUCTIONS } from "../../../renderer/shared/bot-presets.js";
import {
  BOT_CHAT_ACTIVITY_LEVELS,
  BOT_CHAT_ACTIVITY_WORDINGS,
} from "../../../renderer/shared/bots.js";
import {
  boundedText,
  AIDEN_REMOTE_BOT_ID,
  hasOwn,
  boundedIntegerValue,
  dateTimeValue,
  enumMember,
  compareStrictRfc3339,
  boundedBotId,
  parseBotAvatarView,
  boundedRevision,
  assertExactKeys,
  parseBotSemanticAvatar,
  requiredBooleanValue,
  parseBotConversationItem,
  AIDEN_REMOTE_BOT_MAX_AVATAR_BYTES,
  planDisplayText,
  boundedPluginId,
} from "./primitives.js";
import {
  type AidenRemoteBotSummary,
  type AidenRemoteBotSessionStateKind,
  type AidenRemoteBotSummaryBase,
  type AidenRemoteBotList,
  type AidenRemoteBotCreateRequest,
  type AidenRemoteBotChatActivity,
  type AidenRemoteBotIdentityPatchRequest,
  type AidenRemoteBotConversationPage,
  type AidenRemoteBotConversationQuery,
  type AidenRemoteBotChatCreateRequest,
  type AidenRemoteBotCapabilityOption,
  type AidenRemoteBotFileScopeOption,
  type AidenRemoteBotProviderOption,
  type AidenRemoteBotModelOption,
  type AidenRemoteBotCapabilityCatalog,
  type AidenRemoteBotCustomSelection,
  type AidenRemoteBotAccessView,
  type AidenRemoteBotAccessViewBase,
  type AidenRemoteBotDetail,
  type AidenRemoteBotAccessUpdateRequest,
  type AidenRemoteBotAvatarUploadRequest,
  type AidenRemoteBotMemoryTarget,
  type AidenRemoteBotMemoryStore,
  type AidenRemoteBotMemory,
  type AidenRemoteBotMemoryEditRequest,
  type AidenRemoteBotMemoryEditResponse,
  type AidenRemoteBotAllowedList,
  type AidenRemoteBotAllowedEntry,
  type AidenRemoteBotIssueAction,
  type AidenRemoteBotIssue,
  type AidenRemoteBotIssueActRequest,
  type AidenRemoteBotIssueActReceipt,
  type AidenRemoteBotConnectionRequest,
  type AidenRemoteBotConnectionRequestReceipt,
  type AidenRemoteBotConnectionChip,
  type AidenRemoteBotPresetList,
  type AidenRemoteBotPreset,
  type AidenRemoteBotPresetCreateRequest,
  type AidenRemoteBotPresetCreateResult,
  type AidenRemoteBotSpendingList,
  type AidenRemoteBotSpendRow,
} from "./types.js";
import {
  AIDEN_REMOTE_BOT_LAST_TURN_ENDS,
  AIDEN_REMOTE_BOT_HEALTH_STATES,
  AIDEN_REMOTE_BOT_SESSION_STATES,
  AIDEN_REMOTE_HOST_FEED_BOT_PREVIEW_MAX,
  AIDEN_REMOTE_IGNORED_BOT_IDENTITY_FIELDS,
  AIDEN_REMOTE_BOT_MEMORY_STORE_MAX_ENTRIES,
  AIDEN_REMOTE_BOT_MEMORY_ENTRY_MAX_CHARS,
  AIDEN_REMOTE_BOT_SUBMISSION_ID,
  AIDEN_REMOTE_BOT_ALLOWED_PAGE_SIZE,
  AIDEN_REMOTE_BOT_ISSUE_MAX,
  AIDEN_REMOTE_BOT_PRESETS_MAX,
  AIDEN_REMOTE_BOT_SPENDING_MAX_ROWS,
} from "./revisions.js";

const AIDEN_REMOTE_BOT_MAX_COUNT = 256;

const AIDEN_REMOTE_BOT_MAX_CONVERSATIONS = 50;

const AIDEN_REMOTE_BOT_MAX_CATALOG_MODELS = 512;

const AIDEN_REMOTE_BOT_MAX_AVATAR_BASE64_CHARACTERS = 5_592_408;

function boundedOpaqueSelectionId(value: unknown, label: string): string {
  const id = boundedText(value, label, 128);
  if (!AIDEN_REMOTE_BOT_ID.test(id)) {
    throw new Error(`${label} must be a path-safe opaque identifier.`);
  }
  return id;
}

export function parseAidenRemoteBotSummary(value: unknown): AidenRemoteBotSummary {
  const summary = parseBotSummaryFields(value);
  const record = value as Record<string, unknown>;
  const issueCount = hasOwn(record, "issueCount")
    ? boundedIntegerValue(record.issueCount, "Bot issueCount", 0, BOT_ISSUE_LIMITS.openPerBot)
    : undefined;
  if (hasOwn(record, "needsYou") && record.needsYou !== true) {
    throw new Error("Bot summary needsYou must be true when present.");
  }
  const withIssues = {
    ...summary,
    ...(issueCount === undefined ? {} : { issueCount }),
    ...(record.needsYou === true ? { needsYou: true as const } : {}),
    ...(hasOwn(record, "lastActiveAt")
      ? { lastActiveAt: dateTimeValue(record.lastActiveAt, "Bot summary lastActiveAt") }
      : {}),
    ...(hasOwn(record, "lastTurnEnd")
      ? {
          lastTurnEnd: enumMember(
            record.lastTurnEnd,
            AIDEN_REMOTE_BOT_LAST_TURN_ENDS,
            "Bot summary lastTurnEnd",
          ),
        }
      : {}),
  };
  if (!hasOwn(record, "paused")) {
    assertBotPausedAgreesWithState(summary.sessionState, false, "Bot summary");
    return withIssues;
  }
  if (record.paused !== true) throw new Error("Bot summary paused must be true when present.");
  assertBotPausedAgreesWithState(summary.sessionState, true, "Bot summary");
  return { ...withIssues, paused: true };
}

/** Revision 37: a `paused` flag and a `paused` session state always travel together. */
function assertBotPausedAgreesWithState(
  sessionState: AidenRemoteBotSessionStateKind | undefined,
  paused: boolean,
  label: string,
): void {
  if (sessionState === undefined) return;
  if ((sessionState === "paused") !== paused) {
    throw new Error(`${label} paused must agree with its sessionState.`);
  }
}

function parseBotSummaryFields(value: unknown): AidenRemoteBotSummary {
  if (!isRecord(value)) throw new Error("Bot summary must be an object.");
  const health = enumMember(value.health, AIDEN_REMOTE_BOT_HEALTH_STATES, "Bot health");
  const createdAt = dateTimeValue(value.createdAt, "Bot createdAt");
  const updatedAt = dateTimeValue(value.updatedAt, "Bot updatedAt");
  if (compareStrictRfc3339(updatedAt, "Bot updatedAt", createdAt, "Bot createdAt") < 0) {
    throw new Error("Bot updatedAt must not precede createdAt.");
  }
  if (hasOwn(value, "archivedAt")) throw new Error("Bot summaries no longer carry archivedAt.");
  const base: AidenRemoteBotSummaryBase = {
    id: boundedBotId(value.id, "Bot id"),
    name: boundedText(value.name, "Bot name", 80),
    purpose: boundedText(value.purpose, "Bot purpose", 280, true),
    avatar: parseBotAvatarView(value.avatar),
    createdAt,
    updatedAt,
    revision: boundedRevision(value.revision, "Bot revision"),
  };
  return {
    ...base,
    health,
    ...(hasOwn(value, "sessionState")
      ? {
          sessionState: enumMember(
            value.sessionState,
            AIDEN_REMOTE_BOT_SESSION_STATES,
            "Bot sessionState",
          ),
        }
      : {}),
  };
}

/**
 * A host feed Bot row: a Bot summary without `issueCount` (a phone shape),
 * plus revision 52's `needsYou`, `failed` and `lastReplyAt` and revision 66's
 * `preview`, one trimmed plain line, and `summarized`.
 */
export function parseAidenRemoteHostFeedBot(
  value: unknown,
  label = "Host feed Bot",
): Record<string, unknown> {
  if (!isRecord(value)) throw new Error(`${label} must be an object.`);
  if (hasOwn(value, "issueCount")) throw new Error(`${label} carries no issueCount.`);
  const { needsYou, failed, lastReplyAt, preview, summarized, ...summary } = value;
  parseAidenRemoteBotSummary(summary);
  assertExactKeys(
    summary,
    [
      "id",
      "name",
      "purpose",
      "avatar",
      "health",
      "createdAt",
      "updatedAt",
      "revision",
      "sessionState",
      "paused",
    ],
    label,
  );
  if (needsYou !== undefined && needsYou !== true)
    throw new Error(`${label} needsYou must be true when present.`);
  if (failed !== undefined && failed !== true)
    throw new Error(`${label} failed must be true when present.`);
  if (summarized !== undefined && summarized !== true)
    throw new Error(`${label} summarized must be true when present.`);
  if (lastReplyAt !== undefined) dateTimeValue(lastReplyAt, `${label} lastReplyAt`);
  if (preview !== undefined) {
    const text = boundedText(preview, `${label} preview`, AIDEN_REMOTE_HOST_FEED_BOT_PREVIEW_MAX);
    if (
      text.trim() !== text ||
      /[\p{Cc}\p{Cf}\u2028\u2029]/u.test(text.replace(/[\u200C\u200D]/gu, ""))
    ) {
      throw new Error(`${label} preview must be one trimmed plain line.`);
    }
  }
  return value;
}

export function parseAidenRemoteBotList(value: unknown): AidenRemoteBotList {
  if (!isRecord(value) || !Array.isArray(value.bots)) {
    throw new Error("Bot list must contain a bots array.");
  }
  if (value.bots.length > AIDEN_REMOTE_BOT_MAX_COUNT) {
    throw new Error("Bot list exceeds 256 entries.");
  }
  if (value.maxBots !== AIDEN_REMOTE_BOT_MAX_COUNT) {
    throw new Error("Bot list maxBots must be 256.");
  }
  const bots = value.bots.map(parseAidenRemoteBotSummary);
  const botIds = new Set(bots.map((bot) => bot.id));
  if (botIds.size !== bots.length) throw new Error("Bot list ids must be unique.");
  assertExactKeys(value, ["bots", "maxBots", "messaging"], "Bot list");
  return {
    bots,
    maxBots: AIDEN_REMOTE_BOT_MAX_COUNT,
    ...(hasOwn(value, "messaging")
      ? { messaging: parseAidenRemoteBotMessagingSettings(value.messaging) }
      : {}),
  };
}

export function parseAidenRemoteBotCreateRequest(value: unknown): AidenRemoteBotCreateRequest {
  if (!isRecord(value)) throw new Error("Bot create request must be an object.");
  assertExactKeys(
    value,
    [
      "name",
      "purpose",
      ...AIDEN_REMOTE_IGNORED_BOT_IDENTITY_FIELDS,
      "instructions",
      "avatar",
      "access",
    ],
    "Bot create request",
  );
  ignoreRetiredBotGreeting(value, "Bot create");
  return {
    name: boundedText(value.name, "Bot create name", 80),
    // Revision 61 one-field create: `{name, avatar}` is a whole request. No
    // purpose is an empty one; no instructions are the starter text, with
    // which the Bot asks what to help with.
    purpose: hasOwn(value, "purpose")
      ? boundedText(value.purpose, "Bot create purpose", 280, true)
      : "",
    instructions: hasOwn(value, "instructions")
      ? boundedText(value.instructions, "Bot create instructions", 32_000)
      : BOT_STARTER_INSTRUCTIONS,
    avatar: parseBotSemanticAvatar(value.avatar, true),
    ...(hasOwn(value, "access")
      ? { access: parseAidenRemoteBotAccessUpdateRequest(value.access) }
      : {}),
  };
}

/**
 * An older phone's `openingGreeting` must still be a bounded string (so a
 * malformed body keeps failing), but it is dropped: the greeting is retired.
 */
function ignoreRetiredBotGreeting(value: Record<string, unknown>, label: string): void {
  if (hasOwn(value, "openingGreeting"))
    boundedText(value.openingGreeting, `${label} openingGreeting`, 2_000, true);
}

/** A Chat activity choice: exact keys, known values. */
export function parseAidenRemoteBotChatActivity(value: unknown): AidenRemoteBotChatActivity {
  if (!isRecord(value)) throw new Error("Bot chat activity must be an object.");
  assertExactKeys(value, ["level", "wording"], "Bot chat activity");
  return {
    level: enumMember(value.level, BOT_CHAT_ACTIVITY_LEVELS, "Bot chat activity level"),
    wording: enumMember(value.wording, BOT_CHAT_ACTIVITY_WORDINGS, "Bot chat activity wording"),
  };
}

export function parseAidenRemoteBotMessagingSettings(value: unknown): { enabled: boolean } {
  if (!isRecord(value)) throw new Error("Bot messaging settings must be an object.");
  assertExactKeys(value, ["enabled"], "Bot messaging settings");
  return { enabled: requiredBooleanValue(value.enabled, "Bot messaging enabled") };
}

function parseAidenRemoteBotMessaging(
  value: unknown,
  patch = false,
): { receive?: boolean; send?: boolean } {
  if (!isRecord(value)) throw new Error("Bot messaging must be an object.");
  assertExactKeys(value, ["receive", "send"], "Bot messaging");
  if (patch && Object.keys(value).length === 0)
    throw new Error("Bot messaging patch must change a switch.");
  return {
    ...(!patch || hasOwn(value, "receive")
      ? { receive: requiredBooleanValue(value.receive, "Bot messaging receive") }
      : {}),
    ...(!patch || hasOwn(value, "send")
      ? { send: requiredBooleanValue(value.send, "Bot messaging send") }
      : {}),
  };
}

export function parseAidenRemoteBotIdentityPatchRequest(
  value: unknown,
  options: { allowChatActivity?: boolean; allowBotMessaging?: boolean } = {},
): AidenRemoteBotIdentityPatchRequest {
  if (!isRecord(value)) throw new Error("Bot identity patch must be an object.");
  const allowed = [
    "name",
    "purpose",
    ...AIDEN_REMOTE_IGNORED_BOT_IDENTITY_FIELDS,
    "instructions",
    "avatar",
    // Revision 30: older hosts reject the key, so phones send it only where it is announced.
    ...(options.allowChatActivity === true ? ["chatActivity"] : []),
    ...(options.allowBotMessaging === true ? ["botMessaging"] : []),
  ];
  assertExactKeys(value, allowed, "Bot identity patch");
  if (Object.keys(value).length === 0) {
    throw new Error("Bot identity patch must change at least one field.");
  }
  // A patch carrying only the retired greeting is a valid no-op.
  ignoreRetiredBotGreeting(value, "Bot identity");
  return {
    ...(hasOwn(value, "name") ? { name: boundedText(value.name, "Bot identity name", 80) } : {}),
    ...(hasOwn(value, "purpose")
      ? { purpose: boundedText(value.purpose, "Bot identity purpose", 280, true) }
      : {}),
    ...(hasOwn(value, "instructions")
      ? { instructions: boundedText(value.instructions, "Bot identity instructions", 32_000) }
      : {}),
    ...(hasOwn(value, "avatar") ? { avatar: parseBotSemanticAvatar(value.avatar, true) } : {}),
    ...(hasOwn(value, "chatActivity")
      ? { chatActivity: parseAidenRemoteBotChatActivity(value.chatActivity) }
      : {}),
    ...(hasOwn(value, "botMessaging")
      ? { botMessaging: parseAidenRemoteBotMessaging(value.botMessaging, true) }
      : {}),
  };
}

export function parseAidenRemoteBotConversationPage(
  value: unknown,
): AidenRemoteBotConversationPage {
  if (!isRecord(value) || !Array.isArray(value.conversations)) {
    throw new Error("Bot conversation page must contain conversations.");
  }
  if (value.conversations.length > AIDEN_REMOTE_BOT_MAX_CONVERSATIONS) {
    throw new Error("Bot conversation page exceeds 50 entries.");
  }
  const conversations = value.conversations.map(parseBotConversationItem);
  if (new Set(conversations.map((item) => item.chatId)).size !== conversations.length) {
    throw new Error("Bot conversation page chat ids must be unique.");
  }
  return {
    conversations,
    ...(hasOwn(value, "nextCursor")
      ? { nextCursor: boundedText(value.nextCursor, "Bot conversation cursor", 128) }
      : {}),
  };
}

export function parseAidenRemoteBotConversationQuery(
  value: unknown,
): AidenRemoteBotConversationQuery {
  if (!isRecord(value)) throw new Error("Bot conversation query fixture must be an object.");
  assertExactKeys(value, ["cursor", "query", "botId", "limit"], "Bot conversation query");
  return {
    ...(hasOwn(value, "cursor")
      ? { cursor: boundedText(value.cursor, "Bot conversation query cursor", 128) }
      : {}),
    ...(hasOwn(value, "query")
      ? { query: boundedText(value.query, "Bot conversation search query", 200, true) }
      : {}),
    ...(hasOwn(value, "botId")
      ? { botId: boundedBotId(value.botId, "Bot conversation query botId") }
      : {}),
    ...(hasOwn(value, "limit")
      ? { limit: boundedIntegerValue(value.limit, "Bot conversation query limit", 1, 50) }
      : {}),
  };
}

export function parseAidenRemoteBotChatCreateRequest(
  value: unknown,
): AidenRemoteBotChatCreateRequest {
  if (!isRecord(value)) throw new Error("Bot chat create request must be an object.");
  assertExactKeys(value, ["providerId", "modelId"], "Bot chat create request");
  const hasProviderId = hasOwn(value, "providerId");
  const hasModelId = hasOwn(value, "modelId");
  if (hasProviderId !== hasModelId) {
    throw new Error("Bot chat create providerId and modelId must be supplied together.");
  }
  return hasProviderId
    ? {
        providerId: boundedText(value.providerId, "Bot chat providerId", 256),
        modelId: boundedText(value.modelId, "Bot chat modelId", 512),
      }
    : {};
}

function parseBotCapabilityOption(value: unknown, label: string): AidenRemoteBotCapabilityOption {
  if (!isRecord(value)) throw new Error(`${label} must be an object.`);
  return {
    id: boundedOpaqueSelectionId(value.id, `${label} id`),
    label: boundedText(value.label, `${label} label`, 120),
    available: requiredBooleanValue(value.available, `${label} available`),
    ...(hasOwn(value, "description")
      ? { description: boundedText(value.description, `${label} description`, 280, true) }
      : {}),
  };
}

function parseBotFileScopeOption(value: unknown): AidenRemoteBotFileScopeOption {
  if (!isRecord(value)) throw new Error("Bot file scope must be an object.");
  return {
    ...parseBotCapabilityOption(value, "Bot file scope"),
    kind: enumMember(
      value.kind,
      ["full_mac", "bot_home", "approved_location"] as const,
      "Bot file scope kind",
    ),
  };
}

function parseBotProviderOption(value: unknown): AidenRemoteBotProviderOption {
  if (!isRecord(value) || !Array.isArray(value.models)) {
    throw new Error("Bot provider option must contain models.");
  }
  if (value.models.length > 256) throw new Error("Bot provider model list exceeds 256 entries.");
  const models = value.models.map((model, index): AidenRemoteBotModelOption => {
    if (!isRecord(model)) throw new Error(`Bot provider model ${index} must be an object.`);
    return {
      id: boundedText(model.id, `Bot provider model ${index} id`, 512),
      label: boundedText(model.label, `Bot provider model ${index} label`, 160),
      available: requiredBooleanValue(model.available, `Bot provider model ${index} available`),
      supportsImages: requiredBooleanValue(
        model.supportsImages,
        `Bot provider model ${index} supportsImages`,
      ),
    };
  });
  if (new Set(models.map((model) => model.id)).size !== models.length) {
    throw new Error("Bot provider model ids must be unique per provider.");
  }
  return {
    id: boundedText(value.id, "Bot provider id", 256),
    label: boundedText(value.label, "Bot provider label", 120),
    available: requiredBooleanValue(value.available, "Bot provider available"),
    models,
  };
}

function assertUniqueOptionIds(options: readonly { id: string }[], label: string): void {
  if (new Set(options.map((option) => option.id)).size !== options.length) {
    throw new Error(`${label} ids must be unique.`);
  }
}

export function parseAidenRemoteBotCapabilityCatalog(
  value: unknown,
): AidenRemoteBotCapabilityCatalog {
  if (!isRecord(value)) throw new Error("Bot capability catalog must be an object.");
  const boundedArray = (candidate: unknown, label: string, maximum: number): unknown[] => {
    if (!Array.isArray(candidate) || candidate.length > maximum) {
      throw new Error(`${label} must contain at most ${maximum} entries.`);
    }
    return candidate;
  };
  const providers = boundedArray(value.providers, "Bot catalog providers", 64).map(
    parseBotProviderOption,
  );
  if (
    providers.reduce((total, provider) => total + provider.models.length, 0) >
    AIDEN_REMOTE_BOT_MAX_CATALOG_MODELS
  ) {
    throw new Error("Bot catalog exceeds 512 total provider models.");
  }
  const fileScopes = boundedArray(value.fileScopes, "Bot catalog file scopes", 64).map(
    parseBotFileScopeOption,
  );
  const connections = boundedArray(value.connections, "Bot catalog connections", 128).map(
    (option) => parseBotCapabilityOption(option, "Bot connection"),
  );
  const skills = boundedArray(value.skills, "Bot catalog skills", 256).map((option) =>
    parseBotCapabilityOption(option, "Bot skill"),
  );
  const otherCapabilities = boundedArray(
    value.otherCapabilities,
    "Bot catalog other capabilities",
    128,
  ).map((option) => parseBotCapabilityOption(option, "Bot other capability"));
  assertUniqueOptionIds(providers, "Bot provider");
  assertUniqueOptionIds(fileScopes, "Bot file scope");
  assertUniqueOptionIds(connections, "Bot connection");
  assertUniqueOptionIds(skills, "Bot skill");
  assertUniqueOptionIds(otherCapabilities, "Bot other capability");
  return {
    revision: boundedRevision(value.revision, "Bot capability catalog revision"),
    providers,
    fileScopes,
    shellAvailable: requiredBooleanValue(value.shellAvailable, "Bot catalog shellAvailable"),
    connections,
    skills,
    ...(value.skillsEnabled === undefined
      ? {}
      : {
          skillsEnabled: requiredBooleanValue(value.skillsEnabled, "Bot catalog skillsEnabled"),
        }),
    otherCapabilities,
  };
}

function parseBoundedUniqueIds(
  value: unknown,
  label: string,
  maximum: number,
  itemMaximum = 128,
): string[] {
  if (!Array.isArray(value) || value.length > maximum) {
    throw new Error(`${label} must contain at most ${maximum} entries.`);
  }
  const ids = value.map((entry) => {
    const id = boundedText(entry, `${label} item`, itemMaximum);
    if (!AIDEN_REMOTE_BOT_ID.test(id)) {
      throw new Error(`${label} items must be path-safe opaque identifiers.`);
    }
    return id;
  });
  if (new Set(ids).size !== ids.length) throw new Error(`${label} must be unique.`);
  return ids;
}

function parseBotCustomSelection(
  value: unknown,
  exactRequest: boolean,
): AidenRemoteBotCustomSelection {
  if (!isRecord(value)) throw new Error("Bot custom selection must be an object.");
  if (exactRequest) {
    assertExactKeys(
      value,
      [
        "providerId",
        "modelId",
        "fileScopeIds",
        "shellEnabled",
        "connectionIds",
        "skillIds",
        "otherCapabilityIds",
      ],
      "Bot custom selection",
    );
  }
  return {
    fileScopeIds: parseBoundedUniqueIds(value.fileScopeIds, "Bot custom file scopes", 64),
    shellEnabled: requiredBooleanValue(value.shellEnabled, "Bot custom shellEnabled"),
    connectionIds: parseBoundedUniqueIds(value.connectionIds, "Bot custom connections", 128),
    skillIds: parseBoundedUniqueIds(value.skillIds, "Bot custom skills", 256),
    otherCapabilityIds: parseBoundedUniqueIds(
      value.otherCapabilityIds,
      "Bot custom other capabilities",
      128,
    ),
    providerId: boundedText(value.providerId, "Bot custom providerId", 256),
    modelId: boundedText(value.modelId, "Bot custom modelId", 512),
  };
}

export function parseAidenRemoteBotAccessView(value: unknown): AidenRemoteBotAccessView {
  if (!isRecord(value)) throw new Error("Bot access view must be an object.");
  const accessMode = enumMember(value.accessMode, ["full", "custom"] as const, "Bot access mode");
  const custom =
    value.custom === undefined ? undefined : parseBotCustomSelection(value.custom, false);
  if ((accessMode === "custom") !== (custom !== undefined)) {
    throw new Error("Bot Custom access and custom selection must agree.");
  }
  const base: AidenRemoteBotAccessViewBase = {
    botId: boundedBotId(value.botId, "Bot access botId"),
    revision: boundedRevision(value.revision, "Bot access revision"),
    policyEpoch: boundedRevision(value.policyEpoch, "Bot access policyEpoch"),
    summary: boundedText(value.summary, "Bot access summary", 280),
  };
  return accessMode === "custom"
    ? { ...base, accessMode, custom: custom! }
    : { ...base, accessMode };
}

function parseRemoteNullableModelSelection(
  value: unknown,
): { providerId: string; modelId: string } | null {
  if (value === null) return null;
  if (!isRecord(value)) throw new Error("Bot companion vision model must be an object or null.");
  assertExactKeys(value, ["providerId", "modelId"], "Bot companion vision model");
  return {
    providerId: boundedOpaqueSelectionId(value.providerId, "Bot companion providerId"),
    modelId: boundedText(value.modelId, "Bot companion modelId", 512),
  };
}

export function parseAidenRemoteBotDetail(value: unknown): AidenRemoteBotDetail {
  if (!isRecord(value)) throw new Error("Bot detail must be an object.");
  const summary = parseBotSummaryFields(value);
  const paused = hasOwn(value, "paused")
    ? requiredBooleanValue(value.paused, "Bot detail paused")
    : undefined;
  assertBotPausedAgreesWithState(summary.sessionState, paused === true, "Bot detail");
  const access = parseAidenRemoteBotAccessView(value.access);
  if (access.botId !== summary.id) throw new Error("Bot detail access belongs to another Bot.");
  return {
    ...summary,
    ...(hasOwn(value, "botMessaging")
      ? {
          botMessaging: parseAidenRemoteBotMessaging(value.botMessaging) as {
            receive: boolean;
            send: boolean;
          },
        }
      : {}),
    ...(paused === undefined ? {} : { paused }),
    instructions: boundedText(value.instructions, "Bot instructions", 32_000),
    access,
    ...(hasOwn(value, "modelSelection")
      ? {
          modelSelection: (() => {
            const selection = value.modelSelection;
            if (!isRecord(selection)) throw new Error("Bot model selection must be an object.");
            assertExactKeys(selection, ["providerId", "modelId"], "Bot model selection");
            return {
              providerId: boundedText(selection.providerId, "Bot model providerId", 256),
              modelId: boundedText(selection.modelId, "Bot model modelId", 512),
            };
          })(),
        }
      : {}),
    ...(hasOwn(value, "visionModelSelection")
      ? {
          visionModelSelection: (() => {
            const selection = value.visionModelSelection;
            if (!isRecord(selection))
              throw new Error("Bot vision model selection must be an object.");
            assertExactKeys(selection, ["providerId", "modelId"], "Bot vision model selection");
            return {
              providerId: boundedText(selection.providerId, "Bot vision providerId", 256),
              modelId: boundedText(selection.modelId, "Bot vision modelId", 512),
            };
          })(),
        }
      : {}),
    ...(hasOwn(value, "chatActivity")
      ? { chatActivity: parseAidenRemoteBotChatActivity(value.chatActivity) }
      : {}),
  };
}

export function parseAidenRemoteBotAccessUpdateRequest(
  value: unknown,
): AidenRemoteBotAccessUpdateRequest {
  if (!isRecord(value)) throw new Error("Bot access update request must be an object.");
  if (value.accessMode === "full") {
    const hasProviderId = hasOwn(value, "providerId");
    const hasModelId = hasOwn(value, "modelId");
    assertExactKeys(
      value,
      [
        "accessMode",
        "catalogRevision",
        "confirmedForeground",
        "providerId",
        "modelId",
        "visionModel",
      ],
      "Full Bot access update",
    );
    if (value.confirmedForeground !== true || hasProviderId !== hasModelId) {
      throw new Error("Full Bot access update requires foreground confirmation.");
    }
    return {
      accessMode: "full",
      catalogRevision: boundedRevision(value.catalogRevision, "Full Bot access catalogRevision"),
      confirmedForeground: true,
      ...(hasProviderId
        ? {
            providerId: boundedOpaqueSelectionId(value.providerId, "Full Bot providerId"),
            modelId: boundedText(value.modelId, "Full Bot modelId", 512),
          }
        : {}),
      ...(hasOwn(value, "visionModel")
        ? { visionModel: parseRemoteNullableModelSelection(value.visionModel) }
        : {}),
    };
  }
  if (value.accessMode === "custom") {
    assertExactKeys(
      value,
      ["accessMode", "catalogRevision", "custom", "visionModel"],
      "Custom Bot access update",
    );
    return {
      accessMode: "custom",
      catalogRevision: boundedRevision(value.catalogRevision, "Custom Bot access catalogRevision"),
      custom: parseBotCustomSelection(value.custom, true),
      ...(hasOwn(value, "visionModel")
        ? { visionModel: parseRemoteNullableModelSelection(value.visionModel) }
        : {}),
    };
  }
  throw new Error("Bot access update mode is invalid.");
}

export function parseAidenRemoteBotAvatarUploadRequest(
  value: unknown,
): AidenRemoteBotAvatarUploadRequest {
  if (!isRecord(value)) throw new Error("Bot avatar upload request must be an object.");
  assertExactKeys(value, ["mimeType", "data"], "Bot avatar upload request");
  const mimeType = enumMember(
    value.mimeType,
    ["image/png", "image/jpeg"] as const,
    "Bot avatar upload MIME type",
  );
  const data = boundedText(
    value.data,
    "Bot avatar upload data",
    AIDEN_REMOTE_BOT_MAX_AVATAR_BASE64_CHARACTERS,
  );
  if (data.length < 4 || data.length % 4 !== 0 || !/^[A-Za-z0-9+/]+={0,2}$/u.test(data)) {
    throw new Error("Bot avatar upload data must be canonical base64.");
  }
  const decoded = Buffer.from(data, "base64");
  if (decoded.length > AIDEN_REMOTE_BOT_MAX_AVATAR_BYTES || decoded.toString("base64") !== data) {
    throw new Error("Bot avatar upload data exceeds the decoded limit or is noncanonical.");
  }
  return { mimeType, data };
}

const BOT_MEMORY_ID = /^[0-9a-f]{16}$/u;

function parseBotMemoryTarget(value: unknown, label: string): AidenRemoteBotMemoryTarget {
  return enumMember(value, ["memory", "user"] as const, label);
}

function parseBotMemoryEntryId(value: unknown, label: string): string {
  if (typeof value !== "string" || !BOT_MEMORY_ID.test(value))
    throw new Error(`${label} is invalid.`);
  return value;
}

function parseBotMemoryStore(value: unknown, label: string): AidenRemoteBotMemoryStore {
  if (!isRecord(value)) throw new Error(`${label} must be an object.`);
  assertExactKeys(value, ["entries", "usedChars", "limitChars", "overBudget"], label);
  if (
    !Array.isArray(value.entries) ||
    value.entries.length > AIDEN_REMOTE_BOT_MEMORY_STORE_MAX_ENTRIES
  ) {
    throw new Error(
      `${label} entries must contain at most ${AIDEN_REMOTE_BOT_MEMORY_STORE_MAX_ENTRIES} items.`,
    );
  }
  const entries = value.entries.map((entry) => {
    if (!isRecord(entry)) throw new Error(`${label} entry must be an object.`);
    assertExactKeys(entry, ["id", "text"], `${label} entry`);
    return {
      id: parseBotMemoryEntryId(entry.id, `${label} entry id`),
      text: boundedText(entry.text, `${label} entry text`, AIDEN_REMOTE_BOT_MEMORY_ENTRY_MAX_CHARS),
    };
  });
  if (new Set(entries.map((entry) => entry.id)).size !== entries.length) {
    throw new Error(`${label} entry ids must be unique.`);
  }
  return {
    entries,
    usedChars: boundedIntegerValue(value.usedChars, `${label} usedChars`, 0, 1_000_000),
    limitChars: boundedIntegerValue(value.limitChars, `${label} limitChars`, 1, 1_000_000),
    overBudget: requiredBooleanValue(value.overBudget, `${label} overBudget`),
  };
}

export function parseAidenRemoteBotMemory(value: unknown): AidenRemoteBotMemory {
  if (!isRecord(value)) throw new Error("Bot memory must be an object.");
  assertExactKeys(
    value,
    ["botId", "revision", "readable", "memory", "user", "updatedAt"],
    "Bot memory",
  );
  if (!hasOwn(value, "updatedAt")) throw new Error("Bot memory updatedAt is required.");
  const revision = boundedText(value.revision, "Bot memory revision", 64);
  if (!/^[0-9a-f]{16}$/u.test(revision)) throw new Error("Bot memory revision is invalid.");
  return {
    botId: boundedBotId(value.botId, "Bot memory botId"),
    revision,
    readable: requiredBooleanValue(value.readable, "Bot memory readable"),
    memory: parseBotMemoryStore(value.memory, "Bot memory notes"),
    user: parseBotMemoryStore(value.user, "Bot memory about the person"),
    updatedAt:
      value.updatedAt === null ? null : dateTimeValue(value.updatedAt, "Bot memory updatedAt"),
  };
}

export function parseAidenRemoteBotMemoryEditRequest(
  value: unknown,
): AidenRemoteBotMemoryEditRequest {
  if (!isRecord(value)) throw new Error("Bot memory edit request must be an object.");
  assertExactKeys(value, ["edit"], "Bot memory edit request");
  const edit = value.edit;
  if (!isRecord(edit)) throw new Error("Bot memory edit must be an object.");
  switch (edit.kind) {
    case "replace":
      assertExactKeys(edit, ["kind", "target", "entryId", "text"], "Bot memory replace");
      return {
        edit: {
          kind: "replace",
          target: parseBotMemoryTarget(edit.target, "Bot memory replace target"),
          entryId: parseBotMemoryEntryId(edit.entryId, "Bot memory replace entryId"),
          text: boundedText(
            edit.text,
            "Bot memory replace text",
            AIDEN_REMOTE_BOT_MEMORY_ENTRY_MAX_CHARS,
          ),
        },
      };
    case "remove":
      assertExactKeys(edit, ["kind", "target", "entryId"], "Bot memory remove");
      return {
        edit: {
          kind: "remove",
          target: parseBotMemoryTarget(edit.target, "Bot memory remove target"),
          entryId: parseBotMemoryEntryId(edit.entryId, "Bot memory remove entryId"),
        },
      };
    case "clear":
      assertExactKeys(edit, ["kind"], "Bot memory clear");
      return { edit: { kind: "clear" } };
    default:
      throw new Error("Bot memory edit kind is invalid.");
  }
}

export function parseAidenRemoteBotMemoryEditResponse(
  value: unknown,
): AidenRemoteBotMemoryEditResponse {
  if (!isRecord(value)) throw new Error("Bot memory edit response must be an object.");
  assertExactKeys(value, ["ok", "view"], "Bot memory edit response");
  if (value.ok !== true) throw new Error("Bot memory edit response must be ok.");
  return { ok: true, view: parseAidenRemoteBotMemory(value.view) };
}

/** A queued message's `submissionId`, as the session's `queued` list names it. */
export function parseAidenRemoteBotSubmissionId(value: unknown): string {
  const id = boundedText(value, "Bot submissionId", 64);
  if (!AIDEN_REMOTE_BOT_SUBMISSION_ID.test(id)) throw new Error("Bot submissionId is invalid.");
  return id;
}

export function parseAidenRemoteBotAllowedEntryId(value: unknown): string {
  const id = boundedText(value, "Bot allowed entry id", 80);
  if (!/^[A-Za-z0-9_-]{1,80}$/u.test(id)) throw new Error("Bot allowed entry id is invalid.");
  return id;
}

export function parseAidenRemoteBotAllowedCursor(value: unknown): string {
  if (typeof value !== "string" || !/^cur_[A-Za-z0-9_-]{43}$/u.test(value))
    throw new Error("Bot allowed cursor is invalid.");
  return value;
}

export function parseAidenRemoteBotAllowedList(value: unknown): AidenRemoteBotAllowedList {
  if (!isRecord(value)) throw new Error("Bot allowed list must be an object.");
  assertExactKeys(value, ["botId", "entries", "nextCursor"], "Bot allowed list");
  if (!Array.isArray(value.entries) || value.entries.length > AIDEN_REMOTE_BOT_ALLOWED_PAGE_SIZE)
    throw new Error("Bot allowed page is too large.");
  const entries = value.entries.map((entry): AidenRemoteBotAllowedEntry => {
    if (!isRecord(entry)) throw new Error("Bot allowed entry must be an object.");
    assertExactKeys(
      entry,
      ["id", "kind", "what", "addedAt", "uses", "lastUsedAt"],
      "Bot allowed entry",
    );
    const base = {
      id: parseAidenRemoteBotAllowedEntryId(entry.id),
      what: planDisplayText(entry.what, 200),
      addedAt: dateTimeValue(entry.addedAt, "Bot allowed date"),
    };
    if (entry.kind === "folder") {
      if (hasOwn(entry, "uses") || hasOwn(entry, "lastUsedAt"))
        throw new Error("A folder has no use count.");
      return { ...base, kind: "folder" };
    }
    if (entry.kind !== "rule" || !Number.isSafeInteger(entry.uses) || (entry.uses as number) < 0)
      throw new Error("Bot allowed usage is invalid.");
    if (hasOwn(entry, "lastUsedAt") && entry.uses === 0)
      throw new Error("An unused rule has no last used date.");
    return {
      ...base,
      kind: "rule",
      uses: entry.uses as number,
      ...(hasOwn(entry, "lastUsedAt")
        ? { lastUsedAt: dateTimeValue(entry.lastUsedAt, "Bot last used date") }
        : {}),
    };
  });
  if (new Set(entries.map((e) => e.id)).size !== entries.length)
    throw new Error("Bot allowed entries must be unique.");
  return {
    botId: boundedBotId(value.botId, "Bot allowed botId"),
    entries,
    ...(hasOwn(value, "nextCursor")
      ? { nextCursor: parseAidenRemoteBotAllowedCursor(value.nextCursor) }
      : {}),
  };
}

// --- Contract revision 42: Bot issues on phones (`bot:issues`).

/**
 * One card action a phone may send, read through the shared Bot issue parser.
 * `open_settings` is the desktop's own surface and never crosses the wire.
 */
export function parseAidenRemoteBotIssueAction(value: unknown): AidenRemoteBotIssueAction {
  const action = botIssueActionOf(value, true);
  if (action === null || action.kind === "open_settings")
    throw new Error("Bot issue action is invalid.");
  return action;
}

export function parseAidenRemoteBotIssue(value: unknown): AidenRemoteBotIssue {
  if (!isRecord(value)) throw new Error("Bot issue must be an object.");
  assertExactKeys(
    value,
    ["id", "kind", "title", "body", "routineId", "actions", "createdAt", "resolved"],
    "Bot issue",
  );
  const id = boundedText(value.id, "Bot issue id", 160);
  if (!BOT_ISSUE_ID_PATTERN.test(id)) throw new Error("Bot issue id is invalid.");
  const kind = botIssueKindOf(value.kind, true);
  if (kind === null) throw new Error("Bot issue kind is invalid.");
  if (!Array.isArray(value.actions) || value.actions.length > 2) {
    throw new Error("Bot issue actions must list at most 2 entries.");
  }
  const actions = value.actions.map(parseAidenRemoteBotIssueAction);
  if (kind !== "access_needed" && actions.some((action) => action.kind === "dismiss_access"))
    throw new Error("Only access issues can offer Not now.");
  const resolved = requiredBooleanValue(value.resolved, "Bot issue resolved");
  // A settled card offers nothing a phone may take: every action acted.
  if (resolved && actions.length > 0) throw new Error("Bot issue resolved must not offer actions.");
  let routineId: string | undefined;
  if (hasOwn(value, "routineId")) {
    routineId = boundedText(value.routineId, "Bot issue routineId", 160);
    if (!BOT_ISSUE_ID_PATTERN.test(routineId)) throw new Error("Bot issue routineId is invalid.");
  }
  return {
    id,
    kind,
    title: boundedText(value.title, "Bot issue title", BOT_ISSUE_LIMITS.titleChars),
    body: boundedText(value.body, "Bot issue body", BOT_ISSUE_LIMITS.bodyChars, true),
    ...(routineId === undefined ? {} : { routineId }),
    actions,
    createdAt: dateTimeValue(value.createdAt, "Bot issue createdAt"),
    resolved,
  };
}

/** At most `AIDEN_REMOTE_BOT_ISSUE_MAX` cards, each with its own id. */
export function parseAidenRemoteBotIssueList(value: unknown): AidenRemoteBotIssue[] {
  if (!Array.isArray(value)) throw new Error("Bot issues must be an array.");
  if (value.length > AIDEN_REMOTE_BOT_ISSUE_MAX) {
    throw new Error(`Bot issues must contain at most ${AIDEN_REMOTE_BOT_ISSUE_MAX} items.`);
  }
  const issues = value.map(parseAidenRemoteBotIssue);
  if (new Set(issues.map((issue) => issue.id)).size !== issues.length) {
    throw new Error("Bot issue ids must be unique.");
  }
  return issues;
}

export function parseAidenRemoteBotIssueActRequest(value: unknown): AidenRemoteBotIssueActRequest {
  if (!isRecord(value)) throw new Error("Bot issue act request must be an object.");
  assertExactKeys(value, ["action"], "Bot issue act request");
  return { action: parseAidenRemoteBotIssueAction(value.action) };
}

export function parseAidenRemoteBotIssueActReceipt(value: unknown): AidenRemoteBotIssueActReceipt {
  if (!isRecord(value)) throw new Error("Bot issue act receipt must be an object.");
  assertExactKeys(value, ["result"], "Bot issue act receipt");
  return {
    result: enumMember(value.result, ["done", "not_open"] as const, "Bot issue act result"),
  };
}

export function parseAidenRemoteBotConnectionRequest(
  value: unknown,
): AidenRemoteBotConnectionRequest {
  if (!isRecord(value)) throw new Error("Bot connection request must be an object.");
  assertExactKeys(value, ["pluginId"], "Bot connection request");
  return { pluginId: boundedPluginId(value.pluginId, "Bot connection pluginId") };
}

export function parseAidenRemoteBotConnectionRequestReceipt(
  value: unknown,
): AidenRemoteBotConnectionRequestReceipt {
  if (!isRecord(value)) throw new Error("Bot connection receipt must be an object.");
  assertExactKeys(value, ["pluginId", "name", "status"], "Bot connection receipt");
  if (value.status !== "sent") throw new Error("Bot connection receipt status must be sent.");
  return {
    pluginId: boundedPluginId(value.pluginId, "Bot connection receipt pluginId"),
    name: boundedText(value.name, "Bot connection receipt name", 120),
    status: "sent",
  };
}

function parseBotConnectionChip(value: unknown): AidenRemoteBotConnectionChip {
  if (!isRecord(value)) throw new Error("Bot connection chip must be an object.");
  assertExactKeys(value, ["pluginId", "name", "iconId"], "Bot connection chip");
  return {
    pluginId: boundedPluginId(value.pluginId, "Bot connection chip pluginId"),
    name: boundedText(value.name, "Bot connection chip name", 120),
    iconId: boundedPluginId(value.iconId, "Bot connection chip iconId"),
  };
}

export function parseAidenRemoteBotPresetList(value: unknown): AidenRemoteBotPresetList {
  if (!isRecord(value)) throw new Error("Bot preset list must be an object.");
  assertExactKeys(value, ["presets"], "Bot preset list");
  if (!Array.isArray(value.presets) || value.presets.length > AIDEN_REMOTE_BOT_PRESETS_MAX) {
    throw new Error(
      `Bot preset list must contain at most ${AIDEN_REMOTE_BOT_PRESETS_MAX} presets.`,
    );
  }
  const presets = value.presets.map((preset): AidenRemoteBotPreset => {
    if (!isRecord(preset)) throw new Error("Bot preset must be an object.");
    assertExactKeys(
      preset,
      ["id", "name", "subtitle", "avatar", "suggestedConnections", "suggestedRoutine"],
      "Bot preset",
    );
    const avatar = parseBotSemanticAvatar(preset.avatar, true);
    if (!Array.isArray(preset.suggestedConnections) || preset.suggestedConnections.length > 8) {
      throw new Error("Bot preset suggestedConnections must contain at most 8 items.");
    }
    let suggestedRoutine: AidenRemoteBotPreset["suggestedRoutine"];
    if (hasOwn(preset, "suggestedRoutine")) {
      const routine = preset.suggestedRoutine;
      if (!isRecord(routine)) throw new Error("Bot preset routine must be an object.");
      assertExactKeys(routine, ["name", "label"], "Bot preset routine");
      suggestedRoutine = {
        name: boundedText(routine.name, "Bot preset routine name", 120),
        label: boundedText(routine.label, "Bot preset routine label", 200),
      };
    }
    return {
      id: boundedPluginId(preset.id, "Bot preset id"),
      name: boundedText(preset.name, "Bot preset name", 80),
      subtitle: boundedText(preset.subtitle, "Bot preset subtitle", 280),
      avatar,
      suggestedConnections: preset.suggestedConnections.map(parseBotConnectionChip),
      ...(suggestedRoutine ? { suggestedRoutine } : {}),
    };
  });
  if (new Set(presets.map((preset) => preset.id)).size !== presets.length) {
    throw new Error("Bot preset ids must be unique.");
  }
  return { presets };
}

export function parseAidenRemoteBotPresetCreateRequest(
  value: unknown,
): AidenRemoteBotPresetCreateRequest {
  if (!isRecord(value)) throw new Error("Bot preset create request must be an object.");
  assertExactKeys(value, ["presetId"], "Bot preset create request");
  return { presetId: boundedPluginId(value.presetId, "Bot preset id") };
}

export function parseAidenRemoteBotPresetCreateResult(
  value: unknown,
): AidenRemoteBotPresetCreateResult {
  if (!isRecord(value)) throw new Error("Bot preset create result must be an object.");
  assertExactKeys(value, ["created", "bot"], "Bot preset create result");
  return {
    created: requiredBooleanValue(value.created, "Bot preset create result created"),
    bot: parseAidenRemoteBotSummary(value.bot),
  };
}

const MAX_SPEND_USD = 1_000_000_000;

function spendAmount(value: unknown, label: string): number {
  if (typeof value !== "number" || !Number.isFinite(value) || value < 0 || value > MAX_SPEND_USD) {
    throw new Error(`${label} must be a non-negative amount.`);
  }
  return value;
}

export function parseAidenRemoteBotSpendingList(value: unknown): AidenRemoteBotSpendingList {
  if (!isRecord(value)) throw new Error("Bot spending list must be an object.");
  assertExactKeys(value, ["periodStart", "bots"], "Bot spending list");
  if (!Array.isArray(value.bots) || value.bots.length > AIDEN_REMOTE_BOT_SPENDING_MAX_ROWS) {
    throw new Error(`Bot spending list holds at most ${AIDEN_REMOTE_BOT_SPENDING_MAX_ROWS} Bots.`);
  }
  const seen = new Set<string>();
  const bots = value.bots.map((row): AidenRemoteBotSpendRow => {
    if (!isRecord(row)) throw new Error("Bot spending row must be an object.");
    assertExactKeys(
      row,
      ["botId", "spentUsd", "periodStart", "periodEnd", "limitUsd"],
      "Bot spending row",
    );
    const botId = boundedBotId(row.botId, "Bot spending botId");
    if (seen.has(botId)) throw new Error("Bot spending list names a Bot twice.");
    seen.add(botId);
    const spentUsd = spendAmount(row.spentUsd, "Bot spending spentUsd");
    if (spentUsd === 0) throw new Error("Bot spending list leaves out Bots with no spend.");
    const periodStart = dateTimeValue(row.periodStart, "Bot spending periodStart");
    const periodEnd = dateTimeValue(row.periodEnd, "Bot spending periodEnd");
    if (Date.parse(periodEnd) <= Date.parse(periodStart))
      throw new Error("Bot spending period must end after it starts.");
    if (!hasOwn(row, "limitUsd")) throw new Error("Bot spending limitUsd is required.");
    const limitUsd =
      row.limitUsd === null ? null : spendAmount(row.limitUsd, "Bot spending limitUsd");
    return { botId, spentUsd, periodStart, periodEnd, limitUsd };
  });
  return {
    ...(hasOwn(value, "periodStart")
      ? { periodStart: dateTimeValue(value.periodStart, "Bot spending list periodStart") }
      : {}),
    bots,
  };
}
