import type { TrustedIpcSenderPolicy } from "../trusted-ipc-core.js";

export type AnyInvokeChannel = string;

export type IpcInvokeHandler<TEvent = unknown> = (event: TEvent, ...args: unknown[]) => unknown;

export interface IpcCaptureScope<TListener> {
  capture(register: () => void): ReadonlyMap<string, TListener>;
  handle(
    channel: string,
    listener: TListener,
    registerUnderlying: (channel: string, listener: TListener) => void,
  ): void;
}

/**
 * Synchronous handler capture scope used when a lazy IPC registrar runs so its
 * `ipcMain.handle(channel, listener)` calls populate an isolated map instead of
 * re-registering channels that already have startup forwarders installed.
 */
export function createIpcCaptureScope<TListener>(): IpcCaptureScope<TListener> {
  let activeCapture: Map<string, TListener> | null = null;

  return {
    capture(register: () => void): ReadonlyMap<string, TListener> {
      const captured = new Map<string, TListener>();
      const previous = activeCapture;
      activeCapture = captured;
      try {
        register();
      } finally {
        activeCapture = previous;
      }
      return captured;
    },
    handle(
      channel: string,
      listener: TListener,
      registerUnderlying: (channel: string, listener: TListener) => void,
    ): void {
      if (activeCapture) {
        if (activeCapture.has(channel)) {
          throw new Error(`Duplicate IPC handler captured for channel "${channel}".`);
        }
        activeCapture.set(channel, listener);
        return;
      }
      registerUnderlying(channel, listener);
    },
  };
}

export interface LazyIpcGroup<TEvent = unknown> {
  readonly name: string;
  readonly channels: readonly AnyInvokeChannel[];
  readonly isLoaded: () => boolean;
  readonly isClosed: () => boolean;
  readonly close: () => void;
  readonly peekInFlight: () => Promise<unknown> | null;
  readonly load: () => Promise<ReadonlyMap<string, IpcInvokeHandler<TEvent>>>;
}

export function closeLazyIpcGroups(groups: Iterable<Pick<LazyIpcGroup, "close">>): void {
  for (const group of groups) {
    group.close();
  }
}

export async function settleInFlightLazyIpcGroups(
  groups: Iterable<Pick<LazyIpcGroup, "peekInFlight">>,
): Promise<void> {
  const pending: Promise<unknown>[] = [];
  for (const group of groups) {
    const inFlight = group.peekInFlight();
    if (inFlight) pending.push(inFlight);
  }
  if (pending.length > 0) {
    await Promise.allSettled(pending);
  }
}

export interface LazyIpcPorts<TEvent = unknown> {
  handle(channel: string, listener: IpcInvokeHandler<TEvent>): void;
  capture(register: () => void): ReadonlyMap<string, IpcInvokeHandler<TEvent>>;
  /**
   * Optional pre-load sender policy check. When a lazy group descriptor carries
   * `policies`, this runs BEFORE `load()` so untrusted senders cannot trigger
   * dynamic module imports or deferred service startup.
   */
  beforeLoad?: (
    channel: string,
    policy: TrustedIpcSenderPolicy,
    event: TEvent,
    args: readonly unknown[],
  ) => void;
}

export function assertCapturedChannelsMatch<TListener>(
  groupName: string,
  expected: readonly string[],
  captured: ReadonlyMap<string, TListener>,
): void {
  const expectedSet = new Set(expected);
  const missing = expected.filter((channel) => !captured.has(channel));
  const unexpected = [...captured.keys()].filter((channel) => !expectedSet.has(channel));
  if (missing.length > 0 || unexpected.length > 0) {
    const details = [
      missing.length > 0 ? `missing=[${missing.join(", ")}]` : "",
      unexpected.length > 0 ? `unexpected=[${unexpected.join(", ")}]` : "",
    ]
      .filter(Boolean)
      .join(" ");
    throw new Error(`Lazy IPC group "${groupName}" channel mismatch: ${details}`);
  }
}

export interface LazyIpcGroupDescriptor {
  readonly name: string;
  readonly channels: readonly AnyInvokeChannel[];
  readonly policies?: Readonly<Record<string, TrustedIpcSenderPolicy>>;
}

export type LazyIpcGroupArgs =
  | readonly [descriptor: LazyIpcGroupDescriptor, loadRegistrar: () => Promise<() => void>]
  | readonly [
      name: string,
      channels: readonly AnyInvokeChannel[],
      loadRegistrar: () => Promise<() => void>,
    ];

/**
 * Registers all `channels` synchronously via `ports.handle` while deferring
 * module `import()` evaluation until the first invoke of any channel in the group.
 */
export function createLazyIpcGroup<TEvent = unknown>(
  ports: LazyIpcPorts<TEvent>,
  ...args: LazyIpcGroupArgs
): LazyIpcGroup<TEvent> {
  const [name, channels, policies, loadRegistrar] =
    typeof args[0] === "string"
      ? [
          args[0],
          args[1] as readonly AnyInvokeChannel[],
          undefined,
          args[2] as () => Promise<() => void>,
        ]
      : [args[0].name, args[0].channels, args[0].policies, args[1] as () => Promise<() => void>];
  let resolved: ReadonlyMap<string, IpcInvokeHandler<TEvent>> | null = null;
  let inFlight: Promise<ReadonlyMap<string, IpcInvokeHandler<TEvent>>> | null = null;
  let closed = false;

  const closedError = () => new Error(`Lazy IPC group "${name}" is closed for shutdown.`);

  const load = (): Promise<ReadonlyMap<string, IpcInvokeHandler<TEvent>>> => {
    if (closed) return Promise.reject(closedError());
    if (resolved) return Promise.resolve(resolved);
    if (inFlight) return inFlight;
    const loading = Promise.resolve()
      .then(loadRegistrar)
      .then((register) => {
        if (closed) throw closedError();
        if (resolved) return resolved;
        const captured = ports.capture(register);
        assertCapturedChannelsMatch(name, channels, captured);
        if (closed) throw closedError();
        resolved = captured;
        return captured;
      })
      .finally(() => {
        if (inFlight === loading) {
          inFlight = null;
        }
      });
    inFlight = loading;
    return loading;
  };

  for (const channel of channels) {
    const policy = policies?.[channel];
    ports.handle(channel, async (event: TEvent, ...args: unknown[]) => {
      if (closed) throw closedError();
      if (!resolved && policy && ports.beforeLoad) {
        ports.beforeLoad(channel, policy, event, args);
      }
      const handlers = resolved ?? (await load());
      if (closed) throw closedError();
      const listener = handlers.get(channel);
      if (!listener) {
        throw new Error(`Lazy IPC group "${name}" has no handler for "${channel}".`);
      }
      return listener(event, ...args);
    });
  }

  return {
    name,
    channels,
    isLoaded: () => resolved !== null,
    isClosed: () => closed,
    close: () => {
      closed = true;
    },
    peekInFlight: () => inFlight,
    load,
  };
}
