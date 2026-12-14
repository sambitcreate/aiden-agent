// Aiden-Native Custom Markdown Subagent Definition Parser & Narrow-Only Authority
// (Track C, Slice C1, Decision D9).
//
// Strictly Electron-free with ZERO external npm dependencies so both Electron main
// and self-contained `packages/cli` execute the exact same fail-closed parser,
// canonical SHA-256 digest, and 8-way narrow-only capability intersection.

import { createHash } from "node:crypto";
import {
  isGenerationThinkingLevel,
  type GenerationThinkingLevel,
} from "../../../renderer/shared/generation-thinking.js";
import { sanitizeSubagentText } from "../../../renderer/shared/subagent-safe-text.js";
import { hasExactKeys, isRecord } from "../../shared/guards.js";
import {
  isSubagentRole,
  SUBAGENT_READ_TOOL_NAMES,
  type SubagentReadToolName,
  type SubagentRole,
} from "./capability-profile.js";
import type { SubagentRequestedCapabilities } from "./contracts.js";
import type { SubagentContextMode } from "./forked-context.js";
import { normalizeSubagentModelText } from "./model-text.js";
import { isSubagentModelKey } from "./subagent-model-selection.js";

export const MAX_CUSTOM_AGENT_FILE_BYTES = 32 * 1024;
export const MAX_CUSTOM_AGENT_BODY_BYTES = 16 * 1024;
export const MAX_CUSTOM_AGENT_FILES_PER_ROOT = 64;
export const MAX_CUSTOM_AGENT_DISCOVERY_DEPTH = 2;
export const MAX_CUSTOM_AGENT_NAME_CHARS = 64;
export const MAX_CUSTOM_AGENT_DESCRIPTION_CHARS = 240;
export const MAX_CUSTOM_AGENT_TURNS = 128;

export const CUSTOM_AGENT_NAME_PATTERN = /^[a-z0-9][a-z0-9_-]{0,63}$/u;

export const CUSTOM_AGENT_ALLOWED_FRONTMATTER_KEYS = [
  "name",
  "description",
  "baseRole",
  "maxTurns",
  "defaultContext",
  "capabilities",
  "tools",
  "model",
  "effort",
  "memory",
] as const;

const ALLOWED_FRONTMATTER_KEY_SET = new Set<string>(CUSTOM_AGENT_ALLOWED_FRONTMATTER_KEYS);

const CUSTOM_AGENT_CAPABILITY_KEYS = [
  "workspaceRead",
  "workspaceWrite",
  "shell",
  "web",
  "delegate",
] as const;

const ALLOWED_CAPABILITY_KEY_SET = new Set<string>(CUSTOM_AGENT_CAPABILITY_KEYS);

const CUSTOM_AGENT_MEMORY_KEYS = ["enabled"] as const;
const ALLOWED_MEMORY_KEY_SET = new Set<string>(CUSTOM_AGENT_MEMORY_KEYS);

export const CUSTOM_AGENT_IMPLEMENTER_TOOL_NAMES = [
  ...SUBAGENT_READ_TOOL_NAMES,
  "write_file",
  "edit_file",
  "run_command",
] as const;
export type CustomAgentToolName = (typeof CUSTOM_AGENT_IMPLEMENTER_TOOL_NAMES)[number];

const READ_TOOL_SET = new Set<string>(SUBAGENT_READ_TOOL_NAMES);
const IMPLEMENTER_TOOL_SET = new Set<string>(CUSTOM_AGENT_IMPLEMENTER_TOOL_NAMES);
const FORBIDDEN_PROTO_KEYS = new Set<string>(["__proto__", "constructor", "prototype"]);

// Disallow C0/C1 controls (except \t, \r, \n) and Unicode bidi / line-separator controls.
/* eslint-disable no-control-regex -- disallow control and bidi characters in agent definitions */
const DISALLOWED_TEXT_CHAR =
  /[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f-\u009f\u061c\u200e\u200f\u2028-\u202e\u2066-\u2069]/u;
/* eslint-enable no-control-regex */

export interface CustomAgentCapabilitiesDeclaration {
  readonly workspaceRead?: boolean;
  readonly workspaceWrite?: boolean;
  readonly shell?: boolean;
  readonly web?: boolean;
  readonly delegate?: boolean;
}

export interface CustomAgentMemoryDeclaration {
  readonly enabled?: boolean;
}

export interface ParsedCustomSubagentDefinition {
  readonly name: string;
  readonly description: string;
  readonly baseRole: SubagentRole;
  readonly maxTurns?: number;
  readonly defaultContext?: SubagentContextMode;
  readonly capabilities?: CustomAgentCapabilitiesDeclaration;
  readonly tools?: readonly CustomAgentToolName[];
  readonly model?: string;
  readonly effort?: GenerationThinkingLevel;
  readonly memory?: CustomAgentMemoryDeclaration;
  /** Prompt body wrapped inside Aiden's immutable security envelope (<= 16 KiB). */
  readonly promptBody: string;
  /** Canonical SHA-256 hex digest over normalized frontmatter + body. */
  readonly digest: string;
  /** True when `name` matches a built-in role (`scout`, `planner`, `reviewer`, `implementer`). */
  readonly shadowsBuiltin: boolean;
}

export type ParseCustomSubagentResult =
  | { readonly ok: true; readonly definition: ParsedCustomSubagentDefinition }
  | { readonly ok: false; readonly error: string };

export function isValidCustomAgentName(value: unknown): value is string {
  return (
    typeof value === "string" &&
    value.length >= 1 &&
    value.length <= MAX_CUSTOM_AGENT_NAME_CHARS &&
    CUSTOM_AGENT_NAME_PATTERN.test(value)
  );
}

function stripInlineYamlComment(raw: string): string {
  let inSingle = false;
  let inDouble = false;
  let escaped = false;
  for (let i = 0; i < raw.length; i += 1) {
    const ch = raw[i]!;
    if (inDouble) {
      if (escaped) {
        escaped = false;
      } else if (ch === "\\") {
        escaped = true;
      } else if (ch === '"') {
        inDouble = false;
      }
      continue;
    }
    if (inSingle) {
      if (ch === "'") {
        if (raw[i + 1] === "'") {
          i += 1;
        } else {
          inSingle = false;
        }
      }
      continue;
    }
    if (ch === '"') {
      inDouble = true;
      continue;
    }
    if (ch === "'") {
      inSingle = true;
      continue;
    }
    if (ch === "#" && (i === 0 || raw[i - 1] === " " || raw[i - 1] === "\t")) {
      return raw.slice(0, i).trimEnd();
    }
  }
  return raw.trimEnd();
}

type StrictYamlScalar = string | number | boolean;

function assertNoForbiddenYamlConstruct(trimmed: string): void {
  if (
    trimmed.startsWith("&") ||
    trimmed.startsWith("*") ||
    trimmed.startsWith("!") ||
    trimmed.startsWith("{") ||
    trimmed.startsWith("}") ||
    trimmed.startsWith("|") ||
    trimmed.startsWith(">") ||
    trimmed === "..." ||
    trimmed === "---"
  ) {
    throw new Error(
      "Unsupported YAML construct (anchors, aliases, tags, flow maps, or block scalars are forbidden).",
    );
  }
}

function parseStrictYamlScalar(rawValue: string): StrictYamlScalar {
  const value = stripInlineYamlComment(rawValue).trim();
  if (!value) {
    throw new Error("YAML scalar value cannot be empty.");
  }
  assertNoForbiddenYamlConstruct(value);

  if (value.startsWith('"')) {
    if (value.length < 2 || !value.endsWith('"')) {
      throw new Error("Unterminated double-quoted YAML string.");
    }
    let parsed: unknown;
    try {
      parsed = JSON.parse(value);
    } catch {
      throw new Error("Invalid double-quoted YAML string.");
    }
    if (typeof parsed !== "string") {
      throw new Error("Invalid double-quoted YAML string.");
    }
    if (DISALLOWED_TEXT_CHAR.test(parsed)) {
      throw new Error("YAML string contains disallowed control or bidi characters.");
    }
    return parsed;
  }

  if (value.startsWith("'")) {
    if (value.length < 2 || !value.endsWith("'")) {
      throw new Error("Unterminated single-quoted YAML string.");
    }
    const inner = value.slice(1, -1);
    // Reject stray unescaped single quote inside single-quoted string.
    let result = "";
    for (let i = 0; i < inner.length; i += 1) {
      if (inner[i] === "'") {
        if (inner[i + 1] === "'") {
          result += "'";
          i += 1;
        } else {
          throw new Error("Invalid single-quoted YAML string.");
        }
      } else {
        result += inner[i]!;
      }
    }
    if (DISALLOWED_TEXT_CHAR.test(result)) {
      throw new Error("YAML string contains disallowed control or bidi characters.");
    }
    return result;
  }

  if (value === "true") return true;
  if (value === "false") return false;
  if (value === "null" || value === "~") {
    throw new Error("Null YAML values are not permitted in custom agent frontmatter.");
  }
  if (/^-?\d+$/u.test(value)) {
    const num = Number.parseInt(value, 10);
    if (!Number.isSafeInteger(num)) {
      throw new Error("YAML integer is out of safe range.");
    }
    return num;
  }
  // Reject unquoted values containing anchor/alias/tag/merge/flow indicators.
  if (/[&*!{}[\]]/u.test(value)) {
    throw new Error("Unquoted YAML scalar contains forbidden syntax characters.");
  }
  return value;
}

function parseInlineYamlStringList(rawValue: string): string[] {
  const value = stripInlineYamlComment(rawValue).trim();
  if (!value.startsWith("[") || !value.endsWith("]")) {
    throw new Error("Invalid inline YAML sequence.");
  }
  const inner = value.slice(1, -1).trim();
  if (!inner) return [];

  const items: string[] = [];
  let current = "";
  let inSingle = false;
  let inDouble = false;
  let escaped = false;
  for (let i = 0; i < inner.length; i += 1) {
    const ch = inner[i]!;
    if (inDouble) {
      current += ch;
      if (escaped) escaped = false;
      else if (ch === "\\") escaped = true;
      else if (ch === '"') inDouble = false;
      continue;
    }
    if (inSingle) {
      current += ch;
      if (ch === "'") {
        if (inner[i + 1] === "'") {
          current += "'";
          i += 1;
        } else {
          inSingle = false;
        }
      }
      continue;
    }
    if (ch === '"') {
      inDouble = true;
      current += ch;
      continue;
    }
    if (ch === "'") {
      inSingle = true;
      current += ch;
      continue;
    }
    if (ch === ",") {
      const scalar = parseStrictYamlScalar(current);
      if (typeof scalar !== "string") {
        throw new Error("Sequence items must be strings.");
      }
      items.push(scalar);
      current = "";
      continue;
    }
    current += ch;
  }
  if (inSingle || inDouble) {
    throw new Error("Unterminated string in inline YAML sequence.");
  }
  const scalar = parseStrictYamlScalar(current);
  if (typeof scalar !== "string") {
    throw new Error("Sequence items must be strings.");
  }
  items.push(scalar);
  return items;
}

function validateYamlKey(rawKey: string, allowedKeys: ReadonlySet<string>): string {
  const key = rawKey.trim();
  if (!key || !/^[A-Za-z][A-Za-z0-9_]*$/u.test(key)) {
    throw new Error(`Invalid YAML key "${rawKey.slice(0, 32)}".`);
  }
  if (key === "<<" || FORBIDDEN_PROTO_KEYS.has(key)) {
    throw new Error(`Forbidden YAML key "${key}".`);
  }
  if (!allowedKeys.has(key)) {
    throw new Error(`Unknown frontmatter key "${key}".`);
  }
  return key;
}

function splitKeyValueLine(content: string): { key: string; rest: string } {
  const colonIndex = content.indexOf(":");
  if (colonIndex <= 0) {
    throw new Error("Expected `key: value` entry in YAML frontmatter.");
  }
  const afterColon = content[colonIndex + 1];
  if (afterColon !== undefined && afterColon !== " " && afterColon !== "\t") {
    throw new Error("YAML key must be followed by a colon and whitespace or newline.");
  }
  return {
    key: content.slice(0, colonIndex),
    rest: content.slice(colonIndex + 1).trim(),
  };
}

/**
 * Zero-dependency, strictly fail-closed parser for the custom agent YAML
 * frontmatter subset. Rejects anchors, aliases, merge keys, custom tags,
 * duplicate keys, unknown keys, prototype-pollution keys, tab indentation,
 * and control/bidi characters.
 */
function parseStrictFrontmatterObject(frontmatterText: string): Record<string, unknown> {
  const lines = frontmatterText.split("\n");
  const root: Record<string, unknown> = Object.create(null) as Record<string, unknown>;

  let i = 0;
  while (i < lines.length) {
    const rawLine = lines[i]!;
    if (/^\s*(?:#.*)?$/u.test(rawLine)) {
      i += 1;
      continue;
    }
    if (rawLine.startsWith("\t") || rawLine.startsWith(" ")) {
      throw new Error("Unexpected indentation in YAML frontmatter.");
    }
    const trimmed = rawLine.trim();
    if (trimmed === "..." || trimmed === "---") {
      throw new Error("Unexpected YAML document boundary marker.");
    }
    const { key: rawKey, rest } = splitKeyValueLine(rawLine);
    const key = validateYamlKey(rawKey, ALLOWED_FRONTMATTER_KEY_SET);
    if (Object.prototype.hasOwnProperty.call(root, key)) {
      throw new Error(`Duplicate frontmatter key "${key}".`);
    }

    const cleanedRest = stripInlineYamlComment(rest).trim();
    if (key === "capabilities" || key === "memory") {
      if (cleanedRest) {
        throw new Error(`Frontmatter key "${key}" must be an indented mapping.`);
      }
      const allowedNested =
        key === "capabilities" ? ALLOWED_CAPABILITY_KEY_SET : ALLOWED_MEMORY_KEY_SET;
      const nested: Record<string, unknown> = Object.create(null) as Record<string, unknown>;
      i += 1;
      let expectedIndent: number | undefined;
      while (i < lines.length) {
        const subRaw = lines[i]!;
        if (/^\s*(?:#.*)?$/u.test(subRaw)) {
          i += 1;
          continue;
        }
        if (subRaw.startsWith("\t")) {
          throw new Error("Tab indentation is forbidden in YAML frontmatter.");
        }
        const indent = subRaw.length - subRaw.trimStart().length;
        if (indent === 0) break;
        if (expectedIndent === undefined) expectedIndent = indent;
        else if (indent !== expectedIndent) {
          throw new Error(`Inconsistent indentation under "${key}".`);
        }
        const subContent = subRaw.slice(indent);
        const { key: subRawKey, rest: subRest } = splitKeyValueLine(subContent);
        const subKey = validateYamlKey(subRawKey, allowedNested);
        if (Object.prototype.hasOwnProperty.call(nested, subKey)) {
          throw new Error(`Duplicate key "${subKey}" under "${key}".`);
        }
        const scalar = parseStrictYamlScalar(subRest);
        if (typeof scalar !== "boolean") {
          throw new Error(`"${key}.${subKey}" must be a boolean.`);
        }
        nested[subKey] = scalar;
        i += 1;
      }
      root[key] = nested;
      continue;
    }

    if (key === "tools") {
      if (cleanedRest) {
        if (!cleanedRest.startsWith("[")) {
          throw new Error('Frontmatter key "tools" must be a YAML list of tool names.');
        }
        root[key] = parseInlineYamlStringList(cleanedRest);
        i += 1;
        continue;
      }
      const list: string[] = [];
      i += 1;
      let expectedIndent: number | undefined;
      while (i < lines.length) {
        const itemRaw = lines[i]!;
        if (/^\s*(?:#.*)?$/u.test(itemRaw)) {
          i += 1;
          continue;
        }
        if (itemRaw.startsWith("\t")) {
          throw new Error("Tab indentation is forbidden in YAML frontmatter.");
        }
        const indent = itemRaw.length - itemRaw.trimStart().length;
        if (indent === 0) break;
        if (expectedIndent === undefined) expectedIndent = indent;
        else if (indent !== expectedIndent) {
          throw new Error('Inconsistent indentation under "tools".');
        }
        const itemContent = itemRaw.slice(indent);
        if (!itemContent.startsWith("- ")) {
          throw new Error('Items under "tools" must use "- <toolName>" syntax.');
        }
        const scalar = parseStrictYamlScalar(itemContent.slice(2));
        if (typeof scalar !== "string") {
          throw new Error('Items under "tools" must be strings.');
        }
        list.push(scalar);
        i += 1;
      }
      root[key] = list;
      continue;
    }

    if (!cleanedRest) {
      throw new Error(`Frontmatter key "${key}" requires a scalar value.`);
    }
    root[key] = parseStrictYamlScalar(cleanedRest);
    i += 1;
  }

  return root;
}

function canonicalAgentDefinitionDigest(
  canonicalFrontmatter: Record<string, unknown>,
  promptBody: string,
): string {
  const ordered: Record<string, unknown> = {};
  for (const key of CUSTOM_AGENT_ALLOWED_FRONTMATTER_KEYS) {
    if (canonicalFrontmatter[key] !== undefined) {
      ordered[key] = canonicalFrontmatter[key];
    }
  }
  return createHash("sha256")
    .update(JSON.stringify(ordered), "utf8")
    .update("\0", "utf8")
    .update(promptBody, "utf8")
    .digest("hex");
}

/**
 * Parse and strictly validate one Aiden custom Markdown agent file (`.md`).
 * Fails closed on unknown keys, YAML anchors/aliases/tags, invalid names,
 * attempts to widen `baseRole`, oversized files/bodies, or control/bidi chars.
 */
export function parseCustomSubagentMarkdown(rawInput: string): ParseCustomSubagentResult {
  if (typeof rawInput !== "string" || rawInput.length === 0) {
    return { ok: false, error: "Custom agent file is empty." };
  }
  if (Buffer.byteLength(rawInput, "utf8") > MAX_CUSTOM_AGENT_FILE_BYTES) {
    return { ok: false, error: `Custom agent file exceeds ${MAX_CUSTOM_AGENT_FILE_BYTES} bytes.` };
  }

  const stripped = rawInput.charCodeAt(0) === 0xfeff ? rawInput.slice(1) : rawInput;
  if (DISALLOWED_TEXT_CHAR.test(stripped)) {
    return {
      ok: false,
      error: "Custom agent file contains disallowed control or bidi characters.",
    };
  }

  const lfText = stripped.replace(/\r\n/gu, "\n").replace(/\r/gu, "\n");
  const openingMatch = /^---[ \t]*\n/u.exec(lfText);
  if (!openingMatch) {
    return { ok: false, error: "Custom agent file must begin with YAML frontmatter (---)." };
  }
  const afterOpening = lfText.slice(openingMatch[0].length);
  const closingMatch = /^---[ \t]*(?:\n|$)/mu.exec(afterOpening);
  if (!closingMatch) {
    return {
      ok: false,
      error: "Custom agent YAML frontmatter is missing a closing --- delimiter.",
    };
  }

  const frontmatterText = afterOpening.slice(0, closingMatch.index);
  const promptBody = afterOpening.slice(closingMatch.index + closingMatch[0].length).trim();

  if (!promptBody) {
    return { ok: false, error: "Custom agent Markdown body cannot be empty." };
  }
  if (/<\/?aiden_custom_agent_instructions\b/iu.test(promptBody)) {
    return {
      ok: false,
      error: "Custom agent Markdown body cannot contain reserved envelope tags.",
    };
  }
  if (Buffer.byteLength(promptBody, "utf8") > MAX_CUSTOM_AGENT_BODY_BYTES) {
    return {
      ok: false,
      error: `Custom agent Markdown body exceeds ${MAX_CUSTOM_AGENT_BODY_BYTES} bytes.`,
    };
  }

  let parsed: Record<string, unknown>;
  try {
    parsed = parseStrictFrontmatterObject(frontmatterText);
  } catch (error) {
    return {
      ok: false,
      error: error instanceof Error ? error.message : "Invalid YAML frontmatter.",
    };
  }

  // Re-verify exact key allowlist via shared guard helper.
  const plainFrontmatter = { ...parsed };
  if (
    !hasExactKeys(
      plainFrontmatter,
      Object.keys(plainFrontmatter).filter((k) => ALLOWED_FRONTMATTER_KEY_SET.has(k)),
    )
  ) {
    return { ok: false, error: "Custom agent frontmatter contains unknown keys." };
  }

  const name = plainFrontmatter.name;
  if (!isValidCustomAgentName(name)) {
    return {
      ok: false,
      error: 'Custom agent "name" is required and must match /^[a-z0-9][a-z0-9_-]{0,63}$/.',
    };
  }

  const rawDescription = plainFrontmatter.description;
  if (typeof rawDescription !== "string" || !rawDescription.trim()) {
    return { ok: false, error: 'Custom agent "description" is required.' };
  }
  const normalizedDescription = normalizeSubagentModelText(rawDescription)
    .replace(/\s+/gu, " ")
    .trim();
  if (!normalizedDescription || normalizedDescription.length > MAX_CUSTOM_AGENT_DESCRIPTION_CHARS) {
    return {
      ok: false,
      error: `Custom agent "description" must be 1..${MAX_CUSTOM_AGENT_DESCRIPTION_CHARS} characters.`,
    };
  }
  const description = sanitizeSubagentText(normalizedDescription).trim();
  if (!description) {
    return { ok: false, error: 'Custom agent "description" must contain safe visible text.' };
  }

  let baseRole: SubagentRole = "scout";
  if (plainFrontmatter.baseRole !== undefined) {
    if (
      typeof plainFrontmatter.baseRole !== "string" ||
      !isSubagentRole(plainFrontmatter.baseRole)
    ) {
      return {
        ok: false,
        error: 'Custom agent "baseRole" must be "scout", "planner", "reviewer", or "implementer".',
      };
    }
    baseRole = plainFrontmatter.baseRole;
  }

  let maxTurns: number | undefined;
  if (plainFrontmatter.maxTurns !== undefined) {
    if (
      typeof plainFrontmatter.maxTurns !== "number" ||
      !Number.isSafeInteger(plainFrontmatter.maxTurns) ||
      plainFrontmatter.maxTurns < 1 ||
      plainFrontmatter.maxTurns > MAX_CUSTOM_AGENT_TURNS
    ) {
      return {
        ok: false,
        error: `Custom agent "maxTurns" must be an integer between 1 and ${MAX_CUSTOM_AGENT_TURNS}.`,
      };
    }
    maxTurns = plainFrontmatter.maxTurns;
  }

  let defaultContext: SubagentContextMode | undefined;
  if (plainFrontmatter.defaultContext !== undefined) {
    if (plainFrontmatter.defaultContext !== "fresh" && plainFrontmatter.defaultContext !== "fork") {
      return {
        ok: false,
        error: 'Custom agent "defaultContext" must be "fresh" or "fork".',
      };
    }
    defaultContext = plainFrontmatter.defaultContext;
  }

  let capabilities: CustomAgentCapabilitiesDeclaration | undefined;
  if (plainFrontmatter.capabilities !== undefined) {
    if (!isRecord(plainFrontmatter.capabilities)) {
      return { ok: false, error: 'Custom agent "capabilities" must be a mapping.' };
    }
    const rawCaps = { ...plainFrontmatter.capabilities };
    const cleanCaps: Record<string, boolean> = {};
    for (const key of CUSTOM_AGENT_CAPABILITY_KEYS) {
      if (rawCaps[key] !== undefined) {
        if (typeof rawCaps[key] !== "boolean") {
          return { ok: false, error: `Custom agent "capabilities.${key}" must be a boolean.` };
        }
        cleanCaps[key] = rawCaps[key];
      }
    }
    // Strict narrow-only invariant: custom agents can NEVER widen baseRole.
    if (baseRole !== "implementer") {
      if (
        cleanCaps.workspaceWrite === true ||
        cleanCaps.shell === true ||
        cleanCaps.web === true ||
        cleanCaps.delegate === true
      ) {
        return {
          ok: false,
          error: `Custom agent with baseRole "${baseRole}" cannot widen capabilities (workspaceWrite/shell/web/delegate).`,
        };
      }
    } else if (cleanCaps.web === true || cleanCaps.delegate === true) {
      return {
        ok: false,
        error: 'Custom agent with baseRole "implementer" cannot widen capabilities (web/delegate).',
      };
    }
    capabilities = cleanCaps as CustomAgentCapabilitiesDeclaration;
  }

  let tools: CustomAgentToolName[] | undefined;
  if (plainFrontmatter.tools !== undefined) {
    if (
      !Array.isArray(plainFrontmatter.tools) ||
      plainFrontmatter.tools.length === 0 ||
      plainFrontmatter.tools.length > 32
    ) {
      return {
        ok: false,
        error: 'Custom agent "tools" must be a non-empty list of 1..32 tool names.',
      };
    }
    const allowedSet = baseRole === "implementer" ? IMPLEMENTER_TOOL_SET : READ_TOOL_SET;
    const seen = new Set<string>();
    const validated: CustomAgentToolName[] = [];
    for (const item of plainFrontmatter.tools) {
      if (typeof item !== "string" || !allowedSet.has(item)) {
        return {
          ok: false,
          error: `Custom agent tool "${String(item)}" is not permitted for baseRole "${baseRole}".`,
        };
      }
      if (seen.has(item)) {
        return { ok: false, error: `Duplicate tool "${item}" in custom agent "tools".` };
      }
      if (READ_TOOL_SET.has(item) && capabilities?.workspaceRead === false) {
        return {
          ok: false,
          error: `Tool "${item}" conflicts with capabilities.workspaceRead: false.`,
        };
      }
      if (
        (item === "write_file" || item === "edit_file") &&
        capabilities?.workspaceWrite === false
      ) {
        return {
          ok: false,
          error: `Tool "${item}" conflicts with capabilities.workspaceWrite: false.`,
        };
      }
      if (item === "run_command" && capabilities?.shell === false) {
        return { ok: false, error: `Tool "${item}" conflicts with capabilities.shell: false.` };
      }
      seen.add(item);
      validated.push(item as CustomAgentToolName);
    }
    tools = validated;
  }

  let model: string | undefined;
  if (plainFrontmatter.model !== undefined) {
    if (typeof plainFrontmatter.model !== "string" || !isSubagentModelKey(plainFrontmatter.model)) {
      return {
        ok: false,
        error: 'Custom agent "model" must be a valid "providerId/modelId" key.',
      };
    }
    model = plainFrontmatter.model;
  }

  let effort: GenerationThinkingLevel | undefined;
  if (plainFrontmatter.effort !== undefined) {
    if (
      typeof plainFrontmatter.effort !== "string" ||
      !isGenerationThinkingLevel(plainFrontmatter.effort)
    ) {
      return { ok: false, error: 'Custom agent "effort" is not a valid thinking level.' };
    }
    effort = plainFrontmatter.effort;
  }

  let memory: CustomAgentMemoryDeclaration | undefined;
  if (plainFrontmatter.memory !== undefined) {
    if (!isRecord(plainFrontmatter.memory)) {
      return { ok: false, error: 'Custom agent "memory" must be a mapping.' };
    }
    const rawMemory = { ...plainFrontmatter.memory };
    const cleanMemory: Record<string, boolean> = {};
    if (rawMemory.enabled !== undefined) {
      if (typeof rawMemory.enabled !== "boolean") {
        return { ok: false, error: 'Custom agent "memory.enabled" must be a boolean.' };
      }
      cleanMemory.enabled = rawMemory.enabled;
    }
    memory = cleanMemory as CustomAgentMemoryDeclaration;
  }

  const canonicalFrontmatter: Record<string, unknown> = {
    name,
    description,
    baseRole,
    ...(maxTurns !== undefined ? { maxTurns } : {}),
    ...(defaultContext !== undefined ? { defaultContext } : {}),
    ...(capabilities !== undefined ? { capabilities } : {}),
    ...(tools !== undefined ? { tools } : {}),
    ...(model !== undefined ? { model } : {}),
    ...(effort !== undefined ? { effort } : {}),
    ...(memory !== undefined ? { memory } : {}),
  };

  const digest = canonicalAgentDefinitionDigest(canonicalFrontmatter, promptBody);
  return {
    ok: true,
    definition: {
      name,
      description,
      baseRole,
      ...(maxTurns !== undefined ? { maxTurns } : {}),
      ...(defaultContext !== undefined ? { defaultContext } : {}),
      ...(capabilities !== undefined ? { capabilities } : {}),
      ...(tools !== undefined ? { tools } : {}),
      ...(model !== undefined ? { model } : {}),
      ...(effort !== undefined ? { effort } : {}),
      ...(memory !== undefined ? { memory } : {}),
      promptBody,
      digest,
      shadowsBuiltin: isSubagentRole(name),
    },
  };
}

export interface CustomAgentNarrowingInput {
  readonly definition: ParsedCustomSubagentDefinition;
  readonly requestedRole: SubagentRole;
  readonly requestedCapabilities: SubagentRequestedCapabilities;
  readonly inheritedReadCeiling: readonly SubagentReadToolName[];
  readonly requestedMaxTurns?: number;
  readonly defaultMaxTurns: number;
  readonly requestedModel?: string;
  readonly requestedEffort?: GenerationThinkingLevel;
}

export interface CustomAgentNarrowedExecution {
  readonly role: SubagentRole;
  readonly capabilities: SubagentRequestedCapabilities;
  readonly readToolCeiling: readonly SubagentReadToolName[];
  readonly allowedWriteTools?: readonly ("write_file" | "edit_file")[];
  readonly maxTurns: number;
  readonly model?: string;
  readonly effort?: GenerationThinkingLevel;
}

/**
 * 8th intersecting authority term: proves `effective ⊆ baseRole ⊆ parent ⊆ root`.
 * A custom agent can ONLY narrow capabilities, tools, and turns — never widen
 * `baseRole`, parent ceiling, or root request.
 */
export function applyCustomAgentNarrowing(
  input: CustomAgentNarrowingInput,
): CustomAgentNarrowedExecution {
  const { definition, requestedRole, requestedCapabilities } = input;

  // Never allow a custom agent with baseRole "implementer" to widen a read-only task role.
  if (definition.baseRole === "implementer" && requestedRole !== "implementer") {
    throw new Error(
      `Custom agent "${definition.name}" (baseRole "implementer") cannot widen a "${requestedRole}" task.`,
    );
  }

  const effectiveRole: SubagentRole = definition.baseRole;
  const isImplementer = effectiveRole === "implementer";
  const caps = definition.capabilities;
  const declaredTools = definition.tools ? new Set<string>(definition.tools) : undefined;

  const toolAllowsRead =
    !declaredTools || SUBAGENT_READ_TOOL_NAMES.some((tool) => declaredTools.has(tool));
  const toolAllowsWrite =
    !declaredTools || declaredTools.has("write_file") || declaredTools.has("edit_file");
  const toolAllowsShell = !declaredTools || declaredTools.has("run_command");

  const workspaceRead =
    requestedCapabilities.workspaceRead && caps?.workspaceRead !== false && toolAllowsRead;
  const workspaceWrite =
    isImplementer &&
    requestedCapabilities.workspaceWrite &&
    caps?.workspaceWrite !== false &&
    toolAllowsWrite;
  const shell =
    isImplementer &&
    requestedCapabilities.shell === true &&
    caps?.shell !== false &&
    toolAllowsShell;
  // Custom agents never widen web, delegation, or MCP; intersect strictly with baseRole ceiling.
  const web = false;
  const delegate = false;

  const readToolCeiling = workspaceRead
    ? input.inheritedReadCeiling.filter((tool) => !declaredTools || declaredTools.has(tool))
    : [];

  const allowedWriteTools =
    workspaceWrite && declaredTools
      ? (["write_file", "edit_file"] as const).filter((tool) => declaredTools.has(tool))
      : undefined;

  const baseTurns = input.requestedMaxTurns ?? input.defaultMaxTurns;
  const maxTurns =
    definition.maxTurns !== undefined ? Math.min(baseTurns, definition.maxTurns) : baseTurns;

  return {
    role: effectiveRole,
    capabilities: {
      workspaceRead,
      workspaceWrite,
      shell,
      delegate,
      web,
      mcp: [],
    },
    readToolCeiling,
    ...(allowedWriteTools ? { allowedWriteTools } : {}),
    maxTurns,
    model: input.requestedModel ?? definition.model,
    effort: input.requestedEffort ?? definition.effort,
  };
}
