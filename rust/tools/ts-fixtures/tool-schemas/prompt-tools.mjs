// The tools whose words changed with the shorter prompt (#1246), written into
// `tool-schemas/declarations.json` from one checkout without building every other tool: the loader of
// `on-demand-tools.ts` and the memory tools of `memory-context.ts`.
//
// The schemas depend on typebox alone, so only it must match the checkout's package-lock.json.
// Run with `--ts-root <checkout> --ts-commit <sha>`. Nothing is executed.

import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { tsRootFor } from "../lib/preflight.mjs";
import { updateFixture } from "../lib/fixture.mjs";

const ts = tsRootFor(["typebox", "tsx"]);
const load = (path) => import(join(ts, "main/services", path));
const { createOnDemandTools } = await load("on-demand-tools.ts");
const { createMemoryExtension } = await load("memory-context.ts");

// As declarations.mjs builds them: the loader over one example, the memory tools with a chat's turn.
const example = { name: "example", label: "Example", description: "An example.", parameters: {} };
const loader = createOnDemandTools([example], new Set(["example"])).loader;
const provenance = { kind: "model_proposal", chatId: "chat", turnId: "turn", anchorMessageId: "message" };
const store = { alwaysOn: async () => [] };
const memory = await createMemoryExtension({ store, scope: { kind: "workspace", id: "workspace" }, provenance });

const written = updateFixture("tool-schemas", "declarations.json", fileURLToPath(import.meta.url), "prompt", (golden) => {
  for (const tool of [loader, ...memory.tools]) {
    const { name, label, description, parameters } = JSON.parse(JSON.stringify(tool));
    if (!golden.tools[name]?.default) throw new Error(`${name} has no default declaration`);
    golden.tools[name].default = { label, description, parameters };
  }
});
console.log(written);
process.exit(0);
