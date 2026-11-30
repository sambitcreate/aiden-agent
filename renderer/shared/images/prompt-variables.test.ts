import assert from "node:assert/strict";
import test from "node:test";
import {
  collectVariableMap,
  extractPromptVariables,
  interpolatePromptVariables,
  parseKeyValueLines,
  sanitizeVariableName,
} from "./prompt-variables.js";

test("sanitizeVariableName converts display node titles into identifier-safe keys", () => {
  assert.equal(sanitizeVariableName("Art Style"), "art_style");
  assert.equal(sanitizeVariableName("  Camera-Angle #2!  "), "camera-angle_2");
  assert.equal(sanitizeVariableName("35mm Lens"), "_35mm_lens");
  assert.equal(sanitizeVariableName("   !!!   "), "");
});

test("parseKeyValueLines parses valid key=value lines and ignores plain prose", () => {
  const parsed = parseKeyValueLines([
    "subject = a porcelain owl",
    "This line has no equals sign",
    "lighting=warm golden hour",
    "style_1 = impressionist oil painting",
    "123invalid=ignored",
  ].join("\n"));
  assert.deepEqual(parsed, {
    subject: "a porcelain owl",
    lighting: "warm golden hour",
    style_1: "impressionist oil painting",
  });
});

test("extractPromptVariables lists unique token names in order of first appearance", () => {
  assert.deepEqual(
    extractPromptVariables("A ${subject} in ${lighting}, close-up of ${subject} with ${camera-lens}"),
    ["subject", "lighting", "camera-lens"],
  );
  assert.deepEqual(extractPromptVariables("No tokens here ${123bad} ${}"), []);
});

test("collectVariableMap binds sanitized node titles and key=value lines with later sources winning", () => {
  const map = collectVariableMap([
    { title: "Art Style", text: "watercolor on cold-press paper" },
    { title: "Scene Vars", text: "subject=red fox\nart_style=linocut print\nlighting=dawn mist" },
    { title: "Lighting", text: "soft overcast glow" },
  ]);
  assert.equal(map.art_style, "linocut print");
  assert.equal(map.subject, "red fox");
  assert.equal(map.lighting, "soft overcast glow");
});

test("interpolatePromptVariables substitutes exact and normalized keys while preserving unknown tokens", () => {
  const vars = collectVariableMap([
    { title: "Art Style", text: "cel-shaded anime" },
    { text: "subject=cyberpunk tea stall" },
  ]);
  const result = interpolatePromptVariables(
    "A ${subject} rendered in ${Art Style}? No, ${art_style} and ${ART_STYLE}, plus ${missing_var}.",
    vars,
  );
  assert.equal(
    result.text,
    "A cyberpunk tea stall rendered in ${Art Style}? No, cel-shaded anime and cel-shaded anime, plus ${missing_var}.",
  );
  assert.deepEqual(result.resolved, ["subject", "art_style", "ART_STYLE"]);
  assert.deepEqual(result.unresolved, ["missing_var"]);
});

test("interpolatePromptVariables does not resolve Object.prototype keys", () => {
  const result = interpolatePromptVariables("Test ${toString} and ${constructor}", { subject: "cat" });
  assert.equal(result.text, "Test ${toString} and ${constructor}");
  assert.deepEqual(result.resolved, []);
  assert.deepEqual(result.unresolved, ["toString", "constructor"]);
});
