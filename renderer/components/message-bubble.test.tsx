import assert from "node:assert/strict";
import test from "node:test";
import { renderToStaticMarkup } from "react-dom/server";
import { MessageBubble } from "./message-bubble.js";
import { MessageList, preloadHtmlArtifactFrames } from "./message-list.js";

await preloadHtmlArtifactFrames();
import { Markdown } from "./markdown.js";
import { htmlArtifactTranscriptPlan } from "../lib/html-artifact-transcript.js";
import {
  partitionMessageAttachments,
  resolveAttachmentPreviewTrigger,
} from "./message-attachments.js";
import { fromLeadChatLabel } from "../lib/chat-lineage.js";
import type { AgentToolStep, GenerationTimeline } from "../shared/generation-timeline.js";

const ONE_PIXEL_PNG = Buffer.from(
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==",
  "base64",
);

function imageAttachment(id = "image-1") {
  return {
    id,
    name: "preview.png",
    mimeType: "image/png",
    kind: "image" as const,
    size: ONE_PIXEL_PNG.length,
    data: ONE_PIXEL_PNG.toString("base64"),
  };
}

test("user messages render only safe skill provenance", () => {
  const markup = renderToStaticMarkup(
    <MessageBubble
      role="user"
      content="Inspect this."
      skill={{ version: 1, name: "Review", source: "workspace" }}
    />,
  );
  assert.match(markup, /Review/u);
  assert.match(markup, /workspace skill/u);
  assert.doesNotMatch(markup, /invocationId|instructions|SKILL\.md/u);
});

test("legacy messages render unchanged without provenance", () => {
  const markup = renderToStaticMarkup(<MessageBubble role="user" content="Legacy message" />);
  assert.match(markup, /Legacy message/u);
  assert.doesNotMatch(markup, /skill/u);
});

test("a message Aiden Live sent shows By voice under it in the transcript; typed ones do not", () => {
  const markup = renderToStaticMarkup(
    <MessageList
      chatId="chat-1"
      messages={[
        {
          id: "voice-1",
          role: "user",
          content: "Check the reset page too.",
          inputSource: "voice",
          createdAt: 1,
        },
        { id: "typed-1", role: "user", content: "And the login page.", createdAt: 2 },
      ]}
      streamingText={null}
      streamingReasoning={null}
      timeline={null}
      liveSubagents={[]}
      subagentsEnabled={false}
      onOpenSubagent={() => undefined}
      agentActivity={null}
      error={null}
    />,
  );
  assert.equal(markup.match(/By voice/gu)?.length, 1);
  const voice = markup.indexOf("Check the reset page too.");
  const label = markup.indexOf("By voice");
  const typed = markup.indexOf("And the login page.");
  assert.ok(
    voice < label && label < typed,
    "the label sits with the voice message, not the typed one",
  );
});

test("in a chat another chat started, messages that chat sent say where they came from; the person's do not", () => {
  const messages = [
    {
      id: "lead-1",
      role: "user" as const,
      content: "Run the test suite and report.",
      fromLeadChat: true as const,
      createdAt: 1,
    },
    { id: "typed-1", role: "user" as const, content: "Also check lint.", createdAt: 2 },
  ];
  const list = (leadChatLabel?: string) =>
    renderToStaticMarkup(
      <MessageList
        chatId="chat-1"
        {...(leadChatLabel ? { leadChatLabel } : {})}
        messages={messages}
        streamingText={null}
        streamingReasoning={null}
        timeline={null}
        liveSubagents={[]}
        subagentsEnabled={false}
        onOpenSubagent={() => undefined}
        agentActivity={null}
        error={null}
      />,
    );
  const markup = list(fromLeadChatLabel("Release prep"));
  assert.equal(markup.match(/From “Release prep”/gu)?.length, 1);
  const sent = markup.indexOf("Run the test suite and report.");
  const label = markup.indexOf("From “Release prep”");
  const typed = markup.indexOf("Also check lint.");
  assert.ok(
    sent < label && label < typed,
    "the label sits with the lead's message, not the person's",
  );
  // A lead chat that was deleted is still named as the chat that started this one.
  assert.match(list(fromLeadChatLabel(undefined)), /From the chat that started this one/u);
  // Without lineage (an ordinary chat), nothing is labelled.
  assert.doesNotMatch(list(), /From /u);
});

test("a long prompt folds behind a chevron but keeps its whole text and one full copy", () => {
  const content = `Please review this.\n${"The tail of a long pasted log line. ".repeat(20)}END-OF-PROMPT`;
  const markup = renderToStaticMarkup(<MessageBubble role="user" content={content} />);
  const toggle = markup.match(/<button[^>]*data-user-message-fold-toggle[^>]*>/u)?.[0];
  assert.ok(toggle, "a long prompt offers a disclosure");
  assert.match(toggle, /aria-expanded="false"/u);
  assert.match(toggle, /aria-label="Show full message"/u);
  const controls = toggle.match(/aria-controls="([^"]+)"/u)?.[1];
  assert.ok(controls && markup.includes(`id="${controls}"`), "the chevron names the body it shows");
  assert.match(markup, /data-folded="true"/u);
  // Folding is visual only: selection, Find and screen readers still get every word.
  assert.match(markup, /END-OF-PROMPT/u);
  assert.equal(markup.match(/aria-label="Copy message"/gu)?.length, 1);
});

test("a short prompt shows no chevron, and a surface with its own copy action can drop the bubble's", () => {
  const short = renderToStaticMarkup(
    <MessageBubble role="user" content="Say hello to my Umbrel." />,
  );
  assert.doesNotMatch(short, /data-user-message-fold-toggle|data-folded/u);
  assert.equal(short.match(/aria-label="Copy message"/gu)?.length, 1);
  // Bot rows copy from their own message menu, so the bubble adds no second Copy.
  const bot = renderToStaticMarkup(
    <MessageBubble role="user" content="Say hello." showCopy={false} />,
  );
  assert.doesNotMatch(bot, /Copy message/u);
});

test("assistant links show provider context while keeping their original anchors", () => {
  const href = "https://github.com/openai/codex/pull/247?utm_source=test#files";
  const markup = renderToStaticMarkup(
    <MessageBubble role="assistant" content={`Created [PR #247](${href})`} />,
  );
  assert.match(markup, /data-rich-link-provider="github"/u);
  assert.match(markup, /data-rich-link-resource="pull-request"/u);
  assert.match(markup, /GitHub Pull request/u);
  assert.match(
    markup,
    /href="https:\/\/github\.com\/openai\/codex\/pull\/247\?utm_source=test#files"/u,
  );
});

test("unsupported assistant links and links in code remain ordinary", () => {
  const markup = renderToStaticMarkup(
    <MessageBubble
      role="assistant"
      content={"[Example](https://example.com) `https://github.com/openai/codex/pull/1`"}
    />,
  );
  assert.match(markup, /href="https:\/\/example\.com"/u);
  assert.doesNotMatch(markup, /data-rich-link-provider/u);
});

test("shared Markdown stays unchanged until a chat message opts into rich links", () => {
  const markup = renderToStaticMarkup(
    <Markdown content="[PR](https://github.com/openai/codex/pull/247)" />,
  );
  assert.match(markup, /href="https:\/\/github\.com\/openai\/codex\/pull\/247"/u);
  assert.doesNotMatch(markup, /data-rich-link-provider/u);
});

test("user messages autolink web URLs without swallowing punctuation", () => {
  const markup = renderToStaticMarkup(
    <MessageBubble
      role="user"
      content="Review (https://github.com/openai/codex/pull/247), then https://example.com/docs."
    />,
  );
  assert.match(markup, /data-rich-link-provider="github"/u);
  assert.match(markup, /href="https:\/\/example\.com\/docs"/u);
  assert.match(markup, /<\/a>\), then/u);
  assert.match(markup, /<\/a>\.<\/span>/u);
});

test("one message renders at most fifty rich preview triggers", () => {
  const content = Array.from(
    { length: 51 },
    (_, index) => `[PR ${index + 1}](https://github.com/openai/codex/pull/${index + 1})`,
  ).join(" ");
  const markup = renderToStaticMarkup(<MessageBubble role="assistant" content={content} />);
  assert.equal(markup.match(/data-rich-link-provider="github"/gu)?.length, 50);
  assert.equal(markup.match(/href="https:\/\/github\.com\/openai\/codex\/pull\//gu)?.length, 51);
});

test("saved reasoning disclosures stay in order around tools and prose", () => {
  const timeline: GenerationTimeline = {
    version: 3,
    generationId: "stream-1",
    status: "completed",
    startedAt: 1,
    finishedAt: 5,
    steps: [
      {
        id: "think-1",
        order: 0,
        kind: "thinking",
        startedAt: 1,
        updatedAt: 2,
        finishedAt: 2,
        contentOffset: 0,
        reasoningStartOffset: 0,
        reasoningEndOffset: 5,
      },
      {
        id: "tool-1",
        order: 1,
        kind: "tool",
        toolCallId: "call-1",
        toolName: "read_file",
        label: "Read file",
        status: "completed",
        startedAt: 2,
        updatedAt: 3,
        finishedAt: 3,
        contentOffset: 0,
      },
      {
        id: "think-2",
        order: 2,
        kind: "thinking",
        startedAt: 3,
        updatedAt: 4,
        finishedAt: 4,
        contentOffset: 7,
        reasoningStartOffset: 7,
        reasoningEndOffset: 13,
      },
    ],
  };
  const markup = renderToStaticMarkup(
    <MessageList
      chatId="chat-1"
      messages={[
        {
          id: "assistant-1",
          role: "assistant",
          content: "Before.After.",
          reasoning: "First\n\nSecond",
          timeline,
          createdAt: 1,
        },
      ]}
      streamingText={null}
      streamingReasoning={null}
      timeline={null}
      liveSubagents={[]}
      subagentsEnabled={false}
      onOpenSubagent={() => undefined}
      agentActivity={null}
      error={null}
    />,
  );
  const thoughtPositions = [...markup.matchAll(/reasoning-surface/gu)].map((match) => match.index);
  assert.equal(thoughtPositions.length, 2);
  assert.ok(thoughtPositions[0]! < markup.indexOf("activity-feed"));
  assert.ok(markup.indexOf("activity-feed") < markup.indexOf("Before."));
  assert.ok(markup.indexOf("Before.") < thoughtPositions[1]!);
  assert.ok(thoughtPositions[1]! < markup.indexOf("After."));
});

test("a settled response carries a turn footer; the live response does not", () => {
  const markup = renderToStaticMarkup(
    <MessageList
      chatId="chat-1"
      messages={[
        { id: "user-1", role: "user", content: "Summarize", createdAt: 1 },
        {
          id: "assistant-1",
          role: "assistant",
          content: "Here is the summary.",
          createdAt: 2,
          model: "claude-sonnet-4-5",
          turnStats: {
            version: 1,
            startedAt: 10_000,
            finishedAt: 22_400,
            usage: {
              input: 1_200,
              output: 830,
              cacheRead: 11_200,
              cacheWrite: 0,
              total: 13_230,
              requests: 2,
            },
          },
        },
      ]}
      streamingText="Still writing"
      streamingReasoning={null}
      timeline={null}
      liveSubagents={[]}
      subagentsEnabled={false}
      onOpenSubagent={() => undefined}
      agentActivity={null}
      error={null}
    />,
  );
  const footers = [...markup.matchAll(/data-turn-footer="true"/gu)];
  assert.equal(footers.length, 1);
  // The footer belongs to the settled answer, ahead of the live one.
  assert.ok(footers[0]!.index! > markup.indexOf("Here is the summary."));
  assert.ok(footers[0]!.index! < markup.indexOf("streaming-reveal"));
  const footer = markup.slice(footers[0]!.index!, markup.indexOf("</p>", footers[0]!.index!));
  assert.match(footer, /12s/u);
  assert.match(footer, /claude-sonnet-4-5/u);
  assert.match(footer, /12\.4k in · 830 out/u);
  assert.match(
    footer,
    /Response details: Took 12s, Model claude-sonnet-4-5, 12,400 input tokens, 11,200 from cache, 830 output tokens across 2 requests\./u,
  );
});

test("a response with no known facts renders no empty footer", () => {
  const markup = renderToStaticMarkup(
    <MessageList
      chatId="chat-1"
      messages={[
        { id: "assistant-1", role: "assistant", content: "Imported answer.", createdAt: 1 },
      ]}
      streamingText={null}
      streamingReasoning={null}
      timeline={null}
      liveSubagents={[]}
      subagentsEnabled={false}
      onOpenSubagent={() => undefined}
      agentActivity={null}
      error={null}
    />,
  );
  assert.doesNotMatch(markup, /data-turn-footer/u);
});

test("persisted assistant images render inline with an accessible preview action", () => {
  const markup = renderToStaticMarkup(
    <MessageList
      chatId="chat-1"
      messages={[
        {
          id: "assistant-image",
          role: "assistant",
          content: "",
          createdAt: 1,
          attachments: [imageAttachment()],
        },
      ]}
      streamingText={null}
      streamingReasoning={null}
      timeline={null}
      liveSubagents={[]}
      subagentsEnabled={false}
      onOpenSubagent={() => undefined}
      agentActivity={null}
      error={null}
    />,
  );
  assert.match(markup, /data-message-attachments="assistant"/u);
  assert.match(markup, /aria-label="Open preview\.png preview"/u);
  assert.match(markup, /data:image\/png;base64/u);
  assert.doesNotMatch(markup, /file:\/\//u);
});

test("image-only live Pi artifacts render before assistant prose exists", () => {
  const attachment = imageAttachment("live-image");
  const markup = renderToStaticMarkup(
    <MessageList
      chatId="chat-1"
      messages={[]}
      streamingText=""
      streamingReasoning={null}
      streamingArtifacts={[{ version: 1, kind: "image", attachment }]}
      timeline={null}
      liveSubagents={[]}
      subagentsEnabled={false}
      onOpenSubagent={() => undefined}
      agentActivity={null}
      error={null}
    />,
  );
  assert.match(markup, /data-message-attachments="assistant"/u);
  assert.match(markup, /preview\.png/u);
});

test("HTML artifacts render a sandboxed frame chrome before preview loads", () => {
  const markup = renderToStaticMarkup(
    <MessageList
      chatId="chat-html"
      messages={[
        {
          id: "assistant-html",
          role: "assistant",
          content: "",
          createdAt: 1,
          htmlArtifacts: [
            {
              version: 1,
              kind: "html",
              id: "html-1",
              title: "Dependencies",
              mimeType: "text/html",
              size: 12,
              mediaId: "media-1",
            },
          ],
        },
      ]}
      streamingText={null}
      streamingReasoning={null}
      timeline={null}
      liveSubagents={[]}
      subagentsEnabled={false}
      onOpenSubagent={() => undefined}
      agentActivity={null}
      error={null}
    />,
  );
  assert.match(markup, /data-html-artifact="media-1"/u);
  assert.match(markup, /Dependencies/u);
  assert.match(markup, /Loading visualization/u);
  assert.doesNotMatch(markup, /<iframe/u);
  assert.doesNotMatch(markup, /allow-same-origin/u);
  assert.doesNotMatch(markup, /<p>hello/u);
});

const htmlArtifact = (mediaId: string, id: string) => ({
  version: 1 as const,
  kind: "html" as const,
  id,
  title: "Dependencies",
  mimeType: "text/html" as const,
  size: 12,
  mediaId,
});

test("the handoff window keeps exactly one live HTML artifact card", () => {
  // During the reveal handoff the persisted message and the still-mounted
  // streaming row coexist; the live card must win until the row unmounts.
  const markup = renderToStaticMarkup(
    <MessageList
      chatId="chat-html"
      messages={[
        {
          id: "assistant-html",
          role: "assistant",
          content: "Done.",
          createdAt: 1,
          htmlArtifacts: [htmlArtifact("media-1", "html-1")],
        },
      ]}
      streamingText="Done."
      streamingReasoning={null}
      streamingArtifacts={[htmlArtifact("media-1", "html-1")]}
      timeline={null}
      liveSubagents={[]}
      subagentsEnabled={false}
      onOpenSubagent={() => undefined}
      agentActivity={null}
      error={null}
    />,
  );
  assert.equal(markup.match(/data-html-artifact="media-1"/gu)?.length, 1);
});

test("HTML artifact reconciliation keeps one stable transcript key across handoff", () => {
  const live = htmlArtifact("media-1", "html-live");
  const persistedMessage = {
    id: "assistant-html",
    role: "assistant" as const,
    content: "Done.",
    createdAt: 1,
    htmlArtifacts: [htmlArtifact("media-1", "html-persisted")],
  };
  const liveOnly = htmlArtifactTranscriptPlan([], [live], true);
  const duringHandoff = htmlArtifactTranscriptPlan([persistedMessage], [live], true);
  const persistedOnly = htmlArtifactTranscriptPlan([persistedMessage], [], false);

  assert.deepEqual(
    [liveOnly[0]?.key, duringHandoff[0]?.key, persistedOnly[0]?.key],
    ["html:media-1", "html:media-1", "html:media-1"],
  );
  assert.equal(duringHandoff.length, 1);
  assert.equal(duringHandoff[0]?.source, "live");
  assert.equal(duringHandoff[0]?.artifact.id, "html-live");
  assert.equal(liveOnly[0]?.anchor, "streaming");
  assert.equal(persistedOnly[0]?.anchor, "message:assistant-html");
});

test("a same-title replace keeps one card and the persisted copy returns after handoff", () => {
  // The live replace carries the same mediaId with new content, so exactly one
  // card renders; once the streaming row unmounts the persisted card returns.
  const duringReplace = renderToStaticMarkup(
    <MessageList
      chatId="chat-html"
      messages={[
        {
          id: "assistant-html",
          role: "assistant",
          content: "Done.",
          createdAt: 1,
          htmlArtifacts: [htmlArtifact("media-1", "html-1")],
        },
      ]}
      streamingText="Done."
      streamingReasoning={null}
      streamingArtifacts={[htmlArtifact("media-1", "html-2")]}
      timeline={null}
      liveSubagents={[]}
      subagentsEnabled={false}
      onOpenSubagent={() => undefined}
      agentActivity={null}
      error={null}
    />,
  );
  assert.equal(duringReplace.match(/data-html-artifact="media-1"/gu)?.length, 1);

  const afterHandoff = renderToStaticMarkup(
    <MessageList
      chatId="chat-html"
      messages={[
        {
          id: "assistant-html",
          role: "assistant",
          content: "Done.",
          createdAt: 1,
          htmlArtifacts: [htmlArtifact("media-1", "html-2")],
        },
      ]}
      streamingText={null}
      streamingReasoning={null}
      streamingArtifacts={[]}
      timeline={null}
      liveSubagents={[]}
      subagentsEnabled={false}
      onOpenSubagent={() => undefined}
      agentActivity={null}
      error={null}
    />,
  );
  assert.equal(afterHandoff.match(/data-html-artifact="media-1"/gu)?.length, 1);
});

test("the reasoning shimmer returns for a later open thinking step after prose", () => {
  const timeline: GenerationTimeline = {
    version: 3,
    generationId: "generation-1",
    status: "running",
    startedAt: 1,
    steps: [
      {
        id: "think-1",
        order: 0,
        kind: "thinking",
        startedAt: 1,
        updatedAt: 2,
        finishedAt: 2,
        durationMs: 1_000,
      },
      {
        id: "tool-1",
        order: 1,
        kind: "tool",
        toolCallId: "call-1",
        toolName: "read_file",
        label: "Read file",
        status: "completed",
        startedAt: 2,
        updatedAt: 3,
        finishedAt: 3,
      },
      {
        id: "think-2",
        order: 2,
        kind: "thinking",
        startedAt: 3,
        updatedAt: 3,
      },
    ],
  };
  const markup = renderToStaticMarkup(
    <MessageList
      chatId="chat-1"
      messages={[]}
      streamingText="Here is what I found."
      streamingReasoning="First thought"
      streamingArtifacts={[]}
      timeline={timeline}
      liveSubagents={[]}
      subagentsEnabled={false}
      onOpenSubagent={() => undefined}
      agentActivity={null}
      error={null}
    />,
  );
  // The block header shimmers again for the reopened stretch even though the
  // turn already has prose.
  assert.match(markup, /agent-thinking-shimmer/u);
  assert.match(markup, />Thinking</u);
  assert.doesNotMatch(markup, /Thinking…/u);
});

test("settled reasoning uses one duration-labelled disclosure without an activity duplicate", () => {
  const timeline: GenerationTimeline = {
    version: 3,
    generationId: "generation-1",
    status: "completed",
    startedAt: 1,
    finishedAt: 2,
    steps: [
      {
        id: "think-1",
        order: 0,
        kind: "thinking",
        startedAt: 1,
        updatedAt: 2,
        finishedAt: 2,
        durationMs: 1_000,
        contentOffset: 0,
      },
    ],
  };
  const markup = renderToStaticMarkup(
    <MessageList
      chatId="chat-1"
      messages={[]}
      streamingText="Answer"
      streamingReasoning="Stored thought"
      streamingArtifacts={[]}
      timeline={timeline}
      liveSubagents={[]}
      subagentsEnabled={false}
      onOpenSubagent={() => undefined}
      agentActivity={null}
      error={null}
    />,
  );
  assert.match(markup, />Thought briefly</u);
  assert.equal(markup.match(/reasoning-surface/gu)?.length, 1);
  assert.doesNotMatch(markup, /activity-feed/u);
  assert.doesNotMatch(markup, /agent-thinking-shimmer/u);
});

test("a placed HTML artifact renders between the prose around its tool call", () => {
  const renderStep: AgentToolStep = {
    id: "tool-1",
    order: 0,
    kind: "tool",
    toolCallId: "call-1",
    toolName: "render_artifact",
    label: "Render artifact",
    status: "completed",
    startedAt: 1,
    updatedAt: 2,
    finishedAt: 2,
    contentOffset: "Before chart.".length,
  };
  const content = "Before chart. After chart.";
  const message = {
    id: "assistant-placed",
    role: "assistant" as const,
    content,
    createdAt: 1,
    timeline: {
      version: 3 as const,
      generationId: "generation-1",
      status: "completed" as const,
      startedAt: 1,
      finishedAt: 2,
      steps: [renderStep],
    },
    htmlArtifacts: [htmlArtifact("media-placed", "html-placed")],
    htmlArtifactPlacements: [{ mediaId: "media-placed", toolCallId: "call-1" }],
  };
  const render = (placed: boolean) =>
    renderToStaticMarkup(
      <MessageList
        chatId="chat-html"
        messages={[placed ? message : { ...message, htmlArtifactPlacements: undefined }]}
        streamingText={null}
        streamingReasoning={null}
        timeline={null}
        liveSubagents={[]}
        subagentsEnabled={false}
        onOpenSubagent={() => undefined}
        agentActivity={null}
        error={null}
      />,
    );
  const placedMarkup = render(true);
  const frameAt = placedMarkup.indexOf('data-html-artifact="media-placed"');
  assert.ok(frameAt > placedMarkup.indexOf("Before chart."));
  assert.ok(frameAt < placedMarkup.indexOf("After chart."));
  assert.equal(placedMarkup.match(/data-html-artifact="media-placed"/gu)?.length, 1);

  const legacyMarkup = render(false);
  assert.ok(
    legacyMarkup.indexOf('data-html-artifact="media-placed"') >
      legacyMarkup.indexOf("After chart."),
  );
  assert.equal(legacyMarkup.match(/data-html-artifact="media-placed"/gu)?.length, 1);
});

test("an in-flight render_artifact call stays at its tool row", () => {
  const renderStep: AgentToolStep = {
    id: "tool-1",
    order: 0,
    kind: "tool",
    toolCallId: "call-1",
    toolName: "render_artifact",
    label: "Render artifact",
    status: "pending",
    startedAt: 1,
    updatedAt: 1,
  };
  const timeline: GenerationTimeline = {
    version: 3,
    generationId: "generation-1",
    status: "running",
    startedAt: 1,
    steps: [renderStep],
  };
  const markup = renderToStaticMarkup(
    <MessageList
      chatId="chat-html"
      messages={[]}
      streamingText=""
      streamingReasoning={null}
      streamingArtifacts={[]}
      timeline={timeline}
      liveSubagents={[]}
      subagentsEnabled={false}
      onOpenSubagent={() => undefined}
      agentActivity={null}
      error={null}
    />,
  );
  assert.match(markup, /aria-label="Preparing Render artifact"/u);
  assert.doesNotMatch(markup, /reasoning-surface/u);
  assert.match(markup, /agent-thinking-shimmer/u);

  const reasoningMarkup = renderToStaticMarkup(
    <MessageList
      chatId="chat-html"
      messages={[]}
      streamingText=""
      streamingReasoning="Earlier reasoning"
      streamingArtifacts={[]}
      timeline={timeline}
      liveSubagents={[]}
      subagentsEnabled={false}
      onOpenSubagent={() => undefined}
      agentActivity={null}
      error={null}
    />,
  );
  assert.doesNotMatch(reasoningMarkup, />Visualizing</u);
  // The earlier reasoning keeps its own disclosure, closed until the reader opens it.
  assert.match(reasoningMarkup, /data-disclosure-layout="collapsed"/u);
  assert.equal(reasoningMarkup.match(/reasoning-surface/gu)?.length, 1);
  // Once the turn settles the shimmer is gone.
  const settledMarkup = renderToStaticMarkup(
    <MessageList
      chatId="chat-html"
      messages={[]}
      streamingText=""
      streamingReasoning={null}
      streamingArtifacts={[]}
      timeline={{ ...timeline, status: "completed", finishedAt: 2 }}
      liveSubagents={[]}
      subagentsEnabled={false}
      onOpenSubagent={() => undefined}
      agentActivity={null}
      error={null}
    />,
  );
  assert.doesNotMatch(settledMarkup, /Visualizing/u);
});

test("legacy active image MIME is rendered as a file card instead of inline content", () => {
  const svg = Buffer.from('<svg xmlns="http://www.w3.org/2000/svg"></svg>');
  const markup = renderToStaticMarkup(
    <MessageBubble
      role="user"
      content=""
      attachments={[
        {
          id: "legacy-svg",
          name: "legacy.svg",
          mimeType: "image/svg+xml",
          kind: "image",
          size: svg.length,
          data: svg.toString("base64"),
        },
      ]}
    />,
  );
  assert.match(markup, /legacy\.svg/u);
  assert.doesNotMatch(markup, /data:image\/svg\+xml/u);
});

test("an image that fails browser decoding degrades to the safe attachment card", () => {
  const attachment = imageAttachment();
  const partition = partitionMessageAttachments([attachment], new Set([attachment.id]));
  assert.equal(partition.images.length, 0);
  assert.deepEqual(partition.files, [attachment]);
});

test("preview focus follows the same attachment across live-to-persisted handoff", () => {
  const trigger = (id: string, isConnected: boolean): HTMLButtonElement =>
    ({
      isConnected,
      dataset: { attachmentPreviewId: id },
    }) as unknown as HTMLButtonElement;
  const original = trigger("image-1", true);
  assert.equal(resolveAttachmentPreviewTrigger("image-1", original, []), original);

  const disconnectedLiveTrigger = trigger("image-1", false);
  const persistedTrigger = trigger("image-1", true);
  assert.equal(
    resolveAttachmentPreviewTrigger("image-1", disconnectedLiveTrigger, [persistedTrigger]),
    persistedTrigger,
  );
});

test("assistant prose and activity render in chronological order with one copy action", () => {
  const content = "Before.\n\nBetween.\n\nAfter.";
  const tool = (
    order: number,
    contentOffset: number,
    toolName: string,
    target: string,
  ): AgentToolStep => ({
    id: `tool-${order + 1}`,
    order,
    kind: "tool",
    toolCallId: `call-${order + 1}`,
    toolName,
    label: toolName,
    status: "completed",
    startedAt: order + 1,
    updatedAt: order + 1,
    finishedAt: order + 1,
    contentOffset,
    target,
  });
  const timeline: GenerationTimeline = {
    version: 3,
    generationId: "generation-1",
    status: "completed",
    startedAt: 1,
    finishedAt: 3,
    steps: [
      tool(0, "Before.".length, "read_file", "first.txt"),
      tool(1, "Before.\n\nBetween.".length, "edit_file", "second.txt"),
    ],
  };
  const markup = renderToStaticMarkup(
    <MessageList
      chatId="chat-1"
      messages={[
        {
          id: "assistant-1",
          role: "assistant",
          content,
          createdAt: 1,
          timeline,
        },
      ]}
      streamingText={null}
      streamingReasoning={null}
      timeline={null}
      liveSubagents={[]}
      subagentsEnabled={false}
      onOpenSubagent={() => undefined}
      agentActivity={null}
      error={null}
    />,
  );

  const before = markup.indexOf("Before.");
  const firstTool = markup.indexOf("first.txt");
  const between = markup.indexOf("Between.");
  const secondTool = markup.indexOf("second.txt");
  const after = markup.indexOf("After.");
  assert.ok(before >= 0 && before < firstTool);
  assert.ok(firstTool < between);
  assert.ok(between < secondTool);
  assert.ok(secondTool < after);
  assert.equal((markup.match(/aria-label="Copy message"/gu) ?? []).length, 1);
});

test("assistant images follow chronological prose and display activity", () => {
  const content = "I rendered the preview.";
  const timeline: GenerationTimeline = {
    version: 3,
    generationId: "generation-with-image",
    status: "completed",
    startedAt: 1,
    finishedAt: 2,
    steps: [
      {
        id: "display-step",
        order: 0,
        kind: "tool",
        toolCallId: "display-call",
        toolName: "display_image",
        label: "Display Image",
        status: "completed",
        startedAt: 1,
        updatedAt: 2,
        finishedAt: 2,
        contentOffset: content.length,
        target: "preview.png",
      },
    ],
  };
  const markup = renderToStaticMarkup(
    <MessageList
      chatId="chat-1"
      messages={[
        {
          id: "assistant-image-order",
          role: "assistant",
          content,
          createdAt: 1,
          timeline,
          attachments: [imageAttachment()],
        },
      ]}
      streamingText={null}
      streamingReasoning={null}
      timeline={null}
      liveSubagents={[]}
      subagentsEnabled={false}
      onOpenSubagent={() => undefined}
      agentActivity={null}
      error={null}
    />,
  );

  const prose = markup.indexOf(content);
  const activity = markup.indexOf("preview.png");
  const image = markup.indexOf('data-message-attachments="assistant"');
  assert.ok(prose >= 0 && prose < activity);
  assert.ok(activity < image);
});

test("persisted assistant failure renders once with fixed private-safe copy", () => {
  const markup = renderToStaticMarkup(
    <MessageList
      chatId="chat-1"
      messages={[
        {
          id: "assistant-failed",
          role: "assistant",
          content: "Saved partial response",
          createdAt: 1,
          providerFailure: {
            version: 1,
            category: "network",
            attempts: 2,
            retryExhausted: true,
          },
        },
      ]}
      streamingText={null}
      streamingReasoning={null}
      timeline={null}
      liveSubagents={[]}
      subagentsEnabled={false}
      onOpenSubagent={() => undefined}
      agentActivity={null}
      error={null}
    />,
  );

  assert.equal((markup.match(/data-provider-failure="network"/gu) ?? []).length, 1);
  assert.match(markup, /role="alert"/u);
  assert.match(markup, /aria-atomic="true"/u);
  assert.equal((markup.match(/Generation failed/gu) ?? []).length, 1);
  assert.match(markup, /after retrying/iu);
});

const readAloud = {
  active: true,
  phase: "playing" as const,
  omissions: ["Code blocks skipped"],
  onActivate: () => undefined,
  onStop: () => undefined,
  onTogglePause: () => undefined,
};

test("read aloud is a response footer action after copy, never a user or code-copy action", () => {
  const assistant = renderToStaticMarkup(
    <MessageBubble role="assistant" content="Answer" readAloud={readAloud} />,
  );
  assert.ok(
    assistant.indexOf('aria-label="Copy message"') <
      assistant.indexOf('aria-label="Stop reading aloud"'),
  );
  assert.match(assistant, /aria-label="Pause reading aloud"/u);
  assert.match(assistant, /Code blocks skipped/u);
  assert.match(assistant, /focus-visible:outline-focus-ring/u);
  assert.doesNotMatch(assistant, /1 section skipped/u);
  const user = renderToStaticMarkup(
    <MessageBubble role="user" content="Question" readAloud={readAloud} />,
  );
  assert.doesNotMatch(user, /reading aloud/u);
  const code = renderToStaticMarkup(
    <MessageBubble role="assistant" content={"```ts\nconst a = 1;\n```"} />,
  );
  assert.doesNotMatch(code, /reading aloud/u);
});

test("only the selected latest response tail has a speaker, with or without a timeline", () => {
  for (const withTimeline of [false, true]) {
    const markup = renderToStaticMarkup(
      <MessageList
        chatId="chat-1"
        messages={[
          { id: "old", role: "assistant", content: "Historical", createdAt: 1 },
          { id: "user", role: "user", content: "Question", createdAt: 2 },
          {
            id: "latest",
            role: "assistant",
            content: "Before.After.",
            createdAt: 3,
            ...(withTimeline
              ? {
                  timeline: {
                    version: 3 as const,
                    generationId: "g",
                    status: "completed" as const,
                    startedAt: 1,
                    finishedAt: 3,
                    steps: [
                      {
                        id: "tool",
                        order: 0,
                        kind: "tool" as const,
                        toolCallId: "call",
                        toolName: "read_file",
                        label: "Read file",
                        status: "completed" as const,
                        startedAt: 1,
                        updatedAt: 2,
                        finishedAt: 2,
                        contentOffset: 7,
                      },
                    ],
                  },
                }
              : {}),
          },
        ]}
        streamingText={null}
        streamingReasoning={null}
        timeline={null}
        liveSubagents={[]}
        subagentsEnabled={false}
        onOpenSubagent={() => undefined}
        agentActivity={null}
        error={null}
        readAloudMessageId="latest"
        readAloud={readAloud}
      />,
    );
    assert.equal((markup.match(/aria-label="Stop reading aloud"/gu) ?? []).length, 1);
    assert.ok(markup.indexOf('aria-label="Stop reading aloud"') > markup.indexOf("After."));
  }
});

test("paused speech keeps both Resume and Stop available", () => {
  const markup = renderToStaticMarkup(
    <MessageBubble
      role="assistant"
      content="Answer"
      readAloud={{ ...readAloud, phase: "paused" }}
    />,
  );
  assert.match(markup, /aria-label="Resume reading aloud"/u);
  assert.match(markup, /aria-label="Stop reading aloud"/u);
  assert.match(markup, /data-active="true"/u);
});

test("a live generation error is announced as an alert with its reason", () => {
  const markup = renderToStaticMarkup(
    <MessageList
      chatId="chat-1"
      messages={[]}
      streamingText={null}
      streamingReasoning={null}
      timeline={null}
      liveSubagents={[]}
      subagentsEnabled={false}
      onOpenSubagent={() => undefined}
      agentActivity={null}
      error="The model server closed the connection."
    />,
  );

  const alert = markup.match(
    /<[^>]*role="alert"[^>]*>([\s\S]*?)The model server closed the connection\./u,
  );
  assert.ok(alert, "the failure reason sits inside the alert region");
  assert.match(alert[0], /Generation failed/u);
});

test("settled turns offer fork actions only when the chat can fork", () => {
  const render = (props: { onFork?: () => void; forkDisabledReason?: string | null }) =>
    renderToStaticMarkup(
      <MessageList
        chatId="chat-1"
        messages={[
          { id: "user-1", role: "user", content: "First question", createdAt: 1 },
          { id: "assistant-1", role: "assistant", content: "First answer", createdAt: 2 },
          { id: "user-2", role: "user", content: "Second question", createdAt: 3 },
        ]}
        streamingText="Still writing"
        streamingReasoning={null}
        timeline={null}
        liveSubagents={[]}
        subagentsEnabled={false}
        onOpenSubagent={() => undefined}
        agentActivity={null}
        error={null}
        {...props}
      />,
    );

  const enabled = render({ onFork: () => undefined });
  // Each sent prompt can be edited in a fork; only the settled reply forks after itself.
  assert.equal((enabled.match(/aria-label="Edit in fork"/gu) ?? []).length, 2);
  assert.equal((enabled.match(/aria-label="Fork from here"/gu) ?? []).length, 1);
  const forkAt = enabled.indexOf('aria-label="Fork from here"');
  assert.ok(forkAt > enabled.indexOf("First answer"));
  assert.ok(forkAt < enabled.indexOf("Second question"));
  assert.doesNotMatch(enabled, /aria-disabled="true"[^>]*data-fork-action/u);

  const busy = render({
    onFork: () => undefined,
    forkDisabledReason: "Finish the current response",
  });
  assert.equal((busy.match(/aria-disabled="true"/gu) ?? []).length, 3);
  assert.equal((busy.match(/title="Finish the current response"/gu) ?? []).length, 3);

  assert.doesNotMatch(render({}), /data-fork-action/u);
});

test("settled replies without prose still offer Fork from here", () => {
  const toolOnly: GenerationTimeline = {
    version: 3,
    generationId: "generation-tool-only",
    status: "completed",
    startedAt: 1,
    steps: [
      {
        id: "tool-1",
        order: 0,
        kind: "tool",
        toolCallId: "call-1",
        toolName: "read_file",
        label: "Read file",
        status: "completed",
        startedAt: 1,
        updatedAt: 2,
        finishedAt: 2,
      },
    ],
  };
  const markup = renderToStaticMarkup(
    <MessageList
      chatId="chat-1"
      messages={[
        { id: "user-1", role: "user", content: "Draw it", createdAt: 1 },
        {
          id: "assistant-image",
          role: "assistant",
          content: "",
          createdAt: 2,
          attachments: [imageAttachment()],
        },
        { id: "user-2", role: "user", content: "Check the file", createdAt: 3 },
        { id: "assistant-tool", role: "assistant", content: "", createdAt: 4, timeline: toolOnly },
      ]}
      streamingText={null}
      streamingReasoning={null}
      timeline={null}
      liveSubagents={[]}
      subagentsEnabled={false}
      onOpenSubagent={() => undefined}
      agentActivity={null}
      error={null}
      onFork={() => undefined}
    />,
  );
  assert.equal((markup.match(/aria-label="Fork from here"/gu) ?? []).length, 2);
  // With no prose there is nothing to copy; only the two prompts keep Copy.
  assert.equal((markup.match(/aria-label="Copy message"/gu) ?? []).length, 2);
});

test("a fork's summary card sits after its last copied message", () => {
  const markup = renderToStaticMarkup(
    <MessageList
      chatId="fork-1"
      messages={[
        { id: "user-1", role: "user", content: "Copied question", createdAt: 1 },
        { id: "assistant-1", role: "assistant", content: "Copied answer", createdAt: 2 },
        { id: "user-2", role: "user", content: "New question in the fork", createdAt: 3 },
      ]}
      streamingText={null}
      streamingReasoning={null}
      timeline={null}
      liveSubagents={[]}
      subagentsEnabled={false}
      onOpenSubagent={() => undefined}
      agentActivity={null}
      error={null}
      forkSummary={{
        afterMessageId: "assistant-1",
        node: <aside data-testid="fork-summary">Summary</aside>,
      }}
    />,
  );
  const card = markup.indexOf('data-testid="fork-summary"');
  assert.ok(card > markup.indexOf("Copied answer"));
  assert.ok(card < markup.indexOf("New question in the fork"));
  assert.equal((markup.match(/data-testid="fork-summary"/gu) ?? []).length, 1);
});

test("user messages render read-only grabbed element chips and filter linked grab thumbnails from MessageAttachments", () => {
  const thumb = imageAttachment("grab-thumb_el-hero");
  const photo = imageAttachment("user-photo-1");
  const element = {
    version: 1 as const,
    id: "el-hero",
    label: "<LandingHeroClient />",
    framework: "react" as const,
    componentName: "LandingHeroClient",
    tagName: "section",
    selector: "main > section.hero",
    htmlSnippet: "<section></section>",
    boundingBox: { x: 0, y: 0, width: 640, height: 240 },
    pageUrl: "http://localhost:3000/",
    thumbnailAttachmentId: "grab-thumb_el-hero",
    capturedAt: 1,
  };

  const partitioned = partitionMessageAttachments([thumb, photo]);
  assert.deepEqual(
    partitioned.images.map((item) => item.attachment.id),
    ["user-photo-1"],
    "grab-thumb_* is omitted from generic image attachment partitioning",
  );

  const markup = renderToStaticMarkup(
    <MessageBubble
      role="user"
      content="Tighten the spacing here."
      attachments={[thumb, photo]}
      grabbedElements={[element]}
    />,
  );
  assert.match(markup, /data-grabbed-element-chip="el-hero"/u);
  assert.match(markup, /&lt;LandingHeroClient \/&gt;/u);
  assert.doesNotMatch(markup, /data-grabbed-element-remove/u, "transcript chip is read-only");
  assert.doesNotMatch(
    markup,
    /data-attachment-preview-id="grab-thumb_el-hero"/u,
    "linked thumbnail does not duplicate as photo card",
  );
  assert.match(
    markup,
    /data-attachment-preview-id="user-photo-1"/u,
    "ordinary user photo stays visible",
  );
});

test("MessageList renders the full long transcript during SSR when window is undefined", () => {
  assert.equal(typeof window, "undefined");
  const messages = Array.from({ length: 50 }, (_, index) => ({
    id: `ssr-msg-${index}`,
    role: index % 2 === 0 ? ("user" as const) : ("assistant" as const),
    content: `SSR message [${index}]`,
    createdAt: index + 1,
  }));
  const markup = renderToStaticMarkup(
    <MessageList
      chatId="ssr-long-thread"
      messages={messages}
      streamingText={null}
      streamingReasoning={null}
      timeline={null}
      liveSubagents={[]}
      subagentsEnabled={false}
      onOpenSubagent={() => undefined}
      agentActivity={null}
      error={null}
    />,
  );
  for (let index = 0; index < 50; index += 1) {
    assert.ok(markup.includes(`SSR message [${index}]`), `missing SSR message ${index}`);
  }
});
