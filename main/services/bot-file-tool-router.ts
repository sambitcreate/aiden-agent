import * as fs from "node:fs/promises";
import * as path from "node:path";
import { Type, type TSchema } from "typebox";
import type { AgentTool } from "@earendil-works/pi-agent-core";
import { buildPinnedCodingTools, type PinnedWorkspaceRootIdentity } from "./coding-tools.js";
import type { ForegroundReadOperations } from "./foreground-read-scope.js";

export const BOT_FILE_TOOL_NAMES = Object.freeze([
  "read_file",
  "list_dir",
  "glob",
  "grep",
  "edit_file",
  "write_file",
] as const);

export type BotFileToolName = (typeof BOT_FILE_TOOL_NAMES)[number];

export interface BotFileToolLocation {
  /** Opaque, main-owned identifier. It is never interpreted as a path. */
  readonly id: string;
  /** Short, main-owned display label safe to disclose to the model. */
  readonly label: string;
  /** Absolute root retained only in main. It is not included in tool schemas. */
  readonly root: string;
  /** Optional main-only identity captured by the authority resolver. */
  readonly expectedIdentity?: PinnedWorkspaceRootIdentity;
  readonly access?: "read" | "write";
}

export interface BotFileToolRouterOptions {
  /** Omission of `location` always resolves to this exact enabled location. */
  readonly defaultLocation: BotFileToolLocation;
  readonly additionalLocations?: readonly BotFileToolLocation[];
  readonly lateLocation?: {
    readonly id: string;
    readonly label: string;
    resolve(): Promise<BotFileToolLocation | undefined>;
  };
  /** Additional stable main-owned aliases, with the same temporary privacy fence. */
  readonly lateLocations?: readonly NonNullable<BotFileToolRouterOptions["lateLocation"]>[];
  /**
   * Absolute directories no write may land in, whatever location is used.
   * Defaults to the process-wide roots (`setBotFileToolProtectedRoots`).
   */
  readonly protectedRoots?: () => readonly BotFileToolProtectedRoot[];
  /** Whole private directories fenced from temporary reads and writes. Fixed locations retain their legacy policy. */
  readonly temporaryPrivateRoots?: () => readonly string[];
  /** Installation-owned native helper used for edit_file. */
  readonly fileMutatorBinary?: string;
  /** After write_file or edit_file succeeds: the real absolute path it changed. */
  readonly onWrite?: (absolutePath: string) => void | Promise<void>;
  /** Stable owner key (e.g. `bot:<botId>`) for per-owner stuck-read fencing. */
  readonly ownerKey?: string;
  /** Optional test seam to inject an isolated ForegroundReadOperations instance. */
  readonly foregroundReads?: ForegroundReadOperations;
  /** Optional test seam to shorten the 60-second read timeout. */
  readonly readTimeoutMs?: number;
}

/** Fixed locations retain the legacy write-only protected-root policy. */
const WRITING_TOOLS = new Set<string>(["write_file", "edit_file"]);

/**
 * A directory or file no write may land in; a directory may leave out
 * subdirectories that stay writable (a Bot's own home inside Aiden's Bot storage).
 */
export type BotFileToolProtectedRoot =
  | string
  | { readonly root: string; readonly except: readonly string[] };

let processProtectedRoots: () => readonly BotFileToolProtectedRoot[] = () => [];
let processTemporaryPrivateRoots: () => readonly string[] = () => [];

/** Main registers entire app-owned directories without broadening the legacy write fence. */
export function setBotFileToolTemporaryPrivateRoots(roots: () => readonly string[]): void {
  processTemporaryPrivateRoots = roots;
}

/**
 * Directories (or single files) no Bot file tool may write, resolved at each
 * call. Main registers `<profile>/bots/`, which holds every Bot's session
 * database and memory files (spec 2026-10-09 §13), and Aiden's own settings
 * files, so a Bot cannot change app settings or its own access by editing
 * them (owner decision 2026-10-27).
 */
export function setBotFileToolProtectedRoots(
  roots: () => readonly BotFileToolProtectedRoot[],
): void {
  processProtectedRoots = roots;
}

/** The real path `target` resolves to, following links through its nearest existing ancestor. */
async function realTarget(target: string): Promise<string> {
  const missing: string[] = [];
  let current = path.resolve(target);
  for (;;) {
    try {
      return path.join(await fs.realpath(current), ...missing.reverse());
    } catch (error) {
      const code = (error as NodeJS.ErrnoException).code;
      if (code !== "ENOENT" && code !== "ENOTDIR") throw error;
      const parent = path.dirname(current);
      if (parent === current) return path.resolve(target);
      missing.push(path.basename(current));
      current = parent;
    }
  }
}

function isWithin(child: string, root: string): boolean {
  const relative = path.relative(root, child);
  return (
    relative === "" ||
    (relative !== ".." && !relative.startsWith(`..${path.sep}`) && !path.isAbsolute(relative))
  );
}

async function writesIntoProtectedRoot(
  locationRoot: string,
  params: Record<string, unknown>,
  roots: readonly BotFileToolProtectedRoot[],
): Promise<boolean> {
  if (roots.length === 0 || typeof params.path !== "string") return false;
  const target = await realTarget(path.resolve(locationRoot, params.path));
  for (const entry of roots) {
    const { root, except } = typeof entry === "string" ? { root: entry, except: [] } : entry;
    if (!isWithin(target, await realTarget(root))) continue;
    let excepted = false;
    for (const open of except) {
      if (isWithin(target, await realTarget(open))) excepted = true;
    }
    if (!excepted) return true;
  }
  return false;
}

/** Temporary access never opens private storage or every Bot home via a broad exception. */
async function taskProtectedRoots(
  roots: readonly BotFileToolProtectedRoot[],
  defaultLocation: BotFileToolLocation,
  privateRoots: readonly string[],
): Promise<BotFileToolProtectedRoot[]> {
  const ownHomeExceptions: string[] = [];
  const fixed = await realTarget(defaultLocation.root);
  const narrowed = await Promise.all(
    roots.map(async (entry) => {
      if (typeof entry === "string") return entry;
      const except: string[] = [];
      if (fixed === path.resolve(defaultLocation.root)) {
        for (const open of entry.except) {
          const canonicalOpen = await realTarget(open);
          if (fixed !== canonicalOpen && isWithin(fixed, canonicalOpen)) {
            except.push(fixed);
            ownHomeExceptions.push(fixed);
          }
        }
      }
      return { root: entry.root, except };
    }),
  );
  return [...narrowed, ...privateRoots.map((root) => ({ root, except: ownHomeExceptions }))];
}

/** Skill folders the skill loaders read: `.aiden/skill(s)`, `.claude/skills`, `.agents`. */
// Case-insensitive: macOS volumes are, so `.claude/Skills` is `.claude/skills`.
const SKILL_DIRECTORY =
  /(?:^|[\\/])(?:\.aiden[\\/]skills?|\.claude[\\/]skills|\.agents)(?:[\\/]|$)/iu;

/**
 * Whether a write lands in a folder the skill loaders read. A Bot never
 * writes skills itself: it proposes one (`propose_skill`) and the person
 * approves it, or a hand-written file waits for approval.
 */
export async function writesIntoSkillDirectory(
  locationRoot: string,
  params: Record<string, unknown>,
): Promise<boolean> {
  if (typeof params.path !== "string") return false;
  const target = await realTarget(path.resolve(locationRoot, params.path));
  return (
    SKILL_DIRECTORY.test(target) || SKILL_DIRECTORY.test(path.resolve(locationRoot, params.path))
  );
}

type ToolParameterObject = TSchema & {
  readonly type: "object";
  readonly properties: Record<string, TSchema>;
  readonly description?: string;
};

interface PreparedLocation extends BotFileToolLocation {
  readonly tools: ReadonlyMap<BotFileToolName, AgentTool>;
}

const SAFE_OPAQUE_LOCATION_ID = /^[A-Za-z0-9][A-Za-z0-9._:-]{0,127}$/u;
const TOOL_NAMES = new Set<string>(BOT_FILE_TOOL_NAMES);

function safeLabel(label: string): boolean {
  const characters = Array.from(label);
  return (
    characters.length >= 1 &&
    characters.length <= 80 &&
    characters.every((character) => {
      const codePoint = character.codePointAt(0)!;
      return codePoint > 0x1f && codePoint !== 0x7f;
    }) &&
    !label.includes("/") &&
    !label.includes("\\") &&
    !label.startsWith("~") &&
    !/^[A-Za-z]:/u.test(label)
  );
}

function checkedLocation(location: BotFileToolLocation, role: string): BotFileToolLocation {
  if (location.access !== undefined && location.access !== "read" && location.access !== "write")
    throw new Error(`${role} must specify read or write access.`);
  if (!SAFE_OPAQUE_LOCATION_ID.test(location.id)) {
    throw new Error(`${role} must have a safe opaque location id.`);
  }
  if (!safeLabel(location.label) || location.label.trim() !== location.label) {
    throw new Error(`${role} must have a short, safe display label.`);
  }
  if (!path.isAbsolute(location.root)) {
    throw new Error(`${role} must have an absolute root.`);
  }
  if (
    location.expectedIdentity &&
    (!/^(?:0|[1-9][0-9]*)$/u.test(location.expectedIdentity.device) ||
      !/^(?:0|[1-9][0-9]*)$/u.test(location.expectedIdentity.inode))
  ) {
    throw new Error(`${role} must have a valid filesystem identity.`);
  }
  return Object.freeze({
    id: location.id,
    label: location.label,
    root: path.resolve(location.root),
    ...(location.access === undefined ? {} : { access: location.access }),
    ...(location.expectedIdentity
      ? { expectedIdentity: Object.freeze({ ...location.expectedIdentity }) }
      : {}),
  });
}

function underlyingTools(
  location: BotFileToolLocation,
  options: {
    fileMutatorBinary?: string;
    assertReadPath?: (canonicalPath: string) => Promise<void>;
    ownerKey?: string;
    foregroundReads?: ForegroundReadOperations;
    readTimeoutMs?: number;
  },
): ReadonlyMap<BotFileToolName, AgentTool> {
  const selected = buildPinnedCodingTools(location.root, undefined, location.expectedIdentity, {
    fileMutatorBinary: options.fileMutatorBinary,
    assertReadPath: options.assertReadPath,
    ownerKey: options.ownerKey,
    foregroundReads: options.foregroundReads,
    readTimeoutMs: options.readTimeoutMs,
  }).filter((tool) => TOOL_NAMES.has(tool.name));
  const map = new Map<BotFileToolName, AgentTool>();
  for (const tool of selected) {
    const name = tool.name as BotFileToolName;
    if (map.has(name)) throw new Error(`Duplicate underlying Bot file tool: ${name}.`);
    map.set(name, tool);
  }
  for (const name of BOT_FILE_TOOL_NAMES) {
    if (!map.has(name)) throw new Error(`Missing underlying Bot file tool: ${name}.`);
  }
  return map;
}

function locationParameter(
  locations: readonly Pick<BotFileToolLocation, "id" | "label">[],
): TSchema {
  const choices = locations.map((location) =>
    Type.Literal(location.id, { description: location.label }),
  );
  const summary = locations
    .map((location, index) =>
      index === 0
        ? `${location.id} (${location.label}, default enabled location)`
        : `${location.id} (${location.label})`,
    )
    .join(", ");
  const description = `Opaque location id. Omit to use the default enabled location. Available locations: ${summary}.`;
  return Type.Optional(
    choices.length === 1
      ? Type.Literal(locations[0]!.id, { description })
      : Type.Union(choices, { title: "Bot file location", description }),
  );
}

function routedParameters(
  tool: AgentTool,
  locations: readonly Pick<BotFileToolLocation, "id" | "label">[],
): TSchema {
  const parameters = tool.parameters as ToolParameterObject;
  if (parameters.type !== "object" || typeof parameters.properties !== "object") {
    throw new Error(`Bot file tool ${tool.name} has an unsupported parameter schema.`);
  }
  return Type.Object(
    {
      ...parameters.properties,
      location: locationParameter(locations),
    },
    {
      additionalProperties: false,
      description: parameters.description,
    },
  );
}

function unknownLocationError(): Error {
  return new Error("That file location is not enabled for this Bot chat.");
}

function redactLocationRoots(error: unknown, locations: readonly BotFileToolLocation[]): Error {
  if (!(error instanceof Error)) return new Error("The Bot file operation failed.");
  let message = error.message;
  for (const { root } of locations) {
    if (root !== "/") message = message.split(root).join("[enabled location]");
  }
  if (message === error.message) return error;
  return new Error(message);
}

/**
 * Build one non-duplicated file-tool surface across a Bot's exact roots.
 *
 * The model selects only an opaque location id; the main-owned router resolves
 * it to a prebuilt root-specific coding tool. Execution is delegated unchanged
 * to the pinned `buildCodingTools` factories, retaining their traversal,
 * symlink, credential, and exact-root guards. `run_command` is never selected.
 * `share_image` is also deliberately
 * absent: its current absolute-path contract must be separately hardened before
 * it can be safely routed across selected external roots.
 */
export function buildBotFileTools(options: BotFileToolRouterOptions): AgentTool[] {
  const defaultLocation = checkedLocation(options.defaultLocation, "Default location");
  const locations = [
    defaultLocation,
    ...(options.additionalLocations ?? []).map((location, index) =>
      checkedLocation(location, `Additional location ${index + 1}`),
    ),
  ];
  const ids = new Set<string>();
  const roots = new Set<string>();
  for (const location of locations) {
    if (ids.has(location.id)) throw new Error(`Duplicate Bot file location id: ${location.id}.`);
    if (roots.has(location.root)) {
      throw new Error("Each Bot file location must resolve to a unique root.");
    }
    ids.add(location.id);
    roots.add(location.root);
  }

  const prepared = locations.map<PreparedLocation>((location) => ({
    ...location,
    tools: underlyingTools(location, {
      fileMutatorBinary: options.fileMutatorBinary,
      ownerKey: options.ownerKey,
      foregroundReads: options.foregroundReads,
      readTimeoutMs: options.readTimeoutMs,
    }),
  }));
  const byId = new Map(prepared.map((location) => [location.id, location] as const));
  const schemaLocations = prepared.map(({ id, label }) => ({ id, label }));
  const lateLocations = new Map<string, NonNullable<BotFileToolRouterOptions["lateLocation"]>>();
  for (const location of [
    ...(options.lateLocation ? [options.lateLocation] : []),
    ...(options.lateLocations ?? []),
  ]) {
    if (
      ids.has(location.id) ||
      lateLocations.has(location.id) ||
      !SAFE_OPAQUE_LOCATION_ID.test(location.id) ||
      !safeLabel(location.label)
    )
      throw new Error("Invalid late Bot file location.");
    lateLocations.set(location.id, location);
    schemaLocations.push({ id: location.id, label: location.label });
  }

  return BOT_FILE_TOOL_NAMES.map((name) => {
    const defaultTool = prepared[0]!.tools.get(name)!;
    return {
      ...defaultTool,
      description: `${defaultTool.description} Choose an enabled location with the opaque location field; omit it for the default enabled location.`,
      parameters: routedParameters(defaultTool, schemaLocations),
      execute: async (toolCallId, rawParams, signal, onUpdate) => {
        if (typeof rawParams !== "object" || rawParams === null || Array.isArray(rawParams)) {
          throw unknownLocationError();
        }
        const { location: suppliedLocation, ...underlyingParams } = rawParams as Record<
          string,
          unknown
        >;
        if (suppliedLocation !== undefined && typeof suppliedLocation !== "string") {
          throw unknownLocationError();
        }
        let selected = byId.get(suppliedLocation ?? defaultLocation.id);
        let temporaryRoots: readonly BotFileToolProtectedRoot[] | undefined;
        const late =
          typeof suppliedLocation === "string" ? lateLocations.get(suppliedLocation) : undefined;
        if (!selected && late) {
          const resolved = await late.resolve();
          if (!resolved)
            throw new Error(
              "Nothing extra is allowed for this task yet. Ask with request_access first.",
            );
          if (resolved.id !== suppliedLocation) throw unknownLocationError();
          const checked = checkedLocation(resolved, "Task location");
          temporaryRoots = await taskProtectedRoots(
            (options.protectedRoots ?? processProtectedRoots)(),
            defaultLocation,
            (options.temporaryPrivateRoots ?? processTemporaryPrivateRoots)(),
          );
          const protectedRoots = temporaryRoots;
          const assertReadPath = async (canonicalPath: string) => {
            if (
              await writesIntoProtectedRoot(checked.root, { path: canonicalPath }, protectedRoots)
            ) {
              throw new Error(
                "Aiden's private Bot session, memory and settings files cannot be read through temporary access.",
              );
            }
          };
          selected = {
            ...checked,
            tools: underlyingTools(checked, {
              fileMutatorBinary: options.fileMutatorBinary,
              assertReadPath,
              ownerKey: options.ownerKey,
              foregroundReads: options.foregroundReads,
              readTimeoutMs: options.readTimeoutMs,
            }),
          };
        }
        if (!selected) throw unknownLocationError();
        const underlying = selected.tools.get(name);
        if (!underlying) throw unknownLocationError();
        if (
          temporaryRoots &&
          !WRITING_TOOLS.has(name) &&
          (await writesIntoProtectedRoot(selected.root, underlyingParams, temporaryRoots))
        ) {
          throw new Error(
            "Aiden's private Bot session, memory and settings files cannot be read through temporary access.",
          );
        }
        if (WRITING_TOOLS.has(name) && selected.access === "read")
          throw new Error(
            "This task allows reading this folder only. Ask with request_access before changing it.",
          );
        if (
          WRITING_TOOLS.has(name) &&
          (await writesIntoProtectedRoot(
            selected.root,
            underlyingParams,
            temporaryRoots ?? (options.protectedRoots ?? processProtectedRoots)(),
          ))
        ) {
          throw new Error(
            "Aiden manages Bot session and memory files and its own settings files; file tools cannot change them. Settings change only in Aiden's Settings.",
          );
        }
        if (
          WRITING_TOOLS.has(name) &&
          (await writesIntoSkillDirectory(selected.root, underlyingParams))
        ) {
          throw new Error("Skills need the person's OK. Use propose_skill instead.");
        }
        let result: Awaited<ReturnType<AgentTool["execute"]>>;
        try {
          result = await underlying.execute(toolCallId, underlyingParams, signal, onUpdate);
        } catch (error) {
          throw redactLocationRoots(error, [...prepared, selected]);
        }
        if (
          options.onWrite &&
          WRITING_TOOLS.has(name) &&
          typeof underlyingParams.path === "string"
        ) {
          const written = await realTarget(
            path.resolve(selected.root, underlyingParams.path),
          ).catch(() => undefined);
          // Awaited, so the journal holds the version this call left before the call returns.
          if (written) await Promise.resolve(options.onWrite(written)).catch(() => undefined);
        }
        return result;
      },
    };
  });
}
