// IPC handlers for host-owned App Proposal cards (`appProposals:*`).
// Every read/approval/decline verifies the active main window, chat ownership,
// non-Bot chat, matching workspace target, and message reference.

import { ipcMain } from "../platform.js";
import { chatStore } from "../services/chat-store.js";
import { appProposalService } from "../services/app-proposals/service-main.js";
import type { RendererDocumentOwner } from "../services/renderer-document-owner.js";
import {
  parseAppProposalDecisionInput,
  registerAppProposalHandlersWithDeps,
  type AppProposalHandlerChats,
  type AppProposalHandlerIpc,
  type AppProposalHandlerService,
} from "./app-proposals-core.js";

export { parseAppProposalDecisionInput };

export function registerAppProposalHandlers(deps: {
  owner: (event: Electron.IpcMainInvokeEvent) => RendererDocumentOwner;
  ipc?: AppProposalHandlerIpc;
  chats?: AppProposalHandlerChats;
  proposals?: AppProposalHandlerService;
}): void {
  registerAppProposalHandlersWithDeps({
    owner: deps.owner,
    ipc: deps.ipc ?? ipcMain,
    chats: deps.chats ?? chatStore,
    proposals: deps.proposals ?? appProposalService,
  });
}
