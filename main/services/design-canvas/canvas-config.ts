/**
 * `.aiden/canvas.json`: a workspace's notes for design mode (spec S39).
 *
 * DM reads `apps[].root`, `apps[].script` and `apps[].designMd`. Phase 2b adds
 * the writer: it merges into `parseCanvasConfigObject`'s raw object, so fields
 * this reader doesn't know (`routes`, `params`, `url`, `mock`, anything newer)
 * survive, writes `version: 1`, and refuses to write over a file that
 * `inspectCanvasConfig` calls `invalid` or `unsupported-version`.
 *
 * Every path in the file is workspace-relative and must pass
 * `isSafeWorkspaceRelativePath` before it's used or shown.
 */
import { createHash } from "node:crypto";
import { lstat, realpath } from "node:fs/promises";
import path from "node:path";
import { isRecord } from "../../shared/guards.js";
import { isPathInside } from "../../shared/path-containment.js";
import { writeConfinedWorkspaceText } from "../coding-tools.js";
import { parseAttachUrl } from "./app-server/app-attach.js";
import { readBounded } from "./app-server/app-detect.js";
import {
  designTarget,
  isSafeScriptName,
  type WebAppDetection,
} from "./app-server/app-server-core.js";
import {
  isConcreteRoute,
  isParamValue,
  isRoutePattern,
  patternParams,
} from "../../../renderer/shared/design-canvas/app-routes.js";

export const CANVAS_CONFIG_PATH = ".aiden/canvas.json";
export const CANVAS_CONFIG_MAX_BYTES = 65_536;
export const CANVAS_CONFIG_VERSION = 1;
const MAX_APPS = 32;
const MAX_PATH_LENGTH = 200;
const SAFE_SEGMENT = /^[A-Za-z0-9._@+-]+$/;

/**
 * `url` (2c, D7): a loopback origin of a server the person runs, as display
 * text; `urlRefused` when the entry has a `url` Aiden won't connect to. Either
 * makes the root attach-only: it never launches, even with a `script`.
 *
 * `routes` and `params` (3b, S81): the app's pages, replacing discovery, and
 * values for single-parameter patterns. Bad entries are dropped silently.
 */
export type CanvasConfigApp = {
  root: string;
  script?: string;
  designMd?: string;
  url?: string;
  urlRefused?: true;
  routes?: string[];
  params?: Record<string, string[]>;
};
export type CanvasConfig = { version: 1; apps: CanvasConfigApp[] };
export type CanvasConfigInspection =
  | { status: "ok"; config: CanvasConfig; raw: Record<string, unknown> }
  | { status: "invalid" }
  | { status: "unsupported-version"; raw: Record<string, unknown> };

/**
 * A workspace-relative POSIX path that can be shown and joined safely: exactly
 * `.`, or segments of `[A-Za-z0-9._@+-]` with no `.`, `..` or empty segment,
 * at most 200 characters. With `extension: ".md"` it must name a `.md` file.
 */
export function isSafeWorkspaceRelativePath(
  value: unknown,
  options: { extension?: ".md" } = {},
): value is string {
  if (typeof value !== "string" || value.length === 0 || value.length > MAX_PATH_LENGTH)
    return false;
  if (options.extension) {
    if (!value.endsWith(options.extension)) return false;
  } else if (value === ".") {
    return true;
  }
  return value
    .split("/")
    .every((segment) => segment !== "." && segment !== ".." && SAFE_SEGMENT.test(segment));
}

/** The file's raw object, BOM stripped; `null` for bad JSON or anything but an object. */
export function parseCanvasConfigObject(text: string): Record<string, unknown> | null {
  try {
    const value: unknown = JSON.parse(text.replace(/^\uFEFF/, ""));
    return isRecord(value) ? value : null;
  } catch {
    return null;
  }
}

export const CANVAS_CONFIG_ROUTE_LIMITS = { routes: 200, paramKeys: 50, paramValues: 20 } as const;

/** `routes` (S81): at most 200 concrete routes or bracket patterns, each once; empty or missing gives undefined. */
function parseRoutes(value: unknown): string[] | undefined {
  if (!Array.isArray(value)) return undefined;
  const routes: string[] = [];
  for (const entry of value.slice(0, CANVAS_CONFIG_ROUTE_LIMITS.routes)) {
    if (typeof entry !== "string" || routes.includes(entry)) continue;
    if (isConcreteRoute(entry) || isRoutePattern(entry)) routes.push(entry);
  }
  return routes.length > 0 ? routes : undefined;
}

/** `params` (S81): up to 50 single-parameter patterns, each with up to 20 safe values. */
function parseParams(value: unknown): Record<string, string[]> | undefined {
  if (!isRecord(value)) return undefined;
  const params: Record<string, string[]> = {};
  let keys = 0;
  for (const [pattern, values] of Object.entries(value)) {
    if (keys >= CANVAS_CONFIG_ROUTE_LIMITS.paramKeys) break;
    if (!isRoutePattern(pattern) || !Array.isArray(values)) continue;
    const names = patternParams(pattern);
    if (names.length !== 1) continue;
    const kept: string[] = [];
    for (const candidate of values.slice(0, CANVAS_CONFIG_ROUTE_LIMITS.paramValues)) {
      if (
        typeof candidate === "string" &&
        isParamValue(candidate, names[0].catchAll) &&
        !kept.includes(candidate)
      )
        kept.push(candidate);
    }
    if (kept.length === 0) continue;
    params[pattern] = kept;
    keys += 1;
  }
  return keys > 0 ? params : undefined;
}

function parseApps(value: unknown): CanvasConfigApp[] {
  if (!Array.isArray(value)) return [];
  const apps: CanvasConfigApp[] = [];
  for (const entry of value.slice(0, MAX_APPS)) {
    if (!isRecord(entry) || !isSafeWorkspaceRelativePath(entry.root)) continue;
    const app: CanvasConfigApp = { root: entry.root };
    if (typeof entry.script === "string" && isSafeScriptName(entry.script))
      app.script = entry.script;
    if (isSafeWorkspaceRelativePath(entry.designMd, { extension: ".md" }))
      app.designMd = entry.designMd;
    if (entry.url !== undefined) {
      const url = parseAttachUrl(entry.url);
      if (url.ok) app.url = url.url;
      else app.urlRefused = true;
    }
    const routes = parseRoutes(entry.routes);
    if (routes) app.routes = routes;
    const params = parseParams(entry.params);
    if (params) app.params = params;
    apps.push(app);
  }
  return apps;
}

/** A file with no `version`, or `version: 1`, is understood; any other version isn't. */
export function inspectCanvasConfig(text: string): CanvasConfigInspection {
  const raw = parseCanvasConfigObject(text);
  if (!raw) return { status: "invalid" };
  if ("version" in raw && raw.version !== CANVAS_CONFIG_VERSION)
    return { status: "unsupported-version", raw };
  return {
    status: "ok",
    config: { version: CANVAS_CONFIG_VERSION, apps: parseApps(raw.apps) },
    raw,
  };
}

/** The understood config, known fields only, or `null`. */
export function parseCanvasConfig(text: string): CanvasConfig | null {
  const inspection = inspectCanvasConfig(text);
  return inspection.status === "ok" ? inspection.config : null;
}

/**
 * Step 1 of which app roots design mode describes (R2, shared with 2b's D4):
 * the entries with a `script` whose root detection also sees as a web app, in
 * file order, each once. `[]` with no config, or one Aiden can't read. An
 * entry detection doesn't see as a web app any more is ignored rather than
 * trusted.
 */
export function configuredRoots(config: CanvasConfig | null, detected: WebAppDetection): string[] {
  const web = new Set(detected.apps.filter((app) => app.kind === "web").map((app) => app.root));
  const scripted: string[] = [];
  for (const entry of config?.apps ?? []) {
    if (entry.script && web.has(entry.root) && !scripted.includes(entry.root))
      scripted.push(entry.root);
  }
  return scripted;
}

/** Which app roots design mode describes (R2): the configured roots, otherwise what detection decides. */
export function describedRoots(config: CanvasConfig | null, detected: WebAppDetection): string[] {
  const configured = configuredRoots(config, detected);
  if (configured.length > 0) return configured;
  const target = designTarget(detected);
  if (target.kind === "single") return [target.app.root];
  if (target.kind === "choose") return target.apps.map((app) => app.root);
  return ["."];
}

/**
 * The roots `.aiden/canvas.json` gives a `url` (2c, D7), each once in file
 * order: they attach to a server the person runs and never launch. A refused
 * url is listed with `refused` so the snapshot can say why.
 */
export function attachRoots(
  config: CanvasConfig | null,
): Array<{ root: string; url?: string; refused: boolean }> {
  const roots: Array<{ root: string; url?: string; refused: boolean }> = [];
  for (const entry of config?.apps ?? []) {
    if (
      (entry.url === undefined && !entry.urlRefused) ||
      roots.some((root) => root.root === entry.root)
    )
      continue;
    roots.push(
      entry.url !== undefined
        ? { root: entry.root, url: entry.url, refused: false }
        : { root: entry.root, refused: true },
    );
  }
  return roots;
}

/** Why `.aiden/canvas.json` wasn't read, or its text. */
export type CanvasConfigText =
  | { status: "ok"; text: string }
  | { status: "missing" | "link" | "too-large" | "unreadable" };

const isMissing = (error: unknown) => (error as NodeJS.ErrnoException | null)?.code === "ENOENT";

/**
 * The file's text, or why it wasn't read: `missing`; `link` when it or the
 * `.aiden` folder is a symlink; `too-large` over 64 KiB; `unreadable` when
 * either isn't the kind of entry it should be or the read failed. Never
 * follows a link and never blocks on a FIFO.
 */
export async function readCanvasConfigText(workspaceRoot: string): Promise<CanvasConfigText> {
  let realRoot: string;
  try {
    realRoot = await realpath(workspaceRoot);
  } catch (error) {
    return { status: isMissing(error) ? "missing" : "unreadable" };
  }
  const folder = path.join(realRoot, ".aiden");
  const file = path.join(realRoot, CANVAS_CONFIG_PATH);
  if (!isPathInside(realRoot, file)) return { status: "unreadable" };
  for (const [entry, kind] of [
    [folder, "folder"],
    [file, "file"],
  ] as const) {
    let info;
    try {
      info = await lstat(entry);
    } catch (error) {
      return { status: isMissing(error) ? "missing" : "unreadable" };
    }
    if (info.isSymbolicLink()) return { status: "link" };
    if (kind === "folder" ? !info.isDirectory() : !info.isFile()) return { status: "unreadable" };
    if (kind === "file" && info.size > CANVAS_CONFIG_MAX_BYTES) return { status: "too-large" };
  }
  // The bounded no-follow read is the last check: a swap or growth since lstat is refused.
  const text = await readBounded(file, CANVAS_CONFIG_MAX_BYTES);
  return text === null ? { status: "unreadable" } : { status: "ok", text };
}

export async function readCanvasConfig(workspaceRoot: string): Promise<CanvasConfig | null> {
  const read = await readCanvasConfigText(workspaceRoot);
  return read.status === "ok" ? parseCanvasConfig(read.text) : null;
}

/**
 * Saves a monorepo choice (2b's `choose`): `script` is merged into the raw
 * entry whose `root` matches, or a `{ root, script }` entry is appended.
 * Every other field, entry and unknown key is kept. A new file is
 * `{ "version": 1, "apps": [...] }`. A file Aiden can't read safely (a link,
 * too large, unreadable or not JSON) refuses; an unsupported `version` is
 * left alone and answers `unknown-version`. The write goes through the
 * confined writer with no link followed anywhere on the path, and only if
 * the file still has the content it was read with.
 */
export async function saveCanvasConfigApp(
  workspaceRoot: string,
  choice: { root: string; script: string },
  signal?: AbortSignal,
  hooks: { beforeWrite?: () => Promise<void> } = {},
): Promise<"saved" | "unknown-version"> {
  if (!isSafeWorkspaceRelativePath(choice.root) || !isSafeScriptName(choice.script)) {
    throw new Error("That app root or script can't be saved.");
  }
  const read = await readCanvasConfigText(workspaceRoot);
  let raw: Record<string, unknown>;
  let expectedSha256: string | null;
  if (read.status === "missing") {
    raw = { version: CANVAS_CONFIG_VERSION, apps: [] };
    expectedSha256 = null;
  } else if (read.status !== "ok") {
    throw new Error(
      `${CANVAS_CONFIG_PATH} can't be read safely (${read.status}), so the choice wasn't saved.`,
    );
  } else {
    const inspection = inspectCanvasConfig(read.text);
    if (inspection.status === "unsupported-version") return "unknown-version";
    if (inspection.status === "invalid")
      throw new Error(`${CANVAS_CONFIG_PATH} isn't valid JSON, so the choice wasn't saved.`);
    raw = inspection.raw;
    if (raw.apps !== undefined && !Array.isArray(raw.apps)) {
      throw new Error(
        `${CANVAS_CONFIG_PATH} has an apps field that isn't a list, so the choice wasn't saved.`,
      );
    }
    expectedSha256 = createHash("sha256").update(read.text, "utf8").digest("hex");
  }
  const apps = (Array.isArray(raw.apps) ? raw.apps : []) as unknown[];
  const entry = apps.find(
    (candidate): candidate is Record<string, unknown> =>
      isRecord(candidate) && candidate.root === choice.root,
  );
  if (entry) entry.script = choice.script;
  else apps.push({ root: choice.root, script: choice.script });
  raw.apps = apps;
  await hooks.beforeWrite?.();
  await writeConfinedWorkspaceText(
    workspaceRoot,
    CANVAS_CONFIG_PATH,
    `${JSON.stringify(raw, null, 2)}\n`,
    {
      expectedSha256,
      followLinks: false,
      ...(signal ? { signal } : {}),
    },
  );
  return "saved";
}
