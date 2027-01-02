/**
 * Unified credential-redaction engine and grouped runtime secret registry for
 * text that leaves its trust boundary (bot error cards, model prompts,
 * diagnostics, forked subagent context, Git/GitHub errors, and child stderr).
 *
 * Pure JS/TS (no `node:*` imports) because `renderer/shared/` also imports it.
 * Patterns are ordered: whole private-key blocks first, then keyed assignments,
 * then Authorization/Bearer/Basic headers, then self-identifying vendor token
 * formats, then URL credentials, then dynamically registered runtime secrets.
 */

import { BARE_CREDENTIAL_TOKEN } from "../../renderer/shared/credential-tokens.js";

const PRIVATE_KEY_BLOCK =
  /-----BEGIN (?:[^-\n]+ )?PRIVATE KEY-----[\s\S]*?-----END (?:[^-\n]+ )?PRIVATE KEY-----/giu;
// A key block whose tail was cut off (e.g. a bounded diagnostic record) still
// starts with a BEGIN marker: redact the remainder rather than leaking key material.
const UNTERMINATED_PRIVATE_KEY_BLOCK = /-----BEGIN (?:[^-\n]+ )?PRIVATE KEY-----[\s\S]*$/giu;

const KEYED_CREDENTIAL_ASSIGNMENT =
  /((?<![A-Za-z0-9_-])(?:access[._ -]?token|api[._ -]?key|authorization|aws[._ -]?(?:access[._ -]?key[._ -]?id|secret[._ -]?access[._ -]?key|session[._ -]?token)|client[._ -]?secret|connection[._ -]?string|cookie|credential(?:s)?|database[._ -]?url|db[._ -]?url|encryption[._ -]?key|github[._ -]?token|id[._ -]?token|passwd|password|private[._ -]?token|pwd|refresh[._ -]?token|secret(?:[._ -]?(?:key|token))?|session[._ -]?id|set[._ -]?cookie|signing[._ -]?key|token)\s*(?:["']?\s*:\s*|=\s*))((?:Basic|Bearer)\s*[:=]?\s*(?:(?!&[A-Za-z0-9_.%+-]+=)[^\s,;<>])+|"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|(?:(?!&[A-Za-z0-9_.%+-]+=)[^\s,;<>])+)/giu;

const AUTHORIZATION_SCHEME_VALUE =
  /(?<![A-Za-z0-9])(Basic|Bearer)(\s*[:=]?\s+)([A-Za-z0-9._~+/=-]{4,})/giu;

const GOOGLE_OAUTH_TOKEN =
  /(?<![A-Za-z0-9])(?:ya29\.[A-Za-z0-9._-]{4,}|1\/\/[A-Za-z0-9._-]{20,})/gu;

const URL_SECRET_QUERY =
  /([?&](?:access_token|api_key|apikey|auth|client_id|code|code_challenge|code_verifier|key|password|private_token|sig|signature|state|token|x-amz-signature)=)[^&\s"'<>]+/giu;

const ALREADY_MASKED_VALUE = /^["']?(?:\*{3,}|\[(?:redacted|withheld|credential redacted)\])/iu;

const MIN_REGISTERED_SECRET_LENGTH = 8;
const MIN_DICTIONARY_WORD_LENGTH = 16;
const IGNORED_SECRET_LITERALS = new Set([
  "true",
  "false",
  "null",
  "none",
  "undefined",
  "auto",
  "automatic",
  "automatically",
  "bearer",
  "basic",
  "default",
  "development",
  "disabled",
  "enabled",
  "oauth",
  "production",
  "staging",
  "testing",
]);
const DEFAULT_SECRET_GROUP = "__default__";

interface CompiledSecretEntry {
  literal: string;
  percentPattern?: RegExp;
}

const secretGroups = new Map<string, Set<string>>();
let compiledSecretEntries: readonly CompiledSecretEntry[] | undefined;

function regexLiteral(value: string): string {
  return value.replace(/[.*+?^${}()|[\]\\]/gu, "\\$&");
}

function percentEncodedPattern(value: string): RegExp | undefined {
  let source = "";
  let containsEscape = false;
  for (let index = 0; index < value.length; index += 1) {
    if (
      value[index] === "%" &&
      /^[0-9a-f]$/iu.test(value[index + 1] ?? "") &&
      /^[0-9a-f]$/iu.test(value[index + 2] ?? "")
    ) {
      containsEscape = true;
      const first = value[index + 1]!;
      const second = value[index + 2]!;
      const hex = (character: string) =>
        /[a-f]/iu.test(character)
          ? `[${character.toLowerCase()}${character.toUpperCase()}]`
          : character;
      source += `%${hex(first)}${hex(second)}`;
      index += 2;
    } else {
      source += regexLiteral(value[index]!);
    }
  }
  return containsEscape ? new RegExp(source, "gu") : undefined;
}

function normalizeRegisterableSecret(value: unknown): string | undefined {
  if (typeof value !== "string") return undefined;
  const trimmed = value.trim();
  if (trimmed.length < MIN_REGISTERED_SECRET_LENGTH) return undefined;
  if (IGNORED_SECRET_LITERALS.has(trimmed.toLowerCase())) return undefined;
  // A short dictionary-like word would replace that word everywhere it appears
  // in prose; keep only opaque values or long passphrases in the registry.
  if (/^\p{L}+$/u.test(trimmed) && trimmed.length < MIN_DICTIONARY_WORD_LENGTH) return undefined;
  if (new Set(trimmed).size <= 1) return undefined;
  return trimmed;
}

function utf8BytesOf(value: string): number[] {
  const bytes: number[] = [];
  for (let index = 0; index < value.length; index += 1) {
    let codePoint = value.charCodeAt(index);
    if (codePoint >= 0xd800 && codePoint <= 0xdbff && index + 1 < value.length) {
      const next = value.charCodeAt(index + 1);
      if (next >= 0xdc00 && next <= 0xdfff) {
        codePoint = 0x10000 + ((codePoint - 0xd800) << 10) + (next - 0xdc00);
        index += 1;
      } else {
        codePoint = 0xfffd;
      }
    } else if (codePoint >= 0xd800 && codePoint <= 0xdfff) {
      codePoint = 0xfffd;
    }
    if (codePoint < 0x80) {
      bytes.push(codePoint);
    } else if (codePoint < 0x800) {
      bytes.push(0xc0 | (codePoint >> 6), 0x80 | (codePoint & 0x3f));
    } else if (codePoint < 0x10000) {
      bytes.push(
        0xe0 | (codePoint >> 12),
        0x80 | ((codePoint >> 6) & 0x3f),
        0x80 | (codePoint & 0x3f),
      );
    } else {
      bytes.push(
        0xf0 | (codePoint >> 18),
        0x80 | ((codePoint >> 12) & 0x3f),
        0x80 | ((codePoint >> 6) & 0x3f),
        0x80 | (codePoint & 0x3f),
      );
    }
  }
  return bytes;
}

const BASE64_ALPHABET = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

function base64Encode(value: string): string {
  const bytes = utf8BytesOf(value);
  let output = "";
  for (let index = 0; index < bytes.length; index += 3) {
    const first = bytes[index]!;
    const second = bytes[index + 1];
    const third = bytes[index + 2];
    output += BASE64_ALPHABET.charAt(first >> 2);
    output += BASE64_ALPHABET.charAt(((first & 3) << 4) | ((second ?? 0) >> 4));
    output +=
      second === undefined
        ? "="
        : BASE64_ALPHABET.charAt(((second & 15) << 2) | ((third ?? 0) >> 6));
    output += third === undefined ? "=" : BASE64_ALPHABET.charAt(third & 63);
  }
  return output;
}

function expandSecretForms(raw: string, minFormLength = MIN_REGISTERED_SECRET_LENGTH): string[] {
  const effectiveMinLength = Math.max(1, minFormLength);
  if (raw.length < effectiveMinLength) return [];
  const forms = new Set<string>([raw]);
  const jsonEscaped = JSON.stringify(raw).slice(1, -1);
  if (jsonEscaped.length >= effectiveMinLength) forms.add(jsonEscaped);
  let uriEncoded: string | undefined;
  try {
    uriEncoded = encodeURIComponent(raw);
  } catch {
    // Lone surrogates cannot be URI-encoded; the raw form still matches.
  }
  if (uriEncoded !== undefined && uriEncoded.length >= effectiveMinLength) {
    forms.add(uriEncoded);
  }
  let queryEncoded: string | undefined;
  try {
    queryEncoded = new URLSearchParams([["v", raw]]).toString().slice(2);
  } catch {
    queryEncoded = undefined;
  }
  if (queryEncoded !== undefined && queryEncoded.length >= effectiveMinLength) {
    forms.add(queryEncoded);
  }
  const base64 = base64Encode(raw);
  if (base64.length >= effectiveMinLength) {
    forms.add(base64);
    const base64url = base64.replace(/\+/gu, "-").replace(/\//gu, "_").replace(/=+$/gu, "");
    if (base64url.length >= effectiveMinLength) forms.add(base64url);
  }
  return [...forms];
}

function compileSecretEntries(
  rawSecrets: Iterable<string>,
  minFormLength = MIN_REGISTERED_SECRET_LENGTH,
): readonly CompiledSecretEntry[] {
  const allForms = new Set<string>();
  for (const raw of rawSecrets) {
    for (const form of expandSecretForms(raw, minFormLength)) {
      allForms.add(form);
    }
  }
  const sorted = [...allForms].sort(
    (left, right) => right.length - left.length || left.localeCompare(right),
  );
  return sorted.map((literal) => ({
    literal,
    ...(literal.includes("%") ? { percentPattern: percentEncodedPattern(literal) } : {}),
  }));
}

function applyCompiledSecretEntries(
  text: string,
  entries: readonly CompiledSecretEntry[],
  placeholder: string,
): string {
  if (!text || entries.length === 0) return text;
  let redacted = text;
  for (const entry of entries) {
    if (redacted.includes(entry.literal)) {
      redacted = redacted.split(entry.literal).join(placeholder);
    }
    if (entry.percentPattern) {
      redacted = redacted.replace(entry.percentPattern, () => placeholder);
    }
  }
  return redacted;
}

function getCompiledSecretEntries(): readonly CompiledSecretEntry[] {
  if (compiledSecretEntries !== undefined) return compiledSecretEntries;
  const allRawSecrets: string[] = [];
  for (const group of secretGroups.values()) {
    for (const raw of group) {
      allRawSecrets.push(raw);
    }
  }
  compiledSecretEntries = compileSecretEntries(allRawSecrets, MIN_REGISTERED_SECRET_LENGTH);
  return compiledSecretEntries;
}

export interface CreateSecretRedactorOptions {
  /** Placeholder replacing matched secret forms. Default: `"[REDACTED]"`. */
  placeholder?: string;
  /** Minimum length required for raw and expanded secret forms. Default: `8`. */
  minFormLength?: number;
}

/**
 * Compile an isolated secret-redaction closure for `rawSecrets` without reading
 * or mutating the module-level runtime secret registry.
 */
export function createSecretRedactor(
  rawSecrets: Iterable<string>,
  options: CreateSecretRedactorOptions = {},
): (text: string) => string {
  const placeholder = options.placeholder ?? "[REDACTED]";
  const minFormLength = options.minFormLength ?? MIN_REGISTERED_SECRET_LENGTH;
  const entries = compileSecretEntries(rawSecrets, minFormLength);
  if (entries.length === 0) return (text: string) => text;
  return (text: string) => applyCompiledSecretEntries(text, entries, placeholder);
}

/**
 * Append opaque runtime secret values to a registry group (defaulting to the
 * shared default group). Short/low-entropy values and common literals are skipped.
 */
export function registerSecretValues(
  values: Iterable<string | null | undefined>,
  group: string = DEFAULT_SECRET_GROUP,
): void {
  let target = secretGroups.get(group);
  let changed = false;
  for (const candidate of values) {
    const normalized = normalizeRegisterableSecret(candidate);
    if (!normalized) continue;
    if (!target) {
      target = new Set<string>();
      secretGroups.set(group, target);
    }
    if (!target.has(normalized)) {
      target.add(normalized);
      changed = true;
    }
  }
  if (changed) compiledSecretEntries = undefined;
}

/**
 * Replace all registered secrets for a named group (e.g. `mcp:<serverId>`).
 * Passing an empty iterable removes the group cleanly so stale credentials
 * never linger or grow unbounded.
 */
export function replaceSecretGroup(
  group: string,
  values: Iterable<string | null | undefined>,
): void {
  const next = new Set<string>();
  for (const candidate of values) {
    const normalized = normalizeRegisterableSecret(candidate);
    if (normalized) next.add(normalized);
  }
  if (next.size === 0) {
    if (secretGroups.delete(group)) compiledSecretEntries = undefined;
    return;
  }
  const existing = secretGroups.get(group);
  if (existing && existing.size === next.size && [...next].every((item) => existing.has(item))) {
    return;
  }
  secretGroups.set(group, next);
  compiledSecretEntries = undefined;
}

/** Replace every registered runtime secret form in `text` with `placeholder`. */
export function redactRegisteredSecrets(text: string, placeholder: string): string {
  if (!text || secretGroups.size === 0) return text;
  return applyCompiledSecretEntries(text, getCompiledSecretEntries(), placeholder);
}

export interface RedactTextOptions {
  /** Placeholder for tokens, PEM keys, and registered runtime secrets. Default: `"[REDACTED]"`. */
  placeholder?: string;
  /** Placeholder for keyed assignment values (`key=value`). Defaults to `placeholder`. */
  assignmentPlaceholder?: string;
  /** Placeholder for Bearer/Basic authorization values. Defaults to `placeholder`. */
  authorizationPlaceholder?: string;
  /** Keep the `Bearer ` / `Basic ` prefix when redacting auth schemes. Default: `false`. */
  preserveAuthScheme?: boolean;
  /** Placeholder for URL userinfo and secret query values. Defaults to `placeholder`. */
  urlPlaceholder?: string;
  /** Mask URL userinfo and secret query parameters. Default: `true`. */
  redactUrls?: boolean;
  /** Mask dynamically registered runtime secrets. Default: `true`. */
  includeRegisteredSecrets?: boolean;
}

function isUrlSchemeLetter(code: number): boolean {
  return (
    (code >= 65 && code <= 90) || (code >= 97 && code <= 122) || code === 0x017f || code === 0x212a
  );
}

function isUrlSchemeChar(code: number): boolean {
  return (
    isUrlSchemeLetter(code) ||
    (code >= 48 && code <= 57) ||
    code === 43 /* + */ ||
    code === 45 /* - */ ||
    code === 46 /* . */
  );
}

function isUrlUserinfoStopChar(text: string, index: number): boolean {
  const code = text.charCodeAt(index);
  return (
    code === 47 /* / */ ||
    code === 64 /* @ */ ||
    code === 32 /* ' ' */ ||
    (code >= 9 && code <= 13) /* \t \n \v \f \r */ ||
    (code >= 0x00a0 && /\s/u.test(text[index]!))
  );
}

/**
 * Linear-time replacement for `/([a-z][a-z0-9+.-]*:\/\/)([^/@\s]+)@/giu`.
 *
 * Avoids O(N^2) regex backtracking when scanning long runs of scheme-valid
 * characters (base64, hex hashes, minified JS/JSON) that do not contain `://`.
 */
function redactUrlUserinfo(text: string, placeholder: string): string {
  if (!text.includes("://") || !text.includes("@")) return text;
  let output = "";
  let lastEmit = 0;
  let searchFrom = 0;

  while (searchFrom < text.length) {
    const sep = text.indexOf("://", searchFrom);
    if (sep === -1) break;

    // Confirm an `[a-z]` (case-folded under `/iu`) precedes `://` within a
    // contiguous `[a-z0-9+.-]*` run starting at or after `lastEmit`.
    let hasSchemeLetter = false;
    for (let pos = sep - 1; pos >= lastEmit; pos -= 1) {
      const code = text.charCodeAt(pos);
      if (!isUrlSchemeChar(code)) break;
      if (isUrlSchemeLetter(code)) {
        hasSchemeLetter = true;
        break;
      }
    }

    if (hasSchemeLetter) {
      const userinfoStart = sep + 3;
      let cursor = userinfoStart;
      while (cursor < text.length && !isUrlUserinfoStopChar(text, cursor)) {
        cursor += 1;
      }
      if (cursor > userinfoStart && cursor < text.length && text.charCodeAt(cursor) === 64) {
        output += `${text.slice(lastEmit, userinfoStart)}${placeholder}@`;
        lastEmit = cursor + 1;
        searchFrom = cursor + 1;
        continue;
      }
    }

    searchFrom = sep + 3;
  }

  return lastEmit === 0 ? text : output + text.slice(lastEmit);
}

/** Mask URL userinfo and secret-bearing query values, keeping the URL shape. */
export function redactUrlCredentials(text: string, placeholder = "***"): string {
  if (!text) return text;
  let output = redactUrlUserinfo(text, placeholder);
  if (output.includes("=") && (output.includes("?") || output.includes("&"))) {
    output = output.replace(
      URL_SECRET_QUERY,
      (_match, prefix: string) => `${prefix}${placeholder}`,
    );
  }
  return output;
}

/**
 * Scrub static credential shapes, URL credentials, and dynamically registered
 * runtime secrets from `text` while respecting each caller's placeholder format.
 */
export function redactText(text: string, options: RedactTextOptions = {}): string {
  if (!text) return text;
  const placeholder = options.placeholder ?? "[REDACTED]";
  const assignmentPlaceholder = options.assignmentPlaceholder ?? placeholder;
  const authorizationPlaceholder = options.authorizationPlaceholder ?? placeholder;
  const preserveAuthScheme = options.preserveAuthScheme ?? false;
  const urlPlaceholder = options.urlPlaceholder ?? placeholder;
  const redactUrls = options.redactUrls ?? true;
  const includeRegisteredSecrets = options.includeRegisteredSecrets ?? true;

  let output = text;

  // 1. Whole private-key blocks first (multiline), then any truncated BEGIN tail.
  output = output.replace(PRIVATE_KEY_BLOCK, () => placeholder);
  output = output.replace(UNTERMINATED_PRIVATE_KEY_BLOCK, () => placeholder);

  // 2. Registered opaque runtime secrets (longest-first across raw, JSON-escaped, URI-encoded).
  if (includeRegisteredSecrets) {
    output = redactRegisteredSecrets(output, placeholder);
  }

  // 3. Keyed credential assignments (skipping already-masked suffixes like `****d974`).
  output = output.replace(
    KEYED_CREDENTIAL_ASSIGNMENT,
    (fullMatch, prefix: string, value: string) => {
      if (ALREADY_MASKED_VALUE.test(value)) return fullMatch;
      const authScheme = /^(Basic|Bearer)(\s*[:=]?\s+)/iu.exec(value);
      if (authScheme && preserveAuthScheme) {
        return `${prefix}${authScheme[1]} ${authorizationPlaceholder}`;
      }
      return `${prefix}${assignmentPlaceholder}`;
    },
  );

  // 4. Standalone Bearer / Basic authorization headers or values.
  output = output.replace(
    AUTHORIZATION_SCHEME_VALUE,
    (fullMatch, scheme: string, _sep: string, token: string) => {
      if (ALREADY_MASKED_VALUE.test(token)) return fullMatch;
      return preserveAuthScheme
        ? `${scheme} ${authorizationPlaceholder}`
        : authorizationPlaceholder;
    },
  );

  // 5. Bare vendor and OAuth token shapes.
  output = output.replace(GOOGLE_OAUTH_TOKEN, () => placeholder);
  output = output.replace(BARE_CREDENTIAL_TOKEN, () => placeholder);

  // 6. URL userinfo and secret/OAuth query parameters.
  if (redactUrls) {
    output = redactUrlCredentials(output, urlPlaceholder);
  }

  return output;
}

/** Replace every credential match and registered runtime secret with `placeholder`. */
export function redactCredentialTokens(text: string, placeholder: string): string {
  return redactText(text, {
    placeholder,
    redactUrls: false,
    includeRegisteredSecrets: true,
  });
}

/** Model-safe redaction for prompts and MCP instructions (preserves XML/JSON framing). */
export function redactModelText(text: string, placeholder = "[REDACTED]"): string {
  return redactText(text, {
    placeholder,
    preserveAuthScheme: true,
    urlPlaceholder: placeholder,
    redactUrls: true,
    includeRegisteredSecrets: true,
  });
}
