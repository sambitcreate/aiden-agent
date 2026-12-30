// Electron runtime binding for the otherwise platform-independent chat store.

import { createChatStore } from "./chat-store-core.js";
import { configStore } from "./config-store.js";
import { ensureUserDataDir } from "./data-store.js";
import { writeDiagnosticEvent } from "./diagnostic-journal.js";

export const chatStore = createChatStore(
  () => ensureUserDataDir("chats"),
  (providerId) => configStore.resolveProviderId(providerId),
  {
    // Coalesce rapid turn-completion index.json rewrites while preserving
    // per-chat transaction markers until the coalesced index write commits.
    indexFlushDelayMs: 50,
    // Avoid reading and JSON.parse()ing every chat transcript during cold startup
    // when index.json is valid, schema-current, and backed by regular files on disk.
    deferStartupIndexVerification: true,
    // Unused picture files are removed a couple of minutes after a chat is
    // deleted or cleared, and once after startup (see main/index.ts).
    imageSweepDelayMs: 2 * 60 * 1000,
    onImageUnavailable: () => {
      writeDiagnosticEvent({
        level: "warn",
        area: "chat",
        event: "chat-degraded",
        outcome: "degraded",
        code: "not-found",
        fields: { storeClass: "chat" },
      });
    },
    onQuarantine: () => {
      writeDiagnosticEvent({
        level: "warn",
        area: "chat",
        event: "chat-degraded",
        outcome: "recovered",
        code: "corrupt-data",
        fields: { storeClass: "chat" },
      });
    },
  },
);
