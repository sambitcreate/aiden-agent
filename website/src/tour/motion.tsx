import { createContext, useContext, useEffect, useMemo, useRef, useState } from "react";

type Motion = {
  reduced: boolean;
};

export const MotionContext = createContext<Motion>({ reduced: false });

export function useMotion() {
  return useContext(MotionContext);
}

/**
 * Keeps an element mounted briefly while its CSS exit transition plays.
 * Under prefers-reduced-motion (or exitMs === 0), unmounts immediately.
 * When `resetKey` changes, resets immediately with zero ghost exit elements.
 */
export function usePresence(open: boolean, exitMs = 130, resetKey?: string) {
  const { reduced } = useMotion();
  const [mounted, setMounted] = useState(open);
  const [prevKey, setPrevKey] = useState(resetKey);

  const keyChanged = resetKey !== prevKey;
  if (keyChanged) {
    setPrevKey(resetKey);
    setMounted(open);
  }

  useEffect(() => {
    if (open) {
      setMounted(true);
      return undefined;
    }
    if (reduced || exitMs <= 0) {
      setMounted(false);
      return undefined;
    }
    const id = window.setTimeout(() => setMounted(false), exitMs);
    return () => window.clearTimeout(id);
  }, [open, exitMs, reduced, resetKey]);

  const effectiveMounted = keyChanged ? open : mounted;
  const isMounted = open || (!reduced && effectiveMounted);
  const state: "open" | "exiting" = open ? "open" : "exiting";
  return { mounted: isMounted, state };
}

/**
 * Steps a scene forward on a timer. `schedule[n]` is how long phase n lasts
 * before moving to n + 1; a phase with no entry waits for the visitor.
 */
export function usePhase(schedule: Partial<Record<number, number>>, resetKey?: string) {
  const { reduced } = useMotion();
  const [phase, setPhase] = useState(0);
  const [prevKey, setPrevKey] = useState(resetKey);
  const keyChanged = resetKey !== prevKey;
  if (keyChanged) {
    setPrevKey(resetKey);
    setPhase(0);
  }
  const effectivePhase = keyChanged ? 0 : phase;

  const scheduleRef = useRef(schedule);
  useEffect(() => {
    scheduleRef.current = schedule;
  }, [schedule]);

  useEffect(() => {
    const delay = scheduleRef.current[effectivePhase];
    if (delay === undefined) return undefined;
    const id = window.setTimeout(
      () => setPhase((current) => (current === effectivePhase ? current + 1 : current)),
      reduced ? Math.min(delay, 400) : delay,
    );
    return () => window.clearTimeout(id);
  }, [effectivePhase, reduced, resetKey]);

  return [effectivePhase, setPhase] as const;
}

/** Reveals text a few words at a time, like a streamed reply. */
export function Stream({
  text,
  as: Tag = "p",
  delayMs = 0,
}: {
  text: string;
  as?: "p" | "span" | "li";
  delayMs?: number;
}) {
  const { reduced } = useMotion();
  const words = useMemo(() => text.split(" "), [text]);
  const [shown, setShown] = useState(0);
  const [prevText, setPrevText] = useState(text);

  const textChanged = text !== prevText;
  if (textChanged) {
    setPrevText(text);
    setShown(0);
  }
  const effectiveShown = textChanged ? 0 : shown;

  useEffect(() => {
    if (reduced || effectiveShown >= words.length) return undefined;
    const wait = effectiveShown === 0 && delayMs > 0 ? delayMs : 52;
    const id = window.setTimeout(
      () => setShown((count) => Math.min(words.length, count + 3)),
      wait,
    );
    return () => window.clearTimeout(id);
  }, [delayMs, reduced, effectiveShown, words.length]);

  const visibleCount = reduced ? words.length : effectiveShown;
  if (visibleCount === 0 && delayMs > 0) {
    return null;
  }
  return <Tag>{words.slice(0, visibleCount).join(" ")}</Tag>;
}

/** Types text into the composer a few characters at a time. */
export function useTyped(text: string, active: boolean) {
  const { reduced } = useMotion();
  const [count, setCount] = useState(0);
  const [prevText, setPrevText] = useState(text);
  const [prevActive, setPrevActive] = useState(active);

  const resetNeeded = text !== prevText || (active && !prevActive);
  if (text !== prevText) setPrevText(text);
  if (active !== prevActive) setPrevActive(active);
  if (resetNeeded) setCount(0);

  const effectiveCount = resetNeeded ? 0 : count;

  useEffect(() => {
    if (!active || reduced || effectiveCount >= text.length) return undefined;
    const id = window.setTimeout(() => setCount((value) => Math.min(text.length, value + 2)), 28);
    return () => window.clearTimeout(id);
  }, [active, effectiveCount, reduced, text.length]);

  const visibleCount = active && reduced ? text.length : effectiveCount;
  return text.slice(0, visibleCount);
}

/** Counts down once per second while active. */
export function useCountdown(from: number, active: boolean, resetKey?: string) {
  const { reduced } = useMotion();
  const [left, setLeft] = useState(from);
  const [prevKey, setPrevKey] = useState(resetKey);
  const [prevFrom, setPrevFrom] = useState(from);
  const [prevActive, setPrevActive] = useState(active);

  const resetNeeded = resetKey !== prevKey || from !== prevFrom || (active && !prevActive);
  if (resetKey !== prevKey) setPrevKey(resetKey);
  if (from !== prevFrom) setPrevFrom(from);
  if (active !== prevActive) setPrevActive(active);
  if (resetNeeded) setLeft(from);

  const effectiveLeft = resetNeeded ? from : left;

  useEffect(() => {
    if (!active || effectiveLeft <= 0) return undefined;
    const id = window.setTimeout(() => setLeft((value) => value - 1), reduced ? 250 : 1000);
    return () => window.clearTimeout(id);
  }, [active, effectiveLeft, reduced, resetKey]);

  return effectiveLeft;
}
