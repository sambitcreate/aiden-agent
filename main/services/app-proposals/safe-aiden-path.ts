// Containment-safe file path resolution for host-owned writes under `.aiden/` roots.
//
// Anchors at `realpath(trustedBaseDir)` (handling macOS `/var` -> `/private/var` cleanly),
// walks each directory segment with `lstat` + non-recursive `mkdir` + `realpath` containment
// so a symlinked `.aiden` or intermediate directory can never escape `trustedBaseDir`, and
// rejects symlinks or non-regular files at the leaf.

import * as fs from "node:fs/promises";
import * as path from "node:path";

function isPathStrictlyInside(realBase: string, candidate: string): boolean {
  const rel = path.relative(realBase, candidate);
  return Boolean(rel) && !rel.startsWith("..") && !path.isAbsolute(rel);
}

export async function resolveSafeAidenFilePath(
  trustedBaseDir: string,
  relativeSegments: readonly string[],
): Promise<string> {
  if (relativeSegments.length === 0) {
    throw new Error("Target path must contain at least one segment.");
  }
  for (const seg of relativeSegments) {
    if (
      !seg ||
      seg === "." ||
      seg === ".." ||
      seg.includes("/") ||
      seg.includes("\\") ||
      seg.includes("\0")
    ) {
      throw new Error(`Invalid path segment "${seg}".`);
    }
  }

  // Ensure the trusted base directory exists, then pin to its canonical realpath.
  await fs.mkdir(trustedBaseDir, { recursive: true });
  const realBase = await fs.realpath(trustedBaseDir);

  let currentDir = realBase;
  for (let i = 0; i < relativeSegments.length - 1; i += 1) {
    const seg = relativeSegments[i]!;
    const nextPath = path.join(currentDir, seg);
    const existing = await fs.lstat(nextPath).catch((err: NodeJS.ErrnoException) => {
      if (err.code === "ENOENT") return null;
      throw err;
    });
    if (existing === null) {
      await fs.mkdir(nextPath);
    } else if (existing.isSymbolicLink() || !existing.isDirectory()) {
      throw new Error("Refusing to traverse a symbolic link or non-directory inside .aiden.");
    }
    const realNext = await fs.realpath(nextPath);
    if (!isPathStrictlyInside(realBase, realNext)) {
      throw new Error("Target path escapes the allowed directory.");
    }
    currentDir = realNext;
  }

  const leafName = relativeSegments[relativeSegments.length - 1]!;
  const targetFile = path.join(currentDir, leafName);
  const leafStat = await fs.lstat(targetFile).catch((err: NodeJS.ErrnoException) => {
    if (err.code === "ENOENT") return null;
    throw err;
  });
  if (leafStat !== null) {
    if (leafStat.isSymbolicLink()) {
      throw new Error("Refusing to overwrite a symbolic link.");
    }
    if (!leafStat.isFile()) {
      throw new Error("Refusing to overwrite a non-regular file.");
    }
  }

  if (!isPathStrictlyInside(realBase, targetFile)) {
    throw new Error("Target file escapes the allowed directory.");
  }
  return targetFile;
}
