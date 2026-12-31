import { app } from "electron";
import { peekLoadedSubsystem } from "../loaded-subsystems.js";
import { DataStore, hasPersistedDataStoreFile } from "./data-store.js";
import {
  AidenMcpProvenanceLog,
  emptyAidenMcpProvenanceDocument,
  parseAidenMcpProvenanceDocument,
  type AidenMcpChatProvenance,
  type AidenMcpProvenanceDocument,
} from "./aiden-mcp-provenance.js";

export const MCP_PROVENANCE_FILE = "aiden-mcp-chat-provenance.json";
export const MAX_MCP_PROVENANCE_BYTES = 512 * 1_024;

export const aidenMcpProvenanceLog = new AidenMcpProvenanceLog(
  new DataStore<AidenMcpProvenanceDocument>(
    MCP_PROVENANCE_FILE,
    emptyAidenMcpProvenanceDocument(),
    () => app.getPath("userData"),
    {
      maxBytes: MAX_MCP_PROVENANCE_BYTES,
      fileMode: 0o600,
      compact: true,
      normalize: (value) => parseAidenMcpProvenanceDocument(value),
    },
  ),
);

/**
 * The outside app that started `chatId` through the MCP server, for the chat's
 * "Started by" label. Reads directly from the small provenance store so opening
 * a chat does not boot `aiden-remote-service-main.ts`.
 */
export async function aidenMcpChatProvenance(
  chatId: string,
): Promise<AidenMcpChatProvenance | undefined> {
  if (
    peekLoadedSubsystem("aidenRemote") === undefined &&
    !(await hasPersistedDataStoreFile(app.getPath("userData"), MCP_PROVENANCE_FILE))
  ) {
    return undefined;
  }
  return aidenMcpProvenanceLog.get(chatId);
}
