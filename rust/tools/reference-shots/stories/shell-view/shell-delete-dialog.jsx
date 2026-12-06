// Reference story: the chat shell, Delete this chat? from Sidebar polish's ••• menu (rust/crates/aiden-shell/tests/golden `shell-delete-dialog`),
// answered from rust/parity/fixtures/shell-view/stories/shell-delete-dialog.json. Window controls and the
// Profile button never render in v0.1 (D10, D23).
// The capture then does: open Sidebar polish's ••• menu, choose Delete.
import * as React from "react";
import { ShellStory } from "../../lib/shell-story";

export default function Story() {
  return <ShellStory activeChatId="c1" />;
}
