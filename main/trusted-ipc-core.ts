// Centralized, Electron-free trusted IPC registrar.
//
// Every channel registered through `createTrustedIpcRegistrar` runs an explicit
// sender policy check BEFORE payload decoding and BEFORE handler execution:
// - `"main-window"`: active main frame of the main window only.
// - `"main-or-bubble-overlay"`: active main frame of the main window, OR a
//   trusted Bot bubble overlay main frame scoped to its own display's heads.
// - `"overlay-only"`: trusted Bot bubble overlay main frame only.
//
// Any handler accepting payload arguments MUST provide an explicit `decode`
// function at compile time.

import {
  assertBotBubbleOverlayBotAccess,
  BOT_BUBBLE_OVERLAY_BOT_ARGUMENT,
  type BotBubbleOverlayAccess,
} from "./windows/bot-bubbles-overlay-access.js";

export type TrustedIpcSenderPolicy = "main-window" | "main-or-bubble-overlay" | "overlay-only";

export interface TrustedIpcSenderGuards<TEvent = unknown> {
  /** Validates that `event` came from the active main frame of the main window. Throws on failure. */
  assertMainWindow(event: TEvent): void;
  /** Bubble-overlay access policy for `main-or-bubble-overlay` and `overlay-only` channels. */
  bubbleOverlay?: BotBubbleOverlayAccess<TEvent>;
}

export interface IpcEndpointSpec<
  TArgs extends readonly unknown[] = readonly unknown[],
  TResult = unknown,
  TPolicy extends TrustedIpcSenderPolicy = TrustedIpcSenderPolicy,
> {
  readonly args: TArgs;
  readonly result: TResult;
  readonly policy?: TPolicy;
}

export type IpcEndpointMap = Record<
  string,
  IpcEndpointSpec<readonly unknown[], unknown, TrustedIpcSenderPolicy>
>;

/**
 * Compile-time mandatory decoder contract:
 * - Zero-argument endpoints (`args: readonly []`) may omit `decode` (or provide one to reject unexpected args).
 * - Non-empty argument tuples (`args: readonly [T1, ...]`) MUST provide `decode`.
 */
export type TrustedIpcHandlerSpec<
  TArgs extends readonly unknown[],
  TResult,
  TEvent = unknown,
> = TArgs extends readonly []
  ? {
      readonly decode?: (...raw: unknown[]) => readonly [];
      readonly handle: (event: TEvent) => TResult | Promise<TResult>;
    }
  : {
      readonly decode: (...raw: unknown[]) => TArgs;
      readonly handle: (event: TEvent, ...args: TArgs) => TResult | Promise<TResult>;
    };

export type TrustedIpcHandleRegistration<
  TArgs extends readonly unknown[],
  TResult,
  TEvent = unknown,
> = TrustedIpcHandlerSpec<TArgs, TResult, TEvent> & {
  readonly policy?: TrustedIpcSenderPolicy;
};

export interface TrustedIpcRegistrar<TEvent = unknown> {
  handle<TArgs extends readonly [unknown, ...unknown[]], TResult>(
    channel: string,
    spec: {
      readonly policy?: TrustedIpcSenderPolicy;
      readonly decode: (...raw: unknown[]) => TArgs;
      readonly handle: (event: TEvent, ...args: NoInfer<TArgs>) => TResult | Promise<TResult>;
    },
  ): void;
  handle<TResult>(
    channel: string,
    spec: {
      readonly policy?: TrustedIpcSenderPolicy;
      readonly decode?: (...raw: unknown[]) => readonly [];
      readonly handle: (event: TEvent) => TResult | Promise<TResult>;
    },
  ): void;
}

/** Decoder helper for single-argument channels. */
export function singleArg<T>(parse: (raw: unknown) => T): (raw?: unknown) => [T] {
  return (raw) => [parse(raw)];
}

/** Decoder helper for two-argument tuple channels. */
export function tupleArgs<T1, T2>(
  parse1: (raw: unknown) => T1,
  parse2: (raw: unknown) => T2,
): (raw1?: unknown, raw2?: unknown) => [T1, T2] {
  return (raw1, raw2) => [parse1(raw1), parse2(raw2)];
}

/** Decoder helper for three-argument tuple channels. */
export function tripleArgs<T1, T2, T3>(
  parse1: (raw: unknown) => T1,
  parse2: (raw: unknown) => T2,
  parse3: (raw: unknown) => T3,
): (raw1?: unknown, raw2?: unknown, raw3?: unknown) => [T1, T2, T3] {
  return (raw1, raw2, raw3) => [parse1(raw1), parse2(raw2), parse3(raw3)];
}

/** Decoder helper for zero-argument channels that reject unexpected extra arguments. */
export function rejectExtraArgs(message: string): (...raw: unknown[]) => [] {
  return (...raw) => {
    if (raw.length > 0) throw new Error(message);
    return [];
  };
}

function assertSenderAllowed<TEvent>(
  channel: string,
  policy: TrustedIpcSenderPolicy,
  guards: TrustedIpcSenderGuards<TEvent>,
  event: TEvent,
  rawArgs: readonly unknown[],
): { filterBotListForOverlay: boolean } {
  const overlay = guards.bubbleOverlay;
  const fromOverlay = overlay ? overlay.isOverlayEvent(event) : false;

  if (policy === "overlay-only") {
    if (!overlay || !fromOverlay) {
      throw new Error("Untrusted Bot bubble sender.");
    }
    if (!overlay.isTrustedOverlayEvent(event)) {
      throw new Error("Invalid Bot bubble sender.");
    }
    return { filterBotListForOverlay: false };
  }

  if (policy === "main-or-bubble-overlay") {
    if (fromOverlay && overlay) {
      // Letting go of a live feed stays safe even if its head just closed.
      if (channel === "bots:live:unsubscribe") {
        return { filterBotListForOverlay: false };
      }
      if (!overlay.isTrustedOverlayEvent(event)) {
        throw new Error("Invalid Bot bubble sender.");
      }
      if (channel === "bots:list") {
        return { filterBotListForOverlay: true };
      }
      if (Object.prototype.hasOwnProperty.call(BOT_BUBBLE_OVERLAY_BOT_ARGUMENT, channel)) {
        assertBotBubbleOverlayBotAccess(overlay, event, channel, rawArgs);
      }
      return { filterBotListForOverlay: false };
    }
    // Non-overlay senders MUST still pass active main-window validation.
    guards.assertMainWindow(event);
    return { filterBotListForOverlay: false };
  }

  // Default `"main-window"` policy: never reachable from a bubble overlay or untrusted frame.
  if (fromOverlay) {
    throw new Error("A bubble can't do that.");
  }
  guards.assertMainWindow(event);
  return { filterBotListForOverlay: false };
}

/**
 * Wraps an underlying `handle` registrar so every registered channel validates
 * its sender policy BEFORE payload decoding and BEFORE handler execution.
 */
export function createTrustedIpcRegistrar<TEvent = unknown>(
  registerRaw: (channel: string, listener: (event: TEvent, ...args: unknown[]) => unknown) => void,
  guards: TrustedIpcSenderGuards<TEvent>,
): TrustedIpcRegistrar<TEvent> {
  const handle = (
    channel: string,
    spec: {
      readonly policy?: TrustedIpcSenderPolicy;
      readonly decode?: (...raw: unknown[]) => readonly unknown[];
      readonly handle: (event: TEvent, ...args: unknown[]) => unknown;
    },
  ): void => {
    const policy: TrustedIpcSenderPolicy = spec.policy ?? "main-window";
    registerRaw(channel, async (event: TEvent, ...rawArgs: unknown[]) => {
      const { filterBotListForOverlay } = assertSenderAllowed(
        channel,
        policy,
        guards,
        event,
        rawArgs,
      );
      const decodedArgs = spec.decode ? spec.decode(...rawArgs) : [];
      const result = await spec.handle(event, ...decodedArgs);
      if (filterBotListForOverlay && guards.bubbleOverlay) {
        const heads = guards.bubbleOverlay.bubbledBotIds(event);
        return Array.isArray(result)
          ? result.filter(
              (bot: { id?: unknown }) => typeof bot?.id === "string" && heads.has(bot.id),
            )
          : result;
      }
      return result;
    });
  };

  return { handle } as TrustedIpcRegistrar<TEvent>;
}

/**
 * Adapts a typed handler record onto an injected `handle` port for Electron-free
 * unit tests that invoke handler modules directly without a window runtime.
 */
export function bindTrustedHandlers<TEvent = unknown>(
  register: (
    channel: string,
    listener: (event: TEvent, ...args: unknown[]) => Promise<unknown>,
  ) => void,
  handlers: Readonly<
    Record<
      string,
      {
        readonly decode?: (...raw: unknown[]) => readonly unknown[];
        readonly handle: (event: TEvent, ...args: never[]) => unknown;
      }
    >
  >,
): void {
  for (const [channel, spec] of Object.entries(handlers)) {
    register(channel, async (event: TEvent, ...rawArgs: unknown[]) => {
      const decodedArgs = spec.decode ? spec.decode(...rawArgs) : [];
      return await (spec.handle as (event: TEvent, ...args: unknown[]) => unknown)(
        event,
        ...decodedArgs,
      );
    });
  }
}
