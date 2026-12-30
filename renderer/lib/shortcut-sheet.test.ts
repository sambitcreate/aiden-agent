import assert from "node:assert/strict";
import test from "node:test";
import { applyKeybindingMutation, effectiveBindings, type CommandId } from "../shared/keybindings";
import { shortcutSheet, type ShortcutSheetSection } from "./shortcut-sheet";

const defaults = () => effectiveBindings(undefined);

function row(sections: ShortcutSheetSection[], title: string) {
  for (const section of sections) {
    const found = section.rows.find((entry) => entry.title === title);
    if (found) return { section: section.title, ...found };
  }
  return null;
}

test("the list groups keys as set, with ⌘1–⌘9 as one row and the built-in keys beside them", () => {
  const sections = shortcutSheet(defaults(), { platform: "darwin" });
  assert.deepEqual(
    sections.map((section) => section.title),
    ["General", "Moving around", "In a chat", "Workspace"],
  );
  assert.deepEqual(row(sections, "Find in chat"), {
    section: "In a chat",
    id: "chat.find",
    title: "Find in chat",
    keys: ["Command+F"],
  });
  const jump = row(sections, "Open a chat by its number");
  assert.equal(jump?.range, true);
  assert.deepEqual(jump?.keys, ["Command+1", "Command+9"]);
  assert.equal(row(sections, "Open chat 3"), null, "not nine separate rows");
  assert.equal(row(sections, "Next / previous area")?.section, "Moving around");
  assert.equal(row(sections, "Allow once")?.section, "In a chat");
  // Commands without a key aren't listed.
  assert.equal(row(sections, "Rename chat…"), null);
});

test("a changed key shows as changed, and a custom key for a number breaks the run into rows", () => {
  let overrides = applyKeybindingMutation(undefined, {
    commandId: "chat.find",
    binding: "Command+Shift+G",
  });
  overrides = applyKeybindingMutation(overrides, {
    commandId: "chat.jump.2",
    binding: "Command+Alt+2",
  });
  overrides = applyKeybindingMutation(overrides, { commandId: "chat.stop", disabled: true });
  const sections = shortcutSheet(effectiveBindings(overrides), { platform: "darwin" });
  assert.deepEqual(row(sections, "Find in chat")?.keys, ["Command+Shift+G"]);
  assert.equal(row(sections, "Stop reply"), null, "turned off");
  assert.equal(row(sections, "Open a chat by its number"), null);
  assert.deepEqual(row(sections, "Open chat 2"), {
    section: "Moving around",
    id: "chat.jump.2",
    title: "Open chat 2",
    keys: ["Command+Alt+2"],
  });
  assert.deepEqual(row(sections, "Open chat 9")?.keys, ["Command+9"]);
});

test("a key given to a Studio command shows only while that Studio is on", () => {
  const bindings = { ...defaults(), "images.open": "Command+Alt+I" } as Record<
    CommandId,
    string | null
  >;
  assert.equal(row(shortcutSheet(bindings, { platform: "darwin" }), "Open Create Images"), null);
  assert.equal(
    row(
      shortcutSheet(bindings, { platform: "darwin", capabilities: { createImages: true } }),
      "Open Create Images",
    )?.section,
    "Moving around",
  );
});

test("⌘⇧L lists Toggle design mode only while design mode is available", () => {
  assert.equal(row(shortcutSheet(defaults(), { platform: "darwin" }), "Toggle design mode"), null);
  const on = row(
    shortcutSheet(defaults(), { platform: "darwin", capabilities: { designMode: true } }),
    "Toggle design mode",
  );
  assert.deepEqual(on?.keys, ["Command+Shift+L"]);
  assert.equal(on?.section, "Workspace");
});

test("the design canvas keys get their own section only while design mode is available", () => {
  const off = shortcutSheet(defaults(), { platform: "darwin" });
  assert.equal(
    off.some((section) => section.title === "Design canvas"),
    false,
  );
  assert.equal(row(off, "Rename the selected frame"), null);
  const on = shortcutSheet(defaults(), { platform: "darwin", capabilities: { designMode: true } });
  assert.equal(on[on.length - 1]?.title, "Design canvas");
  assert.deepEqual(row(on, "Rename the selected frame")?.keys, ["F2"]);
  assert.deepEqual(row(on, "Add a note")?.keys, ["N"]);
  const found = shortcutSheet(defaults(), {
    platform: "darwin",
    capabilities: { designMode: true },
    query: "rename",
  });
  assert.ok(row(found, "Rename the selected frame"));
});

test("⌘⇧D is not bound to anything", () => {
  const sections = shortcutSheet(defaults(), {
    platform: "darwin",
    capabilities: { createImages: true },
  });
  const keys = sections.flatMap((section) =>
    section.rows.flatMap((entry) => [...entry.keys, ...(entry.alsoKeys ?? [])]),
  );
  assert.ok(keys.length > 0);
  assert.equal(keys.includes("Command+Shift+D"), false);
  assert.ok(
    Object.values(defaults()).every((binding) => binding !== "Command+Shift+D"),
    "no command reserves it either",
  );
});

test("searching matches titles, conditions and the keys as shown on this computer", () => {
  const titles = (query: string, platform: "darwin" | "linux" = "darwin") =>
    shortcutSheet(defaults(), { platform, query }).flatMap((section) =>
      section.rows.map((entry) => entry.title),
    );
  assert.deepEqual(titles("F6"), ["Next / previous area"]);
  assert.ok(titles("⌘F").includes("Find in chat"));
  assert.ok(titles("ctrl+f", "linux").includes("Find in chat"));
  assert.deepEqual(titles("approval"), ["Allow once", "Deny"], "words from when a key applies");
  assert.ok(titles("⌘G").includes("Next / previous match"), "the other way to do it");
  assert.deepEqual(shortcutSheet(defaults(), { platform: "darwin", query: "zzz" }), []);
});

test("3c: the live-page duplicate row shows only with designLive", () => {
  const plain = shortcutSheet(defaults(), {
    platform: "darwin",
    capabilities: { designMode: true },
  });
  assert.equal(row(plain, "Duplicate a live page as a variant"), null);
  const live = shortcutSheet(defaults(), {
    platform: "darwin",
    capabilities: { designMode: true, designLive: true },
  });
  const found = row(live, "Duplicate a live page as a variant");
  assert.deepEqual(found?.keys, ["Command+D"]);
  assert.equal(found?.section, "Design canvas");
});

test("4a: canvas-inspect is listed only with designLive", () => {
  const plain = shortcutSheet(defaults(), {
    platform: "darwin",
    capabilities: { designMode: true },
  });
  assert.equal(row(plain, "Inspect tool"), null);
  const live = shortcutSheet(defaults(), {
    platform: "darwin",
    capabilities: { designMode: true, designLive: true },
  });
  const found = row(live, "Inspect tool");
  assert.deepEqual(found?.keys, ["X"]);
  assert.equal(found?.section, "Design canvas");
});

test("4c: Find a frame is listed under Design canvas only with designLive", () => {
  const plain = shortcutSheet(defaults(), {
    platform: "darwin",
    capabilities: { designMode: true },
  });
  assert.equal(row(plain, "Find a frame"), null);
  const live = shortcutSheet(defaults(), {
    platform: "darwin",
    capabilities: { designMode: true, designLive: true },
  });
  const found = row(live, "Find a frame");
  assert.deepEqual(found?.keys, ["Command+F"]);
  assert.equal(found?.section, "Design canvas");
});

test("4c: Tidy up, Copy as image and Keep a measurement are listed only with designLive", () => {
  const plain = shortcutSheet(defaults(), {
    platform: "darwin",
    capabilities: { designMode: true },
  });
  for (const title of ["Tidy up", "Copy as image", "Keep a measurement"])
    assert.equal(row(plain, title), null, title);
  const live = shortcutSheet(defaults(), {
    platform: "darwin",
    capabilities: { designMode: true, designLive: true },
  });
  assert.deepEqual(row(live, "Tidy up")?.keys, ["Shift+T"]);
  const copy = row(live, "Copy as image");
  assert.deepEqual([copy?.keys, copy?.alsoKeys], [["Command+Shift+C"], ["Command+Alt+Shift+C"]]);
  assert.deepEqual(row(live, "Keep a measurement")?.keys, ["Alt+S"]);
  for (const title of ["Tidy up", "Copy as image", "Keep a measurement"])
    assert.equal(row(live, title)?.section, "Design canvas");
  assert.match(row(live, "Inspect tool")?.description ?? "", /⌥S keeps it/);
  // Searching by the key as shown finds it.
  const found = shortcutSheet(defaults(), {
    platform: "darwin",
    capabilities: { designMode: true, designLive: true },
    query: "⌘⇧C",
  });
  assert.ok(row(found, "Copy as image"));
});

test("composer shortcuts appear under In a chat with active bindings instead of fixed Send / new line", () => {
  const defaultSheet = shortcutSheet(defaults(), { platform: "darwin" });
  assert.equal(row(defaultSheet, "Send / new line"), null);
  assert.deepEqual(row(defaultSheet, "Send message"), {
    section: "In a chat",
    id: "composer.submit",
    title: "Send message",
    keys: ["Return"],
  });
  assert.deepEqual(row(defaultSheet, "Insert new line"), {
    section: "In a chat",
    id: "composer.newline",
    title: "Insert new line",
    keys: ["Shift+Return"],
  });
  assert.deepEqual(row(defaultSheet, "Alternate busy send"), {
    section: "In a chat",
    id: "composer.submitAlternate",
    title: "Alternate busy send",
    keys: ["Command+Return"],
  });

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
  const customSheet = shortcutSheet(effectiveBindings(overrides), { platform: "darwin" });
  assert.deepEqual(row(customSheet, "Send message")?.keys, ["Command+Return"]);
  assert.deepEqual(row(customSheet, "Insert new line")?.keys, ["Return"]);
  assert.deepEqual(row(customSheet, "Alternate busy send")?.keys, ["Command+Shift+Return"]);
});
