// Reference story: the chat shell, row states: Working, Approve, Reply, unread, failed, idle (rust/crates/aiden-shell/tests/golden `shell-row-states`),
// answered from rust/parity/fixtures/shell-view/stories/shell-row-states.json. Window controls and the
// Profile button never render in v0.1 (D10, D23).
import * as React from "react";
import { ShellStory } from "../../lib/shell-story";

export default function Story() {
  return <ShellStory activeChatId="c1" />;
}
