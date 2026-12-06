// Reference story: the chat shell, the Recent view (rust/crates/aiden-shell/tests/golden `shell-recent`),
// answered from rust/parity/fixtures/shell-view/stories/shell-recent.json. Window controls and the
// Profile button never render in v0.1 (D10, D23).
import * as React from "react";
import { ShellStory } from "../../lib/shell-story";

export default function Story() {
  return <ShellStory activeChatId="c1" />;
}
