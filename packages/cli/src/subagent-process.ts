import {
  SUBAGENT_PARTIAL_WORK_NOTE,
  DEFAULT_SUBAGENT_CHILD_DEADLINE_MS,
  MAX_SUBAGENT_CHILD_EVENTS,
  MAX_SUBAGENT_CHILD_TOOL_CALLS,
  MAX_SUBAGENT_CHILD_TURNS,
  MAX_SUBAGENT_CHILD_OUTPUT_CHARS,
  MAX_SUBAGENT_CHILD_PROTOCOL_CHARS,
} from "../../../main/services/subagents/subagent-child-policy.js";
import { captureLiveSubagentContext } from "../../../main/services/subagents/forked-context.js";
import { fork } from "node:child_process";
import { dirname, join } from "node:path";
import type { AgentMessage, AgentTool, BeforeToolCallContext } from "@earendil-works/pi-agent-core";
import { validateToolArguments, type AssistantMessage, type ToolCall } from "@earendil-works/pi-ai";
import {
  projectSubagentPartialFindings,
  type RunSubagentChildInput,
} from "../../../main/services/subagents/subagent-child-runner.js";
import { subagentRoleSystemPrompt } from "../../../main/services/subagents/role-catalog.js";
import { MAX_SUBAGENT_SUMMARY_CHARS } from "../../../main/services/subagents/contracts.js";
import {
  subagentAgentMemoryEnabled,
  subagentRefinementsEnabled,
  subagentResponseModelVerifyEnabled,
  subagentStructuredOutputEnabled,
} from "../../../main/services/subagents/feature-flag.js";
import { AGENT_MEMORY_TOOL_NAME } from "../../../main/services/subagents/agent-memory-tool.js";
import {
  SubagentModelVerificationError,
  verifySubagentResponseModel,
} from "../../../main/services/subagents/subagent-model-verification.js";
import {
  accumulateSubagentRunUsage,
  subagentRunUsageDeltaFromAssistantMessage,
  type SubagentRunUsageSummaryV2,
} from "../../../renderer/shared/subagent-runs.js";
import {
  createSubagentStructuredOutputCollector,
  createSubagentSubmitResultTool,
  SUBMIT_RESULT_TOOL_NAME,
  type SubagentStructuredOutputCollector,
} from "../../../main/services/subagents/subagent-structured-output.js";
import { MAX_SUBAGENT_ESCALATION_PAUSE_TOTAL_MS } from "../../../renderer/shared/subagent-escalations.js";
import {
  terminalAssistantActivityAnchors,
  terminalAssistantText,
} from "../../../main/services/generation-runtime.js";
import { safeToolIssueDetails } from "../../../main/services/generation-timeline.js";
import type { SubagentTranscriptRecorder } from "../../../main/services/subagents/subagent-transcript-recorder.js";
import { recordUsages } from "./usage-ledger.ts";

/** Inference is isolated; exact tools and approvals remain owned by the parent. */
export async function runCliSubagent(
  agentDir: string,
  input: RunSubagentChildInput,
  tools: AgentTool[],
  beforeTool: (
    name: string,
    id: string,
    args: unknown,
    context?: BeforeToolCallContext,
    signal?: AbortSignal,
  ) => Promise<void>,
  diagnostic?: (error: Error) => void,
  deadlineHooks?: { onController?: (controller: { pause(): void; resume(): void }) => void },
) {
  const limits = {
    deadline: input.policy?.deadlineMs ?? DEFAULT_SUBAGENT_CHILD_DEADLINE_MS,
    events: input.policy?.maxEvents ?? MAX_SUBAGENT_CHILD_EVENTS,
    tools: input.policy?.maxToolCalls ?? MAX_SUBAGENT_CHILD_TOOL_CALLS,
    turns: input.policy?.maxTurns ?? MAX_SUBAGENT_CHILD_TURNS,
    output: input.policy?.maxOutputChars ?? MAX_SUBAGENT_CHILD_OUTPUT_CHARS,
    protocol: input.policy?.maxProtocolChars ?? MAX_SUBAGENT_CHILD_PROTOCOL_CHARS,
  };
  if (Object.values(limits).some((limit) => !Number.isSafeInteger(limit) || limit < 1))
    throw new Error("Invalid subagent execution budget.");
  let structuredOutputCollector: SubagentStructuredOutputCollector | undefined;
  let effectiveTools = tools;
  if (input.request.outputSchema !== undefined) {
    if (!subagentStructuredOutputEnabled()) {
      throw new Error("Subagent structured output (outputSchema) is unavailable.");
    }
    if (tools.some((tool) => tool.name === SUBMIT_RESULT_TOOL_NAME)) {
      throw new Error("Subagent submit_result tool name collision.");
    }
    structuredOutputCollector = createSubagentStructuredOutputCollector(input.request.outputSchema);
    effectiveTools = [
      ...effectiveTools,
      createSubagentSubmitResultTool(structuredOutputCollector, {
        isReportingTurn: () => false,
      }),
    ];
  }
  if (
    input.createAgentMemoryTool &&
    subagentAgentMemoryEnabled() &&
    input.policy?.timeLimit !== "bot" &&
    input.v2Authority?.depth === 1 &&
    input.v2Authority.parentRunId === undefined &&
    input.v2Authority.capabilities.workspaceWrite === true
  ) {
    if (effectiveTools.some((tool) => tool.name === AGENT_MEMORY_TOOL_NAME)) {
      throw new Error("Subagent agent_memory tool name collision.");
    }
    const boundAuthority = input.v2Authority;
    effectiveTools = [
      ...effectiveTools,
      input.createAgentMemoryTool({
        isReportingTurn: () => false,
        assertCurrent: async () => {
          input.signal?.throwIfAborted();
          const live = input.currentV2Authority?.();
          if (
            !live ||
            live.grantId !== boundAuthority.grantId ||
            live.chatId !== boundAuthority.chatId ||
            live.workspaceId !== boundAuthority.workspaceId ||
            live.runId !== boundAuthority.runId ||
            live.authorityRevision !== boundAuthority.authorityRevision ||
            live.expiresAt <= Date.now()
          ) {
            throw new Error("Subagent authority is no longer current; agent_memory write aborted.");
          }
        },
      }),
    ];
  }
  const messages: AssistantMessage[] = [];
  // Recording the helper's conversation must never break the helper itself.
  let recordFailed = false;
  const record = (step: (transcript: SubagentTranscriptRecorder) => void) => {
    if (!input.transcript) return;
    try {
      step(input.transcript);
    } catch (error) {
      if (!recordFailed) {
        recordFailed = true;
        diagnostic?.(error instanceof Error ? error : new Error(String(error)));
      }
    }
  };
  let text = "",
    failure: Error | undefined,
    done = false,
    toolCalls = 0,
    turns = 0,
    events = 0,
    bytes = 0;
  const shouldVerifyResponseModel =
    subagentResponseModelVerifyEnabled() && input.responseModelVerification?.enabled !== false;
  const expectedProviderId = input.runtime.provider?.id ?? input.runtime.model.provider;
  let modelVerificationFailure: SubagentModelVerificationError | undefined;
  let verifiedAssistantCount = 0;
  let accumulatedUsage: SubagentRunUsageSummaryV2 | undefined;
  const withRunUsage = <T extends Record<string, unknown>>(
    result: T,
  ): T & { usage?: SubagentRunUsageSummaryV2 } =>
    accumulatedUsage ? { ...result, usage: accumulatedUsage } : result;
  const child = fork(join(dirname(process.env.AIDEN_CLI_ENTRY!), "subagent-worker.js"), [], {
    cwd: input.workspaceRoot,
    stdio: ["ignore", "ignore", "pipe", "ipc"],
    detached: process.platform !== "win32",
    env: { ...process.env, PI_TELEMETRY: "0", AIDEN_CHILD: "1" },
    execArgv: [],
  });
  const toolAbort = new AbortController(),
    activeTools = new Set<Promise<void>>();
  const kill = (signal: NodeJS.Signals) => {
    try {
      process.kill(process.platform === "win32" ? child.pid! : -child.pid!, signal);
    } catch {
      /* The process group may already have exited. */
    }
  };
  let escalation: ReturnType<typeof setTimeout> | undefined;
  const stop = (error: Error) => {
    if (failure) return;
    failure = error;
    toolAbort.abort(error);
    kill("SIGTERM");
    escalation = setTimeout(() => kill("SIGKILL"), 1000);
  };
  const abort = () => stop(new Error("Subagent cancelled."));
  input.signal?.addEventListener("abort", abort, { once: true });
  let deadlineRemainingMs = limits.deadline;
  let deadlineArmAt = Date.now();
  let deadlinePaused = false;
  let deadlinePausedAt = 0;
  let totalPausedMs = 0;
  let deadlineTimedOut = false;
  let deadlineSettled = false;
  let timer: ReturnType<typeof setTimeout> | undefined = setTimeout(() => {
    deadlineTimedOut = true;
    stop(new Error("Subagent deadline elapsed."));
  }, deadlineRemainingMs);
  const pauseDeadline = () => {
    if (deadlinePaused || deadlineSettled || failure) return;
    const nowMs = Date.now();
    deadlineRemainingMs = Math.max(1, deadlineRemainingMs - Math.max(0, nowMs - deadlineArmAt));
    if (timer) {
      clearTimeout(timer);
      timer = undefined;
    }
    deadlinePaused = true;
    deadlinePausedAt = nowMs;
  };
  const resumeDeadline = () => {
    if (!deadlinePaused || deadlineSettled || failure) return;
    deadlinePaused = false;
    const nowMs = Date.now();
    const pausedDuration = Math.max(0, nowMs - deadlinePausedAt);
    const excessPause = Math.max(
      0,
      totalPausedMs + pausedDuration - MAX_SUBAGENT_ESCALATION_PAUSE_TOTAL_MS,
    );
    totalPausedMs = Math.min(
      MAX_SUBAGENT_ESCALATION_PAUSE_TOTAL_MS,
      totalPausedMs + pausedDuration,
    );
    deadlineRemainingMs = Math.max(0, deadlineRemainingMs - excessPause);
    deadlineArmAt = nowMs;
    if (deadlineRemainingMs <= 0) {
      deadlineTimedOut = true;
      stop(new Error("Subagent deadline elapsed."));
      return;
    }
    timer = setTimeout(() => {
      deadlineTimedOut = true;
      stop(new Error("Subagent deadline elapsed."));
    }, deadlineRemainingMs);
  };
  deadlineHooks?.onController?.({ pause: pauseDeadline, resume: resumeDeadline });
  let stderr = "";
  child.stderr?.on("data", (value) => {
    stderr = (stderr + value.toString()).slice(-8_192);
  });
  const reply = (value: object) => {
    if (child.connected)
      child.send(value, (error) => {
        if (error && !done) stop(error);
      });
  };
  type ChildProtocolEvent =
    | {
        type: "tool";
        id: string;
        name: string;
        args?: ToolCall["arguments"];
        messages?: AgentMessage[];
      }
    | { type: "turn" }
    | { type: "delta"; text?: unknown }
    | { type: "protocol"; chars?: unknown }
    | { type: "assistant"; message?: unknown }
    | { type: "done" }
    | { type: "failure"; message?: unknown };
  child.on("message", (rawEvent: unknown) => {
    if (!rawEvent || typeof rawEvent !== "object") {
      stop(new Error("Invalid child protocol message."));
      return;
    }
    const event = rawEvent as ChildProtocolEvent;
    if (failure) return;
    if (
      ++events > limits.events ||
      (bytes += Buffer.byteLength(JSON.stringify(event))) > limits.protocol
    ) {
      stop(new Error("Subagent protocol budget exhausted."));
      return;
    }
    if (event.type === "tool") {
      if (modelVerificationFailure) {
        reply({ type: "tool-result", id: event.id, error: modelVerificationFailure.message });
        return;
      }
      const latestAssistant = messages.at(-1);
      if (
        shouldVerifyResponseModel &&
        (verifiedAssistantCount === 0 ||
          !latestAssistant ||
          latestAssistant.stopReason === "error" ||
          latestAssistant.stopReason === "aborted")
      ) {
        const err = new SubagentModelVerificationError({
          expected: `${expectedProviderId}/${input.runtime.model.id}`,
          observed: "(none)",
          message:
            "Subagent response model verification failed: subagent attempted a tool call without a verified assistant response.",
        });
        modelVerificationFailure = err;
        stop(err);
        reply({ type: "tool-result", id: event.id, error: err.message });
        return;
      }
      if (++toolCalls > limits.tools) {
        stop(new Error("Subagent tool budget exhausted."));
        return;
      }
      // The helper's saved conversation shows each tool once it is allowed to run.
      let recorded = false;
      let refused = false;
      const operation = (async () => {
        try {
          if (typeof event.id !== "string" || event.id.length > 256)
            throw new Error("Invalid child tool call identity.");
          const tool = effectiveTools.find((tool) => tool.name === event.name);
          if (!tool) throw new Error("Tool outside delegated capability profile.");
          if (!event.args || typeof event.args !== "object" || Array.isArray(event.args))
            throw new Error("Invalid child tool call arguments.");
          const toolCall: ToolCall = {
            type: "toolCall",
            id: event.id,
            name: tool.name,
            arguments: event.args,
          };
          const args = validateToolArguments(tool, toolCall);
          record((transcript) => transcript.toolStarted(event.id, tool.name, args));
          recorded = true;
          const assistantMessage = messages.at(-1);
          if (!assistantMessage) throw new Error("Child tool call has no assistant turn.");
          // A stopped child (deadline, budget, cancel) must not leave the run waiting on an approval gate.
          await new Promise<void>((resolve, reject) => {
            const cancelled = () => reject(toolAbort.signal.reason);
            toolAbort.signal.addEventListener("abort", cancelled, { once: true });
            if (toolAbort.signal.aborted) cancelled();
            beforeTool(
              tool.name,
              event.id,
              args,
              { toolCall, args, assistantMessage, context: { messages, tools: effectiveTools } },
              toolAbort.signal,
            )
              .then(resolve, (error: unknown) => {
                if (!toolAbort.signal.aborted) refused = true;
                reject(error);
              })
              .finally(() => toolAbort.signal.removeEventListener("abort", cancelled));
          });
          if (toolAbort.signal.aborted)
            throw new Error("Subagent cancelled before tool execution.");
          input.telemetry?.toolStarted(tool.name);
          // A "list" call only reads inventories, so the declared tool answers it.
          const result =
            tool.name === "subagent" &&
            input.executeNested &&
            (args as { action?: unknown } | undefined)?.action !== "list"
              ? {
                  content: [
                    {
                      type: "text",
                      text: await input.executeNested(
                        args,
                        toolAbort.signal,
                        event.args?.context === "fork"
                          ? captureLiveSubagentContext({
                              chatId: input.v2Authority!.chatId,
                              parentRunId: input.runId!,
                              messages: event.messages,
                              descendantContextWindow: input.runtime.model.contextWindow,
                            })
                          : undefined,
                      ),
                    },
                  ],
                  details: {},
                }
              : await tool.execute(event.id, args, toolAbort.signal);
          if (Buffer.byteLength(JSON.stringify(result)) > 1024 * 1024)
            throw new Error("The child tool result exceeds its transport budget.");
          // As in the main chat, a tool that ends after the helper was stopped shows as cancelled.
          if (recorded)
            record((transcript) =>
              transcript.toolFinished(
                event.id,
                toolAbort.signal.aborted ? "cancelled" : "completed",
                (result as { details?: unknown }).details,
              ),
            );
          reply({ type: "tool-result", id: event.id, result });
        } catch (error) {
          // As in the main chat: a stop wins, then a refusal, then the failure.
          const status = toolAbort.signal.aborted
            ? ("cancelled" as const)
            : refused
              ? ("blocked" as const)
              : ("failed" as const);
          if (recorded)
            record((transcript) =>
              transcript.toolFinished(
                event.id,
                status,
                safeToolIssueDetails(event.name, status, {
                  content: [
                    { type: "text", text: error instanceof Error ? error.message : String(error) },
                  ],
                }),
              ),
            );
          reply({
            type: "tool-result",
            id: event.id,
            error: error instanceof Error ? error.message : String(error),
          });
        }
      })();
      activeTools.add(operation);
      void operation.finally(() => activeTools.delete(operation));
    } else if (event.type === "turn") {
      // Each model turn's streamed text starts on its own line, so handed-over partial text never runs two turns together.
      if (text && !text.endsWith("\n")) text += "\n";
      if (++turns > limits.turns) stop(new Error("Subagent turn budget exhausted."));
      else {
        input.telemetry?.turnStarted();
        record((transcript) => transcript.messageStarted());
      }
    } else if (event.type === "delta" && typeof event.text === "string") {
      const deltaText = event.text;
      text += deltaText;
      if (text.length > limits.output) stop(new Error("Subagent output budget exhausted."));
      else {
        input.telemetry?.textDelta(deltaText);
        record((transcript) => transcript.textDelta(deltaText));
      }
    } else if (
      event.type === "protocol" &&
      typeof event.chars === "number" &&
      Number.isSafeInteger(event.chars) &&
      event.chars >= 0
    ) {
      bytes += event.chars;
      input.telemetry?.protocolDelta?.(event.chars);
      if (bytes > limits.protocol) stop(new Error("Subagent protocol budget exhausted."));
    } else if (event.type === "assistant") {
      const assistantMessage =
        event.message && typeof event.message === "object"
          ? (event.message as AssistantMessage)
          : undefined;
      if (shouldVerifyResponseModel && !assistantMessage) {
        const err = new SubagentModelVerificationError({
          expected: `${expectedProviderId}/${input.runtime.model.id}`,
          observed: "(missing)",
          message:
            "Subagent response model verification failed: child emitted a malformed assistant frame.",
        });
        modelVerificationFailure = err;
        stop(err);
        return;
      }
      const isTerminalErrorOrAbort =
        assistantMessage?.stopReason === "error" || assistantMessage?.stopReason === "aborted";
      if (shouldVerifyResponseModel && assistantMessage && !isTerminalErrorOrAbort) {
        const verification = verifySubagentResponseModel({
          expectedProviderId,
          expectedModelId: input.runtime.model.id,
          observedModel: assistantMessage.model,
          aliases: input.responseModelVerification?.aliases,
        });
        if (!verification.ok) {
          modelVerificationFailure = new SubagentModelVerificationError(verification);
          stop(modelVerificationFailure);
          return;
        }
        verifiedAssistantCount += 1;
      }
      if (assistantMessage) {
        const usageDelta = subagentRunUsageDeltaFromAssistantMessage(assistantMessage);
        if (usageDelta) {
          accumulatedUsage = accumulateSubagentRunUsage(accumulatedUsage, usageDelta);
        }
        messages.push(assistantMessage);
        input.telemetry?.usage(assistantMessage);
      }
      record((transcript) =>
        transcript.messageEnded(
          terminalAssistantText(event.message ?? {}),
          terminalAssistantActivityAnchors(event.message ?? {}) ?? undefined,
        ),
      );
    } else if (event.type === "done") done = true;
    else if (event.type === "failure")
      stop(
        new Error(
          typeof event.message === "string"
            ? event.message
            : "The model provider returned an error.",
        ),
      );
  });
  try {
    input.telemetry?.starting();
    await new Promise<void>((resolve, reject) => {
      child.once("error", reject);
      child.once("close", (code) => {
        if (failure) reject(failure);
        else if (code !== 0 || !done) {
          if (stderr) diagnostic?.(new Error(stderr));
          reject(new Error("Subagent exited before completing."));
        } else resolve();
      });
      child.send({
        type: "start",
        agentDir,
        cwd: input.workspaceRoot,
        provider: input.runtime.model.provider,
        model: input.runtime.model.id,
        thinkingLevel: input.thinkingLevel,
        prompt: input.request.task,
        systemPrompt: subagentRoleSystemPrompt(input.request.role, {
          contextMode: input.context.mode,
          workspaceRead: input.v2Authority?.capabilities.workspaceRead ?? tools.length > 0,
          workspaceWrite: input.v2Authority?.capabilities.workspaceWrite,
          shell: input.v2Authority?.capabilities.shell,
          delegation: Boolean(input.executeNested),
          permission: input.permission,
          ...(structuredOutputCollector ? { structuredOutputRequired: true } : {}),
          ...(input.acceptanceAttestationRequired ? { acceptanceAttestationRequired: true } : {}),
          ...(input.customAgent ? { customAgent: input.customAgent } : {}),
          ...(input.agentRefinement &&
          subagentRefinementsEnabled() &&
          input.policy?.timeLimit !== "bot" &&
          (input.v2Authority?.depth ?? 1) === 1
            ? { agentRefinement: input.agentRefinement }
            : {}),
          ...(input.agentMemoryPrompt &&
          subagentAgentMemoryEnabled() &&
          input.policy?.timeLimit !== "bot" &&
          (input.v2Authority?.depth ?? 1) === 1
            ? { agentMemoryPrompt: input.agentMemoryPrompt }
            : {}),
          mcpRead: input.v2Authority?.capabilities.mcp.some((scope) =>
            scope.tools.some((tool) => tool.effect === "read"),
          ),
          mcpMutation: input.v2Authority?.capabilities.mcp.some((scope) =>
            scope.tools.some((tool) => tool.effect === "mutating"),
          ),
        }),
        messages: input.context.messages,
        tools: effectiveTools.map(({ name, description, parameters }) => ({
          name,
          description,
          parameters,
        })),
      });
      input.telemetry?.running();
      if (input.signal?.aborted) abort();
    });
    const last = messages.at(-1);
    if (
      !last ||
      last.stopReason === "error" ||
      last.stopReason === "aborted" ||
      last.stopReason === "length"
    )
      throw new Error("The child model returned no successful final answer.");
    const summary = messages
      .flatMap((message) =>
        message.content.filter((part) => part.type === "text").map((part) => part.text),
      )
      .join("\n");
    if (structuredOutputCollector) {
      if (structuredOutputCollector.status !== "valid") {
        const schemaWarning =
          structuredOutputCollector.status === "invalid"
            ? `The child did not submit a valid structured result matching outputSchema (${structuredOutputCollector.lastError ?? "validation failed"}).`
            : "The child finished without calling submit_result to provide a valid structured result matching outputSchema.";
        const partial = summary.trim() ? projectSubagentPartialFindings([summary]) : undefined;
        return withRunUsage({
          role: input.request.role,
          label: input.request.label,
          status: "failed" as const,
          summary: partial?.summary ?? "",
          ...(partial?.summaryTruncated ? { summaryTruncated: true as const } : {}),
          warning: partial?.summary
            ? `${schemaWarning} ${SUBAGENT_PARTIAL_WORK_NOTE}`
            : schemaWarning,
          structuredOutputStatus: structuredOutputCollector.status,
          outputSchemaDigest: structuredOutputCollector.digest,
        });
      }
      const trimmedSummary = summary.trim() || "Submitted structured result.";
      return withRunUsage({
        role: input.request.role,
        label: input.request.label,
        status: "completed" as const,
        summary: trimmedSummary.slice(0, MAX_SUBAGENT_SUMMARY_CHARS),
        ...(trimmedSummary.length > MAX_SUBAGENT_SUMMARY_CHARS
          ? { summaryTruncated: true as const }
          : {}),
        structuredOutput: structuredOutputCollector.value,
        structuredOutputStatus: "valid" as const,
        outputSchemaDigest: structuredOutputCollector.digest,
      });
    }
    return withRunUsage({
      role: input.request.role,
      label: input.request.label,
      status: "completed" as const,
      summary: summary.slice(0, MAX_SUBAGENT_SUMMARY_CHARS),
      ...(summary.length > MAX_SUBAGENT_SUMMARY_CHARS ? { summaryTruncated: true as const } : {}),
    });
  } catch (error) {
    diagnostic?.(error instanceof Error ? error : new Error(String(error)));
    const status = modelVerificationFailure
      ? ("failed" as const)
      : input.signal?.aborted
        ? ("interrupted" as const)
        : deadlineTimedOut
          ? ("timed_out" as const)
          : ("failed" as const);
    const base = {
      role: input.request.role,
      label: input.request.label,
      status,
      summary: "",
      warning:
        modelVerificationFailure?.message ?? "The subagent did not complete this investigation.",
      ...(structuredOutputCollector
        ? {
            structuredOutputStatus: structuredOutputCollector.status,
            outputSchemaDigest: structuredOutputCollector.digest,
          }
        : {}),
    };
    // A failed child's text is not passed on. A stopped or timed-out one hands
    // over what it streamed, filtered like desktop partial work and marked unverified.
    const partial =
      status === "failed" || !text.trim() ? undefined : projectSubagentPartialFindings([text]);
    return withRunUsage(
      partial?.summary.trim()
        ? { ...base, ...partial, warning: `${base.warning} ${SUBAGENT_PARTIAL_WORK_NOTE}` }
        : base,
    );
  } finally {
    deadlineSettled = true;
    toolAbort.abort();
    kill("SIGKILL");
    if (timer) clearTimeout(timer);
    if (escalation) clearTimeout(escalation);
    input.signal?.removeEventListener("abort", abort);
    await Promise.allSettled(activeTools);
    await recordUsages(agentDir, "subagent", messages).catch(() => {});
  }
}
