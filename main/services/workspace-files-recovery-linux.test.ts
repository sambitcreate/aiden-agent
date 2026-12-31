import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import * as fs from "node:fs/promises";
import * as path from "node:path";
import test from "node:test";
import { promisify } from "node:util";
import { temporaryDirectory } from "../shared/temp-dir-test-support.js";
import { desktopLeaseHelperPath } from "./process-lifetime-lock.js";
import { linuxRecoveryUse, recoveryUse } from "./workspace-files.js";

const execFileAsync = promisify(execFile);

async function ensureLeaseFlockHelper(): Promise<string> {
  const helper = desktopLeaseHelperPath();
  try {
    await fs.access(helper);
    return helper;
  } catch {
    await execFileAsync(process.execPath, [
      path.resolve(process.cwd(), "scripts", "build-lease-flock.mjs"),
    ]);
    return helper;
  }
}

async function createExitCodeHelper(root: string, name: string, code: number): Promise<string> {
  const scriptPath = path.join(root, name);
  await fs.writeFile(scriptPath, `#!/bin/sh\nexit ${code}\n`, { mode: 0o755 });
  return scriptPath;
}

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

test(
  "native --check-open probe detects clear files, open descriptors, and fails closed on symlinks",
  { skip: process.platform !== "linux" },
  async (t) => {
    const helper = await ensureLeaseFlockHelper();
    const root = await temporaryDirectory(t, "aiden-native-probe-");
    const file = path.join(root, "recovery.txt");
    await fs.writeFile(file, "original");

    // Empty synthetic procRoot proves clear/open/unknown come from the native probe, not /proc fallback.
    const emptyProcRoot = path.join(root, "empty-proc");
    await fs.mkdir(emptyProcRoot);

    assert.equal(await recoveryUse(file, { helperPath: helper, procRoot: emptyProcRoot }), "clear");

    const handle = await fs.open(file, "r+");
    try {
      assert.equal(
        await recoveryUse(file, { helperPath: helper, procRoot: emptyProcRoot }),
        "open",
      );
    } finally {
      await handle.close();
    }
    assert.equal(await recoveryUse(file, { helperPath: helper, procRoot: emptyProcRoot }), "clear");

    const symlinkPath = path.join(root, "recovery-link.txt");
    await fs.symlink(file, symlinkPath);
    assert.equal(
      await recoveryUse(symlinkPath, { helperPath: helper, procRoot: emptyProcRoot }),
      "unknown",
    );

    const directoryPath = path.join(root, "subdir");
    await fs.mkdir(directoryPath);
    assert.equal(
      await recoveryUse(directoryPath, { helperPath: helper, procRoot: emptyProcRoot }),
      "unknown",
    );
  },
);

test(
  "recoveryUse falls back to linuxRecoveryUse on missing helper or exit code 12, and fails closed on exit code 11",
  { skip: process.platform !== "linux" },
  async (t) => {
    const root = await temporaryDirectory(t, "aiden-recovery-fallback-");
    const file = path.join(root, "recovery.txt");
    await fs.writeFile(file, "original");

    const procRoot = path.join(root, "proc");
    const fdDir = path.join(procRoot, String(process.pid), "fd");
    await fs.mkdir(fdDir, { recursive: true });
    const fdEntry = path.join(fdDir, "42");

    const missingHelper = path.join(root, "does-not-exist");
    await fs.symlink(file, fdEntry);
    assert.equal(await recoveryUse(file, { helperPath: missingHelper, procRoot }), "open");
    await fs.rm(fdEntry);
    assert.equal(await recoveryUse(file, { helperPath: missingHelper, procRoot }), "clear");

    const unsupportedHelper = await createExitCodeHelper(root, "helper-exit-12.sh", 12);
    await fs.symlink(file, fdEntry);
    assert.equal(await recoveryUse(file, { helperPath: unsupportedHelper, procRoot }), "open");
    await fs.rm(fdEntry);
    assert.equal(await recoveryUse(file, { helperPath: unsupportedHelper, procRoot }), "clear");

    const failClosedHelper = await createExitCodeHelper(root, "helper-exit-11.sh", 11);
    assert.equal(await recoveryUse(file, { helperPath: failClosedHelper, procRoot }), "unknown");
  },
);

test(
  "bounded linuxRecoveryUse scans multiple processes and fails closed on unreadable same-user fd directories",
  { skip: process.platform !== "linux" },
  async (t) => {
    const root = await temporaryDirectory(t, "aiden-bounded-proc-");
    const file = path.join(root, "recovery.txt");
    const unrelated = path.join(root, "other.txt");
    await fs.writeFile(file, "original");
    await fs.writeFile(unrelated, "other");

    const procRoot = path.join(root, "proc");
    for (let pid = 1000; pid < 1040; pid += 1) {
      const fdDir = path.join(procRoot, String(pid), "fd");
      await fs.mkdir(fdDir, { recursive: true });
      await Promise.all(
        Array.from({ length: 10 }, (_, index) =>
          fs.symlink(unrelated, path.join(fdDir, String(index))),
        ),
      );
    }
    assert.equal(await linuxRecoveryUse(file, procRoot), "clear");

    const targetFd = path.join(procRoot, "1025", "fd", "99");
    await fs.symlink(file, targetFd);
    assert.equal(await linuxRecoveryUse(file, procRoot), "open");
    await fs.rm(targetFd);

    if (process.getuid?.() !== 0) {
      const blockedFdDir = path.join(procRoot, "1030", "fd");
      await fs.chmod(blockedFdDir, 0o000);
      try {
        assert.equal(await linuxRecoveryUse(file, procRoot), "unknown");
      } finally {
        await fs.chmod(blockedFdDir, 0o700);
      }
    }
  },
);
