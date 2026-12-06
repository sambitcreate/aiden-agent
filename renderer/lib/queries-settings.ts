import { useEffect, useMemo } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  computerUseApi,
  formFillApi,
  mcpApi,
  profileApi,
  skillsApi,
  telegramApi,
  titleProvidersApi,
  usageApi,
  webFetchApi,
  webSearchApi,
  type TelegramStatus,
} from "./ipc-settings";
import { localVoiceApi, voiceApi } from "./ipc-voice";
import { queryKeys } from "./query-keys";
import type { McpLiveStatus, UsageDateRange } from "./types";

/** How often a surface waiting on macOS permissions forces a fresh Computer Use probe. */
export const COMPUTER_USE_LIVE_CHECK_MS = 5_000;

export function useComputerUseStatus(
  enabled = true,
  options: {
    /**
     * For a surface waiting on macOS permissions: every check bypasses the main
     * process's status cache, repeats every few seconds and on window focus
     * until Computer Use is ready, and stops after a failed check so the
     * surface can offer a manual retry instead of probing in a loop.
     */
    liveUntilReady?: boolean;
  } = {},
) {
  const live = options.liveUntilReady === true;
  return useQuery({
    queryKey: queryKeys.computerUseStatus,
    queryFn: () => computerUseApi.status(live),
    enabled,
    retry: false,
    staleTime: 5_000,
    refetchOnWindowFocus: live
      ? (query) =>
          query.state.status === "error" ? false : query.state.data?.ready ? true : "always"
      : true,
    refetchInterval: live
      ? (query) =>
          query.state.status === "error" || query.state.data?.ready
            ? false
            : COMPUTER_USE_LIVE_CHECK_MS
      : false,
  });
}

export function useFormFillStatus(enabled = true) {
  return useQuery({
    queryKey: queryKeys.formFillStatus,
    queryFn: () => formFillApi.status(),
    enabled,
    retry: false,
    staleTime: 5_000,
    refetchOnWindowFocus: true,
  });
}

export function useProfile() {
  return useQuery({ queryKey: queryKeys.profile, queryFn: profileApi.get });
}

export function useUsageSummary(range: UsageDateRange) {
  return useQuery({
    queryKey: queryKeys.usage(range),
    queryFn: () => usageApi.summary(range),
    // Usage grows with every generation and has no push event.
    staleTime: 0,
    refetchOnWindowFocus: true,
  });
}

export function useFoundationModelsConnection(enabled = true) {
  return useQuery({
    queryKey: queryKeys.foundationModelsConnection,
    queryFn: titleProvidersApi.status,
    enabled,
    refetchOnWindowFocus: true,
    refetchInterval: (query) => (query.state.data?.state === "model_preparing" ? 5_000 : false),
  });
}

// Skill files and MCP server state can change outside the app with no push
// event, so these re-read on focus once stale.
export function useSkills() {
  return useQuery({
    queryKey: queryKeys.skills,
    queryFn: skillsApi.list,
    refetchOnWindowFocus: true,
  });
}

export function useWorkspaceSkillChoices(workspaceId: string | undefined) {
  return useQuery({
    queryKey: queryKeys.workspaceSkillChoices(workspaceId),
    queryFn: () => skillsApi.workspaceChoices(workspaceId as string),
    enabled: Boolean(workspaceId),
    staleTime: 30_000,
  });
}

export function useMcpServers() {
  return useQuery({
    queryKey: queryKeys.mcpServers,
    queryFn: mcpApi.list,
    refetchOnWindowFocus: true,
  });
}

export function useMcpPresets() {
  return useQuery({
    queryKey: queryKeys.mcpPresets,
    queryFn: mcpApi.presets,
    refetchOnWindowFocus: true,
  });
}

/**
 * Live per-server MCP status keyed by server id. Reads the current snapshot
 * once, then applies main's `mcp:statusChanged` pushes; it never polls. A
 * change in sign-in health refreshes the preset list's readiness.
 */
export function useMcpLiveStatus() {
  const queryClient = useQueryClient();
  useEffect(() => {
    const unsubscribe = mcpApi.onStatusChanged((status) => {
      let signInChanged = false;
      queryClient.setQueryData<McpLiveStatus[]>(queryKeys.mcpLiveStatus, (current = []) => {
        const previous = current.find((entry) => entry.serverId === status.serverId);
        signInChanged = Boolean(previous?.needsSignIn) !== Boolean(status.needsSignIn);
        const others = current.filter((entry) => entry.serverId !== status.serverId);
        return status.removed ? others : [...others, status];
      });
      if (signInChanged) void queryClient.invalidateQueries({ queryKey: queryKeys.mcpPresets });
    });
    return () => {
      unsubscribe();
      // Pushes sent while nothing listens are lost, so the cached snapshot is
      // only trusted while subscribed: the next mount reads main's current one.
      // Main answers that read after any push it sent earlier, so the snapshot
      // is never older than the pushes that arrive before it.
      void queryClient.invalidateQueries({
        queryKey: queryKeys.mcpLiveStatus,
        refetchType: "none",
      });
    };
  }, [queryClient]);
  const query = useQuery({
    queryKey: queryKeys.mcpLiveStatus,
    queryFn: mcpApi.liveStatus,
    staleTime: Infinity,
  });
  return useMemo(
    () => new Map((query.data ?? []).map((status) => [status.serverId, status] as const)),
    [query.data],
  );
}

/**
 * A server's tools from its last discovery (never connects). Keyed by the live
 * inventory revision (a digest of names and titles), so any rediscovery that
 * changes the list refetches, even when the tool count is unchanged.
 */
export function useMcpToolList(serverId: string, toolsRevision: string | undefined) {
  return useQuery({
    queryKey: queryKeys.mcpToolList(serverId, toolsRevision),
    queryFn: () => mcpApi.toolList(serverId),
    staleTime: Infinity,
  });
}

/** Local servers waiting for approval to run, keyed by server id. */
export function useMcpLaunchApprovals() {
  const query = useQuery({
    queryKey: queryKeys.mcpLaunchApprovals,
    queryFn: mcpApi.launchApprovals,
    staleTime: 0,
  });
  return useMemo(
    () => new Map((query.data ?? []).map((approval) => [approval.serverId, approval] as const)),
    [query.data],
  );
}

/**
 * Whether a Mac app connector's app is installed and open. Read fresh each
 * time setup opens and when the window regains focus, since the person
 * installs or opens the app outside Aiden.
 */
export function useMcpMacAppStatus(presetId: string, enabled = true) {
  return useQuery({
    queryKey: queryKeys.mcpMacAppStatus(presetId),
    queryFn: () => mcpApi.macAppStatus(presetId),
    enabled,
    staleTime: 0,
    refetchOnWindowFocus: true,
  });
}

/** Schedules and Bots that depend on a server; fetched when a confirmation needs them. */
export function useMcpDependents(serverId: string | undefined) {
  return useQuery({
    queryKey: queryKeys.mcpDependents(serverId ?? ""),
    queryFn: () => mcpApi.dependents(serverId!),
    enabled: Boolean(serverId),
    staleTime: 0,
  });
}

/** Renderer-safe Web Search catalog/settings snapshot; main owns all secrets. */
export function useWebSearch() {
  return useQuery({ queryKey: queryKeys.webSearch, queryFn: webSearchApi.get });
}

/** Reading web pages and extract mode; never holds a key. */
export function useWebFetch() {
  return useQuery({ queryKey: queryKeys.webFetch, queryFn: webFetchApi.get });
}

const TELEGRAM_PAIRING_POLL_MS = 3_000;

/**
 * Nothing announces a rejected token or a finished /start, so watch a running bridge until its bot
 * has answered and an owner has paired. A failed bridge has stopped, so there is nothing to wait for.
 */
export function telegramStatusPollInterval(status: TelegramStatus | undefined): number | false {
  if (!status?.enabled || !status.polling) return false;
  return status.allowedUserId === undefined || !status.botUsername
    ? TELEGRAM_PAIRING_POLL_MS
    : false;
}

export function useTelegramSettings() {
  return useQuery({
    queryKey: queryKeys.telegram,
    queryFn: telegramApi.get,
    refetchInterval: (query) => telegramStatusPollInterval(query.state.data),
  });
}

export function useEngineStatus(enabled = true) {
  return useQuery({
    queryKey: queryKeys.engineStatus,
    queryFn: localVoiceApi.status,
    enabled,
    refetchOnWindowFocus: true,
  });
}

/**
 * Local-first voice provider resolution. `inputs` should list what the answer
 * depends on (settings, installed models, keys) so it refetches when they change.
 */
export function useVoiceResolution(inputs: readonly unknown[]) {
  return useQuery({
    queryKey: [...queryKeys.voiceResolution, ...inputs],
    queryFn: voiceApi.resolveProvider,
  });
}

export function useLocalModels(enabled = true) {
  return useQuery({ queryKey: queryKeys.localModels, queryFn: localVoiceApi.listModels, enabled });
}
