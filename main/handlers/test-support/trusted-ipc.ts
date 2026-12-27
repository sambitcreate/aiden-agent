// Electron-free test helper that binds typed IPC handler factories through the
// REAL `createTrustedIpcRegistrar` using each group's live sender policies.

import {
  createTrustedIpcRegistrar,
  type IpcEndpointMap,
  type TrustedIpcSenderGuards,
} from "../../trusted-ipc-core.js";
import type { DefinedIpcGroup } from "../define-ipc-group.js";

export type TestIpcListener<TEvent = unknown> = (event: TEvent, ...args: unknown[]) => unknown;

type AnyTestHandlerSpec = {
  readonly decode?: (...raw: unknown[]) => readonly unknown[];
  readonly handle: (event: never, ...args: never[]) => unknown;
};

type TestHandlerEvent<THandlers extends Readonly<Record<string, AnyTestHandlerSpec>>> = [
  THandlers[keyof THandlers],
] extends [{ readonly handle: (event: infer TEvent, ...args: never[]) => unknown }]
  ? TEvent
  : unknown;

/**
 * Registers a typed group (or subset of a typed group's handlers) through the
 * live `createTrustedIpcRegistrar` using the group's real `policies` table.
 *
 * Defaults to accepting callers as the active main window so unit tests focused
 * on handler domain logic stay concise; tests exercising sender/overlay policy
 * boundaries pass explicit `guards`.
 */
export function bindTrustedIpcHandlersForTest<
  TEndpoints extends IpcEndpointMap,
  THandlers extends Readonly<Record<string, AnyTestHandlerSpec>>,
>(
  group: DefinedIpcGroup<TEndpoints>,
  handle: (channel: string, listener: TestIpcListener<TestHandlerEvent<THandlers>>) => void,
  handlers: THandlers &
    Readonly<Record<Exclude<keyof THandlers & string, keyof TEndpoints & string>, never>>,
  guards: TrustedIpcSenderGuards<TestHandlerEvent<THandlers>> = {
    assertMainWindow: () => undefined,
  },
): void {
  type TEvent = TestHandlerEvent<THandlers>;
  const registrar = createTrustedIpcRegistrar<TEvent>(handle, guards);
  const register = registrar.handle as (
    channel: string,
    spec: {
      readonly policy?: (typeof group.policies)[keyof typeof group.policies];
      readonly decode?: (...raw: unknown[]) => readonly unknown[];
      readonly handle: (event: TEvent, ...args: unknown[]) => unknown;
    },
  ) => void;

  for (const [channel, spec] of Object.entries(handlers)) {
    const policy = group.policies[channel as keyof TEndpoints & string];
    if (!policy) {
      throw new Error(`Channel "${channel}" is not declared in IPC group "${group.name}".`);
    }
    register(channel, {
      policy,
      decode: spec.decode,
      handle: spec.handle as (event: TEvent, ...args: unknown[]) => unknown,
    });
  }
}
