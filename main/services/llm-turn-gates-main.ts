import { join } from "node:path";
import { app, logger } from "../platform.js";
import { peekLoadedSubsystem } from "../loaded-subsystems.js";
import { createAcpScratchDirectories } from "./acp/scratch-directory.js";
import { ChatDeletionGate } from "./chat-deletion-gate.js";
import { ChatTurnAdmission } from "./chat-turn-admission.js";
import { ChatWorkspaceMutationGate } from "./chat-workspace-mutation-gate.js";
import { createLazyLlmLifecycleClient } from "./llm-turn-gates.js";

/**
 * Lightweight main-process chat turn and mutation gates shared between
 * `llm-client.ts` and lifecycle/history services (`chat-application-service`,
 * `workspace-application-service`, `chats.ts`) so chat CRUD, startup
 * reconciliation, and sidebar reads never pull `llm-client.ts` (or Pi/ACP/MCP)
 * until a generation actually begins.
 */
export const chatDeletionGate = new ChatDeletionGate();
export const chatWorkspaceMutationGate = new ChatWorkspaceMutationGate();
export const chatCopyGate = new ChatWorkspaceMutationGate();
export const chatTurnAdmission = new ChatTurnAdmission();
export const acpScratch = createAcpScratchDirectories({
  root: () => join(app.getPath("userData"), "acp", "scratch"),
  onPrepareError: (error) =>
    logger.warn("acp", "Could not prepare the agent scratch directory.", error),
});

export const lazyLlmLifecycleClient = createLazyLlmLifecycleClient({
  peekLlmClient: () => peekLoadedSubsystem("llmClient"),
  forgetScratch: (chatId) => acpScratch.forget(chatId),
  gates: {
    chatDeletionGate,
    chatWorkspaceMutationGate,
    chatCopyGate,
    chatTurnAdmission,
  },
});
