/**
 * Electron-free shutdown budget constants and derived hard-ceiling calculation.
 *
 * The hard ceiling is a last-resort guard for work that escapes a step's own
 * deadline; it must stay strictly above the worst-case sum of the registered
 * step budgets plus the abandoned-step wait and final-flush slack.
 */

import { SUBAGENT_PACKAGED_SOAK_QUIT_FINALIZATION_GRACE_MS } from "./services/subagents/subagent-packaged-soak-core.js";

/**
 * Per-step quit budgets. Each one is at least the service's own internal
 * grace, so the outer deadline never cuts a step short of the bound the
 * service already enforces on itself.
 */
export const SHUTDOWN_BUDGET_MS = {
  // Already-in-flight lazy IPC module imports finish before subsystem peeks;
  // untouched lazy groups are refused without starting an import.
  lazyIpcLoads: 2_000,
  // A Storage sweep stops before its next item; this waits for the one in hand.
  storageCleanup: 6_000,
  geminiLive: 3_000,
  // llmClient.shutdown() bounds both of its waits by the one 6 s generation
  // grace; the extra second covers aborting and settling around them.
  parentGenerations: 7_000,
  // Best-effort flush of deferred post-turn artifact cleanup, canvas placement,
  // and helper transcript saves after parent generations settle.
  postTurnSettlement: 1_000,
  backgroundJobs: 6_000,
  // backgroundSubagentMain.shutdown(2_000) bounds its own drain + coordinator shutdown at 2 s.
  backgroundSubagents: 3_000,
  designViews: 1_000,
  subagentRuntime: 7_000,
  // Each helper conversation's last save; slow saves are left to finish or not.
  subagentConversations: 1_000,
  spending: 1_000,
  // analyticsService().shutdown() caps its own send at 1.5 s.
  analytics: 2_000,
  soakReceipt: SUBAGENT_PACKAGED_SOAK_QUIT_FINALIZATION_GRACE_MS,
  remoteAccess: 5_000,
  providerSignIn: 2_000,
  // computerUseStatus.shutdown() waits up to its own 5 s grace.
  computerUseStatus: 5_500,
  // scheduleService.stopAndSettle() waits up to 5 s for running tasks.
  botIngress: 5_500,
  botRuntime: 5_000,
  // Drains in-flight lazy Bot application startup before parallel teardown.
  botStartupDrain: 2_000,
  subagentRunStore: 3_000,
  scheduledTaskTriggers: 1_500,
  terminalHistory: 2_000,
  terminalDaemon: 5_000,
  // ImageRunCoordinator.shutdown(): 1.5 s for in-flight requests to settle, then up to
  // 3 s for background auto-saves to finish before the run ledger closes.
  imageRuns: 5_000,
  studioAssets: 2_000,
  piRuntimeEffects: 2_000,
  memoryStore: 2_000,
  browser: 3_000,
  botComputers: 5_000,
  // Recordings get 2 s, SSH hosts 5 s and the local `daemon stop` helper 10 s.
  // This deadline caps the total; helper commands still running when it
  // expires get their timeout's SIGTERM at once, and later ones are refused
  // (terminateDeviceHelperCommands); a refused `daemon stop` falls back to an
  // identity-checked SIGTERM of the daemon from main.
  devices: 8_000,
  mcpServers: 3_000,
  // settleFoundationModelsHelperStops() waits up to its own 1.5 s.
  foundationModelsHelper: 2_000,
  // Agent harness processes get TERM, then KILL after their grace.
  agentHarness: 4_000,
  // flushSubagentRuntimeDiagnostics + flushDiagnosticJournal + flushDiagnosticHealth.
  diagnostics: 3_000,
} as const;

/**
 * Budgets for the writes that run before the shutdown ceiling is armed. They
 * are bounded on their own: a stuck window-state write is skipped, and a stuck
 * Computer Use write cancels the quit like a failed one.
 */
export const PRE_SHUTDOWN_BUDGET_MS = {
  windowState: 2_000,
  computerUseSettings: 5_000,
} as const;

/** Cap on waiting for timed-out teardown steps before the final diagnostic flush. */
export const SHUTDOWN_ABANDONED_STEP_WAIT_MS = 500;

const SHUTDOWN_CEILING_SLACK_MS = 5_000;

/**
 * Worst-case sum of the budgets in the ordered teardown registry:
 * - serial phases 0–85,
 * - the slowest branch of the order-90 parallel subsystem group,
 * - the order-100 final flush (including its abandoned-step wait),
 * - and safety slack.
 */
export const SHUTDOWN_HARD_CEILING_MS = (() => {
  const b = SHUTDOWN_BUDGET_MS;
  const serial =
    b.lazyIpcLoads +
    b.storageCleanup +
    b.geminiLive +
    b.parentGenerations +
    b.postTurnSettlement +
    b.backgroundJobs +
    b.backgroundSubagents +
    b.designViews +
    b.subagentRuntime +
    b.subagentConversations +
    b.spending +
    b.analytics +
    b.soakReceipt +
    b.remoteAccess +
    b.botStartupDrain;
  const parallel = Math.max(
    b.providerSignIn,
    b.computerUseStatus,
    b.botIngress + b.botRuntime + b.subagentConversations,
    b.subagentRunStore,
    b.scheduledTaskTriggers,
    b.terminalHistory + b.terminalDaemon,
    b.imageRuns + b.studioAssets,
    b.piRuntimeEffects,
    b.memoryStore,
    b.browser,
    b.botComputers,
    b.devices,
    b.mcpServers,
    b.foundationModelsHelper,
    b.agentHarness,
  );
  const finalFlush = b.diagnostics + SHUTDOWN_ABANDONED_STEP_WAIT_MS;
  return serial + parallel + finalFlush + SHUTDOWN_CEILING_SLACK_MS;
})();
