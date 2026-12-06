import { useEffect } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { scheduleApi } from "./ipc-schedule";
import { queryKeys } from "./query-keys";

export function useScheduledTasks(enabled = true) {
  return useQuery({ queryKey: queryKeys.scheduledTasks, queryFn: scheduleApi.list, enabled });
}

export function useScheduledTaskSettings() {
  return useQuery({ queryKey: queryKeys.scheduledSettings, queryFn: () => scheduleApi.settings() });
}

/** What keeps this computer awake right now: one read, then main's pushes; it never polls. */
export function useKeepAwakeStatus() {
  const queryClient = useQueryClient();
  useEffect(() => {
    const unsubscribe = scheduleApi.onKeepAwakeChanged((status) =>
      queryClient.setQueryData(queryKeys.keepAwakeStatus, status),
    );
    return () => {
      unsubscribe();
      // A push sent while nothing listens is lost, so the next mount reads again.
      void queryClient.invalidateQueries({ queryKey: queryKeys.keepAwakeStatus });
    };
  }, [queryClient]);
  return useQuery({
    queryKey: queryKeys.keepAwakeStatus,
    queryFn: () => scheduleApi.keepAwakeStatus(),
  });
}
