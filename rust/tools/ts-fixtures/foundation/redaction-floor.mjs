// What main's four redactors return for a few hundred texts: the floor below which no redactor of the Rust app
// may go (rust/crates/aiden-shared/src/credential/floor.rs). The texts are the forms of the masking reviews
// (rust/crates/aiden-shared/tests/parity/credential_table.rs): every string in that file that is no id, and
// names crossed with values. All credentials in them are invented.
//
// The branch's own TypeScript is older than the rules that were ported, so the sources come from another
// checkout. Read-only over it; writes rust/parity/fixtures/foundation/redaction-floor.json.
//
// Run from the repository root:
//   node --import tsx rust/tools/ts-fixtures/foundation/redaction-floor.mjs --ts-root <checkout> --ts-commit f50cd3847e

import { readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { repoRoot } from "../lib/preflight.mjs";
import { writeFixture } from "../lib/fixture.mjs";

const flag = process.argv.indexOf("--ts-root");
const tsRoot = flag === -1 ? repoRoot : resolve(process.argv[flag + 1]);
const load = (path) => import(pathToFileURL(join(tsRoot, path)).href);
const { redactText } = await load("main/shared/redaction.ts");
const { redactCommandOutputLine } = await load("main/shared/command-output-redaction.ts");
const { createStderrDiagnosticFramer } = await load("main/shared/stderr-diagnostics.ts");
const {
  sanitizeCredentialText,
  sanitizeSubagentSnapshotText,
  sanitizeSubagentText,
  redactMultilineCredentialBlocks,
} = await load("renderer/shared/subagent-safe-text.ts");

const ESCAPE = /\\(?:\n\s*|u\{([0-9a-f]+)\}|x([0-9a-f]{2})|([^]))/giu;
const ESCAPED = { n: "\n", r: "\r", t: "\t", 0: "\0" };

/** The strings of the Rust table, without its ids and single words. */
function tableTexts() {
  const path = join(repoRoot, "rust/crates/aiden-shared/tests/parity/credential_table.rs");
  const code = readFileSync(path, "utf8").replaceAll(/^\s*\/\/.*$/gmu, "");
  return [...code.matchAll(/"((?:\\[^]|[^"\\])*)"/gu)]
    .map(([, literal]) =>
      literal.replaceAll(ESCAPE, (_, wide, byte, char) => {
        if (wide ?? byte) return String.fromCodePoint(Number.parseInt(wide ?? byte, 16));
        return char === undefined ? "" : (ESCAPED[char] ?? char);
      }),
    )
    .filter((text) => text.length > 32 || /^-|[^\w.-]/u.test(text));
}

const names = [
  "password", "secret", "api_key", "token", "next_page_token", "session", "DB_PASSWORD", "Authorization", "cookie",
  "connection string", "public_token", "aws-secret-access-key", "a\u00b7b\u2013private\u2003token", "_token", "sessionId",
  "**password**", "`api key`", "\"client_secret\"", "\\\"password\\\"", "x-database-url",
];
const separators = [": ", "=", ":", " = ", " :\t", "\u00a0:\n  "];
const values = [
  "q7Zp0xW3vN8", "{q7Zp0xW3vN8: bad", "[S: bad", "Bearer q7Zp0<xW3vN8", "[q7Zp0]xW3vN8]", "[a]b]", "not set ", "`q7Zp0` x",
  "\"korrekt \\\" pferd9\", port: 1", "'a\\\nb' c", "\"a\nb\" c", "\"open; next", "a,b;c&d", "a&b=c", "bearer: q7Zp0 x", "Basic=Ym9iOng=",
  "BASIC  \u2003abc rest", "Bearer", "process.env.X;", "getSession(id)", "role-based", "currentUserSession, ", "|\n  a\n\n  b\nc: d",
  ">-\nno text", "***q7", "[REDACTED]", "[Withheld] x", "[]", "", "\\\"q7Zp0 xW3\\\" y", "https://bob:q7@h/x?token=1&page=2", "\u017fk-q7",
];
const places = ["", "error: ", "  ", "a_", "x", "?", "&", "\u017f", "- "];
const forms = [];
names.forEach((name, i) => values.forEach((value, j) => forms.push(`${places[(i + 2 * j) % places.length]}${name}${separators[(i + j) % separators.length]}${value}`)));
names.forEach((name, i) => values.forEach((value, j) => {
  if ((i + j) % 4 === 0) forms.push(`${name}=${value} ${names[(i + 7) % names.length]}: ${values[(j + 5) % values.length]}\nhost: a`);
}));
forms.push(
  "https://user:pa@ss@h/x", "1a+b://x@h", "9://u@h a://u@h", "http://a@http://b:c@d", "?code=1&state=2&auth=a\"b", "aBearer Bearer q7Zp0xW3",
  "Bearer abc Basic abc", "Bearer **q7Zp0** _x_", "Basic __Ym9i__==", "xsk-abcdefghijkl sk-abcdefghijklmnop", "ghp_abcdefghijklmnopqrstuvwxyz0123",
  "AKIAABCDEFGHIJKLMNOP.", "ya29.abcd 1//abcdefghijklmnopqrstuv", "eyJhbGciOiJI.eyJzdWIiOiIx.abcdefgh", "[token: x]]] [REDACTED]]]",
  "-----BEGIN PRIVATE KEY-----\nabc", "a -----BEGIN X PRIVATE KEY-----abc-----END PRIVATE KEY----- b", "PuTTY-User-Key-File-3: is new\nhost: a",
  "{\n  \"password\": \"a b\",\n  \"n\": [1,\n2]\n}\nend", "Error: failed {\n  token: 'a}',\n}\nend", "\u001b[31mpassword:\u001b[0m x",
  "{\"password\": \"[REDACTED]\", \"a\": 1}", "{\"token\": {\"a\": \"[REDACTED]\"}} rest", "session: load(a).b session: user.session x",
);
// Names that only the filter of saved helper text knows, also in JSON inside a string.
const savedNames = ["STORAGE_KEY", "anon_key", "otp", "publishable_key", "recovery_codes", "wallet_key", "private_key", "botToken"];
const savedForms = [
  (name, value) => `body: {\"${name}\":\"${value}\"}`, (name, value) => `body: {\"${name}\": \"${value} (cut)`,
  (name, value) => `{"a":"${name}:\n  ${value}\nuser: bob"}`, (name, value) => `{"a":"${name}: |\n  ${value}\nuser: bob"}`,
  (name, value) => `\\\"${name}\\\":\\\"${value}\\\"`, (name, value) => `{\"${name}\":[\"${value}\"]}`,
  (name, value) => `\`${name}\`: ${value}`, (name, value) => `\`${name}\`: ${value}`, (name, value) => `${name}\: ${value}`,
];
for (const name of savedNames) for (const form of savedForms) forms.push(form(name, "q7Zp0-xW3vN"), form(name, "pferd9"));

const seen = new Set();
const rows = [];
for (const text of [...tableTexts(), ...forms]) {
  if (seen.has(text)) continue;
  seen.add(text);
  const records = [];
  const framer = createStderrDiagnosticFramer({ onRecord: (record) => records.push(record) });
  framer.push(text);
  framer.flush();
  const shown = {
    diagnostic: redactText(text, { placeholder: "[redacted]", preserveAuthScheme: true }),
    command: text.split("\n").map((line) => redactCommandOutputLine(line)).join("\n"),
    stderr: records.join("\n"),
    helper: sanitizeCredentialText(text),
    report: sanitizeSubagentText(text),
    snapshot: sanitizeSubagentSnapshotText(text),
    blocks: redactMultilineCredentialBlocks(text),
  };
  // A redactor that changes nothing is left out.
  rows.push({ text, ...Object.fromEntries(Object.entries(shown).filter(([, value]) => value !== text)) });
}
console.log(writeFixture("foundation", "redaction-floor.json", fileURLToPath(import.meta.url), { rows }), rows.length);
