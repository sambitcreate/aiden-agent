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
    const handle = await fs.open(file, "r");
    assert.equal(await linuxRecoveryUse(file), "open");
    await handle.close();
    assert.equal(await linuxRecoveryUse(file), "clear");
  },
);
