// Short-lived loopback listener that receives OAuth authorization codes
// (RFC 8252 native-app flow). Multiple concurrent sign-ins share one fixed
// redirect port and multiplex incoming `GET /callback` requests by `state`.
//
// The browser tab that delivered the code is answered only once the sign-in
// has an outcome (`finish`), so it never says "Connected" before the code
// exchange worked. A callback that carries an OAuth error is answered with a
// failure page at once.

import * as http from "node:http";
import type * as net from "node:net";
import { registerListeningPort } from "./loopback-ports.js";

/** Outcome shown in the browser tab after the redirect. */
export type McpOAuthCallbackPage = { ok: true } | { ok: false; message: string };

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
    readonly state?: string;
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
  readonly state: string | undefined;
  readonly authorization: McpOAuthLoopbackOptions["authorization"];
  readonly render: (page: McpOAuthCallbackPage) => string;
  deliver(url: URL, res: http.ServerResponse): boolean;
  fail(error: Error): void;
  close(): void;
}

interface SharedLoopbackListener {
  readonly key: string | undefined;
  readonly server: http.Server;
  readonly attempts: Set<LoopbackAttempt>;
  readonly attemptsByState: Map<string, LoopbackAttempt>;
  readonly unkeyedAttempts: Set<LoopbackAttempt>;
  readonly ready: Promise<number>;
  listening: boolean;
  closed: boolean;
  boundPort: number;
  unregisterPort?: () => void;
  releaseAttempt(attempt: LoopbackAttempt): void;
}

/** Reference-counted shared listeners keyed by `<bindHost>:<port>` for fixed ports. */
const sharedListeners = new Map<string, SharedLoopbackListener>();

export function mcpOAuthLoopbackHolder(port: number, host = "127.0.0.1"): string | undefined {
  const listener = sharedListeners.get(`${host}:${port}`);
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

/** Aiden's browser page after the OAuth redirect. */
export function mcpOAuthCallbackPageHtml(page: McpOAuthCallbackPage): string {
  const title = page.ok ? "Connected" : "Sign-in failed";
  const detail = page.ok
    ? "You can return to Aiden Agent and close this tab."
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
  return normalized === `127.0.0.1:${boundPort}` || normalized === `localhost:${boundPort}`;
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

  const shutdown = (): void => {
    if (listener.closed) return;
    listener.closed = true;
    if (key !== undefined && sharedListeners.get(key) === listener) {
      sharedListeners.delete(key);
    }
    listener.unregisterPort?.();
    listener.unregisterPort = undefined;
    if (listener.listening) {
      // Stop listening now (the port is free at once); a tab still being
      // answered gets its page before its connection closes.
      server.close();
      server.closeIdleConnections?.();
      setTimeout(() => server.closeAllConnections?.(), 1_000).unref?.();
    }
  };

  const server = http.createServer((req, res) => {
    const rawHost = req.headers.host;
    if (!isAllowedLoopbackHostHeader(rawHost, listener.boundPort)) {
      res.writeHead(403, { "content-type": "text/plain; charset=utf-8", connection: "close" });
      res.end("Forbidden");
      return;
    }
    const url = new URL(req.url ?? "/", `http://${rawHost!.trim().toLowerCase()}`);
    if (req.method !== "GET" || url.pathname !== "/callback") {
      res.writeHead(404, { connection: "close" });
      res.end();
      return;
    }
    const states = url.searchParams.getAll("state");
    const matched =
      states.length === 1 && states[0] ? listener.attemptsByState.get(states[0]) : undefined;
    if (matched) {
      if (matched.deliver(url, res)) return;
      res.writeHead(400, { "content-type": "text/plain; charset=utf-8", connection: "close" });
      res.end("Invalid OAuth callback. Return to the sign-in window and try again.");
      return;
    }
    for (const candidate of [...listener.unkeyedAttempts]) {
      if (candidate.deliver(url, res)) return;
    }
    res.writeHead(400, { "content-type": "text/plain; charset=utf-8", connection: "close" });
    res.end("Invalid OAuth callback. Return to the sign-in window and try again.");
  });

  const listener: SharedLoopbackListener = {
    key,
    server,
    attempts: new Set(),
    attemptsByState: new Map(),
    unkeyedAttempts: new Set(),
    ready,
    listening: false,
    closed: false,
    boundPort: port,
    releaseAttempt(attempt) {
      this.attempts.delete(attempt);
      if (attempt.state !== undefined && this.attemptsByState.get(attempt.state) === attempt) {
        this.attemptsByState.delete(attempt.state);
      }
      this.unkeyedAttempts.delete(attempt);
      if (this.attempts.size === 0) {
        shutdown();
      }
    },
  };

  server.once("error", (err: NodeJS.ErrnoException) => {
    if (listener.listening) return;
    const error =
      err.code === "EADDRINUSE"
        ? new Error(
            `Port ${port} is in use by another app, so the sign-in callback cannot be received. Close whatever is using it and try again.`,
          )
        : err;
    shutdown();
    rejectReady(error);
  });

  server.listen(port, bindHost, () => {
    listener.listening = true;
    listener.boundPort = (server.address() as net.AddressInfo).port;
    if (listener.closed || listener.attempts.size === 0) {
      listener.closed = true;
      if (key !== undefined && sharedListeners.get(key) === listener) {
        sharedListeners.delete(key);
      }
      server.close();
      resolveReady(listener.boundPort);
      return;
    }
    listener.unregisterPort = registerListeningPort(server);
    // A socket error after listen (for example the interface going away)
    // ends active sign-ins instead of crashing the main process.
    server.on("error", (error: Error) => {
      const active = [...listener.attempts];
      shutdown();
      for (const attempt of active) {
        attempt.fail(error);
        attempt.close();
      }
    });
    resolveReady(listener.boundPort);
  });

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

  const key = port > 0 ? `${bindHost}:${port}` : undefined;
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

  const finish = (page: McpOAuthCallbackPage): void => {
    if (answered) return;
    answered = true;
    const res = waiting;
    waiting = undefined;
    if (res && !res.writableEnded) answerPage(res, render, page);
  };

  const attempt: LoopbackAttempt = {
    label: options.label,
    state: options.authorization.state,
    authorization: options.authorization,
    render,
    deliver(url, res) {
      if (closed || answered || waiting) return false;
      let callback: ReturnType<McpOAuthLoopbackOptions["authorization"]["callback"]>;
      try {
        callback = options.authorization.callback(url);
      } catch {
        return false;
      }
      if (attempt.state !== undefined && listener.attemptsByState.get(attempt.state) === attempt) {
        listener.attemptsByState.delete(attempt.state);
      }
      listener.unkeyedAttempts.delete(attempt);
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
      finish({ ok: false, message: UNFINISHED });
      listener.releaseAttempt(attempt);
    },
  };

  listener.attempts.add(attempt);
  if (attempt.state !== undefined) {
    listener.attemptsByState.set(attempt.state, attempt);
  } else {
    listener.unkeyedAttempts.add(attempt);
  }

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
