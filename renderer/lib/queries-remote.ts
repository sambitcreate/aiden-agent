import { queryOptions, useQuery } from "@tanstack/react-query";
import { aidenRemoteApi } from "./ipc-remote";
import { pollWhileWindowActive, queryKeys } from "./query-keys";

// Each Remote snapshot runs the Tailscale CLI twice. Settings changes arrive as
// `remote:changed`, so only a surface showing live status (the open popover or
// Remote settings) polls quickly; the always-visible sidebar badge refreshes
// once a minute while the window is active, and on focus once stale.
export const AIDEN_REMOTE_LIVE_POLL_MS = 10_000;
export const AIDEN_REMOTE_IDLE_POLL_MS = 60_000;

export function aidenRemoteSettingsQueryOptions(live = false) {
  return queryOptions({
    queryKey: queryKeys.aidenRemote,
    queryFn: aidenRemoteApi.get,
    retry: false,
    refetchOnWindowFocus: true,
    staleTime: live ? 0 : AIDEN_REMOTE_IDLE_POLL_MS,
    refetchInterval: live
      ? AIDEN_REMOTE_LIVE_POLL_MS
      : pollWhileWindowActive(AIDEN_REMOTE_IDLE_POLL_MS),
  });
}

export function useAidenRemoteSettings(live = false) {
  return useQuery(aidenRemoteSettingsQueryOptions(live));
}
