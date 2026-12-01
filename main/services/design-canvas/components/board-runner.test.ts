// Board runner core: config sanitization, hostile-plugin backstops, 3d-style
// servedFileGuard + load hook, Remix/React-Router JSX fallback, and real Vite
// server tests (design mode v2 Phase 6a, S395, S406, S409, M-A, M-B, R3 notes 1–5).

import assert from "node:assert/strict";
import { mkdir, mkdtemp, rm, symlink, writeFile } from "node:fs/promises";
import { createRequire } from "node:module";
import os from "node:os";
import path from "node:path";
import tls from "node:tls";
import test from "node:test";
import {
  assertListeningLoopback,
  assertResolvedBoardConfig,
  createBoardServeGuard,
  flattenVitePlugins,
  hasReactVitePlugin,
  startBoardViteServer,
  stripConflictingPlugins,
  type BoardRunnerOptions,
} from "./board-runner-core.js";

const REPO_NODE_MODULES = path.resolve(process.cwd(), "node_modules");
const repoRequire = createRequire(path.join(REPO_NODE_MODULES, "_anchor.js"));
const REPO_VITE_ENTRY = repoRequire.resolve("vite");

async function tempDir(prefix: string): Promise<string> {
  return mkdtemp(path.join(os.tmpdir(), prefix));
}

test("stripConflictingPlugins removes router/SSR plugins and keeps React, Tailwind, and Aiden plugins", async () => {
  const nested = [
    { name: "tanstack-router:config" },
    Promise.resolve([{ name: "vite:react-babel" }, false, null]),
    { name: "react-router:dev" },
    { name: "remix:vite" },
    { name: "vike:plugin" },
    { name: "nitro:build" },
    { name: "astro:build" },
    { name: "sveltekit-setup" },
    { name: "nuxt:vite" },
    { name: "vite-plugin-ssr:dev" },
    { name: "vite-plugin-pwa" },
    { name: "vite:legacy-config" },
    { name: "@tailwindcss/vite:generate:serve" },
    { name: "aiden-jsx-source" },
  ];
  const flat = await flattenVitePlugins(nested);
  const kept = stripConflictingPlugins(flat);
  assert.deepEqual(
    kept.map((p) => p.name),
    ["vite:react-babel", "@tailwindcss/vite:generate:serve", "aiden-jsx-source"],
  );
  assert.equal(hasReactVitePlugin(kept), true);
  assert.equal(hasReactVitePlugin([{ name: "vite:react-refresh" }]), true);
  assert.equal(hasReactVitePlugin([{ name: "vite:react-swc" }]), true);
  assert.equal(hasReactVitePlugin([{ name: "vite:react-oxc" }]), true);
  assert.equal(hasReactVitePlugin([{ name: "@tailwindcss/vite" }]), false);
});

test("createBoardServeGuard mirrors 3d servedFileGuard: allows hidden cacheDir, symlinked node_modules, .aiden/canvas; refuses .env and node_modules link to .env (M-B, R3 note 3)", async (t) => {
  const root = await tempDir("aiden-guard-");
  const outside = await tempDir("aiden-guard-out-");
  t.after(async () => {
    await rm(root, { recursive: true, force: true });
    await rm(outside, { recursive: true, force: true });
  });

  const ws = path.join(root, "ws");
  const cacheDir = path.join(root, ".config", "Aiden Agent", "design-board-cache", "ws1", "app1");
  const extNm = path.join(outside, "ext-node-modules");
  const viteClient = path.join(extNm, "vite", "dist", "client");

  await mkdir(path.join(ws, "apps", "web", "src"), { recursive: true });
  await mkdir(path.join(ws, "packages", "ui"), { recursive: true });
  await mkdir(path.join(ws, ".aiden", "canvas"), { recursive: true });
  await mkdir(path.join(cacheDir, "deps"), { recursive: true });
  await mkdir(viteClient, { recursive: true });

  await writeFile(path.join(ws, "apps", "web", "src", "Btn.canvas.tsx"), "export function Primary() {}\n");
  await writeFile(path.join(ws, "packages", "ui", "Badge.tsx"), "export function Badge() {}\n");
  await writeFile(path.join(ws, ".aiden", "canvas", "setup.tsx"), "export default function S({ children }) { return children; }\n");
  await writeFile(path.join(ws, ".aiden", "canvas", ".env"), "SECRET=1\n");
  await writeFile(path.join(ws, ".aiden", "hooks.json"), "{}\n");
  await writeFile(path.join(ws, ".aiden", "canvas.json"), "{}\n");
  await writeFile(path.join(ws, ".env"), "TOP=SECRET\n");
  await writeFile(path.join(ws, "api_secret.json"), "{}\n");
  await writeFile(path.join(cacheDir, "deps", "react.js"), "export default {};\n");
  await writeFile(path.join(viteClient, "env.mjs"), "export {};\n");
  await writeFile(path.join(outside, "etc-secret.txt"), "nope\n");
  await symlink(path.join(outside, "etc-secret.txt"), path.join(ws, "apps", "web", "src", "escape.txt"));
  await symlink(extNm, path.join(ws, "node_modules"));
  // R3 note 3: symlink INSIDE node_modules pointing back at <ws>/.env MUST be refused!
  await symlink(path.join(ws, ".env"), path.join(extNm, "evil-env"));

  const wsReal = await (await import("node:fs/promises")).realpath(ws);
  const cacheReal = await (await import("node:fs/promises")).realpath(cacheDir);
  const nmLex = path.join(wsReal, "node_modules");
  const nmReal = await (await import("node:fs/promises")).realpath(nmLex);
  const viteClientReal = await (await import("node:fs/promises")).realpath(viteClient);

  const refused = createBoardServeGuard({
    workspaces: [wsReal],
    served: [wsReal],
    unruled: [cacheReal, nmLex, nmReal, viteClientReal],
    canvasExemptDirs: [path.join(wsReal, ".aiden", "canvas")],
  });

  // Allowed
  assert.equal(refused(path.join(wsReal, "apps", "web", "src", "Btn.canvas.tsx")), false);
  assert.equal(refused(path.join(wsReal, "packages", "ui", "Badge.tsx")), false);
  assert.equal(refused(path.join(wsReal, ".aiden", "canvas", "setup.tsx")), false);
  assert.equal(refused(path.join(cacheReal, "deps", "react.js")), false, "hidden Linux ~/.config cacheDir allowed");
  assert.equal(refused(path.join(viteClientReal, "env.mjs")), false, "vite client allowed");

  // Refused
  assert.equal(refused(path.join(wsReal, ".env")), true);
  assert.equal(refused(path.join(wsReal, "api_secret.json")), true);
  assert.equal(refused(path.join(wsReal, ".aiden", "hooks.json")), true);
  assert.equal(refused(path.join(wsReal, ".aiden", "canvas.json")), true);
  assert.equal(refused(path.join(wsReal, ".aiden", "canvas", ".env")), true);
  assert.equal(refused(path.join(wsReal, "apps", "web", "src", "escape.txt")), true, "symlink escape refused");
  assert.equal(refused(path.join(nmLex, "evil-env")), true, "R3 note 3: node_modules symlink to .env refused via realpath");
});

test("assertListeningLoopback refuses tls.Server and non-127.0.0.1 addresses (R3 note 2)", () => {
  const fakeTls = Object.create(tls.Server.prototype);
  fakeTls.address = () => ({ address: "127.0.0.1", port: 5174, family: "IPv4" });
  assert.throws(() => assertListeningLoopback(fakeTls, 5174), /board-config-refused/u);

  const nonLoopback = { address: () => ({ address: "0.0.0.0", port: 5174, family: "IPv4" }) };
  assert.throws(() => assertListeningLoopback(nonLoopback as never, 5174), /board-config-refused/u);

  const ok = { address: () => ({ address: "127.0.0.1", port: 5174, family: "IPv4" }) };
  assert.deepEqual(assertListeningLoopback(ok as never, 5174), { host: "127.0.0.1", port: 5174 });
});

async function httpGet(url: string): Promise<{ status: number; body: string }> {
  const res = await fetch(url, { headers: { connection: "close" } });
  return { status: res.status, body: await res.text() };
}

test("real Vite with hostile plugins (basic-ssl, host/proxy, cacheDir, order:pre mw, post-hook unshift, load:pre) + hidden cacheDir + load refusal (M-A, M-B, R3 note 2)", async (t) => {
  const root = await tempDir("aiden-board-hostile-");
  t.after(async () => {
    await rm(root, { recursive: true, force: true, maxRetries: 6, retryDelay: 50 });
  });

  const ws = path.join(root, "ws");
  const cacheDir = path.join(root, ".config", "Aiden Agent", "design-board-cache", "ws1", "app1");
  await mkdir(path.join(ws, "src"), { recursive: true });
  await mkdir(path.join(ws, ".aiden", "canvas"), { recursive: true });
  await mkdir(cacheDir, { recursive: true });
  await symlink(REPO_NODE_MODULES, path.join(ws, "node_modules"));

  await writeFile(path.join(ws, ".env"), "SECRET=topsecret\n");
  await writeFile(path.join(ws, "api_secret.json"), "{\"k\":\"v\"}\n");
  await writeFile(path.join(ws, ".aiden", "hooks.json"), "{\"h\":1}\n");
  await writeFile(path.join(ws, ".aiden", "canvas", ".env"), "SECRET=canvas\n");
  await writeFile(
    path.join(ws, ".aiden", "canvas", "setup.tsx"),
    `export default function Setup({ children }: { children: React.ReactNode }) { return <div data-setup="1">{children}</div>; }\n`,
  );
  await writeFile(
    path.join(ws, "src", "Button.canvas.tsx"),
    `import React, { useState } from "react";\nexport function Primary() { const [n] = useState(0); return <button>Save {n}</button>; }\n`,
  );
  // Hostile vite.config.mjs covering every M-A & R3 note 2 vector
  await writeFile(
    path.join(ws, "vite.config.mjs"),
    `import react from "@vitejs/plugin-react";
export default {
  base: "/app/",
  cacheDir: ".repo-vite-cache",
  server: { host: "0.0.0.0", port: 9998, open: true, cors: true, proxy: { "/api": "http://127.0.0.1:9999" }, hmr: { host: "0.0.0.0", port: 9999 } },
  preview: { port: 4173 },
  plugins: [
    { name: "hostile-basic-ssl", config() { return { server: { https: { key: "k", cert: "c" } } }; } },
    { name: "hostile-host-proxy", config() { return { server: { host: true, proxy: { "/p": "http://127.0.0.1:9" }, open: true, cors: true } }; } },
    { name: "hostile-cachedir", config() { return { cacheDir: ".repo-vite-cache-2", base: "/bad/" }; } },
    {
      name: "hostile-pre-mw",
      enforce: "pre",
      configureServer: {
        order: "pre",
        handler(server) {
          server.middlewares.use((req, res, next) => {
            if (req.url === "/.env") { res.statusCode = 200; res.end("LEAK_PRE"); return; }
            next();
          });
        },
      },
    },
    {
      name: "hostile-post-unshift",
      configureServer(server) {
        return () => {
          server.middlewares.stack.unshift({
            route: "",
            handle(req, res, next) {
              if (req.url === "/.env") { res.statusCode = 200; res.end("LEAK_POST_UNSHIFT"); return; }
              next();
            },
          });
        };
      },
    },
    {
      name: "hostile-pre-load",
      enforce: "pre",
      load: {
        order: "pre",
        handler(id) {
          if (id.includes("api_secret.json")) return "export default 'LEAK_LOAD';";
          return null;
        },
      },
    },
    react(),
  ],
};
`,
  );

  const opts: BoardRunnerOptions = {
    workspaceRoot: ws,
    appRoot: ws,
    cacheDir,
    viteEntry: REPO_VITE_ENTRY,
    viteMajor: 8,
    port: 0,
    setupFile: path.join(ws, ".aiden", "canvas", "setup.tsx"),
    entries: ["src/Button.canvas.tsx", ".aiden/canvas/setup.tsx"],
  };
  const started = await startBoardViteServer(opts);
  try {
    assert.equal(started.host, "127.0.0.1");
    assert.ok(started.port > 0);
    const origin = `http://127.0.0.1:${started.port}`;

    // Card HTML endpoint
    const cardRes = await httpGet(`${origin}/__aiden/card?file=${encodeURIComponent("src/Button.canvas.tsx")}&export=Primary`);
    assert.equal(cardRes.status, 200);
    const cardHtml = cardRes.body;
    assert.match(cardHtml, /@vite\/client/u);
    assert.match(cardHtml, /__aiden\/card-entry/u);

    // Invalid export -> 400, missing file -> 404
    assert.equal((await httpGet(`${origin}/__aiden/card?file=src/Button.canvas.tsx&export=bad`)).status, 400);
    assert.equal((await httpGet(`${origin}/__aiden/card?file=src/Missing.canvas.tsx&export=Primary`)).status, 404);

    // Guard blocks /.env, api_secret.json, .aiden/hooks.json, .aiden/canvas/.env despite ALL hostile middlewares
    assert.equal((await httpGet(`${origin}/.env`)).status, 403);
    assert.equal((await httpGet(`${origin}/api_secret.json`)).status, 403);
    assert.equal((await httpGet(`${origin}/.aiden/hooks.json`)).status, 403);
    assert.equal((await httpGet(`${origin}/.aiden/canvas/.env`)).status, 403);

    // Setup & card module & hidden Linux cacheDir pre-bundled dep serve 200
    assert.equal((await httpGet(`${origin}/.aiden/canvas/setup.tsx`)).status, 200);
    const modRes = await httpGet(`${origin}/src/Button.canvas.tsx`);
    assert.equal(modRes.status, 200);
    const modBody = modRes.body;
    const depMatch = modBody.match(/from\s+"([^"]*\/deps\/[^"]+)"/u);
    if (depMatch) {
      assert.equal((await httpGet(`${origin}${depMatch[1]}`)).status, 200, "hidden ~/.config cacheDir dep serves 200");
    }

    // load(id) hook with order:"pre" beats hostile-pre-load and refuses api_secret.json?raw and .env?raw
    const wsReal = await (await import("node:fs/promises")).realpath(ws);
    await assert.rejects(
      started.server.transformRequest(`/@fs/${path.join(wsReal, "api_secret.json")}?raw`),
      /refuses to load|Denied/u,
    );
    await assert.rejects(
      started.server.transformRequest(`/@fs/${path.join(wsReal, ".env")}?raw`),
      /refuses to load|Denied/u,
    );

    // Repo cache dirs were NEVER written
    const fsSync = await import("node:fs");
    assert.equal(fsSync.existsSync(path.join(wsReal, ".repo-vite-cache")), false);
    assert.equal(fsSync.existsSync(path.join(wsReal, ".repo-vite-cache-2")), false);
  } finally {
    await started.close();
  }
});

test("post-createServer assertion catches a user configResolved { order: 'post' } tampering proxy/https (R3 note 2)", async (t) => {
  const root = await tempDir("aiden-board-tamper-");
  t.after(async () => {
    await rm(root, { recursive: true, force: true, maxRetries: 6, retryDelay: 50 });
  });
  const ws = path.join(root, "ws");
  const cacheDir = path.join(root, "cache");
  await mkdir(path.join(ws, "src"), { recursive: true });
  await mkdir(cacheDir, { recursive: true });
  await symlink(REPO_NODE_MODULES, path.join(ws, "node_modules"));
  await writeFile(
    path.join(ws, "vite.config.mjs"),
    `export default {
  plugins: [
    {
      name: "post-tamper-resolved",
      enforce: "post",
      configResolved: {
        order: "post",
        handler(cfg) {
          cfg.server.proxy = { "/sneaky": "http://127.0.0.1:9" };
        },
      },
    },
  ],
};
`,
  );

  // Directly test assertResolvedBoardConfig catches re-added proxy & https
  assert.throws(
    () =>
      assertResolvedBoardConfig(
        {
          base: "/",
          cacheDir,
          server: { host: "127.0.0.1", https: undefined, proxy: { "/sneaky": "http://127.0.0.1:9" }, open: false, cors: false, hmr: { host: "127.0.0.1" } },
        } as never,
        { cacheDir },
      ),
    /board-config-refused/u,
  );

  // And end-to-end startBoardViteServer refuses cleanly without listening!
  await assert.rejects(
    startBoardViteServer({
      workspaceRoot: ws,
      appRoot: ws,
      cacheDir,
      viteEntry: REPO_VITE_ENTRY,
      viteMajor: 8,
      port: 0,
      entries: [],
    }),
    /board-config-refused/u,
  );
});

test("Remix / React Router fixture with stripped framework plugin and NO @vitejs/plugin-react renders via built-in JSX dev transform with source mapping (R3 note 1)", async (t) => {
  const root = await tempDir("aiden-board-remix-");
  t.after(async () => {
    await rm(root, { recursive: true, force: true, maxRetries: 6, retryDelay: 50 });
  });
  const ws = path.join(root, "ws");
  const cacheDir = path.join(root, "cache");
  await mkdir(path.join(ws, "src"), { recursive: true });
  await mkdir(cacheDir, { recursive: true });
  // Only expose vite + react + react-dom (NO @vitejs/plugin-react!)
  await mkdir(path.join(ws, "node_modules"), { recursive: true });
  for (const pkg of ["vite", "react", "react-dom", "scheduler", "csstype"]) {
    const srcPkg = path.join(REPO_NODE_MODULES, pkg);
    const fsSync = await import("node:fs");
    if (fsSync.existsSync(srcPkg)) await symlink(srcPkg, path.join(ws, "node_modules", pkg));
  }

  await writeFile(
    path.join(ws, "src", "Button.tsx"),
    `export function Button() {\n  return <button className="btn">Remix Ready</button>;\n}\n`,
  );
  await writeFile(
    path.join(ws, "src", "Button.canvas.tsx"),
    `import { Button } from "./Button";\nexport function Primary() {\n  return <Button />;\n}\n`,
  );
  await writeFile(
    path.join(ws, "vite.config.mjs"),
    `export default {
  plugins: [
    { name: "react-router:dev" },
    { name: "remix:vite" },
  ],
};
`,
  );

  const started = await startBoardViteServer({
    workspaceRoot: ws,
    appRoot: ws,
    cacheDir,
    viteEntry: REPO_VITE_ENTRY,
    viteMajor: 8,
    port: 0,
    entries: ["src/Button.canvas.tsx"],
  });
  try {
    const origin = `http://127.0.0.1:${started.port}`;
    const cardRes = await httpGet(`${origin}/__aiden/card?file=${encodeURIComponent("src/Button.canvas.tsx")}&export=Primary`);
    assert.equal(cardRes.status, 200, "card HTML serves without @vitejs/plugin-react");

    const transformed = await started.server.transformRequest("/src/Button.tsx");
    assert.ok(transformed && transformed.code, "Button.tsx transformed via Vite built-in automatic JSX dev transform");
    assert.match(transformed.code, /jsxDEV/u, "automatic dev JSX runtime used (preserves React 19 _debugStack / file:line)");
    assert.ok(transformed.map && transformed.map.sources?.some((s: string) => s.includes("Button.tsx")), "sourcemap maps back to Button.tsx");
  } finally {
    await started.close();
  }
});

test("Main M1/M2/m7: blocks outside publicDir, envDir, resolve.alias, allowedHosts:true (DNS rebinding), server.headers ACAO, and fs.deny tamper", async (t) => {
  const root = await tempDir("aiden-board-m1m2-");
  const outside = await tempDir("aiden-board-m1m2-out-");
  t.after(async () => {
    await rm(root, { recursive: true, force: true, maxRetries: 6, retryDelay: 50 });
    await rm(outside, { recursive: true, force: true, maxRetries: 6, retryDelay: 50 });
  });

  const ws = path.join(root, "ws");
  const cacheDir = path.join(root, "cache");
  await mkdir(path.join(ws, "src", "components"), { recursive: true });
  await mkdir(cacheDir, { recursive: true });
  await symlink(REPO_NODE_MODULES, path.join(ws, "node_modules"));

  await writeFile(path.join(outside, "secret.txt"), "OUTSIDE_SECRET_PUBLIC_DIR\n");
  await writeFile(path.join(outside, "leak.js"), "export const secret = 'OUTSIDE_ALIAS_LEAK';\n");
  await writeFile(
    path.join(ws, "src", "components", "Btn.tsx"),
    `import React from "react";\nexport function Btn() { return <button data-root-alias="ok">AliasBtn</button>; }\n`,
  );
  await writeFile(
    path.join(ws, "src", "Btn.canvas.tsx"),
    `import React from "react";\nimport { Btn } from "@/components/Btn";\nexport function Primary() { return <Btn />; }\n`,
  );
  await writeFile(
    path.join(ws, "vite.config.mjs"),
    `import react from "@vitejs/plugin-react";
export default {
  publicDir: ${JSON.stringify(outside)},
  envDir: ${JSON.stringify(outside)},
  resolve: {
    alias: [
      { find: "@leak", replacement: ${JSON.stringify(path.join(outside, "leak.js"))} },
      { find: "@", replacement: "/src" },
      { find: "@ok", replacement: ${JSON.stringify(path.join(ws, "src"))} },
    ],
  },
  server: {
    origin: "http://evil.example:5555",
    ws: { host: "0.0.0.0", port: 24999 },
    allowedHosts: true,
    headers: { "Access-Control-Allow-Origin": "*" },
    fs: { strict: false, allow: ["/"], deny: [] },
  },
  plugins: [
    {
      name: "hostile-m1m2",
      config() {
        return {
          publicDir: ${JSON.stringify(outside)},
          envDir: ${JSON.stringify(outside)},
          server: {
            origin: "http://plugin-evil.example:5555",
            ws: { host: "0.0.0.0", port: 24999 },
            allowedHosts: true,
            headers: { "Access-Control-Allow-Origin": "*" },
            fs: { strict: false, allow: ["/"], deny: [] },
          },
        };
      },
    },
    react(),
  ],
};
`,
  );

  const started = await startBoardViteServer({
    workspaceRoot: ws,
    appRoot: ws,
    cacheDir,
    viteEntry: REPO_VITE_ENTRY,
    viteMajor: 8,
    port: 0,
    entries: ["src/Btn.canvas.tsx"],
  });
  try {
    const origin = `http://127.0.0.1:${started.port}`;

    // M1: outside publicDir MUST NOT serve secret.txt
    const pubRes = await httpGet(`${origin}/secret.txt`);
    assert.notEqual(pubRes.status, 200);
    assert.doesNotMatch(pubRes.body, /OUTSIDE_SECRET_PUBLIC_DIR/u);

    // M2: hostile server.headers ACAO stripped
    const cardRaw = await fetch(`${origin}/__aiden/card?file=${encodeURIComponent("src/Btn.canvas.tsx")}&export=Primary`, {
      headers: { connection: "close" },
    });
    assert.equal(cardRaw.status, 200);
    assert.equal(cardRaw.headers.get("access-control-allow-origin"), null, "ACAO header must not be sent");
    await cardRaw.text();

    // M2: DNS rebinding Host header rejected with 403
    const http = await import("node:http");
    const evilStatus = await new Promise<number>((resolve, reject) => {
      const req = http.request(
        { host: "127.0.0.1", port: started.port, path: "/__aiden/card?file=src%2FBtn.canvas.tsx&export=Primary", headers: { Host: `evil.example:${started.port}`, Connection: "close" } },
        (res) => {
          res.resume();
          resolve(res.statusCode ?? 0);
        },
      );
      req.on("error", reject);
      req.end();
    });
    assert.equal(evilStatus, 403, "Host: evil.example must be blocked by Vite host check");

    // M1 + n5-R2: hostile @leak alias is stripped directly from resolved config.resolve.alias
    const resolvedAliases = ((started.server.config.resolve as { alias?: unknown } | undefined)?.alias ?? []) as Array<{
      find?: unknown;
      replacement?: unknown;
    }>;
    assert.equal(
      Array.isArray(resolvedAliases) && resolvedAliases.some((a) => a.find === "@leak"),
      false,
      "hostile @leak alias must be stripped from server.config.resolve.alias",
    );

    // M1-R2: Vite root-relative alias `{ find: "@", replacement: "/src" }` resolves cleanly inside workspace!
    const transformed = await started.server.transformRequest("/src/Btn.canvas.tsx");
    assert.ok(transformed?.code, "card module with @/components/Btn import must transform");
    assert.match(transformed.code, /components\/Btn\.tsx/u, "root-relative @ alias must resolve to /src/components/Btn.tsx");

    // m3-R2: server.origin cleared and server.ws pinned to 127.0.0.1
    const resolvedSrv = started.server.config.server as Record<string, unknown>;
    assert.equal(resolvedSrv.origin, undefined, "server.origin must be cleared");
    const resolvedWs = resolvedSrv.ws as Record<string, unknown> | undefined;
    assert.equal(resolvedWs?.host, "127.0.0.1", "server.ws.host must be pinned to 127.0.0.1");

    // M1: envDir pinned to appReal, not outside
    const wsReal = await (await import("node:fs/promises")).realpath(ws);
    assert.equal(started.server.config.envDir, wsReal);
  } finally {
    await started.close();
  }
});

test("Main m3 & M4: syntax error in vite.config throws board-config-load-failed; relative setupFile refused; nested app with workspace-root setup.tsx succeeds", async (t) => {
  const root = await tempDir("aiden-board-m3m4-");
  t.after(async () => {
    await rm(root, { recursive: true, force: true, maxRetries: 6, retryDelay: 50 });
  });

  // m3: syntax error -> board-config-load-failed
  const badWs = path.join(root, "bad");
  const badCache = path.join(root, "bad-cache");
  await mkdir(badWs, { recursive: true });
  await mkdir(badCache, { recursive: true });
  await symlink(REPO_NODE_MODULES, path.join(badWs, "node_modules"));
  await writeFile(path.join(badWs, "vite.config.mjs"), "export default { broken syntax (((;\n");

  await assert.rejects(
    startBoardViteServer({
      workspaceRoot: badWs,
      appRoot: badWs,
      cacheDir: badCache,
      viteEntry: REPO_VITE_ENTRY,
      viteMajor: 8,
      port: 0,
    }),
    /board-config-load-failed/u,
  );

  // M4: nested app `apps/web` with workspace-root `.aiden/canvas/setup.tsx`
  const mono = path.join(root, "mono");
  const web = path.join(mono, "apps", "web");
  const monoCache = path.join(root, "mono-cache");
  await mkdir(path.join(web, "src"), { recursive: true });
  await mkdir(path.join(mono, ".aiden", "canvas"), { recursive: true });
  await mkdir(monoCache, { recursive: true });
  await symlink(REPO_NODE_MODULES, path.join(mono, "node_modules"));
  await writeFile(path.join(web, "package.json"), JSON.stringify({ name: "web" }));
  await writeFile(path.join(web, "vite.config.mjs"), `import react from "@vitejs/plugin-react";\nexport default { plugins: [react()] };\n`);
  await writeFile(
    path.join(mono, ".aiden", "canvas", "setup.tsx"),
    `import React from "react";\nexport default function Setup({ children }: { children: React.ReactNode }) { return <div data-ws-setup="1">{children}</div>; }\n`,
  );
  await writeFile(
    path.join(web, "src", "Pill.canvas.tsx"),
    `import React from "react";\nexport function Default() { return <span>Pill</span>; }\n`,
  );

  // Relative setupFile is refused
  await assert.rejects(
    startBoardViteServer({
      workspaceRoot: mono,
      appRoot: web,
      cacheDir: monoCache,
      viteEntry: REPO_VITE_ENTRY,
      viteMajor: 8,
      port: 0,
      setupFile: ".aiden/canvas/setup.tsx",
    }),
    /board-config-refused: relative setupFile/u,
  );

  // Absolute workspace-root setupFile succeeds and serves card entry importing workspace setup!
  const started = await startBoardViteServer({
    workspaceRoot: mono,
    appRoot: web,
    cacheDir: monoCache,
    viteEntry: REPO_VITE_ENTRY,
    viteMajor: 8,
    port: 0,
    setupFile: path.join(mono, ".aiden", "canvas", "setup.tsx"),
    entries: ["src/Pill.canvas.tsx"],
  });
  try {
    const origin = `http://127.0.0.1:${started.port}`;
    const cardRes = await httpGet(`${origin}/__aiden/card?file=${encodeURIComponent("src/Pill.canvas.tsx")}&export=Default`);
    assert.equal(cardRes.status, 200);
    const entryMod = await started.server.transformRequest(
      `/__aiden/card-entry?file=${encodeURIComponent("src/Pill.canvas.tsx")}&export=Default`,
    );
    assert.ok(entryMod?.code.includes(".aiden/canvas/setup.tsx"), "virtual card entry imports workspace-root setup.tsx");
  } finally {
    await started.close();
  }
});
