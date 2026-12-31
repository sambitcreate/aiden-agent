import assert from "node:assert/strict";
import test from "node:test";
import { parseAnthropicThinkingSelection } from "./anthropic-provider.js";

test("accepts only exact model-supported Claude effort selections", () => {
  assert.deepEqual(parseAnthropicThinkingSelection("claude-opus-4-8", "max"), {
    modelId: "claude-opus-4-8",
    level: "max",
  });
  assert.throws(
    () => parseAnthropicThinkingSelection("claude-opus-4-6", "xhigh"),
    /not supported/u,
  );
  assert.throws(
    () => parseAnthropicThinkingSelection("unknown-model", "high"),
    /does not support/u,
  );
  assert.deepEqual(
    parseAnthropicThinkingSelection("claude-future-remote", "xhigh", (modelId) =>
      modelId === "claude-future-remote"
        ? { reasoning: true, thinkingLevelMap: { xhigh: "xhigh", max: "max" } }
        : undefined,
    ),
    { modelId: "claude-future-remote", level: "xhigh" },
  );
});
