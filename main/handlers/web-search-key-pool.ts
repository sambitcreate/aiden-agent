/**
 * Web Search API-key pool IPC.
 *
 * Every channel returns only the redacted pool projection: opaque entry IDs,
 * labels, order, strategy, and cooldown state. Key material is write-only.
 * Dependencies are injected so the channel surface can be registered and
 * invoked in tests without Electron.
 */

import type { WebSearchCredentialAccess } from "../services/web-search-credential-core.js";
import {
  isWebSearchKeyPoolEntryId,
  webSearchKeyPoolRendererState,
  webSearchKeyPoolSupported,
  type WebSearchKeyPoolDocument,
  type WebSearchKeyPoolRendererState,
  type WebSearchKeyPoolTracker,
} from "../services/web-search-key-pool-core.js";
import {
  isWebSearchProviderId,
  type BoundedNonSecretProviderConfig,
  type WebSearchProviderId,
} from "../services/web-search-provider-registry-core.js";
import type { WebKeyPoolId } from "../../renderer/shared/web-search-key-pool.js";
import type { GroupHandlers } from "./define-ipc-group.js";
import type { WebSearchKeyPoolEndpoints } from "./core-lazy-groups.js";
import { singleArg, tripleArgs, tupleArgs } from "../trusted-ipc-core.js";

export const WEB_SEARCH_KEY_POOL_CHANNELS = Object.freeze([
  "webSearch:keyPool:get",
  "webSearch:keyPool:add",
  "webSearch:keyPool:remove",
  "webSearch:keyPool:reorder",
  "webSearch:keyPool:setStrategy",
  "webSearch:keyPool:resetCooldown",
] as const);

export interface WebSearchKeyPoolHandlerDependencies<Event> {
  readonly handle: (
    channel: string,
    handler: (event: Event, ...args: unknown[]) => unknown,
  ) => void;
  readonly credentials: WebSearchCredentialAccess;
  readonly tracker: WebSearchKeyPoolTracker;
  readonly providerConfig: (
    providerId: WebSearchProviderId,
  ) => Promise<BoundedNonSecretProviderConfig | undefined>;
  /** Returns a liveness check for the sender document; throws for a foreign sender. */
  readonly owner: (event: Event) => { isDestroyed(): boolean };
  /** Throws while a rollout fence forbids credential changes for this pool. */
  readonly assertMutationAllowed: (providerId: WebKeyPoolId) => void;
}

const INACTIVE = "The renderer document is no longer active.";

export function createWebSearchKeyPoolHandlers<Event>(
  dependencies: Omit<WebSearchKeyPoolHandlerDependencies<Event>, "handle">,
): GroupHandlers<WebSearchKeyPoolEndpoints, Event> {
  const { credentials, tracker } = dependencies;

  const resolve = async (event: Event, providerId: unknown) => {
    const owner = dependencies.owner(event);
    if (owner.isDestroyed()) throw new Error(INACTIVE);
    if (!webSearchKeyPoolSupported(providerId)) {
      throw new Error("This Web Search provider does not support multiple API keys.");
    }
    // Only a search provider has endpoint configuration; the extraction
    // credential is bound to its fixed API origin.
    const reference = credentials.reference(
      providerId,
      isWebSearchProviderId(providerId) ? await dependencies.providerConfig(providerId) : undefined,
    );
    return { owner, providerId, reference, isCurrent: () => !owner.isDestroyed() };
  };

  const project = (
    providerId: Parameters<typeof webSearchKeyPoolRendererState>[0],
    document: WebSearchKeyPoolDocument,
    owner: { isDestroyed(): boolean },
  ): WebSearchKeyPoolRendererState => {
    if (owner.isDestroyed()) throw new Error(INACTIVE);
    // Removed entries must not leave cooldown state behind for a reused ID.
    tracker.retain(
      providerId,
      document.entries.map((entry) => entry.id),
    );
    return webSearchKeyPoolRendererState(providerId, document, tracker);
  };

  const runMutation = async (
    event: Event,
    providerId: unknown,
    run: (context: Awaited<ReturnType<typeof resolve>>) => Promise<WebSearchKeyPoolDocument>,
  ) => {
    const context = await resolve(event, providerId);
    dependencies.assertMutationAllowed(context.providerId);
    const document = await run(context);
    return project(context.providerId, document, context.owner);
  };

  return {
    "webSearch:keyPool:get": {
      decode: singleArg((providerId) => providerId),
      handle: async (event, providerId) => {
        const context = await resolve(event, providerId);
        return project(
          context.providerId,
          await credentials.listPool(context.reference),
          context.owner,
        );
      },
    },
    "webSearch:keyPool:add": {
      decode: tripleArgs(
        (providerId) => providerId,
        (secret) => secret,
        (label) => label,
      ),
      handle: (event, providerId, secret, label) =>
        runMutation(event, providerId, (context) =>
          credentials.addPoolKey(context.reference, secret, label, context.isCurrent),
        ),
    },
    "webSearch:keyPool:remove": {
      decode: tupleArgs(
        (providerId) => providerId,
        (entryId) => entryId,
      ),
      handle: (event, providerId, entryId) =>
        runMutation(event, providerId, async (context) => {
          const document = await credentials.removePoolKey(
            context.reference,
            entryId,
            context.isCurrent,
          );
          if (isWebSearchKeyPoolEntryId(entryId)) tracker.clear(context.providerId, entryId);
          return document;
        }),
    },
    "webSearch:keyPool:reorder": {
      decode: tupleArgs(
        (providerId) => providerId,
        (orderedIds) => orderedIds,
      ),
      handle: (event, providerId, orderedIds) =>
        runMutation(event, providerId, (context) =>
          credentials.reorderPool(context.reference, orderedIds, context.isCurrent),
        ),
    },
    "webSearch:keyPool:setStrategy": {
      decode: tupleArgs(
        (providerId) => providerId,
        (strategy) => strategy,
      ),
      handle: (event, providerId, strategy) =>
        runMutation(event, providerId, (context) =>
          credentials.setPoolStrategy(context.reference, strategy, context.isCurrent),
        ),
    },
    "webSearch:keyPool:resetCooldown": {
      decode: tupleArgs(
        (providerId) => providerId,
        (entryId) => entryId,
      ),
      handle: (event, providerId, entryId) =>
        runMutation(event, providerId, async (context) => {
          if (!isWebSearchKeyPoolEntryId(entryId)) throw new Error("Invalid Web Search key entry.");
          tracker.clear(context.providerId, entryId);
          return credentials.listPool(context.reference);
        }),
    },
  };
}

export function registerWebSearchKeyPoolHandlers<Event>(
  dependencies: WebSearchKeyPoolHandlerDependencies<Event>,
): void {
  const handlers = createWebSearchKeyPoolHandlers(dependencies);
  for (const [channel, def] of Object.entries(handlers) as Array<
    [
      keyof WebSearchKeyPoolEndpoints,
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
