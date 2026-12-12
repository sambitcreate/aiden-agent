// Shared wire contract between Aiden (desktop + `aiden serve`) and the
// stateless Cloudflare Worker push relay (`services/push-relay/`).
//
// Keep this module dependency-free so both Node and Cloudflare Workers can
// import it directly.

export const PUSH_ALERT_KINDS = [
  "approval",
  "question",
  "completed",
  "failed",
  "bot_needs_you",
  "bot_handoff",
  "scheduled_run",
  "test",
] as const;

export type PushAlertKind = (typeof PUSH_ALERT_KINDS)[number];

export type PushKind = PushAlertKind | "live_activity";

export const PUSH_KINDS: readonly PushKind[] = [...PUSH_ALERT_KINDS, "live_activity"];

export type RelaySendRequest =
  | {
      platform: "ios";
      environment: "production" | "development";
      token: string;
      kind: PushAlertKind;
      thread: string;
      pairing: string;
      sealed: string;
      category?: string;
      timeSensitive?: boolean;
    }
  | {
      platform: "ios";
      environment: "production" | "development";
      token: string;
      kind: "live_activity";
      event: "update" | "end";
      contentState: Record<string, unknown>;
      staleDate?: number;
      dismissalDate?: number;
      alertKind?: "completed" | "failed";
      priority: 5 | 10;
    }
  | {
      platform: "android";
      token: string;
      kind: PushAlertKind;
      thread: string;
      pairing: string;
      sealed: string;
      highPriority: boolean;
    };

export const PUSH_RELAY_MAX_BODY_BYTES = 6144;
export const PUSH_RELAY_MAX_SEALED_CHARS = 4096;
export const PUSH_RELAY_MAX_TOKEN_CHARS = 4096;
export const PUSH_RELAY_MAX_THREAD_CHARS = 128;
export const PUSH_RELAY_MAX_CATEGORY_CHARS = 64;
