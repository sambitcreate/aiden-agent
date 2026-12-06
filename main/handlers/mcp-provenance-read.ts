import type { AidenMcpChatProvenanceView } from "../../renderer/shared/aiden-mcp.js";

function parseChatId(value: unknown): string {
  if (typeof value !== "string" || value.length === 0 || value.length > 128)
    throw new Error("Invalid chat identifier.");
  return value;
}

/**
 * Lightweight read-only handler for `remote:mcpChatProvenance` ("Started by …")
 * so opening a chat in the renderer never wakes the full Aiden Remote runtime.
 */
export function registerMcpProvenanceReadHandlers<Event>(dependencies: {
  handle(channel: string, handler: (event: Event, ...args: unknown[]) => unknown): void;
  /** Throws unless the event comes from the active main-window document. */
  owner(event: Event): { isDestroyed(): boolean };
  chatProvenance(chatId: string): Promise<{ name: string; startedAt: number } | undefined>;
}): void {
  const { handle, owner, chatProvenance } = dependencies;
  handle(
    "remote:mcpChatProvenance",
    async (event, chatId): Promise<AidenMcpChatProvenanceView | null> => {
      const id = parseChatId(chatId);
      owner(event);
      const provenance = await chatProvenance(id);
      return provenance ? { name: provenance.name, startedAt: provenance.startedAt } : null;
    },
  );
}
