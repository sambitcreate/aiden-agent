// Copy goldens for the transcript-core shard (aiden-composer-core and aiden-slash): composer
// placeholders, queue errors and run-input receipts, ask_user_question summaries, the image-attach
// notice, and the slash catalog's user-facing names. Every string comes from calling or reading
// the shipped TS module, never from its source text; strings that live only inside React
// components (message-bubble, copy-button, transcript-image) are not importable here and stay
// covered by the Rust string constants' own tests.
// Read-only over the repo; writes rust/parity/fixtures/transcript-core/copy.json.
//
// Run from the repository root: node --import tsx rust/tools/ts-fixtures/transcript-core/copy.mjs

/* global console */

import { join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { transcriptCorePreflight } from "./lib/preflight.mjs";
import { repoRoot } from "../lib/preflight.mjs";
import { writeFixture } from "../lib/fixture.mjs";

transcriptCorePreflight();

const load = (path) => import(pathToFileURL(join(repoRoot, path)).href);
const placeholder = await load("renderer/lib/composer-placeholder.ts");
const queue = await load("renderer/lib/chat-message-queue.ts");
const attach = await load("renderer/lib/composer-attach.ts");
const askUser = await load("renderer/shared/ask-user-question.ts");
const slash = await load("renderer/shared/slash-commands.ts");

/** The message a queue `add` throws, or null when it succeeds. */
function addError(target, message) {
  try {
    target.add(message);
    return null;
  } catch (error) {
    return error instanceof Error ? error.message : String(error);
  }
}

const textMessage = (id, text) => ({ id, text, attachments: [] });
const full = new queue.ChatMessageQueue();
for (let index = 0; index < 20; index += 1) full.add(textMessage(`m${index}`, "hi"));
const queueErrors = {
  empty: addError(new queue.ChatMessageQueue(), textMessage("a", "  ")),
  textTooLarge: addError(new queue.ChatMessageQueue(), textMessage("a", "x".repeat(1024 * 1024 + 1))),
  tooManyMessages: addError(full, textMessage("m20", "one more")),
};

const reasons = ["run_not_active", "cancelled", "capacity", "invalid", null];
const runInput = {
  steerRejection: reasons.map((reason) => ({ reason, text: queue.steerRejectionMessage(reason ?? undefined) })),
  committedNotice: reasons.map((reason) => ({ reason, text: queue.committedRunInputNotice(reason ?? undefined) })),
  lateSteerQueued: { paused: queue.lateSteerQueuedNotice(true), running: queue.lateSteerQueuedNotice(false) },
};

const prompt = {
  version: 1,
  promptId: "q-1",
  streamId: "s-1",
  toolCallId: "call-1",
  questions: [
    {
      question: "Which database should the service use?",
      header: "Database",
      multiSelect: false,
      options: [
        { label: "Postgres (Recommended)", description: "Relational and familiar." },
        { label: "SQLite", description: "One file, no server." },
      ],
    },
    {
      question: "Which platforms ship first?",
      header: "Platforms",
      multiSelect: true,
      options: [
        { label: "macOS", description: "Desktop." },
        { label: "Linux", description: "Servers." },
        { label: "Windows", description: "Desktop." },
      ],
    },
  ],
};
const answerSets = {
  none: [],
  option: [{ questionIndex: 0, kind: "option", answer: "Postgres (Recommended)" }],
  all: [
    { questionIndex: 0, kind: "custom", answer: "Use DuckDB for analytics." },
    { questionIndex: 1, kind: "multi", selected: ["macOS", "Linux"] },
  ],
};
const parsedPrompt = askUser.parseAskUserQuestionPrompt(prompt);
if (!parsedPrompt) throw new Error("ask_user_question fixture prompt does not parse");
const askUserCases = [];
for (const [name, answers] of Object.entries(answerSets)) {
  for (const cancelled of [false, true]) {
    if (cancelled && answers.length > 0) continue;
    const response = { version: 1, promptId: prompt.promptId, cancelled, answers };
    if (!askUser.parseAskUserQuestionResponse(response, parsedPrompt)) {
      throw new Error(`ask_user_question fixture response ${name} does not parse`);
    }
    askUserCases.push({
      name: `${name}${cancelled ? "-cancelled" : ""}`,
      response,
      summary: askUser.summarizeAskUserQuestionResponse(prompt.questions, response),
      formatted: askUser.formatAskUserQuestionAnswers(prompt.questions, answers),
      lateFollowUp: askUser.formatLateAskUserQuestionFollowUp(prompt.questions, answers) ?? null,
    });
  }
}

const path = writeFixture("transcript-core", "copy.json", fileURLToPath(import.meta.url), {
  placeholder: {
    newChat: [...placeholder.NEW_CHAT_COMPOSER_PLACEHOLDERS],
    followUp: placeholder.FOLLOW_UP_COMPOSER_PLACEHOLDER,
    deniedApproval: placeholder.DENIED_APPROVAL_COMPOSER_PLACEHOLDER,
    unavailable: placeholder.UNAVAILABLE_COMPOSER_PLACEHOLDER,
    backgroundResponseReadiness: placeholder.BACKGROUND_RESPONSE_READINESS_MESSAGE,
    backgroundResponse: placeholder.BACKGROUND_RESPONSE_COMPOSER_PLACEHOLDER,
    readiness: placeholder.READINESS_COMPOSER_PLACEHOLDER,
    pending: placeholder.PENDING_COMPOSER_PLACEHOLDER,
  },
  composerImageUnavailable: attach.COMPOSER_IMAGE_UNAVAILABLE,
  queueErrors,
  runInput,
  askUser: { prompt, cases: askUserCases },
  slashCommands: slash.SLASH_COMMANDS.map((command) => ({
    name: command.name,
    aliases: [...command.aliases],
    title: command.title,
    description: command.description,
    keywords: [...command.keywords],
  })),
});
console.log(`wrote ${path}`);
