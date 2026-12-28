import { build } from "esbuild";
import { existsSync, readdirSync, readFileSync, rmSync, statSync } from "node:fs";
import path from "node:path";
import process from "node:process";
import { pathToFileURL } from "node:url";
import {
  analyticsBuildConfigPlugin,
  resolveAnalyticsBuildConfig,
} from "./analytics-build-config.mjs";

/**
 * Removes prior `.js` and `.map` build outputs from `outdir` before emitting
 * split ESM chunks so incremental builds never leave obsolete chunks behind in
 * `build/main` (which `electron-builder` packs via `build/main/**\/*`).
 */
export function cleanMainBuildOutput(outdir = "build/main") {
  if (!existsSync(outdir)) return;
  for (const entry of readdirSync(outdir, { withFileTypes: true })) {
    if (!entry.isFile()) continue;
    if (entry.name.endsWith(".js") || entry.name.endsWith(".map")) {
      rmSync(path.join(outdir, entry.name), { force: true });
    }
  }
}

/**
 * Returns the esbuild option sets for the main-process, worker, and preload
 * bundles.
 *
 * Development output stays readable with linked source maps. Production
 * output (`npm run build`, which packaging and e2e use) strips whitespace and
 * simplifies syntax but never mangles identifiers, so function and class names
 * survive in stack traces and serialized code. Its maps are external: written
 * beside each bundle for release symbolication, never referenced from it, and
 * excluded from app.asar by the packager's `!**\/*.map` rule.
 *
 * `analytics` is the product-analytics build configuration of a distribution
 * build (see analytics-build-config.mjs); every other build keeps the
 * committed keyless module.
 */
export function electronBuildOptions({ production = false, analytics } = {}) {
  const common = {
    bundle: true,
    ...(analytics ? { plugins: [analyticsBuildConfigPlugin(analytics)] } : {}),
    platform: "node",
    target: "node22",
    logLevel: "info",
    ...(production
      ? { sourcemap: "external", minifyWhitespace: true, minifySyntax: true }
      : { sourcemap: true }),
  };
  return [
    {
      ...common,
      entryPoints: ["main/services/pi-vcc/worker.ts"],
      outfile: "build/main/pi-vcc-worker.js",
      format: "esm",
      packages: "external",
    },
    {
      ...common,
      entryPoints: ["main/services/design-canvas/design-md/lint-worker.ts"],
      outfile: "build/main/design-md-lint-worker.js",
      format: "esm",
      packages: "external",
    },
    {
      ...common,
      entryPoints: ["main/services/bot-runtime/sqlite-preflight-worker.ts"],
      outfile: "build/main/sqlite-preflight-worker.js",
      format: "esm",
      packages: "external",
    },
    {
      ...common,
      entryPoints: ["main/services/memory-fts-indexer-worker.ts"],
      outfile: "build/main/memory-fts-indexer-worker.js",
      format: "esm",
      packages: "external",
    },
    // Design mode v2 Phase 6a (S395, m-E): self-contained ESM runner executed by
    // the person's standalone `node` outside app.asar (unpacked via asarUnpack),
    // so it must NOT set `packages: "external"` and receives no analytics plugin.
    {
      bundle: true,
      platform: "node",
      target: "node22",
      logLevel: "info",
      ...(production
        ? { sourcemap: "external", minifyWhitespace: true, minifySyntax: true }
        : { sourcemap: true }),
      entryPoints: ["main/services/design-canvas/components/board-runner.ts"],
      outfile: "build/main/design-board-runner.mjs",
      format: "esm",
    },
    {
      ...common,
      entryPoints: ["main/bootstrap.ts"],
      entryNames: "index",
      chunkNames: "chunk-[hash]",
      outdir: "build/main",
      splitting: true,
      format: "esm",
      packages: "external",
    },
    {
      ...common,
      entryPoints: ["main/services/subagents/subagent-inference-worker-bootstrap.ts"],
      outfile: "build/main/subagent-inference-worker.js",
      format: "esm",
      packages: "external",
      external: ["./subagent-inference-worker-runtime.js"],
    },
    {
      ...common,
      entryPoints: ["main/services/subagents/subagent-inference-worker.ts"],
      outfile: "build/main/subagent-inference-worker-runtime.js",
      format: "esm",
      packages: "external",
    },
    {
      ...common,
      entryPoints: ["main/services/subagents/workflow-script-worker.ts"],
      outfile: "build/main/workflow-script-host.cjs",
      format: "cjs",
      // Self-contained CJS bundle with `acorn` inlined (only Node builtins remain external),
      // so `utilityProcess.fork` inside `app.asar` (`OnlyLoadAppFromAsar: true`) and Node 22
      // `--permission --allow-worker --allow-fs-read=<bundleDir>` both load cleanly.
      external: [],
    },
    {
      ...common,
      entryPoints: ["main/services/local-speech-worker.ts"],
      outfile: "build/main/local-speech-worker.js",
      format: "esm",
      packages: "external",
    },
    {
      ...common,
      entryPoints: ["renderer/preload.ts"],
      outfile: "build/preload/preload.cjs",
      format: "cjs",
      external: ["electron"],
    },
    {
      ...common,
      entryPoints: ["renderer/preload-pill.ts"],
      outfile: "build/preload/preload-pill.cjs",
      format: "cjs",
      external: ["electron"],
    },
    {
      ...common,
      entryPoints: ["renderer/preload-quick-chat.ts"],
      outfile: "build/preload/preload-quick-chat.cjs",
      format: "cjs",
      external: ["electron"],
    },
    {
      ...common,
      entryPoints: ["renderer/preload-bot-bubbles.ts"],
      outfile: "build/preload/preload-bot-bubbles.cjs",
      format: "cjs",
      external: ["electron"],
    },
  ];
}

/**
 * Fails when splitting emitted a zero-byte `.js` chunk. esbuild gives a module
 * with no code of its own (a pure `export { … } from` re-export) its own empty
 * chunk once several entry graphs share it; the package verifier then rejects
 * that file because a zero-byte ASAR entry is not a bounded packed module.
 * Import the real module directly instead of through the re-export.
 */
export function assertNoEmptyMainChunks(outdir = "build/main") {
  if (!existsSync(outdir)) return;
  const empty = readdirSync(outdir, { withFileTypes: true })
    .filter((entry) => entry.isFile() && entry.name.endsWith(".js"))
    .filter((entry) => statSync(path.join(outdir, entry.name)).size === 0)
    .map((entry) => entry.name)
    .sort();
  if (empty.length > 0) {
    throw new Error(
      `Main-process build emitted empty chunk(s): ${empty.join(", ")}. ` +
        "A module that only re-exports another module was split on its own; import the source module directly.",
    );
  }
}

export async function buildElectronBundles({
  production = false,
  analytics,
  mainOutdir = "build/main",
} = {}) {
  cleanMainBuildOutput(mainOutdir);
  await Promise.all(
    electronBuildOptions({ production, analytics }).map((options) => {
      if (mainOutdir !== "build/main") {
        if (options.outdir === "build/main") {
          return build({ ...options, outdir: mainOutdir });
        }
        if (typeof options.outfile === "string" && options.outfile.startsWith("build/main/")) {
          return build({
            ...options,
            outfile: path.join(mainOutdir, path.relative("build/main", options.outfile)),
          });
        }
      }
      return build(options);
    }),
  );
  assertNoEmptyMainChunks(mainOutdir);
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
  const production = process.argv.includes("--production");
  const { version } = JSON.parse(readFileSync(new URL("../package.json", import.meta.url), "utf8"));
  const analytics = resolveAnalyticsBuildConfig({ env: process.env, version });
  if (analytics?.warning) console.warn(`warning: ${analytics.warning}`);
  await buildElectronBundles({ production, analytics: analytics?.config });
}
