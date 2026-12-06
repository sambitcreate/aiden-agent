// Reference story: the chat shell, the Add workspace menu (rust/crates/aiden-shell/tests/golden `shell-add-workspace-menu`),
// answered from rust/parity/fixtures/shell-view/stories/shell-add-workspace-menu.json. Window controls and the
// Profile button never render in v0.1 (D10, D23).
// The capture then does: click Add workspace.
import * as React from "react";
import { ShellStory } from "../../lib/shell-story";

export default function Story() {
  return <ShellStory activeChatId="c1" />;
}
