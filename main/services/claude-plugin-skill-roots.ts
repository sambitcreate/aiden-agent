/** Local installed-plugin metadata only. Never installs, launches, or fetches plugins. */
import { constants } from "node:fs";
import { open, realpath } from "node:fs/promises";
import * as path from "node:path";
import { mapWithConcurrency } from "../shared/concurrency.js";
import { withSkillDiscoveryOpenFilePermit } from "./skill-discovery-semaphore.js";

const PLUGIN_MANIFEST_READ_CONCURRENCY = 16;

export const PLUGIN_DISCOVERY_LIMITS = Object.freeze({
  metadataBytes: 1024 * 1024,
  plugins: 128,
  pathsPerPlugin: 16,
});
export interface PluginSkillRoot {
  root: string;
  namespace: string;
  scope: "global" | "workspace";
  searches: Array<{ base: string; maxDepth: number; baseSkill?: boolean }>;
}

async function canonicalPath(file: string): Promise<string | undefined> {
  try {
    return await realpath(file);
  } catch {
    return undefined;
  }
}

function record(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

async function readJson(file: string): Promise<Record<string, unknown> | undefined> {
  const raw = await withSkillDiscoveryOpenFilePermit(async () => {
    let handle: Awaited<ReturnType<typeof open>> | undefined;
    try {
      handle = await open(file, constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK);
      const stat = await handle.stat();
      if (!stat.isFile() || stat.size > PLUGIN_DISCOVERY_LIMITS.metadataBytes) return undefined;
      const buffer = Buffer.alloc(stat.size + 1);
      const { bytesRead } = await handle.read(buffer, 0, buffer.length, 0);
      if (bytesRead > stat.size) return undefined;
      return buffer.toString("utf8", 0, bytesRead);
    } catch {
      return undefined;
    } finally {
      await handle?.close().catch(() => undefined);
    }
  });
  if (raw === undefined) return undefined;
  try {
    const parsed: unknown = JSON.parse(raw);
    return record(parsed) ? parsed : undefined;
  } catch {
    return undefined;
  }
}

/** Inventory order selects the first applicable installed version, never all cached versions. */
export async function claudePluginSkillRoots(
  home: string,
  workspaceRoot?: string,
): Promise<PluginSkillRoot[]> {
  const config = path.join(home, ".claude");
  // Resolved once per call; a missing workspace never matches a project record.
  const [workspaceReal, homeReal, installedJson] = await Promise.all([
    workspaceRoot ? canonicalPath(workspaceRoot) : Promise.resolve(undefined),
    canonicalPath(home),
    readJson(path.join(config, "plugins", "installed_plugins.json")),
  ]);
  const plugins = installedJson?.plugins;
  if (!record(plugins)) return [];

  const projectSettingsRoot =
    workspaceRoot && !(workspaceReal !== undefined && workspaceReal === homeReal)
      ? workspaceRoot
      : undefined;

  const settingsFiles: Array<readonly [string, boolean]> = [
    [path.join(config, "settings.json"), false],
    ...(projectSettingsRoot
      ? ([
          [path.join(projectSettingsRoot, ".claude", "settings.json"), true],
          [path.join(projectSettingsRoot, ".claude", "settings.local.json"), true],
        ] as const)
      : []),
  ];
  const settingsPayloads = await Promise.all(
    settingsFiles.map(async ([file, workspace]) => ({
      workspace,
      enabledPlugins: (await readJson(file))?.enabledPlugins,
    })),
  );
  const enabled = new Map<string, { value: unknown; workspace: boolean }>();
  for (const { workspace, enabledPlugins } of settingsPayloads) {
    if (!record(enabledPlugins)) continue;
    for (const [name, value] of Object.entries(enabledPlugins)) {
      enabled.set(name, { value, workspace });
    }
  }

  const canonicalCache = new Map<string, Promise<string | undefined>>();
  const memoizedCanonicalPath = (file: string): Promise<string | undefined> => {
    let cached = canonicalCache.get(file);
    if (!cached) {
      cached = canonicalPath(file);
      canonicalCache.set(file, cached);
    }
    return cached;
  };

  const pluginEntries = Object.entries(plugins).slice(0, PLUGIN_DISCOVERY_LIMITS.plugins);
  const resolvedRoots = await mapWithConcurrency(
    pluginEntries,
    PLUGIN_MANIFEST_READ_CONCURRENCY,
    async ([key, installs]): Promise<PluginSkillRoot | undefined> => {
      const setting = enabled.get(key);
      if (setting?.value !== true || !Array.isArray(installs)) return undefined;
      let install: unknown;
      for (const candidate of installs.slice(0, PLUGIN_DISCOVERY_LIMITS.plugins) as unknown[]) {
        if (
          !record(candidate) ||
          typeof candidate.installPath !== "string" ||
          !path.isAbsolute(candidate.installPath)
        ) {
          continue;
        }
        if (
          candidate.scope === "user" ||
          candidate.scope === "managed" ||
          ((candidate.scope === "project" || candidate.scope === "local") &&
            workspaceReal !== undefined &&
            typeof candidate.projectPath === "string" &&
            (await memoizedCanonicalPath(candidate.projectPath)) === workspaceReal)
        ) {
          install = candidate;
          break;
        }
      }
      if (!record(install) || typeof install.installPath !== "string") return undefined;
      const root = install.installPath;
      const manifest = await readJson(path.join(root, ".claude-plugin", "plugin.json"));
      const namespace = manifest?.name ?? key.split("@")[0];
      if (typeof namespace !== "string" || !/^[a-zA-Z0-9][a-zA-Z0-9_-]{0,39}$/u.test(namespace)) {
        return undefined;
      }
      const custom =
        typeof manifest?.skills === "string"
          ? [manifest.skills]
          : Array.isArray(manifest?.skills)
            ? manifest.skills
            : [];
      // The standard collection holds `<name>/SKILL.md` skills, never one of its own.
      const searches: PluginSkillRoot["searches"] = [{ base: "skills", maxDepth: 12 }];
      for (const candidate of custom.slice(0, PLUGIN_DISCOVERY_LIMITS.pathsPerPlugin)) {
        if (
          typeof candidate !== "string" ||
          !candidate ||
          path.isAbsolute(candidate) ||
          candidate.includes("\\")
        ) {
          continue;
        }
        const relative = path.relative(root, path.resolve(root, candidate));
        if (relative === ".." || relative.startsWith(`..${path.sep}`)) continue;
        // A manifest may name a skill directory, a collection, or SKILL.md itself.
        // A named SKILL.md is that one file: depth 0 reads it without walking its folder.
        const file = candidate.endsWith("SKILL.md");
        searches.push({
          base: file ? path.dirname(relative) : relative,
          maxDepth: file ? 0 : 12,
          baseSkill: true,
        });
      }
      searches.push({ base: "", maxDepth: 0, baseSkill: true });
      return {
        root,
        namespace,
        scope:
          setting.workspace || install.scope === "project" || install.scope === "local"
            ? "workspace"
            : "global",
        searches,
      };
    },
  );
  return resolvedRoots.filter((entry): entry is PluginSkillRoot => entry !== undefined);
}
