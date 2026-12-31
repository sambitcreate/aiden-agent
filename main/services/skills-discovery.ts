// Discovers Agent Skills from the filesystem. Each skill is a folder containing
// a SKILL.md file with YAML frontmatter (name, description) and a Markdown body
// used as the skill's instructions.
//
// Scanned roots and layouts:
//   - Global: ~/.agents, ~/.claude, ~/.aiden
//   - Workspace: <workspaceRoot>/.agents, <workspaceRoot>/.claude, <workspaceRoot>/.aiden
// Supported layouts per root:
//   - Legacy: <root>/<skill>/SKILL.md
//   - Nested: <root>/skills/<skill>/SKILL.md
//   - Aiden native: <root>/{skill,skills}/<skill>/SKILL.md
// Enabled installed Claude Code plugins contribute namespaced skills at lower
// priority than ordinary folders within their workspace/global source.
// Workspace skills win over global skills of the same name.

import * as fs from "fs/promises";
import * as os from "os";
import * as path from "path";
import { isPathInside } from "../shared/path-containment.js";
import { constants as fsConstants, type BigIntStats } from "node:fs";
import { isMap, isScalar, parseDocument } from "yaml";
import { SLASH_LIMITS } from "../../renderer/shared/slash-commands.js";
import { AIDEN_DIR_NAME, aidenConfigDir } from "./aiden-config-dir.js";
import { projectDiagnosticError } from "./diagnostics-contract.js";
import { writeDiagnosticEvent } from "./diagnostic-journal.js";
import { claudePluginSkillRoots } from "./claude-plugin-skill-roots.js";
import type { DiscoveredSkill } from "./types.js";

interface Frontmatter {
  modelInvocable?: boolean;
  userInvocable?: boolean;
  name?: string;
  description?: string;
}

const YAML_PARSE_OPTIONS = {
  schema: "core",
  version: "1.2",
  prettyErrors: false,
  uniqueKeys: true,
} as const;

const YAML_INDICATOR_START = /^(?:["'|>[{\]},&*!%@`#]|[-?:](?:[ \t]|$))/;
const TOP_LEVEL_PLAIN_SCALAR = /^([A-Za-z0-9_][A-Za-z0-9_.-]*)(:[ \t]+)(.+)$/;

/**
 * Quote top-level plain scalars containing an unquoted colon followed by
 * whitespace or line end so strict YAML 1.2 parsing can recover them in memory
 * without weakening alias, anchor, tag, collection, or duplicate-key checks.
 */
function quoteUnquotedFrontmatterColons(frontmatter: string): string {
  return frontmatter.replace(/[^\r\n]+/g, (line) => {
    const match = TOP_LEVEL_PLAIN_SCALAR.exec(line);
    if (!match) return line;
    const key = match[1];
    const separator = match[2];
    const rawValue = match[3];
    if (!key || !separator || !rawValue) return line;
    const commentIndex = rawValue.search(/[ \t]+#/);
    const scalarPart = commentIndex === -1 ? rawValue : rawValue.slice(0, commentIndex);
    const commentPart = commentIndex === -1 ? "" : rawValue.slice(commentIndex);
    const value = scalarPart.trimEnd();
    if (!value || YAML_INDICATOR_START.test(value) || !/:(?:[ \t]|$)/.test(value)) {
      return line;
    }
    return `${key}${separator}${JSON.stringify(value)}${commentPart}`;
  });
}

/**
 * Read only top-level string metadata from YAML's syntax tree. Never convert
 * the document to JS: unrelated metadata and aliases must not be expanded or
 * allowed to overwrite the skill's identity. Invalid files are skipped alone.
 */
export function parseSkillMd(input: string): { frontmatter: Frontmatter; body: string } | null {
  const raw = input.charCodeAt(0) === 0xfeff ? input.slice(1) : input; // strip BOM if present
  const opening = raw.match(/^---[\t ]*\r?\n/);
  if (!opening) return { frontmatter: {}, body: raw.trim() };
  const remaining = raw.slice(opening[0].length);
  const closing = /^---[\t ]*(?:\r?\n|$)/m.exec(remaining);
  if (!closing) return null;
  const body = remaining.slice(closing.index + closing[0].length).trim();
  const frontmatterText = remaining.slice(0, closing.index);
  try {
    let document = parseDocument(frontmatterText, YAML_PARSE_OPTIONS);
    if (document.errors.length || document.warnings.length) {
      const repaired = quoteUnquotedFrontmatterColons(frontmatterText);
      if (repaired !== frontmatterText) {
        document = parseDocument(repaired, YAML_PARSE_OPTIONS);
      }
    }
    if (document.errors.length || document.warnings.length) return null;
    if (document.contents === null) return { frontmatter: {}, body };
    if (!isMap(document.contents)) return null;
    // uniqueKeys compares scalar keys but does not resolve alias-equivalent
    // keys. Require literal string keys so lookup cannot hide an ambiguous
    // identity. Unrelated alias values remain untouched and unexpanded.
    for (const { key } of document.contents.items) {
      if (!isScalar(key) || typeof key.value !== "string") return null;
    }
    const frontmatter: Frontmatter = {};
    for (const key of ["name", "description"] as const) {
      if (!document.contents.has(key)) continue;
      const node: unknown = document.contents.get(key, true);
      if (!isScalar(node) || typeof node.value !== "string") return null;
      // Catalog metadata is single-line safe display text. Keep instruction
      // bytes intact, and leave other control characters for registry rejection.
      frontmatter[key] =
        key === "description" ? node.value.replace(/[\r\n\t]+/g, " ").trim() : node.value;
    }
    for (const [key, field] of [
      ["disable-model-invocation", "modelInvocable"],
      ["user-invocable", "userInvocable"],
    ] as const) {
      if (!document.contents.has(key)) continue;
      const node: unknown = document.contents.get(key, true);
      if (!isScalar(node) || typeof node.value !== "boolean") return null;
      frontmatter[field] = field === "modelInvocable" ? !node.value : node.value;
    }
    return { frontmatter, body };
  } catch {
    return null;
  }
}

interface ScanConfig {
  root: string;
  /**
   * `baseSkill` lets the search base itself be a skill (its own SKILL.md at
   * depth 0). Collections leave it off, so only `<name>/SKILL.md` counts.
   */
  searches: Array<{ base: string; maxDepth: number; baseSkill?: boolean }>;
  source: DiscoveredSkill["source"];
  priority: number;
  namespace?: string;
}

export const SKILL_DISCOVERY_LIMITS = Object.freeze({
  candidatesPerSource: 1_000,
  traversedEntriesPerSource: 4_000,
  aggregateBytesPerSource: 16 * 1024 * 1024,
  relativeDepth: 12,
});

interface DiscoveryBudget {
  candidates: number;
  traversedEntries: number;
  aggregateBytes: number;
}

/** Deterministic filesystem-race seam used only by focused discovery tests. */
export interface SkillDiscoveryTestHooks {
  beforeSkillRootRealpath?(root: string): Promise<void>;
  beforeSkillFileOpen?(skillMd: string): Promise<void>;
}

interface DirectoryIdentity {
  dev: number;
  ino: number;
}

function sameIdentity(left: DirectoryIdentity, right: DirectoryIdentity): boolean {
  return left.dev === right.dev && left.ino === right.ino;
}

function discoveryBudgetExhausted(budget: DiscoveryBudget): boolean {
  return (
    budget.candidates >= SKILL_DISCOVERY_LIMITS.candidatesPerSource ||
    budget.traversedEntries >= SKILL_DISCOVERY_LIMITS.traversedEntriesPerSource ||
    budget.aggregateBytes >= SKILL_DISCOVERY_LIMITS.aggregateBytesPerSource
  );
}

async function dirExists(dirPath: string): Promise<boolean> {
  try {
    const stat = await fs.stat(dirPath);
    return stat.isDirectory();
  } catch {
    return false;
  }
}

const SKILL_FILE_READ_CONCURRENCY = 8;
const MAX_SKILL_FILE_CACHE_ENTRIES = 1_024;

interface CachedSkillFileRecord {
  readonly stamp: string;
  readonly bytesRead: number;
  readonly parsed: { frontmatter: Frontmatter; body: string } | null;
}

const skillFileParseCache = new Map<string, CachedSkillFileRecord>();

function formatSkillStatStamp(stat: BigIntStats): string {
  return `${stat.dev}:${stat.ino}:${stat.size}:${stat.mtimeNs}:${stat.ctimeNs}`;
}

function setBoundedSkillFileCache(skillMd: string, entry: CachedSkillFileRecord): void {
  if (skillFileParseCache.has(skillMd)) skillFileParseCache.delete(skillMd);
  skillFileParseCache.set(skillMd, entry);
  while (skillFileParseCache.size > MAX_SKILL_FILE_CACHE_ENTRIES) {
    const oldest = skillFileParseCache.keys().next().value;
    if (oldest === undefined) break;
    skillFileParseCache.delete(oldest);
  }
}

async function assertNoSymlinkSegments(root: string, candidate: string): Promise<BigIntStats> {
  const relative = path.relative(root, candidate);
  if (!isPathInside(root, candidate) || !relative) throw new Error("Invalid skill path.");
  let current = root;
  let lastStat: BigIntStats | undefined;
  for (const segment of relative.split(path.sep)) {
    current = path.join(current, segment);
    lastStat = await fs.lstat(current, { bigint: true });
    if (lastStat.isSymbolicLink()) throw new Error("Skill paths cannot contain symbolic links.");
  }
  if (!lastStat) throw new Error("Invalid skill path.");
  return lastStat;
}

class SkillReadLimitError extends Error {
  constructor(
    message: string,
    readonly attemptedBytes: number,
  ) {
    super(message);
  }
}

interface ParsedSkillFileResult {
  readonly parsed: { frontmatter: Frontmatter; body: string } | null;
  readonly bytesRead: number;
}

async function readAndParseBoundedSkillFile(
  realRoot: string,
  rootHandle: fs.FileHandle,
  skillMd: string,
  aggregateBytesRemaining: number,
  testHooks: SkillDiscoveryTestHooks,
  expectedRootIdentity: DirectoryIdentity,
): Promise<ParsedSkillFileResult> {
  const hasTestHooks = Boolean(testHooks.beforeSkillRootRealpath || testHooks.beforeSkillFileOpen);
  let handle: fs.FileHandle | undefined;
  try {
    const rootIdentity = await rootHandle.stat();
    if (!sameIdentity(rootIdentity, expectedRootIdentity)) {
      throw new Error("Skill root changed before file open.");
    }
    const leafStat = await assertNoSymlinkSegments(realRoot, skillMd);
    if (!leafStat.isFile()) throw new Error("Skill instructions must be a regular file.");
    const leafSize = Number(leafStat.size);
    if (leafSize > SLASH_LIMITS.instructionBytes) {
      throw new Error("Skill instructions exceed Aiden's safety limit.");
    }
    if (leafSize > aggregateBytesRemaining) {
      throw new SkillReadLimitError(
        "Skill discovery exceeds Aiden's aggregate safety limit.",
        aggregateBytesRemaining,
      );
    }
    const leafStamp = formatSkillStatStamp(leafStat);
    if (!hasTestHooks) {
      const cached = skillFileParseCache.get(skillMd);
      if (cached && cached.stamp === leafStamp) {
        if (cached.bytesRead > aggregateBytesRemaining) {
          throw new SkillReadLimitError(
            "Skill discovery exceeds Aiden's aggregate safety limit.",
            aggregateBytesRemaining,
          );
        }
        // Refresh LRU position.
        setBoundedSkillFileCache(skillMd, cached);
        return { parsed: cached.parsed, bytesRead: cached.bytesRead };
      }
    }

    const realSkillMd = await fs.realpath(skillMd);
    if (!isPathInside(realRoot, realSkillMd)) {
      throw new Error("Skill path escapes its root.");
    }
    await testHooks.beforeSkillFileOpen?.(skillMd);
    handle = await fs.open(realSkillMd, fsConstants.O_RDONLY | fsConstants.O_NOFOLLOW);
    const stat = await handle.stat({ bigint: true });
    if (!stat.isFile()) throw new Error("Skill instructions must be a regular file.");

    // Bind containment to the descriptors whose bytes are accepted. A path
    // segment or root swapped between the first validation and open must not
    // turn an approved skill into a read outside that stable root.
    const verifiedRoot = await fs.realpath(realRoot);
    const verifiedRootStat = await fs.stat(verifiedRoot);
    if (verifiedRoot !== realRoot || !sameIdentity(verifiedRootStat, rootIdentity)) {
      throw new Error("Skill root changed during discovery.");
    }
    await assertNoSymlinkSegments(realRoot, skillMd);
    const verifiedSkillMd = await fs.realpath(skillMd);
    if (!isPathInside(realRoot, verifiedSkillMd)) {
      throw new Error("Skill path escapes its stable root.");
    }
    const verifiedSkillStat = await fs.stat(verifiedSkillMd, { bigint: true });
    if (verifiedSkillStat.dev !== stat.dev || verifiedSkillStat.ino !== stat.ino) {
      throw new Error("Skill file changed during discovery.");
    }
    // Reject ordinary oversized files from metadata alone so a directory full
    // of them cannot force the main process to read the per-file maximum over
    // and over. The bounded read below still handles a file that grows after
    // this check.
    const statSize = Number(stat.size);
    if (statSize > SLASH_LIMITS.instructionBytes) {
      throw new Error("Skill instructions exceed Aiden's safety limit.");
    }
    if (statSize > aggregateBytesRemaining) {
      throw new SkillReadLimitError(
        "Skill discovery exceeds Aiden's aggregate safety limit.",
        aggregateBytesRemaining,
      );
    }
    const readLimit = Math.min(SLASH_LIMITS.instructionBytes, aggregateBytesRemaining);
    const expectedReadCap = Math.min(statSize, readLimit);
    const buffer = Buffer.alloc(expectedReadCap + 1);
    let offset = 0;
    while (offset < buffer.byteLength) {
      const { bytesRead } = await handle.read(buffer, offset, buffer.byteLength - offset, offset);
      if (bytesRead === 0) break;
      offset += bytesRead;
    }
    if (offset > readLimit) {
      throw new SkillReadLimitError("Skill instructions exceed Aiden's safety limit.", offset);
    }
    if (offset > expectedReadCap) {
      throw new Error("Skill file changed during discovery.");
    }
    const parsed = parseSkillMd(buffer.toString("utf8", 0, offset));
    const openStamp = formatSkillStatStamp(stat);
    if (!hasTestHooks && openStamp === formatSkillStatStamp(verifiedSkillStat)) {
      setBoundedSkillFileCache(skillMd, { stamp: openStamp, bytesRead: offset, parsed });
    }
    return { parsed, bytesRead: offset };
  } finally {
    await handle?.close();
  }
}

async function* boundedSkillPaths(
  config: ScanConfig,
  budget: DiscoveryBudget,
): AsyncGenerator<string> {
  for (const search of config.searches) {
    if (discoveryBudgetExhausted(budget)) return;
    const base = path.join(config.root, search.base);
    const baseStat = await fs.lstat(base).catch(() => null);
    if (!baseStat?.isDirectory() || baseStat.isSymbolicLink()) continue;
    const queue: Array<{ absolute: string; relative: string; depth: number }> = [
      { absolute: base, relative: search.base, depth: 0 },
    ];
    while (queue.length > 0 && !discoveryBudgetExhausted(budget)) {
      const current = queue.shift()!;
      const entries: Array<{ name: string; directory: boolean; file: boolean }> = [];
      try {
        const directory = await fs.opendir(current.absolute);
        for await (const entry of directory) {
          budget.traversedEntries += 1;
          if (budget.traversedEntries > SKILL_DISCOVERY_LIMITS.traversedEntriesPerSource) break;
          if (entry.isSymbolicLink()) continue;
          entries.push({ name: entry.name, directory: entry.isDirectory(), file: entry.isFile() });
        }
      } catch {
        continue;
      }
      entries.sort((left, right) => (left.name < right.name ? -1 : left.name > right.name ? 1 : 0));
      for (const entry of entries) {
        const relative = path.join(current.relative, entry.name);
        if (
          entry.file &&
          entry.name === "SKILL.md" &&
          (current.depth >= 1 || search.baseSkill === true)
        ) {
          yield relative;
        } else if (entry.directory && current.depth < search.maxDepth) {
          queue.push({
            absolute: path.join(current.absolute, entry.name),
            relative,
            depth: current.depth + 1,
          });
        }
      }
    }
  }
}

async function scanPatterns(
  config: ScanConfig,
  budget: DiscoveryBudget,
  testHooks: SkillDiscoveryTestHooks,
): Promise<DiscoveredSkill[]> {
  if (!(await dirExists(config.root))) return [];
  const rootHandle = await fs
    .open(config.root, fsConstants.O_RDONLY | fsConstants.O_DIRECTORY | fsConstants.O_NOFOLLOW)
    .catch(() => null);
  if (!rootHandle) return [];
  try {
    const rootIdentity = await rootHandle.stat();
    await testHooks.beforeSkillRootRealpath?.(config.root);
    const realRoot = await fs.realpath(config.root).catch(() => null);
    if (!realRoot) return [];
    const resolvedRootStat = await fs.stat(realRoot).catch(() => null);
    if (!resolvedRootStat?.isDirectory() || !sameIdentity(resolvedRootStat, rootIdentity)) {
      return [];
    }

    const seenPaths = new Set<string>();
    const skills: DiscoveredSkill[] = [];
    const stableConfig = { ...config, root: realRoot };

    const processBatch = async (batch: readonly string[]): Promise<boolean> => {
      const remainingAtBatchStart =
        SKILL_DISCOVERY_LIMITS.aggregateBytesPerSource - budget.aggregateBytes;
      const results = await Promise.all(
        batch.map(async (skillMd) => {
          try {
            const read = await readAndParseBoundedSkillFile(
              realRoot,
              rootHandle,
              skillMd,
              remainingAtBatchStart,
              testHooks,
              rootIdentity,
            );
            return { kind: "ok" as const, skillMd, read };
          } catch (error) {
            return { kind: "err" as const, skillMd, error };
          }
        }),
      );
      for (const item of results) {
        if (discoveryBudgetExhausted(budget)) return false;
        if (item.kind === "err") {
          if (item.error instanceof SkillReadLimitError) {
            budget.aggregateBytes = Math.min(
              SKILL_DISCOVERY_LIMITS.aggregateBytesPerSource,
              budget.aggregateBytes + item.error.attemptedBytes,
            );
          }
          continue;
        }
        const { skillMd, read } = item;
        if (
          budget.aggregateBytes + read.bytesRead >
          SKILL_DISCOVERY_LIMITS.aggregateBytesPerSource
        ) {
          budget.aggregateBytes = SKILL_DISCOVERY_LIMITS.aggregateBytesPerSource;
          return false;
        }
        budget.aggregateBytes += read.bytesRead;
        const parsed = read.parsed;
        if (!parsed) continue;
        const { frontmatter, body } = parsed;
        const entryName = path.basename(path.dirname(skillMd));
        const plainName = (frontmatter.name || entryName).trim();
        const name = config.namespace ? `${config.namespace}:${plainName}` : plainName;
        const instructions = body || frontmatter.description || "";
        if (!plainName || !instructions) continue;
        // The namespace prefix can push an authored name past the catalog's
        // identity limit; leave such a plugin skill out rather than list it as invalid.
        if (
          config.namespace &&
          Array.from(name.normalize("NFKC")).length > SLASH_LIMITS.safeNameCharacters
        ) {
          continue;
        }

        skills.push({
          // Priority preserves .aiden > .claude > .agents within each source;
          // the resolved path keeps identities unique within that tier.
          id: `${config.source}:${String(config.priority).padStart(2, "0")}:${config.namespace ? `${config.namespace}:` : ""}${skillMd}`,
          name,
          description: (frontmatter.description || "").trim(),
          instructions,
          modelInvocable: frontmatter.modelInvocable ?? true,
          userInvocable: frontmatter.userInvocable ?? true,
          source: config.source,
          path: skillMd,
        });
        budget.candidates += 1;
        if (discoveryBudgetExhausted(budget)) return false;
      }
      return true;
    };

    let pendingBatch: string[] = [];
    for await (const relative of boundedSkillPaths(stableConfig, budget)) {
      if (discoveryBudgetExhausted(budget)) break;
      if (relative.split(path.sep).length > SKILL_DISCOVERY_LIMITS.relativeDepth) continue;
      const skillMd = path.resolve(realRoot, relative);
      if (seenPaths.has(skillMd)) continue;
      seenPaths.add(skillMd);
      pendingBatch.push(skillMd);
      if (pendingBatch.length >= SKILL_FILE_READ_CONCURRENCY) {
        const shouldContinue = await processBatch(pendingBatch);
        pendingBatch = [];
        if (!shouldContinue) break;
      }
    }
    if (pendingBatch.length > 0 && !discoveryBudgetExhausted(budget)) {
      await processBatch(pendingBatch);
    }
    return skills;
  } catch {
    return [];
  } finally {
    await rootHandle.close();
  }
}

const AGENTS_SEARCHES = [
  { base: "", maxDepth: 1 },
  { base: "skills", maxDepth: SKILL_DISCOVERY_LIMITS.relativeDepth },
];
const CLAUDE_SEARCHES = [{ base: "skills", maxDepth: SKILL_DISCOVERY_LIMITS.relativeDepth }];
const AIDEN_SEARCHES = [
  { base: "skill", maxDepth: SKILL_DISCOVERY_LIMITS.relativeDepth },
  { base: "skills", maxDepth: SKILL_DISCOVERY_LIMITS.relativeDepth },
];

async function scanScopedRoots(
  roots: ScanConfig[],
  source: DiscoveredSkill["source"],
  testHooks: SkillDiscoveryTestHooks = {},
): Promise<DiscoveredSkill[]> {
  if (roots.length === 0) return [];
  roots.sort(
    (left, right) =>
      left.priority - right.priority ||
      (left.root < right.root ? -1 : left.root > right.root ? 1 : 0),
  );
  // Independent source budgets prevent a hostile workspace from starving
  // global skills. Their two fixed 16 MiB byte ceilings preserve a 32 MiB
  // aggregate process bound.
  const budget: DiscoveryBudget = { candidates: 0, traversedEntries: 0, aggregateBytes: 0 };
  const results: DiscoveredSkill[][] = [];
  for (const config of roots) {
    if (config.source !== source) continue;
    if (discoveryBudgetExhausted(budget)) continue;
    results.push(await scanPatterns(config, budget, testHooks));
  }
  return results.flat();
}

async function scanGlobalSkillCandidates(
  home: string,
  aidenDir: string,
  globalPluginConfigs: readonly ScanConfig[],
  testHooks: SkillDiscoveryTestHooks = {},
): Promise<DiscoveredSkill[]> {
  const roots: ScanConfig[] = [
    {
      root: path.join(home, ".agents"),
      searches: AGENTS_SEARCHES,
      source: "global",
      priority: 20,
    },
    {
      root: path.join(home, ".claude"),
      searches: CLAUDE_SEARCHES,
      source: "global",
      priority: 10,
    },
    { root: aidenDir, searches: AIDEN_SEARCHES, source: "global", priority: 0 },
    ...globalPluginConfigs,
  ];
  return scanScopedRoots(roots, "global", testHooks);
}

async function scanWorkspaceSkillCandidates(
  workspaceRoot: string,
  workspacePluginConfigs: readonly ScanConfig[],
  testHooks: SkillDiscoveryTestHooks = {},
): Promise<DiscoveredSkill[]> {
  const roots: ScanConfig[] = [
    {
      root: path.join(workspaceRoot, ".agents"),
      searches: AGENTS_SEARCHES,
      source: "workspace",
      priority: 20,
    },
    {
      root: path.join(workspaceRoot, ".claude"),
      searches: CLAUDE_SEARCHES,
      source: "workspace",
      priority: 10,
    },
    {
      root: path.join(workspaceRoot, AIDEN_DIR_NAME),
      searches: AIDEN_SEARCHES,
      source: "workspace",
      priority: 0,
    },
    ...workspacePluginConfigs,
  ];
  return scanScopedRoots(roots, "workspace", testHooks);
}

const GLOBAL_CANDIDATES_CACHE_LIMIT = 10;
const globalCandidatesCache = new Map<
  string,
  { expires: number; result: Promise<DiscoveredSkill[]> }
>();

function cachedGlobalSkillCandidates(
  home: string,
  aidenDir: string,
  globalPluginConfigs: readonly ScanConfig[],
): Promise<DiscoveredSkill[]> {
  const key = JSON.stringify([home, aidenDir, globalPluginConfigs]);
  const now = Date.now();
  const cached = globalCandidatesCache.get(key);
  if (cached && cached.expires > now) return cached.result;
  if (!cached && globalCandidatesCache.size >= GLOBAL_CANDIDATES_CACHE_LIMIT) {
    const oldest = globalCandidatesCache.keys().next().value as string | undefined;
    if (oldest !== undefined) globalCandidatesCache.delete(oldest);
  }
  const result = scanGlobalSkillCandidates(home, aidenDir, globalPluginConfigs).catch((error) => {
    if (globalCandidatesCache.get(key)?.result === result) {
      globalCandidatesCache.delete(key);
    }
    throw error;
  });
  globalCandidatesCache.set(key, { expires: now + DISCOVERY_CACHE_TTL_MS, result });
  return result;
}

/**
 * Discover skills from global and workspace skill directories.
 * Roots scan in precedence order so workspace skills override global ones and,
 * within a source, `.aiden` overrides `.claude`, which overrides `.agents`.
 */
async function scanAllSkillCandidates(
  workspaceRoot: string | undefined,
  home: string,
  aidenDir: string,
  testHooks: SkillDiscoveryTestHooks = {},
  useCachedGlobals = false,
): Promise<DiscoveredSkill[]> {
  try {
    const pluginConfigs = await pluginScanConfigs(home, workspaceRoot);
    const workspacePluginConfigs = pluginConfigs.filter((config) => config.source === "workspace");
    const globalPluginConfigs = pluginConfigs.filter((config) => config.source === "global");
    const useCache = useCachedGlobals && Object.keys(testHooks).length === 0;
    const [workspaceSkills, globalSkills] = await Promise.all([
      workspaceRoot
        ? scanWorkspaceSkillCandidates(workspaceRoot, workspacePluginConfigs, testHooks)
        : Promise.resolve([] as DiscoveredSkill[]),
      useCache
        ? cachedGlobalSkillCandidates(home, aidenDir, globalPluginConfigs)
        : scanGlobalSkillCandidates(home, aidenDir, globalPluginConfigs, testHooks),
    ]);
    return [...workspaceSkills, ...globalSkills];
  } catch (error) {
    const projected = projectDiagnosticError(error);
    writeDiagnosticEvent({
      level: "warn",
      area: "skills",
      event: "skills-discovery-failed",
      outcome: "degraded",
      code: projected.code,
      fields: { errorType: projected.errorType, fingerprint: projected.fingerprint ?? null },
    });
    return [];
  }
}

async function pluginScanConfigs(home: string, workspaceRoot?: string): Promise<ScanConfig[]> {
  const seen = new Set<string>();
  return (await claudePluginSkillRoots(home, workspaceRoot))
    .filter((plugin) => {
      const key = JSON.stringify([plugin.scope, plugin.namespace, plugin.root]);
      if (seen.has(key)) return false;
      seen.add(key);
      return true;
    })
    .map((plugin) => ({
      root: plugin.root,
      searches: plugin.searches,
      source: plugin.scope,
      priority: 30,
      namespace: plugin.namespace,
    }))
    .sort(
      (left, right) =>
        (left.source === "workspace" ? 0 : 1) - (right.source === "workspace" ? 0 : 1) ||
        left.root.localeCompare(right.root) ||
        left.namespace.localeCompare(right.namespace),
    );
}

const DISCOVERY_CACHE_TTL_MS = 5_000;
const DISCOVERY_CACHE_LIMIT = 50;
const discoveryCache = new Map<string, { expires: number; result: Promise<DiscoveredSkill[]> }>();

/** Uncached candidates for the authoritative registry, including collisions. */
export function discoverSkillCandidates(
  workspaceRoot?: string,
  homeDir?: string,
  testHooks: SkillDiscoveryTestHooks = {},
): Promise<DiscoveredSkill[]> {
  const home = homeDir ?? os.homedir();
  const aidenDir = homeDir === undefined ? aidenConfigDir() : path.join(home, AIDEN_DIR_NAME);
  return scanAllSkillCandidates(workspaceRoot, home, aidenDir, testHooks, false);
}

/**
 * Discover skill candidates reusing a short-TTL cache for global roots/plugins
 * while still scanning the requested workspace root fresh. Used by
 * `SkillRegistry.snapshot` so opening a new worktree avoids rescanning global skills.
 */
export function discoverSkillCandidatesWithCachedGlobals(
  workspaceRoot?: string,
  homeDir?: string,
): Promise<DiscoveredSkill[]> {
  const home = homeDir ?? os.homedir();
  const aidenDir = homeDir === undefined ? aidenConfigDir() : path.join(home, AIDEN_DIR_NAME);
  return scanAllSkillCandidates(workspaceRoot, home, aidenDir, {}, true);
}

export function invalidateSkillDiscoveryCache(): void {
  discoveryCache.clear();
  globalCandidatesCache.clear();
  skillFileParseCache.clear();
}

/**
 * Discover skills from global and workspace skill directories.
 * Both the system prompt and the tool set discover once per generation, so
 * results are cached for a few seconds to collapse those into one filesystem
 * scan without going meaningfully stale.
 */
export function discoverSkills(
  workspaceRoot?: string,
  homeDir?: string,
): Promise<DiscoveredSkill[]> {
  const home = homeDir ?? os.homedir();
  // An explicitly injected home wins over AIDEN_CONFIG_DIR so tests stay
  // hermetic; the default path honours the override so redirecting the config
  // directory moves global skill discovery along with it.
  const aidenDir = homeDir === undefined ? aidenConfigDir() : path.join(home, AIDEN_DIR_NAME);
  const key = `${home}\n${aidenDir}\n${workspaceRoot ?? ""}`;
  const hit = discoveryCache.get(key);
  if (hit && hit.expires > Date.now()) return hit.result;
  const result = scanAllSkillCandidates(workspaceRoot, home, aidenDir).then((candidates) => {
    const byName = new Map<string, DiscoveredSkill>();
    for (const skill of candidates) {
      const key = skill.name.normalize("NFKC").toLowerCase();
      if (!byName.has(key)) byName.set(key, skill);
    }
    return [...byName.values()];
  });
  if (discoveryCache.size >= DISCOVERY_CACHE_LIMIT) discoveryCache.clear();
  discoveryCache.set(key, { expires: Date.now() + DISCOVERY_CACHE_TTL_MS, result });
  return result;
}
