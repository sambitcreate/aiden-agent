import assert from "node:assert/strict";
import test from "node:test";
import { LiveAudioDeviceError } from "../../lib/live-audio-devices.js";
import type { DisplayMediaStream } from "../../lib/gemini-live-media-core.js";

test("Live device preparation failure prevents provider start and surfaces recovery", async () => {
  const fixture = await mountHook({ prepareAudioSession: async () => { throw new LiveAudioDeviceError("Choose another output in Aiden Live settings."); } });
  try {
    await fixture.controller().start();
    await settle();
    assert.equal(fixture.startCalls(), 0);
    assert.match(fixture.controller().error ?? "", /Choose another output/);
  } finally { await fixture.unmount(); }
});

test("cancelling device preparation fences provider start", async () => {
  const pending = deferred<void>();
  const fixture = await mountHook({ prepareAudioSession: () => pending.promise });
  try {
    const starting = fixture.controller().start();
    await settle();
    await fixture.controller().cancelSetup();
    pending.resolve();
    await starting;
    assert.equal(fixture.startCalls(), 0);
  } finally { await fixture.unmount(); }
});

test("output preparation closes its context when cancelled during sink selection", async () => {
  const pending = deferred<void>();
  let closed = false;
  const context = { setSinkId: () => pending.promise, close: async () => { closed = true; } } as unknown as AudioContext;
  const player = new PcmPlayer(() => context);
  const abort = new AbortController();
  const preparing = player.prepareOutput("speaker", abort.signal);
  await settle();
  abort.abort();
  pending.resolve();
  await preparing;
  assert.equal(closed, true);
});
import { DOMImplementation } from "@xmldom/xmldom";
import type {
  AssistantLiveRendererEvent,
  AssistantLiveSnapshot,
} from "../../shared/assistant-live.js";
import type { ComputerUseStatus } from "../../lib/types.js";
import { liveSessionBus, type LiveVoiceInput } from "../../lib/live-session-bus.js";
import { matchLiveVoicePhrase } from "../../shared/live-voice-phrases.js";
import {
  assistantLiveRuntimeErrorDetail,
  assistantLiveStartErrorDetail,
  PcmPlayer,
  reconcileAssistantLiveCaption,
  sealAssistantLiveCaption,
  type AssistantLiveController,
  type AssistantLiveDependencies,
  useAssistantLiveWithDependencies,
} from "./use-assistant-live.js";

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: unknown) => void;
  const promise = new Promise<T>((accept, decline) => {
    resolve = accept;
    reject = decline;
  });
  return { promise, resolve, reject };
}

async function settle(): Promise<void> {
  await new Promise<void>((resolve) => setImmediate(resolve));
}

/**
 * Settles one macrotask at a time until `condition` holds. Updates made outside
 * `flushSync` render on React's scheduler, which yields after about 5 ms, so on
 * a busy runner the render and its effects can take more ticks than a fixed
 * number of `settle()` calls allows.
 */
async function settleUntil(condition: () => boolean, waitingFor: string, timeoutMs = 2_000): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  while (!condition()) {
    if (Date.now() > deadline) throw new Error(`Timed out waiting for ${waitingFor}.`);
    await settle();
  }
}

/** start() does nothing until the mount-time Live status and microphone checks land. */
async function settleUntilReadyToStart(fixture: { controller: () => AssistantLiveController }): Promise<void> {
  await settleUntil(
    () => fixture.controller().available && fixture.controller().microphonePermission === "granted",
    "Live to be ready to start",
  );
}

class FakeAudioNode {
  disconnected = false;
  connect<T>(destination: T): T {
    return destination;
  }
  disconnect(): void {
    this.disconnected = true;
  }
}

class FakeTrack {
  stopped = false;
  /** Input latency the browser reports for this microphone, if any. */
  latency: number | undefined;
  stop(): void {
    this.stopped = true;
  }
  getSettings(): { latency?: number } {
    return this.latency === undefined ? {} : { latency: this.latency };
  }
}

class FakeWorklet extends FakeAudioNode {
  readonly port = {
    onmessage: null as ((event: MessageEvent<unknown>) => void) | null,
  };
  emit(data: unknown): void {
    this.port.onmessage?.({ data } as MessageEvent<unknown>);
  }
}

class FakeCaptureContext {
  readonly destination = new FakeAudioNode();
  readonly source = new FakeAudioNode();
  readonly gain = Object.assign(new FakeAudioNode(), { gain: { value: 1 } });
  closed = false;
  resumed = false;
  /** The capture clock, in seconds; tests move it by hand. */
  currentTime = 0;
  createMediaStreamSource(): MediaStreamAudioSourceNode {
    return this.source as unknown as MediaStreamAudioSourceNode;
  }
  createGain(): GainNode {
    return this.gain as unknown as GainNode;
  }
  async close(): Promise<void> {
    this.closed = true;
  }
  async resume(): Promise<void> {
    this.resumed = true;
  }
}

class RecordingPlayer extends PcmPlayer {
  pauses = 0;
  resumes = 0;
  closes = 0;
  enqueues = 0;
  override enqueue(_pcm: Uint8Array): void {
    this.enqueues += 1;
  }
  override pauseAndFlush(): void {
    this.pauses += 1;
  }
  override resume(): void {
    this.resumes += 1;
  }
  override async close(): Promise<void> {
    this.closes += 1;
  }
}

interface HookFixture {
  controller(): AssistantLiveController;
  emit(event: AssistantLiveRendererEvent): void;
  emitBatch(events: readonly AssistantLiveRendererEvent[]): void;
  startCalls(): number;
  stopCalls(): number;
  worklets: FakeWorklet[];
  contexts: FakeCaptureContext[];
  tracks: FakeTrack[];
  player: RecordingPlayer;
  startIntents(): Array<{ microphone: boolean; screen?: boolean; computerUseAuthorization: string | null }>;
  refreshAvailability(): Promise<void>;
  refreshApi(): Promise<void>;
  unmount(): Promise<void>;
}

async function mountHook(overrides: Partial<AssistantLiveDependencies> = {}): Promise<HookFixture> {
  const document = new DOMImplementation().createDocument(
    null,
    "html",
    null,
  ) as unknown as Document;
  const body = document.createElement("body");
  const container = document.createElement("div");
  body.appendChild(container);
  document.documentElement.appendChild(body);
  const elementPrototype = Object.getPrototypeOf(container) as HTMLElement &
    Record<string, unknown>;
  elementPrototype.addEventListener = () => undefined;
  elementPrototype.removeEventListener = () => undefined;
  Object.defineProperty(elementPrototype, "style", {
    configurable: true,
    get: () => ({}),
  });
  const documentPrototype = Object.getPrototypeOf(document) as Document;
  documentPrototype.addEventListener = () => undefined;
  documentPrototype.removeEventListener = () => undefined;
  Object.defineProperty(document, "body", { configurable: true, value: body });
  const windowValue = {
    document,
    event: undefined,
    HTMLIFrameElement: class HTMLIFrameElement {},
    addEventListener: () => undefined,
    removeEventListener: () => undefined,
  };
  Object.defineProperty(document, "defaultView", {
    configurable: true,
    value: windowValue,
  });
  const keys = ["window", "document", "navigator", "Node", "Element", "HTMLElement"] as const;
  const previous = new Map(
    keys.map((key) => [key, Object.getOwnPropertyDescriptor(globalThis, key)]),
  );
  const ElementConstructor = Object.getPrototypeOf(document.documentElement).constructor;
  Object.defineProperties(globalThis, {
    window: { configurable: true, value: windowValue },
    document: { configurable: true, value: document },
    navigator: {
      configurable: true,
      value: { userAgent: "assistant-live-test" },
    },
    Node: { configurable: true, value: ElementConstructor },
    Element: { configurable: true, value: ElementConstructor },
    HTMLElement: { configurable: true, value: ElementConstructor },
  });

  let handler: (event: AssistantLiveRendererEvent) => void = () => undefined;
  let snapshot: AssistantLiveSnapshot = {
    available: true,
    reason: "available",
    model: "gemini-live-test",
    state: "idle",
  };
  let starts = 0;
  let stops = 0;
  const startIntents: Array<{
    microphone: boolean;
    computerUseAuthorization: string | null;
  }> = [];
  const tracks: FakeTrack[] = [];
  const worklets: FakeWorklet[] = [];
  const contexts: FakeCaptureContext[] = [];
  const player = new RecordingPlayer();
  const readyComputerUseStatus: ComputerUseStatus = {
    enabled: true,
    beta: true,
    state: "ready",
    detail: "Accessibility and Screen Recording are available to Aiden Computer Use.",
    ready: true,
    available: true,
    retryable: false,
    canRequestPermissions: false,
    permissions: { accessibility: true, screenRecording: true },
  };
  const api = {
    status: async () => snapshot,
    authorizeComputerUse: async () => "test-authorization",
    start: async (intent: { microphone: boolean; computerUseAuthorization: string | null }) => {
      startIntents.push(intent);
      starts += 1;
      snapshot = { ...snapshot, sessionId: `session-${starts}`, state: "open" };
      return snapshot;
    },
    stop: async () => {
      stops += 1;
      snapshot = { ...snapshot, sessionId: undefined, state: "idle" };
      return snapshot;
    },
    sendAudio: async () => true,
    onEvent: (next: (event: AssistantLiveRendererEvent) => void) => {
      handler = next;
      return () => {
        handler = () => undefined;
      };
    },
  };
  let dependencies: AssistantLiveDependencies = {
    geminiLive: true,
    api,
    askForMicrophone: async () => true,
    getMicrophoneStatus: async () => "granted",
    getUserMedia: async () => {
      const track = new FakeTrack();
      tracks.push(track);
      return { getTracks: () => [track] } as unknown as MediaStream;
    },
    createCaptureContext: () => {
      const context = new FakeCaptureContext();
      contexts.push(context);
      return context as unknown as AudioContext;
    },
    createWorklet: () => {
      const worklet = new FakeWorklet();
      worklets.push(worklet);
      return worklet as unknown as AudioWorkletNode;
    },
    loadWorklet: async () => undefined,
    createPlayer: () => player,
    computerUse: { status: async () => readyComputerUseStatus },
    ...overrides,
  };
  let latest!: AssistantLiveController;
  function Harness() {
    latest = useAssistantLiveWithDependencies(dependencies);
    return <div />;
  }
  const { createRoot } = await import("react-dom/client");
  const { flushSync } = await import("react-dom");
  const root = createRoot(container);
  flushSync(() => root.render(<Harness />));
  await settle();
  flushSync(() => undefined);

  return {
    controller: () => latest,
    emit: (event) => flushSync(() => handler(event)),
    emitBatch: (events) => flushSync(() => events.forEach((event) => handler(event))),
    startCalls: () => starts,
    stopCalls: () => stops,
    worklets,
    contexts,
    tracks,
    player,
    startIntents: () => [...startIntents],
    refreshAvailability: async () => {
      dependencies = {
        ...dependencies,
        availabilityRefreshReady: false,
      };
      flushSync(() => root.render(<Harness />));
      await settle();
      dependencies = {
        ...dependencies,
        availabilityRefreshReady: true,
        availabilityRefreshToken: (dependencies.availabilityRefreshToken ?? 0) + 1,
      };
      flushSync(() => root.render(<Harness />));
      await settle();
      flushSync(() => undefined);
    },
    refreshApi: async () => {
      dependencies = {
        ...dependencies,
        api: { ...dependencies.api },
      };
      flushSync(() => root.render(<Harness />));
      await settle();
      flushSync(() => undefined);
    },
    unmount: async () => {
      flushSync(() => root.unmount());
      await settle();
      for (const key of keys) {
        const descriptor = previous.get(key);
        if (descriptor) Object.defineProperty(globalThis, key, descriptor);
        else Reflect.deleteProperty(globalThis, key);
      }
    },
  };
}

test("connection cues wait for microphone readiness, deduplicate resume, and sound on stop", async () => {
  const cues: string[] = [];
  const media = deferred<MediaStream>();
  const fixture = await mountHook({
    getUserMedia: () => media.promise,
    playConnectionCue: async (cue) => { cues.push(cue); },
  });
  try {
    await settleUntilReadyToStart(fixture);
    const starting = fixture.controller().start();
    await settle();
    assert.deepEqual(cues, []);
    media.resolve({ getTracks: () => [new FakeTrack()] } as unknown as MediaStream);
    await starting;
    assert.equal(fixture.startCalls(), 1);
    await settleUntil(() => cues.length > 0, "the connected cue");
    assert.deepEqual(cues, ["connected"]);
    for (const state of ["resuming", "open", "open"] as const) {
      fixture.emit({ type: "snapshot", snapshot: { available: true, reason: "available", sessionId: "session-1", state } });
      await settle();
    }
    assert.deepEqual(cues, ["connected"]);
    await fixture.controller().stop();
    await settleUntil(() => cues.length > 1, "the disconnected cue");
    assert.deepEqual(cues, ["connected", "disconnected"]);
  } finally { await fixture.unmount(); }
});

test("unexpected disconnect sounds once even if cue playback fails", async () => {
  const cues: string[] = [];
  const fixture = await mountHook({ playConnectionCue: async (cue) => {
    cues.push(cue);
    throw new Error("audio unavailable");
  } });
  try {
    await settleUntilReadyToStart(fixture);
    await fixture.controller().start();
    await settleUntil(() => cues.length > 0, "the connected cue");
    fixture.emit({ type: "snapshot", snapshot: { available: true, reason: "available", sessionId: "session-1", state: "disconnected" } });
    await settle();
    fixture.emit({ type: "snapshot", snapshot: { available: true, reason: "available", state: "disconnected" } });
    await settle();
    assert.deepEqual(cues, ["connected", "disconnected"]);
    assert.equal(fixture.controller().microphoneActive, false);
  } finally { await fixture.unmount(); }
});

test("provider refresh rechecks Live availability without remounting or reconnecting", async () => {
  let hasGoogleCredential = false;
  let statusCalls = 0;
  let starts = 0;
  const status = async (): Promise<AssistantLiveSnapshot> => {
    statusCalls += 1;
    return hasGoogleCredential
      ? {
          available: true,
          reason: "available",
          model: "gemini-live-test",
          state: "idle",
        }
      : {
          available: false,
          reason: "missing_google_credential",
          state: "idle",
        };
  };
  const fixture = await mountHook({
    availabilityRefreshToken: 1,
    api: {
      status,
      start: async () => {
        starts += 1;
        return {
          available: true,
          reason: "available",
          model: "gemini-live-test",
          sessionId: "unexpected-session",
          state: "open",
        };
      },
      stop: status,
      sendAudio: async () => true,
      onEvent: () => () => undefined,
    },
  });
  assert.equal(fixture.controller().available, false);
  assert.match(fixture.controller().availabilityDetail, /Connect Google with an API key/u);

  hasGoogleCredential = true;
  await fixture.refreshAvailability();

  assert.equal(statusCalls, 2);
  assert.equal(fixture.controller().available, true);
  assert.match(fixture.controller().availabilityDetail, /Approved model: gemini-live-test/u);
  assert.equal(starts, 0, "a credential refresh must never start Live");
  assert.equal(fixture.controller().active, false);
  await fixture.unmount();
});

test("fixed provider-start diagnostics remain actionable without exposing raw detail", () => {
  const message =
    "Error invoking remote method: Google Live quota is unavailable for this API key or project. Check its usage tier and billing.";
  assert.equal(assistantLiveStartErrorDetail(new Error(message)), message);
  const networkMessage =
    "Error invoking remote method: Aiden could not establish a connection to Google Live. Check your network, VPN, or firewall and try again.";
  assert.equal(assistantLiveStartErrorDetail(new Error(networkMessage)), networkMessage);
  assert.equal(
    assistantLiveStartErrorDetail(new Error("wss://private.example?key=SECRET provider internals")),
    "Live could not start. Nothing is capturing; try again when you’re ready.",
  );
});

test("runtime diagnostics preserve fixed actionable categories without raw detail", () => {
  assert.match(assistantLiveRuntimeErrorDetail("idle_timeout"), /stopped responding/iu);
  assert.match(assistantLiveRuntimeErrorDetail("malformed_server_event"), /unsupported event/iu);
  assert.equal(
    assistantLiveRuntimeErrorDetail("private-provider-secret"),
    "The Live session encountered a provider error.",
  );
});

test("an availability refresh begun during start cannot overwrite the opened session", async () => {
  const staleStatus = deferred<AssistantLiveSnapshot>();
  const opening = deferred<AssistantLiveSnapshot>();
  let statusCalls = 0;
  let current: AssistantLiveSnapshot = {
    available: true,
    reason: "available",
    model: "gemini-live-test",
    state: "idle",
  };
  const api: AssistantLiveDependencies["api"] = {
    status: async () => {
      statusCalls += 1;
      return statusCalls === 1 ? current : staleStatus.promise;
    },
    start: async () => {
      current = await opening.promise;
      return current;
    },
    stop: async () => {
      current = { ...current, sessionId: undefined, state: "idle" };
      return current;
    },
    sendAudio: async () => true,
    onEvent: () => () => undefined,
  };
  const fixture = await mountHook({ api });
  const starting = fixture.controller().start();
  await settle();
  await fixture.refreshAvailability();
  assert.equal(statusCalls, 2);

  opening.resolve({ ...current, sessionId: "fresh-session", state: "open" });
  await starting;
  await settle();
  assert.equal(fixture.controller().active, true);
  staleStatus.resolve({ ...current, sessionId: undefined, state: "idle" });
  await settle();
  assert.equal(
    fixture.controller().active,
    true,
    "the stale idle status must not hide Stop while main remains live",
  );
  await fixture.controller().stop();
  await fixture.unmount();
});

test("an availability refresh begun during stop cannot restore a stale open session", async () => {
  const staleOpenStatus = deferred<AssistantLiveSnapshot>();
  const stoppingMain = deferred<void>();
  let statusCalls = 0;
  let current: AssistantLiveSnapshot = {
    available: true,
    reason: "available",
    model: "gemini-live-test",
    state: "idle",
  };
  const api: AssistantLiveDependencies["api"] = {
    status: async () => {
      statusCalls += 1;
      return statusCalls === 2 ? staleOpenStatus.promise : current;
    },
    start: async () => {
      current = { ...current, sessionId: "closing-session", state: "open" };
      return current;
    },
    stop: async () => {
      await stoppingMain.promise;
      current = { ...current, sessionId: undefined, state: "idle" };
      return current;
    },
    sendAudio: async () => true,
    onEvent: () => () => undefined,
  };
  const fixture = await mountHook({ api });
  await fixture.controller().start();
  await settle();
  assert.equal(fixture.controller().active, true);

  const stopping = fixture.controller().stop();
  await settle();
  await fixture.refreshAvailability();
  assert.equal(statusCalls, 2);
  stoppingMain.resolve();
  await stopping;
  await settle();
  assert.equal(fixture.controller().active, false);

  staleOpenStatus.resolve({
    ...current,
    sessionId: "closing-session",
    state: "open",
  });
  await settle();
  assert.equal(
    fixture.controller().active,
    false,
    "a stale open status must not restore Live after Stop is confirmed",
  );
  await fixture.unmount();
});

test("Computer Use restores the one-time setup opt in after readiness is revalidated", async () => {
  const fixture = await mountHook();
  assert.equal(fixture.controller().computerUseEnabled, true);
  assert.equal(fixture.controller().computerUseReady, true);
  assert.match(fixture.controller().computerUseDetail, /Accessibility and Screen Recording/u);
  await fixture.controller().start();
  assert.deepEqual(fixture.startIntents(), [
    { microphone: true, computerUseAuthorization: "test-authorization", screen: false },
  ]);
  await fixture.controller().stop();
  await fixture.controller().setComputerUse(false);
  await settle();
  assert.equal(fixture.controller().computerUseEnabled, false);
  await fixture.unmount();
});

test("cancelling while Computer Use authorization is pending never starts Live", async () => {
  const authorization = deferred<string | null>();
  let starts = 0;
  let snapshot: AssistantLiveSnapshot = {
    available: true,
    reason: "available",
    model: "gemini-live-test",
    state: "idle",
  };
  const fixture = await mountHook({
    api: {
      status: async () => snapshot,
      authorizeComputerUse: () => authorization.promise,
      start: async () => {
        starts += 1;
        snapshot = { ...snapshot, sessionId: "must-not-start", state: "open" };
        return snapshot;
      },
      stop: async () => {
        snapshot = { ...snapshot, sessionId: undefined, state: "idle" };
        return snapshot;
      },
      sendAudio: async () => true,
      onEvent: () => () => undefined,
    },
  });

  const starting = fixture.controller().start();
  await settle();
  assert.equal(fixture.controller().busy, true);
  const cancelling = fixture.controller().cancelSetup();
  authorization.resolve("late-authorization");
  await Promise.all([starting, cancelling]);

  assert.equal(starts, 0, "cancelled authorization must be fenced before provider start");
  assert.equal(fixture.controller().active, false);
  await fixture.unmount();
});

test("Computer Use cannot be enabled when the global helper is unavailable", async () => {
  const unavailable: ComputerUseStatus = {
    enabled: false,
    beta: true,
    state: "disabled",
    detail: "Turn on the Computer Use beta to make it available in individual chats.",
    ready: false,
    available: false,
    retryable: false,
    canRequestPermissions: false,
    permissions: { accessibility: null, screenRecording: null },
  };
  const fixture = await mountHook({
    computerUse: { status: async () => unavailable },
  });
  assert.equal(fixture.controller().computerUseReady, false);
  assert.match(fixture.controller().computerUseDetail, /Turn on the Computer Use beta/u);
  await fixture.controller().setComputerUse(true);
  assert.equal(fixture.controller().computerUseEnabled, false);
  await fixture.unmount();
});

test("Linux Live is ready with a Google key alone and starts voice-only", async () => {
  // Linux has no system microphone permission (main reports "unknown") and no
  // Computer Use; neither may keep Live from starting there.
  const unsupported: ComputerUseStatus = {
    enabled: false,
    beta: true,
    state: "unsupported",
    detail: "Computer Use is not included on this platform.",
    ready: false,
    available: false,
    retryable: false,
    canRequestPermissions: false,
    permissions: { accessibility: null, screenRecording: null },
  };
  const fixture = await mountHook({
    platform: "linux",
    getMicrophoneStatus: async () => "unknown",
    computerUse: { status: async () => unsupported },
  });
  try {
    const live = fixture.controller();
    assert.equal(live.microphonePermission, "granted");
    assert.match(live.microphonePermissionDetail, /Linux doesn’t ask apps for microphone permission/u);
    assert.equal(live.computerUseOffered, false);
    assert.equal(live.setupComplete, true);
    assert.equal(live.startBlockedReason, null);
    await live.start();
    await settle();
    assert.deepEqual(fixture.startIntents(), [
      { microphone: true, computerUseAuthorization: null, screen: false },
    ]);
    assert.equal(fixture.controller().microphoneActive, true);
  } finally {
    await fixture.unmount();
  }
});

test("an unreadable microphone status still blocks Live on a Mac", async () => {
  const fixture = await mountHook({ platform: "darwin", getMicrophoneStatus: async () => "unknown" });
  try {
    assert.equal(fixture.controller().microphonePermission, "unavailable");
    assert.equal(fixture.controller().setupComplete, false);
    await fixture.controller().start();
    assert.equal(fixture.startCalls(), 0);
  } finally {
    await fixture.unmount();
  }
});

test("a Mac without Computer Use set up can still start Live without screen actions", async () => {
  const notReady: ComputerUseStatus = {
    enabled: false,
    beta: true,
    state: "disabled",
    detail: "Turn on the Computer Use beta to make it available in individual chats.",
    ready: false,
    available: false,
    retryable: false,
    canRequestPermissions: false,
    permissions: { accessibility: null, screenRecording: null },
  };
  const fixture = await mountHook({ platform: "darwin", computerUse: { status: async () => notReady } });
  try {
    assert.equal(fixture.controller().computerUseOffered, true);
    assert.equal(fixture.controller().computerUseEnabled, false);
    assert.equal(fixture.controller().setupComplete, true);
    await fixture.controller().start();
    assert.deepEqual(fixture.startIntents(), [
      { microphone: true, computerUseAuthorization: null, screen: false },
    ]);
  } finally {
    await fixture.unmount();
  }
});

test("mounted Live hook allows readiness review but blocks start during an ordinary collision", async () => {
  for (const reason of [
    "Finish or stop the current Aiden response before starting Live.",
    "Decide the pending automation approval before starting Live.",
  ]) {
    const fixture = await mountHook({ ordinaryBusyReason: reason });
    fixture.controller().setSetupOpen(true);
    await fixture.controller().start();
    await settle();
    assert.equal(fixture.controller().setupOpen, true);
    assert.equal(fixture.startCalls(), 0);
    assert.equal(fixture.controller().startBlockedReason, reason);
    await fixture.unmount();
  }
});

test("a gate-revocation terminal snapshot stops local media and leaves manual restart", async () => {
  const fixture = await mountHook();
  await fixture.controller().start();
  await settle();
  assert.equal(fixture.contexts[0]?.resumed, true);
  assert.equal(fixture.controller().microphoneActive, true);
  fixture.emit({
    type: "caption",
    sessionId: "session-1",
    direction: "output",
    text: "Session-only caption",
    final: true,
  });
  assert.equal(fixture.controller().captions.length, 1);
  fixture.emit({
    type: "snapshot",
    snapshot: {
      available: true,
      reason: "available",
      model: "gemini-live-test",
      sessionId: "session-1",
      state: "closed",
    },
  });
  await settle();
  assert.equal(fixture.controller().active, false);
  assert.equal(fixture.controller().visible, true);
  assert.equal(fixture.controller().reconnectRequired, false);
  assert.equal(fixture.controller().microphoneActive, false);
  assert.deepEqual(fixture.controller().captions, []);
  assert.equal(fixture.tracks[0]?.stopped, true);
  assert.equal(fixture.startCalls(), 1, "a terminal event must never auto-restart Live");
  await fixture.unmount();
});

test("successful Stop clears session-only captions after main confirms termination", async () => {
  const fixture = await mountHook();
  await fixture.controller().start();
  await settle();
  fixture.emit({
    type: "caption",
    sessionId: "session-1",
    direction: "input",
    text: "Do not retain me",
    final: true,
  });
  assert.equal(fixture.controller().captions.length, 1);
  await fixture.controller().stop();
  await settle();
  assert.deepEqual(fixture.controller().captions, []);
  await fixture.unmount();
});

test("enabled experimental Live stays visible but blocked for unavailable model and microphone permission", async () => {
  const unavailableFixture = await mountHook({
    api: {
      status: async () => ({
        available: false,
        reason: "missing_google_credential",
        state: "idle",
      }),
      start: async () => {
        throw new Error("must not start");
      },
      stop: async () => ({
        available: false,
        reason: "missing_google_credential",
        state: "idle",
      }),
      sendAudio: async () => false,
      onEvent: () => () => undefined,
    },
  });
  await settle();
  assert.equal(unavailableFixture.controller().visible, true);
  assert.equal(unavailableFixture.controller().available, false);
  assert.match(unavailableFixture.controller().startBlockedReason ?? "", /Connect Google/u);
  unavailableFixture.controller().setSetupOpen(true);
  await unavailableFixture.controller().start();
  assert.equal(unavailableFixture.controller().setupOpen, false);
  await unavailableFixture.unmount();

  const deniedFixture = await mountHook({
    getMicrophoneStatus: async () => "denied",
    platform: "darwin",
  });
  assert.equal(deniedFixture.controller().microphonePermission, "denied");
  assert.equal(deniedFixture.controller().microphonePermissionReady, false);
  assert.match(deniedFixture.controller().startBlockedReason ?? "", /System Settings/u);
  await deniedFixture.controller().start();
  assert.equal(deniedFixture.startCalls(), 0);
  await deniedFixture.unmount();

  // Off macOS there is no System Settings to point at.
  const linuxDeniedFixture = await mountHook({
    getMicrophoneStatus: async () => "denied",
    platform: "linux",
  });
  assert.match(linuxDeniedFixture.controller().startBlockedReason ?? "", /your system settings/u);
  assert.doesNotMatch(linuxDeniedFixture.controller().startBlockedReason ?? "", /System Settings/u);
  await linuxDeniedFixture.unmount();
});

test("a busy setup close transition aborts pending microphone permission and stops main", async () => {
  const permission = deferred<boolean>();
  const fixture = await mountHook({
    askForMicrophone: () => permission.promise,
  });
  await settle();
  fixture.controller().setSetupOpen(true);
  const starting = fixture.controller().start();
  for (let attempt = 0; attempt < 3 && !fixture.controller().busy; attempt += 1) {
    await settle();
  }
  assert.equal(fixture.controller().busy, true);
  fixture.controller().setSetupOpen(false);
  permission.resolve(true);
  await starting;
  await settle();
  assert.equal(fixture.stopCalls() >= 1, true);
  assert.equal(fixture.tracks.length, 0, "cancelled permission must not proceed to getUserMedia");
  assert.equal(fixture.controller().active, false);
  await fixture.unmount();
});

test("controlled resumption drops playback while preserving and resuming the microphone graph", async () => {
  const fixture = await mountHook();
  await fixture.controller().start();
  await settle();
  assert.equal(fixture.controller().microphoneActive, true);
  const resumeCountBeforeResumption = fixture.player.resumes;
  fixture.emit({
    type: "snapshot",
    snapshot: {
      available: true,
      reason: "available",
      model: "gemini-live-test",
      sessionId: "session-1",
      state: "resuming",
    },
  });
  assert.equal(fixture.player.pauses, 1);
  assert.equal(fixture.tracks[0]?.stopped, false);
  fixture.emit({
    type: "snapshot",
    snapshot: {
      available: true,
      reason: "available",
      model: "gemini-live-test",
      sessionId: "session-1",
      state: "open",
    },
  });
  assert.equal(fixture.player.resumes, resumeCountBeforeResumption + 1);
  assert.equal(fixture.controller().microphoneActive, true);
  await fixture.unmount();
});

test("a busy setup close transition aborts pending worklet setup and releases its microphone", async () => {
  const workletLoad = deferred<void>();
  const fixture = await mountHook({ loadWorklet: () => workletLoad.promise });
  fixture.controller().setSetupOpen(true);
  const starting = fixture.controller().start();
  await settle();
  assert.equal(fixture.tracks.length, 1);
  fixture.controller().setSetupOpen(false);
  workletLoad.resolve();
  await starting;
  await settle();
  assert.equal(fixture.tracks[0]?.stopped, true);
  assert.equal(fixture.controller().microphoneActive, false);
  assert.equal(fixture.stopCalls() >= 1, true);
  await fixture.unmount();
});

test("old audio rejection cannot tear down replacement media and reconnect never auto-starts", async () => {
  const oldSend = deferred<boolean>();
  let starts = 0;
  let sends = 0;
  let snapshot: AssistantLiveSnapshot = {
    available: true,
    reason: "available",
    model: "gemini-live-test",
    state: "idle",
  };
  let handler: (event: AssistantLiveRendererEvent) => void = () => undefined;
  const api: AssistantLiveDependencies["api"] = {
    status: async () => snapshot,
    start: async () => {
      starts += 1;
      snapshot = {
        ...snapshot,
        sessionId: `replacement-${starts}`,
        state: "open",
      };
      return snapshot;
    },
    stop: async () => {
      snapshot = { ...snapshot, sessionId: undefined, state: "idle" };
      return snapshot;
    },
    sendAudio: async () => {
      sends += 1;
      if (sends === 1) return oldSend.promise;
      return true;
    },
    onEvent: (next) => {
      handler = next;
      return () => {
        handler = () => undefined;
      };
    },
  };
  const fixture = await mountHook({ api });
  await fixture.controller().start();
  fixture.worklets[0]?.emit({ type: "pcm", data: new ArrayBuffer(2) });
  await settle();
  await fixture.controller().stop();
  await fixture.controller().start();
  const replacementTrack = fixture.tracks[1];
  oldSend.reject(new Error("old request rejected"));
  await settle();
  assert.equal(replacementTrack?.stopped, false, "old rejection cannot stop replacement capture");
  handler({
    type: "reconnect_required",
    sessionId: "replacement-2",
    reason: "unexpected_disconnect",
  });
  await settle();
  assert.equal(starts, 2, "reconnect is explicit and must not call start");
  assert.equal(fixture.controller().reconnectRequired, true);
  assert.equal(fixture.controller().active, false);
  await fixture.unmount();
});

test("audio rejection stops capture and the provider session instead of claiming to listen", async () => {
  let snapshot: AssistantLiveSnapshot = {
    available: true,
    reason: "available",
    model: "gemini-live-test",
    state: "idle",
  };
  let stops = 0;
  let starts = 0;
  const fixture = await mountHook({
    api: {
      status: async () => snapshot,
      start: async () => {
        starts += 1;
        snapshot = { ...snapshot, sessionId: `audio-failure-${starts}`, state: "open" };
        return snapshot;
      },
      stop: async () => {
        stops += 1;
        snapshot = { ...snapshot, sessionId: undefined, state: "idle" };
        return { available: false, reason: "live_model_unverified", state: "idle" };
      },
      sendAudio: async () => false,
      onEvent: () => () => undefined,
    },
  });
  await fixture.controller().start();
  fixture.worklets[0]?.emit({ type: "pcm", data: new ArrayBuffer(640) });
  await settle();
  await settle();
  assert.equal(fixture.controller().microphoneActive, false);
  assert.equal(fixture.controller().active, false);
  assert.equal(fixture.tracks[0]?.stopped, true);
  assert.equal(stops, 1);
  assert.match(fixture.controller().error ?? "", /audio could not be sent/iu);
  assert.equal(fixture.controller().available, true, "recovery re-reads authoritative status");
  await fixture.controller().start();
  await settle();
  assert.equal(starts, 2, "Live can restart without an unrelated providers refresh");
  assert.equal(fixture.controller().active, true);
  await fixture.unmount();
});

test("microphone activity is measured locally, throttled, and reset on Stop", async () => {
  const fixture = await mountHook();
  await fixture.controller().start();
  const oldWorklet = fixture.worklets[0];
  const data = new ArrayBuffer(640);
  const view = new DataView(data);
  for (let offset = 0; offset < data.byteLength; offset += 2) view.setInt16(offset, 8_192, true);
  fixture.worklets[0]?.emit({ type: "pcm", data });
  await settle();
  assert.equal(fixture.controller().microphoneLevel > 0.7, true);
  await fixture.controller().stop();
  await settle();
  assert.equal(fixture.controller().microphoneLevel, 0);
  oldWorklet?.emit({ type: "pcm", data: data.slice(0) });
  await settle();
  assert.equal(
    fixture.controller().microphoneLevel,
    0,
    "stale post-teardown PCM cannot restore microphone activity",
  );
  await fixture.unmount();
});

test("local microphone activity keeps decaying while four audio sends are backpressured", async () => {
  let snapshot: AssistantLiveSnapshot = {
    available: true,
    reason: "available",
    model: "gemini-live-test",
    state: "idle",
  };
  const pendingSends: Array<ReturnType<typeof deferred<boolean>>> = [];
  const fixture = await mountHook({
    api: {
      status: async () => snapshot,
      start: async () => {
        snapshot = {
          ...snapshot,
          sessionId: "meter-backpressure",
          state: "open",
        };
        return snapshot;
      },
      stop: async () => {
        snapshot = { ...snapshot, sessionId: undefined, state: "idle" };
        return snapshot;
      },
      sendAudio: async () => {
        const pending = deferred<boolean>();
        pendingSends.push(pending);
        return pending.promise;
      },
      onEvent: () => () => undefined,
    },
  });
  await fixture.controller().start();
  const signal = new ArrayBuffer(640);
  const signalView = new DataView(signal);
  for (let offset = 0; offset < signal.byteLength; offset += 2)
    signalView.setInt16(offset, 8_192, true);
  for (let index = 0; index < 4; index += 1)
    fixture.worklets[0]?.emit({ type: "pcm", data: signal.slice(0) });
  await settle();
  const loudLevel = fixture.controller().microphoneLevel;
  assert.equal(pendingSends.length, 4);
  for (let index = 0; index < 4; index += 1)
    fixture.worklets[0]?.emit({ type: "pcm", data: new ArrayBuffer(640) });
  await settle();
  assert.equal(fixture.controller().microphoneLevel < loudLevel, true);
  for (const pending of pendingSends) pending.resolve(true);
  await fixture.unmount();
});

test("a muted microphone sends Live silence and shows no level until unmuted, and a new session starts unmuted", async () => {
  let snapshot: AssistantLiveSnapshot = { available: true, reason: "available", model: "gemini-live-test", state: "idle" };
  const sent: Uint8Array[] = [];
  let starts = 0;
  const fixture = await mountHook({
    api: {
      status: async () => snapshot,
      start: async () => {
        snapshot = { ...snapshot, sessionId: `mute-${++starts}`, state: "open" };
        return snapshot;
      },
      stop: async () => {
        snapshot = { ...snapshot, sessionId: undefined, state: "idle" };
        return snapshot;
      },
      sendAudio: async (_session, pcm) => {
        sent.push(Uint8Array.from(pcm));
        return true;
      },
      onEvent: () => () => undefined,
    },
  });
  await fixture.controller().start();
  const loud = () => {
    const data = new ArrayBuffer(640);
    const view = new DataView(data);
    for (let offset = 0; offset < data.byteLength; offset += 2) view.setInt16(offset, 8_192, true);
    return data;
  };
  fixture.controller().setMicrophoneMuted(true);
  await settle();
  assert.equal(fixture.controller().microphoneMuted, true);
  fixture.worklets[0]?.emit({ type: "pcm", data: loud() });
  await settle();
  assert.equal(sent.length, 1, "Live keeps receiving audio so it hears the user stop");
  assert.ok(sent[0]!.every((byte) => byte === 0), "muted audio is silence");
  assert.equal(fixture.controller().microphoneLevel, 0);

  fixture.controller().setMicrophoneMuted(false);
  await settle();
  // The level is published every fourth frame.
  for (let frame = 0; frame < 3; frame += 1) fixture.worklets[0]?.emit({ type: "pcm", data: loud() });
  await settle();
  assert.ok(sent[1]!.some((byte) => byte !== 0));
  assert.ok(fixture.controller().microphoneLevel > 0.7);

  fixture.controller().setMicrophoneMuted(true);
  await fixture.controller().stop();
  await fixture.controller().start();
  assert.equal(fixture.controller().microphoneMuted, false);
  await fixture.unmount();
});

test("a faster speaking speed shortens what plays without dropping the barge-in flush", async () => {
  const played: number[] = [];
  let ended: (() => void) | null = null;
  let stops = 0;
  const context = {
    state: "running",
    currentTime: 2,
    destination: {},
    resume: async () => undefined,
    close: async () => undefined,
    createBuffer: (_channels: number, length: number) => {
      played.push(length);
      return { copyToChannel: () => undefined };
    },
    createBufferSource: () => {
      const source = {
        buffer: null,
        connect: () => undefined,
        disconnect: () => undefined,
        onended: null as (() => void) | null,
        start: () => {
          ended = () => source.onended?.();
        },
        stop: () => {
          stops += 1;
        },
      };
      return source;
    },
  } as unknown as AudioContext;
  const tone = (samples: number) => {
    const pcm = new Uint8Array(samples * 2);
    const view = new DataView(pcm.buffer);
    for (let n = 0; n < samples; n += 1) view.setInt16(n * 2, Math.round(8_000 * Math.sin((2 * Math.PI * 220 * n) / 24_000)), true);
    return pcm;
  };
  const player = new PcmPlayer(() => context);
  player.setSpeed(2);
  for (let index = 0; index < 4; index += 1) player.enqueue(tone(4_800));
  player.endOfReply();
  for (let guard = 0; guard < 20 && !player.idle; guard += 1) {
    await settle();
    const finish = ended as (() => void) | null;
    ended = null;
    finish?.();
  }
  const total = played.reduce((sum, length) => sum + length, 0);
  // About half the input; the last few milliseconds the stretcher held back play as they are.
  assert.ok(total > 9_000 && total < 9_600 + 1_000, `played ${total} of 19200 samples at 2×`);

  player.enqueue(tone(4_800));
  player.enqueue(tone(4_800));
  await settle();
  player.flush();
  assert.equal(stops, 1, "the playing reply stops at once");
  assert.equal(player.idle, true, "nothing queued or held back survives the flush");
  assert.equal(player.bargeInCount, 1);
  player.pauseAndFlush();
  assert.equal(player.bargeInCount, 1, "a resumption's flush is not the user talking over Live");
  await player.close();
});

function fakePlaybackContext() {
  const played: number[] = [];
  let ended: (() => void) | null = null;
  const context = {
    state: "running",
    currentTime: 2,
    destination: {},
    resume: async () => undefined,
    close: async () => undefined,
    createBuffer: (_channels: number, length: number) => {
      played.push(length);
      return { copyToChannel: () => undefined };
    },
    createBufferSource: () => {
      const source = {
        buffer: null,
        connect: () => undefined,
        disconnect: () => undefined,
        onended: null as (() => void) | null,
        start: () => {
          ended = () => source.onended?.();
        },
        stop: () => undefined,
      };
      return source;
    },
  } as unknown as AudioContext;
  return {
    context,
    played,
    total: () => played.reduce((sum, length) => sum + length, 0),
    /** Lets whatever is playing finish. */
    finishPlaying() {
      const finish = ended as (() => void) | null;
      ended = null;
      finish?.();
    },
  };
}

function speechTone(samples: number, offset = 0) {
  const pcm = new Uint8Array(samples * 2);
  const view = new DataView(pcm.buffer);
  for (let n = 0; n < samples; n += 1) {
    view.setInt16(n * 2, Math.round(8_000 * Math.sin((2 * Math.PI * 220 * (n + offset)) / 24_000)), true);
  }
  return pcm;
}

test("a reply that streams in small pieces with gaps keeps its speaking speed", async () => {
  const audio = fakePlaybackContext();
  const player = new PcmPlayer(() => audio.context);
  player.setSpeed(1.5);
  const chunk = 480; // 20 ms, arriving one at a time, each played before the next lands
  for (let index = 0; index < 60; index += 1) {
    player.enqueue(speechTone(chunk, index * chunk));
    await settle();
    audio.finishPlaying();
    await settle();
  }
  player.endOfReply();
  for (let guard = 0; guard < 20 && !player.idle; guard += 1) {
    await settle();
    audio.finishPlaying();
  }
  assert.equal(player.idle, true);
  const speed = (60 * chunk) / audio.total();
  assert.ok(speed > 1.4 && speed < 1.6, `effective speed ${speed.toFixed(2)}×`);
  await player.close();
});

test("audio that stops arriving lets the held tail play without an end-of-reply mark", async () => {
  const audio = fakePlaybackContext();
  const player = new PcmPlayer(() => audio.context);
  player.setSpeed(1.5);
  player.enqueue(speechTone(4_800));
  await settle();
  audio.finishPlaying();
  await settle();
  assert.equal(player.idle, false, "the stretcher still holds the reply's last moments");
  await new Promise((resolve) => setTimeout(resolve, 320));
  audio.finishPlaying();
  await settle();
  assert.equal(player.idle, true);
  await player.close();
});

test("provider turn boundaries seal same-speaker transcript turns exactly once", async () => {
  const fixture = await mountHook();
  await fixture.controller().start();
  for (const text of ["Feel", "free to ask"]) {
    fixture.emit({
      type: "caption",
      sessionId: "session-1",
      direction: "output",
      text,
      final: true,
    });
  }
  assert.equal(fixture.controller().captions.length, 1);
  assert.equal(fixture.controller().captions[0]?.text, "Feel free to ask");
  assert.equal(fixture.controller().captions[0]?.sealed, false);
  fixture.emit({
    type: "turn",
    sessionId: "session-1",
    state: "turn_complete",
  });
  assert.equal(fixture.controller().captions[0]?.sealed, true);
  fixture.emit({
    type: "caption",
    sessionId: "session-1",
    direction: "output",
    text: "What else?",
    final: true,
  });
  assert.equal(fixture.controller().captions.length, 2);
  assert.equal(fixture.controller().captions[1]?.sealed, false);
  await fixture.unmount();
});

test("stale availability cannot restore an open session after audio-failure shutdown", async () => {
  const staleOpen = deferred<AssistantLiveSnapshot>();
  let statusCalls = 0;
  let snapshot: AssistantLiveSnapshot = {
    available: true,
    reason: "available",
    model: "gemini-live-test",
    state: "idle",
  };
  const fixture = await mountHook({
    api: {
      status: async () => {
        statusCalls += 1;
        return statusCalls === 2 ? staleOpen.promise : snapshot;
      },
      start: async () => {
        snapshot = { ...snapshot, sessionId: "audio-race", state: "open" };
        return snapshot;
      },
      stop: async () => {
        snapshot = { ...snapshot, sessionId: undefined, state: "idle" };
        return snapshot;
      },
      sendAudio: async () => false,
      onEvent: () => () => undefined,
    },
  });
  await fixture.controller().start();
  await fixture.refreshAvailability();
  assert.equal(statusCalls, 2);
  fixture.worklets[0]?.emit({ type: "pcm", data: new ArrayBuffer(640) });
  await settle();
  await settle();
  assert.equal(fixture.controller().active, false);
  staleOpen.resolve({
    ...snapshot,
    sessionId: "audio-race",
    state: "open",
  });
  await settle();
  assert.equal(
    fixture.controller().active,
    false,
    "a refresh started before audio rejection must not restore stale open state",
  );
  await fixture.unmount();
});

test("audio-failure stop rejection preserves a conservative open-session warning", async () => {
  let snapshot: AssistantLiveSnapshot = {
    available: true,
    reason: "available",
    model: "gemini-live-test",
    state: "idle",
  };
  const fixture = await mountHook({
    api: {
      status: async () => snapshot,
      start: async () => {
        snapshot = {
          ...snapshot,
          sessionId: "audio-stop-failure",
          state: "open",
        };
        return snapshot;
      },
      stop: async () => {
        throw new Error("ipc failed");
      },
      sendAudio: async () => false,
      onEvent: () => () => undefined,
    },
  });
  await fixture.controller().start();
  fixture.worklets[0]?.emit({ type: "pcm", data: new ArrayBuffer(640) });
  await settle();
  assert.equal(fixture.controller().active, true);
  assert.equal(fixture.controller().microphoneActive, false);
  assert.match(fixture.controller().error ?? "", /provider session may still be open.*Stop Live/iu);
  await fixture.unmount();
});

test("deferred disconnect cleanup cannot close replacement playback after reconnect audio", async () => {
  const oldContextClose = deferred<void>();
  let contexts = 0;
  const fixture = await mountHook({
    createCaptureContext: () => {
      contexts += 1;
      const context = new FakeCaptureContext();
      if (contexts === 1) context.close = () => oldContextClose.promise;
      return context as unknown as AudioContext;
    },
  });
  await fixture.controller().start();
  fixture.emit({
    type: "reconnect_required",
    sessionId: "session-1",
    reason: "unexpected_disconnect",
  });
  await settle();
  await fixture.controller().start();
  fixture.emit({
    type: "audio",
    sessionId: "session-2",
    pcm: new Uint8Array([0, 0]),
    sampleRate: 24_000,
  });
  oldContextClose.resolve();
  await settle();
  assert.equal(fixture.player.closes, 0, "stale cleanup must not close replacement playback");
  assert.equal(fixture.player.enqueues, 1, "replacement session audio remains admitted");
  assert.equal(fixture.tracks[1]?.stopped, false, "replacement microphone remains active");
  await fixture.unmount();
});

test("stop failure reconciles an open provider session and leaves a truthful retry state", async () => {
  let handler: (event: AssistantLiveRendererEvent) => void = () => undefined;
  let started = false;
  const open: AssistantLiveSnapshot = {
    available: true,
    reason: "available",
    model: "gemini-live-test",
    sessionId: "session-failure",
    state: "open",
  };
  const api: AssistantLiveDependencies["api"] = {
    status: async () =>
      started
        ? open
        : {
            available: true,
            reason: "available",
            model: "gemini-live-test",
            state: "idle",
          },
    start: async () => {
      started = true;
      return open;
    },
    stop: async () => {
      throw new Error("ipc failed");
    },
    sendAudio: async () => true,
    onEvent: (next) => {
      handler = next;
      return () => {
        handler = () => undefined;
      };
    },
  };
  void handler;
  const fixture = await mountHook({ api });
  await fixture.controller().start();
  await fixture.controller().stop();
  await settle();
  assert.equal(fixture.controller().active, true);
  assert.equal(fixture.controller().microphoneActive, false);
  assert.match(
    fixture.controller().error ?? "",
    /provider session may still be open.*Stop again/iu,
  );
  await fixture.unmount();
});

test("unmount during a pending start stops main and fences the stale start response", async () => {
  const pendingStart = deferred<AssistantLiveSnapshot>();
  let stops = 0;
  const api: AssistantLiveDependencies["api"] = {
    status: async () => ({
      available: true,
      reason: "available",
      model: "gemini-live-test",
      state: "idle",
    }),
    start: () => pendingStart.promise,
    stop: async () => {
      stops += 1;
      return {
        available: false,
        reason: "live_model_unverified",
        state: "idle",
      };
    },
    sendAudio: async () => true,
    onEvent: () => () => undefined,
  };
  const fixture = await mountHook({ api });
  const starting = fixture.controller().start();
  await settle();
  const unmounting = fixture.unmount();
  pendingStart.resolve({
    available: true,
    reason: "available",
    model: "gemini-live-test",
    sessionId: "late",
    state: "open",
  });
  await Promise.all([starting, unmounting]);
  assert.equal(stops >= 1, true, "cleanup stops main while the stale response stays inert");
});

test("a stale start response cannot stop or replace a newer renderer session", async () => {
  const firstStart = deferred<AssistantLiveSnapshot>();
  let starts = 0;
  let stops = 0;
  let snapshot: AssistantLiveSnapshot = {
    available: true,
    reason: "available",
    model: "gemini-live-test",
    state: "idle",
  };
  const api: AssistantLiveDependencies["api"] = {
    status: async () => snapshot,
    start: async () => {
      starts += 1;
      if (starts === 1) return firstStart.promise;
      snapshot = { ...snapshot, sessionId: "new-session", state: "open" };
      return snapshot;
    },
    stop: async () => {
      stops += 1;
      snapshot = { ...snapshot, sessionId: undefined, state: "idle" };
      return snapshot;
    },
    sendAudio: async () => true,
    onEvent: () => () => undefined,
  };
  const fixture = await mountHook({ api });
  const stale = fixture.controller().start();
  await settle();
  await fixture.controller().cancelSetup();
  await settle();
  await fixture.controller().start();
  firstStart.resolve({
    available: true,
    reason: "available",
    model: "gemini-live-test",
    sessionId: "old-session",
    state: "open",
  });
  await stale;
  await settle();
  assert.equal(fixture.controller().active, true);
  assert.equal(stops, 1, "only the explicit cancellation stops main");
  assert.equal(fixture.tracks[0]?.stopped, false, "replacement media remains active");
  await fixture.unmount();
});

test("caption reconciliation updates one interim utterance and finalizes its stable identity", () => {
  let id = 0;
  const event = (
    text: string,
    final: boolean,
  ): Extract<AssistantLiveRendererEvent, { type: "caption" }> => ({
    type: "caption",
    sessionId: "s",
    direction: "input",
    text,
    final,
  });
  let captions = reconcileAssistantLiveCaption([], event("hel", false), () => ++id);
  captions = reconcileAssistantLiveCaption(captions, event("hello", false), () => ++id);
  captions = reconcileAssistantLiveCaption(captions, event("hello", true), () => ++id);
  captions = reconcileAssistantLiveCaption(captions, event("world", true), () => ++id);
  assert.deepEqual(captions, [
    {
      id: 1,
      direction: "input",
      text: "hello world",
      final: true,
      sealed: false,
    },
  ]);
  captions = sealAssistantLiveCaption(captions);
  captions = reconcileAssistantLiveCaption(captions, event("A separate turn", true), () => ++id);
  assert.equal(captions.length, 2);
  assert.equal(captions[0]?.sealed, true);
  assert.equal(captions[1]?.text, "A separate turn");
});

test("final input receipt sequence advances synchronously at event delivery", async () => {
  const fixture = await mountHook();
  await fixture.controller().start();
  fixture.emit({
    type: "caption",
    sessionId: "session-1",
    direction: "input",
    text: "Deny",
    final: true,
  });
  assert.equal(
    fixture.controller().latestVoiceApprovalReceiptId(),
    1,
    "an approval arriving before React commits still fences this utterance",
  );
  await fixture.unmount();
});

test("batched finalized utterances retain every approval receipt in FIFO order", async () => {
  const fixture = await mountHook();
  await fixture.controller().start();
  fixture.emitBatch([
    {
      type: "caption",
      sessionId: "session-1",
      direction: "input",
      text: "Allow once",
      final: true,
    },
    { type: "turn", sessionId: "session-1", state: "turn_complete" },
    {
      type: "caption",
      sessionId: "session-1",
      direction: "input",
      text: "Deny",
      final: true,
    },
    { type: "turn", sessionId: "session-1", state: "turn_complete" },
  ]);
  assert.deepEqual(fixture.controller().voiceApprovalReceipts, [
    { id: 1, text: "Allow once" },
    { id: 2, text: "Deny" },
  ]);
  await fixture.unmount();
});

test("a pending exact voice approval survives bounded receipt eviction", async () => {
  const fixture = await mountHook();
  await fixture.controller().start();
  fixture.controller().retainVoiceApprovalReceiptsAfter(0);
  fixture.emitBatch([
    {
      type: "caption",
      sessionId: "session-1",
      direction: "input",
      text: "Allow once.",
      final: true,
    },
    { type: "turn", sessionId: "session-1", state: "turn_complete" },
    ...Array.from({ length: 300 }, (_, index): AssistantLiveRendererEvent[] => [
      {
        type: "caption",
        sessionId: "session-1",
        direction: "input",
        text: `noise ${index}`,
        final: true,
      },
      { type: "turn", sessionId: "session-1", state: "turn_complete" },
    ]).flat(),
  ]);
  assert.equal(fixture.controller().voiceApprovalReceipts.length, 256);
  assert.deepEqual(fixture.controller().voiceApprovalReceipts[0], {
    id: 1,
    text: "Allow once.",
  });
  await fixture.unmount();
});

function hearUser(text: string, extra: Partial<Extract<AssistantLiveRendererEvent, { type: "caption" }>> = {}): AssistantLiveRendererEvent {
  return { type: "caption", sessionId: "session-1", direction: "input", text, final: true, ...extra };
}

async function listenToVoiceInput(
  overrides: Partial<AssistantLiveDependencies> = {},
): Promise<{ fixture: HookFixture; heard: string[]; stop(): Promise<void> }> {
  const fixture = await mountHook(overrides);
  await fixture.controller().start();
  const heard: string[] = [];
  const unsubscribe = liveSessionBus.onVoiceInput((input: LiveVoiceInput) => heard.push(input.text));
  return {
    fixture,
    heard,
    async stop() {
      unsubscribe();
      await fixture.unmount();
    },
  };
}

test("speech that arrives in pieces is heard as one utterance, so a phrase inside it does not count", async () => {
  const { fixture, heard, stop } = await listenToVoiceInput();
  fixture.emit(hearUser("Don't"));
  fixture.emit(hearUser(" allow"));
  fixture.emit(hearUser(" this"));
  assert.deepEqual(heard, [], "nothing is heard while the user may still be talking");
  fixture.emit({ type: "turn", sessionId: "session-1", state: "turn_complete" });
  assert.deepEqual(heard, ["Don't allow this"]);
  assert.equal(matchLiveVoicePhrase(heard[0]!), null);
  assert.deepEqual(
    fixture.controller().voiceApprovalReceipts.map((receipt) => receipt.text),
    ["Don't allow this"],
  );
  await stop();
});

function micPacket(
  fixture: { worklets: Array<{ emit(message: unknown): void }> },
  sample: number,
  capturedUntil?: number,
): void {
  // 20 ms of 16 kHz audio at a constant level.
  const data = new ArrayBuffer(640);
  const view = new DataView(data);
  for (let offset = 0; offset < data.byteLength; offset += 2) view.setInt16(offset, sample, true);
  fixture.worklets[0]!.emit({ type: "pcm", data, ...(capturedUntil === undefined ? {} : { capturedUntil }) });
}

test("a microphone's reported input latency widens what counts as spoken before a fence", async () => {
  const fixture = await mountHook({
    getUserMedia: async () => {
      const track = new FakeTrack();
      track.latency = 3;
      return { getTracks: () => [track] } as unknown as MediaStream;
    },
  });
  await fixture.controller().start();
  const inputs: LiveVoiceInput[] = [];
  const unsubscribe = liveSessionBus.onVoiceInput((input) => inputs.push(input));
  fixture.contexts[0]!.currentTime = 50;
  const fence = liveSessionBus.voiceInputFence();
  // Rendered 3.2 s after the fence, but this headset delays sound by 3 s.
  // A long reported delay is used in full, never cut short.
  for (let index = 0; index < 15; index += 1) micPacket(fixture, 8_192, 53.2 + index * 0.01);
  for (let index = 0; index < 30; index += 1) micPacket(fixture, 0, 53.4 + index * 0.02);
  fixture.emit(hearUser("Yes do it", { finished: true }));
  // Well after that, a real answer.
  for (let index = 0; index < 20; index += 1) micPacket(fixture, 8_192, 56 + index * 0.02);
  fixture.emit(hearUser("Yes do it", { finished: true }));
  unsubscribe();
  assert.ok(inputs[0]!.startedAt <= fence, "within the headset's latency of the fence");
  assert.ok(inputs[1]!.startedAt > fence, "spoken after the fence");
  await fixture.unmount();
});

test("a fence taken before the microphone starts lets the first stamped speech after it count", async () => {
  const fixture = await mountHook();
  // An approval arms while Live is still setting up the microphone.
  const fence = liveSessionBus.voiceInputFence();
  await fixture.controller().start();
  const inputs: LiveVoiceInput[] = [];
  const unsubscribe = liveSessionBus.onVoiceInput((input) => inputs.push(input));
  // Capture begins after the fence; the person answers at once.
  for (let index = 0; index < 20; index += 1) micPacket(fixture, 8_192, 0.02 * (index + 1));
  fixture.emit(hearUser("Allow", { finished: true }));
  unsubscribe();
  assert.deepEqual(inputs.map((input) => input.text), ["Allow"]);
  assert.ok(inputs[0]!.startedAt > fence, "everything this microphone captured came after the fence");
  await fixture.unmount();
});

test("speech captured before a fence but handled long after it stays before the fence", async () => {
  const { fixture, stop } = await listenToVoiceInput();
  const inputs: LiveVoiceInput[] = [];
  const unsubscribe = liveSessionBus.onVoiceInput((input) => inputs.push(input));
  fixture.contexts[0]!.currentTime = 30;
  // A confirmation prompt is delivered while a second of audio is still queued.
  const fence = liveSessionBus.voiceInputFence();
  for (let index = 0; index < 40; index += 1) micPacket(fixture, 0, 29 + index * 0.02);
  for (let index = 0; index < 15; index += 1) micPacket(fixture, 8_192, 29.8 + index * 0.01);
  for (let index = 0; index < 30; index += 1) micPacket(fixture, 0, 30.1 + index * 0.02);
  fixture.emit(hearUser("Yes do it", { finished: true }));
  // Then the person really answers.
  for (let index = 0; index < 20; index += 1) micPacket(fixture, 8_192, 32 + index * 0.02);
  fixture.emit(hearUser("Yes do it", { finished: true }));
  unsubscribe();
  assert.deepEqual(inputs.map((input) => input.text), ["Yes do it", "Yes do it"]);
  assert.ok(inputs[0]!.startedAt <= fence, "captured before the fence, past the handled-audio guard");
  assert.ok(inputs[1]!.startedAt > fence, "captured after the fence");
  await stop();
});

test("an utterance keeps the start mark of its first caption, so speech begun before a fence stays before it", async () => {
  const { fixture, stop } = await listenToVoiceInput();
  const inputs: LiveVoiceInput[] = [];
  const unsubscribe = liveSessionBus.onVoiceInput((input) => inputs.push(input));
  for (let index = 0; index < 20; index += 1) micPacket(fixture, 8_192);
  fixture.emit(hearUser("Al", { final: false }));
  // An approval arms here, while the user is already mid-word.
  const fence = liveSessionBus.voiceInputFence();
  fixture.emit(hearUser("Allow"));
  fixture.emit({ type: "turn", sessionId: "session-1", state: "turn_complete" });
  for (let index = 0; index < 300; index += 1) micPacket(fixture, 0);
  for (let index = 0; index < 20; index += 1) micPacket(fixture, 8_192);
  fixture.emit(hearUser("Allow"));
  fixture.emit({ type: "turn", sessionId: "session-1", state: "turn_complete" });
  unsubscribe();
  assert.deepEqual(inputs.map((input) => input.text), ["Allow", "Allow"]);
  assert.ok(inputs[0]!.startedAt <= fence, "begun before the fence, finished after it");
  assert.ok(inputs[1]!.startedAt > fence, "begun after the fence");
  await stop();
});

test("a fresh utterance right after a finished one lands after a fence taken between them", async () => {
  const { fixture, stop } = await listenToVoiceInput();
  const inputs: LiveVoiceInput[] = [];
  const unsubscribe = liveSessionBus.onVoiceInput((input) => inputs.push(input));
  for (let index = 0; index < 20; index += 1) micPacket(fixture, 8_192);
  for (let index = 0; index < 30; index += 1) micPacket(fixture, 0);
  fixture.emit(hearUser("What was that", { finished: true }));
  // An approval arms a moment later, well inside the caption lag window.
  const fence = liveSessionBus.voiceInputFence();
  // Past the guard for audio that may have been captured before the fence.
  for (let index = 0; index < 30; index += 1) micPacket(fixture, 0);
  for (let index = 0; index < 20; index += 1) micPacket(fixture, 8_192);
  fixture.emit(hearUser("Allow", { finished: true }));
  unsubscribe();
  assert.deepEqual(inputs.map((input) => input.text), ["What was that", "Allow"]);
  assert.ok(inputs[0]!.startedAt <= fence);
  assert.ok(inputs[1]!.startedAt > fence, "the second utterance began after the fence");
  await stop();
});

test("speech whose onset the microphone cannot vouch for never lands after a fence", async () => {
  const { fixture, stop } = await listenToVoiceInput();
  const inputs: LiveVoiceInput[] = [];
  const unsubscribe = liveSessionBus.onVoiceInput((input) => inputs.push(input));
  // "Allow" said before the approval armed...
  for (let index = 0; index < 20; index += 1) micPacket(fixture, 8_192);
  const fence = liveSessionBus.voiceInputFence();
  // ...but its first caption arrives only after the onset has aged out.
  for (let index = 0; index < 400; index += 1) micPacket(fixture, 0);
  fixture.emit(hearUser("Allow", { finished: true }));
  // Speech too quiet for the microphone to mark, captioned after the fence.
  fixture.emit(hearUser("Allow", { finished: true }));
  unsubscribe();
  assert.deepEqual(inputs.map((input) => input.text), ["Allow", "Allow"]);
  assert.ok(inputs[0]!.startedAt <= fence, "a caption later than the onset window stays before the fence");
  assert.ok(inputs[1]!.startedAt <= fence, "speech the microphone never marked stays before the fence");
  await stop();
});

test("speech heard at the microphone before a fence keeps that start even when its first caption comes after", async () => {
  const { fixture, stop } = await listenToVoiceInput();
  const inputs: LiveVoiceInput[] = [];
  const unsubscribe = liveSessionBus.onVoiceInput((input) => inputs.push(input));
  const packet = (sample: number) => {
    // 20 ms of 16 kHz audio at a constant level.
    const data = new ArrayBuffer(640);
    const view = new DataView(data);
    for (let offset = 0; offset < data.byteLength; offset += 2) view.setInt16(offset, sample, true);
    fixture.worklets[0]!.emit({ type: "pcm", data });
  };
  for (let index = 0; index < 20; index += 1) packet(8_192);
  // An approval arms here, after the person said "allow" but before Live transcribed it.
  const fence = liveSessionBus.voiceInputFence();
  for (let index = 0; index < 50; index += 1) packet(0);
  fixture.emit(hearUser("Allow", { finished: true }));
  // Well after that speech, quiet, then a fresh "allow".
  for (let index = 0; index < 300; index += 1) packet(0);
  for (let index = 0; index < 20; index += 1) packet(8_192);
  fixture.emit(hearUser("Allow", { finished: true }));
  unsubscribe();
  assert.deepEqual(inputs.map((input) => input.text), ["Allow", "Allow"]);
  assert.ok(inputs[0]!.startedAt <= fence, "spoken before the fence, captioned after it");
  assert.ok(inputs[1]!.startedAt > fence, "spoken after the fence");
  await stop();
});

test("a phrase split across pieces is heard whole and still matches", async () => {
  const { fixture, heard, stop } = await listenToVoiceInput();
  fixture.emit(hearUser("Allow"));
  fixture.emit(hearUser("."));
  fixture.emit({ type: "turn", sessionId: "session-1", state: "turn_complete" });
  assert.deepEqual(heard, ["Allow."]);
  assert.equal(matchLiveVoicePhrase(heard[0]!)?.kind, "allow");
  await stop();
});

test("the user's turn ends once, at whichever comes first: Live's reply, a finished mark, or silence", async () => {
  const replying = await listenToVoiceInput();
  replying.fixture.emit(hearUser("Bye"));
  replying.fixture.emit({ type: "caption", sessionId: "session-1", direction: "output", text: "Goodbye", final: true });
  replying.fixture.emit({ type: "turn", sessionId: "session-1", state: "turn_complete" });
  assert.deepEqual(replying.heard, ["Bye"], "Live's first words end the turn, and the later turn end adds nothing");
  replying.fixture.emit({ type: "audio", sessionId: "session-1", pcm: new Uint8Array(4), sampleRate: 24_000 });
  assert.deepEqual(replying.heard, ["Bye"]);
  await replying.stop();

  const audio = await listenToVoiceInput();
  audio.fixture.emit(hearUser("Deny"));
  audio.fixture.emit({ type: "audio", sessionId: "session-1", pcm: new Uint8Array(4), sampleRate: 24_000 });
  assert.deepEqual(audio.heard, ["Deny"], "Live's first sound ends the turn");
  await audio.stop();

  const marked = await listenToVoiceInput();
  marked.fixture.emit(hearUser("Allow"));
  marked.fixture.emit(hearUser(" once", { finished: true }));
  assert.deepEqual(marked.heard, ["Allow once"]);
  marked.fixture.emit({ type: "turn", sessionId: "session-1", state: "turn_complete" });
  assert.deepEqual(marked.heard, ["Allow once"]);
  await marked.stop();

  const quiet = await listenToVoiceInput({ utteranceQuietMs: 20 });
  quiet.fixture.emit(hearUser("Yes,"));
  quiet.fixture.emit(hearUser(" do it"));
  await new Promise((resolve) => setTimeout(resolve, 60));
  assert.deepEqual(quiet.heard, ["Yes, do it"], "silence ends a turn Live has not answered");
  await quiet.stop();
});

test("talking over Live keeps one utterance through the cut-off reply's leftovers", async () => {
  const { fixture, heard, stop } = await listenToVoiceInput({ utteranceQuietMs: 40 });
  const liveAudio: AssistantLiveRendererEvent = { type: "audio", sessionId: "session-1", pcm: new Uint8Array(4), sampleRate: 24_000 };
  fixture.emit(liveAudio); // Live is speaking
  fixture.emit(hearUser("Don't"));
  fixture.emit({ type: "playback_flush", sessionId: "session-1" });
  fixture.emit({ type: "caption", sessionId: "session-1", direction: "output", text: "and then I", final: true });
  fixture.emit(liveAudio);
  fixture.emit({ type: "turn", sessionId: "session-1", state: "turn_complete" });
  fixture.emit(hearUser(" allow once"));
  assert.deepEqual(heard, [], "the cut-off reply's leftovers do not end the user's turn");
  await new Promise((resolve) => setTimeout(resolve, 100));
  assert.deepEqual(heard, ["Don't allow once"]);
  assert.equal(matchLiveVoicePhrase(heard[0]!), null);

  // Google's finished mark still ends speech over a reply at once.
  fixture.emit(liveAudio);
  fixture.emit(hearUser("Deny", { finished: true }));
  assert.deepEqual(heard, ["Don't allow once", "Deny"]);

  // Once Live's reply has ended, its next reply ends the user's turn at once.
  fixture.emit({ type: "turn", sessionId: "session-1", state: "turn_complete" });
  fixture.emit(hearUser("Allow once"));
  fixture.emit(liveAudio);
  assert.deepEqual(heard, ["Don't allow once", "Deny", "Allow once"]);
  await stop();
});

test("words still pending when Live ends are dropped, and an utterance begun before an approval stays fenced", async () => {
  const ended = await listenToVoiceInput({ utteranceQuietMs: 20 });
  ended.fixture.emit(hearUser("Allow"));
  ended.fixture.emit({
    type: "snapshot",
    snapshot: { available: true, reason: "available", sessionId: "session-1", state: "closed" },
  });
  await new Promise((resolve) => setTimeout(resolve, 60));
  assert.deepEqual(ended.heard, []);
  await ended.stop();

  const fenced = await listenToVoiceInput();
  fenced.fixture.emit(hearUser("Allow"));
  // An approval prompt appearing now takes this baseline.
  const baseline = fenced.fixture.controller().latestVoiceApprovalReceiptId();
  fenced.fixture.emit(hearUser(" once"));
  fenced.fixture.emit({ type: "turn", sessionId: "session-1", state: "turn_complete" });
  const [receipt] = fenced.fixture.controller().voiceApprovalReceipts;
  assert.equal(receipt?.text, "Allow once");
  assert.ok(receipt!.id <= baseline, "speech that began before the prompt cannot answer it");
  fenced.fixture.emit(hearUser("Allow once"));
  fenced.fixture.emit({ type: "turn", sessionId: "session-1", state: "turn_complete" });
  assert.ok(fenced.fixture.controller().voiceApprovalReceipts[1]!.id > baseline);
  await fenced.stop();
});

test("caption turns preserve a long response beyond the former fragment cap", () => {
  let captions: AssistantLiveController["captions"] = [];
  let id = 0;
  for (let index = 0; index < 64; index += 1) {
    captions = reconcileAssistantLiveCaption(
      captions,
      {
        type: "caption",
        sessionId: "s",
        direction: "output",
        text: `word${index}`,
        final: true,
      },
      () => ++id,
    );
  }
  assert.equal(captions.length, 1);
  assert.match(captions[0]?.text ?? "", /^word0 word1/u);
  assert.match(captions[0]?.text ?? "", /word63$/u);
});

test("playback interruption invalidates a pending resume before a source can start", async () => {
  const resume = deferred<void>();
  let sources = 0;
  let starts = 0;
  const context = {
    state: "suspended",
    destination: {},
    resume: () => resume.promise,
    close: async () => undefined,
    createBuffer: () => ({ copyToChannel: () => undefined }),
    createBufferSource: () => {
      sources += 1;
      return {
        buffer: null,
        connect: () => undefined,
        disconnect: () => undefined,
        onended: null,
        start: () => {
          starts += 1;
        },
        stop: () => undefined,
      };
    },
  } as unknown as AudioContext;
  const player = new PcmPlayer(() => context);
  player.enqueue(new Uint8Array([0, 0]));
  player.pauseAndFlush();
  resume.resolve();
  await settle();
  assert.equal(sources, 0);
  assert.equal(starts, 0);
  await player.close();
});

test("playback interruption stops an already active source", async () => {
  let stops = 0;
  const context = {
    state: "running",
    destination: {},
    resume: async () => undefined,
    close: async () => undefined,
    createBuffer: () => ({ copyToChannel: () => undefined }),
    createBufferSource: () => ({
      buffer: null,
      connect: () => undefined,
      disconnect: () => undefined,
      onended: null,
      start: () => undefined,
      stop: () => {
        stops += 1;
      },
    }),
  } as unknown as AudioContext;
  const player = new PcmPlayer(() => context);
  player.enqueue(new Uint8Array([0, 0]));
  await settle();
  player.pauseAndFlush();
  assert.equal(stops, 1);
  await player.close();
});

class FakeDisplayTrack {
  readyState = "live";
  stops = 0;
  readonly listeners = new Set<() => void>();

  constructor(readonly label = "Aiden window") {}

  addEventListener(_type: "ended", listener: () => void): void {
    this.listeners.add(listener);
  }

  removeEventListener(_type: "ended", listener: () => void): void {
    this.listeners.delete(listener);
  }

  stop(): void {
    this.stops += 1;
    this.readyState = "ended";
  }

  end(): void {
    this.readyState = "ended";
    for (const listener of [...this.listeners]) listener();
  }
}

interface ScreenFixtureOptions {
  snapshot: AssistantLiveSnapshot;
  startCalls: Array<{ screen: boolean }>;
  framesSent: Array<{ sessionId: string; frame: Uint8Array }>;
  binds: number[];
  releases: string[];
  admitFrames: boolean;
  displayTrack: FakeDisplayTrack;
  frameSource: {
    captures: number;
    stops: number;
    capture(): Promise<Uint8Array | null>;
    stop(): void;
  };
}

function screenDependencies(): {
  dependencies: Partial<AssistantLiveDependencies>;
  state: ScreenFixtureOptions;
} {
  const displayTrack = new FakeDisplayTrack();
  const state: ScreenFixtureOptions = {
    snapshot: {
      available: true,
      reason: "available",
      model: "gemini-live-test",
      screenShareAllowed: true,
      state: "idle",
    },
    startCalls: [],
    framesSent: [],
    binds: [],
    releases: [],
    admitFrames: true,
    displayTrack,
    frameSource: {
      captures: 0,
      stops: 0,
      capture: async () => {
        state.frameSource.captures += 1;
        return new Uint8Array([0xff, 0xd8, 0x2a, 0xff, 0xd9]);
      },
      stop: () => {
        state.frameSource.stops += 1;
      },
    },
  };
  const api: AssistantLiveDependencies["api"] = {
    status: async () => state.snapshot,
    start: async (intent) => {
      state.startCalls.push({ screen: intent.screen === true });
      state.snapshot = {
        ...state.snapshot,
        sessionId: `screen-${state.startCalls.length}`,
        state: "open",
      };
      return state.snapshot;
    },
    stop: async () => {
      state.snapshot = { ...state.snapshot, sessionId: undefined, state: "idle" };
      return state.snapshot;
    },
    sendAudio: async () => true,
    bindDisplay: async () => {
      state.binds.push(1);
      return `binding-${state.binds.length}`;
    },
    releaseDisplay: async (bindingId) => {
      state.releases.push(bindingId);
      return true;
    },
    sendFrame: async (sessionId, frame) => {
      state.framesSent.push({ sessionId, frame });
      return state.admitFrames;
    },
    onEvent: () => () => undefined,
  };
  return {
    state,
    dependencies: {
      api,
      getDisplayMedia: async () => ({
        getTracks: () => [state.displayTrack],
      }),
      createDisplayFrameSource: async () => state.frameSource,
    },
  };
}

test("a chosen screen source shares one bounded frame only while its session runs", async () => {
  const { dependencies, state } = screenDependencies();
  const fixture = await mountHook(dependencies);
  assert.equal(fixture.controller().screenShareAvailable, true);
  assert.equal(fixture.controller().screenSourceLabel, null);

  await fixture.controller().chooseScreenSource();
  await settle();
  assert.equal(state.binds.length, 1);
  assert.equal(fixture.controller().screenSourceLabel, "Aiden window");
  assert.equal(state.startCalls.length, 0, "the picker alone never starts Live");
  assert.equal(state.framesSent.length, 0, "no frame flows before a session exists");

  await fixture.controller().start();
  await settle();
  assert.deepEqual(state.startCalls, [{ screen: true }]);
  assert.equal(fixture.controller().screenActive, true);
  assert.equal(state.framesSent.length, 1);
  assert.equal(state.framesSent[0]?.sessionId, "screen-1");
  assert.equal(state.frameSource.stops, 0);
  assert.equal(state.displayTrack.stops, 0);

  await fixture.controller().stop();
  await settle();
  const sentAtStop = state.framesSent.length;
  assert.equal(state.displayTrack.stops, 1);
  assert.equal(state.frameSource.stops, 1);
  assert.equal(fixture.controller().screenActive, false);
  assert.equal(fixture.controller().screenSourceLabel, null);
  await settle();
  assert.equal(state.framesSent.length, sentAtStop, "no frame flows after Stop");
  await fixture.unmount();
});

test("the picker is unavailable until the screen gate admits this document", async () => {
  const { dependencies, state } = screenDependencies();
  state.snapshot = { ...state.snapshot, screenShareAllowed: false };
  const fixture = await mountHook(dependencies);
  assert.equal(fixture.controller().screenShareAvailable, false);
  await fixture.controller().chooseScreenSource();
  await settle();
  assert.equal(state.binds.length, 0);
  assert.equal(fixture.controller().screenSourceLabel, null);
  await fixture.unmount();
});

test("a cancelled picker is nonfatal and releases unused binding authority", async () => {
  const { dependencies, state } = screenDependencies();
  const fixture = await mountHook({
    ...dependencies,
    getDisplayMedia: async () => {
      throw new DOMException("cancelled", "NotAllowedError");
    },
  });
  await fixture.controller().chooseScreenSource();
  await settle();
  assert.equal(state.binds.length, 1);
  assert.equal(state.releases.length, 1, "a failed first pick releases authority");
  assert.equal(fixture.controller().screenError, null);
  assert.equal(fixture.controller().screenSourceLabel, null);
  assert.equal(fixture.controller().screenBusy, false);
  await fixture.unmount();
});

test("a picker failure that is not cancellation surfaces an accessible error", async () => {
  const { dependencies, state } = screenDependencies();
  const fixture = await mountHook({
    ...dependencies,
    getDisplayMedia: async () => {
      throw new Error("display denied");
    },
  });
  await fixture.controller().chooseScreenSource();
  await settle();
  assert.equal(state.releases.length, 1);
  assert.match(fixture.controller().screenError ?? "", /screen picker/iu);
  await fixture.unmount();
});

test("releasing setup fences and stops a display stream returned by a late picker", async () => {
  const { dependencies, state } = screenDependencies();
  const picker = deferred<DisplayMediaStream>();
  const fixture = await mountHook({
    ...dependencies,
    getDisplayMedia: () => picker.promise,
  });
  const choosing = fixture.controller().chooseScreenSource();
  await settle();
  assert.deepEqual(state.binds, [1]);
  assert.equal(fixture.controller().screenBusy, true);

  await fixture.controller().start();
  assert.equal(state.startCalls.length, 0, "Live cannot start while its picker is pending");

  fixture.controller().releaseScreen();
  await settle();
  assert.equal(fixture.controller().screenBusy, false);
  picker.resolve({ getTracks: () => [state.displayTrack] });
  await choosing;
  await settle();

  assert.equal(state.displayTrack.stops, 1, "the late stream is stopped immediately");
  assert.deepEqual(state.releases, ["binding-1"]);
  assert.equal(fixture.controller().screenBusy, false);
  assert.equal(fixture.controller().screenSourceLabel, null);
  await fixture.unmount();
});

test("an API refresh cancels a pending picker and re-arms screen choice", async () => {
  const { dependencies, state } = screenDependencies();
  const firstPicker = deferred<DisplayMediaStream>();
  let picks = 0;
  const fixture = await mountHook({
    ...dependencies,
    getDisplayMedia: async () => {
      picks += 1;
      if (picks === 1) return firstPicker.promise;
      return { getTracks: () => [state.displayTrack] };
    },
  });
  const staleChoice = fixture.controller().chooseScreenSource();
  await settle();
  assert.equal(fixture.controller().screenBusy, true);

  await fixture.refreshApi();
  assert.equal(fixture.controller().screenBusy, false);
  await fixture.controller().chooseScreenSource();
  await settle();
  assert.equal(picks, 2, "the replacement effect accepts a new picker");

  firstPicker.resolve({ getTracks: () => [new FakeDisplayTrack()] });
  await staleChoice;
  await settle();
  assert.equal(fixture.controller().screenSourceLabel, "Aiden window");
  await fixture.unmount();
});

test("a rejected screen frame stops capture and releases its exact binding", async () => {
  const { dependencies, state } = screenDependencies();
  state.admitFrames = false;
  const fixture = await mountHook(dependencies);
  await fixture.controller().chooseScreenSource();
  await settle();
  await fixture.controller().start();
  await settle();
  await settle();

  assert.equal(state.framesSent.length, 1);
  assert.equal(state.frameSource.stops, 1);
  assert.equal(state.displayTrack.stops, 1);
  assert.deepEqual(state.releases, ["binding-1"]);
  assert.equal(fixture.controller().screenActive, false);
  assert.equal(fixture.controller().screenSourceLabel, null);
  await fixture.unmount();
});

test("a pending Live start blocks display-source replacement", async () => {
  const { dependencies, state } = screenDependencies();
  const opening = deferred<AssistantLiveSnapshot>();
  dependencies.api!.start = async (intent) => {
    state.startCalls.push({ screen: intent.screen === true });
    return opening.promise;
  };
  const fixture = await mountHook(dependencies);
  await fixture.controller().chooseScreenSource();
  const starting = fixture.controller().start();
  await settle();
  assert.equal(fixture.controller().busy, true);

  await fixture.controller().chooseScreenSource();
  assert.deepEqual(state.binds, [1], "busy start owns the selected binding");

  opening.reject(new Error("provider rejected start"));
  await starting;
  await settle();
  assert.deepEqual(state.releases, ["binding-1"]);
  assert.equal(fixture.controller().screenSourceLabel, null);
  await fixture.unmount();
});

test("an externally ended display source stops the Live session instead of streaming a dead feed", async () => {
  const { dependencies, state } = screenDependencies();
  const fixture = await mountHook(dependencies);
  await fixture.controller().chooseScreenSource();
  await fixture.controller().start();
  await settle();
  assert.equal(fixture.controller().screenActive, true);

  state.displayTrack.end();
  await settle();
  await settle();
  assert.equal(fixture.controller().active, false, "the session stops with its source");
  assert.equal(fixture.controller().screenActive, false);
  assert.equal(fixture.controller().screenSourceLabel, null);
  await fixture.unmount();
});

test("Live without a chosen source starts audio-only and the picker stays re-armable", async () => {
  const { dependencies, state } = screenDependencies();
  const fixture = await mountHook(dependencies);
  await fixture.controller().start();
  await settle();
  assert.deepEqual(state.startCalls, [{ screen: false }]);
  assert.equal(fixture.controller().screenActive, false);
  assert.equal(state.frameSource.captures, 0);
  await fixture.controller().stop();
  await fixture.unmount();
});

test("on Linux under X11 the person picks a screen in Aiden before capture, and cancelling binds nothing", async () => {
  const { dependencies, state } = screenDependencies();
  const boundSources: Array<string | undefined> = [];
  const sources = [
    { id: "screen:0:0", name: "Entire screen", kind: "screen" as const, thumbnail: "" },
    { id: "window:9:0", name: "Editor", kind: "window" as const, thumbnail: "" },
  ];
  const api = {
    ...dependencies.api!,
    displaySources: async () => ({ mode: "list" as const, sources }),
    bindDisplay: async (sourceId?: string) => {
      boundSources.push(sourceId);
      state.binds.push(1);
      return `binding-${state.binds.length}`;
    },
  };
  const fixture = await mountHook({ ...dependencies, api, platform: "linux" });
  try {
    const choosing = fixture.controller().chooseScreenSource();
    await settle();
    assert.deepEqual(fixture.controller().screenSourceChoices, sources);
    assert.equal(fixture.controller().screenBusy, true);
    assert.equal(state.binds.length, 0, "nothing is bound before the person picks");
    fixture.controller().pickScreenSource(null);
    await choosing;
    await settle();
    assert.equal(fixture.controller().screenSourceChoices, null);
    assert.equal(state.binds.length, 0);
    assert.equal(fixture.controller().screenError, null, "cancelling is not an error");
    assert.equal(fixture.controller().screenBusy, false);

    const choosingAgain = fixture.controller().chooseScreenSource();
    await settle();
    fixture.controller().pickScreenSource("window:9:0");
    await choosingAgain;
    await settle();
    assert.deepEqual(boundSources, ["window:9:0"]);
    assert.equal(fixture.controller().screenSourceLabel, "Aiden window");
  } finally {
    await fixture.unmount();
  }
});

test("on Wayland the desktop portal picks, so Aiden binds without a source of its own", async () => {
  const { dependencies } = screenDependencies();
  const boundSources: Array<string | undefined> = [];
  const api = {
    ...dependencies.api!,
    displaySources: async () => ({ mode: "portal" as const }),
    bindDisplay: async (sourceId?: string) => {
      boundSources.push(sourceId);
      return "binding-portal";
    },
  };
  const fixture = await mountHook({ ...dependencies, api, platform: "linux" });
  try {
    await fixture.controller().chooseScreenSource();
    await settle();
    assert.equal(fixture.controller().screenSourceChoices, null, "Aiden shows no picker of its own");
    assert.deepEqual(boundSources, [undefined]);
    assert.equal(fixture.controller().screenSourceLabel, "Aiden window");
  } finally {
    await fixture.unmount();
  }
});

test("closing setup while Aiden's screen picker is open cancels it", async () => {
  const { dependencies, state } = screenDependencies();
  const api = {
    ...dependencies.api!,
    displaySources: async () => ({
      mode: "list" as const,
      sources: [{ id: "screen:0:0", name: "Entire screen", kind: "screen" as const, thumbnail: "" }],
    }),
  };
  const fixture = await mountHook({ ...dependencies, api, platform: "linux" });
  try {
    fixture.controller().setSetupOpen(true);
    const choosing = fixture.controller().chooseScreenSource();
    await settle();
    assert.notEqual(fixture.controller().screenSourceChoices, null);
    fixture.controller().setSetupOpen(false);
    await choosing;
    await settle();
    assert.equal(fixture.controller().screenSourceChoices, null);
    assert.equal(state.binds.length, 0);
  } finally {
    await fixture.unmount();
  }
});

test("a Linux desktop with nothing to share says so", async () => {
  const { dependencies, state } = screenDependencies();
  const api = { ...dependencies.api!, displaySources: async () => ({ mode: "list" as const, sources: [] }) };
  const fixture = await mountHook({ ...dependencies, api, platform: "linux" });
  try {
    await fixture.controller().chooseScreenSource();
    await settle();
    assert.equal(state.binds.length, 0);
    assert.match(fixture.controller().screenError ?? "", /couldn’t find a screen or window/u);
  } finally {
    await fixture.unmount();
  }
});

test("queued deferred Live launch waits through provider refresh when microphone readiness resolves mid-refresh", async () => {
  const { AssistantDockPresentation } = await import("./assistant-dock.js");
  const { createRoot } = await import("react-dom/client");
  const { flushSync } = await import("react-dom");

  const document = new DOMImplementation().createDocument(null, "html", null) as unknown as Document;
  const body = document.createElement("body");
  const container = document.createElement("div");
  body.appendChild(container);
  document.documentElement.appendChild(body);
  const elementPrototype = Object.getPrototypeOf(container) as HTMLElement & Record<string, unknown>;
  elementPrototype.addEventListener = () => undefined;
  elementPrototype.removeEventListener = () => undefined;
  Object.defineProperty(elementPrototype, "style", { configurable: true, get: () => ({}) });
  const documentPrototype = Object.getPrototypeOf(document) as Document & Record<string, unknown>;
  documentPrototype.addEventListener = () => undefined;
  documentPrototype.removeEventListener = () => undefined;
  documentPrototype.querySelector = () => null;
  Object.defineProperty(document, "body", { configurable: true, value: body });
  const storage = new Map<string, string>([["aiden.live.setup-complete", "true"]]);
  const windowValue = {
    document,
    event: undefined,
    HTMLIFrameElement: class HTMLIFrameElement {},
    addEventListener: () => undefined,
    removeEventListener: () => undefined,
    localStorage: {
      getItem: (key: string) => storage.get(key) ?? null,
      setItem: (key: string, value: string) => storage.set(key, value),
      removeItem: (key: string) => storage.delete(key),
    },
  };
  Object.defineProperty(document, "defaultView", { configurable: true, value: windowValue });
  const keys = ["window", "document", "navigator", "Node", "Element", "HTMLElement"] as const;
  const previous = new Map(keys.map((key) => [key, Object.getOwnPropertyDescriptor(globalThis, key)]));
  const ElementConstructor = Object.getPrototypeOf(document.documentElement).constructor;
  Object.defineProperties(globalThis, {
    window: { configurable: true, value: windowValue },
    document: { configurable: true, value: document },
    navigator: { configurable: true, value: { userAgent: "assistant-live-test" } },
    Node: { configurable: true, value: ElementConstructor },
    Element: { configurable: true, value: ElementConstructor },
    HTMLElement: { configurable: true, value: ElementConstructor },
  });

  const initialStatus = deferred<AssistantLiveSnapshot>();
  const refreshedStatus = deferred<AssistantLiveSnapshot>();
  const micStatus = deferred<"granted" | "denied">();
  let statusCallCount = 0;
  let startCalls = 0;
  const openedSettings: string[] = [];
  let latest!: AssistantLiveController;

  const baseDependencies: AssistantLiveDependencies = {
    geminiLive: true,
    availabilityRefreshReady: true,
    availabilityRefreshToken: 1,
    api: {
      status: () => {
        statusCallCount += 1;
        return statusCallCount === 1 ? initialStatus.promise : refreshedStatus.promise;
      },
      start: async () => {
        startCalls += 1;
        return {
          available: true,
          reason: "available",
          model: "gemini-live-test",
          sessionId: "session-refreshed",
          state: "open",
        };
      },
      stop: async () => ({ available: true, reason: "available", state: "idle" }),
      sendAudio: async () => true,
      onEvent: () => () => undefined,
    },
    askForMicrophone: async () => true,
    getMicrophoneStatus: () => micStatus.promise,
    getUserMedia: async () => ({ getTracks: () => [new FakeTrack()] }) as unknown as MediaStream,
    createCaptureContext: () => new FakeCaptureContext() as unknown as AudioContext,
    createWorklet: () => new FakeWorklet() as unknown as AudioWorkletNode,
    loadWorklet: async () => undefined,
    createPlayer: () => new RecordingPlayer(),
    computerUse: {
      status: async () => ({
        enabled: false,
        beta: true,
        state: "unsupported",
        detail: "",
        ready: false,
        available: false,
        retryable: false,
        canRequestPermissions: false,
        permissions: { accessibility: false, screenRecording: false },
      }),
    },
  };

  let dependencies = baseDependencies;
  function Harness() {
    latest = useAssistantLiveWithDependencies(dependencies);
    return (
      <AssistantDockPresentation
        chat={{ approvals: [], decidingApprovalId: null, decideApproval: async () => undefined }}
        live={latest}
        enabled
        openRequestNonce={1}
        useCommand={() => undefined}
        onOpenSettings={(section) => openedSettings.push(section)}
      />
    );
  }

  const root = createRoot(container);
  try {
    flushSync(() => root.render(<Harness />));
    await settle();

    // First status settles as unavailable while microphone readiness is still pending.
    initialStatus.resolve({
      available: false,
      reason: "missing_google_credential",
      state: "idle",
    });
    await settleUntil(() => latest.availabilityChecked === true, "initial availability check to settle");
    assert.equal(latest.microphonePermission, "checking");
    assert.deepEqual(openedSettings, []);
    assert.equal(startCalls, 0);

    // Provider refresh starts; readiness must immediately close.
    dependencies = { ...dependencies, availabilityRefreshReady: false };
    flushSync(() => root.render(<Harness />));
    await settle();
    assert.equal(latest.availabilityChecked, false);

    // Microphone permission resolves while provider availability is still refreshing.
    // The queued deferred open must NOT fire on the stale unavailable snapshot.
    micStatus.resolve("granted");
    await settleUntil(() => latest.microphonePermission === "granted", "microphone status to settle");
    await settle();
    assert.deepEqual(openedSettings, []);
    assert.equal(startCalls, 0);

    // Provider refresh finishes and starts a fresh status() check; still wait while in flight.
    dependencies = {
      ...dependencies,
      availabilityRefreshReady: true,
      availabilityRefreshToken: 2,
    };
    flushSync(() => root.render(<Harness />));
    await settle();
    assert.equal(statusCallCount, 2);
    assert.equal(latest.availabilityChecked, false);
    assert.deepEqual(openedSettings, []);
    assert.equal(startCalls, 0);

    // Fresh status settles as available: the queued launch now starts Live instead of opening Settings.
    refreshedStatus.resolve({
      available: true,
      reason: "available",
      model: "gemini-live-test",
      state: "idle",
    });
    await settleUntil(() => startCalls === 1, "deferred Live launch to start after refreshed status settles");
    assert.equal(latest.availabilityChecked, true);
    assert.deepEqual(openedSettings, []);
  } finally {
    flushSync(() => root.unmount());
    await settle();
    for (const key of keys) {
      const descriptor = previous.get(key);
      if (descriptor) Object.defineProperty(globalThis, key, descriptor);
      else Reflect.deleteProperty(globalThis, key);
    }
  }
});

test("provider refresh re-enables availabilityChecked if the refreshed status request fails", async () => {
  let attempt = 0;
  const refreshed = deferred<AssistantLiveSnapshot>();
  const fixture = await mountHook({
    availabilityRefreshToken: 1,
    api: {
      status: () => {
        attempt += 1;
        if (attempt === 1) {
          return Promise.resolve({
            available: false,
            reason: "missing_google_credential",
            state: "idle",
          });
        }
        return refreshed.promise;
      },
      start: async () => ({ available: false, reason: "missing_google_credential", state: "idle" }),
      stop: async () => ({ available: false, reason: "missing_google_credential", state: "idle" }),
      sendAudio: async () => true,
      onEvent: () => () => undefined,
    },
  });
  try {
    await settleUntil(() => fixture.controller().availabilityChecked === true, "initial status check");
    const refreshing = fixture.refreshAvailability();
    await settleUntil(() => attempt === 2, "refreshed status request to start");
    assert.equal(fixture.controller().availabilityChecked, false);
    refreshed.reject(new Error("transient IPC failure"));
    await refreshing;
    await settleUntil(() => fixture.controller().availabilityChecked === true, "failed status check to settle");
  } finally {
    await fixture.unmount();
  }
});
