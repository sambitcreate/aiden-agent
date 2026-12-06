// Reference story: new-chat composer with workspace picker popover open (rust/features/composer/tests/golden `composer-picker-open`).
import * as React from "react";
import { ComposerCase } from "./fixtures.jsx";

export default function Story() {
  return <ComposerCase hasMessages={false} workspacePickerEnabled fillSlots={false} />;
}
