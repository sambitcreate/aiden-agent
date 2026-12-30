// The parent's workspace tools in the three declaration goldens, taken from one checkout without
// building every other tool: `buildCodingTools` for `tool-schemas/declarations.json` (its
// `workspace` variant) and `approvals-tools/tools/coding-tools.json`, `buildBotFileTools` for
// `tool-schemas/bot-file-tools.json`, `buildSubagentCodingTools` for the helpers' own reading tools.
// Run it after `declarations.mjs`, which writes the whole file and does not build those.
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
const HELPER_TOOLS = ["read_file", "list_dir", "glob", "grep"];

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
      const same = (one, other) => JSON.stringify(one) === JSON.stringify(other);
      for (const { name, ...entry } of tools) {
        const variants = golden.tools[name];
        if (variants.default) variants.default = entry;
        else variants.workspace = entry;
      }
      for (const { name, ...entry } of buildSubagentCodingTools(home, HELPER_TOOLS).map(declaration)) {
        const { default: only, workspace = only } = golden.tools[name];
        golden.tools[name] = same(entry, workspace)
          ? { default: workspace }
          : { ...Object.fromEntries(HELPER_VARIANTS.map((variant) => [variant, entry])), workspace };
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
