// The parent's workspace tools in the three declaration goldens, taken from one checkout without
// building every other tool: `buildCodingTools` for `tool-schemas/declarations.json` (its
// `workspace` variant) and `approvals-tools/tools/coding-tools.json`, `buildBotFileTools` for
// `tool-schemas/bot-file-tools.json`, `buildSubagentCodingTools` for the helpers' `read_file`. The
// helpers' other tools stay as they are.
//
// The schemas depend on typebox alone, so only it must match the checkout's package-lock.json.
// Run with `--ts-root <checkout> --ts-commit <sha>`. Nothing is executed: no network, no files
// outside a new temp folder.

import { mkdirSync, mkdtempSync, realpathSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { tsRootFor } from "../lib/preflight.mjs";
import { updateFixture } from "../lib/fixture.mjs";

const script = fileURLToPath(import.meta.url);
const ts = tsRootFor(["typebox", "tsx"]);
const load = (path) => import(join(ts, "main/services", path));
const { buildCodingTools, buildSubagentCodingTools } = await load("coding-tools.ts");
const { buildBotFileTools } = await load("bot-file-tool-router.ts");

// The JSON round trip drops TypeBox's symbol keys, as a request does.
const declaration = ({ name, label, description, parameters }) =>
  JSON.parse(JSON.stringify({ name, label, description, parameters }));
const HELPER_VARIANTS = ["helper", "implementer"];

const home = realpathSync(mkdtempSync(join(tmpdir(), "aiden-coding-tool-declarations-")));
try {
  const tools = buildCodingTools(home).map(declaration);
  const written = [
    updateFixture("approvals-tools", "tools/coding-tools.json", script, "tools", (golden) => {
      golden.order = tools.map((tool) => tool.name);
      golden.tools = golden.tools.map((old) => {
        const tool = tools.find((candidate) => candidate.name === old.name);
        if (!tool) throw new Error(`buildCodingTools no longer offers ${old.name}`);
        return tool;
      });
    }),
    updateFixture("tool-schemas", "declarations.json", script, "workspace", (golden) => {
      for (const { name, ...entry } of tools) {
        const variants = golden.tools[name];
        const same = (other) => JSON.stringify(other) === JSON.stringify(entry);
        if (variants.default && !same(variants.default)) {
          for (const variant of HELPER_VARIANTS) variants[variant] = variants.default;
          delete variants.default;
        }
        if (!variants.default) variants.workspace = entry;
      }
      for (const { name, ...entry } of buildSubagentCodingTools(home, ["read_file"]).map(declaration)) {
        for (const variant of HELPER_VARIANTS) golden.tools[name][variant] = entry;
      }
    }),
  ];
  const place = (id, label) => {
    const root = join(home, id);
    mkdirSync(root);
    return { id, label, root };
  };
  const defaultLocation = place("home", "Bot folder");
  const list = (options) => buildBotFileTools({ defaultLocation, ...options }).map(declaration);
  written.push(
    updateFixture("tool-schemas", "bot-file-tools.json", script, "files", (golden) => {
      golden.single = list({});
      golden.many = list({
        additionalLocations: [place("docs", "Documents")],
        lateLocation: { id: "run.access", label: "Allowed for this task", resolve: async () => undefined },
      });
    }),
  );
  console.log(written.join("\n"));
} finally {
  rmSync(home, { recursive: true, force: true });
}
process.exit(0);
