import { execFile } from "node:child_process";
import * as fs from "node:fs/promises";
import * as os from "node:os";

export const BROWSER_IDLE_SWEEP_INTERVAL_MS = 60_000;
export const BROWSER_IDLE_FREEZE_MS = 2 * 60_000;
export const BROWSER_IDLE_SLEEP_MS = 15 * 60_000;
export const BROWSER_IDLE_LOW_MEMORY_SLEEP_MS = 5 * 60_000;
export const BROWSER_IDLE_MAX_AWAKE_TABS = 3;
export const BROWSER_IDLE_LRU_GRACE_MS = 2 * 60_000;
export const BROWSER_IDLE_UNSENT_PROBE_TIMEOUT_MS = 1_000;
export const BROWSER_IDLE_PROBE_WORLD_ID = 1_040;

/**
 * Isolated-world expression that returns `true` when any editable form control
 * or contenteditable surface contains unsent text, without reading or returning
 * field contents.
 */
export const BROWSER_IDLE_UNSENT_TEXT_EXPRESSION = `(() => {
  const TEXT_INPUT_TYPES = new Set([
    "",
    "text",
    "search",
    "email",
    "url",
    "tel",
    "number",
    "password",
  ]);
  const MAX_NODES = 2000;
  let visited = 0;
  const hasUnsentInRoot = (root) => {
    if (!root || typeof root.querySelectorAll !== "function") return false;
    const nodes = root.querySelectorAll("textarea, input, [contenteditable]");
    for (const el of nodes) {
      visited += 1;
      if (visited > MAX_NODES) return false;
      const tag = el.tagName ? el.tagName.toLowerCase() : "";
      if (tag === "textarea") {
        if (
          !el.disabled &&
          !el.readOnly &&
          typeof el.value === "string" &&
          el.value.trim().length > 0 &&
          el.value !== el.defaultValue
        ) {
          return true;
        }
        continue;
      }
      if (tag === "input") {
        const type = (el.getAttribute("type") || "").toLowerCase();
        if (
          !el.disabled &&
          !el.readOnly &&
          TEXT_INPUT_TYPES.has(type) &&
          typeof el.value === "string" &&
          el.value.trim().length > 0 &&
          el.value !== el.defaultValue
        ) {
          return true;
        }
        continue;
      }
      if (el.isContentEditable && !el.parentElement?.isContentEditable) {
        const attr = (el.getAttribute("contenteditable") || "").toLowerCase();
        if (attr === "" || attr === "true" || attr === "plaintext-only") {
          const text = el.innerText || el.textContent || "";
          if (text.trim().length > 0) return true;
        }
      }
    }
    const all = root.querySelectorAll("*");
    for (const el of all) {
      visited += 1;
      if (visited > MAX_NODES) return false;
      if (el.shadowRoot && hasUnsentInRoot(el.shadowRoot)) return true;
    }
    return false;
  };
  return hasUnsentInRoot(document);
})()`;

export interface IdleTabEligibilityInput {
  visible: boolean;
  closing: boolean;
  destroyed: boolean;
  queueBusy: boolean;
  activeHosts: number;
  held: boolean;
  recording: boolean;
  pendingRecorder: boolean;
  pip: boolean;
  grab: boolean;
  picking: boolean;
  audible: boolean;
  muted: boolean;
  devToolsOpened: boolean;
  openPopupCount: number;
  url: string;
  pendingNavigationUrl?: string;
  hasPreviewReservation: boolean;
  isPreviewUrl: (url: string) => boolean;
}

export interface IdleTabEligibility {
  canFreeze: boolean;
  canUnload: boolean;
}

/**
 * Evaluates whether a live browser tab is eligible for idle freezing and/or
 * renderer unloading based on all active-session exemption guards.
 */
export function evaluateIdleTabEligibility(input: IdleTabEligibilityInput): IdleTabEligibility {
  if (
    input.visible ||
    input.closing ||
    input.destroyed ||
    input.queueBusy ||
    input.activeHosts > 0 ||
    input.held ||
    input.recording ||
    input.pendingRecorder ||
    input.pip ||
    input.grab ||
    input.picking ||
    (input.audible && !input.muted) ||
    input.devToolsOpened ||
    input.openPopupCount > 0
  ) {
    return { canFreeze: false, canUnload: false };
  }

  const trimmedUrl = input.url.trim();
  const isBlank = !trimmedUrl || trimmedUrl === "about:blank";
  const isPreview =
    input.hasPreviewReservation ||
    (trimmedUrl.length > 0 && input.isPreviewUrl(trimmedUrl)) ||
    (typeof input.pendingNavigationUrl === "string" &&
      input.pendingNavigationUrl.length > 0 &&
      input.isPreviewUrl(input.pendingNavigationUrl));

  return {
    canFreeze: true,
    canUnload: !isBlank && !isPreview,
  };
}

/** Parse macOS `vm_stat` output into reclaimable + free available bytes. */
export function parseVmStatAvailableBytes(stdout: string): number | undefined {
  const pageSizeMatch = /page size of (\d+) bytes/u.exec(stdout);
  if (!pageSizeMatch) return undefined;
  const pageSize = Number(pageSizeMatch[1]);
  if (!Number.isSafeInteger(pageSize) || pageSize <= 0) return undefined;

  const readPages = (label: string): number | undefined => {
    const match = new RegExp(`^Pages ${label}:\\s+(\\d+)\\.?\\s*$`, "mu").exec(stdout);
    if (!match) return undefined;
    const value = Number(match[1]);
    return Number.isSafeInteger(value) && value >= 0 ? value : undefined;
  };

  const free = readPages("free");
  const inactive = readPages("inactive");
  const purgeable = readPages("purgeable");
  if (free === undefined || inactive === undefined || purgeable === undefined) return undefined;
  return (free + inactive + purgeable) * pageSize;
}

/** Parse Linux `/proc/meminfo` `MemAvailable` into bytes. */
export function parseProcMemInfoAvailableBytes(content: string): number | undefined {
  const match = /^MemAvailable:\s+(\d+)\s+kB$/mu.exec(content);
  if (!match) return undefined;
  const kb = Number(match[1]);
  if (!Number.isSafeInteger(kb) || kb < 0) return undefined;
  return kb * 1024;
}

/** Platform-aware host available memory reading (never relies on raw macOS free pages alone). */
export async function readHostAvailableMemoryBytes(
  platform: NodeJS.Platform = process.platform,
): Promise<number> {
  if (platform === "darwin") {
    const vmStatBytes = await new Promise<number | undefined>((resolve) => {
      execFile(
        "/usr/bin/vm_stat",
        [],
        {
          timeout: 1_500,
          maxBuffer: 16 * 1024,
          env: { PATH: "/usr/bin:/bin:/usr/sbin:/sbin", LANG: "C", LC_ALL: "C" },
        },
        (error, stdout) => {
          if (error || typeof stdout !== "string") {
            resolve(undefined);
            return;
          }
          resolve(parseVmStatAvailableBytes(stdout));
        },
      );
    });
    if (vmStatBytes !== undefined) return vmStatBytes;
  } else if (platform === "linux") {
    try {
      const content = await fs.readFile("/proc/meminfo", "utf8");
      const available = parseProcMemInfoAvailableBytes(content);
      if (available !== undefined) return available;
    } catch {
      /* Fall back to os.freemem(). */
    }
  }
  return os.freemem();
}

/** Compute the low-memory byte threshold (1 GiB floor, 10% of total RAM, 2 GiB ceiling). */
export function lowMemoryThresholdBytes(totalMemoryBytes = os.totalmem()): number {
  const oneGiB = 1024 * 1024 * 1024;
  const twoGiB = 2 * oneGiB;
  if (!Number.isFinite(totalMemoryBytes) || totalMemoryBytes <= 0) return oneGiB;
  return Math.min(twoGiB, Math.max(oneGiB, Math.floor(totalMemoryBytes * 0.1)));
}

export async function isHostMemoryLow(
  platform: NodeJS.Platform = process.platform,
): Promise<boolean> {
  const available = await readHostAvailableMemoryBytes(platform);
  return available < lowMemoryThresholdBytes();
}

export interface IdleTabCandidate {
  id: string;
  lastActiveAt: number;
  frozen: boolean;
  canFreeze: boolean;
  canUnload: boolean;
}

export interface BrowserIdleLifecycleAdapter {
  listTabs(): IdleTabCandidate[];
  canFreeze(tabId: string): boolean;
  canUnload(tabId: string): boolean;
  hasUnsentText(tabId: string): Promise<boolean>;
  freezeTab(tabId: string): Promise<void>;
  unloadTab(tabId: string): Promise<void>;
  isLowMemory?: () => Promise<boolean>;
  now?: () => number;
  sweepIntervalMs?: number;
  freezeMs?: number;
  sleepMs?: number;
  lowMemorySleepMs?: number;
  maxAwakeTabs?: number;
  lruGraceMs?: number;
}

export class BrowserIdleLifecycle {
  private readonly sweepIntervalMs: number;
  private readonly freezeMs: number;
  private readonly sleepMs: number;
  private readonly lowMemorySleepMs: number;
  private readonly maxAwakeTabs: number;
  private readonly lruGraceMs: number;
  private readonly isLowMemory: () => Promise<boolean>;
  private readonly now: () => number;
  private timer?: ReturnType<typeof setInterval>;
  private sweeping = false;
  private stopped = false;

  constructor(private readonly adapter: BrowserIdleLifecycleAdapter) {
    this.sweepIntervalMs = adapter.sweepIntervalMs ?? BROWSER_IDLE_SWEEP_INTERVAL_MS;
    this.freezeMs = adapter.freezeMs ?? BROWSER_IDLE_FREEZE_MS;
    this.sleepMs = adapter.sleepMs ?? BROWSER_IDLE_SLEEP_MS;
    this.lowMemorySleepMs = adapter.lowMemorySleepMs ?? BROWSER_IDLE_LOW_MEMORY_SLEEP_MS;
    this.maxAwakeTabs = adapter.maxAwakeTabs ?? BROWSER_IDLE_MAX_AWAKE_TABS;
    this.lruGraceMs = adapter.lruGraceMs ?? BROWSER_IDLE_LRU_GRACE_MS;
    this.isLowMemory = adapter.isLowMemory ?? (() => isHostMemoryLow());
    this.now = adapter.now ?? (() => Date.now());
  }

  start(): void {
    if (this.timer || this.stopped) return;
    this.timer = setInterval(() => {
      void this.sweep();
    }, this.sweepIntervalMs);
    this.timer.unref?.();
  }

  stop(): void {
    this.stopped = true;
    if (this.timer) {
      clearInterval(this.timer);
      this.timer = undefined;
    }
  }

  private async safeIsLowMemory(): Promise<boolean> {
    try {
      return await this.isLowMemory();
    } catch {
      return false;
    }
  }

  private async probeUnsentText(tabId: string, cache: Map<string, boolean>): Promise<boolean> {
    const cached = cache.get(tabId);
    if (cached !== undefined) return cached;
    let unsent = false;
    try {
      unsent = await this.adapter.hasUnsentText(tabId);
    } catch {
      unsent = false;
    }
    cache.set(tabId, unsent);
    return unsent;
  }

  async sweep(): Promise<void> {
    if (this.sweeping || this.stopped) return;
    this.sweeping = true;
    try {
      const now = this.now();
      const candidates = this.adapter.listTabs();
      if (candidates.length === 0) return;

      // Lazily check host memory only when at least one eligible tab sits in [lowMemorySleepMs, sleepMs).
      const needsMemoryCheck = candidates.some((tab) => {
        if (!tab.canUnload) return false;
        const idleMs = now - tab.lastActiveAt;
        return idleMs >= this.lowMemorySleepMs && idleMs < this.sleepMs;
      });
      const lowMemory = needsMemoryCheck ? await this.safeIsLowMemory() : false;
      if (this.stopped) return;

      const sleepThresholdMs = lowMemory ? this.lowMemorySleepMs : this.sleepMs;
      const unloadedIds = new Set<string>();
      const unsentCache = new Map<string, boolean>();

      // 1. Unload tabs exceeding the idle sleep threshold (15m default, 5m under low memory).
      for (const tab of candidates) {
        if (this.stopped) return;
        if (!tab.canUnload) continue;
        if (now - tab.lastActiveAt < sleepThresholdMs) continue;
        if (!this.adapter.canUnload(tab.id)) continue;
        if (!tab.frozen && (await this.probeUnsentText(tab.id, unsentCache))) continue;
        if (this.stopped || !this.adapter.canUnload(tab.id)) continue;
        try {
          await this.adapter.unloadTab(tab.id);
          unloadedIds.add(tab.id);
        } catch {
          /* Leave tab intact if teardown fails. */
        }
      }

      // 2. Enforce global 3-tab LRU awake cap across eligible idle tabs past the 2-minute grace period.
      const remainingUnloadable = candidates
        .filter((tab) => tab.canUnload && !unloadedIds.has(tab.id))
        .sort((a, b) => b.lastActiveAt - a.lastActiveAt);

      for (const tab of remainingUnloadable.slice(this.maxAwakeTabs)) {
        if (this.stopped) return;
        if (now - tab.lastActiveAt < this.lruGraceMs) continue;
        if (!this.adapter.canUnload(tab.id)) continue;
        if (!tab.frozen && (await this.probeUnsentText(tab.id, unsentCache))) continue;
        if (this.stopped || !this.adapter.canUnload(tab.id)) continue;
        try {
          await this.adapter.unloadTab(tab.id);
          unloadedIds.add(tab.id);
        } catch {
          /* Leave tab intact if teardown fails. */
        }
      }

      // 3. Freeze remaining eligible hidden tabs idle for >= 2 minutes.
      for (const tab of candidates) {
        if (this.stopped) return;
        if (unloadedIds.has(tab.id) || tab.frozen || !tab.canFreeze) continue;
        if (now - tab.lastActiveAt < this.freezeMs) continue;
        if (!this.adapter.canFreeze(tab.id)) continue;
        if (await this.probeUnsentText(tab.id, unsentCache)) continue;
        if (this.stopped || !this.adapter.canFreeze(tab.id)) continue;
        try {
          await this.adapter.freezeTab(tab.id);
        } catch {
          /* Freezing is best-effort; skip if the renderer is unavailable. */
        }
      }
    } finally {
      this.sweeping = false;
    }
  }
}
