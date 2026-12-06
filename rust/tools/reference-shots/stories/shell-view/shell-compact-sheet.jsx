// Reference story: the chat shell, the compact sidebar sheet (600 only) (rust/crates/aiden-shell/tests/golden `shell-compact-sheet`),
// answered from rust/parity/fixtures/shell-view/stories/shell-compact-sheet.json. Window controls and the
// Profile button never render in v0.1 (D10, D23).
// The capture then does: click Show sidebar.
import * as React from "react";
import { ShellStory } from "../../lib/shell-story";

export default function Story() {
  return <ShellStory activeChatId="c1" />;
}
