import assert from "node:assert/strict";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import test from "node:test";
import { resolveSafeAidenFilePath } from "./safe-aiden-path.js";

test("resolveSafeAidenFilePath enforces segment validation, symlink confinement, and regular-file leaf checks", async (t) => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-safe-path-"));
  const outside = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-outside-"));
  t.after(async () => {
    await fs.rm(root, { recursive: true, force: true });
    await fs.rm(outside, { recursive: true, force: true });
  });

  const baseDir = path.join(root, ".aiden");

  // Valid nested path creates intermediate directories safely inside canonical baseDir.
  const valid = await resolveSafeAidenFilePath(baseDir, ["agents", "reviewer.md"]);
  const realBase = await fs.realpath(baseDir);
  assert.equal(valid, path.join(realBase, "agents", "reviewer.md"));

  // Rejects empty segments, traversal, separators, and NUL bytes.
  await assert.rejects(resolveSafeAidenFilePath(baseDir, []), /at least one segment/u);
  for (const bad of ["..", ".", "a/b", "a\\b", "bad\0name", ""]) {
    await assert.rejects(resolveSafeAidenFilePath(baseDir, [bad]), /Invalid path segment/u);
  }

  // Rejects symlinked intermediate directory pointing outside trusted baseDir.
  const symlinkDir = path.join(realBase, "escaped-dir");
  await fs.symlink(outside, symlinkDir);
  await assert.rejects(
    resolveSafeAidenFilePath(baseDir, ["escaped-dir", "evil.md"]),
    /symbolic link/u,
  );

  // Rejects symlinked leaf file pointing outside trusted baseDir.
  const outsideFile = path.join(outside, "target.txt");
  await fs.writeFile(outsideFile, "secret", "utf8");
  const symlinkLeaf = path.join(realBase, "agents", "link.md");
  await fs.symlink(outsideFile, symlinkLeaf);
  await assert.rejects(resolveSafeAidenFilePath(baseDir, ["agents", "link.md"]), /symbolic link/u);

  // Rejects overwriting an existing directory as a leaf file.
  await fs.mkdir(path.join(realBase, "agents", "dir-leaf"));
  await assert.rejects(
    resolveSafeAidenFilePath(baseDir, ["agents", "dir-leaf"]),
    /non-regular file/u,
  );
});
