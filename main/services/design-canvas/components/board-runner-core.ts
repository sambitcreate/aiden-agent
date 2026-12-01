// Board Vite dev-server runner core (design mode v2 Phase 6a, S395, S406, S409,
// M-A, M-B, R3 notes 1–5).
//
// Zero third-party npm imports: bundles cleanly into a self-contained ESM
// module (`build/main/design-board-runner.mjs`) executed by standalone `node`.

import fs from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";
import tls from "node:tls";
import { pathToFileURL } from "node:url";
import {
  isComponentCanvasFile,
  isComponentExportName,
} from "../../../../renderer/shared/design-canvas/component-card-id.js";
import { isProtectedCredentialPath } from "../../model-file-policy.js";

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
  listen(port?: number): Promise<unknown>;
  close(): Promise<void>;
  transformIndexHtml(url: string, html: string): Promise<string>;
  transformRequest(url: string): Promise<{ code: string; map?: { sources?: string[] } | null } | null>;
};

export type BoardRunnerOptions = {
  workspaceRoot: string;
  appRoot: string;
  cacheDir: string;
  viteEntry: string;
  viteMajor: number;
  port: number;
  setupFile?: string;
  entries?: string[];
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
function collectWorkspaceNodeModules(workspaceReal: string, appReal: string): { lexical: string[]; reals: string[] } {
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

/**
 * Verifies resolved Vite config matches all required board safety invariants.
 * Throws `Error("board-config-refused: ...")` on any mismatch (M-A, R3 note 2).
 */
export function assertResolvedBoardConfig(
  cfg: Record<string, unknown>,
  expected: { cacheDir: string },
): void {
  const server = (cfg.server ?? {}) as Record<string, unknown>;
  if (cfg.base !== "/") throw new Error(`board-config-refused: base=${String(cfg.base)}`);
  if (typeof cfg.cacheDir !== "string" || path.resolve(cfg.cacheDir) !== path.resolve(expected.cacheDir)) {
    throw new Error(`board-config-refused: cacheDir=${String(cfg.cacheDir)}`);
  }
  if (server.host !== "127.0.0.1") throw new Error(`board-config-refused: host=${String(server.host)}`);
  if (server.https) throw new Error("board-config-refused: https");
  const proxy = server.proxy;
  if (proxy && typeof proxy === "object" && Object.keys(proxy).length > 0) {
    throw new Error("board-config-refused: proxy");
  }
  if (server.open) throw new Error("board-config-refused: open");
  if (server.cors) throw new Error("board-config-refused: cors");
  const hmr = server.hmr;
  if (hmr !== false && (!hmr || typeof hmr !== "object" || (hmr as Record<string, unknown>).host !== "127.0.0.1")) {
    throw new Error("board-config-refused: hmr");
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
  if (addr.address !== "127.0.0.1") throw new Error(`board-config-refused: non-loopback ${addr.address}`);
  if (expectedPort > 0 && addr.port !== expectedPort) {
    throw new Error(`board-config-refused: port ${addr.port} !== ${expectedPort}`);
  }
  return { host: "127.0.0.1", port: addr.port };
}

function escapeHtml(text: string): string {
  return text.replace(/&/gu, "&amp;").replace(/</gu, "&lt;").replace(/>/gu, "&gt;").replace(/"/gu, "&quot;");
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
  const [scheme, setScheme] = React.useState(() =>
    window.matchMedia && window.matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light",
  );
  React.useEffect(() => {
    const mq = window.matchMedia && window.matchMedia("(prefers-color-scheme: dark)");
    if (!mq) return;
    const onChange = () => setScheme(mq.matches ? "dark" : "light");
    mq.addEventListener?.("change", onChange);
    return () => mq.removeEventListener?.("change", onChange);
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

/**
 * Loads the app's Vite config, applies sanitization + hostile-plugin backstops +
 * 3d-style `servedFileGuard` + Remix/React-Router JSX fallback, starts Vite on
 * `127.0.0.1:<port>`, and verifies `server.config`, `stack[0]`, and `httpServer.address()`.
 */
export async function startBoardViteServer(options: BoardRunnerOptions): Promise<StartedBoardServer> {
  const workspaceReal = fs.realpathSync(options.workspaceRoot);
  const appReal = fs.realpathSync(options.appRoot);
  const cacheReal = fs.realpathSync(options.cacheDir);
  const setupAbs = options.setupFile ? fs.realpathSync(options.setupFile) : undefined;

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

  const { lexical: nmLex, reals: nmReals } = collectWorkspaceNodeModules(workspaceReal, appReal);
  const canvasExemptDirs = [path.join(appReal, ".aiden", "canvas")];
  if (appReal !== workspaceReal) canvasExemptDirs.push(path.join(workspaceReal, ".aiden", "canvas"));

  const refused = createBoardServeGuard({
    workspaces: [workspaceReal],
    served: [workspaceReal],
    unruled: [cacheReal, ...nmLex, ...nmReals, viteClientReal],
    canvasExemptDirs,
  });

  const fsAllow = [...new Set([workspaceReal, cacheReal, viteClientReal, ...nmReals])];

  const viteMod = (await import(pathToFileURL(viteEntryReal).href)) as {
    loadConfigFromFile(
      configEnv: { command: string; mode: string },
      configFile?: string,
      configRoot?: string,
    ): Promise<{ config: Record<string, unknown> } | null>;
    createServer(inlineConfig: Record<string, unknown>): Promise<ViteServerLike>;
  };

  let loadedConfig: Record<string, unknown> = {};
  try {
    const loaded = await viteMod.loadConfigFromFile({ command: "serve", mode: "development" }, undefined, appReal);
    if (loaded?.config && typeof loaded.config === "object") {
      loadedConfig = loaded.config;
    }
  } catch (error) {
    throw new Error(`board-config-refused: failed to load vite config (${String((error as Error)?.message ?? error)})`);
  }

  const rawPlugins = await flattenVitePlugins(loadedConfig.plugins);
  let userPlugins = stripConflictingPlugins(rawPlugins);
  let useBuiltinJsxTransform = false;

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
        server.middlewares.stack.unshift({ route: "", handle: guardHandle as (...args: unknown[]) => unknown });
      },
    },
    load: {
      order: "pre",
      handler(id: string) {
        if (id.startsWith("\0")) return null;
        const file = id.split("?")[0] ?? "";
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

  const aidenEnforcePlugin: VitePluginLike = {
    name: "aiden-board-enforce",
    enforce: "post",
    config: {
      order: "post",
      handler(c: Record<string, unknown>) {
        c.base = "/";
        c.cacheDir = cacheReal;
        c.clearScreen = false;
        const srv = ((c.server && typeof c.server === "object" ? c.server : {}) as Record<string, unknown>);
        c.server = srv;
        srv.host = "127.0.0.1";
        srv.port = options.port;
        srv.strictPort = options.port > 0;
        srv.open = false;
        srv.cors = false;
        delete srv.https;
        delete srv.proxy;
        srv.hmr = options.port > 0 ? { host: "127.0.0.1", port: options.port, protocol: "ws" } : { host: "127.0.0.1", protocol: "ws" };
        const existingFs = (srv.fs && typeof srv.fs === "object" ? srv.fs : {}) as Record<string, unknown>;
        srv.fs = {
          ...existingFs,
          strict: true,
          allow: fsAllow,
        };
        delete c.preview;
        // Pre-include the virtual card entry's React runtime deps so concurrent card iframes never hit a cold-start optimizeDeps 504 race.
        const reqForDeps = createRequire(path.join(appReal, "package.json"));
        const cardRuntimeDeps = ["react", "react-dom", "react-dom/client", "react/jsx-runtime", "react/jsx-dev-runtime"].filter((dep) => {
          try {
            reqForDeps.resolve(dep);
            return true;
          } catch {
            return false;
          }
        });
        const opt = (c.optimizeDeps && typeof c.optimizeDeps === "object" ? c.optimizeDeps : {}) as Record<string, unknown>;
        const existingInclude = Array.isArray(opt.include) ? opt.include.filter((v): v is string => typeof v === "string") : [];
        const mergedInclude = [...new Set([...existingInclude, ...cardRuntimeDeps])];
        c.optimizeDeps = {
          ...opt,
          ...(options.entries && options.entries.length > 0 ? { entries: options.entries } : {}),
          ...(mergedInclude.length > 0 ? { include: mergedInclude } : {}),
        };
        if (useBuiltinJsxTransform) {
          if (options.viteMajor >= 8) {
            const oxc = (c.oxc && typeof c.oxc === "object" ? c.oxc : {}) as Record<string, unknown>;
            c.oxc = { ...oxc, jsx: { runtime: "automatic", development: true } };
          } else {
            const esbuild = (c.esbuild && typeof c.esbuild === "object" ? c.esbuild : {}) as Record<string, unknown>;
            c.esbuild = { ...esbuild, jsx: "automatic", jsxDev: true };
          }
        }
      },
    },
    configResolved: {
      order: "post",
      handler(cfg: Record<string, unknown>) {
        assertResolvedBoardConfig(cfg, { cacheDir: cacheReal });
      },
    },
  };

  // Strip top-level hostile fields before createServer too
  const {
    plugins: _ignoredPlugins,
    preview: _ignoredPreview,
    server: rawServer,
    ...restLoaded
  } = loadedConfig;
  const cleanedServer =
    rawServer && typeof rawServer === "object" ? { ...(rawServer as Record<string, unknown>) } : {};
  delete cleanedServer.https;
  delete cleanedServer.proxy;
  delete cleanedServer.open;
  delete cleanedServer.cors;

  const inlineConfig: Record<string, unknown> = {
    ...restLoaded,
    configFile: false,
    root: appReal,
    base: "/",
    cacheDir: cacheReal,
    clearScreen: false,
    logLevel: "error",
    server: {
      ...cleanedServer,
      host: "127.0.0.1",
      port: options.port,
      strictPort: options.port > 0,
      open: false,
      cors: false,
      hmr: options.port > 0 ? { host: "127.0.0.1", port: options.port, protocol: "ws" } : { host: "127.0.0.1", protocol: "ws" },
      fs: { strict: true, allow: fsAllow },
    },
    plugins: [aidenGuardPlugin, aidenCardPlugin, ...userPlugins, aidenEnforcePlugin],
  };

  const server = await viteMod.createServer(inlineConfig);
  try {
    // R3 note 2: repeat config assertions after createServer() (catches post-order user configResolved mutations)
    assertResolvedBoardConfig(server.config, { cacheDir: cacheReal });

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
