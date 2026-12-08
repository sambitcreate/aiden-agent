import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import test from "node:test";
import { promisify } from "node:util";
import { quarantineDownloadedFile, quarantineValue } from "./download-quarantine.js";

test("the quarantine value names Aiden and the time, like a browser download", () => {
  assert.match(quarantineValue(0x65000000 * 1000), /^0083;65000000;Aiden;[0-9A-F-]{36}$/u);
});

test(
  "a saved app download carries com.apple.quarantine on macOS",
  {
    skip: process.platform !== "darwin",
  },
  async (t) => {
    const dir = await fs.mkdtemp(path.join(os.tmpdir(), "download-quarantine-"));
    t.after(() => fs.rm(dir, { recursive: true, force: true }));
    const file = path.join(dir, "report.pdf");
    await fs.writeFile(file, "x");
    assert.equal(await quarantineDownloadedFile(file), true);
    const { stdout } = await promisify(execFile)("/usr/bin/xattr", [
      "-p",
      "com.apple.quarantine",
      file,
    ]);
    assert.match(stdout.trim(), /^0083;[0-9a-f]+;Aiden;/u);
  },
);

test("elsewhere, or for a file that is gone, nothing is marked and nothing throws", async () => {
  assert.equal(await quarantineDownloadedFile("/nonexistent/file", "linux"), false);
  if (process.platform === "darwin")
    assert.equal(await quarantineDownloadedFile("/nonexistent/aiden-file"), false);
});
