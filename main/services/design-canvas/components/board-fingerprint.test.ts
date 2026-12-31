// Board launch fingerprint tests (design mode v2 Phase 6a, S394).

import assert from "node:assert/strict";
import { mkdir, mkdtemp, rm, symlink, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { readBoardSurface } from "./board-fingerprint.js";

async function tempDir(prefix: string): Promise<string> {
  return mkdtemp(path.join(os.tmpdir(), prefix));
}

test("fingerprint changes on config/package/lockfile/RC edits and ignores *.canvas.tsx and .aiden/canvas/setup.tsx", async (t) => {
  const ws = await tempDir("aiden-board-fp-");
  t.after(async () => {
    await rm(ws, { recursive: true, force: true });
  });

  await mkdir(path.join(ws, "src"), { recursive: true });
  await mkdir(path.join(ws, ".aiden", "canvas"), { recursive: true });
  await writeFile(
    path.join(ws, "package.json"),
    JSON.stringify({ name: "demo", dependencies: { react: "19.2.7" } }),
  );
  await writeFile(path.join(ws, "package-lock.json"), JSON.stringify({ lockfileVersion: 3 }));
  await writeFile(path.join(ws, "vite.config.ts"), "export default {};\n");
  await writeFile(path.join(ws, "tsconfig.json"), "{}\n");
  await writeFile(
    path.join(ws, "src", "Button.canvas.tsx"),
    "export function Primary() { return null; }\n",
  );
  await writeFile(
    path.join(ws, ".aiden", "canvas", "setup.tsx"),
    "export default function S({ children }: any) { return children; }\n",
  );

  const r1 = await readBoardSurface(ws, ".");
  assert.ok("fingerprint" in r1);
  assert.ok(r1.launchFiles.includes("vite.config.ts"));
  assert.ok(r1.launchFiles.includes("tsconfig.json"));

  // Editing canvas file or setup.tsx does NOT change fingerprint
  await writeFile(
    path.join(ws, "src", "Button.canvas.tsx"),
    "export function Primary() { return <div />; }\n",
  );
  await writeFile(
    path.join(ws, ".aiden", "canvas", "setup.tsx"),
    "export default function S({ children }: any) { return <div>{children}</div>; }\n",
  );
  const r2 = await readBoardSurface(ws, ".");
  assert.ok("fingerprint" in r2);
  assert.equal(r2.fingerprint, r1.fingerprint, "canvas and setup edits keep fingerprint unchanged");

  // Editing vite.config.ts DOES change fingerprint
  await writeFile(path.join(ws, "vite.config.ts"), "export default { plugins: [] };\n");
  const r3 = await readBoardSurface(ws, ".");
  assert.ok("fingerprint" in r3);
  assert.notEqual(r3.fingerprint, r1.fingerprint, "vite.config edit changes fingerprint");

  // Adding postcss.config.js or .npmrc or tailwind.config.ts or aiden.mock.json DOES change fingerprint
  await writeFile(path.join(ws, "postcss.config.js"), "export default {};\n");
  const r4 = await readBoardSurface(ws, ".");
  assert.ok("fingerprint" in r4);
  assert.notEqual(r4.fingerprint, r3.fingerprint);
  assert.ok(r4.launchFiles.includes("postcss.config.js"));
});

test("refuses symlinked or oversized config file with launch-file-unreadable", async (t) => {
  const ws = await tempDir("aiden-board-fp-bad-");
  const outside = await tempDir("aiden-board-fp-out-");
  t.after(async () => {
    await rm(ws, { recursive: true, force: true });
    await rm(outside, { recursive: true, force: true });
  });

  await writeFile(path.join(ws, "package.json"), JSON.stringify({ name: "demo" }));
  await writeFile(path.join(outside, "vite.config.ts"), "export default {};\n");
  await symlink(path.join(outside, "vite.config.ts"), path.join(ws, "vite.config.ts"));

  const linkRes = await readBoardSurface(ws, ".");
  assert.deepEqual(linkRes, { problem: "launch-file-unreadable", file: "vite.config.ts" });

  await rm(path.join(ws, "vite.config.ts"));
  await writeFile(path.join(ws, "vite.config.ts"), "x".repeat(1024 * 1024 + 10));
  const bigRes = await readBoardSurface(ws, ".");
  assert.deepEqual(bigRes, { problem: "launch-file-unreadable", file: "vite.config.ts" });
});

test("6b bundled-vite skips vite.config.*, hashes confined relative tsconfig extends chain, and incorporates bundledLockHash", async (t) => {
  const ws = await tempDir("aiden-board-fp-next-");
  t.after(async () => {
    await rm(ws, { recursive: true, force: true });
  });

  await writeFile(
    path.join(ws, "package.json"),
    JSON.stringify({ name: "next-app", dependencies: { next: "15.3.0", react: "19.0.0" } }),
  );
  await writeFile(path.join(ws, "vite.config.ts"), "export default { a: 1 };\n");
  await writeFile(
    path.join(ws, "tsconfig.base.json"),
    JSON.stringify({ compilerOptions: { baseUrl: "." } }),
  );
  await writeFile(
    path.join(ws, "tsconfig.json"),
    JSON.stringify({
      extends: "./tsconfig.base.json",
      compilerOptions: { paths: { "@/*": ["./src/*"] } },
    }),
  );

  const r1 = await readBoardSurface(ws, ".", {
    runtime: "bundled-vite",
    bundledLockHash: "aaaaaaaaaaaaaaaa",
  });
  assert.ok("fingerprint" in r1);
  assert.equal(
    r1.launchFiles.includes("vite.config.ts"),
    false,
    "bundled-vite must skip vite.config.*",
  );
  assert.equal(r1.launchFiles.includes("tsconfig.json"), true);
  assert.equal(
    r1.launchFiles.includes("tsconfig.base.json"),
    true,
    "confined relative extends file is hashed and listed",
  );

  // Editing vite.config.ts does NOT change bundled-vite fingerprint
  await writeFile(path.join(ws, "vite.config.ts"), "export default { a: 2 };\n");
  const r2 = await readBoardSurface(ws, ".", {
    runtime: "bundled-vite",
    bundledLockHash: "aaaaaaaaaaaaaaaa",
  });
  assert.ok("fingerprint" in r2);
  assert.equal(r2.fingerprint, r1.fingerprint);

  // Editing tsconfig.base.json DOES change bundled-vite fingerprint
  await writeFile(
    path.join(ws, "tsconfig.base.json"),
    JSON.stringify({ compilerOptions: { baseUrl: "./src" } }),
  );
  const r3 = await readBoardSurface(ws, ".", {
    runtime: "bundled-vite",
    bundledLockHash: "aaaaaaaaaaaaaaaa",
  });
  assert.ok("fingerprint" in r3);
  assert.notEqual(r3.fingerprint, r1.fingerprint);

  // Changing bundledLockHash DOES change bundled-vite fingerprint
  const r4 = await readBoardSurface(ws, ".", {
    runtime: "bundled-vite",
    bundledLockHash: "bbbbbbbbbbbbbbbb",
  });
  assert.ok("fingerprint" in r4);
  assert.notEqual(r4.fingerprint, r3.fingerprint);
});
