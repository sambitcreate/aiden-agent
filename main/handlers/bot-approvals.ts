import type { BotApprovals } from "../services/bot-runtime/bot-approvals.js";
import { bindTrustedHandlers, singleArg } from "../trusted-ipc-core.js";
import type { BotApprovalEndpoints } from "./bot-lazy-groups.js";
import type { GroupHandlers } from "./define-ipc-group.js";
import { parseBotApprovalDecision } from "./bot-params.js";

export function createBotApprovalDecisionHandlers<Event = unknown>(deps: {
  approvals: Pick<BotApprovals, "decide">;
}): GroupHandlers<BotApprovalEndpoints, Event> {
  return {
    "bots:approve": {
      decode: singleArg(parseBotApprovalDecision),
      handle: async (_event, { waitId, decision, scope }) => ({
        decided: deps.approvals.decide(waitId, decision, scope),
      }),
    },
  };
}

/** This acknowledges a choice. Persistence happens later in the owning tool task. */
export function registerBotApprovalDecisionHandler<Event = unknown>(deps: {
  handle(channel: string, handler: (event: Event, ...args: unknown[]) => unknown): void;
  approvals: Pick<BotApprovals, "decide">;
}): void {
  bindTrustedHandlers(deps.handle, createBotApprovalDecisionHandlers(deps));
}
