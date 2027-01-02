// IPC handlers for host-owned App Proposal cards (`appProposals:*`).
// Every read/approval/decline verifies the active main window, chat ownership,
// matching workspace target, and message/Bot-session reference (Bot chats are
// strictly limited to verified `system.report_problem` proposals).

import { createTrustedIpc } from "../platform.js";
import { chatStore } from "../services/chat-store.js";
import { appProposalService } from "../services/app-proposals/service-main.js";
import { createHasBotProposalRef } from "../services/bot-runtime/live-projection.js";
import type { RendererDocumentOwner } from "../services/renderer-document-owner.js";
import {
  parseAppProposalDecisionInput,
  registerAppProposalHandlersWithDeps,
  type AppProposalHandlerChats,
  type AppProposalHandlerIpc,
  type AppProposalHandlerService,
} from "./app-proposals-core.js";
import { APP_PROPOSAL_IPC_GROUP } from "./core-lazy-groups.js";
import { bindTrustedIpcGroup, collectHandlersForGroup } from "./define-ipc-group.js";

export { parseAppProposalDecisionInput };

const defaultHasBotProposalRef = createHasBotProposalRef(async (botId) =>
  (
    await (await import("../services/bot-runtime/bot-session-main.js")).botSessionRuntime()
  ).conversation(botId),
);

export function registerAppProposalHandlers(deps: {
  owner: (event: Electron.IpcMainInvokeEvent) => RendererDocumentOwner;
  ipc?: AppProposalHandlerIpc;
  chats?: AppProposalHandlerChats;
  proposals?: AppProposalHandlerService;
  hasBotProposalRef?: (
    botId: string,
    proposalId: string,
    expectedChatId?: string,
  ) => Promise<boolean>;
}): void {
  const hasBotProposalRef = deps.hasBotProposalRef ?? defaultHasBotProposalRef;
  if (deps.ipc) {
    registerAppProposalHandlersWithDeps({
      owner: deps.owner,
      ipc: deps.ipc,
      chats: deps.chats ?? chatStore,
      proposals: deps.proposals ?? appProposalService,
      hasBotProposalRef,
    });
    return;
  }
  bindTrustedIpcGroup(
    APP_PROPOSAL_IPC_GROUP,
    createTrustedIpc(),
    collectHandlersForGroup(APP_PROPOSAL_IPC_GROUP, (handle) => {
      registerAppProposalHandlersWithDeps({
        owner: deps.owner,
        ipc: { handle },
        chats: deps.chats ?? chatStore,
        proposals: deps.proposals ?? appProposalService,
        hasBotProposalRef,
      });
    }),
  );
}
