// Recognizer vocabulary: words and phrases dictation should expect. Unlike the
// custom dictionary, which rewrites finished text, these bias recognition
// itself (transcribe.cpp models, OpenAI's prompt, Gemini's custom vocabulary). Pure
// and Electron-free so main and the renderer share the same bounds.

import { parseDictationDictionary, type DictationDictionaryEntry } from "./dictation-dictionary.js";

export const DICTATION_VOCABULARY_MAX_TERMS = 100;
export const DICTATION_VOCABULARY_MAX_TERM_LENGTH = 48;
/** A cloud prompt stays short: Whisper reads only its last ~224 tokens. */
export const DICTATION_VOCABULARY_PROMPT_MAX_CHARS = 600;

function cleanTerm(value: unknown): string | null {
  if (typeof value !== "string") return null;
  const collapsed = value
    .replace(/[\p{Cc}\p{Cf}]/gu, " ")
    .replace(/\s+/gu, " ")
    .trim();
  if (!collapsed || collapsed.length > DICTATION_VOCABULARY_MAX_TERM_LENGTH) return null;
  return collapsed;
}

function pushUnique(terms: string[], seen: Set<string>, value: unknown): void {
  if (terms.length >= DICTATION_VOCABULARY_MAX_TERMS) return;
  const term = cleanTerm(value);
  if (!term) return;
  const key = term.toLowerCase();
  if (seen.has(key)) return;
  seen.add(key);
  terms.push(term);
}

/** Validate an untrusted list: invalid and duplicate terms are dropped, and the list is bounded. */
export function parseDictationVocabulary(value: unknown): string[] {
  if (!Array.isArray(value)) return [];
  const terms: string[] = [];
  const seen = new Set<string>();
  for (const raw of value) pushUnique(terms, seen, raw);
  return terms;
}

/**
 * The words recognition is biased toward: the custom words first, then each
 * dictionary rule's written form (its replacement, or the word itself when it
 * keeps an exact spelling), capped at the vocabulary bound.
 */
export function effectiveDictationVocabulary(
  vocabulary: unknown,
  dictionary: readonly DictationDictionaryEntry[],
): string[] {
  const terms = parseDictationVocabulary(vocabulary);
  const seen = new Set(terms.map((term) => term.toLowerCase()));
  for (const entry of dictionary) pushUnique(terms, seen, entry.to || entry.from);
  return terms;
}

/** The effective vocabulary from untrusted persisted settings. */
export function dictationVocabularyFromSettings(settings: {
  dictationVocabulary?: unknown;
  dictationDictionary?: unknown;
}): string[] {
  return effectiveDictationVocabulary(
    settings.dictationVocabulary,
    parseDictationDictionary(settings.dictationDictionary),
  );
}

/** Context text for a cloud recognizer, or null when there is nothing to bias toward. */
export function dictationVocabularyPrompt(terms: readonly string[]): string | null {
  const kept: string[] = [];
  let length = "Vocabulary: .".length;
  for (const term of terms) {
    const added = term.length + (kept.length > 0 ? 2 : 0);
    if (length + added > DICTATION_VOCABULARY_PROMPT_MAX_CHARS) break;
    kept.push(term);
    length += added;
  }
  return kept.length > 0 ? `Vocabulary: ${kept.join(", ")}.` : null;
}

export type DictationVocabularyEdit = { ok: true; terms: string[] } | { ok: false; error: string };

/** Add one term, rejecting blanks, over-long terms, duplicates and a full list. */
export function addDictationVocabularyTerm(
  terms: readonly string[],
  input: string,
): DictationVocabularyEdit {
  const term = cleanTerm(input);
  if (!term) {
    return input.trim().length > DICTATION_VOCABULARY_MAX_TERM_LENGTH
      ? {
          ok: false,
          error: `Keep each word under ${DICTATION_VOCABULARY_MAX_TERM_LENGTH + 1} characters.`,
        }
      : { ok: false, error: "Type a word or phrase first." };
  }
  if (terms.some((existing) => existing.toLowerCase() === term.toLowerCase())) {
    return { ok: false, error: `“${term}” is already in the list.` };
  }
  if (terms.length >= DICTATION_VOCABULARY_MAX_TERMS) {
    return {
      ok: false,
      error: `The list holds ${DICTATION_VOCABULARY_MAX_TERMS} words. Remove one first.`,
    };
  }
  return { ok: true, terms: [...terms, term] };
}
