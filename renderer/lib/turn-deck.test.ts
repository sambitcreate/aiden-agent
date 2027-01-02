import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  advanceTurnDeckLiveGrouping,
  buildTurnCards,
  buildTurnCardsWithLiveGrouping,
  computeVisibleDotWindow,
  createInitialTurnDeckLiveGrouping,
  createInitialWheelGestureState,
  decideWheelTurnStep,
  findTurnCardMatches,
  WHEEL_IDLE_RESET_MS,
} from "./turn-deck";
import type { ChatMessage } from "./types";

function userMsg(id: string, content: string): ChatMessage {
  return { id, role: "user", content, createdAt: 1 };
}

function assistantMsg(id: string, content: string, extra?: Partial<ChatMessage>): ChatMessage {
  return { id, role: "assistant", content, createdAt: 2, ...extra };
}

describe("buildTurnCards", () => {
  it("pairs user prompts with assistant replies and keeps live handoff on the same card id", () => {
    const messages = [
      userMsg("u1", "First question"),
      assistantMsg("a1", "First answer"),
      userMsg("u2", "Second question"),
    ];

    const liveCards = buildTurnCards(messages, { liveActive: true });
    assert.equal(liveCards.length, 2);
    assert.equal(liveCards[0]?.id, "turn:u1");
    assert.equal(liveCards[0]?.isLive, false);
    assert.equal(liveCards[1]?.id, "turn:u2");
    assert.equal(liveCards[1]?.isLive, true);
    assert.equal(liveCards[1]?.dotKind, "live");

    const handoffCards = buildTurnCards([...messages, assistantMsg("a2", "Second answer")], {
      liveActive: true,
      persistedHandoffMessageId: "a2",
    });
    assert.equal(handoffCards.length, 2);
    assert.equal(handoffCards[1]?.id, "turn:u2");
    assert.equal(handoffCards[1]?.isLive, true);
  });

  it("keeps mid-run steered prompts grouped on the live prompt card without stranding or remounting", () => {
    const u1 = userMsg("u1", "Build the chart");
    const u2 = userMsg("u2", "Make it use blue bars");
    const a1 = assistantMsg("a1", "Built the blue bar chart.");
    const steered = new Map<string, string>([["u2", "u1"]]);

    const duringSteer = buildTurnCards([u1, u2], {
      liveActive: true,
      livePromptMessageId: "u1",
      steeredToPrompt: steered,
    });
    assert.equal(duringSteer.length, 1);
    assert.equal(duringSteer[0]?.id, "turn:u1");
    assert.equal(duringSteer[0]?.isLive, true);
    assert.deepEqual(duringSteer[0]?.steeredUserMessages, [u2]);

    const afterSettle = buildTurnCards([u1, u2, a1], {
      liveActive: false,
      steeredToPrompt: steered,
    });
    assert.equal(afterSettle.length, 1);
    assert.equal(afterSettle[0]?.id, "turn:u1");
    assert.equal(afterSettle[0]?.assistantMessage?.id, "a1");
    assert.deepEqual(afterSettle[0]?.steeredUserMessages, [u2]);
  });

  it("classifies diff and image turns for semantic left-rail dot hints", () => {
    const cards = buildTurnCards([
      userMsg("u1", "Edit file"),
      assistantMsg("a1", "Done", {
        timeline: {
          version: 3,
          generationId: "g1",
          status: "completed",
          startedAt: 1,
          finishedAt: 2,
          steps: [
            {
              id: "tool-1",
              order: 0,
              kind: "tool",
              toolCallId: "call-1",
              toolName: "edit_file",
              label: "Edited",
              target: "src/app.ts",
              status: "completed",
              startedAt: 1,
              updatedAt: 2,
              finishedAt: 2,
            },
          ],
        },
      }),
      userMsg("u2", "Make hero"),
      assistantMsg("a2", "Here it is", {
        attachments: [
          {
            id: "img-1",
            name: "hero.png",
            mimeType: "image/png",
            kind: "image",
            size: 100,
            url: "aiden-attachment:img-1",
          },
        ],
      }),
    ]);

    assert.equal(cards[0]?.dotKind, "diff");
    assert.equal(cards[0]?.previewBadge, "1 file");
    assert.equal(cards[1]?.dotKind, "media");
    assert.equal(cards[1]?.previewBadge, "1 image");
  });
});

describe("computeVisibleDotWindow", () => {
  it("shows all dots when within cap and slides a bounded window for long chats", () => {
    const small = computeVisibleDotWindow(5, 2, 11);
    assert.deepEqual(small.indices, [0, 1, 2, 3, 4]);
    assert.equal(small.hasEarlier, false);
    assert.equal(small.hasLater, false);

    const large = computeVisibleDotWindow(50, 25, 11);
    assert.equal(large.indices.length, 11);
    assert.equal(large.start, 20);
    assert.equal(large.end, 30);
    assert.equal(large.hasEarlier, true);
    assert.equal(large.hasLater, true);

    const end = computeVisibleDotWindow(50, 49, 11);
    assert.equal(end.end, 49);
    assert.equal(end.start, 39);
    assert.equal(end.hasLater, false);
    assert.equal(end.hasEarlier, true);
  });
});

describe("findTurnCardMatches", () => {
  it("finds matches across all turns including visual titles without mounting off-screen cards", () => {
    const cards = buildTurnCards([
      userMsg("u1", "Check the downloads folder"),
      assistantMsg("a1", "Here are the 3 newest items in Downloads."),
      userMsg("u2", "make me a visual of the 3"),
      assistantMsg("a2", "Here is the visual summary.", {
        uiVisuals: [
          {
            version: 1,
            kind: "ui",
            catalogVersion: 1,
            id: "vis-1",
            title: "Newest downloads",
            tree: { k: "root", t: "Stack" },
            fallbackText: "Newest downloads",
          },
        ],
      }),
    ]);

    assert.equal(cards[1]?.dotKind, "media");
    assert.equal(cards[1]?.previewBadge, "Visual");

    const matches = findTurnCardMatches(cards, "downloads");
    assert.deepEqual(matches, [
      { cardIndex: 0, localIndex: 0 },
      { cardIndex: 0, localIndex: 1 },
      { cardIndex: 1, localIndex: 0 },
    ]);
  });

  it("ignores markdown link URLs and suppressed pre-tool narration so matches reflect visible text", () => {
    const narration = "Let me check hidden-narration first.";
    const answer = "See [Aiden Docs](https://example.com/secret-path) for details.";
    const cards = buildTurnCards([
      userMsg("u1", "Where are the docs?"),
      assistantMsg("a1", `${narration}\n\n${answer}`, {
        timeline: {
          version: 3,
          generationId: "gen-find",
          status: "completed",
          startedAt: 1,
          finishedAt: 2,
          steps: [
            {
              id: "step-1",
              order: 0,
              kind: "tool",
              toolCallId: "tc-1",
              toolName: "read",
              label: "Read docs",
              status: "completed",
              startedAt: 1,
              updatedAt: 2,
              finishedAt: 2,
              contentOffset: narration.length,
            },
          ],
        },
      }),
    ]);

    assert.deepEqual(findTurnCardMatches(cards, "example.com"), []);
    assert.deepEqual(findTurnCardMatches(cards, "hidden-narration"), []);
    assert.deepEqual(findTurnCardMatches(cards, "Aiden Docs"), [{ cardIndex: 0, localIndex: 0 }]);
  });

  it("indexes live streaming turns and substantive pre-tool prose while skipping image syntax", () => {
    const intro = "Key findings from the audit:\n- Cache race in settings\n- Missing error callout";
    const cards = buildTurnCards(
      [
        userMsg("u1", "Audit the PR"),
        assistantMsg(
          "a1",
          `${intro}\n\n![secret-alt](https://img.example/pic.png)\n\nFixed both.`,
          {
            timeline: {
              version: 3,
              generationId: "gen-audit",
              status: "completed",
              startedAt: 1,
              finishedAt: 2,
              steps: [
                {
                  id: "step-1",
                  order: 0,
                  kind: "tool",
                  toolCallId: "tc-1",
                  toolName: "edit_file",
                  label: "Edit",
                  status: "completed",
                  startedAt: 1,
                  updatedAt: 2,
                  finishedAt: 2,
                  contentOffset: intro.length,
                },
              ],
            },
          },
        ),
        userMsg("u2", "What next?"),
      ],
      {
        liveActive: true,
        liveSearch: { content: "Streaming live audit summary now." },
      },
    );

    assert.deepEqual(findTurnCardMatches(cards, "Cache race"), [{ cardIndex: 0, localIndex: 0 }]);
    assert.deepEqual(findTurnCardMatches(cards, "secret-alt"), []);
    assert.deepEqual(findTurnCardMatches(cards, "live audit summary"), [
      { cardIndex: 1, localIndex: 0 },
    ]);
  });

  it("matches findChatMatches text-run boundaries across inline formatting, HTML tags, and fenced code", () => {
    const cards = buildTurnCards([
      userMsg("u1", "Check formatting"),
      assistantMsg(
        "a1",
        [
          'Hello **world** and <a href="https://hidden-attr.example">Visible Link</a>.',
          "",
          "```ts",
          "const marker = '**literal**';",
          "```",
        ].join("\n"),
      ),
    ]);

    // Cross-node prose query ("Hello world") does not match a single DOM text node.
    assert.deepEqual(findTurnCardMatches(cards, "Hello world"), []);
    // Individual text runs inside formatting and HTML elements remain searchable.
    assert.deepEqual(findTurnCardMatches(cards, "world"), [{ cardIndex: 0, localIndex: 0 }]);
    assert.deepEqual(findTurnCardMatches(cards, "Visible Link"), [{ cardIndex: 0, localIndex: 0 }]);
    // Raw HTML attribute URLs are excluded.
    assert.deepEqual(findTurnCardMatches(cards, "hidden-attr.example"), []);
    // Fenced code blocks preserve literal Markdown characters verbatim.
    assert.deepEqual(findTurnCardMatches(cards, "**literal**"), [{ cardIndex: 0, localIndex: 0 }]);
  });

  it("keeps live prompt and mid-run steer grouping identical via advanceTurnDeckLiveGrouping", () => {
    const u1 = userMsg("u1", "Initial request");
    const u2 = userMsg("u2", "Steer with alpha detail");
    const a1 = assistantMsg("a1", "Done with alpha detail.");

    let grouping = createInitialTurnDeckLiveGrouping("chat-1");
    grouping = advanceTurnDeckLiveGrouping(grouping, {
      chatId: "chat-1",
      messages: [u1],
      liveActive: true,
      handoffMessageId: null,
    });
    grouping = advanceTurnDeckLiveGrouping(grouping, {
      chatId: "chat-1",
      messages: [u1, u2],
      liveActive: true,
      handoffMessageId: null,
    });
    // Idempotent when called again with the same inputs.
    assert.equal(
      advanceTurnDeckLiveGrouping(grouping, {
        chatId: "chat-1",
        messages: [u1, u2],
        liveActive: true,
        handoffMessageId: null,
      }),
      grouping,
    );

    const liveCards = buildTurnCardsWithLiveGrouping([u1, u2], grouping, {
      liveActive: true,
      handoffMessageId: null,
      liveSearch: { content: "Working on alpha" },
    });
    assert.equal(liveCards.length, 1);
    assert.deepEqual(findTurnCardMatches(liveCards, "Steer with alpha"), [
      { cardIndex: 0, localIndex: 0 },
    ]);

    const settledGrouping = advanceTurnDeckLiveGrouping(grouping, {
      chatId: "chat-1",
      messages: [u1, u2, a1],
      liveActive: false,
      handoffMessageId: null,
    });
    const settledCards = buildTurnCardsWithLiveGrouping([u1, u2, a1], settledGrouping, {
      liveActive: false,
      handoffMessageId: null,
    });
    assert.equal(settledCards.length, 1);
    assert.deepEqual(settledCards[0]?.steeredUserMessages, [u2]);
  });

  it("maintains exact live streaming find parity across monotonic growth, non-monotonic edits, and markdown boundary constructs", () => {
    const prompt = userMsg("u-live-cache", "Explain the rollout");
    const makeLiveCard = (
      id: string,
      liveContent: string,
      extra?: {
        liveTimeline?: ChatMessage["timeline"];
        liveUiVisuals?: ChatMessage["uiVisuals"];
      },
    ) => {
      const card = buildTurnCards([prompt], {
        liveActive: true,
        liveSearch: {
          content: liveContent,
          timeline: extra?.liveTimeline ?? null,
          uiVisuals: extra?.liveUiVisuals,
        },
      })[0]!;
      return { ...card, id };
    };

    const assertParity = (
      streamCardId: string,
      freshCardId: string,
      liveContent: string,
      queries: string[],
      extra?: {
        liveTimeline?: ChatMessage["timeline"];
        liveUiVisuals?: ChatMessage["uiVisuals"];
      },
    ) => {
      const cachedCard = makeLiveCard(streamCardId, liveContent, extra);
      const freshCard = makeLiveCard(freshCardId, liveContent, extra);
      for (const q of queries) {
        assert.deepEqual(
          findTurnCardMatches([cachedCard], q),
          findTurnCardMatches([freshCard], q),
          `parity mismatch for query "${q}"`,
        );
      }
    };

    const streamId = "turn:stream-parity";
    let freshSeq = 0;
    const nextFresh = () => `turn:fresh-parity-${++freshSeq}`;

    // 1. Monotonic paragraph growth + unchanged repeat hit
    const p1 = "First paragraph with **needle** and [Visible](https://hidden.example/needle).";
    const p2 = "Second paragraph mentioning Needle again.";
    const p3 = "```ts\nconst raw = '**needle**';\n```";
    const p4 = "Fourth paragraph after closed code fence with needle.";
    assertParity(streamId, nextFresh(), p1, ["needle", "hidden.example", "visible"]);
    assertParity(streamId, nextFresh(), p1, ["needle", "hidden.example", "visible"]);
    assertParity(streamId, nextFresh(), `${p1}\n\n${p2}`, ["needle", "hidden.example"]);
    assertParity(streamId, nextFresh(), `${p1}\n\n${p2}\n\n${p3}`, ["needle", "**needle**"]);
    assertParity(streamId, nextFresh(), `${p1}\n\n${p2}\n\n${p3}\n\n${p4}`, [
      "needle",
      "**needle**",
    ]);

    // 2. Unclosed code fence spanning paragraphs, then closing
    const unclosedFence = `${p1}\n\n\`\`\`md\nstill **needle** inside\n\nsecond line inside fence`;
    assertParity(streamId, nextFresh(), unclosedFence, ["**needle**", "needle"]);
    const closedFence = `${unclosedFence}\n\`\`\`\n\nAfter fence **needle** bold.`;
    assertParity(streamId, nextFresh(), closedFence, ["**needle**", "needle"]);

    // 3. HTML comment spanning multiple paragraphs
    const unclosedComment = `${p1}\n\n<!-- hidden-comment needle\n\nstill hidden needle`;
    assertParity(streamId, nextFresh(), unclosedComment, ["hidden-comment", "needle"]);
    const closedComment = `${unclosedComment} -->\n\nVisible after comment needle.`;
    assertParity(streamId, nextFresh(), closedComment, ["hidden-comment", "needle"]);

    // 4. Reference link definition at paragraph boundary
    const withRefDef = `${p1}\n\nSee [Doc Label][ref-1].\n\n[ref-1]: https://secret-ref.example/needle`;
    assertParity(streamId, nextFresh(), withRefDef, ["Doc Label", "secret-ref.example", "needle"]);

    // 5. Non-monotonic edit (earlier paragraph mutated/shortened)
    const edited = "Rewritten first paragraph without match.\n\nSecond paragraph has needle.";
    assertParity(streamId, nextFresh(), edited, ["needle", "visible"]);

    // 6. Live timeline change (suppressing pre-tool narration)
    const narration = "Let me check needle first.";
    const withTimeline = `${narration}\n\nFinal answer with needle.`;
    const timeline: NonNullable<ChatMessage["timeline"]> = {
      version: 3,
      generationId: "gen-live-cache",
      status: "running",
      startedAt: 1,
      steps: [
        {
          id: "step-1",
          order: 0,
          kind: "tool",
          toolCallId: "tc-1",
          toolName: "read",
          label: "Read",
          status: "completed",
          startedAt: 1,
          updatedAt: 2,
          finishedAt: 2,
          contentOffset: narration.length,
        },
      ],
    };
    assertParity(streamId, nextFresh(), withTimeline, ["needle"], { liveTimeline: timeline });

    // 7. Live visual title update while liveContent stays identical
    assertParity(streamId, nextFresh(), edited, ["needle", "Visual Title"], {
      liveUiVisuals: [
        {
          version: 1,
          kind: "ui",
          catalogVersion: 1,
          id: "vis-live",
          title: "Visual Title needle",
          tree: { k: "root", t: "Stack" },
          fallbackText: "Visual Title needle",
        },
      ],
    });
  });
});

describe("decideWheelTurnStep", () => {
  it("ignores horizontal scroll gestures so OutcomeShelf scrolls freely", () => {
    const res = decideWheelTurnStep({
      deltaX: 40,
      deltaY: 12,
      now: 1000,
      gesture: createInitialWheelGestureState(),
    });
    assert.equal(res.action, "ignore");
  });

  it("normalizes discrete mouse wheel deltaMode=1 (lines) so rapid wheel notches step cleanly", () => {
    let gesture = createInitialWheelGestureState();
    for (let i = 0; i < 3; i += 1) {
      const res = decideWheelTurnStep({
        deltaX: 0,
        deltaY: -3,
        deltaMode: 1,
        now: 1000 + i * 80,
        gesture,
      });
      assert.equal(res.action, "step", `notch ${i + 1} should step without locking out`);
      if (res.action === "step") assert.equal(res.delta, -1);
      gesture = res.nextGesture;
    }
  });

  it("locks out decaying macOS trackpad momentum tails so one flick never double-skips", () => {
    let gesture = createInitialWheelGestureState();
    const first = decideWheelTurnStep({ deltaX: 0, deltaY: 60, now: 1000, gesture });
    assert.equal(first.action, "step");
    gesture = first.nextGesture;

    // 400ms of continuous decaying inertia events (every 50ms) stay absorbed.
    const tailDeltas = [48, 36, 28, 22, 18, 14, 11, 9];
    tailDeltas.forEach((dy, i) => {
      const next = decideWheelTurnStep({
        deltaX: 0,
        deltaY: dy,
        now: 1050 + i * 50,
        gesture,
      });
      assert.equal(next.action, "absorb-momentum");
      gesture = next.nextGesture;
    });

    // After an idle pause, a new flick steps once cleanly.
    const nextFlick = decideWheelTurnStep({
      deltaX: 0,
      deltaY: 32,
      now: 1050 + tailDeltas.length * 50 + WHEEL_IDLE_RESET_MS + 20,
      gesture,
    });
    assert.equal(nextFlick.action, "step");
  });

  it("lets long answers scroll internally first, absorbs edge momentum, then steps on the next flick", () => {
    let gesture = createInitialWheelGestureState();
    const reading = decideWheelTurnStep({
      deltaX: 0,
      deltaY: 32,
      now: 1000,
      gesture,
      innerScroll: { canScrollUp: false, canScrollDown: true },
    });
    assert.equal(reading.action, "inner-scroll");
    gesture = reading.nextGesture;

    // Decaying momentum right at the bottom edge -> absorbed
    const absorbed = decideWheelTurnStep({
      deltaX: 0,
      deltaY: 20,
      now: 1060,
      gesture,
      innerScroll: { canScrollUp: true, canScrollDown: false },
    });
    assert.equal(absorbed.action, "absorb-momentum");
    gesture = absorbed.nextGesture;

    // After an idle pause at the edge -> clean 1-turn step
    const stepped = decideWheelTurnStep({
      deltaX: 0,
      deltaY: 24,
      now: 1060 + WHEEL_IDLE_RESET_MS + 30,
      gesture,
      innerScroll: { canScrollUp: true, canScrollDown: false },
    });
    assert.equal(stepped.action, "step");
    if (stepped.action === "step") assert.equal(stepped.delta, 1);
  });
});
