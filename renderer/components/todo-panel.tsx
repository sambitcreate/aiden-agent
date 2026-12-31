import { Check, Circle, ListChecks, LockKeyhole } from "lucide-react";
import { useLayoutEffect, useRef } from "react";
import { observeResize } from "../lib/observe-resize";
import {
  distanceFromScrollBottom,
  isAtScrollBottom,
  pinOverflowListToEnd,
  shouldPinAfterContentGrowth,
} from "../lib/scroll-follow";
import type { TodoSnapshotViewV1, TodoTaskViewV1 } from "../shared/todo";
import { AidenActivityMark } from "./aiden-activity-mark";
import { HoverCard, HoverCardContent, HoverCardTrigger } from "./ui-overlays";

function taskIcon(task: TodoTaskViewV1, active: boolean) {
  if (task.status === "completed") return <Check className="size-3.5" aria-hidden="true" />;
  if (task.status === "in_progress") {
    return <AidenActivityMark mark="quad-shuffle" size={14} active={active} className="shrink-0" />;
  }
  return <Circle className="size-3" aria-hidden="true" />;
}

function boundedProgressAnnouncement(
  completed: number,
  total: number,
  current: TodoTaskViewV1 | undefined,
): string {
  const progress = `Task progress: ${completed} of ${total} completed.`;
  const detail = current?.activeForm || current?.subject;
  const announcement = detail
    ? `${progress} In progress: ${detail}.`
    : completed === total
      ? `${progress} All tasks complete.`
      : progress;
  const codePoints = Array.from(announcement);
  return codePoints.length <= 360 ? announcement : `${codePoints.slice(0, 359).join("")}…`;
}

function taskStatusText(task: TodoTaskViewV1, dependencyIds: readonly number[]): string {
  if (task.status === "completed") return "Completed.";
  if (task.status === "in_progress") return "In progress.";
  if (dependencyIds.length > 0) {
    return `Pending, blocked by ${dependencyIds.map((id) => `task ${id}`).join(", ")}.`;
  }
  return "Pending.";
}

/**
 * The centered row that floats above the composer, shared by the task chip and the subagent pill.
 * Each chip's detail text clamps to one line and may break anywhere, so a chip's minimum width is
 * its icon and count rather than its whole detail. The row is a size container: chips drop
 * secondary details in narrow windows, and there the two chips stack instead of overflowing.
 * It shares the composer's centered column, so it is never wider than the chat box.
 */
export function ComposerFloatingRow({
  children,
  onHeightChange,
  onCoveredBottomChange,
}: {
  children: React.ReactNode;
  /** Reports the chips' laid-out height, which doubles when they stack. */
  onHeightChange?: (height: number) => void;
  /** Reports how far above the window's bottom edge the composer under this row begins. */
  onCoveredBottomChange?: (px: number) => void;
}) {
  const rowRef = useRef<HTMLDivElement>(null);
  const chipsRef = useRef<HTMLDivElement>(null);
  const report = useRef(onHeightChange);
  report.current = onHeightChange;
  const reportCovered = useRef(onCoveredBottomChange);
  reportCovered.current = onCoveredBottomChange;
  useLayoutEffect(() => {
    const chips = chipsRef.current;
    if (!chips) return;
    const update = () => report.current?.(chips.getBoundingClientRect().height);
    update();
    return observeResize(chips, update);
  }, []);
  useLayoutEffect(() => {
    const row = rowRef.current;
    if (!row || typeof ResizeObserver === "undefined") return;
    // Observe the full ScrollArea footer / footer stack (which includes the
    // composer below any banner stack) so composer growth always updates the
    // covered-bottom inset, even when ComposerFloatingRow lives inside
    // ComposerBannerStack.
    const targets = new Set<HTMLElement>();
    const footer = row.closest<HTMLElement>("[data-scroll-area-footer]");
    const footerStack = row.closest<HTMLElement>("[data-scroll-area-footer-stack]");
    if (footer) targets.add(footer);
    if (footerStack) targets.add(footerStack);
    if (targets.size === 0) {
      const fallback =
        (row.offsetParent instanceof HTMLElement ? row.offsetParent : null) ?? row.parentElement;
      if (fallback) targets.add(fallback);
    }
    if (targets.size === 0) return;
    const update = () => {
      const current = rowRef.current;
      if (current)
        reportCovered.current?.(window.innerHeight - current.getBoundingClientRect().bottom);
    };
    update();
    // eslint-disable-next-line no-restricted-syntax -- Imperative covered-bottom metric callback; avoids unnecessary flushSync.
    const observer = new ResizeObserver(update);
    for (const target of targets) observer.observe(target);
    window.addEventListener("resize", update);
    return () => {
      observer.disconnect();
      window.removeEventListener("resize", update);
    };
  }, []);
  return (
    <div
      ref={rowRef}
      data-composer-banner-overlay=""
      className="aiden-dock-inset chat-content-column pointer-events-none absolute inset-x-0 bottom-full z-20 mb-2 @container"
    >
      <div ref={chipsRef} className="flex items-end justify-center gap-2 @max-[24rem]:flex-wrap">
        {children}
      </div>
    </div>
  );
}

/** One line of chips; the clearance starts from this until the row has been measured. */
const FLOATING_ROW_LINE_HEIGHT = 36;

/**
 * Transcript clearance while the floating row is on screen: the jump button lifts and the last
 * row clears it. `height` is the row's measured height, taller when its chips stack.
 */
export function composerFloatingRowOffsets(
  visible: boolean,
  height?: number,
): {
  scrollToBottomButtonOffset: number;
  scrollContentBottomOffset: number;
} {
  if (!visible) return { scrollToBottomButtonOffset: 0, scrollContentBottomOffset: 0 };
  const rowHeight = Math.max(FLOATING_ROW_LINE_HEIGHT, Math.ceil(height ?? 0));
  return { scrollToBottomButtonOffset: rowHeight + 8, scrollContentBottomOffset: rowHeight + 20 };
}

/**
 * The floating row's height to clear, held at its tallest while `hold` is on.
 * The subagent pill comes and goes as its transcript card scrolls in and out
 * of view; holding the clearance keeps the transcript from shifting under it,
 * which could otherwise move the card across the edge and back.
 */
export function useHeldFloatingRowHeight(height: number, hold: boolean): number {
  const held = useRef(0);
  if (!hold) {
    held.current = 0;
    return height;
  }
  held.current = Math.max(held.current, height);
  return held.current;
}

export function todoPanelHasVisibleChrome(snapshot: TodoSnapshotViewV1 | null): boolean {
  if (!snapshot) return false;
  if (snapshot.availability === "unavailable") {
    return snapshot.unavailableReason !== "storage_not_enabled";
  }
  return snapshot.tasks.some((task) => task.status !== "deleted" && task.status !== "completed");
}

export function TodoPanel({
  snapshot,
  floating = true,
  active = true,
}: {
  snapshot: TodoSnapshotViewV1 | null;
  /** False when a parent already supplies the {@link ComposerFloatingRow}. */
  floating?: boolean;
  /** False when the chat is idle so stale in-progress tasks freeze on their still pose. */
  active?: boolean;
}) {
  const floatingAnchor = (children: React.ReactNode) =>
    floating ? <ComposerFloatingRow>{children}</ComposerFloatingRow> : children;
  if (!snapshot) return null;
  if (snapshot.availability === "unavailable") {
    // Rollout-ineligible and other intentionally journalless chats need no
    // user action. Keep that expected capability state out of the composer;
    // verified corruption remains visible because it can affect saved work.
    if (snapshot.unavailableReason === "storage_not_enabled") return null;
    const title = "Task tracking unavailable";
    const explanation =
      "Aiden could not verify this chat’s private task state, so it will not display or update an older snapshot.";
    return floatingAnchor(
      <>
        <p className="sr-only" role="status" aria-live="polite" aria-atomic="true">
          {title}. {explanation}
        </p>
        <HoverCard openDelay={180} closeDelay={100}>
          <HoverCardTrigger asChild>
            <button
              type="button"
              data-shape="circle"
              className="pointer-events-auto flex min-h-9 max-w-full items-center gap-2 rounded-pill bg-popover px-3.5 text-small text-secondary shadow-popover outline-none transition-[background-color,box-shadow] duration-(--motion-duration) ease-standard hover:bg-popover motion-reduce:transition-none"
              aria-label={`${title}. Focus or hover for details.`}
            >
              <LockKeyhole className="size-3.5 shrink-0 text-tertiary" aria-hidden="true" />
              <span className="truncate">Tasks unavailable</span>
            </button>
          </HoverCardTrigger>
          <HoverCardContent align="center" side="top" className="w-[min(28rem,calc(100vw-2rem))]">
            <p className="text-small-strong text-primary">{title}</p>
            <p className="mt-1 text-small leading-relaxed text-secondary">{explanation}</p>
          </HoverCardContent>
        </HoverCard>
      </>,
    );
  }
  const tasks = snapshot.tasks.filter((task) => task.status !== "deleted");
  if (tasks.length === 0) return null;
  const completed = tasks.filter((task) => task.status === "completed").length;
  const current = tasks.find((task) => task.status === "in_progress");
  const progressAnnouncement = boundedProgressAnnouncement(completed, tasks.length, current);

  // Keep the durable snapshot available for future generations, but remove its
  // visual chrome as soon as no unfinished work remains.
  if (completed === tasks.length) {
    return (
      <p className="sr-only" role="status" aria-live="polite" aria-atomic="true">
        {progressAnnouncement}
      </p>
    );
  }

  const byId = new Map(snapshot.tasks.map((task) => [task.id, task]));
  const blocked = (task: TodoTaskViewV1) =>
    task.blockedBy?.some((id) => byId.get(id)?.status !== "completed") === true;
  const currentIndex = current
    ? tasks.findIndex((task) => task.id === current.id) + 1
    : completed + 1;
  const chipDetail =
    current?.activeForm || current?.subject || `${tasks.length - completed} remaining`;

  return floatingAnchor(
    <>
      <p className="sr-only" role="status" aria-live="polite" aria-atomic="true">
        {progressAnnouncement}
      </p>
      <HoverCard openDelay={160} closeDelay={120}>
        <HoverCardTrigger asChild>
          <button
            type="button"
            data-shape="circle"
            className="pointer-events-auto flex min-h-9 max-w-[min(100%,38rem)] items-center gap-2 rounded-pill bg-popover px-3.5 text-small shadow-popover outline-none transition-[background-color,box-shadow] duration-(--motion-duration) ease-standard hover:bg-popover motion-reduce:transition-none"
            aria-label={`Tasks: step ${currentIndex} of ${tasks.length}. ${chipDetail}. Focus or hover for full details.`}
          >
            {current ? (
              <AidenActivityMark
                mark="quad-shuffle"
                size={16}
                active={active}
                className="shrink-0 text-accent-text"
              />
            ) : (
              <ListChecks className="size-4 shrink-0 text-accent-text" aria-hidden="true" />
            )}
            <span className="shrink-0 font-medium tabular-nums text-primary">
              Step {currentIndex} / {tasks.length}
            </span>
            <span aria-hidden="true" className="text-tertiary">
              ·
            </span>
            <span className="line-clamp-1 min-w-0 text-left text-secondary [overflow-wrap:anywhere]">
              {chipDetail}
            </span>
          </button>
        </HoverCardTrigger>
        <HoverCardContent
          align="center"
          side="top"
          className="w-[min(32rem,calc(100vw-2rem))] p-1.5"
        >
          <TrackedTaskList tasks={tasks} byId={byId} blocked={blocked} active={active} />
        </HoverCardContent>
      </HoverCard>
    </>,
  );
}

function TrackedTaskList({
  tasks,
  byId,
  blocked,
  active,
}: {
  tasks: TodoTaskViewV1[];
  byId: Map<number, TodoTaskViewV1>;
  blocked: (task: TodoTaskViewV1) => boolean;
  active: boolean;
}) {
  const listRef = useRef<HTMLOListElement>(null);
  const didPinOnOpen = useRef(false);
  const followLatest = useRef(true);
  const taskFollowKey = tasks
    .map((task) =>
      [
        task.id,
        task.status,
        task.subject,
        task.activeForm ?? "",
        (task.blockedBy ?? []).join(","),
      ].join(":"),
    )
    .join("|");

  useLayoutEffect(() => {
    const list = listRef.current;
    if (!list) return;
    const onScroll = () => {
      followLatest.current = isAtScrollBottom(
        distanceFromScrollBottom(list.scrollHeight, list.clientHeight, list.scrollTop),
      );
    };
    list.addEventListener("scroll", onScroll, { passive: true });
    return () => list.removeEventListener("scroll", onScroll);
  }, []);

  useLayoutEffect(() => {
    const list = listRef.current;
    if (!list) return;
    if (!didPinOnOpen.current) {
      pinOverflowListToEnd(list);
      didPinOnOpen.current = true;
      followLatest.current = true;
      return;
    }
    if (shouldPinAfterContentGrowth(followLatest.current)) {
      pinOverflowListToEnd(list);
    }
  }, [taskFollowKey]);

  return (
    <ol
      ref={listRef}
      className="max-h-[min(26rem,55vh)] overflow-y-auto p-0.5"
      aria-label="Tracked tasks"
    >
      {tasks.map((task) => {
        const dependencyIds =
          task.blockedBy?.filter((id) => byId.get(id)?.status !== "completed") ?? [];
        return (
          <li
            key={task.id}
            className="flex min-h-9 items-start gap-2.5 rounded-control px-2 py-2 text-small"
          >
            <span
              className={
                task.status === "in_progress"
                  ? "mt-0.5 grid size-5 shrink-0 place-items-center rounded-pill bg-status-accent-surface text-status-accent"
                  : task.status === "completed"
                    ? "mt-0.5 grid size-5 shrink-0 place-items-center text-tertiary"
                    : "mt-0.5 grid size-5 shrink-0 place-items-center text-secondary"
              }
            >
              {taskIcon(task, active)}
            </span>
            <span className="min-w-0 flex-1">
              <span className="sr-only">{taskStatusText(task, dependencyIds)}</span>
              <span
                className={
                  task.status === "completed"
                    ? "block text-tertiary line-through"
                    : "block text-primary"
                }
              >
                {task.subject}
              </span>
              {blocked(task) ? (
                <span className="mt-0.5 block text-mini leading-relaxed text-tertiary">
                  Blocked by{" "}
                  {dependencyIds
                    .map((id) => `#${id} ${byId.get(id)?.subject ?? "task"}`)
                    .join(" · ")}
                </span>
              ) : task.status === "in_progress" && task.activeForm ? (
                <span className="mt-0.5 block text-mini leading-relaxed text-tertiary">
                  {task.activeForm}
                </span>
              ) : null}
            </span>
          </li>
        );
      })}
    </ol>
  );
}
