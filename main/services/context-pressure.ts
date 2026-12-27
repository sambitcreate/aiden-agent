import { withoutWorkspaceDisabledMcpServers } from "./workspace-capabilities.js";
import { configuredCompactionReserveTokens } from "../../renderer/shared/compaction.js";
// Composer context meter: exposes the runtime's own next-request projection
// (projectChatContextUsage over the Pi journal + the generation's static
// context) as a renderer-safe snapshot. Nothing here invents a second token
// estimator; the same projectNextContextUsage that gates compaction produces
// the numbers, so the meter trips exactly when the runtime would compact.

import type { AgentMessage } from "@earendil-works/pi-agent-core";
import type { ChatContextPressureV1 } from "../../renderer/shared/context-pressure.js";
import { persistedChatWorkspaceId } from "../../renderer/shared/chat-workspace.js";
import { chatStore } from "./chat-store.js";
import { configStore } from "./config-store.js";
import { gitInfo } from "./git.js";
import {
  modelRetainsSystemUpdates,
  projectChatContextPressure,
  promptCacheWindow,
  type PromptCacheRefresh,
  type PromptCacheRetentionRecord,
  type GenerationContextOptions,
} from "./generation-context.js";
import { resolveCompactionModelMetadata } from "./model-runtime.js";
import { piCompactionSessionStore } from "./pi-compaction-session-store.js";
import { skillRegistry } from "./skill-registry-main.js";
import { buildSystemPromptWithSections } from "./chat-system-prompt.js";
import { aidenConfigDir } from "./aiden-config-dir.js";
import {
  agentsInstructionFingerprint,
  withAgentsInstructionsEstimate,
  type AgentsInstructionRoots,
} from "./agents-instructions.js";
import {
  createGenerationContextProfile,
  nextRequestContextOptions,
  rememberedContextOptions,
  type GenerationContextProfile,
  type GenerationContextScope,
} from "./context-profile.js";
import { buildAgentTools } from "./tools.js";
import { ambientRuntimeToolEstimate } from "./context-pressure-tools.js";
import { mcpManager } from "./mcp.js";
import { mcpServerOffersTools } from "../../renderer/shared/mcp-exposure.js";
import { draftAttachmentsForProjection, draftUserPiMessage } from "./generation-messages.js";
import { NATIVE_PDF_APIS, runtimeSupportsPdf } from "./generation-runtime.js";
import { modelsCatalog } from "./models-catalog.js";
import { warmPdfTextCacheFromBase64 } from "./pdf-extract.js";
import { RecentChatCache } from "./recent-chat-cache.js";
import { chatPromptCacheTelemetry, forgetChatPromptCacheState } from "./chat-prompt-cache-state.js";

export { chatPromptCacheTelemetry };

/**
 * Profiles are kept for the chats used most recently. An evicted chat's next
 * estimate rebuilds the ambient profile, and its next generation re-registers
 * the exact one, so the cap bounds memory without losing correctness.
 */
const RECENT_CHAT_PROFILE_LIMIT = 16;

const generationProfiles = new RecentChatCache<GenerationContextProfile>(RECENT_CHAT_PROFILE_LIMIT);

/**
 * Callers register right after the runtime applied AGENTS.md to `options`
 * (generation start, and each pre-request projection).
 */
export function rememberChatContextProfile(
  chatId: string,
  options: GenerationContextOptions,
  scope?: GenerationContextScope,
): void {
  generationProfiles.set(chatId, createGenerationContextProfile(options, scope));
}

/**
 * Not LRU-bounded: evicting a refresh would show a still-warm prompt cache as
 * expired. Each entry is three short fields for a chat cache warming touched,
 * and it is released when the chat is deleted.
 */
const promptCacheRefreshes = new Map<string, PromptCacheRefresh>();

/** Cache warming refreshed this chat's cache; ambient reads keep the later expiry. */
export function rememberPromptCacheRefresh(chatId: string, refresh: PromptCacheRefresh): void {
  promptCacheRefreshes.set(chatId, refresh);
}

/**
 * The retention of the chat's latest reply, so ambient reads count down the
 * lifetime that reply's cache was written with. Released with the refreshes.
 */
const promptCacheRetentions = new Map<string, PromptCacheRetentionRecord>();

export function rememberPromptCacheRetention(
  chatId: string,
  record: PromptCacheRetentionRecord,
): void {
  promptCacheRetentions.set(chatId, record);
}

/** The chat's last miss in the renderer's shape. */
export function lastPromptCacheMiss(chatId: string): ChatContextPressureV1["lastCacheMiss"] {
  const miss = chatPromptCacheTelemetry.lastMiss(chatId);
  return miss ? { source: miss.source, at: miss.at } : undefined;
}

export function forgetChatContextProfile(chatId: string): void {
  generationProfiles.delete(chatId);
  promptCacheRefreshes.delete(chatId);
  promptCacheRetentions.delete(chatId);
  forgetChatPromptCacheState(chatId);
  ambientProfiles.delete(chatId);
  journalSnapshots.delete(chatId);
}

interface AmbientProfile {
  key: string;
  options: GenerationContextOptions;
}
const ambientProfiles = new RecentChatCache<AmbientProfile>(RECENT_CHAT_PROFILE_LIMIT);

interface JournalSnapshot {
  at: number;
  messages: AgentMessage[];
}
const journalSnapshots = new Map<string, JournalSnapshot>();
/** Freshness window for draft-typing recomputes; explicit triggers bypass via draftText=undefined callers passing force. */
const JOURNAL_SNAPSHOT_TTL_MS = 1_500;

interface DraftContextPressureSelection {
  providerId?: string;
  modelId?: string;
  attachments?: {
    id: string;
    name: string;
    kind: "image" | "text" | "document";
    mimeType: string;
    textLength?: number;
  }[];
}

/**
 * Static context for a chat that has not generated in this process lifetime.
 * Mirrors the ordinary desktop-chat assembly but never opens MCP connections
 * and skips generation-scoped tools (browser host, Computer Use, subagent
 * delegation factory). The result is an estimate — flagged "estimated" by the
 * projection — until the next real generation registers exact options.
 */
/**
 * The chat's currently authorized workspace scope and the AGENTS.md roots a
 * desktop generation started now would read (llm-client appends global and
 * workspace guidance before every provider request).
 */
async function currentInstructionScope(chatWorkspaceId: string | undefined) {
  const workspaceId = persistedChatWorkspaceId(chatWorkspaceId);
  const workspace = workspaceId ? await configStore.getWorkspace(workspaceId) : undefined;
  const folderPath = workspace?.folderPath;
  const permission = workspace?.permission ?? "ask";
  const instructionRoots: AgentsInstructionRoots = {
    globalRoot: aidenConfigDir(),
    workspaceRoot: permission !== "none" ? folderPath : undefined,
  };
  return { workspaceId, workspace, folderPath, permission, instructionRoots };
}

async function ambientContextOptions(
  chatId: string,
  contextWindow: number,
  supportsImages: boolean,
  existing?: {
    chat: NonNullable<Awaited<ReturnType<typeof chatStore.getWithImageReferences>>>;
    scope: Awaited<ReturnType<typeof currentInstructionScope>>;
  },
): Promise<GenerationContextOptions | undefined> {
  // Only the chat's settings are needed here, so leave stored image files unread.
  const chat = existing?.chat ?? (await chatStore.getWithImageReferences(chatId));
  if (!chat) return undefined;
  const { workspaceId, workspace, folderPath, permission, instructionRoots } =
    existing?.scope ?? (await currentInstructionScope(chat.workspaceId));
  const instructionFingerprint = await agentsInstructionFingerprint(instructionRoots);
  const key = `${contextWindow}:${supportsImages}:${workspaceId ?? ""}:${folderPath ?? ""}:${permission}:${instructionFingerprint}:${JSON.stringify(workspace?.disabledSkills ?? [])}`;
  // Codemode turns declare codemode/tool_search instead of MCP tools (except
  // "Always visible" servers); other turns declare the MCP tools this process
  // already built (never connecting).
  const codemode = Boolean(workspaceId && folderPath) && permission !== "none";
  const withRuntimeTools = async (
    options: GenerationContextOptions,
  ): Promise<GenerationContextOptions> => {
    const mcpTools = await configStore
      .listMcpServers()
      .then((servers) =>
        mcpManager.peekBuiltTools(
          withoutWorkspaceDisabledMcpServers(servers, workspace?.disabledMcpServerIds, workspaceId)
            .filter((server) => server.enabled && mcpServerOffersTools(server))
            .map((server) => server.id),
        ),
      )
      .catch(() => []);
    const extra = ambientRuntimeToolEstimate({ codemode, mcpTools });
    if (!extra.length) return options;
    const names = new Set(options.tools.map((tool) => tool.name));
    return {
      ...options,
      tools: [...options.tools, ...extra.filter((tool) => !names.has(tool.name))],
    };
  };
  const cached = ambientProfiles.get(chatId);
  if (cached?.key === key) return withRuntimeTools(cached.options);
  const settings = await configStore.getSettings();
  const skillsEnabled = settings.skillsEnabled !== false;
  const skillSnapshot =
    skillsEnabled && workspace ? await skillRegistry.snapshot(workspace.id) : undefined;
  const git =
    folderPath &&
    (await gitInfo(folderPath).then(
      (info) => info,
      () => ({ isRepo: false as const }),
    ));
  const branch = git && git.isRepo ? git.branch : undefined;
  const tools = await buildAgentTools({
    workspaceId,
    workspaceRoot: folderPath,
    skillSnapshot,
    permission,
    allowScheduling: true,
    // Passive reads must never connect to MCP servers just to measure context.
    allowMcpTools: false,
    // The delegation tool is bound to a live supervisor factory per generation.
    allowSubagents: false,
    includeCodingTools: true,
  });
  const { systemPrompt: hostPrompt, sections } = await buildSystemPromptWithSections(
    folderPath,
    branch,
    permission,
    /* subagentsAvailable mirrors eligibility, not the ambient tool list. */
    Boolean(workspaceId && folderPath) && permission !== "none",
    skillsEnabled,
    skillSnapshot,
    new Set(tools.map((tool) => tool.name)),
    workspace?.noWorkspace === true,
  );
  const systemPrompt = await withAgentsInstructionsEstimate(hostPrompt, instructionRoots);
  const options: GenerationContextOptions = {
    contextWindow,
    systemPrompt,
    tools,
    supportsImages,
    providerId: chat.providerId,
    modelId: chat.model,
    // Only what this estimate builds: no MCP tools, MCP guidance or memory.
    promptSections: sections,
  };
  ambientProfiles.set(chatId, { key, options });
  return withRuntimeTools(options);
}

async function journalMessages(
  chatId: string,
  createdAt: number,
): Promise<AgentMessage[] | undefined> {
  const cached = journalSnapshots.get(chatId);
  if (cached && Date.now() - cached.at < JOURNAL_SNAPSHOT_TTL_MS) {
    return cached.messages;
  }
  if (cached) journalSnapshots.delete(chatId);
  const opened = await piCompactionSessionStore.openChatIfEligible(chatId, { createdAt });
  if (!opened.session) return undefined;
  const context = await opened.session.buildContext();
  const snapshot: JournalSnapshot = { at: Date.now(), messages: context.messages };
  journalSnapshots.set(chatId, snapshot);
  // A snapshot is only useful while the composer is typing; release the whole
  // message list once it expires instead of holding it until chat delete.
  setTimeout(() => {
    if (journalSnapshots.get(chatId) === snapshot) journalSnapshots.delete(chatId);
  }, JOURNAL_SNAPSHOT_TTL_MS).unref();
  return context.messages;
}

/** A generation just wrote to the journal; drop the cached message snapshot. */
export function invalidateChatContextJournal(chatId: string): void {
  journalSnapshots.delete(chatId);
}

/**
 * Project next-request context pressure for a chat. Returns null when the
 * chat has no selected model or its journal cannot be opened — the composer
 * then shows the quiet "unknown" state instead of a fabricated number.
 */
export async function chatContextPressure(
  chatId: string,
  draft?: { draftText?: string } & DraftContextPressureSelection,
): Promise<ChatContextPressureV1 | null> {
  // Runs on every draft refresh: read the chat's settings without its image files.
  const chat = await chatStore.getWithImageReferences(chatId);
  if (!chat) return null;
  // The composer selection leads the persisted chat pair — a model the user
  // just picked in the picker must price the next request before it commits.
  // An empty selection id (picker not settled) falls back like an absent one.
  const providerId = draft?.providerId || chat.providerId;
  const modelId = draft?.modelId || chat.model;
  if (!providerId || !modelId) return null;
  let model;
  try {
    model = await resolveCompactionModelMetadata(providerId, modelId, chatId);
  } catch {
    return null;
  }
  const messages = await journalMessages(chatId, chat.createdAt);
  if (!messages) return null;
  const supportsImages = model.input.includes("image");
  const providerConfig = await configStore.getProvider(providerId).catch(() => undefined);
  const catalogPdfInput =
    NATIVE_PDF_APIS.has(model.api) &&
    supportsImages &&
    !(model.input as readonly string[]).includes("pdf")
      ? await modelsCatalog
          .runtimeLimits(providerConfig ?? { id: providerId, kind: "openai", baseUrl: "" }, modelId)
          .then((limits) => limits.input)
          .catch(() => undefined)
      : undefined;
  const supportsPdf = runtimeSupportsPdf(model, catalogPdfInput);
  if (!supportsPdf) {
    const pdfPayloads: string[] = [];
    for (const msg of messages) {
      if ((msg.role === "user" || msg.role === "toolResult") && Array.isArray(msg.content)) {
        for (const part of msg.content) {
          if (part.type === "image" && part.mimeType === "application/pdf" && part.data) {
            pdfPayloads.push(part.data);
          }
        }
      }
    }
    if (pdfPayloads.length > 0) {
      await warmPdfTextCacheFromBase64(pdfPayloads);
    }
  }
  const currentScope = await currentInstructionScope(chat.workspaceId);
  const overrides = providerConfig?.modelMetadata?.[modelId]?.overrides;
  const base =
    (await rememberedContextOptions(generationProfiles.get(chatId), {
      providerId,
      modelId,
      contextWindow: model.contextWindow,
      supportsImages,
      instructionRoots: currentScope.instructionRoots,
      permission: currentScope.permission,
      toolsDisabled: overrides?.toolCall === false,
    })) ??
    (await ambientContextOptions(chatId, model.contextWindow, supportsImages, {
      chat,
      scope: currentScope,
    }));
  if (!base) return null;
  // Keep the generation-accurate static context (tools + system prompt) while
  // overriding the fields a live model/provider change rewrites, including a
  // custom model's tool policy (tool calls disabled sends no tools).
  const options = nextRequestContextOptions(base, {
    providerId,
    modelId,
    contextWindow: model.contextWindow,
    supportsImages,
    retainsSystemUpdates: modelRetainsSystemUpdates(model),
    overrides,
  });
  options.supportsPdf = supportsPdf;
  const settings = await configStore.getCompactionSettings();
  options.compactionReserveTokens = configuredCompactionReserveTokens(
    settings.compactionModelOverrides,
    model,
    settings.compactionEngine,
  );
  const hasDraft =
    (draft?.draftText !== undefined && draft.draftText.trim() !== "") ||
    (draft?.attachments?.length ?? 0) > 0;
  const projectedDraft = hasDraft
    ? draftAttachmentsForProjection(draft?.attachments, supportsPdf)
    : undefined;
  const projected = hasDraft
    ? [
        ...messages,
        draftUserPiMessage(
          draft?.draftText ?? "",
          projectedDraft?.attachments,
          supportsImages,
          undefined,
          supportsPdf,
        ),
      ]
    : messages;
  const pressure = projectChatContextPressure(
    projected,
    options,
    undefined,
    projectedDraft?.extraTextChars ?? 0,
  );
  const promptCache = promptCacheWindow(
    model,
    messages,
    promptCacheRefreshes.get(chatId),
    promptCacheRetentions.get(chatId),
  );
  const lastCacheMiss = lastPromptCacheMiss(chatId);
  return {
    ...pressure,
    ...(promptCache ? { promptCache } : {}),
    ...(lastCacheMiss ? { lastCacheMiss } : {}),
  };
}

import * as loadedSubsystems from "../loaded-subsystems.js";
loadedSubsystems.registerLoadedSubsystem?.("contextPressure", {
  forgetChatContextProfile,
});
