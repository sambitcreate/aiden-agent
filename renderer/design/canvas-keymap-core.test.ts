import assert from "node:assert/strict";
import test from "node:test";
import { resolveCanvasKey, type CanvasKeyEvent } from "../canvas/canvas-keymap-core";
import { resolveDesignCanvasKey } from "./canvas-keymap-core";

const key = (code: string, overrides: Partial<CanvasKeyEvent> = {}): CanvasKeyEvent => ({
  key: code.replace(/^Key|^Digit/u, "").toLowerCase(),
  code,
  metaKey: false,
  ctrlKey: false,
  altKey: false,
  shiftKey: false,
  repeat: false,
  isComposing: false,
  ...overrides,
});
const mac = { editable: false, platform: "darwin" } as const;
const other = { editable: false, platform: "other" } as const;

test("Command chords undo, redo and duplicate on a Mac", () => {
  assert.deepEqual(resolveDesignCanvasKey(key("KeyZ", { metaKey: true }), mac), { type: "undo" });
  assert.deepEqual(resolveDesignCanvasKey(key("KeyZ", { metaKey: true, shiftKey: true }), mac), {
    type: "redo",
  });
  assert.deepEqual(resolveDesignCanvasKey(key("KeyD", { metaKey: true }), mac), {
    type: "duplicate",
  });
  assert.equal(
    resolveDesignCanvasKey(key("KeyZ", { ctrlKey: true }), mac),
    null,
    "Control is not Command on a Mac",
  );
  assert.equal(resolveDesignCanvasKey(key("KeyZ", { metaKey: true, altKey: true }), mac), null);
});

test("Control replaces Command elsewhere", () => {
  assert.deepEqual(resolveDesignCanvasKey(key("KeyZ", { ctrlKey: true }), other), { type: "undo" });
  assert.deepEqual(resolveDesignCanvasKey(key("KeyZ", { ctrlKey: true, shiftKey: true }), other), {
    type: "redo",
  });
  assert.deepEqual(resolveDesignCanvasKey(key("KeyD", { ctrlKey: true }), other), {
    type: "duplicate",
  });
  assert.equal(resolveDesignCanvasKey(key("KeyZ", { metaKey: true }), other), null);
});

test("unmodified keys delete, fit the selection, escape and enter", () => {
  assert.deepEqual(resolveDesignCanvasKey(key("Backspace", { key: "Backspace" }), mac), {
    type: "delete",
  });
  assert.deepEqual(resolveDesignCanvasKey(key("Delete", { key: "Delete" }), other), {
    type: "delete",
  });
  assert.deepEqual(resolveDesignCanvasKey(key("Digit2", { shiftKey: true, key: "@" }), mac), {
    type: "fitSelection",
  });
  assert.deepEqual(resolveDesignCanvasKey(key("Escape", { key: "Escape" }), mac), {
    type: "escape",
  });
  assert.deepEqual(resolveDesignCanvasKey(key("Enter", { key: "Enter" }), mac), { type: "enter" });
  assert.deepEqual(resolveDesignCanvasKey(key("NumpadEnter", { key: "Enter" }), other), {
    type: "enter",
  });
  assert.equal(resolveDesignCanvasKey(key("Enter", { key: "Enter", shiftKey: true }), mac), null);
  assert.equal(resolveDesignCanvasKey(key("Enter", { key: "Enter", repeat: true }), mac), null);
  assert.equal(
    resolveDesignCanvasKey(key("Backspace", { key: "Backspace", metaKey: true }), mac),
    null,
  );
});

test("F2 renames the selected frame and N adds a note, but not with a modifier or held down", () => {
  assert.deepEqual(resolveDesignCanvasKey(key("F2", { key: "F2" }), mac), { type: "rename" });
  assert.deepEqual(resolveDesignCanvasKey(key("KeyN"), other), { type: "addNote" });
  assert.equal(resolveDesignCanvasKey(key("KeyN", { shiftKey: true, key: "N" }), mac), null);
  assert.equal(resolveDesignCanvasKey(key("KeyN", { repeat: true }), mac), null);
  assert.equal(
    resolveDesignCanvasKey(key("KeyN", { metaKey: true }), mac),
    null,
    "Command-N stays the app's new chat",
  );
  assert.equal(
    resolveDesignCanvasKey(key("KeyN"), { editable: true, platform: "darwin" }),
    null,
    "typing n in a note",
  );
});

test("I shows or hides the side panel, but not with a modifier or while typing", () => {
  assert.deepEqual(resolveDesignCanvasKey(key("KeyI"), mac), { type: "panel" });
  assert.equal(
    resolveDesignCanvasKey(key("KeyI", { metaKey: true, altKey: true }), mac),
    null,
    "Option-Command-I stays the developer tools",
  );
  assert.equal(resolveDesignCanvasKey(key("KeyI", { shiftKey: true, key: "I" }), other), null);
  assert.equal(
    resolveDesignCanvasKey(key("KeyI"), { editable: true, platform: "darwin" }),
    null,
    "typing i in a note",
  );
});

test("C turns on the comment tool, but Command-C still copies", () => {
  assert.deepEqual(resolveDesignCanvasKey(key("KeyC"), mac), { type: "comment" });
  assert.equal(resolveDesignCanvasKey(key("KeyC", { metaKey: true }), mac), null);
  assert.equal(resolveDesignCanvasKey(key("KeyC", { ctrlKey: true }), other), null);
  assert.equal(
    resolveDesignCanvasKey(key("KeyC"), { editable: true, platform: "other" }),
    null,
    "typing c in a comment",
  );
});

test("inside a text field every design key is left to the field, so Command-Z undoes typing", () => {
  const editable = { editable: true, platform: "darwin" } as const;
  for (const event of [
    key("KeyZ", { metaKey: true }),
    key("KeyZ", { metaKey: true, shiftKey: true }),
    key("KeyD", { metaKey: true }),
    key("Backspace", { key: "Backspace" }),
    key("Delete", { key: "Delete" }),
    key("Digit2", { shiftKey: true, key: "@" }),
    key("Escape", { key: "Escape" }),
    key("KeyV"),
  ]) {
    assert.equal(resolveDesignCanvasKey(event, editable), null, event.code);
  }
});

test("while composing text nothing resolves", () => {
  assert.equal(
    resolveDesignCanvasKey(key("KeyZ", { metaKey: true, isComposing: true }), mac),
    null,
  );
  assert.equal(
    resolveDesignCanvasKey(key("Backspace", { key: "Backspace", isComposing: true }), mac),
    null,
  );
});

test("the shared canvas keys still resolve as they do on every canvas", () => {
  const shared = [
    key("KeyV"),
    key("KeyH"),
    key("Equal", { key: "=" }),
    key("Minus", { key: "-" }),
    key("Digit0", { shiftKey: true, key: ")" }),
    key("Digit1", { shiftKey: true, key: "!" }),
    key("KeyM"),
  ];
  for (const event of shared) {
    const expected = resolveCanvasKey(event, { editable: false });
    assert.notEqual(expected, null, event.code);
    assert.deepEqual(resolveDesignCanvasKey(event, mac), expected, event.code);
  }
});

test("letters choose the drawing tools, with Shift for the arrow and the pen", () => {
  const tools = Object.fromEntries(
    [
      ["KeyT", false],
      ["KeyF", false],
      ["KeyR", false],
      ["KeyO", false],
      ["KeyL", false],
      ["KeyL", true],
      ["KeyP", false],
      ["KeyP", true],
    ].map(([code, shiftKey]) => {
      const command = resolveDesignCanvasKey(
        key(code as string, { shiftKey: shiftKey as boolean }),
        mac,
      );
      return [
        `${shiftKey ? "Shift+" : ""}${code}`,
        command?.type === "draw" ? command.tool : command,
      ];
    }),
  );
  assert.deepEqual(tools, {
    KeyT: "text",
    KeyF: "frame",
    KeyR: "rect",
    KeyO: "oval",
    KeyL: "line",
    "Shift+KeyL": "arrow",
    KeyP: "pencil",
    "Shift+KeyP": "pen",
  });
  // Not while typing, not held down, and not with Command (Command-R is the app's).
  assert.equal(resolveDesignCanvasKey(key("KeyR"), { ...mac, editable: true }), null);
  assert.equal(resolveDesignCanvasKey(key("KeyR", { repeat: true }), mac), null);
  assert.equal(resolveDesignCanvasKey(key("KeyR", { metaKey: true }), mac), null);
  // ⇧T isn't a drawing tool: it is Tidy up (4c).
  assert.deepEqual(resolveDesignCanvasKey(key("KeyT", { shiftKey: true }), mac), { type: "tidy" });
});

test("4a: X is inspect; ⇧X, ⌘X, ⌥X and repeats aren't", () => {
  assert.deepEqual(resolveDesignCanvasKey(key("KeyX"), mac), { type: "inspect" });
  assert.deepEqual(resolveDesignCanvasKey(key("KeyX"), other), { type: "inspect" });
  assert.equal(
    resolveDesignCanvasKey(key("KeyX", { shiftKey: true }), mac)?.type === "inspect",
    false,
  );
  assert.equal(resolveDesignCanvasKey(key("KeyX", { metaKey: true }), mac), null, "⌘X cuts");
  assert.equal(resolveDesignCanvasKey(key("KeyX", { ctrlKey: true }), other), null);
  assert.equal(
    resolveDesignCanvasKey(key("KeyX", { altKey: true }), mac)?.type === "inspect",
    false,
  );
  assert.equal(
    resolveDesignCanvasKey(key("KeyX", { repeat: true }), mac)?.type === "inspect",
    false,
  );
  assert.equal(
    resolveDesignCanvasKey(key("KeyX"), { editable: true, platform: "darwin" }),
    null,
    "typing x",
  );
});

test("4c: Shift+T resolves to tidy; T stays the Text tool; Shift+T with ⌘, Ctrl or Alt, or repeated, resolves nothing", () => {
  for (const platform of [mac, other]) {
    assert.deepEqual(resolveDesignCanvasKey(key("KeyT", { shiftKey: true }), platform), {
      type: "tidy",
    });
    assert.deepEqual(resolveDesignCanvasKey(key("KeyT"), platform), { type: "draw", tool: "text" });
    for (const extra of [
      { metaKey: true },
      { ctrlKey: true },
      { altKey: true },
      { repeat: true },
    ]) {
      assert.equal(
        resolveDesignCanvasKey(key("KeyT", { shiftKey: true, ...extra }), platform),
        null,
        JSON.stringify(extra),
      );
    }
  }
  assert.equal(
    resolveDesignCanvasKey(key("KeyT", { shiftKey: true }), { ...mac, editable: true }),
    null,
    "typing in a field",
  );
});

test("4c: ⇧⌘C and ⌥⇧⌘C copy as image on macOS, and Ctrl+Shift+C and Ctrl+Alt+Shift+C off it; ⌘C alone and repeats don't", () => {
  const copy = { type: "copyImage" };
  assert.deepEqual(
    resolveDesignCanvasKey(key("KeyC", { metaKey: true, shiftKey: true }), mac),
    copy,
  );
  assert.deepEqual(
    resolveDesignCanvasKey(key("KeyC", { metaKey: true, altKey: true, shiftKey: true }), mac),
    copy,
  );
  assert.deepEqual(
    resolveDesignCanvasKey(key("KeyC", { ctrlKey: true, shiftKey: true }), other),
    copy,
  );
  assert.deepEqual(
    resolveDesignCanvasKey(key("KeyC", { ctrlKey: true, altKey: true, shiftKey: true }), other),
    copy,
  );
  assert.equal(
    resolveDesignCanvasKey(key("KeyC", { metaKey: true }), mac),
    null,
    "⌘C is the system's copy",
  );
  assert.equal(
    resolveDesignCanvasKey(key("KeyC", { ctrlKey: true, shiftKey: true }), mac),
    null,
    "Control isn't Command on a Mac",
  );
  assert.equal(
    resolveDesignCanvasKey(key("KeyC", { metaKey: true, shiftKey: true, repeat: true }), mac),
    null,
  );
  assert.equal(
    resolveDesignCanvasKey(key("KeyC", { metaKey: true, shiftKey: true }), {
      ...mac,
      editable: true,
    }),
    null,
  );
});
