// Pure policy helper deciding whether a `system.web_search` proposal touches or
// activates a custom Web Search endpoint (which must stay host-only).

import {
  getWebSearchProviderDefinition,
  isWebSearchProviderId,
  type WebSearchSettingsV2,
} from "../web-search-provider-registry-core.js";

export type WebSearchSettingsLike = Pick<WebSearchSettingsV2, "selection" | "providerConfig">;

export interface WebSearchProposalPayloadLike {
  enabled?: unknown;
  providerId?: unknown;
  endpoint?: unknown;
  setActiveProvider?: unknown;
}

function providerHasCustomEndpoint(settings: WebSearchSettingsLike, providerId: string): boolean {
  if (!isWebSearchProviderId(providerId)) return false;
  const def = getWebSearchProviderDefinition(providerId);
  if (def?.credentialKind === "endpoint-and-api-key") return true;
  return Boolean(settings.providerConfig[providerId]?.endpoint?.trim());
}

/**
 * Returns true when the current Web Search selection or automatic provider pool
 * can route searches to a custom endpoint or endpoint-only provider.
 */
export function activeWebSearchRouteUsesCustomEndpoint(settings: WebSearchSettingsLike): boolean {
  if (settings.selection.mode === "fixed") {
    return providerHasCustomEndpoint(settings, settings.selection.providerId);
  }
  for (const [id, config] of Object.entries(settings.providerConfig)) {
    if (config?.endpoint?.trim()) return true;
    if (isWebSearchProviderId(id)) {
      const def = getWebSearchProviderDefinition(id);
      if (def?.credentialKind === "endpoint-and-api-key") return true;
    }
  }
  return false;
}

/**
 * Returns true when approving a `system.web_search` proposal remotely would configure,
 * re-key, or activate a custom endpoint (proposed or pre-existing).
 */
export function webSearchProposalUsesCustomEndpoint(
  payload: unknown,
  currentSettings: WebSearchSettingsLike,
): boolean {
  if (!payload || typeof payload !== "object" || Array.isArray(payload)) return true;
  const data = payload as WebSearchProposalPayloadLike;
  if (Object.prototype.hasOwnProperty.call(payload, "endpoint") && data.endpoint !== undefined) {
    return true;
  }
  if (
    typeof data.providerId === "string" &&
    providerHasCustomEndpoint(currentSettings, data.providerId)
  ) {
    return true;
  }
  const switchesActiveProvider =
    typeof data.providerId === "string" && data.setActiveProvider === true;
  if (!switchesActiveProvider && (data.providerId === undefined || data.enabled !== undefined)) {
    if (activeWebSearchRouteUsesCustomEndpoint(currentSettings)) {
      return true;
    }
  }
  return false;
}
