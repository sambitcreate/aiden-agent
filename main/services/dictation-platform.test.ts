import assert from "node:assert/strict";
import test from "node:test";

import { dictationPlatformBehavior } from "./dictation-platform.js";

test("Linux dictation pastes through keystroke tools, without Accessibility or a native hold watch", () => {
  assert.deepEqual(dictationPlatformBehavior("linux"), {
    accessibilityPaste: false,
    holdToTalk: false,
    linuxPaste: true,
  });
});
test("macOS dictation can use attended paste and hold-to-talk", () => {
  assert.deepEqual(dictationPlatformBehavior("darwin"), {
    accessibilityPaste: true,
    holdToTalk: true,
    linuxPaste: false,
  });
});

test("other hosts get neither paste path", () => {
  assert.deepEqual(dictationPlatformBehavior("win32"), {
    accessibilityPaste: false,
    holdToTalk: false,
    linuxPaste: false,
  });
});
