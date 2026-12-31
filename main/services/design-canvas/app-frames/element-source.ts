// Resolving a page-reported source in main (design mode v2 Phase 4a, S120,
// S143, S166, S167). A live frame's bridge reports where an element came from
// (the React walk's path and line, or a `data-aiden-src` stamp). The page runs
// first and can say anything (S11), so a path is shown, sent or used only
// after this resolves it to a workspace-relative file:
//
// - an app-relative path is resolved inside the app root. A `base:
//   "workspace"` path (a design app's `ws:` stamp, S111) resolves inside the
//   workspace only when main itself finds the stored app root is a design app
//   (S166); for any other app it refuses. A design page's stamp comes with app
//   root ".", the workspace itself;
// - hidden segments, `node_modules` (in any case), protected credential paths
//   and files that aren't source or style files refuse;
// - the file is opened once, and that open is the check (S167): macOS refuses
//   a link anywhere on the path (`O_NOFOLLOW_ANY`); elsewhere the open handle's
//   own real path (Linux names it through `/proc/self/fd`) must be exactly the
//   expected path under the workspace's real path. A folder swapped for a link
//   at any moment can't lead the read outside;
// - the target is a regular file of at most 4 MiB, and a line is kept only
//   when it fits inside the file, counted from that same handle.
//
// What a page can learn is at most whether such a file exists and whether a
// line number fits in it, never its contents.

import { constants as fsConstants } from "node:fs";
import fs from "node:fs/promises";
import path from "node:path";

import { isAppSourcePath } from "../../../../renderer/shared/design-canvas/app-frame.js";
import { isDesignRelativePath } from "../../../../renderer/shared/design-canvas/schema.js";
import { isEnvironmentSecretPath, isProtectedCredentialPath } from "../../model-file-policy.js";
import { isDesignAppRoot } from "../app-server/mock-app.js";

export type ElementSourceRequest = {
  appRoot: string;
  path: string;
  line?: number;
  base?: "workspace";
};
export type ResolvedElementSource = { path: string; line?: number };

/** S143's source and style extensions, compared lower-cased. */
export const ELEMENT_SOURCE_EXTENSIONS: ReadonlySet<string> = new Set([
  ".tsx",
  ".ts",
  ".jsx",
  ".js",
  ".mjs",
  ".cjs",
  ".vue",
  ".svelte",
  ".astro",
  ".html",
  ".css",
  ".scss",
  ".mdx",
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

/**
 * macOS's `O_NOFOLLOW_ANY` (`sys/fcntl.h`, macOS 11 and later): the open
 * fails if any component of the path is a link, as 3c's page-file writer uses.
 */
const O_NOFOLLOW_ANY = 0x20000000;
const NO_FOLLOW = process.platform === "darwin" ? O_NOFOLLOW_ANY : (fsConstants.O_NOFOLLOW ?? 0);
/** Linux names an open file through `/proc/self/fd/N`, so its real path is the file the handle holds. */
const BY_HANDLE = process.platform === "linux";

/** For tests: a moment between the request's checks and the one open, where a race would land. */
export type ElementSourceRace = { beforeOpen?: () => Promise<void> };

/**
 * The file's line count, from one handle opened without following a link and
 * confirmed to be at `expected` (the workspace's real path joined with the
 * checked segments); null when it is anything else or larger than the cap.
 */
async function openedLineCount(expected: string, race?: ElementSourceRace): Promise<number | null> {
  await race?.beforeOpen?.();
  let handle: fs.FileHandle | null = null;
  try {
    // Non-blocking, so a pipe put in the file's place can't hold the open.
    handle = await fs.open(
      expected,
      fsConstants.O_RDONLY | NO_FOLLOW | (fsConstants.O_NONBLOCK ?? 0),
    );
    const stat = await handle.stat();
    if (!stat.isFile() || stat.size > ELEMENT_SOURCE_MAX_BYTES) return null;
    // Where the handle really is. On macOS O_NOFOLLOW_ANY already refused any
    // link; the real path also refuses a name that matched by case only.
    const real = await fs.realpath(BY_HANDLE ? `/proc/self/fd/${handle.fd}` : expected);
    if (real !== expected) return null;
    if (!BY_HANDLE) {
      const now = await fs.lstat(expected);
      if (now.isSymbolicLink() || now.dev !== stat.dev || now.ino !== stat.ino) return null;
    }
    // Read to the end, one byte past the size, so a short read can't drop lines
    // and a file that grew since the stat is caught.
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
 * it can't be named under S143's, S166's and S167's rules.
 */
export async function resolveElementSource(
  workspaceRoot: string,
  request: ElementSourceRequest,
  race?: ElementSourceRace,
): Promise<ResolvedElementSource | null> {
  if (!isAppSourcePath(request.path)) return null;
  if (request.appRoot !== "." && !isDesignRelativePath(request.appRoot)) return null;
  if (!ELEMENT_SOURCE_EXTENSIONS.has(path.posix.extname(request.path).toLowerCase())) return null;
  const segments =
    request.base === "workspace"
      ? segmentsOf(request.path)
      : [...segmentsOf(request.appRoot), ...segmentsOf(request.path)];
  if (
    segments.length === 0 ||
    segments.some(
      (segment) => !segment || segment.startsWith(".") || segment.toLowerCase() === "node_modules",
    )
  )
    return null;
  const relative = segments.join("/");
  if (isProtectedCredentialPath(relative, "file") || isEnvironmentSecretPath(relative)) return null;

  let realRoot: string;
  try {
    realRoot = await fs.realpath(workspaceRoot);
  } catch {
    return null;
  }
  // S166: the page's word that a path is workspace-based counts only for a design app.
  if (request.base === "workspace" && !(await isDesignAppRoot(realRoot, request.appRoot)))
    return null;

  const count = await openedLineCount(path.join(realRoot, ...segments), race);
  if (count === null) return null;
  const resolved: ResolvedElementSource = { path: relative };
  const line = request.line;
  if (
    typeof line === "number" &&
    Number.isInteger(line) &&
    line > 0 &&
    line <= MAX_LINE &&
    line <= count
  )
    resolved.line = line;
  return resolved;
}
