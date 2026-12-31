#!/usr/bin/env node

/**
 * Bundles the Aiden CLI into a self-contained app root at dist/app/.
 *
 * Ported from pi's scripts/build-coding-agent-bundle.mjs (MIT,
 * earendil-works/pi) with the same externals, lazy-jiti rewrite, and lazy
 * loader emission. Two Aiden-specific differences:
 *
 * 1. The entry is our src/cli.ts, which imports the installed
 *    @earendil-works/pi-coding-agent package rather than workspace dist.
 * 2. A generated dist/app/package.json (with piConfig) becomes the nearest
 *    package.json to the bundle, which is what rebrands pi's config
 *    resolution: app name "aiden", state under ~/.aiden/agent, env override
 *    AIDEN_CODING_AGENT_DIR, project resources under .aiden/.
 */

import {
  chmodSync,
  cpSync,
  existsSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  realpathSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { isBuiltin } from "node:module";
import { spawnSync } from "node:child_process";
import { basename, dirname, join, relative, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";
import { build } from "esbuild";
import {
  analyticsBuildConfigPlugin,
  resolveAnalyticsBuildConfig,
} from "../../../scripts/analytics-build-config.mjs";
import { patchPiOAuthBranding } from "../../../scripts/patch-pi-oauth-branding.mjs";
import { vendorGenerativeUiLibraries } from "../../../scripts/vendor-generative-ui-libs.mjs";

const pkgDir = dirname(fileURLToPath(import.meta.url)) + "/..";
const appDir = resolve(pkgDir, "dist", "app");
const piAgentPkg = join(pkgDir, "node_modules", "@earendil-works", "pi-coding-agent");

// Branding must be re-applied on every build: npm operations can restore the
// pristine package, and the bundle inherits whatever the dist contains.
const patch = spawnSync(process.execPath, [join(pkgDir, "scripts", "patch-branding.mjs")], {
  encoding: "utf-8",
});
if (patch.status !== 0) {
  process.stderr.write(patch.stderr);
  throw new Error("Branding patch failed; refusing to bundle.");
}
process.stdout.write(patch.stdout);
// pi-coding-agent ships an npm-shrinkwrap.json, so its dependency tree may be
// nested under itself instead of hoisted next to it. Resolve both layouts.
const piAiPkg = [
  join(pkgDir, "node_modules", "@earendil-works", "pi-ai"),
  join(piAgentPkg, "node_modules", "@earendil-works", "pi-ai"),
].find((candidate) => existsSync(join(candidate, "package.json")));
if (piAiPkg === undefined) {
  throw new Error("Could not locate @earendil-works/pi-ai. Run npm install in packages/cli first.");
}
await patchPiOAuthBranding(resolve(pkgDir, "../.."), piAiPkg);
const banner = {
  js: 'import { createRequire as __piCreateRequire } from "node:module"; const require = __piCreateRequire(import.meta.url);',
};
// Durable Bots explicitly pin chord and pi-durable to the desktop 1.10.0 line.
// Both are bundled; no Pi runtime package is allowed as an external.
const allowedExternalPackages = new Set([
  "@silvia-odwyer/photon-node",
  "jiti",
  // Optional native accelerators. Their callers fall back to JavaScript when absent.
  "bufferutil",
  "utf-8-validate",
  // Optional debug output coloring.
  "supports-color",
  // Optional on-device speech engine (optionalDependencies); the local
  // speech engine requires it lazily and reports a load failure.
  "sherpa-onnx-node",
  // Optional Negotiate proxy auth (pi 0.87 proxy-agent-negotiate). Imported
  // lazily inside try/catch and only reached behind a Negotiate proxy.
  "kerberos",
  // posthog-node's optional peer, imported lazily inside a try/catch for trace
  // IDs on `$exception`. Without it the SDK carries on, and none are sent.
  "@opentelemetry/api",
]);

const lazyJitiPlugin = {
  name: "lazy-jiti-transform",
  setup(build) {
    build.onResolve({ filter: /^jiti\/static$/ }, () => ({
      namespace: "lazy-jiti",
      path: "jiti/static",
    }));
    build.onLoad({ filter: /.*/, namespace: "lazy-jiti" }, () => ({
      contents: `
import { createRequire } from "node:module";

const require = createRequire(import.meta.url);
let createJitiImpl;

export function createJiti(...args) {
	createJitiImpl ??= require("jiti").createJiti;
	return createJitiImpl(...args);
}
`,
      loader: "js",
    }));
  },
};

const credentialStorePlugin = {
  name: "aiden-provider-credentials",
  setup(build) {
    build.onLoad({ filter: /pi-coding-agent\/dist\/core\/model-runtime\.js$/ }, (args) => {
      const source = readFileSync(args.path, "utf8");
      const original = "options.credentials ?? DefaultAuthStorage.create(options.authPath)";
      if (!source.includes(original))
        throw new Error("Pi credential integration changed; review the upstream upgrade.");
      return {
        contents:
          `import { createCliProviderCredentials } from ${JSON.stringify(join(pkgDir, "src/provider-credentials.ts"))};\n` +
          source.replace(
            original,
            'options.credentials ?? createCliProviderCredentials(options.authPath ?? join(getAgentDir(), "auth.json"))',
          ),
        loader: "js",
        resolveDir: dirname(args.path),
      };
    });
  },
};

// Pi's extension loader resolves imports of file-based extensions against
// VIRTUAL_MODULES, a map of namespace imports of Pi's whole public index (main,
// InteractiveMode, print and RPC modes) and pi-tui. Namespace imports defeat
// tree-shaking, so they bundled Pi's interactive CLI. Aiden never loads
// file-based extensions (every DefaultResourceLoader passes noExtensions), so
// the map is empty. A Pi upgrade that renames the export fails the build here.
const piVirtualModulesStubPlugin = {
  name: "aiden-pi-virtual-modules-stub",
  setup(build) {
    build.onLoad(
      { filter: /pi-coding-agent\/dist\/core\/extensions\/virtual-modules\.js$/ },
      (args) => {
        const source = readFileSync(args.path, "utf8");
        if (!/^export const VIRTUAL_MODULES = \{/mu.test(source)) {
          throw new Error(
            "Pi's extension virtual modules changed; review the Aiden stub in scripts/build.mjs.",
          );
        }
        return { contents: "export const VIRTUAL_MODULES = Object.freeze({});\n", loader: "js" };
      },
    );
  },
};

const aidenRelativeTsRewritePlugin = {
  name: "aiden-relative-ts-rewrite",
  setup(build) {
    // The Aiden cores import siblings with NodeNext ".js" specifiers. esbuild
    // normally remaps those to ".ts" sources, but some sibling imports (the
    // advisor runtime's, historically) were left unresolved and marked
    // external inside this graph. Finish the remap deterministically for repo
    // sources, which is what lets the CLI bundle main/services originals
    // directly instead of vendoring copies.
    // The source tree does not change during one build, so each path is
    // checked once.
    const exists = new Map();
    const cachedExists = (path) => {
      let found = exists.get(path);
      if (found === undefined) {
        found = existsSync(path);
        exists.set(path, found);
      }
      return found;
    };
    build.onResolve({ filter: /^\.{1,2}\/.+\.(js|ts)$/ }, (args) => {
      if (!args.resolveDir) return undefined;
      let candidate = resolve(args.resolveDir, args.path);
      if (!cachedExists(candidate) && candidate.endsWith(".js")) {
        candidate = `${candidate.slice(0, -3)}.ts`;
      }
      return cachedExists(candidate) ? { path: candidate } : undefined;
    });
  },
};

const httpsProxyAgentNamedExportPlugin = {
  name: "https-proxy-agent-named-export",
  setup(build) {
    build.onResolve({ filter: /^https-proxy-agent$/ }, (args) => {
      if (args.kind !== "dynamic-import") return undefined;
      return {
        namespace: "https-proxy-agent-named-export",
        path: args.path,
      };
    });
    build.onLoad(
      {
        filter: /^https-proxy-agent$/,
        namespace: "https-proxy-agent-named-export",
      },
      () => ({
        contents: 'export { HttpsProxyAgent } from "https-proxy-agent";',
        loader: "js",
        resolveDir: pkgDir,
      }),
    );
  },
};

const packageIdentityCache = new Map();

/** Name and version of the installed node_modules package that owns a file. */
function owningPackage(file) {
  for (let dir = dirname(file); dir !== dirname(dir); dir = dirname(dir)) {
    if (packageIdentityCache.has(dir)) return packageIdentityCache.get(dir);
    const manifest = join(dir, "package.json");
    if (!existsSync(manifest)) continue;
    let parsed;
    try {
      parsed = JSON.parse(readFileSync(manifest, "utf8"));
    } catch {
      continue;
    }
    // Nested manifests (dist/esm/package.json with only "type") are not the
    // package root; the root is the directory installed as node_modules/<name>.
    if (
      typeof parsed.name !== "string" ||
      !dir.endsWith(`${sep}node_modules${sep}${parsed.name.replaceAll("/", sep)}`)
    ) {
      continue;
    }
    const identity = { name: parsed.name, version: parsed.version, dir };
    packageIdentityCache.set(dir, identity);
    return identity;
  }
  return undefined;
}

/**
 * One install location per name@version under packages/cli/node_modules: the
 * shallowest, then lexically first. npm leaves identical copies nested where
 * hoisting conflicts (pi-coding-agent's shrinkwrap, agent-base under two
 * parents), and esbuild would bundle each one.
 */
function indexCanonicalPackages(nodeModulesDir) {
  const canonical = new Map();
  const visit = (dir) => {
    let entries;
    try {
      entries = readdirSync(dir, { withFileTypes: true });
    } catch {
      return;
    }
    for (const entry of entries) {
      if (!entry.isDirectory() || entry.name.startsWith(".")) continue;
      if (entry.name.startsWith("@")) {
        visit(join(dir, entry.name));
        continue;
      }
      const packageDir = join(dir, entry.name);
      const identity = owningPackage(join(packageDir, "package.json"));
      if (identity?.dir === packageDir) {
        const key = `${identity.name}@${identity.version}`;
        const current = canonical.get(key);
        const depth = (path) => path.split(`${sep}node_modules${sep}`).length;
        if (
          !current ||
          depth(packageDir) < depth(current) ||
          (depth(packageDir) === depth(current) && packageDir < current)
        ) {
          canonical.set(key, packageDir);
        }
      }
      visit(join(packageDir, "node_modules"));
    }
  };
  visit(nodeModulesDir);
  return canonical;
}

// Two sources of duplicate copies: the Aiden cores bundled from ../../../main
// and ../../../renderer (and packages/cli sources importing pi-ai, which only
// exists nested under pi-coding-agent) resolve bare imports through the repo
// root's node_modules, and npm nests identical copies inside packages/cli's
// own tree. Left alone that bundles pi-ai and its provider SDKs twice (about
// 7 MB of input). Resolve every bare import normally, then move it to the
// canonical packages/cli copy of the same name@version. Subpath exports keep
// going through the package's own exports map, and a genuine version
// difference keeps its own copy.
let canonicalPackages;
const dedupeRepoPackagesPlugin = {
  name: "aiden-dedupe-repo-packages",
  setup(build) {
    build.onResolve({ filter: /^(?:@[^/]+\/)?[^./][^:]*$/ }, async (args) => {
      if (
        args.pluginData?.aidenDedupe ||
        args.namespace !== "file" ||
        !args.importer ||
        isBuiltin(args.path)
      ) {
        return undefined;
      }
      const resolved = await build.resolve(args.path, {
        importer: args.importer,
        kind: args.kind,
        pluginData: { aidenDedupe: true },
        resolveDir: args.resolveDir,
      });
      if (
        resolved.errors.length > 0 ||
        resolved.external ||
        !resolved.path.includes(`${sep}node_modules${sep}`)
      ) {
        return undefined;
      }
      const owner = owningPackage(resolved.path);
      if (!owner) return undefined;
      canonicalPackages ??= indexCanonicalPackages(realpathSync(resolve(pkgDir, "node_modules")));
      const canonicalDir = canonicalPackages.get(`${owner.name}@${owner.version}`);
      if (!canonicalDir || canonicalDir === owner.dir) return undefined;
      return {
        path: join(canonicalDir, relative(owner.dir, resolved.path)),
        sideEffects: resolved.sideEffects,
      };
    });
  },
};

const packageAlias = {
  // Keep the desktop platform facade out of the bundle: cores that can reach
  // for electron lazily resolve to a loud stub instead of the npm package.
  // Alias values must be absolute so resolution does not depend on the
  // importing file's location.
  electron: resolve(join(pkgDir, "src", "vendor", "electron-stub.ts")),
  // Reuse root `acorn@8.17.0` directly in the CLI bundle without mutating packages/cli/package-lock.json.
  acorn: resolve(pkgDir, "../../node_modules/acorn/dist/acorn.mjs"),
};

function commonBuildOptions() {
  return {
    absWorkingDir: resolve(pkgDir),
    alias: packageAlias,
    banner,
    bundle: true,
    define: { PI_BUNDLED_NODE: "true" },
    external: ["@silvia-odwyer/photon-node", "@opentelemetry/api"],
    format: "esm",
    charset: "utf8",
    legalComments: "none",
    logLevel: "warning",
    metafile: true,
    minifySyntax: true,
    minifyWhitespace: true,
    platform: "node",
    plugins: [
      credentialStorePlugin,
      piVirtualModulesStubPlugin,
      aidenRelativeTsRewritePlugin,
      lazyJitiPlugin,
      httpsProxyAgentNamedExportPlugin,
      dedupeRepoPackagesPlugin,
    ],
    sourcemap: false,
    target: "node22.19",
    tsconfigRaw: { compilerOptions: {} },
  };
}

function validateExternalImports(metafiles) {
  const unexpected = new Set();
  for (const metafile of metafiles) {
    // Validate emitted imports. esbuild marks erased/unused source imports
    // external in inputs even when no import survives in the output.
    for (const [inputPath, output] of Object.entries(metafile.outputs)) {
      for (const imported of output.imports) {
        if (
          !imported.external ||
          isBuiltin(imported.path) ||
          allowedExternalPackages.has(imported.path)
        ) {
          continue;
        }
        if (imported.path === "<runtime>") {
          // esbuild's bookkeeping for dynamic-import machinery.
          continue;
        }
        unexpected.add(`${imported.path} (from ${inputPath})`);
      }
    }
  }
  if (unexpected.size > 0) {
    throw new Error(
      `Bundle left unexpected external imports: ${Array.from(unexpected).sort().join(", ")}`,
    );
  }
}

/**
 * Fails the build when one package version is bundled from two install
 * locations, which is what the dedupe plugin above exists to prevent.
 */
function assertNoDuplicatePackages(metafile) {
  const locations = new Map();
  for (const inputPath of Object.keys(metafile.inputs)) {
    if (!inputPath.includes("node_modules/")) continue;
    const identity = owningPackage(resolve(pkgDir, inputPath));
    if (!identity) continue;
    const key = `${identity.name}@${identity.version}`;
    const dirs = locations.get(key) ?? new Set();
    dirs.add(identity.dir);
    locations.set(key, dirs);
  }
  const duplicated = [...locations]
    .filter(([, dirs]) => dirs.size > 1)
    .map(([key, dirs]) => `${key} (${[...dirs].map((dir) => relative(pkgDir, dir)).join(", ")})`);
  if (duplicated.length > 0) {
    throw new Error(
      `Bundle contains the same package version from several install locations: ${duplicated.join("; ")}`,
    );
  }
}

/**
 * The CLI's MCP client is Pi's (`@earendil-works/pi-mcp`), shared with the
 * desktop through main/services. Fails the build if the official SDK's client
 * (or its OAuth flow) is bundled again.
 */
function assertNoMcpSdkClient(metafile) {
  const offending = Object.keys(metafile.inputs)
    .map((inputPath) => inputPath.replaceAll("\\", "/"))
    .filter((inputPath) => /@modelcontextprotocol\/sdk\/dist\/[^/]+\/client\//u.test(inputPath));
  if (offending.length > 0) {
    throw new Error(
      `Bundle contains the MCP SDK client; use @earendil-works/pi-mcp through main/services instead: ${offending.slice(0, 5).join(", ")}`,
    );
  }
}

function findContainingOutputs(metafile, inputSuffix) {
  const normalizedSuffix = inputSuffix.replaceAll("\\", "/");
  const outputs = Object.entries(metafile.outputs)
    .filter(([, output]) =>
      Object.keys(output.inputs).some((inputPath) =>
        inputPath.replaceAll("\\", "/").endsWith(normalizedSuffix),
      ),
    )
    .map(([outputPath]) => resolve(pkgDir, outputPath));
  if (outputs.length === 0)
    throw new Error(`Could not locate bundled output containing ${inputSuffix}`);
  return outputs;
}

for (const entry of [
  join(piAiPkg, "dist", "auth", "oauth", "anthropic.js"),
  join(piAgentPkg, "dist", "utils", "image-resize-worker.js"),
]) {
  if (!existsSync(entry)) {
    throw new Error(
      `Bundle input is missing: ${relative(pkgDir, entry)}. Run npm install in packages/cli and build the dependency tree first.`,
    );
  }
}

rmSync(appDir, { force: true, recursive: true });
mkdirSync(appDir, { recursive: true });

// Implementations reached through variable-specifier imports (OAuth
// providers, Bedrock) or a worker URL (image resize) cannot be followed by
// the bundler, so each is its own entry, emitted beside the chunk that
// resolves it. They and the CLI's own workers join the CLI's code-splitting
// graph, so pi, pi-ai and the Aiden cores are emitted once in shared chunks
// instead of once per worker.
const lazyChunkDir = "chunks";
const lazyEntryPoints = {
  meta: join(piAiPkg, "dist", "auth", "oauth", "meta.js"),
  "openai-chatgpt": join(piAiPkg, "dist", "auth", "oauth", "openai-chatgpt.js"),
  anthropic: join(piAiPkg, "dist", "auth", "oauth", "anthropic.js"),
  "bedrock-converse-stream": join(piAiPkg, "dist", "api", "bedrock-converse-stream.js"),
  "github-copilot": join(piAiPkg, "dist", "auth", "oauth", "github-copilot.js"),
  "image-resize-worker": join(piAgentPkg, "dist", "utils", "image-resize-worker.js"),
  "kimi-coding": join(piAiPkg, "dist", "auth", "oauth", "kimi-coding.js"),
  "openai-codex": join(piAiPkg, "dist", "auth", "oauth", "openai-codex.js"),
  openrouter: join(piAiPkg, "dist", "auth", "oauth", "openrouter.js"),
  radius: join(piAiPkg, "dist", "auth", "oauth", "radius.js"),
  xai: join(piAiPkg, "dist", "auth", "oauth", "xai.js"),
};

const rootPackageJson = JSON.parse(readFileSync(resolve(pkgDir, "../../package.json"), "utf-8"));
const outerPackageJson = JSON.parse(readFileSync(join(pkgDir, "package.json"), "utf-8"));
if (
  typeof rootPackageJson.version !== "string" ||
  rootPackageJson.version.length === 0 ||
  outerPackageJson.version !== rootPackageJson.version
) {
  throw new Error(
    `packages/cli/package.json version (${String(outerPackageJson.version)}) must match root package.json version (${String(rootPackageJson.version)}).`,
  );
}

// Only `npm run cli:dist` carries the project key. Every other build, the test
// entry below included, keeps the committed keyless module and cannot send.
const analytics = resolveAnalyticsBuildConfig({
  env: process.env,
  version: rootPackageJson.version,
});
if (analytics?.warning) console.warn(`warning: ${analytics.warning}`);

const mainResult = await build({
  ...commonBuildOptions(),
  ...(analytics
    ? { plugins: [...commonBuildOptions().plugins, analyticsBuildConfigPlugin(analytics.config)] }
    : {}),
  entryNames: "[dir]/[name]",
  entryPoints: {
    cli: join(pkgDir, "src", "cli.ts"),
    // Spawned by path from AIDEN_CLI_ENTRY's directory.
    "speech-worker": join(pkgDir, "src", "speech-worker.ts"),
    "subagent-worker": join(pkgDir, "src", "subagent-worker.ts"),
    "avatar-worker": join(pkgDir, "src", "avatar-worker.ts"),
    ...Object.fromEntries(
      Object.entries(lazyEntryPoints).map(([name, entry]) => [`${lazyChunkDir}/${name}`, entry]),
    ),
  },
  external: [...commonBuildOptions().external, "sherpa-onnx-node"],
  outdir: appDir,
  chunkNames: `${lazyChunkDir}/[name]-[hash]`,
  splitting: true,
});

// Pi 1.0.3 snapshots this worker into a data: URL so running sessions survive
// an update. It must be self-contained and cannot use createRequire(import.meta.url).
const codemodeWorkerResult = await build({
  ...commonBuildOptions(),
  banner: {},
  entryPoints: [join(piAgentPkg, "dist", "extensions", "codemode", "worker.js")],
  outfile: join(appDir, lazyChunkDir, "codemode-worker.js"),
  splitting: false,
});
validateExternalImports([codemodeWorkerResult.metafile]);

// Self-contained CJS workflow script sandbox host (`dist/app/workflow-script-host.cjs`)
// executed via Node 22 `--permission --allow-worker --allow-fs-read=<dist/app>`.
const workflowScriptHostResult = await build({
  ...commonBuildOptions(),
  banner: {},
  format: "cjs",
  external: [],
  entryPoints: [resolve(pkgDir, "../../main/services/subagents/workflow-script-worker.ts")],
  outfile: join(appDir, "workflow-script-host.cjs"),
  splitting: false,
});
validateExternalImports([workflowScriptHostResult.metafile]);

// Standalone Node worker_threads entry for off-thread Bot SQLite preflight checks.
const sqlitePreflightWorkerResult = await build({
  ...commonBuildOptions(),
  banner: {},
  entryPoints: [resolve(pkgDir, "../../main/services/bot-runtime/sqlite-preflight-worker.ts")],
  outfile: join(appDir, "sqlite-preflight-worker.js"),
  splitting: false,
});
validateExternalImports([sqlitePreflightWorkerResult.metafile]);

// Standalone Node worker_threads entry for off-thread MemoryStore FTS5 indexing.
const memoryFtsIndexerWorkerResult = await build({
  ...commonBuildOptions(),
  banner: {},
  entryPoints: [resolve(pkgDir, "../../main/services/memory-fts-indexer-worker.ts")],
  outfile: join(appDir, "memory-fts-indexer-worker.js"),
  splitting: false,
});
validateExternalImports([memoryFtsIndexerWorkerResult.metafile]);

// Every output that carries one of the resolving modules must sit in the
// lazy entries' directory, or a variable import resolves to a missing file.
for (const resolver of [
  "pi-coding-agent/dist/config.js",
  "pi-ai/dist/api/bedrock-converse-stream.lazy.js",
  "pi-ai/dist/auth/oauth/load.js",
  "pi-coding-agent/dist/utils/image-resize.js",
]) {
  for (const output of findContainingOutputs(mainResult.metafile, resolver)) {
    if (dirname(output) !== join(appDir, lazyChunkDir)) {
      throw new Error(
        `${resolver} was emitted into ${relative(pkgDir, output)}, away from the lazy entries it loads`,
      );
    }
  }
}

validateExternalImports([mainResult.metafile]);
assertNoDuplicatePackages(mainResult.metafile);
assertNoMcpSdkClient(mainResult.metafile);
// Audit the transitive Bot host graph independently of the legacy daemon's
// intentionally stubbed desktop imports. Future shared-core changes must not
// accidentally pull Electron state into durable CLI sessions.
const botHostInput = Object.keys(mainResult.metafile.inputs).find((file) =>
  file.endsWith("src/bot-durable.ts"),
);
if (!botHostInput) throw new Error("Durable Bot host is missing from the CLI bundle.");
const botVisited = new Set();
const botPending = [[botHostInput, []]];
while (botPending.length) {
  const [file, ancestors] = botPending.pop();
  if (botVisited.has(file)) continue;
  botVisited.add(file);
  if (
    file.endsWith("main/platform.ts") ||
    file.endsWith("vendor/electron-stub.ts") ||
    file === "electron"
  ) {
    throw new Error(`Durable Bot host imports Electron: ${[...ancestors, file].join(" -> ")}`);
  }
  for (const imported of mainResult.metafile.inputs[file]?.imports ?? []) {
    // DataStore's desktop default is a known lazy fallback. Every CLI store
    // supplies its explicit profile root; the Electron stub fails if that
    // invariant is broken. Permit only this exact guarded edge.
    if (
      file.endsWith("main/services/data-store.ts") &&
      imported.kind === "dynamic-import" &&
      imported.path.endsWith("main/platform.ts")
    )
      continue;
    if (!imported.external) botPending.push([imported.path, [...ancestors, file]]);
  }
}

// Bundle externals resolve at runtime from the app root's node_modules
// ancestry. Tree-shaking usually eliminates unreferenced ones (photon-node
// today); verify every specifier that survived so a future pi
// change fails the build here instead of crashing on a headless machine.
const emittedFiles = Object.keys(mainResult.metafile.outputs).filter((path) =>
  path.endsWith(".js"),
);
const externalPattern =
  /(?:from\s*|import\s*\()\s*["'](@silvia-odwyer\/photon-node|jiti(?:\/static)?)["']/g;
const referencedExternals = new Set();
for (const output of emittedFiles) {
  const contents = readFileSync(resolve(pkgDir, output), "utf-8");
  for (const match of contents.matchAll(externalPattern)) {
    referencedExternals.add(match[1]);
  }
}
const { createRequire } = await import("node:module");
const runtimeRequire = createRequire(join(appDir, "cli.js"));
const { execFileSync } = await import("node:child_process");
function resolvesAsEsm(specifier) {
  // Some packages export subpaths under the "import" condition only, which require.resolve cannot see. Resolve them the way the
  // bundle's own `import` will, from the app directory.
  try {
    execFileSync(
      process.execPath,
      ["--input-type=module", "-e", `import.meta.resolve(${JSON.stringify(specifier)})`],
      {
        cwd: appDir,
        stdio: "ignore",
      },
    );
    return true;
  } catch {
    return false;
  }
}
for (const specifier of referencedExternals) {
  try {
    runtimeRequire.resolve(specifier.startsWith("jiti") ? "jiti" : specifier);
  } catch {
    if (resolvesAsEsm(specifier)) continue;
    throw new Error(
      `Bundle references external "${specifier}" which does not resolve from dist/app. Add it as a dependency of packages/cli.`,
    );
  }
}

// Nearest package.json to the bundle drives pi's rebranding config resolution
// and is read by src/agent-dir.ts from the entry's appDir.
writeFileSync(
  join(appDir, "package.json"),
  `${JSON.stringify(
    {
      name: outerPackageJson.name,
      version: rootPackageJson.version,
      type: "module",
      private: true,
      piConfig: outerPackageJson.piConfig,
    },
    null,
    "\t",
  )}\n`,
);

// Pi's dark/light theme JSON and session HTML export templates are not
// shipped: the server never initializes a terminal theme or calls
// exportToHtml (resource loaders pass noThemes, and `aiden export` writes
// Aiden's own chat JSON).

// pi's auth/model guidance prints absolute paths into these docs. Their
// screenshots are only <img> illustrations for a browser and never read by
// the CLI.
const piDocsImages = join(piAgentPkg, "docs", "images");
cpSync(join(piAgentPkg, "docs"), join(appDir, "docs"), {
  recursive: true,
  filter: (source) => source !== piDocsImages && !source.startsWith(`${piDocsImages}${sep}`),
});
// Pi's built-in MCP extension is replaced by Aiden's (src/mcp.ts), so Pi's
// MCP guide and the MCP parts of its CLI and configuration docs (which pi's
// system prompt points the model at) would describe a configuration the CLI
// never reads. Each patch must match Pi's text exactly once, so a Pi upgrade
// that moves the text fails the build instead of shipping stale docs.
const piSystemPrompt = readFileSync(join(piAgentPkg, "dist", "core", "system-prompt.js"), "utf8");
if (!piSystemPrompt.includes("MCP servers (docs/mcp.md)")) {
  throw new Error(
    "Pi's system prompt no longer points MCP questions at docs/mcp.md; review the Aiden MCP doc replacement.",
  );
}
const AIDEN_MCP_DOC = `# MCP servers in Aiden

Aiden's CLI connects MCP servers from \`aiden-mcp.json\` in the agent directory (\`~/.aiden/agent/\` by default). Pi's built-in MCP support is turned off: Pi's native \`mcp.json\`, \`.pi/mcp.json\` and \`mcp-auth.json\` are not read, and \`aiden mcp\` is Aiden's command, not Pi's.

| Command | Description |
|---|---|
| \`aiden mcp list\` / \`aiden mcp presets\` | Show the configured servers (without secrets) and the built-in presets |
| \`aiden mcp add <server.json>\` | Add or replace a server from a JSON file (\`id\`, \`name\`, \`enabled\`, \`transport\` \`stdio\` with \`command\`/\`args\`/\`env\`, or \`http\` with \`url\`/\`headers\`/\`oauth\`; optional \`oauthClientId\`/\`oauthClientSecret\` for a pre-registered client, stored encrypted) |
| \`aiden mcp preset <id>\` | Add a built-in preset |
| \`aiden mcp login <id>\` / \`aiden mcp logout <id>\` | Sign in to an OAuth server in the browser (the URL is printed), or sign out. Sign-ins are stored encrypted |
| \`aiden mcp remove <id>\` | Remove a server and its stored sign-in |
`;
writeFileSync(join(appDir, "docs", "mcp.md"), AIDEN_MCP_DOC);
function patchPiDoc(name, patches) {
  const file = join(appDir, "docs", name);
  let text = readFileSync(file, "utf8");
  for (const [from, to] of patches) {
    const count =
      typeof from === "string"
        ? text.split(from).length - 1
        : (text.match(new RegExp(from.source, `${from.flags.replace("g", "")}g`)) ?? []).length;
    if (count !== 1)
      throw new Error(
        `Pi's docs/${name} changed (${count} matches for ${String(from).slice(0, 60)}); review the Aiden MCP doc patches.`,
      );
    text = text.replace(from, () => to);
  }
  writeFileSync(file, text);
}
patchPiDoc("cli.md", [
  [
    "pi mcp <add|remove|list|login|logout> [options]\n",
    "aiden mcp <list|presets|add|preset|login|logout|remove>\n",
  ],
  [
    "Loads an extension file or directory, or a built-in extension such as `builtin:mcp`, and is repeatable.",
    "Loads an extension file or directory, and is repeatable. Aiden turns Pi's built-in MCP extension off; see [MCP Servers](mcp.md).",
  ],
  [
    "Disables discovered, configured, and built-in extensions. Explicit `-e` paths still load, so `pi -ne -e builtin:mcp` keeps only the built-in MCP support.",
    "Disables discovered, configured, and built-in extensions. Explicit `-e` paths still load.",
  ],
  [
    "Disables the built-in MCP support for this run: no servers connect, and there are no MCP tools or `/mcp`. It does not affect an extension that replaces the built-in MCP support.",
    "Pi's built-in MCP support is always off in Aiden. Aiden's own MCP servers (`aiden-mcp.json`) are not affected.",
  ],
  [
    /\n## MCP commands\n[\s\S]*$/u,
    `\n## MCP commands\n\n${AIDEN_MCP_DOC.split("\n").slice(2).join("\n")}`,
  ],
]);
patchPiDoc("configuration.md", [
  [
    "| `<agent-dir>/mcp.json` | [MCP servers](mcp.md) available in every project. |",
    "| `<agent-dir>/aiden-mcp.json` | Aiden's [MCP servers](mcp.md); Pi's native `mcp.json` is not read. |",
  ],
  ["| `.pi/mcp.json` | Project [MCP servers](mcp.md). |\n", ""],
]);

// Native helpers: prefer checksum-verified prebuilts (AIDEN_NATIVE_PREBUILT_DIR
// or the repo's prebuilt/native/<target> tree) so installs need no C toolchain;
// fall back to compiling from native/ when no prebuilt matches this platform.
mkdirSync(join(appDir, "native"), { recursive: true });
const {
  NATIVE_HELPERS,
  nativeHelperFileHash,
  nativeHelperSourceHash,
  nativeHelperTarget,
  verifyNativeHelper,
} = await import(resolve(pkgDir, "../../scripts/native-helpers.mjs"));
const repositoryRoot = resolve(pkgDir, "../..");
const helperTarget = nativeHelperTarget();
const prebuiltOverride = process.env.AIDEN_NATIVE_PREBUILT_DIR;
if (prebuiltOverride) console.log(`[build] Using AIDEN_NATIVE_PREBUILT_DIR=${prebuiltOverride}`);
const prebuiltDir =
  prebuiltOverride ?? join(repositoryRoot, "prebuilt", "native", helperTarget ?? "none");
// Verify, not just find: manifest target, architecture magic, and per-helper
// sha256 must all agree before a prebuilt is trusted. A stale source hash
// (main.c edited without rebuilding prebuilts) also fails closed.
const prebuiltFailure = (() => {
  if (!helperTarget) return `no target for ${process.platform}/${process.arch}`;
  let manifest;
  try {
    manifest = JSON.parse(readFileSync(join(prebuiltDir, "manifest.json"), "utf8"));
  } catch {
    return "missing or unreadable manifest.json";
  }
  // JSON.parse succeeds for `null`/`"x"`/`5` — only an object can be trusted.
  if (!manifest || typeof manifest !== "object") return "manifest.json is not a JSON object";
  if (manifest.target !== helperTarget)
    return `manifest target ${manifest.target} is not ${helperTarget}`;
  for (const helper of NATIVE_HELPERS) {
    const file = join(prebuiltDir, `aiden-${helper}`);
    if (!existsSync(file)) return `aiden-${helper} is missing`;
    if (!verifyNativeHelper(file)) return `aiden-${helper} failed architecture verification`;
    try {
      if (nativeHelperFileHash(file) !== manifest.helpers?.[helper]?.sha256)
        return `aiden-${helper} checksum mismatch`;
    } catch {
      return `aiden-${helper} is unreadable`;
    }
    const expectedSource = manifest.helpers?.[helper]?.source;
    if (
      expectedSource &&
      existsSync(join(repositoryRoot, "native", helper)) &&
      nativeHelperSourceHash(repositoryRoot, helper) !== expectedSource
    ) {
      return `aiden-${helper} is stale (sources changed since the prebuilt was made)`;
    }
  }
  return undefined;
})();
if (prebuiltFailure === undefined) {
  for (const helper of NATIVE_HELPERS) {
    const staged = join(appDir, `native/aiden-${helper}`);
    cpSync(join(prebuiltDir, `aiden-${helper}`), staged);
    chmodSync(staged, 0o755);
  }
} else if (!helperTarget) {
  // Helpers are optional at runtime — callers fall back to JavaScript.
  console.warn(
    `[build] No native helper target for ${process.platform}/${process.arch}; skipping helpers.`,
  );
} else {
  console.warn(`[build] Prebuilt helpers unusable (${prebuiltFailure}); compiling from source.`);
  for (const helper of NATIVE_HELPERS) {
    const build = spawnSync(
      process.execPath,
      [resolve(pkgDir, `../../scripts/build-${helper}.mjs`)],
      { encoding: "utf8" },
    );
    if (build.status !== 0)
      throw new Error(
        `Native ${helper} build failed: ${build.stderr || build.error?.message || `exit ${build.status}`}`,
      );
    const staged = join(appDir, `native/aiden-${helper}`);
    cpSync(resolve(pkgDir, `../../build/native/aiden-${helper}`), staged);
    chmodSync(staged, 0o755);
  }
}

await vendorGenerativeUiLibraries(resolve(pkgDir, "../.."));
cpSync(resolve(pkgDir, "../../THIRD_PARTY_NOTICES.md"), join(appDir, "THIRD_PARTY_NOTICES.md"));
cpSync(resolve(pkgDir, "../../resources/generative-ui"), join(appDir, "generative-ui"), {
  recursive: true,
  // Never copy .gitignore into dist/app/generative-ui: npm pack honors nested
  // .gitignore files and would strip all four vendored JS/CSS libraries.
  filter: (source) => {
    const name = basename(source);
    return name !== ".gitignore" && name !== ".npmignore";
  },
});
for (const visualAsset of ["chart.umd.min.js", "plotly.min.js", "katex.min.js", "katex.min.css"]) {
  if (!existsSync(join(appDir, "generative-ui", visualAsset))) {
    throw new Error(`Missing vendored generative-ui asset in dist/app: ${visualAsset}`);
  }
}
cpSync(resolve(pkgDir, "../../resources/aiden-help"), join(appDir, "aiden-help"), {
  recursive: true,
});
// Silero VAD model the speech worker uses to trim silence (see speech.ts).
mkdirSync(join(appDir, "speech"), { recursive: true });
cpSync(
  resolve(pkgDir, "../../resources/speech/silero_vad.onnx"),
  join(appDir, "speech", "silero_vad.onnx"),
);
// Read with JSON.parse at runtime; the indentation in the checked-in copy is
// a third of its size.
writeFileSync(
  join(appDir, "model-capabilities.json"),
  JSON.stringify(
    JSON.parse(readFileSync(resolve(pkgDir, "../../resources/model-capabilities.json"), "utf8")),
  ),
);

chmodSync(join(appDir, "cli.js"), 0o755);

// Test-only entry (outside the app root so it never ships in the package):
// the modules the parity suite drives directly.
const testEntriesResult = await build({
  ...commonBuildOptions(),
  entryPoints: { "parity-test-api": join(pkgDir, "src", "parity-test-api.ts") },
  outdir: resolve(pkgDir, "dist"),
  splitting: false,
});
assertNoMcpSdkClient(testEntriesResult.metafile);

// Count everything that ships, not just the bundler's outputs: the copied
// docs, generative-ui libraries, catalog and native helpers are most
// of the bytes.
let files = 0;
let bytes = 0;
for (const entry of readdirSync(appDir, { recursive: true, withFileTypes: true })) {
  if (!entry.isFile()) continue;
  files += 1;
  bytes += statSync(join(entry.parentPath, entry.name)).size;
}
const mib = bytes / (1024 * 1024);
console.log(`Built ${relative(pkgDir, appDir)} (${files} files, ${mib.toFixed(1)} MiB)`);
