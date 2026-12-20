import { useQuery, useQueryClient } from "@tanstack/react-query";
import { botsApi } from "./ipc-bots";
import { queryKeys } from "./query-keys";
import type { BotDefinition } from "../shared/bots";

export function useBots(includeArchived = false, enabled = true) {
  return useQuery({
    queryKey: [...queryKeys.bots, includeArchived ? "all" : "active"],
    queryFn: () => botsApi.list(includeArchived),
    enabled,
  });
}

/** A Bot's definition. Starts from the cached Bots list when it holds the Bot, so opening one never waits on a read it can answer. */
export function useBot(botId: string | undefined) {
  const queryClient = useQueryClient();
  return useQuery({
    queryKey: queryKeys.bot(botId),
    queryFn: () => botsApi.get(botId!),
    enabled: Boolean(botId),
    initialData: () => {
      if (!botId) return undefined;
      for (const [, list] of queryClient.getQueriesData<BotDefinition[]>({
        queryKey: queryKeys.bots,
      })) {
        const found = list?.find((bot) => bot.id === botId);
        if (found) return found;
      }
      return undefined;
    },
    initialDataUpdatedAt: () => {
      if (!botId) return undefined;
      let newest: number | undefined;
      for (const [key, list] of queryClient.getQueriesData<BotDefinition[]>({
        queryKey: queryKeys.bots,
      })) {
        if (!list?.some((bot) => bot.id === botId)) continue;
        const at = queryClient.getQueryState(key)?.dataUpdatedAt;
        if (at !== undefined && (newest === undefined || at > newest)) newest = at;
      }
      return newest;
    },
  });
}

/** Bot capability catalog for the desktop audience; refreshed after saves. */
export function useBotCapabilityCatalog(enabled: boolean, botId?: string) {
  return useQuery({
    queryKey: [...queryKeys.botCapabilityCatalog, botId],
    queryFn: () => botsApi.getCapabilityCatalog(botId),
    enabled,
  });
}

/** The thinking levels one catalog model supports; rereads whenever the catalog does. */
export function useBotModelThinkingLevels(
  botId: string,
  providerId: string | undefined,
  modelId: string | undefined,
) {
  return useQuery({
    queryKey: [...queryKeys.botCapabilityCatalog, "thinking-levels", botId, providerId, modelId],
    queryFn: () =>
      botsApi.getModelThinkingLevels({ botId, providerId: providerId!, modelId: modelId! }),
    enabled: Boolean(providerId && modelId),
  });
}

/** Current Bot access policy and its model selection. */
export function useBotAccess(botId: string | undefined) {
  return useQuery({
    queryKey: queryKeys.botAccess(botId),
    queryFn: () => botsApi.getBotAccess(botId!),
    enabled: Boolean(botId),
  });
}

/** All active Bots' scheduled routines, for the unified Automations & Routines hub. */
export function useAllBotRoutines(enabled = true) {
  const bots = useBots(false, enabled);
  const botIds = (bots.data ?? []).map((bot) => bot.id);
  return useQuery({
    queryKey: queryKeys.allBotRoutines(botIds),
    queryFn: async () => {
      const activeBots = bots.data ?? [];
      const groups = await Promise.all(
        activeBots.map(async (bot) => {
          try {
            const routines = await botsApi.routines.list(bot.id);
            return routines.map((routine) => ({ bot, routine }));
          } catch {
            return [];
          }
        }),
      );
      return groups.flat();
    },
    enabled: enabled && bots.isSuccess,
  });
}
