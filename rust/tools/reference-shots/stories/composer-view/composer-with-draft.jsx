// Reference story: composer with a typed draft (rust/features/composer/tests/golden `composer-with-draft`).
import * as React from "react";
import { ComposerCase } from "./fixtures.jsx";

export default function Story() {
  return <ComposerCase initialText="Fix the login bug and add a test" />;
}
