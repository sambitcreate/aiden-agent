import { parseBotRoutineModelId } from "../../renderer/shared/bot-routine-models.js";
import type { RendererDocumentOwner } from "../services/renderer-document-owner.js";
import { bindTrustedHandlers, singleArg } from "../trusted-ipc-core.js";
import type { BotPendingChangesEndpoints } from "./bot-lazy-groups.js";
import type { GroupHandlers } from "./define-ipc-group.js";

export interface BotPendingChangeCleanupPorts<Event> {
  owner(event: Event): Pick<RendererDocumentOwner, "isDestroyed">;
  initialize(): Promise<void>;
  storedIds(): Promise<string[]>;
  absentAuthorities(ids: readonly string[]): Promise<string[]>;
}

function decodePendingChangeIds(input: unknown): string[] {
  if (!Array.isArray(input) || input.length > 256 || new Set(input).size !== input.length)
    throw new Error("Invalid saved-change identities.");
  return input.map(parseBotRoutineModelId);
}

/** Raw identities plus authenticated authority distinguish deletion from a filtered/corrupt list. */
export function createBotPendingChangeCleanupHandlers<Event>(
  ports: BotPendingChangeCleanupPorts<Event>,
): GroupHandlers<BotPendingChangesEndpoints, Event> {
  return {
    "bots:pendingChanges:retired": {
      decode: singleArg(decodePendingChangeIds),
      handle: async (event, ids) => {
        const owner = ports.owner(event),
          current = () => {
            if (owner.isDestroyed())
              throw new Error("The application document is no longer active.");
          };
        current();
        await ports.initialize();
        current();
        const stored = new Set(await ports.storedIds());
        current();
        const absent = await ports.absentAuthorities(ids);
        current();
        if (absent.some((id) => !ids.includes(id)))
          throw new Error("Invalid absent authority identity.");
        return absent.filter((id) => !stored.has(id));
      },
    },
  };
}

/** Raw identities plus authenticated authority distinguish deletion from a filtered/corrupt list. */
export function registerBotPendingChangeCleanup<Event>(
  ports: BotPendingChangeCleanupPorts<Event> & {
    handle(channel: string, handler: (event: Event, input: unknown) => Promise<string[]>): void;
  },
) {
  bindTrustedHandlers(
    (channel, listener) =>
      ports.handle(channel, (event, input) => listener(event, input) as Promise<string[]>),
    createBotPendingChangeCleanupHandlers(ports),
  );
}
