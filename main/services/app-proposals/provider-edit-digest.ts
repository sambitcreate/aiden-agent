import { computeProposalDigest } from "./service.js";
import type { StoredProvider } from "../types.js";

/** Pins the connection fields a provider edit card replaces; model discovery may move the rest. */
export function providerEditDigest(provider: StoredProvider): string {
  return computeProposalDigest("provider.save", {
    id: provider.id,
    label: provider.label,
    kind: provider.kind,
    baseUrl: provider.baseUrl,
    needsKey: provider.needsKey,
    defaultModel: provider.defaultModel ?? null,
  });
}
