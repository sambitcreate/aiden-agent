import assert from "node:assert/strict";
import test from "node:test";
import { McpOAuthCancelledError, McpOAuthOperationGate } from "./mcp-oauth-operation.js";

test("background OAuth cannot mutate PKCE while interactive authorization owns the server", () => {
  const gate = new McpOAuthOperationGate();
  const background = gate.snapshot("linear");
  const operation = gate.begin("linear");
  assert.throws(() => gate.assertMutationAllowed("linear", background), /in progress/);
  assert.doesNotThrow(() => gate.assertMutationAllowed("linear", operation));
  assert.doesNotThrow(() => gate.assertMutationAllowed("notion", gate.snapshot("notion")));
  gate.end(operation);
  assert.doesNotThrow(() => gate.assertMutationAllowed("linear", gate.snapshot("linear")));
});

test("concurrent interactive authorizations for the same server are tracked together and claimCommit settles siblings", () => {
  const gate = new McpOAuthOperationGate();
  const background = gate.snapshot("linear");
  const first = gate.begin("linear");
  const second = gate.begin("linear");
  assert.equal(gate.isCurrent(first), true);
  assert.equal(gate.isCurrent(second), true);
  assert.equal(gate.isCurrent(background), false);

  // One attempt claims commit: siblings are aborted and can no longer mutate.
  assert.equal(gate.claimCommit(second), true);
  assert.equal(gate.isCurrent(second), true);
  assert.equal(first.signal.aborted, true);
  assert.ok(first.signal.reason instanceof McpOAuthCancelledError);
  assert.equal(first.signal.reason.completedElsewhere, true);
  assert.equal(gate.isCurrent(first), false);
  assert.equal(gate.claimCommit(first), false);
  assert.throws(() => gate.assertMutationAllowed("linear", first), /in progress/u);

  // Sibling cleanup must not end the committing attempt.
  gate.end(first);
  assert.equal(gate.isCurrent(second), true);
  gate.end(second);
  assert.equal(gate.isCurrent(gate.snapshot("linear")), true);
});

test("cleanup invalidates every concurrent attempt without letting their end clear a newer flow", () => {
  const gate = new McpOAuthOperationGate();
  const first = gate.begin("linear");
  const second = gate.begin("linear");
  gate.invalidate("linear");
  assert.equal(first.signal.aborted, true);
  assert.equal(second.signal.aborted, true);
  assert.equal(gate.isCurrent(first), false);
  assert.equal(gate.isCurrent(second), false);
  assert.throws(() => gate.assertMutationAllowed("linear", first), /in progress/);

  const current = gate.begin("linear");
  gate.end(first);
  gate.end(second);
  assert.equal(gate.isCurrent(current), true);
  gate.end(current);
});

test("cleanup permanently invalidates a background refresh generation", () => {
  const gate = new McpOAuthOperationGate();
  const background = gate.snapshot("linear");
  assert.doesNotThrow(() => gate.assertMutationAllowed("linear", background));
  gate.invalidate("linear");
  assert.throws(() => gate.assertMutationAllowed("linear", background), /in progress/);
  assert.doesNotThrow(() => gate.assertMutationAllowed("linear", gate.snapshot("linear")));
});

test("cleanup suspension blocks new OAuth operations and every stale writer until release", () => {
  const gate = new McpOAuthOperationGate();
  const background = gate.snapshot("linear");
  const release = gate.suspend("linear");
  assert.throws(() => gate.begin("linear"), /being updated/u);
  assert.throws(() => gate.assertMutationAllowed("linear", background), /in progress/u);
  const duringCleanup = gate.snapshot("linear");
  assert.equal(gate.isCurrent(duringCleanup), false);
  release();
  assert.equal(gate.isCurrent(duringCleanup), false);
  const next = gate.begin("linear");
  assert.equal(gate.isCurrent(next), true);
});

test("cancelling a waiting sign-in aborts every active attempt as cancelled and lets new sign-ins start at once", () => {
  const gate = new McpOAuthOperationGate();
  assert.equal(gate.cancel("linear"), false);
  const first = gate.begin("linear");
  const second = gate.begin("linear");
  assert.equal(gate.cancel("linear"), true);
  assert.equal(first.signal.aborted, true);
  assert.equal(second.signal.aborted, true);
  assert.ok(first.signal.reason instanceof McpOAuthCancelledError);
  assert.ok(second.signal.reason instanceof McpOAuthCancelledError);
  assert.equal(first.signal.reason.completedElsewhere, false);
  assert.equal(second.signal.reason.completedElsewhere, false);
  assert.equal(gate.isCurrent(first), false);
  assert.equal(gate.isCurrent(second), false);
  // Cancelled flows' cleanup must not end their replacement.
  const retryA = gate.begin("linear");
  const retryB = gate.begin("linear");
  gate.end(first);
  gate.end(second);
  assert.equal(gate.isCurrent(retryA), true);
  assert.equal(gate.isCurrent(retryB), true);
  gate.end(retryA);
  assert.equal(gate.isCurrent(retryB), true);
  gate.end(retryB);
});
