// Fixed-origin HTTP client for Aiden's stateless mobile push relay.
//
// Network policy invariants:
// - Fixed HTTPS origin only (never follows redirects: `redirect: "error"`).
// - 5 second timeout, never retried, never delays or fails a run.
// - `AIDEN_PUSH=0` disables all outbound push sends.

import type { RelaySendRequest } from "./push-relay-contract.js";

export type PushSendOutcome = "sent" | "gone" | "dropped";

export interface PushSender {
  send(request: RelaySendRequest): Promise<PushSendOutcome>;
  /** False when the push relay origin is unconfigured and sends would always drop. */
  isConfigured?(): boolean;
}

export const PUSH_SEND_TIMEOUT_MS = 5_000;

export function createPushSender(options: {
  origin: string;
  /** Shared host sender bearer token matching the relay's `RELAY_AUTH_TOKEN`. Falls back to `env.AIDEN_PUSH_RELAY_TOKEN`. */
  authToken?: string;
  fetch: typeof fetch;
  env: NodeJS.ProcessEnv;
  signal: AbortSignal;
  timeoutMs?: number;
}): PushSender {
  const timeoutMs = options.timeoutMs ?? PUSH_SEND_TIMEOUT_MS;
  const authToken = (options.authToken ?? options.env.AIDEN_PUSH_RELAY_TOKEN ?? "").trim();
  let endpoint: string | undefined;
  if (options.origin) {
    let parsed: URL;
    try {
      parsed = new URL(options.origin);
    } catch {
      throw new Error("Push relay origin must be a valid URL.");
    }
    if (
      parsed.protocol !== "https:" &&
      !(
        parsed.protocol === "http:" &&
        (parsed.hostname === "127.0.0.1" ||
          parsed.hostname === "localhost" ||
          parsed.hostname === "[::1]")
      )
    ) {
      throw new Error("Push relay origin must use https (or loopback http in tests).");
    }
    if (parsed.pathname !== "/" || parsed.search || parsed.hash) {
      throw new Error("Push relay origin must not include a path, query, or hash.");
    }
    endpoint = `${parsed.origin}/v1/send`;
  }

  return {
    isConfigured: () => Boolean(endpoint && authToken),
    async send(request: RelaySendRequest): Promise<PushSendOutcome> {
      if (!endpoint || !authToken) return "dropped";
      if (options.env.AIDEN_PUSH === "0") return "dropped";
      if (options.signal.aborted) return "dropped";

      const controller = new AbortController();
      const onParentAbort = () => controller.abort();
      options.signal.addEventListener("abort", onParentAbort, { once: true });
      const timer = setTimeout(() => controller.abort(), timeoutMs);

      try {
        const response = await options.fetch(endpoint, {
          method: "POST",
          headers: {
            "content-type": "application/json",
            authorization: `Bearer ${authToken}`,
          },
          body: JSON.stringify(request),
          redirect: "error",
          signal: controller.signal,
        });
        if (response.ok) return "sent";
        if (response.status === 410) return "gone";
        return "dropped";
      } catch {
        return "dropped";
      } finally {
        clearTimeout(timer);
        options.signal.removeEventListener("abort", onParentAbort);
      }
    },
  };
}
