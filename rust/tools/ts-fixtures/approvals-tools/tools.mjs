// Schema golden for the parent workspace tools: name, label, description and
// parameters exactly as JSON.stringify writes them (the bytes the model sees).
// `--ts-root <checkout> --ts-commit <sha>` reads another checkout, such as one of `main`.
// Local only: builds the tools over an empty temp folder, runs nothing, no network.

import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { tsRoot } from "../lib/preflight.mjs";
import { writeFixture } from "../lib/fixture.mjs";

const ts = tsRoot();
const { buildCodingTools } = await import(join(ts, "main/services/coding-tools.ts"));

const script = fileURLToPath(import.meta.url);
const RUST_TOOLS = ["read_file", "list_dir", "glob", "grep", "edit_file", "write_file", "run_command"];
const root = mkdtempSync(join(tmpdir(), "aiden-tool-schemas-"));
try {
  const tools = buildCodingTools(root);
  const descriptors = RUST_TOOLS.map((name) => {
    const tool = tools.find((candidate) => candidate.name === name);
    if (!tool) throw new Error(`buildCodingTools no longer offers ${name}`);
    // Round-trip drops TypeBox's symbol keys, as the provider request does.
    return JSON.parse(JSON.stringify({ name: tool.name, label: tool.label, description: tool.description, parameters: tool.parameters }));
  });
  console.log(writeFixture("approvals-tools", "tools/coding-tools.json", script, { order: tools.map((tool) => tool.name), tools: descriptors }));
} finally {
  rmSync(root, { recursive: true, force: true });
}
