/**
 * Reads, lints and caches an app's DESIGN.md (spec §6.9, R3, S44).
 *
 * The file is resolved inside the workspace's real path, sized with `lstat`
 * (over 64 KiB is `too-large` and never linted), then read with a bounded,
 * no-follow read that then re-resolves the path and compares the opened
 * file's device and inode with the checked one, so a swap of the file or a
 * folder above it fails closed as `unreadable`. A file that resolves to a
 * credential the workspace policy protects is `unreadable` too. The
 * lint runs in the worker; Aiden adds the two checks 0.4.0 lacks (duplicate
 * sections, unresolved token-group references). Results are cached by real
 * path and content hash, so an unchanged file is linted once per run.
 */
import { createHash } from "node:crypto";
import { constants as fsConstants } from "node:fs";
import { lstat, open, realpath, stat } from "node:fs/promises";
import path from "node:path";
import { isPathInside } from "../../../shared/path-containment.js";
import { DESIGN_MD_MAX_BYTES } from "../../../../renderer/shared/design-canvas/design-md-status.js";
import { countBucket } from "../../analytics/analytics-sanitize.js";
import {
  DESIGN_MD_COMPONENT_LIMITS,
  runDesignMdWorker,
  type DesignMdComponent,
  type DesignMdExportFormat,
  type DesignMdFinding,
  type DesignMdLintResult,
  type DesignMdTypographyParts,
  type LintFailureStatus,
} from "./lint-client.js";
import type { DesignMdSource, LocatedDesignMd } from "./locate.js";
import { isCredentialTarget } from "./credential-paths.js";
import {
  extractDesignMdComponentRefs,
  resolveDesignMdComponentRefStatus,
  type DesignMdComponentRef,
  type ParsedDesignMdComponentRef,
} from "./component-refs.js";
import { proseSections, type DesignMdProse } from "./prose.js";
import { canonicalSection } from "./sections.js";

/** Moved to the shared status words (5b); re-exported so its importers don't change. */
export { DESIGN_MD_MAX_BYTES };
/** The most export text the reader keeps or the tool shows. */
export const DESIGN_MD_EXPORT_MAX_BYTES = 64 * 1024;
const MAX_TOKENS = 300;
const MAX_VALUE_CHARS = 200;
const MAX_MESSAGE_CHARS = 300;
const MAX_NAME_CHARS = 200;
const MAX_OMITTED = 40;
const DEFAULT_MAX_ENTRIES = 16;
/** A timed-out file is linted again after this long, in case the linter was only slow. */
export const DESIGN_MD_TIMED_OUT_RETRY_MS = 5 * 60_000;
const UNRESOLVED_REF = /^\{[^}]+\}$/;

/** `parts` only on typography levels, each part cut to 200 characters (S229). */
export type DesignMdToken = {
  path: string;
  kind: string;
  value: string;
  parts?: DesignMdTypographyParts;
};
const TYPOGRAPHY_PARTS = [
  "fontFamily",
  "fontSize",
  "fontWeight",
  "lineHeight",
  "letterSpacing",
] as const;

function cutParts(parts: unknown): DesignMdTypographyParts | undefined {
  if (!parts || typeof parts !== "object") return undefined;
  const out: DesignMdTypographyParts = {};
  for (const key of TYPOGRAPHY_PARTS) {
    const value = (parts as Record<string, unknown>)[key];
    if (typeof value === "string" && value) out[key] = cut(value, MAX_VALUE_CHARS);
  }
  return out;
}
export type DesignMdSummary = { errors: number; warnings: number; infos: number };

type FileFields = { path: string; source: DesignMdSource };
export type DesignMdOkState = FileFields & {
  status: "ok";
  hash: string;
  summary: DesignMdSummary;
  findings: DesignMdFinding[];
  sections: string[];
  omitted: { section: string; reason?: string }[];
  tokens: DesignMdToken[];
  truncated: boolean;
  /** 5b (S237): components from the worker, capped again here, and the guidance prose of the same bytes. */
  components: DesignMdComponent[];
  prose: DesignMdProse;
  /** 6b (S397): opt-in live confined component card links (`@*.canvas.tsx`). */
  componentRefs?: DesignMdComponentRef[];
};
export type DesignMdState =
  | DesignMdOkState
  | { status: "missing"; searched: string[] }
  | { status: "invalid"; reason: "outside-workspace" | "unsafe-path" }
  | (FileFields & { status: "too-large"; size: number })
  | (FileFields & { status: "unreadable" })
  | (FileFields & { status: LintFailureStatus; componentRefs?: DesignMdComponentRef[] });

/** A lint of text that isn't a file yet: no path, no cache, no event. */
export type DesignMdContentState =
  | Omit<DesignMdOkState, "path" | "source">
  | { status: "too-large"; size: number }
  | { status: LintFailureStatus };

/** An export over 64 KiB is `oversized` with its size; its text is never kept. */
export type DesignMdExportState =
  | (FileFields & { status: "ok"; text: string })
  | (FileFields & { status: "oversized"; bytes: number })
  | (FileFields & { status: "error"; errors: string[] })
  | Exclude<DesignMdState, DesignMdOkState>;

/** An export of text with no file (`exportContent`): `too-large` past the read cap, else the worker's answer. */
export type DesignMdContentExportState =
  | { status: "ok"; text: string }
  | { status: "oversized"; bytes: number }
  | { status: "error"; errors: string[] }
  | { status: "too-large"; size: number }
  | { status: LintFailureStatus };
type ContentExportOutcome = Exclude<DesignMdContentExportState, { status: "too-large" }>;

type ReportEvent = (
  event: "design_md_linted",
  props: {
    errors_bucket: ReturnType<typeof countBucket>;
    warnings_bucket: ReturnType<typeof countBucket>;
  },
) => void;

const cut = (text: string, max: number) =>
  text.length > max ? `${text.slice(0, max - 1)}…` : text;

/** Aiden's own findings, added to the library's and counted in the summary. Pure. */
export function withAidenFindings(result: DesignMdLintResult): DesignMdLintResult {
  const added: DesignMdFinding[] = [];
  const counts = new Map<string, number>();
  for (const section of result.sections) {
    const name = canonicalSection(section.trim());
    counts.set(name, (counts.get(name) ?? 0) + 1);
  }
  for (const [name, count] of counts) {
    if (count > 1) {
      added.push({
        severity: "warning",
        rule: "aiden/duplicate-section",
        path: "sections",
        message: `Section "${name}" appears ${count} times.`,
      });
    }
  }
  for (const [key, value] of result.symbols) {
    const ref = "unresolved" in value ? value.unresolved : undefined;
    if (ref !== undefined && UNRESOLVED_REF.test(ref)) {
      added.push({
        severity: "warning",
        rule: "aiden/unresolved-ref",
        path: key,
        message: `${key} refers to ${ref}, which doesn't resolve, so the token is left out.`,
      });
    }
  }
  return {
    ...result,
    findings: [...result.findings, ...added],
    summary: { ...result.summary, warnings: result.summary.warnings + added.length },
  };
}

/**
 * The worker's components, capped again (S237), so a changed worker can't
 * widen the reply. Anything that isn't the expected shape is left out.
 */
function cutComponents(value: unknown): DesignMdComponent[] {
  if (!Array.isArray(value)) return [];
  const {
    components: maxComponents,
    properties: maxProperties,
    chars,
  } = DESIGN_MD_COMPONENT_LIMITS;
  const components: DesignMdComponent[] = [];
  for (const entry of value) {
    if (components.length >= maxComponents) break;
    const { name, properties } = (entry ?? {}) as { name?: unknown; properties?: unknown };
    if (typeof name !== "string" || !Array.isArray(properties)) continue;
    const kept: DesignMdComponent["properties"] = [];
    for (const property of properties) {
      if (kept.length >= maxProperties) break;
      const fields = (property ?? {}) as { name?: unknown; kind?: unknown; value?: unknown };
      if (
        typeof fields.name !== "string" ||
        typeof fields.kind !== "string" ||
        typeof fields.value !== "string"
      )
        continue;
      kept.push({
        name: cut(fields.name, chars),
        kind: cut(fields.kind, chars),
        value: cut(fields.value, chars),
      });
    }
    components.push({ name: cut(name, chars), properties: kept });
  }
  return components;
}

function okState(
  result: DesignMdLintResult,
  hash: string,
  content: string,
): Omit<DesignMdOkState, "path" | "source"> {
  const withAiden = withAidenFindings(result);
  const tokens = withAiden.symbols
    .flatMap(([key, value]): DesignMdToken[] =>
      "unresolved" in value
        ? []
        : [
            {
              path: cut(key, MAX_VALUE_CHARS),
              kind: value.kind,
              value: cut(value.text, MAX_VALUE_CHARS),
              ...(value.kind === "typography" && value.parts
                ? { parts: cutParts(value.parts) }
                : {}),
            },
          ],
    )
    .sort((a, b) => (a.path < b.path ? -1 : a.path > b.path ? 1 : 0));
  return {
    status: "ok",
    hash,
    summary: withAiden.summary,
    findings: withAiden.findings.map((finding) => ({
      severity: finding.severity,
      message: cut(finding.message, MAX_MESSAGE_CHARS),
      ...(finding.rule !== undefined ? { rule: cut(finding.rule, MAX_NAME_CHARS) } : {}),
      ...(finding.path !== undefined ? { path: cut(finding.path, MAX_NAME_CHARS) } : {}),
    })),
    sections: withAiden.sections.map((section) => cut(section, MAX_NAME_CHARS)),
    omitted: withAiden.omitted.slice(0, MAX_OMITTED).map((entry) => ({
      section: cut(entry.section, MAX_NAME_CHARS),
      ...(entry.reason !== undefined ? { reason: cut(entry.reason, MAX_NAME_CHARS) } : {}),
    })),
    tokens: tokens.slice(0, MAX_TOKENS),
    truncated: tokens.length > MAX_TOKENS,
    components: cutComponents((result as { components?: unknown }).components),
    // The bytes that were read and linted: never a second open (S237).
    prose: proseSections(content),
  };
}

const stripBom = (text: string) => (text.charCodeAt(0) === 0xfeff ? text.slice(1) : text);
const sha256 = (text: string) => createHash("sha256").update(text).digest("hex");

/**
 * The bounded no-follow read, then proof it read the file that was checked:
 * the path still resolves to `realPath`, and the opened file is the one at
 * `realPath` (same device and inode). A folder or file swapped since the
 * checks, or growth past the cap, fails closed as `null`.
 */
async function readPinned(joinedPath: string, realPath: string): Promise<string | null> {
  let handle: Awaited<ReturnType<typeof open>> | undefined;
  try {
    handle = await open(
      realPath,
      fsConstants.O_RDONLY | fsConstants.O_NOFOLLOW | fsConstants.O_NONBLOCK,
    );
    // BigInt stats: 64-bit device and inode numbers past Number.MAX_SAFE_INTEGER compare exactly.
    const opened = await handle.stat({ bigint: true });
    if (!opened.isFile()) return null;
    const buffer = Buffer.alloc(DESIGN_MD_MAX_BYTES + 1);
    let length = 0;
    while (length < buffer.length) {
      const { bytesRead } = await handle.read(buffer, length, buffer.length - length, length);
      if (bytesRead === 0) break;
      length += bytesRead;
    }
    if (length > DESIGN_MD_MAX_BYTES) return null;
    if ((await realpath(joinedPath)) !== realPath || (await realpath(realPath)) !== realPath)
      return null;
    const current = await stat(realPath, { bigint: true });
    if (current.dev !== opened.dev || current.ino !== opened.ino) return null;
    return buffer.subarray(0, length).toString("utf8");
  } catch {
    return null;
  } finally {
    await handle?.close().catch(() => undefined);
  }
}

type Loaded =
  | { ok: true; realPath: string; content: string; hash: string; file: FileFields }
  | { ok: false; state: Exclude<DesignMdState, DesignMdOkState> };

/** `pending`, or an AbortError as soon as `signal` aborts, whichever is first. */
function untilAborted<T>(pending: Promise<T>, signal?: AbortSignal): Promise<T> {
  if (!signal) return pending;
  const aborted = () => new DOMException("The DESIGN.md check was cancelled.", "AbortError");
  if (signal.aborted) return Promise.reject(aborted());
  return new Promise<T>((resolve, reject) => {
    const onAbort = () => reject(aborted());
    signal.addEventListener("abort", onAbort, { once: true });
    pending.then(
      (value) => {
        signal.removeEventListener("abort", onAbort);
        resolve(value);
      },
      (error: unknown) => {
        signal.removeEventListener("abort", onAbort);
        reject(error);
      },
    );
  });
}

type CacheEntry = {
  hash: string;
  state: Omit<DesignMdState, "path" | "source">;
  reported: boolean;
  /** For a timed-out lint: when to try again. */
  retryAt?: number;
};

export class DesignMdReader {
  private readonly run: typeof runDesignMdWorker;
  private readonly report: ReportEvent;
  private readonly log: (message: string) => void;
  private readonly maxEntries: number;
  private readonly beforeRead?: () => Promise<void>;
  private readonly now: () => number;
  /** Set once the linter failed to load in time: no more workers start this run. */
  private unavailable = false;
  private readonly cache = new Map<string, CacheEntry>();
  private readonly parsedRefsCache = new Map<string, ParsedDesignMdComponentRef[]>();
  private readonly exports = new Map<string, { state: ContentExportOutcome; retryAt?: number }>();
  /** Lints and exports in flight, so reads of the same content that overlap share one worker. */
  private readonly inFlight = new Map<string, Promise<unknown>>();

  constructor(
    deps: {
      run?: typeof runDesignMdWorker;
      report?: ReportEvent;
      log?: (message: string) => void;
      maxEntries?: number;
      /** Test hook: runs after the path checks, just before the file is opened. */
      beforeRead?: () => Promise<void>;
      now?: () => number;
    } = {},
  ) {
    this.run = deps.run ?? runDesignMdWorker;
    this.report = deps.report ?? (() => undefined);
    this.log = deps.log ?? (() => undefined);
    this.maxEntries = deps.maxEntries ?? DEFAULT_MAX_ENTRIES;
    this.beforeRead = deps.beforeRead;
    this.now = deps.now ?? Date.now;
  }

  private async load(workspaceRoot: string, located: LocatedDesignMd): Promise<Loaded> {
    if ("missing" in located)
      return { ok: false, state: { status: "missing", searched: [...located.searched] } };
    if ("invalid" in located)
      return { ok: false, state: { status: "invalid", reason: located.invalid } };
    const file: FileFields = { path: located.path, source: located.source };
    let realRoot: string;
    let realPath: string;
    try {
      realRoot = await realpath(workspaceRoot);
      realPath = await realpath(path.join(realRoot, ...located.path.split("/")));
    } catch {
      return { ok: false, state: { status: "unreadable", ...file } };
    }
    if (!isPathInside(realRoot, realPath))
      return { ok: false, state: { status: "invalid", reason: "outside-workspace" } };
    // A DESIGN.md that is, or links to, a credential file is never read (S11).
    if (
      isCredentialTarget(realRoot, realPath) ||
      isCredentialTarget(realRoot, path.join(realRoot, ...located.path.split("/")))
    ) {
      return { ok: false, state: { status: "unreadable", ...file } };
    }
    try {
      const info = await lstat(realPath);
      if (!info.isFile()) return { ok: false, state: { status: "unreadable", ...file } };
      if (info.size > DESIGN_MD_MAX_BYTES)
        return { ok: false, state: { status: "too-large", ...file, size: info.size } };
    } catch {
      return { ok: false, state: { status: "unreadable", ...file } };
    }
    await this.beforeRead?.();
    const text = await readPinned(path.join(realRoot, ...located.path.split("/")), realPath);
    if (text === null) return { ok: false, state: { status: "unreadable", ...file } };
    const content = stripBom(text);
    return { ok: true, realPath, content, hash: sha256(content), file };
  }

  private remember(realPath: string, entry: CacheEntry): void {
    this.cache.delete(realPath);
    this.cache.set(realPath, entry);
    while (this.cache.size > this.maxEntries) this.cache.delete(this.cache.keys().next().value!);
  }

  private getParsedRefs(
    realPath: string,
    hash: string,
    appRoot: string,
    designMdPath: string,
    content: string,
  ): ParsedDesignMdComponentRef[] {
    const key = `${realPath}\0${hash}\0${appRoot}\0${designMdPath}`;
    const cached = this.parsedRefsCache.get(key);
    if (cached) {
      this.parsedRefsCache.delete(key);
      this.parsedRefsCache.set(key, cached);
      return cached;
    }
    const parsed = extractDesignMdComponentRefs(content, designMdPath, appRoot);
    this.parsedRefsCache.set(key, parsed);
    while (this.parsedRefsCache.size > 32) {
      this.parsedRefsCache.delete(this.parsedRefsCache.keys().next().value!);
    }
    return parsed;
  }

  /**
   * 6b (m-r2-2): reads pinned DESIGN.md bytes and extracts component refs
   * without running the linter worker, for the DESIGN.md watcher's ref targets.
   */
  async readComponentRefs(
    workspaceRoot: string,
    located: LocatedDesignMd,
    appRoot: string,
  ): Promise<DesignMdComponentRef[]> {
    const loaded = await this.load(workspaceRoot, located);
    if (!loaded.ok) return [];
    const parsed = this.getParsedRefs(
      loaded.realPath,
      loaded.hash,
      appRoot,
      loaded.file.path,
      loaded.content,
    );
    return resolveDesignMdComponentRefStatus(workspaceRoot, appRoot, parsed);
  }

  /** Runs the worker unless the linter already failed to load in time this run. */
  private async runWorker<R extends Parameters<typeof runDesignMdWorker>[0]>(
    request: R,
    signal?: AbortSignal,
  ) {
    if (this.unavailable) return { ok: false as const, status: "linter-unavailable" as const };
    const outcome = await this.run(request, { signal });
    if (!outcome.ok && outcome.cause === "load-timeout") this.unavailable = true;
    return outcome;
  }

  /**
   * Runs `start` once per key while it's in flight; every overlapping caller
   * gets the same result. A caller's signal only stops that caller waiting,
   * so one cancelled turn never cancels a lint another turn is waiting on
   * (the worker's own deadline bounds it).
   */
  private shared<T>(key: string, start: () => Promise<T>, signal?: AbortSignal): Promise<T> {
    let pending = this.inFlight.get(key) as Promise<T> | undefined;
    if (!pending) {
      pending = start().finally(() => this.inFlight.delete(key));
      this.inFlight.set(key, pending);
    }
    return untilAborted(pending, signal);
  }

  private async lint(content: string, hash: string, signal?: AbortSignal) {
    const outcome = await this.runWorker({ op: "lint", content }, signal);
    if (outcome.ok) return okState(outcome.result, hash, content);
    if (outcome.status === "lint-failed") this.log("The DESIGN.md linter failed on a file.");
    return { status: outcome.status };
  }

  /** R3: the state of the DESIGN.md that `located` names. */
  async read(
    workspaceRoot: string,
    located: LocatedDesignMd,
    options: { report?: boolean; signal?: AbortSignal; componentRefs?: { appRoot: string } } = {},
  ): Promise<DesignMdState> {
    const loaded = await this.load(workspaceRoot, located);
    if (!loaded.ok) return loaded.state;
    const { realPath, content, hash, file } = loaded;
    let entry = this.cache.get(realPath);
    if (entry?.hash !== hash || (entry.retryAt !== undefined && this.now() >= entry.retryAt)) {
      entry = await this.shared(
        `read\0${realPath}\0${hash}`,
        async (): Promise<CacheEntry> => {
          const state = await this.lint(content, hash);
          const fresh: CacheEntry = {
            hash,
            state,
            reported: false,
            ...(state.status === "timed-out"
              ? { retryAt: this.now() + DESIGN_MD_TIMED_OUT_RETRY_MS }
              : {}),
          };
          if (
            state.status === "ok" ||
            state.status === "timed-out" ||
            state.status === "lint-failed"
          ) {
            this.remember(realPath, fresh);
          }
          return fresh;
        },
        options.signal,
      );
    } else {
      this.remember(realPath, entry);
    }
    const baseState = { ...entry.state, ...file } as DesignMdState;
    if (options.report !== false && baseState.status === "ok" && !entry.reported) {
      entry.reported = true;
      this.report("design_md_linted", {
        errors_bucket: countBucket(baseState.summary.errors),
        warnings_bucket: countBucket(baseState.summary.warnings),
      });
    }
    if (options.componentRefs) {
      const parsed = this.getParsedRefs(
        realPath,
        hash,
        options.componentRefs.appRoot,
        file.path,
        content,
      );
      const refs = await resolveDesignMdComponentRefStatus(
        workspaceRoot,
        options.componentRefs.appRoot,
        parsed,
      );
      return { ...baseState, componentRefs: refs } as DesignMdState;
    }
    return baseState;
  }

  /** Lints text as given, under the same cap and deadline; never cached or reported. */
  async lintContent(content: string, signal?: AbortSignal): Promise<DesignMdContentState> {
    const text = stripBom(content);
    const size = Buffer.byteLength(text);
    if (size > DESIGN_MD_MAX_BYTES) return { status: "too-large", size };
    return (await this.lint(text, sha256(text), signal)) as DesignMdContentState;
  }

  /** One worker call that lints and emits; cached by content hash and format. */
  async export(
    workspaceRoot: string,
    located: LocatedDesignMd,
    format: DesignMdExportFormat,
    signal?: AbortSignal,
  ): Promise<DesignMdExportState> {
    const loaded = await this.load(workspaceRoot, located);
    if (!loaded.ok) return loaded.state;
    const state = await this.exportCached(loaded.content, loaded.hash, format, signal);
    return { ...state, ...loaded.file } as DesignMdExportState;
  }

  /**
   * The same export over text that isn't a file yet (3d's drafted DESIGN.md,
   * S110): the same cap, worker, limits and cache as `export`, keyed by the
   * text's hash.
   */
  async exportContent(
    content: string,
    format: DesignMdExportFormat,
    signal?: AbortSignal,
  ): Promise<DesignMdContentExportState> {
    const text = stripBom(content);
    const size = Buffer.byteLength(text);
    if (size > DESIGN_MD_MAX_BYTES) return { status: "too-large", size };
    return this.exportCached(text, sha256(text), format, signal);
  }

  private async exportCached(
    content: string,
    hash: string,
    format: DesignMdExportFormat,
    signal?: AbortSignal,
  ): Promise<ContentExportOutcome> {
    const key = `${hash}:${format}`;
    const cached = this.exports.get(key);
    if (cached && (cached.retryAt === undefined || this.now() < cached.retryAt))
      return cached.state;
    return this.shared(`export\0${key}`, () => this.exportFresh(content, format, key), signal);
  }

  private async exportFresh(
    content: string,
    format: DesignMdExportFormat,
    key: string,
  ): Promise<ContentExportOutcome> {
    const outcome = await this.runWorker({ op: "export", content, format });
    let state: ContentExportOutcome;
    if (!outcome.ok) {
      if (outcome.status === "lint-failed") this.log("The DESIGN.md linter failed on an export.");
      state = { status: outcome.status };
      if (outcome.status === "busy" || outcome.status === "linter-unavailable") return state;
    } else if (outcome.result.success && typeof outcome.result.text === "string") {
      const size = Buffer.byteLength(outcome.result.text);
      state =
        size > DESIGN_MD_EXPORT_MAX_BYTES
          ? { status: "oversized", bytes: size }
          : { status: "ok", text: outcome.result.text };
    } else {
      state = {
        status: "error",
        errors: (outcome.result.errors ?? []).map((error) => cut(error, MAX_MESSAGE_CHARS)),
      };
    }
    this.exports.delete(key);
    this.exports.set(key, {
      state,
      ...(state.status === "timed-out"
        ? { retryAt: this.now() + DESIGN_MD_TIMED_OUT_RETRY_MS }
        : {}),
    });
    while (this.exports.size > this.maxEntries)
      this.exports.delete(this.exports.keys().next().value!);
    return state;
  }
}
