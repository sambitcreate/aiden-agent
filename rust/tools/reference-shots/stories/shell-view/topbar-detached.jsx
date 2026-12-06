// Reference story: the chat shell, top bar on a detached HEAD, title menu open (rust/crates/aiden-shell/tests/golden `topbar-detached`),
// answered from rust/parity/fixtures/shell-view/stories/topbar-detached.json. Window controls and the
// Profile button never render in v0.1 (D10, D23).
// The capture then does: open the title menu.
import * as React from "react";
import { ShellStory } from "../../lib/shell-story";

export default function Story() {
  return <ShellStory activeChatId="c1" />;
}
