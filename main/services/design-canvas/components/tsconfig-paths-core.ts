// Confined JSONC tsconfig.json / jsconfig.json `paths` loader (design mode v2 Phase 6b, S425).
//
// Zero third-party npm imports: bundles cleanly into the self-contained ESM
// `build/main/design-board-runner.mjs` executed by standalone `node`.

import fs from "node:fs";
import path from "node:path";

export const TSCONFIG_MAX_BYTES = 512 * 1024;
export const TSCONFIG_MAX_EXTENDS_DEPTH = 5;

export type ConfinedTsconfigChain = {
  baseUrlDir: string;
  paths: Record<string, unknown>;
  /** Ordered list of realpaths read along the confined extends chain (entry config first). */
  configFiles: string[];
};

export type ConfinedTsconfigAlias = {
  find: RegExp;
  replacement: string;
};

export type ConfinedTsconfigPathsResult = {
  aliases: ConfinedTsconfigAlias[];
  dropped: string[];
  configFiles: string[];
};

function isInside(parent: string, child: string): boolean {
  const rel = path.relative(parent, child);
  return rel === "" || (!rel.startsWith("..") && !path.isAbsolute(rel));
}

function escapeRegExp(value: string): string {
  return value.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

function escapeReplacement(value: string): string {
  return value.replace(/\$/g, "$$$$");
}

/**
 * Two-pass strictly O(n) JSONC normalizer:
 * 1. Strips `//` line comments and `/* ... *\/` block comments outside JSON strings.
 * 2. Strips trailing commas before `}` or `]` outside JSON strings.
 */
export function stripJsonc(raw: string): string {
  // Pass 1: strip comments outside strings.
  const withoutComments: string[] = [];
  let inString = false;
  let escaped = false;
  for (let i = 0; i < raw.length; i += 1) {
    const ch = raw[i]!;
    if (inString) {
      withoutComments.push(ch);
      if (escaped) {
        escaped = false;
      } else if (ch === "\\") {
        escaped = true;
      } else if (ch === '"') {
        inString = false;
      }
      continue;
    }

    if (ch === '"') {
      inString = true;
      withoutComments.push(ch);
      continue;
    }

    if (ch === "/" && raw[i + 1] === "/") {
      i += 2;
      while (i < raw.length && raw[i] !== "\n" && raw[i] !== "\r") {
        i += 1;
      }
      if (i < raw.length) {
        withoutComments.push(raw[i]!);
      }
      continue;
    }

    if (ch === "/" && raw[i + 1] === "*") {
      i += 2;
      while (i < raw.length && !(raw[i] === "*" && raw[i + 1] === "/")) {
        i += 1;
      }
      if (i < raw.length) {
        i += 1; // loop increment skips '/'
      }
      withoutComments.push(" ");
      continue;
    }

    withoutComments.push(ch);
  }

  // Pass 2: strip trailing commas before `}` or `]` outside strings.
  const pass1 = withoutComments.join("");
  const out: string[] = [];
  inString = false;
  escaped = false;
  let pendingCommaIndex = -1;

  for (let i = 0; i < pass1.length; i += 1) {
    const ch = pass1[i]!;
    if (inString) {
      out.push(ch);
      if (escaped) {
        escaped = false;
      } else if (ch === "\\") {
        escaped = true;
      } else if (ch === '"') {
        inString = false;
      }
      continue;
    }

    if (ch === '"') {
      inString = true;
      pendingCommaIndex = -1;
      out.push(ch);
      continue;
    }

    if (ch === " " || ch === "\t" || ch === "\r" || ch === "\n") {
      out.push(ch);
      continue;
    }

    if (ch === ",") {
      pendingCommaIndex = out.length;
      out.push(ch);
      continue;
    }

    if (ch === "}" || ch === "]") {
      if (pendingCommaIndex !== -1) {
        out[pendingCommaIndex] = "";
        pendingCommaIndex = -1;
      }
      out.push(ch);
      continue;
    }

    pendingCommaIndex = -1;
    out.push(ch);
  }

  return out.join("");
}

type ParsedTsconfigLayer = {
  realPath: string;
  dir: string;
  baseUrl?: string;
  paths?: Record<string, unknown>;
  extendsList: string[];
};

function readConfinedJsoncFile(
  candidate: string,
  workspaceReal: string,
  refused: (absPath: string) => boolean,
): ParsedTsconfigLayer | null {
  let stat: fs.Stats;
  try {
    stat = fs.lstatSync(candidate);
  } catch {
    return null;
  }
  if (!stat.isFile() || stat.isSymbolicLink() || stat.size > TSCONFIG_MAX_BYTES) {
    return null;
  }

  let realPath: string;
  try {
    realPath = fs.realpathSync(candidate);
  } catch {
    return null;
  }
  if (!isInside(workspaceReal, realPath) || refused(realPath)) {
    return null;
  }

  let raw: string;
  try {
    raw = fs.readFileSync(realPath, "utf8");
  } catch {
    return null;
  }
  if (Buffer.byteLength(raw, "utf8") > TSCONFIG_MAX_BYTES) {
    return null;
  }

  let parsed: unknown;
  try {
    parsed = JSON.parse(stripJsonc(raw));
  } catch {
    return null;
  }
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    return null;
  }

  const obj = parsed as Record<string, unknown>;
  const extendsList: string[] = [];
  if (typeof obj.extends === "string") {
    extendsList.push(obj.extends);
  } else if (Array.isArray(obj.extends)) {
    for (const item of obj.extends) {
      if (typeof item === "string") extendsList.push(item);
    }
  }

  const co =
    obj.compilerOptions &&
    typeof obj.compilerOptions === "object" &&
    !Array.isArray(obj.compilerOptions)
      ? (obj.compilerOptions as Record<string, unknown>)
      : undefined;

  const baseUrl =
    typeof co?.baseUrl === "string" && co.baseUrl.trim() ? co.baseUrl.trim() : undefined;
  const paths =
    co?.paths && typeof co.paths === "object" && !Array.isArray(co.paths)
      ? (co.paths as Record<string, unknown>)
      : undefined;

  return {
    realPath,
    dir: path.dirname(realPath),
    baseUrl,
    paths,
    extendsList,
  };
}

function isRelativeExtends(spec: string): boolean {
  return spec.startsWith("./") || spec.startsWith("../");
}

function resolveRelativeExtends(fromDir: string, spec: string): string[] {
  const exact = path.resolve(fromDir, spec);
  if (spec.endsWith(".json")) {
    return [exact];
  }
  return [exact, `${exact}.json`];
}

/**
 * Reads `tsconfig.json` (else `jsconfig.json`) in `appReal` and follows only
 * confined relative `extends` chains up to depth 5 with cycle detection.
 */
export function readConfinedTsconfigChain(
  workspaceReal: string,
  appReal: string,
  refused: (absPath: string) => boolean,
): ConfinedTsconfigChain {
  const empty: ConfinedTsconfigChain = { baseUrlDir: appReal, paths: {}, configFiles: [] };

  const tsconfigPath = path.join(appReal, "tsconfig.json");
  const jsconfigPath = path.join(appReal, "jsconfig.json");

  let entryPath: string | null = null;
  for (const candidate of [tsconfigPath, jsconfigPath]) {
    try {
      fs.lstatSync(candidate);
      entryPath = candidate;
      break;
    } catch {
      // Try next config name.
    }
  }
  if (!entryPath) {
    return empty;
  }

  const visited = new Set<string>();
  const configFiles: string[] = [];

  // Collect layers in base-first (parent-before-child) merge order while
  // recording configFiles in discovery order (child first).
  const collectLayers = (filePath: string, depth: number): ParsedTsconfigLayer[] => {
    if (depth > TSCONFIG_MAX_EXTENDS_DEPTH) {
      return [];
    }
    const layer = readConfinedJsoncFile(filePath, workspaceReal, refused);
    if (!layer || visited.has(layer.realPath)) {
      return [];
    }
    visited.add(layer.realPath);
    configFiles.push(layer.realPath);

    const baseLayers: ParsedTsconfigLayer[] = [];
    if (depth < TSCONFIG_MAX_EXTENDS_DEPTH) {
      for (const ext of layer.extendsList) {
        if (!isRelativeExtends(ext) || ext.includes("\0")) {
          continue;
        }
        for (const candidate of resolveRelativeExtends(layer.dir, ext)) {
          if (!isInside(workspaceReal, candidate)) {
            continue;
          }
          const loaded = collectLayers(candidate, depth + 1);
          if (loaded.length > 0) {
            baseLayers.push(...loaded);
            break;
          }
        }
      }
    }

    return [...baseLayers, layer];
  };

  const layers = collectLayers(entryPath, 0);
  if (layers.length === 0) {
    return empty;
  }

  let mergedBaseUrlDir: string | undefined;
  let pathsAnchorDir: string | undefined;
  let mergedPaths: Record<string, unknown> = {};

  for (const layer of layers) {
    if (layer.baseUrl !== undefined) {
      mergedBaseUrlDir = path.resolve(layer.dir, layer.baseUrl);
    }
    if (layer.paths !== undefined) {
      mergedPaths = layer.paths;
      pathsAnchorDir = layer.dir;
    }
  }

  return {
    baseUrlDir: mergedBaseUrlDir ?? pathsAnchorDir ?? appReal,
    paths: mergedPaths,
    configFiles,
  };
}

function isConfinedTargetPath(
  resolvedTarget: string,
  workspaceReal: string,
  refused: (absPath: string) => boolean,
): boolean {
  if (!isInside(workspaceReal, resolvedTarget) || refused(resolvedTarget)) {
    return false;
  }

  // Walk up to the nearest existing ancestor so both existing files/folders and
  // not-yet-created targets cannot escape workspaceReal via a symlinked parent.
  let probe = resolvedTarget;
  while (true) {
    try {
      const existingReal = fs.realpathSync(probe);
      if (!isInside(workspaceReal, existingReal) || refused(existingReal)) {
        return false;
      }
      const tail = path.relative(probe, resolvedTarget);
      const effectiveReal = tail ? path.join(existingReal, tail) : existingReal;
      return isInside(workspaceReal, effectiveReal) && !refused(effectiveReal);
    } catch (err) {
      const code = (err as NodeJS.ErrnoException).code;
      if (code !== "ENOENT" && code !== "ENOTDIR") {
        return false;
      }
      const parent = path.dirname(probe);
      if (parent === probe) {
        return false;
      }
      probe = parent;
    }
  }
}

const RESERVED_ALIAS_SPECIFIERS = [
  "react",
  "react/jsx-dev-runtime",
  "react-dom",
  "react-dom/client",
  "next",
  "next/link",
  "/@vite/client",
  "/@fs/a",
] as const;

function matchesReservedSpecifier(find: RegExp): boolean {
  return RESERVED_ALIAS_SPECIFIERS.some((spec) => find.test(spec));
}

/**
 * Loads confined `RegExp` Vite aliases from `tsconfig.json` / `jsconfig.json` `paths`.
 * Drops empty-prefix catch-alls (`"*"`, `"*.ts"`), patterns matching reserved
 * framework/Vite specifiers (`react`, `react-dom`, `next`, `/@*`), escapes,
 * symlinks outside `workspaceReal`, or credential targets, reporting dropped
 * patterns in `dropped`.
 */
export function loadConfinedTsconfigPaths(
  workspaceReal: string,
  appReal: string,
  refused: (absPath: string) => boolean,
): ConfinedTsconfigPathsResult {
  const chain = readConfinedTsconfigChain(workspaceReal, appReal, refused);
  const dropped: string[] = [];

  type PendingAlias = ConfinedTsconfigAlias & {
    sortLength: number;
    exact: boolean;
    pattern: string;
  };
  const pending: PendingAlias[] = [];

  for (const [pattern, rawTargets] of Object.entries(chain.paths)) {
    if (!pattern || pattern.includes("\0")) {
      dropped.push(pattern);
      continue;
    }
    if (!Array.isArray(rawTargets) || typeof rawTargets[0] !== "string") {
      dropped.push(pattern);
      continue;
    }
    const target = rawTargets[0].trim();
    if (!target || target.includes("\0")) {
      dropped.push(pattern);
      continue;
    }

    const patternStar = pattern.indexOf("*");
    if (patternStar !== -1 && pattern.indexOf("*", patternStar + 1) !== -1) {
      dropped.push(pattern);
      continue;
    }

    const targetStar = target.indexOf("*");
    if (targetStar !== -1 && target.indexOf("*", targetStar + 1) !== -1) {
      dropped.push(pattern);
      continue;
    }

    if (patternStar === -1) {
      if (targetStar !== -1) {
        dropped.push(pattern);
        continue;
      }
      const resolved = path.resolve(chain.baseUrlDir, target);
      if (!isConfinedTargetPath(resolved, workspaceReal, refused)) {
        dropped.push(pattern);
        continue;
      }
      const find = new RegExp(`^${escapeRegExp(pattern)}$`);
      if (matchesReservedSpecifier(find)) {
        dropped.push(pattern);
        continue;
      }
      pending.push({
        find,
        replacement: escapeReplacement(resolved),
        sortLength: pattern.length,
        exact: true,
        pattern,
      });
      continue;
    }

    const prefix = pattern.slice(0, patternStar);
    const suffix = pattern.slice(patternStar + 1);
    // M1: drop empty-prefix catch-alls ("*", "*.ts") that would shadow react, next/*, and /@vite/client.
    if (prefix === "") {
      dropped.push(pattern);
      continue;
    }
    const targetPrefix = targetStar === -1 ? target : target.slice(0, targetStar);
    const targetSuffix = targetStar === -1 ? "" : target.slice(targetStar + 1);

    if (targetSuffix.split(/[\\/]/).includes("..")) {
      dropped.push(pattern);
      continue;
    }

    const resolvedBase = path.resolve(chain.baseUrlDir, targetPrefix || ".");
    if (!isConfinedTargetPath(resolvedBase, workspaceReal, refused)) {
      dropped.push(pattern);
      continue;
    }

    const find = new RegExp(`^${escapeRegExp(prefix)}(.*)${escapeRegExp(suffix)}$`);
    if (matchesReservedSpecifier(find)) {
      dropped.push(pattern);
      continue;
    }

    const needsSlash =
      targetPrefix === "" ||
      targetPrefix === "." ||
      targetPrefix === ".." ||
      targetPrefix.endsWith("/") ||
      targetPrefix.endsWith(path.sep);
    const escapedBase = escapeReplacement(resolvedBase);
    const escapedSuffix = escapeReplacement(targetSuffix);
    const replacement =
      targetStar === -1
        ? escapedBase
        : `${escapedBase}${needsSlash ? path.sep : ""}$1${escapedSuffix}`;

    pending.push({
      find,
      replacement,
      sortLength: prefix.length,
      exact: false,
      pattern,
    });
  }

  pending.sort((a, b) => {
    if (b.sortLength !== a.sortLength) return b.sortLength - a.sortLength;
    if (a.exact !== b.exact) return a.exact ? -1 : 1;
    return a.pattern.localeCompare(b.pattern);
  });

  return {
    aliases: pending.map(({ find, replacement }) => ({ find, replacement })),
    dropped,
    configFiles: chain.configFiles,
  };
}
