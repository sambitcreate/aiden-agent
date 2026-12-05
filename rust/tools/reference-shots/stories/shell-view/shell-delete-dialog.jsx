// Reference story: the chat shell, Delete this chat? from Sidebar polish's ••• menu (rust/crates/aiden-shell/tests/golden `shell-delete-dialog`),
// answered from rust/parity/fixtures/shell-view/stories/shell-delete-dialog.json. Window controls and the
// Profile button never render in v0.1 (D10, D23).
// The capture then does: open Sidebar polish's ••• menu, choose Delete.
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
