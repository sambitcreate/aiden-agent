// Tiered acceptance policy resolution, attestation parsing, and digest-only V2
// acceptance records (Track B, Slice B2).
//
// Electron-free so Electron main and headless `aiden serve` share identical
// parsing, D7 role-inferred defaults, monotonicity, and strict storage schemas.

import { createHash } from "node:crypto";
import {
  isSafeSubagentIdentifier,
  isSubagentAcceptanceStatus,
  subagentAcceptanceStatusProgresses,
  type SubagentAcceptanceStatus,
} from "../../../renderer/shared/subagent-runs.js";
import { hasExactKeys, isRecord } from "../../shared/guards.js";
import { snapshotExactPlainRecord } from "../../shared/plain-record.js";
import type { SubagentRole } from "./capability-profile.js";
import {
  SUBAGENT_SHELL_MODEL_COMMAND_CHARS,
  SUBAGENT_SHELL_RUNTIME_COMMAND_BYTES,
  SUBAGENT_SHELL_TIMEOUT_MS,
} from "./subagent-shell.js";
import {
  isSubagentOutputSchemaDigest,
  validateAndFreezeSubagentOutputSchema,
} from "./subagent-structured-output.js";

export const SUBAGENT_ACCEPTANCE_MODES = [
  "auto",
  "none",
  "attested",
  "checked",
  "verified",
] as const;
export type SubagentAcceptanceMode = (typeof SUBAGENT_ACCEPTANCE_MODES)[number];
export type SubagentAcceptanceResolvedMode = Exclude<SubagentAcceptanceMode, "auto">;

export const SUBAGENT_ACCEPTANCE_STRING_SHORTHANDS = [
  "auto",
  "none",
  "attested",
  "checked",
] as const;
export type SubagentAcceptanceStringShorthand =
  (typeof SUBAGENT_ACCEPTANCE_STRING_SHORTHANDS)[number];

export const SUBAGENT_ACCEPTANCE_COMMAND_MAX_CHARS = SUBAGENT_SHELL_MODEL_COMMAND_CHARS;
export const SUBAGENT_ACCEPTANCE_MIN_TIMEOUT_MS = 1_000;
export const SUBAGENT_ACCEPTANCE_MAX_TIMEOUT_MS = SUBAGENT_SHELL_TIMEOUT_MS;
export const SUBAGENT_ACCEPTANCE_DEFAULT_TIMEOUT_MS = 60_000;
export const MAX_SUBAGENT_ACCEPTANCE_RECORDS = 512;
export const MAX_SUBAGENT_ACCEPTANCE_BLOCKERS = 16;
export const MAX_SUBAGENT_ACCEPTANCE_BLOCKER_CHARS = 240;

export type SubagentStructuredOutputSource = "child_submit_result" | "host_gate";

export const SUBAGENT_ACCEPTANCE_REJECTION_CODES = [
  "attestation_missing",
  "attestation_rejected",
  "lsp_blockers",
  "verify_failed",
  "verify_timeout",
  "verify_cleanup_unconfirmed",
  "verify_approval_denied",
  "verify_output_invalid",
  "verify_unavailable",
  "review_rejected",
  "review_failed",
  "review_unavailable",
  "watchdog_blocked",
  "watchdog_unavailable",
  "cancelled",
] as const;
export type SubagentAcceptanceRejectionCode =
  (typeof SUBAGENT_ACCEPTANCE_REJECTION_CODES)[number];
const REJECTION_CODES = new Set<string>(SUBAGENT_ACCEPTANCE_REJECTION_CODES);

const SHA256_HEX = /^[a-f0-9]{64}$/u;
const RESOLVED_MODES = new Set<string>(["none", "attested", "checked", "verified"]);
const STRING_SHORTHANDS = new Set<string>(SUBAGENT_ACCEPTANCE_STRING_SHORTHANDS);
const ALL_MODES = new Set<string>(SUBAGENT_ACCEPTANCE_MODES);

export interface SubagentAcceptanceVerifySpec {
  readonly command: string;
  readonly output?: "json";
  readonly schema?: Readonly<Record<string, unknown>>;
  readonly schemaDigest?: string;
  readonly timeoutMs: number;
  readonly commandDigest: string;
}

export interface SubagentAcceptanceSpec {
  readonly mode: SubagentAcceptanceMode;
  readonly verify?: SubagentAcceptanceVerifySpec;
  readonly reviewRequired?: boolean;
  /** True when the caller explicitly passed `acceptance` or `gate` on the task. */
  readonly explicit: boolean;
}

export interface ResolvedSubagentAcceptancePolicy {
  readonly mode: SubagentAcceptanceResolvedMode;
  readonly verify?: SubagentAcceptanceVerifySpec;
  readonly reviewRequired: boolean;
  readonly explicitNone: boolean;
  /** True when explicitly requested by the task (rather than inferred by D7). */
  readonly explicit: boolean;
  readonly policyDigest: string;
}

/**
 * Digest-only private V2 acceptance record persisted in `subagent-runs-v2.json`.
 * Never stores raw commands, stdout, stderr, JSON schemas, or raw review findings.
 */
export interface SubagentAcceptanceRecordV2 {
  readonly version: 1;
  readonly runId: string;
  readonly chatId: string;
  readonly workspaceId: string;
  readonly mode: SubagentAcceptanceResolvedMode;
  readonly reviewRequired: boolean;
  readonly status: SubagentAcceptanceStatus;
  readonly policyDigest: string;
  readonly updatedAt: number;
  readonly verifyCommandDigest?: string;
  readonly verifySchemaDigest?: string;
  readonly verifyEffectId?: string;
  readonly verifyExitCode?: number;
  readonly reviewerRunId?: string;
  readonly reviewerVerdict?: "approve" | "reject";
  readonly blockerCount?: number;
  readonly rejectionCode?: SubagentAcceptanceRejectionCode;
}

export interface SubagentAcceptanceAttestation {
  readonly present: boolean;
  readonly status?: "passed" | "failed" | "blocked";
  readonly detail?: string;
}

export interface SubagentAcceptanceReviewerVerdict {
  readonly verdict: "approve" | "reject";
  readonly blockers: readonly string[];
  readonly summary: string;
}

function sha256Hex(domain: string, ...fields: readonly string[]): string {
  const hash = createHash("sha256").update(`${domain}\0`, "utf8");
  for (const field of fields) {
    const bytes = Buffer.from(field, "utf8");
    const length = Buffer.allocUnsafe(4);
    length.writeUInt32BE(bytes.length);
    hash.update(length).update(bytes);
  }
  return hash.digest("hex");
}

export function isSubagentAcceptanceDigest(value: unknown): value is string {
  return typeof value === "string" && SHA256_HEX.test(value);
}

export function validateSubagentAcceptanceCommand(
  raw: unknown,
  fieldLabel: string,
): string {
  if (typeof raw !== "string") {
    throw new Error(`${fieldLabel} must be a non-empty string command.`);
  }
  const bytes = Buffer.from(raw, "utf8");
  const forbidden = [...raw].some((character) => {
    const point = character.codePointAt(0) ?? 0;
    return (
      point === 0 ||
      point === 0x0d ||
      point === 0x1b ||
      (point < 0x20 && point !== 0x09 && point !== 0x0a) ||
      (point >= 0x7f && point <= 0x9f) ||
      point === 0x2028 ||
      point === 0x2029 ||
      (point >= 0x202a && point <= 0x202e) ||
      (point >= 0x2066 && point <= 0x2069)
    );
  });
  if (
    raw.trim().length === 0 ||
    raw.length > SUBAGENT_ACCEPTANCE_COMMAND_MAX_CHARS ||
    bytes.length > SUBAGENT_SHELL_RUNTIME_COMMAND_BYTES ||
    bytes.toString("utf8") !== raw ||
    forbidden
  ) {
    throw new Error(
      `${fieldLabel} is invalid, contains forbidden control/bidi characters, or exceeds the ${SUBAGENT_ACCEPTANCE_COMMAND_MAX_CHARS.toLocaleString("en-US")}-character bound.`,
    );
  }
  return raw;
}

function parseVerifySpec(
  raw: unknown,
  fieldLabel: string,
): SubagentAcceptanceVerifySpec {
  if (typeof raw === "string") {
    const command = validateSubagentAcceptanceCommand(raw, fieldLabel);
    return Object.freeze({
      command,
      timeoutMs: SUBAGENT_ACCEPTANCE_DEFAULT_TIMEOUT_MS,
      commandDigest: sha256Hex("aiden-subagent-acceptance-command-v1", command),
    });
  }
  const record = snapshotExactPlainRecord(
    raw,
    ["command"],
    ["output", "schema", "timeoutMs"],
  );
  if (!record) {
    throw new Error(
      `${fieldLabel} must be a command string or plain object with keys command and optional output, schema, timeoutMs.`,
    );
  }
  const command = validateSubagentAcceptanceCommand(record.command, `${fieldLabel}.command`);
  let output: "json" | undefined;
  if (record.output !== undefined) {
    if (record.output !== "json") {
      throw new Error(`${fieldLabel}.output must be "json" when provided.`);
    }
    output = "json";
  }
  let schema: Readonly<Record<string, unknown>> | undefined;
  let schemaDigest: string | undefined;
  if (record.schema !== undefined) {
    if (output !== "json") {
      throw new Error(`${fieldLabel}.schema requires output: "json".`);
    }
    const validated = validateAndFreezeSubagentOutputSchema(record.schema);
    schema = validated.schema;
    schemaDigest = validated.digest;
  }
  let timeoutMs = SUBAGENT_ACCEPTANCE_DEFAULT_TIMEOUT_MS;
  if (record.timeoutMs !== undefined) {
    if (
      typeof record.timeoutMs !== "number" ||
      !Number.isSafeInteger(record.timeoutMs) ||
      record.timeoutMs < SUBAGENT_ACCEPTANCE_MIN_TIMEOUT_MS ||
      record.timeoutMs > SUBAGENT_ACCEPTANCE_MAX_TIMEOUT_MS
    ) {
      throw new Error(
        `${fieldLabel}.timeoutMs must be an integer between ${SUBAGENT_ACCEPTANCE_MIN_TIMEOUT_MS} and ${SUBAGENT_ACCEPTANCE_MAX_TIMEOUT_MS}.`,
      );
    }
    timeoutMs = record.timeoutMs;
  }
  return Object.freeze({
    command,
    ...(output === undefined ? {} : { output }),
    ...(schema === undefined ? {} : { schema }),
    ...(schemaDigest === undefined ? {} : { schemaDigest }),
    timeoutMs,
    commandDigest: sha256Hex("aiden-subagent-acceptance-command-v1", command),
  });
}

/**
 * Parses and deep-freezes per-task `acceptance` / `gate` options.
 * Fails closed when disabled, when both `acceptance` and `gate` are provided,
 * when contradictory fields are combined, or on hostile/non-plain inputs.
 */
export function parseSubagentAcceptanceInput(
  rawAcceptance: unknown,
  rawGate: unknown,
  options: { readonly allowAcceptanceGates: boolean },
): SubagentAcceptanceSpec | undefined {
  if (rawAcceptance === undefined && rawGate === undefined) {
    return undefined;
  }
  if (!options.allowAcceptanceGates) {
    throw new Error(
      "Subagent acceptance gates (`acceptance` / `gate`) are unavailable for this run.",
    );
  }
  if (rawAcceptance !== undefined && rawGate !== undefined) {
    throw new Error(
      "Specify either `acceptance` or `gate` on a subagent task, never both.",
    );
  }
  if (rawGate !== undefined) {
    const verify = parseVerifySpec(rawGate, "gate");
    return Object.freeze({
      mode: "verified",
      verify,
      explicit: true,
    });
  }
  if (typeof rawAcceptance === "string") {
    if (!STRING_SHORTHANDS.has(rawAcceptance)) {
      throw new Error(
        'acceptance string must be one of "auto", "none", "attested", or "checked" (use an object with `verify` or `gate` for "verified").',
      );
    }
    return Object.freeze({
      mode: rawAcceptance as SubagentAcceptanceStringShorthand,
      explicit: true,
    });
  }
  const record = snapshotExactPlainRecord(
    rawAcceptance,
    [],
    ["mode", "verify", "reviewRequired"],
  );
  if (!record || Object.keys(record).length === 0) {
    throw new Error(
      "acceptance must be a string mode or a non-empty plain object with optional mode, verify, reviewRequired.",
    );
  }
  if (
    record.mode !== undefined &&
    (typeof record.mode !== "string" || !ALL_MODES.has(record.mode))
  ) {
    throw new Error(
      'acceptance.mode must be one of "auto", "none", "attested", "checked", or "verified".',
    );
  }
  if (
    record.reviewRequired !== undefined &&
    typeof record.reviewRequired !== "boolean"
  ) {
    throw new Error("acceptance.reviewRequired must be a boolean.");
  }
  const verify =
    record.verify === undefined
      ? undefined
      : parseVerifySpec(record.verify, "acceptance.verify");
  const reviewRequired = record.reviewRequired as boolean | undefined;
  let mode = (record.mode as SubagentAcceptanceMode | undefined) ?? (verify ? "verified" : "auto");
  if (mode === "auto" && verify) {
    mode = "verified";
  }
  if (mode === "none") {
    if (verify !== undefined || reviewRequired === true) {
      throw new Error(
        'acceptance.mode "none" cannot be combined with `verify` or `reviewRequired: true`.',
      );
    }
  } else if (mode === "verified") {
    if (!verify) {
      throw new Error('acceptance.mode "verified" requires a `verify` command.');
    }
  } else if (verify !== undefined) {
    throw new Error(
      `acceptance.mode "${mode}" cannot be combined with a verify command; use mode "verified" or omit mode.`,
    );
  }
  return Object.freeze({
    mode,
    ...(verify === undefined ? {} : { verify }),
    ...(reviewRequired === undefined ? {} : { reviewRequired }),
    explicit: true,
  });
}

export function computeSubagentAcceptancePolicyDigest(input: {
  readonly mode: SubagentAcceptanceResolvedMode;
  readonly reviewRequired: boolean;
  readonly verify?: SubagentAcceptanceVerifySpec;
}): string {
  return sha256Hex(
    "aiden-subagent-acceptance-policy-v1",
    input.mode,
    input.reviewRequired ? "review=1" : "review=0",
    input.verify?.commandDigest ?? "",
    input.verify?.output ?? "",
    input.verify?.schemaDigest ?? "",
    input.verify ? String(input.verify.timeoutMs) : "",
  );
}

/**
 * Resolves the effective acceptance policy for one subagent task using D7
 * strict `pi-subagents` role-inferred defaults:
 * - Read-only roles (`scout`, `planner`, `reviewer`) without `verify`: `"none"`.
 * - Foreground writers (`implementer` / `workspaceWrite` / `shell`): `"checked"`.
 * - Background writers (`implementer` / `workspaceWrite` / `shell`): `"checked"`
 *   + `reviewRequired: true` automatically unless `acceptance: "none"` (or
 *   explicit `reviewRequired: false`) is passed.
 */
export function resolveSubagentAcceptancePolicy(input: {
  readonly role: SubagentRole;
  readonly execution: "foreground" | "background";
  readonly capabilities: {
    readonly workspaceWrite?: boolean;
    readonly shell?: boolean;
  };
  readonly spec?: SubagentAcceptanceSpec;
  readonly enabled: boolean;
}): ResolvedSubagentAcceptancePolicy {
  if (!input.enabled) {
    return Object.freeze({
      mode: "none",
      reviewRequired: false,
      explicitNone: true,
      explicit: false,
      policyDigest: computeSubagentAcceptancePolicyDigest({
        mode: "none",
        reviewRequired: false,
      }),
    });
  }

  const spec = input.spec;
  if (spec?.mode === "none") {
    return Object.freeze({
      mode: "none",
      reviewRequired: false,
      explicitNone: true,
      explicit: true,
      policyDigest: computeSubagentAcceptancePolicyDigest({
        mode: "none",
        reviewRequired: false,
      }),
    });
  }

  const isWriter =
    input.role === "implementer" ||
    input.capabilities.workspaceWrite === true ||
    input.capabilities.shell === true;
  const isBackgroundWriter = isWriter && input.execution === "background";

  let mode: SubagentAcceptanceResolvedMode;
  if (!spec || spec.mode === "auto") {
    if (spec?.verify) {
      mode = "verified";
    } else if (isWriter) {
      mode = "checked";
    } else {
      mode = "none";
    }
  } else {
    mode = spec.mode;
  }

  const reviewRequired =
    spec?.reviewRequired !== undefined ? spec.reviewRequired : isBackgroundWriter;

  return Object.freeze({
    mode,
    ...(spec?.verify === undefined ? {} : { verify: spec.verify }),
    reviewRequired,
    explicitNone: false,
    explicit: spec?.explicit === true,
    policyDigest: computeSubagentAcceptancePolicyDigest({
      mode,
      reviewRequired,
      verify: spec?.verify,
    }),
  });
}

/**
 * Parses a child's structured `ACCEPTANCE` attestation line/block from its
 * final summary. Recognizes lines such as:
 * - `ACCEPTANCE: passed` / `ACCEPTANCE: verified — tests green`
 * - `ACCEPTANCE: failed — missing migration` / `ACCEPTANCE: blocked — ...`
 * - `## Acceptance` followed by `status: passed|failed|blocked`
 */
export function parseSubagentAcceptanceAttestation(
  summary: string,
): SubagentAcceptanceAttestation {
  if (!summary || summary.trim().length === 0) {
    return { present: false };
  }
  const lines = summary.split(/\r?\n/u);
  let lastMatch: SubagentAcceptanceAttestation | undefined;
  let inAcceptanceHeading = false;

  const parseStatusWord = (rawWord: string): "passed" | "failed" | "blocked" | undefined => {
    const normalized = rawWord.trim().toLowerCase();
    if (
      normalized === "pass" ||
      normalized === "passed" ||
      normalized === "ok" ||
      normalized === "verified" ||
      normalized === "completed" ||
      normalized === "accepted"
    ) {
      return "passed";
    }
    if (normalized === "blocked") return "blocked";
    if (normalized === "fail" || normalized === "failed" || normalized === "rejected") {
      return "failed";
    }
    return undefined;
  };

  for (const rawLine of lines) {
    const line = rawLine.trim();
    if (!line) continue;
    const inline = line.match(
      /^(?:[-*]\s+)?(?:\*\*|__)?ACCEPTANCE(?:\*\*|__)?\s*[:=]\s*(?:\*\*|__)?([A-Za-z]+)(?:\*\*|__)?(?:\s*[-—:]\s*(.+))?$/iu,
    );
    if (inline) {
      const parsed = parseStatusWord(inline[1]!);
      if (parsed) {
        lastMatch = {
          present: true,
          status: parsed,
          ...(inline[2]?.trim() ? { detail: inline[2].trim().slice(0, 240) } : {}),
        };
      }
      inAcceptanceHeading = false;
      continue;
    }
    if (/^#{1,4}\s+ACCEPTANCE\b/iu.test(line) || /^(?:\*\*|__)?ACCEPTANCE(?:\*\*|__)?\s*:?\s*$/iu.test(line)) {
      inAcceptanceHeading = true;
      continue;
    }
    if (/^#{1,4}\s+/u.test(line)) {
      inAcceptanceHeading = false;
      continue;
    }
    if (inAcceptanceHeading) {
      const statusLine = line.match(
        /^(?:[-*]\s+)?(?:\*\*|__)?status(?:\*\*|__)?\s*[:=]\s*(?:\*\*|__)?([A-Za-z]+)(?:\*\*|__)?(?:\s*[-—:]\s*(.+))?$/iu,
      );
      if (statusLine) {
        const parsed = parseStatusWord(statusLine[1]!);
        if (parsed) {
          lastMatch = {
            present: true,
            status: parsed,
            ...(statusLine[2]?.trim() ? { detail: statusLine[2].trim().slice(0, 240) } : {}),
          };
        }
      }
    }
  }
  return lastMatch ?? { present: false };
}

/** Frozen ReDoS-safe `outputSchema` enforced on independent acceptance reviewers. */
export const ACCEPTANCE_REVIEWER_OUTPUT_SCHEMA = validateAndFreezeSubagentOutputSchema({
  type: "object",
  properties: {
    verdict: {
      type: "string",
      enum: ["approve", "reject"],
    },
    blockers: {
      type: "array",
      items: {
        type: "string",
        minLength: 1,
        maxLength: MAX_SUBAGENT_ACCEPTANCE_BLOCKER_CHARS,
      },
      maxItems: MAX_SUBAGENT_ACCEPTANCE_BLOCKERS,
    },
    summary: {
      type: "string",
      minLength: 1,
      maxLength: 2_000,
    },
  },
  required: ["verdict", "blockers", "summary"],
  additionalProperties: false,
}).schema;

export function parseAcceptanceReviewerVerdict(
  value: unknown,
): SubagentAcceptanceReviewerVerdict | undefined {
  if (
    !isRecord(value) ||
    !hasExactKeys(value, ["verdict", "blockers", "summary"]) ||
    (value.verdict !== "approve" && value.verdict !== "reject") ||
    !Array.isArray(value.blockers) ||
    value.blockers.length > MAX_SUBAGENT_ACCEPTANCE_BLOCKERS ||
    typeof value.summary !== "string" ||
    value.summary.trim().length === 0 ||
    value.summary.length > 2_000
  ) {
    return undefined;
  }
  const blockers: string[] = [];
  for (const item of value.blockers) {
    if (
      typeof item !== "string" ||
      item.trim().length === 0 ||
      item.length > MAX_SUBAGENT_ACCEPTANCE_BLOCKER_CHARS
    ) {
      return undefined;
    }
    blockers.push(item.trim());
  }
  return {
    verdict: value.verdict,
    blockers,
    summary: value.summary.trim(),
  };
}

function finiteTimestamp(value: unknown): value is number {
  return typeof value === "number" && Number.isFinite(value) && value >= 0;
}

function nonNegativeInteger(value: unknown): value is number {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0;
}

export function parseSubagentAcceptanceRecordV2(
  value: unknown,
): SubagentAcceptanceRecordV2 | undefined {
  if (
    !isRecord(value) ||
    !hasExactKeys(
      value,
      [
        "version",
        "runId",
        "chatId",
        "workspaceId",
        "mode",
        "reviewRequired",
        "status",
        "policyDigest",
        "updatedAt",
      ],
      [
        "verifyCommandDigest",
        "verifySchemaDigest",
        "verifyEffectId",
        "verifyExitCode",
        "reviewerRunId",
        "reviewerVerdict",
        "blockerCount",
        "rejectionCode",
      ],
    ) ||
    value.version !== 1 ||
    !isSafeSubagentIdentifier(value.runId) ||
    !isSafeSubagentIdentifier(value.chatId) ||
    !isSafeSubagentIdentifier(value.workspaceId) ||
    typeof value.mode !== "string" ||
    !RESOLVED_MODES.has(value.mode) ||
    typeof value.reviewRequired !== "boolean" ||
    !isSubagentAcceptanceStatus(value.status) ||
    !isSubagentAcceptanceDigest(value.policyDigest) ||
    !finiteTimestamp(value.updatedAt) ||
    (value.verifyCommandDigest !== undefined &&
      !isSubagentAcceptanceDigest(value.verifyCommandDigest)) ||
    (value.verifySchemaDigest !== undefined &&
      !isSubagentOutputSchemaDigest(value.verifySchemaDigest)) ||
    (value.verifyEffectId !== undefined && !isSafeSubagentIdentifier(value.verifyEffectId)) ||
    (value.verifyExitCode !== undefined &&
      (!nonNegativeInteger(value.verifyExitCode) || value.verifyExitCode > 65_535)) ||
    (value.reviewerRunId !== undefined &&
      (!isSafeSubagentIdentifier(value.reviewerRunId) ||
        value.reviewerRunId === value.runId)) ||
    (value.reviewerVerdict !== undefined &&
      value.reviewerVerdict !== "approve" &&
      value.reviewerVerdict !== "reject") ||
    (value.blockerCount !== undefined &&
      (!nonNegativeInteger(value.blockerCount) ||
        value.blockerCount > MAX_SUBAGENT_ACCEPTANCE_BLOCKERS)) ||
    (value.rejectionCode !== undefined &&
      (typeof value.rejectionCode !== "string" || !REJECTION_CODES.has(value.rejectionCode))) ||
    (value.status === "accepted" && value.rejectionCode !== undefined)
  ) {
    return undefined;
  }
  return {
    version: 1,
    runId: value.runId,
    chatId: value.chatId,
    workspaceId: value.workspaceId,
    mode: value.mode as SubagentAcceptanceResolvedMode,
    reviewRequired: value.reviewRequired,
    status: value.status,
    policyDigest: value.policyDigest,
    updatedAt: value.updatedAt,
    ...(value.verifyCommandDigest === undefined
      ? {}
      : { verifyCommandDigest: value.verifyCommandDigest }),
    ...(value.verifySchemaDigest === undefined
      ? {}
      : { verifySchemaDigest: value.verifySchemaDigest }),
    ...(value.verifyEffectId === undefined ? {} : { verifyEffectId: value.verifyEffectId }),
    ...(value.verifyExitCode === undefined ? {} : { verifyExitCode: value.verifyExitCode }),
    ...(value.reviewerRunId === undefined ? {} : { reviewerRunId: value.reviewerRunId }),
    ...(value.reviewerVerdict === undefined
      ? {}
      : { reviewerVerdict: value.reviewerVerdict }),
    ...(value.blockerCount === undefined ? {} : { blockerCount: value.blockerCount }),
    ...(value.rejectionCode === undefined
      ? {}
      : { rejectionCode: value.rejectionCode as SubagentAcceptanceRejectionCode }),
  };
}

export function subagentAcceptanceRecordIsMonotonic(
  current: SubagentAcceptanceRecordV2,
  next: SubagentAcceptanceRecordV2,
): boolean {
  return (
    current.version === next.version &&
    current.runId === next.runId &&
    current.chatId === next.chatId &&
    current.workspaceId === next.workspaceId &&
    current.mode === next.mode &&
    current.reviewRequired === next.reviewRequired &&
    current.policyDigest === next.policyDigest &&
    next.updatedAt >= current.updatedAt &&
    subagentAcceptanceStatusProgresses(current.status, next.status)
  );
}
