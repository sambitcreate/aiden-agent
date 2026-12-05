// Checks that the TS loader reads Rust-written tool-approval-rules.json files
// unchanged: each file must survive normalizeToolApprovalRulesDocument and
// JSON.stringify(…, null, 2) byte for byte, Bot receipts included.
//
// Usage: node --import tsx rust/tools/ts-fixtures/approvals-tools/rules-loader.mjs [file...]
// With no arguments it checks every `file` in rules/scenario.json and the
// Rust-written rules/rust-written/*.json files, when present. Local only.

import { existsSync, readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { preflight, repoRoot } from "../lib/preflight.mjs";

preflight();

const { normalizeToolApprovalRulesDocument } = await import("../../../../main/services/tool-approval-rules.ts");
const fixtures = join(repoRoot, "rust", "parity", "fixtures", "approvals-tools", "rules");

const texts = [];
for (const file of process.argv.slice(2)) texts.push([file, readFileSync(file, "utf8")]);
if (texts.length === 0) {
  const scenario = JSON.parse(readFileSync(join(fixtures, "scenario.json"), "utf8"));
  for (const step of scenario.steps) texts.push([`scenario: ${step.label}`, step.file]);
  const written = join(fixtures, "rust-written");
  if (existsSync(written)) {
    for (const name of readdirSync(written).filter((n) => n.endsWith(".json")).sort()) {
      texts.push([`rust-written/${name}`, readFileSync(join(written, name), "utf8")]);
    }
  }
}

let failed = 0;
for (const [name, text] of texts) {
  const reread = `${JSON.stringify(normalizeToolApprovalRulesDocument(JSON.parse(text)), null, 2)}\n`;
  if (reread === text) {
    console.log(`ok   ${name}`);
  } else {
    failed += 1;
    console.log(`DIFF ${name}`);
  }
}
if (failed) {
  console.error(`${failed} of ${texts.length} rules files changed on a TS read`);
  process.exit(1);
}
console.log(`${texts.length} rules files read back unchanged`);
