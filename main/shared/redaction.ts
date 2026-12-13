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

const KEYED_CREDENTIAL_ASSIGNMENT =
  /((?<![A-Za-z0-9_-])(?:access[._ -]?token|api[._ -]?key|authorization|aws[._ -]?(?:access[._ -]?key[._ -]?id|secret[._ -]?access[._ -]?key|session[._ -]?token)|client[._ -]?secret|connection[._ -]?string|cookie|credential(?:s)?|database[._ -]?url|db[._ -]?url|encryption[._ -]?key|github[._ -]?token|id[._ -]?token|passwd|password|private[._ -]?token|pwd|refresh[._ -]?token|secret(?:[._ -]?(?:key|token))?|session[._ -]?id|set[._ -]?cookie|signing[._ -]?key|token)\s*(?:["']?\s*:\s*|=\s*))((?:Basic|Bearer)\s*[:=]?\s*[^\s,;&<>]+|"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|[^\s,;&<>]+)/giu;

const AUTHORIZATION_SCHEME_VALUE =
  /(?<![A-Za-z0-9])(Basic|Bearer)(\s*[:=]?\s+)([A-Za-z0-9._~+/=-]{4,})/giu;

const GOOGLE_OAUTH_TOKEN =
  /(?<![A-Za-z0-9])(?:ya29\.[A-Za-z0-9._-]{4,}|1\/\/[A-Za-z0-9._-]{20,})/gu;

const URL_USERINFO = /([a-z][a-z0-9+.-]*:\/\/)([^/@\s]+)@/giu;
const URL_SECRET_QUERY =
  /([?&](?:access_token|auth|client_id|code|code_challenge|code_verifier|key|password|private_token|signature|state|token)=)[^&\s"'<>]+/giu;

const ALREADY_MASKED_VALUE = /^["']?(?:\*{3,}|\[(?:redacted|withheld|credential redacted)\])/iu;

const MIN_REGISTERED_SECRET_LENGTH = 4;
const IGNORED_SECRET_LITERALS = new Set(["true", "false", "null", "none", "undefined"]);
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
  return trimmed;
}

function expandSecretForms(raw: string): string[] {
  const forms = new Set<string>([raw]);
  const jsonEscaped = JSON.stringify(raw).slice(1, -1);
  if (jsonEscaped.length >= MIN_REGISTERED_SECRET_LENGTH) forms.add(jsonEscaped);
  const uriEncoded = encodeURIComponent(raw);
  if (uriEncoded.length >= MIN_REGISTERED_SECRET_LENGTH) forms.add(uriEncoded);
  const queryEncoded = new URLSearchParams([["v", raw]]).toString().slice(2);
  if (queryEncoded.length >= MIN_REGISTERED_SECRET_LENGTH) forms.add(queryEncoded);
  return [...forms];
}

function getCompiledSecretEntries(): readonly CompiledSecretEntry[] {
  if (compiledSecretEntries !== undefined) return compiledSecretEntries;
  const allForms = new Set<string>();
  for (const group of secretGroups.values()) {
    for (const raw of group) {
      for (const form of expandSecretForms(raw)) {
        allForms.add(form);
      }
    }
  }
  const sorted = [...allForms].sort(
    (left, right) => right.length - left.length || left.localeCompare(right),
  );
  compiledSecretEntries = sorted.map((literal) => ({
    literal,
    ...(literal.includes("%") ? { percentPattern: percentEncodedPattern(literal) } : {}),
  }));
  return compiledSecretEntries;
}

/**
 * Append opaque runtime secret values to a registry group (defaulting to the
 * shared default group). Short values (< 4 chars) and common literals are skipped.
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
  const entries = getCompiledSecretEntries();
  if (entries.length === 0) return text;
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

/** Credential shapes that are unambiguous wherever they appear. */
export const CREDENTIAL_TOKEN_PATTERNS: readonly RegExp[] = [
  PRIVATE_KEY_BLOCK,
  KEYED_CREDENTIAL_ASSIGNMENT,
  AUTHORIZATION_SCHEME_VALUE,
  GOOGLE_OAUTH_TOKEN,
  BARE_CREDENTIAL_TOKEN,
];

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

/** Mask URL userinfo and secret-bearing query values, keeping the URL shape. */
export function redactUrlCredentials(text: string, placeholder = "***"): string {
  return text
    .replace(URL_USERINFO, (_match, scheme: string) => `${scheme}${placeholder}@`)
    .replace(URL_SECRET_QUERY, (_match, prefix: string) => `${prefix}${placeholder}`);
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

  // 1. Whole private-key blocks first (multiline).
  output = output.replace(PRIVATE_KEY_BLOCK, () => placeholder);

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
