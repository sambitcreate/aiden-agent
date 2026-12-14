// Electron-main binding for Remote API rev 75 App Proposals.

import { resolveAppControlPolicy } from "../../renderer/shared/app-controls.js";
import { configStore } from "./config-store.js";
import { chatStore } from "./chat-store.js";
import { appProposalService } from "./app-proposals/service-main.js";
import { createRemoteAppProposals } from "./aiden-remote-app-proposals-core.js";

export const remoteAppProposals = createRemoteAppProposals({
  isRemoteControlsEnabled: async () =>
    (await configStore.getSettings()).remoteAppControlsEnabled === true,
  isAppControlPolicyEnabled: async () =>
    resolveAppControlPolicy(await configStore.getSettings()) !== "disabled",
  getChat: (chatId) => chatStore.getWithImageReferences(chatId),
  getProposal: (proposalId) => appProposalService.get(proposalId),
  respondProposal: (input, options) => appProposalService.respond(input, options),
});
