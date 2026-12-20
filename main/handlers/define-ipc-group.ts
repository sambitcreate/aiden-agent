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
