// Reference story: busy composer showing Steer/Queue split pill and Stop button (rust/features/composer/tests/golden `composer-busy`).
import * as React from "react";
import { ComposerCase } from "./fixtures.jsx";

export default function Story() {
  return (
    <ComposerCase
      isGenerating
      canStopGeneration
      onQueue={async () => undefined}
      onSteer={async () => undefined}
      initialText="Then run the tests"
    />
  );
}
