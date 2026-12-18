import assert from "node:assert/strict";
import { describe, test } from "node:test";
import { paletteResult } from "./command-palette-results";
import { rankChatPaletteResults, type ChatPaletteRow } from "./command-palette-chat-search";

function row(
  id: string,
  title: string,
  workspaceId: string,
  workspaceName: string,
  updatedAt: number,
): ChatPaletteRow {
  return {
    chat: { id, title, workspaceId, createdAt: updatedAt, updatedAt },
    workspaceName,
    result: paletteResult(`chat:${id}`, title, workspaceName ? [workspaceName] : []),
  };
}

describe("rankChatPaletteResults", () => {
  test("ranks active-workspace chats ahead of other workspaces when query scores tie", () => {
    const rows = [
      row("other-newer", "Deploy checklist", "ws-other", "Backend", 200),
      row("active-older", "Deploy checklist", "ws-active", "Frontend", 100),
    ];

    const emptyQuery = rankChatPaletteResults(rows, "", "ws-active");
    assert.deepEqual(
      emptyQuery.map((item) => item.chat.id),
      ["active-older", "other-newer"],
    );

    const tiedQuery = rankChatPaletteResults(rows, "deploy", "ws-active");
    assert.deepEqual(
      tiedQuery.map((item) => item.chat.id),
      ["active-older", "other-newer"],
    );
  });

  test("still ranks stronger title matches ahead of weaker active-workspace matches", () => {
    const rows = [
      row("active-contains", "Notes about deploy", "ws-active", "Frontend", 200),
      row("other-prefix", "Deploy checklist", "ws-other", "Backend", 100),
    ];

    const matched = rankChatPaletteResults(rows, "deploy", "ws-active");
    assert.deepEqual(
      matched.map((item) => item.chat.id),
      ["other-prefix", "active-contains"],
    );
  });

  test("matches by workspace display name and combined workspace + title words", () => {
    const rows = [
      row("c1", "Release plan", "ws-1", "Frontend", 100),
      row("c2", "Release plan", "ws-2", "Payments", 200),
    ];

    assert.deepEqual(
      rankChatPaletteResults(rows, "payments", "ws-1").map((item) => item.chat.id),
      ["c2"],
    );
    assert.deepEqual(
      rankChatPaletteResults(rows, "payments release", "ws-1").map((item) => item.chat.id),
      ["c2"],
    );
  });

  test("matches exact and prefix chat IDs without matching mid-string substrings", () => {
    const rows = [
      row("chat-9f8e7d", "Weekly review", "ws-1", "Frontend", 100),
      row("c11", "Trip planning", "ws-2", "Backend", 200),
    ];

    assert.deepEqual(
      rankChatPaletteResults(rows, "chat-9f8e7d", "ws-1").map((item) => item.chat.id),
      ["chat-9f8e7d"],
    );
    assert.deepEqual(
      rankChatPaletteResults(rows, "chat-9f", "ws-1").map((item) => item.chat.id),
      ["chat-9f8e7d"],
    );
    // "11" is a suffix/substring of "c11", not a prefix, so it must not match.
    assert.deepEqual(rankChatPaletteResults(rows, "11", "ws-1"), []);
  });

  test("a short query does not match an ID prefix over a title match", () => {
    const rows = [
      row("de-1234", "Weekly review", "ws-1", "Frontend", 200),
      row("other", "Deploy checklist", "ws-2", "Backend", 100),
    ];

    assert.deepEqual(
      rankChatPaletteResults(rows, "de", "ws-1").map((item) => item.chat.id),
      ["other"],
    );
    // Four-character ID prefixes still find the chat, below equal title matches.
    assert.deepEqual(
      rankChatPaletteResults(rows, "de-1", "ws-1").map((item) => item.chat.id),
      ["de-1234"],
    );
  });

  test("matches pasted aiden://chat/<id> deep links immediately", () => {
    const rows = [
      row("chat-alpha", "Alpha", "ws-1", "Frontend", 100),
      row("chat-beta", "Beta", "ws-2", "Backend", 200),
    ];

    const matched = rankChatPaletteResults(rows, "  aiden://chat/chat-beta  ", "ws-1");
    assert.deepEqual(
      matched.map((item) => item.chat.id),
      ["chat-beta"],
    );
  });
});
