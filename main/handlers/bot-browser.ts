// A Bot's own browser for the desktop Bot panel.
//
// - `bots:browser:workspace(botId)` → `{ workspaceId }` of the Bot's browser,
//   or `null` for a Bot that is gone or has no home. The panel then reads and
//   drives it through the ordinary `browser:*` channels; asking for its state
//   from a window moves the Bot's browser into that window.

import { bindTrustedHandlers, singleArg } from "../trusted-ipc-core.js";
import type { BotBrowserEndpoints } from "./bot-lazy-groups.js";
import type { GroupHandlers } from "./define-ipc-group.js";

export const BOT_BROWSER_WORKSPACE_CHANNEL = "bots:browser:workspace";

const MAX_BOT_ID_CHARS = 160;

export interface BotBrowserHandlerPorts {
  /** The Bot's browser workspace, admitted to the browser service; `null` when the Bot is gone. */
  workspace(botId: string): Promise<string | null>;
}

export interface BotBrowserHandlerDependencies extends BotBrowserHandlerPorts {
  handle(channel: string, handler: (event: unknown, ...args: unknown[]) => unknown): void;
}

function botIdOf(value: unknown): string {
  if (
    typeof value !== "string" ||
    !value ||
    value.length > MAX_BOT_ID_CHARS ||
    !/^[A-Za-z0-9._:-]+$/u.test(value)
  ) {
    throw new Error("Invalid bot id.");
  }
  return value;
}

export function createBotBrowserHandlers<Event = unknown>(
  dependencies: BotBrowserHandlerPorts,
): GroupHandlers<BotBrowserEndpoints, Event> {
  return {
    [BOT_BROWSER_WORKSPACE_CHANNEL]: {
      decode: singleArg(botIdOf),
      handle: async (_event, botId) => {
        const workspaceId = await dependencies.workspace(botId);
        return workspaceId === null ? null : { workspaceId };
      },
    },
  };
}

export function registerBotBrowserHandlers(dependencies: BotBrowserHandlerDependencies): void {
  bindTrustedHandlers(dependencies.handle, createBotBrowserHandlers(dependencies));
}
