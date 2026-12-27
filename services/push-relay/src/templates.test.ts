import assert from "node:assert/strict";
import test from "node:test";
import { ALERT_TEMPLATES } from "./templates.js";

test("every non-live kind has a template whose body is exact fixed copy", () => {
  assert.deepEqual(ALERT_TEMPLATES, {
    approval: { title: "Aiden", body: "Needs your approval" },
    question: { title: "Aiden", body: "Has a question for you" },
    completed: { title: "Aiden", body: "Response complete" },
    failed: { title: "Aiden", body: "Response failed" },
    bot_needs_you: { title: "Aiden", body: "A Bot needs you" },
    bot_handoff: { title: "Aiden", body: "A Bot needs you" },
    scheduled_run: { title: "Aiden", body: "Scheduled task finished" },
    test: { title: "Aiden", body: "Test notification" },
  });
});
