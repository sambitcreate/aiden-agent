// Not a story (no default export): shared fixtures for the transcript-view reference stories: the same messages the Rust goldens
// in rust/features/transcript/tests/golden/main.rs render, so both sides capture one story.
import * as React from "react";
import { MessageList } from "../../../../../renderer/components/message-list";

export const PNG = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==";

export const prompt = (content) => ({ id: "user-1", role: "user", content, createdAt: 1 });

export const LONG_MARKDOWN =
  "## Release checklist\n\nBefore tagging, confirm the **build** is green and the *changelog* names every fix. See [the guide](https://example.com/release).\n\n1. Bump the version in `package.json`.\n2. Run the full test suite.\n3. Tag and push.\n\n- Desktop builds sign on macOS and Linux.\n- The CLI ships from its own lockfile.\n\n> Never tag from a dirty tree.\n\n| Step | Owner |\n| --- | --- |\n| Build | CI |\n| Notes | Release lead |\n";

export const REASONING = [
  prompt("Which plan is cheaper?"),
  {
    id: "assistant-1",
    role: "assistant",
    createdAt: 2,
    content: "The annual plan is cheaper by two months.",
    reasoning: "Monthly is 12 × 10 = 120. Annual is 100. The annual plan saves 20, two months of the monthly price.",
  },
];

/** A 900×900 transcript, as the Rust golden mounts it. */
export function Transcript(props) {
  return (
    <div data-reference-story className="flex h-[900px] w-[900px] flex-col bg-background" data-reduce-motion="true">
      <MessageList
        chatId="chat-golden"
        messages={[]}
        streamingText={null}
        streamingReasoning={null}
        timeline={null}
        liveSubagents={[]}
        subagentsEnabled={false}
        onOpenSubagent={() => undefined}
        agentActivity={null}
        error={null}
        {...props}
      />
    </div>
  );
}
