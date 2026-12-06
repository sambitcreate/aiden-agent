// Not a story (no default export): shared fixtures for the transcript-view reference stories: the same messages the Rust goldens
// in rust/features/transcript/tests/golden/main.rs render, so both sides capture one story.
import * as React from "react";
import { MessageList } from "../../../../../renderer/components/message-list";

// A 240×150 opaque white PNG: the image the Rust golden decodes (`solid_image(240, 150)`).
export const PNG =
  "iVBORw0KGgoAAAANSUhEUgAAAPAAAACWCAYAAADg+AXVAAABT0lEQVR42u3TAQ0AAAzCMPybBh3PWwlLlgJnRQIwMGBgwMBgYMDAgIEBA4OBAQMDBgYDAwYGDAwYGAwMGBgwMGBgMDBgYMDAYGDAwICBAQODgQEDAwYGDAwGBgwMGBgMDBgYMDBgYDAwYGDAwGBgwMCAgQEDg4EBAwMGBgwMBgYMDBgYDAwYGDAwYGAwMGBgwMCAgcHAgIEBA4OBAQMDBgYMDAYGDAwYGDAwGBgwMGBgMDBgYMDAgIHBwICBAQODgQEDAwYGDAwGBgwMGBgwMBgYMDBgYDAwYGDAwICBwcCAgQEDAwYGAwMGBgwMBgYMDBgYMDAYGDAwYGDAwGBgwMCAgcHAgIEBAwMGBgMDBgYMDAYGDAwYGDAwGBgwMGBgwMBgYMDAgIHBwICBAQMDBgYDAwYGDAwYGAwMGBgwMBgYMDBgYMDAYGDAwICB4bsBBNtuUVvnEMYAAAAASUVORK5CYII=";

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

/**
 * A 900×900 transcript, as the Rust golden mounts it: the chat's scrollport (`ScrollArea` in
 * ui.tsx) opened at the newest message, with its `scroll-edge-mask` fade and the same
 * `data-scroll-top`/`data-scroll-bottom` thresholds (2 px).
 */
export function Transcript(props) {
  const scrollRef = React.useRef(null);
  React.useLayoutEffect(() => {
    const el = scrollRef.current;
    if (!el) return;
    el.scrollTop = el.scrollHeight;
    el.dataset.scrollTop = String(el.scrollTop < 2);
    el.dataset.scrollBottom = String(el.scrollHeight - el.clientHeight - el.scrollTop < 2);
  });
  // The window's base fill sits behind the scrollport, so the edge fade shows the base, as in
  // the app (the Rust golden's root fills `golden::base` under its scroll fade).
  return (
    <div data-reference-story className="flex bg-background" style={{ width: 900, height: 900 }} data-reduce-motion="true">
      <div ref={scrollRef} className="scroll-edge-mask flex min-h-0 flex-1 flex-col overflow-y-auto scrollbar-hidden">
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
    </div>
  );
}
