// Board Vite dev-server runner core (design mode v2 Phase 6a, S395, S406, S409,
// M-A, M-B, R3 notes 1–5).
//
// Zero third-party npm imports: bundles cleanly into a self-contained ESM
// module (`build/main/design-board-runner.mjs`) executed by standalone `node`.

import fs from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";
import tls from "node:tls";
import { fileURLToPath, pathToFileURL } from "node:url";
import {
  isComponentCanvasFile,
  isComponentExportName,
} from "../../../../renderer/shared/design-canvas/component-card-id.js";
import { isProtectedCredentialPath } from "../../model-file-policy.js";
import { loadConfinedTsconfigPaths } from "./tsconfig-paths-core.js";

/** Mandatory `server.fs.deny` patterns enforced on every board Vite server (Vite defaults + Aiden credential patterns). */
export const BOARD_FS_DENY = [
  ".env",
  ".env.*",
  "*.{crt,pem}",
  "**/.git/**",
  "**/.ssh/**",
  "**/.aws/**",
  "**/.gnupg/**",
  "**/.npmrc",
  "**/.netrc",
] as const;

/** Router/SSR/PWA/legacy Vite plugins stripped so `/__aiden/card` is never hijacked. */
const CONFLICTING_PLUGIN_PREFIXES = [
  "tanstack-router",
  "tanstack-start",
  "react-router",
  "remix",
  "vike",
  "nitro",
  "astro",
  "sveltekit",
  "nuxt",
  "vite-plugin-ssr",
  "vite-plugin-pwa",
  "vite:legacy",
] as const;

const REACT_PLUGIN_NAMES = [
  "vite:react-babel",
  "vite:react-swc",
  "vite:react-oxc",
  "vite:react-refresh",
] as const;

export type VitePluginLike = {
  name?: string;
  enforce?: "pre" | "post";
  config?: unknown;
  configResolved?: unknown;
  configureServer?: unknown;
  resolveId?: unknown;
  load?: unknown;
  transform?: unknown;
  [key: string]: unknown;
};

export type ViteServerLike = {
  config: Record<string, unknown>;
  middlewares: {
    stack: Array<{ route: string; handle: (...args: unknown[]) => unknown }>;
    use: (...args: unknown[]) => unknown;
  };
  httpServer: {
    address(): string | { address: string; family: string; port: number } | null;
  } | null;
  pluginContainer?: {
    resolveId(source: string, importer?: string, options?: unknown): Promise<{ id: string } | null>;
  };
  listen(port?: number): Promise<unknown>;
  close(): Promise<void>;
  transformIndexHtml(url: string, html: string): Promise<string>;
  transformRequest(
    url: string,
  ): Promise<{ code: string; map?: { sources?: string[] } | null } | null>;
};

export type BoardRunnerOptions = {
  mode?: "app-vite" | "bundled-vite";
  workspaceRoot: string;
  appRoot: string;
  cacheDir: string;
  viteEntry: string;
  viteMajor: number;
  port: number;
  setupFile?: string;
  entries?: string[];
  shimsDir?: string;
  reactPluginEntry?: string;
  runtimeNodeModulesDir?: string;
};

export type StartedBoardServer = {
  server: ViteServerLike;
  host: "127.0.0.1";
  port: number;
  origin: string;
  close(): Promise<void>;
};

function isInside(parent: string, child: string): boolean {
  const rel = path.relative(parent, child);
  return rel === "" || (!rel.startsWith("..") && !path.isAbsolute(rel));
}

/** Recursively flattens nested arrays, promises, and falsy entries in Vite `config.plugins` (R3 note 5). */
export async function flattenVitePlugins(raw: unknown): Promise<VitePluginLike[]> {
  const out: VitePluginLike[] = [];
  const visit = async (item: unknown): Promise<void> => {
    const resolved = await item;
    if (!resolved) return;
    if (Array.isArray(resolved)) {
      for (const child of resolved) await visit(child);
      return;
    }
    if (typeof resolved === "object") out.push(resolved as VitePluginLike);
  };
  await visit(raw);
  return out;
}

/** Strips router/SSR/PWA/legacy plugins while keeping React, Tailwind, CSS, and Aiden plugins. */
export function stripConflictingPlugins(plugins: readonly VitePluginLike[]): VitePluginLike[] {
  return plugins.filter((plugin) => {
    const name = typeof plugin.name === "string" ? plugin.name.toLowerCase() : "";
    if (!name) return true;
    return !CONFLICTING_PLUGIN_PREFIXES.some((prefix) => name.startsWith(prefix));
  });
}

/** Whether the flattened plugin list includes any React transform / Fast Refresh plugin (R3 note 5). */
export function hasReactVitePlugin(plugins: readonly VitePluginLike[]): boolean {
  return plugins.some((plugin) => {
    const name = typeof plugin.name === "string" ? plugin.name : "";
    return REACT_PLUGIN_NAMES.some((match) => name === match || name.startsWith(`${match}:`));
  });
}

/**
 * Mirrors 3d's `servedFileGuard` (`resources/design-app-template/vite.config.js:301–319`)
 * verbatim (M-B, R3 note 3): checks both `path.resolve(file)` AND `fs.realpathSync(file)`
 * separately so a symlink inside `node_modules` pointing back at `<ws>/.env` is still
 * refused via its realpath, while Linux `~/.config/Aiden Agent/design-board-cache/...`
 * passes because `unruled` skips credential checks.
 */
export function createBoardServeGuard(input: {
  workspaces: readonly string[];
  served: readonly string[];
  unruled: readonly string[];
  canvasExemptDirs: readonly string[];
}): (file: string) => boolean {
  const { workspaces, served, unruled, canvasExemptDirs } = input;
  const within = (dirs: readonly string[], file: string) => dirs.some((dir) => isInside(dir, file));
  const ruledAway = (file: string, kind: "file" | "directory"): boolean => {
    if (within(unruled, file)) return false;
    const exempt = canvasExemptDirs.find((dir) => isInside(dir, file));
    if (exempt !== undefined) {
      const sub = path.relative(exempt, file);
      if (sub === "") return false;
      return isProtectedCredentialPath(sub, kind);
    }
    const base = workspaces.find((dir) => isInside(dir, file));
    return base !== undefined && isProtectedCredentialPath(path.relative(base, file), kind);
  };
  return (file: string): boolean => {
    let real: string;
    let kind: "file" | "directory";
    try {
      real = fs.realpathSync(file);
      kind = fs.statSync(real).isDirectory() ? "directory" : "file";
    } catch {
      return false;
    }
    if (!within([...served, ...unruled], real)) return true;
    return ruledAway(path.resolve(file), kind) || ruledAway(real, kind);
  };
}

/** Files a request URL may name: `/@fs/` paths, or root/public paths; virtual prefixes pass. */
function requestedFiles(url: string, root: string): string[] | null {
  const pathname = url.split(/[?#]/u)[0] ?? "/";
  let decoded: string;
  try {
    decoded = decodeURIComponent(pathname);
  } catch {
    return null;
  }
  if (decoded.includes("\0")) return null;
  if (decoded.startsWith("/@fs/")) {
    const rest = decoded.slice("/@fs/".length);
    return [path.resolve("/", rest)];
  }
  if (
    decoded.startsWith("/@vite/") ||
    decoded.startsWith("/@id/") ||
    decoded.startsWith("/@react-refresh") ||
    decoded.startsWith("/__aiden/")
  ) {
    return [];
  }
  return [path.join(root, decoded), path.join(root, "public", decoded)];
}

/** Collects lexical `node_modules` dirs walking from `appReal` up to `workspaceReal`, plus their realpaths. */
function collectWorkspaceNodeModules(
  workspaceReal: string,
  appReal: string,
): { lexical: string[]; reals: string[] } {
  const lexical: string[] = [];
  const reals: string[] = [];
  let current = appReal;
  for (let i = 0; i < 64; i += 1) {
    if (!isInside(workspaceReal, current)) break;
    const nm = path.join(current, "node_modules");
    if (fs.existsSync(nm)) {
      lexical.push(nm);
      try {
        const real = fs.realpathSync(nm);
        if (!reals.includes(real)) reals.push(real);
      } catch {
        // skip unreadable link
      }
    }
    if (current === workspaceReal) break;
    const parent = path.dirname(current);
    if (parent === current) break;
    current = parent;
  }
  return { lexical, reals };
}

interface AliasSanitizeContext {
  appReal: string;
  workspaceReal: string;
  fsAllow: readonly string[];
  refused: (file: string) => boolean;
}

function isCandidateAllowed(
  candidate: string,
  allowedDirs: readonly string[],
  refused: (file: string) => boolean,
): boolean {
  if (!allowedDirs.some((dir) => isInside(dir, candidate))) return false;
  if (refused(candidate)) return false;
  try {
    const real = fs.realpathSync(candidate);
    if (!allowedDirs.some((dir) => isInside(dir, real))) return false;
    if (refused(real)) return false;
  } catch {
    // Non-existent prefix path: verify nearest existing ancestor realpath stays inside allowedDirs.
    let ancestor = path.dirname(candidate);
    while (ancestor !== path.dirname(ancestor)) {
      try {
        const ancReal = fs.realpathSync(ancestor);
        if (!allowedDirs.some((dir) => isInside(dir, ancReal))) return false;
        break;
      } catch {
        ancestor = path.dirname(ancestor);
      }
    }
  }
  return true;
}

/**
 * Validates (and for Vite root-relative `/src` aliases, resolves against `appReal`)
 * an alias replacement string so only workspace/fsAllow targets survive (`M1`, `M1-R2`).
 */
function resolveSafeAliasReplacement(
  replacement: unknown,
  ctx: AliasSanitizeContext,
  isRegex = false,
): { ok: true; replacement: string } | { ok: false } {
  if (typeof replacement !== "string") return { ok: false };
  const trimmed = replacement.trim();
  if (!trimmed) return { ok: true, replacement };
  const probe = isRegex ? trimmed.replace(/\$\$/gu, "$") : trimmed;
  if (probe.startsWith("file:")) {
    try {
      const candidate = fileURLToPath(probe);
      return isCandidateAllowed(candidate, ctx.fsAllow, ctx.refused)
        ? { ok: true, replacement }
        : { ok: false };
    } catch {
      return { ok: false };
    }
  }
  if (probe.startsWith("/@fs/")) {
    const candidate = path.resolve("/", probe.slice("/@fs/".length));
    return isCandidateAllowed(candidate, ctx.fsAllow, ctx.refused)
      ? { ok: true, replacement }
      : { ok: false };
  }
  if (probe.startsWith(".")) {
    const candidate = path.resolve(ctx.appReal, probe);
    return isCandidateAllowed(candidate, ctx.fsAllow, ctx.refused)
      ? { ok: true, replacement }
      : { ok: false };
  }
  if (path.isAbsolute(probe)) {
    const direct = path.resolve(probe);
    if (isCandidateAllowed(direct, ctx.fsAllow, ctx.refused)) {
      return { ok: true, replacement };
    }
    // M1-R2: mirror Vite's root-relative alias resolution (e.g. `{ "@": "/src" }`) by pinning
    // existing in-workspace targets to `appReal/...` while still rejecting OS-root escapes.
    const rootRel = path.resolve(ctx.appReal, probe.replace(/^\/+/u, ""));
    if (
      isInside(ctx.workspaceReal, rootRel) &&
      fs.existsSync(rootRel) &&
      isCandidateAllowed(rootRel, [ctx.workspaceReal], ctx.refused)
    ) {
      return { ok: true, replacement: probe.endsWith("/") ? `${rootRel}${path.sep}` : rootRel };
    }
    return { ok: false };
  }
  return { ok: true, replacement };
}

function isAliasReplacementSafe(
  replacement: unknown,
  ctx: AliasSanitizeContext,
  isRegex = false,
): boolean {
  return resolveSafeAliasReplacement(replacement, ctx, isRegex).ok;
}

function sanitizeResolveAlias(rawAlias: unknown, ctx: AliasSanitizeContext): unknown {
  if (!rawAlias) return rawAlias;
  if (Array.isArray(rawAlias)) {
    const out: unknown[] = [];
    for (const entry of rawAlias) {
      if (!entry || typeof entry !== "object") continue;
      const rec = entry as Record<string, unknown>;
      const checked = resolveSafeAliasReplacement(rec.replacement, ctx, rec.find instanceof RegExp);
      if (checked.ok) {
        out.push(
          checked.replacement === rec.replacement
            ? rec
            : { ...rec, replacement: checked.replacement },
        );
      } else {
        process.stderr.write(`AIDEN_BOARD_WARN alias-dropped ${String(rec.find ?? "")}\n`);
      }
    }
    return out;
  }
  if (typeof rawAlias === "object") {
    const out: Record<string, string> = {};
    for (const [k, v] of Object.entries(rawAlias as Record<string, unknown>)) {
      const checked = resolveSafeAliasReplacement(v, ctx);
      if (checked.ok) {
        out[k] = checked.replacement;
      } else {
        process.stderr.write(`AIDEN_BOARD_WARN alias-dropped ${k}\n`);
      }
    }
    return out;
  }
  return undefined;
}

const DISABLED_ENV_PREFIX = "__AIDEN_DISABLED_ENV_PREFIX__";
const BUNDLED_PROCESS_ENV_DEFINE = JSON.stringify({ NODE_ENV: "development" });

/**
 * Verifies resolved Vite config matches all required board safety invariants.
 * Throws `Error("board-config-refused: ...")` on any mismatch (M-A, R3 note 2, M1, M2, m7).
 */
export function assertResolvedBoardConfig(
  cfg: Record<string, unknown>,
  expected: {
    cacheDir: string;
    appReal?: string;
    workspaceReal?: string;
    publicDir?: string | false;
    envDir?: string | false;
    bundledVite?: boolean;
    fsAllow?: readonly string[];
    refused?: (file: string) => boolean;
  },
): void {
  const server = (cfg.server ?? {}) as Record<string, unknown>;
  if (cfg.base !== "/") throw new Error(`board-config-refused: base=${String(cfg.base)}`);
  if (
    typeof cfg.cacheDir !== "string" ||
    path.resolve(cfg.cacheDir) !== path.resolve(expected.cacheDir)
  ) {
    throw new Error(`board-config-refused: cacheDir=${String(cfg.cacheDir)}`);
  }
  if (expected.publicDir !== undefined) {
    const pub = cfg.publicDir;
    const isOff = pub === false || pub === "";
    if (expected.publicDir === false) {
      if (!isOff) throw new Error(`board-config-refused: publicDir=${String(pub)}`);
    } else if (
      !isOff &&
      (typeof pub !== "string" || path.resolve(pub) !== path.resolve(expected.publicDir))
    ) {
      throw new Error(`board-config-refused: publicDir=${String(pub)}`);
    }
  }
  const expectedEnvDir = expected.envDir !== undefined ? expected.envDir : expected.appReal;
  if (expectedEnvDir === false) {
    if (cfg.envDir !== false) {
      throw new Error(`board-config-refused: envDir=${String(cfg.envDir)}`);
    }
  } else if (expectedEnvDir !== undefined) {
    if (
      typeof cfg.envDir !== "string" ||
      path.resolve(cfg.envDir) !== path.resolve(expectedEnvDir)
    ) {
      throw new Error(`board-config-refused: envDir=${String(cfg.envDir)}`);
    }
  }
  if (expected.bundledVite === true) {
    const defineObj =
      cfg.define && typeof cfg.define === "object" ? (cfg.define as Record<string, unknown>) : null;
    if (!defineObj || defineObj["process.env"] !== BUNDLED_PROCESS_ENV_DEFINE) {
      throw new Error(
        `board-config-refused: define.process.env=${String(defineObj?.["process.env"])}`,
      );
    }
    if (cfg.envPrefix !== DISABLED_ENV_PREFIX) {
      throw new Error(`board-config-refused: envPrefix=${String(cfg.envPrefix)}`);
    }
  }
  if (server.host !== "127.0.0.1")
    throw new Error(`board-config-refused: host=${String(server.host)}`);
  if (server.https) throw new Error("board-config-refused: https");
  const proxy = server.proxy;
  if (proxy && typeof proxy === "object" && Object.keys(proxy).length > 0) {
    throw new Error("board-config-refused: proxy");
  }
  if (server.open) throw new Error("board-config-refused: open");
  if (server.cors) throw new Error("board-config-refused: cors");
  if (server.allowedHosts === true) {
    throw new Error("board-config-refused: allowedHosts");
  }
  if (Array.isArray(server.allowedHosts)) {
    const loopbackHosts = new Set(["127.0.0.1", "localhost", "::1", "[::1]"]);
    for (const host of server.allowedHosts) {
      if (typeof host !== "string" || !loopbackHosts.has(host.toLowerCase())) {
        throw new Error(`board-config-refused: allowedHosts=${String(host)}`);
      }
    }
  }
  if (
    server.headers &&
    typeof server.headers === "object" &&
    Object.keys(server.headers as Record<string, unknown>).length > 0
  ) {
    throw new Error("board-config-refused: headers");
  }
  if (server.origin) {
    throw new Error(`board-config-refused: origin=${String(server.origin)}`);
  }
  const ws = server.ws;
  if (ws !== undefined && ws !== false) {
    if (
      typeof ws !== "object" ||
      ws === null ||
      (ws as Record<string, unknown>).host !== "127.0.0.1"
    ) {
      throw new Error("board-config-refused: ws");
    }
  }
  const hmr = server.hmr;
  if (
    hmr !== false &&
    (!hmr || typeof hmr !== "object" || (hmr as Record<string, unknown>).host !== "127.0.0.1")
  ) {
    throw new Error("board-config-refused: hmr");
  }
  if (expected.fsAllow !== undefined) {
    const fsCfg = (server.fs && typeof server.fs === "object" ? server.fs : null) as Record<
      string,
      unknown
    > | null;
    if (!fsCfg || fsCfg.strict !== true) throw new Error("board-config-refused: fs.strict");
    if (!Array.isArray(fsCfg.allow)) throw new Error("board-config-refused: fs.allow");
    for (const entry of fsCfg.allow) {
      if (typeof entry !== "string") throw new Error("board-config-refused: fs.allow");
      const resolvedEntry = path.resolve(entry);
      if (!expected.fsAllow.some((dir) => isInside(dir, resolvedEntry))) {
        throw new Error(`board-config-refused: fs.allow=${resolvedEntry}`);
      }
    }
    if (!Array.isArray(fsCfg.deny)) throw new Error("board-config-refused: fs.deny");
    const denySet = new Set(fsCfg.deny.filter((d): d is string => typeof d === "string"));
    for (const reqDeny of BOARD_FS_DENY) {
      if (!denySet.has(reqDeny))
        throw new Error(`board-config-refused: fs.deny missing ${reqDeny}`);
    }
  }
  if (
    expected.appReal !== undefined &&
    expected.fsAllow !== undefined &&
    expected.refused !== undefined
  ) {
    const resolveCfg = (
      cfg.resolve && typeof cfg.resolve === "object" ? cfg.resolve : null
    ) as Record<string, unknown> | null;
    const rawAlias = resolveCfg?.alias;
    const ctx: AliasSanitizeContext = {
      appReal: expected.appReal,
      workspaceReal: expected.workspaceReal ?? expected.appReal,
      fsAllow: expected.fsAllow,
      refused: expected.refused,
    };
    if (Array.isArray(rawAlias)) {
      for (const entry of rawAlias) {
        if (!entry || typeof entry !== "object") continue;
        const rec = entry as Record<string, unknown>;
        if (!isAliasReplacementSafe(rec.replacement, ctx, rec.find instanceof RegExp)) {
          throw new Error(`board-config-refused: resolve.alias=${String(rec.replacement)}`);
        }
      }
    } else if (rawAlias && typeof rawAlias === "object") {
      for (const value of Object.values(rawAlias as Record<string, unknown>)) {
        if (!isAliasReplacementSafe(value, ctx)) {
          throw new Error(`board-config-refused: resolve.alias=${String(value)}`);
        }
      }
    }
  }
}

/**
 * Verifies `httpServer` is NOT TLS (`tls.Server`) and is bound strictly to `127.0.0.1`
 * (and `expectedPort` when > 0). Throws `board-config-refused` otherwise (M-A, R3 note 2).
 */
export function assertListeningLoopback(
  httpServer: ViteServerLike["httpServer"],
  expectedPort: number,
): { host: "127.0.0.1"; port: number } {
  if (!httpServer) throw new Error("board-config-refused: missing httpServer");
  if (httpServer instanceof tls.Server) throw new Error("board-config-refused: tls server");
  const addr = httpServer.address();
  if (!addr || typeof addr === "string") throw new Error("board-config-refused: non-tcp address");
  if (addr.address !== "127.0.0.1")
    throw new Error(`board-config-refused: non-loopback ${addr.address}`);
  if (expectedPort > 0 && addr.port !== expectedPort) {
    throw new Error(`board-config-refused: port ${addr.port} !== ${expectedPort}`);
  }
  return { host: "127.0.0.1", port: addr.port };
}

function escapeHtml(text: string): string {
  return text
    .replace(/&/gu, "&amp;")
    .replace(/</gu, "&lt;")
    .replace(/>/gu, "&gt;")
    .replace(/"/gu, "&quot;");
}

function buildCardEntryModule(input: {
  componentAbs: string;
  exportName: string;
  setupAbs?: string;
}): string {
  const compSpec = JSON.stringify(`/@fs/${input.componentAbs.replace(/^\/+/u, "")}`);
  const exportJson = JSON.stringify(input.exportName);
  const setupImport = input.setupAbs
    ? `import * as AidenSetupMod from ${JSON.stringify(`/@fs/${input.setupAbs.replace(/^\/+/u, "")}`)};`
    : "const AidenSetupMod = null;";

  return `import React from "react";
import { createRoot } from "react-dom/client";
import * as AidenCardMod from ${compSpec};
${setupImport}

const Card = AidenCardMod[${exportJson}];
const Setup = AidenSetupMod ? (AidenSetupMod.default ?? AidenSetupMod.CanvasSetup ?? AidenSetupMod.Setup ?? null) : null;

class CardErrorBoundary extends React.Component {
  constructor(props) { super(props); this.state = { error: null }; }
  static getDerivedStateFromError(error) { return { error }; }
  componentDidCatch(error) {
    const err = error instanceof Error ? error : new Error(String(error));
    const entry = { message: err.message || String(error), stack: err.stack || null, reported: false, reportedAfterReady: false };
    window.__aidenLastCardError = entry;
    queueMicrotask(() => {
      if (!entry.reported) throw err;
    });
  }
  render() {
    if (this.state.error) {
      return React.createElement(
        "div",
        { "data-aiden-card-error": "1", style: { padding: "12px", fontFamily: "system-ui, sans-serif", fontSize: "12px", color: "#b91c1c" } },
        String(this.state.error?.message || this.state.error),
      );
    }
    return this.props.children;
  }
}

function Mount() {
  const readScheme = () => {
    const root = document.documentElement;
    if (root && (root.classList.contains("dark") || root.getAttribute("data-theme") === "dark")) {
      return "dark";
    }
    return window.matchMedia && window.matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
  };
  const [scheme, setScheme] = React.useState(readScheme);
  React.useEffect(() => {
    const sync = () => setScheme(readScheme());
    sync();
    const mq = window.matchMedia && window.matchMedia("(prefers-color-scheme: dark)");
    mq?.addEventListener?.("change", sync);
    const mo = typeof MutationObserver !== "undefined" ? new MutationObserver(sync) : null;
    if (mo && document.documentElement) {
      mo.observe(document.documentElement, { attributes: true, attributeFilter: ["class", "data-theme"] });
    }
    return () => {
      mq?.removeEventListener?.("change", sync);
      mo?.disconnect();
    };
  }, []);
  if (typeof Card !== "function") {
    throw new Error("Export " + ${exportJson} + " is not a React component function.");
  }
  const inner = React.createElement(Card, null);
  const wrapped = Setup ? React.createElement(Setup, { colorScheme: scheme }, inner) : inner;
  return React.createElement(CardErrorBoundary, null, wrapped);
}

const el = document.getElementById("aiden-card-root");
if (el) {
  const root = el.__aidenRoot || (el.__aidenRoot = createRoot(el));
  root.render(React.createElement(Mount, null));
}
if (import.meta.hot) {
  import.meta.hot.accept();
}
`;
}

/** Tries to load the app's own `@vitejs/plugin-react` or `@vitejs/plugin-react-swc` confined to workspaceReal. */
async function tryResolveAppReactPlugin(
  workspaceReal: string,
  appReal: string,
): Promise<VitePluginLike[] | null> {
  const req = createRequire(path.join(appReal, "package.json"));
  for (const pkg of ["@vitejs/plugin-react", "@vitejs/plugin-react-swc"]) {
    let resolved: string;
    try {
      resolved = req.resolve(pkg);
    } catch {
      continue;
    }
    // Check lexical resolution stayed inside workspaceReal's node_modules
    if (!isInside(workspaceReal, resolved)) {
      const { reals } = collectWorkspaceNodeModules(workspaceReal, appReal);
      if (!reals.some((r) => isInside(r, resolved))) continue;
    }
    try {
      const mod = (await import(pathToFileURL(resolved).href)) as { default?: () => unknown };
      if (typeof mod.default === "function") {
        return await flattenVitePlugins(mod.default());
      }
    } catch {
      continue;
    }
  }
  return null;
}

const SHIMMED_NEXT_MAP: Readonly<Record<string, string>> = {
  "next/link": "link.mjs",
  "next/image": "image.mjs",
  "next/navigation": "navigation.mjs",
  "next/router": "router.mjs",
  "next/head": "head.mjs",
  "next/dynamic": "dynamic.mjs",
  "next/script": "script.mjs",
  "next/font/local": "font.mjs",
  "next/font/google": "font.mjs",
};

const VIRTUAL_NEXT_UNSUPPORTED_PREFIX = "\0aiden-next-unsupported:";

function isIdentStart(ch: string): boolean {
  const c = ch.charCodeAt(0);
  return (c >= 65 && c <= 90) || (c >= 97 && c <= 122) || c === 95 || c === 36;
}

function isIdentPart(ch: string): boolean {
  const c = ch.charCodeAt(0);
  return isIdentStart(ch) || (c >= 48 && c <= 57);
}

function isWs(ch: string): boolean {
  return ch === " " || ch === "\t" || ch === "\r" || ch === "\n" || ch === "\f" || ch === "\v";
}

function skipWsAndComments(code: string, start: number): number {
  let i = start;
  while (i < code.length) {
    const ch = code[i]!;
    if (isWs(ch)) {
      i += 1;
      continue;
    }
    if (ch === "/" && code[i + 1] === "/") {
      i += 2;
      while (i < code.length && code[i] !== "\n" && code[i] !== "\r") i += 1;
      continue;
    }
    if (ch === "/" && code[i + 1] === "*") {
      i += 2;
      while (i < code.length && !(code[i] === "*" && code[i + 1] === "/")) i += 1;
      if (i < code.length) i += 2;
      continue;
    }
    break;
  }
  return i;
}

function readIdent(code: string, start: number): { value: string; end: number } | null {
  if (start >= code.length || !isIdentStart(code[start]!)) return null;
  let i = start + 1;
  while (i < code.length && isIdentPart(code[i]!)) i += 1;
  return { value: code.slice(start, i), end: i };
}

function readQuotedString(code: string, start: number): { value: string; end: number } | null {
  const quote = code[start];
  if (quote !== '"' && quote !== "'") return null;
  let i = start + 1;
  let value = "";
  while (i < code.length) {
    const ch = code[i]!;
    if (ch === "\\") {
      if (i + 1 < code.length) {
        value += code[i + 1]!;
        i += 2;
      } else {
        return null;
      }
      continue;
    }
    if (ch === quote) {
      return { value, end: i + 1 };
    }
    if (ch === "\n" || ch === "\r") return null;
    value += ch;
    i += 1;
  }
  return null;
}

/**
 * Strictly O(n) single-pass rewriter for `next/font/google` imports (S421).
 * Skips comments, string literals, and template literals, and rewrites named,
 * aliased, multiline, and namespace imports into deterministic local font stubs.
 */
export function rewriteNextFontGoogleImports(code: string): string {
  if (!code.includes("next/font/google")) return code;

  const out: string[] = [];
  let changed = false;
  let helperCounter = 0;
  let i = 0;

  while (i < code.length) {
    const ch = code[i]!;

    // Line comment
    if (ch === "/" && code[i + 1] === "/") {
      const start = i;
      i += 2;
      while (i < code.length && code[i] !== "\n" && code[i] !== "\r") i += 1;
      out.push(code.slice(start, i));
      continue;
    }

    // Block comment
    if (ch === "/" && code[i + 1] === "*") {
      const start = i;
      i += 2;
      while (i < code.length && !(code[i] === "*" && code[i + 1] === "/")) i += 1;
      if (i < code.length) i += 2;
      out.push(code.slice(start, i));
      continue;
    }

    // Single or double quoted string literal
    if (ch === '"' || ch === "'") {
      const start = i;
      const quote = ch;
      i += 1;
      while (i < code.length) {
        const c = code[i]!;
        if (c === "\\") {
          i += Math.min(2, code.length - i);
          continue;
        }
        i += 1;
        if (c === quote) break;
      }
      out.push(code.slice(start, i));
      continue;
    }

    // Template literal
    if (ch === "`") {
      const start = i;
      i += 1;
      while (i < code.length) {
        const c = code[i]!;
        if (c === "\\") {
          i += Math.min(2, code.length - i);
          continue;
        }
        i += 1;
        if (c === "`") break;
      }
      out.push(code.slice(start, i));
      continue;
    }

    // Candidate `import` keyword
    if (
      ch === "i" &&
      code.startsWith("import", i) &&
      (i === 0 || (!isIdentPart(code[i - 1]!) && code[i - 1] !== ".")) &&
      (i + 6 >= code.length || !isIdentPart(code[i + 6]!))
    ) {
      const stmtStart = i;
      let pos = skipWsAndComments(code, i + 6);

      // Skip `import type ...`
      const maybeType = readIdent(code, pos);
      if (maybeType && maybeType.value === "type") {
        const afterType = skipWsAndComments(code, maybeType.end);
        if (code[afterType] === "{" || code[afterType] === "*") {
          out.push(code.slice(stmtStart, maybeType.end));
          i = maybeType.end;
          continue;
        }
      }

      // Case A: `import { ... } from "next/font/google"`
      if (code[pos] === "{") {
        pos += 1;
        const specifiers: Array<{ imported: string; local: string }> = [];
        let ok = true;
        while (pos < code.length) {
          pos = skipWsAndComments(code, pos);
          if (code[pos] === "}") {
            pos += 1;
            break;
          }
          const first = readIdent(code, pos);
          if (!first) {
            ok = false;
            break;
          }
          pos = skipWsAndComments(code, first.end);
          let isTypeSpec = false;
          let imported = first.value;
          if (first.value === "type" && pos < code.length && isIdentStart(code[pos]!)) {
            const actual = readIdent(code, pos);
            if (actual && actual.value !== "as") {
              isTypeSpec = true;
              imported = actual.value;
              pos = skipWsAndComments(code, actual.end);
            }
          }
          let local = imported;
          const maybeAs = readIdent(code, pos);
          if (maybeAs && maybeAs.value === "as") {
            pos = skipWsAndComments(code, maybeAs.end);
            const alias = readIdent(code, pos);
            if (!alias) {
              ok = false;
              break;
            }
            local = alias.value;
            pos = skipWsAndComments(code, alias.end);
          }
          if (!isTypeSpec) {
            specifiers.push({ imported, local });
          }
          if (code[pos] === ",") {
            pos += 1;
            continue;
          }
          if (code[pos] === "}") {
            pos += 1;
            break;
          }
          ok = false;
          break;
        }

        if (ok && specifiers.length > 0) {
          pos = skipWsAndComments(code, pos);
          const fromKw = readIdent(code, pos);
          if (fromKw && fromKw.value === "from") {
            pos = skipWsAndComments(code, fromKw.end);
            const modStr = readQuotedString(code, pos);
            if (
              modStr &&
              (modStr.value === "next/font/google" || modStr.value === "next/font/google.js")
            ) {
              pos = modStr.end;
              const afterSemi = skipWsAndComments(code, pos);
              if (code[afterSemi] === ";") pos = afterSemi + 1;
              const fnAlias = `__aidenGF_${helperCounter}`;
              helperCounter += 1;
              const decls = specifiers
                .map((s) => `const ${s.local} = ${fnAlias}(${JSON.stringify(s.imported)});`)
                .join(" ");
              out.push(
                `import { __aidenCreateGoogleFont as ${fnAlias} } from "next/font/google"; ${decls}`,
              );
              changed = true;
              i = pos;
              continue;
            }
          }
        }

        out.push(code.slice(stmtStart, Math.max(stmtStart + 6, pos)));
        i = Math.max(stmtStart + 6, pos);
        continue;
      }

      // Case B: `import * as fonts from "next/font/google"`
      if (code[pos] === "*") {
        pos = skipWsAndComments(code, pos + 1);
        const asKw = readIdent(code, pos);
        if (asKw && asKw.value === "as") {
          pos = skipWsAndComments(code, asKw.end);
          const nsIdent = readIdent(code, pos);
          if (nsIdent) {
            pos = skipWsAndComments(code, nsIdent.end);
            const fromKw = readIdent(code, pos);
            if (fromKw && fromKw.value === "from") {
              pos = skipWsAndComments(code, fromKw.end);
              const modStr = readQuotedString(code, pos);
              if (
                modStr &&
                (modStr.value === "next/font/google" || modStr.value === "next/font/google.js")
              ) {
                pos = modStr.end;
                const afterSemi = skipWsAndComments(code, pos);
                if (code[afterSemi] === ";") pos = afterSemi + 1;
                out.push(
                  `import { __aidenGoogleFontNamespace as ${nsIdent.value} } from "next/font/google";`,
                );
                changed = true;
                i = pos;
                continue;
              }
            }
          }
        }

        out.push(code.slice(stmtStart, Math.max(stmtStart + 6, pos)));
        i = Math.max(stmtStart + 6, pos);
        continue;
      }

      out.push("import");
      i += 6;
      continue;
    }

    out.push(ch);
    i += 1;
  }

  return changed ? out.join("") : code;
}

/**
 * Loads the app's Vite config (or starts Aiden's bundled Vite runner for Next.js),
 * applies sanitization + hostile-plugin backstops + 3d-style `servedFileGuard` +
 * Next.js shims / Remix/React-Router JSX fallback, starts Vite on `127.0.0.1:<port>`,
 * and verifies `server.config`, `stack[0]`, and `httpServer.address()`.
 */
export async function startBoardViteServer(
  options: BoardRunnerOptions,
): Promise<StartedBoardServer> {
  const mode = options.mode ?? "app-vite";
  const isBundledVite = mode === "bundled-vite";

  const workspaceReal = fs.realpathSync(options.workspaceRoot);
  const appReal = fs.realpathSync(options.appRoot);
  const cacheReal = fs.realpathSync(options.cacheDir);

  const viteEntryReal = fs.realpathSync(options.viteEntry);
  // Walk up from viteEntryReal to vite package root
  let vitePkgDir = path.dirname(viteEntryReal);
  for (let i = 0; i < 8; i += 1) {
    if (fs.existsSync(path.join(vitePkgDir, "package.json"))) break;
    const parent = path.dirname(vitePkgDir);
    if (parent === vitePkgDir) break;
    vitePkgDir = parent;
  }
  const viteClientReal = path.join(vitePkgDir, "dist", "client");

  let shimsReal: string | undefined;
  let reactPluginReal: string | undefined;
  let runtimeNodeModulesReal: string | undefined;
  if (isBundledVite) {
    if (!options.shimsDir || !options.reactPluginEntry || !options.runtimeNodeModulesDir) {
      throw new Error("board-config-refused: missing bundled-vite runtime paths");
    }
    shimsReal = fs.realpathSync(options.shimsDir);
    runtimeNodeModulesReal = fs.realpathSync(options.runtimeNodeModulesDir);
    reactPluginReal = fs.realpathSync(options.reactPluginEntry);
    if (!isInside(runtimeNodeModulesReal, reactPluginReal)) {
      throw new Error("board-config-refused: reactPluginEntry outside runtimeNodeModulesDir");
    }
  }

  const { lexical: nmLex, reals: nmReals } = collectWorkspaceNodeModules(workspaceReal, appReal);
  const canvasExemptDirs = [path.join(appReal, ".aiden", "canvas")];
  if (appReal !== workspaceReal)
    canvasExemptDirs.push(path.join(workspaceReal, ".aiden", "canvas"));

  const unruled = [cacheReal, ...nmLex, ...nmReals, viteClientReal];
  if (shimsReal) unruled.push(shimsReal);
  if (runtimeNodeModulesReal) unruled.push(runtimeNodeModulesReal);

  const refused = createBoardServeGuard({
    workspaces: [workspaceReal],
    served: [workspaceReal],
    unruled,
    canvasExemptDirs,
  });

  // Main M4: setupFile MUST be an already-resolved absolute path inside workspaceReal.
  let setupAbs: string | undefined;
  if (options.setupFile) {
    if (!path.isAbsolute(options.setupFile)) {
      throw new Error(`board-config-refused: relative setupFile=${options.setupFile}`);
    }
    setupAbs = fs.realpathSync(options.setupFile);
    if (!isInside(workspaceReal, setupAbs) || refused(setupAbs)) {
      throw new Error(`board-config-refused: setupFile outside workspace`);
    }
  }

  const fsAllow = [
    ...new Set([
      workspaceReal,
      cacheReal,
      viteClientReal,
      ...nmReals,
      ...(shimsReal ? [shimsReal] : []),
      ...(runtimeNodeModulesReal ? [runtimeNodeModulesReal] : []),
    ]),
  ];

  // Main M1: pin publicDir to appReal/public ONLY if it exists inside workspaceReal (never outside).
  const candidatePublicDir = path.join(appReal, "public");
  let safePublicDir: string | false = false;
  try {
    if (fs.existsSync(candidatePublicDir)) {
      const realPub = fs.realpathSync(candidatePublicDir);
      if (isInside(workspaceReal, realPub) && !refused(candidatePublicDir)) {
        safePublicDir = realPub;
      }
    }
  } catch {
    safePublicDir = false;
  }

  const aliasCtx: AliasSanitizeContext = { appReal, workspaceReal, fsAllow, refused };
  const expectedConfig: Parameters<typeof assertResolvedBoardConfig>[1] = {
    cacheDir: cacheReal,
    appReal,
    workspaceReal,
    publicDir: safePublicDir,
    envDir: isBundledVite ? false : appReal,
    bundledVite: isBundledVite,
    fsAllow,
    refused,
  };

  const viteMod = (await import(pathToFileURL(viteEntryReal).href)) as {
    loadConfigFromFile(
      configEnv: { command: string; mode: string },
      configFile?: string,
      configRoot?: string,
    ): Promise<{ config: Record<string, unknown> } | null>;
    createServer(inlineConfig: Record<string, unknown>): Promise<ViteServerLike>;
  };

  let loadedConfig: Record<string, unknown> = {};
  let userPlugins: VitePluginLike[] = [];
  let useBuiltinJsxTransform = false;
  let bundledTsconfigAliases: Array<{ find: RegExp; replacement: string }> = [];

  if (isBundledVite) {
    // S421: bundled-vite never loads vite.config.* or next.config.*.
    let reactMod: { default?: () => unknown };
    try {
      reactMod = (await import(pathToFileURL(reactPluginReal!).href)) as {
        default?: () => unknown;
      };
    } catch (error) {
      throw new Error(`board-config-load-failed: ${String((error as Error)?.message ?? error)}`);
    }
    if (typeof reactMod.default !== "function") {
      throw new Error(
        "board-config-load-failed: bundled @vitejs/plugin-react missing default export",
      );
    }
    userPlugins = await flattenVitePlugins(reactMod.default());

    const tsconfigRes = loadConfinedTsconfigPaths(workspaceReal, appReal, refused);
    for (const droppedPattern of tsconfigRes.dropped) {
      process.stderr.write(`AIDEN_BOARD_WARN alias-dropped ${droppedPattern}\n`);
    }
    bundledTsconfigAliases = tsconfigRes.aliases;
  } else {
    try {
      const loaded = await viteMod.loadConfigFromFile(
        { command: "serve", mode: "development" },
        undefined,
        appReal,
      );
      if (loaded?.config && typeof loaded.config === "object") {
        loadedConfig = loaded.config;
      }
    } catch (error) {
      // Main m3: distinguish config syntax/import failures from hostile plugin tampering
      throw new Error(`board-config-load-failed: ${String((error as Error)?.message ?? error)}`);
    }

    const rawPlugins = await flattenVitePlugins(loadedConfig.plugins);
    userPlugins = stripConflictingPlugins(rawPlugins);

    if (!hasReactVitePlugin(userPlugins)) {
      const resolvedReact = await tryResolveAppReactPlugin(workspaceReal, appReal);
      if (resolvedReact && resolvedReact.length > 0) {
        userPlugins = [...userPlugins, ...resolvedReact];
      } else {
        // R3 note 1: Remix-Vite & React Router v7 apps have no @vitejs/plugin-react;
        // fall back cleanly to Vite's built-in automatic JSX dev transform.
        useBuiltinJsxTransform = true;
      }
    }
  }

  // Middleware function reference we assert at stack[0] before listen()
  const guardHandle = (
    req: { url?: string },
    res: { statusCode: number; setHeader(k: string, v: string): void; end(b?: string): void },
    next: () => void,
  ) => {
    const files = requestedFiles(req.url ?? "/", appReal);
    if (files === null) {
      res.statusCode = 400;
      res.end();
      return;
    }
    if (files.some(refused)) {
      res.statusCode = 403;
      res.setHeader("Content-Type", "text/plain; charset=utf-8");
      res.end("Aiden's component board doesn't serve this file.");
      return;
    }
    next();
  };

  const aidenGuardPlugin: VitePluginLike = {
    name: "aiden-board-serve-guard",
    enforce: "pre",
    configureServer: {
      order: "pre",
      handler(server: ViteServerLike) {
        server.middlewares.stack.unshift({
          route: "",
          handle: guardHandle as (...args: unknown[]) => unknown,
        });
      },
    },
    load: {
      order: "pre",
      handler(id: string) {
        if (id.startsWith("\0")) return null;
        let file = id.split("?")[0] ?? "";
        if (file.startsWith("/@fs/")) {
          file = path.resolve("/", file.slice("/@fs/".length));
        }
        if (path.isAbsolute(file) && refused(file)) {
          throw new Error("Aiden board server refuses to load this file.");
        }
        return null;
      },
    },
  };

  const VIRTUAL_ENTRY_PREFIX = "\0aiden-card-entry:";
  const aidenCardPlugin: VitePluginLike = {
    name: "aiden-board-card",
    enforce: "pre",
    configureServer(server: ViteServerLike) {
      server.middlewares.use(
        async (
          req: { url?: string; method?: string },
          res: { statusCode: number; setHeader(k: string, v: string): void; end(b?: string): void },
          next: () => void,
        ) => {
          const url = req.url ?? "/";
          if (!url.startsWith("/__aiden/card?") && url !== "/__aiden/card") {
            next();
            return;
          }
          const parsed = new URL(url, "http://127.0.0.1");
          if (parsed.pathname !== "/__aiden/card") {
            next();
            return;
          }
          const file = parsed.searchParams.get("file");
          const exportName = parsed.searchParams.get("export");
          if (!isComponentCanvasFile(file) || !isComponentExportName(exportName)) {
            res.statusCode = 400;
            res.setHeader("Content-Type", "text/plain; charset=utf-8");
            res.end("Invalid component card parameters.");
            return;
          }
          const absFile = path.join(appReal, ...file.split("/"));
          if (!fs.existsSync(absFile)) {
            res.statusCode = 404;
            res.setHeader("Content-Type", "text/plain; charset=utf-8");
            res.end("Component canvas file not found.");
            return;
          }
          if (refused(absFile)) {
            res.statusCode = 403;
            res.setHeader("Content-Type", "text/plain; charset=utf-8");
            res.end("Aiden's component board doesn't serve this file.");
            return;
          }
          const entryUrl = `/__aiden/card-entry?file=${encodeURIComponent(file)}&export=${encodeURIComponent(exportName)}`;
          const rawHtml = `<!doctype html>
<html>
  <head>
    <meta charset="utf-8" />
    <meta name="viewport" content="width=device-width, initial-scale=1" />
    <title>${escapeHtml(exportName)}</title>
    <style>html,body{margin:0;padding:0;}</style>
  </head>
  <body>
    <div id="aiden-card-root"></div>
    <script type="module" src="${escapeHtml(entryUrl)}"></script>
  </body>
</html>`;
          try {
            const html = await server.transformIndexHtml(url, rawHtml);
            res.statusCode = 200;
            res.setHeader("Content-Type", "text/html; charset=utf-8");
            res.end(html);
          } catch (error) {
            res.statusCode = 500;
            res.setHeader("Content-Type", "text/plain; charset=utf-8");
            res.end(String((error as Error)?.message ?? error));
          }
        },
      );
    },
    resolveId(id: string) {
      if (!id.startsWith("/__aiden/card-entry?")) return null;
      const parsed = new URL(id, "http://127.0.0.1");
      const file = parsed.searchParams.get("file");
      const exportName = parsed.searchParams.get("export");
      if (!isComponentCanvasFile(file) || !isComponentExportName(exportName)) return null;
      return `${VIRTUAL_ENTRY_PREFIX}${encodeURIComponent(file)}:${encodeURIComponent(exportName)}`;
    },
    load(id: string) {
      if (!id.startsWith(VIRTUAL_ENTRY_PREFIX)) return null;
      const rest = id.slice(VIRTUAL_ENTRY_PREFIX.length);
      const sep = rest.indexOf(":");
      if (sep < 0) return null;
      const file = decodeURIComponent(rest.slice(0, sep));
      const exportName = decodeURIComponent(rest.slice(sep + 1));
      if (!isComponentCanvasFile(file) || !isComponentExportName(exportName)) return null;
      const absFile = path.join(appReal, ...file.split("/"));
      if (refused(absFile)) throw new Error("Aiden board server refuses to load this file.");
      const componentAbs = fs.realpathSync(absFile);
      return buildCardEntryModule({ componentAbs, exportName, setupAbs });
    },
  };

  const aidenNextShimsPlugin: VitePluginLike | null = isBundledVite
    ? {
        name: "aiden-next-shims",
        enforce: "pre",
        async resolveId(
          this: {
            resolve?: (
              source: string,
              importer?: string,
              options?: { skipSelf?: boolean },
            ) => Promise<unknown>;
          },
          source: string,
          importer?: string,
        ) {
          const clean = source.endsWith(".js") ? source.slice(0, -3) : source;
          const shimFile = SHIMMED_NEXT_MAP[clean];
          if (shimFile) {
            return path.join(shimsReal!, shimFile);
          }
          if (source === "next" || source.startsWith("next/")) {
            return `${VIRTUAL_NEXT_UNSUPPORTED_PREFIX}${source}`;
          }
          if (
            importer &&
            (source === "react" ||
              source.startsWith("react/") ||
              source === "react-dom" ||
              source.startsWith("react-dom/"))
          ) {
            let importerClean = importer.split("?")[0] ?? "";
            if (importerClean.startsWith("/@fs/")) {
              importerClean = path.resolve("/", importerClean.slice("/@fs/".length));
            }
            if (
              path.isAbsolute(importerClean) &&
              isInside(shimsReal!, importerClean) &&
              typeof this.resolve === "function"
            ) {
              return await this.resolve(source, path.join(appReal, "package.json"), {
                skipSelf: true,
              });
            }
          }
          return null;
        },
        load(id: string) {
          if (!id.startsWith(VIRTUAL_NEXT_UNSUPPORTED_PREFIX)) return null;
          const spec = id.slice(VIRTUAL_NEXT_UNSUPPORTED_PREFIX.length);
          return `throw new Error(${JSON.stringify(`${spec} isn't available in component cards.`)});\n`;
        },
        transform(code: string, id: string) {
          if (id.startsWith("\0") || !code.includes("next/font/google")) return null;
          let cleanId = id.split("?")[0] ?? "";
          if (cleanId.startsWith("/@fs/")) {
            cleanId = path.resolve("/", cleanId.slice("/@fs/".length));
          }
          if (path.isAbsolute(cleanId) && isInside(shimsReal!, cleanId)) return null;
          const rewritten = rewriteNextFontGoogleImports(code);
          if (rewritten === code) return null;
          return { code: rewritten, map: null };
        },
      }
    : null;

  const aidenEnforcePlugin: VitePluginLike = {
    name: "aiden-board-enforce",
    enforce: "post",
    config: {
      order: "post",
      handler(c: Record<string, unknown>) {
        c.base = "/";
        c.cacheDir = cacheReal;
        c.publicDir = safePublicDir;
        c.envDir = isBundledVite ? false : appReal;
        c.clearScreen = false;
        if (isBundledVite) {
          c.envPrefix = DISABLED_ENV_PREFIX;
          const existingDefine =
            c.define && typeof c.define === "object" ? (c.define as Record<string, unknown>) : {};
          c.define = {
            ...existingDefine,
            "process.env": BUNDLED_PROCESS_ENV_DEFINE,
          };
          const resObj =
            c.resolve && typeof c.resolve === "object"
              ? (c.resolve as Record<string, unknown>)
              : {};
          c.resolve = {
            ...resObj,
            dedupe: ["react", "react-dom"],
          };
        }
        if (c.resolve && typeof c.resolve === "object") {
          const resObj = c.resolve as Record<string, unknown>;
          if (resObj.alias !== undefined) {
            resObj.alias = sanitizeResolveAlias(resObj.alias, aliasCtx);
          }
        }
        const srv = (c.server && typeof c.server === "object" ? c.server : {}) as Record<
          string,
          unknown
        >;
        c.server = srv;
        srv.host = "127.0.0.1";
        srv.port = options.port;
        srv.strictPort = options.port > 0;
        srv.open = false;
        srv.cors = false;
        srv.allowedHosts = [];
        delete srv.https;
        delete srv.proxy;
        delete srv.headers;
        delete srv.origin;
        const loopbackWs =
          options.port > 0
            ? { host: "127.0.0.1", port: options.port, protocol: "ws" }
            : { host: "127.0.0.1", protocol: "ws" };
        srv.hmr = { ...loopbackWs };
        if (srv.ws !== false) {
          if (options.viteMajor >= 8) srv.ws = { ...loopbackWs };
          else delete srv.ws;
        }
        srv.fs = {
          strict: true,
          allow: [...fsAllow],
          deny: [...BOARD_FS_DENY],
        };
        delete c.preview;
        // Pre-include the virtual card entry's React runtime deps so concurrent card iframes never hit a cold-start optimizeDeps 504 race.
        const reqForDeps = createRequire(path.join(appReal, "package.json"));
        const cardRuntimeDeps = [
          "react",
          "react-dom",
          "react-dom/client",
          "react/jsx-runtime",
          "react/jsx-dev-runtime",
        ].filter((dep) => {
          try {
            reqForDeps.resolve(dep);
            return true;
          } catch {
            return false;
          }
        });
        const opt = (
          c.optimizeDeps && typeof c.optimizeDeps === "object" ? c.optimizeDeps : {}
        ) as Record<string, unknown>;
        const existingInclude = Array.isArray(opt.include)
          ? opt.include.filter((v): v is string => typeof v === "string")
          : [];
        const mergedInclude = [...new Set([...existingInclude, ...cardRuntimeDeps])];
        const existingExclude = Array.isArray(opt.exclude)
          ? opt.exclude.filter((v): v is string => typeof v === "string")
          : [];
        const bundledExclude = isBundledVite ? ["next", ...Object.keys(SHIMMED_NEXT_MAP)] : [];
        const mergedExclude = [...new Set([...existingExclude, ...bundledExclude])];
        c.optimizeDeps = {
          ...opt,
          ...(options.entries && options.entries.length > 0 ? { entries: options.entries } : {}),
          ...(mergedInclude.length > 0 ? { include: mergedInclude } : {}),
          ...(mergedExclude.length > 0 ? { exclude: mergedExclude } : {}),
        };
        if (useBuiltinJsxTransform) {
          if (options.viteMajor >= 8) {
            const oxc = (c.oxc && typeof c.oxc === "object" ? c.oxc : {}) as Record<
              string,
              unknown
            >;
            c.oxc = { ...oxc, jsx: { runtime: "automatic", development: true } };
          } else {
            const esbuild = (c.esbuild && typeof c.esbuild === "object" ? c.esbuild : {}) as Record<
              string,
              unknown
            >;
            c.esbuild = { ...esbuild, jsx: "automatic", jsxDev: true };
          }
        }
      },
    },
    configResolved: {
      order: "post",
      handler(cfg: Record<string, unknown>) {
        assertResolvedBoardConfig(cfg, expectedConfig);
      },
    },
  };

  // Strip top-level hostile fields before createServer too
  const {
    plugins: _ignoredPlugins,
    preview: _ignoredPreview,
    publicDir: _ignoredPublicDir,
    envDir: _ignoredEnvDir,
    resolve: rawResolve,
    server: rawServer,
    ...restLoaded
  } = loadedConfig;
  const cleanedResolve = isBundledVite
    ? {
        alias: bundledTsconfigAliases,
        dedupe: ["react", "react-dom"],
      }
    : rawResolve && typeof rawResolve === "object"
      ? {
          ...(rawResolve as Record<string, unknown>),
          ...((rawResolve as Record<string, unknown>).alias !== undefined
            ? {
                alias: sanitizeResolveAlias(
                  (rawResolve as Record<string, unknown>).alias,
                  aliasCtx,
                ),
              }
            : {}),
        }
      : undefined;
  const cleanedServer =
    rawServer && typeof rawServer === "object" ? { ...(rawServer as Record<string, unknown>) } : {};
  delete cleanedServer.https;
  delete cleanedServer.proxy;
  delete cleanedServer.open;
  delete cleanedServer.cors;
  delete cleanedServer.allowedHosts;
  delete cleanedServer.headers;
  delete cleanedServer.origin;
  delete cleanedServer.ws;
  delete cleanedServer.fs;

  const inlineLoopbackWs =
    options.port > 0
      ? { host: "127.0.0.1", port: options.port, protocol: "ws" }
      : { host: "127.0.0.1", protocol: "ws" };
  const inlineConfig: Record<string, unknown> = {
    ...restLoaded,
    ...(cleanedResolve ? { resolve: cleanedResolve } : {}),
    configFile: false,
    root: appReal,
    base: "/",
    cacheDir: cacheReal,
    publicDir: safePublicDir,
    envDir: isBundledVite ? false : appReal,
    ...(isBundledVite
      ? {
          envPrefix: DISABLED_ENV_PREFIX,
          define: { "process.env": BUNDLED_PROCESS_ENV_DEFINE },
        }
      : {}),
    clearScreen: false,
    logLevel: "error",
    server: {
      ...cleanedServer,
      host: "127.0.0.1",
      port: options.port,
      strictPort: options.port > 0,
      open: false,
      cors: false,
      allowedHosts: [],
      hmr: { ...inlineLoopbackWs },
      ...(options.viteMajor >= 8 ? { ws: { ...inlineLoopbackWs } } : {}),
      fs: { strict: true, allow: [...fsAllow], deny: [...BOARD_FS_DENY] },
    },
    plugins: isBundledVite
      ? [
          aidenGuardPlugin,
          aidenCardPlugin,
          aidenNextShimsPlugin!,
          ...userPlugins,
          aidenEnforcePlugin,
        ]
      : [aidenGuardPlugin, aidenCardPlugin, ...userPlugins, aidenEnforcePlugin],
  };

  const server = await viteMod.createServer(inlineConfig);
  try {
    // R3 note 2: repeat config assertions after createServer() (catches post-order user configResolved mutations)
    assertResolvedBoardConfig(server.config, expectedConfig);

    // R3 note 2: deterministically re-hoist guard middleware to stack[0] and assert before listen()
    const idx = server.middlewares.stack.findIndex((layer) => layer.handle === guardHandle);
    if (idx < 0) throw new Error("board-config-refused: guard middleware missing");
    if (idx > 0) {
      const [entry] = server.middlewares.stack.splice(idx, 1);
      server.middlewares.stack.unshift(entry!);
    }
    if (server.middlewares.stack[0]?.handle !== guardHandle) {
      throw new Error("board-config-refused: guard middleware not at stack[0]");
    }

    // check-aiden-rules: allow loopback-listen-registered runs in the standalone child Node process (never Electron main); DesignBoardServers registers the board origin in main.
    await server.listen();
    const listening = assertListeningLoopback(server.httpServer, options.port);
    return {
      server,
      host: listening.host,
      port: listening.port,
      origin: `http://${listening.host}:${listening.port}`,
      close: async () => {
        (server.httpServer as { closeAllConnections?: () => void } | null)?.closeAllConnections?.();
        await server.close();
      },
    };
  } catch (error) {
    (server.httpServer as { closeAllConnections?: () => void } | null)?.closeAllConnections?.();
    await server.close().catch(() => undefined);
    throw error;
  }
}
