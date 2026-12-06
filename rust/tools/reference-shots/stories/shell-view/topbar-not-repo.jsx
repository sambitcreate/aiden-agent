// Reference story: the chat shell, top bar in a folder that is not a Git repository, title menu open (rust/crates/aiden-shell/tests/golden `topbar-not-repo`),
// answered from rust/parity/fixtures/shell-view/stories/topbar-not-repo.json. Window controls and the
// Profile button never render in v0.1 (D10, D23).
// The capture then does: open the title menu.
import * as React from "react";
import { ShellStory } from "../../lib/shell-story";

export default function Story() {
  return <ShellStory activeChatId="c1" />;
}
