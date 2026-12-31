import type { IncomingMessage, Server as HttpServer, ServerResponse } from "node:http";
import type { Server as HttpsServer } from "node:https";
import type { Socket } from "node:net";
import type { Duplex } from "node:stream";

export type HttpLikeServer = HttpServer | HttpsServer;

/**
 * Exceeds Tailscale Serve's 90-second upstream idle connection pool so the
 * server never closes a pooled keep-alive socket out from under the proxy.
 */
export const HTTP_KEEP_ALIVE_TIMEOUT_MS = 95_000;

/**
 * Maximum inactivity window for an authenticated upload socket exempted from
 * the 30-second server `requestTimeout`.
 */
export const UPLOAD_STALL_TIMEOUT_MS = 5 * 60 * 1_000;

const DEFAULT_DRAIN_GRACE_MS = 3_000;

const exemptUploadSockets = new WeakSet<Duplex>();
const serverStallTimeoutMs = new WeakMap<object, number>();

export interface KeepIdleConnectionsOptions {
  keepAliveTimeoutMs?: number;
}

export interface ExemptLongUploadsOptions {
  stallTimeoutMs?: number;
}

export interface DrainAndCloseHttpServerOptions {
  graceMs?: number;
  /** Called if the grace budget expires before all connections close. */
  onForceClose?: () => void;
}

/**
 * Attaches `response.on("error")` on every incoming request and
 * `socket.on("error")` on every upgrade before route or async auth handlers
 * run, preventing premature client disconnects from crashing the server.
 */
export function guardHttpResponseWriteErrors(
  server: HttpLikeServer,
  onError?: (error: Error) => void,
): void {
  server.prependListener("request", (_request: IncomingMessage, response: ServerResponse) => {
    response.on("error", (error: Error) => {
      onError?.(error);
    });
  });
  server.prependListener("upgrade", (_request: IncomingMessage, socket: Duplex) => {
    socket.on("error", (error: Error) => {
      onError?.(error);
    });
  });
}

/**
 * Tunes `keepAliveTimeout` (default 95 s) and tracks in-flight responses per
 * socket. Once `server.close()` has been called (`server.listening === false`),
 * each socket is ended as soon as its last in-flight response closes.
 */
export function keepIdleConnections(
  server: HttpLikeServer,
  options?: KeepIdleConnectionsOptions,
): void {
  server.keepAliveTimeout = options?.keepAliveTimeoutMs ?? HTTP_KEEP_ALIVE_TIMEOUT_MS;
  const inFlightBySocket = new WeakMap<Duplex, number>();
  server.prependListener("request", (request: IncomingMessage, response: ServerResponse) => {
    const socket = request.socket;
    if (!socket) return;
    inFlightBySocket.set(socket, (inFlightBySocket.get(socket) ?? 0) + 1);
    response.once("close", () => {
      const remaining = (inFlightBySocket.get(socket) ?? 1) - 1;
      if (remaining <= 0) {
        inFlightBySocket.delete(socket);
        if (!server.listening && !socket.destroyed) {
          socket.end();
        }
      } else {
        inFlightBySocket.set(socket, remaining);
      }
    });
  });
}

/**
 * Suppresses `ERR_HTTP_REQUEST_TIMEOUT` on sockets explicitly exempted by
 * `allowLongUpload(request)` while preserving Node's standard `clientError`
 * handling for all other sockets and error codes.
 */
export function exemptLongUploadsFromRequestTimeout(
  server: HttpLikeServer,
  options?: ExemptLongUploadsOptions,
): void {
  if (options?.stallTimeoutMs !== undefined) {
    serverStallTimeoutMs.set(server, options.stallTimeoutMs);
  }
  const respondedIncompleteSockets = new WeakSet<Duplex>();
  server.prependListener("request", (request: IncomingMessage, response: ServerResponse) => {
    const socket = request.socket;
    if (!socket) return;
    respondedIncompleteSockets.delete(socket);
    response.once("finish", () => {
      if (!request.complete) {
        respondedIncompleteSockets.add(socket);
      }
    });
    request.once("end", () => {
      respondedIncompleteSockets.delete(socket);
    });
  });
  server.on("clientError", (error: NodeJS.ErrnoException, socket: Duplex) => {
    if (error.code === "ERR_HTTP_REQUEST_TIMEOUT" && exemptUploadSockets.has(socket)) {
      return;
    }
    if (error.code === "ECONNRESET" || socket.destroyed || !socket.writable) {
      return;
    }
    if (respondedIncompleteSockets.has(socket)) {
      socket.destroy();
      return;
    }
    if (error.code === "ERR_HTTP_REQUEST_TIMEOUT") {
      socket.end("HTTP/1.1 408 Request Timeout\r\nConnection: close\r\n\r\n");
      return;
    }
    if (error.code === "HPE_HEADER_OVERFLOW") {
      socket.end("HTTP/1.1 431 Request Header Fields Too Large\r\nConnection: close\r\n\r\n");
      return;
    }
    socket.end("HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n");
  });
}

/**
 * Exempts an authenticated upload request's socket from the server's short
 * `requestTimeout`, enforces a 5-minute stall timeout, and removes the
 * exemption when the request closes so subsequent keep-alive requests on the
 * same socket retain the normal timeout.
 */
export function allowLongUpload(request: IncomingMessage, stallTimeoutMs?: number): void {
  const socket = request.socket;
  if (!socket || socket.destroyed || request.destroyed || request.closed) return;
  if (exemptUploadSockets.has(socket)) return;

  const ownerServer = (socket as Socket & { server?: object }).server;
  const effectiveStallTimeoutMs =
    stallTimeoutMs ??
    (ownerServer ? serverStallTimeoutMs.get(ownerServer) : undefined) ??
    UPLOAD_STALL_TIMEOUT_MS;

  exemptUploadSockets.add(socket);
  const previousTimeout = socket.timeout ?? 0;
  const onTimeout = () => {
    if (!socket.destroyed) socket.destroy();
  };
  socket.on("timeout", onTimeout);
  socket.setTimeout(effectiveStallTimeoutMs);

  request.once("close", () => {
    exemptUploadSockets.delete(socket);
    socket.off("timeout", onTimeout);
    if (!socket.destroyed) {
      socket.setTimeout(previousTimeout);
    }
  });
}

/**
 * Stops admitting new connections, closes idle keep-alive sockets immediately,
 * waits for in-flight responses up to `graceMs`, and force-destroys remaining
 * sockets only if the grace budget expires.
 */
export function drainAndCloseHttpServer(
  server: HttpLikeServer,
  options?: DrainAndCloseHttpServerOptions,
): Promise<void> {
  const graceMs = Math.max(0, options?.graceMs ?? DEFAULT_DRAIN_GRACE_MS);
  return new Promise<void>((resolve) => {
    let settled = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const finish = () => {
      if (settled) return;
      settled = true;
      if (timer) clearTimeout(timer);
      resolve();
    };

    server.close(() => finish());
    server.closeIdleConnections?.();

    if (!settled) {
      timer = setTimeout(() => {
        options?.onForceClose?.();
        server.closeAllConnections?.();
      }, graceMs);
      timer.unref?.();
    }
  });
}
