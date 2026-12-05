import assert from "node:assert/strict";
import { describe, it } from "node:test";
import type { GeminiLiveProtocolEvent } from "./gemini-live/protocol.js";
import {
  AidenRemoteLiveVoiceService,
  AIDEN_REMOTE_LIVE_VOICE_PACE_MS,
  type AidenRemoteLiveVoiceAuthority,
  type AidenRemoteLiveVoiceCredential,
  type AidenRemoteLiveVoiceOptions,
} from "./aiden-remote-live-voice.js";
import {
  parseAidenRemoteLiveVoiceEvent,
  type AidenRemoteLiveVoiceEvent,
} from "./aiden-remote-live-voice-protocol.js";

class FakeProtocol {
  started = false;
  stopped: string | null = null;
  audio: Uint8Array[] = [];
  frames: Uint8Array[] = [];
  startGate: Promise<void> = Promise.resolve();
  constructor(readonly emit: (event: GeminiLiveProtocolEvent) => void) {}
  async start(): Promise<void> {
    await this.startGate;
    this.started = true;
  }
  sendAudio(pcm: Uint8Array): void {
    if (!this.started) throw new Error("sendAudio before start");
    this.audio.push(pcm);
  }
  sendJpeg(frame: Uint8Array): "sent" {
    this.frames.push(frame);
    return "sent";
  }
  stop(reason: "cancelled" | "user" = "user"): void {
    this.stopped = reason;
  }
}

interface Harness {
  service: AidenRemoteLiveVoiceService;
  protocols: FakeProtocol[];
  /** Moves the clock on, firing the pacing timer every `step` ms (the pace, unless a test slows it). */
  advance(ms: number, step?: number): void;
  settle(): Promise<void>;
  keys: string[];
}

function harness(
  overrides: Partial<AidenRemoteLiveVoiceOptions> & {
    credential?: () => Promise<AidenRemoteLiveVoiceCredential>;
  } = {},
): Harness {
  let now = 1_000_000;
  let tick: (() => void) | null = null;
  const protocols: FakeProtocol[] = [];
  const keys: string[] = [];
  let ids = 0;
  const service = new AidenRemoteLiveVoiceService({
    enabled: () => true,
    credential: async () => ({ apiKey: "local-test-key" }),
    camera: () => true,
    createProtocol: ({ apiKey, onEvent }) => {
      keys.push(apiKey);
      const protocol = new FakeProtocol(onEvent);
      protocols.push(protocol);
      return protocol;
    },
    now: () => now,
    scheduler: {
      every(_interval, callback) {
        tick = callback;
        return () => {
          if (tick === callback) tick = null;
        };
      },
    },
    createSessionId: () => `live_${String(++ids).padStart(20, "0")}`,
    ...overrides,
  });
  return {
    service,
    protocols,
    keys,
    advance(ms, step = AIDEN_REMOTE_LIVE_VOICE_PACE_MS) {
      const end = now + ms;
      while (now < end) {
        now = Math.min(end, now + step);
        tick?.();
      }
    },
    async settle() {
      for (let index = 0; index < 5; index += 1) await Promise.resolve();
    },
  };
}

function authority(deviceId = "device-a"): AidenRemoteLiveVoiceAuthority & { revoke(): void } {
  let current = true;
  return {
    deviceId,
    current: () => current,
    revoke: () => {
      current = false;
    },
  };
}

function lastOf<T>(list: readonly T[]): T | undefined {
  return list[list.length - 1];
}

function chunks(count: number): Uint8Array {
  return new Uint8Array(1_280 * count).map((_, index) => index % 251);
}

function drain(
  service: AidenRemoteLiveVoiceService,
  who: AidenRemoteLiveVoiceAuthority,
  sessionId: string,
) {
  const subscription = service.subscribe(who, sessionId, () => {});
  return {
    take(): AidenRemoteLiveVoiceEvent[] {
      const { events } = subscription.pull();
      // Every event the relay emits must pass the phone-side wire parser.
      for (const event of events) parseAidenRemoteLiveVoiceEvent(JSON.parse(JSON.stringify(event)));
      return events;
    },
    pull: () => subscription.pull(),
  };
}

describe("AidenRemoteLiveVoiceService", () => {
  it("reports why Live is unavailable without opening a session", async () => {
    const off = harness({ enabled: () => false });
    assert.deepEqual(await off.service.status(), {
      available: false,
      reason: "disabled",
      message: "Aiden Live is turned off on your computer.",
    });
    const oauth = harness({ credential: async () => ({ reason: "google_oauth_unsupported" }) });
    const status = await oauth.service.status();
    assert.equal(status.available, false);
    assert.equal(status.available === false && status.reason, "google_oauth_unsupported");
    await assert.rejects(oauth.service.start(authority(), {}), { code: "capability_denied" });
    assert.equal(oauth.protocols.length, 0);
    const throwing = harness({
      credential: async () => {
        throw new Error("keychain locked");
      },
    });
    assert.deepEqual(await throwing.service.status(), {
      available: false,
      reason: "unavailable",
      message: "Live is unavailable on your computer right now.",
    });
  });

  it("starts a call only from an empty request and connects with the computer's own key", async () => {
    const h = harness();
    const who = authority();
    await assert.rejects(h.service.start(who, { model: "anything" }), { code: "invalid_request" });
    assert.equal(h.protocols.length, 0);
    const started = await h.service.start(who, {});
    assert.equal(started.input.sampleRate, 16_000);
    assert.equal(started.output.sampleRate, 24_000);
    assert.equal(started.input.maxBytesPerPost % 1_280, 0);
    await h.settle();
    assert.deepEqual(h.keys, ["local-test-key"]);
    assert.equal(h.protocols[0]!.started, true);
  });

  it("paces microphone audio and never feeds the provider faster than it allows", async () => {
    const h = harness();
    const who = authority();
    const { sessionId } = await h.service.start(who, {});
    await h.settle();
    for (let post = 0; post < 5; post += 1) h.service.sendAudio(who, sessionId, chunks(10));
    // A 2 s backlog keeps only its newest 240 ms.
    h.advance(1_000);
    const sent = h.protocols[0]!.audio;
    assert.ok(sent.length > 0 && sent.length <= 29, `sent ${sent.length} chunks in one second`);
    assert.ok(sent.every((chunk) => chunk.byteLength === 1_280));
    const bytesPerSecond = sent.reduce((sum, chunk) => sum + chunk.byteLength, 0);
    assert.ok(bytesPerSecond <= 38_400, `${bytesPerSecond} bytes in one second`);
    h.advance(2_000);
    assert.equal(
      h.protocols[0]!.audio.length,
      6,
      "only the newest 240 ms of a 2 s backlog reaches the provider",
    );

    // A phone flooding four times faster than real time still stays under the ceiling.
    for (let second = 0; second < 3; second += 1) {
      const before = h.protocols[0]!.audio.length;
      for (let slice = 0; slice < 10; slice += 1) {
        h.service.sendAudio(who, sessionId, chunks(10));
        h.advance(100);
      }
      const inSecond = h.protocols[0]!.audio.length - before;
      assert.ok(
        inSecond > 0 && inSecond <= 29,
        `sent ${inSecond} chunks in second ${second + 1} of a flood`,
      );
    }
  });

  it("keeps the provider close to live after audio held while connecting, even when the timer runs late", async () => {
    const h = harness();
    const who = authority();
    const { sessionId } = await h.service.start(who, {});
    await h.settle();
    let heard = 0;
    // Each chunk carries its place in the call in its first two bytes.
    const post = (count: number) => {
      const pcm = new Uint8Array(1_280 * count);
      for (let index = 0; index < count; index += 1) {
        pcm[index * 1_280] = heard & 0xff;
        pcm[index * 1_280 + 1] = heard >> 8;
        heard += 1;
      }
      h.service.sendAudio(who, sessionId, pcm);
    };
    // Two seconds the phone held while the call connected arrive at once.
    for (let burst = 0; burst < 5; burst += 1) post(10);
    // Then the phone talks live, four chunks every 160 ms, while the
    // computer's timer fires every 40 ms instead of every 36 ms.
    for (let step = 0; step < 25; step += 1) {
      post(4);
      h.advance(160, 40);
    }
    const last = lastOf(h.protocols[0]!.audio)!;
    const lag = heard - 1 - (last[0]! | (last[1]! << 8));
    assert.ok(lag <= 4, `the provider is ${lag} chunks behind the phone after four seconds`);
  });

  it("rejects audio that is not whole 40 ms chunks", async () => {
    const h = harness();
    const who = authority();
    const { sessionId } = await h.service.start(who, {});
    assert.throws(() => h.service.sendAudio(who, sessionId, new Uint8Array(1_000)), {
      code: "invalid_request",
    });
    assert.throws(() => h.service.sendAudio(who, sessionId, chunks(11)), {
      code: "invalid_request",
    });
    assert.throws(() => h.service.sendAudio(who, sessionId, new Uint8Array(0)), {
      code: "invalid_request",
    });
  });

  it("holds audio that arrives before the session opens until it is ready", async () => {
    let release!: () => void;
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    const protocols: FakeProtocol[] = [];
    const h = harness({
      createProtocol: ({ onEvent }) => {
        const protocol = new FakeProtocol(onEvent);
        protocol.startGate = gate;
        protocols.push(protocol);
        return protocol;
      },
    });
    const who = authority();
    const { sessionId } = await h.service.start(who, {});
    h.service.sendAudio(who, sessionId, chunks(2));
    h.advance(200);
    assert.equal(
      protocols[0]!.audio.length,
      0,
      "nothing is sent before the provider session opens",
    );
    release();
    await h.settle();
    h.advance(200);
    assert.equal(protocols[0]!.audio.length, 2);
  });

  it("reconciles caption fragments into numbered lines the phone can replace", async () => {
    const h = harness();
    const who = authority();
    const { sessionId } = await h.service.start(who, {});
    await h.settle();
    const events = drain(h.service, who, sessionId);
    const emit = h.protocols[0]!.emit;
    emit({ type: "ready" });
    emit({ type: "caption", direction: "input", final: false, text: "What's on" });
    emit({ type: "caption", direction: "input", final: true, text: "What's on my calendar" });
    emit({ type: "caption", direction: "input", final: true, text: "today?" });
    emit({ type: "caption", direction: "output", final: true, text: "You have" });
    emit({ type: "caption", direction: "output", final: true, text: "two meetings." });
    emit({ type: "turn", state: "turn_complete" });
    const captions = events.take().filter((event) => event.type === "caption");
    const finals = captions.filter((event) => event.final);
    assert.deepEqual(
      finals.map((event) => [event.line, event.role, event.text]),
      [
        [1, "user", "What's on my calendar today?"],
        [2, "model", "You have two meetings."],
      ],
    );
    assert.ok(
      captions.every((event, index) => index === 0 || event.line >= captions[index - 1]!.line),
      "lines only move forward",
    );
  });

  it("drops queued reply audio when the person speaks over it", async () => {
    const h = harness();
    const who = authority();
    const { sessionId } = await h.service.start(who, {});
    await h.settle();
    const emit = h.protocols[0]!.emit;
    emit({ type: "audio", pcm: new Uint8Array(4_800), sampleRate: 24_000 });
    emit({ type: "audio", pcm: new Uint8Array(4_800), sampleRate: 24_000 });
    emit({ type: "playback_flush" });
    const events = drain(h.service, who, sessionId).take();
    assert.deepEqual(
      events.map((event) => event.type),
      ["interrupted"],
    );
  });

  it("ends a phone's earlier call when it starts another", async () => {
    const h = harness();
    const who = authority();
    const first = await h.service.start(who, {});
    await h.settle();
    const firstEvents = drain(h.service, who, first.sessionId);
    const second = await h.service.start(who, {});
    assert.notEqual(first.sessionId, second.sessionId);
    assert.equal(h.protocols[0]!.stopped, "cancelled");
    assert.deepEqual(lastOf(firstEvents.take()), { type: "ended", reason: "replaced" });
    assert.equal(h.service.activeCount, 1);
    assert.throws(() => h.service.sendAudio(who, first.sessionId, chunks(1)), {
      code: "stream_gone",
    });
  });

  it("caps how many calls the computer holds at once", async () => {
    const h = harness({ maxSessions: 2 });
    await h.service.start(authority("a"), {});
    await h.service.start(authority("b"), {});
    await assert.rejects(h.service.start(authority("c"), {}), { code: "rate_limited" });
  });

  it("keeps one phone out of another phone's call", async () => {
    const h = harness();
    const owner = authority("owner");
    const other = authority("other");
    const { sessionId } = await h.service.start(owner, {});
    assert.throws(() => h.service.sendAudio(other, sessionId, chunks(1)), { code: "stream_gone" });
    assert.throws(() => h.service.subscribe(other, sessionId, () => {}), { code: "stream_gone" });
    h.service.stop(other, sessionId);
    assert.equal(h.service.activeCount, 1);
  });

  it("ends the call for revocation, idleness, the time limit and the host stopping", async () => {
    const revoked = harness();
    const who = authority();
    const call = await revoked.service.start(who, {});
    await revoked.settle();
    const events = drain(revoked.service, who, call.sessionId);
    revoked.protocols[0]!.emit({
      type: "caption",
      direction: "input",
      final: true,
      text: "private words",
    });
    who.revoke();
    revoked.advance(AIDEN_REMOTE_LIVE_VOICE_PACE_MS);
    // Nothing queued before the revocation reaches the revoked device; only the end does.
    assert.deepEqual(events.take(), [{ type: "ended", reason: "revoked" }]);
    assert.equal(revoked.service.activeCount, 0);
    assert.equal(revoked.protocols[0]!.stopped, "cancelled");

    const idle = harness({ idleMs: 5_000 });
    const quiet = authority();
    const idleCall = await idle.service.start(quiet, {});
    const idleEvents = drain(idle.service, quiet, idleCall.sessionId);
    idle.advance(5_100);
    assert.deepEqual(lastOf(idleEvents.take()), { type: "ended", reason: "idle" });

    const long = harness({ maxDurationMs: 10_000, idleMs: 60_000 });
    const talker = authority();
    const longCall = await long.service.start(talker, {});
    await long.settle();
    const longEvents = drain(long.service, talker, longCall.sessionId);
    for (let second = 0; second < 11; second += 1) {
      if (long.service.activeCount) long.service.sendAudio(talker, longCall.sessionId, chunks(1));
      long.advance(1_000);
    }
    assert.deepEqual(lastOf(longEvents.take()), { type: "ended", reason: "time_limit" });

    const restarting = harness();
    const caller = authority();
    const before = await restarting.service.start(caller, {});
    const beforeEvents = drain(restarting.service, caller, before.sessionId);
    restarting.service.endAll();
    assert.deepEqual(lastOf(beforeEvents.take()), { type: "ended", reason: "host_stopped" });
    const after = await restarting.service.start(caller, {});
    assert.notEqual(
      after.sessionId,
      before.sessionId,
      "a server restart ends calls but admits new ones",
    );

    const host = harness();
    const guest = authority();
    const hostCall = await host.service.start(guest, {});
    const hostEvents = drain(host.service, guest, hostCall.sessionId);
    host.service.close();
    assert.deepEqual(lastOf(hostEvents.take()), { type: "ended", reason: "host_stopped" });
    await assert.rejects(host.service.start(guest, {}), { code: "server_interrupted" });
  });

  it("ends running calls once Live is turned off or the key is removed on the computer", async () => {
    let enabled = true;
    const switched = harness({ enabled: () => enabled });
    const who = authority();
    const call = await switched.service.start(who, {});
    await switched.settle();
    const events = drain(switched.service, who, call.sessionId);
    enabled = false;
    await switched.service.recheckAvailability();
    assert.deepEqual(lastOf(events.take()), {
      type: "ended",
      reason: "host_stopped",
      message: "Aiden Live is turned off on your computer.",
    });
    assert.equal(switched.protocols[0]!.stopped, "cancelled");
    assert.throws(() => switched.service.sendAudio(who, call.sessionId, chunks(1)), {
      code: "stream_gone",
    });
    assert.throws(
      () =>
        switched.service.sendFrame(who, call.sessionId, new Uint8Array([0xff, 0xd8, 0xff, 0xd9])),
      { code: "stream_gone" },
    );

    // Without any Settings hook, the pacing timer notices a removed key within seconds.
    let credential: AidenRemoteLiveVoiceCredential = { apiKey: "local-test-key" };
    const keyed = harness({ credential: async () => credential, idleMs: 60_000 });
    const caller = authority();
    const keyedCall = await keyed.service.start(caller, {});
    await keyed.settle();
    const keyedEvents = drain(keyed.service, caller, keyedCall.sessionId);
    keyed.advance(6_000);
    await keyed.settle();
    assert.equal(keyed.service.activeCount, 1, "a call keeps going while the key is still there");
    credential = { reason: "missing_google_credential" };
    keyed.advance(6_000);
    await keyed.settle();
    assert.equal(keyed.service.activeCount, 0);
    assert.deepEqual(lastOf(keyedEvents.take()), {
      type: "ended",
      reason: "host_stopped",
      message: "Connect Google with an API key in Aiden Agent on your computer first.",
    });
  });

  it("finishes the event stream after the ended event and forgets the call", async () => {
    const h = harness();
    const who = authority();
    const { sessionId } = await h.service.start(who, {});
    const reader = drain(h.service, who, sessionId);
    h.service.stop(who, sessionId);
    const last = reader.pull();
    assert.deepEqual(last, { events: [{ type: "ended", reason: "user" }], end: true });
    assert.throws(() => h.service.subscribe(who, sessionId, () => {}), { code: "stream_gone" });
    h.service.stop(who, sessionId);
  });

  it("hands over the event stream to a newer reader", async () => {
    const h = harness();
    const who = authority();
    const { sessionId } = await h.service.start(who, {});
    let woken = 0;
    const first = h.service.subscribe(who, sessionId, () => {
      woken += 1;
    });
    const second = h.service.subscribe(who, sessionId, () => {});
    assert.equal(woken, 1, "the older reader is woken so it can finish");
    assert.deepEqual(first.pull(), { events: [], end: true });
    h.service.stop(who, sessionId);
    assert.deepEqual(second.pull().events, [{ type: "ended", reason: "user" }]);
  });

  it("reports a failed start with fixed text and never the provider's own words", async () => {
    const h = harness({
      createProtocol: () => {
        throw new Error("upstream said: key AIza-secret rejected");
      },
      describeStartError: () => "The Google API key on your computer is not valid for Live.",
    });
    const who = authority();
    const { sessionId } = await h.service.start(who, {});
    const reader = drain(h.service, who, sessionId);
    await h.settle();
    const ended = lastOf(reader.take());
    assert.deepEqual(ended, {
      type: "ended",
      reason: "failed",
      message: "The Google API key on your computer is not valid for Live.",
    });

    const failing = harness();
    const caller = authority();
    const call = await failing.service.start(caller, {});
    await failing.settle();
    const failingReader = drain(failing.service, caller, call.sessionId);
    failing.protocols[0]!.emit({
      type: "error",
      code: "transport_error",
      message: "socket text with secrets",
    } as GeminiLiveProtocolEvent);
    const failed = lastOf(failingReader.take());
    assert.equal(failed?.type, "ended");
    assert.ok(failed?.type === "ended" && !String(failed.message).includes("secrets"));
  });

  it("passes camera stills only as JPEG and only where the computer allows the camera", async () => {
    const h = harness();
    const who = authority();
    const { sessionId } = await h.service.start(who, {});
    await h.settle();
    assert.throws(() => h.service.sendFrame(who, sessionId, new Uint8Array([1, 2, 3, 4])), {
      code: "invalid_request",
    });
    h.service.sendFrame(who, sessionId, new Uint8Array([0xff, 0xd8, 0x00, 0xff, 0xd9]));
    assert.equal(h.protocols[0]!.frames.length, 1);
    const blind = harness({ camera: () => false });
    const viewer = authority();
    const blindCall = await blind.service.start(viewer, {});
    assert.equal(blindCall.camera, false);
    assert.throws(
      () =>
        blind.service.sendFrame(
          viewer,
          blindCall.sessionId,
          new Uint8Array([0xff, 0xd8, 0xff, 0xd9]),
        ),
      { code: "capability_denied" },
    );
  });
});
