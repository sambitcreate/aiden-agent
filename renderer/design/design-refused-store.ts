/**
 * Lightweight workspace-scoped registry of Design canvases holding unpersisted
 * refused edits (whether currently mounted or stashed across unmount).
 *
 * Kept dependency-free so `chat-pane.tsx` and `chat-sidebar.tsx` can observe
 * and discard refused Design state during chat move / chat delete / workspace
 * removal without statically pulling `use-design-canvas.ts` or canvas schemas
 * into the main window's eager JS bundle.
 */

interface RefusedEntry {
  readonly onDiscard: () => void;
}

const byWorkspace = new Map<string, Map<symbol, RefusedEntry>>();
const listeners = new Set<() => void>();
let version = 0;

function notify(): void {
  version += 1;
  for (const listener of listeners) listener();
}

export function registerRefusedDesignCanvas(
  workspaceId: string,
  token: symbol,
  onDiscard: () => void,
): () => void {
  let entries = byWorkspace.get(workspaceId);
  const wasEmpty = !entries || entries.size === 0;
  if (!entries) {
    entries = new Map();
    byWorkspace.set(workspaceId, entries);
  }
  entries.set(token, { onDiscard });
  if (wasEmpty) notify();
  return () => {
    const current = byWorkspace.get(workspaceId);
    if (!current || !current.delete(token)) return;
    if (current.size === 0) {
      byWorkspace.delete(workspaceId);
      notify();
    }
  };
}

export function hasRefusedDesignCanvas(workspaceId: string | null | undefined): boolean {
  if (!workspaceId) return false;
  const entries = byWorkspace.get(workspaceId);
  return entries !== undefined && entries.size > 0;
}

export function discardRefusedDesignCanvas(workspaceId: string): void {
  const entries = byWorkspace.get(workspaceId);
  if (!entries || entries.size === 0) return;
  const handlers = [...entries.values()].map((entry) => entry.onDiscard);
  for (const onDiscard of handlers) onDiscard();
}

export function subscribeRefusedDesignCanvas(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

export function getRefusedDesignCanvasVersion(): number {
  return version;
}

/** For tests: clear any workspace refusal entries left behind after teardown. */
export function resetRefusedDesignCanvasStoreForTests(): void {
  if (byWorkspace.size === 0) return;
  byWorkspace.clear();
  notify();
}
