/**
 * Typed ACP client connection over one agent process.
 *
 * Adapted from pi-antigravity-acp-provider src/acp/connection.ts @ 07e369b
 * (MIT), rewritten for ACP SDK 1.x. Every request races its deadline, the
 * caller's signal, and process exit, so no promise outlives the agent.
 */
import {
  client,
  methods,
  ndJsonStream,
  PROTOCOL_VERSION,
  type ClientConnection,
  type InitializeResponse,
  type LoadSessionResponse,
  type McpServer,
  type NewSessionResponse,
  type PromptRequest,
  type PromptResponse,
  type ReadTextFileRequest,
  type ReadTextFileResponse,
  type RequestPermissionRequest,
  type RequestPermissionResponse,
  type ResumeSessionResponse,
  type SessionNotification,
  type WriteTextFileRequest,
  type WriteTextFileResponse,
} from "@agentclientprotocol/sdk";

import { AcpHarnessError, abortError, errorMessage, extractStderrCrashCause } from "./errors.js";
import type { AcpProcess } from "./process.js";

export const INITIALIZE_TIMEOUT_MS = 60_000;
export const SESSION_TIMEOUT_MS = 120_000;

export interface AcpClientHandlers {
  onUpdate(notification: SessionNotification): void;
  onPermission(request: RequestPermissionRequest): Promise<RequestPermissionResponse>;
  readTextFile?(request: ReadTextFileRequest): Promise<ReadTextFileResponse>;
  writeTextFile?(request: WriteTextFileRequest): Promise<WriteTextFileResponse>;
}

export interface AcpClientCapabilityOptions {
  /** Advertise fs read/write so the agent's file tools go through Aiden. */
  fileSystem: boolean;
}

const NO_HANDLERS: AcpClientHandlers = {
  onUpdate() {},
  async onPermission() {
    return { outcome: { outcome: "cancelled" } };
  },
};

export class AcpConnection {
  private handlers: AcpClientHandlers;
  private readonly connection: ClientConnection;
  private readonly exitFailure: Promise<never>;
  /**
   * Callers waiting on the agent's exit. One subscriber on `exitFailure` fans
   * out to them, so a long-lived agent does not accumulate a reaction (and the
   * request closures it retains) for every request, prompt and cancel.
   */
  private readonly exitWaiters = new Set<(error: unknown) => void>();
  private exitError: unknown;
  private hasExitError = false;

  constructor(
    readonly process: AcpProcess,
    handlers: AcpClientHandlers = NO_HANDLERS,
    private readonly capabilities: AcpClientCapabilityOptions = { fileSystem: false },
  ) {
    this.handlers = handlers;
    const stream = ndJsonStream(process.output, process.input);
    const app = client()
      .onNotification(methods.client.session.update, ({ params }) => {
        try {
          this.handlers.onUpdate(params);
        } catch {
          // A rendering failure must never break the protocol stream.
        }
      })
      .onRequest(methods.client.session.requestPermission, ({ params }) =>
        this.handlers.onPermission(params),
      );
    // An unadvertised capability must not register a handler: the SDK answers
    // it with method-not-found (-32601), not an internal error from a refusing
    // stub.
    const readTextFile = this.handlers.readTextFile;
    if (this.capabilities.fileSystem && readTextFile) {
      app.onRequest(methods.client.fs.readTextFile, ({ params }) => readTextFile(params));
    }
    const writeTextFile = this.handlers.writeTextFile;
    if (this.capabilities.fileSystem && writeTextFile) {
      app.onRequest(methods.client.fs.writeTextFile, ({ params }) => writeTextFile(params));
    }
    this.connection = app.connect(stream);
    this.exitFailure = process.exited.then((exit) => {
      const detail = exit.signal ? `signal ${exit.signal}` : `code ${exit.code ?? "unknown"}`;
      const cause = extractStderrCrashCause(exit.stderrTail);
      const message = cause
        ? `The agent stopped unexpectedly (${detail}). ${cause}`
        : `The agent stopped unexpectedly (${detail}).`;
      throw new AcpHarnessError("process_exit", message);
    });
    this.exitFailure.catch((error: unknown) => {
      this.exitError = error;
      this.hasExitError = true;
      for (const waiter of [...this.exitWaiters]) waiter(error);
      this.exitWaiters.clear();
    });
  }

  /** Calls `onExit` if the agent exits; the returned function unsubscribes. */
  private onExitFailure(onExit: (error: unknown) => void): () => void {
    if (this.hasExitError) {
      onExit(this.exitError);
      return () => undefined;
    }
    this.exitWaiters.add(onExit);
    return () => this.exitWaiters.delete(onExit);
  }

  /** `operation`, or the agent's exit failure if it exits first. */
  private raceExit<T>(operation: Promise<T>): Promise<T> {
    return new Promise<T>((resolve, reject) => {
      const unsubscribe = this.onExitFailure(reject);
      operation.then(
        (value) => {
          unsubscribe();
          resolve(value);
        },
        (error: unknown) => {
          unsubscribe();
          reject(error);
        },
      );
    });
  }

  initialize(signal?: AbortSignal): Promise<InitializeResponse> {
    return this.request(
      () =>
        this.connection.agent.request(methods.agent.initialize, {
          protocolVersion: PROTOCOL_VERSION,
          clientCapabilities: {
            fs: {
              readTextFile: this.capabilities.fileSystem,
              writeTextFile: this.capabilities.fileSystem,
            },
            terminal: false,
          },
          clientInfo: { name: "aiden", title: "Aiden", version: "1" },
        }),
      INITIALIZE_TIMEOUT_MS,
      signal,
      "starting the agent",
    );
  }

  authenticate(
    methodId: string,
    signal?: AbortSignal,
    timeoutMs = SESSION_TIMEOUT_MS,
  ): Promise<unknown> {
    return this.request(
      () => this.connection.agent.request(methods.agent.authenticate, { methodId }),
      timeoutMs,
      signal,
      "signing in",
    );
  }

  newSession(
    cwd: string,
    mcpServers: McpServer[],
    signal?: AbortSignal,
  ): Promise<NewSessionResponse> {
    return this.request(
      () => this.connection.agent.request(methods.agent.session.new, { cwd, mcpServers }),
      SESSION_TIMEOUT_MS,
      signal,
      "starting a session",
    );
  }

  resumeSession(
    sessionId: string,
    cwd: string,
    mcpServers: McpServer[],
    signal?: AbortSignal,
  ): Promise<ResumeSessionResponse> {
    return this.request(
      () =>
        this.connection.agent.request(methods.agent.session.resume, {
          sessionId,
          cwd,
          mcpServers,
        }),
      SESSION_TIMEOUT_MS,
      signal,
      "resuming the session",
    );
  }

  loadSession(
    sessionId: string,
    cwd: string,
    mcpServers: McpServer[],
    signal?: AbortSignal,
  ): Promise<LoadSessionResponse> {
    return this.request(
      () =>
        this.connection.agent.request(methods.agent.session.load, {
          sessionId,
          cwd,
          mcpServers,
        }),
      SESSION_TIMEOUT_MS,
      signal,
      "loading the session",
    );
  }

  setConfigOption(
    sessionId: string,
    configId: string,
    value: string,
    signal?: AbortSignal,
  ): Promise<unknown> {
    return this.request(
      () =>
        this.connection.agent.request(methods.agent.session.setConfigOption, {
          sessionId,
          configId,
          value,
        }),
      SESSION_TIMEOUT_MS,
      signal,
      "changing a session setting",
    );
  }

  setMode(sessionId: string, modeId: string, signal?: AbortSignal): Promise<unknown> {
    return this.request(
      () => this.connection.agent.request(methods.agent.session.setMode, { sessionId, modeId }),
      SESSION_TIMEOUT_MS,
      signal,
      "changing the session mode",
    );
  }

  /** No deadline: a turn may legitimately run for a long time. */
  prompt(request: PromptRequest): Promise<PromptResponse> {
    return this.raceExit(
      this.connection.agent.request(methods.agent.session.prompt, request),
    ).catch((error: unknown) => this.preferExitError(error));
  }

  async cancel(sessionId: string): Promise<void> {
    if (!this.process.alive) return;
    await this.raceExit(
      this.connection.agent.notify(methods.agent.session.cancel, { sessionId }),
    ).catch(() => undefined);
  }

  logout(signal?: AbortSignal): Promise<unknown> {
    return this.request(
      () => this.connection.agent.request(methods.agent.logout, {}),
      SESSION_TIMEOUT_MS,
      signal,
      "signing out",
    );
  }

  close(): Promise<void> {
    return this.process.close();
  }

  /**
   * The SDK rejects in-flight requests as soon as stdout closes, usually a
   * moment before the exit event. Report the crash rather than the closed
   * stream when the process is on its way out.
   */
  private async preferExitError(error: unknown): Promise<never> {
    if (error instanceof AcpHarnessError) throw error;
    const exited = await Promise.race([
      this.exitFailure.then(
        () => undefined,
        (exit: unknown) => exit,
      ),
      new Promise<undefined>((resolve) => {
        const timer = setTimeout(() => resolve(undefined), 500);
        (timer as { unref?: () => void }).unref?.();
      }),
    ]);
    if (exited) throw exited;
    throw new AcpHarnessError("protocol", errorMessage(error), { cause: error });
  }

  private request<T>(
    operation: () => Promise<T>,
    timeoutMs: number,
    signal: AbortSignal | undefined,
    label: string,
  ): Promise<T> {
    if (signal?.aborted) return Promise.reject(abortError());
    return new Promise<T>((resolve, reject) => {
      let settled = false;
      let unsubscribeExit = () => {};
      const finish = (callback: () => void) => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        signal?.removeEventListener("abort", onAbort);
        unsubscribeExit();
        callback();
      };
      const timer = setTimeout(
        () =>
          finish(() => reject(new AcpHarnessError("timeout", `The agent took too long ${label}.`))),
        timeoutMs,
      );
      timer.unref?.();
      const onAbort = () => finish(() => reject(abortError()));
      signal?.addEventListener("abort", onAbort, { once: true });
      operation().then(
        (value) => finish(() => resolve(value)),
        (error: unknown) => {
          if (!this.process.alive || rpcCodeOf(error) === undefined) {
            void this.preferExitError(error).catch((exit: unknown) => finish(() => reject(exit)));
            return;
          }
          finish(() =>
            reject(
              error instanceof AcpHarnessError
                ? error
                : Object.assign(
                    new AcpHarnessError("protocol", errorMessage(error), { cause: error }),
                    {
                      rpcCode: rpcCodeOf(error),
                    },
                  ),
            ),
          );
        },
      );
      if (!settled)
        unsubscribeExit = this.onExitFailure((error: unknown) => finish(() => reject(error)));
    });
  }
}

function rpcCodeOf(error: unknown): number | undefined {
  const code = (error as { code?: unknown } | undefined)?.code;
  return typeof code === "number" ? code : undefined;
}

/** JSON-RPC code carried by a wrapped agent error. */
export function agentErrorCode(error: unknown): number | undefined {
  const own = (error as { rpcCode?: unknown } | undefined)?.rpcCode;
  if (typeof own === "number") return own;
  return rpcCodeOf((error as { cause?: unknown } | undefined)?.cause);
}
