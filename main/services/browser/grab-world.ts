/**
 * Element Grab's runtime runs in its own isolated world, so the page can't
 * predefine, replace or call it: a grab happens only for the person's own
 * click. Chromium keeps one isolated context per frame for each world id, so
 * the runtime installed there persists across calls for the same document.
 *
 * Electron's own preload world is 999 and DevTools' worlds sit above the
 * embedder range, so this id collides with neither.
 */
export const BROWSER_GRAB_WORLD_ID = 1_039;

/** A grab session that has waited this long for a click ends on its own. */
export const BROWSER_GRAB_IDLE_TIMEOUT_MS = 10 * 60_000;
/** Each call into the isolated runtime other than waiting for a click. */
export const BROWSER_GRAB_CALL_TIMEOUT_MS = 5_000;
/** Shift-click keeps a session going; it still ends after this many grabs. */
export const BROWSER_GRAB_MAX_PER_SESSION = 50;
/** Grabs closer together than this are dropped rather than sent to chat. */
export const BROWSER_GRAB_MIN_INTERVAL_MS = 120;

function wrapped(source: string, boot: unknown): string {
  return `((__aidenGrabBoot) => {${source}\n})(${JSON.stringify(boot)});`;
}

/** Installs the runtime in Grab's isolated world unless this document already has it there. */
export function browserGrabRuntimeScript(source: string): string {
  return `if (typeof globalThis.__aidenGrabStart !== "function") {${wrapped(source, { role: "runtime" })}}`;
}

/**
 * The framework inspector for one session, in the page's own world. Whatever
 * it reports is page-controlled data, like everything else the page renders.
 */
export function browserGrabInspectorScript(source: string, channel: string): string {
  return wrapped(source, { role: "inspector", channel });
}

export function browserGrabStartScript(options: { accent: { bg: string; fg: string }; inspectorChannel: string }): string {
  return `globalThis.__aidenGrabStart(${JSON.stringify(options)})`;
}

/** Bounds how many grabs one session may send to chat, and how fast. */
export class BrowserGrabBudget {
  private count = 0;
  private last = Number.NEGATIVE_INFINITY;

  constructor(
    private readonly now: () => number = Date.now,
    private readonly max = BROWSER_GRAB_MAX_PER_SESSION,
    private readonly minInterval = BROWSER_GRAB_MIN_INTERVAL_MS,
  ) {}

  /** `send` to deliver it, `drop` to skip it and keep going, `end` to deliver it and stop the session. */
  admit(): "send" | "drop" | "end" {
    const at = this.now();
    if (at - this.last < this.minInterval) return "drop";
    this.last = at;
    this.count += 1;
    return this.count >= this.max ? "end" : "send";
  }
}
