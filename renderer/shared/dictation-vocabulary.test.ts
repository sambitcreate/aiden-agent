import assert from "node:assert/strict";
import test from "node:test";
import {
  addDictationVocabularyTerm,
  DICTATION_VOCABULARY_MAX_TERMS,
  DICTATION_VOCABULARY_PROMPT_MAX_CHARS,
  dictationVocabularyFromSettings,
  dictationVocabularyPrompt,
  parseDictationVocabulary,
} from "./dictation-vocabulary.js";

test("an untrusted list keeps trimmed, unique, bounded terms in order", () => {
  assert.deepEqual(parseDictationVocabulary("Aiden"), []);
  assert.deepEqual(
    parseDictationVocabulary([
      "  Kube\u0000rnetes  ",
      "",
      5,
      "kube rnetes",
      "x".repeat(49),
      "Aiden",
      "AIDEN",
    ]),
    ["Kube rnetes", "Aiden"],
  );
  const many = Array.from({ length: 150 }, (_, index) => `term ${index}`);
  const parsed = parseDictationVocabulary(many);
  assert.equal(parsed.length, DICTATION_VOCABULARY_MAX_TERMS);
  assert.equal(parsed[parsed.length - 1], `term ${DICTATION_VOCABULARY_MAX_TERMS - 1}`);
});

test("the effective vocabulary puts custom words first, then each dictionary rule's written form", () => {
  const words = dictationVocabularyFromSettings({
    dictationVocabulary: ["Kubernetes", "Aiden"],
    dictationDictionary: [
      { from: "aiden", to: "Aiden" },
      { from: "pie", to: "Pi" },
      { from: "Tailscale", to: "" },
      { from: "broken" },
    ],
  });
  assert.deepEqual(words, ["Kubernetes", "Aiden", "Pi", "Tailscale", "broken"]);
  assert.deepEqual(dictationVocabularyFromSettings({}), []);
});

test("the cloud prompt names the words, stays under its budget, and is absent when empty", () => {
  assert.equal(dictationVocabularyPrompt([]), null);
  assert.equal(
    dictationVocabularyPrompt(["Aiden", "Kubernetes"]),
    "Vocabulary: Aiden, Kubernetes.",
  );
  const long = Array.from({ length: 100 }, (_, index) => `${"w".repeat(40)}${index}`);
  const prompt = dictationVocabularyPrompt(long)!;
  assert.ok(prompt.length <= DICTATION_VOCABULARY_PROMPT_MAX_CHARS);
  assert.ok(prompt.startsWith(`Vocabulary: ${long[0]}, `));
  assert.ok(prompt.endsWith("."));
});

test("adding a term rejects blanks, duplicates, long terms and a full list", () => {
  assert.deepEqual(addDictationVocabularyTerm(["Aiden"], "  Kubernetes "), {
    ok: true,
    terms: ["Aiden", "Kubernetes"],
  });
  assert.equal(addDictationVocabularyTerm([], "   ").ok, false);
  assert.equal(addDictationVocabularyTerm(["Aiden"], "aiden").ok, false);
  const long = addDictationVocabularyTerm([], "x".repeat(49));
  assert.equal(long.ok, false);
  assert.match(long.ok ? "" : long.error, /under 49 characters/);
  const full = Array.from({ length: DICTATION_VOCABULARY_MAX_TERMS }, (_, index) => `t${index}`);
  assert.equal(addDictationVocabularyTerm(full, "one more").ok, false);
});
