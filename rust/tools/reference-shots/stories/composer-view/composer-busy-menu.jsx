// Reference story: busy composer with Steer/Queue dropdown menu open (rust/features/composer/tests/parity `composer.rs`).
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
