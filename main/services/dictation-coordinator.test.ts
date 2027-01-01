import assert from "node:assert/strict";
import test from "node:test";
import { captureAnalyticsEvents } from "./analytics/test-support.js";
import type { DictationStatePayload } from "../../renderer/shared/dictation.js";
import {
  DictationCoordinator,
  HISTORY_ACK_TIMEOUT_MS,
  HOLD_RELEASE_GRACE_MS,
  TRANSCRIPTION_WATCHDOG_MS,
  transcriptionWatchdogMs,
  VOICE_CHECK_FAILED_MESSAGE,
  type DictationCoordinatorDeps,
} from "./dictation-coordinator.js";
import { HYBRID_TAP_THRESHOLD_MS } from "../../renderer/shared/dictation-preferences.js";
import {
  MAX_TIMER_DELAY_MS,
  transcriptionBudgetMs,
} from "../../renderer/lib/dictation-operation-gate.js";
import type { DictationHistoryPolicy } from "../../renderer/shared/dictation-history.js";
import type { DictationHistoryRecord } from "./dictation-history-core.js";
import { deferred } from "../shared/async-test-support.js";

function dormantTimer(): NodeJS.Timeout {
  const timer = setTimeout(() => {}, 60_000);
  timer.unref();
  return timer;
}

function harness(overrides: Partial<DictationCoordinatorDeps> = {}) {
  const events: DictationStatePayload[] = [];
  let hidden = 0;
  const deps: DictationCoordinatorDeps = {
    showPill: async () => false,
    hidePill: () => {
      hidden += 1;
    },
    destroyPill: () => {},
    broadcast: (payload) => events.push(payload),
    paste: async () => "pasted",
    setTimer: () => dormantTimer(),
    clearTimer: (timer) => clearTimeout(timer),
    logError: () => {},
    ...overrides,
  };
  return {
    coordinator: new DictationCoordinator(deps),
    events,
    hidden: () => hidden,
  };
}

test("a second toggle press during cold pill startup is latched as stop", async () => {
  const shown = deferred<boolean>();
  const subject = harness({ showPill: () => shown.promise });
  const first = subject.coordinator.press();
  const second = subject.coordinator.press();
  shown.resolve(true);
  await Promise.all([first, second]);
  assert.equal(subject.coordinator.currentStage, "starting");
  assert.equal(subject.events.length, 0);
  await subject.coordinator.ready();
  assert.equal(subject.coordinator.currentStage, "transcribing");
  assert.deepEqual(
    subject.events.map((event) => event.state),
    ["recording", "stopping"],
  );
  assert.equal(subject.hidden(), 0);
});

test("duplicate pill ready messages start one recorder only", async () => {
  const subject = harness();
  await subject.coordinator.press();
  await Promise.all([subject.coordinator.ready(), subject.coordinator.ready()]);
  assert.equal(subject.coordinator.currentStage, "recording");
  assert.deepEqual(
    subject.events.map((event) => event.state),
    ["recording"],
  );
});

test("a new hotkey waits for transcript delivery before starting another recording", async () => {
  const delivered = deferred<"pasted">();
  const pasteStarted = deferred<void>();
  const subject = harness({
    paste: () => {
      pasteStarted.resolve();
      return delivered.promise;
    },
  });
  await subject.coordinator.ready();
  await subject.coordinator.press();
  await subject.coordinator.press();
  const operationId = subject.coordinator.currentOperationId!;
  const result = subject.coordinator.result("first", operationId);
  const next = subject.coordinator.press();
  await pasteStarted.promise;
  assert.equal(subject.coordinator.currentStage, "delivering");
  delivered.resolve("pasted");
  await Promise.all([result, next]);
  assert.deepEqual(
    subject.events.map((event) => event.state),
    ["recording", "stopping", "delivering", "pasted", "recording"],
  );
  assert.equal(subject.coordinator.currentStage, "recording");
});

test("a hotkey cancels a stuck transcription and ignores its late result", async () => {
  const subject = harness();
  await subject.coordinator.ready();
  await subject.coordinator.press();
  await subject.coordinator.press();
  const operationId = subject.coordinator.currentOperationId!;
  await subject.coordinator.press();
  await subject.coordinator.result("late transcript", operationId);
  assert.deepEqual(
    subject.events.map((event) => event.state),
    ["recording", "stopping", "cancelled"],
  );
  assert.equal(subject.coordinator.currentStage, "idle");
});

test("hold-to-talk release stops recording after the grace window", async () => {
  let grace: (() => void) | undefined;
  const subject = harness({
    isHoldToTalk: () => true,
    getHoldKeyCode: () => 2,
    startHoldWatch: () => () => {},
    setTimer: (callback, delayMs) => {
      if (delayMs === HOLD_RELEASE_GRACE_MS) grace = callback;
      return dormantTimer();
    },
  });
  await subject.coordinator.ready();
  await subject.coordinator.press();
  assert.equal(subject.coordinator.currentStage, "recording");
  await subject.coordinator.release();
  assert.ok(grace);
  grace();
  await new Promise((resolve) => setImmediate(resolve));
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(subject.coordinator.currentStage, "transcribing");
  assert.deepEqual(
    subject.events.map((event) => event.state),
    ["recording", "stopping"],
  );
});

test("hold-to-talk falls back to press-to-stop when the key watch cannot start", async () => {
  const subject = harness({
    isHoldToTalk: () => true,
    getHoldKeyCode: () => 2,
    startHoldWatch: () => null,
  });
  await subject.coordinator.ready();
  await subject.coordinator.press();
  await subject.coordinator.press();
  assert.equal(subject.coordinator.currentStage, "transcribing");
  assert.deepEqual(
    subject.events.map((event) => event.state),
    ["recording", "recording", "stopping"],
  );
  assert.match(subject.events[1].message ?? "", /press again to stop/u);
});

test("hold-to-talk falls back to press-to-stop when the key watch dies after start", async () => {
  let failWatch: (() => void) | undefined;
  const subject = harness({
    isHoldToTalk: () => true,
    getHoldKeyCode: () => 2,
    startHoldWatch: (_keyCode, _onRelease, onFailed) => {
      failWatch = onFailed;
      return () => {};
    },
  });
  await subject.coordinator.ready();
  await subject.coordinator.press();
  assert.equal(subject.coordinator.currentStage, "recording");
  failWatch?.();
  await subject.coordinator.press();
  assert.equal(subject.coordinator.currentStage, "transcribing");
  assert.deepEqual(
    subject.events.map((event) => event.state),
    ["recording", "recording", "stopping"],
  );
  assert.match(subject.events[1].message ?? "", /press again to stop/u);
});

test("hold-to-talk falls back to press-to-stop when the key watch throws", async () => {
  const subject = harness({
    isHoldToTalk: () => true,
    getHoldKeyCode: () => 2,
    startHoldWatch: () => {
      throw new Error("watch failed");
    },
  });
  await subject.coordinator.ready();
  await subject.coordinator.press();
  await subject.coordinator.press();
  assert.equal(subject.coordinator.currentStage, "transcribing");
  assert.deepEqual(
    subject.events.map((event) => event.state),
    ["recording", "recording", "stopping"],
  );
  assert.match(subject.events[1].message ?? "", /press again to stop/u);
});

test("hold-to-talk re-press during the release grace window still stops recording", async () => {
  let grace: (() => void) | undefined;
  let watchStops = 0;
  const subject = harness({
    isHoldToTalk: () => true,
    getHoldKeyCode: () => 2,
    startHoldWatch: () => () => {
      watchStops += 1;
    },
    setTimer: (callback, delayMs) => {
      if (delayMs === HOLD_RELEASE_GRACE_MS) grace = callback;
      return dormantTimer();
    },
  });
  await subject.coordinator.ready();
  await subject.coordinator.press();
  await subject.coordinator.release();
  assert.ok(watchStops >= 1);
  assert.equal(subject.coordinator.currentStage, "recording");
  await subject.coordinator.press();
  assert.equal(subject.coordinator.currentStage, "transcribing");
  assert.deepEqual(
    subject.events.map((event) => event.state),
    ["recording", "stopping"],
  );
  grace?.();
  await new Promise((resolve) => setImmediate(resolve));
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(subject.coordinator.currentStage, "transcribing");
});

test("hold-to-talk repeats do not stop while the key watch is active", async () => {
  const subject = harness({
    isHoldToTalk: () => true,
    getHoldKeyCode: () => 2,
    startHoldWatch: () => () => {},
  });
  await subject.coordinator.ready();
  await subject.coordinator.press();
  await subject.coordinator.press();
  assert.equal(subject.coordinator.currentStage, "recording");
  assert.deepEqual(
    subject.events.map((event) => event.state),
    ["recording"],
  );
});

test("silence stop ends an in-progress recording", async () => {
  const subject = harness();
  await subject.coordinator.ready();
  await subject.coordinator.press();
  await subject.coordinator.stopRecording();
  assert.equal(subject.coordinator.currentStage, "transcribing");
  assert.deepEqual(
    subject.events.map((event) => event.state),
    ["recording", "stopping"],
  );
});

test("cleanup failures still paste the original transcript", async () => {
  const pasted: string[] = [];
  const subject = harness({
    shouldCleanup: () => true,
    cleanupTranscript: async () => {
      throw new Error("model unavailable");
    },
    paste: async (text) => {
      pasted.push(text);
      return "pasted";
    },
  });
  await subject.coordinator.ready();
  await subject.coordinator.press();
  await subject.coordinator.press();
  await subject.coordinator.result("hello there", subject.coordinator.currentOperationId!);
  assert.deepEqual(pasted, ["hello there"]);
  assert.deepEqual(
    subject.events.map((event) => event.state),
    ["recording", "stopping", "delivering", "pasted"],
  );
});

test("a Secure Input copy result reaches the pill and lingers longer than a paste", async () => {
  async function deliver(result: Awaited<ReturnType<DictationCoordinatorDeps["paste"]>>) {
    const delays: number[] = [];
    const subject = harness({
      paste: async () => result,
      setTimer: (_callback, delayMs) => {
        delays.push(delayMs);
        return dormantTimer();
      },
    });
    await subject.coordinator.ready();
    await subject.coordinator.press();
    await subject.coordinator.press();
    const before = delays.length;
    await subject.coordinator.result("hello there", subject.coordinator.currentOperationId!);
    assert.ok(delays.length > before, "delivery schedules the pill hide");
    return { events: subject.events, hideDelay: delays[delays.length - 1]! };
  }

  const secure = await deliver({
    outcome: "copied",
    reason: "secure-input",
    message: "Transcript copied — press ⌘V to paste.",
  });
  const pasted = await deliver({ outcome: "pasted" });
  assert.deepEqual(secure.events[secure.events.length - 1], {
    state: "copied",
    operationId: secure.events[0]!.operationId,
    reason: "secure-input",
    message: "Transcript copied — press ⌘V to paste.",
  });
  assert.ok(secure.hideDelay > pasted.hideDelay);
});

test("pill errors stay up long enough to read, longer for longer guidance", async () => {
  async function failWith(message: string) {
    const delays: number[] = [];
    const subject = harness({
      setTimer: (_callback, delayMs) => {
        delays.push(delayMs);
        return dormantTimer();
      },
    });
    await subject.coordinator.ready();
    await subject.coordinator.press();
    await subject.coordinator.press();
    const before = delays.length;
    await subject.coordinator.error(message, subject.coordinator.currentOperationId!);
    assert.equal(subject.events[subject.events.length - 1]?.state, "error");
    assert.ok(delays.length > before, "an error schedules the pill hide");
    return delays[delays.length - 1]!;
  }

  const short = await failWith("No speech detected.");
  const long = await failWith(
    "OpenAI needs an API key for voice input. Add it in Settings → Models & Providers → Providers, then try again.",
  );
  const runaway = await failWith("x".repeat(5_000));
  assert.ok(short >= 4_000, `short errors stay at least 4 s (got ${short})`);
  assert.ok(long > short, "longer guidance stays up longer");
  assert.ok(runaway <= 10_000, "a pathological message still clears");
});

test("hold release during cold startup is latched and stops after ready", async () => {
  const shown = deferred<boolean>();
  const subject = harness({
    showPill: () => shown.promise,
    isHoldToTalk: () => true,
    getHoldKeyCode: () => 2,
    startHoldWatch: () => () => {},
  });
  const press = subject.coordinator.press();
  const release = subject.coordinator.release();
  shown.resolve(true);
  await Promise.all([press, release]);
  assert.equal(subject.coordinator.currentStage, "starting");
  await subject.coordinator.ready();
  assert.equal(subject.coordinator.currentStage, "transcribing");
  assert.deepEqual(
    subject.events.map((event) => event.state),
    ["recording", "stopping"],
  );
});

test("interaction mode is frozen until the active recording finishes", async () => {
  let holdToTalk = true;
  const subject = harness({
    isHoldToTalk: () => holdToTalk,
    getHoldKeyCode: () => 2,
    startHoldWatch: () => () => {},
  });
  await subject.coordinator.ready();
  await subject.coordinator.press();
  holdToTalk = false;
  await subject.coordinator.press();
  assert.equal(subject.coordinator.currentStage, "recording", "repeat remains ignored");
  await subject.coordinator.release();
  assert.equal(subject.coordinator.currentStage, "recording", "release grace remains active");
});

test("transcription watchdog always produces a terminal error", async () => {
  let watchdog: (() => void) | undefined;
  const subject = harness({
    setTimer: (callback, delayMs) => {
      if (delayMs === TRANSCRIPTION_WATCHDOG_MS) watchdog = callback;
      return dormantTimer();
    },
  });
  await subject.coordinator.ready();
  await subject.coordinator.press();
  await subject.coordinator.press();
  assert.ok(watchdog);
  watchdog();
  await new Promise((resolve) => setImmediate(resolve));
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(subject.coordinator.currentStage, "idle");
  assert.deepEqual(
    subject.events.map((event) => event.state),
    ["recording", "stopping", "error"],
  );
  assert.match(subject.events[subject.events.length - 1]?.message ?? "", /took too long/u);
});

test("late progress and results from a cancelled operation cannot affect the next one", async () => {
  const pasted: string[] = [];
  const subject = harness({
    paste: async (text) => {
      pasted.push(text);
      return "pasted";
    },
  });
  await subject.coordinator.ready();
  await subject.coordinator.press();
  await subject.coordinator.press();
  const oldId = subject.coordinator.currentOperationId!;
  await subject.coordinator.cancel();
  await subject.coordinator.press();
  await subject.coordinator.press();
  const currentId = subject.coordinator.currentOperationId!;
  await subject.coordinator.progress("fallback", oldId);
  await subject.coordinator.result("old", oldId);
  assert.deepEqual(pasted, []);
  await subject.coordinator.result("new", currentId);
  assert.deepEqual(pasted, ["new"]);
});

test("dictation broadcasts the explicit Gemini retry-consent stage", async () => {
  const subject = harness();
  await subject.coordinator.ready();
  await subject.coordinator.press();
  await subject.coordinator.press();
  const operationId = subject.coordinator.currentOperationId!;
  await subject.coordinator.progress("fallback-consent", operationId);
  const last = subject.events[subject.events.length - 1];
  assert.equal(last?.state, "fallback-consent");
  assert.equal(last?.operationId, operationId);
});

test("desktop release during cold startup is latched before recorder readiness", async () => {
  const shown = deferred<boolean>();
  let release!: () => void;
  const subject = harness({
    isHoldToTalk: () => true,
    showPill: () => shown.promise,
    startReleaseWatch: (up) => {
      release = up;
      return () => {};
    },
  });
  const pressed = subject.coordinator.press();
  await new Promise((resolve) => setImmediate(resolve));
  release();
  shown.resolve(true);
  await pressed;
  await subject.coordinator.ready();
  assert.equal(subject.coordinator.currentStage, "transcribing");
  subject.coordinator.dispose();
});
test("desktop release from a prior operation cannot stop a new recording", async () => {
  const releases: Array<() => void> = [];
  const subject = harness({
    isHoldToTalk: () => true,
    startReleaseWatch: (up) => {
      releases.push(up);
      return () => {};
    },
  });
  await subject.coordinator.ready();
  await subject.coordinator.press();
  await subject.coordinator.cancel();
  await subject.coordinator.press();
  releases[0]();
  await subject.coordinator.ready();
  assert.equal(subject.coordinator.currentStage, "recording");
  subject.coordinator.dispose();
});
test("desktop session failure during startup stops at first recorder readiness", async () => {
  let fail!: () => void;
  const subject = harness({
    isHoldToTalk: () => true,
    startReleaseWatch: (_up, failed) => {
      fail = failed;
      return () => {};
    },
  });
  await subject.coordinator.press();
  fail();
  await subject.coordinator.ready();
  assert.equal(subject.coordinator.currentStage, "transcribing");
  subject.coordinator.dispose();
});

function hybridHarness(overrides: Partial<DictationCoordinatorDeps> = {}) {
  let clock = 10_000;
  let grace: (() => void) | undefined;
  const watches: Array<{ onRelease: () => void; stopped: boolean }> = [];
  const subject = harness({
    now: () => clock,
    getActivationMode: () => "hybrid",
    getHoldKeyCode: () => 2,
    startHoldWatch: (_keyCode, onRelease) => {
      const watch = { onRelease, stopped: false };
      watches.push(watch);
      return () => {
        watch.stopped = true;
      };
    },
    setTimer: (callback, delayMs) => {
      if (delayMs === HOLD_RELEASE_GRACE_MS) grace = callback;
      return dormantTimer();
    },
    ...overrides,
  });
  return {
    ...subject,
    advance: (ms: number) => {
      clock += ms;
    },
    watches,
    fireGrace: async () => {
      assert.ok(grace, "release grace was scheduled");
      grace();
      await new Promise((resolve) => setImmediate(resolve));
      await new Promise((resolve) => setImmediate(resolve));
    },
  };
}

test("hybrid tap latches recording on until the next press", async () => {
  const subject = hybridHarness();
  await subject.coordinator.ready();
  await subject.coordinator.press();
  assert.equal(subject.watches.length, 1, "hybrid watches the key from the first press");
  subject.advance(HYBRID_TAP_THRESHOLD_MS - 50);
  await subject.coordinator.release();
  assert.equal(subject.coordinator.currentStage, "recording", "a tap does not stop capture");
  assert.equal(subject.watches[0]?.stopped, true);
  subject.advance(4_000);
  await subject.coordinator.press();
  assert.equal(subject.coordinator.currentStage, "transcribing");
  assert.deepEqual(
    subject.events.map((event) => event.state),
    ["recording", "stopping"],
  );
});

test("hybrid hold behaves as push-to-talk and ignores repeats while held", async () => {
  const subject = hybridHarness();
  await subject.coordinator.ready();
  await subject.coordinator.press();
  subject.advance(100);
  await subject.coordinator.press();
  assert.equal(subject.coordinator.currentStage, "recording", "a repeat while held is ignored");
  subject.advance(HYBRID_TAP_THRESHOLD_MS + 500);
  await subject.coordinator.release();
  await subject.fireGrace();
  assert.equal(subject.coordinator.currentStage, "transcribing");
});

test("hybrid measures the tap from key-down even when the pill starts slowly", async () => {
  const shown = deferred<boolean>();
  const subject = hybridHarness({ showPill: () => shown.promise });
  const pressed = subject.coordinator.press();
  await new Promise((resolve) => setImmediate(resolve));
  subject.advance(120);
  subject.watches[0]?.onRelease();
  subject.advance(900);
  shown.resolve(true);
  await pressed;
  await subject.coordinator.ready();
  assert.equal(subject.coordinator.currentStage, "recording", "the quick tap latched on");
  await subject.coordinator.press();
  assert.equal(subject.coordinator.currentStage, "transcribing");
});

test("hybrid long hold released during cold startup stops at recorder readiness", async () => {
  const shown = deferred<boolean>();
  const subject = hybridHarness({ showPill: () => shown.promise });
  const pressed = subject.coordinator.press();
  await new Promise((resolve) => setImmediate(resolve));
  subject.advance(HYBRID_TAP_THRESHOLD_MS + 200);
  subject.watches[0]?.onRelease();
  shown.resolve(true);
  await pressed;
  await subject.coordinator.ready();
  assert.equal(subject.coordinator.currentStage, "transcribing");
});

test("hybrid without a key watch degrades to toggle", async () => {
  const subject = hybridHarness({ startHoldWatch: () => null });
  await subject.coordinator.ready();
  await subject.coordinator.press();
  assert.equal(subject.coordinator.currentStage, "recording");
  await subject.coordinator.press();
  assert.equal(subject.coordinator.currentStage, "transcribing");
});

test("toggle mode ignores key-up events entirely", async () => {
  const subject = harness({ getActivationMode: () => "toggle", startHoldWatch: () => () => {} });
  await subject.coordinator.ready();
  await subject.coordinator.press();
  await subject.coordinator.release();
  assert.equal(subject.coordinator.currentStage, "recording");
  assert.equal(subject.coordinator.currentMode, "toggle");
});

test("each recording starts a best-effort model warm-up that cannot block capture", async () => {
  let warmups = 0;
  const logged: string[] = [];
  const subject = harness({
    warmUp: async () => {
      warmups += 1;
      throw new Error("model missing");
    },
    logError: (message) => logged.push(message),
  });
  await subject.coordinator.ready();
  await subject.coordinator.press();
  assert.equal(subject.coordinator.currentStage, "recording");
  await subject.coordinator.press();
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(warmups, 1, "stopping does not warm again");
  assert.equal(logged.length, 1);
});

test("the dictionary corrects the delivered transcript after cleanup", async () => {
  const pasted: string[] = [];
  const subject = harness({
    shouldCleanup: () => true,
    cleanupTranscript: async (text) => `${text}.`,
    applyDictionary: (text) => text.replace(/\baiden\b/giu, "Aiden"),
    paste: async (text) => {
      pasted.push(text);
      return "pasted";
    },
  });
  await subject.coordinator.ready();
  await subject.coordinator.press();
  await subject.coordinator.press();
  await subject.coordinator.result("ask aiden", subject.coordinator.currentOperationId);
  assert.deepEqual(pasted, ["ask Aiden."]);
});

test("a failing dictionary never loses the transcript", async () => {
  const pasted: string[] = [];
  const subject = harness({
    applyDictionary: () => {
      throw new Error("bad rules");
    },
    paste: async (text) => {
      pasted.push(text);
      return "pasted";
    },
  });
  await subject.coordinator.ready();
  await subject.coordinator.press();
  await subject.coordinator.press();
  await subject.coordinator.result("hello there", subject.coordinator.currentOperationId);
  assert.deepEqual(pasted, ["hello there"]);
});

test("hybrid unmappable shortcut latches toggle and ignores release", async () => {
  const subject = hybridHarness({ getHoldKeyCode: () => null });
  await subject.coordinator.ready();
  await subject.coordinator.press();
  assert.equal(subject.coordinator.currentStage, "recording");
  await subject.coordinator.release();
  assert.equal(subject.coordinator.currentStage, "recording");
  assert.ok(subject.events.some((event) => event.message?.toLowerCase().includes("again to stop")));
  await subject.coordinator.press();
  assert.equal(subject.coordinator.currentStage, "transcribing");
});

const SETUP_MESSAGE = "Download a voice model in Settings → Voice & Speech → Voice.";

test("needs-setup never starts recording and shows the setup message", async () => {
  let shows = 0;
  let warmups = 0;
  let setupReady = false;
  const subject = harness({
    showPill: async () => {
      shows += 1;
      return false;
    },
    warmUp: () => {
      warmups += 1;
    },
    resolveVoice: async () => (setupReady ? { ok: true } : { ok: false, message: SETUP_MESSAGE }),
  });
  await subject.coordinator.ready();
  await subject.coordinator.press();
  assert.equal(shows, 1);
  assert.deepEqual(
    subject.events.map((event) => ({ state: event.state, message: event.message })),
    [{ state: "error", message: SETUP_MESSAGE }],
  );
  assert.equal(warmups, 0);
  assert.equal(subject.coordinator.currentStage, "idle");
  assert.equal(subject.coordinator.currentOperationId, null);

  // Once a model is available, the next press records normally.
  setupReady = true;
  await subject.coordinator.press();
  assert.equal(subject.coordinator.currentStage, "recording");
  assert.equal(warmups, 1);
  assert.equal(subject.events[subject.events.length - 1]?.state, "recording");
});

test("a freshly created pill still receives the setup message once it is ready", async () => {
  const subject = harness({
    showPill: async () => true,
    resolveVoice: async () => ({ ok: false, message: SETUP_MESSAGE }),
  });
  await subject.coordinator.press();
  const beforeReady = subject.events.length;
  await subject.coordinator.ready();
  const afterReady = subject.events.slice(beforeReady);
  assert.deepEqual(
    afterReady.map((event) => ({ state: event.state, message: event.message })),
    [{ state: "error", message: SETUP_MESSAGE }],
    "the cold pill missed the first broadcast, so ready() replays it",
  );
  assert.equal(
    subject.events.some((event) => event.state === "recording"),
    false,
  );
  assert.equal(subject.coordinator.currentStage, "idle");
  // The replay happens once.
  const afterReplay = subject.events.length;
  await subject.coordinator.ready();
  assert.equal(subject.events.length, afterReplay);
});

test("a failed provider check is shown as an error and never records", async () => {
  let warmups = 0;
  const subject = harness({
    resolveVoice: async () => {
      throw new Error("keychain unavailable");
    },
    warmUp: () => {
      warmups += 1;
    },
  });
  await subject.coordinator.ready();
  await subject.coordinator.press();
  assert.deepEqual(
    subject.events.map((event) => ({ state: event.state, message: event.message })),
    [{ state: "error", message: VOICE_CHECK_FAILED_MESSAGE }],
  );
  assert.equal(warmups, 0);
  assert.equal(subject.coordinator.currentStage, "idle");
});

test("a hybrid tap during a slow provider check still latches recording on", async () => {
  const resolved = deferred<{ ok: true }>();
  const subject = hybridHarness({ resolveVoice: () => resolved.promise });
  await subject.coordinator.ready();
  const pressed = subject.coordinator.press();
  await new Promise((resolve) => setImmediate(resolve));
  // Key-up 100 ms after key-down, while resolution takes 600 ms.
  subject.advance(100);
  assert.equal(subject.watches.length, 1, "the key is watched before the check finishes");
  subject.watches[0]?.onRelease();
  subject.advance(500);
  resolved.resolve({ ok: true });
  await pressed;
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(subject.coordinator.currentStage, "recording", "the quick tap latched on");
  assert.equal(
    subject.events.some((event) => event.state === "stopping"),
    false,
  );
});

test("a hybrid setup failure stops watching the key", async () => {
  const subject = hybridHarness({
    resolveVoice: async () => ({ ok: false, message: SETUP_MESSAGE }),
  });
  await subject.coordinator.ready();
  await subject.coordinator.press();
  assert.equal(subject.watches[0]?.stopped, true);
  assert.equal(subject.coordinator.currentStage, "idle");
});

test("the watchdog grows with long recordings so it never preempts the worker", async () => {
  const fences: number[] = [];
  const subject = harness({
    setTimer: (_callback, delayMs) => {
      fences.push(delayMs);
      return dormantTimer();
    },
  });
  await subject.coordinator.ready();
  await subject.coordinator.press();
  await subject.coordinator.press();
  assert.equal(fences[fences.length - 1], TRANSCRIPTION_WATCHDOG_MS);
  const operationId = subject.coordinator.currentOperationId!;
  // Ten minutes of audio: the on-device worker may take 20× real time.
  await subject.coordinator.progress("finalizing", operationId, 600);
  const fence = fences[fences.length - 1]!;
  assert.ok(
    fence > 20_000 * 600,
    `fence ${fence} must outlast the worker's 20× real-time deadline`,
  );
  // A three-second clip: the supervised on-device budget (615 s) plus 10 s.
  await subject.coordinator.progress("finalizing", operationId, 3);
  assert.equal(fences[fences.length - 1], 625_000);
});

test("an absurd recording length cannot overflow the watchdog timer", () => {
  const fence = transcriptionWatchdogMs(10_000_000);
  assert.ok(fence <= MAX_TIMER_DELAY_MS, "Node fires a too-large delay immediately");
  assert.ok(fence > TRANSCRIPTION_WATCHDOG_MS);
});

test("the pill is told which provider the press resolved, so it starts without asking again", async () => {
  const voice = {
    kind: "ready",
    provider: "local",
    modelId: "parakeet-v3",
    automatic: true,
  } as const;
  const subject = harness({ resolveVoice: async () => ({ ok: true, voice }) });
  await subject.coordinator.press();
  await subject.coordinator.ready();
  assert.deepEqual(subject.events, [
    { state: "recording", operationId: subject.coordinator.currentOperationId!, voice },
  ]);
});

test("the paste checks start when capture stops, before the transcript arrives", async () => {
  const order: string[] = [];
  const subject = harness({
    prepareDelivery: () => order.push("prepare"),
    paste: async () => {
      order.push("paste");
      return "pasted";
    },
  });
  await subject.coordinator.ready();
  await subject.coordinator.press();
  assert.deepEqual(order, []);
  await subject.coordinator.press();
  assert.deepEqual(order, ["prepare"]);
  await subject.coordinator.result("hello", subject.coordinator.currentOperationId);
  // Delivery refreshes the check too, in case transcription ran long.
  assert.deepEqual(order, ["prepare", "prepare", "paste"]);
});

test("a failing paste check never blocks the stop", async () => {
  const subject = harness({
    prepareDelivery: () => {
      throw new Error("osascript missing");
    },
  });
  await subject.coordinator.ready();
  await subject.coordinator.press();
  await subject.coordinator.press();
  assert.equal(subject.coordinator.currentStage, "transcribing");
  await subject.coordinator.result("hello", subject.coordinator.currentOperationId);
  assert.equal(subject.events[subject.events.length - 1]?.state, "pasted");
});

test("each delivered dictation reports how long every stage took", async () => {
  let clock = 1_000;
  const timings: unknown[] = [];
  const shown = deferred<boolean>();
  const subject = harness({
    now: () => clock,
    showPill: () => shown.promise,
    onTiming: (timing) => timings.push(timing),
    paste: async () => {
      clock += 40;
      return "pasted";
    },
  });
  const press = subject.coordinator.press();
  clock += 120;
  shown.resolve(true);
  await press;
  await subject.coordinator.ready();
  const operationId = subject.coordinator.currentOperationId!;
  clock += 2_000;
  await subject.coordinator.press();
  clock += 300;
  await subject.coordinator.result("hello", operationId);
  assert.deepEqual(timings, [
    {
      operationId,
      startMs: 120,
      speechMs: 2_000,
      transcribeMs: 300,
      deliverMs: 40,
      outcome: "pasted",
    },
  ]);
});

test("a pill loaded ahead of time records on the first press", async () => {
  const loaded = deferred<boolean>();
  const subject = harness({ preparePill: () => loaded.promise, showPill: async () => false });
  const prepare = subject.coordinator.prepare();
  // The new renderer can report ready before its window finishes loading.
  const ready = subject.coordinator.ready();
  const press = subject.coordinator.press();
  loaded.resolve(true);
  await Promise.all([prepare, ready, press]);
  assert.equal(subject.coordinator.currentStage, "recording");
  assert.deepEqual(
    subject.events.map((event) => event.state),
    ["recording"],
  );
});

test("a pill recreated ahead of time must report ready before recording starts", async () => {
  const subject = harness({ preparePill: async () => true, showPill: async () => false });
  await subject.coordinator.ready();
  await subject.coordinator.prepare();
  await subject.coordinator.press();
  assert.equal(subject.coordinator.currentStage, "starting");
  await subject.coordinator.ready();
  assert.equal(subject.coordinator.currentStage, "recording");
});

test("a dictation that reached the text field counts once by its engine, and a discarded one counts nothing", async (t) => {
  const sent = captureAnalyticsEvents(t);
  const dictate = async (text: string) => {
    const voice = {
      kind: "ready",
      provider: "local",
      modelId: "parakeet-v3",
      automatic: true,
    } as const;
    const subject = harness({ resolveVoice: async () => ({ ok: true, voice }) });
    await subject.coordinator.ready();
    await subject.coordinator.press();
    await subject.coordinator.press();
    await subject.coordinator.result(text, subject.coordinator.currentOperationId!);
  };
  await dictate("   ");
  assert.deepEqual(sent, []);
  await dictate("hello");
  assert.deepEqual(sent, [{ event: "voice_used", props: { mode: "dictation", engine: "local" } }]);
});

// ── Dictation History ─────────────────────────────────────────────────

const WAV_BYTES = Uint8Array.from([
  0x52, 0x49, 0x46, 0x46, 0, 0, 0, 0, 0x57, 0x41, 0x56, 0x45, 1, 2,
]);

function last<T>(items: readonly T[]): T | undefined {
  return items[items.length - 1];
}

function historyHarness(
  policy: DictationHistoryPolicy = { retention: "7d", audio: "failed" },
  overrides: Partial<DictationCoordinatorDeps> = {},
) {
  const records: DictationHistoryRecord[] = [];
  const order: string[] = [];
  let ids = 0;
  const subject = harness({
    resolveVoice: async () => ({
      ok: true,
      voice: { kind: "ready", provider: "local", modelId: "parakeet-v3", automatic: true },
    }),
    getHistoryPolicy: () => policy,
    recordHistory: (record) => {
      order.push("record");
      records.push(record);
    },
    createHistoryId: () => `entry-${++ids}`,
    paste: async () => {
      order.push("paste");
      return "pasted";
    },
    ...overrides,
  });
  return { ...subject, records, order };
}

async function startAndStop(subject: ReturnType<typeof harness>): Promise<string> {
  await subject.coordinator.ready();
  await subject.coordinator.press();
  await subject.coordinator.press();
  return subject.coordinator.currentOperationId!;
}

test("History on: the pill is told what to capture, and a failure is saved with its recording and offered for retry", async () => {
  const subject = historyHarness();
  const operationId = await startAndStop(subject);
  assert.equal(subject.events[0]?.historyCapture, "failed");
  await subject.coordinator.error("Network down.", operationId, {
    durationSeconds: 3,
    audio: WAV_BYTES.buffer,
  });
  assert.equal(subject.records.length, 1);
  const [record] = subject.records;
  assert.equal(record!.status, "failed");
  assert.equal(record!.error, "Network down.");
  assert.equal(record!.provider, "local");
  assert.equal(record!.modelId, "parakeet-v3");
  assert.equal(record!.durationSeconds, 3);
  assert.equal(record!.audio?.mimeType, "audio/wav");
  const error = last(subject.events)!;
  assert.equal(error.state, "error");
  assert.equal(error.retryable, true);
  assert.equal(error.savedToHistory, true);
});

test("History on: a success is saved after it is pasted, with the final and raw text and no recording", async () => {
  const subject = historyHarness(undefined, {
    applyDictionary: (text) => text.replace("aiden", "Aiden"),
  });
  const operationId = await startAndStop(subject);
  await subject.coordinator.result("hello aiden", operationId, { durationSeconds: 2 });
  assert.deepEqual(subject.order, ["paste", "record"]);
  assert.equal(subject.records.length, 1);
  const [record] = subject.records;
  assert.equal(record!.status, "completed");
  assert.equal(record!.text, "hello Aiden");
  assert.equal(record!.rawText, "hello aiden");
  assert.equal(record!.outcome, "pasted");
  assert.equal(record!.audio, undefined);
});

test("a History write that never finishes does not hold back the paste or the next press", async () => {
  const subject = historyHarness(undefined, { recordHistory: () => new Promise<void>(() => {}) });
  const operationId = await startAndStop(subject);
  await subject.coordinator.result("hello", operationId, { durationSeconds: 1 });
  assert.equal(last(subject.events)?.state, "pasted");
  await subject.coordinator.press();
  assert.equal(subject.coordinator.currentStage, "recording");
});

test("a failing History write is logged and the dictation still pastes", async () => {
  const logged: string[] = [];
  const subject = historyHarness(undefined, {
    recordHistory: async () => {
      throw new Error("disk full");
    },
    logError: (message) => logged.push(message),
  });
  const operationId = await startAndStop(subject);
  await subject.coordinator.result("hello", operationId, { durationSeconds: 1 });
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(last(subject.events)?.state, "pasted");
  assert.ok(logged.some((message) => /History/u.test(message)));
});

test("cancelled and empty dictations are never saved, and failures before any audio are not retryable", async () => {
  const subject = historyHarness();
  await startAndStop(subject);
  await subject.coordinator.cancel();
  await subject.coordinator.press();
  await subject.coordinator.press();
  await subject.coordinator.result("   ", subject.coordinator.currentOperationId, {
    durationSeconds: 1,
  });
  await subject.coordinator.press();
  await subject.coordinator.error(
    "Microphone unavailable.",
    subject.coordinator.currentOperationId,
  );
  assert.deepEqual(subject.records, []);
  const final = last(subject.events)!;
  assert.equal(final.state, "error");
  assert.equal(final.retryable, undefined);
});

test("History off: the pill sends no audio and nothing is saved, but a failure can still be retried from the pill", async () => {
  const subject = historyHarness({ retention: "off", audio: "all" });
  const operationId = await startAndStop(subject);
  assert.equal(subject.events[0]?.historyCapture, undefined);
  await subject.coordinator.error("Timed out.", operationId, { durationSeconds: 2 });
  assert.deepEqual(subject.records, []);
  const error = last(subject.events)!;
  assert.equal(error.retryable, true);
  assert.equal(error.savedToHistory, undefined);
});

test("the pill's Retry starts a new operation that pastes and updates the same History entry", async () => {
  const subject = historyHarness();
  const failed = await startAndStop(subject);
  await subject.coordinator.error("Network down.", failed, {
    durationSeconds: 2,
    audio: WAV_BYTES,
  });
  assert.equal(await subject.coordinator.retry("someone-else"), null);
  const retried = await subject.coordinator.retry(failed);
  assert.ok(retried && retried !== failed);
  assert.equal(subject.coordinator.currentStage, "transcribing");
  assert.deepEqual(last(subject.events), { state: "finalizing", operationId: retried });
  // Only one retry per failure.
  assert.equal(await subject.coordinator.retry(failed), null);
  await subject.coordinator.result("second time lucky", retried, { durationSeconds: 2 });
  assert.equal(last(subject.events)?.state, "pasted");
  assert.deepEqual(
    subject.records.map((record) => [record.id, record.status]),
    [
      ["entry-1", "failed"],
      ["entry-1", "completed"],
    ],
  );
});

test("a failure says Saved to History only when the write lands, and stays retryable either way", async () => {
  for (const recordHistory of [
    () => false,
    async () => {
      throw new Error("disk full");
    },
  ]) {
    const subject = historyHarness(undefined, { recordHistory, logError: () => {} });
    const operationId = await startAndStop(subject);
    await subject.coordinator.error("Network down.", operationId, {
      durationSeconds: 3,
      audio: WAV_BYTES,
    });
    const error = last(subject.events)!;
    assert.equal(error.state, "error");
    assert.equal(error.retryable, true);
    assert.equal(error.savedToHistory, undefined);
  }
});

test("a failure whose History write hangs gives up waiting and says nothing was saved", async () => {
  let giveUp: (() => void) | undefined;
  const subject = historyHarness(undefined, {
    recordHistory: () => new Promise<void>(() => {}),
    setTimer: (callback, delayMs) => {
      if (delayMs === HISTORY_ACK_TIMEOUT_MS) giveUp = callback;
      return dormantTimer();
    },
  });
  const operationId = await startAndStop(subject);
  const reported = subject.coordinator.error("Network down.", operationId, {
    durationSeconds: 3,
    audio: WAV_BYTES,
  });
  await new Promise((resolve) => setImmediate(resolve));
  assert.notEqual(last(subject.events)?.state, "error", "the failure waits briefly for its write");
  giveUp!();
  await reported;
  assert.equal(last(subject.events)?.state, "error");
  assert.equal(last(subject.events)?.savedToHistory, undefined);
});

test("the watchdog outlasts a long cloud transcription, on first try and on Retry", async () => {
  // Thirty minutes of cloud audio is allowed its scaled budget (well past the 135 s default).
  const thirtyMinutes = 30 * 60;
  assert.ok(
    transcriptionWatchdogMs(thirtyMinutes) > transcriptionBudgetMs("openai", thirtyMinutes),
  );
  assert.ok(transcriptionBudgetMs("openai", thirtyMinutes) > TRANSCRIPTION_WATCHDOG_MS);

  const fences: number[] = [];
  const subject = historyHarness(undefined, {
    resolveVoice: async () => ({
      ok: true,
      voice: { kind: "ready", provider: "openai", automatic: true },
    }),
    setTimer: (_callback, delayMs) => {
      fences.push(delayMs);
      return dormantTimer();
    },
  });
  const failed = await startAndStop(subject);
  await subject.coordinator.progress("finalizing", failed, thirtyMinutes);
  assert.ok(last(fences)! > transcriptionBudgetMs("openai", thirtyMinutes));
  await subject.coordinator.error("Server error.", failed, {
    durationSeconds: thirtyMinutes,
    audio: WAV_BYTES,
  });
  const before = fences.length;
  assert.ok(await subject.coordinator.retry(failed));
  // Retry arms the fence for the recording's length, not the 135 s default.
  assert.ok(fences.slice(before).includes(transcriptionWatchdogMs(thirtyMinutes)));
  assert.ok(!fences.slice(before).includes(TRANSCRIPTION_WATCHDOG_MS));
});

test("dismissing a retryable failure hides the pill and forgets it", async () => {
  const subject = historyHarness();
  const failed = await startAndStop(subject);
  await subject.coordinator.error("Network down.", failed, { durationSeconds: 2 });
  const hiddenBefore = subject.hidden();
  await subject.coordinator.cancel();
  assert.equal(subject.hidden(), hiddenBefore + 1);
  assert.equal(await subject.coordinator.retry(failed), null);
});

test("disposing during an in-flight voice check stops watching and never shows the pill", async () => {
  const resolved = deferred<{ ok: true }>();
  let pillShown = 0;
  const subject = hybridHarness({
    resolveVoice: () => resolved.promise,
    showPill: async () => {
      pillShown += 1;
      return true;
    },
  });
  await subject.coordinator.ready();
  const pressed = subject.coordinator.press();
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(subject.watches.length, 1);
  subject.coordinator.dispose();
  resolved.resolve({ ok: true });
  await pressed;
  assert.equal(pillShown, 0);
  assert.equal(subject.watches[0]?.stopped, true);
  assert.equal(subject.coordinator.currentStage, "idle");
});
