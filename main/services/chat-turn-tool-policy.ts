// Which tools a workspace chat declares, and which calls a given turn refuses.
//
// A chat declares the same tools on every turn so the cached prefix holds
// (.memory/pi-runtime-and-prompt-cache.md). What differs from turn to
// turn is who is there: an unattended follow-up has nobody to approve or
// watch, a paired device cannot show some results, and inline visuals On
// request draw only after /visualize. Those turns keep the declaration and
// refuse the call in `beforeToolCall`, before any access check, approval or
// execution, with a reason that names the condition.
//
// A workspace chat turn main starts on its own (the turn a settled run owes
// its chat, an unattended follow-up) has no window on this computer. It
// declares what a turn in the chat's window declares, so the chat's tool list
// is the same whoever started the turn, and refuses every call that needs the
// window: Computer Use, hooks, questions, the to-do list, the advisor, the
// browser, simulators, Aiden's settings tools and the design canvas.
//
// Some refusals depend on a call's arguments, not just the tool's name: a
// woken turn may list and cancel check-backs but not set one. Those are rows
// in `TURN_ARGS_REFUSAL_RULES`, read by `chatTurnArgsToolRefusal`.

import type { InlineVisualsMode } from "../../renderer/shared/appearance.js";
import { ASK_USER_QUESTION_TOOL_NAME } from "../../renderer/shared/ask-user-question.js";
import { CHECK_BACK_TOOL_NAME } from "../../renderer/shared/check-backs.js";
import { CHILD_CHATS_TOOL_NAME } from "../../renderer/shared/child-chats.js";
import { subagentBackgroundEnabled } from "./subagents/feature-flag.js";
import { WORKSPACE_ARTIFACT_TOOL_NAME } from "../../renderer/shared/workspace-artifacts.js";
import { COMPUTER_USE_TOOL_NAME } from "./computer-use/tool.js";
import { approvalAllowableAwayFromOwner } from "./chat-owed-turn-prompts.js";
import {
  generativeUiUnavailableReason,
  VISUALIZE_GUIDE_TOOL_NAME,
} from "./generative-ui-extension.js";
import { GENERATIVE_UI_TOOL_NAMES } from "../../renderer/shared/generative-ui.js";
import {
  HOOKS_TOOL_NAME,
  hooksToolUnavailableReason,
  offersHooksTool,
  type HooksToolSurface,
} from "./hooks-tool.js";
import { TODO_TOOL_NAME } from "./rpiv-todo/contract.js";
import { PROPOSE_GOAL_TOOL_NAME } from "../../renderer/shared/goal.js";

const FORM_FILL_TOOL_NAME = "form_fill";
const SUBAGENT_TOOL_NAME = "subagent";
/** advisor-runtime.ts; named here so the policy does not load the advisor runtime. */
const ADVISOR_TOOL_NAME = "advisor";

/** The inline visual tools and their guide: what a turn may declare from the start. */
const VISUAL_TOOL_NAMES: readonly string[] = [
  ...GENERATIVE_UI_TOOL_NAMES,
  VISUALIZE_GUIDE_TOOL_NAME,
];

/**
 * The on-demand visual tools a run declares from the start instead of waiting
 * for `load_tools`: on a /visualize turn and in design mode, so the first
 * visual needs no load step, and on every ACP harness turn. An agent harness
 * reaches Aiden's tools through the MCP bridge, which cannot tell the agent
 * its tool list changed, so a tool loaded mid-turn may never reach it. Design
 * mode and harness chats preload on every turn, so their tool list stays one
 * list. Only tools the chat has are declared: with inline visuals Off, or on
 * a surface without them, these names match nothing.
 */
export function preloadedVisualToolNames(turn: {
  visualize: boolean;
  designCanvas: boolean;
  agentHarness: boolean;
}): readonly string[] {
  return turn.visualize || turn.designCanvas || turn.agentHarness ? VISUAL_TOOL_NAMES : [];
}

/** The chat's own surface: fixed for every turn of the chat. */
export type ChatToolSurface = Omit<HooksToolSurface, "unattended" | "remoteAudience">;

/** Who and what this one turn serves. */
export interface ChatTurnAudience {
  /** Nobody is watching: an unattended follow-up. */
  unattended: boolean;
  /** A phone or paired Mac sent the turn and sees its results. */
  remoteAudience: boolean;
  /** The paired device that sent the turn cannot answer a question prompt. */
  questionPromptsUnavailable?: boolean;
  inlineVisuals?: InlineVisualsMode;
  /** The person used /visualize in this turn. */
  visualize: boolean;
  /**
   * Main started this workspace chat turn and no window on this computer
   * owns it (`windowlessChatTurn`): calls that need the window are refused.
   */
  windowless?: boolean;
  /**
   * A windowless turn that answers the person's own queued message (the turn
   * a settled run owed the chat): the person started it, so it may set a
   * check-back. A turn answering a notice never is.
   */
  answersPerson?: boolean;
  /**
   * Window-dependent tools this turn declared from its runtime sources (the
   * browser, simulators, Aiden's settings tools, the design canvas). Read on
   * each call, so names added after the refusal is built count.
   */
  windowOnlyToolNames?: ReadonlySet<string>;
  /**
   * A round of a goal the person started: attended, but Aiden began it. It
   * may not set promises for later (check-backs) or start work that outlives it.
   */
  goalRound?: boolean;
  /**
   * A lead chat sent this turn into a chat it started: the lead's agent, not
   * the person, began it, so it is Aiden-started like a goal round.
   */
  leadChatTurn?: boolean;
  /**
   * A scheduled task's run (on its schedule, from a trigger, or Run now),
   * whatever its usage source: Aiden started it, not the person.
   */
  scheduledRun?: boolean;
  /**
   * Main started this turn to resume one workflow the person asked to resume
   * (Resume, or auto-resume on reopen). Its `subagent` call with exactly
   * `{ action: "resume_workflow", workflowId }` for that workflow passes the
   * turn rules; every other launch stays refused like any unattended turn's.
   */
  workflowResumeGrant?: string;
}

/** What a generation's execution options say about who the turn serves. */
export interface ChatTurnAudienceOptions {
  unattended?: boolean;
  visualAudience?: "remote";
  questionPromptsUnavailable?: boolean;
  windowless?: boolean;
  answersPerson?: boolean;
  goalRound?: boolean;
  leadChatTurn?: boolean;
  scheduledRun?: boolean;
  workflowResumeGrant?: string;
}

/** What the turn's own parameters say about inline visuals. */
export interface ChatTurnAudienceParams {
  inlineVisuals?: InlineVisualsMode;
  visualize?: boolean;
}

/**
 * A windowless turn answers the person when the screened prompt it answers is
 * a message the person wrote (queued while the chat's previous run went). A
 * turn answering a notice (a finished job, a check-back) is not the person's,
 * so it can't set check-backs of its own.
 */
export function screenedPromptAnswersPerson(
  messages: readonly { id: string; role: string; notice?: unknown }[],
  screenedPrompt: { messageId: string } | undefined,
): boolean {
  if (screenedPrompt === undefined) return false;
  return messages.some(
    (message) =>
      message.id === screenedPrompt.messageId && message.role === "user" && !message.notice,
  );
}

/** The turn's audience, from the generation's options and parameters. */
export function chatTurnAudienceFor(
  options: ChatTurnAudienceOptions,
  params: ChatTurnAudienceParams,
): ChatTurnAudience {
  return {
    unattended: options.unattended === true,
    remoteAudience: options.visualAudience === "remote",
    questionPromptsUnavailable: options.questionPromptsUnavailable === true,
    ...(params.inlineVisuals ? { inlineVisuals: params.inlineVisuals } : {}),
    visualize: params.visualize === true,
    ...(options.windowless === true ? { windowless: true } : {}),
    ...(options.windowless === true && options.answersPerson === true && options.unattended !== true
      ? { answersPerson: true }
      : {}),
    ...(options.goalRound === true ? { goalRound: true } : {}),
    ...(options.leadChatTurn === true ? { leadChatTurn: true } : {}),
    ...(options.scheduledRun === true ? { scheduledRun: true } : {}),
    ...(options.workflowResumeGrant !== undefined
      ? { workflowResumeGrant: options.workflowResumeGrant }
      : {}),
  };
}

/** Who started a turn, as the client sees its owner. */
export interface ChatTurnOwnerScope {
  /** A desktop window on this computer owns the turn. */
  window: boolean;
  /** A paired phone or Mac sent the turn. */
  remote: boolean;
  usageSource?: string;
  interactionSurface?: string;
  assistantMode: boolean;
  botBound: boolean;
}

/**
 * A workspace chat turn main started with no window or paired device behind
 * it: the turn a settled run owes its chat, or an unattended follow-up.
 * Bots, the Assistant, Telegram and scheduled runs keep their own tool
 * policies and are never windowless chat turns.
 */
export function windowlessChatTurn(scope: ChatTurnOwnerScope): boolean {
  return (
    !scope.window &&
    !scope.remote &&
    scope.usageSource === "chat" &&
    scope.interactionSurface !== "telegram" &&
    !scope.assistantMode &&
    !scope.botBound
  );
}

/**
 * Whether the turn declares the tools a window on this computer offers. A
 * windowless chat turn declares them too, and refuses their calls.
 */
export function declaresWindowTools(scope: ChatTurnOwnerScope): boolean {
  return scope.window || windowlessChatTurn(scope);
}

/**
 * Whether the turn declares Aiden's settings and scheduling tools: a turn a
 * person can attend (no Bot, an Assistant only when attended, never
 * Telegram) that may schedule, and that a window on this computer or a
 * paired device owns, or that declares a window's tools without one.
 */
export function declaresAppTools(
  scope: ChatTurnOwnerScope,
  turn: { attendedAssistant: boolean; schedulingAllowed: boolean },
): boolean {
  return (
    !scope.botBound &&
    (!scope.assistantMode || turn.attendedAssistant) &&
    scope.interactionSurface !== "telegram" &&
    turn.schedulingAllowed &&
    (declaresWindowTools(scope) || scope.remote)
  );
}

/** The tools a windowless chat turn refuses by name, whatever its sources declared. */
const WINDOW_TOOL_NAMES: ReadonlySet<string> = new Set([
  COMPUTER_USE_TOOL_NAME,
  FORM_FILL_TOOL_NAME,
  HOOKS_TOOL_NAME,
  ASK_USER_QUESTION_TOOL_NAME,
  TODO_TOOL_NAME,
  ADVISOR_TOOL_NAME,
]);

/** A per-turn refusal: the reason a call cannot run in this turn, or undefined. */
export type TurnToolRefusal = (name: string, args: unknown) => string | undefined;

/**
 * One refusal from several: the first that refuses the call gives its reason.
 * The list is read on each call, so refusals added after this is built count.
 */
export function firstTurnToolRefusal(refusals: readonly TurnToolRefusal[]): TurnToolRefusal {
  return (name, args) => {
    for (const refusal of refusals) {
      const reason = refusal(name, args);
      if (reason) return reason;
    }
    return undefined;
  };
}

/** What decides whether a chat turn is offered `child_chats` (Phase 5, D3). */
export interface ChildChatsOfferInput {
  /** The follow-through checks run for this chat (a workspace chat with a window or device behind it). */
  followThroughAvailable: boolean;
  /**
   * A Temporary chat (Floating Quick Chat, not yet saved or attached): its
   * window can't show started chats, and an unsaved one is deleted at the next
   * launch while its started chats would live on.
   */
  temporary: boolean;
  /** The chat is in a workspace. */
  workspace: boolean;
  /**
   * The chat's record as far as the offer reads it, or undefined when it
   * couldn't be read. A chat another chat started never starts chats (depth 1).
   */
  lineage: { startedBy?: unknown } | undefined;
  /** Settings → Chats keeps the feature on. */
  enabled: boolean;
  /** This computer supports it (`hostPlatformCapabilities().childChats`). */
  hostSupports: boolean;
  /** Tools the turn's caller excluded, such as an outside MCP app's turns. */
  excludedToolNames?: ReadonlySet<string>;
}

/** Whether this chat turn declares `child_chats`. */
export function offersChildChats(input: ChildChatsOfferInput): boolean {
  return (
    input.followThroughAvailable &&
    !input.temporary &&
    input.workspace &&
    input.lineage !== undefined &&
    input.lineage.startedBy === undefined &&
    input.enabled &&
    input.hostSupports &&
    input.excludedToolNames?.has(CHILD_CHATS_TOOL_NAME) !== true
  );
}

/**
 * Whether a windowless turn refuses `name` because only the chat's own window
 * can run or approve it: the browser, Computer Use and the other window tools,
 * or (in a goal round) an approval only the window can give. A goal round that
 * hits one offers Continue here, so a round on screen can do it.
 */
export function refusedForWantOfWindow(turn: ChatTurnAudience, name: string): boolean {
  if (turn.windowless !== true) return false;
  if (WINDOW_TOOL_NAMES.has(name) || turn.windowOnlyToolNames?.has(name) === true) return true;
  return turn.goalRound === true && !approvalAllowableAwayFromOwner(name);
}

/** Declarations that depend on the chat alone, never on the turn's audience. */
export function chatToolOffers(surface: ChatToolSurface): { hooks: boolean } {
  return { hooks: offersHooksTool({ ...surface, unattended: false, remoteAudience: false }) };
}

/** A call this turn cannot run, with the reason the model reads, or undefined. */
export function chatTurnToolRefusal(
  surface: ChatToolSurface,
  turn: ChatTurnAudience,
): (name: string) => string | undefined {
  const hooksSurface: HooksToolSurface = {
    ...surface,
    unattended: turn.unattended,
    remoteAudience: turn.remoteAudience,
  };
  const visuals = { onRequest: turn.inlineVisuals === "on_request", visualize: turn.visualize };
  return (name) => {
    const hooks = hooksToolUnavailableReason(name, hooksSurface);
    if (hooks) return hooks;
    if (turn.unattended && (name === COMPUTER_USE_TOOL_NAME || name === FORM_FILL_TOOL_NAME)) {
      return `${name} is not available in this turn: nobody is watching this follow-up to grant Computer Use. Describe what you would do on screen instead.`;
    }
    if (turn.remoteAudience && (name === COMPUTER_USE_TOOL_NAME || name === FORM_FILL_TOOL_NAME)) {
      return `${name} is not available in this turn: the request came from a paired device, and Computer Use is granted only on this computer. Describe what you would do on screen instead.`;
    }
    if (turn.questionPromptsUnavailable === true && name === ASK_USER_QUESTION_TOOL_NAME) {
      return `${ASK_USER_QUESTION_TOOL_NAME} is not available in this turn: the paired device that sent it cannot show question prompts. Ask your question in your reply instead.`;
    }
    if (refusedForWantOfWindow(turn, name)) {
      if (turn.goalRound === true) {
        return `${name} is not available in this round: the chat isn't open on screen, and this tool needs the chat's own window. Say in your reply what you would do with it; the next round can use it once the person opens the chat and presses Continue here.`;
      }
      return `${name} is not available in this turn: Aiden started this turn itself and no window owns it, and this tool needs the chat's own window. Say in your reply what you would do with it.`;
    }
    if (turn.remoteAudience && name === WORKSPACE_ARTIFACT_TOOL_NAME) {
      return `${WORKSPACE_ARTIFACT_TOOL_NAME} is not available in this turn: the request came from a paired device, which cannot show workspace artifacts. Open the chat on this computer to create, refresh or run one.`;
    }
    return generativeUiUnavailableReason(name, visuals);
  };
}

// ── Refusals that read a call's arguments ──────────────────────────────────

/**
 * One (tool, arguments) refusal: in turns `turns` matches, a call to `tool`
 * whose arguments `args` matches is refused with `reason`. Adding a rule is
 * one row in `TURN_ARGS_REFUSAL_RULES`.
 */
export interface TurnArgsRefusalRule {
  tool: string;
  /** Which turns the rule applies to. */
  turns: (turn: ChatTurnAudience) => boolean;
  /** Which calls of `tool` it refuses. */
  args: (args: Record<string, unknown>) => boolean;
  /** What the model reads; it names the condition and what to do instead. */
  reason: string;
}

/** Matches a call whose `key` argument is one of `values`, e.g. `argIs("action", "set")`. */
export function argIs(
  key: string,
  ...values: readonly unknown[]
): (args: Record<string, unknown>) => boolean {
  return (args) => values.includes(args[key]);
}

/**
 * A turn nobody started on purpose: an unattended follow-up, a windowless
 * turn that isn't answering the person's own queued message, a goal round,
 * a lead chat's turn in a chat it started, or a scheduled task's run (Run now
 * included).
 */
export function aidenStartedTurn(turn: ChatTurnAudience): boolean {
  return (
    turn.unattended ||
    (turn.windowless === true && turn.answersPerson !== true) ||
    turn.goalRound === true ||
    turn.leadChatTurn === true ||
    turn.scheduledRun === true
  );
}

/**
 * A workspace chat turn the person wrote: neither one Aiden started nor a run
 * another feature owns (a scheduled task, Telegram, a side run), which keeps
 * its own audience even when it posts into a chat. Desktop and paired-device
 * turns leave `usageSource` unset; it means "chat".
 */
export function personWroteChatTurn(
  usageSource: string | undefined,
  turn: ChatTurnAudience,
): boolean {
  return (usageSource === undefined || usageSource === "chat") && !aidenStartedTurn(turn);
}

/** Subagent roles that only read: everything but the implementer. */
const READ_ONLY_SUBAGENT_ROLES: ReadonlySet<string> = new Set(["scout", "planner", "reviewer"]);

function asRecord(value: unknown): Record<string, unknown> | undefined {
  return typeof value === "object" && value !== null && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : undefined;
}

/** Capabilities that change something or start more helpers: writes, shell, mutating connectors, nesting. */
function capabilitiesWrite(value: unknown): boolean {
  const capabilities = asRecord(value);
  if (!capabilities) return false;
  const mutations = capabilities.mcpMutations;
  return (
    capabilities.workspaceWrite === true ||
    capabilities.shell === true ||
    capabilities.delegate === true ||
    (Array.isArray(mutations) && mutations.length > 0)
  );
}

/** Subagent actions that only inspect or steer/stop existing runs without launching new background wakeups. */
const SUBAGENT_READ_OR_CONTROL_ACTIONS: ReadonlySet<string> = new Set([
  "list",
  "status",
  "wait",
  "stop",
  "steer",
]);

/** Subagent actions that start a new background wakeup or convert a run into one. */
const SUBAGENT_BACKGROUND_LAUNCH_ACTIONS: ReadonlySet<string> = new Set([
  "retry",
  "resume",
  "detach",
]);

/**
 * A `subagent` run that may change something: any task in a role other than
 * scout, planner or reviewer, or a batch or task asking for writes, shell,
 * mutating connectors or nesting. Read/control actions (`list`, `status`,
 * `wait`, `stop`, `steer`) do not start writing helpers.
 */
export function subagentCallMayWrite(args: Record<string, unknown>): boolean {
  if (typeof args.action === "string" && SUBAGENT_READ_OR_CONTROL_ACTIONS.has(args.action)) {
    return false;
  }
  if (typeof args.action === "string" && SUBAGENT_BACKGROUND_LAUNCH_ACTIONS.has(args.action)) {
    return true;
  }
  if (capabilitiesWrite(args.capabilities)) return true;
  const tasks = Array.isArray(args.tasks) ? args.tasks : [];
  return tasks.some((entry) => {
    const task = asRecord(entry);
    if (!task) return false;
    return (
      typeof task.role !== "string" ||
      !READ_ONLY_SUBAGENT_ROLES.has(task.role) ||
      capabilitiesWrite(task.capabilities)
    );
  });
}

/**
 * Whether a `subagent` call would launch new background work (or detach an
 * existing foreground run into a background wakeup source). Because Aiden's
 * default `execution` is `"background"`, omitted `execution` on `run` counts
 * as a background launch and fails closed on Aiden-started turns.
 */
export function subagentCallLaunchesBackground(args: Record<string, unknown>): boolean {
  const action = args.action;
  if (typeof action === "string" && SUBAGENT_READ_OR_CONTROL_ACTIONS.has(action)) {
    return false;
  }
  if (typeof action === "string" && SUBAGENT_BACKGROUND_LAUNCH_ACTIONS.has(action)) {
    return true;
  }
  if (action !== undefined && action !== "run") {
    return true;
  }
  if (args.execution === "foreground") return false;
  if (args.execution === "background") return true;
  // When `execution` is omitted, it defaults to background only while background
  // subagents are enabled; during `AIDEN_SUBAGENT_BACKGROUND_ENABLED=0` rollback,
  // omitted `execution` is foreground so read-only scouts in goal rounds still work.
  return subagentBackgroundEnabled();
}

export const TURN_ARGS_REFUSAL_RULES: readonly TurnArgsRefusalRule[] = [
  {
    tool: PROPOSE_GOAL_TOOL_NAME,
    turns: (turn) => aidenStartedTurn(turn) || turn.remoteAudience,
    args: () => true,
    reason:
      `${PROPOSE_GOAL_TOOL_NAME} is not available in this turn: Aiden started it (a keep-going round or a follow-up), or a paired device sent it, and a goal is suggested only to the person at this computer. ` +
      "Carry on with the work; say in your reply if you think a goal would help.",
  },
  {
    tool: CHECK_BACK_TOOL_NAME,
    turns: aidenStartedTurn,
    args: argIs("action", "set"),
    reason:
      `${CHECK_BACK_TOOL_NAME} cannot set a check-back in this turn: Aiden started it, not the person, and a check-back set here could chain into another. ` +
      "Finish what you can now, or say in your reply what is still left to check. list and cancel still work.",
  },
  {
    tool: SUBAGENT_TOOL_NAME,
    turns: (turn) => turn.unattended,
    args: (args) =>
      !(typeof args.action === "string" && SUBAGENT_READ_OR_CONTROL_ACTIONS.has(args.action)),
    reason:
      `${SUBAGENT_TOOL_NAME} cannot launch, retry, resume, or detach helpers in an unattended follow-up turn: nobody is watching to approve or break wakeup loops. ` +
      "list, status, wait, stop, and steer still work on existing helpers; do the remaining work yourself or report what is left.",
  },
  {
    tool: SUBAGENT_TOOL_NAME,
    turns: (turn) => turn.goalRound === true,
    args: subagentCallMayWrite,
    reason:
      `${SUBAGENT_TOOL_NAME} can only run read-only helpers in a keep-going round: scout, planner or reviewer, without workspace writes, shell, mutating connectors or nesting. ` +
      "Make the change yourself in this round, or delegate only the reading.",
  },
  {
    tool: SUBAGENT_TOOL_NAME,
    turns: aidenStartedTurn,
    args: subagentCallLaunchesBackground,
    reason:
      `${SUBAGENT_TOOL_NAME} cannot launch background helpers (or retry, resume, or detach into the background) in a turn Aiden started, to prevent wakeup loops. ` +
      'Pass execution: "foreground" for bounded synchronous read-only helpers when allowed, or use list, status, wait, stop, and steer on existing helpers.',
  },
  {
    tool: CHILD_CHATS_TOOL_NAME,
    turns: aidenStartedTurn,
    args: argIs("action", "start"),
    reason:
      `${CHILD_CHATS_TOOL_NAME} cannot start chats in this turn: starting chats needs the person here, and Aiden started this turn. ` +
      "list, read, wait, send and stop still work; say in your reply what you would start.",
  },
];

/**
 * The one call a workflow resume turn was started for: `resume_workflow` with
 * exactly the granted workflow and no other fields.
 */
function resumesGrantedWorkflow(
  turn: ChatTurnAudience,
  name: string,
  args: Record<string, unknown>,
): boolean {
  return (
    turn.workflowResumeGrant !== undefined &&
    name === SUBAGENT_TOOL_NAME &&
    args.action === "resume_workflow" &&
    args.workflowId === turn.workflowResumeGrant &&
    Object.keys(args).length === 2
  );
}

/**
 * A call this turn refuses because of its arguments, with the reason the
 * model reads, or undefined. Runs with the name-only refusals through
 * `firstTurnToolRefusal`.
 */
export function chatTurnArgsToolRefusal(
  turn: ChatTurnAudience,
  rules: readonly TurnArgsRefusalRule[] = TURN_ARGS_REFUSAL_RULES,
): TurnToolRefusal {
  return (name, args) => {
    const values =
      typeof args === "object" && args !== null && !Array.isArray(args)
        ? (args as Record<string, unknown>)
        : {};
    if (resumesGrantedWorkflow(turn, name, values)) return undefined;
    for (const rule of rules) {
      if (rule.tool === name && rule.turns(turn) && rule.args(values)) return rule.reason;
    }
    return undefined;
  };
}
