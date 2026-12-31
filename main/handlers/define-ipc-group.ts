// Compile-time exhaustive IPC group definitions and binder.
//
// Each group pairs a typed endpoint map with an exhaustive per-channel sender
// policy record. Binding a group with `bindTrustedIpcGroup` requires a handler
// for every channel in the group, requires an explicit argument decoder for
// every channel that accepts arguments, and enforces exact argument and return
// types at compile time.

import type {
  IpcEndpointMap,
  TrustedIpcHandlerSpec,
  TrustedIpcRegistrar,
  TrustedIpcSenderPolicy,
} from "../trusted-ipc-core.js";

export type GroupPolicies<TEndpoints extends IpcEndpointMap> = {
  readonly [K in keyof TEndpoints & string]: TrustedIpcSenderPolicy;
};

export interface DefinedIpcGroup<
  TEndpoints extends IpcEndpointMap = IpcEndpointMap,
  TName extends string = string,
> {
  readonly name: TName;
  readonly channels: readonly (keyof TEndpoints & string)[];
  readonly policies: GroupPolicies<TEndpoints>;
  /** Phantom carrier for endpoint types (never populated at runtime). */
  readonly _endpoints?: TEndpoints;
}

export type GroupHandlers<TEndpoints extends IpcEndpointMap, TEvent = unknown> = {
  readonly [K in keyof TEndpoints & string]: TrustedIpcHandlerSpec<
    TEndpoints[K]["args"],
    TEndpoints[K]["result"],
    TEvent
  >;
};

export function defineIpcGroup<TEndpoints extends IpcEndpointMap, TName extends string = string>(
  name: TName,
  policies: GroupPolicies<TEndpoints>,
): DefinedIpcGroup<TEndpoints, TName> {
  const channels = Object.keys(policies) as (keyof TEndpoints & string)[];
  return { name, channels, policies };
}

/**
 * Registers every channel in `group` through `registrar` with its declared
 * sender policy and compile-time verified decoder and handler.
 */
export function bindTrustedIpcGroup<TEndpoints extends IpcEndpointMap, TEvent = unknown>(
  group: DefinedIpcGroup<TEndpoints>,
  registrar: TrustedIpcRegistrar<TEvent>,
  handlers: GroupHandlers<TEndpoints, TEvent>,
): void {
  const register = registrar.handle as (
    channel: string,
    spec: {
      readonly policy?: TrustedIpcSenderPolicy;
      readonly decode?: (...raw: unknown[]) => readonly unknown[];
      readonly handle: (event: TEvent, ...args: unknown[]) => unknown;
    },
  ) => void;

  for (const channel of group.channels) {
    const spec = handlers[channel] as {
      readonly decode?: (...raw: unknown[]) => readonly unknown[];
      readonly handle: (event: TEvent, ...args: unknown[]) => unknown;
    };
    register(channel, {
      policy: group.policies[channel],
      decode: spec.decode,
      handle: spec.handle,
    });
  }
}

/**
 * Collects handlers registered via a dependency-injected `handle(channel, listener)`
 * registrar and adapts them into an exhaustive `GroupHandlers` map for
 * `bindTrustedIpcGroup`. Throws at registration time if any declared channel is
 * missing, duplicated, or outside `group.channels`.
 */
export function collectHandlersForGroup<TEndpoints extends IpcEndpointMap, TEvent = unknown>(
  group: DefinedIpcGroup<TEndpoints>,
  register: (
    handle: (channel: string, handler: (event: TEvent, ...args: unknown[]) => unknown) => void,
  ) => void,
): GroupHandlers<TEndpoints, TEvent> {
  const collected = new Map<string, (event: TEvent, ...args: unknown[]) => unknown>();
  const declared = new Set<string>(group.channels);

  register((channel, handler) => {
    if (!declared.has(channel)) {
      throw new Error(
        `IPC group "${group.name}" received unexpected channel "${channel}" outside its declared descriptor.`,
      );
    }
    if (collected.has(channel)) {
      throw new Error(`IPC group "${group.name}" registered channel "${channel}" more than once.`);
    }
    collected.set(channel, handler);
  });

  const missing = group.channels.filter((channel) => !collected.has(channel));
  if (missing.length > 0) {
    throw new Error(
      `IPC group "${group.name}" is missing handlers for declared channels: ${missing.join(", ")}`,
    );
  }

  const handlers: Record<string, unknown> = {};
  for (const channel of group.channels) {
    const handler = collected.get(channel)!;
    handlers[channel] = {
      decode: (...raw: unknown[]) => raw,
      handle: (event: TEvent, ...args: unknown[]) => handler(event, ...args),
    };
  }
  return handlers as GroupHandlers<TEndpoints, TEvent>;
}
