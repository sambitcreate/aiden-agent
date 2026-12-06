// Reference story: the chat shell, the sidebar collapsed (1280 only) (rust/crates/aiden-shell/tests/golden `shell-collapsed`),
// answered from rust/parity/fixtures/shell-view/stories/shell-collapsed.json. Window controls and the
// Profile button never render in v0.1 (D10, D23).
// The capture then does: click the sidebar toggle.
import * as React from "react";
import { ShellStory } from "../../lib/shell-story";

export default function Story() {
  return <ShellStory activeChatId="c1" />;
}
