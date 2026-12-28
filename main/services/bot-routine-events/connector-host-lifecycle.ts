import {
  withBotConnectorCachedInventoryScope,
  withBotConnectorForegroundLifetime,
  withBotConnectorInventoryScope,
} from "../bot-connector-inventory-scope.js";
import type { BotRuntimeAuthorityAdmission } from "../bot-runtime-authority.js";
import type { McpServer } from "../types.js";
import { BotConnectorWatchError } from "./connector-service.js";
import type { BotConnectorSourceAdmission } from "./connector-source-admission.js";

/** Races an async operation against an AbortSignal and cleans up its abort listener. */
export async function raceWithAbort<T>(
  work: Promise<T>,
  signal: AbortSignal,
  onAbort?: () => unknown,
): Promise<T> {
  let listener!: () => void;
  const cancelled = new Promise<never>((_resolve, reject) => {
    listener = () => reject(onAbort ? onAbort() : signal.reason);
    signal.addEventListener("abort", listener, { once: true });
    if (signal.aborted) listener();
  });
  try {
    return await Promise.race([work, cancelled]);
  } finally {
    signal.removeEventListener("abort", listener);
  }
}

export interface ConnectorHostOperationContext {
  server: McpServer;
  held: BotConnectorSourceAdmission;
  combined: AbortSignal;
  current(): Promise<void>;
  foreground: boolean;
}

export interface RunConnectorHostOperationOptions<T> {
  botId: string;
  serverId: string;
  signal: AbortSignal;
  foreground?: () => Promise<void>;
  existing?: BotRuntimeAuthorityAdmission | BotConnectorSourceAdmission;
  missingAllowanceMessage?: string;
  server(serverId: string): Promise<McpServer>;
  preflight?(botId: string, server: McpServer, signal: AbortSignal): Promise<void>;
  admit(botId: string, serverId: string): Promise<BotConnectorSourceAdmission>;
  isPaused(botId: string): Promise<boolean>;
  execute(context: ConnectorHostOperationContext): Promise<T>;
}

/** Shared 15-second connector host lifecycle: pause guard, admission, scoping, and abort release. */
export async function runConnectorHostOperation<T>(
  options: RunConnectorHostOperationOptions<T>,
): Promise<T> {
  const operationSignal = AbortSignal.any([options.signal, AbortSignal.timeout(15_000)]);
  let admission: BotConnectorSourceAdmission | undefined;
  let released = false;
  const release = () => {
    if (admission && !released) {
      released = true;
      admission.release();
    }
  };
  const active = async () => {
    operationSignal.throwIfAborted();
    if (await options.isPaused(options.botId))
      throw new BotConnectorWatchError("unavailable", "This Bot is paused.");
    await options.foreground?.();
    operationSignal.throwIfAborted();
  };
  const run = async () => {
    await active();
    const server = await options.server(options.serverId);
    await active();
    if (options.preflight) {
      await options.preflight(options.botId, server, operationSignal);
      await active();
    }
    const { existing } = options;
    const held: BotConnectorSourceAdmission = existing
      ? "authority" in existing
        ? {
            selectedConnection: existing.authority.connections.find(
              (row) => row.sourceId === options.serverId,
            ),
            signal: existing.signal,
            revalidateBeforeEffect: () => existing.revalidateBeforeEffect(),
            release: () => {},
          }
        : existing
      : await options.admit(options.botId, options.serverId);
    if (existing && "authority" in existing && !held.selectedConnection)
      throw new BotConnectorWatchError(
        "unavailable",
        options.missingAllowanceMessage ??
          "This task has no current allowance for its accepted connection.",
      );
    if (!existing) admission = held;
    if (operationSignal.aborted) {
      release();
      operationSignal.throwIfAborted();
    }
    const combined = AbortSignal.any([operationSignal, held.signal]);
    try {
      const current = async () => {
        combined.throwIfAborted();
        await active();
        await options.server(options.serverId);
        if (options.preflight) await options.preflight(options.botId, server, combined);
        await held.revalidateBeforeEffect();
        await active();
        combined.throwIfAborted();
      };
      await current();
      return await options.execute({
        server,
        held,
        combined,
        current,
        foreground: Boolean(options.foreground),
      });
    } finally {
      release();
    }
  };
  const scoped = () =>
    options.foreground
      ? withBotConnectorForegroundLifetime({ signal: operationSignal, assertCurrent: active }, () =>
          withBotConnectorInventoryScope(options.serverId, run),
        )
      : withBotConnectorCachedInventoryScope(options.serverId, run);
  try {
    return await raceWithAbort(scoped(), operationSignal, () => {
      release();
      return operationSignal.reason;
    });
  } finally {
    release();
  }
}

/** Shared source-authorization wrapper that retains one validated lease through caller publication. */
export async function authorizeConnectorHost(options: {
  admit(): Promise<BotConnectorSourceAdmission>;
  validate(held: BotConnectorSourceAdmission, capture: (guard: () => void) => void): Promise<void>;
}): Promise<BotConnectorSourceAdmission> {
  const held = await options.admit();
  let current: (() => void) | undefined;
  const validate = async () => {
    await options.validate(held, (guard) => {
      current = guard;
    });
    held.signal.throwIfAborted();
  };
  try {
    await validate();
    return {
      ...held,
      assertCurrent: () => {
        held.signal.throwIfAborted();
        held.assertCurrent?.();
        current?.();
      },
      revalidateBeforeEffect: validate,
    };
  } catch (error) {
    held.release();
    throw error;
  }
}
