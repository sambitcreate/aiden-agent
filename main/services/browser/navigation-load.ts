/**
 * Main-frame load completion for a programmatic browser navigation.
 *
 * Electron's `webContents.loadURL` settles on the first main-frame
 * `did-finish-load` or `did-fail-load` after the call. When the call replaces a
 * document that has committed but is still loading, that old document's own
 * completion arrives after the new navigation started: its `did-finish-load`
 * resolves the new promise before the requested page exists, and its load
 * abort (`did-fail-load` with ERR_ABORTED) rejects the new promise although the
 * requested page loads. Both describe the replaced document, not this load.
 *
 * Electron reports a cancelled provisional navigation without `did-fail-load`,
 * so before this navigation commits, a main-frame ERR_ABORTED and a finished
 * load can only belong to the replaced document.
 *
 * The navigation does not always start inside `loadURL`: Chromium defers it
 * while the current page runs its `beforeunload` handler, and counts the
 * waiting request as loading. If the replaced document's main frame was still
 * loading when the call began, its own `did-finish-load` or `did-fail-load` can
 * arrive in that gap, and Electron would settle the new load on it before the
 * requested page exists. Neither event names the navigation it belongs to (a
 * same-URL replacement fails with the requested URL), so until this navigation
 * starts a finish is ignored and a failure, with Electron's promise that it
 * drives, is held. A start proves the held failure was the replaced
 * document's and drops it. A `did-stop-loading` before any start means this
 * request ended too, so it settles the load with the held failure, or
 * ERR_FAILED, and a cancelled or failed deferred navigation never waits on its
 * caller's deadline.
 *
 * Every other rule matches Electron's: a later cross-document start aborts this
 * load, a failure is reported when loading ends, and destruction fails it.
 */

const ERR_ABORTED = -3;
const ERR_FAILED = -2;

type DidStartNavigationDetails = {
  url: string;
  isSameDocument: boolean;
  isMainFrame: boolean;
};

type DidFailLoadListener = (
  event: unknown,
  errorCode: number,
  errorDescription: string,
  validatedUrl: string,
  isMainFrame: boolean,
) => void;

type BrowserLoadSimpleEvent =
  | "did-navigate"
  | "did-navigate-in-page"
  | "did-finish-load"
  | "did-stop-loading"
  | "destroyed";

/** The Electron `WebContents` surface this waiter uses. */
export interface BrowserLoadTarget {
  on(
    event: "did-start-navigation",
    listener: (details: DidStartNavigationDetails) => void,
  ): unknown;
  on(event: "did-fail-load", listener: DidFailLoadListener): unknown;
  on(event: BrowserLoadSimpleEvent, listener: () => void): unknown;
  removeListener(
    event: "did-start-navigation",
    listener: (details: DidStartNavigationDetails) => void,
  ): unknown;
  removeListener(event: "did-fail-load", listener: DidFailLoadListener): unknown;
  removeListener(event: BrowserLoadSimpleEvent, listener: () => void): unknown;
  loadURL(url: string): Promise<void>;
  isLoadingMainFrame(): boolean;
}

type LoadFailure = { errorCode: number; errorDescription: string; url: string };

function loadError({ errorCode, errorDescription, url }: LoadFailure): Error {
  // Same text and fields as Electron's own loadURL rejection.
  return Object.assign(
    new Error(`${errorDescription} (${errorCode}) loading '${url.slice(0, 2048)}'`),
    {
      errno: errorCode,
      code: errorDescription,
      url,
    },
  );
}

export function loadBrowserUrl(contents: BrowserLoadTarget, url: string): Promise<void> {
  return new Promise<void>((resolve, reject) => {
    let settled = false;
    let started = false;
    let sameDocument = false;
    let committed = false;
    let failure: LoadFailure | undefined;
    // The replaced document's main frame was still loading; it can finish or fail before this navigation starts.
    const replacedLoading = contents.isLoadingMainFrame();
    // A failure, or Electron's rejection, before this navigation starts while the replaced document loads.
    let heldFailure: LoadFailure | undefined;
    let heldNative: unknown;
    const holding = () => replacedLoading && !started;
    const cleanups: Array<() => void> = [];
    const settle = (error?: unknown) => {
      if (settled) return;
      settled = true;
      for (const cleanup of cleanups.splice(0)) cleanup();
      if (error) reject(error);
      else resolve();
    };
    const finish = () => settle(failure ? loadError(failure) : undefined);
    const onDidStartNavigation = (details: DidStartNavigationDetails) => {
      if (!details.isMainFrame) return;
      if (!started) {
        // This call's own navigation is the first main-frame start after it.
        started = true;
        sameDocument = details.isSameDocument;
        // Whatever failed before this start was the replaced document's.
        heldFailure = undefined;
        heldNative = undefined;
      } else if (!details.isSameDocument) {
        settle(
          loadError({ errorCode: ERR_ABORTED, errorDescription: "ERR_ABORTED", url: details.url }),
        );
      }
    };
    contents.on("did-start-navigation", onDidStartNavigation);
    cleanups.push(() => contents.removeListener("did-start-navigation", onDidStartNavigation));
    const onDidNavigate = () => {
      if (started && !sameDocument) committed = true;
    };
    contents.on("did-navigate", onDidNavigate);
    cleanups.push(() => contents.removeListener("did-navigate", onDidNavigate));
    const onDidNavigateInPage = () => {
      if (started && sameDocument) finish();
    };
    contents.on("did-navigate-in-page", onDidNavigateInPage);
    cleanups.push(() => contents.removeListener("did-navigate-in-page", onDidNavigateInPage));
    const onDidFailLoad: DidFailLoadListener = (
      _event,
      errorCode,
      errorDescription,
      validatedUrl,
      isMainFrame,
    ) => {
      if (!isMainFrame) return;
      if (holding()) {
        heldFailure ??= { errorCode, errorDescription, url: validatedUrl };
        return;
      }
      // The replaced document's load abort, delivered after this navigation began.
      if (started && !sameDocument && !committed && errorCode === ERR_ABORTED) return;
      failure ??= { errorCode, errorDescription, url: validatedUrl };
      if (!started) finish();
    };
    contents.on("did-fail-load", onDidFailLoad);
    cleanups.push(() => contents.removeListener("did-fail-load", onDidFailLoad));
    const onDidFinishLoad = () => {
      if (holding()) return;
      // Before this navigation commits, a finished load is the replaced document's.
      if (started && !sameDocument && !committed && !failure) return;
      finish();
    };
    contents.on("did-finish-load", onDidFinishLoad);
    cleanups.push(() => contents.removeListener("did-finish-load", onDidFinishLoad));
    const stopped = () => {
      if (holding() && !heldFailure && heldNative) return settle(heldNative);
      if (holding()) failure ??= heldFailure;
      failure ??= { errorCode: ERR_FAILED, errorDescription: "ERR_FAILED", url };
      finish();
    };
    contents.on("did-stop-loading", stopped);
    cleanups.push(() => contents.removeListener("did-stop-loading", stopped));
    contents.on("destroyed", stopped);
    cleanups.push(() => contents.removeListener("destroyed", stopped));
    try {
      // Electron's own promise carries only failures that precede any navigation
      // (for example, a rejected URL); after one starts, the listeners above decide.
      contents.loadURL(url).catch((error: unknown) => {
        if (started) return;
        if (replacedLoading) heldNative ??= error;
        else settle(error);
      });
    } catch (error) {
      settle(error);
    }
  });
}
