import * as React from "react";
import type { SubagentRunSnapshot } from "../shared/subagent-runs";
import { resolveModelDisplay } from "./model-display";
import { useProviders, useProvidersModelInfo } from "./queries";
import type { ModelInfo } from "./types";

/** Offline catalog answers keyed by provider id, then model id (the composer picker's source). */
export type SubagentModelCatalog = Readonly<
  Record<string, Readonly<Record<string, ModelInfo | undefined>> | undefined>
>;

type SubagentModelRef = Pick<SubagentRunSnapshot, "modelId" | "providerId">;
type SubagentModelLineRef = SubagentModelRef & Pick<SubagentRunSnapshot, "thinkingLevel">;

const EFFORT_LABELS: Record<
  NonNullable<SubagentRunSnapshot["thinkingLevel"]>,
  string | undefined
> = {
  off: undefined,
  low: "Low",
  medium: "Medium",
  high: "High",
  xhigh: "Extra high",
  max: "Max",
};

/**
 * The name a person sees for a helper's model: the same catalog display name the
 * composer's model picker shows, or a humanized id when the catalog has none.
 */
export function subagentModelName(run: SubagentModelRef, catalog?: SubagentModelCatalog): string {
  const info = run.providerId ? catalog?.[run.providerId]?.[run.modelId] : undefined;
  return resolveModelDisplay(run.modelId, info).label;
}

/** "GLM 5.3 Flash · Max"; the effort is left out when it is off or was not recorded. */
export function subagentModelLine(
  run: SubagentModelLineRef,
  catalog?: SubagentModelCatalog,
): string {
  const effort = run.thinkingLevel ? EFFORT_LABELS[run.thinkingLevel] : undefined;
  return [subagentModelName(run, catalog), effort].filter(Boolean).join(" · ");
}

interface SubagentModelCatalogContextValue {
  catalog: SubagentModelCatalog | undefined;
  activate: (providerId?: string) => () => void;
}

const SubagentModelCatalogContext = React.createContext<SubagentModelCatalogContextValue | null>(
  null,
);

/**
 * Lazily shares offline model metadata for configured providers (plus any requested
 * provider id) only once a helper UI surface mounts and subscribes.
 */
export function SubagentModelCatalogProvider({ children }: { children: React.ReactNode }) {
  const consumerCountRef = React.useRef(0);
  const [active, setActive] = React.useState(false);
  const [requestedProviderIds, setRequestedProviderIds] = React.useState<readonly string[]>([]);
  const providers = useProviders();

  const activate = React.useCallback((providerId?: string) => {
    consumerCountRef.current += 1;
    if (consumerCountRef.current === 1) setActive(true);
    if (providerId) {
      setRequestedProviderIds((current) =>
        current.includes(providerId) ? current : [...current, providerId],
      );
    }
    return () => {
      consumerCountRef.current = Math.max(0, consumerCountRef.current - 1);
      if (consumerCountRef.current === 0) setActive(false);
    };
  }, []);

  const targetProviders = React.useMemo(() => {
    if (!active || !providers.data) return [];
    const requested = new Set(requestedProviderIds);
    return providers.data.filter(
      (provider) => provider.hasKey || !provider.needsKey || requested.has(provider.id),
    );
  }, [active, providers.data, requestedProviderIds]);

  const catalog = useProvidersModelInfo(targetProviders);
  const value = React.useMemo<SubagentModelCatalogContextValue>(
    () => ({ catalog: active ? catalog.data : undefined, activate }),
    [active, catalog.data, activate],
  );
  return (
    <SubagentModelCatalogContext.Provider value={value}>
      {children}
    </SubagentModelCatalogContext.Provider>
  );
}

export function useSubagentModelCatalog(providerId?: string): SubagentModelCatalog | undefined {
  const context = React.useContext(SubagentModelCatalogContext);
  const activate = context?.activate;
  React.useEffect(() => activate?.(providerId), [activate, providerId]);
  return context?.catalog;
}
