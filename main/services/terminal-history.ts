// Per-workspace terminal output history with control-sequence sanitization.
//
// PTY data arrives as a raw byte stream that mixes visible text with device
// control sequences. Replaying that stream verbatim — on terminal reopen, or
// when the renderer re-hydrates from snapshot — replays device *queries* too,
// and the shell answers them by echoing junk at the prompt. This store strips
// query/reply traffic (CSI/DCS/OSC) before persisting or returning history, so
// what gets replayed is only what the user actually saw.
//
// The store is deliberately network-free and synchronous-safe: it debounces
// disk writes per workspace so a noisy `npm install` doesn't thrash, and every
// write is best-effort (a terminal must never block or fail on disk trouble).

import * as fs from "fs/promises";
import * as path from "path";
import { createHash } from "node:crypto";
import { ensureUserDataDir } from "./data-store.js";
import type { TerminalHistoryStoreLike } from "./terminal.js";

export const MAX_HISTORY_LINES = 5_000;
export const MAX_HISTORY_CHARS = 200_000;
const PERSIST_DEBOUNCE_MS = 1_500;

export interface TerminalHistoryStoreOptions {
  /** Directory holding one `<safe-id>.log` per workspace. */
  logsDir: string;
  /** Override for tests; production resolves via ensureUserDataDir. */
  maxLines?: number;
  /** Hard memory and disk bound, including histories without line breaks. */
  maxChars?: number;
  /** Test seam for the debounce window. */
  debounceMs?: number;
  /** Test seam: custom timers. */
  schedule?: (fn: () => void, ms: number) => () => void;
  /** Test seam for deterministic write-race coverage. */
  writeFile?: (filePath: string, history: string) => Promise<void>;
  /** Test seam for incremental append coverage. */
  appendFile?: (filePath: string, chunk: string) => Promise<void>;
}

/**
 * Strip device-query and device-reply escape sequences from a chunk of PTY
 * output, carrying any half-sequence across chunk boundaries via
 * `pendingControlSequence`. Returns the sanitized visible text and the new
 * pending prefix to feed into the next call.
 *
 * Stripped (so a replayed history cannot trigger a fresh shell reply):
 *   - CSI cursor-position reports (…R), device-status (…n),
 *     device-attributes (…c), DECRQM/DECRPM (…$p/…$y), XTVERSION (>q),
 *     Kitty keyboard (?u).
 *   - DCS DECRQSS ($q) and XTGETTCAP (+q) queries and their replies.
 *   - OSC foreground/background/color queries (10;? / 11;? / rgb:…).
 * Benign sequences (SGR colors, cursor moves, DECSTR, etc.) are preserved.
 *
 * Ported from t3code's `sanitizeTerminalHistoryChunk` (Manager.ts:953).
 */
function isControlSequenceStart(codePoint: number): boolean {
  return (
    codePoint === 0x1b ||
    codePoint === 0x9b ||
    codePoint === 0x9d ||
    codePoint === 0x90 ||
    codePoint === 0x9e ||
    codePoint === 0x9f
  );
}

export function sanitizeTerminalHistoryChunk(
  pendingControlSequence: string,
  data: string,
): { visibleText: string; pendingControlSequence: string } {
  const input = pendingControlSequence ? `${pendingControlSequence}${data}` : data;
  let visibleText = "";
  let runStart = 0;
  let index = 0;

  const flushRunUntil = (end: number) => {
    if (end > runStart) {
      visibleText += input.slice(runStart, end);
    }
  };

  while (index < input.length) {
    const codePoint = input.charCodeAt(index);

    // ESC (0x1b) introduces a multi-byte escape sequence.
    if (codePoint === 0x1b) {
      const nextCodePoint = input.charCodeAt(index + 1);
      if (Number.isNaN(nextCodePoint)) {
        flushRunUntil(index);
        return { visibleText, pendingControlSequence: input.slice(index) };
      }

      // CSI: ESC [ …final-byte (0x40..0x7e).
      if (nextCodePoint === 0x5b) {
        let cursor = index + 2;
        while (cursor < input.length) {
          if (isCsiFinalByte(input.charCodeAt(cursor))) {
            const body = input.slice(index + 2, cursor);
            const stripped = shouldStripCsiSequence(body, input[cursor] ?? "");
            if (stripped) {
              flushRunUntil(index);
              index = cursor + 1;
              runStart = index;
            } else {
              index = cursor + 1;
            }
            break;
          }
          cursor += 1;
        }
        if (cursor >= input.length) {
          flushRunUntil(index);
          return { visibleText, pendingControlSequence: input.slice(index) };
        }
        continue;
      }

      // String-terminated sequences: OSC (]), DCS (P), SOS (^), PM (^), APC (_).
      if (
        nextCodePoint === 0x5d ||
        nextCodePoint === 0x50 ||
        nextCodePoint === 0x5e ||
        nextCodePoint === 0x5f
      ) {
        const terminatorIndex = findStringTerminatorIndex(input, index + 2);
        if (terminatorIndex === null) {
          flushRunUntil(index);
          return { visibleText, pendingControlSequence: input.slice(index) };
        }
        const content = stripStringTerminator(input.slice(index + 2, terminatorIndex));
        const strip =
          (nextCodePoint === 0x5d && shouldStripOscSequence(content)) ||
          (nextCodePoint === 0x50 && shouldStripDcsSequence(content));
        if (strip) {
          flushRunUntil(index);
          index = terminatorIndex;
          runStart = index;
        } else {
          index = terminatorIndex;
        }
        continue;
      }

      // ESC + intermediate (0x20..0x2f) + final (0x30..0x7e): e.g. ESC ! p.
      const escapeSequenceEndIndex = findEscapeSequenceEndIndex(input, index + 1);
      if (escapeSequenceEndIndex === null) {
        flushRunUntil(index);
        return { visibleText, pendingControlSequence: input.slice(index) };
      }
      index = escapeSequenceEndIndex;
      continue;
    }

    // C1 CSI (0x9b) — the single-byte form of ESC [.
    if (codePoint === 0x9b) {
      let cursor = index + 1;
      while (cursor < input.length) {
        if (isCsiFinalByte(input.charCodeAt(cursor))) {
          const body = input.slice(index + 1, cursor);
          if (shouldStripCsiSequence(body, input[cursor] ?? "")) {
            flushRunUntil(index);
            index = cursor + 1;
            runStart = index;
          } else {
            index = cursor + 1;
          }
          break;
        }
        cursor += 1;
      }
      if (cursor >= input.length) {
        flushRunUntil(index);
        return { visibleText, pendingControlSequence: input.slice(index) };
      }
      continue;
    }

    // C1 OSC/DCS/SOS/PM/APC single-byte forms.
    if (codePoint === 0x9d || codePoint === 0x90 || codePoint === 0x9e || codePoint === 0x9f) {
      const terminatorIndex = findStringTerminatorIndex(input, index + 1);
      if (terminatorIndex === null) {
        flushRunUntil(index);
        return { visibleText, pendingControlSequence: input.slice(index) };
      }
      const content = stripStringTerminator(input.slice(index + 1, terminatorIndex));
      const strip =
        (codePoint === 0x9d && shouldStripOscSequence(content)) ||
        (codePoint === 0x90 && shouldStripDcsSequence(content));
      if (strip) {
        flushRunUntil(index);
        index = terminatorIndex;
        runStart = index;
      } else {
        index = terminatorIndex;
      }
      continue;
    }

    let runEnd = index + 1;
    while (runEnd < input.length && !isControlSequenceStart(input.charCodeAt(runEnd))) {
      runEnd += 1;
    }
    index = runEnd;
  }

  if (runStart === 0) {
    return { visibleText: input, pendingControlSequence: "" };
  }
  flushRunUntil(input.length);
  return { visibleText, pendingControlSequence: "" };
}

function isCsiFinalByte(codePoint: number): boolean {
  return codePoint >= 0x40 && codePoint <= 0x7e;
}

function shouldStripCsiSequence(body: string, finalByte: string): boolean {
  // Device-status report (CSI … n).
  if (finalByte === "n") return true;
  // Cursor-position report (CSI row ; col R).
  if (finalByte === "R" && /^[0-9;?]*$/.test(body)) return true;
  // Device-attributes report (CSI … c).
  if (finalByte === "c" && /^[>0-9;?]*$/.test(body)) return true;
  // DECRQM mode queries (…$p) and DECRPM replies (…$y). The `$` guard keeps
  // setters like DECSTR (!p) and DECSCL ("p) intact.
  if ((finalByte === "p" || finalByte === "y") && /^[0-9;?]*\$$/.test(body)) return true;
  // XTVERSION query (>q). DECSCUSR (space-intermediate q) stays.
  if (finalByte === "q" && /^>[0-9;]*$/.test(body)) return true;
  // Kitty keyboard protocol query/reply (?u). Restore-cursor (bare u) stays.
  if (finalByte === "u" && body.startsWith("?")) return true;
  return false;
}

// DECRQSS ($q) and XTGETTCAP (+q) queries plus their replies ([01]$r / [01]+r):
// pure request/response traffic with no visual value.
function shouldStripDcsSequence(content: string): boolean {
  return /^[01]?[$+][qr]/.test(content);
}

// OSC 10/11/12 foreground/background/cursor color queries and rgb: replies.
function shouldStripOscSequence(content: string): boolean {
  return /^(10|11|12);(?:\?|rgb:)/.test(content);
}

function stripStringTerminator(value: string): string {
  if (value.endsWith("\u001b\\")) return value.slice(0, -2);
  const last = value.length > 0 ? value[value.length - 1] : "";
  if (last === "\u0007" || last === "\u009c") return value.slice(0, -1);
  return value;
}

function findStringTerminatorIndex(input: string, start: number): number | null {
  for (let index = start; index < input.length; index += 1) {
    const codePoint = input.charCodeAt(index);
    // BEL (0x07) or ST (0x9c) terminate.
    if (codePoint === 0x07 || codePoint === 0x9c) return index + 1;
    // ESC \ (0x1b 0x5c) terminates.
    if (codePoint === 0x1b && input.charCodeAt(index + 1) === 0x5c) return index + 2;
  }
  return null;
}

function isEscapeIntermediateByte(codePoint: number): boolean {
  return codePoint >= 0x20 && codePoint <= 0x2f;
}

function isEscapeFinalByte(codePoint: number): boolean {
  return codePoint >= 0x30 && codePoint <= 0x7e;
}

function findEscapeSequenceEndIndex(input: string, start: number): number | null {
  let cursor = start;
  while (cursor < input.length && isEscapeIntermediateByte(input.charCodeAt(cursor))) {
    cursor += 1;
  }
  if (cursor >= input.length) return null;
  return isEscapeFinalByte(input.charCodeAt(cursor)) ? cursor + 1 : start + 1;
}

/**
 * Keep only the most recent `maxLines` lines so a long-running terminal does
 * not grow without bound. A trailing newline is preserved if present.
 */
export function capHistory(
  history: string,
  maxLines: number,
  maxChars = MAX_HISTORY_CHARS,
): string {
  if (history.length === 0) return history;
  const hasTrailingNewline = history.endsWith("\n");
  if (maxLines <= 0) {
    return (hasTrailingNewline ? "\n" : "").slice(-maxChars);
  }
  const minStart = Math.max(0, history.length - maxChars);
  let searchPos = hasTrailingNewline ? history.length - 2 : history.length - 1;
  let linesCount = 0;
  let start = 0;
  while (searchPos >= minStart) {
    const newlineIndex = history.lastIndexOf("\n", searchPos);
    if (newlineIndex === -1 || newlineIndex < minStart) {
      if (newlineIndex === minStart) {
        linesCount += 1;
        start = newlineIndex + 1;
      }
      break;
    }
    linesCount += 1;
    if (linesCount >= maxLines) {
      start = newlineIndex + 1;
      break;
    }
    searchPos = newlineIndex - 1;
  }
  // If we stopped early because we reached minStart before finding maxLines newlines,
  // start stays 0 and slice(-maxChars) yields the trailing maxChars characters cleanly.
  if (start > 0) {
    const capped = history.slice(start);
    return capped.length > maxChars ? capped.slice(-maxChars) : capped;
  }
  return history.length > maxChars ? history.slice(-maxChars) : history;
}

function safeWorkspaceId(workspaceId: string): string {
  return createHash("sha256").update(workspaceId).digest("hex");
}

interface PendingWorkspaceState {
  /** Sanitized history accumulated since the last disk write. */
  history: string;
  /** Sanitized visible text not yet appended to disk. */
  pendingAppend: string;
  /** Characters currently on disk for this workspace's log file. */
  diskChars: number;
  /** True once the on-disk file has been read or written by this instance. */
  fileInitialized: boolean;
  /** Observed file identity/byte size for the default filesystem append path. */
  diskFileIdentity?: { dev: number; ino: number; size: number };
  /** True when the on-disk file must be compacted/rewritten rather than appended. */
  needsFullRewrite: boolean;
  /** Carried half-sequence across chunk boundaries. */
  pendingControlSequence: string;
  /** Pending debounced write canceller. */
  cancel: () => void;
  /** True when a write is scheduled but has not fired yet. */
  writeScheduled: boolean;
  /** Monotonic in-memory content revision. */
  revision: number;
  /** True when `history` has grown since it was last capped. */
  uncapped?: boolean;
  /** Latest revision handed to the best-effort disk writer. */
  persistedRevision: number;
  /** The one serialized disk write, if any. */
  writeInFlight?: Promise<void>;
}

export class TerminalHistoryStore implements TerminalHistoryStoreLike {
  private readonly maxLines: number;
  private readonly maxChars: number;
  private readonly debounceMs: number;
  private readonly schedule: (fn: () => void, ms: number) => () => void;
  private readonly writeFile: (filePath: string, history: string) => Promise<void>;
  private readonly appendFile?: (filePath: string, chunk: string) => Promise<void>;
  private readonly usesDefaultFs: boolean;
  private readonly pending = new Map<string, PendingWorkspaceState>();

  constructor(private readonly options: TerminalHistoryStoreOptions) {
    this.maxLines = options.maxLines ?? MAX_HISTORY_LINES;
    this.maxChars = options.maxChars ?? MAX_HISTORY_CHARS;
    this.debounceMs = options.debounceMs ?? PERSIST_DEBOUNCE_MS;
    this.schedule =
      options.schedule ??
      ((fn, ms) => {
        const handle = setTimeout(fn, ms);
        return () => clearTimeout(handle);
      });
    this.usesDefaultFs = options.writeFile === undefined && options.appendFile === undefined;
    this.writeFile =
      options.writeFile ?? ((filePath, history) => fs.writeFile(filePath, history, "utf8"));
    // Keep custom writeFile-only test seams exercising full writes unless appendFile is also provided.
    this.appendFile =
      options.appendFile ??
      (options.writeFile ? undefined : (filePath, chunk) => fs.appendFile(filePath, chunk, "utf8"));
  }

  /** Create the default store rooted at `<userData>/terminal-history`. */
  static async create(): Promise<TerminalHistoryStore> {
    const logsDir = await ensureUserDataDir("terminal-history");
    return new TerminalHistoryStore({ logsDir });
  }

  async read(workspaceId: string): Promise<string> {
    const state = this.pending.get(workspaceId);
    if (state) return this.cappedHistory(state);
    let history = "";
    let diskChars = 0;
    let fileInitialized = false;
    let diskFileIdentity: { dev: number; ino: number; size: number } | undefined;
    try {
      const file = path.join(this.options.logsDir, `${safeWorkspaceId(workspaceId)}.log`);
      const raw = await fs.readFile(file, "utf8");
      diskChars = raw.length;
      if (this.usesDefaultFs) {
        const info = await fs.lstat(file);
        if (
          !info.isSymbolicLink() &&
          info.isFile() &&
          info.size === Buffer.byteLength(raw, "utf8")
        ) {
          diskFileIdentity = { dev: info.dev, ino: info.ino, size: info.size };
          fileInitialized = true;
        }
      } else {
        fileInitialized = true;
      }
      history = capHistory(raw, this.maxLines, this.maxChars);
    } catch {
      // Missing or unreadable history is a safe empty starting point.
    }
    const existing = this.pending.get(workspaceId);
    if (existing) return this.cappedHistory(existing);
    this.pending.set(workspaceId, {
      history,
      pendingAppend: "",
      diskChars,
      fileInitialized,
      diskFileIdentity,
      needsFullRewrite: false,
      pendingControlSequence: "",
      cancel: () => {},
      writeScheduled: false,
      revision: 0,
      persistedRevision: 0,
    });
    return history;
  }

  private cappedHistory(state: PendingWorkspaceState): string {
    if (state.uncapped) {
      state.history = capHistory(state.history, this.maxLines, this.maxChars);
      state.uncapped = false;
    }
    return state.history;
  }

  append(workspaceId: string, data: string): void {
    let state = this.pending.get(workspaceId);
    if (!state) {
      state = {
        history: "",
        pendingAppend: "",
        diskChars: 0,
        fileInitialized: false,
        needsFullRewrite: true,
        pendingControlSequence: "",
        cancel: () => {},
        writeScheduled: false,
        revision: 0,
        persistedRevision: 0,
      };
      this.pending.set(workspaceId, state);
    }
    const sanitized = sanitizeTerminalHistoryChunk(state.pendingControlSequence, data);
    state.pendingControlSequence = sanitized.pendingControlSequence;
    if (sanitized.visibleText.length > 0) {
      // Capping re-splits the whole history, so it runs on read, on the
      // debounced write, or once the uncapped tail doubles — not per chunk.
      state.history += sanitized.visibleText;
      state.uncapped = true;
      if (state.history.length > this.maxChars * 2) this.cappedHistory(state);
      if (
        !state.needsFullRewrite &&
        state.pendingAppend.length + sanitized.visibleText.length <= this.maxChars
      ) {
        state.pendingAppend += sanitized.visibleText;
      } else {
        state.needsFullRewrite = true;
        state.pendingAppend = "";
      }
      state.revision += 1;
      this.scheduleDebouncedWrite(workspaceId);
    }
  }

  async flush(workspaceId: string): Promise<void> {
    const state = this.pending.get(workspaceId);
    if (!state) return;
    while (this.pending.get(workspaceId) === state) {
      if (state.writeScheduled) {
        state.cancel();
        state.writeScheduled = false;
      }
      await this.persist(workspaceId);
      if (
        !state.writeScheduled &&
        !state.writeInFlight &&
        state.persistedRevision >= state.revision
      ) {
        return;
      }
    }
  }

  async flushAll(): Promise<void> {
    await Promise.all([...this.pending.keys()].map((workspaceId) => this.flush(workspaceId)));
  }

  async clear(workspaceId: string): Promise<void> {
    const state = this.pending.get(workspaceId);
    if (state) {
      state.cancel();
      this.pending.delete(workspaceId);
      await state.writeInFlight;
    }
    try {
      await fs.unlink(path.join(this.options.logsDir, `${safeWorkspaceId(workspaceId)}.log`));
    } catch {
      // Already absent or unreadable — clearing is idempotent.
    }
  }

  /**
   * Erase every workspace's scrollback. Each pending entry is dropped before its
   * in-flight write settles, so a debounced write from the old state can neither
   * run nor be scheduled again, and no later flush recreates what was removed.
   */
  async clearAll(): Promise<void> {
    const states = [...this.pending.values()];
    this.pending.clear();
    for (const state of states) state.cancel();
    await Promise.all(states.map((state) => state.writeInFlight));
    let names: string[];
    try {
      names = await fs.readdir(this.options.logsDir);
    } catch {
      return;
    }
    for (const name of names) {
      if (!name.endsWith(".log")) continue;
      try {
        await fs.unlink(path.join(this.options.logsDir, name));
      } catch {
        // A file that vanished concurrently is already gone.
      }
    }
  }

  private scheduleDebouncedWrite(workspaceId: string): void {
    const state = this.pending.get(workspaceId);
    if (!state || state.writeScheduled) return;
    state.writeScheduled = true;
    state.cancel = this.schedule(() => {
      state.writeScheduled = false;
      void this.persist(workspaceId);
    }, this.debounceMs);
  }

  private async persist(workspaceId: string): Promise<void> {
    const state = this.pending.get(workspaceId);
    if (!state) return;
    if (state.writeInFlight) {
      await state.writeInFlight;
      return;
    }
    if (state.persistedRevision >= state.revision) return;
    const revision = state.revision;
    const file = path.join(this.options.logsDir, `${safeWorkspaceId(workspaceId)}.log`);
    const canAppend =
      this.appendFile !== undefined &&
      state.fileInitialized &&
      !state.needsFullRewrite &&
      state.pendingAppend.length > 0 &&
      state.diskChars + state.pendingAppend.length <= this.maxChars * 2;
    const delta = canAppend ? state.pendingAppend : "";
    const fullHistory = canAppend ? undefined : this.cappedHistory(state);
    state.pendingAppend = "";
    state.needsFullRewrite = false;
    let writtenRevision = revision;
    const operation = Promise.resolve()
      .then(async () => {
        if (canAppend && this.appendFile) {
          try {
            if (this.usesDefaultFs) {
              if (!state.diskFileIdentity) {
                throw new Error("Terminal history target identity is unknown.");
              }
              const current = await fs.lstat(file);
              if (
                current.isSymbolicLink() ||
                !current.isFile() ||
                current.dev !== state.diskFileIdentity.dev ||
                current.ino !== state.diskFileIdentity.ino ||
                current.size !== state.diskFileIdentity.size
              ) {
                throw new Error("Terminal history target changed externally.");
              }
            }
            await this.appendFile(file, delta);
            state.diskChars += delta.length;
            if (this.usesDefaultFs) {
              const post = await fs.lstat(file);
              if (!post.isSymbolicLink() && post.isFile()) {
                state.diskFileIdentity = { dev: post.dev, ino: post.ino, size: post.size };
              } else {
                state.diskFileIdentity = undefined;
                state.fileInitialized = false;
              }
            }
            return;
          } catch {
            // File/directory may have been cleared, truncated, or replaced externally;
            // fall back to a full rewrite of the in-memory history.
            state.fileInitialized = false;
            state.diskFileIdentity = undefined;
          }
        }
        let snapshot: string;
        if (fullHistory !== undefined) {
          snapshot = fullHistory;
        } else {
          // Capturing the latest history on append fallback includes any chunks
          // that arrived while appendFile was awaiting, so clear pendingAppend
          // and advance writtenRevision to avoid appending them twice.
          writtenRevision = state.revision;
          state.pendingAppend = "";
          state.needsFullRewrite = false;
          snapshot = this.cappedHistory(state);
        }
        await this.writeFile(file, snapshot);
        state.diskChars = snapshot.length;
        if (this.usesDefaultFs) {
          try {
            const post = await fs.lstat(file);
            if (!post.isSymbolicLink() && post.isFile()) {
              state.diskFileIdentity = { dev: post.dev, ino: post.ino, size: post.size };
              state.fileInitialized = true;
            } else {
              state.diskFileIdentity = undefined;
              state.fileInitialized = false;
            }
          } catch {
            state.diskFileIdentity = undefined;
            state.fileInitialized = false;
          }
        } else {
          state.fileInitialized = true;
        }
      })
      .catch(() => {
        // A terminal must never fail or block on history-disk trouble.
        state.needsFullRewrite = true;
        state.pendingAppend = "";
      })
      .finally(() => {
        state.persistedRevision = Math.max(state.persistedRevision, writtenRevision);
        if (state.writeInFlight === operation) state.writeInFlight = undefined;
        if (
          this.pending.get(workspaceId) === state &&
          state.revision > state.persistedRevision &&
          !state.writeScheduled
        ) {
          this.scheduleDebouncedWrite(workspaceId);
        }
      });
    state.writeInFlight = operation;
    await operation;
  }
}
