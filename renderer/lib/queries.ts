// React Query hooks for providers, chats, and settings.

import { useCallback, useEffect, useInsertionEffect, useMemo, useRef, useState } from "react";
import {
  keepPreviousData,
  queryOptions,
  replaceEqualDeep,
  useQueries,
  useQuery,
  useQueryClient,
  type QueryClient,
} from "@tanstack/react-query";
import {
  chatsApi,
  gitApi,
  modelsApi,
  providersApi,
  pullRequestsApi,
  settingsApi,
  shortcutApi,
  workspacesApi,
} from "./ipc";
import { pollWhileWindowActive, queryKeys } from "./query-keys";
import { isWindowActive } from "./window-activity";
import { skillsApi } from "./ipc-settings";
import { keepPullRequestWhilePaused, pausedPollInterval } from "./github-pause";
import type {
  CodexProviderSnapshot,
  CodexProviderStatusChanged,
  ModelInfo,
  Provider,
  Chat,
  GitHubPullRequestStatus,
  Workspace,
} from "./types";

export { pollWhileWindowActive, queryKeys };

/** Keep a pre-append read from replacing the durable new user turn. */
export async function installAppendedChatSnapshot(
  queryClient: QueryClient,
  chatId: string,
  updated: Chat,
): Promise<void> {
  const chatKey = queryKeys.chat(chatId);
  await queryClient.cancelQueries({ queryKey: chatKey, exact: true });
  queryClient.setQueryData(chatKey, updated);
}

/**
 * Patch a newly created workspace into the cached workspace list when the list
 * is already hydrated and idle; otherwise invalidate `queryKeys.workspaces` so
 * an unhydrated cache is never overwritten with a single-element list and an
 * in-flight `workspaces:list` cannot clobber the new workspace.
 */
export function upsertCreatedWorkspaceInCache(queryClient: QueryClient, created: Workspace): void {
  const current = queryClient.getQueryData<Workspace[]>(queryKeys.workspaces);
  const fetching = queryClient.isFetching({ queryKey: queryKeys.workspaces, exact: true }) > 0;
  if (current && !fetching) {
    const existing = current.find((entry) => entry.id === created.id);
    if (existing && existing.updatedAt === created.updatedAt) return;
    queryClient.setQueryData<Workspace[]>(queryKeys.workspaces, [
      created,
      ...current.filter((entry) => entry.id !== created.id),
    ]);
    return;
  }
  void queryClient.invalidateQueries({ queryKey: queryKeys.workspaces });
}

export function useProviders() {
  return useQuery({
    queryKey: queryKeys.providers,
    queryFn: providersApi.list,
  });
}

export function useModelCatalogStatus() {
  return useQuery({
    queryKey: queryKeys.modelCatalogStatus,
    queryFn: providersApi.catalogStatus,
  });
}

export function useCodexProviderStatus() {
  return useQuery({
    queryKey: queryKeys.codexProviderStatus,
    queryFn: () => providersApi.authStatus("openai-codex"),
    retry: false,
    refetchOnWindowFocus: true,
  });
}

async function cancelCodexProviderReads(queryClient: QueryClient): Promise<void> {
  await Promise.all([
    queryClient.cancelQueries({ queryKey: queryKeys.codexProviderStatus }),
    queryClient.cancelQueries({ queryKey: queryKeys.providers }),
  ]);
}

/** Cancel stale pre-auth reads before asking active observers for authoritative state. */
export async function refreshCodexProviderState(queryClient: QueryClient): Promise<void> {
  await cancelCodexProviderReads(queryClient);
  await Promise.all([
    queryClient.invalidateQueries({ queryKey: queryKeys.codexProviderStatus }),
    queryClient.invalidateQueries({ queryKey: queryKeys.providers }),
  ]);
}

/** Reconcile both caches when any main-process request discovers new Codex auth health. */
export function subscribeCodexProviderState(
  queryClient: QueryClient,
  subscribe: (
    handler: (event: CodexProviderStatusChanged) => void,
  ) => () => void = providersApi.onAuthStatusChanged,
  refresh: (queryClient: QueryClient) => Promise<void> = refreshCodexProviderState,
): () => void {
  return subscribe((event) => {
    if (event.providerId !== "openai-codex") return;
    void refresh(queryClient);
  });
}

export async function logoutCodexProvider(
  queryClient: QueryClient,
  logout: (providerId: "openai-codex") => Promise<CodexProviderSnapshot> = (providerId) =>
    providersApi.logout(providerId) as Promise<CodexProviderSnapshot>,
): Promise<CodexProviderSnapshot> {
  await cancelCodexProviderReads(queryClient);
  const next = await logout("openai-codex");
  await cancelCodexProviderReads(queryClient);
  queryClient.setQueryData(queryKeys.codexProviderStatus, next);
  queryClient.setQueryData<Provider[]>(queryKeys.providers, (current) =>
    current?.map((provider) =>
      provider.id === "openai-codex" ? { ...provider, hasKey: false, canLogout: false } : provider,
    ),
  );
  await queryClient.invalidateQueries({ queryKey: queryKeys.providers });
  return next;
}

export async function logoutBuiltinProvider(
  queryClient: QueryClient,
  providerId: string,
  logout: (providerId: string) => Promise<unknown> = providersApi.logout,
): Promise<{ remainingAuthenticated: boolean | null }> {
  if (providerId === "openai-codex") {
    const next = await logoutCodexProvider(
      queryClient,
      (codexId) => logout(codexId) as Promise<CodexProviderSnapshot>,
    );
    return { remainingAuthenticated: next.configured };
  }
  await queryClient.cancelQueries({ queryKey: queryKeys.providers });
  const result = await logout(providerId);
  if (
    !result ||
    typeof result !== "object" ||
    (result as { id?: unknown }).id !== providerId ||
    !(
      typeof (result as { hasKey?: unknown }).hasKey === "boolean" ||
      (result as { hasKey?: unknown }).hasKey === null
    ) ||
    (result as { canLogout?: unknown }).canLogout !== false
  ) {
    throw new Error("Provider sign-out returned an invalid status.");
  }
  const remainingAuthenticated = (result as { hasKey: boolean | null }).hasKey;
  await queryClient.cancelQueries({ queryKey: queryKeys.providers });
  queryClient.setQueryData<Provider[]>(queryKeys.providers, (current) =>
    current?.map((provider) =>
      provider.id === providerId
        ? {
            ...provider,
            hasKey: remainingAuthenticated ?? provider.hasKey,
            canLogout: false,
          }
        : provider,
    ),
  );
  await queryClient.invalidateQueries({ queryKey: queryKeys.providers });
  return { remainingAuthenticated };
}

export function useChats(workspaceId?: string, enabled = true) {
  return useQuery({
    queryKey: queryKeys.chatsIn(workspaceId),
    queryFn: () => chatsApi.list(workspaceId),
    // An unscoped list returns every chat in every workspace, including the
    // reserved assistant workspace whose threads belong to the Aiden dock. The
    // sidebar renders whatever this resolves to, and `workspaceId` is briefly
    // undefined while workspaces load, so wait for a concrete id instead.
    enabled: enabled && Boolean(workspaceId),
  });
}

/** Every regular chat that belongs to the registered workspace navigation surface. */
export function useAllRegularChats(enabled = true) {
  return useQuery({
    queryKey: queryKeys.chatsIn(undefined),
    queryFn: () => chatsApi.list(),
    enabled,
  });
}

export function useWorkspaces() {
  return useQuery({
    queryKey: queryKeys.workspaces,
    queryFn: workspacesApi.list,
  });
}

/** Offline capability info for a provider's models, keyed by model id. */
function modelMetadataKey(provider: Provider | undefined): string {
  if (!provider?.modelMetadata) return "";
  return JSON.stringify(
    Object.entries(provider.modelMetadata).sort(([left], [right]) => left.localeCompare(right)),
  );
}

export function useModelInfo(
  providerId: string | undefined,
  modelIds: string[],
  provider?: Provider,
) {
  const key = [...modelIds].sort().join(",");
  return useQuery({
    queryKey: [...queryKeys.modelInfo(providerId), key, modelMetadataKey(provider)],
    queryFn: () => modelsApi.info(providerId as string, modelIds),
    enabled: Boolean(providerId) && modelIds.length > 0,
    staleTime: 60 * 60 * 1000,
  });
}

interface ModelInfoQueryResult {
  data?: Record<string, ModelInfo>;
  isLoading: boolean;
  isError: boolean;
}

const PROVIDER_ID_SEPARATOR = "\u0000";

const providerModelQueryCache = new WeakMap<
  Provider,
  {
    id: Provider["id"];
    models: Provider["models"];
    modelMetadata: Provider["modelMetadata"];
    options: {
      queryKey: readonly unknown[];
      queryFn: () => Promise<Record<string, ModelInfo>>;
      enabled: boolean;
      staleTime: number;
    };
  }
>();

function cachedProviderModelQuery(provider: Provider) {
  const cached = providerModelQueryCache.get(provider);
  if (
    cached &&
    cached.id === provider.id &&
    cached.models === provider.models &&
    cached.modelMetadata === provider.modelMetadata
  ) {
    return cached.options;
  }
  const modelsKey = [...provider.models].sort().join(",");
  const metaKey = modelMetadataKey(provider);
  const options = {
    queryKey: [...queryKeys.modelInfo(provider.id), modelsKey, metaKey] as const,
    queryFn: () => modelsApi.info(provider.id, provider.models),
    enabled: provider.models.length > 0,
    staleTime: 60 * 60 * 1000,
  };
  providerModelQueryCache.set(provider, {
    id: provider.id,
    models: provider.models,
    modelMetadata: provider.modelMetadata,
    options,
  });
  return options;
}

/** Resolve offline display and capability metadata for every picker connection. */
export function useProvidersModelInfo(providers: Provider[]) {
  // `combine` is keyed on the provider ids only, so it is not re-run on every
  // render (the composer re-renders per streamed token) while they are unchanged.
  const providerIdsKey = providers.map((provider) => provider.id).join(PROVIDER_ID_SEPARATOR);
  const combine = useCallback(
    (results: readonly ModelInfoQueryResult[]) => {
      const providerIds = providerIdsKey ? providerIdsKey.split(PROVIDER_ID_SEPARATOR) : [];
      const data: Record<string, Record<string, ModelInfo>> = {};
      providerIds.forEach((providerId, index) => {
        data[providerId] = results[index]?.data ?? {};
      });
      return {
        data,
        isLoading: results.some((result) => result.isLoading),
        isError: results.some((result) => result.isError),
      };
    },
    [providerIdsKey],
  );
  const queries = useMemo(() => providers.map(cachedProviderModelQuery), [providers]);
  return useQueries({
    queries,
    // Combined results are structurally shared, so `data` keeps its identity
    // until some provider's model info changes and callers can memoize on it.
    combine,
  });
}

// Git display reads are refreshed by `git:changed`, agent tool results,
// settled chats and window activation (see git-query-sync.ts). Polling is only
// a safety net, and it stops while the window is hidden or blurred.
export const GIT_SAFETY_POLL_MS = 60_000;
const PULL_REQUEST_POLL_MS = 5 * 60_000;
const PULL_REQUEST_STALE_MS = 60_000;
const GIT_STALE_MS = 5_000;

export function gitSafetyPoll(enabled: boolean, intervalMs = GIT_SAFETY_POLL_MS) {
  return enabled ? pollWhileWindowActive(intervalMs) : false;
}

export function useGitInfo(workspaceId: string | undefined) {
  return useQuery({
    queryKey: queryKeys.git(workspaceId),
    queryFn: () => workspacesApi.gitInfo(workspaceId as string),
    enabled: Boolean(workspaceId),
    refetchInterval: gitSafetyPoll(true),
    staleTime: GIT_STALE_MS,
  });
}

export function gitPullRequestStatusQueryOptions(workspaceId: string | undefined, enabled = true) {
  return queryOptions({
    queryKey: queryKeys.gitPullRequestStatus(workspaceId),
    queryFn: () => gitApi.pullRequestStatus(workspaceId as string),
    enabled: Boolean(workspaceId) && enabled,
    // A GitHub API call. Push, focus and repository-change events refresh it
    // when stale; the interval only catches remote updates, and waits out a
    // rate-limit pause instead of polling into it.
    refetchInterval: enabled
      ? (query) =>
          isWindowActive()
            ? pausedPollInterval(query.state.data, Date.now(), PULL_REQUEST_POLL_MS)
            : false
      : false,
    staleTime: PULL_REQUEST_STALE_MS,
    structuralSharing: (previous, next) =>
      replaceEqualDeep(
        previous,
        keepPullRequestWhilePaused(
          previous as GitHubPullRequestStatus | undefined,
          next as GitHubPullRequestStatus,
        ),
      ),
  });
}

export function useGitPullRequestStatus(workspaceId: string | undefined, enabled = true) {
  return useQuery(gitPullRequestStatusQueryOptions(workspaceId, enabled));
}

export function useGitReview(workspaceId: string | undefined, enabled = true) {
  return useQuery({
    queryKey: queryKeys.gitReview(workspaceId),
    queryFn: () => gitApi.review(workspaceId as string),
    enabled: Boolean(workspaceId) && enabled,
    refetchInterval: gitSafetyPoll(enabled),
    staleTime: GIT_STALE_MS,
  });
}

export function useGitPushCapability(workspaceId: string | undefined, enabled = true) {
  return useQuery({
    queryKey: queryKeys.gitPushCapability(workspaceId),
    queryFn: () => gitApi.pushCapability(workspaceId as string),
    enabled: Boolean(workspaceId) && enabled,
    refetchInterval: gitSafetyPoll(enabled),
    staleTime: GIT_STALE_MS,
  });
}

export function useGitComparison(
  workspaceId: string | undefined,
  targetRef: string | undefined,
  enabled = true,
) {
  return useQuery({
    queryKey: queryKeys.gitComparison(workspaceId, targetRef),
    queryFn: () => gitApi.compare(workspaceId as string, targetRef as string),
    enabled: Boolean(workspaceId) && Boolean(targetRef) && enabled,
    refetchInterval: gitSafetyPoll(enabled),
    staleTime: GIT_STALE_MS,
  });
}

export function useGitWorktrees(workspaceId: string | undefined, enabled = true) {
  return useQuery({
    queryKey: queryKeys.gitWorktrees(workspaceId),
    queryFn: () => gitApi.worktrees(workspaceId as string),
    enabled: Boolean(workspaceId) && enabled,
    staleTime: GIT_STALE_MS,
  });
}

export function useGitBranches(workspaceId: string | undefined, enabled = true) {
  return useQuery({
    queryKey: queryKeys.gitBranches(workspaceId),
    queryFn: () => gitApi.branches(workspaceId as string),
    enabled: Boolean(workspaceId) && enabled,
    staleTime: GIT_STALE_MS,
  });
}

/**
 * The repository's credential-free remote identity (`host/owner/name`), read
 * locally from the cached Git info. It never contacts the remote.
 */
export function useWorkspaceRepositoryIdentity(workspaceId: string | undefined, enabled: boolean) {
  return useQuery({
    queryKey: queryKeys.workspaceRepositoryIdentity(workspaceId),
    queryFn: () => workspacesApi.repositoryIdentity(workspaceId as string),
    enabled: Boolean(workspaceId) && enabled,
    staleTime: 60_000,
    retry: false,
  });
}

// Chat ↔ pull requests: snapshots are cached display state; GitHub is the
// authority. Refreshes happen on rail open, after push/create/link, and on the
// shared `chats:pull-requests-changed` notification — no per-PR polling.
export function useChatPullRequests(chatId: string | undefined, enabled = true) {
  return useQuery({
    queryKey: queryKeys.chatPullRequests(chatId),
    queryFn: () => pullRequestsApi.list(chatId as string),
    enabled: Boolean(chatId) && enabled,
    staleTime: 30_000,
  });
}

/** The chats a lead chat started; `chats:child-chats-changed` invalidates it. */
export function useStartedChats(leadChatId: string | undefined, enabled = true) {
  return useQuery({
    queryKey: queryKeys.startedChats(leadChatId),
    queryFn: () => chatsApi.startedChats(leadChatId as string),
    enabled: Boolean(leadChatId) && enabled,
    staleTime: 15_000,
    // Main notifies on starts, endings and moves to or from "needs you"; a slow look while one
    // is running only backs that up. A chat waiting on the person needs no polling.
    refetchInterval: (query) =>
      query.state.data?.some((view) => view.state === "running") ? 15_000 : false,
  });
}

/** A chat's background jobs, followed pull requests and check; `chats:follow-through-changed` invalidates it. */
export function useChatFollowThrough(chatId: string | undefined, enabled = true) {
  return useQuery({
    queryKey: queryKeys.chatFollowThrough(chatId),
    queryFn: () => chatsApi.followThrough(chatId as string),
    enabled: Boolean(chatId) && enabled,
    staleTime: 30_000,
  });
}

/** A chat's keep-going goal, or null; `chats:goal-changed` writes it in place. */
export function useChatGoal(chatId: string | undefined, enabled = true) {
  return useQuery({
    queryKey: queryKeys.chatGoal(chatId),
    queryFn: () => chatsApi.goal(chatId as string),
    enabled: Boolean(chatId) && enabled,
    staleTime: 30_000,
  });
}

/** A goal the agent suggested in the chat, or null; `chats:goal-proposal-changed` writes it in place. */
export function useChatGoalProposal(chatId: string | undefined, enabled = true) {
  return useQuery({
    queryKey: queryKeys.chatGoalProposal(chatId),
    queryFn: () => chatsApi.goalProposal(chatId as string),
    enabled: Boolean(chatId) && enabled,
    staleTime: 30_000,
  });
}

export function useChatCurrentPullRequest(chatId: string | undefined, enabled = true) {
  return useQuery({
    queryKey: queryKeys.chatCurrentPullRequest(chatId),
    queryFn: () => pullRequestsApi.current(chatId as string),
    enabled: Boolean(chatId) && enabled,
    staleTime: 30_000,
  });
}

/**
 * Sidebar rows' linked PRs and dismissed refs, read from local stores in one IPC call. It
 * never reaches GitHub; `chats:pull-requests-changed` invalidates it.
 */
export function useSidebarChatPullRequests(chatIds: readonly string[]) {
  return useQuery({
    queryKey: queryKeys.chatPullRequestsSidebar(chatIds),
    // Carry the asked-about ids so rows can tell "no dismissals" from "not read yet".
    queryFn: async () => ({
      chatIds: [...chatIds],
      rows: await pullRequestsApi.sidebar(chatIds),
    }),
    enabled: chatIds.length > 0,
    staleTime: 30_000,
    placeholderData: keepPreviousData,
  });
}

export function useChatPullRequestCandidates(chatId: string | undefined, enabled: boolean) {
  return useQuery({
    queryKey: queryKeys.chatPullRequestCandidates(chatId),
    queryFn: () => pullRequestsApi.candidates(chatId as string),
    enabled: Boolean(chatId) && enabled,
    staleTime: 15_000,
  });
}

export function useChatPullRequestPending(chatId: string | undefined, enabled: boolean) {
  return useQuery({
    queryKey: queryKeys.chatPullRequestPending(chatId),
    queryFn: () => pullRequestsApi.pending(chatId as string),
    enabled: Boolean(chatId) && enabled,
    staleTime: 15_000,
  });
}

export function useDiscoveredSkills(workspaceId: string | undefined, enabled = true) {
  return useQuery({
    queryKey: queryKeys.skillCatalog(workspaceId),
    queryFn: () => skillsApi.catalog(workspaceId as string),
    enabled: Boolean(workspaceId) && enabled,
    staleTime: 30_000,
    refetchOnWindowFocus: true,
  });
}

/** The workspace's bounded file index, read only while `enabled` (the composer's `@` picker is open). */
export function useWorkspaceFileIndex(workspaceId: string | undefined, enabled: boolean) {
  return useQuery({
    queryKey: queryKeys.workspaceFileIndex(workspaceId),
    queryFn: () => workspacesApi.files(workspaceId as string),
    enabled: enabled && Boolean(workspaceId),
    staleTime: 30_000,
  });
}

const recentlyPromotedChats = new Map<string, number>();
const promotedChatSubscribers = new Map<string, number>();
const RECENTLY_PROMOTED_CHAT_TTL_MS = 5_000;

/**
 * Mark a draft chat whose first message just committed and seeded the query
 * cache, so the immediate draft -> live `useChat` activation reuses the seeded
 * snapshot instead of issuing a redundant `chats:get` IPC. Leaving and
 * revisiting the chat clears the marker and re-reads from main as usual.
 */
export function markChatRecentlyPromoted(chatId: string): void {
  const now = Date.now();
  for (const [id, expiresAt] of recentlyPromotedChats) {
    if (expiresAt < now) recentlyPromotedChats.delete(id);
  }
  recentlyPromotedChats.set(chatId, now + RECENTLY_PROMOTED_CHAT_TTL_MS);
}

function isChatRecentlyPromoted(chatId: string | undefined): boolean {
  if (!chatId) return false;
  const expiresAt = recentlyPromotedChats.get(chatId);
  if (expiresAt === undefined) return false;
  if (expiresAt < Date.now()) {
    recentlyPromotedChats.delete(chatId);
    return false;
  }
  return true;
}

export const LOCAL_CHAT_INITIAL_WINDOW_LIMIT = 60;
export const LOCAL_CHAT_OLDER_PAGE_LIMIT = 60;

export interface ChatWindowCacheMetadata {
  windowHasOlder?: boolean;
  windowOldestMessageId?: string | null;
  windowTotalMessageCount?: number;
}

export type WindowedChat = Chat & ChatWindowCacheMetadata;

function isUnregisteredWindowChannelError(error: unknown): boolean {
  return (
    error instanceof Error && error.message.includes("No handler registered for 'chats:getWindow'")
  );
}

async function fetchInitialChatWindow(id: string): Promise<WindowedChat | null> {
  try {
    const result = await chatsApi.getWindow(id, {
      limit: LOCAL_CHAT_INITIAL_WINDOW_LIMIT,
    });
    if (!result.chat) return null;
    return {
      ...result.chat,
      windowHasOlder: result.hasOlder,
      windowOldestMessageId: result.oldestMessageId,
      windowTotalMessageCount: result.totalMessageCount,
    };
  } catch (error) {
    if (!isUnregisteredWindowChannelError(error)) throw error;
    const legacy = await chatsApi.get(id);
    if (!legacy) return null;
    return {
      ...legacy,
      windowHasOlder: false,
      windowOldestMessageId: legacy.messages[0]?.id ?? null,
      windowTotalMessageCount: legacy.messages.length,
    };
  }
}

function mergeOlderMessages(
  existing: readonly Chat["messages"][number][],
  older: readonly Chat["messages"][number][],
): Chat["messages"] {
  if (older.length === 0) return [...existing];
  const existingIds = new Set(existing.map((message) => message.id));
  const prepended = older.filter((message) => !existingIds.has(message.id));
  if (prepended.length === 0) return [...existing];
  return [...prepended, ...existing];
}

export function useChat(id: string | undefined) {
  const qc = useQueryClient();
  const [loadingOlderChatId, setLoadingOlderChatId] = useState<string | null>(null);
  const isLoadingOlder = Boolean(id && loadingOlderChatId === id);
  const loadingOlderRef = useRef(false);
  const activeIdRef = useRef(id);
  useInsertionEffect(() => {
    activeIdRef.current = id;
  }, [id]);

  useEffect(() => {
    loadingOlderRef.current = false;
  }, [id]);

  useEffect(() => {
    if (!id) return undefined;
    promotedChatSubscribers.set(id, (promotedChatSubscribers.get(id) ?? 0) + 1);
    return () => {
      const remaining = (promotedChatSubscribers.get(id) ?? 1) - 1;
      if (remaining > 0) promotedChatSubscribers.set(id, remaining);
      else promotedChatSubscribers.delete(id);
      // Defer one microtask so React StrictMode's simulated unmount -> remount
      // cycle (and secondary `useChat` callers like `useDesignMode`) does not
      // wipe the marker before the real mount observes it.
      queueMicrotask(() => {
        if (!promotedChatSubscribers.has(id)) recentlyPromotedChats.delete(id);
      });
    };
  }, [id]);
  const promotedFresh = isChatRecentlyPromoted(id);
  const query = useQuery<WindowedChat | null>({
    queryKey: id ? queryKeys.chat(id) : ["chat", "none"],
    queryFn: () => (id ? fetchInitialChatWindow(id) : Promise.resolve(null)),
    enabled: Boolean(id),
    // Revisiting a chat re-reads it (the streaming and settlement paths keep
    // the open chat current; focus no longer resends it). Only the immediate
    // draft -> live handoff treats the just-seeded snapshot as fresh so
    // switching `useChat(undefined)` -> `useChat(chatId)` avoids a redundant
    // `chats:getWindow` IPC. Leaving the chat clears the marker so revisiting re-reads.
    staleTime: promotedFresh ? RECENTLY_PROMOTED_CHAT_TTL_MS : 0,
  });

  const hasOlder = Boolean(query.data?.windowHasOlder);

  const loadOlder = useCallback(async (): Promise<boolean> => {
    if (!id || loadingOlderRef.current) return false;
    const current = qc.getQueryData<WindowedChat | null>(queryKeys.chat(id));
    if (!current || !current.windowHasOlder) return false;
    const cursor = current.windowOldestMessageId ?? current.messages[0]?.id;
    if (!cursor) return false;
    loadingOlderRef.current = true;
    setLoadingOlderChatId(id);
    try {
      const page = await chatsApi.getWindow(id, {
        before: cursor,
        limit: LOCAL_CHAT_OLDER_PAGE_LIMIT,
      });
      if (activeIdRef.current !== id) return false;
      if (!page.chat) return false;
      if (!page.cursorFound) {
        // Cursor was removed (e.g. compaction/fork); reload the newest window safely.
        const fresh = await fetchInitialChatWindow(id);
        if (activeIdRef.current === id) {
          qc.setQueryData<WindowedChat | null>(queryKeys.chat(id), fresh);
        }
        return false;
      }
      let addedAny = false;
      qc.setQueryData<WindowedChat | null>(queryKeys.chat(id), (latest) => {
        if (!latest || latest.id !== id) return latest;
        const merged = mergeOlderMessages(latest.messages, page.chat!.messages);
        addedAny = merged.length > latest.messages.length;
        return {
          ...latest,
          messages: merged,
          windowHasOlder: page.hasOlder,
          windowOldestMessageId: merged[0]?.id ?? page.oldestMessageId,
          windowTotalMessageCount: page.totalMessageCount,
        };
      });
      return addedAny;
    } finally {
      loadingOlderRef.current = false;
      if (activeIdRef.current === id) {
        setLoadingOlderChatId((current) => (current === id ? null : current));
      }
    }
  }, [id, qc]);

  const loadUntilMessage = useCallback(
    async (messageId: string): Promise<boolean> => {
      if (!id) return false;
      const checkLoaded = () => {
        const cached = qc.getQueryData<WindowedChat | null>(queryKeys.chat(id));
        return Boolean(cached?.messages.some((message) => message.id === messageId));
      };
      if (checkLoaded()) return true;
      // Page backward until the target message is loaded or no older pages remain.
      for (let guard = 0; guard < 50; guard += 1) {
        if (activeIdRef.current !== id) return false;
        const cached = qc.getQueryData<WindowedChat | null>(queryKeys.chat(id));
        if (!cached?.windowHasOlder) return checkLoaded();
        const loadedMore = await loadOlder();
        if (checkLoaded()) return true;
        if (!loadedMore) return false;
      }
      return checkLoaded();
    },
    [id, loadOlder, qc],
  );

  return {
    ...query,
    hasOlder,
    isLoadingOlder,
    loadOlder,
    loadUntilMessage,
  };
}

export function useSettings() {
  return useQuery({ queryKey: queryKeys.settings, queryFn: settingsApi.get });
}

export function useShortcuts() {
  return useQuery({ queryKey: queryKeys.shortcuts, queryFn: shortcutApi.get });
}
