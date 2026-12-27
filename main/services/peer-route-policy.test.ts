import assert from "node:assert/strict";
import test from "node:test";
import {
  PEER_ROUTE_CHECK_FLOOR_MS,
  PEER_ROUTE_CHECK_INITIAL_MS,
  PEER_ROUTE_CHECK_MAX_MS,
  PEER_ROUTE_SWITCH_COOLDOWN_MS,
  PeerRoutePolicy,
} from "./peer-route-policy.js";

test("PeerRoutePolicy backs off unreachable LAN checks from 60 s to 30 min and resets on wake", () => {
  const policy = new PeerRoutePolicy();
  const now = 1_000_000;

  assert.equal(policy.nextCheckDelayMs("host_a", now), PEER_ROUTE_CHECK_INITIAL_MS);
  assert.equal(policy.nextCheckDelayMs("host_a", now), 60_000);

  const expected = [120_000, 240_000, 480_000, 960_000, PEER_ROUTE_CHECK_MAX_MS, 1_800_000];
  for (const delay of expected) {
    policy.recordUnreachable("host_a");
    assert.equal(policy.nextCheckDelayMs("host_a", now), delay);
  }

  policy.resetBackoff("host_a");
  assert.equal(policy.nextCheckDelayMs("host_a", now), 60_000);
});

test("PeerRoutePolicy enforces a 5-minute cooldown when a LAN switch falls back to Tailscale", () => {
  const policy = new PeerRoutePolicy();
  let now = 2_000_000;

  policy.recordSwitchAttempt("host_a");
  policy.recordConnectedRoute("host_a", "tailscale", now);

  assert.equal(policy.isCoolingDown("host_a", now), true);
  assert.equal(policy.canCheck("host_a", now), false);
  assert.equal(policy.canProbe("host_a", now), false);
  assert.equal(policy.nextCheckDelayMs("host_a", now), PEER_ROUTE_SWITCH_COOLDOWN_MS);
  assert.equal(policy.nextCheckDelayMs("host_a", now), 300_000);

  // Wake backoff reset does not bypass an active failed-switch cooldown.
  policy.resetBackoff("host_a");
  assert.equal(policy.canCheck("host_a", now + 60_000), false);
  assert.equal(policy.nextCheckDelayMs("host_a", now + 60_000), 240_000);

  now += PEER_ROUTE_SWITCH_COOLDOWN_MS - 1;
  assert.equal(policy.canCheck("host_a", now), false);
  assert.equal(policy.canProbe("host_a", now), false);

  now += 1;
  assert.equal(policy.isCoolingDown("host_a", now), false);
  assert.equal(policy.canCheck("host_a", now), true);
  assert.equal(policy.canProbe("host_a", now), true);
  assert.equal(policy.nextCheckDelayMs("host_a", now), PEER_ROUTE_CHECK_INITIAL_MS);
});

test("PeerRoutePolicy clears cooldown on successful LAN connect and enforces 30 s registry probe floor", () => {
  const policy = new PeerRoutePolicy();
  let now = 3_000_000;

  policy.recordConnectedRoute("host_a", "tailscale", now);
  assert.equal(policy.canProbe("host_a", now), false);
  assert.equal(policy.canProbe("host_a", now + PEER_ROUTE_CHECK_FLOOR_MS - 1), false);
  assert.equal(policy.canProbe("host_a", now + PEER_ROUTE_CHECK_FLOOR_MS), true);

  now += PEER_ROUTE_CHECK_FLOOR_MS;
  policy.recordProbeStart("host_a", now);
  assert.equal(policy.canProbe("host_a", now + 1_000), false);

  policy.recordSwitchAttempt("host_a");
  policy.recordConnectedRoute("host_a", "lan", now + 1_000);
  assert.equal(policy.isCoolingDown("host_a", now + 1_000), false);
  assert.equal(policy.nextCheckDelayMs("host_a", now + 1_000), PEER_ROUTE_CHECK_INITIAL_MS);
});

test("PeerRoutePolicy jitters backoff without shortening an active failed-switch cooldown", () => {
  const policy = new PeerRoutePolicy();
  let now = 4_000_000;

  policy.recordUnreachable("host_a");
  assert.equal(
    policy.nextCheckDelayMs("host_a", now, (ms) => ms * 2),
    240_000,
    "jitter applies to the unreachable backoff",
  );

  policy.recordSwitchAttempt("host_a");
  policy.recordConnectedRoute("host_a", "tailscale", now);
  assert.equal(
    policy.nextCheckDelayMs("host_a", now, () => 1),
    PEER_ROUTE_SWITCH_COOLDOWN_MS,
    "jitter never shortens the 5-minute cooldown",
  );
  now += PEER_ROUTE_SWITCH_COOLDOWN_MS;
  assert.equal(
    policy.nextCheckDelayMs("host_a", now, (ms) => ms * 2),
    120_000,
  );
});
