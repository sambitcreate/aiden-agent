// What runs when a window's canvases are all gone (design mode v2 Phase 5b,
// S238): a main-frame navigation (a reload), a crashed renderer, or a
// destroyed one. One callback per key per sender: `designCanvas:view` reports
// on every pan, zoom and page switch with a fresh closure under "views", so a
// key registered again replaces its callback instead of piling up, and the
// Styles watch adds its own under "stylesWatch" without losing the first.

export type ResettableSender = {
  on(event: string, listener: () => void): unknown;
  once(event: string, listener: () => void): unknown;
};

export type SenderResets = (sender: ResettableSender, key: string, reset: () => void) => void;

export function createSenderResets(): SenderResets {
  const callbacks = new WeakMap<ResettableSender, Map<string, () => void>>();
  return (sender, key, reset) => {
    let keyed = callbacks.get(sender);
    if (!keyed) {
      const map = new Map<string, () => void>();
      keyed = map;
      callbacks.set(sender, map);
      // Every key's callback runs; the first failure is thrown after the rest have run.
      const run = () => {
        let failure: { error: unknown } | null = null;
        for (const callback of [...map.values()]) {
          try {
            callback();
          } catch (error) {
            failure ??= { error };
          }
        }
        if (failure) throw failure.error;
      };
      sender.on("did-navigate", run);
      sender.on("render-process-gone", run);
      sender.once("destroyed", run);
    }
    keyed.set(key, reset);
  };
}
