// Confined O(n) DESIGN.md `@*.canvas.tsx` component link extractor & live status
// checker (design mode v2 Phase 6b, S397, S426, m5, m11, n4, m-r2-4).

import { lstat, realpath } from "node:fs/promises";
import path from "node:path";
import {
  isComponentCanvasFile,
  isComponentExportName,
} from "../../../../renderer/shared/design-canvas/component-card-id.js";
import { isPathInside } from "../../../shared/path-containment.js";
import { isProtectedCredentialPath } from "../../model-file-policy.js";
import { canonicalSection } from "./sections.js";

export const DESIGN_MD_COMPONENT_REF_LIMIT = 40;
export const DESIGN_MD_COMPONENT_REF_MAX_BYTES = 256 * 1024;
const MAX_COMPONENT_NAME_CHARS = 200;

export type DesignMdComponentRefStatus = "ok" | "missing" | "unreadable";

export interface ParsedDesignMdComponentRef {
  /** Primary candidate (DESIGN.md-relative when confined, else appRoot-relative). */
  file: string;
  /** Ordered confined candidates checked at status-resolution time (m-r2-4). */
  candidates: string[];
  exportName?: string;
  componentName?: string;
  rawPath: string;
}

export interface DesignMdComponentRef {
  file: string;
  exportName?: string;
  componentName?: string;
  status: DesignMdComponentRefStatus;
}

function isBlank(ch: string | undefined): boolean {
  return ch === " " || ch === "\t";
}

function isAllowedBeforeAt(ch: string | undefined): boolean {
  if (ch === undefined) return true;
  return (
    ch === " " ||
    ch === "\t" ||
    ch === '"' ||
    ch === "'" ||
    ch === "`" ||
    ch === "(" ||
    ch === "[" ||
    ch === ":"
  );
}

function isTokenStop(ch: string): boolean {
  return (
    ch === " " ||
    ch === "\t" ||
    ch === "\r" ||
    ch === "\n" ||
    ch === '"' ||
    ch === "'" ||
    ch === "`" ||
    ch === ")" ||
    ch === "]" ||
    ch === "," ||
    ch === ";" ||
    ch === ">" ||
    ch === "<"
  );
}

/** Linear ATX heading parser (no backtracking regexes on long runs of spaces). */
function parseAtxHeading(line: string): { level: number; text: string } | null {
  let i = 0;
  let spaces = 0;
  while (i < line.length && line[i] === " " && spaces < 3) {
    i += 1;
    spaces += 1;
  }
  if (line[i] !== "#") return null;
  let level = 0;
  while (i < line.length && line[i] === "#" && level < 7) {
    i += 1;
    level += 1;
  }
  if (level < 1 || level > 6) return null;
  if (i < line.length && !isBlank(line[i])) return null;

  let start = i;
  while (start < line.length && isBlank(line[start])) start += 1;
  let end = line.length;
  while (end > start && isBlank(line[end - 1])) end -= 1;

  // Strip optional closing '#' sequence if preceded by whitespace (or whole text is '#').
  let hashEnd = end;
  while (hashEnd > start && line[hashEnd - 1] === "#") hashEnd -= 1;
  if (hashEnd < end && (hashEnd === start || isBlank(line[hashEnd - 1]))) {
    end = hashEnd;
    while (end > start && isBlank(line[end - 1])) end -= 1;
  }
  return { level, text: line.slice(start, end) };
}

/** Linear fence opener/closer check (` ``` ` or `~~~`, up to 3 leading spaces). */
function parseFence(line: string): { char: "`" | "~"; len: number; rest: string } | null {
  let i = 0;
  let spaces = 0;
  while (i < line.length && line[i] === " " && spaces < 3) {
    i += 1;
    spaces += 1;
  }
  const ch = line[i];
  if (ch !== "`" && ch !== "~") return null;
  let len = 0;
  while (i < line.length && line[i] === ch) {
    i += 1;
    len += 1;
  }
  if (len < 3) return null;
  return { char: ch, len, rest: line.slice(i) };
}

function normalizeAppRoot(appRoot: string): string {
  const clean = appRoot.replace(/\\/gu, "/").replace(/^\/+|\/+$/gu, "");
  return !clean || clean === "." ? "." : path.posix.normalize(clean);
}

function hasHiddenRawSegment(rawPath: string): boolean {
  for (const seg of rawPath.split("/")) {
    if (!seg || seg === "." || seg === "..") continue;
    if (seg.startsWith(".")) return true;
  }
  return false;
}

function validateCandidate(appRel: string, appRootNorm: string): string | null {
  if (!isComponentCanvasFile(appRel)) return null;
  const wsRel = appRootNorm === "." ? appRel : `${appRootNorm}/${appRel}`;
  if (isProtectedCredentialPath(wsRel, "file")) return null;
  return appRel;
}

function resolveRefCandidates(rawPath: string, designMdDir: string, appRootNorm: string): string[] {
  if (!rawPath || rawPath.startsWith("/") || rawPath.includes("\\") || rawPath.includes("\0")) {
    return [];
  }
  if (hasHiddenRawSegment(rawPath)) return [];

  const candidates: string[] = [];

  // Candidate 1: relative to DESIGN.md's directory, re-expressed relative to appRoot.
  const wsJoined = path.posix.normalize(
    designMdDir === "." ? rawPath : `${designMdDir}/${rawPath}`,
  );
  if (wsJoined && !wsJoined.startsWith("..") && !wsJoined.startsWith("/")) {
    let appRel1: string | null = null;
    if (appRootNorm === ".") {
      appRel1 = wsJoined;
    } else if (wsJoined.startsWith(`${appRootNorm}/`)) {
      appRel1 = wsJoined.slice(appRootNorm.length + 1);
    }
    if (appRel1 !== null) {
      const valid1 = validateCandidate(appRel1, appRootNorm);
      if (valid1) candidates.push(valid1);
    }
  }

  // Candidate 2 (m-r2-4): directly relative to appRoot (when distinct from candidate 1 and
  // not targeting a sibling workspace app under the same top-level folder prefix).
  const skipAppRelFallback = (() => {
    if (appRootNorm === ".") return false;
    if (rawPath.startsWith(`${appRootNorm}/`)) return true;
    const slash = appRootNorm.indexOf("/");
    if (slash > 0) {
      const topPrefix = appRootNorm.slice(0, slash + 1);
      if (rawPath.startsWith(topPrefix)) return true;
    }
    return false;
  })();

  if (!skipAppRelFallback) {
    const appJoined = path.posix.normalize(rawPath);
    const valid2 = validateCandidate(appJoined, appRootNorm);
    if (valid2 && !candidates.includes(valid2)) {
      candidates.push(valid2);
    }
  }

  return candidates;
}

function cutName(name: string | undefined): string | undefined {
  if (!name) return undefined;
  const trimmed = name.trim();
  if (!trimmed) return undefined;
  return trimmed.length > MAX_COMPONENT_NAME_CHARS
    ? trimmed.slice(0, MAX_COMPONENT_NAME_CHARS)
    : trimmed;
}

/**
 * Pure, strictly O(n) extractor of `@*.canvas.{tsx,jsx}[#Export]` links from
 * DESIGN.md YAML frontmatter (`components:`) and prose `## Components` sections.
 */
export function extractDesignMdComponentRefs(
  content: string,
  designMdPath: string,
  appRoot: string,
): ParsedDesignMdComponentRef[] {
  const cleanMdPath = designMdPath.replace(/\\/gu, "/").replace(/^\/+/gu, "");
  const designMdDir = path.posix.dirname(cleanMdPath);
  const appRootNorm = normalizeAppRoot(appRoot);

  const out: ParsedDesignMdComponentRef[] = [];
  const seen = new Set<string>();
  const maxParsed = DESIGN_MD_COMPONENT_REF_LIMIT * 2;

  const scanText = (text: string, componentName: string | undefined) => {
    if (out.length >= maxParsed) return;
    for (let i = 0; i < text.length; i += 1) {
      if (text[i] !== "@") continue;
      if (!isAllowedBeforeAt(i > 0 ? text[i - 1] : undefined)) continue;

      let end = i + 1;
      while (end < text.length && !isTokenStop(text[end]!)) {
        end += 1;
      }
      let token = text.slice(i + 1, end);
      // Advance outer loop past the scanned token so every char is visited once.
      i = end - 1;

      // Strip trailing sentence dots (e.g. `@src/Button.canvas.tsx.` or `@src/Button.canvas.tsx#Primary.`).
      while (token.endsWith(".")) {
        token = token.slice(0, -1);
      }
      if (!token) continue;

      const hashIdx = token.indexOf("#");
      let rawPath = token;
      let exportName: string | undefined;
      if (hashIdx >= 0) {
        rawPath = token.slice(0, hashIdx);
        exportName = token.slice(hashIdx + 1);
        if (!isComponentExportName(exportName)) continue;
      }

      const candidates = resolveRefCandidates(rawPath, designMdDir, appRootNorm);
      if (candidates.length === 0) continue;

      const dedupeKey = `${candidates.join("\0")}\u0001${exportName ?? ""}`;
      if (seen.has(dedupeKey)) continue;
      seen.add(dedupeKey);

      out.push({
        file: candidates[0]!,
        candidates,
        ...(exportName ? { exportName } : {}),
        ...(componentName ? { componentName } : {}),
        rawPath,
      });
      if (out.length >= maxParsed) return;
    }
  };

  const lines = content.split("\n");
  let lineIndex = 0;

  // Region 1: YAML frontmatter (opening `---` on line 0).
  const firstLine = (lines[0] ?? "").replace(/\r$/u, "");
  if (firstLine.trim() === "---") {
    lineIndex = 1;
    let inYamlComponents = false;
    let yamlChildIndent: number | null = null;
    let currentYamlComponent: string | undefined;

    while (lineIndex < lines.length) {
      const rawLine = lines[lineIndex]!.replace(/\r$/u, "");
      lineIndex += 1;
      const trimmed = rawLine.trim();
      if (trimmed === "---" || trimmed === "...") {
        break;
      }
      if (!trimmed || trimmed.startsWith("#")) continue;

      let indent = 0;
      while (indent < rawLine.length && rawLine[indent] === " ") indent += 1;

      if (indent === 0) {
        const colon = rawLine.indexOf(":");
        const key = colon >= 0 ? rawLine.slice(0, colon).trim() : "";
        if (key === "components") {
          inYamlComponents = true;
          yamlChildIndent = null;
          currentYamlComponent = undefined;
          if (colon >= 0) scanText(rawLine.slice(colon + 1), undefined);
        } else {
          inYamlComponents = false;
          yamlChildIndent = null;
          currentYamlComponent = undefined;
        }
        continue;
      }

      if (!inYamlComponents) continue;

      if (yamlChildIndent === null) {
        yamlChildIndent = indent;
      }
      if (indent === yamlChildIndent) {
        const colon = rawLine.indexOf(":", indent);
        if (colon > indent) {
          const rawKey = rawLine.slice(indent, colon).trim();
          if (rawKey && !rawKey.startsWith("-")) {
            currentYamlComponent = cutName(rawKey.replace(/^["']|["']$/gu, ""));
            scanText(rawLine.slice(colon + 1), currentYamlComponent);
            continue;
          }
        }
      }

      const colon = rawLine.indexOf(":", indent);
      const valueSlice = colon >= 0 ? rawLine.slice(colon + 1) : rawLine.slice(indent);
      scanText(valueSlice, currentYamlComponent);
    }
  }

  // Region 2: Prose `## Components` / `### Components` sections.
  let openFence: { char: "`" | "~"; len: number } | null = null;
  let inComponentsSection = false;
  let componentsHeadingLevel = 0;
  let currentProseComponent: string | undefined;

  for (; lineIndex < lines.length; lineIndex += 1) {
    const rawLine = lines[lineIndex]!.replace(/\r$/u, "");

    const fence = parseFence(rawLine);
    if (openFence) {
      if (
        fence &&
        fence.char === openFence.char &&
        fence.len >= openFence.len &&
        fence.rest.trim() === ""
      ) {
        openFence = null;
      }
      continue;
    }
    if (fence && (fence.char === "~" || !fence.rest.includes("`"))) {
      openFence = { char: fence.char, len: fence.len };
      continue;
    }

    const heading = parseAtxHeading(rawLine);
    if (heading) {
      if (inComponentsSection && heading.level > componentsHeadingLevel) {
        currentProseComponent = cutName(heading.text);
      } else if (canonicalSection(heading.text) === "Components") {
        inComponentsSection = true;
        componentsHeadingLevel = heading.level;
        currentProseComponent = undefined;
      } else if (inComponentsSection && heading.level <= componentsHeadingLevel) {
        inComponentsSection = false;
        componentsHeadingLevel = 0;
        currentProseComponent = undefined;
      }
      continue;
    }

    if (inComponentsSection && rawLine.includes("@")) {
      scanText(rawLine, currentProseComponent);
      if (out.length >= maxParsed) break;
    }
  }

  return out;
}

async function checkSingleRefStatus(
  workspaceReal: string,
  appReal: string,
  appRootNorm: string,
  appRel: string,
): Promise<DesignMdComponentRefStatus> {
  if (!isComponentCanvasFile(appRel)) return "unreadable";
  const wsRel = appRootNorm === "." ? appRel : `${appRootNorm}/${appRel}`;
  if (isProtectedCredentialPath(wsRel, "file")) return "unreadable";

  const segments = appRel.split("/");
  let current = appReal;
  for (let i = 0; i < segments.length; i += 1) {
    current = path.join(current, segments[i]!);
    let info;
    try {
      info = await lstat(current);
    } catch (error) {
      const code = (error as NodeJS.ErrnoException).code;
      return code === "ENOENT" || code === "ENOTDIR" ? "missing" : "unreadable";
    }
    if (info.isSymbolicLink()) return "unreadable";
    const isLast = i === segments.length - 1;
    if (!isLast) {
      if (!info.isDirectory()) return "unreadable";
    } else {
      if (!info.isFile() || info.size > DESIGN_MD_COMPONENT_REF_MAX_BYTES) return "unreadable";
    }
  }

  try {
    const fileReal = await realpath(current);
    if (!isPathInside(appReal, fileReal) || !isPathInside(workspaceReal, fileReal))
      return "unreadable";
    const realWsRel = path.relative(workspaceReal, fileReal).split(path.sep).join("/");
    if (isProtectedCredentialPath(realWsRel, "file")) return "unreadable";
    return "ok";
  } catch {
    return "unreadable";
  }
}

/**
 * Live confined 3-state existence & readability check for extracted refs (n4, m-r2-4).
 * Evaluates candidates in order (picking the first `"ok"` candidate, else candidate 1's status)
 * and deduplicates by `${file}\0${exportName ?? ""}` after resolution, capped at 40 entries.
 */
export async function resolveDesignMdComponentRefStatus(
  workspaceRoot: string,
  appRoot: string,
  refs: readonly ParsedDesignMdComponentRef[],
): Promise<DesignMdComponentRef[]> {
  if (refs.length === 0) return [];
  const appRootNorm = normalizeAppRoot(appRoot);

  let workspaceReal: string;
  let appReal: string;
  try {
    workspaceReal = await realpath(workspaceRoot);
    appReal = await realpath(
      appRootNorm === "." ? workspaceReal : path.join(workspaceReal, ...appRootNorm.split("/")),
    );
  } catch {
    return refs.slice(0, DESIGN_MD_COMPONENT_REF_LIMIT).map((ref) => ({
      file: ref.file,
      ...(ref.exportName ? { exportName: ref.exportName } : {}),
      ...(ref.componentName ? { componentName: ref.componentName } : {}),
      status: "unreadable",
    }));
  }

  if (!isPathInside(workspaceReal, appReal)) {
    return refs.slice(0, DESIGN_MD_COMPONENT_REF_LIMIT).map((ref) => ({
      file: ref.file,
      ...(ref.exportName ? { exportName: ref.exportName } : {}),
      ...(ref.componentName ? { componentName: ref.componentName } : {}),
      status: "unreadable",
    }));
  }

  const out: DesignMdComponentRef[] = [];
  const seen = new Set<string>();

  for (const ref of refs) {
    if (out.length >= DESIGN_MD_COMPONENT_REF_LIMIT) break;
    const candidates = ref.candidates.length > 0 ? ref.candidates : [ref.file];
    const firstFile = candidates[0]!;
    let chosenFile = firstFile;
    let chosenStatus = await checkSingleRefStatus(workspaceReal, appReal, appRootNorm, firstFile);

    if (chosenStatus !== "ok" && candidates.length > 1) {
      for (let i = 1; i < candidates.length; i += 1) {
        const altFile = candidates[i]!;
        const altStatus = await checkSingleRefStatus(workspaceReal, appReal, appRootNorm, altFile);
        if (altStatus === "ok") {
          chosenFile = altFile;
          chosenStatus = "ok";
          break;
        }
      }
    }

    const key = `${chosenFile}\0${ref.exportName ?? ""}`;
    if (seen.has(key)) continue;
    seen.add(key);

    out.push({
      file: chosenFile,
      ...(ref.exportName ? { exportName: ref.exportName } : {}),
      ...(ref.componentName ? { componentName: ref.componentName } : {}),
      status: chosenStatus,
    });
  }

  return out;
}

/**
 * Resolves workspace-relative `{ folder, name }` watch targets for a set of
 * component refs (M6): watches the file's parent folder when present, or the
 * nearest existing confined ancestor inside `appRoot` for missing folders.
 */
export async function resolveComponentRefWatchTargets(
  workspaceReal: string,
  appRoot: string,
  refs: readonly Pick<DesignMdComponentRef, "file">[],
): Promise<Array<{ folder: string; name: string }>> {
  if (refs.length === 0) return [];
  const appRootNorm = normalizeAppRoot(appRoot);
  const targets: Array<{ folder: string; name: string }> = [];
  const seen = new Set<string>();

  const add = (folder: string, name: string) => {
    const key = `${folder}\0${name}`;
    if (seen.has(key)) return;
    seen.add(key);
    targets.push({ folder, name });
  };

  for (const ref of refs) {
    if (!isComponentCanvasFile(ref.file)) continue;
    const segments = ref.file.split("/");
    let curRel = appRootNorm;
    let curAbs =
      appRootNorm === "." ? workspaceReal : path.join(workspaceReal, ...appRootNorm.split("/"));

    // Verify appRoot exists as a non-symlink directory first.
    try {
      const appStat = await lstat(curAbs);
      if (!appStat.isDirectory() || appStat.isSymbolicLink()) continue;
    } catch {
      continue;
    }

    let watched = false;
    for (let i = 0; i < segments.length - 1; i += 1) {
      const seg = segments[i]!;
      const nextAbs = path.join(curAbs, seg);
      try {
        const st = await lstat(nextAbs);
        if (st.isSymbolicLink() || !st.isDirectory()) {
          watched = true; // refused/non-dir: skip
          break;
        }
        curAbs = nextAbs;
        curRel = curRel === "." ? seg : `${curRel}/${seg}`;
      } catch (error) {
        const code = (error as NodeJS.ErrnoException).code;
        if (code === "ENOENT" || code === "ENOTDIR") {
          // Wait on nearest existing ancestor for the next missing folder segment.
          add(curRel, seg);
        }
        watched = true;
        break;
      }
    }
    if (!watched) {
      add(curRel, segments[segments.length - 1]!);
    }
  }

  return targets;
}
