// Parent-directory fs.watch for `~/.aiden/config.json`.
//
// Atomic saves (`writeJsonAtomic`) replace the target file via rename/link,
// which silently breaks leaf-file watches on macOS/Linux. Watching the parent
// directory and comparing `${dev}:${ino}:${size}:${mtimeNs}` asynchronously
// catches atomic swaps, direct edits, creations, and deletions while ignoring
// unrelated files, self-writes, and OS-specific no-op change bursts.

import * as fs from "node:fs";
import * as fsp from "node:fs/promises";
import * as path from "node:path";

export interface PortableConfigFsWatchOptions {
  /** Absolute path to the target config file (e.g. `~/.aiden/config.json`). */
  filePath: string;
  /** Called (coalesced) when the target file changes on disk. */
  onChange: () => void;
  /** Optional warning sink when watching cannot start or encounters an error. */
  onError?: (error: unknown) => void;
  /** Debounce window in milliseconds (default 150ms). */
  debounceMs?: number;
}

export interface PortableConfigFsWatchHandle {
  /** Record Aiden's own write so it does not trigger an echo reload. */
  noteSelfWrite(): Promise<void>;
  dispose(): void;
}

async function statStamp(filePath: string): Promise<string> {
  try {
    const stat = await fsp.stat(filePath, { bigint: true });
    return `${stat.dev}:${stat.ino}:${stat.size}:${stat.mtimeNs}`;
  } catch {
    return "missing";
  }
}

export function startPortableConfigFsWatch(
  options: PortableConfigFsWatchOptions,
): PortableConfigFsWatchHandle {
  const dir = path.dirname(options.filePath);
  const fileName = path.basename(options.filePath);
  const debounceMs = options.debounceMs ?? 150;

  let disposed = false;
  let lastStamp: string | undefined;
  let checking = false;
  let pendingRecheck = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let watcher: fs.FSWatcher | undefined;

  const inspectNow = async () => {
    if (disposed) return;
    if (checking) {
      pendingRecheck = true;
      return;
    }
    checking = true;
    try {
      const nextStamp = await statStamp(options.filePath);
      if (disposed) return;
      if (lastStamp !== undefined && nextStamp !== lastStamp) {
        lastStamp = nextStamp;
        options.onChange();
      } else {
        lastStamp = nextStamp;
      }
    } finally {
      checking = false;
      if (pendingRecheck && !disposed) {
        pendingRecheck = false;
        scheduleCheck();
      }
    }
  };

  const scheduleCheck = () => {
    if (disposed) return;
    if (timer !== undefined) clearTimeout(timer);
    timer = setTimeout(() => {
      timer = undefined;
      void inspectNow();
    }, debounceMs);
    timer.unref?.();
  };

  void (async () => {
    try {
      await fsp.mkdir(dir, { recursive: true, mode: 0o700 });
      if (disposed) return;
      lastStamp = await statStamp(options.filePath);
      if (disposed) return;
      watcher = fs.watch(dir, { persistent: false }, (_eventType, changedName) => {
        if (disposed) return;
        // Some platforms emit null/empty filename on directory events; inspect
        // the target stamp in that case instead of dropping a real edit.
        if (changedName !== null && changedName !== "" && String(changedName) !== fileName) {
          return;
        }
        scheduleCheck();
      });
      watcher.on("error", (error) => {
        if (disposed) return;
        options.onError?.(error);
      });
    } catch (error) {
      if (!disposed) options.onError?.(error);
    }
  })();

  return {
    async noteSelfWrite() {
      if (disposed) return;
      lastStamp = await statStamp(options.filePath);
    },
    dispose() {
      disposed = true;
      if (timer !== undefined) {
        clearTimeout(timer);
        timer = undefined;
      }
      try {
        watcher?.close();
      } catch {
        // Ignore teardown errors from already-closed OS watchers.
      }
      watcher = undefined;
    },
  };
}
