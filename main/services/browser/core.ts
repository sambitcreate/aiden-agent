import { createHash } from "node:crypto";
import { isBrowserLinkOpening, type BrowserLinkOpening } from "../../../renderer/shared/browser.js";

export const BROWSER_MAX_TABS = 24;
export const BROWSER_MAX_RESULT_BYTES = 256_000;

/** Reads the saved link preference, migrating the pre-"ask" `linkTarget`. */
export function savedLinkOpening(saved: Record<string, unknown>): BrowserLinkOpening {
  if (isBrowserLinkOpening(saved.linkOpening)) return saved.linkOpening;
  return saved.linkTarget === "external" ? "external" : "ask";
}

/** Validates a URL the user asked to open in the system browser. */
export function externalUrl(value: unknown): string {
  const refuse = () => new Error("This link can't be opened outside Aiden.");
  if (typeof value !== "string" || !value || value.length > 8_192) throw refuse();
  let url: URL;
  try {
    url = new URL(value);
  } catch {
    throw refuse();
  }
  if (url.protocol === "mailto:") return url.href;
  if (
    (url.protocol !== "http:" && url.protocol !== "https:") ||
    !url.hostname ||
    url.username ||
    url.password
  )
    throw refuse();
  return url.href;
}

export function sameBrowserPage(a: string, b: string): boolean {
  try {
    return new URL(a).href === new URL(b).href;
  } catch {
    return false;
  }
}

export function browserUrl(value: unknown): string {
  if (typeof value !== "string" || value.length > 8_192)
    throw new Error("Enter a valid browser URL.");
  const input = value.trim();
  if (!input || input === "about:blank") return "about:blank";
  const explicit = /^[a-z][a-z\d+.-]*:/i.test(input) && !/^[^/?#]+:\d+(?:[/?#]|$)/.test(input);
  const loopback = /^(?:localhost|127(?:\.\d+){3}|\[::1\])(?::\d+)?(?:[/?#]|$)/i.test(input);
  const candidate = explicit ? input : `${loopback ? "http" : "https"}://${input}`;
  let url: URL;
  try {
    url = new URL(candidate);
  } catch {
    throw new Error("Enter a valid browser URL.");
  }
  if (
    !["http:", "https:"].includes(url.protocol) ||
    !url.hostname ||
    url.username ||
    url.password
  ) {
    throw new Error(
      "Browser navigation requires an HTTP or HTTPS URL without embedded credentials.",
    );
  }
  return url.href;
}

export function browserDisplayUrl(value: string): string {
  try {
    const url = new URL(value);
    if (
      url.protocol === "http:" &&
      url.hostname === "127.0.0.1" &&
      url.searchParams.has("__aiden_preview")
    ) {
      url.searchParams.delete("__aiden_preview");
      return url.href;
    }
  } catch {
    /* about:blank and pending navigation are preserved. */
  }
  return value;
}

/** CDP accessibility nodes also include the main-frame URL as a nested property. */
export function browserRedactPreviewUrls<T>(value: T): T {
  return JSON.parse(
    JSON.stringify(value, (_key, entry: unknown) =>
      typeof entry === "string" && entry.includes("__aiden_preview")
        ? browserDisplayUrl(entry)
        : entry,
    ),
  ) as T;
}

/** Validate measured CSS pixels without coercing page values into dimensions. */
export function browserMeasuredViewport(
  value: unknown,
): { width: number; height: number } | undefined {
  if (!value || typeof value !== "object") return undefined;
  const { width, height } = value as { width?: unknown; height?: unknown };
  // Live CSS sizes include guest zoom and need not fit responsive preset limits.
  if (
    typeof width !== "number" ||
    typeof height !== "number" ||
    !Number.isSafeInteger(width) ||
    !Number.isSafeInteger(height) ||
    width < 1 ||
    height < 1
  )
    return undefined;
  return { width, height };
}

/**
 * Decides which fill measurement may be stored. Every emulation pass takes a
 * token before its first await, and a later pass or `invalidate()` (such as a
 * float transition) supersedes all earlier tokens. A measurement outlives its
 * await, so this keeps one that lands late from overwriting the size a newer
 * presentation reported, even when both share the same saved viewport object.
 */
export class BrowserFillMeasurements {
  private latest = 0;
  /** Start a presentation's pass; measurements from earlier passes can no longer be stored. */
  begin(): number {
    this.latest += 1;
    return this.latest;
  }
  /** Supersede every pass in flight without starting a new one. */
  invalidate(): void {
    this.latest += 1;
  }
  /** Write `measured` into a fill `viewport` if `token` is still the latest pass. Returns whether it did. */
  store(
    token: number,
    viewport: { mode: string; width: number; height: number },
    measured: unknown,
  ): boolean {
    const size = browserMeasuredViewport(measured);
    if (token !== this.latest || !size || viewport.mode !== "fill") return false;
    viewport.width = size.width;
    viewport.height = size.height;
    return true;
  }
}

/** Native slot bounds include letterboxing; captures must contain only the scaled page. */
export function browserPageCaptureBounds(
  slot: { width: number; height: number },
  viewport: { mode: string; width: number; height: number },
): { x: number; y: number; width: number; height: number } {
  const scale =
    viewport.mode === "responsive"
      ? Math.min(1, slot.width / viewport.width, slot.height / viewport.height)
      : 1;
  return {
    x: 0,
    y: 0,
    width: Math.max(
      1,
      Math.round(viewport.mode === "responsive" ? viewport.width * scale : slot.width),
    ),
    height: Math.max(
      1,
      Math.round(viewport.mode === "responsive" ? viewport.height * scale : slot.height),
    ),
  };
}

/**
 * Map a CSS-pixel region onto the native page bounds `capturePage` expects.
 * A fill page's CSS pixels map to native ones through guest zoom alone, which
 * is current when this runs. `measured` may still describe the layout from
 * before a native resize, so fill crops only validate it. A responsive page
 * keeps the emulated layout the device-metrics override fixed, so its scale
 * comes from that layout.
 */
export function browserCropBounds(
  region: { x: number; y: number; width: number; height: number },
  page: { width: number; height: number },
  mode: string,
  zoom: number,
  measured: unknown,
): { x: number; y: number; width: number; height: number } {
  const viewport = browserMeasuredViewport(measured);
  if (!viewport || !Number.isFinite(zoom) || zoom <= 0)
    throw new Error("The browser viewport cannot be measured safely. Try resizing the browser.");
  const scaleX = mode === "fill" ? zoom : page.width / viewport.width;
  const scaleY = mode === "fill" ? zoom : page.height / viewport.height;
  const x = Math.max(0, Math.round(region.x * scaleX));
  const y = Math.max(0, Math.round(region.y * scaleY));
  const crop = {
    x,
    y,
    width: Math.min(Math.round(region.width * scaleX), page.width - x),
    height: Math.min(Math.round(region.height * scaleY), page.height - y),
  };
  if (!Object.values(crop).every(Number.isSafeInteger) || crop.width <= 0 || crop.height <= 0)
    throw new Error("The capture region is outside the browser viewport.");
  return crop;
}

/**
 * The CSS size of the page area a native capture shows, for mapping CSS rects
 * onto `capturePage` bounds. A fill page shows its native slot divided by guest
 * zoom. That is current when this runs, while `measured` may still describe the
 * layout from before a native resize, so for fill it is only validated. A
 * responsive page shows the emulated layout the device-metrics override fixed.
 */
export function browserCaptureCssViewport(
  page: { width: number; height: number },
  mode: string,
  zoom: number,
  measured: unknown,
): { width: number; height: number } | undefined {
  const viewport = browserMeasuredViewport(measured);
  if (!viewport || !Number.isFinite(zoom) || zoom <= 0) return undefined;
  return mode === "fill" ? { width: page.width / zoom, height: page.height / zoom } : viewport;
}

/** JSON preserves lone surrogates, keeping distinct profile identities isolated. */
export function browserPartition(profileId: string, incognito: boolean): string {
  const digest = createHash("sha256").update(JSON.stringify(profileId)).digest("hex").slice(0, 32);
  return `${incognito ? "" : "persist:"}aiden-browser-${incognito ? "private-" : "profile-"}${digest}`;
}

/**
 * Guest pages must look like Chromium, not Electron or Aiden. Shipping Chrome
 * reports only its major version (`Chrome/150.0.0.0`, User-Agent reduction), so
 * a full build number is itself an embedded-browser tell.
 */
export function browserGuestUserAgent(raw: string): string {
  const mozilla = raw.match(/^Mozilla\/[\d.]+/u)?.[0] ?? "Mozilla/5.0";
  const platform = raw.match(/\([^)]*\)/u)?.[0] ?? "(Macintosh; Intel Mac OS X 10_15_7)";
  const major = raw.match(/Chrome\/(\d+)/u)?.[1] ?? "142";
  return `${mozilla} ${platform} AppleWebKit/537.36 (KHTML, like Gecko) Chrome/${major}.0.0.0 Safari/537.36`;
}

const FIREFOX_91_RELEASED_AT = Date.UTC(2021, 7, 10);
// Firefox ships every four weeks; a slightly longer step never claims an unreleased version.
const FIREFOX_RELEASE_STEP_MS = 4.1 * 7 * 24 * 60 * 60 * 1000;

/**
 * accounts.google.com rejects embedded Chromium ("This browser or app may not
 * be secure") even with a clean Chrome User-Agent, but accepts a current
 * Firefox one. Other Electron browsers (Min) send this header only to that
 * host; every other request keeps the Chromium identity.
 */
export function browserGoogleSignInUserAgent(
  platform: NodeJS.Platform = process.platform,
  now = Date.now(),
): string {
  const version =
    91 + Math.max(0, Math.floor((now - FIREFOX_91_RELEASED_AT) / FIREFOX_RELEASE_STEP_MS));
  const os =
    platform === "darwin"
      ? "Macintosh; Intel Mac OS X 10.15"
      : platform === "win32"
        ? "Windows NT 10.0; Win64; x64"
        : "X11; Linux x86_64";
  return `Mozilla/5.0 (${os}; rv:${version}.0) Gecko/20100101 Firefox/${version}.0`;
}

function browserGoogleSignInRequest(value: string): boolean {
  try {
    const url = new URL(value);
    return url.protocol === "https:" && url.hostname === "accounts.google.com";
  } catch {
    return false;
  }
}

const BROWSER_GREASE_CHARS = [" ", "(", ":", "-", ".", "/", ")", ";", "=", "?", "_"];
const BROWSER_GREASE_VERSIONS = ["8", "99", "24"];

/**
 * The brand list Chromium itself exposes through `navigator.userAgentData` in
 * an unbranded build such as Electron: one GREASE brand plus "Chromium",
 * spelled and ordered from the major version as in Chromium's
 * `GenerateBrandVersionList`. The guest renderer never claims "Google Chrome",
 * so the wire headers must not either.
 */
export function browserGuestBrands(userAgent: string): Array<{ brand: string; version: string }> {
  const major = Number(userAgent.match(/Chrome\/(\d+)/u)?.[1] ?? "0");
  const chars = BROWSER_GREASE_CHARS;
  const grease = {
    brand: `Not${chars[major % chars.length]}A${chars[(major + 1) % chars.length]}Brand`,
    version: BROWSER_GREASE_VERSIONS[major % BROWSER_GREASE_VERSIONS.length],
  };
  const chromium = { brand: "Chromium", version: String(major) };
  return major % 2 === 0 ? [grease, chromium] : [chromium, grease];
}

/** Chromium sends UA Client Hints only to potentially trustworthy origins. */
function browserTrustworthyRequestUrl(value: string): boolean {
  try {
    const url = new URL(value);
    if (url.protocol === "https:" || url.protocol === "wss:") return true;
    if (url.protocol !== "http:" && url.protocol !== "ws:") return false;
    const host = url.hostname.toLowerCase();
    return (
      host === "localhost" ||
      host.endsWith(".localhost") ||
      /^127(?:\.\d+){3}$/u.test(host) ||
      host === "[::1]"
    );
  } catch {
    return false;
  }
}

/**
 * Electron emits no UA Client Hint headers, while the guest renderer still
 * exposes Chromium's `navigator.userAgentData`. Mirror only the default
 * low-entropy hints from that same metadata so `User-Agent`, `sec-ch-ua*`, and
 * page JavaScript describe one guest. High-entropy hints are never forged;
 * pages read them from `navigator.userAgentData.getHighEntropyValues()`.
 */
export function applyBrowserGuestIdentityHeaders(
  headers: Record<string, string>,
  userAgent: string,
  requestUrl: string,
  platform: NodeJS.Platform = process.platform,
  now = Date.now(),
): Record<string, string> {
  const next: Record<string, string> = {};
  for (const [key, value] of Object.entries(headers)) {
    const name = key.toLowerCase();
    if (name !== "user-agent" && !name.startsWith("sec-ch-ua")) next[key] = value;
  }
  // Firefox sends no UA Client Hints, so the Google sign-in host gets none.
  if (browserGoogleSignInRequest(requestUrl)) {
    next["User-Agent"] = browserGoogleSignInUserAgent(platform, now);
    return next;
  }
  next["User-Agent"] = userAgent;
  if (!browserTrustworthyRequestUrl(requestUrl)) return next;
  next["sec-ch-ua"] = browserGuestBrands(userAgent)
    .map(({ brand, version }) => `"${brand}";v="${version}"`)
    .join(", ");
  next["sec-ch-ua-mobile"] = "?0";
  next["sec-ch-ua-platform"] =
    platform === "darwin" ? '"macOS"' : platform === "win32" ? '"Windows"' : '"Linux"';
  return next;
}

export function browserBoundedNumber(
  value: unknown,
  min: number,
  max: number,
  label: string,
): number {
  if (typeof value !== "number" || !Number.isFinite(value) || value < min || value > max) {
    throw new Error(`${label} must be between ${min} and ${max}.`);
  }
  return value;
}

export function browserAbort(signal?: AbortSignal): void {
  if (signal?.aborted)
    throw signal.reason instanceof Error ? signal.reason : new Error("Browser action cancelled.");
}

export async function browserDeadline<T>(
  operation: Promise<T>,
  milliseconds: number,
  signal?: AbortSignal,
): Promise<T> {
  browserAbort(signal);
  let timer: ReturnType<typeof setTimeout> | undefined;
  let aborted: (() => void) | undefined;
  try {
    return await Promise.race([
      operation,
      new Promise<never>((_, reject) => {
        timer = setTimeout(() => reject(new Error("Browser action timed out.")), milliseconds);
        aborted = () =>
          reject(
            signal?.reason instanceof Error
              ? signal.reason
              : new Error("Browser action cancelled."),
          );
        signal?.addEventListener("abort", aborted, { once: true });
        if (signal?.aborted) aborted();
      }),
    ]);
  } finally {
    if (timer) clearTimeout(timer);
    if (aborted) signal?.removeEventListener("abort", aborted);
  }
}

export function browserResult(value: unknown): unknown {
  const text = JSON.stringify(value ?? null);
  if (Buffer.byteLength(text) > BROWSER_MAX_RESULT_BYTES)
    throw new Error("Browser result is too large. Return a smaller value.");
  return JSON.parse(text);
}

/** Extract only URLs printed by the workspace terminal; never scan or probe ports. */
export function browserLocalServers(output: string): Array<{ url: string; label: string }> {
  // Terminal ANSI escape sequences are data, not URL characters.
  // eslint-disable-next-line no-control-regex -- strip terminal ANSI escape sequences from browser output
  const clean = output.replace(/\x1b\[[0-?]*[ -/]*[@-~]/g, "");
  const matches =
    clean.match(
      /https?:\/\/(?:localhost|127(?:\.\d+){3}|0\.0\.0\.0|\[::1\]|\[::\])(?::\d{1,5})?(?:\/[^\s<>"'`]*)?/gi,
    ) ?? [];
  return [...new Set(matches)].slice(-12).flatMap((raw) => {
    try {
      const normalized = raw
        .replace(/0\.0\.0\.0/, "localhost")
        .replace("[::]", "[::1]")
        .replace(/[),.;]+$/, "");
      const url = browserUrl(normalized);
      return [{ url, label: new URL(url).host }];
    } catch {
      return [];
    }
  });
}

/** The most servers the panel lists under Local servers. */
export const BROWSER_SERVERS_MAX = 12;

/**
 * The panel's Local servers (design mode 2c, D12): design-mode apps first,
 * then what the terminal printed, one entry per URL (the first, so a design
 * app keeps its label), at most 12.
 */
export function mergeBrowserServers(
  design: ReadonlyArray<{ url: string; label: string }>,
  terminal: ReadonlyArray<{ url: string; label: string }>,
): Array<{ url: string; label: string }> {
  const seen = new Set<string>();
  const merged: Array<{ url: string; label: string }> = [];
  for (const server of [...design, ...terminal]) {
    if (seen.has(server.url)) continue;
    seen.add(server.url);
    merged.push({ url: server.url, label: server.label });
    if (merged.length === BROWSER_SERVERS_MAX) break;
  }
  return merged;
}

type BrowserActionSource = "user" | "agent";
type BrowserQueuedAction = { source: BrowserActionSource; cancelled: boolean };

export class BrowserActionQueue {
  private tail: Promise<unknown> = Promise.resolve();
  private readonly pending = new Set<BrowserQueuedAction>();
  private active?: { action: BrowserQueuedAction; controller: AbortController };
  get signal(): AbortSignal | undefined {
    return this.active?.controller.signal;
  }
  get busy(): boolean {
    return this.pending.size > 0 || this.active !== undefined;
  }
  /** Control revision: advances whenever an interruption takes control from the running action, or arrives while idle. */
  epoch = 0;
  /** Cancels every running and queued action, whoever started it. */
  interrupt(): void {
    this.cancel(() => true);
  }
  /**
   * Physical input in the page cancels agent work only. A person's own command
   * survives it, both while it runs and while it waits behind agent work.
   */
  interruptForHumanInput(): void {
    this.cancel((action) => action.source === "agent");
  }
  private cancel(matches: (action: BrowserQueuedAction) => boolean): void {
    for (const action of this.pending) if (matches(action)) action.cancelled = true;
    if (this.active && !matches(this.active.action)) return;
    this.epoch += 1;
    this.active?.controller.abort(
      new Error("Browser action interrupted by user input or a closed tab."),
    );
  }
  async run<T>(
    operation: (check: () => void) => Promise<T>,
    signal?: AbortSignal,
    source: BrowserActionSource = "agent",
  ): Promise<T> {
    const action: BrowserQueuedAction = { source, cancelled: false };
    this.pending.add(action);
    const check = () => {
      browserAbort(signal);
      if (action.cancelled)
        throw new Error("Browser action interrupted by user input or a closed tab.");
    };
    const next = this.tail
      .catch(() => {})
      .then(async () => {
        check();
        const active = { action, controller: new AbortController() };
        this.active = active;
        try {
          const result = await operation(check);
          check();
          return result;
        } finally {
          if (this.active === active) this.active = undefined;
        }
      })
      .finally(() => this.pending.delete(action));
    this.tail = next;
    return next;
  }
}
