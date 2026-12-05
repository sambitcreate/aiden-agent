// Reference story: the chat shell, top bar in a folder that is not a Git repository, title menu open (rust/crates/aiden-shell/tests/golden `topbar-not-repo`),
// answered from rust/parity/fixtures/shell-view/stories/topbar-not-repo.json. Window controls and the
// Profile button never render in v0.1 (D10, D23).
// The capture then does: open the title menu.
import * as React from "react";
import { ChatSidebar } from "../../../../../renderer/components/chat-sidebar";

export default function Story() {
  return (
    <div data-reference-story className="flex h-[800px] w-[1280px] bg-background">
      <div data-sidebar className="h-full w-[272px] shrink-0">
        <ChatSidebar activeChatId={"c1"} />
      </div>
      <main data-chat-top-bar aria-label="Conversation" className="h-full grow" />
    </div>
  );
}
