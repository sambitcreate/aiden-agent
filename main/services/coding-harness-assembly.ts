// Shared coding-harness prompt and tool-option assembly for Desktop and CLI.
// Kept pure and lightweight so both Electron main and packages/cli share one
// static-first prompt prefix and one access-mode tool loadout contract.

import type { CodingToolOptions } from "./coding-tools.js";

/** The lean 4-tool coding core used in Full-access sessions. */
export const CORE_CODING_TOOL_NAMES = [
  "read_file",
  "edit_file",
  "write_file",
  "run_command",
] as const;

const CODING_TOOL_SNIPPETS: Readonly<Record<string, string>> = {
  read_file: "Read files (offset/limit) or list directories",
  edit_file: "Edit files (single or batched edits[], replace_all)",
  write_file: "Create or overwrite files",
  list_dir: "List directory entries",
  glob: "Find files by glob",
  grep: "Search file contents",
  run_command: "Run shell commands",
};

/**
 * Shared coding-tool options by workspace access level:
 * - `"full"`: lean 4-tool core without approval-only `run_command.description`.
 * - `"ask"`, `"read-only"`, or any restricted mode: keep dedicated approval-free
 *   search tools (`list_dir`, `glob`, `grep`) and plain-words `description`.
 */
export function codingToolOptionsForAccess(
  access: string,
): Pick<CodingToolOptions, "includeSearchTools" | "includeRunCommandDescription"> {
  const isFull = access === "full";
  return {
    includeSearchTools: !isFull,
    includeRunCommandDescription: !isFull,
  };
}

export interface CoreCodingSystemPromptOptions {
  /** Active coding tool names (defaults to core 4 or full 7 based on `includeSearchTools`). */
  readonly toolNames?: readonly string[];
  /** Whether dedicated search tools (`list_dir`, `glob`, `grep`) are registered. */
  readonly includeSearchTools?: boolean;
  /** Optional workspace cwd; placed LAST after the global static head for cross-workspace KV caching. */
  readonly cwd?: string;
  /** Optional `<model>` identity text; omit when Pi already injects `<model>` to prevent duplicates. */
  readonly modelLine?: string;
  /** Set `false` for non-coding sessions (Bots or no workspace access). */
  readonly isCoding?: boolean;
}

/**
 * Builds Aiden's static-first coding system prompt:
 * 1. Global Static Head (identity + `<tools>` + `<rules>`), 100% byte-identical
 *    across all workspaces, chats, and trials for cross-session Turn-1 KV cache reuse.
 * 2. Optional `<model>` block (only when explicitly passed).
 * 3. Optional `<cwd>` block at the very end of the static prompt.
 */
export function buildCoreCodingSystemPrompt(options: CoreCodingSystemPromptOptions): string {
  const modelLine = options.modelLine?.trim();
  const modelBlock = modelLine ? ["", "<model>", modelLine, "</model>"] : [];
  const cwd = options.cwd?.trim();
  const cwdBlock = cwd ? ["", "<cwd>", cwd, "</cwd>"] : [];

  if (options.isCoding === false) {
    return [
      "You are a helpful assistant running inside Aiden. Be concise and accurate.",
      ...modelBlock,
      ...cwdBlock,
    ].join("\n");
  }

  const activeNames = options.toolNames
    ? [...options.toolNames]
    : options.includeSearchTools
      ? ["read_file", "edit_file", "write_file", "list_dir", "glob", "grep", "run_command"]
      : [...CORE_CODING_TOOL_NAMES];

  const hasSearchTools =
    options.includeSearchTools ??
    activeNames.some((name) => name === "list_dir" || name === "glob" || name === "grep");

  const toolLines = activeNames
    .map((name) => {
      if (name === "run_command" && !hasSearchTools) {
        return "- run_command: Run shell commands (ls, rg, find, tests, git)";
      }
      return `- ${name}: ${CODING_TOOL_SNIPPETS[name] ?? name}`;
    })
    .join("\n");

  const rules = hasSearchTools
    ? [
        "- Batch independent read, search, and edit calls in parallel; use edit_file edits[] for multi-hunk edits and write_file only for new files or full rewrites.",
        "- Run ad-hoc checks inline from cwd (`python3 - <<'EOF'`, `node -e ...`), not temp scripts in `/tmp`.",
        "- Be concise. Skip routine tool-call narration. Final reply: 1-3 short sentences stating what changed and verification result; no file lists or code dumps unless asked.",
      ]
    : [
        "- Use run_command (ls, rg, find) for search/recursive listing; read_file also lists dirs and supports offset/limit.",
        "- Batch independent reads/edits in parallel; use edit_file edits[] for multi-hunk edits and write_file only for new files or full rewrites.",
        "- Run ad-hoc checks inline from cwd (`python3 - <<'EOF'`, `node -e ...`), not temp scripts in `/tmp`.",
        "- Be concise. Skip routine tool-call narration. Final reply: 1-3 short sentences stating what changed and verification result; no file lists or code dumps unless asked.",
      ];

  return [
    "You are a coding assistant in Aiden.",
    "",
    "<tools>",
    toolLines,
    "</tools>",
    "",
    "<rules>",
    ...rules,
    "</rules>",
    ...modelBlock,
    ...cwdBlock,
  ].join("\n");
}
