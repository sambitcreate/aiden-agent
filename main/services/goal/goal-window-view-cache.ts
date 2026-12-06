import type { GoalWindowDocument, GoalWindowView } from "./goal-window-rounds.js";

export type GoalWindowTrackedDocument = GoalWindowDocument & {
  onGone(listener: () => void): () => void;
};

interface BufferedWindowView {
  document: GoalWindowTrackedDocument;
  view: GoalWindowView;
  stopGone: () => void;
}

const bufferedViews = new Map<string, BufferedWindowView>();

/**
 * Remembers each renderer document's latest chat view while `goal-main.ts` is
 * still unloaded, cleaning up if that document goes away before `goal-main.ts` loads.
 */
export function cacheBufferedGoalWindowView(
  document: GoalWindowTrackedDocument,
  view: GoalWindowView,
): void {
  const existing = bufferedViews.get(document.documentId);
  if (existing) {
    existing.view = view;
    return;
  }
  let entry: BufferedWindowView;
  const stopGone = document.onGone(() => {
    entry.stopGone();
    if (bufferedViews.get(document.documentId) === entry) {
      bufferedViews.delete(document.documentId);
    }
  });
  entry = { document, view, stopGone };
  bufferedViews.set(document.documentId, entry);
}

/**
 * Returns and removes any views reported before `goal-main.ts` loaded so
 * `startGoalLoop()` can replay them into `GoalWindowRounds`.
 */
export function drainBufferedGoalWindowViews(): Array<{
  document: GoalWindowTrackedDocument;
  view: GoalWindowView;
}> {
  const drained: Array<{ document: GoalWindowTrackedDocument; view: GoalWindowView }> = [];
  for (const entry of bufferedViews.values()) {
    entry.stopGone();
    drained.push({ document: entry.document, view: entry.view });
  }
  bufferedViews.clear();
  return drained;
}
