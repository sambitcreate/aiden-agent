/**
 * One task, one turn, then nothing left behind: what `aiden run` does between
 * reading its input and printing the result.
 *
 * It is the turn `aiden serve` runs (daemon-chats.ts), with everything the turn
 * writes kept in a state folder of its own. That folder also holds the Full
 * access grant and the memory switch, so neither ever reaches the profile, and
 * a run works beside a server that owns the same profile.
 */
import { mkdirSync, mkdtempSync, readdirSync, realpathSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, join, resolve } from "node:path";
import { getSupportedThinkingLevels, type AssistantMessage } from "@earendil-works/pi-ai";
import {
  ModelRegistry,
  type AgentSessionEvent,
  type SessionHeader,
} from "@earendil-works/pi-coding-agent";
import type { ChatGenerationOwner } from "../../../main/services/chat-generation-owner.js";
import { replaceSecretGroup } from "../../../main/shared/redaction.js";
import {
  agentsInstructionNoticeMessage,
  createAgentsInstructionNoticeLog,
  parseAgentsInstructionNotices,
} from "../../../renderer/shared/agents-instructions-notice.js";
import { protectProfileAgentFiles } from "./background-subagents.ts";
import { createDaemonChats } from "./daemon-chats.ts";
import { startCliRunHooks, stopCliHooks } from "./hooks.ts";
import { createCliModelRuntime } from "./providers.ts";
import { messageText } from "./sessions.ts";
import { atomicJson } from "./state.ts";
import { workspaceId, type CliWorkspace } from "./workspaces.ts";

export interface OneShotRequest {
  agentDir: string;
  cwd: string;
  task: string;
  providerId: string;
  model: string;
  /** Unset, the profile's default for the model. */
  thinking?: string;
  commandTimeoutMs: number;
  /** A new or empty folder to keep the run's state in. Unset, a temporary one is removed at the end. */
  stateDir?: string;
  signal: AbortSignal;
  onSessionEvent?(event: SessionHeader | AgentSessionEvent): void;
  /** A line for the person, such as a hook's message. */
  onNotice?(line: string): void;
}

/** Totals over the session's own model replies. */
export interface OneShotUsage {
  input: number;
  output: number;
  cacheRead: number;
  cacheWrite: number;
  cost: number;
}

export interface OneShotResult {
  status: "completed" | "failed" | "cancelled";
  /** The last reply's text. Only a `completed` one is the answer. */
  text: string;
  error?: string;
  usage: OneShotUsage;
}

const CHAT_ID = "run";
const OWNER_ID = "aiden-run";

async function checkModel(request: OneShotRequest): Promise<{ apiKey?: string }> {
  const { providerId, model: modelId, thinking } = request;
  const runtime = await createCliModelRuntime(request.agentDir);
  const model = runtime.getModel(providerId, modelId);
  if (!model)
    throw new Error(
      `The model ${providerId}/${modelId} is not set up. See \`aiden provider list\`.`,
    );
  if (thinking !== undefined) {
    // Pi would quietly move an unsupported level to a near one, and the run would not be the one asked for.
    const supported: readonly string[] = getSupportedThinkingLevels(model);
    if (!supported.includes(thinking))
      throw new Error(
        `${providerId}/${modelId} does not support --thinking ${thinking}. Supported: ${supported.join(", ")}.`,
      );
  }
  const auth = await new ModelRegistry(runtime).getApiKeyAndHeaders(model).catch(() => undefined);
  return { apiKey: auth?.ok ? auth.apiKey : undefined };
}

/** The run's state folder, and how to let go of it. */
function openState(requested: string | undefined, workspaceRoot: string) {
  if (requested === undefined) {
    const dir = mkdtempSync(join(tmpdir(), "aiden-run-"));
    const remove = () => rmSync(dir, { recursive: true, force: true, maxRetries: 3 });
    // A forced exit skips every `finally`, and still may not leave the state behind.
    process.once("exit", remove);
    return {
      dir,
      release() {
        remove();
        process.removeListener("exit", remove);
      },
    };
  }
  const dir = resolve(workspaceRoot, requested);
  mkdirSync(dir, { recursive: true, mode: 0o700 });
  if (readdirSync(dir).length > 0 || realpathSync(dir) === workspaceRoot)
    throw new Error(`--state-dir needs a new or empty folder other than the task's own: ${dir}`);
  return { dir, release: () => {} };
}

/** What a settled turn's last reply means for the caller. */
function outcomeOf(
  last: AssistantMessage | undefined,
  failure: { message: string; cancelled: boolean } | undefined,
): Pick<OneShotResult, "status" | "error"> {
  const failed = (error: string) => ({ status: "failed" as const, error });
  // Nobody asked for this stop, so it was one of the turn's own limits.
  if (failure?.cancelled)
    return failed("The run was stopped: it went quiet for too long or reached its time limit.");
  if (failure) return failed(failure.message);
  if (last?.stopReason === "length")
    return failed("The answer was cut off at the model's output limit.");
  if (last?.stopReason !== "stop" || !messageText(last.content).trim())
    return failed("The model gave no final answer.");
  return { status: "completed" };
}

/** Runs the task. Every failure is a result; this never rejects. */
export async function runOneShot(request: OneShotRequest): Promise<OneShotResult> {
  const { agentDir, signal } = request;
  const usage: OneShotUsage = { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, cost: 0 };
  let last: AssistantMessage | undefined;
  let outcome: Pick<OneShotResult, "status" | "error">;
  const cleanups: (() => unknown)[] = [];
  try {
    signal.throwIfAborted();
    const requestedCwd = resolve(request.cwd);
    const folderPath = realpathSync(request.cwd);
    const extraRedactPaths: string[] = [];
    if (requestedCwd !== folderPath) extraRedactPaths.push(requestedCwd);
    const envPwd = process.env.PWD?.trim();
    if (envPwd && envPwd !== folderPath && !extraRedactPaths.includes(envPwd)) {
      try {
        if (realpathSync(envPwd) === folderPath) extraRedactPaths.push(envPwd);
      } catch {
        // Ignore stale or inaccessible PWD values.
      }
    }
    const { apiKey } = await checkModel(request);
    if (apiKey) {
      replaceSecretGroup("aiden-run-api-key", [apiKey]);
      cleanups.unshift(() => replaceSecretGroup("aiden-run-api-key", []));
    }
    signal.throwIfAborted();

    const state = openState(request.stateDir, folderPath);
    cleanups.unshift(state.release);
    const workspace: CliWorkspace = {
      id: workspaceId(folderPath),
      name: basename(folderPath) || folderPath,
      folderPath,
      access: "full",
      memoryEnabled: false,
    };
    atomicJson(join(state.dir, "workspaces.json"), [workspace]);
    // The turn protects these under its own state. The profile's need it as much.
    protectProfileAgentFiles(agentDir);
    const hooks = await startCliRunHooks(agentDir, state.dir, folderPath);
    cleanups.unshift(() => stopCliHooks(hooks));
    signal.throwIfAborted();

    const chats = createDaemonChats(agentDir, {
      stateDir: state.dir,
      ...(extraRedactPaths.length > 0 ? { extraRedactPaths } : {}),
    });
    let stopping: Promise<void> | undefined;
    const stop = () => (stopping ??= chats.stop());
    const abort = () => void stop().catch(() => {});
    signal.addEventListener("abort", abort, { once: true });
    cleanups.unshift(stop, () => signal.removeEventListener("abort", abort));

    let failure: { message: string; cancelled: boolean } | undefined;
    let settled = false;
    const instructionNotices = createAgentsInstructionNoticeLog();
    const owner: ChatGenerationOwner = {
      id: 0,
      documentId: OWNER_ID,
      isDestroyed: () => false,
      onInvalidated: () => () => {},
      send(channel, payload) {
        if (channel === "chat:done") settled = true;
        if (channel === "chat:error") {
          settled = true;
          failure = payload as typeof failure;
        }
        if (channel !== "chat:status") return;
        const status = payload as { phase: string; messages?: string[]; notices?: unknown };
        if (status.phase === "hook_messages")
          for (const line of status.messages ?? []) request.onNotice?.(line);
        if (status.phase === "agents_instructions_limited") {
          // Sent with every request, and empty when each AGENTS.md fits.
          const notices = parseAgentsInstructionNotices(status.notices) ?? [];
          for (const notice of instructionNotices.update(CHAT_ID, notices))
            request.onNotice?.(agentsInstructionNoticeMessage(notice));
        }
      },
    };
    await chats.chatStore.create({ id: CHAT_ID, title: "aiden run", workspaceId: workspace.id });
    const lease = chats.llmClient.beginChatTurn(CHAT_ID, CHAT_ID, OWNER_ID);
    if (!lease) throw new Error("The turn could not start.");
    try {
      await chats.chatStore.appendMessage(CHAT_ID, { role: "user", content: request.task });
    } finally {
      lease.settleAsyncWork();
    }
    const started = await chats.llmClient.start(
      CHAT_ID,
      {
        chatId: CHAT_ID,
        workspaceId: workspace.id,
        providerId: request.providerId,
        model: request.model,
        ...(request.thinking ? { thinkingLevel: request.thinking } : {}),
        messages: [{ role: "user", content: request.task }],
      } as Parameters<typeof chats.llmClient.start>[1],
      owner,
      {
        usageSource: "chat",
        unattended: true,
        oneShot: true,
        approvalsUnavailable: true,
        commandTimeoutMs: request.commandTimeoutMs,
        onSessionEvent(event) {
          if (event.type === "message_end" && event.message.role === "assistant") {
            last = event.message;
            usage.input += last.usage.input;
            usage.output += last.usage.output;
            usage.cacheRead += last.usage.cacheRead;
            usage.cacheWrite += last.usage.cacheWrite;
            usage.cost += last.usage.cost.total;
          }
          request.onSessionEvent?.(event);
        },
      },
    );
    if (!started) throw new Error("The turn could not start.");
    await chats.llmClient.waitForChatIdle(CHAT_ID);
    if (!settled) throw new Error("The turn ended without a result.");
    outcome = outcomeOf(last, failure);
  } catch (error) {
    outcome = { status: "failed", error: error instanceof Error ? error.message : String(error) };
  }
  for (const cleanup of cleanups) {
    try {
      await cleanup();
    } catch (error) {
      request.onNotice?.(
        `Could not clean up after the run: ${error instanceof Error ? error.message : String(error)}`,
      );
    }
  }
  if (signal.aborted) outcome = { status: "cancelled" };
  return { ...outcome, text: last ? messageText(last.content) : "", usage };
}
