import "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, mock, test } from "node:test";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { emitBotTestNotification, installBotTestIpc } from "../main/bots/test-dom";
import { PillApp } from "./pill-app";
import type { VoiceProviderResolution } from "../shared/voice-provider";

afterEach(() => {
  mock.timers.reset();
  cleanup();
});

class FakeMediaRecorder {
  static isTypeSupported() {
    return true;
  }
  state: "inactive" | "recording" = "inactive";
  mimeType = "audio/webm";
  ondataavailable: ((event: { data: Blob }) => void) | null = null;
  onstop: (() => void) | null = null;
  start() {
    this.state = "recording";
  }
  requestData() {
    this.ondataavailable?.({ data: new Blob(["audio"], { type: "audio/webm" }) });
  }
  stop() {
    this.state = "inactive";
    this.onstop?.();
  }
}

/** The fake audio thread's microphone samples, posted when the recorder drains it. */
let capturedSamples = new Float32Array(1_600).fill(0.25);
let decodes = 0;

class FakeAudioWorkletNode {
  static latest: FakeAudioWorkletNode | null = null;
  constructor() {
    FakeAudioWorkletNode.latest = this;
  }
  /** 100 ms of microphone audio, posted while recording. */
  speak() {
    this.port.onmessage?.({ data: new Float32Array(1_600).fill(0.25) });
  }
  readonly port = {
    onmessage: null as ((event: { data: unknown }) => void) | null,
    postMessage: (message: { type?: string }) => {
      if (message.type !== "flush") return;
      queueMicrotask(() => {
        if (capturedSamples.length > 0) this.port.onmessage?.({ data: capturedSamples.slice() });
        this.port.onmessage?.({ data: { type: "flushed" } });
      });
    },
  };
  connect<T>(node: T): T {
    return node;
  }
  disconnect() {}
}

class FakeAudioContext {
  sampleRate = 16_000;
  destination = {};
  audioWorklet = { addModule: async () => {} };
  createGain() {
    return { gain: { value: 1 }, connect: <T,>(node: T) => node, disconnect() {} };
  }
  createAnalyser() {
    return {
      fftSize: 256,
      frequencyBinCount: 8,
      getByteFrequencyData() {},
      getByteTimeDomainData() {},
    };
  }
  createMediaStreamSource() {
    return { connect: <T,>(node: T) => node, disconnect() {} };
  }
  async resume() {}
  async close() {}
  async decodeAudioData() {
    decodes += 1;
    return { duration: 1 };
  }
}

class FakeOfflineAudioContext {
  destination = {};
  createBufferSource() {
    return { buffer: null, connect() {}, start() {} };
  }
  async startRendering() {
    return { getChannelData: () => new Float32Array(16_000) };
  }
}

function installCapture() {
  let getUserMediaCalls = 0;
  const globals = globalThis as Record<string, unknown>;
  globals.MediaRecorder = FakeMediaRecorder;
  globals.AudioContext = FakeAudioContext;
  globals.AudioWorkletNode = FakeAudioWorkletNode;
  globals.OfflineAudioContext = FakeOfflineAudioContext;
  capturedSamples = new Float32Array(1_600).fill(0.25);
  decodes = 0;
  Object.defineProperty(navigator, "mediaDevices", {
    configurable: true,
    value: {
      getUserMedia: async () => {
        getUserMediaCalls += 1;
        return { getTracks: () => [{ stop() {} }] };
      },
    },
  });
  (window as unknown as { aidenAPI: Record<string, unknown> }).aidenAPI.systemPreferences = {
    getMediaAccessStatus: async () => "granted",
    askForMediaAccess: async () => true,
  };
  return { getUserMediaCalls: () => getUserMediaCalls };
}

function mount(
  resolution: VoiceProviderResolution,
  transcribeLocal: () => Promise<string>,
  extraHandlers: Record<string, (...args: unknown[]) => unknown> = {},
) {
  const calls = installBotTestIpc({
    ...extraHandlers,
    "settings:get": () => ({}),
    "settings:getAppearance": () => {
      throw new Error("unavailable in tests");
    },
    "dictation:ready": () => undefined,
    "dictation:error": () => undefined,
    "dictation:progress": () => undefined,
    "dictation:result": () => undefined,
    "voice:resolveProvider": () => resolution,
    "voice:transcribeLocal": transcribeLocal,
  });
  const capture = installCapture();
  render(<PillApp />);
  return { calls, capture };
}

test("needs-setup never opens the microphone", async () => {
  const { calls, capture } = mount(
    { kind: "needs-setup", reason: "no-local-model" },
    async () => "",
  );
  await waitFor(() => assert.ok(calls.some((call) => call.channel === "dictation:ready")));
  act(() =>
    emitBotTestNotification("dictation:state", { state: "recording", operationId: "op-1" }),
  );
  await waitFor(() => assert.ok(calls.some((call) => call.channel === "dictation:error")));
  assert.equal(capture.getUserMediaCalls(), 0);
  const error = calls.find((call) => call.channel === "dictation:error");
  assert.equal(error?.args[0], "op-1");
  assert.match(String(error?.args[1]), /Download a voice model/u);
});

test("a slow on-device model load shows Loading model… while transcription waits", async () => {
  let transcribing = false;
  let finish: (text: string) => void = () => {};
  const { calls } = mount(
    { kind: "ready", provider: "local", modelId: "parakeet-v3", automatic: true },
    () => {
      transcribing = true;
      return new Promise<string>((resolve) => {
        finish = resolve;
      });
    },
  );
  await waitFor(() => assert.ok(calls.some((call) => call.channel === "dictation:ready")));
  act(() =>
    emitBotTestNotification("dictation:state", { state: "recording", operationId: "op-2" }),
  );
  await screen.findByRole("button", { name: "Cancel dictation" });
  act(() => emitBotTestNotification("dictation:state", { state: "stopping", operationId: "op-2" }));
  await waitFor(() => assert.equal(transcribing, true), { timeout: 2_000 });
  assert.equal(screen.queryByText("Loading model…"), null);

  mock.timers.enable({ apis: ["setTimeout"] });
  act(() =>
    emitBotTestNotification("localVoice:state", { modelId: "parakeet-v3", state: "loading" }),
  );
  act(() => mock.timers.tick(1_900));
  assert.equal(screen.queryByText("Loading model…"), null);
  act(() => mock.timers.tick(200));
  mock.timers.reset();
  await screen.findByText("Loading model…");

  // The batch hand-off reports the recording length so main can scale its watchdog.
  const progress = calls.find((call) => call.channel === "dictation:progress");
  assert.equal(progress?.args[1], "finalizing");
  assert.equal(typeof progress?.args[2], "number");

  // The result clears the notice.
  await act(async () => finish("hello"));
  await waitFor(() => assert.ok(calls.some((call) => call.channel === "dictation:result")));
  assert.equal(screen.queryByText("Loading model…"), null);
});

test("a cloud transcription reports its recording length, so main can size its watchdog", async () => {
  const { calls } = mount({ kind: "ready", provider: "openai", automatic: false }, async () => "", {
    "voice:transcribe": () => "hello",
  });
  await waitFor(() => assert.ok(calls.some((call) => call.channel === "dictation:ready")));
  act(() =>
    emitBotTestNotification("dictation:state", { state: "recording", operationId: "op-3" }),
  );
  await screen.findByRole("button", { name: "Cancel dictation" });
  act(() => emitBotTestNotification("dictation:state", { state: "stopping", operationId: "op-3" }));
  await waitFor(() => assert.ok(calls.some((call) => call.channel === "dictation:result")));

  const progress = calls.find((call) => call.channel === "dictation:progress");
  assert.equal(progress?.args[1], "finalizing");
  // Long cloud recordings are chunked with a length-scaled budget, so main needs the length too.
  assert.equal(typeof progress?.args[2], "number");
  assert.ok((progress?.args[2] as number) >= 0);
  assert.equal(calls.find((call) => call.channel === "dictation:result")?.args[1], "hello");
});

test("when main gives up on an operation, the pill cancels the transcription still running for it", async () => {
  // Like main, a cancel makes the request in flight reject.
  let rejectTranscribe: ((error: Error) => void) | undefined;
  const { calls } = mount({ kind: "ready", provider: "openai", automatic: false }, async () => "", {
    "voice:transcribe": () =>
      new Promise<string>((_resolve, reject) => {
        rejectTranscribe = reject;
      }),
    "voice:transcribeCancel": () => rejectTranscribe?.(new Error("Transcription cancelled.")),
  });
  await waitFor(() => assert.ok(calls.some((call) => call.channel === "dictation:ready")));
  act(() =>
    emitBotTestNotification("dictation:state", { state: "recording", operationId: "op-9" }),
  );
  await screen.findByRole("button", { name: "Cancel dictation" });
  act(() => emitBotTestNotification("dictation:state", { state: "stopping", operationId: "op-9" }));
  await waitFor(() => assert.ok(calls.some((call) => call.channel === "voice:transcribe")));

  act(() =>
    emitBotTestNotification("dictation:state", {
      state: "error",
      operationId: "op-9",
      message: "Transcription took too long. Your recording was stopped safely; try again.",
    }),
  );
  await waitFor(() =>
    assert.ok(
      calls.some(
        (call) => call.channel === "voice:transcribeCancel" && call.args[0] === "op-9-batch",
      ),
    ),
  );
  assert.equal(
    calls.some((call) => call.channel === "dictation:result"),
    false,
  );
});

test("on-device dictation records with the press's provider and sends raw samples, with no decode", async () => {
  const voice = {
    kind: "ready",
    provider: "local",
    modelId: "parakeet-v3",
    automatic: true,
  } as const;
  const { calls } = mount({ kind: "needs-setup", reason: "no-provider" }, async () => "hello");
  await waitFor(() => assert.ok(calls.some((call) => call.channel === "dictation:ready")));
  act(() =>
    emitBotTestNotification("dictation:state", { state: "recording", operationId: "op-4", voice }),
  );
  await screen.findByRole("button", { name: "Cancel dictation" });
  act(() => emitBotTestNotification("dictation:state", { state: "stopping", operationId: "op-4" }));
  await waitFor(() => assert.ok(calls.some((call) => call.channel === "dictation:result")));

  // Main's answer for this press is used as is; the stale resolver would have refused.
  assert.equal(
    calls.some((call) => call.channel === "voice:resolveProvider"),
    false,
  );
  const sent = calls.find((call) => call.channel === "voice:transcribeLocal");
  assert.ok(sent?.args[0] instanceof ArrayBuffer);
  assert.equal((sent.args[0] as ArrayBuffer).byteLength, 3_200);
  assert.equal(sent.args[1], "parakeet-v3");
  assert.equal(decodes, 0);
  assert.equal(calls.find((call) => call.channel === "dictation:result")?.args[1], "hello");
});

test("a recording that captured nothing reports an empty result instead of waiting out the watchdog", async () => {
  const voice = {
    kind: "ready",
    provider: "local",
    modelId: "parakeet-v3",
    automatic: true,
  } as const;
  const { calls } = mount(voice, async () => "never");
  capturedSamples = new Float32Array(0);
  await waitFor(() => assert.ok(calls.some((call) => call.channel === "dictation:ready")));
  act(() =>
    emitBotTestNotification("dictation:state", { state: "recording", operationId: "op-5", voice }),
  );
  await screen.findByRole("button", { name: "Cancel dictation" });
  act(() => emitBotTestNotification("dictation:state", { state: "stopping", operationId: "op-5" }));
  await waitFor(() => assert.ok(calls.some((call) => call.channel === "dictation:result")));
  assert.deepEqual(calls.find((call) => call.channel === "dictation:result")?.args, ["op-5", ""]);
  assert.equal(
    calls.some((call) => call.channel === "voice:transcribeLocal"),
    false,
  );
});

test("a model that can keep up shows live words in the pill, and only the final text is reported", async () => {
  const voice = {
    kind: "ready",
    provider: "local",
    modelId: "parakeet-v3-metal",
    automatic: true,
  } as const;
  const { calls } = mount(voice, async () => "Hello there, friend.", {
    "voice:localLiveStart": () => ({ sessionId: "live-7" }),
    "voice:localLivePush": () => undefined,
    "voice:localLiveStop": () => undefined,
  });
  await waitFor(() => assert.ok(calls.some((call) => call.channel === "dictation:ready")));
  act(() =>
    emitBotTestNotification("dictation:state", { state: "recording", operationId: "op-6", voice }),
  );
  await screen.findByRole("button", { name: "Cancel dictation" });
  await waitFor(() => assert.ok(calls.some((call) => call.channel === "voice:localLiveStart")));
  assert.deepEqual(calls.find((call) => call.channel === "voice:localLiveStart")?.args, [
    "parakeet-v3-metal",
  ]);
  act(() => {
    for (let post = 0; post < 3; post += 1) FakeAudioWorkletNode.latest!.speak();
  });
  await waitFor(() => assert.ok(calls.some((call) => call.channel === "voice:localLivePush")));

  act(() =>
    emitBotTestNotification("voice:stream-text", {
      sessionId: "live-7",
      committed: "hello",
      tentative: "there",
    }),
  );
  const live = await screen.findByLabelText("Live transcription");
  assert.equal(live.textContent, "hello there");

  act(() => emitBotTestNotification("dictation:state", { state: "stopping", operationId: "op-6" }));
  await waitFor(() => assert.ok(calls.some((call) => call.channel === "dictation:result")));
  const order = calls.map((call) => call.channel);
  assert.ok(
    order.indexOf("voice:localLiveStop") < order.indexOf("voice:transcribeLocal"),
    order.join(", "),
  );
  // One paste at the end, with the final decode's text rather than the preview's.
  assert.deepEqual(
    calls.filter((call) => call.channel === "dictation:result").map((call) => call.args),
    [["op-6", "Hello there, friend."]],
  );
});

test("a streaming model's stream is handed to the final transcription, and its text is pasted", async () => {
  const voice = {
    kind: "ready",
    provider: "local",
    modelId: "parakeet-unified-en-0.6b",
    automatic: true,
  } as const;
  const { calls } = mount(voice, async () => "Streamed to the end.", {
    "voice:localLiveStart": () => ({ sessionId: "live-8", streaming: true }),
    "voice:localLivePush": () => undefined,
    "voice:localLiveStop": () => undefined,
  });
  await waitFor(() => assert.ok(calls.some((call) => call.channel === "dictation:ready")));
  act(() =>
    emitBotTestNotification("dictation:state", { state: "recording", operationId: "op-8", voice }),
  );
  await screen.findByRole("button", { name: "Cancel dictation" });
  await waitFor(() => assert.ok(calls.some((call) => call.channel === "voice:localLiveStart")));
  act(() => {
    for (let post = 0; post < 3; post += 1) FakeAudioWorkletNode.latest!.speak();
  });
  await waitFor(() => assert.ok(calls.some((call) => call.channel === "voice:localLivePush")));
  act(() => emitBotTestNotification("dictation:state", { state: "stopping", operationId: "op-8" }));
  await waitFor(() => assert.ok(calls.some((call) => call.channel === "dictation:result")));
  assert.equal(
    calls.some((call) => call.channel === "voice:localLiveStop"),
    false,
    "main finishes the stream",
  );
  assert.deepEqual(calls.find((call) => call.channel === "dictation:result")?.args, [
    "op-8",
    "Streamed to the end.",
  ]);
});

test("a failed dictation hands its recording to History, and Retry re-transcribes the held audio as a new operation", async () => {
  const voice = {
    kind: "ready",
    provider: "local",
    modelId: "parakeet-v3",
    automatic: true,
  } as const;
  let attempts = 0;
  const { calls } = mount(
    voice,
    async () => {
      attempts += 1;
      if (attempts === 1) throw new Error("The on-device model crashed.");
      return "second time lucky";
    },
    { "dictation:retry": (operationId) => (operationId === "op-7" ? "op-8" : null) },
  );
  await waitFor(() => assert.ok(calls.some((call) => call.channel === "dictation:ready")));
  act(() =>
    emitBotTestNotification("dictation:state", {
      state: "recording",
      operationId: "op-7",
      voice,
      historyCapture: "failed",
    }),
  );
  await screen.findByRole("button", { name: "Cancel dictation" });
  act(() => emitBotTestNotification("dictation:state", { state: "stopping", operationId: "op-7" }));
  await waitFor(() => assert.ok(calls.some((call) => call.channel === "dictation:error")));

  // The failure carries the recording as a WAV of exactly the captured samples.
  const [operationId, , capture] = calls.find((call) => call.channel === "dictation:error")!
    .args as [string, string, { durationSeconds: number; audio: ArrayBuffer; mimeType: string }];
  assert.equal(operationId, "op-7");
  assert.equal(capture.mimeType, "audio/wav");
  assert.equal(capture.audio.byteLength, 44 + 3_200);
  assert.equal(typeof capture.durationSeconds, "number");

  act(() =>
    emitBotTestNotification("dictation:state", {
      state: "error",
      operationId: "op-7",
      message: "The on-device model crashed.",
      retryable: true,
      savedToHistory: true,
    }),
  );
  await screen.findByText("Saved to History");
  fireEvent.click(await screen.findByRole("button", { name: "Retry" }));

  await waitFor(() => assert.ok(calls.some((call) => call.channel === "dictation:result")));
  assert.deepEqual(
    calls.filter((call) => call.channel === "voice:transcribeLocal").map((call) => call.args[2]),
    ["op-7-batch", "op-8-batch"],
  );
  // The success goes to the retry's operation; History keeps no audio for successes by default.
  const result = calls.find((call) => call.channel === "dictation:result")!.args as [
    string,
    string,
    { audio?: ArrayBuffer },
  ];
  assert.equal(result[0], "op-8");
  assert.equal(result[1], "second time lucky");
  assert.equal(result[2].audio, undefined);
});

test("a failure the coordinator says is not retryable offers no Retry", async () => {
  const voice = {
    kind: "ready",
    provider: "local",
    modelId: "parakeet-v3",
    automatic: true,
  } as const;
  const { calls } = mount(voice, async () => "");
  await waitFor(() => assert.ok(calls.some((call) => call.channel === "dictation:ready")));
  act(() =>
    emitBotTestNotification("dictation:state", {
      state: "error",
      operationId: "op-9",
      message: "No speech detected.",
    }),
  );
  await screen.findByText("No speech detected.");
  assert.equal(screen.queryByRole("button", { name: "Retry" }), null);
  assert.equal(screen.queryByText("Saved to History"), null);
});
