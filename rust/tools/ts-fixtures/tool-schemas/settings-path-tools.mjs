// The tools whose words name a Settings place (#1194), taken from one checkout without building
// every other tool: the hooks tool and the image and classifier tools of
// `tool-schemas/declarations.json`, and the three hosts of
// `crates/aiden-extensions/tests/fixtures/model_tools_declarations.json`.
//
// The schemas depend on typebox alone, so only it must match the checkout's package-lock.json.
// Run with `--ts-root <checkout> --ts-commit <sha>`. Nothing is executed.

import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { repoRoot, tsRootFor } from "../lib/preflight.mjs";
import { updateFixture } from "../lib/fixture.mjs";

const ts = tsRootFor(["typebox", "tsx"]);
const load = (path) => import(join(ts, "main/services", path));
const { createHooksTool } = await load("hooks-tool.ts");
const { createPiModelTools } = await load("pi-model-tools.ts");
const plain = (value) => JSON.parse(JSON.stringify(value));

// Only which ports are there changes a declaration; none of them is called.
const port = () => undefined;
const minimal = { imageModels: {} };
const save = { ...minimal, saveImage: port };
const full = {
  ...save,
  classifierModels: {},
  placeImages: port,
  listImages: port,
  resolveImage: port,
  resolveImages: port,
};

const written = updateFixture(
  "tool-schemas",
  "declarations.json",
  fileURLToPath(import.meta.url),
  "settings-paths",
  (golden) => {
    const put = (variant, tools) => {
      for (const tool of tools) {
        const { name, label, description, parameters } = plain(tool);
        const variants = golden.tools[name];
        const key = variants?.[variant] ? variant : "default";
        if (!variants?.[key]) throw new Error(`${name} has no ${variant} declaration`);
        variants[key] = { label, description, parameters };
      }
    };
    put("workspace", [createHooksTool({ chatId: "chat-1", workspaceRoot: "/workspace", service: port })]);
    put("full", createPiModelTools(full));
    put("minimal", createPiModelTools(minimal));
  },
);
console.log(written);

const declared = (host) =>
  createPiModelTools(host).map((tool) => {
    const { name, label, description, codemode, replay, parameters } = plain(tool);
    return { name, label, description, codemode, replay, parameters };
  });
const file = "rust/crates/aiden-extensions/tests/fixtures/model_tools_declarations.json";
const document = { min: declared(minimal), full: declared(full), save: declared(save) };
writeFileSync(join(repoRoot, file), `${JSON.stringify(document, null, 1)}\n`);
console.log(file);
process.exit(0);
