// Hook and agent-harness configuration that runs commands on the owner's
// computer. Agent file tools (parent, Bot, subagent and ACP writes) never
// create, replace or edit these paths, whatever the workspace permission:
// a model that could rewrite them could grant itself code execution outside
// any approval. Reading them stays allowed. Everything named `.git` (the
// directory, a worktree's or submodule's `gitdir:` pointer file, and all of
// their contents, including `worktrees/*/config.worktree`, `modules/*/config`
// and `commondir`) is here because `core.fsmonitor`, `core.sshCommand` and
// git's own hooks run code the moment a hook (or anything else) calls git, and
// a rewritten `gitdir:` pointer moves git onto a config the agent wrote.
// `.aiden/scripts` (and the global scripts folder) is here because scheduled
// script watches run those files unattended.
//
// `run_command` is out of scope: a shell can write anywhere the person can.
// Aiden's digest check catches a changed hook file or script, but on the
// desktop a shell command could also rewrite Aiden's own hook store. There is
// no OS sandbox around it: only a person reading the command's approval card
// stops it, and Full access shows no card.

import { realpathSync } from "node:fs";
import * as path from "node:path";
import { aidenConfigDir } from "./aiden-config-dir.js";
import { settingsPathLabel } from "../../renderer/shared/settings-section.js";

/**
 * Protected children of a configuration directory. Each entry is protected
 * along with anything beneath it, at any depth of the workspace and of the
 * absolute path (so a workspace opened inside `~/.claude` is covered too).
 */
const PROTECTED_CONFIG_CHILDREN: ReadonlyMap<string, ReadonlySet<string>> = new Map([
  // Aiden hooks (docs/hooks.md) and the scripts they run, the scripts scheduled
  // watches run unattended (docs/scheduled-task-triggers.md), custom Markdown
  // agents, trusted WATCHDOG.md guidance, and project workflow scripts.
  [".aiden", new Set(["hooks.json", "hooks", "scripts", "agents", "watchdog.md", "workflows"])],
  // Claude Code hooks, permissions and plugin hooks. `.claude/skills`,
  // `.claude/agents`, `.claude/commands` and CLAUDE.md stay writable.
  [".claude", new Set(["settings.json", "settings.local.json", "hooks", "plugins"])],
  // Codex hooks and configuration (`[hooks]`, MCP servers, sandbox policy).
  [".codex", new Set(["config.toml", "hooks.json", "hooks"])],
]);

/**
 * Path segments protected along with everything beneath them, whether the
 * entry is a directory or a file. A `.git` file is a worktree or submodule's
 * `gitdir:` pointer; rewriting it points git at a config the agent wrote.
 */
const PROTECTED_SEGMENTS: ReadonlySet<string> = new Set([".git"]);

export const PROTECTED_AGENT_CONFIG_WRITE_MESSAGE =
  "File tools cannot change hook or agent settings files (.aiden/hooks.json, .aiden/hooks/, .aiden/agents/, .aiden/WATCHDOG.md, .aiden/workflows/, " +
  ".claude/settings.json, .claude/settings.local.json, .claude/hooks/, .claude/plugins/, " +
  ".codex/config.toml, .codex/hooks.json, .codex/hooks/, .aiden/scripts/, anything in or named .git, or Aiden's own hooks/scripts/agent/watchdog/workflow trust stores) because they run commands on this computer or control agent trust. " +
  `Ask the person to change it in ${settingsPathLabel("hooks")} or ${settingsPathLabel("subagents")}, or to edit the file by hand.`;

/**
 * Fold a path segment the way a case- and normalization-insensitive volume
 * (macOS) may match it, erring toward a match: NFKC, no default-ignorable
 * code points, lower case.
 */
function foldSegment(segment: string): string {
  return segment
    .normalize("NFKC")
    .replace(/\p{Default_Ignorable_Code_Point}/gu, "")
    .toLocaleLowerCase("en-US");
}

function foldedSegments(candidate: string): string[] {
  const segments: string[] = [];
  for (const raw of candidate.split(/[\\/]+/u)) {
    if (raw === "" || raw === ".") continue;
    if (raw === "..") {
      segments.pop();
      continue;
    }
    segments.push(foldSegment(raw));
  }
  return segments;
}

/**
 * Absolute directories protected as a whole, such as Aiden's own hook store
 * (`<userData>/hooks/`, `<agentDir>/hooks/` for the CLI), whose name alone
 * would not mark it. Each root is kept as given and with its parent's
 * symlinks resolved, folded the same way as candidate paths.
 */
let protectedRoots: string[][] = [];

function collectRootForms(roots: readonly string[]): Map<string, string[]> {
  const forms = new Map<string, string[]>();
  for (const root of roots) {
    if (typeof root !== "string" || !path.isAbsolute(root)) continue;
    const resolved = path.resolve(root);
    const variants = [resolved];
    try {
      variants.push(
        path.join(realpathSync.native(path.dirname(resolved)), path.basename(resolved)),
      );
    } catch {
      // A parent that does not exist yet has no other spelling.
    }
    for (const variant of variants) {
      const segments = foldedSegments(variant);
      if (segments.length > 0) forms.set(segments.join("/"), segments);
    }
  }
  return forms;
}

/** Replace the registered protected absolute roots (primarily for tests). */
export function setProtectedAgentConfigRoots(roots: readonly string[]): void {
  protectedRoots = [...collectRootForms(roots).values()];
}

/** Additively register protected absolute roots (hooks store, agent trust store, `~/.aiden/agents`) without clobbering existing roots. */
export function addProtectedAgentConfigRoots(roots: readonly string[]): void {
  const forms = new Map<string, string[]>();
  for (const existing of protectedRoots) {
    forms.set(existing.join("/"), existing);
  }
  for (const [key, segments] of collectRootForms(roots)) {
    forms.set(key, segments);
  }
  protectedRoots = [...forms.values()];
}

/**
 * The global scheduled-script folder (`<aidenConfigDir>/scripts`). Its name is
 * only marked by `.aiden` when AIDEN_CONFIG_DIR is not overridden, so it is
 * protected as a root too. Read on each check so an override is honoured.
 */
function globalScriptRoot(): string[] {
  try {
    return foldedSegments(path.resolve(aidenConfigDir(), "scripts"));
  } catch {
    return [];
  }
}

function underProtectedRoot(candidate: string): boolean {
  if (!path.isAbsolute(candidate)) return false;
  const segments = foldedSegments(candidate);
  const scriptRoot = globalScriptRoot();
  const roots = scriptRoot.length > 0 ? [...protectedRoots, scriptRoot] : protectedRoots;
  return roots.some(
    (root) =>
      root.length <= segments.length && root.every((segment, index) => segments[index] === segment),
  );
}

/**
 * Whether a workspace-relative or absolute path names protected hook or
 * agent configuration. `.` and `..` are resolved lexically, matching the
 * file tools' own `path.resolve` semantics; callers also pass the canonical
 * (symlink-resolved) target so a link cannot route around the rule.
 */
export function isProtectedAgentConfigPath(candidate: string): boolean {
  if (typeof candidate !== "string") return false;
  if (underProtectedRoot(candidate)) return true;
  const segments = foldedSegments(candidate);
  if (segments.some((segment) => PROTECTED_SEGMENTS.has(segment))) return true;
  for (let index = 0; index < segments.length - 1; index += 1) {
    const children = PROTECTED_CONFIG_CHILDREN.get(segments[index]!);
    if (children?.has(segments[index + 1]!)) return true;
  }
  return false;
}

/** Throw the shared refusal when any of the given forms of a target is protected. */
export function assertAgentMayWriteConfigPath(...candidates: readonly string[]): void {
  if (candidates.some(isProtectedAgentConfigPath)) {
    throw new Error(PROTECTED_AGENT_CONFIG_WRITE_MESSAGE);
  }
}
