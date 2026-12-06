import * as path from "node:path";
import { app } from "../platform.js";
import { ChatPullRequestStore } from "./chat-pull-request-store.js";

/** Directory storing per-chat pull request metadata documents. */
export function chatPullRequestsDir(): string {
  return path.join(app.getPath("userData"), "chat-pull-requests");
}

export const chatPullRequestStore = new ChatPullRequestStore(chatPullRequestsDir);
