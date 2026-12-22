import { flushSync } from "react-dom";

export type ResizeCallback = (entry: ResizeObserverEntry) => void;

interface Subscription {
  active: boolean;
  callback: ResizeCallback;
}

const subscriptionsByElement = new Map<Element, Set<Subscription>>();
const pendingEntries = new Map<Element, ResizeObserverEntry>();

let sharedObserver: ResizeObserver | null = null;
let sharedObserverCtor: typeof ResizeObserver | null = null;
let isObserving = false;
let isFlushing = false;

function drainPendingEntries(): void {
  while (pendingEntries.size > 0) {
    const batch = Array.from(pendingEntries.entries());
    pendingEntries.clear();
    for (const [target, entry] of batch) {
      const subscriptions = subscriptionsByElement.get(target);
      if (!subscriptions || subscriptions.size === 0) continue;
      for (const subscription of [...subscriptions]) {
        if (!subscription.active) continue;
        try {
          subscription.callback(entry);
        } catch (error) {
          globalThis.queueMicrotask(() => {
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
  if (isObserving) {
    isFlushing = true;
    try {
      drainPendingEntries();
    } finally {
      isFlushing = false;
    }
    return;
  }
  isFlushing = true;
  try {
    flushSync(() => {
      drainPendingEntries();
    });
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
  const isFirstSubscriberForElement = !subscriptions || subscriptions.size === 0;
  if (!subscriptions) {
    subscriptions = new Set();
    subscriptionsByElement.set(element, subscriptions);
  }

  const subscription: Subscription = { active: true, callback };
  subscriptions.add(subscription);

  if (isFirstSubscriberForElement) {
    isObserving = true;
    try {
      observer.observe(element);
    } finally {
      isObserving = false;
    }
  }

  return () => {
    if (!subscription.active) return;
    subscription.active = false;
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
