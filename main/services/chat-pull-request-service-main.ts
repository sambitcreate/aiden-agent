import { ipcMain } from "../platform.js";
import { chatPullRequestStore } from "./chat-pull-request-store-main.js";
import { ChatPullRequestService } from "./chat-pull-request-service.js";
import { githubPullRequests } from "./github/github-runtime-main.js";
import { gitInfo } from "./git.js";
import { chatStore } from "./chat-store.js";
import { workspaceEnvironmentApplicationService } from "./workspace-environment-application-service-main.js";

export { chatPullRequestStore };

export const chatPullRequestService = new ChatPullRequestService({
  store: chatPullRequestStore,
  github: githubPullRequests,
  gitInfo,
  chatWorkspaceId: async (chatId) => {
    const chat = await chatStore.getMeta(chatId);
    return chat?.workspaceId;
  },
  workspaceFolderPath: async (workspaceId) =>
    (await workspaceEnvironmentApplicationService.resolve(workspaceId, false))?.folderPath,
  onChanged: (chatId) => ipcMain.broadcast("chats:pull-requests-changed", { chatId }),
});
