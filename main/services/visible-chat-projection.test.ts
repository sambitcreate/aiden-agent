import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { test } from "node:test";
import {
  chatMetaForRenderer,
  chatTurnSettlementForRenderer,
  messageForRenderer,
  searchChatMessages,
} from "./visible-chat-projection.js";
import type { Chat, ChatMessage } from "./types.js";

const VALID_SHA256 = "a".repeat(64);

function referenceFoldSearchText(original: string): string {
  let ascii = true;
  for (let at = 0; at < original.length; at += 1) {
    if (original.charCodeAt(at) > 0x7f) {
      ascii = false;
      break;
    }
  }
  if (ascii) return original.toLowerCase();
  let folded = "";
  for (let at = 0; at < original.length; ) {
    const ch = String.fromCodePoint(original.codePointAt(at)!);
    const lower = ch.toLocaleLowerCase();
    folded += lower === "ς" ? "σ" : lower;
    at += ch.length;
  }
  return folded;
}

function referenceVisibleAssistantText(content: string): string {
  const stripInline = (segment: string): string => {
    const parts = segment.split(/(`+[^`]*?`+)/gu);
    for (let i = 0; i < parts.length; i++) {
      const part = parts[i]!;
      if (part.startsWith("`") && part.endsWith("`")) {
        parts[i] = part.replace(/^`+|`+$/gu, "");
        continue;
      }
      let text = part;
      text = text.replace(/!\[[^\]]*\]\([^)\n]*\)/gu, " ");
      text = text.replace(/\[([^\]]+)\]\([^)\n]*\)/gu, "$1");
      text = text.replace(/^[ \t]*(?:#{1,6}[ \t]+|>[ \t]?|[-*+][ \t]+|\d+\.[ \t]+)/gmu, "");
      text = text.replace(/\*\*|__|~~/gu, "");
      text = text.replace(/(^|[\s([{"'])\*(?=\S)/gmu, "$1");
      text = text.replace(/(?<=\S)\*(?=$|[\s)\]}"'.,!?;:])/gmu, "");
      text = text.replace(/(^|[\s([{"'])_(?=\S)/gmu, "$1");
      text = text.replace(/(?<=\S)_(?=$|[\s)\]}"'.,!?;:])/gmu, "");
      parts[i] = text;
    }
    return parts.join("");
  };

  const lines = content.split("\n");
  const out: string[] = [];
  let inFence = false;
  let fenceChar = "";
  let fenceLen = 0;
  let proseBuffer: string[] = [];
  const flushProse = () => {
    if (proseBuffer.length === 0) return;
    out.push(stripInline(proseBuffer.join("\n")));
    proseBuffer = [];
  };
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i]!;
    const fenceMatch = /^[ \t]{0,3}(`{3,}|~{3,})/u.exec(line);
    if (!inFence && fenceMatch) {
      flushProse();
      inFence = true;
      fenceChar = fenceMatch[1]![0]!;
      fenceLen = fenceMatch[1]!.length;
      continue;
    }
    if (inFence) {
      const trimmed = line.trim();
      if (
        trimmed.length >= fenceLen &&
        trimmed.startsWith(fenceChar.repeat(fenceLen)) &&
        trimmed.split("").every((ch) => ch === fenceChar)
      ) {
        inFence = false;
        continue;
      }
      out.push(line);
      continue;
    }
    proseBuffer.push(line);
  }
  flushProse();
  return out.join("\n");
}

function referenceSearchChatMessages(chat: Chat, query: string) {
  const needle = referenceFoldSearchText(query);
  if (!needle.trim()) return { totalMatches: 0, truncated: false, matches: [] };
  const matches: Array<{ messageId: string; messageIndex: number; matchIndexInMessage: number }> =
    [];
  for (let messageIndex = 0; messageIndex < chat.messages.length; messageIndex++) {
    const message = chat.messages[messageIndex]!;
    if (message.role !== "user" && message.role !== "assistant") continue;
    if (!message.content) continue;
    const searchable =
      message.role === "assistant"
        ? referenceVisibleAssistantText(message.content)
        : message.content;
    const contentFolded = referenceFoldSearchText(searchable);
    let matchIndexInMessage = 0;
    for (
      let at = contentFolded.indexOf(needle);
      at >= 0;
      at = contentFolded.indexOf(needle, at + needle.length)
    ) {
      matches.push({ messageId: message.id, messageIndex, matchIndexInMessage });
      matchIndexInMessage += 1;
    }
  }
  return { totalMatches: matches.length, truncated: false, matches };
}

test("messageForRenderer strips private pi protocol and projects stored image URLs", () => {
  const message: ChatMessage = {
    id: "assistant-1",
    role: "assistant",
    content: "Rendered image",
    createdAt: 2_000,
    model: "gpt-4.1",
    pi: {
      role: "assistant",
      content: [{ type: "text", text: "secret raw pi" }],
      api: "openai-responses",
      provider: "openai",
      model: "gpt-4.1",
      usage: {
        input: 10,
        output: 20,
        cacheRead: 0,
        cacheWrite: 0,
        totalTokens: 30,
        cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0 },
      },
      stopReason: "stop",
      timestamp: 2_000,
    },
    attachments: [
      {
        id: "img-1",
        name: "chart.png",
        mimeType: "image/png",
        kind: "image",
        size: 128,
        sha256: VALID_SHA256,
        data: "AAAA",
      },
    ],
  };

  const projected = messageForRenderer("chat-123", message);
  assert.equal("pi" in projected, false);
  assert.equal(projected.id, "assistant-1");
  assert.equal(projected.content, "Rendered image");
  assert.equal(projected.attachments?.length, 1);
  assert.equal(projected.attachments?.[0]?.data, undefined);
  assert.equal(projected.attachments?.[0]?.sha256, VALID_SHA256);
  assert.match(projected.attachments?.[0]?.url ?? "", /^aiden-attachment:/u);
});

test("chatTurnSettlementForRenderer produces constant-size delta without full message history", () => {
  const persistedAssistant: ChatMessage = {
    id: "assistant-2",
    role: "assistant",
    content: "Latest answer",
    createdAt: 3_000,
    model: "gpt-4.1",
  };
  const chat: Chat = {
    id: "chat-delta",
    title: "Long conversation",
    workspaceId: "ws-1",
    providerId: "openai",
    model: "gpt-4.1",
    createdAt: 1_000,
    updatedAt: 3_000,
    messages: [
      { id: "user-1", role: "user", content: "First", createdAt: 1_000 },
      { id: "assistant-1", role: "assistant", content: "First reply", createdAt: 1_500 },
      { id: "user-2", role: "user", content: "Second", createdAt: 2_000 },
      persistedAssistant,
    ],
  };

  const meta = chatMetaForRenderer(chat);
  assert.equal("summaryRevision" in meta, false);
  assert.equal(meta.lastAssistantMessageId, "assistant-2");
  assert.equal(meta.lastAssistantSequence, 3);
  assert.equal(meta.lastAssistantAt, 3_000);

  const settlement = chatTurnSettlementForRenderer(chat, persistedAssistant, "prev-rev");
  assert.ok(settlement);
  assert.equal(settlement.chatId, "chat-delta");
  assert.equal(settlement.message?.id, "assistant-2");
  assert.equal(settlement.messageCount, 4);
  assert.equal(settlement.previousSummaryRevision, "prev-rev");
  assert.ok(
    typeof settlement.summaryRevision === "string" && settlement.summaryRevision.length > 0,
  );
  assert.equal("messages" in settlement, false);
});

test("searchChatMessages matches reference Unicode folding and Markdown stripping across tricky inputs", () => {
  const messages: ChatMessage[] = [
    {
      id: "m-ascii",
      role: "user",
      content: "Plain ASCII needle_alpha and NEEDLE_ALPHA with 100% parity.",
      createdAt: 1_000,
    },
    {
      id: "m-unicode",
      role: "assistant",
      content: [
        "## Overview — Curly ‘Quotes’ & “Smart” Marks",
        "",
        "> Quoted **bold _nested_ text** and ~~removed~~ with `inline *code* _keep_`.",
        "- Greek sigma: ΟΔΥΣΣΕΥΣ / Οδυσσεύς / ΟΣΟΣ and German Straße / ẞ.",
        "- Combining marks: Cafe\u0301, naïve, İstanbul (İ), and emoji 👋🏽 🚀.",
        "- Preserve identifier NEEDLE_ALPHA, boundary (*star*), (*__*), and link [Visible Label](https://example.com/hidden-url).",
        "- Image hidden: ![hidden-alt](https://example.com/hidden-img.png) after.",
        "```ts",
        "const keep = '**bold** _italic_ [link](https://example.com/code-url)';",
        "```",
        "~~~md",
        "# Heading inside tilde fence stays verbatim",
        "~~~",
      ].join("\n"),
      createdAt: 2_000,
    },
    {
      id: "m-user-md",
      role: "user",
      content: "User keeps [raw](https://example.com/user-url) and ΟΔΥΣΣΕΥΣ verbatim — 🚀",
      createdAt: 3_000,
    },
    {
      id: "m-non-visible-role",
      role: "system",
      content: "system prompt containing NEEDLE_ALPHA and Οδυσσεύς",
      createdAt: 4_000,
    },
  ];
  const chat: Chat = {
    id: "chat-parity",
    title: "Parity",
    createdAt: 1_000,
    updatedAt: 4_000,
    messages,
  };

  const queries = [
    "needle_alpha",
    "overview — curly",
    "bold nested text",
    "inline *code* _keep_",
    "οδυσσεύς",
    "οδυσσεύσ",
    "ΟΣΟΣ",
    "straße",
    "cafe\u0301",
    "istanbul",
    "👋🏽",
    "🚀",
    "visible label",
    "hidden-url",
    "hidden-alt",
    "hidden-img",
    "user-url",
    "code-url",
    "**bold**",
    "# heading inside tilde",
    "(star)",
    "(*)",
  ];

  for (const query of queries) {
    const expected = referenceSearchChatMessages(chat, query);
    // Run twice to validate both cold computation and warm WeakMap cache hits.
    assert.deepEqual(searchChatMessages(chat, query), expected, `cold mismatch for ${query}`);
    assert.deepEqual(searchChatMessages(chat, query), expected, `warm mismatch for ${query}`);
  }
});

test("searchChatMessages invalidates cached projection on in-place content or role mutation and handles frozen messages", () => {
  const streamingMsg: ChatMessage = {
    id: "m-stream",
    role: "assistant",
    content: "Initial **alpha** draft — token1",
    createdAt: 1_000,
  };
  const frozenMsg: ChatMessage = Object.freeze({
    id: "m-frozen",
    role: "assistant",
    content: "Immutable **beta** — frozen message",
    createdAt: 2_000,
  });
  const chat: Chat = {
    id: "chat-cache-invalidation",
    title: "Cache invalidation",
    createdAt: 1_000,
    updatedAt: 2_000,
    messages: [streamingMsg, frozenMsg],
  };

  // Warm cache on initial state (including frozen object).
  assert.equal(searchChatMessages(chat, "token1").totalMatches, 1);
  assert.equal(searchChatMessages(chat, "token2").totalMatches, 0);
  assert.equal(searchChatMessages(chat, "beta").totalMatches, 1);

  // Mutate content in place (simulating streaming/editing).
  streamingMsg.content = "Updated [link label](https://example.com/hidden) — token2";
  assert.equal(searchChatMessages(chat, "token1").totalMatches, 0);
  assert.equal(searchChatMessages(chat, "token2").totalMatches, 1);
  assert.equal(searchChatMessages(chat, "hidden").totalMatches, 0);

  // Mutating role from assistant to user changes whether Markdown URLs are stripped.
  streamingMsg.role = "user";
  assert.equal(searchChatMessages(chat, "hidden").totalMatches, 1);
});

test("searchChatMessages handles a 6-keystroke typing burst across a large Unicode transcript rapidly", () => {
  const block =
    "## Investigation — Module Analysis\n\n" +
    "- Checked **cache invalidation** and _index_ rebuilds in `chat-store-core.ts`.\n" +
    "- It’s clear that [the docs](https://example.com/docs/path) describe the contract.\n" +
    "```ts\nexport function processItem(id: string): number {\n  return id.length * 42;\n}\n```\n" +
    "Paragraph explaining why large transcripts must search quickly without blocking. ";
  const msgCount = 500;
  const charsPerMsg = 10_000;
  const reps = Math.ceil(charsPerMsg / block.length);
  const repeated = block.repeat(reps).slice(0, charsPerMsg);
  const messages: ChatMessage[] = [];
  for (let i = 0; i < msgCount; i++) {
    messages.push({
      id: `m-${i}`,
      role: i % 2 === 0 ? "user" : "assistant",
      content: i === msgCount - 1 ? `${repeated}\nUNIQUE_NEEDLE_MATCH_999 (Οδυσσεύς)` : repeated,
      createdAt: 1_000 + i,
    });
  }
  const chat: Chat = {
    id: "chat-large-burst",
    title: "Large Burst",
    createdAt: 1_000,
    updatedAt: 2_000,
    messages,
  };

  // Run the full 6-keystroke typing burst (which scans and warms all 500 messages).
  const typingQueries = ["u", "un", "uni", "uniq", "uniqu", "unique_needle_match_999"];
  let finalResult = searchChatMessages(chat, typingQueries[0]!);
  assert.equal(finalResult.truncated, true);
  assert.equal(finalResult.totalMatches, 1_000);
  for (let i = 1; i < typingQueries.length; i++) {
    finalResult = searchChatMessages(chat, typingQueries[i]!);
  }
  assert.equal(finalResult.totalMatches, 1);
  assert.equal(finalResult.matches[0]?.messageId, `m-${msgCount - 1}`);
  assert.equal(searchChatMessages(chat, "οδυσσεύσ").totalMatches, 1);

  // Measure a full 6-keystroke warm burst using process CPU time (immune to host scheduling jitter).
  const cpuStart = process.cpuUsage();
  for (const query of typingQueries) {
    searchChatMessages(chat, query);
  }
  const cpuDelta = process.cpuUsage(cpuStart);
  const warmBurstCpuMs = (cpuDelta.user + cpuDelta.system) / 1_000;
  assert.ok(
    warmBurstCpuMs < 500,
    `Expected 6 warm keystrokes over ~4.8MB transcript to use < 500ms CPU, used ${warmBurstCpuMs.toFixed(1)}ms`,
  );
});

test("searchChatMessages preserves per-codepoint folding parity under Lithuanian, Turkish, and Azerbaijani locales", () => {
  const moduleUrl = new URL("./visible-chat-projection.js", import.meta.url).href;
  const childScript = `
    import assert from "node:assert/strict";
    import { searchChatMessages } from ${JSON.stringify(moduleUrl)};

    function perCodePointFold(original) {
      let ascii = true;
      for (let at = 0; at < original.length; at += 1) {
        if (original.charCodeAt(at) > 0x7f) {
          ascii = false;
          break;
        }
      }
      if (ascii) return original.toLowerCase();
      let folded = "";
      for (let at = 0; at < original.length; ) {
        const ch = String.fromCodePoint(original.codePointAt(at));
        const lower = ch.toLocaleLowerCase();
        folded += lower === "ς" ? "σ" : lower;
        at += ch.length;
      }
      return folded;
    }

    function referenceSearch(chat, query) {
      const needle = perCodePointFold(query);
      if (!needle.trim()) return { totalMatches: 0, truncated: false, matches: [] };
      const matches = [];
      for (let messageIndex = 0; messageIndex < chat.messages.length; messageIndex++) {
        const message = chat.messages[messageIndex];
        const contentFolded = perCodePointFold(message.content);
        let matchIndexInMessage = 0;
        for (
          let at = contentFolded.indexOf(needle);
          at >= 0;
          at = contentFolded.indexOf(needle, at + needle.length)
        ) {
          matches.push({ messageId: message.id, messageIndex, matchIndexInMessage });
          matchIndexInMessage += 1;
        }
      }
      return { totalMatches: matches.length, truncated: false, matches };
    }

    const chat = {
      id: "chat-locale-parity",
      title: "Locale Parity",
      createdAt: 1_000,
      updatedAt: 5_000,
      messages: [
        { id: "m-lt-j", role: "user", content: "Lithuanian J\\u0301 and I\\u0301 and I\\u0300 and I\\u0323\\u0301 and Į\\u0301 — note", createdAt: 1_000 },
        { id: "m-lt-latin1", role: "user", content: "Precomposed Ì— and Í— with em-dash", createdAt: 2_000 },
        { id: "m-tr-i", role: "user", content: "Turkish I — İ — ı — İstanbul — I\\u0307 — I\\u0323\\u0307", createdAt: 3_000 },
        { id: "m-tr-ascii", role: "user", content: "Pure ASCII I and i only", createdAt: 4_000 },
        { id: "m-el-sigma", role: "assistant", content: "Greek **ΟΔΥΣΣΕΥΣ** / Οδυσσεύς — J\\u0301 — I\\u0307", createdAt: 5_000 },
      ],
    };

    const userOnlyChat = { ...chat, messages: chat.messages.slice(0, 4) };
    const queries = [
      "J\\u0301",
      "j\\u0301",
      "j\\u0307\\u0301",
      "I\\u0301",
      "i\\u0301",
      "i\\u0307\\u0301",
      "I\\u0300",
      "i\\u0300",
      "I\\u0307",
      "i\\u0307",
      "ı\\u0307",
      "I\\u0323\\u0307",
      "Į\\u0301",
      "į\\u0301",
      "Ì—",
      "ì—",
      "Í—",
      "í—",
      "I —",
      "i —",
      "ı —",
      "İ",
      "ı",
      "İstanbul",
      "istanbul",
      "I",
      "i",
    ];

    for (const query of queries) {
      const expected = referenceSearch(userOnlyChat, query);
      assert.deepEqual(
        searchChatMessages(userOnlyChat, query),
        expected,
        \`cold mismatch in \${process.env.LC_ALL} for \${JSON.stringify(query)}\`,
      );
      assert.deepEqual(
        searchChatMessages(userOnlyChat, query),
        expected,
        \`warm mismatch in \${process.env.LC_ALL} for \${JSON.stringify(query)}\`,
      );
    }

    // Verify assistant message containing Markdown + Greek sigma + combining marks matches properly.
    assert.equal(searchChatMessages(chat, "οδυσσευσ").totalMatches, 1);
    assert.equal(searchChatMessages(chat, "οδυσσεύσ").totalMatches, 1);
    assert.equal(searchChatMessages(chat, "j\\u0301").totalMatches, 2);
    assert.equal(searchChatMessages(chat, "j\\u0307\\u0301").totalMatches, 0);
  `;

  for (const locale of ["lt_LT.UTF-8", "tr_TR.UTF-8", "az_AZ.UTF-8"]) {
    const result = spawnSync(
      process.execPath,
      [...process.execArgv, "--input-type=module", "-e", childScript],
      {
        encoding: "utf8",
        env: { ...process.env, LC_ALL: locale },
        timeout: 30_000,
      },
    );
    assert.equal(
      result.status,
      0,
      `Locale parity subprocess failed for LC_ALL=${locale}:\nstdout: ${result.stdout}\nstderr: ${result.stderr}`,
    );
  }
});

test("searchChatMessages matches reference Markdown image and link stripping on edge cases", () => {
  const chat: Chat = {
    id: "chat-md-link-edges",
    title: "Markdown Link Edges",
    createdAt: 1_000,
    updatedAt: 3_000,
    messages: [
      {
        id: "m-edge-1",
        role: "assistant",
        content: [
          "Empty image ![]() and empty link []() stay faithful.",
          "Nested image link: prefix[![nested-alt](https://example.com/nested.png)](https://example.com/nested-url)suffix.",
          "Double bracket link: [[](https://example.com/double-open) and empty URL [empty-url-label]().",
          "Unclosed brackets: [unclosed-link and ![unclosed-img and [plain-bracket] followed by text.",
          "Unclosed URL at newline: [broken-a](https://example.com/no-close\n[after-newline](https://example.com/hidden-after)",
          "Image interrupted by newline: ![img-a]( ![img-b\n](https://example.com/hidden-img-b) tail.",
          "Unclosed URL at EOF: [eof-label](https://example.com/eof-unclosed",
        ].join("\n"),
        createdAt: 1_000,
      },
      {
        id: "m-edge-2",
        role: "assistant",
        content: "Adjacent ![a](u1)![b](u2)[first](u3)[second](u4) and ![foo ![bar](u5)",
        createdAt: 2_000,
      },
    ],
  };

  const queries = [
    "![]()",
    "[]()",
    "empty image   and empty link []()",
    "prefix suffix",
    "nested-alt",
    "nested.png",
    "nested-url",
    "[ and empty url empty-url-label.",
    "double-open",
    "[unclosed-link",
    "![unclosed-img",
    "[plain-bracket]",
    "[broken-a](https://example.com/no-close",
    "after-newline",
    "hidden-after",
    "![img-a](  tail.",
    "hidden-img-b",
    "[eof-label](https://example.com/eof-unclosed",
    "adjacent   firstsecond and  ",
    "u1",
    "u2",
    "u3",
    "u4",
    "u5",
  ];

  for (const query of queries) {
    const expected = referenceSearchChatMessages(chat, query);
    assert.deepEqual(searchChatMessages(chat, query), expected, `cold mismatch for ${query}`);
    assert.deepEqual(searchChatMessages(chat, query), expected, `warm mismatch for ${query}`);
  }
});

test("searchChatMessages strips Markdown links in linear time with 40,000 trailing unclosed brackets", () => {
  const trailingOpenBrackets = "[".repeat(40_000);
  const trailingImageBrackets = "![".repeat(40_000);
  const unclosedUrlLines = "![a](\n".repeat(10_000) + ")";
  const chat: Chat = {
    id: "chat-linear-link-scan",
    title: "Linear Link Scan",
    createdAt: 1_000,
    updatedAt: 3_000,
    messages: [
      {
        id: "m-trailing-open",
        role: "assistant",
        content: `Lead [visible-one](https://example.com/hidden-one) ${trailingOpenBrackets} tail-one`,
        createdAt: 1_000,
      },
      {
        id: "m-trailing-image-open",
        role: "assistant",
        content: `Lead [visible-two](https://example.com/hidden-two) ${trailingImageBrackets} tail-two`,
        createdAt: 2_000,
      },
      {
        id: "m-unclosed-url-lines",
        role: "assistant",
        content: `Lead [visible-three](https://example.com/hidden-three) ${unclosedUrlLines} tail-three`,
        createdAt: 3_000,
      },
    ],
  };

  const cpuStart = process.cpuUsage();
  assert.equal(searchChatMessages(chat, "visible-one").totalMatches, 1);
  assert.equal(searchChatMessages(chat, "hidden-one").totalMatches, 0);
  assert.equal(searchChatMessages(chat, "tail-one").totalMatches, 1);
  assert.equal(searchChatMessages(chat, "visible-two").totalMatches, 1);
  assert.equal(searchChatMessages(chat, "hidden-two").totalMatches, 0);
  assert.equal(searchChatMessages(chat, "tail-two").totalMatches, 1);
  assert.equal(searchChatMessages(chat, "visible-three").totalMatches, 1);
  assert.equal(searchChatMessages(chat, "hidden-three").totalMatches, 0);
  assert.equal(searchChatMessages(chat, "tail-three").totalMatches, 1);
  const cpuDelta = process.cpuUsage(cpuStart);
  const cpuMs = (cpuDelta.user + cpuDelta.system) / 1_000;
  assert.ok(
    cpuMs < 500,
    `Expected linear Markdown link/image scan over 40k unclosed brackets to use < 500ms CPU, used ${cpuMs.toFixed(1)}ms`,
  );
});
