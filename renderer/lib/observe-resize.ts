import { flushSync } from "react-dom";

export type ResizeCallback = (entry: ResizeObserverEntry) => void;

type Subscription = { callback: ResizeCallback };

const subscriptionsByElement = new Map<Element, Set<Subscription>>();
const pendingEntries = new Map<Element, ResizeObserverEntry>();

let sharedObserver: ResizeObserver | null = null;
let sharedObserverCtor: typeof ResizeObserver | null = null;
let isObserving = false;
let isFlushing = false;

function drainPendingEntries(): void {
  while (pendingEntries.size > 0) {
    const batch = [...pendingEntries];
    pendingEntries.clear();
    for (const [target, entry] of batch) {
      const subscriptions = subscriptionsByElement.get(target);
      if (!subscriptions) continue;
      for (const subscription of [...subscriptions]) {
        if (!subscriptions.has(subscription)) continue;
        try {
          subscription.callback(entry);
        } catch (error) {
          queueMicrotask(() => {
            throw error;
          });
        }
      }
    }
  }
}

function handleResizeEntries(entries: ResizeObserverEntry[]): void {
  for (const entry of entries) {
    pendingEntries.set(entry.target, entry);
  }
  if (isFlushing) return;
  isFlushing = true;
  try {
    if (isObserving) {
      drainPendingEntries();
    } else {
      flushSync(drainPendingEntries);
    }
  } finally {
    isFlushing = false;
  }
}

function ensureSharedObserver(ctor: typeof ResizeObserver): ResizeObserver {
  if (sharedObserver && sharedObserverCtor === ctor) {
    return sharedObserver;
  }
  sharedObserver?.disconnect();
  subscriptionsByElement.clear();
  pendingEntries.clear();
  sharedObserverCtor = ctor;
  sharedObserver = new ctor(handleResizeEntries);
  return sharedObserver;
}

/**
 * Subscribe to size changes on `element` via a single shared `ResizeObserver`
 * that commits all pending callbacks inside `ReactDOM.flushSync` before paint.
 */
export function observeResize(element: Element, callback: ResizeCallback): () => void {
  const ctor = globalThis.ResizeObserver;
  if (typeof ctor !== "function") return () => {};

  const observer = ensureSharedObserver(ctor);
  let subscriptions = subscriptionsByElement.get(element);
  const isFirst = !subscriptions;
  if (!subscriptions) {
    subscriptions = new Set();
    subscriptionsByElement.set(element, subscriptions);
  }

  const subscription: Subscription = { callback };
  subscriptions.add(subscription);

  if (isFirst) {
    isObserving = true;
    try {
      observer.observe(element);
    } finally {
      isObserving = false;
    }
  }

  let active = true;
  return () => {
    if (!active) return;
    active = false;
    if (sharedObserver !== observer) return;

    const current = subscriptionsByElement.get(element);
    if (!current) return;
    current.delete(subscription);
    if (current.size === 0) {
      subscriptionsByElement.delete(element);
      pendingEntries.delete(element);
      observer.unobserve(element);
      if (subscriptionsByElement.size === 0) {
        observer.disconnect();
        sharedObserver = null;
        sharedObserverCtor = null;
      }
    }
  };
}
