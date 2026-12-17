import assert from "node:assert/strict";
import * as fs from "node:fs/promises";
import * as path from "node:path";
import test from "node:test";
import { temporaryDirectory } from "../shared/temp-dir-test-support.js";
import { linuxRecoveryUse } from "./workspace-files.js";

test(
  "Linux recovery inspection detects current-user open descriptors",
  { skip: process.platform !== "linux" },
  async (t) => {
    const root = await temporaryDirectory(t, "aiden-files-test-");
    const file = path.join(root, "recovery.txt");
    await fs.writeFile(file, "original");
    const procRoot = path.join(root, "proc");
    const processRoot = path.join(procRoot, String(process.pid));
    await fs.mkdir(path.join(processRoot, "fd"), { recursive: true });
    await fs.symlink(file, path.join(processRoot, "fd", "7"));
    assert.equal(await linuxRecoveryUse(file, procRoot), "open");
    await fs.rm(path.join(processRoot, "fd", "7"));
    assert.equal(await linuxRecoveryUse(file, procRoot), "clear");
  },
);
