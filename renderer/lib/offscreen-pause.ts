// Pausing looping animations nobody can see.
//
// One shared IntersectionObserver marks each observed element `data-offscreen`
// while it is scrolled out of view, and one visibilitychange listener marks
// the root `data-document-hidden` while the window is hidden. styles.css pauses
// the looping animations (activity marks, working avatars, the thinking
// shimmer, the image scan) under those attributes, so a long transcript or a
// window behind other apps never repaints for nothing.

let sharedObserver: IntersectionObserver | null = null;

/** `toggleAttribute`, written out so lighter DOMs (the xmldom test harness) work too. */
function markAttribute(element: Element, name: string, on: boolean): void {
  if (on) element.setAttribute(name, "");
  else element.removeAttribute(name);
}
let watchedDocument: Document | null = null;
let watchedListener: (() => void) | null = null;

function visibilityObserver(): IntersectionObserver | null {
  if (typeof IntersectionObserver === "undefined") return null;
  sharedObserver ??= new IntersectionObserver((entries) => {
    for (const entry of entries) {
      markAttribute(entry.target, "data-offscreen", !entry.isIntersecting);
    }
  });
  return sharedObserver;
}

/** Keep `data-document-hidden` on the root in step with the window, once per document. */
export function watchDocumentVisibility(): void {
  if (
    typeof document === "undefined" ||
    !document.documentElement ||
    typeof document.addEventListener !== "function" ||
    watchedDocument === document
  ) {
    return;
  }
  const current = document;
  const update = () =>
    markAttribute(
      current.documentElement,
      "data-document-hidden",
      current.visibilityState === "hidden",
    );
  watchedDocument = current;
  watchedListener = update;
  update();
  current.addEventListener("visibilitychange", update);
}

/** Clear cached observer and document-visibility state between unit tests. */
export function resetOffscreenPauseForTests(): void {
  sharedObserver?.disconnect();
  sharedObserver = null;
  if (watchedDocument && watchedListener) {
    watchedDocument.removeEventListener("visibilitychange", watchedListener);
  }
  if (watchedDocument?.documentElement) {
    watchedDocument.documentElement.removeAttribute("data-document-hidden");
  }
  watchedDocument = null;
  watchedListener = null;
}

watchDocumentVisibility();

/**
 * Pause an element's animations while it is scrolled out of view
 * (`data-offscreen`) or the window is hidden (`data-document-hidden` on the
 * root). Returns the cleanup.
 */
export function observeOffscreen(node: Element): () => void {
  watchDocumentVisibility();
  const observer = visibilityObserver();
  if (!observer) return () => undefined;
  observer.observe(node);
  return () => observer.unobserve(node);
}

/** `observeOffscreen` as a ref callback, for elements that only sometimes animate. */
export function pauseWhenUnseen(node: Element | null): (() => void) | undefined {
  return node ? observeOffscreen(node) : undefined;
}
