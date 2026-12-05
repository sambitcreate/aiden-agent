import assert from "node:assert/strict";
import test from "node:test";
import type { AgentToolResult } from "@earendil-works/pi-agent-core";
import { parseBotComputerElementCapture } from "./computer-elements.js";

function captureResult(elements: Array<Record<string, unknown>>): AgentToolResult<unknown> {
  return {
    content: [
      {
        type: "text",
        text: JSON.stringify({
          target: { app: "Files", title: "Home" },
          elements,
        }),
      },
    ],
    details: {},
  };
}

test("parseBotComputerElementCapture derives editability from the fields cua-driver 0.38.0 emits, without keeping value", () => {
  // The element shapes `build_element_entry` in cua-driver 0.38.0 writes for Linux AT-SPI:
  // role, label, value (EditableText content or a Value number), enabled, selected; never
  // an editable flag or state set.
  const parsed = parseBotComputerElementCapture(
    captureResult([
      { element_index: 0, role: "entry", label: "Search", depth: 2 },
      {
        element_index: 1,
        role: "entry",
        label: "Address",
        value: "https://example.com",
        enabled: true,
        depth: 2,
      },
      { element_index: 2, role: "entry", label: "Disabled entry", enabled: false, depth: 2 },
      { element_index: 3, role: "entry", label: "Selectable entry", selected: true, depth: 2 },
      { element_index: 4, role: "text", label: "Composer", value: "secret draft", depth: 3 },
      { element_index: 5, role: "ROLE_TEXT", label: "Notes", value: "note body", depth: 3 },
      { element_index: 6, role: "text", label: "Read-only label", depth: 3 },
      {
        element_index: 7,
        role: "text",
        label: "Message row",
        value: "row text",
        selected: false,
        depth: 3,
      },
      { element_index: 8, role: "push button", label: "Save", actions: ["click"], depth: 2 },
      { element_index: 9, role: "AXTextField", label: "URL", enabled: false },
      { element_index: 10, role: "entry", label: "Driver says read-only", editable: false },
      // A text-role control with a Value interface: 0.38.0 writes its number as `value`, editable or not.
      { element_index: 11, role: "text", label: "Volume readout", value: "3.0", depth: 3 },
      { element_index: 12, role: "ROLE_TEXT", label: "Progress", value: "-1.5e-7", depth: 3 },
      { element_index: 13, role: "text", label: "Gauge", value: "NaN", depth: 3 },
    ]),
  );

  assert.equal(parsed.app, "Files");
  assert.equal(parsed.windowTitle, "Home");
  assert.deepEqual(
    parsed.elements.get(0),
    { role: "entry", label: "Search", editable: true },
    "an empty entry is still a text field",
  );
  assert.deepEqual(parsed.elements.get(1), { role: "entry", label: "Address", editable: true });
  assert.deepEqual(parsed.elements.get(2), {
    role: "entry",
    label: "Disabled entry",
    editable: false,
  });
  assert.deepEqual(parsed.elements.get(3), {
    role: "entry",
    label: "Selectable entry",
    editable: false,
  });
  assert.deepEqual(
    parsed.elements.get(4),
    { role: "text", label: "Composer", editable: true },
    "text with EditableText content",
  );
  assert.deepEqual(parsed.elements.get(5), { role: "ROLE_TEXT", label: "Notes", editable: true });
  assert.deepEqual(
    parsed.elements.get(6),
    { role: "text", label: "Read-only label" },
    "static text stays unknown",
  );
  assert.deepEqual(
    parsed.elements.get(7),
    { role: "text", label: "Message row", editable: false },
    "a selectable row is not a field",
  );
  assert.deepEqual(parsed.elements.get(8), { role: "push button", label: "Save" });
  assert.equal("editable" in parsed.elements.get(8)!, false);
  assert.deepEqual(parsed.elements.get(9), { role: "AXTextField", label: "URL", editable: false });
  assert.deepEqual(parsed.elements.get(10), {
    role: "entry",
    label: "Driver says read-only",
    editable: false,
  });
  assert.deepEqual(
    parsed.elements.get(11),
    { role: "text", label: "Volume readout" },
    "a Value-interface number proves nothing",
  );
  assert.deepEqual(parsed.elements.get(12), { role: "ROLE_TEXT", label: "Progress" });
  assert.deepEqual(parsed.elements.get(13), { role: "text", label: "Gauge" });
  for (const element of parsed.elements.values()) {
    assert.equal("value" in element, false);
  }
});
