import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { renderToStaticMarkup } from "react-dom/server";
import { composerFloatingRowOffsets, TodoPanel, todoPanelHasVisibleChrome } from "./todo-panel.js";
import { ScrollArea } from "./ui-scroll-area.js";

const source = readFileSync(new URL("./todo-panel.tsx", import.meta.url), "utf8");

test("storage-disabled tracking stays hidden because it requires no user action", () => {
  const html = renderToStaticMarkup(
    <TodoPanel
      snapshot={{
        version: 1,
        chatId: "chat",
        availability: "unavailable",
        unavailableReason: "storage_not_enabled",
        tasks: [],
      }}
    />,
  );
  assert.equal(html, "");
  assert.doesNotMatch(source, /Task tracking not enabled|cannot save or update a task list here/u);
});
const uiSource = readFileSync(new URL("./ui-scroll-area.tsx", import.meta.url), "utf8");

test("visible chrome and scroll clearance share the complete snapshot state matrix", () => {
  const unavailable = (unavailableReason?: "storage_not_enabled" | "invalid_snapshot") => ({
    version: 1 as const,
    chatId: "chat",
    availability: "unavailable" as const,
    ...(unavailableReason ? { unavailableReason } : {}),
    tasks: [],
  });
  const ready = (status?: "pending" | "in_progress" | "completed" | "deleted") => ({
    version: 1 as const,
    chatId: "chat",
    availability: "ready" as const,
    tasks: status ? [{ id: 1, subject: "Checkpoint", status }] : [],
  });

  assert.equal(todoPanelHasVisibleChrome(null), false);
  assert.equal(todoPanelHasVisibleChrome(unavailable("storage_not_enabled")), false);
  assert.equal(todoPanelHasVisibleChrome(unavailable("invalid_snapshot")), true);
  assert.equal(todoPanelHasVisibleChrome(unavailable()), true);
  assert.equal(todoPanelHasVisibleChrome(ready()), false);
  assert.equal(todoPanelHasVisibleChrome(ready("deleted")), false);
  assert.equal(todoPanelHasVisibleChrome(ready("completed")), false);
  assert.equal(todoPanelHasVisibleChrome(ready("pending")), true);
  assert.equal(todoPanelHasVisibleChrome(ready("in_progress")), true);
  assert.deepEqual(composerFloatingRowOffsets(false), {
    scrollToBottomButtonOffset: 0,
    scrollContentBottomOffset: 0,
  });
  const offsets = composerFloatingRowOffsets(true);
  // The last transcript row clears the floating row, and the jump button sits above it.
  assert.ok(offsets.scrollContentBottomOffset > offsets.scrollToBottomButtonOffset);
  assert.ok(offsets.scrollToBottomButtonOffset > 0);
  // A row that wraps onto a second line pushes the transcript up by the extra height.
  const wrapped = composerFloatingRowOffsets(true, 80);
  assert.ok(wrapped.scrollContentBottomOffset > 80);
  assert.ok(wrapped.scrollToBottomButtonOffset > offsets.scrollToBottomButtonOffset);
  // A measurement before layout (zero) still clears one line.
  assert.deepEqual(composerFloatingRowOffsets(true, 0), offsets);
  const html = renderToStaticMarkup(
    <ScrollArea {...offsets} footer={<div>Composer</div>}>
      <div>Last transcript row</div>
    </ScrollArea>,
  );
  assert.match(html, new RegExp(`padding-bottom:${offsets.scrollContentBottomOffset}px`, "u"));
  assert.match(html, /Last transcript row/u);
  assert.match(html, /Composer/u);
});

test("renders a floating elevated progress chip without an inline expanding panel", () => {
  const html = renderToStaticMarkup(
    <TodoPanel
      snapshot={{
        version: 1,
        chatId: "chat-1",
        availability: "ready",
        tasks: [
          { id: 1, subject: "Research", status: "completed" },
          { id: 2, subject: "Implement", status: "in_progress", activeForm: "Writing code" },
          { id: 3, subject: "Verify", status: "pending", blockedBy: [2] },
        ],
      }}
    />,
  );
  assert.match(html, /Step 2 \/ 3/u);
  assert.match(html, /Writing code/u);
  assert.match(html, /bottom-full/u);
  assert.match(html, /shadow-popover/u);
  assert.match(html, /Focus or hover for full details/u);
  assert.doesNotMatch(html, /<details/u);
  assert.match(html, /role="status"/u);
  assert.match(html, /aria-live="polite"/u);
  assert.match(html, /aria-atomic="true"/u);
  assert.match(html, /Task progress: 1 of 3 completed\. In progress: Writing code\./u);
  assert.match(source, /<HoverCard openDelay=\{160\} closeDelay=\{120\}>/u);
  assert.match(source, /<HoverCardContent[\s\S]*side="top"/u);
  assert.match(source, /if \(!didPinOnOpen\.current\)/u);
  assert.match(source, /shouldPinAfterContentGrowth\(followLatest\.current\)/u);
  assert.match(source, /addEventListener\("scroll"/u);
  assert.match(source, /\[taskFollowKey\]/u);
  assert.match(source, /function TrackedTaskList\(/u);
  assert.doesNotMatch(source, /hover:-translate|focus-visible:-translate/u);
  assert.match(source, /Blocked by\{" "\}/u);
  assert.match(source, /max-h-\[min\(26rem,55vh\)\]/u);
  assert.match(source, /taskStatusText\(task, dependencyIds\)/u);
  assert.doesNotMatch(source, />Task progress<|complete<\/span>/u);
  assert.match(uiSource, /footerHeight \+ 12 \+ Math\.max\(0, scrollToBottomButtonOffset\)/u);
});

test("bounds the polite progress announcement even for maximum-length task copy", () => {
  const html = renderToStaticMarkup(
    <TodoPanel
      snapshot={{
        version: 1,
        chatId: "chat-1",
        availability: "ready",
        tasks: [
          {
            id: 1,
            subject: "S".repeat(480),
            status: "in_progress",
            activeForm: "A".repeat(320),
          },
        ],
      }}
    />,
  );
  const announcement = html.match(/role="status"[^>]*>([^<]+)</u)?.[1] ?? "";
  assert.equal(Array.from(announcement).length, 360);
  assert.match(announcement, /…$/u);
});

test("hides empty and fully completed plans while preserving completion announcement", () => {
  assert.equal(
    renderToStaticMarkup(
      <TodoPanel snapshot={{ version: 1, chatId: "chat-1", availability: "ready", tasks: [] }} />,
    ),
    "",
  );
  const completed = renderToStaticMarkup(
    <TodoPanel
      snapshot={{
        version: 1,
        chatId: "chat-1",
        availability: "ready",
        tasks: [{ id: 1, subject: "Done", status: "completed" }],
      }}
    />,
  );
  assert.doesNotMatch(completed, /<button/u);
  assert.match(completed, /All tasks complete/u);
});

test("fail-closed state uses a floating warning chip instead of reserving chat height", () => {
  const unavailable = renderToStaticMarkup(
    <TodoPanel
      snapshot={{ version: 1, chatId: "chat-1", availability: "unavailable", tasks: [] }}
    />,
  );
  assert.match(unavailable, /Tasks unavailable/u);
  assert.match(source, /could not verify this chat’s private task state/u);
  assert.match(source, /absolute inset-x-0 bottom-full/u);
  assert.match(unavailable, /role="status"/u);
  assert.match(unavailable, /aria-live="polite"/u);
});

test("freezes in-progress activity mark when the chat is idle", () => {
  const snapshot = {
    version: 1 as const,
    chatId: "chat-1",
    availability: "ready" as const,
    tasks: [{ id: 1, subject: "Audit GPU", status: "in_progress" as const }],
  };
  const idleHtml = renderToStaticMarkup(<TodoPanel snapshot={snapshot} active={false} />);
  const activeHtml = renderToStaticMarkup(<TodoPanel snapshot={snapshot} active={true} />);
  assert.match(idleHtml, /data-aiden-mark="quad-shuffle"[^>]*data-paused=""/u);
  assert.doesNotMatch(activeHtml, /data-paused/u);
});
