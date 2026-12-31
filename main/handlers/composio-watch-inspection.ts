import type { RendererDocumentOwner } from "../services/renderer-document-owner.js";
import type { ComposioWatchProbePublicResult } from "../services/bot-routine-events/connector-watch-composio-probe.js";
import type { GroupHandlers } from "./define-ipc-group.js";
import type { ComposioWatchInspectionEndpoints } from "./core-lazy-groups.js";
import { singleArg } from "../trusted-ipc-core.js";

export interface ComposioWatchInspectionPorts<Event> {
  owner(event: Event): Pick<RendererDocumentOwner, "isDestroyed" | "onInvalidated">;
  inspect(lifetime: {
    signal: AbortSignal;
    assertCurrent(): void;
  }): Promise<ComposioWatchProbePublicResult>;
  checkCalendarReads?(lifetime: {
    signal: AbortSignal;
    assertCurrent(): void;
  }): Promise<{ message: string }>;
}

export function createComposioWatchInspectionHandlers<Event>(
  ports: ComposioWatchInspectionPorts<Event>,
): GroupHandlers<ComposioWatchInspectionEndpoints, Event> {
  return {
    "mcp:composioWatch:inspect": {
      decode: singleArg((value) => value),
      handle: async (event, value) => {
        const owner = ports.owner(event);
        const current = () => {
          if (owner.isDestroyed()) throw new Error("The application document is no longer active.");
        };
        current();
        const calendarRead =
          value !== null &&
          typeof value === "object" &&
          !Array.isArray(value) &&
          Object.keys(value).length === 1 &&
          Object.keys(value)[0] === "calendarRead" &&
          (value as { calendarRead?: unknown }).calendarRead === true;
        if (
          !calendarRead &&
          value !== undefined &&
          (!value || typeof value !== "object" || Array.isArray(value) || Object.keys(value).length)
        )
          throw new Error("Invalid inspection request.");
        if (calendarRead && !ports.checkCalendarReads)
          throw new Error("Calendar read checking is unavailable.");
        const abort = new AbortController();
        const detach = owner.onInvalidated(() => abort.abort());
        try {
          current();
          const lifetime = { signal: abort.signal, assertCurrent: current };
          const result = calendarRead
            ? await ports.checkCalendarReads!(lifetime)
            : await ports.inspect(lifetime);
          abort.signal.throwIfAborted();
          current();
          return result;
        } finally {
          detach();
          abort.abort();
        }
      },
    },
  };
}

export function registerComposioWatchInspection<Event>(
  ports: ComposioWatchInspectionPorts<Event> & {
    handle(channel: string, handler: (event: Event, value?: unknown) => Promise<unknown>): void;
  },
) {
  const handlers = createComposioWatchInspectionHandlers(ports);
  ports.handle("mcp:composioWatch:inspect", async (event, value) =>
    handlers["mcp:composioWatch:inspect"].handle(event, value),
  );
}
