// Reference story: the chat shell, first launch: no workspaces, no chats (rust/crates/aiden-shell/tests/golden `shell-empty`),
// answered from rust/parity/fixtures/shell-view/stories/shell-empty.json. Window controls and the
// Profile button never render in v0.1 (D10, D23).
import * as React from "react";
import { ShellStory } from "../../lib/shell-story";

export default function Story() {
  return <ShellStory  />;
}
