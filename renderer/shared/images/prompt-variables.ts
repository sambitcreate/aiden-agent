// Prompt variable parsing and `${varName}` interpolation shared by Prompt and
// Prompt List nodes. Electron-free.

export const PROMPT_VARIABLE_TOKEN = /\$\{([A-Za-z_][A-Za-z0-9_-]{0,63})\}/gu;

const KEY_VALUE_LINE = /^\s*([A-Za-z_][A-Za-z0-9_-]{0,63})\s*=\s*(.+?)\s*$/u;

export interface PromptVariableSource {
  /** Optional node title; sanitized to a variable name when present. */
  title?: string;
  /** Upstream text content; may contain `key=value` lines and/or plain text. */
  text: string;
}

export interface InterpolatedPrompt {
  text: string;
  resolved: string[];
  unresolved: string[];
}

/**
 * Converts a display node title (for example "Art Style" or "Camera-Angle")
 * into a lowercase variable identifier ("art_style", "camera-angle"). Returns
 * an empty string when no identifier characters remain.
 */
export function sanitizeVariableName(raw: string): string {
  const cleaned = raw
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9_-]+/gu, "_")
    .replace(/^_+|_+$/gu, "");
  if (cleaned.length === 0) return "";
  const prefixed = /^[0-9-]/u.test(cleaned) ? `_${cleaned}` : cleaned;
  return prefixed.slice(0, 64);
}

/**
 * Extracts `key=value` lines from an upstream text block. Lines that do not
 * match `identifier=value` are ignored.
 */
export function parseKeyValueLines(text: string): Record<string, string> {
  const result: Record<string, string> = Object.create(null) as Record<string, string>;
  for (const line of text.split(/\r?\n/u)) {
    const match = KEY_VALUE_LINE.exec(line);
    if (!match) continue;
    const key = match[1]!;
    const value = match[2]!.trim();
    result[key] = value;
  }
  return { ...result };
}

/**
 * Lists distinct `${varName}` tokens referenced in `template`, in order of first
 * appearance.
 */
export function extractPromptVariables(template: string): string[] {
  const seen = new Set<string>();
  const names: string[] = [];
  for (const match of template.matchAll(PROMPT_VARIABLE_TOKEN)) {
    const name = match[1]!;
    if (!seen.has(name)) {
      seen.add(name);
      names.push(name);
    }
  }
  return names;
}

/**
 * Collects variables from ordered upstream connected text sources.
 * - A source with a non-empty `title` binds `sanitizeVariableName(title)` to its trimmed text.
 * - Any `key=value` lines in `text` bind each named key (taking precedence over the title binding
 *   when the key matches).
 * - Later sources override earlier sources for the same key.
 */
export function collectVariableMap(sources: readonly PromptVariableSource[]): Record<string, string> {
  const result: Record<string, string> = Object.create(null) as Record<string, string>;
  for (const source of sources) {
    const trimmed = source.text.trim();
    if (source.title) {
      const titleKey = sanitizeVariableName(source.title);
      if (titleKey) result[titleKey] = trimmed;
    }
    const pairs = parseKeyValueLines(source.text);
    for (const [key, value] of Object.entries(pairs)) {
      result[key] = value;
    }
  }
  return { ...result };
}

/**
 * Replaces `${varName}` tokens in `template` using `variables`. Lookup tries the
 * exact variable name first and falls back to `sanitizeVariableName(varName)`.
 * Unknown tokens stay intact and are listed in `unresolved`.
 */
export function interpolatePromptVariables(
  template: string,
  variables: Readonly<Record<string, string>>,
): InterpolatedPrompt {
  const normalized = new Map<string, string>();
  for (const [key, value] of Object.entries(variables)) {
    if (!Object.prototype.hasOwnProperty.call(variables, key)) continue;
    const lower = sanitizeVariableName(key);
    if (lower && !normalized.has(lower)) normalized.set(lower, value);
  }
  const resolvedSet = new Set<string>();
  const unresolvedSet = new Set<string>();
  const text = template.replace(PROMPT_VARIABLE_TOKEN, (token, name: string) => {
    if (Object.prototype.hasOwnProperty.call(variables, name)) {
      resolvedSet.add(name);
      return variables[name]!;
    }
    const fallbackKey = sanitizeVariableName(name);
    if (fallbackKey && normalized.has(fallbackKey)) {
      resolvedSet.add(name);
      return normalized.get(fallbackKey)!;
    }
    unresolvedSet.add(name);
    return token;
  });
  return {
    text,
    resolved: [...resolvedSet],
    unresolved: [...unresolvedSet],
  };
}
