import assert from "node:assert/strict";
import test, { afterEach } from "node:test";
import {
  acceleratorFromKeyboardEvent,
  applyKeybindingMutation,
  commandScopesOverlap,
  detectedKeyboardPlatform,
  effectiveBinding,
  effectiveBindings,
  electronAcceleratorForPlatform,
  hasFutureKeybindings,
  KeybindingValidationError,
  migrateLegacyKeybindings,
  normalizeAccelerator,
  normalizeKeybindingOverrides,
  prettyAccelerator,
  prettyAcceleratorForPlatform,
  repairKeybindingOverrides,
  setUnavailableCommandCapabilities,
  shouldPersistCanonicalKeybindings,
  validateEffectiveBindings,
  COMMAND_BY_ID,
} from "./keybindings";

afterEach(() => setUnavailableCommandCapabilities());

test("Environment keeps its command id and shortcut while Quick View has a separate command", () => {
  assert.deepEqual(
    {
      id: COMMAND_BY_ID["environment.toggle"]?.id,
      title: COMMAND_BY_ID["environment.toggle"]?.title,
      binding: COMMAND_BY_ID["environment.toggle"]?.defaultBinding,
    },
    {
      id: "environment.toggle",
      title: "Toggle Environment",
      binding: "Command+Shift+E",
    },
  );
  assert.deepEqual(
    {
      id: COMMAND_BY_ID["quick-view.toggle"]?.id,
      title: COMMAND_BY_ID["quick-view.toggle"]?.title,
      binding: COMMAND_BY_ID["quick-view.toggle"]?.defaultBinding,
    },
    {
      id: "quick-view.toggle",
      title: "Toggle Quick View",
      binding: null,
    },
  );
});

test("future keybinding documents are used defensively without being downgraded", () => {
  const future = { version: 2, commands: { "chat.new": { binding: "Command+J" } } };
  const canonical = migrateLegacyKeybindings(future, {
    shortcutAccelerator: "Command+Shift+Space",
  });

  assert.equal(hasFutureKeybindings(future), true);
  assert.equal(hasFutureKeybindings({ version: 1, commands: {} }), false);
  assert.equal(hasFutureKeybindings({ version: 1.5, commands: {} }), false);
  assert.equal(hasFutureKeybindings({ version: "2", commands: {} }), false);
  assert.equal(shouldPersistCanonicalKeybindings(future, canonical), false);
  assert.equal(shouldPersistCanonicalKeybindings(undefined, canonical), true);
  assert.throws(
    () =>
      applyKeybindingMutation(future, {
        commandId: "chat.new",
        binding: "Command+Alt+N",
      }),
    (error) => error instanceof KeybindingValidationError && error.code === "future-version",
  );
});

test("normalizes aliases, modifier order, and punctuation", () => {
  assert.equal(normalizeAccelerator("shift+cmd+["), "Command+Shift+[");
  assert.equal(normalizeAccelerator("option+control+space"), "Control+Alt+Space");
  assert.equal(normalizeAccelerator("K"), null);
  assert.equal(prettyAcceleratorForPlatform("Command+Alt+Space", "darwin"), "⌘⌥Space");
});

test("records physical letter and exact modifiers", () => {
  assert.equal(
    acceleratorFromKeyboardEvent(
      {
        key: "k",
        code: "KeyK",
        metaKey: true,
        ctrlKey: false,
        altKey: false,
        shiftKey: false,
      },
      "darwin",
    ),
    "Command+K",
  );
  assert.equal(
    acceleratorFromKeyboardEvent(
      {
        key: "{",
        code: "BracketLeft",
        metaKey: true,
        ctrlKey: false,
        altKey: false,
        shiftKey: true,
      },
      "darwin",
    ),
    "Command+Shift+[",
  );
  assert.equal(
    acceleratorFromKeyboardEvent(
      {
        key: "+",
        code: "Equal",
        metaKey: true,
        ctrlKey: false,
        altKey: false,
        shiftKey: true,
      },
      "darwin",
    ),
    "Command+Shift+=",
  );
});

test("Linux uses Control as the portable primary modifier", () => {
  assert.equal(prettyAcceleratorForPlatform("Command+Alt+Space", "linux"), "Ctrl+Alt+Space");
  assert.equal(
    electronAcceleratorForPlatform("Command+Shift+D", "linux"),
    "CommandOrControl+Shift+D",
  );
  assert.equal(
    acceleratorFromKeyboardEvent(
      {
        key: "k",
        code: "KeyK",
        metaKey: false,
        ctrlKey: true,
        altKey: false,
        shiftKey: false,
      },
      "linux",
    ),
    "Command+K",
  );
});

function withNavigator(stub: unknown, run: () => void): void {
  const previous = Object.getOwnPropertyDescriptor(globalThis, "navigator");
  if (stub === undefined) {
    Reflect.deleteProperty(globalThis, "navigator");
  } else {
    Object.defineProperty(globalThis, "navigator", {
      configurable: true,
      writable: true,
      value: stub,
    });
  }
  try {
    run();
  } finally {
    if (previous) {
      Object.defineProperty(globalThis, "navigator", previous);
    } else {
      Reflect.deleteProperty(globalThis, "navigator");
    }
  }
}

test("detectedKeyboardPlatform reads navigator.userAgentData.platform, falls back to userAgent, and defaults to darwin without navigator", () => {
  withNavigator(
    {
      userAgentData: { platform: "macOS" },
      userAgent: "Mozilla/5.0 (X11; Linux x86_64)",
    },
    () => {
      assert.equal(detectedKeyboardPlatform(), "darwin");
      assert.equal(prettyAccelerator("Command+K"), "⌘K");
    },
  );

  withNavigator({ userAgentData: { platform: "iOS" }, userAgent: "" }, () => {
    assert.equal(detectedKeyboardPlatform(), "darwin");
  });

  withNavigator(
    {
      userAgentData: { platform: "Linux" },
      userAgent: "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)",
    },
    () => {
      assert.equal(detectedKeyboardPlatform(), "linux");
      assert.equal(prettyAccelerator("Command+K"), "Ctrl+K");
    },
  );

  withNavigator({ userAgentData: { platform: "Windows" }, userAgent: "" }, () => {
    assert.equal(detectedKeyboardPlatform(), "other");
  });

  withNavigator(
    { userAgent: "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36" },
    () => {
      assert.equal(detectedKeyboardPlatform(), "darwin");
    },
  );

  withNavigator(
    {
      userAgentData: { platform: "" },
      userAgent: "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X)",
    },
    () => {
      assert.equal(detectedKeyboardPlatform(), "darwin");
    },
  );

  withNavigator(
    {
      userAgentData: { platform: "" },
      userAgent: "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36",
    },
    () => {
      assert.equal(detectedKeyboardPlatform(), "linux");
    },
  );

  withNavigator(undefined, () => {
    assert.equal(detectedKeyboardPlatform(), "darwin");
    assert.equal(prettyAccelerator("Command+K"), "⌘K");
  });
});

test("legacy global settings remain effective until overridden", () => {
  assert.equal(effectiveBinding("composer.focus", undefined, {}), "Command+Alt+Space");
  assert.equal(effectiveBinding("assistant.open", undefined, {}), "Command+Alt+A");
  assert.equal(
    effectiveBinding("composer.focus", undefined, {
      shortcutEnabled: true,
      shortcutAccelerator: "Command+Shift+Space",
    }),
    "Command+Shift+Space",
  );
  assert.equal(effectiveBinding("dictation.toggle", undefined, { dictationEnabled: false }), null);
  assert.equal(effectiveBinding("dictation.toggle", undefined, {}), null);
  assert.equal(
    effectiveBinding("dictation.toggle", undefined, { dictationEnabled: true }),
    "Command+Shift+D",
  );
});

test("rejects conflicts and reserved bindings without mutating the prior value", () => {
  const current = normalizeKeybindingOverrides(undefined);
  assert.throws(
    () =>
      applyKeybindingMutation(current, {
        commandId: "chat.new",
        binding: "Command+K",
      }),
    (error) => error instanceof KeybindingValidationError && error.code === "conflict",
  );
  assert.throws(
    () =>
      applyKeybindingMutation(current, {
        commandId: "chat.new",
        binding: "Command+Q",
      }),
    (error) => error instanceof KeybindingValidationError && error.code === "reserved",
  );
  assert.throws(
    () =>
      applyKeybindingMutation(current, {
        commandId: "chat.new",
        binding: "Command+C",
      }),
    (error) => error instanceof KeybindingValidationError && error.code === "reserved",
  );
  assert.throws(
    () =>
      applyKeybindingMutation(current, {
        commandId: "chat.new",
        binding: "Command+Shift+=",
      }),
    (error) => error instanceof KeybindingValidationError && error.code === "reserved",
  );
  assert.equal(effectiveBindings(current)["chat.new"], "Command+N");
});

test("New chat in… owns Command+Shift+N beside New chat and refuses to share it", () => {
  assert.equal(effectiveBinding("chat.newIn", undefined), "Command+Shift+N");
  assert.equal(effectiveBinding("chat.new", undefined), "Command+N");
  assert.throws(
    () => applyKeybindingMutation(undefined, { commandId: "chat.new", binding: "Command+Shift+N" }),
    (error) => error instanceof KeybindingValidationError && error.code === "conflict",
  );
  assert.throws(
    () => applyKeybindingMutation(undefined, { commandId: "chat.newIn", binding: "Command+N" }),
    (error) => error instanceof KeybindingValidationError && error.code === "conflict",
  );
});

test("a shortcut saved before New chat in… existed keeps Command+Shift+N", () => {
  // Saved by an earlier build: New chat on Command+Shift+N, nothing for New chat in….
  const saved = { version: 1, commands: { "chat.new": { binding: "Command+Shift+N" } } };
  const repaired = repairKeybindingOverrides(saved);
  assert.deepEqual(
    [effectiveBinding("chat.new", repaired), effectiveBinding("chat.newIn", repaired)],
    ["Command+Shift+N", null],
  );
  assert.equal(shouldPersistCanonicalKeybindings(saved, repaired), true, "the yield is saved once");
  // Once saved, later repairs leave both choices alone, and the user can bind
  // New chat in… to a free shortcut.
  assert.deepEqual(repairKeybindingOverrides(repaired), repaired);
  const rebound = applyKeybindingMutation(repaired, {
    commandId: "chat.newIn",
    binding: "Command+Alt+N",
  });
  assert.deepEqual(
    [effectiveBinding("chat.new", rebound), effectiveBinding("chat.newIn", rebound)],
    ["Command+Shift+N", "Command+Alt+N"],
  );

  // The same holds when the saved shortcut belongs to an unrelated command.
  const other = repairKeybindingOverrides({
    version: 1,
    commands: { "model.change": { binding: "Command+Shift+N" } },
  });
  assert.deepEqual(
    [effectiveBinding("model.change", other), effectiveBinding("chat.newIn", other)],
    ["Command+Shift+N", null],
  );

  // Without a saved claim the new default applies.
  const untouched = repairKeybindingOverrides({
    version: 1,
    commands: { "chat.new": { binding: "Command+Alt+N" } },
  });
  assert.equal(effectiveBinding("chat.newIn", untouched), "Command+Shift+N");
});

test("back, forward, stop and attach get their keys unless a saved shortcut already uses them", () => {
  const defaults = effectiveBindings(undefined);
  assert.deepEqual(
    [
      defaults["navigate.back"],
      defaults["navigate.forward"],
      defaults["chat.stop"],
      defaults["composer.attach"],
    ],
    ["Command+[", "Command+]", "Command+.", "Command+U"],
  );
  assert.equal(defaults["model.change"], "Command+Shift+M");

  // Saved by an earlier build: the person put Search chats on Command+U.
  const saved = { version: 1, commands: { "chat.search": { binding: "Command+U" } } };
  const repaired = repairKeybindingOverrides(saved);
  assert.equal(effectiveBinding("chat.search", repaired), "Command+U");
  assert.equal(effectiveBinding("composer.attach", repaired), null);
  // The other new keys were free, so they still apply.
  assert.equal(effectiveBinding("navigate.back", repaired), "Command+[");
  assert.equal(effectiveBinding("chat.stop", repaired), "Command+.");
  // Attach can then take a free shortcut instead.
  const rebound = applyKeybindingMutation(repaired, {
    commandId: "composer.attach",
    binding: "Command+Shift+U",
  });
  assert.equal(effectiveBinding("composer.attach", rebound), "Command+Shift+U");
});

test("the Agent Slider steps get ⌥⌘[ and ⌥⌘] unless a saved shortcut already uses them", () => {
  const defaults = effectiveBindings(undefined);
  assert.deepEqual(
    [defaults["agentSlider.previous"], defaults["agentSlider.next"]],
    ["Command+Alt+[", "Command+Alt+]"],
  );
  // Distinct from back/forward and the chat-switching keys on the same brackets.
  assert.doesNotThrow(() => validateEffectiveBindings(defaults));

  // Saved by an earlier build: the person put Search chats on ⌥⌘].
  const repaired = repairKeybindingOverrides({
    version: 1,
    commands: { "chat.search": { binding: "Command+Alt+]" } },
  });
  assert.equal(effectiveBinding("chat.search", repaired), "Command+Alt+]");
  assert.equal(effectiveBinding("agentSlider.next", repaired), null);
  assert.equal(effectiveBinding("agentSlider.previous", repaired), "Command+Alt+[");

  // Both are rebindable like any other command.
  const rebound = applyKeybindingMutation(undefined, {
    commandId: "agentSlider.next",
    binding: "Command+Alt+N",
  });
  assert.equal(effectiveBinding("agentSlider.next", rebound), "Command+Alt+N");
});

test("Find in chat gets Command+F unless a saved shortcut already uses it", () => {
  assert.equal(effectiveBinding("chat.find", repairKeybindingOverrides(undefined)), "Command+F");
  const saved = { version: 1, commands: { "chat.search": { binding: "Command+F" } } };
  const repaired = repairKeybindingOverrides(saved);
  assert.equal(effectiveBinding("chat.search", repaired), "Command+F");
  assert.equal(effectiveBinding("chat.find", repaired), null);
});

test("design mode toggles on Command+Shift+L unless a saved shortcut already uses it", () => {
  assert.equal(
    effectiveBinding("design.toggle", repairKeybindingOverrides(undefined)),
    "Command+Shift+L",
  );
  const saved = { version: 1, commands: { "chat.search": { binding: "Command+Shift+L" } } };
  const repaired = repairKeybindingOverrides(saved);
  assert.equal(
    effectiveBinding("chat.search", repaired),
    "Command+Shift+L",
    "the saved choice wins",
  );
  assert.equal(effectiveBinding("design.toggle", repaired), null);
  // Dictation keeps Command+Shift+D, so turning it on never collides with design mode.
  const dictation = applyKeybindingMutation(undefined, {
    commandId: "dictation.toggle",
    disabled: false,
  });
  assert.deepEqual(
    [effectiveBinding("dictation.toggle", dictation), effectiveBinding("design.toggle", dictation)],
    ["Command+Shift+D", "Command+Shift+L"],
  );
});

test("with design mode unavailable, Command+Shift+L stays free and nothing is saved for the toggle", () => {
  setUnavailableCommandCapabilities(["designMode"]);
  assert.equal(effectiveBinding("design.toggle", repairKeybindingOverrides(undefined)), null);
  for (const replace of [false, true]) {
    const next = applyKeybindingMutation(undefined, {
      commandId: "chat.search",
      binding: "Command+Shift+L",
      replace,
    });
    assert.equal(effectiveBinding("chat.search", next), "Command+Shift+L");
    assert.equal(next.commands["design.toggle"], undefined, `replace: ${replace}`);
  }
  const saved = { version: 1, commands: { "chat.search": { binding: "Command+Shift+L" } } };
  const repaired = repairKeybindingOverrides(saved);
  assert.equal(effectiveBinding("chat.search", repaired), "Command+Shift+L");
  assert.equal(repaired.commands["design.toggle"], undefined, "no permanent disabled override");
  assert.equal(shouldPersistCanonicalKeybindings(saved, repaired), false);

  // Once design mode ships, the saved choice still wins through the usual yield.
  setUnavailableCommandCapabilities();
  const later = repairKeybindingOverrides(repaired);
  assert.equal(effectiveBinding("chat.search", later), "Command+Shift+L");
  assert.equal(effectiveBinding("design.toggle", later), null);
  assert.equal(
    effectiveBinding("design.toggle", repairKeybindingOverrides(undefined)),
    "Command+Shift+L",
  );
});

test("a shortcut saved for New chat keeps Command+Shift+O ahead of Open folder", () => {
  // Saved by an earlier build: New chat on Command+Shift+O, before Open folder… owned that default.
  const saved = { version: 1, commands: { "chat.new": { binding: "Command+Shift+O" } } };
  const repaired = repairKeybindingOverrides(saved);
  assert.deepEqual(
    [effectiveBinding("chat.new", repaired), effectiveBinding("workspace.openFolder", repaired)],
    ["Command+Shift+O", null],
  );
  assert.deepEqual(
    migrateLegacyKeybindings(saved),
    repaired,
    "startup repairs through the same path",
  );
  assert.equal(shouldPersistCanonicalKeybindings(saved, repaired), true, "the yield is saved once");
  // Once saved, later repairs leave both choices alone, and the user can bind
  // Open folder… to a free shortcut.
  assert.deepEqual(repairKeybindingOverrides(repaired), repaired);
  const rebound = applyKeybindingMutation(repaired, {
    commandId: "workspace.openFolder",
    binding: "Command+Alt+O",
  });
  assert.deepEqual(
    [effectiveBinding("chat.new", rebound), effectiveBinding("workspace.openFolder", rebound)],
    ["Command+Shift+O", "Command+Alt+O"],
  );
});

test("a shortcut saved before the subagent tray existed keeps Command+Shift+S", () => {
  // Saved by an earlier build: Change model on Command+Shift+S.
  const saved = { version: 1, commands: { "model.change": { binding: "Command+Shift+S" } } };
  const repaired = migrateLegacyKeybindings(saved);
  assert.deepEqual(
    [
      effectiveBinding("model.change", repaired),
      effectiveBinding("subagents.toggleTray", repaired),
    ],
    ["Command+Shift+S", null],
  );
  assert.deepEqual(repairKeybindingOverrides(repaired), repaired);
  // Without that claim the tray gets its default.
  assert.equal(
    effectiveBinding(
      "subagents.toggleTray",
      repairKeybindingOverrides({ version: 1, commands: {} }),
    ),
    "Command+Shift+S",
  );
});

test("catalog defaults remain conflict-free and avoid native role accelerators", () => {
  assert.doesNotThrow(() => validateEffectiveBindings(effectiveBindings(undefined)));
  assert.equal(effectiveBinding("sidebar.toggle", undefined), "Command+B");
});

test("reset removes only the selected override", () => {
  const changed = applyKeybindingMutation(undefined, {
    commandId: "chat.new",
    binding: "Command+Alt+N",
  });
  const reset = applyKeybindingMutation(changed, { commandId: "chat.new", reset: true });
  assert.equal(reset.commands["chat.new"], undefined);
  assert.equal(effectiveBinding("chat.new", reset), "Command+N");
});

test("first mutation atomically migrates and preserves legacy global settings", () => {
  const legacy = {
    shortcutEnabled: true,
    shortcutAccelerator: "Command+Shift+Space",
    dictationEnabled: false,
    assistant: {
      hotkeyEnabled: true,
      hotkeyAccelerator: "Command+Shift+A",
    },
  };
  const changed = applyKeybindingMutation(
    undefined,
    { commandId: "terminal.toggle", binding: "Command+Control+T" },
    legacy,
  );

  assert.equal(effectiveBinding("composer.focus", changed), "Command+Shift+Space");
  assert.equal(effectiveBinding("dictation.toggle", changed), null);
  assert.equal(effectiveBinding("assistant.open", changed), "Command+Shift+A");
  assert.equal(effectiveBinding("terminal.toggle", changed), "Command+Control+T");
});

test("reset after migration returns the catalog default instead of the legacy value", () => {
  const legacy = {
    shortcutEnabled: true,
    shortcutAccelerator: "Command+Shift+Space",
  };
  const migrated = migrateLegacyKeybindings(undefined, legacy);
  const changed = applyKeybindingMutation(migrated, {
    commandId: "composer.focus",
    binding: "Command+Control+Space",
  });
  const reset = applyKeybindingMutation(changed, {
    commandId: "composer.focus",
    reset: true,
  });

  assert.equal(effectiveBinding("composer.focus", reset), "Command+Alt+Space");
});

test("migration preserves a legacy global collision by disabling the new local default", () => {
  const migrated = migrateLegacyKeybindings(undefined, {
    shortcutEnabled: true,
    shortcutAccelerator: "Command+N",
  });

  assert.equal(effectiveBinding("composer.focus", migrated), "Command+N");
  assert.equal(effectiveBinding("chat.new", migrated), null);
});

test("normalization tolerates malformed canonical data and preserves future commands", () => {
  assert.equal(effectiveBinding("chat.new", { version: 1 }), "Command+N");

  const normalized = normalizeKeybindingOverrides({
    version: 1,
    commands: {
      "future.command": { binding: "Command+Shift+U", metadata: { source: "future" } },
      "chat.new": {
        binding: "Command+N",
        futurePolicy: { mode: "future" },
      },
    },
  });
  const changed = applyKeybindingMutation(normalized, {
    commandId: "terminal.toggle",
    binding: "Command+Control+T",
  });
  assert.deepEqual((changed.commands as Record<string, unknown>)["future.command"], {
    binding: "Command+Shift+U",
    metadata: { source: "future" },
  });
  assert.deepEqual((changed.commands as Record<string, unknown>)["chat.new"], {
    futurePolicy: { mode: "future" },
    binding: "Command+N",
  });
  const reboundKnown = applyKeybindingMutation(changed, {
    commandId: "chat.new",
    binding: "Command+Alt+N",
  });
  assert.deepEqual((reboundKnown.commands as Record<string, unknown>)["chat.new"], {
    futurePolicy: { mode: "future" },
    binding: "Command+Alt+N",
    disabled: false,
  });
  const resetKnown = applyKeybindingMutation(reboundKnown, {
    commandId: "chat.new",
    reset: true,
  });
  assert.deepEqual((resetKnown.commands as Record<string, unknown>)["chat.new"], {
    futurePolicy: { mode: "future" },
  });
  const prototypeSafe = normalizeKeybindingOverrides(
    JSON.parse(
      '{"version":1,"commands":{"__proto__":{"settings.open":{"binding":"NotAnAccelerator"}}}}',
    ),
  );
  assert.equal(Object.getPrototypeOf(prototypeSafe.commands), Object.prototype);
  assert.deepEqual(Object.getOwnPropertyDescriptor(prototypeSafe.commands, "__proto__")?.value, {
    "settings.open": { binding: "NotAnAccelerator" },
  });
  assert.equal(effectiveBinding("settings.open", prototypeSafe), "Command+,");
});

test("current keybinding edits, resets, and repairs preserve unknown root fields", () => {
  const source = {
    version: 1 as const,
    futurePolicy: { owner: "newer-build", revision: 3 },
    commands: {
      "chat.new": { binding: "Command+Alt+N" },
    },
  };
  const normalized = normalizeKeybindingOverrides(source);
  const edited = applyKeybindingMutation(normalized, {
    commandId: "terminal.toggle",
    binding: "Command+Control+T",
  });
  const reset = applyKeybindingMutation(edited, {
    commandId: "terminal.toggle",
    reset: true,
  });
  const repaired = repairKeybindingOverrides({
    ...source,
    commands: { "chat.new": { binding: "Command+C" } },
  });

  for (const document of [normalized, edited, reset, repaired]) {
    assert.deepEqual(document.futurePolicy, {
      owner: "newer-build",
      revision: 3,
    });
  }
});

test("an assigned default-unbound command can be disabled and re-enabled", () => {
  const assigned = applyKeybindingMutation(undefined, {
    commandId: "model.change",
    binding: "Command+Shift+M",
  });
  const disabled = applyKeybindingMutation(assigned, {
    commandId: "model.change",
    disabled: true,
  });
  const reenabled = applyKeybindingMutation(disabled, {
    commandId: "model.change",
    disabled: false,
  });

  assert.equal(effectiveBinding("model.change", disabled), null);
  assert.equal(effectiveBinding("model.change", reenabled), "Command+Shift+M");
});

test("explicitly enabling dictation uses its opt-in default binding", () => {
  const enabled = applyKeybindingMutation(undefined, {
    commandId: "dictation.toggle",
    disabled: false,
  });
  assert.equal(effectiveBinding("dictation.toggle", enabled), "Command+Shift+D");
  assert.equal(
    effectiveBinding(
      "dictation.toggle",
      normalizeKeybindingOverrides(JSON.parse(JSON.stringify(enabled))),
    ),
    "Command+Shift+D",
  );
});

test("enabling a persisted null binding restores its catalog default", () => {
  const enabled = applyKeybindingMutation(
    {
      version: 1,
      commands: {
        "chat.new": { binding: null },
      },
    },
    {
      commandId: "chat.new",
      disabled: false,
    },
  );

  assert.equal(effectiveBinding("chat.new", enabled), "Command+N");
  assert.equal(enabled.commands["chat.new"]?.binding, "Command+N");
});

test("disjoint renderer scopes can share a binding safely", () => {
  const shared = applyKeybindingMutation(undefined, {
    commandId: "terminal.toggle",
    binding: "Command+S",
  });

  assert.equal(effectiveBinding("terminal.toggle", shared), "Command+S");
  assert.equal(effectiveBinding("file.save", shared), "Command+S");
});

test("native menu accelerators cannot share a renderer-scoped binding", () => {
  assert.throws(
    () =>
      applyKeybindingMutation(undefined, {
        commandId: "chat.new",
        binding: "Command+S",
      }),
    (error) => error instanceof KeybindingValidationError && error.code === "conflict",
  );
});

test("repairs V1 bindings accepted before native-menu scope and role reservations", () => {
  const scopedConflict = repairKeybindingOverrides({
    version: 1,
    commands: {
      "chat.new": { binding: "Command+S", futurePolicy: { version: 2 } },
    },
  });
  assert.equal(effectiveBinding("chat.new", scopedConflict), "Command+N");
  assert.equal(effectiveBinding("file.save", scopedConflict), "Command+S");
  assert.deepEqual((scopedConflict.commands as Record<string, unknown>)["chat.new"], {
    futurePolicy: { version: 2 },
  });

  const roleConflict = migrateLegacyKeybindings({
    version: 1,
    commands: {
      "chat.new": { binding: "Command+C" },
      "future.command": { binding: "Command+Shift+U" },
    },
  });
  assert.equal(effectiveBinding("chat.new", roleConflict), "Command+N");
  assert.deepEqual((roleConflict.commands as Record<string, unknown>)["future.command"], {
    binding: "Command+Shift+U",
  });
  assert.doesNotThrow(() => validateEffectiveBindings(effectiveBindings(roleConflict)));
});

test("explicit replacement disables the previous owner atomically", () => {
  const replaced = applyKeybindingMutation(undefined, {
    commandId: "terminal.toggle",
    binding: "Command+N",
    replace: true,
  });

  assert.equal(effectiveBinding("terminal.toggle", replaced), "Command+N");
  assert.equal(effectiveBinding("chat.new", replaced), null);
});

test("quickChat.toggle defaults to Command+Shift+Space but yields to legacy global bindings and V1 custom overrides", () => {
  assert.equal(effectiveBinding("quickChat.toggle", undefined), "Command+Shift+Space");

  // Legacy dictation / assistant chords claiming Command+Shift+Space must win over newly introduced quickChat.toggle.
  const migratedDictation = migrateLegacyKeybindings(undefined, {
    dictationEnabled: true,
    dictationAccelerator: "Command+Shift+Space",
  });
  assert.equal(effectiveBinding("dictation.toggle", migratedDictation), "Command+Shift+Space");
  assert.equal(effectiveBinding("quickChat.toggle", migratedDictation), null);

  const migratedAssistant = migrateLegacyKeybindings(undefined, {
    assistant: { hotkeyEnabled: true, hotkeyAccelerator: "Command+Shift+Space" },
  });
  assert.equal(effectiveBinding("assistant.open", migratedAssistant), "Command+Shift+Space");
  assert.equal(effectiveBinding("quickChat.toggle", migratedAssistant), null);

  // Saved V1 override using Command+Shift+Space also wins over quickChat.toggle.
  const repairedV1 = repairKeybindingOverrides({
    version: 1,
    commands: { "chat.search": { binding: "Command+Shift+Space" } },
  });
  assert.equal(effectiveBinding("chat.search", repairedV1), "Command+Shift+Space");
  assert.equal(effectiveBinding("quickChat.toggle", repairedV1), null);
});

test("4c: designCanvas.find and chat.find share Command+F without a conflict", () => {
  const bindings = effectiveBindings(undefined);
  assert.doesNotThrow(() => validateEffectiveBindings(bindings));
  assert.equal(bindings["designCanvas.find"], "Command+F");
  assert.equal(bindings["chat.find"], "Command+F");
});

test("4c: designCanvas.find conflicts with every other chat and app command", () => {
  for (const binding of ["Command+.", "Command+U", "Command+Shift+,"]) {
    assert.throws(
      () => applyKeybindingMutation(undefined, { commandId: "designCanvas.find", binding }),
      (error) => error instanceof KeybindingValidationError && error.code === "conflict",
      binding,
    );
  }
});

test("4c: with designLive unavailable designCanvas.find claims no shortcut", () => {
  setUnavailableCommandCapabilities(["designLive"]);
  assert.equal(effectiveBinding("designCanvas.find", undefined), null);
  let overrides = applyKeybindingMutation(undefined, {
    commandId: "chat.find",
    binding: "Command+G",
  });
  overrides = applyKeybindingMutation(overrides, { commandId: "chat.stop", binding: "Command+F" });
  assert.equal(effectiveBinding("chat.stop", overrides), "Command+F");
  assert.equal(overrides.commands["designCanvas.find"], undefined, "nothing saved for it");
});

test("4c: a saved chat command on Command+F keeps it, and designCanvas.find is saved disabled", () => {
  const saved = {
    version: 1,
    commands: { "chat.find": { binding: "Command+G" }, "chat.stop": { binding: "Command+F" } },
  };
  const repaired = repairKeybindingOverrides(saved);
  assert.equal(effectiveBinding("chat.stop", repaired), "Command+F");
  assert.deepEqual(repaired.commands["designCanvas.find"], { disabled: true });
  assert.equal(effectiveBinding("designCanvas.find", repaired), null);
});

test("4c: rebinding Find a frame onto ⌘. is refused as Stop reply's", () => {
  const current = normalizeKeybindingOverrides(undefined);
  assert.throws(
    () =>
      applyKeybindingMutation(current, { commandId: "designCanvas.find", binding: "Command+." }),
    (error) =>
      error instanceof KeybindingValidationError &&
      error.code === "conflict" &&
      /already used by Stop reply/u.test(error.message),
  );
});

test("composer commands register default bindings and allow bare Return only in composer scope", () => {
  const defaults = effectiveBindings(undefined);
  assert.equal(defaults["composer.submit"], "Return");
  assert.equal(defaults["composer.newline"], "Shift+Return");
  assert.equal(defaults["composer.submitAlternate"], "Command+Return");

  assert.equal(normalizeAccelerator("Return"), null);
  assert.equal(normalizeAccelerator("Enter"), null);
  assert.equal(normalizeAccelerator("Return", { allowBareReturn: true }), "Return");
  assert.equal(normalizeAccelerator("Enter", { allowBareReturn: true }), "Return");
  assert.equal(normalizeAccelerator("K", { allowBareReturn: true }), null);

  assert.equal(
    acceleratorFromKeyboardEvent(
      {
        key: "Enter",
        code: "Enter",
        metaKey: false,
        ctrlKey: false,
        altKey: false,
        shiftKey: false,
      },
      "darwin",
    ),
    null,
  );
  assert.equal(
    acceleratorFromKeyboardEvent(
      {
        key: "Enter",
        code: "Enter",
        metaKey: false,
        ctrlKey: false,
        altKey: false,
        shiftKey: false,
      },
      "darwin",
      { allowBareReturn: true },
    ),
    "Return",
  );

  // Non-composer commands still require at least one modifier key.
  for (const commandId of ["chat.find", "chat.new", "composer.focus", "file.save"] as const) {
    assert.throws(
      () => applyKeybindingMutation(undefined, { commandId, binding: "Return" }),
      (error) => error instanceof KeybindingValidationError && error.code === "invalid",
      commandId,
    );
  }
});

test("composer commands can be swapped to Cmd/Ctrl+Enter submit and Enter newline and persist cleanly", () => {
  let overrides = applyKeybindingMutation(undefined, {
    commandId: "composer.submitAlternate",
    binding: "Command+Shift+Return",
  });
  overrides = applyKeybindingMutation(overrides, {
    commandId: "composer.submit",
    binding: "Command+Return",
  });
  overrides = applyKeybindingMutation(overrides, {
    commandId: "composer.newline",
    binding: "Return",
  });

  const persisted = normalizeKeybindingOverrides(JSON.parse(JSON.stringify(overrides)));
  const bindings = effectiveBindings(persisted);
  assert.equal(bindings["composer.submit"], "Command+Return");
  assert.equal(bindings["composer.newline"], "Return");
  assert.equal(bindings["composer.submitAlternate"], "Command+Shift+Return");
});

test("composer scope conflicts with composer, global, and native-menu shortcuts but not Find, terminal, or canvas", () => {
  const submit = COMMAND_BY_ID["composer.submit"];
  assert.equal(commandScopesOverlap(submit, COMMAND_BY_ID["composer.newline"]), true);
  assert.equal(commandScopesOverlap(submit, COMMAND_BY_ID["composer.submitAlternate"]), true);
  assert.equal(commandScopesOverlap(submit, COMMAND_BY_ID["composer.focus"]), true);
  assert.equal(commandScopesOverlap(submit, COMMAND_BY_ID["chat.new"]), true);
  assert.equal(commandScopesOverlap(submit, COMMAND_BY_ID["commandPalette.toggle"]), true);

  assert.equal(commandScopesOverlap(submit, COMMAND_BY_ID["chat.find"]), false);
  assert.equal(commandScopesOverlap(submit, COMMAND_BY_ID["terminal.toggle"]), false);
  assert.equal(commandScopesOverlap(submit, COMMAND_BY_ID["designCanvas.find"]), false);
  assert.equal(commandScopesOverlap(submit, COMMAND_BY_ID["file.save"]), false);

  // Assigning the same key to composer.newline while composer.submit owns it throws a conflict,
  // and replace: true atomically reassigns it.
  assert.throws(
    () =>
      applyKeybindingMutation(undefined, {
        commandId: "composer.newline",
        binding: "Return",
      }),
    (error) =>
      error instanceof KeybindingValidationError &&
      error.code === "conflict" &&
      /already used by Send message/u.test(error.message),
  );

  const replaced = applyKeybindingMutation(undefined, {
    commandId: "composer.newline",
    binding: "Return",
    replace: true,
  });
  assert.equal(effectiveBinding("composer.newline", replaced), "Return");
  assert.equal(effectiveBinding("composer.submit", replaced), null);

  // Composer can share Command+F with Find in chat without conflict.
  const sharedWithFind = applyKeybindingMutation(undefined, {
    commandId: "composer.submitAlternate",
    binding: "Command+F",
  });
  assert.equal(effectiveBinding("composer.submitAlternate", sharedWithFind), "Command+F");
  assert.equal(effectiveBinding("chat.find", sharedWithFind), "Command+F");
});
