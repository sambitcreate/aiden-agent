// Lazy-loaded IPC wrapper for host-owned 1-click App Proposals.

import { invoke, onNotification } from "./ipc-bridge";
import {
  APP_PROPOSALS_CHANGED_CHANNEL,
  type AppProposalDecisionInput,
  type AppProposalStatus,
  type AppProposalView,
} from "../shared/app-proposals";

export const appProposalsApi = {
  get: (chatId: string, proposalId: string) =>
    invoke<AppProposalView | null>("appProposals:get", chatId, proposalId),
  respond: (chatId: string, input: AppProposalDecisionInput) =>
    invoke<AppProposalView>("appProposals:respond", chatId, input),
  onChanged: (
    handler: (event: { chatId: string; proposalId: string; status: AppProposalStatus }) => void,
  ) =>
    onNotification<{ chatId: string; proposalId: string; status: AppProposalStatus }>(
      APP_PROPOSALS_CHANGED_CHANNEL,
      (event) => {
        if (event && typeof event.proposalId === "string") handler(event);
      },
    ),
};
