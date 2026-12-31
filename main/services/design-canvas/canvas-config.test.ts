import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdir, mkdtemp, readFile, realpath, rm, symlink, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import type { AppKind, DetectedApp, WebAppDetection } from "./app-server/app-server-core.js";
import {
  attachRoots,
  CANVAS_CONFIG_MAX_BYTES,
  CANVAS_CONFIG_PATH,
  configuredRoots,
  describedRoots,
  inspectCanvasConfig,
  isSafeWorkspaceRelativePath,
  parseCanvasConfig,
  parseCanvasConfigObject,
  readCanvasConfig,
  readCanvasConfigText,
  saveCanvasConfigApp,
  type CanvasConfig,
} from "./canvas-config.js";

function detected(...apps: Array<[string, AppKind]>): WebAppDetection {
  return {
    truncated: false,
    apps: apps.map(
      ([root, kind]): DetectedApp =>
        ({
          root,
          kind,
          reason:
            kind === "web"
              ? "framework"
              : kind === "react-nonweb"
                ? "react-without-web"
                : "no-package",
          scripts: [],
          usesReact: kind !== "none",
          packageManager: { name: "npm", source: "default" },
          installRoot: root,
          installed: true,
        }) as unknown as DetectedApp,
    ),
  };
}

const config = (...apps: CanvasConfig["apps"]): CanvasConfig => ({ version: 1, apps });

async function tempWorkspace(): Promise<string> {
  return mkdtemp(path.join(os.tmpdir(), "aiden-canvas-config-"));
}

async function writeConfig(root: string, text: string): Promise<void> {
  await mkdir(path.join(root, ".aiden"), { recursive: true });
  await writeFile(path.join(root, CANVAS_CONFIG_PATH), text);
}

test("a config lists its apps with root, script and designMd", () => {
  assert.equal(CANVAS_CONFIG_PATH, ".aiden/canvas.json");
  assert.deepEqual(
    parseCanvasConfig(
      JSON.stringify({
        apps: [{ root: "web", script: "dev", designMd: "web/design/DESIGN.md" }, { root: "." }],
      }),
    ),
    config({ root: "web", script: "dev", designMd: "web/design/DESIGN.md" }, { root: "." }),
  );
});

test("a missing version or version 1 is understood, and any other version isn't", () => {
  for (const text of ['{"apps":[{"root":"web"}]}', '{"version":1,"apps":[{"root":"web"}]}']) {
    const inspection = inspectCanvasConfig(text);
    assert.equal(inspection.status, "ok", text);
    assert.deepEqual(parseCanvasConfig(text), config({ root: "web" }));
  }
  for (const version of [2, 0, "1", 1.5, null, true]) {
    const raw = { version, apps: [{ root: "web" }] };
    const text = JSON.stringify(raw);
    const inspection = inspectCanvasConfig(text);
    assert.equal(inspection.status, "unsupported-version", text);
    assert.deepEqual((inspection as { raw: unknown }).raw, raw);
    assert.equal(parseCanvasConfig(text), null, text);
  }
  assert.deepEqual(inspectCanvasConfig("{not json"), { status: "invalid" });
  assert.deepEqual(inspectCanvasConfig("[1]"), { status: "invalid" });
});

test("configured roots are only the scripted entries detection sees as web apps, in file order", () => {
  assert.deepEqual(
    configuredRoots(
      config(
        { root: "b", script: "dev" },
        { root: "docs", script: "dev" },
        { root: "a", script: "start" },
        { root: "c" },
        { root: "b", script: "dev" },
      ),
      detected(["a", "web"], ["b", "web"], ["c", "web"], ["docs", "react-nonweb"]),
    ),
    ["b", "a"],
  );
  assert.deepEqual(
    configuredRoots(config({ root: "old", script: "dev" }), detected(["site", "web"])),
    [],
    "no fallback to detection",
  );
  assert.deepEqual(configuredRoots(config(), detected(["site", "web"])), []);
  assert.deepEqual(
    configuredRoots(null, detected(["site", "web"])),
    [],
    "no config, or one Aiden can't read",
  );
});

test("described roots are scripted entries that detection also sees as web apps, else detection", () => {
  assert.deepEqual(
    describedRoots(
      config({ root: "web", script: "dev" }, { root: "docs", script: "dev" }),
      detected(["web", "web"], ["docs", "react-nonweb"]),
    ),
    ["web"],
  );
  assert.deepEqual(
    describedRoots(config({ root: "old", script: "dev" }), detected(["site", "web"])),
    ["site"],
  );
  assert.deepEqual(describedRoots(config({ root: "a" }), detected(["b", "web"], ["a", "web"])), [
    "b",
    "a",
  ]);
  assert.deepEqual(describedRoots(config(), detected(["mobile", "react-nonweb"])), ["."]);
  assert.deepEqual(describedRoots(config(), detected()), ["."]);
  assert.deepEqual(
    describedRoots(
      config(
        { root: "b", script: "dev" },
        { root: "a", script: "start" },
        { root: "b", script: "dev" },
      ),
      detected(["a", "web"], ["b", "web"]),
    ),
    ["b", "a"],
  );
  assert.deepEqual(describedRoots(null, detected(["site", "web"])), ["site"]);
  assert.deepEqual(describedRoots(null, detected(["a", "web"], ["b", "web"])), ["a", "b"]);
});

test("fields DM doesn't know are ignored by the parser but kept in the raw object", () => {
  const raw = {
    future: 1,
    apps: [
      {
        root: "web",
        script: "dev",
        routes: ["/"],
        params: { id: "1" },
        url: "http://localhost:3000",
        mock: true,
      },
    ],
  };
  const text = JSON.stringify(raw);
  assert.deepEqual(parseCanvasConfigObject(text), raw);
  // 2c reads url (D7) and 3b routes and params (S81: `id` isn't a pattern, so it's dropped); mock stays unknown.
  assert.deepEqual(
    parseCanvasConfig(text),
    config({ root: "web", script: "dev", url: "http://localhost:3000", routes: ["/"] }),
  );
  const inspection = inspectCanvasConfig(text);
  assert.equal(inspection.status, "ok");
  assert.deepEqual((inspection as { raw: unknown }).raw, raw);
});

test('a root of exactly "." is allowed, and other "." segments aren\'t', () => {
  assert.equal(isSafeWorkspaceRelativePath("."), true);
  assert.equal(isSafeWorkspaceRelativePath("apps/web"), true);
  for (const value of ["./web", "web/.", "a/./b"])
    assert.equal(isSafeWorkspaceRelativePath(value), false, value);
});

test("unsafe paths are dropped", () => {
  const unsafe = [
    "/abs",
    "..",
    "a/../b",
    "a//b",
    "my app",
    'x"y',
    "a\u0007b",
    "a".repeat(201),
    "",
    "web/",
    5,
    null,
  ];
  for (const value of unsafe)
    assert.equal(isSafeWorkspaceRelativePath(value), false, JSON.stringify(value));
  assert.equal(isSafeWorkspaceRelativePath("a".repeat(200)), true);
  assert.equal(isSafeWorkspaceRelativePath("web/DESIGN.md", { extension: ".md" }), true);
  assert.equal(isSafeWorkspaceRelativePath("web/DESIGN.txt", { extension: ".md" }), false);
  assert.equal(isSafeWorkspaceRelativePath(".", { extension: ".md" }), false);

  const parsed = parseCanvasConfig(
    JSON.stringify({
      apps: [
        { root: "../outside", script: "dev" },
        { root: "/abs" },
        { root: "web", script: "-x", designMd: "web/DESIGN.txt" },
        { root: "site", script: "s".repeat(101), designMd: "." },
        { root: "docs", script: 7, designMd: 7 },
        { root: 7 },
        "web",
      ],
    }),
  );
  assert.deepEqual(parsed, config({ root: "web" }, { root: "site" }, { root: "docs" }));
});

test("bad JSON, an array, or apps that isn't an array gives no apps", () => {
  assert.equal(parseCanvasConfig("{"), null);
  assert.equal(parseCanvasConfig("[]"), null);
  assert.equal(parseCanvasConfigObject("[]"), null);
  assert.deepEqual(parseCanvasConfig('{"apps":{"root":"web"}}'), config());
  assert.deepEqual(parseCanvasConfig('\uFEFF{"apps":[{"root":"web"}]}'), config({ root: "web" }));
  const many = JSON.stringify({
    apps: Array.from({ length: 40 }, (_, index) => ({ root: `app${index}` })),
  });
  const kept = parseCanvasConfig(many)!.apps.map((entry) => entry.root);
  assert.equal(kept.length, 32);
  assert.equal(kept[0], "app0");
  assert.equal(kept[31], "app31");
});

test("the reader says why it refused a symlinked, oversized, folder or FIFO config, without hanging", async () => {
  const root = await tempWorkspace();
  try {
    assert.deepEqual(await readCanvasConfigText(root), { status: "missing" });
    await mkdir(path.join(root, ".aiden"));
    assert.deepEqual(await readCanvasConfigText(root), { status: "missing" });

    const elsewhere = path.join(root, "elsewhere.json");
    await writeFile(elsewhere, '{"apps":[{"root":"web"}]}');
    await symlink(elsewhere, path.join(root, CANVAS_CONFIG_PATH));
    assert.deepEqual(await readCanvasConfigText(root), { status: "link" });
    await rm(path.join(root, CANVAS_CONFIG_PATH));

    await writeConfig(
      root,
      JSON.stringify({ apps: [{ root: "x".repeat(CANVAS_CONFIG_MAX_BYTES) }] }),
    );
    assert.deepEqual(await readCanvasConfigText(root), { status: "too-large" });
    await rm(path.join(root, CANVAS_CONFIG_PATH));

    await mkdir(path.join(root, CANVAS_CONFIG_PATH));
    assert.deepEqual(await readCanvasConfigText(root), { status: "unreadable" });
    await rm(path.join(root, CANVAS_CONFIG_PATH), { recursive: true });

    execFileSync("mkfifo", [path.join(root, CANVAS_CONFIG_PATH)]);
    assert.deepEqual(await readCanvasConfigText(root), { status: "unreadable" });
    await rm(path.join(root, CANVAS_CONFIG_PATH));

    await writeConfig(root, '{"apps":[]}');
    assert.deepEqual(await readCanvasConfigText(root), { status: "ok", text: '{"apps":[]}' });

    // A symlinked .aiden folder leading out of the workspace isn't followed.
    const outside = await tempWorkspace();
    try {
      await writeConfig(outside, '{"apps":[{"root":"web"}]}');
      await rm(path.join(root, ".aiden"), { recursive: true });
      await symlink(path.join(outside, ".aiden"), path.join(root, ".aiden"));
      assert.deepEqual(await readCanvasConfigText(root), { status: "link" });
      assert.equal(await readCanvasConfig(root), null);
    } finally {
      await rm(outside, { recursive: true, force: true });
    }
    await rm(path.join(root, ".aiden"));
    await writeFile(path.join(root, ".aiden"), "not a folder");
    assert.deepEqual(await readCanvasConfigText(root), { status: "unreadable" });
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test("a missing config is null, and a present one is read", async () => {
  const root = await tempWorkspace();
  try {
    assert.equal(await readCanvasConfig(root), null);
    await writeConfig(root, '{"version":1,"apps":[{"root":"web","script":"dev"}]}');
    assert.deepEqual(await readCanvasConfig(root), config({ root: "web", script: "dev" }));
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

// ── saveCanvasConfigApp (2b): the monorepo choice, merged without losing anything ──

async function configRoot(t: test.TestContext): Promise<string> {
  const root = await realpath(await mkdtemp(path.join(os.tmpdir(), "aiden-canvas-save-")));
  t.after(() => rm(root, { recursive: true, force: true }));
  return root;
}

const configFile = (root: string) => path.join(root, CANVAS_CONFIG_PATH);
const readJson = async (root: string) =>
  JSON.parse(await readFile(configFile(root), "utf8")) as Record<string, unknown>;
async function writeSavedConfig(root: string, value: unknown): Promise<void> {
  await mkdir(path.join(root, ".aiden"), { recursive: true });
  await writeFile(
    configFile(root),
    typeof value === "string" ? value : JSON.stringify(value, null, 2),
  );
}

test("saveCanvasConfigApp creates .aiden/ and canvas.json in an empty workspace, with version 1", async (t) => {
  const root = await configRoot(t);
  assert.equal(await saveCanvasConfigApp(root, { root: "apps/web", script: "dev" }), "saved");
  assert.deepEqual(await readJson(root), {
    version: 1,
    apps: [{ root: "apps/web", script: "dev" }],
  });
  assert.deepEqual(await readCanvasConfig(root), {
    version: 1,
    apps: [{ root: "apps/web", script: "dev" }],
  });
});

test("saveCanvasConfigApp merges script into the matching entry, keeping designMd, routes, params, unknown keys and other entries", async (t) => {
  const root = await configRoot(t);
  const before = {
    version: 1,
    note: { keep: true },
    apps: [
      { root: "apps/site", script: "start", routes: ["/"] },
      {
        root: "apps/web",
        designMd: "apps/web/DESIGN.md",
        routes: ["/", "/pricing"],
        params: { id: "1" },
        future: [1, 2],
      },
      "not an entry",
    ],
  };
  await writeSavedConfig(root, before);
  assert.equal(await saveCanvasConfigApp(root, { root: "apps/web", script: "dev" }), "saved");
  const after = await readJson(root);
  const expected = structuredClone(before) as typeof before & {
    apps: Array<Record<string, unknown> | string>;
  };
  (expected.apps[1] as Record<string, unknown>).script = "dev";
  assert.deepEqual(after, expected);
});

test("saveCanvasConfigApp appends a new entry for a new root", async (t) => {
  const root = await configRoot(t);
  await writeSavedConfig(root, { version: 1, apps: [{ root: "apps/site", script: "start" }] });
  await saveCanvasConfigApp(root, { root: "apps/web", script: "dev" });
  assert.deepEqual((await readJson(root)).apps, [
    { root: "apps/site", script: "start" },
    { root: "apps/web", script: "dev" },
  ]);
});

test("a file without version is known and keeps having no version field", async (t) => {
  const root = await configRoot(t);
  await writeSavedConfig(root, { apps: [{ root: ".", designMd: "DESIGN.md" }] });
  assert.equal(await saveCanvasConfigApp(root, { root: ".", script: "dev" }), "saved");
  assert.deepEqual(await readJson(root), {
    apps: [{ root: ".", designMd: "DESIGN.md", script: "dev" }],
  });
});

test('saveCanvasConfigApp refuses version 2 and version "1" and leaves the file unchanged', async (t) => {
  for (const version of [2, "1"]) {
    const root = await configRoot(t);
    const text = JSON.stringify({ version, apps: [] });
    await writeSavedConfig(root, text);
    assert.equal(
      await saveCanvasConfigApp(root, { root: ".", script: "dev" }),
      "unknown-version",
      String(version),
    );
    assert.equal(await readFile(configFile(root), "utf8"), text);
  }
});

test(
  "saveCanvasConfigApp never writes through a symlinked .aiden or canvas.json",
  { skip: process.platform === "win32" },
  async (t) => {
    const root = await configRoot(t);
    await mkdir(path.join(root, "real"));
    await writeFile(path.join(root, "real", "canvas.json"), "{}");
    await symlink(path.join(root, "real"), path.join(root, ".aiden"));
    await assert.rejects(saveCanvasConfigApp(root, { root: ".", script: "dev" }));
    assert.equal(await readFile(path.join(root, "real", "canvas.json"), "utf8"), "{}");
    await rm(path.join(root, ".aiden"));
    await mkdir(path.join(root, ".aiden"));
    await symlink(path.join(root, "real", "canvas.json"), configFile(root));
    await assert.rejects(saveCanvasConfigApp(root, { root: ".", script: "dev" }));
    assert.equal(await readFile(path.join(root, "real", "canvas.json"), "utf8"), "{}");
  },
);

test("a file changed between read and write is not overwritten", async (t) => {
  const root = await configRoot(t);
  await writeSavedConfig(root, { version: 1, apps: [] });
  await assert.rejects(
    saveCanvasConfigApp(root, { root: ".", script: "dev" }, undefined, {
      beforeWrite: async () => {
        await writeFile(
          configFile(root),
          JSON.stringify({ version: 1, apps: [{ root: "apps/x", script: "x" }] }),
        );
      },
    }),
    /changed/u,
  );
  assert.deepEqual((await readJson(root)).apps, [{ root: "apps/x", script: "x" }]);
});

test('root "." round-trips', async (t) => {
  const root = await configRoot(t);
  await saveCanvasConfigApp(root, { root: ".", script: "dev" });
  await saveCanvasConfigApp(root, { root: ".", script: "start" });
  assert.deepEqual(await readCanvasConfig(root), {
    version: 1,
    apps: [{ root: ".", script: "start" }],
  });
});

test("2c: apps[].url is read as display text, and a url that isn't a loopback origin is refused", () => {
  const parsed = parseCanvasConfig(
    JSON.stringify({
      apps: [
        { root: "docs", url: "http://localhost:4321/" },
        { root: "site", url: "http://192.168.1.10:3000", script: "dev" },
        { root: "web", script: "dev" },
      ],
    }),
  );
  assert.deepEqual(parsed?.apps, [
    { root: "docs", url: "http://localhost:4321" },
    { root: "site", script: "dev", urlRefused: true },
    { root: "web", script: "dev" },
  ]);
  assert.deepEqual(attachRoots(parsed), [
    { root: "docs", url: "http://localhost:4321", refused: false },
    { root: "site", refused: true },
  ]);
  assert.deepEqual(attachRoots(null), []);
});

test("2c: configuredRoots and describedRoots ignore url", () => {
  const withUrl = config(
    { root: "web", script: "dev", url: "http://localhost:3000" },
    { root: "docs", url: "http://localhost:4321" },
  );
  const without = config({ root: "web", script: "dev" }, { root: "docs" });
  const found = detected(["web", "web"], ["docs", "web"]);
  assert.deepEqual(configuredRoots(withUrl, found), configuredRoots(without, found));
  assert.deepEqual(describedRoots(withUrl, found), describedRoots(without, found));
});

test("2c: saveCanvasConfigApp keeps a url and a refused url byte-for-byte", async (t) => {
  const root = await configRoot(t);
  const before = {
    version: 1,
    apps: [
      { root: "docs", url: "http://localhost:4321/" },
      { root: "site", url: "https://example.com" },
    ],
  };
  await writeSavedConfig(root, before);
  assert.equal(await saveCanvasConfigApp(root, { root: "docs", script: "dev" }), "saved");
  const after = (await readJson(root)) as unknown as typeof before;
  assert.equal(after.apps[0]!.url, "http://localhost:4321/");
  assert.equal(after.apps[1]!.url, "https://example.com");
});

test("3b: the spec's routes and params example parses to those fields", () => {
  const text = JSON.stringify({
    apps: [
      {
        root: "web",
        script: "dev",
        routes: ["/", "/pricing", "/blog/hello-world"],
        params: { "/blog/[slug]": ["hello-world"] },
      },
    ],
  });
  assert.deepEqual(
    parseCanvasConfig(text),
    config({
      root: "web",
      script: "dev",
      routes: ["/", "/pricing", "/blog/hello-world"],
      params: { "/blog/[slug]": ["hello-world"] },
    }),
  );
});

test("3b: routes with dot segments are dropped, so two entries can't name one URL", () => {
  const text = JSON.stringify({ apps: [{ root: "web", routes: ["/a/../b", "/..", "/.", "/b"] }] });
  assert.deepEqual(parseCanvasConfig(text)!.apps[0].routes, ["/b"]);
});

test("3b: bad routes and params are dropped silently and the rest of the app is kept", () => {
  const routes = [
    "/",
    "https://x",
    "//x",
    "/a/[b",
    ...Array.from({ length: 200 }, (_, index) => `/r${index}`),
  ];
  const text = JSON.stringify({
    apps: [
      {
        root: "web",
        script: "dev",
        routes,
        params: {
          notapattern: ["x"],
          "/[org]/p/[id]": ["x"],
          "/blog/[slug]": [
            "ok",
            "..",
            "a/b",
            "a\u202eb",
            ...Array.from({ length: 20 }, (_, index) => `v${index}`),
          ],
          "/docs/[...rest]": ["a/b", "a//b"],
          "/about": ["x"],
        },
      },
    ],
  });
  const app = parseCanvasConfig(text)!.apps[0];
  assert.equal(app.script, "dev");
  // The 201st entry and the three bad ones are dropped: 200 read, 197 kept.
  assert.equal(app.routes?.length, 197);
  assert.equal(app.routes?.[0], "/");
  assert.ok(!app.routes?.includes("/r199"), "past the 200th entry");
  assert.deepEqual(Object.keys(app.params ?? {}).sort(), ["/blog/[slug]", "/docs/[...rest]"]);
  // 20 values are read: "ok", the three bad ones and v0–v15.
  assert.deepEqual(app.params?.["/blog/[slug]"], [
    "ok",
    ...Array.from({ length: 16 }, (_, index) => `v${index}`),
  ]);
  assert.deepEqual(app.params?.["/docs/[...rest]"], ["a/b"]);
});

test("3b: routes, params and mock survive a saveCanvasConfigApp round trip", async (t) => {
  const root = await configRoot(t);
  const entry = {
    root: "web",
    mock: true,
    routes: ["/", "/pricing"],
    params: { "/blog/[slug]": ["hello-world"] },
  };
  await writeSavedConfig(root, { version: 1, apps: [entry] });
  assert.equal(await saveCanvasConfigApp(root, { root: "web", script: "dev" }), "saved");
  assert.deepEqual(await readJson(root), { version: 1, apps: [{ ...entry, script: "dev" }] });
  const read = await readCanvasConfig(root);
  assert.deepEqual(read?.apps[0].routes, ["/", "/pricing"]);
  assert.deepEqual(read?.apps[0].params, { "/blog/[slug]": ["hello-world"] });
});
