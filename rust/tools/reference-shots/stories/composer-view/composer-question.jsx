// Reference story: AskUserQuestionComposer replacing the composer while awaiting answers (rust/features/composer/tests/golden `composer-question`).
import * as React from "react";
import { AskUserQuestionComposer } from "../../../../../renderer/components/ask-user-question-composer";
import { AskUserQuestionCountdown } from "../../../../../renderer/components/ask-user-question-expiry-notice";
import { ASK_USER_QUESTION_VERSION } from "../../../../../renderer/shared/ask-user-question";
import { ComposerCase } from "./fixtures.jsx";

const prompt = {
  version: ASK_USER_QUESTION_VERSION,
  promptId: "prompt-1",
  streamId: "stream-1",
  toolCallId: "tool-1",
  questions: [
    {
      question: "Which database should the service use?",
      header: "Database",
      multiSelect: false,
      options: [
        { label: "Postgres (Recommended)", description: "Matches the rest of the stack" },
        { label: "SQLite", description: "Simplest to run locally" },
      ],
    },
    {
      question: "Which regions?",
      header: "Regions",
      multiSelect: true,
      options: [
        { label: "US", description: "us-east-1" },
        { label: "EU", description: "eu-west-1" },
      ],
    },
  ],
};

export default function Story() {
  return (
    // The chat pane docks the countdown right above the questionnaire (chat-pane.tsx).
    <ComposerCase
      above={
        <AskUserQuestionCountdown
          expiresAt={new Date(1_700_000_084_000).toISOString()}
          initialNow={1_700_000_000_000}
        />
      }
    >
      <AskUserQuestionComposer prompt={prompt} onRespond={() => undefined} />
    </ComposerCase>
  );
}
