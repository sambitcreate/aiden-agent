import { createMemoryInlineExtension } from "./extensions/memory.ts";
import { createWebSearchInlineExtension } from "./extensions/web-search.ts";
import { createTodoInlineExtension } from "./extensions/todo.ts";
import { createAdvisorInlineExtension } from "./extensions/advisor.ts";
import { createArtifactsExtension } from "./extensions/artifacts.ts";
import { createMcpExtension } from "./mcp.ts";
import type { InlineExtension } from "@earendil-works/pi-coding-agent";
import { visionAttachmentAlias } from "../../../main/services/vision-attachment-reference.js";
import type { CliBotGenerationRuntime } from "./bots.ts";
import type { BotRuntimeAuthorityAdmission } from "../../../main/services/bot-runtime-authority.js";
import { assertBotRuntimeProviderSelection } from "../../../main/services/bot-runtime-authority.js";
import { mkdirSync } from "node:fs";
import { rm } from "node:fs/promises";
import { createHash } from "node:crypto";
import { join } from "node:path";
import { createAgentSession, DefaultResourceLoader, SessionManager, type AgentSession } from "@earendil-works/pi-coding-agent";
import type { AssistantMessage } from "@earendil-works/pi-ai";
import { createChatStore } from "../../../main/services/chat-store-core.js";
import { ChatActivityRegistry } from "../../../main/services/chat-activity-core.js";
import type { ChatActivitySnapshot } from "../../../renderer/shared/chat-activity.js";
import { HostRunRegistry } from "../../../main/services/host-run-registry.js";
import { createHostRunRecorders } from "../../../main/services/host-runs.js";
import type { ChatStartParams } from "../../../main/services/types.js";
import type { ChatGenerationOwner } from "../../../main/services/chat-generation-owner.js";
import type { UsageRequestSource } from "../../../main/services/usage-store-core.js";
import { ChatTurnAdmission } from "../../../main/services/chat-turn-admission.js";
import { ChatDeletionGate } from "../../../main/services/chat-deletion-gate.js";
import { parseAttachments, withReadableImages } from "../../../main/services/attachment-contract.js";
import { createCliModelRuntime } from "./providers.ts";
import { acquireLease, JsonStore, readJson } from "./state.ts";
import { deleteCliBotSubagentHistory } from "./bot-subagents.ts";
import { createDaemonGenerationBudget, DaemonGenerationRun, DaemonTurnOwner } from "./daemon-turn-lifecycle.ts";
import { createDaemonApprovals } from "./daemon-approvals.ts";
import { createDaemonQuestions } from "./daemon-questions.ts";
import { shouldEnableAskUserQuestionExtension } from "../../../main/services/ask-user-question-extension.js";
import { ASK_USER_QUESTION_TOOL_NAME } from "../../../renderer/shared/ask-user-question.js";
import { workspaceStore, accessFor } from "./workspaces.ts";
import { recordUsage } from "./usage-ledger.ts";
import { messageText } from "./sessions.ts";
import { GenerationTimelineProjector } from "../../../main/services/generation-timeline.js";
import type { GenerationCancellationOrigin } from "../../../renderer/shared/generation-timeline.js";
import { mcpToolActivityLabel } from "../../../main/services/mcp-tool-identity.js";

/**
 * The approval summary a paired phone shows. A call with only a command or path reads
 * like the desktop host's ("Run command: npm test"); anything else stays the exact
 * request, so nothing the call would do is hidden.
 */
export function daemonApprovalSummary(toolName: string, input: unknown): string {
  const args = input !== null && typeof input === "object" && !Array.isArray(input) ? (input as Record<string, unknown>) : undefined;
  const only = (key: string) => {
    const value = args && Object.keys(args).length === 1 ? args[key] : undefined;
    return typeof value === "string" && value.trim() ? value : undefined;
  };
  const readable = toolName === "bash" ? only("command") && `Run command: ${only("command")}`
    : toolName === "read" ? only("path") && `Read file: ${only("path")}`
      : toolName === "ls" ? only("path") && `List folder: ${only("path")}`
        : undefined;
  return readable || `${toolName}: ${JSON.stringify(input)}`;
}

/** One daemon owns this store. CLI imports always copy its journals into new sessions. */
export function createDaemonChats(agentDir: string) {
  let bots: CliBotGenerationRuntime | undefined;
  const root = join(agentDir, "daemon-chats"); mkdirSync(root, { recursive: true, mode: 0o700 });
  // Picture files of deleted chats are cleaned up a couple of minutes later, and once after start.
  const chatStore = createChatStore(async () => root, undefined, { imageSweepDelayMs: 2 * 60 * 1000 });
  chatStore.scheduleImageSweep();
  const activityListeners = new Set<(snapshot: ChatActivitySnapshot) => void>();
  const activity = new ChatActivityRegistry((snapshot) => { for (const listener of activityListeners) listener(snapshot); });
  // The same run journal the desktop keeps: paired desktops observe and steer these runs (`runs:*`, `/host/events`).
  const runs = new HostRunRegistry({ now: Date.now });
  const recorders = createHostRunRecorders((_scope, message) => process.stderr.write(`aiden: ${message}\n`));
  const admission = new ChatTurnAdmission();
  const deletion = new ChatDeletionGate();
  // A journal deletion is a durable roll-forward checkpoint, including after a crash:
  // its chat stays closed from here until recoverChatDeletions finishes the job.
  const tombstones = new JsonStore<string[]>(join(agentDir, "daemon-chat-deletions.json"), []);
  const interrupted = new Map<string, () => void>();
  // Without this record any chat may be one whose deletion committed, so all of them stay closed.
  let deletionRecordFailure: Error | undefined;
  try {
    const ids = readJson<string[]>(tombstones.file, []);
    if (!Array.isArray(ids) || !ids.every((id) => typeof id === "string")) throw new Error(`${tombstones.file} is not a list of chat ids.`);
    for (const id of new Set(ids)) interrupted.set(id, deletion.begin(id));
  } catch (error) {
    deletionRecordFailure = new Error(`Could not read unfinished chat deletions: ${error instanceof Error ? error.message : String(error)}`, { cause: error });
  }
  const turns = new DaemonTurnOwner<DaemonGenerationRun<AgentSession>>({ admission, isDeleting: (id) => deletionRecordFailure !== undefined || deletion.isDeleting(id) });
  const approvals = createDaemonApprovals({
    raised: (prompt) => activity.requestAttention(prompt.approvalId, prompt.streamId, "approval"),
    resolved: (id, decision) => { recorders.recordRunAttentionResolved(runs, id, { kind: "approval", decision }); activity.resolveAttention(id); },
  });
  const questions = createDaemonQuestions({
    raised: (prompt) => activity.requestAttention(prompt.promptId, prompt.streamId, "input"),
    resolved: (id, outcome) => { activity.resolveAttention(id); recorders.recordRunAttentionResolved(runs, id, { kind: "question", outcome }); },
  });
  const sessionPath = (id: string) => join(root, "journals", `${createHash("sha256").update(id).digest("hex")}.jsonl`);
  const llmClient = {
    beginChatTurn: (chatId: string, streamId: string, ownerId: string) => turns.begin(chatId, streamId, ownerId),
    isChatBusy: (id: string) => turns.isBusy(id),
    async waitForChatIdle(id: string) { await turns.waitForIdle(id); return true; },
    /** Stops the chat's turn; the first stop's origin is what its timeline records, as on the desktop. */
    async cancelChat(id: string, origin: GenerationCancellationOrigin = "chat_deletion") {
      admission.releaseChat(id);
      const run = turns.run(id);
      if (run) { const stopping = run.requestStop(origin); questions.detachStream(run.streamId); await stopping; }
    },
    /** A Bot the person paused: its reply ends as their Stop, and the chat is kept. */
    async stopChatWork(id: string) { await llmClient.cancelChat(id, "user_stop"); return llmClient.waitForChatIdle(id); },
    approve: approvals.approve,
    approveAsHost: approvals.approveAsHost,
    answerQuestionnaire: questions.answer,
    answerQuestionnaireAsHost: questions.answerAsHost,
    cancel(streamId: string, ownerId: string) {
      const found = turns.findRun((run) => run.streamId === streamId && run.ownerId === ownerId);
      if (!found) return false;
      void llmClient.cancelChat(found.chatId, "user_stop").catch(() => {}); return true;
    },
    /** Stop a run by its stream id whoever started it (`runs:control`). */
    cancelRun(streamId: string) {
      const found = turns.findRun((run) => run.streamId === streamId);
      if (!found) return false;
      void llmClient.cancelChat(found.chatId, "user_stop").catch(() => {}); return true;
    },
    async start(streamId: string, params: ChatStartParams, owner: ChatGenerationOwner, options: DaemonGenerationOptions) {
      if (!turns.accepting || owner.isDestroyed() || !admission.owns(params.chatId, options.turnId ?? streamId, owner.documentId)) return false;
      let releaseFile: () => void;
      try { releaseFile = acquireLease(sessionPath(params.chatId)); }
      catch (error) { admission.releaseMatching(params.chatId, options.turnId ?? streamId, owner.documentId); throw error; }
      const entry = new DaemonGenerationRun<AgentSession>({ streamId, ownerId: owner.documentId, workspaceId: params.workspaceId });
      // Each step runs whatever an earlier one threw: idle waiters and shutdown read `settled` as all of them.
      const cleanUp = () => {
        const failures: unknown[] = [];
        for (const step of [() => activity.settle(streamId), () => recorders.recordRunSettled(runs, streamId), releaseFile]) {
          try { step(); } catch (error) { failures.push(error); }
        }
        entry.markReleased();
        if (failures.length) throw failures[0];
      };
      const release = () => { if (turns.release(params.chatId, entry)) cleanUp(); };
      let handedOff: boolean;
      try {
        handedOff = turns.handoff(params.chatId, options.turnId ?? streamId, owner.documentId, entry, () => { activity.begin(streamId, params.chatId); recorders.recordRunBegin(runs, streamId, params.chatId, owner); });
      } catch (error) {
        // Registration failed partway, so nothing will ever run or release this entry.
        turns.release(params.chatId, entry);
        admission.releaseMatching(params.chatId, options.turnId ?? streamId, owner.documentId);
        try { cleanUp(); } catch { /* The registration failure is the one to report. */ }
        throw error;
      }
      if (!handedOff) { releaseFile(); return false; }
      void perform(streamId, params, owner, options, entry).finally(release).catch(() => {
        process.stderr.write("aiden: Could not deliver the terminal generation event.\n");
      });
      return true;
    },
  };
  async function perform(streamId: string, params: ChatStartParams, owner: ChatGenerationOwner, options: DaemonGenerationOptions, entry: DaemonGenerationRun<AgentSession>) {
      let unsubscribe = () => {};
      let botAdmission: BotRuntimeAuthorityAdmission | undefined;
      let removeBotAbort = () => {};
      let releaseQuestions = () => {};
      const disposeOwner = owner.onInvalidated(() => entry.requestStopQuietly());
      const budget = createDaemonGenerationBudget(() => entry.requestStopQuietly(), entry.abort.signal);
      // Every event also feeds the run journal, so a paired desktop sees the run even after its owner leaves.
      const send: typeof owner.send = (channel, payload) => { recorders.recordRunNotification(runs, streamId, channel, payload); if (!owner.isDestroyed()) owner.send(channel, payload); };
      const produced: AssistantMessage[] = [];
      let content = "", separator = false;
      const timeline = new GenerationTimelineProjector(streamId, (value) => send("chat:timeline", { streamId, timeline: value }));
      // Extensions open their resources (MCP pool, memory store) before the session exists; a turn that
      // fails before then still runs their shutdown handlers and closers.
      const shutdownHandlers: ((event: { type: "session_shutdown"; reason: "quit" }) => unknown)[] = [];
      const closers: (() => Promise<void>)[] = [];
      try {
        const chat = await chatStore.get(params.chatId);
        if (!chat) throw new Error("The chat is unavailable.");
        if (chat.botId) {
          bots?.assertLegacyChatAllowed?.();
          if (!bots || !options.botAudienceId) throw new Error("This chat requires a Bot capability audience.");
          await bots.assertNotPaused(chat.botId);
          botAdmission = await bots.authority.admit({ audienceId: options.botAudienceId, botId: chat.botId, chatId: chat.id });
          assertBotRuntimeProviderSelection(botAdmission.authority.provider, { providerId: params.providerId, model: params.model });
          const cancel = () => entry.requestStopQuietly();
          botAdmission.signal.addEventListener("abort", cancel, { once: true });
          removeBotAbort = () => botAdmission?.signal.removeEventListener("abort", cancel);
          if (botAdmission.signal.aborted) cancel();
        }
        const workspace = botAdmission ? { id: botAdmission.authority.managedHome.workspaceId, folderPath: botAdmission.authority.workingDirectory } : (await workspaceStore(agentDir).load()).find((workspace) => workspace.id === params.workspaceId);
        if (!workspace) throw new Error("The workspace is unavailable.");
        const unattended = !botAdmission && (options.usageSource === "telegram" || options.usageSource === "scheduled");
        const questionEnabled = !botAdmission && shouldEnableAskUserQuestionExtension({ usageSource: options.usageSource,
          assistantMode: params.mode === "assistant" || params.mode === "assistant-unattended" || params.mode === "assistant-automation",
          botBound: false, rendererOwner: false, remoteOwner: owner.kind === "remote", excluded: options.excludeToolNames?.has(ASK_USER_QUESTION_TOOL_NAME) ?? false });
        if (unattended && (!workspace.folderPath || accessFor(agentDir, workspace.folderPath) !== "full")) throw new Error("Unattended generation requires explicitly granted full workspace access.");
        const cwd = workspace.folderPath || root;
        const assertAuthority = async () => {
          const assertNotStopped = () => { if (entry.stopRequested || owner.isDestroyed()) throw new Error("Generation authority was revoked."); };
          assertNotStopped();
          // A stop can land during this await, and the next step may be the provider request.
          if (botAdmission) { await botAdmission.revalidateBeforeEffect(); assertNotStopped(); return; }
          const current = (await workspaceStore(agentDir).load()).find((item) => item.id === workspace.id);
          if (entry.stopRequested || owner.isDestroyed() || current?.folderPath !== workspace.folderPath || (unattended && accessFor(agentDir, cwd) !== "full")) throw new Error("The unattended workspace authority was revoked.");
        };
        const runtime = await createCliModelRuntime(agentDir);
        const model = runtime.getModel(params.providerId, params.model);
        if (!model) throw new Error("The saved provider/model is unavailable.");
        const botTools = botAdmission ? await bots!.tools(botAdmission) : [];
        const additionalNames: string[] = [];
        const registeredTools: { readonly name: string; readonly label?: string }[] = [];
        // Activity shows MCP tools by their server label, not the generated name.
        timeline.setToolLabels((toolName) => mcpToolActivityLabel([...botTools, ...registeredTools], toolName));
        // A corrupt settings file or wedged shared DB must degrade to
        // no-memory, never brick the generation (desktop parity: llm-client
        // warns and continues without memory).
        const memory = botAdmission || !workspace.folderPath ? undefined : await createMemoryInlineExtension({ agentDir, workspaceRoot: cwd, readOnly: unattended })
          .catch((error: unknown) => {
            process.stderr.write(`[daemon-chats] memory unavailable: ${error instanceof Error ? error.message : error}\n`);
            return { name: "aiden-memory", factory: () => undefined };
          });
        if (memory && "close" in memory && memory.close) closers.push(memory.close);
        const extensions: InlineExtension[] = !memory ? [] : [
          memory,
          createTodoInlineExtension({ latestContext: () => undefined }),
          createMcpExtension(agentDir),
          createAdvisorInlineExtension({ agentDir, latestContext: () => undefined }),
          createArtifactsExtension(agentDir),
        ];
        if (questionEnabled) {
          const binding = questions.bind({ streamId, owner, signal: entry.abort.signal, waiting: () => budget.wait(),
            publish: (prompt) => { if (entry.stopRequested || owner.isDestroyed()) throw new Error("Generation authority was revoked."); send("chat:questionnaire", prompt); } });
          releaseQuestions = binding.release;
          extensions.push(binding.extension);
        }
        if (!botAdmission && workspace.folderPath) {
          const web = await createWebSearchInlineExtension({ agentDir });
          if (web) extensions.push(web);
        }
        const additionalExtensions = extensions.map((extension): InlineExtension => ({
          name: extension.name,
          factory: (pi) => (typeof extension === "function" ? extension : extension.factory)(new Proxy(pi, { get(target, key, receiver) {
            if (key === "registerTool") return (tool: Parameters<typeof pi.registerTool>[0]) => {
              additionalNames.push(tool.name); registeredTools.push(tool); target.registerTool(tool);
            };
            if (key === "on") return (event: string, handler: (event: { type: "session_shutdown"; reason: "quit" }) => unknown) => {
              if (event === "session_shutdown") shutdownHandlers.push(handler);
              return (target.on as (event: string, handler: unknown) => void)(event, handler);
            };
            return Reflect.get(target, key, receiver);
          } })),
        }));
        const loader = new DefaultResourceLoader({ cwd, agentDir, noExtensions: true, noSkills: true, noPromptTemplates: true, noThemes: true,
          extensionFactories: [...additionalExtensions, { name: "aiden-daemon-authority", factory(pi) {
            pi.on("before_agent_start", async (event) => {
              if (!botAdmission) return;
              await assertAuthority();
              const instructions = await bots!.instructions(botAdmission);
              return { systemPrompt: `${event.systemPrompt}\n\n${instructions}` };
            });
            for (const tool of botTools) pi.registerTool({ ...tool, label: tool.label ?? tool.name });
            pi.on("tool_call", async (event) => {
            try {
              await assertAuthority();
              if (botAdmission) return botTools.some((tool) => tool.name === event.toolName) ? undefined : { block: true, reason: "This tool is outside the Bot capability grant." };
              // A structured question asks for input; it grants no file access.
              if (questionEnabled && event.toolName === ASK_USER_QUESTION_TOOL_NAME) return;
              const tier = workspace.folderPath ? accessFor(agentDir, cwd) : "none";
              if (tier === "none") return { block: true, reason: "Workspace tools are disabled." };
              if (tier === "full") return;
              const original = JSON.stringify(event.input);
              if (Buffer.byteLength(original) > 1_700) return { block: true, reason: "The tool request exceeds the remote approval display budget." };
              timeline.toolAwaitingApproval(event.toolCallId);
              const outcome = await approvals.request({ streamId, toolCallId: event.toolCallId, toolName: event.toolName, summary: daemonApprovalSummary(event.toolName, event.input) }, entry.abort.signal, owner.documentId,
                ({ approvalId, toolCallId, toolName, summary }) => send("chat:approval", { streamId, approvalId, toolCallId, toolName, summary }));
              await assertAuthority();
              if (outcome !== "allowed" || JSON.stringify(event.input) !== original || accessFor(agentDir, cwd) === "none") return { block: true, reason: "The tool request was denied, changed or expired." };
            }
            catch (error) { return { block: true, reason: error instanceof Error ? error.message : String(error) }; }
          }); } }],
        });
        await loader.reload(); await assertAuthority();
        const manager = SessionManager.open(sessionPath(params.chatId), join(root, "journals"), cwd);
        const { session } = await createAgentSession({ cwd, agentDir, modelRuntime: runtime, model,
          thinkingLevel: params.thinkingLevel, resourceLoader: loader, sessionManager: manager,
          tools: botAdmission ? botTools.map((tool) => tool.name) : workspace.folderPath ? ["read", "bash", "edit", "write", "grep", "find", "ls", ...additionalNames] : questionEnabled ? [ASK_USER_QUESTION_TOOL_NAME] : [],
        });
        entry.session = session;
        await session.bindExtensions({ mode: "rpc" });
        await assertAuthority();
        unsubscribe = session.subscribe((event) => {
          if (event.type === "message_update" && event.assistantMessageEvent.type === "text_delta") {
            timeline.thinkingEnded();
            const delta = (separator && content ? "\n" : "") + event.assistantMessageEvent.delta;
            separator = false; content += delta; timeline.setContentOffset(content.length);
            send("chat:delta", { streamId, delta });
          }
          if (event.type === "message_update" && event.assistantMessageEvent.type === "thinking_delta") {
            timeline.thinkingStarted(); send("chat:reasoning-delta", { streamId, delta: event.assistantMessageEvent.delta });
          }
          if (event.type === "message_end" && event.message.role === "assistant") { produced.push(event.message); separator = true; }
          if (event.type === "tool_execution_start") {
            timeline.toolStarted(event.toolCallId, event.toolName, event.args);
            send("chat:tool", { streamId, toolName: event.toolName, phase: "call" });
          }
          if (event.type === "tool_execution_end") {
            timeline.toolFinished(event.toolCallId, event.isError ? "failed" : "completed", event.toolName === ASK_USER_QUESTION_TOOL_NAME ? event.result?.details : undefined);
            send("chat:tool", { streamId, toolName: event.toolName, phase: event.isError ? "error" : "result" });
          }
        });
        const input = params.messages.at(-1) ?? chat.messages.at(-1);
        if (!input) throw new Error("A user message is required.");
        const attachments = parseAttachments(withReadableImages(input.attachments)) ?? [];
        const text = [input.content, ...attachments.filter((item) => item.kind === "image" && !model.input.includes("image")).map((item) => `Attached image: ${visionAttachmentAlias(item)} (${item.name}). Use inspect_image to analyze it.`), ...attachments.filter((item) => item.kind === "text").map((item) => `Attachment: ${item.name}\n${item.text ?? ""}`)].join("\n\n");
        await assertAuthority();
        await session.prompt(text, { expandPromptTemplates: false, preflightResult: (accepted) => { if (accepted) options.onTurnAccepted?.(); }, images: (model.input.includes("image") ? attachments : []).flatMap((item) => item.kind === "image" && item.data ? [{ type: "image" as const, data: item.data, mimeType: item.mimeType }] : []) });
        if (entry.stopRequested) throw new Error("Generation cancelled.");
        const last = produced.at(-1);
        if (!last || last.stopReason === "error" || last.stopReason === "aborted") throw new Error(last?.errorMessage ?? "Generation returned no final answer.");
        content ||= produced.map((message) => messageText(message.content)).filter(Boolean).join("\n");
        const finalTimeline = timeline.finish("completed");
        const updated = await chatStore.appendMessage(params.chatId, { role: "assistant", content, timeline: finalTimeline }, { providerId: model.provider, model: model.id });
        entry.persistence = "final_saved";
        send("chat:done", { streamId, content, chat: updated, timeline: finalTimeline }); return true;
      } catch (error) {
        const cancelled = entry.stopRequested;
        const finished = cancelled ? timeline.finish("cancelled", entry.cancellationOrigin) : timeline.finish("failed");
        // A failed final save already closed the projector as completed, but this turn did not complete.
        const finalTimeline = finished.status !== "completed" ? finished
          : { ...finished, status: cancelled ? "cancelled" as const : "failed" as const, ...(cancelled && entry.cancellationOrigin ? { cancellationOrigin: entry.cancellationOrigin } : {}) };
        if (entry.persistence === "none" && (content || produced.length)) {
          entry.persistence = await chatStore.appendMessage(params.chatId, { role: "assistant", content, timeline: finalTimeline }).then(() => "partial_saved" as const, () => {
            process.stderr.write("aiden: Could not persist the partial response.\n");
            return "partial_lost" as const;
          });
        }
        send("chat:error", { streamId, message: error instanceof Error ? error.message : String(error), cancelled, timeline: finalTimeline }); return true;
      } finally {
        budget.dispose(); unsubscribe(); releaseQuestions(); disposeOwner(); removeBotAbort(); botAdmission?.release();
        if (entry.session) {
          try { await entry.session.extensionRunner.emit({ type: "session_shutdown", reason: "quit" }); }
          finally { entry.session.dispose(); }
        } else {
          for (const handler of shutdownHandlers) await Promise.resolve().then(() => handler({ type: "session_shutdown", reason: "quit" })).catch(() => {});
        }
        await Promise.allSettled(closers.map((close) => close()));
        for (const message of produced) await recordUsage(agentDir, options.usageSource, message).catch(() => {});
      }
  }
  return { chatStore, llmClient, activity, runs, admission, deletion, sessionPath,
    /** Unlike a deletion that fails to finish, a lost record cannot be scoped to its chats. */
    assertChatDeletionsReadable() { if (deletionRecordFailure) throw deletionRecordFailure; },
    /** Finishes deletions a crash interrupted. Repeatable: a failure leaves its tombstone and its chat closed. */
    async recoverChatDeletions() {
      if (deletionRecordFailure) throw deletionRecordFailure;
      for (const [id, reopen] of [...interrupted]) {
        await deleteCliBotSubagentHistory(agentDir, id);
        await rm(sessionPath(id), { force: true });
        if (await chatStore.get(id)) await chatStore.remove(id);
        await tombstones.update((values) => { for (let index = values.indexOf(id); index >= 0; index = values.indexOf(id)) values.splice(index, 1); });
        interrupted.delete(id); reopen();
      }
    },
    /** Every activity change (a run began or ended, an approval was raised or settled). */
    onActivityChange(listener: (snapshot: ChatActivitySnapshot) => void) { activityListeners.add(listener); return () => { activityListeners.delete(listener); }; },
    setBots(runtime: CliBotGenerationRuntime) { bots = runtime; },
    /** Closes intake before its first await, so no ingress stopping alongside it can begin a turn. */
    async stop() { const ids = turns.closeIntake(); admission.releaseAll(); const stopping = ids.map((id) => llmClient.cancelChat(id, "application_shutdown")); questions.shutdown(); await Promise.allSettled(stopping); await Promise.all(ids.map((id) => llmClient.waitForChatIdle(id))); },
  };
}

interface DaemonGenerationOptions {
  usageSource: UsageRequestSource;
  turnId?: string;
  botAudienceId?: string;
  excludeToolNames?: ReadonlySet<string>;
  onTurnAccepted?(): void;
}
