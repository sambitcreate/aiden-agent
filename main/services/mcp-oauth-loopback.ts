// Short-lived loopback listener that receives OAuth authorization codes
// (RFC 8252 native-app flow). Multiple concurrent sign-ins share one fixed
// redirect port and multiplex incoming `GET /callback` requests by `state`.
// The listener binds both IPv4 and IPv6 loopback (`127.0.0.1` and `::1`) so a
// `localhost` redirect reaches Aiden whichever family the resolver picks.
//
// The browser tab that delivered the code is answered only once the sign-in
// has an outcome (`finish`), so it never says "Connected" before the code
// exchange worked. A callback that carries an OAuth error is answered with a
// failure page at once.

import * as http from "node:http";
import type * as net from "node:net";
import { registerListeningPort } from "./loopback-ports.js";

/** Outcome shown in the browser tab after the redirect. */
export type McpOAuthCallbackPage =
  | { ok: true }
  | { ok: false; message: string }
  | { ok: "completed-elsewhere" };

export interface McpOAuthLoopback {
  /** The redirect URI it receives on (with the bound port when `port` was 0). */
  readonly redirectUri: string;
  waitForCode(): Promise<string>;
  /** Answer the browser tab that delivered the code. Only the first answer counts. */
  finish(page: McpOAuthCallbackPage): void;
  /**
   * Release this sign-in attempt. A browser tab still waiting for an answer
   * gets a failure page, and the shared listener closes once the last active
   * attempt finishes, times out, or cancels. Safe to call more than once.
   */
  close(): void;
}

export interface McpOAuthLoopbackOptions {
  /** 0 binds any free port (tests); the redirect URI then names the bound one. */
  port: number;
  redirectUri: string;
  /** Names the sign-in for diagnostics. */
  label: string;
  timeoutMs: number;
  authorization: {
    readonly state: string;
    callback(url: URL): { code: string } | { error: Error };
  };
  /** Aborting rejects the pending code and releases this attempt at once. */
  signal?: AbortSignal;
  host?: string;
  /** Browser page for an outcome; defaults to Aiden's page. */
  renderPage?: (page: McpOAuthCallbackPage) => string;
}

interface LoopbackAttempt {
  readonly label: string;
  readonly state: string;
  readonly authorization: McpOAuthLoopbackOptions["authorization"];
  readonly render: (page: McpOAuthCallbackPage) => string;
  /** True once a callback for this attempt delivered a code or an OAuth error. */
  delivered: boolean;
  /** Outcome kept for a late callback after this attempt ended without one. */
  finalPage?: McpOAuthCallbackPage;
  deliver(url: URL, res: http.ServerResponse): boolean;
  fail(error: Error): void;
  close(): void;
}

interface RetiredLoopbackAttempt {
  readonly attempt: LoopbackAttempt;
  readonly render: (page: McpOAuthCallbackPage) => string;
  page: McpOAuthCallbackPage;
}

interface SharedLoopbackListener {
  readonly key: string | undefined;
  readonly servers: http.Server[];
  readonly attempts: Set<LoopbackAttempt>;
  readonly attemptsByState: Map<string, LoopbackAttempt>;
  readonly retiredByState: Map<string, RetiredLoopbackAttempt>;
  readonly ready: Promise<number>;
  listening: boolean;
  closed: boolean;
  boundPort: number;
  unregisterPort?: () => void;
  releaseAttempt(attempt: LoopbackAttempt): void;
  updateRetiredPage(attempt: LoopbackAttempt, page: McpOAuthCallbackPage): void;
}

/** Bound on how many finished states are remembered for a late callback. */
const MAX_RETIRED_ATTEMPTS = 32;

/** Reference-counted shared listeners keyed by `<bindHost>:<port>` for fixed ports. */
const sharedListeners = new Map<string, SharedLoopbackListener>();

function canonicalBindHost(host: string): string {
  const normalized = host.trim().toLowerCase();
  return normalized === "localhost" ? "127.0.0.1" : normalized;
}

export function mcpOAuthLoopbackHolder(port: number, host = "127.0.0.1"): string | undefined {
  const listener = sharedListeners.get(`${canonicalBindHost(host)}:${port}`);
  if (!listener) return undefined;
  for (const attempt of listener.attempts) {
    return attempt.label;
  }
  return undefined;
}

function abortReason(signal: AbortSignal): Error {
  return signal.reason instanceof Error ? signal.reason : new Error("Sign-in was cancelled.");
}

function escapeHtml(value: string): string {
  return value.replace(/[&<>"']/gu, (char) => `&#${char.charCodeAt(0)};`);
}

const UNFINISHED = "Sign-in did not finish. Return to Aiden Agent to see what happened.";
const INVALID_CALLBACK = "Invalid OAuth callback. Return to the sign-in window and try again.";

/** Aiden's browser page after the OAuth redirect. */
export function mcpOAuthCallbackPageHtml(page: McpOAuthCallbackPage): string {
  const title =
    page.ok === true
      ? "Connected"
      : page.ok === "completed-elsewhere"
        ? "Signed in"
        : "Sign-in failed";
  const detail =
    page.ok === true
      ? "You can return to Aiden Agent and close this tab."
      : page.ok === "completed-elsewhere"
        ? "Sign-in completed in another window. You can close this tab."
        : `${page.message} You can close this tab and try again from Aiden Agent.`;
  return `<!doctype html><html><head><meta charset="utf-8"><meta name="color-scheme" content="light dark"><title>Aiden Agent</title>
<style>:root{color-scheme:light dark;--surface-background:#f6f7f9;--text-primary:#3d3f41;--text-secondary:#535862}
@media (prefers-color-scheme:dark){:root{--surface-background:#181b21;--text-primary:#d1d4da;--text-secondary:#9aa3ae}}
body{font-family:-apple-system,BlinkMacSystemFont,"SF Pro Text","Helvetica Neue",system-ui,sans-serif;background:var(--surface-background);color:var(--text-primary);display:flex;
align-items:center;justify-content:center;height:100vh;margin:0}div{text-align:center;max-width:32rem;padding:0 1.5rem}
h1{font-size:17px;font-weight:600;margin:0 0 6px}p{font-size:13px;color:var(--text-secondary);margin:0}</style></head>
<body><div><h1>${title}</h1><p>${escapeHtml(detail)}</p></div></body></html>`;
}

function isAllowedLoopbackHostHeader(hostHeader: string | undefined, boundPort: number): boolean {
  if (typeof hostHeader !== "string") return false;
  const normalized = hostHeader.trim().toLowerCase();
  return (
    normalized === `127.0.0.1:${boundPort}` ||
    normalized === `localhost:${boundPort}` ||
    normalized === `[::1]:${boundPort}`
  );
}

function answerText(res: http.ServerResponse, status: number, body: string): void {
  res.writeHead(status, {
    "content-type": "text/plain; charset=utf-8",
    "cache-control": "no-store",
    connection: "close",
  });
  res.end(body);
}

function answerPage(
  res: http.ServerResponse,
  render: (page: McpOAuthCallbackPage) => string,
  page: McpOAuthCallbackPage,
): void {
  res.writeHead(200, {
    "content-type": "text/html; charset=utf-8",
    "cache-control": "no-store",
    connection: "close",
  });
  res.end(render(page));
}

/** The loopback families a bind host listens on. */
function loopbackBindHosts(bindHost: string): string[] {
  return bindHost === "127.0.0.1" || bindHost === "localhost" ? ["127.0.0.1", "::1"] : [bindHost];
}

function createSharedLoopbackListener(
  port: number,
  bindHost: string,
  key: string | undefined,
): SharedLoopbackListener {
  let resolveReady!: (boundPort: number) => void;
  let rejectReady!: (error: Error) => void;
  const ready = new Promise<number>((resolve, reject) => {
    resolveReady = resolve;
    rejectReady = reject;
  });
  void ready.catch(() => undefined);

  const listener: SharedLoopbackListener = {
    key,
    servers: [],
    attempts: new Set(),
    attemptsByState: new Map(),
    retiredByState: new Map(),
    ready,
    listening: false,
    closed: false,
    boundPort: port,
    releaseAttempt(attempt) {
      this.attempts.delete(attempt);
      if (this.attemptsByState.get(attempt.state) === attempt) {
        this.attemptsByState.delete(attempt.state);
        if (!attempt.delivered) {
          this.retiredByState.delete(attempt.state);
          this.retiredByState.set(attempt.state, {
            attempt,
            render: attempt.render,
            page: attempt.finalPage ?? { ok: false, message: UNFINISHED },
          });
          while (this.retiredByState.size > MAX_RETIRED_ATTEMPTS) {
            const oldest = this.retiredByState.keys().next().value;
            if (oldest === undefined) break;
            this.retiredByState.delete(oldest);
          }
        }
      }
      if (this.attempts.size === 0) shutdown();
    },
    updateRetiredPage(attempt, page) {
      const retired = this.retiredByState.get(attempt.state);
      if (retired?.attempt === attempt) retired.page = page;
    },
  };

  const shutdown = (): void => {
    if (listener.closed) return;
    listener.closed = true;
    if (key !== undefined && sharedListeners.get(key) === listener) {
      sharedListeners.delete(key);
    }
    listener.unregisterPort?.();
    listener.unregisterPort = undefined;
    for (const server of listener.servers) {
      if (!server.listening) continue;
      // Stop listening now (the port is free at once); a tab still being
      // answered gets its page before its connection closes.
      server.close();
      server.closeIdleConnections?.();
      setTimeout(() => server.closeAllConnections?.(), 1_000).unref?.();
    }
  };

  const handleRequest = (req: http.IncomingMessage, res: http.ServerResponse): void => {
    const rawHost = req.headers.host;
    if (!isAllowedLoopbackHostHeader(rawHost, listener.boundPort)) {
      answerText(res, 403, "Forbidden");
      return;
    }
    const rawTarget = req.url;
    if (typeof rawTarget !== "string" || !rawTarget.startsWith("/") || rawTarget.startsWith("//")) {
      answerText(res, 400, "Bad Request");
      return;
    }
    let url: URL;
    try {
      url = new URL(rawTarget, `http://${rawHost!.trim().toLowerCase()}`);
    } catch {
      answerText(res, 400, "Bad Request");
      return;
    }
    if (req.method !== "GET" || url.pathname !== "/callback") {
      res.writeHead(404, { connection: "close" });
      res.end();
      return;
    }
    const states = url.searchParams.getAll("state");
    const state = states.length === 1 ? states[0] : undefined;
    const matched = state ? listener.attemptsByState.get(state) : undefined;
    if (matched) {
      if (matched.deliver(url, res)) return;
      answerText(res, 400, INVALID_CALLBACK);
      return;
    }
    const retired = state ? listener.retiredByState.get(state) : undefined;
    if (retired) {
      answerPage(res, retired.render, retired.page);
      return;
    }
    answerText(res, 400, INVALID_CALLBACK);
  };

  const listenOn = (server: http.Server, host: string, listenPort: number): Promise<number> =>
    new Promise<number>((resolve, reject) => {
      const onError = (error: NodeJS.ErrnoException): void => reject(error);
      server.once("error", onError);
      server.listen(listenPort, host, () => {
        server.off("error", onError);
        resolve((server.address() as net.AddressInfo).port);
      });
    });

  const handleServerError = (server: http.Server): void => {
    // A socket error after listen (for example the interface going away)
    // ends active sign-ins instead of crashing the main process.
    server.on("error", (error: Error) => {
      if (listener.closed) return;
      const active = [...listener.attempts];
      shutdown();
      if (!listener.listening) rejectReady(error);
      for (const attempt of active) {
        attempt.fail(error);
        attempt.close();
      }
    });
  };

  const bindServers = async (): Promise<number> => {
    const hosts = loopbackBindHosts(bindHost);
    let boundPort = port;
    for (let index = 0; index < hosts.length; index += 1) {
      const host = hosts[index]!;
      const server = http.createServer(handleRequest);
      listener.servers.push(server);
      try {
        boundPort = await listenOn(server, host, boundPort);
      } catch (error) {
        const code = (error as NodeJS.ErrnoException).code;
        // A host without IPv6 still serves localhost over 127.0.0.1.
        const unavailableIpv6 =
          index > 0 && host === "::1" && (code === "EAFNOSUPPORT" || code === "EADDRNOTAVAIL");
        if (unavailableIpv6) {
          listener.servers.pop();
          continue;
        }
        throw error;
      }
      listener.boundPort = boundPort;
      handleServerError(server);
      if (listener.closed || listener.attempts.size === 0) return boundPort;
    }
    return boundPort;
  };

  void bindServers().then(
    (boundPort) => {
      if (listener.closed || listener.attempts.size === 0) {
        listener.closed = true;
        if (key !== undefined && sharedListeners.get(key) === listener) {
          sharedListeners.delete(key);
        }
        for (const server of listener.servers) {
          if (server.listening) server.close();
        }
        listener.boundPort = boundPort;
        resolveReady(boundPort);
        return;
      }
      listener.boundPort = boundPort;
      listener.listening = true;
      const unregister = listener.servers.map((server) => registerListeningPort(server));
      listener.unregisterPort = () => {
        for (const remove of unregister) remove();
      };
      resolveReady(boundPort);
    },
    (error: NodeJS.ErrnoException) => {
      const requestedPort = listener.boundPort;
      const wrapped =
        error.code === "EADDRINUSE"
          ? new Error(
              `Port ${requestedPort} is in use by another app, so the sign-in callback cannot be received. Close whatever is using it and try again.`,
            )
          : error;
      shutdown();
      rejectReady(wrapped);
    },
  );

  if (key !== undefined) {
    sharedListeners.set(key, listener);
  }
  return listener;
}

export function startMcpOAuthLoopback(options: McpOAuthLoopbackOptions): Promise<McpOAuthLoopback> {
  const { port } = options;
  const bindHost = options.host ?? "127.0.0.1";
  const render = options.renderPage ?? mcpOAuthCallbackPageHtml;
  if (options.signal?.aborted) return Promise.reject(abortReason(options.signal));

  const key = port > 0 ? `${canonicalBindHost(bindHost)}:${port}` : undefined;
  let listener = key !== undefined ? sharedListeners.get(key) : undefined;
  if (!listener || listener.closed) {
    listener = createSharedLoopbackListener(port, bindHost, key);
  }

  let resolveCode!: (code: string) => void;
  let rejectCode!: (error: Error) => void;
  const codePromise = new Promise<string>((res, rej) => {
    resolveCode = res;
    rejectCode = rej;
  });
  // The callback can arrive while the initial transport is still settling.
  void codePromise.catch(() => undefined);

  let timer: ReturnType<typeof setTimeout> | undefined;
  let closed = false;
  /** The browser request that delivered the code, answered by `finish`. */
  let waiting: http.ServerResponse | undefined;
  let answered = false;

  const attempt: LoopbackAttempt = {
    label: options.label,
    state: options.authorization.state,
    authorization: options.authorization,
    render,
    delivered: false,
    deliver(url, res) {
      if (closed || answered || waiting) return false;
      let callback: ReturnType<McpOAuthLoopbackOptions["authorization"]["callback"]>;
      try {
        callback = options.authorization.callback(url);
      } catch {
        return false;
      }
      attempt.delivered = true;
      if (listener.attemptsByState.get(attempt.state) === attempt) {
        listener.attemptsByState.delete(attempt.state);
      }
      if ("error" in callback) {
        answered = true;
        answerPage(res, render, { ok: false, message: callback.error.message });
        rejectCode(callback.error);
        return true;
      }
      waiting = res;
      resolveCode(callback.code);
      return true;
    },
    fail(error) {
      rejectCode(error);
    },
    close() {
      if (closed) return;
      closed = true;
      if (timer) clearTimeout(timer);
      options.signal?.removeEventListener("abort", onAbort);
      if (!answered) finish({ ok: false, message: UNFINISHED });
      listener.releaseAttempt(attempt);
    },
  };

  const finish = (page: McpOAuthCallbackPage): void => {
    if (!answered) {
      answered = true;
      attempt.finalPage = page;
      const res = waiting;
      waiting = undefined;
      if (res && !res.writableEnded) answerPage(res, render, page);
      return;
    }
    if (!attempt.delivered) {
      // No browser tab was answered: keep the final outcome for a late callback.
      attempt.finalPage = page;
      if (closed) listener.updateRetiredPage(attempt, page);
    }
  };

  listener.attempts.add(attempt);
  listener.attemptsByState.set(attempt.state, attempt);

  let settledStart = false;
  let rejectStart: ((error: Error) => void) | undefined;

  const onAbort = (): void => {
    const reason = abortReason(options.signal!);
    rejectCode(reason);
    if (!settledStart) {
      settledStart = true;
      rejectStart?.(reason);
    }
    attempt.close();
  };
  options.signal?.addEventListener("abort", onAbort, { once: true });

  return new Promise<McpOAuthLoopback>((resolve, reject) => {
    rejectStart = reject;
    listener.ready.then(
      (boundPort) => {
        if (settledStart) return;
        if (closed || options.signal?.aborted) {
          settledStart = true;
          const reason = options.signal?.aborted
            ? abortReason(options.signal)
            : new Error("Sign-in was cancelled.");
          attempt.close();
          reject(reason);
          return;
        }
        settledStart = true;
        let redirectUri = options.redirectUri;
        if (port === 0) {
          const bound = new URL(options.redirectUri);
          bound.port = String(boundPort);
          redirectUri = bound.href;
        }
        timer = setTimeout(() => {
          rejectCode(new Error("Sign-in timed out."));
          attempt.close();
        }, options.timeoutMs);
        resolve({
          redirectUri,
          waitForCode: () => codePromise.finally(() => clearTimeout(timer)),
          finish,
          close: () => attempt.close(),
        });
      },
      (error: Error) => {
        if (settledStart) return;
        settledStart = true;
        attempt.close();
        reject(error);
      },
    );
  });
}
