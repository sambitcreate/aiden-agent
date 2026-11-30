// The consent-gated front of Create Images runs. Provider-agnostic: it sees
// ImageGenerationPort, the ledger, the studio assets and the workflow store.
import { randomUUID } from "node:crypto";
import { imageModelConsentLabel, type ImageGenerationPort, type ImageModelOption } from "../../../renderer/shared/images/port.js";
import type {
  ImageRunConsentPlan,
  ImageRunCostEstimate,
  OutputRef,
  RunScope,
  RunSnapshot,
  RunSummary,
} from "../../../renderer/shared/images/run-types.js";
import { IMAGE_WORKFLOW_LIMITS, type WorkflowDocV1 } from "../../../renderer/shared/images/schema.js";
import { createThrottledTrigger } from "../portable-config-watch-core.js";
import type { StudioAssetStore } from "../studio-assets/store.js";
import { RunConsentStore } from "./consent-core.js";
import type { CreateImagesExports } from "./image-export.js";
import type { LlmPromptPort } from "./llm-prompt-port.js";
import { executeRun, type CreateImagesSpendingGate } from "./run-executor.js";
import { RUN_RETENTION, type GeneratedAttempt, type ImageRunLedger } from "./run-ledger.js";
import { clampRunConcurrency, planDigest, planRun, staleNodeIds, type PlanIssue, type RunPlan } from "./scheduler-core.js";
import { ImageWorkflowLoadError, type ImageWorkflowStore } from "./workflow-store.js";

export type PrepareRunResult = { plan: ImageRunConsentPlan } | { issues: PlanIssue[] };
export type StartRunResult = { runId: string } | { error: "expired" | "stale" | "model-unavailable" | "too-many-runs" };
export type StartDirectRunResult = { runId: string } | { issues: PlanIssue[] };

export interface CreateImagesSpendingProvider {
  forWorkflow(workflowId: string): CreateImagesSpendingGate;
}

export interface RunCoordinatorDependencies {
  ledger: ImageRunLedger;
  port: ImageGenerationPort;
  /** Optional chat LLM port used by `llm-prompt` nodes. */
  llmPort?: LlmPromptPort;
  /** `usage`, `release`, `collectGarbage`, `clearRecoveredAssets`, and `deleteAsset` are optional for lightweight test mocks. */
  assets: Pick<StudioAssetStore, "get" | "read" | "put" | "retain" | "releaseAllForHolder"> &
    Partial<Pick<StudioAssetStore, "usage" | "release" | "collectGarbage" | "clearRecoveredAssets" | "deleteAsset">>;
  workflows: Pick<ImageWorkflowStore, "get" | "delete" | "imageInputAssets"> & Partial<Pick<ImageWorkflowStore, "has">>;
  notify(snapshot: RunSnapshot): void;
  /** Optional spending limit provider (wired to `spendingService` in production). */
  spending?: CreateImagesSpendingProvider;
  /** Auto-saves each stored Generate output, in the background. Without it nothing is saved to a folder. */
  exports?: Pick<CreateImagesExports, "autoSave" | "whenIdle">;
  /** Receives failures that have no caller to throw to: a run that crashed, a ledger that would not close. */
  reportIssue?(message: string, error: unknown): void;
  now?: () => number;
  newId?: () => string;
  throttleMs?: number;
  maxRequestsPerRun?: number;
  /** Lowers the global cap on concurrently active runs (tests); never above MAX_ACTIVE_RUNS. */
  maxActiveRuns?: number;
  /** How long quit waits for in-flight requests to settle, so provider-side cancels can go out. */
  shutdownSettleMs?: number;
  /** How long quit waits for background auto-saves to finish and be recorded before the ledger closes. */
  shutdownSaveWaitMs?: number;
  retainRuns?: number;
}

interface ActiveRun {
  runId: string;
  workflowId: string;
  controller: AbortController;
  trigger: { trigger(): void; dispose(): void };
  done: Promise<void>;
}

/** Waits for the tasks, but not past `ms`. */
async function settleWithin(tasks: readonly Promise<unknown>[], ms: number): Promise<void> {
  if (tasks.length === 0) return;
  let timer: NodeJS.Timeout | undefined;
  const timeout = new Promise<void>((resolve) => {
    timer = setTimeout(resolve, ms);
  });
  try {
    await Promise.race([Promise.allSettled(tasks), timeout]);
  } finally {
    clearTimeout(timer);
  }
}

function findModel(models: readonly ImageModelOption[], provider: string, model: string) {
  return models.find((option) => option.provider === provider && option.model === model);
}

/** The owner caps are enforced here whatever the caller or a stored document asks for. */
const MAX_REQUESTS = IMAGE_WORKFLOW_LIMITS.maxRequestsPerRun;
/**
 * Runs active at once across every workflow. Defense in depth against a misbehaving renderer:
 * each run is already capped at 4 requests and one per workflow, and this bounds the total.
 */
export const MAX_ACTIVE_RUNS = 4;
/** Inside main/index.ts's 5 s image-runs quit budget, with the auto-save wait below. */
const DEFAULT_SHUTDOWN_SETTLE_MS = 1_500;
/**
 * Quit waits this long for pending auto-saves. Main's "Image runs" shutdown budget covers the
 * settle wait plus this one, so the asset store never closes under a save still reading it.
 */
const DEFAULT_SHUTDOWN_SAVE_WAIT_MS = 3_000;
const TOO_MANY_RUNS = `Aiden is already running ${MAX_ACTIVE_RUNS} image runs. Wait for one to finish or stop one, then try again.`;

function refused(code: string, message: string): { issues: PlanIssue[] } {
  return { issues: [{ code, message }] };
}

export class ImageRunCoordinator {
  private readonly consents: RunConsentStore<{ digest: string; skipUnchanged?: boolean }>;
  private readonly active = new Map<string, ActiveRun>();
  private readonly starting = new Set<string>();
  private readonly deleting = new Set<string>();
  private readonly versions = new Map<string, number>();
  private readonly newId: () => string;
  /**
   * Requests between their ledger claim and the port's answer. After an executor fault gives up on a
   * provider that ignores the abort, that request stays counted until it answers (or the app quits),
   * so the quit prompt may over-count rather than hide a request that could still be billed.
   */
  private inFlight = 0;
  private closed = false;

  constructor(private readonly deps: RunCoordinatorDependencies) {
    this.newId = deps.newId ?? randomUUID;
    this.consents = new RunConsentStore(deps.now ? { now: deps.now } : {});
  }

  /** The restart boundary: unfinished work becomes interrupted history, then retention runs. */
  recoverAfterRestart(): string[] {
    const interrupted = this.deps.ledger.interruptInFlight();
    this.prune();
    return interrupted;
  }

  async prepare(
    ownerKey: string,
    request: { workflowId: string; revision: number; scope: RunScope; skipUnchanged?: boolean },
  ): Promise<PrepareRunResult> {
    this.requireOpen();
    let doc: WorkflowDocV1 | null;
    try {
      doc = await this.deps.workflows.get(request.workflowId);
    } catch (error) {
      if (error instanceof ImageWorkflowLoadError) {
        return { issues: error.issues.map((message) => ({ code: "invalid_graph", message })) };
      }
      throw error;
    }
    if (!doc) return refused("unknown_workflow", "This workflow no longer exists.");
    if (doc.revision !== request.revision) return refused("stale_revision", "Aiden is still saving this workflow. Try again.");
    if (this.deleting.has(doc.id)) return refused("workflow_deleting", "This workflow is being deleted.");
    if (this.hasActiveRun(doc.id)) return refused("run_in_progress", "A run is already in progress for this workflow.");
    if (this.atRunCapacity()) return refused("too_many_runs", TOO_MANY_RUNS);
    const spendingRefusal = await this.checkSpending(doc.id);
    if (spendingRefusal) return refused("spending_limit", spendingRefusal);
    const models = await this.deps.port.listModels();
    const planned = this.plan(doc, request.scope, models, request.skipUnchanged);
    if (!planned.ok) return { issues: planned.issues };
    const missing = planned.plan.requests.filter((item) => !findModel(models, item.provider, item.model));
    if (missing.length > 0) {
      return {
        issues: missing.map((item) => ({
          code: "model_unavailable",
          nodeId: item.nodeId,
          message: "This image model is not available. Choose another model, or add an image key in Settings → Image Generation.",
        })),
      };
    }
    const plan = this.consents.issue(
      ownerKey,
      {
        workflowId: doc.id,
        workflowRevision: doc.revision,
        scope: request.scope,
        requests: planned.plan.requests.map((item) => {
          const option = findModel(models, item.provider, item.model)!;
          return {
            nodeId: item.nodeId,
            variant: item.variant,
            provider: item.provider,
            providerLabel: option.providerLabel,
            model: item.model,
            modelLabel: imageModelConsentLabel(option),
            referenceCount: item.referenceCount,
            referenceBytes: item.knownReferences.reduce((sum, ref) => sum + (this.deps.assets.get(ref.assetId)?.bytes ?? 0), 0),
            pendingReferenceCount: item.pendingReferenceCount,
            pendingReferenceSteps: item.pendingReferenceSteps,
          };
        }),
        totalRequests: planned.plan.requests.length,
        estimate: this.estimatePlanCost(planned.plan),
      },
      {
        digest: planDigest(planned.plan),
        ...(request.skipUnchanged ? { skipUnchanged: true } : {}),
      },
    );
    return { plan };
  }

  /**
   * Frictionless direct-run path for normal user clicks without a blocking consent modal.
   * Still enforces active-run/capacity bounds, spending limits, graph/model/reference validation,
   * `requests_sent < request_limit` in SQLite, and `maxRetries: 0`.
   */
  async startDirect(
    request: { workflowId: string; revision?: number; scope: RunScope; skipUnchanged?: boolean },
  ): Promise<StartDirectRunResult> {
    this.requireOpen();
    if (this.deleting.has(request.workflowId)) return refused("workflow_deleting", "This workflow is being deleted.");
    if (this.hasActiveRun(request.workflowId)) return refused("run_in_progress", "A run is already in progress for this workflow.");
    if (this.atRunCapacity()) return refused("too_many_runs", TOO_MANY_RUNS);
    this.starting.add(request.workflowId);
    try {
      let doc: WorkflowDocV1 | null;
      try {
        doc = await this.deps.workflows.get(request.workflowId);
      } catch (error) {
        if (error instanceof ImageWorkflowLoadError) {
          return { issues: error.issues.map((message) => ({ code: "invalid_graph", message })) };
        }
        throw error;
      }
      if (!doc) return refused("unknown_workflow", "This workflow no longer exists.");
      if (request.revision !== undefined && doc.revision !== request.revision) {
        return refused("stale_revision", "Aiden is still saving this workflow. Try again.");
      }
      const spendingRefusal = await this.checkSpending(doc.id);
      if (spendingRefusal) return refused("spending_limit", spendingRefusal);
      const models = await this.deps.port.listModels();
      const planned = this.plan(doc, request.scope, models, request.skipUnchanged);
      if (!planned.ok) return { issues: planned.issues };
      const missing = planned.plan.requests.filter((item) => !findModel(models, item.provider, item.model));
      if (missing.length > 0) {
        return {
          issues: missing.map((item) => ({
            code: "model_unavailable",
            nodeId: item.nodeId,
            message: "This image model is not available. Choose another model, or add an image key in Settings → Image Generation.",
          })),
        };
      }
      if (this.closed) return refused("stale_revision", "Create Images is shutting down.");
      return { runId: this.launch(doc, planned.plan, planned.plan.requests.length) };
    } finally {
      this.starting.delete(request.workflowId);
    }
  }

  async start(ownerKey: string, consentId: string): Promise<StartRunResult> {
    this.requireOpen();
    const consent = this.consents.consume(consentId, ownerKey);
    if (!consent.ok) return { error: "expired" };
    const workflowId = consent.plan.workflowId;
    if (this.deleting.has(workflowId) || this.hasActiveRun(workflowId)) return { error: "stale" };
    if (this.atRunCapacity()) return { error: "too-many-runs" };
    this.starting.add(workflowId);
    try {
      let doc: WorkflowDocV1 | null;
      try {
        doc = await this.deps.workflows.get(workflowId);
      } catch (error) {
        if (error instanceof ImageWorkflowLoadError) return { error: "stale" };
        throw error;
      }
      if (!doc || doc.revision !== consent.plan.workflowRevision) return { error: "stale" };
      const spendingRefusal = await this.checkSpending(doc.id);
      if (spendingRefusal) return { error: "stale" };
      const models = await this.deps.port.listModels();
      const planned = this.plan(doc, consent.plan.scope, models, consent.internal.skipUnchanged);
      if (!planned.ok || planDigest(planned.plan) !== consent.internal.digest) return { error: "stale" };
      if (planned.plan.requests.some((item) => !findModel(models, item.provider, item.model))) {
        return { error: "model-unavailable" };
      }
      if (this.closed) return { error: "stale" };
      return { runId: this.launch(doc, planned.plan, consent.plan.totalRequests) };
    } finally {
      this.starting.delete(workflowId);
    }
  }

  cancel(runId: string): boolean {
    const run = this.active.get(runId);
    if (!run) return false;
    // Back to back, nothing awaited between them: once the ledger refuses new claims the signal is
    // already aborted, so a request cannot slip out in between. The abort happens even if the ledger
    // throws; the failure is reported, and the run is still stopped.
    try {
      this.deps.ledger.requestCancel(runId);
    } catch (error) {
      this.deps.reportIssue?.(`Could not record the stop of image run ${runId}.`, error);
    }
    run.controller.abort("user-cancel");
    run.trigger.trigger();
    return true;
  }

  getRun(query: { runId: string } | { workflowId: string }): RunSnapshot | null {
    const runId = "runId" in query ? query.runId : this.deps.ledger.latestRunId(query.workflowId);
    if (!runId) return null;
    const body = this.deps.ledger.snapshot(runId);
    return body ? { version: this.versions.get(runId) ?? 0, ...body } : null;
  }

  listRuns(workflowId: string, limit: number): RunSummary[] {
    return this.deps.ledger.listRuns(workflowId, limit);
  }

  latestOutputs(workflowId: string): Record<string, OutputRef[]> {
    return this.deps.ledger.latestOutputs(workflowId);
  }

  /** Succeeded Generate attempts, newest first, for the gallery. */
  generatedAttempts(workflowId: string | undefined, limit: number): GeneratedAttempt[] {
    return this.deps.ledger.generatedAttempts(workflowId, limit);
  }

  /** The newest Generate attempt that produced this asset, or undefined if the ledger never generated it. */
  generatedAsset(assetId: string): { attempt: GeneratedAttempt; ref: OutputRef } | undefined {
    return this.deps.ledger.generatedAsset(assetId);
  }

  /** `generatedAsset` for many assets in one pass; assets the ledger never generated are absent. */
  generatedAssets(assetIds: Iterable<string>): Map<string, { attempt: GeneratedAttempt; ref: OutputRef }> {
    return this.deps.ledger.generatedAssets(assetIds);
  }

  /** Nodes whose output predates a newer upstream Generate result or whose inputs/model/params changed. */
  staleNodeIds(doc: WorkflowDocV1): string[] {
    return staleNodeIds(doc, this.deps.ledger.latestOutputSequence(doc.id), {
      inputSignatures: this.deps.ledger.latestInputSignatures(doc.id),
      latestOutputs: this.deps.ledger.latestOutputs(doc.id),
    });
  }

  /**
   * Deletes one generated image from run history, releases its `images-run` holds, and
   * immediately deletes the underlying asset blob when no other holder (such as a workflow's
   * Image Input) still references it.
   */
  async deleteAsset(assetId: string): Promise<boolean> {
    this.requireOpen();
    const hadGenerated = this.deps.ledger.generatedAsset(assetId) !== undefined;
    if (!hadGenerated) return false;
    const releasableRuns = this.deps.ledger.removeAssetFromHistory(assetId);
    for (const runId of releasableRuns) {
      try {
        this.deps.assets.release?.({ kind: "images-run", id: runId }, [assetId]);
      } catch (error) {
        this.deps.reportIssue?.(`Could not release deleted image ${assetId} from run ${runId}.`, error);
      }
    }
    try {
      await this.deps.assets.deleteAsset?.(assetId);
    } catch (error) {
      this.deps.reportIssue?.(`Could not delete image file for ${assetId}.`, error);
    }
    return true;
  }

  /** Manually prunes older finished runs beyond `keep` and releases their image holds. */
  pruneRuns(keep = this.deps.retainRuns ?? RUN_RETENTION): number {
    this.requireOpen();
    const removed = this.deps.ledger.pruneRuns(Math.max(0, Math.trunc(keep)));
    this.releaseRuns(removed, "pruning runs");
    return removed.length;
  }

  /** Clears recovered asset markers so unheld recovered blobs can be garbage-collected. */
  clearRecoveredAssets(): number {
    this.requireOpen();
    return this.deps.assets.clearRecoveredAssets?.() ?? 0;
  }

  /** Distinct images per workflow: what its runs generated plus its Image Input assets. Each is released on delete. */
  async imageCounts(): Promise<Record<string, number>> {
    const found = new Map<string, Set<string>>();
    const add = (byWorkflow: Record<string, string[]>) => {
      for (const [workflowId, assetIds] of Object.entries(byWorkflow)) {
        const ids = found.get(workflowId) ?? new Set<string>();
        for (const assetId of assetIds) ids.add(assetId);
        found.set(workflowId, ids);
      }
    };
    add(this.deps.ledger.imageAssetIds());
    add(await this.deps.workflows.imageInputAssets());
    return Object.fromEntries([...found].filter(([, ids]) => ids.size > 0).map(([workflowId, ids]) => [workflowId, ids.size]));
  }

  hasActiveRun(workflowId: string): boolean {
    return this.starting.has(workflowId) || [...this.active.values()].some((run) => run.workflowId === workflowId);
  }

  inFlightRequests(): number {
    return this.inFlight;
  }

  /**
   * Deletes a workflow and its run history. Refused while a run is starting or running, and a start is
   * refused while the delete is in flight, so no run can begin on a document that is going away.
   */
  async deleteWorkflow(workflowId: string): Promise<"deleted" | "not-found" | "busy"> {
    this.requireOpen();
    if (this.deleting.has(workflowId) || this.hasActiveRun(workflowId)) return "busy";
    if (this.deps.workflows.has && !this.deps.workflows.has(workflowId)) return "not-found";
    this.deleting.add(workflowId);
    try {
      // History first: if the ledger fails, nothing was removed and the workflow is intact. If the
      // document delete then fails, the workflow remains with an empty history, which holds nothing.
      this.releaseRuns(this.deps.ledger.deleteWorkflowRuns(workflowId), `deleting workflow ${workflowId}`);
      try {
        return (await this.deps.workflows.delete(workflowId)) ? "deleted" : "not-found";
      } catch (error) {
        this.deps.reportIssue?.(`Could not delete workflow ${workflowId} after clearing its runs.`, error);
        throw error;
      }
    } finally {
      this.deleting.delete(workflowId);
    }
  }

  /**
   * Quit: abort everything, give in-flight requests a bounded moment to settle (fal and Replicate
   * send their provider-side cancel while settling), then record the end of whatever is still
   * running. Requests already sent may still be billed. Then wait, bounded, for the auto-saves
   * those runs started, so each file is finished and recorded before the ledger (and after it the
   * asset store) closes; one still running past the wait finds the ledger closed and records nothing.
   */
  async shutdown(reason = "app-quit"): Promise<void> {
    if (this.closed) return;
    this.closed = true;
    try {
      const runs = [...this.active.values()];
      for (const run of runs) {
        run.trigger.dispose();
        run.controller.abort(reason);
      }
      await settleWithin(
        runs.map((run) => run.done),
        this.deps.shutdownSettleMs ?? DEFAULT_SHUTDOWN_SETTLE_MS,
      );
      for (const run of runs) {
        try {
          this.deps.ledger.terminateRun(run.runId, "cancelled", reason);
        } catch (error) {
          this.deps.reportIssue?.(`Could not record the end of image run ${run.runId}.`, error);
        }
      }
      this.active.clear();
      await this.deps.exports?.whenIdle(this.deps.shutdownSaveWaitMs ?? DEFAULT_SHUTDOWN_SAVE_WAIT_MS);
    } finally {
      this.deps.ledger.close();
    }
  }

  /** Resolves once every active run, and every auto-save it started, has settled. Used by tests and by the perf lane. */
  async whenIdle(): Promise<void> {
    while (this.active.size > 0) await Promise.all([...this.active.values()].map((run) => run.done));
    await this.deps.exports?.whenIdle();
  }

  private launch(doc: WorkflowDocV1, plan: RunPlan, requestLimit: number): string {
    const runId = this.newId();
    const limit = Math.min(requestLimit, MAX_REQUESTS);
    this.deps.ledger.createRun({
      runId,
      workflowId: doc.id,
      workflowRevision: doc.revision,
      scope: plan.scope,
      requestLimit: limit,
      attempts: plan.steps.map((step) => ({
        nodeId: step.nodeId,
        variant: step.variant,
        ...(step.provider ? { provider: step.provider.provider, model: step.provider.model } : {}),
      })),
    });
    const controller = new AbortController();
    const trigger = createThrottledTrigger(() => this.publish(runId), this.deps.throttleMs ?? 250);
    const run: ActiveRun = { runId, workflowId: doc.id, controller, trigger, done: Promise.resolve() };
    this.active.set(runId, run);
    this.publish(runId);
    const spendingGate = this.deps.spending?.forWorkflow(doc.id);
    run.done = executeRun(
      {
        ledger: this.deps.ledger,
        port: this.deps.port,
        ...(this.deps.llmPort ? { llmPort: this.deps.llmPort } : {}),
        assets: this.deps.assets,
        ...(spendingGate ? { spending: spendingGate } : {}),
        onChange: () => trigger.trigger(),
        onRequestStart: () => {
          this.inFlight += 1;
        },
        onRequestEnd: () => {
          this.inFlight -= 1;
        },
        ...(this.deps.reportIssue ? { reportIssue: (error: unknown) => this.deps.reportIssue!("An image run hit a secondary failure.", error) } : {}),
        ...(this.deps.exports ? { onImagesStored: (_step: unknown, output: readonly OutputRef[]) => this.deps.exports!.autoSave(output, doc.title) } : {}),
      },
      { runId, plan, concurrency: clampRunConcurrency(doc.settings.concurrency), signal: controller.signal },
    )
      .then(
        () => undefined,
        (error: unknown) => {
          // Quitting aborts the run and closes the ledger under it; that is not an internal error.
          if (this.closed) return;
          this.deps.reportIssue?.(`Image run ${runId} stopped on an internal error.`, error);
          try {
            // A no-op when the executor already ended the run; otherwise the run must not stay "running".
            this.deps.ledger.terminateRun(runId, "failed", "internal-error");
          } catch (secondary) {
            this.deps.reportIssue?.(`Could not record the end of image run ${runId}.`, secondary);
          }
        },
      )
      .finally(() => {
        trigger.dispose();
        this.active.delete(runId);
        if (this.closed) return;
        this.publish(runId); // terminal snapshot: never lost to the throttle's dispose()
        this.prune();
      });
    return runId;
  }

  /** Progress is advisory: a snapshot or listener failure is reported and never strands a run or a workflow. */
  private publish(runId: string): void {
    if (this.closed) return;
    try {
      const body = this.deps.ledger.snapshot(runId);
      if (!body) return;
      const version = (this.versions.get(runId) ?? 0) + 1;
      this.versions.set(runId, version);
      this.deps.notify({ version, ...body });
    } catch (error) {
      this.deps.reportIssue?.(`Could not publish progress for image run ${runId}.`, error);
    }
  }

  private async checkSpending(workflowId: string): Promise<string | undefined> {
    if (!this.deps.spending) return undefined;
    try {
      return await this.deps.spending.forWorkflow(workflowId).refusal();
    } catch (error) {
      this.deps.reportIssue?.(`Could not check spending limits for workflow ${workflowId}.`, error);
      return error instanceof Error && error.message ? error.message : "Spending limits could not be checked safely.";
    }
  }

  private atRunCapacity(): boolean {
    const cap = Math.min(this.deps.maxActiveRuns ?? MAX_ACTIVE_RUNS, MAX_ACTIVE_RUNS);
    return this.active.size + this.starting.size >= cap;
  }

  private estimatePlanCost(plan: RunPlan): ImageRunCostEstimate {
    const estimator = this.deps.port.estimateCost;
    if (!estimator || plan.requests.length === 0) return { kind: "unknown" };
    const signal = new AbortController().signal;
    let totalUsd = 0;
    let estimatedCount = 0;
    let unknownCount = 0;
    for (const item of plan.requests) {
      let result: ReturnType<typeof estimator>;
      try {
        result = estimator.call(this.deps.port, {
          provider: item.provider,
          model: item.model,
          prompt: "",
          references: [],
          signal,
          ...item.params,
        });
      } catch {
        result = undefined;
      }
      if (result && result.kind === "estimated" && Number.isFinite(result.usd) && result.usd >= 0) {
        totalUsd += result.usd;
        estimatedCount += 1;
      } else {
        unknownCount += 1;
      }
    }
    if (estimatedCount === 0) return { kind: "unknown" };
    const hasLlmSteps = plan.steps.some((step) => step.llm !== undefined);
    const usd = Math.round(totalUsd * 1_000_000) / 1_000_000;
    return { kind: "estimated", usd, partial: unknownCount > 0 || hasLlmSteps };
  }

  private plan(doc: WorkflowDocV1, scope: RunScope, models: readonly ImageModelOption[], skipUnchanged?: boolean) {
    return planRun(doc, scope, {
      priorOutputs: this.deps.ledger.latestOutputs(doc.id),
      ...(skipUnchanged
        ? {
            skipUnchanged: true,
            priorInputSignatures: this.deps.ledger.latestInputSignatures(doc.id),
          }
        : {}),
      asset: (assetId) => {
        const record = this.deps.assets.get(assetId);
        return record ? { assetId, width: record.width, height: record.height, mediaType: record.mediaType } : undefined;
      },
      maxRequests: Math.min(this.deps.maxRequestsPerRun ?? MAX_REQUESTS, MAX_REQUESTS),
      model: (provider, model) => {
        const option = findModel(models, provider, model);
        return option
          ? { acceptsReferences: option.acceptsReferences, ...(option.maxReferences !== undefined ? { maxReferences: option.maxReferences } : {}) }
          : undefined;
      },
      assetBytes: (assetId) => this.deps.assets.get(assetId)?.bytes,
    });
  }

  private prune(): void {
    try {
      this.releaseRuns(this.deps.ledger.pruneRuns(this.deps.retainRuns ?? RUN_RETENTION), "pruning old runs");
    } catch (error) {
      this.deps.reportIssue?.("Could not prune old image runs.", error);
    }
  }

  /** Releases every run's holds. One failing release is reported and never strands the runs after it. */
  private releaseRuns(runIds: readonly string[], context: string): void {
    for (const runId of runIds) {
      try {
        this.deps.assets.releaseAllForHolder({ kind: "images-run", id: runId });
      } catch (error) {
        this.deps.reportIssue?.(`Could not release the images held by run ${runId} while ${context}.`, error);
      } finally {
        this.versions.delete(runId);
      }
    }
  }

  private requireOpen(): void {
    if (this.closed) throw new Error("Create Images is shutting down.");
  }
}
