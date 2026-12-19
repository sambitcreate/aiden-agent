import type { IpcMainInvokeEvent } from "electron";
import { peekLoadedSubsystem } from "../loaded-subsystems.js";
import { app, createTrustedIpc } from "../platform.js";
import { singleArg } from "../trusted-ipc-core.js";
import { bindTrustedIpcGroup } from "./define-ipc-group.js";
import { GOALS_READ_IPC_GROUP } from "./feature-lazy-groups.js";
import { hasPersistedGoals } from "../services/goal/goal-persisted-check.js";
import { cacheBufferedGoalWindowView } from "../services/goal/goal-window-view-cache.js";
import { rendererDocumentOwner } from "../services/renderer-document-owner.js";
import {
  GOAL_GET_CHANNEL,
  GOAL_PROPOSAL_CHANNEL,
  GOAL_VIEW_CHANNEL,
  parseGoalChatId,
  parseGoalWindowViewInput,
} from "./goal-params.js";

async function ensureLoadedGoalSubsystem() {
  const loaded = peekLoadedSubsystem("goalLoop");
  if (loaded) return loaded;
  if (!(await hasPersistedGoals(app.getPath("userData")))) {
    return undefined;
  }
  const goalMain = await import("../services/goal/goal-main.js");
  goalMain.startGoalLoop();
  return goalMain;
}

/**
 * Read/viewport-only goal IPC handlers gated on persisted goals so initial
 * chat-pane paint never wakes `goal-main.ts` (+2.25 MB) when no goals exist.
 */
export function registerGoalReadHandlers(): void {
  bindTrustedIpcGroup(GOALS_READ_IPC_GROUP, createTrustedIpc(), {
    [GOAL_GET_CHANNEL]: {
      decode: singleArg((id) => id),
      handle: async (_event, id) => {
        const chatId = parseGoalChatId(id);
        const goalSubsystem = await ensureLoadedGoalSubsystem();
        return goalSubsystem ? goalSubsystem.goalLoop.get(chatId) : null;
      },
    },

    [GOAL_PROPOSAL_CHANNEL]: {
      decode: singleArg((id) => id),
      handle: async (_event, id) => {
        const chatId = parseGoalChatId(id);
        const goalSubsystem = await ensureLoadedGoalSubsystem();
        return goalSubsystem ? goalSubsystem.goalProposals.get(chatId) : null;
      },
    },

    [GOAL_VIEW_CHANNEL]: {
      decode: singleArg((input) => input),
      handle: (event: IpcMainInvokeEvent, input) => {
        const view = parseGoalWindowViewInput(input);
        const owner = rendererDocumentOwner(
          event,
          () => new Error("Only the active application document can show a chat."),
        );
        const doc = {
          documentId: owner.documentId,
          send: (request: { chatId: string; token: string }) =>
            owner.send("chats:goal-window-round", request),
          onGone: (listener: () => void) => owner.onInvalidated(listener),
        };
        const loaded = peekLoadedSubsystem("goalLoop");
        if (loaded) {
          loaded.reportGoalWindowView(doc, view);
          return;
        }
        cacheBufferedGoalWindowView(doc, view);
      },
    },
  });
}
