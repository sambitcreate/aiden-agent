// Reference story: Settings → Providers (rust/features/providers/tests/golden `providers-connections`), answered
// from rust/parity/fixtures/models-ui/stories/providers-connections.json.
import * as React from "react";
import { ProvidersSettings } from "../../../../../renderer/components/settings/providers-settings";

export default function Story() {
  return (
    <div data-reference-story className="h-[720px] w-[900px] overflow-y-auto bg-background p-8">
      <ProvidersSettings />
    </div>
  );
}
