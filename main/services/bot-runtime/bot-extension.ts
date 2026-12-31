import { BOT_CHAT_ENDING_REQUEST_PREFIX } from "../../../renderer/shared/bot-workspace-chats.js";
import { mcpAppCaptureToken } from "../mcp-apps-ledger.js";
import { botMessageTurnOf, isBotMessageRequestId } from "../../../renderer/shared/bot-messages.js";
import { homedir } from "node:os";
import {
  commandReadingForCall,
  type CommandReading,
} from "../../../renderer/shared/command-reading.js";
import {
  BOT_MESSAGE_INPUT_KIND,
  BOT_PERSON_INPUT_KIND,
  BOT_ROUTINE_INPUT_KIND,
  type BotMessageInputMetadata,
} from "./bot-input-entry.js";
import { ownerRequestOf, type BotRunInputForJudge } from "./bot-owner-request.js";
import { botExecutionScope } from "./bot-execution.js";
import { botTurnOf } from "./bot-tool-policy.js";
import {
  formatReplyLanguageReminder,
  sanitizeReplyLanguageSample,
  selectReplyLanguageSample,
} from "../bot-memory/compaction.js";
import { memoryProvenance } from "../bot-memory/review.js";
// The `aiden-bot` Pi Durable extension: everything a Bot turn needs from
// Aiden, installed in a Bot harness's registry before anything can run.
//
// - System prompt: the Bot's sections in the order base, persona (the soul),
//   authority, connection guidance, then memory, rendered verbatim (Aiden
//   already escapes and tags their content). Sections are built after the
//   tools, so the base prompt and MCP guidance describe exactly the tools
//   offered. Memory renders before every request from the memory service's
//   frozen snapshot and goes last, because it changes most often.
// - Tools: Aiden tools adapted by `tool-adapter.ts`, rebuilt from the current
//   inventory on every `refresh()` (each submit and Resume). MCP tools are
//   never replay-safe; the caller declares replay for the rest.
// - Policy: `beforeTool` re-checks the Bot's current policy at every call and
//   blocks a disallowed tool without running it.
// - Codemode: when the Bot has connection, file, shell or lookup tools, Pi
//   Durable's `codemode` tool lets the model script them (batch calls, filter
//   results). Each call a script makes is a durable nested tool call: it passes
//   the same `beforeTool` ingress, policy and approval checks as a direct call,
//   and its approval wait survives a restart like a direct one. A call a rule
//   hands to the person is refused, so the model makes it directly and the
//   person gets the card. Scripts never reach cards, the Bot's own computer or
//   browser, routines or subagents (those tools are `callers: ["model"]`).
// - Ingress: preparation installs the attended set because admission can race.
//   Each request and each
//   call reads which inputs its run serves (`pi.live.run`, durable, so a
//   queued or restarted input keeps its own sender) and withholds what those
//   inputs may not use (routine turns get no question card), so a
//   turn never inherits the tools of whoever sent last.
// - Images: a model without image input gets text references in place of the
//   person's images, for that request only (see `bot-images.ts`).
// - Approvals: an approval-gated call asks through `requestApproval` with a
//   `waitId` persisted in the tool task's memo, so a restart re-asks the same
//   approval instead of minting a new one.
// - Rule hand-offs (plan §4.4): when the Bot's rules hand a call to the person,
//   the call never runs. A hand-off card opens under the same memo's `waitId`
//   (kind "handoff"); the answer is kept in its own memo and applied exactly
//   once, even across a crash: the transcript row (`recordHandoff`) and the
//   block text the model reads.
// - Authority: the first request after the harness opens re-admits the Bot and
//   fails closed (no provider request) when its access changed.
// - Memory: a final answer notifies the background review (`afterReply`)
//   without waiting for it; a compaction asks `beforeCompact` first, which
//   flushes memory and may supply a steered summary. `memoryOffered` gates
//   the flush by the current run; the compacted conversation is handed over
//   too, so the flush also reads each historical entry's own ingress.
// - Hooks (docs/hooks.md, `hooks` dep): the person's
//   global and Bot hooks run in the Bot's folder. PreToolUse runs only after
//   the Bot's rules allow a call, so a hook can block it or ask for approval
//   but never loosen a rule; on an unattended turn an ask blocks. PostToolUse
//   adds its context after the result, Stop may continue the run (capped),
//   PreCompact observes and SessionStart opens each process's first request.
//   Every hook's answer is kept in the task's memo, so a durable replay never
//   runs the hook again.

import type { BotApprovalRuleTarget } from "../../../renderer/shared/tool-approval-scope.js";
import type { BrowserApprovalTarget } from "../browser/approval.js";
import type { BotPlanPermit, BotPlans } from "../bot-plans/plans.js";
import type { BotApprovalDecision } from "./bot-approval-tallies.js";
export type { BotApprovalAnswer, BotApprovalDecision } from "./bot-approval-tallies.js";
import { botApprovalRuleKey } from "../../../renderer/shared/tool-approval-scope.js";
import { createHash, randomUUID } from "node:crypto";
import type { Context } from "@earendil-works/chord/context";
import type { JsonValue } from "@earendil-works/chord/json";
import { BACKGROUND_CONTEXT } from "@earendil-works/chord/context";
import type { AssistantMessage, Message, SystemMessage } from "@earendil-works/pi-ai";
import { botMemorySectionRemovedFrom } from "../bot-memory/prompt.js";
import type { AgentTool } from "@earendil-works/pi-agent-core";
import { CodemodeSandbox, type CodemodeSandboxBase } from "@earendil-works/pi-codemode";
import { createCodemodeExtension } from "@earendil-works/pi-durable/codemode";
import {
  CompactionTask,
  createRegistry,
  type Conversation,
  defineExtension,
  GenerationTask,
  hook,
  LiveDoc,
  section,
  ToolTask,
  type CompactionHooks,
  type ConversationId,
  type DocumentReader,
  type EntryRecord,
  type Extension,
  type Harness,
  type HookApi,
  type Registry,
  type ToolHookCall,
  type ToolExecutionApi,
  type ToolExecutionResult,
} from "@earendil-works/pi-durable";
import type { BotDefinition } from "../../../renderer/shared/bots.js";
import type {
  BotHandoffAnswer,
  BotHandoffOutcome,
  BotHandoffResultDetails,
  BotHandoffRule,
} from "../../../renderer/shared/bot-handoffs.js";
import {
  handoffSkippedText,
  ruleHandoffDoneBlock,
  ruleUnattendedBlock,
} from "./bot-handoff-text.js";
import { withImageReferences } from "./bot-images.js";
import { trimScreenshots } from "../screenshot-trimming.js";
import { withheldUntilDisclosed } from "./bot-tool-disclosure.js";
import {
  LOAD_TOOLS_TOOL_NAME,
  ON_DEMAND_TOOL_NAMES,
  createOnDemandTools,
  withheldUntilLoaded,
} from "../on-demand-tools.js";
import {
  adaptAidenTool,
  type BotToolCall,
  type DurableTool,
  type ToolReplay,
} from "./tool-adapter.js";
import { isPiCodemodeCallable } from "../pi-runtime-tool.js";
import {
  MAX_STOP_HOOK_CONTINUATIONS,
  botHooksWithoutFolder,
  botSurfaceHooks,
  hookAskText,
  hookBlockText,
  hookContextText,
  hookNoticeLines,
  hookPostToolAdditions,
  hookStopContinuation,
  hookToolPayload,
  type SurfaceHooks,
} from "../agent-surface-hooks.js";
import { toolCallIdempotencyKey } from "../hooks/hook-config.js";
import type { HookDispatcher } from "../hooks/hook-types.js";

export const BOT_EXTENSION_NAME = "aiden-bot";
/** Section keys, in render order. */
export const BOT_SECTION_KEYS = [
  "aiden-base",
  "aiden-persona",
  "aiden-authority",
  "aiden-guidance",
  "aiden-memory",
] as const;
const MEMORY_SECTION_KEY = "aiden-memory" satisfies (typeof BOT_SECTION_KEYS)[number];
/** The tool whose offer decides how the memory section reads. */
const MEMORY_TOOL_NAME = "bot_memory";
/** Inputs whose `promptTail` this process keeps (see `withPromptTail`). */
const MAX_PROMPT_TAILS = 256;
const APPROVAL_MEMO = "aiden.approval";
export const BOT_EXECUTION_ID_MEMO = "aiden.execution.id";
const EXECUTION_ID_MEMO = BOT_EXECUTION_ID_MEMO;
const PLAN_EXECUTION_MEMO = "aiden.execution.plan";
const NESTED_EXECUTION_MEMO = "aiden.execution.nested";
const INPUT_IDENTITY_ENTRY = "aiden.bot-input-identity";
/** The person's answer to a rule hand-off, kept until the call's block is recorded. */
const HANDOFF_ANSWER_MEMO = "aiden.handoff.answer";
/** A PreToolUse hook's answer for this call, so a replay never asks the hook again. */
const PRE_TOOL_HOOK_MEMO = "aiden.hook.pre";
/** The wait a hook's ask opened for this call. */
const HOOK_ASK_MEMO = "aiden.hook.ask";
/** The person allowed this call on a hook's card. */
const HOOK_ASK_ALLOWED_MEMO = "aiden.hook.ask.allowed";
/** A PostToolUse hook's additions for this call. */
const POST_TOOL_HOOK_MEMO = "aiden.hook.post";
/** A Stop hook's continuation (or none) for this generation. */
const STOP_HOOK_MEMO = "aiden.hook.stop";
/** Runs whose Stop continuations are counted at once; older counts are dropped. */
const MAX_COUNTED_STOP_RUNS = 64;
export const BOT_CODEMODE_TOOL_NAME = "codemode";
/** Lookups a script may call besides workspace, connection and codemode-marked tools. */
const BOT_SCRIPT_LOOKUPS: ReadonlySet<string> = new Set(["web_search", "bot_recall"]);
/** Bot script lookups stay declared directly so codemode's inline tool docs match direct declarations. */
const BOT_ON_DEMAND_TOOL_NAMES: ReadonlySet<string> = new Set(
  [...ON_DEMAND_TOOL_NAMES].filter((name) => !BOT_SCRIPT_LOOKUPS.has(name)),
);
/** VM heap per script; the worker shares the app's process. */
const BOT_SCRIPT_MEMORY_BYTES = 64 * 1024 * 1024;
/** Estimated tokens of tool declarations the `codemode` section lists; the tools are declared directly too. */
const BOT_SCRIPT_INLINE_BUDGET = 1_000;

/** Whether a Bot script may call this tool. Cards, computers, browsers, routines and subagents are direct only. */
function scriptCallable(entry: BotToolEntry): boolean {
  if (entry.tool.name === BOT_CODEMODE_TOOL_NAME) return false;
  return (
    entry.mcp === true ||
    isPiCodemodeCallable(entry.tool) ||
    BOT_SCRIPT_LOOKUPS.has(entry.tool.name)
  );
}

/** A rule hand-off can't open from inside a script: the model makes the call itself. */
export function scriptHandoffBlock(toolName: string): string {
  return `A rule hands ${toolName} to the person. Call ${toolName} directly, not from codemode, so they get the card.`;
}

/** Private authorization evidence. Never projected into renderer/Remote prompts. */
export interface BotApprovalRequirements {
  target: BotApprovalRuleTarget;
  requirementsFingerprint: string;
  consentRevision: string;
  authorizationFingerprint: string;
  matchedRuleId?: string;
}

export interface BotApprovalEvidence {
  requirementsFingerprint: string;
  authorizationFingerprint: string;
}
export interface BotAllowListRelease {
  target: BotApprovalRuleTarget;
  ruleId: string;
  consentRevision: string;
}
/** Original prompt evidence is captured before waiting. Task 5 must compare its
 * consentRevision atomically at first publication; current-book reads cannot replace it. */
export interface BotApprovalSettlementInput {
  botId: string;
  /** Host-owned turn routing. Bot-message replies cannot deliver the nudge to the person. */
  hintEligible?: boolean;
  remember: NonNullable<BotApprovalRequirement["remember"]>;
  requirements?: BotApprovalRequirements;
  decision: BotApprovalDecision;
}
/** Ephemeral main-only guard. Invoke only for first publication, after exact
 * prior-operation replay lookup and inside its atomic update. Never retain it
 * or invoke it after publication has intentionally changed consentRevision. */
export interface BotApprovalSettlementContext {
  validatePublication?(): Promise<void>;
}
export interface BotApprovalSettlement {
  hint?: string;
  publication?: BotAllowListRelease;
}
/** A page of a conversation's entries, oldest first, from `minEntryId` (inclusive) on. */
export type ContextEntryScan = (
  minEntryId: number | undefined,
  cursor: unknown,
) => Promise<{
  items: readonly { id: unknown; model?: readonly { role: string; toolName?: unknown }[] }[];
  next?: unknown;
}>;

/**
 * Every tool result name a conversation holds, continuing from `known` (the
 * last entry an earlier scan read, and the names up to it) when that entry is
 * still there. A mark whose own entry is gone (the conversation was cleared,
 * reset or replaced under the same id) is dropped and the scan starts over.
 */
export async function scanContextToolNames(
  scan: ContextEntryScan,
  known?: { through: number; names: readonly string[] },
): Promise<{ through: number | undefined; names: string[] }> {
  const from = async (mark: typeof known) => {
    const names = new Set(mark?.names);
    let through = mark?.through;
    let cursor: unknown;
    let first = true;
    do {
      const page = await scan(mark?.through, cursor);
      // The mark's own entry comes back first, or the mark is stale.
      if (first && mark !== undefined && Number(page.items[0]?.id) !== mark.through)
        return undefined;
      first = false;
      for (const entry of page.items) {
        if (mark !== undefined && Number(entry.id) <= mark.through) continue;
        for (const message of entry.model ?? []) {
          if (message.role === "toolResult" && typeof message.toolName === "string")
            names.add(message.toolName);
        }
        through = Number(entry.id);
      }
      cursor = page.next;
    } while (cursor !== undefined);
    return { through, names: [...names] };
  };
  return (known === undefined ? undefined : await from(known)) ?? (await from(undefined))!;
}

/** Conversations whose scanned tool names `contextToolNames` keeps. */
const CONTEXT_TOOL_NAMES_KEPT = 64;

export interface BotApprovalRequirement {
  evidence?: BotApprovalEvidence;
  allowFromList?(grant: BotAllowListRelease): Promise<void>;
  /** Fresh ordinary policy only, never C coverage or D usage. */
  revalidate?(): Promise<BotApprovalRequirement | undefined>;
  remember?: { target: BotApprovalRuleTarget; title: string; offer?: { count: number } };
  requirements?: BotApprovalRequirements;
  summary: string;
  /**
   * Runs after the person allows, before the tool executes (for example to
   * bind a Computer Use grant to this call). A throw blocks the call.
   */
  onAllow?(): void | Promise<void>;
  /** The rule that made (or also covers) this ask. */
  rule?: BotHandoffRule;
  /** In Ask, Auto would hand this call to the judge rather than a card. */
  autoWouldJudge?: true;
  /**
   * The person's Settings → Approvals → Advanced lets this routine run go ahead: no card,
   * `onAllow` still runs before the tool.
   */
  preapproved?: true;
  /** Main-only reservation, held only for this invocation. Never memoize the permit. */
  planPermit?: BotPlanPermit;
  planOperation?(args: unknown): string | undefined;
  /** A rule edit during onAllow requires an ordinary fresh decision. */
  planRulesCurrent?(): Promise<boolean>;
}

/** A rule handed this call to the person: the call never runs. */
export interface BotRuleHandoff {
  rule: BotHandoffRule;
  /** What the call was about to do, for the block text ("The person did this themselves: …"). */
  summary: string;
  /** The card’s title after "Needs you: ". */
  action: string;
  why: string;
  /** The page where the person can do it (the Bot browser's tab): the card's Open. */
  open?: { url: string };
  browserTarget?: Readonly<BrowserApprovalTarget>;
}

export type BotPolicyDecision =
  | { allowed: true; approval?: BotApprovalRequirement; handoff?: undefined }
  | { allowed: true; handoff: BotRuleHandoff; approval?: undefined }
  | { allowed: false; reason: string };

export interface BotRuleHandoffRequest {
  botId: string;
  /** Stable across restarts for the same tool call. */
  waitId: string;
  toolCallId: string;
  toolName: string;
  action: string;
  why: string;
  rule: BotHandoffRule;
  /** The page where the person can do it: the card's Open. */
  open?: { url: string };
  browserTarget?: Readonly<BrowserApprovalTarget>;
  /** Aborted when the turn is stopped; the card is withdrawn. */
  signal: AbortSignal | undefined;
}

/** A settled rule hand-off, for the transcript. `toolCallId` and `rule` are always set. */
export type BotRuleHandoffRecord = { botId: string } & BotHandoffResultDetails & {
    toolCallId: string;
    rule: BotHandoffRule;
  };

/**
 * Where a rule hand-off's row goes: the conversation of the call it stopped,
 * read and written through the harness that runs that call. It never goes
 * through the Bot's harness host: a pause, quit or delete holds the host's
 * lock for the Bot while it waits for this very call to end, so a write that
 * waited on that lock would never finish, and nor would the close.
 */
export interface BotRuleHandoffRowTarget {
  /** The conversation's entries as committed now. */
  entries(): Promise<readonly EntryRecord[]>;
  /** Append an entry; never submitted, so it can't start or resume the Bot. */
  append(kind: string, data: JsonValue): Promise<void>;
}

/** The call being checked. */
export interface BotToolCallCheck {
  /** Optional live owner fence for pure requirements reads; never hashed as a callback. */
  assertCurrent?(): Promise<void>;
  owner?: BotApprovalOwner;
  executionId?: string;
  /** The host-owned durable task of this tool call; the bound tool sees the same id. */
  taskId?: string;
  /** Stable host-owned input identities for plan binding; ingress still uses requestIds. */
  authorizationIds?: readonly string[];
  /** Stale permits fall back to ordinary policy without reserving again. */
  skipPlanCoverage?: true;
  /** Internal ordinary-policy fallback after an unreadable or changed allow-list proof. */
  skipAllowList?: true;
  /** Internal pure ordinary-approval evidence read. */
  approvalProbe?: true;
  callId: string;
  args: unknown;
  signal: AbortSignal | undefined;
  /** Request ids of the inputs the calling run serves (one per input; `undefined` when it has none). */
  requestIds?: readonly (string | undefined)[];
  hasRoutineInputs?(): Promise<boolean>;
  /**
   * What the owner asked for in the inputs the calling run serves, for the
   * Auto judge: `undefined` when any input carries words the owner didn't
   * write (`ownerRequestOf`).
   */
  ownerRequest?(): Promise<string | undefined>;
  /**
   * Every tool whose result this Bot's conversation has committed, earlier
   * turns and compacted history included, since the model's context (or a
   * compaction summary of it) may still hold what those tools brought in.
   */
  contextToolNames?(): Promise<string[]>;
}

export type BotReadmission = { ok: true } | { ok: false; reason: "access_changed" | "bot_missing" };

export interface BotApprovalOwner {
  runId: string;
  inputs: Array<{
    submissionId: string;
    entryId?: string;
    requestId?: string;
    botMessage?: BotMessageInputMetadata;
    invalidBotInput?: true;
  }>;
}

export interface BotApprovalRequest {
  authorizationFingerprint: string;
  always?: { key: string; count: number };
  /** In Ask, Auto would hand this call to the judge: the desktop card may offer Auto. */
  autoWouldJudge?: true;
  allowList?: Pick<
    BotApprovalRequirements,
    "target" | "requirementsFingerprint" | "consentRevision"
  >;
  assertCurrent?(): Promise<void>;
  prepareAllowListRelease?(grant: BotAllowListRelease): Promise<BotApprovalDecision | undefined>;
  owner?: BotApprovalOwner;
  botId: string;
  /** Stable across restarts for the same tool call. */
  waitId: string;
  toolCallId: string;
  toolName: string;
  summary: string;
  /**
   * One-way hashes of the call's exact arguments and of the reply it belongs
   * to. Waits that match on both (and on the card) are the same action in the
   * same run, so one card may answer them; nothing else is grouped.
   */
  argumentsHash?: string;
  runHash?: string;
  /** A command in plain words (the model's description) and Aiden's own tags, for the card only. */
  reading?: CommandReading;
  /** Aborted when the turn is stopped; the approval prompt should be withdrawn. */
  signal: AbortSignal | undefined;
}

export interface BotToolEntry {
  tool: AgentTool;
  replay: ToolReplay;
  /** MCP tools are forced to `unsafe` replay. */
  mcp?: boolean;
  /** Build the tool per call from the conversation it runs in (see `tool-adapter.ts`). */
  bind?: (call: BotToolCall) => AgentTool;
  /** The assembly's optional main-only final plan admission port. */
  admitPlan?: BotPlans["admit"];
}

/** What the next request offers, so the sections can describe it. */
export interface BotOfferedTools {
  toolNames: readonly string[];
}

/** What the next run is for: the request that started (or will start) it. */
export interface BotTurnContext {
  /** Routine runs (`routine:*`) get no routine-editing tools. */
  requestId?: string;
}

/** What a compaction is about to summarize (Pi Durable's `beforeCompact` input). */
export type BotCompaction = Parameters<CompactionHooks["beforeCompact"]>[0];

export interface BotExtensionDeps {
  now?(): number;
  /** Re-read on every refresh. */
  loadBot(botId: string): Promise<BotDefinition>;
  /** Base, persona, authority and guidance sections, in this order. Built after `currentTools`. */
  systemSections(bot: BotDefinition, offered: BotOfferedTools): Promise<string[]>;
  /**
   * The `aiden-memory` section, rendered before every request. `memoryOffered`
   * says whether the Bot declares `bot_memory`, whatever the turn's ingress
   * (a call the ingress refuses is blocked when made). Absent or "": no section.
   */
  memorySection?(botId: string, offer: { memoryOffered: boolean }): Promise<string>;
  /**
   * State that changes between turns (open work), appended after the
   * person's latest input instead of rewriting the system sections. Rendered
   * once per input, the first time a request carries it, and kept with that
   * input for every later request of this process, so earlier turns render
   * the same bytes each time. Absent or "": nothing is appended.
   */
  promptTail?(botId: string, offered: BotOfferedTools): Promise<string>;
  /** The Bot gave a final answer. Called without waiting; must not throw. */
  afterReply?(botId: string): void;
  /**
   * A tool call whose result names an MCP app (`details.mcpAppCapture`)
   * finished: the MCP Apps host takes the app. `requestIds` are the inputs
   * the run serves (empty when unreadable), so an app from a turn nobody
   * started at this desk never mounts on its own. Called without waiting;
   * must not throw.
   */
  toolFinished?(
    botId: string,
    callId: string,
    details: unknown,
    requestIds: readonly (string | undefined)[],
  ): void;
  /** Awaited host peer outcome observation; never creates a new model request. */
  peerReply?(botId: string, message: AssistantMessage, taskId: string): Promise<void>;
  /**
   * A compaction is about to summarize. Return a summary to use instead of Pi
   * Durable's own, or `undefined` to let it summarize. Errors fall back too.
   * `offer.conversation` is the conversation being compacted, so each
   * compacted entry's own provenance can be read (absent when unreadable).
   */
  beforeCompact?(
    botId: string,
    compaction: BotCompaction,
    offer: { memoryOffered: boolean; conversation?: Conversation },
    context: Context,
  ): Promise<{ kind: "decline" } | { kind: "summary"; summary: string } | undefined>;
  currentTools(bot: BotDefinition, turn: BotTurnContext): Promise<BotToolEntry[]>;
  checkPolicy(botId: string, toolName: string, call?: BotToolCallCheck): Promise<BotPolicyDecision>;
  /**
   * Whether a run serving inputs with these request ids may use `toolName`
   * (ingress rules only). Checked on every call, before it runs and again
   * before its effect. The offer never changes with it: every installed tool
   * stays declared on every turn so the tool list, the head of the provider
   * prompt cache, is the same whatever input a turn serves.
   * Absent: every tool installed is allowed.
   */
  turnAllows?(toolName: string, requestIds: readonly (string | undefined)[]): boolean;
  /**
   * The sentence a call `turnAllows` refused returns, naming the condition
   * (an unattended run, the self-introduction, a routine-only tool). Absent:
   * a generic "not available on this turn".
   */
  turnRefusal?(toolName: string, requestIds: readonly (string | undefined)[]): string;
  /**
   * Ask the person. Resolves with their answer; rejects when `signal` aborts
   * (the turn stopped or the app is quitting), so the call stays unanswered
   * and is re-asked with the same `waitId` after Resume.
   */
  requestApproval(request: BotApprovalRequest): Promise<BotApprovalDecision>;
  settleApproval?(
    input: BotApprovalSettlementInput,
    context?: BotApprovalSettlementContext,
  ): Promise<BotApprovalSettlement>;
  /** Optional adapter alias; both request ports return the same structured decision. */
  requestApprovalOutcome?(request: BotApprovalRequest): Promise<BotApprovalDecision>;
  /**
   * Show a rule hand-off card. Resolves with the person's answer; rejects
   * when `signal` aborts, so the call stays unanswered and Resume asks again
   * under the same `waitId`. Absent (no one to ask): a rule hand-off blocks.
   */
  requestHandoff?(request: BotRuleHandoffRequest): Promise<BotHandoffAnswer>;
  /**
   * Write the transcript row for a settled rule hand-off into `conversation`,
   * the stopped call's own. Must be idempotent per `toolCallId`.
   */
  recordHandoff?(
    record: BotRuleHandoffRecord,
    conversation: BotRuleHandoffRowTarget,
  ): Promise<void>;
  readmit(botId: string): Promise<BotReadmission>;
  /** Whether the Bot's model takes images. Defaults to true. */
  imageInput?(botId: string): Promise<boolean>;
  /**
   * Spending limits. `refusal` runs before every request with the request
   * ids of the run it serves, and says why it may not go: the Bot's month or
   * the routine run is over its limit. `record` counts every response; the
   * next request waits for it, so a fast tool turn cannot slip past a limit.
   * It must not throw.
   */
  spending?: {
    refusal(
      botId: string,
      requestIds: readonly (string | undefined)[],
    ): Promise<string | undefined>;
    record(
      botId: string,
      requestIds: readonly (string | undefined)[],
      message: AssistantMessage,
    ): void | Promise<void>;
  };
  /**
   * The sandbox Bot scripts run in, made once per Bot. Absent: a worker
   * sandbox from the installed pi-codemode package (the desktop). A bundled
   * host passes its own worker and wasm.
   */
  codemodeSandbox?(): CodemodeSandboxBase;
  /**
   * The person's hooks for this Bot: global and `bot:<id>` scopes, run in the
   * Bot's folder. Absent: no hooks run.
   */
  hooks?: BotHookDeps;
}

export interface BotHookDeps {
  /** The Bot's folder, where its hooks run. */
  cwd(botId: string): Promise<string>;
  /**
   * Whether someone can answer an approval for a run serving inputs with
   * these request ids. A hook's ask on an unattended run blocks the call.
   */
  attended(requestIds: readonly (string | undefined)[]): boolean;
  /** Absent: the process-wide dispatcher. */
  dispatcher?: () => HookDispatcher;
  /**
   * Hook messages and Aiden's hook notices for the person, from each hook
   * that runs (a replay never repeats them). They never reach the model.
   * Must not throw.
   */
  report?(botId: string, lines: readonly string[]): void;
}

export class BotAccessChangedError extends Error {
  constructor(readonly reason: "access_changed" | "bot_missing") {
    super(
      reason === "bot_missing"
        ? "This Bot no longer exists."
        : "This Bot's access changed. Review it in Settings.",
    );
    this.name = "BotAccessChangedError";
  }
}

/** A request the Bot's month or a routine run had no money left for. */
export class BotSpendingLimitError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "BotSpendingLimitError";
  }
}

export interface BotRegistry extends Registry {
  /**
   * Reload the Bot, its sections and its tools, and reinstall the extension.
   * Call before every submit and Resume; pending tool calls resolve against
   * the tools installed here.
   */
  refresh(turn?: BotTurnContext): Promise<void>;
  /** The readmission failure that stopped the latest request, if any. */
  admissionFailure(): BotReadmission | null;
  /**
   * Bind the harness this registry serves. Required for failing closed: a
   * hook's own error is only reported by Pi Durable, so a failed readmission
   * aborts the generation task instead.
   */
  attachHarness(harness: Harness): void;
  /** Independent prompt/tool closures for one task phase; shares only its sandbox. */
  fork(): BotRegistry;
}

function approvalHash(value: unknown): string {
  const canonical = (input: unknown): string => {
    if (Array.isArray(input)) return `[${input.map(canonical).join(",")}]`;
    if (input && typeof input === "object")
      return `{${Object.entries(input)
        .filter(([, value]) => value !== undefined)
        .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))
        .map(([key, value]) => `${JSON.stringify(key)}:${canonical(value)}`)
        .join(",")}}`;
    return JSON.stringify(input);
  };
  return createHash("sha256").update(canonical(value)).digest("hex");
}
function ordinaryEvidence(
  value: BotApprovalRequirement,
  executionId: string,
  toolName: string,
  args: unknown,
  owner: BotApprovalOwner,
  requestIds: readonly (string | undefined)[],
): BotApprovalEvidence {
  if (value.evidence) return value.evidence;
  const fingerprint = approvalHash({
    version: "host-approval-v1",
    executionId,
    toolName,
    args,
    owner,
    requestIds,
    rule: value.rule?.id,
    target: value.remember?.target,
  });
  return { requirementsFingerprint: fingerprint, authorizationFingerprint: fingerprint };
}
/** Diagnostic codes of the error results Pi Durable writes without running the tool. */
const HARNESS_TOOL_RESULT_CODES: ReadonlySet<string> = new Set([
  "tool_unavailable",
  "invalid_arguments",
  "blocked",
  "interrupted",
  "restart_limit",
  "aborted",
  "abandoned",
]);

/** A result the Harness wrote for a call the tool never ran (or never finished). */
export function harnessWrittenToolResult(
  result: Pick<ToolExecutionResult, "isError" | "diagnostics">,
): boolean {
  return (
    result.isError === true &&
    (result.diagnostics ?? []).some(
      (d) => d.code !== undefined && HARNESS_TOOL_RESULT_CODES.has(d.code),
    )
  );
}

/** What the tool hooks and the execution fence both hand the policy helpers: a tool task's execution API has no entry reads. */
type ToolHookApi = Omit<HookApi, "entry" | "entries">;

/** Revocation drops the probe closure and its live HookApi even if a consumer
 * mistakenly keeps the context or its callback after settlement. */
function publicationValidation(probe: (() => Promise<void>) | undefined) {
  const context: BotApprovalSettlementContext = {
    async validatePublication() {
      const active = probe;
      if (!active) throw new Error("This approval publication validation is no longer active.");
      await active();
      if (probe !== active)
        throw new Error("This approval publication validation is no longer active.");
    },
  };
  return {
    context,
    revoke() {
      probe = undefined;
      context.validatePublication = undefined;
    },
  };
}

interface ApprovalSettlementMemo {
  [key: string]: JsonValue;
  id: string;
  authorizationFingerprint: string;
  result: { [key: string]: JsonValue };
}

interface ApprovalMemo {
  [key: string]: JsonValue;
  waitId: string;
  toolCallId: string;
  summary: string;
  /**
   * What the wait was opened as. Memos written before rules have neither
   * `kind` nor `rule`, and were approvals.
   */
  kind: "approval" | "handoff";
  /** The rule id that made it, or null. */
  rule: string | null;
}

/** A PreToolUse hook's answer, kept for replay. */
interface PreToolHookMemo {
  [key: string]: JsonValue;
  kind: "none" | "block" | "ask";
  text: string | null;
  /** The hook's context for the model, added to the tool's result. Memos kept before it existed lack it; readers use `?? null`. */
  context: string | null;
}

/** Text a PostToolUse hook or a Stop hook returned for this task, or null for none. */
interface HookTextMemo {
  [key: string]: JsonValue;
  text: string | null;
}

/** The message with `text` appended as its own block, when it is the person's. */
function withAppendedText(message: Message, text: string): Message {
  if (message.role !== "user") return message;
  const content =
    typeof message.content === "string"
      ? [{ type: "text" as const, text: message.content }]
      : [...message.content];
  return { ...message, content: [...content, { type: "text" as const, text }] };
}

/** Everything needed to apply a rule hand-off's answer without asking or re-deciding. */
interface HandoffAnswerMemo {
  [key: string]: JsonValue;
  outcome: BotHandoffOutcome;
  note: string | null;
  summary: string;
  action: string;
  rule: { id: string; label: string };
}

/**
 * The request's messages with the `withheld` tools taken out of every tool
 * declaration, for that request only (the stored transcript is unchanged).
 */
function withoutTools(
  messages: readonly Message[],
  withheld: (name: string) => boolean,
): readonly Message[] {
  if (
    !messages.some(
      (message) =>
        message.role === "system" && message.toolsAdded?.some((tool) => withheld(tool.name)),
    )
  ) {
    return messages;
  }
  return messages.map((message) =>
    message.role === "system" && message.toolsAdded !== undefined
      ? { ...message, toolsAdded: message.toolsAdded.filter((tool) => !withheld(tool.name)) }
      : message,
  );
}

export function createBotRegistry(botId: string, deps: BotExtensionDeps): BotRegistry {
  const registry = createRegistry();
  let sections: readonly string[] = [];
  let admitted = false;
  let failure: BotReadmission | null = null;
  let harness: Harness | undefined;

  /**
   * Stop the generation before it reaches the provider. Pi Durable reports and
   * ignores errors thrown by hooks, so throwing alone would still send the
   * request; aborting the task ends the run as `unanswered` instead.
   */
  async function failClosed(
    taskId: Parameters<Harness["abortTask"]>[0],
    context: Context,
    error: Error,
  ): Promise<never> {
    if (harness === undefined) throw error;
    void harness.abortTask(taskId, BACKGROUND_CONTEXT).catch(() => undefined);
    await new Promise<void>((resolve) => {
      const signal = context.abortSignal;
      if (signal === undefined || signal.aborted) return resolve();
      signal.addEventListener("abort", () => resolve(), { once: true });
    });
    throw error;
  }

  let installedToolNames = new Set<string>();
  let planAdmissionAvailable = false;
  /** Offered tools whose declarations wait until the model loads or calls them. */
  let onDemandNames: ReadonlySet<string> = new Set();

  /** A conversation as a rule hand-off row target: read and appended through this harness, never the host. */
  function rowTarget(conversation: Conversation, context: Context): BotRuleHandoffRowTarget {
    return {
      entries: async () => (await conversation.context(context)).entries,
      append: async (kind, data) => {
        await conversation.commit((tx) => tx.appendEntry(conversation.id, { kind, data }), context);
      },
    };
  }

  /**
   * Record the settled hand-off and block the call with what the person did.
   * Recording is idempotent, so a crash after it re-applies the same answer
   * without a second row. A row that can't be written now (the turn is
   * closing for a pause or quit) is written when Resume applies the answer.
   */
  async function applyHandoffAnswer(
    api: { readonly conversationId: ConversationId },
    context: Context,
    toolCallId: string,
    answer: HandoffAnswerMemo,
  ): Promise<{ block: string }> {
    try {
      const conversation =
        deps.recordHandoff === undefined
          ? undefined
          : await harness?.conversation(api.conversationId, context);
      if (conversation !== undefined) {
        await deps.recordHandoff!(
          {
            botId,
            kind: "action",
            outcome: answer.outcome,
            action: answer.action,
            ...(typeof answer.note === "string" ? { note: answer.note } : {}),
            toolCallId,
            rule: { id: answer.rule.id, label: answer.rule.label },
          },
          rowTarget(conversation, context),
        );
      }
    } catch {
      // The model must still read what the person did; the row is only the transcript's copy.
    }
    return {
      block:
        answer.outcome === "done"
          ? ruleHandoffDoneBlock(answer.summary, answer.note ?? undefined)
          : handoffSkippedText(answer.action, answer.note ?? undefined),
    };
  }

  /** Request ids of the inputs the current run of this conversation serves, read from durable state. */
  async function runRequestIds(
    api: Pick<DocumentReader, "snapshot"> & { readonly conversationId: ConversationId },
    context: Context,
    precomputedOwner?: BotApprovalOwner,
  ): Promise<(string | undefined)[]> {
    const execution = botExecutionScope(botId);
    if (execution) return execution.requestIds;
    const owner = precomputedOwner ?? (await runOwner(api, context));
    return owner.inputs.map((input) => input.requestId);
  }

  async function runOwner(
    api: Pick<DocumentReader, "snapshot"> & { readonly conversationId: ConversationId },
    context: Context,
  ): Promise<BotApprovalOwner> {
    const live = await api.snapshot(LiveDoc, api.conversationId, context);
    if (!harness) throw new Error("The Bot harness is not attached.");
    const { submissions } = await harness.inspect(context);
    const conversation = await harness.conversation(api.conversationId, context);
    const inputs = await Promise.all(
      (live?.run?.inputs ?? []).map(async (id) => {
        const submission = submissions.find((s) => s.id === id);
        if (submission?.type !== "input") return undefined;
        const entry =
          submission.entry !== undefined && conversation
            ? await conversation.commit((tx) => tx.entry(submission.entry!), context)
            : undefined;
        const botMessage =
          entry?.kind === BOT_MESSAGE_INPUT_KIND
            ? botInputMetadata(submission.requestId, entry.data)
            : undefined;
        return {
          submissionId: String(id),
          ...(entry ? { entryId: String(entry.id) } : {}),
          ...(submission?.requestId !== undefined ? { requestId: submission.requestId } : {}),
          ...(botMessage
            ? { botMessage }
            : entry?.kind === BOT_MESSAGE_INPUT_KIND
              ? { invalidBotInput: true as const }
              : {}),
        };
      }),
    );
    return {
      runId: String(live?.run?.taskId ?? api.conversationId),
      inputs: inputs.some((input) => input === undefined)
        ? []
        : inputs.filter((input): input is NonNullable<typeof input> => input !== undefined),
    };
  }

  /** What the Auto judge reads about the calling run: the owner's words, and the tools it already ran. */
  function judgeReads(
    api: Pick<DocumentReader, "snapshot"> & { readonly conversationId: ConversationId },
    context: Context,
  ): Pick<BotToolCallCheck, "ownerRequest" | "contextToolNames"> {
    return {
      ownerRequest: async () => {
        const inputs = await readRunInputEntries(api, context);
        return inputs === undefined ? undefined : ownerRequestOf(inputs.map(({ input }) => input));
      },
      contextToolNames: async () => {
        if (!harness) throw new Error("The conversation could not be read.");
        const conversation = await harness.conversation(api.conversationId, context);
        if (!conversation) throw new Error("The conversation could not be read.");
        // Entries are only appended, so each conversation is scanned once
        // from its start and then only past the last entry already seen. The
        // marks belong to this harness (a new store starts over), and a mark
        // whose own entry is gone (the conversation was cleared, reset or
        // replaced under the same id) is dropped and the scan starts over.
        const marks =
          contextToolNamesSeen.get(harness) ??
          new Map<string, { through: number; names: string[] }>();
        contextToolNamesSeen.set(harness, marks);
        const key = String(api.conversationId);
        const known = marks.get(key);
        marks.delete(key);
        const seen = await conversation.commit(
          (tx) =>
            scanContextToolNames(
              (minEntryId, cursor) =>
                tx.scanEntries(
                  {
                    conversationId: api.conversationId,
                    order: "ascending",
                    ...(minEntryId === undefined ? {} : { minEntryId: minEntryId as never }),
                  },
                  500,
                  cursor as never,
                ),
              known,
            ),
          context,
        );
        if (seen.through !== undefined)
          marks.set(key, { through: seen.through, names: seen.names });
        while (marks.size > CONTEXT_TOOL_NAMES_KEPT) marks.delete(marks.keys().next().value!);
        return seen.names;
      },
    };
  }

  /**
   * The committed entries of the inputs the calling run serves, with their
   * request ids and user text, or `undefined` when any can't be read.
   */
  async function readRunInputEntries(
    api: Pick<DocumentReader, "snapshot"> & { readonly conversationId: ConversationId },
    context: Context,
  ): Promise<{ entryId: number; input: BotRunInputForJudge }[] | undefined> {
    if (!harness) return undefined;
    const live = await api.snapshot(LiveDoc, api.conversationId, context);
    const { submissions } = await harness.inspect(context);
    const conversation = await harness.conversation(api.conversationId, context);
    if (!conversation) return undefined;
    const out: { entryId: number; input: BotRunInputForJudge }[] = [];
    for (const id of live?.run?.inputs ?? []) {
      const submission = submissions.find((candidate) => candidate.id === id);
      if (submission?.type !== "input" || submission.entry === undefined) return undefined;
      const entry = await conversation.commit((tx) => tx.entry(submission.entry!), context);
      if (!entry) return undefined;
      const texts: string[] = [];
      for (const message of entry.model ?? []) {
        if (message.role !== "user") continue;
        if (typeof message.content === "string") texts.push(message.content);
        else for (const part of message.content) if (part.type === "text") texts.push(part.text);
      }
      out.push({
        entryId: Number(entry.id),
        input: {
          ...(submission.requestId !== undefined ? { requestId: submission.requestId } : {}),
          kind: entry.kind,
          ...(entry.data !== undefined ? { data: entry.data } : {}),
          text: texts.join("\n\n"),
        },
      });
    }
    return out;
  }

  function botInputMetadata(
    requestId: string | undefined,
    data: JsonValue | undefined,
  ): BotMessageInputMetadata | undefined {
    const turn = botMessageTurnOf(requestId);
    if (!data || typeof data !== "object" || Array.isArray(data)) return undefined;
    const { kind, deliveryId, botId: sender, botName, text, deadline } = data;
    if (
      (turn.kind !== "message" && turn.kind !== "reply") ||
      deliveryId !== turn.deliveryId ||
      kind !== (turn.kind === "message" ? "request" : "reply") ||
      typeof sender !== "string" ||
      !sender.trim() ||
      (turn.kind === "message" && sender !== turn.fromBotId) ||
      typeof botName !== "string" ||
      typeof text !== "string" ||
      typeof deadline !== "number" ||
      !Number.isFinite(deadline)
    )
      return undefined;
    return { kind, deliveryId: turn.deliveryId, botId: sender, botName, text, deadline };
  }

  async function runInputIds(
    api: Pick<DocumentReader, "snapshot"> & { readonly conversationId: ConversationId },
    context: Context,
    precomputedOwner?: BotApprovalOwner,
  ): Promise<string[]> {
    const owner = precomputedOwner ?? (await runOwner(api, context));
    if (!owner.inputs.length)
      throw new Error("This tool is not available without an active input.");
    if (owner.inputs.every((input) => input.requestId !== undefined))
      return owner.inputs.map((input) => input.requestId!);
    const conversation = await harness!.conversation(api.conversationId, context);
    if (!conversation) throw new Error("This Bot conversation is unavailable.");
    const activeHarness = harness!;
    const marks =
      inputIdentitiesSeen.get(activeHarness) ??
      new Map<string, { through: number; identities: Map<string, string> }>();
    inputIdentitiesSeen.set(activeHarness, marks);
    const convKey = String(api.conversationId);
    const known = marks.get(convKey);
    marks.delete(convKey);
    // One transaction makes concurrent tools share the identity. A fresh
    // recovered DB has no bookkeeping entry and therefore mints a new UUID.
    return conversation.commit(async (tx) => {
      const scanFrom = async (
        mark: { through: number; identities: Map<string, string> } | undefined,
      ) => {
        const identities = new Map(mark?.identities);
        let through = mark?.through;
        let cursor: Parameters<typeof tx.scanEntries>[2];
        let first = true;
        do {
          const page = await tx.scanEntries(
            {
              conversationId: api.conversationId,
              order: "ascending",
              ...(mark === undefined ? {} : { minEntryId: mark.through as never }),
            },
            500,
            cursor,
          );
          if (first && mark !== undefined && Number(page.items[0]?.id) !== mark.through) {
            return undefined;
          }
          first = false;
          for (const entry of page.items) {
            const entryNumericId = Number(entry.id);
            if (mark !== undefined && entryNumericId <= mark.through) continue;
            through = entryNumericId;
            if (
              entry.kind !== INPUT_IDENTITY_ENTRY ||
              !entry.data ||
              typeof entry.data !== "object" ||
              Array.isArray(entry.data)
            )
              continue;
            const { submissionId, entryId, identity } = entry.data;
            if (
              typeof submissionId === "string" &&
              typeof entryId === "string" &&
              typeof identity === "string" &&
              /^input:[0-9a-f-]{36}$/u.test(identity)
            )
              identities.set(JSON.stringify([submissionId, entryId]), identity);
          }
          cursor = page.next;
        } while (cursor !== undefined);
        return { through, identities };
      };
      const scanned =
        (known === undefined ? undefined : await scanFrom(known)) ?? (await scanFrom(undefined))!;
      const { through, identities } = scanned;
      const ids: string[] = [];
      for (const input of owner.inputs) {
        if (input.requestId !== undefined) {
          ids.push(input.requestId);
          continue;
        }
        if (!input.entryId) throw new Error("This input has no committed entry.");
        const key = JSON.stringify([input.submissionId, input.entryId]);
        let identity = identities.get(key);
        if (!identity) {
          identity = `input:${randomUUID()}`;
          await tx.appendEntry(api.conversationId, {
            kind: INPUT_IDENTITY_ENTRY,
            data: { submissionId: input.submissionId, entryId: input.entryId, identity },
          });
          identities.set(key, identity);
        }
        ids.push(identity);
      }
      if (through !== undefined) {
        marks.set(convKey, { through, identities });
        while (marks.size > CONTEXT_TOOL_NAMES_KEPT) marks.delete(marks.keys().next().value!);
      }
      return ids;
    }, context);
  }

  function expired(owner: BotApprovalOwner): boolean {
    return owner.inputs.some(
      (input) =>
        input.invalidBotInput ||
        (isBotMessageRequestId(input.requestId) &&
          (!input.botMessage || input.botMessage.deadline <= (deps.now?.() ?? Date.now()))),
    );
  }
  async function assertLive(
    api: Pick<DocumentReader, "snapshot"> & { readonly conversationId: ConversationId },
    context: Context,
    expectedOwner?: BotApprovalOwner,
  ): Promise<void> {
    const owner = await runOwner(api, context);
    if (owner.inputs.length === 0)
      throw new Error("This tool is not available without an active input.");
    if (expired(owner)) throw new Error("This Bot message expired. No further actions can run.");
    if (expectedOwner && approvalHash(owner) !== approvalHash(expectedOwner))
      throw new Error("This tool's owning inputs changed. Ask again.");
  }

  function turnRefusal(toolName: string, requestIds: readonly (string | undefined)[]): string {
    return deps.turnRefusal?.(toolName, requestIds) ?? "This tool is not available on this turn.";
  }

  /** Whether the run being served may use `bot_memory`. */
  async function memoryOffered(
    api: Pick<DocumentReader, "snapshot"> & { readonly conversationId: ConversationId },
    context: Context,
  ): Promise<boolean> {
    if (!installedToolNames.has(MEMORY_TOOL_NAME)) return false;
    const requestIds = await runRequestIds(api, context);
    if (requestIds.length === 0) return false;
    if (deps.turnAllows === undefined) return true;
    return deps.turnAllows(MEMORY_TOOL_NAME, requestIds);
  }

  // Invocation-local permits and callbacks are never durable/public metadata.
  const executionApprovals = new Map<
    string,
    { approval: BotApprovalRequirement; invalid?: boolean; argsFingerprint?: string }
  >();
  const ordinaryExecutions = new Set<string>();
  const executedApprovals = new Map<
    string,
    { id: string; authorizationFingerprint: string; cacheKey: string }
  >();
  /** Actions the person declined, by run: in-memory only, for the runs still going. */
  const declinedInRuns = new Map<string, Set<string>>();
  /** Per harness and conversation: the last entry `contextToolNames` read, and every tool result name up to it. */
  const contextToolNamesSeen = new WeakMap<
    object,
    Map<string, { through: number; names: string[] }>
  >();
  /** Per harness and conversation: last entry scanned for unnamed input identities. */
  const inputIdentitiesSeen = new WeakMap<
    object,
    Map<string, { through: number; identities: Map<string, string> }>
  >();
  const rememberDecline = (runId: string, key: string) => {
    const declined = declinedInRuns.get(runId) ?? new Set<string>();
    declined.add(key);
    declinedInRuns.delete(runId);
    declinedInRuns.set(runId, declined);
    // Keep only the most recent runs.
    while (declinedInRuns.size > 64) declinedInRuns.delete(declinedInRuns.keys().next().value!);
  };

  /**
   * A hook's ask gets a card of its own, ahead of the rule's flow: a remembered
   * Always answers the rule, never the hook. The answer is kept in the call's
   * memo, so a replay or a re-decision doesn't ask again. Returns the block, if any.
   */
  async function askForHook(
    summary: string,
    call: ToolHookCall,
    api: ToolHookApi,
    context: Context,
    executionId: string,
    owner: BotApprovalOwner,
    requestIds: readonly (string | undefined)[],
  ): Promise<{ block: string } | undefined> {
    if ((await api.memo<boolean>(HOOK_ASK_ALLOWED_MEMO, context)) === true) return undefined;
    const fingerprint = ordinaryEvidence(
      { summary },
      executionId,
      call.name,
      call.arguments,
      owner,
      requestIds,
    ).authorizationFingerprint;
    const memo = await api.memo<ApprovalMemo>(
      HOOK_ASK_MEMO,
      {
        waitId: randomUUID(),
        toolCallId: call.id,
        summary,
        kind: "approval",
        rule: null,
        authorizationFingerprint: fingerprint,
      },
      context,
    );
    const request: BotApprovalRequest = {
      botId,
      waitId: memo.waitId,
      toolCallId: memo.toolCallId,
      toolName: call.name,
      summary: memo.summary,
      authorizationFingerprint: fingerprint,
      owner,
      signal: context.abortSignal,
      assertCurrent: () => assertLive(api, context, owner),
    };
    const answer = deps.requestApprovalOutcome
      ? await deps.requestApprovalOutcome(request)
      : await deps.requestApproval(request);
    if (answer.id !== memo.waitId || answer.authorizationFingerprint !== fingerprint)
      return { block: "This approval decision belongs to another authorization attempt." };
    if (answer.answer === "deny") {
      return {
        block:
          answer.source === "expiry"
            ? "The approval window expired. Nobody approved this action."
            : "The person declined this action.",
      };
    }
    await api.memo(HOOK_ASK_ALLOWED_MEMO, true, context);
    return undefined;
  }

  async function authorizeTool(
    call: ToolHookCall,
    api: ToolHookApi,
    context: Context,
    skipPlanCoverage = false,
    attempt = 0,
  ): Promise<{ block: string } | undefined> {
    if (attempt > 3)
      return { block: "This action's approval requirements kept changing. Ask again." };
    call = { ...call, arguments: structuredClone(call.arguments) };
    const executionId = await api.memo(EXECUTION_ID_MEMO, randomUUID(), context);
    await api.memo(NESTED_EXECUTION_MEMO, call.parent !== undefined, context);
    executionApprovals.delete(String(api.taskId));
    executedApprovals.delete(String(api.taskId));
    const owner = await runOwner(api, context);
    if (owner.inputs.length === 0)
      return { block: "This tool is not available without an active input." };
    if (expired(owner)) return { block: "This Bot message expired. No further actions can run." };
    // A rule hand-off the person already answered is applied as answered,
    // whatever the rules say now: re-deciding could run a call the person
    // already did themselves.
    const answered = await api.memo<HandoffAnswerMemo>(HANDOFF_ANSWER_MEMO, context);
    if (answered !== undefined) return applyHandoffAnswer(api, context, call.id, answered);
    // A throw here blocks the call, so an unreadable run fails closed.
    const requestIds = await runRequestIds(api, context, owner);
    if (deps.turnAllows !== undefined && !deps.turnAllows(call.name, requestIds)) {
      return { block: turnRefusal(call.name, requestIds) };
    }
    // Codemode itself does nothing; every call its script makes is checked on its own.
    if (call.name === BOT_CODEMODE_TOOL_NAME && scriptable.length > 0) return undefined;
    // Loading only declares installed tools; each loaded tool is checked when called.
    if (call.name === LOAD_TOOLS_TOOL_NAME && onDemandNames.size > 0) return undefined;
    const authorizationIds = planAdmissionAvailable
      ? await runInputIds(api, context, owner)
      : undefined;
    const check: BotToolCallCheck = {
      executionId,
      taskId: String(api.taskId),
      owner,
      assertCurrent: () => assertLive(api, context, owner),
      ...(authorizationIds !== undefined ? { authorizationIds } : {}),
      ...(skipPlanCoverage ? { skipPlanCoverage: true as const } : {}),
      callId: call.id,
      args: call.arguments,
      signal: context.abortSignal,
      requestIds,
      hasRoutineInputs: async () => {
        const conversation = await harness!.conversation(api.conversationId, context);
        if (!conversation) return false;
        return conversation.commit(async (tx) => {
          for (const key of requestIds) {
            // A turn reporting that started chats ended carries their words, never a routine the person accepted.
            if (!key || key.startsWith(BOT_CHAT_ENDING_REQUEST_PREFIX)) return false;
            const input = await tx.submissionByRequest(api.conversationId, key);
            if (
              input?.type !== "input" ||
              input.entry === undefined ||
              (await tx.entry(input.entry))?.kind !== BOT_ROUTINE_INPUT_KIND
            )
              return false;
          }
          return requestIds.length > 0;
        }, context);
      },
      ...judgeReads(api, context),
    };
    let decision = await deps.checkPolicy(botId, call.name, check);
    if (
      !planAdmissionAvailable &&
      decision.allowed &&
      decision.approval?.evidence &&
      !decision.approval.preapproved
    ) {
      // With no C port, harmless calls still avoid identity bookkeeping. An
      // ordinary approval needs mapped unnamed inputs too; this second fresh
      // classification cannot reserve coverage.
      check.authorizationIds = await runInputIds(api, context, owner);
      decision = await deps.checkPolicy(botId, call.name, { ...check, skipPlanCoverage: true });
    }
    if (expired(await runOwner(api, context))) return { block: "This Bot message expired." };
    if (!decision.allowed) return { block: decision.reason };
    // A hand-off card belongs to a call in the transcript, which a script's call is not.
    if (decision.handoff !== undefined && call.parent !== undefined)
      return { block: scriptHandoffBlock(call.name) };
    if (decision.handoff !== undefined) {
      const handoff = decision.handoff;
      // Nobody can answer a card here: block with what is needed.
      if (deps.requestHandoff === undefined)
        return { block: ruleUnattendedBlock(handoff.rule.label) };
      const target = handoff.browserTarget;
      // A resumed tool can probe a different current tab. Keep the first
      // document identity with its wait, without persisting the page URL.
      const browserDocument =
        target && JSON.stringify([target.workspaceId, target.tabId, target.documentRevision]);
      const memo = await api.memo<ApprovalMemo>(
        APPROVAL_MEMO,
        {
          waitId: randomUUID(),
          toolCallId: call.id,
          summary: handoff.summary,
          kind: "handoff",
          rule: handoff.rule.id,
          ...(browserDocument && { browserDocument }),
        },
        context,
      );
      const answer = await deps.requestHandoff({
        botId,
        waitId: memo.waitId,
        toolCallId: call.id,
        toolName: call.name,
        action: handoff.action,
        why: handoff.why,
        rule: handoff.rule,
        ...(target && memo.browserDocument === browserDocument && { browserTarget: target }),
        ...(handoff.open === undefined ? {} : { open: handoff.open }),
        signal: context.abortSignal,
      });
      const stored = await api.memo<HandoffAnswerMemo>(
        HANDOFF_ANSWER_MEMO,
        {
          outcome: answer.outcome,
          note: answer.note ?? null,
          summary: handoff.summary,
          action: handoff.action,
          rule: { id: handoff.rule.id, label: handoff.rule.label },
        },
        context,
      );
      return applyHandoffAnswer(api, context, call.id, stored);
    }
    // Hooks see only what the rules already allow, and can only tighten it.
    const hookAnswer = await preToolHook(call, api, context, requestIds);
    if (hookAnswer?.kind === "block") return { block: hookAnswer.text ?? "Blocked by a hook." };
    if (hookAnswer?.kind === "ask") {
      const refused = await askForHook(
        hookAnswer.text ?? "A hook asks for your approval.",
        call,
        api,
        context,
        executionId,
        owner,
        requestIds,
      );
      if (refused !== undefined) return refused;
    }
    if (hookAnswer !== undefined) {
      // A hook, and above all its card, holds the call: decide on today's rules
      // and the run as it stands now.
      try {
        await assertLive(api, context, owner);
      } catch (error) {
        return { block: error instanceof Error ? error.message : "This action can no longer run." };
      }
      const current = await deps.checkPolicy(botId, call.name, {
        ...check,
        skipPlanCoverage: true,
        skipAllowList: true,
        approvalProbe: true,
      });
      if (!current.allowed) return { block: current.reason };
      // A plan permit and an allow-list entry recheck themselves when used, and
      // this probe skips both. A routine's go-ahead has no such check, so it
      // must still stand here. An ordinary approval is rechecked after its card.
      const goAhead =
        decision.approval?.preapproved === true &&
        decision.approval.planPermit === undefined &&
        decision.approval.requirements === undefined;
      if (
        current.handoff !== undefined ||
        (decision.approval === undefined && current.approval !== undefined) ||
        (goAhead && current.approval?.preapproved !== true)
      ) {
        return authorizeTool(call, api, context, true, attempt + 1);
      }
    }
    if (decision.approval === undefined) return undefined;
    if (decision.approval.planPermit) {
      await api.memo(PLAN_EXECUTION_MEMO, true, context);
      executionApprovals.set(String(api.taskId), { approval: decision.approval });
    }
    if (decision.approval.preapproved === true) {
      try {
        await assertLive(api, context);
        await decision.approval.onAllow?.();
        await assertLive(api, context);
      } catch (error) {
        // A beforeTool block never reaches execute/afterTool/settled.
        executionApprovals.delete(String(api.taskId));
        return { block: error instanceof Error ? error.message : "This action can no longer run." };
      }
      return undefined;
    }
    let approval = decision.approval;
    const evidenceOf = (value: BotApprovalRequirement) =>
      ordinaryEvidence(value, executionId, call.name, call.arguments, owner, requestIds);
    const fresh = async () => {
      await assertLive(api, context);
      if (approval.revalidate) return approval.revalidate();
      const current = await deps.checkPolicy(botId, call.name, {
        ...check,
        skipPlanCoverage: true,
        skipAllowList: true,
        approvalProbe: true,
      });
      return current.allowed ? current.approval : undefined;
    };
    const attemptMemo = async (value: BotApprovalRequirement) => {
      const evidence = evidenceOf(value);
      return api.memo<ApprovalMemo>(
        `aiden.approval.attempt:${evidence.authorizationFingerprint}`,
        {
          waitId: randomUUID(),
          toolCallId: call.id,
          summary: value.summary,
          kind: "approval",
          rule: value.rule?.id ?? null,
          authorizationFingerprint: evidence.authorizationFingerprint,
        },
        context,
      );
    };
    // The person already declined this exact action in this run: never ask
    // again (the approval gate's "declined in run" rule, plan §3.3).
    // A run is the reply to one set of inputs, across all of its model steps.
    const declineRun = `${api.conversationId}\u0000${owner.inputs.map((input) => input.submissionId).join(",")}`;
    const declineKey = `${call.name}\u0000${approval.summary}\u0000${JSON.stringify(call.arguments ?? null)}`;
    if (declinedInRuns.get(declineRun)?.has(declineKey))
      return { block: "The person declined this action." };
    let memo = await attemptMemo(approval);
    let fingerprint = evidenceOf(approval).authorizationFingerprint;
    let releaseProof: BotAllowListRelease | undefined;
    let preparedRelease:
      | { approval: BotApprovalRequirement; memo: ApprovalMemo; grant: BotAllowListRelease }
      | undefined;
    const capturedRequirements = approval.requirements
      ? structuredClone(approval.requirements)
      : undefined;
    const capturedRemember = approval.remember ? structuredClone(approval.remember) : undefined;
    // The card's plain words: the model's description and Aiden's tags, read
    // against the Bot's own folder when its hooks know it.
    const reading = commandReadingForCall(call.name, call.arguments, {
      ...((await deps.hooks?.cwd(botId).then(
        (root) => ({ workspaceRoot: root }),
        () => ({}),
      )) ?? {}),
      home: homedir(),
    });
    const request: BotApprovalRequest = {
      botId,
      waitId: memo.waitId,
      toolCallId: memo.toolCallId,
      toolName: call.name,
      summary: approval.summary,
      ...(reading ? { reading } : {}),
      argumentsHash: approvalHash({ toolName: call.name, args: call.arguments ?? null }),
      runHash: approvalHash(declineRun),
      authorizationFingerprint: fingerprint,
      owner,
      signal: context.abortSignal,
      assertCurrent: () => assertLive(api, context, owner),
      ...(capturedRemember?.offer && !approval.rule
        ? {
            always: {
              key: botApprovalRuleKey(capturedRemember.target),
              count: capturedRemember.offer.count,
            },
          }
        : {}),
      ...(approval.autoWouldJudge ? { autoWouldJudge: true as const } : {}),
      ...(capturedRequirements && capturedRemember && !approval.rule
        ? {
            allowList: {
              target: capturedRequirements.target,
              requirementsFingerprint: capturedRequirements.requirementsFingerprint,
              consentRevision: capturedRequirements.consentRevision,
            },
            prepareAllowListRelease: async (grant: BotAllowListRelease) => {
              const current = await fresh(),
                proof = current?.requirements;
              if (
                !current ||
                !proof ||
                current.rule ||
                proof.requirementsFingerprint !== capturedRequirements.requirementsFingerprint ||
                proof.consentRevision !== grant.consentRevision ||
                proof.matchedRuleId !== grant.ruleId ||
                botApprovalRuleKey(proof.target) !== botApprovalRuleKey(grant.target)
              )
                return undefined;
              const replacement = await attemptMemo(current);
              if (replacement.waitId === memo.waitId) return undefined;
              await assertLive(api, context);
              preparedRelease = {
                approval: current,
                memo: replacement,
                grant: structuredClone(grant),
              };
              return {
                id: replacement.waitId,
                authorizationFingerprint: proof.authorizationFingerprint,
                answer: "allow" as const,
                source: "allow_list" as const,
              };
            },
          }
        : {}),
    };
    const answer = deps.requestApprovalOutcome
      ? await deps.requestApprovalOutcome(request)
      : await deps.requestApproval(request);
    if (
      answer.source === "allow_list" &&
      preparedRelease &&
      answer.id === preparedRelease.memo.waitId &&
      answer.authorizationFingerprint ===
        evidenceOf(preparedRelease.approval).authorizationFingerprint
    ) {
      approval = preparedRelease.approval;
      memo = preparedRelease.memo;
      releaseProof = preparedRelease.grant;
      fingerprint = evidenceOf(approval).authorizationFingerprint;
    }
    if (answer.id !== memo.waitId || answer.authorizationFingerprint !== fingerprint)
      return { block: "This approval decision belongs to another authorization attempt." };
    const settlementOwner = await runOwner(api, context);
    if (expired(settlementOwner))
      return { block: "This Bot message expired. The approval window ended." };
    const cacheKey = `aiden.approval.settled:${answer.id}:${answer.authorizationFingerprint}`;
    let settlement: BotApprovalSettlement = {};
    if (capturedRemember && deps.settleApproval) {
      let cache = await api.memo<ApprovalSettlementMemo>(cacheKey, context);
      if (
        cache &&
        (cache.id !== answer.id ||
          cache.authorizationFingerprint !== answer.authorizationFingerprint)
      )
        return { block: "This approval settlement belongs to another authorization attempt." };
      if (!cache) {
        const mayPublish = answer.source === "person" && answer.answer === "allow_always";
        const expectedFingerprint = answer.authorizationFingerprint;
        const publicationRequirements = async () => {
          await assertLive(api, context, owner);
          const current = await fresh();
          await assertLive(api, context, owner);
          return current && evidenceOf(current).authorizationFingerprint === expectedFingerprint
            ? current
            : undefined;
        };
        // A stale human Always must not reach a service capable of publishing.
        // Once/deny history remains the exact human event, even if policy moved.
        if (mayPublish && !(await publicationRequirements()))
          return authorizeTool(call, api, context, true, attempt + 1);
        let publicationChanged = false;
        const validation = mayPublish
          ? publicationValidation(async () => {
              try {
                const current = await publicationRequirements();
                if (
                  !current?.requirements ||
                  !capturedRequirements ||
                  current.rule ||
                  current.requirements.authorizationFingerprint !==
                    capturedRequirements.authorizationFingerprint
                ) {
                  throw new Error(
                    "This action's approval requirements changed before publication. Ask again.",
                  );
                }
              } catch (error) {
                publicationChanged = true;
                throw error;
              }
            })
          : undefined;
        const requirements = releaseProof ? approval.requirements : capturedRequirements;
        let result: BotApprovalSettlement;
        try {
          result = await deps.settleApproval(
            structuredClone({
              botId,
              remember: capturedRemember,
              hintEligible: !settlementOwner.inputs.some((input) => {
                const turn = botMessageTurnOf(input.requestId);
                return turn.kind === "message" || turn.kind === "reply";
              }),
              ...(requirements ? { requirements } : {}),
              decision: answer,
            }),
            validation?.context,
          );
        } catch (error) {
          if (publicationChanged) return authorizeTool(call, api, context, true, attempt + 1);
          throw error;
        } finally {
          validation?.revoke();
        }
        cache = await api.memo<ApprovalSettlementMemo>(
          cacheKey,
          {
            id: answer.id,
            authorizationFingerprint: answer.authorizationFingerprint,
            result: JSON.parse(JSON.stringify(result)) as { [key: string]: JsonValue },
          },
          context,
        );
      }
      settlement = cache.result as BotApprovalSettlement;
    }
    if (answer.answer === "deny") {
      if (answer.source === "person") rememberDecline(declineRun, declineKey);
      return {
        block:
          answer.source === "expiry"
            ? "The approval window expired. Nobody approved this action."
            : answer.source === "person"
              ? "The person declined this action."
              : "This action was not approved.",
      };
    }
    const current = await fresh();
    const publication = releaseProof ?? settlement.publication;
    const same = current && evidenceOf(current).authorizationFingerprint === fingerprint;
    const ownPublication =
      current?.requirements &&
      publication &&
      (answer.source === "allow_list" || answer.answer === "allow_always") &&
      current.requirements.requirementsFingerprint ===
        (releaseProof
          ? approval.requirements?.requirementsFingerprint
          : capturedRequirements?.requirementsFingerprint) &&
      current.requirements.consentRevision === publication.consentRevision &&
      current.requirements.matchedRuleId === publication.ruleId &&
      botApprovalRuleKey(current.requirements.target) === botApprovalRuleKey(publication.target);
    if (!current || (!same && !ownPublication))
      return authorizeTool(call, api, context, true, attempt + 1);
    try {
      await assertLive(api, context);
      if (answer.source === "allow_list" && publication) {
        if (!current.allowFromList)
          throw new Error("This remembered approval is no longer available.");
        await current.allowFromList(publication);
      } else await current.onAllow?.();
      await assertLive(api, context);
      const afterBinding = current.revalidate ? await current.revalidate() : current;
      if (
        !afterBinding ||
        evidenceOf(afterBinding).authorizationFingerprint !==
          evidenceOf(current).authorizationFingerprint
      )
        return authorizeTool(call, api, context, true, attempt + 1);
      await api.memo("aiden.execution.approval", true, context);
      executionApprovals.set(String(api.taskId), {
        approval: { summary: current.summary, evidence: evidenceOf(current) },
        argsFingerprint: approvalHash(call.arguments),
      });
      if (capturedRemember && deps.settleApproval)
        executedApprovals.set(String(api.taskId), {
          id: answer.id,
          authorizationFingerprint: answer.authorizationFingerprint,
          cacheKey,
        });
    } catch (error) {
      executionApprovals.delete(String(api.taskId));
      executedApprovals.delete(String(api.taskId));
      return { block: error instanceof Error ? error.message : "This action can no longer run." };
    }
    return undefined;
  }

  /** The remembered-approval hint settled for this call, if it still belongs to it. */
  async function settledHint(
    executed: { id: string; authorizationFingerprint: string; cacheKey: string },
    api: ToolHookApi,
    context: Context,
  ): Promise<string | undefined> {
    const cache = await api.memo<ApprovalSettlementMemo>(executed.cacheKey, context);
    if (
      !cache ||
      cache.id !== executed.id ||
      cache.authorizationFingerprint !== executed.authorizationFingerprint
    )
      return undefined;
    return typeof cache.result.hint === "string" ? cache.result.hint : undefined;
  }

  /** Hook context for this call's result: PreToolUse's, kept in its memo, then PostToolUse's. */
  async function hookAdditions(
    call: ToolHookCall,
    result: { output?: unknown; isError?: boolean },
    api: ToolHookApi,
    context: Context,
  ): Promise<string | undefined> {
    if (!Array.isArray(result.output)) return undefined;
    const client = await botHooks();
    if (client === undefined) return undefined;
    const preContext =
      (await api.memo<PreToolHookMemo>(PRE_TOOL_HOOK_MEMO, context))?.context ?? null;
    let stored = await api.memo<HookTextMemo>(POST_TOOL_HOOK_MEMO, context);
    if (stored === undefined && client.has("PostToolUse", call.name)) {
      const text = (result.output as Array<{ type: string; text?: string }>)
        .flatMap((block) =>
          block.type === "text" && typeof block.text === "string" ? [block.text] : [],
        )
        .join("\n");
      const outcome = await client.dispatch(
        "PostToolUse",
        {
          ...hookToolPayload(call.name, call.arguments, call.id),
          tool_response: { content: text, is_error: result.isError === true },
        },
        { idempotencyKey: `PostToolUse:bot:${botId}:${call.id}`, signal: context.abortSignal },
      );
      stored = await api.memo<HookTextMemo>(
        POST_TOOL_HOOK_MEMO,
        { text: hookPostToolAdditions(outcome) ?? null },
        context,
      );
    }
    const additions = [preContext, stored?.text ?? null].filter(
      (text): text is string => typeof text === "string" && text.length > 0,
    );
    return additions.length === 0 ? undefined : additions.join("\n\n");
  }

  async function currentExecutionApproval(
    toolName: string,
    api: ToolHookApi,
    args: unknown,
    context: Context,
  ) {
    const owner = await runOwner(api, context),
      requestIds = await runRequestIds(api, context, owner);
    const executionId = await api.memo<string>(EXECUTION_ID_MEMO, context);
    if (!executionId || expired(owner) || !owner.inputs.length) return undefined;
    const decision = await deps.checkPolicy(botId, toolName, {
      executionId,
      callId: (api as ToolExecutionApi).callId,
      args,
      owner,
      requestIds,
      authorizationIds: await runInputIds(api, context, owner),
      signal: context.abortSignal,
      assertCurrent: () => assertLive(api, context, owner),
      ...judgeReads(api, context),
      skipPlanCoverage: true,
      skipAllowList: true,
      approvalProbe: true,
    });
    if (!decision.allowed || !decision.approval || decision.approval.preapproved) return undefined;
    return ordinaryEvidence(decision.approval, executionId, toolName, args, owner, requestIds);
  }

  /* Hooks: one client per Bot, built once its folder is known. */
  let hookClient: SurfaceHooks | undefined;
  async function botHooks(): Promise<SurfaceHooks | undefined> {
    const hookDeps = deps.hooks;
    if (hookDeps === undefined) return undefined;
    if (hookClient !== undefined) return hookClient;
    const report = (lines: string[]): void => {
      try {
        hookDeps.report?.(botId, lines);
      } catch {
        // Reporting is best effort; the hook's answer still applies.
      }
    };
    const reporting = (client: SurfaceHooks): SurfaceHooks => ({
      ...client,
      dispatch: async (...args) => {
        const outcome = await client.dispatch(...args);
        const lines = hookNoticeLines(outcome);
        if (lines.length > 0) report(lines);
        return outcome;
      },
    });
    let cwd: string;
    try {
      cwd = await hookDeps.cwd(botId);
    } catch (error) {
      // Its hooks can't run this time, so a call one of them could match doesn't either.
      return reporting(botHooksWithoutFolder(botId, error, hookDeps.dispatcher, { report }));
    }
    // Observe-only events (PreCompact) report through the same channel as dispatched ones.
    hookClient = reporting(botSurfaceHooks(botId, cwd, hookDeps.dispatcher, { report }));
    return hookClient;
  }

  /** SessionStart opens this process's first request, and the first after a compaction. */
  let sessionStart: "pending" | "compact" | "done" = "pending";
  /** SessionStart context, for the requests of the run it opened. */
  let sessionContext: { runKey: string; text: string } | undefined;
  /** Latest sanitized human-authored user message sample for post-compaction language anchoring. */
  let latestHumanLanguageSample: string | undefined;
  /** Whether a compaction occurred since the last post-compaction language reminder. */
  let postCompactionLanguagePending = false;
  /** One-turn post-compaction language reminder, scoped to the run that opened after compaction. */
  let postCompactionLanguageContext: { runKey: string; text: string } | undefined;
  /**
   * `promptTail` text by the input it was rendered for, in this process.
   * Bounded; an input that falls out (or a restart) renders without its old
   * tail, which costs one cache miss from that input on, never correctness.
   */
  const promptTails = new Map<string, string>();

  function promptTailKey(message: Message): string | undefined {
    if (message.role !== "user") return undefined;
    const hash = createHash("sha256")
      .update(String(message.timestamp ?? ""))
      .update("\0");
    if (typeof message.content === "string") hash.update(message.content);
    else
      for (const block of message.content)
        hash
          .update(
            block.type === "text" ? `t${block.text}` : `i${block.mimeType}:${block.data.length}`,
          )
          .update("\0");
    return hash.digest("hex");
  }

  /**
   * Earlier system messages without a memory section a later one no longer
   * shows an entry of. Pi Durable journals each re-read snapshot as a section
   * patch after the first, and a wire that keeps system messages in place
   * would otherwise send an entry the person removed in every later request.
   * The section is dropped whole (the latest carries the current one), which
   * rewrites that message once; additions alone never do.
   */
  function withoutRemovedMemory(messages: readonly Message[]): readonly Message[] {
    let latest = -1;
    for (let index = messages.length - 1; index >= 0; index -= 1) {
      const message = messages[index]!;
      if (
        message.role === "system" &&
        message.sections !== undefined &&
        MEMORY_SECTION_KEY in message.sections
      ) {
        latest = index;
        break;
      }
    }
    if (latest <= 0) return messages;
    const current = (messages[latest] as SystemMessage).sections![MEMORY_SECTION_KEY] ?? null;
    let next: Message[] | undefined;
    for (let index = 0; index < latest; index += 1) {
      const message = messages[index]!;
      if (message.role !== "system") continue;
      const earlier = message.sections?.[MEMORY_SECTION_KEY];
      if (typeof earlier !== "string" || !botMemorySectionRemovedFrom(earlier, current)) continue;
      const { [MEMORY_SECTION_KEY]: _dropped, ...sections } = message.sections!;
      next ??= [...messages];
      next[index] = { ...message, sections };
    }
    return next ?? messages;
  }

  /** Each input with its own `promptTail`, the latest one rendered now if new. */
  async function withPromptTail(messages: readonly Message[]): Promise<readonly Message[]> {
    if (deps.promptTail === undefined) return messages;
    for (let index = messages.length - 1; index >= 0; index -= 1) {
      const key = promptTailKey(messages[index]!);
      if (key === undefined) continue;
      if (!promptTails.has(key)) {
        promptTails.set(key, await deps.promptTail(botId, { toolNames: [...installedToolNames] }));
        while (promptTails.size > MAX_PROMPT_TAILS)
          promptTails.delete(promptTails.keys().next().value!);
      }
      break;
    }
    let next: Message[] | undefined;
    for (let index = 0; index < messages.length; index += 1) {
      const key = promptTailKey(messages[index]!);
      const text = key === undefined ? undefined : promptTails.get(key);
      if (text === undefined || text.length === 0) continue;
      next ??= [...messages];
      next[index] = withAppendedText(messages[index]!, text);
    }
    return next ?? messages;
  }

  /** Stop continuations per run, in this process. */
  const stopContinuations = new Map<string, number>();

  async function runKey(
    api: Pick<DocumentReader, "snapshot"> & { readonly conversationId: ConversationId },
    context: Context,
  ): Promise<string> {
    const live = await api.snapshot(LiveDoc, api.conversationId, context);
    return `${api.conversationId}\0${(live?.run?.inputs ?? []).join(",")}`;
  }

  async function startSession(
    request: { readonly messages: readonly Message[] },
    api: Pick<DocumentReader, "snapshot"> & {
      readonly conversationId: ConversationId;
      readonly taskId: HookApi["taskId"];
    },
    context: Context,
  ): Promise<void> {
    if (sessionStart === "done") return;
    const client = await botHooks();
    const source =
      sessionStart === "compact"
        ? "compact"
        : request.messages.some((message) => message.role === "assistant")
          ? "resume"
          : "startup";
    sessionStart = "done";
    if (client === undefined || !client.has("SessionStart")) return;
    const outcome = await client.dispatch(
      "SessionStart",
      { source },
      {
        idempotencyKey: `SessionStart:bot:${botId}:${String(api.taskId)}`,
        signal: context.abortSignal,
      },
    );
    const text = hookContextText(outcome?.additionalContext);
    sessionContext = text === undefined ? undefined : { runKey: await runKey(api, context), text };
  }

  /** The person's hook context for the run it belongs to, on its latest user message. */
  async function withSessionContext(
    messages: readonly Message[],
    api: Pick<DocumentReader, "snapshot"> & { readonly conversationId: ConversationId },
    context: Context,
  ): Promise<readonly Message[]> {
    if (sessionContext === undefined) return messages;
    if ((await runKey(api, context)) !== sessionContext.runKey) {
      sessionContext = undefined;
      return messages;
    }
    for (let index = messages.length - 1; index >= 0; index -= 1) {
      if (messages[index]?.role !== "user") continue;
      const next = [...messages];
      next[index] = withAppendedText(messages[index]!, sessionContext.text);
      return next;
    }
    return messages;
  }

  function isHumanLanguageInput(input: BotRunInputForJudge): boolean {
    if (input.kind !== "pi.user" && input.kind !== BOT_PERSON_INPUT_KIND) return false;
    const turn = botTurnOf(input.requestId);
    return !(
      turn.botMessage ||
      turn.retiredIngress ||
      turn.peer ||
      turn.intro ||
      turn.routine ||
      input.requestId?.startsWith("wake:")
    );
  }

  /** Capture the latest human-authored non-slash-command sample from this run's inputs. */
  async function captureHumanLanguageSample(
    api: Pick<DocumentReader, "snapshot"> & { readonly conversationId: ConversationId },
    context: Context,
  ): Promise<void> {
    const entries = await readRunInputEntries(api, context).catch(() => undefined);
    if (!entries) return;
    for (let index = entries.length - 1; index >= 0; index -= 1) {
      const input = entries[index]!.input;
      if (!isHumanLanguageInput(input)) continue;
      const sample = sanitizeReplyLanguageSample(input.text);
      if (sample !== undefined) {
        latestHumanLanguageSample = sample;
        return;
      }
    }
  }

  /** One-turn reply-language reminder on the first run after compaction, on its latest user message. */
  async function withPostCompactionLanguageReminder(
    messages: readonly Message[],
    api: Pick<DocumentReader, "snapshot"> & { readonly conversationId: ConversationId },
    context: Context,
  ): Promise<readonly Message[]> {
    const currentRunKey =
      postCompactionLanguagePending || postCompactionLanguageContext !== undefined
        ? await runKey(api, context)
        : undefined;
    if (postCompactionLanguagePending) {
      postCompactionLanguagePending = false;
      postCompactionLanguageContext =
        latestHumanLanguageSample === undefined
          ? undefined
          : {
              runKey: currentRunKey!,
              text: formatReplyLanguageReminder(latestHumanLanguageSample),
            };
    }
    if (postCompactionLanguageContext === undefined) return messages;
    if (currentRunKey !== postCompactionLanguageContext.runKey) {
      postCompactionLanguageContext = undefined;
      return messages;
    }
    for (let index = messages.length - 1; index >= 0; index -= 1) {
      if (messages[index]?.role !== "user") continue;
      const next = [...messages];
      next[index] = withAppendedText(messages[index]!, postCompactionLanguageContext.text);
      return next;
    }
    return messages;
  }

  /**
   * PreToolUse for a call the Bot's rules already allow. Its answer is kept
   * in the call's memo, so a replay or Resume applies it without running the
   * hook again. A stopped turn throws before anything is kept.
   */
  async function preToolHook(
    call: { readonly id: string; readonly name: string; readonly arguments: unknown },
    api: { readonly conversationId: ConversationId; memo: HookApi["memo"] },
    context: Context,
    requestIds: readonly (string | undefined)[],
  ): Promise<PreToolHookMemo | undefined> {
    const client = await botHooks();
    if (client === undefined) return undefined;
    const stored = await api.memo<PreToolHookMemo>(PRE_TOOL_HOOK_MEMO, context);
    if (stored !== undefined) return stored;
    if (!client.has("PreToolUse", call.name)) return undefined;
    const outcome = await client.dispatch(
      "PreToolUse",
      hookToolPayload(call.name, call.arguments, call.id),
      {
        idempotencyKey: toolCallIdempotencyKey(`PreToolUse:bot:${botId}`, call.id, call.arguments),
        signal: context.abortSignal,
      },
    );
    if (context.abortSignal?.aborted) throw new Error("The turn stopped before the hook answered.");
    let answer: PreToolHookMemo = {
      kind: "none",
      text: null,
      context: outcome?.additionalContext ?? null,
    };
    if (outcome?.decision === "deny") {
      answer = { kind: "block", text: hookBlockText(outcome), context: null };
    } else if (outcome?.decision === "ask") {
      answer = deps.hooks!.attended(requestIds)
        ? { kind: "ask", text: hookAskText(outcome), context: outcome.additionalContext ?? null }
        : {
            kind: "block",
            text: `${hookBlockText(outcome)} No one is here to approve it on this turn.`,
            context: null,
          };
    }
    // `allow` and `updatedInput` change nothing: the Bot's rules already decided, on these arguments.
    return api.memo<PreToolHookMemo>(PRE_TOOL_HOOK_MEMO, answer, context);
  }

  /** A Stop hook's next instruction for this run, or undefined to let it end. */
  async function stopHook(
    api: Pick<DocumentReader, "snapshot"> & {
      readonly conversationId: ConversationId;
      readonly taskId: HookApi["taskId"];
      memo: HookApi["memo"];
    },
    context: Context,
  ): Promise<string | undefined> {
    const client = await botHooks();
    if (client === undefined) return undefined;
    const stored = await api.memo<HookTextMemo>(STOP_HOOK_MEMO, context);
    if (stored !== undefined) return stored.text ?? undefined;
    const key = await runKey(api, context);
    const count = stopContinuations.get(key) ?? 0;
    // A stopped turn never continues, and the cap ends a hook that always says "keep going".
    if (
      context.abortSignal?.aborted ||
      count >= MAX_STOP_HOOK_CONTINUATIONS ||
      !client.has("Stop")
    ) {
      stopContinuations.delete(key);
      return undefined;
    }
    const outcome = await client.dispatch(
      "Stop",
      { stop_hook_active: count > 0 },
      { idempotencyKey: `Stop:bot:${botId}:${String(api.taskId)}`, signal: context.abortSignal },
    );
    if (context.abortSignal?.aborted) {
      stopContinuations.delete(key);
      return undefined;
    }
    const kept = await api.memo<HookTextMemo>(
      STOP_HOOK_MEMO,
      { text: hookStopContinuation(outcome) ?? null },
      context,
    );
    if (kept.text === null) {
      stopContinuations.delete(key);
      return undefined;
    }
    stopContinuations.delete(key);
    stopContinuations.set(key, count + 1);
    while (stopContinuations.size > MAX_COUNTED_STOP_RUNS) {
      stopContinuations.delete(stopContinuations.keys().next().value!);
    }
    return kept.text;
  }

  const hooks = [
    hook(GenerationTask, {
      beforeRequest: async (request, api, context) => {
        const owner = await runOwner(api, context);
        const messageExpired = expired(owner);
        if (
          messageExpired &&
          owner.inputs.every(
            (input) => input.invalidBotInput || isBotMessageRequestId(input.requestId),
          )
        )
          return failClosed(api.taskId, context, new Error("This Bot message expired."));
        if (!admitted) {
          const readmission = await deps.readmit(botId);
          if (!readmission.ok) {
            failure = readmission;
            return failClosed(api.taskId, context, new BotAccessChangedError(readmission.reason));
          }
          failure = null;
          admitted = true;
        }
        await startSession(request, api, context);
        await captureHumanLanguageSample(api, context);
        // The step that crossed a spending limit has finished: the run stops
        // before its next request.
        if (deps.spending !== undefined) {
          const refusal = await deps.spending.refusal(botId, await runRequestIds(api, context));
          if (refusal !== undefined)
            return failClosed(api.taskId, context, new BotSpendingLimitError(refusal));
        }
        let messages =
          messageExpired || owner.inputs.length === 0
            ? withoutTools(request.messages, () => true)
            : request.messages;
        // Ingress (`turnAllows`) does not filter the offer: a refused tool
        // stays declared and its call is blocked with the reason, so routine
        // and person turns share one cached tool list.
        messages = withoutTools(messages, withheldUntilDisclosed(messages));
        if (onDemandNames.size > 0)
          messages = withoutTools(messages, withheldUntilLoaded(messages, onDemandNames));
        // Inline images are cut in batches, shared with workspace chats, so
        // earlier messages stay byte-identical between cuts. A text-only Bot
        // keeps its user-image references and still trims inline tool images
        // (for example a Bot switched from a vision model to a text model).
        if (deps.imageInput !== undefined && !(await deps.imageInput(botId))) {
          messages = withImageReferences(messages);
        }
        messages = trimScreenshots(messages);
        messages = withoutRemovedMemory(messages);
        messages = await withPromptTail(messages);
        messages = await withSessionContext(messages, api, context);
        messages = await withPostCompactionLanguageReminder(messages, api, context);
        const finalOwner = await runOwner(api, context);
        const finalExpired = expired(finalOwner);
        if (finalExpired || finalOwner.inputs.length === 0) {
          if (
            finalExpired &&
            finalOwner.inputs.every(
              (input) => input.invalidBotInput || isBotMessageRequestId(input.requestId),
            )
          )
            return failClosed(api.taskId, context, new Error("This Bot message expired."));
          messages = withoutTools(messages, () => true);
        }
        return messages === request.messages ? undefined : { messages };
      },
      afterResponse: async (message, api, context) => {
        if (deps.spending === undefined) return;
        try {
          await deps.spending.record(botId, await runRequestIds(api, context), message);
        } catch {
          // Spending that cannot be attributed must never fail the reply.
        }
      },
      onYield: async (message, api, context) => {
        // A Stop hook may keep the run going; the answer is final only when it
        // doesn't. A reply cut off at the length limit isn't the Bot stopping.
        const continuation =
          message.stopReason === "stop" ? await stopHook(api, context) : undefined;
        if (continuation !== undefined) return { kind: "continue", continue: continuation };
        await deps.peerReply?.(botId, message, String(api.taskId));
        // The review decides later whether to run; the answer never waits on it.
        try {
          if (!botExecutionScope(botId)?.claim.peer) deps.afterReply?.(botId);
        } catch {
          // A review that cannot be scheduled must never affect the reply.
        }
        return undefined;
      },
    }),
    hook(CompactionTask, {
      beforeCompact: async (compaction, api, context) => {
        // Track post-compaction language anchoring independent of user-configured hooks.
        postCompactionLanguagePending = true;
        postCompactionLanguageContext = undefined;
        // Observe-only: a Pi Durable compaction takes no extra instructions.
        const client = await botHooks();
        if (client !== undefined) {
          client.observe(
            "PreCompact",
            {
              trigger: compaction.reason === "manual" ? "manual" : "auto",
              aiden_reason: compaction.reason,
            },
            { idempotencyKey: `PreCompact:bot:${botId}:${String(api.taskId)}` },
          );
          if (sessionStart === "done") sessionStart = "compact";
        }
        const conversation = await harness
          ?.conversation(api.conversationId, context)
          .catch(() => undefined);
        if (
          latestHumanLanguageSample === undefined &&
          conversation !== undefined &&
          compaction.entries.length > 0
        ) {
          const provenance = await memoryProvenance(conversation, {
            floor: compaction.entries[0]?.id,
            ...(context.abortSignal === undefined ? {} : { signal: context.abortSignal }),
          }).catch(() => undefined);
          if (provenance !== undefined) {
            latestHumanLanguageSample = selectReplyLanguageSample(compaction.entries, provenance);
          }
        }
        if (deps.beforeCompact === undefined) return undefined;
        const offered = await memoryOffered(api, context).catch(() => false);
        return deps.beforeCompact(
          botId,
          compaction,
          { memoryOffered: offered, ...(conversation === undefined ? {} : { conversation }) },
          context,
        );
      },
    }),
    hook(ToolTask, {
      beforeTool: (call, api, context) => authorizeTool(call, api, context),
      afterTool: async (call, result, api, context) => {
        const key = String(api.taskId),
          executed = executedApprovals.get(key);
        executedApprovals.delete(key);
        executionApprovals.delete(key);
        ordinaryExecutions.delete(key);
        // Pi Durable 1.5 also runs afterTool on the error results it writes
        // itself; the tool never ran, so PostToolUse stays out of those.
        if (harnessWrittenToolResult(result)) return undefined;
        if (!result.isError && deps.toolFinished && mcpAppCaptureToken(result.details)) {
          let requestIds: readonly (string | undefined)[] = [];
          try {
            requestIds = await runRequestIds(api, context);
          } catch {
            // Unknown inputs count as nobody here: the app waits for Open app.
          }
          try {
            deps.toolFinished(botId, call.id, result.details, requestIds);
          } catch {
            // An app is extra; it never fails the tool call.
          }
        }
        const hint =
          executed && !result.isError ? await settledHint(executed, api, context) : undefined;
        const additions = [
          await hookAdditions(call, result, api, context),
          hint === undefined ? undefined : `\n\n${hint}`,
        ].filter((text): text is string => text !== undefined);
        if (additions.length === 0 || !Array.isArray(result.output)) return undefined;
        return {
          ...result,
          output: [...result.output, ...additions.map((text) => ({ type: "text" as const, text }))],
        };
      },
    }),
  ];

  /* Codemode: the tools installed by the latest refresh that scripts may call. */
  let scriptable: readonly BotToolEntry[] = [];
  let sandbox: CodemodeSandboxBase | undefined;
  let codemode: Extension | undefined;

  /** Pi Durable's codemode over the Bot's tools: replay-safe, each call a nested tool call. */
  function codemodeExtension(): Extension {
    sandbox ??=
      deps.codemodeSandbox?.() ??
      new CodemodeSandbox({ memoryLimitBytes: BOT_SCRIPT_MEMORY_BYTES });
    codemode ??= createCodemodeExtension({
      sandbox,
      models: false,
      inlineBudget: BOT_SCRIPT_INLINE_BUDGET,
    });
    return codemode;
  }

  function build(tools: readonly DurableTool[]): Extension {
    return defineExtension({
      name: BOT_EXTENSION_NAME,
      tools,
      sections: BOT_SECTION_KEYS.map((key, index) =>
        key === MEMORY_SECTION_KEY
          ? section(
              key,
              async () => {
                if (deps.memorySection === undefined) return undefined;
                // The guidance follows the declaration, not the turn's ingress:
                // a routine or Bot-message turn keeps the same system text and
                // its bot_memory call is refused in `authorizeTool`.
                const text = await deps.memorySection(botId, {
                  memoryOffered: installedToolNames.has(MEMORY_TOOL_NAME),
                });
                return text.length === 0 ? undefined : text;
              },
              { tag: false },
            )
          : section(
              key,
              () => {
                const text = sections[index];
                return text === undefined || text.length === 0 ? undefined : text;
              },
              { tag: false },
            ),
      ),
      hooks,
    });
  }

  registry.install(build([]));

  return Object.assign(registry, {
    async refresh(turn: BotTurnContext = {}) {
      const bot = await deps.loadBot(botId);
      const current = await deps.currentTools(bot, turn);
      planAdmissionAvailable = current.some((entry) => entry.admitPlan !== undefined);
      // Rarely used tools are installed but declared only once loaded (see `on-demand-tools.ts`).
      const loading = createOnDemandTools(
        current.map(({ tool }) => tool),
        BOT_ON_DEMAND_TOOL_NAMES,
      );
      onDemandNames = new Set(loading?.onDemand.map(({ name }) => name) ?? []);
      const offered: BotToolEntry[] = loading
        ? [...current, { tool: loading.loader, replay: "safe" }]
        : [...current];
      // The sections describe the Bot's own tools; connection tools stay declared, so their guidance stays in the prompt.
      const nextSections = await deps.systemSections(bot, {
        toolNames: offered.map(({ tool }) => tool.name),
      });
      // The memory section renders per request; the rest are fixed per refresh.
      sections = nextSections.slice(0, BOT_SECTION_KEYS.length - 1);
      scriptable = offered.some(({ tool }) => tool.name === BOT_CODEMODE_TOOL_NAME)
        ? []
        : offered.filter(scriptCallable);
      installedToolNames = new Set([
        ...offered.map(({ tool }) => tool.name),
        ...(scriptable.length > 0 ? [BOT_CODEMODE_TOOL_NAME] : []),
      ]);
      const tools = offered.map((entry): DurableTool => {
        const { tool, replay, mcp, bind, admitPlan } = entry;
        // Rebuild call context using the current execution API, including recovery,
        // because an unsafe tool's old HookApi is no longer live after intent.
        const executionCall = async (
          api: ToolHookApi & { callId: string },
          args: unknown,
          context: Context,
        ): Promise<ToolHookCall> => ({
          type: "toolCall",
          id: api.callId,
          name: tool.name,
          arguments: args as ToolHookCall["arguments"],
          ...((await api.memo<boolean>(NESTED_EXECUTION_MEMO, context))
            ? { parent: { taskId: api.taskId, callId: api.callId } }
            : {}),
        });
        const adapted = adaptAidenTool(tool, {
          assertRunActive: assertLive,
          replay: mcp ? "unsafe" : replay,
          ...(bind === undefined ? {} : { bind, runRequestIds, runInputIds }),
          ...{
            prepareExecution: async (api, context, args) => {
              const key = String(api.taskId);
              if (
                !ordinaryExecutions.has(key) &&
                !executionApprovals.has(key) &&
                ((await api.memo<boolean>(PLAN_EXECUTION_MEMO, context)) ||
                  (await api.memo<boolean>("aiden.execution.approval", context)))
              ) {
                // Safe recovery skips beforeTool. Restore authorization before
                // entering the fence, so authority is fresh after onAllow.
                const result = await authorizeTool(
                  await executionCall(api, args, context),
                  api,
                  context,
                );
                if (result?.block) throw new Error(result.block);
                if (!executionApprovals.has(key)) ordinaryExecutions.add(key);
              }
              let authorization = executionApprovals.get(key);
              if (
                authorization?.argsFingerprint &&
                (authorization.argsFingerprint !== approvalHash(args) ||
                  (await currentExecutionApproval(tool.name, api, args, context))
                    ?.authorizationFingerprint !==
                    authorization.approval.evidence?.authorizationFingerprint)
              ) {
                const result = await authorizeTool(
                  await executionCall(api, args, context),
                  api,
                  context,
                  true,
                );
                if (result?.block) throw new Error(result.block);
                authorization = executionApprovals.get(key);
              }
              if (
                authorization?.approval.planRulesCurrent &&
                !(await authorization.approval.planRulesCurrent())
              ) {
                authorization.invalid = true;
              }
            },
            admitEffect: async <T>(
              api: ToolExecutionApi,
              context: Context,
              args: unknown,
              start: () => Promise<T>,
            ) => {
              const key = String(api.taskId);
              const owner = await runOwner(api, context);
              if (owner.inputs.length === 0)
                throw new Error("This tool is not available without an active input.");
              const effectRequestIds = owner.inputs.map((input) => input.requestId);
              if (deps.turnAllows && !deps.turnAllows(tool.name, effectRequestIds)) {
                throw new Error(turnRefusal(tool.name, effectRequestIds));
              }
              const guardedStart = () => {
                context.abortSignal?.throwIfAborted();
                if (expired(owner))
                  throw new Error("This Bot message expired. No further actions can run.");
                return start();
              };
              const authorization = executionApprovals.get(key);
              if (authorization?.invalid) return { admitted: false as const };
              const approval = authorization?.approval;
              if (
                authorization?.argsFingerprint &&
                (authorization.argsFingerprint !== approvalHash(args) ||
                  (await currentExecutionApproval(tool.name, api, args, context))
                    ?.authorizationFingerprint !== approval?.evidence?.authorizationFingerprint)
              )
                return { admitted: false as const };
              if (approval?.planPermit) {
                if (approval.planOperation?.(args) !== approval.planPermit.operationFingerprint)
                  return { admitted: false as const };
                if (!admitPlan) return { admitted: false as const };
                return admitPlan(approval.planPermit, guardedStart);
              }
              return { admitted: true as const, started: guardedStart() };
            },
            reauthorize: async (api, context, args) => {
              const result = await authorizeTool(
                await executionCall(api, args, context),
                api,
                context,
                true,
              );
              if (result?.block) throw new Error(result.block);
              ordinaryExecutions.add(String(api.taskId));
            },
            settled: (api) => {
              executionApprovals.delete(String(api.taskId));
              ordinaryExecutions.delete(String(api.taskId));
            },
          },
        });
        // Only the scriptable tools resolve for a script's calls.
        return scriptable.includes(entry) ? adapted : { ...adapted, callers: ["model"] };
      });
      registry.install(build(tools));
      if (scriptable.length > 0) registry.install(codemodeExtension());
      else if (codemode !== undefined) registry.uninstall(codemode);
    },
    admissionFailure() {
      return failure;
    },
    attachHarness(next: Harness) {
      harness = next;
    },
    fork() {
      const child = createBotRegistry(botId, {
        ...deps,
        codemodeSandbox: () =>
          (sandbox ??=
            deps.codemodeSandbox?.() ??
            new CodemodeSandbox({ memoryLimitBytes: BOT_SCRIPT_MEMORY_BYTES })),
      });
      if (harness) child.attachHarness(harness);
      return child;
    },
  });
}
