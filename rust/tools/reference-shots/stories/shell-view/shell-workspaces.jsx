// Reference story: the chat shell, three workspaces: Aiden expanded (four chats and Show 3 more), Notes collapsed, Site expanded (rust/crates/aiden-shell/tests/golden `shell-workspaces`),
// answered from rust/parity/fixtures/shell-view/stories/shell-workspaces.json. Window controls and the
// Profile button never render in v0.1 (D10, D23).
import * as React from "react";
import { ShellStory } from "../../lib/shell-story";

export default function Story() {
  return <ShellStory activeChatId="c1" />;
}
