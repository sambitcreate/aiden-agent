// The owner walk, raw reads and confined targets on disk (design mode v2
// Phase 3c, S95): which file owns each pattern, read without following a
// link, and where a copy may be written.

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import {
  chmod,
  link,
  lstat,
  mkdir,
  mkdtemp,
  readdir,
  readFile,
  realpath,
  rename,
  rm,
  symlink,
  writeFile,
} from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import test, { type TestContext } from "node:test";
import { ownerOf } from "./app-page-files-core.js";
import {
  checkAbsent,
  confinedTarget,
  createPageFile,
  readRegularFileBytes,
  rewriteConfinedFile,
  routeFiles,
  writeConfinedFile,
  type PositionalWrite,
} from "./app-page-files.js";
import { readRouteFile, routeFs, type RouteFs } from "./app-routes.js";

async function workspace(t: TestContext, files: Record<string, string | Buffer>): Promise<string> {
  const root = await realpath(await mkdtemp(path.join(tmpdir(), "aiden-page-files-")));
  t.after(() => rm(root, { recursive: true, force: true }));
  for (const [relative, text] of Object.entries(files)) {
    await mkdir(path.dirname(path.join(root, relative)), { recursive: true });
    await writeFile(path.join(root, relative), text);
  }
  return root;
}

/** A route fs that records every folder it lists and every file it reads. */
function spy(): { fs: RouteFs; paths: string[] } {
  const paths: string[] = [];
  return {
    paths,
    fs: routeFs({
      readdir: async (dir) => {
        paths.push(dir);
        return readdir(dir, { withFileTypes: true });
      },
      readFile: async (file, cap) => {
        paths.push(file);
        return readRouteFile(file, cap);
      },
    }),
  };
}

const plain = (files: Map<string, { appRelPath: string; convention: string }[]> | undefined) =>
  Object.fromEntries([...(files ?? new Map()).entries()].sort(([a], [b]) => (a < b ? -1 : 1)));

test("routeFiles maps patterns to files without following links", async (t) => {
  const outside = await workspace(t, { "secret.tsx": "", "inner/leak.tsx": "" });
  const root = await workspace(t, {
    "apps/web/src/routes/__root.tsx": "",
    "apps/web/src/routes/index.tsx": "",
    "apps/web/src/routes/pricing.tsx": "",
    "apps/web/src/routes/blog.$slug.tsx": "",
    "apps/web/src/routes/-components/Card.tsx": "",
    "apps/other/src/routes/other.tsx": "",
  });
  await symlink(
    path.join(outside, "secret.tsx"),
    path.join(root, "apps/web/src/routes/linked.tsx"),
  );
  await symlink(path.join(outside, "inner"), path.join(root, "apps/web/src/routes/out"));
  const recorded = spy();
  const walk = await routeFiles(recorded.fs, root, "apps/web", "tanstack-router");
  assert.ok(walk);
  assert.deepEqual(plain(walk.files), {
    "/": [{ appRelPath: "src/routes/index.tsx", convention: "tanstack" }],
    "/blog/[slug]": [{ appRelPath: "src/routes/blog.$slug.tsx", convention: "tanstack" }],
    "/pricing": [{ appRelPath: "src/routes/pricing.tsx", convention: "tanstack" }],
  });
  assert.deepEqual([...walk.layouts], []);
  assert.equal(walk.truncated, false);
  assert.equal(walk.configRouter, false);
  assert.ok(recorded.paths.length > 0);
  const appRoot = path.join(root, "apps/web");
  for (const entry of recorded.paths) {
    const relative = path.relative(appRoot, entry);
    assert.ok(
      relative === "" || (!relative.startsWith("..") && !path.isAbsolute(relative)),
      `read outside the app root: ${entry}`,
    );
  }
  // A linked app root is never walked.
  await symlink(path.join(root, "apps/web"), path.join(root, "apps/alias"));
  assert.equal(await routeFiles(routeFs(), root, "apps/alias", "tanstack-router"), null);
});

test("routeFiles: Next's two routers, and siblings from the walk", async (t) => {
  const root = await workspace(t, {
    "app/page.tsx": "",
    "app/layout.tsx": "",
    "app/pricing/page.tsx": "",
    "app/pricing/layout.tsx": "",
    "app/pricing/PriceCard.tsx": "",
    "pages/about.tsx": "",
    "pages/about/index.tsx": "",
  });
  const walk = await routeFiles(routeFs(), root, ".", "next");
  assert.ok(walk);
  assert.deepEqual(ownerOf("/pricing", walk), {
    owner: { appRelPath: "app/pricing/page.tsx", convention: "next-app" },
  });
  assert.deepEqual(ownerOf("/about", walk), { refused: "several-files" });
  assert.deepEqual((await walk.siblings("app/pricing/page.tsx")).sort(), [
    "PriceCard.tsx",
    "layout.tsx",
    "page.tsx",
  ]);
  assert.deepEqual((await walk.siblings("app/page.tsx")).sort(), ["layout.tsx", "page.tsx"]);
});

test("React Router: flatRoutes() walks files; a literal routes.ts is a config router", async (t) => {
  const flat = await workspace(t, {
    "app/routes.ts":
      'import { flatRoutes } from "@react-router/fs-routes";\nexport default flatRoutes() satisfies RouteConfig;\n',
    "app/routes/_index.tsx": "",
    "app/routes/pricing.tsx": "",
  });
  const walked = await routeFiles(routeFs(), flat, ".", "react-router");
  assert.equal(walked?.configRouter, false);
  assert.deepEqual(plain(walked?.files), {
    "/": [{ appRelPath: "app/routes/_index.tsx", convention: "react-router-flat" }],
    "/pricing": [{ appRelPath: "app/routes/pricing.tsx", convention: "react-router-flat" }],
  });

  const literal = await workspace(t, {
    "app/routes.ts":
      'export default [index("routes/home.tsx"), route("pricing", "routes/pricing.tsx")] satisfies RouteConfig;\n',
    "app/routes/pricing.tsx": "",
  });
  const config = await routeFiles(routeFs(), literal, ".", "react-router");
  assert.equal(config?.configRouter, true);
  assert.equal(config?.files.size, 0);

  // Flat routes under a prefix, or beside explicit routes, aren't served where the files say: a config router too.
  for (const routes of [
    'export default [prefix("admin", [...(await flatRoutes())])] satisfies RouteConfig;\n',
    'export default [route("pricing", "routes/alt.tsx"), ...(await flatRoutes())] satisfies RouteConfig;\n',
    'export default [layout("routes/shell.tsx", [...(await flatRoutes())])] satisfies RouteConfig;\n',
  ]) {
    const mixed = await workspace(t, { "app/routes.ts": routes, "app/routes/pricing.tsx": "" });
    const walkedMixed = await routeFiles(routeFs(), mixed, ".", "react-router");
    assert.deepEqual([walkedMixed?.configRouter, walkedMixed?.files.size], [true, 0], routes);
  }
  const spread = await workspace(t, {
    "app/routes.ts": "export default [...(await flatRoutes())] satisfies RouteConfig;\n",
    "app/routes/pricing.tsx": "",
  });
  assert.equal(
    (await routeFiles(routeFs(), spread, ".", "react-router"))?.configRouter,
    false,
    "a lone spread is still flat",
  );

  const code = await workspace(t, {
    "app/routes.ts": "export default makeRoutes();\n",
    "app/routes/pricing.tsx": "",
  });
  assert.equal((await routeFiles(routeFs(), code, ".", "react-router"))?.configRouter, true);

  const outside = await workspace(t, { "routes.ts": "export default flatRoutes();\n" });
  const linked = await workspace(t, { "app/routes/pricing.tsx": "" });
  await symlink(path.join(outside, "routes.ts"), path.join(linked, "app/routes.ts"));
  assert.equal(
    (await routeFiles(routeFs(), linked, ".", "react-router"))?.configRouter,
    true,
    "a linked routes.ts is refused",
  );

  const missing = await workspace(t, { "app/routes/pricing.tsx": "" });
  assert.equal(
    (await routeFiles(routeFs(), missing, ".", "react-router"))?.files.has("/pricing"),
    true,
  );

  // A framework with no file convention is a config router too.
  assert.equal((await routeFiles(routeFs(), missing, ".", "vite"))?.configRouter, true);
  assert.equal((await routeFiles(routeFs(), missing, ".", undefined))?.configRouter, true);
});

test("a TanStack layout file is listed as a layout", async (t) => {
  const root = await workspace(t, {
    "src/routes/blog.tsx": "",
    "src/routes/blog.$slug.tsx": "",
    "src/routes/posts.tsx": "",
    "src/routes/posts.index.tsx": "",
    "src/routes/_auth.tsx": "",
    "src/routes/_auth.login.tsx": "",
  });
  const walk = await routeFiles(routeFs(), root, ".", "tanstack-start");
  assert.ok(walk);
  assert.deepEqual([...walk.layouts].sort(), ["/blog", "/posts"]);
  assert.deepEqual(plain(walk.files), {
    "/blog/[slug]": [{ appRelPath: "src/routes/blog.$slug.tsx", convention: "tanstack" }],
    "/login": [{ appRelPath: "src/routes/_auth.login.tsx", convention: "tanstack" }],
    "/posts": [{ appRelPath: "src/routes/posts.index.tsx", convention: "tanstack" }],
  });
  assert.deepEqual(ownerOf("/blog", walk), { refused: "layout" });
  assert.deepEqual(ownerOf("/posts", walk), {
    owner: { appRelPath: "src/routes/posts.index.tsx", convention: "tanstack" },
  });
});

test("a capped walk is truncated", async (t) => {
  const files: Record<string, string> = {};
  for (let index = 0; index < 2100; index += 1) files[`app/p${index}/page.tsx`] = "";
  const root = await workspace(t, files);
  const walk = await routeFiles(routeFs(), root, ".", "next");
  assert.equal(walk?.truncated, true);
});

test("readRegularFileBytes returns raw bytes and mode, and tells too-large from not-regular", async (t) => {
  const raw = Buffer.from([0xff, 0x00, 0xc3, 0x28, 0x0a, 0xe2, 0x82]);
  const root = await workspace(t, {
    "raw.bin": raw,
    "big.tsx": Buffer.alloc(600 * 1024, 0x61),
    "real/page.tsx": "x",
  });
  await chmod(path.join(root, "raw.bin"), 0o640);
  const read = await readRegularFileBytes(path.join(root, "raw.bin"), 512 * 1024);
  assert.equal(read.ok, true);
  assert.ok(read.ok);
  assert.ok(read.bytes.equals(raw), "byte for byte");
  assert.equal(read.mode, 0o640);

  assert.deepEqual(await readRegularFileBytes(path.join(root, "big.tsx"), 512 * 1024), {
    ok: false,
    reason: "too-large",
  });
  await symlink(path.join(root, "raw.bin"), path.join(root, "link.bin"));
  assert.deepEqual(await readRegularFileBytes(path.join(root, "link.bin"), 512 * 1024), {
    ok: false,
    reason: "not-regular",
  });
  await symlink(path.join(root, "real"), path.join(root, "linked-folder"));
  assert.deepEqual(
    await readRegularFileBytes(path.join(root, "linked-folder/page.tsx"), 512 * 1024),
    { ok: false, reason: "not-regular" },
    "a linked parent",
  );
  assert.deepEqual(await readRegularFileBytes(path.join(root, "real"), 512 * 1024), {
    ok: false,
    reason: "not-regular",
  });
  assert.deepEqual(await readRegularFileBytes(path.join(root, "absent.tsx"), 512 * 1024), {
    ok: false,
    reason: "missing",
  });
  if (process.platform !== "win32") {
    execFileSync("mkfifo", [path.join(root, "pipe")]);
    assert.deepEqual(await readRegularFileBytes(path.join(root, "pipe"), 512 * 1024), {
      ok: false,
      reason: "not-regular",
    });
  }
});

async function exists(target: string): Promise<boolean> {
  try {
    await lstat(target);
    return true;
  } catch {
    return false;
  }
}

test("confinedTarget refuses a link anywhere on the path and creates one folder at most", async (t) => {
  const outside = await workspace(t, {});
  const root = await workspace(t, { "app/pricing/page.tsx": "pricing", "real/page.tsx": "" });
  await symlink(outside, path.join(root, "app/pricing-v2"));
  assert.deepEqual(await confinedTarget(root, "app/pricing-v2/page.tsx", { create: true }), {
    ok: false,
    reason: "link",
  });
  assert.deepEqual(
    await writeConfinedFile(root, "app/pricing-v2/page.tsx", Buffer.from("copy"), 0o644, {
      create: true,
    }),
    { ok: false, reason: "link" },
  );
  assert.deepEqual(await readdir(outside), [], "nothing is written outside");

  await symlink(path.join(root, "real"), path.join(root, "linked"));
  assert.deepEqual(await confinedTarget(root, "linked/page.tsx", { create: false }), {
    ok: false,
    reason: "link",
  });
  await symlink(path.join(root, "app/pricing/page.tsx"), path.join(root, "app/pricing/alias.tsx"));
  assert.deepEqual(await confinedTarget(root, "app/pricing/alias.tsx", { create: false }), {
    ok: false,
    reason: "link",
  });

  // An existing folder: nothing created.
  assert.deepEqual(await confinedTarget(root, "app/pricing/page.tsx", { create: false }), {
    ok: true,
    absolute: path.resolve(root, "app/pricing/page.tsx"),
  });
  // A new folder: exactly that one.
  const made = await confinedTarget(root, "app/pricing-v3/page.tsx", { create: true });
  assert.deepEqual(made, {
    ok: true,
    absolute: path.resolve(root, "app/pricing-v3/page.tsx"),
    createdFolder: path.resolve(root, "app/pricing-v3"),
  });
  assert.equal((await lstat(path.join(root, "app/pricing-v3"))).isDirectory(), true);
  // Without `create`, a missing folder refuses and nothing is made.
  assert.equal(
    (await confinedTarget(root, "app/pricing-v4/page.tsx", { create: false })).ok,
    false,
  );
  assert.equal(await exists(path.join(root, "app/pricing-v4")), false);
  // A missing grandparent refuses: never more than one level.
  assert.equal(
    (await confinedTarget(root, "app/missing/deeper/page.tsx", { create: true })).ok,
    false,
  );
  assert.equal(await exists(path.join(root, "app/missing")), false);
  for (const bad of ["../x.tsx", "/etc/x.tsx", "app/../../x.tsx", "app//x.tsx", "app\\x.tsx", ""]) {
    assert.deepEqual(
      await confinedTarget(root, bad, { create: true }),
      { ok: false, reason: "outside" },
      JSON.stringify(bad),
    );
  }
});

test("writeConfinedFile writes wx, never over a file, and removes nothing when the write fails", async (t) => {
  const root = await workspace(t, { "app/pricing/page.tsx": "pricing" });
  const written = await writeConfinedFile(
    root,
    "app/pricing-v2/page.tsx",
    Buffer.from([0xff, 0x01]),
    0o600,
    { create: true },
  );
  assert.deepEqual(written, {
    ok: true,
    absolute: path.resolve(root, "app/pricing-v2/page.tsx"),
    createdFolder: path.resolve(root, "app/pricing-v2"),
  });
  assert.ok(
    (await readFile(path.join(root, "app/pricing-v2/page.tsx"))).equals(Buffer.from([0xff, 0x01])),
  );
  assert.equal((await lstat(path.join(root, "app/pricing-v2/page.tsx"))).mode & 0o777, 0o600);

  assert.deepEqual(
    await writeConfinedFile(root, "app/pricing/page.tsx", Buffer.from("over"), 0o644, {
      create: false,
    }),
    { ok: false, reason: "exists" },
  );
  assert.equal(await readFile(path.join(root, "app/pricing/page.tsx"), "utf8"), "pricing");

  // A case-insensitive volume answers EEXIST for `pricing-v3` when `Pricing-v3` is there.
  const clash = Object.assign(new Error("exists"), { code: "EEXIST" });
  const caseInsensitive = await writeConfinedFile(
    root,
    "app/pricing-v3/page.tsx",
    Buffer.from("x"),
    0o644,
    {
      create: true,
      fs: { writeFile: async () => Promise.reject(clash) },
    },
  );
  assert.deepEqual(caseInsensitive, { ok: false, reason: "exists" });
  // Aiden removes nothing on cleanup (Pullfrog r4724929189): the empty folder it made stays.
  assert.deepEqual(await readdir(path.join(root, "app/pricing-v3")), []);

  const failing = await writeConfinedFile(
    root,
    "app/pricing-v4/page.tsx",
    Buffer.from("x"),
    0o644,
    {
      create: true,
      fs: {
        writeFile: async () => Promise.reject(Object.assign(new Error("disk"), { code: "EIO" })),
      },
    },
  );
  assert.deepEqual(failing, { ok: false, reason: "io" });
  assert.deepEqual(await readdir(path.join(root, "app/pricing-v4")), []);
});

/** Whether `dir`'s volume finds a name under another case (APFS, NTFS), probed rather than assumed. */
async function caseInsensitive(dir: string): Promise<boolean> {
  await mkdir(path.join(dir, "Case-Probe"));
  try {
    return await exists(path.join(dir, "case-probe"));
  } finally {
    await rm(path.join(dir, "Case-Probe"), { recursive: true });
  }
}

test("a new page's folder already taken under another case, or by a file, is a taken slot", async (t) => {
  const root = await workspace(t, {
    "app/Pricing-v2/page.tsx": "theirs",
    "app/pricing-v3": "a file, not a folder",
  });
  const copy = () =>
    writeConfinedFile(root, "app/pricing-v2/page.tsx", Buffer.from("copy"), 0o644, {
      create: true,
    });
  if (await caseInsensitive(root)) {
    // The volume finds `pricing-v2` as `Pricing-v2`, and native realpath names it so: a taken name, not a link.
    assert.deepEqual(await copy(), { ok: false, reason: "exists" });
  } else {
    // A case-sensitive volume has no clash: `pricing-v2` is a folder of its own.
    assert.equal((await copy()).ok, true);
    // check-aiden-rules: allow no-source-grep-test reads a page file in a temp workspace, not Aiden source
    assert.equal(await readFile(path.join(root, "app/pricing-v2/page.tsx"), "utf8"), "copy");
  }
  // check-aiden-rules: allow no-source-grep-test reads a page file in a temp workspace, not Aiden source
  assert.equal(
    await readFile(path.join(root, "app/Pricing-v2/page.tsx"), "utf8"),
    "theirs",
    "the other page is never touched",
  );
  // A file where the new page's folder would go is taken on every volume.
  assert.deepEqual(
    await writeConfinedFile(root, "app/pricing-v3/page.tsx", Buffer.from("copy"), 0o644, {
      create: true,
    }),
    { ok: false, reason: "exists" },
  );
  // Not for a folder the path only passes through: that one is still a refusal.
  assert.deepEqual(
    await writeConfinedFile(root, "app/pricing-v3/deeper/page.tsx", Buffer.from("copy"), 0o644, {
      create: true,
    }),
    { ok: false, reason: "io" },
  );
});

/**
 * Swaps `app` for a link to `outside` and back around `during`, the way a
 * process racing the write would: the same folder (inode) comes back after.
 */
async function linkedOutDuring<T>(
  root: string,
  outside: string,
  during: () => Promise<T>,
): Promise<T> {
  const app = path.join(root, "app");
  const aside = path.join(root, "app-aside");
  await rename(app, aside);
  await symlink(outside, app);
  try {
    return await during();
  } finally {
    await rm(app);
    await rename(aside, app);
  }
}

/** The outside file's bytes, or none when it isn't there. */
const outsideBytes = async (file: string) =>
  (await readFile(file).catch(() => Buffer.alloc(0))).length;

test("confinement: a folder above a new page linked out while the page is created gets none of its bytes", async (t) => {
  const outside = await workspace(t, { "routes/keep.tsx": "" });
  const root = await workspace(t, { "app/routes/home.tsx": "" });
  const swapped = {
    writeFile: (file: string, bytes: Buffer, mode: number) =>
      linkedOutDuring(root, outside, () => createPageFile(file, bytes, mode)),
  };
  const written = await writeConfinedFile(
    root,
    "app/routes/pricing-v2.tsx",
    Buffer.from("the copy"),
    0o644,
    { create: false, fs: swapped },
  );
  assert.deepEqual(written, { ok: false, reason: "link" });
  assert.equal(
    await outsideBytes(path.join(outside, "routes/pricing-v2.tsx")),
    0,
    "no byte outside the workspace",
  );
  assert.equal(await exists(path.join(root, "app/routes/pricing-v2.tsx")), false);
});

/** Every entry under `dir`, recursively: what a create sent outside would leave, an empty file included. */
const entriesUnder = async (dir: string) => (await readdir(dir, { recursive: true })).sort();

for (const putBack of ["after the create", "at the end"] as const) {
  test(`confinement: a folder above a new page linked out from the folder's check until ${putBack} leaves nothing outside`, async (t) => {
    // Pullfrog r4724600691: the path names the outside for the create (and any check by path right after it), then is put back.
    const outside = await workspace(t, { "routes/keep.tsx": "" });
    const root = await workspace(t, { "app/routes/home.tsx": "" });
    let linked = false;
    const restore = async () => {
      if (!linked) return;
      linked = false;
      await rm(path.join(root, "app"));
      await rename(path.join(root, "app-aside"), path.join(root, "app"));
    };
    const racing = {
      writeFile: (file: string, bytes: Buffer, mode: number) =>
        createPageFile(file, bytes, mode, {
          beforeCreate: async () => {
            await rename(path.join(root, "app"), path.join(root, "app-aside"));
            await symlink(outside, path.join(root, "app"));
            linked = true;
          },
          ...(putBack === "after the create" ? { afterCreate: restore } : {}),
        }),
    };
    const written = await writeConfinedFile(
      root,
      "app/routes/pricing-v2.tsx",
      Buffer.from("the copy"),
      0o644,
      { create: false, fs: racing },
    ).finally(restore);
    assert.deepEqual(
      await entriesUnder(outside),
      ["routes", "routes/keep.tsx"],
      "nothing made outside the workspace, not even an empty file",
    );
    // check-aiden-rules: allow no-source-grep-test reads page files in a temp workspace, not Aiden source
    assert.deepEqual(
      [
        await readFile(path.join(outside, "routes/keep.tsx"), "utf8"),
        await readFile(path.join(root, "app/routes/home.tsx"), "utf8"),
      ],
      ["", ""],
      "and no other file changed or went",
    );
    if (written.ok) {
      // Linux creates through the folder's own handle: put back before the checks, the copy is in the workspace.
      assert.equal(putBack, "after the create");
      // check-aiden-rules: allow no-source-grep-test reads a page file in a temp workspace, not Aiden source
      assert.equal(
        await readFile(path.join(root, "app/routes/pricing-v2.tsx"), "utf8"),
        "the copy",
      );
    } else {
      if ("empty" in written) {
        // Linux made it in the held folder before the folder's check failed: emptied through its own handle and left, never removed.
        assert.deepEqual(written, {
          ok: false,
          reason: "link",
          empty: "app/routes/pricing-v2.tsx",
        });
        assert.equal(
          (await lstat(path.join(root, "app/routes/pricing-v2.tsx"))).size,
          0,
          "no byte of the copy",
        );
      } else {
        assert.deepEqual(written, { ok: false, reason: "link" });
        assert.deepEqual(
          await readdir(path.join(root, "app/routes")),
          ["home.tsx"],
          "nothing made in the workspace",
        );
      }
    }
  });
}

test("3d: a mock app's pages walk by TanStack's flat rule, and Trash finds the single owner of /settings", async (t) => {
  const root = await workspace(t, {
    "design-app/src/routes/index.tsx": "",
    "design-app/src/routes/settings.tsx": "",
    "design-app/src/routes/settings-v2.tsx": "",
    "design-app/src/routes/billing.index.tsx": "",
    "design-app/src/App.tsx": "",
  });
  // Vite alone is a config router: no file owns a page.
  assert.equal((await routeFiles(routeFs(), root, "design-app", "vite"))?.configRouter, true);
  const walk = await routeFiles(routeFs(), root, "design-app", { framework: "vite", mock: true });
  assert.ok(walk);
  assert.equal(walk.configRouter, false);
  assert.deepEqual(plain(walk.files), {
    "/": [{ appRelPath: "src/routes/index.tsx", convention: "tanstack" }],
    "/billing": [{ appRelPath: "src/routes/billing.index.tsx", convention: "tanstack" }],
    "/settings": [{ appRelPath: "src/routes/settings.tsx", convention: "tanstack" }],
    "/settings-v2": [{ appRelPath: "src/routes/settings-v2.tsx", convention: "tanstack" }],
  });
  assert.deepEqual(ownerOf("/settings", walk), {
    owner: { appRelPath: "src/routes/settings.tsx", convention: "tanstack" },
  });
});

// ── 5c: the in-place rewrite (S333), single-link reads (S341) and checkAbsent (S342) ──

const CAP = 512 * 1024;
const LINUX_ONLY =
  process.platform !== "linux" &&
  "the held-folder /proc/self/fd branch runs only on Linux (the Space runs it)";
const DESKTOP_ONLY =
  process.platform !== "darwin" &&
  process.platform !== "linux" &&
  "rewriteConfinedFile opens only on macOS and Linux";

/** Opens `rel` for a rewrite, failing the test when it doesn't open. */
async function opened(
  root: string,
  rel: string,
  options: Parameters<typeof rewriteConfinedFile>[3] = {},
) {
  const handle = await rewriteConfinedFile(root, rel, CAP, options);
  assert.ok(handle.ok, `expected ${rel} to open, got ${JSON.stringify(handle)}`);
  return handle;
}

test(
  "before is the file's bytes from the descriptor, and write puts new bytes in place: same inode, same mode, the new length",
  { skip: DESKTOP_ONLY },
  async (t) => {
    const root = await workspace(t, {
      "src/routes/pricing.tsx": "export default function Pricing() { return 1 }\n",
    });
    const file = path.join(root, "src/routes/pricing.tsx");
    await chmod(file, 0o640);
    const inode = (await lstat(file)).ino;
    const handle = await opened(root, "src/routes/pricing.tsx");
    try {
      assert.equal(
        handle.before.toString("utf8"),
        "export default function Pricing() { return 1 }\n",
      );
      assert.equal(handle.mode, 0o640);
      assert.deepEqual(await handle.write(Buffer.from("v2's code\n")), { ok: true });
    } finally {
      await handle.close();
    }
    const after = await lstat(file);
    assert.equal(after.ino, inode, "the same inode: never a rename");
    assert.equal(after.mode & 0o777, 0o640);
    assert.equal(after.size, "v2's code\n".length);
  },
);

test(
  "a shorter write leaves no old tail, and a longer one no truncation",
  { skip: DESKTOP_ONLY },
  async (t) => {
    const long = "a".repeat(5000);
    const root = await workspace(t, { "a.tsx": long, "b.tsx": "short" });
    const shorter = await opened(root, "a.tsx");
    assert.deepEqual(await shorter.write(Buffer.from("bb")), { ok: true });
    await shorter.close();
    // check-aiden-rules: allow no-source-grep-test reads a page file in a temp workspace, not Aiden source
    assert.equal(await readFile(path.join(root, "a.tsx"), "utf8"), "bb");
    const longer = await opened(root, "b.tsx");
    assert.deepEqual(await longer.write(Buffer.from(long)), { ok: true });
    await longer.close();
    // check-aiden-rules: allow no-source-grep-test reads a page file in a temp workspace, not Aiden source
    assert.equal(await readFile(path.join(root, "b.tsx"), "utf8"), long);
  },
);

test(
  "a link at the file, or at a folder above it, is link and nothing is written",
  { skip: DESKTOP_ONLY },
  async (t) => {
    const outside = await workspace(t, {
      "secret.tsx": "outside",
      "routes/pricing.tsx": "outside page",
    });
    const root = await workspace(t, { "src/routes/home.tsx": "home" });
    await symlink(path.join(outside, "secret.tsx"), path.join(root, "src/routes/pricing.tsx"));
    await symlink(path.join(outside, "routes"), path.join(root, "src/linked"));
    assert.deepEqual(await rewriteConfinedFile(root, "src/routes/pricing.tsx", CAP), {
      ok: false,
      reason: "link",
    });
    assert.deepEqual(await rewriteConfinedFile(root, "src/linked/pricing.tsx", CAP), {
      ok: false,
      reason: "link",
    });
    // check-aiden-rules: allow no-source-grep-test reads files in a temp workspace, not Aiden source
    assert.deepEqual(
      [
        await readFile(path.join(outside, "secret.tsx"), "utf8"),
        await readFile(path.join(outside, "routes/pricing.tsx"), "utf8"),
      ],
      ["outside", "outside page"],
    );
  },
);

test(
  "a folder above swapped for a link after the confinement check is link at the open, and the outside file keeps its bytes",
  { skip: DESKTOP_ONLY },
  async (t) => {
    const outside = await workspace(t, { "routes/pricing.tsx": "outside page" });
    const root = await workspace(t, { "app/routes/pricing.tsx": "inside page" });
    let swapped = false;
    // confinedTarget's last look is the parent's real path: the racer swaps `app` for a link just after it.
    const racing = {
      realpath: async (target: string) => {
        const real = await realpath(target);
        if (!swapped && target === path.join(root, "app/routes")) {
          swapped = true;
          await rename(path.join(root, "app"), path.join(root, "app-aside"));
          await symlink(outside, path.join(root, "app"));
        }
        return real;
      },
    };
    const result = await rewriteConfinedFile(root, "app/routes/pricing.tsx", CAP, { fs: racing });
    assert.ok(swapped);
    assert.deepEqual(result, { ok: false, reason: "link" });
    // check-aiden-rules: allow no-source-grep-test reads files in a temp workspace, not Aiden source
    assert.equal(await readFile(path.join(outside, "routes/pricing.tsx"), "utf8"), "outside page");
    // check-aiden-rules: allow no-source-grep-test reads files in a temp workspace, not Aiden source
    assert.equal(
      await readFile(path.join(root, "app-aside/routes/pricing.tsx"), "utf8"),
      "inside page",
    );
  },
);

test(
  "a hard-linked file (nlink 2) is not-regular and neither path changes",
  { skip: DESKTOP_ONLY },
  async (t) => {
    const outside = await workspace(t, {});
    const root = await workspace(t, { "src/routes/pricing.tsx": "shared" });
    await link(path.join(root, "src/routes/pricing.tsx"), path.join(outside, "elsewhere.tsx"));
    assert.deepEqual(await rewriteConfinedFile(root, "src/routes/pricing.tsx", CAP), {
      ok: false,
      reason: "not-regular",
    });
    // check-aiden-rules: allow no-source-grep-test reads files in a temp workspace, not Aiden source
    assert.deepEqual(
      [
        await readFile(path.join(root, "src/routes/pricing.tsx"), "utf8"),
        await readFile(path.join(outside, "elsewhere.tsx"), "utf8"),
      ],
      ["shared", "shared"],
    );
  },
);

test(
  "a folder, a FIFO and a missing file are not-regular, not-regular and missing",
  { skip: DESKTOP_ONLY },
  async (t) => {
    const root = await workspace(t, { "src/routes/page/inner.tsx": "" });
    // A folder at the path: O_RDWR refuses it at the open (EISDIR), which is not-regular, not io.
    assert.deepEqual(await rewriteConfinedFile(root, "src/routes/page", CAP), {
      ok: false,
      reason: "not-regular",
    });
    execFileSync("mkfifo", [path.join(root, "src/routes/pipe.tsx")]);
    assert.deepEqual(await rewriteConfinedFile(root, "src/routes/pipe.tsx", CAP), {
      ok: false,
      reason: "not-regular",
    });
    assert.deepEqual(await rewriteConfinedFile(root, "src/routes/absent.tsx", CAP), {
      ok: false,
      reason: "missing",
    });
  },
);

test("a file over the cap is too-large", { skip: DESKTOP_ONLY }, async (t) => {
  const root = await workspace(t, { "big.tsx": Buffer.alloc(64, 0x61) });
  assert.deepEqual(await rewriteConfinedFile(root, "big.tsx", 63), {
    ok: false,
    reason: "too-large",
  });
  const fits = await rewriteConfinedFile(root, "big.tsx", 64);
  assert.ok(fits.ok);
  await fits.close();
});

test(
  "on Linux, the held folder renamed away and replaced by another folder between open and write fails, and the new folder's file is untouched",
  { skip: LINUX_ONLY },
  async (t) => {
    const root = await workspace(t, { "src/routes/pricing.tsx": "held" });
    const handle = await opened(root, "src/routes/pricing.tsx", {
      race: {
        beforeWrite: async () => {
          await rename(path.join(root, "src/routes"), path.join(root, "src/routes-aside"));
          await mkdir(path.join(root, "src/routes"));
          await writeFile(path.join(root, "src/routes/pricing.tsx"), "theirs");
        },
      },
    });
    try {
      const written = await handle.write(Buffer.from("adopted"));
      assert.equal(written.ok, false);
      assert.ok(!written.ok && written.touched === false);
    } finally {
      await handle.close();
    }
    // check-aiden-rules: allow no-source-grep-test reads files in a temp workspace, not Aiden source
    assert.deepEqual(
      [
        await readFile(path.join(root, "src/routes/pricing.tsx"), "utf8"),
        await readFile(path.join(root, "src/routes-aside/pricing.tsx"), "utf8"),
      ],
      ["theirs", "held"],
    );
  },
);

test(
  "a file renamed away between open and write answers touched: false, and neither the moved file nor a new one at its path changes",
  { skip: DESKTOP_ONLY },
  async (t) => {
    const root = await workspace(t, { "src/routes/pricing.tsx": "held" });
    const handle = await opened(root, "src/routes/pricing.tsx", {
      race: {
        beforeWrite: async () => {
          await rename(
            path.join(root, "src/routes/pricing.tsx"),
            path.join(root, "src/routes/pricing.old.tsx"),
          );
          await writeFile(path.join(root, "src/routes/pricing.tsx"), "theirs");
        },
      },
    });
    try {
      const written = await handle.write(Buffer.from("adopted"));
      assert.equal(written.ok, false);
      assert.ok(!written.ok && written.touched === false);
    } finally {
      await handle.close();
    }
    // check-aiden-rules: allow no-source-grep-test reads files in a temp workspace, not Aiden source
    assert.deepEqual(
      [
        await readFile(path.join(root, "src/routes/pricing.tsx"), "utf8"),
        await readFile(path.join(root, "src/routes/pricing.old.tsx"), "utf8"),
      ],
      ["theirs", "held"],
    );
  },
);

test(
  "a folder renamed away and linked back between open and write answers touched: false, and the file isn't changed",
  { skip: DESKTOP_ONLY },
  async (t) => {
    const root = await workspace(t, { "src/routes/pricing.tsx": "held" });
    const handle = await opened(root, "src/routes/pricing.tsx", {
      race: {
        beforeWrite: async () => {
          // Round 2 (main r2-n1): the same inode is still reached at the old path, but only through a link.
          await rename(path.join(root, "src/routes"), path.join(root, "src/routes-aside"));
          await symlink("routes-aside", path.join(root, "src/routes"));
        },
      },
    });
    try {
      const written = await handle.write(Buffer.from("adopted"));
      assert.equal(written.ok, false);
      assert.ok(!written.ok && written.touched === false);
    } finally {
      await handle.close();
    }
    // check-aiden-rules: allow no-source-grep-test reads a page file in a temp workspace, not Aiden source
    assert.equal(await readFile(path.join(root, "src/routes-aside/pricing.tsx"), "utf8"), "held");
  },
);

test(
  "on macOS, a folder that can't be searched between open and write answers io, not link, with touched: false",
  {
    skip:
      (process.platform !== "darwin" && "the by-path check runs only on macOS") ||
      (process.getuid?.() === 0 && "root ignores folder permissions"),
  },
  async (t) => {
    const root = await workspace(t, { "src/routes/pricing.tsx": "held" });
    const routes = path.join(root, "src/routes");
    const handle = await opened(root, "src/routes/pricing.tsx", {
      // Round 3 (main nit 2): EACCES on the path check is the disk refusing, not the file having moved.
      race: { beforeWrite: () => chmod(routes, 0o600) },
    });
    try {
      assert.deepEqual(await handle.write(Buffer.from("adopted")), {
        ok: false,
        reason: "io",
        touched: false,
      });
    } finally {
      await handle.close();
      await chmod(routes, 0o755);
    }
    // check-aiden-rules: allow no-source-grep-test reads a page file in a temp workspace, not Aiden source
    assert.equal(await readFile(path.join(routes, "pricing.tsx"), "utf8"), "held");
  },
);

test("a platform other than darwin and linux is unavailable", async (t) => {
  const root = await workspace(t, { "a.tsx": "a" });
  for (const platform of ["win32", "freebsd"] as const) {
    assert.deepEqual(await rewriteConfinedFile(root, "a.tsx", CAP, { platform }), {
      ok: false,
      reason: "unavailable",
    });
  }
  // check-aiden-rules: allow no-source-grep-test reads a page file in a temp workspace, not Aiden source
  assert.equal(await readFile(path.join(root, "a.tsx"), "utf8"), "a");
});

test(
  "close after write leaves the bytes; close without write leaves the file as it was",
  { skip: DESKTOP_ONLY },
  async (t) => {
    const root = await workspace(t, { "a.tsx": "first", "b.tsx": "untouched" });
    const a = await opened(root, "a.tsx");
    await a.write(Buffer.from("second"));
    await a.close();
    const b = await opened(root, "b.tsx");
    await b.close();
    // check-aiden-rules: allow no-source-grep-test reads files in a temp workspace, not Aiden source
    assert.deepEqual(
      [
        await readFile(path.join(root, "a.tsx"), "utf8"),
        await readFile(path.join(root, "b.tsx"), "utf8"),
      ],
      ["second", "untouched"],
    );
  },
);

test(
  "a hard link made between open and write answers touched: false and the file is unchanged",
  { skip: DESKTOP_ONLY },
  async (t) => {
    const outside = await workspace(t, {});
    const root = await workspace(t, { "a.tsx": "original" });
    const handle = await opened(root, "a.tsx", {
      race: { beforeWrite: () => link(path.join(root, "a.tsx"), path.join(outside, "a-link.tsx")) },
    });
    try {
      assert.deepEqual(await handle.write(Buffer.from("adopted")), {
        ok: false,
        reason: "not-regular",
        touched: false,
      });
    } finally {
      await handle.close();
    }
    // check-aiden-rules: allow no-source-grep-test reads files in a temp workspace, not Aiden source
    assert.deepEqual(
      [
        await readFile(path.join(root, "a.tsx"), "utf8"),
        await readFile(path.join(outside, "a-link.tsx"), "utf8"),
      ],
      ["original", "original"],
    );
  },
);

test(
  "a short write is completed by the positional loop: handleWrite making every call write half still ends with the full new bytes",
  { skip: DESKTOP_ONLY },
  async (t) => {
    const root = await workspace(t, { "a.tsx": "x".repeat(300) });
    const calls: { offset: number; length: number; position: number }[] = [];
    const half =
      (real: PositionalWrite): PositionalWrite =>
      (buffer, offset, length, position) => {
        calls.push({ offset, length, position });
        return real(buffer, offset, Math.max(1, Math.floor(length / 2)), position);
      };
    const next = Buffer.from("0123456789".repeat(10));
    const handle = await opened(root, "a.tsx", { handleWrite: half });
    assert.deepEqual(await handle.write(next), { ok: true });
    await handle.close();
    assert.ok(calls.length > 1, "more than one call was needed");
    assert.ok(
      calls.every((call) => call.offset === call.position),
      "each call writes at its own offset, never the file's current one",
    );
    assert.ok((await readFile(path.join(root, "a.tsx"))).equals(next));
  },
);

test(
  "a write that throws after its first call answers touched: true; a second write of before through the same handle restores the old bytes",
  { skip: DESKTOP_ONLY },
  async (t) => {
    const old = "old bytes, longer than the new ones";
    const root = await workspace(t, { "a.tsx": old });
    let calls = 0;
    const failing =
      (real: PositionalWrite): PositionalWrite =>
      async (buffer, offset, length, position) => {
        calls += 1;
        if (calls === 2) throw Object.assign(new Error("disk full"), { code: "ENOSPC" });
        return real(buffer, offset, calls === 1 ? Math.min(3, length) : length, position);
      };
    const handle = await opened(root, "a.tsx", { handleWrite: failing });
    try {
      assert.deepEqual(await handle.write(Buffer.from("new code")), {
        ok: false,
        reason: "io",
        touched: true,
      });
      // check-aiden-rules: allow no-source-grep-test reads a page file in a temp workspace, not Aiden source
      assert.notEqual(await readFile(path.join(root, "a.tsx"), "utf8"), old, "half written");
      assert.deepEqual(await handle.write(handle.before), { ok: true });
    } finally {
      await handle.close();
    }
    // check-aiden-rules: allow no-source-grep-test reads a page file in a temp workspace, not Aiden source
    assert.equal(await readFile(path.join(root, "a.tsx"), "utf8"), old);
  },
);

test(
  "a third write, or a write after close, throws; close twice is fine",
  { skip: DESKTOP_ONLY },
  async (t) => {
    const root = await workspace(t, { "a.tsx": "a", "b.tsx": "b" });
    const a = await opened(root, "a.tsx");
    await a.write(Buffer.from("1"));
    await a.write(Buffer.from("2"));
    await assert.rejects(a.write(Buffer.from("3")));
    await a.close();
    await a.close();
    // check-aiden-rules: allow no-source-grep-test reads a page file in a temp workspace, not Aiden source
    assert.equal(await readFile(path.join(root, "a.tsx"), "utf8"), "2");
    const b = await opened(root, "b.tsx");
    await b.close();
    await assert.rejects(b.write(Buffer.from("late")));
    // check-aiden-rules: allow no-source-grep-test reads a page file in a temp workspace, not Aiden source
    assert.equal(await readFile(path.join(root, "b.tsx"), "utf8"), "b");
  },
);

test("readRegularFileBytes: with singleLink, a hard-linked file is not-regular; without it, it reads as today", async (t) => {
  const root = await workspace(t, { "a.tsx": "shared", "b.tsx": "alone" });
  await link(path.join(root, "a.tsx"), path.join(root, "a-too.tsx"));
  assert.deepEqual(
    await readRegularFileBytes(path.join(root, "a.tsx"), CAP, { singleLink: true }),
    { ok: false, reason: "not-regular" },
  );
  const plainRead = await readRegularFileBytes(path.join(root, "a.tsx"), CAP);
  assert.ok(plainRead.ok && plainRead.bytes.toString("utf8") === "shared");
  const single = await readRegularFileBytes(path.join(root, "b.tsx"), CAP, { singleLink: true });
  assert.ok(single.ok && single.bytes.toString("utf8") === "alone");
});

test("checkAbsent: a missing file is absent; a missing last folder is absent and isn't made", async (t) => {
  const root = await workspace(t, { "src/routes/home.tsx": "", "app/page.tsx": "" });
  assert.equal(await checkAbsent(root, "src/routes/pricing-v2.tsx"), "absent");
  assert.equal(await checkAbsent(root, "app/pricing-v2/page.tsx"), "absent");
  assert.equal(await exists(path.join(root, "app/pricing-v2")), false, "nothing made");
});

test("checkAbsent: a missing folder above it is io", async (t) => {
  const root = await workspace(t, { "app/page.tsx": "" });
  assert.equal(await checkAbsent(root, "app/missing/pricing-v2/page.tsx"), "io");
  assert.equal(await exists(path.join(root, "app/missing")), false);
});

test("checkAbsent: a file at the path is exists, and so is a non-folder where the last folder should be", async (t) => {
  const root = await workspace(t, {
    "src/routes/pricing-v2.tsx": "back",
    "app/pricing-v2": "a file",
  });
  assert.equal(await checkAbsent(root, "src/routes/pricing-v2.tsx"), "exists");
  assert.equal(await checkAbsent(root, "app/pricing-v2/page.tsx"), "exists");
  await mkdir(path.join(root, "src/routes/folder-v2.tsx"));
  assert.equal(
    await checkAbsent(root, "src/routes/folder-v2.tsx"),
    "exists",
    "a folder at the file's path is taken too",
  );
});

test("checkAbsent: a link at the last folder, at the file, or above is io", async (t) => {
  const outside = await workspace(t, { "page.tsx": "outside" });
  const root = await workspace(t, { "app/page.tsx": "", "src/routes/home.tsx": "" });
  await symlink(outside, path.join(root, "app/pricing-v2"));
  assert.equal(await checkAbsent(root, "app/pricing-v2/page.tsx"), "io");
  assert.equal(
    await checkAbsent(root, "app/pricing-v2/other.tsx"),
    "io",
    "even for a name the link's target lacks",
  );
  await symlink(path.join(outside, "page.tsx"), path.join(root, "src/routes/pricing-v2.tsx"));
  assert.equal(await checkAbsent(root, "src/routes/pricing-v2.tsx"), "io");
  await symlink(path.join(root, "src"), path.join(root, "alias"));
  assert.equal(await checkAbsent(root, "alias/routes/pricing-v3.tsx"), "io");
  for (const bad of ["../x.tsx", "/etc/x.tsx", "app//x.tsx", ""])
    assert.equal(await checkAbsent(root, bad), "io", JSON.stringify(bad));
});

test("checkAbsent: on a case-insensitive volume, Pricing-v2/ for pricing-v2/page.tsx is exists, and so is Pricing-v3.tsx for pricing-v3.tsx", async (t) => {
  const root = await workspace(t, {
    "app/Pricing-v2/other.tsx": "theirs",
    "src/routes/Pricing-v3.tsx": "theirs",
  });
  if (!(await caseInsensitive(root))) {
    t.skip("this volume is case-sensitive, so the names don't clash");
    return;
  }
  assert.equal(await checkAbsent(root, "app/pricing-v2/page.tsx"), "exists");
  assert.equal(await checkAbsent(root, "src/routes/pricing-v3.tsx"), "exists");
});
