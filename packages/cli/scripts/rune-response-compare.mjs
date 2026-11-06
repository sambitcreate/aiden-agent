#!/usr/bin/env node
// Explicit historical comparison only. Ordinary registered tests use the current checkout.
import { build } from "esbuild";
import { isBuiltin } from "node:module";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdtemp, readFile, writeFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, resolve, relative, isAbsolute } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
const root = fileURLToPath(new URL("../../../", import.meta.url));
const fixture = "main/services/test-support/rune-response-scenarios.ts";
const refs = [
  { name: "reference", commit: "bc663001f5efe88e94d26be8d2e7828ed92cfec4", replay: "resolved" },
  { name: "accepted-checkpoint", commit: "87b623d3027e346cee1f3a40a8d29141ec96cf21", replay: "resolved" },
  { name: "inspected-main", commit: "f7dc35c01b4c1e3d88a878d4f099cebaa6aca4cc", replay: "unknown" },
];
const sha = bytes => createHash("sha256").update(bytes).digest("hex");
const fixtureBytes = await readFile(resolve(root, fixture));
const results = [];
for (const target of refs) {
  // Fail if a pinned object is unavailable. Never fetch or substitute a moving ref.
  execFileSync("git", ["cat-file", "-e", `${target.commit}^{commit}`], { cwd: root });
  const sources = new Map();
  const source = path => {
    const bytes = path === fixture ? fixtureBytes : execFileSync("git", ["show", `${target.commit}:${path}`], { cwd: root, maxBuffer: 8 * 1024 * 1024, stdio: ["ignore", "pipe", "ignore"] });
    sources.set(path, sha(bytes)); return bytes.toString();
  };
  const bundled = await build({ entryPoints: [fixture], absWorkingDir: root, bundle: true, write: false, platform: "node", format: "esm", target: "node22", logLevel: "silent", plugins: [{ name: "pinned-aiden-sources", setup(builder) {
    builder.onResolve({ filter: /.*/ }, args => {
      if (isBuiltin(args.path)) return { path: args.path, external: true };
      if (args.path === "electron") return { path: "packages/cli/src/vendor/electron-stub.ts", namespace: "frozen-aiden" };
      if (args.kind !== "entry-point" && !args.path.startsWith(".")) throw new Error(`Unexpected dependency ${args.path}`);
      const requested = args.kind === "entry-point" ? relative(root, resolve(root, args.path)) : relative(root, resolve(root, dirname(args.importer), args.path));
      if (isAbsolute(requested) || requested.startsWith("../")) throw new Error("Source path escaped repository");
      const candidates = requested.endsWith(".js") ? [requested.slice(0, -3) + ".ts", requested.slice(0, -3) + ".tsx", requested] : [requested];
      for (const path of candidates) {
        try { source(path); return { path, namespace: "frozen-aiden" }; } catch { /* Try the NodeNext source suffix. */ }
      }
      throw new Error(`Missing pinned source ${target.commit}:${requested}`);
    });
    builder.onLoad({ filter: /.*/, namespace: "frozen-aiden" }, args => ({ contents: source(args.path), loader: args.path.endsWith(".tsx") ? "tsx" : "ts" }));
  } }] });
  const temporary = await mkdtemp(resolve(tmpdir(), "rune-response-compare-"));
  try {
    const output = bundled.outputFiles[0].contents;
    const entry = resolve(temporary, "contracts.mjs"); await writeFile(entry, output);
    const worker = resolve(temporary, "worker.mjs");
    await writeFile(worker, `import * as scenario from ${JSON.stringify(pathToFileURL(entry).href)};
const observations = {};
for (const name of ["questionResponseScenario", "staleQuestionScenario", "scopedApprovalScenario", "staleApprovalScenario", "hostOnlyApprovalScenario"]) observations[name] = await scenario[name]();
observations.uncertainApprovalScenario = await scenario.uncertainApprovalScenario(${JSON.stringify(target.replay)});
process.stdout.write(JSON.stringify(observations));
`);
    const observations = JSON.parse(execFileSync(process.execPath, [worker], { timeout: 30000, encoding: "utf8", env: { ...process.env, AIDEN_RUNE_RESPONSE_TMP: temporary }, maxBuffer: 1024 * 1024 }));
    results.push({ ...target, fixtureSha256: sha(fixtureBytes), bundleSha256: sha(output), sourceHashes: Object.fromEntries([...sources].sort()), observations });
  } finally { await rm(temporary, { recursive: true, force: true }); }
}
const receipt = JSON.stringify({ schema: "aiden.rune.response-contracts.v1", warning: "Shared-service composition fixture, not production daemon/native wiring or full parity. Same-process uncertain receipt policy differs explicitly by pinned source.", results }, null, 2) + "\n";
if (process.argv[2]) await writeFile(resolve(process.argv[2]), receipt);
else process.stdout.write(receipt);
