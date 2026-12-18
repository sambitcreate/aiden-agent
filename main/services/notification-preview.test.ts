import assert from "node:assert/strict";
import test from "node:test";
import {
  NOTIFICATION_PREVIEW_MAX_SCAN_CHARS,
  fixedNotificationBody,
  formatNotificationBody,
  formatNotificationPayload,
  sanitizeNotificationTitle,
  type NotificationEventCategory,
} from "./notification-preview.js";

test("when previews are disabled, every event category emits only its fixed state phrase", () => {
  const expected: Record<NotificationEventCategory, string> = {
    needs_input: "Needs your input",
    error: "Stopped with an error",
    timed_out: "Timed out",
    scheduled_task: "New update in chat",
    bot_update: "New update in chat",
    goal_done: "New update in chat",
    goal_paused: "New update in chat",
  };
  for (const [category, phrase] of Object.entries(expected) as Array<
    [NotificationEventCategory, string]
  >) {
    assert.equal(fixedNotificationBody(category), phrase);
    const payload = formatNotificationPayload({
      title: "Ada",
      body: "Enter the 2FA code 491820 for your bank account immediately",
      category,
      previewsEnabled: false,
    });
    assert.equal(payload.title, "Ada");
    assert.equal(payload.body, phrase);
    assert.equal(payload.body.includes("491820"), false);
    assert.equal(payload.body.includes("bank"), false);
  }
});

test("when previews are enabled, strips Markdown syntax, fenced code markers, and links", () => {
  const raw = [
    "## **Q3 Summary**",
    "> Here is the _latest_ [report](https://private.example.com/secret?token=abc).",
    "```ts",
    "const my_var_name = `done`;",
    "```",
    "- Check ~~old~~ `new` items",
  ].join("\n");

  const body = formatNotificationBody(raw, "bot_update", true);
  assert.equal(body.includes("#"), false);
  assert.equal(body.includes("**"), false);
  assert.equal(body.includes("```"), false);
  assert.equal(body.includes("`"), false);
  assert.equal(body.includes("https://private.example.com"), false);
  assert.equal(body.includes("~~"), false);
  assert.equal(body.includes("\n"), false);
  assert.ok(body.includes("Q3 Summary"));
  assert.ok(body.includes("report"));
  assert.ok(body.includes("my_var_name"), "preserves snake_case identifiers");
});

test("strips bidirectional override and control characters from both title and body", () => {
  const bidi = "\u202Egnikoops\u202C \u2066Ada\u2069\u0007";
  const payload = formatNotificationPayload({
    title: bidi,
    body: "Status:\u202E\u200F OK\u0000\nNext line",
    category: "scheduled_task",
    previewsEnabled: true,
  });
  const hasBidiOrControl = (value: string) =>
    /[\u202A-\u202E\u2066-\u2069\u200E\u200F]/u.test(value) ||
    [...value].some((char) => char.charCodeAt(0) < 0x20);
  assert.equal(hasBidiOrControl(payload.title), false);
  assert.equal(hasBidiOrControl(payload.body), false);
  assert.equal(payload.body, "Status: OK Next line");
});

test("scrubs high-confidence credentials when previews are enabled", () => {
  const token = "ghp_1234567890abcdef1234567890abcdef1234";
  const payload = formatNotificationPayload({
    title: `Deploy ${token}`,
    body: `API_KEY=sk-proj-abcdefghijklmnopqrstuvwxyz123456 and \`Bearer ${token}\``,
    category: "scheduled_task",
    previewsEnabled: true,
  });
  assert.equal(payload.title.includes(token), false);
  assert.equal(payload.body.includes(token), false);
  assert.equal(payload.body.includes("sk-proj-abcdefghijklmnopqrstuvwxyz123456"), false);
  assert.ok(payload.body.includes("[REDACTED"));
});

test("clips long previews cleanly on a word boundary and enforces max length", () => {
  const text = `${"alpha ".repeat(30)}omega`;
  const body = formatNotificationBody(text, "bot_update", true, 60);
  assert.ok([...body].length <= 60);
  assert.ok(body.endsWith("…"));
  // Should end cleanly after "alpha", never splitting "alpha" mid-word.
  assert.ok(body.endsWith("alpha…"), `expected word boundary clip, got: ${body}`);
});

test("bounds scanning to 8 KB prefix so huge outputs finish immediately", () => {
  const huge = `${"word ".repeat(50)}${"z".repeat(200_000)}`;
  const start = performance.now();
  const body = formatNotificationBody(huge, "scheduled_task", true);
  const elapsedMs = performance.now() - start;
  assert.ok([...body].length <= 120);
  assert.ok(body.startsWith("word word"));
  assert.ok(NOTIFICATION_PREVIEW_MAX_SCAN_CHARS === 8192);
  assert.ok(elapsedMs < 500, `expected bounded linear time, took ${elapsedMs}ms`);
});

test("falls back to fixed phrase for empty body and fallback label for empty title", () => {
  const payload = formatNotificationPayload({
    title: "   \u202E  ",
    body: "   ``` \n ```  ",
    category: "error",
    previewsEnabled: true,
    titleFallback: "Scheduled task",
  });
  assert.equal(payload.title, "Scheduled task");
  assert.equal(payload.body, "Stopped with an error");
  assert.equal(sanitizeNotificationTitle("", "Your Bot"), "Your Bot");
});
