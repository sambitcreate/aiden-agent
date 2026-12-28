import { COMPOSIO_SERVICE_SERVER_ID } from "../../../renderer/shared/composio-service.js";
import { mcpServerOffersTools } from "../../../renderer/shared/mcp-exposure.js";
import {
  withBotConnectorForegroundLifetime,
  withBotConnectorInventoryScope,
} from "../bot-connector-inventory-scope.js";
import { isComposioServiceServer } from "../composio-service-tool.js";
import type { ForegroundComposioSettingsClientPort } from "../foreground-composio-settings-client.js";
import type { McpServer } from "../types.js";
import { raceWithAbort } from "./connector-host-lifecycle.js";

export interface ComposioSettingsProbePorts<TRawResult> {
  configured(): Promise<McpServer | undefined>;
  withClient<T>(
    server: McpServer,
    signal: AbortSignal,
    action: (raw: ForegroundComposioSettingsClientPort) => Promise<T>,
  ): Promise<T>;
  publish(result: TRawResult, current: () => Promise<void>): Promise<void>;
  now?(): number;
  timeoutMs?: number;
}

export interface ComposioSettingsProbeRunContext {
  raw: ForegroundComposioSettingsClientPort;
  signal: AbortSignal;
  current(): Promise<void>;
  now(): number;
  timeoutMs: number;
}

/** Shared foreground Settings probe runner with 15-second deadline, allowance guard, and cancellation. */
export function createComposioSettingsProbe<TRawResult, TPublicResult>(options: {
  ports: ComposioSettingsProbePorts<TRawResult>;
  invalidDeadlineMessage: string;
  cancelledMessage: string;
  run(context: ComposioSettingsProbeRunContext): Promise<TRawResult>;
  toPublicResult(result: TRawResult): TPublicResult;
  onFailure(info: {
    checkedAt: number;
    lifetimeAborted: boolean;
    timedOut: boolean;
  }): TPublicResult;
}) {
  const { ports } = options;
  return async (lifetime: {
    signal: AbortSignal;
    assertCurrent(): void | Promise<void>;
  }): Promise<TPublicResult> => {
    const now = ports.now ?? Date.now;
    const checkedAt = now();
    const timeoutMs = ports.timeoutMs ?? 15_000;
    if (!Number.isSafeInteger(timeoutMs) || timeoutMs < 1 || timeoutMs > 15_000)
      throw new Error(options.invalidDeadlineMessage);
    const controller = new AbortController();
    const timeout = setTimeout(() => controller.abort(), timeoutMs);
    const signal = AbortSignal.any([controller.signal, lifetime.signal]);
    const current = async () => {
      signal.throwIfAborted();
      await lifetime.assertCurrent();
      signal.throwIfAborted();
      const server = await ports.configured();
      signal.throwIfAborted();
      if (
        !server ||
        server.id !== COMPOSIO_SERVICE_SERVER_ID ||
        !isComposioServiceServer(server) ||
        !server.enabled ||
        !mcpServerOffersTools(server) ||
        server.hiddenTools?.length
      )
        throw new Error("The existing Composio service allowance is unavailable.");
      await lifetime.assertCurrent();
      signal.throwIfAborted();
    };
    const work = withBotConnectorForegroundLifetime({ signal, assertCurrent: current }, () =>
      withBotConnectorInventoryScope(COMPOSIO_SERVICE_SERVER_ID, async () => {
        await current();
        const server = (await ports.configured())!;
        await current();
        return ports.withClient(server, signal, async (raw) => {
          const connectedCurrent = async () => {
            await current();
            await raw.assertCurrent();
            await current();
          };
          const result = await options.run({
            raw,
            signal,
            current: connectedCurrent,
            now,
            timeoutMs,
          });
          await connectedCurrent();
          await ports.publish(result, connectedCurrent);
          await connectedCurrent();
          return options.toPublicResult(result);
        });
      }),
    );
    try {
      return await raceWithAbort(work, signal, () => new Error(options.cancelledMessage));
    } catch {
      return options.onFailure({
        checkedAt,
        lifetimeAborted: lifetime.signal.aborted,
        timedOut: controller.signal.aborted,
      });
    } finally {
      clearTimeout(timeout);
      controller.abort();
    }
  };
}
