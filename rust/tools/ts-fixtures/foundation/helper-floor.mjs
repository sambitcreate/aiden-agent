// What main's filters for the text of helpers (sanitizeSubagentText, sanitizeSubagentSnapshotText) return for
// generated texts: a name, a layout and a value, and random joins of them with Markdown, code fences, quotes and
// nested JSON. rust/crates/aiden-subagents/src/masking/main_filter.rs has to return the same, and no filter of the Rust app
// may show a value that main hides. All credentials are invented.
//
// Read-only over the other checkout; writes rust/parity/fixtures/foundation/helper-floor.json.
//
// Run from the repository root:
//   node --import tsx rust/tools/ts-fixtures/foundation/helper-floor.mjs --ts-root <checkout> --ts-commit f50cd3847e

import { join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { writeFixture } from "../lib/fixture.mjs";
import { repoRoot } from "../lib/preflight.mjs";

const flag = process.argv.indexOf("--ts-root");
const tsRoot = flag === -1 ? repoRoot : resolve(process.argv[flag + 1]);
const { sanitizeSubagentSnapshotText, sanitizeSubagentText } = await import(
  pathToFileURL(join(tsRoot, "renderer/shared/subagent-safe-text.ts")).href
);

const token = "q7Zp0xW3vN8mT2";
const word = "hunter2sommer";
const phrase = "legal winner thank year wave sausage worth useful legal winner thank yellow";
const values = [token, word, phrase, "a1b2-q7Zp c3d4-xW3v e5f6-8mT2", "482913", "0x4c0883a69102937d6231471b5dbb6204"];

const texts = [];
const labels = [
  "Password", "API key", "token", "DB_PASSWORD", "dbPassword", "mnemonic", "MNEMONIC", "Seed phrase", "Recovery phrase",
  "Recovery codes", "recovery_codes", "Backup codes", "OTP", "PIN", "private_key", "STORAGE_KEY", "service_role_key", "anon_key",
];
const layouts = [
  "N: V", "N=V", "N = \"V\"", "\"N\": \"V\"", "{\"N\":\"V\"}", "{\\\"N\\\":\\\"V\\\"}", "`N`: V", "const N = \"V\";", "**N:** V", "**N**: V",
  "N:\nV", "N:\n\nV", "N:\n\n```\nV\n```", "N:\n- V\n- V", "N:\n\n- V\n- V", "N:\n  V\n  V\nx: 1", "**N:**\nV", "**N:**\n\nV",
  "**N:**\n\n`V`", "**N:**\r\n\r\nV", "**N**:\n\n```\nV\n```", "- **N:**\n  V", "1. **N:**\n   V", "### **N:**\n\nV", "> **N:**\n> V",
  "*N:*\n\nV", "`N:`\n\nV", "Done.\n\n**N:**\n\nV\n\nAll tests pass.", "{\"stdout\":\"N:\\n  V\\n  V\\nx: 1\"}",
  "{\"yaml\":\"N: |\\n  V\\n  V\\nuser: bob\"}",
];
labels.forEach((label, i) => layouts.forEach((layout, j) => {
  const value = values[(i + j) % values.length];
  texts.push(layout.replaceAll("N", label).replaceAll("V", () => value));
}));
// Every layout with a word that nothing but its name makes a secret, and with a value of many words.
for (const [label, value] of [["Password", word], ["token", word], ["mnemonic", phrase], ["OTP", values[3]], ["dbPassword", phrase]]) {
  for (const layout of layouts) texts.push(layout.replaceAll("N", label).replaceAll("V", value));
}
for (const head of ["[default]\n", "[profile dev]\n", ""]) {
  for (const tail of ["", "\nregion = eu-west-1\n"]) {
    let text = `${head}aws_access_key_id = AKIAIOSFODNN7EXAMPLE\naws_secret_access_key = ${token}${tail}`;
    for (let depth = 1; depth <= 4; depth += 1) {
      text = JSON.stringify({ stdout: text });
      texts.push(text, text.slice(0, -2 * depth), `The tool returned ${text}`);
    }
  }
}

// mulberry32: the same texts in every run.
let state = 0x5bd1e995;
function random() {
  state = (state + 0x6d2b79f5) | 0;
  let next = Math.imul(state ^ (state >>> 15), 1 | state);
  next = (next + Math.imul(next ^ (next >>> 7), 61 | next)) ^ next;
  return ((next ^ (next >>> 14)) >>> 0) / 4294967296;
}
const pick = (list) => list[Math.floor(random() * list.length)];
const names = [...labels, "secret", "cookie", "Authorization", "client-secret", "DATABASE_URL", "Status", "NOTE", "user", "x"];
const marks = ["**", "*", "_", "__", "`", "~~", "", "", "", "", "", "\"", "'"];
const separators = [":", ":", " :", " = ", "=", ": ", " => ", ": |", ": >-", ":=", "\uff1a"];
const gaps = ["", " ", "\n", "\n\n", "\n  ", "\n- ", "\r\n", "\n```\n", "\n\n  "];
const joins = ["\n", "\n", "\n\n", "\n  ", "\r\n", " ", "\\n", "\\\\n", "\n- ", "\n> ", "\n```\n", "\n    ", "\t", " \n", "", ", "];
const others = [
  "The build passed.", "It printed this:", "Use it to sign in", "see /Users/bob/x.txt", "src/main.rs:12", "https://example.com/a?b=c",
  "\u00fcber", "- done", "## Title", "| a | b |", "> quote", "&nbsp;", "`code`", "**bold**", "_x_", "", "aGVsbG8gd29ybGQgdGhpcw==",
  "%70%61ss", "[link](https://e.com/x)", "[default]", "aws_access_key_id = AKIAIOSFODNN7EXAMPLE", "<b>hi</b>", "$5 and $6",
  "a = b", "x: 1", "---", "***", "[a]: https://e.com 't'", "www.example.com/x", "![i](x.png)", "\u0430pi", "\u001b[1m", "\t",
];
function part() {
  const kind = random();
  if (kind > 0.65) return pick(others);
  if (kind > 0.55) return pick(values);
  const [mark, name, separator, gap] = [pick(marks), pick(names), pick(separators), pick(gaps)];
  const quote = random();
  let value = pick(values);
  if (quote < 0.2) value = `"${value}"`;
  else if (quote < 0.35) value = `\`${value}\``;
  else if (quote < 0.45) value = `\`\`\`\n${value}\n\`\`\``;
  return pick([`${mark}${name}${separator}${mark}`, `${mark}${name}${mark}${separator}`]) + gap + value;
}
for (let count = 0; count < 1300; count += 1) {
  let text = part();
  for (let more = pick([0, 1, 1, 2, 2, 3]); more > 0; more -= 1) text += pick(joins) + part();
  for (let depth = pick([0, 0, 0, 0, 1, 2, 3]); depth > 0; depth -= 1) text = JSON.stringify({ [pick(["stdout", "body"])]: text });
  texts.push(text);
}

const rows = [...new Set(texts)].map((text) => {
  const row = { text };
  const [report, snapshot] = [sanitizeSubagentText(text), sanitizeSubagentSnapshotText(text)];
  // A filter that changes nothing is left out.
  if (report !== text) row.report = report;
  if (snapshot !== text) row.snapshot = snapshot;
  return row;
});
console.log(writeFixture("foundation", "helper-floor.json", fileURLToPath(import.meta.url), { values, rows }), rows.length);
