/**
 * `web_fetch` settings IPC: reading web pages, and extract mode with its
 * extraction model's account ID. Keys are managed through the Web Search
 * key-pool channels; nothing here accepts or returns key material.
 * Dependencies are injected so the channels can be registered and invoked in
 * tests without Electron.
 */

import {
  normalizeWebExtractAccountId,
  type WebFetchRendererSnapshot,
  type WebFetchSettingsV1,
} from "../../renderer/shared/web-fetch-settings.js";
import type { GroupHandlers } from "./define-ipc-group.js";
import type { WebFetchEndpoints } from "./core-lazy-groups.js";
import { noArgs, singleArg } from "../trusted-ipc-core.js";

export const WEB_FETCH_CHANNELS = Object.freeze([
  "webSearch:pages:get",
  "webSearch:pages:setEnabled",
  "webSearch:pages:setExtractEnabled",
  "webSearch:pages:setExtractAccountId",
] as const);

export interface WebFetchHandlerDependencies<Event> {
  readonly handle: (
    channel: string,
    handler: (event: Event, ...args: unknown[]) => unknown,
  ) => void;
  /** Returns a liveness check for the sender document; throws for a foreign sender. */
  readonly owner: (event: Event) => { isDestroyed(): boolean };
  readonly snapshot: () => Promise<WebFetchRendererSnapshot>;
  readonly update: (
    mutation: (current: WebFetchSettingsV1) => WebFetchSettingsV1,
    isCurrent: () => boolean,
  ) => Promise<unknown>;
}

const INACTIVE = "The renderer document is no longer active.";

export function createWebFetchHandlers<Event>(
  dependencies: Omit<WebFetchHandlerDependencies<Event>, "handle">,
): GroupHandlers<WebFetchEndpoints, Event> {
  const live = (event: Event) => {
    const owner = dependencies.owner(event);
    if (owner.isDestroyed()) throw new Error(INACTIVE);
    return owner;
  };
  const snapshotFor = async (owner: { isDestroyed(): boolean }) => {
    const snapshot = await dependencies.snapshot();
    if (owner.isDestroyed()) throw new Error(INACTIVE);
    return snapshot;
  };
  const change = async (
    event: Event,
    mutation: (current: WebFetchSettingsV1) => WebFetchSettingsV1,
  ) => {
    const owner = live(event);
    await dependencies.update(mutation, () => !owner.isDestroyed());
    return snapshotFor(owner);
  };

  return {
    "webSearch:pages:get": {
      decode: noArgs,
      handle: (event) => snapshotFor(live(event)),
    },
    "webSearch:pages:setEnabled": {
      decode: singleArg((enabled) => {
        if (typeof enabled !== "boolean") throw new Error("Reading web pages must be on or off.");
        return enabled;
      }),
      handle: (event, enabled) => change(event, (current) => ({ ...current, enabled })),
    },
    "webSearch:pages:setExtractEnabled": {
      decode: singleArg((enabled) => {
        if (typeof enabled !== "boolean") throw new Error("Extract mode must be on or off.");
        return enabled;
      }),
      handle: async (event, enabled) => {
        live(event);
        // Turning it on needs a working model; turning it off never does.
        if (enabled && !(await dependencies.snapshot()).extract.ready) {
          throw new Error(
            "Add the Cloudflare account ID and at least one API key before turning on extract mode.",
          );
        }
        return change(event, (current) => ({
          ...current,
          extract: { ...current.extract, enabled },
        }));
      },
    },
    "webSearch:pages:setExtractAccountId": {
      decode: singleArg((value) => value),
      handle: (event, value) => {
        if (value !== null && typeof value !== "string")
          throw new Error("The account ID must be text.");
        const trimmed = typeof value === "string" ? value.trim() : "";
        const accountId = trimmed ? normalizeWebExtractAccountId(trimmed) : undefined;
        if (trimmed && accountId === undefined) {
          throw new Error("A Cloudflare account ID is 32 letters and digits (0-9, a-f).");
        }
        return change(event, (current) => {
          const { accountId: _previous, ...extract } = current.extract;
          return {
            ...current,
            extract: accountId === undefined ? extract : { ...extract, accountId },
          };
        });
      },
    },
  };
}

export function registerWebFetchHandlers<Event>(
  dependencies: WebFetchHandlerDependencies<Event>,
): void {
  const handlers = createWebFetchHandlers(dependencies);
  for (const [channel, def] of Object.entries(handlers) as Array<
    [
      keyof WebFetchEndpoints,
      {
        decode: (...raw: unknown[]) => readonly unknown[];
        handle: (event: Event, ...args: never[]) => unknown;
      },
    ]
  >) {
    dependencies.handle(channel, (event, ...raw) => {
      const decoded = def.decode(...raw);
      return (def.handle as (event: Event, ...args: unknown[]) => unknown)(event, ...decoded);
    });
  }
}
