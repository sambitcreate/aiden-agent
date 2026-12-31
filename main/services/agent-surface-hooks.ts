/**
 * Aiden hooks for the surfaces outside desktop workspace chats
 * (see docs/hooks.md): Bots, routines, subagents,
 * managed worktrees and the CLI daemon. Desktop workspace chats use
 * `workspace-chat-hooks.ts`; the wording here matches it, so a hook's
 * block, ask and continuation read the same on every surface.
 *
 * Hooks never break a surface: a dispatcher that throws counts as no outcome,
 * except for PreToolUse, where it denies the call (`hookDispatchFailure`).
 * Everything here runs in Node without Electron, so the CLI bundles it too.
 */

import { fenceAsData } from "../../renderer/shared/agent-notices.js";
import { isRecord } from "../shared/guards.js";
import { claudeToolInput, claudeToolName } from "./hooks/hook-aliases.js";
import { hookScopesFor } from "./hooks/hook-config.js";
import { getHookDispatcher } from "./hooks/index.js";
import type {
  HookDispatcher,
  HookEvent,
  HookOutcome,
  HookPayload,
  HookScope,
} from "./hooks/hook-types.js";
import {
  MAX_STOP_HOOK_CONTINUATIONS,
  hookCheckFailed,
  hookDispatchFailure,
  hookNoticeLines,
  hookStopMessage,
} from "./workspace-chat-hooks.js";

/** Stop hooks keep one run going at most this many times, on every surface. */
export { MAX_STOP_HOOK_CONTINUATIONS };
/** Hook messages and notices read the same on every surface. */
export { hookNoticeLines, hookStopMessage };

/** Where one surface's hooks run and whose they are. */
export interface SurfaceHookTarget {
  /** Global first, then workspace → bot → chat, as `hookScopesFor` builds them. */
  scopes: HookScope[];
  /** The command's working directory. */
  cwd: string;
  /** `session_id` in the payload: the chat, Bot or routine the event belongs to. */
  sessionId: string;
}

export type SurfaceHookPayload = Omit<HookPayload, "hook_event_name" | "session_id" | "cwd">;

export interface SurfaceHooks {
  readonly target: SurfaceHookTarget;
  has(event: HookEvent, toolName?: string): boolean;
  /** Runs matching hooks; undefined when none could match, or the dispatcher failed on any event but PreToolUse. */
  dispatch(
    event: HookEvent,
    payload: SurfaceHookPayload,
    options?: { idempotencyKey?: string; signal?: AbortSignal; report?: HookLinesReporter },
  ): Promise<HookOutcome | undefined>;
  /**
   * Fire-and-forget for observe-only events: never delays or fails the
   * caller. The hooks' messages and Aiden's notices go to `report` (this
   * call's, else the surface's), for the person only, never the model.
   */
  observe(
    event: HookEvent,
    payload: SurfaceHookPayload,
    options?: { idempotencyKey?: string; report?: HookLinesReporter },
  ): void;
}

/** Where a surface shows hook messages and notices to the person. Never model context. */
export type HookLinesReporter = (lines: string[]) => void;

export interface SurfaceHookOptions {
  /** The default reporter for `observe` and for background (`async`) hooks' messages. */
  report?: HookLinesReporter;
  /** Kill a hook's process group if this process exits while it still runs. */
  killOnExit?: boolean;
}

export function createSurfaceHooks(
  target: SurfaceHookTarget,
  dispatcher: () => HookDispatcher = getHookDispatcher,
  surfaceOptions: SurfaceHookOptions = {},
): SurfaceHooks {
  const has = (event: HookEvent, toolName?: string): boolean => {
    try {
      return dispatcher().hasHooks(event, target.scopes, toolName);
    } catch {
      return hookCheckFailed(event);
    }
  };
  const dispatch: SurfaceHooks["dispatch"] = async (event, payload, options) => {
    if (
      !has(event, typeof payload.aiden_tool_name === "string" ? payload.aiden_tool_name : undefined)
    ) {
      return undefined;
    }
    const reportAsync = options?.report ?? surfaceOptions.report;
    try {
      return await dispatcher().dispatch(
        event,
        { ...payload, hook_event_name: event, session_id: target.sessionId, cwd: target.cwd },
        {
          scopes: target.scopes,
          cwd: target.cwd,
          sessionId: target.sessionId,
          ...(options?.idempotencyKey ? { idempotencyKey: options.idempotencyKey } : {}),
          ...(options?.signal ? { signal: options.signal } : {}),
          ...(reportAsync ? { reportAsync } : {}),
          ...(surfaceOptions.killOnExit ? { killOnExit: true } : {}),
        },
      );
    } catch (error) {
      return hookDispatchFailure(event, error);
    }
  };
  return {
    target,
    has,
    dispatch,
    observe(event, payload, options) {
      if (!has(event)) return;
      const report = options?.report ?? surfaceOptions.report;
      void dispatch(event, payload, {
        ...(options?.idempotencyKey ? { idempotencyKey: options.idempotencyKey } : {}),
        ...(report ? { report } : {}),
      })
        .then((outcome) => {
          const lines = hookNoticeLines(outcome);
          if (lines.length > 0) report?.(lines);
        })
        .catch(() => undefined);
    },
  };
}

/** A Bot's hooks: global, then that Bot's own; they run in its folder and `session_id` is the Bot. */
export function botSurfaceHooks(
  botId: string,
  botFolder: string,
  dispatcher?: () => HookDispatcher,
  options?: SurfaceHookOptions,
): SurfaceHooks {
  return createSurfaceHooks(
    { scopes: hookScopesFor({ botId }), cwd: botFolder, sessionId: botId },
    dispatcher,
    options,
  );
}

/**
 * A Bot's hooks when its folder can't be read, so none of them can run: a tool
 * call one of them could match is denied, and every other event carries on.
 * Nothing is cached, so the next call looks for the folder again.
 */
export function botHooksWithoutFolder(
  botId: string,
  error: unknown,
  dispatcher: () => HookDispatcher = getHookDispatcher,
  options?: SurfaceHookOptions,
): SurfaceHooks {
  const unavailable = (): HookDispatcher => ({
    ...dispatcher(),
    dispatch: async () => {
      throw new Error(
        `the Bot's folder could not be read (${error instanceof Error ? error.message : String(error)})`,
      );
    },
  });
  return botSurfaceHooks(botId, "", unavailable, options);
}

/**
 * A desktop workspace chat's hooks for the work it starts outside its own
 * turn (its subagents): global, then the workspace, then the chat. A No
 * workspace chat passes no `workspaceRoot`, so only global and chat hooks run,
 * the same scopes its own turns use.
 */
export function chatSurfaceHooks(
  input: { chatId: string; cwd: string; workspaceRoot?: string },
  dispatcher?: () => HookDispatcher,
  options?: SurfaceHookOptions,
): SurfaceHooks {
  return createSurfaceHooks(
    {
      scopes: hookScopesFor({ workspaceRoot: input.workspaceRoot, chatId: input.chatId }),
      cwd: input.cwd,
      sessionId: input.chatId,
    },
    dispatcher,
    options,
  );
}

/**
 * `tool_name` (Claude spelling), `aiden_tool_name`, `tool_input` and, when
 * the call has one, `tool_use_id` for a tool event.
 */
export function hookToolPayload(
  toolName: string,
  input: unknown,
  toolUseId?: string,
): SurfaceHookPayload {
  return {
    tool_name: claudeToolName(toolName),
    aiden_tool_name: toolName,
    tool_input: claudeToolInput(isRecord(input) ? input : undefined) ?? {},
    ...(toolUseId ? { tool_use_id: toolUseId } : {}),
  };
}

/** "hook a, b" naming the hooks that ran, or "a hook" when none reported a name. */
export function hooksLabel(outcome: HookOutcome, noun = "hook"): string {
  return outcome.ranHooks.length > 0 ? `${noun} ${outcome.ranHooks.join(", ")}` : `a ${noun}`;
}

function capitalized(text: string): string {
  return text.charAt(0).toUpperCase() + text.slice(1);
}

/** The fenced reason, never the raw one: hook output is data, not instructions. */
function modelReason(outcome: HookOutcome, fallback: string): string {
  return (outcome.reasonForModel ?? "").trim() || fallback;
}

/** The tool error for a PreToolUse deny, as the model reads it. */
export function hookBlockText(outcome: HookOutcome): string {
  return `Blocked by ${hooksLabel(outcome)}: ${modelReason(outcome, "no reason given")}`;
}

/** The approval summary for a PreToolUse ask. The person reads the hook's own reason. */
export function hookAskText(outcome: HookOutcome): string {
  const reason = (outcome.reason ?? "").trim() || "asks for your approval";
  return `${capitalized(hooksLabel(outcome))}: ${reason}`;
}

/**
 * The next instruction when a Stop hook keeps the run going, or undefined
 * when it lets it end. A hook that also asked to stop wins.
 */
export function hookStopContinuation(outcome: HookOutcome | undefined): string | undefined {
  if (!outcome?.continueTurn || outcome.stopTurn) return undefined;
  const instruction = (outcome.reasonForModel ?? "").trim();
  if (!instruction) return undefined;
  return `[Aiden hook] ${capitalized(hooksLabel(outcome, "Stop hook"))} asked you to keep going before you finish:\n${instruction}`;
}

/** What PostToolUse adds after a tool's result: a flagged-result line and hook context. */
export function hookPostToolAdditions(outcome: HookOutcome | undefined): string | undefined {
  if (!outcome) return undefined;
  const additions: string[] = [];
  if (outcome.flaggedResult) {
    const reason =
      outcome.reasonForModel ??
      (outcome.reason ? fenceAsData("Hook feedback", outcome.reason) : undefined);
    additions.push(
      `${capitalized(hooksLabel(outcome))} flagged this result.${reason ? `\n${reason}` : ""}`,
    );
  }
  if (outcome.additionalContext) additions.push(outcome.additionalContext);
  return additions.length === 0 ? undefined : additions.join("\n\n");
}

/** Hook context for one session or turn, introduced as host data rather than the person's words. */
export function hookContextText(context: string | undefined): string | undefined {
  if (!context?.trim()) return undefined;
  return `[Aiden hook] Context from the person's hooks for this turn:\n\n${context}`;
}

/** What a WorktreeSetup hook is told about the new managed worktree. */
export interface WorktreeSetupHookInput {
  /** The source workspace's folder: its hooks (global, then that workspace's) are the ones that run. */
  sourceFolderPath: string;
  /** The source checkout's top level. */
  sourceRoot: string;
  /** The new worktree's checkout root. */
  worktreePath: string;
  /** The new worktree's workspace folder, where the hooks run. */
  workspacePath: string;
  /** The new worktree's workspace id (`session_id`). */
  workspaceId: string;
  branch: string;
}

/**
 * Runs WorktreeSetup hooks in the new worktree and waits for them (each is
 * bounded by its own timeout). Returns both user-facing notices and the names
 * of hooks that actually executed so callers can invalidate any pre-hook clean
 * Git snapshot when setup modified the checkout.
 */
export async function runWorktreeSetupHooksWithResult(
  input: WorktreeSetupHookInput,
  dispatcher?: () => HookDispatcher,
): Promise<{ notices: string[]; ranHooks: string[] }> {
  const hooks = createSurfaceHooks(
    {
      scopes: hookScopesFor({ workspaceRoot: input.sourceFolderPath }),
      cwd: input.workspacePath,
      sessionId: input.workspaceId,
    },
    dispatcher,
  );
  const outcome = await hooks.dispatch(
    "WorktreeSetup",
    { worktree_path: input.worktreePath, branch: input.branch, source_root: input.sourceRoot },
    { idempotencyKey: `WorktreeSetup:${input.workspaceId}` },
  );
  return { notices: hookNoticeLines(outcome), ranHooks: outcome?.ranHooks ?? [] };
}

/**
 * Runs WorktreeSetup hooks in the new worktree and waits for them (each is
 * bounded by its own timeout). Returns the lines the person should see; a
 * failing hook never throws here, so the worktree is never undone.
 */
export async function runWorktreeSetupHooks(
  input: WorktreeSetupHookInput,
  dispatcher?: () => HookDispatcher,
): Promise<string[]> {
  return (await runWorktreeSetupHooksWithResult(input, dispatcher)).notices;
}
