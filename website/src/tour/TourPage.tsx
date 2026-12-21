import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type CSSProperties,
  type FocusEvent,
  type KeyboardEvent,
  type ReactNode,
} from "react";
import { LINKS } from "../content";
import { DownloadButton } from "../components/DownloadButton";
import { usePrefersReducedMotion } from "../hooks/usePrefersReducedMotion";
import { AidenWindow } from "./AidenWindow";
import { Icon } from "./icons";
import { MotionContext, usePresence } from "./motion";
import { useTourScene } from "./scenes";
import { tourChips, tourStops, type TourStopId } from "./script";

const AUTO_ADVANCE_MS = 4000;

type NavSource = "rail" | "sidebar" | "auto" | "keyboard";

export function TourPage() {
  const reduced = usePrefersReducedMotion();
  const [index, setIndex] = useState(0);
  const [direction, setDirection] = useState<1 | -1>(1);
  const [run, setRun] = useState(0);
  const [completed, setCompleted] = useState<ReadonlySet<TourStopId>>(() => new Set());
  const [autoNext, setAutoNext] = useState(false);
  const [storyHovered, setStoryHovered] = useState(false);
  const [storyFocused, setStoryFocused] = useState(false);
  const [stageHovered, setStageHovered] = useState(false);
  const [stageFocused, setStageFocused] = useState(false);
  const [finaleDismissed, setFinaleDismissed] = useState(false);
  const [heroOffscreen, setHeroOffscreen] = useState(false);

  const heroRef = useRef<HTMLDivElement>(null);
  const storyRef = useRef<HTMLDivElement>(null);
  const stageRef = useRef<HTMLDivElement>(null);
  const finaleRef = useRef<HTMLDivElement>(null);
  const replayFallbackRef = useRef<HTMLButtonElement>(null);
  const stopRefs = useRef<Array<HTMLButtonElement | null>>([]);
  const userMovedRef = useRef(false);
  const remainingRef = useRef(AUTO_ADVANCE_MS);
  const startedAtRef = useRef<number | null>(null);
  const focusPhoneOnMountRef = useRef(false);

  const stop = tourStops[index];
  const next = tourStops[index + 1];
  const isDone = completed.has(stop.id);
  const finished = isDone && !next && !finaleDismissed;
  const sceneKey = `${stop.id}-${run}`;
  const autoPaused = storyHovered || storyFocused || stageHovered || stageFocused;

  // Pause floating hero chips once scrolled out of view
  useEffect(() => {
    const hero = heroRef.current;
    if (!hero || typeof IntersectionObserver === "undefined") return undefined;
    const observer = new IntersectionObserver(
      (entries) => {
        const entry = entries[0];
        if (entry) setHeroOffscreen(!entry.isIntersecting);
      },
      { threshold: 0.01 },
    );
    observer.observe(hero);
    return () => observer.disconnect();
  }, []);

  const bringStageIntoView = useCallback(() => {
    const stage = stageRef.current;
    if (!stage || typeof stage.getBoundingClientRect !== "function") return;
    const rect = stage.getBoundingClientRect();
    if (rect.top < 64 || rect.bottom > window.innerHeight) {
      stage.scrollIntoView?.({ behavior: reduced ? "auto" : "smooth", block: "center" });
    }
  }, [reduced]);

  const goTo = useCallback(
    (target: number, source: NavSource = "rail") => {
      setAutoNext(false);
      setStageHovered(false);
      setStageFocused(false);
      setStoryFocused(false);
      setFinaleDismissed(false);
      remainingRef.current = AUTO_ADVANCE_MS;
      startedAtRef.current = null;
      setDirection((prevDir) => (target === index ? prevDir : target > index ? 1 : -1));
      setIndex(target);
      setRun((value) => value + 1);
      if (userMovedRef.current && source === "rail") bringStageIntoView();
    },
    [bringStageIntoView, index],
  );

  const goToStop = useCallback(
    (id: TourStopId, source: NavSource = "rail") => {
      userMovedRef.current = true;
      setCompleted((previous) => {
        if (!previous.has(id)) return previous;
        const remaining = new Set(previous);
        remaining.delete(id);
        return remaining;
      });
      goTo(
        tourStops.findIndex((item) => item.id === id),
        source,
      );
    },
    [goTo],
  );

  const handleSidebarNavigate = useCallback(
    (id: TourStopId) => {
      if (id === "phone") {
        focusPhoneOnMountRef.current = true;
      }
      goToStop(id, "sidebar");
    },
    [goToStop],
  );

  // When jumping to phone via sidebar (which makes .aw inert), hand focus to the phone notification
  useEffect(() => {
    if (stop.id !== "phone" || !focusPhoneOnMountRef.current) return;
    focusPhoneOnMountRef.current = false;
    stageRef.current?.querySelector<HTMLButtonElement>(".phone-note")?.focus();
  }, [stop.id, run]);

  const handleComplete = useCallback(() => {
    setCompleted((previous) => new Set(previous).add(tourStops[index].id));
    // Reconcile focus flags against live DOM in case the activating control unmounted without firing focusout
    const active = document.activeElement;
    setStageFocused(Boolean(active && stageRef.current?.contains(active)));
    setStoryFocused(Boolean(active && storyRef.current?.contains(active)));
    if (index < tourStops.length - 1 && !reduced) {
      remainingRef.current = AUTO_ADVANCE_MS;
      setStageHovered(false);
      setAutoNext(true);
    }
  }, [index, reduced]);

  // Disable autoNext if reduced-motion is toggled on mid-countdown
  useEffect(() => {
    if (reduced && autoNext) {
      setAutoNext(false);
    }
  }, [reduced, autoNext]);

  // Pause-aware auto-advance countdown
  useEffect(() => {
    if (!autoNext || autoPaused || reduced) return undefined;
    const delay = Math.max(0, remainingRef.current);
    startedAtRef.current = Date.now();
    const id = window.setTimeout(() => {
      startedAtRef.current = null;
      remainingRef.current = AUTO_ADVANCE_MS;
      userMovedRef.current = true;
      goTo(index + 1, "auto");
    }, delay);
    return () => {
      window.clearTimeout(id);
      if (startedAtRef.current !== null) {
        const elapsed = Date.now() - startedAtRef.current;
        remainingRef.current = Math.max(0, remainingRef.current - elapsed);
        startedAtRef.current = null;
      }
    };
  }, [autoNext, autoPaused, reduced, index, goTo]);

  const dismissFinale = useCallback(() => {
    setFinaleDismissed(true);
    window.setTimeout(() => {
      replayFallbackRef.current?.focus();
    }, 0);
  }, []);

  // Finale overlay focus management & coordinated Escape dismissal
  useEffect(() => {
    if (!finished) return undefined;
    const active = document.activeElement;
    if (!active || active === document.body || stageRef.current?.contains(active)) {
      finaleRef.current?.focus();
    }
    const onKeyDown = (event: globalThis.KeyboardEvent) => {
      if (event.key === "Escape" && !event.defaultPrevented) {
        event.preventDefault();
        dismissFinale();
      }
    };
    document.addEventListener("keydown", onKeyDown);
    return () => document.removeEventListener("keydown", onKeyDown);
  }, [finished, dismissFinale]);

  const handleStopKeyDown = (event: KeyboardEvent<HTMLOListElement>) => {
    const focusedIndex = stopRefs.current.indexOf(event.target as HTMLButtonElement);
    const current = focusedIndex >= 0 ? focusedIndex : index;
    let nextIndex = -1;

    if (event.key === "ArrowDown" || event.key === "ArrowRight") {
      nextIndex = (current + 1) % tourStops.length;
    } else if (event.key === "ArrowUp" || event.key === "ArrowLeft") {
      nextIndex = (current - 1 + tourStops.length) % tourStops.length;
    } else if (event.key === "Home") {
      nextIndex = 0;
    } else if (event.key === "End") {
      nextIndex = tourStops.length - 1;
    }

    if (nextIndex < 0) return;
    event.preventDefault();
    goToStop(tourStops[nextIndex].id, "keyboard");
    stopRefs.current[nextIndex]?.focus();
  };

  const handleStoryBlur = (event: FocusEvent<HTMLElement>) => {
    if (!event.currentTarget.contains(event.relatedTarget as Node | null)) {
      setStoryFocused(false);
    }
  };

  const handleStageBlur = (event: FocusEvent<HTMLElement>) => {
    if (!event.currentTarget.contains(event.relatedTarget as Node | null)) {
      setStageFocused(false);
    }
  };

  return (
    <MotionContext.Provider value={{ reduced }}>
      <div className="tour-page">
        <section className="tp-hero wrap" aria-labelledby="tour-title">
          <div
            className={heroOffscreen ? "tp-hero-canvas is-offscreen" : "tp-hero-canvas"}
            ref={heroRef}
          >
            <div className="tp-chips" aria-hidden="true">
              {tourChips.map((chip, chipIndex) => (
                <span key={chip} className={`tp-chip tp-chip-${chipIndex}`}>
                  <span>→</span>
                  {chip}
                </span>
              ))}
            </div>
            <div className="tp-hero-inner">
              <p className="tp-eyebrow">A day with Aiden · interactive tour</p>
              <h1 id="tour-title">
                Hand it the work.
                <br />
                <em>Keep the keys.</em>
              </h1>
              <p>
                Click through a working copy of Aiden, from a Bot’s 8:00 brief to a question on your
                phone at 19:30. Every button below does what it does in the app.
              </p>
              <div className="hero-actions">
                <a className="pill pill-dark pill-lg" href="#tour">
                  Start the tour <span aria-hidden="true">↓</span>
                </a>
                <DownloadButton className="pill pill-light pill-lg" />
              </div>
            </div>
          </div>
        </section>

        <section className="tp-tour wrap" id="tour" aria-label="Interactive tour">
          <div className="tp-rail">
            <ol className="tp-stops" onKeyDown={handleStopKeyDown}>
              {tourStops.map((item, itemIndex) => {
                const state = completed.has(item.id)
                  ? "done"
                  : itemIndex === index
                    ? "current"
                    : "next";
                return (
                  <li key={item.id}>
                    <button
                      ref={(el) => {
                        stopRefs.current[itemIndex] = el;
                      }}
                      type="button"
                      className={`tp-stop tp-stop-${state}${itemIndex === index ? " is-active" : ""}`}
                      aria-current={itemIndex === index ? "step" : undefined}
                      onClick={() => goToStop(item.id, "rail")}
                    >
                      <span className="tp-stop-time">{item.time}</span>
                      <span className="tp-stop-text">
                        <b>{item.title}</b>
                        <small>{item.label}</small>
                      </span>
                      {completed.has(item.id) ? (
                        <Icon name="check" size={14} className="tp-stop-check" />
                      ) : null}
                    </button>
                  </li>
                );
              })}
            </ol>

            <div
              ref={storyRef}
              className="tp-story"
              aria-live="polite"
              onMouseEnter={() => setStoryHovered(true)}
              onMouseLeave={() => setStoryHovered(false)}
              onFocus={() => setStoryFocused(true)}
              onBlur={handleStoryBlur}
            >
              <div
                key={stop.id}
                className="tp-story-body"
                style={{ "--dir": direction } as CSSProperties}
              >
                <p className="tp-story-time">
                  {stop.time} · {stop.label}
                </p>
                <h2>{stop.title}</h2>
                <p>{stop.story}</p>
              </div>
              <div className="tp-story-foot">
                {isDone ? null : (
                  <p className="tp-try">
                    <Icon name="sparkle" size={14} /> {stop.hint}
                  </p>
                )}
                {isDone && next ? (
                  <div className="tp-next">
                    <p>
                      Up next: <b>{next.time}</b> {next.title}
                    </p>
                    {autoNext ? (
                      <span
                        className={autoPaused ? "tp-next-bar is-paused" : "tp-next-bar"}
                        style={{ animationDuration: `${AUTO_ADVANCE_MS}ms` }}
                      />
                    ) : null}
                    <div className="tp-next-actions">
                      <button
                        type="button"
                        className="pill pill-dark"
                        onClick={() => goToStop(next.id, "rail")}
                      >
                        Go to {next.time}{" "}
                        <span className="pill-arrow" aria-hidden="true">
                          →
                        </span>
                      </button>
                      {autoNext ? (
                        <button
                          type="button"
                          className="pill pill-light"
                          onClick={() => setAutoNext(false)}
                        >
                          Stay here
                        </button>
                      ) : (
                        <button
                          type="button"
                          className="pill pill-light"
                          onClick={() => goToStop(stop.id, "rail")}
                        >
                          Replay
                        </button>
                      )}
                    </div>
                  </div>
                ) : null}
                {isDone && !next && finaleDismissed ? (
                  <div className="tp-next">
                    <div className="tp-next-actions">
                      <button
                        ref={replayFallbackRef}
                        type="button"
                        className="pill pill-dark"
                        onClick={() => {
                          setCompleted(new Set());
                          goTo(0, "rail");
                        }}
                      >
                        Replay the day
                      </button>
                    </div>
                  </div>
                ) : null}
                {!isDone ? (
                  <button
                    type="button"
                    className="tp-skip"
                    onClick={() => goToStop(next ? next.id : stop.id, "rail")}
                  >
                    {next ? `Skip to ${next.time}` : "Restart this stop"}
                  </button>
                ) : null}
              </div>
            </div>
          </div>

          <div
            className="tp-stage"
            ref={stageRef}
            tabIndex={-1}
            onMouseEnter={() => {
              if (autoNext) setStageHovered(true);
            }}
            onMouseLeave={() => setStageHovered(false)}
            onFocus={() => setStageFocused(true)}
            onBlur={handleStageBlur}
          >
            <TourStage
              stopId={stop.id}
              sceneKey={sceneKey}
              direction={direction}
              disabled={finished}
              onNavigate={handleSidebarNavigate}
              onComplete={handleComplete}
            />
            {finished ? (
              <div
                className="tp-finale"
                role="dialog"
                aria-labelledby="finale-title"
                tabIndex={-1}
                ref={finaleRef}
              >
                <div className="tp-finale-card">
                  <button
                    type="button"
                    className="tp-finale-close"
                    aria-label="Dismiss summary"
                    onClick={dismissFinale}
                  >
                    <Icon name="x" size={16} />
                  </button>
                  <img src="/assets/aiden-app-icon-192.png" alt="" width="56" height="56" />
                  <h2 id="finale-title">That’s a day with Aiden.</h2>
                  <p>
                    Your folders, your models, your rules. Free beta for Apple silicon Macs and
                    Linux.
                  </p>
                  <div className="hero-actions">
                    <DownloadButton className="pill pill-dark pill-lg" />
                    <button
                      type="button"
                      className="pill pill-light pill-lg"
                      onClick={() => {
                        setCompleted(new Set());
                        goTo(0, "rail");
                      }}
                    >
                      Replay the day
                    </button>
                  </div>
                </div>
              </div>
            ) : null}
          </div>
        </section>

        <section className="tp-facts wrap" aria-label="More about Aiden">
          <article>
            <h3>Any model</h3>
            <p>
              OpenAI, Anthropic, Google, xAI, DeepSeek, OpenRouter or local. Sign in with ChatGPT,
              or add Google Antigravity over ACP (beta).
            </p>
          </article>
          <article>
            <h3>Stays with you</h3>
            <p>Chats, memory and keys live on your computer, not ours.</p>
          </article>
          <article>
            <h3>Every action has a key</h3>
            <p>⌘K finds any command, chat or setting, and every shortcut can be changed.</p>
          </article>
          <article>
            <h3>Server too</h3>
            <p>
              Run it headless on your own machine, <a href={LINKS.agentRepo}>built from source</a>,
              and use it from your phone or Mac.
            </p>
          </article>
        </section>
      </div>
    </MotionContext.Provider>
  );
}

function TourStage({
  stopId,
  sceneKey,
  direction,
  disabled,
  onNavigate,
  onComplete,
}: {
  stopId: TourStopId;
  sceneKey: string;
  direction: 1 | -1;
  disabled: boolean;
  onNavigate: (stop: TourStopId) => void;
  onComplete: () => void;
}) {
  const scene = useTourScene(stopId, sceneKey, onComplete);
  const hasPhone = Boolean(scene.phoneOverlay);
  const phonePresence = usePresence(hasPhone, 200);
  const latestPhoneRef = useRef<ReactNode>(scene.phoneOverlay);
  const [exitingPhone, setExitingPhone] = useState<ReactNode>(null);

  useEffect(() => {
    if (scene.phoneOverlay) {
      latestPhoneRef.current = scene.phoneOverlay;
    }
  });

  useEffect(() => {
    if (hasPhone) {
      setExitingPhone(null);
    } else if (phonePresence.mounted) {
      setExitingPhone(latestPhoneRef.current);
    } else {
      setExitingPhone(null);
      latestPhoneRef.current = null;
    }
  }, [hasPhone, phonePresence.mounted]);

  const renderedPhone = phonePresence.mounted ? (scene.phoneOverlay ?? exitingPhone) : null;

  return (
    <div className={hasPhone ? "tp-stage-shell tp-phone-scene" : "tp-stage-shell"}>
      <AidenWindow
        active={scene.active}
        title={scene.title}
        workspace={scene.workspace}
        sceneKey={sceneKey}
        direction={direction}
        onNavigate={onNavigate}
        composer={scene.composer}
        panel={scene.panel}
        dimmed={scene.dimmed}
        resumed={scene.resumed}
        disabled={disabled}
      >
        {scene.thread}
      </AidenWindow>
      {renderedPhone ? (
        <div
          className="phone-overlay-slot"
          data-state={phonePresence.state}
          inert={disabled || phonePresence.state === "exiting" ? true : undefined}
        >
          {renderedPhone}
        </div>
      ) : null}
    </div>
  );
}
