// Resolving a page-reported source in main (design mode v2 Phase 4a, S120,
// S143). A live frame's bridge reports where an element came from (the React
// walk's path and line, or a `data-aiden-src` stamp). The page runs first and
// can say anything (S11), so a path is shown, sent or used only after this
// resolves it to a workspace-relative file:
//
// - an app-relative path is resolved inside the app root, a `base:
//   "workspace"` path (a design app's `ws:` stamp, S111) and a design page's
//   stamp inside the workspace;
// - every segment from the workspace's real path, through the app root, to
//   the file is `lstat`ed, and any link refuses;
// - hidden segments, `node_modules`, protected credential paths and files
//   that aren't source or style files refuse;
// - the target is a regular file of at most 4 MiB, and a line is kept only
//   when it fits inside the file, counted in one bounded `O_NOFOLLOW` read.
//
// What a page can learn is at most whether such a file exists and whether a
// line number fits in it, never its contents.

import { constants as fsConstants } from "node:fs";
import fs from "node:fs/promises";
import path from "node:path";

import { isAppSourcePath } from "../../../../renderer/shared/design-canvas/app-frame.js";
import { isDesignRelativePath } from "../../../../renderer/shared/design-canvas/schema.js";
import { isEnvironmentSecretPath, isProtectedCredentialPath } from "../../model-file-policy.js";

export type ElementSourceRequest = { appRoot: string; path: string; line?: number; base?: "workspace" };
export type ResolvedElementSource = { path: string; line?: number };

/** S143's source and style extensions, compared lower-cased. */
export const ELEMENT_SOURCE_EXTENSIONS: ReadonlySet<string> = new Set([
  ".tsx", ".ts", ".jsx", ".js", ".mjs", ".cjs", ".vue", ".svelte", ".astro", ".html", ".css", ".scss", ".mdx",
]);

export const ELEMENT_SOURCE_MAX_BYTES = 4 * 1024 * 1024;
const MAX_LINE = 10_000_000;

function segmentsOf(relative: string): string[] {
  return relative === "." ? [] : relative.split("/");
}

/** Lines in a file's bytes: each newline, plus a last line with no newline after it. */
function lineCount(bytes: Buffer): number {
  let count = 0;
  for (let index = 0; index < bytes.length; index += 1) if (bytes[index] === 0x0a) count += 1;
  return bytes.length > 0 && bytes[bytes.length - 1] !== 0x0a ? count + 1 : count;
}

async function countLines(file: string, expected: { dev: number; ino: number }): Promise<number | null> {
  let handle: fs.FileHandle | null = null;
  try {
    // Non-blocking, so a file swapped for a pipe after the walk can't hold the open.
    handle = await fs.open(file, fsConstants.O_RDONLY | (fsConstants.O_NOFOLLOW ?? 0) | (fsConstants.O_NONBLOCK ?? 0));
    const stat = await handle.stat();
    // The file read is the one the walk checked, and it's still small.
    if (!stat.isFile() || stat.dev !== expected.dev || stat.ino !== expected.ino || stat.size > ELEMENT_SOURCE_MAX_BYTES) return null;
    // Read to the end, one byte past the size, so a short read can't drop lines
    // and a file that grew since the stat is caught; a changed file keeps no line.
    const buffer = Buffer.alloc(stat.size + 1);
    let length = 0;
    while (length < buffer.length) {
      const { bytesRead } = await handle.read(buffer, length, buffer.length - length, length);
      if (bytesRead === 0) break;
      length += bytesRead;
    }
    if (length > stat.size) return null;
    return lineCount(buffer.subarray(0, length));
  } catch {
    return null;
  } finally {
    await handle?.close().catch(() => undefined);
  }
}

/**
 * A page-reported source as a workspace-relative `{path, line?}`, or null when
 * it can't be named under S143's rules.
 */
export async function resolveElementSource(workspaceRoot: string, request: ElementSourceRequest): Promise<ResolvedElementSource | null> {
  if (!isAppSourcePath(request.path)) return null;
  if (request.appRoot !== "." && !isDesignRelativePath(request.appRoot)) return null;
  if (!ELEMENT_SOURCE_EXTENSIONS.has(path.posix.extname(request.path).toLowerCase())) return null;
  const segments = request.base === "workspace" ? segmentsOf(request.path) : [...segmentsOf(request.appRoot), ...segmentsOf(request.path)];
  if (segments.length === 0 || segments.some((segment) => !segment || segment.startsWith(".") || segment.toLowerCase() === "node_modules")) return null;
  const relative = segments.join("/");
  if (isProtectedCredentialPath(relative, "file") || isEnvironmentSecretPath(relative)) return null;

  let current: string;
  try {
    current = await fs.realpath(workspaceRoot);
  } catch {
    return null;
  }
  let last: import("node:fs").Stats | null = null;
  for (let index = 0; index < segments.length; index += 1) {
    current = path.join(current, segments[index]!);
    try {
      last = await fs.lstat(current);
    } catch {
      return null;
    }
    if (last.isSymbolicLink()) return null;
    const final = index === segments.length - 1;
    if (!final && !last.isDirectory()) return null;
  }
  if (!last || !last.isFile() || last.size > ELEMENT_SOURCE_MAX_BYTES) return null;

  const resolved: ResolvedElementSource = { path: relative };
  const line = request.line;
  if (typeof line === "number" && Number.isInteger(line) && line > 0 && line <= MAX_LINE) {
    const count = await countLines(current, { dev: last.dev, ino: last.ino });
    if (count !== null && line <= count) resolved.line = line;
  }
  return resolved;
}
