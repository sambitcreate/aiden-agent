import { createPendingLastWorkspaceTracker } from "../windows/quick-chat-window-core.js";

/** Shared pending `lastWorkspaceId` write overlay between `settings-read` and `providers`. */
export const pendingLastWorkspace = createPendingLastWorkspaceTracker();
