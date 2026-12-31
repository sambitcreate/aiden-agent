// A workspace chat's tool call through the approval gate, from the facts
// `llm-client.ts` has gathered at the point it decides.
//
// The caller keeps every side effect: running PreToolUse hooks, preparing
// artifact, browser-file, schedule and Form Fill reviews, reading remembered
// approvals and publishing the card. This module only decides.

import { APPROVAL_TOOL_NAMES, DISCLOSURE_APPROVAL_TOOL_NAMES } from "../coding-tools.js";
import { BROWSER_MUTATION_TOOL_NAMES } from "../browser-tools.js";
import { deviceToolRequiresApproval } from "../devices/device-tools.js";
import { backgroundJobRequiresApproval } from "../follow-through/background-job-tool.js";
import { terminalPanelRequiresApproval } from "../terminal-panel-tool.js";
import { createImagesStudioRequiresApproval } from "../aiden-utility-tools.js";
import { AIDEN_GIT_TOOL_NAME, gitManageRequiresApproval } from "../git-manage-tool.js";
import {
  PULL_REQUEST_TOOL_NAME,
  pullRequestToolRequiresApproval,
} from "../github/pull-request-tool.js";
import { AIDEN_BOTS_TOOL_NAME, botBridgeRequiresApproval } from "../bot-bridge-tool.js";
import { chatManageRequiresApproval } from "../chat-manage-tool.js";
import { mcpManageRequiresApproval } from "../mcp-manage-tool.js";
import { voiceControlRequiresApproval } from "../voice-control-tool.js";
import { FORGET_MEMORY_TOOL_NAME, REMEMBER_MEMORY_TOOL_NAME } from "../memory-context.js";
import {
  EDIT_AUTOMATION_TOOL_NAME,
  SCHEDULE_TOOL_NAME,
  scheduleToolRequiresApproval,
} from "../schedule-tool.js";
import {
  toolApprovalRuleTarget,
  type ToolApprovalRuleTarget,
  type WorkspaceApprovalIdentity,
} from "../tool-approval-rules.js";
import type { ApprovalMode, MacGrantClass } from "../../../renderer/shared/approval-mode.js";
import { approvalRuleHostOf } from "../../../renderer/shared/approval-rules.js";
import { ASK_USER_QUESTION_TOOL_NAME } from "../../../renderer/shared/ask-user-question.js";
import { childChatsRequiresApproval } from "../../../renderer/shared/child-chats.js";
import { planActionGate, type GateAction, type GateContext } from "./gate.js";
import { connectorToolEffect, MAC_TOOL_CLASSES } from "./tool-classes.js";

/** Aiden's own names for the two tools that drive the Mac's screen. */
export const WORKSPACE_COMPUTER_USE_TOOL = "computer_use";
export const WORKSPACE_FORM_FILL_TOOL = "form_fill";
const DEVICE_SCREENSHOT_TOOL = "device_screenshot";
const GENERATE_IMAGE_TOOL = "generate_image";
const WRITE_FILE_TOOL = "write_file";

/**
 * The tool whose Settings → Approvals rule also answers for this call because
 * the call writes a workspace file without being that tool: write_file for a
 * generate_image call that keeps its image as a file (`savePath`). The call
 * itself already asks every time (it is paid and explicit-only).
 */
export function fileWriteRuleTool(toolName: string, args: unknown): string | undefined {
  const savesFile =
    toolName === GENERATE_IMAGE_TOOL &&
    args !== null &&
    typeof args === "object" &&
    typeof (args as { savePath?: unknown }).savePath === "string";
  return savesFile ? WRITE_FILE_TOOL : undefined;
}

const PAGE_RULE_RANK = { allow: 1, ask: 2, unreadable: 3, block: 4 } as const;

/**
 * The call's own rule, tightened by the rule of the tool it also acts as
 * (`fileWriteRuleTool`). The other rule may only make the call stricter: a
 * write_file Allow never lets a paid image request through without its card.
 */
export function stricterPageRule(
  own: WorkspaceToolApprovalInput["pageRule"],
  also: WorkspaceToolApprovalInput["pageRule"],
): WorkspaceToolApprovalInput["pageRule"] {
  if (also === undefined || also === "allow") return own;
  return own === undefined || PAGE_RULE_RANK[also] > PAGE_RULE_RANK[own] ? also : own;
}

/**
 * Tools whose calls skip the per-call card after a review, each with why. They
 * still obey a PreToolUse hook's Block or Ask and a Settings → Approvals Block
 * or Ask, and they are never judged. `design_app` runs only the app's own dev
 * script, which the run-app card shows the person before the first start
 * (and again whenever it changes); other commands go through run_command.
 * Its `scaffold` (3d, S102) writes a design app and installs it only after the
 * person's Allow on main's own scaffold card, which names the folder, files,
 * packages and commands.
 */
export const REVIEWED_CARDLESS_TOOLS: ReadonlyMap<string, string> = new Map([
  [
    "design_app",
    "design-mode dev-server control and design app scaffolding: per-call approval skipped after workspace consent; main's own card asks before any start or scaffold",
  ],
]);

export type WorkspaceGatePermission = "full" | "ask" | "read-only" | "none";

export interface WorkspaceToolApprovalInput {
  toolName: string;
  args: unknown;
  /** The generation's workspace access. */
  permission: WorkspaceGatePermission;
  /** The PreToolUse hooks' verdict, when a hook answered. */
  hook?: "block" | "ask" | "allow";
  /** A legacy Bot-bound turn: its authority is policy-owned and never remembered. */
  botBound?: boolean;
  /** A Bot-bound turn's mutating connection tool. */
  botMutating?: boolean;
  /** `workspaceArtifactCallApproval` said this artifact call needs a card. */
  artifactRequired?: boolean;
  /** The browser's local-file review said this document needs a card. */
  browserFileRequired?: boolean;
  workspaceId?: string;
  /** Verified folder incarnation binding any remembered workspace approval rule. */
  workspaceIdentity?: WorkspaceApprovalIdentity;
  /**
   * A remembered approval for this exact target, read only when
   * `workspaceToolApproval(...).readsRemembered` said so.
   */
  remembered?: "chat" | "always";
  /**
   * The run's approval mode and "Allowed in this workspace" grants (§3.1).
   * Absent: the legacy mode of `permission`, where Full access also allows
   * shell and files (the reach Full had before modes).
   */
  approval?: { mode: ApprovalMode; macGrants: ReadonlySet<MacGrantClass> };
  /** A connector (MCP) tool: its real remote name and declared read-only hint. */
  connector?: { remoteName: string; readOnlyHint?: boolean };
  /** After outside content: a connector new to the run, or a site the person did not name. */
  newDestination?: boolean;
  /** This run can ask the judge (Auto). */
  judgeAvailable?: boolean;
  /** The judge's verdict, read only when `workspaceToolApproval(...).readsJudge` said so. */
  judge?: "pass" | "defer";
  /**
   * Settings → Approvals' rule for this call (`resolveApprovalRule`). A Block
   * applies wherever this gate runs: Assistant and no-workspace chats,
   * scheduled runs and Bot-bound turns included. Allow and Ask rules apply
   * only to a run with an approval mode, and never to a Bot-bound turn, whose
   * authority is its Bot's. A rules file that can't be read ("unreadable")
   * asks once before every call, everywhere: a newer release's file can
   * Block any tool by name. Only a question Aiden asks the person, which is
   * already a card and does nothing, goes ahead.
   */
  pageRule?: "allow" | "ask" | "block" | "unreadable";
}

export type WorkspaceToolApproval =
  | { outcome: "block"; reason: "hook" | "rule" }
  /** `reviewed-exception`: a `REVIEWED_CARDLESS_TOOLS` call that no hook or rule stopped. */
  | { outcome: "allow"; via?: "remembered" | "hook-allow" | "reviewed-exception" }
  /** Memory proposals and removals go to the memory policy, which may show its own card. */
  | { outcome: "memory" }
  | {
      outcome: "ask";
      /** The exact-target rule a remembered approval (a legacy row) matched against. */
      ruleTarget?: ToolApprovalRuleTarget;
      /** A Mac card: it offers "Allow in this workspace" for this part of the Mac. */
      macGrant?: MacGrantClass;
    };

export interface WorkspaceToolApprovalDecision {
  decision: WorkspaceToolApproval;
  /** The remembered-approval target to read before deciding again, when one applies. */
  readsRemembered?: ToolApprovalRuleTarget;
  /** Ask the judge, then decide again with its verdict (Auto). */
  readsJudge?: true;
}

const HOOK_VERDICTS = { block: "deny", ask: "ask", allow: "allow" } as const;

/**
 * The part of the person's Mac a workspace tool call reaches, if any. Anything
 * that starts a process is shell; anything that writes into the folder is
 * files. These ask on first use in Ask and Auto until allowed in the
 * workspace, run without a card in Never ask, and are never judged.
 */
export function workspaceMacClass(toolName: string, args: unknown): MacGrantClass | undefined {
  if (APPROVAL_TOOL_NAMES.has(toolName)) return MAC_TOOL_CLASSES.get(toolName);
  // A background job runs a shell command the model chose.
  if (backgroundJobRequiresApproval(toolName, args)) return "shell";
  // Sending input to the interactive terminal panel executes shell input; closing
  // a session ends whatever runs in it.
  if (terminalPanelRequiresApproval(toolName, args)) return "shell";
  // Mutating git operations (commit, checkout, create_branch, push) can execute repository hooks
  // (pre-commit, prepare-commit-msg, commit-msg, post-checkout, pre-push) or gpg signing helpers,
  // so they must require shell approval rather than files-only approval.
  if (toolName === AIDEN_GIT_TOOL_NAME && gitManageRequiresApproval(args) !== false) return "shell";
  // A device screenshot with `saveTo` writes a file into the workspace.
  if (toolName === DEVICE_SCREENSHOT_TOOL && deviceToolRequiresApproval(toolName, args))
    return "files";
  return undefined;
}

/** The gate's facts for one workspace tool call, from today's fixed tool sets. */
export function workspaceGateAction(input: WorkspaceToolApprovalInput): GateAction {
  const { toolName, args } = input;
  if (toolName === WORKSPACE_COMPUTER_USE_TOOL) {
    // Reached only once the chat's Computer Use access was granted.
    return { toolName, mac: true, macClass: "computer-use", consequential: true, granted: true };
  }
  // In Never ask the gate runs the Mac's parts (commands, file changes)
  // without a grant. File tools still check the workspace boundary and
  // protected paths when they resolve each file.
  const gitApproval = toolName === AIDEN_GIT_TOOL_NAME ? gitManageRequiresApproval(args) : false;
  const prApproval =
    toolName === PULL_REQUEST_TOOL_NAME ? pullRequestToolRequiresApproval(args) : false;
  const chatManageApproval = chatManageRequiresApproval(toolName, args);
  const mcpManageApproval = mcpManageRequiresApproval(toolName, args);
  const voiceApproval = voiceControlRequiresApproval(toolName, args);
  const macClass = workspaceMacClass(toolName, args);
  // Legacy Full access already allowed shell and files.
  const macGranted =
    macClass !== undefined &&
    (input.approval ? input.approval.macGrants.has(macClass) : input.permission !== "ask");
  const consequential =
    (input.connector !== undefined &&
      connectorToolEffect(input.connector.remoteName, input.connector) === "write") ||
    APPROVAL_TOOL_NAMES.has(toolName) ||
    BROWSER_MUTATION_TOOL_NAMES.has(toolName) ||
    deviceToolRequiresApproval(toolName, args) ||
    backgroundJobRequiresApproval(toolName, args) ||
    terminalPanelRequiresApproval(toolName, args) ||
    gitApproval !== false ||
    prApproval !== false ||
    chatManageApproval !== false ||
    mcpManageApproval ||
    voiceApproval ||
    (toolName === AIDEN_BOTS_TOOL_NAME && botBridgeRequiresApproval(args) !== false) ||
    // Starting chats is Consequential; the rest of child_chats acts on the lead's own chats.
    childChatsRequiresApproval(toolName, args);
  const explicitOnly =
    toolName === WORKSPACE_FORM_FILL_TOOL ||
    (toolName === SCHEDULE_TOOL_NAME && scheduleToolRequiresApproval(args)) ||
    toolName === EDIT_AUTOMATION_TOOL_NAME ||
    createImagesStudioRequiresApproval(toolName, args) ||
    gitApproval === "explicit" ||
    prApproval === "explicit" ||
    chatManageApproval === "explicit" ||
    mcpManageApproval ||
    (toolName === AIDEN_BOTS_TOOL_NAME && botBridgeRequiresApproval(args) === "explicit") ||
    DISCLOSURE_APPROVAL_TOOL_NAMES.has(toolName) ||
    input.botMutating === true ||
    input.artifactRequired === true ||
    input.browserFileRequired === true;
  const memory = toolName === REMEMBER_MEMORY_TOOL_NAME || toolName === FORGET_MEMORY_TOOL_NAME;
  // Only the parent's plain workspace tools can be remembered, and never for
  // Bot-bound turns whose authority is policy-owned.
  const ruleTarget =
    !input.botBound && APPROVAL_TOOL_NAMES.has(toolName)
      ? toolApprovalRuleTarget(toolName, args, input.workspaceId, input.workspaceIdentity)
      : undefined;
  // A rules file that can't be read may hide a Block on any tool.
  const unreadableAsks =
    input.pageRule === "unreadable" && toolName !== ASK_USER_QUESTION_TOOL_NAME;
  return {
    toolName,
    ...(macClass ? { mac: true, macClass, ...(macGranted ? { macGranted: true } : {}) } : {}),
    ...(input.newDestination ? { newDestination: true } : {}),
    ...(input.pageRule === "block" ||
    unreadableAsks ||
    (input.pageRule && input.pageRule !== "unreadable" && !input.botBound && input.approval)
      ? { pageRule: input.pageRule }
      : {}),
    ...(input.judge ? { judge: input.judge } : {}),
    ...(consequential ? { consequential: true } : {}),
    ...(explicitOnly ? { explicitOnly: true } : {}),
    ...(memory ? { delegate: "memory" as const } : {}),
    ...(ruleTarget ? { rememberable: true } : {}),
    ...(ruleTarget && input.remembered ? { remembered: input.remembered } : {}),
  };
}

/**
 * Whether a workspace chat's tool call runs, asks or is refused, decided by
 * `planActionGate`. Computer Use and Form Fill reach here only once they are
 * enabled and the chat's Computer Use access was granted
 * (`computer-use/access-gate.ts`).
 */
export function workspaceToolApproval(
  input: WorkspaceToolApprovalInput,
): WorkspaceToolApprovalDecision {
  if (REVIEWED_CARDLESS_TOOLS.has(input.toolName)) return reviewedCardlessApproval(input);
  const context: GateContext = {
    surface: "workspace",
    access: input.permission,
    ...(input.approval ? { mode: input.approval.mode } : {}),
    ...(input.judgeAvailable ? { judge: true } : {}),
    ...(input.hook ? { hook: HOOK_VERDICTS[input.hook] } : {}),
  };
  const action = workspaceGateAction(input);
  const decision = planActionGate(context, action);
  const ruleTarget = action.rememberable
    ? toolApprovalRuleTarget(input.toolName, input.args, input.workspaceId, input.workspaceIdentity)
    : undefined;
  switch (decision.outcome) {
    case "block":
      return {
        decision: { outcome: "block", reason: decision.reason === "rule" ? "rule" : "hook" },
      };
    case "delegate":
      return { decision: { outcome: "memory" } };
    case "lookup":
      if (decision.lookup === "judge") return { decision: { outcome: "ask" }, readsJudge: true };
      // Until the remembered approval is read, the call would ask with scopes.
      return {
        decision: {
          outcome: "ask",
          ...(ruleTarget ? { ruleTarget } : {}),
          ...(action.macClass ? { macGrant: action.macClass } : {}),
        },
        ...(ruleTarget ? { readsRemembered: ruleTarget } : {}),
      };
    case "ask":
      return {
        decision: {
          outcome: "ask",
          ...((decision.offer === "workspace-scopes" || decision.offer === "mac") && ruleTarget
            ? { ruleTarget }
            : {}),
          ...(decision.offer === "mac" && action.macClass ? { macGrant: action.macClass } : {}),
        },
      };
    case "allow":
      return {
        decision: {
          outcome: "allow",
          ...(decision.via === "remembered" || decision.via === "hook-allow"
            ? { via: decision.via }
            : {}),
        },
      };
    case "hand-off":
      // Workspace chats have no hand-off rules; refuse rather than run.
      return { decision: { outcome: "block", reason: "hook" } };
  }
}

/**
 * A reviewed cardless tool's call: only the hook and rules steps apply, in
 * the gate's own order, so their Block and Ask hold as for any tool. It is
 * never judged, never offers a Mac grant or a remembered scope, and otherwise
 * runs with `via: "reviewed-exception"`.
 */
function reviewedCardlessApproval(
  input: WorkspaceToolApprovalInput,
): WorkspaceToolApprovalDecision {
  const context: GateContext = {
    surface: "workspace",
    access: input.permission,
    ...(input.approval ? { mode: input.approval.mode } : {}),
    ...(input.hook ? { hook: HOOK_VERDICTS[input.hook] } : {}),
  };
  const { pageRule } = workspaceGateAction(input);
  const decision = planActionGate(context, {
    toolName: input.toolName,
    ...(pageRule ? { pageRule } : {}),
  });
  if (decision.outcome === "block") {
    return { decision: { outcome: "block", reason: decision.reason === "rule" ? "rule" : "hook" } };
  }
  if (decision.outcome === "allow")
    return { decision: { outcome: "allow", via: "reviewed-exception" } };
  // An ask (or anything else the gate might add) shows a plain once card.
  return { decision: { outcome: "ask" } };
}

/**
 * Whether switching this Ask-mode workspace call to Auto would hand it to the
 * judge instead of a card: the card's offer of Auto shows only then. A
 * command, a file change, an explicit-only review or a rules-page Ask asks in
 * Auto too, and so does every call of a run with no judge (an ACP agent's),
 * so none of them is offered.
 */
export function workspaceAutoWouldJudge(input: WorkspaceToolApprovalInput): boolean {
  if (input.approval?.mode !== "ask" || input.judgeAvailable !== true) return false;
  const { judge: _judge, remembered: _remembered, ...call } = input;
  return (
    workspaceToolApproval({ ...call, approval: { ...input.approval, mode: "auto" } }).readsJudge ===
    true
  );
}

/**
 * The site a rules-page site rule matches for a workspace call: the `url` it
 * names, or, for a click, typing or key press, the page its browser tab shows
 * now. A tab that can't be read names no site; the browser action itself then
 * fails on the missing tab.
 */
export async function workspaceRuleHost(
  toolName: string,
  args: unknown,
  currentTabUrl: () => Promise<string | undefined>,
): Promise<string | undefined> {
  const named = approvalRuleHostOf(args);
  if (named || !BROWSER_MUTATION_TOOL_NAMES.has(toolName)) return named;
  try {
    return approvalRuleHostOf({ url: await currentTabUrl() });
  } catch {
    return undefined;
  }
}
