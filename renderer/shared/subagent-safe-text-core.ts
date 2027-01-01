import { redactBareCredentialTokens } from "./credential-tokens.js";

export type HtmlEntityDecoder = (value: string) => string;

let registeredHtmlEntityDecoder: HtmlEntityDecoder | undefined;

export function registerSubagentHtmlEntityDecoder(decoder: HtmlEntityDecoder): void {
  registeredHtmlEntityDecoder = decoder;
}

export const HTML_ENTITY_ESCAPE = /&(?:#\d+|#x[0-9a-f]+|[a-z][a-z0-9]*);/iu;

// Keep the credential grammar bounded. These expressions are applied to the
// complete read-file payload in Electron's main process, so an unbounded
// namespace prefix can turn a benign repeated `segment.` input quadratic.
const KEY_SEPARATOR = "(?:[.\\t\\p{Z}\\p{Pd}\\p{Pc}\\u00b7\\u2022\\u2219]{1,4})";
const OPTIONAL_KEY_SEPARATOR = `(?:${KEY_SEPARATOR})?`;
const SENSITIVE_NAMESPACE_PREFIX = `(?:[a-z0-9]{1,32}${KEY_SEPARATOR}){0,8}`;
const SENSITIVE_FIELD =
  `(?!(?:public${OPTIONAL_KEY_SEPARATOR}token)(?=["'\`]?\\s*[:=]))` +
  SENSITIVE_NAMESPACE_PREFIX +
  `(?:auth${OPTIONAL_KEY_SEPARATOR}token|access${OPTIONAL_KEY_SEPARATOR}token|api${OPTIONAL_KEY_SEPARATOR}key|authorization|auth(?:orization)?${OPTIONAL_KEY_SEPARATOR}token|aws${OPTIONAL_KEY_SEPARATOR}(?:access${OPTIONAL_KEY_SEPARATOR}key${OPTIONAL_KEY_SEPARATOR}id|secret${OPTIONAL_KEY_SEPARATOR}access${OPTIONAL_KEY_SEPARATOR}key|session${OPTIONAL_KEY_SEPARATOR}token)|client${OPTIONAL_KEY_SEPARATOR}secret|connection${OPTIONAL_KEY_SEPARATOR}string|cookie|credential(?:s)?|database${OPTIONAL_KEY_SEPARATOR}url|db${OPTIONAL_KEY_SEPARATOR}url|encryption${OPTIONAL_KEY_SEPARATOR}key|github${OPTIONAL_KEY_SEPARATOR}token|id${OPTIONAL_KEY_SEPARATOR}token|passwd|password|private${OPTIONAL_KEY_SEPARATOR}token|pwd|refresh${OPTIONAL_KEY_SEPARATOR}token|secret|secret${OPTIONAL_KEY_SEPARATOR}(?:key|token)|session|session${OPTIONAL_KEY_SEPARATOR}id|set${OPTIONAL_KEY_SEPARATOR}cookie|signing${OPTIONAL_KEY_SEPARATOR}key|token)`;
const COMPLETE_ASSIGNED_SECRET_PREFIX = new RegExp(
  `((?<![A-Za-z0-9_-])(?:\\*{1,2}|_{1,2}|~~)?["'\`]?(?:${SENSITIVE_FIELD})["'\`]?(?:\\*{1,2}|_{1,2}|~~)?\\s*[:=]\\s*)`,
  "giu",
);
const BLOCK_SCALAR_ASSIGNED_SECRET = new RegExp(
  `((?<![A-Za-z0-9_-])(?:\\*{1,2}|_{1,2}|~~)?["'\`]?(?:${SENSITIVE_FIELD})["'\`]?(?:\\*{1,2}|_{1,2}|~~)?\\s*:\\s*)[>|][+-]?[1-9]?[^\\r\\n]*(?:\\r?\\n(?:[ \\t]+[^\\r\\n]*|(?=\\r?\\n|$)))+`,
  "giu",
);
const CONNECTION_STRING_SECRET_PREFIX = new RegExp(
  `((?<![A-Za-z0-9])(?:\\*{1,2}|_{1,2}|~~)?["'\`]?(?:${SENSITIVE_NAMESPACE_PREFIX})(?:connection${OPTIONAL_KEY_SEPARATOR}string|database${OPTIONAL_KEY_SEPARATOR}url|db${OPTIONAL_KEY_SEPARATOR}url)["'\`]?(?:\\*{1,2}|_{1,2}|~~)?\\s*[:=]\\s*)`,
  "giu",
);
const EXACT_REDACTED_PLACEHOLDER = /^\[REDACTED(?: [A-Z -]+)?\]$/u;
const BEARER_SECRET =
  /(?<![A-Za-z0-9])Bearer\s+(?:\*{1,2}|_{1,2}|~~)?[A-Za-z0-9._~+/=-]+(?:\*{1,2}|_{1,2}|~~)?/giu;
const BASIC_SECRET =
  /(?<![A-Za-z0-9])Basic\s+(?:\*{1,2}|_{1,2}|~~)?[A-Za-z0-9+/=]+(?:\*{1,2}|_{1,2}|~~)?/giu;
const CREDENTIAL_URI = /((?<![A-Za-z0-9])[a-z][a-z0-9+.-]*:\/\/)[^/@\s]+@/giu;
const ASSIGNMENT_SECRET_HINT =
  /auth|access|api|authorization|aws|client|connection|cookie|credential|database|db|encryption|github|passwd|password|private|pwd|refresh|secret|session|signing|token/iu;
const STANDALONE_CREDENTIAL_HINT =
  /-----BEGIN|PuTTY-User-Key-File|Bearer\s|Basic\s|:\/\/|(?:AKIA|AIza|SG\.|eyJ|gh[pousr]_|github_pat_|glpat-|hf_|npm_|pypi-|sk-|(?:sk|rk)_(?:live|test)_|xox[baprs]-|ya29\.)/iu;
const PRIVATE_KEY_BLOCK =
  /-----BEGIN (?:[A-Z0-9 ]*PRIVATE KEY|OPENSSH PRIVATE KEY|SSH2 ENCRYPTED PRIVATE KEY|PGP PRIVATE KEY BLOCK)-----[\s\S]*?(?:-----END (?:[A-Z0-9 ]*PRIVATE KEY|OPENSSH PRIVATE KEY|SSH2 ENCRYPTED PRIVATE KEY|PGP PRIVATE KEY BLOCK)-----|$)/giu;
const PUTTY_PRIVATE_KEY = /PuTTY-User-Key-File-[123]:[\s\S]*$/gimu;
const FILE_URL = /\bfile:\/\/[^\r\n)\]}"'`<>;,]+/giu;
const HTTP_URL = /(?<![A-Za-z0-9])https?:\/\/[^\s<>"'`]+/giu;
const HTTP_URL_LOCAL_POSIX_PATHNAME =
  /^\/+(?:Applications|Library|System|Users|Volumes|bin|dev|etc|home|mnt|opt|proc|root|run|sbin|srv|tmp|usr|var)(?:\/|$)/u;
const HTTP_URL_LOCAL_WINDOWS_PATHNAME = /^\/+(?:[A-Za-z]:[\\/]|\\\\)/u;
const CONTEXTUAL_REGEX_LITERAL =
  /\b(?:pattern|regex|regexp)\s+\/(?:\\.|[^/\\\r\n])+\/[dgimsuvy]*/giu;
const NUMERIC_DIVISION = /\b\d+(?:\.\d+)?\s*\/\s*\d+(?:\.\d+)?\b/gu;
const SAFE_WEB_ROUTE_PREFIX = "(?:_next|api|app|assets|docs|login|logout|settings|users)";
const CONTEXTUAL_WEB_ROUTE = new RegExp(
  `\\b(?:[Ee]ndpoint|[Rr]oute)\\s+\\/${SAFE_WEB_ROUTE_PREFIX}(?:\\/[A-Za-z0-9._~!$&'()*+,:=@%-]+)*`,
  "gu",
);
const HTML_WEB_ROUTE_ATTRIBUTE = new RegExp(
  `\\b(?:action|href|src)=(["'])\\/${SAFE_WEB_ROUTE_PREFIX}(?:\\/[A-Za-z0-9._~!$&'()*+,:=@%-]+)*\\1`,
  "gu",
);
const HTTP_REQUEST_WEB_ROUTE = new RegExp(
  `\\b(?:GET|POST|PUT|PATCH|DELETE|HEAD|OPTIONS|CONNECT|TRACE)\\s+\\/${SAFE_WEB_ROUTE_PREFIX}(?:\\/[A-Za-z0-9._~!$&'()*+,:=@%-]+)*(?=\\s|$)`,
  "gu",
);
const HTML_CLOSING_TAG = /<\/[A-Za-z][A-Za-z0-9-]*\s*>/gu;
const QUOTED_ABSOLUTE_PATH = /(["'`])(?:\/(?!\/)|[A-Za-z]:\\|\\\\)[^"'`\r\n]+\1/gu;
const GENERIC_POSIX_ABSOLUTE_PATH = /(^|[^\p{L}\p{N}/])\/(?!\/)[^\r\n)\]}"'`<>;,]+/gmu;
const POSIX_ROOT_PATH = /(^|[^\p{L}\p{N}/])\/(?=$|[\s)\]}"'`<>;,])/gmu;
const UNC_ABSOLUTE_PATH = /(^|[^\p{L}\p{N}])\\\\[^\r\n)\]}"'`<>;,]+/gmu;
const FORWARD_UNC_ABSOLUTE_PATH = /(^|[^\p{L}\p{N}/:])\/\/[^\r\n)\]}"'`<>;,]+/gmu;
const WINDOWS_ABSOLUTE_PATH = /(^|[^\p{L}\p{N}])[A-Za-z]:[\\/][^\r\n)\]}"'`<>;,]+/gmu;
const WINDOWS_ROOT_PATH = /(^|[^\p{L}\p{N}])[A-Za-z]:[\\/](?=$|[\s)\]}"'`<>;,])/gmu;
const ENVIRONMENT_ASSIGNMENT_PREFIX =
  /(?<![A-Za-z0-9])(?:\*{1,2}|_{1,2}|~~)?([A-Za-z_][A-Za-z0-9_]{0,63})(?:\*{1,2}|_{1,2}|~~)?([ \t]*[:=][ \t]*)/gu;
const DEFAULT_IGNORABLE_CHARACTER = /\p{Default_Ignorable_Code_Point}/gu;
const LINE_BREAK_CHARACTER = /[\r\n\u2028\u2029]/gu;
const SENSITIVE_PERCENT_ESCAPE = /%([0-9a-f]{2})/giu;
const VALID_PERCENT_RUN = /(?:%[0-9a-f]{2})+/giu;
const BASE32_TOKEN = /(?<![A-Z2-7=])[A-Z2-7]{16,}={0,6}(?![A-Z2-7=])/giu;
const BASE32HEX_TOKEN = /(?<![A-V0-9=])[A-V0-9]{16,}={0,6}(?![A-V0-9=])/giu;
const WHITESPACE_SEPARATED_PERCENT =
  /(?<!%[0-9a-f])(?:%[0-9a-f]{2}[ \t\r\n]+){2,}%[0-9a-f]{2}(?![0-9a-f])/giu;
const HAS_WHITESPACE_SEPARATED_PERCENT = new RegExp(WHITESPACE_SEPARATED_PERCENT.source, "iu");
const WRAPPED_ENCODING_WHITESPACE = /[ \t\r\n]/u;
const HEX_TOKEN = /(?<![A-Za-z0-9])(?:0x)?[0-9a-f]{16,}(?![A-Za-z0-9])/giu;
const JAVASCRIPT_NUMERIC_ESCAPE =
  /\\(?:u(?:[0-9a-f]{4}|\{[0-9a-f]{1,6}\})|x[0-9a-f]{2}|(?:[0-3][0-7]{2}|[0-7]{2}|0(?![0-9])))/iu;
const JSON_NAMED_CONTROL_ESCAPE = /\\[bfnrt]/u;
const JSON_NAMED_CONTROLS: Readonly<Record<string, string>> = {
  b: "\b",
  f: "\f",
  n: "\n",
  r: "\r",
  t: "\t",
};
const ASSIGNMENT_KEY_STOP = /[\s:=,;{}[\]]/u;
const ASSIGNMENT_KEY_LEFT_BOUNDARY = /[\p{L}\p{M}\p{N}_-]/u;
const COMBINING_MARK = /\p{M}/u;
const INTERNAL_SECURITY_MARKUP = /(?<=[A-Za-z0-9_])(?:\*{1,2}|__|~~|`{1,3})(?=[A-Za-z0-9_=:])/gu;
const INTERNAL_SECURITY_MARKUP_TRIGGER = /[*`]|__|~~/u;
export const ENCODED_TEXT_REDACTION = "[REDACTED ENCODED TEXT]";
export const UNSETTLED_TEXT_REDACTION = "[REDACTED TEXT]";
/** A percent escape or HTML character reference left in text after filtering. */
export const ENCODING_ESCAPE = /%[0-9A-Fa-f]{2}|&(?:#\d+|#x[0-9A-Fa-f]+|[A-Za-z][A-Za-z0-9]*);/iu;
export const CONTROL_SPLIT_REDACTION = "[REDACTED CONTROL-SPLIT TEXT]";
export const MARKDOWN_CONTENT_REDACTION = "[REDACTED MARKDOWN CONTENT]";
const RENDERED_REDACTION_PLACEHOLDER = /\[?REDACTED(?: [A-Z-]+)*\]?/gu;
const RENDERED_REDACTED_ASSIGNMENT = new RegExp(
  `(?<![A-Za-z0-9])(?:${SENSITIVE_FIELD}|[A-Z][A-Z0-9_]{0,63})\\s*[:=]\\s*\\[?REDACTED(?: [A-Z-]+)*\\]?`,
  "giu",
);
const MARKDOWN_ESCAPABLE_PUNCTUATION = new Set(Array.from("!\"#$%&'()*+,-./:;<=>?@[]^_`{|}~"));
const MARKDOWN_LINE_BREAK_TRIGGER = /[\r\n\u2028\u2029]/u;
const MARKDOWN_EDGE_WHITESPACE_TRIGGER = /^\s|\s$/u;
const MARKDOWN_SYNTAX_TRIGGER = /[#>*`~[\]<>\\&$|]/u;
const MARKDOWN_BLOCK_PREFIX_TRIGGER = /^(?:[-+]|\d{1,9}[.)](?:\s|$))/u;
export const GFM_WWW_AUTOLINK_TRIGGER = /www\./iu;
export const REDACTED_MARKER_TRIGGER = /redacted/iu;
const BASE64_DECODE_TABLE = new Int8Array(128).fill(-1);
for (let i = 0; i < 26; i += 1) {
  BASE64_DECODE_TABLE[65 + i] = i;
  BASE64_DECODE_TABLE[97 + i] = 26 + i;
}
for (let i = 0; i < 10; i += 1) {
  BASE64_DECODE_TABLE[48 + i] = 52 + i;
}
BASE64_DECODE_TABLE[43] = 62; // '+'
BASE64_DECODE_TABLE[45] = 62; // '-' (base64url)
BASE64_DECODE_TABLE[47] = 63; // '/'
BASE64_DECODE_TABLE[95] = 63; // '_' (base64url)

const HEX_DECODE_TABLE = new Int8Array(128).fill(-1);
for (let i = 0; i < 10; i += 1) HEX_DECODE_TABLE[48 + i] = i;
for (let i = 0; i < 6; i += 1) {
  HEX_DECODE_TABLE[65 + i] = 10 + i;
  HEX_DECODE_TABLE[97 + i] = 10 + i;
}

const BASE32_STD_ALPHABET = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
const BASE32_HEX_ALPHABET = "0123456789ABCDEFGHIJKLMNOPQRSTUV";

function buildBase32DecodeTable(alphabet: string): Int8Array {
  const table = new Int8Array(128).fill(-1);
  for (let i = 0; i < alphabet.length; i += 1) {
    const upper = alphabet.charCodeAt(i);
    table[upper] = i;
    if (upper >= 65 && upper <= 90) table[upper + 32] = i;
  }
  return table;
}

const BASE32_STD_DECODE_TABLE = buildBase32DecodeTable(BASE32_STD_ALPHABET);
const BASE32_HEX_DECODE_TABLE = buildBase32DecodeTable(BASE32_HEX_ALPHABET);
const BASE32_EXPECTED_PADDING_TABLE = new Int8Array([0, -1, 6, -1, 4, 3, -1, 1]);

const CHAR_BIT_B64_DATA = 1; // [A-Za-z0-9+/_-]
const CHAR_BIT_EQ = 2; // '='
const CHAR_BIT_WRAPPED_WS = 4; // [ \t\r\n]
const CHAR_BIT_MARKER = 8; // [0-9+=]
const CHAR_BIT_ALNUM = 16; // [A-Za-z0-9]
const CHAR_BIT_HEX = 32; // [0-9a-fA-F]
const CHAR_BIT_B32_STD = 64; // [A-Za-z2-7]
const CHAR_BIT_B32_HEX = 128; // [0-9A-Va-v]
const CHAR_CLASS = new Uint8Array(128);
for (let c = 0; c < 128; c += 1) {
  let mask = 0;
  if (
    (c >= 65 && c <= 90) ||
    (c >= 97 && c <= 122) ||
    (c >= 48 && c <= 57) ||
    c === 43 ||
    c === 47 ||
    c === 95 ||
    c === 45
  ) {
    mask |= CHAR_BIT_B64_DATA;
  }
  if (c === 61) mask |= CHAR_BIT_EQ | CHAR_BIT_MARKER;
  if (c === 32 || c === 9 || c === 13 || c === 10) mask |= CHAR_BIT_WRAPPED_WS;
  if ((c >= 48 && c <= 57) || c === 43) mask |= CHAR_BIT_MARKER;
  if ((c >= 65 && c <= 90) || (c >= 97 && c <= 122) || (c >= 48 && c <= 57)) {
    mask |= CHAR_BIT_ALNUM;
  }
  if ((c >= 48 && c <= 57) || (c >= 65 && c <= 70) || (c >= 97 && c <= 102)) {
    mask |= CHAR_BIT_HEX;
  }
  if ((c >= 65 && c <= 90) || (c >= 97 && c <= 122) || (c >= 50 && c <= 55)) {
    mask |= CHAR_BIT_B32_STD;
  }
  if ((c >= 48 && c <= 57) || (c >= 65 && c <= 86) || (c >= 97 && c <= 118)) {
    mask |= CHAR_BIT_B32_HEX;
  }
  CHAR_CLASS[c] = mask;
}
const MAX_PERCENT_DECODE_PASSES = 16;
const MAX_ENCODING_DEPTH = 16;
const MAX_ENCODING_STEPS = 2_048;
const MAX_DECODED_CHARACTERS = 128 * 1024;
const MAX_WRAPPED_ENCODING_CHARACTERS = Math.ceil((MAX_DECODED_CHARACTERS * 8) / 5);
const MAX_WRAPPED_ENCODING_CANDIDATES = 2_048;
const MAX_WRAPPED_CANDIDATE_CHARACTERS = MAX_DECODED_CHARACTERS * 4;
const MAX_WRAPPED_ALIVE_STEPS = 16_384;
const ASSIGNMENT_CONFUSABLES: Readonly<Record<string, string>> = {
  Α: "A",
  Β: "B",
  Ε: "E",
  Ζ: "Z",
  Η: "H",
  Ι: "I",
  Κ: "K",
  Μ: "M",
  Ν: "N",
  Ο: "O",
  Ρ: "P",
  Τ: "T",
  Υ: "Y",
  Χ: "X",
  α: "a",
  β: "b",
  ε: "e",
  ι: "i",
  κ: "k",
  ο: "o",
  ρ: "p",
  τ: "t",
  υ: "y",
  χ: "x",
  А: "A",
  В: "B",
  Е: "E",
  Н: "H",
  І: "I",
  Ј: "J",
  К: "K",
  М: "M",
  О: "O",
  Р: "P",
  Ѕ: "S",
  Т: "T",
  Х: "X",
  У: "Y",
  а: "a",
  в: "b",
  г: "r",
  е: "e",
  і: "i",
  ј: "j",
  к: "k",
  м: "m",
  о: "o",
  р: "p",
  с: "c",
  ѕ: "s",
  т: "t",
  х: "x",
  у: "y",
  ԁ: "d",
};
const SENSITIVE_KEY_SKELETONS = [
  "authtoken",
  "accesstoken",
  "apikey",
  "authorization",
  "authorizationtoken",
  "awsaccesskeyid",
  "awssecretaccesskey",
  "awssessiontoken",
  "clientsecret",
  "connectionstring",
  "cookie",
  "credential",
  "credentials",
  "databaseurl",
  "dburl",
  "encryptionkey",
  "githubtoken",
  "idtoken",
  "passwd",
  "password",
  "privatetoken",
  "pwd",
  "refreshtoken",
  "secret",
  "secretkey",
  "secrettoken",
  "session",
  "sessionid",
  "setcookie",
  "signingkey",
  "token",
] as const;

function isNonLineControl(character: string): boolean {
  const code = character.codePointAt(0) ?? 0;
  return (
    (code >= 0 && code <= 9) ||
    code === 11 ||
    code === 12 ||
    (code >= 14 && code <= 31) ||
    (code >= 127 && code <= 159)
  );
}

function isControl(character: string): boolean {
  const code = character.codePointAt(0) ?? 0;
  return code <= 31 || (code >= 127 && code <= 159) || code === 0x2028 || code === 0x2029;
}

function replaceNonLineControls(value: string, replacement: string): string {
  return Array.from(value)
    .map((character) => (isNonLineControl(character) ? replacement : character))
    .join("");
}

function normalizeMarkdownEscapes(value: string): string {
  const characters = Array.from(value);
  const normalized: string[] = [];
  for (let index = 0; index < characters.length; index += 1) {
    const character = characters[index]!;
    const next = characters[index + 1];
    // Preserve doubled backslashes so UNC paths still reach the dedicated
    // absolute-path detector. CommonMark consumes the other ASCII punctuation
    // escapes before users see the text, so the privacy projection must too.
    if (
      character === "\\" &&
      next !== undefined &&
      next !== "\\" &&
      MARKDOWN_ESCAPABLE_PUNCTUATION.has(next)
    ) {
      normalized.push(next);
      index += 1;
    } else {
      normalized.push(character);
    }
  }
  return normalized.join("");
}

function hasNonAscii(value: string): boolean {
  for (let index = 0; index < value.length; index += 1) {
    if (value.charCodeAt(index) > 0x7f) return true;
  }
  return false;
}

function hasNonLineControl(value: string): boolean {
  for (let index = 0; index < value.length; index += 1) {
    const code = value.charCodeAt(index);
    if (
      (code >= 0 && code <= 9) ||
      code === 11 ||
      code === 12 ||
      (code >= 14 && code <= 31) ||
      (code >= 127 && code <= 159)
    ) {
      return true;
    }
  }
  return false;
}

function normalizeSensitiveSyntax(value: string): {
  hadEncodedControl: boolean;
  value: string;
} {
  let decoded = value;
  let hadEncodedControl = false;
  const decodeHtml = registeredHtmlEntityDecoder;
  if (decodeHtml && decoded.includes("&") && decoded.includes(";")) {
    const entityPattern = new RegExp(HTML_ENTITY_ESCAPE.source, "giu");
    for (let pass = 0; pass < 64; pass += 1) {
      if (!decoded.includes("&") || !decoded.includes(";")) break;
      for (const [entity] of decoded.matchAll(entityPattern)) {
        if (Array.from(decodeHtml(entity)).some(isControl)) hadEncodedControl = true;
      }
      const next = decodeHtml(decoded);
      if (next === decoded) break;
      decoded = next;
    }
  }
  const hadWhitespaceSeparatedPercent =
    decoded.includes("%") && HAS_WHITESPACE_SEPARATED_PERCENT.test(decoded);

  let normalized = hasNonAscii(decoded)
    ? decoded.replace(DEFAULT_IGNORABLE_CHARACTER, "").normalize("NFKC")
    : decoded;
  if (normalized.includes("%")) {
    normalized = normalized.replace(SENSITIVE_PERCENT_ESCAPE, (escape, hex: string) => {
      const decodedChar = String.fromCharCode(Number.parseInt(hex, 16));
      return /[A-Za-z0-9_:=-]/u.test(decodedChar) ? decodedChar : escape;
    });
  }
  if (normalized.includes("\\")) {
    normalized = normalizeMarkdownEscapes(normalized);
  }
  while (INTERNAL_SECURITY_MARKUP_TRIGGER.test(normalized)) {
    const withoutInternalMarkup = normalized.replace(INTERNAL_SECURITY_MARKUP, "");
    if (withoutInternalMarkup === normalized) break;
    normalized = withoutInternalMarkup;
  }
  return {
    hadEncodedControl: hadEncodedControl || hadWhitespaceSeparatedPercent,
    value: normalized,
  };
}

export function controlVariants(value: string): {
  compact: string;
  hadControls: boolean;
  spaced: string;
} {
  const normalized = normalizeSensitiveSyntax(value);
  const normalizedLines = /[\r\u2028\u2029]/u.test(normalized.value)
    ? normalized.value.replace(/\r\n?/gu, "\n").replace(/[\u2028\u2029]/gu, "\n")
    : normalized.value;
  const hasNonLineControls = hasNonLineControl(normalizedLines);
  const hadControls = hasNonLineControls || normalized.hadEncodedControl;
  const spaced = hasNonLineControls
    ? replaceNonLineControls(normalizedLines, " ")
    : normalizedLines;
  let compact = hasNonLineControls ? replaceNonLineControls(normalizedLines, "") : normalizedLines;
  if (normalized.hadEncodedControl) {
    compact = compact.replace(LINE_BREAK_CHARACTER, "");
  }
  return {
    compact,
    hadControls,
    spaced,
  };
}

/**
 * Redact only credentials that span lines (YAML block scalars, private-key blocks) so a later
 * per-line pass cannot separate their opening line from the body. Single-line tokens are left
 * whole for control-aware inspection.
 */
export function redactMultilineCredentialBlocks(value: string): string {
  let sanitized = value;
  if (value.includes(":") && ASSIGNMENT_SECRET_HINT.test(value))
    sanitized = sanitized.replace(BLOCK_SCALAR_ASSIGNED_SECRET, "$1[REDACTED]");
  if (STANDALONE_CREDENTIAL_HINT.test(value)) {
    sanitized = sanitized
      .replace(PRIVATE_KEY_BLOCK, "[REDACTED PRIVATE KEY]")
      .replace(PUTTY_PRIVATE_KEY, "[REDACTED PRIVATE KEY]");
  }
  return sanitized;
}

const JSON_PROPERTY_PREFIX = /^"[^"\r\n]+"[ \t]*:[ \t]*$/u;

function isJsonPropertyPrefix(prefix: string): boolean {
  return JSON_PROPERTY_PREFIX.test(prefix.trimStart());
}

function jsonValueHasOnlyRedactedStrings(root: unknown): boolean {
  let hasPlaceholder = false;
  function walk(value: unknown, depth: number): boolean {
    if (depth > 64) return false;
    if (value === null || typeof value === "boolean") {
      return true;
    }
    if (typeof value === "number") {
      return Number.isSafeInteger(value) && Math.abs(value) < 1000;
    }
    if (typeof value === "string") {
      if (!EXACT_REDACTED_PLACEHOLDER.test(value)) return false;
      hasPlaceholder = true;
      return true;
    }
    if (Array.isArray(value)) {
      return value.every((item) => walk(item, depth + 1));
    }
    if (Object.prototype.toString.call(value) === "[object Object]") {
      for (const [key, child] of Object.entries(value as Record<string, unknown>)) {
        if (
          !/^[A-Za-z0-9_.-]{1,64}$/u.test(key) ||
          STANDALONE_CREDENTIAL_HINT.test(key) ||
          redactBareCredentialTokens(key, "[REDACTED CREDENTIAL]") !== key
        ) {
          return false;
        }
        if (!walk(child, depth + 1)) return false;
      }
      return true;
    }
    return false;
  }
  return walk(root, 0) && hasPlaceholder;
}

/**
 * If `value` at `start` begins a balanced single-line JSON value (`"..."`,
 * `[...]`, or `{...}`) whose every string leaf is an exact `[REDACTED ...]`
 * placeholder (with at least one such placeholder and no numeric PIN/OTP/code
 * values), followed only by optional horizontal whitespace and a JSON
 * structural delimiter or line end, returns the exclusive end offset of that
 * JSON value so idempotent re-sanitization of already-redacted JSON never
 * breaks syntax or hides sibling non-secret fields. Any non-placeholder string,
 * numeric secret, or trailing text on the line returns `undefined` so normal
 * secret redaction runs unchanged.
 */
function redactedJsonValueEnd(value: string, start: number): number | undefined {
  const first = value[start];
  if (first !== '"' && first !== "[" && first !== "{") return undefined;
  let index = start;
  let depth = 0;
  let inString = false;
  let escaped = false;
  while (index < value.length) {
    const ch = value[index]!;
    if (ch === "\r" || ch === "\n") return undefined;
    if (inString) {
      if (escaped) {
        escaped = false;
      } else if (ch === "\\") {
        escaped = true;
      } else if (ch === '"') {
        inString = false;
        if (depth === 0) {
          index += 1;
          break;
        }
      }
    } else if (ch === '"') {
      inString = true;
    } else if (ch === "[" || ch === "{") {
      depth += 1;
      if (depth > 64) return undefined;
    } else if (ch === "]" || ch === "}") {
      depth -= 1;
      if (depth < 0) return undefined;
      if (depth === 0) {
        index += 1;
        break;
      }
    }
    index += 1;
  }
  if (inString || depth !== 0 || index <= start) return undefined;
  let afterIndex = index;
  while (afterIndex < value.length && (value[afterIndex] === " " || value[afterIndex] === "\t")) {
    afterIndex += 1;
  }
  const after = value[afterIndex];
  if (
    after !== undefined &&
    after !== "," &&
    after !== "}" &&
    after !== "]" &&
    after !== "\r" &&
    after !== "\n"
  ) {
    return undefined;
  }
  try {
    const parsed: unknown = JSON.parse(value.slice(start, index));
    return jsonValueHasOnlyRedactedStrings(parsed) ? index : undefined;
  } catch {
    return undefined;
  }
}

function redactAssignedSecretLines(
  value: string,
  prefixPattern: RegExp,
  allowReference: boolean,
): string {
  let cursor = 0;
  let out = "";
  let changed = false;
  for (const match of value.matchAll(prefixPattern)) {
    const offset = match.index;
    if (offset === undefined || offset < cursor) continue;
    const prefix = match[1]!;
    const valueStart = offset + prefix.length;
    if (valueStart >= value.length || value[valueStart] === "\r" || value[valueStart] === "\n") {
      continue;
    }
    const safeJsonEnd = isJsonPropertyPrefix(prefix)
      ? redactedJsonValueEnd(value, valueStart)
      : undefined;
    if (safeJsonEnd !== undefined) {
      out += value.slice(cursor, safeJsonEnd);
      cursor = safeJsonEnd;
      continue;
    }
    let lineEnd = valueStart;
    while (lineEnd < value.length && value[lineEnd] !== "\r" && value[lineEnd] !== "\n") {
      lineEnd += 1;
    }
    const rawValue = value.slice(valueStart, lineEnd);
    if (allowReference && credentialAssignmentIsReference(prefix, rawValue)) {
      continue;
    }
    out += `${value.slice(cursor, valueStart)}[REDACTED]`;
    cursor = lineEnd;
    changed = true;
  }
  return changed ? `${out}${value.slice(cursor)}` : value;
}

export function sanitizeCredentialText(value: string): string {
  let sanitized = value;
  if ((value.includes("=") || value.includes(":")) && ASSIGNMENT_SECRET_HINT.test(value)) {
    sanitized = redactAssignedSecretLines(sanitized, CONNECTION_STRING_SECRET_PREFIX, false);
    sanitized = sanitized.replace(BLOCK_SCALAR_ASSIGNED_SECRET, "$1[REDACTED]");
    sanitized = redactAssignedSecretLines(sanitized, COMPLETE_ASSIGNED_SECRET_PREFIX, true);
  }
  if (STANDALONE_CREDENTIAL_HINT.test(value)) {
    sanitized = sanitized
      .replace(PRIVATE_KEY_BLOCK, "[REDACTED PRIVATE KEY]")
      .replace(PUTTY_PRIVATE_KEY, "[REDACTED PRIVATE KEY]")
      .replace(BEARER_SECRET, "Bearer [REDACTED]")
      .replace(BASIC_SECRET, "Basic [REDACTED]")
      .replace(CREDENTIAL_URI, "$1[REDACTED]@");
  }
  return redactBareCredentialTokens(sanitized, "[REDACTED CREDENTIAL]").replace(
    /(\[REDACTED(?: CREDENTIAL| ABSOLUTE PATH)?\])\]+/gu,
    "$1",
  );
}

function directCredentialPolicyIsUnsafe(value: string): boolean {
  const { compact, hadControls, spaced } = controlVariants(value);
  return (
    containsObfuscatedAssignmentKey(spaced) ||
    sanitizeCredentialText(spaced) !== spaced ||
    (hadControls &&
      (containsObfuscatedAssignmentKey(compact) || sanitizeCredentialText(compact) !== compact))
  );
}

export function containsHighConfidenceSecretCore(value: string): boolean {
  return directCredentialPolicyIsUnsafe(value);
}

function credentialAssignmentIsReference(prefix: string, rawValue: string): boolean {
  const value = rawValue
    .trim()
    .replace(/[;,}\]]+$/gu, "")
    .trim();
  if (
    /^(?:(?:process|import\.meta)\.env(?:\.[A-Za-z_][A-Za-z0-9_]*|\[[^\]\r\n]+\])|Deno\.env\.get\([^)\r\n]+\)|os\.environ(?:\[[^\]\r\n]+\]|\.[A-Za-z_][A-Za-z0-9_]*)|getenv\([^)\r\n]+\))$/u.test(
      value,
    )
  ) {
    return true;
  }
  if (
    /(?:^|[^A-Za-z0-9_-])["'`]?(?:session|session(?:[.\t\p{Z}\p{Pd}\p{Pc}\u00b7\u2022\u2219]{1,4})?id)["'`]?\s*[:=]/iu.test(
      prefix,
    ) &&
    (/^(?:await\s+)?(?:new\s+)?[A-Za-z_$][A-Za-z0-9_$]*(?:\.[A-Za-z_$][A-Za-z0-9_$]*)*\([^"'`\r\n]*\)$/u.test(
      value,
    ) ||
      /^[A-Za-z_$][A-Za-z0-9_$]*(?:(?:\??\.)[A-Za-z_$][A-Za-z0-9_$]*|\[[A-Za-z_$][A-Za-z0-9_$]*\])+$/u.test(
        value,
      ) ||
      /^(?:active|current|new|next|previous|stored|user)[A-Za-z0-9_$]*Session(?:Id)?$/iu.test(
        value,
      ) ||
      /^\{[^"'`\r\n]*\}$/u.test(value))
  ) {
    // Source-code identifiers are not credential material. Keep literal
    // strings and serialized/header assignments under the conservative rule.
    return true;
  }
  return /authorization/iu.test(prefix) && /^role(?:[- ]based)?$/iu.test(value);
}

function redactAbsolutePaths(value: string): string {
  return value
    .replace(FILE_URL, "[REDACTED ABSOLUTE PATH]")
    .replace(
      QUOTED_ABSOLUTE_PATH,
      (_match, quote: string) => `${quote}[REDACTED ABSOLUTE PATH]${quote}`,
    )
    .replace(GENERIC_POSIX_ABSOLUTE_PATH, "$1[REDACTED ABSOLUTE PATH]")
    .replace(POSIX_ROOT_PATH, "$1[REDACTED ABSOLUTE PATH]")
    .replace(UNC_ABSOLUTE_PATH, "$1[REDACTED ABSOLUTE PATH]")
    .replace(FORWARD_UNC_ABSOLUTE_PATH, "$1[REDACTED ABSOLUTE PATH]")
    .replace(WINDOWS_ABSOLUTE_PATH, "$1[REDACTED ABSOLUTE PATH]")
    .replace(WINDOWS_ROOT_PATH, "$1[REDACTED ABSOLUTE PATH]");
}

function decodeValidPercentRuns(value: string): string {
  return value.replace(VALID_PERCENT_RUN, (run) => {
    try {
      return decodeURIComponent(run);
    } catch {
      // One malformed UTF-8 byte run must not disable decoding of unrelated
      // ASCII escapes elsewhere in the field.
      return run.replace(SENSITIVE_PERCENT_ESCAPE, (escape, hex: string) => {
        const code = Number.parseInt(hex, 16);
        return code <= 0x7f ? String.fromCharCode(code) : escape;
      });
    }
  });
}

export function decodePercentLayers(value: string): { exhausted: boolean; value: string } {
  if (!value.includes("%")) return { exhausted: false, value };
  let decoded = value;
  for (let pass = 0; pass < MAX_PERCENT_DECODE_PASSES; pass += 1) {
    if (!decoded.includes("%")) return { exhausted: false, value: decoded };
    const next = decodeValidPercentRuns(decoded);
    if (next === decoded) return { exhausted: false, value: decoded };
    decoded = next;
  }
  return {
    exhausted: decodeValidPercentRuns(decoded) !== decoded,
    value: decoded,
  };
}

const SENSITIVE_KEY_SKELETON_SET: ReadonlySet<string> = new Set(SENSITIVE_KEY_SKELETONS);

function isAsciiWhitespace(code: number): boolean {
  return code === 32 || (code >= 9 && code <= 13);
}

function isAsciiAssignmentKeyStop(code: number): boolean {
  return (
    code === 32 ||
    (code >= 9 && code <= 13) ||
    code === 58 || // :
    code === 61 || // =
    code === 44 || // ,
    code === 59 || // ;
    code === 123 || // {
    code === 125 || // }
    code === 91 || // [
    code === 93 // ]
  );
}

function isAsciiWordOrHyphen(code: number): boolean {
  return (
    (code >= 65 && code <= 90) ||
    (code >= 97 && code <= 122) ||
    (code >= 48 && code <= 57) ||
    code === 95 || // _
    code === 45 // -
  );
}

function containsObfuscatedAssignmentKeyAscii(value: string): boolean {
  for (let delimiter = 0; delimiter < value.length; delimiter += 1) {
    const delimCode = value.charCodeAt(delimiter);
    if (delimCode !== 61 && delimCode !== 58) continue;
    let end = delimiter;
    while (end > 0 && isAsciiWhitespace(value.charCodeAt(end - 1))) end -= 1;
    let start = end;
    let length = 0;
    while (start > 0 && length < 64 && !isAsciiAssignmentKeyStop(value.charCodeAt(start - 1))) {
      start -= 1;
      length += 1;
    }
    if (length < 2 || (start > 0 && isAsciiWordOrHyphen(value.charCodeAt(start - 1)))) {
      continue;
    }
    let keyStart = start;
    let keyEnd = end;
    if (keyEnd - keyStart >= 3) {
      const first = value.charCodeAt(keyStart);
      if (
        (first === 34 || first === 39 || first === 96) &&
        value.charCodeAt(keyEnd - 1) === first
      ) {
        keyStart += 1;
        keyEnd -= 1;
      }
    }
    // Fast scan: if every character in the key is [A-Za-z0-9_-], skeleton has
    // no '?' and hasNonAscii is false, so this delimiter can never match.
    let hasSymbol = false;
    for (let i = keyStart; i < keyEnd; i += 1) {
      if (!isAsciiWordOrHyphen(value.charCodeAt(i))) {
        hasSymbol = true;
        break;
      }
    }
    if (!hasSymbol) continue;
    let asciiSignals = 0;
    let skeleton = "";
    for (let i = keyStart; i < keyEnd; i += 1) {
      const c = value.charCodeAt(i);
      if (c === 95 || c === 45) continue;
      if (c >= 65 && c <= 90) {
        asciiSignals += 1;
        skeleton += String.fromCharCode(c + 32);
      } else if ((c >= 97 && c <= 122) || (c >= 48 && c <= 57)) {
        asciiSignals += 1;
        skeleton += value[i]!;
      }
    }
    if (asciiSignals >= 2 && SENSITIVE_KEY_SKELETON_SET.has(skeleton)) {
      return true;
    }
  }
  return false;
}

export function containsObfuscatedAssignmentKey(value: string): boolean {
  if (!value.includes("=") && !value.includes(":")) return false;
  if (!hasNonAscii(value)) return containsObfuscatedAssignmentKeyAscii(value);
  const characters = Array.from(value);
  for (let delimiter = 0; delimiter < characters.length; delimiter += 1) {
    if (characters[delimiter] !== "=" && characters[delimiter] !== ":") continue;
    let end = delimiter;
    while (end > 0 && /^\s$/u.test(characters[end - 1]!)) end -= 1;
    let start = end;
    let length = 0;
    while (start > 0 && length < 64 && !ASSIGNMENT_KEY_STOP.test(characters[start - 1]!)) {
      start -= 1;
      length += 1;
    }
    if (length < 2 || (start > 0 && ASSIGNMENT_KEY_LEFT_BOUNDARY.test(characters[start - 1]!))) {
      continue;
    }
    const rawKey = characters.slice(start, end).join("").normalize("NFKC");
    const key =
      rawKey.length >= 3 &&
      (rawKey[0] === '"' || rawKey[0] === "'" || rawKey[0] === "`") &&
      rawKey[rawKey.length - 1] === rawKey[0]
        ? rawKey.slice(1, -1)
        : rawKey;
    const hasNonAsciiKey = Array.from(key).some(
      (character) => (character.codePointAt(0) ?? 0) > 0x7f,
    );

    let asciiSignals = 0;
    const skeleton = Array.from(key)
      .filter(
        (character) => !COMBINING_MARK.test(character) && character !== "_" && character !== "-",
      )
      .map((character) => {
        const confusable = ASSIGNMENT_CONFUSABLES[character];
        if (confusable) {
          asciiSignals += 1;
          return confusable.toLowerCase();
        }
        if (/^[A-Za-z0-9]$/u.test(character)) {
          asciiSignals += 1;
          return character.toLowerCase();
        }
        return "?";
      })
      .join("");
    if (!skeleton.includes("?")) {
      if (!hasNonAsciiKey) continue;
      const comparison = `${skeleton}=placeholder-value`;
      if (sanitizeVariant(comparison, true) !== comparison) return true;
      continue;
    }
    if (asciiSignals >= 2 && SENSITIVE_KEY_SKELETON_SET.has(skeleton.replace(/\?/gu, ""))) {
      return true;
    }
  }
  return false;
}

const UTF8_DECODE_CHUNK_SIZE = 4096;
let sharedDecodeScratch = new Uint8Array(256);

function getDecodeScratch(minBytes: number): Uint8Array {
  if (minBytes <= sharedDecodeScratch.length) return sharedDecodeScratch;
  if (minBytes <= UTF8_DECODE_CHUNK_SIZE) {
    sharedDecodeScratch = new Uint8Array(Math.max(minBytes, sharedDecodeScratch.length * 2));
    return sharedDecodeScratch;
  }
  return new Uint8Array(minBytes);
}

/**
 * Convert an already-validated UTF-8 byte sequence to a JS string, matching
 * `new TextDecoder("utf-8", { fatal: true })` (including default leading UTF-8
 * BOM stripping and UTF-16 surrogate pair encoding for astral scalar values).
 */
function decodeValidatedUtf8ToString(
  bytes: Uint8Array,
  length: number,
  hasNonAsciiBytes: boolean,
): string {
  if (length === 0) return "";
  if (!hasNonAsciiBytes) {
    if (length <= UTF8_DECODE_CHUNK_SIZE) {
      let out = "";
      for (let i = 0; i < length; i += 1) out += String.fromCharCode(bytes[i]!);
      return out;
    }
    const parts: string[] = [];
    for (let offset = 0; offset < length; offset += UTF8_DECODE_CHUNK_SIZE) {
      const end = Math.min(offset + UTF8_DECODE_CHUNK_SIZE, length);
      let chunk = "";
      for (let i = offset; i < end; i += 1) chunk += String.fromCharCode(bytes[i]!);
      parts.push(chunk);
    }
    return parts.join("");
  }
  let i = length >= 3 && bytes[0] === 0xef && bytes[1] === 0xbb && bytes[2] === 0xbf ? 3 : 0;
  let out = "";
  while (i < length) {
    const b0 = bytes[i]!;
    if (b0 < 0x80) {
      out += String.fromCharCode(b0);
      i += 1;
    } else if (b0 <= 0xdf) {
      out += String.fromCharCode(((b0 & 0x1f) << 6) | (bytes[i + 1]! & 0x3f));
      i += 2;
    } else if (b0 <= 0xef) {
      out += String.fromCharCode(
        ((b0 & 0x0f) << 12) | ((bytes[i + 1]! & 0x3f) << 6) | (bytes[i + 2]! & 0x3f),
      );
      i += 3;
    } else {
      const cp =
        (((b0 & 0x07) << 18) |
          ((bytes[i + 1]! & 0x3f) << 12) |
          ((bytes[i + 2]! & 0x3f) << 6) |
          (bytes[i + 3]! & 0x3f)) -
        0x10000;
      out += String.fromCharCode(0xd800 | (cp >> 10), 0xdc00 | (cp & 0x3ff));
      i += 4;
    }
  }
  return out;
}

/**
 * Strictly validate and decode UTF-8 bytes without throwing, matching
 * `new TextDecoder("utf-8", { fatal: true })` (rejecting overlong encodings,
 * UTF-16 surrogates U+D800-U+DFFF, >U+10FFFF, stray continuations, and
 * truncated sequences, and stripping one leading UTF-8 BOM).
 */
export function decodeStrictUtf8Bytes(
  bytes: Uint8Array,
  length = bytes.length,
): string | undefined {
  let utf8Needed = 0;
  let utf8Lower = 0x80;
  let utf8Upper = 0xbf;
  let hasNonAsciiBytes = false;
  for (let i = 0; i < length; i += 1) {
    const b = bytes[i]!;
    if (utf8Needed === 0) {
      if (b >= 0x80) {
        hasNonAsciiBytes = true;
        if (b >= 0xc2 && b <= 0xdf) {
          utf8Needed = 1;
          utf8Lower = 0x80;
          utf8Upper = 0xbf;
        } else if (b >= 0xe0 && b <= 0xef) {
          utf8Needed = 2;
          utf8Lower = b === 0xe0 ? 0xa0 : 0x80;
          utf8Upper = b === 0xed ? 0x9f : 0xbf;
        } else if (b >= 0xf0 && b <= 0xf4) {
          utf8Needed = 3;
          utf8Lower = b === 0xf0 ? 0x90 : 0x80;
          utf8Upper = b === 0xf4 ? 0x8f : 0xbf;
        } else {
          return undefined;
        }
      }
    } else {
      if (b < utf8Lower || b > utf8Upper) return undefined;
      utf8Lower = 0x80;
      utf8Upper = 0xbf;
      utf8Needed -= 1;
    }
  }
  if (utf8Needed !== 0) return undefined;
  return decodeValidatedUtf8ToString(bytes, length, hasNonAsciiBytes);
}

function decodeBase64Range(token: string, start: number, end: number): string | undefined {
  while (end > start && token.charCodeAt(end - 1) === 61) end -= 1;
  const len = end - start;
  if (len === 0) return "";
  if ((len & 3) === 1) return undefined;

  const bytes = getDecodeScratch((len * 3) >> 2);
  let outLen = 0;
  let bits = 0;
  let bitCount = 0;
  let utf8Needed = 0;
  let utf8Lower = 0x80;
  let utf8Upper = 0xbf;
  let hasNonAsciiBytes = false;

  for (let i = start; i < end; i += 1) {
    const code = token.charCodeAt(i);
    if (code >= 128) return undefined;
    const digit = BASE64_DECODE_TABLE[code]!;
    if (digit < 0) return undefined;
    bits = (bits << 6) | digit;
    bitCount += 6;
    if (bitCount >= 8) {
      bitCount -= 8;
      const b = (bits >>> bitCount) & 0xff;
      bits &= (1 << bitCount) - 1;
      if (utf8Needed === 0) {
        if (b >= 0x80) {
          hasNonAsciiBytes = true;
          if (b >= 0xc2 && b <= 0xdf) {
            utf8Needed = 1;
            utf8Lower = 0x80;
            utf8Upper = 0xbf;
          } else if (b >= 0xe0 && b <= 0xef) {
            utf8Needed = 2;
            utf8Lower = b === 0xe0 ? 0xa0 : 0x80;
            utf8Upper = b === 0xed ? 0x9f : 0xbf;
          } else if (b >= 0xf0 && b <= 0xf4) {
            utf8Needed = 3;
            utf8Lower = b === 0xf0 ? 0x90 : 0x80;
            utf8Upper = b === 0xf4 ? 0x8f : 0xbf;
          } else {
            return undefined;
          }
        }
      } else {
        if (b < utf8Lower || b > utf8Upper) return undefined;
        utf8Lower = 0x80;
        utf8Upper = 0xbf;
        utf8Needed -= 1;
      }
      bytes[outLen++] = b;
    }
  }
  if (utf8Needed !== 0) return undefined;
  return decodeValidatedUtf8ToString(bytes, outLen, hasNonAsciiBytes);
}

export function decodeBase64Token(token: string): string | undefined {
  return decodeBase64Range(token, 0, token.length);
}

function decodeHexRange(token: string, start: number, end: number): string | undefined {
  const offset =
    end - start >= 2 &&
    token.charCodeAt(start) === 48 &&
    (token.charCodeAt(start + 1) === 120 || token.charCodeAt(start + 1) === 88)
      ? start + 2
      : start;
  const hexLen = end - offset;
  if (hexLen === 0 || (hexLen & 1) !== 0) return undefined;

  const bytes = getDecodeScratch(hexLen >> 1);
  let outLen = 0;
  let utf8Needed = 0;
  let utf8Lower = 0x80;
  let utf8Upper = 0xbf;
  let hasNonAsciiBytes = false;

  for (let i = offset; i < end; i += 2) {
    const c0 = token.charCodeAt(i);
    const c1 = token.charCodeAt(i + 1);
    if (c0 >= 128 || c1 >= 128) return undefined;
    const hi = HEX_DECODE_TABLE[c0]!;
    const lo = HEX_DECODE_TABLE[c1]!;
    if (hi < 0 || lo < 0) return undefined;
    const b = (hi << 4) | lo;
    if (utf8Needed === 0) {
      if (b >= 0x80) {
        hasNonAsciiBytes = true;
        if (b >= 0xc2 && b <= 0xdf) {
          utf8Needed = 1;
          utf8Lower = 0x80;
          utf8Upper = 0xbf;
        } else if (b >= 0xe0 && b <= 0xef) {
          utf8Needed = 2;
          utf8Lower = b === 0xe0 ? 0xa0 : 0x80;
          utf8Upper = b === 0xed ? 0x9f : 0xbf;
        } else if (b >= 0xf0 && b <= 0xf4) {
          utf8Needed = 3;
          utf8Lower = b === 0xf0 ? 0x90 : 0x80;
          utf8Upper = b === 0xf4 ? 0x8f : 0xbf;
        } else {
          return undefined;
        }
      }
    } else {
      if (b < utf8Lower || b > utf8Upper) return undefined;
      utf8Lower = 0x80;
      utf8Upper = 0xbf;
      utf8Needed -= 1;
    }
    bytes[outLen++] = b;
  }
  if (utf8Needed !== 0) return undefined;
  return decodeValidatedUtf8ToString(bytes, outLen, hasNonAsciiBytes);
}

export function decodeHexToken(token: string): string | undefined {
  return decodeHexRange(token, 0, token.length);
}

function decodeBase32RangeAscii(
  token: string,
  start: number,
  dataEnd: number,
  padEnd: number,
  table: Int8Array,
): string | undefined {
  const encodedLen = dataEnd - start;
  const paddingLen = padEnd - dataEnd;
  const totalLen = padEnd - start;
  if (paddingLen > 0 && (totalLen & 7) !== 0) return undefined;
  const expectedPadding = BASE32_EXPECTED_PADDING_TABLE[encodedLen & 7]!;
  if (expectedPadding < 0 || (paddingLen > 0 && paddingLen !== expectedPadding)) {
    return undefined;
  }
  if (encodedLen === 0) return "";

  const bytes = getDecodeScratch((encodedLen * 5) >> 3);
  let outLen = 0;
  let bits = 0;
  let bitCount = 0;
  let utf8Needed = 0;
  let utf8Lower = 0x80;
  let utf8Upper = 0xbf;
  let hasNonAsciiBytes = false;

  for (let i = start; i < dataEnd; i += 1) {
    const code = token.charCodeAt(i);
    if (code >= 128) return undefined;
    const digit = table[code]!;
    if (digit < 0) return undefined;
    bits = (bits << 5) | digit;
    bitCount += 5;
    if (bitCount >= 8) {
      bitCount -= 8;
      const b = (bits >>> bitCount) & 0xff;
      bits &= (1 << bitCount) - 1;
      if (utf8Needed === 0) {
        if (b >= 0x80) {
          hasNonAsciiBytes = true;
          if (b >= 0xc2 && b <= 0xdf) {
            utf8Needed = 1;
            utf8Lower = 0x80;
            utf8Upper = 0xbf;
          } else if (b >= 0xe0 && b <= 0xef) {
            utf8Needed = 2;
            utf8Lower = b === 0xe0 ? 0xa0 : 0x80;
            utf8Upper = b === 0xed ? 0x9f : 0xbf;
          } else if (b >= 0xf0 && b <= 0xf4) {
            utf8Needed = 3;
            utf8Lower = b === 0xf0 ? 0x90 : 0x80;
            utf8Upper = b === 0xf4 ? 0x8f : 0xbf;
          } else {
            return undefined;
          }
        }
      } else {
        if (b < utf8Lower || b > utf8Upper) return undefined;
        utf8Lower = 0x80;
        utf8Upper = 0xbf;
        utf8Needed -= 1;
      }
      bytes[outLen++] = b;
    }
  }
  if ((bitCount > 0 && bits !== 0) || utf8Needed !== 0) return undefined;
  return decodeValidatedUtf8ToString(bytes, outLen, hasNonAsciiBytes);
}

export function decodeBase32Token(token: string, alphabet: string): string | undefined {
  const firstPadding = token.indexOf("=");
  const encodedLen = firstPadding < 0 ? token.length : firstPadding;
  const paddingLen = token.length - encodedLen;
  if (paddingLen > 0) {
    for (let i = encodedLen; i < token.length; i += 1) {
      if (token.charCodeAt(i) !== 61) return undefined;
    }
    if ((token.length & 7) !== 0) return undefined;
  }
  const expectedPadding = BASE32_EXPECTED_PADDING_TABLE[encodedLen & 7]!;
  if (expectedPadding < 0 || (paddingLen > 0 && paddingLen !== expectedPadding)) {
    return undefined;
  }
  if (encodedLen === 0) return "";

  const table =
    alphabet === BASE32_STD_ALPHABET
      ? BASE32_STD_DECODE_TABLE
      : alphabet === BASE32_HEX_ALPHABET
        ? BASE32_HEX_DECODE_TABLE
        : undefined;
  if (table !== undefined && !hasNonAscii(token)) {
    return decodeBase32RangeAscii(token, 0, encodedLen, token.length, table);
  }
  const bytes = getDecodeScratch((encodedLen * 5) >> 3);
  let outLen = 0;
  let bits = 0;
  let bitCount = 0;
  let utf8Needed = 0;
  let utf8Lower = 0x80;
  let utf8Upper = 0xbf;
  let hasNonAsciiBytes = false;

  for (let i = 0; i < encodedLen; i += 1) {
    const code = token.charCodeAt(i);
    const digit =
      table !== undefined && code < 128 ? table[code]! : alphabet.indexOf(token[i]!.toUpperCase());
    if (digit < 0) return undefined;
    bits = (bits << 5) | digit;
    bitCount += 5;
    if (bitCount >= 8) {
      bitCount -= 8;
      const b = (bits >>> bitCount) & 0xff;
      bits &= (1 << bitCount) - 1;
      if (utf8Needed === 0) {
        if (b >= 0x80) {
          hasNonAsciiBytes = true;
          if (b >= 0xc2 && b <= 0xdf) {
            utf8Needed = 1;
            utf8Lower = 0x80;
            utf8Upper = 0xbf;
          } else if (b >= 0xe0 && b <= 0xef) {
            utf8Needed = 2;
            utf8Lower = b === 0xe0 ? 0xa0 : 0x80;
            utf8Upper = b === 0xed ? 0x9f : 0xbf;
          } else if (b >= 0xf0 && b <= 0xf4) {
            utf8Needed = 3;
            utf8Lower = b === 0xf0 ? 0x90 : 0x80;
            utf8Upper = b === 0xf4 ? 0x8f : 0xbf;
          } else {
            return undefined;
          }
        }
      } else {
        if (b < utf8Lower || b > utf8Upper) return undefined;
        utf8Lower = 0x80;
        utf8Upper = 0xbf;
        utf8Needed -= 1;
      }
      bytes[outLen++] = b;
    }
  }
  if ((bitCount > 0 && bits !== 0) || utf8Needed !== 0) return undefined;
  return decodeValidatedUtf8ToString(bytes, outLen, hasNonAsciiBytes);
}

/**
 * Decode one bounded JavaScript/JSON escape layer. In addition to numeric
 * escapes, JSON's five named control escapes are reversible and can hide
 * credential separators. Doubled backslashes are collapsed only when they
 * reveal one of those bounded escapes for a later pass; arbitrary JavaScript
 * escapes remain uninterpreted.
 */
function decodeJavaScriptEscapeLayer(
  value: string,
): { decodedControl: boolean; value: string } | undefined {
  let decoded = "";
  let decodedBoundedEscape = false;
  let decodedControl = false;
  let collapsedBackslash = false;
  for (let index = 0; index < value.length; index += 1) {
    const character = value[index]!;
    if (character !== "\\" || index + 1 >= value.length) {
      decoded += character;
      continue;
    }

    const next = value[index + 1]!;
    if (next === "\\") {
      decoded += "\\";
      collapsedBackslash = true;
      index += 1;
      continue;
    }

    if (next === "u") {
      if (value[index + 2] === "{") {
        const close = value.indexOf("}", index + 3);
        if (close > index + 3 && close - (index + 3) <= 6) {
          const hex = value.slice(index + 3, close);
          const codePoint = /^[0-9a-f]+$/iu.test(hex) ? Number.parseInt(hex, 16) : -1;
          if (codePoint >= 0 && codePoint <= 0x10ffff) {
            const decodedCharacter = String.fromCodePoint(codePoint);
            decoded += decodedCharacter;
            decodedBoundedEscape = true;
            decodedControl ||= Array.from(decodedCharacter).some(isControl);
            index = close;
            continue;
          }
        }
      } else {
        const hex = value.slice(index + 2, index + 6);
        if (hex.length === 4 && /^[0-9a-f]{4}$/iu.test(hex)) {
          const decodedCharacter = String.fromCharCode(Number.parseInt(hex, 16));
          decoded += decodedCharacter;
          decodedBoundedEscape = true;
          decodedControl ||= isControl(decodedCharacter);
          index += 5;
          continue;
        }
      }
    } else if (next === "x") {
      const hex = value.slice(index + 2, index + 4);
      if (hex.length === 2 && /^[0-9a-f]{2}$/iu.test(hex)) {
        const decodedCharacter = String.fromCharCode(Number.parseInt(hex, 16));
        decoded += decodedCharacter;
        decodedBoundedEscape = true;
        decodedControl ||= isControl(decodedCharacter);
        index += 3;
        continue;
      }
    } else if (/^[bfnrt]$/u.test(next)) {
      decoded += JSON_NAMED_CONTROLS[next]!;
      decodedBoundedEscape = true;
      decodedControl = true;
      index += 1;
      continue;
    } else if (/^[0-7]$/u.test(next)) {
      const available = value.slice(index + 1, index + 4);
      let octal = "";
      if (/^[0-3][0-7]{2}/u.test(available)) {
        octal = available.slice(0, 3);
      } else if (/^[0-7]{2}/u.test(available)) {
        octal = available.slice(0, 2);
      } else if (next === "0" && !/^[0-9]$/u.test(value[index + 2] ?? "")) {
        octal = "0";
      }
      if (octal.length > 0) {
        const decodedCharacter = String.fromCharCode(Number.parseInt(octal, 8));
        decoded += decodedCharacter;
        decodedBoundedEscape = true;
        decodedControl ||= isControl(decodedCharacter);
        index += octal.length;
        continue;
      }
    }

    decoded += character;
  }

  if (decodedBoundedEscape) return { decodedControl, value: decoded };
  return collapsedBackslash &&
    (JAVASCRIPT_NUMERIC_ESCAPE.test(decoded) || JSON_NAMED_CONTROL_ESCAPE.test(decoded))
    ? { decodedControl: false, value: decoded }
    : undefined;
}

function sanitizeHttpUrl(url: string): string {
  const authorityStart = url.indexOf("://") + 3;
  const authorityBoundaryOffset = url.slice(authorityStart).search(/[/?#]/u);
  const authorityBoundary =
    authorityBoundaryOffset < 0 ? url.length : authorityStart + authorityBoundaryOffset;
  if (url[authorityBoundary] === "/") {
    const pathnameSuffixOffset = url.slice(authorityBoundary).search(/[?#]/u);
    const pathnameEnd =
      pathnameSuffixOffset < 0 ? url.length : authorityBoundary + pathnameSuffixOffset;
    const decodedPathname = decodePercentLayers(url.slice(authorityBoundary, pathnameEnd));
    const comparablePathname = decodedPathname.value
      .replace(DEFAULT_IGNORABLE_CHARACTER, "")
      .normalize("NFKC");
    if (
      decodedPathname.exhausted ||
      HTTP_URL_LOCAL_POSIX_PATHNAME.test(comparablePathname) ||
      HTTP_URL_LOCAL_WINDOWS_PATHNAME.test(comparablePathname)
    ) {
      return `${url.slice(0, authorityBoundary)}/REDACTED_ABSOLUTE_PATH`;
    }
  }

  const suffixIndex = url.search(/[?#]/u);
  if (suffixIndex < 0) return url;
  const decoded = decodePercentLayers(url.slice(suffixIndex + 1));
  const suffix = decoded.value.normalize("NFKC");
  if (!decoded.exhausted && redactAbsolutePaths(suffix) === suffix) return url;
  return `${url.slice(0, suffixIndex + 1)}REDACTED_ABSOLUTE_PATH`;
}

function sanitizePaths(value: string): string {
  const credentialSafe = sanitizeCredentialText(value);
  if (!credentialSafe.includes("/") && !credentialSafe.includes("\\")) {
    return credentialSafe === value ? credentialSafe : sanitizeCredentialText(credentialSafe);
  }
  let placeholderPrefix = "AIDENSAFETEXTPRESERVED";
  while (credentialSafe.includes(placeholderPrefix)) placeholderPrefix += "X";
  const preservedSyntax: string[] = [];
  let protectedSyntax = credentialSafe;
  const preserve = (pattern: RegExp, transform: (value: string) => string = (value) => value) => {
    protectedSyntax = protectedSyntax.replace(pattern, (value) => {
      const placeholder = `${placeholderPrefix}${preservedSyntax.length}END`;
      preservedSyntax.push(transform(value));
      return placeholder;
    });
  };
  if (protectedSyntax.includes("://")) preserve(HTTP_URL, sanitizeHttpUrl);
  preserve(CONTEXTUAL_REGEX_LITERAL);
  preserve(NUMERIC_DIVISION);
  preserve(CONTEXTUAL_WEB_ROUTE);
  if (protectedSyntax.includes("=")) preserve(HTML_WEB_ROUTE_ATTRIBUTE);
  preserve(HTTP_REQUEST_WEB_ROUTE);
  if (protectedSyntax.includes("</")) preserve(HTML_CLOSING_TAG);
  const withoutPaths = redactAbsolutePaths(protectedSyntax);
  if (preservedSyntax.length === 0 && withoutPaths === credentialSafe) {
    return credentialSafe === value ? credentialSafe : sanitizeCredentialText(credentialSafe);
  }
  const restoredSyntax = preservedSyntax.reduce(
    (text, value, index) => text.replace(`${placeholderPrefix}${index}END`, value),
    withoutPaths,
  );
  return sanitizeCredentialText(restoredSyntax);
}

function sourceCodeAssignmentContext(value: string, offset: number): boolean {
  // Snapshot fields are bounded, but keep context lookup bounded as well so a
  // long source line with many assignments cannot turn this into a quadratic
  // classifier. We only need the local declaration or parameter context.
  const before = value.slice(Math.max(0, offset - 256), offset);
  const line = before.slice(Math.max(before.lastIndexOf("\n"), before.lastIndexOf("\r")) + 1);
  if (
    /(?:^|[;{}])\s*(?:const|let|var|type|interface|class|enum)\s+$/u.test(line) ||
    /\bfunction(?:\s+[A-Za-z_$][A-Za-z0-9_$]*)?\s*\([^)]*$/u.test(line) ||
    /\b(?:for|while|if|switch)\s*\([^)]*$/u.test(line) ||
    // A destructuring declaration starts with the pattern itself rather than
    // an identifier, so the simple declaration expression above ends before
    // its default values. Keep this narrowly tied to const/let/var instead of
    // treating arbitrary braces as source code.
    /(?:^|[;{}])\s*(?:const|let|var)\s+[{[][^;\r\n]{0,240}$/u.test(line)
  ) {
    return true;
  }
  return arrowParameterAssignmentContext(value, offset);
}

function parenthesizedExpressionStart(line: string, offset: number): number | undefined {
  const opens: number[] = [];
  let quote: string | undefined;
  for (let index = 0; index < offset; index += 1) {
    const character = line[index]!;
    if (quote) {
      if (character === "\\") {
        index += 1;
      } else if (character === quote) {
        quote = undefined;
      }
      continue;
    }
    if (character === "'" || character === '"' || character === "`") {
      quote = character;
    } else if (character === "(") {
      opens.push(index);
    } else if (character === ")") {
      opens.pop();
    }
  }
  return opens.length === 0 ? undefined : opens[opens.length - 1];
}

function matchingParenthesisEnd(line: string, start: number): number | undefined {
  let depth = 0;
  let quote: string | undefined;
  for (let index = start; index < line.length; index += 1) {
    const character = line[index]!;
    if (quote) {
      if (character === "\\") {
        index += 1;
      } else if (character === quote) {
        quote = undefined;
      }
      continue;
    }
    if (character === "'" || character === '"' || character === "`") {
      quote = character;
    } else if (character === "(") {
      depth += 1;
    } else if (character === ")") {
      depth -= 1;
      if (depth === 0) return index;
    }
  }
  return undefined;
}

function arrowParameterAssignmentContext(value: string, offset: number): boolean {
  const lineStart =
    Math.max(value.lastIndexOf("\n", offset - 1), value.lastIndexOf("\r", offset - 1)) + 1;
  const nextLineBreak = value.slice(offset).search(/[\r\n]/u);
  const lineEnd = nextLineBreak < 0 ? value.length : offset + nextLineBreak;
  // The limited source window deliberately makes a very long or incomplete
  // pseudo-function ambiguous and therefore private.
  const start = Math.max(lineStart, offset - 256);
  const end = Math.min(lineEnd, offset + 256);
  const line = value.slice(start, end);
  const localOffset = offset - start;
  const parameterStart = parenthesizedExpressionStart(line, localOffset);
  if (parameterStart === undefined) return false;
  const parameterEnd = matchingParenthesisEnd(line, parameterStart);
  if (parameterEnd === undefined || parameterEnd < localOffset) return false;
  // Default parameters, including callback and destructured parameters, are
  // only source controls once their own parenthesized list closes directly
  // into an arrow. A parenthesized shell fragment has no such grammar.
  return /^\s*(?::[^=\r\n]{1,160})?\s*=>/u.test(line.slice(parameterEnd + 1));
}

function base64TokenContaining(value: string, offset: number): boolean {
  let start = offset;
  let end = offset;
  while (start > 0 && /[A-Za-z0-9+/_=-]/u.test(value[start - 1]!)) start -= 1;
  while (end < value.length && /[A-Za-z0-9+/_=-]/u.test(value[end]!)) end += 1;
  return /^[A-Za-z0-9+/_-]{8,}={0,2}$/u.test(value.slice(start, end));
}

function insideQuotedText(line: string, end: number): boolean {
  let quote: string | undefined;
  for (let index = 0; index < end; index += 1) {
    const character = line[index]!;
    if (quote) {
      if (character === "\\") {
        index += 1;
      } else if (character === quote) {
        quote = undefined;
      }
      continue;
    }
    if (character === "'" || character === '"' || character === "`") quote = character;
  }
  return quote !== undefined;
}

function completeHtmlOpeningTagEnd(line: string, start: number): number | undefined {
  if (!/^<[A-Za-z][A-Za-z0-9-]*/u.test(line.slice(start))) return undefined;
  let quote: string | undefined;
  for (let index = start + 1; index < line.length; index += 1) {
    const character = line[index]!;
    if (quote) {
      if (character === quote) quote = undefined;
      continue;
    }
    if (character === "'" || character === '"') {
      quote = character;
    } else if (character === "<") {
      return undefined;
    } else if (character === ">") {
      return index;
    }
  }
  return undefined;
}

function htmlAttributeAssignmentContext(line: string, offset: number): boolean {
  const tagStart = line.lastIndexOf("<", offset);
  if (tagStart < 0 || insideQuotedText(line, tagStart)) return false;
  const tagName = /^<[A-Za-z][A-Za-z0-9-]*/u.exec(line.slice(tagStart));
  if (!tagName || tagStart + tagName[0].length >= offset) return false;
  const tagEnd = completeHtmlOpeningTagEnd(line, tagStart);
  if (tagEnd === undefined || offset >= tagEnd) return false;

  let attributeStart = tagStart + tagName[0].length;
  let quote: string | undefined;
  for (let index = attributeStart; index < offset; index += 1) {
    const character = line[index]!;
    if (quote) {
      if (character === quote) quote = undefined;
      continue;
    }
    if (character === "'" || character === '"') {
      quote = character;
    } else if (/\s/u.test(character)) {
      attributeStart = index + 1;
    }
  }
  // An assignment inside quoted attribute content is not itself an HTML
  // attribute. It can still pass through the independently strict HTTP query
  // rule below, but otherwise privacy wins.
  if (quote) return false;
  const attributePrefix = line.slice(attributeStart, offset);
  return attributePrefix.length === 0 || /^[A-Za-z_:][-A-Za-z0-9_:.]*$/u.test(attributePrefix);
}

function nonShellAssignmentContext(value: string, offset: number): boolean {
  // Lowercase and mixed-case identifiers overlap heavily with HTML
  // attributes and URL query parameters. Those are not shell assignments;
  // everything else that is a tight `name=value` stays private so a shell
  // command can appear after prompts, quoted `sh -c` programs, or prose.
  const lineStart =
    Math.max(value.lastIndexOf("\n", offset - 1), value.lastIndexOf("\r", offset - 1)) + 1;
  const nextLineBreak = value.slice(offset).search(/[\r\n]/u);
  const lineEnd = nextLineBreak < 0 ? value.length : offset + nextLineBreak;
  const start = Math.max(lineStart, offset - 256);
  const end = Math.min(lineEnd, offset + 256);
  const line = value.slice(start, end);
  const localOffset = offset - start;
  return (
    htmlAttributeAssignmentContext(line, localOffset) ||
    /https?:\/\/[^\s<>"'`]*[?&][^?&\s<>"'`]*$/iu.test(line.slice(0, localOffset))
  );
}

function hasUnescapedLineContinuation(value: string, offset: number): boolean {
  let slashes = 0;
  for (let index = offset - 1; index >= 0 && value[index] === "\\"; index -= 1) {
    slashes += 1;
  }
  return slashes % 2 === 1;
}

function quotedEnvironmentValueEnd(value: string, start: number): number | undefined {
  const quoteOffset =
    value[start] === "$" && (value[start + 1] === '"' || value[start + 1] === "'")
      ? start + 1
      : start;
  const quote = value[quoteOffset];
  if (quote !== '"' && quote !== "'" && quote !== "`") return undefined;

  for (let index = quoteOffset + 1; index < value.length; index += 1) {
    if (value[index] === "\\") {
      index += 1;
      continue;
    }
    if (value[index] === quote) return index + 1;
  }
  // An unterminated quoted value can still carry environment data. Preserve
  // no suffix whose ownership is ambiguous at this renderer-safe boundary.
  return value.length;
}

/**
 * End of an indented block value. The block ends at the line break before the
 * next unindented line, so that line break stays in the output and a second
 * pass over redacted text gives the same text. Blank lines inside the block
 * are kept with it only when more indented lines follow them.
 */
function indentedEnvironmentValueEnd(value: string, end: number): number {
  let valueEnd = end;
  let cursor = end;
  let sawIndentedLine = false;
  while (value[cursor] === "\r" || value[cursor] === "\n") {
    let next = cursor + 1;
    if (value[cursor] === "\r" && value[next] === "\n") next += 1;
    const contentStart = next;
    while (value[next] === " " || value[next] === "\t") next += 1;
    if (next === contentStart) {
      if (!sawIndentedLine) return valueEnd;
      cursor = next;
      continue;
    }
    sawIndentedLine = true;
    while (next < value.length && value[next] !== "\r" && value[next] !== "\n") next += 1;
    valueEnd = next;
    cursor = next;
  }
  return valueEnd;
}

function blockValueStartsOnNextLine(value: string, start: number): boolean {
  return value[start] === "\r" || value[start] === "\n";
}

/**
 * Secret hints in a setting-shaped colon-and-block name: all caps, snake or
 * kebab case, or camelCase. The name, without `_` and `-`, ends in one of
 * these words, so `API_KEY`, `APITOKEN`, `apiToken` and `PASSPHRASE` count.
 */
const BLOCK_NAME_SECRET_ENDING =
  /(?:key|token|secret|password|passwd|passphrase|passcode|pwd|jwt|cred|creds|credential|cookie|otp|totp|cvv|seed|mnemonic|private|signature|(?:seed|recovery|secret|backup|wallet|mnemonic)phrase|(?:recovery|backup)code)s?$/u;
/**
 * A plain word, such as a prose heading, is a hint only when it is exactly one
 * of these, so `Password:` and `Credentials:` count but `Keys:`, `Tokens:`,
 * `Hotkeys:` and `Design tokens:` do not. Plurals that read as prose headings
 * (`keys`, `tokens`, `cookies`) stay out on purpose.
 */
const BLOCK_NAME_SECRET_WORD: ReadonlySet<string> = new Set([
  "key",
  "token",
  "secret",
  "secrets",
  "password",
  "passwd",
  "passphrase",
  "passcode",
  "pwd",
  "jwt",
  "cred",
  "creds",
  "credential",
  "credentials",
  "cookie",
  "apikey",
  "authtoken",
  "accesstoken",
  "otp",
  "totp",
  "cvv",
  "seed",
  "mnemonic",
  "private",
  "signature",
]);
/** Whole names that are secrets without a secret ending. */
const BLOCK_NAME_SECRET_EXACT: ReadonlySet<string> = new Set([
  "authorization",
  "sessionid",
  "sessiontoken",
  "privatekey",
]);

function blockNameIsSettingShaped(name: string): boolean {
  return (
    /^[A-Z0-9_-]*[A-Z][A-Z0-9_-]*$/u.test(name) || /[_-]/u.test(name) || /[a-z0-9][A-Z]/u.test(name)
  );
}

function blockNameHasSecretHint(name: string): boolean {
  const normalized = name.toLowerCase().replace(/[_-]/gu, "");
  return (
    (blockNameIsSettingShaped(name)
      ? BLOCK_NAME_SECRET_ENDING.test(normalized)
      : BLOCK_NAME_SECRET_WORD.has(normalized)) ||
    BLOCK_NAME_SECRET_EXACT.has(normalized) ||
    // A PIN is only a whole segment: `PIN`, `ATM_PIN`, but not `SPIN`.
    /(?:^|[_-])pin$/iu.test(name)
  );
}

/**
 * A bare all-caps word followed by a colon and an indented block, like
 * `JSON:`, `README:` or `TASK:`, reads as a label when the word carries no
 * secret hint. Names with an underscore or digit stay setting-shaped.
 */
export function colonBlockNameIsLabel(name: string): boolean {
  return /^[A-Z]{2,64}$/u.test(name) && !blockNameHasSecretHint(name);
}

/** One opaque token of letters and digits on a line of its own. */
const OPAQUE_BLOCK_TOKEN = /^(?=[^\s]*\d)(?=[^\s]*[A-Za-z])[A-Za-z0-9+/_=.-]{12,}$/u;

/**
 * A label's block still hides when its value looks like a credential: the
 * existing credential detectors flag it, or it is a single opaque token.
 */
function labelBlockLooksLikeCredential(block: string): boolean {
  const lines = block
    .split(/\r\n|[\r\n]/u)
    .map((line) => line.trim())
    .filter(Boolean);
  return (
    containsHighConfidenceSecretIncludingEncodingsCore(block) ||
    (lines.length === 1 && OPAQUE_BLOCK_TOKEN.test(lines[0]!)) ||
    // A base64 body wrapped over several lines, like a key or certificate.
    (lines.length > 1 && lines.every((line) => MULTILINE_BASE64_LINE.test(line))) ||
    // A recovery phrase: twelve or more lowercase words and nothing else.
    (lines.length >= 1 && isRecoveryPhrase(lines.join(" ")))
  );
}

const MULTILINE_BASE64_LINE = /^[A-Za-z0-9+/]{16,}={0,2}$/u;
const RECOVERY_WORD = /^[a-z]{2,12}$/u;
const RECOVERY_NUMBERING = /^\d{1,2}[.):-]?$/u;
/** A list number written onto its word, as in `1.word` or `1-word`. */
const RECOVERY_NUMBER_PREFIX = /^\d{1,2}[.):-](?=[A-Za-z])/u;

/** The words of a possible recovery phrase, without list numbers. */
function recoveryPhraseWords(text: string): string[] {
  return text
    .trim()
    .replace(/[.,;:!]+$/u, "")
    .split(/[\s,]+/u)
    .map((word) => word.replace(RECOVERY_NUMBER_PREFIX, ""))
    .filter((word) => word && !RECOVERY_NUMBERING.test(word));
}

/**
 * A wallet-style recovery phrase: twelve or more words and nothing else, all
 * in lowercase, all in capitals or all in Title Case. Commas between them,
 * numbering such as `1. word`, `1.word` or `1-word`, and punctuation at the
 * end are allowed. A sentence, which capitalises only its first word, is not
 * one.
 */
function isRecoveryPhrase(text: string): boolean {
  const words = recoveryPhraseWords(text);
  if (words.length < 12) return false;
  const oneCase =
    words.every((word) => /^[a-z]+$/u.test(word)) ||
    words.every((word) => /^[A-Z]+$/u.test(word)) ||
    words.every((word) => /^[A-Z][a-z]+$/u.test(word));
  return oneCase && words.every((word) => RECOVERY_WORD.test(word.toLowerCase()));
}

/**
 * A two-word secret name whose last word alone is ordinary, such as
 * `Seed phrase`, `recovery phrase` or `Backup codes`. Returns where the name
 * starts when the word before `name` (ending at `offset`) completes one.
 */
function twoWordSecretNameStart(value: string, offset: number, name: string): number | undefined {
  const last = name.toLowerCase();
  const first = /^(?:phrases?|words)$/u.test(last)
    ? /(?:^|[^A-Za-z0-9_])((?:seed|recovery|secret|backup|wallet|mnemonic)[ \t]+)$/iu
    : /^codes?$/u.test(last)
      ? /(?:^|[^A-Za-z0-9_])((?:recovery|backup|pin)[ \t]+)$/iu
      : last === "number"
        ? /(?:^|[^A-Za-z0-9_])(pin[ \t]+)$/iu
        : undefined;
  if (!first) return undefined;
  const match = first.exec(value.slice(Math.max(0, offset - 32), offset));
  return match ? offset - match[1]!.length : undefined;
}

/**
 * Names whose values are often ordinary: a random seed, a signature or OTP
 * algorithm, a `private` flag. They hide only values that look secret. A TOTP
 * value is the shared secret itself, so `totp` is not one of them.
 */
const WEAK_SECRET_NAME = /(?:seed|signature|otp|cvv|pin|private)s?$/u;
/**
 * Ordinary words a weak name's value can be, such as an algorithm, a type or
 * a delivery method (`signature: "sha256"`, `otp: string`, `otp: sms`),
 * compared without `-` and `_`.
 */
const PLAIN_WEAK_VALUE: ReadonlySet<string> = new Set([
  "sha1",
  "sha224",
  "sha256",
  "sha384",
  "sha512",
  "sha3",
  "md5",
  "hmac",
  "hmacsha1",
  "hmacsha256",
  "hmacsha512",
  "hs256",
  "hs384",
  "hs512",
  "rs256",
  "rs384",
  "rs512",
  "es256",
  "es384",
  "es512",
  "ps256",
  "eddsa",
  "ed25519",
  "ecdsa",
  "rsa",
  "rsasha256",
  "dsa",
  "pss",
  "pkcs1",
  "pkcs8",
  "base64",
  "base64url",
  "hex",
  "utf8",
  "string",
  "str",
  "number",
  "boolean",
  "bool",
  "int",
  "integer",
  "float",
  "bytes",
  "buffer",
  "object",
  "array",
  "any",
  "unknown",
  "text",
  "sms",
  "email",
  "voice",
  "app",
  "authenticator",
  "totp",
  "hotp",
  "push",
  "random",
  "auto",
  "default",
  "fixed",
  "static",
  "disabled",
  "enabled",
  "pending",
  "unset",
  "empty",
  "hidden",
  "masked",
  "public",
  "internal",
  "protected",
  "readonly",
]);
/** A count of tokens, such as `max_tokens` or `inputTokens`, not a credential. */
const TOKEN_COUNT_NAME =
  /(?:tokens|^(?:max|min|num|total|input|output|prompt|completion|cached|reasoning)token)$/u;
const PLAIN_INTEGER = /^\d{1,3}(?:[,_]\d{3})+[,;]?$|^\d+[,;]?$/u;
/** A long opaque token, like a key or a wallet seed in hex or base64. */
const OPAQUE_SEED_VALUE = /^(?!\d+$)[A-Za-z0-9+/=_.-]{16,}$/u;

/** `NAME: value` or `NAME=value` on one line, where the value starts on that line. */
const SAME_LINE_NAMED_VALUE =
  /(^|[^A-Za-z0-9_.$])((?:\*{1,2}|_{1,2}|~~)?(["'`]?)([A-Za-z_][A-Za-z0-9_-]{0,63})\3(?:\*{1,2}|_{1,2}|~~)?[ \t]*(?::(?!:)|=(?![=>~]))[ \t]*)(?=[^\s])/gu;
const REFERENCE_VALUE =
  /^(?:\$|%[A-Za-z_]|(?:process|import\.meta)\.env\b|os\.environ\b|Deno\.env\b|getenv\(|env\(|\[REDACTED|<[^>]*>$|\*{3,}|x{3,}$|(?:\/|~\/|\.\.?\/)|(?:true|false|null|undefined|none|nil|yes|no|on|off|required|optional|n\/a)\b)/iu;
const CALL_OR_MEMBER_VALUE =
  /^[A-Za-z_$][A-Za-z0-9_$]*(?:\??\.[A-Za-z_$][A-Za-z0-9_$]*)*(?:\(|\??\.[A-Za-z_$])/u;
const PLAIN_NAME_PREFIX =
  /(?:^|[\r\n])[ \t]*(?:(?:[-*+\u2022]|\d{1,3}[.)])[ \t]+)?(?:\*{1,2}|_{1,2}|~~)?$/u;

function secretValueEnd(line: string, start: number, toEndOfLine: boolean): number {
  const quote = line[start];
  if (quote === '"' || quote === "'" || quote === "`") {
    const close = line.indexOf(quote, start + 1);
    return close === -1 ? line.length : close + 1;
  }
  if (toEndOfLine) {
    let end = line.length;
    while (end > start && /\s/u.test(line[end - 1]!)) end -= 1;
    return end;
  }
  let end = start;
  while (end < line.length && !/[\s,;)\]}]/u.test(line[end]!)) end += 1;
  return end;
}

function secretValueIsShown(value: string): boolean {
  const unquoted = value.replace(/^["'`]|["'`]$/gu, "").trim();
  return (
    unquoted.length < 3 ||
    EXACT_REDACTED_PLACEHOLDER.test(unquoted) ||
    REFERENCE_VALUE.test(unquoted) ||
    CALL_OR_MEMBER_VALUE.test(unquoted)
  );
}

/**
 * Hide the value of a secret-named setting written on one line, such as
 * `OTP: 731905`, `PIN=4821`, `"cvv": "123"` or `Seed phrase: <words>`.
 * Setting-shaped and quoted names hide the rest of the line, and `=` hides one
 * token. A plain prose word such as `Password:` counts only at the start of a
 * line or list item, and hides a lone value, a value with a digit, or a whole
 * recovery phrase. A short all-caps word such as `OTP` or `CVV` counts
 * anywhere, but reads as prose when several words without a digit follow
 * (`OTP: sent by SMS`). A seed hides only a recovery phrase or a long opaque
 * token, never a number, and weak names such as `signature` keep a short
 * identifier like `"sha256"`. References (`$VAR`, `process.env.X`, a call),
 * paths, booleans and placeholders stay readable, and so do labels without a
 * secret name, like `NOTE:` or `Design tokens:`.
 */
export function redactSecretNamedSameLineValues(value: string): string {
  if (!value.includes(":") && !value.includes("=")) return value;
  let cursor = 0;
  let redacted = "";
  for (const match of value.matchAll(SAME_LINE_NAMED_VALUE)) {
    const offset = (match.index ?? 0) + match[1]!.length;
    if (offset < cursor) continue;
    const quoted = match[3]!.length > 0;
    const name = match[4]!;
    const twoWordStart = quoted ? undefined : twoWordSecretNameStart(value, offset, name);
    if (twoWordStart === undefined && !blockNameHasSecretHint(name)) continue;
    const nameStart = twoWordStart ?? offset;
    const firstWord =
      twoWordStart === undefined ? "" : value.slice(twoWordStart, offset).trim().toLowerCase();
    const normalized = name.toLowerCase().replace(/[_-]/gu, "");
    // `PIN code` and `PIN number` count anywhere, like `PIN`.
    const shortCaps =
      !quoted && (twoWordStart === undefined ? /^[A-Z]{2,4}$/u.test(name) : firstWord === "pin");
    const settingShaped =
      !shortCaps && twoWordStart === undefined && (quoted || blockNameIsSettingShaped(name));
    const equals = match[2]!.trimEnd().endsWith("=");
    const valueStart = offset + match[2]!.length;
    const quotedValue = /["'`]/u.test(value[valueStart] ?? "");
    let lineEnd = valueStart;
    while (lineEnd < value.length && !/[\r\n\u2028\u2029]/u.test(value[lineEnd]!)) lineEnd += 1;
    const line = value.slice(0, lineEnd);
    const rest = line.slice(valueStart).trim();
    const phrase = isRecoveryPhrase(rest);
    // A whole recovery phrase under a secret name is never prose, so it hides
    // after a leading word too (`Secret recovery phrase:`, `My seed phrase:`).
    if (
      !settingShaped &&
      !shortCaps &&
      !equals &&
      !phrase &&
      !PLAIN_NAME_PREFIX.test(value.slice(Math.max(0, nameStart - 64), nameStart))
    )
      continue;
    // Code such as `const pin = readPin()` stays; a quoted literal still hides.
    if (!quotedValue && sourceCodeAssignmentContext(value, offset)) continue;
    // A token count such as `max_tokens: 4096` is a number, not a credential.
    if (
      TOKEN_COUNT_NAME.test(normalized) &&
      PLAIN_INTEGER.test(
        rest
          .replace(/^["'`]|["'`]$/gu, "")
          .split(/\s/u)[0]!
          .replace(/["'`]/gu, ""),
      )
    )
      continue;
    // A list of recovery or backup codes hides as a whole once one has a digit.
    const codeList =
      (firstWord === "recovery" || firstWord === "backup") &&
      /^codes?$/iu.test(name) &&
      /\d/u.test(rest.split(/\s/u)[0]!);
    const safeJsonEnd = isJsonPropertyPrefix(match[2]!)
      ? redactedJsonValueEnd(line, valueStart)
      : undefined;
    if (safeJsonEnd !== undefined) {
      redacted += value.slice(cursor, safeJsonEnd);
      cursor = safeJsonEnd;
      continue;
    }
    const valueEnd = secretValueEnd(
      line,
      valueStart,
      (settingShaped && !equals) || phrase || codeList,
    );
    const secret = value.slice(valueStart, valueEnd);
    if (valueEnd <= valueStart || secretValueIsShown(secret)) continue;
    const unquotedSecret = secret.trim().replace(/^["'`]|["'`]$/gu, "");
    if (!phrase && twoWordStart === undefined && WEAK_SECRET_NAME.test(normalized)) {
      // A seed is a secret only as a recovery phrase or a long opaque token.
      if (
        /seeds?$/u.test(normalized) &&
        !/mnemonic|phrase/u.test(normalized) &&
        !OPAQUE_SEED_VALUE.test(unquotedSecret)
      )
        continue;
      if (PLAIN_WEAK_VALUE.has(unquotedSecret.toLowerCase().replace(/[-_]/gu, ""))) continue;
    }
    // After a prose word, a value followed by more words is a sentence, such
    // as `Token: the parser emits it`, unless the word carries a digit.
    if (
      !settingShaped &&
      !equals &&
      !phrase &&
      !codeList &&
      !quotedValue &&
      secret.trim() !== rest &&
      !/\d/u.test(secret)
    )
      continue;
    redacted += `${value.slice(cursor, valueStart)}[REDACTED]`;
    cursor = valueEnd;
  }
  return cursor === 0 ? value : `${redacted}${value.slice(cursor)}`;
}

const NEXT_LINE_BLOCK_ASSIGNMENT =
  /((?<![A-Za-z0-9_-])(?:\*{1,2}|_{1,2}|~~)?["'`]?([A-Za-z_][A-Za-z0-9_-]{0,63})["'`]?(?:\*{1,2}|_{1,2}|~~)?[ \t]*:[ \t]*)(?=\r?\n[ \t]+[^\s])/gu;

/** A name followed by `:` or `=`, where a phrase or code list may start. */
const PHRASE_OR_CODE_LABEL =
  /((?<![A-Za-z0-9_-])(?:\*{1,2}|_{1,2}|~~)?["'`]?([A-Za-z_][A-Za-z0-9_-]{0,63})["'`]?(?:\*{1,2}|_{1,2}|~~)?[ \t]*[:=][ \t]*)/gu;
const PHRASE_NAME =
  /(?:^(?:seed|mnemonic)s?|(?:seed|recovery|secret|backup|wallet|mnemonic)phrases?|(?:seed|recovery|mnemonic)words)$/u;
const CODE_NAME = /(?:recovery|backup)codes?$/u;
/** One recovery or backup code, such as `1234-5678` or `ab12cd34`. */
const RECOVERY_CODE = /^(?=[^\s]*\d)[A-Za-z0-9]{3,}(?:-[A-Za-z0-9]{3,})*[,;]?$/u;

/** Whether a name owns a recovery phrase or a list of recovery codes. */
function phraseOrCodeName(
  value: string,
  nameOffset: number,
  name: string,
): "phrase" | "code" | undefined {
  const twoWordStart = twoWordSecretNameStart(value, nameOffset, name);
  if (twoWordStart !== undefined) {
    const first = value.slice(twoWordStart, nameOffset).trim().toLowerCase();
    if (/^(?:phrases?|words)$/iu.test(name)) return "phrase";
    return first === "recovery" || first === "backup" ? "code" : undefined;
  }
  const normalized = name.toLowerCase().replace(/[_-]/gu, "");
  if (PHRASE_NAME.test(normalized)) return "phrase";
  return CODE_NAME.test(normalized) ? "code" : undefined;
}

/** A line of words, possibly numbered, that may be part of a recovery phrase. */
function isPhraseWordLine(line: string): boolean {
  const words = recoveryPhraseWords(line);
  return words.length > 0 && words.every((word) => /^[A-Za-z]{2,12}$/u.test(word));
}

/** A line of recovery codes, possibly numbered. */
function isCodeLine(line: string): boolean {
  const codes = line
    .trim()
    .split(/\s+/u)
    .filter((token) => !RECOVERY_CODE_NUMBERING.test(token));
  return codes.length > 0 && codes.every((code) => RECOVERY_CODE.test(code));
}
const RECOVERY_CODE_NUMBERING = /^\d{1,2}[.)]$/u;
const STANDARD_PHRASE_LENGTHS: ReadonlySet<number> = new Set([12, 15, 18, 21, 24]);

/**
 * A recovery phrase or code list under its name that runs on over unindented
 * lines: one numbered word per line, a phrase split over two lines, or half
 * of it on the name's line and the rest below. The lines that belong to it
 * are hidden; a blank line or a line of other text ends it.
 */
function redactUnindentedPhraseBlocks(value: string): string {
  let cursor = 0;
  let redacted = "";
  for (const match of value.matchAll(PHRASE_OR_CODE_LABEL)) {
    const offset = match.index;
    if (offset === undefined || offset < cursor) continue;
    const name = match[2]!;
    const kind = phraseOrCodeName(value, offset + match[0].indexOf(name), name);
    if (!kind) continue;
    const valueStart = offset + match[0].length;
    const lineTest = kind === "phrase" ? isPhraseWordLine : isCodeLine;
    let lineEnd = valueStart;
    while (lineEnd < value.length && value[lineEnd] !== "\r" && value[lineEnd] !== "\n")
      lineEnd += 1;
    const sameLine = value.slice(valueStart, lineEnd);
    if (sameLine.trim() && !lineTest(sameLine)) continue;
    const parts = sameLine.trim() ? [sameLine] : [];
    const ends: number[] = sameLine.trim() ? [lineEnd] : [];
    let next = lineEnd;
    while (value[next] === "\r" || value[next] === "\n") {
      let start = next + 1;
      if (value[next] === "\r" && value[start] === "\n") start += 1;
      let end = start;
      while (end < value.length && value[end] !== "\r" && value[end] !== "\n") end += 1;
      const line = value.slice(start, end);
      if (!line.trim() || !lineTest(line)) break;
      parts.push(line);
      ends.push(end);
      next = end;
    }
    // The name's own line is left to the one-line rules.
    if (ends.length === 0 || ends[ends.length - 1] === lineEnd) continue;
    let valueEnd: number | undefined;
    if (kind === "code") {
      valueEnd = ends[ends.length - 1];
    } else {
      // The longest run of lines that reads as one phrase of a standard
      // length (12, 15, 18, 21 or 24 words), so a lowercase line of prose
      // after the phrase stays shown; failing that, the longest phrase.
      let longest: number | undefined;
      for (let count = parts.length; count > 0 && valueEnd === undefined; count -= 1) {
        const run = parts.slice(0, count).join(" ");
        if (!isRecoveryPhrase(run)) continue;
        longest ??= ends[count - 1];
        if (STANDARD_PHRASE_LENGTHS.has(recoveryPhraseWords(run).length))
          valueEnd = ends[count - 1];
      }
      valueEnd ??= longest;
    }
    if (valueEnd === undefined || valueEnd <= lineEnd) continue;
    if (sameLine.trim()) {
      redacted += `${value.slice(cursor, valueStart)}[REDACTED]`;
    } else {
      const breakEnd =
        value[lineEnd] === "\r" && value[lineEnd + 1] === "\n" ? lineEnd + 2 : lineEnd + 1;
      redacted += `${value.slice(cursor, breakEnd)}[REDACTED]`;
    }
    cursor = valueEnd;
  }
  return cursor === 0 ? value : `${redacted}${value.slice(cursor)}`;
}

/**
 * A secret-named setting whose value is an indented block on the following
 * lines, such as `PASSWORD:` or `PASSPHRASE:`, hides every line of that block,
 * not just the first. A recovery phrase or code list under its name also
 * hides when its lines are not indented.
 */
export function redactSensitiveNextLineBlocks(text: string): string {
  if (!text.includes(":") && !text.includes("=")) return text;
  const value = redactUnindentedPhraseBlocks(text);
  if (!value.includes(":")) return value;
  let cursor = 0;
  let redacted = "";
  for (const match of value.matchAll(NEXT_LINE_BLOCK_ASSIGNMENT)) {
    const offset = match.index;
    if (offset === undefined || offset < cursor) continue;
    const name = match[2]!;
    const nameOffset = offset + match[0].indexOf(name);
    if (
      !blockNameHasSecretHint(name) &&
      twoWordSecretNameStart(value, nameOffset, name) === undefined
    )
      continue;
    const blockStart = offset + match[0].length;
    const valueEnd = indentedEnvironmentValueEnd(value, blockStart);
    if (valueEnd <= blockStart) continue;
    const lineBreak =
      value[blockStart] === "\r" && value[blockStart + 1] === "\n" ? "\r\n" : value[blockStart]!;
    let indentEnd = blockStart + lineBreak.length;
    while (value[indentEnd] === " " || value[indentEnd] === "\t") indentEnd += 1;
    redacted += `${value.slice(cursor, blockStart)}${value.slice(blockStart, indentEnd)}[REDACTED]`;
    cursor = valueEnd;
  }
  return cursor === 0 ? value : `${redacted}${value.slice(cursor)}`;
}

function environmentValueEnd(value: string, start: number): number {
  const quoted = quotedEnvironmentValueEnd(value, start);
  if (quoted !== undefined) return quoted;

  let end = start;
  while (end < value.length) {
    const character = value[end]!;
    if (character === "\r" || character === "\n") {
      if (!hasUnescapedLineContinuation(value, end)) {
        return indentedEnvironmentValueEnd(value, end);
      }
      if (character === "\r" && value[end + 1] === "\n") end += 1;
    }
    end += 1;
  }
  return end;
}

function redactEnvironmentAssignments(value: string): string {
  let cursor = 0;
  let redacted = "";
  let changed = false;
  for (const match of value.matchAll(ENVIRONMENT_ASSIGNMENT_PREFIX)) {
    const offset = match.index;
    if (offset === undefined || offset < cursor) continue;
    const name = match[1]!;
    const delimiter = match[2]!;
    const isConventionalEnvironmentName = name === name.toUpperCase();
    const isTightEqualsAssignment = delimiter.startsWith("=");
    // POSIX uses `=` for assignments. Treat a one-letter `X:` label or a
    // spaced mathematical `X = value` expression as ordinary text. Lowercase
    // and mixed-case names are valid shell variables too; redact every tight
    // form except source code, HTML/URL syntax, or a complete Base64 token.
    // Keep the established broader policy for conventional names such as
    // NODE_ENV in structured output.
    if (
      (name.length === 1 && delimiter !== "=") ||
      sourceCodeAssignmentContext(value, offset) ||
      (!isConventionalEnvironmentName &&
        (!isTightEqualsAssignment ||
          base64TokenContaining(value, offset) ||
          nonShellAssignmentContext(value, offset)))
    ) {
      continue;
    }
    const valueStart = offset + match[0].length;
    const valueEnd = environmentValueEnd(value, valueStart);
    if (valueEnd <= valueStart) continue;
    if (
      !isTightEqualsAssignment &&
      blockValueStartsOnNextLine(value, valueStart) &&
      colonBlockNameIsLabel(name) &&
      !labelBlockLooksLikeCredential(value.slice(valueStart, valueEnd))
    ) {
      continue;
    }
    redacted += `${value.slice(cursor, offset)}${match[0]}[REDACTED ENVIRONMENT VALUE]`;
    cursor = valueEnd;
    changed = true;
  }
  return changed ? `${redacted}${value.slice(cursor)}` : value;
}

/**
 * A line that ends in a hidden value, which may wrap onto the next line. Only
 * markers that stand for a value count: a hidden path, Markdown block or
 * unsettled text is not a secret, so the line after it stays readable.
 */
const ENDS_IN_HIDDEN_VALUE =
  /\[REDACTED(?: CREDENTIAL| MCP CREDENTIAL| ENVIRONMENT VALUE| PRIVATE KEY| TOKEN| AUTHORIZATION)?\]["'`]?[,;]?$/u;
/**
 * One opaque token of credential characters, such as the wrapped tail of a
 * key: eight or more with a letter and a digit, or sixteen or more with at
 * least two capitals and no digit, like `FAKEFAKEFAKEFAKE`.
 */
const OPAQUE_CONTINUATION_TOKEN =
  /^(?:(?=[^\s]*\d)(?=[^\s]*[A-Za-z])[A-Za-z0-9+/=._~-]{8,}|(?=(?:[^A-Z\s]*[A-Z]){2})[A-Za-z0-9+/=._~-]{16,})["'`]?[,;]?$/u;
/** A file path such as `src/config/env.ts` or a file name such as `README.md`. */
const PATH_SHAPED_LINE =
  /^(?:~|\.{1,2})?\/?(?:[A-Za-z0-9_.@-]+\/)*[A-Za-z0-9_.@-]*[A-Za-z_-]\.[a-z][a-z0-9]{0,7}[,;:.]?$/u;
const FILE_NAME_LINE = /^[A-Za-z][A-Za-z_-]*\.[A-Za-z][A-Za-z0-9]{0,7}[,;:.]?$/u;
/** A version such as `v2.3.1` or `1.4.0-beta.2`. */
const VERSION_LINE = /^v?\d+\.\d+(?:\.\d+)?(?:[-+][0-9A-Za-z.-]+)?[,;:.]?$/u;

/** Whether a line is a file path, file name or version on its own. */
export function lineIsPathOrVersion(line: string): boolean {
  const trimmed = line.trim();
  if (VERSION_LINE.test(trimmed)) return true;
  if (!trimmed.includes("/")) return FILE_NAME_LINE.test(trimmed);
  return PATH_SHAPED_LINE.test(trimmed) && !/\/\//u.test(trimmed);
}

/**
 * Whether `line` reads as the wrapped rest of a value that was hidden on the
 * line before it, such as the second half of a key or token. Its first word is
 * an opaque token; a path, file name or version is not one.
 */
export function isWrappedSecretTail(previousSafeLine: string | undefined, line: string): boolean {
  if (previousSafeLine === undefined || !ENDS_IN_HIDDEN_VALUE.test(previousSafeLine)) return false;
  const trimmed = line.trim();
  if (!trimmed || lineIsPathOrVersion(trimmed)) return false;
  return OPAQUE_CONTINUATION_TOKEN.test(trimmed.split(/\s+/u)[0]!);
}

/**
 * Hide the wrapped rest of a value hidden on the line above, and the line
 * after that while it is still part of it, in already-filtered text.
 */
function redactWrappedSecretTails(value: string): string {
  if (!value.includes("[REDACTED")) return value;
  const lines = value.split("\n");
  let changed = false;
  for (let index = 1; index < lines.length; index += 1) {
    const line = lines[index]!;
    const carriage = line.endsWith("\r") ? "\r" : "";
    if (!isWrappedSecretTail(lines[index - 1]!.replace(/\r$/u, ""), line)) continue;
    lines[index] = `[REDACTED]${carriage}`;
    changed = true;
  }
  return changed ? lines.join("\n") : value;
}

export function sanitizeVariant(value: string, includeEnvironment: boolean): string {
  // Subagent text only: the shared credential filter, which main-chat
  // compaction also uses, leaves prose blocks alone.
  const blockSafe = redactSensitiveNextLineBlocks(value);
  // Renderer snapshots also hide a secret-named value written on one line,
  // such as `Passcode: 482913`, as the saved helper conversation does.
  const environmentSafe = includeEnvironment
    ? redactSecretNamedSameLineValues(
        redactEnvironmentAssignments(blockSafe).replace(
          /(\[REDACTED ENVIRONMENT VALUE\])\]+/gu,
          "$1",
        ),
      )
    : blockSafe;
  const firstPathSafe = sanitizePaths(environmentSafe);
  const pathSafe = firstPathSafe === environmentSafe ? firstPathSafe : sanitizePaths(firstPathSafe);
  return includeEnvironment ? redactWrappedSecretTails(pathSafe) : pathSafe;
}

function stripRedactedJsonAssignmentsForPrefix(value: string, prefixPattern: RegExp): string {
  let cursor = 0;
  let out = "";
  let changed = false;
  for (const match of value.matchAll(prefixPattern)) {
    const offset = match.index;
    if (offset === undefined || offset < cursor) continue;
    const prefix = match[1]!;
    const valueStart = offset + prefix.length;
    if (valueStart >= value.length || value[valueStart] === "\r" || value[valueStart] === "\n") {
      continue;
    }
    const safeJsonEnd = isJsonPropertyPrefix(prefix)
      ? redactedJsonValueEnd(value, valueStart)
      : undefined;
    if (safeJsonEnd !== undefined) {
      out += value.slice(cursor, offset);
      cursor = safeJsonEnd;
      changed = true;
    }
  }
  return changed ? out + value.slice(cursor) : value;
}

export function stripGeneratedRedactions(value: string): string {
  let stripped = value;
  if ((stripped.includes("=") || stripped.includes(":")) && ASSIGNMENT_SECRET_HINT.test(stripped)) {
    stripped = stripRedactedJsonAssignmentsForPrefix(stripped, CONNECTION_STRING_SECRET_PREFIX);
    stripped = stripRedactedJsonAssignmentsForPrefix(stripped, COMPLETE_ASSIGNED_SECRET_PREFIX);
  }
  return stripped
    .replace(RENDERED_REDACTED_ASSIGNMENT, "")
    .replace(RENDERED_REDACTION_PLACEHOLDER, "");
}

export function hasPairedUnderscores(value: string): boolean {
  const first = value.indexOf("_");
  return first !== -1 && value.indexOf("_", first + 1) !== -1;
}

/**
 * Single-line plain strings without Markdown punctuation, paired underscores,
 * list/break prefixes, edge whitespace, GFM autolink triggers, or REDACTED
 * placeholders parse to a single literal text node with no metadata or stripped
 * placeholders, so their rendered text equals the input already checked by
 * `nonMarkdownPolicyIsUnsafe`.
 */
export function mayRequireRendererMarkdownCheck(value: string): boolean {
  if (value.length === 0) return false;
  return (
    MARKDOWN_LINE_BREAK_TRIGGER.test(value) ||
    MARKDOWN_EDGE_WHITESPACE_TRIGGER.test(value) ||
    MARKDOWN_SYNTAX_TRIGGER.test(value) ||
    hasPairedUnderscores(value) ||
    MARKDOWN_BLOCK_PREFIX_TRIGGER.test(value) ||
    value.includes("@") ||
    value.includes("://") ||
    GFM_WWW_AUTOLINK_TRIGGER.test(value) ||
    REDACTED_MARKER_TRIGGER.test(value)
  );
}

function directPolicyIsUnsafe(value: string, includeEnvironment: boolean): boolean {
  const { compact, hadControls, spaced } = controlVariants(value);
  if (
    containsObfuscatedAssignmentKey(spaced) ||
    sanitizeVariant(spaced, includeEnvironment) !== spaced
  ) {
    return true;
  }
  return (
    hadControls &&
    (containsObfuscatedAssignmentKey(compact) ||
      sanitizeVariant(compact, includeEnvironment) !== compact)
  );
}

/**
 * True when `value` is pure printable ASCII (allowing `\n`) with no HTML
 * entities, percent escapes, backslashes, non-line controls, or internal
 * security markup triggers, so `controlVariants(value)` is provably identity.
 */
function isPlainAsciiWithoutSyntaxControls(value: string): boolean {
  for (let i = 0; i < value.length; i += 1) {
    const c = value.charCodeAt(i);
    if (c > 0x7f) return false;
    if (
      c === 38 || // &
      c === 37 || // %
      c === 92 || // \
      c === 42 || // *
      c === 96 || // `
      c === 13 ||
      // \r
      c <= 9 ||
      c === 11 ||
      c === 12 ||
      (c >= 14 && c <= 31) ||
      c === 127
    ) {
      return false;
    }
    if ((c === 95 || c === 126) && i + 1 < value.length && value.charCodeAt(i + 1) === c) {
      return false;
    }
  }
  return true;
}

interface Utf8ByteStream {
  alive: boolean;
  utf8Needed: number;
  utf8Lower: number;
  utf8Upper: number;
  hasNonAscii: boolean;
  bytes: Uint8Array;
  len: number;
}

interface Base64StreamState {
  utf8: Utf8ByteStream;
  bits: number;
  bitCount: number;
  dataLen: number;
  sawPad: boolean;
}

interface HexStreamState {
  utf8: Utf8ByteStream;
  pos: number;
  sawLeadingZero: boolean;
  hasPending: boolean;
  pending: number;
  dataChars: number;
}

interface Base32StreamState {
  utf8: Utf8ByteStream;
  bits: number;
  bitCount: number;
  dataLen: number;
  padLen: number;
}

function createUtf8ByteStream(): Utf8ByteStream {
  return {
    alive: true,
    utf8Needed: 0,
    utf8Lower: 0x80,
    utf8Upper: 0xbf,
    hasNonAscii: false,
    bytes: new Uint8Array(128),
    len: 0,
  };
}

function resetUtf8ByteStream(stream: Utf8ByteStream): void {
  stream.alive = true;
  stream.utf8Needed = 0;
  stream.utf8Lower = 0x80;
  stream.utf8Upper = 0xbf;
  stream.hasNonAscii = false;
  stream.len = 0;
  if (stream.bytes.length > UTF8_DECODE_CHUNK_SIZE) {
    stream.bytes = new Uint8Array(128);
  }
}

function pushUtf8StreamByte(stream: Utf8ByteStream, byte: number): boolean {
  if (stream.utf8Needed === 0) {
    if (byte >= 0x80) {
      stream.hasNonAscii = true;
      if (byte >= 0xc2 && byte <= 0xdf) {
        stream.utf8Needed = 1;
        stream.utf8Lower = 0x80;
        stream.utf8Upper = 0xbf;
      } else if (byte >= 0xe0 && byte <= 0xef) {
        stream.utf8Needed = 2;
        stream.utf8Lower = byte === 0xe0 ? 0xa0 : 0x80;
        stream.utf8Upper = byte === 0xed ? 0x9f : 0xbf;
      } else if (byte >= 0xf0 && byte <= 0xf4) {
        stream.utf8Needed = 3;
        stream.utf8Lower = byte === 0xf0 ? 0x90 : 0x80;
        stream.utf8Upper = byte === 0xf4 ? 0x8f : 0xbf;
      } else {
        stream.alive = false;
        return false;
      }
    }
  } else {
    if (byte < stream.utf8Lower || byte > stream.utf8Upper) {
      stream.alive = false;
      return false;
    }
    stream.utf8Lower = 0x80;
    stream.utf8Upper = 0xbf;
    stream.utf8Needed -= 1;
  }
  const len = stream.len;
  if (len >= stream.bytes.length) {
    const next = new Uint8Array(stream.bytes.length * 2);
    next.set(stream.bytes);
    stream.bytes = next;
  }
  stream.bytes[len] = byte;
  stream.len = len + 1;
  return true;
}

function feedBase64StreamRange(
  state: Base64StreamState,
  text: string,
  start: number,
  end: number,
): void {
  for (let i = start; i < end; i += 1) {
    const c = text.charCodeAt(i);
    if (c === 61) {
      state.sawPad = true;
      continue;
    }
    if (state.sawPad || c >= 128) {
      state.utf8.alive = false;
      return;
    }
    const digit = BASE64_DECODE_TABLE[c]!;
    if (digit < 0) {
      state.utf8.alive = false;
      return;
    }
    state.dataLen += 1;
    state.bits = (state.bits << 6) | digit;
    state.bitCount += 6;
    if (state.bitCount >= 8) {
      state.bitCount -= 8;
      const byte = (state.bits >>> state.bitCount) & 0xff;
      state.bits &= (1 << state.bitCount) - 1;
      if (!pushUtf8StreamByte(state.utf8, byte)) return;
    }
  }
}

function feedHexStreamRange(state: HexStreamState, text: string, start: number, end: number): void {
  for (let i = start; i < end; i += 1) {
    const c = text.charCodeAt(i);
    if (state.pos === 0 && c === 48) {
      state.sawLeadingZero = true;
      state.pending = 0;
      state.hasPending = true;
      state.dataChars = 1;
      state.pos = 1;
      continue;
    }
    if (state.pos === 1 && state.sawLeadingZero && (c === 120 || c === 88)) {
      state.hasPending = false;
      state.dataChars = 0;
      state.pos = 2;
      continue;
    }
    if (c >= 128) {
      state.utf8.alive = false;
      return;
    }
    const nibble = HEX_DECODE_TABLE[c]!;
    if (nibble < 0) {
      state.utf8.alive = false;
      return;
    }
    state.pos += 1;
    state.dataChars += 1;
    if (!state.hasPending) {
      state.pending = nibble;
      state.hasPending = true;
    } else {
      const byte = (state.pending << 4) | nibble;
      state.hasPending = false;
      if (!pushUtf8StreamByte(state.utf8, byte)) return;
    }
  }
}

function feedBase32StreamRange(
  state: Base32StreamState,
  text: string,
  start: number,
  end: number,
  table: Int8Array,
): void {
  for (let i = start; i < end; i += 1) {
    const c = text.charCodeAt(i);
    if (c === 61) {
      state.padLen += 1;
      continue;
    }
    if (state.padLen > 0 || c >= 128) {
      state.utf8.alive = false;
      return;
    }
    const digit = table[c]!;
    if (digit < 0) {
      state.utf8.alive = false;
      return;
    }
    state.dataLen += 1;
    state.bits = (state.bits << 5) | digit;
    state.bitCount += 5;
    if (state.bitCount >= 8) {
      state.bitCount -= 8;
      const byte = (state.bits >>> state.bitCount) & 0xff;
      state.bits &= (1 << state.bitCount) - 1;
      if (!pushUtf8StreamByte(state.utf8, byte)) return;
    }
  }
}

function tryEmitBase32Stream(state: Base32StreamState): string | undefined {
  if (!state.utf8.alive || state.utf8.len === 0 || state.utf8.utf8Needed !== 0) return undefined;
  const expectedPad = BASE32_EXPECTED_PADDING_TABLE[state.dataLen & 7]!;
  if (expectedPad < 0) return undefined;
  if (
    state.padLen > 0 &&
    (state.padLen !== expectedPad || ((state.dataLen + state.padLen) & 7) !== 0)
  ) {
    return undefined;
  }
  if (state.bitCount > 0 && state.bits !== 0) return undefined;
  return decodeValidatedUtf8ToString(state.utf8.bytes, state.utf8.len, state.utf8.hasNonAscii);
}

const wrappedB64State: Base64StreamState = {
  utf8: createUtf8ByteStream(),
  bits: 0,
  bitCount: 0,
  dataLen: 0,
  sawPad: false,
};
const wrappedHexState: HexStreamState = {
  utf8: createUtf8ByteStream(),
  pos: 0,
  sawLeadingZero: false,
  hasPending: false,
  pending: 0,
  dataChars: 0,
};
const wrappedB32StdState: Base32StreamState = {
  utf8: createUtf8ByteStream(),
  bits: 0,
  bitCount: 0,
  dataLen: 0,
  padLen: 0,
};
const wrappedB32HexState: Base32StreamState = {
  utf8: createUtf8ByteStream(),
  bits: 0,
  bitCount: 0,
  dataLen: 0,
  padLen: 0,
};
let wrappedChunkStarts = new Int32Array(64);
let wrappedChunkEnds = new Int32Array(64);
let wrappedChunkMarkers = new Uint8Array(64);

function ensureWrappedChunkCapacity(needed: number): void {
  if (needed <= wrappedChunkStarts.length) return;
  let nextCap = wrappedChunkStarts.length * 2;
  while (nextCap < needed) nextCap *= 2;
  const nextStarts = new Int32Array(nextCap);
  nextStarts.set(wrappedChunkStarts);
  wrappedChunkStarts = nextStarts;
  const nextEnds = new Int32Array(nextCap);
  nextEnds.set(wrappedChunkEnds);
  wrappedChunkEnds = nextEnds;
  const nextMarkers = new Uint8Array(nextCap);
  nextMarkers.set(wrappedChunkMarkers);
  wrappedChunkMarkers = nextMarkers;
}

function decodeWrappedEncodingPayloads(
  candidate: string,
  payloads: Array<string | undefined>,
): boolean {
  const len = candidate.length;
  if (len < 17) return false;
  let seenPayloads: Set<string> | undefined;
  let candidateCount = 0;
  let candidateCharacters = 0;
  let aliveSteps = 0;
  let exhausted = false;

  const pushUnique = (decoded: string): void => {
    if (decoded.length === 0) return;
    if (seenPayloads === undefined) seenPayloads = new Set<string>();
    if (!seenPayloads.has(decoded)) {
      seenPayloads.add(decoded);
      payloads.push(decoded);
    }
  };

  let cursor = 0;
  while (cursor < len) {
    // Advance to the start of a candidate encoding chunk [A-Za-z0-9+/_=-].
    const c0 = candidate.charCodeAt(cursor);
    if (c0 >= 128 || (CHAR_CLASS[c0]! & (CHAR_BIT_B64_DATA | CHAR_BIT_EQ)) === 0) {
      cursor += 1;
      continue;
    }

    // Collect a maximal sequence of 1..76-char encoding chunks separated only by [ \t\r\n]+.
    let chunkCount = 0;
    let totalChunkChars = 0;
    let anyMarker = false;

    while (cursor < len) {
      const chunkStart = cursor;
      let hasMarker = false;
      while (cursor < len) {
        const c = candidate.charCodeAt(cursor);
        if (c >= 128) break;
        const mask = CHAR_CLASS[c]!;
        if ((mask & (CHAR_BIT_B64_DATA | CHAR_BIT_EQ)) === 0) break;
        if ((mask & CHAR_BIT_MARKER) !== 0) hasMarker = true;
        cursor += 1;
      }
      const chunkLen = cursor - chunkStart;
      if (chunkLen === 0 || chunkLen > 76) {
        // A >76-char run cannot start or end a LINE_WRAPPED_BASE64_TOKEN match.
        break;
      }
      ensureWrappedChunkCapacity(chunkCount + 1);
      wrappedChunkStarts[chunkCount] = chunkStart;
      wrappedChunkEnds[chunkCount] = cursor;
      wrappedChunkMarkers[chunkCount] = hasMarker ? 1 : 0;
      chunkCount += 1;
      totalChunkChars += chunkLen;
      if (hasMarker) anyMarker = true;

      // Check whether one or more [ \t\r\n] characters immediately precede another valid chunk.
      const wsStart = cursor;
      while (cursor < len) {
        const wc = candidate.charCodeAt(cursor);
        if (wc >= 128 || (CHAR_CLASS[wc]! & CHAR_BIT_WRAPPED_WS) === 0) break;
        cursor += 1;
      }
      if (cursor === wsStart || cursor >= len) break;
      const nc = candidate.charCodeAt(cursor);
      if (nc >= 128 || (CHAR_CLASS[nc]! & (CHAR_BIT_B64_DATA | CHAR_BIT_EQ)) === 0) break;
    }

    if (chunkCount < 2) continue;
    if (!anyMarker) {
      if (totalChunkChars > MAX_WRAPPED_ENCODING_CHARACTERS) exhausted = true;
      continue;
    }

    // Prefixes from grep output and ordinary prose can frame both sides of an
    // encoded payload. Inspect every contiguous chunk range rather than a
    // bypassable fixed number of edge trims. Because Base64, Hex, Base32, and
    // Base32hex + strict UTF-8 are prefix-monotonic, any encoding whose prefix
    // already hits an invalid character or invalid UTF-8 byte cannot recover on
    // subsequent chunks and is pruned immediately.
    let remainingChars = totalChunkChars;
    for (let start = 0; start < chunkCount - 1; start += 1) {
      if (start > 0) {
        remainingChars -= wrappedChunkEnds[start - 1]! - wrappedChunkStarts[start - 1]!;
      }
      const firstStart = wrappedChunkStarts[start]!;
      const firstEnd = wrappedChunkEnds[start]!;

      resetUtf8ByteStream(wrappedB64State.utf8);
      wrappedB64State.bits = 0;
      wrappedB64State.bitCount = 0;
      wrappedB64State.dataLen = 0;
      wrappedB64State.sawPad = false;

      resetUtf8ByteStream(wrappedHexState.utf8);
      wrappedHexState.pos = 0;
      wrappedHexState.sawLeadingZero = false;
      wrappedHexState.hasPending = false;
      wrappedHexState.pending = 0;
      wrappedHexState.dataChars = 0;

      resetUtf8ByteStream(wrappedB32StdState.utf8);
      wrappedB32StdState.bits = 0;
      wrappedB32StdState.bitCount = 0;
      wrappedB32StdState.dataLen = 0;
      wrappedB32StdState.padLen = 0;

      resetUtf8ByteStream(wrappedB32HexState.utf8);
      wrappedB32HexState.bits = 0;
      wrappedB32HexState.bitCount = 0;
      wrappedB32HexState.dataLen = 0;
      wrappedB32HexState.padLen = 0;

      feedBase64StreamRange(wrappedB64State, candidate, firstStart, firstEnd);
      feedHexStreamRange(wrappedHexState, candidate, firstStart, firstEnd);
      feedBase32StreamRange(
        wrappedB32StdState,
        candidate,
        firstStart,
        firstEnd,
        BASE32_STD_DECODE_TABLE,
      );
      feedBase32StreamRange(
        wrappedB32HexState,
        candidate,
        firstStart,
        firstEnd,
        BASE32_HEX_DECODE_TABLE,
      );

      if (
        !wrappedB64State.utf8.alive &&
        !wrappedHexState.utf8.alive &&
        !wrappedB32StdState.utf8.alive &&
        !wrappedB32HexState.utf8.alive
      ) {
        if (remainingChars > MAX_WRAPPED_ENCODING_CHARACTERS) exhausted = true;
        continue;
      }

      let compactLen = firstEnd - firstStart;
      let hasMarker = wrappedChunkMarkers[start] === 1;
      for (let end = start + 1; end < chunkCount; end += 1) {
        const cStart = wrappedChunkStarts[end]!;
        const cEnd = wrappedChunkEnds[end]!;
        compactLen += cEnd - cStart;
        if (compactLen > MAX_WRAPPED_ENCODING_CHARACTERS) {
          exhausted = true;
          break;
        }
        if (wrappedChunkMarkers[end] === 1) hasMarker = true;

        if (wrappedB64State.utf8.alive) {
          feedBase64StreamRange(wrappedB64State, candidate, cStart, cEnd);
        }
        if (wrappedHexState.utf8.alive) {
          feedHexStreamRange(wrappedHexState, candidate, cStart, cEnd);
        }
        if (wrappedB32StdState.utf8.alive) {
          feedBase32StreamRange(
            wrappedB32StdState,
            candidate,
            cStart,
            cEnd,
            BASE32_STD_DECODE_TABLE,
          );
        }
        if (wrappedB32HexState.utf8.alive) {
          feedBase32StreamRange(
            wrappedB32HexState,
            candidate,
            cStart,
            cEnd,
            BASE32_HEX_DECODE_TABLE,
          );
        }

        if (
          !wrappedB64State.utf8.alive &&
          !wrappedHexState.utf8.alive &&
          !wrappedB32StdState.utf8.alive &&
          !wrappedB32HexState.utf8.alive
        ) {
          if (remainingChars > MAX_WRAPPED_ENCODING_CHARACTERS) exhausted = true;
          break;
        }
        // Bound total surviving inner-loop work even when chunks stay alive
        // without an encoding marker (for example, 40 KB of `A A ... A 2`).
        if (++aliveSteps > MAX_WRAPPED_ALIVE_STEPS) {
          return true;
        }
        // Whitespace-separated prose routinely looks like a Base32 payload
        // after its spaces are removed (for example, "and report back").
        // Require the minimum payload size plus an encoding marker before
        // exploring a candidate. Newline-wrapped and framed encodings still
        // pass this gate, while ordinary word sequences remain prose.
        if (compactLen < 16 || !hasMarker) continue;

        // Charge every surviving candidate (including padding-only or partial
        // decode attempts that do not emit a non-empty payload, such as 40 KB
        // of `= = =`) against the fail-closed work budgets.
        candidateCount += 1;
        candidateCharacters += compactLen;
        if (
          candidateCount > MAX_WRAPPED_ENCODING_CANDIDATES ||
          candidateCharacters > MAX_WRAPPED_CANDIDATE_CHARACTERS
        ) {
          return true;
        }

        if (
          wrappedB64State.utf8.alive &&
          wrappedB64State.utf8.len > 0 &&
          (wrappedB64State.dataLen & 3) !== 1 &&
          wrappedB64State.utf8.utf8Needed === 0
        ) {
          pushUnique(
            decodeValidatedUtf8ToString(
              wrappedB64State.utf8.bytes,
              wrappedB64State.utf8.len,
              wrappedB64State.utf8.hasNonAscii,
            ),
          );
        }
        if (
          wrappedHexState.utf8.alive &&
          wrappedHexState.utf8.len > 0 &&
          wrappedHexState.dataChars > 0 &&
          !wrappedHexState.hasPending &&
          wrappedHexState.utf8.utf8Needed === 0
        ) {
          pushUnique(
            decodeValidatedUtf8ToString(
              wrappedHexState.utf8.bytes,
              wrappedHexState.utf8.len,
              wrappedHexState.utf8.hasNonAscii,
            ),
          );
        }
        const b32StdDecoded = tryEmitBase32Stream(wrappedB32StdState);
        if (b32StdDecoded !== undefined) {
          pushUnique(b32StdDecoded);
        }
        const b32HexDecoded = tryEmitBase32Stream(wrappedB32HexState);
        if (b32HexDecoded !== undefined) {
          pushUnique(b32HexDecoded);
        }
      }
    }
  }
  return exhausted;
}

function scanSinglePassAsciiEncodedTokens(
  candidate: string,
  payloads: Array<string | undefined>,
): void {
  const len = candidate.length;
  // 1. Base64 tokens: (?<![A-Za-z0-9+/_-])[A-Za-z0-9+/_-]{8,}={0,2}(?![A-Za-z0-9+/_=-])
  let i = 0;
  while (i < len) {
    const c = candidate.charCodeAt(i);
    if (c >= 128 || (CHAR_CLASS[c]! & CHAR_BIT_B64_DATA) === 0) {
      i += 1;
      continue;
    }
    const start = i;
    while (i < len) {
      const nc = candidate.charCodeAt(i);
      if (nc >= 128 || (CHAR_CLASS[nc]! & CHAR_BIT_B64_DATA) === 0) break;
      i += 1;
    }
    const dataEnd = i;
    let padEnd = dataEnd;
    while (padEnd < len && candidate.charCodeAt(padEnd) === 61) padEnd += 1;
    const padLen = padEnd - dataEnd;
    const afterOk =
      padEnd === len ||
      candidate.charCodeAt(padEnd) >= 128 ||
      (CHAR_CLASS[candidate.charCodeAt(padEnd)]! & (CHAR_BIT_B64_DATA | CHAR_BIT_EQ)) === 0;
    if (dataEnd - start >= 8 && padLen <= 2 && afterOk) {
      const decoded = decodeBase64Range(candidate, start, dataEnd);
      if (decoded !== undefined && decoded.length > 0) payloads.push(decoded);
    }
    i = padEnd;
  }

  if (len < 16) return;

  // 2. Hex tokens: (?<![A-Za-z0-9])(?:0x)?[0-9a-f]{16,}(?![A-Za-z0-9])
  i = 0;
  while (i < len) {
    const c = candidate.charCodeAt(i);
    if (c >= 128 || (CHAR_CLASS[c]! & CHAR_BIT_ALNUM) === 0) {
      i += 1;
      continue;
    }
    const start = i;
    while (i < len) {
      const nc = candidate.charCodeAt(i);
      if (nc >= 128 || (CHAR_CLASS[nc]! & CHAR_BIT_ALNUM) === 0) break;
      i += 1;
    }
    if (i - start >= 16) {
      const hexStart =
        candidate.charCodeAt(start) === 48 &&
        (candidate.charCodeAt(start + 1) === 120 || candidate.charCodeAt(start + 1) === 88)
          ? start + 2
          : start;
      if (i - hexStart >= 16 && ((i - hexStart) & 1) === 0) {
        let allHex = true;
        for (let k = hexStart; k < i; k += 1) {
          if ((CHAR_CLASS[candidate.charCodeAt(k)]! & CHAR_BIT_HEX) === 0) {
            allHex = false;
            break;
          }
        }
        if (allHex) {
          const decoded = decodeHexRange(candidate, hexStart, i);
          if (decoded !== undefined && decoded.length > 0) payloads.push(decoded);
        }
      }
    }
  }

  // 3. Base32 & Base32hex tokens (pure ASCII path)
  const scanBase32 = (bit: number, table: Int8Array): void => {
    let idx = 0;
    while (idx < len) {
      const c = candidate.charCodeAt(idx);
      if (c >= 128 || (CHAR_CLASS[c]! & bit) === 0) {
        idx += 1;
        continue;
      }
      const prevBad =
        idx > 0 &&
        candidate.charCodeAt(idx - 1) < 128 &&
        (CHAR_CLASS[candidate.charCodeAt(idx - 1)]! & (bit | CHAR_BIT_EQ)) !== 0;
      const start = idx;
      while (idx < len) {
        const nc = candidate.charCodeAt(idx);
        if (nc >= 128 || (CHAR_CLASS[nc]! & bit) === 0) break;
        idx += 1;
      }
      const dataEnd = idx;
      let padEnd = dataEnd;
      while (padEnd < len && candidate.charCodeAt(padEnd) === 61) padEnd += 1;
      const padLen = padEnd - dataEnd;
      const afterOk =
        padEnd === len ||
        candidate.charCodeAt(padEnd) >= 128 ||
        (CHAR_CLASS[candidate.charCodeAt(padEnd)]! & (bit | CHAR_BIT_EQ)) === 0;
      if (!prevBad && dataEnd - start >= 16 && padLen <= 6 && afterOk) {
        const decoded = decodeBase32RangeAscii(candidate, start, dataEnd, padEnd, table);
        if (decoded !== undefined && decoded.length > 0) payloads.push(decoded);
      }
      idx = padEnd;
    }
  };
  scanBase32(CHAR_BIT_B32_STD, BASE32_STD_DECODE_TABLE);
  scanBase32(CHAR_BIT_B32_HEX, BASE32_HEX_DECODE_TABLE);
}

function decodedEncodingPayloads(candidate: string): {
  exhausted: boolean;
  payloads: string[];
} {
  const escapeLayer = candidate.includes("\\") ? decodeJavaScriptEscapeLayer(candidate) : undefined;
  const payloads: Array<string | undefined> = [];
  if (escapeLayer?.value) payloads.push(escapeLayer.value);

  if (candidate.length >= 8) {
    if (!hasNonAscii(candidate)) {
      scanSinglePassAsciiEncodedTokens(candidate, payloads);
    } else {
      // Base64 regex is strictly ASCII-only, so range scanner is exact even with non-ASCII present.
      let i = 0;
      const len = candidate.length;
      while (i < len) {
        const c = candidate.charCodeAt(i);
        if (c >= 128 || (CHAR_CLASS[c]! & CHAR_BIT_B64_DATA) === 0) {
          i += 1;
          continue;
        }
        const start = i;
        while (i < len) {
          const nc = candidate.charCodeAt(i);
          if (nc >= 128 || (CHAR_CLASS[nc]! & CHAR_BIT_B64_DATA) === 0) break;
          i += 1;
        }
        const dataEnd = i;
        let padEnd = dataEnd;
        while (padEnd < len && candidate.charCodeAt(padEnd) === 61) padEnd += 1;
        const padLen = padEnd - dataEnd;
        const afterOk =
          padEnd === len ||
          candidate.charCodeAt(padEnd) >= 128 ||
          (CHAR_CLASS[candidate.charCodeAt(padEnd)]! & (CHAR_BIT_B64_DATA | CHAR_BIT_EQ)) === 0;
        if (dataEnd - start >= 8 && padLen <= 2 && afterOk) {
          const decoded = decodeBase64Range(candidate, start, dataEnd);
          if (decoded !== undefined && decoded.length > 0) payloads.push(decoded);
        }
        i = padEnd;
      }
      if (candidate.length >= 16) {
        for (const [token] of candidate.matchAll(HEX_TOKEN)) {
          payloads.push(decodeHexToken(token));
        }
        for (const [token] of candidate.matchAll(BASE32_TOKEN)) {
          payloads.push(decodeBase32Token(token, BASE32_STD_ALPHABET));
        }
        for (const [token] of candidate.matchAll(BASE32HEX_TOKEN)) {
          payloads.push(decodeBase32Token(token, BASE32_HEX_ALPHABET));
        }
      }
    }
  }
  let exhausted = decodeWrappedEncodingPayloads(candidate, payloads);
  if (escapeLayer?.decodedControl) {
    payloads.push(
      Array.from(escapeLayer.value)
        .filter((character) => !isControl(character))
        .join(""),
    );
  }
  if (candidate.includes("%") && WRAPPED_ENCODING_WHITESPACE.test(candidate)) {
    for (const [token] of candidate.matchAll(WHITESPACE_SEPARATED_PERCENT)) {
      const decoded = decodePercentLayers(token.replace(/[ \t\r\n]+/gu, ""));
      exhausted ||= decoded.exhausted;
      if (decoded.value !== token) payloads.push(decoded.value);
    }
  }
  return {
    exhausted,
    payloads: payloads.filter(
      (decoded): decoded is string => decoded !== undefined && decoded.length > 0,
    ),
  };
}

function encodedPayloadIsUnsafe(
  value: string,
  policyIsUnsafe: (candidate: string) => boolean,
): boolean {
  const worklist = [{ depth: 0, value }];
  const seen = new Set([value]);
  let decodedCharacters = 0;
  let steps = 0;
  while (worklist.length > 0) {
    const candidate = worklist.pop()!;
    const decoded = decodedEncodingPayloads(candidate.value);
    if (decoded.exhausted) return true;
    const { payloads } = decoded;
    if (candidate.depth >= MAX_ENCODING_DEPTH && payloads.length > 0) return true;
    for (const decoded of payloads) {
      steps += 1;
      decodedCharacters += decoded.length;
      if (steps > MAX_ENCODING_STEPS || decodedCharacters > MAX_DECODED_CHARACTERS) return true;
      const normalized = decoded.replace(DEFAULT_IGNORABLE_CHARACTER, "").normalize("NFKC");
      const percentDecoded = decodePercentLayers(normalized);
      if (
        percentDecoded.exhausted ||
        policyIsUnsafe(normalized) ||
        (percentDecoded.value !== normalized && policyIsUnsafe(percentDecoded.value))
      ) {
        return true;
      }
      for (const next of [normalized, percentDecoded.value]) {
        if (seen.has(next)) continue;
        seen.add(next);
        worklist.push({ depth: candidate.depth + 1, value: next });
      }
    }
  }
  return false;
}

export function nonMarkdownPolicyIsUnsafe(value: string, includeEnvironment: boolean): boolean {
  const policyIsUnsafe = (candidate: string) => directPolicyIsUnsafe(candidate, includeEnvironment);
  if (policyIsUnsafe(value)) return true;
  const percentDecoded = decodePercentLayers(value);
  if (percentDecoded.exhausted) return true;
  if (percentDecoded.value !== value && policyIsUnsafe(percentDecoded.value)) {
    return true;
  }
  return (
    encodedPayloadIsUnsafe(value, policyIsUnsafe) ||
    (percentDecoded.value !== value && encodedPayloadIsUnsafe(percentDecoded.value, policyIsUnsafe))
  );
}

/**
 * Equivalent to `nonMarkdownPolicyIsUnsafe(safe, includeEnvironment)`, skipping
 * the redundant third `controlVariants` + `sanitizeVariant` pass when the
 * caller already proved `sanitizeVariant(safe, includeEnvironment) === safe`
 * and `safe` is pure printable ASCII without syntax/control escapes.
 */
export function nonMarkdownPolicyIsUnsafeForSettled(
  safe: string,
  includeEnvironment: boolean,
  alreadyFixedPoint: boolean,
): boolean {
  if (!alreadyFixedPoint || !isPlainAsciiWithoutSyntaxControls(safe)) {
    return nonMarkdownPolicyIsUnsafe(safe, includeEnvironment);
  }
  if (containsObfuscatedAssignmentKeyAscii(safe)) return true;
  const policyIsUnsafe = (candidate: string) => directPolicyIsUnsafe(candidate, includeEnvironment);
  return encodedPayloadIsUnsafe(safe, policyIsUnsafe);
}

/**
 * Reject raw or reversibly encoded credentials at model-facing file boundaries
 * without treating ordinary absolute paths as credential material.
 */
export function containsHighConfidenceSecretIncludingEncodingsCore(value: string): boolean {
  if (directCredentialPolicyIsUnsafe(value)) return true;
  const decodedPolicyIsUnsafe = (candidate: string) => directPolicyIsUnsafe(candidate, false);
  const percentDecoded = decodePercentLayers(value);
  if (percentDecoded.exhausted) return true;
  if (percentDecoded.value !== value && decodedPolicyIsUnsafe(percentDecoded.value)) {
    return true;
  }
  return (
    encodedPayloadIsUnsafe(value, decodedPolicyIsUnsafe) ||
    (percentDecoded.value !== value &&
      encodedPayloadIsUnsafe(percentDecoded.value, decodedPolicyIsUnsafe))
  );
}

export interface BoundaryTextSafety {
  readonly plainAsciiNoPayloads: boolean;
  readonly selfUnsafe: boolean;
  readonly startsWithEncodingOrWs: boolean;
  readonly endsWithEncodingOrWs: boolean;
  readonly startsWithMarkupRepeat: boolean;
  readonly endsWithMarkupRepeat: boolean;
}

/**
 * Pre-classify a line or report tail once for cross-report boundary scanning.
 * When two neighbors are both `plainAsciiNoPayloads` and cannot join across an
 * encoding/whitespace or repeated-markup boundary, `encodedPayloadIsUnsafe(a + b)`
 * is provably false and only `directCredentialPolicyIsUnsafePlainAscii(a + b)`
 * needs to run.
 */
export function inspectBoundaryTextSafety(value: string): BoundaryTextSafety {
  const len = value.length;
  const first = len > 0 ? value.charCodeAt(0) : -1;
  const last = len > 0 ? value.charCodeAt(len - 1) : -1;
  const encodingOrWsMask = CHAR_BIT_B64_DATA | CHAR_BIT_EQ | CHAR_BIT_WRAPPED_WS;
  const startsWithEncodingOrWs =
    first >= 0 && first < 128 && (CHAR_CLASS[first]! & encodingOrWsMask) !== 0;
  const endsWithEncodingOrWs =
    last >= 0 && last < 128 && (CHAR_CLASS[last]! & encodingOrWsMask) !== 0;
  const startsWithMarkupRepeat = first === 95 || first === 126;
  const endsWithMarkupRepeat = last === 95 || last === 126;

  if (!isPlainAsciiWithoutSyntaxControls(value)) {
    return {
      plainAsciiNoPayloads: false,
      selfUnsafe: containsHighConfidenceSecretIncludingEncodingsCore(value),
      startsWithEncodingOrWs,
      endsWithEncodingOrWs,
      startsWithMarkupRepeat,
      endsWithMarkupRepeat,
    };
  }
  if (containsObfuscatedAssignmentKeyAscii(value) || sanitizeCredentialText(value) !== value) {
    return {
      plainAsciiNoPayloads: false,
      selfUnsafe: true,
      startsWithEncodingOrWs,
      endsWithEncodingOrWs,
      startsWithMarkupRepeat,
      endsWithMarkupRepeat,
    };
  }
  const decoded = decodedEncodingPayloads(value);
  if (decoded.exhausted) {
    return {
      plainAsciiNoPayloads: false,
      selfUnsafe: true,
      startsWithEncodingOrWs,
      endsWithEncodingOrWs,
      startsWithMarkupRepeat,
      endsWithMarkupRepeat,
    };
  }
  if (decoded.payloads.length === 0) {
    return {
      plainAsciiNoPayloads: true,
      selfUnsafe: false,
      startsWithEncodingOrWs,
      endsWithEncodingOrWs,
      startsWithMarkupRepeat,
      endsWithMarkupRepeat,
    };
  }
  return {
    plainAsciiNoPayloads: false,
    selfUnsafe: encodedPayloadIsUnsafe(value, (candidate) =>
      directPolicyIsUnsafe(candidate, false),
    ),
    startsWithEncodingOrWs,
    endsWithEncodingOrWs,
    startsWithMarkupRepeat,
    endsWithMarkupRepeat,
  };
}

/**
 * Direct credential policy check for a string already proven to be plain
 * printable ASCII without syntax/control escapes.
 */
export function directCredentialPolicyIsUnsafePlainAscii(value: string): boolean {
  return containsObfuscatedAssignmentKeyAscii(value) || sanitizeCredentialText(value) !== value;
}

export interface SubagentTextSanitization {
  text: string;
  /** True only when the privacy policy generated a replacement. */
  privacyReplacement: boolean;
}

/** Passes of the plain filter before its output must be stable. */
const MAX_SANITIZE_PASSES = 3;

/**
 * Re-run the plain filter until its output stops changing, so one redaction
 * that exposes another (for example a credential assignment that now owns an
 * environment placeholder) settles instead of hiding the whole text.
 */
export function settledSanitizeVariant(value: string, includeEnvironment: boolean): string {
  let safe = sanitizeVariant(value, includeEnvironment);
  if (safe === value) return safe;
  for (let pass = 1; pass < MAX_SANITIZE_PASSES; pass += 1) {
    const next = sanitizeVariant(safe, includeEnvironment);
    if (next === safe) break;
    safe = next;
  }
  return safe;
}
