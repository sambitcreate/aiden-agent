import * as React from "react";
import { ArrowDownToLine } from "lucide-react";
import {
  distanceFromScrollBottom,
  followIgnoresWheel,
  followNeedsSnap,
  followReducer,
  FOLLOW_REARM_DISTANCE_PX,
  INITIAL_FOLLOW_STATE,
  isAwayScrollKey,
  isUserScrollKey,
  JUMP_BUTTON_SHOW_DELAY_MS,
  shouldOfferJumpToBottom,
  type FollowEvent,
  type FollowState,
} from "../lib/scroll-follow";
import { cn } from "../lib/ui-utils";
import { observeResize } from "../lib/observe-resize";
import { useTrailingWindowControlsClearance } from "../lib/window-chrome";
import { useSplitViewCollapsedHeaderInset } from "./split-view-inset";
import { Button } from "./ui-core";
import { SurfaceCovered } from "./ui-overlay-core";

/**
 * Whether a vertical wheel over `target` would scroll some nested scroller
 * inside `viewport` rather than the viewport itself.
 */
function nestedScrollerConsumesWheel(
  target: EventTarget | null,
  viewport: HTMLElement,
  deltaY: number,
): boolean {
  let node = target instanceof Element ? target : null;
  while (node && node !== viewport) {
    if (
      node instanceof HTMLElement &&
      node.scrollHeight > node.clientHeight + 1
    ) {
      const overflowY = getComputedStyle(node).overflowY;
      if (overflowY === "auto" || overflowY === "scroll") {
        if (
          deltaY < 0
            ? node.scrollTop > 0
            : node.scrollTop + node.clientHeight < node.scrollHeight - 1
        ) {
          return true;
        }
      }
    }
    node = node.parentElement;
  }
  return false;
}

/**
 * Whether a reading key is consumed by a nested scroller in the direction the key specifies.
 * If a nested element can scroll in that direction, the transcript follow latch is not affected.
 */
const SPACE_ACTIVATED_CONTROLS =
  'button, summary, [role="button"], [role="checkbox"], [role="switch"], [role="menuitem"], [role="option"], [role="tab"], [role="radio"]';

function nestedScrollerConsumesKey(
  target: EventTarget | null,
  viewport: HTMLElement,
  key: string,
  shiftKey: boolean,
): boolean {
  let node = target instanceof Element ? target : null;
  while (node && node !== viewport) {
    if (
      node instanceof HTMLElement &&
      node.scrollHeight > node.clientHeight + 1
    ) {
      const overflowY = getComputedStyle(node).overflowY;
      if (overflowY === "auto" || overflowY === "scroll") {
        // Determine if the key scrolls up (negative direction) or down (positive direction).
        // Shift+Space scrolls up; Space scrolls down. Other keys follow their semantic direction.
        const scrollsUp =
          key === "ArrowUp" ||
          key === "PageUp" ||
          key === "Home" ||
          (key === " " && shiftKey);
        const scrollsDown =
          key === "ArrowDown" ||
          key === "PageDown" ||
          key === "End" ||
          (key === " " && !shiftKey);
        if (scrollsUp && node.scrollTop > 0) return true;
        if (
          scrollsDown &&
          node.scrollTop + node.clientHeight < node.scrollHeight - 1
        )
          return true;
      }
    }
    node = node.parentElement;
  }
  return false;
}

/**
 * The follow-enabled scrollport the reader last pressed in. Reading keys typed
 * with focus on the page body scroll that pane, so only it may stop following.
 */
let lastPressedFollowViewport: HTMLElement | null = null;

const ScrollAreaContentGrowthContext = React.createContext<(() => void) | null>(
  null,
);

/** Subscribe to synchronous bottom-follow pinning when streamed content grows inside a ScrollArea. */
export function useScrollAreaContentGrowth(): (() => void) | null {
  return React.useContext(ScrollAreaContentGrowthContext);
}

export function ScrollArea({
  title,
  titleAccessory,
  leading,
  actions,
  toolbar,
  toolbarAccessory,
  footer,
  alignFooterToScrollContent = false,
  autoScrollToBottom,
  autoScrollDeps = [],
  autoScrollResetKey,
  showScrollToBottomButton,
  onJumpToBottom,
  streaming = false,
  scrollToBottomButtonOffset = 0,
  scrollContentBottomOffset = 0,
  scrollRestorationId,
  focusRegion,
  overlay,
  lockViewport = false,
  bodyHidden: bodyHiddenProp = false,
  bodyReplacement,
  className,
  children,
}: React.PropsWithChildren<{
  /**
   * Hides everything below the toolbar from sight, focus and assistive tech
   * while keeping it mounted (and its scroll position), such as design mode's
   * stacked layout showing the canvas in the chat's place.
   */
  bodyHidden?: boolean;
  /**
   * Shown below the toolbar in place of the body and footer, such as a
   * helper's chat filling the main pane. The body and footer stay mounted but
   * hidden from sight, focus and assistive tech, so closing it returns to the
   * same scroll position and composer draft.
   */
  bodyReplacement?: React.ReactNode;
  /**
   * Marks the scrollport as the conversation F6 moves to, so arrow keys and
   * Page Up/Down scroll it once it has focus.
   */
  focusRegion?: "chat";
  /** Floats at the top right, just below the toolbar, such as Find in chat. */
  overlay?: React.ReactNode;
  /** Disable outer vertical scrolling when children manage a full-height viewport (e.g. TurnDeck). */
  lockViewport?: boolean;
  /**
   * Names this scrollport for the router's scroll restoration, so a page never
   * inherits another page's offset just because their scrollports sit at the
   * same place in the tree.
   */
  scrollRestorationId?: string;
  title?: React.ReactNode;
  /** Sits right after the title (outside the heading), such as a workspace chip. */
  titleAccessory?: React.ReactNode;
  leading?: React.ReactNode;
  actions?: React.ReactNode;
  toolbar?: React.ReactNode;
  /**
   * Sits under the toolbar as part of it, such as a notice, so the scroll
   * content starts below it instead of underneath it.
   */
  toolbarAccessory?: React.ReactNode;
  footer?: React.ReactNode;
  /** Keep the fixed footer aligned with the scrollport when classic scrollbars reserve width. */
  alignFooterToScrollContent?: boolean;
  autoScrollToBottom?: boolean;
  autoScrollDeps?: unknown[];
  /** Changing this identity re-arms follow and pins to the latest content. */
  autoScrollResetKey?: unknown;
  showScrollToBottomButton?: boolean;
  /** Optional hook invoked before snapping to bottom (e.g., reloading the newest history page). */
  onJumpToBottom?: () => Promise<void> | void;
  /**
   * A reply is streaming in. The jump button then waits for a larger distance,
   * and jumping snaps instead of animating, since the next tick would cut an
   * animated scroll short.
   */
  streaming?: boolean;
  scrollToBottomButtonOffset?: number;
  scrollContentBottomOffset?: number;
  className?: string;
}>) {
  const replaced =
    bodyReplacement !== undefined &&
    bodyReplacement !== null &&
    bodyReplacement !== false;
  const bodyHidden = bodyHiddenProp || replaced;
  const viewport = React.useRef<HTMLDivElement>(null);
  const content = React.useRef<HTMLDivElement>(null);
  const toolbarRef = React.useRef<HTMLDivElement>(null);
  const footerRef = React.useRef<HTMLDivElement>(null);
  const [toolbarHeight, setToolbarHeight] = React.useState(0);
  const [footerHeight, setFooterHeight] = React.useState(0);
  const [scrollbarGutter, setScrollbarGutter] = React.useState(0);
  const footerHeightRef = React.useRef(0);
  const [following, setFollowing] = React.useState(true);
  const [offerJump, setOfferJump] = React.useState(false);
  const [atScrollEnd, setAtScrollEnd] = React.useState(true);
  const [atTop, setAtTop] = React.useState(true);
  // The follow latch lives in a ref so scroll, wheel, and resize handlers read
  // the latest decision synchronously; React state only mirrors it for paint.
  const followRef = React.useRef<FollowState>(INITIAL_FOLLOW_STATE);
  const scrollSampleRef = React.useRef<{
    top: number;
    height: number;
    viewport: number;
  } | null>(null);
  // Upward movement too small to count yet. Kept apart from the sample, which
  // content snaps overwrite, so fractional scrolls add up across a stream.
  const upwardDriftRef = React.useRef(0);
  const followFrameRef = React.useRef(0);
  const offerJumpTimerRef = React.useRef(0);
  const jumpSettleTimerRef = React.useRef(0);
  const autoScrollRef = React.useRef(autoScrollToBottom);
  const streamingRef = React.useRef(streaming);
  const collapsedInset = useSplitViewCollapsedHeaderInset();
  const headerRef = React.useRef<HTMLElement>(null);
  const trailingClearance = useTrailingWindowControlsClearance(headerRef);

  autoScrollRef.current = autoScrollToBottom;
  streamingRef.current = streaming;

  const syncJumpOffer = React.useCallback(() => {
    if (!shouldOfferJumpToBottom(followRef.current, streamingRef.current)) {
      // Hiding is immediate; only showing waits.
      window.clearTimeout(offerJumpTimerRef.current);
      offerJumpTimerRef.current = 0;
      setOfferJump(false);
      return;
    }
    if (offerJumpTimerRef.current) return;
    offerJumpTimerRef.current = window.setTimeout(() => {
      offerJumpTimerRef.current = 0;
      setOfferJump(
        shouldOfferJumpToBottom(followRef.current, streamingRef.current),
      );
    }, JUMP_BUTTON_SHOW_DELAY_MS);
  }, []);

  const dispatchFollow = React.useCallback(
    (event: FollowEvent) => {
      const next = followReducer(followRef.current, event);
      followRef.current = next;
      setFollowing(next.following);
      syncJumpOffer();
      return next;
    },
    [syncJumpOffer],
  );

  React.useEffect(() => syncJumpOffer(), [streaming, syncJumpOffer]);
  React.useEffect(
    () => () => {
      window.clearTimeout(offerJumpTimerRef.current);
      window.clearTimeout(jumpSettleTimerRef.current);
    },
    [],
  );

  const measureDistance = React.useCallback((element: HTMLElement) => {
    setAtTop(element.scrollTop < 2);
    const remaining = distanceFromScrollBottom(
      element.scrollHeight,
      element.clientHeight,
      element.scrollTop,
    );
    setAtScrollEnd(remaining < 2);
    return remaining;
  }, []);

  /** Pins a following viewport to its true bottom and records where it landed. */
  const snapIfFollowing = React.useCallback(
    (element: HTMLElement) => {
      const state = followRef.current;
      const shouldSnap =
        autoScrollRef.current &&
        state.following &&
        !state.jumpPending &&
        !state.scrollbarHeld;
      if (shouldSnap) {
        const height = element.scrollHeight;
        const viewportHeight = element.clientHeight;
        const top = element.scrollTop;
        const currentDistance = distanceFromScrollBottom(
          height,
          viewportHeight,
          top,
        );
        const previous = scrollSampleRef.current;
        if (
          previous &&
          previous.height === height &&
          previous.viewport === viewportHeight &&
          previous.top === top &&
          currentDistance <= 0 &&
          state.distance === currentDistance &&
          state.pinnedTop === top
        ) {
          return;
        }
        element.scrollTop = height;
      }
      scrollSampleRef.current = {
        top: element.scrollTop,
        height: element.scrollHeight,
        viewport: element.clientHeight,
      };
      dispatchFollow({
        type: "contentResize",
        distance: measureDistance(element),
        scrollTop: element.scrollTop,
      });
    },
    [dispatchFollow, measureDistance],
  );

  const scrollToBottom = React.useCallback(
    (behavior: ScrollBehavior = "smooth") => {
      const element = viewport.current;
      if (!element) return;
      const distance = distanceFromScrollBottom(
        element.scrollHeight,
        element.clientHeight,
        element.scrollTop,
      );
      // Streaming ticks cut animated scrolls short, and a smooth scroll that
      // has nowhere to go never fires scrollend, so both snap instead, as does
      // Reduce Motion (CSS scroll-behavior does not reach a scripted scroll).
      const smooth =
        behavior === "smooth" &&
        !streamingRef.current &&
        distance > 1 &&
        document.documentElement.dataset.reduceMotion !== "true";
      // A jump starts any small upward movement over; an instant one lands
      // without a scroll event that would otherwise reset it.
      upwardDriftRef.current = 0;
      dispatchFollow({ type: "jump", smooth });
      window.clearTimeout(jumpSettleTimerRef.current);
      if (smooth) {
        element.scrollTo({ top: element.scrollHeight, behavior: "smooth" });
        // scrollend normally lands the jump; this only covers an animation the
        // engine dropped without one.
        jumpSettleTimerRef.current = window.setTimeout(() => {
          if (!followRef.current.jumpPending || !viewport.current) return;
          dispatchFollow({
            type: "settle",
            distance: measureDistance(viewport.current),
            scrollTop: viewport.current.scrollTop,
            ended: true,
          });
          snapIfFollowing(viewport.current);
        }, 1000);
      } else {
        snapIfFollowing(element);
      }
      // Re-check once layout settles: late images, fonts, and the jump button's
      // own removal can all move the bottom after this frame.
      requestAnimationFrame(() => {
        const current = viewport.current;
        if (current && followNeedsSnap(followRef.current))
          snapIfFollowing(current);
      });
    },
    [dispatchFollow, measureDistance, snapIfFollowing],
  );

  React.useEffect(() => {
    const element = viewport.current;
    if (!element || !autoScrollToBottom) return;
    const overflows = () => element.scrollHeight > element.clientHeight + 1;
    const onScrollEnd = () => {
      const wasPending = followRef.current.jumpPending;
      const next = dispatchFollow({
        type: "settle",
        distance: measureDistance(element),
        scrollTop: element.scrollTop,
        ended: true,
      });
      if (wasPending && followNeedsSnap(next)) snapIfFollowing(element);
    };
    const onWheel = (event: WheelEvent) => {
      if (event.ctrlKey || event.deltaY >= 0) return;
      // A sideways trackpad pan over a wide code block or table is not reading back.
      if (Math.abs(event.deltaY) <= Math.abs(event.deltaX)) return;
      if (nestedScrollerConsumesWheel(event.target, element, event.deltaY))
        return;
      const at = event.timeStamp;
      if (followIgnoresWheel(followRef.current, at)) {
        // Momentum from a gesture that began before the jump: it must neither
        // break follow nor drag the freshly pinned view away.
        event.preventDefault();
      }
      dispatchFollow({
        type: "userIntent",
        intent: "wheelUp",
        at,
        canScrollUp: overflows(),
      });
    };
    const onTouchStart = () => {
      // Touching the viewport ends a smooth jump without breaking follow.
      dispatchFollow({
        type: "userIntent",
        intent: "drag",
        at: performance.now(),
        canScrollUp: false,
      });
    };
    const onTouchMove = () => {
      // Touch direction is not observable here, so a drag breaks follow only
      // once it has carried the viewport out of the re-arm band.
      const distance = distanceFromScrollBottom(
        element.scrollHeight,
        element.clientHeight,
        element.scrollTop,
      );
      if (distance > FOLLOW_REARM_DISTANCE_PX) {
        dispatchFollow({
          type: "userIntent",
          intent: "drag",
          at: performance.now(),
          canScrollUp: true,
        });
      }
    };
    const onPointerDown = (event: PointerEvent) => {
      lastPressedFollowViewport = element;
      // Only the viewport's own box (its scrollbar) starts a scrollbar hold.
      // The press itself keeps follow: only where the thumb settles counts.
      if (event.target !== element) return;
      scrollSampleRef.current = {
        top: element.scrollTop,
        height: element.scrollHeight,
        viewport: element.clientHeight,
      };
      upwardDriftRef.current = 0;
      dispatchFollow({ type: "scrollbarHold" });
    };
    const onPointerUp = () => {
      if (!followRef.current.scrollbarHeld) return;
      const next = dispatchFollow({
        type: "scrollbarRelease",
        distance: measureDistance(element),
      });
      // If still following after release (unmoved hold, or released near the end),
      // snap to the new bottom to settle any growth that was deferred while held.
      if (followNeedsSnap(next)) snapIfFollowing(element);
    };
    const onKeyDown = (event: KeyboardEvent) => {
      const target = event.target;
      if (!(target instanceof HTMLElement)) return;
      // Clicking transcript text can leave focus on body; its scrolling keys
      // still move the pane that was pressed last, and only that one.
      if (!element.contains(target)) {
        if (target !== document.body) return;
        if (lastPressedFollowViewport && lastPressedFollowViewport !== element)
          return;
      }
      if (
        event.defaultPrevented ||
        event.altKey ||
        event.ctrlKey ||
        event.metaKey
      )
        return;
      if (
        target.isContentEditable ||
        /^(INPUT|TEXTAREA|SELECT)$/u.test(target.tagName)
      )
        return;
      if (!isUserScrollKey(event.key)) return;
      // Space on a focused control presses it rather than scrolling.
      if (event.key === " " && target.closest(SPACE_ACTIVATED_CONTROLS)) return;
      // A nested scrollable element in the direction this key moves leaves follow alone.
      if (
        nestedScrollerConsumesKey(
          event.target,
          element,
          event.key,
          event.shiftKey,
        )
      )
        return;
      dispatchFollow({
        type: "userIntent",
        intent: "key",
        at: performance.now(),
        canScrollUp: isAwayScrollKey(event.key, event.shiftKey) && overflows(),
      });
    };
    element.addEventListener("scrollend", onScrollEnd);
    element.addEventListener("wheel", onWheel, { passive: false });
    element.addEventListener("touchstart", onTouchStart, { passive: true });
    element.addEventListener("touchmove", onTouchMove, { passive: true });
    element.addEventListener("pointerdown", onPointerDown, { passive: true });
    window.addEventListener("pointerup", onPointerUp);
    window.addEventListener("pointercancel", onPointerUp);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      element.removeEventListener("scrollend", onScrollEnd);
      element.removeEventListener("wheel", onWheel);
      element.removeEventListener("touchstart", onTouchStart);
      element.removeEventListener("touchmove", onTouchMove);
      element.removeEventListener("pointerdown", onPointerDown);
      window.removeEventListener("pointerup", onPointerUp);
      window.removeEventListener("pointercancel", onPointerUp);
      document.removeEventListener("keydown", onKeyDown);
      if (lastPressedFollowViewport === element)
        lastPressedFollowViewport = null;
    };
  }, [autoScrollToBottom, dispatchFollow, measureDistance, snapIfFollowing]);

  const followBottomNow = React.useCallback(() => {
    const element = viewport.current;
    if (element) snapIfFollowing(element);
  }, [snapIfFollowing]);

  const scheduleFollowBottom = React.useCallback(() => {
    followBottomNow();
    if (followFrameRef.current) return;
    followFrameRef.current = requestAnimationFrame(() => {
      followFrameRef.current = 0;
      followBottomNow();
    });
  }, [followBottomNow]);

  const hasToolbar = Boolean(toolbar ?? (title || leading || actions));
  const hasFooter = Boolean(footer);
  React.useLayoutEffect(() => {
    const measure = () => {
      const nextToolbarHeight =
        toolbarRef.current?.getBoundingClientRect().height ?? 0;
      setToolbarHeight((current) =>
        current === nextToolbarHeight ? current : nextToolbarHeight,
      );
      const nextFooterHeight =
        footerRef.current?.getBoundingClientRect().height ?? 0;
      if (alignFooterToScrollContent) {
        const scrollViewport = viewport.current;
        const nextScrollbarGutter =
          lockViewport || !scrollViewport
            ? 0
            : Math.max(
                0,
                scrollViewport.offsetWidth - scrollViewport.clientWidth,
              );
        setScrollbarGutter((current) =>
          current === nextScrollbarGutter ? current : nextScrollbarGutter,
        );
      }
      if (nextFooterHeight !== footerHeightRef.current) {
        footerHeightRef.current = nextFooterHeight;
        setFooterHeight(nextFooterHeight);
        if (!lockViewport) scheduleFollowBottom();
      }
    };
    measure();
    const unsubscribes: Array<() => void> = [];
    if (alignFooterToScrollContent && !lockViewport && viewport.current) {
      unsubscribes.push(observeResize(viewport.current, measure));
    }
    if (toolbarRef.current)
      unsubscribes.push(observeResize(toolbarRef.current, measure));
    if (footerRef.current)
      unsubscribes.push(observeResize(footerRef.current, measure));
    return () => {
      for (const unsubscribe of unsubscribes) unsubscribe();
    };
    // Content changes inside the toolbar/footer surface through the observer;
    // only their presence decides which elements are observed.
  }, [
    alignFooterToScrollContent,
    hasToolbar,
    hasFooter,
    lockViewport,
    scheduleFollowBottom,
  ]);

  React.useLayoutEffect(() => {
    if (lockViewport) return;
    scheduleFollowBottom();
  }, [autoScrollToBottom, lockViewport, ...autoScrollDeps]);

  React.useLayoutEffect(() => {
    if (autoScrollResetKey === undefined) return;
    upwardDriftRef.current = 0;
    dispatchFollow({ type: "reset" });
    if (autoScrollToBottom && !lockViewport) scheduleFollowBottom();
  }, [
    autoScrollResetKey,
    autoScrollToBottom,
    dispatchFollow,
    lockViewport,
    scheduleFollowBottom,
  ]);

  React.useLayoutEffect(() => {
    if (lockViewport) return;
    const element = viewport.current;
    const contentElement = content.current;
    if (!element) return;
    const update = scheduleFollowBottom;
    // Settle synchronously first so the viewport never paints at scrollTop 0 and
    // then jumps; the frame after still catches late layout (fonts, images).
    snapIfFollowing(element);
    const frame = requestAnimationFrame(update);
    const unsubscribes = [observeResize(element, update)];
    if (contentElement)
      unsubscribes.push(observeResize(contentElement, update));
    return () => {
      cancelAnimationFrame(frame);
      if (followFrameRef.current) cancelAnimationFrame(followFrameRef.current);
      followFrameRef.current = 0;
      for (const unsubscribe of unsubscribes) unsubscribe();
    };
  }, [
    autoScrollToBottom,
    lockViewport,
    scheduleFollowBottom,
    scrollContentBottomOffset,
    snapIfFollowing,
  ]);

  const resolvedToolbar =
    toolbar ??
    (title || leading || actions ? (
      <header
        data-toolbar
        className="scroll-area-header drag-region relative flex min-h-13 items-center gap-3 px-4 transition-[padding] duration-300 ease-emphasized motion-reduce:transition-none"
        ref={headerRef}
        style={{
          paddingLeft: collapsedInset,
          paddingRight: trailingClearance ? trailingClearance + 4 : undefined,
        }}
      >
        <div className="no-drag flex shrink-0 items-center">{leading}</div>
        <div className="flex min-w-0 flex-1 items-center gap-2">
          {/* With an accessory beside it, the title keeps a readable minimum. */}
          <h1
            className={cn(
              "min-w-0 truncate text-strong text-primary",
              titleAccessory && "min-w-24",
            )}
          >
            {title}
          </h1>
          {titleAccessory}
        </div>
        <div className="no-drag flex shrink-0 items-center gap-2">
          {actions}
        </div>
      </header>
    ) : null);

  React.useLayoutEffect(() => {
    if (lockViewport && viewport.current) {
      viewport.current.scrollTop = 0;
    }
  }, [lockViewport]);

  const effectiveAtTop = lockViewport || atTop;
  const effectiveAtScrollEnd = lockViewport || atScrollEnd;

  return (
    <div
      data-scroll-area
      data-scroll-at-top={effectiveAtTop}
      className={cn(
        "relative isolate h-full min-h-0 overflow-hidden bg-background",
        className,
      )}
      // Sticky descendants (transcript section headers) rest just below the
      // overlaid toolbar instead of sliding underneath it.
      style={
        {
          "--scroll-area-sticky-top": `${toolbarHeight}px`,
        } as React.CSSProperties
      }
    >
      {resolvedToolbar ? (
        <div ref={toolbarRef} className="absolute inset-x-0 top-0 z-30">
          {resolvedToolbar}
          {toolbarAccessory}
        </div>
      ) : null}
      {/* Always rendered so hiding the body never remounts (or rescrolls) the transcript. */}
      <div
        className={bodyHidden ? "contents invisible" : "contents"}
        inert={bodyHidden}
        aria-hidden={bodyHidden || undefined}
      >
        <SurfaceCovered covered={bodyHidden}>
          {/* Keep viewport deeper than footerRef in the DOM tree so synchronous
              footerHeight -> paddingBottom updates inside flushSync do not
              create a same-depth ResizeObserver skipped observation. */}
          <div className="contents">
            <div
              ref={viewport}
              data-scroll-restoration-id={scrollRestorationId}
              data-scroll-top={effectiveAtTop}
              data-scroll-bottom={effectiveAtScrollEnd}
              data-follow={autoScrollToBottom ? following : undefined}
              {...(focusRegion
                ? {
                    "data-focus-region": focusRegion,
                    "data-focus-region-entry": "",
                    role: "region",
                    "aria-label": "Conversation",
                    tabIndex: -1,
                  }
                : {})}
              className={cn(
                "relative z-0 h-full w-full overscroll-contain",
                lockViewport
                  ? "overflow-hidden"
                  : "scroll-edge-mask overflow-y-auto",
                focusRegion && "conversation-scrollport",
              )}
              style={{
                paddingTop: toolbarHeight,
                paddingBottom:
                  footerHeight + Math.max(0, scrollContentBottomOffset),
                // While following, the latch owns the bottom edge; browser scroll
                // anchoring would fight it by holding a mid-transcript node still.
                // A reader who has scrolled away keeps anchoring, so content changing
                // above their place does not shift what they are reading.
                overflowAnchor:
                  autoScrollToBottom && following ? "none" : undefined,
              }}
              onScroll={
                lockViewport
                  ? undefined
                  : (event) => {
                      const element = event.currentTarget;
                      const sample = {
                        top: element.scrollTop,
                        height: element.scrollHeight,
                        viewport: element.clientHeight,
                      };
                      const previous = scrollSampleRef.current;
                      const clamped =
                        previous !== null &&
                        (sample.height < previous.height ||
                          sample.viewport !== previous.viewport);
                      // Sandboxed frame input cannot reach our wheel/touch listeners. Its
                      // chained host scroll can still reveal the reader moving upward.
                      // Fractional upward movement adds up across events, including across
                      // a streaming snap; a downward move or a jump starts over.
                      if (
                        !previous ||
                        clamped ||
                        followRef.current.jumpPending ||
                        sample.top > previous.top
                      ) {
                        upwardDriftRef.current = 0;
                      } else {
                        upwardDriftRef.current += previous.top - sample.top;
                      }
                      const movedUp = upwardDriftRef.current > 1;
                      if (movedUp) upwardDriftRef.current = 0;
                      scrollSampleRef.current = sample;
                      if (
                        autoScrollRef.current &&
                        movedUp &&
                        !followRef.current.jumpPending &&
                        !followRef.current.scrollbarHeld
                      ) {
                        dispatchFollow({
                          type: "userIntent",
                          intent: "drag",
                          at: performance.now(),
                          canScrollUp: true,
                        });
                      }
                      dispatchFollow({
                        type: clamped ? "contentResize" : "settle",
                        distance: measureDistance(element),
                        scrollTop: element.scrollTop,
                      });
                    }
              }
            >
              <div
                ref={content}
                data-scroll-content
                className={lockViewport ? "h-full" : "min-h-full"}
              >
                <ScrollAreaContentGrowthContext.Provider
                  value={autoScrollToBottom ? scheduleFollowBottom : null}
                >
                  {children}
                </ScrollAreaContentGrowthContext.Provider>
              </div>
            </div>
            {focusRegion ? (
              // The conversation's keyboard focus ring, drawn below the overlaid toolbar.
              <div
                aria-hidden
                className="conversation-focus-ring pointer-events-none absolute inset-x-0 bottom-0 z-20"
                style={{ top: toolbarHeight }}
              />
            ) : null}
          </div>
          {overlay && !replaced ? (
            <div
              className="pointer-events-none absolute inset-x-0 z-30 flex justify-end px-4"
              style={{ top: toolbarHeight + 8 }}
            >
              <div className="pointer-events-auto">{overlay}</div>
            </div>
          ) : null}
          {showScrollToBottomButton && offerJump && !replaced ? (
            // The button floats over the scrollport like the footer, but is centred
            // on the same chat column as the composer, so it follows the column
            // when Quick View insets it (and through that transition) and when a
            // classic scrollbar takes a gutter.
            <div
              className="pointer-events-none absolute inset-x-0 bottom-0 z-20"
              style={
                alignFooterToScrollContent
                  ? { insetInlineEnd: scrollbarGutter }
                  : undefined
              }
            >
              <div className="aiden-dock-inset chat-content-column relative">
                <Button
                  iconOnly
                  size="medium"
                  variant="filled"
                  onClick={() => {
                    if (onJumpToBottom) {
                      void Promise.resolve(onJumpToBottom()).then(() => {
                        scrollToBottom("auto");
                      });
                    } else {
                      scrollToBottom();
                    }
                  }}
                  aria-label="Scroll to bottom"
                  className="pointer-events-auto absolute left-1/2 -translate-x-1/2 bg-popover/95 shadow-popover hover:bg-popover"
                  style={{
                    bottom:
                      footerHeight +
                      12 +
                      Math.max(0, scrollToBottomButtonOffset),
                  }}
                >
                  <ArrowDownToLine />
                </Button>
              </div>
            </div>
          ) : null}
          {footer ? (
            // Nothing scrolls the footer, so it never grows under the toolbar; a child
            // that opts in with min-h-0 (a tall approval) shrinks to the room left.
            // Anything still too tall overflows through the top, keeping the
            // composer's input and actions at the bottom in view.
            <div
              ref={footerRef}
              data-scroll-area-footer=""
              className="absolute inset-x-0 bottom-0 z-10 flex flex-col justify-end"
              style={{
                maxHeight: `calc(100% - ${toolbarHeight}px)`,
                ...(alignFooterToScrollContent
                  ? { insetInlineEnd: scrollbarGutter }
                  : undefined),
              }}
            >
              {footer}
            </div>
          ) : null}
        </SurfaceCovered>
      </div>
      {replaced ? (
        // Outside the hidden body, so the replacement stays visible and focusable.
        <div
          data-scroll-area-replacement=""
          className="absolute inset-x-0 bottom-0 z-20 flex min-h-0 flex-col"
          style={{ top: toolbarHeight }}
        >
          {bodyReplacement}
        </div>
      ) : null}
    </div>
  );
}

/**
 * A ScrollArea footer's rows as one column that can give up room: a row that
 * opts in with min-h-0 (a pending approval) shrinks first, and anything still
 * too tall leaves through the top so the last row (the composer) stays in view.
 */
export function ScrollAreaFooterStack({
  className,
  ...props
}: React.HTMLAttributes<HTMLDivElement>) {
  return (
    <div
      data-scroll-area-footer-stack=""
      className={cn("flex min-h-0 flex-col justify-end", className)}
      {...props}
    />
  );
}
