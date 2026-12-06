// Reference story: Settings (search-no-match) (rust/features/settings/tests/golden `search-no-match`),
// answered from rust/parity/fixtures/settings/stories/search-no-match.json.
import * as React from "react";
import { SettingsView } from "../../../../../renderer/main/settings-view";

export default function Story() {
  return (
    <div data-reference-story className="h-screen w-full overflow-hidden bg-background" style={{ width: "100vw", height: "100vh" }}>
      <SettingsView initialSection="about" />
    </div>
  );
}
