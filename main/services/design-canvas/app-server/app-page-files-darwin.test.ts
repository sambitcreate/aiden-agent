import assert from "node:assert/strict";
import { chmod, lstat, mkdir, mkdtemp, readFile, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import test, { type TestContext } from "node:test";
import { checkAbsent, rewriteConfinedFile } from "./app-page-files.js";

async function workspace(t: TestContext, files: Record<string, string | Buffer>): Promise<string> {
  const root = await realpath(await mkdtemp(path.join(tmpdir(), "aiden-page-files-")));
  t.after(() => rm(root, { recursive: true, force: true }));
  for (const [relative, text] of Object.entries(files)) {
    await mkdir(path.dirname(path.join(root, relative)), { recursive: true });
    await writeFile(path.join(root, relative), text);
  }
  return root;
}

const CAP = 512 * 1024;

async function exists(target: string): Promise<boolean> {
  try {
    await lstat(target);
    return true;
  } catch {
    return false;
  }
}

async function caseInsensitive(dir: string): Promise<boolean> {
  await mkdir(path.join(dir, "Case-Probe"));
  try {
    return await exists(path.join(dir, "case-probe"));
  } finally {
    await rm(path.join(dir, "Case-Probe"), { recursive: true });
  }
}

async function opened(
  root: string,
  rel: string,
  options: Parameters<typeof rewriteConfinedFile>[3] = {},
) {
  const handle = await rewriteConfinedFile(root, rel, CAP, options);
  assert.ok(handle.ok, `expected ${rel} to open, got ${JSON.stringify(handle)}`);
  return handle;
}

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
