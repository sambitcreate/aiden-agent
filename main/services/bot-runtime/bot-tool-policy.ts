import {
  BOT_CHAT_ENDING_REQUEST_PREFIX,
  BOT_WORKSPACE_CHATS_TOOL_NAME,
} from "../../../renderer/shared/bot-workspace-chats.js";
import { calendarWatchCallAllowed } from "../bot-routine-events/connector-calendar-policy.js";
import {
  BOT_CHAT_BRIDGE_REQUEST_PREFIX,
  BOT_MESSAGE_TOOL_NAME,
  botMessageChainOf,
  botMessageTurnOf,
  isBotMessageRequestId,
} from "../../../renderer/shared/bot-messages.js";
import {
  BOT_PLAN_STEP_TOOL_NAME,
  BOT_PROPOSE_PLAN_TOOL_NAME,
} from "../../../renderer/shared/bot-plans.js";
import {
  BOT_REQUEST_ACCESS_TOOL_NAME,
  botWholeComputerLabel,
} from "../../../renderer/shared/bot-access-requests.js";
// Which tools a Bot may use, and which need the person's approval.
//
// This is the legacy Bot classification from `llm-client.ts`
// (`prepareGeneration`), unchanged, applied to the Bot's current effective
// authority. Full and Custom access differ only in that authority: Full
// mirrors the available inventory (Web still needs its explicit grant), Custom
// carries exactly the bound grants. The same decision runs when tools are
// offered and again at every call.
//
// Exact joins (MCP tools, skills) are computed on demand from a fresh catalog,
// so a connection or skill whose fingerprint changed is refused at call time.

import { botExecutionScope } from "./bot-execution.js";
import { BOT_ROUTINE_NO_UPDATE_TOOL_NAME } from "../bot-routine-no-update.js";
import { BOT_AWAIT_EVENT_TOOL_NAME } from "../bot-waits/tool.js";
import { BOT_PEER_TOOL } from "../bot-peers/tool.js";
import { botPeerIngress } from "../bot-peers/ingress.js";
import { BOT_OPEN_WORK_TOOL } from "../bot-open-work/tool.js";
import { UPDATE_BOT_TOOL_NAME } from "../../../renderer/shared/bot-settings-changes.js";
import { BOT_ROUTINES_TOOL_NAME } from "../../../renderer/shared/bot-routine-proposals.js";
import {
  composioServiceCallRequiresForeground,
  isComposioServiceToolDescriptor,
} from "../composio-service-tool.js";
import { composioApprovalSummary } from "../composio-operation-text.js";
import { BOT_FILE_TOOL_NAMES } from "../bot-file-tool-router.js";
import type {
  BotRuntimeEffectiveAuthority,
  BotRuntimeMcpToolAuthority,
} from "../bot-runtime-authority.js";
import { isComputerUseCapabilityTool } from "../bot-tool-authority.js";
import type { BotOrdinaryCapabilityKind } from "../bot-capability-catalog-core.js";
import type { SubagentMcpRemoteTool } from "../subagents/subagent-mcp-read.js";
import { summarizeToolCall } from "../coding-tools.js";
import { SHARE_IMAGE_TOOL_NAME } from "../share-image-tool.js";
import { SKILL_TOOL_NAME } from "../skill-registry-core.js";
import { INSPECT_IMAGE_TOOL_NAME } from "../vision-analysis-tool-core.js";
import { SUGGEST_CONNECTION_TOOL_NAME } from "../bot-runtime-tools/suggest-connection.js";
import { ASK_USER_QUESTION_TOOL_NAME } from "../../../renderer/shared/ask-user-question.js";
import {
  BOT_HANDOFF_TOOL_NAME,
  BOT_SIGN_IN_TOOL_NAME,
} from "../../../renderer/shared/bot-handoffs.js";
import { BOT_INTRO_REQUEST_PREFIX } from "./bot-intro.js";
import { BOT_WAKE_UP_TOOL_NAME } from "../../../renderer/shared/bot-wake-ups.js";
import {
  BROWSER_BOT_OMITTED_TOOLS,
  BROWSER_TOOL_NAMES,
  isBrowserToolName,
} from "../browser-tools.js";
import { BOT_BROWSER_GATEWAY_TOOL } from "./bot-tool-disclosure.js";
import { BOT_COMPUTER_SHELL_TOOL_NAME, BOT_COMPUTER_TOOL_NAME } from "../bot-computers/types.js";

import { AIDEN_REPORT_PROBLEM_TOOL_NAME } from "../report-problem-core.js";

export const WEB_SEARCH_TOOL = "web_search";
export const SUBAGENT_TOOL = "subagent";
export const ROUTINE_TOOL = BOT_ROUTINES_TOOL_NAME;
/** Per-routine notepad (`bot-routine-notes.ts`); offered only to routine runs. */
export const ROUTINE_NOTES_TOOL = "routine_notes";
/** A Bot's own bounded wake-ups (`bot-wake-ups/`); offered only on turns a person started. */
export const WAKE_UP_TOOL = BOT_WAKE_UP_TOOL_NAME;
/** Redacted Aiden Agent bug report tool: proposal card on attended desktop turns, draft-only on routines/CLI. */
export const REPORT_PROBLEM_TOOL = AIDEN_REPORT_PROBLEM_TOOL_NAME;

/** Everything the policy needs about one Bot, read fresh for each decision. */
export interface BotToolFacts {
  readonly authority: Readonly<BotRuntimeEffectiveAuthority>;
  /** Whether the Bot's own model takes images (companion vision is offered only when it does not). */
  readonly supportsImages: boolean;
  /** Bot folder, Full Mac and approved locations the file tools can reach. */
  readonly fileLocations: number;
  /** The Bot has its own computer on a host with Bot computers (never on Linux). */
  readonly hasComputer: boolean;
  /** Model-facing MCP tool name → its exact grant, joined against the current catalog. Throws on drift. */
  mcpTools(): Promise<ReadonlyMap<string, BotRuntimeMcpToolAuthority>>;
  /** Model-facing skill tool names, joined against the current catalog and registry. Throws on drift. */
  skillToolNames(): Promise<ReadonlySet<string>>;
  /**
   * The internal skill identity (one of `skillToolNames`) that the `skill`
   * tool's `name` argument loads, or `undefined` when no granted skill matches.
   */
  skillToolKeyFor?(name: string): Promise<string | undefined>;
  /**
   * The live tools/list entry of a granted MCP tool (its title, description
   * and annotations), for the rules classifier. `undefined` when `name` is not
   * a granted tool.
   */
  mcpToolDescriptor?(name: string): Promise<SubagentMcpRemoteTool | undefined>;
}

/** The turn being prepared, for offer-time rules. */
export interface BotToolTurn {
  botMessage?: boolean;
  /** An input kept from the removed `tg:` channel: never the owner's, never attended. */
  retiredIngress?: boolean;
  /** Routine runs get no question or hand-off card: nobody is waiting on the other end. */
  routine?: boolean;
  /** Host-owned peer request/return provenance, also restrictive in mixed contexts. */
  peer?: boolean;
  /** Desktop chat-bridged message via `aiden_bots` (`chat-bridge:`): unattended and non-owner. */
  chatBridge?: boolean;
  /**
   * Deciding what the chat declares, not whether a call runs: the ambient
   * peer run is ignored so a peer turn declares the chat's fixed tool list.
   * Every call is still checked with its run's ingress, peer included.
   */
  offer?: boolean;
}

export type BotToolVerdict = { allowed: true } | { allowed: false; reason: string };

/** The ingress rules of one input, from its request id. */
export function botTurnOf(
  requestId: string | undefined,
): Required<Omit<BotToolTurn, "offer">> & { intro: boolean } {
  return {
    botMessage: isBotMessageRequestId(requestId),
    retiredIngress: requestId?.startsWith("tg:") ?? false,
    routine: requestId?.startsWith("routine:") ?? false,
    intro: requestId?.startsWith(BOT_INTRO_REQUEST_PREFIX) ?? false,
    peer: botPeerIngress() || (requestId?.startsWith("peer:") ?? false),
    chatBridge: requestId?.startsWith(BOT_CHAT_BRIDGE_REQUEST_PREFIX) ?? false,
  };
}

/** Use the shared turn classifier, including A's message and reply kinds. */
export function botRunUnattended(requestIds: readonly (string | undefined)[]): boolean {
  return requestIds.some((id) => {
    const turn = botTurnOf(id);
    return turn.routine || turn.retiredIngress || turn.botMessage || turn.peer || turn.chatBridge;
  });
}

/**
 * Whether the person can answer an approval for a run serving these inputs:
 * not a routine, Bot-message, peer or self-intro turn. A run with no
 * inputs is not.
 */
export function botTurnAttended(requestIds: readonly (string | undefined)[]): boolean {
  return (
    requestIds.length > 0 &&
    !botRunUnattended(requestIds) &&
    requestIds.every((requestId) => !botTurnOf(requestId).intro)
  );
}

const DESKTOP_REQUEST_ID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/iu;

/**
 * Whether every input of a run is a message the person sent from this
 * desktop (the Bot's chat pane or its bubble, which use bare request UUIDs):
 * never a routine, wake-up, peer, another Bot, a self-introduction
 * or Aiden Remote. An MCP app from such a run may mount on its own.
 */
export function botTurnFromDesktop(requestIds: readonly (string | undefined)[]): boolean {
  return (
    botTurnAttended(requestIds) &&
    requestIds.every((requestId) => requestId !== undefined && DESKTOP_REQUEST_ID.test(requestId))
  );
}

const UNATTENDED_WITHHELD = new Set<string>([
  ASK_USER_QUESTION_TOOL_NAME,
  ROUTINE_TOOL,
  SUBAGENT_TOOL,
  BOT_HANDOFF_TOOL_NAME,
  // Nobody can sign in, approve a click or use a held tab on these turns (G12).
  BOT_SIGN_IN_TOOL_NAME,
  BOT_BROWSER_GATEWAY_TOOL,
  ...BROWSER_TOOL_NAMES,
  // A skill needs the person's OK on a card (spec 2026-10-27 §7 L2).
  "propose_skill",
]);

/**
 * Whether an input from this ingress may use `name`, whatever the Bot's
 * access: the self-intro uses no tools, and routine turns get no
 * question, hand-off or sign-in card, browser, routine tool or subagents. A
 * run that serves several inputs (a steer joined it) may use a tool only when
 * every input allows it.
 */
export function botIngressAllowsTool(
  name: string,
  requestIds: readonly (string | undefined)[],
): boolean {
  if (requestIds.length === 0 && botPeerIngress()) requestIds = [undefined];
  if (
    requestIds.some((id) => botTurnOf(id).peer) &&
    [
      BOT_MESSAGE_TOOL_NAME,
      BOT_REQUEST_ACCESS_TOOL_NAME,
      BOT_PROPOSE_PLAN_TOOL_NAME,
      BOT_PLAN_STEP_TOOL_NAME,
    ].includes(name)
  )
    return false;
  if (
    name === BOT_PEER_TOOL &&
    requestIds.some((id) => isBotMessageRequestId(id) || botTurnOf(id).chatBridge)
  )
    return false;
  if (name === BOT_PROPOSE_PLAN_TOOL_NAME || name === BOT_PLAN_STEP_TOOL_NAME)
    return (
      requestIds.length > 0 &&
      requestIds.every((id) => {
        const kind = botMessageTurnOf(id).kind;
        return kind === "person" || kind === "message";
      })
    );
  if (name === BOT_REQUEST_ACCESS_TOOL_NAME)
    return requestIds.length > 0 && requestIds.every((id) => !botTurnOf(id).intro);
  if (name === BOT_MESSAGE_TOOL_NAME) return botMessageChainOf(requestIds).canSend;
  // A routine's notepad and quiet-turn signal belong to routine runs alone: a person's turn, or a
  // run a person's message joined, never sees them.
  if (name === ROUTINE_NOTES_TOOL || name === BOT_ROUTINE_NO_UPDATE_TOOL_NAME) {
    // A turn reporting that started chats ended is no routine's, though it runs like one.
    return (
      requestIds.length > 0 &&
      requestIds.every(
        (requestId) =>
          botTurnOf(requestId).routine &&
          !botTurnOf(requestId).peer &&
          !requestId?.startsWith(BOT_CHAT_ENDING_REQUEST_PREFIX),
      )
    );
  }
  if (name === BOT_AWAIT_EVENT_TOOL_NAME) {
    return (
      requestIds.length > 0 &&
      requestIds.every((requestId) => {
        const turn = botTurnOf(requestId);
        return (
          !turn.intro &&
          !turn.peer &&
          !turn.botMessage &&
          !turn.retiredIngress &&
          !requestId?.startsWith(BOT_CHAT_ENDING_REQUEST_PREFIX)
        );
      })
    );
  }
  // A wake-up is the Bot's answer to a person: no routine, event, catch-up or
  // wake-up run sets another one, so a Bot cannot keep itself awake.
  if (name === WAKE_UP_TOOL) {
    return requestIds.every((requestId) => {
      const turn = botTurnOf(requestId);
      return (
        !turn.routine &&
        !turn.retiredIngress &&
        !turn.intro &&
        !turn.peer &&
        !turn.botMessage &&
        !turn.chatBridge
      );
    });
  }
  if (name === REPORT_PROBLEM_TOOL && requestIds.length === 0) return false;
  return requestIds.every((requestId) => {
    const turn = botTurnOf(requestId);
    if (turn.intro) return false;
    if (turn.peer)
      return (
        name !== "bot_memory" &&
        name !== "aiden_usage" &&
        name !== "bot_list_rules" &&
        name !== REPORT_PROBLEM_TOOL &&
        name !== SUGGEST_CONNECTION_TOOL_NAME &&
        !UNATTENDED_WITHHELD.has(name)
      );
    if (turn.retiredIngress || turn.botMessage || turn.chatBridge)
      return (
        name !== "aiden_usage" &&
        name !== "bot_list_rules" &&
        name !== REPORT_PROBLEM_TOOL &&
        !UNATTENDED_WITHHELD.has(name)
      );
    if (turn.routine) return !UNATTENDED_WITHHELD.has(name);
    return true;
  });
}

/**
 * Why a turn's ingress refuses `name` for these inputs, as one sentence for
 * the model, so a blocked call names its condition and is not retried. Every
 * tool stays declared on every turn (a fixed tool list keeps the provider
 * prompt cache warm); `botIngressAllowsTool` and the memory ingress decide,
 * and the call is refused before it runs. Call it only for a refused tool.
 */
export function botIngressRefusal(
  name: string,
  requestIds: readonly (string | undefined)[],
): string {
  if (requestIds.length === 0 && botPeerIngress()) requestIds = [undefined];
  const turns = requestIds.map(botTurnOf);
  const unavailable = `${name} is not available on this turn`;
  const unattended = turns.some(
    (turn) =>
      turn.routine || turn.retiredIngress || turn.botMessage || turn.peer || turn.chatBridge,
  );
  if (turns.some((turn) => turn.intro))
    return `${unavailable}: the self-introduction uses no tools.`;
  if (name === "bot_memory")
    return `${unavailable}: memory is saved only on turns that answer the person.`;
  if (name === "bot_recall") return `${unavailable}: recall is not used on Bot-message turns.`;
  if (name === BOT_PROPOSE_PLAN_TOOL_NAME || name === BOT_PLAN_STEP_TOOL_NAME) {
    return `${unavailable}: plans are only for turns that answer the person or a Bot message.`;
  }
  if (name === BOT_MESSAGE_TOOL_NAME) {
    return `${unavailable}: this turn cannot message another Bot (a peer turn, or the Bot-message chain is at its limit).`;
  }
  if (name === BOT_PEER_TOOL) return `${unavailable}: a Bot-message turn cannot ask a peer.`;
  if (name === ROUTINE_NOTES_TOOL) return `${unavailable}: only a routine run has a notepad.`;
  if (name === BOT_ROUTINE_NO_UPDATE_TOOL_NAME)
    return `${unavailable}: only a routine run can signal a quiet turn.`;
  if (name === BOT_AWAIT_EVENT_TOOL_NAME)
    return `${unavailable}: waits are unavailable on intro, peer, or Bot-message turns.`;
  if (name === WAKE_UP_TOOL)
    return `${unavailable}: only a turn that answers the person can set a wake-up.`;
  if (name === REPORT_PROBLEM_TOOL)
    return `${unavailable}: problem reports are only available on person-started or routine turns.`;
  if (unattended) {
    return `${unavailable}: nobody is here to answer it on a routine, Bot-message or peer turn. Continue without it.`;
  }
  return `${unavailable}.`;
}

const FILE_TOOLS = new Set<string>(BOT_FILE_TOOL_NAMES);

function hasCapability(facts: BotToolFacts, kind: BotOrdinaryCapabilityKind): boolean {
  return facts.authority.otherCapabilities.some((grant) => grant.kind === kind);
}

function verdict(allowed: boolean, reason: string): BotToolVerdict {
  return allowed ? { allowed: true } : { allowed: false, reason };
}

function proposesUrlWatch(args: unknown): boolean {
  if (!args || typeof args !== "object" || Array.isArray(args)) return false;
  const record = args as Record<string, unknown>;
  if (record.action !== "propose" && record.action !== "revise") return false;
  if (!record.trigger || typeof record.trigger !== "object" || Array.isArray(record.trigger))
    return false;
  const trigger = record.trigger as Record<string, unknown>;
  if (trigger.kind !== "watch") return false;
  if (!trigger.source || typeof trigger.source !== "object" || Array.isArray(trigger.source))
    return false;
  return (trigger.source as Record<string, unknown>).type === "url";
}

/** Whether the Bot may use `name` now. */
export async function botToolVerdict(
  name: string,
  facts: BotToolFacts,
  turn: BotToolTurn = {},
  args?: unknown,
): Promise<BotToolVerdict> {
  const { authority } = facts;
  if (name === BOT_PEER_TOOL)
    return verdict(
      !turn.botMessage && !turn.chatBridge,
      "Approved-peer messaging is off for a Bot-message or chat-bridged turn.",
    ); // The dedicated host service rechecks the exact named pair/source at every call.
  // Chats in workspaces (docs/bots-start-chats.md): never for a peer's words, and
  // another Bot's message (or a chat-bridged message) may follow chats but not start them.
  if (name === BOT_WORKSPACE_CHATS_TOOL_NAME) {
    if (turn.retiredIngress || turn.peer || (!turn.offer && botPeerIngress())) {
      return { allowed: false, reason: "Chats in workspaces are off on peer turns." };
    }
    return verdict(
      !(
        (turn.botMessage || turn.chatBridge) &&
        (args as { action?: unknown } | undefined)?.action === "start"
      ),
      turn.chatBridge && !turn.botMessage
        ? "A chat-bridged turn can't start chats."
        : "A Bot-message turn can't start chats.",
    );
  }
  if (
    (turn.peer || (!turn.offer && botPeerIngress())) &&
    (UNATTENDED_WITHHELD.has(name) ||
      [
        BOT_MESSAGE_TOOL_NAME,
        BOT_REQUEST_ACCESS_TOOL_NAME,
        BOT_PROPOSE_PLAN_TOOL_NAME,
        BOT_PLAN_STEP_TOOL_NAME,
        WAKE_UP_TOOL,
        ROUTINE_NOTES_TOOL,
        BOT_ROUTINE_NO_UPDATE_TOOL_NAME,
        BOT_AWAIT_EVENT_TOOL_NAME,
        "bot_memory",
        "aiden_usage",
        "bot_list_rules",
        REPORT_PROBLEM_TOOL,
        SUGGEST_CONNECTION_TOOL_NAME,
      ].includes(name))
  )
    return {
      allowed: false,
      reason:
        "Peer work cannot request person approval, change routines or person memory, sign in, create wake-ups or spawn subagents.",
    };
  if (name === BOT_PROPOSE_PLAN_TOOL_NAME || name === BOT_PLAN_STEP_TOOL_NAME)
    return verdict(
      turn.retiredIngress !== true && turn.routine !== true && turn.chatBridge !== true,
      "Plans are off for this Bot turn.",
    );
  if (name === BOT_REQUEST_ACCESS_TOOL_NAME) {
    if (authority.accessMode !== "custom" || authority.files.mode === "full_mac")
      return {
        allowed: false,
        reason: `This Bot can already use ${botWholeComputerLabel(process.platform)}.`,
      };
    return verdict(authority.files.mode === "scoped", "File access is off for this Bot.");
  }
  if (name === BOT_MESSAGE_TOOL_NAME)
    return verdict(
      !turn.retiredIngress && !turn.routine && !turn.chatBridge,
      "Messaging other Bots is off for this turn.",
    );
  if (
    (turn.botMessage || turn.chatBridge) &&
    (UNATTENDED_WITHHELD.has(name) || name === WAKE_UP_TOOL)
  )
    return { allowed: false, reason: "This tool is not available on an unattended bridged turn." };
  if (name === INSPECT_IMAGE_TOOL_NAME) {
    return verdict(
      !facts.supportsImages && authority.visionProvider !== undefined,
      "Image understanding is off for this Bot.",
    );
  }
  if (name === BOT_OPEN_WORK_TOOL)
    return verdict(hasCapability(facts, "tasks"), "Task tracking is off for this Bot.");
  // Its own name, look, instructions, check-ins, notifications and model only;
  // outside a run the owner started, every change waits on a card (§4.6).
  if (name === UPDATE_BOT_TOOL_NAME) return { allowed: true };
  if (name === "aiden_usage")
    return verdict(
      !turn.botMessage && !turn.retiredIngress && !turn.chatBridge,
      "Usage readout is unavailable on this Bot turn.",
    );
  if (name === "bot_list_rules")
    return verdict(
      !turn.botMessage && !turn.retiredIngress && !turn.chatBridge,
      "Rules readout is unavailable on this Bot turn.",
    );
  if (name === REPORT_PROBLEM_TOOL)
    return verdict(
      !turn.botMessage && !turn.retiredIngress && !turn.chatBridge,
      "Problem reporting is unavailable on this Bot turn.",
    );
  if (name === WEB_SEARCH_TOOL)
    return verdict(hasCapability(facts, "web"), "Web search is off for this Bot.");
  if (isComputerUseCapabilityTool(name)) {
    return verdict(hasCapability(facts, "computer_use"), "Computer Use is off for this Bot.");
  }
  if (name === BOT_COMPUTER_TOOL_NAME || name === BOT_COMPUTER_SHELL_TOOL_NAME) {
    // Inside the Bot's own computer: allowed on routine turns too (§8.7).
    if (!hasCapability(facts, "computer"))
      return { allowed: false, reason: "The computer is off for this Bot." };
    if (!facts.hasComputer)
      return { allowed: false, reason: "This Bot doesn't have a computer yet." };
    // The screen is vision only; a model without image input gets the shell alone.
    if (name === BOT_COMPUTER_TOOL_NAME && !facts.supportsImages) {
      return {
        allowed: false,
        reason: "This Bot's model can't see images, so it can't use its computer's screen.",
      };
    }
    return { allowed: true };
  }
  if (name === SUBAGENT_TOOL)
    return verdict(hasCapability(facts, "subagents"), "Subagents are off for this Bot.");
  if (FILE_TOOLS.has(name))
    return verdict(facts.fileLocations > 0, "File access is off for this Bot.");
  if (name === "run_command")
    return verdict(authority.shell.enabled, "The shell is off for this Bot.");
  if (name === SHARE_IMAGE_TOOL_NAME)
    return verdict(authority.files.botHome, "Sharing images is off for this Bot.");
  if (name === ROUTINE_TOOL) {
    if (
      !hasCapability(facts, "schedules") ||
      turn.retiredIngress === true ||
      turn.routine === true
    ) {
      return { allowed: false, reason: "Routines are off for this Bot turn." };
    }
    if (
      proposesUrlWatch(args) &&
      !hasCapability(facts, "web") &&
      !hasCapability(facts, "browser")
    ) {
      return {
        allowed: false,
        reason: "Watching a web address needs Web search or the Browser in this Bot's access.",
      };
    }
    return { allowed: true };
  }
  if (name === ASK_USER_QUESTION_TOOL_NAME) {
    return verdict(
      turn.retiredIngress !== true && turn.routine !== true,
      "Questions are off for this Bot.",
    );
  }
  if (name === BOT_HANDOFF_TOOL_NAME) {
    return verdict(
      turn.retiredIngress !== true && turn.routine !== true,
      "Hand-offs are off for this Bot.",
    );
  }
  if (name === BOT_SIGN_IN_TOOL_NAME) {
    // The person signs in in the Bot's own browser or on its own computer, so
    // the Bot needs one of them, and someone there to sign in.
    const where =
      hasCapability(facts, "browser") || (hasCapability(facts, "computer") && facts.hasComputer);
    return verdict(
      where && turn.retiredIngress !== true && turn.routine !== true,
      "Sign-in needs the Browser or a computer in this Bot's access.",
    );
  }
  if (name === BOT_BROWSER_GATEWAY_TOOL || isBrowserToolName(name)) {
    // A page script can read a field's value and a recording shows what the
    // person types: a Bot never gets either (plan §5.1.6).
    if (BROWSER_BOT_OMITTED_TOOLS.has(name))
      return { allowed: false, reason: "A Bot's browser can't run page scripts or record." };
    return verdict(
      hasCapability(facts, "browser") && turn.retiredIngress !== true && turn.routine !== true,
      "The browser is off for this Bot.",
    );
  }
  if (name === SUGGEST_CONNECTION_TOOL_NAME) return { allowed: true };
  // The per-Bot switch decides whether it is offered at all; ingress keeps it to a person's turns.
  if (name === WAKE_UP_TOOL)
    return verdict(
      turn.routine !== true && turn.retiredIngress !== true,
      "Wake-ups are off for this Bot turn.",
    );
  // Writes only the routine's own notes; ingress (`botIngressAllowsTool`) keeps it to routine runs.
  if (name === ROUTINE_NOTES_TOOL) return { allowed: true };
  if (name === BOT_ROUTINE_NO_UPDATE_TOOL_NAME)
    return verdict(
      (turn.offer === true || turn.routine === true) &&
        turn.peer !== true &&
        turn.retiredIngress !== true,
      "Quiet routine signals are only for routine runs.",
    );
  if (name === BOT_AWAIT_EVENT_TOOL_NAME)
    return verdict(
      turn.retiredIngress !== true && turn.peer !== true && turn.botMessage !== true,
      "Waits are off for this Bot turn.",
    );
  // The one `skill` tool loads only the granted skills it was built from.
  if (name === SKILL_TOOL_NAME) {
    const granted = await facts.skillToolNames();
    if (granted.size === 0)
      return { allowed: false, reason: "No skills are enabled for this Bot." };
    // At call time the named skill itself must still be granted.
    const requested = (args as { name?: unknown } | undefined)?.name;
    if (args === undefined || typeof requested !== "string") return { allowed: true };
    const key = await facts.skillToolKeyFor?.(requested);
    return verdict(
      key !== undefined && granted.has(key),
      "This skill is not enabled for this Bot.",
    );
  }
  if ((await facts.mcpTools()).has(name)) {
    const watch = botExecutionScope()?.claim.connectorRestriction;
    if (watch) {
      const granted = (await facts.mcpTools()).get(name),
        raw = await facts.mcpToolDescriptor?.(name);
      if (watch.binding.adapter === "composio-calendar-v1") {
        if (
          !isComposioServiceToolDescriptor(raw) ||
          !granted ||
          !watch.binding.tools.some((tool) => tool.exactFingerprint === granted.exactFingerprint) ||
          (args !== undefined && !calendarWatchCallAllowed(watch, args))
        )
          return {
            allowed: false,
            reason:
              "This Calendar watch permits one verified read of its accepted account, calendar and window.",
          };
      } else {
        if (
          raw?.name !== "mail_messages_search" ||
          !granted ||
          !watch.binding.tools.some((tool) => tool.exactFingerprint === granted.exactFingerprint)
        )
          return {
            allowed: false,
            reason:
              "This watch may read only its accepted mailbox with its verified read operation.",
          };
        if (
          args !== undefined &&
          (!args ||
            typeof args !== "object" ||
            Array.isArray(args) ||
            (args as { mailbox?: unknown }).mailbox !== watch.binding.mailbox)
        )
          return {
            allowed: false,
            reason: "This watch cannot switch its accepted mailbox or account.",
          };
      }
    }
    if (
      (turn.routine || turn.retiredIngress || turn.peer || turn.chatBridge) &&
      composioServiceCallRequiresForeground(args) &&
      isComposioServiceToolDescriptor(await facts.mcpToolDescriptor?.(name))
    ) {
      return {
        allowed: false,
        reason: "Composio connection setup needs the person in the foreground.",
      };
    }
    return { allowed: true };
  }
  return { allowed: false, reason: "This tool is not available to this Bot." };
}

/**
 * The approval summary when `name` needs the person's approval before it runs
 * (a mutating connection tool, or sharing a local image), else `undefined`.
 * Computer Use asks through its own controller.
 */
export async function botToolApprovalSummary(
  name: string,
  args: unknown,
  facts: BotToolFacts,
): Promise<string | undefined> {
  if (name === SHARE_IMAGE_TOOL_NAME) return summarizeToolCall(name, args);
  // `update_bot` asks through its own receipt (Undo) or held card (Apply).
  if (
    FILE_TOOLS.has(name) ||
    name === "run_command" ||
    name === WEB_SEARCH_TOOL ||
    name === BOT_OPEN_WORK_TOOL ||
    name === UPDATE_BOT_TOOL_NAME ||
    name === REPORT_PROBLEM_TOOL
  )
    return undefined;
  // The browser asks through its live tab and page (`bot-browser-approval.ts`).
  if (name === BOT_BROWSER_GATEWAY_TOOL || isBrowserToolName(name)) return undefined;
  // Inside the Bot's own computer the baseline is allowed; rules read the intent (§8.7).
  if (name === BOT_COMPUTER_TOOL_NAME || name === BOT_COMPUTER_SHELL_TOOL_NAME) return undefined;
  const watch = botExecutionScope()?.claim.connectorRestriction;
  if (
    watch?.binding.adapter === "composio-calendar-v1" &&
    calendarWatchCallAllowed(watch, args) &&
    isComposioServiceToolDescriptor(await facts.mcpToolDescriptor?.(name))
  )
    return undefined;
  const grant = (await facts.mcpTools()).get(name);
  if (grant?.effect !== "mutating") return undefined;
  // One Composio tool runs every enabled app action: name the action, not "composio".
  return isComposioServiceToolDescriptor(await facts.mcpToolDescriptor?.(name))
    ? composioApprovalSummary(args)
    : summarizeToolCall(name, args);
}
