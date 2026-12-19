// Electron-main binding for Remote API rev 75 App Proposals.

import { resolveAppControlPolicy } from "../../renderer/shared/app-controls.js";
import { configStore } from "./config-store.js";
import { chatStore } from "./chat-store.js";
import { appProposalService } from "./app-proposals/service-main.js";
import { isProposalRemotelyEligible } from "./app-proposals/service.js";
import { createRemoteAppProposals } from "./aiden-remote-app-proposals-core.js";
import {
  getWebSearchProviderDefinition,
  isWebSearchProviderId,
} from "./web-search-provider-registry-core.js";

export const remoteAppProposals = createRemoteAppProposals({
  isRemoteControlsEnabled: async () =>
    (await configStore.getSettings()).remoteAppControlsEnabled === true,
  isAppControlPolicyEnabled: async () =>
    resolveAppControlPolicy(await configStore.getSettings()) !== "disabled",
  getChat: (chatId) => chatStore.getWithImageReferences(chatId),
  getProposal: (proposalId) => appProposalService.get(proposalId),
  isProposalRemotelyEligible: async (proposalId) => {
    const record = await appProposalService.getPayload(proposalId);
    if (!record || !isProposalRemotelyEligible(record.kind, record.payload)) return false;
    if (record.kind === "system.web_search") {
      const data = record.payload as { providerId?: unknown };
      if (typeof data.providerId === "string" && isWebSearchProviderId(data.providerId)) {
        const def = getWebSearchProviderDefinition(data.providerId);
        if (def?.credentialKind === "endpoint-and-api-key") return false;
        const currentWs = await configStore.getWebSearchSettings();
        if (currentWs.providerConfig[data.providerId]?.endpoint?.trim()) return false;
      }
    }
    return true;
  },
  respondProposal: (input, options) => appProposalService.respond(input, options),
});
