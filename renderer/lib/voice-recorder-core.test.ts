import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { setImmediate } from "node:timers/promises";
import { voiceApi } from "./ipc.js";
import { transcriptionBudgetMs } from "./dictation-operation-gate.js";

import {
  transcribeBlob,
  transcribePcm16,
  microphoneCaptureErrorMessage,
  MICROPHONE_PERMISSION_OFF_MESSAGE,
} from "./voice-recorder-core.js";

test("microphone capture errors preserve actionable device and permission causes", () => {
  assert.equal(
    microphoneCaptureErrorMessage({ name: "NotAllowedError" }),
    MICROPHONE_PERMISSION_OFF_MESSAGE,
  );
  assert.equal(
    microphoneCaptureErrorMessage({ name: "SecurityError" }),
    MICROPHONE_PERMISSION_OFF_MESSAGE,
  );
  assert.match(
    microphoneCaptureErrorMessage({ name: "NotFoundError" }),
    /No microphone was found/u,
  );
  assert.match(microphoneCaptureErrorMessage({ name: "NotReadableError" }), /other apps using it/u);
  assert.match(microphoneCaptureErrorMessage({ name: "AbortError" }), /interrupted/u);
  assert.match(microphoneCaptureErrorMessage(new Error("raw device detail")), /could not start/u);
  assert.match(
    microphoneCaptureErrorMessage(
      Object.defineProperty({}, "name", {
        get() {
          throw new Error("untrusted getter detail");
        },
      }),
    ),
    /could not start/u,
  );
});

test("permission recovery tells users that macOS requires an app restart", () => {
  assert.match(MICROPHONE_PERMISSION_OFF_MESSAGE, /restart Aiden/u);
});

function replaceGlobal(t: TestContext, name: string, value: unknown): void {
  const previous = Object.getOwnPropertyDescriptor(globalThis, name);
  Object.defineProperty(globalThis, name, { configurable: true, writable: true, value });
  t.after(() => {
    if (previous) Object.defineProperty(globalThis, name, previous);
    else Reflect.deleteProperty(globalThis, name);
  });
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((done) => {
    resolve = done;
  });
  return { promise, resolve };
}

/** Browser conversion remains pending until the test delivers its callback. */
function deferredConversion(
  t: TestContext,
  provider: "openai" | "gemini" | "local",
  onReadResult: () => void = () => {},
  samples: Float32Array = new Float32Array([0.25]),
) {
  const ready = deferred<void>();
  let finish!: () => void;
  if (provider === "openai") {
    replaceGlobal(
      t,
      "FileReader",
      class {
        get result() {
          onReadResult();
          return "data:audio/webm;base64,YXVkaW8=";
        }
        onload: (() => void) | null = null;
        readAsDataURL() {
          finish = () => this.onload?.();
          ready.resolve();
        }
      },
    );
  } else {
    replaceGlobal(
      t,
      "AudioContext",
      class {
        async decodeAudioData() {
          return { duration: 0.01 };
        }
        async close() {}
      },
    );
    replaceGlobal(
      t,
      "OfflineAudioContext",
      class {
        destination = {};
        createBufferSource() {
          return { buffer: null, connect() {}, start() {} };
        }
        startRendering() {
          const rendered = deferred<{ getChannelData: () => Float32Array }>();
          finish = () =>
            rendered.resolve({
              getChannelData: () => {
                onReadResult();
                return samples;
              },
            });
          ready.resolve();
          return rendered.promise;
        }
      },
    );
  }
  return { ready: ready.promise, finish: () => finish() };
}

for (const provider of ["openai", "gemini", "local"] as const) {
  test(`${provider} conversion completing after the deadline cannot dispatch transcription`, async (t) => {
    t.mock.timers.enable({ apis: ["setTimeout", "Date"] });
    const conversion = deferredConversion(t, provider);
    const cloud = t.mock.method(voiceApi, "transcribe", async () => "late cloud text");
    const local = t.mock.method(voiceApi, "transcribeLocal", async () => "late local text");
    const cancel = t.mock.method(
      voiceApi,
      provider === "local" ? "cancelLocalTranscription" : "cancelTranscription",
      () => new Promise<void>(() => {}),
    );
    const pending = transcribeBlob(new Blob(["audio"], { type: "audio/webm" }), {
      provider,
      localModel: "parakeet",
      operationId: `late-${provider}`,
    }).then(
      (text) => ({ text, error: null }),
      (error) => ({ text: null, error }),
    );
    await conversion.ready;
    t.mock.timers.tick(transcriptionBudgetMs(provider));
    conversion.finish();
    const outcome = await pending;
    await setImmediate();
    assert.equal(cloud.mock.callCount(), 0);
    assert.equal(local.mock.callCount(), 0);
    assert.match(String(outcome.error), /took too long/u);
    assert.deepEqual(
      cancel.mock.calls.map((call) => call.arguments),
      [[`late-${provider}`]],
    );
  });
}

for (const provider of ["openai", "gemini", "local"] as const) {
  test(`${provider} successful conversion preserves dispatch and clears its deadline`, async (t) => {
    t.mock.timers.enable({ apis: ["setTimeout", "Date"] });
    const conversion = deferredConversion(t, provider);
    const transcribe = t.mock.method(
      voiceApi,
      provider === "local" ? "transcribeLocal" : "transcribe",
      async () => "  spoken text  ",
    );
    const cancel = t.mock.method(
      voiceApi,
      provider === "local" ? "cancelLocalTranscription" : "cancelTranscription",
      async () => {},
    );
    const pending = transcribeBlob(new Blob(["audio"], { type: "audio/webm" }), {
      provider,
      localModel: "parakeet",
      model: "selected-model",
      operationId: "successful",
    });
    await conversion.ready;
    conversion.finish();
    assert.equal(await pending, "spoken text");
    assert.equal(transcribe.mock.callCount(), 1);
    const args = transcribe.mock.calls[0].arguments;
    assert.equal(args[args.length - 1], "successful");
    // Cloud audio names its provider so main never re-resolves it to on-device.
    if (provider !== "local") assert.equal(args[2], provider);
    t.mock.timers.tick(transcriptionBudgetMs(provider));
    assert.equal(cancel.mock.callCount(), 0);
  });
}

test("local transcription sends clamped, rounded PCM16 samples as binary", async (t) => {
  const conversion = deferredConversion(
    t,
    "local",
    undefined,
    new Float32Array([0, 0.25, -0.25, 1.5, -1.5, 1, -1]),
  );
  const local = t.mock.method(voiceApi, "transcribeLocal", async () => "text");
  const pending = transcribeBlob(new Blob(["audio"], { type: "audio/webm" }), {
    provider: "local",
    localModel: "parakeet-v3",
    operationId: "pcm16",
  });
  await conversion.ready;
  conversion.finish();
  assert.equal(await pending, "text");
  const [pcm, modelId, operationId] = local.mock.calls[0].arguments;
  assert.ok(pcm instanceof ArrayBuffer);
  assert.deepEqual(Array.from(new Int16Array(pcm)), [0, 8192, -8192, 32767, -32767, 32767, -32767]);
  assert.equal(modelId, "parakeet-v3");
  assert.equal(operationId, "pcm16");
});

test("caller abort still invalidates conversion before dispatch", async (t) => {
  const conversion = deferredConversion(t, "openai");
  const transcribe = t.mock.method(voiceApi, "transcribe", async () => "stale text");
  const controller = new AbortController();
  const pending = transcribeBlob(new Blob(["audio"]), {
    provider: "openai",
    operationId: "aborted",
    signal: controller.signal,
  });
  const rejected = assert.rejects(pending, { name: "AbortError" });
  await conversion.ready;
  controller.abort();
  conversion.finish();
  await rejected;
  assert.equal(transcribe.mock.callCount(), 0);
});

test("an active request times out without awaiting cancellation IPC", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] });
  const conversion = deferredConversion(t, "openai");
  const started = deferred<void>();
  t.mock.method(voiceApi, "transcribe", () => {
    started.resolve();
    return new Promise<string>(() => {});
  });
  const cancel = t.mock.method(voiceApi, "cancelTranscription", () => new Promise<void>(() => {}));
  const pending = transcribeBlob(new Blob(["audio"]), {
    provider: "openai",
    operationId: "active-timeout",
  });
  const rejected = assert.rejects(pending, /took too long/u);
  await conversion.ready;
  conversion.finish();
  await started.promise;
  t.mock.timers.tick(transcriptionBudgetMs("openai"));
  await rejected;
  assert.deepEqual(
    cancel.mock.calls.map((call) => call.arguments),
    [["active-timeout"]],
  );
});

for (const provider of ["openai", "gemini", "local"] as const) {
  for (const offset of [-1, 0, 1]) {
    test(`${provider} checks elapsed time after synchronous encoding at budget ${offset}`, async (t) => {
      // Advance the monotonic clock inside encoding, without letting timers run.
      // The wall clock jumps the opposite way to catch Date.now-based fencing.
      t.mock.timers.enable({ apis: ["setTimeout"] });
      let elapsed = 0;
      let wallClock = 1_000_000;
      t.mock.method(performance, "now", () => elapsed);
      t.mock.method(Date, "now", () => wallClock);
      const consumeBudget = () => {
        elapsed = transcriptionBudgetMs(provider) + offset;
        wallClock += offset < 0 ? 86_400_000 : -86_400_000;
      };
      // Local work has no base64 step: its synchronous encoding follows decode.
      const conversion = deferredConversion(
        t,
        provider,
        provider === "gemini" ? undefined : consumeBudget,
      );
      if (provider === "gemini") {
        const encode = globalThis.btoa;
        t.mock.method(globalThis, "btoa", (input: string) => {
          consumeBudget();
          return encode(input);
        });
      }
      const cloud = t.mock.method(voiceApi, "transcribe", async () => "spoken text");
      const local = t.mock.method(voiceApi, "transcribeLocal", async () => "spoken text");
      const cancel = t.mock.method(
        voiceApi,
        provider === "local" ? "cancelLocalTranscription" : "cancelTranscription",
        () => new Promise<void>(() => {}),
      );
      const pending = transcribeBlob(new Blob(["audio"], { type: "audio/webm" }), {
        provider,
        localModel: "parakeet",
        operationId: `sync-${provider}`,
      }).then(
        (text) => ({ text, error: null }),
        (error) => ({ text: null, error }),
      );
      await conversion.ready;
      conversion.finish();
      const outcome = await pending;
      if (offset < 0) {
        assert.equal(outcome.text, "spoken text");
        assert.equal(cloud.mock.callCount() + local.mock.callCount(), 1);
        assert.equal(cancel.mock.callCount(), 0);
      } else {
        assert.equal(cloud.mock.callCount(), 0);
        assert.equal(local.mock.callCount(), 0);
        assert.match(String(outcome.error), /took too long/u);
        assert.deepEqual(
          cancel.mock.calls.map((call) => call.arguments),
          [[`sync-${provider}`]],
        );
      }
      // A timer queued behind the encoding must not cancel a second time.
      t.mock.timers.tick(transcriptionBudgetMs(provider));
      assert.equal(cancel.mock.callCount(), offset < 0 ? 0 : 1);
    });
  }
}

test("captured on-device PCM reaches the model as is, with no decode step", async (t) => {
  replaceGlobal(
    t,
    "AudioContext",
    class {
      constructor() {
        throw new Error("captured PCM must not be decoded again");
      }
    },
  );
  const local = t.mock.method(voiceApi, "transcribeLocal", async () => "  hello there  ");
  const pcm = Int16Array.from([0, 8192, -8192, 32767]);
  const text = await transcribePcm16(pcm, { localModel: "parakeet-v3", operationId: "captured" });
  assert.equal(text, "hello there");
  const [sent, modelId, operationId] = local.mock.calls[0].arguments;
  assert.deepEqual(Array.from(new Int16Array(sent as ArrayBuffer)), [0, 8192, -8192, 32767]);
  assert.equal(modelId, "parakeet-v3");
  assert.equal(operationId, "captured");
});

test("captured on-device PCM that outlasts its budget is cancelled in main", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] });
  const started = deferred<void>();
  t.mock.method(voiceApi, "transcribeLocal", () => {
    started.resolve();
    return new Promise<string>(() => {});
  });
  const cancel = t.mock.method(voiceApi, "cancelLocalTranscription", async () => {});
  const pending = transcribePcm16(new Int16Array(16_000), {
    localModel: "parakeet-v3",
    operationId: "slow-local",
    audioSeconds: 1,
  });
  const rejected = assert.rejects(pending, /took too long/u);
  await started.promise;
  t.mock.timers.tick(transcriptionBudgetMs("local", 1));
  await rejected;
  assert.deepEqual(
    cancel.mock.calls.map((call) => call.arguments),
    [["slow-local"]],
  );
});

for (const provider of ["openai", "gemini"] as const) {
  test(`a long ${provider} recording is sent as WAV chunks cut at a pause, and the texts join in order`, async (t) => {
    const samples = new Float32Array(150 * 16_000);
    for (let index = 0; index < samples.length; index += 1)
      samples[index] = index % 2 === 0 ? 0.4 : -0.4;
    samples.fill(0, 70 * 16_000, 71 * 16_000);
    // The decode mocks are the same for every cloud provider.
    const conversion = deferredConversion(t, "gemini", undefined, samples);
    const transcribe = t.mock.method(
      voiceApi,
      "transcribe",
      async (_wav: string, _mime: string, _provider: string, _model: string, id: string) =>
        id.includes("-c0-") ? "first half" : "second half",
    );
    const pending = transcribeBlob(new Blob(["audio"], { type: "audio/webm" }), {
      provider,
      model: "whisper-1",
      operationId: "long",
      audioSeconds: 150,
    });
    await conversion.ready;
    conversion.finish();
    assert.equal(await pending, "first half second half");
    const calls = transcribe.mock.calls.map((call) => call.arguments);
    assert.equal(calls.length, 2);
    assert.deepEqual(
      calls.map((args) => [args[1], args[2], args[4]]),
      [
        ["audio/wav", provider, "long-c0-0"],
        ["audio/wav", provider, "long-c1-0"],
      ],
    );
    // The cut sits inside the pause: the first WAV holds about 70.5 s of 16-bit samples.
    const firstBytes = Buffer.from(calls[0]![0] as string, "base64").byteLength - 44;
    assert.ok(firstBytes > 70 * 32_000 && firstBytes < 71 * 32_000);
  });
}
