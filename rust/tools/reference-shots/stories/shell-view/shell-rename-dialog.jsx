// Reference story: the chat shell, Rename chat from the title menu (rust/crates/aiden-shell/tests/golden `shell-rename-dialog`),
// answered from rust/parity/fixtures/shell-view/stories/shell-rename-dialog.json. Window controls and the
// Profile button never render in v0.1 (D10, D23).
// The capture then does: open the title menu, choose Rename….
import * as React from "react";
import { ShellStory } from "../../lib/shell-story";

export default function Story() {
  return <ShellStory activeChatId="c1" />;
}
