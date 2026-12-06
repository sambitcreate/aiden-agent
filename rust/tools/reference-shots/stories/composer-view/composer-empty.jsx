// Reference story: empty new-chat composer with headline and workspace context bar (rust/features/composer/tests/golden `composer-empty`).
import * as React from "react";
import { ComposerCase } from "./fixtures.jsx";

export default function Story() {
  return <ComposerCase hasMessages={false} workspacePickerEnabled fillSlots={false} />;
}
