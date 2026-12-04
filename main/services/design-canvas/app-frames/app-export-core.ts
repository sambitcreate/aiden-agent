// What a live app frame's Download decides (design mode v2 Phase 3a, D18,
// S73), apart from the window itself (app-export.ts), so it can be tested
// without Electron.
//
// The export window is hidden, sandboxed, has no preload and shows no
// dialog, on the default session so cookies and storage match the canvas.
// Its web contents is registered as an export window for the render's whole
// life, so the network policy (the CSP `sandbox` header, the cancel rules),
// the permission layer and the download cancel all apply to it. It renders
// at zoom 1, set on each commit; PNGs are 1× (Task 2's probe 9: device
// emulation doesn't raise `capturePage`'s pixels).

/** Probe 9: `capturePage` stays at 1× under device emulation, so PNGs are 1×. */
export const APP_EXPORT_DEVICE_SCALE = 1;
/** The app has started no request for this long: it has settled. */
export const APP_EXPORT_QUIET_MS = 500;
/** A cold compile gets this long to settle before the frame is drawn anyway. */
export const APP_EXPORT_SETTLE_CAP_MS = 15_000;
/** The whole render gives up after this long. */
export const APP_EXPORT_TIMEOUT_MS = 30_000;

export type AppExportViewport = { width: number; height: number };

/** The hidden export window's options: no `session` or `partition` means the default session. */
export function appExportWindowOptions(viewport: AppExportViewport) {
  return {
    show: false,
    width: viewport.width,
    height: viewport.height,
    useContentSize: true,
    paintWhenInitiallyHidden: true,
    enableLargerThanScreen: true,
    skipTaskbar: true,
    focusable: false,
    webPreferences: {
      sandbox: true,
      contextIsolation: true,
      nodeIntegration: false,
      backgroundThrottling: false,
      spellcheck: false,
      disableDialogs: true,
      zoomFactor: 1,
    },
  } as const;
}

/** The PNG's pixels: the viewport's width, the page's height (at least the viewport's), at 1×. */
export function appExportPixels(
  viewport: AppExportViewport,
  pageHeight: number,
  maxHeight: number,
): { width: number; height: number } {
  const height = Number.isFinite(pageHeight) ? Math.ceil(pageHeight) : viewport.height;
  return {
    width: viewport.width * APP_EXPORT_DEVICE_SCALE,
    height: Math.min(maxHeight, Math.max(viewport.height, height)) * APP_EXPORT_DEVICE_SCALE,
  };
}

type NavigationDetails = { url: string; isMainFrame: boolean; preventDefault(): void };

type ExportContents = {
  on(event: "did-navigate", listener: () => void): unknown;
  on(
    event: "will-navigate" | "will-redirect" | "will-frame-navigate",
    listener: (details: NavigationDetails) => void,
  ): unknown;
  on(
    event: "select-bluetooth-device",
    listener: (
      event: { preventDefault(): void },
      devices: unknown[],
      callback: (deviceId: string) => void,
    ) => void,
  ): unknown;
  setZoomFactor(factor: number): void;
  setWindowOpenHandler(handler: () => { action: "deny" }): void;
  setWebRTCIPHandlingPolicy(policy: "disable_non_proxied_udp"): void;
};

function originOf(url: string): string | null {
  try {
    return new URL(url).origin;
  } catch {
    return null;
  }
}

/**
 * The export window's navigation rules: zoom 1 on every commit; the page may
 * not navigate itself, open windows or pick a Bluetooth device; a main-frame redirect may land only on
 * the app's own origin; the first main-frame load is the only one allowed,
 * and frames inside the app draw empty (S65).
 */
export function guardAppExportContents(
  contents: ExportContents,
  appOrigin: string,
): { markLoaded(): void } {
  let loaded = false;
  contents.setWebRTCIPHandlingPolicy("disable_non_proxied_udp");
  contents.setWindowOpenHandler(() => ({ action: "deny" }));
  // A web contents event, not the session's: without preventDefault Electron
  // picks the first device. The main window does the same (D8).
  contents.on("select-bluetooth-device", (event, _devices, callback) => {
    event.preventDefault();
    callback("");
  });
  // The default session keeps zoom per host, and in development the app's
  // host is also the main window's, so the zoom is set again on each commit.
  contents.on("did-navigate", () => contents.setZoomFactor(1));
  contents.on("will-navigate", (details) => details.preventDefault());
  contents.on("will-redirect", (details) => {
    if (!details.isMainFrame || originOf(details.url) !== appOrigin) details.preventDefault();
  });
  contents.on("will-frame-navigate", (details) => {
    if (loaded || !details.isMainFrame || originOf(details.url) !== appOrigin)
      details.preventDefault();
  });
  return { markLoaded: () => (loaded = true) };
}

/** The render's own time limit ran out (S147); an abort is the caller's AbortError instead. */
export class AppExportTimeout extends Error {
  constructor() {
    super("The app took too long to draw.");
    this.name = "AppExportTimeout";
  }
}

function abortError(signal: AbortSignal): Error {
  const reason: unknown = signal.reason;
  if (reason instanceof Error && reason.name === "AbortError") return reason;
  const error = new Error("The operation was aborted.");
  error.name = "AbortError";
  return error;
}

/** A sleep that ends early, with its timer cleared, when `signal` aborts (S147). */
export function abortableSleep(ms: number, signal?: AbortSignal): Promise<void> {
  return new Promise((resolve) => {
    if (signal?.aborted) {
      resolve();
      return;
    }
    const done = () => {
      clearTimeout(timer);
      signal?.removeEventListener("abort", done);
      resolve();
    };
    const timer = setTimeout(done, ms);
    signal?.addEventListener("abort", done, { once: true });
  });
}

/**
 * Runs `work` with `contentsId` registered as an export window, giving up
 * after `timeoutMs`; it is unregistered on success, failure and timeout. With
 * no registry (the network policy isn't installed) nothing is drawn.
 *
 * 4a (S147): `work` gets a signal aborted by the caller's `signal`, by the
 * timeout, or once this returns, so its waits stop and the window can close.
 * A timeout rejects with `AppExportTimeout`, the caller's abort with its
 * AbortError; an already-aborted signal refuses before registering.
 */
export async function withAppExportRegistration<T>(
  registry: { addExportContents(webContentsId: number): () => void } | null,
  contentsId: number,
  work: (signal: AbortSignal) => Promise<T>,
  options: {
    timeoutMs?: number;
    schedule?: (callback: () => void, ms: number) => { cancel(): void };
    signal?: AbortSignal;
  } = {},
): Promise<T> {
  if (!registry)
    throw new Error("Live app frames can't be drawn before the network policy is installed.");
  const caller = options.signal;
  if (caller?.aborted) throw abortError(caller);
  const inner = new AbortController();
  const remove = registry.addExportContents(contentsId);
  const schedule =
    options.schedule ??
    ((callback: () => void, ms: number) => {
      const timer = setTimeout(callback, ms);
      return { cancel: () => clearTimeout(timer) };
    });
  let timer: { cancel(): void } | undefined;
  let onAbort: (() => void) | undefined;
  const stopped = new Promise<never>((_resolve, reject) => {
    timer = schedule(() => {
      reject(new AppExportTimeout());
      inner.abort();
    }, options.timeoutMs ?? APP_EXPORT_TIMEOUT_MS);
    if (caller) {
      onAbort = () => {
        reject(abortError(caller));
        inner.abort();
      };
      caller.addEventListener("abort", onAbort, { once: true });
    }
  });
  // Started inside a promise, so a `work` that throws before returning one still cleans up.
  const running = Promise.resolve().then(() => work(inner.signal));
  // A late loadURL or executeJavaScript rejection after the race is decided is handled here.
  running.catch(() => undefined);
  try {
    return await Promise.race([running, stopped]);
  } finally {
    timer?.cancel();
    if (caller && onAbort) caller.removeEventListener("abort", onAbort);
    inner.abort();
    remove();
  }
}

/**
 * Waits until the window has started no request for `quietMs` (counting from
 * `startedAt` when it has started none), or `capMs` has passed since then.
 * An aborted `signal` stops the loop with its AbortError (S147).
 */
export async function waitForQuietNetwork(options: {
  lastRequestAt(): number | undefined;
  now(): number;
  sleep(ms: number, signal?: AbortSignal): Promise<void>;
  startedAt?: number;
  quietMs?: number;
  capMs?: number;
  signal?: AbortSignal;
}): Promise<"quiet" | "cap"> {
  const quietMs = options.quietMs ?? APP_EXPORT_QUIET_MS;
  const capMs = options.capMs ?? APP_EXPORT_SETTLE_CAP_MS;
  const startedAt = options.startedAt ?? options.now();
  const { signal } = options;
  for (;;) {
    if (signal?.aborted) throw abortError(signal);
    const now = options.now();
    const last = Math.max(startedAt, options.lastRequestAt() ?? startedAt);
    if (now - last >= quietMs) return "quiet";
    if (now - startedAt >= capMs) return "cap";
    await options.sleep(
      Math.max(1, Math.min(quietMs - (now - last), capMs - (now - startedAt))),
      signal,
    );
  }
}

/** Waits for fonts and two frames, so what is captured or inspected is what a person would see. */
export const APP_EXPORT_SETTLE_SCRIPT = `new Promise((resolve) => {
  const settle = () => requestAnimationFrame(() => requestAnimationFrame(() => setTimeout(resolve, 100)));
  if (document.fonts && document.fonts.ready) document.fonts.ready.then(settle, settle); else settle();
})`;

/**
 * The one script an export window runs besides the settle: the frame's dark
 * look, as the bridge's `set-scheme` sets it.
 */
export const APP_EXPORT_DARK_SCRIPT = `(() => {
  const root = document.documentElement;
  if (!root) return;
  root.style.colorScheme = "dark";
  root.setAttribute("data-theme", "dark");
  root.classList.add("dark");
})()`;

// ── Phase 6c (S441, S442): offscreen component card snapshots ──

/** Maximum encoded PNG size for an offscreen component snapshot (512 KiB, S442). */
export const COMPONENT_SNAPSHOT_MAX_BYTES = 512 * 1024;
/** Per-card offscreen capture timeout (S441). */
export const COMPONENT_SNAPSHOT_TIMEOUT_MS = 15_000;
/** Quiet-network window for a component card offscreen capture (S441). */
export const COMPONENT_SNAPSHOT_QUIET_MS = 250;
/** Upper bound on waiting for a component card's network to go quiet (S441). */
export const COMPONENT_SNAPSHOT_SETTLE_CAP_MS = 8_000;
/** Maximum iterative NativeImage.resize steps to fit within 512 KiB (S442). */
export const COMPONENT_SNAPSHOT_MAX_DOWNSCALE_STEPS = 6;
/** Minimum side length in pixels below which iterative downscaling stops (S442). */
export const COMPONENT_SNAPSHOT_MIN_SIDE = 32;
/** Pre-encode pixel budget (~2 MP, e.g. 1920×1080) to keep main-thread PNG encodes bounded on huge captures. */
export const COMPONENT_SNAPSHOT_MAX_PIXELS = 2_073_600;

/**
 * Verifies a component card actually mounted non-empty DOM or text inside
 * `#aiden-card-root` without triggering the card error boundary before capturing (S441, m3).
 */
export const COMPONENT_SNAPSHOT_READY_SCRIPT =
  '(() => { const r = document.querySelector("#aiden-card-root"); return Boolean(r && (r.firstElementChild || r.textContent?.trim())) && !window.__aidenLastCardError && !document.querySelector("[data-aiden-card-error]"); })()';

/** Structural subset of Electron's NativeImage needed by `encodeBoundedSnapshotPng`. */
export interface SnapshotNativeImage {
  isEmpty(): boolean;
  getSize(): { width: number; height: number };
  resize(options: {
    width: number;
    height: number;
    quality?: "good" | "better" | "best";
  }): SnapshotNativeImage;
  toPNG(): Buffer;
}

export type BoundedSnapshotPngResult =
  | { ok: true; png: Buffer; width: number; height: number; bytes: number; downscaled: boolean }
  | { ok: false; reason: "empty" | "too-large" };

/**
 * Encodes `image` as a PNG within `maxBytes` (default 512 KiB), pre-scaling
 * captures above `COMPONENT_SNAPSHOT_MAX_PIXELS` before the first PNG encode
 * and then iteratively downscaling via `NativeImage.resize` while preserving
 * aspect ratio (S442).
 * Returns `{ ok: false, reason: "too-large" }` if still over cap after all steps.
 */
export function encodeBoundedSnapshotPng(
  image: SnapshotNativeImage,
  maxBytes = COMPONENT_SNAPSHOT_MAX_BYTES,
): BoundedSnapshotPngResult {
  if (image.isEmpty()) return { ok: false, reason: "empty" };
  let current = image;
  let size = current.getSize();
  let downscaled = false;
  if (size.width * size.height > COMPONENT_SNAPSHOT_MAX_PIXELS) {
    const ratio = Math.sqrt(COMPONENT_SNAPSHOT_MAX_PIXELS / (size.width * size.height));
    const nextW = Math.max(COMPONENT_SNAPSHOT_MIN_SIDE, Math.round(size.width * ratio));
    const nextH = Math.max(COMPONENT_SNAPSHOT_MIN_SIDE, Math.round(size.height * ratio));
    if (nextW < size.width || nextH < size.height) {
      current = current.resize({ width: nextW, height: nextH, quality: "good" });
      size = current.getSize();
      downscaled = true;
    }
  }
  let png = current.toPNG();
  for (
    let step = 0;
    step < COMPONENT_SNAPSHOT_MAX_DOWNSCALE_STEPS && png.byteLength > maxBytes;
    step += 1
  ) {
    if (size.width <= COMPONENT_SNAPSHOT_MIN_SIDE || size.height <= COMPONENT_SNAPSHOT_MIN_SIDE)
      break;
    const ratio = Math.max(0.25, Math.min(0.85, Math.sqrt(maxBytes / png.byteLength) * 0.85));
    const nextW = Math.max(1, Math.round(size.width * ratio));
    const nextH = Math.max(1, Math.round(size.height * ratio));
    if (nextW >= size.width && nextH >= size.height) break;
    current = current.resize({ width: nextW, height: nextH, quality: "good" });
    png = current.toPNG();
    size = current.getSize();
    downscaled = true;
  }
  if (png.byteLength > maxBytes) return { ok: false, reason: "too-large" };
  return {
    ok: true,
    png,
    width: size.width,
    height: size.height,
    bytes: png.byteLength,
    downscaled,
  };
}
