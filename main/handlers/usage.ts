import { createTrustedIpc } from "../platform.js";
import type { UsageDateRange } from "../services/types.js";
import { usageStore } from "../services/usage-store.js";
import { singleArg } from "../trusted-ipc-core.js";
import { USAGE_IPC_GROUP } from "./core-lazy-groups.js";
import { bindTrustedIpcGroup } from "./define-ipc-group.js";

// The desktop Profile's ranges. `month` is Aiden Remote's alone (the remote
// router reads it), so a renderer value of `month` falls back like any other.
const RANGES = new Set<UsageDateRange>(["7d", "30d", "90d", "1y", "all"]);

function parseRange(value: unknown): UsageDateRange {
  return RANGES.has(value as UsageDateRange) ? (value as UsageDateRange) : "1y";
}

export function registerUsageHandlers(): void {
  bindTrustedIpcGroup(USAGE_IPC_GROUP, createTrustedIpc(), {
    "usage:summary": {
      decode: singleArg(parseRange),
      handle: async (_event, range) => usageStore.summary(range),
    },
  });
}
