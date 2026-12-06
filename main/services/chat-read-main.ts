import { chatStore } from "./chat-store.js";
import { displayImageArtifactStore } from "./display-image-artifact-store.js";
import { generativeUiArtifactStore } from "./generative-ui-artifact-store.js";
import { lazyLlmLifecycleClient } from "./llm-turn-gates-main.js";
import { readChatForRenderer } from "./chat-read.js";

/** Lists regular desktop chats for sidebar hydration without pulling mutation services. */
export function listRegularDesktopChats(workspaceId?: string) {
  return chatStore.listRegular(workspaceId);
}

/** Reads a desktop chat for renderer hydration without pulling mutation services. */
export function readDesktopChatForRenderer(chatId: string) {
  return readChatForRenderer(
    {
      chatStore,
      llmClient: lazyLlmLifecycleClient,
      displayImageArtifactStore,
      generativeUiArtifactStore,
    },
    chatId,
  );
}
