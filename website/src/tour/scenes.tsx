import {
  useEffect,
  useRef,
  useState,
  type CSSProperties,
  type FocusEvent,
  type KeyboardEvent,
  type ReactNode,
} from "react";
import {
  Activity,
  BotAvatar,
  Composer,
  Thinking,
  UserBubble,
  type SidebarTarget,
} from "./AidenWindow";
import { Icon } from "./icons";
import { Stream, useCountdown, useMotion, usePhase, usePresence, useTyped } from "./motion";
import type { TourStopId } from "./script";

export type TourSceneView = {
  active: SidebarTarget;
  title: string;
  workspace?: string;
  composer: ReactNode;
  panel?: ReactNode;
  dimmed?: boolean;
  resumed?: boolean;
  thread: ReactNode;
  phoneOverlay?: ReactNode;
};

const phaseSchedules: Record<TourStopId, Partial<Record<number, number>>> = {
  morning: { 0: 500, 1: 900, 2: 2400, 4: 1600 },
  fix: { 0: 2600, 2: 700, 3: 700, 4: 800, 6: 2600 },
  helpers: { 0: 1400, 3: 1600, 4: 2000, 5: 1600 },
  limit: { 0: 1800, 2: 2200 },
  phone: { 2: 1800 },
};

const completionPhase: Record<TourStopId, number> = {
  morning: 5,
  fix: 7,
  helpers: 6,
  limit: 3,
  phone: 3,
};

const dayPlan = [
  "10:00 Release review for 0.63. I put the checklist in your notes.",
  "11:30 – 1:30 Blocked for the launch post, no meetings.",
  "3:00 Design sync moved to Thursday, everyone accepted.",
];

const fixPrompt = "The pricing page feels slow on phones. Can you find out why and fix it?";

const diffLines = [
  { kind: " ", text: '<section className="pricing">' },
  { kind: "-", text: '  <img src="/assets/pricing-hero.png" />' },
  { kind: "+", text: "  <img" },
  { kind: "+", text: '    src="/assets/pricing-hero-960.webp"' },
  { kind: "+", text: '    srcSet="…960.webp 960w, …1600.webp 1600w"' },
  { kind: "+", text: '    width="1600" height="900"' },
  { kind: "+", text: '    decoding="async"' },
  { kind: "+", text: "  />" },
  { kind: " ", text: "  <h1>Simple pricing</h1>" },
] as const;

const helpers = [
  {
    title: "Map the settings IPC",
    role: "Scout",
    doneAt: 6,
    work: "Searching renderer/components",
  },
  { title: "Plan the migration", role: "Planner", doneAt: 9, work: "Reviewing context" },
  { title: "Review the diff", role: "Reviewer", doneAt: 12, work: "Reading the change" },
] as const;

function Diff({ numbered }: { numbered?: boolean }) {
  let line = 4;
  return (
    <pre className="aw-diff">
      {diffLines.map((row, index) => {
        if (row.kind !== "-") line += 1;
        return (
          <code
            key={index}
            className={row.kind === "+" ? "add" : row.kind === "-" ? "del" : undefined}
          >
            {numbered ? <span className="ln">{row.kind === "-" ? "" : line}</span> : null}
            <span className="mark">{row.kind}</span>
            {row.text}
          </code>
        );
      })}
    </pre>
  );
}

/** Leaf component so 28ms typing ticks only re-render the composer, not AidenWindow or Diff. */
function TypedComposer({
  text,
  active,
  sendReady,
  onSend,
}: {
  text: string;
  active: boolean;
  sendReady: boolean;
  onSend: () => void;
}) {
  const typed = useTyped(text, active);
  return (
    <Composer
      text={active ? typed : undefined}
      model="Qwen3 Coder 30B"
      access="Ask first"
      sendReady={sendReady}
      onSend={onSend}
    />
  );
}

export function useTourScene(
  stopId: TourStopId,
  sceneKey: string,
  onComplete: () => void,
): TourSceneView {
  const { reduced } = useMotion();
  const [phase, setPhase] = usePhase(phaseSchedules[stopId], sceneKey);

  // Per-stop interactive state, reset synchronously on sceneKey change with effective values derived immediately.
  const [prevKey, setPrevKey] = useState(sceneKey);
  const [choiceState, setChoice] = useState<"yes" | "no" | null>(null);
  const [menuOpenState, setMenuOpen] = useState(false);
  const [scopeState, setScope] = useState("Allowed once");
  const [deniedState, setDenied] = useState(false);
  const [tickState, setTick] = useState(0);
  const [allowedState, setAllowed] = useState<boolean | null>(null);

  const keyChanged = prevKey !== sceneKey;
  if (keyChanged) {
    setPrevKey(sceneKey);
    setChoice(null);
    setMenuOpen(false);
    setScope("Allowed once");
    setDenied(false);
    setTick(0);
    setAllowed(null);
  }

  const choice = keyChanged ? null : choiceState;
  const menuOpen = keyChanged ? false : menuOpenState;
  const scope = keyChanged ? "Allowed once" : scopeState;
  const denied = keyChanged ? false : deniedState;
  const tick = keyChanged ? 0 : tickState;
  const allowed = keyChanged ? null : allowedState;

  const completedKeyRef = useRef<string | null>(null);
  useEffect(() => {
    const target = completionPhase[stopId];
    if (phase >= target && completedKeyRef.current !== sceneKey) {
      completedKeyRef.current = sceneKey;
      onComplete();
    }
  }, [phase, stopId, sceneKey, onComplete]);

  // HelpersScene subagent progress timer
  useEffect(() => {
    if (stopId !== "helpers" || phase !== 1) return undefined;
    if (tick >= 12) {
      setPhase(2);
      return undefined;
    }
    const id = window.setTimeout(() => setTick((value) => value + 1), reduced ? 60 : 320);
    return () => window.clearTimeout(id);
  }, [stopId, phase, tick, reduced, setPhase]);

  // LimitScene countdown timer
  const left = useCountdown(8, stopId === "limit" && phase === 1, sceneKey);
  useEffect(() => {
    if (stopId === "limit" && phase === 1 && left <= 0) setPhase(2);
  }, [stopId, phase, left, setPhase]);

  // FixScene split-button popover focus, keyboard & click-outside handling
  const splitRef = useRef<HTMLDivElement>(null);
  const splitToggleRef = useRef<HTMLButtonElement>(null);
  const menuRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!menuOpen) return undefined;
    const firstItem = menuRef.current?.querySelector<HTMLButtonElement>('[role="menuitem"]');
    firstItem?.focus();

    const onKeyDown = (event: globalThis.KeyboardEvent) => {
      if (event.key === "Escape" && !event.defaultPrevented) {
        event.preventDefault();
        setMenuOpen(false);
        splitToggleRef.current?.focus();
      }
    };
    const onPointerDown = (event: PointerEvent) => {
      const target = event.target;
      if (target instanceof Node && !splitRef.current?.contains(target)) {
        setMenuOpen(false);
      }
    };
    document.addEventListener("keydown", onKeyDown);
    document.addEventListener("pointerdown", onPointerDown);
    return () => {
      document.removeEventListener("keydown", onKeyDown);
      document.removeEventListener("pointerdown", onPointerDown);
    };
  }, [menuOpen]);

  // Intra-scene presence states reset immediately when sceneKey changes (no ghost elements on replay/switch)
  const morningThinking = usePresence(stopId === "morning" && phase === 1, 110, sceneKey);
  const morningQuestion = usePresence(stopId === "morning" && phase === 3, 120, sceneKey);
  const fixThinking = usePresence(stopId === "fix" && phase === 2, 110, sceneKey);
  const fixMenu = usePresence(
    stopId === "fix" && phase === 5 && !denied && menuOpen,
    110,
    sceneKey,
  );
  const limitWait = usePresence(stopId === "limit" && phase === 1, 120, sceneKey);
  const phoneLock = usePresence(stopId === "phone" && phase === 0, 140, sceneKey);

  if (stopId === "morning") {
    const answer = (value: "yes" | "no") => {
      setChoice(value);
      setPhase(4);
    };

    return {
      active: "chief",
      title: "Chief of Staff",
      composer: <Composer model="Claude Sonnet" placeholder="Message Chief of Staff" />,
      thread: (
        <>
          {phase >= 1 ? <UserBubble>What does my day look like?</UserBubble> : null}
          {morningThinking.mounted ? <Thinking state={morningThinking.state} /> : null}
          {phase >= 2 ? (
            <div className="aw-agent">
              <p>Here’s your day:</p>
              <ul>
                {dayPlan.map((line, i) => (
                  <Stream key={line} as="li" text={line} delayMs={i * 140} />
                ))}
              </ul>
              <Stream
                text="Three emails were waiting on you. I drafted replies; they’re in Drafts for you to check before sending."
                delayMs={420}
              />
            </div>
          ) : null}
          {morningQuestion.mounted ? (
            <div
              className="aw-question"
              data-state={morningQuestion.state}
              inert={morningQuestion.state === "exiting" ? true : undefined}
              role="group"
              aria-label="Question from Chief of Staff"
            >
              <span className="aw-question-tag">1. Routine</span>
              <strong>Want a morning brief like this every weekday?</strong>
              <span className="aw-question-sub">1 of 1 · Choose an option or write an answer</span>
              <button type="button" className="aw-option tour-hint" onClick={() => answer("yes")}>
                <span className="aw-option-num">1</span>
                <span>
                  <b>Yes, at 8:00 AM</b>
                  <small>I’ll send it here each weekday.</small>
                </span>
              </button>
              <button type="button" className="aw-option" onClick={() => answer("no")}>
                <span className="aw-option-num">2</span>
                <span>
                  <b>Not now</b>
                  <small>Ask me again next week.</small>
                </span>
              </button>
            </div>
          ) : null}
          {phase >= 4 && choice === "yes" ? (
            <>
              <div className="aw-routine">
                <Icon name="clock" size={14} />
                <span>
                  <b>Routine added</b> · Morning brief · Weekdays at 8:00 AM
                </span>
              </div>
              <div className="aw-agent">
                <Stream text="Done. It will be ready at 8:00 each weekday. I won’t send anything for you without asking." />
              </div>
            </>
          ) : null}
          {phase >= 4 && choice === "no" ? (
            <div className="aw-agent">
              <Stream text="No problem. Nothing repeats unless you say yes, so I’ll ask again next week." />
            </div>
          ) : null}
        </>
      ),
    };
  }

  if (stopId === "fix") {
    const allow = (label: string) => {
      setScope(label);
      setMenuOpen(false);
      setPhase(6);
    };

    const handleSplitBlur = (event: FocusEvent<HTMLDivElement>) => {
      if (menuOpen && !event.currentTarget.contains(event.relatedTarget as Node | null)) {
        setMenuOpen(false);
      }
    };

    const handleMenuKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
      if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
      const items = Array.from(
        menuRef.current?.querySelectorAll<HTMLButtonElement>('[role="menuitem"]') ?? [],
      );
      if (!items.length) return;
      event.preventDefault();
      const currentIdx = items.indexOf(document.activeElement as HTMLButtonElement);
      const delta = event.key === "ArrowDown" ? 1 : -1;
      const nextIdx = (currentIdx + delta + items.length) % items.length;
      items[nextIdx]?.focus();
    };

    const panel =
      phase >= 6 ? (
        <aside className="aw-panel" aria-label="Changes">
          <div className="aw-panel-tabs">
            <span className="on">Changes</span>
            <span>Compare</span>
          </div>
          <div className="aw-panel-branch">
            <Icon name="branch" size={12} /> main <span>1 file</span>
          </div>
          <div className="aw-panel-file">
            <Icon name="file" size={13} /> src/pages/Pricing.tsx <span className="add">+6</span>
            <span className="del">−1</span>
          </div>
          <Diff numbered />
        </aside>
      ) : undefined;

    return {
      active: "pricing",
      title: "Speed up the pricing page",
      workspace: "aiden-website",
      panel,
      composer: (
        <TypedComposer
          key={sceneKey}
          text={fixPrompt}
          active={phase <= 1}
          sendReady={phase === 1}
          onSend={() => setPhase(2)}
        />
      ),
      thread: (
        <>
          {phase >= 2 ? <UserBubble>{fixPrompt}</UserBubble> : null}
          {phase >= 3 ? <Activity icon="file">Read src/pages/Pricing.tsx</Activity> : null}
          {phase >= 4 ? (
            <Activity icon="terminal">Ran npx lighthouse --preset=mobile</Activity>
          ) : null}
          {fixThinking.mounted ? <Thinking state={fixThinking.state} /> : null}
          {phase === 5 && !denied ? (
            <div className="aw-approval" role="group" aria-label="Approval needed">
              <div className="aw-approval-head">
                <span className="aw-approval-icon">
                  <Icon name="file" size={16} />
                </span>
                <div>
                  <strong>Edit src/pages/Pricing.tsx?</strong>
                  <small>This folder is set to Ask first, so Aiden waits for you.</small>
                </div>
              </div>
              <Diff />
              <div className="aw-approval-actions">
                <button
                  type="button"
                  className="aw-btn"
                  onClick={() => {
                    setMenuOpen(false);
                    setDenied(true);
                  }}
                >
                  Deny
                </button>
                <div className="aw-split" ref={splitRef} onBlur={handleSplitBlur}>
                  <button
                    type="button"
                    className="aw-btn aw-btn-primary tour-hint"
                    onClick={() => allow("Allowed once")}
                  >
                    Allow once
                  </button>
                  <button
                    ref={splitToggleRef}
                    type="button"
                    className="aw-btn aw-btn-primary aw-split-toggle"
                    aria-label="More ways to allow"
                    aria-haspopup="menu"
                    aria-controls="fix-allow-menu"
                    aria-expanded={menuOpen}
                    onClick={() => setMenuOpen((open) => !open)}
                  >
                    <Icon name="chevronDown" size={13} />
                  </button>
                  {fixMenu.mounted ? (
                    <div
                      id="fix-allow-menu"
                      ref={menuRef}
                      className="aw-menu"
                      data-state={fixMenu.state}
                      inert={fixMenu.state === "exiting" ? true : undefined}
                      role="menu"
                      onKeyDown={handleMenuKeyDown}
                    >
                      <button
                        type="button"
                        role="menuitem"
                        onClick={() => allow("Allowed for this chat")}
                      >
                        Allow for this chat
                      </button>
                      <button
                        type="button"
                        role="menuitem"
                        onClick={() => allow("Always allowed in this workspace")}
                      >
                        Always in this workspace
                      </button>
                    </div>
                  ) : null}
                </div>
              </div>
            </div>
          ) : null}
          {phase === 5 && denied ? (
            <div className="aw-agent">
              <p>
                Okay, I didn’t change anything. The image is still 4.8 MB, so the page stays slow on
                phones.
              </p>
              <button type="button" className="aw-btn tour-hint" onClick={() => setDenied(false)}>
                Show the change again
              </button>
            </div>
          ) : null}
          {phase >= 6 ? (
            <div className="aw-agent">
              <div className="aw-activity aw-approved">
                <Icon name="check" size={13} /> {scope} · Edited src/pages/Pricing.tsx
              </div>
              <Stream text="Found it. The pricing page loads a 4.8 MB PNG hero before anything else can paint." />
              <h4>What I changed</h4>
              <ol>
                <Stream
                  as="li"
                  text="Serve a 960 px WebP (212 KB), with larger sizes for big screens."
                  delayMs={120}
                />
                <Stream
                  as="li"
                  text="Added width and height so the layout no longer jumps."
                  delayMs={240}
                />
                <Stream
                  as="li"
                  text="Kept it loading first, since it’s above the fold."
                  delayMs={360}
                />
              </ol>
              <table className="aw-table">
                <thead>
                  <tr>
                    <th>Metric (mobile)</th>
                    <th>Before</th>
                    <th>After</th>
                  </tr>
                </thead>
                <tbody>
                  <tr>
                    <td>Largest paint</td>
                    <td>3.9 s</td>
                    <td>1.2 s</td>
                  </tr>
                  <tr>
                    <td>Layout shift</td>
                    <td>0.21</td>
                    <td>0.00</td>
                  </tr>
                </tbody>
              </table>
              {phase >= 7 ? <p>Want me to run the build and open a pull request?</p> : null}
            </div>
          ) : null}
        </>
      ),
    };
  }

  if (stopId === "helpers") {
    const running = helpers.filter((helper) => tick < helper.doneAt);
    const checks = [
      { name: "lint", state: "pass" },
      { name: "build", state: phase >= 4 ? "pass" : "run" },
      { name: "unit", state: phase === 4 ? "fail" : phase >= 6 ? "pass" : "run" },
    ] as const;

    const chips =
      phase === 1 ? (
        <span className="aw-subagent-pill">
          <span className="aw-spinner" aria-hidden="true" />
          {running.length} subagents · {running[0]?.title ?? "Finishing"}
        </span>
      ) : phase >= 3 ? (
        <span className="aw-follow-chip">
          <Icon name="pullRequest" size={12} /> Following #42
          {phase >= 6 ? " · checks passed" : ""}
        </span>
      ) : undefined;

    return {
      active: "settings",
      title: "Settings feels slow",
      workspace: "aiden-website",
      composer: <Composer model="Qwen3 Coder 30B" access="Ask first" chips={chips} />,
      thread: (
        <>
          <UserBubble>
            The Settings page feels slow to open. Can you find out why and fix it?
          </UserBubble>
          <div className="aw-agent">
            <Stream text="I’ll split this up: one helper maps the IPC calls, one plans the change, and one reviews the result." />
          </div>
          {phase >= 1 ? (
            <div className="aw-subagents" role="group" aria-label="Subagents">
              <div className="aw-subagents-head">
                <Icon name="sparkle" size={13} />
                <b>Kicked off 3 subagents</b>
                <span>{running.length ? `${running.length} working` : "All done"}</span>
              </div>
              {helpers.map((helper, i) => {
                const done = tick >= helper.doneAt;
                return (
                  <div
                    key={helper.title}
                    className={done ? "aw-subagent done" : "aw-subagent"}
                    style={{ "--stagger": `${i * 45}ms` } as CSSProperties}
                  >
                    {done ? (
                      <Icon name="check" size={13} className="aw-check-pop" />
                    ) : (
                      <span className="aw-spinner" aria-hidden="true" />
                    )}
                    <span>
                      <b>{helper.title}</b> <i>{helper.role}</i>
                      <small>{done ? "Finished" : helper.work}</small>
                    </span>
                    <time>{Math.min(tick, helper.doneAt) * 7}s</time>
                  </div>
                );
              })}
            </div>
          ) : null}
          {phase >= 2 ? (
            <div className="aw-agent">
              <Stream text="All three finished. Settings now asks for everything in one batched call, and I opened a pull request." />
              <div className="aw-pr">
                <Icon name="pullRequest" size={15} />
                <span>
                  <b>#42 Batch the Settings IPC calls</b>
                  <small>aiden-website · 3 checks</small>
                </span>
                {phase === 2 ? (
                  <button
                    type="button"
                    className="aw-btn aw-btn-primary tour-hint"
                    onClick={() => setPhase(3)}
                  >
                    Follow until checks pass
                  </button>
                ) : null}
              </div>
            </div>
          ) : null}
          {phase >= 3 ? (
            <ul className="aw-checks" aria-label="Checks on #42">
              {checks.map((check, i) => (
                <li
                  key={check.name}
                  className={check.state}
                  style={{ "--stagger": `${i * 40}ms` } as CSSProperties}
                >
                  {check.state === "pass" ? (
                    <Icon name="check" size={13} className="aw-check-pop" />
                  ) : check.state === "fail" ? (
                    <Icon name="x" size={13} />
                  ) : (
                    <span className="aw-spinner" aria-hidden="true" />
                  )}
                  {check.name}
                </li>
              ))}
            </ul>
          ) : null}
          {phase >= 4 ? (
            <div className="aw-agent">
              <Stream text="A check failed: unit. settings-ipc.test.ts expected 3 calls and got 1. Updating the test to match the batched call." />
            </div>
          ) : null}
          {phase >= 5 ? <Activity icon="branch">Pushed a fix to #42</Activity> : null}
          {phase >= 6 ? (
            <div className="aw-agent">
              <Stream text="All 3 checks passed. #42 is ready for your review." />
            </div>
          ) : null}
        </>
      ),
    };
  }

  if (stopId === "limit") {
    return {
      active: "release",
      title: "Release notes for 0.63",
      workspace: "aiden-website",
      composer: <Composer model="ChatGPT sign-in" access="Ask first" />,
      thread: (
        <>
          <UserBubble>Draft the release notes for 0.63 from the merged pull requests.</UserBubble>
          <div className="aw-agent">
            <Activity icon="pullRequest">Read 14 merged pull requests</Activity>
            <h4>Aiden 0.63</h4>
            <ul>
              <Stream
                as="li"
                text="Spending limits: dollar caps per chat, per Bot and per routine run."
              />
              <Stream
                as="li"
                text="Bots can wake up on a schedule, a file change or a link."
                delayMs={160}
              />
            </ul>
          </div>
          {limitWait.mounted ? (
            <div
              className="aw-wait"
              data-state={limitWait.state}
              inert={limitWait.state === "exiting" ? true : undefined}
              role="status"
            >
              <Icon name="hourglass" size={14} />
              <span>
                <b>Waiting for your ChatGPT plan’s usage limit</b>
                <small>
                  Next try in 0:{String(Math.max(left, 0)).padStart(2, "0")} · same model, nothing
                  switched
                </small>
              </span>
              <button type="button" className="aw-btn tour-hint" onClick={() => setPhase(2)}>
                <Icon name="refresh" size={12} /> Retry now
              </button>
            </div>
          ) : null}
          {phase >= 2 ? (
            <div className="aw-agent">
              <div className="aw-activity aw-approved">
                <Icon name="check" size={13} /> Limit cleared · continuing with the same model
              </div>
              <ul>
                <Stream
                  as="li"
                  text="Keyboard: every action now has a shortcut, and you can change them."
                />
                <Stream
                  as="li"
                  text="Subagents show up in a pill above the message box, with Stop."
                  delayMs={160}
                />
              </ul>
            </div>
          ) : null}
        </>
      ),
    };
  }

  // PhoneScene (19:30)
  const decide = (value: boolean) => {
    setAllowed(value);
    setPhase(2);
  };

  return {
    active: "researcher",
    title: "Researcher",
    dimmed: true,
    resumed: phase >= 2 && allowed === true,
    composer: <Composer model="Claude Sonnet" placeholder="Message Researcher" />,
    thread: (
      <>
        <UserBubble>
          Compare the four battery reviews I saved and tell me which laptop lasts longest.
        </UserBubble>
        <Activity icon="file">Read 2 of 4 reviews</Activity>
        {phase < 2 || allowed === false ? (
          <div className="aw-wait">
            <Icon name="bell" size={14} />
            <span>
              <b>Paused: Researcher reached its $25.00 limit for October</b>
              <small>Waiting for you</small>
            </span>
          </div>
        ) : (
          <div className="aw-agent">
            <Stream text="Thanks. Picking up with the last 2 reviews now." />
          </div>
        )}
      </>
    ),
    phoneOverlay: (
      <div className="phone" role="group" aria-label="Aiden On The Go on a phone">
        <div className="phone-notch" aria-hidden="true" />
        {phase >= 1 ? (
          <div className="phone-app">
            <div className="phone-app-head">
              <BotAvatar kind="res" size={22} />
              <b>Researcher</b>
            </div>
            <div className="phone-app-body">
              <div className="phone-card">
                <span className="phone-card-tag">Needs you</span>
                <b>Monthly limit reached</b>
                <p>
                  $25.00 of $25.00 spent in October. Allow more to finish the battery comparison.
                </p>
                {phase === 1 ? (
                  <div className="phone-card-actions">
                    <button
                      type="button"
                      className="aw-btn aw-btn-primary tour-hint"
                      onClick={() => decide(true)}
                    >
                      Allow $10 more
                    </button>
                    <button type="button" className="aw-btn" onClick={() => decide(false)}>
                      Not now
                    </button>
                  </div>
                ) : (
                  <p className="phone-card-result">
                    <Icon name="check" size={13} className="aw-check-pop" />
                    {allowed
                      ? "Allowed $10 more. Researcher is back at work on your computer."
                      : "Left paused. Researcher will wait until you decide."}
                  </p>
                )}
              </div>
              <p className="phone-footnote">
                The work runs on your computer. Your phone only answers.
              </p>
            </div>
          </div>
        ) : null}
        {phoneLock.mounted ? (
          <div
            className="phone-lock"
            data-state={phoneLock.state}
            inert={phoneLock.state === "exiting" ? true : undefined}
          >
            <p className="phone-time">7:30</p>
            <p className="phone-date">Tuesday, October 27</p>
            <button type="button" className="phone-note tour-hint" onClick={() => setPhase(1)}>
              <span className="phone-app-icon" aria-hidden="true">
                <img src="/assets/aiden-app-icon-192.png" alt="" width="22" height="22" />
              </span>
              <span>
                <b>Researcher needs you</b>
                <small>Reached its $25.00 limit for October. Tap to decide.</small>
              </span>
            </button>
          </div>
        ) : null}
      </div>
    ),
  };
}
