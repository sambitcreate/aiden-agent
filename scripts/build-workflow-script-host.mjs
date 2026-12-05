#!/usr/bin/env node
// Fast standalone bundler for `build/main/workflow-script-host.cjs` used by
// `pretest:subagents` and CI test lanes that do not run a full `build:electron`.
import { build } from "esbuild";

await build({
  entryPoints: ["main/services/subagents/workflow-script-worker.ts"],
  bundle: true,
  platform: "node",
  target: "node22",
  format: "cjs",
  outfile: "build/main/workflow-script-host.cjs",
  sourcemap: true,
});
