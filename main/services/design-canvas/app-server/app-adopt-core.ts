// The Adopt file plan (design mode v2 Phase 5c, S249 as ordered by S347).
// Pure: from 3c's owner walk, which file each page of a direction set owns,
// and every refusal that needs only the walk; then, from the adopted
// direction's bytes, the original's new bytes. Nothing here reads a file,
// so the handler reads every one (S331) between `adoptOwners` and
// `adoptedBytes`, and checks the size totals with `ADOPT_LIMITS` after.

import path from "node:path";
import {
  ownerOf,
  relativeImportsMoved,
  rewriteTanstackLiteral,
  tanstackRouteId,
  type AppPageRefusal,
  type OwnerFile,
} from "./app-page-files-core.js";
import type { RouteFileWalk } from "./app-page-files.js";

/** Why a direction can't be adopted from the canvas (S249's list, plus the plan's and Adopt's own answers). */
export type AdoptRefusal =
  | AppPageRefusal
  | "unavailable"
  | "not-found"
  | "not-direction"
  | "locked"
  | "convention"
  | "changed"
  | "io";

/** What one Adopt may keep for its undo, and how many directions a set has at most (`-v2`…`-v9`, S334). */
export const ADOPT_LIMITS = { keptBytes: 4 * 1024 * 1024, directions: 8 } as const;

type Direction = { path: string; n: number; owner: OwnerFile };

/** The owners of one Adopt: the original, the adopted direction, and every direction (the adopted one first, then by `n`). */
export type AdoptOwners = { original: OwnerFile; adopted: Direction; directions: Direction[] };

/**
 * The owner file of the original and of every direction page (S249's 5th and
 * 6th steps), in this order:
 * - `no-file` with no walk, then `config-router` and `truncated`;
 * - `ownerOf`'s refusal for the original, then for each direction in order;
 * - `several-files` when two of those owners are one file (case-folded when
 *   `caseInsensitive`, default macOS), so neither the lock nor the Trash acts
 *   twice on it;
 * - `convention` when the adopted direction's owner uses another route
 *   convention than the original's. The other directions are only trashed.
 *
 * `adoptedPath` must be one of `directionPaths` (else `not-direction`), and
 * there may be at most `ADOPT_LIMITS.directions` of them (else `too-many`).
 * A refusal about one page's files names that page in `at` (UI m5): the
 * original's or the direction's path, or the later of two that share a file.
 */
export function adoptOwners(
  walk: Pick<RouteFileWalk, "files" | "layouts" | "truncated" | "configRouter"> | null,
  input: {
    originalPath: string;
    adoptedPath: string;
    directionPaths: readonly { path: string; n: number }[];
    caseInsensitive?: boolean;
  },
): AdoptOwners | { refused: AdoptRefusal; at?: string } {
  const adoptedAt = input.directionPaths.findIndex(
    (direction) => direction.path === input.adoptedPath,
  );
  if (adoptedAt < 0) return { refused: "not-direction" };
  if (input.directionPaths.length > ADOPT_LIMITS.directions) return { refused: "too-many" };
  if (!walk) return { refused: "no-file" };
  if (walk.configRouter) return { refused: "config-router" };
  if (walk.truncated) return { refused: "truncated" };
  const original = ownerOf(input.originalPath, walk);
  if ("refused" in original) return { refused: original.refused, at: input.originalPath };
  const owned: Direction[] = [];
  for (const direction of input.directionPaths) {
    const owner = ownerOf(direction.path, walk);
    if ("refused" in owner) return { refused: owner.refused, at: direction.path };
    owned.push({ path: direction.path, n: direction.n, owner: owner.owner });
  }
  const fold = input.caseInsensitive ?? process.platform === "darwin";
  const key = (file: OwnerFile) => (fold ? file.appRelPath.toLowerCase() : file.appRelPath);
  const seen = new Set<string>([key(original.owner)]);
  for (const direction of owned) {
    if (seen.has(key(direction.owner))) return { refused: "several-files", at: direction.path };
    seen.add(key(direction.owner));
  }
  const adopted = owned[adoptedAt];
  if (adopted.owner.convention !== original.owner.convention) return { refused: "convention" };
  const others = owned.filter((_, index) => index !== adoptedAt).sort((a, b) => a.n - b.n);
  return { original: original.owner, adopted, directions: [adopted, ...others] };
}

const NEXT_SPECIAL = new Set(["layout", "template", "loading", "error", "not-found"]);
const NEXT_SPECIAL_EXTENSIONS = new Set(["tsx", "jsx", "ts", "js", "mdx"]);

/**
 * Whether adopting a Next App Router direction would lose files its page
 * depends on (S249's 7th step): its folder isn't the original's, and holds a
 * `layout`, `template`, `loading`, `error` or `not-found` route file of its
 * own, which stays behind when only the page's code moves. `directionSiblings`
 * are the names of the files in the direction's folder (`walk.siblings`).
 * Other conventions never lose any.
 */
export function adoptSpecialFilesLost(
  original: OwnerFile,
  direction: OwnerFile,
  directionSiblings: readonly string[],
): boolean {
  if (original.convention !== "next-app" || direction.convention !== "next-app") return false;
  if (path.posix.dirname(direction.appRelPath) === path.posix.dirname(original.appRelPath))
    return false;
  return directionSiblings.some((sibling) => {
    const name = path.posix.basename(sibling);
    const dot = name.lastIndexOf(".");
    return (
      dot > 0 &&
      NEXT_SPECIAL.has(name.slice(0, dot)) &&
      NEXT_SPECIAL_EXTENSIONS.has(name.slice(dot + 1))
    );
  });
}

/**
 * The original's new bytes from the adopted direction's (S249's 9th step):
 * - `relative-imports` when moving the direction's code into the original's
 *   folder would change what one of its relative imports names;
 * - for TanStack, the one `createFileRoute` literal rewritten from the
 *   direction's id to the original's, or, when the copy still names the
 *   original's id, taken unchanged. Anything else is `route-literal`;
 * - every other convention takes the bytes as they are.
 * The caller checks the result against the size caps.
 */
export function adoptedBytes(input: {
  original: OwnerFile;
  direction: OwnerFile;
  bytes: Buffer;
  text: string;
}): { bytes: Buffer } | { refused: "relative-imports" | "route-literal" } {
  const { original, direction } = input;
  const kind = direction.appRelPath.endsWith(".astro") ? "astro" : "ts";
  if (
    relativeImportsMoved(
      input.text,
      path.posix.dirname(direction.appRelPath),
      path.posix.dirname(original.appRelPath),
      kind,
    )
  ) {
    return { refused: "relative-imports" };
  }
  if (direction.convention !== "tanstack") return { bytes: input.bytes };
  const from = tanstackRouteId(direction.appRelPath);
  const to = tanstackRouteId(original.appRelPath);
  if (from === null || to === null) return { refused: "route-literal" };
  const rewritten = rewriteTanstackLiteral(input.bytes, from, to);
  if ("bytes" in rewritten) return rewritten;
  // A copy that already names the original's route is the page as it should be.
  const unchanged = rewriteTanstackLiteral(input.bytes, to, to);
  return "bytes" in unchanged ? unchanged : { refused: "route-literal" };
}
