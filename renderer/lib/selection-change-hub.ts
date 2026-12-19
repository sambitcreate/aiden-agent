const selectionChangeListeners = new Set<() => void>();
let sharedSelectionDocument: Document | null = null;

function dispatchSharedSelectionChange(): void {
  for (const listener of [...selectionChangeListeners]) {
    listener();
  }
}

/**
 * Shares a single document-level `selectionchange` listener across folded user
 * bubbles and floating selection toolbars so mounting multiple surfaces never
 * multiplies document listeners.
 */
export function subscribeDocumentSelectionChange(listener: () => void): () => void {
  if (typeof document === "undefined") return () => {};
  if (sharedSelectionDocument && sharedSelectionDocument !== document) {
    sharedSelectionDocument.removeEventListener("selectionchange", dispatchSharedSelectionChange);
    sharedSelectionDocument = null;
  }
  selectionChangeListeners.add(listener);
  if (!sharedSelectionDocument) {
    document.addEventListener("selectionchange", dispatchSharedSelectionChange);
    sharedSelectionDocument = document;
  }
  return () => {
    selectionChangeListeners.delete(listener);
    if (selectionChangeListeners.size === 0 && sharedSelectionDocument) {
      sharedSelectionDocument.removeEventListener("selectionchange", dispatchSharedSelectionChange);
      sharedSelectionDocument = null;
    }
  };
}
