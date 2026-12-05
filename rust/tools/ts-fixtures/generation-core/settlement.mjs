// Byte goldens for aiden-generation-core's settlement and message shaping: every
// `decideGenerationTerminal` outcome over the full input matrix, the order `settleGenerationOwnership`
// runs its steps in, the IPC notification channel list (renderer/preload-channels.ts), and
// `chatMessageToPiMessage` / `chatUserTextWithAttachments` outputs for chats without grabbed
// browser elements. Read-only over the repo; writes rust/parity/fixtures/generation-core/settlement.json.
//
// Run from the repository root: node --import tsx rust/tools/ts-fixtures/generation-core/settlement.mjs

import { join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { generationCorePreflight } from "./lib/preflight.mjs";
import { repoRoot } from "../lib/preflight.mjs";
import { writeFixture } from "../lib/fixture.mjs";

generationCorePreflight();

const settlement = await import(pathToFileURL(join(repoRoot, "main/services/generation-settlement.ts")).href);
const channels = await import(pathToFileURL(join(repoRoot, "renderer/preload-channels.ts")).href);
const messages = await import(pathToFileURL(join(repoRoot, "main/services/generation-messages.ts")).href);

const runtimes = [
  { kind: "completed" },
  { kind: "app_cancelled" },
  { kind: "host_failed" },
  { kind: "provider_failed" },
  { kind: "provider_failed", reason: "output-limit" },
  { kind: "provider_failed", reason: "context-overflow" },
  { kind: "provider_failed", reason: "compaction-failed" },
  { kind: "provider_failed", reason: "interrupted" },
  { kind: "provider_failed", reason: "anything-else" },
];
const decisions = [];
for (const runtime of runtimes) {
  for (const emergencyError of [null, undefined, "Too large.", ""]) {
    for (const spendingRefusal of [undefined, "Spending limit reached.", ""]) {
      for (const wasCancelled of [false, true]) {
        for (const visible of [false, true]) {
          let read = false;
          const decision = settlement.decideGenerationTerminal({
            runtime,
            emergencyError,
            spendingRefusal,
            wasCancelled,
            hasVisibleOutput: () => {
              read = true;
              return visible;
            },
          });
          decisions.push({
            runtime,
            emergencyError: emergencyError === undefined ? "<undefined>" : emergencyError,
            spendingRefusal: spendingRefusal ?? "<undefined>",
            wasCancelled,
            hasVisibleOutput: visible,
            readVisibleOutput: read,
            output: JSON.stringify(decision),
          });
        }
      }
    }
  }
}

// The step order of one settlement, as names.
const order = [];
const owners = new Map();
const entry = {
  releaseSkillReservation: () => order.push("releaseSkillReservation"),
  releaseBotAuthority: () => order.push("releaseBotAuthority"),
  removeOwnerInvalidation: () => order.push(`removeOwnerInvalidation(owned=${owners.has("s")})`),
};
owners.set("s", entry);
settlement.settleGenerationOwnership("s", entry, owners, {
  forgetApprovedArtifacts: () => order.push(`forgetApprovedArtifacts(owned=${owners.has("s")})`),
  releaseApprovals: () => order.push("releaseApprovals"),
  releaseQuestionnaires: () => order.push("releaseQuestionnaires"),
  broadcastSettled: () => order.push(`broadcastSettled(owned=${owners.has("s")})`),
});

const model = { id: "test", name: "Test", api: "openai-completions", provider: "test", baseUrl: "https://example.test/v1" };
const textFile = { id: "text", name: "note.txt", mimeType: "text/plain", kind: "text", size: 4, text: "note" };
const image = { id: "image", name: "capture.png", mimeType: "image/png", kind: "image", size: 4, data: "IMAGE_SENTINEL" };
const lost = { id: "lost/id with spaces", name: "receipt.png", mimeType: "image/png", kind: "image", size: 70, sha256: "e".repeat(64) };
const snapshot = { id: `visual-snapshot_${"a".repeat(64)}`, name: "visual.png", mimeType: "image/png", kind: "image", size: 4, data: "SNAP" };
const emptyText = { id: "empty", name: "empty.txt", mimeType: "text/plain", kind: "text", size: 0, text: "" };
const chatMessages = [
  { id: "m1", role: "user", content: "Inspect this.", createdAt: 10, attachments: [textFile, image] },
  { id: "m2", role: "user", content: "What is in this?", createdAt: 11, attachments: [lost] },
  { id: "m3", role: "user", content: "", createdAt: 12, attachments: [image, lost, emptyText] },
  { id: "m4", role: "user", content: "plain", createdAt: 13 },
  { id: "m5", role: "user", content: "plain", createdAt: 14, attachments: [] },
  { id: "m6", role: "assistant", content: "Persisted response", createdAt: 15 },
  { id: "m7", role: "assistant", content: "  ", createdAt: 16, attachments: [image, snapshot, { ...image, id: "image-2" }] },
  { id: "m8", role: "assistant", content: "", createdAt: 17, attachments: [snapshot] },
  { id: "m9", role: "assistant", content: "", createdAt: 18, attachments: [textFile] },
  { id: "m10", role: "assistant", content: "x", createdAt: 19, pi: { role: "assistant", content: [{ type: "text", text: "canonical" }], api: "anthropic-messages", provider: "anthropic", model: "claude", usage: { input: 1, output: 1, cacheRead: 0, cacheWrite: 0, totalTokens: 2, cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0 } }, stopReason: "stop", timestamp: 5 } },
  { id: "m11", role: "system", content: "system note", createdAt: 20, attachments: [textFile] },
];
const piMessages = [];
for (const message of chatMessages) {
  for (const supportsImages of [true, false]) {
    for (const current of [undefined, "<skill name=\"Review\">S</skill>\n\nInspect this."]) {
      piMessages.push({
        message,
        supportsImages,
        ...(current === undefined ? {} : { currentTurnContent: current }),
        output: JSON.stringify(messages.chatMessageToPiMessage(message, model, supportsImages, current)),
      });
    }
  }
}
const userTexts = [
  ["12345", undefined, 4],
  ["tail", [textFile, image], 30],
  ["tail", [textFile, image], 100],
  ["", [textFile, { ...textFile, id: "t2", name: "two.txt", text: "two" }], 1000],
  ["", undefined, 0],
  ["héllo", [textFile], 31],
  ["héllo", [textFile], 32],
].map(([content, attachments, maxBytes]) => {
  try {
    return { content, attachments: attachments ?? null, maxBytes, output: messages.chatUserTextWithAttachments(content, attachments, maxBytes) };
  } catch (error) {
    return { content, attachments: attachments ?? null, maxBytes, error: `${error.name}:${error.code}:${error.message}` };
  }
});

const path = writeFixture("generation-core", "settlement.json", fileURLToPath(import.meta.url), {
  decisions,
  settleOrder: order,
  notificationChannels: [...channels.NOTIFICATION_CHANNEL_VALUES],
  piMessages,
  userTexts,
});
console.log(`wrote ${path}`);
