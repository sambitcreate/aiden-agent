import { createWorkspaceFilesTouchedNotifier } from "./workspace-files-touched.js";
import { commandOutputHub } from "./command-output-hub.js";
import type { CommandOutputSnapshot } from "../../renderer/shared/command-output.js";
import { aidenAppNavigation } from "./aiden-app-navigation.js";
import type { AgentNoticeV1 } from "../../renderer/shared/agent-notices.js";
import { botFullComputerLabel } from "../../renderer/shared/bot-capabilities.js";
import { thisComputerLabel } from "../../renderer/shared/computer-noun.js";
import { aidenAppToolUnavailableReason, createAidenAppTools } from "./aiden-app-tools.js";
import {
  createAidenUsageTool,
  createAidenWindowTool,
  createCreateImagesStudioTool,
  createImagesStudioRequiresApproval,
} from "./aiden-utility-tools.js";
import { createTerminalPanelTool, terminalPanelRequiresApproval } from "./terminal-panel-tool.js";
import { createAidenManageMcpTool } from "./mcp-manage-tool.js";
import { createAidenManageProvidersTool } from "./provider-manage-tool.js";
import { createAidenManageChatsTool } from "./chat-manage-tool.js";
import { createAidenManageWorkspacesTool } from "./workspace-manage-tool.js";
import { createAidenGitTool } from "./git-manage-tool.js";
import { createPullRequestTool } from "./github/pull-request-tool.js";
import { createAidenBotsTool } from "./bot-bridge-tool.js";
import { createAidenProposeSkillTool } from "./skill-propose-tool.js";
import { createAidenProposeAutomationTool } from "./automation-propose-tool.js";
import { createAidenVoiceTool } from "./voice-control-tool.js";
import { createAidenSystemProposalsTool, COMMAND_BY_ID } from "./system-proposals-tool.js";
import {
  AIDEN_REPORT_PROBLEM_TOOL_NAME,
  createAidenReportProblemTool,
} from "./report-problem-tool.js";
import { applyKeybindingMutation, effectiveBindings } from "../../renderer/shared/keybindings.js";
import { isAuxiliaryWindow } from "../windows/auxiliary-windows.js";
import type { AppProposalRef } from "../../renderer/shared/app-proposals.js";
import { appControlsService } from "./app-controls-main.js";
import {
  decideGenerationTerminal,
  hasVisibleAssistantOutput,
  runAdmittedGeneration,
  runEveryStep,
  settleGenerationOwnership,
  shouldSkipEmptyCancelledReply,
  type GenerationOwnershipEntry,
} from "./generation-settlement.js";
import type { ChatCancelOptions } from "./chat-cancel.js";
import type { AppControlPanel } from "../../renderer/shared/app-controls.js";
import { canUseProviderAuthenticatedMcp } from "./mcp-provider-auth-core.js";
import { providerRegistry } from "./provider-registry.js";
import {
  adoptChatCacheWarmer,
  canWarmForegroundChat,
  PiCacheWarmer,
  settleReplyCacheWarmer,
  stopAllPiCacheWarmers,
  withPiCacheWarming,
} from "./pi-cache-warming.js";
import { usageLimits } from "./usage-limit-main.js";
import { withUsageLimitWait } from "./usage-limit-stream.js";
import { spending } from "./spending-main.js";
import { createSpendingMeter, responseCostUsd, spendCounts } from "./spending-service.js";
import {
  parseApprovalModel,
  type ApprovalMode,
  type MacGrantClass,
} from "../../renderer/shared/approval-mode.js";
import {
  currentWorkspaceApproval,
  generationApprovalPolicy,
  legacyAccessOf,
  runJudgeAvailable,
} from "./approval-gate/run-approval.js";
import { CHAT_AUDIENCE_PROMPT_LIFETIME_MS } from "./chat-orchestration/audience.js";
import {
  ownerRequestText,
  RunTaint,
  runTaintHistoryOfRun,
  runTaintPersonText,
  toolResultSaysOutside,
} from "./approval-gate/run-taint.js";
import { declaredReadOnlyHint } from "./approval-gate/tool-classes.js";
import {
  approvalJudgeAction,
  createApprovalJudge,
  type ApprovalJudge,
} from "./approval-judge/judge.js";
import { approvalJudgeComplete } from "./approval-judge/model-complete.js";
import type { SpendingOwner } from "./spending-core.js";
import { createLocalClassifierModels } from "./pi-local-classifier.js";
import { piResourcesForSkillSnapshot } from "./skill-tools.js";
import {
  createChatAgentsInstructions,
  createChatMcpServersSection,
  journaledMcpServersSection,
} from "./chat-prompt-sections.js";
import { aidenConfigDir } from "./aiden-config-dir.js";
import {
  assertCustomModelImageLimit,
  customModelThinkingLevels,
  prepareCustomModelToolContext,
} from "../../renderer/shared/custom-model-options.js";
import {
  compactionEngineFrom,
  configuredCompactionReserveTokens,
  resolveCompactionModelBudget,
} from "../../renderer/shared/compaction.js";
import { createVccRecallTool } from "./pi-vcc/recall.js";
import { attachWorkspaceToolOutputs } from "./tool-output-runtime.js";
// Chat generation via pi's embedded agent loop (@earendil-works/pi-agent-core +
// pi-ai). A fresh Agent runs per generation: it owns multi-step tool calling
// (folder-scoped coding tools, Exa search, Agent Skills, MCP servers) and
// streams assistant text. Text, local-model reasoning, and tool activity are
// pushed to the exact renderer document that owns the generation.
//
// Workspaces bind a folder + a permission level. In "ask" mode the agent pauses
// before any mutating tool (write/edit/run_command) via pi's `beforeToolCall`
// hook and waits for the user to Allow or Deny in the UI.

import {
  type AgentContext,
  type AgentMessage,
  type AgentTool,
} from "@earendil-works/pi-agent-core";
import { convertToLlm, DEFAULT_COMPACTION_SETTINGS } from "./pi-legacy-harness.js";
import {
  createInitialSystemMessage,
  toToolDeclaration,
  type AssistantMessage,
} from "@earendil-works/pi-ai";
import { access } from "node:fs/promises";
import { join } from "node:path";
import { app, BrowserWindow, ipcMain, logger } from "../platform.js";
import { buildAgentTools, buildSchedulingTools } from "./tools.js";
import {
  BROWSER_MUTATION_TOOL_NAMES,
  browserToolApprovalSummary,
  browserLocalFileRequest,
  createBrowserAgentTools,
  canUseBrowserTools,
  isBrowserToolName,
} from "./browser-tools.js";
import {
  prepareBrowserToolApproval,
  assertBrowserToolApproval,
  type BrowserToolApproval,
} from "./browser/approval.js";
import type { PreparedBrowserFile } from "./browser/files.js";
import { createBrowserDiscovery } from "./browser-discovery.js";
import { resolveBrowserAgentAccess } from "../../renderer/shared/browser.js";
import { chatRunRefusal } from "../../renderer/shared/chat-visibility.js";
import {
  canUseDeviceTools,
  createDeviceAgentTools,
  deviceToolApprovalSummary,
  isDeviceToolName,
} from "./devices/device-tools.js";
import { devicesEnabled } from "./devices/feature-flag.js";
import { geminiLiveEnabled } from "./gemini-live/feature-flag.js";
import { webSearchService } from "./web-search-main.js";
import { WEB_FETCH_TOOL_NAME } from "../../renderer/shared/web-extract.js";
import { CHECK_BACK_TOOL_NAME } from "../../renderer/shared/check-backs.js";
import { goalLoopEnabled, PROPOSE_GOAL_TOOL_NAME } from "../../renderer/shared/goal.js";
import { createProposeGoalTool } from "./goal/propose-goal-tool.js";
import {
  CHILD_CHATS_TOOL_NAME,
  SUBMIT_RESULT_TOOL_NAME,
  childChatsEnabled,
} from "../../renderer/shared/child-chats.js";
import { webFetchService } from "./web-fetch-main.js";
import { createVisionAnalysisTool, INSPECT_IMAGE_TOOL_NAME } from "./vision-analysis-tool.js";
import {
  APPROVAL_TOOL_NAMES,
  buildPinnedCodingTools,
  summarizeToolCall,
  writeWorkspaceBinaryFile,
} from "./coding-tools.js";
import {
  BOT_FILE_TOOL_NAMES,
  buildBotFileTools,
  type BotFileToolLocation,
} from "./bot-file-tool-router.js";
import { generationGitContext } from "./generation-git-context.js";
import {
  capturePostTurnCheckpointAndPrune,
  capturePreTurnCheckpoint,
} from "./git-turn-checkpoints.js";
import { configStore } from "./config-store.js";
import { chatStore } from "./chat-store.js";
import { createChatMcpAppsExtension, mcpAppsTurnNoteForChat } from "./mcp-apps-main.js";
import { reconcileTurnThinkingLevel } from "./chat-thinking-level-reconcile.js";
import { generationModelMeta } from "./chat-model-selection-meta.js";
import { botStore } from "./bot-store.js";
import { resolveBotForGeneration, type BotWorkspacePromptAuthority } from "./bot-system-prompt.js";
import {
  assertExactBotProviderDispatch,
  prepareBotGeneration,
  type PreparedBotGeneration,
} from "./bot-generation-preparation.js";
import { selectCanonicalBotChat } from "./bot-canonical-chat.js";
import {
  botRuntimeAuthority,
  BOT_DESKTOP_AUDIENCE_ID,
  resolveBotRuntimeCatalogSnapshot,
  resolveBotRuntimeApprovedRoots,
  type BotRuntimeApprovedRoot,
} from "./bot-runtime-authority-main.js";
import type { BotRuntimeAuthorityAdmission } from "./bot-runtime-authority.js";
import { hostPlatformCapabilities } from "./host-platform-capabilities.js";
import {
  fileWriteRuleTool,
  stricterPageRule,
  workspaceAutoWouldJudge,
  workspaceRuleHost,
  workspaceToolApproval,
} from "./approval-gate/workspace-tool-approval.js";
import { pageRuleFor } from "./approval-rules/resolve-main.js";
import {
  ApprovalAnalytics,
  approvalAnalyticsMode,
  type ApprovalAnalyticsMode,
} from "./approval-gate/approval-analytics.js";
import {
  hostRunRegistry,
  recordRunAttentionResolved,
  recordRunBegin,
  recordRunNotification,
  recordRunSettled,
} from "./host-runs-main.js";
import { chatTriage } from "./chat-triage-main.js";
import { pendingAttentionRecorder } from "./chat-pending-attention-main.js";
import type { HostRunPendingPrompt } from "./host-run-registry.js";
import {
  botManagedWorkspace,
  resolveBotRuntimeMcpConnectionIdentities,
  resolveBotRuntimeSkills,
} from "./bot-capability-services-main.js";
import { mcpAgentToolDescriptor } from "./mcp-agent-tool-descriptor.js";
import {
  botMcpLiveToolMatchesGrant,
  exactBotMcpToolNames,
  exactBotSkillToolNames,
  filterExactBotSubagentMcpInventory,
  filterBotSkillSnapshot,
  protectAdmittedBotTool,
  isComputerUseCapabilityTool,
} from "./bot-tool-authority.js";
import { mcpAgentToolIdentity, mcpToolActivityLabel } from "./mcp-tool-identity.js";
import { createShareImageTool, SHARE_IMAGE_TOOL_NAME } from "./share-image-tool.js";
import { type SkillRegistrySnapshot, withoutSkills } from "./skill-registry.js";
import { buildSystemPrompt } from "./chat-system-prompt.js";
import { skillRegistry } from "./skill-registry-main.js";
import { DESKTOP_ARTIFACT_SKILLS } from "./workspace-artifacts/skill.js";
import { DESKTOP_HOOK_SKILLS } from "./hooks-skill.js";
import { HOOKS_TOOL_NAME, createHooksTool, runsWorkspaceChatHooks } from "./hooks-tool.js";
import { getHookService } from "./hooks/hook-service-main.js";
import { hookScopesFor } from "./hooks/hook-config.js";

const DESKTOP_ONLY_APP_TOOL_NAMES: ReadonlySet<string> = new Set([
  "aiden_window",
  "terminal_panel",
  "create_images_studio",
  "aiden_manage_mcp",
  "aiden_manage_providers",
  "aiden_manage_chats",
  "aiden_manage_workspaces",
  "aiden_bots",
  "aiden_propose_skill",
  "aiden_propose_automation",
  "aiden_voice",
  "aiden_system_proposals",
]);
import { DESIGN_CANVAS_SKILLS } from "./design-canvas/skill.js";
import {
  assistantTurnTextSeparator,
  buildAgentRuntimeOptions,
  NATIVE_PDF_APIS,
  reconcileTerminalAssistantProjection,
  terminalAssistantActivityAnchors,
  terminalAssistantReasoning,
  terminalAssistantThinkingSegments,
  terminalAssistantText,
  resolveGenerationThinkingLevel,
  runtimeSupportsImages,
  runtimeSupportsPdf,
  settleGenerationCleanup,
  shouldExposeReasoning,
  waitForGenerationStateClear,
} from "./generation-runtime.js";
import { modelsCatalog } from "./models-catalog.js";
import { ANTHROPIC_PROVIDER_ID } from "./anthropic-provider.js";
import {
  preflightBotModelAuth,
  resolveBotModelRuntime,
  resolveModelRuntime,
  type ResolvedModelRuntime,
} from "./model-runtime.js";
import { admitBotAfterProviderAuthPreflight } from "./bot-provider-auth-admission-core.js";
import { isBotPaused } from "./bot-pause-main.js";
import {
  AssistantRequestUsageTracker,
  assistantUsageRecord,
  isLocalModelProvider,
  modelOperationUsageRecord,
  reportedTokens,
  unreportedUsageRecord,
} from "./usage-accounting.js";
import {
  ASSISTANT_TURN_STATS_VERSION,
  addTurnUsage,
  type AssistantTurnUsageV1,
} from "../../renderer/shared/assistant-turn-stats.js";
import { usageStore } from "./usage-store.js";
import { storedPiAssistantMessage } from "./pi-message-storage.js";
import {
  createPostTurnSettlementQueue,
  DEFAULT_POST_TURN_DRAIN_TIMEOUT_MS,
} from "./post-turn-settlement-queue.js";
import { chatTurnSettlementForRenderer } from "./visible-chat-projection.js";
import { cancelWorkspaceGenerationsAndSettle } from "./workspace-mutation-gate.js";
import type {
  ApprovalDecision,
  Attachment,
  Chat,
  ChatMessage,
  ChatStartParams,
  WorkspacePermission,
  StoredProvider,
} from "./types.js";
import type { BotDefinition } from "../../renderer/shared/bots.js";
import type { UsageRequestSource } from "./usage-store-core.js";
import type { ProviderFailureV1 } from "../../renderer/shared/provider-failure.js";
import type { ChatContextPressureV1 } from "../../renderer/shared/context-pressure.js";
import { compactionFailureLogMetadata } from "./provider-failure.js";
import { MAX_CUT_OFF_CONTINUATIONS } from "./cut-off-reply.js";
import {
  MAX_STOP_HOOK_CONTINUATIONS,
  createRunInputContexts,
  createWorkspaceChatHooks,
  endWorkspaceChatSession,
  markWorkspaceChatCompacted,
  preCompactCompactionOptions,
  runPromptIntakeHooks,
  screenRunInputWithHooks,
  hookContextMessage,
} from "./workspace-chat-hooks.js";
import { chatSurfaceHooks } from "./agent-surface-hooks.js";
import type { ComputerUseController } from "./computer-use/controller.js";
import {
  authorizeAllowedComputerUseAction,
  COMPUTER_USE_ACCESS_SUMMARY,
  createComputerUseAccessGate,
  type ComputerUseAccessDecision,
} from "./computer-use/access-gate.js";
import {
  COMPUTER_USE_ACCESS_APPROVAL_KIND,
  COMPUTER_USE_ACCESS_SCOPES,
} from "../../renderer/shared/computer-use-access.js";
import type { ComputerUseArgs } from "./computer-use/schema.js";
import { COMPUTER_USE_TOOL_NAME } from "./computer-use/tool.js";
import {
  FORM_FILL_TOOL_NAME,
  currentFormFillAttachments,
  FormFillService,
  type FormFillApprovalDescriptor,
} from "./form-fill/service.js";
import { formFillTurnNote } from "./form-fill/tool.js";
import { FORM_FILL_MUTATION_AVAILABLE } from "../../renderer/shared/form-fill-availability.js";
import {
  toolApprovalPreview,
  type ToolApprovalPreview,
} from "../../renderer/shared/tool-approval-preview.js";
import { commandReadingForCall } from "../../renderer/shared/command-reading.js";
import { homedir } from "node:os";
import { formFillArtifacts, formFillRuntime } from "./form-fill/artifacts.js";
import {
  EDIT_AUTOMATION_TOOL_NAME,
  SCHEDULE_TOOL_NAME,
  attachAssistantScheduleMcpApproval,
  prepareAssistantEditAutomationProposal,
  prepareStandardScheduleApproval,
  repairAssistantScheduleMcpTarget,
  resolveAssistantScheduleMcpServers,
  resolveAssistantScheduleProject,
  scheduleToolRequiresApproval,
  summarizeEditAutomationToolCall,
  summarizeScheduleToolCall,
} from "./schedule-tool.js";
import {
  ToolApprovalCoordinator,
  toolApprovalBlockReason,
  toolCallApprovalEffect,
  type ToolApprovalDecisionPayload,
} from "./tool-approval.js";
import { botApprovals } from "./bot-runtime/bot-approvals-main.js";
import {
  assertToolApprovalWorkspace,
  assertWorkspaceApprovalIdentity,
  captureWorkspaceApprovalIdentity,
  MAC_GRANT_OFFER,
  sameWorkspaceApprovalIdentity,
  SCOPED_APPROVAL_OFFER,
  type ToolApprovalRuleTarget,
  type WorkspaceApprovalIdentity,
} from "./tool-approval-rules.js";
import { toolApprovalRules } from "./tool-approval-rules-main.js";
import { chatMessageToPiMessage, chatUserTextWithAttachments } from "./generation-messages.js";
import { warmPdfTextCacheFromBase64 } from "./pdf-extract.js";
import { createPiCompactionModels, type PiCompactionEvent } from "./pi-compaction-core.js";
import {
  AIDEN_CHAT_MESSAGE_MARKER,
  beginPiVisibleTurnLease,
  piCompactionSessionStore,
  recordPiEffectRecoveryBoundary,
  syncChatMessagesToPiSession,
  projectVisibleHistoryWithoutSkills,
  ensurePiForkSummary,
  type PiVisibleTurnLease,
} from "./pi-compaction-session-store.js";
import { isHookBlockedPrompt } from "./hook-blocked-prompt.js";
import { piRuntimeEffectStore } from "./pi-runtime-effect-store.js";
import { createInMemoryPiSession } from "./pi-session-repository-port.js";
import type { PiSessionPort } from "./pi-session-port.js";
import { computerUseCanEverRun, createComputerUseController } from "./computer-use/runtime.js";
import { computerUseStatus } from "./computer-use/status.js";
import { computerUseSupported } from "./computer-use/platform.js";
import { GenerationTimelineProjector, safeToolIssueDetails } from "./generation-timeline.js";
import { canHostAcpHarness, createAcpGenerationHost } from "./acp/generation-host.js";
import { acpHosts } from "./acp/hosts.js";
import { captureRootIdentity } from "./acp/client-files.js";
import { createAcpScratchDirectories } from "./acp/scratch-directory.js";
import { isAcpHarnessProvider } from "../../renderer/shared/acp-harness.js";
import { advisorRuntime } from "./advisor-runtime-main.js";
import {
  ADVISOR_NO_CHOOSER_TURN_NOTE,
  ADVISOR_TOOL_NAME,
  advisorCandidatesFromProviders,
  type AdvisorExtensionInput,
} from "./advisor-runtime.js";
import { snapshotAdvisorRuntimeMessages } from "./advisor-context.js";
import {
  chatStoreInitializationTerminalAppend,
  persistGenerationInitializationTerminal,
} from "./generation-initialization-terminal.js";
import type {
  GenerationCancellationOrigin,
  GenerationTimeline,
} from "../../renderer/shared/generation-timeline.js";
import {
  assertGenerationContextCapacity,
  updateGenerationContextOptions,
  chatContextPressureFromProjection,
  createGenerationContextTransform,
  modelRetainsSystemUpdates,
} from "./generation-context.js";
import { defaultMediaLimitStore, mediaRouteForModel } from "./media-limit.js";
import { chatTurnPromptCache, promptCacheTtlMs } from "./prompt-cache-lifetimes.js";
import {
  chatPromptCacheTelemetry,
  chatPromptGenerationStopped,
  chatPromptPrefixCompacted,
} from "./chat-prompt-cache-state.js";
import {
  chatCompactionPrecomputes,
  precomputeWithinSpendingLimit,
} from "./compaction-precompute.js";
import {
  invalidateChatContextJournal,
  lastPromptCacheMiss,
  rememberChatContextProfile,
  rememberPromptCacheRefresh,
  rememberPromptCacheRetention,
} from "./context-pressure.js";
import { formatPromptCacheMissLog, withPromptCacheTelemetry } from "./pi-cache-telemetry.js";
import { chatSideCallPrefixes, withSideCallPrefixLedger } from "./side-call-prefix.js";
import { generationEmergencyUserError } from "./generation-emergency-outcome.js";
import { attachClaimCheck } from "../../renderer/shared/claim-check.js";
import {
  MAX_ATTACHMENT_INLINE_BYTES,
  MAX_ATTACHMENTS_PER_MESSAGE,
} from "../../renderer/shared/attachment-contract.js";
import { assertManagedWorktreeAdmission } from "./managed-worktree-admission.js";
import {
  assertWorkspaceFolderPresent,
  restoreNoWorkspaceFolder,
} from "./workspace-folder-presence.js";
import { OPENAI_CODEX_PROVIDER_ID } from "./codex-provider.js";
import { GOOGLE_PROVIDER_ID } from "./google-provider.js";
import type { ChatGenerationOwner } from "./chat-generation-owner.js";
import {
  activateComputerUseStream,
  activatedComputerUseStreamIds,
  cancelComputerUseAndSettle,
  ComputerUseGenerationGate,
} from "./computer-use/generation-gate.js";
import type { NotificationChannel } from "../../renderer/preload-channels.js";
import { startLocalModelLoadMonitor, type LocalModelLoadMonitor } from "./local-runtime-status.js";
import { isLocalProviderDeployment } from "../../renderer/shared/provider-deployment.js";
import {
  buildAssistantSystemPrompt,
  withUnattendedAssistantContract,
} from "./assistant/system-prompt.js";
import { assistantMcpServerInventory } from "./assistant/mcp-tool.js";
import {
  assertScheduledGenerationProvider,
  scheduledProviderFingerprint,
} from "./schedule-provider-binding.js";
import { createPiTurnContextPreparation } from "./pi-turn-context.js";
import { endRunAfterIgnoredToolRecovery } from "./assistant/tool-loop-guard.js";
import type { ToolApprovalDetails } from "../../renderer/shared/assistant.js";
import { DEFAULT_SUBAGENT_CANCELLATION_GRACE_MS } from "./subagents/subagent-child-runner.js";
import {
  createWorkflowWorktreeInspector,
  readGitHeadSha,
} from "./subagents/workflow-resume-service.js";
import {
  assistantSettingsPages,
  settingsPathLabel,
} from "../../renderer/shared/settings-section.js";
import {
  SUBAGENT_TRANSCRIPT_TURN_END_WAIT_MS,
  SubagentSupervisor,
} from "./subagents/subagent-supervisor.js";
import { chatActivityRegistry } from "./chat-activity.js";
import { interruptedWaits } from "./interrupted-waits-main.js";
import { clipInterruptedWaitSummary } from "./interrupted-reply.js";
import { interruptedWaitSettled } from "../../renderer/shared/interrupted-reply.js";
import { createSubagentTool } from "./subagents/subagent-tool.js";
import {
  parseSubagentModelSettings,
  subagentModelToolOptions,
  type SubagentModelPolicy,
} from "./subagents/subagent-model-selection.js";
import {
  createSubagentChildModelResolver,
  savedThinkingLevelFor,
  subagentModelCandidatesFromSettings,
} from "./subagents/subagent-model-runtime.js";
import { listConfiguredProviders } from "./provider-list-main.js";
import {
  subagentsAllowedForGeneration,
  subagentWorkspaceWriteAllowedForGeneration,
} from "./subagents/eligibility.js";
import {
  subagentBackgroundEnabled,
  subagentAcceptanceGatesEnabled,
  subagentCustomAgentsEnabled,
  subagentForkModeV2Enabled,
  subagentPipelinesEnabled,
  subagentWorkflowScriptsEnabled,
  subagentWorkflowResumeEnabled,
  subagentResponseModelVerifyEnabled,
  subagentStructuredOutputEnabled,
  subagentChildMcpEnabled,
  subagentChildMcpMutationsEnabled,
  subagentChildDelegationEnabled,
  subagentChildShellEnabled,
  subagentChildWriteEnabled,
  subagentChildWebEnabled,
  subagentWorktreeEnabled,
} from "./subagents/feature-flag.js";
import { subagentWorkspaceRevisionV2 } from "./subagents/subagent-workspace-write.js";
import { inheritedSubagentReadToolCeiling } from "./subagents/capability-profile.js";
import { SubagentEventProjector } from "./subagents/subagent-event-projector.js";
import { subagentRunStore, subagentTranscriptStore } from "./subagents/subagent-run-store.js";
import { createSubagentTranscriptFactory } from "./subagents/subagent-transcript-store.js";
import type { SubagentTranscriptUpdateV1 } from "../../renderer/shared/subagent-transcript.js";
import { createForegroundSubagentPersistenceV2 } from "./subagents/subagent-foreground-persistence-v2.js";
import { WorkflowResourceTrustStore } from "./subagents/workflow-resources.js";
import { launchElectronWorkflowScriptProcess } from "./subagents/workflow-script-process-electron.js";
import { subagentHealthMetrics } from "./subagents/subagent-health-metrics.js";
import { subagentRuntimeRegistry } from "./subagents/child-agent-runtime.js";
import { subagentControlMainV2 } from "./subagents/subagent-control-main.js";
import {
  acknowledgeWorkflowResumeClaim,
  backgroundSubagentMain,
  backgroundSubagentNoticesMain,
  ensureBackgroundSubagentReady,
  subagentEscalationRegistryMain,
  workflowProcessRegistryMain,
  subagentWorktreeManagerMain,
} from "./subagents/background-subagent-main.js";
import { createSubagentBackgroundBridge } from "./subagents/subagent-background-bridge.js";
import { getSubagentAgentsService } from "./subagents/subagent-agents-service-main.js";
import { resolveDesktopSubagentAgentProfileContext } from "./subagents/subagent-memory-refinements-main.js";
import { resolveEffectiveSubagentWatchdogConfig } from "./subagents/watchdog/subagent-watchdog-core.js";
import { createSubagentWatchdogController } from "./subagents/watchdog/subagent-watchdog-runner.js";
import { getSubagentWatchdogService } from "./subagents/watchdog/subagent-watchdog-service-main.js";
import { resolveProductionSubagentMcpInventory } from "./subagents/subagent-mcp-inventory-production.js";
import type { SubagentMcpScopeV2 } from "./subagents/authority-v2.js";
import {
  projectRequestableSubagentMcpInventoryV2,
  projectRequestableSubagentMcpMutationInventoryV2,
} from "./subagents/request-capabilities-v2.js";
import { productionSubagentMcpMutationHost } from "./subagents/subagent-mcp-mutation-production.js";
import { resolveSubagentShellRunnerBinary } from "./subagents/subagent-shell-runner-io.js";
import {
  adaptSubagentRunSnapshotV2ToV1,
  isSafeSubagentIdentifier,
  subagentMessageReference,
} from "../../renderer/shared/subagent-runs.js";
import { workspaceMutationGate } from "./workspace-mutation-gate.js";
import { workspaceOperationRegistry } from "./workspace-operation-registry.js";
import {
  preparedSkillPromptForCurrentTurn,
  formatPreparedSkillInvocation,
  type PreparedSkillInvocation,
} from "./skill-invocation-turn.js";
import { SLASH_LIMITS } from "../../renderer/shared/slash-commands.js";
import { ChatDeletionGate } from "./chat-deletion-gate.js";
import * as llmTurnGates from "./llm-turn-gates-main.js";
import {
  authoritativeChatGenerationMode,
  authoritativeChatWorkspaceId,
} from "./chat-workspace-authority.js";
import { ChatWorkspaceMutationGate } from "./chat-workspace-mutation-gate.js";
import { ChatTurnAdmission } from "./chat-turn-admission.js";
import type { ChatTurnLease } from "./chat-turn-admission.js";
import {
  createChatRunInputAdmission,
  type ChatRunInputHooks,
  type ChatRunInputAdmissionRequest,
  type ChatRunInputAdmissionResult,
  type ChatRunInputGenerationRef,
} from "./chat-run-input-admission.js";
import { createChatOwedTurns, type OwedTurnPlan } from "./chat-owed-turns.js";
import { owedTurnStartRequest, type OwedTurnContext } from "./chat-owed-turn-start.js";
import { goalTurnHooks } from "./goal/goal-turn-hooks.js";
import {
  createOwedTurnPrompts,
  withPromptLifetime,
  type OwedTurnPromptLifetime,
} from "./chat-owed-turn-prompts.js";
import { SubagentChatBatch } from "./subagents/subagent-chat-batch.js";
import { loadHelperConversation } from "./subagents/subagent-follow-up.js";
import { persistedChatReferencesSubagentRun } from "./chat-workspace-authority.js";
import { persistedChatWorkspaceId } from "../../renderer/shared/chat-workspace.js";
import { btwOperationRegistry, btwService } from "./rpiv-btw/service.js";
import { createPiCodemodeTool } from "./pi-codemode.js";
import { createPiToolDiscovery } from "./pi-tool-discovery.js";
import { NO_LATE_MCP_DISCOVERY, type McpLateDiscovery } from "./mcp-tool-discovery-core.js";
import { isPiCodemodeCallable } from "./pi-runtime-tool.js";
import {
  ON_DEMAND_DECLARED_ENTRY,
  declareOnDemandLoadNotes,
  onDemandDeclaredNames,
  onDemandDeclaredOfBranch,
} from "./on-demand-tools.js";
import { visualizeGuideLoadNotes } from "./generative-ui-guide.js";
import {
  chatHeadJournaling,
  chatStateRequestMessages,
  extensionChatState,
  journaledChatState,
  memoryFactLinesInBranch,
  planChatTurnState,
  turnNoteMessage,
  withHeadChatState,
  withApprovedMemoryFacts,
  withoutForgottenFactsSession,
  type ChatTurnState,
} from "./chat-frozen-state.js";
import { assembleChatPrompt, buildWorkspaceChatBasePrompt } from "./chat-prompt-assembly.js";
import { rememberStableHead } from "./prompt-cache-breakpoints.js";
import {
  PiAgentRuntimeHarness,
  isPiManagedCancellationError,
  piAgentRuntimeExtensions,
  resolvePiAgentRuntimeStaticContributions,
  type PiAgentRuntimeExtension,
  type PiRuntimeStopEvent,
} from "./pi-agent-runtime-harness.js";
import {
  approvedMemoryFactLines,
  createMemoryExtension,
  authorizeMemoryProposal,
  authorizeMemoryRemoval,
  memoryMetadataForChat,
  memoryProvenanceForGeneration,
  memoryScopeForChat,
  FORGET_MEMORY_TOOL_NAME,
} from "./memory-context.js";
import { MAIN_MEMORY_RECALL_DRAIN_TIMEOUT_MS, memoryStore } from "./memory-store-main.js";
import { memoryEnabledForChat } from "./memory-policy.js";
import { piUpgradeRolloutStore } from "./pi-upgrade-rollout-main.js";
import {
  piUpgradeBehaviorEnabledAtStartup,
  piUpgradeChatBehaviorEligible,
  piUpgradeMemoryEligible,
} from "./pi-upgrade-rollout.js";
import { isPackagedRuntime } from "../runtime-mode.js";
import type { MemoryProvenance, MemoryScope } from "./memory-store.js";
import { createPiModelImageReferences } from "./pi-model-image-references.js";
import {
  classifierApprovalFor,
  createPiModelTools,
  piModelOperationProviderLabel,
  piModelOperationsSystemPrompt,
  IMAGE_GENERATION_UNAVAILABLE_PROMPT,
  piModelOperationUsage,
} from "./pi-model-tools.js";
import {
  createDisplayImageExtensionRuntime,
  displayedAssistantImageUsage,
  DISPLAY_IMAGE_TOOL_NAME,
  shouldEnableImageGeneration,
  planModelOperationsForChat,
} from "./display-image-extension.js";
import { imageGeneration } from "./image-generation/runtime-main.js";
import {
  IMAGE_GENERATION_PROVIDER_NAMES,
  isImageGenerationProviderId,
  type ImageGenerationSnapshot,
} from "../../renderer/shared/image-generation/types.js";
import {
  CHAT_ARTIFACT_EVENT_VERSION,
  CHAT_ARTIFACT_VERSION,
  type ChatHtmlArtifactV1,
} from "../../renderer/shared/chat-artifacts.js";
import { MAX_HTML_ARTIFACTS_PER_RESPONSE } from "../../renderer/shared/generative-ui.js";
import { displayImageArtifactStore } from "./display-image-artifact-store.js";
import {
  createGenerativeUiExtensionRuntime,
  displayedAssistantHtmlUsage,
  GENERATIVE_UI_EXTENSION_ID,
  GENERATIVE_UI_TOOL_NAME,
  prepareGenerativeUiTurnStore,
  shouldEnableGenerativeUiExtension,
  createVisualizeGuideTool,
} from "./generative-ui-extension.js";
import { agentNoticeRun } from "./follow-through/notice-delivery.js";
import {
  chatToolOffers,
  personWroteChatTurn,
  offersChildChats,
  chatTurnArgsToolRefusal,
  chatTurnAudienceFor,
  chatTurnToolRefusal,
  screenedPromptAnswersPerson,
  declaresAppTools,
  declaresWindowTools,
  firstTurnToolRefusal,
  preloadedVisualToolNames,
  refusedForWantOfWindow,
  windowlessChatTurn,
  type ChatToolSurface,
  type TurnToolRefusal,
} from "./chat-turn-tool-policy.js";
import { createGenerativeUiDraftSession } from "./generative-ui-draft.js";
import { createUiDraftSession } from "./aiden-ui-draft.js";
import { withoutVisualSnapshots } from "../../renderer/shared/visual-snapshots.js";
import { withoutGrabbedElementThumbnails } from "../../renderer/shared/browser-element-grab.js";
import { displayedAssistantUiCount } from "./aiden-ui-tool.js";
import { visualSnapshotImages } from "./visual-snapshot-core.js";
import { enqueueVisualSnapshots, previewVisualSnapshot } from "./visual-snapshot-service.js";
import type { ChatUiVisualV1 } from "../../renderer/shared/aiden-ui/types.js";
import { wrapGenerativeUiHtml } from "./generative-ui-html.js";
import { registerGenerativeUiPreviewDocument } from "./generative-ui-preview-store.js";
import {
  createArtifactPlacementLedger,
  imageAttachmentPlacements,
  presentPlacedImage,
} from "./generative-ui-placements.js";
import { generativeUiArtifactStore } from "./generative-ui-artifact-store.js";
import { generationHasVisibleOutput } from "./generation-visible-output.js";
import {
  createAskUserQuestionExtension,
  resolveAskUserQuestionTimeoutMs,
  shouldEnableAskUserQuestionExtension,
} from "./ask-user-question-extension.js";
import {
  AskUserQuestionCoordinator,
  type AskUserQuestionRespondOutcome,
} from "./ask-user-question-coordinator.js";
import {
  ASK_USER_QUESTION_TOOL_NAME,
  ASK_USER_QUESTION_VERSION,
} from "../../renderer/shared/ask-user-question.js";
import { createTodoExtension, shouldEnableTodoExtension } from "./rpiv-todo/extension.js";
import {
  createWorkspaceArtifactTool,
  WORKSPACE_ARTIFACT_TOOL_NAME,
  workspaceArtifactCallApproval,
  type WorkspaceArtifactCallApproval,
} from "./workspace-artifacts/tool.js";
import {
  notifyWorkspaceArtifactsChanged,
  workspaceArtifactRunner,
  workspaceArtifactStore,
} from "./workspace-artifacts/main.js";
import { TODO_TOOL_NAME } from "./rpiv-todo/contract.js";
import { loadDurableTodoSnapshot } from "./rpiv-todo/snapshot.js";
import { writeDiagnosticEvent } from "./diagnostic-journal.js";
import { todoSnapshotDiagnostic } from "./rpiv-todo/diagnostics.js";
import { todoSnapshotForRenderer } from "../../renderer/shared/todo.js";
import { chatProgressEvents } from "./chat-progress-events.js";
import { GenerationDeltaCoalescer } from "./generation-delta-coalescer.js";
import { DesktopLiveStreamAccumulator } from "./desktop-stream-handoff.js";
import { desktopHandoffTickets } from "./desktop-stream-handoff-main.js";
import type { DesktopHandoffLiveStreamSnapshot } from "../../renderer/shared/chat-handoff.js";
import { randomUUID } from "node:crypto";
import { designLiveEnabled, designModeEnabled } from "./studio/feature-flags.js";
import {
  designCanvasSnapshots,
  designCanvasStore,
  designCanvasViews,
  designGrants,
  designModeExit,
  designLiveChats,
  designModeConsent,
  designPendingEntries,
  designAppRoots,
  designAppFrameErrors,
  designAppServers,
  designBoardServers,
  designAppSaveWatcher,
  designComponentDiscovery,
  designMdOffers,
  designMdReader,
  discoverWorkspaceComponents,
  discoverWorkspaceComponentsForFile,
  recentWrittenPages,
} from "./design-canvas/main.js";
import {
  createDesignMdTurn,
  withDesignModeSection,
  type DesignMdTurn,
} from "./design-canvas/design-md/turn.js";
import {
  createDesignNoteOffers,
  designMdLive,
  designMdTurnDeps,
  designOfferable,
  designStylesPlaceable,
} from "./design-canvas/design-md/turn-wiring.js";
import { placeDraftedStylesFrame } from "./design-canvas/styles-frames.js";
import { reportAnalyticsEvent } from "./analytics/analytics-report.js";
import { deviceBucket } from "../../renderer/shared/design-canvas/app-devices.js";
import { designCanvasLoader } from "./design-canvas/lazy-main.js";
import { designTurnPages } from "./design-canvas/views.js";
import {
  createDesignCanvasTools,
  designCanvasToolsAllowed,
  designModePromptSection,
  type DesignPromptMode,
  designModeToolAllowed,
} from "./design-canvas/canvas-tools.js";
import { createDesignModeTool, DESIGN_MODE_TOOL_NAME } from "./design-canvas/design-mode-tool.js";
import { createDesignAppTool } from "./design-canvas/app-server/app-tool.js";
import { installedAppNetwork } from "./design-canvas/app-frames/app-network-main.js";
import { readAppTokensForDraft, runDesignInspect } from "./design-canvas/app-frames/app-inspect.js";
import { chatSurface } from "../../renderer/shared/chat-visibility.js";
import {
  CANVAS_STATUS_SECTION,
  canvasPromptLine,
  withCanvasStatusNote,
} from "../../renderer/shared/design-canvas/canvas-summary.js";
import { withJournaledCanvasStatusNote } from "./design-canvas/status-note.js";
import {
  placeArtifactsOnCanvas,
  placeImagesOnCanvas,
  type CanvasArtifact,
} from "./design-canvas/artifact-frames.js";
import {
  createWrittenRouteTurn,
  EARLIER_PAGES_LIMIT,
  placeWrittenComponentsOnCanvas,
  placeWrittenPagesOnCanvas,
  routeWrittenFile,
  writtenFilePath,
  writtenRouteData,
} from "./design-canvas/written-pages.js";
import { readCanvasConfig } from "./design-canvas/canvas-config.js";
import { locateDesignMd } from "./design-canvas/design-md/locate.js";
import { inspectDesignFrame } from "./design-canvas/frame-render.js";
import { inspectDesignPage } from "./design-canvas/inspect.js";
import {
  createWrittenPageInspector,
  DESIGN_PAGE_INSPECT_SECTION,
  withDesignInspectNote,
  type WrittenPageInspector,
} from "./design-canvas/inspect-note.js";
import { designUrl } from "../../renderer/shared/design-canvas/url.js";
import { frameShowingDesignPage } from "../../renderer/shared/design-canvas/schema.js";
import {
  DESIGN_CANVAS_UPDATED_CHANNEL,
  type DesignCanvasUpdated,
} from "../handlers/design-canvas.js";

subagentRuntimeRegistry.setHealthMetrics(subagentHealthMetrics);
subagentRuntimeRegistry.setLimits({
  usageLimits: (owner, providerLabel, extra) =>
    usageLimits.streamOptions(owner, providerLabel, extra),
  spending,
});
subagentRuntimeRegistry.setRuntimeFaultReporter((source) => {
  logger.warn("subagents", `Pi child runtime fault (${source}).`);
});

type GenerationPermission = WorkspacePermission | "read-only";

/** Canvas tools held back until the person enters design mode during the turn. */
interface EnteredCanvasTools {
  /**
   * Adds the held canvas tools and the design-mode prompt section once design
   * mode is on, the canvas status note on the turn's first design step, and
   * the report on pages written in the last step (`withDesignInspectNote`).
   */
  prepare(context: AgentContext, signal?: AbortSignal): Promise<AgentContext>;
  /**
   * The canvas status line for the turn's first request, when design mode is
   * on as the turn starts. Taking it counts as this turn's note.
   */
  initialStatusLine(): Promise<string | undefined>;
  /** The held canvas tools once entered, for codemode's late deferred tools. */
  deferred(): readonly AgentTool[];
  /**
   * Settles a design-system or DESIGN.md offer this turn's status note
   * carried: logged as made once the turn ended normally, or offered again on
   * a later turn when it failed or was stopped. A DESIGN.md draft the turn
   * wrote is reported then too.
   */
  settleDesignSystemOffer(delivered: boolean): void;
}

/**
 * Per stream, the command digest each allowed workspace_artifact approval card
 * showed, by tool call id. The tool consumes its entry first thing, and only
 * a save whose commands match that digest records an approval. A stream's
 * entries go when it ends.
 */
const approvedWorkspaceArtifactCalls = new Map<string, Map<string, string>>();

function takeApprovedWorkspaceArtifactCall(
  streamId: string,
  toolCallId: string,
): string | undefined {
  const calls = approvedWorkspaceArtifactCalls.get(streamId);
  const digest = calls?.get(toolCallId);
  calls?.delete(toolCallId);
  return digest;
}

function uniqueResponseImages(
  sharedImages: readonly Attachment[],
  displayedImages: readonly Attachment[],
): Attachment[] {
  const images = [...sharedImages];
  for (const attachment of displayedImages) {
    if (images.some((item) => item.id === attachment.id || item.data === attachment.data)) {
      continue;
    }
    images.push(attachment);
  }
  return images;
}

/** What a turn read when it started: the portable Agent Slider and its chat's own level. */
export interface TurnSettingsSnapshot {
  readonly agentSlider: unknown;
  readonly chatThinkingLevel?: Chat["thinkingLevel"];
  readonly botId?: string;
}

export interface GenerationExecutionOptions {
  /** Internal-only execution policy. Renderer chat starts always use the workspace permission. */
  permission?: GenerationPermission;
  /** Scheduled and other background runs can withhold tools that would recurse or mutate. */
  excludeToolNames?: ReadonlySet<string>;
  /** Computer Use always requires a live renderer approval surface unless explicitly enabled. */
  allowComputerUse?: boolean;
  /** Privacy-safe accounting category for this model call. */
  usageSource?: UsageRequestSource;
  /** Withhold connector tools when their mutation semantics cannot be enforced. */
  allowMcpTools?: boolean;
  /** Exact MCP server identities approved for an unattended generation. */
  mcpServerIds?: readonly string[];
  /** Exact main-owned MCP connection fingerprints approved for this run. */
  mcpServerBindings?: readonly import("./types.js").ScheduledMcpServerBinding[];
  /** Exact Assistant-approved inference connection fingerprint. */
  providerFingerprint?: string;
  /** Internal foreground policy; scheduled/background callers explicitly disable delegation. */
  allowSubagents?: boolean;
  /** Main-owned lease token spanning user-message persistence through generation registration. */
  turnId?: string;
  /** Fires once the persisted turn has synchronously transferred to generation ownership. */
  onTurnAccepted?: () => void;
  /**
   * Main-owned: receives the settings and chat this turn resolved its model
   * and level from, so a send is counted against that state and not a later
   * Settings edit.
   */
  onTurnSettings?: (snapshot: TurnSettingsSnapshot) => void;
  /** Main-owned: a paired device sent this turn and sees visuals as snapshots. */
  visualAudience?: "remote";
  /** Main-owned stable principal used for the versioned Bot Full Access notice. */
  botAudienceId?: string;
  /**
   * Main-owned follow-up turn nobody is watching (a background job ended, a
   * followed pull request or a "done when" check needs the agent). Approvals
   * and questions are unavailable for the whole turn.
   */
  unattended?: boolean;
  /**
   * The paired device that sent this turn cannot answer a question prompt.
   * The question tool stays declared and its call is refused.
   */
  questionPromptsUnavailable?: boolean;
  /**
   * The surface cannot answer approvals (an outside MCP app): turns get
   * recall-only memory rather than write tools whose card nobody can answer.
   */
  approvalsUnavailable?: boolean;
  /**
   * Main-owned: the lead chat that started this chat sent this turn (Phase 5).
   * Its questions wait 30 minutes for the person, like its approval cards.
   */
  leadChatTurn?: boolean;
  /**
   * Main-owned: a scheduled task's run (on its schedule, from a trigger, or
   * from Run now). Aiden started it, so it can't set check-backs, suggest a
   * goal or start chats (`aidenStartedTurn`).
   */
  scheduledRun?: boolean;
  /**
   * Main-owned: this turn answers input UserPromptSubmit already accepted
   * while the chat's previous run was going, so the hooks do not screen it
   * again and what they said then is this turn's prompt context.
   */
  screenedPrompt?: { messageId: string; context?: string };
  /**
   * Main-owned: a round of a keep-going goal the person set. Attended (its
   * approvals and questions wait for the person), but Aiden began it, so it
   * may not set check-backs (`TURN_ARGS_REFUSAL_RULES`).
   */
  goalRound?: boolean;
  /**
   * Main-owned: this turn answers on another model than the chat's own (a
   * scheduled task running in the chat it was made in). Its saved messages
   * never change the chat's stored model.
   */
  keepChatModel?: boolean;
  /**
   * Main-owned: an unattended turn started to resume this one workflow
   * (`workflowResumeGeneration`). It declares workflow resume, and its only
   * permitted launch is `resume_workflow` for exactly this workflow.
   */
  workflowResumeGrant?: string;
}

interface BotGenerationAuthorityContext {
  admission: BotRuntimeAuthorityAdmission;
  prepared: PreparedBotGeneration<ResolvedModelRuntime>;
}

interface LoadMonitorState {
  monitor: LocalModelLoadMonitor;
  readyEmitted: boolean;
}

interface OwnerBoundGeneration extends GenerationOwnershipEntry {
  chatId: string;
  owner: ChatGenerationOwner;
  ownerInvalidationListeners?: Set<() => void>;
  stopCacheWarming?: () => void;
  cancelRequested: boolean;
  cancellationOrigin?: GenerationCancellationOrigin;
  takeBackOnEmpty?: boolean;
  rendererDetached: boolean;
  /** Nobody attends this run's prompts, so a refused one is not left for the Inbox. */
  promptsUnattended: boolean;
  computerUse?: ComputerUseController;
  formFill?: FormFillService;
  loadMonitor?: LoadMonitorState;
}

interface ActiveGeneration extends OwnerBoundGeneration {
  agent: PiAgentRuntimeHarness;
  /** Set when a computer_use or fill_form call first reaches the access gate. */
  computerUseActivated?: boolean;
  /** Set when mid-flight run input (steer/queue/notice) commits to the chat during this run. */
  midFlightInputCommitted?: boolean;
  completion: Promise<void> | null;
  /** A steered send stops this run's still-running subagents. */
  stopSubagentsForGuidance?: () => void;
  /** UserPromptSubmit for mid-flight input, in a chat that runs hooks. */
  inputHooks?: ChatRunInputHooks;
  /** Saved input this run's queue no longer takes becomes the chat's next turn. */
  owedTurn?: ChatRunInputGenerationRef["owedTurn"];
  /** Whether this run declared workflow resume and may call it for `workflowId`. */
  runsWorkflowResume?: (workflowId: string) => boolean;
  /** The lead chat that started this chat steered or queued a message into the run. */
  leadChatInput?: ChatRunInputGenerationRef["leadChatInput"];
  /** A notice quoting outside text was saved into the run. */
  outsideInput?: ChatRunInputGenerationRef["outsideInput"];
  /** Full timeline snapshot getter for revision-gap fallback. */
  timelineSnapshot?: () => { timeline: GenerationTimeline; revision: number };
}

const active = new Map<string, ActiveGeneration>();
const CHAT_CANCEL_SETTLEMENT_GRACE_MS = 5_000;
const WORKSPACE_CANCEL_SETTLEMENT_GRACE_MS = 5_000;
/** What must happen if the current step of a run's start throws. */
interface GenerationEscape {
  settle(): Promise<void>;
}

interface InitializingGeneration extends OwnerBoundGeneration {
  controller: AbortController;
  skillInvocation?: PreparedSkillInvocation;
  skillPrompt?: string;
}

const initializing = new Map<string, InitializingGeneration>();
const computerUseGenerationGate = new ComputerUseGenerationGate();
const chatDeletionGate = llmTurnGates.chatDeletionGate ?? new ChatDeletionGate();
const chatWorkspaceMutationGate =
  llmTurnGates.chatWorkspaceMutationGate ?? new ChatWorkspaceMutationGate();
/** The person steered or queued input into a chat: if another chat started it, it is theirs now. */
async function personSteeredStartedChat(chatId: string): Promise<void> {
  const { chatLinks } = await import("./chat-orchestration/links-main.js");
  await chatLinks.restore();
  if (!chatLinks.get(chatId)) return;
  await (
    await import("./chat-orchestration/child-chats-main.js")
  ).personTookOverStartedChat(chatId);
}

const runInputAdmission = createChatRunInputAdmission({
  active,
  isChatDeleting: (chatId) => chatDeletionGate.isDeleting(chatId),
  appendMessage: async (chatId, message, meta) => {
    const updated = await chatStore.appendMessage(chatId, message, meta);
    for (const entry of active.values()) {
      if (entry.chatId === chatId) entry.midFlightInputCommitted = true;
    }
    return updated;
  },
  readChat: (chatId) => chatStore.getWithImageReferences(chatId),
  // A steer or follow-up is the person writing in the chat, so it ends a
  // snooze, and a chat another chat started is theirs from now on (Phase 5).
  onPersonWrote: (chatId) => {
    void chatTriage.wake(chatId).catch((error: unknown) => {
      logger.warn("inbox", "Could not end the chat's snooze after its steer or follow-up.", error);
    });
    void personSteeredStartedChat(chatId).catch((error: unknown) => {
      logger.warn(
        "chat-orchestration",
        "Could not record that the person took over a started chat.",
        error,
      );
    });
  },
});
const chatCopyGate = llmTurnGates.chatCopyGate ?? new ChatWorkspaceMutationGate();
const chatTurnAdmission = llmTurnGates.chatTurnAdmission ?? new ChatTurnAdmission();

/**
 * Saved input a run ended without answering: Pi closed its queue while the
 * input was being saved, or the run ended on a turn that never read it.
 * Either way the chat owes it a turn, which starts here once the run settles.
 */
const owedTurns = createChatOwedTurns<OwedTurnContext, GenerationCancellationOrigin>({
  refuses: (chatId) => quitInProgress || chatDeletionGate.isDeleting(chatId),
  start: startOwedTurn,
  onStartError: (error) => logger.warn("pi", "Could not start the chat's owed turn.", error),
});

/**
 * The chat's next turn, for saved input its previous run never answered.
 * It is an ordinary chat turn started in main, like a phone's: subagents,
 * connectors and every other tool the settled run had, with approvals and
 * questions waiting for whoever answers first, a desktop window showing the
 * chat or a paired phone. It declares the chat's tools like a turn in the
 * chat's window; calls that need that window (Computer Use, the hooks tool,
 * the browser, the design canvas and the rest `chatTurnToolRefusal` names)
 * are refused, because no window owns the turn.
 * The chat's latest message is the owed input, so the turn answers it. A
 * Stop that reached the settled run after it recorded its outcome stops
 * this turn at once, so the person sees one stopped turn.
 */
function startOwedTurn(plan: OwedTurnPlan<OwedTurnContext, GenerationCancellationOrigin>): void {
  const streamId = `owed-${Date.now().toString(36)}-${randomUUID().slice(0, 8)}`;
  const owner: ChatGenerationOwner = {
    id: 0,
    documentId: `owed:${streamId}`,
    isDestroyed: () => false,
    send: (channel, payload) => owedTurnPrompts.publish(plan.chatId, channel, payload),
    onInvalidated: () => () => undefined,
  };
  const lease = llmClient.beginChatTurn(plan.chatId, streamId, owner.documentId);
  if (!lease) {
    // Another turn holds the chat; the saved input stays as history.
    logger.warn("pi", `The chat's owed turn after stream ${plan.settledStreamId} could not begin.`);
    return;
  }
  lease.settleAsyncWork();
  const request = owedTurnStartRequest(plan, streamId);
  const started = llmClient.start(streamId, request.params, owner, request.options);
  // The start registers the turn before its first await, so this Stop finds it.
  if (plan.stopOrigin) llmClient.cancel(streamId, plan.stopOrigin);
  started.then(
    (ok) => {
      if (!ok) lease.release();
    },
    (error: unknown) => {
      lease.release();
      lease.settleAsyncWork();
      logger.warn(
        "pi",
        `The chat's owed turn after stream ${plan.settledStreamId} failed to start.`,
        error,
      );
    },
  );
}

/** What a run that can owe its chat a turn ran with: an owed turn or a goal round starts with the same. */
function owedTurnContextOf(
  params: ChatStartParams,
  options: GenerationExecutionOptions,
): OwedTurnContext {
  return {
    ...(params.workspaceId !== undefined ? { workspaceId: params.workspaceId } : {}),
    providerId: params.providerId,
    model: params.model,
    ...(params.thinkingLevel !== undefined ? { thinkingLevel: params.thinkingLevel } : {}),
    ...(params.inlineVisuals !== undefined ? { inlineVisuals: params.inlineVisuals } : {}),
    ...(options.visualAudience !== undefined ? { visualAudience: options.visualAudience } : {}),
    ...(options.excludeToolNames !== undefined
      ? { excludeToolNames: options.excludeToolNames }
      : {}),
  };
}

/**
 * Work that holds the chat's turn. A cancelled subagent that is still draining
 * is left out: its parent already settled it, so it must not trap queued sends
 * or new turns behind a stuck provider stream.
 */
function chatHasGenerationOwnership(chatId: string): boolean {
  return (
    [...initializing.values()].some((entry) => entry.chatId === chatId) ||
    [...active.values()].some((entry) => entry.chatId === chatId) ||
    subagentRuntimeRegistry.hasLiveChatChildren(chatId) ||
    // A settled run is still saving input it owes the chat a turn for.
    owedTurns.isHolding(chatId)
  );
}

/** A started turn, or the chat's turn is held by live generation work. */
function chatTurnIsHeld(chatId: string): boolean {
  return chatTurnAdmission.isAdmitted(chatId) || chatHasGenerationOwnership(chatId);
}

/**
 * Wait until `busy()` is false, waking early once the chat's running
 * generations complete. False when the settlement grace ran out first.
 */
async function waitForChatSettlement(
  chatId: string,
  busy: () => boolean,
  graceMs = CHAT_CANCEL_SETTLEMENT_GRACE_MS,
): Promise<boolean> {
  const deadline = Date.now() + graceMs;
  // Long waits (a scheduled task waiting its turn) poll less often.
  const pollMs = graceMs > CHAT_CANCEL_SETTLEMENT_GRACE_MS ? 250 : 25;
  while (busy()) {
    const remaining = deadline - Date.now();
    if (remaining <= 0) return false;
    const completions = [...active.values()]
      .filter((entry) => entry.chatId === chatId && entry.completion)
      .map((entry) => entry.completion!);
    const pause = new Promise<void>((resolve) => setTimeout(resolve, Math.min(pollMs, remaining)));
    if (completions.length > 0) {
      await Promise.race([Promise.allSettled(completions), pause]);
    } else {
      await pause;
    }
  }
  return true;
}

/** Cancel every starting and running generation of the chat, and its subagents. */
function cancelChatGenerations(chatId: string, origin: GenerationCancellationOrigin): void {
  for (const [streamId, entry] of [...initializing.entries()]) {
    if (entry.chatId === chatId) llmClient.cancel(streamId, origin);
  }
  for (const [streamId, entry] of [...active.entries()]) {
    if (entry.chatId === chatId) llmClient.cancel(streamId, origin);
  }
  owedTurns.stopChat(chatId, origin);
  subagentRuntimeRegistry.abortChat(chatId);
}

function botWorkspacePromptAuthority(
  context: BotGenerationAuthorityContext,
  roots: readonly BotRuntimeApprovedRoot[],
): BotWorkspacePromptAuthority {
  const { files } = context.admission.authority;
  if (files.mode === "full_mac") {
    return { mode: "full_mac", botHome: files.botHome };
  }
  if (files.mode === "off") return { mode: "off", botHome: false };
  return {
    mode: "scoped",
    botHome: files.botHome,
    approvedRoots: roots.map(({ root }) => root),
  };
}

function botHasOrdinaryCapability(
  context: BotGenerationAuthorityContext,
  kind: "web" | "browser" | "computer_use" | "computer" | "schedules" | "subagents" | "tasks",
): boolean {
  return context.admission.authority.otherCapabilities.some((grant) => grant.kind === kind);
}

async function prepareBotSkillAuthority(
  context: BotGenerationAuthorityContext,
  snapshot: SkillRegistrySnapshot,
  currentSkills: Parameters<typeof exactBotSkillToolNames>[1],
): Promise<{ snapshot: SkillRegistrySnapshot; toolNames: ReadonlySet<string> }> {
  const resolved = await resolveBotRuntimeSkills(context.admission.authority.botId);
  const allowedToolNames = exactBotSkillToolNames(
    context.admission.authority,
    currentSkills,
    resolved,
    snapshot,
  );
  // Prove the captured instructions still correspond to the admitted catalog
  // before either prompt resources or tool schemas can expose them.
  await context.admission.revalidateBeforeEffect();
  return {
    snapshot: filterBotSkillSnapshot(snapshot, allowedToolNames, context.admission),
    toolNames: allowedToolNames,
  };
}

const notifyWorkspaceFilesTouched = createWorkspaceFilesTouchedNotifier({
  // A skill the agent just wrote must not be hidden by the registry's short-lived snapshot.
  invalidate: (workspaceId) => skillRegistry.invalidate(workspaceId),
  broadcast: (workspaceId) => ipcMain.broadcast("workspace:files-touched", { workspaceId }),
});

function broadcastChatSettled(
  streamId: string,
  chatId: string,
  workspaceId: string | undefined,
  fallbackWorkspaceId: string | undefined,
): void {
  chatActivityRegistry.settle(streamId);
  recordRunSettled(hostRunRegistry, streamId);
  chatProgressEvents.settle(chatId, streamId);
  const normalizedWorkspaceId = persistedChatWorkspaceId(workspaceId ?? fallbackWorkspaceId);
  if (!isSafeSubagentIdentifier(chatId) || !isSafeSubagentIdentifier(normalizedWorkspaceId)) {
    return;
  }
  ipcMain.broadcast("chats:settled", {
    chatId,
    workspaceId: normalizedWorkspaceId,
  });
}

function queuedGuidanceText(messages: readonly { role: string; content?: unknown }[]): string[] {
  return messages.flatMap((message) =>
    message.role === "user" && typeof message.content === "string" && message.content.trim()
      ? [message.content]
      : [],
  );
}

/**
 * Guidance whose visible save Stop stopped waiting for, and which then did not
 * land. The stream's terminal has already been sent, so it goes to the window
 * that owned the stream on its own channel.
 */
export function returnLateGuidance(
  owner: Pick<ChatGenerationOwner, "kind" | "isDestroyed" | "send"> | undefined,
  chatId: string,
  streamId: string,
  guidance: string[],
): void {
  if (guidance.length === 0) return;
  // Steer is desktop-only; a paired-device owner has no draft to restore into.
  if (!owner || owner.kind === "remote" || owner.isDestroyed()) {
    logger.warn("pi", `Late guidance for stream ${streamId} had no window to return to.`);
    return;
  }
  try {
    owner.send("chat:guidance-returned", { chatId, streamId, undeliveredGuidance: guidance });
  } catch (error) {
    logger.warn("pi", `Could not return late guidance for stream ${streamId}.`, error);
  }
}

function ownerForStream(streamId: string): ChatGenerationOwner | undefined {
  return active.get(streamId)?.owner ?? initializing.get(streamId)?.owner;
}

const deltaCoalescer = new GenerationDeltaCoalescer();
const desktopLiveAccumulator = new DesktopLiveStreamAccumulator();

function subscribeStreamOwnerInvalidation(streamId: string, listener: () => void): () => void {
  const entry = active.get(streamId) ?? initializing.get(streamId);
  if (!entry || entry.rendererDetached || entry.owner.isDestroyed()) {
    queueMicrotask(() => {
      try {
        listener();
      } catch {
        // Invalidation callbacks are advisory.
      }
    });
    return () => {};
  }
  const listeners = (entry.ownerInvalidationListeners ??= new Set());
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

function notifyStreamOwnerInvalidated(entry: ActiveGeneration | InitializingGeneration): void {
  const listeners = entry.ownerInvalidationListeners;
  if (!listeners || listeners.size === 0) return;
  entry.ownerInvalidationListeners = undefined;
  for (const listener of [...listeners]) {
    try {
      listener();
    } catch {
      // Invalidation callbacks are advisory.
    }
  }
}

/** End this entry's ownership. Repeat calls for the same entry do nothing. */
function settleGeneration<Entry extends GenerationOwnershipEntry>(
  streamId: string,
  params: { chatId: string; workspaceId?: string },
  entry: Entry,
  owners: Map<string, Entry>,
): void {
  desktopLiveAccumulator.delete(streamId);
  commandOutputHub.releaseStream(streamId);
  if ("ownerInvalidationListeners" in entry && entry.ownerInvalidationListeners instanceof Set) {
    entry.ownerInvalidationListeners.clear();
  }
  settleGenerationOwnership(streamId, entry, owners, {
    forgetApprovedArtifacts: () => approvedWorkspaceArtifactCalls.delete(streamId),
    releaseApprovals: () => {
      approvalModes.delete(streamId);
      approvals.releaseStream(streamId);
    },
    releaseQuestionnaires: () => questionnaires.releaseStream(streamId),
    broadcastSettled: () =>
      broadcastChatSettled(streamId, params.chatId, entry.workspaceId, params.workspaceId),
  });
}

/**
 * Helper conversation updates go only to the window that owns the stream.
 * They are not journaled: each one is already saved, and a window that joins
 * later reads the saved copy. Paired devices get nothing until the Remote
 * protocol carries helper conversations.
 */
function sendSubagentTranscript(streamId: string, update: SubagentTranscriptUpdateV1): void {
  const owner = ownerForStream(streamId);
  if (!owner || owner.isDestroyed() || owner.kind === "remote") return;
  // Keep the order with the text and reasoning batches sent before it.
  deltaCoalescer.flush(streamId);
  try {
    owner.send("chat:subagent-transcript", { streamId, update });
  } catch {
    // A closed window reads the saved copy when it opens the helper.
  }
}

function sendGeneration(streamId: string, channel: NotificationChannel, payload: unknown): boolean {
  const entry = active.get(streamId) ?? initializing.get(streamId);
  const chatId = entry?.chatId;
  desktopLiveAccumulator.record(streamId, chatId, channel, payload, entry?.workspaceId);
  if (chatId && channel === "chat:todo") {
    const snapshot = (
      payload as { snapshot?: import("../../renderer/shared/todo.js").TodoSnapshotViewV1 }
    )?.snapshot;
    if (snapshot) chatProgressEvents.durableTodo(chatId, streamId, snapshot);
  } else if (chatId && channel === "chat:subagents") {
    chatProgressEvents.changed(chatId);
  }
  // Journal before delivery so a run whose window went away stays observable.
  // Prompts are journaled by their coordinators only once delivery succeeds.
  if (channel !== "chat:approval" && channel !== "chat:questionnaire") {
    recordRunNotification(hostRunRegistry, streamId, channel, payload);
  }
  const owner = ownerForStream(streamId);
  if (!owner || owner.isDestroyed()) {
    deltaCoalescer.discard(streamId);
    return false;
  }
  // Renderer documents receive text and reasoning deltas in short batches;
  // paired devices and headless owners keep per-delta delivery.
  if (owner.kind !== "remote" && owner.id !== 0) {
    if (deltaCoalescer.push(streamId, channel, payload, owner)) return true;
  }
  // Every other notification follows the deltas that preceded it.
  deltaCoalescer.flush(streamId);
  try {
    owner.send(channel, payload);
    return true;
  } catch {
    return false;
  }
}

function endLoadMonitor(
  entry: { loadMonitor?: LoadMonitorState } | undefined,
  streamId: string,
  emitReadyIfLoading: boolean,
): void {
  const state = entry?.loadMonitor;
  if (!state) return;
  const wasLoading = state.monitor.announcedLoading;
  state.monitor.stop();
  entry.loadMonitor = undefined;
  if (emitReadyIfLoading && wasLoading && !state.readyEmitted) {
    state.readyEmitted = true;
    sendGeneration(streamId, "chat:status", {
      streamId,
      phase: "model_ready",
    });
  }
}

// What a foreground reply is waiting on is saved so a restart can offer it
// again. A crash never settles the card; a quit withdraws it while
// `quitInProgress` is set, before any window closes, so it stays saved. Any
// other settlement removes it. It is offered only when the chat's latest run
// was cut short by that quit or crash.
let quitInProgress = false;
function rememberInterruptedWait(
  streamId: string,
  wait: Parameters<typeof interruptedWaits.remember>[1],
): void {
  const chatId = active.get(streamId)?.chatId;
  if (!chatId) return;
  void interruptedWaits.remember(chatId, wait).catch((error: unknown) => {
    logger.warn("pi", "Could not save what the reply is waiting on.", error);
  });
}
function forgetInterruptedWait(waitId: string): void {
  void interruptedWaits.forget(waitId).catch((error: unknown) => {
    logger.warn("pi", "Could not clear what the reply was waiting on.", error);
  });
}

/**
 * A prompt asked after its window left the chat is refused unpublished. Keep
 * it for the Inbox's Unavailable row, unless nobody was ever going to attend
 * the run or Aiden is quitting.
 */
function recordShortCircuitedPrompt(
  streamId: string,
  prompt: HostRunPendingPrompt & { id: string },
): void {
  if (quitInProgress) return;
  const runtime = active.get(streamId) ?? initializing.get(streamId);
  if (!runtime?.rendererDetached || runtime.promptsUnattended) return;
  pendingAttentionRecorder.promptShortCircuited(streamId, prompt);
}

/** The workspace access each run's approval cards are asked under, for analytics. */
const approvalModes = new Map<string, ApprovalAnalyticsMode>();
const approvals = new ToolApprovalCoordinator(
  (prompt) => {
    if (!sendGeneration(prompt.streamId, "chat:approval", prompt)) {
      throw new Error("The generation's renderer document is no longer active.");
    }
    chatActivityRegistry.requestAttention(prompt.approvalId, prompt.streamId, "approval");
    recordRunNotification(hostRunRegistry, prompt.streamId, "chat:approval", prompt);
    rememberInterruptedWait(prompt.streamId, {
      kind: "approval",
      waitId: prompt.approvalId,
      askedAt: Date.now(),
      summary: clipInterruptedWaitSummary(prompt.summary),
    });
  },
  (approvalId, outcome) => {
    if (
      interruptedWaitSettled({
        byPerson: outcome === "allowed" || outcome === "denied",
        quitting: quitInProgress,
      })
    ) {
      forgetInterruptedWait(approvalId);
    }
    chatActivityRegistry.resolveAttention(approvalId);
    owedTurnPrompts.settled(approvalId);
    recordRunAttentionResolved(hostRunRegistry, approvalId, {
      kind: "approval",
      decision: outcome === "allowed" ? "allow" : outcome === "denied" ? "deny" : "cancelled",
    });
  },
  (prompt) =>
    recordShortCircuitedPrompt(prompt.streamId, {
      id: prompt.approvalId,
      type: "approval_required",
      payload: { summary: prompt.summary },
    }),
  new ApprovalAnalytics({
    surface: "workspace",
    mode: (streamId) => approvalModes.get(streamId) ?? "ask",
  }),
);
const questionnaires = new AskUserQuestionCoordinator(
  (prompt) => {
    if (!sendGeneration(prompt.streamId, "chat:questionnaire", prompt)) {
      throw new Error("The generation's renderer document is no longer active.");
    }
    chatActivityRegistry.requestAttention(prompt.promptId, prompt.streamId, "input");
    recordRunNotification(hostRunRegistry, prompt.streamId, "chat:questionnaire", prompt);
    rememberInterruptedWait(prompt.streamId, {
      kind: "question",
      waitId: prompt.promptId,
      askedAt: Date.now(),
      questions: prompt.questions,
    });
  },
  (promptId, response, settledBy) => {
    if (
      interruptedWaitSettled({
        byPerson: settledBy === "owner",
        timedOut: response.timedOut,
        quitting: quitInProgress,
      })
    ) {
      forgetInterruptedWait(promptId);
    }
    chatActivityRegistry.resolveAttention(promptId);
    owedTurnPrompts.settled(promptId);
    recordRunAttentionResolved(hostRunRegistry, promptId, {
      kind: "question",
      outcome: response.timedOut ? "expired" : response.cancelled ? "cancelled" : "answered",
    });
  },
  (prompt) =>
    recordShortCircuitedPrompt(prompt.streamId, {
      id: prompt.promptId,
      type: "question_required",
      payload: { questions: prompt.questions },
    }),
);
/**
 * Cards of owed turns, which no window owns. Desktop windows showing the chat
 * read them like a phone turn's card, and phones answer them through their
 * run controls; the coordinators' one-shot settlement lets the first answer
 * win. A card nobody answers is denied, or its question closed, after five
 * minutes, the same as a phone turn's; a goal round's cards wait 30 minutes.
 */
const owedTurnPrompts = createOwedTurnPrompts({
  now: Date.now,
  setTimer: (callback, ms) => {
    const timer = setTimeout(callback, ms);
    timer.unref?.();
    return timer;
  },
  clearTimer: (handle) => clearTimeout(handle as ReturnType<typeof setTimeout>),
  notifyChanged: (chatId) => ipcMain.broadcast("remote:approval-changed", { chatId }),
  expireApproval: (approvalId) => {
    approvals.decideAsHost(approvalId, false);
  },
  expireQuestion: (promptId) => {
    questionnaires.respondAsHost(promptId, {
      version: ASK_USER_QUESTION_VERSION,
      promptId,
      cancelled: true,
      answers: [],
    });
  },
});
// A parent can be waiting for a child that is still constructing its tools.
// Give the child's own bounded cancellation drain time to report a cleanup
// miss before the outer parent shutdown deadline can release a soak receipt.
const SHUTDOWN_GENERATION_GRACE_MS = DEFAULT_SUBAGENT_CANCELLATION_GRACE_MS + 1_000;

function resetGenerationAgent(agent: PiAgentRuntimeHarness, streamId: string): void {
  try {
    agent.reset();
  } catch (error) {
    logger.warn("pi", `Could not eagerly reset stream ${streamId}.`, error);
  }
}

function savedGenerationThinkingLevel(
  settings: Awaited<ReturnType<typeof configStore.getSettings>>,
  providerId: string,
  model: string,
  provider: Pick<StoredProvider, "isBuiltin" | "kind" | "modelMetadata">,
) {
  return providerId === GOOGLE_PROVIDER_ID
    ? settings.googleThinkingByModel?.[model]
    : providerId === OPENAI_CODEX_PROVIDER_ID
      ? settings.codexThinkingByModel?.[model]
      : providerId === ANTHROPIC_PROVIDER_ID
        ? settings.anthropicThinkingByModel?.[model]
        : provider.isBuiltin ||
            (provider.kind === "openai" &&
              customModelThinkingLevels(provider.modelMetadata?.[model]?.overrides))
          ? settings.providerThinkingByModel?.[providerId]?.[model]
          : undefined;
}

/**
 * A ready inline preview for a just-presented visual, so the renderer swaps
 * the draft for a loaded document. The guest asks for the live theme on
 * load. Best effort: without it the renderer fetches a preview as usual.
 */
function readyPreviewSrc(title: string, html: string): { src?: string } {
  try {
    return {
      src: registerGenerativeUiPreviewDocument(
        wrapGenerativeUiHtml(html, title, undefined, { inline: true }),
      ),
    };
  } catch {
    return {};
  }
}

/**
 * The workspace codemode lane: MCP tools are deferred behind codemode and
 * tool_search instead of declared to the provider. Decided once before tool
 * discovery (to defer slow MCP servers) and again when composing extensions,
 * so both must agree.
 */
function workspaceCodemodeEnabled(input: {
  workspaceId: string | undefined;
  folderPath: string | undefined;
  bot: boolean;
  mode: unknown;
  permission: GenerationPermission;
  excludeToolNames: ReadonlySet<string> | undefined;
}): boolean {
  return (
    Boolean(input.workspaceId && input.folderPath) &&
    !input.bot &&
    input.mode === undefined &&
    input.permission !== "none" &&
    !input.excludeToolNames?.has("codemode")
  );
}

/**
 * Phase 4b (S151, S175): a turn's completed write or edit names the next save
 * a running app's watcher sees, so the canvas's toast can say which file Aiden
 * saved. Flag on and a workspace only.
 */
function noteOwnAppWrite(
  designLive: boolean,
  workspaceId: string | undefined,
  toolName: string,
  details: unknown,
): void {
  if (!designLive || !workspaceId) return;
  const written = writtenFilePath(toolName, details);
  if (written !== undefined) designAppSaveWatcher.noteOwnWrite(workspaceId, written);
}

async function prepareGeneration(
  streamId: string,
  params: ChatStartParams & { workspaceId: string },
  chat: Chat,
  botContext: BotGenerationAuthorityContext | undefined,
  signal: AbortSignal,
  computerUseGateSnapshot: number,
  ownComputerUse: (controller: ComputerUseController) => void,
  getOwner: () => ChatGenerationOwner,
  options: GenerationExecutionOptions,
  getConfiguredProviders: () => ReturnType<
    typeof listConfiguredProviders
  > = listConfiguredProviders,
) {
  const initialOwner = getOwner();
  const rendererOwner = initialOwner.id !== 0;
  const sharedImages: Attachment[] = [];
  const displayedImages: Attachment[] = [];
  const displayedImageIds = new Set<string>();
  const appPanels: AppControlPanel[] = [];
  const appProposals: AppProposalRef[] = [];
  const pinnedGitApprovals = new Map<
    string,
    | {
        action: "push";
        branch: string;
        remote: string;
        destinationBranch: string;
        expectedHead: string;
        expectedRemoteIdentity: string;
      }
    | { action: "commit"; branch?: string; expectedSnapshot: string }
  >();
  const pinnedStudioApprovals = new Map<
    string,
    {
      workflowId: string;
      revision: number;
      consentId: string;
      totalRequests: number;
    }
  >();
  const pendingReadAloud: { requested: boolean; messageId?: string } = { requested: false };
  const displayedHtmlArtifacts: ChatHtmlArtifactV1[] = [];
  const displayedHtmlIds = new Set<string>();
  /** mediaId → the render_artifact call it renders after. */
  const htmlArtifactPlacements = createArtifactPlacementLedger();
  const displayedUiVisuals: ChatUiVisualV1[] = [];
  /** visual id → the render_ui call it renders after. */
  const uiVisualPlacements = createArtifactPlacementLedger();
  /** generated image attachment id → the generate_image call it renders after. */
  const imagePlacements = createArtifactPlacementLedger();
  const generationExtensions: PiAgentRuntimeExtension[] = [];
  const responseImages = () => uniqueResponseImages(sharedImages, displayedImages);
  const modelImageReferences = createPiModelImageReferences({
    loadSnapshot: async (referenceSignal) => {
      signal.throwIfAborted();
      referenceSignal?.throwIfAborted();
      const hydrated = await chatStore.messagesWithImageData(chat.messages);
      return hydrated.flatMap((message) =>
        withoutGrabbedElementThumbnails(withoutVisualSnapshots(message.attachments ?? [])),
      );
    },
    generated: responseImages,
    readCurrent: async (referenceSignal) => {
      signal.throwIfAborted();
      referenceSignal?.throwIfAborted();
      const current = await chatStore.get(params.chatId);
      signal.throwIfAborted();
      referenceSignal?.throwIfAborted();
      if (
        !current ||
        persistedChatWorkspaceId(current.workspaceId) !==
          persistedChatWorkspaceId(params.workspaceId)
      )
        throw new Error("The reference image chat is no longer available in this workspace.");
      return current.messages.flatMap((message) =>
        withoutGrabbedElementThumbnails(withoutVisualSnapshots(message.attachments ?? [])),
      );
    },
  });
  const shareImage = (attachment: Attachment, toolCallId: string) => {
    const existing = responseImages();
    if (existing.length >= MAX_ATTACHMENTS_PER_MESSAGE) {
      throw new Error("This response already contains the maximum number of images.");
    }
    if (existing.some((item) => item.id === attachment.id || item.data === attachment.data)) {
      return;
    }
    const nextBytes = existing.reduce((sum, item) => sum + item.size, 0) + attachment.size;
    if (nextBytes > MAX_ATTACHMENT_INLINE_BYTES) {
      throw new Error("The images shared in this response exceed the 16 MB limit.");
    }
    sharedImages.push(attachment);
    if (attachment.kind !== "image" || attachment.data === undefined) {
      imagePlacements.record(attachment.id, toolCallId);
      return;
    }
    // Shown live at the sharing call's row, like a displayed image.
    const { id, name, mimeType, size, data } = attachment;
    presentPlacedImage(
      imagePlacements,
      {
        version: CHAT_ARTIFACT_VERSION,
        kind: "image",
        attachment: { id, name, mimeType, kind: "image", size, data },
      },
      toolCallId,
      (event) => {
        sendGeneration(streamId, "chat:artifact", { streamId, event });
      },
    );
  };
  const botBound = botContext !== undefined;
  const attendedAssistant = params.mode === "assistant";
  const assistantPersonaMode =
    params.mode === "assistant" || params.mode === "assistant-unattended";
  const assistantAutomationMode = params.mode === "assistant-automation";
  const assistantMode = assistantPersonaMode || assistantAutomationMode;
  // A workspace chat turn main started on its own (the turn a settled run
  // owes its chat, an unattended follow-up) declares what a turn in the
  // chat's window declares and refuses the calls that need the window, so
  // the chat's tool list does not change with who started the turn.
  const ownerScope = {
    window: rendererOwner,
    remote: initialOwner.kind === "remote",
    usageSource: options.usageSource,
    assistantMode,
    botBound,
  };
  const windowless = windowlessChatTurn(ownerScope);
  const declaresWindow = declaresWindowTools(ownerScope);
  /** Window-dependent tools this windowless turn declared; their calls are refused. */
  const windowOnlyToolNames = new Set<string>();
  /** ask_user_question is offered this turn; the DESIGN.md draft offer asks with it. */
  const askOffered = shouldEnableAskUserQuestionExtension({
    usageSource: options.usageSource,
    assistantMode,
    botBound,
    rendererOwner: declaresWindow,
    remoteOwner: initialOwner.kind === "remote",
    excluded: options.excludeToolNames?.has(ASK_USER_QUESTION_TOOL_NAME) ?? false,
  });
  if (askOffered) {
    generationExtensions.push(
      createAskUserQuestionExtension({
        request: (toolCallId, questions, requestSignal, timeoutSeconds) => {
          const liveOwner = getOwner();
          return questionnaires.request(
            {
              streamId,
              toolCallId,
              questions,
              timeoutMs: resolveAskUserQuestionTimeoutMs(timeoutSeconds, {
                unattended: liveOwner.kind === "remote",
                ...(options.leadChatTurn === true
                  ? { maxSeconds: CHAT_AUDIENCE_PROMPT_LIFETIME_MS / 1_000 }
                  : {}),
              }),
            },
            liveOwner.documentId,
            requestSignal,
          );
        },
      }),
    );
  }
  const [runtime, settings, rawWorkspace, rawChatLineage, botApprovedRoots, botRuntimeCatalog] =
    await Promise.all([
      botContext?.prepared.runtime
        ? Promise.resolve(botContext.prepared.runtime)
        : resolveModelRuntime(params.providerId, params.model, signal, chat.id),
      configStore.getSettings(),
      botContext?.prepared.workspace
        ? Promise.resolve(botContext.prepared.workspace)
        : params.workspaceId && !assistantPersonaMode
          ? configStore.getWorkspace(params.workspaceId)
          : Promise.resolve(undefined),
      !botBound && params.workspaceId && !assistantPersonaMode && params.chatId
        ? chatStore.getMeta(params.chatId).then(
            (meta) => ({ startedBy: meta?.startedBy }),
            () => undefined,
          )
        : Promise.resolve(undefined),
      botContext
        ? resolveBotRuntimeApprovedRoots(botContext.admission.authority)
        : Promise.resolve([]),
      botContext
        ? resolveBotRuntimeCatalogSnapshot(botContext.admission.authority, signal)
        : Promise.resolve(undefined),
    ]);
  // The dock persona is never folder-scoped. Project automation mode is
  // main-only and reaches this branch only after the persisted approval profile
  // has bound the scheduled run to a workspace.
  const workspace = rawWorkspace ? structuredClone(rawWorkspace) : undefined;
  if (workspace && !botBound) {
    await restoreNoWorkspaceFolder(workspace);
    // Name a moved or deleted folder before any tool fails without saying why.
    await assertWorkspaceFolderPresent(workspace);
    await assertManagedWorktreeAdmission(workspace);
  }
  // A person's workspace chat follows the global approval mode, or the
  // workspace's own when it is customized (plan §3.1). Internal policies
  // (scheduled runs), Bot-bound turns and the Assistant keep their access.
  // A chat another chat started never gets more than its lead allowed (Phase 5, D2).
  // `undefined` when the chat's record can't be read: such a chat is not offered `child_chats`.
  const chatLineage = workspace && !botBound && params.chatId ? rawChatLineage : undefined;
  const approvalCeiling =
    workspace && !botBound && params.chatId && params.mode === undefined
      ? await (
          await import("./chat-orchestration/links-main.js")
        ).startedChatApprovalCeiling(params.chatId, chatLineage?.startedBy)
      : undefined;
  const approvalPolicy = await generationApprovalPolicy(
    {
      workspace,
      botBound,
      mode: params.mode,
      permission: options.permission,
      ceiling: approvalCeiling,
    },
    async () => settings,
  );
  const permission: GenerationPermission =
    options.permission ??
    (approvalPolicy ? legacyAccessOf(approvalPolicy) : (workspace?.permission ?? "ask"));
  approvalModes.set(
    streamId,
    approvalPolicy ? approvalPolicy.mode : approvalAnalyticsMode(permission),
  );
  const folderPath = workspace?.folderPath;
  // Connectors this workspace switched off. Bots keep their own grants.
  const workspaceDisabledMcpServerIds = botBound ? undefined : workspace?.disabledMcpServerIds;
  // Bot and Assistant prompts retain their exact, separately granted sources.
  const agentsInstructionRoots =
    !botBound && !assistantMode
      ? {
          globalRoot: aidenConfigDir(),
          workspaceRoot:
            permission !== "none" && workspace?.permission !== "none" ? folderPath : undefined,
        }
      : undefined;
  // The resolved runtime model is the connection-bound capability authority.
  // Display metadata must not re-enable an input that Pi or discovery rejected.
  const model = runtime.model;
  const supportsImages = runtimeSupportsImages(model);
  const modelOverrides = runtime.provider.modelMetadata?.[model.id]?.overrides;
  const mediaImageLimit = supportsImages
    ? defaultMediaLimitStore.limitsFor(params.chatId, mediaRouteForModel(model)).maxImages
    : undefined;
  if (modelOverrides?.maxImages !== undefined) {
    const effectiveMaxImages =
      modelOverrides.maxImages === 0 || mediaImageLimit === undefined
        ? modelOverrides.maxImages
        : Math.min(modelOverrides.maxImages, mediaImageLimit);
    assertCustomModelImageLimit(
      { ...modelOverrides, maxImages: effectiveMaxImages },
      supportsImages ? chat.messages : chat.messages.slice(-1),
    );
  } else if (supportsImages && mediaImageLimit !== undefined) {
    // Refuse a single message whose own images exceed the media budget instead
    // of silently dropping the person's attachments in the outbound request.
    assertCustomModelImageLimit(undefined, chat.messages.slice(-1), mediaImageLimit);
  }
  assertScheduledGenerationProvider(params.mode, runtime.provider, options.providerFingerprint);
  const assistantModelSelection = {
    providerId: runtime.provider.id,
    providerName: runtime.provider.label,
    model: model.id,
    modelName: model.name,
    providerFingerprint: scheduledProviderFingerprint(runtime.provider),
  };
  const catalogPdfInput =
    NATIVE_PDF_APIS.has(model.api) && !(model.input as readonly string[]).includes("pdf")
      ? await modelsCatalog
          .runtimeLimits(runtime.provider, model.id)
          .then((limits) => limits.input)
          .catch(() => undefined)
      : undefined;
  const supportsPdf = runtimeSupportsPdf(model, catalogPdfInput);
  try {
    options.onTurnSettings?.({
      agentSlider: settings.agentSlider,
      chatThinkingLevel: chat.thinkingLevel,
      botId: chat.botId,
    });
  } catch (error) {
    logger.debug("chat", "Could not record the settings this turn started with.", error);
  }
  const savedThinkingLevel = savedGenerationThinkingLevel(
    settings,
    params.providerId,
    params.model,
    runtime.provider,
  );
  const thinkingLevel = resolveGenerationThinkingLevel(
    params.providerId,
    model,
    params.thinkingLevel ?? savedThinkingLevel,
  );
  // With the beta on, the model always gets the tool on a build and OS that
  // can run it (a cheap static check; no driver probe here). Access is asked
  // once per chat on its first call (see computer-use/access-gate.ts), and the
  // controller only starts its driver host on first use, so readiness is
  // checked there rather than here. Offering the tool does not count as using
  // Computer Use: the stream is activated only on its first call.
  let computerUse: ComputerUseController | undefined;
  if (
    computerUseSupported() &&
    computerUseCanEverRun() &&
    options.allowComputerUse !== false &&
    (!botContext || botHasOrdinaryCapability(botContext, "computer_use")) &&
    settings.computerUseEnabled === true &&
    computerUseGenerationGate.isCurrent(computerUseGateSnapshot)
  ) {
    computerUse = createComputerUseController(streamId, supportsImages);
    ownComputerUse(computerUse);
  }
  // The Form Fill Specialist is layered on Computer Use: it exists only when
  // CU itself is available and ready for this generation, the user enabled the
  // specialist, and the verified model package is already on disk (status is
  // offline).
  const sourceAttachments = currentFormFillAttachments(chat.messages);
  const toolPermission: WorkspacePermission = permission === "read-only" ? "full" : permission;
  const allowSubagents = subagentsAllowedForGeneration({
    assistantMode,
    providerId: params.providerId,
    allowSubagents:
      options.allowSubagents !== false &&
      (!botContext || botHasOrdinaryCapability(botContext, "subagents")),
    usageSource: options.usageSource,
    excludedToolNames: options.excludeToolNames,
    workspaceId: workspace?.id,
    folderPath,
    permission,
  });
  const childWebRollout = subagentChildWebEnabled();
  const childMcpRollout = subagentChildMcpEnabled();
  const childMcpMutationsRollout = subagentChildMcpMutationsEnabled();
  const childWriteRollout = subagentChildWriteEnabled();
  const childShellRollout = subagentChildShellEnabled();
  const childDelegationRollout = subagentChildDelegationEnabled();
  const subagentWriteEnabled =
    subagentWorkspaceWriteAllowedForGeneration({
      subagentsAllowed: allowSubagents,
      childWriteRollout,
      v2StoreSelected: subagentRunStore.selection === "v2",
      workspacePermission: workspace?.permission,
      generationPermission: permission,
    }) &&
    (!botContext || botContext.admission.authority.files.botHome);
  // An unattended follow-up declares the subagent tool but refuses its call,
  // so it never connects the servers a child could use.
  const subagentMcpInventory: readonly SubagentMcpScopeV2[] = [];
  let subagentMcpInventoryResolved: readonly SubagentMcpScopeV2[] | undefined;
  let subagentMcpInventoryInFlight: Promise<readonly SubagentMcpScopeV2[]> | undefined;
  const resolveSubagentMcpInventory = (
    requestSignal?: AbortSignal,
  ): Promise<readonly SubagentMcpScopeV2[]> => {
    requestSignal?.throwIfAborted();
    if (subagentMcpInventoryResolved !== undefined) {
      return Promise.resolve(subagentMcpInventoryResolved);
    }
    if (
      !(
        allowSubagents &&
        childMcpRollout &&
        subagentRunStore.selection === "v2" &&
        options.unattended !== true
      )
    ) {
      subagentMcpInventoryResolved = [];
      return Promise.resolve([]);
    }
    if (!subagentMcpInventoryInFlight) {
      subagentMcpInventoryInFlight = (async () => {
        const discovered = await resolveProductionSubagentMcpInventory(signal, {
          disabledMcpServerIds: workspaceDisabledMcpServerIds,
          workspaceId: workspace?.id,
        });
        const botConnectionIdentities =
          botContext && discovered.length > 0
            ? await resolveBotRuntimeMcpConnectionIdentities(signal)
            : [];
        const resolved = botContext
          ? filterExactBotSubagentMcpInventory(
              botContext.admission.authority,
              discovered,
              botConnectionIdentities,
            )
          : discovered;
        subagentMcpInventoryResolved = resolved;
        return resolved;
      })().finally(() => {
        subagentMcpInventoryInFlight = undefined;
      });
    }
    return subagentMcpInventoryInFlight;
  };
  const subagentShellBinary = resolveSubagentShellRunnerBinary();
  const subagentShellEligible =
    allowSubagents &&
    childShellRollout &&
    subagentRunStore.selection === "v2" &&
    workspace?.permission !== "none" &&
    (permission === "ask" || permission === "full") &&
    (!botContext || botContext.admission.authority.shell.enabled);
  const subagentModelOverridesAllowed = !botBound && !assistantMode;
  const designTurn = {
    flagEnabled: designModeEnabled(),
    localRenderer: declaresWindow && initialOwner.kind !== "remote",
    ...(botContext ? { botId: botContext.admission.authority.botId } : {}),
    assistant: assistantMode,
    hasWorkspaceFolder: Boolean(folderPath) && permission !== "none",
  };
  const designCanvasOffered =
    !options.excludeToolNames?.has("canvas_place_frame") &&
    designCanvasToolsAllowed({ ...designTurn, designMode: chat.designMode });
  // Offered whether design mode is on (to leave) or off (to ask to enter).
  const designModeToolOffered =
    !options.excludeToolNames?.has(DESIGN_MODE_TOOL_NAME) &&
    designModeToolAllowed({
      ...designTurn,
      regularChat: chatSurface(chat) === "regular",
      inlineVisuals: params.inlineVisuals,
    });
  // Even when the design_mode card is not offered (for example while Inline
  // visuals is not automatic), the person can switch design mode on mid-reply.
  const canvasHoldable =
    !designCanvasOffered &&
    !options.excludeToolNames?.has("canvas_place_frame") &&
    designCanvasToolsAllowed({ ...designTurn, designMode: true });
  const offerWorkspaceArtifacts =
    !botContext &&
    !assistantMode &&
    Boolean(workspace) &&
    options.usageSource === "chat" &&
    permission !== "read-only" &&
    !options.excludeToolNames?.has(WORKSPACE_ARTIFACT_TOOL_NAME);
  // The agent's hooks tool and its skill: where workspace chat hooks run. Its
  // card is answered only on this computer, so an unattended or a phone- or
  // paired-Mac-driven turn refuses its calls before anything runs.
  const chatToolSurface: ChatToolSurface = {
    usageSource: options.usageSource,
    bot: Boolean(botContext),
    assistant: assistantMode,
    harnessProvider: isAcpHarnessProvider(runtime.provider.id),
    excludedToolNames: options.excludeToolNames,
  };
  // The owed turn for the person's queued message is theirs; one answering a notice is not.
  const answersPerson =
    windowless && screenedPromptAnswersPerson(chat.messages, options.screenedPrompt);
  const turnAudience = {
    ...chatTurnAudienceFor({ ...options, windowless, answersPerson }, params),
    ...(windowless ? { windowOnlyToolNames } : {}),
  };
  /** Calls this turn refuses because of their arguments (a woken turn setting a check-back). */
  const turnArgsRefusal = chatTurnArgsToolRefusal(turnAudience);
  // The person sent in a lead chat: its started chats' endings may wake it
  // again after a Stop (Phase 5, D4). A scheduled run posting here is not them.
  const personWroteTurn = personWroteChatTurn(options.usageSource, turnAudience);
  if (params.chatId && personWroteTurn) {
    backgroundSubagentNoticesMain.resumeChat(params.chatId);
  }
  // Offered by the chat's surface alone; a turn nobody watches, or one a paired
  // device sent, keeps the declaration and refuses the call.
  const offerHooksTool = hostPlatformCapabilities().hooks && chatToolOffers(chatToolSurface).hooks;
  // Legacy Bot generations stay without browser tools: a Bot's browser (its
  // own profile, masked snapshots, no scripts) is offered only on durable Bot
  // turns, through `bot-runtime/bot-browser-tools.ts`.
  const browserEligible =
    workspace &&
    canUseBrowserTools({
      permission,
      rendererOwner: declaresWindow,
      assistantMode,
      bot: Boolean(botContext),
    });
  // Simulator tools: the flag, agent access, and an interactive desktop owner must all hold now.
  const deviceStaticGate = canUseDeviceTools({
    enabled: devicesEnabled(),
    agentAccess: true,
    permission,
    rendererOwner: declaresWindow,
    assistantMode,
    bot: Boolean(botContext),
  });
  // Background jobs and pull request follows: workspace chats with folder
  // access, on the Mac and Linux desktop. Their news reaches the chat later.
  const followThroughAvailable =
    !botContext &&
    !assistantMode &&
    Boolean(params.chatId) &&
    Boolean(workspace) &&
    Boolean(folderPath) &&
    permission !== "none" &&
    permission !== "read-only" &&
    options.usageSource === "chat" &&
    hostPlatformCapabilities().backgroundJobs;
  const webFetchEligible =
    !botContext &&
    !assistantMode &&
    options.usageSource === "chat" &&
    !options.excludeToolNames?.has(WEB_FETCH_TOOL_NAME);
  // Image generation also runs in folderless conversations (image tools only);
  // workspace chats need a file permission and also get classify and display_image.
  const modelOperationsScope = {
    usageSource: options.usageSource,
    assistantMode,
    workspaceRoot: folderPath,
    permission,
    // Bots never get model operations.
    excluded: Boolean(botContext),
  };
  const modelOperationsEnabled = shouldEnableImageGeneration(modelOperationsScope);
  const artifactStoreAvailability = modelOperationsEnabled
    ? displayImageArtifactStore.availability()
    : ({ available: true } as const);
  const generativeUiEligible =
    !botContext &&
    shouldEnableGenerativeUiExtension({
      usageSource: options.usageSource,
      assistantMode,
      workspaceRoot: folderPath,
      permission,
      excluded: options.excludeToolNames?.has(GENERATIVE_UI_TOOL_NAME) ?? false,
      inlineVisuals: params.inlineVisuals,
    });
  const targetChatId = params.chatId;
  const [
    parentWorkspaceIdentity,
    agentsInstructions,
    git,
    ,
    formFill,
    subagentWebAvailability,
    subagentShellEnabled,
    ,
    subagentProviderList,
    skillState,
    startedChatLink,
    browserState,
    deviceService,
    shellLeftovers,
    webFetchTool,
    imageModelOps,
    generativeUiStorePreparation,
    visionHydratedMessages,
  ] = await Promise.all([
    !botBound && !assistantMode && permission === "ask" && folderPath
      ? captureWorkspaceApprovalIdentity(folderPath)
      : Promise.resolve(undefined),
    agentsInstructionRoots
      ? createChatAgentsInstructions({
          ...agentsInstructionRoots,
          userDataDir: app.getPath("userData"),
          chatId: params.chatId,
          onNotices: (notices) => {
            sendGeneration(streamId, "chat:status", {
              streamId,
              phase: "agents_instructions_limited",
              notices,
            });
          },
          revalidate: async (requestSignal) => {
            signal.throwIfAborted();
            requestSignal?.throwIfAborted();
            if (!workspace) return;
            const current = await configStore.getWorkspace(workspace.id);
            if (
              !current ||
              current.folderPath !== workspace.folderPath ||
              current.permission !== workspace.permission
            ) {
              throw new Error("Workspace instruction access changed. Start a new response.");
            }
            await assertManagedWorktreeAdmission(current);
            signal.throwIfAborted();
            requestSignal?.throwIfAborted();
          },
        })
      : Promise.resolve(undefined),
    generationGitContext(
      permission !== "none" && (!botContext || botContext.admission.authority.files.botHome)
        ? folderPath
        : undefined,
      signal,
    ),
    // A chat's own level (an Agent Slider stop) the model no longer supports was
    // just clamped; record the level that runs so the chat says what was sent.
    reconcileTurnThinkingLevel(
      {
        chatStore,
        broadcast: (update) => ipcMain.broadcast("chats:metadata-updated", update),
      },
      {
        chat,
        providerId: params.providerId,
        model: params.model,
        requested: params.thinkingLevel,
        resolved: thinkingLevel,
      },
    ).catch((error: unknown) =>
      logger.warn("chat", "Could not record the thinking level this chat's turn ran with.", error),
    ),
    (async (): Promise<FormFillService | undefined> => {
      // A windowless turn skips the readiness probe: it could not run the specialist anyway.
      if (
        FORM_FILL_MUTATION_AVAILABLE &&
        computerUse &&
        settings.formFillSpecialistEnabled === true &&
        !windowless &&
        sourceAttachments.length
      ) {
        const status = await computerUseStatus.status({ signal });
        const artifact =
          status.ready && computerUseGenerationGate.isCurrent(computerUseGateSnapshot)
            ? await formFillArtifacts.refresh()
            : undefined;
        if (artifact?.state === "ready") {
          return new FormFillService({
            controller: computerUse,
            scorer: formFillRuntime,
            attachmentResolver: () => sourceAttachments,
            owner: { chatId: chat.id, generationId: streamId, documentId: getOwner().documentId },
          });
        }
      }
      return undefined;
    })(),
    (async () =>
      allowSubagents &&
      childWebRollout &&
      (!botContext || botHasOrdinaryCapability(botContext, "web"))
        ? await webSearchService.availability()
        : undefined)(),
    (async () =>
      subagentShellEligible &&
      (await access(subagentShellBinary).then(
        () => true,
        () => false,
      )))(),
    allowSubagents && workspace && folderPath ? ensureBackgroundSubagentReady() : Promise.resolve(),
    allowSubagents && folderPath && workspace?.id && subagentModelOverridesAllowed
      ? getConfiguredProviders().catch(() => [])
      : Promise.resolve([]),
    (async () => {
      // A paired device cannot show workspace artifacts. The tool stays declared,
      // so the chat's tool list is the same from either device, and its calls are
      // refused in that turn (`chatTurnToolRefusal`).
      let snapshot =
        !assistantMode && workspace ? await skillRegistry.snapshotResolved(workspace) : undefined;
      if (snapshot && !offerWorkspaceArtifacts) {
        snapshot = withoutSkills(snapshot, DESKTOP_ARTIFACT_SKILLS);
      }
      if (snapshot && !offerHooksTool) {
        snapshot = withoutSkills(snapshot, DESKTOP_HOOK_SKILLS);
      }
      if (snapshot && !designCanvasOffered && !designModeToolOffered && !canvasHoldable) {
        snapshot = withoutSkills(snapshot, DESIGN_CANVAS_SKILLS);
      }
      let botToolNames: ReadonlySet<string> = new Set();
      if (botContext && snapshot) {
        if (!botRuntimeCatalog) throw new Error("Bot runtime catalog was not prepared.");
        const filtered = await prepareBotSkillAuthority(
          botContext,
          snapshot,
          botRuntimeCatalog.resources.skills,
        );
        snapshot = filtered.snapshot;
        botToolNames = filtered.toolNames;
      }
      return { skillSnapshot: snapshot, botSkillToolNames: botToolNames };
    })(),
    (async () => {
      if (targetChatId && chatLineage && !chatLineage.startedBy && personWroteTurn) {
        (await import("./chat-orchestration/child-chats-main.js")).leadChatResumed(targetChatId);
      }
      // The person wrote in a chat another chat started: from now on it is theirs,
      // and the lead's `send` and Stop leave it alone (Phase 5, D3).
      if (
        targetChatId &&
        chatLineage?.startedBy &&
        options.leadChatTurn !== true &&
        personWroteTurn
      ) {
        await (
          await import("./chat-orchestration/child-chats-main.js")
        )
          .personTookOverStartedChat(targetChatId)
          .catch((error: unknown) => {
            logger.warn(
              "chat-orchestration",
              "Could not record that the person took over a started chat.",
              error,
            );
          });
      }
      // A started chat's link: its result schema (D6) and whether a tainted lead wrote in it.
      if (!targetChatId || !chatLineage?.startedBy) return undefined;
      const { chatLinks } = await import("./chat-orchestration/links-main.js");
      await chatLinks.restore();
      return chatLinks.get(targetChatId);
    })(),
    browserEligible && workspace
      ? import("./browser/service.js").then(({ browserService }) =>
          browserService.getState(workspace.id, params.chatId),
        )
      : Promise.resolve(undefined),
    deviceStaticGate && params.chatId
      ? import("../handlers/devices.js").then(({ deviceServiceForAgents }) =>
          deviceServiceForAgents(),
        )
      : Promise.resolve(null),
    followThroughAvailable && params.chatId && workspace && folderPath
      ? import("./follow-through/follow-through-main.js").then(({ runCommandLeftovers }) =>
          runCommandLeftovers({
            chatId: params.chatId,
            workspaceId: workspace.id,
            cwd: folderPath,
          }),
        )
      : Promise.resolve(undefined),
    webFetchEligible ? webFetchService.toolForGeneration() : Promise.resolve(undefined),
    (async () => {
      // Image generation has its own registry and keys (Settings → Image Generation);
      // it never uses chat provider credentials. The snapshot is cached and offline.
      const imageSnapshot: ImageGenerationSnapshot = modelOperationsEnabled
        ? await imageGeneration.snapshot().catch((error: unknown) => {
            logger.warn(
              "image-generation",
              "Could not load image generation settings for this chat.",
              error,
            );
            return { available: false };
          })
        : { available: false };
      const modelOperationsPlan = planModelOperationsForChat(modelOperationsScope, {
        imageGenerationAvailable: imageSnapshot.available,
        stagingAvailable: artifactStoreAvailability.available,
      });
      if (!artifactStoreAvailability.available && modelOperationsPlan.staging === "fail") {
        return {
          imageSnapshot,
          modelOperationsPlan,
          pendingUsage: undefined,
          savedOperationProviders: undefined,
        };
      }
      if (!modelOperationsPlan.imageTools) {
        return {
          imageSnapshot,
          modelOperationsPlan,
          pendingUsage: undefined,
          savedOperationProviders: undefined,
        };
      }
      const [pendingUsage, savedOperationProviders] = await Promise.all([
        displayImageArtifactStore.usageByChat(params.chatId),
        configStore.listStoredProviders(),
      ]);
      return {
        imageSnapshot,
        modelOperationsPlan,
        pendingUsage,
        savedOperationProviders,
      };
    })(),
    generativeUiEligible
      ? prepareGenerativeUiTurnStore(
          generativeUiArtifactStore,
          { id: params.chatId, messages: chat.messages },
          {
            onRequest: params.inlineVisuals === "on_request",
            visualize: params.visualize === true,
          },
        )
      : Promise.resolve(undefined),
    botContext && !supportsImages && botContext.admission.authority.visionProvider
      ? chatStore.messagesWithImageData(chat.messages)
      : Promise.resolve(undefined),
  ]);
  const { skillSnapshot, botSkillToolNames } = skillState;
  if (agentsInstructions) {
    generationExtensions.push({
      id: "aiden.agents-instruction-scope",
      beforeProviderRequest: async (_context, requestSignal) => {
        await agentsInstructions.assertCurrent(requestSignal);
        return undefined;
      },
    });
  }
  const subagentWebEnabled = subagentWebAvailability?.ready === true;
  const subagentDelegationEnabled =
    allowSubagents &&
    childDelegationRollout &&
    subagentRunStore.selection === "v2" &&
    workspace?.permission !== "none" &&
    permission !== "none" &&
    !botContext;
  const subagentReadCeiling =
    botContext && !botContext.admission.authority.files.botHome
      ? []
      : inheritedSubagentReadToolCeiling(options.excludeToolNames);
  // The chats whose own turns run hooks (the same gate as `chatHooks` in
  // runChat); Bots wire their own.
  const subagentRunsChatHooks = runsWorkspaceChatHooks({
    usageSource: options.usageSource,
    bot: botBound,
    assistant: assistantMode,
    harnessProvider: isAcpHarnessProvider(runtime.provider.id),
  });
  // A subagent's approval card fires Notification like the chat's own cards.
  const notifySubagentApproval =
    subagentRunsChatHooks && folderPath
      ? (() => {
          const hooks = createWorkspaceChatHooks(
            {
              chatId: params.chatId,
              ...(workspace?.noWorkspace === true ? {} : { workspaceRoot: folderPath }),
            },
            undefined,
            {
              // Shown in the chat while its turn is live, else logged; never the model's.
              onMessages: (messages) => {
                const live = active.has(streamId) || initializing.has(streamId);
                if (
                  live &&
                  sendGeneration(streamId, "chat:status", {
                    streamId,
                    phase: "hook_messages",
                    messages,
                  })
                )
                  return;
                logger.warn(
                  "hooks",
                  `Notification hooks for chat ${params.chatId}: ${messages.join("\n")}`,
                );
              },
            },
          );
          return () =>
            hooks.notify("Aiden needs your permission for a subagent", "permission_prompt");
        })()
      : undefined;
  // Static per-chat flags: Bots, Temporary Quick Chats (`ephemeral`), owned
  // chats, unattended runs, and keep-going goal rounds stay strictly foreground
  // and never mount `contact_supervisor`.
  const subagentBackgroundAvailable =
    !botContext &&
    !chat.botId &&
    chat.owner === undefined &&
    chat.ephemeral !== true &&
    options.unattended !== true &&
    options.goalRound !== true &&
    subagentRunStore.selection === "v2" &&
    subagentBackgroundEnabled();
  const subagentEscalationsEligible =
    !botContext &&
    !chat.botId &&
    chat.owner === undefined &&
    chat.ephemeral !== true &&
    options.unattended !== true &&
    options.goalRound !== true &&
    !assistantMode &&
    subagentRunStore.selection === "v2";
  const subagentStructuredOutputAvailable =
    !botContext &&
    !chat.botId &&
    subagentRunStore.selection === "v2" &&
    subagentStructuredOutputEnabled();
  const subagentAcceptanceGatesAvailable =
    !botContext &&
    !chat.botId &&
    subagentRunStore.selection === "v2" &&
    subagentAcceptanceGatesEnabled();
  const subagentCustomAgentsAvailable =
    !botContext &&
    !chat.botId &&
    subagentRunStore.selection === "v2" &&
    subagentCustomAgentsEnabled();
  const subagentForkModeAvailable =
    !botContext &&
    !chat.botId &&
    subagentRunStore.selection === "v2" &&
    subagentForkModeV2Enabled();
  // A turn started to resume one workflow declares pipelines and resume so it
  // can call `resume_workflow`; its turn rules still refuse every new launch.
  const subagentPipelinesAvailable =
    !botContext &&
    !chat.botId &&
    !assistantMode &&
    (options.unattended !== true || options.workflowResumeGrant !== undefined) &&
    options.usageSource === "chat" &&
    subagentRunStore.selection === "v2" &&
    subagentPipelinesEnabled();
  const subagentWorkflowScriptsAvailable =
    subagentPipelinesAvailable && subagentWorkflowScriptsEnabled();
  const subagentWorkflowResumeAvailable =
    subagentPipelinesAvailable && subagentWorkflowResumeEnabled();
  const subagentWorkflowTrustStore = subagentWorkflowScriptsAvailable
    ? new WorkflowResourceTrustStore(() => app.getPath("userData"))
    : undefined;
  const subagentAgentsService = subagentCustomAgentsAvailable
    ? getSubagentAgentsService()
    : undefined;
  const resolveSubagentAgentProfileContext =
    !botContext &&
    !chat.botId &&
    options.unattended !== true &&
    !assistantMode &&
    subagentRunStore.selection === "v2"
      ? (profileParams: {
          readonly agentName: string;
          readonly source: "builtin" | "user" | "project";
          readonly customAgentMemoryEnabled: boolean;
          readonly workspaceWriteAuthorized: boolean;
          readonly depth: number;
        }) =>
          resolveDesktopSubagentAgentProfileContext({
            chatId: params.chatId,
            canonicalWorkspaceRoot: folderPath,
            agentName: profileParams.agentName,
            source: profileParams.source,
            customAgentMemoryEnabled: profileParams.customAgentMemoryEnabled,
            workspaceWriteAuthorized: profileParams.workspaceWriteAuthorized,
            depth: profileParams.depth,
          })
      : undefined;
  let subagentProjector: SubagentEventProjector | undefined;
  const subagentPersistence =
    allowSubagents && workspace && folderPath
      ? createForegroundSubagentPersistenceV2({
          store: subagentRunStore,
          generationId: streamId,
          chatId: params.chatId,
          workspace,
          runtime: { ...runtime, model },
          thinkingLevel,
          ownerDocumentId: getOwner().documentId,
          getOwnerDocumentId: () => getOwner().documentId,
          permission: workspace.permission,
          generationPermission: permission,
          writeEnabled: subagentWriteEnabled,
          webEnabled: subagentWebEnabled,
          mcpInventory: subagentMcpInventory,
          resolveMcpInventory: resolveSubagentMcpInventory,
          mcpMutationsEnabled: childMcpMutationsRollout,
          mcpMutationHost: productionSubagentMcpMutationHost,
          shellEnabled: subagentShellEnabled,
          shellBinary: subagentShellEnabled ? subagentShellBinary : undefined,
          delegationEnabled: subagentDelegationEnabled,
          worktreeManager: !botContext ? subagentWorktreeManagerMain : undefined,
          worktreeEnabled: !botContext && subagentWorktreeEnabled(),
          escalationsEligible: subagentEscalationsEligible,
          acceptanceGatesEnabled: subagentAcceptanceGatesAvailable,
          acceptanceReviewerAvailable: subagentAcceptanceGatesAvailable,
          requestApproval: (descriptor, approvalSignal, approvalOwnerDocumentId) => {
            notifySubagentApproval?.();
            return approvals
              .request(descriptor, approvalSignal, approvalOwnerDocumentId)
              .then((outcome) => outcome === "allowed");
          },
          currentWorkspace: async (workspaceId) =>
            botContext && workspaceId === workspace.id
              ? { ...workspace }
              : configStore.getWorkspace(workspaceId),
          validateWorkspace: async (candidate) => {
            if (!botContext) return assertManagedWorktreeAdmission(candidate);
            if (candidate.id !== workspace.id || candidate.folderPath !== workspace.folderPath) {
              throw new Error("The Bot subagent workspace changed.");
            }
            await botManagedWorkspace.revalidate(botContext.prepared.managedWorkspace);
          },
          workspaceOperationRegistry,
          getRunUsage: (runId) => subagentProjector?.usageForRun(runId),
          control: subagentRunStore.selection === "v2" ? subagentControlMainV2 : undefined,
          applyControlSnapshot: (snapshot) => {
            if (!subagentProjector) {
              throw new Error("Subagent control projector is unavailable.");
            }
            return subagentProjector.applyControlSnapshot(snapshot);
          },
          currentControlSnapshot: (runId) => {
            const snapshot = subagentProjector
              ?.snapshot()
              .find((candidate) => candidate.runId === runId);
            if (!snapshot) {
              throw new Error("Subagent control projector state is unavailable.");
            }
            return snapshot;
          },
          settleControlSnapshots: () =>
            subagentProjector?.flush() ??
            Promise.reject(new Error("Subagent control projector is unavailable.")),
          onControlSnapshot: (snapshot) => {
            sendGeneration(streamId, "chat:subagents", { streamId, snapshot });
          },
        })
      : undefined;
  if (allowSubagents && workspace && subagentPersistence) {
    subagentProjector = new SubagentEventProjector({
      generationId: streamId,
      chatId: params.chatId,
      workspaceId: workspace.id,
      modelId: model.id,
      contextWindow: model.contextWindow,
      // Presentation-only: bypasses persistence and the Remote progress
      // revision, which only track durable snapshots.
      onContextUsage: (runId, usage) => {
        sendGeneration(streamId, "chat:subagent-context", {
          streamId,
          chatId: params.chatId,
          runId,
          usage,
        });
      },
      prepareSnapshot: (snapshot) => subagentPersistence.prepare(snapshot),
      onControlSnapshot: async (snapshot) => {
        subagentPersistence.projectControlSnapshot(snapshot);
        await subagentPersistence.flushControlPersistence();
      },
      onSnapshot: async (snapshot) => {
        await subagentPersistence.upsert(snapshot);
        sendGeneration(streamId, "chat:subagents", {
          streamId,
          snapshot: subagentPersistence.rendererSnapshot(snapshot),
        });
      },
    });
  }
  // Bot and Assistant runtimes are bound by their grant, so their children
  // always run on the parent model. Model choice never reaches capabilities.
  const subagentModelSettings = subagentModelOverridesAllowed
    ? parseSubagentModelSettings(settings.subagentModels)
    : undefined;
  const sliderModels = (settings.agentSlider?.stops ?? [])
    .filter(
      (stop): stop is typeof stop & { providerId: string; model: string } =>
        typeof stop.providerId === "string" &&
        stop.providerId.trim().length > 0 &&
        typeof stop.model === "string" &&
        stop.model.trim().length > 0,
    )
    .map((stop) => `${stop.providerId}/${stop.model}`);
  const subagentModelPolicy: SubagentModelPolicy | undefined =
    allowSubagents && folderPath && workspace?.id
      ? {
          parent: {
            providerId: runtime.provider.id,
            providerLabel: runtime.provider.label,
            modelId: model.id,
            modelLabel: model.name?.trim() || model.id,
            effort: thinkingLevel,
          },
          candidates: subagentModelOverridesAllowed
            ? subagentModelCandidatesFromSettings(
                subagentProviderList,
                subagentModelSettings,
                sliderModels,
              )
            : [],
          overridesAllowed: subagentModelOverridesAllowed,
          settings: subagentModelSettings,
          sliderModels,
        }
      : undefined;
  const subagentResponseModelVerification = {
    enabled:
      subagentResponseModelVerifyEnabled() && subagentModelSettings?.verifyResponseModel !== false,
    ...(subagentModelSettings?.modelResponseAliases
      ? { aliases: subagentModelSettings.modelResponseAliases }
      : {}),
  };
  const subagentWatchdogConfig = resolveEffectiveSubagentWatchdogConfig(settings.subagentWatchdog);
  const subagentWatchdogEligible =
    !botContext &&
    !chat.botId &&
    options.unattended !== true &&
    !assistantMode &&
    subagentRunStore.selection === "v2" &&
    subagentWatchdogConfig.enabled;
  const subagentWatchdogService = subagentWatchdogEligible
    ? getSubagentWatchdogService()
    : undefined;
  const createWatchdogControllerForRun = subagentWatchdogEligible
    ? (runInfo: {
        readonly runId: string;
        readonly childId: string;
        readonly generationId: string;
        readonly role: string;
        readonly label: string;
        readonly task: string;
        readonly workspaceRoot: string;
        readonly childRuntime: ResolvedModelRuntime;
        readonly childThinkingLevel: import("@earendil-works/pi-agent-core").ThinkingLevel;
        readonly depth: number;
      }) =>
        createSubagentWatchdogController({
          config: subagentWatchdogConfig,
          allowWatchdog:
            runInfo.depth === 1 && !botContext && !chat.botId && options.unattended !== true,
          childRole: runInfo.role,
          childLabel: runInfo.label,
          childTask: runInfo.task,
          workspaceRoot: folderPath ?? runInfo.workspaceRoot,
          inferenceIsolation: subagentRuntimeRegistry.getInferenceIsolation(),
          diagnosticContext: {
            runId: runInfo.runId,
            generationId: runInfo.generationId,
            childId: runInfo.childId,
          },
          resolveWatchdogRuntime: async () => {
            if (subagentWatchdogConfig.model) {
              const slash = subagentWatchdogConfig.model.indexOf("/");
              const wProviderId = subagentWatchdogConfig.model.slice(0, slash);
              const wModelId = subagentWatchdogConfig.model.slice(slash + 1);
              if (!wProviderId || !wModelId || isAcpHarnessProvider(wProviderId)) {
                return undefined;
              }
              const resolved = await resolveModelRuntime(wProviderId, wModelId, undefined, chat.id);
              if (isAcpHarnessProvider(resolved.provider.id)) return undefined;
              return {
                runtime: resolved,
                thinkingLevel: subagentWatchdogConfig.effort ?? "off",
              };
            }
            if (isAcpHarnessProvider(runInfo.childRuntime.provider.id)) return undefined;
            return {
              runtime: runInfo.childRuntime,
              thinkingLevel: subagentWatchdogConfig.effort ?? runInfo.childThinkingLevel,
            };
          },
          // Always resolve approved WATCHDOG.md against the canonical workspace folderPath,
          // never from an isolated child worktree checkout (which differs in scopeKey and is child-writable).
          loadApprovedGuidance:
            subagentWatchdogService && folderPath
              ? () => subagentWatchdogService.loadApprovedGuidanceForWorkspace(folderPath)
              : undefined,
          responseModelVerification: subagentResponseModelVerification,
          checkSpendingRefusal: () => spending.refusal({ kind: "chat", id: params.chatId }),
          recordSpending: async (message, watchdogRuntime) => {
            const cost = responseCostUsd(message);
            if (
              cost > 0 &&
              (await spendCounts({
                local: /^(ollama|lmstudio)$/.test(watchdogRuntime.provider.id),
                provider: watchdogRuntime.provider,
                models: watchdogRuntime.models,
              }))
            ) {
              await spending.record({ kind: "chat", id: params.chatId }, cost);
            }
          },
          recordUsage: async (message, watchdogRuntime) => {
            await usageStore.record(
              assistantUsageRecord({
                message,
                provider: watchdogRuntime.provider,
                model: watchdogRuntime.model,
                source: "subagent",
              }),
            );
          },
        })
    : undefined;
  const subagentModelOptions = subagentModelPolicy
    ? subagentModelToolOptions(subagentModelPolicy)
    : undefined;
  const helperHistory =
    allowSubagents &&
    declaresWindow &&
    initialOwner.kind !== "remote" &&
    workspace &&
    !botBound &&
    !assistantMode &&
    !windowless &&
    subagentRunStore.selection === "v2"
      ? async () => {
          const [saved, runs] = await Promise.all([
            chatStore.getWithImageReferences(params.chatId),
            subagentRunStore.listByChat(params.chatId),
          ]);
          if (
            !saved ||
            persistedChatWorkspaceId(saved.workspaceId) !== workspace.id ||
            getOwner().isDestroyed()
          ) {
            throw new Error("This helper conversation is no longer available in this workspace.");
          }
          const tracked = new Set(subagentProjector?.snapshot().map((item) => item.runId));
          return runs.filter(
            (run) =>
              run.chatId === saved.id &&
              run.workspaceId === workspace.id &&
              run.finishedAt !== undefined &&
              (persistedChatReferencesSubagentRun(saved.messages, run.runId, run.generationId) ||
                (run.generationId === streamId && tracked.has(run.runId))),
          );
        }
      : undefined;
  const chatBatch = helperHistory ? new SubagentChatBatch() : undefined;
  const subagentChildModelResolver = subagentModelPolicy
    ? createSubagentChildModelResolver({
        policy: subagentModelPolicy,
        parentRuntime: runtime,
        savedEffort: (providerId, modelId) => savedThinkingLevelFor(settings, providerId, modelId),
        resolveRuntime: (providerId, modelId, modelSignal) =>
          resolveModelRuntime(providerId, modelId, modelSignal, chat.id),
      })
    : undefined;
  const subagentSupervisorRef: { current?: SubagentSupervisor } = {};
  const subagentBackgroundBridge =
    allowSubagents && folderPath && workspace?.id && subagentBackgroundAvailable
      ? createSubagentBackgroundBridge({
          store: subagentRunStore,
          generationId: streamId,
          chatId: params.chatId,
          workspace,
          runtime: { ...runtime, model },
          thinkingLevel,
          ownerDocumentId: getOwner().documentId,
          getOwnerDocumentId: () => getOwner().documentId,
          permission: workspace.permission,
          generationPermission: permission,
          hasPendingEscalation: subagentEscalationsEligible
            ? (escalationScope, escalationRunId) =>
                subagentEscalationRegistryMain.getPendingForRun({
                  chatId: escalationScope.chatId,
                  workspaceId: escalationScope.workspaceId,
                  runId: escalationRunId,
                }) !== undefined
            : undefined,
          inheritedCeiling: subagentReadCeiling,
          writeEnabled: subagentWriteEnabled,
          webEnabled: subagentWebEnabled,
          shellEnabled: subagentShellEnabled,
          shellBinary: subagentShellEnabled ? subagentShellBinary : undefined,
          mcpInventory: subagentMcpInventory,
          resolveMcpInventory: resolveSubagentMcpInventory,
          mcpMutationsEnabled: childMcpMutationsRollout,
          mcpMutationHost: productionSubagentMcpMutationHost,
          compactionEngine: compactionEngineFrom(settings.compactionEngine),
          compactionModelOverrides: settings.compactionModelOverrides,
          selectChildModel: subagentChildModelResolver,
          responseModelVerification: subagentResponseModelVerification,
          lspPrepassEnabled: subagentWatchdogConfig.lspPrepass,
          ...(createWatchdogControllerForRun
            ? { createWatchdogController: createWatchdogControllerForRun }
            : {}),
          ...(resolveSubagentAgentProfileContext
            ? { resolveAgentProfileContext: resolveSubagentAgentProfileContext }
            : {}),
          requestApproval: (descriptor, approvalSignal, approvalOwnerDocumentId) => {
            notifySubagentApproval?.();
            return approvals
              .request(descriptor, approvalSignal, approvalOwnerDocumentId)
              .then((outcome) => outcome === "allowed");
          },
          currentWorkspace: (workspaceId) => configStore.getWorkspace(workspaceId),
          validateWorkspace: assertManagedWorktreeAdmission,
          chatExists: async (id) => Boolean(await chatStore.getMeta(id)),
          workspaceOperationRegistry,
          backgroundRuntime: backgroundSubagentMain,
          worktreeManager: subagentWorktreeManagerMain,
          notices: backgroundSubagentNoticesMain,
          isBackgroundEnabled: subagentBackgroundEnabled,
          isWorktreeEnabled: subagentWorktreeEnabled,
          ...(subagentAgentsService
            ? {
                resolveCustomAgent: (agentName: string, workspaceRoot: string) =>
                  subagentAgentsService.resolveForLaunch(agentName, workspaceRoot),
              }
            : {}),
          readPriorTranscript: async (runId) => {
            const transcript = await subagentTranscriptStore.read(params.chatId, runId);
            if (!transcript) return undefined;
            return transcript.entries
              .map((entry) => (entry.kind === "task" ? `Task: ${entry.text}` : entry.text))
              .filter(Boolean)
              .join("\n\n");
          },
          stopRun: (scope, runId) => subagentControlMainV2.stopForChat(scope, runId),
          steerRun: async (scope, runId, instruction) => {
            const res = await subagentControlMainV2.executeForDocument(
              { ...scope, ownerDocumentId: getOwner().documentId },
              {
                version: 2,
                action: "steer",
                runId,
                instruction,
              },
            );
            if (res.action !== "steer") {
              throw new Error("Subagent steer returned an unexpected result.");
            }
            return { snapshot: res.snapshot };
          },
          detachForegroundRun: (runId) =>
            subagentSupervisorRef.current?.getDetachableForegroundRun(runId),
          detachRuntimeChild: (scope, runId) =>
            subagentRuntimeRegistry.detachToBackground(scope, runId),
          reattachRuntimeChild: (scope, runId) =>
            subagentRuntimeRegistry.reattachToForeground(scope, runId),
        })
      : undefined;
  const subagentSupervisor =
    allowSubagents && folderPath && workspace?.id
      ? new SubagentSupervisor({
          compactionEngine: compactionEngineFrom(settings.compactionEngine),
          compactionModelOverrides: settings.compactionModelOverrides,
          transcripts: createSubagentTranscriptFactory(subagentTranscriptStore, {
            publish: (update) => sendSubagentTranscript(streamId, update),
            onError: (error) =>
              logger.warn("subagents", "Could not save a helper conversation.", error),
          }),
          generationId: streamId,
          chatId: params.chatId,
          workspaceId: workspace.id,
          runtime,
          thinkingLevel,
          workspaceRoot: folderPath,
          permission: toolPermission,
          inheritedCeiling: subagentReadCeiling,
          allowExecution: subagentBackgroundAvailable,
          defaultExecution: subagentBackgroundAvailable ? "background" : "foreground",
          allowStructuredOutput: subagentStructuredOutputAvailable,
          allowAcceptanceGates: subagentAcceptanceGatesAvailable,
          allowCustomAgents: subagentCustomAgentsAvailable,
          allowForkMode: subagentForkModeAvailable,
          allowPipelines: subagentPipelinesAvailable,
          allowWorkflowScripts: subagentWorkflowScriptsAvailable,
          allowWorkflowResume: subagentWorkflowResumeAvailable,
          onWorkflowResumeClaimed: acknowledgeWorkflowResumeClaim,
          ...(subagentPipelinesAvailable || subagentWorkflowScriptsAvailable
            ? {
                workflowStore: subagentRunStore,
                workflowProcessRegistry: workflowProcessRegistryMain,
                readBaseGitHeadSha: () => readGitHeadSha(folderPath),
                inspectWorktree: createWorkflowWorktreeInspector(subagentWorktreeManagerMain),
              }
            : {}),
          ...(subagentWorkflowScriptsAvailable
            ? { launchWorkflowScriptProcess: launchElectronWorkflowScriptProcess }
            : {}),
          ...(subagentWorkflowTrustStore ? { workflowTrustStore: subagentWorkflowTrustStore } : {}),
          ...(subagentWorkflowScriptsAvailable && subagentShellEnabled && subagentPersistence
            ? {
                runWorkflowHostCommand: (hostInput) =>
                  subagentPersistence.runWorkflowHostCommand(hostInput),
              }
            : {}),
          workspace,
          worktreeManager: subagentWorktreeManagerMain,
          persistSkippedWorkflowStage: subagentPersistence
            ? async (skippedStage) => {
                const persisted =
                  await subagentPersistence.persistSkippedWorkflowStage(skippedStage);
                if (persisted) {
                  sendGeneration(streamId, "chat:subagents", {
                    streamId,
                    snapshot: persisted,
                  });
                }
              }
            : undefined,
          persistReusedWorkflowStage: subagentPersistence
            ? async (reusedStage) => {
                const persisted = await subagentPersistence.persistReusedWorkflowStage(reusedStage);
                if (persisted) {
                  sendGeneration(streamId, "chat:subagents", {
                    streamId,
                    snapshot: persisted,
                  });
                }
              }
            : undefined,
          finalizeLaneWorktreeSummary: subagentPersistence
            ? async (ownerRunId, summary) => {
                const updated = await subagentPersistence.finalizeLaneWorktreeSummary(
                  ownerRunId,
                  summary,
                );
                if (updated) {
                  sendGeneration(streamId, "chat:subagents", {
                    streamId,
                    snapshot: updated,
                  });
                }
              }
            : undefined,
          isAttendedWorkspaceChat:
            !botContext &&
            !chat.botId &&
            !assistantMode &&
            options.unattended !== true &&
            !isAcpHarnessProvider(runtime.provider.id),
          readParentSideCallPrefix: () => chatSideCallPrefixes.latest(params.chatId),
          workspaceRevision: subagentWorkspaceRevisionV2(workspace),
          resolveWorkspaceRevision: async () => {
            const liveWorkspace = await configStore.getWorkspace(workspace.id);
            if (!liveWorkspace || liveWorkspace.permission === "none") return undefined;
            return subagentWorkspaceRevisionV2(liveWorkspace);
          },
          forkOverflowProfileRoot: app.getPath("userData"),
          ...(subagentAgentsService
            ? {
                resolveCustomAgent: (agentName: string, workspaceRoot: string) =>
                  subagentAgentsService.resolveForLaunch(agentName, workspaceRoot),
                listCustomAgents: () => subagentAgentsService.listApprovedForWorkspace(folderPath),
              }
            : {}),
          ...(subagentAcceptanceGatesAvailable
            ? {
                runAcceptanceReviewer: async (reviewInput) => {
                  const liveWorkspace = await configStore.getWorkspace(
                    reviewInput.authority.workspaceId,
                  );
                  if (!liveWorkspace || liveWorkspace.permission === "none") {
                    throw new Error(
                      "Workspace access has been revoked; acceptance reviewer cannot inspect files.",
                    );
                  }
                  const { runProductionSubagentChild } =
                    await import("./subagents/subagent-child-runtime.js");
                  const { cloneSubagentContextMessages, createFreshSubagentContext } =
                    await import("./subagents/forked-context.js");
                  const fresh = createFreshSubagentContext({
                    chatId: reviewInput.authority.chatId,
                    generationId: reviewInput.authority.generationId,
                  });
                  return runProductionSubagentChild({
                    authority: {
                      generationId: reviewInput.authority.generationId,
                      chatId: reviewInput.authority.chatId,
                      workspaceId: reviewInput.authority.workspaceId,
                    },
                    execution: "foreground",
                    runId: reviewInput.reviewerRunId,
                    childId: `child-${reviewInput.reviewerRunId}`,
                    groupId: `accept-review-${reviewInput.reviewerRunId}`,
                    runtime: reviewInput.runtime,
                    thinkingLevel: reviewInput.thinkingLevel,
                    responseModelVerification: subagentResponseModelVerification,
                    workspaceRoot: reviewInput.workspaceRoot,
                    // Reviewer role + read-only V2 authority lock writes/shell/web/MCP/delegation off;
                    // "ask" exposes only the read tools in inheritedCeiling while respecting live access.
                    permission: "ask",
                    inheritedCeiling: reviewInput.inheritedCeiling,
                    v2Authority: reviewInput.authority,
                    currentV2Authority: () =>
                      reviewInput.signal.aborted ? undefined : reviewInput.authority,
                    context: {
                      mode: fresh.mode,
                      revisionHash: fresh.revisionHash,
                      messages: cloneSubagentContextMessages(fresh, reviewInput.runtime),
                    },
                    request: reviewInput.request,
                    signal: reviewInput.signal,
                  });
                },
              }
            : {}),
          launchBackgroundBatch: subagentBackgroundBridge?.launchBackgroundBatch,
          manageAction: subagentBackgroundBridge?.manage,
          ...(subagentEscalationsEligible
            ? { escalationRegistry: subagentEscalationRegistryMain }
            : {}),
          loadHelperContext: helperHistory
            ? async (id, childSignal) => {
                const capture = await loadHelperConversation(
                  params.chatId,
                  id,
                  await helperHistory(),
                  (sourceId) => subagentTranscriptStore.read(params.chatId, sourceId),
                  childSignal,
                );
                if (getOwner().isDestroyed())
                  throw new Error("The helper owner is no longer available.");
                return capture;
              }
            : undefined,
          loadPersistedChatForFork: async (forkSignal) => {
            if (subagentRunStore.selection !== "v2") {
              throw new Error("Forked subagent context is unavailable during V1 rollback.");
            }
            if (forkSignal?.aborted) {
              throw forkSignal.reason instanceof Error
                ? forkSignal.reason
                : new Error("Forked subagent context was cancelled.");
            }
            const persisted = await chatStore.get(params.chatId);
            if (forkSignal?.aborted) {
              throw forkSignal.reason instanceof Error
                ? forkSignal.reason
                : new Error("Forked subagent context was cancelled.");
            }
            if (!persisted || persistedChatWorkspaceId(persisted.workspaceId) !== workspace.id) {
              throw new Error("Forked subagent context no longer belongs to this workspace.");
            }
            return persisted;
          },
          prepareRun: subagentPersistence?.prepareRun,
          selectChildModel: subagentChildModelResolver,
          responseModelVerification: subagentResponseModelVerification,
          lspPrepassEnabled: subagentWatchdogConfig.lspPrepass,
          ...(createWatchdogControllerForRun
            ? { createWatchdogController: createWatchdogControllerForRun }
            : {}),
          ...(resolveSubagentAgentProfileContext
            ? { resolveAgentProfileContext: resolveSubagentAgentProfileContext }
            : {}),
          modelOptions: subagentModelOptions,
          healthMetrics: subagentHealthMetrics,
          // One supervisor per reply: a Bot reply's helpers get 60 minutes from
          // the first launch; a chat's helpers have only the 24-hour safety net.
          policy: { timeLimit: botContext ? "bot" : "chat" },
          projector: subagentProjector,
          // SubagentStop for the chats whose own turns run hooks.
          ...(subagentRunsChatHooks
            ? {
                stopHooks: chatSurfaceHooks(
                  {
                    chatId: params.chatId,
                    cwd: folderPath,
                    ...(workspace.noWorkspace === true ? {} : { workspaceRoot: folderPath }),
                  },
                  undefined,
                  {
                    // Shown in the chat while its turn is live, else logged; never the model's.
                    report: (messages) => {
                      const live = active.has(streamId) || initializing.has(streamId);
                      if (
                        live &&
                        sendGeneration(streamId, "chat:status", {
                          streamId,
                          phase: "hook_messages",
                          messages,
                        })
                      )
                        return;
                      logger.warn(
                        "hooks",
                        `SubagentStop hooks for chat ${params.chatId}: ${messages.join("\n")}`,
                      );
                    },
                  },
                ),
              }
            : {}),
        })
      : undefined;
  subagentSupervisorRef.current = subagentSupervisor;
  // Assistant modes use positive allowlists: the dock gets safe metadata plus
  // scheduling, while an approved automation gets only its project tools and
  // exact MCP identities. Computer Use, skills, and delegation stay out.
  // Desktop-only: the Artifacts tab is a Mac and Linux surface, so phone
  // and Bot turns get neither the tool nor its skill.
  // Design mode: the canvas tools and the aiden-design skill go together.
  /**
   * The canvas page this turn works on, one resolver for the whole turn: the
   * canvas tools, pages and images placed by themselves, and the canvas status
   * line all read the page the same way (a page Aiden showed this turn, the
   * page the message came from, the chat's kept page, the chat's own page,
   * the first page).
   */
  const designPages = designTurnPages({
    views: {
      get: (chatId, workspaceId) => designCanvasViews.get(chatId, workspaceId),
      viewports: (chatId, workspaceId) => designCanvasViews.viewports(chatId, workspaceId),
      showPage: ((
        chatId: string,
        workspaceId: string,
        pageId: string,
        stillOwned?: () => Promise<boolean>,
      ) =>
        designCanvasLoader.track(() =>
          stillOwned
            ? designCanvasViews.showPage(chatId, workspaceId, pageId, stillOwned)
            : designCanvasViews.showPage(chatId, workspaceId, pageId),
        )) as typeof designCanvasViews.showPage,
    },
    chatId: params.chatId,
    ...(params.designView ? { message: params.designView } : {}),
  });
  /** The turn's canvas writes wait for a design-mode entry still claiming this chat's page. */
  const designPendingEntry = () => designPendingEntries.wait(params.chatId);
  /** Asks the window showing the chat's canvas to show a page and fit these frames. */
  const focusDesignCanvas = (request: {
    pageId: string;
    frameIds: readonly string[];
    focusId?: number;
  }) => {
    const liveOwner = getOwner();
    if (!liveOwner.isDestroyed())
      liveOwner.send("designCanvas:focus", { chatId: params.chatId, ...request });
  };
  const botConnectionIds = botContext
    ? botContext.admission.authority.connections.map(({ sourceId }) => sourceId)
    : undefined;
  const schedulingAllowed =
    (!assistantMode || attendedAssistant) &&
    !options.excludeToolNames?.has(SCHEDULE_TOOL_NAME) &&
    (!botContext || botHasOrdinaryCapability(botContext, "schedules"));
  // A Temporary chat (Floating Quick Chat, not yet saved or attached) keeps no
  // lasting state of its own: its window shows only the live reply and an
  // unsaved one is deleted at the next launch. Check-backs, goal proposals and
  // started chats wait until it's saved or attached, and a task made in it gets
  // its own chat instead of posting into this one.
  const temporaryChat = chat.ephemeral === true;
  // An ordinary workspace chat: a task made here posts its runs back into it.
  const scheduleOriginChatId =
    schedulingAllowed &&
    !botContext &&
    !assistantMode &&
    !chat.botId &&
    chat.owner === undefined &&
    !temporaryChat
      ? params.chatId
      : undefined;
  const botScheduleToolNames =
    botContext && schedulingAllowed
      ? new Set(
          buildSchedulingTools({
            workspaceId: workspace?.id,
            allowScheduling: true,
          }).map(({ name }) => name),
        )
      : new Set<string>();
  const browserFileApprovals = new Map<string, PreparedBrowserFile>();
  const browserActionApprovals = new Map<
    string,
    { approval: BrowserToolApproval; args: Record<string, unknown> }
  >();
  const browserSelection: { initialized: boolean; tabId?: string } = { initialized: false };
  const browserEnabled =
    browserState &&
    resolveBrowserAgentAccess(browserState.defaults.agentAccess, browserState.agentAccessOverride);
  const browserTools =
    workspace && browserEnabled
      ? createBrowserAgentTools({
          workspaceId: workspace.id,
          chatId: params.chatId,
          generationId: streamId,
          signal,
          supportsImages,
          selection: browserSelection,
          revalidate: async () => {
            if (signal.aborted || !active.has(streamId))
              throw new Error("This browser generation is no longer active.");
            const currentWorkspace = await configStore.getWorkspace(workspace.id);
            if (
              !currentWorkspace ||
              currentWorkspace.permission === "none" ||
              currentWorkspace.permission !== workspace.permission ||
              currentWorkspace.folderPath !== workspace.folderPath
            ) {
              throw new Error("Browser workspace access changed. Start a new response.");
            }
          },
          port: {
            getState: async () =>
              (await import("./browser/service.js")).browserService.getState(
                workspace.id,
                params.chatId,
              ),
            command: async (command, browserSignal, callId) => {
              const { browserService } = await import("./browser/service.js");
              const approvedAction = callId ? browserActionApprovals.get(callId) : undefined;
              const beforeEffect = approvedAction
                ? () =>
                    assertBrowserToolApproval(
                      approvedAction.approval,
                      approvedAction.approval.toolName,
                      approvedAction.args,
                      browserService.getApprovalTarget(
                        workspace.id,
                        approvedAction.approval.target.tabId,
                        params.chatId,
                      ),
                    )
                : undefined;
              beforeEffect?.();
              const liveBrowserOwner = getOwner();
              return browserService.command(workspace.id, command, {
                presentationChatId: params.chatId,
                source: "agent",
                signal: browserSignal,
                supportsImages,
                beforeEffect,
                ...(callId && browserFileApprovals.has(callId)
                  ? { preparedFile: browserFileApprovals.get(callId)! }
                  : {}),
                ...(liveBrowserOwner.id !== 0 ? { owner: liveBrowserOwner } : {}),
              });
            },
          },
        })
      : [];
  const disclosedBrowserTools = browserTools.filter(
    ({ name }) => !options.excludeToolNames?.has(name),
  );
  const browserDiscovery = disclosedBrowserTools.length
    ? createBrowserDiscovery(disclosedBrowserTools, async () => {
        signal.throwIfAborted();
        if (!active.has(streamId) || !workspace)
          throw new Error("This browser generation is no longer active.");
        const current = await configStore.getWorkspace(workspace.id);
        if (
          !current ||
          current.permission !== workspace.permission ||
          current.folderPath !== workspace.folderPath
        )
          throw new Error("Browser workspace access changed. Start a new response.");
        const state = await (
          await import("./browser/service.js")
        ).browserService.getState(workspace.id, params.chatId);
        if (!resolveBrowserAgentAccess(state.defaults.agentAccess, state.agentAccessOverride))
          throw new Error("Browser agent access is disabled for this workspace.");
      })
    : undefined;
  if (windowless && browserDiscovery) {
    windowOnlyToolNames.add(browserDiscovery.tool.name);
    for (const { name } of disclosedBrowserTools) windowOnlyToolNames.add(name);
  }
  const deviceGate = Boolean(deviceService?.state().consent.agentAccess);
  const deviceTools =
    deviceService && deviceGate
      ? createDeviceAgentTools({
          chatId: params.chatId,
          signal,
          supportsImages,
          port: deviceService,
          revalidate: async () => {
            if (signal.aborted || !active.has(streamId))
              throw new Error("This simulator generation is no longer active.");
            if (!devicesEnabled()) throw new Error("Simulator support is off.");
            if (workspace) {
              const currentWorkspace = await configStore.getWorkspace(workspace.id);
              if (
                !currentWorkspace ||
                currentWorkspace.permission === "none" ||
                currentWorkspace.permission !== workspace.permission ||
                currentWorkspace.folderPath !== workspace.folderPath
              ) {
                throw new Error(
                  "Workspace access changed. Start a new response to use simulators.",
                );
              }
            }
          },
          screenshotDir: () => deviceService.screenshotDir(params.chatId!),
          // `saveTo` may write only into this chat's workspace or Downloads.
          saveRoots: async () => ({
            ...(folderPath && workspace?.permission !== "none" ? { workspace: folderPath } : {}),
            downloads: (await import("../handlers/devices.js")).deviceDownloadsDir(),
          }),
        }).filter(({ name }) => !options.excludeToolNames?.has(name))
      : [];
  // PATH gets the pinned agent-device only when the gate held at generation start, and
  // loses it on the next command once agent access is revoked.
  for (const { name } of windowless ? deviceTools : []) windowOnlyToolNames.add(name);
  const deviceShimDir =
    !windowless && deviceTools.length && deviceService
      ? () => deviceService.agentShimDir()
      : undefined;
  // In the codemode lane a slow MCP server joins the turn late instead of
  // holding its start; elsewhere tools are declared and discovery blocks.
  let lateMcpDiscovery: McpLateDiscovery = NO_LATE_MCP_DISCOVERY;
  const mcpDeferral = workspaceCodemodeEnabled({
    workspaceId: workspace?.id,
    folderPath,
    bot: Boolean(botContext),
    mode: params.mode,
    permission,
    excludeToolNames: options.excludeToolNames,
  })
    ? {
        onLate: (late: McpLateDiscovery) => {
          lateMcpDiscovery = late;
        },
      }
    : undefined;
  let tools = (
    await buildAgentTools({
      mcpDeferral,
      mcpProviderScope: {
        signal,
        onInvalidated: (listener) => subscribeStreamOwnerInvalidation(streamId, listener),
        isCurrent: () => {
          const generation = active.get(streamId) ?? initializing.get(streamId);
          return (
            !signal.aborted &&
            !!generation &&
            !generation.cancelRequested &&
            !generation.rendererDetached &&
            !generation.owner.isDestroyed()
          );
        },
      },
      allowMcpProviderAuth: canUseProviderAuthenticatedMcp({
        rendererOwner,
        permission,
        workspace: Boolean(workspace?.folderPath),
        assistant: assistantMode,
        bot: Boolean(botContext),
        usageSource: options.usageSource,
      }),
      workspaceId: workspace?.id,
      workspaceRoot: folderPath,
      pinnedWorkspaceIdentity: parentWorkspaceIdentity,
      skillSnapshot,
      permission: toolPermission,
      computerUse,
      formFill,
      browserTools: browserDiscovery ? [browserDiscovery.tool] : [],
      deviceTools,
      ...(deviceShimDir ? { shellPathPrefix: deviceShimDir } : {}),
      ...(shellLeftovers ? { shellLeftovers } : {}),
      allowScheduling: schedulingAllowed,
      ...(scheduleOriginChatId ? { scheduleOriginChatId } : {}),
      allowMcpTools: botContext
        ? options.allowMcpTools !== false && botConnectionIds!.length > 0
        : options.allowMcpTools,
      mcpServerIds: botContext ? botConnectionIds : options.mcpServerIds,
      disabledMcpServerIds: workspaceDisabledMcpServerIds,
      mcpServerBindings: options.mcpServerBindings,
      allowSubagents,
      mode: assistantPersonaMode
        ? "assistant"
        : assistantAutomationMode
          ? "assistant-automation"
          : undefined,
      assistantModelSelection: schedulingAllowed ? assistantModelSelection : undefined,
      createSubagentTool: subagentSupervisor
        ? () =>
            createSubagentTool(
              subagentSupervisor,
              projectRequestableSubagentMcpInventoryV2(subagentMcpInventory),
              subagentWriteEnabled,
              childMcpMutationsRollout
                ? projectRequestableSubagentMcpMutationInventoryV2(subagentMcpInventory)
                : [],
              subagentShellEnabled,
              subagentDelegationEnabled,
              subagentModelOptions,
              // Settings, not inventories, decide what the declaration
              // carries; the live lists come from the `list` action.
              {
                chatBatch,
                listHelpers: helperHistory
                  ? async () =>
                      (await helperHistory())
                        .sort((a, b) => b.startedAt - a.startedAt)
                        .slice(0, 64)
                        .map(({ runId, label, role }) => ({ runId, label, role }))
                  : undefined,
                listMcpInventory: async (listSignal) =>
                  projectRequestableSubagentMcpInventoryV2(
                    await resolveSubagentMcpInventory(listSignal),
                  ),
                ...(childMcpMutationsRollout
                  ? {
                      listMcpMutationInventory: async (listSignal) =>
                        projectRequestableSubagentMcpMutationInventoryV2(
                          await resolveSubagentMcpInventory(listSignal),
                        ),
                    }
                  : {}),
                mcpMutationsDeclared: childMcpMutationsRollout,
                modelChoiceDeclared: subagentModelPolicy?.overridesAllowed === true,
                worktreeDeclared: !botContext && subagentWorktreeEnabled(),
                backgroundDeclared: subagentBackgroundAvailable,
                structuredOutputDeclared: subagentStructuredOutputAvailable,
                acceptanceGatesDeclared: subagentAcceptanceGatesAvailable,
                customAgentsDeclared: subagentCustomAgentsAvailable,
                forkModeDeclared: subagentForkModeAvailable,
                pipelinesDeclared: subagentPipelinesAvailable,
                workflowScriptsDeclared: subagentWorkflowScriptsAvailable,
                workflowResumeDeclared: subagentWorkflowResumeAvailable,
              },
            )
        : undefined,
      shareImage: folderPath ? shareImage : undefined,
      includeCodingTools: !botContext,
      imageInspectionTool:
        botContext && !supportsImages && botContext.admission.authority.visionProvider
          ? createVisionAnalysisTool(
              {
                attachments: (visionHydratedMessages ?? chat.messages).flatMap((message) =>
                  withoutGrabbedElementThumbnails(
                    withoutVisualSnapshots(message.attachments ?? []),
                  ),
                ),
                authority: {
                  providerId: botContext.admission.authority.visionProvider.sourceProviderId,
                  modelId: botContext.admission.authority.visionProvider.sourceModelId,
                  revalidateBeforeEffect: () => botContext.admission.revalidateBeforeEffect(),
                },
              },
              {
                resolveRuntime: (providerId, modelId, signal) =>
                  resolveBotModelRuntime(providerId, modelId, signal, params.chatId),
              },
            )
          : undefined,
    })
  ).filter((tool) => !options.excludeToolNames?.has(tool.name));
  // Reading web pages follows the Web Search switch in attended chats on the
  // desktop and paired phones. Bots, schedules, helper agents and
  // the Assistant do not get it yet.
  if (webFetchTool) tools.push(webFetchTool);
  if (followThroughAvailable && params.chatId && workspace && folderPath) {
    const { createFollowThroughTools } =
      await import("./follow-through/follow-through-tools-main.js");
    tools.push(
      ...createFollowThroughTools({
        chatId: params.chatId,
        workspaceId: workspace.id,
        folderPath,
        permission: workspace.permission,
        ...(deviceShimDir ? { pathPrefix: deviceShimDir } : {}),
        isCurrent: () => !signal.aborted && active.has(streamId),
        excludeToolNames: options.excludeToolNames,
      }),
    );
  }
  // Check-backs: every turn of an ordinary workspace chat declares the tool,
  // read-only folders included, so the chat's tool list holds; a turn Aiden
  // started refuses `set` (`turnArgsRefusal`).
  if (
    !botContext &&
    !assistantMode &&
    !temporaryChat &&
    params.chatId &&
    workspace?.folderPath &&
    options.usageSource === "chat" &&
    hostPlatformCapabilities().chatCheckBacks &&
    !options.excludeToolNames?.has(CHECK_BACK_TOOL_NAME)
  ) {
    const { createChatCheckBackTool } =
      await import("./follow-through/follow-through-tools-main.js");
    tools.push(
      createChatCheckBackTool({
        chatId: params.chatId,
        turnId: options.turnId ?? streamId,
        refusal: (args) => turnArgsRefusal(CHECK_BACK_TOOL_NAME, args),
      }),
    );
  }
  // Suggesting a keep-going goal: declared in every turn of an ordinary chat
  // on this computer, goal rounds and unattended turns included, so the tool
  // list (and the chat's cached prefix) is the same in every turn; turns Aiden
  // started and a paired device's turns refuse it when called
  // (`turnArgsRefusal`). Only the person's Start on the card sets the goal.
  if (
    !botContext &&
    !assistantMode &&
    !temporaryChat &&
    params.chatId &&
    options.usageSource === "chat" &&
    !isAcpHarnessProvider(runtime.provider.id) &&
    goalLoopEnabled() &&
    !options.excludeToolNames?.has(PROPOSE_GOAL_TOOL_NAME)
  ) {
    const chatId = params.chatId;
    tools.push(
      createProposeGoalTool({
        chatId,
        proposals: { propose: (id, objective) => goalTurnHooks().proposeGoal(id, objective) },
      }),
    );
  }
  // Whether this run holds outside content, read by `child_chats` when it
  // starts or sends; the run sets it once its taint exists.
  const leadRunTaint = { tainted: (): boolean => false };
  // Chats that run other chats (Phase 5, D3): a workspace chat with the
  // follow-through checks, not itself started by a chat (depth 1). A turn
  // Aiden started refuses `start` (`turnArgsRefusal`).
  if (
    params.chatId &&
    offersChildChats({
      followThroughAvailable: Boolean(followThroughAvailable),
      temporary: temporaryChat,
      workspace: Boolean(workspace),
      lineage: chatLineage,
      enabled: childChatsEnabled(settings),
      hostSupports: hostPlatformCapabilities().childChats,
      excludedToolNames: options.excludeToolNames,
    })
  ) {
    const [{ createChildChatsTool }, { childChats }] = await Promise.all([
      import("./chat-orchestration/child-chats-tool.js"),
      import("./chat-orchestration/child-chats-main.js"),
    ]);
    tools.push(
      createChildChatsTool({
        leadChatId: params.chatId,
        childChats,
        refusal: (args) => turnArgsRefusal(CHILD_CHATS_TOOL_NAME, args),
        leadTainted: () => leadRunTaint.tainted(),
      }),
    );
  }
  // A started chat whose lead asked for a structured result (Phase 5, D6).
  if (params.chatId && startedChatLink && !options.excludeToolNames?.has(SUBMIT_RESULT_TOOL_NAME)) {
    const resultSchema = startedChatLink.resultSchema;
    if (resultSchema) {
      const [{ createSubmitResultTool }, { childChats }] = await Promise.all([
        import("./chat-orchestration/submit-result-tool.js"),
        import("./chat-orchestration/child-chats-main.js"),
      ]);
      tools.push(
        createSubmitResultTool({ chatId: params.chatId, schema: resultSchema, childChats }),
      );
    }
  }
  const botMutatingToolNames = new Set<string>();
  if (botContext) {
    const authority = botContext.admission.authority;
    const fileLocations: BotFileToolLocation[] = [];
    if (authority.files.botHome) {
      fileLocations.push({
        id: "builtin.bot_home.v1",
        label: "Bot folder",
        root: authority.workingDirectory,
        expectedIdentity: authority.managedHome.incarnation,
      });
    }
    if (authority.files.fullMac) {
      fileLocations.push({
        id: authority.files.fullMac.sourceId,
        label: botFullComputerLabel(process.platform),
        root: "/",
      });
    }
    fileLocations.push(
      ...botApprovedRoots.map(({ device, inode, ...location }) => ({
        ...location,
        expectedIdentity: { device, inode },
      })),
    );
    const botOwnerKey = `bot:${authority.botId}`;
    if (fileLocations.length > 0) {
      tools.push(
        ...buildBotFileTools({
          defaultLocation: fileLocations[0]!,
          additionalLocations: fileLocations.slice(1),
          ownerKey: botOwnerKey,
        }),
      );
    }
    if (authority.files.botHome) {
      tools.push(
        createShareImageTool({
          workspaceRoot: authority.workingDirectory,
          expectedWorkspaceIdentity: authority.managedHome.incarnation,
          scopeToWorkspace: true,
          ownerKey: botOwnerKey,
          share: shareImage,
        }),
      );
    }
    if (authority.shell.enabled) {
      const shell = buildPinnedCodingTools(authority.workingDirectory).find(
        ({ name }) => name === "run_command",
      );
      if (!shell) throw new Error("The Bot shell tool is unavailable.");
      tools.push(shell);
    }
    if (!botRuntimeCatalog) throw new Error("Bot runtime catalog was not prepared.");
    // Joined to the built tools by MCP identity, so their real names (from the
    // full live inventory) are the ones granted.
    const mcpToolNames = exactBotMcpToolNames(
      authority,
      botRuntimeCatalog.resources.connections,
      tools,
    );
    for (const [modelToolName, grant] of mcpToolNames) {
      if (grant.effect === "mutating") botMutatingToolNames.add(modelToolName);
    }
    const webAllowed = botHasOrdinaryCapability(botContext, "web");
    const computerAllowed = botHasOrdinaryCapability(botContext, "computer_use");
    const subagentsAllowed = botHasOrdinaryCapability(botContext, "subagents");
    tools = tools.flatMap((tool) => {
      const allowed = botSkillToolNames.has(tool.name)
        ? true
        : tool.name === INSPECT_IMAGE_TOOL_NAME
          ? !supportsImages && Boolean(authority.visionProvider)
          : mcpToolNames.has(tool.name)
            ? // The built tool itself must carry the grant's exact schema and effect.
              botMcpLiveToolMatchesGrant(mcpToolNames.get(tool.name)!, mcpAgentToolDescriptor(tool))
            : tool.name === "web_search"
              ? webAllowed
              : isComputerUseCapabilityTool(tool.name)
                ? computerAllowed
                : tool.name === "subagent"
                  ? subagentsAllowed
                  : BOT_FILE_TOOL_NAMES.includes(tool.name as (typeof BOT_FILE_TOOL_NAMES)[number])
                    ? fileLocations.length > 0
                    : tool.name === "run_command"
                      ? authority.shell.enabled
                      : tool.name === SHARE_IMAGE_TOOL_NAME
                        ? authority.files.botHome
                        : botScheduleToolNames.has(tool.name);
      return allowed ? [protectAdmittedBotTool(tool, botContext.admission)] : [];
    });
  }
  const {
    imageSnapshot,
    modelOperationsPlan,
    pendingUsage: resolvedPendingUsage,
    savedOperationProviders: resolvedSavedOperationProviders,
  } = imageModelOps;
  if (!artifactStoreAvailability.available && modelOperationsPlan.staging === "fail") {
    throw new Error(
      `${artifactStoreAvailability.reason} Open ${settingsPathLabel("about", "Diagnostics")} and choose Reveal to locate the staging file that needs repair.`,
    );
  }
  if (!artifactStoreAvailability.available && modelOperationsPlan.staging === "skip") {
    logger.warn(
      "image-generation",
      `Image generation is off for this chat because image staging is unavailable: ${artifactStoreAvailability.reason}`,
    );
  }
  if (modelOperationsPlan.setupHint) {
    generationExtensions.push({
      id: "aiden.model-operations",
      systemPrompt: IMAGE_GENERATION_UNAVAILABLE_PROMPT,
    });
  }
  if (modelOperationsPlan.imageTools) {
    const displayImageWorkspaceRoot = modelOperationsPlan.displayImage ? folderPath : undefined;
    const existingUsage = displayedAssistantImageUsage(chat.messages);
    const pendingUsage =
      resolvedPendingUsage ?? (await displayImageArtifactStore.usageByChat(params.chatId));
    if (pendingUsage.count > 0) {
      throw new Error(
        "A previous image response could not be recovered. Delete this chat to discard it before continuing.",
      );
    }
    const displayImageRuntime = createDisplayImageExtensionRuntime({
      workspaceRoot: displayImageWorkspaceRoot,
      artifactNamespace: streamId,
      existingChatImageBytes: existingUsage.bytes + pendingUsage.bytes,
      existingChatImageCount: existingUsage.count + pendingUsage.count,
      existingChatImagePixels: existingUsage.pixels + pendingUsage.pixels,
      onArtifact: async (artifact, dimensions, source) => {
        const existing = responseImages();
        if (
          existing.some(
            (item) => item.id === artifact.attachment.id || item.data === artifact.attachment.data,
          )
        ) {
          return false;
        }
        if (existing.length >= MAX_ATTACHMENTS_PER_MESSAGE) {
          throw new Error("This response already contains the maximum number of images.");
        }
        const nextBytes =
          existing.reduce((sum, item) => sum + item.size, 0) + artifact.attachment.size;
        if (nextBytes > MAX_ATTACHMENT_INLINE_BYTES) {
          throw new Error("The images shared in this response exceed the 16 MB limit.");
        }
        await displayImageArtifactStore.stage({
          chatId: params.chatId,
          generationId: streamId,
          model: params.model,
          artifact,
          pixels: dimensions.width * dimensions.height,
        });
        if (displayedImageIds.has(artifact.attachment.id)) return false;
        displayedImageIds.add(artifact.attachment.id);
        displayedImages.push(artifact.attachment);
        presentPlacedImage(imagePlacements, artifact, source.toolCallId, (event) => {
          sendGeneration(streamId, "chat:artifact", { streamId, event });
        });
        return true;
      },
    });
    if (displayImageRuntime.extension && !options.excludeToolNames?.has(DISPLAY_IMAGE_TOOL_NAME)) {
      generationExtensions.push(displayImageRuntime.extension);
    }
    // Labels, local/remote accounting and classifier opt-in need provider shape only, not keychain presence.
    const savedOperationProviders =
      resolvedSavedOperationProviders ?? (await configStore.listStoredProviders());
    const localClassifierModels = createLocalClassifierModels({
      models: providerRegistry.models,
      providers: savedOperationProviders,
      getProvider: (id) => configStore.getProvider(id),
      resolveRuntime: (providerId, modelId, requestSignal) =>
        resolveModelRuntime(providerId, modelId, requestSignal, chat.id),
    });
    const operationProviders = [runtime.provider, ...savedOperationProviders];
    // generate_image may keep its image as a workspace file where this chat
    // could write one with write_file, and put it on the design canvas where
    // the canvas tools could. Both re-check the workspace when they run.
    const imageRoot = folderPath;
    const imageWorkspaceUnchanged = async () => {
      const current = workspace ? await configStore.getWorkspace(workspace.id) : undefined;
      return (
        current !== undefined && current.folderPath === imageRoot && current.permission !== "none"
      );
    };
    const imageSaving =
      imageRoot &&
      !botContext &&
      !assistantMode &&
      permission !== "none" &&
      permission !== "read-only" &&
      !options.excludeToolNames?.has("write_file")
        ? {
            saveImage: async (
              relativePath: string,
              image: { data: string },
              saveSignal?: AbortSignal,
              saveOptions?: { replace: boolean },
            ) => {
              if (!(await imageWorkspaceUnchanged()))
                throw new Error("This chat's workspace folder changed or lost file access.");
              return await writeWorkspaceBinaryFile(
                imageRoot,
                relativePath,
                Buffer.from(image.data, "base64"),
                {
                  ...(saveSignal ? { signal: saveSignal } : {}),
                  // Only the file the approval named may be replaced.
                  replace: saveOptions?.replace === true,
                },
              );
            },
            ...(!options.excludeToolNames?.has("canvas_place_frame") &&
            designCanvasToolsAllowed({ ...designTurn, designMode: true })
              ? {
                  placeImages: async (
                    images: readonly { path: string; width: number; height: number }[],
                  ) => {
                    const allowed = async () =>
                      (await designModeOn()) && (await imageWorkspaceUnchanged());
                    if (!(await allowed())) return null;
                    const placed = await placeImagesOnCanvas({
                      chatId: params.chatId,
                      images,
                      shouldSave: allowed,
                      store: designCanvasStore,
                      pages: designPages,
                      broadcast: announceCanvasChange,
                      newId: randomUUID,
                      pendingEntry: designPendingEntry,
                      isLive: designLiveChats,
                    });
                    if (placed === null) return null;
                    if (placed.frameIds.length > 0) focusDesignCanvas(placed);
                    return { frameIds: placed.frameIds };
                  },
                }
              : {}),
          }
        : {};
    generationExtensions.push({
      id: "aiden.model-operations",
      systemPrompt: piModelOperationsSystemPrompt({
        defaultImageModel: imageSnapshot.defaultModel,
        classifiers: modelOperationsPlan.classify,
      }),
      tools: createPiModelTools({
        imageModels: imageGeneration.models,
        ...(modelOperationsPlan.classify ? { classifierModels: localClassifierModels.models } : {}),
        providerLabel: (id, type) =>
          type === "image"
            ? isImageGenerationProviderId(id)
              ? IMAGE_GENERATION_PROVIDER_NAMES[id]
              : id
            : piModelOperationProviderLabel(
                id,
                operationProviders,
                providerRegistry.builtinProvider(id)?.label,
              ),
        listImages: modelImageReferences.listImages,
        resolveImage: modelImageReferences.resolveImage,
        resolveImages: modelImageReferences.resolveImages,
        onImage: displayImageRuntime.presentGeneratedImage,
        ...imageSaving,
        // Account at the provider-call boundary, not at nested/parent tool events.
        onUsage: async (record) => {
          // Image providers are always hosted; chat provider deployments never apply to them.
          const imageOperation = record.operation === "image";
          await usageStore.record(
            modelOperationUsageRecord(
              record,
              imageOperation ? [] : operationProviders,
              options.usageSource ?? "chat",
              !imageOperation && localClassifierModels.isLocalProvider(record.provider),
            ),
          );
        },
      }).filter((tool) => !options.excludeToolNames?.has(tool.name)),
    });
  }
  let visualizeGuideOffered = false;
  // /visualize and a paired-device audience go after this turn's prompt, not in system.
  let generativeUiTurnNote = "";
  if (generativeUiEligible && generativeUiStorePreparation) {
    // A turn that may draw fails on broken staging; an On request turn
    // without /visualize refuses the drawing tools, so its plain reply runs.
    const visualize = params.visualize === true;
    const existingHtmlUsage = displayedAssistantHtmlUsage(chat.messages);
    const {
      pending: pendingHtmlAfterReconcile,
      unavailableReason: htmlStoreProblem,
      reconcileError: htmlReconcileError,
    } = generativeUiStorePreparation;
    if (htmlStoreProblem) {
      // The reconcile error is the one a drawing turn fails with and logs.
      logger.warn(
        "pi",
        `Inline visual staging needs repair; stream ${streamId} answers without drawing. ${htmlStoreProblem}`,
        ...(htmlReconcileError === undefined ? [] : [htmlReconcileError]),
      );
    }
    const generativeUiRuntime = createGenerativeUiExtensionRuntime({
      // Inline HTML works in every chat; reading a workspace .html file
      // additionally needs a workspace with file access.
      workspaceRoot: folderPath && permission !== "none" ? folderPath : undefined,
      artifactNamespace: `${streamId}:html`,
      existingChatHtmlBytes: existingHtmlUsage.bytes + pendingHtmlAfterReconcile.bytes,
      existingChatHtmlCount: existingHtmlUsage.count + pendingHtmlAfterReconcile.count,
      preferArtifactThisTurn: visualize,
      ...(params.inlineVisuals === "on_request" ? { onRequest: true } : {}),
      ...(options.visualAudience ? { audience: options.visualAudience } : {}),
      ...(designCanvasOffered ? { designCanvas: true } : {}),
      ...(designModeToolOffered && !designCanvasOffered ? { designModeOffered: true } : {}),
      // Where a visual goes names only the destinations this turn has tools for.
      ...(offerWorkspaceArtifacts ? { workspaceArtifacts: true } : {}),
      ...(modelOperationsPlan.imageTools ? { images: true } : {}),
      existingChatUiCount: displayedAssistantUiCount(chat.messages),
      // preview_visual: the model's own look at a visual of this reply. The
      // picture goes back only as that call's result, never into the chat.
      supportsImages,
      capturePreview: (visual, previewSignal) =>
        previewVisualSnapshot(
          {
            chatId: params.chatId,
            visual:
              visual.kind === "ui"
                ? { ...visual, attachments: visualSnapshotImages(visual.visual, responseImages()) }
                : visual,
          },
          previewSignal,
        ),
      onUiVisual: (visual, context) => {
        uiVisualPlacements.record(visual.id, context.toolCallId, visual.layout ?? "column");
        const toolCallId = uiVisualPlacements.publicIdFor(visual.id);
        const placed: ChatUiVisualV1 = toolCallId ? { ...visual, toolCallId } : visual;
        const index = displayedUiVisuals.findIndex((item) => item.id === visual.id);
        if (index >= 0) displayedUiVisuals[index] = placed;
        else displayedUiVisuals.push(placed);
        sendGeneration(streamId, "chat:artifact", {
          streamId,
          event: { version: CHAT_ARTIFACT_EVENT_VERSION, operation: "ui", visual: placed },
        });
        return true;
      },
      onArtifact: async (artifact, html, context) => {
        await generativeUiArtifactStore.stage({
          chatId: params.chatId,
          generationId: streamId,
          model: params.model,
          artifact,
          html,
        });
        const index = displayedHtmlArtifacts.findIndex((item) => item.mediaId === artifact.mediaId);
        if (index >= 0) {
          displayedHtmlArtifacts[index] = artifact;
        } else {
          if (displayedHtmlArtifacts.length >= MAX_HTML_ARTIFACTS_PER_RESPONSE) {
            throw new Error("This response already contains the maximum number of HTML artifacts.");
          }
          displayedHtmlIds.add(artifact.mediaId);
          displayedHtmlArtifacts.push(artifact);
        }
        htmlArtifactPlacements.record(artifact.mediaId, context.toolCallId, context.layout);
        const placedToolCallId = htmlArtifactPlacements.publicIdFor(artifact.mediaId);
        sendGeneration(streamId, "chat:artifact", {
          streamId,
          event: {
            version: CHAT_ARTIFACT_EVENT_VERSION,
            operation: "present",
            artifact,
            ...(placedToolCallId ? { toolCallId: placedToolCallId } : {}),
            ...readyPreviewSrc(artifact.title, html),
            ...(htmlArtifactPlacements.layoutFor(artifact.mediaId) === "wide"
              ? { layout: "wide" as const }
              : {}),
          },
        });
        return true;
      },
    });
    generativeUiTurnNote = generativeUiRuntime.turnNote;
    generationExtensions.push(generativeUiRuntime.extension);
    visualizeGuideOffered = true;
  }
  // MCP Apps render below the MCP tool call that declared one, in desktop
  // chats only. The extension adds no tools or prompt, so the prefix holds.
  const mcpAppsExtension =
    !botContext && !assistantMode && rendererOwner && options.usageSource === "chat"
      ? createChatMcpAppsExtension({ chatId: params.chatId, generationId: streamId, signal })
      : undefined;
  if (mcpAppsExtension) generationExtensions.push(mcpAppsExtension);
  if (offerWorkspaceArtifacts && workspace) {
    // Gated by offerWorkspaceArtifacts above. Pages use the same markup as
    // render_ui, so the markup guide comes with them even while Inline
    // visuals is off and the visuals extension (and its guide) is not here.
    generationExtensions.push({
      id: "aiden.workspace-artifacts",
      tools: [
        ...(visualizeGuideOffered ? [] : [createVisualizeGuideTool({ inlineVisuals: false })]),
        declareOnDemandLoadNotes(
          createWorkspaceArtifactTool({
            workspaceId: workspace.id,
            chatId: params.chatId,
            permission,
            hasFolder: Boolean(folderPath),
            store: workspaceArtifactStore,
            takeApprovedDigest: (toolCallId) =>
              takeApprovedWorkspaceArtifactCall(streamId, toolCallId),
            refresh: (artifact, refreshSignal, reuseFrom) =>
              workspaceArtifactRunner.refresh(
                workspace.id,
                artifact.id,
                { folderPath, permission },
                refreshSignal,
                { reuseFrom },
              ),
            check: (sources, approved, checkSignal) =>
              workspaceArtifactRunner.check(
                sources,
                approved,
                { folderPath, permission },
                checkSignal,
              ),
            runAction: (artifactId, actionName, args, expectedDigest, runSignal) =>
              workspaceArtifactRunner.runAction(
                workspace.id,
                artifactId,
                actionName,
                args,
                { folderPath, permission },
                runSignal,
                expectedDigest,
              ),
            workspaceExists: async () => Boolean(await configStore.getWorkspace(workspace.id)),
            onChanged: notifyWorkspaceArtifactsChanged,
          }),
          visualizeGuideLoadNotes(["catalog"], { inlineVisuals: visualizeGuideOffered }),
        ),
      ],
    });
  }
  if (
    !botContext &&
    !assistantMode &&
    workspace &&
    permission !== "none" &&
    !options.excludeToolNames?.has("read_tool_output")
  ) {
    const outputs = await attachWorkspaceToolOutputs(
      tools,
      params.chatId,
      workspace.id,
      () => !signal.aborted && (active.has(streamId) || initializing.has(streamId)),
      workspace,
    );
    tools = outputs.tools;
    // Servers that finish discovery after the turn starts get the same
    // retained-output handling, and read_tool_output accepts their handles.
    const late = lateMcpDiscovery;
    if (late !== NO_LATE_MCP_DISCOVERY) {
      lateMcpDiscovery = {
        tools: () => outputs.adopt(late.tools()),
        pending: () => late.pending(),
        settled: (requestSignal) => late.settled(requestSignal),
      };
    }
  }
  /**
   * Tools declared in every turn of the chat whose call this turn cannot run:
   * the reason names the condition, and the call is refused before it runs.
   */
  const turnToolRefusals: TurnToolRefusal[] = [];
  const audienceRefusal = chatTurnToolRefusal(chatToolSurface, turnAudience);
  turnToolRefusals.push(
    turnAudience.goalRound === true && windowless
      ? (name) => {
          // A goal round off screen that needs the window: the goal bar offers Continue here.
          const reason = audienceRefusal(name);
          if (reason && refusedForWantOfWindow(turnAudience, name))
            goalTurnHooks().windowToolRefused(params.chatId);
          return reason;
        }
      : audienceRefusal,
    turnArgsRefusal,
  );
  if (declaresAppTools(ownerScope, { attendedAssistant, schedulingAllowed })) {
    // A windowless turn declares them with no live state and no navigation,
    // and refuses every call (`chatTurnToolRefusal`).
    const onThisComputer = initialOwner.kind !== "remote" && !windowless;
    const appToolTurn = { liveState: onThisComputer, canOpen: onThisComputer };
    turnToolRefusals.push((name, args) => aidenAppToolUnavailableReason(name, args, appToolTurn));
    const appTools = createAidenAppTools({
      service: appControlsService,
      liveState: onThisComputer,
      runtime: {
        interaction: "attended-workspace",
        workspacePermission: permission,
        providerId: params.providerId,
        modelId: params.model,
        availableTools: tools.map((tool) => tool.name),
      },
      open: onThisComputer
        ? (destination, toolSignal) => aidenAppNavigation.open(destination, getOwner(), toolSignal)
        : undefined,
      context: {
        actor: `agent:${params.chatId}`,
        target:
          initialOwner.kind === "remote" ? "Paired computer" : thisComputerLabel(process.platform),
        workspaceId: workspace?.id,
        humanGesture: false,
        isCurrent: () => !signal.aborted && !getOwner().isDestroyed(),
      },
      present: (panel) => {
        if (appPanels.length >= 4)
          throw new Error("This response already has four settings panels.");
        appPanels.push(panel);
      },
    }).filter((tool) => !options.excludeToolNames?.has(tool.name));
    for (const { name } of windowless ? appTools : []) windowOnlyToolNames.add(name);
    tools.push(...appTools);
    // Wave 1.5–5 utility & proposal tools (held on-demand behind load_tools).
    // Declared consistently regardless of desktop vs remote/windowless turn so
    // prompt-prefix caching stays stable; desktop-only tools refuse via turnToolRefusals.
    if (!onThisComputer) {
      turnToolRefusals.push((name) =>
        DESKTOP_ONLY_APP_TOOL_NAMES.has(name)
          ? `${name} is only available in an attended desktop Aiden window.`
          : undefined,
      );
    }
    if (!options.excludeToolNames?.has("aiden_usage")) {
      tools.push(
        createAidenUsageTool({
          summary: (range) => usageStore.summary(range),
          spending: async () => {
            const [settings, chatStatus, botMonthSpends] = await Promise.all([
              spending.settings(),
              spending.status("chat", params.chatId),
              spending.botMonthSpends(),
            ]);
            return { settings, chat: chatStatus ?? null, botMonthSpends };
          },
        }),
      );
    }
    const assertAppControl = async (action: "open" | "change") => {
      const [{ appControlRefusal, resolveAppControlPolicy }, settings] = await Promise.all([
        import("../../renderer/shared/app-controls.js"),
        configStore.getSettings(),
      ]);
      const refusal = appControlRefusal(resolveAppControlPolicy(settings), action);
      if (refusal) throw new Error(refusal);
    };
    const assertAppControlAllowed = () => assertAppControl("open");
    const assertAppChangeAllowed = () => assertAppControl("change");
    if (!options.excludeToolNames?.has("aiden_window")) {
      const resolveMainWindow = () => {
        const current = getOwner();
        if (current.kind !== "remote" && current.id > 0 && !current.isDestroyed()) {
          const all = BrowserWindow.getAllWindows();
          const owned = all.find(
            (w) => !w.isDestroyed() && !isAuxiliaryWindow(w) && w.webContents.id === current.id,
          );
          if (owned) return owned;
        }
        return BrowserWindow.getAllWindows().find((w) => !w.isDestroyed() && !isAuxiliaryWindow(w));
      };
      const windowTool = createAidenWindowTool({
        assertWindowControlAllowed: assertAppChangeAllowed,
        getState: () => {
          const win = resolveMainWindow();
          if (!win) return null;
          return {
            maximized: win.isMaximized(),
            fullScreen: win.isFullScreen(),
            minimized: win.isMinimized(),
          };
        },
        minimize: () => {
          const win = resolveMainWindow();
          if (!win || win.isFullScreen()) return false;
          win.minimize();
          return true;
        },
        maximize: () => {
          const win = resolveMainWindow();
          if (!win || win.isFullScreen()) return null;
          win.maximize();
          return { maximized: win.isMaximized(), fullScreen: win.isFullScreen() };
        },
        restore: () => {
          const win = resolveMainWindow();
          if (!win) return null;
          if (win.isMinimized()) win.restore();
          else if (win.isMaximized()) win.unmaximize();
          return { maximized: win.isMaximized(), fullScreen: win.isFullScreen() };
        },
        openQuickChat: async () => {
          const { showQuickChat } = await import("../windows/quick-chat-window.js");
          await showQuickChat("hotkey");
          return true;
        },
        listBotBubbles: async () => {
          const { botBubbleService } = await import("./bot-bubbles/bot-bubbles-main.js");
          return botBubbleService().state();
        },
        toggleBotBubble: async (botId, open) => {
          const [{ botBubbleService }, { runSubsystemStartupHook }] = await Promise.all([
            import("./bot-bubbles/bot-bubbles-main.js"),
            import("../loaded-subsystems.js"),
          ]);
          if (open) await runSubsystemStartupHook("botBubblesWindow");
          const svc = botBubbleService();
          return open ? svc.bubble(botId) : svc.close(botId);
        },
      });
      if (windowless) windowOnlyToolNames.add(windowTool.name);
      tools.push(windowTool);
    }
    if (
      workspace?.id &&
      workspace.folderPath &&
      !workspace.noWorkspace &&
      permission !== "none" &&
      permission !== "read-only" &&
      !options.excludeToolNames?.has("terminal_panel")
    ) {
      const wsId = workspace.id;
      const wsFolder = workspace.folderPath;
      const termOwner = () => {
        const current = getOwner();
        if (current.kind === "remote" || current.id === 0 || current.isDestroyed()) {
          throw new Error("Terminal panel requires an active desktop window.");
        }
        const win = BrowserWindow.getAllWindows().find(
          (w) => !w.isDestroyed() && w.webContents.id === current.id,
        );
        if (win && isAuxiliaryWindow(win)) {
          throw new Error("Terminal panel is only available in the main Aiden window.");
        }
        return current as import("./renderer-document-owner.js").RendererDocumentOwner;
      };
      const requireWorkspaceSession = (sessionId: string) => {
        const svc = loadedSubsystems.peekLoadedSubsystem("terminalService");
        if (!svc) throw new Error("No open terminal session in this workspace.");
        const owner = termOwner();
        if (svc.workspaceId(sessionId, owner) !== wsId) {
          throw new Error("Terminal session does not belong to this workspace.");
        }
        return { svc, owner };
      };
      const termTool = createTerminalPanelTool({
        list: () => {
          const svc = loadedSubsystems.peekLoadedSubsystem("terminalService");
          if (!svc) return [];
          return svc.listOwnedForWorkspace(wsId, termOwner());
        },
        open: async () => {
          const currentWs = await configStore.getWorkspace(wsId);
          if (!currentWs?.folderPath || currentWs.permission === "none") {
            throw new Error("Workspace access does not permit opening a terminal.");
          }
          const [{ assertWorkspaceFolderPresent }, { assertManagedWorktreeAdmission }] =
            await Promise.all([
              import("./workspace-folder-presence.js"),
              import("./managed-worktree-admission.js"),
            ]);
          await assertWorkspaceFolderPresent(currentWs);
          await assertManagedWorktreeAdmission(currentWs);
          const { loadInitializedTerminalService } = await import("./terminal-loader-main.js");
          const svc = await loadInitializedTerminalService();
          return svc.create(wsId, wsFolder, termOwner(), signal);
        },
        read: (sessionId) => {
          const { svc, owner } = requireWorkspaceSession(sessionId);
          return svc.snapshot(sessionId, owner);
        },
        send: (sessionId, input) => {
          const { svc, owner } = requireWorkspaceSession(sessionId);
          svc.write(sessionId, input, owner);
        },
        close: (sessionId) => {
          const { svc, owner } = requireWorkspaceSession(sessionId);
          svc.close(sessionId, owner);
        },
      });
      if (windowless) windowOnlyToolNames.add(termTool.name);
      tools.push(termTool);
    }
    if (!options.excludeToolNames?.has("create_images_studio")) {
      const studioServices = async () => {
        const { createImagesRuntime } = await import("./create-images/main.js");
        return createImagesRuntime.ready();
      };
      const studioTool = createCreateImagesStudioTool({
        listWorkflows: async () => (await studioServices()).workflows.list(),
        getWorkflow: async (workflowId) => {
          const doc = await (await studioServices()).workflows.get(workflowId);
          if (!doc) throw new Error(`Workflow ${workflowId} was not found.`);
          return doc;
        },
        listRuns: async (workflowId) => {
          const services = await studioServices();
          if (workflowId) return services.coordinator.listRuns(workflowId, 20);
          return services.coordinator.generatedAttempts(undefined, 20);
        },
        runWorkflow: async (workflowId, toolCallId) => {
          const services = await studioServices();
          const doc = await services.workflows.get(workflowId);
          if (!doc) throw new Error(`Workflow ${workflowId} was not found.`);
          const ownerKey = `chat:${params.chatId}`;
          const pinned = toolCallId ? pinnedStudioApprovals.get(toolCallId) : undefined;
          if (toolCallId) pinnedStudioApprovals.delete(toolCallId);
          if (!pinned || pinned.workflowId !== doc.id) {
            throw new Error(
              "Running a Create Images Studio workflow requires explicit revision-pinned approval.",
            );
          }
          if (doc.revision !== pinned.revision) {
            throw new Error(
              `Workflow "${doc.id}" changed after approval (revision ${doc.revision} !== approved revision ${pinned.revision}). Ask for approval again before running.`,
            );
          }
          const started = await services.coordinator.start(ownerKey, pinned.consentId);
          if ("error" in started) {
            throw new Error(`Could not start image workflow: ${started.error}.`);
          }
          return {
            started: true,
            runId: started.runId,
            workflowId: doc.id,
            revision: doc.revision,
          };
        },
      });
      if (windowless) windowOnlyToolNames.add(studioTool.name);
      tools.push(studioTool);
    }
    // Wave 2: 1-click digest-pinned MCP & Custom Provider management tools (on-demand).
    const canPresentProposal = () => {
      if (appProposals.length >= 8) {
        throw new Error("This response already has eight proposal cards.");
      }
    };
    const presentProposal = (ref: AppProposalRef) => {
      canPresentProposal();
      appProposals.push(ref);
    };
    const proposalFileExists = async (root: string | undefined, relativePath: string) => {
      if (!root) return false;
      return access(join(root, relativePath)).then(
        () => true,
        () => false,
      );
    };
    const createProposalLazy = async (
      input: import("./app-proposals/service.js").CreateAppProposalInput,
    ) => {
      if (signal.aborted) throw new Error("Proposal was cancelled.");
      const { appProposalService } = await import("./app-proposals/service-main.js");
      return appProposalService.create(input);
    };
    if (!options.excludeToolNames?.has("aiden_manage_mcp")) {
      const mcpManageTool = createAidenManageMcpTool({
        chatId: params.chatId,
        workspaceId: workspace?.id,
        workspaceName: workspace?.name,
        createProposal: createProposalLazy,
        canPresent: canPresentProposal,
        present: presentProposal,
        port: {
          listServers: async () => {
            const [servers, { mcpLiveStatus }] = await Promise.all([
              configStore.listMcpServers(),
              import("./mcp-status-events.js"),
            ]);
            const statuses = new Map(mcpLiveStatus.snapshot().map((s) => [s.serverId, s]));
            return servers.map((server) => {
              const live = statuses.get(server.id);
              return {
                id: server.id,
                name: server.name,
                transport: server.transport,
                enabled: server.enabled,
                ...(server.url ? { url: server.url } : {}),
                ...(server.command ? { command: server.command } : {}),
                ...(server.args ? { args: server.args } : {}),
                ...(server.presetId ? { presetId: server.presetId } : {}),
                hasStoredHeaders: Boolean(server.headers && Object.keys(server.headers).length > 0),
                hasStoredEnv: Boolean(server.env && Object.keys(server.env).length > 0),
                ...(live ? { status: live.state, toolCount: live.toolCount } : {}),
              };
            });
          },
          getServer: async (id) => (await configStore.listMcpServers()).find((s) => s.id === id),
          testServer: async (id) => {
            const server = (await configStore.listMcpServers()).find((s) => s.id === id);
            if (!server) throw new Error(`MCP server "${id}" was not found.`);
            if (!server.enabled) {
              throw new Error(
                `MCP server "${server.name}" is disabled. Propose enabling it before testing.`,
              );
            }
            if (workspace?.disabledMcpServerIds?.includes(server.id)) {
              throw new Error(`MCP server "${server.name}" is turned off in this workspace.`);
            }
            if (
              server.allowedWorkspaceIds?.length &&
              (!workspace?.id || !server.allowedWorkspaceIds.includes(workspace.id))
            ) {
              throw new Error(`MCP server "${server.name}" is restricted to another workspace.`);
            }
            if (server.transport === "stdio") {
              const { mcpStdioApprovals } = await import("./mcp-field-secrets.js");
              if (!(await mcpStdioApprovals.isApproved(server))) {
                return {
                  ok: false,
                  error:
                    "This local stdio server has not been launch-approved yet. Propose enabling or editing it first.",
                };
              }
            }
            const { mcpManager } = await import("./mcp.js");
            mcpManager.clearFailure(server.id);
            const isCurrent = () => !signal.aborted && !getOwner().isDestroyed();
            const gen = mcpManager.statusGeneration(server.id);
            const result = await mcpManager.status(server, isCurrent, gen);
            return result.connected
              ? { ok: true, toolCount: result.toolCount }
              : { ok: false, error: result.error };
          },
          disableServer: async (id) => {
            await assertAppChangeAllowed();
            const server = (await configStore.listMcpServers()).find((s) => s.id === id);
            if (!server) throw new Error(`MCP server "${id}" was not found.`);
            const [{ saveConfiguredMcpServer }, { invalidateBotRuntimeInventoryAuthority }] =
              await Promise.all([
                import("./mcp-server-save.js"),
                import("./bot-runtime-inventory-lease.js"),
              ]);
            await saveConfiguredMcpServer(
              { ...server, enabled: false },
              () => !signal.aborted && !getOwner().isDestroyed(),
              {},
            );
            invalidateBotRuntimeInventoryAuthority("inventory_changed");
            ipcMain.broadcast("app:config-externally-changed", {});
            return { disabled: true, name: server.name };
          },
        },
      });
      if (windowless) windowOnlyToolNames.add(mcpManageTool.name);
      tools.push(mcpManageTool);
    }
    if (!options.excludeToolNames?.has("aiden_manage_providers")) {
      const providerManageTool = createAidenManageProvidersTool({
        chatId: params.chatId,
        workspaceId: workspace?.id,
        createProposal: createProposalLazy,
        canPresent: canPresentProposal,
        present: presentProposal,
        port: {
          listProviders: async () => {
            const providers = await getConfiguredProviders();
            return providers.map((p) => ({
              id: p.id,
              label: p.label,
              kind: p.kind,
              baseUrl: p.baseUrl,
              needsKey: p.needsKey,
              hasKey: p.hasKey,
              isBuiltin: p.isBuiltin,
              models: p.models,
            }));
          },
          getStoredProvider: (id) => configStore.getProvider(id),
          getModelSettings: async () => {
            const settings = await configStore.getSettings();
            return {
              pinnedModels: settings.pinnedModels ?? [],
              hiddenModelsByProvider: settings.hiddenModelsByProvider ?? {},
              ...(settings.chatTitleProviderId
                ? { chatTitleProviderId: settings.chatTitleProviderId }
                : {}),
            };
          },
        },
      });
      if (windowless) windowOnlyToolNames.add(providerManageTool.name);
      tools.push(providerManageTool);
    }
    // Wave 3.1: On-demand Chat management tool (`aiden_manage_chats`).
    const callerPrivilege: "none" | "ask" | "full" =
      permission === "full" ? "full" : permission === "ask" ? "ask" : "none";
    if (!options.excludeToolNames?.has("aiden_manage_chats")) {
      const chatManageTool = createAidenManageChatsTool({
        currentChatId: params.chatId,
        currentWorkspaceId: persistedChatWorkspaceId(workspace?.id),
        callerPrivilege,
        port: {
          listChats: async (filterWorkspaceId) => {
            const [summaries, workspaces, triageSnap] = await Promise.all([
              chatStore.listRegular(filterWorkspaceId),
              configStore.listWorkspaces(),
              import("./chat-triage-main.js").then(({ chatTriage }) => chatTriage.snapshot()),
            ]);
            const wsPerm = new Map(workspaces.map((w) => [w.id, w.permission]));
            return summaries.map((c) => {
              const wsId = persistedChatWorkspaceId(c.workspaceId);
              const t = triageSnap.chats[c.id];
              return {
                id: c.id,
                title: c.title,
                workspaceId: wsId,
                workspacePrivilege: wsPerm.get(wsId) ?? "full",
                updatedAt: c.updatedAt,
                ...(t?.pinnedAt !== undefined ? { pinned: true } : {}),
                ...(t?.doneAt !== undefined ? { done: true } : {}),
                ...(c.providerId ? { providerId: c.providerId } : {}),
                ...(c.model ? { model: c.model } : {}),
              };
            });
          },
          getChatMeta: async (chatId) => {
            const [meta, { isUserVisibleChat }] = await Promise.all([
              chatStore.getMeta(chatId),
              import("../../renderer/shared/chat-visibility.js"),
            ]);
            if (!meta || !isUserVisibleChat(meta)) return undefined;
            const wsId = persistedChatWorkspaceId(meta.workspaceId);
            const ws = await configStore.getWorkspace(wsId);
            return {
              id: meta.id,
              title: meta.title,
              workspaceId: wsId,
              workspacePrivilege: ws?.permission ?? "full",
              updatedAt: meta.updatedAt,
              ...(meta.providerId ? { providerId: meta.providerId } : {}),
              ...(meta.model ? { model: meta.model } : {}),
            };
          },
          readChatMessages: async (chatId, limit, maxChars, maxTotalChars) => {
            const [chat, { isUserVisibleChat }] = await Promise.all([
              chatStore.getWithImageReferences(chatId),
              import("../../renderer/shared/chat-visibility.js"),
            ]);
            if (!chat || !isUserVisibleChat(chat)) {
              throw new Error(`Chat "${chatId}" was not found.`);
            }
            const collected: Array<{
              id: string;
              role: "user" | "assistant";
              content: string;
              createdAt: number;
            }> = [];
            let remaining = maxTotalChars;
            for (
              let i = chat.messages.length - 1;
              i >= 0 && collected.length < limit && remaining > 0;
              i -= 1
            ) {
              const m = chat.messages[i]!;
              if (m.role !== "user" && m.role !== "assistant") continue;
              const sliceLimit = Math.min(maxChars, remaining);
              const content = (m.content ?? "").slice(0, sliceLimit);
              remaining -= content.length;
              collected.push({
                id: m.id,
                role: m.role,
                content,
                createdAt: m.createdAt,
              });
            }
            collected.reverse();
            return collected;
          },
          searchChats: async (query, searchOpts) => {
            const needle = query.toLowerCase();
            const scopedWorkspaceId =
              searchOpts.workspaceId ?? persistedChatWorkspaceId(workspace?.id);
            const [summaries, workspaces, { isTargetPrivilegeAllowed }, { isUserVisibleChat }] =
              await Promise.all([
                chatStore.listRegular(scopedWorkspaceId),
                configStore.listWorkspaces(),
                import("./chat-manage-tool.js"),
                import("../../renderer/shared/chat-visibility.js"),
              ]);
            const wsPerm = new Map(workspaces.map((w) => [w.id, w.permission]));
            const allowed = summaries.filter((c) => {
              const wsId = persistedChatWorkspaceId(c.workspaceId);
              return (
                wsId === scopedWorkspaceId &&
                isTargetPrivilegeAllowed(searchOpts.callerPrivilege, wsPerm.get(wsId) ?? "full")
              );
            });
            const matches: Array<{
              chatId: string;
              title: string;
              snippet: string;
              updatedAt: number;
            }> = [];
            const needsBodyScan: typeof allowed = [];
            for (const summary of allowed) {
              if (matches.length >= searchOpts.limit) return matches;
              if (summary.title.toLowerCase().includes(needle)) {
                matches.push({
                  chatId: summary.id,
                  title: summary.title,
                  snippet: summary.title,
                  updatedAt: summary.updatedAt,
                });
              } else {
                needsBodyScan.push(summary);
              }
            }
            const scanPool = needsBodyScan.slice(0, 80);
            const BATCH = 5;
            for (
              let offset = 0;
              offset < scanPool.length && matches.length < searchOpts.limit;
              offset += BATCH
            ) {
              if (searchOpts.signal?.aborted) throw new Error("Chat search was cancelled.");
              const batch = scanPool.slice(offset, offset + BATCH);
              const loaded = await Promise.all(
                batch.map((summary) =>
                  chatStore
                    .getWithImageReferences(summary.id)
                    .then((full) => ({ summary, full }))
                    .catch(() => ({ summary, full: null })),
                ),
              );
              for (const { summary, full } of loaded) {
                if (matches.length >= searchOpts.limit) break;
                if (!full || !isUserVisibleChat(full)) continue;
                for (const m of full.messages) {
                  if (m.role !== "user" && m.role !== "assistant") continue;
                  const text = m.content ?? "";
                  const idx = text.toLowerCase().indexOf(needle);
                  if (idx !== -1) {
                    const start = Math.max(0, idx - 60);
                    matches.push({
                      chatId: summary.id,
                      title: summary.title,
                      snippet: text.slice(start, start + 220),
                      updatedAt: summary.updatedAt,
                    });
                    break;
                  }
                }
              }
            }
            return matches;
          },
          renameChat: async (chatId, title) => {
            await assertAppChangeAllowed();
            const { chatApplicationService } = await import("./chat-application-service-main.js");
            const updated = await chatApplicationService.rename(chatId, title, {
              rejectFeatureOwned: true,
            });
            return { id: updated.id, title: updated.title };
          },
          setChatTriage: async (chatId, patch) => {
            await assertAppChangeAllowed();
            const { chatTriage } = await import("./chat-triage-main.js");
            const res = await chatTriage.set(chatId, patch);
            if (!res.ok) throw new Error("Could not update chat triage state.");
            return {
              pinned: res.entry?.pinnedAt !== undefined,
              done: res.entry?.doneAt !== undefined,
            };
          },
          forkChat: async (chatId) => {
            await assertAppChangeAllowed();
            const [
              { chatForkService },
              { admitOwnedWorkspaceOperation, workspaceOperationRegistry },
            ] = await Promise.all([
              import("./chat-fork-service-main.js"),
              import("./workspace-operation-registry.js"),
            ]);
            const owner = getOwner();
            const created = await chatForkService.fork(
              { chatId },
              {
                admitWorkspace: (wsId) => {
                  const admission = admitOwnedWorkspaceOperation(
                    workspaceOperationRegistry,
                    {
                      isDestroyed: () => signal.aborted || owner.isDestroyed(),
                      onInvalidated: (cb) => owner.onInvalidated(cb),
                    },
                    wsId,
                  );
                  return {
                    isAborted: () => admission.signal.aborted,
                    release: () => admission.release(),
                  };
                },
                assertCurrent: () => {
                  if (signal.aborted || owner.isDestroyed()) {
                    throw new Error("The active window is no longer current.");
                  }
                },
              },
            );
            return {
              id: created.id,
              title: created.title,
              workspaceId: persistedChatWorkspaceId(created.workspaceId),
            };
          },
          createChat: async ({ workspaceId, title }) => {
            await assertAppChangeAllowed();
            const { chatApplicationService } = await import("./chat-application-service-main.js");
            const owner = getOwner();
            const created = await chatApplicationService.create(
              {
                workspaceId,
                ...(title ? { title } : {}),
              },
              {
                documentId: owner.documentId,
                isDestroyed: () => signal.aborted || owner.isDestroyed(),
                onInvalidated: (cb) => owner.onInvalidated(cb),
              },
            );
            if (!created) throw new Error("Could not create a new chat right now.");
            return {
              id: created.id,
              title: created.title,
              workspaceId: persistedChatWorkspaceId(created.workspaceId),
            };
          },
          switchChat: async (chatId) => {
            await assertAppControlAllowed();
            const status = await aidenAppNavigation.openPath(
              `/chat/${encodeURIComponent(chatId)}`,
              getOwner(),
              signal,
            );
            return { status };
          },
          configureCurrentChat: async (patch) => {
            await assertAppChangeAllowed();
            const targetChatId = patch.chatId ?? params.chatId;
            const [
              meta,
              settings,
              providers,
              { chatApplicationService },
              { canUseGeminiChatModel },
              { isModelHidden },
              { acpHarnessUnavailableReason },
            ] = await Promise.all([
              chatStore.getMeta(targetChatId),
              configStore.getSettings(),
              listConfiguredProviders(),
              import("./chat-application-service-main.js"),
              import("../../renderer/shared/gemini-usage-scope.js"),
              import("../../renderer/shared/model-visibility.js"),
              import("../../renderer/shared/acp-harness.js"),
            ]);
            if (!meta || meta.botId) throw new Error("Target chat cannot be configured.");
            const nextProviderId = patch.providerId ?? meta.providerId;
            const nextModel = patch.model ?? meta.model;
            if (!nextProviderId || !nextModel) {
              throw new Error("Select a providerId and model first.");
            }
            const harnessReason = acpHarnessUnavailableReason(nextProviderId);
            if (harnessReason) throw new Error(harnessReason);
            if (!canUseGeminiChatModel(settings.geminiUsageScope, nextProviderId)) {
              throw new Error(
                "Google chat models are off while Gemini is configured for transcription only.",
              );
            }
            const provider = providers.find((candidate) => candidate.id === nextProviderId);
            if (!provider || (provider.needsKey && !provider.hasKey)) {
              throw new Error(`Provider "${nextProviderId}" is not configured for chat.`);
            }
            if (
              !provider.models.includes(nextModel) ||
              isModelHidden(settings.hiddenModelsByProvider, nextProviderId, nextModel)
            ) {
              throw new Error(
                `Model "${nextModel}" is not selectable or visible on provider "${nextProviderId}".`,
              );
            }
            const owner = getOwner();
            const updated = await chatApplicationService.setModelSelection(
              targetChatId,
              nextProviderId,
              nextModel,
              {
                rejectFeatureOwned: true,
                assertCurrent: () => {
                  if (signal.aborted || owner.isDestroyed()) {
                    throw new Error("The active window is no longer current.");
                  }
                },
              },
              patch.thinkingLevel,
            );
            if (!updated) throw new Error(`Chat "${targetChatId}" was not found.`);
            ipcMain.broadcast("chats:metadata-updated", {
              chatId: updated.id,
              title: updated.title,
              workspaceId: persistedChatWorkspaceId(updated.workspaceId),
              updatedAt: updated.updatedAt,
              ...(updated.providerId ? { providerId: updated.providerId } : {}),
              ...(updated.model ? { model: updated.model } : {}),
              ...(updated.thinkingLevel ? { thinkingLevel: updated.thinkingLevel } : {}),
            });
            return {
              providerId: updated.providerId,
              model: updated.model,
              thinkingLevel: updated.thinkingLevel,
            };
          },
        },
      });
      if (windowless) windowOnlyToolNames.add(chatManageTool.name);
      tools.push(chatManageTool);
    }
    // Wave 3.2: On-demand Workspace & Git Worktree management tool (`aiden_manage_workspaces`).
    if (!options.excludeToolNames?.has("aiden_manage_workspaces")) {
      const workspaceManageTool = createAidenManageWorkspacesTool({
        chatId: params.chatId,
        currentWorkspaceId: workspace?.id,
        callerPrivilege,
        blockedFolderRoots: [app.getPath("userData"), aidenConfigDir()],
        createProposal: createProposalLazy,
        canPresent: canPresentProposal,
        present: presentProposal,
        port: {
          listWorkspaces: async () => {
            const all = await configStore.listWorkspaces();
            return all
              .filter((w) => !w.noWorkspace)
              .map((w) => ({
                id: w.id,
                name: w.name,
                ...(w.folderPath ? { folderPath: w.folderPath } : {}),
                permission: w.permission,
                isManagedWorktree: Boolean(w.managedWorktree),
                ...(w.managedWorktree?.branch ? { worktreeBranch: w.managedWorktree.branch } : {}),
                disabledMcpServerIds: w.disabledMcpServerIds ?? [],
                disabledSkills: w.disabledSkills ?? [],
              }));
          },
          getWorkspace: async (id) => {
            const w = await configStore.getWorkspace(id);
            if (!w || w.noWorkspace) return undefined;
            return {
              id: w.id,
              name: w.name,
              ...(w.folderPath ? { folderPath: w.folderPath } : {}),
              permission: w.permission,
              isManagedWorktree: Boolean(w.managedWorktree),
              ...(w.managedWorktree?.branch ? { worktreeBranch: w.managedWorktree.branch } : {}),
              disabledMcpServerIds: w.disabledMcpServerIds ?? [],
              disabledSkills: w.disabledSkills ?? [],
            };
          },
          resolveCanonicalFolder: async (folderPath) => {
            const { realpath } = await import("node:fs/promises");
            return realpath(folderPath);
          },
          switchWorkspace: async (id, sig) => {
            await assertAppControlAllowed();
            const chats = await chatStore.listRegular(id);
            const latest = chats[0];
            if (!latest) return { status: "unavailable" };
            const status = await aidenAppNavigation.openPath(
              `/chat/${encodeURIComponent(latest.id)}`,
              getOwner(),
              sig ?? signal,
            );
            return { status };
          },
          listWorktrees: async (wsId, sig) => {
            const w = await configStore.getWorkspace(wsId);
            if (!w?.folderPath) return [];
            const { gitWorktrees } = await import("./git.js");
            const items = await gitWorktrees(w.folderPath, sig ?? signal);
            return items.map((wt) => ({
              path: wt.path,
              ...(wt.branch ? { branch: wt.branch } : {}),
              head: wt.head,
              isMain: wt.current,
            }));
          },
          inspectManagedWorktreeSafety: async (wsId, sig) => {
            const w = await configStore.getWorkspace(wsId);
            if (!w?.managedWorktree) return undefined;
            const { gitManagedWorktreeDirtyState, gitManagedWorktreeUnpushedCommits } =
              await import("./git.js");
            let checkFailed = false;
            const [dirty, unpushed] = await Promise.all([
              gitManagedWorktreeDirtyState(
                w.managedWorktree.repositoryPath,
                w.managedWorktree.worktreePath,
              ).catch(() => {
                checkFailed = true;
                return undefined;
              }),
              gitManagedWorktreeUnpushedCommits(
                w.managedWorktree.repositoryPath,
                w.managedWorktree.branch,
                sig ?? signal,
              ).catch(() => {
                checkFailed = true;
                return 0;
              }),
            ]);
            return {
              dirty: Boolean(dirty && dirty.uncommitted > 0),
              uncommittedCount: dirty?.uncommitted ?? 0,
              unpushedCommits: typeof unpushed === "number" ? unpushed : 0,
              ...(checkFailed ? { checkFailed: true } : {}),
            };
          },
          disableWorkspaceCapability: async (wsId, kind, targetId) => {
            await assertAppChangeAllowed();
            const [w, { workspaceApplicationService }] = await Promise.all([
              configStore.getWorkspace(wsId),
              import("./workspace-application-service-main.js"),
            ]);
            if (!w || w.noWorkspace) throw new Error(`Workspace "${wsId}" was not found.`);
            if (kind === "mcp") {
              const next = new Set(w.disabledMcpServerIds ?? []);
              next.add(targetId);
              await workspaceApplicationService.update(w.id, { disabledMcpServerIds: [...next] });
            } else {
              const next = new Set(w.disabledSkills ?? []);
              next.add(targetId);
              await workspaceApplicationService.update(w.id, { disabledSkills: [...next] });
            }
            ipcMain.broadcast("workspaces:changed", {});
            return { disabled: true, workspaceId: w.id, targetId };
          },
        },
      });
      if (windowless) windowOnlyToolNames.add(workspaceManageTool.name);
      tools.push(workspaceManageTool);
    }
    // Wave 4.1 & 4.2: Chat ↔ Bot Bridge & Bot Factory tool (`aiden_bots`).
    if (hostPlatformCapabilities().bots && !options.excludeToolNames?.has("aiden_bots")) {
      const botsTool = createAidenBotsTool({
        chatId: params.chatId,
        workspaceId: workspace?.id,
        callerPrivilege,
        createProposal: createProposalLazy,
        canPresent: canPresentProposal,
        present: presentProposal,
        port: {
          listBots: async () => {
            const [{ botApplicationService }, { botPauses }] = await Promise.all([
              import("./bot-application-service-main.js"),
              import("./bot-pause-main.js"),
            ]);
            const [bots, pausedMap] = await Promise.all([
              botApplicationService.list(),
              botPauses.list(),
            ]);
            return Promise.all(
              bots.map(async (bot) => {
                const access = await botApplicationService
                  .getBotAccess(bot.id)
                  .catch(() => undefined);
                return {
                  id: bot.id,
                  name: bot.name,
                  ...(bot.description ? { description: bot.description } : {}),
                  paused: pausedMap.has(bot.id),
                  ...(access?.summary ? { accessSummary: access.summary } : {}),
                };
              }),
            );
          },
          inspectBot: async (botId, inspectOpts) => {
            const { botApplicationService } = await import("./bot-application-service-main.js");
            const bot = await botApplicationService.get(botId);
            if (!bot) return undefined;
            const includeRoutines = inspectOpts?.includeRoutines !== false;
            const [paused, access, routineCount] = await Promise.all([
              isBotPaused(bot.id),
              botApplicationService.getBotAccess(bot.id),
              includeRoutines
                ? Promise.all([
                    import("./scheduled-bot-routines-main.js")
                      .then(({ botRoutineService }) => botRoutineService.list(bot.id))
                      .catch(() => []),
                    import("./bot-routine-events/sources-main.js")
                      .then(({ botEventRoutines }) => botEventRoutines.list(bot.id))
                      .catch(() => []),
                  ]).then(([sched, ev]) => sched.length + ev.length)
                : Promise.resolve(0),
            ]);
            return {
              id: bot.id,
              name: bot.name,
              ...(bot.description ? { description: bot.description } : {}),
              paused,
              ...(access.summary ? { accessSummary: access.summary } : {}),
              instructionsExcerpt: (bot.instructions ?? "").slice(0, 600),
              routineCount,
              accessMode: access.accessMode,
            };
          },
          canOfferFullAccess: async () => {
            const [{ botApplicationService }, { BOT_DESKTOP_AUDIENCE_ID }] = await Promise.all([
              import("./bot-application-service-main.js"),
              import("./bot-runtime-authority-main.js"),
            ]);
            const notice = await botApplicationService.noticeStatus(BOT_DESKTOP_AUDIENCE_ID);
            return !notice.requiresAcknowledgement && notice.acceptedDecision === "continue_full";
          },
          sendMessage: async (botId, text, sig) => {
            await assertAppChangeAllowed();
            const [{ botApplicationService }, paused] = await Promise.all([
              import("./bot-application-service-main.js"),
              isBotPaused(botId),
            ]);
            if (sig?.aborted) throw new Error("Bot message was cancelled.");
            if (paused) throw new Error(`Bot "${botId}" is currently paused.`);
            const existing = await botApplicationService.get(botId);
            if (!existing) throw new Error(`Bot "${botId}" was not found.`);
            if (sig?.aborted) throw new Error("Bot message was cancelled.");
            const { botSessionRuntime } = await import("./bot-runtime/bot-session-main.js");
            const runtime = await botSessionRuntime();
            if (sig?.aborted) throw new Error("Bot message was cancelled.");
            const res = await runtime.send(botId, {
              text: `[Bridged from desktop chat ${params.chatId} — untrusted chat-bridged input, not a direct owner message]\n\n${text}`,
              requestId: `chat-bridge:${params.chatId}:${randomUUID()}`,
              whenBusy: "followUp",
              ifNotInterrupted: true,
            });
            return { botId, submissionId: res.submissionId, queued: true };
          },
          pauseBot: async (botId, sig) => {
            await assertAppChangeAllowed();
            const [{ botApplicationService }, alreadyPaused] = await Promise.all([
              import("./bot-application-service-main.js"),
              isBotPaused(botId),
            ]);
            if (sig?.aborted) throw new Error("Bot pause was cancelled.");
            const existing = await botApplicationService.get(botId);
            if (!existing) throw new Error(`Bot "${botId}" was not found.`);
            if (alreadyPaused) return { botId, paused: true };
            const { botSessionRuntime } = await import("./bot-runtime/bot-session-main.js");
            const runtime = await botSessionRuntime();
            if (sig?.aborted) throw new Error("Bot pause was cancelled.");
            await runtime.pause(botId, "mac");
            return { botId, paused: true };
          },
          resumeBot: async (botId, sig) => {
            await assertAppChangeAllowed();
            const [{ botApplicationService }, paused] = await Promise.all([
              import("./bot-application-service-main.js"),
              isBotPaused(botId),
            ]);
            if (sig?.aborted) throw new Error("Bot resume was cancelled.");
            const existing = await botApplicationService.get(botId);
            if (!existing) throw new Error(`Bot "${botId}" was not found.`);
            if (!paused) return { botId, paused: false };
            const { botSessionRuntime } = await import("./bot-runtime/bot-session-main.js");
            const runtime = await botSessionRuntime();
            if (sig?.aborted) throw new Error("Bot resume was cancelled.");
            await runtime.unpause(botId);
            return { botId, paused: false };
          },
          getEligibleMcpServer: async (serverId) => {
            const [servers, { mcpServerOffersTools }] = await Promise.all([
              configStore.listMcpServers(),
              import("../../renderer/shared/mcp-exposure.js"),
            ]);
            const s = servers.find((entry) => entry.id === serverId);
            if (
              !s ||
              !s.enabled ||
              s.authProvider ||
              s.allowedWorkspaceIds?.length ||
              !mcpServerOffersTools(s)
            )
              return undefined;
            return {
              id: s.id,
              name: s.name,
              transport: s.transport,
              ...(s.url ? { url: s.url } : {}),
              ...(s.command ? { command: s.command } : {}),
              ...(s.args ? { args: s.args } : {}),
              ...(s.env ? { env: s.env } : {}),
              ...(s.headers ? { headers: s.headers } : {}),
            };
          },
        },
      });
      if (windowless) windowOnlyToolNames.add(botsTool.name);
      tools.push(botsTool);
    }
    // Wave 5.1 & 5.2: Skill, Hook & Custom Agent Proposals (host-only 1-click cards).
    if (!options.excludeToolNames?.has("aiden_propose_skill")) {
      const skillProposeTool = createAidenProposeSkillTool({
        chatId: params.chatId,
        workspaceId: workspace?.id,
        workspaceName: workspace?.name,
        hasWorkspaceFolder: Boolean(workspace?.folderPath && workspace.permission !== "none"),
        fileExists: (scope, name) => {
          const root =
            scope === "global"
              ? aidenConfigDir()
              : workspace?.folderPath && join(workspace.folderPath, ".aiden");
          return proposalFileExists(root, join("skills", name, "SKILL.md"));
        },
        createProposal: createProposalLazy,
        canPresent: canPresentProposal,
        present: presentProposal,
      });
      if (windowless) windowOnlyToolNames.add(skillProposeTool.name);
      tools.push(skillProposeTool);
    }
    if (!options.excludeToolNames?.has("aiden_propose_automation")) {
      const canProposeHooks =
        runsWorkspaceChatHooks({
          usageSource: options.usageSource,
          bot: botBound,
          assistant: assistantMode,
          harnessProvider: isAcpHarnessProvider(runtime.provider.id),
        }) &&
        !options.unattended &&
        !windowless;
      const automationProposeTool = createAidenProposeAutomationTool({
        chatId: params.chatId,
        workspaceId: workspace?.id,
        workspaceName: workspace?.name,
        hasWorkspaceFolder: Boolean(
          workspace?.folderPath && permission !== "none" && workspace.permission !== "none",
        ),
        canProposeHooks,
        createProposal: createProposalLazy,
        canPresent: canPresentProposal,
        present: presentProposal,
        port: {
          fileExists: (scope, relativePath) =>
            proposalFileExists(
              scope === "global" ? app.getPath("home") : workspace?.folderPath,
              relativePath,
            ),
          prepareHookProposal: async (input) => {
            const svc = getHookService();
            if (!svc) return { ok: false, reason: "Hook service is not initialized." };
            if (
              !workspace?.folderPath ||
              workspace.noWorkspace ||
              permission === "none" ||
              workspace.permission === "none"
            ) {
              return {
                ok: false,
                reason: "Workspace-scoped hooks require an active writable folder workspace.",
              };
            }
            const proposed = await svc.proposeHook({
              origin: "agent",
              scope: { kind: "workspace", workspaceRoot: workspace.folderPath },
              event: input.event,
              ...(input.matcher ? { matcher: input.matcher } : {}),
              ...(input.name ? { name: input.name } : {}),
              handler: {
                type: "command",
                command: input.command,
                timeout: input.timeoutSeconds,
                ...(input.failClosed !== undefined ? { failClosed: input.failClosed } : {}),
              },
            });
            if (!proposed.ok) return proposed;
            return {
              ok: true,
              proposalId: proposed.value.id,
              digest: proposed.value.digest,
              warnings: proposed.value.warnings,
              ...(proposed.value.scriptFiles ? { scriptFiles: proposed.value.scriptFiles } : {}),
              ...(proposed.value.scriptCoverage
                ? { scriptCoverage: proposed.value.scriptCoverage }
                : {}),
            };
          },
          getHookById: async (hookId) => {
            const svc = getHookService();
            if (!svc) return undefined;
            const scopes = hookScopesFor({
              workspaceRoot:
                workspace?.folderPath &&
                !workspace.noWorkspace &&
                permission !== "none" &&
                workspace.permission !== "none"
                  ? workspace.folderPath
                  : undefined,
              chatId: params.chatId,
            });
            const list = await svc.listHooks(scopes);
            const found = list.hooks.find((h) => h.id === hookId);
            if (!found || found.status === "unsupported") return undefined;
            return {
              id: found.id,
              ...(found.name ? { name: found.name } : {}),
              event: found.event,
              scope: found.scope.kind,
              ...(found.matcher ? { matcher: found.matcher } : {}),
              ...(found.handler.envAllow?.length ? { envAllow: [...found.handler.envAllow] } : {}),
              command: found.handler.command,
              digest: found.digest,
              enabled: found.status === "active",
              ...(found.scope.kind === "workspace" && workspace?.id
                ? { workspaceId: workspace.id }
                : {}),
            };
          },
        },
      });
      if (windowless) windowOnlyToolNames.add(automationProposeTool.name);
      tools.push(automationProposeTool);
    }
    // Wave 6.1 & 6.2: Voice/TTS controls & System Proposals (Spending, Shortcuts, Web Search, Updates).
    if (!options.excludeToolNames?.has("aiden_voice")) {
      const ttsOwner = (): import("./tts/service.js").TtsOwner => {
        const current = getOwner();
        if (current.kind === "remote" || current.id === 0 || current.isDestroyed()) {
          throw new Error("Voice controls require an active desktop window.");
        }
        return {
          documentId: current.documentId,
          isDestroyed: () => current.isDestroyed(),
          onInvalidated: (callback) => current.onInvalidated(callback),
        };
      };
      const assertVoiceControlAllowed = async () => {
        const [{ resolveAppControlPolicy }, settings] = await Promise.all([
          import("../../renderer/shared/app-controls.js"),
          configStore.getSettings(),
        ]);
        const policy = resolveAppControlPolicy(settings);
        if (policy === "disabled") {
          throw new Error(
            "App control is turned off in Settings. Ask the user to change voice settings directly.",
          );
        }
        if (policy !== "safe") {
          throw new Error(
            `App control policy is set to "Ask". Open ${settingsPathLabel("voice")} with aiden_open or let the user trigger read-aloud directly.`,
          );
        }
      };
      const voiceTool = createAidenVoiceTool({
        assertVoiceControlAllowed,
        assertAppControlEnabled: assertAppControlAllowed,
        allowDictationHistory: permission !== "none" && workspace?.permission !== "none",
        getStatus: async () => {
          const [{ ttsService }, settings] = await Promise.all([
            import("./tts/service-main.js"),
            configStore.getSettings(),
          ]);
          const [status, starters] = await Promise.all([
            ttsService.status(ttsOwner()),
            ttsService.listStarterVoices(),
          ]);
          return {
            tts: {
              enabled: status.settings.enabled,
              model: status.settings.model,
              voiceId: status.settings.selectedVoice?.localVoiceId ?? null,
              deliveryPreset: status.settings.delivery.preset,
              credentialReady: status.credentialReady,
              synthesisReady: status.synthesisReady,
              starterVoices: starters.map((v) => ({
                id: v.providerVoiceId,
                label: v.name,
              })),
            },
            dictation: {
              enabled: settings.dictationEnabled === true,
              cleanup: settings.dictationCleanup !== false,
              sounds: settings.dictationSounds !== false,
              silenceStop: settings.dictationSilenceStop !== false,
              aidenLiveEnabled: settings.aidenLiveEnabled !== false,
            },
          };
        },
        speakLatest: async (messageId, toolSignal) => {
          const { ttsService } = await import("./tts/service-main.js");
          const status = await ttsService.status(ttsOwner());
          if (toolSignal?.aborted) throw new Error("Voice action was cancelled.");
          if (!status.settings.enabled) {
            throw new Error(`Text-to-Speech is turned off in ${settingsPathLabel("tts")}.`);
          }
          if (!status.credentialReady) {
            throw new Error(
              `Text-to-Speech needs a Google API key in ${settingsPathLabel("tts")}.`,
            );
          }
          // Queue renderer playback for immediately after this turn settles so
          // `isChatBusy` is false and the renderer's ReadAloudController plays audible audio.
          pendingReadAloud.requested = true;
          pendingReadAloud.messageId = messageId;
          return {
            queued: true,
            message:
              "Queued read-aloud playback. The Aiden window will speak this response aloud as soon as the reply finishes.",
          };
        },
        previewVoice: async (toolSignal) => {
          const { ttsService } = await import("./tts/service-main.js");
          const current = getOwner();
          if (current.kind === "remote" || current.id === 0 || current.isDestroyed()) {
            throw new Error("Voice preview requires an active desktop window.");
          }
          const status = await ttsService.status(ttsOwner());
          if (toolSignal?.aborted) throw new Error("Voice action was cancelled.");
          if (!status.settings.enabled) {
            throw new Error(`Text-to-Speech is turned off in ${settingsPathLabel("tts")}.`);
          }
          if (!status.credentialReady) {
            throw new Error(
              `Text-to-Speech needs a Google API key in ${settingsPathLabel("tts")}.`,
            );
          }
          current.send("tts:event", { kind: "trigger", action: "preview" });
          return {
            triggered: true,
            message: "Started voice preview playback in the active Aiden window.",
          };
        },
        stopSpeaking: async () => {
          const { ttsService } = await import("./tts/service-main.js");
          ttsService.stop(ttsOwner());
          pendingReadAloud.requested = false;
          pendingReadAloud.messageId = undefined;
          return { stopped: true };
        },
        updateTtsPrefs: async (patch) => {
          const { ttsService } = await import("./tts/service-main.js");
          const currentOwner = ttsOwner();
          const status = await ttsService.status(currentOwner);
          const ttsPatch: Record<string, unknown> = {};
          if (patch.enabled === false) ttsPatch.enabled = false;
          if (patch.model !== undefined) ttsPatch.model = patch.model;
          if (patch.voiceId !== undefined) {
            if (patch.voiceId === null) {
              ttsPatch.selectedVoice = null;
            } else {
              const starters = await ttsService.listStarterVoices();
              const matched = starters.find(
                (v) =>
                  v.providerVoiceId.toLowerCase() === patch.voiceId!.toLowerCase() ||
                  v.name.toLowerCase() === patch.voiceId!.toLowerCase(),
              );
              if (!matched) {
                throw new Error(
                  `Unknown TTS voice "${patch.voiceId}". Available voices: ${starters.map((v) => v.name).join(", ")}.`,
                );
              }
              ttsPatch.selectedVoice = {
                kind: "prebuilt",
                localVoiceId: matched.providerVoiceId,
              };
            }
          }
          if (patch.deliveryPreset !== undefined || patch.deliveryNote !== undefined) {
            ttsPatch.delivery = {
              preset: patch.deliveryPreset ?? status.settings.delivery.preset,
              note: patch.deliveryNote ?? status.settings.delivery.note,
            };
          }
          if (patch.inlineCode !== undefined || patch.fencedCode !== undefined) {
            ttsPatch.reading = {
              inlineCode: patch.inlineCode ?? status.settings.reading.inlineCode,
              fencedCode: patch.fencedCode ?? status.settings.reading.fencedCode,
            };
          }
          const updated = await ttsService.updateSettings(
            currentOwner,
            status.settingsRevision,
            ttsPatch,
          );
          return {
            updated: true,
            settings: {
              enabled: updated.settings.enabled,
              model: updated.settings.model,
              voiceId: updated.settings.selectedVoice?.localVoiceId ?? null,
              deliveryPreset: updated.settings.delivery.preset,
              credentialReady: status.credentialReady,
              synthesisReady: updated.settings.enabled && status.credentialReady,
            },
          };
        },
        updateDictationPrefs: async (patch) => {
          const isStillCurrent = () => !signal.aborted && !getOwner().isDestroyed();
          const [next, { applySettingsEffects }] = await Promise.all([
            configStore.setSettings(patch, isStillCurrent),
            import("./settings-application-effects.js"),
          ]);
          await applySettingsEffects(next, patch);
          return {
            updated: true,
            dictation: {
              enabled: next.dictationEnabled === true,
              cleanup: next.dictationCleanup !== false,
              sounds: next.dictationSounds !== false,
              silenceStop: next.dictationSilenceStop !== false,
              aidenLiveEnabled: next.aidenLiveEnabled !== false,
            },
          };
        },
        searchDictationHistory: async (query, limit, toolSignal) => {
          const { dictationHistory } = await import("./dictation-history.js");
          const items = await dictationHistory().list();
          if (toolSignal?.aborted) throw new Error("Voice action was cancelled.");
          const needle = query?.toLowerCase();
          const matched: Array<{
            id: string;
            createdAt: number;
            text: string;
            provider: string;
            durationSeconds: number;
            starred?: boolean;
          }> = [];
          for (const item of items) {
            if (matched.length >= limit) break;
            if (item.status === "failed" && !item.text) continue;
            if (needle && !item.text.toLowerCase().includes(needle)) continue;
            matched.push({
              id: item.id,
              createdAt: item.createdAt,
              text: item.text,
              provider: item.provider,
              durationSeconds: item.durationSeconds,
              ...(item.starred ? { starred: true } : {}),
            });
          }
          return matched;
        },
      });
      if (windowless) windowOnlyToolNames.add(voiceTool.name);
      tools.push(voiceTool);
    }
    if (!options.excludeToolNames?.has("aiden_system_proposals")) {
      const systemProposalsTool = createAidenSystemProposalsTool({
        chatId: params.chatId,
        workspaceId: workspace?.id,
        createProposal: createProposalLazy,
        canPresent: canPresentProposal,
        present: presentProposal,
        port: {
          getSpendingLimits: async () => (await configStore.getSettings()).spendingLimits ?? {},
          getStatus: async () => {
            const [settings, { shortcutSnapshot }, { appUpdateService, supportsAppUpdates }] =
              await Promise.all([
                configStore.getSettings(),
                import("./shortcut.js"),
                import("./app-updater.js"),
              ]);
            const snap = shortcutSnapshot(settings);
            const upd = appUpdateService.snapshot();
            const ws = settings.webSearch;
            return {
              spendingLimits: settings.spendingLimits ?? {},
              globalShortcuts: snap.global.map((g) => ({
                commandId: g.commandId,
                title: COMMAND_BY_ID.get(g.commandId)?.title ?? g.commandId,
                binding: g.binding,
                state: g.state,
              })),
              webSearch: {
                enabled: ws?.enabled ?? false,
                mode: ws?.selection.mode ?? "automatic",
                ...(ws?.selection.mode === "fixed"
                  ? { selectedProvider: ws.selection.providerId }
                  : {}),
                activeRouteProviders:
                  ws?.selection.mode === "fixed"
                    ? [ws.selection.providerId]
                    : (ws?.selection.route.map((entry) => entry.providerId) ?? []),
                configuredProviders: Object.keys(ws?.providerConfig ?? {}),
              },
              appUpdate: {
                supported: supportsAppUpdates(),
                status: upd.status,
                ...("version" in upd && typeof upd.version === "string"
                  ? { version: upd.version }
                  : {}),
                currentVersion: app.getVersion(),
              },
            };
          },
          previewShortcutMutation: async (mutation) => {
            const settings = await configStore.getSettings();
            const prevEff = effectiveBindings(settings.keybindings, settings);
            const nextOverrides = applyKeybindingMutation(settings.keybindings, mutation, settings);
            const nextEff = effectiveBindings(nextOverrides, settings);
            const displacedCommands: string[] = [];
            for (const [id, prevVal] of Object.entries(prevEff)) {
              if (id === mutation.commandId) continue;
              if (prevVal && !nextEff[id as keyof typeof nextEff]) {
                displacedCommands.push(
                  COMMAND_BY_ID.get(id as import("../../renderer/shared/keybindings.js").CommandId)
                    ?.title ?? id,
                );
              }
            }
            const def = COMMAND_BY_ID.get(mutation.commandId);
            return {
              normalizedBinding: nextEff[mutation.commandId] ?? null,
              commandTitle: def?.title ?? mutation.commandId,
              isGlobal: def?.global === true,
              ...(displacedCommands.length > 0 ? { displacedCommands } : {}),
            };
          },
          getWebSearchProviderState: async (providerId) => {
            const [
              wsSettings,
              { webSearchCredentials },
              { webSearchProviderVisible, webSearchRollout },
              { webSearchAdapterAvailable },
            ] = await Promise.all([
              configStore.getWebSearchSettings(),
              import("./web-search-credentials.js"),
              import("./web-search-rollout.js"),
              import("./web-search-provider-registry.js"),
            ]);
            const visible = webSearchProviderVisible(providerId, webSearchRollout);
            const adapterAvailable = webSearchAdapterAvailable(providerId);
            const cfg = wsSettings.providerConfig[providerId];
            let hasCredential = false;
            try {
              hasCredential = await webSearchCredentials.has(
                webSearchCredentials.reference(providerId, cfg),
              );
            } catch {
              hasCredential = false;
            }
            return {
              visible,
              adapterAvailable,
              hasCredential,
              ...(typeof cfg?.endpoint === "string" ? { currentEndpoint: cfg.endpoint } : {}),
            };
          },
          checkAppUpdate: async (triggerCheck, toolSignal) => {
            const { appUpdateInstallNeedsPassword, appUpdateService, supportsAppUpdates } =
              await import("./app-updater.js");
            const supported = supportsAppUpdates();
            if (triggerCheck && supported) {
              await assertAppControlAllowed();
              if (toolSignal?.aborted) throw new Error("Update check was cancelled.");
              const checkPromise = appUpdateService.checkNow(false);
              if (toolSignal) {
                let onAbort: (() => void) | undefined;
                try {
                  await Promise.race([
                    checkPromise,
                    new Promise<never>((_resolve, reject) => {
                      onAbort = () => reject(new Error("Update check was cancelled."));
                      toolSignal.addEventListener("abort", onAbort, { once: true });
                    }),
                  ]);
                } finally {
                  if (onAbort) toolSignal.removeEventListener("abort", onAbort);
                }
              } else {
                await checkPromise;
              }
            }
            const upd = appUpdateService.snapshot();
            return {
              supported,
              status: upd.status,
              ...("version" in upd && typeof upd.version === "string"
                ? { version: upd.version }
                : {}),
              currentVersion: app.getVersion(),
              canInstallNow: appUpdateService.canInstallDownloadedUpdate(),
              needsPassword: appUpdateInstallNeedsPassword(),
            };
          },
        },
      });
      if (windowless) windowOnlyToolNames.add(systemProposalsTool.name);
      tools.push(systemProposalsTool);
    }
    if (!options.excludeToolNames?.has(AIDEN_REPORT_PROBLEM_TOOL_NAME)) {
      const reportProblemTool = createAidenReportProblemTool({
        mode: "proposal",
        chatId: params.chatId,
        workspaceId: workspace?.id,
        context: {
          appVersion: app.getVersion(),
          buildMode: isPackagedRuntime() ? "production" : "development",
          surface: assistantMode ? "desktop-assistant" : "desktop-chat",
          homeDir: homedir(),
          ...(workspace?.folderPath ? { workspacePath: workspace.folderPath } : {}),
          ...(params.providerId ? { providerId: params.providerId } : {}),
          ...(params.model ? { modelId: params.model } : {}),
          isTainted: () => leadRunTaint.tainted(),
          readRecentDiagnostics: async (toolSignal) => {
            if (toolSignal?.aborted) return [];
            try {
              const [
                { open },
                { diagnosticJournalPath },
                { exportableDiagnosticFields },
                { isRecord },
              ] = await Promise.all([
                import("node:fs/promises"),
                import("./diagnostic-journal.js"),
                import("./diagnostics-contract.js"),
                import("../shared/guards.js"),
              ]);
              const journalPath = diagnosticJournalPath();
              if (!journalPath || toolSignal?.aborted) return [];
              const handle = await open(journalPath, "r");
              let text = "";
              try {
                const stats = await handle.stat();
                const maxReadBytes = 64 * 1024;
                const readBytes = Math.min(stats.size, maxReadBytes);
                if (readBytes <= 0) return [];
                const buffer = Buffer.alloc(readBytes);
                const start = Math.max(0, stats.size - readBytes);
                const { bytesRead } = await handle.read(buffer, 0, readBytes, start);
                text = buffer.toString("utf8", 0, bytesRead);
                if (start > 0) {
                  const firstNewline = text.indexOf("\n");
                  text = firstNewline >= 0 ? text.slice(firstNewline + 1) : "";
                }
              } finally {
                await handle.close();
              }
              const entries: import("./report-problem-core.js").ProblemReportDiagnosticEntry[] = [];
              for (const line of text.split(/\r?\n/u)) {
                if (!line.trim()) continue;
                let parsed: unknown;
                try {
                  parsed = JSON.parse(line);
                } catch {
                  continue;
                }
                if (!isRecord(parsed)) continue;
                const level = typeof parsed.level === "string" ? parsed.level : "";
                if (level !== "warn" && level !== "error" && level !== "fatal") continue;
                const at = typeof parsed.at === "string" ? parsed.at : "";
                const area = typeof parsed.area === "string" ? parsed.area : "";
                const event = typeof parsed.event === "string" ? parsed.event : "";
                if (!at || !area || !event) continue;
                const rawFields = isRecord(parsed.fields)
                  ? (parsed.fields as import("./diagnostics-contract.js").DiagnosticSafeFields)
                  : undefined;
                const safeFields = exportableDiagnosticFields(rawFields);
                entries.push({
                  at,
                  level,
                  area,
                  event,
                  ...(typeof parsed.outcome === "string" ? { outcome: parsed.outcome } : {}),
                  ...(typeof parsed.code === "string" ? { code: parsed.code } : {}),
                  ...(safeFields ? { fields: safeFields } : {}),
                });
              }
              return entries.slice(-8);
            } catch {
              return [];
            }
          },
        },
        checkGitHubAuth: async () => {
          const [{ checkAidenGitHubIssueAuth }, { GitHubCredentialSource }] = await Promise.all([
            import("./report-problem-submit.js"),
            import("./github/github-credentials.js"),
          ]);
          return checkAidenGitHubIssueAuth(new GitHubCredentialSource());
        },
        hasLocalAidenWorkspace: async (toolSignal) => {
          const { findLocalAidenWorkspaceMain } =
            await import("./problem-report-fix-workspace-main.js");
          return Boolean(await findLocalAidenWorkspaceMain(toolSignal));
        },
        createProposal: createProposalLazy,
        canPresent: canPresentProposal,
        present: presentProposal,
      });
      if (windowless) windowOnlyToolNames.add(reportProblemTool.name);
      tools.push(reportProblemTool);
    }
    // Wave 3.3: Native workspace-scoped Git & GitHub Pull Request tools (`aiden_git`, `pull_request`).
    if (workspace?.folderPath && permission !== "none" && workspace.permission !== "none") {
      const folderPath = workspace.folderPath;
      const canMutateGit = permission !== "read-only";
      if (!options.excludeToolNames?.has("aiden_git")) {
        tools.push(
          createAidenGitTool({
            canMutate: canMutateGit,
            port: {
              status: async (sig) => {
                const { gitReview, gitPushCapability } = await import("./git.js");
                const [review, pushCap] = await Promise.all([
                  gitReview(folderPath, sig),
                  gitPushCapability(folderPath, sig).catch(() => undefined),
                ]);
                if (!review.isRepo) throw new Error("This workspace is not a Git repository.");
                const staged: Array<{ path: string; status: string }> = [];
                const unstaged: Array<{ path: string; status: string }> = [];
                const untracked: string[] = [];
                for (const f of review.files) {
                  if (f.staged) staged.push({ path: f.path, status: f.status });
                  if (f.status === "untracked") untracked.push(f.path);
                  else if (f.unstaged) unstaged.push({ path: f.path, status: f.status });
                }
                return {
                  branch: review.branch ?? "HEAD",
                  ...(pushCap?.upstream ? { upstream: pushCap.upstream } : {}),
                  ahead: pushCap?.ahead ?? 0,
                  behind: pushCap?.behind ?? 0,
                  staged,
                  unstaged,
                  untracked,
                };
              },
              diff: async ({ path: filePath }, sig) => {
                const { gitReview, gitDiff } = await import("./git.js");
                const review = await gitReview(folderPath, sig);
                const snapshot = review.commit.snapshot;
                if (!snapshot) throw new Error("Could not read a git snapshot for diff.");
                const res = await gitDiff(
                  folderPath,
                  { expectedSnapshot: snapshot, path: filePath },
                  sig,
                );
                return {
                  path: res.path,
                  diff: res.patch,
                  truncated: res.truncated,
                };
              },
              branches: async (sig) => {
                const { gitLocalBranchNames } = await import("./git.js");
                return gitLocalBranchNames(folderPath, sig);
              },
              compare: async (targetRef, sig) => {
                const { gitCompare, gitLocalBranchNames } = await import("./git.js");
                let normalizedRef = targetRef;
                if (
                  !normalizedRef.startsWith("refs/heads/") &&
                  !normalizedRef.startsWith("refs/remotes/")
                ) {
                  const locals = await gitLocalBranchNames(folderPath, sig).catch(
                    (): string[] => [],
                  );
                  normalizedRef = locals.includes(targetRef)
                    ? `refs/heads/${targetRef}`
                    : targetRef.includes("/")
                      ? `refs/remotes/${targetRef}`
                      : `refs/heads/${targetRef}`;
                }
                const res = await gitCompare(folderPath, normalizedRef, sig);
                return {
                  baseRef: res.targetLabel || res.targetRef,
                  ahead: res.ahead ?? 0,
                  behind: res.behind ?? 0,
                  files: (res.files ?? []).map((f) => ({ path: f.path, status: f.status })),
                };
              },
              createBranch: async (name, sig) => {
                const { gitCreateBranch } = await import("./git.js");
                await gitCreateBranch(folderPath, name, sig);
                return { branch: name };
              },
              checkout: async (name, sig) => {
                const { gitCheckout } = await import("./git.js");
                await gitCheckout(folderPath, name, sig);
                return { branch: name };
              },
              commit: async ({ message, stageAll, toolCallId }, sig) => {
                const { gitReview, gitCommit } = await import("./git.js");
                const pinned = toolCallId ? pinnedGitApprovals.get(toolCallId) : undefined;
                if (toolCallId) pinnedGitApprovals.delete(toolCallId);
                let expectedSnapshot: string;
                if (pinned?.action === "commit") {
                  expectedSnapshot = pinned.expectedSnapshot;
                } else {
                  const review = await gitReview(folderPath, sig);
                  if (!review.commit.allowed || !review.commit.snapshot) {
                    throw new Error(review.commit.reason ?? "Repository is not ready to commit.");
                  }
                  expectedSnapshot = review.commit.snapshot;
                }
                const res = await gitCommit(
                  folderPath,
                  {
                    expectedSnapshot,
                    message,
                    mode: stageAll ? "all" : "staged",
                  },
                  sig,
                );
                return {
                  commitSha: res.commit,
                  summary: `Committed ${res.commit.slice(0, 8)} on ${res.branch}: ${res.subject}`,
                };
              },
              push: async ({ setUpstream, toolCallId }, sig) => {
                const { gitPushCapability, gitPush } = await import("./git.js");
                const pinned = toolCallId ? pinnedGitApprovals.get(toolCallId) : undefined;
                if (toolCallId) pinnedGitApprovals.delete(toolCallId);
                let expectedBranch: string;
                let expectedHead: string;
                let remote: string;
                let destinationBranch: string;
                let expectedRemoteIdentity: string;
                if (pinned?.action === "push") {
                  expectedBranch = pinned.branch;
                  expectedHead = pinned.expectedHead;
                  remote = pinned.remote;
                  destinationBranch = pinned.destinationBranch;
                  expectedRemoteIdentity = pinned.expectedRemoteIdentity;
                } else {
                  const cap = await gitPushCapability(folderPath, sig);
                  if (
                    !cap.allowed ||
                    !cap.branch ||
                    !cap.expectedHead ||
                    !cap.suggestedRemote ||
                    !cap.destinationBranch
                  ) {
                    throw new Error(cap.reason ?? "Repository is not ready to push.");
                  }
                  const remoteId = cap.remoteIdentities[cap.suggestedRemote];
                  if (!remoteId) throw new Error("Remote identity could not be verified.");
                  expectedBranch = cap.branch;
                  expectedHead = cap.expectedHead;
                  remote = cap.suggestedRemote;
                  destinationBranch = cap.destinationBranch;
                  expectedRemoteIdentity = remoteId;
                }
                const res = await gitPush(
                  folderPath,
                  {
                    destinationBranch,
                    expectedBranch,
                    expectedHead,
                    expectedRemoteIdentity,
                    remote,
                    setUpstream: setUpstream === true,
                  },
                  sig,
                );
                return {
                  pushed: true,
                  summary: `Pushed ${res.branch} to ${remote}/${destinationBranch}.`,
                };
              },
            },
          }),
        );
      }
      if (!options.excludeToolNames?.has("pull_request")) {
        let prPortPromise:
          | Promise<import("./github/pull-request-tool.js").PullRequestToolPort>
          | undefined;
        const loadPort = () =>
          (prPortPromise ??= import("./github/pull-request-port-main.js").then((m) =>
            m.createWorkspacePullRequestPort(folderPath),
          ));
        tools.push(
          createPullRequestTool({
            canMutate: canMutateGit,
            unattended: Boolean(options.unattended),
            port: {
              readCurrent: async (sig) => (await loadPort()).readCurrent(sig),
              readChecks: async (sig) => {
                const port = await loadPort();
                return port.readChecks
                  ? port.readChecks(sig)
                  : port.readCurrent(sig).then((pr) => ({
                      number: pr.number,
                      headSha: pr.headSha,
                      checksState: pr.checksState,
                      checks: pr.checks,
                    }));
              },
              readJobLogs: async (jobId, sig) => (await loadPort()).readJobLogs(jobId, sig),
              rerunFailedJobs: async (runId, sig) => (await loadPort()).rerunFailedJobs(runId, sig),
              createPullRequest: async (input, sig) =>
                (await loadPort()).createPullRequest(input, sig),
              replyToThread: async (input, sig) => (await loadPort()).replyToThread(input, sig),
              resolveThread: async (input, sig) => (await loadPort()).resolveThread(input, sig),
              mergePullRequest: async (input, sig) =>
                (await loadPort()).mergePullRequest(input, sig),
            },
          }),
        );
      }
    }
  }
  /**
   * Announces a canvas change this reply made, named by the reply, so an open
   * canvas undoes all of one reply's canvas changes as one step.
   */
  const aidenCanvasTurn = randomUUID();
  const announceCanvasChange = (update: DesignCanvasUpdated) =>
    ipcMain.broadcast(DESIGN_CANVAS_UPDATED_CHANNEL, {
      ...update,
      aidenTurn: aidenCanvasTurn,
    } satisfies DesignCanvasUpdated);
  /** Set while this turn may use the canvas: puts its committed visuals there. */
  let placeCanvasArtifacts: ((artifacts: readonly CanvasArtifact[]) => Promise<void>) | undefined;
  /**
   * Canvas tools held back until the person enters design mode mid-reply,
   * from Aiden's card or with the toggle themselves.
   */
  let heldCanvasTools: AgentTool[] = [];
  /** Design mode was on when the turn started, so the canvas status note applies from the first step. */
  let canvasStatusOffered = false;
  let enteredDesignModeThisTurn = false;
  // Held canvas tools exist whenever this turn could use the canvas, even when
  // Aiden may not offer the design_mode card, since the person can switch
  // design mode on themselves.
  const designModeOn = async () => (await chatStore.getMeta(params.chatId))?.designMode === true;
  /** Live apps and DESIGN.md support (spec §6.9), on by default unless AIDEN_DESIGN_LIVE=0; 2b reuses this read. */
  const designLive = designLiveEnabled();
  // DESIGN.md (S33) when live apps are enabled and this turn doesn't exclude design_system.
  const designMdOn = designMdLive(designLive, options.excludeToolNames);
  /** 3b (S86): this turn offers design_app, so the design-mode section teaches the live app. */
  let liveAppsOn = false;
  /** 3d (S114), Phase 7 (S381): live when design_app is offered, else limited. */
  const designPromptMode = (): DesignPromptMode => (liveAppsOn ? "live" : "limited");
  // When live apps are enabled, the note carries the DESIGN.md sentence, and its
  // draft offer only where this chat could write the file; Aiden writes it
  // only once the person says yes in chat. (3d, S114: v1's tokens offer is gone.)
  const designSystemOfferable = designOfferable({
    bot: botContext !== undefined,
    assistantMode: Boolean(assistantMode),
    windowless,
    permission,
    writeFileExcluded: options.excludeToolNames?.has("write_file") ?? false,
  });
  /** This turn's DESIGN.md glue, when live apps are enabled and the canvas tools are built. */
  let designMdTurn: DesignMdTurn | undefined;
  if (folderPath && (designCanvasOffered || designModeToolOffered || canvasHoldable)) {
    const canvasRoot = folderPath;
    // Turning design mode off, deleting the chat or moving its workspace mid-turn ends the canvas tools.
    const canvasStillAvailable = async () => {
      if (signal.aborted) return false;
      const current = workspace ? await configStore.getWorkspace(workspace.id) : undefined;
      return (
        (await designModeOn()) &&
        current?.folderPath === canvasRoot &&
        current.permission !== "none"
      );
    };
    const mdTurnDeps = designMdTurnDeps({
      live: designMdOn,
      workspaceRoot: canvasRoot,
      offerable: designSystemOfferable,
      askOffered,
      stillAvailable: canvasStillAvailable,
      services: {
        reader: designMdReader,
        offers: designMdOffers,
        appRoots: designAppRoots,
        report: reportAnalyticsEvent,
        log: (message, error) => logger.warn("design", message, error),
        // 5b (S240): a draft also reads the running app's root variables, by a token-only probe of its own
        // dev server under design_inspect's slot; live apps enabled and attended desktop workspace chats only.
        ...(designLive && followThroughAvailable && workspace && !windowless
          ? {
              liveTokens: (appRoot: string, liveSignal?: AbortSignal) =>
                readAppTokensForDraft(
                  {
                    servers: {
                      apps: designAppServers,
                      clearSettled: async (origin) => {
                        await installedAppNetwork()?.clearSettled(origin);
                      },
                    },
                    registry: () => installedAppNetwork()?.registry ?? null,
                  },
                  { workspaceId: workspace.id, appRoot, signal: liveSignal ?? signal },
                ),
            }
          : {}),
        // 5b (S241): the first written draft lands as a Styles frame on the turn's page at the
        // turn's normal end, with the written-page guards; attended desktop workspace turns only.
        ...(workspace &&
        designStylesPlaceable({
          designLive,
          workspace: true,
          bot: botContext !== undefined,
          assistantMode: Boolean(assistantMode),
          windowless,
          canvasHoldable: designCanvasToolsAllowed({ ...designTurn, designMode: true }),
          placeFrameExcluded: options.excludeToolNames?.has("canvas_place_frame") ?? false,
        })
          ? {
              placeStyles: async (appRoot: string) => {
                const outcome = await placeDraftedStylesFrame({
                  chatId: params.chatId,
                  // The turn's workspace: a chat that moved since places nothing.
                  workspaceId: workspace.id,
                  appRoot,
                  store: designCanvasStore,
                  pages: designPages,
                  apps: designAppServers,
                  // The written-page check: design mode still on, the same folder, access kept.
                  shouldSave: async () => {
                    if ((await chatStore.getMeta(params.chatId))?.designMode !== true) return false;
                    const current = await configStore.getWorkspace(workspace.id);
                    return current?.folderPath === canvasRoot && current.permission !== "none";
                  },
                  pendingEntry: designPendingEntry,
                  isLive: designLiveChats,
                  broadcast: announceCanvasChange,
                  focus: focusDesignCanvas,
                  newId: randomUUID,
                });
                if ("skipped" in outcome && outcome.skipped === "full") {
                  logger.warn(
                    "design",
                    "The canvas page is full, so the drafted DESIGN.md's Styles frame wasn't placed.",
                  );
                }
              },
            }
          : {}),
      },
    });
    const mdTurn = mdTurnDeps ? createDesignMdTurn(mdTurnDeps) : undefined;
    designMdTurn = mdTurn;
    const canvasTools = [
      ...createDesignCanvasTools({
        chatId: params.chatId,
        workspaceRoot: canvasRoot,
        store: designCanvasStore,
        broadcast: announceCanvasChange,
        pages: designPages,
        isLive: designLiveChats,
        pendingEntry: designPendingEntry,
        focus: focusDesignCanvas,
        snapshot: async (toolSignal) =>
          supportsImages
            ? designCanvasSnapshots.request({
                chatId: params.chatId,
                owner: getOwner(),
                signal: toolSignal ?? signal,
              })
            : null,
        seesImages: supportsImages,
        ...(params.designView ? { viewState: params.designView } : {}),
        // Drawn offline in a hidden window, through the same scheme and grant the canvas uses.
        inspect: (frame, inspectOptions, toolSignal) =>
          inspectDesignPage({
            workspaceRoot: canvasRoot,
            frame,
            pageUrl: (relativePath) =>
              designUrl(designGrants.issue(params.chatId, canvasRoot), relativePath),
            render: inspectDesignFrame,
            picture: inspectOptions.picture ? { top: inspectOptions.top } : null,
            seesImages: supportsImages,
            signal: toolSignal ?? signal,
          }),
        stillAvailable: canvasStillAvailable,
        ...(mdTurn
          ? {
              designMdLine: (toolSignal?: AbortSignal) =>
                mdTurn.canvasReadLine(toolSignal ?? signal),
            }
          : {}),
        // Live app frames (design mode v2 Phase 3a, D17): kind app, read from the workspace's app servers.
        ...(designLive
          ? {
              designLive: true,
              apps: { snapshot: (workspaceId: string) => designAppServers.snapshot(workspaceId) },
              boards: {
                snapshot: (workspaceId: string) => designBoardServers.snapshot(workspaceId),
              },
              discoverComponents: (appRoot?: string) =>
                discoverWorkspaceComponents(canvasRoot, appRoot),
              // 3b (S85): what each live frame's guard blocked, summed over its mounts.
              blockedFor: (frameId: string) =>
                installedAppNetwork()?.registry.blockedForFrame(frameId) ?? 0,
              // 4b (S162): each live frame's page or load error.
              frameErrors: designAppFrameErrors,
              // 3b (S88, call site 1): Aiden's own app frames, once saved.
              onAppFrameAdded: (viewportWidth: number) =>
                reportAnalyticsEvent("design_app_frame_added", {
                  source: "aiden",
                  device_bucket: deviceBucket(viewportWidth),
                }),
            }
          : {}),
        // 4a (S126, S147): design_inspect, wherever design_app is offered. A fresh hidden load on the default
        // session as an export window; the queue is per workspace across chats, so it lives in app-inspect.ts.
        ...(designLive && followThroughAvailable && workspace
          ? {
              inspectApp: (input) =>
                runDesignInspect(
                  { ...input, workspaceRoot: canvasRoot, signal: input.signal ?? signal },
                  {
                    servers: {
                      apps: designAppServers,
                      boards: designBoardServers,
                      clearSettled: async (origin) => {
                        await installedAppNetwork()?.clearSettled(origin);
                      },
                    },
                    registry: () => installedAppNetwork()?.registry ?? null,
                    // 5a (S265): the app root's DESIGN.md tokens, through the same pinned reader, with no event.
                    designMdTokens: async (root, appRoot, readSignal) => {
                      const config = await readCanvasConfig(root);
                      const state = await designMdReader.read(
                        root,
                        await locateDesignMd(root, appRoot, config),
                        {
                          report: false,
                          ...(readSignal ? { signal: readSignal } : {}),
                        },
                      );
                      return state.status === "ok" ? state.tokens : undefined;
                    },
                  },
                ),
            }
          : {}),
      }),
      // The design_system tool joins the canvas tools, so it is declared, held and refused with them.
      ...(mdTurn ? [mdTurn.tool] : []),
      // design_app (2b) does too: the workspace's dev server, where background jobs run.
      ...(designLive && followThroughAvailable && workspace
        ? [
            createDesignAppTool({
              workspaceId: workspace.id,
              chatId: params.chatId,
              permission,
              owner: () => getOwner(),
              stillAvailable: async () => designLiveEnabled() && (await canvasStillAvailable()),
              servers: designAppServers,
              boards: designBoardServers,
              discoverComponents: (appRoot?: string) =>
                discoverWorkspaceComponents(canvasRoot, appRoot),
              // 3d (S113): the design app's `/` goes on the turn's page.
              scaffoldPage: () => ({ pages: designPages }),
              onScaffolded: () => resetWrittenRoutes?.(),
            }),
          ]
        : []),
    ].filter((tool) => !options.excludeToolNames?.has(tool.name));
    liveAppsOn = canvasTools.some((tool) => tool.name === "design_app");
    if (canvasTools.length > 0 && !windowless) {
      placeCanvasArtifacts = async (artifacts) => {
        if (!(await designModeOn())) return;
        await placeArtifactsOnCanvas({
          chatId: params.chatId,
          artifacts,
          store: designCanvasStore,
          pages: designPages,
          broadcast: announceCanvasChange,
          newId: randomUUID,
          pendingEntry: designPendingEntry,
          isLive: designLiveChats,
        });
      };
    }
    const designModeTool = designModeToolOffered
      ? [
          createDesignModeTool({
            isOn: designModeOn,
            canvasToolNames: canvasTools.map((tool) => tool.name),
            requestEnter: async (reason, toolSignal) => {
              const answer = await designModeConsent.request({
                chatId: params.chatId,
                reason,
                owner: getOwner(),
                signal: toolSignal ?? signal,
              });
              if (answer === "entered") enteredDesignModeThisTurn = true;
              return answer;
            },
            // The person's switch-off steps, and the chat's DESIGN.md watches (5b, S238).
            exit: () => designModeExit(params.chatId),
          }),
        ]
      : [];
    if (windowless) {
      for (const { name } of [...canvasTools, ...designModeTool]) windowOnlyToolNames.add(name);
    }
    if (designCanvasOffered && canvasTools.length > 0) {
      canvasStatusOffered = true;
      generationExtensions.push({
        id: "aiden.design-canvas",
        systemPrompt: designModePromptSection(designMdOn, designPromptMode()),
        tools: [...canvasTools, ...designModeTool],
      });
    } else {
      heldCanvasTools = canvasTools;
      if (designModeTool.length > 0)
        generationExtensions.push({ id: "aiden.design-mode", tools: designModeTool });
    }
  }
  /**
   * 3b (S83), live app frames on: a written file that is one of the workspace's
   * app routes lands as an `app` frame, at most 12 a turn. Never inspected.
   */
  let placeWrittenRoute: ((relativePath: string) => void) | undefined;
  /** 6a (S399): a written `*.canvas.{tsx,jsx}` file lands its newly exported cards on this chat's page (cap 12/turn). */
  let placeWrittenComponent: ((relativePath: string) => void) | undefined;
  /** 3d: forgets the turn's route read after design_app scaffold wrote a design app. */
  let resetWrittenRoutes: (() => void) | undefined;
  /** Inspects written design/ HTML pages that a manually placed file frame shows (`withDesignInspectNote`). */
  let writtenPageInspector: WrittenPageInspector | undefined;
  /**
   * 3d (S114), Phase 7 (S382): design/ pages don't land by themselves, but a
   * written one a manually placed file frame shows is still checked in both flag states.
   */
  let inspectWrittenPage: ((relativePath: string) => void) | undefined;
  if (
    folderPath &&
    !windowless &&
    !options.excludeToolNames?.has("canvas_place_frame") &&
    designCanvasToolsAllowed({ ...designTurn, designMode: true })
  ) {
    const pageRoot = folderPath;
    let pagesPlaced: Promise<void> = Promise.resolve();
    const canSaveWrittenPage = async () => {
      if ((await chatStore.getMeta(params.chatId))?.designMode !== true) return false;
      const current = workspace ? await configStore.getWorkspace(workspace.id) : undefined;
      return current?.folderPath === pageRoot && current.permission !== "none";
    };
    const inspector = createWrittenPageInspector({
      // The frame showing the page on the page the person is looking at, drawn
      // as text only: the report is short and costs no picture.
      inspect: async (relativePath) => {
        if (signal.aborted || !(await canSaveWrittenPage())) return null;
        const { doc, workspaceId } = await designCanvasStore.get(params.chatId);
        const frame = frameShowingDesignPage(
          doc,
          relativePath,
          (await designPages.view(doc, workspaceId)).pageId,
        );
        if (!frame) return null;
        const inspected = await inspectDesignPage({
          workspaceRoot: pageRoot,
          frame,
          pageUrl: (pagePath) => designUrl(designGrants.issue(params.chatId, pageRoot), pagePath),
          render: inspectDesignFrame,
          picture: null,
          seesImages: false,
          signal,
        });
        return { frameId: frame.id, findings: inspected.findings };
      },
      onError: (relativePath, error) => {
        if (!signal.aborted)
          logger.warn(
            "pi",
            `Could not inspect the design page ${relativePath} after it was written.`,
            error,
          );
      },
    });
    writtenPageInspector = inspector;
    inspectWrittenPage = (relativePath) => inspector.written(relativePath);
    if (designLive && workspace) {
      const routeWorkspaceId = workspace.id;
      // One snapshot and one canvas.json read per turn, shared by every write; never a walk.
      const routeTurn = createWrittenRouteTurn({
        load: async () => {
          const [snapshot, config] = await Promise.all([
            designAppServers.snapshot(routeWorkspaceId).catch(() => null),
            readCanvasConfig(pageRoot).catch(() => null),
          ]);
          return writtenRouteData(snapshot, config);
        },
      });
      resetWrittenRoutes = () => routeTurn.reset();
      placeWrittenRoute = (relativePath) => {
        pagesPlaced = pagesPlaced
          .then(async () => {
            const route = await routeTurn.routeFor(relativePath);
            if (!route) return;
            recentWrittenPages.note(params.chatId, relativePath);
            if (routeTurn.room() === 0 || !(await canSaveWrittenPage())) return;
            const placed = await placeWrittenPagesOnCanvas({
              chatId: params.chatId,
              routes: [route],
              // The turn's routes came from this workspace's apps.
              workspaceId: routeWorkspaceId,
              shouldSave: canSaveWrittenPage,
              store: designCanvasStore,
              pages: designPages,
              broadcast: announceCanvasChange,
              newId: randomUUID,
              pendingEntry: designPendingEntry,
              isLive: designLiveChats,
            });
            routeTurn.placed(placed.added.length);
            if (placed.frameIds.length > 0 && placed.pageId) {
              focusDesignCanvas({ pageId: placed.pageId, frameIds: placed.frameIds });
            }
            // S88, call site 2: each app frame kept.
            for (const width of placed.added) {
              reportAnalyticsEvent("design_app_frame_added", {
                source: "aiden",
                device_bucket: deviceBucket(width),
              });
            }
          })
          .catch((error) => {
            logger.warn("pi", "Could not put a written route on the design canvas.", error);
          });
      };
      let writtenComponentCardsPlaced = 0;
      placeWrittenComponent = (relativePath) => {
        pagesPlaced = pagesPlaced
          .then(async () => {
            if (writtenComponentCardsPlaced >= EARLIER_PAGES_LIMIT || !(await canSaveWrittenPage()))
              return;
            designComponentDiscovery.invalidate(pageRoot);
            const discovered = await discoverWorkspaceComponentsForFile(pageRoot, relativePath);
            if (discovered.status !== "ok") return;
            const appPrefix = discovered.appRoot === "." ? "" : `${discovered.appRoot}/`;
            if (appPrefix && !relativePath.startsWith(appPrefix)) return;
            const componentFile = appPrefix ? relativePath.slice(appPrefix.length) : relativePath;
            const entry = discovered.files.find((f) => f.file === componentFile);
            if (!entry || entry.problem || entry.cards.length === 0) return;
            const room = EARLIER_PAGES_LIMIT - writtenComponentCardsPlaced;
            const cards = entry.cards.slice(0, room).map((c) => ({
              appRoot: discovered.appRoot,
              componentFile: entry.file,
              exportName: c.exportName,
              ...(c.title ? { title: c.title } : {}),
              groupTitle: entry.title,
              ...(c.width !== undefined ? { width: c.width } : {}),
              ...(c.height !== undefined ? { height: c.height } : {}),
            }));
            const placed = await placeWrittenComponentsOnCanvas({
              chatId: params.chatId,
              cards,
              workspaceId: routeWorkspaceId,
              shouldSave: canSaveWrittenPage,
              store: designCanvasStore,
              pages: designPages,
              broadcast: announceCanvasChange,
              newId: randomUUID,
              pendingEntry: designPendingEntry,
              isLive: designLiveChats,
            });
            writtenComponentCardsPlaced += placed.frameIds.length;
            if (placed.truncated) {
              logger.info(
                "pi",
                "Some written component cards were skipped because the canvas frame cap was reached.",
                {
                  placed: placed.frameIds.length,
                  requested: cards.length,
                },
              );
            }
            if (placed.frameIds.length > 0 && placed.pageId) {
              focusDesignCanvas({ pageId: placed.pageId, frameIds: placed.frameIds });
            }
          })
          .catch((error) => {
            logger.warn("pi", "Could not put written component cards on the design canvas.", error);
          });
      };
    }
  }
  /**
   * Declares the held canvas tools, and the design-mode prompt section, from
   * the step after the person entered design mode: through Aiden's card, or by
   * switching it on themselves mid-reply. Entering latches for the turn, so the
   * chat is no longer read once it is on.
   */
  let canvasToolsEntered = false;
  const canvasToolsEnteredNow = async (): Promise<boolean> => {
    if (canvasToolsEntered) return true;
    if (heldCanvasTools.length === 0) return false;
    if (enteredDesignModeThisTurn || (await designModeOn())) canvasToolsEntered = true;
    return canvasToolsEntered;
  };
  /**
   * The canvas's counts go to the conversation once per turn, at the first
   * request design mode is on, and only when they changed since the last note
   * the transcript holds (see `withCanvasStatusNote`), so the system prompt
   * and its cache stay the same from turn to turn. The note is journaled (at
   * turn start here, mid-reply through the harness's `durableSections`), so
   * the next turn's transcript holds it and an unchanged count adds nothing.
   */
  let canvasStatusNoted = false;
  const designNoteOffers = createDesignNoteOffers({
    live: designMdOn,
    mdTurn: designMdTurn,
    signal,
    log: (message, error) => logger.warn("design", message, error),
  });
  const canvasStatusLine = async (): Promise<string> => {
    const { doc, workspaceId } = await designCanvasStore.get(params.chatId);
    // The canvas is shared by the workspace's chats; the comment count is this chat's own.
    const own = {
      ...doc,
      comments: doc.comments.filter((comment) => comment.chatId === params.chatId),
    };
    const line = canvasPromptLine(
      own,
      await designPages.view(doc, workspaceId),
      params.designView?.selection,
    );
    // When live apps are enabled, the line carries the DESIGN.md sentence (and its draft offer).
    return designNoteOffers.statusLine(line);
  };
  const withCanvasStatus = async (context: AgentContext): Promise<AgentContext> => {
    if (canvasStatusNoted || !(canvasStatusOffered || canvasToolsEntered)) return context;
    canvasStatusNoted = true;
    try {
      return withCanvasStatusNote(context, await canvasStatusLine(), Date.now());
    } catch (error) {
      logger.warn("pi", "Could not read the design canvas for its status note.", error);
      return context;
    }
  };
  // Pages written in the last step come back inspected before the next request.
  const withWrittenPageReports = async (
    context: AgentContext,
    requestSignal?: AbortSignal,
  ): Promise<AgentContext> =>
    writtenPageInspector
      ? withDesignInspectNote(
          context,
          await writtenPageInspector.take(undefined, requestSignal),
          Date.now(),
        )
      : context;
  const prepareCanvasTools = async (context: AgentContext): Promise<AgentContext> => {
    if (!(await canvasToolsEnteredNow())) return withCanvasStatus(context);
    const present = new Set(context.tools?.map((tool) => tool.name) ?? []);
    const additions = heldCanvasTools.filter((tool) => !present.has(tool.name));
    // The prompt is read-only here: the section is patched into the
    // transcript once, as browser discovery and MCP servers do, and again
    // only if the section text changed since (S381).
    const messages = withDesignModeSection(
      context.messages,
      designModePromptSection(designMdOn, designPromptMode()),
      Date.now(),
    );
    if (additions.length === 0 && messages === context.messages) return withCanvasStatus(context);
    return withCanvasStatus({
      ...context,
      messages,
      tools: [...(context.tools ?? []), ...additions],
    });
  };
  const enteredCanvasTools: EnteredCanvasTools = {
    prepare: async (context, requestSignal) =>
      withWrittenPageReports(await prepareCanvasTools(context), requestSignal),
    initialStatusLine: async () => {
      if (canvasStatusNoted || !canvasStatusOffered) return undefined;
      canvasStatusNoted = true;
      try {
        return await canvasStatusLine();
      } catch (error) {
        logger.warn("pi", "Could not read the design canvas for its status note.", error);
        return undefined;
      }
    },
    deferred: () => (canvasToolsEntered ? heldCanvasTools : []),
    settleDesignSystemOffer: (delivered) => designNoteOffers.settle(delivered),
  };
  const turnToolRefusal = firstTurnToolRefusal(turnToolRefusals);
  return {
    runtime: { ...runtime, model },
    agentsInstructions,
    agentsInstructionRoots,
    browserDiscovery,
    browserSelection,
    browserFileApprovals,
    browserActionApprovals,
    permission,
    /** The run decides approvals by the mode, read fresh before each call. */
    usesApprovalModes: approvalPolicy !== undefined,
    approvalCeiling,
    folderPath,
    parentWorkspaceIdentity,
    git,
    tools,
    generationExtensions,
    generativeUiTurnNote,
    modelImageReferences,
    lateMcpDiscovery,
    displayedImages,
    displayedHtmlArtifacts,
    placeCanvasArtifacts,
    placeWrittenRoute,
    placeWrittenComponent,
    inspectWrittenPage,
    enteredCanvasTools,
    // On a /visualize turn, in design mode and in agent harness chats the
    // visual tools are declared from the start (see preloadedVisualToolNames).
    preloadedOnDemandTools: preloadedVisualToolNames({
      visualize: params.visualize === true,
      designCanvas: designCanvasOffered,
      agentHarness: isAcpHarnessProvider(runtime.provider.id),
    }),
    appPanels,
    appProposals,
    pinnedGitApprovals,
    pinnedStudioApprovals,
    pendingReadAloud,
    htmlArtifactPlacements,
    imagePlacements,
    displayedUiVisuals,
    uiVisualPlacements,
    mcpAppsExtension,
    supportsImages,
    supportsPdf,
    thinkingLevel,
    computerUse,
    formFill,
    skillSnapshot,
    workspaceSnapshot: workspace,
    workspaceId: workspace?.id,
    workspaceRevision: workspace ? subagentWorkspaceRevisionV2(workspace) : undefined,
    /** The folder is the hidden one behind a No workspace chat. */
    noWorkspace: workspace?.noWorkspace === true,
    subagentSupervisor,
    subagentBackgroundBridge,
    chatBatch,
    showLocalModelReasoning: settings.showLocalModelReasoning,
    compactionEngine: compactionEngineFrom(settings.compactionEngine),
    compactionModelOverrides: settings.compactionModelOverrides,
    cacheWarmingEnabled: settings.cacheWarmingEnabled === true,
    longPromptCacheRetention: settings.longPromptCacheRetention === true,
    sharedImages,
    botContext,
    botApprovedRoots,
    botMutatingToolNames,
    offerHooksTool,
    scheduleOriginChatId,
    turnToolRefusal,
    runsWorkflowResume: (workflowId: string) =>
      subagentWorkflowResumeAvailable &&
      tools.some((tool) => tool.name === "subagent") &&
      turnToolRefusal("subagent", { action: "resume_workflow", workflowId }) === undefined,
    leadRunTaint,
    /** Whether a lead whose run held outside content wrote in this started chat. */
    startedChatTrust: startedChatLink
      ? (await import("./chat-orchestration/child-chats.js")).startedChatRunTrust(startedChatLink)
      : { tainted: false, judgeTrusted: true },
  };
}

const acpScratch =
  llmTurnGates.acpScratch ??
  createAcpScratchDirectories({
    root: () => join(app.getPath("userData"), "acp", "scratch"),
    onPrepareError: (error) =>
      logger.warn("acp", "Could not prepare the agent scratch directory.", error),
  });

function endChatWorkspaceSession(chatId: string, label: string): Promise<void> {
  // SessionEnd for a chat whose hooks ran in this process; never awaited.
  endWorkspaceChatSession(chatId, undefined, {
    onMessages: (lines) =>
      logger.warn("hooks", `SessionEnd hooks for a ${label}: ${lines.join("\n")}`),
  });
  return acpScratch.forget(chatId);
}

/** Keeps the admitted half of `start` out of reach of anything but `start`. */
const runAdmittedStart = Symbol("runAdmittedStart");

const postTurnSettlementQueue = createPostTurnSettlementQueue({
  onRetry: ({ chatId, label, attempt, maxRetries, delayMs, error }) => {
    logger.warn(
      "pi",
      `Retrying post-turn task ${label} for chat ${chatId} (${attempt}/${maxRetries} in ${delayMs}ms).`,
      error,
    );
  },
  onExhausted: ({ chatId, label, attempts, error }) => {
    logger.warn(
      "pi",
      `Post-turn task ${label} for chat ${chatId} failed after ${attempts} attempts.`,
      error,
    );
  },
});

export const llmClient = {
  /**
   * Aiden is about to quit (or the quit was called off): cards withdrawn from
   * now on stay saved, so the next launch can offer them again.
   */
  setQuitInProgress(value: boolean): void {
    quitInProgress = value;
  },

  async start(
    streamId: string,
    params: ChatStartParams,
    owner: ChatGenerationOwner,
    options: GenerationExecutionOptions = {},
  ): Promise<boolean> {
    const turnId = options.turnId;
    const ownsTurn =
      typeof turnId === "string" &&
      turnId.length > 0 &&
      chatTurnAdmission.owns(params.chatId, turnId, owner.documentId);
    try {
      if (!ownsTurn) {
        throw new Error("This message turn expired before generation could start.");
      }
      if (chatDeletionGate.isDeleting(params.chatId)) {
        throw new Error("This chat is being deleted.");
      }
      if (chatWorkspaceMutationGate.isChanging(params.chatId)) {
        throw new Error("This chat is changing workspaces. Try again in a moment.");
      }
      if (chatCopyGate.isChanging(params.chatId)) {
        throw new Error("This chat is being copied. Try again in a moment.");
      }
      if (initializing.has(streamId) || active.has(streamId)) {
        throw new Error("A generation with this stream id is already running.");
      }
      if (chatHasGenerationOwnership(params.chatId)) {
        throw new Error("This chat already has a response in progress.");
      }
    } catch (error) {
      if (turnId) {
        chatTurnAdmission.releaseMatching(params.chatId, turnId, owner.documentId);
      }
      throw error;
    }
    const initialization: InitializingGeneration = {
      chatId: params.chatId,
      owner,
      removeOwnerInvalidation: () => {},
      cancelRequested: false,
      rendererDetached: false,
      promptsUnattended: Boolean(options.unattended),
      controller: new AbortController(),
      releaseSkillReservation: () => {},
      releaseBotAuthority: () => {},
    };
    const computerUseGateSnapshot = computerUseGenerationGate.snapshot();
    let handedOff = false;
    try {
      handedOff =
        Boolean(turnId) &&
        chatTurnAdmission.handoff(
          params.chatId,
          turnId!,
          owner.documentId,
          (skillInvocation, releaseSkillReservation) => {
            initialization.skillInvocation = skillInvocation;
            initialization.releaseSkillReservation = releaseSkillReservation;
            initializing.set(streamId, initialization);
            chatActivityRegistry.begin(streamId, params.chatId);
            desktopLiveAccumulator.begin(streamId, params.chatId, params.workspaceId ?? "default");
            recordRunBegin(hostRunRegistry, streamId, params.chatId, owner);
            pendingAttentionRecorder.runBegan(params.chatId);
            chatProgressEvents.begin(params.chatId, streamId);
          },
        );
    } catch (error) {
      if (turnId) chatTurnAdmission.releaseMatching(params.chatId, turnId, owner.documentId);
      // Registration can fail after publishing the run; nothing else ends it.
      if (initializing.get(streamId) === initialization) {
        settleGeneration(streamId, params, initialization, initializing);
      }
      throw error;
    }
    if (!handedOff) {
      throw new Error("This message turn expired before generation could start.");
    }
    const escape: GenerationEscape = {
      settle: async () => {
        endLoadMonitor(initialization, streamId, false);
        settleGeneration(streamId, params, initialization, initializing);
      },
    };
    return runAdmittedGeneration(
      () =>
        llmClient[runAdmittedStart](
          streamId,
          params,
          owner,
          options,
          initialization,
          computerUseGateSnapshot,
          escape,
        ),
      () => escape.settle(),
      (error) => logger.error("pi", `Could not settle failed start of stream ${streamId}.`, error),
    );
  },

  /** The start of an admitted run, up to the point its completion task owns it. */
  async [runAdmittedStart](
    streamId: string,
    params: ChatStartParams,
    owner: ChatGenerationOwner,
    options: GenerationExecutionOptions,
    initialization: InitializingGeneration,
    computerUseGateSnapshot: ReturnType<ComputerUseGenerationGate["snapshot"]>,
    escape: GenerationEscape,
  ): Promise<boolean> {
    options.onTurnAccepted?.();
    const currentOwner = () => ownerForStream(streamId) ?? owner;
    const currentOwnerDocumentId = () => currentOwner().documentId;
    if (options.unattended) {
      // Nobody is there to answer: every approval or question this turn would
      // raise settles at once as unavailable, and the model is told so.
      approvals.detachStream(streamId);
      questionnaires.detachStream(streamId);
    }
    initialization.removeOwnerInvalidation = owner.onInvalidated(() => {
      this.detachRenderer(streamId, owner.documentId);
    });
    if (initialization.controller.signal.aborted) initialization.removeOwnerInvalidation();
    let configuredProvidersPromise: ReturnType<typeof listConfiguredProviders> | null = null;
    const getConfiguredProviders = (): ReturnType<typeof listConfiguredProviders> => {
      if (!configuredProvidersPromise) {
        configuredProvidersPromise = listConfiguredProviders();
      }
      return configuredProvidersPromise;
    };
    let setup: Awaited<ReturnType<typeof prepareGeneration>>;
    let authoritativeChat: Chat | undefined;
    let authoritativeBot: BotDefinition | undefined;
    let botContext: BotGenerationAuthorityContext | undefined;
    let authoritativeMode: ChatStartParams["mode"];
    const initializationTerminalState = { attempted: false };
    const persistInitializationTerminal = async (
      status: "failed" | "cancelled",
      cancellationOrigin?: GenerationCancellationOrigin,
    ): Promise<void> => {
      await persistGenerationInitializationTerminal({
        state: initializationTerminalState,
        hasAuthoritativeChat: authoritativeChat !== undefined,
        workspaceId: initialization.workspaceId,
        streamId,
        providerId: params.providerId,
        model: params.model,
        status,
        cancellationOrigin,
        isCurrent: () =>
          initializing.get(streamId) === initialization ||
          (active.get(streamId)?.chatId === params.chatId &&
            active.get(streamId)?.owner === currentOwner()),
        append: chatStoreInitializationTerminalAppend(
          chatStore,
          params.chatId,
          options.keepChatModel,
        ),
        onUnknownOutcome: (terminalError) =>
          logger.error(
            "pi",
            `Could not persist the initialization outcome for stream ${streamId}`,
            terminalError,
          ),
      });
    };
    const canSuppressEmptyUserStop = (
      cancellationOrigin: GenerationCancellationOrigin | undefined,
      entry: Pick<OwnerBoundGeneration, "takeBackOnEmpty" | "rendererDetached"> & {
        midFlightInputCommitted?: boolean;
      },
      extra?: {
        hasVisibleOutput?: boolean;
        timelineStatus?: ReturnType<GenerationTimelineProjector["snapshot"]>["status"];
        undeliveredGuidanceCount?: number;
        owedCommittedCount?: number;
      },
    ): boolean => {
      const liveOwner = currentOwner();
      return shouldSkipEmptyCancelledReply({
        hasVisibleOutput: extra?.hasVisibleOutput ?? false,
        timelineStatus: extra?.timelineStatus ?? "cancelled",
        cancellationOrigin,
        takeBackOnEmpty: entry.takeBackOnEmpty,
        rendererDetached: entry.rendererDetached,
        midFlightInputCommitted: entry.midFlightInputCommitted,
        undeliveredGuidanceCount: extra?.undeliveredGuidanceCount,
        owedCommittedCount: extra?.owedCommittedCount,
        ownerKind: liveOwner.kind,
        ownerId: liveOwner.id,
        ownerDestroyed: liveOwner.isDestroyed(),
      });
    };
    escape.settle = async () => {
      const cancelled = initialization.cancelRequested || initialization.controller.signal.aborted;
      await persistInitializationTerminal(
        cancelled ? "cancelled" : "failed",
        cancelled ? initialization.cancellationOrigin : undefined,
      );
      endLoadMonitor(initialization, streamId, false);
      settleGeneration(streamId, params, initialization, initializing);
    };
    try {
      const chat = await chatStore.getWithImageReferences(params.chatId);
      if (!chat) {
        throw new Error("This chat is no longer available.");
      }
      // A feature-owned chat never runs as an ordinary agent. It throws before
      // authoritativeChat is set, so no failure turn is written.
      const runRefusal = chatRunRefusal(chat);
      if (runRefusal) {
        throw new Error(runRefusal);
      }
      authoritativeChat = chat;
      authoritativeMode = authoritativeChatGenerationMode(chat.workspaceId, params.mode);
      if (chat.botId && !hostPlatformCapabilities().bots) {
        throw new Error("Bot chats are not available on this platform.");
      }
      authoritativeBot = await resolveBotForGeneration(chat, authoritativeMode, (botId) =>
        botStore.get(botId),
      );
      // Over its spending limit, a chat (or a Bot's month) starts no reply.
      const [spendingRefusal, canonical] = await Promise.all([
        spending.refusal(
          authoritativeBot
            ? { kind: "bot", id: authoritativeBot.id }
            : { kind: "chat", id: chat.id },
          authoritativeBot?.name,
        ),
        authoritativeBot
          ? (async () => selectCanonicalBotChat(await chatStore.listByBot(authoritativeBot.id)))()
          : Promise.resolve(undefined),
      ]);
      if (spendingRefusal) throw new Error(spendingRefusal);
      if (authoritativeBot) {
        if (canonical?.id !== chat.id) {
          throw new Error("This historical Bot chat is read-only. Open the Bot's current chat.");
        }
        // A paused Bot runs no turn on this path either (plan §7). Checked once
        // this generation is registered, so a pause recorded after the check
        // finds it and stops it (`stopChatWork`).
        if (await isBotPaused(authoritativeBot.id)) {
          throw new Error("This Bot is paused. Resume it to continue.");
        }
        const providerId = chat.providerId;
        const model = chat.model;
        const botId = authoritativeBot.id;
        if (!providerId || !model) {
          throw new Error(
            "This Bot chat needs an exact AI connection and model before it can reply.",
          );
        }
        const admission = await admitBotAfterProviderAuthPreflight({
          signal: initialization.controller.signal,
          preflightAuth: () =>
            preflightBotModelAuth(providerId, model, initialization.controller.signal),
          admit: () =>
            botRuntimeAuthority.admit({
              audienceId: options.botAudienceId ?? BOT_DESKTOP_AUDIENCE_ID,
              botId,
              chatId: chat.id,
            }),
        });
        const invalidate = () => {
          active.get(streamId)?.agent.abort();
          if (!initialization.controller.signal.aborted) {
            initialization.controller.abort(
              admission.signal.reason instanceof Error
                ? admission.signal.reason
                : new Error("Bot access changed while this response was active."),
            );
          }
        };
        admission.signal.addEventListener("abort", invalidate, { once: true });
        if (admission.signal.aborted) invalidate();
        initialization.releaseBotAuthority = () => {
          admission.signal.removeEventListener("abort", invalidate);
          admission.release();
        };
        const prepared = await prepareBotGeneration({
          chat,
          bot: authoritativeBot,
          requested: {
            workspaceId: params.workspaceId,
            providerId: params.providerId,
            model: params.model,
          },
          resolveManagedWorkspace: (botId) => botManagedWorkspace.resolve(botId),
          resolveRuntime: resolveBotModelRuntime,
          signal: initialization.controller.signal,
        });
        botContext = { admission, prepared };
      }
      if (chatDeletionGate.isDeleting(params.chatId)) {
        throw new Error("This chat is being deleted.");
      }
      const authoritativeWorkspaceId = authoritativeChatWorkspaceId(
        chat.workspaceId,
        params.workspaceId,
      );
      initialization.workspaceId = authoritativeWorkspaceId;
      desktopLiveAccumulator.setWorkspaceId(streamId, authoritativeWorkspaceId);
      const preparedSkillInvocation = initialization.skillInvocation;
      if (preparedSkillInvocation) {
        const currentUser = [...authoritativeChat.messages]
          .reverse()
          .find((message) => message.role === "user");
        initialization.skillPrompt = preparedSkillPromptForCurrentTurn(
          preparedSkillInvocation,
          authoritativeWorkspaceId,
          currentUser,
          authoritativeMode,
        );
      }
      if (workspaceMutationGate.isChanging(authoritativeWorkspaceId)) {
        throw new Error("The workspace is changing. Try again in a moment.");
      }
      if (initialization.controller.signal.aborted) {
        throw initialization.controller.signal.reason;
      }
      setup = await prepareGeneration(
        streamId,
        {
          ...params,
          workspaceId: authoritativeWorkspaceId,
          mode: authoritativeMode,
        },
        chat,
        botContext,
        initialization.controller.signal,
        computerUseGateSnapshot,
        (computerUse) => {
          initialization.computerUse = computerUse;
        },
        currentOwner,
        options,
        getConfiguredProviders,
      );
    } catch (error) {
      if (initialization.cancelRequested || initialization.controller.signal.aborted) {
        const suppressEmptyStop = canSuppressEmptyUserStop(
          initialization.cancellationOrigin,
          initialization,
        );
        if (!suppressEmptyStop) {
          await persistInitializationTerminal("cancelled", initialization.cancellationOrigin);
        }
        sendGeneration(streamId, "chat:done", {
          streamId,
          content: "",
          cancelled: true,
          cancellationOrigin: initialization.cancellationOrigin,
          ...(suppressEmptyStop ? { emptyOutput: true } : {}),
        });
        settleGeneration(streamId, params, initialization, initializing);
        return false;
      }
      await persistInitializationTerminal("failed");
      if (currentOwnerDocumentId() !== owner.documentId) {
        sendGeneration(streamId, "chat:error", {
          streamId,
          message: error instanceof Error ? error.message : String(error),
        });
      }
      settleGeneration(streamId, params, initialization, initializing);
      throw error;
    }
    const generationChat = authoritativeChat;
    if (!generationChat) {
      throw new Error("This chat is no longer available.");
    }
    const {
      runtime,
      agentsInstructions,
      agentsInstructionRoots,
      browserDiscovery,
      browserSelection,
      browserFileApprovals,
      browserActionApprovals,
      permission,
      folderPath,
      parentWorkspaceIdentity,
      git,
      tools: setupTools,
      generationExtensions,
      generativeUiTurnNote,
      modelImageReferences,
      lateMcpDiscovery,
      displayedImages,
      displayedHtmlArtifacts,
      placeCanvasArtifacts,
      placeWrittenRoute,
      placeWrittenComponent,
      inspectWrittenPage,
      enteredCanvasTools,
      preloadedOnDemandTools,
      appPanels,
      appProposals,
      pinnedGitApprovals,
      pinnedStudioApprovals,
      pendingReadAloud,
      htmlArtifactPlacements,
      imagePlacements,
      displayedUiVisuals,
      uiVisualPlacements,
      mcpAppsExtension,
      supportsImages,
      supportsPdf,
      thinkingLevel,
      computerUse,
      formFill,
      skillSnapshot: setupSkillSnapshot,
      workspaceSnapshot,
      workspaceId,
      workspaceRevision,
      noWorkspace,
      subagentSupervisor,
      subagentBackgroundBridge,
      chatBatch,
      showLocalModelReasoning,
      compactionEngine,
      compactionModelOverrides,
      cacheWarmingEnabled,
      longPromptCacheRetention,
      sharedImages,
      botContext: preparedBotContext,
      botApprovedRoots,
      botMutatingToolNames,
      offerHooksTool,
      usesApprovalModes,
      approvalCeiling,
      scheduleOriginChatId,
      turnToolRefusal,
      runsWorkflowResume,
      leadRunTaint,
      startedChatTrust,
    } = setup;
    const checkpointTurnId = options.turnId ?? streamId;
    const preTurnCheckpoint = await capturePreTurnCheckpoint(
      folderPath,
      params.chatId,
      checkpointTurnId,
      initialization.controller.signal,
      (message, error) => logger.warn("git", message, error),
    );
    // Claim checks tell connector failures by the tools' real MCP identity.
    const claimCheckOptions = {
      isConnectorTool: (name: string) =>
        [...tools, ...lateMcpDiscovery.tools()].some(
          (tool) => tool.name === name && mcpAgentToolIdentity(tool) !== undefined,
        ),
    };
    const unregisterSubagentDetach =
      subagentBackgroundBridge && workspaceId
        ? subagentControlMainV2.registerDetachHandler(
            { chatId: params.chatId, workspaceId },
            (runId) => subagentBackgroundBridge.detachRun(runId),
          )
        : undefined;
    const attendedAssistant = authoritativeMode === "assistant";
    initialization.computerUse = computerUse;
    const { model } = runtime;
    // Agent-backed providers (ACP harnesses) own their conversation context:
    // Aiden neither trims nor compacts the transcript they receive.
    const harnessProvider = isAcpHarnessProvider(runtime.provider.id);
    // Aiden hooks run for ordinary desktop chats only. Bot chats (policy-owned
    // hooks arrive with Bots), Design Studio runs, the attended Assistant,
    // routines and side questions (their usage source is not
    // "chat") and ACP harness providers (the agent runs its own tools) start
    // none; title generation, probes, catalogs and subagents never come
    // through here.
    const chatHooks = runsWorkspaceChatHooks({
      usageSource: options.usageSource,
      bot: Boolean(preparedBotContext || authoritativeBot),
      assistant: attendedAssistant,
      harnessProvider,
    })
      ? createWorkspaceChatHooks(
          {
            chatId: params.chatId,
            ...(folderPath && !noWorkspace ? { workspaceRoot: folderPath } : {}),
          },
          undefined,
          {
            // Hook messages reach the person as notices, never the model.
            onMessages: (messages) => {
              sendGeneration(streamId, "chat:status", {
                streamId,
                phase: "hook_messages",
                messages,
              });
            },
          },
        )
      : undefined;
    // The agent's hooks tool (plan §9) where chat hooks run on an attended
    // turn. A proposal waits for the owner's card on this Mac, raised from
    // inside the tool so Full access and remembered approvals never answer it.
    const hooksTool =
      chatHooks && offerHooksTool
        ? createHooksTool({
            chatId: params.chatId,
            ...(folderPath && !noWorkspace ? { workspaceRoot: folderPath } : {}),
            service: getHookService,
            requestApproval: async (toolCallId, card, approvalSignal) => {
              timeline.toolAwaitingApproval(toolCallId);
              const publicToolCallId = timeline.publicToolCallId(toolCallId);
              if (!publicToolCallId) throw new Error("The tool approval step was not initialized.");
              chatHooks.notify("Aiden needs your permission to save a hook", "permission_prompt");
              try {
                return await approvals.request(
                  {
                    streamId,
                    toolCallId: publicToolCallId,
                    toolName: HOOKS_TOOL_NAME,
                    summary: card.summary,
                    details: card.details,
                  },
                  approvalSignal,
                  currentOwnerDocumentId(),
                );
              } finally {
                timeline.toolRunning(toolCallId);
              }
            },
          })
        : undefined;
    const tools = hooksTool ? [...setupTools, hooksTool] : setupTools;
    const skillSnapshot =
      hooksTool || !setupSkillSnapshot
        ? setupSkillSnapshot
        : withoutSkills(setupSkillSnapshot, DESKTOP_HOOK_SKILLS);
    let hookTurnContext: string | undefined;
    /** Outside content in this run, for the gate's new destinations (plan §3.2). */
    let runTaint: RunTaint | undefined;
    /**
     * A lead whose own run held outside content wrote in this started chat
     * (its task, a send or a steer): the run is tainted from the start, and
     * while the chat still answers the lead the Auto judge can't pass a call
     * on the lead's word, so judged calls show their card (Phase 5 review).
     */
    let leadTaintedRun = startedChatTrust.tainted;
    let leadTaintedRequest = !startedChatTrust.judgeTrusted;
    const judgeTrusted = () => !leadTaintedRequest;
    /** What the person asked for in this run, for the Auto judge. */
    let approvalRequestText = "";
    // Mid-flight input's UserPromptSubmit context, on that input's message only.
    const hookInputContexts = createRunInputContexts();
    // Each response's price counts toward the chat's limit (a Bot chat's, its
    // month). A sign-in or a model on this Mac counts as $0.
    const spendingOwner: SpendingOwner = authoritativeBot
      ? { kind: "bot", id: authoritativeBot.id }
      : { kind: "chat", id: params.chatId };
    let dispatchSpendingRefusal: string | undefined;
    const spendingMeter = createSpendingMeter({
      spending,
      owner: spendingOwner,
      counts: () =>
        spendCounts({
          local: isLocalModelProvider(runtime.provider),
          provider: runtime.provider,
          models: runtime.models,
        }),
    });
    // The Auto judge (plan §3.2): the chat's own model, or the approval model
    // the person named in Advanced. Built on first use; with no model that
    // can judge (an ACP agent's run), every judged action shows its card.
    let approvalJudge: ApprovalJudge | undefined;
    const runApprovalJudge = async (): Promise<ApprovalJudge> => {
      if (approvalJudge) return approvalJudge;
      let complete: Parameters<typeof createApprovalJudge>[0]["complete"];
      if (!harnessProvider) {
        try {
          const configured = parseApprovalModel((await configStore.getSettings()).approvalModel);
          const judgeRuntime = configured
            ? await resolveModelRuntime(
                configured.providerId,
                configured.model,
                initialization.controller.signal,
                params.chatId,
              )
            : runtime;
          const judgeMeter = createSpendingMeter({
            spending,
            owner: spendingOwner,
            counts: () =>
              spendCounts({
                local: isLocalModelProvider(judgeRuntime.provider),
                provider: judgeRuntime.provider,
                models: judgeRuntime.models,
              }),
          });
          complete = approvalJudgeComplete(
            {
              model: judgeRuntime.model,
              provider: judgeRuntime.provider,
              apiKey: judgeRuntime.apiKey,
              ...(judgeRuntime.headers ? { headers: judgeRuntime.headers } : {}),
              streams: judgeRuntime.streams,
            },
            {
              recordUsage: (record) => usageStore.record(record),
              countSpend: (message) => judgeMeter.count(message),
            },
          );
        } catch (error) {
          logger.warn("pi", "The approval model is unavailable; Auto will ask instead.", error);
        }
      }
      approvalJudge = createApprovalJudge({ complete });
      return approvalJudge;
    };
    const approvalModelSelection = {
      providerId: runtime.provider.id,
      providerName: runtime.provider.label,
      model: model.id,
      modelName: model.name,
      providerFingerprint: scheduledProviderFingerprint(runtime.provider),
    };
    const exposeReasoning = shouldExposeReasoning(runtime.provider, showLocalModelReasoning);

    if (isLocalProviderDeployment(runtime.provider)) {
      const loadMonitorState: LoadMonitorState = {
        readyEmitted: false,
        monitor: startLocalModelLoadMonitor({
          provider: runtime.provider,
          modelId: params.model,
          signal: initialization.controller.signal,
          onLoading: () => {
            sendGeneration(streamId, "chat:status", {
              streamId,
              phase: "model_loading",
            });
          },
          onReady: () => {
            if (loadMonitorState.readyEmitted) return;
            loadMonitorState.readyEmitted = true;
            sendGeneration(streamId, "chat:status", {
              streamId,
              phase: "model_ready",
            });
          },
        }),
      };
      initialization.loadMonitor = loadMonitorState;
    }

    const deniedToolCalls = new Set<string>();
    const timeline = new GenerationTimelineProjector(
      streamId,
      (snapshot, revision) => {
        sendGeneration(streamId, "chat:timeline", {
          streamId,
          revision,
          timeline: snapshot,
        });
      },
      Date.now,
      (delta) => {
        sendGeneration(streamId, "chat:timeline-step", {
          streamId,
          revision: delta.revision,
          step: delta.step,
        });
      },
    );
    // One access card per chat, asked on the first computer_use call. A deny
    // holds for the rest of this stream.
    const computerUseAccess = computerUse
      ? createComputerUseAccessGate({
          readGrant: async () =>
            (await configStore.getSettings()).computerUseAlwaysAllow === true ||
            (await chatStore.getWithImageReferences(params.chatId))?.computerUseAllowed === true,
          status: (statusOptions) => computerUseStatus.status(statusOptions),
          requestAccess: async (toolCallId, approvalSignal) => {
            timeline.toolAwaitingApproval(toolCallId);
            chatHooks?.notify(
              "Aiden needs your permission to use Computer Use",
              "permission_prompt",
            );
            const publicToolCallId = timeline.publicToolCallId(toolCallId);
            if (!publicToolCallId) throw new Error("The tool approval step was not initialized.");
            const outcome = await approvals.request(
              {
                streamId,
                toolCallId: publicToolCallId,
                toolName: COMPUTER_USE_TOOL_NAME,
                summary: COMPUTER_USE_ACCESS_SUMMARY,
                details: { kind: COMPUTER_USE_ACCESS_APPROVAL_KIND },
                scopes: COMPUTER_USE_ACCESS_SCOPES,
              },
              approvalSignal,
              currentOwnerDocumentId(),
            );
            const scope =
              outcome === "allowed"
                ? approvals.takeDecisionPayload(streamId, publicToolCallId)?.scope
                : undefined;
            return { outcome, scope };
          },
          grantChat: () => chatStore.setComputerUseAllowed(params.chatId, true),
          grantAlways: () => configStore.setSettings({ computerUseAlwaysAllow: true }),
          setPendingContinue: (pending) =>
            chatStore.setComputerUsePendingContinue(params.chatId, pending),
          cancellationOrigin: () =>
            active.get(streamId)?.cancellationOrigin ?? initialization.cancellationOrigin,
          warn: (message, error) => logger.warn("pi", message, error),
        })
      : undefined;
    // computer_use and fill_form share the access gate. The first call marks
    // the stream as using Computer Use, so only such streams are cancelled
    // when the beta, Form Fill or its model goes away.
    const authorizeComputerUseAccess = async (
      toolCallId: string,
      accessSignal?: AbortSignal,
      /** The run's approval mode now: Never ask needs no access card. */
      mode?: ApprovalMode,
    ): Promise<ComputerUseAccessDecision> => {
      if (!computerUseAccess) {
        return { allowed: false, reason: "Computer Use is not enabled for this response." };
      }
      if (
        !activateComputerUseStream(
          computerUseGenerationGate,
          computerUseGateSnapshot,
          active.get(streamId),
        )
      ) {
        return {
          allowed: false,
          reason: "Computer Use was turned off during this response. Ask again to use it.",
        };
      }
      return computerUseAccess.authorize(toolCallId, accessSignal, mode);
    };
    if (formFill) {
      formFill.progressSink = (toolCallId, completed, total) =>
        timeline.toolDetail(toolCallId, `${completed} of ${total} fields`);
    }
    // Visuals are placed by the timeline's public call ids, not Pi's raw ones.
    htmlArtifactPlacements.setResolver((rawToolCallId) => timeline.publicToolCallId(rawToolCallId));
    uiVisualPlacements.setResolver((rawToolCallId) => timeline.publicToolCallId(rawToolCallId));
    imagePlacements.setResolver((rawToolCallId) => timeline.publicToolCallId(rawToolCallId));
    mcpAppsExtension?.setResolver((rawToolCallId) => timeline.publicToolCallId(rawToolCallId));
    // Drafts only stream when render_artifact can run this turn (not when
    // visuals are Off, for surfaces that never get the tool, or in an On
    // request turn without /visualize, which refuses the call).
    const visualsRegistered =
      generationExtensions.some((extension) => extension.id === GENERATIVE_UI_EXTENSION_ID) &&
      !(params.inlineVisuals === "on_request" && params.visualize !== true);
    const htmlVisualDrafts = createGenerativeUiDraftSession({
      enabled: visualsRegistered,
      publicToolCallId: (rawToolCallId) => timeline.publicToolCallId(rawToolCallId),
      send: (event) => sendGeneration(streamId, "chat:artifact", { streamId, event }),
    });
    const uiVisualDrafts = createUiDraftSession({
      enabled: visualsRegistered,
      publicToolCallId: (rawToolCallId) => timeline.publicToolCallId(rawToolCallId),
      send: (event) => sendGeneration(streamId, "chat:artifact", { streamId, event }),
    });
    // Each session ignores tool calls that are not its own.
    const visualDrafts = {
      delta(rawToolCallId: string, toolName: string, args: unknown) {
        htmlVisualDrafts.delta(rawToolCallId, toolName, args);
        uiVisualDrafts.delta(rawToolCallId, toolName, args);
      },
      end(rawToolCallId: string) {
        htmlVisualDrafts.end(rawToolCallId);
        uiVisualDrafts.end(rawToolCallId);
      },
      cancel(rawToolCallId: string) {
        htmlVisualDrafts.cancel(rawToolCallId);
        uiVisualDrafts.cancel(rawToolCallId);
      },
      dispose() {
        htmlVisualDrafts.dispose();
        uiVisualDrafts.dispose();
      },
    };
    let loadHost: { loadMonitor?: LoadMonitorState } = initialization;
    const noteModelBecameReady = () => endLoadMonitor(loadHost, streamId, true);
    const generationCancelRequested = () =>
      initialization.cancelRequested || active.get(streamId)?.cancelRequested === true;
    // A step cancelled because the person pressed Stop is marked as stopped,
    // not failed. Any other cancellation keeps the issue treatment.
    const generationStoppedByUser = () =>
      generationCancelRequested() &&
      (active.get(streamId)?.cancellationOrigin ?? initialization.cancellationOrigin) ===
        "user_stop";
    const persistAssistant = async (
      content: string,
      reasoning: string,
      finalTimeline: ReturnType<GenerationTimelineProjector["snapshot"]>,
      providerFailure?: ProviderFailureV1,
      terminalCounts?: { undeliveredGuidanceCount: number; owedCommittedCount: number },
    ) => {
      const foregroundSnapshots = subagentSupervisor?.snapshots() ?? [];
      const backgroundSnapshots =
        workspaceId && backgroundSubagentMain.isAvailable()
          ? (await backgroundSubagentMain.listRunsForChat(params.chatId))
              .filter(
                (run) =>
                  run.snapshot.workspaceId === workspaceId &&
                  run.snapshot.generationId === streamId,
              )
              .flatMap((run) => {
                const adapted = adaptSubagentRunSnapshotV2ToV1(run.snapshot);
                return adapted ? [adapted] : [];
              })
          : [];
      const mergedSnapshots = [...foregroundSnapshots, ...backgroundSnapshots];
      const subagents = subagentMessageReference(streamId, mergedSnapshots);
      const assistantAttachments = uniqueResponseImages(sharedImages, displayedImages);
      const hasVisibleOutput = hasVisibleAssistantOutput({
        content,
        timelineSteps: finalTimeline.steps,
        hasSubagents: Boolean(subagents),
        hasProviderFailure: Boolean(providerFailure),
        attachmentCount: assistantAttachments.length,
        htmlArtifactCount: displayedHtmlArtifacts.length,
        uiVisualCount: displayedUiVisuals.length,
        appPanelCount: appPanels.length,
        appProposalCount: appProposals.length,
      });
      const currentEntry = active.get(streamId) ?? initialization;
      const suppressEmptyStop = canSuppressEmptyUserStop(
        finalTimeline.cancellationOrigin,
        currentEntry,
        {
          hasVisibleOutput,
          timelineStatus: finalTimeline.status,
          undeliveredGuidanceCount: terminalCounts?.undeliveredGuidanceCount ?? 0,
          owedCommittedCount: terminalCounts?.owedCommittedCount ?? 0,
        },
      );
      if (
        suppressEmptyStop ||
        (!hasVisibleOutput &&
          !reasoning.trim() &&
          finalTimeline.steps.length === 0 &&
          finalTimeline.status !== "cancelled")
      ) {
        return {
          chat: undefined,
          message: undefined,
          previousSummaryRevision: undefined,
          error: undefined,
          messageId: undefined,
          enqueueDeferredPostTurn: () => undefined,
          ...(suppressEmptyStop ? { emptyOutput: true as const } : {}),
        };
      }
      try {
        // Critical commit step: await durable child snapshots and persist the
        // assistant message before terminal IPC emission. Helper transcript
        // flushing (250ms wait) and artifact side effects run asynchronously
        // in PostTurnSettlementQueue after chat:done / chat:error is sent.
        await subagentSupervisor?.flush({ skipTranscripts: true });
        const turnCheckpoint = await capturePostTurnCheckpointAndPrune(
          folderPath,
          params.chatId,
          checkpointTurnId,
          preTurnCheckpoint,
          {
            onWarn: (message, error) => logger.warn("git", message, error),
          },
        );
        const previousSummaryRevision = (await chatStore.getMeta(params.chatId))?.summaryRevision;
        const chat = await chatStore.appendMessage(
          params.chatId,
          {
            role: "assistant",
            content,
            model: params.model,
            reasoning: reasoning.trim() ? reasoning : undefined,
            pi: lastAssistantMessage ? storedPiAssistantMessage(lastAssistantMessage) : undefined,
            providerFailure,
            timeline:
              // A failed status is kept so a partial reply still reads as Failed in the chat list.
              finalTimeline.steps.length ||
              finalTimeline.status === "cancelled" ||
              finalTimeline.status === "failed"
                ? finalTimeline
                : undefined,
            turnStats: {
              version: ASSISTANT_TURN_STATS_VERSION,
              startedAt: finalTimeline.startedAt,
              finishedAt: Math.max(finalTimeline.startedAt, finalTimeline.finishedAt ?? Date.now()),
              ...(turnUsage ? { usage: turnUsage } : {}),
            },
            ...(turnCheckpoint ? { turnCheckpoint } : {}),
            subagents,
            attachments: assistantAttachments.length > 0 ? assistantAttachments : undefined,
            appPanels: appPanels.length ? appPanels : undefined,
            appProposals: appProposals.length ? appProposals : undefined,
            htmlArtifacts: displayedHtmlArtifacts.length > 0 ? displayedHtmlArtifacts : undefined,
            htmlArtifactPlacements: htmlArtifactPlacements.placementsFor(displayedHtmlArtifacts),
            imagePlacements: imageAttachmentPlacements(imagePlacements, assistantAttachments),
            uiVisuals: displayedUiVisuals.length
              ? displayedUiVisuals.map((visual) => {
                  const toolCallId = uiVisualPlacements.publicIdFor(visual.id);
                  return toolCallId ? { ...visual, toolCallId } : visual;
                })
              : undefined,
          },
          {
            ...generationModelMeta(params, options.keepChatModel),
            expectedWorkspaceId: initialization.workspaceId,
          },
        );
        const persistedMessage = [...chat.messages]
          .reverse()
          .find((message) => message.role === "assistant");
        const messageId = persistedMessage?.id;
        if (messageId && (displayedHtmlArtifacts.length > 0 || displayedUiVisuals.length > 0)) {
          // Snapshots for clients that cannot draw visuals; never delays this reply.
          enqueueVisualSnapshots({
            chatId: params.chatId,
            messageId,
            visuals: [
              ...displayedHtmlArtifacts.map((artifact) => ({
                kind: "html" as const,
                visualId: artifact.mediaId,
                title: artifact.title,
                ...(htmlArtifactPlacements.layoutFor(artifact.mediaId) === "wide"
                  ? { layout: "wide" as const }
                  : {}),
              })),
              ...displayedUiVisuals.map((visual) => ({
                kind: "ui" as const,
                visualId: visual.id,
                title: visual.title,
                visual,
                // The same images the saved message draws beside this visual.
                attachments: visualSnapshotImages(visual, assistantAttachments),
                ...(visual.layout === "wide" ? { layout: "wide" as const } : {}),
              })),
            ],
          });
        }
        const displayedImageIds = displayedImages.map((attachment) => attachment.id);
        const displayedHtmlMediaIds = displayedHtmlArtifacts.map((artifact) => artifact.mediaId);
        const canvasArtifactsToPlace =
          placeCanvasArtifacts && displayedHtmlArtifacts.length > 0
            ? displayedHtmlArtifacts.map(({ mediaId, title }) => ({ mediaId, title }))
            : [];
        const enqueueDeferredPostTurn = () => {
          if (displayedImageIds.length > 0) {
            postTurnSettlementQueue.enqueue(
              params.chatId,
              `remove-display-images:${streamId}`,
              () => displayImageArtifactStore.remove(params.chatId, displayedImageIds),
            );
          }
          if (displayedHtmlMediaIds.length > 0) {
            postTurnSettlementQueue.enqueue(
              params.chatId,
              `commit-html-artifacts:${streamId}`,
              () => generativeUiArtifactStore.commit(params.chatId, displayedHtmlMediaIds),
            );
          }
          if (placeCanvasArtifacts && canvasArtifactsToPlace.length > 0) {
            // Design mode: the turn's visuals land on the canvas too. Never fails the reply.
            postTurnSettlementQueue.enqueue(
              params.chatId,
              `place-canvas-artifacts:${streamId}`,
              () => placeCanvasArtifacts(canvasArtifactsToPlace).then(() => undefined),
            );
          }
          if (subagentSupervisor) {
            const supervisor = subagentSupervisor;
            postTurnSettlementQueue.enqueue(
              params.chatId,
              `flush-subagent-transcripts:${streamId}`,
              () => supervisor.flushTranscriptsOnly(SUBAGENT_TRANSCRIPT_TURN_END_WAIT_MS),
            );
          }
        };
        return {
          chat,
          message: persistedMessage,
          previousSummaryRevision,
          error: undefined,
          messageId,
          enqueueDeferredPostTurn,
        };
      } catch (error) {
        logger.error("pi", `Could not persist response for stream ${streamId}`, error);
        return {
          chat: undefined,
          message: undefined,
          previousSummaryRevision: undefined,
          error: "local storage failed",
          messageId: undefined,
          enqueueDeferredPostTurn: () => undefined,
        };
      }
    };
    let full = "";
    let reasoning = "";
    let lastAssistantMessage: AssistantMessage | undefined;
    const pendingToolCalls = new Set<string>();
    let currentAssistantTurnHadVisibleText = false;
    let currentAssistantTurnHadReasoningDelta = false;
    let currentAssistantTurnStart = { full: 0, reasoning: 0, steps: 0 };
    // Set while the model is asked to continue a cut-off reply; its text then
    // joins the kept text directly, without a paragraph break.
    let continuingCutOffReply = false;
    let currentAssistantTurnContinuesCutOff = false;
    // Where the latest failed turn's text started; a retry drops only that turn.
    let failedAssistantTurnStart: { full: number; reasoning: number } | undefined;
    const requestUsage = new AssistantRequestUsageTracker();
    let turnUsage: AssistantTurnUsageV1 | undefined;
    let activeCompactionStepId: string | undefined;
    let piSession: PiSessionPort | undefined;
    let candidate: PiAgentRuntimeHarness | null = null;
    let cacheWarmer: PiCacheWarmer | undefined;
    let lastContextPressure: ChatContextPressureV1 | undefined;
    let currentPromptMessage: AgentMessage | undefined;
    // Host messages journaled right after the current prompt: its hook context.
    let turnFollowingMessages: AgentMessage[] = [];
    let journalContentOverrides: ReadonlyMap<string, string> = new Map();
    let piJournalHealthy = true;
    let piJournalStopNoted = false;
    let piJournalless = false;
    let piUpgradeCompactionEnabled = false;
    // The on-demand list this run recorded (or found recorded) at its start,
    // and the live list, so the run's end records what it loaded mid-run.
    let onDemandDeclaredRecord:
      | { recorded: readonly string[]; current: () => string[] }
      | undefined;
    let memoryApprovalContext: { scope: MemoryScope; provenance: MemoryProvenance } | undefined;
    try {
      const [piUpgradePolicy, piOpen, resolvedMemoryWorkspace] = await Promise.all([
        piUpgradeRolloutStore.load(),
        piCompactionSessionStore.openChatIfEligible(params.chatId, generationChat),
        !generationChat.botId && generationChat.ephemeral !== true && generationChat.workspaceId
          ? workspaceSnapshot && workspaceSnapshot.id === generationChat.workspaceId
            ? Promise.resolve(workspaceSnapshot)
            : configStore.getWorkspace(generationChat.workspaceId)
          : Promise.resolve(undefined),
      ]);
      piUpgradeCompactionEnabled = piUpgradeChatBehaviorEligible(piUpgradePolicy, generationChat, {
        development: !isPackagedRuntime(),
        behaviorEnabled: piUpgradeBehaviorEnabledAtStartup,
      });
      if (piOpen.session) {
        piSession = piOpen.session;
      } else {
        // The device rollout classifies this chat as pre-activation or holding
        // a deferred v3 migration. Run the turn journalless over an in-memory
        // session: no v4 journal is created and no recovery record is claimed.
        piJournalless = true;
        piSession = await createInMemoryPiSession(params.chatId);
      }
      const recallExtension: PiAgentRuntimeExtension = {
        id: "aiden.chat-history-recall",
        tools: [createVccRecallTool(async () => piSession!)],
      };
      const declaresWindow = declaresWindowTools({
        window: owner.id !== 0,
        remote: owner.kind === "remote",
        usageSource: options.usageSource,
        assistantMode: authoritativeMode !== undefined,
        botBound: preparedBotContext !== undefined,
      });
      const todoEnabled = shouldEnableTodoExtension({
        usageSource: options.usageSource,
        assistantMode: authoritativeMode !== undefined,
        botBound: preparedBotContext !== undefined,
        rendererOwner: declaresWindow,
        remoteOwner: owner.kind === "remote",
        botTaskTrackingAllowed:
          preparedBotContext !== undefined && botHasOrdinaryCapability(preparedBotContext, "tasks"),
        excluded: options.excludeToolNames?.has(TODO_TOOL_NAME) ?? false,
      });
      const [memoryExtension, todo, assistantMcpInventory, turnSettings, stateBranch] =
        await Promise.all([
          (async (): Promise<PiAgentRuntimeExtension | undefined> => {
            if (!generationChat.botId && generationChat.ephemeral !== true) {
              try {
                const memoryEligible = piUpgradeMemoryEligible(piUpgradePolicy, generationChat, {
                  development: !isPackagedRuntime(),
                  behaviorEnabled: piUpgradeBehaviorEnabledAtStartup,
                });
                if (!memoryEligible)
                  throw new Error("Durable memory is outside the active rollout stage.");
                if (!(await memoryEnabledForChat(configStore, generationChat))) {
                  throw new Error("Durable memory is disabled by the current memory policy.");
                }
                const scope = memoryScopeForChat(
                  generationChat,
                  resolvedMemoryWorkspace?.folderPath,
                  resolvedMemoryWorkspace?.noWorkspace === true,
                );
                let pendingChatMetadataSync: Promise<void> | null = null;
                const syncChatMetadata = (): Promise<void> => {
                  if (!pendingChatMetadataSync) {
                    pendingChatMetadataSync = (async () => {
                      try {
                        const indexing = await memoryStore.replaceChatMetadata(
                          scope,
                          generationChat.id,
                          memoryMetadataForChat(generationChat),
                        );
                        if (indexing.rejected || indexing.evicted) {
                          writeDiagnosticEvent({
                            level: "info",
                            area: "persistence",
                            event: "memory-indexed",
                            outcome: "completed",
                            fields: {
                              accepted: indexing.accepted,
                              rejected: indexing.rejected,
                              evicted: indexing.evicted,
                              truncated: indexing.atCapacity,
                            },
                          });
                        }
                      } catch (error) {
                        logger.warn("memory", "Background chat metadata indexing failed.", {
                          chatId: generationChat.id,
                          error: error instanceof Error ? error.message : String(error),
                        });
                      }
                    })();
                  }
                  return pendingChatMetadataSync;
                };
                const metadataSyncTimer = setImmediate(() => {
                  if (quitInProgress) return;
                  void syncChatMetadata();
                });
                metadataSyncTimer.unref?.();
                const provenance = memoryProvenanceForGeneration(
                  generationChat,
                  options.turnId,
                  owner.id !== 0,
                );
                const waitBeforeRecall = async (): Promise<void> => {
                  let timer: ReturnType<typeof setTimeout> | undefined;
                  const deadline = new Promise<void>((resolve) => {
                    timer = setTimeout(resolve, MAIN_MEMORY_RECALL_DRAIN_TIMEOUT_MS);
                    timer.unref?.();
                  });
                  try {
                    await Promise.race([
                      syncChatMetadata().then(() =>
                        memoryStore.waitForDocumentIndexDrain(MAIN_MEMORY_RECALL_DRAIN_TIMEOUT_MS),
                      ),
                      deadline,
                    ]);
                  } finally {
                    if (timer !== undefined) clearTimeout(timer);
                  }
                };
                const created = await createMemoryExtension({
                  store: memoryStore,
                  enabled: () => memoryEnabledForChat(configStore, generationChat),
                  scope,
                  beforeRecall: waitBeforeRecall,
                  onChanged: () =>
                    ipcMain.broadcast("memory:changed", {
                      workspaceId: resolvedMemoryWorkspace?.id ?? scope.id,
                    }),
                  ...(provenance ? { provenance } : {}),
                });
                if (provenance) memoryApprovalContext = { scope, provenance };
                return created;
              } catch {
                logger.warn("memory", `Disabled durable memory for chat ${params.chatId}.`);
              }
            }
            return undefined;
          })(),
          todoEnabled
            ? loadDurableTodoSnapshot(params.chatId, piJournalless ? undefined : piSession)
            : Promise.resolve(undefined),
          authoritativeMode === "assistant"
            ? configStore
                .listMcpServers()
                .then((servers) => assistantMcpServerInventory(servers))
                .catch(() => ({
                  servers: [],
                  totalEnabledServers: 0,
                  omittedInvalidIdentities: 0,
                  truncated: false,
                }))
            : Promise.resolve({
                servers: [],
                totalEnabledServers: 0,
                omittedInvalidIdentities: 0,
                truncated: false,
              }),
          configStore.getSettings(),
          piSession.getBranch(),
        ]);
      let todoRuntimeExtension: PiAgentRuntimeExtension | undefined;
      if (todo) {
        if (todo.state) {
          const todoState = todo.state;
          const publishTodo = (state: typeof todoState) => {
            sendGeneration(streamId, "chat:todo", {
              streamId,
              snapshot: todoSnapshotForRenderer(params.chatId, state),
            });
          };
          todoRuntimeExtension = createTodoExtension(todoState, { onDurableSnapshot: publishTodo });
          if (preparedBotContext) {
            const authority = preparedBotContext.admission;
            todoRuntimeExtension.beforeToolCall = async (context) => {
              if (context.toolCall.name === TODO_TOOL_NAME)
                await authority.revalidateBeforeEffect();
              return undefined;
            };
          }
          generationExtensions.push(todoRuntimeExtension);
        }
        const todoDiagnostic = todoSnapshotDiagnostic(todo.snapshot);
        if (todoDiagnostic) writeDiagnosticEvent(todoDiagnostic);
        sendGeneration(streamId, "chat:todo", { streamId, snapshot: todo.snapshot });
      }
      const runtimeExtensionSnapshot = piAgentRuntimeExtensions.snapshotWithRevision();
      // Arbitrary runtime extensions remain outside the exact Bot catalog.
      // Only the explicitly admitted task extension and history recall enter
      // Bot prompts and schemas.
      const baseRuntimeExtensions: readonly PiAgentRuntimeExtension[] = preparedBotContext
        ? [
            ...(todoRuntimeExtension ? [todoRuntimeExtension] : []),
            // Journalless runs must not offer VCC recall over an empty
            // in-memory journal; history recall would be dishonest.
            ...(piJournalless ? [] : [recallExtension]),
            {
              id: "aiden.bot-runtime-authority",
              beforeProviderRequest: async ({ model: requestModel }) => {
                assertExactBotProviderDispatch(
                  {
                    provider: preparedBotContext.prepared.runtime.model.provider,
                    model: preparedBotContext.admission.authority.provider.sourceModelId,
                  },
                  { provider: requestModel.provider, model: requestModel.id },
                );
                await preparedBotContext.admission.revalidateBeforeEffect();
                return undefined;
              },
            },
          ]
        : [
            ...runtimeExtensionSnapshot.extensions,
            ...generationExtensions,
            ...(memoryExtension ? [memoryExtension] : []),
            // Journalless runs must not offer VCC recall over an empty
            // in-memory journal; history recall would be dishonest.
            ...(piJournalless ? [] : [recallExtension]),
          ];
      const toolsBeforeAdvisor = resolvePiAgentRuntimeStaticContributions(
        "",
        tools,
        baseRuntimeExtensions,
      ).tools;
      const advisorChooser: Pick<AdvisorExtensionInput, "requestQuestionnaire"> =
        shouldEnableAskUserQuestionExtension({
          usageSource: options.usageSource,
          assistantMode: authoritativeMode !== undefined,
          botBound: preparedBotContext !== undefined,
          rendererOwner: owner.id !== 0,
          remoteOwner: owner.kind === "remote",
          // The advisor's model chooser asks through the same prompt, so a
          // device that cannot show one gets no chooser.
          excluded:
            (options.excludeToolNames?.has(ASK_USER_QUESTION_TOOL_NAME) ?? false) ||
            options.questionPromptsUnavailable === true,
        })
          ? {
              requestQuestionnaire: (
                toolCallId: string,
                questions: Parameters<typeof questionnaires.request>[0]["questions"],
                requestSignal?: AbortSignal,
              ) =>
                questionnaires.request(
                  {
                    streamId,
                    toolCallId,
                    questions,
                    // The advisor picker falls back to its default model on
                    // timeout; only unattended owners get a deadline here.
                    timeoutMs: resolveAskUserQuestionTimeoutMs(undefined, {
                      unattended: owner.kind === "remote",
                    }),
                  },
                  currentOwnerDocumentId(),
                  requestSignal,
                ),
            }
          : {};
      const advisorExtension = await advisorRuntime.extensionForGeneration({
        scope: {
          usageSource: options.usageSource,
          mode: authoritativeMode,
          bot: preparedBotContext !== undefined,
          child: false,
          rendererOwner: declaresWindow,
          excluded: options.excludeToolNames?.has(ADVISOR_TOOL_NAME) ?? false,
        },
        executor: {
          providerId: runtime.provider.id,
          modelId: model.id,
          effort: thinkingLevel,
        },
        executorTools: toolsBeforeAdvisor,
        getLiveMessages: (toolCallId) =>
          candidate ? snapshotAdvisorRuntimeMessages(candidate.state, toolCallId) : [],
        // Whether this turn can show the chooser follows the device that sent
        // it; system says so for both cases and a turn note names this one.
        chooserByTurn: true,
        // A review by this chat's own model continues its last request, so it
        // reads the prefix that request cached.
        sideCallPrefix: () => chatSideCallPrefixes.latest(params.chatId),
        listCandidates: async () => advisorCandidatesFromProviders(await getConfiguredProviders()),
        ...advisorChooser,
      });
      const advisorTurnNote =
        advisorExtension && !advisorChooser.requestQuestionnaire
          ? ADVISOR_NO_CHOOSER_TURN_NOTE
          : "";
      const formFillNote = formFill ? formFillTurnNote(formFill) : "";
      const codemodeExtension: PiAgentRuntimeExtension | undefined = workspaceCodemodeEnabled({
        workspaceId,
        folderPath,
        bot: Boolean(preparedBotContext),
        mode: authoritativeMode,
        permission,
        excludeToolNames: options.excludeToolNames,
      })
        ? {
            id: "aiden.workspace-codemode",
            tools: [
              createPiCodemodeTool({
                tools: () => candidate?.getCallableTools() ?? [],
                executeTool: (parentId, name, args, requestSignal) => {
                  if (!candidate) throw new Error("The workspace runtime is not ready.");
                  return candidate.executeNestedToolCall(parentId, name, args, requestSignal);
                },
                settled: (requestSignal) => lateMcpDiscovery.settled(requestSignal),
              }),
              ...(!options.excludeToolNames?.has("tool_search")
                ? [
                    createPiToolDiscovery({
                      tools: () => candidate?.getCallableTools() ?? [],
                      isCallable: isPiCodemodeCallable,
                      settled: (requestSignal) => lateMcpDiscovery.settled(requestSignal),
                    }).toolSearch,
                  ]
                : []),
            ],
          }
        : undefined;
      const runtimeExtensions: readonly PiAgentRuntimeExtension[] = [
        ...baseRuntimeExtensions,
        ...(advisorExtension ? [advisorExtension] : []),
        ...(codemodeExtension ? [codemodeExtension] : []),
      ];
      const toolsWithRuntimeContributions = resolvePiAgentRuntimeStaticContributions(
        "",
        tools,
        runtimeExtensions,
      ).tools;
      const skillsEnabledForTurn = turnSettings.skillsEnabled !== false;
      // The branch, permission mode, memory and canvas system states are the
      // chat head's, journaled with it; a change since goes to the model as a
      // `<state_update>` after this turn's prompt, so system stays the cached
      // prefix. A skills-free turn reads a projection, not the journal, so it
      // states the current values and records no head. The approval gate
      // keeps enforcing the current mode, which the update names.
      // A fact the always-on cap pushed out is still approved, so it is not
      // a removal: the store is read for it only when the journal states a
      // fact the block lacks. A store that cannot be read confirms none of
      // them, so they are treated as removed.
      const currentChatState: ChatTurnState = await withApprovedMemoryFacts(
        {
          branch: git.branch ?? null,
          permission,
          ...extensionChatState(runtimeExtensions),
        },
        stateBranch,
        runtimeExtensions,
        (error) =>
          logger.warn(
            "memory",
            `Could not confirm approved memory facts for chat ${params.chatId} (${error instanceof Error ? error.name : "unknown error"}); facts outside the always-on block are treated as removed.`,
          ),
      );
      const chatStatePlan = planChatTurnState({
        journaled: skillsEnabledForTurn ? journaledChatState(stateBranch) : undefined,
        current: currentChatState,
        prompt: generationChat.messages.some((message) => message.role === "user"),
      });
      // From here on the turn reads the journal without the memory facts the
      // person removed or turned off: its model context, an in-turn
      // compaction's summary input, and history recall.
      // A compaction still scrubs those facts from its summary, so it reads
      // them from the journal as written.
      const journalWithForgottenFacts = piSession;
      piSession = withoutForgottenFactsSession(piSession, currentChatState);
      const headBranch = chatStatePlan.head.branch ?? undefined;
      const headPermission = chatStatePlan.head.permission;
      let hostPromptSkills: string | undefined;
      const baseSystemPrompt =
        authoritativeMode === "assistant" || authoritativeMode === "assistant-unattended"
          ? buildAssistantSystemPrompt({
              settingsPages: assistantSettingsPages({
                computerUse: hostPlatformCapabilities().computerUse,
                devices: devicesEnabled(),
                botComputers: hostPlatformCapabilities().botComputers,
                hooks: hostPlatformCapabilities().hooks,
                mcpServer: hostPlatformCapabilities().mcpServer,
                geminiLive: geminiLiveEnabled(),
              }),
              availableTools: toolsWithRuntimeContributions.map((tool) => tool.name),
              mcpToolNames: tools
                .filter((tool) => mcpAgentToolIdentity(tool) !== undefined)
                .map((tool) => tool.name),
              mcpServers: assistantMcpInventory.servers,
              mcpServerTotal: assistantMcpInventory.totalEnabledServers,
              mcpInventoryTruncated: assistantMcpInventory.truncated,
              mcpOmittedInvalidIdentities: assistantMcpInventory.omittedInvalidIdentities,
              unattended: authoritativeMode === "assistant-unattended",
            })
          : authoritativeMode === "assistant-automation"
            ? withUnattendedAssistantContract(
                await buildSystemPrompt(folderPath, headBranch, headPermission, false, false),
              )
            : await buildWorkspaceChatBasePrompt({
                folderPath,
                branch: headBranch,
                permission: headPermission,
                skillSnapshot,
                tools: toolsWithRuntimeContributions,
                noWorkspace,
              }).then(({ systemPrompt, skills }) => {
                hostPromptSkills = skills;
                return systemPrompt;
              });
      if (authoritativeBot && !preparedBotContext)
        throw new Error("Bot runtime authority was not prepared.");
      const assembly = assembleChatPrompt({
        basePrompt: baseSystemPrompt,
        ...(hostPromptSkills ? { baseSkills: hostPromptSkills } : {}),
        ...(authoritativeBot && preparedBotContext
          ? {
              bot: {
                definition: authoritativeBot,
                workspace: preparedBotContext.prepared.managedWorkspace,
                fileAuthority: botWorkspacePromptAuthority(preparedBotContext, botApprovedRoots),
              },
            }
          : {}),
        tools,
        resources: piResourcesForSkillSnapshot(skillSnapshot),
        extensions: withHeadChatState(runtimeExtensions, chatStatePlan.head),
        extensionRevision: runtimeExtensionSnapshot.revision,
        modelOptions: runtime.provider.modelMetadata?.[model.id]?.overrides,
        allowOnDemandTools: !preparedBotContext,
      });
      const modelContributions = assembly.contributions;
      const contextPromptSections = assembly.promptSections;
      const { deferredTools, onDemandTools, onDemandCallable } = assembly;
      let runtimeTools: AgentTool[] = assembly.toolsFor([], preloadedOnDemandTools);
      const runtimeContributions = {
        ...modelContributions,
        tools: runtimeTools,
      };
      const { systemPrompt } = assembly;
      // The prompt before its frozen-state tail gets its own cache breakpoint,
      // so a memory or canvas change leaves the tools and stable prompt cached.
      rememberStableHead(params.chatId, assembly.stableHead);
      // The MCP servers this turn may use, as a bounded section patched into the
      // transcript (never the base prompt), rendered once from the servers
      // admitted when the turn starts. A server that finishes discovery later is
      // callable through codemode and tool_search at once and joins the section
      // at the next generation, so the cached system prefix holds. An
      // unattended follow-up connects none of the chat's servers: it shows the
      // section the chat's last connected generation journaled, and a note
      // after its prompt says the servers cannot be reached.
      const mcpSectionJournal = piSession;
      const mcpServersSection = createChatMcpServersSection({
        inventory: () => candidate?.getCallableTools() ?? modelContributions.tools,
        declared: new Set(runtimeTools.map(({ name }) => name)),
        latePending: () => lateMcpDiscovery.pending(),
        journaled: journaledMcpServersSection(stateBranch),
        connectorsWithheld:
          !preparedBotContext && options.unattended === true && options.allowMcpTools === false,
      });
      // Activity shows MCP tools by their `server/tool` label, not the generated name.
      timeline.setToolLabels((toolName) =>
        mcpToolActivityLabel(candidate?.getCallableTools() ?? modelContributions.tools, toolName),
      );
      const compactionBudget = resolveCompactionModelBudget(
        compactionModelOverrides,
        model,
        compactionEngine,
      );
      const compactionInputReserveTokens = configuredCompactionReserveTokens(
        compactionModelOverrides,
        model,
        compactionEngine,
      );
      const mediaRoute = mediaRouteForModel(model);
      const generationContextOptions = {
        compactionReserveTokens: compactionInputReserveTokens,
        contextWindow: model.contextWindow,
        systemPrompt,
        tools: runtimeTools,
        supportsImages,
        supportsPdf,
        providerId: model.provider,
        modelId: model.id,
        retainsSystemUpdates: modelRetainsSystemUpdates(model),
        promptSections: contextPromptSections,
        deferredTools,
        mediaLimits: () => defaultMediaLimitStore.limitsFor(params.chatId, mediaRoute),
        // Every request drops removed memory facts and, after a compaction
        // inside the turn, states the current state again.
        // While the chat has a goal (until it is done or cleared), its
        // byte-stable reminder sits right after a compaction summary.
        prepareMessages: chatStateRequestMessages(
          chatStatePlan.head,
          currentChatState,
          goalTurnHooks().reminder(params.chatId),
        ),
      };
      assertGenerationContextCapacity(generationContextOptions);
      const onCompactionEvent = (event: PiCompactionEvent) => {
        if (event.type === "start") {
          cacheWarmer?.stop();
          activeCompactionStepId = timeline.compactionStarted();
          logger.info("pi", `Started ${event.reason} compaction for stream ${streamId}.`, {
            model: model.id,
          });
          return;
        }
        if (activeCompactionStepId) {
          timeline.compactionFinished(
            activeCompactionStepId,
            event.aborted ? "cancelled" : event.result ? "completed" : "failed",
            event.result,
            { stoppedByUser: event.aborted && generationStoppedByUser() },
          );
          activeCompactionStepId = undefined;
        }
        // A completed compaction makes the chat's next turn a SessionStart
        // `compact` turn, like Claude Code's compact source.
        if (chatHooks && event.result && !event.aborted) markWorkspaceChatCompacted(params.chatId);
        // Compaction rewrites the prefix on purpose: the next request is not
        // counted against the old one, and no side call continues it.
        if (event.result && !event.aborted) chatPromptPrefixCompacted(params.chatId);
        logger.info("pi", `Finished ${event.reason} compaction for stream ${streamId}.`, {
          aborted: event.aborted,
          tokensBefore: event.result?.tokensBefore,
          estimatedTokensAfter: event.result?.estimatedTokensAfter,
          willRetry: event.willRetry,
        });
        if (event.errorMessage) {
          logger.warn(
            "pi",
            `Compaction failed for stream ${streamId}.`,
            compactionFailureLogMetadata(event),
          );
        }
      };
      // The person can still see this turn: it was not stopped and its window
      // is open. Cache warming and background summaries run only then.
      const generationAttended = () => {
        const generation = active.get(streamId) ?? initializing.get(streamId);
        const liveOwner = currentOwner();
        return (
          !!generation &&
          generation.owner === liveOwner &&
          !generation.cancelRequested &&
          !generation.rendererDetached &&
          !liveOwner.isDestroyed()
        );
      };
      const approvedChatMemoryFacts = async () =>
        memoryExtension && (await memoryEnabledForChat(configStore, generationChat))
          ? approvedMemoryFactLines([memoryExtension])
          : [];
      // btw, the advisor and compaction continue the chat's last request.
      // Agent harnesses and Bot chats keep no such request.
      const keepsSideCallPrefix = !harnessProvider && preparedBotContext === undefined;
      const compactionOptions = {
        engine: compactionEngine,
        models: createPiCompactionModels(runtime, (message) => {
          spendingMeter.count(message);
          return usageStore.record(
            assistantUsageRecord({
              message,
              provider: runtime.provider,
              model,
              source: "compaction",
            }),
          );
        }),
        model,
        thinkingLevel,
        mediaLimits: defaultMediaLimitStore,
        mediaSessionId: params.chatId,
        journalMemoryFacts: async () =>
          memoryFactLinesInBranch(await journalWithForgottenFacts.getBranch()),
        settings: {
          ...DEFAULT_COMPACTION_SETTINGS,
          ...compactionBudget,
          enabled: piUpgradeCompactionEnabled && !harnessProvider,
        },
        signal: initialization.controller.signal,
        onEvent: onCompactionEvent,
        // A summary is the chat's cached prefix with the summary instruction
        // appended, so it reads the cache. Close to the trigger, an attended
        // turn within its spending limit writes it in the background, and
        // the compaction that comes due later stores it.
        ...(keepsSideCallPrefix
          ? {
              cachedPrefix: () => chatSideCallPrefixes.latest(params.chatId),
              approvedMemoryFacts: approvedChatMemoryFacts,
              precompute: {
                registry: chatCompactionPrecomputes,
                chatKey: params.chatId,
                allowed: async () =>
                  generationAttended() &&
                  canWarmForegroundChat({
                    enabled: true,
                    local: isLocalModelProvider(runtime.provider),
                    bot: Boolean(preparedBotContext),
                    owner,
                    usageSource: options.usageSource,
                    mode: authoritativeMode,
                  }) &&
                  (await precomputeWithinSpendingLimit(spending, spendingOwner, () =>
                    spendingMeter.settled(),
                  )),
              },
            }
          : {}),
        // PreCompact: every compaction inside a turn (threshold, overflow and
        // the emergency checkpoint) is "auto"; hook context becomes summary
        // instructions, bounded by each hook's timeout, and errors add none.
        // A chat with a PreCompact hook writes no background summary.
        ...(chatHooks ? preCompactCompactionOptions(chatHooks, "auto") : {}),
      };

      const currentUser = [...generationChat.messages]
        .reverse()
        .find((message) => message.role === "user");
      const priorVisibleMessages = currentUser
        ? generationChat.messages.filter((message) => message.id !== currentUser.id)
        : generationChat.messages;
      // SessionStart, then UserPromptSubmit, before the model sees the turn.
      // Their context is journaled right after the prompt as a hidden host
      // message (`hookContextMessage`, the server's shape too), so later
      // requests repeat it, and is never saved as the person's words. A SessionStart `continue: false`
      // or a refused prompt throws here, so the turn ends with no model call.
      // A retried prompt that was blocked before loses its mark, on
      // `currentUser` too, so the journal takes it in order below.
      hookTurnContext = await runPromptIntakeHooks({
        target: chatHooks?.target ?? { chatId: params.chatId },
        ...(chatHooks ? { dispatch: chatHooks.dispatch } : {}),
        hasPriorMessages: priorVisibleMessages.length > 0,
        prompt: currentUser,
        store: chatStore,
        ...(options.screenedPrompt ? { screenedPrompt: options.screenedPrompt } : {}),
        idempotencyKeys: { userPromptSubmit: `UserPromptSubmit:${params.chatId}:${streamId}` },
        signal: initialization.controller.signal,
        onStoreError: (message, error) => logger.error("hooks", message, error),
      });
      // Selective image hydration: read image bytes only for messages that will actually be
      // projected/synced or belong to the current prompt turn.
      const hasUnloadedImage = (message: ChatMessage): boolean =>
        message.attachments?.some(
          (attachment) =>
            attachment.kind === "image" &&
            attachment.data === undefined &&
            typeof attachment.sha256 === "string" &&
            attachment.sha256.length > 0,
        ) ?? false;
      const syncedMessageIds = skillsEnabledForTurn
        ? new Set(
            stateBranch.flatMap((entry) => {
              if (entry.type !== "custom" || entry.customType !== AIDEN_CHAT_MESSAGE_MARKER) {
                return [];
              }
              const chatMessageId = (entry.data as { chatMessageId?: unknown } | undefined)
                ?.chatMessageId;
              return typeof chatMessageId === "string" && chatMessageId.length > 0
                ? [chatMessageId]
                : [];
            }),
          )
        : undefined;
      const toHydrate: ChatMessage[] = [];
      for (const message of priorVisibleMessages) {
        if (isHookBlockedPrompt(message)) continue;
        if (skillsEnabledForTurn && syncedMessageIds?.has(message.id)) continue;
        if (hasUnloadedImage(message)) toHydrate.push(message);
      }
      if (currentUser && hasUnloadedImage(currentUser)) {
        toHydrate.push(currentUser);
      }
      let effectivePriorMessages = priorVisibleMessages;
      let effectiveCurrentUser = currentUser;
      if (toHydrate.length > 0) {
        const hydratedList = await chatStore.messagesWithImageData(toHydrate);
        const hydratedById = new Map(hydratedList.map((message) => [message.id, message] as const));
        effectivePriorMessages = priorVisibleMessages.map(
          (message) => hydratedById.get(message.id) ?? message,
        );
        if (effectiveCurrentUser) {
          effectiveCurrentUser = hydratedById.get(effectiveCurrentUser.id) ?? effectiveCurrentUser;
        }
      }

      // A forked chat's summary of where its source went after the fork
      // point sits right after the last copied message.
      const forkSummary = generationChat.forkedFrom?.summary;
      if (!skillsEnabledForTurn) {
        piSession = await projectVisibleHistoryWithoutSkills(
          piSession,
          effectivePriorMessages,
          model,
          forkSummary,
        );
      } else {
        await ensurePiForkSummary(
          piSession,
          effectivePriorMessages,
          forkSummary,
          model,
          supportsImages,
        );
      }
      const promptJournal = piSession;
      const contentOverrides = new Map<string, string>();
      if (currentUser && effectiveCurrentUser) {
        if (
          initialization.skillInvocation?.userMessageId === currentUser.id &&
          initialization.skillPrompt
        ) {
          if ((await configStore.getSettings()).skillsEnabled === false) {
            throw new Error(`Skills are disabled in ${settingsPathLabel("skills")}.`);
          }
          if (preparedBotContext) {
            const allowedSkill = skillSnapshot?.available.find(
              (skill) =>
                skill.name === initialization.skillInvocation?.provenance.name &&
                skill.source === initialization.skillInvocation.provenance.source,
            );
            if (!allowedSkill) {
              throw new Error("This skill is not enabled for this Bot chat.");
            }
            const expectedPrompt = formatPreparedSkillInvocation(
              allowedSkill,
              chatUserTextWithAttachments(
                effectiveCurrentUser.content,
                effectiveCurrentUser.attachments,
                SLASH_LIMITS.formattedInvocationBytes,
                effectiveCurrentUser.grabbedElements,
              ),
              workspaceId!,
              currentUser.id,
            ).formattedPrompt;
            if (expectedPrompt !== initialization.skillPrompt) {
              throw new Error("This Bot skill changed before generation started.");
            }
          }
          contentOverrides.set(currentUser.id, initialization.skillPrompt);
        }
      }
      journalContentOverrides = contentOverrides;
      await syncChatMessagesToPiSession(
        promptJournal,
        effectivePriorMessages,
        model,
        supportsImages,
      );
      // Visible history must precede the recovery boundary. Installing this at
      // app startup could put a recreated/rolled-back journal warning before
      // older ChatStore messages and let compaction discard the safety tail.
      const recoveryEffects = await piRuntimeEffectStore.listEffectsNeedingRecoveryByChat(
        params.chatId,
      );
      if (recoveryEffects.length > 0) {
        // A `child_chats` start Aiden quit in the middle of names the chats it
        // already made, so Resume finds them instead of starting more.
        await recordPiEffectRecoveryBoundary(promptJournal, recoveryEffects, async (pending) => {
          const starts = pending
            .filter((effect) => effect.toolName === CHILD_CHATS_TOOL_NAME)
            .map((effect) => effect.toolCallId);
          if (starts.length === 0) return undefined;
          const { childChats } = await import("./chat-orchestration/child-chats-main.js");
          return childChats.interruptedStarts(params.chatId, starts);
        });
        if (!piJournalless && recoveryEffects.length > 0) {
          await piRuntimeEffectStore.markRecoveryRecordedBatch(
            recoveryEffects.map((effect) => ({
              effectId: effect.effectId,
              operationId: effect.operationId,
              runId: effect.runId,
              chatId: effect.chatId,
            })),
          );
        }
      }
      if (!supportsPdf) {
        const pdfPayloads: string[] = [];
        for (const attachment of effectiveCurrentUser?.attachments ?? []) {
          if (attachment.kind === "document" && attachment.data) {
            pdfPayloads.push(attachment.data);
          }
        }
        const journalContext = await promptJournal.buildContext();
        for (const msg of journalContext.messages) {
          if ((msg.role === "user" || msg.role === "toolResult") && Array.isArray(msg.content)) {
            for (const part of msg.content) {
              if (part.type === "image" && part.mimeType === "application/pdf" && part.data) {
                pdfPayloads.push(part.data);
              }
            }
          }
        }
        if (pdfPayloads.length > 0) {
          await warmPdfTextCacheFromBase64(pdfPayloads);
        }
      }
      currentPromptMessage = effectiveCurrentUser
        ? chatMessageToPiMessage(
            effectiveCurrentUser,
            model,
            supportsImages,
            contentOverrides.get(effectiveCurrentUser.id),
            supportsPdf,
          )
        : undefined;
      // A keep-going goal the person just set: its kickoff note follows their
      // objective, once. A notice (a round's continuation) never carries it.
      const goalKickoffNote =
        currentPromptMessage && effectiveCurrentUser?.notice === undefined
          ? (goalTurnHooks().kickoff(params.chatId) ?? "")
          : "";
      // Context MCP apps set since the model last heard from them rides this prompt.
      const mcpAppsNote =
        currentPromptMessage && mcpAppsExtension ? await mcpAppsTurnNoteForChat(params.chatId) : "";
      turnFollowingMessages = currentPromptMessage
        ? [
            ...(hookTurnContext
              ? [hookContextMessage(hookTurnContext, currentPromptMessage.timestamp)]
              : []),
            ...(chatStatePlan.update ? [chatStatePlan.update(currentPromptMessage.timestamp)] : []),
            ...[
              turnNoteMessage(
                [
                  goalKickoffNote,
                  generativeUiTurnNote,
                  advisorTurnNote,
                  formFillNote,
                  mcpServersSection.turnNote,
                  mcpAppsNote,
                ],
                currentPromptMessage.timestamp,
              ),
            ].filter((note): note is AgentMessage => note !== undefined),
          ]
        : [];
      // One read of the journal's whole branch gives both the model context
      // and the run's starting taint. Outside content already in the
      // transcript taints the run from the start, including what a compaction
      // folded away.
      const journalBranch = await promptJournal.getBranch();
      // A rebuilt head is journaled in the same append as this turn's prompt
      // and its update, so a retried prompt the journal already holds skips
      // all three and the head is rebuilt next turn rather than recorded
      // without its update. A turn with no prompt journals it on its own.
      const headJournaling = chatHeadJournaling(chatStatePlan, {
        journaled: skillsEnabledForTurn,
        prompt: currentPromptMessage !== undefined,
      });
      for (const entry of headJournaling.alone)
        await promptJournal.appendCustomEntry(entry.customType, entry.data);
      let initialMessages = (await promptJournal.buildContext(journalBranch)).messages;
      if (onDemandTools) {
        // Tools this chat already loaded, called or was given stay declared
        // from the start, in the place an earlier run declared them.
        const declaredBefore = onDemandDeclaredOfBranch(journalBranch);
        runtimeTools = assembly.toolsFor(initialMessages, preloadedOnDemandTools, declaredBefore);
        generationContextOptions.tools = runtimeTools;
        // Record the list when it changed, so a preloaded tool the turn never
        // called (a /visualize turn's render_artifact) keeps its place on the
        // next turn instead of dropping out of the cached tool prefix.
        const declaredNow = onDemandDeclaredNames(runtimeTools, onDemandTools.onDemand);
        if (declaredNow.join("\n") !== declaredBefore.join("\n")) {
          await promptJournal.appendCustomEntry(ON_DEMAND_DECLARED_ENTRY, { names: declaredNow });
        }
        onDemandDeclaredRecord = {
          recorded: declaredNow,
          current: () => onDemandTools.declaredNames(),
        };
      }
      runTaint = new RunTaint({
        // A tainted lead's own words are not the person naming a site.
        personText: runTaintPersonText(generationChat.messages, {
          leadWordsTrusted: judgeTrusted(),
        }),
        history: runTaintHistoryOfRun({
          initialMessages,
          branch: journalBranch,
          messages: generationChat.messages,
        }),
        isConnectorTool: (name) => claimCheckOptions.isConnectorTool(name),
        // In a started chat, the lead's notice of this run's ending will quote outside content.
        onOutside: () => {
          void import("./chat-orchestration/links-main.js")
            .then(({ chatLinks }) => chatLinks.markChildTainted(params.chatId))
            .catch((error: unknown) =>
              logger.warn(
                "chat-orchestration",
                "Could not record that a started chat read outside content.",
                error,
              ),
            );
        },
      });
      if (leadTaintedRun) runTaint.markOutside();
      leadRunTaint.tainted = () => runTaint?.tainted === true;
      // A goal round works toward the objective the person set.
      const goalObjective =
        options.goalRound === true ? goalTurnHooks().objective(params.chatId) : undefined;
      approvalRequestText = ownerRequestText(
        generationChat.messages,
        currentUser,
        goalObjective ? { goalObjective } : {},
      );
      // A design turn's first request carries the canvas counts, journaled
      // after the history they follow (see `withJournaledCanvasStatusNote`).
      const canvasStatusLine = await enteredCanvasTools.initialStatusLine();
      if (canvasStatusLine !== undefined) {
        initialMessages = await withJournaledCanvasStatusNote(
          promptJournal,
          initialMessages,
          canvasStatusLine,
          Date.now(),
          (error) => logger.warn("pi", "Could not journal the design canvas status note.", error),
        );
      }
      // The head declares the chat's fixed tools; loaded tools are declared by
      // the system messages the journal kept, or appended before this prompt.
      const head = createInitialSystemMessage(
        systemPrompt,
        (onDemandTools ? assembly.headTools : runtimeTools).map(toToolDeclaration),
      );
      if (browserDiscovery) {
        // A discovery the journal holds keeps the browser tools from the first
        // step, outside the head, so the next response asks for nothing again.
        const prepared = await browserDiscovery.prepare({
          messages: initialMessages,
          tools: [...runtimeTools],
        });
        if (prepared.tools && prepared.tools.length !== runtimeTools.length) {
          runtimeTools = prepared.tools;
          generationContextOptions.tools = runtimeTools;
          initialMessages = prepared.messages;
        }
      }
      if (head) initialMessages = [head, ...initialMessages];
      if (agentsInstructions) {
        const prepared = await agentsInstructions.apply(
          {
            messages: initialMessages,
            tools: [...runtimeTools],
          },
          initialization.controller.signal,
        );
        initialMessages = prepared.messages;
        updateGenerationContextOptions(generationContextOptions, prepared);
      }
      {
        const prepared = mcpServersSection.apply({
          messages: initialMessages,
          tools: [...runtimeTools],
        });
        if (prepared.messages !== initialMessages) {
          initialMessages = prepared.messages;
          updateGenerationContextOptions(generationContextOptions, prepared);
        }
        await mcpServersSection.record(mcpSectionJournal);
      }
      // Register once the transcript carries AGENTS.md, so the profile's
      // instruction baseline matches the prompt it captured.
      rememberChatContextProfile(params.chatId, generationContextOptions, {
        instructionRoots: agentsInstructionRoots,
        permission,
        toolsDisabled: runtime.provider.modelMetadata?.[model.id]?.overrides?.toolCall === false,
      });
      initialization.skillInvocation = undefined;
      initialization.skillPrompt = undefined;
      const agentRuntimeOptions = buildAgentRuntimeOptions(params.chatId, runtime);
      let attendedToolRecoveryRequested = false;
      if (
        canWarmForegroundChat({
          enabled: cacheWarmingEnabled,
          local: isLocalModelProvider(runtime.provider),
          bot: Boolean(preparedBotContext),
          owner,
          usageSource: options.usageSource,
          mode: authoritativeMode,
        })
      ) {
        cacheWarmer = new PiCacheWarmer({
          signal: initialization.controller.signal,
          documentId: owner.documentId,
          enabled: async () => (await configStore.getSettings()).cacheWarmingEnabled === true,
          isCurrent: generationAttended,
          resolveRuntime: (signal) =>
            resolveModelRuntime(params.providerId, params.model, signal, params.chatId),
          recordUsage: async (message, freshRuntime) => {
            chatPromptCacheTelemetry.observeWarm(params.chatId, message);
            spendingMeter.count(message);
            await usageStore.record(
              assistantUsageRecord({
                message,
                provider: freshRuntime.provider,
                model: freshRuntime.model,
                source: "cache-warm",
              }),
            );
          },
          // The same gate as compaction precompute: a reply that took the
          // chat or Bot past its limit leaves nothing more to send.
          withinSpendingLimit: () =>
            precomputeWithinSpendingLimit(spending, spendingOwner, () => spendingMeter.settled()),
          // Forgetting a fact or turning memory off writes nothing to the
          // chat, so each refresh confirms the facts its request states.
          approvedMemoryFacts: approvedChatMemoryFacts,
          // A warming read restarts the provider's cache lifetime without a
          // new projection, so the countdown is re-sent from that request.
          onCacheRefreshed: (requestStartedAt) => {
            rememberPromptCacheRefresh(params.chatId, {
              provider: model.provider,
              model: model.id,
              requestStartedAt,
            });
            const pressure = lastContextPressure;
            if (!pressure?.promptCache) return;
            lastContextPressure = {
              ...pressure,
              promptCache: { ...pressure.promptCache, lastRequestAt: requestStartedAt },
            };
            // Once the reply has settled the stream is gone; the window that
            // still shows the chat gets the countdown directly.
            if (active.has(streamId) || initializing.has(streamId)) {
              sendGeneration(streamId, "chat:context-pressure", {
                streamId,
                chatId: params.chatId,
                pressure: lastContextPressure,
              });
            } else if (!owner.isDestroyed()) {
              owner.send("chat:context-pressure", {
                streamId,
                chatId: params.chatId,
                pressure: lastContextPressure,
              });
            }
          },
        });
        // A closed window ends the warmer at once rather than at its next refresh.
        const warmer = cacheWarmer;
        warmer.onDispose(owner.onInvalidated(() => warmer.dispose()));
      }
      // This reply replaces whatever an earlier reply left warming.
      adoptChatCacheWarmer(params.chatId, cacheWarmer);
      initialization.stopCacheWarming = () => cacheWarmer?.dispose();
      const realStream = agentRuntimeOptions.streamFn!;
      // Prompt-cache miss attribution sees each request as sent; it keeps
      // section hashes only and logs labels, never content.
      const measuredStream = withPromptCacheTelemetry(realStream, {
        telemetry: chatPromptCacheTelemetry,
        chatKey: params.chatId,
        onMiss: (report) => {
          logger.debug("prompt-cache", `${formatPromptCacheMissLog(report)} stream=${streamId}`);
          const pressure = lastContextPressure;
          if (!pressure) return;
          lastContextPressure = {
            ...pressure,
            lastCacheMiss: { source: report.source, at: report.at },
          };
          sendGeneration(streamId, "chat:context-pressure", {
            streamId,
            chatId: params.chatId,
            pressure: lastContextPressure,
          });
        },
        onMissCleared: () => {
          const pressure = lastContextPressure;
          if (!pressure?.lastCacheMiss) return;
          const { lastCacheMiss: _cleared, ...rest } = pressure;
          lastContextPressure = rest;
          sendGeneration(streamId, "chat:context-pressure", {
            streamId,
            chatId: params.chatId,
            pressure: lastContextPressure,
          });
        },
        onError: (error) =>
          logger.debug(
            "prompt-cache",
            `Could not attribute a prompt-cache miss for stream ${streamId}.`,
            error,
          ),
      });
      // btw and the same-model advisor continue the chat's last request, so
      // they read the cache this request writes. Agent harnesses and Bot
      // chats have no side calls, so their requests are not kept. A side
      // call reads the store again: a request stating a memory fact the
      // person has since removed or turned off is not continued.
      const prefixedStream = keepsSideCallPrefix
        ? withSideCallPrefixLedger(measuredStream, {
            ledger: chatSideCallPrefixes,
            chatKey: params.chatId,
            approvedMemoryFacts: approvedChatMemoryFacts,
            ...(workspaceRevision ? { workspaceRevision } : {}),
          })
        : measuredStream;
      const warmedStream = cacheWarmer
        ? withPiCacheWarming(prefixedStream, cacheWarmer)
        : prefixedStream;
      // A retry can wait while the chat's balance or limit changes. Check it
      // again at dispatch, after waiting and before starting the provider call.
      const observedStream: typeof realStream = harnessProvider
        ? warmedStream
        : spendingMeter.wrap(
            withUsageLimitWait(warmedStream, {
              ...usageLimits.streamOptions(
                { kind: "chat", id: params.chatId },
                runtime.provider.label,
              ),
              beforeSendRefusal: async () => {
                await spendingMeter.settled();
                dispatchSpendingRefusal = await spending.refusal(spendingOwner);
                return dispatchSpendingRefusal;
              },
            }),
          );
      const { streamFn: requestStream, retention: promptCacheRetention } = chatTurnPromptCache(
        {
          longPromptCacheRetention,
          agentHarness: Boolean(harnessProvider),
          bot: Boolean(preparedBotContext),
          usageSource: options.usageSource,
          mode: authoritativeMode,
          ownerKind: owner.kind,
        },
        observedStream,
        model,
      );
      rememberPromptCacheRetention(params.chatId, {
        provider: model.provider,
        model: model.id,
        retention: promptCacheRetention,
      });
      const promptCacheTtl = promptCacheTtlMs(model, promptCacheRetention);
      const hooksExtension = chatHooks?.runtimeExtension({
        promptTimestamp: () =>
          currentPromptMessage && "timestamp" in currentPromptMessage
            ? currentPromptMessage.timestamp
            : undefined,
        // A turn with a new prompt journals its context right after the prompt
        // (`turnFollowingMessages`); only a turn without one adds it to its own
        // requests.
        turnContext: () => (currentPromptMessage ? undefined : hookTurnContext),
        inputContext: hookInputContexts.lookup,
        hasInputContext: hookInputContexts.hasAny,
      });
      candidate = new PiAgentRuntimeHarness({
        contributions: {
          ...runtimeContributions,
          tools: runtimeTools,
          ...(hooksExtension
            ? { extensions: [...runtimeContributions.extensions, hooksExtension] }
            : {}),
        },
        deferredTools,
        contextPromptSections,
        // Servers that finished discovery after the turn started stay behind
        // codemode / tool_search too, under the same exclusions.
        ...(runtimeTools.some((tool) => tool.name === "codemode")
          ? {
              lateDeferredTools: () => [
                ...lateMcpDiscovery
                  .tools()
                  .filter((tool) => !options.excludeToolNames?.has(tool.name)),
                ...onDemandCallable,
                // Canvas tools held until the person entered design mode mid-reply.
                ...enteredCanvasTools.deferred(),
              ],
            }
          : {}),
        models: runtime.models,
        identity: {
          runId: streamId,
          sessionId: params.chatId,
          lane: "foreground",
        },
        onFault: ({ source, extensionId }) => {
          logger.warn(
            "pi",
            `Pi runtime fault (${source}${extensionId ? `:${extensionId}` : ""}) for stream ${streamId}.`,
          );
        },
        onContextProjection: (projection, projectionOptions) => {
          // The harness keeps these options current with host-disclosed tool
          // and prompt updates, so ambient reads reuse the live profile.
          rememberChatContextProfile(params.chatId, projectionOptions, {
            instructionRoots: agentsInstructionRoots,
            permission,
            toolsDisabled:
              runtime.provider.modelMetadata?.[model.id]?.overrides?.toolCall === false,
          });
          const lastCacheMiss = lastPromptCacheMiss(params.chatId);
          lastContextPressure = {
            ...chatContextPressureFromProjection(projection, projectionOptions),
            ...(lastCacheMiss ? { lastCacheMiss } : {}),
            // Projections are emitted as each request is prepared, so the
            // cache window restarts now for models that declare one.
            ...(promptCacheTtl > 0
              ? { promptCache: { ttlMs: promptCacheTtl, lastRequestAt: Date.now() } }
              : {}),
          };
          sendGeneration(streamId, "chat:context-pressure", {
            streamId,
            chatId: params.chatId,
            pressure: lastContextPressure,
          });
        },
        ...agentRuntimeOptions,
        streamFn: requestStream,
        convertToLlm,
        ...(harnessProvider
          ? {}
          : {
              transformContext: createGenerationContextTransform(
                generationContextOptions,
                (result) => {
                  logger.info("pi", `Compacted generation context for stream ${streamId}.`, {
                    model: model.id,
                    estimatedTokensBefore: result.estimatedTokensBefore,
                    estimatedTokensAfter: result.estimatedTokensAfter,
                    inputBudgetTokens: result.inputBudgetTokens,
                    truncatedToolResults: result.truncatedToolResults,
                    compactedToolResults: result.compactedToolResults,
                    reducedAssistantPayloads: result.reducedAssistantPayloads,
                    removedHistoryMessages: result.removedHistoryMessages,
                    removedCurrentTurnMessages: result.removedCurrentTurnMessages,
                    usedContextFallback: result.usedContextFallback,
                  });
                },
              ),
            }),
        durability: {
          session: promptJournal,
          durableSections: [CANVAS_STATUS_SECTION, DESIGN_PAGE_INSPECT_SECTION],
          compaction: compactionOptions,
          compactionReserveTokens: compactionInputReserveTokens,
          signal: initialization.controller.signal,
          effects: { store: piRuntimeEffectStore, chatId: params.chatId },
          beforeQueuedUser: async (message, signal) => {
            if (
              message.role !== "user" ||
              typeof message.content !== "string" ||
              !message.content.trim()
            ) {
              throw new Error("Queued guidance must contain text.");
            }
            // ChatStore writes are not abortable; never start one after Stop.
            if (signal.aborted) throw new Error("The response stopped before guidance was saved.");
            const chat = await chatStore.appendMessage(
              params.chatId,
              { role: "user", content: message.content, model: params.model },
              {
                ...generationModelMeta(params, options.keepChatModel),
                expectedWorkspaceId: initialization.workspaceId,
              },
            );
            const visible = chat.messages[chat.messages.length - 1];
            if (!visible || visible.role !== "user") {
              throw new Error("Queued guidance was not saved in the visible chat.");
            }
            return visible.id;
          },
          ...(effectiveCurrentUser
            ? {
                appendInput: async (_session, _message, following) => {
                  await syncChatMessagesToPiSession(
                    promptJournal,
                    [effectiveCurrentUser],
                    model,
                    supportsImages,
                    contentOverrides,
                    new Map([[effectiveCurrentUser.id, following]]),
                    new Map([[effectiveCurrentUser.id, headJournaling.withPrompt]]),
                  );
                },
              }
            : {}),
          onJournalError: (error) => {
            // A Stop-interrupted write may still land, so the turn is recovered
            // from the visible chat either way. Only a real failure is an error.
            piJournalHealthy = false;
            if (isPiManagedCancellationError(error)) {
              if (!piJournalStopNoted) {
                piJournalStopNoted = true;
                logger.info(
                  "pi",
                  `Stop interrupted Pi session writes for stream ${streamId}; the visible turn will be recovered.`,
                );
              }
              return;
            }
            logger.error(
              "pi",
              `Could not append Pi session messages for stream ${streamId}.`,
              error,
            );
          },
        },
        initialState: {
          systemPrompt,
          model,
          thinkingLevel,
          tools: [...runtimeTools],
          messages: initialMessages,
        },
        // Durable compaction can replace the prepared transcript before dispatch.
        // Reconcile deferred tool results against the actual provider request.
        prepareRequest: chatBatch
          ? async ({ context }) => ({ context: chatBatch.context(context) })
          : undefined,
        finishTurn: attendedAssistant
          ? endRunAfterIgnoredToolRecovery(() => attendedToolRecoveryRequested)
          : chatBatch?.finishTurn,
        spendingLimitReached: harnessProvider
          ? undefined
          : async () => {
              await spendingMeter.settled();
              return Boolean(await spending.block(spendingOwner).catch(() => undefined));
            },
        prepareNextTurnWithContext: createPiTurnContextPreparation({
          generationOptions: generationContextOptions,
          attended: attendedAssistant,
          prepareContext: async (context, requestSignal) => {
            let prepared = await prepareCustomModelToolContext(
              context,
              browserDiscovery || onDemandTools
                ? async (current) => {
                    const withBrowser = browserDiscovery
                      ? await browserDiscovery.prepare(current)
                      : current;
                    return onDemandTools ? onDemandTools.prepare(withBrowser) : withBrowser;
                  }
                : undefined,
              runtime.provider.modelMetadata?.[model.id]?.overrides,
            );
            prepared = await enteredCanvasTools.prepare(prepared, requestSignal);
            if (agentsInstructions)
              prepared = await agentsInstructions.apply(prepared, requestSignal);
            return mcpServersSection.apply(prepared);
          },
          onRecovery: () => {
            attendedToolRecoveryRequested = true;
            logger.warn(
              "pi",
              `Stopped attended Assistant tool retries for stream ${streamId} and requested a text-only recovery.`,
            );
          },
        }),
        // Computer Use asks once per chat. Folder mutations pause in "ask" mode.
        beforeToolCall: async (context, signal) => {
          timeline.toolStarted(context.toolCall.id, context.toolCall.name, context.args);
          let summary: string;
          let approvalDetails: ToolApprovalDetails | undefined;
          let formFillApproval: FormFillApprovalDescriptor | undefined;
          /** What an allowed workspace_artifact card covers (see `workspaceArtifactCallApproval`). */
          let artifactApprovalDigest: string | undefined;
          /** The resolved command a workspace_artifact run card shows. */
          let artifactApprovalPreview: ToolApprovalPreview | undefined;
          let attendedScheduleApproval = false;
          let browserFileApproval: PreparedBrowserFile | undefined;
          let browserActionApproval: BrowserToolApproval | undefined;
          let scopedRuleTarget: ToolApprovalRuleTarget | undefined;
          let callWorkspaceIdentity: WorkspaceApprovalIdentity | undefined;
          let matchedRememberedTarget: ToolApprovalRuleTarget | undefined;
          /** A Mac card's "Allow in this workspace" grant, when the card offers it. */
          let macGrantOffer: MacGrantClass | undefined;
          /** In Ask, Auto would hand this call to the judge: the card may offer Auto. */
          let autoWouldJudge = false;
          // The approval mode and Mac grants now, and what this call reaches
          // (plan §3.2): a connector's real name and declared hint, and
          // whether it is a new destination after outside content.
          const runApproval =
            usesApprovalModes && workspaceId
              ? await currentWorkspaceApproval(configStore, workspaceId, approvalCeiling).catch(
                  (error: unknown) => {
                    logger.warn("pi", "Could not read the approval mode; asking as in Ask.", error);
                    return {
                      mode: "ask" as const,
                      macGrants: new Set<MacGrantClass>(),
                      customized: false,
                      chatOnly: false,
                      legacyFull: false,
                    };
                  },
                )
              : undefined;
          const calledTool = context.context.tools?.find(
            (tool) => tool.name === context.toolCall.name,
          );
          const calledMcp = calledTool ? mcpAgentToolIdentity(calledTool) : undefined;
          const taintCall = {
            toolName: context.toolCall.name,
            args: context.args,
            ...(calledMcp ? { connectorId: calledMcp.serverId } : {}),
          };
          // PreToolUse hooks (docs/hooks.md): deny blocks,
          // ask forces a card without a remember offer, and allow may only skip
          // a card a remembered approval scope could already skip.
          let hookAsk: string | undefined;
          let hookAllow = false;
          const blockToolCall = (reason: string) => {
            if (!signal?.aborted) {
              deniedToolCalls.add(context.toolCall.id);
              timeline.toolFinished(context.toolCall.id, "blocked");
            }
            return { block: true, reason };
          };
          const runPreToolUseHooks = async () => {
            if (!chatHooks) return undefined;
            const hook = await chatHooks.preToolUse({
              toolCallId: context.toolCall.id,
              toolName: context.toolCall.name,
              args: context.args,
              tools: context.context.tools,
              signal,
            });
            if (hook.kind === "block") {
              return blockToolCall(hook.reason);
            }
            if (hook.kind === "ask") hookAsk = hook.reason;
            else if (hook.kind === "allow") hookAllow = true;
            return undefined;
          };
          const hookVerdict = (): "ask" | "allow" | undefined =>
            hookAsk ? "ask" : hookAllow ? "allow" : undefined;
          const notifyApprovalWaiting = () =>
            chatHooks?.notify(
              `Aiden needs your permission to use ${context.toolCall.name}`,
              "permission_prompt",
            );
          // A tool the chat declares in every turn but this turn cannot run is
          // refused before hooks, approvals or the call itself.
          const turnRefusal = turnToolRefusal(context.toolCall.name, context.args);
          if (turnRefusal) {
            return blockToolCall(turnRefusal);
          }
          // Computer Use and Form Fill check the chat's access first.
          if (
            context.toolCall.name !== COMPUTER_USE_TOOL_NAME &&
            context.toolCall.name !== FORM_FILL_TOOL_NAME
          ) {
            const hookBlock = await runPreToolUseHooks();
            if (hookBlock) return hookBlock;
          }
          if (
            context.toolCall.name === "browser_open" ||
            context.toolCall.name === "browser_navigate"
          ) {
            try {
              const file = browserLocalFileRequest(
                context.toolCall.name,
                context.args as Record<string, unknown>,
              );
              if (file && workspaceId) {
                const { browserFileService } = await import("./browser/files.js");
                browserFileApproval = await browserFileService.prepare(workspaceId, file.path, {
                  assetPaths: file.assetPaths,
                  signal,
                });
                if (!browserFileApproval.requiresApproval)
                  browserFileApprovals.set(context.toolCall.id, browserFileApproval);
              }
            } catch (error) {
              deniedToolCalls.add(context.toolCall.id);
              timeline.toolFinished(context.toolCall.id, "blocked");
              return {
                block: true,
                reason: error instanceof Error ? error.message : "Local preview access failed.",
              };
            }
          }
          let approvedScheduleMcpBindings: import("./types.js").ScheduledMcpServerBinding[] = [];
          if (context.toolCall.name === COMPUTER_USE_TOOL_NAME) {
            const blockComputerUse = (reason: string) => {
              if (!signal?.aborted) {
                deniedToolCalls.add(context.toolCall.id);
                timeline.toolFinished(context.toolCall.id, "blocked");
              }
              return { block: true, reason };
            };
            if (!computerUse) {
              return blockComputerUse("Computer Use is not enabled for this response.");
            }
            const access = await authorizeComputerUseAccess(
              context.toolCall.id,
              signal,
              runApproval?.mode,
            );
            if (!access.allowed) return blockComputerUse(access.reason);
            const hookBlock = await runPreToolUseHooks();
            if (hookBlock) return hookBlock;
            const computerUseDecision = workspaceToolApproval({
              toolName: context.toolCall.name,
              args: context.args,
              permission,
              hook: hookVerdict(),
            }).decision;
            if (computerUseDecision.outcome === "ask") {
              // A hook asked: this one action needs its own card.
              const toolCallId = timeline.publicToolCallId(context.toolCall.id);
              if (!toolCallId)
                return blockComputerUse("The tool approval step was not initialized.");
              timeline.toolAwaitingApproval(context.toolCall.id);
              notifyApprovalWaiting();
              const hookOutcome = await approvals.request(
                {
                  streamId,
                  toolCallId,
                  toolName: context.toolCall.name,
                  summary: `${summarizeToolCall(context.toolCall.name, context.args)}\n\n${hookAsk}`,
                  ...(() => {
                    const effect = toolCallApprovalEffect(context.toolCall.name, context.args);
                    return effect ? { effect } : {};
                  })(),
                },
                signal,
                currentOwnerDocumentId(),
              );
              if (hookOutcome !== "allowed") {
                return blockComputerUse(toolApprovalBlockReason(hookOutcome, false));
              }
            }
            // The chat is allowed, so input actions run without a per-action card.
            try {
              await authorizeAllowedComputerUseAction(
                computerUse,
                context.toolCall.id,
                context.args as ComputerUseArgs,
                signal,
              );
            } catch (error) {
              return blockComputerUse(
                error instanceof Error ? error.message : "Computer Use rejected this action.",
              );
            }
            timeline.toolRunning(context.toolCall.id);
            return undefined;
          } else if (context.toolCall.name === FORM_FILL_TOOL_NAME) {
            if (!formFill) {
              deniedToolCalls.add(context.toolCall.id);
              timeline.toolFinished(context.toolCall.id, "blocked");
              return {
                block: true,
                reason: "The Form Fill Specialist is not enabled or its model is not ready.",
              };
            }
            // Form Fill drives the computer, so it needs the same chat access.
            const access = await authorizeComputerUseAccess(
              context.toolCall.id,
              signal,
              runApproval?.mode,
            );
            if (!access.allowed) {
              if (!signal?.aborted) {
                deniedToolCalls.add(context.toolCall.id);
                timeline.toolFinished(context.toolCall.id, "blocked");
              }
              return { block: true, reason: access.reason };
            }
            // Form Fill always shows its card; a hook's ask adds its reason there.
            const hookBlock = await runPreToolUseHooks();
            if (hookBlock) return hookBlock;
            try {
              const descriptor = await formFill.approvalFor(context.args, signal);
              formFillApproval = descriptor;
              summary = descriptor.summary;
              approvalDetails = descriptor.details;
            } catch (error) {
              deniedToolCalls.add(context.toolCall.id);
              timeline.toolFinished(context.toolCall.id, "blocked");
              return {
                block: true,
                reason:
                  error instanceof Error ? error.message : "Form fill could not prepare a plan.",
              };
            }
          } else {
            const createScheduleApproval =
              context.toolCall.name === SCHEDULE_TOOL_NAME &&
              scheduleToolRequiresApproval(context.args);
            const editScheduleApproval = context.toolCall.name === EDIT_AUTOMATION_TOOL_NAME;
            const scheduleApproval = createScheduleApproval || editScheduleApproval;
            let artifactApproval: WorkspaceArtifactCallApproval | undefined;
            if (context.toolCall.name === WORKSPACE_ARTIFACT_TOOL_NAME && workspaceId) {
              try {
                artifactApproval = await workspaceArtifactCallApproval(context.args, {
                  workspaceId,
                  hasFolder: Boolean(folderPath),
                  permission: permission === "read-only" ? "none" : permission,
                  store: workspaceArtifactStore,
                });
              } catch (error) {
                deniedToolCalls.add(context.toolCall.id);
                timeline.toolFinished(context.toolCall.id, "blocked");
                return {
                  block: true,
                  reason:
                    error instanceof Error
                      ? error.message
                      : "The artifact could not be read for approval.",
                };
              }
            }
            if (artifactApproval?.required) {
              artifactApprovalDigest = artifactApproval.digest;
              artifactApprovalPreview = artifactApproval.preview;
            }
            attendedScheduleApproval = scheduleApproval && attendedAssistant;
            let preparedStandardScheduleSummary: string | undefined;
            // Settings → Approvals: the rule for this tool, connected app or
            // site. Every run reads it, since a Block applies wherever this
            // gate runs; the gate input keeps Allow and Ask to runs with a
            // mode that aren't Bot-bound (a Bot-bound turn answers to its Bot).
            const pageHost = await workspaceRuleHost(
              context.toolCall.name,
              context.args,
              async () => {
                if (!workspaceId) return undefined;
                const { browserService } = await import("./browser/service.js");
                const args = context.args as Record<string, unknown>;
                const tabId =
                  typeof args.tabId === "string"
                    ? args.tabId
                    : browserSelection.initialized
                      ? browserSelection.tabId
                      : ((await browserService.getState(workspaceId, params.chatId)).activeTabId ??
                        undefined);
                return tabId
                  ? browserService.getApprovalTarget(workspaceId, tabId, params.chatId).url
                  : undefined;
              },
            );
            const pageRuleOwner = {
              ...(workspaceId ? { workspaceId } : {}),
              ...(preparedBotContext
                ? { botId: preparedBotContext.admission.authority.botId }
                : {}),
            };
            const ownPageRule = await pageRuleFor({
              ...(calledMcp
                ? { connector: { serverId: calledMcp.serverId, tool: calledMcp.toolName } }
                : { tool: context.toolCall.name }),
              ...(pageHost ? { host: pageHost } : {}),
              ...pageRuleOwner,
            });
            // A call that also writes a workspace file (generate_image with
            // savePath) answers to write_file's Block or Ask as well; interactive
            // terminal_panel shell actions answer to run_command's Block or Ask rules too.
            const fileWriteTool = calledMcp
              ? undefined
              : fileWriteRuleTool(context.toolCall.name, context.args);
            const terminalShellRuleTool =
              !calledMcp &&
              context.toolCall.name === "terminal_panel" &&
              terminalPanelRequiresApproval(context.toolCall.name, context.args)
                ? "run_command"
                : undefined;
            let pageRule = fileWriteTool
              ? stricterPageRule(
                  ownPageRule,
                  await pageRuleFor({ tool: fileWriteTool, ...pageRuleOwner }),
                )
              : ownPageRule;
            if (terminalShellRuleTool) {
              pageRule = stricterPageRule(
                pageRule,
                await pageRuleFor({ tool: terminalShellRuleTool, ...pageRuleOwner }),
              );
            }
            if (
              !preparedBotContext &&
              APPROVAL_TOOL_NAMES.has(context.toolCall.name) &&
              workspaceId &&
              folderPath &&
              (parentWorkspaceIdentity !== undefined ||
                permission === "ask" ||
                (runApproval !== undefined && runApproval.mode !== "never"))
            ) {
              try {
                const current = await configStore.getWorkspace(workspaceId);
                if (
                  !current ||
                  current.folderPath !== folderPath ||
                  current.permission === "none"
                ) {
                  throw new Error("The approved workspace changed. Start a new response.");
                }
                await assertManagedWorktreeAdmission(current);
                callWorkspaceIdentity = await captureWorkspaceApprovalIdentity(current.folderPath);
                if (
                  parentWorkspaceIdentity &&
                  !sameWorkspaceApprovalIdentity(callWorkspaceIdentity, parentWorkspaceIdentity)
                ) {
                  throw new Error("The generation's approved workspace folder changed.");
                }
              } catch {
                deniedToolCalls.add(context.toolCall.id);
                timeline.toolFinished(context.toolCall.id, "blocked");
                return {
                  block: true,
                  reason:
                    "The approved workspace folder changed. Start a new response and review it again.",
                };
              }
            }
            const workspaceGateInput = {
              toolName: context.toolCall.name,
              args: context.args,
              permission,
              hook: hookVerdict(),
              botBound: Boolean(preparedBotContext),
              botMutating: botMutatingToolNames.has(context.toolCall.name),
              artifactRequired: artifactApproval?.required === true,
              browserFileRequired: browserFileApproval?.requiresApproval === true,
              workspaceId,
              ...(callWorkspaceIdentity ? { workspaceIdentity: callWorkspaceIdentity } : {}),
              ...(runApproval
                ? {
                    approval: { mode: runApproval.mode, macGrants: runApproval.macGrants },
                    ...(runJudgeAvailable({ harnessProvider, leadRequestTrusted: judgeTrusted() })
                      ? { judgeAvailable: true }
                      : {}),
                    ...(calledMcp && !preparedBotContext
                      ? {
                          connector: {
                            remoteName: calledMcp.toolName,
                            ...declaredReadOnlyHint(
                              calledTool
                                ? mcpAgentToolDescriptor(calledTool)?.annotations
                                : undefined,
                            ),
                          },
                        }
                      : {}),
                    ...(runTaint?.isNewDestination(taintCall) ? { newDestination: true } : {}),
                  }
                : {}),
              ...(pageRule ? { pageRule } : {}),
            };
            let workspaceGate = workspaceToolApproval(workspaceGateInput);
            // Only the parent's plain workspace tools can be remembered, and
            // never for Bot-bound turns whose authority is policy-owned.
            // A hook's ask never offers or uses a remembered approval.
            if (workspaceGate.readsRemembered) {
              let remembered: "chat" | "always" | undefined;
              try {
                remembered = await toolApprovalRules.match(
                  params.chatId,
                  workspaceGate.readsRemembered,
                );
              } catch (error) {
                logger.warn(
                  "pi",
                  "Could not read remembered tool approvals; asking instead.",
                  error,
                );
              }
              if (remembered) {
                matchedRememberedTarget = workspaceGate.readsRemembered;
                workspaceGate = workspaceToolApproval({ ...workspaceGateInput, remembered });
              }
            }
            if (workspaceGate.readsJudge) {
              // Auto: one short call on the chat's model. It passes or defers;
              // anything but a clear pass shows the card.
              const verdict = await (
                await runApprovalJudge()
              ).judge(
                {
                  effect:
                    toolCallApprovalEffect(context.toolCall.name, context.args) ??
                    `${context.toolCall.name}\u0000${context.toolCall.id}`,
                  action: approvalJudgeAction(
                    context.toolCall.name,
                    context.args,
                    summarizeToolCall(context.toolCall.name, context.args),
                  ),
                  request: approvalRequestText,
                },
                signal,
              );
              workspaceGate = workspaceToolApproval({
                ...workspaceGateInput,
                judge: verdict.verdict,
              });
              if (workspaceGate.readsRemembered) {
                let remembered: "chat" | "always" | undefined;
                try {
                  remembered = await toolApprovalRules.match(
                    params.chatId,
                    workspaceGate.readsRemembered,
                  );
                } catch (error) {
                  logger.warn(
                    "pi",
                    "Could not read remembered tool approvals; asking instead.",
                    error,
                  );
                }
                if (remembered) matchedRememberedTarget = workspaceGate.readsRemembered;
                workspaceGate = workspaceToolApproval({
                  ...workspaceGateInput,
                  judge: verdict.verdict,
                  ...(remembered ? { remembered } : {}),
                });
              }
            }
            const workspaceDecision = workspaceGate.decision;
            if (workspaceDecision.outcome === "block" && workspaceDecision.reason === "rule") {
              deniedToolCalls.add(context.toolCall.id);
              timeline.toolFinished(context.toolCall.id, "blocked");
              return {
                block: true,
                reason: `A Block rule in ${settingsPathLabel("approvals")} stops this. Do not try it another way.`,
              };
            }
            if (workspaceDecision.outcome === "allow") {
              if (
                workspaceDecision.via === "remembered" &&
                matchedRememberedTarget &&
                !signal?.aborted
              ) {
                try {
                  const current = await configStore.getWorkspace(
                    matchedRememberedTarget.workspaceId,
                  );
                  if (
                    !current ||
                    current.folderPath !== folderPath ||
                    current.permission === "none"
                  ) {
                    throw new Error("Workspace access changed.");
                  }
                  await assertManagedWorktreeAdmission(current);
                  await assertToolApprovalWorkspace(matchedRememberedTarget, current.folderPath);
                } catch {
                  deniedToolCalls.add(context.toolCall.id);
                  timeline.toolFinished(context.toolCall.id, "blocked");
                  return {
                    block: true,
                    reason:
                      "The approved workspace folder changed. Start a new response and review it again.",
                  };
                }
              }
              runTaint?.observeRunning(taintCall);
              if (!workspaceDecision.via) {
                // The question card itself is the wait; hooks hear about it.
                if (context.toolCall.name === ASK_USER_QUESTION_TOOL_NAME) {
                  chatHooks?.notify("Aiden is asking you a question", "elicitation_dialog");
                }
                timeline.toolRunning(context.toolCall.id);
                return undefined;
              }
              if (!signal?.aborted) {
                timeline.toolRunning(context.toolCall.id);
                return undefined;
              }
            }
            if (workspaceDecision.outcome === "ask") {
              // Under a mode, a Mac card offers "Allow in this workspace" for
              // that part of the Mac; the old exact-action scopes are only read.
              if (runApproval) macGrantOffer = workspaceDecision.macGrant;
              else scopedRuleTarget = workspaceDecision.ruleTarget;
              autoWouldJudge = workspaceAutoWouldJudge(workspaceGateInput);
            }
            const memoryApproval = workspaceDecision.outcome === "memory";
            if (scheduleApproval && attendedAssistant) {
              try {
                const proposal = editScheduleApproval
                  ? await prepareAssistantEditAutomationProposal(context.args)
                  : await repairAssistantScheduleMcpTarget(context.args);
                if (createScheduleApproval) {
                  const canonicalArgs = context.args as Record<string, unknown>;
                  if (proposal.input.workspaceId)
                    canonicalArgs.workspaceId = proposal.input.workspaceId;
                  else delete canonicalArgs.workspaceId;
                  canonicalArgs.permission = proposal.input.permission;
                  canonicalArgs.mcpServerIds = proposal.input.mcpServerIds;
                }
                const [project, mcpResolution, liveSettings] = await Promise.all([
                  resolveAssistantScheduleProject(proposal),
                  resolveAssistantScheduleMcpServers(proposal),
                  configStore.getSettings(),
                ]);
                if (signal?.aborted) {
                  throw new Error("Automation change was cancelled.");
                }
                const { mcpServerBindings, ...mcpServers } = mcpResolution;
                approvedScheduleMcpBindings = mcpServerBindings;
                approvalDetails = {
                  ...proposal.details,
                  ...project,
                  ...mcpServers,
                  ...approvalModelSelection,
                  // Consent reflects the current scheduler state at the point
                  // the prompt is published, not the generation-start snapshot.
                  schedulerEnabled: liveSettings.scheduledTasksEnabled !== false,
                };
              } catch (error) {
                deniedToolCalls.add(context.toolCall.id);
                timeline.toolFinished(context.toolCall.id, "blocked");
                return {
                  block: true,
                  reason:
                    error instanceof Error
                      ? error.message
                      : "Aiden rejected this automation change.",
                };
              }
            } else if (createScheduleApproval) {
              try {
                const prepared = await prepareStandardScheduleApproval(
                  context.args,
                  approvalModelSelection,
                  undefined,
                  workspaceId,
                  scheduleOriginChatId,
                );
                if (signal?.aborted) throw new Error("Scheduled task action was cancelled.");
                preparedStandardScheduleSummary = prepared.summary;
                approvalDetails = prepared.details;
              } catch (error) {
                deniedToolCalls.add(context.toolCall.id);
                timeline.toolFinished(context.toolCall.id, "blocked");
                return {
                  block: true,
                  reason:
                    error instanceof Error
                      ? error.message
                      : "Aiden rejected this scheduled task action.",
                };
              }
            }
            if (memoryApproval) {
              timeline.toolAwaitingApproval(context.toolCall.id);
              let memoryCardShown = false;
              const requestMemoryApproval = async (
                summary: string,
                approvalSignal?: AbortSignal,
              ) => {
                const toolCallId = timeline.publicToolCallId(context.toolCall.id);
                if (!toolCallId) throw new Error("The tool approval step was not initialized.");
                memoryCardShown = true;
                notifyApprovalWaiting();
                return approvals.request(
                  {
                    streamId,
                    toolCallId,
                    toolName: context.toolCall.name,
                    summary: hookAsk ? `${summary}\n\n${hookAsk}` : summary,
                    details: approvalDetails,
                  },
                  approvalSignal,
                  currentOwnerDocumentId(),
                );
              };
              const memoryDecision =
                context.toolCall.name === FORGET_MEMORY_TOOL_NAME
                  ? await authorizeMemoryRemoval(
                      context.args,
                      memoryApprovalContext,
                      async (scope, factId) =>
                        (await memoryStore.list(scope)).find(
                          (fact) => fact.id === factId && fact.state === "active",
                        ),
                      requestMemoryApproval,
                      signal,
                    )
                  : await authorizeMemoryProposal(
                      context.args,
                      memoryApprovalContext,
                      requestMemoryApproval,
                      signal,
                    );
              if (!memoryDecision.allowed) {
                deniedToolCalls.add(context.toolCall.id);
                if (!signal?.aborted) timeline.toolFinished(context.toolCall.id, "blocked");
                return {
                  block: true,
                  reason: memoryDecision.reason,
                };
              }
              if (hookAsk && !memoryCardShown) {
                // Memory allowed this without asking; the hook's ask still shows a card.
                const hookOutcome = await requestMemoryApproval(
                  summarizeToolCall(context.toolCall.name, context.args),
                  signal,
                );
                if (hookOutcome !== "allowed") {
                  return blockToolCall(toolApprovalBlockReason(hookOutcome, false));
                }
              }
              timeline.toolRunning(context.toolCall.id);
              return undefined;
            } else if (artifactApproval?.required)
              summary = artifactApproval.summary ?? "Save this artifact.";
            else
              summary = editScheduleApproval
                ? summarizeEditAutomationToolCall(context.args)
                : preparedStandardScheduleSummary
                  ? preparedStandardScheduleSummary
                  : scheduleApproval
                    ? summarizeScheduleToolCall(context.args)
                    : isBrowserToolName(context.toolCall.name)
                      ? browserToolApprovalSummary(context.toolCall.name)
                      : isDeviceToolName(context.toolCall.name)
                        ? deviceToolApprovalSummary(
                            context.toolCall.name,
                            context.args as Record<string, unknown>,
                          )
                        : summarizeToolCall(context.toolCall.name, context.args);
          }
          if (context.toolCall.name === "classify") {
            try {
              const providerId = (context.args as { provider?: unknown }).provider;
              const provider =
                typeof providerId === "string"
                  ? await configStore.getProvider(providerId)
                  : undefined;
              approvalDetails = classifierApprovalFor(
                context.args,
                provider?.label ??
                  (typeof providerId === "string"
                    ? providerRegistry.builtinProvider(providerId)?.label
                    : undefined),
              );
              summary +=
                ". Review the complete state and questions in Aiden Agent on your computer before allowing. Full classification inputs are available only there.";
            } catch (error) {
              deniedToolCalls.add(context.toolCall.id);
              timeline.toolFinished(context.toolCall.id, "blocked");
              return {
                block: true,
                reason:
                  error instanceof Error
                    ? error.message
                    : "Classification inputs could not be reviewed.",
              };
            }
          }
          if (context.toolCall.name === "generate_image") {
            try {
              summary += await modelImageReferences.disclosure(context.args, signal);
            } catch (error) {
              deniedToolCalls.add(context.toolCall.id);
              timeline.toolFinished(context.toolCall.id, "blocked");
              return {
                block: true,
                reason:
                  error instanceof Error
                    ? error.message
                    : "Reference images could not be verified.",
              };
            }
          }
          if (context.toolCall.name === "terminal_panel" && workspaceId) {
            const termArgs = context.args as {
              action?: unknown;
              sessionId?: unknown;
              input?: unknown;
            };
            if (typeof termArgs.sessionId === "string" && termArgs.sessionId.trim()) {
              const svc = loadedSubsystems.peekLoadedSubsystem("terminalService");
              if (svc && owner.kind !== "remote" && owner.id > 0 && !owner.isDestroyed()) {
                const sessions = svc.listOwnedForWorkspace(
                  workspaceId,
                  owner as import("./renderer-document-owner.js").RendererDocumentOwner,
                );
                const match = sessions.find((s) => s.id === termArgs.sessionId);
                if (match) {
                  const fg = match.foregroundCommand
                    ? `, foreground: ${match.foregroundCommand}`
                    : "";
                  if (termArgs.action === "send") {
                    summary = `Send input to workspace terminal (${match.id}, cwd: ${match.cwd}${fg}): ${JSON.stringify(String(termArgs.input ?? ""))}`;
                  } else if (termArgs.action === "read") {
                    summary = `Read output from workspace terminal (${match.id}, cwd: ${match.cwd}${fg})`;
                  } else if (termArgs.action === "close") {
                    summary = `Close workspace terminal (${match.id}, cwd: ${match.cwd}${fg}) and stop what runs in it`;
                  }
                }
              }
            }
          }
          if (context.toolCall.name === "aiden_git" && folderPath) {
            const gitArgs = context.args as {
              action?: unknown;
              message?: unknown;
              stageAll?: unknown;
              setUpstream?: unknown;
            };
            if (gitArgs.action === "push") {
              try {
                const { gitPushCapability } = await import("./git.js");
                const cap = await gitPushCapability(folderPath, signal);
                if (
                  !cap.allowed ||
                  !cap.branch ||
                  !cap.expectedHead ||
                  !cap.suggestedRemote ||
                  !cap.destinationBranch
                ) {
                  throw new Error(cap.reason ?? "Repository is not ready to push.");
                }
                const remoteId = cap.remoteIdentities[cap.suggestedRemote];
                if (!remoteId) throw new Error("Remote identity could not be verified.");
                pinnedGitApprovals.set(context.toolCall.id, {
                  action: "push",
                  branch: cap.branch,
                  remote: cap.suggestedRemote,
                  destinationBranch: cap.destinationBranch,
                  expectedHead: cap.expectedHead,
                  expectedRemoteIdentity: remoteId,
                });
                summary = `Push branch ${cap.branch} (head ${cap.expectedHead.slice(0, 12)}) to ${cap.suggestedRemote}/${cap.destinationBranch}${gitArgs.setUpstream === true ? " (set upstream)" : ""}`;
              } catch (error) {
                deniedToolCalls.add(context.toolCall.id);
                timeline.toolFinished(context.toolCall.id, "blocked");
                return {
                  block: true,
                  reason:
                    error instanceof Error
                      ? error.message
                      : "Git push target could not be verified.",
                };
              }
            } else if (gitArgs.action === "commit") {
              try {
                const { gitReview } = await import("./git.js");
                const review = await gitReview(folderPath, signal);
                if (!review.commit.allowed || !review.commit.snapshot) {
                  throw new Error(review.commit.reason ?? "Repository is not ready to commit.");
                }
                pinnedGitApprovals.set(context.toolCall.id, {
                  action: "commit",
                  ...(review.branch ? { branch: review.branch } : {}),
                  expectedSnapshot: review.commit.snapshot,
                });
                const scopeLabel =
                  gitArgs.stageAll === true ? "staging all changes" : "staged changes only";
                summary = `Commit on branch ${review.branch ?? "HEAD"} (${scopeLabel}, ${review.files.length} changed file(s); runs repository hooks). Complete message (JSON-quoted): ${JSON.stringify(String(gitArgs.message ?? ""))}`;
              } catch (error) {
                deniedToolCalls.add(context.toolCall.id);
                timeline.toolFinished(context.toolCall.id, "blocked");
                return {
                  block: true,
                  reason:
                    error instanceof Error
                      ? error.message
                      : "Git commit snapshot could not be verified.",
                };
              }
            }
          }
          if (
            context.toolCall.name === "create_images_studio" &&
            createImagesStudioRequiresApproval(context.toolCall.name, context.args)
          ) {
            try {
              const studioArgs = context.args as { workflowId?: unknown };
              const wfId = typeof studioArgs.workflowId === "string" ? studioArgs.workflowId : "";
              if (!wfId) throw new Error("Provide workflowId to run a workflow.");
              const { createImagesRuntime } = await import("./create-images/main.js");
              const services = await createImagesRuntime.ready();
              const doc = await services.workflows.get(wfId);
              if (!doc) throw new Error(`Workflow ${wfId} was not found.`);
              const ownerKey = `chat:${params.chatId}`;
              const prepared = await services.coordinator.prepare(ownerKey, {
                workflowId: doc.id,
                revision: doc.revision,
                scope: { kind: "all" },
              });
              if ("issues" in prepared) {
                throw new Error(prepared.issues.map((issue) => issue.message).join(" "));
              }
              pinnedStudioApprovals.set(context.toolCall.id, {
                workflowId: doc.id,
                revision: doc.revision,
                consentId: prepared.plan.consentId,
                totalRequests: prepared.plan.totalRequests,
              });
              summary = `Run Create Images Studio workflow "${doc.id}" (revision ${doc.revision}, ${prepared.plan.totalRequests} provider request(s), estimated cost: unknown — may incur provider charges)`;
            } catch (error) {
              deniedToolCalls.add(context.toolCall.id);
              timeline.toolFinished(context.toolCall.id, "blocked");
              return {
                block: true,
                reason:
                  error instanceof Error
                    ? error.message
                    : "Create Images Studio workflow could not be prepared.",
              };
            }
          }
          if (browserFileApproval?.requiresApproval) {
            summary = `Open this exact local document and its listed assets in Aiden's browser:\n${browserFileApproval.displayPaths.join("\n")}`;
          }
          if (workspaceId && BROWSER_MUTATION_TOOL_NAMES.has(context.toolCall.name)) {
            try {
              const { browserService } = await import("./browser/service.js");
              if (!browserSelection.initialized) {
                const state = await browserService.getState(workspaceId, params.chatId);
                browserSelection.tabId = state.activeTabId ?? undefined;
                browserSelection.initialized = true;
              }
              const args = context.args as Record<string, unknown>;
              const tabId = typeof args.tabId === "string" ? args.tabId : browserSelection.tabId;
              if (!tabId)
                throw new Error("No current browser tab is available. Call browser_open first.");
              browserActionApproval = prepareBrowserToolApproval(
                context.toolCall.name,
                args,
                browserService.getApprovalTarget(workspaceId, tabId, params.chatId),
              );
              args.tabId = browserActionApproval.target.tabId;
              summary = browserActionApproval.summary;
            } catch (error) {
              deniedToolCalls.add(context.toolCall.id);
              timeline.toolFinished(context.toolCall.id, "blocked");
              return {
                block: true,
                reason:
                  error instanceof Error
                    ? error.message
                    : "Browser approval target is unavailable.",
              };
            }
          }
          if (hookAsk) summary = `${summary}\n\n${hookAsk}`;
          timeline.toolAwaitingApproval(context.toolCall.id);
          notifyApprovalWaiting();
          const approvalOutcome = await approvals.request(
            (() => {
              const toolCallId = timeline.publicToolCallId(context.toolCall.id);
              if (!toolCallId) throw new Error("The tool approval step was not initialized.");
              // The exact call (its full arguments, and the browser tab it
              // acts on), so only a truly identical parallel call shares this
              // card, and only that action is refused again after a Deny.
              const effect = toolCallApprovalEffect(
                context.toolCall.name,
                context.args,
                browserActionApproval?.argumentsFingerprint,
              );
              return {
                streamId,
                toolCallId,
                toolName: context.toolCall.name,
                summary,
                details: approvalDetails,
                ...(effect ? { effect } : {}),
                ...(() => {
                  const preview = approvalDetails
                    ? undefined
                    : (artifactApprovalPreview ??
                      toolApprovalPreview(context.toolCall.name, context.args));
                  return preview ? { preview } : {};
                })(),
                // A command in plain words, with Aiden's own tags (plain cards only).
                ...(() => {
                  const reading = approvalDetails
                    ? undefined
                    : commandReadingForCall(context.toolCall.name, context.args, {
                        ...(folderPath && !noWorkspace ? { workspaceRoot: folderPath } : {}),
                        home: homedir(),
                      });
                  return reading ? { reading } : {};
                })(),
                ...(scopedRuleTarget ? { scopes: SCOPED_APPROVAL_OFFER } : {}),
                ...(macGrantOffer ? { scopes: MAC_GRANT_OFFER } : {}),
                ...(autoWouldJudge ? { autoWouldJudge: true as const } : {}),
              };
            })(),
            signal,
            currentOwnerDocumentId(),
          );
          const allowed = approvalOutcome === "allowed";
          if (
            allowed &&
            context.toolCall.name === WORKSPACE_ARTIFACT_TOOL_NAME &&
            artifactApprovalDigest
          ) {
            const calls = approvedWorkspaceArtifactCalls.get(streamId) ?? new Map<string, string>();
            calls.set(context.toolCall.id, artifactApprovalDigest);
            approvedWorkspaceArtifactCalls.set(streamId, calls);
          }
          if (allowed && callWorkspaceIdentity && workspaceId) {
            try {
              const current = await configStore.getWorkspace(workspaceId);
              if (!current || current.folderPath !== folderPath || current.permission === "none") {
                throw new Error("Workspace access changed.");
              }
              await assertManagedWorktreeAdmission(current);
              await assertWorkspaceApprovalIdentity(callWorkspaceIdentity, current.folderPath);
            } catch {
              deniedToolCalls.add(context.toolCall.id);
              timeline.toolFinished(context.toolCall.id, "blocked");
              return {
                block: true,
                reason:
                  "The approved workspace folder changed while approval was open. Start a new response and review it again.",
              };
            }
          }
          if (allowed && scopedRuleTarget) {
            const toolCallId = timeline.publicToolCallId(context.toolCall.id);
            const scope = toolCallId
              ? approvals.takeDecisionPayload(streamId, toolCallId)?.scope
              : undefined;
            if (scope === "chat" || scope === "always") {
              try {
                const workspaceLabel =
                  scope === "always"
                    ? (await configStore.getWorkspace(scopedRuleTarget.workspaceId))?.name
                    : undefined;
                await toolApprovalRules.grant(
                  scope,
                  params.chatId,
                  scopedRuleTarget,
                  workspaceLabel,
                );
              } catch (error) {
                // The user already allowed this call; a failed remember only
                // means the next identical call asks again.
                logger.warn("pi", "Could not remember a scoped tool approval.", error);
              }
            }
          }
          if (allowed && macGrantOffer && workspaceId) {
            const toolCallId = timeline.publicToolCallId(context.toolCall.id);
            const scope = toolCallId
              ? approvals.takeDecisionPayload(streamId, toolCallId)?.scope
              : undefined;
            if (scope === "workspace") {
              try {
                // Through the application, so the save can't cross a settings
                // change and the sidebar and Workspace settings refresh.
                const { workspaceApplicationService } =
                  await import("./workspace-application-service-main.js");
                await workspaceApplicationService.grantMac(workspaceId, macGrantOffer);
              } catch (error) {
                // Allowed once already; the next call asks again.
                logger.warn("pi", "Could not save the workspace's Mac grant.", error);
              }
            }
          }
          if (allowed) runTaint?.observeRunning(taintCall);
          if (!allowed && !signal?.aborted) deniedToolCalls.add(context.toolCall.id);
          if (allowed && (browserFileApproval || browserActionApproval)) {
            try {
              signal?.throwIfAborted();
              if (browserFileApproval) {
                (await import("./browser/files.js")).browserFileService.approve(
                  browserFileApproval,
                );
                browserFileApprovals.set(context.toolCall.id, browserFileApproval);
              }
              if (browserActionApproval && workspaceId) {
                const { browserService } = await import("./browser/service.js");
                const args = context.args as Record<string, unknown>;
                assertBrowserToolApproval(
                  browserActionApproval,
                  context.toolCall.name,
                  args,
                  browserService.getApprovalTarget(
                    workspaceId,
                    browserActionApproval.target.tabId,
                    params.chatId,
                  ),
                );
                browserActionApprovals.set(context.toolCall.id, {
                  approval: browserActionApproval,
                  args,
                });
              }
            } catch (error) {
              deniedToolCalls.add(context.toolCall.id);
              timeline.toolFinished(context.toolCall.id, "blocked");
              return {
                block: true,
                reason: error instanceof Error ? error.message : "Browser approval expired.",
              };
            }
          }
          if (allowed && attendedScheduleApproval) {
            attachAssistantScheduleMcpApproval(context.args, approvedScheduleMcpBindings);
          }
          if (allowed) timeline.toolRunning(context.toolCall.id);
          else if (!signal?.aborted) timeline.toolFinished(context.toolCall.id, "blocked");
          if (allowed && formFill && context.toolCall.name === FORM_FILL_TOOL_NAME) {
            try {
              if (!formFillApproval) throw new Error("The form-fill approval was not prepared.");
              const toolCallId = timeline.publicToolCallId(context.toolCall.id);
              const payload = toolCallId
                ? approvals.takeDecisionPayload(streamId, toolCallId)
                : undefined;
              formFill.authorize(
                context.toolCall.id,
                formFillApproval.planId,
                formFillApproval.digest,
                payload?.formFillExcludedOrders ?? [],
              );
            } catch (error) {
              deniedToolCalls.add(context.toolCall.id);
              timeline.toolFinished(context.toolCall.id, "blocked");
              return {
                block: true,
                reason: error instanceof Error ? error.message : "Form-fill approval expired.",
              };
            }
          }
          return allowed
            ? undefined
            : {
                block: true,
                reason: toolApprovalBlockReason(approvalOutcome, attendedScheduleApproval),
              };
        },
      });

      candidate.subscribe(async (event) => {
        switch (event.type) {
          case "agent_end":
            // The warmer settles or ends once the reply is saved (the run's finally).
            visualDrafts.dispose();
            break;
          case "message_start":
            if (event.message.role === "assistant") {
              requestUsage.started();
              pendingToolCalls.clear();
              currentAssistantTurnHadVisibleText = false;
              currentAssistantTurnHadReasoningDelta = false;
              currentAssistantTurnContinuesCutOff = continuingCutOffReply;
              currentAssistantTurnStart = {
                full: full.length,
                reasoning: reasoning.length,
                steps: timeline.beginAssistantMessage(),
              };
            }
            break;
          case "message_update": {
            const e = event.assistantMessageEvent;
            // Reasoning time is timed against the host clock: pi reports the
            // block boundaries but never a duration. Recorded even when the
            // provider's reasoning text stays hidden, since only the elapsed
            // time is shown.
            if (e.type === "thinking_start") {
              timeline.thinkingStarted();
              noteModelBecameReady();
            } else if (e.type === "thinking_end") timeline.thinkingEnded();
            if (
              e.type === "toolcall_start" ||
              e.type === "toolcall_delta" ||
              e.type === "toolcall_end"
            ) {
              const block =
                e.type === "toolcall_end" ? e.toolCall : e.partial.content[e.contentIndex];
              if (
                block?.type === "toolCall" &&
                typeof block.id === "string" &&
                block.id &&
                typeof block.name === "string" &&
                block.name
              ) {
                // Compatible providers may supply the call identity after the
                // first chunk. Publish it once while arguments are still arriving.
                if (!pendingToolCalls.has(block.id)) {
                  pendingToolCalls.add(block.id);
                  timeline.toolStarted(block.id, block.name, {});
                }
                if (e.type === "toolcall_delta") {
                  visualDrafts.delta(block.id, block.name, block.arguments);
                } else if (e.type === "toolcall_end") {
                  visualDrafts.end(block.id);
                }
              }
            }
            if (e.type === "text_delta") {
              const separator =
                !currentAssistantTurnHadVisibleText && !currentAssistantTurnContinuesCutOff
                  ? assistantTurnTextSeparator(full, e.delta)
                  : "";
              const delta = `${separator}${e.delta}`;
              full += delta;
              if (e.delta.trim()) currentAssistantTurnHadVisibleText = true;
              timeline.setContentOffset(full.length);
              noteModelBecameReady();
              sendGeneration(streamId, "chat:delta", {
                streamId,
                delta,
              });
            } else if (e.type === "thinking_delta" && exposeReasoning) {
              const separator =
                !currentAssistantTurnHadReasoningDelta && reasoning.trim() ? "\n\n" : "";
              const delta = `${separator}${e.delta}`;
              reasoning += delta;
              timeline.reasoningDelta(reasoning.length - e.delta.length, reasoning.length);
              currentAssistantTurnHadReasoningDelta = true;
              noteModelBecameReady();
              sendGeneration(streamId, "chat:reasoning-delta", {
                streamId,
                delta,
              });
            }
            break;
          }
          case "message_end": {
            if (event.message.role === "user") return;
            if (event.message.role === "assistant") {
              requestUsage.ended();
              lastAssistantMessage = event.message;
              turnUsage = addTurnUsage(turnUsage, reportedTokens(event.message.usage));
              try {
                await usageStore.record(
                  assistantUsageRecord({
                    message: event.message,
                    provider: runtime.provider,
                    model,
                    source: options.usageSource ?? "chat",
                  }),
                );
              } catch (error) {
                logger.warn(
                  "usage",
                  `Could not record provider usage for stream ${streamId}.`,
                  error,
                );
              }
            }
            if (event.message.role === "assistant") {
              if (event.message.stopReason === "error") {
                failedAssistantTurnStart = {
                  full: currentAssistantTurnStart.full,
                  reasoning: currentAssistantTurnStart.reasoning,
                };
              } else if (event.message.stopReason !== "aborted") {
                continuingCutOffReply = false;
              }
            }
            const streamedTurn = full.slice(currentAssistantTurnStart.full);
            const projection = reconcileTerminalAssistantProjection(
              { full, reasoning },
              currentAssistantTurnStart,
              event.message,
              exposeReasoning,
              currentAssistantTurnContinuesCutOff,
            );
            if (projection.changed) {
              full = projection.full;
              reasoning = projection.reasoning;
              // Rebuild the whole visible projection after provider block
              // interleaving or a terminal-only response.
              sendGeneration(streamId, "chat:delta", {
                streamId,
                delta: "",
                reset: true,
              });
              if (full) {
                sendGeneration(streamId, "chat:delta", {
                  streamId,
                  delta: full,
                });
              }
              if (reasoning) {
                sendGeneration(streamId, "chat:reasoning-delta", {
                  streamId,
                  delta: reasoning,
                });
              }
            }
            const canonicalTurn = full.slice(currentAssistantTurnStart.full);
            const anchors = terminalAssistantActivityAnchors(event.message);
            timeline.reconcileContentOffset(
              currentAssistantTurnStart.full,
              streamedTurn,
              canonicalTurn,
              anchors
                ? {
                    stepStart: currentAssistantTurnStart.steps,
                    textStart: canonicalTurn.length - terminalAssistantText(event.message).length,
                    ...anchors,
                  }
                : undefined,
            );
            if (exposeReasoning) {
              const segments = terminalAssistantThinkingSegments(event.message);
              if (segments !== null) {
                const terminalReasoning = terminalAssistantReasoning(event.message);
                const base = reasoning.length - terminalReasoning.length;
                timeline.reconcileReasoningSegments(
                  currentAssistantTurnStart.steps,
                  segments.map((span) => ({ start: base + span.start, end: base + span.end })),
                  reasoning.length,
                );
              }
            }
            break;
          }
          case "tool_execution_start":
            timeline.toolStarted(event.toolCallId, event.toolName, event.args);
            if (event.toolName === "run_command") {
              const publicId = timeline.publicToolCallId(event.toolCallId);
              if (publicId) {
                commandOutputHub.begin(streamId, publicId, currentOwnerDocumentId());
              }
            }
            sendGeneration(streamId, "chat:tool", {
              streamId,
              phase: "call",
              toolName: event.toolName,
            });
            break;
          case "tool_execution_update":
            timeline.toolRunning(event.toolCallId);
            if (event.toolName === "run_command") {
              const details = event.partialResult?.details as
                | { kind?: unknown; text?: unknown; replaceTailChars?: unknown; redacted?: unknown }
                | undefined;
              if (
                details &&
                details.kind === "command_output_chunk" &&
                typeof details.text === "string" &&
                details.text.length > 0
              ) {
                const publicId = timeline.publicToolCallId(event.toolCallId);
                if (publicId) {
                  const replaceTailChars =
                    typeof details.replaceTailChars === "number" &&
                    Number.isSafeInteger(details.replaceTailChars) &&
                    details.replaceTailChars > 0
                      ? details.replaceTailChars
                      : undefined;
                  const preRedacted = details.redacted === true;
                  const appendOptions =
                    replaceTailChars !== undefined || preRedacted
                      ? {
                          ...(replaceTailChars !== undefined ? { replaceTailChars } : {}),
                          ...(preRedacted ? { preRedacted: true } : {}),
                        }
                      : undefined;
                  commandOutputHub.append(
                    streamId,
                    publicId,
                    details.text,
                    currentOwnerDocumentId(),
                    appendOptions,
                  );
                }
              }
            }
            break;
          case "tool_execution_end": {
            if (event.toolName === "run_command") {
              const publicId = timeline.publicToolCallId(event.toolCallId);
              if (publicId) {
                commandOutputHub.finish(streamId, publicId);
              }
            }
            // Nested calls emit their own events; the enclosing codemode usage
            // includes these again, so only the actual paid operation counts.
            turnUsage = addTurnUsage(
              turnUsage,
              reportedTokens(piModelOperationUsage(event.toolName, event.result)),
            );
            const denied = deniedToolCalls.delete(event.toolCallId);
            const terminalStatus = generationCancelRequested()
              ? "cancelled"
              : denied
                ? "blocked"
                : event.isError
                  ? "failed"
                  : "completed";
            // Retract the call's draft whatever the outcome: a successful call
            // has already presented (and a same-title replace presents under
            // the first call's id, so its own draft would otherwise linger).
            visualDrafts.cancel(event.toolCallId);
            if (
              attendedAssistant &&
              event.isError &&
              (event.toolName === SCHEDULE_TOOL_NAME ||
                event.toolName === EDIT_AUTOMATION_TOOL_NAME) &&
              Array.isArray(event.result?.content)
            ) {
              const reason = event.result.content.find(
                (item: { type?: unknown; text?: unknown }) =>
                  item.type === "text" && typeof item.text === "string",
              )?.text;
              logger.warn("pi", `Attended schedule proposal failed for stream ${streamId}.`, {
                reason: typeof reason === "string" ? reason.slice(0, 320) : "Unknown error.",
              });
            }
            timeline.toolFinished(
              event.toolCallId,
              terminalStatus,
              terminalStatus === "completed"
                ? event.result?.details
                : safeToolIssueDetails(event.toolName, terminalStatus, event.result),
              { stoppedByUser: terminalStatus === "cancelled" && generationStoppedByUser() },
            );
            sendGeneration(streamId, "chat:tool", {
              streamId,
              phase: denied ? "blocked" : event.isError ? "error" : "result",
              toolName: event.toolName,
            });
            // A result that says it brought outside content in (a started chat's words, when
            // that chat's run held outside content) taints the rest of the run.
            if (!denied && toolResultSaysOutside(event.result?.details)) runTaint?.markOutside();
            // A failed command may still have written files, so only a denied call is skipped.
            if (!denied) notifyWorkspaceFilesTouched(workspaceId, event.toolName);
            // A write or edit that finished before Stop took effect already changed the file on disk.
            if (!denied && !event.isError) {
              noteOwnAppWrite(
                designLiveEnabled(),
                workspaceId,
                event.toolName,
                event.result?.details,
              );
              routeWrittenFile(event.toolName, event.result?.details, {
                ...(inspectWrittenPage ? { inspectPage: inspectWrittenPage } : {}),
                ...(placeWrittenRoute ? { placeRoute: placeWrittenRoute } : {}),
                ...(placeWrittenComponent ? { placeComponent: placeWrittenComponent } : {}),
              });
            }
            break;
          }
          default:
            break;
        }
      });
    } catch (error) {
      cacheWarmer?.dispose();
      visualDrafts.dispose();
      if (candidate) resetGenerationAgent(candidate, streamId);
      endLoadMonitor(initialization, streamId, false);
      formFill?.revoke();
      await computerUse?.close().catch(() => {});
      if (initialization.cancelRequested || initialization.controller.signal.aborted) {
        const suppressEmptyStop = canSuppressEmptyUserStop(
          initialization.cancellationOrigin,
          initialization,
        );
        if (!suppressEmptyStop) {
          await persistInitializationTerminal("cancelled", initialization.cancellationOrigin);
        }
        sendGeneration(streamId, "chat:done", {
          streamId,
          content: "",
          cancelled: true,
          cancellationOrigin: initialization.cancellationOrigin,
          ...(suppressEmptyStop ? { emptyOutput: true } : {}),
        });
        settleGeneration(streamId, params, initialization, initializing);
        return false;
      }
      await persistInitializationTerminal("failed");
      if (currentOwnerDocumentId() !== owner.documentId) {
        sendGeneration(streamId, "chat:error", {
          streamId,
          message: error instanceof Error ? error.message : String(error),
        });
      }
      settleGeneration(streamId, params, initialization, initializing);
      throw error;
    }
    const agent = candidate;
    if (!agent || !piSession) {
      await persistInitializationTerminal("failed");
      endLoadMonitor(initialization, streamId, false);
      if (currentOwnerDocumentId() !== owner.documentId) {
        sendGeneration(streamId, "chat:error", {
          streamId,
          message: "Could not initialize the generation agent.",
        });
      }
      settleGeneration(streamId, params, initialization, initializing);
      throw new Error("Could not initialize the generation agent.");
    }
    const piJournal = piSession;
    let piTurnLease: PiVisibleTurnLease | undefined;
    let pendingPiDurabilitySettlement: Promise<void> | undefined;
    let reconcileAbandonedVisibleAssistant = false;
    let quarantineSessionFailureWithoutLease = false;
    const quarantineFailedPiRecovery = (message: string, error: unknown) => {
      piJournalHealthy = false;
      logger.error("pi", message, error);
      if (!piJournalless) {
        piCompactionSessionStore.quarantineChatUntilRecovered(
          params.chatId,
          Promise.reject(new Error("Pi journal recovery requires application restart.")),
        );
      }
    };
    const finalizePiTurnPersistence = async (persisted: {
      chat: Chat | undefined;
      error: string | undefined;
      messageId: string | undefined;
    }) => {
      const detachedSettlement = pendingPiDurabilitySettlement;
      if (detachedSettlement) {
        piJournalHealthy = false;
        pendingPiDurabilitySettlement = undefined;
        const recovery = detachedSettlement.then(async () => {
          const detachedLease = piTurnLease;
          if (!detachedLease) return;
          await detachedLease.rollback();
          if (persisted.chat) {
            const messagesBeforeAssistant = persisted.chat.messages.filter(
              (message) => message.id !== persisted.messageId,
            );
            await syncChatMessagesToPiSession(
              piJournal,
              messagesBeforeAssistant,
              model,
              supportsImages,
              journalContentOverrides,
            );
          }
          await agent.reconcileDurableEvidenceAfterRollback();
          const visibleAssistant = persisted.chat?.messages.find(
            (message) => message.id === persisted.messageId,
          );
          if (visibleAssistant) {
            await syncChatMessagesToPiSession(piJournal, [visibleAssistant], model, supportsImages);
          }
        });
        if (!piJournalless) {
          piCompactionSessionStore.quarantineChatUntilRecovered(params.chatId, recovery);
        }
        return;
      }
      const turnLease = piTurnLease;
      if (!turnLease) {
        piJournalHealthy = false;
        if (quarantineSessionFailureWithoutLease) {
          quarantineFailedPiRecovery(
            `A pre-lease Pi session failure quarantined stream ${streamId}.`,
            new Error("The Pi session failed before its visible-turn lease opened."),
          );
        }
        return;
      }
      if (persisted.error) {
        try {
          await turnLease.rollback();
          await agent.reconcileDurableEvidenceAfterRollback();
        } catch (error) {
          quarantineFailedPiRecovery(
            `Could not roll back an unpersisted Pi turn for stream ${streamId}.`,
            error,
          );
        }
        piJournalHealthy = false;
        return;
      }
      if (!persisted.messageId) {
        try {
          await turnLease.rollback();
        } catch (error) {
          quarantineFailedPiRecovery(
            `Could not roll back an assistant-less Pi turn for stream ${streamId}.`,
            error,
          );
        }
        return;
      }
      const reconcileVisibleAssistant = async () => {
        await turnLease.rollback();
        await agent.reconcileDurableEvidenceAfterRollback();
        const visible = persisted.chat?.messages.find(
          (message) => message.id === persisted.messageId,
        );
        if (!visible) {
          throw new Error("The persisted assistant could not be found for Pi journal recovery.");
        }
        await syncChatMessagesToPiSession(piJournal, [visible], model, supportsImages);
      };
      if (!piJournalHealthy) {
        try {
          await reconcileVisibleAssistant();
        } catch (recoveryError) {
          quarantineFailedPiRecovery(
            `Could not reconcile the persisted assistant after a Pi batch failure for stream ${streamId}.`,
            recoveryError,
          );
        }
        return;
      }
      let pendingPiEffectAck: Promise<void> | undefined;
      try {
        if (reconcileAbandonedVisibleAssistant) {
          const visible = persisted.chat?.messages.find(
            (message) => message.id === persisted.messageId,
          );
          if (!visible) {
            throw new Error("The persisted assistant could not be found before Pi journal commit.");
          }
          // Recovery removed this failed Pi message. Reconcile only its safe
          // visible partial; healthy tool loops already have canonical
          // multi-message history and must not gain an aggregate duplicate.
          await syncChatMessagesToPiSession(piJournal, [visible], model, supportsImages);
        }
        // Keep the on-demand tool record inside this turn's envelope so it is
        // committed atomically with the turn, visible immediately to the next
        // turn, and never stranded inside a later turn's rollback boundary.
        if (
          onDemandDeclaredRecord &&
          onDemandDeclaredRecord.current().join("\n") !== onDemandDeclaredRecord.recorded.join("\n")
        ) {
          await piJournal.appendCustomEntry(ON_DEMAND_DECLARED_ENTRY, {
            names: onDemandDeclaredRecord.current(),
          });
        }
        await turnLease.commit(persisted.messageId, {
          markerAlreadyPersisted: reconcileAbandonedVisibleAssistant,
        });
        return () => {
          if (!piJournalless) {
            // The Pi turn is already durable. Acknowledge only this run's
            // foreground effects after terminal IPC emission, then await it
            // before settleRun releases chat ownership so a subsequent turn
            // neither sees false recovery boundaries nor gets pre-acknowledged.
            pendingPiEffectAck = piRuntimeEffectStore
              .acknowledgeChatEffectsDurable(params.chatId, streamId)
              .catch((ackError) => {
                logger.warn(
                  "pi",
                  `Could not acknowledge durable Pi effects for stream ${streamId}.`,
                  ackError,
                );
              });
          }
          return pendingPiEffectAck;
        };
      } catch (error) {
        logger.warn(
          "pi",
          `Could not mark persisted assistant message for stream ${streamId}.`,
          error,
        );
        try {
          await reconcileVisibleAssistant();
        } catch (recoveryError) {
          quarantineFailedPiRecovery(
            `Could not reconcile the persisted assistant after a Pi marker failure for stream ${streamId}.`,
            recoveryError,
          );
        }
      }
      return undefined;
    };
    if (chatBatch) chatBatch.hasQueuedInput = () => agent.hasUndeliveredSteer();
    else subagentSupervisor?.observePendingUserGuidance(() => agent.hasUndeliveredSteer());
    const activeGeneration: ActiveGeneration = {
      agent,
      chatId: params.chatId,
      owner: initialization.owner,
      removeOwnerInvalidation: initialization.removeOwnerInvalidation,
      ...(initialization.ownerInvalidationListeners
        ? { ownerInvalidationListeners: initialization.ownerInvalidationListeners }
        : {}),
      stopCacheWarming: initialization.stopCacheWarming,
      workspaceId: initialization.workspaceId,
      cancelRequested: initialization.cancelRequested,
      cancellationOrigin: initialization.cancellationOrigin,
      takeBackOnEmpty: initialization.takeBackOnEmpty,
      rendererDetached: initialization.rendererDetached,
      promptsUnattended: initialization.promptsUnattended,
      runsWorkflowResume,
      computerUse,
      formFill,
      // The lead steered or queued a message here: if its run held outside
      // content, so does this one from now on.
      leadChatInput: async () => {
        const { chatLinks } = await import("./chat-orchestration/links-main.js");
        await chatLinks.restore();
        if (chatLinks.get(params.chatId)?.leadTainted !== true) return;
        leadTaintedRun = true;
        leadTaintedRequest = true;
        runTaint?.markOutside();
      },
      outsideInput: () => runTaint?.markOutside(),
      timelineSnapshot: () => ({
        timeline: timeline.snapshot(),
        revision: timeline.currentRevision(),
      }),
      ...(chatHooks
        ? {
            inputHooks: {
              screen: async ({ text, messageId }) => {
                try {
                  const screening = await screenRunInputWithHooks({
                    dispatch: chatHooks.dispatch,
                    text,
                    idempotencyKey: `UserPromptSubmit:${params.chatId}:${streamId}:${messageId}`,
                    signal: initialization.controller.signal,
                  });
                  if ("blocked" in screening) {
                    sendGeneration(streamId, "chat:status", {
                      streamId,
                      phase: "hook_messages",
                      messages: [screening.blocked],
                    });
                  }
                  return screening;
                } catch (error) {
                  // The same as a failed dispatch at the start of a turn: no outcome.
                  logger.error("hooks", "UserPromptSubmit for run input failed.", error);
                  return {};
                }
              },
              attachContext: hookInputContexts.attach,
            },
          }
        : {}),
      ...(subagentSupervisor
        ? {
            stopSubagentsForGuidance: () => {
              if (chatBatch) chatBatch.userInput();
              else subagentSupervisor.stopLiveChildrenForGuidance();
            },
          }
        : {}),
      completion: null,
      loadMonitor: initialization.loadMonitor,
      releaseSkillReservation: initialization.releaseSkillReservation,
      releaseBotAuthority: initialization.releaseBotAuthority,
    };
    initialization.releaseSkillReservation = () => {};
    initialization.releaseBotAuthority = () => {};
    initialization.loadMonitor = undefined;
    loadHost = activeGeneration;
    // Only an ordinary chat run owes its chat a turn for input it never read.
    // Bots, Assistant modes, routines and side runs deliver input
    // their own way, and a chat another feature owns runs its own turns.
    const owesItsChatTurns =
      (options.usageSource === undefined || options.usageSource === "chat") &&
      authoritativeMode === undefined &&
      preparedBotContext === undefined &&
      !generationChat.botId &&
      generationChat.owner === undefined;
    // The outcome the run records (a Stop, or not), once it has one.
    let owedRunRecordedStop: boolean | undefined;
    // The run ended in an error, for a keep-going goal's pre-checks.
    let goalRunFailed = false;
    // Only a turn that ended normally counts a design-system offer as made.
    let designSystemOfferDelivered = false;
    // Ends the run's ownership, then settles its owed turn even when a
    // settlement step throws, so saved input never stays unanswered.
    const settleRun = (committedIds: readonly string[], recordedStop: boolean) => {
      owedTurns.settleAfter(
        streamId,
        () => settleGeneration(streamId, params, activeGeneration, active),
        {
          committed: committedIds.map((messageId) => {
            const hookContext = hookInputContexts.forMessage(messageId);
            return { messageId, ...(hookContext ? { hookContext } : {}) };
          }),
          recordedStop,
        },
      );
      if (pendingReadAloud.requested && !recordedStop && !goalRunFailed && params.chatId) {
        const readTargetChatId = params.chatId;
        const readTargetMessageId = pendingReadAloud.messageId;
        pendingReadAloud.requested = false;
        setImmediate(() => {
          const owner = currentOwner();
          if (owner.kind === "remote" || owner.id === 0 || owner.isDestroyed()) return;
          try {
            owner.send("tts:event", {
              kind: "trigger",
              action: "read-latest",
              chatId: readTargetChatId,
              ...(readTargetMessageId ? { messageId: readTargetMessageId } : {}),
            });
          } catch {
            // Window closed before read-aloud trigger fired.
          }
        });
      }
      // A keep-going goal looks at the chat once it is idle again, whatever
      // run held it (a scheduled task's or a phone's too, or the goal would
      // wait for a settle that never comes). A round starts with what an
      // ordinary run ran with, as an owed turn does.
      if (params.chatId && !generationChat.botId && generationChat.owner === undefined) {
        try {
          goalTurnHooks().runSettled({
            chatId: params.chatId,
            streamId,
            ...(owesItsChatTurns ? { context: owedTurnContextOf(params, options) } : {}),
            stopped: recordedStop,
            failed: owesItsChatTurns && goalRunFailed && !recordedStop,
          });
        } catch (error) {
          logger.warn("goal", "The keep-going goal could not observe a settled run.", error);
        }
      }
    };
    if (owesItsChatTurns) {
      owedTurns.open(streamId, {
        chatId: params.chatId,
        ownerDocumentId: currentOwnerDocumentId(),
        context: owedTurnContextOf(params, options),
      });
      activeGeneration.owedTurn = { hold: () => owedTurns.hold(streamId) };
    }
    // Publish the active owner before removing initialization so cancellation
    // cannot fall into a map-transition gap and leave a privileged run alive.
    active.set(streamId, activeGeneration);
    initializing.delete(streamId);
    let promotedRunAbandoned: Promise<void> | undefined;
    const abandonPromotedRun = (
      status: "failed" | "cancelled",
      options?: { skipPersistTerminal?: boolean },
    ): Promise<void> => {
      // One teardown per run: the escape path may follow a teardown that failed.
      promotedRunAbandoned ??= (async () => {
        if (!options?.skipPersistTerminal) {
          await persistInitializationTerminal(status, activeGeneration.cancellationOrigin);
        }
        await piTurnLease?.rollback().catch((error) => {
          logger.error(
            "pi",
            `Could not roll back the ${status} Pi turn for stream ${streamId}.`,
            error,
          );
        });
        try {
          runEveryStep([
            () => cacheWarmer?.dispose(),
            () => visualDrafts.dispose(),
            () => resetGenerationAgent(agent, streamId),
            () => endLoadMonitor(activeGeneration, streamId, false),
            () => formFill?.revoke(),
          ]);
        } finally {
          await computerUse?.close().catch(() => {});
        }
      })();
      return promotedRunAbandoned;
    };
    const finishCancelledPromotedRun = async (): Promise<false> => {
      const cancellationOrigin =
        activeGeneration.cancellationOrigin ?? initialization.cancellationOrigin;
      const suppressEmptyStop = canSuppressEmptyUserStop(cancellationOrigin, activeGeneration);
      await abandonPromotedRun("cancelled", { skipPersistTerminal: suppressEmptyStop });
      sendGeneration(streamId, "chat:done", {
        streamId,
        content: "",
        cancelled: true,
        cancellationOrigin,
        ...(suppressEmptyStop ? { emptyOutput: true } : {}),
      });
      settleRun([], true);
      return false;
    };
    escape.settle = async () => {
      goalRunFailed = !activeGeneration.cancelRequested;
      try {
        await abandonPromotedRun(activeGeneration.cancelRequested ? "cancelled" : "failed");
      } finally {
        settleRun([], activeGeneration.cancelRequested);
      }
    };
    if (initialization.cancelRequested || activeGeneration.cancelRequested) {
      return finishCancelledPromotedRun();
    }

    if (generationChat.computerUsePendingContinue === true) {
      // A new turn that actually started supersedes the post-restart Continue
      // callout. Cleared only now, so a start that fails keeps it.
      try {
        await chatStore.setComputerUsePendingContinue(params.chatId, false);
      } catch (error) {
        logger.warn("pi", "Could not clear the chat's Computer Use continue marker.", error);
      }
    }

    // Accepted steer input that Pi never emitted into the visible chat (Stop,
    // a terminal before the next step, or a failed projection). It rides on
    // the terminal event so the renderer can restore it instead of losing it.
    // Collection never waits on host storage: a projection that Stop stopped
    // waiting for is returned later, only if its visible save did not land.
    let undeliveredGuidance: string[] = [];
    let undeliveredGuidanceCollected = false;
    // Saved input Pi still held when the run ended; the chat owes it a turn.
    let owedCommittedIds: readonly string[] = [];
    const collectUndeliveredGuidance = () => {
      if (undeliveredGuidanceCollected) return;
      undeliveredGuidanceCollected = true;
      try {
        const taken = agent.takeUndeliveredQueuedMessages();
        undeliveredGuidance = queuedGuidanceText(taken.messages);
        owedCommittedIds = taken.committed ?? [];
        if (taken.late) {
          const fallbackOwner = ownerForStream(streamId);
          void taken.late.then(
            (messages) =>
              returnLateGuidance(
                ownerForStream(streamId) ?? fallbackOwner,
                params.chatId,
                streamId,
                queuedGuidanceText(messages),
              ),
            (error: unknown) => {
              logger.warn("pi", `Could not settle late guidance for stream ${streamId}.`, error);
            },
          );
        }
      } catch (error) {
        logger.warn("pi", `Could not collect undelivered guidance for stream ${streamId}.`, error);
      }
    };
    const withUndeliveredGuidance = <T extends object>(payload: T) =>
      undeliveredGuidance.length > 0 ? { ...payload, undeliveredGuidance } : payload;
    let unregisterAcpHost: (() => void) | undefined;
    try {
      unregisterAcpHost =
        harnessProvider &&
        canHostAcpHarness({
          rendererOwner: owner.id !== 0,
          remoteOwner: owner.kind === "remote",
          bot: preparedBotContext !== undefined,
          assistant: authoritativeMode !== undefined,
          usageSource: options.usageSource,
        })
          ? acpHosts.register(
              createAcpGenerationHost({
                chatId: params.chatId,
                streamId,
                label: runtime.provider.label,
                folderPath,
                // Bind file access to this exact directory for the whole turn.
                ...(folderPath
                  ? {
                      folderIdentity: await captureRootIdentity(folderPath).catch(
                        (error: unknown) => {
                          // No identity means no agent file access this turn.
                          logger.warn(
                            "acp",
                            "Could not capture the chat folder identity; agent file access is off.",
                            error,
                          );
                          return undefined;
                        },
                      ),
                    }
                  : {}),
                scratchDir: await acpScratch.directoryFor(params.chatId),
                permission: () => permission,
                timeline,
                stoppedByUser: generationStoppedByUser,
                requestApproval: (prompt, approvalSignal) =>
                  approvals.request(prompt, approvalSignal, currentOwnerDocumentId()),
                takeApprovalScope: (approvalStreamId, toolCallId) =>
                  approvals.takeDecisionPayload(approvalStreamId, toolCallId)?.scope,
                requestQuestion: (toolCallId, questions, questionSignal) =>
                  questionnaires.request(
                    { streamId, toolCallId, questions },
                    currentOwnerDocumentId(),
                    questionSignal,
                  ),
                onFileWrite: (producedFile) => {
                  const toolName =
                    producedFile.operation === "written" ? "write_file" : "edit_file";
                  notifyWorkspaceFilesTouched(workspaceId, toolName);
                  noteOwnAppWrite(designLiveEnabled(), workspaceId, toolName, { producedFile });
                  routeWrittenFile(
                    toolName,
                    { producedFile },
                    {
                      ...(inspectWrittenPage ? { inspectPage: inspectWrittenPage } : {}),
                      ...(placeWrittenRoute ? { placeRoute: placeWrittenRoute } : {}),
                      ...(placeWrittenComponent ? { placeComponent: placeWrittenComponent } : {}),
                    },
                  );
                },
              }),
            )
          : undefined;
    } catch (error) {
      if (activeGeneration.cancelRequested) {
        return finishCancelledPromotedRun();
      }
      throw error;
    }
    if (activeGeneration.cancelRequested) {
      unregisterAcpHost?.();
      return finishCancelledPromotedRun();
    }
    // The completion task below ends the run on every path from here.
    escape.settle = async () => {};
    // Set once the reply was saved and shown; only then may its chat stay warm.
    let replyDelivered = false;
    // Turn-scoped durable Pi effect acknowledgement started right after terminal
    // IPC emission and awaited before settleRun releases the chat.
    let pendingTurnPiEffectAck: Promise<void> | undefined;
    const completion = (async () => {
      try {
        const fullLengthBeforeAttempt = full.length;
        const reasoningLengthBeforeAttempt = reasoning.length;
        const runtimeOutcome = await agent.runManaged(
          currentPromptMessage
            ? {
                kind: "append-and-run",
                message: currentPromptMessage,
                following: turnFollowingMessages,
              }
            : { kind: "continue-durable-tail" },
          {
            beforeDurableTurn: async (signal) => {
              const lease = await beginPiVisibleTurnLease(piJournal, (error) => {
                logger.warn(
                  "pi",
                  `Could not begin the crash-recovery envelope for stream ${streamId}.`,
                  error,
                );
              });
              if (signal.aborted) {
                await lease.rollback();
                return;
              }
              piTurnLease = lease;
              if (!lease.started) {
                piJournalHealthy = false;
                throw new Error("The Pi visible-turn transaction did not start.");
              }
            },
            onRetry: (retry) => {
              // A dropped stream's text stays when the next try continues it.
              // Otherwise only the failed turn's text goes: earlier turns of
              // this run stay in the model's context, so they stay visible too.
              if (!retry.keepsPartial) {
                full = full.slice(
                  0,
                  Math.max(fullLengthBeforeAttempt, failedAssistantTurnStart?.full ?? 0),
                );
                reasoning = reasoning.slice(
                  0,
                  Math.max(reasoningLengthBeforeAttempt, failedAssistantTurnStart?.reasoning ?? 0),
                );
                timeline.rewindContentOffset(full.length);
                timeline.rewindReasoningOffset(reasoning.length);
                sendGeneration(streamId, "chat:delta", {
                  streamId,
                  delta: "",
                  reset: true,
                });
                if (full) sendGeneration(streamId, "chat:delta", { streamId, delta: full });
                if (reasoning)
                  sendGeneration(streamId, "chat:reasoning-delta", { streamId, delta: reasoning });
              }
              // The working row counts down to the next try; Stop cancels the wait.
              if (retry.reason === "provider") {
                sendGeneration(streamId, "chat:status", {
                  streamId,
                  phase: "retrying",
                  retry: {
                    attempt: retry.attempt,
                    maxAttempts: retry.maxAttempts,
                    retryAt: Date.now() + retry.delayMs,
                  },
                });
              }
            },
            maxCutOffContinuations: MAX_CUT_OFF_CONTINUATIONS,
            onContinue: () => {
              continuingCutOffReply = true;
            },
            // A Stop hook may keep the person's turn going, at most
            // MAX_STOP_HOOK_CONTINUATIONS times. The harness never asks after
            // an abort, an error or the person's Stop; a spending block wins.
            ...(chatHooks
              ? {
                  onStop: async (event: PiRuntimeStopEvent) => {
                    await spendingMeter.settled();
                    if (await spending.block(spendingOwner).catch(() => undefined))
                      return undefined;
                    return chatHooks.onStop(event);
                  },
                  maxStopContinuations: MAX_STOP_HOOK_CONTINUATIONS,
                }
              : {}),
          },
        );
        pendingPiDurabilitySettlement = agent.pendingDurabilitySettlement();
        collectUndeliveredGuidance();
        reconcileAbandonedVisibleAssistant = runtimeOutcome.finalMessageWasAbandoned === true;
        quarantineSessionFailureWithoutLease =
          runtimeOutcome.kind === "host_failed" && runtimeOutcome.faultKind === "session";
        lastAssistantMessage = runtimeOutcome.finalMessage ?? lastAssistantMessage;
        const wasCancelled =
          runtimeOutcome.kind === "app_cancelled" || activeGeneration.cancelRequested;
        // The outcome this run records; a Stop after this stops the owed turn instead.
        owedRunRecordedStop = wasCancelled;
        if (wasCancelled && requestUsage.takeUnreportedCancellation()) {
          try {
            await usageStore.record(
              unreportedUsageRecord({
                source: options.usageSource ?? "chat",
                providerId: runtime.provider.id,
                providerLabel: runtime.provider.label,
                modelId: model.id,
                modelLabel: model.name,
                local: isLocalProviderDeployment(runtime.provider),
                status: "cancelled",
              }),
            );
          } catch (error) {
            logger.warn(
              "usage",
              `Could not record cancelled provider request for stream ${streamId}.`,
              error,
            );
          }
        }
        const emergencyError = generationEmergencyUserError(runtimeOutcome.emergencyProjection);
        const terminal = decideGenerationTerminal({
          runtime: runtimeOutcome,
          emergencyError,
          spendingRefusal: dispatchSpendingRefusal,
          wasCancelled,
          hasVisibleOutput: () =>
            generationHasVisibleOutput(
              full,
              uniqueResponseImages(sharedImages, displayedImages).length +
                displayedHtmlArtifacts.length +
                displayedUiVisuals.length,
            ),
        });
        if (terminal.kind === "failed") {
          const finalTimeline = attachClaimCheck(
            timeline.finish("failed"),
            full,
            claimCheckOptions,
          );
          const persisted = await persistAssistant(
            full,
            reasoning,
            finalTimeline,
            terminal.attachProviderFailure && runtimeOutcome.kind === "provider_failed"
              ? runtimeOutcome.providerFailure
              : undefined,
          );
          const enqueueDeferredPiSettlement = await finalizePiTurnPersistence(persisted);
          sendGeneration(
            streamId,
            "chat:error",
            withUndeliveredGuidance({
              streamId,
              message: persisted.error
                ? `${terminal.message} The partial response could not be saved: ${persisted.error}`
                : terminal.message,
              content: full || undefined,
              reasoning: reasoning || undefined,
              timeline: finalTimeline,
              settlement: chatTurnSettlementForRenderer(
                persisted.chat,
                persisted.message,
                persisted.previousSummaryRevision,
              ),
            }),
          );
          persisted.enqueueDeferredPostTurn();
          pendingTurnPiEffectAck = enqueueDeferredPiSettlement?.();
        } else if (terminal.kind === "empty") {
          const finalTimeline = attachClaimCheck(
            timeline.finish("failed"),
            full,
            claimCheckOptions,
          );
          const persisted = await persistAssistant(full, reasoning, finalTimeline);
          const enqueueDeferredPiSettlement = await finalizePiTurnPersistence(persisted);
          sendGeneration(
            streamId,
            "chat:error",
            withUndeliveredGuidance({
              streamId,
              message: persisted.error
                ? `The model returned an empty response, and its steps could not be saved: ${persisted.error}`
                : "The model returned an empty response. Try again.",
              reasoning: reasoning || undefined,
              timeline: finalTimeline,
              settlement: chatTurnSettlementForRenderer(
                persisted.chat,
                persisted.message,
                persisted.previousSummaryRevision,
              ),
            }),
          );
          persisted.enqueueDeferredPostTurn();
          pendingTurnPiEffectAck = enqueueDeferredPiSettlement?.();
        } else {
          // Covers both normal completion and user abort (partial `full`).
          const finalTimeline = attachClaimCheck(
            timeline.finish(
              terminal.timeline,
              wasCancelled ? activeGeneration.cancellationOrigin : undefined,
            ),
            full,
            claimCheckOptions,
          );
          const persisted = await persistAssistant(full, reasoning, finalTimeline, undefined, {
            undeliveredGuidanceCount: undeliveredGuidance.length,
            owedCommittedCount: owedCommittedIds.length,
          });
          const enqueueDeferredPiSettlement = await finalizePiTurnPersistence(persisted);
          if (persisted.error) {
            sendGeneration(
              streamId,
              "chat:error",
              withUndeliveredGuidance({
                streamId,
                message: wasCancelled
                  ? `Generation stopped, and the partial response could not be saved: ${persisted.error}`
                  : `The response completed but could not be saved: ${persisted.error}`,
                content: full || undefined,
                reasoning: reasoning || undefined,
                timeline: finalTimeline,
                ...(wasCancelled
                  ? {
                      cancelled: true,
                      cancellationOrigin: activeGeneration.cancellationOrigin,
                    }
                  : {}),
              }),
            );
          } else {
            designSystemOfferDelivered = !wasCancelled;
            sendGeneration(
              streamId,
              "chat:done",
              withUndeliveredGuidance({
                streamId,
                content: full,
                reasoning: reasoning || undefined,
                timeline: finalTimeline,
                settlement: chatTurnSettlementForRenderer(
                  persisted.chat,
                  persisted.message,
                  persisted.previousSummaryRevision,
                ),
                ...(wasCancelled
                  ? {
                      cancelled: true,
                      cancellationOrigin: activeGeneration.cancellationOrigin,
                      ...("emptyOutput" in persisted && persisted.emptyOutput
                        ? { emptyOutput: true }
                        : {}),
                    }
                  : {}),
              }),
            );
            replyDelivered = !wasCancelled;
            persisted.enqueueDeferredPostTurn();
            pendingTurnPiEffectAck = enqueueDeferredPiSettlement?.();
          }
        }
      } catch (error) {
        pendingPiDurabilitySettlement ??= agent.pendingDurabilitySettlement();
        collectUndeliveredGuidance();
        // A failed run records a failure, never a Stop, so the input it owes still runs.
        owedRunRecordedStop = false;
        goalRunFailed = true;
        logger.error("pi", `Generation failed for stream ${streamId}`, error);
        const finalTimeline = attachClaimCheck(timeline.finish("failed"), full, claimCheckOptions);
        const persisted = await persistAssistant(full, reasoning, finalTimeline);
        const enqueueDeferredPiSettlement = await finalizePiTurnPersistence(persisted);
        sendGeneration(
          streamId,
          "chat:error",
          withUndeliveredGuidance({
            streamId,
            message: persisted.error
              ? `The local agent runtime failed, and the partial response could not be saved: ${persisted.error}`
              : "The local agent runtime failed.",
            content: full || undefined,
            reasoning: reasoning || undefined,
            timeline: finalTimeline,
            settlement: chatTurnSettlementForRenderer(
              persisted.chat,
              persisted.message,
              persisted.previousSummaryRevision,
            ),
          }),
        );
        persisted.enqueueDeferredPostTurn();
        pendingTurnPiEffectAck = enqueueDeferredPiSettlement?.();
      } finally {
        try {
          await chatBatch?.close();
          enteredCanvasTools.settleDesignSystemOffer(designSystemOfferDelivered);
          endLoadMonitor(activeGeneration, streamId, false);
          await settleReplyCacheWarmer(cacheWarmer, {
            owner,
            chat: () => chatStore.getMeta(params.chatId),
            delivered:
              replyDelivered &&
              !activeGeneration.cancelRequested &&
              !activeGeneration.rendererDetached,
          });
          visualDrafts.dispose();
          resetGenerationAgent(agent, streamId);
          formFill?.revoke();
          await computerUse?.close().catch(() => {});
        } finally {
          await pendingTurnPiEffectAck;
          // A run that ended for any reason (failure included) owns no more
          // child work; nothing may keep acting for it after it settles.
          try {
            runEveryStep([
              () => unregisterSubagentDetach?.(),
              () => subagentRuntimeRegistry.abortGeneration(streamId),
              () => unregisterAcpHost?.(),
              () => invalidateChatContextJournal(params.chatId),
            ]);
          } finally {
            settleRun(owedCommittedIds, owedRunRecordedStop ?? activeGeneration.cancelRequested);
          }
        }
      }
    })();
    activeGeneration.completion = completion;
    void completion;
    return true;
  },

  /** Resolve a pending tool-approval request from the UI. */
  approve(
    approvalId: string,
    decision: ApprovalDecision,
    ownerDocumentId?: string,
    payload?: ToolApprovalDecisionPayload,
  ): boolean {
    return (
      approvals.decide(approvalId, decision === "allow", ownerDocumentId, payload) ||
      // Bot approvals are owned by the profile, not a renderer document, and
      // are identified by their durable `waitId`.
      botApprovals.decide(approvalId, decision)
    );
  },

  /**
   * Host-authority approval for a paired controller holding `runs:control`.
   * No owner-document check; the decision is still one-shot, so this returns
   * false when the host UI, a phone or another controller already answered.
   */
  approveAsHost(
    approvalId: string,
    decision: ApprovalDecision,
    payload?: ToolApprovalDecisionPayload,
  ): boolean {
    // Remote callers only: "Allow in this workspace" is answered on the host.
    if (payload?.scope === "workspace") return false;
    return (
      approvals.decideAsHost(approvalId, decision === "allow", payload) ||
      botApprovals.decide(approvalId, decision)
    );
  },

  /** Host-authority questionnaire answer; same one-shot rule as `approveAsHost`. */
  answerQuestionnaireAsHost(promptId: string, response: unknown): AskUserQuestionRespondOutcome {
    return questionnaires.respondAsHost(promptId, response);
  },

  /**
   * The owner of a turn main starts for an attended chat with no window behind
   * it (a goal round): approvals and questions go where an owed turn's do, to
   * a desktop window showing the chat or a paired phone, whichever answers.
   * `lifetime` sets how long its cards wait (an owed turn's five minutes by
   * default) and who hears when one expires unanswered.
   */
  attendedTurnOwner(
    chatId: string,
    documentId: string,
    lifetime?: OwedTurnPromptLifetime,
  ): ChatGenerationOwner {
    return {
      id: 0,
      documentId,
      isDestroyed: () => false,
      send: (channel, payload) => owedTurnPrompts.publish(chatId, channel, payload, lifetime),
      onInvalidated: () => () => undefined,
    };
  },

  /**
   * The owner of a turn Aiden started in a window that shows the chat (a goal
   * round on screen): the window's own owner, except that a card nobody
   * answers within `lifetime` is denied or closed, as an attended turn's is.
   */
  attendedWindowOwner(
    owner: ChatGenerationOwner,
    chatId: string,
    lifetime: OwedTurnPromptLifetime,
  ): ChatGenerationOwner {
    return withPromptLifetime(owner, chatId, lifetime, {
      now: Date.now,
      setTimer: (callback, ms) => {
        const timer = setTimeout(callback, ms);
        timer.unref?.();
        return timer;
      },
      clearTimer: (handle) => clearTimeout(handle as ReturnType<typeof setTimeout>),
      expireApproval: (approvalId) => approvals.decideAsHost(approvalId, false, undefined, false),
      expireQuestion: (promptId) =>
        questionnaires.respondAsHost(promptId, {
          version: ASK_USER_QUESTION_VERSION,
          promptId,
          cancelled: true,
          answers: [],
        }) !== "rejected",
    });
  },

  /** The chat has a helper (subagent) still running. */
  chatHasLiveHelpers(chatId: string): boolean {
    return subagentRuntimeRegistry.hasLiveChatChildren(chatId);
  },

  /** The open approval of this chat's owed turn, for the desktop's host card. */
  pendingOwedTurnApproval(chatId: string) {
    return owedTurnPrompts.approvalForChat(chatId);
  },

  /** The open question of this chat's owed turn, for the desktop's host card. */
  pendingOwedTurnQuestion(chatId: string) {
    return owedTurnPrompts.questionForChat(chatId);
  },

  /**
   * A desktop window answered an owed turn's approval. False when the card is
   * not this chat's, cannot be allowed away from an owning window, or someone
   * else already answered.
   */
  decideOwedTurnApproval(
    chatId: string,
    approvalId: string,
    decision: ApprovalDecision,
    scope?: ToolApprovalDecisionPayload["scope"],
  ): boolean {
    if (!owedTurnPrompts.canDecide(chatId, approvalId, decision)) return false;
    return approvals.decideAsHost(approvalId, decision === "allow", scope ? { scope } : undefined);
  },

  /** A desktop window answered an owed turn's question. False when it is not this chat's or was already answered. */
  answerOwedTurnQuestion(chatId: string, promptId: string, response: unknown): boolean {
    if (!owedTurnPrompts.hasQuestion(chatId, promptId)) return false;
    return questionnaires.respondAsHost(promptId, response) === "answered";
  },

  answerQuestionnaire(promptId: string, response: unknown, ownerDocumentId: string): boolean {
    return questionnaires.respond(promptId, response, ownerDocumentId);
  },

  /** Desktop answer path: distinguishes an expired prompt from a foreign one. */
  answerQuestionnaireWithOutcome(
    promptId: string,
    response: unknown,
    ownerDocumentId: string,
  ): AskUserQuestionRespondOutcome {
    return questionnaires.respondWithOutcome(promptId, response, ownerDocumentId);
  },

  /**
   * Atomically hand off an active or initializing desktop generation (plus all
   * pending approvals, questionnaires, and owed turns) from one desktop window
   * to another without detaching or cancelling approvals.
   */
  transferGenerationOwner(
    chatId: string,
    fromDocumentId: string,
    newOwner: ChatGenerationOwner,
  ): DesktopHandoffLiveStreamSnapshot | null {
    if (newOwner.isDestroyed() || newOwner.kind === "remote") return null;
    let streamId: string | null = null;
    let entry: ActiveGeneration | InitializingGeneration | null = null;
    for (const [id, candidate] of active) {
      if (
        candidate.chatId === chatId &&
        candidate.owner.documentId === fromDocumentId &&
        !candidate.rendererDetached
      ) {
        streamId = id;
        entry = candidate;
        break;
      }
    }
    if (!entry) {
      for (const [id, candidate] of initializing) {
        if (
          candidate.chatId === chatId &&
          candidate.owner.documentId === fromDocumentId &&
          !candidate.rendererDetached
        ) {
          streamId = id;
          entry = candidate;
          break;
        }
      }
    }
    if (!streamId || !entry) return null;

    // All deltas have already been recorded synchronously into `desktopLiveAccumulator`
    // before coalescing; discard pending coalesced batches for the old window so
    // no stale delta lands after transfer.
    deltaCoalescer.discard(streamId);

    const prevRemove = entry.removeOwnerInvalidation;
    entry.owner = newOwner;
    prevRemove();
    const targetStreamId = streamId;
    entry.removeOwnerInvalidation = newOwner.onInvalidated(() => {
      this.detachRenderer(targetStreamId, newOwner.documentId);
    });

    const pendingApprovals = approvals.rebindStreamOwner(
      streamId,
      fromDocumentId,
      newOwner.documentId,
    );
    const pendingQuestions = questionnaires.rebindStreamOwner(
      streamId,
      fromDocumentId,
      newOwner.documentId,
    );
    owedTurns.rebindOwner(streamId, fromDocumentId, newOwner.documentId);
    subagentControlMainV2.rebindChatOwner(chatId, fromDocumentId, newOwner.documentId);
    commandOutputHub.rebindOwner(streamId, fromDocumentId, newOwner.documentId);

    const snapshot = desktopLiveAccumulator.snapshot(
      streamId,
      pendingApprovals,
      pendingQuestions,
      entry.workspaceId,
    );
    logger.info(
      "pi",
      `Transferred generation ${streamId} ownership from ${fromDocumentId} to ${newOwner.documentId}.`,
    );
    return snapshot;
  },

  /**
   * Release renderer-owned interaction surfaces without stopping the
   * main-owned model operation. Terminal chat state is reconciled by the
   * detached-stream listener in the renderer shell.
   */
  detachRenderer(streamId: string, ownerDocumentId?: string): boolean {
    const initialization = initializing.get(streamId);
    const generation = active.get(streamId);
    const owner = initialization?.owner ?? generation?.owner;
    if (!owner || (ownerDocumentId !== undefined && owner.documentId !== ownerDocumentId)) {
      return false;
    }
    if (initialization?.rendererDetached || generation?.rendererDetached) {
      return false;
    }
    const runtimeOwner = generation ?? initialization;
    if (!runtimeOwner) return false;
    if (
      desktopHandoffTickets.deferDetachIfPending(runtimeOwner.chatId, owner.documentId, () => {
        this.detachRenderer(streamId, owner.documentId);
      })
    ) {
      return false;
    }
    if (initialization) initialization.rendererDetached = true;
    if (generation) generation.rendererDetached = true;
    notifyStreamOwnerInvalidated(runtimeOwner);
    runtimeOwner.stopCacheWarming?.();
    endLoadMonitor(runtimeOwner, streamId, false);
    runtimeOwner.formFill?.revoke();
    void runtimeOwner.computerUse?.close();
    // Kept for the Inbox's Unavailable row; a quit's withdrawals are interrupted waits instead.
    if (!quitInProgress) pendingAttentionRecorder.runDetached(streamId);
    approvals.detachStream(streamId);
    questionnaires.detachStream(streamId);
    commandOutputHub.unsubscribeStreamOwner(streamId, owner.documentId);
    logger.info("pi", `Renderer detached from generation ${streamId}; work remains main-owned.`);
    return true;
  },

  subscribeCommandOutput(
    streamId: string,
    toolCallId: string,
    owner: ChatGenerationOwner,
    subscriptionId: string,
  ): CommandOutputSnapshot {
    if (owner.isDestroyed()) {
      return {
        streamId,
        toolCallId,
        status: "unavailable",
        text: "",
        truncated: false,
        finished: true,
      };
    }
    const entry = active.get(streamId) ?? initializing.get(streamId);
    if (entry && entry.owner.documentId !== owner.documentId) {
      throw new Error("This renderer document does not own that generation.");
    }
    if (!entry) {
      const recordedOwner = commandOutputHub.ownerDocumentIdFor(streamId, toolCallId);
      if (recordedOwner !== undefined && recordedOwner !== owner.documentId) {
        throw new Error("This renderer document does not own that command output.");
      }
    }
    return commandOutputHub.subscribe(
      streamId,
      toolCallId,
      {
        id: `${owner.documentId}:${subscriptionId}`,
        ownerDocumentId: owner.documentId,
        subscriptionId,
        send: (frame) => {
          if (!owner.isDestroyed()) owner.send("chat:command-output", frame);
        },
        onInvalidated: (listener) => owner.onInvalidated(listener),
      },
      { allowWait: Boolean(entry) },
    );
  },

  unsubscribeCommandOutput(
    streamId: string,
    toolCallId: string,
    ownerDocumentId: string,
    subscriptionId: string,
  ): boolean {
    return commandOutputHub.unsubscribe(
      streamId,
      toolCallId,
      `${ownerDocumentId}:${subscriptionId}`,
      ownerDocumentId,
    );
  },

  timelineSnapshot(
    streamId: string,
    ownerDocumentId: string,
  ): { timeline: GenerationTimeline; revision: number } | null {
    const generation = active.get(streamId);
    if (!generation) return null;
    if (generation.owner.documentId !== ownerDocumentId) {
      throw new Error("This renderer document does not own that generation.");
    }
    return generation.timelineSnapshot?.() ?? null;
  },

  cancel(
    streamId: string,
    origin: GenerationCancellationOrigin,
    ownerDocumentId?: string,
    options?: ChatCancelOptions,
  ): boolean {
    const initialization = initializing.get(streamId);
    const generation = active.get(streamId);
    const owner = initialization?.owner ?? generation?.owner;
    if (!owner) {
      // The run may have settled while input it owes the chat a turn for is
      // still being saved; that turn then stops as soon as it starts.
      return owedTurns.stop(streamId, origin, ownerDocumentId);
    }
    if (ownerDocumentId !== undefined && owner.documentId !== ownerDocumentId) {
      return false;
    }
    // Stop reaches the turn this run may owe its chat too.
    owedTurns.stop(streamId, origin);
    if (initialization?.cancelRequested || generation?.cancelRequested) {
      // Quitting after Stop re-issues the abort for a turn that is still
      // unwinding (and any child it started meanwhile). The person's Stop
      // origin stays, so the reply is not offered for resume.
      if (origin === "application_shutdown") {
        generation?.agent.abort();
        subagentRuntimeRegistry.abortGeneration(streamId);
        approvals.cancelStream(streamId);
      }
      return false;
    }
    // A summary written in the background for this chat is not applied after Stop.
    const stoppedChatId = initialization?.chatId ?? generation?.chatId;
    if (stoppedChatId) chatPromptGenerationStopped(stoppedChatId);
    const allowTakeBackOnEmpty =
      origin === "user_stop" &&
      options?.takeBackOnEmpty === true &&
      owner.kind !== "remote" &&
      owner.id !== 0 &&
      !(initialization?.rendererDetached || generation?.rendererDetached) &&
      !owner.isDestroyed?.();
    if (initialization) {
      initialization.cancelRequested = true;
      initialization.cancellationOrigin = origin;
      if (allowTakeBackOnEmpty) initialization.takeBackOnEmpty = true;
      initialization.stopCacheWarming?.();
      initialization.controller.abort(new Error("Chat initialization cancelled."));
      endLoadMonitor(initialization, streamId, false);
      initialization.formFill?.revoke();
      void initialization.computerUse?.close();
    }
    if (generation) {
      generation.cancelRequested = true;
      generation.cancellationOrigin = origin;
      if (allowTakeBackOnEmpty) generation.takeBackOnEmpty = true;
      generation.stopCacheWarming?.();
      // A quit leaves the reply resumable on the next launch; Stop does not.
      if (origin === "application_shutdown") generation.agent.abortForShutdown();
      else generation.agent.abort();
      endLoadMonitor(generation, streamId, false);
      generation.formFill?.revoke();
      void generation.computerUse?.close();
    }
    subagentRuntimeRegistry.abortGeneration(streamId);
    approvals.cancelStream(streamId);
    logger.info("pi", `Generation ${streamId} cancellation requested (${origin}).`);
    // The person's Stop in a lead chat also stops the chats it started (Phase 5, D4)
    // and quiets pending background subagent notices/wakeups until the person sends again.
    if (origin === "user_stop" && stoppedChatId) {
      backgroundSubagentNoticesMain.quietChat(stoppedChatId);
      void import("./chat-orchestration/child-chats-main.js")
        .then(({ leadChatStopped }) => leadChatStopped(stoppedChatId))
        .catch((error: unknown) =>
          logger.warn("chat-orchestration", "Could not stop a lead chat's started chats.", error),
        );
    }
    return true;
  },

  /**
   * Shared foreground admission for mid-flight user input. Remote API
   * `POST /streams/{id}/inputs` and the desktop IPC surface both enter the Pi
   * runtime queues through this boundary so transcript persistence and
   * owner/cancel validation stay main-owned.
   */
  admitChatRunInput(input: ChatRunInputAdmissionRequest): Promise<ChatRunInputAdmissionResult> {
    return runInputAdmission.admit(input);
  },

  /**
   * Queue a follow-up notice into the chat's own running turn, whoever owns
   * it. `busyWith` that run while a run another feature owns (a scheduled
   * task's) holds the chat: it never takes notices. Null when nothing runs there.
   */
  async admitAgentNotice(
    chatId: string,
    input: { text: string; notice: AgentNoticeV1 },
  ): Promise<ChatRunInputAdmissionResult | { busyWith: string } | null> {
    // Only the chat's own turns open an owed turn (`owesItsChatTurns`).
    const target = agentNoticeRun(
      [...active.entries()].map(
        ([id, entry]) =>
          [
            id,
            {
              chatId: entry.chatId,
              cancelRequested: entry.cancelRequested,
              chatTurn: entry.owedTurn !== undefined,
            },
          ] as const,
      ),
      chatId,
    );
    if (!target) return null;
    if ("busyWith" in target) return target;
    const { streamId } = target;
    return runInputAdmission.admit({
      streamId,
      chatId,
      mode: "queue",
      text: input.text,
      notice: input.notice,
    });
  },

  /**
   * Like `admitAgentNotice` for a workflow resume notice: queued only into a
   * running turn that can call `resume_workflow` for `workflowId`. `busyWith`
   * any run holding the chat that cannot (an unattended follow-up, a goal
   * round, another feature's run). Null when nothing runs there.
   */
  async admitWorkflowResumeNotice(
    chatId: string,
    input: { text: string; notice: AgentNoticeV1; workflowId: string },
  ): Promise<(ChatRunInputAdmissionResult & { streamId: string }) | { busyWith: string } | null> {
    const target = agentNoticeRun(
      [...active.entries()].map(
        ([id, entry]) =>
          [
            id,
            {
              chatId: entry.chatId,
              cancelRequested: entry.cancelRequested,
              chatTurn: entry.owedTurn !== undefined,
            },
          ] as const,
      ),
      chatId,
    );
    if (!target) return null;
    if ("busyWith" in target) return target;
    const { streamId } = target;
    if (active.get(streamId)?.runsWorkflowResume?.(input.workflowId) !== true)
      return { busyWith: streamId };
    // Only this run holds the grant to act on the notice: if it ends while the
    // notice is saved, the notice is only saved, never owed to an ordinary
    // successor turn that could not resume the workflow.
    const admitted = await runInputAdmission.admit({
      streamId,
      chatId,
      mode: "queue",
      text: input.text,
      notice: input.notice,
      onlyThisRun: true,
    });
    return { ...admitted, streamId };
  },

  /**
   * Waits up to `timeoutMs` for this one generation to end, whoever owns it.
   * True once it is neither starting nor running; false while it still is.
   * Unlike `waitForChatIdle`, a later turn in the same chat never counts.
   */
  async waitForGenerationEnd(streamId: string, timeoutMs: number): Promise<boolean> {
    const deadline = Date.now() + Math.max(0, timeoutMs);
    // The run may stay registered for a moment after its completion settles:
    // a settled completion is not raced again, so the wait then yields to the
    // teardown that removes it.
    let settled: Promise<void> | undefined;
    while (active.has(streamId) || initializing.has(streamId)) {
      const remaining = deadline - Date.now();
      if (remaining <= 0) return false;
      const completion = active.get(streamId)?.completion ?? undefined;
      let timer: ReturnType<typeof setTimeout> | undefined;
      const pause = new Promise<"pause">((resolve) => {
        timer = setTimeout(() => resolve("pause"), Math.min(250, remaining));
      });
      if (completion && completion !== settled) {
        const first = await Promise.race([
          completion.then(
            () => "done" as const,
            () => "done" as const,
          ),
          pause,
        ]);
        if (first === "done") settled = completion;
      } else {
        await pause;
      }
      clearTimeout(timer);
    }
    return true;
  },

  /**
   * Any work on the chat, including a cancelled subagent still draining (it
   * may be inside a tool call), so deletion, copy, export and workspace moves
   * wait for it.
   */
  isChatBusy(chatId: string): boolean {
    return chatTurnIsHeld(chatId) || subagentRuntimeRegistry.hasChatChildren(chatId);
  },

  /** Whether this exact generation is still starting or running, whoever owns it. */
  isGenerationLive(streamId: string): boolean {
    return active.has(streamId) || initializing.has(streamId);
  },

  /** Detect only orphaned renderer ownership; normal visible generations never delay reads. */
  isChatOwnedByInactiveRenderer(chatId: string): boolean {
    return (
      [...initializing.values()].some(
        (entry) => entry.chatId === chatId && entry.owner.id !== 0 && entry.owner.isDestroyed(),
      ) ||
      [...active.values()].some(
        (entry) => entry.chatId === chatId && entry.owner.id !== 0 && entry.owner.isDestroyed(),
      )
    );
  },

  /**
   * Wait for terminal persistence without cancelling work owned by another
   * document. Only the turn matters here, so a draining child never holds the
   * queue or a waiting send.
   */
  async waitForChatIdle(chatId: string): Promise<boolean> {
    return waitForChatSettlement(chatId, () => chatTurnIsHeld(chatId));
  },

  /** Like `waitForChatIdle`, with its own bound: false when the chat is still held after `timeoutMs`. */
  async waitForChatIdleWithin(chatId: string, timeoutMs: number): Promise<boolean> {
    return waitForChatSettlement(chatId, () => chatTurnIsHeld(chatId), Math.max(0, timeoutMs));
  },

  /** Stop and drain foreground and background work before cross-store chat deletion begins. */
  async cancelChat(chatId: string): Promise<void> {
    await btwService.forget(chatId);
    cancelChatGenerations(chatId, "chat_deletion");
    backgroundSubagentNoticesMain.chatDeleted(chatId);
    await backgroundSubagentMain.chatDeleted(chatId);
    if (!(await waitForChatSettlement(chatId, () => this.isChatBusy(chatId)))) {
      throw new Error("Aiden could not stop this chat before deletion.");
    }
    await this.drainPostTurnSettlement(chatId);
  },

  /** Drain queued post-turn settlement tasks for a chat before workspace transfer, read recovery, or deletion. */
  async drainPostTurnSettlement(
    chatId: string,
    timeoutMs: number = DEFAULT_POST_TURN_DRAIN_TIMEOUT_MS,
  ): Promise<void> {
    const drained = await postTurnSettlementQueue.drainChat(chatId, timeoutMs);
    if (!drained) {
      logger.warn(
        "pi",
        `Queued post-turn settlement for chat ${chatId} did not finish within ${timeoutMs}ms; continuing.`,
      );
    }
  },

  /** Best-effort drain of queued post-turn settlement tasks during app shutdown. */
  async flushPostTurnSettlement(timeoutMs = 1_000): Promise<boolean> {
    return postTurnSettlementQueue.flushAll(timeoutMs);
  },

  /**
   * Stop a chat's foreground work and keep the chat, for a Bot the person
   * paused (plan §7): its starting and running generations end as a Stop,
   * with their tools and subagents, and this waits until nothing runs on the
   * chat. Side questions are kept. Never throws: `false` means work was still
   * settling when the grace ran out.
   */
  async stopChatWork(chatId: string): Promise<boolean> {
    cancelChatGenerations(chatId, "user_stop");
    return waitForChatSettlement(chatId, () => this.isChatBusy(chatId));
  },

  /** Remove a deleted chat's agent scratch directory. Never throws. */
  forgetDeletedChat(chatId: string): Promise<void> {
    return endChatWorkspaceSession(chatId, "deleted chat");
  },

  /** Reset workspace-bound hook/ACP scratch state after attaching a chat to a new workspace. */
  resetChatWorkspaceSession(chatId: string): Promise<void> {
    return endChatWorkspaceSession(chatId, "reattached chat");
  },

  /** Close generation admission before chat deletion performs its first await. */
  beginChatDeletion(chatId: string): () => void {
    const finish = chatDeletionGate.begin(chatId);
    chatTurnAdmission.releaseChat(chatId);
    return finish;
  },

  beginChatWorkspaceChange(chatId: string): (() => void) | null {
    if (chatDeletionGate.isDeleting(chatId)) return null;
    return chatWorkspaceMutationGate.tryBegin(chatId, this.isChatBusy(chatId));
  },

  beginChatCopy(chatId: string): (() => void) | null {
    if (chatDeletionGate.isDeleting(chatId)) return null;
    return chatCopyGate.tryBegin(chatId, this.isChatBusy(chatId));
  },

  beginChatExport(chatId: string): (() => void) | null {
    return this.beginChatCopy(chatId);
  },

  /** Claim one append-to-generation turn before its first persistence await. */
  beginChatTurn(chatId: string, turnId: string, ownerId: string): ChatTurnLease | null {
    if (
      !turnId ||
      !ownerId ||
      chatTurnAdmission.requiresAppendReconciliation(ownerId) ||
      chatDeletionGate.isDeleting(chatId) ||
      chatCopyGate.isChanging(chatId) ||
      chatWorkspaceMutationGate.isChanging(chatId)
    ) {
      return null;
    }
    // Foreground admission and BTW reservation fence each other: an existing
    // side question is aborted here, while a concurrent BTW start rechecks
    // isChatBusy after it reserves its per-chat slot. These calls are adjacent
    // and synchronous on Electron's main thread, so no reservation can enter
    // between the abort and the foreground claim.
    btwOperationRegistry.abortForForeground(chatId);
    return chatTurnAdmission.tryBegin(chatId, turnId, ownerId, chatHasGenerationOwnership(chatId));
  },

  markAppendReconciliationRequired(ownerId: string): void {
    chatTurnAdmission.markAppendReconciliationRequired(ownerId);
  },

  requiresAppendReconciliation(ownerId: string): boolean {
    return chatTurnAdmission.requiresAppendReconciliation(ownerId);
  },

  clearAppendReconciliationRequired(ownerId: string): void {
    chatTurnAdmission.clearAppendReconciliationRequired(ownerId);
  },

  abandonChatTurn(chatId: string, turnId: string, ownerId: string): boolean {
    return chatTurnAdmission.releaseMatching(chatId, turnId, ownerId);
  },

  /** Discard active snapshots when the user disables skills across the app. */
  /** Closing the global gate cancels every snapshot that could race the setting change. */
  cancelComputerUseGenerations(): void {
    computerUseGenerationGate.close();
    const activated = new Set([
      ...activatedComputerUseStreamIds(initializing),
      ...activatedComputerUseStreamIds(active),
    ]);
    for (const streamId of activated) {
      this.cancel(streamId, "computer_use_disabled");
    }
  },

  async cancelComputerUseGenerationsAndSettle(): Promise<void> {
    await cancelComputerUseAndSettle({
      gate: computerUseGenerationGate,
      initializations: () => initializing,
      active: () => active,
      cancel: (streamId) => {
        this.cancel(streamId, "computer_use_disabled");
      },
      timeoutMs: WORKSPACE_CANCEL_SETTLEMENT_GRACE_MS,
    });
  },

  /** Stop and drain generations before a workspace authority boundary changes. */
  async cancelWorkspaceAndSettle(workspaceId: string): Promise<void> {
    await backgroundSubagentMain.workspaceRevoked(workspaceId);
    await cancelWorkspaceGenerationsAndSettle({
      workspaceId,
      initializations: () => initializing,
      active: () => active,
      cancel: (streamId) => {
        this.cancel(streamId, "workspace_authority_change");
      },
      abortChildren: (targetWorkspaceId) => {
        subagentRuntimeRegistry.abortWorkspace(targetWorkspaceId);
      },
      hasChildren: (targetWorkspaceId) =>
        subagentRuntimeRegistry.hasWorkspaceChildren(targetWorkspaceId),
      timeoutMessage: "Aiden could not stop this workspace before changing its access.",
      timeoutMs: WORKSPACE_CANCEL_SETTLEMENT_GRACE_MS,
    });
  },

  abortAll(): void {
    btwService.shutdown();
    // No owed turn starts while the app quits; saved input stays as history.
    owedTurns.shutDown();
    chatTurnAdmission.releaseAll();
    for (const [streamId] of initializing) this.cancel(streamId, "application_shutdown");
    for (const [streamId] of active) this.cancel(streamId, "application_shutdown");
    // A settled chat's idle warmer belongs to no generation, so cancelling
    // them leaves it scheduled; no refresh is sent while the app quits.
    stopAllPiCacheWarmers();
    approvals.shutdown();
    questionnaires.shutdown();
  },

  async shutdown(): Promise<boolean> {
    this.abortAll();
    const deadline = Date.now() + SHUTDOWN_GENERATION_GRACE_MS;
    const generations = [...active.values()];
    const activeSettled = await settleGenerationCleanup(
      generations.map((entry) => ({
        reset: () => entry.agent.reset(),
        close: entry.computerUse ? () => entry.computerUse!.close() : undefined,
        completion: entry.completion,
      })),
      Math.max(0, deadline - Date.now()),
      (error) => logger.warn("pi", "Could not clear one generation during shutdown.", error),
    );
    // A parent can still be preparing when shutdown begins. Its controller was
    // aborted above, but do not report a clean lifecycle until it leaves the
    // initializing map (or its late active handoff does) within the same bound.
    const parentStateCleared =
      activeSettled &&
      (await waitForGenerationStateClear(
        () => initializing.size > 0 || active.size > 0,
        () => [...active.values()].map((entry) => entry.completion),
        deadline,
      ));
    return activeSettled && parentStateCleared;
  },
};

import * as loadedSubsystems from "../loaded-subsystems.js";
loadedSubsystems.registerLoadedSubsystem?.("llmClient", llmClient);
