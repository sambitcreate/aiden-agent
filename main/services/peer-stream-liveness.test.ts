import assert from "node:assert/strict";
import test from "node:test";
import { AIDEN_REMOTE_SSE_HEARTBEAT_MS } from "./aiden-remote-protocol.js";
import {
  PEER_STREAM_LIVENESS_LAN_MS,
  PEER_STREAM_LIVENESS_TAILSCALE_MS,
  PeerStreamLiveness,
  peerStreamLivenessGraceMs,
} from "./peer-stream-liveness.js";
import { FakeTimers } from "./peer-timers-test-support.js";

test("peerStreamLivenessGraceMs covers at least one full heartbeat interval on every route", () => {
  assert.equal(PEER_STREAM_LIVENESS_LAN_MS, AIDEN_REMOTE_SSE_HEARTBEAT_MS + 5_000);
  assert.equal(PEER_STREAM_LIVENESS_TAILSCALE_MS, AIDEN_REMOTE_SSE_HEARTBEAT_MS * 2);
  assert.ok(PEER_STREAM_LIVENESS_LAN_MS > AIDEN_REMOTE_SSE_HEARTBEAT_MS);
  assert.ok(PEER_STREAM_LIVENESS_TAILSCALE_MS > AIDEN_REMOTE_SSE_HEARTBEAT_MS);
  assert.equal(peerStreamLivenessGraceMs("lan"), PEER_STREAM_LIVENESS_LAN_MS);
  assert.equal(peerStreamLivenessGraceMs(undefined), PEER_STREAM_LIVENESS_LAN_MS);
  assert.equal(peerStreamLivenessGraceMs("tailscale"), PEER_STREAM_LIVENESS_TAILSCALE_MS);
});

test("PeerStreamLiveness recycles only silent streams after the grace window", () => {
  const timers = new FakeTimers(1_000);
  const liveness = new PeerStreamLiveness(timers);
  const recycled: string[] = [];

  const silent = liveness.register("host_a", () => recycled.push("silent"));
  const active = liveness.register("host_a", () => recycled.push("active"));
  const otherHost = liveness.register("host_b", () => recycled.push("otherHost"));

  // Prior activity before the wake check does not exempt a stream that goes silent during grace.
  silent.recordActivity();
  assert.equal(silent.activityCount, 1);

  liveness.checkHost("host_a", 1_000);
  timers.advance(400);
  active.recordActivity();
  timers.advance(599);
  assert.deepEqual(recycled, [], "does not recycle before grace window elapses");

  timers.advance(1);
  assert.deepEqual(recycled, ["silent"]);

  silent.unregister();
  active.unregister();
  otherHost.unregister();
  liveness.close();
});

test("PeerStreamLiveness respects unregister, cancelHost, shouldRecycle, and coalescing", () => {
  const timers = new FakeTimers(5_000);
  const liveness = new PeerStreamLiveness(timers);
  const recycled: string[] = [];

  const unregistered = liveness.register("host_a", () => recycled.push("unregistered"));
  const kept = liveness.register("host_a", () => recycled.push("kept"));

  liveness.checkHost("host_a", 500);
  unregistered.unregister();
  liveness.cancelHost("host_a");
  timers.advance(500);
  assert.deepEqual(recycled, []);

  // Re-scheduling checkHost replaces any previous timer and honors shouldRecycle.
  let allow = false;
  liveness.checkHost("host_a", 500, { shouldRecycle: () => allow });
  liveness.checkHost("host_a", 2_500, { shouldRecycle: () => allow });
  timers.advance(500);
  assert.deepEqual(recycled, []);
  timers.advance(2_000);
  assert.deepEqual(recycled, []);

  allow = true;
  liveness.checkHost("host_a", 500, { shouldRecycle: () => allow });
  timers.advance(500);
  assert.deepEqual(recycled, ["kept"]);

  kept.unregister();
  liveness.close();
});
