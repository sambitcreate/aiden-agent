import assert from "node:assert/strict";
import test from "node:test";
import type { Message, ToolResultMessage } from "@earendil-works/pi-ai";
import {
  measureInlineMedia,
  OLDER_BROWSER_SCREENSHOT_NOTE,
  OLDER_COMPUTER_SCREENSHOT_NOTE,
  OLDER_TOOL_IMAGE_NOTE,
  OLDER_USER_IMAGE_NOTE,
  SCREENSHOT_TRIM_LIMITS,
  trimScreenshots,
} from "./screenshot-trimming.js";

const MIB = 1024 * 1024;

function call(id: string, toolName: string): Message {
  return {
    role: "assistant",
    content: [{ type: "toolCall", id, name: toolName, arguments: {} }],
    api: "anthropic-messages",
    provider: "anthropic",
    model: "faux",
    usage: {
      input: 0,
      output: 0,
      cacheRead: 0,
      cacheWrite: 0,
      totalTokens: 0,
      cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0 },
    },
    stopReason: "toolUse",
    timestamp: 0,
  };
}

function screenshot(id: string, toolName: string, data: string): ToolResultMessage {
  return {
    role: "toolResult",
    toolCallId: id,
    toolName,
    content: [
      { type: "text", text: `${id} done` },
      { type: "image", data, mimeType: "image/png" },
    ],
    isError: false,
    timestamp: 0,
  };
}

/** Each screenshot's data, in the order the request carries them. */
function carried(messages: readonly Message[]): string[] {
  return messages.flatMap((message) =>
    message.role === "toolResult"
      ? message.content.flatMap((part) => (part.type === "image" ? [part.data] : []))
      : [],
  );
}

/**
 * Feeds screenshots one step at a time, as a tool loop does, and returns each
 * step's request together with the steps whose request edited an earlier message.
 */
function run(datas: readonly string[], toolName = "computer_use") {
  const transcript: Message[] = [{ role: "user", content: "Watch the screen.", timestamp: 0 }];
  const requests: Array<readonly Message[]> = [];
  const edited: number[] = [];
  datas.forEach((data, index) => {
    transcript.push(call(`shot-${index}`, toolName), screenshot(`shot-${index}`, toolName, data));
    // Each request is its own array, as the agent loop builds one per step.
    const request = trimScreenshots([...transcript]);
    const previous = requests[requests.length - 1];
    if (
      previous &&
      previous.some((message, at) => JSON.stringify(message) !== JSON.stringify(request[at]))
    ) {
      edited.push(index + 1);
    }
    requests.push(request);
  });
  return { requests, edited, transcript };
}

test("screenshots are cut only at the count limit, and each cut keeps the newest three", () => {
  const datas = Array.from({ length: 24 }, (_, index) => `png-${index + 1}`);
  const { requests, edited, transcript } = run(datas);
  // Kept screenshots grow to eight; the ninth cuts them to three, so the next
  // cut lands six screenshots later.
  assert.deepEqual(edited, [9, 15, 21], "earlier messages change only at a cut");
  for (const step of edited) {
    assert.deepEqual(
      carried(requests[step - 1]!),
      datas.slice(step - 3, step),
      `step ${step} keeps the newest three`,
    );
  }
  for (let step = 1; step <= 8; step += 1) {
    assert.deepEqual(
      carried(requests[step - 1]!),
      datas.slice(0, step),
      `step ${step} carries every screenshot`,
    );
  }
  assert.deepEqual(
    carried(requests[13]!),
    datas.slice(6, 14),
    "between cuts the kept ones only grow",
  );

  // A cut screenshot always becomes the same bytes: the note in its place,
  // with the result's own text kept.
  const last = requests[requests.length - 1]!;
  const first = last[2] as ToolResultMessage;
  assert.deepEqual(first.content, [
    { type: "text", text: "shot-0 done" },
    { type: "text", text: OLDER_COMPUTER_SCREENSHOT_NOTE },
  ]);
  assert.equal(
    JSON.stringify(trimScreenshots(transcript)),
    JSON.stringify(last),
    "the same history renders the same request",
  );
  assert.equal(carried(transcript).length, 24, "the transcript keeps every screenshot");
});

test("screenshots are cut at the byte limit too, down to what fits in the smaller budget", () => {
  // Three MiB each: the sixth passes 15 MiB and the cut keeps the newest two
  // (three would pass 8 MiB). Three more fit, and the tenth passes 15 MiB again.
  const datas = Array.from({ length: 10 }, (_, index) => String(index).repeat(3 * MIB));
  const { requests, edited } = run(datas, "browser_snapshot");
  assert.deepEqual(edited, [6, 10]);
  for (const step of edited) {
    const kept = carried(requests[step - 1]!);
    assert.deepEqual(kept, datas.slice(step - 2, step), `step ${step} keeps the newest two`);
    assert.ok(kept.join("").length <= SCREENSHOT_TRIM_LIMITS.keepBytes);
    assert.ok(kept.length <= SCREENSHOT_TRIM_LIMITS.keepImages);
  }
  const notes = requests[9]!.flatMap((message) =>
    message.role === "toolResult"
      ? message.content.filter(
          (part) => part.type === "text" && part.text === OLDER_BROWSER_SCREENSHOT_NOTE,
        )
      : [],
  );
  assert.equal(notes.length, 8, "each cut browser screenshot leaves the browser note");
});

test("the newest screenshot stays even when it alone passes both limits", () => {
  const huge = "x".repeat(20 * MIB);
  const { requests, edited } = run(["small-1", "small-2", huge]);
  assert.deepEqual(edited, [3]);
  assert.deepEqual(carried(requests[2]!), [huge]);
});

test("all inline images (user attachments, screenshot tools, and other tools) share one rolling budget with distinct notes", () => {
  const transcript: Message[] = [
    {
      role: "user",
      content: [
        { type: "text", text: "Look." },
        { type: "image", data: "person", mimeType: "image/png" },
      ],
      timestamp: 0,
    },
  ];
  const tools = ["computer_use", "browser_snapshot", "computer", "canvas_read"];
  for (let index = 0; index < 8; index += 1) {
    const toolName = tools[index % tools.length]!;
    transcript.push(
      call(`shot-${index}`, toolName),
      screenshot(`shot-${index}`, toolName, `png-${index}`),
    );
  }
  // 1 user image + 8 tool images = 9 images -> crosses maxImages (8) and cuts to newest 3.
  const request = trimScreenshots(transcript);
  const keptImages = request.flatMap((message) =>
    (message.role === "user" || message.role === "toolResult") && Array.isArray(message.content)
      ? message.content.flatMap((part) => (part.type === "image" ? [part.data] : []))
      : [],
  );
  assert.deepEqual(
    keptImages,
    ["png-5", "png-6", "png-7"],
    "nine images across user attachments and tools make one cut keeping the newest three",
  );
  assert.deepEqual(request[0], {
    role: "user",
    content: [
      { type: "text", text: "Look." },
      { type: "text", text: OLDER_USER_IMAGE_NOTE },
    ],
    timestamp: 0,
  });
  // Stored transcript is never mutated.
  assert.equal((transcript[0] as { content: Array<{ type: string }> }).content[1]?.type, "image");
  const notes = request.flatMap((message) =>
    message.role === "toolResult"
      ? message.content.flatMap((part) =>
          part.type === "text" && part.text.startsWith("An older")
            ? [`${message.toolName}: ${part.text}`]
            : [],
        )
      : [],
  );
  assert.deepEqual(notes, [
    `computer_use: ${OLDER_COMPUTER_SCREENSHOT_NOTE}`,
    `browser_snapshot: ${OLDER_BROWSER_SCREENSHOT_NOTE}`,
    `computer: ${OLDER_COMPUTER_SCREENSHOT_NOTE}`,
    `canvas_read: ${OLDER_TOOL_IMAGE_NOTE}`,
    `computer_use: ${OLDER_COMPUTER_SCREENSHOT_NOTE}`,
  ]);
  assert.deepEqual(measureInlineMedia(transcript), {
    imageCount: 9,
    totalBytes: "person".length + 8 * "png-0".length,
  });
  assert.deepEqual(measureInlineMedia(request), {
    imageCount: 3,
    totalBytes: 3 * "png-5".length,
  });
});

test("learned limits with allowDropAll can drop even a single oversized image", () => {
  const transcript: Message[] = [
    {
      role: "user",
      content: [
        { type: "text", text: "Inspect." },
        { type: "image", data: "x".repeat(4 * MIB), mimeType: "image/png" },
      ],
      timestamp: 0,
    },
  ];
  const trimmed = trimScreenshots(transcript, undefined, {
    maxImages: 8,
    maxBytes: 2 * MIB,
    keepImages: 3,
    keepBytes: Math.floor(1.5 * MIB),
    allowDropAll: true,
  });
  assert.deepEqual(measureInlineMedia(trimmed), { imageCount: 0, totalBytes: 0 });
});

test("learned byte limits keep the newest image whenever it alone fits the trigger", () => {
  const transcript: Message[] = [
    {
      role: "user",
      content: [
        { type: "text", text: "Older." },
        { type: "image", data: "old".repeat(2 * MIB), mimeType: "image/png" },
      ],
      timestamp: 0,
    },
    {
      role: "user",
      content: [
        { type: "text", text: "Newer." },
        { type: "image", data: "new".repeat(MIB), mimeType: "image/png" },
      ],
      timestamp: 1,
    },
  ];
  const trimmed = trimScreenshots(transcript, undefined, {
    maxImages: 8,
    maxBytes: 4 * MIB,
    keepImages: 3,
    keepBytes: 3 * MIB,
    allowDropAll: true,
  });
  assert.deepEqual(measureInlineMedia(trimmed), { imageCount: 1, totalBytes: 3 * MIB });
  const carriedData = trimmed.flatMap((message) =>
    message.role === "user" && Array.isArray(message.content)
      ? message.content.flatMap((part) => (part.type === "image" ? [part.data] : []))
      : [],
  );
  assert.deepEqual(carriedData, ["new".repeat(MIB)], "the newest fitting image is kept");

  const single = trimScreenshots(transcript.slice(1), undefined, {
    maxImages: 8,
    maxBytes: 4 * MIB,
    keepImages: 3,
    keepBytes: 3 * MIB,
    allowDropAll: true,
  });
  assert.equal(single[0], transcript[1], "a single image within the trigger is not cut");
});
